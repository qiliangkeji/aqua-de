//! 没有 systemd / logind 时的电源动作（Live 就是这种：PID 1 是 initramfs 里的
//! `/init`，`systemctl` 和 `loginctl` 都连不上）。
//!
//! 这里说的话全部经过 `aqua_platform::power`：
//! - 睡眠：Linux 把 `mem` 写进 `/sys/power/state`；FreeBSD 写 `hw.acpi.sleep_state=3`
//! - 关机 / 重启：`reboot(2)`，先 `sync(2)` 把脏页刷下去
//!
//! 只有 root 能做这些事。外壳是普通用户，所以由 `aqua-logind`（root）调用；
//! 外壳自己的保底路径只在 `AQUA_POWER_DIRECT=1`（Live 的 session 脚本会设）
//! 且 uid 为 0 时才会走到这里，不会在装好的系统上抢 systemd 的活。

use anyhow::{Context, Result};

/// 内核支不支持睡眠（平台层判断：Linux 看 `/sys/power/state`，FreeBSD 看 ACPI S3）。
pub fn can_suspend() -> bool {
    aqua_platform::power::can_suspend()
}

/// 挂起到内存。成功返回时说明已经醒过来了。
pub fn suspend() -> Result<()> {
    anyhow::ensure!(can_suspend(), "内核不支持挂起到内存（S3/mem）");
    aqua_platform::power::suspend().context("挂起到内存失败（需要 root）")?;
    Ok(())
}

/// 关机。`reboot(2)` 不返回；返回了就说明失败了。
pub fn power_off() -> Result<()> {
    aqua_platform::power::power_off().context("reboot(RB_POWEROFF) 失败（需要 root）")
}

/// 重启。
pub fn reboot() -> Result<()> {
    aqua_platform::power::reboot().context("reboot(RB_AUTOBOOT) 失败（需要 root）")
}

/// 当前进程是不是 root —— 不是的话上面三个都会 EPERM，没必要试。
pub fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_the_platform_instead_of_guessing() {
        // 开发机上支持不支持睡眠两种答案都合法，关键是不能 panic、不能凭平台名猜。
        assert_eq!(can_suspend(), aqua_platform::power::can_suspend());
    }

    #[test]
    fn non_root_is_reported_honestly() {
        // 测试进程一般不是 root；如果是 root 也不该断言 false。
        if unsafe { libc::geteuid() } == 0 {
            assert!(is_root());
        } else {
            assert!(!is_root());
        }
    }
}