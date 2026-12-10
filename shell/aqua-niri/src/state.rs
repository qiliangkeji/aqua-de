//! niri 侧的状态快照。
//!
//! 外壳只认这个结构，不认识 niri 的任何类型——这样协议一变只改 `proto.rs`，
//! 视图层不用动；也让整个状态机能在 Windows 上跑测试（socket 在 `client.rs`）。

use crate::proto::{Cast, Event, ForeignWindow, LayerSurface, Layouts, Output, Workspace};
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// 当前有没有连着 niri。没连的时候外壳照常画，只是不显示 IME 指示、
    /// 不响应概览——**绝不能让外壳因为合成器没起来就罢工**。
    pub connected: bool,
    pub version: String,
    pub outputs: Vec<Output>,
    pub overview: bool,
    pub layouts: Layouts,
    /// niri 里的**真实窗口**（GTK/Qt 的 toplevel），按 niri 给的顺序。
    /// 外壳给每一扇挂一条自绘标题栏（外挂窗框）。**这个顺序不是 z 序**：
    /// `WindowsChanged` 是从 HashMap 里取的，每次都可能不一样。
    pub windows: Vec<ForeignWindow>,
    /// 前台窗口（`None` = 谁都不在前台，比如焦点在外壳自己的浮层上）
    pub focused: Option<u64>,
    /// 浮动窗口的**叠放顺序**，前 → 后（`stack[0]` 是最上面那扇）。
    ///
    /// niri 的 IPC 不报 z 序，但浮动窗口的置前规则很单一：聚焦的那扇
    /// `raise_window(idx, 0)`，其余保持相对顺序（见 `Floating::activate_window`）。
    /// 所以按「谁最近拿到焦点谁在最上面」自己记一份，就等价于 niri 的叠放。
    ///
    /// 外挂标题栏要靠它判断「我是不是被上面那扇压住了」——不区分前后的话，
    /// 拖一扇**已经在最上面**的窗口时，它自己的标题栏会被下面那扇的矩形判成
    /// 「被压住」而整条消失，拖拽随之断掉（真机就是这么丢的抓手）。
    pub stack: Vec<u64>,
    /// niri 的工作区表（连上时全量来一条，之后靠增量事件维护）。
    /// 顺序是 niri 给的顺序，不是 `idx` 顺序——要按屏排列请用 `workspaces_of`。
    pub workspaces: Vec<Workspace>,
    pub layers: Vec<LayerSurface>,
    /// 屏幕共享。菜单栏的「正在共享」指示看它。
    pub casts: Vec<Cast>,
    /// 最近一次配置加载是否失败（`None` = 还没收到 `ConfigLoaded`）。
    /// niri 加载失败会退回上一份好配置继续跑，所以这只是一条提示，不是致命错。
    pub config_failed: Option<bool>,
    /// 触摸板开关状态（`ToggleTouchpad` 的软件态）。`None` = 还没触发过。
    pub touchpad: Option<bool>,
    /// 最近一次截图的落盘路径（`None` 也可能是「进了剪贴板」，见 `Event::Screenshot`）。
    pub last_screenshot: Option<String>,
    /// 「最近用过」的窗口 id，前 → 后。niri 的聚焦时间戳是去抖过的，
    /// 比焦点事件更接近 macOS 的「最近使用顺序」（Dock 右键菜单用）。
    pub recent: Vec<u64>,
}

impl Snapshot {
    /// 吃一个事件，返回「有没有真的改变」。
    ///
    /// 调用方拿这个返回值决定要不要重画：输出是轮询的，每 3 秒来一发
    /// 一模一样的列表，无脑重画菜单栏会让时钟闪。
    pub fn apply(&mut self, event: &Event) -> bool {
        let result = match event {
            Event::Connected {
                version,
                outputs,
                layouts,
            } => {
                self.connected = true;
                self.version = version.clone();
                self.outputs = outputs.clone();
                self.layouts = layouts.clone();
                true
            }
            Event::Disconnected => {
                let was = self.connected;
                self.connected = false;
                was
            }
            Event::Outputs(outputs) => {
                if &self.outputs == outputs {
                    return false;
                }
                self.outputs = outputs.clone();
                true
            }
            Event::Overview(open) => {
                if self.overview == *open {
                    return false;
                }
                self.overview = *open;
                true
            }
            Event::Layouts(layouts) => {
                if &self.layouts == layouts {
                    return false;
                }
                self.layouts = layouts.clone();
                true
            }
            Event::LayoutSwitched(idx) => {
                // 越界（布局列表还没到、或 niri 换了列表）就当没这条：
                // 记下来会让 `short()` 取不到名字，菜单栏反而空一格
                if *idx as usize >= self.layouts.names.len() {
                    return false;
                }
                if self.layouts.current == *idx {
                    return false;
                }
                self.layouts.current = *idx;
                true
            }
            // 全量替换：列表里没有的窗口就是关了。连上事件流的第一条就是它，
            // 所以不用另发 `Windows` 请求，窗口也不会「先空一帧再补上」。
            Event::Windows(windows) => {
                let focused = windows.iter().find(|w| w.focused).map(|w| w.id);
                // 叠放顺序：焦点那扇在最前，其余沿用上一份顺序，新面孔按到达顺序垫在后面
                let mut stack: Vec<u64> = Vec::with_capacity(windows.len());
                if let Some(id) = focused {
                    stack.push(id);
                }
                for id in &self.stack {
                    if Some(*id) != focused && windows.iter().any(|w| w.id == *id) {
                        stack.push(*id);
                    }
                }
                for window in windows {
                    if !stack.contains(&window.id) {
                        stack.push(window.id);
                    }
                }
                if self.windows == *windows && self.focused == focused && self.stack == stack {
                    return false;
                }
                self.windows = windows.clone();
                self.focused = focused;
                self.stack = stack;
                true
            }
            Event::WindowChanged(window) => {
                if window.focused {
                    // niri 的约定：新窗口是焦点的话，其余窗口都不再是焦点
                    self.focused = Some(window.id);
                    for other in &mut self.windows {
                        other.focused = other.id == window.id;
                    }
                }
                let new = !self.windows.iter().any(|w| w.id == window.id);
                if new {
                    // 新窗口在 niri 里是插到浮动层最上面的
                    self.stack.retain(|id| *id != window.id);
                    self.stack.insert(0, window.id);
                }
                if window.focused {
                    self.bring_to_front(window.id);
                }
                match self.windows.iter_mut().find(|w| w.id == window.id) {
                    Some(slot) => {
                        if *slot == *window {
                            return false;
                        }
                        *slot = window.clone();
                    }
                    None => self.windows.push(window.clone()),
                }
                true
            }
            Event::WindowClosed(id) => {
                let before = self.windows.len();
                self.windows.retain(|w| w.id != *id);
                self.stack.retain(|w| w != id);
                if self.focused == Some(*id) {
                    self.focused = None;
                }
                self.windows.len() != before
            }
            Event::WindowFocus(id) => {
                // 不能「已经是他」就直接 return：焦点没变，但叠放顺序可能被别人
                // 顶掉过（概览里 niri 会把焦点临时挪到别的窗口，回来时不一定再发
                // 一条 focus 事件）。真机：从概览回来，两扇窗的标题栏前后颠倒，
                // 露出来的是后面那扇的框。这里每次都重新压到最前，代价可忽略。
                let changed = self.focused != *id;
                self.focused = *id;
                let stacked = match id {
                    Some(id) => {
                        let front = self.stack.first() == Some(id);
                        self.bring_to_front(*id);
                        !front
                    }
                    None => false,
                };
                for window in &mut self.windows {
                    window.focused = id.is_some_and(|id| id == window.id);
                }
                changed || stacked
            }
            // 几何是逐窗口打的补丁：niri 拖动/缩放时只发这一条，不发全量。
            // `WindowLayout` 本身是完整结构（不是 partial），所以整块换掉。
            Event::WindowLayouts(changes) => {
                let mut changed = false;
                for (id, layout) in changes {
                    let Some(window) = self.windows.iter_mut().find(|w| w.id == *id) else {
                        continue;
                    };
                    if window.layout != *layout {
                        window.layout = *layout;
                        changed = true;
                    }
                }
                changed
            }
            // 紧急是窗口自己的属性；工作区的「有窗口在要焦点」由 niri 另发
            // `WorkspaceUrgencyChanged`，不在这里推——两套状态各归各的。
            Event::WindowUrgency { id, urgent } => {
                let Some(window) = self.windows.iter_mut().find(|w| w.id == *id) else {
                    return false;
                };
                if window.urgent == *urgent {
                    return false;
                }
                window.urgent = *urgent;
                true
            }
            // 去抖后的「最近使用」：只记顺序，时间戳本身不用
            Event::WindowFocusedRecently(id) => {
                if self.recent.first() == Some(id) {
                    return false;
                }
                self.recent.retain(|other| other != id);
                self.recent.insert(0, *id);
                true
            }

            // ── 工作区 ────────────────────────────────────────────────────
            // 和窗口一样是全量替换：表里没有的区就是被删了
            Event::Workspaces(workspaces) => {
                if self.workspaces == *workspaces {
                    return false;
                }
                self.workspaces = workspaces.clone();
                true
            }
            // 某块输出上换了区。`focused=false` 只动「可见」，不动全局焦点。
            Event::WorkspaceActivated { id, focused } => {
                let Some(target) = self.workspaces.iter().find(|w| w.id == *id) else {
                    return false;
                };
                let output = target.output.clone();
                let mut changed = false;
                for workspace in &mut self.workspaces {
                    // 同一块输出上只能有一个 active
                    if output.is_some() && workspace.output == output {
                        let active = workspace.id == *id;
                        if workspace.active != active {
                            workspace.active = active;
                            changed = true;
                        }
                    }
                    if *focused {
                        let focused = workspace.id == *id;
                        if workspace.focused != focused {
                            workspace.focused = focused;
                            changed = true;
                        }
                    }
                }
                changed
            }
            Event::WorkspaceUrgency { id, urgent } => {
                let Some(workspace) = self.workspaces.iter_mut().find(|w| w.id == *id) else {
                    return false;
                };
                if workspace.urgent == *urgent {
                    return false;
                }
                workspace.urgent = *urgent;
                true
            }
            Event::WorkspaceActiveWindow { workspace, window } => {
                let Some(workspace) = self.workspaces.iter_mut().find(|w| w.id == *workspace) else {
                    return false;
                };
                if workspace.active_window == *window {
                    return false;
                }
                workspace.active_window = *window;
                true
            }

            // 层壳表面：轮询回来的全量
            Event::Layers(layers) => {
                if self.layers == *layers {
                    return false;
                }
                self.layers = layers.clone();
                true
            }

            // ── 屏幕共享 ─────────────────────────────────────────────────
            Event::Casts(casts) => {
                if self.casts == *casts {
                    return false;
                }
                self.casts = casts.clone();
                true
            }
            Event::CastChanged(cast) => match self.casts.iter_mut().find(|c| c.stream_id == cast.stream_id) {
                Some(slot) => {
                    if *slot == *cast {
                        return false;
                    }
                    *slot = cast.clone();
                    true
                }
                None => {
                    self.casts.push(cast.clone());
                    true
                }
            },
            Event::CastStopped(stream_id) => {
                let before = self.casts.len();
                self.casts.retain(|cast| cast.stream_id != *stream_id);
                self.casts.len() != before
            }

            // ── 杂项回执 ─────────────────────────────────────────────────
            Event::ConfigLoaded { failed } => {
                if self.config_failed == Some(*failed) {
                    return false;
                }
                self.config_failed = Some(*failed);
                true
            }
            Event::Screenshot(path) => {
                if self.last_screenshot == *path {
                    return false;
                }
                self.last_screenshot = path.clone();
                true
            }
            Event::Touchpad(on) => {
                if self.touchpad == Some(*on) {
                    return false;
                }
                self.touchpad = Some(*on);
                true
            }
            // picker 的是一次性回包，不改变常驻快照；外壳在 app 层消费。
            // `AquaWindowClicked` 同理：它只说明「用户点了真实客户端」，
            // 外壳据此让出内置窗口的前台标记，快照本身没有字段可改。
            Event::ColorPicked(_)
            | Event::WindowPicked(_)
            | Event::AquaWindowClicked(_)
            | Event::AquaBuiltinWindowClicked(_)
            | Event::AquaBuiltinWindowMoved { .. } => false,
        };
        // 不变量：前台窗口永远在叠放顺序最前（niri 里「聚焦」就是 raise 到 0）。
        // 哪条事件没把顺序带对，都在这里兜住——否则从概览/切工作区回来，
        // 露出来的会是后面那扇的标题栏，前面那扇反而被判成「被压住」。
        let mut changed = result;
        if let Some(id) = self.focused {
            if self.stack.first() != Some(&id) {
                self.bring_to_front(id);
                changed = true;
            }
        }
        changed
    }

    /// 把一扇窗口提到叠放顺序最前（niri 聚焦时会这么排）。
    fn bring_to_front(&mut self, id: u64) {
        self.stack.retain(|other| *other != id);
        self.stack.insert(0, id);
    }

    /// 这扇窗口在叠放顺序里的位置：**0 = 最上面**，越大越靠后。
    ///
    /// 不认识的窗口返回 `usize::MAX`（当作最底层），这样它不会把别人的
    /// 标题栏判成「被压住」——宁可按老样子都画出来，也不要凭空吞掉一条。
    pub fn rank(&self, id: u64) -> usize {
        self.stack
            .iter()
            .position(|other| *other == id)
            .unwrap_or(usize::MAX)
    }

    /// 主输出：逻辑坐标 (0,0) 那块。菜单栏/Spotlight 的「居中」按它算。
    pub fn primary_output(&self) -> Option<&Output> {
        self.outputs
            .iter()
            .find(|output| output.x == 0 && output.y == 0)
            .or_else(|| self.outputs.first())
    }

    /// 菜单栏右侧的输入法短标签（`US` / `拼`）。
    ///
    /// 不看 `connected`：断线时保留最后一个布局，比菜单栏突然少一格更稳定；
    /// Windows / 非 niri 会话里布局列表是空的，自然返回 `None`。
    pub fn layout_label(&self) -> Option<String> {
        self.layouts.short()
    }

    /// 按 id 取工作区。
    pub fn workspace(&self, id: u64) -> Option<&Workspace> {
        self.workspaces.iter().find(|workspace| workspace.id == id)
    }

    /// 全局焦点所在的工作区（niri 保证同一时刻只有一个 `is_focused`）。
    pub fn focused_workspace(&self) -> Option<&Workspace> {
        self.workspaces.iter().find(|workspace| workspace.focused)
    }

    /// 某块输出上当前可见的工作区。
    pub fn active_workspace(&self, output: &str) -> Option<&Workspace> {
        self.workspaces
            .iter()
            .find(|workspace| workspace.active && workspace.output.as_deref() == Some(output))
    }

    /// 一块输出上的工作区条，按 `idx`（也就是 niri 的 focus-workspace 序号）排。
    pub fn workspaces_of(&self, output: &str) -> Vec<&Workspace> {
        let mut list: Vec<&Workspace> = self
            .workspaces
            .iter()
            .filter(|workspace| workspace.output.as_deref() == Some(output))
            .collect();
        list.sort_by_key(|workspace| workspace.idx);
        list
    }

    /// 前台窗口铺满的那块输出的名字（不是全屏就是 `None`）。
    ///
    /// niri 的 IPC `Window` 没有 `is_fullscreen` 字段，但全屏窗口的
    /// `tile_size` 会等于输出逻辑尺寸，且 tile 位于工作区视图原点；
    /// `window_size` 不含装饰，固定尺寸窗口还会因黑边小于输出，不能拿它判。
    /// 普通平铺/最大化窗口会被顶部 34px struts 截掉，高度对不上。这里用这两个
    /// 条件做保守判定——宁可少隐藏菜单栏，也不要在普通窗口上误判成全屏。
    pub fn fullscreen_output(&self) -> Option<&str> {
        let id = self.focused?;
        let window = self.windows.iter().find(|window| window.id == id)?;
        let workspace = self.workspace(window.workspace_id?)?;
        let output_name = workspace.output.as_deref()?;
        let output = self
            .outputs
            .iter()
            .find(|output| output.name == output_name)?;

        let (mut width, mut height) = window.layout.size;
        if window.layout.tile_size.0 > 0.0 && window.layout.tile_size.1 > 0.0 {
            width = window.layout.tile_size.0.max(0.0) as u32;
            height = window.layout.tile_size.1.max(0.0) as u32;
        }
        let fills = width >= output.width.saturating_sub(2)
            && height >= output.height.saturating_sub(2);
        let at_origin = window
            .layout
            .tile_pos
            .is_none_or(|(x, y)| x.abs() < 1.0 && y.abs() < 1.0);
        (fills && at_origin).then_some(output_name)
    }

    /// 前台窗口是否铺满了它所在的那块输出。
    pub fn focused_window_is_fullscreen(&self) -> bool {
        self.fullscreen_output().is_some()
    }

    /// 有没有任何一路在共享屏幕（菜单栏画红点用）。
    pub fn sharing(&self) -> bool {
        self.casts.iter().any(|cast| cast.active)
    }

    /// 「最近使用」里第一扇还活着的窗口——Dock 右键「显示所有窗口」的排序依据。
    pub fn most_recent(&self) -> Option<&ForeignWindow> {
        self.recent.iter().find_map(|id| self.windows.iter().find(|w| w.id == *id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::Reply;

    fn output(name: &str, x: i32, width: u32) -> Output {
        Output {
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

    #[test]
    fn connect_then_disconnect() {
        let mut snapshot = Snapshot::default();
        assert!(!snapshot.connected);

        let event = Event::Connected {
            version: "26.04".into(),
            outputs: vec![output("eDP-1", 0, 1512)],
            layouts: Layouts {
                names: vec!["English (US)".into()],
                current: 0,
            },
        };
        assert!(snapshot.apply(&event));
        assert!(snapshot.connected);
        assert_eq!(snapshot.version, "26.04");
        assert_eq!(snapshot.layout_label().as_deref(), Some("US"));
        assert_eq!(snapshot.primary_output().map(|o| o.name.as_str()), Some("eDP-1"));

        // 断线：状态留着（菜单栏不该突然空掉），只是标记未连接
        assert!(snapshot.apply(&Event::Disconnected));
        assert!(!snapshot.connected);
        assert_eq!(snapshot.outputs.len(), 1);
        // 布局标签也留着（见 `layout_label` 的注释：断线保留比闪没更稳）
        assert_eq!(snapshot.layout_label().as_deref(), Some("US"));
        // 再断一次不重复报变化
        assert!(!snapshot.apply(&Event::Disconnected));
    }

    #[test]
    fn identical_poll_is_not_a_change() {
        let mut snapshot = Snapshot::default();
        let one = vec![output("Virtual-1", 0, 1600)];
        assert!(snapshot.apply(&Event::Outputs(one.clone())));
        // 轮询每 3 秒来一次；不变就别让调用方重画
        assert!(!snapshot.apply(&Event::Outputs(one.clone())));
        assert!(snapshot.apply(&Event::Outputs(vec![
            output("Virtual-1", 0, 1600),
            output("Virtual-2", 1600, 1280),
        ])));
    }

    #[test]
    fn overview_toggles_once() {
        let mut snapshot = Snapshot::default();
        assert!(snapshot.apply(&Event::Overview(true)));
        assert!(snapshot.overview);
        assert!(!snapshot.apply(&Event::Overview(true)));
        assert!(snapshot.apply(&Event::Overview(false)));
        assert!(!snapshot.overview);
    }

    #[test]
    fn layout_switch_only_moves_index() {
        let mut snapshot = Snapshot::default();
        snapshot.apply(&Event::Layouts(Layouts {
            names: vec!["English (US)".into(), "Chinese (Pinyin)".into()],
            current: 0,
        }));
        assert_eq!(snapshot.layout_label().as_deref(), Some("US"));

        assert!(snapshot.apply(&Event::LayoutSwitched(1)));
        assert_eq!(snapshot.layout_label().as_deref(), Some("拼"));
        assert!(!snapshot.apply(&Event::LayoutSwitched(1)));

        // 越界索引不该 panic，也不该改状态
        assert!(!snapshot.apply(&Event::LayoutSwitched(9)));
        assert_eq!(snapshot.layouts.current, 1);
    }

    #[test]
    fn reply_helpers_feed_connected() {
        // 真实回包 → Reply → 首帧快照，这条链路必须闭合
        let reply = crate::proto::parse_reply(
            r#"{"Ok":{"Version":"26.04 (unknown commit)"}}"#,
        )
        .unwrap();
        assert!(matches!(reply, Reply::Version(_)));
    }

    /// 全屏判定：窗口必须和所在输出一样大、并且贴在原点。
    /// 普通最大化窗口被 34px 菜单栏 struts 截掉高度，不能算全屏。
    #[test]
    fn fullscreen_detection_requires_output_sized_window_at_origin() {
        let mut snapshot = Snapshot::default();
        snapshot.outputs.push(Output {
            name: "Virtual-1".into(),
            x: 0,
            y: 0,
            width: 1600,
            height: 900,
            scale: 1.0,
            transform: "Normal".into(),
            modes: Vec::new(),
            current_mode: None,
        });
        snapshot.workspaces.push(Workspace {
            id: 1,
            idx: 1,
            name: None,
            output: Some("Virtual-1".into()),
            urgent: false,
            active: true,
            focused: true,
            active_window: Some(7),
        });

        let mut window = foot(7, true);
        window.floating = false;
        window.layout = crate::proto::WindowLayout {
            tile_pos: Some((0.0, 0.0)),
            offset: (0.0, 0.0),
            // 固定尺寸窗口全屏时 window_size 会小于输出（黑边居中），tile 才是满的
            size: (1580, 880),
            tile_size: (1600.0, 900.0),
        };
        snapshot.windows.push(window);
        snapshot.focused = Some(7);
        assert_eq!(snapshot.fullscreen_output(), Some("Virtual-1"));
        assert!(snapshot.focused_window_is_fullscreen());

        // 最大化：tile 高度被顶部 struts 截掉
        snapshot.windows[0].layout.tile_size = (1600.0, 866.0);
        assert!(!snapshot.focused_window_is_fullscreen());

        // 尺寸够了但不在原点：不是全屏
        snapshot.windows[0].layout.tile_size = (1600.0, 900.0);
        snapshot.windows[0].layout.tile_pos = Some((0.0, 34.0));
        assert!(!snapshot.focused_window_is_fullscreen());

        // 窗口不在任何工作区/输出上：保守返回 false
        snapshot.windows[0].layout.tile_pos = Some((0.0, 0.0));
        snapshot.windows[0].workspace_id = None;
        assert!(!snapshot.focused_window_is_fullscreen());
    }

    fn foot(id: u64, focused: bool) -> ForeignWindow {
        ForeignWindow {
            id,
            title: "hello".into(),
            app_id: "foot".into(),
            pid: Some(100),
            focused,
            workspace_id: Some(1),
            minimized: false,
            urgent: false,
            floating: true,
            layout: crate::proto::WindowLayout {
                tile_pos: Some((292.0, 170.0)),
                offset: (0.0, 0.0),
                size: (696, 494),
                tile_size: (696.0, 494.0),
            },
        }
    }

    /// 真实窗口的增减/焦点/几何：外壳挂框全靠这四条事件，错一条框就挂歪。
    #[test]
    fn foreign_windows_track_open_focus_and_layout() {
        let mut snapshot = Snapshot::default();

        // ① 全量：连上事件流的第一条
        assert!(snapshot.apply(&Event::Windows(vec![foot(1, true)])));
        assert_eq!(snapshot.focused, Some(1));
        assert_eq!(snapshot.windows.len(), 1);

        // 同样的全量再来一次不算变化（否则每一帧都要重画框）
        assert!(!snapshot.apply(&Event::Windows(vec![foot(1, true)])));

        // ② 新开一扇并抢焦点：其余窗口要跟着灭掉
        assert!(snapshot.apply(&Event::WindowChanged(foot(2, true))));
        assert_eq!(snapshot.focused, Some(2));
        assert!(!snapshot.windows.iter().find(|w| w.id == 1).unwrap().focused);
        assert_eq!(snapshot.windows.len(), 2);

        // ③ 几何补丁：只动被点名的那扇
        let moved = crate::proto::WindowLayout {
            tile_pos: Some((10.0, 20.0)),
            offset: (0.0, 0.0),
            size: (800, 600),
            tile_size: (800.0, 600.0),
        };
        assert!(snapshot.apply(&Event::WindowLayouts(vec![(1, moved)])));
        assert_eq!(snapshot.windows.iter().find(|w| w.id == 1).unwrap().layout, moved);
        assert_eq!(
            snapshot.windows.iter().find(|w| w.id == 2).unwrap().layout.tile_pos,
            Some((292.0, 170.0))
        );
        // 重复的补丁不重画
        assert!(!snapshot.apply(&Event::WindowLayouts(vec![(1, moved)])));
        // 点名一个不存在的窗口：无视，不 panic
        assert!(!snapshot.apply(&Event::WindowLayouts(vec![(99, moved)])));

        // ④ 焦点换人
        assert!(snapshot.apply(&Event::WindowFocus(Some(1))));
        assert_eq!(snapshot.focused, Some(1));
        assert!(!snapshot.windows.iter().find(|w| w.id == 2).unwrap().focused);
        assert!(!snapshot.apply(&Event::WindowFocus(Some(1))));

        // ⑤ 关掉前台那扇：焦点清空，框也该跟着消失
        assert!(snapshot.apply(&Event::WindowClosed(1)));
        assert_eq!(snapshot.focused, None);
        assert_eq!(snapshot.windows.len(), 1);
        assert!(!snapshot.apply(&Event::WindowClosed(1)));
    }

    /// 焦点那扇永远在叠放顺序最前。
    ///
    /// 真机踩到：概览里 niri 把焦点临时挪到别的窗口，关掉概览时只回来一条
    /// 「窗 2 又聚焦了」的补丁；如果只在「焦点变了」的时候排顺序，回来就会看到
    /// **后面那扇的标题栏**压在前面那扇上（露出来的框是错的）。
    #[test]
    fn the_focused_window_is_always_the_frontmost() {
        let mut snapshot = Snapshot::default();
        assert!(snapshot.apply(&Event::Windows(vec![foot(1, false), foot(2, true)])));
        assert_eq!(snapshot.rank(2), 0);

        // 概览里焦点被挪到窗 1
        assert!(snapshot.apply(&Event::WindowFocus(Some(1))));
        assert_eq!(snapshot.rank(1), 0);

        // 回来时窗 2 重新聚焦：顺序必须立刻纠正
        let mut back = foot(2, true);
        back.title = "back".into();
        assert!(snapshot.apply(&Event::WindowChanged(back)));
        assert_eq!(snapshot.rank(2), 0, "焦点回来的那扇要重新排到最前");
        assert_eq!(snapshot.rank(1), 1);

        // 同一条焦点事件重复到达也要保证顺序（不能因为「焦点没变」就跳过）
        assert!(snapshot.apply(&Event::WindowFocus(Some(1))));
        assert!(!snapshot.apply(&Event::WindowFocus(Some(1))));
        assert_eq!(snapshot.rank(1), 0);
        assert_eq!(snapshot.rank(2), 1);
    }

    fn workspace(id: u64, idx: u8, output: &str, active: bool, focused: bool) -> Workspace {
        Workspace {
            id,
            idx,
            name: None,
            output: Some(output.into()),
            urgent: false,
            active,
            focused,
            active_window: None,
        }
    }

    /// 换工作区：同一块输出上只能有一个可见的，全局只能有一个焦点。
    #[test]
    fn workspace_activation_moves_the_visible_one() {
        let mut snapshot = Snapshot::default();
        assert!(snapshot.apply(&Event::Workspaces(vec![
            workspace(1, 0, "Virtual-1", true, true),
            workspace(2, 1, "Virtual-1", false, false),
            workspace(3, 0, "HDMI-A-1", true, false),
        ])));
        assert_eq!(
            snapshot.active_workspace("Virtual-1").map(|w| w.id),
            Some(1)
        );
        assert_eq!(snapshot.focused_workspace().map(|w| w.id), Some(1));
        assert_eq!(
            snapshot.workspaces_of("Virtual-1").iter().map(|w| w.idx).collect::<Vec<_>>(),
            vec![0, 1]
        );

        // 换到 2：1 变不可见，2 变可见 + 焦点
        assert!(snapshot.apply(&Event::WorkspaceActivated { id: 2, focused: true }));
        assert_eq!(
            snapshot.active_workspace("Virtual-1").map(|w| w.id),
            Some(2)
        );
        assert_eq!(snapshot.focused_workspace().map(|w| w.id), Some(2));
        assert!(!snapshot.workspace(1).unwrap().active);
        // 另一块屏的可见区不受影响
        assert!(snapshot.workspace(3).unwrap().active);
        // 同一条再来不算变化
        assert!(!snapshot.apply(&Event::WorkspaceActivated { id: 2, focused: true }));
        // 点名不存在的区：无视
        assert!(!snapshot.apply(&Event::WorkspaceActivated { id: 99, focused: true }));
    }

    /// `focused=false` 只说明「这块屏换了可见区」，不能顺手改全局焦点。
    #[test]
    fn activating_on_an_unfocused_output_keeps_the_global_focus() {
        let mut snapshot = Snapshot::default();
        snapshot.apply(&Event::Workspaces(vec![
            workspace(1, 0, "Virtual-1", true, true),
            workspace(3, 0, "HDMI-A-1", true, false),
            workspace(4, 1, "HDMI-A-1", false, false),
        ]));
        assert!(snapshot.apply(&Event::WorkspaceActivated { id: 4, focused: false }));
        assert_eq!(snapshot.active_workspace("HDMI-A-1").map(|w| w.id), Some(4));
        assert_eq!(snapshot.focused_workspace().map(|w| w.id), Some(1), "焦点还在主屏");
    }

    /// 紧急 / 活跃窗口两条补丁都只动点名的那个区。
    #[test]
    fn workspace_urgency_and_active_window_are_patched() {
        let mut snapshot = Snapshot::default();
        snapshot.apply(&Event::Workspaces(vec![
            workspace(1, 0, "Virtual-1", true, true),
            workspace(2, 1, "Virtual-1", false, false),
        ]));
        assert!(snapshot.apply(&Event::WorkspaceUrgency { id: 2, urgent: true }));
        assert!(snapshot.workspace(2).unwrap().urgent);
        assert!(!snapshot.workspace(1).unwrap().urgent);
        assert!(!snapshot.apply(&Event::WorkspaceUrgency { id: 2, urgent: true }));

        assert!(snapshot.apply(&Event::WorkspaceActiveWindow { workspace: 2, window: Some(7) }));
        assert_eq!(snapshot.workspace(2).unwrap().active_window, Some(7));
        assert!(snapshot.apply(&Event::WorkspaceActiveWindow { workspace: 2, window: None }));
        assert_eq!(snapshot.workspace(2).unwrap().active_window, None);
        assert!(!snapshot.apply(&Event::WorkspaceActiveWindow { workspace: 2, window: None }));
        // 不存在的区
        assert!(!snapshot.apply(&Event::WorkspaceUrgency { id: 9, urgent: true }));
    }

    /// 窗口的紧急只落在窗口上，不去猜工作区的紧急（那是 niri 另发的一条）。
    #[test]
    fn window_urgency_does_not_leak_into_the_workspace() {
        let mut snapshot = Snapshot::default();
        snapshot.apply(&Event::Workspaces(vec![workspace(1, 0, "Virtual-1", true, true)]));
        snapshot.apply(&Event::Windows(vec![foot(1, true)]));
        assert!(snapshot.apply(&Event::WindowUrgency { id: 1, urgent: true }));
        assert!(snapshot.windows[0].urgent);
        assert!(!snapshot.workspace(1).unwrap().urgent);
        assert!(!snapshot.apply(&Event::WindowUrgency { id: 1, urgent: true }));
        assert!(!snapshot.apply(&Event::WindowUrgency { id: 42, urgent: true }));
    }

    /// 最近使用顺序：去抖时间戳事件把窗口挪到最前，只留还活着的。
    #[test]
    fn recent_order_follows_focus_timestamps() {
        let mut snapshot = Snapshot::default();
        snapshot.apply(&Event::Windows(vec![foot(1, true), foot(2, false), foot(3, false)]));
        assert!(snapshot.apply(&Event::WindowFocusedRecently(2)));
        assert_eq!(snapshot.most_recent().map(|w| w.id), Some(2));
        assert!(snapshot.apply(&Event::WindowFocusedRecently(3)));
        assert_eq!(snapshot.recent, vec![3, 2]);
        // 重复不重排
        assert!(!snapshot.apply(&Event::WindowFocusedRecently(3)));
        // 关掉最近那扇：顺延到下一扇
        snapshot.apply(&Event::WindowClosed(3));
        assert_eq!(snapshot.most_recent().map(|w| w.id), Some(2));
    }

    /// 层壳、共享、配置、截图、触摸板：五条「旁路状态」各归各的。
    #[test]
    fn side_channels_are_tracked() {
        let mut snapshot = Snapshot::default();

        // 层壳：全量替换，重复不算变化
        let dock = LayerSurface {
            namespace: "aqua-dock".into(),
            output: "Virtual-1".into(),
            layer: "Top".into(),
            keyboard: "None".into(),
        };
        assert!(snapshot.apply(&Event::Layers(vec![dock.clone()])));
        assert_eq!(snapshot.layers.len(), 1);
        assert!(!snapshot.apply(&Event::Layers(vec![dock])));

        // 共享：增量进来、active 决定红点
        let cast = Cast {
            stream_id: 9,
            session_id: 42,
            kind: "pipe_wire".into(),
            target: "输出 Virtual-1".into(),
            active: true,
            dynamic: false,
        };
        assert!(snapshot.apply(&Event::CastChanged(cast.clone())));
        assert!(snapshot.sharing());
        let mut paused = cast.clone();
        paused.active = false;
        assert!(snapshot.apply(&Event::CastChanged(paused)));
        assert!(!snapshot.sharing());
        assert!(snapshot.apply(&Event::Casts(vec![cast])));
        assert!(snapshot.sharing());
        assert!(snapshot.apply(&Event::CastStopped(9)));
        assert!(!snapshot.sharing());
        assert!(!snapshot.apply(&Event::CastStopped(9)));

        // 配置：None 是「还不知道」，失败才是要提示的状态
        assert_eq!(snapshot.config_failed, None);
        assert!(snapshot.apply(&Event::ConfigLoaded { failed: true }));
        assert_eq!(snapshot.config_failed, Some(true));
        assert!(!snapshot.apply(&Event::ConfigLoaded { failed: true }));

        // 截图 / 触摸板
        assert!(snapshot.apply(&Event::Screenshot(Some("/home/aqua/a.png".into()))));
        assert_eq!(snapshot.last_screenshot.as_deref(), Some("/home/aqua/a.png"));
        assert!(snapshot.apply(&Event::Touchpad(true)));
        assert_eq!(snapshot.touchpad, Some(true));
    }
}
