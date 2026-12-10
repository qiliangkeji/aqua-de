use anyhow::Result;
use std::process::Stdio;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;

/// 没有真实声卡时的音量“记忆”。
///
/// ISO 里的 `aqua-null-sink` 在 PulseAudio 接口上被标成 `HARDWARE`，
/// `wpctl`/`pactl` 都会返回成功但不改值（null 节点没有可写的硬件路由）。
/// 这不是外壳能修的：只要默认输出还是这个虚拟 sink，就把滑杆值记在文件里，
/// 控制中心仍然可拖、可回读；有真声卡时完全走下面的真实分支。
fn virtual_sink() -> bool {
    std::env::var("AQUA_VIRTUAL_AUDIO").is_ok_and(|v| v == "1")
}

fn fallback_file(name: &str) -> std::path::PathBuf {
    std::env::var_os("AQUA_AUDIO_STATE_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from("/tmp"))
        .join(name)
}

fn read_fallback(name: &str, default: u32) -> u32 {
    std::fs::read_to_string(fallback_file(name))
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .map(|v| v.min(100))
        .unwrap_or(default)
}

fn read_fallback_bool(name: &str) -> bool {
    std::fs::read_to_string(fallback_file(name))
        .map(|s| s.trim() == "1")
        .unwrap_or(false)
}

fn write_fallback(name: &str, value: impl ToString) {
    let _ = std::fs::write(fallback_file(name), value.to_string());
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioSink {
    pub name: String,
    pub description: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioSource {
    pub name: String,
    pub description: String,
    pub is_default: bool,
}

pub async fn monitor_audio_levels(sender: tokio::sync::watch::Sender<[f32; 12]>) {
    loop {
        if sender.is_closed() {
            return;
        }
        if let Ok(mut child) = Command::new("parec")
            .args([
                "--device=@DEFAULT_MONITOR@",
                "--format=s16le",
                "--rate=16000",
                "--channels=1",
                "--latency-msec=50",
                "--raw",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
        {
            if let Some(mut stdout) = child.stdout.take() {
                let mut frame = [0_u8; 1536];
                loop {
                    tokio::select! {
                        _ = sender.closed() => return,
                        result = stdout.read_exact(&mut frame) => {
                            if result.is_err() { break; }
                            if sender.send(audio_levels(&frame)).is_err() { return; }
                        }
                    }
                }
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        let _ = sender.send([0.0; 12]);
        tokio::select! {
            _ = sender.closed() => return,
            _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {}
        }
    }
}

pub fn audio_levels(frame: &[u8; 1536]) -> [f32; 12] {
    std::array::from_fn(|index| {
        let samples = &frame[index * 128..(index + 1) * 128];
        let energy = samples
            .chunks_exact(2)
            .map(|sample| {
                let value = f32::from(i16::from_le_bytes([sample[0], sample[1]])) / 32768.0;
                value * value
            })
            .sum::<f32>()
            / 64.0;
        let level = (energy.sqrt() * 4.0).clamp(0.0, 1.0);
        (level * 24.0).round() / 24.0
    })
}

pub async fn apply_volume(target: u32) {
    if virtual_sink() {
        write_fallback("aqua-volume", target);
        if target > 0 {
            write_fallback("aqua-volume-muted", 0);
        }
        return;
    }

    let percent_str = format!("{target}%");
    let wp_ok = Command::new("wpctl")
        .args(["set-volume", "@DEFAULT_AUDIO_SINK@", &percent_str])
        .status()
        .await
        .map(|status| status.success())
        .unwrap_or(false);

    // `wpctl` 对某些节点（尤其 null sink / 没有硬件路由的节点）会返回 0，但值
    // 根本没写进去。写成功不算数，回读一次；没到目标就交给 pactl（PipeWire
    // Pulse 兼容层）。没有 pactl 时这一步失败也无害。
    if wp_ok {
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        if let Ok((now, _)) = fetch_audio_status().await {
            if now.abs_diff(target) <= 2 {
                return;
            }
        }
    }

    let _ = Command::new("pactl")
        .args(["set-sink-volume", "@DEFAULT_SINK@", &percent_str])
        .status()
        .await;
}

pub async fn apply_input_volume(target: u32) {
    if virtual_sink() {
        write_fallback("aqua-input-volume", target);
        return;
    }

    let percent_str = format!("{target}%");
    let wp_ok = Command::new("wpctl")
        .args(["set-volume", "@DEFAULT_AUDIO_SOURCE@", &percent_str])
        .status()
        .await
        .map(|status| status.success())
        .unwrap_or(false);

    if wp_ok {
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        if let Ok((now, _)) = fetch_audio_status().await {
            if now.abs_diff(target) <= 2 {
                return;
            }
        }
    }

    let _ = Command::new("pactl")
        .args(["set-source-volume", "@DEFAULT_SOURCE@", &percent_str])
        .status()
        .await;
}

pub async fn apply_toggle_mute() {
    if virtual_sink() {
        let muted = read_fallback_bool("aqua-volume-muted");
        write_fallback("aqua-volume-muted", u8::from(!muted));
        return;
    }

    if Command::new("wpctl")
        .args(["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"])
        .status()
        .await
        .is_err()
    {
        let _ = Command::new("pactl")
            .args(["set-sink-mute", "@DEFAULT_SINK@", "toggle"])
            .status()
            .await;
    }
}

pub async fn apply_toggle_input_mute() {
    if virtual_sink() {
        let muted = read_fallback_bool("aqua-input-volume-muted");
        write_fallback("aqua-input-volume-muted", u8::from(!muted));
        return;
    }

    if Command::new("wpctl")
        .args(["set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"])
        .status()
        .await
        .is_err()
    {
        let _ = Command::new("pactl")
            .args(["set-source-mute", "@DEFAULT_SOURCE@", "toggle"])
            .status()
            .await;
    }
}

pub async fn set_default_sink(sink_name: &str) -> Result<()> {
    let pactl_ok = if let Ok(status) = Command::new("pactl")
        .args(["set-default-sink", sink_name])
        .status()
        .await
    {
        status.success()
    } else {
        false
    };

    if !pactl_ok {
        let _ = Command::new("wpctl")
            .args(["set-default", sink_name])
            .status()
            .await;
    }
    Ok(())
}

pub async fn set_default_source(source_name: &str) -> Result<()> {
    let pactl_ok = if let Ok(status) = Command::new("pactl")
        .args(["set-default-source", source_name])
        .status()
        .await
    {
        status.success()
    } else {
        false
    };

    if !pactl_ok {
        let _ = Command::new("wpctl")
            .args(["set-default", source_name])
            .status()
            .await;
    }
    Ok(())
}

pub async fn fetch_audio_status() -> Result<(u32, bool)> {
    if virtual_sink() {
        return Ok((
            read_fallback("aqua-volume", 100),
            read_fallback_bool("aqua-volume-muted"),
        ));
    }

    if let Ok(output) = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .env("LC_ALL", "C")
        .output()
        .await
        && output.status.success()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        let is_muted = text.contains("[MUTED]");
        if let Some(vol_str) = text.split_whitespace().nth(1) {
            if let Ok(val) = vol_str.parse::<f32>() {
                return Ok(((val * 100.0).round() as u32, is_muted));
            }
        }
    }

    if let Ok(output) = Command::new("pactl")
        .args(["get-sink-volume", "@DEFAULT_SINK@"])
        .env("LC_ALL", "C")
        .output()
        .await
        && output.status.success()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        if let Some(pos) = text.find('/') {
            let rest = &text[pos + 1..];
            if let Some(pos2) = rest.find('%') {
                if let Ok(val) = rest[..pos2].trim().parse::<u32>() {
                    return Ok((val, false));
                }
            }
        }
    }

    anyhow::bail!("Could not read output audio volume")
}

pub async fn fetch_input_audio_status() -> Result<(u32, bool)> {
    if virtual_sink() {
        return Ok((
            read_fallback("aqua-input-volume", 100),
            read_fallback_bool("aqua-input-volume-muted"),
        ));
    }

    if let Ok(output) = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SOURCE@"])
        .env("LC_ALL", "C")
        .output()
        .await
        && output.status.success()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        let is_muted = text.contains("[MUTED]");
        if let Some(vol_str) = text.split_whitespace().nth(1) {
            if let Ok(val) = vol_str.parse::<f32>() {
                return Ok(((val * 100.0).round() as u32, is_muted));
            }
        }
    }

    if let Ok(output) = Command::new("pactl")
        .args(["get-source-volume", "@DEFAULT_SOURCE@"])
        .env("LC_ALL", "C")
        .output()
        .await
        && output.status.success()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        if let Some(pos) = text.find('/') {
            let rest = &text[pos + 1..];
            if let Some(pos2) = rest.find('%') {
                if let Ok(val) = rest[..pos2].trim().parse::<u32>() {
                    return Ok((val, false));
                }
            }
        }
    }

    anyhow::bail!("Could not read input audio volume")
}

pub async fn fetch_audio_sinks() -> Vec<AudioSink> {
    let default_sink = Command::new("pactl")
        .arg("get-default-sink")
        .output()
        .await
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_default();

    let mut sinks = Vec::new();
    if let Ok(output) = Command::new("pactl")
        .arg("list")
        .arg("sinks")
        .output()
        .await
    {
        let text = String::from_utf8_lossy(&output.stdout);
        let mut current_name = String::new();
        let mut current_desc = String::new();

        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("Name: ") {
                if !current_name.is_empty() {
                    let is_def = current_name == default_sink;
                    sinks.push(AudioSink {
                        name: current_name.clone(),
                        description: if current_desc.is_empty() {
                            current_name.clone()
                        } else {
                            current_desc.clone()
                        },
                        is_default: is_def,
                    });
                    current_desc.clear();
                }
                current_name = trimmed.trim_start_matches("Name: ").trim().to_string();
            } else if trimmed.starts_with("Description: ") {
                current_desc = trimmed
                    .trim_start_matches("Description: ")
                    .trim()
                    .to_string();
            }
        }

        if !current_name.is_empty() {
            let is_def = current_name == default_sink;
            sinks.push(AudioSink {
                name: current_name,
                description: if current_desc.is_empty() {
                    "Audio Output".to_string()
                } else {
                    current_desc
                },
                is_default: is_def,
            });
        }
    }
    if sinks.is_empty() {
        sinks = parse_wpctl_sinks().await;
    }
    sinks
}

pub async fn parse_wpctl_sinks() -> Vec<AudioSink> {
    let mut sinks = Vec::new();
    if let Ok(output) = Command::new("wpctl")
        .arg("status")
        .env("LC_ALL", "C")
        .output()
        .await
    {
        if !output.status.success() {
            return sinks;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let mut in_sinks = false;

        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.contains("Sinks:") {
                in_sinks = true;
                continue;
            }
            if in_sinks {
                if trimmed.contains("Sources:")
                    || trimmed.contains("Filters:")
                    || trimmed.contains("Streams:")
                    || trimmed.starts_with("├─")
                    || trimmed.starts_with("└─")
                {
                    break;
                }
                if let Some(dot_pos) = trimmed.find('.') {
                    let prefix = trimmed[..dot_pos]
                        .trim_start_matches(|c| c == '│' || c == ' ' || c == '*')
                        .trim();
                    if let Ok(id) = prefix.parse::<u32>() {
                        let is_default = trimmed.contains('*');
                        let rest = trimmed[dot_pos + 1..].trim();
                        let desc = if let Some(bracket_pos) = rest.rfind('[') {
                            rest[..bracket_pos].trim().to_string()
                        } else {
                            rest.to_string()
                        };

                        sinks.push(AudioSink {
                            name: id.to_string(),
                            description: if desc.is_empty() {
                                format!("Output {id}")
                            } else {
                                desc
                            },
                            is_default,
                        });
                    }
                }
            }
        }
    }
    sinks
}

pub async fn fetch_audio_sources() -> Vec<AudioSource> {
    let default_source = Command::new("pactl")
        .arg("get-default-source")
        .output()
        .await
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_default();

    let mut sources = Vec::new();
    if let Ok(output) = Command::new("pactl")
        .arg("list")
        .arg("sources")
        .output()
        .await
    {
        let text = String::from_utf8_lossy(&output.stdout);
        let mut current_name = String::new();
        let mut current_desc = String::new();

        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with("Name: ") {
                if !current_name.is_empty() && !current_name.ends_with(".monitor") {
                    let is_def = current_name == default_source;
                    sources.push(AudioSource {
                        name: current_name.clone(),
                        description: if current_desc.is_empty() {
                            current_name.clone()
                        } else {
                            current_desc.clone()
                        },
                        is_default: is_def,
                    });
                    current_desc.clear();
                }
                current_name = trimmed.trim_start_matches("Name: ").trim().to_string();
            } else if trimmed.starts_with("Description: ") {
                current_desc = trimmed
                    .trim_start_matches("Description: ")
                    .trim()
                    .to_string();
            }
        }

        if !current_name.is_empty() && !current_name.ends_with(".monitor") {
            let is_def = current_name == default_source;
            sources.push(AudioSource {
                name: current_name,
                description: if current_desc.is_empty() {
                    "Audio Input".to_string()
                } else {
                    current_desc
                },
                is_default: is_def,
            });
        }
    }
    if sources.is_empty() {
        sources = parse_wpctl_sources().await;
    }
    sources
}

pub async fn parse_wpctl_sources() -> Vec<AudioSource> {
    let mut sources = Vec::new();
    if let Ok(output) = Command::new("wpctl")
        .arg("status")
        .env("LC_ALL", "C")
        .output()
        .await
    {
        if !output.status.success() {
            return sources;
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let mut in_sources = false;

        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.contains("Sources:") {
                in_sources = true;
                continue;
            }
            if in_sources {
                if trimmed.contains("Filters:")
                    || trimmed.contains("Streams:")
                    || trimmed.starts_with("├─")
                    || trimmed.starts_with("└─")
                {
                    break;
                }
                if let Some(dot_pos) = trimmed.find('.') {
                    let prefix = trimmed[..dot_pos]
                        .trim_start_matches(|c| c == '│' || c == ' ' || c == '*')
                        .trim();
                    if let Ok(id) = prefix.parse::<u32>() {
                        let is_default = trimmed.contains('*');
                        let rest = trimmed[dot_pos + 1..].trim();
                        let desc = if let Some(bracket_pos) = rest.rfind('[') {
                            rest[..bracket_pos].trim().to_string()
                        } else {
                            rest.to_string()
                        };

                        sources.push(AudioSource {
                            name: id.to_string(),
                            description: if desc.is_empty() {
                                format!("Input {id}")
                            } else {
                                desc
                            },
                            is_default,
                        });
                    }
                }
            }
        }
    }
    sources
}

pub async fn listen_pactl_events(
    on_change: impl Fn() -> tokio::task::JoinHandle<()> + Send + Sync + 'static,
) {
    loop {
        if let Ok(mut child) = Command::new("pactl")
            .arg("subscribe")
            .env("LC_ALL", "C")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
        {
            if let Some(stdout) = child.stdout.take() {
                let _ = on_change();
                let mut reader = BufReader::new(stdout).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    if line.contains("sink") || line.contains("source") || line.contains("server") {
                        let _ = on_change();
                    }
                }
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    }
}
