//! 会话与电源动作：`org.freedesktop.login1`。
//!
//! 以前 Apple 菜单里的「睡眠 / 重启 / 关机 / 退出登录」只是外壳自己翻一页
//! 机器照转。这里补上真调用：
//!
//! | 菜单项 | logind |
//! |---|---|
//! | 睡眠 | `Manager.Suspend(false)`（不锁屏，锁屏归外壳） |
//! | 重新启动 | `Manager.Reboot(false)` |
//! | 关机 | `Manager.PowerOff(false)` |
//! | 退出登录 | `Manager.TerminateSession($XDG_SESSION_ID)`，拿不到就 `session/auto.Terminate()` |
//!
//! 全部走**系统总线**（logind 只在 system bus 上），一次动作一条连接：
//! 这几个调用一辈子也就几次，没有连接复用的必要，失败也不该污染别的域。

use anyhow::{Context, Result};
use zbus::Connection;

const DEST: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const IFACE: &str = "org.freedesktop.login1.Manager";
const AUTO_SESSION_PATH: &str = "/org/freedesktop/login1/session/auto";
const SESSION_IFACE: &str = "org.freedesktop.login1.Session";

/// 本进程所在会话的 logind id。
///
/// `XDG_SESSION_ID` 是惯例；没有就退回 `session/auto` 这个对象——
/// logind 自己会把「本进程的会话」解析出来（见 [`log_out`]）。
fn session_id() -> Option<String> {
    let id = std::env::var("XDG_SESSION_ID").ok()?;
    let id = id.trim();
    if id.is_empty() || id == "auto" {
        return None;
    }
    Some(id.to_string())
}

async fn system() -> Result<Connection> {
    Connection::system()
        .await
        .context("logind: 连不上系统总线")
}

/// 睡眠。`false` = 不要 logind 再锁一次屏（外壳自己有锁屏页，
/// 双重锁屏会让人输两次密码）。
pub async fn sleep() -> Result<()> {
    let conn = system().await?;
    conn.call_method(Some(DEST), PATH, Some(IFACE), "Suspend", &(false,))
        .await
        .context("logind: Suspend 失败")?;
    Ok(())
}

pub async fn power_off() -> Result<()> {
    let conn = system().await?;
    conn.call_method(Some(DEST), PATH, Some(IFACE), "PowerOff", &(false,))
        .await
        .context("logind: PowerOff 失败")?;
    Ok(())
}

pub async fn reboot() -> Result<()> {
    let conn = system().await?;
    conn.call_method(Some(DEST), PATH, Some(IFACE), "Reboot", &(false,))
        .await
        .context("logind: Reboot 失败")?;
    Ok(())
}

/// 退出登录：结束本会话（不是关整台机器）。
pub async fn log_out() -> Result<()> {
    let conn = system().await?;
    if let Some(id) = session_id() {
        conn.call_method(
            Some(DEST),
            PATH,
            Some(IFACE),
            "TerminateSession",
            &(id.as_str(),),
        )
        .await
        .context("logind: TerminateSession 失败")?;
    } else {
        conn.call_method(Some(DEST), AUTO_SESSION_PATH, Some(SESSION_IFACE), "Terminate", &())
            .await
            .context("logind: session/auto.Terminate 失败")?;
    }
    Ok(())
}

/// 这台机器能不能睡（`CanSuspend` 返回 "yes" / "no" / "na"）。
///
/// 菜单里不拿它置灰：`CanSuspend` 偶尔在驱动没就绪时误报 "no"，
/// 拿它挡菜单会把「睡眠」永久变灰。留给日志和调试用。
pub async fn can_suspend() -> bool {
    let Ok(conn) = system().await else {
        return false;
    };
    let Ok(reply) = conn
        .call_method(Some(DEST), PATH, Some(IFACE), "CanSuspend", &())
        .await
    else {
        return false;
    };
    reply
        .body()
        .deserialize::<String>()
        .map(|answer| answer == "yes")
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_id_ignores_the_auto_placeholder() {
        // 测试进程通常没有 XDG_SESSION_ID；有 "auto" 时必须当成「不知道」，
        // 否则会去 TerminateSession("auto")——logind 会回 UnknownSession。
        let previous = std::env::var("XDG_SESSION_ID").ok();

        unsafe { std::env::set_var("XDG_SESSION_ID", "auto") };
        assert_eq!(session_id(), None);

        unsafe { std::env::set_var("XDG_SESSION_ID", "  7 ") };
        assert_eq!(session_id().as_deref(), Some("7"));

        unsafe { std::env::remove_var("XDG_SESSION_ID") };
        assert_eq!(session_id(), None);

        if let Some(previous) = previous {
            unsafe { std::env::set_var("XDG_SESSION_ID", previous) };
        }
    }
}
