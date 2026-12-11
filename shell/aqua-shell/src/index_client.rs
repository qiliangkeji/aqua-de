//! 和 `aqua-indexd` 说话的地方。
//!
//! 索引守护进程常驻（`/init` 里拉起），查询是一次性调用：
//!
//! ```text
//! aqua-indexd --query 预算 --limit 30 --json
//! → [{"path":"/home/u/Documents/预算.md","name":"预算.md","kind":"file","why":"name"}]
//! ```
//!
//! 外壳不自己开数据库（WAL 由守护进程持有，多进程读没问题，但没必要把
//! rusqlite 拖进 GUI 进程）。索引没跑、二进制不在、输出坏掉，都只是
//! 返回空列表 —— Spotlight 会退回自己的目录遍历，功能不会因此消失。

use std::path::PathBuf;

/// 守护进程的二进制路径。`AQUA_INDEXD` 覆盖（测试/便携布局）。
///
/// 发行版会把外壳装进 `/usr/bin`，所以先找**和自己同目录**的 `aqua-indexd`，
/// 再退回 Live 镜像的 `/usr/local/bin`。
fn binary() -> PathBuf {
    if let Some(path) = std::env::var_os("AQUA_INDEXD") {
        return PathBuf::from(path);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("aqua-indexd");
            if sibling.is_file() {
                return sibling;
            }
        }
    }
    PathBuf::from("/usr/local/bin/aqua-indexd")
}

/// 索引可用吗：二进制在、而且真的建过索引（`--status` 有 files 行）。
/// 只查一次文件是否存在，不每次搜索都起进程。
pub fn available() -> bool {
    let path = binary();
    path.is_file()
}

/// 问索引要结果。`limit` 是上限；返回绝对路径列表。
pub fn search(query: &str, limit: usize) -> Vec<PathBuf> {
    if !available() || query.trim().is_empty() {
        return Vec::new();
    }
    let output = std::process::Command::new(binary())
        .args(["--query", query, "--limit", &limit.to_string(), "--json"])
        .output();
    let Ok(output) = output else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    parse(&String::from_utf8_lossy(&output.stdout))
}

/// 解析 `--json` 的输出。字段缺失/类型不对的条目直接跳过：
/// 索引版本不一致时宁可少给几条，也不能让 Spotlight 整页崩掉。
pub fn parse(text: &str) -> Vec<PathBuf> {
    let Ok(items) = serde_json::from_str::<Vec<serde_json::Value>>(text) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|item| item.get("path")?.as_str().map(PathBuf::from))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_daemon_output() {
        let text = r#"[{"path":"/h/a.md","name":"a.md","kind":"file","why":"name"},
                       {"path":"/h/b.txt","name":"b.txt","kind":"file","why":"content"}]"#;
        let paths = parse(text);
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[0], PathBuf::from("/h/a.md"));
    }

    #[test]
    fn broken_output_is_empty_not_a_panic() {
        assert!(parse("").is_empty());
        assert!(parse("not json").is_empty());
        assert!(parse("[{\"name\":\"no path\"}]").is_empty());
    }
}
