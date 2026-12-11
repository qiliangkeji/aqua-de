//! 最小 logind：把 `org.freedesktop.login1` 放到系统总线上。
//!
//! Live 的 PID 1 是 initramfs 里的 `/init`，没有 systemd，也就没有 logind。
//! 结果是 Apple 菜单里的「睡眠 / 重启 / 关机 / 退出登录」四个按钮全都撞在
//! 「连不上系统总线上的 logind」上；合盖和电源键更是没人管。
//!
//! 这里不实现完整的 logind（没有 seat、没有 session 生命周期、没有 inhibitor），
//! 只把外壳真正用到的几个方法做成真的：
//!
//! | 方法 | 做法 |
//! |---|---|
//! | `Manager.Suspend` | 写 `/sys/power/state = mem` |
//! | `Manager.Reboot` / `PowerOff` | `reboot(2)` |
//! | `Manager.TerminateSession` | 结束 `niri`，会话 supervisor 会重开登录 |
//! | `Can*` | 如实回答（看内核支持，不猜） |
//! | `session/auto.Lock` | `aqua-shell --cmd lock`（外壳自己的锁屏页） |
//!
//! 另外两个没有 systemd 就没人做的事也在这里盯着：合盖
//! （`/proc/acpi/button/lid/*/state`）和电源键（`/dev/input` 里的 Power Button）。

mod button;
mod lid;

use anyhow::{Context, Result};
use std::time::Duration;
use zbus::interface;

/// 合盖策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LidAction {
    Suspend,
    Ignore,
}

/// 电源键策略。macOS 上按一下就睡，所以默认也是睡；要关机可以写配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerKeyAction {
    Suspend,
    PowerOff,
    Ignore,
}

#[derive(Debug, Clone, Copy)]
pub struct Policy {
    pub lid: LidAction,
    pub power_key: PowerKeyAction,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            lid: LidAction::Suspend,
            power_key: PowerKeyAction::Suspend,
        }
    }
}

impl Policy {
    /// 读 `/etc/aqua/power.conf`（`key=value`，# 注释）。坏值保持默认，
    /// 不让一个拼错的政策把机器变成「合盖不睡」或「一碰电源键就关」。
    pub fn load() -> Self {
        Self::parse(&std::fs::read_to_string("/etc/aqua/power.conf").unwrap_or_default())
    }

    pub fn parse(text: &str) -> Self {
        let mut policy = Self::default();
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key.trim() {
                "lid_close" => match value {
                    "suspend" => policy.lid = LidAction::Suspend,
                    "ignore" => policy.lid = LidAction::Ignore,
                    _ => {}
                },
                "power_key" => match value {
                    "suspend" => policy.power_key = PowerKeyAction::Suspend,
                    "poweroff" => policy.power_key = PowerKeyAction::PowerOff,
                    "ignore" => policy.power_key = PowerKeyAction::Ignore,
                    _ => {}
                },
                _ => {}
            }
        }
        policy
    }
}

/// 这几个动作会让进程停住或直接消失，所以都丢进阻塞线程。
async fn blocking(action: fn() -> Result<()>) -> zbus::fdo::Result<()> {
    match tokio::task::spawn_blocking(action).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(zbus::fdo::Error::Failed(format!("{error:#}"))),
        Err(error) => Err(zbus::fdo::Error::Failed(format!("{error}"))),
    }
}

struct Manager;

#[interface(name = "org.freedesktop.login1.Manager")]
impl Manager {
    async fn suspend(&self, _interactive: bool) -> zbus::fdo::Result<()> {
        blocking(aqua_power::suspend).await
    }

    async fn hibernate(&self, _interactive: bool) -> zbus::fdo::Result<()> {
        Err(zbus::fdo::Error::NotSupported(
            "aqua-logind: 没有配置 swap，不支持休眠".into(),
        ))
    }

    async fn power_off(&self, _interactive: bool) -> zbus::fdo::Result<()> {
        blocking(aqua_power::power_off).await
    }

    async fn reboot(&self, _interactive: bool) -> zbus::fdo::Result<()> {
        blocking(aqua_power::reboot).await
    }

    /// 锁屏本来就是外壳自己的事，转给它；不再装第二个 locker。
    async fn lock_sessions(&self) -> zbus::fdo::Result<()> {
        aqua_power::lock_screen();
        Ok(())
    }

    async fn unlock_sessions(&self) -> zbus::fdo::Result<()> {
        Ok(())
    }

    /// 退出登录 = 结束图形会话。niri 退了之后 `/init` 的会话循环会重新拉起
    /// 登录，效果和 macOS 的「退出登录」一致。
    async fn terminate_session(&self, _session_id: &str) -> zbus::fdo::Result<()> {
        aqua_power::end_session();
        Ok(())
    }

    fn can_suspend(&self) -> String {
        answer(aqua_power::can_suspend())
    }

    fn can_hibernate(&self) -> String {
        "na".to_string()
    }

    fn can_power_off(&self) -> String {
        answer(aqua_power::is_root())
    }

    fn can_reboot(&self) -> String {
        answer(aqua_power::is_root())
    }

    #[zbus(property)]
    fn n_current_sessions(&self) -> u32 {
        1
    }
}

fn answer(yes: bool) -> String {
    if yes { "yes" } else { "no" }.to_string()
}

/// `session/auto`：外壳的 `log_out()` 在拿不到 `XDG_SESSION_ID` 时走这里。
struct AutoSession;

#[interface(name = "org.freedesktop.login1.Session")]
impl AutoSession {
    fn terminate(&self) {
        aqua_power::end_session();
    }

    fn lock(&self) {
        aqua_power::lock_screen();
    }

    fn unlock(&self) {}

    #[zbus(property)]
    fn id(&self) -> String {
        "auto".to_string()
    }

    #[zbus(property)]
    fn active(&self) -> bool {
        true
    }
}

/// 真正碰内核的那几个动作，单独一层方便单测和替换。
mod aqua_power {
    use anyhow::{Context, Result};

    /// 外壳二进制：`AQUA_SHELL_BIN` → 同目录 → Live 镜像的 `/usr/local/bin`。
    fn shell_binary() -> std::path::PathBuf {
        if let Some(path) = std::env::var_os("AQUA_SHELL_BIN") {
            return std::path::PathBuf::from(path);
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let sibling = dir.join("aqua-shell");
                if sibling.is_file() {
                    return sibling;
                }
            }
        }
        std::path::PathBuf::from("/usr/local/bin/aqua-shell")
    }

    pub fn is_root() -> bool {
        unsafe { libc::geteuid() == 0 }
    }

    pub fn can_suspend() -> bool {
        std::fs::read_to_string("/sys/power/state")
            .map(|states| states.split_whitespace().any(|state| state == "mem"))
            .unwrap_or(false)
    }

    pub fn suspend() -> Result<()> {
        anyhow::ensure!(can_suspend(), "内核不支持 mem 睡眠");
        unsafe { libc::sync() };
        std::fs::write("/sys/power/state", "mem")
            .context("写 /sys/power/state 失败（aqua-logind 需要 root）")
    }

    pub fn power_off() -> Result<()> {
        unsafe {
            libc::sync();
            libc::reboot(libc::RB_POWER_OFF);
        }
        Err(std::io::Error::last_os_error()).context("reboot(RB_POWER_OFF) 失败")
    }

    pub fn reboot() -> Result<()> {
        unsafe {
            libc::sync();
            libc::reboot(libc::RB_AUTOBOOT);
        }
        Err(std::io::Error::last_os_error()).context("reboot(RB_AUTOBOOT) 失败")
    }

    /// 走控制 socket，不自己起进程：`aqua-shell --cmd lock` 只发一条命令就退。
    pub fn lock_screen() {
        let _ = std::process::Command::new(shell_binary())
            .args(["--cmd", "lock"])
            .spawn();
    }

    pub fn end_session() {
        let _ = std::process::Command::new("pkill")
            .args(["-TERM", "-x", "niri"])
            .status();
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let policy = Policy::load();

    let connection = zbus::Connection::system()
        .await
        .context("连不上系统总线（dbus-daemon 没起？）")?;
    connection
        .object_server()
        .at("/org/freedesktop/login1", Manager)
        .await
        .context("导出 login1.Manager 失败")?;
    connection
        .object_server()
        .at("/org/freedesktop/login1/session/auto", AutoSession)
        .await
        .context("导出 login1.Session 失败")?;
    connection
        .request_name("org.freedesktop.login1")
        .await
        .context("org.freedesktop.login1 已被占用（真的 logind 在跑？）")?;

    eprintln!(
        "aqua-logind: 已就绪（lid={:?}, power_key={:?}, root={}）",
        policy.lid,
        policy.power_key,
        aqua_power::is_root()
    );

    // 合盖：ACPI 的 lid 状态就一行 `state: open/closed`，700ms 轮一次够用。
    tokio::spawn(async move {
        let mut was_closed = false;
        loop {
            tokio::time::sleep(Duration::from_millis(700)).await;
            let closed = lid::closed().unwrap_or(false);
            if closed && !was_closed && policy.lid == LidAction::Suspend {
                eprintln!("aqua-logind: 合盖 → 睡眠");
                let _ = aqua_power::suspend();
            }
            was_closed = closed;
        }
    });

    // 电源键：没有 acpid，直接读输入设备。
    tokio::spawn(async move {
        let Some(mut events) = button::power_button() else {
            return;
        };
        while let Some(pressed) = events.recv().await {
            if !pressed {
                continue;
            }
            match policy.power_key {
                PowerKeyAction::Suspend => {
                    let _ = aqua_power::suspend();
                }
                PowerKeyAction::PowerOff => {
                    let _ = aqua_power::power_off();
                }
                PowerKeyAction::Ignore => {}
            }
        }
    });

    // 总线上的对象自己活在这个 future 里；等它结束就是该退出了。
    std::future::pending::<()>().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_defaults_are_mac_like() {
        let policy = Policy::parse("");
        assert_eq!(policy.lid, LidAction::Suspend);
        assert_eq!(policy.power_key, PowerKeyAction::Suspend);
    }

    #[test]
    fn policy_reads_known_keys() {
        let policy = Policy::parse("# 注释\nlid_close=ignore\npower_key=poweroff\n");
        assert_eq!(policy.lid, LidAction::Ignore);
        assert_eq!(policy.power_key, PowerKeyAction::PowerOff);
    }

    #[test]
    fn junk_values_do_not_change_the_default() {
        let policy = Policy::parse("lid_close=panic\npower_key=explode\n");
        assert_eq!(policy.lid, LidAction::Suspend);
        assert_eq!(policy.power_key, PowerKeyAction::Suspend);
    }

    #[test]
    fn can_suspend_matches_the_kernel() {
        let states = std::fs::read_to_string("/sys/power/state").unwrap_or_default();
        assert_eq!(
            aqua_power::can_suspend(),
            states.split_whitespace().any(|state| state == "mem")
        );
    }
}
