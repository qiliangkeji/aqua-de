//! 系统信息：Linux 上散落在 `/proc`、`/sys` 的那点东西，集中到这一层。
//!
//! 业务代码（外壳、服务、守护进程）不再自己拼 `/proc/...` 的路径：Linux 走
//! `procfs`/`sysfs`，FreeBSD 走 `sysctl(3)`、`getmntinfo(3)`、`getrusage(2)`、
//! `devinfo`/`evdev`。两边返回同一组结构，调用方不需要知道自己跑在哪。
//!
//! 这一层「拿不到就返回 `None`/空」，绝不 panic：探测失败只意味着对应 UI 该降级。

use std::path::PathBuf;

/// 一个挂载点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub source: String,
    pub target: PathBuf,
    pub fstype: String,
}

/// 电池快照。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Battery {
    /// 剩余百分比 0–100。
    pub percent: u8,
    /// 是否在充电。
    pub charging: bool,
}

/// 当前所有挂载点。
pub fn mounts() -> Vec<Mount> {
    imp::mounts()
}

/// 本进程常驻内存（KB）。对应 Linux 的 `/proc/self/status` 里的 `VmRSS`。
pub fn self_rss_kb() -> Option<u64> {
    imp::self_rss_kb()
}

/// 整机内存 `(已用, 总量)`，单位 KB。
pub fn memory_kb() -> Option<(u64, u64)> {
    imp::memory_kb()
}

/// CPU 累计时间 `(空闲, 总)`，单位是内核的 tick（Linux 是 `USER_HZ`，FreeBSD 是 `stathz`）。
pub fn cpu_times() -> Option<(u64, u64)> {
    imp::cpu_times()
}

/// 电池；台式机/虚拟机没有就返回 `None`。
pub fn battery() -> Option<Battery> {
    imp::battery()
}

/// 有没有可调背光。
pub fn brightness_available() -> bool {
    imp::brightness_available()
}

/// 合盖状态：`Some(true)` 已合上，`Some(false)` 打开，`None` 探测不到。
pub fn lid_closed() -> Option<bool> {
    imp::lid_closed()
}

/// 有没有触控板：`None` 表示拿不到输入设备列表（UI 应隐藏该项而不是显示「无」）。
pub fn touchpad_present() -> Option<bool> {
    imp::touchpad_present()
}

/// 登录会话 ID（polkit 用）。FreeBSD 没有 `/proc/self/sessionid`，返回 `None`。
pub fn session_id() -> Option<String> {
    imp::session_id()
}

// ───────────────────────────── Linux ─────────────────────────────

#[cfg(target_os = "linux")]
mod imp {
    use super::{Battery, Mount};
    use std::path::PathBuf;

    pub fn mounts() -> Vec<Mount> {
        let Ok(text) = std::fs::read_to_string("/proc/mounts") else {
            return Vec::new();
        };
        text.lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                let source = fields.next()?.to_string();
                let target = PathBuf::from(fields.next()?);
                let fstype = fields.next()?.to_string();
                Some(Mount { source, target, fstype })
            })
            .collect()
    }

    pub fn self_rss_kb() -> Option<u64> {
        let status = std::fs::read_to_string("/proc/self/status").ok()?;
        status
            .lines()
            .find(|line| line.starts_with("VmRSS:"))
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|value| value.parse().ok())
    }

    pub fn memory_kb() -> Option<(u64, u64)> {
        let text = std::fs::read_to_string("/proc/meminfo").ok()?;
        let mut total = None;
        let mut available = None;
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                total = rest.split_whitespace().next().and_then(|v| v.parse().ok());
            } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
                available = rest.split_whitespace().next().and_then(|v| v.parse().ok());
            }
        }
        let total: u64 = total?;
        let available: u64 = available.unwrap_or(0);
        Some((total.saturating_sub(available), total))
    }

    pub fn cpu_times() -> Option<(u64, u64)> {
        let text = std::fs::read_to_string("/proc/stat").ok()?;
        let line = text.lines().next()?;
        let values: Vec<u64> = line
            .split_whitespace()
            .skip(1)
            .filter_map(|value| value.parse().ok())
            .collect();
        if values.len() < 4 {
            return None;
        }
        let idle = values[3] + values.get(4).copied().unwrap_or(0);
        let total: u64 = values.iter().sum();
        Some((idle, total))
    }

    pub fn battery() -> Option<Battery> {
        let entries = std::fs::read_dir("/sys/class/power_supply").ok()?;
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with("BAT") {
                continue;
            }
            let path = entry.path();
            let percent = std::fs::read_to_string(path.join("capacity"))
                .ok()
                .and_then(|v| v.trim().parse::<u8>().ok())?;
            let charging = std::fs::read_to_string(path.join("status"))
                .map(|status| status.trim().eq_ignore_ascii_case("charging"))
                .unwrap_or(false);
            return Some(Battery { percent, charging });
        }
        None
    }

    pub fn brightness_available() -> bool {
        std::fs::read_dir("/sys/class/backlight")
            .map(|mut dir| dir.next().is_some())
            .unwrap_or(false)
    }

    pub fn lid_closed() -> Option<bool> {
        let entries = std::fs::read_dir("/proc/acpi/button/lid").ok()?;
        for entry in entries.flatten() {
            let state = entry.path().join("state");
            if let Ok(text) = std::fs::read_to_string(state) {
                return Some(text.contains("closed"));
            }
        }
        None
    }

    pub fn touchpad_present() -> Option<bool> {
        let text = std::fs::read_to_string("/proc/bus/input/devices").ok()?;
        let lower = text.to_ascii_lowercase();
        Some(
            lower.contains("touchpad") || lower.contains("trackpad") || lower.contains("synaptics"),
        )
    }

    pub fn session_id() -> Option<String> {
        std::fs::read_to_string("/proc/self/sessionid")
            .ok()
            .map(|value| value.trim().to_string())
    }
}

// ───────────────────────────── FreeBSD ─────────────────────────────

#[cfg(target_os = "freebsd")]
mod imp {
    use super::{Battery, Mount};
    use std::ffi::CString;
    use std::path::PathBuf;

    fn sysctl_raw(name: &str, buf: &mut [u8]) -> Option<usize> {
        let cname = CString::new(name).ok()?;
        let mut len = buf.len();
        let rc = unsafe {
            libc::sysctlbyname(
                cname.as_ptr(),
                buf.as_mut_ptr() as *mut libc::c_void,
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc == 0 { Some(len) } else { None }
    }

    fn sysctl_u64(name: &str) -> Option<u64> {
        let mut buf = [0u8; 8];
        sysctl_raw(name, &mut buf)?;
        Some(u64::from_ne_bytes(buf))
    }

    fn sysctl_i32(name: &str) -> Option<i32> {
        let mut buf = [0u8; 4];
        sysctl_raw(name, &mut buf)?;
        Some(i32::from_ne_bytes(buf))
    }

    fn sysctl_string(name: &str) -> Option<String> {
        let mut buf = [0u8; 256];
        let len = sysctl_raw(name, &mut buf)?;
        let text = String::from_utf8_lossy(&buf[..len]).trim_end_matches('\0').trim().to_string();
        if text.is_empty() { None } else { Some(text) }
    }

    pub fn mounts() -> Vec<Mount> {
        let mut entries: *mut libc::statfs = std::ptr::null_mut();
        let count = unsafe { libc::getmntinfo(&mut entries, libc::MNT_NOWAIT) };
        if count <= 0 || entries.is_null() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(count as usize);
        for index in 0..count as isize {
            let stat = unsafe { &*entries.offset(index) };
            let source = unsafe { std::ffi::CStr::from_ptr(stat.f_mntfromname.as_ptr()) };
            let target = unsafe { std::ffi::CStr::from_ptr(stat.f_mntonname.as_ptr()) };
            let fstype = unsafe { std::ffi::CStr::from_ptr(stat.f_fstypename.as_ptr()) };
            out.push(Mount {
                source: source.to_string_lossy().into_owned(),
                target: PathBuf::from(target.to_string_lossy().into_owned()),
                fstype: fstype.to_string_lossy().into_owned(),
            });
        }
        out
    }

    pub fn self_rss_kb() -> Option<u64> {
        // FreeBSD 的 ru_maxrss 单位就是 KB（Linux 也一样），语义是「峰值 RSS」，
        // 比 Linux 的 VmRSS 略保守，但用于「设置页显示占用」足够。
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
        if rc != 0 {
            return None;
        }
        Some(usage.ru_maxrss as u64)
    }

    pub fn memory_kb() -> Option<(u64, u64)> {
        let total = sysctl_u64("hw.physmem")? / 1024;
        let page = sysctl_u64("hw.pagesize").or_else(|| sysctl_i32("hw.pagesize").map(|v| v as u64)).unwrap_or(4096);
        let free_pages = sysctl_u64("vm.stats.vm.v_free_count")
            .or_else(|| sysctl_i32("vm.stats.vm.v_free_count").map(|v| v.max(0) as u64))?;
        let free = free_pages.saturating_mul(page) / 1024;
        Some((total.saturating_sub(free), total))
    }

    pub fn cpu_times() -> Option<(u64, u64)> {
        // kern.cp_time 是 CPUSTATES(=5) 个 long：user nice sys intr idle。
        let mut buf = [0u8; 8 * 5];
        let len = sysctl_raw("kern.cp_time", &mut buf)?;
        if len < 8 {
            return None;
        }
        let mut values = Vec::new();
        for chunk in buf[..len].chunks_exact(8) {
            values.push(u64::from_ne_bytes(chunk.try_into().ok()?));
        }
        let idle = *values.last()?;
        let total: u64 = values.iter().sum();
        Some((idle, total))
    }

    pub fn battery() -> Option<Battery> {
        let percent = sysctl_i32("hw.acpi.battery.life")?;
        let state = sysctl_i32("hw.acpi.battery.state").unwrap_or(-1);
        Some(Battery {
            percent: percent.clamp(0, 100) as u8,
            // FreeBSD：0 高电量、1 低电量、2 危险、3 充电中、4 未知、5 放电。
            charging: state == 3,
        })
    }

    pub fn brightness_available() -> bool {
        std::fs::read_dir("/dev/backlight")
            .map(|mut dir| dir.next().is_some())
            .unwrap_or_else(|_| sysctl_i32("dev.backlight.0.brightness").is_some())
    }

    pub fn lid_closed() -> Option<bool> {
        let state = sysctl_string("hw.acpi.lid_switch_state")?;
        Some(state.eq_ignore_ascii_case("closed"))
    }

    pub fn touchpad_present() -> Option<bool> {
        // evdev 名字：EVIOCGNAME(len) = _IOC(_IOC_READ, 'E', 0x06, len)。
        const EVIOCGNAME: libc::c_ulong = 0x8000_0000 | ((80u64) << 16) | ((b'E' as u64) << 8) | 0x06;
        let entries = std::fs::read_dir("/dev/input").ok()?;
        let mut any = false;
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with("event") {
                continue;
            }
            let Ok(file) = std::fs::File::open(entry.path()) else {
                continue;
            };
            use std::os::fd::AsRawFd;
            any = true;
            let mut buf = [0u8; 80];
            let rc = unsafe {
                libc::ioctl(file.as_raw_fd(), EVIOCGNAME, buf.as_mut_ptr() as *mut libc::c_void)
            };
            if rc < 0 {
                continue;
            }
            let text = String::from_utf8_lossy(&buf).to_ascii_lowercase();
            if text.contains("touchpad") || text.contains("trackpad") || text.contains("synaptics") {
                return Some(true);
            }
        }
        if any { Some(false) } else { None }
    }

    pub fn session_id() -> Option<String> {
        // FreeBSD 没有 /proc/self/sessionid；会话信息走 utmpx + XDG 变量。
        None
    }
}

// ───────────────────────────── 其它（Windows 预览壳） ─────────────────────────────

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
mod imp {
    use super::{Battery, Mount};

    pub fn mounts() -> Vec<Mount> {
        Vec::new()
    }
    pub fn self_rss_kb() -> Option<u64> {
        None
    }
    pub fn memory_kb() -> Option<(u64, u64)> {
        None
    }
    pub fn cpu_times() -> Option<(u64, u64)> {
        None
    }
    pub fn battery() -> Option<Battery> {
        None
    }
    pub fn brightness_available() -> bool {
        false
    }
    pub fn lid_closed() -> Option<bool> {
        None
    }
    pub fn touchpad_present() -> Option<bool> {
        None
    }
    pub fn session_id() -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mounts_are_sane() {
        for mount in mounts() {
            assert!(mount.target.is_absolute(), "target = {:?}", mount.target);
            assert!(!mount.fstype.is_empty());
        }
    }

    #[test]
    fn memory_is_consistent() {
        if let Some((used, total)) = memory_kb() {
            assert!(total > 0);
            assert!(used <= total, "used={used} total={total}");
        }
    }

    #[test]
    fn cpu_times_are_ordered() {
        if let Some((idle, total)) = cpu_times() {
            assert!(total >= idle);
        }
    }

    #[test]
    fn battery_percent_is_a_percentage() {
        if let Some(battery) = battery() {
            assert!(battery.percent <= 100);
        }
    }

    #[test]
    fn probes_do_not_panic() {
        let _ = self_rss_kb();
        let _ = brightness_available();
        let _ = lid_closed();
        let _ = touchpad_present();
        let _ = session_id();
    }
}