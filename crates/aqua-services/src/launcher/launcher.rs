use super::Application;
use anyhow::{Context, Result};
use arc_swap::ArcSwap;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use std::os::unix::ffi::OsStrExt;
#[cfg(target_os = "linux")]
use std::os::unix::io::{AsFd, AsRawFd, BorrowedFd, RawFd};
#[cfg(target_os = "linux")]
use tokio::io::unix::AsyncFd;

#[cfg(target_os = "linux")]
struct InotifyFd(RawFd);

#[cfg(target_os = "linux")]
impl AsRawFd for InotifyFd {
    fn as_raw_fd(&self) -> RawFd {
        self.0
    }
}

#[cfg(target_os = "linux")]
impl AsFd for InotifyFd {
    fn as_fd(&self) -> BorrowedFd<'_> {
        unsafe { BorrowedFd::borrow_raw(self.0) }
    }
}

#[cfg(target_os = "linux")]
impl Drop for InotifyFd {
    fn drop(&mut self) {
        if self.0 >= 0 {
            unsafe {
                libc::close(self.0);
            }
        }
    }
}

#[derive(Clone)]
pub struct LauncherService {
    apps: Arc<ArcSwap<Vec<Application>>>,
    changed: tokio::sync::broadcast::Sender<()>,
}

impl Default for LauncherService {
    fn default() -> Self {
        let (changed, _) = tokio::sync::broadcast::channel(16);
        Self {
            apps: Arc::new(ArcSwap::from_pointee(Vec::new())),
            changed,
        }
    }
}

impl LauncherService {
    pub fn get_application_dirs() -> Vec<PathBuf> {
        let mut app_dirs = vec![
            PathBuf::from("/usr/share/applications"),
            PathBuf::from("/usr/local/share/applications"),
            PathBuf::from("/var/lib/flatpak/exports/share/applications"),
            PathBuf::from("/var/lib/snapd/desktop/applications"),
        ];

        // 厂商自带的应用（ElyOffice、WPS、各种国产套件）常常只装到
        // `/opt/<厂商>/share/applications`，不往 /usr/share 里放。
        // 只按 /opt 一层扫，不递归整个 /opt：那里动辄几百 MB 的数据目录。
        if let Ok(entries) = std::fs::read_dir("/opt") {
            for entry in entries.flatten() {
                let base = entry.path();
                for sub in ["share/applications", "applications"] {
                    let path = base.join(sub);
                    if path.is_dir() && !app_dirs.contains(&path) {
                        app_dirs.push(path);
                    }
                }
            }
        }

        if let Some(home) = dirs::home_dir() {
            app_dirs.push(home.join(".local/share/applications"));
            app_dirs.push(home.join(".local/share/flatpak/exports/share/applications"));
            app_dirs.push(home.join(".local/share/snap/desktop/applications"));
        }

        if let Ok(xdg_dirs) = std::env::var("XDG_DATA_DIRS") {
            for dir in xdg_dirs.split(':') {
                let path = Path::new(dir).join("applications");
                if !app_dirs.contains(&path) {
                    app_dirs.push(path);
                }
            }
        }

        app_dirs
    }

    pub fn new() -> Self {
        let service = Self::default();

        let service_clone = service.clone();
        crate::spawn_tokio(async move {
            let _ = service_clone.refresh().await;

            // 目录监听分平台：Linux 走 inotify（秒级响应）；FreeBSD 内核没有
            // inotify，改用目录签名轮询（装应用是低频动作，2 秒延迟无感）。
            #[cfg(target_os = "linux")]
            {
                Self::watch_inotify(service_clone.clone()).await;
                // inotify 句柄失效时退到 300 秒兜底刷新。
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(300)).await;
                    if let Err(err) = service_clone.refresh().await {
                        crate::log_warn!(
                            "LAUNCHER",
                            "LauncherService periodic refresh warning: {err}"
                        );
                    }
                }
            }
            #[cfg(not(target_os = "linux"))]
            {
                Self::watch_poll(service_clone.clone()).await;
            }
        });

        service
    }

    /// Linux：inotify 监听应用目录，有增删改名就重扫。
    ///
    /// 句柄读不出来（fd 失效、被外部关掉）时返回，让调用方退到 300 秒兜底。
    #[cfg(target_os = "linux")]
    async fn watch_inotify(service: Self) {
        let inotify_fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if inotify_fd < 0 {
            return;
        }
        let watcher = InotifyFd(inotify_fd);
        let dirs_to_watch = Self::get_application_dirs();
        for dir in &dirs_to_watch {
            if dir.exists()
                && let Ok(cpath) = std::ffi::CString::new(dir.as_os_str().as_bytes())
            {
                unsafe {
                    libc::inotify_add_watch(
                        inotify_fd,
                        cpath.as_ptr(),
                        libc::IN_CREATE
                            | libc::IN_DELETE
                            | libc::IN_MOVED_TO
                            | libc::IN_MOVED_FROM
                            | libc::IN_CLOSE_WRITE,
                    );
                }
            }
        }

        let Ok(mut async_fd) = (unsafe { AsyncFd::register(watcher) }) else {
            return;
        };
        let mut buf = [0u8; 4096];
        let fd = async_fd.get_ref().as_raw_fd();
        loop {
            let mut guard = match async_fd.readable_mut().await {
                Ok(g) => g,
                Err(_) => return,
            };
            let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            guard.clear_ready();
            if n <= 0 {
                if n == 0 {
                    return;
                }
                let err = std::io::Error::last_os_error();
                if err.kind() != std::io::ErrorKind::WouldBlock {
                    return;
                }
                continue;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            while unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) } > 0 {}
            if let Err(err) = service.refresh().await {
                crate::log_warn!("LAUNCHER", "LauncherService inotify refresh warning: {err}");
            }
        }
    }

    /// FreeBSD：内核没有 inotify，按目录签名（mtime + 条目数）轮询。
    ///
    /// 只 stat 个位数的应用目录，2 秒一次的成本可以忽略；装应用、改 .desktop
    /// 都是低频动作，秒级延迟用户感知不到。
    #[cfg(not(target_os = "linux"))]
    async fn watch_poll(service: Self) {
        let mut last = Self::dir_signature();
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let now = Self::dir_signature();
            if now == last {
                continue;
            }
            last = now;
            if let Err(err) = service.refresh().await {
                crate::log_warn!("LAUNCHER", "LauncherService poll refresh warning: {err}");
            }
        }
    }

    /// 应用目录的签名：每个目录的 mtime 与条目数。
    fn dir_signature() -> Vec<(PathBuf, Option<std::time::SystemTime>, usize)> {
        let mut out = Vec::new();
        for dir in Self::get_application_dirs() {
            let mtime = std::fs::metadata(&dir)
                .ok()
                .and_then(|meta| meta.modified().ok());
            let count = std::fs::read_dir(&dir)
                .map(|entries| entries.flatten().count())
                .unwrap_or(0);
            out.push((dir, mtime, count));
        }
        out
    }

    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<()> {
        self.changed.subscribe()
    }

    pub fn get_apps(&self) -> Arc<Vec<Application>> {
        self.apps.load_full()
    }

    pub fn search(&self, query: &str) -> Vec<Application> {
        let apps_arc = self.apps.load();

        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return (**apps_arc).clone();
        }

        apps_arc
            .iter()
            .filter(|app| {
                app.name.to_lowercase().contains(&q)
                    || app
                        .generic_name
                        .as_ref()
                        .map_or(false, |g| g.to_lowercase().contains(&q))
                    || app
                        .comment
                        .as_ref()
                        .map_or(false, |c| c.to_lowercase().contains(&q))
                    || app.keywords.iter().any(|k| k.to_lowercase().contains(&q))
                    || app.exec.to_lowercase().contains(&q)
            })
            .cloned()
            .collect()
    }

    pub fn launch_app(app: &Application) -> Result<()> {
        let clean_exec = Self::clean_exec_command(&app.exec);
        if clean_exec.is_empty() {
            anyhow::bail!("Empty exec command");
        }

        // 家目录写不进去时，应用连自己的配置目录都建不出来：Chrome 会直接退出、
        // 一行日志不留（它的 stderr 被下面的 `>/dev/null` 收走了），主题 / dconf
        // 则报 Permission denied。与其发一个注定失败的子进程，不如把原因摊开。
        if let Some(home) = dirs::home_dir()
            && let Ok(cpath) = std::ffi::CString::new(home.as_os_str().as_bytes())
            && unsafe { libc::access(cpath.as_ptr(), libc::W_OK | libc::X_OK) } != 0
        {
            anyhow::bail!(
                "家目录 {} 不可写，应用建不了配置目录",
                home.display()
            );
        }

        let cmd_str = if app.terminal {
            let term = crate::AppConfig::load().defaults.terminal;
            format!("{term} -e {clean_exec} >/dev/null 2>&1 &")
        } else {
            format!("{clean_exec} >/dev/null 2>&1 &")
        };

        crate::log_info!("LAUNCHER", "Launching app '{}': {cmd_str}", app.name);

        let mut command = std::process::Command::new("sh");
        if let Some(home) = dirs::home_dir() {
            command.current_dir(home);
        }
        command
            .arg("-c")
            .arg(&cmd_str)
            .spawn()
            .context("Failed to launch application")?;

        Ok(())
    }

    pub async fn refresh(&self) -> Result<()> {
        let app_dirs = Self::get_application_dirs();

        let mut discovered: HashMap<String, Application> = HashMap::new();

        let icon_map = tokio::task::spawn_blocking(Self::build_icon_map)
            .await
            .context("Failed to index launcher icons")?;

        // 先把用户丢在下载目录 / ~/Applications 里的 AppImage 登记成 .desktop，
        // 否则它们永远不会出现在启动台里（AppImage 不自带菜单项）。
        Self::ensure_appimage_entries().await;

        for dir in app_dirs {
            if !dir.exists() {
                continue;
            }

            let mut files: Vec<PathBuf> = Vec::new();
            Self::collect_desktop_files(&dir, 2, &mut files);

            for path in files {
                match Self::parse_desktop_file(&path, &icon_map).await {
                    Ok(app) => {
                        discovered.entry(app.id.clone()).or_insert(app);
                    }
                    Err(err) => {
                        // 每个文件只抱怨一次：refresh 每 5 分钟跑一次，刷屏没意义。
                        if Self::note_skipped_entry(&path) {
                            crate::log_info!("LAUNCHER", "跳过 {}：{err}", path.display());
                        }
                    }
                }
            }
        }

        let mut app_list: Vec<Application> = discovered.into_values().collect();
        app_list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));

        crate::log_info!(
            "LAUNCHER",
            "Indexed {} desktop applications",
            app_list.len()
        );

        self.apps.store(Arc::new(app_list));
        let _ = self.changed.send(());

        Ok(())
    }

    /// 递归收集 `*.desktop`（厂商目录偶尔会再分一层子目录）。
    fn collect_desktop_files(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if depth > 1 {
                    Self::collect_desktop_files(&path, depth - 1, out);
                }
                continue;
            }
            if path.extension().and_then(|ext| ext.to_str()) == Some("desktop") {
                out.push(path);
            }
        }
    }

    /// 记一笔「这个 .desktop 被跳过了」，同一路径只返回一次 true。
    fn note_skipped_entry(path: &Path) -> bool {
        use std::sync::Mutex;
        static SEEN: std::sync::OnceLock<Mutex<std::collections::HashSet<PathBuf>>> =
            std::sync::OnceLock::new();
        let seen = SEEN.get_or_init(|| Mutex::new(std::collections::HashSet::new()));
        let mut seen = match seen.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        seen.insert(path.to_path_buf())
    }

    /// 没有 `.desktop` 的应用：把用户下载的 `*.AppImage` 登记成菜单项。
    ///
    /// AppImage 是单文件程序，解压即用，但不会自己装菜单入口——用户「明明
    /// 放在下载目录里」却在启动台找不到，就是缺这一步。这里扫描常见目录，
    /// 给每个 AppImage 写一个 `~/.local/share/applications/aqua-appimage-*.desktop`
    /// 桩文件（带 `X-Aqua-AppImage=1` 标记），之后走正常的索引/启动链路。
    async fn ensure_appimage_entries() {
        let Some(home) = dirs::home_dir() else {
            return;
        };
        Self::register_appimages(&home);
    }

    /// `ensure_appimage_entries` 的实际实现（单独拆出来，测试能塞临时家目录）。
    fn register_appimages(home: &Path) {
        let mut scan_dirs = vec![
            home.join("Applications"),
            home.join("Downloads"),
            home.join("下载"),
            home.join("Desktop"),
            home.join("桌面"),
            home.join(".local/bin"),
            PathBuf::from("/opt"),
        ];
        // `/opt/<厂商>/` 里直接放 AppImage 也很常见（ElyOffice 的固定安装就是这样），
        // 所以 /opt 再看一层子目录。
        if let Ok(entries) = std::fs::read_dir("/opt") {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    scan_dirs.push(path);
                }
            }
        }
        scan_dirs.retain(|dir| dir.is_dir());

        let target_dir = home.join(".local/share/applications");

        for dir in scan_dirs {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let name = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or_default();
                if !name.to_lowercase().ends_with(".appimage") {
                    continue;
                }

                let slug: String = name
                    .trim_end_matches(".AppImage")
                    .trim_end_matches(".appimage")
                    .chars()
                    .map(|c| {
                        if c.is_alphanumeric() || c == '-' || c == '_' {
                            c
                        } else {
                            '-'
                        }
                    })
                    .collect();
                let slug = if slug.is_empty() {
                    "appimage".to_string()
                } else {
                    slug
                };
                let stub = target_dir.join(format!("aqua-appimage-{slug}.desktop"));
                let exec = format!("\"{}\" %U", path.display());
                if let Ok(existing) = std::fs::read_to_string(&stub)
                    && existing.contains(&exec)
                {
                    continue;
                }
                if std::fs::create_dir_all(&target_dir).is_err() {
                    return;
                }
                let body = format!(
                    "[Desktop Entry]\nType=Application\nName={title}\nComment=AppImage 应用\nExec={exec}\nIcon=application-x-executable\nTerminal=false\nCategories=Utility;\nX-Aqua-AppImage=1\nX-Aqua-AppImage-Path={path}\n",
                    title = slug,
                    exec = exec,
                    path = path.display()
                );
                match std::fs::write(&stub, body) {
                    Ok(()) => crate::log_info!(
                        "LAUNCHER",
                        "发现 AppImage，已登记到启动台：{}",
                        path.display()
                    ),
                    Err(err) => crate::log_warn!(
                        "LAUNCHER",
                        "AppImage 登记失败 {}：{err}",
                        path.display()
                    ),
                }
            }
        }
    }

    fn clean_exec_command(exec: &str) -> String {
        exec.split_whitespace()
            .filter(|arg| !arg.starts_with('%'))
            .collect::<Vec<_>>()
            .join(" ")
    }
    fn build_icon_map() -> HashMap<String, PathBuf> {
        let mut base_dirs = vec![
            PathBuf::from("/usr/share/icons"),
            PathBuf::from("/usr/share"),
            PathBuf::from("/usr/local/share/icons"),
            PathBuf::from("/usr/local/share"),
            PathBuf::from("/var/lib/flatpak/exports/share/icons"),
        ];
        if let Some(home) = dirs::home_dir() {
            base_dirs.push(home.join(".local/share/icons"));
            base_dirs.push(home.join(".local/share/flatpak/exports/share/icons"));
        }
        if let Some(data) = dirs::data_dir() {
            base_dirs.push(data.join("icons"));
            base_dirs.push(data.join("flatpak/exports/share/icons"));
        }
        if let Ok(directories) = std::env::var("XDG_DATA_DIRS") {
            for directory in directories
                .split(':')
                .filter(|directory| !directory.is_empty())
            {
                let base = PathBuf::from(directory);
                for path in [base.join("icons"), base] {
                    if !base_dirs.contains(&path) {
                        base_dirs.push(path);
                    }
                }
            }
        }
        Self::index_icon_roots(base_dirs)
    }

    fn index_icon_roots(base_dirs: Vec<PathBuf>) -> HashMap<String, PathBuf> {
        let mut map = HashMap::new();
        let subdirs = [
            "hicolor/scalable/apps",
            "hicolor/scalable/categories",
            "hicolor/scalable/preferences",
            "hicolor/512x512/apps",
            "hicolor/256x256/apps",
            "hicolor/128x128/apps",
            "hicolor/96x96/apps",
            "hicolor/64x64/apps",
            "hicolor/48x48/apps",
            "hicolor/32x32/apps",
            "hicolor/24x24/apps",
            "hicolor/16x16/apps",
            "breeze/apps/48",
            "breeze/apps/32",
            "breeze-dark/apps/48",
            "breeze-dark/apps/32",
            "pixmaps",
        ];
        for base in base_dirs {
            for subdir in &subdirs {
                let dir = base.join(subdir);
                if let Ok(entries) = std::fs::read_dir(&dir) {
                    for entry in entries.flatten() {
                        let path = entry.path();
                        if path.is_file()
                            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
                        {
                            map.entry(stem.to_string()).or_insert_with(|| path.clone());
                            if let Some(short) = stem.rsplit('.').next() {
                                if short != stem {
                                    map.entry(short.to_string()).or_insert_with(|| path.clone());
                                }
                            }
                        }
                    }
                }
            }
        }
        map
    }

    async fn parse_desktop_file(
        path: &Path,
        icon_map: &HashMap<String, PathBuf>,
    ) -> Result<Application> {
        let content = std::fs::read_to_string(path)?;
        let mut in_desktop_entry = false;

        let mut name = None;
        let mut generic_name = None;
        let mut comment = None;
        let mut exec = None;
        let mut icon_name = None;
        let mut keywords = Vec::new();
        let mut no_display = false;
        let mut hidden = false;
        let mut terminal = false;

        for line in content.lines() {
            let line = line.trim();
            if line.starts_with('[') && line.ends_with(']') {
                in_desktop_entry = line == "[Desktop Entry]";
                continue;
            }

            if !in_desktop_entry || line.starts_with('#') || !line.contains('=') {
                continue;
            }

            if let Some((key, val)) = line.split_once('=') {
                let key = key.trim();
                let val = val.trim();

                match key {
                    "Name" if name.is_none() => name = Some(val.to_string()),
                    "GenericName" if generic_name.is_none() => generic_name = Some(val.to_string()),
                    "Comment" if comment.is_none() => comment = Some(val.to_string()),
                    "Exec" if exec.is_none() => exec = Some(val.to_string()),
                    "Icon" if icon_name.is_none() => icon_name = Some(val.to_string()),
                    "NoDisplay" => no_display = val.eq_ignore_ascii_case("true"),
                    "Hidden" => hidden = val.eq_ignore_ascii_case("true"),
                    "Terminal" => terminal = val.eq_ignore_ascii_case("true"),
                    "Keywords" => {
                        keywords = val
                            .split(';')
                            .map(|s| s.trim().to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                    }
                    _ => {}
                }
            }
        }

        if no_display || hidden {
            anyhow::bail!("Application is hidden or NoDisplay");
        }

        let name = name.context("Missing Name field in desktop entry")?;
        let exec = exec.context("Missing Exec field in desktop entry")?;
        let file_stem = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("app")
            .to_string();

        let icon_path = icon_name.as_deref().and_then(|ic| {
            let p = Path::new(ic);
            if p.is_absolute() && p.exists() {
                Some(p.to_path_buf())
            } else {
                let clean = ic
                    .strip_suffix(".png")
                    .or_else(|| ic.strip_suffix(".svg"))
                    .or_else(|| ic.strip_suffix(".xpm"))
                    .unwrap_or(ic);
                icon_map
                    .get(clean)
                    .or_else(|| icon_map.get(ic))
                    .or_else(|| {
                        clean
                            .rsplit('.')
                            .next()
                            .and_then(|short| icon_map.get(short))
                    })
                    .cloned()
            }
        });

        Ok(Application {
            id: file_stem,
            name,
            generic_name,
            comment,
            exec,
            icon_name,
            icon_path,
            keywords,
            terminal,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[tokio::test]
    async fn flatpak_exported_icons_resolve_and_refresh_after_installation() -> Result<()> {
        let root = std::env::temp_dir().join(format!(
            "aqua-flatpak-icons-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let icon_root = root.join("exports/share/icons");
        let icon_dir = icon_root.join("hicolor/64x64/apps");
        std::fs::create_dir_all(&icon_dir)?;
        let deployed_icon = root.join("deployed.png");
        std::fs::write(&deployed_icon, b"fixture")?;
        let exported_icon = icon_dir.join("org.example.Flatpak.png");
        symlink(&deployed_icon, &exported_icon)?;
        let desktop = root.join("org.example.Flatpak.desktop");
        std::fs::write(
            &desktop,
            "[Desktop Entry]\nName=Flatpak fixture\nExec=flatpak run org.example.Flatpak\nIcon=org.example.Flatpak\n",
        )?;
        let icons = LauncherService::index_icon_roots(vec![icon_root.clone()]);
        let app = LauncherService::parse_desktop_file(&desktop, &icons).await?;
        assert_eq!(app.icon_path, Some(exported_icon));
        assert!(!icons.contains_key("org.example.NewApp"));
        let installed = icon_dir.join("org.example.NewApp.png");
        std::fs::write(&installed, b"fixture")?;
        let refreshed = LauncherService::index_icon_roots(vec![icon_root]);
        assert_eq!(refreshed.get("org.example.NewApp"), Some(&installed));
        std::fs::remove_dir_all(root)?;
        Ok(())
    }

    #[tokio::test]
    async fn appimage_becomes_launchable_app() -> Result<()> {
        let root = std::env::temp_dir().join(format!(
            "aqua-appimage-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let downloads = root.join("Downloads");
        std::fs::create_dir_all(&downloads)?;
        let image = downloads.join("ElyOffice-0.1.18.AppImage");
        std::fs::write(&image, b"#!/bin/sh\ntrue\n")?;

        LauncherService::register_appimages(&root);

        let stub = root
            .join(".local/share/applications")
            .join("aqua-appimage-ElyOffice-0-1-18.desktop");
        assert!(stub.is_file(), "AppImage 必须被登记成 .desktop 桩");

        let app = LauncherService::parse_desktop_file(&stub, &HashMap::new()).await?;
        assert_eq!(app.name, "ElyOffice-0-1-18");
        assert!(app.exec.contains("ElyOffice-0.1.18.AppImage"));

        // 再扫一遍不能重复登记、也不能把用户改过的名字改回去
        let before = std::fs::read_to_string(&stub)?;
        LauncherService::register_appimages(&root);
        assert_eq!(std::fs::read_to_string(&stub)?, before);

        std::fs::remove_dir_all(root)?;
        Ok(())
    }

    #[tokio::test]
    async fn test_launcher_subscribe_receives_refresh() -> Result<()> {
        let service = LauncherService::default();
        let mut sub = service.subscribe();
        service.refresh().await?;
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(500), sub.recv())
                .await
                .is_ok()
        );
        Ok(())
    }
}
