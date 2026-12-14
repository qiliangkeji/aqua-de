//! 平台抽象层（FreeBSD 移植的第一步）。
//!
//! 目标来自 `docs/freebsd.md` 与适配方案第 3 节：**业务代码不读 `/proc`、不读
//! `/sys`、不直接 `Command::new("nmcli")`**，所有系统差异收敛到这里，按 `cfg`
//! 二选一，运行期再按能力降级。
//!
//! 现在只落地最先要用、也最容易验证的两件事：
//!
//! * [`paths`] —— 可执行文件路径、运行目录、挂载根。FreeBSD 默认不挂 procfs，
//!   所以 `exe` 走 `sysctl kern.proc.pathname`，运行目录从 `/run` 挪到 `/var/run`。
//! * [`caps`] —— 能力探测：网络、蓝牙、剪贴板历史、录屏、XWayland 有没有后端，
//!   UI 按它决定「显示 / 隐藏」，绝不留点了没反应的入口（方案 R7）。
//!
//! 其余 trait（`SysInfo` / `PowerBackend` / `NetBackend` / `FsWatcher`）在 P3 按
//! 方案 4.2、4.3 的顺序补齐，届时把现有 Linux 实现整块搬进 `src/linux/`。

pub mod caps;
pub mod paths;

pub use caps::Capabilities;