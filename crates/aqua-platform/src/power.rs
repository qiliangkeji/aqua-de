//! 睡眠 / 关机 / 重启：三条路径收在一处。
//!
//! Linux 走 `/sys/power/state` + `reboot(2)`；FreeBSD 走 `sysctl hw.acpi.sleep_state`
//! + `reboot(2)`（`RB_POWEROFF`/`RB_AUTOBOOT`）。业务代码只调这里的函数，不自己
//! 拼 `/sys`，也不 `Command::new("systemctl")`。

use std::io;

/// 内核支不支持挂起到内存。
pub fn can_suspend() -> bool {
    imp::can_suspend()
}

/// 挂起到内存（成功返回时说明已经醒过来了）。
pub fn suspend() -> io::Result<()> {
    imp::suspend()
}

/// 关机。正常情况下不返回。
pub fn power_off() -> io::Result<()> {
    imp::power_off()
}

/// 重启。正常情况下不返回。
pub fn reboot() -> io::Result<()> {
    imp::reboot()
}

#[cfg(target_os = "linux")]
mod imp {
    use std::io;

    pub fn can_suspend() -> bool {
        std::fs::read_to_string("/sys/power/state")
            .map(|states| states.split_whitespace().any(|state| state == "mem"))
            .unwrap_or(false)
    }

    pub fn suspend() -> io::Result<()> {
        if !can_suspend() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "内核不支持 mem 睡眠",
            ));
        }
        // 先刷盘：不刷的话唤醒后可能看到半截文件。
        unsafe { libc::sync() };
        std::fs::write("/sys/power/state", "mem")
    }

    pub fn power_off() -> io::Result<()> {
        unsafe { libc::sync() };
        let rc = unsafe { libc::reboot(libc::RB_POWER_OFF) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    pub fn reboot() -> io::Result<()> {
        unsafe { libc::sync() };
        let rc = unsafe { libc::reboot(libc::RB_AUTOBOOT) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(target_os = "freebsd")]
mod imp {
    use std::ffi::CString;
    use std::io;

    /// FreeBSD `sys/reboot.h`：没有导进 libc crate，这里按头文件抄。
    const RB_AUTOBOOT: libc::c_int = 0x1;
    const RB_POWEROFF: libc::c_int = 0x8;

    fn sysctl_get(name: &str, buf: &mut [u8]) -> Option<usize> {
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

    fn sysctl_set_i32(name: &str, value: i32) -> io::Result<()> {
        let cname = CString::new(name)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "sysctl 名字含 NUL"))?;
        let mut value = value;
        let rc = unsafe {
            libc::sysctlbyname(
                cname.as_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut value as *mut i32 as *mut libc::c_void,
                std::mem::size_of::<i32>(),
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    pub fn can_suspend() -> bool {
        let mut buf = [0u8; 128];
        let Some(len) = sysctl_get("hw.acpi.supported_sleep_state", &mut buf) else {
            return false;
        };
        let states = String::from_utf8_lossy(&buf[..len]).to_string();
        states.split_whitespace().any(|state| state == "S3")
    }

    pub fn suspend() -> io::Result<()> {
        if !can_suspend() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "ACPI 没有 S3（hw.acpi.supported_sleep_state 里没有 S3）",
            ));
        }
        unsafe { libc::sync() };
        // hw.acpi.sleep_state = 3（S3）：写进去进程就停在睡眠里。
        sysctl_set_i32("hw.acpi.sleep_state", 3)
    }

    pub fn power_off() -> io::Result<()> {
        unsafe { libc::sync() };
        let rc = unsafe { libc::reboot(RB_POWEROFF) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    pub fn reboot() -> io::Result<()> {
        unsafe { libc::sync() };
        let rc = unsafe { libc::reboot(RB_AUTOBOOT) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
mod imp {
    use std::io;

    pub fn can_suspend() -> bool {
        false
    }
    pub fn suspend() -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "该平台不支持睡眠"))
    }
    pub fn power_off() -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "该平台不支持关机"))
    }
    pub fn reboot() -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "该平台不支持重启"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_does_not_panic() {
        let _ = can_suspend();
    }

    #[test]
    fn suspend_without_support_is_an_error_not_a_panic() {
        if !can_suspend() {
            assert!(suspend().is_err());
        }
    }
}