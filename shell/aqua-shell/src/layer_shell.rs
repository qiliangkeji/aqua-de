//! 真机外壳：wayland 那一半——`Engine` 的 [`Driver`] 实现 + 主循环。
//!
//! 命令怎么翻成调用、什么时候不画，都在 `engine.rs` 里（平台中立、有测试）；
//! 这里只做协议调用和事件循环：
//!
//! 1. `wait(16ms)` 等事件，好让菜单栏的时钟照走（`LayerHost::wait`）；
//! 2. `dispatch` 之后把输入喂进 `Engine`，命令立刻执行；
//! 3. configure 之后尺寸变了，按新尺寸补帧（`Engine::resized`）；
//! 4. 一秒一次 `Message::Tick`。
//!
//! 每块表面 configure 后的 `buffer_size()` 必须等于 `rect.pixel_size()`；贴边时
//! 还要确认 Dock / 通知的 margin 没有被合成器吃掉。

// 只要是有 wayland + POSIX 的 Unix 就走这条真机路径：Linux 与 FreeBSD 共用。
// 这条门控是关键 —— 放宽之前 FreeBSD 会掉进 Windows 的单窗口预览壳。
#![cfg(unix)]

use std::error::Error;
use std::time::{Duration, Instant};

use aqua_layer::wayland::LayerHost;
use aqua_layer::{Canvas, CursorShape, InputRegion, KeyboardInteractivity, SurfaceSpec};

use crate::app::{App, Message};
use crate::engine::{Driver, Engine};

/// 一次事件等待的上限：16ms ≈ 60Hz
const WAIT_MS: i32 = 16;

/// 跑起来，直到 wayland 断开
pub fn run(app: App) -> Result<(), Box<dyn Error>> {
    let mut driver = WaylandDriver::connect()?;
    let mut engine = Engine::new(app);
    let mut last_tick = Instant::now();

    // 拖拽坐标：合成器给了 `zwp_relative_pointer_v1` 就**一开始**走原始增量。
    // 现在两头都补上了：niri 的绝对路径补发 `relative_motion`（见
    // `on_pointer_motion_absolute`），外壳这边按能力先打开；`Shell::input` 里还有
    // 一条 200ms 的看门狗，真遇到「声明了却不发」的合成器会自己回落到绝对坐标。
    let trace_ptr = crate::trace::ptr();
    {
        driver.host.roundtrip()?;
        let relative = driver.host.has_relative_pointer();
        engine.shell_mut().set_relative_pointer(relative);
        if relative && trace_ptr {
            eprintln!("[ok] 合成器支持相对指针：拖拽走原始增量");
        }
    }

    engine.sync(&mut driver)?;
    driver.host.flush()?;

    // niri 侧状态（概览/键盘布局/输出）。不在 niri 会话里就是 None，
    // 外壳照常跑——合成器不是硬依赖。
    let mut niri = aqua_niri::spawn();
    let mut niri_retry = Instant::now();
    if let Some(handle) = &niri {
        // 反向通道：电源菜单的「睡眠」关显示器、锁屏前冻一帧都走这里。
        engine
            .shell_mut()
            .app
            .set_niri_commands(handle.command_sender());
        eprintln!("[ok] aqua-niri 已接上（概览 / 键盘布局 / 输出 / 电源命令）");
    } else {
        eprintln!("[niri] IPC socket 还没出现，先按单屏跑；稍后自动重试");
    }

    // 服务层（W4）：音量 / 亮度 / 网络 / 电池 / 媒体。
    //
    // --shot 必须传 daemons: false：托盘、通知、polkit 都是进程级单例，
    // 抓图进程去抢注会把正在跑的桌面顶掉。
    let shot = std::env::args().any(|arg| arg == "--shot");
    let bridge = aqua_bridge::spawn(aqua_bridge::Options { daemons: !shot });
    if let Some(handle) = &bridge {
        engine
            .shell_mut()
            .app
            .set_bridge_commands(handle.command_sender());
        eprintln!("[ok] aqua-bridge 已接上（音量 / 亮度 / 网络 / 电池 / 媒体）");
    } else {
        eprintln!("[bridge] 服务层没起来，控制中心按设计稿的静态值跑");
    }

    // 进程外控制通道：`aqua-shell --cmd lock|spotlight|...`。
    // 只有真的桌面实例才起；`--shot` 前面已经 return，不会走到这里。
    let ipc = crate::ipc::serve();

    loop {
        // ⓪'' 控制通道（niri binds / 终端脚本）→ Message::Ipc
        if let Some(rx) = &ipc {
            let mut lines = Vec::new();
            while let Ok((line, reply)) = rx.try_recv() {
                lines.push(Message::IpcRequest(line, reply));
            }
            if !lines.is_empty() {
                engine.tick(&mut driver, lines)?;
            }
        }

        // ⓪' 服务层事件（只发变化，安静时一条都没有）→ 投影 → 重画
        if let Some(handle) = &bridge {
            let mut events = Vec::new();
            while let Some(event) = handle.try_recv() {
                events.push(Message::Bridge(event));
            }
            if !events.is_empty() {
                engine.tick(&mut driver, events)?;
            }
        }

        // ⓪'' 后台任务（目录扫描等）→ 套用结果 → 重画
        //
        // Wayland 这条路径没有 iced 运行时，`Task` 是空的，所以后台活由
        // `jobs` 的 mpsc 队列回到这里；一圈最多 16ms，用户感觉不到。
        let mut finished = Vec::new();
        while let Some(job) = crate::jobs::try_recv() {
            finished.push(Message::Job(job));
        }
        if !finished.is_empty() {
            engine.tick(&mut driver, finished)?;
        }

        // ⓪ niri 事件（概览开合、键盘布局、输出轮询）→ 状态快照 → 重画
        //
        // 启动时 socket 可能还没建好，每 500ms 补一次；接上后 `Connected`
        // 会带输出表下来，`Shell::sync` 会把按兜底尺寸建的菜单栏/Dock
        // 拆掉重建到真实输出上。
        if niri.is_none() && niri_retry.elapsed() >= Duration::from_millis(500) {
            niri_retry = Instant::now();
            if let Some(handle) = aqua_niri::spawn() {
                engine
                    .shell_mut()
                    .app
                    .set_niri_commands(handle.command_sender());
                eprintln!("[ok] aqua-niri 已接上（启动后补连）");
                niri = Some(handle);
            }
        }
        if let Some(handle) = &niri {
            let mut events = Vec::new();
            while let Some(event) = handle.try_recv() {
                events.push(Message::Niri(event));
            }
            if !events.is_empty() {
                engine.tick(&mut driver, events)?;
            }
        }

        // ① 等事件（有输入立刻来，最多 16ms）
        if driver.host.wait(WAIT_MS)? {
            driver.host.dispatch()?;
        }
        driver.host.dispatch_pending()?;

        // 指针（以及相对指针）是在 dispatch 里才建起来的。
        // 这里**不再**因为「有相对指针对象」就切模式：niri 声明了但不发事件，
        // 切过去等于把拖拽废掉。模式升级交给 `Shell::input` 按真实事件决定。

        // ② 输入 → Shell → 命令
        //
        // 一次 dispatch 里可能排着十几条 motion。先开一批、把 Paint 记账，
        // 等这一批全部喂完再按最终状态画：中间状态一帧都不用画。
        engine.begin_batch();
        while let Some(event) = driver.host.poll_event() {
            // 拖拽排查：把原始输入打出来（AQUA_TRACE_PTR=1 或 /tmp/aqua-trace-ptr 才打）
            if trace_ptr {
                eprintln!("[ev] {event:?}");
            }
            engine.input(&mut driver, &event)?;
        }
        // 队列排空 = 这一批 motion 都看完了，表面只在这里挪一次；挪完
        // `end_batch` 内部会 `resync`（等合成器吃掉这一步 + 丢掉旧参照系的 motion）。
        //
        // 拖真实窗口的标题栏不吃这条路径：那块表面由 niri 的窗口几何驱动，
        // 拖拽期间合成器根本不会挪它（抓在指针里），所以标题栏的拖拽换算
        // 走的是**表面内坐标**，跟这里挪不挪没关系（见 `foreign::Drag`）。
        let _moved = engine.end_batch(&mut driver)?;

        // ③ configure 之后尺寸变了：补帧
        for kind in engine.resized(&driver) {
            engine.paint(&mut driver, kind)?;
        }

        // ④ 时钟：一秒一次，只重画菜单栏
        if last_tick.elapsed() >= Duration::from_secs(1) {
            last_tick = Instant::now();
            engine.tick(&mut driver, [Message::Tick])?;
        }

        // ⑤ Dock 放大动画：Windows 上靠 `App::subscription` 开 60fps 订阅，
        //    真机这条路径根本没有 iced 运行时（自己跑 wayland 循环），
        //    所以在这里补一条同样的规则——只在动的时候推一帧，停下来就一条不发。
        //    `host.wait(16)` 已经把一圈压到 16ms 以内，等于 60Hz 的节拍。
        if engine.shell().app.dock_anim.moving() {
            engine.tick(&mut driver, [Message::DockAnimTick])?;
        }

        // ⑤b Dock 应用名气泡的等待：有候选就每帧问一次，到点自己把气泡放出来
        if engine.shell().app.dock_bubble_pending() {
            engine.tick(&mut driver, [Message::DockBubbleTick])?;
        }

        //    **这条不能漏**，后果比「没有动画」严重得多：
        //    · 新窗口停在 `Anim::opening()` 的起始帧（内容比模型低 16px，且永远
        //      不动），于是按画面点红绿灯，实际命中的是下方 16px 处的标题栏 →
        //      变成拖拽：窗口一跳、焦点跑掉、灯变灰，就是不关窗。
        //    · 关窗停在 `Anim::close()` 的第一帧（上移 ~14px 的半透明残影），
        //      `finished()` 永远为假，`retain` 永远不删——窗口「冻结」在屏上。
        if engine
            .shell()
            .app
            .windows
            .iter()
            .any(|model| model.anim.moving())
        {
            engine.tick(&mut driver, [Message::WindowAnimTick])?;
        }

        driver.host.flush()?;
    }
}

/// `LayerHost` 的薄包装：把 `Engine` 的五件事转成协议调用
struct WaylandDriver {
    host: LayerHost,
}

impl WaylandDriver {
    fn connect() -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            host: LayerHost::connect()?,
        })
    }
}

impl Driver for WaylandDriver {
    fn create(&mut self, spec: SurfaceSpec) -> usize {
        self.host.create(spec)
    }

    fn relayout(&mut self, index: usize, spec: SurfaceSpec) {
        self.host.apply_layout(index, spec);
    }

    fn keyboard(&mut self, index: usize, mode: KeyboardInteractivity) {
        self.host.set_keyboard_interactivity(index, mode);
    }

    fn destroy(&mut self, index: usize) {
        self.host.destroy(index);
    }

    fn cursor(&mut self, shape: CursorShape) {
        self.host.set_cursor(shape);
    }

    fn start_drag(
        &mut self,
        mimes: &[String],
        payload: Vec<u8>,
        icon: Option<&crate::drag_icon::Icon>,
    ) {
        // 后端只认「宽高 + 倍率 + 像素」；尺寸不合法时当作没有图标——
        // 一张缩略图不该把整次拖动取消掉。
        let icon = icon.and_then(|icon| {
            aqua_layer::wayland::DragIcon::new(
                icon.width,
                icon.height,
                icon.scale,
                icon.rgba.clone(),
            )
        });
        if !self.host.start_drag(mimes, payload, icon.as_ref()) {
            // 发不出去（没有数据设备 / 没有按键 serial）只影响这一次拖动，
            // 不该把整个外壳带走：记一行日志，剩下的交给用户再拖一次。
            eprintln!("[dnd] 这次拖动没发出去");
        }
    }

    fn set_ime(&mut self, index: usize, enabled: bool, cursor: Option<aqua_layer::Rect>) {
        self.host.set_ime(index, enabled, cursor);
    }

    fn resync(&mut self) {
        // 失败也不能把拖拽卡死：宁可这一帧用旧参照系，也别整条循环退出。
        if let Err(err) = self.host.resync_pointer() {
            eprintln!("[ptr] 拖拽对齐失败（{err}），这一批继续用旧原点");
        }
    }

    fn origin(&self, index: usize) -> (f32, f32) {
        self.host.surface_origin(index)
    }

    fn size(&self, index: usize) -> Option<(i32, i32)> {
        self.host.surfaces().get(index).map(|s| s.buffer_size())
    }

    fn scale(&self, index: usize) -> f32 {
        self.host.scale(index)
    }

    fn paint(
        &mut self,
        index: usize,
        canvas: &Canvas<'_>,
        input: &InputRegion,
    ) -> Result<(), Box<dyn Error>> {
        // 返回值里的缓冲区信息这里用不到。
        // 两块缓冲都被合成器占着只是「这一帧先别画」，不是致命错误：
        // 拖窗口 / 缩放时事件密度高，丢掉一帧远好过整个桌面退出。
        // 尺寸不符同理：configure 刚变、这一帧还是旧尺寸，丢掉等下一帧。
        match self.host.paint(index, canvas, input) {
            Ok(_) => Ok(()),
            Err(aqua_layer::PaintError::NoFreeBuffer)
            | Err(aqua_layer::PaintError::SizeMismatch { .. }) => Ok(()),
            Err(err) => Err(err.into()),
        }
    }
}
