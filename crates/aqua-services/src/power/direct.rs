//! 没有 systemd / logind 时的电源动作（Live 就是这种：PID 1 是 initramfs 里的
//! `/init`，`systemctl` 和 `loginctl` 都连不上）。
//!
//! 这里直接说内核的话：
//! - 睡眠 = 把 `mem` 写进 `/sys/power/state`（和 `echo mem > …` 等价）
//! - 关机 / 重启 = `reboot(2)`，先 `sync(2)` 把脏页刷下去
//!
//! 只有 root 能做这些事。外壳是普通用户，所以由 `aqua-logind`（root）调用；
//! 外壳自己的保底路径只在 `AQUA_POWER_DIRECT=1`（Live 的 session 脚本会设）
//! 且 uid 为 0 时才会走到这里，不会在装好的系统上抢 systemd 的活。

use anyhow::{Context, Result};

/// 内核支不支持睡眠：`/sys/power/state` 里有没有 `mem`。
pub fn can_suspend() -> bool {
    std::fs::read_to_string("/sys/power/state")
        .map(|states| states.split_whitespace().any(|state| state == "mem"))
        .unwrap_or(false)
}

/// 写 `/sys/power/state`。写成功后进程就停在睡眠里，直到被唤醒才返回。
pub fn suspend() -> Result<()> {
    let states = std::fs::read_to_string("/sys/power/state")
        .context("读不到 /sys/power/state（内核没开 suspend）")?;
    anyhow::ensure!(
        states.split_whitespace().any(|state| state == "mem"),
        "内核不支持 mem 睡眠（支持的是：{}）",
        states.trim()
    );
    // 先刷盘：不刷的话唤醒后可能看到半截文件。
    unsafe { libc::sync() };
    std::fs::write("/sys/power/state", "mem").context("写 /sys/power/state 失败（需要 root）")?;
    Ok(())
}

/// 关机。`reboot(2)` 不返回；返回了就说明失败了。
pub fn power_off() -> Result<()> {
    unsafe {
        libc::sync();
        libc::reboot(libc::RB_POWER_OFF);
    }
    Err(std::io::Error::last_os_error()).context("reboot(RB_POWER_OFF) 失败（需要 root）")
}

/// 重启。
pub fn reboot() -> Result<()> {
    unsafe {
        libc::sync();
        libc::reboot(libc::RB_AUTOBOOT);
    }
    Err(std::io::Error::last_os_error()).context("reboot(RB_AUTOBOOT) 失败（需要 root）")
}

/// 当前进程是不是 root —— 不是的话上面三个都会 EPERM，没必要试。
pub fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_the_kernel_instead_of_guessing() {
        // 开发机上 /sys/power/state 可能存在也可能不存在，两种答案都合法，
        // 关键是不能 panic、不能凭平台名猜。
        let supported = can_suspend();
        let text = std::fs::read_to_string("/sys/power/state").unwrap_or_default();
        let expected = text.split_whitespace().any(|state| state == "mem");
        assert_eq!(supported, expected);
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
