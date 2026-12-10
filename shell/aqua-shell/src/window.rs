//! 窗口外壳。
//!
//! 圆角 16、标题区 52、侧栏 240、红绿灯 14/68/13（左边距 20、命中区 22）、
//! 标题 15pt/600。窗口**只负责装饰与几何**；里面是什么由 `apps` 决定：
//! Finder / 系统设置 / 备忘录有侧栏（红绿灯在侧栏顶上，macOS 的样式），
//! 文本编辑 / 预览 / 计算器是普通标题栏。

use std::time::Instant;

use aqua_theme::{TextStyle, TrafficLight, metrics};
use aqua_ui::glyph;
use aqua_ui::icons::{self, Glyph};
use aqua_ui::label;
use iced::widget::{column, container, mouse_area, row, stack};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Message};
use crate::apps;
use aqua_ui::IntoElement;

pub struct Model {
    /// 稳定标识：窗口拖动/置顶都按 id 走，避免 vec 重排后索引错位
    pub id: u64,
    /// 属于哪个应用（Dock 的 key）。Dock 点击要靠它找回自己的窗口
    pub app: &'static str,
    /// 挂在哪块输出上（`surfaces::screens` 的下标）。
    ///
    /// `x/y` 是**这块输出内部**的坐标，不是整块桌面空间的坐标：layer surface
    /// 只能贴在输出上，坐标一旦混用，副屏上的窗口点哪儿都差一块屏的距离。
    pub output: u8,
    /// 属于哪个工作区（niri 的 workspace id）。
    ///
    /// `0` = 还没绑定（没有 niri 会话时）：跟随所在输出、永远可见。
    /// 绑定之后切到别的工作区，这扇窗会收起来（见 `surfaces::window_visible`），
    /// 和 macOS 的「窗口属于桌面」一致。
    pub workspace: u64,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// 最小化后只留 Dock 指示点，不再参与合成
    pub minimized: bool,
    /// 绿色按钮的「最佳尺寸」开关
    pub zoomed: bool,
    /// 真全屏：隐藏标题栏/侧栏，铺满整块输出；`⌃⌘F` 或窗口菜单切换。
    pub fullscreen: bool,
    /// 进入全屏前的几何，退出时还原
    pub fullscreen_restore: (f32, f32, f32, f32),
    /// 打开 zoom 前的几何，用于还原
    pub restore: (f32, f32, f32, f32),
    pub content: apps::Content,
    /// 打开 / 关闭的位移动画。测试与 `--shot` 会 settle 到 0，
    /// 只有真实窗口启动时才从 16px 下方滑上来。
    pub anim: Anim,
}

/// 窗口开合位移：不缩放内容（iced 没有整棵子树 scale），只用表面位移，
/// 这样标题栏、侧栏、输入框的布局都不会在动画期间重排。
#[derive(Debug, Clone, Copy)]
pub struct Anim {
    offset: f32,
    start: Option<Instant>,
    closing: bool,
    /// 最小化：整扇窗向 Dock 方向滑下去，结束后才置 `minimized`。
    minimizing: bool,
    minimize_distance: f32,
}

const OPEN_SECS: f32 = 0.18;
const CLOSE_SECS: f32 = 0.14;
const MINIMIZE_SECS: f32 = 0.24;
const SLIDE_PX: f32 = 16.0;

impl Default for Anim {
    fn default() -> Self {
        Self {
            offset: 0.0,
            start: None,
            closing: false,
            minimizing: false,
            minimize_distance: 0.0,
        }
    }
}

impl Anim {
    /// 新窗口从下方 16px 滑入。
    pub fn opening() -> Self {
        Self {
            offset: SLIDE_PX,
            start: Some(Instant::now()),
            closing: false,
            ..Self::default()
        }
    }

    /// 开始关闭：从当前位置滑出 14px，由 `App::WindowAnimTick` 到点移除。
    pub fn close(&mut self) {
        if self.closing {
            return;
        }
        self.offset = 0.0;
        self.start = Some(Instant::now());
        self.closing = true;
        self.minimizing = false;
    }

    /// 开始最小化：窗口保持可见，向下滑出一整屏后再收进 Dock。
    pub fn minimize(&mut self, distance: f32) {
        self.offset = 0.0;
        self.minimize_distance = distance.max(80.0);
        self.start = Some(Instant::now());
        self.closing = false;
        self.minimizing = true;
    }

    pub fn minimizing(&self) -> bool {
        self.minimizing
    }

    /// 最小化动画到点：`App` 这一帧把窗口真正置为 minimized 并 settle。
    pub fn minimize_finished(&self) -> bool {
        self.minimizing && self.start.is_none()
    }

    /// 直接落到终态（出图 / 测试 / 最大化前用，避免动画把几何断言带偏）。
    pub fn settle(&mut self) {
        *self = Self::default();
    }

    pub fn offset(&self) -> f32 {
        self.offset
    }

    pub fn closing(&self) -> bool {
        self.closing
    }

    pub fn moving(&self) -> bool {
        self.start.is_some()
    }

    pub fn finished(&self) -> bool {
        self.closing && !self.moving()
    }

    /// 推进一步；返回 `true` 表示关闭动画已经结束，可以从窗口表里删掉。
    pub fn advance(&mut self, now: Instant) -> bool {
        let Some(start) = self.start else {
            return false;
        };
        let secs = now.saturating_duration_since(start).as_secs_f32();

        if self.minimizing {
            let t = (secs / MINIMIZE_SECS).clamp(0.0, 1.0);
            self.offset = self.minimize_distance * t * t;
            if t >= 1.0 {
                self.start = None;
            }
        } else if self.closing {
            let t = (secs / CLOSE_SECS).clamp(0.0, 1.0);
            self.offset = SLIDE_PX * 0.875 * t * t;
            if t >= 1.0 {
                self.start = None;
                return true;
            }
        } else {
            let t = (secs / OPEN_SECS).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - t).powi(3);
            self.offset = SLIDE_PX * (1.0 - ease);
            if t >= 1.0 {
                self.start = None;
                self.offset = 0.0;
            }
        }
        false
    }
}

impl Model {
    /// 表面实际 y：动画期间比 `model.y` 低几像素，内容与命中区一起挪。
    pub fn render_y(&self) -> f32 {
        self.y + self.anim.offset()
    }

    pub fn title(&self) -> String {
        self.content.title()
    }

    pub fn kind(&self) -> apps::Kind {
        self.content.kind()
    }
}

/// 测试里关掉动画：窗口几何 / 表面矩形断言直接看终态。
/// `AQUA_NO_WINDOW_ANIM=1` 也给交互脚本留一个稳定口。
pub fn animations_enabled() -> bool {
    !cfg!(test) && std::env::var_os("AQUA_NO_WINDOW_ANIM").is_none()
}

/// 红绿灯三个按钮对应的窗口动作
#[derive(Clone, Copy, Debug)]
pub enum Action {
    Close,
    Minimize,
    /// 绿灯：单击进入/退出全屏（macOS Big Sur 之后）。
    Fullscreen,
    /// 双击标题栏 / ⌥ 点绿灯：最大化（zoom）。
    Zoom,
}

/// 缩放的命中边。四角优先于四边（角 12×12 盖住边带的两端）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Edge {
    pub fn touches_left(self) -> bool {
        matches!(self, Self::Left | Self::TopLeft | Self::BottomLeft)
    }

    pub fn touches_right(self) -> bool {
        matches!(self, Self::Right | Self::TopRight | Self::BottomRight)
    }

    pub fn touches_top(self) -> bool {
        matches!(self, Self::Top | Self::TopLeft | Self::TopRight)
    }

    pub fn touches_bottom(self) -> bool {
        matches!(self, Self::Bottom | Self::BottomLeft | Self::BottomRight)
    }

    /// 指针形状。iced 的两个对角：Up = ↖↘（NESW 反过来）…按 winit 的映射来：
    /// `ResizingDiagonallyUp` → `NeswResize`（左下↔右上），Down → `NwseResize`（左上↔右下）
    pub fn cursor(self) -> iced::mouse::Interaction {
        use iced::mouse::Interaction;

        match self {
            Self::Left | Self::Right => Interaction::ResizingHorizontally,
            Self::Top | Self::Bottom => Interaction::ResizingVertically,
            Self::TopRight | Self::BottomLeft => Interaction::ResizingDiagonallyUp,
            Self::TopLeft | Self::BottomRight => Interaction::ResizingDiagonallyDown,
        }
    }
}

/// 边带宽度（内容框以内）
pub const RESIZE_BAND: f32 = 6.0;
/// 四角的方块边长
pub const RESIZE_CORNER: f32 = 12.0;

/// 指针落在窗口的哪条缩放边上（内容框坐标，`(x, y)` 相对内容框左上角）。
///
/// 这里**必须是内容框坐标**：窗口表面比内容大一圈（左/上各 100px 投影），
/// 拿表面坐标去比边带，投影区就成了看不见的缩放把手——点标题栏会被当成
/// 「拖上边」，窗口一拖就跳（真机现场）。
pub fn edge_at(x: f32, y: f32, w: f32, h: f32) -> Option<Edge> {
    if x < 0.0 || y < 0.0 || x > w || y > h {
        return None;
    }
    let band = RESIZE_BAND;
    let corner = RESIZE_CORNER;

    let left = x <= band;
    let right = x >= w - band;
    let top = y <= band;
    let bottom = y >= h - band;

    // 四角优先：12×12 的方块盖住两条边带相交的地方
    let near_left = x <= corner;
    let near_right = x >= w - corner;
    let near_top = y <= corner;
    let near_bottom = y >= h - corner;

    match (near_left, near_right, near_top, near_bottom) {
        (true, _, true, _) => Some(Edge::TopLeft),
        (_, true, true, _) => Some(Edge::TopRight),
        (true, _, _, true) => Some(Edge::BottomLeft),
        (_, true, _, true) => Some(Edge::BottomRight),
        _ if left => Some(Edge::Left),
        _ if right => Some(Edge::Right),
        _ if top => Some(Edge::Top),
        _ if bottom => Some(Edge::Bottom),
        _ => None,
    }
}
/// 最小窗口：再小侧栏和标题栏就挤不下了
pub const MIN_W: f32 = 320.0;
pub const MIN_H: f32 = 260.0;

/// 一次缩放的结果（几何原地算，方便单测）
///
/// 拖左边/上边时**右边和底边钉住**，拖右边/下边时左上角钉住；四角就是两条边同时生效。
/// 夹在屏幕里：缩放不该把窗口推出可视区（拖拽可以，那是另一回事）。
pub fn resized(
    origin: (f32, f32, f32, f32),
    edge: Edge,
    dx: f32,
    dy: f32,
    max: (f32, f32),
    menubar: f32,
) -> (f32, f32, f32, f32) {
    let (x0, y0, w0, h0) = origin;
    let right = x0 + w0;
    let bottom = y0 + h0;

    let mut x = x0;
    let mut y = y0;
    let mut w = w0;
    let mut h = h0;

    if edge.touches_left() {
        // 右边钉住：x 最多挪到「宽度正好 MIN_W」，能留在屏内就留在屏内
        let hi = right - MIN_W;
        x = (x0 + dx).min(hi);
        if hi >= 0.0 {
            x = x.max(0.0);
        }
        w = right - x;
    } else if edge.touches_right() {
        w = span(w0, dx, MIN_W, max.0 - x0);
    }

    if edge.touches_top() {
        let hi = bottom - MIN_H;
        y = (y0 + dy).min(hi);
        if hi >= menubar {
            y = y.max(menubar);
        }
        h = bottom - y;
    } else if edge.touches_bottom() {
        h = span(h0, dy, MIN_H, max.1 - y0);
    }

    (x, y, w, h)
}

/// 一段长度：不小于 `min`，也不超过可用空间 `avail`。
///
/// `avail` 比当前长度还小时（窗口已经被拖出屏幕，那条边根本摸不到），
/// 就不要把它缩水——否则缩放手感会变成「一碰就跳小」。`clamp` 的 `min > max`
/// 会 panic，这里也顺手避开了。
fn span(current: f32, delta: f32, min: f32, avail: f32) -> f32 {
    (current + delta).min(avail.max(current)).max(min)
}

/// 启动时的两扇 Finder：个人目录 + 文稿（都在真实磁盘上）
pub fn seed() -> Vec<Model> {
    let home = crate::config::home().unwrap_or_else(|| std::env::temp_dir());
    let documents = home.join("Documents");
    let documents = if documents.is_dir() {
        documents
    } else {
        home.clone()
    };

    vec![
        Model {
            id: 0,
            app: "finder",
            output: 0,
            workspace: 0,
            x: 200.0,
            y: 118.0,
            w: 900.0,
            h: 600.0,
            minimized: false,
            zoomed: false,
            fullscreen: false,
            fullscreen_restore: (200.0, 118.0, 900.0, 600.0),
            restore: (200.0, 118.0, 900.0, 600.0),
            content: apps::Content::Finder(crate::apps::finder::Model::new(home)),
            anim: Anim::default(),
        },
        Model {
            id: 1,
            app: "finder",
            output: 0,
            workspace: 0,
            x: 502.0,
            y: 238.0,
            w: 898.0,
            h: 600.0,
            minimized: false,
            zoomed: false,
            fullscreen: false,
            fullscreen_restore: (502.0, 238.0, 898.0, 600.0),
            restore: (502.0, 238.0, 898.0, 600.0),
            content: apps::Content::Finder(crate::apps::finder::Model::new(documents)),
            anim: Anim::default(),
        },
    ]
}

pub fn view<'a>(app: &'a App, model: &'a Model) -> Element<'a, Message> {
    let aqua = app.aqua;
    let active = app.focused == model.id;

    let body = apps::view(app, &model.content, model.id);
    let title = model.title();
    let toolbar = apps::toolbar(app, &model.content, model.id);
    let has_sidebar = model.kind().has_sidebar();

    // 真全屏：标题栏、工具栏、侧栏全部收起，内容铺满。退出靠 ⌃⌘F / 窗口菜单。
    if model.fullscreen {
        let surface = container(body)
            .width(Length::Fixed(model.w))
            .height(Length::Fixed(model.h))
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.content_bg)),
                ..container::Style::default()
            });
        return mouse_area(surface)
            .on_press(Message::FocusWindow(model.id))
            .el();
    }

    let content_column = if has_sidebar {
        let title_bar = title_bar(app, model, title.clone(), toolbar, false);
        column![
            title_bar,
            hairline(app),
            container(body)
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .el()
    } else {
        let title_bar = title_bar(app, model, title.clone(), toolbar, true);
        column![
            title_bar,
            hairline(app),
            container(body)
                .width(Length::Fill)
                .height(Length::Fill),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .el()
    };

    let shell = if let Some(sidebar) = app
        .show_sidebar
        .then(|| apps::sidebar(app, &model.content, model.id))
        .flatten()
    {
        let is_finder = model.content.finder().is_some();
        // 只有真的按着列宽 / 侧栏 / 标签页 / 收藏在拖时，才把整窗的
        // pointer move 接进 Finder。平时指针划过文件列表不需要重建 UI，
        // 否则每个 motion 都会跑一遍布局（之前 20%–90% CPU 的现场）。
        let finder_dragging = model
            .content
            .finder()
            .is_some_and(|finder| finder.is_dragging());
        let side_body: Element<'_, Message> = column![
            traffic_bar(app, model, active),
            container(sidebar)
                .width(Length::Fill)
                .height(Length::Fill)
                .el()
        ]
        .spacing(0.0)
        .el();
        // 访达的侧栏可以拖宽：右边缘压一条 5px 的分隔条。
        let side_body: Element<'_, Message> = if is_finder {
            stack![
                side_body,
                container(crate::apps::finder::sidebar_resizer(model.id))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::End)
                    .el()
            ]
            .width(Length::Fill)
            .height(Length::Fill)
            .el()
        } else {
            side_body
        };

        let side = container(side_body)
            .width(Length::Fixed(
                model.content.sidebar_width().unwrap_or(metrics::SIDEBAR),
            ))
            .height(Length::Fill)
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(if active {
                    aqua.palette.sidebar_bg
                } else {
                    aqua.palette.sidebar_bg_inactive
                })),
                border: aqua_ui::glass::rounded_corners(metrics::WINDOW_RADIUS, true),
                ..container::Style::default()
            });

        let body: Element<'_, Message> = row![side, content_column].width(Length::Fill).el();
        // 访达：整扇窗挂一条指针移动，列宽 / 侧栏宽 / 标签页拖拽都按
        // 窗口坐标跟手。其它应用不需要，别多挂一层。
        let body: Element<'_, Message> = if finder_dragging {
            mouse_area(body)
                .on_move(move |point| {
                    Message::Finder(
                        model.id,
                        crate::apps::finder::Msg::PointerMove(point.x, point.y),
                    )
                })
                .el()
        } else {
            body
        };

        container(body)
            .width(Length::Fixed(model.w))
            .height(Length::Fixed(model.h))
            .style(move |_theme| {
                let mut style = aqua_ui::glass::window_surface(aqua, metrics::WINDOW_RADIUS);
                if !active {
                    style.background = Some(aqua_ui::glass::solid(aqua.palette.window_bg_inactive));
                }
                style
            })
            .el()
    } else {
        container(content_column)
            .width(Length::Fixed(model.w))
            .height(Length::Fixed(model.h))
            .style(move |_theme| {
                let mut style = aqua_ui::glass::window_surface(aqua, metrics::WINDOW_RADIUS);
                if !active {
                    style.background = Some(aqua_ui::glass::solid(aqua.palette.window_bg_inactive));
                }
                style
            })
            .el()
    };

    // 缩放命中带原来是 8 个盖在窗口上的 widget：`mouse_area` 被外面那层
    // `width(Fill)/height(Fill)` 的容器拉满，8 条带子实际覆盖了整个窗口，
    // 于是「点哪儿都算拖右边」。现在改成按下时按内容框坐标算（见
    // [`edge_at`]），既准确又不会吃掉标题栏的拖拽。
    let layered = container(shell.el())
        .width(Length::Fixed(model.w))
        .height(Length::Fixed(model.h));

    // 截图工作台的画布要自己收拖拽：外层 FocusWindow 的 MouseArea 会把按下
    // 吃掉，画布永远等不到 ButtonPressed。截图窗不需要文字输入，跳过这层，
    // 直接让内容区的 Canvas / MouseArea 收事件。
    if matches!(&model.content, apps::Content::Screenshot(_)) {
        return layered.el();
    }

    mouse_area(layered)
        .on_press(Message::FocusWindow(model.id))
        .el()
}

fn hairline<'a>(app: &App) -> Element<'a, Message> {
    let aqua = app.aqua;
    container(aqua_ui::gap(Length::Fill, Length::Fixed(1.0)))
        .style(move |_theme| aqua_ui::glass::hairline(aqua))
        .el()
}

/// 内容区标题栏。`with_lights` 为真时红绿灯画在这一行（没有侧栏的窗口）。
fn title_bar<'a>(
    app: &App,
    model: &Model,
    title: String,
    toolbar: Option<Element<'a, Message>>,
    with_lights: bool,
) -> Element<'a, Message> {
    let aqua = app.aqua;

    let mut drag_children: Vec<Element<'a, Message>> = Vec::with_capacity(2);
    drag_children.push(label(title, TextStyle::Title3, aqua.palette.label));
    drag_children.push(aqua_ui::gap(Length::Fill, Length::Shrink));

    // 拖拽把手只铺「红绿灯右边」这一段，红绿灯必须留在 `mouse_area` 外面。
    //
    // `mouse_area` 会先把按下事件吃掉再往下传（侧栏那次已经踩过：把三条灯
    // 包进拖拽区，结果是「点黄灯没反应、点绿灯不最大化、点红灯不关窗」）。
    // 之前这里仍然把整条 `bar`（含灯）包进了拖拽区，于是**没有侧栏的窗口**
    // （关于本机、计算器、时钟…）三条灯全哑，实测点红点只会把焦点交给
    // 下层窗口。现在拖拽区和灯是兄弟，各收各的。
    //
    // 工具栏（访达搜索框、新建文件夹…）也必须是**拖拽区的兄弟**：
    // 放进 `mouse_area` 里时，按下会先被拖拽区吃掉，搜索框永远拿不到焦点，
    // 中文输入法也就打不进字。标题 + 弹性空白留在拖拽区里，工具栏跟在后面。
    let dragging = app.drag.is_some_and(|drag| drag.id == model.id);
    let handle = mouse_area(
        row(drag_children)
            .width(Length::Fill)
            .height(Length::Fixed(metrics::TITLEBAR))
            .align_y(Alignment::Center),
    )
    .on_press(Message::WindowPress(model.id))
    .on_right_press(Message::WindowContext(model.id))
    .on_double_click(Message::WindowAction(model.id, Action::Zoom))
    .interaction(if dragging {
        iced::mouse::Interaction::Grabbing
    } else {
        iced::mouse::Interaction::Grab
    });

    let mut children: Vec<Element<'a, Message>> = Vec::with_capacity(5);
    if with_lights {
        children.push(lights(app, model, app.focused == model.id));
        children.push(aqua_ui::gap(10.0, 0.0));
    }
    // 代理图标（访达）：标题左边一枚小文件夹。macOS 上它是「这扇窗代表
    // 哪个文件夹」的把手，拖它能搬走整个文件夹，点它定位到所在目录。
    //
    // 必须放在拖拽用的 `mouse_area` 外面当兄弟：外层会先吃掉按下事件
    // （红绿灯踩过的同一个坑），放里面就点不动了。
    if model.content.finder().is_some() {
        children.push(
            mouse_area(icons::icon(
                Glyph::Folder,
                13.0,
                aqua.palette.label_secondary,
            ))
            .on_press(Message::WindowProxy(model.id))
            .interaction(iced::mouse::Interaction::Pointer)
            .el(),
        );
        children.push(aqua_ui::gap(5.0, 0.0));
    }
    children.push(handle.el());
    // 工具栏在拖拽把手外面：搜索框、按钮先拿点击，拿不到才轮到拖窗。
    if let Some(toolbar) = toolbar {
        children.push(toolbar);
    }

    row(children)
        .width(Length::Fill)
        .height(Length::Fixed(metrics::TITLEBAR))
        .padding(Padding {
            top: 0.0,
            right: 14.0,
            bottom: 0.0,
            left: if with_lights {
                metrics::TRAFFIC_LEFT
            } else {
                18.0
            },
        })
        .align_y(Alignment::Center)
        .el()
}

/// 侧栏顶部的红绿灯条（Finder / 设置 / 备忘录）
///
/// 这条也是**拖拽把手**：Finder 的标题在右边那一列，但用户会去抓左边这条
/// （macOS 上整条顶栏都能拖）。以前这里只有红绿灯，按下去什么都不发生，
/// 表现就是「窗口拖不动」。
pub fn traffic_bar<'a>(app: &App, model: &Model, active: bool) -> Element<'a, Message> {
    let dragging = app.drag.is_some_and(|drag| drag.id == model.id);

    // 红绿灯**不能**再整体包进拖拽用的 `mouse_area`：iced 的外层会先吃掉
    // 按下事件，里面的小圆点永远收不到消息。真机症状就是「点黄灯没反应、
    // 点绿灯不最大化、点红灯不关窗」，而鼠标形状还是 Grab（说明命中了外层）。
    // 现在拖拽把手放在红绿灯右边，铺满剩下整条，红绿灯保持自己的 mouse_area。
    let handle = mouse_area(
        container(aqua_ui::gap(Length::Fill, Length::Fixed(metrics::TITLEBAR)))
            .width(Length::Fill)
            .height(Length::Fixed(metrics::TITLEBAR)),
    )
    .on_press(Message::WindowPress(model.id))
    .on_right_press(Message::WindowContext(model.id))
    .on_double_click(Message::WindowAction(model.id, Action::Zoom))
    .interaction(if dragging {
        iced::mouse::Interaction::Grabbing
    } else {
        iced::mouse::Interaction::Grab
    });

    row![lights(app, model, active), handle.el()]
        .width(Length::Fill)
        .height(Length::Fixed(metrics::TITLEBAR))
        .padding(Padding {
            top: 0.0,
            right: 12.0,
            bottom: 0.0,
            // 热区比圆点每边大 `HIT_MARGIN`，这里把它让出来，圆点仍落在 TRAFFIC_LEFT
            left: metrics::TRAFFIC_LEFT - HIT_MARGIN,
        })
        .spacing(metrics::TRAFFIC_GAP - HIT_MARGIN)
        .align_y(Alignment::Center)
        .el()
}

/// 红绿灯热区比圆点大出来的那一圈（每边）。
///
/// 圆点仍是 14（和真实窗口对齐），可点区域是 22：`TRAFFIC_HIT` 以前只定义没处用，
/// 结果是关闭按钮常常点空。
const HIT_MARGIN: f32 = (metrics::TRAFFIC_HIT - metrics::TRAFFIC_DOT) / 2.0;

fn lights<'a>(app: &App, model: &Model, active: bool) -> Element<'a, Message> {
    let aqua = app.aqua;
    // 悬停整组才出字形；失焦窗口不出（macOS 同）
    let hovered = active && app.hover_traffic == Some(model.id);

    let mut out: Vec<Element<'a, Message>> = Vec::with_capacity(3);
    for (slot, kind) in TrafficLight::ALL.into_iter().enumerate() {
        let color = if active {
            aqua.palette.traffic(kind)
        } else {
            aqua.palette.traffic_inactive
        };

        let action = match slot {
            0 => Action::Close,
            1 => Action::Minimize,
            _ => Action::Fullscreen,
        };

        let dot = container(aqua_ui::gap(
            Length::Fixed(metrics::TRAFFIC_DOT),
            Length::Fixed(metrics::TRAFFIC_DOT),
        ))
        .width(Length::Fixed(metrics::TRAFFIC_DOT))
        .height(Length::Fixed(metrics::TRAFFIC_DOT))
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(color)),
            border: iced::Border {
                color: Color::from_rgba(0.0, 0.0, 0.0, 0.06),
                width: 0.5,
                radius: (metrics::TRAFFIC_DOT / 2.0).into(),
            },
            ..container::Style::default()
        })
        .el();

        let face: Element<'a, Message> = if hovered {
            // 字形压在圆点上：× / − / +，深色半透明，字高 8
            let ink = Color::from_rgba(0.0, 0.0, 0.0, 0.55);
            let symbol: Element<'a, Message> = match slot {
                0 => icons::icon(Glyph::Close, 8.0, ink),
                1 => container(aqua_ui::gap(Length::Fixed(7.0), Length::Fixed(1.4)))
                    .style(move |_theme| container::Style {
                        background: Some(aqua_ui::glass::solid(ink)),
                        border: iced::Border {
                            color: Color::TRANSPARENT,
                            width: 0.0,
                            radius: aqua_theme::radius::pill(1.4).into(),
                        },
                        ..container::Style::default()
                    })
                    .el(),
                _ => icons::icon(Glyph::Plus, 8.0, ink),
            };

            stack![
                dot,
                container(symbol)
                    .width(Length::Fixed(metrics::TRAFFIC_DOT))
                    .height(Length::Fixed(metrics::TRAFFIC_DOT))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
            ]
            .el()
        } else {
            dot
        };

        // 透明热区：22×22，圆点居中；指针进整组就报一次
        out.push(
            mouse_area(
                container(face)
                    .width(Length::Fixed(metrics::TRAFFIC_HIT))
                    .height(Length::Fixed(metrics::TRAFFIC_HIT))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .on_press(Message::WindowAction(model.id, action))
            .on_enter(Message::HoverTraffic(model.id, true))
            .on_exit(Message::HoverTraffic(model.id, false))
            .interaction(iced::mouse::Interaction::Pointer)
            .el(),
        );
    }

    row(out)
        .spacing(metrics::TRAFFIC_GAP - 2.0 * HIT_MARGIN)
        .align_y(Alignment::Center)
        .el()
}

/// 给别的模块用的空按钮（比如设置里的灰字提示）
pub fn icon_button<'a>(app: &App, glyph_kind: glyph::Sym, size: f32) -> Element<'a, Message> {
    let aqua = app.aqua;
    container(glyph::sym_sized(
        glyph_kind,
        size,
        size + 4.0,
        aqua.palette.label_secondary,
    ))
    .width(Length::Fixed(24.0))
    .height(Length::Fixed(24.0))
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .el()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 标题栏中间（内容框 24px 处）不是缩放边：这里必须能拖窗口。
    #[test]
    fn the_title_bar_is_not_a_resize_edge() {
        assert_eq!(edge_at(300.0, 24.0, 900.0, 600.0), None);
        assert_eq!(edge_at(450.0, 300.0, 900.0, 600.0), None);
    }

    /// 四条边 6px、四角 12px。
    #[test]
    fn the_content_edges_are_resize_bands() {
        assert_eq!(edge_at(3.0, 300.0, 900.0, 600.0), Some(Edge::Left));
        assert_eq!(edge_at(897.0, 300.0, 900.0, 600.0), Some(Edge::Right));
        assert_eq!(edge_at(450.0, 3.0, 900.0, 600.0), Some(Edge::Top));
        assert_eq!(edge_at(450.0, 597.0, 900.0, 600.0), Some(Edge::Bottom));
    }

    #[test]
    fn corners_win_over_edges() {
        assert_eq!(edge_at(4.0, 4.0, 900.0, 600.0), Some(Edge::TopLeft));
        assert_eq!(edge_at(896.0, 4.0, 900.0, 600.0), Some(Edge::TopRight));
        assert_eq!(edge_at(4.0, 596.0, 900.0, 600.0), Some(Edge::BottomLeft));
        assert_eq!(edge_at(896.0, 596.0, 900.0, 600.0), Some(Edge::BottomRight));
    }

    /// 内容框外（投影区）不算：这正是「点标题栏被判成拖上边」的老毛病。
    #[test]
    fn points_outside_the_content_are_not_edges() {
        assert_eq!(edge_at(-40.0, 300.0, 900.0, 600.0), None);
        assert_eq!(edge_at(450.0, -60.0, 900.0, 600.0), None);
    }
}

#[cfg(test)]
mod anim_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn window_open_slide_settles() {
        let mut anim = Anim::opening();
        assert_eq!(anim.offset(), 16.0);
        assert!(anim.moving());
        let done = anim.advance(Instant::now() + Duration::from_millis(220));
        assert!(!done);
        assert_eq!(anim.offset(), 0.0);
        assert!(!anim.moving());
    }

    #[test]
    fn window_close_slide_finishes_and_is_removable() {
        let mut anim = Anim::default();
        anim.close();
        assert!(anim.closing());
        let done = anim.advance(Instant::now() + Duration::from_millis(200));
        assert!(done);
        assert!(anim.finished());
        assert!(!anim.moving());
    }

    /// 最小化是加速下滑：先到半程、最后落到 Dock 并只收尾一次。
    #[test]
    fn window_minimize_slides_down_then_finishes() {
        let now = Instant::now();
        let mut anim = Anim::default();
        anim.minimize(300.0);
        assert!(anim.minimizing() && anim.moving());

        anim.advance(now + Duration::from_millis(120));
        assert!(anim.minimizing());
        assert!(anim.offset() > 0.0 && anim.offset() < 300.0);

        anim.advance(now + Duration::from_millis(400));
        assert!(anim.minimize_finished());
        assert!(anim.minimizing(), "到点后等 App 收尾，不自作主张复位");

        // 到点后保持「可收尾」状态，等 App 真正收起并 settle
        anim.advance(now + Duration::from_millis(500));
        assert!(anim.minimize_finished());
        anim.settle();
        assert!(!anim.minimize_finished() && !anim.minimizing());
    }
}
