//! `aqua-bridge`：服务层（`aqua-services`）与外壳（`aqua-shell`）之间的一层薄桥（W3）。
//!
//! 为什么要有这一层：
//!
//! - 服务层的结构体带 zbus / arc-swap / tokio，外壳的消息类型要是漏进这些，
//!   `iced` 的 `Message` 就没法 `Clone + Eq`，也把 Linux 依赖拖进 UI；
//! - 服务层自己按 1-2s 轮询（NetworkManager、wpctl…），外壳主循环是 16ms 一轮，
//!   不节流的话每帧都去读一遍太浪费——**每个域一个节流**在这里定义；
//! - 外壳在 Windows 上也要能编、能跑单测，所以非 Linux 一平台给一个空实现。
//!
//! 用法（和 `aqua-niri` 一样是「线程 + 通道」）：
//!
//! ```ignore
//! let bridge = aqua_bridge::spawn(aqua_bridge::Options::default());
//! loop {
//!     while let Some(event) = bridge.try_recv() { /* 变成 Message */ }
//!     bridge.send(aqua_bridge::Command::SetVolume(0.5));
//! }
//! ```

pub mod model;
pub mod netcfg;
pub mod permissions;
pub mod schedule;

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
mod linux;
#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
mod stub;

pub use model::{
    AppEntry, AppMenu, AudioDevice, AudioDevices, AudioState, BatteryState, BluetoothDevice,
    CaptureState, ClipboardEntry, Command, Event, IdleInhibitors, LinkGlyph, LyricLine, LyricsState,
    MediaState,
    NetworkState, Notification, PolkitPrompt, PowerAction, PowerMode, RecordAudioChoice, RecordPhase,
    RecordScope, RecordSource, RecordState,
    ShelfEntry, SnippetEntry, TrayItem, TrayMenuItem, WeatherState, WifiNetwork, fraction_to_percent,
    percent_to_fraction,
};
pub use schedule::{Due, Intervals, Ticker};

/// 列一遍可录的 PulseAudio 源（设置页进页面时调一次，不每帧读）。
///
/// 非 Linux 平台返回空表：Windows 上只有 UI 预览，没有录屏后端。
pub fn record_sources() -> Vec<RecordSource> {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        aqua_services::record::RecordService::list_audio_devices()
            .into_iter()
            .map(|device| RecordSource {
                id: device.id,
                label: device.label,
                is_monitor: device.is_monitor,
            })
            .collect()
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        Vec::new()
    }
}

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};

/// 桥的句柄：收事件、发命令。断开时线程自己退出。
pub struct Handle {
    rx: Receiver<Event>,
    tx: Sender<Command>,
    alive: Arc<AtomicBool>,
}

impl Handle {
    fn new(rx: Receiver<Event>, tx: Sender<Command>, alive: Arc<AtomicBool>) -> Self {
        Self { rx, tx, alive }
    }

    /// 非阻塞取一个事件（外壳每帧调一次）。
    pub fn try_recv(&self) -> Option<Event> {
        self.rx.try_recv().ok()
    }

    /// 发一条命令；桥线程已经退出时返回 `false`（不 panic）。
    pub fn send(&self, command: Command) -> bool {
        self.tx.send(command).is_ok()
    }

    /// 命令通道的克隆，交给外壳存起来（和 qua_niri::Handle::command_sender 一个用法）。
    pub fn command_sender(&self) -> Sender<Command> {
        self.tx.clone()
    }

    /// 桥线程是否还活着（`--shot` 这类一次性进程用它判断要不要等首批数据）。
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }
}

/// 起桥时的开关。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// 是否允许起**进程级单例守护**（通知、托盘、polkit）。
    ///
    /// 出图 / 预览模式必须传 `false`：两个进程同时抢 `org.freedesktop.Notifications`
    /// 会互相把 name 顶掉，出图时还会收到一堆真通知。
    pub daemons: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { daemons: true }
    }
}

impl Options {
    /// 出图 / 预览模式用的开关：只轮询，不起守护。
    pub fn headless() -> Self {
        Self { daemons: false }
    }
}

/// 起一个桥线程。拿不到（不在 Linux、或线程起不来）时返回 `None`，
/// 外壳按「没有服务层」退化，和 `aqua_niri::spawn()` 的语义一致。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub fn spawn(options: Options) -> Option<Handle> {
    linux::spawn(options)
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
pub fn spawn(options: Options) -> Option<Handle> {
    stub::spawn(options)
}
