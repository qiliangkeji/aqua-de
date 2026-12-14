//! 用户配置与数据目录。
//!
//! 这里刻意不用 serde：配置项就那么十几个，`key=value` 一行一条，解析和写回
//! 各十几行，省一个依赖也省一次「离线拉不到 crate」的风险。文件落在
//! `%APPDATA%\AquaDE\settings.conf`（Linux 是 `$XDG_CONFIG_HOME/aqua-de/`），
//! 目录本身同时充当这台「桌面」的家目录：便签、标签、日历都在里面；
//! 废纸篓在 Linux 上遵循 XDG（`~/.local/share/Trash`），见 [`trash_dir`]。
//!
//! 约定：**读不出来就用默认值，不 panic**。设置文件是用户能改的，
//! 写坏了不该把整个桌面带崩。

#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// 窗口几何：`(x, y, w, h)`，屏幕坐标（逻辑像素）。
pub type WindowRect = (f32, f32, f32, f32);

/// 内置应用是否值得记住窗口位置。
///
/// Dock 上动态出现的 folder/trash 每次都不一样，记它们的坐标没有意义；
/// 其余内置应用按 `app_key` 存进 [`Settings::geometry`]。
/// 以前这里是「固定 11 个槽位」的数组，新增一个内置应用就会丢几何，
/// 现在换成按 key 的映射，加应用不用再改表。
pub fn remembers_geometry(app_key: &str) -> bool {
    matches!(
        app_key,
        "finder"
            | "settings"
            | "editor"
            | "preview"
            | "photos"
            | "calculator"
            | "calendar"
            | "notes"
            | "about"
            | "help"
            | "terminal"
    )
}
/// 旧版 `window.0..10` 的数字槽位 → 应用 key。
///
/// 只用于把老设置文件读进来；新格式一律按 key 写。
fn legacy_geometry_slot(slot: usize) -> Option<&'static str> {
    const SLOTS: [&str; 11] = [
        "finder",
        "settings",
        "editor",
        "preview",
        "photos",
        "calculator",
        "calendar",
        "notes",
        "about",
        "help",
        "terminal",
    ];
    SLOTS.get(slot).copied()
}

use std::time::{Duration, SystemTime};

use aqua_theme::rgb;
use iced::Color;

/// 产品名与版本（关于本机、设置里都用它）
pub const PRODUCT: &str = "Aqua DE";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

// ─────────────────────────────────────────────────────────────────────────────
// 外观 / 强调色
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockPosition {
    Bottom,
    Left,
    Right,
}

impl DockPosition {
    pub fn label(self) -> &'static str {
        match self {
            Self::Bottom => crate::i18n::t("底部", "Bottom"),
            Self::Left => crate::i18n::t("左侧", "Left"),
            Self::Right => crate::i18n::t("右侧", "Right"),
        }
    }

    pub fn is_vertical(self) -> bool {
        !matches!(self, Self::Bottom)
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "bottom" | "bottom-center" | "底部" => Some(Self::Bottom),
            "left" | "左侧" => Some(Self::Left),
            "right" | "右侧" => Some(Self::Right),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bottom => "bottom",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    Light,
    Dark,
}

impl Appearance {
    pub fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Light => crate::i18n::t("浅色", "Light"),
            Self::Dark => crate::i18n::t("深色", "Dark"),
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }
}

/// 壁纸：跟随外观，或固定用某一张
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallpaperChoice {
    Auto,
    Light,
    Dark,
}

impl WallpaperChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => crate::i18n::t("跟随外观", "Match appearance"),
            Self::Light => crate::i18n::t("浅色", "Light"),
            Self::Dark => crate::i18n::t("深色", "Dark"),
        }
    }
}

/// 13 组强调色，取值与 `Palette` 的 Light/Dark 两列一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accent {
    Blue,
    Purple,
    Pink,
    Red,
    Orange,
    Yellow,
    Green,
    Mint,
    Teal,
    Cyan,
    Indigo,
    Brown,
    Gray,
}

impl Accent {
    pub const ALL: [Accent; 13] = [
        Accent::Blue,
        Accent::Purple,
        Accent::Pink,
        Accent::Red,
        Accent::Orange,
        Accent::Yellow,
        Accent::Green,
        Accent::Mint,
        Accent::Teal,
        Accent::Cyan,
        Accent::Indigo,
        Accent::Brown,
        Accent::Gray,
    ];

    pub fn label(self) -> &'static str {
        use crate::i18n::t;
        match self {
            Self::Blue => t("蓝色", "Blue"),
            Self::Purple => t("紫色", "Purple"),
            Self::Pink => t("粉色", "Pink"),
            Self::Red => t("红色", "Red"),
            Self::Orange => t("橙色", "Orange"),
            Self::Yellow => t("黄色", "Yellow"),
            Self::Green => t("绿色", "Green"),
            Self::Mint => t("薄荷", "Mint"),
            Self::Teal => t("青色", "Teal"),
            Self::Cyan => t("天蓝", "Cyan"),
            Self::Indigo => t("靛蓝", "Indigo"),
            Self::Brown => t("棕色", "Brown"),
            Self::Gray => t("石墨", "Graphite"),
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Blue => "blue",
            Self::Purple => "purple",
            Self::Pink => "pink",
            Self::Red => "red",
            Self::Orange => "orange",
            Self::Yellow => "yellow",
            Self::Green => "green",
            Self::Mint => "mint",
            Self::Teal => "teal",
            Self::Cyan => "cyan",
            Self::Indigo => "indigo",
            Self::Brown => "brown",
            Self::Gray => "gray",
        }
    }

    /// 某个外观下的实际颜色（和 `Palette` 那张表同源）
    pub fn color(self, dark: bool) -> Color {
        match (self, dark) {
            (Self::Blue, false) => rgb(0x007AFF),
            (Self::Blue, true) => rgb(0x0A84FF),
            (Self::Purple, false) => rgb(0xAF52DE),
            (Self::Purple, true) => rgb(0xBF5AF2),
            (Self::Pink, false) => rgb(0xFF2D55),
            (Self::Pink, true) => rgb(0xFF375F),
            (Self::Red, false) => rgb(0xFF3B30),
            (Self::Red, true) => rgb(0xFF453A),
            (Self::Orange, false) => rgb(0xFF9500),
            (Self::Orange, true) => rgb(0xFF9F0A),
            (Self::Yellow, false) => rgb(0xFFCC00),
            (Self::Yellow, true) => rgb(0xFFD60A),
            (Self::Green, false) => rgb(0x28CD41),
            (Self::Green, true) => rgb(0x32D74B),
            (Self::Mint, false) => rgb(0x00C7BE),
            (Self::Mint, true) => rgb(0x66D4CF),
            (Self::Teal, false) => rgb(0x59ADC4),
            (Self::Teal, true) => rgb(0x6AC4DC),
            (Self::Cyan, false) => rgb(0x55BEF0),
            (Self::Cyan, true) => rgb(0x5AC8F5),
            (Self::Indigo, false) => rgb(0x5856D6),
            (Self::Indigo, true) => rgb(0x5E5CE6),
            (Self::Brown, false) => rgb(0xA2845E),
            (Self::Brown, true) => rgb(0xAC8E68),
            (Self::Gray, false) => rgb(0x8E8E93),
            (Self::Gray, true) => rgb(0x98989D),
        }
    }

    fn parse(text: &str) -> Option<Self> {
        let key = text.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|accent| accent.key() == key)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Settings
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq)]
pub struct DisplayPref {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_mhz: u32,
    pub scale: f64,
    pub transform: String,
    pub x: i32,
    pub y: i32,
}

impl DisplayPref {
    fn render(&self) -> String {
        format!(
            "display.{}={}x{}@{},{:.2},{},{},{}\n",
            self.name,
            self.width,
            self.height,
            self.refresh_mhz,
            self.scale,
            self.transform,
            self.x,
            self.y
        )
    }

    fn parse(name: &str, value: &str) -> Option<Self> {
        let mut parts = value.split(',');
        let mode = parts.next()?.trim();
        let (size, refresh) = mode.split_once('@')?;
        let (width, height) = size.split_once('x')?;
        Some(Self {
            name: name.trim().to_string(),
            width: width.trim().parse().ok()?,
            height: height.trim().parse().ok()?,
            refresh_mhz: refresh.trim().parse().ok()?,
            scale: parts.next()?.trim().parse().ok()?,
            transform: parts.next()?.trim().to_string(),
            x: parts.next()?.trim().parse().ok()?,
            y: parts.next()?.trim().parse().ok()?,
        })
    }
}

/// 会话账户（缺口清单第 3 节）。
///
/// 系统只有一个 UID 1000 的会话用户，名字由首次开机向导定；这里只记「显示名」
/// 和「有没有设置过锁屏密码」。登录名以 `/etc/aqua-account`（向导交棒时由
/// `/init` 写）或环境里的 `LOGNAME` 为准，设置文件里只在检测不到时留一份兜底。
#[derive(Debug, Clone, PartialEq)]
pub struct Account {
    /// 登录名（POSIX 名，小写开头）。
    pub login: String,
    /// 显示名（锁屏页/关于页用）；空 = 直接用登录名。
    pub display: String,
    /// 是否设置过锁屏密码。OOBE 里跳过密码时写 `false`：锁屏入口置灰、
    /// 自动锁屏关闭，不假装存在密码保护。
    pub lock_password: bool,
}

impl Default for Account {
    fn default() -> Self {
        // 首次运行（还没有 settings.conf）时，安装器写的账户文件是唯一的来源。
        // 注意：这里不能 `unwrap_or_default()`，那会再进一次本函数（无限递归）。
        let mut account = read_account_file().unwrap_or(Account {
            login: String::new(),
            display: String::new(),
            lock_password: true,
        });
        if account.login.is_empty() {
            account.login = detect_login();
        }
        account.lock_password = true;
        account
    }
}

impl Account {
    /// 锁屏页/菜单栏显示的名字：显示名优先，其次登录名，最后兜底。
    pub fn name(&self) -> String {
        let display = self.display.trim();
        if !display.is_empty() {
            return display.to_string();
        }
        if !self.login.is_empty() {
            return self.login.clone();
        }
        "Aqua".to_string()
    }

    /// 头像里的首字母（和锁屏页的字母头像同一套规则）。
    pub fn initial(&self) -> String {
        self.name()
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "A".to_string())
    }
}

/// 当前会话登录名：先看安装器/账户文件，再退回环境变量。
fn detect_login() -> String {
    if let Some(account) = read_account_file() {
        if !account.login.is_empty() {
            return account.login;
        }
    }
    for key in ["LOGNAME", "USER"] {
        if let Ok(value) = std::env::var(key) {
            let value = value.trim();
            if !value.is_empty() {
                return value.to_string();
            }
        }
    }
    "aqua".to_string()
}

/// 读 `/etc/aqua-account`（安装器写：`LOGIN=` / `DISPLAY=` / `HOME=`）。
///
/// 读不到（Live 镜像还没这一步）时返回 `None`，绝不让它阻塞启动。
fn read_account_file() -> Option<Account> {
    let text = std::fs::read_to_string("/etc/aqua-account").ok()?;
    let mut account = Account {
        login: String::new(),
        display: String::new(),
        lock_password: true,
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "LOGIN" => account.login = value.trim().to_string(),
            "DISPLAY" => account.display = value.trim().to_string(),
            _ => {}
        }
    }
    Some(account)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// 会话账户（第 3 节）：显示名 + 锁屏密码状态。
    pub account: Account,
    pub appearance: Appearance,
    pub accent: Accent,
    pub wallpaper: WallpaperChoice,
    /// 用户自己选的壁纸（绝对路径）；`None` 时用内置浅/深色壁纸。
    pub custom_wallpaper: Option<PathBuf>,
    /// Dock 图标缩放（0.75–1.2），影响 Dock 宽度与图大小
    pub dock_scale: f32,
    /// Dock 自动隐藏：指针离开后收起，碰底边再出来
    pub dock_autohide: bool,
    /// Dock 停靠边：底部 / 左侧 / 右侧；左右是竖向 Dock
    pub dock_position: DockPosition,
    /// Dock 固定项（应用 key，顺序即 Dock 顺序）；空列表只剩文件夹 / 废纸篓
    pub dock_apps: Vec<String>,
    /// Dock 放大效果
    pub magnify: bool,
    /// 减少动态效果：关掉 Dock 弹跳/放大等大幅动画
    pub reduce_motion: bool,
    /// 辅助功能：高对比度（纯黑/纯白文字、实底卡片、加粗分隔线）
    pub high_contrast: bool,
    /// 辅助功能：界面字号百分比（100 = 设计稿原尺寸）
    pub text_scale: u16,
    /// 辅助功能：降低透明度（菜单栏/菜单/浮层/Dock 改实底）
    pub reduce_transparency: bool,
    /// 系统代理：开关与三个端点（`host:port`，空 = 不用这一类代理）。
    pub proxy_enabled: bool,
    pub proxy_http: String,
    pub proxy_https: String,
    pub proxy_socks: String,
    /// 直连主机（逗号分隔，写进 gsettings 的 ignore-hosts）。
    pub proxy_ignore: String,
    /// 新通知到达时播放系统提示音（免打扰时仍然静音）
    pub notification_sound: bool,
    /// 横幅是否显示正文（关 = 只报「有新通知」，适合公共场合）
    pub notification_preview: bool,
    /// 低电量提示阈值（百分比，0 = 不提示）
    pub low_battery_warn: u32,
    /// 免打扰是否开启（和控制中心「专注」同一份状态，重启后保持）
    pub dnd: bool,
    /// 按应用静音的通知：命中这些应用名的横幅不弹，历史仍然记录
    pub notification_muted: Vec<String>,
    pub clock_24h: bool,
    /// 菜单栏右侧是否显示天气（关掉后状态格和快捷键一起让位）
    pub show_weather: bool,
    /// 菜单栏托盘图标的顺序（SNI 的稳定 key，⌘-拖动重排后写回）
    pub tray_order: Vec<String>,
    /// 菜单栏固定状态格的顺序（输入法 / 天气 / 电池 / 采集 / 录制 / 共享）
    pub status_order: Vec<String>,
    /// Dock 的「最近应用」段（最多 5 个，最新在前；空时整段消失）
    pub recent_apps: Vec<String>,
    /// Dock 下载文件夹的叠放方式（kind / date）
    pub dock_stack_by: String,
    /// Finder 显示隐藏文件
    pub show_hidden: bool,
    /// 空闲多久压暗（秒，0 = 不压暗）
    pub idle_dim: u32,
    /// 空闲多久锁屏（秒，0 = 不自动锁）
    pub idle_lock: u32,
    /// 空闲多久睡眠（秒，0 = 不自动睡）
    pub idle_suspend: u32,
    /// 防止休眠（caffeine）：开着时整套空闲阶梯停用，菜单也标勾。
    pub prevent_sleep: bool,
    /// 睡眠/合盖后要求密码（默认开）。
    ///
    /// 关掉时用户明确选择了「合盖就能直接回桌面」；设置页要写清风险。
    pub require_password_after_sleep: bool,
    /// 界面语言
    pub language: crate::i18n::Lang,
    /// 系统时区（IANA 名）。设置页改它会请求 `timedatectl set-timezone`。
    pub timezone: String,
    /// 是否启用网络时间（timedatectl set-ntp / chrony online）
    pub ntp_enabled: bool,
    /// NTP 服务器（chrony 系统上通过 `chronyc add server` 生效）
    pub ntp_server: String,
    /// 触控板：自然滚动（内容跟着手指走）
    pub trackpad_natural_scroll: bool,
    /// 触控板：轻拍 = 左键
    pub trackpad_tap: bool,
    /// 触控板：两指点按 = 右键（关掉退回 buttonareas 分区）
    pub trackpad_clickfinger: bool,
    /// 触控板：轻拍拖动（libinput 的 tap-drag，最接近三指拖移）
    pub trackpad_drag: bool,
    /// 触控板加速度曲线：`adaptive` / `flat`
    pub trackpad_accel_profile: String,
    /// 触控板指针速度（niri `accel-speed`，-1..1）
    pub trackpad_accel_speed: f32,
    /// 鼠标：主按钮在右（左手）
    pub mouse_left_handed: bool,
    /// 鼠标：自然滚动
    pub mouse_natural_scroll: bool,
    /// 鼠标指针速度（niri `accel-speed`）
    pub mouse_accel_speed: f32,
    /// 键盘布局（xkb `layout`，逗号分隔多种，例如 `us,cn`）。
    pub xkb_layout: String,
    /// 布局变体（xkb `variant`，和 layout 一一对应）。
    pub xkb_variant: String,
    /// 切布局的快捷键等 xkb 选项（例如 `grp:alt_shift_toggle`）。
    pub xkb_options: String,
    /// 输入法（fcitx5）里要启用的输入源，逗号分隔，例如 `keyboard-us,pinyin`。
    pub ime_sources: String,
    /// 关掉后不启动 fcitx5，只用 xkb 布局。
    pub ime_enabled: bool,
    /// 键盘页「应用」的结果（不落盘，只给界面看）。
    pub input_notice: Option<String>,
    /// 显示器布局：用户在设置里改过的输出，重启后按这份再应用一次。
    pub displays: Vec<DisplayPref>,
    /// 外壳快捷键（只存和缺省表不一样的项，见 `keymap`）
    pub shortcuts: crate::keymap::Keymap,
    /// 上次退出时各内置窗口的位置（拖动/缩放结束时写回）
    pub geometry: std::collections::HashMap<String, WindowRect>,
    /// 截图目录（空 = `~/Pictures/Screenshots`）。
    pub screenshot_dir: String,
    /// 录屏目录（空 = `~/Videos`）。
    pub recording_dir: String,
    /// 录什么：`screen` / `monitor:<输出名>` / `window`（当前窗口）/ `window:<id>`。
    pub record_target: String,
    /// 录哪一路声音：`none` / `desktop` / `mic` / `both` / `device`。
    pub record_audio: String,
    /// 具体音频源（PulseAudio source 名，空 = 后端默认）。
    pub record_audio_device: String,
    /// 窗口摆放：`floating`（新窗口浮起来，macOS 手感）/ `tiling`（niri 平铺）。
    pub window_placement: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            account: Account::default(),
            appearance: Appearance::Light,
            accent: Accent::Blue,
            wallpaper: WallpaperChoice::Auto,
            custom_wallpaper: None,
            dock_scale: 1.0,
            dock_autohide: false,
            dock_position: DockPosition::Bottom,
            dock_apps: crate::dock::DEFAULT_DOCK_KEYS
                .iter()
                .map(|key| (*key).to_string())
                .collect(),
            magnify: true,
            reduce_motion: false,
            high_contrast: false,
            text_scale: 100,
            reduce_transparency: false,
            proxy_enabled: false,
            proxy_http: String::new(),
            proxy_https: String::new(),
            proxy_socks: String::new(),
            proxy_ignore: "localhost,127.0.0.1,::1".into(),
            notification_sound: true,
            notification_preview: true,
            low_battery_warn: 20,
            dnd: false,
            notification_muted: Vec::new(),
            clock_24h: true,
            show_weather: true,
            tray_order: Vec::new(),
            status_order: Vec::new(),
            recent_apps: Vec::new(),
            dock_stack_by: "kind".into(),
            show_hidden: false,
            idle_dim: 240,
            idle_lock: 600,
            idle_suspend: 1800,
            prevent_sleep: false,
            require_password_after_sleep: true,
            language: crate::i18n::Lang::Zh,
            timezone: system_timezone(),
            ntp_enabled: true,
            ntp_server: "pool.ntp.org".into(),
            // 默认值与 `niri-config/config.kdl` 的 touchpad 段一致：
            // 首次打开设置页看到的不是另一套手感。
            trackpad_natural_scroll: true,
            trackpad_tap: true,
            trackpad_clickfinger: true,
            trackpad_drag: true,
            trackpad_accel_profile: "adaptive".into(),
            trackpad_accel_speed: 0.2,
            mouse_left_handed: false,
            mouse_natural_scroll: true,
            mouse_accel_speed: 0.0,
            xkb_layout: "us".into(),
            xkb_variant: String::new(),
            xkb_options: "grp:alt_shift_toggle".into(),
            ime_sources: "keyboard-us,pinyin".into(),
            ime_enabled: true,
            input_notice: None,
            displays: Vec::new(),
            shortcuts: crate::keymap::Keymap::preset(),
            geometry: std::collections::HashMap::new(),
            screenshot_dir: String::new(),
            recording_dir: String::new(),
            record_target: "screen".to_string(),
            record_audio: "desktop".to_string(),
            record_audio_device: String::new(),
            window_placement: "floating".to_string(),
        }
    }
}

impl Settings {
    /// 壁纸实际用哪张：固定浅/深色时不受外观切换影响，Auto 才跟随。
    pub fn wallpaper_is_dark(&self) -> bool {
        match self.wallpaper {
            WallpaperChoice::Light => false,
            WallpaperChoice::Dark => true,
            WallpaperChoice::Auto => self.appearance.is_dark(),
        }
    }

    pub fn parse(text: &str) -> Self {
        let mut settings = Self::default();

        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };

            match key.trim() {
                // 账户（第 3 节）：安装器/账户文件优先，设置里只补显示名与密码状态。
                "account_login" => {
                    let value = value.trim();
                    if !value.is_empty() {
                        settings.account.login = value.to_string();
                    }
                }
                "account_display" => {
                    settings.account.display = value.trim().to_string();
                }
                "account_lock_password" => {
                    settings.account.lock_password = value.trim() != "0";
                }
                "appearance" => {
                    if let Some(value) = Appearance::parse(value) {
                        settings.appearance = value;
                    }
                }
                "accent" => {
                    if let Some(value) = Accent::parse(value) {
                        settings.accent = value;
                    }
                }
                "wallpaper" => {
                    settings.wallpaper = match value.trim() {
                        "light" => WallpaperChoice::Light,
                        "dark" => WallpaperChoice::Dark,
                        _ => WallpaperChoice::Auto,
                    };
                }
                "wallpaper_file" => {
                    let value = value.trim();
                    settings.custom_wallpaper = (!value.is_empty())
                        .then(|| expand_tilde(Path::new(value)))
                        .filter(|path| path.is_absolute());
                }
                "dock_scale" => {
                    if let Ok(value) = value.trim().parse::<f32>() {
                        settings.dock_scale = value.clamp(0.75, 1.2);
                    }
                }
                "dock_autohide" => {
                    settings.dock_autohide = matches!(value.trim(), "1" | "true" | "on")
                }
                "dock_position" => {
                    if let Some(value) = DockPosition::parse(value) {
                        settings.dock_position = value;
                    }
                }
                "dock_apps" => {
                    settings.dock_apps = value
                        .split(',')
                        .map(str::trim)
                        .filter(|key| !key.is_empty())
                        .map(decode_dock_key)
                        .collect();
                }
                "magnify" => settings.magnify = value.trim() != "0",
                "reduce_motion" => settings.reduce_motion = value.trim() == "1",
                "high_contrast" => settings.high_contrast = value.trim() == "1",
                "text_scale" => {
                    settings.text_scale = value.trim().parse().unwrap_or(100).clamp(70, 200);
                }
                "reduce_transparency" => settings.reduce_transparency = value.trim() == "1",
                "proxy_enabled" => settings.proxy_enabled = value.trim() == "1",
                "proxy_http" => settings.proxy_http = value.trim().to_string(),
                "proxy_https" => settings.proxy_https = value.trim().to_string(),
                "proxy_socks" => settings.proxy_socks = value.trim().to_string(),
                "proxy_ignore" => settings.proxy_ignore = value.trim().to_string(),
                "notification_sound" => settings.notification_sound = value.trim() != "0",
                "notification_preview" => settings.notification_preview = value.trim() != "0",
                "dnd" => settings.dnd = value.trim() != "0",
                // 一个应用一行：应用名里可能有空格、逗号，不能用分隔符压成一行。
                "muted_app" => {
                    let name = value.trim();
                    if !name.is_empty() && !settings.notification_muted.iter().any(|m| m == name) {
                        settings.notification_muted.push(name.to_string());
                    }
                }
                "low_battery_warn" => {
                    if let Ok(value) = value.trim().parse::<u32>() {
                        settings.low_battery_warn = value.min(100);
                    }
                }
                "clock_24h" => settings.clock_24h = value.trim() == "1",
                "show_weather" => settings.show_weather = value.trim() == "1",
                "tray_order" => {
                    settings.tray_order = value
                        .split('|')
                        .map(str::trim)
                        .filter(|key| !key.is_empty())
                        .map(str::to_string)
                        .collect();
                }
                "status_order" => {
                    settings.status_order = value
                        .split('|')
                        .map(str::trim)
                        .filter(|key| !key.is_empty())
                        .map(str::to_string)
                        .collect();
                }
                "recent_apps" => {
                    settings.recent_apps = value
                        .split('|')
                        .map(str::trim)
                        .filter(|key| !key.is_empty())
                        .map(str::to_string)
                        .collect();
                }
                "dock_stack_by" => {
                    let value = value.trim();
                    settings.dock_stack_by = if value == "date" { "date" } else { "kind" }.into();
                }
                "show_hidden" => settings.show_hidden = value.trim() == "1",
                "screenshot_dir" => settings.screenshot_dir = value.trim().to_string(),
                "recording_dir" => settings.recording_dir = value.trim().to_string(),
                "record_target" => {
                    let value = value.trim();
                    if !value.is_empty() {
                        settings.record_target = value.to_string();
                    }
                }
                "record_audio" => {
                    let value = value.trim();
                    if matches!(value, "none" | "desktop" | "mic" | "both" | "device") {
                        settings.record_audio = value.to_string();
                    }
                }
                "record_audio_device" => settings.record_audio_device = value.trim().to_string(),
                "window_placement" => {
                    settings.window_placement = if value.trim() == "tiling" {
                        "tiling".to_string()
                    } else {
                        "floating".to_string()
                    }
                }
                "idle_dim" => {
                    if let Ok(value) = value.trim().parse::<u32>() {
                        settings.idle_dim = value;
                    }
                }
                "idle_lock" => {
                    if let Ok(value) = value.trim().parse::<u32>() {
                        settings.idle_lock = value;
                    }
                }
                "idle_suspend" => {
                    if let Ok(value) = value.trim().parse::<u32>() {
                        settings.idle_suspend = value;
                    }
                }
                "prevent_sleep" => settings.prevent_sleep = value.trim() == "1",
                "require_password_after_sleep" => {
                    settings.require_password_after_sleep = value.trim() != "0"
                }
                "language" => {
                    if let Some(lang) = crate::i18n::Lang::parse(value) {
                        settings.language = lang;
                    }
                }
                "timezone" => {
                    let value = value.trim();
                    if !value.is_empty() {
                        settings.timezone = value.to_string();
                    }
                }
                "ntp_enabled" => settings.ntp_enabled = value.trim() != "0",
                "ntp_server" => {
                    let value = value.trim();
                    if !value.is_empty() {
                        settings.ntp_server = value.to_string();
                    }
                }
                "trackpad_natural_scroll" => settings.trackpad_natural_scroll = value.trim() != "0",
                "trackpad_tap" => settings.trackpad_tap = value.trim() != "0",
                "trackpad_clickfinger" => settings.trackpad_clickfinger = value.trim() != "0",
                "trackpad_drag" => settings.trackpad_drag = value.trim() != "0",
                "trackpad_accel_profile" => {
                    let value = value.trim();
                    if matches!(value, "adaptive" | "flat") {
                        settings.trackpad_accel_profile = value.to_string();
                    }
                }
                "trackpad_accel_speed" => {
                    if let Ok(value) = value.trim().parse::<f32>()
                        && value.is_finite()
                    {
                        settings.trackpad_accel_speed = value.clamp(-1.0, 1.0);
                    }
                }
                "mouse_left_handed" => settings.mouse_left_handed = value.trim() == "1",
                "mouse_natural_scroll" => settings.mouse_natural_scroll = value.trim() != "0",
                "mouse_accel_speed" => {
                    if let Ok(value) = value.trim().parse::<f32>()
                        && value.is_finite()
                    {
                        settings.mouse_accel_speed = value.clamp(-1.0, 1.0);
                    }
                }
                "xkb_layout" => settings.xkb_layout = sanitize_xkb(value),
                "xkb_variant" => settings.xkb_variant = sanitize_xkb(value),
                "xkb_options" => settings.xkb_options = sanitize_xkb(value),
                "ime_sources" => settings.ime_sources = sanitize_xkb(value),
                "ime_enabled" => settings.ime_enabled = value.trim() != "0",
                key if key.starts_with("display.") => {
                    if let Some(pref) = DisplayPref::parse(&key["display.".len()..], value) {
                        settings
                            .displays
                            .retain(|existing| existing.name != pref.name);
                        settings.displays.push(pref);
                    }
                }
                key if key.starts_with("shortcut.") => {
                    if let Some(action) = crate::keymap::Action::parse(&key["shortcut.".len()..]) {
                        settings.shortcuts.apply_line(action, value);
                    }
                }
                key if key.starts_with("window.") => {
                    // 两种写法都认：`window.finder=…`（按 app key）与旧的
                    // `window.0=…`（数字槽位，升级时映射回应用名）。
                    let raw = key["window.".len()..].trim();
                    let app_key = if raw.chars().all(|ch| ch.is_ascii_digit()) {
                        legacy_geometry_slot(raw.parse::<usize>().unwrap_or(usize::MAX))
                    } else {
                        remembers_geometry(raw).then_some(raw)
                    };
                    let numbers: Vec<f32> = value
                        .split(',')
                        .filter_map(|part| part.trim().parse::<f32>().ok())
                        .collect();
                    if let (Some(app_key), [x, y, w, h]) = (app_key, numbers.as_slice()) {
                        if x.is_finite()
                            && y.is_finite()
                            && w.is_finite()
                            && h.is_finite()
                            && *w >= 320.0
                            && *h >= 240.0
                        {
                            settings
                                .geometry
                                .insert(app_key.to_string(), (*x, *y, *w, *h));
                        }
                    }
                }
                _ => {}
            }
        }

        settings
    }

    pub fn render(&self) -> String {
        let mut text = format!(
            "# Aqua DE 设置（手改也可以，下次启动生效）\n\
             appearance={}\n\
             accent={}\n\
             wallpaper={}\n\
             dock_scale={:.2}\n\
             dock_autohide={}\n\
             dock_position={}\n\
             dock_apps={}\n\
             magnify={}\n\
             reduce_motion={}\n\
             high_contrast={}\n\
             text_scale={}\n\
             reduce_transparency={}\n\
             proxy_enabled={}\n\
             proxy_http={}\n\
             proxy_https={}\n\
             proxy_socks={}\n\
             proxy_ignore={}\n\
             notification_sound={}\n\
             notification_preview={}\n\
             low_battery_warn={}\n\
             dnd={}\n\
             clock_24h={}\n\
             show_weather={}\n\
             tray_order={}\n\
             status_order={}\n\
             recent_apps={}\n\
             dock_stack_by={}\n\
             show_hidden={}\n\
             screenshot_dir={}\n\
             recording_dir={}\n\
             record_target={}\n\
             record_audio={}\n\
             record_audio_device={}\n\
             window_placement={}\n\
             idle_dim={}\n\
             idle_lock={}\n\
             idle_suspend={}\n\
             prevent_sleep={}\n\
             require_password_after_sleep={}\n\
             language={}\n\
             timezone={}\n\
             ntp_enabled={}\n\
             ntp_server={}\n\
             trackpad_natural_scroll={}\n\
             trackpad_tap={}\n\
             trackpad_clickfinger={}\n\
             trackpad_drag={}\n\
             trackpad_accel_profile={}\n\
             trackpad_accel_speed={:.2}\n\
             mouse_left_handed={}\n\
             mouse_natural_scroll={}\n\
             mouse_accel_speed={:.2}\n\
             xkb_layout={}\n\
             xkb_variant={}\n\
             xkb_options={}\n\
             ime_sources={}\n\
             ime_enabled={}\n",
            if self.appearance.is_dark() {
                "dark"
            } else {
                "light"
            },
            self.accent.key(),
            match self.wallpaper {
                WallpaperChoice::Auto => "auto",
                WallpaperChoice::Light => "light",
                WallpaperChoice::Dark => "dark",
            },
            self.dock_scale,
            if self.dock_autohide { 1 } else { 0 },
            self.dock_position.as_str(),
            self.dock_apps
                .iter()
                .map(|key| encode_dock_key(key))
                .collect::<Vec<_>>()
                .join(","),
            if self.magnify { 1 } else { 0 },
            if self.reduce_motion { 1 } else { 0 },
            if self.high_contrast { 1 } else { 0 },
            self.text_scale,
            if self.reduce_transparency { 1 } else { 0 },
            if self.proxy_enabled { 1 } else { 0 },
            self.proxy_http,
            self.proxy_https,
            self.proxy_socks,
            self.proxy_ignore,
            if self.notification_sound { 1 } else { 0 },
            if self.notification_preview { 1 } else { 0 },
            self.low_battery_warn,
            if self.dnd { 1 } else { 0 },
            if self.clock_24h { 1 } else { 0 },
            if self.show_weather { 1 } else { 0 },
            self.tray_order.join("|"),
            self.status_order.join("|"),
            self.recent_apps.join("|"),
            self.dock_stack_by,
            if self.show_hidden { 1 } else { 0 },
            self.screenshot_dir,
            self.recording_dir,
            self.record_target,
            self.record_audio,
            self.record_audio_device,
            self.window_placement,
            self.idle_dim,
            self.idle_lock,
            self.idle_suspend,
            if self.prevent_sleep { 1 } else { 0 },
            if self.require_password_after_sleep {
                1
            } else {
                0
            },
            self.language.key(),
            self.timezone,
            if self.ntp_enabled { 1 } else { 0 },
            self.ntp_server,
            if self.trackpad_natural_scroll { 1 } else { 0 },
            if self.trackpad_tap { 1 } else { 0 },
            if self.trackpad_clickfinger { 1 } else { 0 },
            if self.trackpad_drag { 1 } else { 0 },
            self.trackpad_accel_profile,
            self.trackpad_accel_speed,
            if self.mouse_left_handed { 1 } else { 0 },
            if self.mouse_natural_scroll { 1 } else { 0 },
            self.mouse_accel_speed,
            self.xkb_layout,
            self.xkb_variant,
            self.xkb_options,
            self.ime_sources,
            if self.ime_enabled { 1 } else { 0 },
        );

        // 账户（第 3 节）：登录名只作兜底（真值在 /etc/aqua-account 与 passwd），
        // 显示名与「有没有锁屏密码」才是设置页真正改的两项。
        text.push_str(&format!(
            "account_login={}\naccount_display={}\naccount_lock_password={}\n",
            self.account.login,
            self.account.display,
            if self.account.lock_password { 1 } else { 0 },
        ));

        // 按应用静音：一个应用一行，应用名原样写（可能带空格）。
        for app in &self.notification_muted {
            text.push_str(&format!("muted_app={app}\n"));
        }

        // 显示器布局：每块输出一行；重启后外壳照这份重新应用。
        for pref in &self.displays {
            text.push_str(&pref.render());
        }

        // 自定义壁纸：路径里有空格/中文也原样写，解析时只按第一个 `=` 切。
        if let Some(path) = &self.custom_wallpaper {
            text.push_str(&format!("wallpaper_file={}\n", path.display()));
        }

        // 快捷键只写和缺省表不一样的项；手改 `shortcut.copy=none` 可解绑。
        for (action, binding) in self.shortcuts.overrides() {
            let value = match binding {
                Some(binding) => binding.as_str(),
                None => "none".to_string(),
            };
            text.push_str(&format!("shortcut.{}={value}\n", action.key()));
        }

        // 窗口几何由外壳在拖动/缩放结束时写回；手改这行也可以。
        // 按 key 排序输出，保证同样的设置写出来的文件是稳定文本。
        let mut geometry: Vec<_> = self.geometry.iter().collect();
        geometry.sort_by(|left, right| left.0.cmp(right.0));
        for (app_key, (x, y, w, h)) in geometry {
            text.push_str(&format!("window.{app_key}={x:.0},{y:.0},{w:.0},{h:.0}\n"));
        }

        text
    }

    /// 用这套设置算出主题对象（强调色也一起换）
    pub fn aqua(&self) -> aqua_theme::Aqua {
        // 界面字号是全局量：每次取主题都同步一遍，设置页改完立刻生效。
        aqua_theme::set_text_scale(self.text_scale);
        let base = if self.appearance.is_dark() {
            aqua_theme::Aqua::dark()
        } else {
            aqua_theme::Aqua::light()
        };
        let mut aqua = base.with_accent(self.accent.color(self.appearance.is_dark()));
        if self.high_contrast {
            aqua = aqua.with_high_contrast();
        }
        if self.reduce_transparency {
            aqua = aqua.with_reduced_transparency();
        }
        aqua
    }

    /// 壁纸是否该用深色那张
    pub fn wallpaper_dark(&self) -> bool {
        match self.wallpaper {
            WallpaperChoice::Auto => self.appearance.is_dark(),
            WallpaperChoice::Light => false,
            WallpaperChoice::Dark => true,
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 目录
// ─────────────────────────────────────────────────────────────────────────────

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

/// 配置目录。`AQUA_DE_CONFIG` 可以覆盖（测试与多套桌面用）。
pub fn config_dir() -> PathBuf {
    if let Some(path) = env_path("AQUA_DE_CONFIG") {
        return path;
    }

    #[cfg(target_os = "windows")]
    {
        env_path("APPDATA")
            .map(|base| base.join("AquaDE"))
            .unwrap_or_else(|| PathBuf::from("C:\\AquaDE"))
    }

    #[cfg(not(target_os = "windows"))]
    {
        env_path("XDG_CONFIG_HOME")
            .or_else(|| home().map(|home| home.join(".config")))
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join("aqua-de")
    }
}

/// 缓存目录（缩略图这类可再生数据）。`AQUA_DE_CACHE` 可以覆盖（测试与多套桌面用）。
///
/// 和配置目录分开：`~/.config` 经常被备份/同步，几百 MB 的缩略图不该混进去；
/// Windows 上走 `LOCALAPPDATA`（漫游配置也不该带缓存）。
pub fn cache_dir() -> PathBuf {
    if let Some(path) = env_path("AQUA_DE_CACHE") {
        return path;
    }

    #[cfg(target_os = "windows")]
    {
        env_path("LOCALAPPDATA")
            .or_else(|| env_path("APPDATA"))
            .map(|base| base.join("AquaDE").join("cache"))
            .unwrap_or_else(|| PathBuf::from("C:\\AquaDE\\cache"))
    }

    #[cfg(not(target_os = "windows"))]
    {
        env_path("XDG_CACHE_HOME")
            .or_else(|| home().map(|home| home.join(".cache")))
            .unwrap_or_else(|| PathBuf::from("/tmp"))
            .join("aqua-de")
    }
}

/// 把配置里手写的 `~/Pictures/a.png` 展开成绝对路径。
pub fn expand_tilde(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    if text == "~" {
        return home().unwrap_or_else(|| path.to_path_buf());
    }
    if let Some(rest) = text.strip_prefix("~/") {
        if let Some(home) = home() {
            return home.join(rest);
        }
    }
    path.to_path_buf()
}

/// `~/Pictures` 与 `~/Pictures/Wallpapers` 里可当壁纸的图片。
///
/// 只扫两层、按修改时间新到旧取前 24 张：壁纸页每次进都要列，
/// 深递归会让“打开设置”变成磁盘扫描。
pub fn wallpaper_candidates() -> Vec<PathBuf> {
    let Some(home) = home() else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for dir in [
        home.join("Pictures"),
        home.join("Pictures").join("Wallpapers"),
    ] {
        let Ok(read) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in read.filter_map(|entry| entry.ok()) {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let image = path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    matches!(
                        ext.to_ascii_lowercase().as_str(),
                        "png" | "jpg" | "jpeg" | "webp" | "bmp"
                    )
                });
            if image {
                found.push(path);
            }
        }
    }
    found.sort_by_key(|path| {
        std::fs::metadata(path)
            .and_then(|meta| meta.modified())
            .ok()
            .unwrap_or(SystemTime::UNIX_EPOCH)
    });
    found.reverse();
    found.truncate(24);
    found
}

pub fn settings_path() -> PathBuf {
    config_dir().join("settings.conf")
}

/// 运行时状态目录（日志、通知历史、崩溃报告）：
/// `$XDG_STATE_HOME/aqua`，默认 `~/.local/state/aqua`。
///
/// 以前外壳日志写在 `/tmp`，重启即空；用户报障时现场已经没了。
/// 状态目录在 home 里，能跟着家目录一起持久化。
pub fn state_dir() -> PathBuf {
    if let Some(path) = env_path("AQUA_DE_STATE") {
        return path;
    }
    env_path("XDG_STATE_HOME")
        .or_else(|| home().map(|home| home.join(".local").join("state")))
        .unwrap_or_else(std::env::temp_dir)
        .join("aqua")
}

/// 日志目录：`<state>/logs`。
pub fn logs_dir() -> PathBuf {
    state_dir().join("logs")
}

/// 用户家目录
pub fn home() -> Option<PathBuf> {
    env_path("USERPROFILE").or_else(|| env_path("HOME"))
}

/// 家目录写不进去的原因（能写就返回 None）。
///
/// 首次开机向导改过账户名之后，如果这份会话还拿着改名前的环境，HOME 会指向
/// 旧路径（镜像里 `/home/aqua` 底下 `.config` 之类的属主是构建期的 root）。
/// 这类状态下所有要落配置的应用都会失败——Chrome 直接静默退出，主题和 dconf
/// 报 Permission denied——用户看到的就是「点了图标没反应」。启动应用前先问
/// 一句，把原因翻成人话，比让它默默失败强。
#[cfg(unix)]
pub fn home_write_problem() -> Option<String> {
    let home = home()?;
    let path = std::ffi::CString::new(home.as_os_str().as_bytes()).ok()?;
    if unsafe { libc::access(path.as_ptr(), libc::W_OK | libc::X_OK) } == 0 {
        return None;
    }
    Some(format!(
        "家目录 {} 不可写。应用在这个目录里建不了配置，装好了也打不开；退出登录（或重启）之后会切到新的家目录，就正常了。",
        home.display()
    ))
}

/// Windows 上没有这套 XDG 家目录语义，永远当作没问题。
#[cfg(not(unix))]
pub fn home_write_problem() -> Option<String> {
    None
}

/// 便签目录（每张便签一个 .md 文件，能直接拿别的编辑器打开）
pub fn notes_dir() -> PathBuf {
    config_dir().join("Notes")
}

/// xkb / fcitx 的取值清洗：只留字母数字和 `, _ : + -`。
///
/// 这些值会被原样写进 niri 的 KDL 字符串和 fcitx5 的 profile，用户手改配置
/// 时多打一个引号就能把整段配置写坏——这里直接把它们滤掉。
pub fn sanitize_xkb(value: &str) -> String {
    value
        .trim()
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, ',' | '_' | ':' | '+' | '-' | ' '))
        .collect::<String>()
        .trim()
        .to_string()
}

/// 系统时区（IANA 名）：`TZ` → `/etc/localtime` 链接 → `/etc/timezone`。///
/// 设置页要显示「现在到底是哪个时区」，不能再写死 Asia/Shanghai。
pub fn system_timezone() -> String {
    if let Ok(tz) = std::env::var("TZ") {
        let tz = tz.trim().trim_start_matches(':');
        if !tz.is_empty() {
            return tz.to_string();
        }
    }

    #[cfg(unix)]
    {
        if let Ok(link) = std::fs::read_link("/etc/localtime") {
            let link = link.to_string_lossy();
            if let Some(index) = link.find("zoneinfo/") {
                return link[index + "zoneinfo/".len()..].to_string();
            }
        }
        if let Ok(text) = std::fs::read_to_string("/etc/timezone") {
            let text = text.trim();
            if !text.is_empty() && !text.contains('\n') {
                return text.to_string();
            }
        }
    }

    // Windows / 极简 rootfs：按当前 UTC 偏移挑一个常见名字，保证 UI 不空白。
    let offset = chrono::Local::now().offset().local_minus_utc() / 3600;
    match offset {
        8 => "Asia/Shanghai",
        9 => "Asia/Tokyo",
        0 => "UTC",
        -5 => "America/New_York",
        -8 => "America/Los_Angeles",
        1 => "Europe/Paris",
        _ => "UTC",
    }
    .to_string()
}

/// XDG 数据目录：`$XDG_DATA_HOME`，缺省 `~/.local/share`。
pub fn data_home() -> PathBuf {
    env_path("XDG_DATA_HOME")
        .or_else(|| home().map(|home| home.join(".local/share")))
        .unwrap_or_else(|| config_dir().join("data"))
}

/// 废纸篓：删除的文件先搬到这里，真删要再点一次「清倒废纸篓」。
///
/// Linux 上遵循 XDG Trash 规范（`~/.local/share/Trash/files`），
/// 这样 Nautilus、Thunar 等文件管理器能看到同一批回收站内容；
/// Windows 预览没有 XDG，仍用配置目录里的 `Trash`。
pub fn trash_dir() -> PathBuf {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        data_home().join("Trash/files")
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        config_dir().join("Trash")
    }
}

/// XDG Trash 的 `info` 目录：每个被删文件对应一个 `.trashinfo`，
/// 记录原始路径与删除时间。非 Linux 平台只作为索引目录。
pub fn trash_info_dir() -> PathBuf {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        data_home().join("Trash/info")
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        config_dir().join("TrashInfo")
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Finder 标签（颜色）
// ─────────────────────────────────────────────────────────────────────────────

/// macOS 的七种标签色。存 `finder_tags.json`（绝对路径 → 颜色 key）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagColor {
    Gray,
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Purple,
}

impl TagColor {
    pub const ALL: [TagColor; 7] = [
        TagColor::Gray,
        TagColor::Red,
        TagColor::Orange,
        TagColor::Yellow,
        TagColor::Green,
        TagColor::Blue,
        TagColor::Purple,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Gray => "gray",
            Self::Red => "red",
            Self::Orange => "orange",
            Self::Yellow => "yellow",
            Self::Green => "green",
            Self::Blue => "blue",
            Self::Purple => "purple",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|color| color.key() == text)
    }

    pub fn label(self) -> &'static str {
        use crate::i18n::t;
        match self {
            Self::Gray => t("灰色", "Gray"),
            Self::Red => t("红色", "Red"),
            Self::Orange => t("橙色", "Orange"),
            Self::Yellow => t("黄色", "Yellow"),
            Self::Green => t("绿色", "Green"),
            Self::Blue => t("蓝色", "Blue"),
            Self::Purple => t("紫色", "Purple"),
        }
    }

    pub fn color(self) -> Color {
        match self {
            Self::Gray => rgb(0x8E8E93),
            Self::Red => rgb(0xFF3B30),
            Self::Orange => rgb(0xFF9500),
            Self::Yellow => rgb(0xFFCC00),
            Self::Green => rgb(0x28CD41),
            Self::Blue => rgb(0x007AFF),
            Self::Purple => rgb(0xAF52DE),
        }
    }
}

/// 标签账本：绝对路径 → 颜色。路径是用户目录里的真实文件。
pub fn tags_path() -> PathBuf {
    config_dir().join("finder_tags.json")
}

/// 标签账本的进程内缓存。
///
/// 桌面图标每个格子每帧都要问一次「这个文件有没有色标」（`desktop_icons` 的
/// `cell()`）：以前是 **每格一次 `read_to_string` + JSON 解析**，100 个图标就是
/// 100 次读盘/帧。现在全进程共享一份解析结果，最多每秒重新 stat 一次；
/// `save_tags` 成功后会立刻让缓存失效，改完标签下一次重绘就能看到。
struct TagsCache {
    /// 上次真正读盘的时间；`None` 表示还没读过（或刚被写操作失效）。
    loaded_at: Option<std::time::Instant>,
    tags: std::sync::Arc<std::collections::BTreeMap<PathBuf, TagColor>>,
}

/// 缓存有效期：1 秒。别的窗口/进程改了标签，最多迟一秒反映到桌面上。
const TAGS_TTL: std::time::Duration = std::time::Duration::from_secs(1);

fn tags_cache() -> &'static std::sync::Mutex<TagsCache> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<TagsCache>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        std::sync::Mutex::new(TagsCache {
            loaded_at: None,
            tags: std::sync::Arc::new(std::collections::BTreeMap::new()),
        })
    })
}

fn read_tags() -> std::collections::BTreeMap<PathBuf, TagColor> {
    let Ok(text) = std::fs::read_to_string(tags_path()) else {
        return std::collections::BTreeMap::new();
    };
    let Ok(map) = serde_json::from_str::<std::collections::BTreeMap<String, String>>(&text) else {
        return std::collections::BTreeMap::new();
    };
    map.into_iter()
        .filter_map(|(path, color)| {
            let color = TagColor::parse(&color)?;
            (!path.is_empty()).then(|| (PathBuf::from(path), color))
        })
        .collect()
}

/// 共享的标签表（内部是 `Arc`，调用方不复制整张表）。
///
/// 单测不读用户真实标签，否则开发机上的颜色会把断言带偏——和 `load_tags` 同口径。
pub fn load_tags_shared() -> std::sync::Arc<std::collections::BTreeMap<PathBuf, TagColor>> {
    if cfg!(test) {
        return std::sync::Arc::new(std::collections::BTreeMap::new());
    }

    let cache = tags_cache();
    let mut cache = match cache.lock() {
        Ok(cache) => cache,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Some(at) = cache.loaded_at {
        if at.elapsed() < TAGS_TTL {
            return cache.tags.clone();
        }
    }

    let tags = std::sync::Arc::new(read_tags());
    cache.loaded_at = Some(std::time::Instant::now());
    cache.tags = tags.clone();
    tags
}

/// 某个路径的标签色。桌面图标每个格子调一次，走共享缓存、不读盘。
pub fn tag_of(path: &Path) -> Option<TagColor> {
    load_tags_shared().get(path).copied()
}

pub fn load_tags() -> std::collections::BTreeMap<PathBuf, TagColor> {
    // 单测不读用户真实标签，否则开发机上的颜色会把断言带偏。
    if cfg!(test) {
        return std::collections::BTreeMap::new();
    }
    read_tags()
}

pub fn save_tags(tags: &std::collections::BTreeMap<PathBuf, TagColor>) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    ensure_dir(&config_dir()).map_err(|error| error.to_string())?;
    let map: std::collections::BTreeMap<String, String> = tags
        .iter()
        .map(|(path, color)| (path.display().to_string(), color.key().to_string()))
        .collect();
    let body = serde_json::to_string_pretty(&map).map_err(|error| error.to_string())?;
    let result = crate::atomic::write_with_backup(&tags_path(), body.as_bytes())
        .map_err(|error| error.to_string());
    if result.is_ok() {
        // 写成功：让共享缓存立刻重读，别让桌面/其它窗口继续用旧表。
        if let Ok(mut cache) = tags_cache().lock() {
            cache.loaded_at = None;
        }
    }
    result
}

/// 废纸篓里每一项「原来在哪」的账本（制表符分隔）。
///
/// 没有它，“放回原处”只能猜；有了它，即使跨盘复制进废纸篓也能回去。
/// 放在 `info` 目录而不是 `files` 里，免得 `.origins` 被当成一个文件显示。
pub fn trash_index_path() -> PathBuf {
    trash_info_dir().join(".origins")
}

/// 按 XDG Trash 规范编码 `Path=`：只保留非保留字符与 `/`，其余按 UTF-8 字节转 `%XX`。
#[cfg(any(target_os = "linux", target_os = "freebsd", test))]
fn encode_trash_path(path: &Path) -> String {
    let mut out = String::new();
    for byte in path.to_string_lossy().as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(*byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(any(target_os = "linux", target_os = "freebsd", test))]
fn decode_trash_path(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) = (
                (bytes[index + 1] as char).to_digit(16),
                (bytes[index + 2] as char).to_digit(16),
            ) {
                out.push((high * 16 + low) as u8);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn trash_info_path(name: &str) -> PathBuf {
    trash_info_dir().join(format!("{name}.trashinfo"))
}

/// 写一份 `.trashinfo`，让其他文件管理器也能识别这条回收站记录。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn write_trash_info(name: &str, original: &Path) -> Result<(), String> {
    ensure_dir(&trash_info_dir()).map_err(|error| error.to_string())?;
    let body = format!(
        "[Trash Info]\nPath={}\nDeletionDate={}\n",
        encode_trash_path(original),
        chrono::Local::now().format("%Y-%m-%dT%H:%M:%S")
    );
    crate::atomic::write(&trash_info_path(name), body.as_bytes()).map_err(|error| error.to_string())
}
/// 读 `.trashinfo` 里的 `Path=`（其他文件管理器删进来的条目只有这个文件）。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn read_trash_info(name: &str) -> Option<PathBuf> {
    let text = std::fs::read_to_string(trash_info_path(name)).ok()?;
    text.lines()
        .find_map(|line| line.strip_prefix("Path="))
        .map(|path| PathBuf::from(decode_trash_path(path.trim())))
}

/// 清空废纸篓时把 `info` 目录里的记录一并清掉，别留一堆指向空文件的 `.trashinfo`。
pub fn clear_trash_info() {
    let Ok(read) = std::fs::read_dir(trash_info_dir()) else {
        return;
    };
    for entry in read.filter_map(|entry| entry.ok()) {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "trashinfo")
        {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// 把旧版 `配置目录/Trash` 里的内容搬到 XDG Trash。
///
/// 不迁移的话，升级后用户原来删掉的文件会突然“消失”（其实还在旧目录），
/// 但 Finder 的废纸篓已经指向新路径。只在 Linux 上做；失败了就保留旧目录，
/// 不阻塞启动。
pub fn migrate_legacy_trash() {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        let legacy = config_dir().join("Trash");
        if !legacy.is_dir() {
            return;
        }
        let target = trash_dir();
        if ensure_dir(&target).is_err() {
            return;
        }
        // 旧索引就在旧废纸篓里；先读出来，搬完后按新名字重新登记。
        let origins: std::collections::HashMap<String, PathBuf> =
            read_trash_index_at(&legacy.join(".origins"))
                .into_iter()
                .collect();

        if let Ok(read) = std::fs::read_dir(&legacy) {
            for entry in read.filter_map(|entry| entry.ok()) {
                let source = entry.path();
                let Some(name) = source
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                else {
                    continue;
                };
                if name == ".origins" {
                    continue;
                }
                // 同名冲突时用 Finder 一样的「名字 2」规则，别覆盖新废纸篓里的文件。
                let stem = source
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().to_string())
                    .unwrap_or_else(|| name.clone());
                let extension = source
                    .extension()
                    .map(|extension| extension.to_string_lossy().to_string());
                let destination = if target.join(&name).exists() {
                    target.join(unique_name(&target, &stem, extension.as_deref()))
                } else {
                    target.join(&name)
                };

                // 先试 rename（同一文件系统，快）；失败再复制，复制也失败就留在旧目录。
                if std::fs::rename(&source, &destination).is_err() {
                    if source.is_dir() {
                        continue;
                    }
                    if std::fs::copy(&source, &destination).is_err() {
                        continue;
                    }
                    let _ = std::fs::remove_file(&source);
                }

                if let Some(origin) = origins.get(&name) {
                    let _ = remember_trash_origin(&destination, origin);
                }
            }
        }

        let _ = std::fs::remove_file(legacy.join(".origins"));
        let _ = std::fs::remove_dir(&legacy);
    }
}

fn escape_field(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            _ => out.push(ch),
        }
    }
    out
}

fn unescape_field(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('t') => out.push('\t'),
            Some('n') => out.push('\n'),
            Some('\\') => out.push('\\'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

fn read_trash_index() -> Vec<(String, PathBuf)> {
    read_trash_index_at(&trash_index_path())
}

fn read_trash_index_at(path: &Path) -> Vec<(String, PathBuf)> {
    std::fs::read_to_string(path)
        .ok()
        .map(|text| {
            text.lines()
                .filter_map(|line| {
                    let (name, origin) = line.split_once('\t')?;
                    Some((unescape_field(name), PathBuf::from(unescape_field(origin))))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn write_trash_index(entries: &[(String, PathBuf)]) -> Result<(), String> {
    ensure_dir(&trash_dir()).map_err(|error| {
        format!(
            "{}{error}",
            crate::i18n::t("无法创建废纸篓目录：", "Couldn't create the Trash folder: ")
        )
    })?;
    ensure_dir(&trash_info_dir()).map_err(|error| {
        format!(
            "{}{error}",
            crate::i18n::t(
                "无法创建废纸篓索引目录：",
                "Couldn't create the Trash info folder: "
            )
        )
    })?;
    let text: String = entries
        .iter()
        .map(|(name, origin)| {
            format!(
                "{}\t{}\n",
                escape_field(name),
                escape_field(&origin.to_string_lossy())
            )
        })
        .collect();
    crate::atomic::write(&trash_index_path(), text.as_bytes()).map_err(|error| {
        format!(
            "{}{error}",
            crate::i18n::t("无法写入废纸篓索引：", "Couldn't write the Trash index: ")
        )
    })
}

/// 记下「`trashed` 这项原来在 `original`」，供放回原处使用。
pub fn remember_trash_origin(trashed: &Path, original: &Path) -> Result<(), String> {
    let Some(name) = trashed
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
    else {
        return Ok(());
    };
    let mut entries = read_trash_index();
    entries.retain(|(known, _)| *known != name);
    entries.push((name.clone(), original.to_path_buf()));
    write_trash_index(&entries)?;
    // XDG 规范要求每个回收站条目有一份 `info/<name>.trashinfo`；
    // 其他文件管理器靠它显示原名/原路径，缺了就只看到一个孤立文件。
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    write_trash_info(&name, original)?;
    Ok(())
}

/// 取走某项的原位置记录（放回成功后再调用，失败要还回去）。
///
/// 先查应用自己的索引；索引没有（例如文件是 Nautilus 删进来的），
/// 再读 XDG 的 `.trashinfo`。两条路都取到后就删掉 info 文件。
pub fn take_trash_origin(name: &str) -> Option<PathBuf> {
    let mut entries = read_trash_index();
    if let Some(index) = entries.iter().position(|(known, _)| known == name) {
        let (_, origin) = entries.remove(index);
        // 这里失败只会让索引多留一条旧记录，不影响文件本身；放回流程
        // 已经在做真正的搬动，下一次移入废纸篓会覆盖同名记录。
        let _ = write_trash_index(&entries);
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let _ = std::fs::remove_file(trash_info_path(name));
        return Some(origin);
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        let origin = read_trash_info(name)?;
        let _ = std::fs::remove_file(trash_info_path(name));
        return Some(origin);
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    None
}

pub fn ensure_dir(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(path)
}

/// Dock 项可能带逗号（尤其 `item:` 后面是用户文件夹名），而
/// `settings.conf` 的 `dock_apps` 用逗号分隔。这里只转义分隔符本身，
/// 保持老配置文件里的普通 key 原样可读。
fn encode_dock_key(key: &str) -> String {
    key.replace('%', "%25").replace(',', "%2C")
}

fn decode_dock_key(value: &str) -> String {
    value.replace("%2C", ",").replace("%25", "%")
}

pub fn load() -> Settings {
    let path = settings_path();
    match crate::atomic::read_text_recovering(&path) {
        Some((text, from_backup)) => {
            if from_backup {
                eprintln!(
                    "settings: {} 缺失或为空，已从 {}.bak 恢复",
                    path.display(),
                    path.display()
                );
            }
            Settings::parse(&text)
        }
        None => Settings::default(),
    }
}

/// 写回设置；失败把原因带回去，让界面能弹一条「设置没有保存」。
///
/// 过去这里只 `eprintln!`：用户把「浅色」改成「深色」，重启回来还是浅色，
/// 却看不到任何提示。现在调用方至少能在通知里说明白。
///
/// 写入走 [`crate::atomic::write_with_backup`]：先留一份 `.bak`，再 tmp + fsync +
/// rename 覆盖。保存瞬间断电，最多丢掉这一次修改，不会把整个设置文件截成 0 字节。
pub fn save(settings: &Settings) -> Result<(), String> {
    let dir = config_dir();
    ensure_dir(&dir).map_err(|error| {
        crate::i18n::t_fmt(
            "建不了配置目录 {}：{}",
            "Couldn't create the config folder {}: {}",
            &[dir.display().to_string(), error.to_string()],
        )
    })?;

    let path = settings_path();
    crate::atomic::write_with_backup(&path, settings.render().as_bytes()).map_err(|error| {
        crate::i18n::t_fmt(
            "写不了 {}：{}",
            "Couldn't write {}: {}",
            &[path.display().to_string(), error.to_string()],
        )
    })
}

// ─────────────────────────────────────────────────────────────────────────────
// 展示辅助
// ─────────────────────────────────────────────────────────────────────────────

/// 文件大小：Finder 右列、设置里的存储信息共用
pub fn fmt_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let value = bytes as f64;

    if value < KB {
        format!("{bytes} {}", crate::i18n::t("字节", "bytes"))
    } else if value < KB * KB {
        format!("{:.0} KB", value / KB)
    } else if value < KB * KB * KB {
        format!("{:.1} MB", value / KB / KB)
    } else {
        format!("{:.2} GB", value / KB / KB / KB)
    }
}

/// 文件修改时间：今天只显示时间，更早显示日期
pub fn fmt_time(time: SystemTime) -> String {
    let Ok(age) = SystemTime::now().duration_since(time) else {
        return "—".to_string();
    };

    let datetime: chrono::DateTime<chrono::Local> = time.into();
    if age < Duration::from_secs(60 * 60 * 24) {
        datetime.format("%H:%M").to_string()
    } else if age < Duration::from_secs(60 * 60 * 24 * 365) {
        datetime.format("%m月%d日").to_string()
    } else {
        datetime.format("%Y年%m月%d日").to_string()
    }
}

/// 当前目录里不重名的名字："未命名文件夹"、"未命名文件夹 2"…
pub fn unique_name(dir: &Path, stem: &str, ext: Option<&str>) -> String {
    let join = |stem: &str, n: u32| match (n, ext) {
        (0, Some(ext)) => format!("{stem}.{ext}"),
        (0, None) => stem.to_string(),
        (_, Some(ext)) => format!("{stem} {}.{ext}", n + 1),
        (_, None) => format!("{stem} {}", n + 1),
    };

    let mut n = 0;
    loop {
        let candidate = join(stem, n);
        if !dir.join(&candidate).exists() {
            return candidate;
        }
        n += 1;
        if n > 999 {
            return format!("{stem} {}", chrono::Local::now().timestamp());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dock 自定义项的路径可能带逗号，不能把一项拆成两项。
    #[test]
    fn dock_item_path_with_comma_round_trips() {
        let mut settings = Settings::default();
        settings.dock_apps = vec![
            "finder".to_string(),
            r"item:C:\Users\user\项目, 2026".to_string(),
        ];
        let parsed = Settings::parse(&settings.render());
        assert_eq!(parsed.dock_apps, settings.dock_apps);
    }

    #[test]
    fn settings_round_trip() {
        let mut settings = Settings {
            account: Account {
                login: "alice".to_string(),
                display: "Alice Chen".to_string(),
                lock_password: false,
            },
            appearance: Appearance::Dark,
            accent: Accent::Purple,
            wallpaper: WallpaperChoice::Light,
            custom_wallpaper: None,
            dock_scale: 1.15,
            dock_autohide: true,
            dock_position: DockPosition::Left,
            dock_apps: vec!["finder".to_string(), "terminal".to_string()],
            magnify: false,
            reduce_motion: true,
            high_contrast: true,
            reduce_transparency: true,
            proxy_enabled: true,
            proxy_http: "127.0.0.1:7890".into(),
            proxy_https: "proxy.example.com:8443".into(),
            proxy_socks: String::new(),
            proxy_ignore: "localhost,10.0.0.0/8".into(),
            notification_sound: false,
            notification_preview: false,
            low_battery_warn: 30,
            dnd: true,
            notification_muted: vec!["Slack".to_string()],
            clock_24h: true,
            show_weather: false,
            status_order: vec!["battery".into(), "ime".into()],
            recent_apps: vec!["terminal".into(), "notes".into()],
            dock_stack_by: "date".into(),
            show_hidden: true,
            screenshot_dir: "/home/alice/Shots".to_string(),
            recording_dir: "/home/alice/Records".to_string(),
            record_target: "window".to_string(),
            record_audio: "device".to_string(),
            record_audio_device: "alsa_output.pci.monitor".to_string(),
            window_placement: "tiling".to_string(),
            idle_dim: 90,
            idle_lock: 300,
            idle_suspend: 0,
            prevent_sleep: true,
            require_password_after_sleep: false,
            language: crate::i18n::Lang::En,
            timezone: "Asia/Tokyo".to_string(),
            ntp_enabled: false,
            ntp_server: "time.example.com".into(),
            trackpad_natural_scroll: false,
            trackpad_tap: false,
            trackpad_clickfinger: false,
            trackpad_drag: false,
            trackpad_accel_profile: "flat".into(),
            trackpad_accel_speed: -0.35,
            mouse_left_handed: true,
            mouse_natural_scroll: false,
            mouse_accel_speed: 0.45,
            displays: vec![DisplayPref {
                name: "eDP-1".to_string(),
                width: 1920,
                height: 1200,
                refresh_mhz: 60_000,
                scale: 1.25,
                transform: "Normal".to_string(),
                x: 0,
                y: 0,
            }],
            shortcuts: crate::keymap::Keymap::preset(),
            geometry: std::collections::HashMap::new(),
            ..Settings::default()
        };

        settings
            .geometry
            .insert("finder".to_string(), (40.0, 60.0, 1000.0, 700.0));
        settings.text_scale = 130;
        settings.custom_wallpaper = Some(std::env::temp_dir().join("aqua wallpaper 测试.png"));
        // 只存改动项：⌘S 改到 ⌥⌘S，⌘N 清掉
        settings.shortcuts.set(
            crate::keymap::Action::Save,
            Some(crate::keymap::Binding::new(
                true,
                false,
                true,
                false,
                crate::keymap::Key::Char('s'),
            )),
        );
        settings.shortcuts.set(crate::keymap::Action::New, None);

        let text = settings.render();
        let parsed = Settings::parse(&text);

        assert_eq!(
            parsed.geometry.get("finder").copied(),
            Some((40.0, 60.0, 1000.0, 700.0))
        );

        assert_eq!(parsed.appearance, Appearance::Dark);
        assert_eq!(parsed.accent, Accent::Purple);
        assert_eq!(parsed.wallpaper, WallpaperChoice::Light);
        assert_eq!(
            parsed.custom_wallpaper.as_deref(),
            Some(
                std::env::temp_dir()
                    .join("aqua wallpaper 测试.png")
                    .as_path()
            ),
            "中文/空格路径要原样往返"
        );
        assert!(parsed.dock_autohide);
        assert!(parsed.high_contrast, "高对比度跟着落盘");
        assert_eq!(parsed.text_scale, 130, "界面字号跟着落盘");
        assert!(parsed.reduce_transparency, "降低透明度跟着落盘");
        assert!(parsed.proxy_enabled, "代理开关跟着落盘");
        assert_eq!(parsed.proxy_http, "127.0.0.1:7890");
        assert_eq!(parsed.proxy_https, "proxy.example.com:8443");
        assert!(parsed.proxy_socks.is_empty());
        assert_eq!(parsed.proxy_ignore, "localhost,10.0.0.0/8");
        assert_eq!(
            parsed.dock_apps,
            vec!["finder".to_string(), "terminal".to_string()]
        );
        assert!((parsed.dock_scale - 1.15).abs() < 0.001);
        assert!(!parsed.magnify);
        assert_eq!(parsed.dock_position, DockPosition::Left, "停靠边跟着落盘");
        assert!(!parsed.notification_sound);
        assert!(parsed.clock_24h);
        assert_eq!(
            parsed.status_order,
            vec!["battery".to_string(), "ime".to_string()]
        );
        assert_eq!(
            parsed.recent_apps,
            vec!["terminal".to_string(), "notes".to_string()]
        );
        assert_eq!(parsed.dock_stack_by, "date");
        assert!(parsed.show_hidden);
        assert_eq!(parsed.idle_dim, 90);
        assert_eq!(parsed.idle_lock, 300);
        assert_eq!(parsed.screenshot_dir, "/home/alice/Shots");
        assert_eq!(parsed.recording_dir, "/home/alice/Records");
        assert_eq!(parsed.record_target, "window", "录屏目标跟着落盘");
        assert_eq!(parsed.record_audio, "device");
        assert_eq!(parsed.record_audio_device, "alsa_output.pci.monitor");
        assert_eq!(parsed.window_placement, "tiling", "窗口摆放模式跟着落盘");
        assert_eq!(parsed.idle_suspend, 0, "0 = 关掉自动睡眠");
        assert!(parsed.prevent_sleep, "防休眠开关也要往返");
        assert_eq!(parsed.language, crate::i18n::Lang::En, "语言跟着落盘");
        assert_eq!(parsed.timezone, "Asia/Tokyo", "时区跟着落盘");
        // 触控板 / 鼠标 / NTP 也必须是真字段，不能只在界面里活着
        assert!(!parsed.ntp_enabled);
        assert_eq!(parsed.ntp_server, "time.example.com");
        assert!(!parsed.trackpad_tap);
        assert_eq!(parsed.trackpad_accel_profile, "flat");
        assert!((parsed.trackpad_accel_speed + 0.35).abs() < 0.001);
        assert!(parsed.mouse_left_handed);
        assert!((parsed.mouse_accel_speed - 0.45).abs() < 0.001);
        assert_eq!(parsed.account.login, "alice", "登录名跟着落盘");
        assert_eq!(parsed.account.display, "Alice Chen", "显示名跟着落盘");
        assert!(
            !parsed.account.lock_password,
            "跳过密码的状态必须记住：锁屏入口要一直置灰"
        );
        assert_eq!(parsed.displays.len(), 1);
        assert_eq!(parsed.displays[0].name, "eDP-1");
        assert_eq!(
            (
                parsed.displays[0].width,
                parsed.displays[0].height,
                parsed.displays[0].refresh_mhz
            ),
            (1920, 1200, 60_000),
            "显示器模式往返"
        );
        assert!((parsed.displays[0].scale - 1.25).abs() < 0.001);
        assert_eq!(parsed.displays[0].transform, "Normal");
        assert_eq!(
            parsed.shortcuts.binding(crate::keymap::Action::Save),
            settings.shortcuts.binding(crate::keymap::Action::Save),
            "改过的快捷键跟着落盘"
        );
        assert_eq!(
            parsed.shortcuts.binding(crate::keymap::Action::New),
            None,
            "清掉的快捷键重启后仍然是空的"
        );
        assert_eq!(
            parsed.shortcuts.binding(crate::keymap::Action::Copy),
            settings.shortcuts.binding(crate::keymap::Action::Copy),
            "没改的动作保持缺省"
        );
    }

    #[test]
    fn tag_colors_round_trip_through_their_keys() {
        for color in TagColor::ALL {
            assert_eq!(TagColor::parse(color.key()), Some(color));
            assert!(!color.label().is_empty());
        }
        assert_eq!(TagColor::parse("nope"), None);
        assert_eq!(TagColor::parse("BLUE"), Some(TagColor::Blue));
    }

    #[test]
    fn shortcut_lines_are_parsed_and_written_as_overrides() {
        let parsed = Settings::parse("shortcut.copy=cmd+shift+c\nshortcut.undo=none\n");
        assert_eq!(
            parsed.shortcuts.binding(crate::keymap::Action::Copy),
            Some(crate::keymap::Binding::new(
                true,
                false,
                false,
                true,
                crate::keymap::Key::Char('c')
            ))
        );
        assert_eq!(parsed.shortcuts.binding(crate::keymap::Action::Undo), None);

        let text = parsed.render();
        assert!(text.contains("shortcut.copy=cmd+shift+c"), "{text}");
        assert!(text.contains("shortcut.undo=none"), "{text}");
        // 缺省项不写盘，配置文件才不会被二十行常量塞满
        assert!(!text.contains("shortcut.paste="), "{text}");
    }

    #[test]
    fn account_name_falls_back_to_login_then_aqua() {
        let mut account = Account {
            login: "alice".to_string(),
            display: String::new(),
            lock_password: true,
        };
        assert_eq!(account.name(), "alice");
        assert_eq!(account.initial(), "A");

        account.display = "  林小满  ".to_string();
        assert_eq!(account.name(), "林小满", "显示名先去首尾空格");
        assert_eq!(account.initial(), "林", "首字母取显示名的第一个字符");

        account.display.clear();
        account.login.clear();
        assert_eq!(account.name(), "Aqua");
        assert_eq!(account.initial(), "A");
    }

    #[test]
    fn skipping_the_lock_password_survives_reload() {
        let text = "account_login=bob\naccount_display=Bob\naccount_lock_password=0\n";
        let parsed = Settings::parse(text);
        assert_eq!(parsed.account.login, "bob");
        assert!(!parsed.account.lock_password);
        assert!(parsed.render().contains("account_lock_password=0"));
    }

    #[test]
    fn broken_settings_fall_back_to_defaults() {
        let parsed = Settings::parse("appearance=banana\naccent=\ndock_scale=9\n");
        assert_eq!(parsed.appearance, Appearance::Light);
        assert_eq!(parsed.accent, Accent::Blue);
        assert_eq!(parsed.dock_scale, 1.2, "超界的值夹回可用范围");
    }

    #[test]
    fn wallpaper_choice_overrides_appearance() {
        let mut settings = Settings::default();
        assert!(!settings.wallpaper_is_dark(), "默认浅色外观用浅色壁纸");

        settings.appearance = Appearance::Dark;
        assert!(settings.wallpaper_is_dark(), "Auto 跟随外观");

        settings.wallpaper = WallpaperChoice::Light;
        assert!(
            !settings.wallpaper_is_dark(),
            "固定浅色壁纸不被深色外观改掉"
        );

        settings.wallpaper = WallpaperChoice::Dark;
        settings.appearance = Appearance::Light;
        assert!(settings.wallpaper_is_dark());
    }

    #[test]
    fn trash_origin_fields_round_trip() {
        let odd = "C:\\目录\\a\tb\nc\\d";
        assert_eq!(unescape_field(&escape_field(odd)), odd);
        assert_eq!(escape_field("a\tb"), "a\\tb");
        assert_eq!(unescape_field("a\\tb"), "a\tb");
    }

    #[test]
    fn xdg_trash_paths_are_percent_encoded_and_read_back() {
        let path = Path::new("/home/用户/My 文件/100% done.txt");
        let encoded = encode_trash_path(path);

        assert!(encoded.starts_with("/home/"), "斜杠要保留：{encoded}");
        assert!(!encoded.contains(' '), "空格必须编码：{encoded}");
        assert!(encoded.contains("%20"), "空格应变成 %20：{encoded}");
        assert!(encoded.contains("%25"), "百分号本身要转义：{encoded}");
        assert!(encoded.is_ascii(), "非 ASCII 字节也要转义：{encoded}");
        assert_eq!(
            decode_trash_path(&encoded),
            path.to_string_lossy(),
            "编码后要能还原出原路径"
        );
    }

    #[test]
    fn unique_names_avoid_collisions() {
        let dir = std::env::temp_dir().join("aqua-de-unique-name-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        assert_eq!(unique_name(&dir, "未命名文件夹", None), "未命名文件夹");
        std::fs::write(dir.join("未命名文件夹"), b"").unwrap();
        assert_eq!(unique_name(&dir, "未命名文件夹", None), "未命名文件夹 2");
        assert_eq!(unique_name(&dir, "备忘", Some("md")), "备忘.md");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sizes_are_human_readable() {
        assert_eq!(fmt_size(12), "12 字节");
        assert_eq!(fmt_size(2048), "2 KB");
        assert_eq!(fmt_size(5 * 1024 * 1024), "5.0 MB");
    }
}
