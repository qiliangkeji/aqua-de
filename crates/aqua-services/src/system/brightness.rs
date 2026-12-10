use anyhow::{Context, Result};
use std::time::Duration;
use tokio::process::Command;

/// 没有背光设备时的虚拟亮度（会话内有效）。
///
/// 台式机 / 虚拟机没有 `/sys/class/backlight`，`brightnessctl` 要么报错，要么
/// 退到键盘 LED（`input0::scrolllock`）——那个 0/1 的百分比会把滑杆拉到 0。
/// 所以只认 `--class=backlight`；没有就落到这个文件里，滑杆仍然可拖动、可记忆，
/// 只是不改变硬件亮度。真笔记本上这条永远走不到。
fn fallback_path() -> std::path::PathBuf {
    std::env::var_os("AQUA_BRIGHTNESS_FILE")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("/tmp/aqua-brightness"))
}

fn read_fallback() -> u32 {
    std::fs::read_to_string(fallback_path())
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .map(|v| v.clamp(1, 100))
        .unwrap_or(100)
}

pub async fn fetch_brightness() -> Result<u32> {
    let child = Command::new("brightnessctl")
        .args(["--class=backlight", "info"])
        .output();

    if let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(2), child).await {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            if let Some(pos) = text.find('(') {
                let rest = &text[pos + 1..];
                if let Some(pos2) = rest.find('%') {
                    if let Ok(val) = rest[..pos2].parse::<u32>() {
                        return Ok(val);
                    }
                }
            }
        }
    }
    Ok(read_fallback())
}

pub async fn set_brightness(percent: u32) -> Result<()> {
    let percent = percent.min(100).max(5);
    let percent_str = format!("{percent}%");

    let child = Command::new("brightnessctl")
        .args(["--class=backlight", "set", &percent_str])
        .output();

    if let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(2), child).await {
        if output.status.success() {
            return Ok(());
        }
    }

    // 没有真实背光：记住值，让控制中心的双向读写仍然成立。
    std::fs::write(fallback_path(), percent.to_string())
        .with_context(|| format!("写入虚拟亮度 {}", fallback_path().display()))?;
    Ok(())
}
