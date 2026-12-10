//! 服务层状态在壳里的一份投影（W4）。
//!
//! `aqua_bridge` 负责「去问硬件」，这里负责「记住最近一次答案 + 抵掉回读抖动」。
//! 界面上所有真开关、真滑杆都读这里，不自己再存一份（否则又会出现两套状态）。
//!
//! 一个细节：用户拖滑杆时外壳会先改本地值、再把命令发给服务层，服务层下一次
//! 采样回来的还是旧值。所以每次「用户动过」都盖一个时间戳，`INPUT_GRACE`
//! 之内不许回读覆盖，过了才让真值接管。

use std::time::{Duration, Instant};

use aqua_bridge::{
    AppEntry, AppMenu, AudioDevices, AudioState, BatteryState, CaptureState, ClipboardEntry, Event,
    IdleInhibitors, LyricsState, MediaState, NetworkState, PolkitPrompt, PowerMode, RecordState,
    ShelfEntry, SnippetEntry, TrayItem, WeatherState,
};

/// 用户刚动过滑杆后这么久内，忽略服务层的回读（它还在路上）。
pub const INPUT_GRACE: Duration = Duration::from_millis(600);

/// 服务层在壳里的快照。
#[derive(Debug, Clone)]
pub struct State {
    /// 桥是否接上了。
    pub online: bool,
    pub audio: AudioState,
    pub audio_devices: AudioDevices,
    pub brightness: f32,
    pub network: NetworkState,
    pub battery: Option<BatteryState>,
    pub power: PowerMode,
    pub record: RecordState,
    /// 摄像头 / 麦克风占用（菜单栏隐私指示）。
    pub capture: CaptureState,
    pub weather: Option<WeatherState>,
    pub media: MediaState,
    /// 当前曲目同步歌词（服务层拉不到时为空）。
    pub lyrics: Option<LyricsState>,
    /// 当前系统通知（服务层 store 的快照；桥没接上时是空表）。
    pub notifications: Vec<aqua_bridge::Notification>,
    /// 菜单栏右侧的托盘图标（SNI host 的快照）。
    pub tray: Vec<TrayItem>,
    /// 前台真实应用导出的全局菜单；`None` / 空 `roots` = 回退外壳通用菜单。
    pub app_menu: Option<AppMenu>,
    /// 启动器索引（`.desktop`）；桥没接上时是空表，Spotlight 退回内置清单。
    pub apps: Vec<AppEntry>,
    /// 剪贴板历史（只有打开浮层时才向桥要，见 `App::toggle_clipboard`）。
    pub clipboard: Vec<ClipboardEntry>,
    pub clipboard_snippets: Vec<SnippetEntry>,
    /// 暂存架快照（`ShelfService` 的只读投影）。
    pub shelf: Vec<ShelfEntry>,
    /// 外部客户端（播放器 / `systemd-inhibit`）声明的空闲与睡眠抑制剂。
    pub inhibitors: IdleInhibitors,
    /// polkit 正在等密码的请求。
    pub polkit: Option<PolkitPrompt>,
    /// 最近一次用户拖音量 / 亮度滑杆的时刻。
    volume_edit: Option<Instant>,
    brightness_edit: Option<Instant>,
    /// 最近一次用户点静音的时刻（回读同样要挡一下）。
    mute_edit: Option<Instant>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            online: false,
            audio: AudioState::default(),
            audio_devices: AudioDevices::default(),
            brightness: 1.0,
            network: NetworkState::default(),
            battery: None,
            power: PowerMode::Balanced,
            record: RecordState::default(),
            capture: CaptureState::default(),
            weather: None,
            media: MediaState::default(),
            lyrics: None,
            notifications: Vec::new(),
            tray: Vec::new(),
            app_menu: None,
            apps: Vec::new(),
            clipboard: Vec::new(),
            clipboard_snippets: Vec::new(),
            shelf: Vec::new(),
            inhibitors: IdleInhibitors::default(),
            polkit: None,
            volume_edit: None,
            brightness_edit: None,
            mute_edit: None,
        }
    }
}

impl State {
    /// 吃掉一条桥事件。返回 `true` 时说明界面要跟着重画。
    pub fn apply(&mut self, event: Event) -> bool {
        self.online = true;
        match event {
            Event::Audio(audio) => {
                let volume_editing = self
                    .volume_edit
                    .is_some_and(|at| at.elapsed() < INPUT_GRACE);
                let mute_editing = self.mute_edit.is_some_and(|at| at.elapsed() < INPUT_GRACE);
                if mute_editing {
                    // 刚点过静音：整份保留本地状态，别被旧回读翻回去。
                } else if volume_editing {
                    // 拖音量时服务层报的可能是旧音量；静音位仍然认。
                    self.audio.muted = audio.muted;
                } else {
                    self.audio = audio;
                }
                true
            }
            Event::AudioDevices(devices) => {
                self.audio_devices = devices;
                true
            }
            Event::Brightness(value) => {
                let editing = self
                    .brightness_edit
                    .is_some_and(|at| at.elapsed() < INPUT_GRACE);
                if !editing {
                    self.brightness = value;
                }
                true
            }
            Event::Network(network) => {
                self.network = network;
                true
            }
            Event::Battery(battery) => {
                self.battery = battery;
                true
            }
            Event::Power(mode) => {
                self.power = mode;
                true
            }
            Event::Record(record) => {
                self.record = record;
                true
            }
            Event::Capture(capture) => {
                if self.capture == capture {
                    return false;
                }
                self.capture = capture;
                true
            }
            Event::Weather(weather) => {
                self.weather = weather;
                true
            }
            Event::Media(media) => {
                self.media = media;
                true
            }
            Event::Lyrics(lyrics) => {
                self.lyrics = lyrics;
                true
            }
            Event::Notifications(items) => {
                self.notifications = items;
                true
            }
            Event::Tray(items) => {
                self.tray = items;
                true
            }
            Event::AppMenu(menu) => {
                self.app_menu = Some(menu);
                true
            }
            Event::Apps(items) => {
                self.apps = items;
                true
            }
            Event::Clipboard(items) => {
                self.clipboard = items;
                true
            }
            Event::ClipboardSnippets(snippets) => {
                self.clipboard_snippets = snippets;
                true
            }
            Event::Shelf(items) => {
                self.shelf = items;
                true
            }
            Event::Inhibitors(status) => {
                self.inhibitors = status;
                // 抑制剂变化不直接改像素：`App::tick_idle` 下一秒按新值决定
                // 要不要压暗 / 锁屏；这里返回 false，避免整屏白重画。
                false
            }
            // 读剪贴板是请求/回话，不落状态；`App` 收到后直接粘到焦点控件。
            Event::ClipboardText(_) => false,
            // 文件剪贴板同理：`App` 收到后直接粘进访达，桥不保存。
            Event::ClipboardFiles(_) => false,
            // 电源失败只是回执，不改桥的快照；会话状态由 `App` 自己回退。
            Event::PowerFailed { .. } => false,
            Event::Polkit(prompt) => {
                self.polkit = prompt;
                true
            }
            // 「密码错」只是给界面的一句话，状态本身不变（请求还挂着）。
            Event::PolkitFailed(_) => false,
            // 锁屏解锁的结果由 `App` 自己消费（成功才 `Session::Awake`），
            // 这里不存任何状态。
            Event::Auth(_) => false,
            // 改密码的结果由设置页消费（成功清空、失败给一句提示），桥不存状态。
            Event::PasswordChanged(_) => false,
            // 添加用户的结果同样由设置页消费。
            Event::UserAdded(_) => false,
        }
    }

    /// 托盘菜单：第 `index` 个图标的下拉项（空表就是没有菜单）。
    pub fn tray_menu(&self, index: usize) -> &[aqua_bridge::TrayMenuItem] {
        self.tray
            .get(index)
            .map(|item| item.menu.as_slice())
            .unwrap_or(&[])
    }

    /// Spotlight 里能搜到的真应用（桥没接上时为空）。
    pub fn app_matches(&self, query: &str, limit: usize) -> Vec<&AppEntry> {
        if query.trim().is_empty() {
            return Vec::new();
        }
        self.apps
            .iter()
            .filter(|app| app.matches(query))
            .take(limit)
            .collect()
    }

    /// 用户拖了音量滑杆：本地立刻生效，同时标记「别回读覆盖」。
    pub fn note_volume_input(&mut self, value: f32) {
        self.audio.volume = value.clamp(0.0, 1.0);
        self.volume_edit = Some(Instant::now());
    }

    /// 用户拖了亮度滑杆。
    pub fn note_brightness_input(&mut self, value: f32) {
        self.brightness = value.clamp(0.0, 1.0);
        self.brightness_edit = Some(Instant::now());
    }

    /// 用户点了静音：本地先翻，挡住服务层的旧回读。
    pub fn note_mute_input(&mut self, muted: bool) {
        self.audio.muted = muted;
        self.mute_edit = Some(Instant::now());
    }

    /// 控制中心「声音」滑杆该显示的百分比。
    pub fn volume_percent(&self) -> u32 {
        aqua_bridge::fraction_to_percent(self.audio.volume)
    }

    /// 设置页「输入」滑杆该显示的百分比。
    pub fn input_percent(&self) -> u32 {
        self.audio_devices.input_volume as u32
    }

    /// 菜单栏网络格的档位。
    pub fn link_glyph(&self) -> aqua_bridge::LinkGlyph {
        if !self.online {
            return aqua_bridge::LinkGlyph::WifiStrong;
        }
        self.network.glyph_kind()
    }

    /// 有没有东西在播（控制中心那一行要不要换成真歌名）。
    pub fn has_media(&self) -> bool {
        self.online && self.media.has_media && !self.media.title.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// logind 的抑制剂表要落进状态：`tick_idle` 直接读这一份。
    #[test]
    fn inhibitors_from_logind_are_remembered() {
        let mut state = State::default();
        assert_eq!(state.inhibitors, IdleInhibitors::default());

        let repaint = state.apply(Event::Inhibitors(IdleInhibitors {
            idle: true,
            sleep: false,
        }));

        assert!(!repaint, "抑制剂不直接改像素，返回 false");
        assert!(state.inhibitors.idle);
        assert!(!state.inhibitors.sleep);
    }

    #[test]
    fn defaults_are_neutral_until_the_service_reports() {
        let state = State::default();
        assert!(!state.online);
        assert_eq!(state.brightness, 1.0);
        assert_eq!(state.volume_percent(), 50);
        // 没有桥的时候按设计稿画（强 wifi），不能因为离线就把图标变灰。
        assert_eq!(state.link_glyph(), aqua_bridge::LinkGlyph::WifiStrong);
        assert!(!state.has_media());
    }

    #[test]
    fn first_event_marks_the_bridge_online() {
        let mut state = State::default();
        assert!(state.apply(Event::Battery(None)));
        assert!(state.online);
        assert_eq!(state.battery, None);
    }

    #[test]
    fn volume_readback_does_not_fight_the_drag() {
        let mut state = State::default();
        state.note_volume_input(0.9);
        assert_eq!(state.volume_percent(), 90);

        // 服务层还在报旧值：不许把滑杆拽回去，但静音位要认。
        state.apply(Event::Audio(AudioState {
            volume: 0.1,
            muted: true,
        }));
        assert_eq!(state.volume_percent(), 90);
        assert!(state.audio.muted);
    }

    #[test]
    fn mute_readback_does_not_fight_the_click() {
        let mut state = State::default();
        state.note_mute_input(true);
        state.apply(Event::Audio(AudioState {
            volume: 0.7,
            muted: false,
        }));
        assert!(state.audio.muted, "刚点静音，旧回读不能把它翻回去");
    }

    #[test]
    fn volume_readback_wins_after_the_grace_period() {
        let mut state = State::default();
        // 手工把时间戳拨老，模拟「已经过了 600ms」。
        state.volume_edit = Some(Instant::now() - INPUT_GRACE - Duration::from_millis(1));
        state.apply(Event::Audio(AudioState {
            volume: 0.25,
            muted: false,
        }));
        assert_eq!(state.volume_percent(), 25);
    }

    #[test]
    fn brightness_edit_is_sticky_only_for_the_grace_window() {
        let mut state = State::default();
        state.note_brightness_input(0.2);
        state.apply(Event::Brightness(0.9));
        assert_eq!(state.brightness, 0.2);

        state.brightness_edit = Some(Instant::now() - INPUT_GRACE - Duration::from_millis(1));
        state.apply(Event::Brightness(0.9));
        assert_eq!(state.brightness, 0.9);
    }

    #[test]
    fn media_needs_a_title_and_a_live_bridge() {
        let mut state = State::default();
        state.apply(Event::Media(MediaState {
            title: "Song".into(),
            has_media: true,
            ..Default::default()
        }));
        assert!(state.has_media());

        let mut silent = State::default();
        silent.apply(Event::Media(MediaState {
            title: String::new(),
            has_media: true,
            ..Default::default()
        }));
        assert!(!silent.has_media());
    }

    /// 暂存架是整份替换：服务层给什么就是什么，外壳不自己攒列表。
    #[test]
    fn shelf_snapshots_replace_the_whole_list() {
        let mut state = State::default();
        assert!(state.shelf.is_empty());

        assert!(state.apply(Event::Shelf(vec![
            ShelfEntry {
                id: "a".into(),
                path: "/tmp/a".into(),
                name: "a".into(),
                size_bytes: 1,
                is_dir: false,
                is_image: false,
            },
            ShelfEntry {
                id: "b".into(),
                path: "/tmp/b".into(),
                name: "b".into(),
                size_bytes: 2,
                is_dir: true,
                is_image: false,
            },
        ])));
        assert_eq!(state.shelf.len(), 2);

        assert!(state.apply(Event::Shelf(Vec::new())));
        assert!(state.shelf.is_empty());
    }
}
