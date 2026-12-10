//! 默认应用（缺口清单 12）：读写 `~/.config/mimeapps.list` 的
//! `[Default Applications]`。
//!
//! 只做“按类别设默认”这一层，不自己解析 `.desktop` 的 `MimeType`：
//! 候选列表来自桥已经索引好的应用，写下去之后由 `xdg-mime query default`
//! 和真正的双击行为验证。文件是共享格式，改一个键不能把别的段/注释吃掉。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// 设置页展示的一类默认应用。
pub struct Category {
    pub key: &'static str,
    pub zh: &'static str,
    pub en: &'static str,
    pub mimes: &'static [&'static str],
}

pub const CATEGORIES: &[Category] = &[
    Category {
        key: "browser",
        zh: "网页浏览器",
        en: "Web browser",
        mimes: &[
            "text/html",
            "x-scheme-handler/http",
            "x-scheme-handler/https",
        ],
    },
    Category {
        key: "mail",
        zh: "邮件",
        en: "Mail",
        mimes: &["x-scheme-handler/mailto"],
    },
    Category {
        key: "image",
        zh: "图片",
        en: "Images",
        mimes: &[
            "image/png",
            "image/jpeg",
            "image/gif",
            "image/webp",
            "image/svg+xml",
        ],
    },
    Category {
        key: "pdf",
        zh: "PDF",
        en: "PDF",
        mimes: &["application/pdf"],
    },
    Category {
        key: "text",
        zh: "文本",
        en: "Text",
        mimes: &["text/plain"],
    },
    Category {
        key: "audio",
        zh: "音频",
        en: "Audio",
        mimes: &[
            "audio/mpeg",
            "audio/flac",
            "audio/ogg",
            "audio/x-wav",
            "audio/mp4",
        ],
    },
    Category {
        key: "video",
        zh: "视频",
        en: "Video",
        mimes: &[
            "video/mp4",
            "video/x-matroska",
            "video/webm",
            "video/quicktime",
        ],
    },
    Category {
        key: "archive",
        zh: "压缩包",
        en: "Archives",
        mimes: &[
            "application/zip",
            "application/x-tar",
            "application/gzip",
            "application/x-7z-compressed",
            "application/x-rar",
        ],
    },
];

pub fn category(key: &str) -> Option<&'static Category> {
    CATEGORIES.iter().find(|category| category.key == key)
}

/// `$XDG_CONFIG_HOME/mimeapps.list`，没有就 `~/.config/mimeapps.list`。
pub fn user_path() -> Option<PathBuf> {
    if let Some(config) = std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(config).join("mimeapps.list"));
    }
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(|home| PathBuf::from(home).join(".config/mimeapps.list"))
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join(".config/mimeapps.list"))
        })
}

/// 用户文件优先；没有用户文件时读系统默认。返回 MIME → desktop id。
pub fn read_defaults() -> BTreeMap<String, String> {
    if let Some(path) = user_path()
        && path.is_file()
        && let Ok(text) = std::fs::read_to_string(&path)
    {
        return parse_defaults(&text);
    }
    for path in [
        "/etc/xdg/mimeapps.list",
        "/usr/share/applications/mimeapps.list",
    ] {
        if let Ok(text) = std::fs::read_to_string(path) {
            return parse_defaults(&text);
        }
    }
    BTreeMap::new()
}

/// 解析 `[Default Applications]`，值可能是 `a.desktop;b.desktop;`，取第一个。
pub fn parse_defaults(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut in_defaults = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_defaults = line == "[Default Applications]";
            continue;
        }
        if !in_defaults || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value
            .split(';')
            .map(str::trim)
            .find(|value| !value.is_empty())
            .unwrap_or("");
        if key.is_empty() || value.is_empty() {
            continue;
        }
        out.insert(key.to_string(), value.to_string());
    }
    out
}

/// 这一类当前绑定的 desktop id（第一个有值的 MIME）。
pub fn desktop_for(category: &Category, defaults: &BTreeMap<String, String>) -> Option<String> {
    category
        .mimes
        .iter()
        .find_map(|mime| defaults.get(*mime).cloned())
}

/// 设置/清除一类默认应用。`desktop_id` 为空表示删掉这一类的绑定，交回系统默认。
pub fn set_default(path: &Path, category: &Category, desktop_id: &str) -> Result<(), String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let updated = rewrite_defaults(&text, category, desktop_id);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| format!("建目录失败：{error}"))?;
    }
    let tmp = path.with_extension("list.aqua-tmp");
    std::fs::write(&tmp, updated).map_err(|error| format!("写临时文件失败：{error}"))?;
    std::fs::rename(&tmp, path).map_err(|error| {
        let _ = std::fs::remove_file(&tmp);
        format!("替换 mimeapps.list 失败：{error}")
    })
}

/// 纯文本改写，单测直接测它，不碰真实 home。
fn rewrite_defaults(text: &str, category: &Category, desktop_id: &str) -> String {
    let header = "[Default Applications]";
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let desktop_id = desktop_id.trim();

    let header_at = lines.iter().position(|line| line.trim() == header);
    let Some(header_at) = header_at else {
        if desktop_id.is_empty() {
            return text.to_string();
        }
        if !lines.is_empty() && lines.last().is_some_and(|line| !line.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.push(header.to_string());
        for mime in category.mimes {
            lines.push(format!("{mime}={desktop_id};"));
        }
        return lines.join("\n") + "\n";
    };

    let section_end = lines
        .iter()
        .enumerate()
        .skip(header_at + 1)
        .find(|(_, line)| line.trim_start().starts_with('['))
        .map(|(index, _)| index)
        .unwrap_or(lines.len());

    let is_category_line = |line: &str| {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            return false;
        }
        trimmed
            .split_once('=')
            .map(|(key, _)| category.mimes.contains(&key.trim()))
            .unwrap_or(false)
    };

    // 先删掉这一类旧键；其它 MIME / 注释 / 段原样保留。
    let mut section: Vec<String> = lines[header_at + 1..section_end]
        .iter()
        .filter(|line| !is_category_line(line))
        .cloned()
        .collect();

    if !desktop_id.is_empty() {
        // 插在段尾，保持用户原有键的顺序；空行只在需要分隔时补。
        while section.last().is_some_and(|line| line.trim().is_empty()) {
            section.pop();
        }
        if !section.is_empty() {
            section.push(String::new());
        }
        for mime in category.mimes {
            section.push(format!("{mime}={desktop_id};"));
        }
    }

    let mut out = Vec::with_capacity(lines.len() + section.len());
    out.extend_from_slice(&lines[..=header_at]);
    out.extend(section);
    // 下一段前留一个空行，避免刚写进去的行和 `[Added Associations]` 粘住。
    if section_end < lines.len() && !out.last().is_some_and(|line| line.trim().is_empty()) {
        out.push(String::new());
    }
    out.extend_from_slice(&lines[section_end..]);
    out.join("\n") + "\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_only_default_applications_and_takes_the_first_value() {
        let text = "\
[Default Applications]
text/html=firefox.desktop;
application/pdf=org.pwmt.zathura.desktop;evince.desktop;

[Added Associations]
text/html=code.desktop;
";
        let defaults = parse_defaults(text);
        assert_eq!(
            defaults.get("text/html").map(String::as_str),
            Some("firefox.desktop")
        );
        assert_eq!(
            defaults.get("application/pdf").map(String::as_str),
            Some("org.pwmt.zathura.desktop")
        );
    }

    #[test]
    fn set_default_replaces_the_category_and_keeps_other_sections() {
        let browser = category("browser").unwrap();
        let text = "\
# 我自己的注释
[Default Applications]
text/html=old.desktop;
application/pdf=zathura.desktop;
image/png=photos.desktop;

[Added Associations]
text/html=code.desktop;
";
        let rewritten = rewrite_defaults(text, browser, "firefox.desktop");
        assert!(rewritten.contains("text/html=firefox.desktop;"));
        assert!(!rewritten.contains("text/html=old.desktop;"));
        assert!(rewritten.contains("application/pdf=zathura.desktop;"));
        assert!(rewritten.contains("image/png=photos.desktop;"));
        assert!(rewritten.contains("[Added Associations]"));
        assert!(rewritten.contains("text/html=code.desktop;"));
        assert!(rewritten.contains("# 我自己的注释"));
    }

    #[test]
    fn set_default_creates_the_section_when_missing() {
        let pdf = category("pdf").unwrap();
        let rewritten = rewrite_defaults("", pdf, "evince.desktop");
        assert!(rewritten.starts_with("[Default Applications]"));
        assert!(rewritten.contains("application/pdf=evince.desktop;"));
    }

    #[test]
    fn clearing_removes_only_the_category_keys() {
        let pdf = category("pdf").unwrap();
        let text = "\
[Default Applications]
application/pdf=evince.desktop;
text/plain=gedit.desktop;
";
        let rewritten = rewrite_defaults(text, pdf, "");
        assert!(!rewritten.contains("application/pdf="));
        assert!(rewritten.contains("text/plain=gedit.desktop;"));
    }

    #[test]
    fn every_category_has_a_unique_key_and_at_least_one_mime() {
        let mut keys = std::collections::BTreeSet::new();
        for category in CATEGORIES {
            assert!(!category.mimes.is_empty(), "{} 没有 MIME", category.key);
            assert!(keys.insert(category.key), "{} 重复", category.key);
        }
    }
}
