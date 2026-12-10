//! 外壳与界面之间的数据形状（W3）。
//!
//! 这里刻意**不**出现 `aqua_services` 的任何类型：服务的结构体带 zbus / arc-swap，
//! 既不能 `Copy`，也不该漏进 `iced` 的消息里。界面上只用下面这几个平铺结构。

/// 音量 + 静音。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioState {
    /// 0.0..=1.0
    pub volume: f32,
    pub muted: bool,
}

impl Default for AudioState {
    fn default() -> Self {
        // 和服务层一样，没拿到真值时按 50% 显示，别让滑杆贴死。
        Self {
            volume: 0.5,
            muted: false,
        }
    }
}

impl AudioState {
    /// `wpctl` 的百分比（0..=100）→ 滑杆值。
    pub fn from_percent(percent: u32, muted: bool) -> Self {
        Self {
            volume: percent_to_fraction(percent.min(100)),
            muted,
        }
    }

    /// 滑杆值 → `wpctl` 的百分比。
    pub fn percent(self) -> u32 {
        fraction_to_percent(self.volume)
    }
}

/// 一个音频端点（输出 sink / 输入 source）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioDevice {
    /// pactl 的 Name，切默认设备时原样交给服务层。
    pub name: String,
    /// 人能读的 Description。
    pub description: String,
    pub is_default: bool,
}

/// 输入音量、输入静音与可选的输出/输入设备。
///
/// 和 [`AudioState`] 分开：那一份 250ms 刷新一次，拖动滑杆时要保持 `Copy`；
/// 设备列表变化很慢，单独走一个事件，免得每次音量抖动都克隆一串字符串。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudioDevices {
    pub sinks: Vec<AudioDevice>,
    pub sources: Vec<AudioDevice>,
    /// 0..=100
    pub input_volume: u8,
    pub input_muted: bool,
}

/// 一个可用的 Wi-Fi（NetworkManager 扫描结果）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WifiNetwork {
    pub ssid: String,
    /// 0..=100
    pub signal: u8,
    /// `WPA2` / `WPA3` / `WEP` / 空（开放网络）。
    pub security: String,
    pub connected: bool,
    pub saved: bool,
}

/// 一个蓝牙设备（BlueZ 发现/配对结果）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BluetoothDevice {
    pub mac: String,
    pub name: String,
    pub connected: bool,
    pub paired: bool,
}

/// Wi-Fi / 蓝牙 / 有线。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetworkState {
    pub wifi: bool,
    pub bluetooth: bool,
    pub ssid: String,
    /// 0..=100
    pub signal: u8,
    pub ethernet: bool,
    /// 有线设备名，用来在菜单栏上显示「以太网」。
    pub ethernet_name: String,
    /// 任一 VPN 隧道已连接；菜单栏用它决定是否画 VPN 格。
    pub vpn_connected: bool,
    /// 当前 VPN 的 NetworkManager 连接名。
    pub vpn_name: String,
    /// 已保存的 VPN / WireGuard 连接名；控制中心与 Wi-Fi 菜单直接列出来启停。
    pub vpn_connections: Vec<String>,
    /// 正在连某个 Wi-Fi（名字），用来转菊花。
    pub connecting: bool,
    /// 扫描到的 Wi-Fi；已连接排最前，再按信号强度降序。
    pub wifi_networks: Vec<WifiNetwork>,
    /// 扫描/配对过的蓝牙设备。
    pub bluetooth_devices: Vec<BluetoothDevice>,
    pub scanning_wifi: bool,
    pub scanning_bluetooth: bool,
    /// 正在连的具体 SSID / MAC；设置页用它标出 spinner。
    pub connecting_ssid: Option<String>,
    pub connecting_mac: Option<String>,
    pub wifi_error: Option<String>,
    pub bluetooth_error: Option<String>,
    /// NetworkManager 认为当前网络被门户挡住（酒店 / 机场要登录）。
    pub portal: bool,
    /// `Connectivity` 的原始档位：0 未知 / 1 无网 / 2 门户 / 3 受限 / 4 完整。
    pub connectivity: u8,
}

impl NetworkState {
    /// 菜单栏那格 Glyph 该显示哪个（`None` = 断网）。
    pub fn glyph_kind(&self) -> LinkGlyph {
        if self.ethernet {
            LinkGlyph::Wired
        } else if self.wifi && self.ssid.is_empty() && !self.connecting {
            LinkGlyph::WifiOn
        } else if !self.ssid.is_empty() && self.signal >= 60 {
            LinkGlyph::WifiStrong
        } else if !self.ssid.is_empty() {
            LinkGlyph::WifiWeak
        } else if self.wifi {
            LinkGlyph::WifiOn
        } else {
            LinkGlyph::Off
        }
    }
}

/// 菜单栏网络格要画的东西。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkGlyph {
    Wired,
    WifiStrong,
    WifiWeak,
    WifiOn,
    Off,
}

/// 电池（台式机没有电池时为 `None`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatteryState {
    /// 0..=100
    pub percent: u8,
    pub charging: bool,
}

impl BatteryState {
    /// 电池图标档位：0..=4，够画五格电量条了。
    pub fn level(self) -> u8 {
        match self.percent {
            0..=10 => 0,
            11..=35 => 1,
            36..=60 => 2,
            61..=85 => 3,
            _ => 4,
        }
    }
}

/// 正在播放的媒体。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaState {
    pub bus_name: String,
    pub title: String,
    pub artist: String,
    pub playing: bool,
    pub can_next: bool,
    pub can_previous: bool,
    pub has_media: bool,
    /// 服务层已下载/解析到本地的专辑封面路径；没有就是 None。
    pub art_path: Option<String>,
}

impl MediaState {
    /// Dock / 控制中心里那一行要显示的次标题。
    pub fn subtitle(&self) -> String {
        if self.artist.is_empty() {
            String::new()
        } else {
            self.artist.clone()
        }
    }
}

/// 一条带时间戳的歌词。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LyricLine {
    pub at_ms: u64,
    pub text: String,
}

/// 当前曲目的歌词快照；`current` 是进度命中的行下标。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LyricsState {
    pub title: String,
    pub artist: String,
    pub lines: Vec<LyricLine>,
    pub current: Option<usize>,
}

impl LyricsState {
    pub fn current_text(&self) -> Option<&str> {
        self.current
            .and_then(|index| self.lines.get(index))
            .map(|line| line.text.as_str())
            .filter(|text| !text.is_empty())
    }
}

/// 一条系统通知（org.freedesktop.Notifications）。
///
/// 服务层存的是带 Instant 的结构体，不能跨线程放进 iced 的消息里，
/// 所以这里摊平成纯数据；时间也算成「多久以前」，每次采样刷新。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Notification {
    pub id: u32,
    pub app_name: String,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    /// (key, 文案)，default 是点卡片本身。
    pub actions: Vec<(String, String)>,
    pub age_secs: u64,
    /// 服务层给的显示时长；0 表示永久（目前只有外壳自造的通知会用）。
    pub timeout_secs: u64,
}

/// 托盘菜单里的一项（dbusmenu 的投影）。
///
/// 托盘菜单项：文案、可用性、分隔线，以及递归子菜单。
///
/// `children` 保留 dbusmenu 的层级；外壳用 `menu::Item::Submenu` 画。勾选态 / 图标 /
/// 快捷键提示还没从 `DBusMenuItem` 读出来。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrayMenuItem {
    pub id: i32,
    pub label: String,
    pub enabled: bool,
    pub separator: bool,
    /// dbusmenu 的勾选态：`Some(true)` 画勾，`Some(false)` 是可勾选但当前没勾，
    /// `None` 是普通菜单项（外壳不预留勾位）。
    pub checked: Option<bool>,
    /// dbusmenu 的 `icon-name`（主题图标名，不是路径）。
    pub icon_name: Option<String>,
    /// dbusmenu 的 `shortcut` 翻成的可读文本（`Ctrl+S`）。
    pub shortcut: Option<String>,
    /// dbusmenu 的子菜单；外壳用 `menu::Item::Submenu` 画。
    pub children: Vec<TrayMenuItem>,
}

/// 一个 StatusNotifierItem（托盘图标）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrayItem {
    /// 稳定标识（bus name + object path）：图标路径变了也认得出是同一个应用。
    pub key: String,
    pub title: String,
    /// 落盘好的图标绝对路径（PNG/SVG）。服务层解析不出来时为 `None`。
    pub icon_path: Option<String>,
    pub menu: Vec<TrayMenuItem>,
}

/// polkit 认证请求（一条「需要密码」的提示）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PolkitPrompt {
    pub action_id: String,
    pub message: String,
    pub user_name: String,
}

/// 启动器里的一个应用（`.desktop` 的投影）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
    pub generic_name: String,
    pub comment: String,
    pub keywords: Vec<String>,
    pub icon_path: Option<String>,
    /// `.desktop` 的 `Exec=`（原样）。Dock 的「强制退出」按它取可执行名去杀，
    /// 不靠窗口标题猜进程。
    pub exec: String,
    pub terminal: bool,
}

impl AppEntry {
    /// Spotlight 的匹配：名字 / 别名 / 注释 / 关键词 / id，全部小写包含。
    pub fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        if query.is_empty() {
            return false;
        }
        self.name.to_lowercase().contains(&query)
            || self.id.to_lowercase().contains(&query)
            || self.generic_name.to_lowercase().contains(&query)
            || self.comment.to_lowercase().contains(&query)
            || self
                .keywords
                .iter()
                .any(|keyword| keyword.to_lowercase().contains(&query))
    }
}

/// 剪贴板历史里的一条。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClipboardEntry {
    /// 服务层的 id（`cliphist` 的序号，或兜底历史的哈希）。
    pub id: String,
    pub preview: String,
    pub is_image: bool,
    /// 图片预览的本地 PNG 路径。
    pub image_path: Option<String>,
    /// 是否已经固定成片段。
    pub pinned: bool,
}

/// 一个固定片段。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SnippetEntry {
    pub id: String,
    pub title: String,
    pub content: String,
    /// 图片片段的本地 PNG 路径；文本片段为 `None`。
    pub image_path: Option<String>,
}

/// 暂存架上的一条（文件 / 目录的投影）。
///
/// 服务层的 `ShelfItem` 带 `PathBuf` 与主题图标路径；这里只留界面需要的纯数据，
/// 路径也摊成字符串，免得把服务层的类型漏进 iced 的消息。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShelfEntry {
    /// 服务层给的稳定 id（路径哈希）；移除时原样回传。
    pub id: String,
    pub path: String,
    pub name: String,
    pub size_bytes: u64,
    pub is_dir: bool,
    pub is_image: bool,
}

impl Notification {
    /// 卡片右上角的时间。
    pub fn time_text(&self) -> String {
        match self.age_secs {
            0..=30 => "now".to_string(),
            31..=90 => "1 min ago".to_string(),
            91..=3540 => format!("{} min ago", self.age_secs / 60),
            _ => format!("{} h ago", self.age_secs / 3600),
        }
    }
}

/// 电源模式（UPower / power-profiles-daemon）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PowerMode {
    Performance,
    #[default]
    Balanced,
    PowerSaver,
}

impl PowerMode {
    /// 服务层 `PowerProfile::as_str()` 的值。
    pub fn key(self) -> &'static str {
        match self {
            Self::Performance => "performance",
            Self::Balanced => "balanced",
            Self::PowerSaver => "power-saver",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Performance => "高性能",
            Self::Balanced => "平衡",
            Self::PowerSaver => "节能",
        }
    }
}

/// 一路可录的音频源（设置页的下拉项）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordSource {
    /// PulseAudio 源名，直接传给录制后端。
    pub id: String,
    pub label: String,
    /// `<sink>.monitor` = 桌面声音。
    pub is_monitor: bool,
}

/// 录什么：设置页的目标选择，跨平台（Windows 上只做类型/序列化测试）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordScope {
    Screen,
    Monitor(String),
    /// 区域：屏幕坐标 + 尺寸。
    Region {
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
    /// 一扇真实窗口：`id` 给状态栏看，几何是开录那一刻的屏幕矩形。
    Window {
        id: u64,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
}

/// 录哪一路声音。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordAudioChoice {
    None,
    Desktop,
    Microphone,
    Both,
    /// 指定 PulseAudio 源（`pactl list short sources` 里的 Name）。
    Device(String),
}

/// 录屏阶段。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RecordPhase {
    #[default]
    Stopped,
    Recording,
    Paused,
}

/// 录屏快照。`available=false` 表示机器上没有任何受支持的后端。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordState {
    pub phase: RecordPhase,
    pub duration_secs: u64,
    pub output_path: Option<String>,
    pub available: bool,
    pub error: Option<String>,
    /// 后端 · 目标 · 音频的一行摘要（录制中才有）；设置页照着显示，
    /// 免得「明明选了窗口、录出来是整屏」这种假闭环。
    pub summary: Option<String>,
}

/// 摄像头 / 麦克风占用（PipeWire 图里有没有正在跑的采集流）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CaptureState {
    pub camera: bool,
    pub microphone: bool,
    /// 能识别的采集应用名；空表表示有占用但没人上报应用名。
    pub camera_apps: Vec<String>,
    pub microphone_apps: Vec<String>,
}

impl CaptureState {
    /// 摄像头 + 麦克风应用名去重后的并集，给菜单栏/设置页直接显示。
    pub fn apps(&self) -> Vec<String> {
        let mut apps = self.camera_apps.clone();
        apps.extend(self.microphone_apps.iter().cloned());
        apps.sort();
        apps.dedup();
        apps
    }
}

/// 菜单栏天气（wttr.in 的当前天气）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WeatherState {
    pub temp_c: i32,
    pub description: String,
    pub city: String,
    /// 服务层给的图标名（`sun.svg` 等）；外壳用文字/符号显示。
    pub icon: String,
}

/// 外部客户端（播放器、`systemd-inhibit` 等）声明的空闲 / 睡眠抑制剂。
///
/// 来自 logind 的 `ListInhibitors`；`idle` 为真时外壳不压暗 / 不自动锁屏，
/// `sleep` 为真时只挡自动睡眠（锁屏仍按阈值走）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IdleInhibitors {
    pub idle: bool,
    pub sleep: bool,
}

/// 一个真实应用导出的全局菜单（`com.canonical.dbusmenu`）。
///
/// `roots` 是菜单栏上的顶层项（File / Edit / View…），每一项的 `children`
/// 是下拉内容。`bus_name` / `path` 只在回传点击时用，界面不显示。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppMenu {
    /// 这份菜单属于哪扇 niri 窗口；焦点换了之后旧回执要能丢掉。
    pub window_id: u64,
    pub app_id: String,
    pub bus_name: String,
    pub path: String,
    /// 空表 = 这个应用没有导出菜单，菜单栏回退到外壳通用项。
    pub roots: Vec<TrayMenuItem>,
}

/// 桥往外壳送的事件。
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Audio(AudioState),
    /// 输入音量 + 输出/输入设备列表（变化慢，单独一个事件）。
    AudioDevices(AudioDevices),
    Brightness(f32),
    Network(NetworkState),
    Battery(Option<BatteryState>),
    /// 当前电源模式（性能/平衡/节能）。
    Power(PowerMode),
    /// 录屏状态（阶段、时长、落盘路径）。
    Record(RecordState),
    /// 摄像头 / 麦克风是否正在被占用（菜单栏隐私指示）。
    Capture(CaptureState),
    /// 天气；服务层还没拿到数据时是 `None`。
    Weather(Option<WeatherState>),
    Media(MediaState),
    /// 当前曲目的同步歌词；没有曲目/没拉到/纯文本歌词时是 `None`。
    Lyrics(Option<LyricsState>),
    /// 当前所有活着的通知（已按服务层的顺序排好）。
    Notifications(Vec<Notification>),
    /// 菜单栏右侧的托盘图标（SNI host 的快照）。
    Tray(Vec<TrayItem>),
    /// polkit：`Some` = 正在等密码，`None` = 请求没了（认证成功 / 被撤销）。
    Polkit(Option<PolkitPrompt>),
    /// polkit 认证失败（提示留着，让用户重输）。
    PolkitFailed(String),
    /// 启动器索引（`.desktop` 全量）。
    Apps(Vec<AppEntry>),
    /// 剪贴板历史快照。
    Clipboard(Vec<ClipboardEntry>),
    /// 固定片段列表；与历史分开推，避免每次复制都重传。
    ClipboardSnippets(Vec<SnippetEntry>),
    /// 系统剪贴板的文本（`ReadClipboard` 的回话）；空/非文本时 `None`。
    ClipboardText(Option<String>),
    /// 系统剪贴板里的文件列表（`ReadClipboardFiles` 的回话，按 `text/uri-list`
    /// 解析成绝对路径）；空表示剪贴板里没有文件。
    ClipboardFiles(Vec<String>),
    /// 锁屏密码认证结果（`Unlock` 的回话）：`true` = 可以解锁。
    Auth(bool),
    /// 改密码结果（`ChangePassword` 的回话）：`true` = PAM 已写回。
    PasswordChanged(bool),
    /// 添加本地用户结果（`AddUser` 的回话）；`Err` 是助手返回的一行原因。
    UserAdded(Result<(), String>),
    /// 暂存架快照；空 vec 表示架子空了。
    Shelf(Vec<ShelfEntry>),
    /// logind 的外部空闲 / 睡眠抑制剂（5s 采一次）。
    Inhibitors(IdleInhibitors),
    /// 前台真实应用导出的全局菜单；空 `roots` 表示没有导出，界面回退通用项。
    AppMenu(AppMenu),
    /// 电源命令失败（Live 会话没有 logind、polkit 拒绝等）。
    ///
    /// 以前只 `eprintln!`，外壳已经把界面切成「正在关机」，失败后用户就停在
    /// 关机页只能强制断电。带上动作类型，外壳才能回退会话状态并说明原因。
    PowerFailed {
        action: PowerAction,
        message: String,
    },
}

/// 电源命令的四种动作（失败回执要说是哪一条没成）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerAction {
    Sleep,
    Restart,
    ShutDown,
    LogOut,
}

impl PowerAction {
    /// PAM/logind 的错误信息之外，给界面一句「什么没做成」。
    pub fn label(self) -> &'static str {
        match self {
            Self::Sleep => "睡眠",
            Self::Restart => "重新启动",
            Self::ShutDown => "关机",
            Self::LogOut => "退出登录",
        }
    }

    /// 英文界面用的同一条提示；抛给外壳按 `i18n::english()` 选。
    pub fn label_en(self) -> &'static str {
        match self {
            Self::Sleep => "sleep",
            Self::Restart => "restart",
            Self::ShutDown => "shut down",
            Self::LogOut => "log out",
        }
    }
}

/// 外壳往桥送的命令。
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// 0.0..=1.0
    SetVolume(f32),
    ToggleMute,
    /// 输入（麦克风）滑杆，0.0..=1.0。
    SetInputVolume(f32),
    ToggleInputMute,
    /// 切默认输出/输入；参数是 `AudioDevice::name`。
    SetDefaultSink(String),
    SetDefaultSource(String),
    /// 0.0..=1.0
    SetBrightness(f32),
    ToggleWifi,
    ToggleBluetooth,
    RescanWifi,
    /// 连接 Wi-Fi；开放网络传 `None`，已保存网络也传 `None`。
    ConnectWifi { ssid: String, password: Option<String> },
    DisconnectWifi(String),
    /// 忘记一个已保存的 Wi-Fi：`nmcli connection delete id <ssid>`。
    ForgetWifi(String),
    /// 隐藏 SSID：手输名字 + 安全类型（先 `connection add` 再 `up`）。
    ConnectHiddenWifi {
        ssid: String,
        password: String,
        security: crate::netcfg::WifiSecurity,
    },
    /// 802.1X 企业网：EAP 方法 / 身份 / 密码 / CA。
    ConnectEnterpriseWifi(crate::netcfg::EnterpriseWifi),
    /// 导入 `.ovpn` / `.conf`：`nmcli connection import`。
    ImportVpn(String),
    /// 手动新建 WireGuard 隧道。
    AddWireGuard(crate::netcfg::WireGuardSpec),
    /// 门户登录：让浏览器打开 NetworkManager 的探测地址，用户自己过认证页。
    OpenPortalLogin,
    ScanBluetooth,
    ConnectBluetooth(String),
    DisconnectBluetooth(String),
    /// 移除配对：`bluetoothctl remove <mac>`。
    BluetoothForget(String),
    /// 按 NetworkManager 连接名启用/停用 VPN。
    ConnectVpn(String),
    DisconnectVpn(String),
    /// 开一个 Wi-Fi 热点；密码留空 = 开放热点。
    StartHotspot { ssid: String, password: String },
    StopHotspot,
    SetStaticIpv4 {
        interface: String,
        address: String,
        prefix: u8,
        gateway: String,
        dns: String,
    },
    /// 改回 DHCP 并清掉静态地址。
    ClearStaticIpv4(String),
    /// 性能 / 平衡 / 节能。
    SetPowerMode(PowerMode),
    /// 开始录屏；`directory` 是设置里的保存目录（`None` = `~/Videos`）。
    ///
    /// `target`/`audio` 由外壳按设置页的选择填；`None` = 整屏 + 桌面声音
    /// （和旧行为一致，菜单栏/控制中心的单键录制不用改）。
    StartRecording {
        directory: Option<String>,
        target: Option<RecordScope>,
        audio: Option<RecordAudioChoice>,
    },
    StopRecording,
    TogglePauseRecording,
    MediaPlayPause,
    MediaNext,
    MediaPrevious,
    /// MPRIS `Stop`：XF86AudioStop 走这里，和另外三个媒体键共用一套回读。
    MediaStop,
    /// 关掉一条通知（服务层的 id）。
    CloseNotification(u32),
    /// 专注模式 = 通知免打扰；服务层不再把新通知推到横幅。
    SetDnd(bool),
    /// 触发通知上的某个动作按钮。
    InvokeNotificationAction { id: u32, key: String },

    // ── 托盘 ──
    /// 点托盘图标（`Event::Tray` 里的下标）：走 SNI 的 `Activate`。
    TrayActivate(usize),
    /// 点托盘菜单里的一项。
    TrayMenuItem { tray: usize, id: i32 },

    // ── 第三方应用全局菜单 ──
    /// 拉取某扇真实窗口导出的 DBusMenu；`pid` 用来在 app_id 对不上时反查 bus name。
    RequestAppMenu {
        window_id: u64,
        app_id: String,
        pid: Option<i32>,
    },
    /// 点击应用菜单项（`Event` 回传给导出方）。
    AppMenuItem {
        bus_name: String,
        path: String,
        id: i32,
    },

    // ── polkit ──
    /// 用这个密码认证当前请求；空串等于取消。
    AnswerPolkit(String),
    /// 用户点了取消 / Esc。
    CancelPolkit,

    // ── 会话 ──
    Sleep,
    Restart,
    ShutDown,
    LogOut,
    /// 用这个密码给当前用户做一次 PAM 认证（锁屏解锁）；结果走 `Event::Auth`。
    Unlock(String),
    /// 给当前用户改密码：旧密码 + 新密码；结果走 `Event::PasswordChanged`。
    ChangePassword { current: String, new: String },
    /// 创建一个本地用户（仅本次 Live 会话有效）；密码走 pkexec 助手的 stdin，
    /// 不放进命令行。结果走 `Event::UserAdded`。
    AddUser { name: String, password: String },
    /// 推出一个外接卷：参数是挂载点绝对路径（桌面卷图标右键「推出」）。
    EjectVolume(String),

    // ── 启动器 / 剪贴板 ──
    /// 按 `AppEntry::id` 启动一个 `.desktop` 应用。
    LaunchApp(String),
    /// 退出 / 强制退出一个 `.desktop` 应用。
    ///
    /// 外壳手里只有窗口，没有 pid；这里按 `.desktop` 的 `Exec` 取可执行名，
    /// `TERM` 先礼后兵，`KILL` 给「强制退出」用。
    QuitApp { id: String, force: bool },
    /// 重新拉一遍剪贴板历史（打开浮层时）。
    RefreshClipboard,
    /// 把某一条写回剪贴板。
    CopyClipboard(String),
    /// 把一段纯文本写进系统剪贴板（emoji、路径、Spotlight 结果）。
    /// 往系统剪贴板写纯文本（所有内置文本控件共用）。
    CopyText(String),
    /// 读系统剪贴板的纯文本；结果走 `Event::ClipboardText`。
    ReadClipboard,
    /// 读系统剪贴板里的文件列表（`text/uri-list`）；结果走 `Event::ClipboardFiles`。
    ReadClipboardFiles,
    /// 把一批绝对路径写进系统剪贴板（`text/uri-list` + 图片预览），
    /// 让 Finder 的 ⌘C 能被外部文件管理器粘贴。
    CopyPaths(Vec<String>),
    ClearClipboard,
    /// 把一条历史固定成片段。
    PinClipboard(String),
    /// 把一段文本存成新片段；标题由服务层从首行截取。
    AddSnippet(String),
    /// 按片段 id 复制（文本或图片）。
    CopySnippet(String),
    /// 按片段 id 删除。
    UnpinSnippet(String),
    /// 按内容删除一个片段。
    UnpinClipboard(String),
    /// 播放系统提示音；参数是事件名（目前只用 "message-new-instant"）。
    PlaySound(String),

    // ── 暂存架 ──
    /// 把一批绝对路径放进暂存架（Finder 右键 / 文件菜单）。
    AddToShelf(Vec<String>),
    /// 按 `ShelfEntry::id` 移除一条。
    RemoveShelfItem(String),
    /// 清空暂存架。
    ClearShelf,
    /// 把某一条的路径拷进系统剪贴板（`text/uri-list` 等）。
    CopyShelfItem(String),
    /// 把整架内容拷进系统剪贴板。
    CopyShelfAll,
}


/// 0..=100 → 0.0..=1.0。
pub fn percent_to_fraction(percent: u32) -> f32 {
    (percent.min(100) as f32) / 100.0
}

/// 0.0..=1.0 → 0..=100（四舍五入，钳在 0..=100）。
pub fn fraction_to_percent(fraction: f32) -> u32 {
    if !fraction.is_finite() {
        return 0;
    }
    (fraction.clamp(0.0, 1.0) * 100.0).round() as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_and_fraction_round_trip() {
        for p in [0u32, 1, 37, 62, 99, 100] {
            assert_eq!(fraction_to_percent(percent_to_fraction(p)), p);
        }
        assert_eq!(fraction_to_percent(-3.0), 0);
        assert_eq!(fraction_to_percent(9.0), 100);
        assert_eq!(fraction_to_percent(f32::NAN), 0);
    }

    #[test]
    fn audio_state_reads_and_writes_percent() {
        let s = AudioState::from_percent(38, false);
        assert!((s.volume - 0.38).abs() < 1e-6);
        assert_eq!(s.percent(), 38);
        // 服务层可能回 0..=100 之外的值，别让滑杆越界。
        let loud = AudioState::from_percent(140, true);
        assert_eq!(loud.volume, 1.0);
        assert!(loud.muted);
    }

    #[test]
    fn network_glyph_prefers_wired_then_wifi_strength() {
        let wired = NetworkState {
            ethernet: true,
            wifi: true,
            ssid: "home".into(),
            signal: 90,
            ..Default::default()
        };
        assert_eq!(wired.glyph_kind(), LinkGlyph::Wired);

        let strong = NetworkState {
            wifi: true,
            ssid: "home".into(),
            signal: 80,
            ..Default::default()
        };
        assert_eq!(strong.glyph_kind(), LinkGlyph::WifiStrong);

        let weak = NetworkState {
            wifi: true,
            ssid: "home".into(),
            signal: 20,
            ..Default::default()
        };
        assert_eq!(weak.glyph_kind(), LinkGlyph::WifiWeak);

        let idle = NetworkState {
            wifi: true,
            ..Default::default()
        };
        assert_eq!(idle.glyph_kind(), LinkGlyph::WifiOn);

        let off = NetworkState::default();
        assert_eq!(off.glyph_kind(), LinkGlyph::Off);
    }

    #[test]
    fn battery_levels_cover_the_whole_range() {
        assert_eq!(BatteryState { percent: 5, charging: false }.level(), 0);
        assert_eq!(BatteryState { percent: 20, charging: false }.level(), 1);
        assert_eq!(BatteryState { percent: 50, charging: false }.level(), 2);
        assert_eq!(BatteryState { percent: 70, charging: false }.level(), 3);
        assert_eq!(BatteryState { percent: 100, charging: false }.level(), 4);
    }

    #[test]
    fn notification_time_text_stays_short() {
        let mut n = Notification::default();
        assert_eq!(n.time_text(), "now");
        n.age_secs = 65;
        assert_eq!(n.time_text(), "1 min ago");
        n.age_secs = 600;
        assert_eq!(n.time_text(), "10 min ago");
        n.age_secs = 7200;
        assert_eq!(n.time_text(), "2 h ago");
    }

    #[test]
    fn media_subtitle_uses_artist() {
        let m = MediaState {
            title: "Song".into(),
            artist: "Band".into(),
            ..Default::default()
        };
        assert_eq!(m.subtitle(), "Band");
        assert_eq!(MediaState::default().subtitle(), "");
    }

    #[test]
    fn lyrics_current_line_follows_the_index() {
        let lyrics = LyricsState {
            title: "Song".into(),
            artist: "Band".into(),
            lines: vec![
                LyricLine {
                    at_ms: 0,
                    text: "first".into(),
                },
                LyricLine {
                    at_ms: 5000,
                    text: "second".into(),
                },
            ],
            current: Some(1),
        };
        assert_eq!(lyrics.current_text(), Some("second"));

        let empty = LyricsState {
            lines: vec![LyricLine {
                at_ms: 0,
                text: String::new(),
            }],
            current: Some(0),
            ..Default::default()
        };
        assert_eq!(empty.current_text(), None);
    }
}
