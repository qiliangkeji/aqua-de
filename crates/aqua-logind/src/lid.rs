//! 合盖状态：Linux 读 `/proc/acpi/button/lid/LID/state`，FreeBSD 读
//! `hw.acpi.lid_switch_state`（都收在 `aqua_platform::sysinfo` 里）。
//!
//! 不是每台机器都有盖子（台式机没有、部分虚拟机也没有），所以「读不到」必须
//! 是 `None` 而不是 `false` —— 区别是「开着」和「没有盖子」。

/// `Some(true)` = 合上了；`Some(false)` = 开着；`None` = 没有可用的 ACPI lid。
pub fn closed() -> Option<bool> {
    aqua_platform::sysinfo::lid_closed()
}

/// 解析 `state: closed` 这类内容。多个盖子里只要有一个合上就算合上：
/// 二合一设备的可拆键盘会多报一个虚拟 lid。
///
/// 留着这个纯函数是因为它被单元测试直接覆盖，平台层只负责拿到原始值。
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

    #[test]
    fn probe_does_not_panic() {
        let _ = closed();
    }
}