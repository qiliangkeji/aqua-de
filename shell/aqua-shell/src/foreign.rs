use aqua_niri::{ForeignWindow, WindowLayout};

use crate::surfaces::Rect;

/// 真实窗口的标题栏高度。
///
/// 直接取自绘窗口的**紧凑标题栏**高度（40）：真实窗口的标题栏是外加在内容
/// 上面的一条，只有这种"没侧栏、只有一条标题栏"的窗口才和它同高。
/// 取同一个 token 而不是写死数字，是为了以后调 `metrics::TITLEBAR_COMPACT`
/// 时两种窗框一起变，不会又变成"一边一个高度"。
pub const TITLEBAR: f32 = aqua_theme::metrics::TITLEBAR_COMPACT;

/// 顶部工作区偏移：菜单栏 layer-shell 的 `Exclusive::Zone`，等于菜单栏高度。
///
/// 取自同一个 `metrics::MENUBAR_HEIGHT`，别再写一个 34：菜单栏和真实窗口
/// 的坐标换算必须同高，否则 `MoveFloatingWindow` 每拖一次会偏一行。
pub const STRUT_TOP: f32 = aqua_theme::metrics::MENUBAR_HEIGHT;

/// 窗口在屏幕上的矩形（内容区，不含我们加的标题栏）。
///
/// 拿不到 `tile_pos`（窗口还没映射、或在平铺布局里）就返回 `None`——
/// 没有几何就别挂框，挂出来只会是一条乱飘的横条。
pub fn window_rect(window: &ForeignWindow) -> Option<Rect> {
    let (x, y) = window.layout.tile_pos?;
    let (width, height) = window.layout.size;
    if width == 0 || height == 0 {
        return None;
    }
    Some(Rect::new(
        x as f32 + window.layout.offset.0 as f32,
        y as f32 + window.layout.offset.1 as f32,
        width as f32,
        height as f32,
    ))
}

/// 标题栏那条矩形：贴在窗口上边缘**外侧**。
///
/// 顶到菜单栏时往下夹：标题栏宁可压住窗口最上面几像素，也不能钻到菜单栏
/// 底下去（那块在 Top 层，我们的 Overlay 也照样会被菜单栏自己的绘制的像素
/// 挡住——真机看起来就是「标题栏凭空少一截」）。
pub fn titlebar_rect(window: &ForeignWindow) -> Option<Rect> {
    let window = window_rect(window)?;
    let y = (window.y - TITLEBAR).max(STRUT_TOP);
    Some(Rect::new(window.x, y, window.width, TITLEBAR))
}

/// 这个窗口该不该挂框。
///
/// 只挂**浮动**窗口：平铺窗口的位置由 niri 的滚动布局算，拖动语义完全不同
/// （拖走会把它从列里摘出来），挂一条能拖的标题栏只会让人误操作。
pub fn frames(window: &ForeignWindow) -> bool {
    window.floating && window.layout.tile_pos.is_some() && window.layout.size.0 > 0
}

/// 屏幕坐标 → `MoveFloatingWindow` 的坐标。
pub fn niri_position(screen_x: f32, screen_y: f32) -> (f32, f32) {
    (screen_x, screen_y - STRUT_TOP)
}

/// 正在拖的真实窗口。
///
/// **坐标全是标题栏表面内的**（不是屏幕坐标）。原因：拖拽期间合成器抓着这块
/// 表面，我们改 margin 它也不会挪，它发回来的 motion 永远按旧原点算；再拿
/// 「表面原点」去加就是自激——构建机实测指针走 100px、窗口跑 410px。
/// 表面内坐标不受这个影响，增量就是指针真实增量。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drag {
    pub id: u64,
    /// 按下那一刻的指针（标题栏表面内坐标）
    pub grab: (f32, f32),
    /// 按下那一刻的窗口左上角（屏幕坐标）
    pub origin: (f32, f32),
    /// 窗口尺寸，拖动时用来夹在屏内
    pub size: (f32, f32),
}

impl Drag {
    /// 指针到标题栏内 `(x, y)` 时窗口该在哪（夹在屏幕内）。
    pub fn place(&self, x: f32, y: f32, view: (f32, f32)) -> (f32, f32) {
        let dx = x - self.grab.0;
        let dy = y - self.grab.1;
        let max_x = (view.0 - self.size.0).max(0.0);
        // 下边界留出标题栏，上边界留出菜单栏：标题栏不能被菜单栏吃掉
        let max_y = (view.1 - self.size.1).max(STRUT_TOP + TITLEBAR);
        (
            (self.origin.0 + dx).clamp(0.0, max_x),
            (self.origin.1 + dy).clamp(STRUT_TOP + TITLEBAR, max_y),
        )
    }
}

/// 外壳侧的「真实窗口」状态：只有拖拽这一份是可变的，窗口表本身在 `App::niri` 里。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct State {
    pub drag: Option<Drag>,
    /// 上一次真的发给 niri 的位置。拖动时 60Hz 的 motion 里有大量重复坐标，
    /// 不去重就是每秒 60 次 IPC 建连——niri 那边是同步处理，会拖慢整条事件流。
    pub sent: Option<(u64, i32, i32)>,
}

impl State {
    pub fn begin(&mut self, window: &ForeignWindow, grab: (f32, f32)) -> bool {
        let Some(rect) = window_rect(window) else {
            return false;
        };
        self.drag = Some(Drag {
            id: window.id,
            grab,
            origin: (rect.x, rect.y),
            size: (rect.width, rect.height),
        });
        self.sent = Some((window.id, rect.x as i32, rect.y as i32));
        true
    }

    pub fn end(&mut self) {
        self.drag = None;
        self.sent = None;
    }

    /// 拖动中：返回「这一帧要不要真的发命令」（位置没变就不发）。
    pub fn track(&mut self, id: u64, x: f32, y: f32, view: (f32, f32)) -> Option<(f32, f32)> {
        let drag = self.drag?;
        if drag.id != id {
            return None;
        }
        let (nx, ny) = drag.place(x, y, view);
        let key = (id, nx.round() as i32, ny.round() as i32);
        if self.sent == Some(key) {
            return None;
        }
        self.sent = Some(key);
        Some((nx, ny))
    }
}

/// 标题栏上「红黄绿」那一段的可点区宽度（`window` 模块的排版同一套常量）。
pub fn lights_width() -> f32 {
    use aqua_theme::metrics;
    metrics::TRAFFIC_LEFT + metrics::TRAFFIC_DOT * 3.0 + metrics::TRAFFIC_GAP * 2.0 + 4.0
}

/// 按在标题栏上是不是按到了红黄绿上（是的话交给 widget，不启动拖拽）。
pub fn on_lights(local_x: f32) -> bool {
    local_x < lights_width()
}

/// `layout` 的便捷构造（测试用）。
pub fn layout(tile_pos: (f64, f64), size: (u32, u32)) -> WindowLayout {
    WindowLayout {
        tile_pos: Some(tile_pos),
        offset: (0.0, 0.0),
        size,
        tile_size: (f64::from(size.0), f64::from(size.1)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: u64, tile: (f64, f64), size: (u32, u32), floating: bool) -> ForeignWindow {
        ForeignWindow {
            id,
            title: "hello".into(),
            app_id: "foot".into(),
            pid: Some(1),
            focused: true,
            workspace_id: None,
            minimized: false,
            urgent: false,
            floating,
            layout: layout(tile, size),
        }
    }

    #[test]
    fn window_rect_is_the_calibrated_screen_rect() {
        let rect = window_rect(&window(1, (300.0, 334.0), (696, 494), true)).unwrap();
        assert_eq!(rect, Rect::new(300.0, 334.0, 696.0, 494.0));
    }

    #[test]
    fn titlebar_sits_on_top_of_the_window() {
        let bar = titlebar_rect(&window(1, (300.0, 334.0), (696, 494), true)).unwrap();
        assert_eq!(bar, Rect::new(300.0, 334.0 - TITLEBAR, 696.0, TITLEBAR));
        // 贴到菜单栏时往下夹，不许钻到菜单栏底下
        let bar = titlebar_rect(&window(1, (0.0, 40.0), (400, 300), true)).unwrap();
        assert_eq!(bar.y, STRUT_TOP);
    }

    #[test]
    fn windows_without_geometry_are_not_framed() {
        let mut w = window(1, (10.0, 10.0), (400, 300), true);
        assert!(frames(&w));
        w.layout.tile_pos = None;
        assert!(!frames(&w) && window_rect(&w).is_none());
        w.layout.tile_pos = Some((10.0, 10.0));
        w.layout.size = (0, 0);
        assert!(!frames(&w));
        // 平铺窗口不挂框：拖动语义完全不同
        let tiled = window(2, (10.0, 10.0), (400, 300), false);
        assert!(!frames(&tiled));
    }

    #[test]
    fn dragging_is_one_to_one_and_clamped() {
        let w = window(1, (300.0, 100.0), (696, 494), true);
        let mut state = State::default();
        // 抓在标题栏内 (208, 50) 处
        assert!(state.begin(&w, (208.0, 50.0)));

        // 指针在标题栏内往右下 100/80px：窗口跟着走 100/80px
        assert_eq!(
            state.track(1, 308.0, 130.0, (1280.0, 800.0)),
            Some((400.0, 180.0))
        );
        // 同一个坐标再来一次：不发（去重）
        assert_eq!(state.track(1, 308.0, 130.0, (1280.0, 800.0)), None);
        // 别的窗口的 motion 不该动这扇窗
        assert_eq!(state.track(9, 0.0, 0.0, (1280.0, 800.0)), None);

        // 拖出屏幕：夹在屏内（右/下）与菜单栏下（上）
        assert_eq!(
            state.track(1, 5008.0, 5000.0, (1280.0, 800.0)),
            Some((584.0, 306.0))
        );
        assert_eq!(
            state.track(1, -5000.0, -5000.0, (1280.0, 800.0)),
            Some((0.0, 74.0))
        );

        state.end();
        assert_eq!(state.track(1, 100.0, 100.0, (1280.0, 800.0)), None);
    }

    #[test]
    fn niri_wants_working_area_coordinates() {
        // 屏幕 (300,334) 的窗口，回写给 niri 要减掉顶部 strut
        assert_eq!(niri_position(300.0, 334.0), (300.0, 300.0));
    }

    #[test]
    fn traffic_lights_are_carved_out_of_the_drag_area() {
        assert!(on_lights(10.0));
        assert!(!on_lights(lights_width() + 1.0));
        assert!(lights_width() > aqua_theme::metrics::TRAFFIC_LEFT);
    }
}
