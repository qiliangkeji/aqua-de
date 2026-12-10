//! 登录项（22）：`~/.config/autostart` 与 `/etc/xdg/autostart` 的 `.desktop`。
//!
//! 这里只做「列出来 + 开关 + 删除用户覆盖」三件事：
//! - 用户目录里的同名文件覆盖系统目录（XDG 的规矩）；
//! - 禁用不删系统文件，而是在 `~/.config/autostart` 写一份 `Hidden=true` 的覆盖；
//! - 启用就是把覆盖里的 `Hidden=` 去掉，覆盖和系统文件一样时直接删掉覆盖。
//!
//! 真正的启动在 `tools/aqua-session` 里（niri 起来 3 秒后按同一套目录遍历），
//! 所以两边对 `Hidden` 的判断必须一致：只认 `Hidden=true`（大小写不敏感）。

use std::path::{Path, PathBuf};

use crate::config;

/// 一个登录项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// `.desktop` 文件名（含扩展名），开关时按它找文件。
    pub id: String,
    pub name: String,
    pub exec: String,
    /// 图标名或绝对路径；界面按名字找内置图标。
    pub icon: String,
    pub enabled: bool,
    /// 用户目录里有覆盖文件（删除按钮只对这种生效）。
    pub user_owned: bool,
    /// 实际生效的文件（用户覆盖优先）。
    pub path: PathBuf,
}

impl Entry {
    /// 启动命令（给「显示命令」用）。
    pub fn command(&self) -> &str {
        &self.exec
    }
}

fn user_dir() -> Option<PathBuf> {
    config::home().map(|home| home.join(".config/autostart"))
}

fn system_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(data_dirs) = std::env::var_os("XDG_CONFIG_DIRS") {
        for dir in std::env::split_paths(&data_dirs) {
            dirs.push(dir.join("autostart"));
        }
    }
    dirs.push(PathBuf::from("/etc/xdg/autostart"));
    dirs
}

/// 列出所有登录项：用户覆盖优先，按名字排序。
pub fn list() -> Vec<Entry> {
    let mut entries: Vec<Entry> = Vec::new();
    let user = user_dir();

    if let Some(user) = &user {
        for entry in scan_dir(user) {
            upsert(&mut entries, entry);
        }
    }
    for dir in system_dirs() {
        for entry in scan_dir(&dir) {
            // 用户目录里的同名项已经覆盖了系统项。
            if !entries.iter().any(|existing| existing.id == entry.id) {
                entries.push(entry);
            }
        }
    }

    entries.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    entries
}

fn upsert(entries: &mut Vec<Entry>, entry: Entry) {
    if let Some(slot) = entries.iter_mut().find(|existing| existing.id == entry.id) {
        *slot = entry;
    } else {
        entries.push(entry);
    }
}

fn scan_dir(dir: &Path) -> Vec<Entry> {
    let Ok(read) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let user = user_dir().is_some_and(|user| user == dir);
    read.filter_map(Result::ok)
        .filter_map(|item| {
            let path = item.path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("desktop") {
                return None;
            }
            let id = path.file_name()?.to_string_lossy().into_owned();
            let text = std::fs::read_to_string(&path).ok()?;
            let parsed = parse(&text);
            // NoDisplay 的项（内部助手）不该出现在设置里。
            if parsed.no_display {
                return None;
            }
            Some(Entry {
                id,
                name: parsed.name.unwrap_or_else(|| "未命名登录项".to_string()),
                exec: parsed.exec.unwrap_or_default(),
                icon: parsed.icon.unwrap_or_default(),
                enabled: !parsed.hidden,
                user_owned: user,
                path,
            })
        })
        .collect()
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Parsed {
    name: Option<String>,
    exec: Option<String>,
    icon: Option<String>,
    hidden: bool,
    no_display: bool,
}

/// 只读 `[Desktop Entry]` 段；其他段（Desktop Action）里的同名键不算。
fn parse(text: &str) -> Parsed {
    let mut parsed = Parsed::default();
    let mut in_entry = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "Name" => parsed.name = Some(value.to_string()),
            "Exec" => parsed.exec = Some(value.to_string()),
            "Icon" => parsed.icon = Some(value.to_string()),
            "Hidden" => parsed.hidden = value.eq_ignore_ascii_case("true"),
            "NoDisplay" => parsed.no_display = value.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }
    parsed
}

/// 写回一份 `Hidden=` 值：保留原文件其他行。
fn set_hidden(text: &str, hidden: bool) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut in_entry = false;
    let mut wrote = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            if in_entry && !wrote {
                out.push_str(if hidden { "Hidden=true\n" } else { "" });
                wrote = true;
            }
            in_entry = trimmed == "[Desktop Entry]";
        }
        if in_entry && trimmed.starts_with("Hidden=") {
            if !wrote {
                if hidden {
                    out.push_str("Hidden=true\n");
                }
                wrote = true;
            }
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    if in_entry && !wrote && hidden {
        out.push_str("Hidden=true\n");
    }
    out
}

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && !id.contains('/')
        && !id.contains('\\')
        && id.ends_with(".desktop")
        && id != ".desktop"
}

/// 开关一个登录项。系统项通过写用户覆盖来禁用/启用。
pub fn set_enabled(id: &str, enabled: bool) -> Result<(), String> {
    if !safe_id(id) {
        return Err("非法的登录项文件名".to_string());
    }
    let Some(user) = user_dir() else {
        return Err("没有家目录，改不了登录项".to_string());
    };
    let user_path = user.join(id);

    let (path, text) = if user_path.exists() {
        (
            user_path.clone(),
            std::fs::read_to_string(&user_path)
                .map_err(|error| format!("读不到 {}：{error}", user_path.display()))?,
        )
    } else {
        let source = system_dirs()
            .into_iter()
            .map(|dir| dir.join(id))
            .find(|path| path.exists())
            .ok_or_else(|| format!("找不到登录项 {id}"))?;
        (
            user_path.clone(),
            std::fs::read_to_string(&source)
                .map_err(|error| format!("读不到 {}：{error}", source.display()))?,
        )
    };

    std::fs::create_dir_all(&user)
        .map_err(|error| format!("建不了 {}：{error}", user.display()))?;

    if enabled {
        // 用户覆盖去掉 Hidden 后如果和系统文件一样，删掉覆盖更干净。
        let stripped = set_hidden(&text, false);
        let same_as_system = system_dirs().into_iter().any(|dir| {
            std::fs::read_to_string(dir.join(id))
                .map(|system| system.trim() == stripped.trim())
                .unwrap_or(false)
        });
        if same_as_system && path == user_path {
            let _ = std::fs::remove_file(&path);
            return Ok(());
        }
        std::fs::write(&path, stripped)
            .map_err(|error| format!("写不了 {}：{error}", path.display()))
    } else {
        std::fs::write(&path, set_hidden(&text, true))
            .map_err(|error| format!("写不了 {}：{error}", path.display()))
    }
}

/// 删除用户覆盖（系统项恢复默认；用户自己的项就是移除）。
pub fn remove(id: &str) -> Result<(), String> {
    if !safe_id(id) {
        return Err("非法的登录项文件名".to_string());
    }
    let Some(user) = user_dir() else {
        return Err("没有家目录，删不了登录项".to_string());
    };
    let path = user.join(id);
    if path.exists() {
        std::fs::remove_file(&path).map_err(|error| format!("删不了 {}：{error}", path.display()))
    } else {
        Ok(())
    }
}

/// 从任意 `.desktop` 复制一份进用户目录（“添加”用）。
pub fn add_from(source: &Path) -> Result<(), String> {
    let Some(id) = source
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
    else {
        return Err("这个文件没有文件名".to_string());
    };
    if !safe_id(&id) {
        return Err("只能添加 .desktop 文件".to_string());
    }
    let Some(user) = user_dir() else {
        return Err("没有家目录，加不了登录项".to_string());
    };
    std::fs::create_dir_all(&user)
        .map_err(|error| format!("建不了 {}：{error}", user.display()))?;
    std::fs::copy(source, user.join(id))
        .map(|_| ())
        .map_err(|error| format!("复制失败：{error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_desktop_entry_section_only() {
        let text = "\
[Desktop Entry]
Name=Test App
Exec=sleep 60
Icon=test
Hidden=false

[Desktop Action new]
Name=New Window
Exec=test --new
";
        let parsed = parse(text);
        assert_eq!(parsed.name.as_deref(), Some("Test App"));
        assert_eq!(parsed.exec.as_deref(), Some("sleep 60"));
        assert_eq!(parsed.icon.as_deref(), Some("test"));
        assert!(!parsed.hidden);
    }

    #[test]
    fn hidden_is_case_insensitive() {
        assert!(parse("[Desktop Entry]\nHidden=TRUE\n").hidden);
        assert!(!parse("[Desktop Entry]\nHidden=false\n").hidden);
    }

    #[test]
    fn disabling_replaces_hidden_and_then_removes_it() {
        let text = "[Desktop Entry]\nName=Test\nExec=sleep 60\nHidden=false\nIcon=x\n";
        let disabled = set_hidden(text, true);
        assert!(disabled.contains("Hidden=true"));
        assert!(!disabled.contains("Hidden=false"));
        let enabled = set_hidden(&disabled, false);
        assert!(!enabled.contains("Hidden="));
        // 其他键必须还在。
        assert!(enabled.contains("Exec=sleep 60"));
        assert!(enabled.contains("Icon=x"));
    }

    #[test]
    fn disabled_without_existing_hidden_appends_it() {
        let text = "[Desktop Entry]\nName=Test\nExec=sleep 60\n";
        let disabled = set_hidden(text, true);
        assert!(disabled.contains("Hidden=true"));
        assert!(disabled.contains("Exec=sleep 60"));
    }

    #[test]
    fn rejects_paths_pretending_to_be_ids() {
        assert!(!safe_id("../evil.desktop"));
        assert!(!safe_id("evil.sh"));
        assert!(safe_id("test.desktop"));
    }
}
