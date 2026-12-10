//! `.desktop` 登录项的纯文本处理（22）。
//!
//! 放在 `cfg(target_os = "linux")` 之外，是为了在开发机上也能跑单元测试：
//! 真正写文件的 `write_autostart` 仍在 portal 的 Linux 模块里，这里只负责
//! 「怎么改一段 desktop 文本」这件事。

/// `autostart_id` 是 desktop file id（不带 `.desktop`）。只允许字母数字、
/// `.`、`-`、`_`，挡住 `/`、`..` 和空串，避免写出 autostart 目录。
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id != "."
        && id != ".."
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_'))
}

/// Desktop Entry 的 `Exec=` 参数转义：含空格或特殊字符时加双引号，
/// `%` 写成 `%%`（否则会被当成字段码）。
pub fn desktop_exec(args: &[String]) -> String {
    args.iter()
        .map(|arg| {
            let arg = arg.replace('%', "%%");
            if arg.is_empty()
                || arg
                    .chars()
                    .any(|ch| ch.is_whitespace() || matches!(ch, '"' | '\'' | '\\' | '$' | '`'))
            {
                let escaped = arg
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
                    .replace('$', "\\$")
                    .replace('`', "\\`");
                format!("\"{escaped}\"")
            } else {
                arg
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// 只改 `[Desktop Entry]` 段里的键，其它行原样保留。
/// `exec` 非空时替换 `Exec=`；返回 `None` 表示文本里没有
/// `[Desktop Entry]`，不能当 autostart 用。
pub fn apply(text: &str, hidden: bool, exec: Option<&str>) -> Option<String> {
    let lines: Vec<String> = text.lines().map(str::to_string).collect();
    let start = lines
        .iter()
        .position(|line| line.trim() == "[Desktop Entry]")?;
    let end = lines
        .iter()
        .enumerate()
        .skip(start + 1)
        .find(|(_, line)| line.trim_start().starts_with('['))
        .map(|(index, _)| index)
        .unwrap_or(lines.len());
    let mut kept = Vec::with_capacity(lines.len() + 3);
    for (index, line) in lines.into_iter().enumerate() {
        let in_section = index > start && index < end;
        let managed = line.trim_start().starts_with("Hidden=")
            || line.trim_start().starts_with("X-GNOME-Autostart-enabled=")
            || (exec.is_some() && line.trim_start().starts_with("Exec="));
        if in_section && managed {
            continue;
        }
        kept.push(line);
    }
    let mut lines = kept;
    let hidden_line = format!("Hidden={hidden}");
    let enabled_line = format!("X-GNOME-Autostart-enabled={}", !hidden);
    lines.insert(start + 1, enabled_line);
    lines.insert(start + 1, hidden_line);
    if let Some(exec) = exec {
        lines.insert(start + 1, format!("Exec={exec}"));
    }
    Some(lines.join("\n") + "\n")
}

/// 没有应用 `.desktop`、但 portal 给了 commandline 时用的最小模板。
pub fn minimal(id: &str) -> String {
    format!("[Desktop Entry]\nType=Application\nName={id}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_ids_that_could_escape_the_directory() {
        assert!(valid_id("org.example.App"));
        assert!(valid_id("firefox-esr_2"));
        assert!(!valid_id(""));
        assert!(!valid_id("."));
        assert!(!valid_id(".."));
        assert!(!valid_id("../evil"));
        assert!(!valid_id("a/b"));
        assert!(!valid_id("a b"));
    }

    #[test]
    fn quotes_exec_arguments() {
        assert_eq!(
            desktop_exec(&["/usr/bin/app".into(), "--flag".into()]),
            "/usr/bin/app --flag"
        );
        assert_eq!(
            desktop_exec(&["/usr/bin/app".into(), "two words".into()]),
            "/usr/bin/app \"two words\""
        );
        assert_eq!(desktop_exec(&["100%".into()]), "100%%");
        assert_eq!(
            desktop_exec(&["a\"b".into()]),
            "\"a\\\"b\""
        );
    }

    #[test]
    fn enables_and_disables_without_touching_other_keys() {
        let source = "[Desktop Entry]\nType=Application\nName=Demo\nExec=demo --old\nIcon=demo\n\n[Desktop Action New]\nName=New\nExec=demo --new\n";
        let enabled = apply(source, false, None).expect("has Desktop Entry");
        assert!(enabled.contains("Hidden=false"));
        assert!(enabled.contains("X-GNOME-Autostart-enabled=true"));
        assert!(enabled.contains("Exec=demo --old"));
        // 第二个段不能被改。
        assert!(enabled.contains("Exec=demo --new"));

        let disabled = apply(&enabled, true, None).expect("still valid");
        assert!(disabled.contains("Hidden=true"));
        assert!(disabled.contains("X-GNOME-Autostart-enabled=false"));
        assert_eq!(disabled.matches("Hidden=").count(), 1);
    }

    #[test]
    fn replaces_exec_only_in_the_desktop_entry_section() {
        let source = "[Desktop Entry]\nType=Application\nExec=old\n[Other]\nExec=keep\n";
        let text = apply(source, false, Some("/new --arg")).expect("has Desktop Entry");
        assert!(text.contains("Exec=/new --arg"));
        assert!(text.contains("Exec=keep"));
        assert!(!text.contains("Exec=old"));
    }

    #[test]
    fn minimal_template_is_a_desktop_entry() {
        let text = minimal("org.example.App");
        assert!(text.contains("[Desktop Entry]"));
        assert!(text.contains("Type=Application"));
        assert!(text.contains("Name=org.example.App"));
        assert!(apply(&text, false, Some("/usr/bin/app")).is_some());
    }

    #[test]
    fn rejects_text_without_desktop_entry() {
        assert!(apply("[Other]\nExec=x\n", false, None).is_none());
    }
}
