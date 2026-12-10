//! 原子写：先写临时文件，`fsync`，再 `rename` 覆盖目标。
//!
//! 之前设置、便签、日历、编辑器主文件都是 `std::fs::write` 直接截断目标再写：
//! 保存那一瞬间断电、磁盘满或者进程被杀，留下的就是一个 0 字节或写了一半的
//! 文件——设置全部回到默认，便签/日历直接丢一篇，而且没有任何回滚路径。
//!
//! 这里按「同目录临时文件 → 写满 → fsync → rename → fsync 目录」做，
//! 并且每次覆盖前把旧版本复制成 `<name>.bak`。读取时如果主文件缺失、为空或
//! 解析失败，调用方可以退回 `.bak`，至少拿到上一个完整版本。
//!
//! 约定：
//! - 临时文件必须和目标同目录（跨挂载点 rename 不是原子的，还会失败）；
//! - 失败时保留 `.tmp` 供排查，但不要让它盖掉目标；
//! - 目录 fsync 只在 Unix 上做（Windows 打不开目录句柄，rename 本身已足够）。

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// `settings.conf` → `settings.conf.bak`
pub fn backup_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(".bak");
    path.with_file_name(name)
}

fn temp_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(format!(".tmp{}", std::process::id()));
    path.with_file_name(name)
}

/// 把目录项刷到盘上。失败不算写入失败（有的文件系统不支持目录 fsync）。
fn sync_dir(dir: Option<&Path>) {
    #[cfg(unix)]
    {
        if let Some(dir) = dir {
            if let Ok(handle) = fs::File::open(dir) {
                let _ = handle.sync_all();
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
}

/// 原子写一份文件；父目录不存在会自动建。
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let temp = temp_path(path);
    // 上一轮崩溃可能留下同名 tmp；它没有价值，直接清掉。
    let _ = fs::remove_file(&temp);

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    // 目标已存在时沿用它的权限位，避免 rename 之后从 0600 变 0644（或反过来）。
    if let Ok(meta) = fs::metadata(path) {
        let _ = file.set_permissions(meta.permissions());
    }
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);

    match fs::rename(&temp, path) {
        Ok(()) => {
            sync_dir(path.parent());
            Ok(())
        }
        Err(error) => {
            // 目标没被破坏，tmp 留着给用户/诊断看；不要吞掉原因。
            Err(error)
        }
    }
}

/// 把现有文件另存为 `.bak`（同样走临时文件 + rename，避免备份本身被写坏）。
pub fn backup(path: &Path) -> io::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let target = backup_path(path);
    let temp = temp_path(&target);
    let _ = fs::remove_file(&temp);
    fs::copy(path, &temp)?;
    if let Ok(handle) = fs::File::open(&temp) {
        let _ = handle.sync_all();
    }
    fs::rename(&temp, &target)?;
    sync_dir(target.parent());
    Ok(())
}

/// 先备份再原子写：新内容是「当前版本」，`.bak` 是「上一个版本」。
pub fn write_with_backup(path: &Path, bytes: &[u8]) -> io::Result<()> {
    // 备份失败不该挡住真正要保存的内容：用户此刻的修改更重要。
    let _ = backup(path);
    write(path, bytes)
}

/// 读主文件；缺失/为空时退回 `.bak`。返回 `(内容, 是否来自备份)`。
pub fn read_bytes_recovering(path: &Path) -> Option<(Vec<u8>, bool)> {
    if let Ok(bytes) = fs::read(path) {
        if !bytes.is_empty() {
            return Some((bytes, false));
        }
    }
    let backup = fs::read(backup_path(path)).ok()?;
    (!backup.is_empty()).then_some((backup, true))
}

/// 文本版本；非 UTF-8 时按 lossy 解码（配置/笔记都是 UTF-8，坏字节不该让整个文件读不出来）。
pub fn read_text_recovering(path: &Path) -> Option<(String, bool)> {
    read_bytes_recovering(path)
        .map(|(bytes, from_backup)| (String::from_utf8_lossy(&bytes).to_string(), from_backup))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aqua-atomic-{}-{}-{name}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn write_creates_and_replaces() {
        let dir = scratch("replace");
        let path = dir.join("settings.conf");
        write(&path, b"a=1\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "a=1\n");
        write(&path, b"a=2\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "a=2\n");
        // 没有留下临时文件
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp file left behind: {leftovers:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_keeps_previous_version() {
        let dir = scratch("backup");
        let path = dir.join("notes.md");
        write_with_backup(&path, b"v1").unwrap();
        write_with_backup(&path, b"v2").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "v2");
        assert_eq!(fs::read_to_string(backup_path(&path)).unwrap(), "v1");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_primary_falls_back_to_backup() {
        let dir = scratch("recover");
        let path = dir.join("calendar.json");
        write_with_backup(&path, b"{\"events\":[]}").unwrap();
        write_with_backup(&path, b"{\"events\":[1]}").unwrap();
        // 模拟断电：主文件被截断成 0 字节
        fs::write(&path, b"").unwrap();
        let (text, from_backup) = read_text_recovering(&path).unwrap();
        assert!(from_backup);
        assert_eq!(text, "{\"events\":[]}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_returns_none() {
        let dir = scratch("missing");
        assert!(read_text_recovering(&dir.join("nope.conf")).is_none());
        let _ = fs::remove_dir_all(&dir);
    }
}
