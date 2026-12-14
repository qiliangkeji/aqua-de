//! # Aqua 设计令牌
//!
//! 全部数值来源：Pixso `macOS 27（来自社区）`，fileKey `up_ba2ceNYt6doKcj4Ukfg`。
//!
//! | 令牌组 | Pixso 来源 |
//! |---|---|
//! | 颜色 / 材质 | `Colors` 页 · `Accents`、`Materials - Controls`、`Labels` |
//! | 字阶 | `Text Styles` 页 · SF Pro 22/17/15/13/12/11/10 |
//! | 阴影 | `Materials` 页 · `Shadows - Light/…` |
//! | 几何 | `Menu Bar and Dock` / `Menus` / `Windows` 页的组件尺寸 |
//!
//! 这里不放任何 UI 代码，只做「令牌 → 值」的映射，方便 的令牌管道
//! 把同一份数据再导出成 `config.kdl`、`gtk.css`、`metrics.json`。

use iced::font::{Family, Weight};
use iced::{Color, Font};

// ─────────────────────────────────────────────────────────────────────────────
// 界面字号缩放（辅助功能）
// ─────────────────────────────────────────────────────────────────────────────

/// 界面字号百分比（100 = 设计稿原尺寸）。
static TEXT_SCALE_PERCENT: std::sync::atomic::AtomicU16 = std::sync::atomic::AtomicU16::new(100);

/// 设置界面字号百分比；`70..=200` 之外的值夹住，免得排出一屏乱码。
pub fn set_text_scale(percent: u16) {
    let percent = percent.clamp(70, 200);
    TEXT_SCALE_PERCENT.store(percent, std::sync::atomic::Ordering::Relaxed);
}

/// 当前界面字号百分比。
pub fn text_scale_percent() -> u16 {
    TEXT_SCALE_PERCENT.load(std::sync::atomic::Ordering::Relaxed)
}

/// 当前缩放倍数（1.0 = 原尺寸）。
pub fn text_scale() -> f32 {
    f32::from(text_scale_percent()) / 100.0
}

// ─────────────────────────────────────────────────────────────────────────────
// 基础
// ─────────────────────────────────────────────────────────────────────────────

/// `#RRGGBB` → [`Color`]。写成 `const fn`，方便在 `const` 上下文里直接用。
pub const fn rgb(hex: u32) -> Color {
    Color {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a: 1.0,
    }
}

/// `#RRGGBB` + alpha → [`Color`]
pub const fn rgba(hex: u32, a: f32) -> Color {
    Color {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a,
    }
}

/// 给已有颜色换一个 alpha。
pub const fn with_alpha(color: Color, a: f32) -> Color {
    Color { a, ..color }
}

/// 线性插值，用于动画与 hover 过渡。
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 字体
// ─────────────────────────────────────────────────────────────────────────────

/// 设计稿用 SF Pro；Linux/Windows 上按系统字体替换链回退。
///
/// Linux 上不能写死 Windows 的 Segoe UI——目标 rootfs 里根本没有这个字体，
/// fontconfig 会退回 DejaVu，字宽和行高都会跟设计稿对不上。ISO 现在随包带
/// Inter（`fonts-inter`），拉丁字形和 SF Pro 最接近；中文由 Noto Sans CJK 兜底。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub const FAMILY_FALLBACK: &str = "Inter";
#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
pub const FAMILY_FALLBACK: &str = "Segoe UI";

/// 大标题在 Windows 上用 Display 变体；Linux 上 Inter 没有单独 family。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub const FAMILY_DISPLAY: &str = "Inter";
#[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
pub const FAMILY_DISPLAY: &str = "Segoe UI Variable Display";

/// 正文字体（13pt 档）
pub const fn body_font(weight: Weight) -> Font {
    Font {
        family: Family::Name(FAMILY_FALLBACK),
        weight,
        ..Font::DEFAULT
    }
}

/// 大标题字体（22pt 以上，用 Display 变体）
pub const fn display_font(weight: Weight) -> Font {
    Font {
        family: Family::Name(FAMILY_DISPLAY),
        weight,
        ..Font::DEFAULT
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 字阶（Text Styles 页）
// ─────────────────────────────────────────────────────────────────────────────

/// Pixso `Text Styles` 页的完整字阶。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextStyle {
    /// 26 / 32
    LargeTitle,
    /// 22 / 26
    Title1,
    /// 17 / 22
    Title2,
    /// 15 / 20
    Title3,
    /// 13 / 16
    Body,
    /// 13 / 16 Semibold
    BodyEmphasized,
    /// 13 / 16 Bold（菜单栏应用名）
    Headline,
    /// 12 / 15
    Callout,
    /// 11 / 14
    Subheadline,
    /// 10 / 13
    Footnote,
    /// 10 / 13
    Caption,
}

impl TextStyle {
    /// (字号, 行高, 字重)
    ///
    /// 字号和行高都过一遍 [`text_scale`]：设置里调「界面字号」时，所有用
    /// `TextStyle` 排的文字一起放大缩小。显式 `.size(..)` 的零散文字
    /// 不受影响，这是有意留的余地——图表、图标字那一类不该跟着变。
    pub fn spec(self) -> (f32, f32, Weight) {
        let scale = text_scale();
        let (size, line, weight) = self.raw_spec();
        ((size * scale).max(8.0), line * scale, weight)
    }

    /// 未缩放的字号表。
    pub const fn raw_spec(self) -> (f32, f32, Weight) {
        match self {
            TextStyle::LargeTitle => (26.0, 32.0, Weight::Bold),
            TextStyle::Title1 => (22.0, 26.0, Weight::Bold),
            TextStyle::Title2 => (17.0, 22.0, Weight::Bold),
            TextStyle::Title3 => (15.0, 20.0, Weight::Semibold),
            TextStyle::Body => (13.0, 16.0, Weight::Normal),
            TextStyle::BodyEmphasized => (13.0, 16.0, Weight::Semibold),
            TextStyle::Headline => (13.0, 16.0, Weight::Bold),
            TextStyle::Callout => (12.0, 15.0, Weight::Normal),
            TextStyle::Subheadline => (11.0, 14.0, Weight::Normal),
            TextStyle::Footnote => (10.0, 13.0, Weight::Normal),
            TextStyle::Caption => (10.0, 13.0, Weight::Medium),
        }
    }

    pub fn size(self) -> f32 {
        self.spec().0
    }

    pub fn line_height(self) -> f32 {
        self.spec().1
    }

    pub fn font(self) -> Font {
        let (size, _, weight) = self.spec();

        if size >= 20.0 {
            display_font(weight)
        } else {
            body_font(weight)
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 几何（Menu Bar and Dock / Menus / Windows 页）
// ─────────────────────────────────────────────────────────────────────────────

/// 所有几何常量，单位是逻辑像素。会把这组值导出成 `metrics.json` 断言。
pub mod metrics {
    /// 菜单栏高度
    pub const MENUBAR_HEIGHT: f32 = 34.0;
    /// 菜单栏左右内边距：Pixso `pad:[5,20,5,10]`
    pub const MENUBAR_PAD_LEFT: f32 = 10.0;
    pub const MENUBAR_PAD_RIGHT: f32 = 20.0;
    /// 苹果按钮 33×24，r4
    pub const APPLE_W: f32 = 33.0;
    pub const APPLE_H: f32 = 24.0;
    /// 菜单标题水平内边距
    pub const MENU_TITLE_PAD: f32 = 8.0;
    /// 右侧状态图标 16×16
    pub const STATUS_ICON: f32 = 16.0;
    pub const STATUS_CELL: f32 = 30.0;
    pub const STATUS_GAP: f32 = 4.0;
    /// 状态点直径：录制中（红）、摄像头/麦克风占用（琥珀）。
    ///
    /// 以前录制点是 8、采集点是 7，两个点挨着出现时一个比另一个大一圈；
    /// 统一到 8，正圆半径就是 `radius::pill(STATUS_DOT)` = 4。
    pub const STATUS_DOT: f32 = 8.0;

    /// 键盘焦点环：2px 强调色描边。
    ///
    /// macOS 的全键盘控制用一圈强调色把「键盘现在停在哪」画出来；菜单行本身
    /// 是整块强调色，不再叠环（见 `menu::selectable`），其余自绘行/格子用它。
    pub const FOCUS_RING: f32 = 2.0;
    /// 焦点环与内容之间的内缩，避免贴着文字。
    pub const FOCUS_INSET: f32 = 2.0;

    /// 菜单面板：r12，内边距 12（横）/ 5（纵）
    pub const MENU_RADIUS: f32 = 12.0;
    pub const MENU_PAD_X: f32 = 12.0;
    pub const MENU_PAD_Y: f32 = 5.0;
    /// 菜单行高 24
    pub const MENU_ROW: f32 = 24.0;
    /// 菜单行圆角 8
    pub const MENU_ROW_RADIUS: f32 = 8.0;
    /// 分隔区高 11（上下各 5 的内边距 + 1px 线）
    pub const MENU_SEPARATOR: f32 = 11.0;
    /// 小标题高 25
    pub const MENU_HEADER: f32 = 25.0;

    /// Dock：高 55，r15，图标 36，单元 36×47，间距 9，内边距 8
    pub const DOCK_HEIGHT: f32 = 55.0;
    /// 玻璃条上方留给「放大后的图标」的高度。macOS 的放大是纯渲染——
    /// 图标向上长、不改变布局，所以 Dock 的内容框要比玻璃条高这么一截。
    pub const DOCK_MAG_ROOM: f32 = 30.0;
    /// 底部 Dock 再往上给「应用名气泡」留的一截（k=1 时 78）。
    ///
    /// 气泡只在悬停图标时出现；这段高度平时是透明的，
    /// 输入区按 `dock::head_room` 扣掉，不会吞桌面点击。
    pub const DOCK_BUBBLE_ROOM: f32 = 78.0;
    pub const DOCK_RADIUS: f32 = 15.0;
    pub const DOCK_ICON: f32 = 36.0;
    pub const DOCK_CELL_H: f32 = 47.0;
    pub const DOCK_GAP: f32 = 9.0;
    pub const DOCK_PAD: f32 = 8.0;
    /// 指示点 4×4，距图标下沿 3
    pub const DOCK_DOT: f32 = 4.0;
    pub const DOCK_DOT_GAP: f32 = 3.0;
    /// 分隔线 1×36
    pub const DOCK_SEPARATOR_W: f32 = 1.0;
    pub const DOCK_SEPARATOR_H: f32 = 36.0;
    /// 放大上限与影响半径（以图标宽为单位）
    pub const DOCK_MAX_SCALE: f32 = 1.8;
    pub const DOCK_MAG_SIGMA: f32 = 1.2;
    pub const DOCK_MAG_RADIUS: i32 = 3;
    /// Dock 距屏幕底部
    pub const DOCK_MARGIN_BOTTOM: f32 = 4.0;

    /// 窗口圆角 16
    pub const WINDOW_RADIUS: f32 = 16.0;
    /// 标题区 52，Compact 40
    pub const TITLEBAR: f32 = 52.0;
    pub const TITLEBAR_COMPACT: f32 = 40.0;
    /// 侧栏宽 240
    pub const SIDEBAR: f32 = 240.0;
    /// 红绿灯：圆点 14，组宽 68，间距 13，左边距 20，命中区 22
    pub const TRAFFIC_DOT: f32 = 14.0;
    pub const TRAFFIC_GAP: f32 = 13.0;
    pub const TRAFFIC_LEFT: f32 = 20.0;
    pub const TRAFFIC_HIT: f32 = 22.0;

    /// 通知 344×77，r20，图标 32
    pub const NOTIFICATION_W: f32 = 344.0;
    pub const NOTIFICATION_H: f32 = 77.0;
    pub const NOTIFICATION_RADIUS: f32 = 20.0;
    pub const NOTIFICATION_ICON: f32 = 32.0;
    /// 通知右边距与顶部（菜单栏下）间距
    pub const NOTIFICATION_MARGIN: f32 = 12.0;
    pub const NOTIFICATION_TOP: f32 = 42.0;

    /// 控制中心：宽 320，两列，卡片 152×76，r16
    pub const CC_WIDTH: f32 = 320.0;
    pub const CC_CARD_W: f32 = 148.0;
    pub const CC_CARD_H: f32 = 76.0;
    pub const CC_CARD_RADIUS: f32 = 16.0;
    pub const CC_PAD: f32 = 8.0;
    pub const CC_GAP: f32 = 8.0;

    /// Spotlight：宽 680，输入框 56，结果行 44，预览 320
    pub const SPOTLIGHT_W: f32 = 680.0;
    pub const SPOTLIGHT_INPUT_H: f32 = 56.0;
    pub const SPOTLIGHT_ROW_H: f32 = 44.0;
    pub const SPOTLIGHT_RADIUS: f32 = 18.0;

    /// 控件基准高 24，圆角 6
    pub const CONTROL_H: f32 = 24.0;
    pub const CONTROL_RADIUS: f32 = 6.0;

    /// 玻璃
    pub const GLASS_BLUR: f32 = 30.0;
    pub const GLASS_RADIUS: f32 = 16.0;
}

// ─────────────────────────────────────────────────────────────────────────────
// 圆角档位
// ─────────────────────────────────────────────────────────────────────────────

/// 圆角档位：全仓只认这几档。
///
/// 以前每个应用各写各的：同一类控件在设置里是 7、在访达里是 6、在计算器里是 9，
/// 三个窗口并排时按钮的圆角肉眼可见地不齐。这里把「控件圆角」收成一组令牌，
/// 新的界面只从这里取；`aqua-shell::visual_consistency` 的单测会拦住新写的
/// 裸数字（正圆用 [`pill`]，不算裸值）。
///
/// | 档位 | 值 | 用在哪 |
/// |---|---|---|
/// | [`NONE`] | 0 | 贴着窗口边的面板（侧栏内侧、工具栏底、全宽行） |
/// | [`SMALL`] | 4 | 小胶囊、色板、菜单栏里的小方块 |
/// | [`CONTROL`] | 6 | 输入框、按钮、侧栏行、列表行（`metrics::CONTROL_RADIUS`） |
/// | [`ROW`] | 8 | 菜单行、键帽、列表选中（`metrics::MENU_ROW_RADIUS`） |
/// | [`CARD`] | 10 | 设置卡片、信息卡、照片卡 |
/// | [`PANEL`] | 12 | 菜单面板、弹窗、气泡（`metrics::MENU_RADIUS`） |
/// | [`WINDOW`] | 16 | 窗口、玻璃浮层（`metrics::WINDOW_RADIUS`） |
/// | [`NOTIFICATION`] | 20 | 通知卡（`metrics::NOTIFICATION_RADIUS`） |
pub mod radius {
    pub const NONE: f32 = 0.0;
    pub const SMALL: f32 = 4.0;
    pub const CONTROL: f32 = crate::metrics::CONTROL_RADIUS;
    pub const ROW: f32 = crate::metrics::MENU_ROW_RADIUS;
    pub const CARD: f32 = 10.0;
    pub const PANEL: f32 = crate::metrics::MENU_RADIUS;
    pub const WINDOW: f32 = crate::metrics::WINDOW_RADIUS;
    pub const NOTIFICATION: f32 = crate::metrics::NOTIFICATION_RADIUS;

    pub const fn pill(height: f32) -> f32 {
        height * 0.5
    }

    /// 允许出现的圆角值（`aqua-shell::visual_consistency` 拿它做白名单）。
    pub const SCALE: [f32; 8] = [NONE, SMALL, CONTROL, ROW, CARD, PANEL, WINDOW, NOTIFICATION];
}

/// 系统状态色：指示红、采集琥珀。
///
/// 这类颜色**故意不进 `Palette`**。它们不是"表面/文字"，而是"状态指示灯"——
/// 录制中的红点、摄像头/麦克风占用点、废纸篓满、强制退出底色，在浅色和深色
/// 主题下都该是同一个值；跟着主题走反而会出现"深色模式下红灯发暗、看着像待机"。
///
/// 之前四个地方各挑了一个红：`#D94038`（电量低）、`#EB3A38`（录制）、
/// `#F23D33`（废纸篓）、`#E63838`（强制退出），并排看是四种红。
pub mod status {
    use iced::Color;

    /// 录制中 / 危险提示（= 浅色 `Palette::red`，`#FF3B30`）
    pub const DANGER: Color = crate::rgb(0xFF3B30);
    /// 摄像头 / 麦克风占用（macOS 的橙，`#FF9500`）
    pub const AMBER: Color = crate::rgb(0xFF9500);

    /// 全部状态色，供守卫测试遍历。
    pub const ALL: [Color; 2] = [DANGER, AMBER];
}

// ─────────────────────────────────────────────────────────────────────────────
// 调色板
// ─────────────────────────────────────────────────────────────────────────────

/// 外观模式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Light,
    Dark,
}

impl Mode {
    pub fn toggled(self) -> Self {
        match self {
            Mode::Light => Mode::Dark,
            Mode::Dark => Mode::Light,
        }
    }

    pub fn is_dark(self) -> bool {
        matches!(self, Mode::Dark)
    }
}

/// 一套颜色令牌。Light / Dark 各一份，字段一一对应。
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    // 强调色（Colors 页 · Accents）
    pub accent: Color,
    pub red: Color,
    pub orange: Color,
    pub yellow: Color,
    pub green: Color,
    pub mint: Color,
    pub teal: Color,
    pub cyan: Color,
    pub blue: Color,
    pub indigo: Color,
    pub purple: Color,
    pub pink: Color,
    pub brown: Color,
    pub gray: Color,

    // 文字（Text 主/次/三/四/五）
    pub label: Color,
    pub label_secondary: Color,
    pub label_tertiary: Color,
    pub label_quaternary: Color,
    pub label_quinary: Color,
    pub label_on_accent: Color,

    // 填充（Fills 主/次/三）
    pub fill_primary: Color,
    pub fill_secondary: Color,
    pub fill_tertiary: Color,

    // 表面
    pub window_bg: Color,
    pub window_bg_inactive: Color,
    pub sidebar_bg: Color,
    /// 未聚焦窗口的侧栏
    pub sidebar_bg_inactive: Color,
    pub titlebar_bg: Color,
    pub content_bg: Color,
    pub menubar_bg: Color,
    pub menu_bg: Color,
    pub popover_bg: Color,
    pub dock_tint: Color,

    // 线
    pub separator: Color,
    pub separator_strong: Color,

    // 控件
    pub selection: Color,
    pub selection_unfocused: Color,
    pub control_bg: Color,
    pub control_border: Color,
    pub card_bg: Color,

    // 玻璃高光
    pub glass_top: Color,
    pub glass_bottom: Color,
    pub glass_edge: Color,
    /// 未聚焦窗口的红绿灯
    pub traffic_inactive: Color,
    /// 键盘焦点环（强调色的半透明版；描边本身要压得住壁纸和玻璃）
    pub focus_ring: Color,
    /// 模态面板背后的压暗层（文件选择器 / 连接服务器 / 确认框共用）
    pub scrim: Color,
}

impl Palette {
    /// `Colors` 页 Light 列
    pub const LIGHT: Palette = Palette {
        accent: rgb(0x007AFF),
        red: rgb(0xFF3B30),
        orange: rgb(0xFF9500),
        yellow: rgb(0xFFCC00),
        green: rgb(0x28CD41),
        mint: rgb(0x00C7BE),
        teal: rgb(0x59ADC4),
        cyan: rgb(0x55BEF0),
        blue: rgb(0x007AFF),
        indigo: rgb(0x5856D6),
        purple: rgb(0xAF52DE),
        pink: rgb(0xFF2D55),
        brown: rgb(0xA2845E),
        gray: rgb(0x8E8E93),

        label: rgba(0x000000, 0.85),
        label_secondary: rgba(0x000000, 0.50),
        label_tertiary: rgba(0x000000, 0.25),
        label_quaternary: rgba(0x000000, 0.10),
        label_quinary: rgba(0x000000, 0.05),
        label_on_accent: Color::WHITE,

        fill_primary: rgba(0x000000, 0.10),
        fill_secondary: rgba(0x000000, 0.08),
        fill_tertiary: rgba(0x000000, 0.05),

        window_bg: rgb(0xFFFFFF),
        window_bg_inactive: rgb(0xFAFAFA),
        sidebar_bg: rgb(0xF0F0F0),
        sidebar_bg_inactive: rgb(0xFAFAFA),
        titlebar_bg: rgb(0xFFFFFF),
        content_bg: rgb(0xFFFFFF),
        menubar_bg: rgba(0xFFFFFF, 0.06),
        menu_bg: rgb(0xF2F2F2),
        popover_bg: rgb(0xF6F6F6),
        dock_tint: rgba(0x1A1A1A, 0.55),

        separator: rgba(0x000000, 0.10),
        separator_strong: rgba(0x000000, 0.16),

        selection: rgb(0x0069F9),
        selection_unfocused: rgb(0xE6E6E6),
        control_bg: rgb(0xFFFFFF),
        control_border: rgba(0x000000, 0.12),
        card_bg: rgba(0xFFFFFF, 0.62),

        glass_top: rgba(0xF8F8F8, 0.99),
        glass_bottom: rgba(0xEFEFEF, 0.98),
        glass_edge: rgba(0xFFFFFF, 0.85),
        traffic_inactive: rgb(0xD8D8D8),
        focus_ring: rgba(0x007AFF, 0.55),
        scrim: rgba(0x000000, 0.28),
    };

    /// `Colors` 页 Dark 列（`… - Dark` 后缀的那组）
    pub const DARK: Palette = Palette {
        accent: rgb(0x0A84FF),
        red: rgb(0xFF453A),
        orange: rgb(0xFF9F0A),
        yellow: rgb(0xFFD60A),
        green: rgb(0x32D74B),
        mint: rgb(0x66D4CF),
        teal: rgb(0x6AC4DC),
        cyan: rgb(0x5AC8F5),
        blue: rgb(0x0A84FF),
        indigo: rgb(0x5E5CE6),
        purple: rgb(0xBF5AF2),
        pink: rgb(0xFF375F),
        brown: rgb(0xAC8E68),
        gray: rgb(0x98989D),

        label: rgba(0xFFFFFF, 0.85),
        label_secondary: rgba(0xFFFFFF, 0.55),
        label_tertiary: rgba(0xFFFFFF, 0.30),
        label_quaternary: rgba(0xFFFFFF, 0.14),
        label_quinary: rgba(0xFFFFFF, 0.07),
        label_on_accent: Color::WHITE,

        fill_primary: rgba(0xFFFFFF, 0.14),
        fill_secondary: rgba(0xFFFFFF, 0.10),
        fill_tertiary: rgba(0xFFFFFF, 0.06),

        window_bg: rgb(0x1E1E1E),
        window_bg_inactive: rgb(0x1A1A1A),
        sidebar_bg: rgb(0x232323),
        sidebar_bg_inactive: rgb(0x1E1E1E),
        titlebar_bg: rgb(0x3C3C3C),
        content_bg: rgb(0x1E1E1E),
        menubar_bg: rgba(0x000000, 0.20),
        menu_bg: rgb(0x282828),
        popover_bg: rgb(0x282828),
        dock_tint: rgba(0x121212, 0.55),

        separator: rgba(0xFFFFFF, 0.12),
        separator_strong: rgba(0xFFFFFF, 0.18),

        selection: rgb(0x0A82FF),
        selection_unfocused: rgb(0x282828),
        control_bg: rgb(0x3C3C3C),
        control_border: rgba(0xFFFFFF, 0.14),
        card_bg: rgba(0x3C3C3C, 0.55),

        glass_top: rgba(0x323232, 1.0),
        glass_bottom: rgba(0x2A2A2A, 1.0),
        glass_edge: rgba(0xFFFFFF, 0.18),
        traffic_inactive: rgb(0x4A4A4A),
        focus_ring: rgba(0x0A84FF, 0.65),
        scrim: rgba(0x000000, 0.46),
    };

    pub fn of(mode: Mode) -> Palette {
        match mode {
            Mode::Light => Self::LIGHT,
            Mode::Dark => Self::DARK,
        }
    }

    /// 换强调色：`accent` 与聚焦选中一起换（macOS 的 Appearance 里选什么，
    /// 侧栏图标、选中行、按钮就跟着变）。
    pub fn with_accent(mut self, accent: Color) -> Self {
        self.accent = accent;
        self.selection = accent;
        self
    }

    /// 交通灯三色，与 `Colors` 页 Accents 一致
    pub fn traffic(&self, kind: TrafficLight) -> Color {
        match kind {
            TrafficLight::Close => self.red,
            TrafficLight::Minimize => self.yellow,
            TrafficLight::Zoom => self.green,
        }
    }
}

/// 交通灯
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrafficLight {
    Close,
    Minimize,
    Zoom,
}

impl TrafficLight {
    pub const ALL: [TrafficLight; 3] = [
        TrafficLight::Close,
        TrafficLight::Minimize,
        TrafficLight::Zoom,
    ];
}

// ─────────────────────────────────────────────────────────────────────────────
// 阴影（Materials 页）
// ─────────────────────────────────────────────────────────────────────────────

/// 阴影档位，对应 `Shadows - Light/*`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elevation {
    /// 窗口：0 0 3 @55% + 0 36 100 @40%
    Window,
    /// 次级：0 0 3 @55% + 0 8 40 @25%
    Menu,
    /// 三级：0 0 3 @55% + 0 36 100 @25%
    Popover,
    /// 四级：0 0 3 @55% + 0 4 20 @25%
    Card,
}

impl Elevation {
    /// 主阴影（iced 每层只画一个 Shadow，另一层由外框容器补）
    pub const fn primary(self) -> (f32, f32, f32, f32) {
        // (offset_y, blur, alpha, spread 感)
        match self {
            // 窗口的投影：`0 8 22 @30%`。
            //
            // 设计稿那套是「0 36 100 @40%」——在 Pixso 里当静态图好看，真机上是一块
            // 跟着窗口跑的灰纱：100 的模糊在 vello-cpu 里是 2.5σ≈250px 的光晕，
            // 而窗口表面只给它留了 100px，于是光晕被表面边界硬切成一条直线，
            // 桌面上看起来就是「应用四周有一层透明遮罩 + 边界处的残影」。
            // 22 的模糊在 64px 的余量里能完整落地，肉眼看和 macOS 的小投影一致。
            Elevation::Window => (8.0, 22.0, 0.30, 0.0),
            Elevation::Menu => (8.0, 40.0, 0.25, 0.0),
            // 浮层（Spotlight / 菜单）也用同一套收敛过的光晕，理由同上
            Elevation::Popover => (18.0, 46.0, 0.28, 0.0),
            Elevation::Card => (4.0, 20.0, 0.25, 0.0),
        }
    }

    /// 紧贴边缘的那层「接触阴影」，macOS 靠它把浮层压住
    pub const fn contact(self) -> (f32, f32) {
        (3.0, 0.55)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 组合
// ─────────────────────────────────────────────────────────────────────────────

/// 主题对象：调色板 + 模式。视图层只依赖它。
#[derive(Debug, Clone, Copy)]
pub struct Aqua {
    pub mode: Mode,
    pub palette: Palette,
}

impl Default for Aqua {
    fn default() -> Self {
        Self::light()
    }
}

impl Aqua {
    pub const fn light() -> Self {
        Self {
            mode: Mode::Light,
            palette: Palette::LIGHT,
        }
    }

    pub const fn dark() -> Self {
        Self {
            mode: Mode::Dark,
            palette: Palette::DARK,
        }
    }

    pub fn new(mode: Mode) -> Self {
        Self {
            mode,
            palette: Palette::of(mode),
        }
    }

    /// 换强调色（设置里 Appearance 那一栏用）
    pub fn with_accent(mut self, accent: Color) -> Self {
        self.palette = self.palette.with_accent(accent);
        self
    }

    /// 辅助功能：高对比度。把正文/次级文字、分隔线和控件描边拉到纯黑/纯白，
    /// 同时把卡片与浮层改成实底，避免半透明叠色把边界吃掉。
    pub fn with_high_contrast(mut self) -> Self {
        let dark = self.mode.is_dark();
        let ink = if dark { rgb(0xFFFFFF) } else { rgb(0x000000) };
        let paper = if dark { rgb(0x000000) } else { rgb(0xFFFFFF) };

        self.palette.label = ink;
        self.palette.label_secondary = with_alpha(ink, 0.78);
        self.palette.label_tertiary = with_alpha(ink, 0.55);
        self.palette.separator = with_alpha(ink, 0.45);
        self.palette.separator_strong = ink;
        self.palette.control_border = with_alpha(ink, 0.65);
        self.palette.fill_primary = with_alpha(ink, 0.18);
        self.palette.fill_secondary = with_alpha(ink, 0.12);
        self.palette.fill_tertiary = with_alpha(ink, 0.08);
        self.palette.window_bg = paper;
        self.palette.content_bg = paper;
        self.palette.card_bg = paper;
        self.palette.menu_bg = paper;
        self.palette.popover_bg = paper;
        // 菜单栏也要实底：半透明栏在亮壁纸/花壁纸上会把对比度拉下来，
        // 高对比度下不允许透出壁纸。
        self.palette.menubar_bg = paper;
        self.palette.selection = with_alpha(self.palette.accent, 0.55);
        // 高对比度下焦点环也用实色强调色：半透明环压在深色玻璃上会糊掉。
        self.palette.focus_ring = self.palette.accent;
        self
    }

    /// 辅助功能：降低透明度。菜单栏、菜单、浮层、卡片和 Dock 全部改成实底，
    /// 桌面壁纸不再从半透明材质里透出来。
    pub fn with_reduced_transparency(mut self) -> Self {
        let paper = self.palette.window_bg;
        self.palette.menubar_bg = paper;
        self.palette.menu_bg = paper;
        self.palette.popover_bg = paper;
        self.palette.card_bg = with_alpha(self.palette.card_bg, 1.0);
        self.palette.sidebar_bg = with_alpha(self.palette.sidebar_bg, 1.0);
        self.palette.titlebar_bg = with_alpha(self.palette.titlebar_bg, 1.0);
        self.palette.fill_primary = with_alpha(self.palette.fill_primary, 1.0);
        self.palette.fill_secondary = with_alpha(self.palette.fill_secondary, 1.0);
        self.palette.fill_tertiary = with_alpha(self.palette.fill_tertiary, 1.0);
        self.palette.glass_top = with_alpha(self.palette.glass_top, 1.0);
        self.palette.glass_bottom = with_alpha(self.palette.glass_bottom, 1.0);
        self.palette.dock_tint = if self.mode.is_dark() {
            rgb(0x1C1C1E)
        } else {
            rgb(0xF2F2F7)
        };
        self
    }

    pub fn toggled(self) -> Self {
        Self::new(self.mode.toggled())
    }

    pub fn is_dark(self) -> bool {
        self.mode.is_dark()
    }

    // 常用简写
    pub fn text(self) -> Color {
        self.palette.label
    }

    pub fn text_dim(self) -> Color {
        self.palette.label_secondary
    }

    pub fn accent(self) -> Color {
        self.palette.accent
    }

    /// 菜单/浮层玻璃用的渐变两端
    pub fn glass(self) -> (Color, Color) {
        (self.palette.glass_top, self.palette.glass_bottom)
    }
}

/// 导出成 `metrics.json` 用的键值对，方便 的令牌断言。
pub fn metrics_table() -> Vec<(&'static str, f32)> {
    use metrics::*;

    vec![
        ("menubar.height", MENUBAR_HEIGHT),
        ("menubar.status_dot", STATUS_DOT),
        ("menu.row", MENU_ROW),
        ("menu.radius", MENU_RADIUS),
        ("window.radius", WINDOW_RADIUS),
        ("window.titlebar", TITLEBAR),
        ("window.sidebar", SIDEBAR),
        ("traffic.dot", TRAFFIC_DOT),
        ("traffic.group", TRAFFIC_DOT * 3.0 + TRAFFIC_GAP * 2.0),
        ("traffic.gap", TRAFFIC_GAP),
        ("dock.height", DOCK_HEIGHT),
        ("dock.radius", DOCK_RADIUS),
        ("dock.icon", DOCK_ICON),
        ("dock.dot", DOCK_DOT),
        ("dock.cell", DOCK_CELL_H),
        ("notification.width", NOTIFICATION_W),
        ("notification.height", NOTIFICATION_H),
        ("notification.radius", NOTIFICATION_RADIUS),
        ("control.height", CONTROL_H),
        ("control.radius", CONTROL_RADIUS),
        // 圆角档位：`radius` 模块是唯一来源，导出给外部样式表（gtk.css）时按这份走。
        ("radius.small", crate::radius::SMALL),
        ("radius.control", crate::radius::CONTROL),
        ("radius.row", crate::radius::ROW),
        ("radius.card", crate::radius::CARD),
        ("radius.panel", crate::radius::PANEL),
        ("radius.window", crate::radius::WINDOW),
        ("radius.notification", crate::radius::NOTIFICATION),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_match_design() {
        use metrics::*;

        assert_eq!(MENUBAR_HEIGHT, 34.0);
        assert_eq!(WINDOW_RADIUS, 16.0);
        assert_eq!(DOCK_HEIGHT, 55.0);
        assert_eq!(DOCK_ICON, 36.0);
        assert_eq!(DOCK_DOT, 4.0);
        assert_eq!(TRAFFIC_DOT, 14.0);
        assert_eq!(TRAFFIC_DOT * 3.0 + TRAFFIC_GAP * 2.0, 68.0);
        assert_eq!(MENU_ROW, 24.0);
        assert_eq!(NOTIFICATION_W, 344.0);
        assert_eq!(NOTIFICATION_H, 77.0);
        assert_eq!(CONTROL_H, 24.0);
    }

    #[test]
    fn text_scale() {
        assert_eq!(TextStyle::Body.size(), 13.0);
        assert_eq!(TextStyle::Body.line_height(), 16.0);
        assert_eq!(TextStyle::LargeTitle.size(), 26.0);
        assert_eq!(TextStyle::Footnote.size(), 10.0);
    }

    /// 圆角档位必须和几何常量一一对上：将来谁把 `metrics` 里的 6 改成 7，
    /// 这里先红，不会等到界面上才发现控件圆角又漂了。
    #[test]
    fn radius_scale_matches_geometry() {
        use radius::*;

        assert_eq!(CONTROL, metrics::CONTROL_RADIUS);
        assert_eq!(ROW, metrics::MENU_ROW_RADIUS);
        assert_eq!(PANEL, metrics::MENU_RADIUS);
        assert_eq!(WINDOW, metrics::WINDOW_RADIUS);
        assert_eq!(NOTIFICATION, metrics::NOTIFICATION_RADIUS);

        // 档位必须严格递增，别出现两个同名同值的档。
        let mut sorted = SCALE;
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(sorted, SCALE, "圆角档位要从小到大排");

        // 正圆/胶囊只由高度算，不额外占一档。
        assert_eq!(pill(26.0), 13.0);
        assert_eq!(pill(64.0), 32.0);
        assert_eq!(pill(6.0), 3.0);
    }
}
