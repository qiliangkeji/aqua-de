//! 命令执行器：把 `Shell` 吐出的 [`Command`] 落到一块「表面后端」上。
//!
//! 这一层是**平台中立**的——它只认五件事：建表面、挪表面、改键盘模式、销毁、画一帧。
//! 真正碰 wayland 的是 [`Driver`] 的实现（见 `layer_shell.rs`，Linux-only）。
//!
//! 这么切的好处很具体：命令 → 调用的翻译、「configure 之前不画」「壁纸不吃输入」
//! 这些容易出错的地方，都能在 Windows 上用假后端测到；Linux 那边只剩协议调用。

use std::collections::HashMap;
use std::error::Error;

use aqua_layer::{
    Canvas, CursorShape, InputEvent, InputRegion, KeyboardInteractivity, PixelFormat, SurfaceSpec,
};

use crate::app::{App, Message};
use crate::shell::{Command, Shell};
use crate::surfaces::Kind;

/// 表面后端：Linux 上是 `LayerHost`，测试里是记账用的假后端
pub trait Driver {
    /// 建一块表面，返回它的下标
    fn create(&mut self, spec: SurfaceSpec) -> usize;
    /// 改锚点 / 尺寸 / margin（窗口拖拽、缩放走这里，不重建）
    fn relayout(&mut self, index: usize, spec: SurfaceSpec);
    /// 改键盘交互三态（内部要 unmap → 改 → map）
    fn keyboard(&mut self, index: usize, mode: KeyboardInteractivity);
    fn destroy(&mut self, index: usize);
    /// 换指针形状
    fn cursor(&mut self, shape: CursorShape);
    /// 只改输入区域（内容框）。拖动/置前后表面不一定重画，区域必须单独同步，
    /// 否则投影那圈透明像素会继续吃点击。默认空实现：测试用假后端不关心。
    fn set_input(&mut self, _index: usize, _input: &InputRegion) {}
    /// 输入法开关 + 候选框位置（表面内逻辑坐标）。默认空实现，Windows/测试无感。
    fn set_ime(&mut self, _index: usize, _enabled: bool, _cursor: Option<aqua_layer::Rect>) {}
    /// 从外壳往外拖一份数据（跨应用拖放的发送侧）。
    ///
    /// `mimes` 是能提供的类型，`payload` 是对应的完整内容，`icon` 是跟着指针
    /// 的缩略图（`None` 就让合成器自己反馈）。默认空实现：Windows / 假后端
    /// 没有别的东西可拖给，静默丢掉即可。
    fn start_drag(
        &mut self,
        _mimes: &[String],
        _payload: Vec<u8>,
        _icon: Option<&crate::drag_icon::Icon>,
    ) {
    }
    /// 表面刚挪过：让后端把这一步落到合成器上，并把参照系过期的指针事件清掉。
    ///
    /// 只有真机会滞后（`set_margin` 是请求，合成器下一轮才排版）。Windows 的
    /// winit 后端坐标是现算的，默认空实现就够。
    fn resync(&mut self) {}
    /// 表面在输出上的真实左上角。合成器可能按锚点重新居中，和场景算出的
    /// `rect.x/y`（按设计视口）不一定相等；输入坐标要按真实原点减。
    fn origin(&self, index: usize) -> (f32, f32);
    /// 当前缓冲尺寸；`None` 或非正数 = 还没 configure 完，先别画
    fn size(&self, index: usize) -> Option<(i32, i32)>;
    /// 这块表面当前该按几倍渲染（高分屏 = 2.0 / 1.5）。默认 1x。
    fn scale(&self, index: usize) -> f32 {
        let _ = index;
        1.0
    }
    fn paint(
        &mut self,
        index: usize,
        canvas: &Canvas<'_>,
        input: &InputRegion,
    ) -> Result<(), Box<dyn Error>>;
}

/// 外壳本体 + 表面记账
pub struct Engine {
    shell: Shell,
    /// kind ↔ 后端下标
    indices: Vec<(Kind, usize)>,
    /// 上次画成多大（configure 之后尺寸会变）
    painted: Vec<(usize, (i32, i32))>,
    /// 每块表面**要求的**尺寸（`SurfaceSpec::size`）。拖窗口只改 margin，
    /// 这一项不变 → 不需要重画；缩放改尺寸 → 这一项变了，才补一帧。
    wanted: Vec<(usize, Option<(u32, u32)>)>,
    /// 已经下发给后端的输入区域（表面内坐标），用来避免重复 commit
    inputs: Vec<(usize, (i32, i32, i32, i32))>,
    scratch: HashMap<Kind, Vec<u8>>,
    /// 正在拖拽/缩放的那块窗口：这一批事件里先不动它，等队列排空再一起提交。
    ///
    /// 原因见 `layer_shell.rs`：surface 一挪，合成器给后续 motion 的表面内坐标
    /// 就换了参照系；如果在事件之间提交，排队中的旧坐标会被套上新原点，
    /// 拖拽就会自己放大、越拖越偏（现场：拖 +100 结果跑到 -200）。
    pending_move: Option<(Kind, SurfaceSpec)>,
    /// 和 `pending_move` 一起攒着的重画请求（同 kind 只留一条）
    pending_paint: Vec<Kind>,
    /// 正在收一批输入事件：`Paint` 先记账，等这一批指针/键盘都喂完再画一次。
    ///
    /// 真机上一帧里可能排着十几条 motion（触摸板尤其明显）。以前每条 motion
    /// 都当场重画，画的还是中间状态，后一条到了再重画一遍；渲染慢的时候
    /// 消息队列直接越积越长，手感就是「指针拖影、点不中」。
    coalesce: bool,
    /// 正在冲刷攒下的命令：这时候不要再往队列里塞
    flushing: bool,
    /// 画崩过的表面：这只表面先歇两秒再试，免得每帧 panic 一次把 CPU 和日志打满。
    /// （一个应用画挂了不该带走整张桌面——外壳是单进程。）
    panicked: Vec<(Kind, std::time::Instant)>,
}

impl Engine {
    pub fn new(app: App) -> Self {
        Self {
            shell: Shell::new(app),
            indices: Vec::new(),
            painted: Vec::new(),
            wanted: Vec::new(),
            inputs: Vec::new(),
            scratch: HashMap::new(),
            pending_move: None,
            pending_paint: Vec::new(),
            coalesce: false,
            flushing: false,
            panicked: Vec::new(),
        }
    }

    pub fn shell(&self) -> &Shell {
        &self.shell
    }

    pub fn shell_mut(&mut self) -> &mut Shell {
        &mut self.shell
    }

    pub fn index(&self, kind: Kind) -> Option<usize> {
        self.indices
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, index)| *index)
    }

    /// 首次同步：所有表面都建出来
    pub fn sync<D: Driver>(&mut self, driver: &mut D) -> Result<(), Box<dyn Error>> {
        let commands = self.shell.sync()?;
        self.execute(driver, commands)?;
        self.sync_ime(driver);
        Ok(())
    }

    /// 开始收一批输入：这批里所有 `Paint` 先合并，`end_batch` 时每个表面只画最终状态。
    pub fn begin_batch(&mut self) {
        self.coalesce = true;
    }

    /// 输入进 `Shell`，产出的命令立刻执行
    pub fn input<D: Driver>(
        &mut self,
        driver: &mut D,
        event: &InputEvent,
    ) -> Result<(), Box<dyn Error>> {
        let commands = self.shell.input(event)?;
        self.execute(driver, commands)?;
        self.sync_ime(driver);
        Ok(())
    }

    /// 喂一批消息（时钟、外部事件…），同上
    pub fn tick<D: Driver>(
        &mut self,
        driver: &mut D,
        messages: impl IntoIterator<Item = Message>,
    ) -> Result<(), Box<dyn Error>> {
        let commands = self.shell.tick(messages)?;
        self.execute(driver, commands)?;
        self.sync_ime(driver);
        Ok(())
    }

    /// 把 iced 的输入法请求翻成 text-input-v3 的 enable/disable。
    ///
    /// `InputMethod::Enabled` 带的是**表面内**光标矩形，直接交给合成器摆候选框。
    fn sync_ime<D: Driver>(&mut self, driver: &mut D) {
        let Some((kind, ime)) = self.shell.ime() else {
            return;
        };
        let Some(index) = self.index(kind) else {
            return;
        };
        match ime {
            iced::advanced::InputMethod::Enabled { cursor, .. } => {
                let rect = aqua_layer::Rect::new(
                    cursor.x.round() as i32,
                    cursor.y.round() as i32,
                    cursor.width.max(1.0).round() as i32,
                    cursor.height.max(1.0).round() as i32,
                );
                driver.set_ime(index, true, Some(rect));
            }
            iced::advanced::InputMethod::Disabled => driver.set_ime(index, false, None),
        }
    }

    /// 后端销毁一块表面后，`Vec` 里它后面的下标全都前移一格。
    /// 账本必须跟着挪，否则下一批 `Destroy` / `Paint` 会落到别的表面上——
    /// Linux 上的表现是「菜单已经关了，但画还留在屏幕上」。
    fn forget_index(&mut self, index: usize) {
        self.indices.retain(|(_, i)| *i != index);
        for (_, i) in &mut self.indices {
            if *i > index {
                *i -= 1;
            }
        }

        self.painted.retain(|(i, _)| *i != index);
        for (i, _) in &mut self.painted {
            if *i > index {
                *i -= 1;
            }
        }

        self.wanted.retain(|(i, _)| *i != index);
        for (i, _) in &mut self.wanted {
            if *i > index {
                *i -= 1;
            }
        }

        self.inputs.retain(|(i, _)| *i != index);
        for (i, _) in &mut self.inputs {
            if *i > index {
                *i -= 1;
            }
        }
    }

    /// 把「内容框」同步成每块表面的输入区域。
    ///
    /// 只在 `paint` 里设区域是不够的：现在拖动窗口不再重画，置前会重建表面，
    /// 新建的表面在第一帧真正画出来之前是「整块都吃事件」——窗口的投影（左右
    /// 各 100px、下方 136px、上方 100px 的透明边）于是变成隐形的大按钮，点后面
    /// 窗口的标题栏会先命中前面窗口的阴影，表现就是「点不中 / 一拖就飞」。
    fn sync_inputs<D: Driver>(&mut self, driver: &mut D) {
        if self.indices.is_empty() {
            return;
        }
        let wanted: Vec<(usize, (i32, i32, i32, i32))> = self
            .indices
            .iter()
            .filter_map(|(kind, index)| content_rect(&self.shell, *kind).map(|rect| (*index, rect)))
            .collect();

        for (index, rect) in wanted {
            if self.inputs.iter().any(|(i, r)| *i == index && *r == rect) {
                continue;
            }
            // 还没 configure 完（尺寸 0）：region 下发了也不生效，等下一批再来。
            // 这一步不能省，否则缓存会记成「已下发」，到真有尺寸时反而不再发。
            if !matches!(driver.size(index), Some((w, h)) if w > 0 && h > 0) {
                continue;
            }
            let mut region = InputRegion::new();
            region.push(aqua_layer::Rect::new(rect.0, rect.1, rect.2, rect.3));
            driver.set_input(index, &region);
            // 排查：输入区域一旦下发错（空区 / 整块），点击就会落到别的
            // 表面或者谁都不落，从画面上看不出来。opt-in 打一行，和 `[route]`
            // 对照就能确定「这条点击是被谁吃掉的」。
            if crate::trace::ptr() {
                eprintln!(
                    "[input] idx={index} region=({},{},{},{}) size={:?}",
                    rect.0,
                    rect.1,
                    rect.2,
                    rect.3,
                    driver.size(index)
                );
            }
            self.inputs.retain(|(i, _)| *i != index);
            self.inputs.push((index, rect));
        }
    }

    /// 跑一批命令
    pub fn execute<D: Driver>(
        &mut self,
        driver: &mut D,
        commands: Vec<Command>,
    ) -> Result<(), Box<dyn Error>> {
        let hold = if self.flushing {
            None
        } else {
            self.shell.dragged_window()
        };

        for command in commands {
            if let Some(kind) = hold {
                match command {
                    Command::Relayout { kind: k, spec } if k == kind => {
                        self.pending_move = Some((k, spec));
                        continue;
                    }
                    Command::Paint { kind: k } if k == kind => {
                        if !self.pending_paint.contains(&k) {
                            self.pending_paint.push(k);
                        }
                        continue;
                    }
                    _ => {}
                }
            }

            match command {
                Command::Create { kind, spec } => {
                    let index = driver.create(spec.clone());
                    if perf() {
                        eprintln!("[surf] create {kind:?} index={index} want={:?}", spec.size);
                    }
                    // 排查：层次（Top/Bottom）和键盘三态是创建时钉死的
                    // （layer 不能在运行期改），点不中窗口时先看这两项对不对。
                    if crate::trace::ptr() {
                        eprintln!(
                            "[surf] create {kind:?} index={index} layer={:?} kb={:?} margins={:?} size={:?}",
                            spec.layer,
                            spec.keyboard,
                            (spec.margins.top, spec.margins.left),
                            spec.size
                        );
                    }
                    self.indices.retain(|(k, i)| *i != index && *k != kind);
                    self.indices.push((kind, index));
                    self.wanted.retain(|(i, _)| *i != index);
                    self.wanted.push((index, spec.size));
                    // 新表面还没下发过输入区域，缓存里如果留着**同一个下标**的
                    // 旧记录（销毁后下标会被回收），`sync_inputs` 会以为「这个
                    // 区域已经设过」直接跳过——于是新表面一直保持协议默认的
                    // 「整块都吃事件」，投影（左右各 100px 的透明边）变成隐形
                    // 按钮。只在 destroy 时清缓存会漏掉建表面这条。
                    self.inputs.retain(|(i, _)| *i != index);
                    // configure 之前 buffer_size 是 0，这里是空转，
                    // 等 `resized()` 按真实尺寸补一帧
                    self.paint(driver, kind)?;
                }
                Command::Relayout { kind, spec } => {
                    if let Some(index) = self.index(kind) {
                        driver.relayout(index, spec.clone());
                        let previous = self
                            .wanted
                            .iter()
                            .find(|(i, _)| *i == index)
                            .and_then(|(_, size)| *size);
                        if previous != spec.size {
                            self.painted.retain(|(i, _)| *i != index);
                            self.wanted.retain(|(i, _)| *i != index);
                            self.wanted.push((index, spec.size));
                        }
                    }
                }
                Command::Keyboard { kind, mode } => {
                    if let Some(index) = self.index(kind) {
                        // 改的是同一块表面上的 `set_keyboard_interactivity`（不再重建表面，
                        // 起不再重建表面，见 `LayerHost::set_keyboard_interactivity`），
                        // 画面本来不会丢；但锁屏/授权这类表面在三态之间切换时
                        // 合成器可能重发 configure，保守补一帧。
                        driver.keyboard(index, mode);
                        self.painted.retain(|(i, _)| *i != index);
                    }
                }
                Command::Destroy { kind } => {
                    if let Some(index) = self.index(kind) {
                        if perf() {
                            eprintln!("[surf] destroy {kind:?} index={index}");
                        }
                        driver.destroy(index);
                        self.forget_index(index);
                        // 表面没了，别把它那几 MB 的像素缓冲一直留着。
                        self.scratch.remove(&kind);
                    }
                }
                // 一批输入还没喂完：先记下来，等 `end_batch` 按最终状态画一次。
                Command::Paint { kind } if self.coalesce && !self.flushing => {
                    if !self.pending_paint.contains(&kind) {
                        self.pending_paint.push(kind);
                    }
                }
                Command::Paint { kind } => self.paint(driver, kind)?,
                Command::Cursor(shape) => driver.cursor(shape),
                Command::StartDrag {
                    mimes,
                    payload,
                    icon,
                } => driver.start_drag(&mimes, payload, icon.as_ref()),
            }
        }

        // 命令执行完，下标账本才是准的：同步给输入路由，避免它拿
        // 「场景 z 序下标」去猜「后端创建顺序下标」。
        self.shell.set_surface_kinds(&self.indices);
        let origins: Vec<(Kind, (f32, f32))> = self
            .indices
            .iter()
            .map(|(kind, index)| (*kind, driver.origin(*index)))
            .collect();
        self.shell.set_surface_origins(&origins);

        // 输入区域按内容框跟着走：不重画的时候也得挪，否则阴影会吃点击
        self.sync_inputs(driver);

        Ok(())
    }

    /// 一批事件排空后调用：把拖拽窗口攒下的「挪一次 + 重画一次」提交掉。
    ///
    /// 一次拖拽里的几十条 motion 会在这里被压成一次 relayout，合成器只看到
    /// 一个终点位置，不会在事件之间换参照系。挪完再 `driver.resync()` 一次：
    /// 等合成器把这一步吃下去，并把「按旧位置算」的 motion 清掉。
    ///
    /// 返回值：这一批里有没有真的挪过表面（测试用；真机上的对齐由 `resync` 负责）。
    pub fn end_batch<D: Driver>(&mut self, driver: &mut D) -> Result<bool, Box<dyn Error>> {
        self.coalesce = false;
        if self.pending_move.is_none() && self.pending_paint.is_empty() {
            return Ok(false);
        }

        let moved = self.pending_move.is_some();
        self.flushing = true;
        let mut batch = Vec::new();
        if let Some((kind, spec)) = self.pending_move.take() {
            batch.push(Command::Relayout { kind, spec });
        }
        for kind in std::mem::take(&mut self.pending_paint) {
            batch.push(Command::Paint { kind });
        }
        let result = self.execute(driver, batch);
        self.flushing = false;
        result?;

        if moved {
            if let Some(drag) = self.shell.app.drag {
                // commit 出去之后，合成器眼里的表面原点就变成这次提交的位置了
                // ——`Drag::base` 记的就是「它现在用的原点」，必须跟着走，否则下一批
                // motion 会把 `local + base` 还原成错的整屏坐标（少算/多算一截）。
                if let Some(model) = self.shell.app.windows.iter().find(|m| m.id == drag.id) {
                    let base = (model.x, model.y);
                    if let Some(d) = self.shell.app.drag.as_mut() {
                        d.base = base;
                    }
                }

                // 挪完必须和合成器对齐一次参照系：等它把这次 commit 吃下去，
                // 再把「按旧位置算」的 motion 清掉。对齐了，上面那条「base 就是
                // 它眼下用的原点」才成立（见 `Drag` 的说明）。
                driver.resync();
            }
        }

        Ok(moved)
    }

    /// 哪些表面「尺寸变了 / 还没画过」，需要补帧
    pub fn resized<D: Driver>(&self, driver: &D) -> Vec<Kind> {
        self.indices
            .iter()
            .filter_map(|(kind, index)| {
                let size = driver.size(*index)?;
                if size.0 <= 0 || size.1 <= 0 {
                    return None;
                }
                match self.painted.iter().find(|(i, _)| i == index) {
                    Some((_, painted)) if *painted == size => None,
                    _ => Some(*kind),
                }
            })
            .collect()
    }

    /// 画一块表面
    pub fn paint<D: Driver>(&mut self, driver: &mut D, kind: Kind) -> Result<(), Box<dyn Error>> {
        let Some(index) = self.index(kind) else {
            return Ok(());
        };

        // 输入区 = 内容框，不是整块表面。表面为了放投影比内容大一圈，
        // 那一圈是透明的；整块都吃事件的话，菜单表面会连菜单栏上头一并吞掉，
        // 点标题就切不了菜单了。
        let input_rect = content_rect(&self.shell, kind);

        // 这块表面刚画崩过：冷却期内直接跳过，别再每帧 panic 一次
        let now = std::time::Instant::now();
        if let Some((_, until)) = self.panicked.iter().find(|(k, _)| *k == kind) {
            if *until > now {
                return Ok(());
            }
        }

        // 每块表面拿自己的缓冲：局部 damage 必须建立在上一帧自己的像素上。
        let mut scratch = self.scratch.remove(&kind).unwrap_or_default();
        let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            paint_into(
                &mut self.shell,
                driver,
                index,
                kind,
                input_rect,
                &mut scratch,
            )
        })) {
            Ok(outcome) => outcome,
            Err(payload) => {
                self.scratch.insert(kind, scratch);
                // 只丢这一块表面，桌面和其它应用继续活着。panic 详情已经由
                // main.rs 的 hook 落到 /tmp/aqua-shell-crash.log（带 backtrace）。
                let why = panic_text(&payload);
                eprintln!("[panic] 表面 {kind:?} 绘制失败，这一块先空两秒：{why}");
                self.panicked.retain(|(k, _)| *k != kind);
                self.panicked.push((
                    kind,
                    std::time::Instant::now() + std::time::Duration::from_secs(2),
                ));
                return Ok(());
            }
        };
        self.scratch.insert(kind, scratch);

        let size = match outcome {
            Ok(size) => size,
            Err(err) => {
                if let Some(paint) = err.downcast_ref::<aqua_layer::PaintError>() {
                    // 合成器刚改过尺寸（拖拽/缩放/可用区变化）时，这一帧可能还是按
                    // 旧尺寸画的：丢掉它，下一轮 `resized` 会按新尺寸补画。
                    if matches!(
                        paint,
                        aqua_layer::PaintError::NoFreeBuffer
                            | aqua_layer::PaintError::Lifecycle(_)
                            | aqua_layer::PaintError::SizeMismatch { .. }
                    ) {
                        return Ok(());
                    }
                }
                return Err(err);
            }
        };
        if size == (0, 0) && perf() && !self.painted.iter().any(|(i, _)| *i == index) {
            eprintln!("[surf] {kind:?} index={index} 等 configure（缓冲 0x0）");
        }
        self.painted.retain(|(i, _)| *i != index);
        self.painted.push((index, size));
        Ok(())
    }
}

/// panic payload 里的可读文本（`&str` 或 `String`，其余给个占位）。
fn panic_text(payload: &Box<dyn std::any::Any + Send>) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "（无消息）".to_string())
}

/// `AQUA_PERF=1`：每帧耗时和表面流水都打到串口（测试镜像里默认开着）。
fn perf() -> bool {
    static PERF: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *PERF.get_or_init(|| std::env::var_os("AQUA_PERF").is_some())
}

/// 内容框在表面画布里的位置与大小（含裁剪后的外扩）。
///
/// 所有表面都吃输入，只是吃的范围就是内容框——壁纸例外，它没有外扩，
/// 内容框本来就等于整块表面（点桌面关浮层靠它）。
fn content_rect(shell: &Shell, kind: Kind) -> Option<(i32, i32, i32, i32)> {
    // OSD 只是提示，不接任何点击：输入区留空，点它等于点桌面。
    if kind == Kind::Osd {
        return None;
    }
    // 软件调光铺的黑纱必须让指针穿过去——否则「把屏幕调暗」会顺手把整个
    // 桌面锁死（点哪都是这张表面）。空闲压暗相反：它就是要吃掉那一下点击。
    if matches!(kind, Kind::Dim | Kind::DimOn(_)) && !shell.app.veil_is_idle() {
        return None;
    }
    let content = shell.host().content(kind)?;
    let surface = shell.host().rect(kind)?;

    let (mut x, mut y, mut width, mut height) = (
        (content.x - surface.x).round() as i32,
        (content.y - surface.y).round() as i32,
        content.width.round() as i32,
        content.height.round() as i32,
    );

    // Dock 的内容框比玻璃条高：顶上那一条只是放大后的图标往上长的空间，
    // 不该吃事件——不然 Dock 上方那 30px 的桌面就点不动了。
    // 窗口缩略图气泡露出来时，那一截要让出来给卡片点（气泡区域只在
    // 悬停运行中的应用时存在，属于临时交互层）。
    if kind == Kind::Dock {
        let room = if shell.app.settings.dock_position == crate::config::DockPosition::Bottom
            && !shell.app.dock_float_visible()
        {
            crate::dock::head_room(shell.app.settings.dock_scale)
        } else {
            crate::dock::mag_room(shell.app.settings.dock_scale)
        }
        .round() as i32;
        match shell.app.settings.dock_position {
            crate::config::DockPosition::Bottom => {
                y += room;
                height = (height - room).max(0);
                // 放大时玻璃条比内容框宽，输入区跟着实际条宽走，
                // 不然放大的废纸篓/最右图标外侧一半点不到。
                let (bar_left, bar_len) = crate::dock::horizontal_bar_span(&shell.app);
                x += bar_left.round() as i32;
                width = bar_len.round() as i32;
            }
            crate::config::DockPosition::Left => {
                width = (width - room).max(0);
                // 竖向表面为放大预留了整屏高度，输入区只留玻璃条那一段；
                // 否则上下两截空白会吞掉桌面点击。
                let (top, length) = crate::dock::vertical_bar_span(&shell.app);
                y += top.round() as i32;
                height = (length.round() as i32).max(0);
            }
            crate::config::DockPosition::Right => {
                x += room;
                width = (width - room).max(0);
                let (top, length) = crate::dock::vertical_bar_span(&shell.app);
                y += top.round() as i32;
                height = (length.round() as i32).max(0);
            }
        }
    }

    Some((x, y, width, height))
}

fn paint_into<D: Driver>(
    shell: &mut Shell,
    driver: &mut D,
    index: usize,
    kind: Kind,
    input_rect: Option<(i32, i32, i32, i32)>,
    scratch: &mut Vec<u8>,
) -> Result<(i32, i32), Box<dyn Error>> {
    // 第一个 configure 之前尺寸还是 0：这时 attach 会黑屏甚至协议错误
    let Some((width, height)) = driver.size(index) else {
        return Ok((0, 0));
    };
    if width <= 0 || height <= 0 {
        return Ok((0, 0));
    }

    let (width, height) = (width as u32, height as u32);
    let scale = driver.scale(index).max(1.0);
    let debug = std::env::var_os("AQUA_DEBUG").is_some();
    let perf = perf();
    if debug {
        eprintln!("paint {kind:?} -> {width}x{height} input={input_rect:?}");
    }
    let started = std::time::Instant::now();
    let stride = PixelFormat::Argb8888.stride(width);
    // 尺寸没变就保留上一帧：iced 只重画 damage 覆盖的矩形，
    // 底下没动的像素必须还在。尺寸变了才整块清掉（下一帧自然是全脏）。
    let need = stride * height as usize;
    if scratch.len() != need {
        scratch.clear();
        scratch.resize(need, 0);
    }

    let input = match input_rect {
        Some((x, y, w, h)) => {
            let mut region = InputRegion::new();
            region.push(aqua_layer::Rect::new(x, y, w, h));
            // 夹在**表面**内：输入区域是逻辑坐标，而画布是物理像素
            // （2x 时画布高一倍，不能拿它当边界，否则右侧 / 底部会多出一截死区）
            let logical_w = (width as f32 / scale).round() as i32;
            let logical_h = (height as f32 / scale).round() as i32;
            region.normalize(logical_w, logical_h)
        }
        // 表面还没进宿主（正常不会发生）：空 region 总比整块吃事件安全
        None => InputRegion::new(),
    };

    {
        let mut canvas = Canvas::new(&mut scratch[..], width, height, PixelFormat::Argb8888)?;
        canvas.begin_frame();
        shell.paint(kind, &mut canvas, scale)?;
        if std::env::var_os("AQUA_DUMP_PAINT").is_some() {
            let _ = aqua_layer::write_bmp(&canvas, format!("/tmp/paint-{kind:?}.bmp"));
            // 传输通路探针：壁纸铺纯红，确认「画布有内容」能否到达合成器
            if std::env::var_os("AQUA_RED").is_some() && kind == Kind::Wallpaper {
                canvas.fill_rect(
                    aqua_layer::Rect::new(0, 0, width as i32, height as i32),
                    aqua_layer::Color::rgb(255, 0, 0),
                );
            }
        }
        driver.paint(index, &canvas, &input)?;
    }

    if perf {
        eprintln!(
            "[perf] paint {kind:?} {width}x{height} {:.1}ms",
            started.elapsed().as_secs_f64() * 1000.0
        );
    }

    Ok((width as i32, height as i32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aqua_layer::Layer;

    /// 记账用假后端：不碰 wayland，只记录「谁被调了、画成多大」
    #[derive(Default)]
    struct FakeDriver {
        sizes: Vec<(i32, i32)>,
        created: Vec<SurfaceSpec>,
        layouts: Vec<(usize, SurfaceSpec)>,
        keyboards: Vec<(usize, KeyboardInteractivity)>,
        destroyed: Vec<usize>,
        /// 指针形状的调用序列
        cursors: Vec<CursorShape>,
        /// (下标, 画布尺寸, 输入区占整块的比例)
        painted: Vec<(usize, (u32, u32), f32)>,
        /// 单独下发的输入区域（表面内坐标）
        inputs: Vec<(usize, (i32, i32, i32, i32))>,
        /// 挪完表面后「和合成器对齐参照系」的次数
        resyncs: usize,
    }

    impl FakeDriver {
        /// configure 完成，告诉后端这块表面实际多大
        fn set_size(&mut self, index: usize, width: i32, height: i32) {
            if self.sizes.len() <= index {
                self.sizes.resize(index + 1, (0, 0));
            }
            self.sizes[index] = (width, height);
        }
    }

    impl Driver for FakeDriver {
        fn create(&mut self, spec: SurfaceSpec) -> usize {
            self.created.push(spec);
            self.sizes.push((0, 0));
            self.created.len() - 1
        }

        fn relayout(&mut self, index: usize, spec: SurfaceSpec) {
            self.layouts.push((index, spec));
        }

        fn keyboard(&mut self, index: usize, mode: KeyboardInteractivity) {
            self.keyboards.push((index, mode));
        }

        fn destroy(&mut self, index: usize) {
            self.destroyed.push(index);
            if index < self.sizes.len() {
                self.sizes.remove(index);
            }
        }

        fn cursor(&mut self, shape: CursorShape) {
            self.cursors.push(shape);
        }

        fn resync(&mut self) {
            self.resyncs += 1;
        }

        fn set_input(&mut self, index: usize, input: &InputRegion) {
            // 测试里只关心「一条」region：多矩形的情况窗口用不到
            if let Some(rect) = input.rects().first() {
                self.inputs
                    .push((index, (rect.x, rect.y, rect.width, rect.height)));
            }
        }

        fn origin(&self, _index: usize) -> (f32, f32) {
            (0.0, 0.0)
        }

        fn size(&self, index: usize) -> Option<(i32, i32)> {
            self.sizes.get(index).copied()
        }

        fn paint(
            &mut self,
            index: usize,
            canvas: &Canvas<'_>,
            input: &InputRegion,
        ) -> Result<(), Box<dyn Error>> {
            let (w, h) = canvas.size();
            let coverage = input.coverage(w as i32, h as i32);
            self.painted.push((index, (w, h), coverage));
            Ok(())
        }
    }

    fn engine() -> (Engine, FakeDriver) {
        let mut engine = Engine::new(App::new(false, false, false));
        let mut driver = FakeDriver::default();
        engine.sync(&mut driver).unwrap();
        (engine, driver)
    }

    /// 把每块表面都 configure 成它「在整屏里占多大」，然后把该补的帧画完。
    ///
    /// 这里按 `Surface::rect` 而不是 `SurfaceSpec::requested_size()`：菜单栏 / Dock
    /// 是单边锚点 + 另一维拉伸，`requested_size()` 只有高度，宽度得由合成器给。
    fn configure_all(engine: &mut Engine, driver: &mut FakeDriver) {
        let surfaces =
            crate::surfaces::scene(&engine.shell().app, &engine.shell().host().overlays());
        for surface in surfaces {
            let (w, h) = surface.rect.pixel_size();
            let index = engine.index(surface.kind).unwrap();
            driver.set_size(index, w as i32, h as i32);
        }
        for kind in engine.resized(driver) {
            engine.paint(driver, kind).unwrap();
        }
    }

    #[test]
    fn batching_defers_paints_until_the_final_state() {
        let (mut engine, mut driver) = engine();
        configure_all(&mut engine, &mut driver);
        let before = driver.painted.len();

        let menubar = engine.index(Kind::Menubar).unwrap();
        let dock = engine.index(Kind::Dock).unwrap();
        engine.begin_batch();
        engine
            .execute(
                &mut driver,
                vec![
                    Command::Paint {
                        kind: Kind::Menubar,
                    },
                    Command::Paint { kind: Kind::Dock },
                    // 同一批里重复脏：只该画最终那一次
                    Command::Paint {
                        kind: Kind::Menubar,
                    },
                ],
            )
            .unwrap();
        assert_eq!(
            driver.painted.len(),
            before,
            "一批输入还没喂完就画，等于画中间状态"
        );

        engine.end_batch(&mut driver).unwrap();
        let painted: Vec<usize> = driver.painted[before..]
            .iter()
            .map(|(index, _, _)| *index)
            .collect();
        assert_eq!(painted.len(), 2, "每个表面一批只画一次，实际 {painted:?}");
        assert!(painted.contains(&menubar) && painted.contains(&dock));
    }

    #[test]
    fn first_sync_creates_one_surface_per_visible_thing() {
        let (engine, driver) = engine();

        // 壁纸 + 两个种子窗口 + Dock + 菜单栏 + 通知栈（App::new 会 seed 两条通知）
        assert_eq!(driver.created.len(), 6);

        // 画的时候尺寸还是 0：一帧都不该画出去
        assert!(driver.painted.is_empty());

        let kinds: Vec<Kind> = engine.shell().live().iter().map(|(k, _)| *k).collect();
        assert_eq!(kinds[0], Kind::Wallpaper);
        assert_eq!(kinds[1], Kind::Window(0));
        assert_eq!(kinds[2], Kind::Window(1));
        assert_eq!(kinds[3], Kind::Dock);
        assert_eq!(kinds[4], Kind::Menubar);
        assert_eq!(kinds[5], Kind::Notification);
    }

    #[test]
    fn surfaces_are_painted_only_after_configure() {
        let (mut engine, mut driver) = engine();
        configure_all(&mut engine, &mut driver);

        // 6 块都画了一遍
        assert_eq!(driver.painted.len(), 6);

        // 每块表面只吃**内容框**，投影那圈要让出去；壁纸没有外扩，占比 1。
        // 逐块核对「输入区占比 == 内容面积 / 表面面积」。
        for (index, (w, h), coverage) in &driver.painted {
            let kind = engine
                .shell()
                .live()
                .iter()
                .map(|(kind, _)| *kind)
                .find(|kind| engine.index(*kind) == Some(*index))
                .expect("画过的表面一定在表面表里");

            let content = engine.shell().host().content(kind).expect("有内容框");
            // Dock 顶上那条是放大图标的地盘，不吃事件，输入区比内容框矮一截
            let room = if kind == Kind::Dock {
                if engine.shell().app.settings.dock_position == crate::config::DockPosition::Bottom
                    && !engine.shell().app.dock_float_visible()
                {
                    crate::dock::head_room(engine.shell().app.settings.dock_scale)
                } else {
                    crate::dock::mag_room(engine.shell().app.settings.dock_scale)
                }
            } else {
                0.0
            };
            let expected = content.width * (content.height - room) / (*w as f32 * *h as f32);

            assert!(
                (*coverage - expected).abs() < 0.01,
                "{} 的输入区占比 {coverage}，按内容框算应当是 {expected}",
                kind.label()
            );
        }

        // 画完之后没有待补的帧了（否则主循环会一直重画）
        assert!(engine.resized(&driver).is_empty());
    }

    #[test]
    fn painting_uses_the_buffer_size_not_the_requested_size() {
        let (mut engine, mut driver) = engine();
        let dock = engine.index(Kind::Dock).unwrap();

        // 合成器给了个不一样的尺寸（缩放 2×）：按它画，不然 shm 会越界
        driver.set_size(dock, 1232, 143);
        engine.paint(&mut driver, Kind::Dock).unwrap();

        let (_, (w, h), _) = driver.painted.last().copied().unwrap();
        assert_eq!((w, h), (1232, 143));
    }

    /// 点窗口置前**不碰任何表面**：z 序交给合成器（`focused_aqua_window` 提层），
    /// 外壳只改自己的窗口顺序。
    ///
    /// 以前这里断言「整组窗口各建一块新表面、旧的等新表面出像素才拆」——那是
    /// layer-shell 时代唯一的置前办法。现在合成器负责提层，重建就成了纯开销：
    /// 点一下窗口要重建 N 块表面，每块都得重画一帧。
    #[test]
    fn raising_a_window_does_not_rebuild_any_surface() {
        let (mut engine, mut driver) = engine();
        configure_all(&mut engine, &mut driver);
        let created_before = driver.created.len();
        let before: Vec<Kind> = engine.shell().live().iter().map(|(k, _)| *k).collect();

        // 点下面那扇（window 0）的标题栏 → 置顶
        let content = engine
            .shell()
            .host()
            .content(Kind::Window(0))
            .expect("有窗口");
        let commands = engine
            .shell_mut()
            .input(&InputEvent::PointerButton {
                surface: 0,
                x: content.x + 120.0,
                y: content.y + 24.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 41,
            })
            .unwrap();

        // 置前不该产生任何增删表面的命令
        assert!(
            !commands
                .iter()
                .any(|command| matches!(command, Command::Create { .. } | Command::Destroy { .. })),
            "置前不重建表面：{commands:?}"
        );

        engine.execute(&mut driver, commands).unwrap();

        assert_eq!(driver.created.len(), created_before, "一块表面都不该新建");
        assert!(
            driver.destroyed.is_empty(),
            "也不该拆：{:?}",
            driver.destroyed
        );
        // 换焦点的副作用只有「键盘三态」，`Command::Keyboard` 会保守地把那两块
        // 表面标成待重画（标题栏要变色）；别的表面一动不该动。
        let pending = engine.resized(&driver);
        assert!(
            pending.iter().all(|kind| matches!(kind, Kind::Window(_))),
            "置前只补窗口的重画：{pending:?}"
        );

        // 表面集合没变（账本顺序按场景来），但外壳自己的窗口顺序变了
        let after: Vec<Kind> = engine.shell().live().iter().map(|(k, _)| *k).collect();
        assert_ne!(after, before, "场景顺序跟着置前变了");
        assert!(
            after.iter().all(|kind| before.contains(kind)),
            "表面集合没变：{after:?}"
        );
        assert_eq!(
            after.iter().filter(|k| matches!(k, Kind::Window(_))).last(),
            Some(&Kind::Window(0)),
            "场景里窗口 0 挪到了最上面"
        );
        assert_eq!(
            engine.shell().app.windows.last().map(|m| m.id),
            Some(0),
            "窗口 0 置顶"
        );
    }

    #[test]
    fn relayout_without_a_size_change_keeps_the_buffer() {
        let (mut engine, mut driver) = engine();
        configure_all(&mut engine, &mut driver);
        assert!(engine.resized(&driver).is_empty());
        let painted_before = driver.painted.len();

        // 拖窗口：老的单窗口 view 里这是改 rect，表面世界里是改 margin。
        // 点最上面那扇（seed 的顺序是底→顶，最后一个是 1），只挪，不重排表面。
        let app = &mut engine.shell_mut().app;
        // 先报一次指针位置（抓取锚点），再按下；然后只往左拖：
        // 往下拖会让表面被屏幕底边裁短，那是真的改尺寸（要重画），
        // 这里要验的是「纯平移一帧都不画」。
        let _ = app.update(Message::DesktopPointer(800.0, 300.0));
        let _ = app.update(Message::WindowPress(1));
        let _ = app.update(Message::DesktopPointer(700.0, 300.0));
        let commands = engine.shell_mut().tick([Message::DragEnd]).unwrap();

        let created_before = driver.created.len();
        engine.execute(&mut driver, commands).unwrap();

        // 窗口没重建，只是挪了
        assert_eq!(driver.created.len(), created_before);
        assert!(!driver.layouts.is_empty());
        assert!(
            driver
                .layouts
                .iter()
                .all(|(index, _)| { *index == engine.index(Kind::Window(1)).unwrap() })
        );
        // 尺寸没变 → 缓冲还能用 → 一帧都不该重画
        assert_eq!(
            driver.painted.len(),
            painted_before,
            "纯移动不该触发重画（真机上每帧重画整屏就是卡顿的来源）"
        );
        assert!(engine.resized(&driver).is_empty());
    }

    #[test]
    fn window_input_region_is_the_content_box_not_the_shadow() {
        let (mut engine, mut driver) = engine();
        configure_all(&mut engine, &mut driver);
        driver.inputs.clear();

        engine.tick(&mut driver, [Message::Tick]).unwrap();

        let kind = Kind::Window(0);
        let index = engine.index(kind).unwrap();
        let content = engine.shell().host().content(kind).expect("窗口有内容框");
        let surface = engine.shell().host().rect(kind).expect("窗口有表面框");
        let expected = (
            (content.x - surface.x).round() as i32,
            (content.y - surface.y).round() as i32,
            content.width.round() as i32,
            content.height.round() as i32,
        );

        assert!(
            driver.inputs.contains(&(index, expected)),
            "下发过的输入区：{:?}，期望含 {:?}",
            driver.inputs,
            (index, expected)
        );
        // 左/上各留了 64px 投影：输入区必须从 (64,64) 开始
        assert_eq!((expected.0, expected.1), (64, 64));
        assert!(expected.2 < surface.width.round() as i32);
    }

    #[test]
    fn dock_input_region_stays_on_the_bar_during_a_drag() {
        let (mut engine, mut driver) = engine();
        configure_all(&mut engine, &mut driver);
        driver.inputs.clear();

        // 外部拖拽进入外壳（文件从别的应用拖过来）就是 drop_hover = true。
        engine.shell_mut().app.drop_hover = true;
        engine.tick(&mut driver, [Message::Tick]).unwrap();

        let dock = engine.index(Kind::Dock).unwrap();
        let (_, _, width, height) = driver
            .inputs
            .iter()
            .find(|(index, _)| *index == dock)
            .map(|(_, rect)| *rect)
            .expect("Dock 应当下发输入区");

        let k = engine.shell().app.settings.dock_scale.clamp(0.75, 1.2);
        let bar_h = (aqua_theme::metrics::DOCK_HEIGHT * k).round() as i32;
        assert!(
            height <= bar_h + 1,
            "拖动中输入区只该覆盖玻璃条（{bar_h}px），实际 {height}px —— 透明带又在吞事件了"
        );
        assert!(width > 0, "Dock 输入区不能是空的");
    }

    /// 拖窗口：一批 motion 只提交一次 relayout，提交完必须让后端对齐一次参照系。
    ///
    /// `relayout` 只是把 margin 请求发出去，合成器下一轮才按新位置排版；在那之前
    /// 它发出来的 motion 还是旧参照系的表面内坐标。不对齐就接着算，下一批会拿
    /// 新原点去加旧坐标，位移算两遍 → 正反馈（真机：指针走 10px，窗口跳 420px，
    /// 最后夹在屏幕边上）。
    #[test]
    fn dragging_flushes_one_move_then_resyncs() {
        let (mut engine, mut driver) = engine();
        configure_all(&mut engine, &mut driver);

        let id = engine.shell().app.windows[0].id;
        let (origin, width) = {
            let model = &engine.shell().app.windows[0];
            ((model.x, model.y), model.w)
        };

        // 按下：抓取锚点用绝对坐标（这时表面还没动，原点是准的）
        engine
            .tick(&mut driver, [Message::DesktopPointer(400.0, 300.0)])
            .unwrap();
        engine
            .tick(&mut driver, [Message::WindowPress(id)])
            .unwrap();
        assert!(engine.shell().app.drag.is_some(), "按下之后进入拖拽");

        driver.layouts.clear();
        let resyncs_before = driver.resyncs;

        // 一批 5 条 motion：中间一条都不许挪表面。
        //
        // 喂进去的是外壳拿到的事件坐标（= 合成器给的表面内坐标 + 外壳当时的
        // 模型原点）。真机 trace 量到：合成器每吃一次 commit 就按**新位置**
        // 重算表面内坐标，也就是 `表面内 = 指针 − 上一次 commit 的模型位置`。
        // 一批里还没 commit（`base` 不动），所以 `local = s − origin`，外壳加回
        // base 就还原出真实指针位置，正是不该自激的那条路。
        let mut model_y = origin.1;
        for step in 1..=5 {
            let s = 400.0 + step as f32 * 10.0;
            let now_x = engine
                .shell()
                .app
                .windows
                .iter()
                .find(|m| m.id == id)
                .map(|m| m.x)
                .expect("窗口还在");
            let event = InputEvent::PointerMotion {
                surface: usize::MAX,
                x: s - origin.0 + now_x,
                y: 300.0 - origin.1 + model_y,
            };
            engine.input(&mut driver, &event).unwrap();
            model_y = engine
                .shell()
                .app
                .windows
                .iter()
                .find(|m| m.id == id)
                .map(|m| m.y)
                .expect("窗口还在");
            assert!(
                driver.layouts.is_empty(),
                "第 {step} 条 motion 就把表面挪了"
            );
            let moved = engine
                .shell()
                .app
                .windows
                .iter()
                .find(|m| m.id == id)
                .map(|m| m.x)
                .expect("窗口还在");
            assert!(
                (moved - (origin.0 + step as f32 * 10.0)).abs() < 0.5,
                "第 {step} 步就该是 1:1：期望 {}，实际 {moved}",
                origin.0 + step as f32 * 10.0
            );
        }

        // 队列排空：一次 relayout + 一次对齐
        assert!(engine.end_batch(&mut driver).unwrap());
        assert_eq!(
            driver.layouts.len(),
            1,
            "一批 motion 只挪一次：{:?}",
            driver.layouts
        );
        assert_eq!(driver.resyncs, resyncs_before + 1, "挪完必须对齐参照系");

        // 按下会置前（窗口在 `windows` 里的位置变了），所以按 id 找，别按下标
        let moved = engine
            .shell()
            .app
            .windows
            .iter()
            .find(|model| model.id == id)
            .map(|model| model.x)
            .expect("窗口还在");
        let expected = (origin.0 + 50.0).clamp(0.0, crate::app::view_w() - width);
        assert!(
            (moved - expected).abs() < 0.5,
            "指针 +50，窗口也该 +50：期望 {expected}，实际 {moved}"
        );

        // 没有新 motion 时不再空转（也不再多对齐一次）
        assert!(!engine.end_batch(&mut driver).unwrap());
        assert_eq!(driver.resyncs, resyncs_before + 1);
    }

    #[test]
    fn raising_a_window_keeps_every_surface_index_in_place() {
        let (mut engine, mut driver) = engine();
        configure_all(&mut engine, &mut driver);
        let zero = engine.index(Kind::Window(0)).unwrap();
        let one = engine.index(Kind::Window(1)).unwrap();
        let created_before = driver.created.len();

        // 点后面那扇窗的标题栏 → 它被置前
        engine.tick(&mut driver, [Message::WindowPress(0)]).unwrap();
        configure_all(&mut engine, &mut driver);

        assert_eq!(
            engine.index(Kind::Window(0)),
            Some(zero),
            "窗口 0 还是那块表面"
        );
        assert_eq!(engine.index(Kind::Window(1)), Some(one), "窗口 1 也是");
        assert_eq!(driver.created.len(), created_before, "一块都没新建");
        assert!(
            driver.destroyed.is_empty(),
            "也没拆：{:?}",
            driver.destroyed
        );
    }

    #[test]
    fn relayout_with_a_new_size_repaints_that_surface() {
        let (mut engine, mut driver) = engine();
        configure_all(&mut engine, &mut driver);

        let kind = Kind::Window(1);
        let mut spec = engine
            .shell()
            .live()
            .iter()
            .find(|(k, _)| *k == kind)
            .map(|(_, spec)| spec.clone())
            .expect("窗口 1 在表面表里");
        let (w, h) = spec.size.expect("窗口有明确尺寸");
        spec.size = Some((w + 40, h + 30));

        engine
            .execute(&mut driver, vec![Command::Relayout { kind, spec }])
            .unwrap();

        assert_eq!(
            engine.resized(&driver),
            vec![kind],
            "尺寸变了只补这一扇窗，别的表面不动"
        );
    }

    #[test]
    fn destroying_a_surface_forgets_its_index() {
        let (mut engine, mut driver) = engine();
        let commands = vec![Command::Destroy { kind: Kind::Dock }];
        engine.execute(&mut driver, commands).unwrap();

        assert_eq!(driver.destroyed.len(), 1);
        assert!(engine.index(Kind::Dock).is_none());

        // 下标没了之后，再收到画 Dock 的命令只能是空转，不能拿旧下标去画别的表面
        let painted = driver.painted.len();
        engine.paint(&mut driver, Kind::Dock).unwrap();
        assert_eq!(driver.painted.len(), painted);
    }

    #[test]
    fn destroying_a_surface_keeps_the_following_indices_in_sync() {
        let (mut engine, mut driver) = engine();
        let dock = engine.index(Kind::Dock).unwrap();
        let notification = engine.index(Kind::Notification).unwrap();
        assert!(dock < notification);

        engine
            .execute(&mut driver, vec![Command::Destroy { kind: Kind::Dock }])
            .unwrap();

        // 后端把 Dock 从 Vec 里摘掉后，通知的下标前移了一格
        assert_eq!(engine.index(Kind::Notification), Some(notification - 1));

        // 再用账本里的新下标销毁通知，必须正好销毁它，不能错位
        engine
            .execute(
                &mut driver,
                vec![Command::Destroy {
                    kind: Kind::Notification,
                }],
            )
            .unwrap();
        assert_eq!(driver.destroyed, vec![dock, notification - 1]);
        assert!(engine.index(Kind::Notification).is_none());
    }

    #[test]
    fn create_uses_the_layer_the_spec_asks_for() {
        let (engine, driver) = engine();
        let by_kind = |kind: Kind| {
            let index = engine.index(kind).unwrap();
            driver.created[index].clone()
        };

        assert_eq!(by_kind(Kind::Wallpaper).layer, Layer::Background);
        assert_eq!(by_kind(Kind::Menubar).layer, Layer::Top);
        assert_eq!(by_kind(Kind::Window(1)).layer, Layer::Bottom);
    }
}
