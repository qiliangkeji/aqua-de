//! BSD 侧的增量监听：kqueue（`EVFILT_VNODE`）＋目录快照差分。
//!
//! `inotify` 只有 Linux 有。BSD 上能拿到的是 kqueue：给每个目录挂
//! `NOTE_WRITE`/`NOTE_DELETE`/`NOTE_RENAME`，事件来了只知道「这棵树变了」，
//! 不知道「谁变了」，所以事件到达后要对目录树做一次差分，把新增/修改/删除
//! 分别落到索引里。
//!
//! 两个兜底：
//! - 目录数超过 `MAX_WATCHES` 时多余的目录不挂 kqueue（fd 不够），只靠差分；
//! - 事件之后做一次短去抖（连续事件合成一次扫描），避免批量解压时反复全量走树。

use anyhow::{Context, Result};
use rusqlite::Connection;
use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::{Config, index_path, remove_path, set_meta};

/// 最多给这么多目录挂 kqueue（每个目录一个 fd）。
const MAX_WATCHES: usize = 512;
/// 事件去抖：首次事件后等这么久再扫，把同一批事件吃掉。
const DEBOUNCE: Duration = Duration::from_millis(150);

/// 一棵树里每个条目的指纹：大小 + mtime。
type Snapshot = HashMap<PathBuf, (u64, Option<SystemTime>)>;

fn fingerprint(path: &Path) -> Option<(u64, Option<SystemTime>)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()))
}

/// 走一遍所有 root，记下文件与目录的指纹（跳过排除项与符号链接）。
fn snapshot(config: &Config) -> Snapshot {
    let mut map = Snapshot::new();
    let mut stack = config.roots.clone();
    while let Some(dir) = stack.pop() {
        if config.excluded(&dir) {
            continue;
        }
        map.insert(dir.clone(), fingerprint(&dir).unwrap_or((0, None)));
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if config.excluded(&path) {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            map.insert(path.clone(), fingerprint(&path).unwrap_or((0, None)));
            if kind.is_dir() {
                stack.push(path);
            }
        }
    }
    map
}

fn collect_dirs(config: &Config) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut stack = config.roots.clone();
    while let Some(dir) = stack.pop() {
        if dirs.len() >= MAX_WATCHES || config.excluded(&dir) {
            continue;
        }
        dirs.push(dir.clone());
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                stack.push(entry.path());
            }
        }
    }
    dirs
}

/// 把 kqueue 挂到一个目录上，返回要一直活着的 `File`（fd 不能提前关）。
fn register(kq: libc::c_int, dir: &Path) -> Option<File> {
    let file = File::open(dir).ok()?;
    let mut change: libc::kevent = unsafe { std::mem::zeroed() };
    change.ident = file.as_raw_fd() as _;
    change.filter = libc::EVFILT_VNODE;
    // EV_CLEAR：事件报一次就清标志，避免状态位一直挂着重复触发。
    change.flags = libc::EV_ADD | libc::EV_CLEAR;
    change.fflags =
        libc::NOTE_WRITE | libc::NOTE_DELETE | libc::NOTE_RENAME | libc::NOTE_EXTEND | libc::NOTE_ATTRIB;
    let added = unsafe { libc::kevent(kq, &change, 1, std::ptr::null_mut(), 0, std::ptr::null()) };
    if added < 0 {
        return None;
    }
    Some(file)
}

/// 把「新快照 vs 旧快照」的差异写进索引：消失的删、出现的和变了的重建。
fn apply_diff(conn: &Connection, old: &Snapshot, new: &Snapshot) {
    for (path, print) in new {
        match old.get(path) {
            Some(previous) if previous == print => {}
            _ => {
                let _ = index_path(conn, path);
            }
        }
    }
    for path in old.keys() {
        if !new.contains_key(path) {
            let _ = remove_path(conn, path);
        }
    }
}

use std::os::fd::AsRawFd;

/// 常驻：kqueue 等事件，事件到达（或 2 秒超时兜底）后做一次差分。
pub fn watch(conn: &Connection, config: &Config) -> Result<()> {
    let kq = unsafe { libc::kqueue() };
    if kq < 0 {
        anyhow::bail!("kqueue() 失败：{}", std::io::Error::last_os_error());
    }
    let mut held: Vec<File> = Vec::new();
    for dir in collect_dirs(config) {
        if let Some(file) = register(kq, &dir) {
            held.push(file);
        }
    }
    set_meta(conn, "watching", "1")?;
    set_meta(conn, "watched-dirs", &held.len().to_string())?;

    let mut current = snapshot(config);
    let mut events: [libc::kevent; 32] = unsafe { std::mem::zeroed() };
    loop {
        let timeout = libc::timespec { tv_sec: 2, tv_nsec: 0 };
        let count = unsafe {
            libc::kevent(
                kq,
                std::ptr::null(),
                0,
                events.as_mut_ptr(),
                events.len() as _,
                &timeout,
            )
        };
        if count < 0 {
            let error = std::io::Error::last_os_error();
            // EINTR 是信号打断，不算错误。
            if error.raw_os_error() != Some(libc::EINTR) {
                eprintln!("aqua-indexd: kevent 失败：{error}");
                std::thread::sleep(Duration::from_secs(1));
            }
            continue;
        }
        if count == 0 {
            // 超时兜底：content-only 改动（文件内容变、目录项没变）目录上看不到，
            // 靠这一轮把 mtime 变化补上。
            let fresh = snapshot(config);
            apply_diff(conn, &current, &fresh);
            current = fresh;
            continue;
        }
        // 有事件：先去抖，把同一批事件读干净，再扫一次。
        std::thread::sleep(DEBOUNCE);
        let drain = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe {
            libc::kevent(
                kq,
                std::ptr::null(),
                0,
                events.as_mut_ptr(),
                events.len() as _,
                &drain,
            );
        }
        let fresh = snapshot(config);
        apply_diff(conn, &current, &fresh);
        current = fresh;
        // 新目录没有 kqueue 挂着：每轮差分后补挂（已在表里的目录 fd 会重复，无害）。
        let mut known = std::collections::HashSet::new();
        for file in &held {
            known.insert(file.as_raw_fd());
        }
        for dir in collect_dirs(config) {
            if held.len() >= MAX_WATCHES {
                break;
            }
            if let Some(file) = register(kq, &dir) {
                held.push(file);
            }
        }
        let _ = known;
    }
}