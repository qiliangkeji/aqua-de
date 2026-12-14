//! 能力探测：UI 拿它决定「显示还是隐藏」。
//!
//! 方案第 9 节的降级清单要求「不可用功能有明确降级（隐藏或禁用），不出现点了没
//! 反应的入口」。所以每个后端在启动时回答一次「你在吗」，答案缓存在
//! [`Capabilities::detect`] 里，视图层只读这个结构，不再自己 `command -v`。

/// 一台机器上「有没有某个后端」的静态答案。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// 网络：能否列出接口并开关（FreeBSD 首版只有有线）。
    pub network: bool,
    /// Wi-Fi 扫描与连接（BlueZ 的对位物：`wpa_supplicant`）。
    pub wifi: bool,
    /// 蓝牙面板（FreeBSD 无 BlueZ，首版必须为 false → 隐藏）。
    pub bluetooth: bool,
    /// 剪贴板历史（FreeBSD 无 `cliphist`，首版只保留当前剪贴板）。
    pub clipboard_history: bool,
    /// 录屏（`gpu-screen-recorder` 在 FreeBSD 无对应物）。
    pub screen_record: bool,
    /// 系统音量（有 `pactl`/`wpctl` 用它，否则退回 `mixer(8)`）。
    pub audio_mixer: bool,
    /// XWayland（`xwayland-satellite` 在 FreeBSD 尚不确定）。
    pub xwayland: bool,
}

impl Capabilities {
    /// 按当前平台给出保守答案：宁可隐藏，也不留死按钮。
    pub fn detect() -> Self {
        imp::detect()
    }

    /// 全部关闭。测试与「安全模式」用。
    pub const fn none() -> Self {
        Self {
            network: false,
            wifi: false,
            bluetooth: false,
            clipboard_history: false,
            screen_record: false,
            audio_mixer: false,
            xwayland: false,
        }
    }
}

/// 进程内只探测一次：视图层每帧都会问，不能每帧扫 `PATH`。
pub fn caps() -> Capabilities {
    static CAPS: std::sync::OnceLock<Capabilities> = std::sync::OnceLock::new();
    *CAPS.get_or_init(Capabilities::detect)
}

/// 只扫 `PATH`，不起子进程：为了回答「有没有这个命令」fork 一次 `sh` 太贵，
/// 而且 R4 要求业务路径上不出现 `Command::new` 系统工具。
fn have(cmd: &str) -> bool {
    std::env::var_os("PATH")
        .map(|paths| {
            std::env::split_paths(&paths).any(|dir| {
                std::fs::metadata(dir.join(cmd))
                    .map(|meta| meta.is_file())
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

#[cfg(target_os = "freebsd")]
mod imp {
    use super::Capabilities;

    pub fn detect() -> Capabilities {
        Capabilities {
            // base 的 ifconfig 一定有，所以网络状态显示恒可用。
            network: true,
            // 首版只做有线：Wi-Fi 连接延后（方案 4.3）。
            wifi: false,
            // 无 BlueZ / 无 bthid 面板后端 → 隐藏。
            bluetooth: false,
            // 无 cliphist → 只保留当前剪贴板。
            clipboard_history: false,
            // 无 gpu-screen-recorder → 隐藏。
            screen_record: false,
            // pipewire 的 wpctl 或 base 的 mixer(8) 有一个就够。
            audio_mixer: super::have("wpctl") || super::have("mixer"),
            // xwayland-satellite 不在 ports 里就按不支持处理。
            xwayland: super::have("xwayland-satellite"),
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::Capabilities;

    pub fn detect() -> Capabilities {
        Capabilities {
            network: super::have("nmcli"),
            wifi: super::have("nmcli"),
            bluetooth: super::have("bluetoothctl"),
            clipboard_history: super::have("cliphist"),
            screen_record: super::have("gpu-screen-recorder"),
            audio_mixer: super::have("pactl") || super::have("wpctl"),
            xwayland: super::have("xwayland-satellite"),
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
mod imp {
    use super::Capabilities;

    pub fn detect() -> Capabilities {
        // Windows 预览壳：什么后端都没有。
        Capabilities::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn none_disables_everything() {
        let caps = Capabilities::none();
        assert!(!caps.network);
        assert!(!caps.wifi);
        assert!(!caps.bluetooth);
        assert!(!caps.clipboard_history);
        assert!(!caps.screen_record);
        assert!(!caps.audio_mixer);
        assert!(!caps.xwayland);
    }

    #[test]
    fn detect_does_not_panic() {
        let _ = Capabilities::detect();
    }

    #[cfg(target_os = "freebsd")]
    #[test]
    fn freebsd_hides_what_has_no_backend() {
        let caps = Capabilities::detect();
        assert!(!caps.bluetooth, "FreeBSD 没有 BlueZ，蓝牙必须隐藏");
        assert!(!caps.clipboard_history, "FreeBSD 没有 cliphist，历史必须隐藏");
        assert!(!caps.screen_record, "FreeBSD 没有 gpu-screen-recorder");
    }
}