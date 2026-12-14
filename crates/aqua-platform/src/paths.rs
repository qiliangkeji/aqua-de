//! 运行期路径：可执行文件位置、运行目录、可移动介质挂载根。
//!
//! Linux 与 FreeBSD 的差别只有三处，但每一处都能让外壳起不来，所以集中在这里：
//!
//! | 用途 | Linux | FreeBSD |
//! | --- | --- | --- |
//! | 自身可执行文件 | `/proc/self/exe` | `sysctl -n kern.proc.pathname`（默认无 procfs） |
//! | 运行目录 | `/run/aqua` | `/var/run/aqua`（`/run` 是指向 `/var/run` 的符号链接，但别赌） |
//! | 介质挂载根 | `/run/media` | `/var/run/media` |

use std::path::PathBuf;

/// 自身可执行文件的绝对路径。拿不到就返回 `None`，调用方回退到 `argv[0]`。
pub fn exe() -> Option<PathBuf> {
    imp::exe()
}

/// 本用户的运行目录（socket、pid、锁文件都放这里）。
pub fn run_dir() -> PathBuf {
    imp::run_dir()
}

/// 可移动介质挂载根：`<run_dir 的父级>/media`。
pub fn media_root() -> PathBuf {
    imp::media_root()
}

#[cfg(target_os = "linux")]
mod imp {
    use std::path::PathBuf;

    pub fn exe() -> Option<PathBuf> {
        std::fs::read_link("/proc/self/exe").ok()
    }

    pub fn run_dir() -> PathBuf {
        PathBuf::from("/run/aqua")
    }

    pub fn media_root() -> PathBuf {
        PathBuf::from("/run/media")
    }
}

#[cfg(target_os = "freebsd")]
mod imp {
    use std::path::PathBuf;
    use std::process::Command;

    pub fn exe() -> Option<PathBuf> {
        // FreeBSD 默认不挂 procfs，`/proc/self/exe` 大概率不存在。
        let out = Command::new("/sbin/sysctl")
            .arg("-n")
            .arg("kern.proc.pathname")
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if path.is_empty() {
            None
        } else {
            Some(PathBuf::from(path))
        }
    }

    pub fn run_dir() -> PathBuf {
        PathBuf::from("/var/run/aqua")
    }

    pub fn media_root() -> PathBuf {
        PathBuf::from("/var/run/media")
    }
}

/// 其它平台（Windows 预览壳）只保证能编译：路径交给临时目录。
#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
mod imp {
    use std::path::PathBuf;

    pub fn exe() -> Option<PathBuf> {
        std::env::current_exe().ok()
    }

    pub fn run_dir() -> PathBuf {
        std::env::temp_dir().join("aqua")
    }

    pub fn media_root() -> PathBuf {
        std::env::temp_dir().join("aqua").join("media")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_root_sits_next_to_run_dir() {
        let run = run_dir();
        let media = media_root();
        assert!(media.ends_with("media"), "media root = {media:?}");
        // 只有在 Linux / FreeBSD 上「运行目录与介质根同父」这个约定才成立。
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        assert_eq!(media.parent(), run.parent(), "两者应挂在同一个父目录下");
        let _ = run;
    }

    #[test]
    fn run_dir_is_absolute() {
        assert!(run_dir().is_absolute());
        assert!(media_root().is_absolute());
    }

    #[test]
    fn exe_is_absolute_when_present() {
        if let Some(path) = exe() {
            assert!(path.is_absolute(), "exe = {path:?}");
        }
    }
}