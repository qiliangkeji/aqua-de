//! 把 Aqua 的外观（深浅色 / 强调色）同步给外部工具包（6）。
//!
//! 设置页改完外观，只有外壳自己换了皮；GTK / Qt 应用还是浅色，portal 也答
//! 不出 `org.freedesktop.appearance`。这里做三件事：
//!
//! 1. 写 `~/.config/gtk-3.0/settings.ini` 与 `gtk-4.0/settings.ini`
//!    （`gtk-application-prefer-dark-theme` + `gtk-theme-name`）；
//! 2. 调 `gsettings` 更新 GNOME 系应用读的
//!    `org.gnome.desktop.interface color-scheme` / `gtk-theme` / `accent-color`；
//! 3. 写 `~/.config/aqua-de/theme`，给 `aqua-portal` 的 Settings 后端读——
//!    Qt 6.5+、Flatpak 应用都通过 xdg-desktop-portal 问这一份。
//!
//! 所有失败都只记一行日志：外观同步不该反过来把设置页弄崩。

use crate::config::{self, Settings};

/// Aqua 对外暴露的外观状态。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub dark: bool,
    /// sRGB 0..1
    pub accent: (f64, f64, f64),
}

impl Theme {
    pub fn from_settings(settings: &Settings) -> Self {
        let color = settings.aqua().palette.accent.into_rgba8();
        Self {
            dark: settings.appearance.is_dark(),
            accent: (
                f64::from(color[0]) / 255.0,
                f64::from(color[1]) / 255.0,
                f64::from(color[2]) / 255.0,
            ),
        }
    }
}

/// 同步外观；幂等，启动时和每次设置变更都可以调。
pub fn apply(settings: &Settings) {
    if cfg!(test) {
        return;
    }
    let theme = Theme::from_settings(settings);
    write_portal_theme(theme);
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        write_gtk_settings(theme);
        update_gsettings(theme);
    }
}

/// portal 后端读的那份 `theme` 文件。
pub fn theme_path() -> std::path::PathBuf {
    config::config_dir().join("theme")
}

fn write_portal_theme(theme: Theme) {
    let body = format!(
        "# aqua-portal 读取：深浅色 + 强调色（6）\ndark={}\naccent={:.4},{:.4},{:.4}\n",
        if theme.dark { 1 } else { 0 },
        theme.accent.0,
        theme.accent.1,
        theme.accent.2,
    );
    let _ = crate::atomic::write(&theme_path(), body.as_bytes());
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn write_gtk_settings(theme: Theme) {
    let Some(home) = config::home() else {
        return;
    };
    for version in ["gtk-3.0", "gtk-4.0"] {
        let path = home.join(".config").join(version).join("settings.ini");
        if let Err(error) = merge_ini(&path, theme) {
            eprintln!("[theme] 写 {} 失败：{error}", path.display());
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn merge_ini(path: &std::path::Path, theme: Theme) -> std::io::Result<()> {
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<String> = existing.lines().map(str::to_string).collect();
    // 没有 [Settings] 头就补一个——GTK 只认这个组。
    if !lines.iter().any(|line| line.trim() == "[Settings]") {
        lines.insert(0, "[Settings]".to_string());
    }

    let theme_name = if theme.dark {
        "Adwaita-dark"
    } else {
        "Adwaita"
    };
    set_ini_key(
        &mut lines,
        "gtk-application-prefer-dark-theme",
        if theme.dark { "1" } else { "0" },
    );
    set_ini_key(&mut lines, "gtk-theme-name", theme_name);

    let mut text = lines.join("\n");
    text.push('\n');
    crate::atomic::write(path, text.as_bytes())
}

/// 改一行 `key=value`：已有就替换，没有就追加（不重复）。
fn set_ini_key(lines: &mut Vec<String>, key: &str, value: &str) {
    let prefix = format!("{key}=");
    if let Some(line) = lines
        .iter_mut()
        .find(|line| line.trim_start().starts_with(&prefix))
    {
        *line = format!("{key}={value}");
    } else {
        lines.push(format!("{key}={value}"));
    }
}

/// 调 `gsettings` 更新 GTK 生态读的值。
///
/// `accent-color` 只有 GNOME 47+ 的 schema 才有；旧镜像上会失败，
/// 失败就当没有这个键，不影响深浅色。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn update_gsettings(theme: Theme) {
    let scheme = if theme.dark { "prefer-dark" } else { "default" };
    let gtk_theme = if theme.dark {
        "Adwaita-dark"
    } else {
        "Adwaita"
    };
    for (key, value) in [("color-scheme", scheme), ("gtk-theme", gtk_theme)] {
        let _ = std::process::Command::new("gsettings")
            .args(["set", "org.gnome.desktop.interface", key, value])
            .status();
    }
    let accent = format!(
        "'({:.3}, {:.3}, {:.3})'",
        theme.accent.0, theme.accent.1, theme.accent.2
    );
    let _ = std::process::Command::new("gsettings")
        .args([
            "set",
            "org.gnome.desktop.interface",
            "accent-color",
            &accent,
        ])
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_follows_appearance() {
        let mut settings = Settings::default();
        settings.appearance = crate::config::Appearance::Dark;
        let theme = Theme::from_settings(&settings);
        assert!(theme.dark);
        for channel in [theme.accent.0, theme.accent.1, theme.accent.2] {
            assert!((0.0..=1.0).contains(&channel), "强调色要在 0..1: {channel}");
        }

        settings.appearance = crate::config::Appearance::Light;
        assert!(!Theme::from_settings(&settings).dark);
    }

    #[test]
    fn ini_keys_are_replaced_not_duplicated() {
        let mut lines = vec![
            "[Settings]".to_string(),
            "gtk-theme-name=HighContrast".to_string(),
        ];
        set_ini_key(&mut lines, "gtk-theme-name", "Adwaita-dark");
        set_ini_key(&mut lines, "gtk-application-prefer-dark-theme", "1");
        assert_eq!(
            lines
                .iter()
                .filter(|line| line.starts_with("gtk-theme-name="))
                .count(),
            1
        );
        assert!(lines.contains(&"gtk-theme-name=Adwaita-dark".to_string()));
        assert!(lines.contains(&"gtk-application-prefer-dark-theme=1".to_string()));
    }
}
