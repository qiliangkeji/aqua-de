//! 触控板 / 鼠标设置落到 niri（15）。
//!
//! niri 没有"改输入"的 IPC，唯一通道是配置。设置页改一项，这里就把
//! `/etc/niri/config.kdl` 里的 `input { touchpad { … } mouse { … } }` 两段
//! 重写成 `~/.config/niri/config.kdl`——niri 的用户配置优先于 `/etc`，而且
//! 改完会自动重载，所以不用重启会话。
//!
//! 只改这两段，`keyboard { xkb { … } }` 原样保留；模板找不到（开发机 /
//! 非 Aqua 系统）时返回说明，不凭空编一份 niri 配置。

use std::path::PathBuf;

use crate::config::Settings;

/// 生成的 `touchpad { … }` 段（缩进按 `/etc/niri/config.kdl` 的层级）。
pub fn touchpad_block(settings: &Settings) -> String {
    let mut lines = vec!["    touchpad {".to_string()];
    if settings.trackpad_tap {
        lines.push("        tap".into());
        lines.push("        tap-button-map \"left-right-middle\"".into());
    }
    lines.push(format!(
        "        click-method \"{}\"",
        if settings.trackpad_clickfinger {
            "clickfinger"
        } else {
            "buttonareas"
        }
    ));
    if settings.trackpad_natural_scroll {
        lines.push("        natural-scroll".into());
    }
    if settings.trackpad_drag {
        lines.push("        drag true".into());
        lines.push("        drag-lock".into());
    }
    lines.push("        dwt".into());
    lines.push(format!(
        "        accel-profile \"{}\"",
        settings.trackpad_accel_profile
    ));
    lines.push(format!(
        "        accel-speed {:.2}",
        settings.trackpad_accel_speed
    ));
    lines.push("        scroll-method \"two-finger\"".into());
    lines.push("        pinch-sensitivity 1.2".into());
    lines.push("    }".into());
    lines.join("\n")
}

/// 生成的 `mouse { … }` 段。
pub fn mouse_block(settings: &Settings) -> String {
    let mut lines = vec!["    mouse {".to_string()];
    if settings.mouse_natural_scroll {
        lines.push("        natural-scroll".into());
    }
    lines.push("        accel-profile \"adaptive\"".into());
    lines.push(format!(
        "        accel-speed {:.2}",
        settings.mouse_accel_speed
    ));
    if settings.mouse_left_handed {
        lines.push("        left-handed".into());
    }
    lines.push("    }".into());
    lines.join("\n")
}

/// 生成的 `keyboard { xkb { … } }` 段。
///
/// 布局、变体、切换键三样都直接来自设置；空值不写，避免生成
/// `layout ""`（niri 会拒绝整份配置，输入区全废）。
pub fn keyboard_block(settings: &Settings) -> String {
    let layout = settings.xkb_layout.trim();
    let variant = settings.xkb_variant.trim();
    let options = settings.xkb_options.trim();
    let mut lines = vec!["    keyboard {".to_string(), "        xkb {".to_string()];
    if layout.is_empty() {
        lines.push("            layout \"us\"".into());
    } else {
        lines.push(format!("            layout \"{layout}\""));
    }
    if !variant.is_empty() {
        lines.push(format!("            variant \"{variant}\""));
    }
    if !options.is_empty() {
        lines.push(format!("            options \"{options}\""));
    }
    lines.push("        }".into());
    lines.push("    }".into());
    lines.join("\n")
}

/// 把 `input { … }` 里的 touchpad / mouse 段换掉（没有就补在 input 收尾前）。
///
/// 找不到 `input {` 就返回 `None`：宁可不动，也不要生成一份结构不对的配置。
pub fn patch_config(base: &str, touchpad: &str, mouse: &str) -> Option<String> {
    patch_input(base, None, touchpad, mouse)
}

/// 同 [`patch_config`]，但顺带替换 `keyboard { … }` 段（缺口 1.7）。
///
/// `keyboard = None` 时键盘段原样保留——触控板设置不该顺手改掉布局。
pub fn patch_input(
    base: &str,
    keyboard: Option<&str>,
    touchpad: &str,
    mouse: &str,
) -> Option<String> {
    let lines: Vec<&str> = base.lines().collect();
    let input_start = lines
        .iter()
        .position(|line| line.trim_start().starts_with("input") && line.contains('{'))?;
    let input_end = matching_brace(&lines, input_start)?;

    let touchpad_span = block_span(&lines, input_start, input_end, "touchpad");
    let mouse_span = block_span(&lines, input_start, input_end, "mouse");
    let keyboard_span = block_span(&lines, input_start, input_end, "keyboard");

    let mut out: Vec<String> = Vec::with_capacity(lines.len() + 16);
    let mut index = 0;
    while index < lines.len() {
        if index == input_end {
            // 缺的段补在 input 收尾之前。
            if keyboard.is_some() && keyboard_span.is_none() {
                out.extend(keyboard.unwrap_or_default().lines().map(str::to_string));
            }
            if touchpad_span.is_none() {
                out.extend(touchpad.lines().map(str::to_string));
            }
            if mouse_span.is_none() {
                out.extend(mouse.lines().map(str::to_string));
            }
        }
        if let Some((_, end)) = keyboard_span.filter(|(start, _)| *start == index) {
            if let Some(keyboard) = keyboard {
                out.extend(keyboard.lines().map(str::to_string));
            } else {
                out.extend(lines[index..=end].iter().map(|line| line.to_string()));
            }
            index = end + 1;
            continue;
        }
        if let Some((_, end)) = touchpad_span.filter(|(start, _)| *start == index) {
            out.extend(touchpad.lines().map(str::to_string));
            index = end + 1;
            continue;
        }
        if let Some((_, end)) = mouse_span.filter(|(start, _)| *start == index) {
            out.extend(mouse.lines().map(str::to_string));
            index = end + 1;
            continue;
        }
        out.push(lines[index].to_string());
        index += 1;
    }

    let mut text = out.join("\n");
    text.push('\n');
    Some(text)
}

/// 从 `start` 行的 `{` 起配对，返回收尾行的下标。
fn matching_brace(lines: &[&str], start: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (index, line) in lines.iter().enumerate().skip(start) {
        let code = strip_comment(line);
        depth += code.matches('{').count() as i32;
        depth -= code.matches('}').count() as i32;
        if depth <= 0 {
            return Some(index);
        }
    }
    None
}

/// 找 `input { … }` 里某个子段的 `(起, 止)` 行号。
fn block_span(
    lines: &[&str],
    input_start: usize,
    input_end: usize,
    keyword: &str,
) -> Option<(usize, usize)> {
    let start = (input_start..input_end).find(|&index| {
        let trimmed = lines[index].trim_start();
        trimmed.starts_with(keyword) && trimmed[keyword.len()..].trim_start().starts_with('{')
    })?;
    matching_brace(lines, start).map(|end| (start, end))
}

fn strip_comment(line: &str) -> &str {
    match line.find("//") {
        Some(index) => &line[..index],
        None => line,
    }
}

/// 用户配置路径：niri 读 `$XDG_CONFIG_HOME/niri/config.kdl`。
pub fn user_config_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("niri").join("config.kdl")
}

/// 把设置写进用户 niri 配置。返回实际写入的路径。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub fn apply(settings: &Settings) -> Result<PathBuf, String> {
    // 发行版会话把活动配置交给 NIRI_CONFIG（用户可写、niri 监视它，改完热重载）；
    // Live 镜像没有这个变量，仍以 /etc/niri/config.kdl 为底稿写用户配置。
    let target = std::env::var_os("NIRI_CONFIG")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let base_path = target
        .clone()
        .unwrap_or_else(|| PathBuf::from("/etc/niri/config.kdl"));
    let base = std::fs::read_to_string(&base_path).map_err(|error| {
        format!(
            "读不到 {}：{error}。这台机器不是 Aqua 的 niri 会话，输入设置无法下发。",
            base_path.display()
        )
    })?;
    let patched = patch_input(
        &base,
        Some(&keyboard_block(settings)),
        &touchpad_block(settings),
        &mouse_block(settings),
    )
    .ok_or_else(|| "系统 niri 配置里没有 input 段，未写入（避免写坏配置）".to_string())?;

    let path = target.unwrap_or_else(user_config_path);
    crate::atomic::write(&path, patched.as_bytes()).map_err(|error| error.to_string())?;
    // 输入法那份是「附带」的：写不进去（没装 fcitx5、目录只读）不该让
    // 键盘布局也一起失败。
    let _ = write_ime_profile(settings);
    Ok(path)
}

/// fcitx5 的输入源列表 → `~/.config/fcitx5/profile`。
///
/// fcitx5 只在启动时读这份文件；改完要让用户重开一次输入法（设置页会提示）。
/// 输入源名用 fcitx5 自己的 addon 名（`keyboard-us` / `pinyin` / `mozc`）。
pub fn ime_profile(settings: &Settings) -> String {
    let sources: Vec<&str> = settings
        .ime_sources
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect();
    let mut out = String::from("[Groups/0]\nName=默认\nDefault Layout=us\nDefaultIM=\n");
    for (index, source) in sources.iter().enumerate() {
        out.push_str(&format!(
            "\n[Groups/0/Items/{index}]\nName={source}\nLayout=\n"
        ));
    }
    if let Some(first) = sources.first() {
        // DefaultIM 必须指向一个真实条目，否则 fcitx5 会退回键盘。
        //
        // 中文优先：`keyboard-us` 排在第一个是给「英文键盘」留的位置，
        // 但默认 IM 指向键盘时，装好拼音启动仍是英文——用户会认为输入法
        // 不支持中文。这里取第一个非键盘输入源（通常是 pinyin）。
        let default = sources
            .iter()
            .find(|source| **source != "keyboard-us")
            .copied()
            .unwrap_or(*first);
        out = out.replace("DefaultIM=\n", &format!("DefaultIM={default}\n"));
    }
    out.push_str("\n[GroupOrder]\n0=默认\n");
    out
}

/// 写 fcitx5 的 profile；`ime_enabled=false` 时清空输入源（只留键盘）。
pub fn write_ime_profile(settings: &Settings) -> Result<PathBuf, String> {
    let mut effective = settings.clone();
    if !settings.ime_enabled {
        effective.ime_sources = "keyboard-us".into();
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    let path = base.join("fcitx5").join("profile");
    crate::atomic::write(&path, ime_profile(&effective).as_bytes())
        .map_err(|error| error.to_string())?;
    Ok(path)
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
pub fn apply(_settings: &Settings) -> Result<PathBuf, String> {
    Err("只在 Linux 的 niri 会话里可用".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "\
input {
    keyboard {
        xkb {
            layout \"us\"
        }
    }
    touchpad {
        tap
        natural-scroll
        accel-speed 0.2
    }
}

binds {
    \"Mod+Return\" { spawn \"foot\"; }
}
";

    #[test]
    fn patch_replaces_touchpad_and_adds_mouse() {
        let settings = Settings {
            trackpad_tap: false,
            trackpad_clickfinger: false,
            trackpad_natural_scroll: false,
            trackpad_drag: false,
            mouse_left_handed: true,
            ..Settings::default()
        };
        let patched = patch_config(BASE, &touchpad_block(&settings), &mouse_block(&settings))
            .expect("有 input 段就能补");
        assert!(!patched.contains("        tap\n"), "{patched}");
        assert!(patched.contains("click-method \"buttonareas\""));
        assert!(patched.contains("mouse {"));
        assert!(patched.contains("left-handed"));
        // keyboard 段必须原样留着
        assert!(patched.contains("layout \"us\""));
        // binds 段在 input 后面，不能被吃掉
        assert!(patched.contains("Mod+Return"));
    }

    #[test]
    fn missing_input_block_is_not_rewritten() {
        assert!(patch_config("binds { }\n", "x", "y").is_none());
    }

    #[test]
    fn keyboard_block_replaces_the_xkb_section() {
        let settings = Settings {
            xkb_layout: "us,cn".into(),
            xkb_variant: ",".into(),
            xkb_options: "grp:alt_shift_toggle".into(),
            ..Settings::default()
        };
        let patched = patch_input(
            BASE,
            Some(&keyboard_block(&settings)),
            &touchpad_block(&settings),
            &mouse_block(&settings),
        )
        .expect("有 input 段就能补");
        assert!(patched.contains("layout \"us,cn\""), "{patched}");
        assert!(patched.contains("options \"grp:alt_shift_toggle\""));
        // 旧的 us 布局要被换掉，而不是和新的并存。
        assert!(!patched.contains("layout \"us\"\n"), "{patched}");
        // 触摸板段照样在
        assert!(patched.contains("click-method"));

        // 没有 keyboard 段时补在 input 收尾前。
        let no_keyboard = "input {\n    touchpad {\n        tap\n    }\n}\n";
        let patched = patch_input(
            no_keyboard,
            Some(&keyboard_block(&settings)),
            &touchpad_block(&settings),
            &mouse_block(&settings),
        )
        .expect("缺 segment 也要补");
        assert!(patched.contains("keyboard {"));
        assert!(patched.contains("layout \"us,cn\""));
    }

    #[test]
    fn keyboard_stays_untouched_when_not_requested() {
        let settings = Settings::default();
        let patched =
            patch_config(BASE, &touchpad_block(&settings), &mouse_block(&settings)).expect("patch");
        assert!(patched.contains("layout \"us\""));
        assert_eq!(patched.matches("keyboard {").count(), 1);
    }

    #[test]
    fn ime_profile_lists_every_source_with_a_valid_default() {
        let settings = Settings {
            ime_sources: "keyboard-us, pinyin ,".into(),
            ..Settings::default()
        };
        let profile = ime_profile(&settings);
        assert!(profile.contains("Name=keyboard-us"));
        assert!(profile.contains("Name=pinyin"));
        assert!(profile.contains("DefaultIM=pinyin"));
        assert!(profile.contains("[Groups/0/Items/0]"));
        assert!(profile.contains("[Groups/0/Items/1]"));
        assert!(!profile.contains("Items/2"), "空的输入源不写");

        let off = Settings {
            ime_sources: "pinyin".into(),
            ime_enabled: false,
            ..Settings::default()
        };
        let profile = ime_profile(&Settings {
            ime_sources: "keyboard-us".into(),
            ..off
        });
        assert!(profile.contains("DefaultIM=keyboard-us"));
    }

    #[test]
    fn blocks_encode_current_settings() {
        let settings = Settings {
            trackpad_accel_speed: 0.35,
            trackpad_accel_profile: "flat".into(),
            mouse_accel_speed: -0.4,
            mouse_natural_scroll: false,
            ..Settings::default()
        };
        let touchpad = touchpad_block(&settings);
        assert!(touchpad.contains("accel-profile \"flat\""));
        assert!(touchpad.contains("accel-speed 0.35"));
        let mouse = mouse_block(&settings);
        assert!(mouse.contains("accel-speed -0.40"));
        assert!(!mouse.contains("natural-scroll"));
    }
}
