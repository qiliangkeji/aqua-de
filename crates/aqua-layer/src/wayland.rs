//! Linux 侧的胶水：真正去建 `zwlr_layer_surface_v1`。
//!
//! 这里**只做协议动作**，所有「什么时候能画 / 什么时候要 remap」的判断都交给
//! [`crate::lifecycle`]，所以本文件在 Windows 上不参与编译（`cfg(target_os)`），
//! 逻辑也不会因为平台被切成两套。
//!
//! 结构上刻意拆成两层：`LayerHost` 持有 `EventQueue`，`HostState` 持有所有
//! wayland 对象。因为 `blocking_dispatch(&mut state)` 需要「队列可变 + 状态可变」，
//! 合在一个结构体里会和借用检查打架。
//!
//! 能画的路径已经打通：[`LayerHost::paint`] 把 [`Canvas`] 的内容写进 shm 缓冲，
//! `attach` + `damage` + `commit` 上屏；上屏前会按 [`InputRegion`] 重设
//! `wl_surface.set_input_region`，并顺手注册一次
//! `wl_surface.frame` 给 [`crate::frame_clock`] 记节流。
//!
//! 分工：本文件负责 Wayland 协议接线；渲染、事件映射、运行时分别落在
//! `renderer.rs`、`event.rs`、`runtime.rs`。

use std::collections::HashMap;
use std::fmt;

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Surface as OwnedSurface},
    data_device_manager::{
        DataDeviceManagerState,
        data_device::{DataDevice, DataDeviceData, DataDeviceHandler},
        data_offer::{DataOfferHandler, DragOffer},
        data_source::{DataSourceHandler, DragSource},
        WritePipe,
    },
    delegate_compositor, delegate_data_device, delegate_keyboard, delegate_layer, delegate_output,
    delegate_pointer, delegate_registry, delegate_seat, delegate_session_lock, delegate_shm,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers as SctkModifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
    },
    session_lock::{
        SessionLock, SessionLockHandler, SessionLockState, SessionLockSurface,
        SessionLockSurfaceConfigure,
    },
    shell::{
        WaylandSurface,
        wlr_layer::{
            KeyboardInteractivity as SctkKeyboard, Layer as SctkLayer, LayerShell,
            LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
        },
    },
    shm::{Shm, ShmHandler},
};
use wayland_client::{
    ConnectError, Connection, DispatchError, EventQueue as WlEventQueue, Proxy,
    QueueHandle,
    globals::{BindError, GlobalError, GlobalList, registry_queue_init},
    protocol::{
        wl_buffer, wl_data_device, wl_data_device_manager::DndAction, wl_data_source, wl_keyboard,
        wl_output, wl_pointer, wl_seat, wl_surface,
    },
};
// 拖窗口要的是「原始位移」而不是「绝对坐标」：绝对坐标带表面原点，而表面
// 正在被我们拖动 → 正反馈。见 [`InputEvent::PointerMotionRelative`]。
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
    zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1,
    zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1,
};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use wayland_protocols::wp::relative_pointer::zv1::client::{
    zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
    zwp_relative_pointer_v1::{self, ZwpRelativePointerV1},
};
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3::ZwpTextInputManagerV3,
    zwp_text_input_v3::{self, ZwpTextInputV3},
};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};

use smithay_client_toolkit::compositor::Region;

use crate::{
    cursor::{self, CursorImage, CursorShape},
    event::{ButtonState, EventQueue, InputEvent, Modifiers, MouseButton, ScrollDelta},
    frame_clock::{FrameClock, FrameTicket},
    input_region::{InputRegion, Rect},
    lifecycle::{Reaction, SurfaceEvent, SurfaceLifecycle},
    renderer::{
        Canvas, PaintError, PaintOutcome, PixelFormat,
        shm::{ShmPool, SurfaceBuffers, upload},
    },
    spec::{Anchor, KeyboardInteractivity, Layer, SurfaceSpec},
};

/// 连接 / 绑定 / 派发失败
#[derive(Debug)]
pub enum HostError {
    /// 连不上合成器（没有 WAYLAND_DISPLAY，或者不是 wayland 会话）
    Connect(ConnectError),
    /// 列 globals 失败
    Globals(GlobalError),
    /// 关键 global 缺失（没有 layer-shell 的合成器很常见）
    Bind {
        what: &'static str,
        source: BindError,
    },
    /// 事件派发失败
    Dispatch(DispatchError),
    /// 往 socket 刷请求失败
    Flush(wayland_client::backend::WaylandError),
    /// poll(2) 失败（`LayerHost::wait`）
    Poll(std::io::Error),
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HostError::Connect(e) => write!(f, "连接 wayland 失败: {e}"),
            HostError::Globals(e) => write!(f, "枚举 globals 失败: {e}"),
            HostError::Bind { what, source } => write!(f, "绑定 {what} 失败: {source}"),
            HostError::Dispatch(e) => write!(f, "事件派发失败: {e}"),
            HostError::Flush(e) => write!(f, "刷新请求失败: {e}"),
            HostError::Poll(e) => write!(f, "等待事件失败: {e}"),
        }
    }
}

impl std::error::Error for HostError {}

impl From<ConnectError> for HostError {
    fn from(value: ConnectError) -> Self {
        HostError::Connect(value)
    }
}

impl From<GlobalError> for HostError {
    fn from(value: GlobalError) -> Self {
        HostError::Globals(value)
    }
}

impl From<wayland_client::backend::WaylandError> for HostError {
    fn from(value: wayland_client::backend::WaylandError) -> Self {
        HostError::Flush(value)
    }
}

impl From<DispatchError> for HostError {
    fn from(value: DispatchError) -> Self {
        HostError::Dispatch(value)
    }
}

/// 协议级锁屏走到哪一步了。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockPhase {
    /// 还没遇到 `aqua-session` 表面
    Idle,
    /// 已发 `lock`，等 `locked`
    Requested,
    /// 锁生效，锁表面已经建出来
    Locked,
    /// 合成器没有 `ext-session-lock`，或申请被拒：退回 layer 表面
    Unavailable,
}

/// 一块表面在协议里是什么角色。
///
/// 锁屏现在走 `ext-session-lock`：协议要求先申请锁、收到 `locked`
/// 之后才能建锁表面，所以中间有一段「只有 wl_surface、还没角色」的空窗
/// （`Pending`）。合成器没有这个协议时整条路都不走，仍然用 layer 表面。
enum SurfaceRole {
    Layer(LayerSurface),
    Lock {
        surface: SessionLockSurface,
        /// 这块锁表面绑的输出：同一个输出上建第二块是 `duplicate_output` 协议错误。
        output: wl_output::WlOutput,
    },
    /// 等 `locked`；里面是 wl_surface 的所有者（`Surface` drop 会销毁 surface）。
    Pending(Option<OwnedSurface>),
    /// 正在销毁 / 已销毁。
    Dead,
}

/// 一块已挂上去的表面
pub struct ManagedSurface {
    pub spec: SurfaceSpec,
    pub lifecycle: SurfaceLifecycle,
    /// 独占键盘时的快捷键抑制器：**必须排在角色前面**，
    /// 字段按声明顺序析构——先撤抑制器，再销毁 wl_surface 的角色。
    _shortcuts_inhibitor: Option<ZwpKeyboardShortcutsInhibitorV1>,
    role: SurfaceRole,
    /// 只用于取代理 / 比较身份，不拥有对象（所有者是 role）。
    surface: wl_surface::WlSurface,
    /// `wp_fractional_scale_v1`：合成器用它告诉我们这块表面想按多少倍画。
    ///
    /// 必须在第一次 commit 之前建好，否则拿不到 `preferred_scale`。
    fractional: Option<WpFractionalScaleV1>,
    /// `wp_viewport`：缓冲按 `逻辑尺寸 × scale` 分配，再用 destination
    /// 把表面尺寸钉回逻辑尺寸——协议要求 buffer_scale 保持 1。
    viewport: Option<WpViewport>,
    /// 当前渲染倍率（1.0 / 1.25 / 1.5 / 2.0 …），来自 `preferred_scale`。
    scale: f32,
    /// 合成器给的实际尺寸（0 表示「随锚点拉伸」还没定）
    pub size: (u32, u32),
    /// 帧节流：只用来「不重复注册 callback」+ 记录 delivered，不作为绘制闸门
    clock: FrameClock,
    /// 双缓冲 + 各自的 `wl_buffer`
    buffers: SurfaceBuffers,
    /// 这块表面**自己的** shm 池。
    ///
    /// 不能全进程共用一个池：SCTK 的 `RawPool::resize` 会另建一个 `wl_shm_pool`，
    /// 旧池上的 `wl_buffer` 随即作废。共用一个池时，后面那些更大的表面（窗口）
    /// 一扩容，先画好的壁纸缓冲就失效——真机上表现正是「壁纸整块不显示」。
    pool: ShmPool,
}

impl ManagedSurface {
    pub fn wl_surface(&self) -> &wl_surface::WlSurface {
        &self.surface
    }

    fn layer(&self) -> Option<&LayerSurface> {
        match &self.role {
            SurfaceRole::Layer(layer) => Some(layer),
            _ => None,
        }
    }

    /// 提交换角色状态（输入区域、attach 之后的 commit）。
    ///
    /// `Pending` 还没有角色，commit 会被合成器判成「没有角色的 surface」；
    /// 这时候什么都不做，等 `locked` 之后由 configure 推动第一帧。
    fn commit(&self) {
        match &self.role {
            SurfaceRole::Layer(layer) => layer.commit(),
            SurfaceRole::Lock { surface, .. } => surface.wl_surface().commit(),
            SurfaceRole::Pending(_) | SurfaceRole::Dead => {}
        }
    }

    pub fn frame_clock(&self) -> &FrameClock {
        &self.clock
    }

    /// 这块表面一共分到几块 shm 缓冲（正常是 2）
    pub fn buffer_count(&self) -> usize {
        self.buffers.count()
    }

    /// 这块表面现在该按多大画。
    ///
    /// 判据是**生命周期里的 `configured`**，不是规格里写的尺寸：`spec.size` 只是
    /// 「我想多大」，合成器还没回话之前 attach buffer 是协议错误（坑 1）。
    /// 配置过之后一律按最近一次 configure 的尺寸画：合成器会把超出可用区的层
    /// 表面裁小，这时旧缓冲尺寸已经过时，按它画会被尺寸闸门拒绝。
    /// configure 在某一轴上给 0（拉伸）时才回落到缓冲尺寸。
    pub fn buffer_size(&self) -> (i32, i32) {
        if !self.lifecycle.is_configured() {
            return (0, 0);
        }

        // configure 是权威尺寸：合成器会把超出可用区的层表面**裁到可用区**
        // （窗口比「菜单栏以下、Dock 以上」高时就是这种情况），此时旧缓冲的
        // 尺寸已经过时，按它画会被 `paint` 的尺寸闸门拒绝，一路冒泡把整个
        // 桌面带走。缓冲尺寸只在 configure 还是 0（拉伸轴）时兜底。
        let (width, height) = self.size;
        if width > 0 && height > 0 {
            let scale = self.scale.max(1.0);
            (
                (width as f32 * scale).round() as i32,
                (height as f32 * scale).round() as i32,
            )
        } else {
            self.buffers.size()
        }
    }

    /// 这块表面当前该按几倍画（1.0 = 逻辑像素直出）
    pub fn scale(&self) -> f32 {
        self.scale.max(1.0)
    }
}

/// 外壳的 wayland 宿主：连接 + 事件队列 + 全部表面
pub struct LayerHost {
    connection: Connection,
    queue: WlEventQueue<HostState>,
    state: HostState,
}

impl LayerHost {
    /// 连上当前会话的合成器，并把需要的 global 全部绑好
    pub fn connect() -> Result<Self, HostError> {
        let connection = Connection::connect_to_env()?;
        let (globals, queue) = registry_queue_init::<HostState>(&connection)?;
        let qh = queue.handle();
        let state = HostState::new(&globals, &qh)?;

        Ok(Self {
            connection,
            queue,
            state,
        })
    }

    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    /// 这块表面当前该按几倍渲染（引擎拿它决定画布物理尺寸）。
    ///
    /// 没有分数缩放协议时恒为 1.0；有的话是合成器最近一次
    /// `preferred_scale` 换算出来的值（1.25 / 1.5 / 2 …）。
    pub fn scale(&self, index: usize) -> f32 {
        self.state
            .surfaces
            .get(index)
            .map(ManagedSurface::scale)
            .unwrap_or(1.0)
    }

    /// shm 池已经切出去多少字节（调试用）
    pub fn pool_len(&self) -> usize {
        self.state.surfaces.iter().map(|s| s.pool.len()).sum()
    }

    pub fn surfaces(&self) -> &[ManagedSurface] {
        &self.state.surfaces
    }

    /// 合成器是否给了 `zwp_relative_pointer_v1`。
    ///
    /// 给了：拖窗口用原始增量（唯一不会自激的做法）；
    /// 没给：上层只能退回绝对坐标，会在大幅拖动时跑偏，得提前告知。
    pub fn has_relative_pointer(&self) -> bool {
        self.state.relative_pointer.is_some()
    }

    /// 表面在输出上的真实左上角（逻辑像素）。
    pub fn surface_origin(&self, index: usize) -> (f32, f32) {
        self.state.surface_origin(index)
    }

    /// 按规格挂一块新表面，返回它在列表里的下标
    ///
    /// 注意：**首次 commit 不带 buffer**，这是协议要求；
    /// 真正上屏要等合成器的首个 `configure`。
    pub fn create(&mut self, spec: SurfaceSpec) -> usize {
        let qh = self.queue.handle();
        self.state.create(spec, &qh)
    }

    /// 键盘交互三态变更：协议要求换一块新 surface 重新 map
    pub fn set_keyboard_interactivity(&mut self, index: usize, mode: KeyboardInteractivity) {
        let qh = self.queue.handle();
        self.state.set_keyboard_interactivity(index, mode, &qh);
    }

    /// 设置指针形状（自己画的位图，不依赖系统 cursor theme）。
    ///
    /// 这一条是「指针看不见」的正面修法：没有它，sway 在没装主题的机器上
    /// 根本画不出光标。
    pub fn set_cursor(&mut self, shape: CursorShape) {
        let qh = self.queue.handle();
        self.state.set_cursor(shape, &qh);
    }

    /// 从外壳往外拖一份数据（跨应用拖放的发送侧）。
    ///
    /// `mimes` 是我们能提供的类型（现在一律 `["text/uri-list"]`），`payload`
    /// 是这些类型对应的完整内容。返回是否真的发出去了：合成器没给
    /// `wl_data_device_manager`、座位还没设备、或指针不在表面上都会失败，
    /// 失败时外壳只当这次拖动没发生。
    pub fn start_drag(
        &mut self,
        mimes: &[String],
        payload: Vec<u8>,
        icon: Option<&DragIcon>,
    ) -> bool {
        let qh = self.queue.handle();
        let started = self.state.start_drag(mimes, payload, icon, &qh);
        if started {
            // 只 flush，不做往返：拖动要立刻跟手，主循环下一轮就会 dispatch
            let _ = self.connection.flush();
        }
        started
    }

    /// 独占区 / 锚点 / 留白变化：改属性 + 重新 commit，让合成器重排
    pub fn apply_layout(&mut self, index: usize, spec: SurfaceSpec) {
        self.state.apply_layout(index, spec);
    }

    /// 销毁一块表面；顺序由 SCTK 的 Drop 保证（layer surface 先死）
    pub fn destroy(&mut self, index: usize) -> bool {
        self.state.destroy(index)
    }

    /// 只改输入区域：不重画、不 attach，单独一次 commit 让 `wl_region` 生效。
    ///
    /// 为什么需要单开一条：输入区域原来只在 `paint` 里设，而窗口拖动/置前之后
    /// 表面可能长时间不重画（现在拖动不再重画）。这期间表面用的还是上一次的
    /// 区域——刚 `create` 出来时甚至是「整块都吃」，投影那圈透明区域会把点击
    /// 吃掉：点后面窗口的标题栏，实际命中的是前面窗口的阴影。
    pub fn set_input(&mut self, index: usize, input: &InputRegion) {
        self.state.set_input(index, input);
    }

    /// 文本框焦点变化：开/关输入法，并把候选框位置报给合成器。
    pub fn set_ime(&mut self, index: usize, enabled: bool, cursor: Option<Rect>) {
        self.state.set_ime(index, enabled, cursor);
    }

    /// 画一帧并提交。
    ///
    /// 顺序上是固定的：生命周期闸门 → 准备缓冲 → 写像素 → 设输入区域 →
    /// attach / damage / commit → 注册 frame callback。任何一步不满足条件
    /// 都不会去碰协议对象，所以画错了最坏也只是这一帧被丢掉。
    pub fn paint(
        &mut self,
        index: usize,
        canvas: &Canvas<'_>,
        input: &InputRegion,
    ) -> Result<PaintOutcome, PaintError> {
        let qh = self.queue.handle();
        self.state.paint(&qh, index, canvas, input)
    }

    /// 等合成器把我们已经发出的请求处理完（一次往返）。
    ///
    /// 拖窗口时必须用：`set_margin` + commit 只是「请求挪」，合成器下一轮才真正
    /// 挪；在那之前它发来的 motion 还是按旧位置算的表面内坐标。拿新 origin 去
    /// 加这些旧坐标，窗口就会自己追自己（真机：拖 100px 跑 400px）。
    /// 往返之后队列里的 motion 一定属于旧参照系，可以整批丢掉。
    pub fn roundtrip(&mut self) -> Result<(), HostError> {
        self.queue.roundtrip(&mut self.state)?;
        Ok(())
    }

    /// 表面刚被挪过：把这一步真正落到合成器上，并把参照系过期的 motion 清掉。
    ///
    /// 这是拖拽 1:1 的关键一步，缺了它窗口就会「追自己」：
    ///
    /// 1. `apply_layout` 里的 `set_margin` + `commit` 只是把请求发出去；合成器
    ///    （niri 的 `layer_shell_handle_commit`）要等它自己读到这一帧才 `arrange()`。
    /// 2. 在这之前它已经发出来的 motion，带的是**旧**表面位置的内坐标。
    /// 3. 我们手里的原点在 commit 那一刻就换成新的了——旧内坐标 + 新原点，
    ///    刚挪的那段位移被加了第二遍。下一帧再挪、再加，就是正反馈：
    ///    真机上一次 10px 的指针移动把窗口送了 420px，最后夹在屏幕边上。
    ///
    /// 往返一次（合成器保证处理完之前的请求）之后，队列里的 motion 一定属于旧
    /// 参照系，整批丢掉；之后的 motion 和新原点同源，`local + origin` 才是真坐标。
    ///
    /// 成本：一次 `wl_display.roundtrip`，本机 ~0.1ms，60Hz 拖拽完全吃得下。
    pub fn resync_pointer(&mut self) -> Result<(), HostError> {
        self.queue.flush()?;
        self.queue.roundtrip(&mut self.state)?;
        self.state.events.drop_motion();
        Ok(())
    }

    /// 读一轮事件（配合 `wait` 用：poll 说可读时调一次）。
    ///
    /// **不要用 `blocking_dispatch`**：poll 只保证 socket 上「有字节」，
    /// 可能只是半条消息的尾巴；`blocking_dispatch` 会一直等到凑够一条完整消息，
    /// 没有新字节就永远醒不过来——整条渲染循环（时钟、空闲、动画）跟着停摆。
    /// 这里读一次就返回，剩下的交给 `dispatch_pending`。
    pub fn dispatch(&mut self) -> Result<usize, HostError> {
        if let Some(guard) = self.connection.prepare_read() {
            let _ = guard.read()?;
        }
        Ok(self.queue.dispatch_pending(&mut self.state)?)
    }


    /// 取一条已翻译好的输入事件（没有就返回 `None`）
    pub fn poll_event(&mut self) -> Option<InputEvent> {
        self.state.events.pop()
    }

    /// 还排着多少条
    pub fn pending_events(&self) -> usize {
        self.state.events.len()
    }

    /// 因为队列满被丢掉的条数
    pub fn dropped_events(&self) -> u64 {
        self.state.events.dropped()
    }

    /// 当前修饰键状态
    pub fn modifiers(&self) -> Modifiers {
        self.state.modifiers
    }

    /// 把已经读进队列的事件处理掉，不读 socket、不阻塞。
    /// 画帧循环里「保持存活」用它，避免 `blocking_dispatch` 永久卡住。
    pub fn dispatch_pending(&mut self) -> Result<usize, HostError> {
        Ok(self.queue.dispatch_pending(&mut self.state)?)
    }

    /// 等最多 `timeout_ms` 毫秒：返回 `true` = socket 上有事件可读，可以去 `dispatch()` 了。
    ///
    /// 外壳主循环要「边等事件边走秒」——只用 `blocking_dispatch` 的话，
    /// 没有输入时整条循环会睡在那里，菜单栏的时钟就停了。
    pub fn wait(&mut self, timeout_ms: i32) -> Result<bool, HostError> {
        use std::os::fd::AsRawFd;

        // backend 句柄是引用计数的拷贝，poll_fd 的借用只在这一行里有效
        let fd = self.connection.backend().poll_fd().as_raw_fd();
        let mut pollfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };

        // SAFETY: 一个合法的 pollfd 数组、长度 1、超时是普通整数
        let ready = unsafe { libc::poll(&mut pollfd, 1, timeout_ms) };

        if ready < 0 {
            let err = std::io::Error::last_os_error();
            // EINTR：poll 被信号打断，不是错误。拖拽期间每次 end_batch 都会 resync
            // （flush + roundtrip），子进程退出带来的 SIGCHLD 也会打这里；以前把它
            // 当致命错误往上抛，主循环直接退出、被启动脚本 1 秒后重启，窗口全回原位，
            // 表现就是「拖着拖着窗口跳回原点」。这里按「这一轮没事件」处理即可。
            if err.kind() == std::io::ErrorKind::Interrupted {
                return Ok(false);
            }
            return Err(HostError::Poll(err));
        }

        Ok(ready > 0)
    }

    /// 把请求刷到 socket 上（`commit` 之后必须来一下，否则合成器收不到）
    pub fn flush(&mut self) -> Result<(), HostError> {
        self.connection.flush()?;
        Ok(())
    }
}

/// 所有 wayland 对象
pub struct HostState {
    registry: RegistryState,
    output: OutputState,
    compositor: CompositorState,
    shell: LayerShell,
    shm: Shm,
    seat: SeatState,
    pointer: Option<wl_pointer::WlPointer>,
    /// 相对指针管理器（合成器不提供时为 `None`，退化成绝对坐标拖拽）
    relative_manager: Option<ZwpRelativePointerManagerV1>,
    /// 文本输入管理器；sway/wlroots 提供，缺失时中文输入不可用
    text_input_manager: Option<ZwpTextInputManagerV3>,
    /// 快捷键抑制管理器：给独占键盘的层表面（锁屏/授权卡）挡住合成器自己的快捷键。
    ///
    /// 没有这个协议时只打日志、照常工作——它的缺席只会让锁屏时 Mod+Return 仍能开终端。
    shortcuts_inhibit: Option<ZwpKeyboardShortcutsInhibitManagerV1>,
    /// 整个 seat 共用的 text-input 对象（v3 按 seat 创建，不按表面）
    text_input: Option<ZwpTextInputV3>,
    /// 拖放：数据设备管理器。合成器不提供 `wl_data_device_manager` 时为 `None`，
    /// 此时跨应用拖放整条链路都不存在（外壳照常跑，只是收不到 `DragEnter`）。
    data_device_manager: Option<DataDeviceManagerState>,
    /// 分数缩放：合成器报「这块表面想按 1.5x 画」用的协议。
    fractional_scale_manager: Option<WpFractionalScaleManagerV1>,
    /// 高分辨率缓冲要靠它把表面尺寸钉回逻辑尺寸（配合 fractional scale）。
    viewporter: Option<WpViewporter>,
    /// 座位的数据设备（DnD 接收端）。座位能力到手后才建得出来。
    data_device: Option<DataDevice>,
    /// 拖动当前压在哪块表面上。`wl_data_device.leave` 只带设备不带表面，
    /// 所以只能自己记——不然收到 leave 都不知道该给哪块表面发 `DragLeave`。
    drag_surface: Option<usize>,
    /// 拖动指针最近一次的整屏坐标（`drop` 事件不带坐标，落点只能靠这个）
    drop_pos: Option<(f32, f32)>,
    /// 指针当前压在哪块表面（发起「拖出去」时拿它当 origin surface）。
    ///
    /// 只有 `wl_pointer.enter` / `leave` 会改它：合成器只会把指针事件送给
    /// 输入区域命中的最上面那块表面，所以它天然就是「按下的那块」。
    pointer_surface: Option<usize>,
    /// 最近一次**按键**的 serial。`wl_data_device.start_drag` 只认输入事件的
    /// serial，`pointer_serial` 记的是 enter 的（给 set_cursor 用），不能混。
    button_serial: Option<u32>,
    /// 正在进行的「从外壳拖出去」的数据源。
    ///
    /// 必须保活：`wl_data_source` 一销毁，合成器就当作拖动被取消。
    drag_source: Option<DragSource>,
    /// 拖出时对方 `send` 要的那份字节（现在只有一档内容，直接存）。
    drag_payload: Vec<u8>,
    /// 拖出时声明过的类型，用来核对对方要的 mime 是不是我们自己给的。
    drag_mimes: Vec<String>,
    /// 跟着指针的缩略图表面。拖动结束（取消 / 落地完成）就销毁。
    drag_icon: Option<IconSurface>,
    /// 每块表面当前是否需要输入法（由 iced 的文本框焦点决定）
    ime_wanted: HashMap<usize, bool>,
    /// 已经下发给合成器的输入法状态，用来去重
    ime_last: HashMap<usize, (bool, Option<(i32, i32, i32, i32)>)>,
    /// 合成器当前把 text-input 焦点给了哪块表面
    text_focus: Option<usize>,
    /// 跟着 `wl_pointer` 一起拿到的相对指针；位移事件从这里来
    relative_pointer: Option<ZwpRelativePointerV1>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    /// 已经翻好的输入事件，上层按需取
    events: EventQueue,
    /// 当前修饰键状态（`Key` 事件会带上它）
    modifiers: Modifiers,
    /// 键盘焦点落在哪块表面（`FocusEnter/Leave` 维护）
    focus: Option<usize>,
    surfaces: Vec<ManagedSurface>,
    /// `ext-session-lock-v1` 管理器。合成器没给时 `lock()` 返回 Err，
    /// 整条协议路径降级回 layer 表面（见 [`LockPhase::Unavailable`]）。
    session_lock_state: SessionLockState,
    /// 当前这次锁；`finished` 之后置空。
    session_lock: Option<SessionLock>,
    lock_phase: LockPhase,
    /// 输出的逻辑尺寸（取全屏壁纸表面 configure 的尺寸），把指针坐标从
    /// 「表面内」翻回「整屏」时要用
    output_size: Option<(i32, i32)>,
    /// 每块输出各自的逻辑尺寸（按 `set_output` 的名字索引）。
    ///
    /// 多屏时不能再用一个 `output_size`：壁纸表面每块都 report 一次，
    /// 后 configure 的那块会把前一块的尺寸覆盖掉，副屏上的窗口点击
    /// 就会按主屏的宽去算锚点，整体偏一块屏。
    output_sizes: HashMap<String, (i32, i32)>,
    /// 最近一次 `wl_pointer.enter` 的 serial——`set_cursor` 必须带它
    pointer_serial: Option<u32>,
    /// 光标表面与各形状的位图（第一次要设光标时才建）
    cursor: Option<CursorSurface>,
    /// 外壳希望显示的指针形状
    cursor_shape: CursorShape,
    /// 已经设给合成器的形状，用来去重
    cursor_applied: Option<CursorShape>,
}

/// 光标表面：一块 32×32 的小 `wl_surface` + 它自己的 shm 池。
///
/// 每个形状只画一次、只建一块缓冲；切换形状只是换 attach 的对象。
struct CursorSurface {
    surface: wl_surface::WlSurface,
    pool: ShmPool,
    images: HashMap<CursorShape, (wayland_client::protocol::wl_buffer::WlBuffer, (i32, i32))>,
}

impl CursorSurface {
    fn new(compositor: &CompositorState, qh: &QueueHandle<HostState>) -> Self {
        let surface = compositor.create_surface(qh);
        // 光标是逻辑像素图：不缩放。高分屏以后要按 output.scale 重画，先按 1 处理。
        surface.set_buffer_scale(1);
        Self {
            surface,
            pool: ShmPool::new(),
            images: HashMap::new(),
        }
    }
}

/// 拖出文件时跟着指针的缩略图。
///
/// 外壳画好像素（直通 alpha 的 RGBA）再交过来，本 crate 只做
/// 「贴到一块 wl_surface 上、让合成器带着走」。尺寸与 `scale` 都是外壳定的：
/// 图标位图固定 2x，合成器按 `set_buffer_scale` 缩回逻辑尺寸。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DragIcon {
    pub width: u32,
    pub height: u32,
    pub scale: u32,
    /// 行优先 RGBA，长度至少 `width * height * 4`
    pub rgba: Vec<u8>,
}

impl DragIcon {
    /// 校验尺寸与像素数；不合法就当作「没有图标」，不要因为一张缩略图
    /// 把整次拖动带死。
    pub fn new(width: u32, height: u32, scale: u32, rgba: Vec<u8>) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        if rgba.len() < width as usize * height as usize * 4 {
            return None;
        }
        Some(Self {
            width,
            height,
            scale: scale.max(1),
            rgba,
        })
    }
}

/// 图标表面：一块独立的小 `wl_surface` + 它自己的 shm 池。
///
/// 字段顺序就是析构顺序：先销毁表面（角色随之消失），再销毁缓冲与池。
struct IconSurface {
    surface: wl_surface::WlSurface,
    _buffer: wl_buffer::WlBuffer,
    _pool: ShmPool,
}

impl HostState {
    fn new(globals: &GlobalList, qh: &QueueHandle<Self>) -> Result<Self, HostError> {
        let registry = RegistryState::new(globals);
        let output = OutputState::new(globals, qh);
        let compositor = CompositorState::bind(globals, qh).map_err(|source| HostError::Bind {
            what: "wl_compositor",
            source,
        })?;
        let shell = LayerShell::bind(globals, qh).map_err(|source| HostError::Bind {
            what: "zwlr_layer_shell_v1",
            source,
        })?;
        let shm = Shm::bind(globals, qh).map_err(|source| HostError::Bind {
            what: "wl_shm",
            source,
        })?;
        let seat = SeatState::new(globals, qh);

        // 相对指针是**可选**全局：没有它也能跑（退化回绝对坐标拖拽，会自激）。
        // sway / wlroots 都实现了，正常情况这里一定绑得上。
        let relative_manager = globals
            .bind::<ZwpRelativePointerManagerV1, _, _>(qh, 1..=1, ())
            .ok();
        if relative_manager.is_none() {
            eprintln!("合成器没有 zwp_relative_pointer_manager_v1：拖窗口会退化回绝对坐标");
        }

        let text_input_manager = globals
            .bind::<ZwpTextInputManagerV3, _, _>(qh, 1..=1, ())
            .ok();
        if text_input_manager.is_none() {
            eprintln!("合成器没有 zwp_text_input_manager_v3：中文输入法不可用");
        }
        let text_input = text_input_manager.as_ref().and_then(|manager| {
            let seat = seat.seats().next()?;
            Some(manager.get_text_input(&seat, qh, ()))
        });

        // 快捷键抑制：锁屏/授权卡这类独占键盘的表面靠它把 Mod+Return 之类挡在外面。
        // 协议是可选的，缺席时只提示，不影响其它表面。
        let shortcuts_inhibit = globals
            .bind::<ZwpKeyboardShortcutsInhibitManagerV1, _, _>(qh, 1..=1, ())
            .ok();
        if shortcuts_inhibit.is_none() {
            eprintln!("合成器没有 zwp_keyboard_shortcuts_inhibit_manager_v1：锁屏时合成器快捷键仍然生效");
        }

        // 拖放（DnD）也是**可选**全局：没有它只是收不到别的应用拖过来的东西，
        // 桌面本身的其它输入不受影响。数据设备要等座位能力到手才能建（见
        // `SeatHandler::new_capability`），这里只先把管理器绑上。
        let data_device_manager = match DataDeviceManagerState::bind(globals, qh) {
            Ok(manager) => Some(manager),
            Err(err) => {
                eprintln!("合成器没有 wl_data_device_manager：跨应用拖放不可用（{err}）");
                None
            }
        };

        // 分数缩放 + viewporter：两者要一起有才能用。只有 fractional 而没有
        // viewporter，缓冲变大后表面也会跟着变大，界面会「放大」而不是变清晰。
        let fractional_scale_manager = globals
            .bind::<WpFractionalScaleManagerV1, _, _>(qh, 1..=1, ())
            .ok();
        let viewporter = globals.bind::<WpViewporter, _, _>(qh, 1..=1, ()).ok();
        if fractional_scale_manager.is_none() || viewporter.is_none() {
            eprintln!("合成器没有 wp_fractional_scale_v1 / wp_viewporter：高分屏按 1x 渲染（会发糊）");
        }

        let session_lock_state = SessionLockState::new(globals, qh);

        Ok(Self {
            registry,
            output,
            compositor,
            shell,
            shm,
            seat,
            pointer: None,
            relative_manager,
            text_input_manager,
            shortcuts_inhibit,
            text_input,
            data_device_manager,
            fractional_scale_manager,
            viewporter,
            data_device: None,
            drag_surface: None,
            drop_pos: None,
            pointer_surface: None,
            button_serial: None,
            drag_source: None,
            drag_payload: Vec::new(),
            drag_mimes: Vec::new(),
            drag_icon: None,
            ime_wanted: HashMap::new(),
            ime_last: HashMap::new(),
            text_focus: None,
            relative_pointer: None,
            keyboard: None,
            events: EventQueue::default(),
            modifiers: Modifiers::NONE,
            focus: None,
            surfaces: Vec::new(),
            session_lock_state,
            session_lock: None,
            lock_phase: LockPhase::Idle,
            output_size: None,
            output_sizes: HashMap::new(),
            pointer_serial: None,
            cursor: None,
            cursor_shape: CursorShape::Default,
            cursor_applied: None,
        })
    }

    fn create(&mut self, spec: SurfaceSpec, qh: &QueueHandle<Self>) -> usize {
        // 会话页优先走协议级锁屏；合成器不支持时 `build_session` 返回 None，
        // 下面照旧建 layer 表面，锁屏外观与行为完全不变。
        if spec.namespace == "aqua-session"
            && let Some(managed) = self.build_session(spec.clone(), qh)
        {
            self.surfaces.push(managed);
            let index = self.surfaces.len() - 1;
            match self.lock_phase {
                LockPhase::Locked | LockPhase::Requested => self.attach_lock_surface(index, qh),
                _ => {}
            }
            return index;
        }

        let managed = self.build(spec, qh);
        self.surfaces.push(managed);
        self.surfaces.len() - 1
    }

    /// 申请一次锁，并建一块「等 locked」的 wl_surface。
    ///
    /// 为什么要等：`ext_session_lock_v1.get_lock_surface` 只能在 `locked` 之后
    /// 调用，提前调是协议错误。外壳这一轮已经把 `Kind::Session` 交上来了，
    /// 所以先把 surface 建好、角色留空，`locked` 一到就补上角色。
    fn build_session(
        &mut self,
        spec: SurfaceSpec,
        qh: &QueueHandle<Self>,
    ) -> Option<ManagedSurface> {
        if self.lock_phase == LockPhase::Unavailable {
            return None;
        }
        if self.lock_phase == LockPhase::Idle {
            match self.session_lock_state.lock(qh) {
                Ok(lock) => {
                    self.session_lock = Some(lock);
                    self.lock_phase = LockPhase::Requested;
                }
                Err(err) => {
                    eprintln!("合成器不支持 ext-session-lock（{err}）：锁屏回退到 layer 表面");
                    self.lock_phase = LockPhase::Unavailable;
                    return None;
                }
            }
        }

        let surface = self.compositor.create_surface(qh);
        let fractional = match (&self.fractional_scale_manager, &self.viewporter) {
            (Some(manager), Some(_)) => Some(manager.get_fractional_scale(&surface, qh, ())),
            _ => None,
        };
        let viewport = self
            .viewporter
            .as_ref()
            .map(|viewporter| viewporter.get_viewport(&surface, qh, ()));

        Some(ManagedSurface {
            spec,
            lifecycle: SurfaceLifecycle::new(),
            // 锁表面本来就不让合成器处理快捷键，不需要抑制器
            _shortcuts_inhibitor: None,
            role: SurfaceRole::Pending(Some(OwnedSurface::from(surface.clone()))),
            surface,
            fractional,
            viewport,
            scale: 1.0,
            size: (0, 0),
            clock: FrameClock::new(),
            buffers: SurfaceBuffers::new(),
            pool: ShmPool::new(),
        })
    }

    /// 把一块 `Pending` 会话表面变成真正的锁表面。
    ///
    /// **不等 `locked`**：协议明确说客户端应该在 `lock` 之后立刻为所有输出建
    /// 锁表面，合成器在确认锁之前不会显示它们。niri 会等所有输出都有锁表面
    /// （最多 1 秒）才发 `locked`；等到 `locked` 再建会先黑屏 1 秒。
    fn attach_lock_surface(&mut self, index: usize, qh: &QueueHandle<Self>) {
        let Some(surf) = self.surfaces.get(index) else {
            return;
        };
        let name = surf.spec.output.clone();
        let Some(lock) = self.session_lock.clone() else {
            return;
        };
        let output = name
            .as_deref()
            .and_then(|name| {
                self.output.outputs().find(|output| {
                    self.output
                        .info(output)
                        .is_some_and(|info| info.name.as_deref() == Some(name))
                })
            })
            .or_else(|| {
                // 按名字找不到（或规格里没写）时挑一块还没被本次锁占用的输出。
                // 两块会话表面都落回「第一块输出」会触发 duplicate_output，
                // 合成器会直接断开客户端。
                let used: Vec<_> = self
                    .surfaces
                    .iter()
                    .filter_map(|surface| match &surface.role {
                        SurfaceRole::Lock { output, .. } => Some(output.clone()),
                        _ => None,
                    })
                    .collect();
                self.output
                    .outputs()
                    .find(|candidate| !used.iter().any(|output| output == candidate))
            });
        let Some(output) = output else {
            return;
        };

        let owned = match std::mem::replace(&mut self.surfaces[index].role, SurfaceRole::Dead) {
            SurfaceRole::Pending(Some(owned)) => owned,
            other => {
                // 已经不是 Pending（重复调用 / 已销毁）：原样放回
                self.surfaces[index].role = other;
                return;
            }
        };
        let lock_surface = lock.create_lock_surface(owned, &output, qh);
        self.surfaces[index].role = SurfaceRole::Lock {
            surface: lock_surface,
            output,
        };
    }

    fn build(&self, spec: SurfaceSpec, qh: &QueueHandle<Self>) -> ManagedSurface {
        let surface = self.compositor.create_surface(qh);
        // 分数缩放对象必须在第一次 commit 之前建好，否则收不到 preferred_scale。
        // 两个协议都缺席时保持 1x；只有 viewporter 没有 fractional 也按 1x。
        let fractional = match (&self.fractional_scale_manager, &self.viewporter) {
            (Some(manager), Some(_)) => Some(manager.get_fractional_scale(&surface, qh, ())),
            _ => None,
        };
        let viewport = self
            .viewporter
            .as_ref()
            .map(|viewporter| viewporter.get_viewport(&surface, qh, ()));
        // 多屏：按名字找 `wl_output`。找不到就退回 None（交给合成器挑），
        // 宁可这块表面出现在主屏上，也不要因为它整个桌面起不来。
        let output = spec.output.as_deref().and_then(|name| {
            self.output.outputs().find(|output| {
                self.output
                    .info(output)
                    .is_some_and(|info| info.name.as_deref() == Some(name))
            })
        });
        let layer = self.shell.create_layer_surface(
            qh,
            surface.clone(),
            sctk_layer(spec.layer),
            Some(spec.namespace.clone()),
            output.as_ref(),
        );

        layer.set_anchor(sctk_anchor(&spec));
        layer.set_margin(
            spec.margins.top,
            spec.margins.right,
            spec.margins.bottom,
            spec.margins.left,
        );
        layer.set_exclusive_zone(spec.exclusive.protocol_value());
        layer.set_keyboard_interactivity(sctk_keyboard(spec.keyboard));
        if let Some((width, height)) = spec.size {
            layer.set_size(width, height);
        }

        // 独占键盘 = 合成器不该再处理自己的快捷键（锁屏、授权卡、Spotlight 都是这类）。
        // 抑制器绑在 wl_surface 上，表面销毁时自动失效。
        let _shortcuts_inhibitor = if spec.keyboard == KeyboardInteractivity::Exclusive {
            match (self.shortcuts_inhibit.as_ref(), self.seat.seats().next()) {
                (Some(manager), Some(seat)) => {
                    Some(manager.inhibit_shortcuts(layer.wl_surface(), &seat, qh, ()))
                }
                _ => None,
            }
        } else {
            None
        };

        // 空 commit：向合成器宣告「我要 map 了，请给我 configure」
        layer.commit();

        ManagedSurface {
            size: spec.size.unwrap_or((0, 0)),
            lifecycle: SurfaceLifecycle::new(),
            spec,
            _shortcuts_inhibitor,
            role: SurfaceRole::Layer(layer),
            surface,
            fractional,
            viewport,
            scale: 1.0,
            clock: FrameClock::new(),
            buffers: SurfaceBuffers::new(),
            pool: ShmPool::new(),
        }
    }

    fn set_keyboard_interactivity(
        &mut self,
        index: usize,
        mode: KeyboardInteractivity,
        _qh: &QueueHandle<Self>,
    ) {
        let Some(surface) = self.surfaces.get_mut(index) else {
            return;
        };
        if surface.spec.keyboard == mode {
            return;
        }
        // 锁表面 / 等 locked 的表面没有 keyboard-interactivity 这个概念：
        // 锁协议本身就把键盘全拿走，改它没有意义，只记一笔。
        if !matches!(&surface.role, SurfaceRole::Layer(_)) {
            surface.spec.keyboard = mode;
            return;
        }

        // **原地改，不重建表面。**
        //
        // 此前这里是「drop 旧的、build 一块新的、再塞回同一个下标」。看着
        // 干净，实际上旧的 `LayerSurface` / `wl_surface` 只是被 drop：wayland-rs
        // 的代理析构不会替我们发 `destroy` 请求，合成器那边那块 layer surface
        // 仍然活着——没有 buffer（看不见）、却还挂在 layer map 里，还能接键盘
        // 焦点、还能吞掉它范围内的点击。「点红绿灯窗口不变灰」「点标题栏
        // 整扇窗跳 10px」「之后终端再也打不进字」都能用这些幽灵表面解释。
        //
        // 协议本来就允许运行期改：`wlr_layer_surface_v1.set_keyboard_interactivity`
        // 再 commit 一次即可，没有必要换一块表面。
        if let Some(layer) = surface.layer() {
            layer.set_keyboard_interactivity(sctk_keyboard(mode));
            layer.commit();
        }
        surface.spec.keyboard = mode;
        self.run_reactions(index, SurfaceEvent::KeyboardChanged);
    }

    /// 只改输入区域（不重画）。见 [`LayerHost::set_input`] 的说明。
    fn set_input(&mut self, index: usize, input: &InputRegion) {
        let Self {
            compositor,
            surfaces,
            ..
        } = self;
        let Some(surf) = surfaces.get_mut(index) else {
            return;
        };
        let (width, height) = surf.size;
        if width <= 0 || height <= 0 {
            return;
        }
        let normalized = input
            .clone()
            .normalize(width as i32, height as i32);
        let Ok(region) = Region::new(&*compositor) else {
            return;
        };
        for rect in normalized.rects() {
            region.add(rect.x, rect.y, rect.width, rect.height);
        }
        let wl_surface = surf.wl_surface().clone();
        wl_surface.set_input_region(Some(region.wl_region()));
        // 没有 buffer 的 commit 只应用表面状态（输入区域），不会影响已上屏的缓冲
        wl_surface.commit();
    }

    /// iced 的文本框焦点变化 → text-input-v3 的 enable / disable。
    ///
    /// 协议只在「表面有键盘焦点」时接受 enable；所以这里只记录意图，
    /// 真正的 enable 等到合成器发 `enter` 再发。
    fn set_ime(&mut self, index: usize, enabled: bool, cursor: Option<crate::input_region::Rect>) {
        let key = (
            enabled,
            cursor.map(|rect| (rect.x, rect.y, rect.width, rect.height)),
        );
        if self.ime_last.get(&index) == Some(&key) {
            return;
        }
        self.ime_last.insert(index, key);
        self.ime_wanted.insert(index, enabled);

        if self.surfaces.get(index).is_none() {
            return;
        }
        let Some(text_input) = self.text_input.clone() else {
            return;
        };

        if !enabled {
            text_input.disable();
            text_input.commit();
            return;
        }

        if self.text_focus != Some(index) {
            return;
        }
        text_input.set_content_type(
            zwp_text_input_v3::ContentHint::None,
            zwp_text_input_v3::ContentPurpose::Normal,
        );
        if let Some(rect) = cursor {
            text_input.set_cursor_rectangle(rect.x, rect.y, rect.width, rect.height);
        }
        text_input.enable();
        text_input.commit();
    }

    fn enable_text_input(&self, index: usize) {
        if self.ime_wanted.get(&index).copied() != Some(true) {
            return;
        }
        let Some(text_input) = self.text_input.clone() else {
            return;
        };
        text_input.set_content_type(
            zwp_text_input_v3::ContentHint::None,
            zwp_text_input_v3::ContentPurpose::Normal,
        );
        text_input.enable();
        text_input.commit();
    }

    fn text_input_event(&mut self, _text_input: &ZwpTextInputV3, event: zwp_text_input_v3::Event) {
        match event {
            zwp_text_input_v3::Event::Enter { surface } => {
                let index = self
                    .surfaces
                    .iter()
                    .position(|managed| managed.wl_surface() == &surface);
                if let Some(index) = index {
                    self.text_focus = Some(index);
                    self.enable_text_input(index);
                    self.events.push(InputEvent::ImeOpened);
                }
            }
            zwp_text_input_v3::Event::Leave { surface } => {
                let index = self
                    .surfaces
                    .iter()
                    .position(|managed| managed.wl_surface() == &surface);
                if index.is_none() || index == self.text_focus {
                    self.text_focus = None;
                    self.events.push(InputEvent::ImeClosed);
                }
            }
            zwp_text_input_v3::Event::PreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => {
                let cursor = if cursor_begin >= 0 && cursor_end >= 0 {
                    Some((cursor_begin as usize, cursor_end as usize))
                } else {
                    None
                };
                self.events.push(InputEvent::ImePreedit {
                    text: text.unwrap_or_default(),
                    cursor,
                });
            }
            zwp_text_input_v3::Event::CommitString { text } => {
                if let Some(text) = text {
                    if !text.is_empty() {
                        self.events.push(InputEvent::ImeCommit(text));
                    }
                }
            }
            zwp_text_input_v3::Event::DeleteSurroundingText { .. } => {
                // iced 的 InputMethod 事件没有 delete-surrounding；提交前合成器
                // 一般会先发一次新的 preedit，这里不额外模拟退格，避免误删。
            }
            _ => {}
        }
    }

    fn apply_layout(&mut self, index: usize, spec: SurfaceSpec) {
        let Some(managed) = self.surfaces.get_mut(index) else {
            return;
        };

        // 锁表面没有锚点 / 独占区 / 尺寸这些属性：尺寸由 configure 决定。
        if let Some(layer) = managed.layer().cloned() {
            layer.set_anchor(sctk_anchor(&spec));
            layer.set_margin(
                spec.margins.top,
                spec.margins.right,
                spec.margins.bottom,
                spec.margins.left,
            );
            layer.set_exclusive_zone(spec.exclusive.protocol_value());
            if let Some((width, height)) = spec.size {
                layer.set_size(width, height);
            }
            layer.commit();
        }

        managed.spec = spec;
        self.run_reactions(index, SurfaceEvent::ExclusiveChanged);
    }

    fn destroy(&mut self, index: usize) -> bool {
        if index >= self.surfaces.len() {
            return false;
        }
        let mut managed = self.surfaces.remove(index);
        if managed.lifecycle.destroy().is_some() {
            // 显式 drop，保证销毁就在这一行发生（角色 drop 会销毁 wl_surface）
            managed.role = SurfaceRole::Dead;
            drop(managed);
        }

        // 最后一块会话表面没了 = 外壳已经解锁：按协议先毁锁表面，再 unlock。
        if !self
            .surfaces
            .iter()
            .any(|surface| surface.spec.namespace == "aqua-session")
        {
            match self.lock_phase {
                LockPhase::Locked => {
                    if let Some(lock) = &self.session_lock {
                        lock.unlock();
                    }
                    self.lock_phase = LockPhase::Idle;
                }
                // 还没 locked 就解锁：先把锁还回去，再丢对象。直接 `None`
                // 会让 `SessionLock` 在 niri 已经 locked 的情况下析构，合成器
                // 回 "Cannot destroy session lock while locked"（启动锁屏
                // 重建表面时就是这样把外壳打崩的）。
                LockPhase::Requested => {
                    if let Some(lock) = &self.session_lock {
                        lock.unlock();
                    }
                    self.session_lock = None;
                    self.lock_phase = LockPhase::Idle;
                }
                _ => {}
            }
        }
        true
    }

    /// 真正的一帧：闸门 → 缓冲 → 像素 → 输入区域 → attach / frame / commit
    fn paint(
        &mut self,
        qh: &QueueHandle<Self>,
        index: usize,
        canvas: &Canvas<'_>,
        input: &InputRegion,
    ) -> Result<PaintOutcome, PaintError> {
        // 拆字段借用：合成器与表面两边都要动，但不是同一块；
        // 池子跟着表面走（见 ManagedSurface::pool）
        let Self {
            shm,
            compositor,
            surfaces,
            ..
        } = self;

        let Some(surf) = surfaces.get_mut(index) else {
            return Err(PaintError::UnknownSurface(index));
        };

        // 坑 1（没 configure）/ 坑 4（正在 remap）/ 坑 6（输出全没了）都在这里挡住
        let (logical_w, logical_h) = surf
            .lifecycle
            .commit_frame()
            .map_err(PaintError::Lifecycle)?;

        // `commit_frame` 给的是**逻辑**尺寸（configure 单位）。分数缩放时缓冲要
        // 按 `逻辑 × scale` 分配，再用 viewport 把表面尺寸钉回逻辑尺寸；
        // 协议明确要求 `wl_surface.buffer_scale` 保持 1（见 fractional-scale-v1）。
        let scale = surf.scale();
        let width = (logical_w as f32 * scale).round() as u32;
        let height = (logical_h as f32 * scale).round() as u32;

        if canvas.size() != (width, height) {
            return Err(PaintError::SizeMismatch {
                expected: (width, height),
                actual: canvas.size(),
            });
        }

        let format = PixelFormat::Argb8888;
        surf.buffers.prepare(
            &mut surf.pool,
            shm,
            &*qh,
            (width as i32, height as i32),
            format,
        )?;

        let damage = canvas.damage();
        // 静止帧：画布没变、而且已经有一块完整缓冲。直接 commit 保持
        // 屏上内容，不 attach 另一块可能还缺这次改动的旧缓冲，也不搬像素。
        let idle = damage.is_empty() && surf.buffers.has_content();
        let (slot, full) = if idle {
            (None, false)
        } else {
            let (slot, full) = upload(&mut surf.pool, &mut surf.buffers, canvas)?;
            (Some(slot), full)
        };

        // 第一条：按「当前可交互矩形」重设输入区域。
        // 空区域 = 这块表面完全不吃输入（壁纸、纯装饰层）。
        // 输入区域用的是**表面坐标**（= 逻辑像素），不是缓冲像素。
        let normalized = input
            .clone()
            .normalize(logical_w as i32, logical_h as i32);
        let region =
            Region::new(&*compositor).map_err(|err| PaintError::Region(err.to_string()))?;
        for rect in normalized.rects() {
            region.add(rect.x, rect.y, rect.width, rect.height);
        }

        // 先克隆一份代理：下面既要拿 clock（&mut），又要用 surface（&），
        // 直接持有 `surf.wl_surface()` 会把整个 surf 借走
        let wl_surface = surf.wl_surface().clone();
        // destination 是表面逻辑尺寸：高分辨率缓冲靠它缩回原位。
        // 每次 paint 都设一遍，configure 变了不用额外记账。
        if let Some(viewport) = &surf.viewport {
            viewport.set_destination(logical_w as i32, logical_h as i32);
        }
        wl_surface.set_input_region(Some(region.wl_region()));

        if let Some(slot) = slot {
            wl_surface.attach(Some(surf.buffers.buffer(slot)), 0, 0);
            // 只报这一帧真正改到的物理像素。第一次写某块缓冲、或补写
            // 错过的历史脏区时 `upload` 会整块初始化，此时必须报整面。
            let reported = if full || damage.is_empty() {
                Rect::new(0, 0, width as i32, height as i32)
            } else {
                damage
            };
            wl_surface.damage_buffer(
                reported.x,
                reported.y,
                reported.width,
                reported.height,
            );
        }

        // frame callback 必须在下一次 commit 之前排好，才会在这一帧呈现时回来
        let requested_callback = match surf.clock.request(true) {
            FrameTicket::RequestCallback => {
                wl_surface.frame(qh, wl_surface.clone());
                true
            }
            _ => false,
        };

        surf.commit();

        Ok(PaintOutcome {
            size: (width, height),
            frame: surf.lifecycle.frames(),
            requested_callback,
        })
    }

    /// 把状态机产出的动作执行掉
    fn run_reactions(&mut self, index: usize, event: SurfaceEvent) {
        let Some(managed) = self.surfaces.get_mut(index) else {
            return;
        };
        let reactions = managed.lifecycle.on(event);
        let mut output_size = None;

        for reaction in reactions {
            match reaction {
                Reaction::Ack(_serial) => {
                    // 坑 2：每次 configure 都要 ack。ack 走的是
                    // `zwlr_layer_surface_v1.ack_configure`（不是 wl_surface），
                    // 而 SCTK 的 dispatch 在回调 `LayerShellHandler::configure`
                    // 之前已经替我们 ack 过了；再 ack 一次会拿到非法 serial。
                    // 所以这里只作为状态机的「已确认」记录，不再发协议请求。
                }
                Reaction::Resize { width, height } => {
                    managed.size = (width, height);
                    // 四边都贴住、又没写死尺寸的表面就是整块输出（壁纸）：
                    // 它的 configure 尺寸正是输出逻辑尺寸，记下来算指针整屏坐标。
                    let anchor = managed.spec.anchor;
                    if managed.spec.size.is_none()
                        && anchor.stretches_horizontally()
                        && anchor.stretches_vertically()
                    {
                        output_size = Some((width as i32, height as i32));
                    }
                }
                Reaction::Recommit => {
                    managed.commit();
                }
                Reaction::Suspend | Reaction::Resume | Reaction::Remap | Reaction::Closed => {
                    // Remap 由 `set_keyboard_interactivity` 重建表面完成；
                    // Suspend/Resume 只是绘制闸门，不需要协议动作
                }
            }
        }

        if output_size.is_some() {
            self.output_size = output_size;
            // 记到这块表面所属的输出名下：多屏时每块壁纸各报一次，
            // 不能让他们互相覆盖。
            if let (Some(output), Some(size)) = (managed.spec.output.clone(), output_size) {
                self.output_sizes.insert(output, size);
            }
        }
    }
}

impl HostState {
    /// 一块表面在输出上的左上角（整屏逻辑坐标）。
    ///
    /// SCTK 给的指针坐标是「表面内」的，而外壳的命中测试、拖拽、右键菜单
    /// 全都按整屏坐标算——不补这个原点，窗口上的点击会整体偏掉一个
    /// `rect` 原点（当时表现为拖窗口只挪几十像素、光标形状乱跳）。
    pub fn surface_origin(&self, index: usize) -> (f32, f32) {
        let Some(surf) = self.surfaces.get(index) else {
            return (0.0, 0.0);
        };
        let (w, h) = (surf.size.0 as i32, surf.size.1 as i32);
        let (out_w, out_h) = surf
            .spec
            .output
            .as_ref()
            .and_then(|output| self.output_sizes.get(output))
            .copied()
            .or(self.output_size)
            .unwrap_or((w, h));
        let margins = surf.spec.margins;
        let anchor = surf.spec.anchor;

        let x = if anchor.contains(Anchor::LEFT) {
            margins.left
        } else if anchor.contains(Anchor::RIGHT) {
            out_w - margins.right - w
        } else {
            (out_w - w) / 2
        };
        let y = if anchor.contains(Anchor::TOP) {
            margins.top
        } else if anchor.contains(Anchor::BOTTOM) {
            out_h - margins.bottom - h
        } else {
            (out_h - h) / 2
        };

        (x as f32, y as f32)
    }

    /// 按 `wl_surface` 找表面下标（合成器给的事件只带 surface 对象）
    fn index_of(&self, surface: &wl_surface::WlSurface) -> Option<usize> {
        self.surfaces.iter().position(|s| s.wl_surface() == surface)
    }

    /// 外壳希望指针长什么样。
    ///
    /// 没有指针焦点（还没 `enter`）时先记下来，等 enter 到了再真正设上去——
    /// `set_cursor` 必须带 enter 的 serial，提前发是协议错误。
    fn set_cursor(&mut self, shape: CursorShape, qh: &QueueHandle<Self>) {
        if self.cursor_shape == shape {
            return;
        }
        self.cursor_shape = shape;
        self.apply_cursor(qh);
    }

    /// 把 `cursor_shape` 落到协议上（同形状只发一次）
    fn apply_cursor(&mut self, qh: &QueueHandle<Self>) {
        let (Some(serial), Some(pointer)) = (self.pointer_serial, self.pointer.as_ref()) else {
            self.cursor_applied = None;
            return;
        };

        let shape = self.cursor_shape;
        if self.cursor_applied == Some(shape) {
            return;
        }

        if self.cursor.is_none() {
            self.cursor = Some(CursorSurface::new(&self.compositor, qh));
        }
        let cursor = self.cursor.as_mut().expect("上面刚建好");

        let entry = match cursor.images.get(&shape) {
            Some(entry) => entry.clone(),
            None => {
                let image: CursorImage = cursor::image(shape);
                let buffer = match cursor.pool.image_buffer(
                    &self.shm,
                    qh,
                    image.width as i32,
                    image.height as i32,
                    &image.bytes,
                ) {
                    Ok(buffer) => buffer,
                    Err(err) => {
                        // 画不出光标也不能把整个外壳拖死：保留上一张，下一帧再试
                        eprintln!("创建光标缓冲失败（{}）：{err}", shape.label());
                        return;
                    }
                };
                let entry = (buffer, image.hotspot);
                cursor.images.insert(shape, entry.clone());
                entry
            }
        };

        let (buffer, hotspot) = entry;

        // 顺序照 winit 的做法：先 attach + damage + commit 光标表面，再 set_cursor
        cursor.surface.attach(Some(&buffer), 0, 0);
        cursor
            .surface
            .damage_buffer(0, 0, cursor::SIZE as i32, cursor::SIZE as i32);
        cursor.surface.commit();
        pointer.set_cursor(serial, Some(&cursor.surface), hotspot.0, hotspot.1);

        self.cursor_applied = Some(shape);
    }

    /// 指针焦点没了：下次 enter 要重新把当前形状设上去
    fn forget_cursor_serial(&mut self) {
        self.pointer_serial = None;
        self.cursor_applied = None;
    }

    /// 从外壳发起一次「拖出去」。
    ///
    /// 四样东西缺一不可：数据设备（座位能力到手后才建）、按下的 serial、
    /// 指针当前所在的表面、以及（可选）一张跟着走的缩略图。前三样任何一样没有
    /// 就只是这一次拖不成，外壳照常跑。
    ///
    /// **`payload` 一次只带一份**：现在的用法全是 `text/uri-list`（拖文件），
    /// 多类型（同时给 png / text）留到真需要时再扩。
    fn start_drag(
        &mut self,
        mimes: &[String],
        payload: Vec<u8>,
        icon: Option<&DragIcon>,
        qh: &QueueHandle<Self>,
    ) -> bool {
        let Some(manager) = self.data_device_manager.as_ref() else {
            eprintln!("[dnd] 发起拖动失败：合成器没有 wl_data_device_manager");
            return false;
        };
        let Some(device) = self.data_device.as_ref() else {
            eprintln!("[dnd] 发起拖动失败：座位还没给 wl_data_device");
            return false;
        };
        let Some(serial) = self.button_serial else {
            eprintln!("[dnd] 发起拖动失败：没有可用的按键 serial");
            return false;
        };
        let Some(surface) = self
            .pointer_surface
            .and_then(|index| self.surfaces.get(index))
            .map(|surf| surf.wl_surface().clone())
        else {
            eprintln!("[dnd] 发起拖动失败：指针不在任何表面上");
            return false;
        };

        // 先存内容：`send_request` 会在事件派发里被调到，那时拿不到形参
        self.drag_payload = payload;
        self.drag_mimes = mimes.to_vec();

        // 上一次拖动的图标如果还在（理论上不会），先清掉再建新的
        self.drag_icon = None;
        self.drag_icon = icon.and_then(|icon| self.build_drag_icon(icon, qh));

        let source =
            manager.create_drag_and_drop_source(qh, mimes.iter().cloned(), DndAction::Copy);
        // 缩略图表面必须在 `start_drag` 之前 attach + commit，否则合成器拿不到内容。
        // 没有图标（或建失败）就传 None，由合成器自己画「拖动中」的反馈。
        let icon_surface = self.drag_icon.as_ref().map(|icon| &icon.surface);
        source.start_drag(device, &surface, icon_surface, serial);

        if std::env::var_os("AQUA_TRACE_PTR").is_some() {
            eprintln!(
                "[dnd] start_drag s={:?} mimes={mimes:?} icon={}",
                self.pointer_surface,
                self.drag_icon.is_some()
            );
        }
        self.drag_source = Some(source);
        true
    }

    /// 把外壳画好的 RGBA 贴到一块独立表面上。
    ///
    /// 像素要转成 wl_shm 的 `ARGB8888`（小端 B,G,R,A、**预乘 alpha**）：
    /// 直接塞直通 alpha 的字节，半透明边缘会发白/发黑。
    fn build_drag_icon(&self, icon: &DragIcon, qh: &QueueHandle<Self>) -> Option<IconSurface> {
        let width = icon.width as i32;
        let height = icon.height as i32;
        let mut bytes = Vec::with_capacity((width * height * 4) as usize);
        for px in icon.rgba.chunks_exact(4) {
            let alpha = px[3] as u32;
            let scale = |channel: u8| ((channel as u32 * alpha + 127) / 255) as u8;
            bytes.extend_from_slice(&[scale(px[2]), scale(px[1]), scale(px[0]), alpha as u8]);
        }

        let mut pool = ShmPool::new();
        let buffer = pool.image_buffer(&self.shm, qh, width, height, &bytes).ok()?;

        let surface = self.compositor.create_surface(qh);
        // 图标是 2x 位图：让合成器缩回逻辑尺寸，而不是按像素 1:1 铺开。
        surface.set_buffer_scale(icon.scale.max(1) as i32);
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, width, height);
        surface.commit();

        Some(IconSurface {
            surface,
            _buffer: buffer,
            _pool: pool,
        })
    }
}

impl SeatHandler for HostState {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat
    }

    fn new_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        match capability {
            Capability::Pointer if self.pointer.is_none() => match self.seat.get_pointer(qh, &seat)
            {
                Ok(pointer) => {
                    // 相对指针必须挂在 wl_pointer 上；晚到也没关系，协议没规定先后
                    self.relative_pointer = self
                        .relative_manager
                        .as_ref()
                        .map(|manager| manager.get_relative_pointer(&pointer, qh, ()));
                    self.pointer = Some(pointer);
                    self.forget_cursor_serial();
                    // 数据设备跟着座位走：`get_data_device` 要求座位已经存在，
                    // 能力事件是第一个能确定「座位真的在」的时机。
                    if self.data_device.is_none() {
                        if let Some(manager) = &self.data_device_manager {
                            self.data_device = Some(manager.get_data_device(qh, &seat));
                        }
                    }
                }
                Err(err) => eprintln!("绑定 wl_pointer 失败: {err}"),
            },
            Capability::Keyboard if self.keyboard.is_none() => {
                match self.seat.get_keyboard(qh, &seat, None) {
                    Ok(keyboard) => self.keyboard = Some(keyboard),
                    Err(err) => eprintln!("绑定 wl_keyboard 失败: {err}"),
                }
            }
            _ => {}
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        match capability {
            Capability::Pointer => {
                self.pointer = None;
                self.forget_cursor_serial();
            }
            Capability::Keyboard => self.keyboard = None,
            _ => {}
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {
        self.pointer = None;
        self.keyboard = None;
        self.forget_cursor_serial();
    }
}

impl PointerHandler for HostState {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        // 合成器只会把事件送给「输入区域命中的最上面那块表面」，
        // 所以这里不用再做命中测试，认人 + 填字段就够了。
        //
        // 滚轮有一个协议层的坑：一次滚动会拆成 `axis`（连续量）和
        // `axis_discrete`（格数）两条事件，SCTK 各翻一条 `PointerEvent`。
        // 如果逐条往下发，一次滚轮会滚两倍。这里**按帧合并**成一条。
        let mut scroll: Option<(usize, f32, f32, ScrollDelta)> = None;

        for event in events {
            let Some(surface) = self.index_of(&event.surface) else {
                continue;
            };
            // 表面内坐标 → 整屏坐标：加这块表面自己的左上角原点上屏位置
            let (origin_x, origin_y) = self.surface_origin(surface);
            let x = event.position.0 as f32 + origin_x;
            let y = event.position.1 as f32 + origin_y;

            // 坐标链诊断：仅在 AQUA_TRACE_PTR 开启时打印。
            if std::env::var_os("AQUA_TRACE_PTR").is_some() {
                match &event.kind {
                    PointerEventKind::Enter { .. }
                    | PointerEventKind::Motion { .. }
                    | PointerEventKind::Press { .. }
                    | PointerEventKind::Release { .. } => {
                        eprintln!(
                            "[ptr] s={surface} local=({:.1},{:.1}) o=({origin_x:.1},{origin_y:.1}) screen=({x:.1},{y:.1}) {:?}",
                            event.position.0, event.position.1, event.kind
                        );
                    }
                    _ => {}
                }
            }

            match &event.kind {
                PointerEventKind::Enter { serial } => {
                    // `set_cursor` 必须带 enter 的 serial：记下来，并把当前形状设上去
                    self.pointer_serial = Some(*serial);
                    self.cursor_applied = None;
                    self.pointer_surface = Some(surface);
                    self.events.push(InputEvent::PointerEnter { surface, x, y });
                    self.apply_cursor(qh);
                }
                PointerEventKind::Leave { .. } => {
                    self.forget_cursor_serial();
                    if self.pointer_surface == Some(surface) {
                        self.pointer_surface = None;
                    }
                    self.events.push(InputEvent::PointerLeave { surface });
                }
                PointerEventKind::Motion { .. } => {
                    self.events.push(InputEvent::PointerMotion { surface, x, y });
                }
                PointerEventKind::Press { button, serial, .. } => {
                    // 拖放要的是「按下」的 serial：松手之后再发起 start_drag 会被
                    // 合成器判成过期 serial（niri 直接忽略并打协议错误）。
                    if MouseButton::from_evdev(*button) == MouseButton::Left {
                        self.button_serial = Some(*serial);
                    }
                    self.events.push(InputEvent::PointerButton {
                        surface,
                        x,
                        y,
                        button: MouseButton::from_evdev(*button),
                        state: ButtonState::Pressed,
                        serial: *serial,
                    });
                }
                PointerEventKind::Release { button, serial, .. } => {
                    self.events.push(InputEvent::PointerButton {
                        surface,
                        x,
                        y,
                        button: MouseButton::from_evdev(*button),
                        state: ButtonState::Released,
                        serial: *serial,
                    });
                }
                PointerEventKind::Axis {
                    horizontal,
                    vertical,
                    ..
                } => {
                    let entry = scroll.get_or_insert((surface, x, y, ScrollDelta::ZERO));
                    entry.1 = x;
                    entry.2 = y;
                    entry.3.pixels.0 += horizontal.absolute as f32;
                    entry.3.pixels.1 += vertical.absolute as f32;
                    entry.3.lines.0 += horizontal.discrete as f32;
                    entry.3.lines.1 += vertical.discrete as f32;
                }
            }
        }

        if let Some((surface, x, y, delta)) = scroll {
            // 只有 `stop` 标志的帧（delta 为空）不发，否则会白滚一次 0
            if !delta.is_empty() {
                self.events.push(InputEvent::PointerAxis {
                    surface,
                    x,
                    y,
                    delta,
                });
            }
        }
    }
}

// ── 跨应用拖放（接收端）────────────────────────────────────────────
//
// 只做「接」这一半：别的应用（Firefox / Nautilus / GTK 程序）把东西拖进我们的
// 层表面时，把数据取出来交给外壳。往外发（从 Finder 拖到别的应用）还要数据源
// 和源端图标表面，是另一条链，本轮没做。
//
// 协议上两个坑：
// - `enter` / `motion` 给的坐标是**表面内**的，和指针事件一样要加表面原点；
// - `leave` / `drop` 连表面（drop 连坐标）都不给，只能靠 `drag_surface` /
//   `drag_pos` 自己记。

/// 单次拖放最多读多少字节。uri-list 只有几 KB；图片可能很大，超过就截断——
/// 宁可存个坏文件，也不要在事件循环里读 100MB。
const MAX_DROP_BYTES: usize = 4 * 1024 * 1024;

/// 数据还没到齐时最多等多久（源端是异步写的，通常几毫秒）
const DROP_READ_WAIT: std::time::Duration = std::time::Duration::from_millis(120);

/// 源端声明的类型里挑一个我们认识的（顺序 = 偏好）。
///
/// `text/uri-list` 是**文件列表**的规范类型，文件管理器 / 浏览器拖文件都用它；
/// 只有 `text/plain` 的源通常是在拖一段字。图片放最后：Finder 也能收图。
pub(crate) fn pick_drop_mime(mimes: &[String]) -> Option<String> {
    const WANT: [&str; 5] = [
        "text/uri-list",
        "text/plain;charset=utf-8",
        "text/plain",
        "image/png",
        "image/jpeg",
    ];
    for want in WANT {
        if mimes.iter().any(|mime| mime.eq_ignore_ascii_case(want)) {
            return Some(want.to_string());
        }
    }
    None
}

/// 把 offer 里的数据读干净。
///
/// **必须非阻塞**：源端可能晚几十毫秒才往 fd 里写，阻塞读会把整个外壳的事件
/// 循环卡在一次拖放上。设 O_NONBLOCK + 短轮询，超过 `DROP_READ_WAIT` 就放弃。
fn read_offer(offer: &DragOffer, mime: &str) -> Option<Vec<u8>> {
    use std::io::Read as _;
    use std::os::fd::AsRawFd as _;

    let mut pipe = offer.receive(mime.to_string()).ok()?;
    let fd = pipe.as_raw_fd();
    // SAFETY: fd 属于刚创建的管道读端、一定有效；F_GETFL / F_SETFL 只改状态标志。
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }

    let started = std::time::Instant::now();
    let mut out = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        match pipe.read(&mut buf) {
            Ok(0) => break, // EOF：源端写完关掉了
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                if out.len() >= MAX_DROP_BYTES {
                    out.truncate(MAX_DROP_BYTES);
                    break;
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                if started.elapsed() > DROP_READ_WAIT {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    Some(out)
}

impl DataDeviceHandler for HostState {
    fn enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        data_device: &wl_data_device::WlDataDevice,
        x: f64,
        y: f64,
        wl_surface: &wl_surface::WlSurface,
    ) {
        let Some(index) = self.index_of(wl_surface) else {
            return;
        };
        let (origin_x, origin_y) = self.surface_origin(index);
        self.drag_surface = Some(index);
        self.drop_pos = Some((x as f32 + origin_x, y as f32 + origin_y));

        let mimes = data_device
            .data::<DataDeviceData>()
            .and_then(|data| data.drag_offer())
            .map(|offer| {
                // 顺手把「我们收这个」告诉源端：v3 里 accept 决定源端会不会
                // 在松手时真的把数据写过来，不 accept 的拖动在 GTK 源上是灰的。
                if let Some(mime) = offer.with_mime_types(|mimes| pick_drop_mime(mimes)) {
                    offer.accept_mime_type(offer.serial, Some(mime));
                }
                offer.with_mime_types(|mimes| mimes.to_vec())
            })
            .unwrap_or_default();

        if std::env::var_os("AQUA_TRACE_PTR").is_some() {
            eprintln!("[dnd] enter s={index} mimes={mimes:?}");
        }
        self.events.push(InputEvent::DragEnter {
            surface: index,
            x: x as f32 + origin_x,
            y: y as f32 + origin_y,
            mimes,
        });
    }

    fn leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _data_device: &wl_data_device::WlDataDevice,
    ) {
        if let Some(index) = self.drag_surface.take() {
            self.events.push(InputEvent::DragLeave { surface: index });
        }
    }

    fn motion(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _data_device: &wl_data_device::WlDataDevice,
        x: f64,
        y: f64,
    ) {
        let Some(index) = self.drag_surface else {
            return;
        };
        let (origin_x, origin_y) = self.surface_origin(index);
        self.drop_pos = Some((x as f32 + origin_x, y as f32 + origin_y));
        self.events.push(InputEvent::DragMotion {
            surface: index,
            x: x as f32 + origin_x,
            y: y as f32 + origin_y,
        });
    }

    fn selection(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _data_device: &wl_data_device::WlDataDevice,
    ) {
        // 剪贴板不走这里：外壳的复制粘贴走 aqua-bridge（文本）与文件剪贴板。
    }

    fn drop_performed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        data_device: &wl_data_device::WlDataDevice,
    ) {
        let Some(index) = self.drag_surface.take() else {
            return;
        };
        let Some(offer) = data_device
            .data::<DataDeviceData>()
            .and_then(|data| data.drag_offer())
        else {
            return;
        };
        let Some(mime) = offer.with_mime_types(|mimes| pick_drop_mime(mimes)) else {
            // 没有我们认识的类型：按协议回一个 cancel，让源端知道没落地。
            offer.destroy();
            return;
        };
        let Some(data) = read_offer(&offer, &mime) else {
            offer.destroy();
            return;
        };

        // 松手坐标用最近一次 motion 的（协议里 drop 不带坐标）。落点只用来
        // 决定"丢给哪个窗口"，不需要精确到像素。
        let (x, y) = self
            .drop_pos
            .unwrap_or_else(|| self.surface_origin(index));

        if std::env::var_os("AQUA_TRACE_PTR").is_some() {
            eprintln!("[dnd] drop s={index} mime={mime} bytes={}", data.len());
        }

        offer.finish();
        offer.destroy();

        self.events.push(InputEvent::Drop {
            surface: index,
            x,
            y,
            mime,
            data,
        });
    }
}

// `delegate_data_device!` 会把 `wl_data_source` 一起注册（复制粘贴的来源端），
// 所以 `DataSourceHandler` 也必须实现。发送侧（Finder 往外拖文件）就走这里：
// 内容在 `start_drag` 里先存进 `drag_payload`，合成器来要时按 mime 写进管道。
impl DataSourceHandler for HostState {
    fn accept_mime(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _source: &wl_data_source::WlDataSource,
        mime: Option<String>,
    ) {
        if std::env::var_os("AQUA_TRACE_PTR").is_some() {
            eprintln!("[dnd] 对端接受类型 {mime:?}");
        }
    }

    fn send_request(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _source: &wl_data_source::WlDataSource,
        mime: String,
        fd: WritePipe,
    ) {
        use std::io::Write as _;

        let mut pipe = fd;
        let known = self
            .drag_mimes
            .iter()
            .any(|ours| ours.eq_ignore_ascii_case(&mime));
        if known {
            // 管道写是阻塞的，但内容只有几 KB（uri-list），一次写完就返回
            if let Err(err) = pipe.write_all(&self.drag_payload) {
                eprintln!("[dnd] 写管道失败（{mime}）：{err}");
            } else if let Err(err) = pipe.flush() {
                eprintln!("[dnd] 刷管道失败（{mime}）：{err}");
            }
        } else {
            eprintln!("[dnd] 对端要了没声明的类型：{mime}");
        }
        // `pipe` 在这里 drop → 写端关闭，对端读到 EOF
    }

    fn cancelled(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _source: &wl_data_source::WlDataSource,
    ) {
        // 拖动被取消（按 Esc / 松在没人收的地方）：数据源到此为止
        self.drag_source = None;
        self.drag_payload.clear();
        self.drag_mimes.clear();
        self.drag_icon = None;
    }

    fn dnd_dropped(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _source: &wl_data_source::WlDataSource,
    ) {
        // 落地了，但对方可能还要读数据：这里不能销毁，等 `dnd_finished`
    }

    fn dnd_finished(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _source: &wl_data_source::WlDataSource,
    ) {
        self.drag_source = None;
        self.drag_payload.clear();
        self.drag_mimes.clear();
        self.drag_icon = None;
    }

    fn action(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _source: &wl_data_source::WlDataSource,
        _action: DndAction,
    ) {
        // 只声明了 copy，合成器选什么动作都不影响我们（不改源文件）
    }
}

impl DataOfferHandler for HostState {
    fn source_actions(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        offer: &mut DragOffer,
        _actions: DndAction,
    ) {
        // 只声明「复制」：拖进桌面的东西不该被源端当成 move 删掉。
        offer.set_actions(DndAction::Copy, DndAction::Copy);
    }

    fn selected_action(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _offer: &mut DragOffer,
        _action: DndAction,
    ) {
        // 合成器选定动作后才知道是复制还是移动；我们只支持复制，忽略即可。
    }
}

impl KeyboardHandler for HostState {
    fn enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        _serial: u32,
        _raw: &[u32],
        _keysyms: &[Keysym],
    ) {
        if let Some(surface) = self.index_of(surface) {
            self.focus = Some(surface);
            self.events.push(InputEvent::FocusEnter { surface });
        }
    }

    fn leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        _serial: u32,
    ) {
        // 同一个 seat 可能连着多个键盘设备，leave 会重复报；只认真正持有焦点的那次
        if let Some(surface) = self.index_of(surface) {
            if self.focus == Some(surface) {
                self.focus = None;
                self.events.push(InputEvent::FocusLeave { surface });
            }
        }
    }

    fn press_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        self.push_key(event, ButtonState::Pressed);
    }

    fn release_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        self.push_key(event, ButtonState::Released);
    }

    fn update_modifiers(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        modifiers: SctkModifiers,
        _layout: u32,
    ) {
        self.modifiers = Modifiers {
            shift: modifiers.shift,
            ctrl: modifiers.ctrl,
            alt: modifiers.alt,
            logo: modifiers.logo,
            caps_lock: modifiers.caps_lock,
            num_lock: modifiers.num_lock,
        };
        self.events.push(InputEvent::ModifiersChanged {
            modifiers: self.modifiers,
        });
    }
}

impl HostState {
    fn push_key(&mut self, event: KeyEvent, state: ButtonState) {
        // 按键事件本身不带 surface（键盘焦点是 seat 级的），
        // 谁有焦点就算谁的：这里用「最后一块拿到 FocusEnter 的表面」兜底，
        // 精确归属由上层用它自己的焦点状态判断。
        let Some(surface) = self.focused_surface() else {
            return;
        };
        self.events.push(InputEvent::Key {
            surface,
            code: event.raw_code,
            keysym: event.keysym.raw(),
            text: event.utf8,
            state,
            modifiers: self.modifiers,
        });
    }

    /// 键盘焦点当前在哪块表面上（没有就是 None）
    fn focused_surface(&self) -> Option<usize> {
        self.focus
    }
}

fn sctk_layer(layer: Layer) -> SctkLayer {
    match layer {
        Layer::Background => SctkLayer::Background,
        Layer::Bottom => SctkLayer::Bottom,
        Layer::Top => SctkLayer::Top,
        Layer::Overlay => SctkLayer::Overlay,
    }
}

fn sctk_anchor(spec: &SurfaceSpec) -> smithay_client_toolkit::shell::wlr_layer::Anchor {
    use smithay_client_toolkit::shell::wlr_layer::Anchor as SctkAnchor;

    // 我们自己的位集与协议位序一致（top=1,bottom=2,left=4,right=8），直接搬
    SctkAnchor::from_bits_truncate(u32::from(spec.anchor.bits()))
}

fn sctk_keyboard(mode: KeyboardInteractivity) -> SctkKeyboard {
    match mode {
        KeyboardInteractivity::None => SctkKeyboard::None,
        KeyboardInteractivity::OnDemand => SctkKeyboard::OnDemand,
        KeyboardInteractivity::Exclusive => SctkKeyboard::Exclusive,
    }
}

// ── SCTK 的 dispatch 接线 ──────────────────────────────────────────

impl ProvidesRegistryState for HostState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }

    registry_handlers![OutputState, SeatState];
}

impl CompositorHandler for HostState {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_factor: i32,
    ) {
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
        // 合成器把这一帧显示出来了。`on_callback` 顺手清掉 pending，
        // 也告诉我们「等 callback 期间有没有人又想要一帧」。
        if let Some(index) = self.surfaces.iter().position(|s| s.wl_surface() == surface) {
            self.surfaces[index].clock.on_callback();
        }
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
        // 坑 6：按输出跟踪，离开最后一块输出就停画
        if let Some(index) = self.surfaces.iter().position(|s| s.wl_surface() == surface) {
            self.run_reactions(index, SurfaceEvent::OutputEnter);
        }
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
        if let Some(index) = self.surfaces.iter().position(|s| s.wl_surface() == surface) {
            self.run_reactions(index, SurfaceEvent::OutputLeave);
        }
    }
}

impl OutputHandler for HostState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }
}

impl LayerShellHandler for HostState {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, layer: &LayerSurface) {
        if let Some(index) = self
            .surfaces
            .iter()
            .position(|s| s.layer() == Some(layer))
        {
            self.run_reactions(index, SurfaceEvent::CloseRequested);
        }
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        serial: u32,
    ) {
        let Some(index) = self
            .surfaces
            .iter()
            .position(|s| s.layer() == Some(layer))
        else {
            return;
        };

        // 合成器给 0 表示「这个方向你自己定」，回落到规格里的尺寸
        let fallback = self.surfaces[index].spec.size.unwrap_or((0, 0));
        let width = if configure.new_size.0 == 0 {
            fallback.0
        } else {
            configure.new_size.0
        };
        let height = if configure.new_size.1 == 0 {
            fallback.1
        } else {
            configure.new_size.1
        };

        self.run_reactions(
            index,
            SurfaceEvent::Configure {
                serial,
                width,
                height,
            },
        );
    }
}

impl SessionLockHandler for HostState {
    fn locked(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _session_lock: SessionLock,
    ) {
        // 申请之后、locked 之前外壳就解锁了（用户手快 / 屏幕热插拔）：
        // 立刻把锁还回去，别把整块输出留在「锁着但没有锁表面」的黑屏上。
        if self.lock_phase == LockPhase::Idle {
            if let Some(lock) = &self.session_lock {
                lock.unlock();
            }
            self.session_lock = None;
            return;
        }
        if self.lock_phase != LockPhase::Requested {
            return;
        }
        self.lock_phase = LockPhase::Locked;

        // 锁表面在 `lock` 之后就已经建好了；这里只兜底处理「建的时候还没有
        // 输出 / 输出后来才出现」的表面。
        if !self
            .surfaces
            .iter()
            .any(|surface| surface.spec.namespace == "aqua-session")
        {
            if let Some(lock) = &self.session_lock {
                lock.unlock();
            }
            self.session_lock = None;
            self.lock_phase = LockPhase::Idle;
            return;
        }
        let pending: Vec<usize> = self
            .surfaces
            .iter()
            .enumerate()
            .filter(|(_, surface)| {
                surface.spec.namespace == "aqua-session"
                    && matches!(&surface.role, SurfaceRole::Pending(_))
            })
            .map(|(index, _)| index)
            .collect();
        for index in pending {
            self.attach_lock_surface(index, qh);
        }
    }

    fn finished(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _session_lock: SessionLock,
    ) {
        let rejected = self.lock_phase == LockPhase::Requested;
        self.session_lock = None;

        if !rejected {
            self.lock_phase = LockPhase::Idle;
            return;
        }

        // 申请被拒（通常是另一个客户端正占着锁）：退回 layer 表面。
        // 锁屏宁可「不是协议级」，也不能因为协议失败把桌面裸在外面。
        eprintln!("ext-session-lock 申请被拒：锁屏回退到 layer 表面");
        self.lock_phase = LockPhase::Unavailable;
        let session: Vec<usize> = self
            .surfaces
            .iter()
            .enumerate()
            .filter(|(_, surface)| surface.spec.namespace == "aqua-session")
            .map(|(index, _)| index)
            .collect();
        for index in session {
            let spec = self.surfaces[index].spec.clone();
            let fresh = self.build(spec, qh);
            self.surfaces[index] = fresh;
        }
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: SessionLockSurface,
        configure: SessionLockSurfaceConfigure,
        serial: u32,
    ) {
        let Some(index) = self
            .surfaces
            .iter()
            .position(|managed| managed.wl_surface() == surface.wl_surface())
        else {
            return;
        };
        let (width, height) = configure.new_size;
        self.run_reactions(
            index,
            SurfaceEvent::Configure {
                serial,
                width,
                height,
            },
        );
    }
}

impl ShmHandler for HostState {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

// ── 相对指针（拖窗口用的原始位移）──────────────────────────────────

impl wayland_client::Dispatch<ZwpRelativePointerManagerV1, ()> for HostState {
    fn event(
        _state: &mut Self,
        _proxy: &ZwpRelativePointerManagerV1,
        _event: <ZwpRelativePointerManagerV1 as wayland_client::Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        // 管理器本身没有事件
    }
}

impl wayland_client::Dispatch<ZwpRelativePointerV1, ()> for HostState {
    fn event(
        state: &mut Self,
        _proxy: &ZwpRelativePointerV1,
        event: zwp_relative_pointer_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let zwp_relative_pointer_v1::Event::RelativeMotion { dx, dy, .. } = event else {
            return;
        };

        if std::env::var_os("AQUA_TRACE_PTR").is_some() {
            eprintln!("[rel] d=({dx:.2},{dy:.2})");
        }
        state.events.push(InputEvent::PointerMotionRelative {
            dx: dx as f32,
            dy: dy as f32,
        });
    }
}

impl wayland_client::Dispatch<ZwpTextInputManagerV3, ()> for HostState {
    fn event(
        _state: &mut Self,
        _proxy: &ZwpTextInputManagerV3,
        _event: <ZwpTextInputManagerV3 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl wayland_client::Dispatch<ZwpTextInputV3, ()> for HostState {
    fn event(
        state: &mut Self,
        proxy: &ZwpTextInputV3,
        event: <ZwpTextInputV3 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        state.text_input_event(proxy, event);
    }
}

// ── 分数缩放 ─────────────────────────────────────────────
//
// 合成器在表面进入输出、或输出缩放改变时发 `preferred_scale`（单位 1/120）。
// 这里只更新记账 + 让缓冲尺寸变掉；真正重画由引擎的 `resized` 发现尺寸变化
// 后补一帧——不要在事件回调里直接调 paint（会重入事件派发）。

impl wayland_client::Dispatch<WpFractionalScaleV1, ()> for HostState {
    fn event(
        state: &mut Self,
        proxy: &WpFractionalScaleV1,
        event: <WpFractionalScaleV1 as Proxy>::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let wp_fractional_scale_v1::Event::PreferredScale { scale } = event else {
            return;
        };
        let Some(index) = state
            .surfaces
            .iter()
            .position(|surf| surf.fractional.as_ref() == Some(proxy))
        else {
            return;
        };
        let factor = crate::spec::scale_factor(scale);
        if (state.surfaces[index].scale - factor).abs() < f32::EPSILON {
            return;
        }
        if std::env::var_os("AQUA_TRACE_SCALE").is_some() {
            eprintln!(
                "[scale] 表面 {index} 改按 {factor}x 渲染（preferred={scale}/120）"
            );
        }
        state.surfaces[index].scale = factor;
    }
}

wayland_client::delegate_noop!(HostState: ignore WpFractionalScaleManagerV1);
wayland_client::delegate_noop!(HostState: ignore WpViewporter);
wayland_client::delegate_noop!(HostState: ignore WpViewport);

delegate_registry!(HostState);
delegate_compositor!(HostState);
delegate_output!(HostState);
delegate_shm!(HostState);
delegate_layer!(HostState);
delegate_seat!(HostState);
delegate_session_lock!(HostState);
delegate_data_device!(HostState);
delegate_pointer!(HostState);
delegate_keyboard!(HostState);

// 快捷键抑制协议没有事件；`ignore` 版本即使服务器多发也不会 panic。
wayland_client::delegate_noop!(HostState: ignore ZwpKeyboardShortcutsInhibitManagerV1);
wayland_client::delegate_noop!(HostState: ignore ZwpKeyboardShortcutsInhibitorV1);
