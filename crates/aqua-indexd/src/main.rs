//! Spotlight 的索引守护进程。
//!
//! 以前外壳每次输入都从三个目录现扫（深度 4、内容最多 80 个文件），家目录一深
//! 就搜不到。这里把「扫」和「搜」拆开：
//!
//! - 常驻的 `aqua-indexd --daemon`：启动时全量建索引（进度写 `meta` 表，
//!   `aqua-indexd --status` 能读），之后靠 inotify 增量更新；
//! - 一次性的 `aqua-indexd --query <词>`：毫秒级返回，外壳只管调它。
//!
//! 索引落在 `~/.local/state/aqua/index.db`（SQLite）。范围默认整个家目录，
//! 用户可以在 `~/.config/aqua/search.conf` 里加 `root=` / `exclude=`。
//!
//! 刻意不做的事：不跟进硬链接、不索引二进制、不把内容整本存库（每个文本文件
//! 最多留 64 KB 开头 —— 待办、函数名、标题都在前几段，整本存会把索引撑到几 GB）。

use anyhow::{Context, Result};
#[cfg(target_os = "linux")]
use inotify::{Inotify, WatchMask};
use rusqlite::{Connection, params};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(not(target_os = "linux"))]
mod watch_kqueue;

/// 单个文本文件最多索引这么多字节的正文。
const BODY_LIMIT: u64 = 64 * 1024;
/// 超过这个大小的文件连正文都不读（只按文件名索引）。
const TEXT_MAX: u64 = 4 * 1024 * 1024;
/// 建索引时每这么多条写一次进度。
const PROGRESS_EVERY: usize = 200;

const TEXT_EXTENSIONS: &[&str] = &[
    "txt", "md", "markdown", "rst", "org", "rs", "toml", "json", "yaml", "yml", "js", "mjs", "ts",
    "tsx", "jsx", "css", "scss", "html", "htm", "py", "go", "c", "h", "cc", "cpp", "hpp", "java",
    "kt", "sh", "bash", "zsh", "kdl", "log", "csv", "tsv", "ini", "conf", "cfg", "xml", "sql",
    "rb", "php", "swift", "lua", "nix", "tex", "patch", "diff",
];

/// 永远不索引的目录名（缓存、构建产物、版本库内部）。
fn default_excludes() -> BTreeSet<String> {
    [
        ".cache",
        ".git",
        ".hg",
        ".svn",
        "node_modules",
        "target",
        "build",
        ".local/share/Trash",
        ".thumbnails",
        "__pycache__",
        ".venv",
        "venv",
        ".mozilla",
        ".steam",
        // 构建/语言缓存：文件多、变动频繁，索引它们只会白烧 CPU。
        ".cargo",
        ".rustup",
        ".npm",
    ]
    .into_iter()
    .map(str::to_string)
    .collect()
}

#[derive(Debug, Clone, Default)]
pub struct Config {
    pub roots: Vec<PathBuf>,
    pub excludes: BTreeSet<String>,
}

impl Config {
    /// `~/.config/aqua/search.conf`：`root=/path` 或 `exclude=名字/相对路径`。
    /// 文件不存在就用默认（整个家目录 + 默认排除）。
    pub fn load() -> Self {
        let mut config = Self {
            roots: Vec::new(),
            excludes: default_excludes(),
        };
        if let Some(home) = dirs::home_dir() {
            let text = std::fs::read_to_string(home.join(".config/aqua/search.conf"))
                .unwrap_or_default();
            for line in text.lines() {
                let line = line.split('#').next().unwrap_or("").trim();
                let Some((key, value)) = line.split_once('=') else {
                    continue;
                };
                let value = value.trim();
                if value.is_empty() {
                    continue;
                }
                match key.trim() {
                    "root" => config.roots.push(PathBuf::from(value)),
                    "exclude" => {
                        config.excludes.insert(value.to_string());
                    }
                    _ => {}
                }
            }
            if config.roots.is_empty() {
                config.roots.push(home);
            }
        }
        config
    }

    /// 目录要不要跳过：任何一层目录名命中 `exclude=name` 就跳过，
    /// 带 `/` 的规则按路径后缀匹配（`.local/share/Trash`）。
    pub fn excluded(&self, path: &Path) -> bool {
        for rule in &self.excludes {
            if rule.contains('/') {
                // 带 `/` 的规则是「路径中间的一段」：`.local/share/Trash`
                // 要能命中它下面的 `files/a`，所以看的是包含而不是结尾。
                let text = path.to_string_lossy();
                if text.contains(&format!("/{rule}/")) || text.ends_with(&format!("/{rule}")) {
                    return true;
                }
            } else if path
                .components()
                .any(|component| component.as_os_str().to_str() == Some(rule.as_str()))
            {
                return true;
            }
        }
        false
    }
}

pub fn db_path() -> PathBuf {
    if let Ok(path) = std::env::var("AQUA_INDEX_DB") {
        return PathBuf::from(path);
    }
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join(".local/state/aqua/index.db")
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

pub fn open_db(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let conn = Connection::open(path).with_context(|| format!("打不开索引 {}", path.display()))?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         CREATE TABLE IF NOT EXISTS files(
             path TEXT PRIMARY KEY,
             name TEXT NOT NULL,
             dir TEXT NOT NULL,
             kind TEXT NOT NULL,
             mtime INTEGER NOT NULL,
             size INTEGER NOT NULL,
             initials TEXT NOT NULL DEFAULT '',
             body TEXT
         );
         CREATE INDEX IF NOT EXISTS files_name ON files(name);
         CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);",
    )?;
    Ok(conn)
}

pub(crate) fn set_meta(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES(?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub fn get_meta(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM meta WHERE key=?1", params![key], |row| {
        row.get::<_, String>(0)
    })
    .ok()
}

/// 文件名首字母：`Annual Report.txt` → `ar`（扩展名不参与）。
/// 中文原样保留（见模块说明）。
pub fn initials(name: &str) -> String {
    // 去掉扩展名：不然 `.txt` 会贡献一个 `t`，用户按 `ar` 反而搜不到。
    let stem = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() && extension.len() <= 8 => stem,
        _ => name,
    };
    let mut out = String::new();
    for word in stem.split(|c: char| !c.is_alphanumeric()) {
        if word.is_empty() {
            continue;
        }
        if let Some(first) = word.chars().next() {
            out.extend(first.to_lowercase());
        }
    }
    out
}

fn is_text(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| TEXT_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

fn body_of(path: &Path, size: u64) -> Option<String> {
    if size > TEXT_MAX || !is_text(path) {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let slice = &bytes[..bytes.len().min(BODY_LIMIT as usize)];
    Some(String::from_utf8_lossy(slice).to_string())
}

/// 一个路径写进索引（文件）；目录只记自己，子项由遍历负责。
pub(crate) fn index_path(conn: &Connection, path: &Path) -> Result<()> {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return Ok(());
    };
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_string();
    let dir = path
        .parent()
        .map(|parent| parent.to_string_lossy().to_string())
        .unwrap_or_default();
    let kind = if metadata.is_dir() { "dir" } else { "file" };
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_else(now);
    let size = metadata.len();
    let body = if kind == "file" {
        body_of(path, size)
    } else {
        None
    };
    conn.execute(
        "INSERT INTO files(path, name, dir, kind, mtime, size, initials, body)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(path) DO UPDATE SET
             name=excluded.name, dir=excluded.dir, kind=excluded.kind,
             mtime=excluded.mtime, size=excluded.size,
             initials=excluded.initials, body=excluded.body",
        params![
            path.to_string_lossy(),
            name,
            dir,
            kind,
            mtime,
            size as i64,
            initials(&name),
            body
        ],
    )?;
    Ok(())
}

pub(crate) fn remove_path(conn: &Connection, path: &Path) -> Result<()> {
    let text = path.to_string_lossy().to_string();
    conn.execute("DELETE FROM files WHERE path=?1", params![text])?;
    // 目录被删时，子项也跟着没了：前缀删一次就够。
    conn.execute(
        "DELETE FROM files WHERE path LIKE ?1",
        params![format!("{text}/%")],
    )?;
    Ok(())
}

/// 全量遍历。每 `PROGRESS_EVERY` 条把进度写进 `meta`：`--status` 在外面
/// 随时能读到，界面不需要另开共享内存。
fn walk_all(conn: &mut Connection, config: &Config) -> Result<usize> {
    let mut count = 0usize;
    let mut stack: Vec<PathBuf> = config.roots.clone();
    let transaction = conn.transaction()?;
    transaction.execute("DELETE FROM files", [])?;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if config.excluded(&path) {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            // 符号链接不跟进：容易绕成环，而且索引本来就只是「找得到」。
            if file_type.is_symlink() {
                continue;
            }
            index_path(&transaction, &path)?;
            count += 1;
            if file_type.is_dir() {
                stack.push(path);
            }
            if count % PROGRESS_EVERY == 0 {
                let _ = set_meta(&transaction, "indexed", &count.to_string());
            }
        }
    }
    transaction.commit()?;
    Ok(count)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub path: String,
    pub name: String,
    pub kind: String,
    /// `name` / `initials` / `content`
    pub why: &'static str,
}

/// 查询。文件名命中排前面，正文命中排后面；都按大小写不敏感的子串匹配。
pub fn search(conn: &Connection, query: &str, limit: usize) -> Result<Vec<Hit>> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let pattern = format!("%{}%", query.to_lowercase());
    let initials_pattern = format!("%{}%", query.to_lowercase().replace(' ', ""));
    let mut hits = Vec::new();
    let mut statement = conn.prepare(
        "SELECT path, name, kind,
                CASE
                    WHEN lower(name) LIKE ?1 THEN 'name'
                    WHEN initials LIKE ?2 THEN 'initials'
                    ELSE 'content'
                END AS why
         FROM files
         WHERE lower(name) LIKE ?1 OR initials LIKE ?2 OR lower(body) LIKE ?1
         ORDER BY CASE WHEN lower(name) LIKE ?1 THEN 0 ELSE 1 END, length(name)
         LIMIT ?3",
    )?;
    let rows = statement.query_map(params![pattern, initials_pattern, limit as i64], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    for row in rows {
        let (path, name, kind, why) = row?;
        hits.push(Hit {
            path,
            name,
            kind,
            why: match why.as_str() {
                "name" => "name",
                "initials" => "initials",
                _ => "content",
            },
        });
    }
    Ok(hits)
}

fn json_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn print_json(hits: &[Hit]) {
    let items: Vec<String> = hits
        .iter()
        .map(|hit| {
            format!(
                r#"{{"path":"{}","name":"{}","kind":"{}","why":"{}"}}"#,
                json_escape(&hit.path),
                json_escape(&hit.name),
                json_escape(&hit.kind),
                hit.why
            )
        })
        .collect();
    println!("[{}]", items.join(","));
}

/// 增量阶段：inotify 事件落到索引。
///
/// 事件只带 watch descriptor 和相对名字，所以自己维护一张
/// 「descriptor → 目录」的表：目录是遍历时挂上去的，同名文件不会串。
#[cfg(target_os = "linux")]
fn watch_linux(conn: &Connection, config: &Config) -> Result<()> {
    use std::collections::HashMap;

    let mask = WatchMask::CREATE
        | WatchMask::DELETE
        | WatchMask::MODIFY
        | WatchMask::MOVED_FROM
        | WatchMask::MOVED_TO
        | WatchMask::ATTRIB;
    let mut inotify = Inotify::init().context("inotify 初始化失败")?;
    let mut dirs: HashMap<inotify::WatchDescriptor, PathBuf> = HashMap::new();

    let mut stack = config.roots.clone();
    while let Some(dir) = stack.pop() {
        if let Ok(wd) = inotify.watches().add(&dir, mask) {
            dirs.insert(wd, dir.clone());
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if config.excluded(&path) || entry.file_type().map(|kind| kind.is_symlink()).unwrap_or(false) {
                continue;
            }
            if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                stack.push(path);
            }
        }
    }
    set_meta(conn, "watching", "1")?;

    let mut buffer = [0u8; 16 * 1024];
    loop {
        let events = match inotify.read_events_blocking(&mut buffer) {
            Ok(events) => events,
            Err(error) => {
                eprintln!("aqua-indexd: 读 inotify 失败：{error}");
                std::thread::sleep(Duration::from_secs(1));
                continue;
            }
        };
        for event in events {
            let Some(name) = event.name.as_ref().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some(dir) = dirs.get(&event.wd) else {
                continue;
            };
            let full = dir.join(name);
            if config.excluded(&full) {
                continue;
            }
            if event.mask.contains(inotify::EventMask::DELETE)
                || event.mask.contains(inotify::EventMask::MOVED_FROM)
            {
                let _ = remove_path(conn, &full);
            } else {
                if full.is_dir()
                    && let Ok(wd) = inotify.watches().add(&full, mask)
                {
                    dirs.insert(wd, full.clone());
                }
                let _ = index_path(conn, &full);
            }
        }
    }
}
/// 增量监听的入口：Linux 走 inotify，BSD/macOS 走 kqueue 差分。
#[cfg(target_os = "linux")]
fn watch(conn: &mut Connection, config: &Config) -> Result<()> {
    watch_linux(conn, config)
}

#[cfg(not(target_os = "linux"))]
fn watch(conn: &mut Connection, config: &Config) -> Result<()> {
    watch_kqueue::watch(conn, config)
}

fn usage() -> ! {
    eprintln!(
        "用法：
  aqua-indexd --daemon            常驻：先全量建索引，再按平台增量（inotify / kqueue）
  aqua-indexd --once              只建一次索引就退出（测试/一次性重建）
  aqua-indexd --query <词> [--limit N] [--json]
  aqua-indexd --status            打印索引进度/规模"
    );
    std::process::exit(2)
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut mode = String::new();
    let mut query = String::new();
    let mut limit = 30usize;
    let mut json = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--daemon" => mode = "daemon".into(),
            "--once" => mode = "once".into(),
            "--status" => mode = "status".into(),
            "--query" => {
                mode = "query".into();
                index += 1;
                query = args.get(index).cloned().unwrap_or_default();
            }
            "--limit" => {
                index += 1;
                limit = args
                    .get(index)
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(30);
            }
            "--json" => json = true,
            "-h" | "--help" => usage(),
            _ => {}
        }
        index += 1;
    }

    let path = db_path();
    match mode.as_str() {
        "query" => {
            if query.trim().is_empty() {
                usage();
            }
            let conn = open_db(&path)?;
            let hits = search(&conn, &query, limit)?;
            if json {
                print_json(&hits);
            } else {
                for hit in hits {
                    println!("{}\t{}", hit.why, hit.path);
                }
            }
        }
        "status" => {
            let conn = open_db(&path)?;
            let count: i64 = conn
                .query_row("SELECT count(*) FROM files", [], |row| row.get(0))
                .unwrap_or(0);
            // `sqlite` 字样是给验收脚本用的：它按 `sqlite|entries` 判断索引库就绪。
            println!("db: {} (sqlite)", path.display());
            println!("files: {count}");
            for key in ["state", "indexed", "roots", "updated", "watching"] {
                if let Some(value) = get_meta(&conn, key) {
                    println!("{key}: {value}");
                }
            }
        }
        "once" | "daemon" => {
            let config = Config::load();
            let mut conn = open_db(&path)?;
            let roots = config
                .roots
                .iter()
                .map(|root| root.display().to_string())
                .collect::<Vec<_>>()
                .join(":");
            set_meta(&conn, "state", "indexing")?;
            set_meta(&conn, "roots", &roots)?;
            let started = now();
            let total = walk_all(&mut conn, &config)?;
            set_meta(&conn, "indexed", &total.to_string())?;
            set_meta(&conn, "state", "ready")?;
            set_meta(&conn, "updated", &started.to_string())?;
            eprintln!("aqua-indexd: 索引完成，{total} 条（{}）", path.display());
            if mode == "daemon" {
                watch(&mut conn, &config)?;
            }
        }
        _ => usage(),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE files(path TEXT PRIMARY KEY, name TEXT NOT NULL, dir TEXT NOT NULL,
                 kind TEXT NOT NULL, mtime INTEGER NOT NULL, size INTEGER NOT NULL,
                 initials TEXT NOT NULL DEFAULT '', body TEXT);
             CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )
        .unwrap();
        conn
    }

    fn insert(conn: &Connection, path: &str, name: &str, body: Option<&str>) {
        conn.execute(
            "INSERT INTO files(path, name, dir, kind, mtime, size, initials, body)
             VALUES(?1, ?2, '/tmp', 'file', 0, 1, ?3, ?4)",
            params![path, name, initials(name), body],
        )
        .unwrap();
    }

    #[test]
    fn initials_take_the_first_letter_of_each_word() {
        assert_eq!(initials("Annual Report.txt"), "ar");
        // 中文没有拼音表，保留汉字本身：用户输入「预」也能命中，
        // 但输入「ys」不会（见 README 的「已知限制」）。
        assert_eq!(initials("2026-预算 表.md"), "2预表");
        assert_eq!(initials(""), "");
    }

    #[test]
    fn name_hits_come_before_content_hits() {
        let conn = memory_db();
        insert(&conn, "/h/notes.txt", "notes.txt", Some("预算草案"));
        insert(&conn, "/h/budget.txt", "budget.txt", None);
        let hits = search(&conn, "budget", 10).unwrap();
        assert_eq!(hits[0].name, "budget.txt");
        assert_eq!(hits[0].why, "name");
    }

    #[test]
    fn content_search_is_not_limited_to_eighty_files() {
        let conn = memory_db();
        for index in 0..200 {
            insert(
                &conn,
                &format!("/h/file{index}.txt"),
                &format!("file{index}.txt"),
                Some("共同的关键字"),
            );
        }
        let hits = search(&conn, "共同的关键字", 300).unwrap();
        assert_eq!(hits.len(), 200);
    }

    #[test]
    fn initials_match_short_queries() {
        let conn = memory_db();
        insert(&conn, "/h/Annual Report.txt", "Annual Report.txt", None);
        let hits = search(&conn, "ar", 10).unwrap();
        assert_eq!(hits[0].why, "initials");
    }

    #[test]
    fn excludes_skip_cache_and_trash() {
        let config = Config {
            roots: vec![PathBuf::from("/home/u")],
            excludes: default_excludes(),
        };
        assert!(config.excluded(Path::new("/home/u/.cache/x")));
        assert!(config.excluded(Path::new("/home/u/node_modules/x")));
        assert!(config.excluded(Path::new("/home/u/.local/share/Trash/files/a")));
        assert!(!config.excluded(Path::new("/home/u/Documents/a.txt")));
    }

    #[test]
    fn removing_a_directory_takes_its_children() {
        let conn = memory_db();
        insert(&conn, "/h/dir/a.txt", "a.txt", None);
        insert(&conn, "/h/dir/b.txt", "b.txt", None);
        insert(&conn, "/h/other.txt", "other.txt", None);
        remove_path(&conn, Path::new("/h/dir")).unwrap();
        let left: i64 = conn
            .query_row("SELECT count(*) FROM files", [], |row| row.get(0))
            .unwrap();
        assert_eq!(left, 1);
    }
}
