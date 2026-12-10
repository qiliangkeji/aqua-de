use anyhow::{Context, Result};
use tokio::process::Command;

/// 锁屏。`hyprlock` / `swaylock` 是常驻的锁屏进程，不能 `status().await`
/// （那会等到用户解锁才返回，把电源菜单卡住）；spawn 成功就算锁上。
/// 两个都没有才退回 `loginctl lock-session`（需要 logind 的 LockedHint）。
pub async fn lock() -> Result<()> {
    for locker in ["hyprlock", "swaylock"] {
        match Command::new(locker).spawn() {
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error).context("Failed to start the lock screen"),
        }
    }
    let output = Command::new("loginctl")
        .arg("lock-session")
        .output()
        .await
        .context("Failed to lock session")?;
    anyhow::ensure!(
        output.status.success(),
        "Failed to lock session: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

pub async fn suspend() -> Result<()> {
    let mut errors = Vec::new();
    match crate::power::logind::sleep().await {
        Ok(()) => return Ok(()),
        Err(error) => errors.push(format!("logind: {error}")),
    }
    for (program, args) in [("systemctl", ["suspend"]), ("loginctl", ["suspend"])] {
        match run_action(program, &args).await {
            Ok(()) => return Ok(()),
            Err(error) => errors.push(format!("{program} {}: {error}", args.join(" "))),
        }
    }
    if crate::power::direct::is_root() {
        // 写内核的 /sys/power/state 会一直阻塞到被唤醒，别占着 tokio 的线程。
        match tokio::task::spawn_blocking(crate::power::direct::suspend).await {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(error)) => errors.push(format!("sysfs: {error}")),
            Err(error) => errors.push(format!("sysfs: {error}")),
        }
    }
    anyhow::bail!("Failed to suspend system ({})", errors.join("; "))
}

pub async fn reboot() -> Result<()> {
    let mut errors = Vec::new();
    match crate::power::logind::reboot().await {
        Ok(()) => return Ok(()),
        Err(error) => errors.push(format!("logind: {error}")),
    }
    for (program, args) in [("systemctl", ["reboot"]), ("loginctl", ["reboot"])] {
        match run_action(program, &args).await {
            Ok(()) => return Ok(()),
            Err(error) => errors.push(format!("{program} {}: {error}", args.join(" "))),
        }
    }
    if crate::power::direct::is_root() {
        match tokio::task::spawn_blocking(crate::power::direct::reboot).await {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(error)) => errors.push(format!("reboot(2): {error}")),
            Err(error) => errors.push(format!("reboot(2): {error}")),
        }
    }
    anyhow::bail!("Failed to reboot system ({})", errors.join("; "))
}

pub async fn logout() -> Result<()> {
    match crate::power::logind::log_out().await {
        Ok(()) => return Ok(()),
        Err(logind_error) => {
            let session = std::env::var("XDG_SESSION_ID").context("No login session is available")?;
            anyhow::ensure!(!session.trim().is_empty(), "No login session is available");
            let output = Command::new("loginctl")
                .args(["terminate-session", &session])
                .output()
                .await
                .context("Failed to log out")?;
            anyhow::ensure!(
                output.status.success(),
                "Failed to log out (logind: {logind_error}): {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
            Ok(())
        }
    }
}

pub async fn poweroff() -> Result<()> {
    let mut errors = Vec::new();
    match crate::power::logind::power_off().await {
        Ok(()) => return Ok(()),
        Err(error) => errors.push(format!("logind: {error}")),
    }
    for (program, args) in [("systemctl", ["poweroff"]), ("loginctl", ["poweroff"])] {
        match run_action(program, &args).await {
            Ok(()) => return Ok(()),
            Err(error) => errors.push(format!("{program} {}: {error}", args.join(" "))),
        }
    }
    if crate::power::direct::is_root() {
        match tokio::task::spawn_blocking(crate::power::direct::power_off).await {
            Ok(Ok(())) => return Ok(()),
            Ok(Err(error)) => errors.push(format!("reboot(2): {error}")),
            Err(error) => errors.push(format!("reboot(2): {error}")),
        }
    }
    anyhow::bail!("Failed to poweroff system ({})", errors.join("; "))
}

/// 跑一个电源命令；非零退出把 stderr 带回来。
async fn run_action(program: &str, args: &[&str]) -> Result<()> {
    let output = Command::new(program)
        .args(args)
        .output()
        .await
        .with_context(|| format!("Failed to run {program}"))?;
    anyhow::ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}
