//! 平台抽象层（FreeBSD 移植的基础设施）。
//!
//! 目标来自 `docs/freebsd.md` 与适配方案第 3 节：**业务代码不读 `/proc`、不读
//! `/sys`、不直接 `Command::new("nmcli")`**，所有系统差异收敛到这里，按 `cfg`
//! 二选一，运行期再按能力降级。
//!
//! 四个模块：
//!
//! * [`paths`] —— 可执行文件路径、运行目录、挂载根。FreeBSD 默认不挂 procfs，
//!   运行目录从 `/run` 挪到 `/var/run`，介质根从 `/run/media` 挪到 `/var/run/media`。
//! * [`caps`] —— 能力探测：网络、蓝牙、剪贴板历史、录屏、XWayland 有没有后端，
//!   UI 按它决定「显示 / 隐藏」，绝不留点了没反应的入口（方案 R7）。
//! * [`sysinfo`] —— 内存 / CPU / 挂载点 / 电池 / 背光 / 合盖 / 触控板 / 会话 ID：
//!   Linux 读 procfs+sysfs，FreeBSD 走 `sysctl(3)`、`getmntinfo(3)`、`getrusage(2)`。
//! * [`power`] —— 睡眠、关机、重启：Linux 写 `/sys/power/state` + `reboot(2)`，
//!   FreeBSD 写 `hw.acpi.sleep_state` + `reboot(2)`。

pub mod caps;
pub mod paths;
pub mod power;
pub mod sysinfo;

pub use caps::Capabilities;