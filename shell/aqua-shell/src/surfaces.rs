//! 表面表：一块 layer surface 就是这里的一条记录。
//!
//! 以前 `desktop::view` 是一个整屏的 `stack![]`——谁在第几层、画在哪个坐标，
//! 全藏在那个函数的调用顺序里。要真正上 layer shell，这些信息必须先变成数据：
//! 每块表面有自己的坐标、自己的尺寸、自己的可交互区域，事件才能按坐标路由回去。
//!
//! 这一层是**平台中立**的：Windows 上它喂给离屏出图（`--shot`）和测试，
//! Linux 上它喂给 `LayerHost` 逐个 `create`。两边共用同一份表，几何就不会走偏。
//!
//! 下拉菜单、控制中心、Spotlight 的高度由内容决定（菜单有几项就多高），
//! 尺寸不能写死：宿主每帧用 iced 的 layout 量一次，结果通过 [`Overlays`]
//! 传进来，表面表只负责把它摆到对的位置。

// 这一层的交互入口（`interactive`/`namespace`/`label`/`Rect::contains`）
// 现在只有测试和 `host::dispatch` 在用；真正的键盘焦点与 hit-test 循环要等
// Linux 上的 `LayerHost` 接上。与其让编译器一直报「没被用过」，不如在这里
// 统一豁免，别把真警告淹掉。
#![allow(dead_code)]

use aqua_theme::metrics;
use iced::{Element, Length};

use crate::app::{App, Message, view_h, view_w};
use crate::{apps, dock, menubar, notification, osd, window};
use aqua_ui::IntoElement;

/// 键盘事件该给哪块表面。
///
/// **由状态决定，不看 z 序**。以前 `SurfaceHost` 的兜底是「最上面那块可交互
/// 表面」，于是通知/控制中心一存在，键盘就落到它们身上——它们根本不吃键盘。
/// 现在只有两处要键盘：Spotlight（打字、↑↓、回车）和打开的菜单（↑↓ 走项、
/// 回车执行、←→ 换菜单）。控制中心、通知、Dock、菜单栏都是纯指针的。
/// Linux 上把窗口、Dock、菜单栏与所有浮层合成到**一块** layer surface。
///
/// 这不只是性能选择：layer-shell 同一层里没有 raise 请求，窗口置前只能整组
/// 销毁重建；实测连续打开第 3~5 个应用时 sway 会在 surface 增删与指针设备
/// 的交互中直接崩溃。合成成一块以后 z 序由 iced 的 `stack` 决定，增删窗口
/// 不再碰合成器表面，稳定性和拖拽都回到单窗口路径。
///
/// Windows 保留多表面，用于像素对比与单表面回归；Linux 走合成。
///
/// 真机实测：合成模式虽然省掉了「窗口置前要整组重建」，但代价是
/// **每一次输入都要重画整块 1600×900**（`[perf] paint Desktop 1600x900 42ms`），
/// 菜单点击的反馈能滞后一秒以上，拖拽更是没法看。多表面模式下拖窗口是
/// 改 margins 让合成器自己搬，客户端一帧都不用画，手感差一个数量级。
/// 所以这里退回多表面；合成模式的 `view_composite` 保留给以后做脏矩形再说。
pub const fn composite() -> bool {
    false
}

pub fn keyboard_target(app: &App) -> Option<Kind> {
    // Linux 合成模式只有一块交互表面：窗口、Dock、菜单栏、浮层全在里面，
    // 键盘永远交给它，再由 iced 的 widget 焦点决定具体落到哪个输入框。
    if composite() {
        return Some(Kind::Desktop);
    }
    if app.session.asleep() {
        Some(Kind::Session)
    } else if app.polkit.is_some()
        || app.confirm.is_some()
        || app.print.is_some()
        || app.connect.is_some()
        || app.access.is_some()
        || app.chooser.is_some()
    {
        // 授权卡片/确认框要能打字（密码）、回车提交、Esc 取消，
        // 文件选择面板更要独占键盘（↑↓ 选、回车确认、存储名要收字），
        // 而且它们盖在一切之上，键盘必须跟着走。
        Some(Kind::Modal)
    } else if app.status_menu.is_some() {
        Some(Kind::StatusMenu)
    } else if app.submenu.is_some() {
        Some(Kind::Submenu)
    } else if app.context.is_some() {
        Some(Kind::ContextMenu)
    } else if app.dock_stack.is_some() {
        Some(Kind::DockStack)
    } else if app.spotlight_open {
        Some(Kind::Spotlight)
    } else if app.open_menu.is_some() {
        Some(Kind::Menu)
    } else if app.launchpad_open || app.force_quit_open {
        Some(Kind::Launchpad)
    } else {
        // 有窗口在前台：键盘（以及 text-input-v3）交给它。
        app.windows
            .iter()
            .find(|model| model.id == app.focused && !model.minimized)
            .map(|model| Kind::Window(model.id))
    }
}

/// 表面的身份，同时是运行器的 key
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// 壁纸：铺满输出。**接输入**——点桌面要关掉菜单/控制中心/Spotlight，
    /// 这是它唯一的事（指针移动仍然不喂给它的 widget 树，见 `host::dispatch`）
    Wallpaper,
    /// 副屏壁纸（参数是 [`screens`] 里的下标）。每块输出一张：layer surface
    /// 只能挂在一块输出上，不各给一张，副屏就只剩黑底。
    WallpaperOn(u8),
    /// Linux 合成模式：窗口 + Dock + 菜单栏 + 所有浮层，一整块表面。
    Desktop,
    /// 一个应用窗口。存的是**窗口 id** 而不是下标：窗口一置顶，`Vec` 顺序就变了，
    /// 按下标当 key 会让运行器跟着换人，滚动位置、输入框里的字全丢。
    Window(u64),
    /// 真实窗口（GTK/Qt，niri 管的那些）的**外挂标题栏**。存的是 niri 的窗口 id。
    ///
    /// 外挂标题栏的产物：窗口本体留在 niri 的普通层，这条标题栏是外壳自己画的
    /// layer surface，挂 Overlay 层——所以在真实窗口之上、又和 Dock/菜单栏
    /// 不抢同一层。一个窗口一块表面（不是一整块打通的）：输入区天然等于
    /// 标题栏那一条，点击能穿透到窗口内容，不用手写 input region 求并集。
    Frame(u64),
    Dock,
    /// 屏幕底边 4px 的透明触发条：Dock 自动隐藏时接指针进事件
    DockTrigger,
    /// 主屏菜单栏
    Menubar,
    /// 副屏菜单栏（参数是 [`screens`] 里的下标）
    MenubarOn(u8),
    /// 通知栈（最多三张，作为一个表面）
    Notification,
    /// 音量/亮度 OSD：贴底居中、不接输入
    Osd,
    /// 概览打开时的底部工作区导航条：niri 工作区的只读投影（序号 + 窗口数），
    /// 点一下切过去。平时不进场景。
    WorkspaceBar,
    /// 下拉菜单：高度按项数量，位置贴着自己的标题
    Menu,
    /// 副屏上弹出的下拉菜单（在哪个屏点的就开在哪个屏）
    MenuOn(u8),
    /// 控制中心：右上角、菜单栏下方
    ControlCenter,
    /// 状态格下拉面板（Wi-Fi / 蓝牙 / 声音 / 电池 / 输入法 / 天气）
    StatusMenu,
    /// Spotlight：顶部居中（layer 只锚 TOP 时合成器自动水平居中）
    Spotlight,
    /// 启动台 / 强制退出：铺满屏幕的应用网格
    Launchpad,
    /// Dock 叠放展开面板：铺满屏幕的透明背板 + 贴在 Dock 上沿的网格
    DockStack,
    /// 锁屏 / 关机等会话页面：覆盖一切
    Session,
    /// 副屏会话页面（参数是 [`screens`] 下标）
    SessionOn(u8),
    /// 右键菜单：位置由 `ContextMenu` 决定，高度按内容量
    ContextMenu,
    /// 二级菜单（菜单栏下拉 / 右键菜单里的「共享」「打开方式」…）：
    /// 贴在父面板右边，独立表面，压在父菜单之上。
    Submenu,
    /// 空闲压暗：一层半透明黑纱铺满输出，点一下就醒。
    ///
    /// 为什么不改真实亮度：`brightness` 要先写 sysfs/DDC，写坏了（权限、驱动、
    /// 外接屏不支持）屏幕就可能留在半黑里，而这层黑纱只是画出来的，进程一退就没了。
    Dim,
    /// 副屏空闲压暗
    DimOn(u8),
    /// 模态卡片：polkit 认证 / 确认框共用一块表面（macOS 的授权也是同一种卡片）。
    Modal,
    /// 剪贴板历史浮层
    Clipboard,
}

impl Kind {
    /// 命中测试用的层级：数字大的压在数字小的上面。
    ///
    /// 数值对着 layer-shell 的层来：壁纸/窗口在 Bottom，Dock/菜单栏在 Top，
    /// 通知、下拉菜单、右键菜单在 Overlay。`hit` 靠它判断「窗口矩形盖住 Dock」
    /// 时该把点击给谁——只按矩形取最后一块，Dock 会被窗口整个吞掉。
    pub const fn z(self) -> u8 {
        match self {
            Self::Wallpaper | Self::WallpaperOn(_) => 0,
            Self::Desktop => 1,
            Self::Window(_) => 1,
            // 真实窗口的标题栏压在普通窗口之上，但仍然让给下拉菜单/Spotlight
            Self::Frame(_) => 3,
            Self::Dock | Self::DockTrigger | Self::Menubar | Self::MenubarOn(_) => 2,
            Self::Notification | Self::ControlCenter | Self::Osd => 3,
            // 工作区条和菜单栏 / Dock 同层（Top），但要压住被缩小的真实窗口。
            Self::WorkspaceBar => 2,
            Self::Menu | Self::MenuOn(_) | Self::ContextMenu | Self::StatusMenu => 4,
            Self::Submenu => 5,
            Self::Spotlight | Self::Launchpad | Self::DockStack => 5,
            // 压暗盖住菜单栏与浮层（否则「暗了但菜单栏还全亮」会很怪），
            // 剪贴板浮层和 Spotlight 同层。
            Self::Dim | Self::DimOn(_) | Self::Clipboard => 5,
            // 授权卡片必须盖住菜单/Spotlight，但让给锁屏
            Self::Modal => 6,
            Self::Session | Self::SessionOn(_) => 7,
        }
    }

    /// 对应的 layer-shell namespace（`aqua_layer::namespaces` 里那几个）
    pub const fn namespace(self) -> Option<&'static str> {
        match self {
            Self::Wallpaper | Self::WallpaperOn(_) => Some(aqua_layer::namespaces::WALLPAPER),
            Self::Desktop => Some("aqua-desktop"),
            Self::Window(_) => None,
            Self::Frame(_) => Some("aqua-frame"),
            Self::Dock => Some(aqua_layer::namespaces::DOCK),
            Self::DockTrigger => Some("aqua-dock-trigger"),
            Self::Menubar | Self::MenubarOn(_) => Some(aqua_layer::namespaces::MENUBAR),
            Self::Notification => Some(aqua_layer::namespaces::NOTIFICATION),
            Self::Osd => Some("aqua-osd"),
            Self::WorkspaceBar => Some("aqua-workspace-bar"),
            Self::Menu | Self::MenuOn(_) => Some(aqua_layer::namespaces::MENU),
            Self::ControlCenter => Some(aqua_layer::namespaces::CONTROL_CENTER),
            Self::StatusMenu => Some("aqua-status-menu"),
            Self::Spotlight => Some(aqua_layer::namespaces::SPOTLIGHT),
            Self::Launchpad => Some("aqua-launchpad"),
            Self::DockStack => Some("aqua-dock-stack"),
            Self::Session | Self::SessionOn(_) => Some("aqua-session"),
            Self::ContextMenu => Some("aqua-context-menu"),
            Self::Submenu => Some("aqua-submenu"),
            Self::Dim | Self::DimOn(_) => Some("aqua-dim"),
            Self::Modal => Some("aqua-modal"),
            Self::Clipboard => Some("aqua-clipboard"),
        }
    }

    /// 日志/错误里用的短名
    pub const fn label(self) -> &'static str {
        match self {
            Self::Wallpaper | Self::WallpaperOn(_) => "wallpaper",
            Self::Desktop => "desktop",
            Self::Window(_) => "window",
            Self::Frame(_) => "frame",
            Self::Dock => "dock",
            Self::DockTrigger => "dock-trigger",
            Self::Menubar | Self::MenubarOn(_) => "menubar",
            Self::Notification => "notification",
            Self::Osd => "osd",
            Self::WorkspaceBar => "workspace-bar",
            Self::Menu | Self::MenuOn(_) => "menu",
            Self::ControlCenter => "control-center",
            Self::StatusMenu => "status-menu",
            Self::Spotlight => "spotlight",
            Self::Launchpad => "launchpad",
            Self::DockStack => "dock-stack",
            Self::Session | Self::SessionOn(_) => "session",
            Self::ContextMenu => "context-menu",
            Self::Submenu => "submenu",
            Self::Dim | Self::DimOn(_) => "dim",
            Self::Modal => "modal",
            Self::Clipboard => "clipboard",
        }
    }
}

/// 一块输出（逻辑像素，左上角是它在全局屏幕空间里的位置）。
///
/// 名字来自 niri 的 IPC；Windows / `--shot` 上没有输出，`name` 是 `None`，
/// 这时所有表面都交给合成器（因为根本没有多屏）。
#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    pub name: Option<String>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// 当前有哪些输出。
///
/// 主屏 = 左上角在 (0,0) 的那块（没有就退回第一块）。主屏的尺寸就是
/// [`view_w`]/[`view_h`]，其它屏只放壁纸和菜单栏。
pub fn screens(app: &App) -> Vec<Screen> {
    let live: Vec<Screen> = app
        .niri
        .outputs
        .iter()
        .filter(|output| output.width > 0 && output.height > 0)
        .map(|output| Screen {
            name: Some(output.name.clone()),
            x: output.x as f32,
            y: output.y as f32,
            width: output.width as f32,
            height: output.height as f32,
        })
        .collect();

    if live.is_empty() {
        return vec![Screen {
            name: None,
            x: 0.0,
            y: 0.0,
            width: view_w(),
            height: view_h(),
        }];
    }
    live
}

/// 主屏在 [`screens`] 里的下标
pub fn primary(screens: &[Screen]) -> usize {
    screens
        .iter()
        .position(|screen| screen.x.abs() < 0.5 && screen.y.abs() < 0.5)
        .unwrap_or(0)
}

/// 这扇内置窗口挂在哪块输出上。
///
/// `Model::output` 是场景里的下标；输出被拔掉、下标越界时退回最后一块，
/// 宁可把窗口显示在主屏上，也不要让它凭空消失。
pub fn screen_for_window<'a>(
    screens: &'a [Screen],
    model: &crate::window::Model,
) -> Option<(usize, &'a Screen)> {
    if screens.is_empty() {
        return None;
    }
    let index = (model.output as usize).min(screens.len() - 1);
    screens.get(index).map(|screen| (index, screen))
}

/// 这扇内置窗口此刻该不该出现在屏幕上。
///
/// 窗口属于某个输出上的某个工作区：切到别的工作区就收起来，切回来再出现。
/// `workspace == 0` 是「没绑定」（没有 niri 会话 / Windows 出图），保持可见。
pub fn window_visible(app: &App, model: &crate::window::Model) -> bool {
    if model.minimized {
        return false;
    }
    if model.workspace == 0 {
        return true;
    }
    let Some(workspace) = app.niri.workspaces.iter().find(|w| w.id == model.workspace) else {
        // niri 还没报这个工作区（刚建出来、或者输出刚重连）：
        // 不拿「查不到」当「不存在」，否则窗口会闪一下不见。
        return true;
    };
    if workspace.is_aqua_minimized() {
        return false;
    }
    workspace.active
}

/// 显示器的方位（「移到显示器」菜单与拖到另一块屏共用）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenDir {
    Left,
    Right,
    Up,
    Down,
}

impl ScreenDir {
    /// 菜单项的动作名（`menu::Command::MoveWindowToMonitor` 传的是 niri 的动作名）
    pub fn from_action(action: &str) -> Option<Self> {
        match action {
            "MoveWindowToMonitorLeft" => Some(Self::Left),
            "MoveWindowToMonitorRight" => Some(Self::Right),
            "MoveWindowToMonitorUp" => Some(Self::Up),
            "MoveWindowToMonitorDown" => Some(Self::Down),
            _ => None,
        }
    }
}

fn overlap(a0: f32, a1: f32, b0: f32, b1: f32) -> f32 {
    (a1.min(b1) - a0.max(b0)).max(0.0)
}

/// 某块输出在指定方向上的邻居（按屏幕空间的位置算）。
///
/// 要求垂直/水平方向上有真实重叠：屏幕斜着摆时，右上角的那块不该被当成
/// 「左边的邻居」。多块候选时取距离最近的那块。
pub fn neighbour(screens: &[Screen], from: usize, dir: ScreenDir) -> Option<usize> {
    let origin = screens.get(from)?;
    let mut best: Option<(usize, f32)> = None;

    for (index, screen) in screens.iter().enumerate() {
        if index == from {
            continue;
        }
        let (gap, along) = match dir {
            ScreenDir::Left => (
                origin.x - (screen.x + screen.width),
                overlap(
                    origin.y,
                    origin.y + origin.height,
                    screen.y,
                    screen.y + screen.height,
                ),
            ),
            ScreenDir::Right => (
                screen.x - (origin.x + origin.width),
                overlap(
                    origin.y,
                    origin.y + origin.height,
                    screen.y,
                    screen.y + screen.height,
                ),
            ),
            ScreenDir::Up => (
                origin.y - (screen.y + screen.height),
                overlap(
                    origin.x,
                    origin.x + origin.width,
                    screen.x,
                    screen.x + screen.width,
                ),
            ),
            ScreenDir::Down => (
                screen.y - (origin.y + origin.height),
                overlap(
                    origin.x,
                    origin.x + origin.width,
                    screen.x,
                    screen.x + screen.width,
                ),
            ),
        };
        // `gap < -1` = 那块屏其实在反方向（或者和本屏重叠），不是邻居。
        if gap >= -1.0 && along > 1.0 && best.is_none_or(|(_, best_gap)| gap < best_gap) {
            best = Some((index, gap));
        }
    }

    best.map(|(index, _)| index)
}

/// 浮层该出现在哪块屏：跟随 niri 的全局焦点工作区，回落到主屏。
///
/// 通知/控制中心/Spotlight/剪贴板/模态卡片都是「用户正在看的那块屏」上的东西；
/// 以前全用 `view_w()` 算、挂在 `main` 上，副屏操作时就会跑到主屏去。
fn overlay_screen(app: &App, screens: &[Screen]) -> usize {
    let focused_output = app
        .niri
        .focused_workspace()
        .and_then(|workspace| workspace.output.as_deref());
    focused_output
        .and_then(|name| {
            screens
                .iter()
                .position(|screen| screen.name.as_deref() == Some(name))
        })
        .unwrap_or_else(|| primary(screens))
}

/// 一块表面往四周多留多少：投影会溢出内容框，Dock 的放大也会往上顶。
///
/// 这是拆表面时最容易踩的坑：`iced` 的 `Shadow` 画在控件边界**外面**，
/// 表面画布只按内容大小申请的话，投影就被裁掉——单窗口时看不出来，
/// 一拆成表面，窗口左边就会多一条硬边。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bleed {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Bleed {
    pub const NONE: Self = Self {
        left: 0.0,
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
    };

    pub const fn all(value: f32) -> Self {
        Self {
            left: value,
            top: value,
            right: value,
            bottom: value,
        }
    }

    pub const fn is_none(self) -> bool {
        self.left == 0.0 && self.top == 0.0 && self.right == 0.0 && self.bottom == 0.0
    }
}

/// 表面在输出上的位置与大小（逻辑像素，相对输出左上角）
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn contains(self, point: (f32, f32)) -> bool {
        let (px, py) = point;
        px >= self.x && px < self.x + self.width && py >= self.y && py < self.y + self.height
    }

    /// 这块矩形有没有被 `other` 压住（哪怕 1px，边贴边不算）。
    ///
    /// 外挂标题栏是一整块表面，没法只画"没被压住的那一截"：只要有一小截
    /// 被压住还照画，那一小截就会白花花地盖到前面那扇窗的内容上。所以判断
    /// 只认"有没有压住"，不认比例（见 `scene` 里的长注释）。
    pub fn covered_by_any(self, other: &Rect) -> bool {
        const EPS: f32 = 1.0;
        self.x + EPS < other.x + other.width
            && other.x + EPS < self.x + self.width
            && self.y + EPS < other.y + other.height
            && other.y + EPS < self.y + self.height
    }

    /// 这块表面要申请多大的缓冲区（wl_shm 只认整数）
    pub fn pixel_size(self) -> (u32, u32) {
        (
            self.width.round().max(1.0) as u32,
            self.height.round().max(1.0) as u32,
        )
    }
}

/// 一条表面记录
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Surface {
    pub kind: Kind,
    /// 挂到合成器的 Top 层（而不是默认的 Bottom）。
    ///
    /// 只有截图工作台用：它是铺满屏幕的「模态」工具，底下压着真实窗口时，
    /// Bottom 层的表面**永远收不到指针**（合成器的命中顺序是 Top 层 →
    /// 真实窗口 → Bottom 层），表现就是画布怎么拖都没有标注。
    pub top: bool,
    /// 要申请多大的表面：内容框 + 外扩（投影/放大溢出）。坐标是**这块输出内部**的。
    pub rect: Rect,
    /// 内容框：视图真正占的位置，也是命中测试的范围
    pub content: Rect,
    /// 挂在哪块输出上（[`screens`] 的下标）；`None` = 交给合成器挑
    pub output: Option<u8>,
}

impl Surface {
    /// 把表面钉到某块输出上
    fn on(mut self, output: usize) -> Self {
        self.output = Some(output as u8);
        self
    }

    /// 内容框 + 外扩 = 表面框。**外扩会被输出边缘裁掉**：
    /// layer surface 不能伸出屏幕，（真实合成器也会把它裁在输出边上），
    /// 所以要先把外扩夹在屏幕内，算出来的框才能直接当 margin 用。
    fn new(kind: Kind, content: Rect, bleed: Bleed) -> Self {
        Self::with_room(kind, content, bleed, false)
    }

    /// 窗口专用：右/下那一圈投影允许伸出输出。 ///
    /// layer surface 超出输出时合成器只是把多出来的投影裁掉，内容位置不变；
    /// 而按边缘夹会让画布尺寸跟着窗口每次挪动变一截，`Engine::resized()` 判成
    /// 「尺寸变了」→ 拖动时整窗重画（真机：拖到屏幕右/下边每帧 12~31ms，
    /// 手感就是「卡、不跟手」）。左/上仍然夹到 0：margin 不能为负。
    fn with_room(kind: Kind, content: Rect, bleed: Bleed, roomy: bool) -> Self {
        // 外扩**必须非负**。内容一旦越过输出边缘，`view_* - 内容边` 就是负数，
        // 负外扩会变成 `inset` 里的负 padding——iced 会把内容整体上移
        // （实测：模型 y=338 的窗口画在 y=300，点击与画面差 38px）。
        // 内容溢出屏幕这种情况本身由调用方夹掉（窗口拖动/缩放都不许出屏），
        // 这里只做兜底：宁可少一圈投影，也不要错位。
        //
        // 外扩还要**按 8px 取整**（见 [`quantize_bleed`]）：贴着屏幕边拖动时，
        // 外扩会从 64 一路收到 0，每变 1px 就是一次画布尺寸变化 → 一次整窗重画。
        // 取整之后同样的行程只重画 8 次，肉眼看不出投影被多切了几个像素。
        let left = bleed.left.min(content.x).max(0.0);
        let top = bleed.top.min(content.y).max(0.0);
        let right = if roomy {
            bleed.right.max(0.0)
        } else {
            bleed
                .right
                .min(view_w() - (content.x + content.width))
                .max(0.0)
        };
        let bottom = if roomy {
            bleed.bottom.max(0.0)
        } else {
            bleed
                .bottom
                .min(view_h() - (content.y + content.height))
                .max(0.0)
        };

        // 只有窗口会「在屏幕边上被一路夹小」，也只有窗口值得为此限流：
        // Dock / 菜单栏 / 浮层的位置是算好的、不会逐帧贴着边挪。
        let (left, top, right, bottom) = if matches!(kind, Kind::Window(_)) {
            (
                quantize_bleed(left),
                quantize_bleed(top),
                quantize_bleed(right),
                quantize_bleed(bottom),
            )
        } else {
            (left, top, right, bottom)
        };

        Self {
            kind,
            top: false,
            rect: Rect::new(
                content.x - left,
                content.y - top,
                content.width + left + right,
                content.height + top + bottom,
            ),
            content,
            output: None,
        }
    }

    /// 被压住的标题栏：**表面照旧占着位子，只是画成透明、也不吃输入**。
    ///
    /// 为什么不能直接从场景里拿掉（此前的做法）：拿掉就等于卸载这块 layer
    /// surface，niri 把它的缓冲一起丢掉，重新露出来时再建一块。这一拆一建有两个
    /// 真机后果——① vmwgfx 上旧位置的像素没人重画，白标题栏留在桌面上（残影）；
    /// ② 拖拽正抓着这块表面，表面一没，指针 grab 就断了，窗口拖到别的窗口上方
    /// 八十像素就拖不动了（真机实测）。
    ///
    /// 所以改成「留着表面、内容收成 0」：`content` 是输入区和命中测试的唯一
    /// 依据，宽高为 0 时 `InputRegion` 是空的、`hit()` 也永远不会命中它；
    /// 像素那边由 `view()` 换成 `blank()`，一帧就能把旧位置擦干净。
    fn hidden(kind: Kind, rect: Rect) -> Self {
        Self {
            kind,
            top: false,
            rect,
            content: Rect::new(rect.x, rect.y, 0.0, 0.0),
            output: None,
        }
    }

    /// 内容框相对表面画布原点的偏移（渲染时要把视图按这个位置垫进去）
    pub fn bleed(self) -> Bleed {
        Bleed {
            left: self.content.x - self.rect.x,
            top: self.content.y - self.rect.y,
            right: self.rect.x + self.rect.width - (self.content.x + self.content.width),
            bottom: self.rect.y + self.rect.height - (self.content.y + self.content.height),
        }
    }
}

/// 外扩按 8px 取整。
///
/// 只影响「贴边时外扩被压小」的那几个像素：取整只往下取，永远不会让表面
/// 超出输出。好处是画布尺寸在一次贴边行程里只变 8 次，而不是每次 motion 都变
/// ——后者等于拖动过程中每帧都整窗重画一遍（真机实测 12~31ms/帧）。
pub(crate) fn quantize_bleed(value: f32) -> f32 {
    const STEP: f32 = 8.0;
    (value / STEP).floor() * STEP
}

/// 这块表面要外扩多少。
///
/// 数值来自 `aqua_theme::Elevation`：窗口是 `0 8 22 @30%`，菜单/卡片是
/// `0 8 40 @25%`。Dock 额外留出放大溢出（图标最大 1.8×，36 → 64.8）。
pub const fn bleed(kind: Kind) -> Bleed {
    match kind {
        Kind::Wallpaper
        | Kind::WallpaperOn(_)
        | Kind::Menubar
        | Kind::MenubarOn(_)
        | Kind::Desktop => Bleed::NONE,
        Kind::Osd => Bleed::NONE,
        Kind::WorkspaceBar => Bleed::NONE,
        // 标题栏是贴在窗口上沿的一条，四周不需要留投影：投影会把窗口内容
        // 抹上一层灰，而它下面就是真实窗口自己画的像素
        Kind::Frame(_) => Bleed::NONE,
        // 窗口：`2.5 × 22（模糊）= 55`，再加 8 的下偏移 → 左/上/右 64、下 72。
        //
        // 这块外扩就是窗口表面的全部浪费：以前是 100/136（模糊 100 吃不完，
        // 多出来的 150px 光晕被表面边界硬切成直线，就是用户看到的「透明遮罩」
        // 和拖动时的残影）。现在光晕能完整落在表面内，面积也从 1100×836
        // 收到 1028×736——拖动时每帧少画 17% 的像素。
        Kind::Window(_) => Bleed {
            left: 64.0,
            top: 64.0,
            right: 64.0,
            bottom: 72.0,
        },
        Kind::DockTrigger => Bleed::NONE,
        Kind::Dock => Bleed {
            left: 40.0,
            top: 40.0,
            right: 40.0,
            bottom: 48.0,
        },
        // 通知/菜单/控制中心的卡片外还有自绘投影，画布要跟着放大一圈。
        // 注意：这类「表面比内容大」的层**不能吃合成器的 background-effect**
        // （见 niri-config/config.kdl）：niri 的模糊按整个表面矩形算，会把透明
        // 边距一起糊成磨砂块，还会把紧贴在上方的菜单栏状态区整片糊掉。
        Kind::Notification
        | Kind::Menu
        | Kind::MenuOn(_)
        | Kind::ControlCenter
        | Kind::StatusMenu => Bleed {
            left: 40.0,
            top: 40.0,
            right: 40.0,
            bottom: 48.0,
        },
        // Spotlight 用的是 `Elevation::Window`（8 偏移、22 模糊）
        Kind::Spotlight => Bleed {
            left: 64.0,
            top: 64.0,
            right: 64.0,
            bottom: 72.0,
        },
        // 启动台与会话页面铺满输出，没有溢出；压暗是纯色纱，也没有投影
        Kind::Launchpad
        | Kind::DockStack
        | Kind::Session
        | Kind::SessionOn(_)
        | Kind::Dim
        | Kind::DimOn(_)
        | Kind::Modal => Bleed::NONE,
        // 剪贴板浮层和下拉菜单同一个材质
        Kind::Clipboard => Bleed {
            left: 40.0,
            top: 40.0,
            right: 40.0,
            bottom: 48.0,
        },
        Kind::ContextMenu => Bleed {
            left: 40.0,
            top: 40.0,
            right: 40.0,
            bottom: 48.0,
        },
        Kind::Submenu => Bleed {
            left: 40.0,
            top: 40.0,
            right: 40.0,
            bottom: 48.0,
        },
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Overlays {
    pub menu: Option<(f32, f32)>,
    pub control_center: Option<(f32, f32)>,
    /// 状态格下拉面板：宽固定，高按内容量
    pub status_menu: Option<(f32, f32)>,
    pub spotlight: Option<(f32, f32)>,
    /// 右键菜单：宽固定，高按内容量
    pub context: Option<(f32, f32)>,
    /// 二级菜单：宽固定，高按内容量
    pub submenu: Option<(f32, f32)>,
    /// 剪贴板历史：宽固定 460，高按条数
    pub clipboard: Option<(f32, f32)>,
}

/// 合成器自己画标题栏（niri SSD）时，外挂标题栏整体退役。
///
/// `AQUA_DECOR=0` 可以退回旧的外挂路径（对照用）。
pub fn ssd() -> bool {
    match std::env::var_os("AQUA_DECOR") {
        Some(v) => v != "0",
        None => true,
    }
}

/// 这扇真实窗口的标题栏该不该露出来。
///
/// 只有被**叠在自己上面**的窗口压住才算数，前后看 [`aqua_niri::Snapshot::rank`]
/// （niri 的 IPC 不报 z 序，外壳按「谁最近拿到焦点谁在最上面」自己记的那份）。
///
/// 两条例外：
/// * **正在拖的那扇永远露着**——它的标题栏就是拖拽的把手，把手半路消失等于把
///   拖拽掐断（真机：拖到别的窗口上方八十像素就拖不动了）。
/// * 认不出的窗口（`rank` = `usize::MAX`）不算「在上面」：宁可多画一条白条，
///   也不要在没搞清叠放时凭空吞掉别人的抓手。
pub fn frame_visible(app: &App, window: &aqua_niri::ForeignWindow) -> bool {
    if ssd() {
        return false;
    }
    frame_visible_layered(app, window)
}

/// 外挂标题栏（`AQUA_DECOR=0` 的旧路径）的露/收规则；SSD 下根本没有这块表面。
///
/// 单独拆出来是为了让「谁压谁」这条规则还能被单测钉住——就算哪天彻底删掉
/// 外挂标题栏，这套比较逻辑也是 `frame_visible` 的历史契约。
pub(crate) fn frame_visible_layered(app: &App, window: &aqua_niri::ForeignWindow) -> bool {
    if app.foreign.drag.is_some_and(|drag| drag.id == window.id) {
        return true;
    }
    let Some(bar) = crate::foreign::titlebar_rect(window) else {
        return false;
    };
    let rank = app.niri.rank(window.id);
    !app.niri.windows.iter().any(|other| {
        other.id != window.id
            && crate::foreign::frames(other)
            && app.niri.rank(other.id) < rank
            && crate::foreign::window_rect(other).is_some_and(|below| bar.covered_by_any(&below))
    })
}

/// 旧路径（外挂标题栏）这一帧该不该建帧表面：会话页面 / 启动台 / 强制退出 /
/// 概览打开时都收起来，理由见 `scene()` 里那段注释。
///
/// SSD 下这个判断不再影响场景（合成器的标题栏跟着窗口走，天然被盖住），
/// 但把它单独留成函数，方便单测把「整屏页面挡住标题栏」这条规则钉住。
pub(crate) fn legacy_frames_allowed(app: &App) -> bool {
    !app.session.asleep() && !app.launchpad_open && !app.force_quit_open && !app.niri.overview
}

/// 当前这一帧该有哪些表面，**从底到顶**。
///
/// 顺序就是合成顺序，也是命中测试的反向顺序（越靠后越在上）。
pub fn scene(app: &App, overlays: &Overlays) -> Vec<Surface> {
    // Linux：壁纸一块静态表面，其余全部合成到一块可交互表面。
    // 窗口再也不会因为置前/关闭而增删 layer surface。
    if composite() {
        return vec![
            Surface::new(
                Kind::Wallpaper,
                Rect::new(0.0, 0.0, view_w(), view_h()),
                Bleed::NONE,
            )
            .on(0),
            Surface::new(
                Kind::Desktop,
                Rect::new(0.0, 0.0, view_w(), view_h()),
                Bleed::NONE,
            )
            .on(0),
        ];
    }

    let mut surfaces = Vec::with_capacity(8 + app.windows.len());

    // 输出：主屏放全部界面，副屏只放壁纸 + 菜单栏（macOS 也是每块屏幕一条菜单栏）。
    let screens = screens(app);
    let main = primary(&screens);
    // niri 的真全屏窗口会盖住整块输出；菜单栏/Dock 是独立的 layer surface，
    // 不主动收起来就会压在窗口上。只收被全屏的那块屏：副屏全屏不该把主屏
    // 菜单栏也藏掉。普通最大化窗口的高度会被顶部 34px struts 截掉，不会被误判。
    let fullscreen_output = app.niri.fullscreen_output().map(str::to_owned);
    let is_fullscreen_on = |screen: &Screen| {
        fullscreen_output.is_some() && fullscreen_output.as_deref() == screen.name.as_deref()
    };
    let fullscreen = is_fullscreen_on(&screens[main]);
    let overlay = overlay_screen(app, &screens);
    let overlay_frame = &screens[overlay];

    // 底：每块输出一张壁纸。layer surface 只能挂在一块输出上，
    // 不各给一张的话副屏就只剩合成器默认的黑底。
    for (index, screen) in screens.iter().enumerate() {
        let kind = if index == main {
            Kind::Wallpaper
        } else {
            Kind::WallpaperOn(index as u8)
        };
        surfaces.push(
            Surface::new(
                kind,
                Rect::new(0.0, 0.0, screen.width, screen.height),
                bleed(kind),
            )
            .on(index),
        );
    }

    // 窗口（后开的在上，和 `App::windows` 的顺序一致）
    for model in &app.windows {
        if model.minimized {
            continue;
        }
        let Some((screen_index, screen)) = screen_for_window(&screens, model) else {
            continue;
        };
        if !window_visible(app, model) {
            continue;
        }

        let kind = Kind::Window(model.id);
        // 最大化的窗口**不留投影**：留 100px 外扩的话，surface 会超出输出
        // （1600 宽的屏上 1552+200 > 1600），sway 会把这块表面裁剪到 1600x900，
        // 右边 150 多像素的内容直接被切掉，旧缓冲还留在屏上变成鬼影
        // （真机：双击标题栏最大化后右半扇是上一帧的文件夹列表）。
        //
        // 铺满整屏的普通窗口同样不给外扩：`Surface::new` 会把伸出屏幕的外扩夹掉，
        // 结果 left/top/right/bottom 变成 0/34/34/0 这种不完整的一圈，
        // `inset()` 拿它当 padding 会把内容挤成 1566 宽、还整体下移 34px
        // （真机：最大化窗口收进 Dock 再点回来，侧栏被画到屏幕外、标题栏错位）。
        let fills_output = model.x <= 0.5
            && model.y <= crate::menubar::HEIGHT + 0.5
            && model.w >= screen.width - 0.5
            && model.h >= screen.height - crate::menubar::HEIGHT - 0.5;
        let window_bleed = if model.zoomed || fills_output {
            Bleed::NONE
        } else {
            bleed(kind)
        };
        // `roomy = false`：表面的四边**都不许伸出输出**。
        //
        // 以前窗口走的是 `roomy = true`（右边和下边允许溢出，指望合成器
        // 自己裁掉）。niri 不会裁——它把配置尺寸**压小**到能塞进屏幕为止，
        // 于是 iced 拿到的画布少了 64px，整扇窗口跟着重新排版：真机
        // 把窗口拖到右边缘，900 宽的窗口被压成 832 宽，侧栏和列表全挤在
        // 一起，用户看到的就是「拖过去的那块区域到不了」。
        // 改成四边都夹之后，画布永远装得下整块内容，贴边只是投影被切掉一点。
        let mut surface = Surface::with_room(
            kind,
            Rect::new(model.x, model.render_y(), model.w, model.h),
            window_bleed,
            false,
        )
        .on(screen_index);
        // 截图工作台要挂 Top 层：它是一扇覆盖全屏的工具窗，Bottom 层会被
        // 真实窗口（niri 的普通窗口）整个盖住，指针先到真实窗口，工具栏和
        // 画布就都点不到（真机：视觉上明明在最上面，点「马赛克」没反应）。
        // 其余内置窗口仍留在 Bottom，保持「真实窗口在它们之上」的既有层级。
        surface.top = model.app == "screenshot";
        surfaces.push(surface);
    }

    // 真实窗口（niri 管的 GTK/Qt）的**外挂标题栏**。
    // 只给「有几何、浮动、没睡着」的窗口挂：其余窗口既没有可靠的屏幕位置，
    // 也不该被当成可拖的对象。会话页面 / 启动台打开时不挂（它们盖住一切）。
    // 还有一条 真机踩到的：「后面那扇窗的标题栏会横穿前面那扇窗的内容」。
    // 所有外挂标题栏同处 Overlay 层，**永远在所有真实窗口之上**，niri 那边谁在前
    // 谁在后完全影响不到它。两扇真实窗口一重叠，后面那扇的白条就会压在**前面**那扇
    // 的终端内容上（用户看到的就是"我拖的窗口怎么在下面"）。
    // 收起来的做法是 [`Surface::hidden`]：表面留着、画成透明、输入区清零，
    // 不再卸载。这样既不拆表面（没有残影、拖拽不断），被压住的那一段也看不见。
    if !ssd() && legacy_frames_allowed(app) {
        // 帧之间也有前后：两扇窗口叠在一起时，**聚焦那扇的标题栏要在上面**。
        // layer-shell 同一层里「建得早的反而在上面」，而场景序是底→顶，
        // 所以帧要**倒着**进场景（顶上的先建），否则会出现「点前面那扇窗的
        // 标题栏，结果被提到了后面那扇」。
        let mut frames = Vec::new();
        for window in &app.niri.windows {
            if !crate::foreign::frames(window) {
                continue;
            }
            let Some(rect) = crate::foreign::titlebar_rect(window) else {
                continue;
            };
            let kind = Kind::Frame(window.id);
            frames.push(if frame_visible(app, window) {
                Surface::new(kind, rect, bleed(kind)).on(main)
            } else {
                Surface::hidden(kind, rect).on(main)
            });
        }
        surfaces.extend(frames.into_iter().rev());
    }

    // 启动台：盖住窗口，但让菜单栏与 Dock 留在上面（macOS 的启动台也看得到菜单栏）
    if app.launchpad_open || app.force_quit_open {
        surfaces.push(
            Surface::new(
                Kind::Launchpad,
                Rect::new(0.0, 0.0, view_w(), view_h()),
                bleed(Kind::Launchpad),
            )
            .on(main),
        );
    }

    // Dock：底部居中贴底留 4；左右停靠时贴对应屏幕边、竖直居中，
    // 且不钻到菜单栏底下。
    //
    // niri 的概览一开，Dock 要让位：概览是图层，Dock 也是图层，两块都在 Top 层，
    // 谁压谁由建表顺序决定，不如直接收起来（macOS 的调度中心也是盖住 Dock 的）。
    // 多屏时 Dock 只在主屏（macOS 的 Dock 也只在一块屏幕上）。
    let (dock_w, dock_h) = dock::surface_size(app);
    let dock_position = app.settings.dock_position;
    if !app.niri.overview && !fullscreen {
        if !app.settings.dock_autohide || app.dock_reveal {
            let dock_rect = if dock_position.is_vertical() {
                Rect::new(
                    if dock_position == crate::config::DockPosition::Right {
                        view_w() - dock_w - 4.0
                    } else {
                        4.0
                    },
                    ((view_h() - dock_h) / 2.0).max(crate::menubar::HEIGHT),
                    dock_w,
                    dock_h,
                )
            } else {
                Rect::new(
                    (view_w() - dock_w) / 2.0,
                    view_h() - metrics::DOCK_MARGIN_BOTTOM - dock_h,
                    dock_w,
                    dock_h,
                )
            };
            surfaces.push(Surface::new(Kind::Dock, dock_rect, bleed(Kind::Dock)).on(main));
        }
        // 触发条必须排在 Dock **后面**：Dock 的 24px 投影外扩会盖住边缘，
        // 排前面的话指针离开时触发条收不到 leave，Dock 就永远收不回去。
        // 底部是 4px 高的一条；左右停靠时换成 4px 宽的一竖条。
        if app.settings.dock_autohide {
            let trigger = if dock_position.is_vertical() {
                Rect::new(
                    if dock_position == crate::config::DockPosition::Right {
                        view_w() - 4.0
                    } else {
                        0.0
                    },
                    0.0,
                    4.0,
                    view_h(),
                )
            } else {
                Rect::new(0.0, view_h() - 4.0, view_w(), 4.0)
            };
            surfaces.push(Surface::new(Kind::DockTrigger, trigger, Bleed::NONE).on(main));
        }
    }

    // Dock 叠放：一块铺满的透明表面，面板画在 Dock 上沿。
    // 放在 Dock 之后，覆盖菜单栏与 Dock 的点击；面板外的点击由背板收起。
    if app.dock_stack.is_some() && !app.session.asleep() {
        surfaces.push(
            Surface::new(
                Kind::DockStack,
                Rect::new(0.0, 0.0, view_w(), view_h()),
                Bleed::NONE,
            )
            .on(main),
        );
    }

    // 概览：Dock 收起，改由底部工作区条提供导航。
    // niri 的概览只画工作区缩略图，不告诉我们每个区里几扇窗；这条把快照投影出来，
    // 点一下就是 `FocusWorkspace`。它比 Dock 窄、不占独占区。
    if app.niri.overview
        && !app.session.asleep()
        && !app.launchpad_open
        && !fullscreen
        && crate::workspace_bar::shown(app) > 0
    {
        let width = crate::workspace_bar::surface_width(app);
        surfaces.push(
            Surface::new(
                Kind::WorkspaceBar,
                Rect::new(
                    (view_w() - width) / 2.0,
                    view_h() - crate::workspace_bar::HEIGHT - 24.0,
                    width,
                    crate::workspace_bar::HEIGHT,
                ),
                Bleed::NONE,
            )
            .on(main),
        );
    }

    // 音量/亮度 OSD：贴底居中、压在 Dock 之上；不接输入（`content_rect` 返回空）。
    if let Some(state) = &app.osd {
        if !state.expired() {
            surfaces.push(
                Surface::new(
                    Kind::Osd,
                    Rect::new(
                        (view_w() - osd::WIDTH) / 2.0,
                        view_h() - 108.0 - osd::HEIGHT,
                        osd::WIDTH,
                        osd::HEIGHT,
                    ),
                    Bleed::NONE,
                )
                .on(main),
            );
        }
    }

    // 菜单栏：每块输出一条。副屏的排在前面、主屏的排最后——
    // 建得晚的在上，命中测试也是后来者优先，主屏这条要压住同坐标的副屏条。
    for (index, screen) in screens.iter().enumerate() {
        if index == main || is_fullscreen_on(screen) {
            continue;
        }
        let kind = Kind::MenubarOn(index as u8);
        surfaces.push(
            Surface::new(
                kind,
                Rect::new(0.0, 0.0, screen.width, metrics::MENUBAR_HEIGHT),
                bleed(kind),
            )
            .on(index),
        );
    }
    if !fullscreen {
        surfaces.push(
            Surface::new(
                Kind::Menubar,
                // 主屏宽度必须跟 `view_w()` 走：`screens[main].width` 是 niri
                // 输出快照，启动早期可能还停在设计基线 1512，而视口已经从
                // Wayland configure 变成真实的 1600。两者不一致时，菜单栏会
                // 按 1512 建、右边对齐，左边苹果标和左边距被裁掉（真机）。
                Rect::new(0.0, 0.0, view_w(), metrics::MENUBAR_HEIGHT),
                bleed(Kind::Menubar),
            )
            .on(main),
        );
    }

    // 下拉菜单：贴着自己的标题，菜单栏下方 4px。
    // **在哪个屏的菜单栏上点开，就开在哪个屏**——菜单坐标（`menu_x`）本来就是
    // 那块菜单栏表面内部的坐标，正好可以直接当那块输出的局部坐标用。
    if !fullscreen {
        if let (Some(index), Some((width, height))) = (app.open_menu, overlays.menu) {
            if app.menus.get(index).is_some() {
                let out = (app.menu_output as usize).min(screens.len() - 1);
                if !is_fullscreen_on(&screens[out]) {
                    let kind = if out == main {
                        Kind::Menu
                    } else {
                        Kind::MenuOn(out as u8)
                    };
                    surfaces.push(
                        Surface::new(
                            kind,
                            // 夹在**这块屏**的宽度里：副屏比主屏窄时，右边那几项菜单
                            // 按主屏坐标算会戳出屏外（见 `App::menu_x_fit`）。
                            Rect::new(
                                app.menu_x_fit(screens[out].width, width),
                                metrics::MENUBAR_HEIGHT + 4.0,
                                width,
                                height,
                            ),
                            bleed(kind),
                        )
                        .on(out),
                    );
                }
            }
        }
    }

    // 二级菜单：贴在父面板右边，独立表面（父菜单无需重画，命中也不会被父项吃掉）。
    if let Some(submenu) = &app.submenu {
        let height = overlays
            .submenu
            .map(|(_, height)| height)
            .unwrap_or_else(|| crate::menu::panel_height(&submenu.items));
        let out = if app.context.is_some() {
            main
        } else {
            (app.menu_output as usize).min(screens.len() - 1)
        };
        if !is_fullscreen_on(&screens[out]) {
            surfaces.push(
                Surface::new(
                    Kind::Submenu,
                    Rect::new(submenu.x, submenu.y, crate::menu::PANEL_WIDTH, height),
                    bleed(Kind::Submenu),
                )
                .on(out),
            );
        }
    }

    // 通知：右上角，控制中心打开时让位
    if !app.notifications.is_empty()
        && !app.cc_open
        && !app.nc_open
        && !app.design
        && !app.launchpad_open
        && !app.force_quit_open
        && !app.session.asleep()
    {
        let count = app.notifications.len().min(3) as f32;
        let height = count * metrics::NOTIFICATION_H + (count - 1.0) * NOTIFICATION_GAP;
        surfaces.push(
            Surface::new(
                Kind::Notification,
                Rect::new(
                    overlay_frame.width - metrics::NOTIFICATION_MARGIN - metrics::NOTIFICATION_W,
                    metrics::NOTIFICATION_TOP,
                    metrics::NOTIFICATION_W,
                    height,
                ),
                bleed(Kind::Notification),
            )
            .on(overlay),
        );
    }

    // 控制中心：右上角、菜单栏下方 6px、离右边缘 8px（和 desktop.rs 的 top_right 一致）
    if let (true, Some((width, height))) = (app.cc_open || app.nc_open, overlays.control_center) {
        surfaces.push(
            Surface::new(
                Kind::ControlCenter,
                Rect::new(
                    overlay_frame.width - CONTROL_CENTER_RIGHT - width,
                    metrics::MENUBAR_HEIGHT + 6.0,
                    width,
                    height,
                ),
                bleed(Kind::ControlCenter),
            )
            .on(overlay),
        );
    }

    // 状态格下拉面板：锚在 Wi-Fi/蓝牙/声音/电池/输入法/天气那格下面。
    // 宽度固定，右边放不下就往左收；高度由内容量决定。
    if let (Some(state), Some((width, height))) = (&app.status_menu, overlays.status_menu) {
        let x = state.x.min(overlay_frame.width - width - 8.0).max(8.0);
        surfaces.push(
            Surface::new(
                Kind::StatusMenu,
                Rect::new(x, metrics::MENUBAR_HEIGHT + 4.0, width, height),
                bleed(Kind::StatusMenu),
            )
            .on(main),
        );
    }

    // Spotlight：顶部居中（和 desktop.rs 的 centered_top(158.0) 一致）
    if let (true, Some((width, height))) = (app.spotlight_open, overlays.spotlight) {
        surfaces.push(
            Surface::new(
                Kind::Spotlight,
                Rect::new(
                    (overlay_frame.width - width) / 2.0,
                    SPOTLIGHT_TOP,
                    width,
                    height,
                ),
                bleed(Kind::Spotlight),
            )
            .on(overlay),
        );
    }

    // 剪贴板历史：和 Spotlight 一样顶部居中（更窄），压在窗口和菜单之上
    if let (true, Some((width, height))) = (app.clipboard_open, overlays.clipboard) {
        surfaces.push(
            Surface::new(
                Kind::Clipboard,
                Rect::new(
                    (overlay_frame.width - width) / 2.0,
                    SPOTLIGHT_TOP,
                    width,
                    height,
                ),
                bleed(Kind::Clipboard),
            )
            .on(overlay),
        );
    }

    // 右键菜单：压在其他浮层之上（它是最新打开的那一层）
    if let (Some(context), Some((width, height))) = (&app.context, overlays.context) {
        surfaces.push(
            Surface::new(
                Kind::ContextMenu,
                Rect::new(context.x, context.y, width, height),
                bleed(Kind::ContextMenu),
            )
            .on(main),
        );
    }

    // 压暗：每块输出都铺一张。两种来源——空闲压暗（点一下唤醒）与
    // 没有背光时的软件调光（不吃输入，指针要穿到下面的窗口）。
    // 只画主屏时副屏仍露着桌面，看起来像「一块屏睡了、另一块没睡」。
    // 副屏先建、主屏最后建，同层里主屏那张压在最上面。
    if app.veil_active() {
        for (index, screen) in screens.iter().enumerate() {
            if index == main {
                continue;
            }
            let kind = Kind::DimOn(index as u8);
            surfaces.push(
                Surface::new(
                    kind,
                    Rect::new(0.0, 0.0, screen.width, screen.height),
                    bleed(kind),
                )
                .on(index),
            );
        }
        surfaces.push(
            Surface::new(
                Kind::Dim,
                Rect::new(0.0, 0.0, screens[main].width, screens[main].height),
                bleed(Kind::Dim),
            )
            .on(main),
        );
    }

    // 模态卡片：polkit 认证与确认框都是「全屏背板 + 居中卡片」，
    // 所以整块输出一张表面就够了，不用按内容量尺寸。跟随焦点屏。
    // 文件选择面板也是这一档：它是浮在最上面的全屏对话框，
    // 而且必须压在真实窗口之上——画在 Desktop 那块表面里会被窗口盖住。
    if app.polkit.is_some()
        || app.confirm.is_some()
        || app.print.is_some()
        || app.connect.is_some()
        || app.access.is_some()
        || app.chooser.is_some()
    {
        surfaces.push(
            Surface::new(
                Kind::Modal,
                Rect::new(0.0, 0.0, overlay_frame.width, overlay_frame.height),
                bleed(Kind::Modal),
            )
            .on(overlay),
        );
    }

    // 会话页面：锁屏/关机盖住一切，连 Dock 和菜单栏都不该露出来。
    // 每块输出一张：只盖主屏时副屏会把整个桌面露出来，锁屏等于没锁。
    if app.session.asleep() {
        for (index, screen) in screens.iter().enumerate() {
            if index == main {
                continue;
            }
            let kind = Kind::SessionOn(index as u8);
            surfaces.push(
                Surface::new(
                    kind,
                    Rect::new(0.0, 0.0, screen.width, screen.height),
                    bleed(kind),
                )
                .on(index),
            );
        }
        surfaces.push(
            Surface::new(
                Kind::Session,
                Rect::new(0.0, 0.0, screens[main].width, screens[main].height),
                bleed(Kind::Session),
            )
            .on(main),
        );
    }

    surfaces
}

/// 通知之间的间距（`notification::stack_view` 里的 spacing，两处必须一致）
const NOTIFICATION_GAP: f32 = 8.0;

/// 控制中心离输出右边缘的距离（`desktop.rs::top_right(8.0, …)`）
const CONTROL_CENTER_RIGHT: f32 = 8.0;

/// Spotlight 距顶部的距离（`desktop.rs::centered_top(158.0, …)`）
pub(crate) const SPOTLIGHT_TOP: f32 = 158.0;

/// 某块表面的视图。`kind` 里的下标必须来自当前 `scene(app)`。
pub fn view<'a>(app: &'a App, kind: Kind) -> Element<'a, Message> {
    match kind {
        Kind::Wallpaper => {
            crate::desktop_icons::with_wallpaper(app, wallpaper(app.settings.wallpaper_is_dark()))
        }
        Kind::WallpaperOn(_) => wallpaper(app.settings.wallpaper_is_dark()),
        Kind::Desktop => crate::desktop::view_composite(app),
        Kind::Window(id) => match app.windows.iter().find(|model| model.id == id) {
            Some(model) => window::view(app, model),
            // 窗口刚被关掉、宿主还没来得及 sync：给一块空白，别 panic
            None => blank(),
        },
        Kind::Frame(id) => match app.niri.windows.iter().find(|window| window.id == id) {
            // 被压住 / 拖拽刚结束还没定下来：表面留着但什么都不画。
            // 不画而不是卸载，`Surface::hidden` 里有原因（残影 + 拖拽断掉）。
            Some(window) if frame_visible(app, window) => crate::frame::view(app, window),
            _ => blank(),
        },
        Kind::Dock => dock::view(app),
        // 4px 触发条：进入就把 Dock 叫出来；离开时如果指针也没停在 Dock
        // 上就收回。它本身不画任何像素。
        Kind::DockTrigger => iced::widget::mouse_area(
            iced::widget::container(aqua_ui::gap(Length::Fill, Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .on_enter(Message::DockEdge(true))
        .on_exit(Message::DockEdge(false))
        .el(),
        Kind::Menubar => menubar::view(app),
        // 副屏只有左边的应用菜单，右侧状态区留在主屏（和 macOS 一致）。
        Kind::MenubarOn(_) => menubar::view_secondary(app),
        Kind::Notification => notification::stack_view(app),
        Kind::Osd => match &app.osd {
            Some(state) if !state.expired() => osd::view(app, state),
            _ => blank(),
        },
        Kind::WorkspaceBar => crate::workspace_bar::view(app),
        Kind::Menu | Kind::MenuOn(_) => {
            match app.open_menu.and_then(|index| app.menus.get(index)) {
                Some(model) => crate::menu::panel(app.aqua, model, app.hover_item),
                None => blank(),
            }
        }
        Kind::ControlCenter => {
            if app.nc_open {
                crate::notification_center::view(app)
            } else {
                crate::control_center::view(app)
            }
        }
        Kind::StatusMenu => crate::status_menu::view(app),
        Kind::Spotlight => crate::spotlight::view(app),
        Kind::Launchpad => crate::launchpad::view(app),
        Kind::DockStack => crate::dock::stack_view(app),
        Kind::SessionOn(index) => match screens(app).get(index as usize) {
            Some(screen) => crate::session::view_sized(app, screen.width, screen.height),
            None => crate::session::view(app),
        },
        Kind::Session => crate::session::view(app),
        Kind::ContextMenu => match &app.context {
            Some(context) => crate::menu::panel_items(app.aqua, &context.items, app.hover_item),
            None => blank(),
        },
        Kind::Submenu => match &app.submenu {
            Some(submenu) => {
                crate::menu::panel_submenu(app.aqua, &submenu.items, submenu.hover)
            }
            None => blank(),
        },
        // 压暗：空闲时是一层 40% 黑纱、点哪儿都「醒过来」；软件调光时
        // 透明度跟着亮度走，而且不吃指针（`content_rect` 返回空）。
        Kind::DimOn(index) => match screens(app).get(index as usize) {
            Some(screen) => crate::session::view_veil_sized(
                screen.width,
                screen.height,
                app.veil_alpha(),
                app.veil_is_idle(),
            ),
            None => crate::session::view_veil_sized(
                crate::app::view_w(),
                crate::app::view_h(),
                app.veil_alpha(),
                app.veil_is_idle(),
            ),
        },
        Kind::Dim => crate::session::view_veil_sized(
            crate::app::view_w(),
            crate::app::view_h(),
            app.veil_alpha(),
            app.veil_is_idle(),
        ),
        // polkit 优先于确认框：授权过程中还会跳出「要不要允许」的确认，两个同时
        // 出现时先让用户把密码输完。文件选择面板排在最后：它最不可能和那两个
        // 同时出现，真撞上了也该先处理认证。
        Kind::Modal => {
            if app.polkit.is_some() {
                crate::polkit::view(app)
            } else if app.confirm.is_some() {
                crate::confirm::view(app)
            } else if app.print.is_some() {
                crate::print::view(app)
            } else if app.connect.is_some() {
                crate::connect::view(app)
            } else if app.access.is_some() {
                crate::access::view(app)
            } else {
                crate::chooser::view(app)
            }
        }
        Kind::Clipboard => crate::clipboard::view(app),
    }
}

/// 壁纸：一张 cover 填满的图
fn wallpaper<'a>(dark: bool) -> Element<'a, Message> {
    use aqua_ui::IntoElement;
    use iced::widget::{container, image};
    use iced::{ContentFit, Length};

    container(
        image(crate::assets::wallpaper_handle_for(dark))
            .width(Length::Fill)
            .height(Length::Fill)
            .content_fit(ContentFit::Cover),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .el()
}

/// 空视图（表面还在、内容没了时的占位）
fn blank<'a>() -> Element<'a, Message> {
    use aqua_ui::IntoElement;
    use iced::{Length, Padding};

    iced::widget::container(aqua_ui::gap(Length::Fixed(0.0), Length::Fixed(0.0)))
        .padding(Padding::default())
        .width(Length::Fill)
        .height(Length::Fill)
        .el()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_scene_is_wallpaper_windows_dock_menubar() {
        let mut app = App::new(false, false, false);
        let none = Overlays::default();
        app.notifications.clear();
        let scene = scene(&app, &none);

        assert_eq!(scene[0].kind, Kind::Wallpaper);
        assert_eq!(scene[0].rect, Rect::new(0.0, 0.0, view_w(), view_h()));

        // 末尾两块是 Dock 和菜单栏，顺序固定（菜单栏压着 Dock 那条线）
        let last = scene.len() - 1;
        assert_eq!(scene[last].kind, Kind::Menubar);
        assert_eq!(scene[last - 1].kind, Kind::Dock);

        // 内容框按设计稿摆（高度 = 玻璃条 55 + 放大空间 30 + 缩略图气泡 78）
        let dock = scene[last - 1].content;
        assert_eq!(
            dock.width,
            crate::dock::width(1.0),
            "Dock 宽度按当前条目数算"
        );
        assert_eq!(dock.x, (view_w() - crate::dock::width(1.0)) / 2.0);
        assert_eq!(dock.y, view_h() - 4.0 - crate::dock::content_height(1.0));
        assert_eq!(
            dock.height,
            metrics::DOCK_HEIGHT + metrics::DOCK_MAG_ROOM + metrics::DOCK_BUBBLE_ROOM,
            "内容比玻璃条高：上面那条留给放大后的图标与窗口缩略图"
        );

        let menubar = scene[last].content;
        assert_eq!(menubar.height, 34.0);
        assert_eq!(menubar.width, view_w());

        // 表面比内容框大出投影那圈：Dock 的玻璃投影不能贴着画布边被裁掉
        let dock_surface = scene[last - 1].rect;
        assert_eq!(dock_surface.x, dock.x - 40.0);
        assert_eq!(dock_surface.width, dock.width + 80.0);
        assert_eq!(dock_surface.y, dock.y - 40.0);
        // 底下只留到屏幕边（外扩被输出裁掉），这样 margin 才是 0 而不是负数
        assert_eq!(dock_surface.y + dock_surface.height, view_h());

        // 菜单栏没有投影，表面就等于内容
        assert_eq!(scene[last].rect, scene[last].content);
    }

    /// 软件调光：没有背光时亮度 <100% 要铺一块全屏黑纱，而且它**不吃输入**；
    /// 空闲压暗是同一块表面，但那一档要吃点击（点一下唤醒）。
    ///
    /// 场景层只能验空闲那一档（`scene` 里读的是真实背光探测，测试机是 Windows
    /// 的"有背光"分支）；亮度那条走 [`App::veil_active_with`] 的纯逻辑断言。
    #[test]
    fn software_dim_layers_a_veil_over_the_whole_desktop() {
        let mut app = App::new(false, false, false);
        let none = Overlays::default();
        app.cc.brightness = 1.0;
        assert!(
            !app.veil_active_with(false),
            "满亮度不该铺黑纱：没有可压的余量"
        );

        app.cc.brightness = 0.5;
        assert!(app.veil_active_with(false), "无背光 + 50% 要铺");
        let alpha = app.veil_alpha_with(false);
        assert!(alpha > 0.2 && alpha < 0.6, "50% 亮度的黑纱实际是 {alpha}");

        // 有背光的机器不许叠这层（硬件已经调过了）。
        assert!(app.veil_alpha_with(true) < f32::EPSILON);
        assert!(!app.veil_active_with(true));

        // 空闲压暗仍然有效，而且比软件调光更"重"（点击要唤醒）。
        app.cc.brightness = 1.0;
        app.dim = true;
        assert!(app.veil_is_idle());
        assert!(app.veil_alpha_with(true) > 0.39);

        let surfaces = scene(&app, &none);
        let dim = surfaces
            .iter()
            .find(|surface| surface.kind == Kind::Dim)
            .expect("空闲压暗要有一块 Dim 表面");
        assert_eq!(dim.rect, Rect::new(0.0, 0.0, view_w(), view_h()));

        // 关掉空闲压暗就不该再有这张表面。
        app.dim = false;
        assert!(
            !scene(&app, &none)
                .iter()
                .any(|surface| surface.kind == Kind::Dim),
            "没有可画的黑纱时不要常驻一张全屏表面"
        );
    }

    #[test]
    fn window_surface_keeps_room_for_its_shadow() {
        let app = App::new(false, false, false);
        let none = Overlays::default();
        let scene = scene(&app, &none);

        let window = scene
            .iter()
            .find(|s| s.kind == Kind::Window(0))
            .expect("第一个窗口");

        let model = &app.windows[0];
        assert_eq!(window.content.x, model.x);
        assert_eq!(window.content.y, model.y);

        // Elevation::Window = 0 8 22：左右上各 64（2.5×22 = 55，够 8 的下偏移），
        // 底下 64+8 取整到 72
        assert_eq!(window.rect.x, model.x - 64.0);
        assert_eq!(window.rect.y, model.y - 64.0);
        assert_eq!(window.rect.height, model.h + 64.0 + 72.0);
    }

    #[test]
    fn minimized_windows_drop_their_surface() {
        let mut app = App::new(false, false, false);
        let none = Overlays::default();
        let before = scene(&app, &none).len();
        app.windows[0].minimized = true;

        assert_eq!(scene(&app, &none).len(), before - 1);
        assert!(!scene(&app, &none).iter().any(|s| s.kind == Kind::Window(0)));
    }

    #[test]
    fn window_surfaces_keep_their_identity_when_reordered() {
        let mut app = App::new(false, false, false);
        let none = Overlays::default();
        let ids: Vec<u64> = app.windows.iter().map(|m| m.id).collect();

        // 置顶 = Vec 里换个位置；表面身份必须跟着 id 走，不能跟着下标走
        app.windows.swap(0, 1);

        let windows: Vec<Kind> = scene(&app, &none)
            .into_iter()
            .map(|s| s.kind)
            .filter(|kind| matches!(kind, Kind::Window(_)))
            .collect();

        assert_eq!(
            windows,
            vec![Kind::Window(ids[1]), Kind::Window(ids[0])],
            "场景按新顺序排，但每块表面还是原来那个窗口"
        );
    }

    /// SSD（现在的默认）：标题栏由合成器画，外壳**不再给真实窗口建表面**。
    ///
    /// 此前这里断言「多出一块 696×40 的 Frame 表面」；标题栏搬进 niri 之后
    /// 那块表面必须彻底消失——否则就是双标题栏（旧外挂那条白杠会浮在
    /// 合成器画的标题栏上方，位置还差一个 strut）。
    #[test]
    fn ssd_means_real_windows_get_no_frame_surface() {
        let mut app = App::new(false, false, false);
        let none = Overlays::default();
        assert!(ssd(), "默认走 SSD：合成器画标题栏");
        let before = scene(&app, &none).len();

        let foot = aqua_niri::ForeignWindow {
            id: 7,
            title: "hello".into(),
            app_id: "foot".into(),
            pid: Some(1),
            focused: true,
            workspace_id: None,
            minimized: false,
            urgent: false,
            floating: true,
            layout: crate::foreign::layout((300.0, 334.0), (696, 494)),
        };
        app.niri
            .apply(&aqua_niri::Event::Windows(vec![foot.clone()]));

        let after = scene(&app, &none);
        assert_eq!(after.len(), before, "真实窗口不该再多一块表面");
        assert!(
            !after.iter().any(|s| matches!(s.kind, Kind::Frame(_))),
            "SSD 下场景里不能有 Frame 表面"
        );

        // 关掉窗口：表面集合也不该有任何变化
        app.niri.apply(&aqua_niri::Event::WindowClosed(7));
        assert_eq!(scene(&app, &none).len(), before);
    }

    /// 多屏：每块输出各一条菜单栏 + 一张壁纸，主屏那条还是 `Menubar`。
    #[test]
    fn every_output_gets_its_own_menubar_and_wallpaper() {
        let mut app = App::new(false, false, false);
        app.notifications.clear();
        let none = Overlays::default();

        let output = |name: &str, x: i32, width: u32| aqua_niri::Output {
            name: name.into(),
            x,
            y: 0,
            width,
            height: 900,
            scale: 1.0,
            transform: "Normal".into(),
            modes: Vec::new(),
            current_mode: None,
        };
        // 主屏 1600 + 右边一块 1280
        app.niri.apply(&aqua_niri::Event::Outputs(vec![
            output("Virtual-1", 0, 1600),
            output("HDMI-A-1", 1600, 1280),
        ]));
        // 真实 shell 里视口由 host 按输出尺寸推进来；单测直接建 App 时不会走
        // 那条路径，这里补上，否则 `view_w()` 仍是设计基线 1512。
        crate::app::set_viewport(1600.0, 900.0);

        let screens = screens(&app);
        assert_eq!(screens.len(), 2);
        assert_eq!(primary(&screens), 0, "左上角那块是主屏");
        assert_eq!(screens[1].x, 1600.0);

        let scene = crate::surfaces::scene(&app, &none);
        let menubars: Vec<&Surface> = scene
            .iter()
            .filter(|s| matches!(s.kind, Kind::Menubar | Kind::MenubarOn(_)))
            .collect();
        assert_eq!(menubars.len(), 2, "两块屏各一条菜单栏");

        let main_bar = menubars
            .iter()
            .find(|s| s.kind == Kind::Menubar)
            .expect("主屏菜单栏");
        assert_eq!(main_bar.content.width, 1600.0);
        assert_eq!(main_bar.output, Some(0));

        let second = menubars
            .iter()
            .find(|s| s.kind == Kind::MenubarOn(1))
            .expect("副屏菜单栏");
        assert_eq!(second.content.width, 1280.0, "宽度跟着那块输出");
        assert_eq!(second.output, Some(1));
        assert_eq!(second.content.height, metrics::MENUBAR_HEIGHT);

        let wallpapers: Vec<&Surface> = scene
            .iter()
            .filter(|s| matches!(s.kind, Kind::Wallpaper | Kind::WallpaperOn(_)))
            .collect();
        assert_eq!(wallpapers.len(), 2, "每块屏一张壁纸，不然副屏是黑底");
        assert_eq!(wallpapers[1].content.width, 1280.0);
        assert_eq!(wallpapers[1].output, Some(1));

        // Dock 只在主屏
        let dock = scene.iter().find(|s| s.kind == Kind::Dock).expect("Dock");
        assert_eq!(dock.output, Some(0));
    }

    /// 副屏那条菜单栏：左边有应用菜单，右边**一个状态项都不许有**
    /// （macOS 的时钟 / 控制中心 / Wi-Fi 只在主屏）。
    #[test]
    fn secondary_menubar_has_no_status_area() {
        let mut app = App::new(false, false, false);
        app.notifications.clear();
        let output = |name: &str, x: i32, width: u32| aqua_niri::Output {
            name: name.into(),
            x,
            y: 0,
            width,
            height: 900,
            scale: 1.0,
            transform: "Normal".into(),
            modes: Vec::new(),
            current_mode: None,
        };
        app.niri.apply(&aqua_niri::Event::Outputs(vec![
            output("Virtual-1", 0, 1600),
            output("HDMI-A-1", 1600, 1280),
        ]));
        // 同 `every_output_...`：单测没有 shell 的视口推进，手动对齐 1600。
        crate::app::set_viewport(1600.0, 900.0);

        let mut host = crate::host::SurfaceHost::new();
        host.sync(&app).expect("建表面");

        // 右边这一段只可能是状态区：主屏有时钟字，副屏应当全空。
        //
        // 判据是「和栏底差多少」而不是「够不够亮」：菜单栏的墨色跟着壁纸走，
        // 亮壁纸配黑字、暗壁纸配白字，用绝对亮度数会把黑字全漏掉。每行的栏底
        // 取最左边那一列（左右内边距里只有背景，不会被字压到）。
        let band = 300u32;
        let mut ink = |kind: Kind| {
            let (pixels, (width, height)) = crate::host::render_surface(
                &mut host,
                &app,
                kind,
                aqua_layer::Color::TRANSPARENT,
            )
            .expect("出图");
            let stride = aqua_layer::PixelFormat::Argb8888.stride(width) as usize;
            let mut right = 0usize;
            let mut left = 0usize;
            // 最后一行是底部那条 1px 分隔线，不是墨，跳过
            for y in 0..(height as usize).saturating_sub(2) {
                let row = &pixels[y * stride..];
                for x in 0..width as usize {
                    let px = &row[x * 4..][..4];
                    // 菜单栏现在全透明：底色 alpha=0，黑字/白字都只体现在 alpha 上。
                    // 不能再拿 RGB 亮度和“底色”比——黑字和透明底都是 0，会把墨全漏掉。
                    if px[3] == 0 {
                        continue;
                    }
                    if x >= width as usize - band as usize {
                        right += 1;
                    } else if x < 400 {
                        left += 1;
                    }
                }
            }
            (left, right)
        };

        let (main_left, main_right) = ink(Kind::Menubar);
        assert!(main_left > 200, "主屏左边该有苹果和应用菜单：{main_left}");
        assert!(main_right > 100, "主屏右边该有时钟：{main_right}");

        let (second_left, second_right) = ink(Kind::MenubarOn(1));
        assert!(second_left > 100, "副屏左边该有应用菜单：{second_left}");
        assert_eq!(second_right, 0, "副屏右边不该有任何状态项");
    }

    /// 副屏菜单栏上点开的菜单必须开在副屏，不能跑到主屏去。
    #[test]
    fn a_menu_opens_on_the_screen_its_menubar_is_on() {
        let mut app = App::new(false, false, false);
        app.notifications.clear();
        let output = |name: &str, x: i32, width: u32| aqua_niri::Output {
            name: name.into(),
            x,
            y: 0,
            width,
            height: 900,
            scale: 1.0,
            transform: "Normal".into(),
            modes: Vec::new(),
            current_mode: None,
        };
        app.niri.apply(&aqua_niri::Event::Outputs(vec![
            output("Virtual-1", 0, 1600),
            output("HDMI-A-1", 1600, 1280),
        ]));

        // 直接在副屏菜单栏上点「文件」：消息由 `host::feed` 补上输出下标
        let _ = app.update(Message::ToggleMenuOn(1, 3));
        assert_eq!(app.menu_output, 1);

        let overlays = Overlays {
            menu: Some((240.0, 300.0)),
            ..Overlays::default()
        };
        let scene = crate::surfaces::scene(&app, &overlays);
        let menu = scene
            .iter()
            .find(|s| matches!(s.kind, Kind::Menu | Kind::MenuOn(_)))
            .expect("菜单表面");
        assert_eq!(menu.kind, Kind::MenuOn(1), "副屏的菜单是 MenuOn(1)");
        assert_eq!(menu.output, Some(1));

        // 切回主屏：同一次点击落在主屏菜单栏上，菜单跟着回主屏
        let _ = app.update(Message::ToggleMenuOn(0, 3));
        let scene = crate::surfaces::scene(&app, &overlays);
        let menu = scene
            .iter()
            .find(|s| matches!(s.kind, Kind::Menu | Kind::MenuOn(_)))
            .expect("菜单表面");
        assert_eq!(menu.kind, Kind::Menu);
        assert_eq!(menu.output, Some(0));
    }

    /// 没有输出信息（Windows、`--shot`、niri 还没报）时退回单屏，
    /// 一切都还是 0 号表面、原来的尺寸。
    #[test]
    fn without_outputs_the_shell_still_thinks_in_one_screen() {
        let app = App::new(false, false, false);
        let screens = screens(&app);
        assert_eq!(screens.len(), 1);
        assert_eq!(screens[0].name, None, "没有输出就不指定输出");
        assert_eq!(screens[0].width, view_w());
        assert_eq!(primary(&screens), 0);
    }

    /// 启动台/锁屏这类整屏页面打开时，旧路径不能把标题栏浮在上面。
    ///
    /// SSD 下这层判断已经不起作用（合成器自己会盖住），但 `legacy_frames_allowed`
    /// 这条规则还得钉住：`AQUA_DECOR=0` 退回旧路径时它就是唯一的闸门。
    #[test]
    fn full_screen_pages_hide_the_window_frames() {
        let mut app = App::new(false, false, false);
        let none = Overlays::default();
        assert!(legacy_frames_allowed(&app));
        assert!(
            !scene(&app, &none)
                .iter()
                .any(|s| matches!(s.kind, Kind::Frame(_)))
        );

        app.launchpad_open = true;
        assert!(!legacy_frames_allowed(&app), "启动台盖住一切");
        app.launchpad_open = false;

        app.force_quit_open = true;
        assert!(!legacy_frames_allowed(&app), "强制退出页同样盖住");
        app.force_quit_open = false;

        app.niri.overview = true;
        assert!(!legacy_frames_allowed(&app), "概览里标题栏不跟着缩放");
        app.niri.overview = false;

        assert!(legacy_frames_allowed(&app), "回到桌面又该允许");
    }

    /// 旧外挂路径的叠放规则：被**叠在上面**的窗口压住时才收起来。
    ///
    /// SSD 下没有这块表面，直接测 `frame_visible_layered`——规则本身仍是层壳
    /// 路径的行为契约（`AQUA_DECOR=0` 时生效）。
    #[test]
    fn a_covered_window_loses_its_titlebar() {
        let mut app = App::new(false, false, false);
        let win = |id: u64, tile: (f64, f64), focused: bool| aqua_niri::ForeignWindow {
            id,
            title: "hello".into(),
            app_id: "foot".into(),
            pid: Some(1),
            focused,
            workspace_id: None,
            minimized: false,
            urgent: false,
            floating: true,
            layout: crate::foreign::layout(tile, (696, 494)),
        };
        let shown = |app: &App, id: u64| -> bool {
            let window = app
                .niri
                .windows
                .iter()
                .find(|w| w.id == id)
                .expect("窗口还在");
            frame_visible_layered(app, window)
        };

        // 前面那扇（聚焦）压住后面那扇的标题栏：后面那条白杠不能画，
        // 否则它会横穿前面那扇窗的内容（全是 Overlay 层，合成器分不出前后）
        let front = win(2, (200.0, 260.0), true);
        let back = win(1, (300.0, 400.0), false);
        app.niri
            .apply(&aqua_niri::Event::Windows(vec![back, front]));

        assert!(shown(&app, 2), "最上面那扇留标题栏");
        assert!(!shown(&app, 1), "被压住的那扇收起来");

        // 哪怕只被压住一个角也要整条收起来：标题栏画不了"少一截"的样子，
        // 剩下那截会白花花地盖在前面那扇窗的内容上
        let corner = win(1, (860.0, 380.0), false);
        app.niri.apply(&aqua_niri::Event::Windows(vec![
            corner,
            win(2, (200.0, 260.0), true),
        ]));
        assert!(shown(&app, 2));
        assert!(!shown(&app, 1), "只压住一个角也整条不画");

        // 两扇彻底分开时，两条标题栏都该在
        let apart = win(1, (1200.0, 700.0), false);
        app.niri.apply(&aqua_niri::Event::Windows(vec![
            apart,
            win(2, (200.0, 260.0), true),
        ]));
        assert!(shown(&app, 2));
        assert!(shown(&app, 1), "不重叠时两条都在");
    }

    #[test]
    fn a_window_on_top_keeps_its_titlebar_over_the_one_below() {
        let mut app = App::new(false, false, false);
        let none = Overlays::default();
        let win = |id: u64, tile: (f64, f64), focused: bool| aqua_niri::ForeignWindow {
            id,
            title: "hello".into(),
            app_id: "foot".into(),
            pid: Some(1),
            focused,
            workspace_id: None,
            minimized: false,
            urgent: false,
            floating: true,
            layout: crate::foreign::layout(tile, (696, 494)),
        };
        let visible = |app: &App, id: u64| {
            app.niri
                .windows
                .iter()
                .find(|w| w.id == id)
                .is_some_and(|w| frame_visible_layered(app, w))
        };

        app.niri.apply(&aqua_niri::Event::Windows(vec![
            win(1, (300.0, 400.0), false),
            win(2, (300.0, 360.0), true),
        ]));
        assert!(visible(&app, 2), "最上面那扇的标题栏必须留着");
        assert!(!visible(&app, 1), "被压在下面的那扇才该收起来");

        // 焦点换到下面那扇 = niri 把它 raise 到最前，叠放顺序跟着翻
        app.niri.apply(&aqua_niri::Event::WindowFocus(Some(1)));
        assert_eq!(app.niri.rank(1), 0, "刚拿到焦点的那扇排到最前");
        assert_eq!(app.niri.rank(2), 1);

        // 位置对调，让"后面那扇"这次真的被压住：判断依据必须是叠放顺序，
        // 不是谁先到、也不是窗口列表里的下标
        app.niri.apply(&aqua_niri::Event::Windows(vec![
            win(1, (300.0, 360.0), true),
            win(2, (300.0, 400.0), false),
        ]));
        assert!(visible(&app, 1), "换了前后，现在在最前面的那扇要露着");
        assert!(!visible(&app, 2), "被压住的那扇收起来");

        // 拖拽中的那扇无条件露着：标题栏就是把手，半路消失等于把拖拽掐断
        let dragged = app
            .niri
            .windows
            .iter()
            .find(|w| w.id == 2)
            .cloned()
            .unwrap();
        app.foreign.begin(&dragged, (0.0, 0.0));
        assert!(visible(&app, 2), "拖拽中的标题栏不能消失");
        app.foreign.end();
    }

    #[test]
    fn notifications_get_one_surface_for_the_whole_stack() {
        let mut app = App::new(false, false, false);
        let none = Overlays::default();
        app.notifications = crate::notification::seed().into_iter().take(2).collect();

        let scene = scene(&app, &none);
        let note = scene
            .iter()
            .find(|s| s.kind == Kind::Notification)
            .expect("通知表面应该在场景里");

        assert_eq!(note.content.width, metrics::NOTIFICATION_W);
        // 两张卡 + 一个 8 的缝
        assert_eq!(note.content.height, metrics::NOTIFICATION_H * 2.0 + 8.0);
        assert_eq!(
            note.content.x,
            view_w() - metrics::NOTIFICATION_MARGIN - metrics::NOTIFICATION_W
        );
    }

    #[test]
    fn osd_is_a_bottom_centered_surface_that_disappears_when_expired() {
        let mut app = App::new(false, false, false);
        app.notifications.clear();
        app.osd = Some(osd::State::volume(0.35, false));
        let overlays = Overlays::default();

        let initial = scene(&app, &overlays);
        let osd = initial
            .iter()
            .find(|s| s.kind == Kind::Osd)
            .expect("OSD 表面应该在场景里");
        assert_eq!(osd.content.width, osd::WIDTH);
        assert_eq!(osd.content.y + osd.content.height, view_h() - 108.0);
        assert_eq!(osd.content.x, (view_w() - osd::WIDTH) / 2.0);

        app.osd = Some(osd::State {
            shown_at: std::time::Instant::now()
                - osd::VISIBLE
                - std::time::Duration::from_millis(1),
            ..osd::State::volume(0.35, false)
        });
        assert!(!scene(&app, &overlays).iter().any(|s| s.kind == Kind::Osd));
    }

    #[test]
    fn dock_scale_changes_surface_size_and_keeps_it_on_the_bottom() {
        let mut app = App::new(false, false, false);
        app.notifications.clear();
        app.settings.dock_scale = 1.2;
        let overlays = Overlays::default();

        let scene = scene(&app, &overlays);
        let dock = scene.iter().find(|s| s.kind == Kind::Dock).expect("Dock");
        assert_eq!(dock.content.width, crate::dock::width(1.2));
        assert_eq!(dock.content.height, crate::dock::content_height(1.2));
        assert!(
            dock.content.x >= 0.0 && dock.content.x + dock.content.width <= view_w(),
            "最大档也要留在屏内：{dock:?}"
        );
        assert_eq!(
            dock.content.y + dock.content.height,
            view_h() - metrics::DOCK_MARGIN_BOTTOM
        );
    }

    #[test]
    fn dock_follows_the_selected_screen_edge() {
        let mut app = App::new(false, false, false);
        app.notifications.clear();
        let overlays = Overlays::default();

        app.settings.dock_position = crate::config::DockPosition::Left;
        let left_scene = scene(&app, &overlays);
        let dock = left_scene
            .iter()
            .find(|s| s.kind == Kind::Dock)
            .expect("Dock");
        assert_eq!(dock.content.x, 4.0, "左侧 Dock 要贴左边");
        assert!(
            dock.content.y >= crate::menubar::HEIGHT,
            "左侧 Dock 不该钻到菜单栏底下：{dock:?}"
        );
        assert!(dock.content.height > dock.content.width, "左侧 Dock 是竖条");

        app.settings.dock_position = crate::config::DockPosition::Right;
        let right_scene = scene(&app, &overlays);
        let dock = right_scene
            .iter()
            .find(|s| s.kind == Kind::Dock)
            .expect("Dock");
        assert_eq!(
            dock.content.x + dock.content.width,
            view_w() - 4.0,
            "右侧 Dock 要贴右边"
        );

        // 自动隐藏：左右各留一条 4px 竖触发条，不是底部横条。
        app.settings.dock_autohide = true;
        app.dock_reveal = false;
        let hidden_scene = scene(&app, &overlays);
        let trigger = hidden_scene
            .iter()
            .find(|s| s.kind == Kind::DockTrigger)
            .expect("右侧触发条");
        assert_eq!(trigger.content.width, 4.0);
        assert_eq!(trigger.content.height, view_h());
        assert_eq!(trigger.content.x + trigger.content.width, view_w());
    }

    #[test]
    fn overview_hides_the_dock() {
        // N2 验收：niri 概览一开，Dock 收起（macOS 调度中心也盖住 Dock）
        let mut app = App::new(false, false, false);
        app.notifications.clear();
        let overlays = Overlays::default();

        assert!(scene(&app, &overlays).iter().any(|s| s.kind == Kind::Dock));

        app.niri.overview = true;
        let with_overview = scene(&app, &overlays);
        assert!(!with_overview.iter().any(|s| s.kind == Kind::Dock));
        // 菜单栏还在：概览是 niri 画的，外壳的栏不该跟着消失
        assert!(with_overview.iter().any(|s| s.kind == Kind::Menubar));

        app.niri.overview = false;
        assert!(scene(&app, &overlays).iter().any(|s| s.kind == Kind::Dock));
    }

    /// 概览打开时，底部要出现工作区导航条；平时既不建表面也不占位。
    #[test]
    fn overview_shows_the_workspace_bar_only_while_it_is_open() {
        let mut app = App::new(false, false, false);
        app.notifications.clear();
        let overlays = Overlays::default();

        assert!(
            !scene(&app, &overlays)
                .iter()
                .any(|s| s.kind == Kind::WorkspaceBar),
            "平时不画工作区条"
        );

        app.niri.overview = true;
        // 没有工作区快照时也不画（niri 没连上 / 还没收到事件）。
        assert!(
            !scene(&app, &overlays)
                .iter()
                .any(|s| s.kind == Kind::WorkspaceBar)
        );

        app.niri.workspaces = vec![
            aqua_niri::Workspace {
                id: 1,
                idx: 0,
                name: None,
                output: None,
                urgent: false,
                active: true,
                focused: true,
                active_window: None,
            },
            aqua_niri::Workspace {
                id: 2,
                idx: 1,
                name: None,
                output: None,
                urgent: false,
                active: true,
                focused: false,
                active_window: None,
            },
        ];
        let with_bar = scene(&app, &overlays);
        let bar = with_bar
            .iter()
            .find(|s| s.kind == Kind::WorkspaceBar)
            .expect("概览打开要有工作区条");
        assert!((bar.content.width - crate::workspace_bar::surface_width(&app)).abs() < 0.5);
        assert_eq!(bar.content.height, crate::workspace_bar::HEIGHT);
        // 居中、贴在底部区域（Dock 平时所在的位置上方）
        assert!((bar.content.x - (view_w() - bar.content.width) / 2.0).abs() < 0.5);

        // 锁屏 / 启动台打开时不该留一条工作区条在底下。
        app.session = crate::app::Session::Locked;
        assert!(
            !scene(&app, &overlays)
                .iter()
                .any(|s| s.kind == Kind::WorkspaceBar)
        );
    }

    #[test]
    fn autohide_keeps_a_bottom_trigger_and_reveals_the_dock() {
        let mut app = App::new(false, false, false);
        app.notifications.clear();
        let overlays = Overlays::default();
        app.settings.dock_autohide = true;
        app.dock_reveal = false;

        let hidden = scene(&app, &overlays);
        assert!(
            !hidden.iter().any(|s| s.kind == Kind::Dock),
            "隐藏时不该留 Dock 表面"
        );
        let trigger = hidden
            .iter()
            .find(|s| s.kind == Kind::DockTrigger)
            .expect("底边触发条");
        assert_eq!(trigger.content.y + trigger.content.height, view_h());
        assert_eq!(trigger.content.height, 4.0);

        app.dock_reveal = true;
        let shown = scene(&app, &overlays);
        assert!(shown.iter().any(|s| s.kind == Kind::Dock));
        assert!(
            shown.iter().any(|s| s.kind == Kind::DockTrigger),
            "露出时触发条还在，被 Dock 盖住"
        );

        app.niri.overview = true;
        let overview = scene(&app, &overlays);
        assert!(!overview.iter().any(|s| s.kind == Kind::Dock));
        assert!(!overview.iter().any(|s| s.kind == Kind::DockTrigger));
    }

    #[test]
    fn a_fullscreen_real_window_hides_the_menubar_and_dock() {
        let mut app = App::new(false, false, false);
        app.notifications.clear();
        let overlays = Overlays::default();
        app.niri
            .apply(&aqua_niri::Event::Outputs(vec![aqua_niri::Output {
                name: "Virtual-1".into(),
                x: 0,
                y: 0,
                width: 1600,
                height: 900,
                scale: 1.0,
                transform: "Normal".into(),
                modes: Vec::new(),
                current_mode: None,
            }]));
        app.niri.apply(&aqua_niri::Event::Workspaces(vec![
            aqua_niri::proto::Workspace {
                id: 1,
                idx: 1,
                name: None,
                output: Some("Virtual-1".into()),
                urgent: false,
                active: true,
                focused: true,
                active_window: Some(7),
            },
        ]));
        app.niri
            .apply(&aqua_niri::Event::Windows(vec![aqua_niri::ForeignWindow {
                id: 7,
                title: "视频".into(),
                app_id: "mpv".into(),
                pid: Some(70),
                focused: true,
                workspace_id: Some(1),
                minimized: false,
                urgent: false,
                floating: false,
                layout: aqua_niri::WindowLayout {
                    // tile 铺满整块输出、贴在原点：全屏（window_size 可以小于输出）
                    tile_pos: Some((0.0, 0.0)),
                    offset: (0.0, 0.0),
                    size: (1580, 880),
                    tile_size: (1600.0, 900.0),
                },
            }]));

        let full = scene(&app, &overlays);
        assert!(
            !full.iter().any(|s| s.kind == Kind::Menubar),
            "全屏时主屏菜单栏收起"
        );
        assert!(
            !full.iter().any(|s| s.kind == Kind::Dock),
            "全屏时 Dock 收起"
        );

        // 退出全屏：高度回到工作区（900 - 34 struts）
        app.niri.apply(&aqua_niri::Event::WindowLayouts(vec![(
            7,
            aqua_niri::WindowLayout {
                tile_pos: Some((0.0, 0.0)),
                offset: (0.0, 0.0),
                size: (1600, 866),
                tile_size: (1600.0, 866.0),
            },
        )]));
        let normal = scene(&app, &overlays);
        assert!(normal.iter().any(|s| s.kind == Kind::Menubar));
        assert!(normal.iter().any(|s| s.kind == Kind::Dock));
    }

    #[test]
    fn a_fullscreen_window_on_a_second_screen_keeps_the_main_bar() {
        let mut app = App::new(false, false, false);
        app.notifications.clear();
        let output = |name: &str, x: i32| aqua_niri::Output {
            name: name.into(),
            x,
            y: 0,
            width: 1600,
            height: 900,
            scale: 1.0,
            transform: "Normal".into(),
            modes: Vec::new(),
            current_mode: None,
        };
        app.niri.apply(&aqua_niri::Event::Outputs(vec![
            output("Virtual-1", 0),
            output("HDMI-A-1", 1600),
        ]));
        app.niri.apply(&aqua_niri::Event::Workspaces(vec![
            aqua_niri::proto::Workspace {
                id: 1,
                idx: 1,
                name: None,
                output: Some("Virtual-1".into()),
                urgent: false,
                active: true,
                focused: false,
                active_window: None,
            },
            aqua_niri::proto::Workspace {
                id: 2,
                idx: 1,
                name: None,
                output: Some("HDMI-A-1".into()),
                urgent: false,
                active: true,
                focused: true,
                active_window: Some(8),
            },
        ]));
        app.niri
            .apply(&aqua_niri::Event::Windows(vec![aqua_niri::ForeignWindow {
                id: 8,
                title: "演示".into(),
                app_id: "mpv".into(),
                pid: Some(80),
                focused: true,
                workspace_id: Some(2),
                minimized: false,
                urgent: false,
                floating: false,
                layout: aqua_niri::WindowLayout {
                    tile_pos: Some((0.0, 0.0)),
                    offset: (0.0, 0.0),
                    size: (1580, 880),
                    tile_size: (1600.0, 900.0),
                },
            }]));

        let scene = scene(&app, &Overlays::default());
        assert!(
            !scene.iter().any(|s| s.kind == Kind::MenubarOn(1)),
            "副屏全屏时副屏菜单栏收起"
        );
        assert!(
            scene.iter().any(|s| s.kind == Kind::Menubar),
            "主屏菜单栏不能被副屏全屏带走"
        );
        assert!(scene.iter().any(|s| s.kind == Kind::Dock));
    }

    #[test]
    fn overlays_follow_the_focused_screen() {
        let mut app = App::new(false, false, false);
        let output = |name: &str, x: i32, width: u32| aqua_niri::Output {
            name: name.into(),
            x,
            y: 0,
            width,
            height: 900,
            scale: 1.0,
            transform: "Normal".into(),
            modes: Vec::new(),
            current_mode: None,
        };
        app.niri.apply(&aqua_niri::Event::Outputs(vec![
            output("Virtual-1", 0, 1600),
            output("HDMI-A-1", 1600, 1280),
        ]));
        app.niri.apply(&aqua_niri::Event::Workspaces(vec![
            aqua_niri::proto::Workspace {
                id: 1,
                idx: 1,
                name: None,
                output: Some("Virtual-1".into()),
                urgent: false,
                active: true,
                focused: false,
                active_window: None,
            },
            aqua_niri::proto::Workspace {
                id: 2,
                idx: 1,
                name: None,
                output: Some("HDMI-A-1".into()),
                urgent: false,
                active: true,
                focused: true,
                active_window: None,
            },
        ]));
        app.cc_open = true;

        let scene = scene(
            &app,
            &Overlays {
                control_center: Some((320.0, 240.0)),
                ..Overlays::default()
            },
        );
        let panel = scene
            .iter()
            .find(|s| s.kind == Kind::ControlCenter)
            .expect("控制中心");
        assert_eq!(panel.output, Some(1), "控制中心要开在焦点所在副屏");
        assert_eq!(panel.content.x, 1280.0 - CONTROL_CENTER_RIGHT - 320.0);
    }

    #[test]
    fn notification_center_reuses_the_control_center_surface() {
        let mut app = App::new(false, false, false);
        app.nc_open = true;
        let overlays = Overlays {
            control_center: Some((320.0, 240.0)),
            ..Overlays::default()
        };

        let scene = scene(&app, &overlays);
        let panel = scene
            .iter()
            .find(|s| s.kind == Kind::ControlCenter)
            .expect("通知中心要占用控制中心那块表面");
        assert_eq!(panel.content.width, 320.0);
        assert_eq!(panel.content.x, view_w() - CONTROL_CENTER_RIGHT - 320.0);
        assert!(
            !scene.iter().any(|s| s.kind == Kind::Notification),
            "通知中心打开时通知栈要让位"
        );
    }

    #[test]
    fn control_center_hides_notifications() {
        let app = App::new(false, true, false);
        let none = Overlays::default();

        assert!(
            !app.notifications.is_empty(),
            "前提：控制中心模式确实有通知"
        );
        assert!(
            !scene(&app, &none)
                .iter()
                .any(|s| s.kind == Kind::Notification)
        );
    }

    #[test]
    fn rect_contains_uses_half_open_bounds() {
        let rect = Rect::new(10.0, 20.0, 100.0, 50.0);

        assert!(rect.contains((10.0, 20.0)));
        assert!(rect.contains((109.9, 69.9)));
        // 右边界、下边界不算在里面，相邻两块表面才不会都吃到同一个点
        assert!(!rect.contains((110.0, 40.0)));
        assert!(!rect.contains((40.0, 70.0)));
        assert!(!rect.contains((9.9, 40.0)));
    }
}

#[cfg(test)]
mod window_identity_tests {
    use super::*;

    fn output(name: &str, x: i32, width: u32) -> aqua_niri::Output {
        aqua_niri::Output {
            name: name.into(),
            x,
            y: 0,
            width,
            height: 900,
            scale: 1.0,
            transform: "Normal".into(),
            modes: Vec::new(),
            current_mode: None,
        }
    }

    fn workspace(id: u64, output: &str, active: bool) -> aqua_niri::Workspace {
        aqua_niri::Workspace {
            id,
            idx: id as u8,
            name: None,
            output: Some(output.into()),
            urgent: false,
            active,
            focused: active,
            active_window: None,
        }
    }

    /// 两块屏、三块工作区：主屏 1/2，副屏 3。
    fn two_screens(app: &mut App) {
        app.notifications.clear();
        app.niri.apply(&aqua_niri::Event::Outputs(vec![
            output("Virtual-1", 0, 1512),
            output("HDMI-A-1", 1512, 1280),
        ]));
        app.niri.apply(&aqua_niri::Event::Workspaces(vec![
            workspace(1, "Virtual-1", true),
            workspace(2, "Virtual-1", false),
            workspace(3, "HDMI-A-1", true),
        ]));
    }

    /// 窗口属于工作区 2：切到工作区 1 时整块不进场景，切回来再出现。
    #[test]
    fn a_window_leaves_the_scene_when_its_workspace_is_not_active() {
        let mut app = App::new(false, false, false);
        two_screens(&mut app);
        let id = app.windows[0].id;
        app.windows[0].workspace = 2;
        app.windows[0].minimized = false;

        let scene = super::scene(&app, &Overlays::default());
        assert!(
            !scene.iter().any(|surface| surface.kind == Kind::Window(id)),
            "工作区 2 的窗口不该出现在工作区 1"
        );

        // 切到工作区 2
        app.niri.apply(&aqua_niri::Event::Workspaces(vec![
            workspace(1, "Virtual-1", false),
            workspace(2, "Virtual-1", true),
            workspace(3, "HDMI-A-1", true),
        ]));
        let scene = super::scene(&app, &Overlays::default());
        assert!(
            scene.iter().any(|surface| surface.kind == Kind::Window(id)),
            "切回工作区 2，窗口要回来"
        );
    }

    /// 副屏上的窗口用副屏自己的坐标，并且挂在第二块输出上。
    #[test]
    fn a_window_on_the_second_screen_is_local_to_that_screen() {
        let mut app = App::new(false, false, false);
        two_screens(&mut app);
        let id = app.windows[0].id;
        app.windows[0].output = 1;
        app.windows[0].workspace = 3;
        app.windows[0].x = 100.0;
        app.windows[0].y = 150.0;
        app.windows[0].minimized = false;

        let scene = super::scene(&app, &Overlays::default());
        let surface = scene
            .iter()
            .find(|surface| surface.kind == Kind::Window(id))
            .expect("副屏上应该有一扇窗口");
        assert_eq!(surface.output, Some(1));
        assert_eq!(surface.content.x, 100.0, "x 是副屏内部坐标，不再加 1512");
        assert!(surface.content.y >= 150.0);
    }

    /// 邻居只看真正在指定方向、且有重叠的那块屏。
    #[test]
    fn neighbour_only_considers_screens_in_that_direction() {
        let mut app = App::new(false, false, false);
        two_screens(&mut app);
        let screens = screens(&app);
        assert_eq!(screens.len(), 2);

        assert_eq!(neighbour(&screens, 0, ScreenDir::Right), Some(1));
        assert_eq!(neighbour(&screens, 1, ScreenDir::Left), Some(0));
        assert_eq!(neighbour(&screens, 0, ScreenDir::Left), None, "左边没有屏");
        assert_eq!(neighbour(&screens, 1, ScreenDir::Right), None, "右边没有屏");
    }

    /// 「移到显示器」把内置窗口搬过去：输出、工作区、几何一起改。
    #[test]
    fn moving_a_builtin_window_to_the_next_screen_keeps_it_visible() {
        let mut app = App::new(false, false, false);
        two_screens(&mut app);
        let id = app.windows[0].id;
        app.windows[0].output = 0;
        app.windows[0].workspace = 1;
        app.windows[0].x = 200.0;
        app.windows[0].y = 150.0;
        app.windows[0].w = 900.0;
        app.windows[0].h = 600.0;
        app.windows[0].minimized = false;

        let moved = app.move_builtin_window(id, ScreenDir::Right);
        assert!(moved);

        let model = app.windows.iter().find(|model| model.id == id).unwrap();
        assert_eq!(model.output, 1);
        assert_eq!(model.workspace, 3, "要归到副屏当前的工作区，否则会直接消失");
        assert!(model.x + model.w <= 1280.0, "整扇窗留在副屏里");
        assert!(crate::surfaces::window_visible(&app, model));
    }

    /// 没有相邻屏时「移到显示器」返回 false，交回给 niri 处理真实窗口。
    #[test]
    fn moving_to_a_missing_screen_is_a_noop() {
        let mut app = App::new(false, false, false);
        two_screens(&mut app);
        let id = app.windows[0].id;
        app.windows[0].output = 0;
        app.windows[0].workspace = 1;
        app.windows[0].minimized = false;
        assert!(!app.move_builtin_window(id, ScreenDir::Left));
        assert_eq!(app.windows.iter().find(|m| m.id == id).unwrap().output, 0);
    }
}

#[cfg(test)]
mod menu_placement_tests {
    use super::*;

    fn output(name: &str, x: i32, width: u32) -> aqua_niri::Output {
        aqua_niri::Output {
            name: name.into(),
            x,
            y: 0,
            width,
            height: 860,
            scale: 1.0,
            transform: "Normal".into(),
            modes: Vec::new(),
            current_mode: None,
        }
    }

    /// 副屏比主屏窄时，最右边那个菜单必须整块留在副屏里。
    ///
    /// 以前菜单左边缘直接取 `menu_x()`（按 1512 的坐标算出来的），副屏只有
    /// 640 宽时面板右边会伸出屏外、被合成器裁掉半块。
    #[test]
    fn a_menu_near_the_right_edge_stays_inside_its_own_screen() {
        let mut app = App::new(false, false, false);
        app.notifications.clear();
        app.niri.apply(&aqua_niri::Event::Outputs(vec![
            output("Virtual-1", 0, 1512),
            output("HDMI-A-1", 1512, 640),
        ]));

        // 在副屏菜单栏最右端点开最后一项菜单。锚点就是 `toggle_menu` 里那一步：
        // 指针 600 减 6（菜单往标题左边偏一点）；坐标是那块表面内部的坐标。
        app.menubar_x = 600.0;
        app.menu_anchor = Some(594.0);
        app.open_menu = Some(app.menus.len() - 1);
        app.menu_output = 1;

        let overlays = Overlays {
            menu: Some((crate::menu::PANEL_WIDTH, 273.0)),
            ..Overlays::default()
        };
        let scene = super::scene(&app, &overlays);
        let menu = scene
            .iter()
            .find(|surface| surface.kind == Kind::MenuOn(1))
            .expect("副屏上应该有一块菜单表面");

        assert!(menu.content.x >= 0.0, "菜单不能跑到屏幕左边外面");
        assert!(
            menu.content.x + menu.content.width <= 640.0,
            "菜单要整块留在副屏里：x={} w={}",
            menu.content.x,
            menu.content.width
        );
        // 夹取是「刚好贴右边」，不是随便挪
        assert_eq!(menu.content.x, 640.0 - crate::menu::PANEL_WIDTH);

        // 主屏（1512）上同样的锚点不该被夹：594 < 1512-244
        app.menu_anchor = Some(594.0);
        app.open_menu = Some(app.menus.len() - 1);
        app.menu_output = 0;
        let primary_scene = super::scene(&app, &overlays);
        let menu = primary_scene
            .iter()
            .find(|surface| surface.kind == Kind::Menu)
            .expect("主屏上的菜单");
        assert_eq!(menu.content.x, 594.0, "主屏上保持贴着标题");
    }
}
