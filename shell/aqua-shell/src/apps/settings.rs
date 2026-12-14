//! 系统设置：改的东西真的生效，也真的写回磁盘。
//!
//! 每个开关都对应 `config::Settings` 的一个字段，App 那边统一落盘并重算
//! 主题；这个模块只负责画和发消息，不自己存状态——设置窗口关了再开，
//! 看到的还是同一份值。

use aqua_theme::{TextStyle, metrics};
use aqua_ui::glyph::{self, Sym};
use aqua_ui::{IntoElement, label, label_scroll_x};
use iced::widget::{
    column, container, image, mouse_area, row, scrollable, slider, text, text_input, toggler,
};
use iced::{Alignment, ContentFit, Element, Length, Padding};

use crate::app::{App, Message};
use crate::config::{self, Accent, Appearance, DockPosition, WallpaperChoice};
use crate::i18n::{self, Lang, t};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Appearance,
    Wallpaper,
    Desktop,
    Displays,
    Sound,
    Network,
    Printers,
    Notifications,
    Keyboard,
    Trackpad,
    Mouse,
    Accessibility,
    Privacy,
    Battery,
    General,
    SoftwareUpdate,
    DateTime,
    About,
}

impl Pane {
    pub const ALL: [Pane; 18] = [
        Pane::Appearance,
        Pane::Wallpaper,
        Pane::Desktop,
        Pane::Displays,
        Pane::Sound,
        Pane::Network,
        Pane::Printers,
        Pane::Notifications,
        Pane::Keyboard,
        Pane::Trackpad,
        Pane::Mouse,
        Pane::Accessibility,
        Pane::Privacy,
        Pane::Battery,
        Pane::General,
        Pane::SoftwareUpdate,
        Pane::DateTime,
        Pane::About,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Appearance => t("外观", "Appearance"),
            Self::Wallpaper => t("壁纸", "Wallpaper"),
            Self::Desktop => t("桌面与程序坞", "Desktop & Dock"),
            Self::Displays => t("显示器", "Displays"),
            Self::Sound => t("声音", "Sound"),
            Self::Network => t("网络", "Network"),
            // 只做打印：扫描（SANE）还没接，标题就不能带「扫描仪」，
            // 否则用户会去找一个不存在的入口（14.8）。
            Self::Printers => t("打印机", "Printers"),
            Self::Notifications => t("通知", "Notifications"),
            Self::Keyboard => t("键盘", "Keyboard"),
            Self::Trackpad => t("触控板", "Trackpad"),
            Self::Mouse => t("鼠标", "Mouse"),
            Self::Accessibility => t("辅助功能", "Accessibility"),
            Self::Privacy => t("隐私与安全性", "Privacy & Security"),
            Self::Battery => t("电池", "Battery"),
            Self::General => t("通用", "General"),
            Self::SoftwareUpdate => t("软件更新", "Software Update"),
            Self::DateTime => t("日期与时间", "Date & Time"),
            Self::About => t("关于", "About"),
        }
    }

    fn glyph(self) -> Sym {
        match self {
            Self::Appearance => Sym::BRIGHTNESS,
            Self::Wallpaper => Sym::GRID,
            Self::Desktop => Sym::DESKTOP,
            Self::Displays => Sym::DESKTOP,
            Self::Sound => Sym::VOLUME,
            Self::Network => Sym::NETWORK,
            Self::Printers => Sym::DOCUMENTS,
            Self::Notifications => Sym::MOON,
            Self::Keyboard => Sym::SETTINGS,
            Self::Trackpad => Sym::DESKTOP,
            Self::Mouse => Sym::DESKTOP,
            Self::Accessibility => Sym::USER,
            Self::Privacy => Sym::LOCK,
            Self::Battery => Sym::BATTERY,
            Self::General => Sym::SETTINGS,
            Self::SoftwareUpdate => Sym::DOWNLOAD,
            Self::DateTime => Sym::CLOCK,
            Self::About => Sym::USER,
        }
    }

    /// 页名的稳定 ASCII key（搜索用，也是 `AQUA_SHOT_SETTINGS=` 的写法）。
    pub fn key(self) -> &'static str {
        match self {
            Self::Appearance => "appearance",
            Self::Wallpaper => "wallpaper",
            Self::Desktop => "desktop",
            Self::Displays => "displays",
            Self::Sound => "sound",
            Self::Network => "network",
            Self::Printers => "printers",
            Self::Notifications => "notifications",
            Self::Keyboard => "keyboard",
            Self::Trackpad => "trackpad",
            Self::Mouse => "mouse",
            Self::Accessibility => "accessibility",
            Self::Privacy => "privacy",
            Self::Battery => "battery",
            Self::General => "general",
            Self::SoftwareUpdate => "update",
            Self::DateTime => "datetime",
            Self::About => "about",
        }
    }

    /// 出图 / 脚本用的稳定名字（`AQUA_SHOT_SETTINGS=keyboard`）。
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "appearance" => Some(Self::Appearance),
            "wallpaper" => Some(Self::Wallpaper),
            "desktop" | "dock" => Some(Self::Desktop),
            "displays" | "display" => Some(Self::Displays),
            "sound" | "audio" => Some(Self::Sound),
            "network" | "wifi" => Some(Self::Network),
            "printers" | "printer" | "scanners" => Some(Self::Printers),
            "notifications" => Some(Self::Notifications),
            "keyboard" | "shortcuts" => Some(Self::Keyboard),
            "trackpad" | "touchpad" => Some(Self::Trackpad),
            "mouse" | "pointer" => Some(Self::Mouse),
            "accessibility" | "a11y" => Some(Self::Accessibility),
            "privacy" => Some(Self::Privacy),
            "battery" => Some(Self::Battery),
            "general" => Some(Self::General),
            "update" | "updates" | "software-update" | "software" => Some(Self::SoftwareUpdate),
            "datetime" | "date-time" | "time" | "date" => Some(Self::DateTime),
            "about" => Some(Self::About),
            _ => None,
        }
    }
}

pub struct PrinterInfo {
    pub name: String,
    pub state: String,
    pub jobs: usize,
    /// CUPS 设备 URI（`lpstat -v`）；没有时为空。
    pub uri: Option<String>,
}

/// 服务监督的一行。`status.tsv` 是追加式的，进「关于」页时读一次、
/// 每个服务只留最后一条，不在每帧重读磁盘。
#[derive(Debug, Clone)]
pub struct ServiceRow {
    pub name: String,
    pub scope: String,
    pub event: String,
    pub restarts: String,
    pub note: String,
    pub crashes: usize,
}

pub struct Model {
    pub pane: Pane,
    /// 便签数量。构建视图时不再每帧 `read_dir`；切到「通用」时刷新一次。
    notes: usize,
    /// 网络页选中的 Wi-Fi（SSID）；密码框只对当前选择生效。
    pub selected_wifi: Option<String>,
    pub wifi_password: String,
    /// VPN：按 NetworkManager 里已有的连接名启停，不在这里新建配置。
    pub vpn_name: String,
    /// Wi-Fi 热点。
    pub hotspot_ssid: String,
    pub hotspot_password: String,
    /// 有线静态 IPv4。前缀先按字符串收，提交时再解析。
    pub static_interface: String,
    pub static_address: String,
    pub static_prefix: String,
    pub static_gateway: String,
    pub static_dns: String,
    /// 网络页最近一次输入校验失败的原因；成功提交后清空。
    pub network_notice: Option<String>,
    /// 隐藏 SSID：手输名字 + 安全类型 + 密码（缺口 1.5）。
    pub hidden_ssid: String,
    pub hidden_security: aqua_bridge::netcfg::WifiSecurity,
    pub hidden_password: String,
    /// 802.1X 企业网表单。
    pub eap_ssid: String,
    pub eap_method: String,
    pub eap_identity: String,
    pub eap_password: String,
    pub eap_ca_cert: String,
    /// VPN 导入：`.ovpn` / `.conf` 的路径。
    pub vpn_import_path: String,
    /// 手动新建 WireGuard 的表单。
    pub wg_name: String,
    pub wg_private_key: String,
    pub wg_address: String,
    pub wg_peer_key: String,
    pub wg_endpoint: String,
    pub wg_allowed_ips: String,
    /// 网络页当前展开的表单：`wifi`（默认）/ `hidden` / `eap` / `vpn` / `wg`。
    pub network_form: String,
    /// 代理表单最近一次应用的结果（成功/失败）；只影响网络页的一行提示。
    pub proxy_notice: Option<String>,
    /// 蓝牙页选中的设备 MAC。
    pub selected_bluetooth: Option<String>,
    /// 麦克风音量拖动时的本地值：桥回读慢半拍，直接用 `bridge.audio_devices.input_volume`
    /// 会让滑块每帧弹回旧位置，看起来「拖了没反应」。
    pub input_volume_preview: Option<f32>,
    /// 壁纸页的本地图片候选（进页面时扫一次 `~/Pictures` 两层）。
    pub wallpaper_candidates: Vec<std::path::PathBuf>,
    /// 日期与时间页的状态行（timedatectl 的 NTP 状态）；进页面时读一次。
    pub time_status: Option<String>,
    /// 打印机页：`lpstat -p -d -v` / `lpstat -o` 的结果；进页面时读一次。
    pub printers: Vec<PrinterInfo>,
    /// 扫描仪（`scanimage -L`）与扫描选项；进本页时读一次设备。
    pub scan: crate::scan::Sheet,
    pub default_printer: Option<String>,
    pub printer_notice: Option<String>,
    /// 添加打印机的表单：名称 / 设备 URI / 驱动（空 = everywhere）。
    pub printer_name: String,
    pub printer_uri: String,
    pub printer_model: String,
    pub search: String,
    /// 日期与时间：时区搜索、手动时间输入与最近一次操作提示。
    pub tz_query: String,
    pub manual_time: String,
    pub time_notice: Option<String>,
    /// NTP 服务器的编辑草稿（`None` = 还没改，显示设置里的值）。
    pub ntp_server: Option<String>,
    /// 隐私页的应用授权列表；进页面时读一次盘，不在每帧读。
    pub permissions: Vec<aqua_bridge::permissions::Entry>,
    /// 账户页草稿：显示名（进入「通用」页时从设置里带出来）。
    pub display_name: String,
    /// 改锁屏密码表单：当前 / 新 / 确认。
    pub pwd_current: String,
    pub pwd_new: String,
    pub pwd_confirm: String,
    /// 改密码的回执（成功/失败原因）；提交中为 `None`。
    pub pwd_notice: Option<String>,
    /// 已经发出 ChangePassword，等桥回话；期间按钮置灰。
    pub pwd_busy: bool,
    /// 保存位置草稿：截图 / 录屏（空 = 默认目录）。
    pub screenshot_dir: String,
    pub recording_dir: String,
    pub save_dirs_notice: Option<String>,
    /// 录屏：目标 / 音频 / 具体设备（进页面时从设置带出来）。
    pub record_target: String,
    pub record_audio: String,
    pub record_audio_device: String,
    /// PulseAudio 源列表；进页面/刷新时读一次，不每帧 `pactl`。
    pub record_devices: Vec<aqua_bridge::RecordSource>,
    /// 正在等 niri 的窗口拾取（点「选择窗口…」之后）。
    pub record_picking: bool,
    /// 开录前被拦下来的原因（窗口已关、没有前台窗口……）；成功开录后清空。
    pub record_notice: Option<String>,
    /// 登录项列表（进「通用」页时扫一次 autostart 目录）。
    pub autostart: Vec<crate::autostart::Entry>,
    pub autostart_notice: Option<String>,
    /// 默认应用：当前 mimeapps.list 的 MIME → desktop id；进页面/改完时读一次。
    pub defaults: std::collections::BTreeMap<String, String>,
    /// 正在为哪一类选默认应用（CATEGORIES 下标）；`None` = 列表视图。
    pub default_app_pick: Option<usize>,
    pub default_apps_notice: Option<String>,
    /// 关于 → 诊断：最近一次 `aqua-doctor --quiet` 的输出（空 = 还没跑）。
    pub doctor_notice: Option<String>,
    /// 关于 → 诊断：三组 supervisor 的服务状态（进页面时读一次）。
    pub services: Vec<ServiceRow>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    SelectPane(Pane),
    /// 搜索结果点中某一设置行：跳页并高亮这一行。
    SelectPaneHit(Pane, String),
    SetAppearance(Appearance),
    SetAccent(Accent),
    SetWallpaper(WallpaperChoice),
    /// 选一张本地图片当壁纸；`None` = 回到内置壁纸。
    SetCustomWallpaper(Option<std::path::PathBuf>),
    /// 重扫 `~/Pictures`（用户刚把图拖进目录时不用重启设置）。
    RefreshWallpapers,
    ToggleMagnify(bool),
    /// 减少动态效果（Dock 弹跳/放大等）
    ToggleReduceMotion(bool),
    /// 辅助功能：高对比度、降低透明度
    ToggleHighContrast(bool),
    ToggleReduceTransparency(bool),
    /// 辅助功能：界面字号（百分比，70–200，步进 10）
    SetTextScale(u16),
    /// 新通知提示音
    ToggleNotificationSound(bool),
    /// 横幅是否显示正文（隐私）
    ToggleNotificationPreview(bool),
    /// 低电量提示阈值（0 = 关闭）
    SetLowBatteryWarn(u32),
    /// 按应用静音通知：`(应用名, 是否静音)`
    SetAppMuted(String, bool),
    /// Dock 大小
    SetDockScale(f32),
    /// Dock 自动隐藏
    ToggleDockAutohide(bool),
    /// Dock 停靠边
    SetDockPosition(DockPosition),
    /// Dock 固定项：添加 / 移除某个应用（`true` = 固定）。
    DockPin(String, bool),
    /// Dock 固定项排序：`-1` 上移，`1` 下移。
    DockMove(String, i32),
    /// Dock 固定项恢复默认 8 个应用。
    DockReset,
    ToggleClock(bool),
    ToggleHidden(bool),
    ToggleWeather(bool),
    /// 界面语言
    SetLanguage(Lang),
    /// 空闲超时（秒，0 = 关闭）
    SetIdleDim(u32),
    /// 自动锁屏（秒，0 = 关闭）
    SetIdleLock(u32),
    SetIdleSuspend(u32),
    /// 防止休眠（caffeine）
    ToggleCaffeine(bool),
    /// 声音页：切默认输出/输入、调输入音量、静音麦克风。
    SelectSink(String),
    SelectSource(String),
    /// 日期与时间：切换系统时区（IANA 名）。
    SetTimezone(String),
    /// 日期与时间：立刻打开网络时间同步。
    SyncTime,
    SetInputVolume(f32),
    ToggleInputMute,
    /// 网络页：扫描、选中、连接/断开 Wi-Fi 与蓝牙。
    RescanWifi,
    /// 打印机页：重读 `lpstat`，或取消所有队列里的任务。
    RefreshPrinters,
    CancelPrintJobs,
    PrinterNameChanged(String),
    PrinterUriChanged(String),
    PrinterModelChanged(String),
    AddPrinter,
    RemovePrinter(String),
    SetDefaultPrinter(String),
    SelectWifi(String),
    WifiPasswordChanged(String),
    ConnectWifi,
    DisconnectWifi,
    /// 忘记已保存的 Wi-Fi（`nmcli connection delete id`）。
    ForgetWifi(String),
    /// 网络页表单切换：wifi / hidden / eap / vpn / wg。
    NetworkForm(String),
    HiddenSsidChanged(String),
    HiddenSecurityChanged(aqua_bridge::netcfg::WifiSecurity),
    HiddenPasswordChanged(String),
    ConnectHiddenWifi,
    EapSsidChanged(String),
    EapMethodChanged(String),
    EapIdentityChanged(String),
    EapPasswordChanged(String),
    EapCaCertChanged(String),
    ConnectEnterpriseWifi,
    VpnImportPathChanged(String),
    ImportVpn,
    WgNameChanged(String),
    WgPrivateKeyChanged(String),
    WgAddressChanged(String),
    WgPeerKeyChanged(String),
    WgEndpointChanged(String),
    WgAllowedIpsChanged(String),
    AddWireGuard,
    /// 门户登录：打开浏览器过认证页。
    OpenPortalLogin,
    ScanBluetooth,
    SelectBluetooth(String),
    ConnectBluetooth,
    DisconnectBluetooth,
    /// 移除配对：`bluetoothctl remove <mac>`，设备会从已配对列表消失。
    ForgetBluetooth,
    VpnNameChanged(String),
    ConnectVpn,
    DisconnectVpn,
    HotspotSsidChanged(String),
    HotspotPasswordChanged(String),
    StartHotspot,
    StopHotspot,
    StaticInterfaceChanged(String),
    StaticAddressChanged(String),
    StaticPrefixChanged(String),
    StaticGatewayChanged(String),
    StaticDnsChanged(String),
    ApplyStaticIpv4,
    ClearStaticIpv4,
    /// 系统代理：开关、三类端点与直连列表；ApplyProxy 统一写入 GSettings。
    ToggleProxy(bool),
    ProxyHttpChanged(String),
    ProxyHttpsChanged(String),
    ProxySocksChanged(String),
    ProxyIgnoreChanged(String),
    ApplyProxy,
    /// 显示器：改某块输出的缩放（niri `OutputAction::Scale`）。
    SetOutputScale(String, f64),
    /// 切输出模式：输出名、宽、高、刷新率（毫赫兹）。
    SetOutputMode(String, u32, u32, u32),
    /// 把输出挪到逻辑坐标 `(x, y)`。
    SetOutputPosition(String, i32, i32),
    /// 旋转输出：`Normal` / `90` / `180` / `270`。
    SetOutputTransform(String, String),
    /// 电源模式。
    SetPowerMode(aqua_bridge::PowerMode),
    /// 键盘页：开始录制某个动作的快捷键。
    RecordShortcut(crate::keymap::Action),
    /// 键盘页：清掉某个动作的快捷键。
    ClearShortcut(crate::keymap::Action),
    /// 键盘页：恢复默认快捷键表。
    ResetShortcuts,
    /// 键盘页：xkb 布局 / 变体 / 切换键、输入法与输入源（缺口 1.7）。
    SetXkbLayout(String),
    SetXkbVariant(String),
    SetXkbOptions(String),
    SetImeEnabled(bool),
    SetImeSources(String),
    ApplyInputSettings,
    OpenImeSettings,
    /// 触控板：自然滚动 / 轻拍 / 两指点按 / 轻拍拖动
    SetTrackpadNaturalScroll(bool),
    SetTrackpadTap(bool),
    SetTrackpadClickfinger(bool),
    SetTrackpadDrag(bool),
    /// 触控板：加速度曲线（adaptive / flat）
    SetTrackpadAccelProfile(String),
    /// 触控板 / 鼠标：指针速度（niri accel-speed）
    SetTrackpadSpeed(f32),
    SetMouseSpeed(f32),
    /// 鼠标：主按钮在右 / 自然滚动
    SetMouseLeftHanded(bool),
    SetMouseNaturalScroll(bool),
    /// 侧栏搜索框
    SettingsSearch(String),
    /// 日期与时间：时区搜索、NTP 开关与服务器、手动改时间
    TimezoneQuery(String),
    ToggleNtp(bool),
    NtpServerChanged(String),
    ApplyNtpServer,
    ManualTimeChanged(String),
    ApplyManualTime,
    /// 设置页里的录屏开始/停止/暂停（同一入口）。
    ToggleRecording,
    /// 暂停或继续当前录制。
    TogglePauseRecording,
    /// 隐私页：撤销某个应用的一项权限（应用 id、能力 key）。
    RevokePermission(String, String),
    /// 账户页：显示名草稿 / 保存（只影响 Aqua 自己的锁屏与菜单栏）。
    SetDisplayDraft(String),
    SaveDisplayName,
    /// 账户页：改锁屏密码的三格与提交（走 PAM）。
    PwdCurrent(String),
    PwdNew(String),
    PwdConfirm(String),
    ApplyPassword,
    /// 保存位置：截图目录 / 录屏目录（空 = 默认）。
    ScreenshotDir(String),
    RecordingDir(String),
    SaveSaveDirs,
    /// 录屏：整屏 / 某块显示器 / 当前窗口 / 指定窗口 id（`window:<id>`）。
    RecordTargetChanged(String),
    /// 录屏：无声 / 桌面 / 麦克风 / 两者 / 指定设备。
    RecordAudioChanged(String),
    /// 录屏：具体音频源（PulseAudio source 名）。
    RecordAudioDeviceChanged(String),
    /// 录屏：让 niri 进入窗口拾取，点哪扇就录哪扇。
    RecordPickWindow,
    /// 录屏：重新列一遍 PulseAudio 源。
    RefreshRecordDevices,
    /// 窗口摆放：`floating`（新窗口浮起，macOS 手感）/ `tiling`（niri 平铺）。
    SetWindowPlacement(String),
    /// 登录项：开关 / 删除用户覆盖 / 刷新。
    ToggleAutostart(String, bool),
    RemoveAutostart(String),
    RefreshAutostart,
    /// 默认应用：打开某一类的“选择应用”列表。
    PickDefaultApp(usize),
    /// 默认应用：选中某个 desktop id；空字符串 = 交回系统默认。
    ChooseDefaultApp(String),
    /// 默认应用：关掉选择列表，回到类别视图。
    CloseDefaultPicker,
    /// 诊断：跑一次 `aqua-doctor --quiet`，把 FAIL 行显示在卡片里。
    RunDoctor,
    /// 软件更新：改 manifest 地址草稿 / 镜像前缀草稿 / 保存配置。
    UpdateUrlDraft(String),
    UpdateMirrorDraft(String),
    SaveUpdateConfig,
    ToggleAutoUpdate(bool),
    SetUpdateChannel(crate::update::Channel),
    /// 软件更新：检查 / 下载 / 安装 / 回滚。
    UpdateCheck,
    UpdateDownload,
    UpdateInstall,
    UpdateRollback(String),
    RefreshUpdate,
    /// 软件安装：装一个本地包 / 卸载一个我们装过的应用。
    InstallPackage(std::path::PathBuf),
    UninstallApp(crate::update::InstalledApp),
    Reset,
    RevealConfig,
}

impl Model {
    pub fn new() -> Self {
        Self {
            pane: Pane::Appearance,
            notes: notes_count(),
            selected_wifi: None,
            wifi_password: String::new(),
            vpn_name: String::new(),
            hotspot_ssid: String::new(),
            hotspot_password: String::new(),
            static_interface: String::new(),
            static_address: String::new(),
            static_prefix: "24".into(),
            static_gateway: String::new(),
            static_dns: String::new(),
            network_notice: None,
            hidden_ssid: String::new(),
            hidden_security: aqua_bridge::netcfg::WifiSecurity::WpaPsk,
            hidden_password: String::new(),
            eap_ssid: String::new(),
            eap_method: "peap".into(),
            eap_identity: String::new(),
            eap_password: String::new(),
            eap_ca_cert: String::new(),
            vpn_import_path: String::new(),
            wg_name: String::new(),
            wg_private_key: String::new(),
            wg_address: String::new(),
            wg_peer_key: String::new(),
            wg_endpoint: String::new(),
            wg_allowed_ips: "0.0.0.0/0, ::/0".into(),
            network_form: "wifi".into(),
            proxy_notice: None,
            selected_bluetooth: None,
            input_volume_preview: None,
            wallpaper_candidates: config::wallpaper_candidates(),
            time_status: None,
            printers: Vec::new(),
            scan: crate::scan::Sheet::default(),
            default_printer: None,
            printer_notice: None,
            printer_name: String::new(),
            printer_uri: String::new(),
            printer_model: String::new(),
            search: String::new(),
            tz_query: String::new(),
            manual_time: String::new(),
            time_notice: None,
            ntp_server: None,
            permissions: aqua_bridge::permissions::Store::load().entries(),
            display_name: String::new(),
            pwd_current: String::new(),
            pwd_new: String::new(),
            pwd_confirm: String::new(),
            pwd_notice: None,
            pwd_busy: false,
            screenshot_dir: String::new(),
            recording_dir: String::new(),
            save_dirs_notice: None,
            record_target: "screen".to_string(),
            record_audio: "desktop".to_string(),
            record_audio_device: String::new(),
            record_devices: Vec::new(),
            record_picking: false,
            record_notice: None,
            autostart: Vec::new(),
            autostart_notice: None,
            defaults: crate::default_apps::read_defaults(),
            default_app_pick: None,
            default_apps_notice: None,
            doctor_notice: None,
            services: Vec::new(),
        }
    }

    /// 默认应用只在进页面 / 改完时读盘，不每帧读 mimeapps.list。
    pub fn refresh_default_apps(&mut self) {
        self.defaults = crate::default_apps::read_defaults();
        self.default_apps_notice = None;
    }

    /// 重新读一遍权限表（设置页刚打开、或撤销之后）。
    pub fn refresh_permissions(&mut self) {
        self.permissions = aqua_bridge::permissions::Store::load().entries();
    }

    /// 进「关于」页时读一次三组 supervisor 状态，避免诊断卡每帧读盘。
    pub fn refresh_services(&mut self) {
        self.services = read_supervisor_rows();
    }

    /// 登录项只在进页面 / 改动后重扫，不每帧读盘。
    pub fn refresh_autostart(&mut self) {
        self.autostart = crate::autostart::list();
        self.autostart_notice = None;
    }

    /// 重扫本地壁纸候选。
    pub fn refresh_wallpapers(&mut self) {
        self.wallpaper_candidates = config::wallpaper_candidates();
    }

    /// 进「日期与时间」页时读一次 `timedatectl` 状态（不每帧跑命令）。
    pub fn refresh_time_status(&mut self) {
        self.time_status = read_time_status();
    }

    /// 便签可能在另一个窗口里增删；进入「通用」页时重新数一次，而不是每帧都数。
    pub fn refresh_notes(&mut self) {
        self.notes = notes_count();
    }

    /// 进「打印机」页时读一次队列；`lpstat` 是子进程，不能每帧跑。
    pub fn refresh_printers(&mut self) {
        match read_printers() {
            Ok((printers, default_printer)) => {
                self.printers = printers;
                self.default_printer = default_printer;
                self.printer_notice = None;
            }
            Err(err) => {
                self.printers.clear();
                self.default_printer = None;
                self.printer_notice = Some(err);
            }
        }
    }

    /// 取消当前用户所有打印任务；再刷一次队列让页面反映结果。
    pub fn cancel_print_jobs(&mut self) {
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        {
            match std::process::Command::new("/usr/bin/cancel")
                .arg("-a")
                .output()
            {
                Ok(out) if out.status.success() => {
                    self.printer_notice = Some(
                        t(
                            "已取消队列里的打印任务。",
                            "Cancelled the queued print jobs.",
                        )
                        .to_string(),
                    );
                }
                Ok(out) => {
                    self.printer_notice = Some(format!(
                        "{}：{}",
                        t("取消失败", "Cancel failed"),
                        String::from_utf8_lossy(&out.stderr).trim()
                    ));
                }
                Err(err) => {
                    self.printer_notice = Some(format!(
                        "{}：{err}",
                        t("找不到 cancel 命令", "cancel is missing")
                    ));
                }
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        {
            self.printer_notice =
                Some(t("只在 Linux 会话里可用", "Only available on Linux").to_string());
        }
        self.refresh_printers();
    }

    /// 用 `lpadmin -p … -v … -m …` 添加打印机。
    ///
    /// 驱动留空就用 CUPS 的 `everywhere`（IPP Everywhere / driverless），
    /// 现代网络打印机不需要再手选 PPD；老机器可以在「驱动」里填 PPD 名。
    pub fn add_printer(&mut self) {
        let name = self.printer_name.trim().to_string();
        let uri = self.printer_uri.trim().to_string();
        let model = self.printer_model.trim().to_string();

        if let Some(error) = validate_printer_input(&name, &uri) {
            self.printer_notice = Some(error);
            return;
        }

        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        {
            let model = if model.is_empty() {
                "everywhere"
            } else {
                model.as_str()
            };
            let args = ["-p", name.as_str(), "-E", "-v", uri.as_str(), "-m", model];
            match run_lpadmin(&args) {
                Ok(()) => {
                    self.refresh_printers();
                    if self.printer_notice.is_none() {
                        self.printer_notice = Some(i18n::t_fmt(
                            "已添加打印机 {}。",
                            "Added printer {}.",
                            &[name.clone()],
                        ));
                        self.printer_name.clear();
                        self.printer_uri.clear();
                    }
                }
                Err(error) => {
                    self.printer_notice = Some(format!(
                        "{}：{error}",
                        t("添加打印机失败", "Failed to add printer")
                    ));
                }
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        {
            self.printer_notice =
                Some(t("只在 Linux 会话里可用", "Only available on Linux").to_string());
        }
    }

    /// 删除一台打印机（`lpadmin -x`）。
    pub fn remove_printer(&mut self, name: &str) {
        if name.trim().is_empty() {
            return;
        }
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        {
            match run_lpadmin(&["-x", name]) {
                Ok(()) => {
                    self.refresh_printers();
                    if self.printer_notice.is_none() {
                        self.printer_notice = Some(i18n::t_fmt(
                            "已删除打印机 {}。",
                            "Removed printer {}.",
                            &[name.to_string()],
                        ));
                    }
                }
                Err(error) => {
                    self.printer_notice = Some(format!(
                        "{}：{error}",
                        t("删除打印机失败", "Failed to remove printer")
                    ));
                }
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        {
            self.printer_notice =
                Some(t("只在 Linux 会话里可用", "Only available on Linux").to_string());
        }
    }

    /// 设默认打印机（`lpadmin -d`）。
    pub fn set_default_printer(&mut self, name: &str) {
        if name.trim().is_empty() {
            return;
        }
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        {
            match run_lpadmin(&["-d", name]) {
                Ok(()) => {
                    self.refresh_printers();
                    if self.printer_notice.is_none() {
                        self.printer_notice = Some(i18n::t_fmt(
                            "默认打印机已设为 {}。",
                            "Default printer set to {}.",
                            &[name.to_string()],
                        ));
                    }
                }
                Err(error) => {
                    self.printer_notice = Some(format!(
                        "{}：{error}",
                        t("设置默认打印机失败", "Failed to set default printer")
                    ));
                }
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        {
            self.printer_notice =
                Some(t("只在 Linux 会话里可用", "Only available on Linux").to_string());
        }
    }
}

/// 打印机名只允许 CUPS 接受的字符；URI 必须是带 scheme 的绝对地址。
fn validate_printer_input(name: &str, uri: &str) -> Option<String> {
    if name.is_empty() {
        return Some(t("请填打印机名称", "Enter a printer name").to_string());
    }
    if name.len() > 127
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Some(
            t(
                "打印机名只能用字母、数字、点、下划线或连字符",
                "Printer name may only contain letters, digits, dots, underscores or hyphens",
            )
            .to_string(),
        );
    }
    if uri.is_empty() {
        return Some(t("请填设备 URI", "Enter a device URI").to_string());
    }
    if !uri.contains("://") || uri.chars().any(char::is_whitespace) {
        return Some(
            t(
                "设备 URI 要带 scheme，例如 ipp://192.168.1.20/ipp/print",
                "Device URI needs a scheme, e.g. ipp://192.168.1.20/ipp/print",
            )
            .to_string(),
        );
    }
    None
}

/// 调 `lpadmin`。live 镜像里 aqua 在 `lpadmin` 组，直接走本机 CUPS 授权；
/// 找不到命令时把尝试过的路径写进错误，避免只报一个 ENOENT。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn run_lpadmin(args: &[&str]) -> Result<(), String> {
    let mut last_error = None;
    for path in ["/usr/sbin/lpadmin", "/usr/bin/lpadmin"] {
        if !std::path::Path::new(path).is_file() {
            continue;
        }
        match std::process::Command::new(path).args(args).output() {
            Ok(out) if out.status.success() => return Ok(()),
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                return Err(if stderr.is_empty() {
                    format!("lpadmin 返回 {}", out.status)
                } else {
                    stderr
                });
            }
            Err(error) => last_error = Some(error.to_string()),
        }
    }
    Err(last_error.unwrap_or_else(|| "找不到 lpadmin".to_string()))
}

/// 设置页「日期与时间」里给出的常用 IANA 时区（不追求全量 tzdata）。
const TIMEZONES: &[&str] = &[
    "Asia/Shanghai",
    "Asia/Hong_Kong",
    "Asia/Taipei",
    "Asia/Tokyo",
    "Asia/Seoul",
    "Asia/Singapore",
    "Asia/Bangkok",
    "Asia/Kolkata",
    "Asia/Dubai",
    "Europe/London",
    "Europe/Paris",
    "Europe/Berlin",
    "Europe/Moscow",
    "America/New_York",
    "America/Chicago",
    "America/Denver",
    "America/Los_Angeles",
    "America/Sao_Paulo",
    "Australia/Sydney",
    "Pacific/Auckland",
    "UTC",
];

/// 全量 IANA 时区：读 `/usr/share/zoneinfo/zone.tab`，常用项置顶。
///
/// 读不到（开发机 / 精简镜像）时退回 [`TIMEZONES`]——宁可少几个冷门时区，
/// 也不要给用户一个空列表。
pub(crate) fn all_timezones() -> &'static Vec<String> {
    static ZONES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    ZONES.get_or_init(|| {
        let mut out: Vec<String> = TIMEZONES.iter().map(|zone| (*zone).to_string()).collect();
        if let Ok(text) = std::fs::read_to_string("/usr/share/zoneinfo/zone.tab") {
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                // 列：国家码、坐标、时区名、注释；只取时区名。
                let Some(zone) = line.split('\t').nth(2) else {
                    continue;
                };
                let zone = zone.trim();
                if !zone.is_empty() && !out.iter().any(|known| known == zone) {
                    out.push(zone.to_string());
                }
            }
        }
        out
    })
}

/// 时区候选：空查询给前 80 个（常用项在前），否则按子串过滤。
pub(crate) fn timezone_candidates(query: &str) -> Vec<String> {
    let query = query.trim().to_lowercase();
    let zones = all_timezones();
    let mut out: Vec<String> = zones
        .iter()
        .filter(|zone| query.is_empty() || zone.to_lowercase().contains(&query))
        .take(200)
        .cloned()
        .collect();
    if out.is_empty() && query.is_empty() {
        out.push("UTC".to_string());
    }
    out
}

/// 校验手动时间输入，返回 `timedatectl` 认的 `YYYY-MM-DD HH:MM:SS`。
pub fn parse_manual_time(text: &str) -> Result<String, String> {
    let text = text.trim();
    for format in ["%Y-%m-%d %H:%M:%S", "%Y-%m-%d %H:%M", "%Y/%m/%d %H:%M"] {
        if let Ok(time) = chrono::NaiveDateTime::parse_from_str(text, format) {
            return Ok(time.format("%Y-%m-%d %H:%M:%S").to_string());
        }
    }
    Err(t(
        "时间格式不对，写成 2026-12-09 14:30",
        "Use the format 2026-12-09 14:30",
    )
    .to_string())
}

/// NTP 主机名只允许常见字符：它会被当成参数交给 chronyc，不能带空格/分号。
pub fn valid_ntp_server(server: &str) -> bool {
    let server = server.trim();
    !server.is_empty()
        && server.len() <= 253
        && server
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | ':' | '_'))
}

fn date_time<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let now = chrono::Local::now();
    let time = now.format("%H:%M:%S").to_string();
    let date = if crate::i18n::english() {
        now.format("%A, %B %-d, %Y").to_string()
    } else {
        now.format("%Y年%m月%d日").to_string()
    };

    let clock = column![
        label(time, TextStyle::Title1, aqua.palette.label),
        label(
            format!(
                "{date} · {}",
                if app.settings.clock_24h {
                    t("24 小时制", "24-hour")
                } else {
                    t("12 小时制", "12-hour")
                }
            ),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        ),
    ]
    .spacing(2.0)
    .el();

    let zones = timezone_candidates(&model.tz_query);
    let timezone_rows: Vec<Element<'a, Message>> = zones
        .iter()
        .map(|zone| {
            selectable_row(
                app,
                (*zone).clone(),
                if *zone == app.settings.timezone {
                    t("当前系统时区", "Current system time zone").to_string()
                } else {
                    t(
                        "点击切换；需要管理员授权",
                        "Click to switch; admin approval required",
                    )
                    .to_string()
                },
                *zone == app.settings.timezone,
                Message::Settings(id, Msg::SetTimezone((*zone).clone())),
            )
        })
        .collect();

    let zone_search = text_input(
        t("搜索时区（如 Kathmandu）", "Search time zones"),
        &model.tz_query,
    )
    .on_input(move |value| Message::Settings(id, Msg::TimezoneQuery(value)))
    .size(13)
    .padding(Padding {
        top: 6.0,
        right: 9.0,
        bottom: 6.0,
        left: 9.0,
    })
    .style(move |_theme, _status| text_input::Style {
        background: iced::Background::Color(aqua.palette.fill_secondary),
        border: iced::Border {
            color: aqua.palette.separator,
            width: 1.0,
            radius: 6.0.into(),
        },
        placeholder: aqua.palette.label_secondary,
        value: aqua.palette.label,
        selection: aqua.palette.accent.scale_alpha(0.35),
    });

    let zone_list: Element<'a, Message> = if timezone_rows.is_empty() {
        label(
            t("没有匹配的时区", "No matching time zone"),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        )
        .el()
    } else {
        scrollable(column(timezone_rows).spacing(2.0))
            .height(Length::Fixed(212.0))
            .el()
    };

    let timezone_card = card(
        app,
        t("时区", "Time Zone"),
        Some(i18n::t_fmt(
            "当前：{}。列表来自 /usr/share/zoneinfo/zone.tab（常用项置顶）。",
            "Current: {}. The list comes from /usr/share/zoneinfo/zone.tab, with common zones on top.",
            &[app.settings.timezone.clone()],
        )),
        column![zone_search, aqua_ui::gap(0.0, 6.0), zone_list]
            .spacing(0.0)
            .el(),
    );

    let format = setting_row(
        app,
        t("24 小时制", "24-hour clock"),
        t(
            "菜单栏和这里的时钟都按 24 小时显示",
            "Show the menu bar clock and this page in 24-hour time",
        ),
        toggler(app.settings.clock_24h)
            .on_toggle(move |value| Message::Settings(id, Msg::ToggleClock(value)))
            .el(),
    );

    let status = model.time_status.clone().unwrap_or_else(|| {
        t(
            "这个系统没有提供 timedatectl，时间由硬件时钟维护。",
            "This system doesn't provide timedatectl; time is kept by the hardware clock.",
        )
        .to_string()
    });
    let sync = setting_row(
        app,
        t("网络时间", "Network time"),
        status,
        row![
            toggler(app.settings.ntp_enabled)
                .on_toggle(move |value| Message::Settings(id, Msg::ToggleNtp(value)))
                .el(),
            aqua_ui::gap(8.0, 0.0),
            action_button(
                app,
                t("立即同步", "Sync now"),
                Message::Settings(id, Msg::SyncTime),
            ),
        ]
        .align_y(Alignment::Center)
        .el(),
    );

    let server_draft: &'a str = model
        .ntp_server
        .as_deref()
        .unwrap_or(app.settings.ntp_server.as_str());
    let server_row = setting_row(
        app,
        t("NTP 服务器", "NTP server"),
        t(
            "chrony 系统上会追加这台服务器；systemd-timesyncd 的服务器仍读 /etc/systemd/timesyncd.conf",
            "On chrony systems this adds the server; systemd-timesyncd keeps reading /etc/systemd/timesyncd.conf",
        ),
        row![
            text_input("pool.ntp.org", server_draft)
                .on_input(move |value| Message::Settings(id, Msg::NtpServerChanged(value)))
                .size(13)
                .width(Length::Fixed(180.0))
                .padding(6.0),
            aqua_ui::gap(8.0, 0.0),
            action_button(
                app,
                t("应用", "Apply"),
                Message::Settings(id, Msg::ApplyNtpServer),
            ),
        ]
        .align_y(Alignment::Center)
        .el(),
    );

    let manual_row = setting_row(
        app,
        t("手动设置日期与时间", "Set date and time manually"),
        t(
            "格式 2026-12-09 14:30；会先关掉网络时间，失败时提示原因",
            "Format 2026-12-09 14:30; network time is switched off first, failures are reported",
        ),
        row![
            text_input("2026-12-09 14:30", &model.manual_time)
                .on_input(move |value| Message::Settings(id, Msg::ManualTimeChanged(value)))
                .size(13)
                .width(Length::Fixed(180.0))
                .padding(6.0),
            aqua_ui::gap(8.0, 0.0),
            action_button(
                app,
                t("设置", "Set"),
                Message::Settings(id, Msg::ApplyManualTime),
            ),
        ]
        .align_y(Alignment::Center)
        .el(),
    );

    let mut sync_rows: Vec<Element<'a, Message>> = vec![format, sync, server_row, manual_row];
    if let Some(notice) = &model.time_notice {
        sync_rows.push(label(
            notice.clone(),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        ));
    }

    column![
        card(app, t("当前日期与时间", "Current Date & Time"), None, clock),
        aqua_ui::gap(0.0, 12.0),
        timezone_card,
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("显示方式与校时", "Format & Sync"),
            None,
            column(sync_rows).spacing(10.0).el()
        ),
    ]
    .spacing(0.0)
    .el()
}

fn notes_count() -> usize {
    std::fs::read_dir(config::notes_dir())
        .map(|read| read.filter_map(|entry| entry.ok()).count())
        .unwrap_or(0)
}

fn read_time_status() -> Option<String> {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        if let Ok(output) = std::process::Command::new("timedatectl")
            .args(["show", "-p", "NTP", "-p", "NTPSynchronized", "--value"])
            .output()
        {
            if output.status.success() {
                let text = String::from_utf8_lossy(&output.stdout);
                let mut lines = text.lines();
                let ntp = lines.next().unwrap_or("").trim();
                let synced = lines.next().unwrap_or("").trim();
                return Some(
                    if synced == "yes" {
                        t("网络时间已同步", "Network time is in sync")
                    } else if ntp == "yes" {
                        t(
                            "网络时间已开启，尚未同步",
                            "Network time is on; not synced yet",
                        )
                    } else {
                        t("网络时间未开启", "Network time is off")
                    }
                    .to_string(),
                );
            }
        }

        // Live 镜像没有 systemd 当 PID1，`timedatectl` 会直接失败。
        // 这时看 /init 拉起的 chronyd：tracking 里 Reference ID 非零才算真的锁上源。
        if let Ok(output) = std::process::Command::new("chronyc")
            .arg("tracking")
            .output()
        {
            if output.status.success() {
                let text = String::from_utf8_lossy(&output.stdout);
                if let Some(reference) = text
                    .lines()
                    .find_map(|line| line.strip_prefix("Reference ID"))
                    .and_then(|rest| rest.split_once(':').map(|(_, value)| value.trim()))
                {
                    let synced = !reference.starts_with("00000000");
                    return Some(
                        if synced {
                            t(
                                "网络时间已同步（chrony）",
                                "Network time is in sync (chrony)",
                            )
                        } else {
                            t(
                                "chrony 正在运行，尚未同步",
                                "chrony is running; not synced yet",
                            )
                        }
                        .to_string(),
                    );
                }
            }
        }
        if std::path::Path::new("/run/chrony/chronyd.pid").is_file() {
            return Some(
                t(
                    "chrony 已启动，等待第一次校时",
                    "chrony is running; waiting for the first adjustment",
                )
                .to_string(),
            );
        }
        None
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        None
    }
}

/// 解析代理端点：`host:port`，空串表示这一类不走代理。IPv6 用 `[::1]:8080`。
/// 只做结构校验；域名解析/连通性交给应用实际连接时判断。
pub fn proxy_endpoint(raw: &str) -> Result<Option<(String, u16)>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let (mut host, port) = raw.rsplit_once(':').ok_or_else(|| {
        t(
            "代理要写成 主机:端口，例如 127.0.0.1:7890",
            "Use host:port, e.g. 127.0.0.1:7890",
        )
        .to_string()
    })?;
    host = host.trim();
    if host.starts_with('[') && host.ends_with(']') {
        host = &host[1..host.len() - 1];
    }
    if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c == '/') {
        return Err(t("代理主机不合法", "Invalid proxy host").to_string());
    }
    let port: u16 = port
        .trim()
        .parse()
        .map_err(|_| t("代理端口要在 1–65535 之间", "Proxy port must be 1–65535").to_string())?;
    if port == 0 {
        return Err(t("代理端口要在 1–65535 之间", "Proxy port must be 1–65535").to_string());
    }
    Ok(Some((host.to_string(), port)))
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn gsettings_set(key: &str, value: &str) -> Result<(), String> {
    let out = std::process::Command::new("gsettings")
        .args(["set", "org.gnome.system.proxy", key, value])
        .output()
        .map_err(|err| format!("{}：{err}", t("找不到 gsettings", "gsettings is missing")))?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() {
            t(
                "gsettings 写入代理失败",
                "gsettings failed to write the proxy",
            )
            .to_string()
        } else {
            err
        })
    }
}

/// 把设置页的代理写进 GIO/GTK 共用的 `org.gnome.system.proxy`。
/// 这是桌面会话里 GTK、Firefox（系统代理模式）与多数 libsoup 应用认的入口；
/// 命令行工具仍各自读 `http_proxy`，设置页不越权改用户 shell 环境。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub fn apply_proxy(settings: &config::Settings) -> Result<(), String> {
    if !settings.proxy_enabled {
        return gsettings_set("mode", "none");
    }

    let http = proxy_endpoint(&settings.proxy_http)?;
    let https = match proxy_endpoint(&settings.proxy_https)? {
        Some(endpoint) => Some(endpoint),
        // 留空时跟随 HTTP，避免用户只填一行却让 HTTPS 直连。
        None => http.clone(),
    };
    let socks = proxy_endpoint(&settings.proxy_socks)?;
    if http.is_none() && https.is_none() && socks.is_none() {
        return Err(t(
            "至少填一类代理（HTTP / HTTPS / SOCKS）",
            "Fill at least one proxy type (HTTP / HTTPS / SOCKS)",
        )
        .to_string());
    }

    if let Some((host, port)) = &http {
        gsettings_set("http/host", host)?;
        gsettings_set("http/port", &port.to_string())?;
    } else {
        gsettings_set("http/host", "")?;
        gsettings_set("http/port", "0")?;
    }
    if let Some((host, port)) = &https {
        gsettings_set("https/host", host)?;
        gsettings_set("https/port", &port.to_string())?;
    } else {
        gsettings_set("https/host", "")?;
        gsettings_set("https/port", "0")?;
    }
    if let Some((host, port)) = &socks {
        gsettings_set("socks/host", host)?;
        gsettings_set("socks/port", &port.to_string())?;
    } else {
        gsettings_set("socks/host", "")?;
        gsettings_set("socks/port", "0")?;
    }

    // 三类可以各用各的，不做“HTTP 也走 HTTPS 代理”的隐式合并。
    gsettings_set("use-same-proxy", "false")?;
    let mut hosts: Vec<&str> = settings
        .proxy_ignore
        .split(',')
        .map(str::trim)
        .filter(|host| !host.is_empty())
        .collect();
    if hosts.is_empty() {
        hosts.push("localhost");
    }
    if hosts
        .iter()
        .any(|host| host.contains('\'') || host.contains('\\'))
    {
        return Err(t(
            "直连主机里不能有引号或反斜杠",
            "Ignore-hosts cannot contain quotes or backslashes",
        )
        .to_string());
    }
    let list = hosts
        .iter()
        .map(|host| format!("'{host}'"))
        .collect::<Vec<_>>()
        .join(", ");
    gsettings_set("ignore-hosts", &format!("[{list}]"))?;
    gsettings_set("mode", "manual")?;
    Ok(())
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
pub fn apply_proxy(_settings: &config::Settings) -> Result<(), String> {
    Err(t("只在 Linux 会话里可用", "Only available on Linux").to_string())
}

/// 读 CUPS 的打印机与队列。`lpstat` 是唯一可靠来源；没有它时把错误原样
/// 交给设置页显示，而不是装作「没有打印机」。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn read_printers() -> Result<(Vec<PrinterInfo>, Option<String>), String> {
    let printers = std::process::Command::new("/usr/bin/lpstat")
        .args(["-p", "-d", "-v"])
        .output()
        .map_err(|err| format!("{}：{err}", t("找不到 lpstat", "lpstat is missing")))?;
    if !printers.status.success() {
        let err = String::from_utf8_lossy(&printers.stderr).trim().to_string();
        return Err(if err.is_empty() {
            t("lpstat 读取打印机失败", "lpstat failed to read printers").to_string()
        } else {
            err
        });
    }
    let jobs = std::process::Command::new("/usr/bin/lpstat")
        .arg("-o")
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).to_string())
        .unwrap_or_default();
    Ok(parse_lpstat(
        &String::from_utf8_lossy(&printers.stdout),
        &jobs,
    ))
}

#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
fn read_printers() -> Result<(Vec<PrinterInfo>, Option<String>), String> {
    Err(t("只在 Linux 会话里可用", "Only available on Linux").to_string())
}

/// `lpstat -p -d` 的典型输出：
/// `printer HP is idle.  enabled since …` / `system default destination: HP`
/// 队列行以 `<printer>-<job>` 开头；按名字数一下就能给出每台打印机的任务数。
fn parse_lpstat(printers_text: &str, jobs_text: &str) -> (Vec<PrinterInfo>, Option<String>) {
    let mut default = None;
    let mut printers = Vec::new();
    let mut uris: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
    // `lpstat -v` 的 device 行通常排在 `printer` 行之后，先扫一遍 URI，
    // 免得建 PrinterInfo 时表还是空的。
    for line in printers_text.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("device for ") {
            if let Some((name, uri)) = rest.split_once(": ") {
                uris.insert(name.trim(), uri.trim());
            }
        }
    }
    for line in printers_text.lines().map(str::trim) {
        if line.starts_with("device for ") {
            continue;
        }
        if let Some(name) = line.strip_prefix("system default destination:") {
            let name = name.trim();
            if !name.is_empty() && name != "none" {
                default = Some(name.to_string());
            }
            continue;
        }
        let Some(rest) = line.strip_prefix("printer ") else {
            continue;
        };
        let Some((name, rest)) = rest.split_once(" is ") else {
            continue;
        };
        // `disabled since …` 后面跟着原因；`idle.` / `now printing …` 到句号为止。
        let state = rest
            .split_once('.')
            .map(|(head, _)| head)
            .unwrap_or(rest)
            .trim()
            .to_string();
        let jobs = jobs_text
            .lines()
            .filter(|job| {
                job.trim()
                    .strip_prefix(name)
                    .is_some_and(|tail| tail.starts_with('-'))
            })
            .count();
        printers.push(PrinterInfo {
            name: name.to_string(),
            state,
            jobs,
            uri: uris.get(name).map(|uri| (*uri).to_string()),
        });
    }
    (printers, default)
}

// ─────────────────────────────────────────────────────────────────────────────
// 侧栏
// ─────────────────────────────────────────────────────────────────────────────

pub fn sidebar<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let mut rows: Vec<Element<'a, Message>> = Vec::with_capacity(Pane::ALL.len() + 1);

    rows.push(
        container(label(
            t("设置", "Settings"),
            TextStyle::Subheadline,
            aqua.palette.label_secondary,
        ))
        .height(Length::Fixed(28.0))
        .padding(Padding {
            top: 10.0,
            right: 12.0,
            bottom: 0.0,
            left: 16.0,
        })
        .align_y(Alignment::End)
        .width(Length::Fill)
        .el(),
    );

    // 搜索框：页名 + 常用设置项（5.3.7）。
    // 页名直接过滤侧栏；设置项另出一组结果，点中后跳到页并高亮那一行。
    let search = text_input(t("搜索设置", "Search settings"), &model.search)
        .on_input(move |value| Message::Settings(id, Msg::SettingsSearch(value)))
        .size(13)
        .padding(Padding {
            top: 6.0,
            right: 9.0,
            bottom: 6.0,
            left: 9.0,
        })
        .style(move |_theme, _status| text_input::Style {
            background: iced::Background::Color(aqua.palette.fill_secondary),
            border: iced::Border {
                color: aqua.palette.separator,
                width: 1.0,
                radius: 6.0.into(),
            },
            placeholder: aqua.palette.label_secondary,
            value: aqua.palette.label,
            selection: aqua.palette.accent.scale_alpha(0.35),
        });

    rows.push(
        container(search)
            .width(Length::Fill)
            .padding(Padding {
                top: 6.0,
                right: 12.0,
                bottom: 6.0,
                left: 12.0,
            })
            .el(),
    );

    let query = model.search.trim().to_lowercase();
    let hits = if query.is_empty() {
        Vec::new()
    } else {
        setting_hits(&query)
    };
    let mut matched = 0usize;
    for pane in Pane::ALL {
        if !query.is_empty() && !pane_matches(pane, &query) {
            continue;
        }
        matched += 1;
        let selected = model.pane == pane;
        let inner = row![
            glyph::sym_sized(pane.glyph(), 13.0, 16.0, aqua.palette.accent),
            label(pane.title(), TextStyle::Body, aqua.palette.label),
        ]
        .spacing(7.0)
        .height(Length::Fixed(28.0))
        .padding(Padding {
            top: 0.0,
            right: 10.0,
            bottom: 0.0,
            left: 8.0,
        })
        .align_y(Alignment::Center);

        rows.push(
            mouse_area(
                container(inner)
                    .width(Length::Fill)
                    .padding(Padding {
                        top: 0.0,
                        right: 8.0,
                        bottom: 0.0,
                        left: 8.0,
                    })
                    .style(move |_theme| container::Style {
                        background: selected
                            .then(|| aqua_ui::glass::solid(aqua.palette.fill_secondary)),
                        border: iced::Border {
                            color: iced::Color::TRANSPARENT,
                            width: 0.0,
                            radius: 6.0.into(),
                        },
                        ..container::Style::default()
                    }),
            )
            .on_press(Message::Settings(id, Msg::SelectPane(pane)))
            .el(),
        );
    }

    if !hits.is_empty() {
        rows.push(
            container(label(
                t("设置项", "Settings"),
                TextStyle::Caption,
                aqua.palette.label_secondary,
            ))
            .padding(Padding {
                top: 10.0,
                right: 16.0,
                bottom: 2.0,
                left: 16.0,
            })
            .el(),
        );
        for hit in &hits {
            let title = t(hit.zh, hit.en);
            let inner = row![
                glyph::sym_sized(hit.pane.glyph(), 12.0, 15.0, aqua.palette.accent),
                column![
                    label_scroll_x(title, TextStyle::Footnote, aqua.palette.label),
                    label(
                        hit.pane.title(),
                        TextStyle::Caption,
                        aqua.palette.label_secondary,
                    ),
                ]
                .spacing(1.0),
            ]
            .spacing(7.0)
            .height(Length::Fixed(38.0))
            .padding(Padding {
                top: 0.0,
                right: 10.0,
                bottom: 0.0,
                left: 8.0,
            })
            .align_y(Alignment::Center);
            rows.push(
                mouse_area(
                    container(inner)
                        .width(Length::Fill)
                        .padding(Padding {
                            top: 0.0,
                            right: 8.0,
                            bottom: 0.0,
                            left: 8.0,
                        })
                        .style(move |_theme| container::Style {
                            border: iced::Border {
                                color: iced::Color::TRANSPARENT,
                                width: 0.0,
                                radius: 6.0.into(),
                            },
                            ..container::Style::default()
                        }),
                )
                .on_press(Message::Settings(
                    id,
                    Msg::SelectPaneHit(hit.pane, title.to_string()),
                ))
                .el(),
            );
        }
    }

    if matched == 0 && hits.is_empty() {
        rows.push(
            container(label(
                t("没有匹配的设置", "No matching settings"),
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            ))
            .padding(Padding {
                top: 10.0,
                right: 16.0,
                bottom: 0.0,
                left: 16.0,
            })
            .el(),
        );
    }

    scrollable(column(rows).spacing(0.0).width(Length::Fill))
        .height(Length::Fill)
        .width(Length::Fill)
        .el()
}

/// 页名的中英文都参与匹配，也认 `pane.parse` 的短名（如 dock / wifi）。
fn pane_matches(pane: Pane, query: &str) -> bool {
    if pane.title().to_lowercase().contains(query) {
        return true;
    }
    pane.key().contains(query)
}

/// 常用设置项的搜索索引（5.3.7）：搜“透明度”“DNS”“双面打印”能直接落到行。
///
/// 只收录有稳定标题的行；搜索命中后跳到对应页，并用 2px 强调色描边标出该行。
struct SettingHit {
    pane: Pane,
    zh: &'static str,
    en: &'static str,
    keywords: &'static [&'static str],
}

const SETTING_HITS: &[SettingHit] = &[
    SettingHit {
        pane: Pane::Accessibility,
        zh: "降低透明度",
        en: "Reduce transparency",
        keywords: &["透明度", "毛玻璃", "transparency", "glass"],
    },
    SettingHit {
        pane: Pane::Accessibility,
        zh: "高对比度",
        en: "Increase contrast",
        keywords: &["对比度", "contrast", "低视力"],
    },
    SettingHit {
        pane: Pane::Accessibility,
        zh: "减少动态效果",
        en: "Reduce motion",
        keywords: &["动画", "动态效果", "motion", "animation"],
    },
    SettingHit {
        pane: Pane::Desktop,
        zh: "放大图标",
        en: "Magnification",
        keywords: &["放大", "mag", "zoom"],
    },
    SettingHit {
        pane: Pane::Desktop,
        zh: "自动隐藏程序坞",
        en: "Automatically hide the Dock",
        keywords: &["隐藏 dock", "autohide", "程序坞"],
    },
    SettingHit {
        pane: Pane::Desktop,
        zh: "位置",
        en: "Position",
        keywords: &["dock 位置", "左边", "右边", "底部", "position"],
    },
    SettingHit {
        pane: Pane::Desktop,
        zh: "大小",
        en: "Size",
        keywords: &["dock 大小", "图标大小", "size"],
    },
    SettingHit {
        pane: Pane::DateTime,
        zh: "24 小时制",
        en: "24-hour clock",
        keywords: &["时间格式", "24h", "时钟"],
    },
    SettingHit {
        pane: Pane::DateTime,
        zh: "NTP 服务器",
        en: "NTP server",
        keywords: &["时间服务器", "授时", "ntp", "chrony"],
    },
    SettingHit {
        pane: Pane::Network,
        zh: "Wi-Fi",
        en: "Wi-Fi",
        keywords: &["无线", "wifi", "网络"],
    },
    SettingHit {
        pane: Pane::Notifications,
        zh: "免打扰",
        en: "Do Not Disturb",
        keywords: &["专注", "dnd", "打扰"],
    },
    SettingHit {
        pane: Pane::Notifications,
        zh: "显示预览",
        en: "Show Previews",
        keywords: &["预览", "preview", "横幅"],
    },
    SettingHit {
        pane: Pane::Battery,
        zh: "低电量提示",
        en: "Low Battery Warning",
        keywords: &["电量", "battery", "低电量"],
    },
    SettingHit {
        pane: Pane::Trackpad,
        zh: "自然滚动",
        en: "Natural scrolling",
        keywords: &["滚动方向", "natural scroll"],
    },
    SettingHit {
        pane: Pane::Trackpad,
        zh: "轻拍来点按",
        en: "Tap to click",
        keywords: &["轻拍", "点按", "tap"],
    },
    SettingHit {
        pane: Pane::Trackpad,
        zh: "指针速度",
        en: "Tracking speed",
        keywords: &["速度", "加速", "speed"],
    },
    SettingHit {
        pane: Pane::SoftwareUpdate,
        zh: "自动检查更新",
        en: "Check for Updates Automatically",
        keywords: &["更新", "update", "升级"],
    },
    SettingHit {
        pane: Pane::General,
        zh: "防止休眠",
        en: "Prevent Sleep",
        keywords: &["caffeine", "休眠", "sleep"],
    },
];

fn setting_hits(query: &str) -> Vec<&'static SettingHit> {
    SETTING_HITS
        .iter()
        .filter(|hit| {
            let zh = hit.zh.to_lowercase();
            let en = hit.en.to_lowercase();
            zh.contains(query)
                || en.contains(query)
                || hit
                    .keywords
                    .iter()
                    .any(|keyword| keyword.to_lowercase().contains(query))
        })
        .take(6)
        .collect()
}

// ─────────────────────────────────────────────────────────────────────────────
// 正文
// ─────────────────────────────────────────────────────────────────────────────

pub fn view<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let body: Element<'a, Message> = match model.pane {
        Pane::Appearance => appearance(app, id),
        Pane::Wallpaper => wallpaper(app, model, id),
        Pane::Desktop => desktop(app, id),
        Pane::Displays => displays(app, id),
        Pane::Sound => sound(app, model, id),
        Pane::Network => network(app, model, id),
        Pane::Printers => printers(app, model, id),
        Pane::Notifications => notifications(app, id),
        Pane::Keyboard => keyboard(app, id),
        Pane::Trackpad => trackpad(app, id),
        Pane::Mouse => mouse(app, id),
        Pane::Accessibility => accessibility(app, id),
        Pane::Privacy => privacy(app, model, id),
        Pane::Battery => battery(app, model, id),
        Pane::General => general(app, model, id),
        Pane::SoftwareUpdate => software_update(app, id),
        Pane::DateTime => date_time(app, model, id),
        Pane::About => about(app, model, id),
    };

    column![
        container(label(
            model.pane.title(),
            TextStyle::Title2,
            aqua.palette.label
        ))
        .padding(Padding {
            top: 14.0,
            right: 24.0,
            bottom: 10.0,
            left: 24.0,
        })
        .width(Length::Fill)
        .el(),
        scrollable(container(body).padding(Padding {
            top: 0.0,
            right: 24.0,
            bottom: 24.0,
            left: 24.0,
        }))
        .height(Length::Fill),
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .el()
}

fn card<'a>(
    app: &App,
    title: &'a str,
    description: Option<String>,
    content: Element<'a, Message>,
) -> Element<'a, Message> {
    let aqua = app.aqua;

    let mut children: Vec<Element<'a, Message>> = Vec::with_capacity(4);
    children.push(label(title, TextStyle::Headline, aqua.palette.label));
    if let Some(description) = description {
        children.push(
            container(label_scroll_x(
                description,
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            ))
            .padding(Padding {
                top: 2.0,
                right: 0.0,
                bottom: 0.0,
                left: 0.0,
            })
            .el(),
        );
    }
    children.push(
        container(content)
            .padding(Padding {
                top: 10.0,
                right: 0.0,
                bottom: 0.0,
                left: 0.0,
            })
            .el(),
    );

    container(column(children).spacing(2.0))
        .padding(14.0)
        .width(Length::Fill)
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.card_bg)),
            border: iced::Border {
                color: aqua.palette.separator,
                width: 1.0,
                radius: 10.0.into(),
            },
            ..container::Style::default()
        })
        .el()
}

fn appearance<'a>(app: &App, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let dark = app.aqua.mode.is_dark();

    let preview = row![
        choice_card(
            app,
            t("浅色", "Light"),
            app.settings.appearance == Appearance::Light,
            Message::Settings(id, Msg::SetAppearance(Appearance::Light)),
            preview_thumb(false),
        ),
        choice_card(
            app,
            t("深色", "Dark"),
            app.settings.appearance == Appearance::Dark,
            Message::Settings(id, Msg::SetAppearance(Appearance::Dark)),
            preview_thumb(true),
        ),
    ]
    .spacing(12.0);

    let accents = column(
        Accent::ALL
            .chunks(7)
            .map(|chunk| {
                row(chunk.iter().map(|accent| accent_swatch(app, id, *accent)))
                    .spacing(10.0)
                    .el()
            })
            .collect::<Vec<_>>(),
    )
    .spacing(10.0);

    let content = column![
        card(
            app,
            t("外观", "Appearance"),
            Some(t(
                "选择浅色或深色；强调色会用在选中行、侧栏图标和控件上。",
                "Pick light or dark. The accent colour is used for selection, sidebar icons and controls.",
            )
            .to_string()),
            preview.el(),
        ),
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("强调色", "Accent colour"),
            Some(i18n::t_fmt(
                "当前：{}（{}）",
                "Current: {} ({})",
                &[
                    app.settings.accent.label().to_string(),
                    if dark {
                        t("深色", "dark").to_string()
                    } else {
                        t("浅色", "light").to_string()
                    },
                ],
            )),
            accents.el(),
        ),
    ];

    content.spacing(0.0).el()
}

fn preview_thumb(dark: bool) -> Element<'static, Message> {
    image(crate::assets::wallpaper_handle_for(dark))
        .width(Length::Fixed(190.0))
        .height(Length::Fixed(96.0))
        .content_fit(ContentFit::Cover)
        .el()
}

fn choice_card<'a>(
    app: &App,
    title: &'a str,
    selected: bool,
    message: Message,
    preview: Element<'a, Message>,
) -> Element<'a, Message> {
    let aqua = app.aqua;

    let inner = column![
        container(preview).padding(3.0).el(),
        container(
            row![
                label(title, TextStyle::Body, aqua.palette.label),
                aqua_ui::gap(Length::Fill, Length::Shrink),
                if selected {
                    label("✓", TextStyle::Body, aqua.palette.accent)
                } else {
                    aqua_ui::gap(14.0, 14.0)
                }
            ]
            .align_y(Alignment::Center),
        )
        .padding(Padding {
            top: 6.0,
            right: 2.0,
            bottom: 0.0,
            left: 2.0,
        })
        .el(),
    ]
    .spacing(0.0);

    mouse_area(
        container(inner)
            .padding(6.0)
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
                border: iced::Border {
                    color: if selected {
                        aqua.palette.accent
                    } else {
                        iced::Color::TRANSPARENT
                    },
                    width: 2.0,
                    radius: 10.0.into(),
                },
                ..container::Style::default()
            }),
    )
    .on_press(message)
    .el()
}

fn accent_swatch<'a>(app: &App, id: u64, accent: Accent) -> Element<'a, Message> {
    let aqua = app.aqua;
    let selected = app.settings.accent == accent;
    let color = accent.color(aqua.mode.is_dark());

    let dot = container(iced::widget::Space::new())
        .width(Length::Fixed(20.0))
        .height(Length::Fixed(20.0))
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(color)),
            border: iced::Border {
                color: iced::Color::from_rgba(0.0, 0.0, 0.0, 0.08),
                width: 1.0,
                radius: 10.0.into(),
            },
            ..container::Style::default()
        });

    let ring = container(dot)
        .padding(3.0)
        .style(move |_theme| container::Style {
            border: iced::Border {
                color: if selected {
                    aqua.palette.label
                } else {
                    iced::Color::TRANSPARENT
                },
                width: 2.0,
                radius: aqua_theme::radius::pill(26.0).into(),
            },
            ..container::Style::default()
        });

    mouse_area(ring)
        .on_press(Message::Settings(id, Msg::SetAccent(accent)))
        .interaction(iced::mouse::Interaction::Pointer)
        .el()
}

fn wallpaper<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let mut choices: Vec<Element<'a, Message>> = Vec::with_capacity(3);

    for choice in [
        WallpaperChoice::Auto,
        WallpaperChoice::Light,
        WallpaperChoice::Dark,
    ] {
        let preview_dark = match choice {
            WallpaperChoice::Auto => app.settings.appearance.is_dark(),
            WallpaperChoice::Light => false,
            WallpaperChoice::Dark => true,
        };

        choices.push(choice_card(
            app,
            choice.label(),
            app.settings.custom_wallpaper.is_none() && app.settings.wallpaper == choice,
            Message::Settings(id, Msg::SetWallpaper(choice)),
            preview_thumb(preview_dark),
        ));
    }

    let current = app.settings.custom_wallpaper.as_deref();
    let mut files: Vec<Element<'a, Message>> = Vec::new();
    for path in &model.wallpaper_candidates {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string());
        let preview = image(crate::assets::thumb_handle(&path.to_string_lossy(), 380, 192))
            .width(Length::Fixed(190.0))
            .height(Length::Fixed(96.0))
            .content_fit(ContentFit::Cover)
            .el();
        files.push(file_card(
            app,
            name,
            current == Some(path.as_path()),
            Message::Settings(id, Msg::SetCustomWallpaper(Some(path.clone()))),
            preview,
        ));
    }

    let files_body: Element<'a, Message> = if files.is_empty() {
        label(
            t(
                "~/Pictures 里还没有 PNG/JPG/WebP；放几张进去后点「重新扫描」。",
                "No PNG/JPG/WebP in ~/Pictures yet; add some and press Rescan.",
            ),
            TextStyle::Caption,
            app.aqua.palette.label_secondary,
        )
        .el()
    } else {
        row(files).spacing(12.0).wrap().el()
    };

    let file_actions = row![
        action_button(
            app,
            t("重新扫描", "Rescan"),
            Message::Settings(id, Msg::RefreshWallpapers)
        ),
        aqua_ui::gap(8.0, 0.0),
        action_button(
            app,
            t("使用内置壁纸", "Use Built-in"),
            Message::Settings(id, Msg::SetCustomWallpaper(None))
        ),
    ]
    .align_y(Alignment::Center);

    column![
        card(
            app,
            t("壁纸", "Wallpaper"),
            Some(
                t(
                    "「跟随外观」会随浅色/深色自动换一张；也可以固定用某一张。",
                    "\"Match appearance\" swaps with light/dark; you can also pin one.",
                )
                .to_string(),
            ),
            row(choices).spacing(12.0).wrap().el(),
        ),
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("本地图片", "Local Images"),
            Some(
                t(
                    "从 ~/Pictures（含 Wallpapers 子目录）里选；路径写进设置的 wallpaper_file。",
                    "Pick from ~/Pictures (including Wallpapers); the path goes to wallpaper_file.",
                )
                .to_string(),
            ),
            column![files_body, aqua_ui::gap(0.0, 10.0), file_actions.el()]
                .spacing(0.0)
                .el(),
        ),
    ]
    .spacing(0.0)
    .el()
}

fn file_card<'a>(
    app: &App,
    title: String,
    selected: bool,
    message: Message,
    preview: Element<'a, Message>,
) -> Element<'a, Message> {
    let aqua = app.aqua;

    let inner = column![
        container(preview).padding(3.0).el(),
        container(
            row![
                label(title, TextStyle::Body, aqua.palette.label),
                aqua_ui::gap(Length::Fill, Length::Shrink),
                if selected {
                    label("✓", TextStyle::Body, aqua.palette.accent)
                } else {
                    aqua_ui::gap(14.0, 14.0)
                }
            ]
            .align_y(Alignment::Center),
        )
        .padding(Padding {
            top: 6.0,
            right: 2.0,
            bottom: 0.0,
            left: 2.0,
        })
        .el(),
    ]
    .spacing(0.0);

    mouse_area(
        container(inner)
            .width(Length::Fixed(204.0))
            .padding(6.0)
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
                border: iced::Border {
                    color: if selected {
                        aqua.palette.accent
                    } else {
                        iced::Color::TRANSPARENT
                    },
                    width: 2.0,
                    radius: 10.0.into(),
                },
                ..container::Style::default()
            }),
    )
    .on_press(message)
    .el()
}

fn desktop<'a>(app: &'a App, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let magnify = setting_row(
        app,
        t("放大图标", "Magnification"),
        t(
            "指针经过 Dock 时图标放大",
            "Icons grow as the pointer passes over the Dock",
        ),
        toggler(app.settings.magnify)
            .on_toggle(move |value| Message::Settings(id, Msg::ToggleMagnify(value)))
            .el(),
    );

    let autohide = setting_row(
        app,
        t("自动隐藏程序坞", "Automatically hide the Dock"),
        t(
            "指针离开后收起，碰屏幕底边再出现",
            "Hide after the pointer leaves; reveal at the bottom edge",
        ),
        toggler(app.settings.dock_autohide)
            .on_toggle(move |value| Message::Settings(id, Msg::ToggleDockAutohide(value)))
            .el(),
    );

    let reduce = setting_row(
        app,
        t("减少动态效果", "Reduce Motion"),
        t(
            "关闭 Dock 弹跳与放大等大幅动画",
            "Turn off large animations such as Dock bounce and magnification",
        ),
        toggler(app.settings.reduce_motion)
            .on_toggle(move |value| Message::Settings(id, Msg::ToggleReduceMotion(value)))
            .el(),
    );

    let clock = setting_row(
        app,
        t("24 小时制", "24-hour clock"),
        t(
            "菜单栏时钟显示 24 小时",
            "Show the menu bar clock in 24-hour time",
        ),
        toggler(app.settings.clock_24h)
            .on_toggle(move |value| Message::Settings(id, Msg::ToggleClock(value)))
            .el(),
    );

    let weather = setting_row(
        app,
        t("显示天气", "Show Weather"),
        t(
            "菜单栏时钟旁显示当前温度和天气图标",
            "Show the current temperature and weather icon next to the menu bar clock",
        ),
        toggler(app.settings.show_weather)
            .on_toggle(move |value| Message::Settings(id, Msg::ToggleWeather(value)))
            .el(),
    );

    let hidden = setting_row(
        app,
        t("显示隐藏文件", "Show hidden files"),
        t("Finder 里显示以点开头的文件", "Show dotfiles in Finder"),
        toggler(app.settings.show_hidden)
            .on_toggle(move |value| Message::Settings(id, Msg::ToggleHidden(value)))
            .el(),
    );

    let position = setting_row(
        app,
        t("位置", "Position"),
        t(
            "底部是横条，左侧 / 右侧是竖条",
            "Bottom is horizontal; Left and Right are vertical",
        ),
        row([
            position_button(
                app,
                DockPosition::Bottom,
                app.settings.dock_position == DockPosition::Bottom,
                id,
            ),
            position_button(
                app,
                DockPosition::Left,
                app.settings.dock_position == DockPosition::Left,
                id,
            ),
            position_button(
                app,
                DockPosition::Right,
                app.settings.dock_position == DockPosition::Right,
                id,
            ),
        ])
        .spacing(6.0)
        .el(),
    );

    let size = setting_row(
        app,
        t("大小", "Size"),
        t(
            "拖动改变 Dock 图标与整体尺寸",
            "Drag to resize Dock icons and the bar itself",
        ),
        slider(0.75..=1.2, app.settings.dock_scale, move |value| {
            Message::Settings(id, Msg::SetDockScale(value))
        })
        .width(Length::Fixed(150.0))
        .step(0.05)
        .el(),
    );

    column![
        card(
            app,
            t("程序坞", "Dock"),
            None,
            column![size, position, autohide, magnify, reduce].spacing(10.0).el()
        ),
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("窗口", "Windows"),
            Some(
                t(
                    "新窗口出现时按这里摆位。内置窗口始终是浮层工具窗口，不能和真实窗口任意交错叠放。",
                    "New windows are placed this way. Built-in windows stay as floating utility panels and don’t interleave freely with real windows.",
                )
                .to_string()
            ),
            placement_rows(app, id),
        ),
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("程序坞项目", "Dock Items"),
            Some(
                t(
                    "增删与排序立即生效；文件夹和废纸篓永远在末尾",
                    "Changes apply immediately; Downloads and Trash always stay at the end"
                )
                .to_string()
            ),
            dock_items_card(app, id)
        ),
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("菜单栏与 Finder", "Menu bar & Finder"),
            None,
            column![clock, weather, hidden].spacing(8.0).el()
        ),
    ]
    .spacing(0.0)
    .el()
}

/// 「窗口摆放」两行：浮动（macOS 手感）/ 平铺（niri 默认）。
fn placement_rows<'a>(app: &'a App, id: u64) -> Element<'a, Message> {
    let current = app.settings.window_placement.as_str();
    column![
        selectable_row(
            app,
            t("自由浮动", "Free floating").to_string(),
            t(
                "新窗口浮在当前位置，可自由拖动/缩放（默认）",
                "New windows open floating and can be dragged/resized freely (default)",
            )
            .to_string(),
            current != "tiling",
            Message::Settings(id, Msg::SetWindowPlacement("floating".to_string())),
        ),
        selectable_row(
            app,
            t("平铺", "Tiling").to_string(),
            t(
                "niri 平铺布局：新窗口插进现有列/行",
                "niri tiling: new windows join the existing columns/rows",
            )
            .to_string(),
            current == "tiling",
            Message::Settings(id, Msg::SetWindowPlacement("tiling".to_string())),
        ),
    ]
    .spacing(2.0)
    .el()
}

/// 「程序坞项目」卡片：已固定项可上移/下移/移除，其余应用可添加。
fn dock_items_card<'a>(app: &'a App, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let keys = &app.settings.dock_apps;

    let mut pinned: Vec<Element<'a, Message>> = Vec::with_capacity(keys.len());
    for (index, key) in keys.iter().enumerate() {
        let name = crate::dock::name_of(key).unwrap_or(key.as_str());
        let mut line =
            row![container(label(name, TextStyle::Body, aqua.palette.label)).width(Length::Fill)]
                .align_y(Alignment::Center)
                .spacing(6.0);

        if index > 0 {
            line = line.push(action_button(
                app,
                "↑",
                Message::Settings(id, Msg::DockMove(key.clone(), -1)),
            ));
        }
        if index + 1 < keys.len() {
            line = line.push(action_button(
                app,
                "↓",
                Message::Settings(id, Msg::DockMove(key.clone(), 1)),
            ));
        }
        line = line.push(action_button(
            app,
            t("移除", "Remove"),
            Message::Settings(id, Msg::DockPin(key.clone(), false)),
        ));
        pinned.push(line.el());
    }

    let mut more: Vec<Element<'a, Message>> = Vec::new();
    // 候选 = 内置可固定应用 + 这台机器上装的所有 `.desktop` 应用。
    let mut candidates: Vec<&'static str> = crate::dock::PINNABLE_APPS.to_vec();
    candidates.extend(crate::dock::desktop_keys());
    for key in candidates {
        if keys.iter().any(|pinned| pinned == key) {
            continue;
        }
        let name = crate::dock::name_of(key).unwrap_or(key);
        more.push(
            row![
                container(label(name, TextStyle::Body, aqua.palette.label)).width(Length::Fill),
                action_button(
                    app,
                    t("添加", "Add"),
                    Message::Settings(id, Msg::DockPin(key.to_string(), true))
                ),
            ]
            .align_y(Alignment::Center)
            .spacing(6.0)
            .el(),
        );
    }

    // 用零高占位把元素类型定成 `Element`，否则空 `column![]` 的泛型推不出来。
    let mut content = column![aqua_ui::gap(0.0, 0.0)].spacing(8.0);
    if pinned.is_empty() {
        content = content.push(label(
            t(
                "Dock 上只剩文件夹和废纸篓。",
                "Only Downloads and Trash remain in the Dock.",
            ),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        ));
    } else {
        content = content.push(label(
            t("已固定", "Pinned"),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        ));
        for line in pinned {
            content = content.push(line);
        }
    }

    if !more.is_empty() {
        content = content.push(aqua_ui::gap(0.0, 4.0));
        content = content.push(label(
            t("更多应用", "More Apps"),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        ));
        for line in more {
            content = content.push(line);
        }
    }

    content
        .push(
            row![action_button(
                app,
                t("恢复默认", "Restore Defaults"),
                Message::Settings(id, Msg::DockReset)
            )]
            .align_y(Alignment::Center)
            .el(),
        )
        .el()
}

fn setting_row<'a>(
    app: &App,
    title: impl text::IntoFragment<'a> + std::fmt::Display,
    description: impl text::IntoFragment<'a> + std::fmt::Display,
    control: Element<'a, Message>,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let title_text = title.to_string();
    let description_text = description.to_string();
    let highlighted = app
        .settings_highlight
        .as_deref()
        .is_some_and(|hit| title_text == hit);

    let content = row![
        column![
            label(title_text, TextStyle::Body, aqua.palette.label),
            label_scroll_x(
                description_text,
                TextStyle::Caption,
                aqua.palette.label_secondary
            ),
        ]
        .spacing(2.0)
        .width(Length::Fill),
        control,
    ]
    .align_y(Alignment::Center)
    .width(Length::Fill);

    if highlighted {
        container(content)
            .style(move |_theme| container::Style {
                border: iced::Border {
                    color: aqua.palette.focus_ring,
                    width: metrics::FOCUS_RING,
                    radius: 8.0.into(),
                },
                ..container::Style::default()
            })
            .el()
    } else {
        content.el()
    }
}

/// 列表里可选的一行：左侧标题/说明，右侧选中态打勾。
fn selectable_row<'a>(
    app: &App,
    title: String,
    detail: String,
    selected: bool,
    message: Message,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let mark = if selected {
        label("✓", TextStyle::Body, aqua.palette.accent).el()
    } else {
        aqua_ui::gap(0.0, 0.0).el()
    };

    mouse_area(
        container(
            row![
                column![
                    label(title, TextStyle::Body, aqua.palette.label),
                    label(detail, TextStyle::Caption, aqua.palette.label_secondary),
                ]
                .spacing(2.0)
                .width(Length::Fill),
                mark,
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .padding(Padding {
            top: 7.0,
            right: 8.0,
            bottom: 7.0,
            left: 8.0,
        })
        .width(Length::Fill)
        .style(move |_theme| container::Style {
            background: selected.then(|| aqua_ui::glass::solid(aqua.palette.fill_secondary)),
            border: iced::Border {
                color: iced::Color::TRANSPARENT,
                width: 0.0,
                radius: 6.0.into(),
            },
            ..container::Style::default()
        }),
    )
    .on_press(message)
    .interaction(iced::mouse::Interaction::Pointer)
    .el()
}

/// 设置页里的文字按钮。
fn action_button<'a>(
    app: &App,
    text: impl text::IntoFragment<'a>,
    message: Message,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    mouse_area(
        container(label(text, TextStyle::Body, aqua.palette.label))
            .padding(Padding {
                top: 6.0,
                right: 14.0,
                bottom: 6.0,
                left: 14.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
                border: iced::Border {
                    color: iced::Color::TRANSPARENT,
                    width: 0.0,
                    radius: 6.0.into(),
                },
                ..container::Style::default()
            }),
    )
    .on_press(message)
    .interaction(iced::mouse::Interaction::Pointer)
    .el()
}

/// 单选用的胶囊按钮（隐藏网络的安全类型、EAP 方法、网络页的表单切换）。
///
/// 和 `position_button` 的区别：那个只给 Dock 位置用，这个带 `selected`
/// 高亮，且不绑定具体枚举 —— 表单切换也用它。
fn chip<'a>(
    app: &App,
    text: impl text::IntoFragment<'a>,
    selected: bool,
    message: Message,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let (bg, fg) = if selected {
        (aqua.palette.accent, aqua.palette.label_on_accent)
    } else {
        (aqua.palette.fill_secondary, aqua.palette.label)
    };
    mouse_area(
        container(label(text, TextStyle::Body, fg))
            .padding(Padding {
                top: 5.0,
                right: 12.0,
                bottom: 5.0,
                left: 12.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(bg)),
                border: iced::Border {
                    color: iced::Color::TRANSPARENT,
                    width: 0.0,
                    radius: 6.0.into(),
                },
                ..container::Style::default()
            }),
    )
    .on_press(message)
    .interaction(iced::mouse::Interaction::Pointer)
    .el()
}

fn position_button<'a>(
    app: &App,
    position: DockPosition,
    selected: bool,
    id: u64,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let (bg, fg) = if selected {
        (aqua.palette.accent, aqua.palette.label_on_accent)
    } else {
        (aqua.palette.fill_secondary, aqua.palette.label)
    };

    mouse_area(
        container(label(position.label(), TextStyle::Body, fg))
            .padding(Padding {
                top: 6.0,
                right: 14.0,
                bottom: 6.0,
                left: 14.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(bg)),
                border: iced::Border {
                    color: iced::Color::TRANSPARENT,
                    width: 0.0,
                    radius: 6.0.into(),
                },
                ..container::Style::default()
            }),
    )
    .on_press(Message::Settings(id, Msg::SetDockPosition(position)))
    .interaction(iced::mouse::Interaction::Pointer)
    .el()
}

/// 显示器：读 niri 快照，列出每块输出的逻辑尺寸/缩放/位置，并可改缩放。
fn displays(app: &App, id: u64) -> Element<'_, Message> {
    let aqua = app.aqua;
    let outputs = &app.niri.outputs;

    let content: Element<'_, Message> = if outputs.is_empty() {
        label(
            t(
                "没有检测到输出（Windows 预览或 niri 未连接）",
                "No outputs (Windows preview or niri not connected)",
            ),
            TextStyle::Callout,
            aqua.palette.label_secondary,
        )
        .el()
    } else {
        let rows: Vec<Element<'_, Message>> = outputs
            .iter()
            .map(|output| {
                let mut scales = row![label(
                    t("缩放", "Scale"),
                    TextStyle::Caption,
                    aqua.palette.label_secondary,
                )]
                .spacing(6.0)
                .align_y(Alignment::Center);
                for scale in [1.0_f64, 1.25, 1.5, 2.0] {
                    scales = scales.push(action_button(
                        app,
                        match scale {
                            1.0 => "1×",
                            1.25 => "1.25×",
                            1.5 => "1.5×",
                            _ => "2×",
                        },
                        Message::Settings(id, Msg::SetOutputScale(output.name.clone(), scale)),
                    ));
                }

                let mut modes = row![label(
                    t("分辨率", "Resolution"),
                    TextStyle::Caption,
                    aqua.palette.label_secondary,
                )]
                .spacing(6.0)
                .align_y(Alignment::Center);
                let mut shown = 0usize;
                for mode in output.modes.iter() {
                    if shown >= 6 {
                        break;
                    }
                    // niri 会报同一分辨率的多个刷新率；最多列 6 个，避免一行放不下。
                    shown += 1;
                    modes = modes.push(action_button(
                        app,
                        format!("{}×{} @ {:.2}", mode.width, mode.height, mode.refresh_hz()),
                        Message::Settings(
                            id,
                            Msg::SetOutputMode(
                                output.name.clone(),
                                mode.width,
                                mode.height,
                                mode.refresh_mhz,
                            ),
                        ),
                    ));
                }
                if output.modes.is_empty() {
                    modes = modes.push(label(
                        t("没有模式列表", "No mode list"),
                        TextStyle::Caption,
                        aqua.palette.label_tertiary,
                    ));
                }

                let mut rotations = row![label(
                    t("旋转", "Rotation"),
                    TextStyle::Caption,
                    aqua.palette.label_secondary,
                )]
                .spacing(6.0)
                .align_y(Alignment::Center);
                for (label, value) in [
                    ("0°", "Normal"),
                    ("90°", "90"),
                    ("180°", "180"),
                    ("270°", "270"),
                ] {
                    rotations = rotations.push(action_button(
                        app,
                        label,
                        Message::Settings(
                            id,
                            Msg::SetOutputTransform(output.name.clone(), value.to_string()),
                        ),
                    ));
                }

                let arrangement: Element<'_, Message> = outputs
                    .iter()
                    .find(|other| other.name != output.name)
                    .map(|other| {
                        let mut row = row![label(
                            t("排列", "Arrange"),
                            TextStyle::Caption,
                            aqua.palette.label_secondary,
                        )]
                        .spacing(6.0)
                        .align_y(Alignment::Center);
                        let w = output.width as i32;
                        let h = output.height as i32;
                        for (text, x, y) in [
                            ("←", other.x - w, other.y),
                            ("→", other.x + other.width as i32, other.y),
                            ("↑", other.x, other.y - h),
                            ("↓", other.x, other.y + other.height as i32),
                        ] {
                            row = row.push(action_button(
                                app,
                                text,
                                Message::Settings(
                                    id,
                                    Msg::SetOutputPosition(output.name.clone(), x, y),
                                ),
                            ));
                        }
                        row.el()
                    })
                    .unwrap_or_else(|| aqua_ui::gap(0.0, 0.0).el());

                column![
                    row![
                        column![
                            label(output.name.as_str(), TextStyle::Body, aqua.palette.label),
                            label(
                                i18n::t_fmt(
                                    "{}×{} · 缩放 {:.2} · 旋转 {}",
                                    "{}×{} · scale {:.2} · rotation {}",
                                    &[
                                        output.width.to_string(),
                                        output.height.to_string(),
                                        format!("{:.2}", output.scale),
                                        output.transform.clone(),
                                    ],
                                ),
                                TextStyle::Caption,
                                aqua.palette.label_secondary,
                            ),
                        ]
                        .spacing(2.0)
                        .width(Length::Fill),
                        label(
                            format!("{}, {}", output.x, output.y),
                            TextStyle::Footnote,
                            aqua.palette.label_tertiary,
                        ),
                    ]
                    .align_y(Alignment::Center)
                    .width(Length::Fill),
                    aqua_ui::gap(0.0, 6.0),
                    scales,
                    aqua_ui::gap(0.0, 3.0),
                    modes,
                    aqua_ui::gap(0.0, 3.0),
                    rotations,
                    arrangement,
                ]
                .spacing(0.0)
                .width(Length::Fill)
                .el()
            })
            .collect();
        column(rows).spacing(14.0).el()
    };

    card(
        app,
        t("显示器", "Displays"),
        Some(
            t(
                "缩放、分辨率、旋转与排列都走 niri 的 Output 请求；点一下立即应用，不会写回配置文件。",
                "Scale, resolution, rotation, and arrangement use niri Output requests; changes apply immediately and are not saved to config.",
            )
            .to_string(),
        ),
        content,
    )
}

/// 声音：输出音量/静音、输出设备、输入音量/静音与输入设备。
/// 全部走和菜单栏/控制中心同一条桥命令；设备列表来自服务层 `pactl`。
fn sound<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let volume = app.bridge.audio.volume;
    let muted = app.bridge.audio.muted;
    let devices = &app.bridge.audio_devices;

    let output_slider = slider(0.0..=1.0, volume, Message::VolumeChanged)
        .step(0.01)
        .width(Length::Fill);

    let mute = action_button(
        app,
        if muted {
            t("取消静音", "Unmute")
        } else {
            t("静音", "Mute")
        },
        Message::ToggleMute,
    );

    let output_card = card(
        app,
        t("输出音量", "Output Volume"),
        Some(
            t(
                "拖动立即生效，并弹出音量条；静音状态会同步到控制中心。",
                "Changes apply immediately and show the OSD; mute stays in sync with Control Center.",
            )
            .to_string(),
        ),
        column![
            output_slider,
            aqua_ui::gap(0.0, 8.0),
            row![
                label(
                    format!("{}%", (volume * 100.0).round() as u32),
                    TextStyle::Footnote,
                    aqua.palette.label_secondary,
                ),
                aqua_ui::gap(Length::Fill, Length::Shrink),
                mute,
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .el(),
        ]
        .spacing(0.0)
        .el(),
    );

    let sink_rows: Vec<Element<'_, Message>> = if devices.sinks.is_empty() {
        vec![
            label(
                t(
                    "没有检测到输出设备（虚拟机用 null sink）",
                    "No output devices detected (the VM uses a null sink)",
                ),
                TextStyle::Caption,
                aqua.palette.label_secondary,
            )
            .el(),
        ]
    } else {
        devices
            .sinks
            .iter()
            .map(|sink| {
                selectable_row(
                    app,
                    sink.description.clone(),
                    sink.name.clone(),
                    sink.is_default,
                    Message::Settings(id, Msg::SelectSink(sink.name.clone())),
                )
            })
            .collect()
    };
    let sinks = card(
        app,
        t("输出设备", "Output Device"),
        Some(
            t(
                "选中的设备会设为 PipeWire/PulseAudio 默认输出。",
                "The selected device becomes the default PipeWire/PulseAudio output.",
            )
            .to_string(),
        ),
        column(sink_rows).spacing(2.0).el(),
    );

    let input_volume = model
        .input_volume_preview
        .unwrap_or_else(|| f32::from(devices.input_volume) / 100.0);
    let input_slider = slider(0.0..=1.0, input_volume, move |value| {
        Message::Settings(id, Msg::SetInputVolume(value))
    })
    .step(0.01)
    .width(Length::Fill);

    let input_mute = action_button(
        app,
        if devices.input_muted {
            t("取消麦克风静音", "Unmute Microphone")
        } else {
            t("麦克风静音", "Mute Microphone")
        },
        Message::Settings(id, Msg::ToggleInputMute),
    );

    let source_rows: Vec<Element<'_, Message>> = if devices.sources.is_empty() {
        vec![
            label(
                t("没有检测到输入设备", "No input devices detected"),
                TextStyle::Caption,
                aqua.palette.label_secondary,
            )
            .el(),
        ]
    } else {
        devices
            .sources
            .iter()
            .map(|source| {
                selectable_row(
                    app,
                    source.description.clone(),
                    source.name.clone(),
                    source.is_default,
                    Message::Settings(id, Msg::SelectSource(source.name.clone())),
                )
            })
            .collect()
    };

    let input_card = card(
        app,
        t("输入", "Input"),
        Some(
            t(
                "麦克风音量、静音与输入设备；输入电平由服务层的 parec 采样驱动。",
                "Microphone volume, mute and input device; levels come from the service layer's parec sampler.",
            )
            .to_string(),
        ),
        column![
            input_slider,
            aqua_ui::gap(0.0, 8.0),
            row![
                label(
                    format!("{input_volume}%"),
                    TextStyle::Footnote,
                    aqua.palette.label_secondary,
                ),
                aqua_ui::gap(Length::Fill, Length::Shrink),
                input_mute,
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .el(),
            aqua_ui::gap(0.0, 8.0),
            column(source_rows).spacing(2.0).el(),
        ]
        .spacing(0.0)
        .el(),
    );

    column![
        output_card,
        aqua_ui::gap(0.0, 12.0),
        sinks,
        aqua_ui::gap(0.0, 12.0),
        input_card,
    ]
    .spacing(0.0)
    .el()
}

/// 网络：Wi-Fi/蓝牙开关、扫描结果、连接/断开与蓝牙配对。
fn network<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let state = &app.bridge.network;

    let wifi = toggler(app.cc.wifi)
        .on_toggle(|_| Message::ControlCenterToggle(crate::control_center::Toggle::Wifi));
    // 用控制中心的本地状态，而不是桥的上一次快照：开关刚点时桥还没回读，
    // 用旧值会把开关画回「关闭」。
    let bluetooth = toggler(app.cc.bluetooth)
        .on_toggle(|_| Message::ControlCenterToggle(crate::control_center::Toggle::Bluetooth));

    let wifi_status = if state.connecting {
        t("正在连接…", "Connecting…").to_string()
    } else if state.ssid.is_empty() {
        t("未连接", "Not connected").to_string()
    } else {
        i18n::t_fmt(
            "{}（信号 {}%）",
            "{} ({}% signal)",
            &[state.ssid.clone(), state.signal.to_string()],
        )
    };

    let wired = if state.ethernet {
        i18n::t_fmt(
            "有线：{}",
            "Wired: {}",
            &[if state.ethernet_name.is_empty() {
                t("已连接", "connected").to_string()
            } else {
                state.ethernet_name.clone()
            }],
        )
    } else {
        t("没有有线连接", "No wired connection").to_string()
    };

    let wifi_rows: Vec<Element<'a, Message>> = if state.wifi_networks.is_empty() {
        vec![
            label(
                if state.scanning_wifi {
                    t("正在扫描附近网络…", "Scanning nearby networks…").to_string()
                } else {
                    t("没有扫描到网络", "No networks found").to_string()
                },
                TextStyle::Caption,
                aqua.palette.label_secondary,
            )
            .el(),
        ]
    } else {
        state
            .wifi_networks
            .iter()
            .map(|network| {
                let signal = format!("{}%", network.signal);
                let detail = if network.connected {
                    i18n::t_fmt(
                        "已连接 · {} · {}",
                        "Connected · {} · {}",
                        &[signal, network.security.clone()],
                    )
                } else if network.saved {
                    i18n::t_fmt(
                        "已保存 · {} · {}",
                        "Saved · {} · {}",
                        &[signal, network.security.clone()],
                    )
                } else {
                    i18n::t_fmt("{} · {}", "{} · {}", &[signal, network.security.clone()])
                };
                let selected = model.selected_wifi.as_deref() == Some(network.ssid.as_str());
                selectable_row(
                    app,
                    network.ssid.clone(),
                    detail,
                    selected,
                    Message::Settings(id, Msg::SelectWifi(network.ssid.clone())),
                )
            })
            .collect()
    };

    let selected_wifi = model.selected_wifi.as_ref().and_then(|ssid| {
        state
            .wifi_networks
            .iter()
            .find(|network| &network.ssid == ssid)
    });
    let needs_password = selected_wifi.is_some_and(|network| {
        !network.security.trim().is_empty() && !network.saved && !network.connected
    });
    let password: Element<'a, Message> = if needs_password {
        text_input(t("Wi-Fi 密码", "Wi-Fi password"), &model.wifi_password)
            .secure(true)
            .on_input(move |value| Message::Settings(id, Msg::WifiPasswordChanged(value)))
            .padding(7.0)
            .el()
    } else {
        aqua_ui::gap(0.0, 0.0).el()
    };

    let wifi_actions = row![
        action_button(
            app,
            t("重新扫描", "Scan Again"),
            Message::Settings(id, Msg::RescanWifi)
        ),
        aqua_ui::gap(8.0, 0.0),
        if state.connecting {
            action_button(
                app,
                t("连接中…", "Connecting…"),
                Message::Settings(id, Msg::ConnectWifi),
            )
        } else if !state.ssid.is_empty() {
            action_button(
                app,
                t("断开", "Disconnect"),
                Message::Settings(id, Msg::DisconnectWifi),
            )
        } else {
            action_button(
                app,
                t("连接", "Connect"),
                Message::Settings(id, Msg::ConnectWifi),
            )
        },
        aqua_ui::gap(8.0, 0.0),
        // 忘记：只对「已保存」的网络出现。删的是 NetworkManager 里那条连接，
        // 删完列表里那条会退回成「未保存」，不会再自动连。
        if selected_wifi.is_some_and(|network| network.saved) {
            let ssid = selected_wifi
                .map(|network| network.ssid.clone())
                .unwrap_or_default();
            action_button(
                app,
                t("忘记此网络", "Forget"),
                Message::Settings(id, Msg::ForgetWifi(ssid)),
            )
        } else {
            aqua_ui::gap(0.0, 0.0).el()
        },
    ]
    .align_y(Alignment::Center);

    // 门户（酒店 / 机场）挡住出网时先把话说清楚：连接本身是成功的，
    // 只是要过认证页。用户点「登录」才打开浏览器。
    let portal_banner: Element<'a, Message> = if state.portal {
        card(
            app,
            t("此网络需要登录", "This network needs a sign-in"),
            Some(
                t(
                    "连接已经建立，但被网关拦住。点「打开登录页」过完认证页就能上网。",
                    "The link is up but the network is behind a captive portal. Open the sign-in page to get online.",
                )
                .to_string(),
            ),
            row![
                action_button(
                    app,
                    t("打开登录页", "Open Sign-in Page"),
                    Message::Settings(id, Msg::OpenPortalLogin),
                ),
            ]
            .align_y(Alignment::Center)
            .el(),
        )
    } else {
        aqua_ui::gap(0.0, 0.0).el()
    };

    let wifi_error: Element<'a, Message> = match &state.wifi_error {
        Some(error) => label(error.as_str(), TextStyle::Caption, aqua.palette.red).el(),
        None => aqua_ui::gap(0.0, 0.0).el(),
    };

    let bluetooth_rows: Vec<Element<'a, Message>> = if state.bluetooth_devices.is_empty() {
        vec![
            label(
                if state.scanning_bluetooth {
                    t("正在扫描附近设备…", "Scanning nearby devices…").to_string()
                } else {
                    t(
                        "没有发现设备，点「扫描」开始配对",
                        "No devices yet; press Scan to pair",
                    )
                    .to_string()
                },
                TextStyle::Caption,
                aqua.palette.label_secondary,
            )
            .el(),
        ]
    } else {
        state
            .bluetooth_devices
            .iter()
            .map(|device| {
                let detail = if device.connected {
                    i18n::t_fmt("已连接 · {}", "Connected · {}", &[device.mac.clone()])
                } else if device.paired {
                    i18n::t_fmt("已配对 · {}", "Paired · {}", &[device.mac.clone()])
                } else {
                    device.mac.clone()
                };
                let selected = model.selected_bluetooth.as_deref() == Some(device.mac.as_str());
                selectable_row(
                    app,
                    device.name.clone(),
                    detail,
                    selected,
                    Message::Settings(id, Msg::SelectBluetooth(device.mac.clone())),
                )
            })
            .collect()
    };

    let selected_bt = model.selected_bluetooth.as_ref().and_then(|mac| {
        state
            .bluetooth_devices
            .iter()
            .find(|device| &device.mac == mac)
    });
    let bluetooth_actions = row![
        action_button(
            app,
            t("扫描", "Scan"),
            Message::Settings(id, Msg::ScanBluetooth)
        ),
        aqua_ui::gap(8.0, 0.0),
        if selected_bt.is_some_and(|device| device.connected) {
            action_button(
                app,
                t("断开", "Disconnect"),
                Message::Settings(id, Msg::DisconnectBluetooth),
            )
        } else {
            action_button(
                app,
                t("连接 / 配对", "Connect / Pair"),
                Message::Settings(id, Msg::ConnectBluetooth),
            )
        },
        aqua_ui::gap(8.0, 0.0),
        if selected_bt.is_some_and(|device| device.paired) {
            action_button(
                app,
                t("移除配对", "Forget"),
                Message::Settings(id, Msg::ForgetBluetooth),
            )
        } else {
            aqua_ui::gap(0.0, 0.0).el()
        },
    ]
    .align_y(Alignment::Center);

    let bluetooth_error: Element<'a, Message> = match &state.bluetooth_error {
        Some(error) => label(error.as_str(), TextStyle::Caption, aqua.palette.red).el(),
        None => aqua_ui::gap(0.0, 0.0).el(),
    };

    let network_notice: Element<'a, Message> = match &model.network_notice {
        Some(notice) => label(notice.as_str(), TextStyle::Caption, aqua.palette.red).el(),
        None => aqua_ui::gap(0.0, 0.0).el(),
    };

    let vpn_form = column![
        label(
            t(
                "VPN（填 NetworkManager 里的连接名）",
                "VPN (NetworkManager connection name)"
            ),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        ),
        text_input(t("例如 Work VPN", "e.g. Work VPN"), &model.vpn_name)
            .on_input(move |value| Message::Settings(id, Msg::VpnNameChanged(value)))
            .padding(7.0)
            .width(Length::Fill),
        row![
            action_button(
                app,
                t("连接", "Connect"),
                Message::Settings(id, Msg::ConnectVpn)
            ),
            aqua_ui::gap(8.0, 0.0),
            action_button(
                app,
                t("断开", "Disconnect"),
                Message::Settings(id, Msg::DisconnectVpn)
            ),
        ]
        .align_y(Alignment::Center),
    ]
    .spacing(6.0);

    let hotspot_form = column![
        label(
            t("Wi-Fi 热点", "Wi-Fi Hotspot"),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        ),
        text_input(t("热点名称", "Hotspot name"), &model.hotspot_ssid)
            .on_input(move |value| Message::Settings(id, Msg::HotspotSsidChanged(value)))
            .padding(7.0)
            .width(Length::Fill),
        text_input(
            t("密码（留空为开放热点）", "Password (blank = open)"),
            &model.hotspot_password
        )
        .secure(true)
        .on_input(move |value| Message::Settings(id, Msg::HotspotPasswordChanged(value)))
        .padding(7.0)
        .width(Length::Fill),
        row![
            action_button(
                app,
                t("开启热点", "Start Hotspot"),
                Message::Settings(id, Msg::StartHotspot)
            ),
            aqua_ui::gap(8.0, 0.0),
            action_button(
                app,
                t("关闭热点", "Stop Hotspot"),
                Message::Settings(id, Msg::StopHotspot)
            ),
        ]
        .align_y(Alignment::Center),
    ]
    .spacing(6.0);

    let static_form = column![
        label(
            t("有线静态 IPv4", "Wired Static IPv4"),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        ),
        text_input(
            t("网卡名（例如 enp3s0）", "Interface (e.g. enp3s0)"),
            &model.static_interface
        )
        .on_input(move |value| Message::Settings(id, Msg::StaticInterfaceChanged(value)))
        .padding(7.0)
        .width(Length::Fill),
        row![
            text_input(
                t("地址 192.168.1.20", "Address 192.168.1.20"),
                &model.static_address
            )
            .on_input(move |value| Message::Settings(id, Msg::StaticAddressChanged(value)))
            .padding(7.0)
            .width(Length::Fill),
            aqua_ui::gap(8.0, 0.0),
            text_input(t("前缀 24", "Prefix 24"), &model.static_prefix)
                .on_input(move |value| Message::Settings(id, Msg::StaticPrefixChanged(value)))
                .padding(7.0)
                .width(Length::Fixed(90.0)),
        ],
        text_input(
            t("网关（可留空）", "Gateway (optional)"),
            &model.static_gateway
        )
        .on_input(move |value| Message::Settings(id, Msg::StaticGatewayChanged(value)))
        .padding(7.0)
        .width(Length::Fill),
        text_input(
            t("DNS（逗号分隔，可留空）", "DNS (comma separated, optional)"),
            &model.static_dns
        )
        .on_input(move |value| Message::Settings(id, Msg::StaticDnsChanged(value)))
        .padding(7.0)
        .width(Length::Fill),
        row![
            action_button(
                app,
                t("应用静态地址", "Apply Static IP"),
                Message::Settings(id, Msg::ApplyStaticIpv4)
            ),
            aqua_ui::gap(8.0, 0.0),
            action_button(
                app,
                t("恢复 DHCP", "Use DHCP"),
                Message::Settings(id, Msg::ClearStaticIpv4)
            ),
        ]
        .align_y(Alignment::Center),
    ]
    .spacing(6.0);

    let proxy_form = column![
        row![
            label(
                t("使用系统代理", "Use system proxy"),
                TextStyle::Body,
                aqua.palette.label,
            ),
            aqua_ui::gap(Length::Fill, Length::Shrink),
            toggler(app.settings.proxy_enabled)
                .on_toggle(move |value| Message::Settings(id, Msg::ToggleProxy(value))),
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill),
        text_input(
            t("HTTP 代理 127.0.0.1:7890", "HTTP proxy 127.0.0.1:7890"),
            &app.settings.proxy_http,
        )
        .on_input(move |value| Message::Settings(id, Msg::ProxyHttpChanged(value)))
        .padding(7.0)
        .width(Length::Fill),
        text_input(
            t(
                "HTTPS 代理（可留空，默认同 HTTP）",
                "HTTPS proxy (optional)"
            ),
            &app.settings.proxy_https,
        )
        .on_input(move |value| Message::Settings(id, Msg::ProxyHttpsChanged(value)))
        .padding(7.0)
        .width(Length::Fill),
        text_input(
            t("SOCKS 代理（可留空）", "SOCKS proxy (optional)"),
            &app.settings.proxy_socks,
        )
        .on_input(move |value| Message::Settings(id, Msg::ProxySocksChanged(value)))
        .padding(7.0)
        .width(Length::Fill),
        text_input(
            t("直连主机（逗号分隔）", "Ignore hosts (comma separated)"),
            &app.settings.proxy_ignore,
        )
        .on_input(move |value| Message::Settings(id, Msg::ProxyIgnoreChanged(value)))
        .padding(7.0)
        .width(Length::Fill),
        action_button(
            app,
            t("应用代理", "Apply Proxy"),
            Message::Settings(id, Msg::ApplyProxy),
        ),
        match &model.proxy_notice {
            Some(notice) => {
                label(
                    notice.as_str(),
                    TextStyle::Caption,
                    aqua.palette.label_secondary,
                )
                .el()
            }
            None => aqua_ui::gap(0.0, 0.0).el(),
        },
    ]
    .spacing(6.0);

    // ── 更多连接方式（缺口 1.5 的尾段）─────────────────────────────────────
    //
    // 隐藏 SSID、802.1X、VPN 导入、WireGuard 都是「表单 → 一条命令」的结构，
    // 挤在一页里会很长，所以用胶囊按钮切表单，一次只画一块。
    let form_chip = |caption: &'a str, key: &'static str, current: &str| {
        let selected = current == key;
        chip(
            app,
            caption,
            selected,
            Message::Settings(id, Msg::NetworkForm(key.to_string())),
        )
    };
    let form_tabs = row![
        form_chip(
            t("普通 Wi-Fi", "Wi-Fi"),
            "wifi",
            model.network_form.as_str()
        ),
        aqua_ui::gap(6.0, 0.0),
        form_chip(
            t("隐藏网络", "Hidden"),
            "hidden",
            model.network_form.as_str()
        ),
        aqua_ui::gap(6.0, 0.0),
        form_chip(
            t("企业网 802.1X", "802.1X"),
            "eap",
            model.network_form.as_str()
        ),
        aqua_ui::gap(6.0, 0.0),
        form_chip(
            t("导入 VPN", "Import VPN"),
            "vpn",
            model.network_form.as_str()
        ),
        aqua_ui::gap(6.0, 0.0),
        form_chip(
            t("WireGuard", "WireGuard"),
            "wg",
            model.network_form.as_str()
        ),
    ]
    .align_y(Alignment::Center);

    let hidden_form: Element<'a, Message> = column![
        label(
            t(
                "广播关闭的网络搜不到，只能手输名字。选好安全类型再填密码。",
                "Networks with a hidden SSID never show up in a scan; type the name here.",
            ),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        ),
        text_input(
            t("网络名称（SSID）", "Network name (SSID)"),
            &model.hidden_ssid
        )
        .on_input(move |value| Message::Settings(id, Msg::HiddenSsidChanged(value)))
        .padding(7.0)
        .width(Length::Fill),
        row![
            chip(
                app,
                t("开放", "Open"),
                model.hidden_security == aqua_bridge::netcfg::WifiSecurity::Open,
                Message::Settings(
                    id,
                    Msg::HiddenSecurityChanged(aqua_bridge::netcfg::WifiSecurity::Open)
                ),
            ),
            aqua_ui::gap(6.0, 0.0),
            chip(
                app,
                t("WPA2 个人版", "WPA2 Personal"),
                model.hidden_security == aqua_bridge::netcfg::WifiSecurity::WpaPsk,
                Message::Settings(
                    id,
                    Msg::HiddenSecurityChanged(aqua_bridge::netcfg::WifiSecurity::WpaPsk)
                ),
            ),
        ]
        .align_y(Alignment::Center),
        text_input(t("密码", "Password"), &model.hidden_password)
            .secure(true)
            .on_input(move |value| Message::Settings(id, Msg::HiddenPasswordChanged(value)))
            .padding(7.0)
            .width(Length::Fill),
        action_button(
            app,
            t("加入隐藏网络", "Join Hidden Network"),
            Message::Settings(id, Msg::ConnectHiddenWifi),
        ),
    ]
    .spacing(6.0)
    .el();

    let eap_form: Element<'a, Message> = column![
        label(
            t(
                "公司 / 学校的 802.1X 网络：PEAP 和 TTLS 用用户名 + 密码，TLS 用证书。",
                "Corporate 802.1X: PEAP/TTLS use a username and password, TLS uses certificates.",
            ),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        ),
        text_input(
            t("网络名称（SSID）", "Network name (SSID)"),
            &model.eap_ssid
        )
        .on_input(move |value| Message::Settings(id, Msg::EapSsidChanged(value)))
        .padding(7.0)
        .width(Length::Fill),
        row![
            {
                let selected = model.eap_method.eq_ignore_ascii_case("peap");
                chip(
                    app,
                    "PEAP",
                    selected,
                    Message::Settings(id, Msg::EapMethodChanged("peap".into())),
                )
            },
            aqua_ui::gap(6.0, 0.0),
            {
                let selected = model.eap_method.eq_ignore_ascii_case("ttls");
                chip(
                    app,
                    "TTLS",
                    selected,
                    Message::Settings(id, Msg::EapMethodChanged("ttls".into())),
                )
            },
            aqua_ui::gap(6.0, 0.0),
            {
                let selected = model.eap_method.eq_ignore_ascii_case("tls");
                chip(
                    app,
                    "TLS",
                    selected,
                    Message::Settings(id, Msg::EapMethodChanged("tls".into())),
                )
            },
        ]
        .align_y(Alignment::Center),
        text_input(
            t("身份（用户名）", "Identity (user name)"),
            &model.eap_identity
        )
        .on_input(move |value| Message::Settings(id, Msg::EapIdentityChanged(value)))
        .padding(7.0)
        .width(Length::Fill),
        text_input(t("密码", "Password"), &model.eap_password)
            .secure(true)
            .on_input(move |value| Message::Settings(id, Msg::EapPasswordChanged(value)))
            .padding(7.0)
            .width(Length::Fill),
        text_input(
            t(
                "CA 证书路径（TLS 必填）",
                "CA certificate path (required for TLS)"
            ),
            &model.eap_ca_cert
        )
        .on_input(move |value| Message::Settings(id, Msg::EapCaCertChanged(value)))
        .padding(7.0)
        .width(Length::Fill),
        action_button(
            app,
            t("连接企业网", "Join 802.1X Network"),
            Message::Settings(id, Msg::ConnectEnterpriseWifi),
        ),
    ]
    .spacing(6.0)
    .el();

    let vpn_import_form: Element<'a, Message> = column![
        label(
            t(
                "OpenVPN 的 .ovpn 和 WireGuard 的 .conf 都能直接导入，导入后出现在上面的 VPN 行里。",
                "Import an OpenVPN .ovpn or a WireGuard .conf; it then shows up in the VPN row above.",
            ),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        ),
        text_input(
            t("/home/me/Downloads/work.ovpn", "/home/me/Downloads/work.ovpn"),
            &model.vpn_import_path
        )
        .on_input(move |value| Message::Settings(id, Msg::VpnImportPathChanged(value)))
        .padding(7.0)
        .width(Length::Fill),
        action_button(
            app,
            t("导入 VPN 配置", "Import VPN Profile"),
            Message::Settings(id, Msg::ImportVpn),
        ),
    ]
    .spacing(6.0)
    .el();

    let wireguard_form: Element<'a, Message> = column![
        label(
            t(
                "手动新建一条 WireGuard 隧道：私钥用 `wg genkey` 生成，对端公钥由服务端给。",
                "Create a WireGuard tunnel by hand: generate the private key with `wg genkey`.",
            ),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        ),
        text_input(
            t("隧道名称（例如 wg0）", "Tunnel name (e.g. wg0)"),
            &model.wg_name
        )
        .on_input(move |value| Message::Settings(id, Msg::WgNameChanged(value)))
        .padding(7.0)
        .width(Length::Fill),
        text_input(t("本机私钥", "Private key"), &model.wg_private_key)
            .secure(true)
            .on_input(move |value| Message::Settings(id, Msg::WgPrivateKeyChanged(value)))
            .padding(7.0)
            .width(Length::Fill),
        text_input(
            t("本机地址 10.7.0.2/24", "Local address 10.7.0.2/24"),
            &model.wg_address
        )
        .on_input(move |value| Message::Settings(id, Msg::WgAddressChanged(value)))
        .padding(7.0)
        .width(Length::Fill),
        text_input(t("对端公钥", "Peer public key"), &model.wg_peer_key)
            .on_input(move |value| Message::Settings(id, Msg::WgPeerKeyChanged(value)))
            .padding(7.0)
            .width(Length::Fill),
        row![
            text_input(t("对端 主机:端口", "Peer host:port"), &model.wg_endpoint)
                .on_input(move |value| Message::Settings(id, Msg::WgEndpointChanged(value)))
                .padding(7.0)
                .width(Length::Fill),
            aqua_ui::gap(8.0, 0.0),
            text_input(
                t("允许网段 0.0.0.0/0", "Allowed IPs"),
                &model.wg_allowed_ips
            )
            .on_input(move |value| Message::Settings(id, Msg::WgAllowedIpsChanged(value)))
            .padding(7.0)
            .width(Length::Fill),
        ],
        action_button(
            app,
            t("创建并连接", "Create & Connect"),
            Message::Settings(id, Msg::AddWireGuard),
        ),
    ]
    .spacing(6.0)
    .el();

    let active_form: Element<'a, Message> = match model.network_form.as_str() {
        "hidden" => hidden_form,
        "eap" => eap_form,
        "vpn" => vpn_import_form,
        "wg" => wireguard_form,
        _ => label(
            t(
                "上面的列表用来连普通 Wi-Fi；隐藏网络、企业网、VPN 从这里进。",
                "Use the list above for ordinary Wi-Fi; hidden networks, 802.1X and VPNs live here.",
            ),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        )
        .el(),
    };

    let more_connect = card(
        app,
        t("其他连接方式", "Other Connection Types"),
        Some(
            t(
                "隐藏 SSID、802.1X 企业网、VPN 导入与 WireGuard 新建；全部落到 NetworkManager 的连接配置。",
                "Hidden SSIDs, 802.1X, VPN import and WireGuard all become NetworkManager connections.",
            )
            .to_string(),
        ),
        column![
            form_tabs.el(),
            aqua_ui::gap(0.0, 10.0),
            active_form,
        ]
        .spacing(0.0)
        .el(),
    );

    column![
        portal_banner,
        if state.portal {
            aqua_ui::gap(0.0, 12.0)
        } else {
            aqua_ui::gap(0.0, 0.0)
        },
        card(
            app,
            t("Wi-Fi", "Wi-Fi"),
            Some(
                t(
                    "开关走 NetworkManager；列表可扫描、选择并连接新网络。",
                    "The switch goes through NetworkManager; the list can scan, select and join networks.",
                )
                .to_string(),
            ),
            column![
                setting_row(app, t("Wi-Fi", "Wi-Fi"), wifi_status, wifi.el()),
                aqua_ui::gap(0.0, 8.0),
                setting_row(app, t("有线", "Ethernet"), wired, aqua_ui::gap(0.0, 0.0).el()),
                aqua_ui::gap(0.0, 10.0),
                column(wifi_rows).spacing(2.0).el(),
                aqua_ui::gap(0.0, 8.0),
                password,
                aqua_ui::gap(0.0, 8.0),
                wifi_actions.el(),
                wifi_error,
            ]
            .spacing(0.0)
            .el(),
        ),
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("VPN、热点与静态地址", "VPN, Hotspot & Static IP"),
            Some(
                t(
                    "VPN 按 NetworkManager 连接名启停；热点用 nmcli 开在无线网卡上；静态地址只改你填的那块有线设备。",
                    "VPN starts/stops an existing NetworkManager connection; the hotspot is created with nmcli on the Wi-Fi device; the static address is applied only to the interface you name.",
                )
                .to_string(),
            ),
            column![
                vpn_form.el(),
                aqua_ui::gap(0.0, 12.0),
                hotspot_form.el(),
                aqua_ui::gap(0.0, 12.0),
                static_form.el(),
                aqua_ui::gap(0.0, 8.0),
                network_notice,
            ]
            .spacing(0.0)
            .el(),
        ),
        aqua_ui::gap(0.0, 12.0),
        more_connect,
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("系统代理", "System Proxy"),
            Some(
                t(
                    "写入 GIO/GTK 的系统代理（HTTP / HTTPS / SOCKS），对使用系统代理的应用生效；命令行工具仍按各自的 http_proxy 环境变量走。",
                    "Writes the GIO/GTK system proxy (HTTP / HTTPS / SOCKS) used by apps set to “system proxy”; CLI tools still follow their own http_proxy variables.",
                )
                .to_string(),
            ),
            proxy_form.el(),
        ),
        aqua_ui::gap(0.0, 12.0),
        // 没有 BlueZ（FreeBSD 首版）就不渲染这块入口：点了也只有空列表。
        if aqua_platform::caps::caps().bluetooth {
            card(
                app,
                t("蓝牙", "Bluetooth"),
            Some(
                t(
                    "开关走 BlueZ；这里可以扫描、配对、连接、断开，已配对设备可以移除配对。",
                    "The switch goes through BlueZ; scan, pair, connect, disconnect, and remove paired devices here.",
                )
                .to_string(),
            ),
            column![
                setting_row(
                    app,
                    t("蓝牙", "Bluetooth"),
                    if state.bluetooth {
                        t("已开启", "On")
                    } else {
                        t("已关闭", "Off")
                    },
                    bluetooth.el(),
                ),
                aqua_ui::gap(0.0, 10.0),
                column(bluetooth_rows).spacing(2.0).el(),
                aqua_ui::gap(0.0, 8.0),
                bluetooth_actions.el(),
                bluetooth_error,
            ]
            .spacing(0.0)
            .el(),
            )
        } else {
            aqua_ui::gap(0.0, 0.0).el()
        },
    ]
    .spacing(0.0)
    .el()
}

/// 打印机：列出 CUPS 里的打印机与当前队列；能取消自己的任务。
/// 打印机页：列出现有队列，并直接用 `lpadmin` 添加 / 删除 / 设默认。
fn printers<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let mut rows: Vec<Element<'a, Message>> = Vec::with_capacity(model.printers.len() + 2);
    if let Some(default) = &model.default_printer {
        rows.push(
            label(
                i18n::t_fmt("默认打印机：{}", "Default printer: {}", &[default.clone()]),
                TextStyle::Caption,
                aqua.palette.label_secondary,
            )
            .el(),
        );
    }
    if let Some(notice) = &model.printer_notice {
        rows.push(label(notice.clone(), TextStyle::Caption, aqua.palette.red).el());
    }
    if model.printers.is_empty() {
        rows.push(
            label(
                t(
                    "CUPS 里还没有打印机，用下面的表单添加一台。",
                    "No printers configured in CUPS yet. Add one below.",
                ),
                TextStyle::Body,
                aqua.palette.label_secondary,
            )
            .el(),
        );
    } else {
        for printer in &model.printers {
            let default_mark = if model.default_printer.as_deref() == Some(printer.name.as_str()) {
                t(" · 默认", " · default")
            } else {
                ""
            };
            let detail = if printer.jobs == 0 {
                format!("{}{default_mark}", printer.state)
            } else {
                format!(
                    "{}{default_mark} · {}",
                    printer.state,
                    i18n::t_fmt("{} 个任务", "{} jobs", &[printer.jobs.to_string()])
                )
            };
            let detail = match &printer.uri {
                Some(uri) => format!("{detail}\n{uri}"),
                None => detail,
            };

            let mut controls: Vec<Element<'a, Message>> = Vec::with_capacity(2);
            if model.default_printer.as_deref() != Some(printer.name.as_str()) {
                controls.push(action_button(
                    app,
                    t("设为默认", "Set default"),
                    Message::Settings(id, Msg::SetDefaultPrinter(printer.name.clone())),
                ));
            }
            controls.push(action_button(
                app,
                t("删除", "Remove"),
                Message::Settings(id, Msg::RemovePrinter(printer.name.clone())),
            ));

            rows.push(setting_row(
                app,
                printer.name.clone(),
                detail,
                row(controls).spacing(6.0).el(),
            ));
        }
    }

    let actions = row![
        action_button(
            app,
            t("刷新", "Refresh"),
            Message::Settings(id, Msg::RefreshPrinters)
        ),
        action_button(
            app,
            t("取消所有任务", "Cancel all jobs"),
            Message::Settings(id, Msg::CancelPrintJobs)
        ),
    ]
    .spacing(8.0);

    let add_form = column![
        label(
            t("添加打印机", "Add printer"),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        ),
        text_input(
            t("名称（例如 Office）", "Name (e.g. Office)"),
            &model.printer_name
        )
        .on_input(move |value| Message::Settings(id, Msg::PrinterNameChanged(value)))
        .padding(7.0)
        .width(Length::Fill),
        text_input(
            t(
                "设备 URI（ipp://192.168.1.20/ipp/print）",
                "Device URI (ipp://192.168.1.20/ipp/print)",
            ),
            &model.printer_uri,
        )
        .on_input(move |value| Message::Settings(id, Msg::PrinterUriChanged(value)))
        .padding(7.0)
        .width(Length::Fill),
        row![
            text_input(
                t("驱动（留空 = everywhere）", "Driver (blank = everywhere)"),
                &model.printer_model,
            )
            .on_input(move |value| Message::Settings(id, Msg::PrinterModelChanged(value)))
            .padding(7.0)
            .width(Length::Fill),
            aqua_ui::gap(8.0, 0.0),
            action_button(
                app,
                t("添加", "Add"),
                Message::Settings(id, Msg::AddPrinter)
            ),
        ]
        .align_y(Alignment::Center),
    ]
    .spacing(6.0);

    column![
        card(
            app,
            t("打印机", "Printers"),
            Some(
                t(
                    "数据来自 CUPS；添加 / 删除 / 设默认都走本机 lpadmin，支持 IPP、USB 与 socket 设备。",
                    "Read from CUPS; add, remove and set-default use local lpadmin for IPP, USB and socket devices.",
                )
                .to_string(),
            ),
            column![
                column(rows).spacing(2.0).el(),
                aqua_ui::gap(0.0, 10.0),
                actions.el(),
                aqua_ui::gap(0.0, 12.0),
                add_form.el(),
            ]
            .spacing(0.0)
            .el(),
        ),
        aqua_ui::gap(0.0, 12.0),
        crate::scan::view(app, &model.scan),
    ]
    .spacing(0.0)
    .el()
}

/// 通知：免打扰开关（和通知中心/控制中心同一份状态）。
fn notifications(app: &App, id: u64) -> Element<'_, Message> {
    let dnd = toggler(app.cc.focus)
        .on_toggle(|_| Message::ControlCenterToggle(crate::control_center::Toggle::Focus));
    let sound = toggler(app.settings.notification_sound)
        .on_toggle(move |value| Message::Settings(id, Msg::ToggleNotificationSound(value)));
    let preview = toggler(app.settings.notification_preview)
        .on_toggle(move |value| Message::Settings(id, Msg::ToggleNotificationPreview(value)));

    column![
        card(
            app,
            t("免打扰", "Do Not Disturb"),
            Some(
                t(
                    "打开后通知仍会进通知中心，但不弹横幅；与控制中心「专注」是同一个开关。",
                    "Notifications still land in Notification Center but banners stay quiet; same switch as Focus in Control Center.",
                )
                .to_string(),
            ),
            setting_row(
                app,
                t("免打扰", "Do Not Disturb"),
                if app.cc.focus {
                    t("已开启", "On")
                } else {
                    t("已关闭", "Off")
                },
                dnd.el(),
            ),
        ),
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("横幅", "Banners"),
            Some(
                t(
                    "横幅在 1.4 秒后自动收起；通知中心保留最近的通知，按应用分组显示。",
                    "Banners collapse after 1.4 s; Notification Center keeps recent notifications grouped by app.",
                )
                .to_string(),
            ),
            column![
                setting_row(
                    app,
                    t("显示预览", "Show Previews"),
                    if app.settings.notification_preview {
                        t("始终", "Always")
                    } else {
                        t("仅应用名", "App name only")
                    },
                    preview.el(),
                ),
                aqua_ui::gap(0.0, 8.0),
                setting_row(
                    app,
                    t("通知声音", "Notification Sounds"),
                    if app.settings.notification_sound {
                        t("已开启", "On")
                    } else {
                        t("已关闭", "Off")
                    },
                    sound.el(),
                ),
            ]
            .spacing(0.0)
            .el(),
        ),
        aqua_ui::gap(0.0, 12.0),
        muted_apps_card(app, id),
    ]
    .spacing(0.0)
    .el()
}

fn muted_apps_card<'a>(app: &App, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let mut names: Vec<String> = Vec::new();
    for model in &app.notifications {
        if !model.app_name.is_empty() && !names.iter().any(|known| known == &model.app_name) {
            names.push(model.app_name.clone());
        }
    }
    for muted in &app.settings.notification_muted {
        if !names.iter().any(|known| known == muted) {
            names.push(muted.clone());
        }
    }
    names.sort_by_key(|name| name.to_lowercase());

    if names.is_empty() {
        return card(
            app,
            t("按应用的通知", "Notifications by App"),
            Some(
                t(
                    "收到第一条通知后，这里会出现按应用静音的开关。",
                    "Once a notification arrives, per-app mute switches show up here.",
                )
                .to_string(),
            ),
            label(
                t("暂无应用", "No apps yet"),
                TextStyle::Footnote,
                aqua.palette.label_tertiary,
            )
            .el(),
        );
    }

    let mut rows: Vec<Element<'a, Message>> = Vec::new();
    for name in names {
        let muted = app
            .settings
            .notification_muted
            .iter()
            .any(|known| known == &name);
        let switch = toggler(muted).on_toggle({
            let name = name.clone();
            move |value| Message::Settings(id, Msg::SetAppMuted(name.clone(), value))
        });
        if !rows.is_empty() {
            rows.push(aqua_ui::gap(0.0, 8.0));
        }
        rows.push(setting_row(
            app,
            name.clone(),
            if muted {
                t("仅通知中心", "Center only")
            } else {
                t("横幅与通知中心", "Banners & Center")
            },
            switch.el(),
        ));
    }

    card(
        app,
        t("按应用的通知", "Notifications by App"),
        Some(
            t(
                "打开静音后，这个应用的通知不再弹横幅，但仍会留在通知中心。",
                "When muted, that app's notifications stop showing banners but stay in Notification Center.",
            )
            .to_string(),
        ),
        column(rows).spacing(0.0).el(),
    )
}

/// 键盘：可录制 / 清除 / 恢复默认的外壳快捷键，另附 niri 键位文件位置。
///
/// 只列外壳自己处理的组合键：真实窗口获得焦点后按键先归客户端和 niri，
/// 窗口内的快捷键由应用或 niri 决定。Spotlight 与锁屏走 niri 全局绑定
/// （`Mod+Space` / `Mod+Ctrl+Q`），不在这张表里，否则会和 niri 各触发一次。
fn keyboard(app: &App, id: u64) -> Element<'_, Message> {
    let config_path = config::home()
        .map(|home| home.join(".config/niri/config.kdl"))
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "~/.config/niri/config.kdl".to_string());

    let rows: Vec<Element<'_, Message>> = crate::keymap::Action::ALL
        .into_iter()
        .map(|action| {
            let recording = app.shortcut_recording == Some(action);
            let combo = if recording {
                t(
                    "按下新的组合…（Esc 取消，⌫ 清除）",
                    "Press a new combo… (Esc cancels, ⌫ clears)",
                )
                .to_string()
            } else {
                app.settings
                    .shortcuts
                    .display(action)
                    .unwrap_or_else(|| t("未设置", "Not set").to_string())
            };

            let mut buttons = row![action_button(
                app,
                t("录制", "Record"),
                Message::Settings(id, Msg::RecordShortcut(action)),
            )]
            .spacing(6.0);
            if app.settings.shortcuts.binding(action).is_some() {
                buttons = buttons.push(action_button(
                    app,
                    t("清除", "Clear"),
                    Message::Settings(id, Msg::ClearShortcut(action)),
                ));
            }

            setting_row(app, action.label().to_string(), combo, buttons.el())
        })
        .collect();

    let fixed: [(&str, &str); 2] = [
        (
            "⌘Space",
            t(
                "Spotlight 搜索（niri 全局）",
                "Spotlight search (niri global)",
            ),
        ),
        (
            "⌃⌘Q",
            t("锁定屏幕（niri 全局）", "Lock screen (niri global)"),
        ),
    ];
    let fixed_rows: Vec<Element<'_, Message>> = fixed
        .into_iter()
        .map(|(keys, action)| {
            setting_row(
                app,
                action.to_string(),
                keys.to_string(),
                aqua_ui::gap(0.0, 0.0).el(),
            )
        })
        .collect();

    // ── 布局与输入法（缺口 1.7）────────────────────────────────────────
    //
    // 三件事：xkb 布局（写 niri 的 keyboard.xkb）、fcitx5 输入源（写
    // ~/.config/fcitx5/profile）、以及「切布局的快捷键」。改完都是写文件，
    // 所以整块只有一个「应用」按钮，不做逐项即时下发——中途写一半的配置
    // 比不改更糟。
    let input_methods = row![
        chip(
            app,
            t("关闭输入法", "Off"),
            !app.settings.ime_enabled,
            Message::Settings(id, Msg::SetImeEnabled(false)),
        ),
        aqua_ui::gap(6.0, 0.0),
        chip(
            app,
            t("fcitx5", "fcitx5"),
            app.settings.ime_enabled,
            Message::Settings(id, Msg::SetImeEnabled(true)),
        ),
    ]
    .align_y(Alignment::Center);

    let layout_card = card(
        app,
        t("键盘布局与输入法", "Layout & Input Methods"),
        Some(
            t(
                "布局写进 niri 的 keyboard.xkb；输入源写进 fcitx5 的 profile。改完点「应用」，niri 会自己重载配置。",
                "Layout goes to niri's keyboard.xkb and input sources to the fcitx5 profile. Press Apply; niri reloads on its own.",
            )
            .to_string(),
        ),
        column![
            setting_row(
                app,
                t("布局", "Layout"),
                t(
                    "xkb 布局，逗号分隔多种（us,cn）",
                    "xkb layout, comma separated (us,cn)",
                ),
                text_input("us,cn", &app.settings.xkb_layout)
                    .on_input(move |value| Message::Settings(id, Msg::SetXkbLayout(value)))
                    .padding(6.0)
                    .width(Length::Fixed(220.0))
                    .el(),
            ),
            setting_row(
                app,
                t("变体", "Variant"),
                t("和布局一一对应，可留空", "One per layout; may be empty"),
                text_input("", &app.settings.xkb_variant)
                    .on_input(move |value| Message::Settings(id, Msg::SetXkbVariant(value)))
                    .padding(6.0)
                    .width(Length::Fixed(220.0))
                    .el(),
            ),
            setting_row(
                app,
                t("切换布局的键", "Layout switch key"),
                t(
                    "xkb options，例如 grp:alt_shift_toggle",
                    "xkb options, e.g. grp:alt_shift_toggle",
                ),
                row![
                    chip(
                        app,
                        "⌥⇧",
                        app.settings.xkb_options.contains("alt_shift_toggle"),
                        Message::Settings(
                            id,
                            Msg::SetXkbOptions("grp:alt_shift_toggle".into())
                        ),
                    ),
                    aqua_ui::gap(6.0, 0.0),
                    chip(
                        app,
                        "Caps",
                        app.settings.xkb_options.contains("caps_toggle"),
                        Message::Settings(id, Msg::SetXkbOptions("grp:caps_toggle".into())),
                    ),
                    aqua_ui::gap(6.0, 0.0),
                    chip(
                        app,
                        "❖Space",
                        app.settings.xkb_options.contains("win_space_toggle"),
                        Message::Settings(
                            id,
                            Msg::SetXkbOptions("grp:win_space_toggle".into())
                        ),
                    ),
                ]
                .align_y(Alignment::Center)
                .el(),
            ),
            setting_row(
                app,
                t("输入法", "Input method"),
                t(
                    "关掉后只用 xkb 布局，不启动 fcitx5",
                    "Turn off to use the xkb layout alone, without fcitx5",
                ),
                input_methods.el(),
            ),
            setting_row(
                app,
                t("输入源", "Input sources"),
                t(
                    "fcitx5 的输入源，逗号分隔（keyboard-us,pinyin）",
                    "fcitx5 input sources, comma separated (keyboard-us,pinyin)",
                ),
                text_input("keyboard-us,pinyin", &app.settings.ime_sources)
                    .on_input(move |value| Message::Settings(id, Msg::SetImeSources(value)))
                    .padding(6.0)
                    .width(Length::Fixed(260.0))
                    .el(),
            ),
            match &app.settings.input_notice {
                Some(notice) => label(
                    notice.as_str(),
                    TextStyle::Caption,
                    if notice.contains("失败") || notice.contains("failed") {
                        app.aqua.palette.red
                    } else {
                        app.aqua.palette.label_secondary
                    },
                )
                .el(),
                None => aqua_ui::gap(0.0, 0.0).el(),
            },
            row![
                action_button(
                    app,
                    t("应用", "Apply"),
                    Message::Settings(id, Msg::ApplyInputSettings)
                ),
                aqua_ui::gap(8.0, 0.0),
                action_button(
                    app,
                    t("打开输入法设置", "Open IM Settings"),
                    Message::Settings(id, Msg::OpenImeSettings)
                ),
            ]
            .align_y(Alignment::Center)
            .el(),
        ]
        .spacing(10.0)
        .el(),
    );

    column![
        layout_card,
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("外壳快捷键", "Shell shortcuts"),
            Some(
                t(
                    "点「录制」后按下新的组合键；Esc 取消，退格清除。外壳有焦点时（内置应用窗口）生效；真实窗口聚焦时按键先归客户端和 niri。",
                    "Click Record and press a new combo; Esc cancels, Backspace clears. These work while the shell has focus (built-in app windows); real windows route keys to the client and niri first.",
                )
                .to_string(),
            ),
            column(rows).spacing(2.0).el(),
        ),
        aqua_ui::gap(0.0, 10.0),
        row![action_button(
            app,
            t("恢复默认快捷键", "Restore Default Shortcuts"),
            Message::Settings(id, Msg::ResetShortcuts),
        )]
        .el(),
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("合成器全局键位", "Compositor keybindings"),
            Some(
                t(
                    "Spotlight 由 niri 全局绑定，真实窗口聚焦时也生效；工作区、窗口移动、截图等键位同样在 niri 配置里。",
                    "Spotlight is a niri global binding that also works when a real window is focused; workspace, window-move and screenshot bindings live in the niri config too.",
                )
                .to_string(),
            ),
            column![
                column(fixed_rows).spacing(2.0),
                aqua_ui::gap(0.0, 8.0),
                setting_row(
                    app,
                    t("配置文件", "Config file"),
                    config_path,
                    aqua_ui::gap(0.0, 0.0).el(),
                ),
            ]
            .el(),
        ),
    ]
    .spacing(0.0)
    .el()
}

fn trackpad(app: &App, id: u64) -> Element<'_, Message> {
    let settings = &app.settings;
    let has_touchpad = touchpad_present();
    let mut rows: Vec<Element<'_, Message>> = Vec::new();

    if !has_touchpad {
        rows.push(label(
            t(
                "未检测到触控板。接上触控板后重新打开这一页；下面的设置仍会写进配置。",
                "No touchpad detected. Reopen this page after connecting one; the settings below are still written to the config.",
            ),
            TextStyle::Footnote,
            app.aqua.palette.label_secondary,
        ));
        rows.push(aqua_ui::gap(0.0, 8.0));
    }

    rows.extend([
        setting_row(
            app,
            t("自然滚动", "Natural scrolling"),
            t(
                "内容跟着手指走（和 iPhone 一致）；关掉就是传统方向",
                "Content follows your fingers, like iPhone; turn off for the classic direction",
            ),
            toggler(settings.trackpad_natural_scroll)
                .on_toggle(move |value| {
                    Message::Settings(id, Msg::SetTrackpadNaturalScroll(value))
                })
                .el(),
        ),
        setting_row(
            app,
            t("轻拍来点按", "Tap to click"),
            t("手指轻拍一下就是左键", "A light tap acts as a left click"),
            toggler(settings.trackpad_tap)
                .on_toggle(move |value| Message::Settings(id, Msg::SetTrackpadTap(value)))
                .el(),
        ),
        setting_row(
            app,
            t("两指点按 = 右键", "Two-finger click for secondary click"),
            t(
                "关掉后改成分区点击：右半边按下去是右键",
                "Turn off to use button areas: pressing the right half is a secondary click",
            ),
            toggler(settings.trackpad_clickfinger)
                .on_toggle(move |value| {
                    Message::Settings(id, Msg::SetTrackpadClickfinger(value))
                })
                .el(),
        ),
        setting_row(
            app,
            t("轻拍拖动", "Tap to drag"),
            t(
                "轻拍后手指不抬起就能拖，双击可锁定拖拽（libinput 没有真正的三指拖移）",
                "Tap and keep the finger down to drag; double-tap to lock (libinput has no real three-finger drag)",
            ),
            toggler(settings.trackpad_drag)
                .on_toggle(move |value| Message::Settings(id, Msg::SetTrackpadDrag(value)))
                .el(),
        ),
    ]);

    rows.push(aqua_ui::gap(0.0, 10.0));
    rows.push(setting_row(
        app,
        t("指针速度", "Tracking speed"),
        t(
            "往右更快；niri 的 accel-speed，-1 到 1",
            "Further right is faster; niri accel-speed, -1 to 1",
        ),
        slider(-1.0..=1.0, settings.trackpad_accel_speed, move |value| {
            Message::Settings(id, Msg::SetTrackpadSpeed(value))
        })
        .width(Length::Fixed(220.0))
        .el(),
    ));

    let mut profiles: Vec<Element<'_, Message>> = Vec::new();
    for (value, title) in [
        ("adaptive", t("自适应", "Adaptive")),
        ("flat", t("线性", "Flat")),
    ] {
        profiles.push(segmented(
            app,
            title,
            settings.trackpad_accel_profile == value,
            Message::Settings(id, Msg::SetTrackpadAccelProfile(value.to_string())),
        ));
    }
    rows.push(setting_row(
        app,
        t("加速度", "Acceleration"),
        t(
            "自适应用得越慢越精确；线性是位移和手指一一对应",
            "Adaptive gets more precise at slow speed; flat maps movement one-to-one",
        ),
        row(profiles).spacing(6.0).el(),
    ));

    column![
        card(
            app,
            t("触控板", "Trackpad"),
            Some(t(
                "改完立即写入 niri 的用户配置（~/.config/niri/config.kdl），niri 会自动重载；重启后保持。",
                "Changes are written to niri's user config (~/.config/niri/config.kdl) and niri reloads automatically; they survive a reboot.",
            )
            .to_string()),
            column(rows).spacing(10.0).el(),
        ),
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("手势", "Gestures"),
            None,
            column![
                gesture_row(app, t("三指左右滑", "Three-finger swipe"), t("在列之间移动", "Move between columns")),
                gesture_row(app, t("三指上下滑", "Three-finger up/down"), t("切换工作区", "Switch workspace")),
                gesture_row(app, t("四指上滑", "Four-finger up"), t("打开概览", "Open overview")),
                gesture_row(app, t("四指左右滑", "Four-finger swipe"), t("移动整列", "Move the column")),
            ]
            .spacing(4.0)
            .el(),
        ),
    ]
    .spacing(0.0)
    .el()
}

fn mouse(app: &App, id: u64) -> Element<'_, Message> {
    let settings = &app.settings;
    column![
        card(
            app,
            t("鼠标", "Mouse"),
            Some(t(
                "同样写进 niri 用户配置；只对真实鼠标生效，虚拟机里的 PS/2 指针可能不跟随。",
                "Also written to niri's user config; applies to real mice (a VM's PS/2 pointer may ignore it).",
            )
            .to_string()),
            column![
                setting_row(
                    app,
                    t("主按钮在右侧", "Primary mouse button on the right"),
                    t("左手使用：左键变成右键", "For left-handed use: the left button becomes secondary"),
                    toggler(settings.mouse_left_handed)
                        .on_toggle(move |value| {
                            Message::Settings(id, Msg::SetMouseLeftHanded(value))
                        })
                        .el(),
                ),
                setting_row(
                    app,
                    t("自然滚动", "Natural scrolling"),
                    t("滚轮方向和手指一致", "Scroll direction follows your fingers"),
                    toggler(settings.mouse_natural_scroll)
                        .on_toggle(move |value| {
                            Message::Settings(id, Msg::SetMouseNaturalScroll(value))
                        })
                        .el(),
                ),
                setting_row(
                    app,
                    t("指针速度", "Tracking speed"),
                    t("niri 的 accel-speed，-1 到 1", "niri accel-speed, -1 to 1"),
                    slider(-1.0..=1.0, settings.mouse_accel_speed, move |value| {
                        Message::Settings(id, Msg::SetMouseSpeed(value))
                    })
                    .width(Length::Fixed(220.0))
                    .el(),
                ),
            ]
            .spacing(12.0)
            .el(),
        ),
    ]
    .spacing(0.0)
    .el()
}

/// 两选一的小分段按钮（触控板加速度曲线用）。
fn segmented<'a>(
    app: &App,
    title: &'a str,
    selected: bool,
    message: Message,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let (bg, fg) = if selected {
        (aqua.palette.accent, aqua.palette.label_on_accent)
    } else {
        (aqua.palette.fill_secondary, aqua.palette.label)
    };
    mouse_area(
        container(label(title, TextStyle::Body, fg))
            .padding(Padding {
                top: 6.0,
                right: 12.0,
                bottom: 6.0,
                left: 12.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(bg)),
                border: iced::Border {
                    color: iced::Color::TRANSPARENT,
                    width: 0.0,
                    radius: 6.0.into(),
                },
                ..container::Style::default()
            }),
    )
    .on_press(message)
    .interaction(iced::mouse::Interaction::Pointer)
    .el()
}

fn gesture_row<'a>(
    app: &App,
    gesture: impl text::IntoFragment<'a>,
    action: impl text::IntoFragment<'a>,
) -> Element<'a, Message> {
    row![
        label(gesture, TextStyle::Body, app.aqua.palette.label),
        aqua_ui::gap(0.0, 0.0),
        container(label(
            action,
            TextStyle::Caption,
            app.aqua.palette.label_secondary
        ))
        .width(Length::Fill)
        .align_x(Alignment::End),
    ]
    .width(Length::Fill)
    .el()
}

/// 有没有触控板：由平台层扫输入设备名（Linux 读 procfs 的 input 表，
/// FreeBSD 走 evdev 的 EVIOCGNAME）。
///
/// 只用来在页面上说实话（「未检测到触控板」），不阻止写配置——
/// 用户可能正在给另一台机器准备设置。
fn touchpad_present() -> bool {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        aqua_platform::sysinfo::touchpad_present().unwrap_or(false)
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        false
    }
}

/// 辅助功能：目前落地的是「看得清、少晃眼」这一组——高对比度、降低透明度、
/// 减少动态效果与 Dock 放大。开关直接改 `config::Settings`，App 统一落盘并
/// 重算 `Aqua` 主题；不需要重启外壳。
fn accessibility(app: &App, id: u64) -> Element<'_, Message> {
    let aqua = app.aqua;

    column![
        card(
            app,
            t("视觉", "Vision"),
            Some(
                t(
                    "高对比度把正文、分隔线和控件描边拉到纯黑/纯白；降低透明度把菜单栏、菜单、浮层、卡片和 Dock 改成实底。",
                    "High contrast pushes text, separators and control borders to pure black/white; Reduce transparency makes the menu bar, menus, popovers, cards and Dock opaque.",
                )
                .to_string(),
            ),
            column![
                setting_row(
                    app,
                    t("高对比度", "Increase contrast"),
                    t(
                        "适合低视力或强光环境；选中色仍跟随强调色。",
                        "For low vision or bright rooms; selection still follows the accent color.",
                    ),
                    toggler(app.settings.high_contrast).on_toggle(move |value| {
                        Message::Settings(id, Msg::ToggleHighContrast(value))
                    }).el(),
                ),
                aqua_ui::gap(0.0, 8.0),
                setting_row(
                    app,
                    t("降低透明度", "Reduce transparency"),
                    t(
                        "关掉毛玻璃透底，文字和图标不再和壁纸混在一起。",
                        "Turns off translucent materials so text and icons no longer blend into the wallpaper.",
                    ),
                    toggler(app.settings.reduce_transparency).on_toggle(move |value| {
                        Message::Settings(id, Msg::ToggleReduceTransparency(value))
                    }).el(),
                ),
                aqua_ui::gap(0.0, 8.0),
                // 界面字号：先做「整体缩放」，读屏留给 VoiceOver 那一类。
                setting_row(
                    app,
                    t("界面字号", "Text size"),
                    t(
                        "按百分比放大整个界面的文字（70%–200%）；改完立刻生效。",
                        "Scales all interface text as a percentage (70%-200%); applies immediately.",
                    ),
                    row![
                        chip(app, "-", false, Message::Settings(
                            id,
                            Msg::SetTextScale(app.settings.text_scale.saturating_sub(10).max(70)),
                        )),
                        label(
                            format!("{}%", app.settings.text_scale),
                            TextStyle::Body,
                            app.aqua.palette.label,
                        ),
                        chip(app, "+", false, Message::Settings(
                            id,
                            Msg::SetTextScale(app.settings.text_scale.saturating_add(10).min(200)),
                        )),
                    ]
                    .spacing(8.0)
                    .align_y(Alignment::Center)
                    .el(),
                ),
            ]
            .spacing(0.0)
            .el(),
        ),
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("动效与放大", "Motion & Magnification"),
            Some(
                t(
                    "减少动态效果会停掉 Dock 弹跳、窗口落位等大幅动画；Dock 放大控制鼠标经过图标时的放大。",
                    "Reduce motion stops large animations such as Dock bounce and window settling; Dock magnification controls the hover zoom.",
                )
                .to_string(),
            ),
            column![
                setting_row(
                    app,
                    t("减少动态效果", "Reduce motion"),
                    t(
                        "对前庭敏感或远程桌面场景更友好。",
                        "Friendlier for vestibular sensitivity and remote sessions.",
                    ),
                    toggler(app.settings.reduce_motion).on_toggle(move |value| {
                        Message::Settings(id, Msg::ToggleReduceMotion(value))
                    }).el(),
                ),
                aqua_ui::gap(0.0, 8.0),
                setting_row(
                    app,
                    t("Dock 放大", "Dock magnification"),
                    t(
                        "鼠标经过 Dock 图标时放大；减少动态效果开启时保持静止。",
                        "Enlarges Dock icons on hover; stays still while Reduce motion is on.",
                    ),
                    toggler(app.settings.magnify).on_toggle(move |value| {
                        Message::Settings(id, Msg::ToggleMagnify(value))
                    }).el(),
                ),
            ]
            .spacing(0.0)
            .el(),
        ),
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("输入提示", "Input hints"),
            Some(
                t(
                    "外壳快捷键可在「键盘」页重录；真实窗口里的输入由 niri 与客户端处理，Caps Lock 等键盘行为目前跟随 XKB 默认。",
                    "Rebind shell shortcuts on the Keyboard page; input inside real windows is handled by niri and the client, and Caps Lock follows the XKB default.",
                )
                .to_string(),
            ),
            label(
                t(
                    "这一页只放已经真实生效的开关；屏幕阅读器与字体缩放还没有接入。",
                    "This page only exposes switches that actually work; screen reader and font scaling are not wired in yet.",
                ),
                TextStyle::Caption,
                aqua.palette.label_secondary,
            )
            .el(),
        ),
    ]
    .spacing(0.0)
    .el()
}

/// 「上次使用」的相对时间：隐私页要回答的是「最近谁动过摄像头」，
/// 精确到秒反而看不出远近。
fn used_text(last_used: u64) -> String {
    if last_used == 0 {
        return String::new();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(last_used);
    let seconds = now.saturating_sub(last_used);
    let text = match seconds {
        0..=59 => t("刚刚用过", "used just now").to_string(),
        60..=3599 => i18n::t_fmt(
            "{} 分钟前用过",
            "used {} min ago",
            &[(seconds / 60).to_string()],
        ),
        3600..=86_399 => i18n::t_fmt(
            "{} 小时前用过",
            "used {} h ago",
            &[(seconds / 3600).to_string()],
        ),
        _ => i18n::t_fmt(
            "{} 天前用过",
            "used {} d ago",
            &[(seconds / 86_400).to_string()],
        ),
    };
    format!(" · {text}")
}

/// 隐私：锁屏策略 + **真实的按应用授权列表**（portal `Access` 落盘的那张表）。
///
/// 以前这里只写「询问 / 询问 / 询问」——用户允许过的应用下次还会再问一遍，
/// 想收回授权也没有入口。现在列表直接来自 `permissions.json`，撤销即时生效。
fn privacy<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let empty = || aqua_ui::gap(0.0, 0.0).el();
    let chinese = i18n::lang() == Lang::Zh;

    let mut grants: Vec<Element<'a, Message>> = Vec::new();
    for entry in &model.permissions {
        let title = aqua_bridge::permissions::Store::display_title(entry, chinese);
        let state = if entry.allow {
            t("已允许", "Allowed")
        } else {
            t("已拒绝", "Denied")
        };
        let when = if entry.asked == 0 {
            String::new()
        } else {
            chrono::DateTime::from_timestamp(entry.asked as i64, 0)
                .map(|time| format!(" · {}", time.format("%Y-%m-%d %H:%M")))
                .unwrap_or_default()
        };
        let detail = format!(
            "{} · {state}{when}{}",
            entry.app_id,
            used_text(entry.last_used)
        );
        if !grants.is_empty() {
            grants.push(aqua_ui::gap(0.0, 8.0));
        }
        grants.push(setting_row(
            app,
            title,
            detail,
            action_button(
                app,
                t("撤销", "Revoke"),
                Message::Settings(
                    id,
                    Msg::RevokePermission(entry.app_id.clone(), entry.capability.clone()),
                ),
            ),
        ));
    }
    if grants.is_empty() {
        grants.push(label(
            t(
                "还没有应用请求过权限。应用第一次要摄像头、麦克风或录屏时会弹确认框，允许之后会出现在这里。",
                "No app has asked yet. The first time an app wants the camera, microphone or screen, you'll be asked; allowed apps show up here.",
            ),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        ));
    }

    // 说清楚门禁的边界：portal 拦得住「走 portal 的应用」，拦不住直接开设备
    // 的应用（内核层没有设备 ACL）。不写这句，用户会以为「已拒绝」是保险箱。
    grants.push(aqua_ui::gap(0.0, 6.0));
    grants.push(label(
        t(
            "门禁由 portal 执行：走 portal 的应用（浏览器、会议、录屏）会被拦。\
             绕过 portal 直接打开 /dev/video0 的应用不在拦截范围内，也不会出现在这个列表里。",
            "Enforcement happens in the portal: apps that go through it (browsers, \
             meetings, recording) are gated. Apps that open /dev/video0 directly are \
             not covered and will not appear here.",
        ),
        TextStyle::Footnote,
        aqua.palette.label_secondary,
    ));

    // 当前策略：把每一类已允许的应用数直接放在说明里，比四个静态「询问」有用。
    let allowed = |capability: &str| {
        model
            .permissions
            .iter()
            .filter(|entry| entry.capability == capability && entry.allow)
            .count()
    };
    let policy = |capability: &str, title: &str| {
        let count = allowed(capability);
        let detail = if count == 0 {
            t("询问", "Ask").to_string()
        } else {
            i18n::t_fmt(
                "已允许 {} 个应用",
                "Allowed for {} app(s)",
                &[count.to_string()],
            )
        };
        setting_row(app, title.to_string(), detail, empty())
    };

    let names = |apps: &[String]| {
        if apps.is_empty() {
            t(
                "有占用，但应用没有上报名称",
                "In use, but the app did not report a name",
            )
            .to_string()
        } else {
            apps.join("、")
        }
    };
    let capture = &app.bridge.capture;
    let mut capture_rows: Vec<Element<'a, Message>> = Vec::new();
    if capture.camera {
        capture_rows.push(setting_row(
            app,
            t("摄像头", "Camera"),
            names(&capture.camera_apps),
            empty(),
        ));
    }
    if capture.microphone {
        if !capture_rows.is_empty() {
            capture_rows.push(aqua_ui::gap(0.0, 8.0));
        }
        capture_rows.push(setting_row(
            app,
            t("麦克风", "Microphone"),
            names(&capture.microphone_apps),
            empty(),
        ));
    }
    if capture_rows.is_empty() {
        capture_rows.push(label(
            t(
                "当前没有应用在使用摄像头或麦克风；有应用开始采集时，菜单栏会出现橙点，这里会列出应用名。",
                "Nothing is using the camera or microphone. When an app starts capturing, an orange dot appears in the menu bar and the app name is listed here.",
            ),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        ));
    }

    column![
        card(
            app,
            t("锁屏", "Lock Screen"),
            Some(
                t(
                    "锁定后需要输入当前账户密码才能回到桌面；密码由系统 PAM 校验。",
                    "Requires the current account password to return to the desktop; verified by PAM.",
                )
                .to_string(),
            ),
            setting_row(
                app,
                t("锁屏 / 密码解锁", "Lock Screen / Password Unlock"),
                t("已开启", "On"),
                action_button(
                    app,
                    t("立即锁定", "Lock Now"),
                    Message::Ipc("lock".to_string()),
                ),
            ),
        ),
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("正在使用", "In Use"),
            Some(
                t(
                    "来自 PipeWire 的实时采集状态；应用名由应用自己上报，拿不到时如实说明。",
                    "Live capture state from PipeWire; app names come from the apps themselves and are reported honestly when unavailable.",
                )
                .to_string(),
            ),
            column(capture_rows).spacing(0.0).el(),
        ),
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("应用权限", "App Permissions"),
            Some(
                t(
                    "应用在 portal 里确认过的摄像头、麦克风、录屏、定位和开机自启会记在这里；撤销后它下次再要会重新询问。",
                    "Camera, microphone, screen, location and login-item grants confirmed through the portal are listed here; revoking makes the app ask again.",
                )
                .to_string(),
            ),
            column(grants).spacing(0.0).el(),
        ),
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("当前策略", "Current Policy"),
            Some(
                t(
                    "没有记录的应用按「询问」处理：每次请求都弹确认框。",
                    "Apps without a saved decision are asked every time.",
                )
                .to_string(),
            ),
            column![
                policy("microphone", t("麦克风", "Microphone")),
                aqua_ui::gap(0.0, 8.0),
                policy("camera", t("摄像头", "Camera")),
                aqua_ui::gap(0.0, 8.0),
                policy("screen", t("屏幕录制", "Screen Recording")),
                aqua_ui::gap(0.0, 8.0),
                policy("location", t("位置", "Location")),
                aqua_ui::gap(0.0, 8.0),
                policy("autostart", t("开机自启", "Open at Login")),
            ]
            .spacing(0.0)
            .el(),
        ),
    ]
    .spacing(0.0)
    .el()
}

/// 电池：电量只读，电源模式可切换，录屏入口也放在这里。
fn battery<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let status = match app.bridge.battery {
        Some(state) => {
            let charging = if state.charging {
                t("（正在充电）", " (charging)")
            } else {
                ""
            };
            format!("{}%{charging}", state.percent)
        }
        None => t("未检测到电池", "No battery detected").to_string(),
    };

    let modes = [
        (
            aqua_bridge::PowerMode::Performance,
            t("高性能", "Performance"),
            t("插电时优先性能", "Prefer performance while plugged in"),
        ),
        (
            aqua_bridge::PowerMode::Balanced,
            t("平衡", "Balanced"),
            t("性能与续航折中", "Balance performance and battery life"),
        ),
        (
            aqua_bridge::PowerMode::PowerSaver,
            t("节能", "Power Saver"),
            t("优先续航，降低性能", "Prefer battery life over performance"),
        ),
    ];
    let mode_rows: Vec<Element<'a, Message>> = modes
        .into_iter()
        .map(|(mode, title, detail)| {
            selectable_row(
                app,
                title.to_string(),
                detail.to_string(),
                app.bridge.power == mode,
                Message::Settings(id, Msg::SetPowerMode(mode)),
            )
        })
        .collect();

    column![
        card(
            app,
            t("电池", "Battery"),            Some(
                t(
                    "电量来自 UPower/内核电池节点；电源模式走 power-profiles-daemon。",
                    "Level comes from UPower/the kernel battery node; power modes go through power-profiles-daemon.",
                )
                .to_string(),
            ),
            column![
                setting_row(
                    app,
                    t("当前电量", "Charge"),
                    status,
                    aqua_ui::gap(0.0, 0.0).el(),
                ),
                aqua_ui::gap(0.0, 10.0),
                label(t("电源模式", "Power Mode"), TextStyle::Body, aqua.palette.label),
                aqua_ui::gap(0.0, 4.0),
                column(mode_rows).spacing(2.0).el(),
            ]
            .spacing(0.0)
            .el(),
        ),
        aqua_ui::gap(0.0, 12.0),
        // 没有录制后端（FreeBSD 无 gpu-screen-recorder）就不渲染入口。
        if aqua_platform::caps::caps().screen_record {
            record_card(app, model, id)
        } else {
            aqua_ui::gap(0.0, 0.0).el()
        },
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("节能", "Energy Saver"),
            Some(
                t(
                    "空闲压暗/锁屏/睡眠在「通用」页设置；这里不重复一份。",
                    "Idle dim/lock/suspend are configured in General; they are not duplicated here.",
                )
                .to_string(),
            ),
            setting_row(
                app,
                t("低电量提示", "Low Battery Warning"),
                if app.settings.low_battery_warn == 0 {
                    t("关闭", "Off").to_string()
                } else {
                    format!("{}%", app.settings.low_battery_warn)
                },
                low_battery_picker(app, id),
            ),
        ),
    ]
    .spacing(0.0)
    .el()
}

/// 录屏：状态 + 目标（整屏/显示器/窗口）+ 音频（无声/桌面/麦克风/设备）。
///
/// 目标与音频都在**开录前**选好，开始录制时随命令一起交给桥；录制中只读，
/// 免得「录到一半改设置」变成假闭环。
fn record_card<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let record = &app.bridge.record;
    let stopped = record.phase == aqua_bridge::RecordPhase::Stopped;

    let status = match record.phase {
        aqua_bridge::RecordPhase::Recording => i18n::t_fmt(
            "录制中 · {}",
            "Recording · {}",
            &[format_duration(record.duration_secs)],
        ),
        aqua_bridge::RecordPhase::Paused => i18n::t_fmt(
            "已暂停 · {}",
            "Paused · {}",
            &[format_duration(record.duration_secs)],
        ),
        aqua_bridge::RecordPhase::Stopped => {
            if record.available {
                t("就绪", "Ready").to_string()
            } else {
                t("缺少录屏后端", "No recorder backend").to_string()
            }
        }
    };

    let detail = record
        .summary
        .clone()
        .or_else(|| model.record_notice.clone())
        .or_else(|| record.error.clone())
        .or_else(|| record.output_path.clone())
        .unwrap_or_else(|| {
            t(
                "后端优先 gpu-screen-recorder / wl-screenrec，只有 wf-recorder 时不能暂停、也不能同时录麦克风。窗口按开始那一刻的矩形录，窗口之后移动不会跟着走。",
                "Prefers gpu-screen-recorder / wl-screenrec; wf-recorder cannot pause or mix the microphone. Window capture freezes the window rect at start.",
            )
            .to_string()
        });

    let actions: Element<'a, Message> = if stopped {
        action_button(
            app,
            t("开始录制", "Start Recording"),
            Message::Settings(id, Msg::ToggleRecording),
        )
    } else {
        row![
            action_button(
                app,
                if record.phase == aqua_bridge::RecordPhase::Paused {
                    t("继续", "Resume")
                } else {
                    t("暂停", "Pause")
                },
                Message::Settings(id, Msg::TogglePauseRecording),
            ),
            aqua_ui::gap(8.0, 0.0),
            action_button(
                app,
                t("停止", "Stop"),
                Message::Settings(id, Msg::ToggleRecording),
            ),
        ]
        .align_y(Alignment::Center)
        .el()
    };

    // ── 目标 ──────────────────────────────────────────────────────────────
    let target = model.record_target.as_str();
    let mut target_rows: Vec<Element<'a, Message>> = vec![selectable_row(
        app,
        t("整屏", "Whole screen").to_string(),
        t("所有显示器拼起来的画面", "All displays combined").to_string(),
        target == "screen",
        Message::Settings(id, Msg::RecordTargetChanged("screen".to_string())),
    )];
    for output in &app.niri.outputs {
        let value = format!("monitor:{}", output.name);
        target_rows.push(selectable_row(
            app,
            i18n::t_fmt("显示器 {}", "Display {}", &[output.name.clone()]),
            i18n::t_fmt(
                "{}×{} · 缩放 {}×",
                "{}×{} · scale {}×",
                &[
                    output.width.to_string(),
                    output.height.to_string(),
                    format!("{:.2}", output.scale),
                ],
            ),
            target == value,
            Message::Settings(id, Msg::RecordTargetChanged(value)),
        ));
    }
    target_rows.push(selectable_row(
        app,
        t("窗口…", "Window…").to_string(),
        t(
            "只录一扇真实窗口所在的那块矩形",
            "Record just the rectangle of one real window",
        )
        .to_string(),
        target.starts_with("window"),
        Message::Settings(id, Msg::RecordTargetChanged("window".to_string())),
    ));

    let window_row: Element<'a, Message> = if target.starts_with("window") {
        let picked_id = target
            .strip_prefix("window:")
            .and_then(|raw| raw.trim().parse::<u64>().ok());
        let picked = picked_id
            .and_then(|window_id| {
                app.niri
                    .windows
                    .iter()
                    .find(|window| window.id == window_id)
            })
            .map(|window| {
                if window.title.is_empty() {
                    format!("#{} · {}", window.id, window.app_id)
                } else {
                    format!("#{} · {}", window.id, window.title)
                }
            });
        let label_text = match picked {
            Some(name) => name,
            None => t(
                "未选择 · 开始录制时用前台窗口",
                "None · uses the focused window",
            )
            .to_string(),
        };
        setting_row(
            app,
            t("录哪一扇窗口", "Which window"),
            label_text,
            if model.record_picking {
                label(
                    t("点一扇窗口…", "Click a window…"),
                    TextStyle::Caption,
                    aqua.palette.label_secondary,
                )
                .el()
            } else {
                action_button(
                    app,
                    t("选择窗口…", "Pick window…"),
                    Message::Settings(id, Msg::RecordPickWindow),
                )
            },
        )
    } else {
        aqua_ui::gap(0.0, 0.0).el()
    };

    // ── 音频 ──────────────────────────────────────────────────────────────
    let audio = model.record_audio.as_str();
    let audio_rows: Vec<Element<'a, Message>> = [
        ("none", t("无声", "None"), t("只录画面", "Video only")),
        (
            "desktop",
            t("桌面声音", "Desktop audio"),
            t(
                "系统播放的声音（sink 的 monitor 源）",
                "What the system plays",
            ),
        ),
        (
            "mic",
            t("麦克风", "Microphone"),
            t("默认输入设备", "Default input device"),
        ),
        (
            "both",
            t("桌面 + 麦克风", "Desktop + Mic"),
            t(
                "wf-recorder 不支持，会明确报错",
                "Not supported by wf-recorder",
            ),
        ),
        (
            "device",
            t("指定设备…", "Specific device…"),
            t("从 PulseAudio 源里挑一个", "Pick a PulseAudio source"),
        ),
    ]
    .into_iter()
    .map(|(value, title, subtitle)| {
        selectable_row(
            app,
            title.to_string(),
            subtitle.to_string(),
            audio == value,
            Message::Settings(id, Msg::RecordAudioChanged(value.to_string())),
        )
    })
    .collect();

    let device_rows: Element<'a, Message> = if audio == "device" {
        let mut rows: Vec<Element<'a, Message>> = vec![selectable_row(
            app,
            t("默认输入", "Default input").to_string(),
            t("不指定源，交给后端", "Let the backend pick").to_string(),
            model.record_audio_device.is_empty(),
            Message::Settings(id, Msg::RecordAudioDeviceChanged(String::new())),
        )];
        if model.record_devices.is_empty() {
            rows.push(
                container(label(
                    t(
                        "读不到 PulseAudio 源（pactl 不可用或没有声卡）。",
                        "No PulseAudio sources (pactl missing or no sound card).",
                    ),
                    TextStyle::Caption,
                    aqua.palette.label_secondary,
                ))
                .padding(Padding {
                    top: 6.0,
                    right: 8.0,
                    bottom: 6.0,
                    left: 8.0,
                })
                .el(),
            );
        }
        for device in &model.record_devices {
            rows.push(selectable_row(
                app,
                device.label.clone(),
                device.id.clone(),
                model.record_audio_device == device.id,
                Message::Settings(id, Msg::RecordAudioDeviceChanged(device.id.clone())),
            ));
        }
        rows.push(
            container(
                row![
                    aqua_ui::gap(Length::Fill, Length::Shrink),
                    action_button(
                        app,
                        t("刷新设备", "Refresh devices"),
                        Message::Settings(id, Msg::RefreshRecordDevices),
                    ),
                ]
                .align_y(Alignment::Center),
            )
            .padding(Padding {
                top: 6.0,
                right: 0.0,
                bottom: 0.0,
                left: 0.0,
            })
            .el(),
        );
        column(rows).spacing(2.0).el()
    } else {
        aqua_ui::gap(0.0, 0.0).el()
    };

    let editable = stopped;

    let mut body: Vec<Element<'a, Message>> = vec![
        setting_row(app, t("录制状态", "Recording"), status, actions),
        aqua_ui::gap(0.0, 10.0),
        label(
            t("录制范围", "Capture"),
            TextStyle::Body,
            aqua.palette.label,
        ),
        aqua_ui::gap(0.0, 4.0),
        column(target_rows).spacing(2.0).el(),
        window_row,
        aqua_ui::gap(0.0, 10.0),
        label(t("音频", "Audio"), TextStyle::Body, aqua.palette.label),
        aqua_ui::gap(0.0, 4.0),
        column(audio_rows).spacing(2.0).el(),
        device_rows,
    ];
    if !editable {
        body.push(
            container(label(
                t(
                    "录制中改这里只影响下一段；当前这一段以状态行摘要为准。",
                    "Changes here apply to the next take; the status line shows what’s recording now.",
                ),
                TextStyle::Caption,
                aqua.palette.label_secondary,
            ))
            .padding(Padding {
                top: 8.0,
                right: 0.0,
                bottom: 0.0,
                left: 0.0,
            })
            .el(),
        );
    }

    card(
        app,
        t("屏幕录制", "Screen Recording"),
        Some(detail),
        column(body).spacing(0.0).el(),
    )
}

fn format_duration(seconds: u64) -> String {
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

fn general<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let dir = config::config_dir();

    let notes = model.notes;

    let reveal = mouse_area(
        container(label(
            t("在 Finder 中显示", "Show in Finder"),
            TextStyle::Body,
            aqua.palette.label,
        ))
        .padding(Padding {
            top: 6.0,
            right: 14.0,
            bottom: 6.0,
            left: 14.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
            border: iced::Border {
                color: iced::Color::TRANSPARENT,
                width: 0.0,
                radius: 6.0.into(),
            },
            ..container::Style::default()
        }),
    )
    .on_press(Message::Settings(id, Msg::RevealConfig));

    let reset = mouse_area(
        container(label(
            t("重置所有设置", "Reset all settings"),
            TextStyle::Body,
            aqua.palette.red,
        ))
        .padding(Padding {
            top: 6.0,
            right: 14.0,
            bottom: 6.0,
            left: 14.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
            border: iced::Border {
                color: iced::Color::TRANSPARENT,
                width: 0.0,
                radius: 6.0.into(),
            },
            ..container::Style::default()
        }),
    )
    .on_press(Message::Settings(id, Msg::Reset));

    column![
        account_card(app, model, id),
        aqua_ui::gap(0.0, 12.0),
        save_dirs_card(app, model, id),
        aqua_ui::gap(0.0, 12.0),
        autostart_card(app, model, id),
        aqua_ui::gap(0.0, 12.0),
        default_apps_card(app, model, id),
        aqua_ui::gap(0.0, 12.0),
        language_card(app, id),
        aqua_ui::gap(0.0, 12.0),
        idle_card(app, id),
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("设置与数据", "Settings & data"),
            Some(
                t(
                    "设置、便签和废纸篓都在这个目录里，换台机器可以直接带走。",
                    "Settings, notes and the trash all live in this folder; copy it to move machines.",
                )
                .to_string(),
            ),
            column![
                label(
                    dir.display().to_string(),
                    TextStyle::Footnote,
                    aqua.palette.label_secondary
                ),
                aqua_ui::gap(0.0, 6.0),
                label(
                    i18n::t_fmt(
                        "便签 {} 张",
                        "{} notes",
                        &[notes.to_string()],
                    ),
                    TextStyle::Footnote,
                    aqua.palette.label_secondary
                ),
                aqua_ui::gap(0.0, 10.0),
                row![reveal.el(), aqua_ui::gap(Length::Fill, Length::Shrink)]
                    .align_y(Alignment::Center),
            ]
            .spacing(0.0)
            .el(),
        ),
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("重置", "Reset"),
            Some(
                t(
                    "恢复浅色外观、蓝色强调色、默认壁纸与隐藏文件设置。不会删除便签和废纸篓。",
                    "Back to light appearance, blue accent, the default wallpaper and hidden files off. Notes and trash are kept.",
                )
                .to_string(),
            ),
            reset.el(),
        ),
    ]
    .spacing(0.0)
    .el()
}

fn software_update<'a>(app: &'a App, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let view = &app.update;

    // ── 版本 ────────────────────────────────────────────────────────────────
    let mut info: Vec<Element<'a, Message>> = vec![
        kv(
            app,
            t("当前版本", "Current version"),
            view.build.version.clone(),
        ),
        kv(
            app,
            t("构建时间", "Built"),
            if view.build.build_time.is_empty() {
                t("未知（不是打包镜像）", "Unknown (not a packaged image)").to_string()
            } else {
                view.build.build_time.clone()
            },
        ),
        kv(
            app,
            t("系统模式", "Storage"),
            match view.build.storage {
                crate::update::Storage::Persistent => t(
                    "状态盘持久（可更新）",
                    "State disk, persistent (updates allowed)",
                )
                .to_string(),
                crate::update::Storage::Volatile => t(
                    "无状态盘（内存盘，重启还原）",
                    "No state disk (RAM disk, resets on reboot)",
                )
                .to_string(),
                crate::update::Storage::Unknown => {
                    t("未知（不是 Aqua 会话）", "Unknown (not an Aqua session)").to_string()
                }
            },
        ),
        kv(
            app,
            t("版本来源", "Version source"),
            view.build.source.clone(),
        ),
    ];
    if let Some(history) = &view.history {
        info.push(kv(app, t("上次更新", "Last update"), history.clone()));
    }

    // ── 更新 ────────────────────────────────────────────────────────────────
    let mut actions: Vec<Element<'a, Message>> = Vec::new();
    let mut status_lines: Vec<Element<'a, Message>> = Vec::new();

    match &view.availability {
        crate::update::Availability::Unknown => {
            status_lines.push(label(
                t(
                    "还没有检查过。点「检查更新」去取一次清单。",
                    "Not checked yet. Press “Check for Updates”.",
                ),
                TextStyle::Body,
                aqua.palette.label_secondary,
            ));
        }
        crate::update::Availability::UpToDate => {
            status_lines.push(label(
                i18n::t_fmt(
                    "已是最新版本（{}）。",
                    "You’re up to date ({}).",
                    &[view.build.version.clone()],
                ),
                TextStyle::Body,
                aqua.palette.label_secondary,
            ));
        }
        crate::update::Availability::Failed(error) => {
            status_lines.push(label(
                format!("{}：{error}", t("检查失败", "Check failed")),
                TextStyle::Body,
                aqua.palette.red,
            ));
        }
        crate::update::Availability::Blocked(reason) => {
            status_lines.push(label(reason.clone(), TextStyle::Body, aqua.palette.red));
        }
        crate::update::Availability::Available(manifest) => {
            status_lines.push(label(
                i18n::t_fmt(
                    "有新版本 {}（{}）。",
                    "Version {} is available ({}).",
                    &[
                        manifest.version.clone(),
                        if manifest.released.is_empty() {
                            t("日期未知", "date unknown").to_string()
                        } else {
                            manifest.released.clone()
                        },
                    ],
                ),
                TextStyle::Body,
                aqua.palette.label,
            ));
            if !manifest.notes.is_empty() {
                status_lines.push(label(
                    manifest.notes.clone(),
                    TextStyle::Footnote,
                    aqua.palette.label_secondary,
                ));
            }
            if let Some(size) = manifest.rootfs_size {
                status_lines.push(label(
                    i18n::t_fmt(
                        "更新包 {}，装完会保留旧文件到 /var/lib/aqua/rollback。",
                        "Package {}, the old files are kept under /var/lib/aqua/rollback.",
                        &[crate::update::human_bytes(size)],
                    ),
                    TextStyle::Footnote,
                    aqua.palette.label_tertiary,
                ));
            } else if manifest.rootfs_url.is_none() {
                status_lines.push(label(
                    t(
                        "这一版只提供完整 ISO：下载后做成启动盘重装，不能在线覆盖。",
                        "This release only ships a full ISO: write it to a USB stick and reinstall.",
                    ),
                    TextStyle::Footnote,
                    aqua.palette.label_tertiary,
                ));
            }

            // 只有「盘上的包正好是这个版本」才给安装按钮：装了上一版的包，
            // 版本号对不上，用户只会以为更新没生效。
            // 正在下载/安装时一个按钮都不给，免得连点出来两个并发任务。
            let expected = crate::update::bundle_path(manifest);
            if view.busy() {
                // 进度行已经在下面画了，这里只留状态。
            } else if view.bundle.as_ref() == Some(&expected) {
                actions.push(action_button(
                    app,
                    t("安装并应用", "Install"),
                    Message::Settings(id, Msg::UpdateInstall),
                ));
            } else if manifest.rootfs_url.is_some() {
                actions.push(action_button(
                    app,
                    t("下载更新", "Download"),
                    Message::Settings(id, Msg::UpdateDownload),
                ));
            }
            // 没有状态盘时 `/` 是内存盘：写进去重启就没，装也白装。
            // 「未知」单独说清楚——读不到存储模式时不能冒充内存盘，
            // 否则用户会以为系统是只读的，其实只是没在 Aqua 会话里。
            if !view.build.storage.can_install() {
                actions.pop();
                status_lines.push(label(
                    match view.build.storage {
                        crate::update::Storage::Volatile => t(
                            "没有可用的 ext4 数据盘，系统跑在内存盘上，不能在线安装。可以下载 ISO 做成启动盘。",
                            "No usable ext4 data disk: the system runs from RAM, so in-place install is off. Download the ISO and make a USB stick instead.",
                        ),
                        _ => t(
                            "读不到存储模式（不是 Aqua 会话，或 /run/aqua/storage 缺失），不能判断能否在线安装。",
                            "Storage mode is unknown (not an Aqua session, or /run/aqua/storage is missing), so in-place install is unavailable.",
                        ),
                    },
                    TextStyle::Footnote,
                    aqua.palette.label_tertiary,
                ));
            }
        }
    }

    if !view.busy() {
        actions.insert(
            0,
            action_button(
                app,
                t("检查更新", "Check for Updates"),
                Message::Settings(id, Msg::UpdateCheck),
            ),
        );
    }

    if let Some(path) = &view.bundle {
        status_lines.push(label(
            i18n::t_fmt(
                "已下载：{}",
                "Downloaded: {}",
                &[path.display().to_string()],
            ),
            TextStyle::Footnote,
            aqua.palette.label_tertiary,
        ));
    }

    match view.phase {
        crate::update::Phase::Checking => status_lines.push(label(
            t("正在取更新清单…", "Fetching the update manifest…"),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        )),
        crate::update::Phase::Downloading => {
            let percent = view.progress_percent().unwrap_or(0.0);
            status_lines.push(label(
                i18n::t_fmt(
                    "下载中：{} / {}（{}%）",
                    "Downloading: {} / {} ({}%)",
                    &[
                        crate::update::human_bytes(view.received),
                        if view.total > 0 {
                            crate::update::human_bytes(view.total)
                        } else {
                            t("大小未知", "size unknown").to_string()
                        },
                        format!("{:.0}", percent * 100.0),
                    ],
                ),
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            ));
            status_lines.push(progress_bar(app, percent));
        }
        crate::update::Phase::Installing => status_lines.push(label(
            t(
                "正在安装（先备份、再覆盖，失败会自动撤回）…",
                "Installing (back up, then overwrite; a failure rolls back)…",
            ),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        )),
        crate::update::Phase::Idle => {}
    }

    if let Some(notice) = &view.notice {
        status_lines.push(label(
            notice.clone(),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        ));
    }

    // 回滚：只在真的装过一次、盘上还有备份时出现。
    let mut rollback_rows: Vec<Element<'a, Message>> = Vec::new();
    for point in view.rollback.iter().take(3) {
        rollback_rows.push(
            row![
                column![
                    label(
                        format!("{}（{} 个文件）", point.name, point.files),
                        TextStyle::Body,
                        aqua.palette.label,
                    ),
                    label(
                        point.path.display().to_string(),
                        TextStyle::Caption,
                        aqua.palette.label_tertiary,
                    ),
                ]
                .spacing(2.0)
                .width(Length::Fill),
                action_button(
                    app,
                    t("回滚", "Roll back"),
                    Message::Settings(id, Msg::UpdateRollback(point.name.clone())),
                ),
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .el(),
        );
    }
    if !rollback_rows.is_empty() {
        rollback_rows.insert(
            0,
            label(
                t("可回滚的版本", "Rollback points"),
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            )
            .el(),
        );
    }

    // ── 配置 ────────────────────────────────────────────────────────────────
    let auto = toggler(view.config.auto_check)
        .on_toggle(move |value| Message::Settings(id, Msg::ToggleAutoUpdate(value)));

    let channel = row![
        segmented(
            app,
            t("稳定版", "Stable"),
            view.config.channel == crate::update::Channel::Stable,
            Message::Settings(id, Msg::SetUpdateChannel(crate::update::Channel::Stable)),
        ),
        aqua_ui::gap(6.0, 0.0),
        segmented(
            app,
            t("测试版", "Beta"),
            view.config.channel == crate::update::Channel::Beta,
            Message::Settings(id, Msg::SetUpdateChannel(crate::update::Channel::Beta)),
        ),
    ]
    .align_y(Alignment::Center);

    let url = text_input(
        t(
            "manifest 地址（https://… 或本地路径）",
            "Manifest URL (https://… or a local path)",
        ),
        if view.url_draft.is_empty() {
            &view.config.manifest_url
        } else {
            &view.url_draft
        },
    )
    .on_input(move |value| Message::Settings(id, Msg::UpdateUrlDraft(value)))
    .size(13)
    .padding(Padding {
        top: 7.0,
        right: 9.0,
        bottom: 7.0,
        left: 9.0,
    })
    .width(Length::Fill)
    .style(move |_theme: &iced::Theme, _status| text_input::Style {
        background: iced::Background::Color(aqua.palette.fill_secondary),
        border: iced::Border {
            color: aqua.palette.separator,
            width: 1.0,
            radius: 6.0.into(),
        },
        placeholder: aqua.palette.label_secondary,
        value: aqua.palette.label,
        selection: aqua.palette.accent.scale_alpha(0.35),
    });

    let mirror = text_input(
        t(
            "镜像前缀，留空 = 直连（如 https://ghfast.top/）",
            "Mirror prefix, empty = direct (e.g. https://ghfast.top/)",
        ),
        &view.mirror_draft,
    )
    .on_input(move |value| Message::Settings(id, Msg::UpdateMirrorDraft(value)))
    .size(13)
    .padding(Padding {
        top: 7.0,
        right: 9.0,
        bottom: 7.0,
        left: 9.0,
    })
    .width(Length::Fill)
    .style(move |_theme: &iced::Theme, _status| text_input::Style {
        background: iced::Background::Color(aqua.palette.fill_secondary),
        border: iced::Border {
            color: aqua.palette.separator,
            width: 1.0,
            radius: 6.0.into(),
        },
        placeholder: aqua.palette.label_secondary,
        value: aqua.palette.label,
        selection: aqua.palette.accent.scale_alpha(0.35),
    });

    let last_check = if view.config.last_check > 0 {
        chrono::DateTime::from_timestamp(view.config.last_check, 0)
            .map(|time| {
                time.with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M")
                    .to_string()
            })
            .unwrap_or_else(|| t("未知", "unknown").to_string())
    } else {
        t("从未", "never").to_string()
    };

    // ── 应用 ────────────────────────────────────────────────────────────────
    let mut app_rows: Vec<Element<'a, Message>> = Vec::new();
    for path in &view.candidates {
        let kind = match crate::update::detect_kind(path) {
            Some(crate::update::AppKind::Deb) => ".deb",
            Some(crate::update::AppKind::AppImage) => "AppImage",
            None => "",
        };
        app_rows.push(
            row![
                column![
                    label(
                        path.file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_default(),
                        TextStyle::Body,
                        aqua.palette.label,
                    ),
                    label(
                        format!("{kind}  {}", path.display()),
                        TextStyle::Caption,
                        aqua.palette.label_tertiary,
                    ),
                ]
                .spacing(2.0)
                .width(Length::Fill),
                action_button(
                    app,
                    t("安装", "Install"),
                    Message::Settings(id, Msg::InstallPackage(path.clone())),
                ),
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .el(),
        );
    }
    if view.candidates.is_empty() {
        app_rows.push(label(
            t(
                "把 .deb 或 .AppImage 放进「下载」或桌面，这里会列出来。",
                "Put a .deb or .AppImage in Downloads or on the Desktop and it shows up here.",
            ),
            TextStyle::Footnote,
            aqua.palette.label_tertiary,
        ));
    }

    let mut installed_rows: Vec<Element<'a, Message>> = Vec::new();
    for installed in &view.apps {
        installed_rows.push(
            row![
                column![
                    label(
                        format!(
                            "{}  ·  {}",
                            installed.name,
                            match installed.kind {
                                crate::update::AppKind::Deb => "deb",
                                crate::update::AppKind::AppImage => "AppImage",
                            }
                        ),
                        TextStyle::Body,
                        aqua.palette.label,
                    ),
                    label(
                        format!("{}  {}", installed.installed_at, installed.path.display()),
                        TextStyle::Caption,
                        aqua.palette.label_tertiary,
                    ),
                ]
                .spacing(2.0)
                .width(Length::Fill),
                action_button(
                    app,
                    t("卸载", "Uninstall"),
                    Message::Settings(id, Msg::UninstallApp(installed.clone())),
                ),
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .el(),
        );
    }
    if installed_rows.is_empty() {
        installed_rows.push(label(
            t(
                "还没有通过这里装过应用。",
                "No apps installed from here yet.",
            ),
            TextStyle::Footnote,
            aqua.palette.label_tertiary,
        ));
    }

    let refresh = action_button(
        app,
        t("刷新列表", "Refresh"),
        Message::Settings(id, Msg::RefreshUpdate),
    );

    column![
        card(
            app,
            t("版本", "Version"),
            Some(
                t(
                    "版本号来自 /etc/aqua-build（打包时写），不是编译期常量。",
                    "The version comes from /etc/aqua-build at build time, not a compile-time constant.",
                )
                .to_string(),
            ),
            column(info).spacing(6.0).el(),
        ),
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("系统更新", "System Update"),
            Some(
                t(
                    "更新包覆盖 Aqua 自己的系统文件，装之前逐文件备份，失败自动撤回。",
                    "The package replaces Aqua’s own system files, backing up each one first and rolling back on failure.",
                )
                .to_string(),
            ),
            column![
                column(status_lines).spacing(6.0),
                aqua_ui::gap(0.0, 10.0),
                row(actions).spacing(8.0).align_y(Alignment::Center),
                if rollback_rows.is_empty() {
                    aqua_ui::gap(0.0, 0.0)
                } else {
                    aqua_ui::gap(0.0, 10.0)
                },
                column(rollback_rows).spacing(6.0),
            ]
            .spacing(0.0)
            .el(),
        ),
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("更新设置", "Update Settings"),
            Some(
                t(
                    "自动检查每小时最多一次，失败不弹窗；服务器地址留空 = 不检查。",
                    "Automatic checks run at most once an hour and never pop up on failure; an empty URL means no checks.",
                )
                .to_string(),
            ),
            column![
                setting_row(
                    app,
                    t("自动检查更新", "Check for Updates Automatically"),
                    if view.config.auto_check {
                        t("开机后每天检查一次", "Once a day after login")
                    } else {
                        t("关闭", "Off")
                    },
                    auto.el(),
                ),
                aqua_ui::gap(0.0, 10.0),
                setting_row(
                    app,
                    t("通道", "Channel"),
                    t("稳定版只收稳定版清单", "Stable only accepts stable manifests"),
                    channel.el(),
                ),
                aqua_ui::gap(0.0, 10.0),
                label(
                    t("更新服务器", "Update server"),
                    TextStyle::Footnote,
                    aqua.palette.label_secondary,
                ),
                aqua_ui::gap(0.0, 4.0),
                row![
                    url,
                    aqua_ui::gap(8.0, 0.0),
                    action_button(
                        app,
                        t("保存", "Save"),
                        Message::Settings(id, Msg::SaveUpdateConfig),
                    ),
                ]
                .align_y(Alignment::Center)
                .width(Length::Fill),
                aqua_ui::gap(0.0, 8.0),
                label(
                    t("镜像前缀", "Mirror prefix"),
                    TextStyle::Footnote,
                    aqua.palette.label_secondary,
                ),
                aqua_ui::gap(0.0, 4.0),
                mirror,
                aqua_ui::gap(0.0, 6.0),
                label(
                    i18n::t_fmt(
                        "上次检查：{}",
                        "Last check: {}",
                        &[last_check],
                    ),
                    TextStyle::Footnote,
                    aqua.palette.label_tertiary,
                ),
            ]
            .spacing(0.0)
            .el(),
        ),
        aqua_ui::gap(0.0, 12.0),
        card(
            app,
            t("应用", "Apps"),
            Some(
                t(
                    ".deb 走 apt（会解依赖），AppImage 复制到 ~/.local/bin 并生成启动项；卸载只动这里装过的东西。",
                    ".deb goes through apt (dependencies resolved); AppImage is copied to ~/.local/bin with a launcher. Uninstall only touches what was installed here.",
                )
                .to_string(),
            ),
            column![
                row![
                    label(
                        t("可安装的包", "Ready to install"),
                        TextStyle::Footnote,
                        aqua.palette.label_secondary,
                    ),
                    aqua_ui::gap(Length::Fill, Length::Shrink),
                    refresh,
                ]
                .align_y(Alignment::Center)
                .width(Length::Fill),
                aqua_ui::gap(0.0, 6.0),
                column(app_rows).spacing(6.0),
                aqua_ui::gap(0.0, 12.0),
                label(
                    t("从这里装过的应用", "Installed from here"),
                    TextStyle::Footnote,
                    aqua.palette.label_secondary,
                ),
                aqua_ui::gap(0.0, 6.0),
                column(installed_rows).spacing(6.0),
            ]
            .spacing(0.0)
            .el(),
        ),
    ]
    .spacing(0.0)
    .el()
}

/// 一条细进度条：底轨 + 按百分比定宽的前景。宽度写死 220，
/// 设置页正文本来就窄，铺满反而怪。
fn progress_bar(app: &App, percent: f32) -> Element<'_, Message> {
    let aqua = app.aqua;
    let filled = 220.0 * percent.clamp(0.0, 1.0);
    container(
        container(aqua_ui::gap(Length::Fixed(filled), Length::Fixed(6.0)))
            .height(Length::Fixed(6.0))
            .width(Length::Fixed(filled))
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.accent)),
                border: iced::Border {
                    color: iced::Color::TRANSPARENT,
                    width: 0.0,
                    radius: 3.0.into(),
                },
                ..container::Style::default()
            }),
    )
    .width(Length::Fixed(220.0))
    .height(Length::Fixed(6.0))
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
        border: iced::Border {
            color: iced::Color::TRANSPARENT,
            width: 0.0,
            radius: 3.0.into(),
        },
        ..container::Style::default()
    })
    .el()
}

fn account_card<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let account = &app.settings.account;
    let password_set = account.lock_password;

    let field_style = move |_theme: &iced::Theme, _status| text_input::Style {
        background: iced::Background::Color(aqua.palette.fill_secondary),
        border: iced::Border {
            color: aqua.palette.separator,
            width: 1.0,
            radius: 6.0.into(),
        },
        placeholder: aqua.palette.label_secondary,
        value: aqua.palette.label,
        selection: aqua.palette.accent.scale_alpha(0.35),
    };

    let display = text_input(
        t("显示名（留空 = 登录名）", "Display name (empty = username)"),
        &model.display_name,
    )
    .on_input(move |value| Message::Settings(id, Msg::SetDisplayDraft(value)))
    .size(13)
    .padding(Padding {
        top: 7.0,
        right: 9.0,
        bottom: 7.0,
        left: 9.0,
    })
    .width(Length::Fill)
    .style(field_style);

    let save_display = mouse_area(
        container(label(
            t("保存", "Save"),
            TextStyle::Body,
            aqua.palette.label_on_accent,
        ))
        .padding(Padding {
            top: 7.0,
            right: 14.0,
            bottom: 7.0,
            left: 14.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.accent)),
            border: iced::Border {
                color: iced::Color::TRANSPARENT,
                width: 0.0,
                radius: 6.0.into(),
            },
            ..container::Style::default()
        }),
    )
    .on_press(Message::Settings(id, Msg::SaveDisplayName))
    .interaction(iced::mouse::Interaction::Pointer);

    let password_field = move |placeholder: &'a str, value: &'a str, msg: fn(String) -> Msg| {
        text_input(placeholder, value)
            .on_input(move |text| Message::Settings(id, msg(text)))
            .secure(true)
            .size(13)
            .padding(Padding {
                top: 7.0,
                right: 9.0,
                bottom: 7.0,
                left: 9.0,
            })
            .width(Length::Fill)
            .style(field_style)
    };

    let current = password_field(
        t("当前密码", "Current password"),
        &model.pwd_current,
        Msg::PwdCurrent,
    );
    let new = password_field(t("新密码", "New password"), &model.pwd_new, Msg::PwdNew);
    let confirm = password_field(
        t("再输入一次新密码", "Repeat new password"),
        &model.pwd_confirm,
        Msg::PwdConfirm,
    );

    let apply = mouse_area(
        container(label(
            if model.pwd_busy {
                t("提交中…", "Applying…")
            } else {
                t("更改密码", "Change password")
            },
            TextStyle::BodyEmphasized,
            aqua.palette.label,
        ))
        .padding(Padding {
            top: 7.0,
            right: 14.0,
            bottom: 7.0,
            left: 14.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
            border: iced::Border {
                color: aqua.palette.separator,
                width: 1.0,
                radius: 6.0.into(),
            },
            ..container::Style::default()
        }),
    )
    .on_press(Message::Settings(id, Msg::ApplyPassword))
    .interaction(iced::mouse::Interaction::Pointer);

    // 账户/密码状态用普通信息行：右侧没有控件，不必走 setting_row
    //（那会留出一列空白，看起来像少画了一个开关）。
    let info_row = |title: &'a str, value: String| -> Element<'a, Message> {
        row![
            label(title, TextStyle::Body, aqua.palette.label),
            aqua_ui::gap(Length::Fill, Length::Shrink),
            label(value, TextStyle::Body, aqua.palette.label_secondary),
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .el()
    };

    let mut content = column![
        info_row(
            t("账户", "Account"),
            format!("{}（{}）", account.name(), account.login),
        ),
        aqua_ui::gap(0.0, 10.0),
        label(
            t("显示名", "Display name"),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        ),
        aqua_ui::gap(0.0, 4.0),
        row![display, aqua_ui::gap(8.0, 0.0), save_display.el()]
            .align_y(Alignment::Center)
            .width(Length::Fill),
        aqua_ui::gap(0.0, 12.0),
        info_row(
            t("锁屏密码", "Lock password"),
            if password_set {
                t("已设置", "Set").to_string()
            } else {
                t("未设置", "Not set").to_string()
            },
        ),
    ]
    .spacing(0.0);

    if !password_set {
        // 跳过密码不是一个「小差别」：锁屏入口会整个置灰，必须在这里说清。
        content = content.push(aqua_ui::gap(0.0, 6.0)).push(label(
            t(
                "未设置锁屏密码：自动锁屏与菜单里的「锁定屏幕」都不可用。设置密码后会恢复。",
                "No lock password: auto-lock and Lock Screen are unavailable until you set one.",
            ),
            TextStyle::Footnote,
            aqua.palette.red,
        ));
    }

    content = content
        .push(aqua_ui::gap(0.0, 12.0))
        .push(label(
            t("更改锁屏密码", "Change lock password"),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        ))
        .push(aqua_ui::gap(0.0, 4.0))
        .push(current.el())
        .push(aqua_ui::gap(0.0, 6.0))
        .push(new.el())
        .push(aqua_ui::gap(0.0, 6.0))
        .push(confirm.el())
        .push(aqua_ui::gap(0.0, 8.0))
        .push(
            row![apply.el(), aqua_ui::gap(Length::Fill, Length::Shrink)]
                .align_y(Alignment::Center)
                .el(),
        );

    if let Some(notice) = &model.pwd_notice {
        content = content.push(aqua_ui::gap(0.0, 6.0)).push(label(
            notice.clone(),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        ));
    }

    card(
        app,
        t("账户", "Account"),
        Some(
            t(
                "锁屏页与菜单栏显示的名字；密码通过 PAM 写回当前账户。",
                "The name shown on the lock screen and menu bar. Passwords are written via PAM.",
            )
            .to_string(),
        ),
        content.el(),
    )
}

fn idle_card<'a>(app: &App, id: u64) -> Element<'a, Message> {
    let dim = idle_row(
        app,
        id,
        t("空闲压暗", "Dim after"),
        app.settings.idle_dim,
        Msg::SetIdleDim(app.settings.idle_dim.saturating_sub(60)),
        Msg::SetIdleDim((app.settings.idle_dim + 60).min(3600)),
    );
    let lock = idle_row(
        app,
        id,
        t("自动锁屏", "Lock after"),
        app.settings.idle_lock,
        Msg::SetIdleLock(app.settings.idle_lock.saturating_sub(60)),
        Msg::SetIdleLock((app.settings.idle_lock + 60).min(7200)),
    );
    let suspend = idle_row(
        app,
        id,
        t("自动睡眠", "Sleep after"),
        app.settings.idle_suspend,
        Msg::SetIdleSuspend(app.settings.idle_suspend.saturating_sub(60)),
        Msg::SetIdleSuspend((app.settings.idle_suspend + 60).min(14400)),
    );

    // 防休眠是一个「立刻生效」的会话开关：它不改变上面三个阈值，
    // 只在开着时把它们整体停用，所以放在同一张卡的最上面。
    let caffeine = toggler(app.caffeine)
        .on_toggle(move |value| Message::Settings(id, Msg::ToggleCaffeine(value)));

    card(
        app,
        t("空闲与锁屏", "Idle & Lock Screen"),
        Some(
            t(
                "无操作多久压暗、锁屏或睡眠；0 表示关闭。改完立刻生效。",
                "How long before dimming, locking or sleeping; 0 turns it off. Changes apply immediately.",
            )
            .to_string(),
        ),
        column![
            setting_row(
                app,
                t("防止休眠", "Prevent Sleep"),
                if app.caffeine {
                    t("已开启", "On")
                } else {
                    t("已关闭", "Off")
                },
                caffeine.el(),
            ),
            aqua_ui::gap(0.0, 10.0),
            dim,
            aqua_ui::gap(0.0, 8.0),
            lock,
            aqua_ui::gap(0.0, 8.0),
            suspend
        ]
        .spacing(0.0)
        .el(),
    )
}

fn idle_row<'a>(
    app: &App,
    id: u64,
    title: &'a str,
    value: u32,
    minus: Msg,
    plus: Msg,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let text = if value == 0 {
        t("关闭", "Off").to_string()
    } else if value % 60 == 0 {
        i18n::t_fmt("{} 分钟", "{} min", &[(value / 60).to_string()])
    } else {
        i18n::t_fmt("{} 秒", "{} s", &[value.to_string()])
    };

    let step = |sign: &'static str, message: Msg| {
        mouse_area(
            container(label(sign, TextStyle::Body, aqua.palette.label))
                .width(Length::Fixed(26.0))
                .height(Length::Fixed(24.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .style(move |_theme| container::Style {
                    background: Some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
                    border: iced::Border {
                        color: iced::Color::TRANSPARENT,
                        width: 0.0,
                        radius: 6.0.into(),
                    },
                    ..container::Style::default()
                }),
        )
        .on_press(Message::Settings(id, message))
        .interaction(iced::mouse::Interaction::Pointer)
        .el()
    };

    row![
        label(title, TextStyle::Body, aqua.palette.label),
        aqua_ui::gap(Length::Fill, Length::Shrink),
        step("−", minus),
        container(label(text, TextStyle::Body, aqua.palette.label_secondary))
            .width(Length::Fixed(78.0))
            .align_x(Alignment::Center),
        step("+", plus),
    ]
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .el()
}

/// 低电量阈值：0 / 10 / 20 / 30 / 40 五档，点一下立刻生效。
fn low_battery_picker<'a>(app: &App, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let current = app.settings.low_battery_warn;
    let mut buttons: Vec<Element<'a, Message>> = Vec::with_capacity(5);
    for percent in [0u32, 10, 20, 30, 40] {
        let selected = current == percent;
        let text = if percent == 0 {
            t("关闭", "Off").to_string()
        } else {
            format!("{percent}%")
        };
        buttons.push(
            mouse_area(
                container(label(
                    text,
                    TextStyle::Body,
                    if selected {
                        aqua.palette.label
                    } else {
                        aqua.palette.label_secondary
                    },
                ))
                .width(Length::Fill)
                .padding(Padding {
                    top: 6.0,
                    right: 10.0,
                    bottom: 6.0,
                    left: 10.0,
                })
                .style(move |_theme| container::Style {
                    background: Some(aqua_ui::glass::solid(if selected {
                        aqua.palette.fill_secondary
                    } else {
                        iced::Color::TRANSPARENT
                    })),
                    border: iced::Border {
                        color: if selected {
                            aqua.palette.accent
                        } else {
                            aqua.palette.separator
                        },
                        width: 1.0,
                        radius: 6.0.into(),
                    },
                    ..container::Style::default()
                }),
            )
            .on_press(Message::Settings(id, Msg::SetLowBatteryWarn(percent)))
            .interaction(iced::mouse::Interaction::Pointer)
            .el(),
        );
    }
    row(buttons).spacing(6.0).width(Length::Fixed(320.0)).el()
}

/// 「语言」那张卡片：两个按钮，点了立刻换文案（不重启）。
/// 保存位置（14.3）：截图与录屏不再写死目录。
fn save_dirs_card<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let field_style = move |_theme: &iced::Theme, _status| text_input::Style {
        background: iced::Background::Color(aqua.palette.fill_secondary),
        border: iced::Border {
            color: aqua.palette.separator,
            width: 1.0,
            radius: 6.0.into(),
        },
        placeholder: aqua.palette.label_secondary,
        value: aqua.palette.label,
        selection: aqua.palette.accent.scale_alpha(0.35),
    };

    let input = |placeholder: &'a str, value: &'a str, msg: fn(String) -> Msg| {
        text_input(placeholder, value)
            .on_input(move |text| Message::Settings(id, msg(text)))
            .size(13)
            .padding(Padding {
                top: 7.0,
                right: 9.0,
                bottom: 7.0,
                left: 9.0,
            })
            .width(Length::Fill)
            .style(field_style)
    };

    let screenshot = input(
        t(
            "截图：留空 = ~/Pictures/Screenshots",
            "Screenshots: empty = ~/Pictures/Screenshots",
        ),
        &model.screenshot_dir,
        Msg::ScreenshotDir,
    );
    let recording = input(
        t("录屏：留空 = ~/Videos", "Recordings: empty = ~/Videos"),
        &model.recording_dir,
        Msg::RecordingDir,
    );

    let save = mouse_area(
        container(label(
            t("保存位置", "Save locations"),
            TextStyle::Body,
            aqua.palette.label_on_accent,
        ))
        .padding(Padding {
            top: 7.0,
            right: 14.0,
            bottom: 7.0,
            left: 14.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.accent)),
            border: iced::Border {
                color: iced::Color::TRANSPARENT,
                width: 0.0,
                radius: 6.0.into(),
            },
            ..container::Style::default()
        }),
    )
    .on_press(Message::Settings(id, Msg::SaveSaveDirs))
    .interaction(iced::mouse::Interaction::Pointer);

    let mut content = column![screenshot, recording]
        .spacing(8.0)
        .width(Length::Fill);
    if let Some(notice) = &model.save_dirs_notice {
        content = content.push(label(
            notice.as_str(),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        ));
    }
    content = content.push(save.el());

    card(
        app,
        t("保存位置", "Save locations"),
        Some(
            t(
                "截图和录屏默认落在 ~/Pictures/Screenshots 与 ~/Videos；填绝对路径或 ~/ 开头可以改。",
                "Screenshots and recordings default to ~/Pictures/Screenshots and ~/Videos; use an absolute or ~/ path to change them.",
            )
            .to_string(),
        ),
        content.el(),
    )
}

/// 登录项（22）：列出 autostart 目录，开关写 `Hidden=true` 覆盖。
fn autostart_card<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let mut rows: Vec<Element<'a, Message>> = Vec::new();

    if model.autostart.is_empty() {
        rows.push(
            label(
                t(
                    "还没有登录项。应用通过 portal 申请「开机自启」，或把 .desktop 放进 ~/.config/autostart。",
                    "No login items yet. Apps register through the portal, or drop a .desktop into ~/.config/autostart.",
                ),
                TextStyle::Footnote,
                aqua.palette.label_tertiary,
            )
            .el(),
        );
    }

    for entry in &model.autostart {
        let switch = toggler(entry.enabled).on_toggle({
            let file = entry.id.clone();
            move |value| Message::Settings(id, Msg::ToggleAutostart(file.clone(), value))
        });

        let control: Element<'a, Message> = if entry.user_owned {
            let remove = mouse_area(
                container(label(
                    t("移除", "Remove"),
                    TextStyle::Footnote,
                    aqua.palette.red,
                ))
                .padding(Padding {
                    top: 4.0,
                    right: 8.0,
                    bottom: 4.0,
                    left: 8.0,
                }),
            )
            .on_press(Message::Settings(
                id,
                Msg::RemoveAutostart(entry.id.clone()),
            ))
            .interaction(iced::mouse::Interaction::Pointer);
            row![switch.el(), aqua_ui::gap(8.0, 0.0), remove.el()]
                .align_y(Alignment::Center)
                .el()
        } else {
            switch.el()
        };

        if !rows.is_empty() {
            rows.push(aqua_ui::gap(0.0, 8.0));
        }
        rows.push(setting_row(
            app,
            entry.name.clone(),
            entry.command().to_string(),
            control,
        ));
    }

    if let Some(notice) = &model.autostart_notice {
        rows.push(aqua_ui::gap(0.0, 8.0));
        rows.push(
            label(
                notice.as_str(),
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            )
            .el(),
        );
    }

    card(
        app,
        t("登录项", "Login items"),
        Some(
            t(
                "登录后自动打开的应用。关掉的项会在 ~/.config/autostart 里留一个 Hidden=true 的覆盖，系统文件不动。",
                "Apps that start after login. Turning one off writes a Hidden=true override in ~/.config/autostart; the system file stays untouched.",
            )
            .to_string(),
        ),
        column(rows).width(Length::Fill).el(),
    )
}

fn default_apps_card<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let mut rows: Vec<Element<'a, Message>> = Vec::new();

    if let Some(index) = model.default_app_pick {
        let Some(category) = crate::default_apps::CATEGORIES.get(index) else {
            rows.push(
                label(
                    t("这个类别不存在。", "That category does not exist."),
                    TextStyle::Footnote,
                    aqua.palette.red,
                )
                .el(),
            );
            return card(
                app,
                t("默认应用", "Default apps"),
                None,
                column(rows).width(Length::Fill).el(),
            );
        };

        rows.push(action_button(
            app,
            t("← 返回类别", "← Back to categories"),
            Message::Settings(id, Msg::CloseDefaultPicker),
        ));
        rows.push(aqua_ui::gap(0.0, 4.0));
        rows.push(
            label(
                format!(
                    "{}：{}",
                    t(category.zh, category.en),
                    t(
                        "选一个应用，双击该类文件时用它打开。",
                        "Pick the app used when opening this kind of file."
                    )
                ),
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            )
            .el(),
        );

        rows.push(selectable_row(
            app,
            t("系统默认", "System default").to_string(),
            t(
                "删掉这一类在 mimeapps.list 里的绑定",
                "Remove this category from mimeapps.list",
            )
            .to_string(),
            crate::default_apps::desktop_for(category, &model.defaults).is_none(),
            Message::Settings(id, Msg::ChooseDefaultApp(String::new())),
        ));

        if app.bridge.apps.is_empty() {
            rows.push(
                label(
                    t(
                        "应用索引还没连上：等桥接启动后再试，或先用系统默认。",
                        "The app index is offline; wait for the bridge or keep the system default.",
                    ),
                    TextStyle::Footnote,
                    aqua.palette.label_tertiary,
                )
                .el(),
            );
        }

        let current = crate::default_apps::desktop_for(category, &model.defaults);
        for entry in &app.bridge.apps {
            rows.push(selectable_row(
                app,
                entry.name.clone(),
                entry.id.clone(),
                current.as_deref() == Some(entry.id.as_str()),
                Message::Settings(id, Msg::ChooseDefaultApp(entry.id.clone())),
            ));
        }
    } else {
        for (index, category) in crate::default_apps::CATEGORIES.iter().enumerate() {
            let current = crate::default_apps::desktop_for(category, &model.defaults);
            let name = current
                .as_deref()
                .map(|desktop_id| {
                    app.bridge
                        .apps
                        .iter()
                        .find(|entry| entry.id == desktop_id)
                        .map(|entry| entry.name.clone())
                        .unwrap_or_else(|| desktop_id.to_string())
                })
                .unwrap_or_else(|| t("系统默认", "System default").to_string());

            rows.push(setting_row(
                app,
                t(category.zh, category.en),
                name,
                action_button(
                    app,
                    t("更改…", "Change…"),
                    Message::Settings(id, Msg::PickDefaultApp(index)),
                ),
            ));
            if index + 1 < crate::default_apps::CATEGORIES.len() {
                rows.push(aqua_ui::gap(0.0, 6.0));
            }
        }
    }

    if let Some(notice) = &model.default_apps_notice {
        rows.push(aqua_ui::gap(0.0, 8.0));
        rows.push(
            label(
                notice.as_str(),
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            )
            .el(),
        );
    }

    card(
        app,
        t("默认应用", "Default apps"),
        Some(
            t(
                "按类别写入 ~/.config/mimeapps.list；改完可以用 xdg-mime query default 验证。",
                "Writes category defaults to ~/.config/mimeapps.list; verify with xdg-mime query default.",
            )
            .to_string(),
        ),
        column(rows).width(Length::Fill).el(),
    )
}

fn language_card<'a>(app: &App, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let current = app.settings.language;

    let mut buttons: Vec<Element<'a, Message>> = Vec::with_capacity(Lang::ALL.len());
    for lang in Lang::ALL {
        let selected = current == lang;
        buttons.push(
            mouse_area(
                container(label(
                    lang.label(),
                    TextStyle::Body,
                    if selected {
                        aqua.palette.label
                    } else {
                        aqua.palette.label_secondary
                    },
                ))
                .width(Length::Fill)
                .padding(Padding {
                    top: 7.0,
                    right: 12.0,
                    bottom: 7.0,
                    left: 12.0,
                })
                .style(move |_theme| container::Style {
                    background: Some(aqua_ui::glass::solid(if selected {
                        aqua.palette.fill_secondary
                    } else {
                        iced::Color::TRANSPARENT
                    })),
                    border: iced::Border {
                        color: if selected {
                            aqua.palette.accent
                        } else {
                            aqua.palette.separator
                        },
                        width: 1.0,
                        radius: 6.0.into(),
                    },
                    ..container::Style::default()
                }),
            )
            .on_press(Message::Settings(id, Msg::SetLanguage(lang)))
            .interaction(iced::mouse::Interaction::Pointer)
            .el(),
        );
    }

    card(
        app,
        t("语言", "Language"),
        Some(
            t(
                "切换后整块桌面立刻换文案（菜单栏、程序坞、Finder 与各内置应用），设置会记住。",
                "Switches the whole desktop at once (menu bar, Dock, Finder and built-in apps) and is remembered.",
            )
            .to_string(),
        ),
        row(buttons).spacing(8.0).width(Length::Fill).el(),
    )
}

fn about<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let rows = column![
        kv(app, t("产品", "Product"), config::PRODUCT.to_string()),
        // 版本读 `/etc/aqua-build`（打包时写），不是编译期常量；读不到才退回 crate 版本。
        kv(app, t("版本", "Version"), app.update.build.version.clone()),
        kv(
            app,
            t("构建", "Build"),
            if app.update.build.build_time.is_empty() {
                t("未打包（开发构建）", "unpackaged (dev build)").to_string()
            } else {
                app.update.build.build_time.clone()
            },
        ),
        kv(
            app,
            t("系统", "System"),
            format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
        ),
        kv(
            app,
            t("配置目录", "Settings"),
            config::config_dir().display().to_string()
        ),
        kv(
            app,
            t("便签目录", "Notes"),
            config::notes_dir().display().to_string()
        ),
        kv(
            app,
            t("废纸篓", "Trash"),
            config::trash_dir().display().to_string()
        ),
    ]
    .spacing(6.0);

    column![
        card(
            app,
            t("关于 Aqua DE", "About Aqua DE"),
            Some(
                t(
                    "一个用 iced 画的 macOS 风格桌面外壳；数据都在本地。",
                    "A macOS-style desktop shell drawn with iced. Everything stays local.",
                )
                .to_string(),
            ),
            rows.el()
        ),
        aqua_ui::gap(0.0, 12.0),
        diagnostics_card(app, model, id),
        aqua_ui::gap(0.0, 12.0),
        container(label(
            t(
                "侧栏宽度、窗口圆角与材质都按设计稿；深浅两套颜色来自 Palette。",
                "Sidebar width, corner radii and materials follow the design; both colour modes come from the palette.",
            ),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        ))
        .width(Length::Fill)
        .el(),
    ]
    .spacing(0.0)
    .el()
}

fn read_supervisor_rows() -> Vec<ServiceRow> {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/run/user/1000".into());
    let home = std::env::var("HOME").unwrap_or_else(|_| "/home/aqua".into());
    let scopes = [
        (
            t("系统", "System"),
            "/run/aqua/supervisor/status.tsv".to_string(),
            "/var/log/aqua/crashes".to_string(),
        ),
        (
            t("会话", "Session"),
            format!("{runtime}/aqua-supervisor/status.tsv"),
            format!("{home}/.local/state/aqua/logs/crashes"),
        ),
        (
            t("Portal", "Portal"),
            format!("{runtime}/aqua-supervisor-portal/status.tsv"),
            "/tmp/crashes".to_string(),
        ),
    ];

    let mut rows = Vec::new();
    for (scope, status_path, crash_dir) in scopes {
        let Ok(text) = std::fs::read_to_string(&status_path) else {
            continue;
        };
        // 追加式状态，后出现的覆盖先出现的。
        let mut latest: std::collections::BTreeMap<String, (String, String, String)> =
            std::collections::BTreeMap::new();
        for line in text.lines() {
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() < 5 {
                continue;
            }
            latest.insert(
                fields[2].to_string(),
                (
                    fields[1].to_string(),
                    fields[3].to_string(),
                    fields[4].to_string(),
                ),
            );
        }
        for (name, (event, restarts, note)) in latest {
            let crashes = std::fs::read_dir(&crash_dir)
                .map(|entries| {
                    entries
                        .flatten()
                        .filter(|entry| {
                            entry
                                .file_name()
                                .to_string_lossy()
                                .starts_with(&format!("{name}-"))
                        })
                        .count()
                })
                .unwrap_or(0);
            rows.push(ServiceRow {
                name,
                scope: scope.to_string(),
                event,
                restarts,
                note,
                crashes,
            });
        }
    }
    rows
}

fn supervisor_summary<'a>(app: &'a App, rows: &'a [ServiceRow]) -> Element<'a, Message> {
    let aqua = app.aqua;
    let mut elements: Vec<Element<'a, Message>> = rows
        .iter()
        .map(|service| {
            let event = match service.event.as_str() {
                "running" => t("运行中", "Running"),
                "failed" => t("崩溃，等待重启", "Crashed, restarting"),
                "backoff" => t("退避中", "Backing off"),
                "stopped" => t("已停止", "Stopped"),
                "exited" => t("正常退出", "Exited"),
                "missing" => t("找不到命令", "Command missing"),
                other => other,
            };
            let detail = if service.note.is_empty() {
                format!(
                    "{} · {event} · 重启 {} 次 · 崩溃报告 {} 份",
                    service.scope, service.restarts, service.crashes
                )
            } else {
                format!(
                    "{} · {event} · 重启 {} 次 · 退出码 {} · 崩溃报告 {} 份",
                    service.scope, service.restarts, service.note, service.crashes
                )
            };
            row![
                container(label(
                    service.name.as_str(),
                    TextStyle::Footnote,
                    aqua.palette.label
                ))
                .width(Length::Fixed(120.0)),
                label(detail, TextStyle::Footnote, aqua.palette.label_secondary),
            ]
            .spacing(6.0)
            .el()
        })
        .collect();

    if elements.is_empty() {
        elements.push(label(
            t(
                "没有 supervisor 状态（老 rootfs、非 Aqua 会话，或三组都还没启动）。",
                "No supervisor status (old rootfs, not an Aqua session, or none of the three groups started).",
            ),
            TextStyle::Footnote,
            aqua.palette.label_tertiary,
        ));
    }

    column(elements).spacing(6.0).el()
}

fn diagnostics_card<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let uptime = app.started.elapsed().as_secs();
    let uptime = if uptime >= 3600 {
        format!("{}h {}m", uptime / 3600, (uptime % 3600) / 60)
    } else if uptime >= 60 {
        format!("{}m {}s", uptime / 60, uptime % 60)
    } else {
        format!("{uptime}s")
    };

    let log = config::logs_dir().join("aqua-shell.log");
    let crash = config::logs_dir().join("aqua-shell-crash.log");

    let rows = column![
        kv(
            app,
            t("版本", "Version"),
            format!("{} ({})", config::VERSION, env!("CARGO_PKG_VERSION"))
        ),
        kv(
            app,
            t("会话", "Session"),
            if app.session.asleep() {
                t("已锁屏", "Locked").to_string()
            } else {
                t("运行中", "Awake").to_string()
            }
        ),
        kv(app, t("运行时长", "Uptime"), uptime),
        kv(app, t("存储", "Storage"), storage_mode()),
        if let Some(scope) = persisted_scope() {
            kv(
                app,
                t("已持久化的系统目录", "Persisted system folders"),
                scope,
            )
        } else {
            aqua_ui::gap(0.0, 0.0).el()
        },
        kv(
            app,
            t("窗口", "Windows"),
            format!("{} / {}", app.windows.len(), app.niri.windows.len())
        ),
        kv(
            app,
            t("输出", "Outputs"),
            app.niri.outputs.len().to_string()
        ),
        kv(
            app,
            t("媒体键后端", "Media keys"),
            crate::app::media_backends()
        ),
        kv(
            app,
            t("桥接", "Bridge"),
            if app.bridge.online {
                t("在线", "Online").to_string()
            } else {
                t("离线", "Offline").to_string()
            }
        ),
        kv(
            app,
            t("托盘 / 通知", "Tray / Notifications"),
            format!("{} / {}", app.bridge.tray.len(), app.notifications.len())
        ),
        kv(
            app,
            t("防休眠", "Caffeine"),
            if app.caffeine {
                t("开", "On").to_string()
            } else {
                t("关", "Off").to_string()
            }
        ),
        kv(app, t("内存", "Memory"), memory_usage()),
        kv(app, t("日志", "Log"), log.display().to_string()),
        kv(app, t("崩溃日志", "Crash log"), crash.display().to_string()),
    ]
    .spacing(6.0);

    let doctor = column![
        row![
            action_button(
                app,
                t("运行系统检查", "Run system check"),
                Message::Settings(id, Msg::RunDoctor),
            ),
            aqua_ui::gap(8.0, 0.0),
            label(
                t(
                    "调用 aqua-doctor --quiet，只显示 FAIL 行。",
                    "Runs aqua-doctor --quiet and shows only FAIL lines.",
                ),
                TextStyle::Footnote,
                aqua.palette.label_tertiary,
            ),
        ]
        .align_y(Alignment::Center),
        if let Some(notice) = &model.doctor_notice {
            label(
                notice.as_str(),
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            )
        } else {
            label(
                t("还没有运行。", "Not run yet."),
                TextStyle::Footnote,
                aqua.palette.label_tertiary,
            )
        },
    ]
    .spacing(6.0);

    let services = column![
        label(
            t(
                "服务监督（崩溃后自动重启）",
                "Service supervision (restart on crash)"
            ),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        ),
        supervisor_summary(app, &model.services),
    ]
    .spacing(6.0);

    card(
        app,
        t("诊断", "Diagnostics"),
        Some(
            t(
                "与 `aqua-shell --cmd diag` 同源，只读；出问题时把这几行和日志一起发回来。",
                "Same source as `aqua-shell --cmd diag`, read-only; include these lines and the log when reporting a problem.",
            )
            .to_string(),
        ),
        column![
            rows.el(),
            aqua_ui::gap(0.0, 10.0),
            services.el(),
            aqua_ui::gap(0.0, 10.0),
            doctor.el()
        ]
        .el(),
    )
}

fn storage_mode() -> String {
    match std::fs::read_to_string("/run/aqua/storage")
        .unwrap_or_default()
        .trim()
    {
        "persistent" => {
            let label = std::fs::read_to_string("/run/aqua/state-label")
                .unwrap_or_default()
                .trim()
                .to_string();
            if label.is_empty() {
                t(
                    "数据盘持久（/etc、/var、/opt、已装软件与 /home 都跟着盘走）",
                    "Data disk, persistent (/etc, /var, /opt, installed apps and /home all persist)",
                )
                .to_string()
            } else {
                format!(
                    "{}（{}）",
                    t(
                        "数据盘持久（/etc、/var、/opt、已装软件与 /home 都跟着盘走）",
                        "Data disk, persistent (/etc, /var, /opt, installed apps and /home all persist)",
                    ),
                    label
                )
            }
        }
        "volatile" => t(
            "无数据盘（内存盘，重启全部还原）",
            "No data disk (RAM disk, everything resets on reboot)",
        )
        .to_string(),
        _ => t("未知（不是 Aqua 会话）", "Unknown (not an Aqua session)").to_string(),
    }
}

/// `/init` 把 bind mount 过的系统目录写进 `/run/aqua/persist`；有内容才显示。
///
/// 这条是「Live 到底记住了什么」的答案：只有 /home 时用户会以为 Wi-Fi 密码
/// 也该记住，实际没有。列表直接来自脚本，不在外壳里再写一份白名单。
fn persisted_scope() -> Option<String> {
    let list = std::fs::read_to_string("/run/aqua/persist").ok()?;
    let names: Vec<String> = list
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            // `/var/lib/bluetooth` → `bluetooth`；`/etc/cups` → `cups`。
            line.rsplit('/').next().unwrap_or(line).to_string()
        })
        .collect();
    if names.is_empty() {
        return None;
    }
    Some(names.join("、"))
}

/// 当前进程常驻内存。平台层给峰值 RSS（Linux 读 procfs 的 status，
/// FreeBSD 走 getrusage(2)）；拿不到时明确写「不可用」而不是编一个数。
fn memory_usage() -> String {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        if let Some(kb) = aqua_platform::sysinfo::self_rss_kb() {
            return format!("{:.1} MB", kb as f64 / 1024.0);
        }
    }

    t("不可用（仅 Linux）", "N/A (Linux only)").to_string()
}

fn kv<'a>(app: &App, key: &'a str, value: String) -> Element<'a, Message> {
    let aqua = app.aqua;
    row![
        container(label(
            key,
            TextStyle::Footnote,
            aqua.palette.label_secondary
        ))
        .width(Length::Fixed(84.0)),
        label(value, TextStyle::Footnote, aqua.palette.label),
    ]
    .spacing(6.0)
    .el()
}

/// 侧栏宽度与 Finder 一致
pub const SIDEBAR: f32 = metrics::SIDEBAR;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setting_search_finds_rows_by_synonym() {
        let transparency = setting_hits("透明度");
        assert_eq!(transparency.len(), 1);
        assert_eq!(transparency[0].pane, Pane::Accessibility);
        assert_eq!(transparency[0].zh, "降低透明度");

        let wifi = setting_hits("wifi");
        assert_eq!(wifi[0].pane, Pane::Network);
        assert_eq!(wifi[0].zh, "Wi-Fi");

        assert!(setting_hits("不存在的设置").is_empty());
    }

    #[test]
    fn every_pane_has_a_title() {
        for pane in Pane::ALL {
            assert!(!pane.title().is_empty());
        }
    }

    #[test]
    fn pane_search_matches_localized_and_ascii_names() {
        assert!(pane_matches(Pane::Trackpad, "触控"));
        assert!(pane_matches(Pane::Trackpad, "track"));
        assert!(pane_matches(Pane::DateTime, "time"));
        assert!(!pane_matches(Pane::Sound, "trackpad"));
        // 每个页都能被自己的 key 搜到
        for pane in Pane::ALL {
            assert!(
                pane_matches(pane, pane.key()),
                "{} 搜不到自己",
                pane.title()
            );
        }
    }

    #[test]
    fn manual_time_accepts_common_formats_and_rejects_garbage() {
        assert_eq!(
            parse_manual_time("2026-12-09 14:30").unwrap(),
            "2026-12-09 14:30:00"
        );
        assert_eq!(
            parse_manual_time(" 2026-12-09 14:30:05 ").unwrap(),
            "2026-12-09 14:30:05"
        );
        assert!(parse_manual_time("09/12/2026 14:30").is_err());
        assert!(parse_manual_time("").is_err());
    }

    #[test]
    fn ntp_server_rejects_shell_metacharacters() {
        assert!(valid_ntp_server("pool.ntp.org"));
        assert!(valid_ntp_server("192.168.1.1"));
        assert!(!valid_ntp_server("pool.ntp.org; rm -rf /"));
        assert!(!valid_ntp_server(""));
        assert!(!valid_ntp_server("a b"));
    }

    #[test]
    fn timezone_candidates_put_common_zones_first() {
        let zones = timezone_candidates("");
        assert_eq!(zones.first().map(String::as_str), Some("Asia/Shanghai"));
        // 没有 tzdata（开发机）时退回常用表，冷门时区当然搜不到——只在有
        // zone.tab 的系统上验证全量列表。
        if std::path::Path::new("/usr/share/zoneinfo/zone.tab").exists() {
            let search = timezone_candidates("kathmandu");
            assert!(
                search.iter().any(|zone| zone == "Asia/Kathmandu"),
                "{search:?}"
            );
        }
    }

    #[test]
    fn parses_lpstat_printers_and_job_counts() {
        let printers = "printer HP is idle.  enabled since Tue 08 Dec 2026\n\
                        printer Office is disabled since Tue 08 Dec 2026 - out of paper\n\
                        system default destination: HP\n\
                        device for HP: ipp://192.168.1.20/ipp/print\n\
                        device for Office: usb://HP/Office%20Jet\n";
        let jobs = "HP-12 aqua 1024 Tue 08 Dec 2026\noffice-1 aqua 2048 Tue 08 Dec 2026\n";
        let (list, default) = parse_lpstat(printers, jobs);
        assert_eq!(default.as_deref(), Some("HP"));
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "HP");
        assert_eq!(list[0].jobs, 1);
        assert_eq!(list[0].uri.as_deref(), Some("ipp://192.168.1.20/ipp/print"));
        assert_eq!(list[1].name, "Office");
        assert_eq!(list[1].jobs, 0);
        assert_eq!(list[1].uri.as_deref(), Some("usb://HP/Office%20Jet"));
        assert!(list[1].state.starts_with("disabled"));

        let (empty, none) = parse_lpstat("system default destination: none\n", "");
        assert!(empty.is_empty());
        assert_eq!(none, None);
    }

    #[test]
    fn validates_printer_name_and_uri() {
        assert!(validate_printer_input("Office", "ipp://192.168.1.20/ipp/print").is_none());
        assert!(validate_printer_input("", "ipp://host/ipp/print").is_some());
        assert!(validate_printer_input("bad name", "ipp://host/ipp/print").is_some());
        assert!(validate_printer_input("Office", "192.168.1.20").is_some());
        assert!(validate_printer_input("Office", "ipp://host/a b").is_some());
    }

    #[test]
    fn parses_proxy_endpoints() {
        assert_eq!(
            proxy_endpoint("127.0.0.1:7890"),
            Ok(Some(("127.0.0.1".into(), 7890)))
        );
        assert_eq!(
            proxy_endpoint(" proxy.example.com:8080 "),
            Ok(Some(("proxy.example.com".into(), 8080)))
        );
        assert_eq!(proxy_endpoint("[::1]:1080"), Ok(Some(("::1".into(), 1080))));
        assert_eq!(proxy_endpoint(""), Ok(None));
        assert!(proxy_endpoint("127.0.0.1").is_err());
        assert!(proxy_endpoint("127.0.0.1:0").is_err());
        assert!(proxy_endpoint("127.0.0.1:99999").is_err());
        assert!(proxy_endpoint("http://127.0.0.1:8080").is_err());
    }
}
