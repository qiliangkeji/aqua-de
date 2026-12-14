//! `aqua-services`：Capsule 的 `crates/services` 整体搬进来的服务层。
//!
//! 和 Capsule 原版的差别只有四处：
//!
//! 1. **没有 GPUI**：`app_state.rs` 的 `impl gpui::Global`、`ipc/service.rs` 的
//!    `start<T>(&mut App, Entity<T>, …)` 都删了。外壳用 [`AppState`] 自己持有状态，
//!    IPC 只保留「外部 `aqua <cmd>` → 队列 → 主循环取」这一条。
//! 2. **没有第二种合成器实现**：`compositor/{hyprland,mangowm,kwin}.rs` 不搬。
//!    窗口/工作区的真相只有一处——`aqua-niri` 的快照；这个 crate 不碰窗口状态。
//! 3. **自带 tokio runtime**：外壳是同步主循环，没有执行器。第一次调
//!    [`tokio_handle`] 时懒建一个多线程 runtime 并在 `AppState::new` 里 `enter()`。
//! 4. **路径 `~/.config/capsule` → `~/.config/aqua`**：写新路径，读先新后旧
//!    （用户的 Capsule 可能还装着，旧配置不该丢）。
//!
//! 平台：服务层全是 Linux 的东西（D-Bus / PAM / wpctl / gpu-screen-recorder），
//! 整个 crate 只在 `cfg(any(target_os = "linux", target_os = "freebsd"))` 下编译；Windows 上它是个空壳，
//! 这样 `cargo test --workspace` 仍然在开发机上跑得动。

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod app_state;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod appmenu;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod calendar;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod clipboard;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod config;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod dbus_util;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod emoji;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod idle;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod ipc;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod language;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod launcher;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod logger;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod lyrics;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod mpris;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod network;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod notifications;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod pam;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod polkit;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod power;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod record;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod shelf;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod system;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod tray;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod wallpaper;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod weather;

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use app_state::AppState;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use calendar::{CalendarNotesService, CalendarService};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use clipboard::{ClipboardItem, ClipboardService, Snippet};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use config::{
    AppConfig, BarConfig, BarWidgetId, BarZone, CapsuleAnimation, CapsuleLocation, CapsuleStyle,
    ConfigService, ContentTransition, Defaults, LockScreenConfig, LockscreenConfig, MprisConfig,
    ShellMode, UIConfig, UiConfig, WallpaperTransition,
};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use emoji::{EmojiItem, EmojiService};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use idle::{IdleEvent, IdleService};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use ipc::{
    IpcCommand, IpcMessage, IpcSubscriber, decode_command, pop_ipc_command, push_ipc_command,
    wait_for_ipc_command,
};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use language::{LangService, LanguageInfo};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use launcher::{Application, LauncherService};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use logger::init_logger;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use lyrics::{LyricLine, LyricsService, TrackLyrics};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use mpris::{MediaTrack, MprisService};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use network::{BluetoothDeviceItem, NetworkService, NetworkStatus, WifiAccessPoint};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use notifications::{NotificationItem, NotificationStore, start_notification_server};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use pam::PamService;
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use polkit::{
    PolkitAuthRequest, PolkitPendingAuth, PolkitResponder, PolkitService, authenticate_user,
    pop_polkit_request, push_polkit_request, start_polkit_agent,
};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use power::{BatteryStatus, PowerProfile, PowerService};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use record::{
    RecordAudio, RecordBackend, RecordOptions, RecordService, RecordStatus, RecordTarget,
};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use shelf::{ShelfItem, ShelfService};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use system::{AudioSink, AudioSource, SystemService, SystemStatus};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use tray::{SniHostService, SniItem, TrayAction, TrayService};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub use weather::{WeatherService, WeatherStatus};

use std::path::PathBuf;
use std::sync::OnceLock;

/// 新家：`~/.config/aqua`。**写**都往这儿写。
pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("~/.config"))
        .join("aqua")
}

/// 旧家：`~/.config/capsule`。只用来读回退，别往里写。
pub fn legacy_config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("~/.config"))
        .join("capsule")
}

/// 数据目录（日志、剪贴板历史、日历笔记）：`~/.local/share/aqua`。
pub fn data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("~/.local/share"))
        .join("aqua")
}

/// 旧数据目录：只读回退。
pub fn legacy_data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("~/.local/share"))
        .join("capsule")
}

/// 读一个「新旧两处都可能有」的文件：先新后旧，都没有就返回新路径
/// （调用方往下写时自然落到新家）。
pub fn resolve_file(dir: &std::path::Path, legacy: &std::path::Path, name: &str) -> PathBuf {
    let new = dir.join(name);
    if new.exists() {
        return new;
    }
    let old = legacy.join(name);
    if old.exists() {
        return old;
    }
    new
}

static TOKIO_HANDLE: OnceLock<tokio::runtime::Handle> = OnceLock::new();

/// 初始化全局 Tokio handle（外壳启动时可以先塞自己的 runtime 进来）。
pub fn init_tokio_handle(handle: tokio::runtime::Handle) {
    let _ = TOKIO_HANDLE.set(handle);
}

/// 拿全局 Tokio handle。
///
/// 优先用外面塞进来的；其次用当前 runtime 上下文里的；都没有就懒建一个
/// 多线程 runtime ——外壳是同步的 iced 主循环，不存在「外面有执行器」这回事，
/// 所以实际走的是第三条。
pub fn tokio_handle() -> tokio::runtime::Handle {
    if let Some(handle) = TOKIO_HANDLE.get() {
        return handle.clone();
    }

    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        return handle;
    }

    static FALLBACK_RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    let rt = FALLBACK_RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("aqua-tokio")
            .build()
            .expect("Failed to create fallback Tokio runtime")
    });
    let handle = rt.handle().clone();
    let _ = TOKIO_HANDLE.set(handle.clone());
    handle
}

/// 在全局 runtime 上跑一个 future。
pub fn spawn_tokio<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    tokio_handle().spawn(future)
}

/// 在全局 runtime 上跑一个阻塞任务。
pub fn spawn_blocking<F, R>(task: F) -> tokio::task::JoinHandle<R>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    tokio_handle().spawn_blocking(task)
}
