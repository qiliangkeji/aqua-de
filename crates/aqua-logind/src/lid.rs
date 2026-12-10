//! 合盖状态：`/proc/acpi/button/lid/LID/state` 里就一行 `state: open`。
//!
//! 不是每台机器都有这个文件（台式机没有、部分新机器只有 `LID0`），所以
//! 「读不到」必须是 `None` 而不是 `false` —— 区别是「开着」和「没有盖子」。

use std::path::PathBuf;

fn state_files() -> Vec<PathBuf> {
    let mut files = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc/acpi/button/lid") else {
        return files;
    };
    for entry in entries.flatten() {
        let state = entry.path().join("state");
        if state.exists() {
            files.push(state);
        }
    }
    files
}

/// `Some(true)` = 合上了；`Some(false)` = 开着；`None` = 没有可用的 ACPI lid。
pub fn closed() -> Option<bool> {
    for file in state_files() {
        let Ok(text) = std::fs::read_to_string(&file) else {
            continue;
        };
        if let Some(closed) = parse(&text) {
            return Some(closed);
        }
    }
    None
}

/// 解析 `state: closed` 这类内容。多个盖子里只要有一个合上就算合上：
/// 二合一设备的可拆键盘会多报一个虚拟 lid。
pub fn parse(text: &str) -> Option<bool> {
    let value = text.split_once(':')?.1.trim();
    match value {
        "closed" => Some(true),
        "open" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_both_states() {
        assert_eq!(parse("state:            closed\n"), Some(true));
        assert_eq!(parse("state:  open"), Some(false));
    }

    #[test]
    fn unknown_text_is_none_not_false() {
        assert_eq!(parse("state: unknown"), None);
        assert_eq!(parse("garbage"), None);
        assert_eq!(parse(""), None);
    }
}
