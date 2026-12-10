pub mod actions;
pub mod proto;
pub mod state;

#[cfg(unix)]
mod client;

pub use proto::{Event, ForeignWindow, Layouts, Output, ShareTarget, WindowLayout, Workspace};
pub use state::Snapshot;

/// 外壳能发给 niri 的命令。
///
/// 只放「给真窗口挂框」真正需要的那几条：窗口本身仍归 niri 管，外壳只是
/// 替它画框、替用户转发意图。**无参动作统一走 [`Command::Action`]**——它查
/// `actions` 表，表里不支持的会被拒，所以这不是「执行任意 Action」的后门。
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// ⌘⇧4：打开 niri 的截图 UI（框选/窗口，遮罩由 niri 画）
    Screenshot,
    /// ⌘⇧3：整屏截图
    ScreenshotScreen,
    /// 电源菜单「关闭显示器」
    PowerOffMonitors,
    /// 睡眠失败时把显示器重新点亮（DPMS on）
    PowerOnMonitors,
    /// 锁屏前先冻一帧，避免过渡时露出旧画面
    DoScreenTransition,
    /// 点真实窗口的标题栏 / 内容：把它提到前台
    FocusWindow(u64),
    /// 切到第 N 个工作区（`FocusWorkspace` 按索引）
    FocusWorkspace(u8),
    /// 切到第 N 个键盘布局（输入源菜单；niri `SwitchLayout` 按索引）。
    ///
    /// 索引和 `Snapshot::layouts.names` 一一对应；niri 自己会回一份新的
    /// `KeyboardLayoutsChanged`，菜单里的勾选不用外壳猜。
    SwitchLayout(u8),
    /// 改某块输出的缩放（niri `Request::Output` + `OutputAction::Scale`）
    SetOutputScale { output: String, scale: f64 },
    /// 改某块输出的真实模式（分辨率 + 刷新率，毫赫兹）
    SetOutputMode {
        output: String,
        width: u32,
        height: u32,
        refresh_mhz: u32,
    },
    /// 改某块输出在逻辑坐标里的位置（`OutputAction::Position`）
    SetOutputPosition { output: String, x: i32, y: i32 },
    /// 旋转某块输出：`Normal` / `90` / `180` / `270`
    SetOutputTransform { output: String, transform: String },
    /// 停掉一路 niri Cast（屏幕共享）。
    StopCast(u64),
    /// 把动态 Cast 目标设成某扇真实窗口（niri `SetDynamicCastWindow`）。
    ///
    /// niri 的 PipeWire 共享一般带一个「动态目标」：设置之后，这一路共享
    /// 采集的是这扇窗口，窗口关掉就自然空掉。外挂标题栏只给真实窗口挂，
    /// 所以这里收的是 niri 的窗口 id。
    SetDynamicCastWindow(u64),
    /// 把动态 Cast 目标设成某扇内置窗口（合成器按 layer namespace 采集）。
    ///
    /// 内置窗口不是 xdg-toplevel，没有 niri 窗口 id；但它的 layer 表面有
    /// 唯一 namespace（`aqua-window:<id>`），合成器只采这一块内容。
    SetDynamicCastLayer(String),
    /// 把动态 Cast 目标设成某块输出（niri `SetDynamicCastMonitor`）。
    SetDynamicCastMonitor(String),
    /// 清掉动态 Cast 目标（画面变空，但共享会话还在）。
    ClearDynamicCastTarget,
    /// 让 niri 进入取色抓取；结果走 `Event::ColorPicked`
    PickColor,
    /// 让 niri 进入窗口拾取；结果走 `Event::WindowPicked`
    PickWindow,
    /// 红灯
    CloseWindow(u64),
    /// 拖标题栏：把浮动窗口挪到工作区视图里的 `(x, y)`
    MoveWindow { id: u64, x: f32, y: f32 },
    /// 按「窗口摆放」设置把一扇真实窗口放进浮动 / 平铺层。
    ///
    /// niri 的 `MoveWindowToFloating` / `MoveWindowToTiling` 都带 `id`，
    /// 无参的 [`Command::Action`] 走不了，所以单列一条。
    SetWindowFloating { id: u64, floating: bool },
    /// 绿灯：最大化到边缘（`maximize` = false 就是收回）
    ZoomWindow { id: u64, maximize: bool },
    /// 还原被黄灯收进 `aqua-minimized` 的真实窗口。
    ///
    /// `workspace` 是**可见工作区**的 1 基序号（和 `FocusWorkspace` 同一套编号，
    /// niri 侧会把最小化区跳过去）。把窗口移回当前工作区之后外壳再补一条
    /// `FocusWindow`，因为 niri 的 `Smart` 焦点不会跟随一扇没聚焦的窗口。
    RestoreWindow { id: u64, workspace: u8 },
    /// 再点 Dock：把前台真实窗口收进 `aqua-minimized`（黄灯同一条路径）。
    ///
    /// niri 侧会把目标工作区名 `aqua-minimized` 特判成 `Layout::aqua_minimize_window`，
    /// 这样最小化区不存在时会按需创建，不会因为按名字找不到工作区而静默失败。
    MinimizeWindow(u64),
    /// Dock 启动应用：argv 直传，不经过 shell
    Spawn { command: Vec<String> },
    /// Dock 启动自定义命令：`sh -c` 一行
    SpawnSh(String),
    /// 表里任意一条**无参** Supported 动作（关浏览器、切工作区、开概览……）
    Action(&'static str),
    /// 会话菜单「退出登录」：让整个 niri 退出，由 `/init` 重新拉起一个干净会话。
    ///
    /// `actions` 表把 `Quit` 标成 Unsupported，是为了防止普通动作路径把桌面
    /// 带走；这里是唯一的显式出口，只在用户点「退出登录」时发。
    QuitSession,
}

#[cfg(unix)]
pub use client::{socket_path, Handle};

/// 起后台线程连 niri。不在 niri 会话里（Windows、或 X11 下调试）返回 `None`。
#[cfg(unix)]
pub fn spawn() -> Option<Handle> {
    client::spawn()
}

#[cfg(not(unix))]
pub fn spawn() -> Option<Handle> {
    None
}

/// 非 unix 的空句柄：让上层代码不用满屏 `#[cfg]`。
#[cfg(not(unix))]
pub struct Handle;

#[cfg(not(unix))]
impl Handle {
    pub fn try_recv(&self) -> Option<Event> {
        None
    }
    pub fn command(&self, _command: Command) {}
}
