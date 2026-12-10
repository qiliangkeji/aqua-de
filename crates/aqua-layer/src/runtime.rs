//! 运行时：把 `aqua-layer` 的输入喂给 iced，再把 iced 画出来的像素交给 `Canvas`。
//!
//! 这是最后一层。前面几块各自成立：
//!
//! ```text
//! wayland.rs ──InputEvent──▶ runtime::to_iced ──iced::Event──▶ UserInterface
//!                                                                      │
//! renderer.rs ◀──── vello_cpu::RenderContext::render（直接写 Canvas）◀──┘
//! ```
//!
//! 两个刻意的选择：
//!
//! 1. **渲染器用 `iced_vello_cpu`（纯 CPU），不是 wgpu**。这台开发机没有 `/dev/dri`，
//!    Vulkan 起不来；vello_cpu 是纯软件光栅化，正好又实现了
//!    `iced_core::renderer::Headless`（可以离屏截图），这条路径不需要窗口。
//! 2. **不自己实现 `Renderer` trait**。那个 trait 有 `draw_quad` / `draw_text` / 图层
//!    裁剪一整套，自己写等于重写 iced 的图形栈。这里只做「像素搬运」：
//!    iced 画进 `RenderContext`，再直接光栅进 `Canvas` 的预乘 BGRA 缓冲，
//!    中间不再经过整帧 `screenshot()` 和逐像素换通道。
//!
//! 事件翻译是纯函数（[`to_iced`]），所以它在 Windows 上也有单测；真正的
//! `UserInterface` 驱动在 [`UiRuntime`] 里。

use std::fmt;
use std::sync::Arc;

use iced_core::{
    Event, Point, Size, clipboard,
    keyboard::{self, Key, Location, Modifiers as IcedModifiers, key},
    mouse, renderer, shell, window,
};
use iced_runtime::{UserInterface, user_interface};

use crate::{
    event::{ButtonState, InputEvent, Modifiers, ScrollDelta},
    input_region::Rect,
    renderer::{Canvas, Color, PaintError},
};

/// 外壳统一用这一套 renderer / theme，免得每处都写四五个泛型参数
pub type Renderer = iced_vello_cpu::Renderer;
pub type Theme = iced_core::Theme;
pub type Element<'a, Message> = iced_core::Element<'a, Message, Theme, Renderer>;

// ───────────────────────── 事件翻译 ─────────────────────────

/// 一条 `InputEvent` 可能翻成多条 iced 事件（比如「点下」要先把光标挪过去）
pub fn to_iced(event: &InputEvent) -> Vec<Event> {
    match event {
        InputEvent::PointerEnter { x, y, .. } => vec![
            Event::Mouse(mouse::Event::CursorEntered),
            Event::Mouse(mouse::Event::CursorMoved {
                position: Point::new(*x, *y),
            }),
        ],
        InputEvent::PointerLeave { .. } => vec![Event::Mouse(mouse::Event::CursorLeft)],
        InputEvent::PointerMotion { x, y, .. } => vec![Event::Mouse(mouse::Event::CursorMoved {
            position: Point::new(*x, *y),
        })],
        InputEvent::PointerButton {
            x,
            y,
            button,
            state,
            ..
        } => {
            let button = to_iced_button(*button);
            vec![
                // 光标得先到位，否则 iced 会拿旧位置判 hover
                Event::Mouse(mouse::Event::CursorMoved {
                    position: Point::new(*x, *y),
                }),
                Event::Mouse(match state {
                    ButtonState::Pressed => mouse::Event::ButtonPressed(button),
                    ButtonState::Released => mouse::Event::ButtonReleased(button),
                }),
            ]
        }
        InputEvent::PointerAxis { x, y, delta, .. } => vec![
            // 同理：滚动是在「指针底下」发生的，位置得先同步给 iced
            Event::Mouse(mouse::Event::CursorMoved {
                position: Point::new(*x, *y),
            }),
            Event::Mouse(mouse::Event::WheelScrolled {
                delta: to_iced_scroll(*delta),
            }),
        ],
        InputEvent::FocusEnter { .. } => vec![Event::Window(window::Event::Focused)],
        InputEvent::FocusLeave { .. } => vec![Event::Window(window::Event::Unfocused)],
        // 拖放不翻成 iced 事件：iced 的 widget 树没有「外部数据丢进来」这个概念。
        // 外壳自己按 `InputEvent::Drop` 处理（见 `aqua-shell/src/drop.rs`）；
        // 拖动过程中的 enter/motion/leave 同理只为「高亮落点」准备，这里不发。
        InputEvent::DragEnter { .. }
        | InputEvent::DragMotion { .. }
        | InputEvent::DragLeave { .. }
        | InputEvent::Drop { .. } => Vec::new(),
        InputEvent::ModifiersChanged { modifiers } => vec![Event::Keyboard(
            keyboard::Event::ModifiersChanged(to_iced_modifiers(*modifiers)),
        )],
        InputEvent::Key {
            code,
            keysym,
            text,
            state,
            modifiers,
            ..
        } => {
            let key = to_iced_key(*keysym, text.as_deref());
            let physical = to_iced_physical(*code);
            let modifiers = to_iced_modifiers(*modifiers);
            // 控制字符不是能显示的文字：Ctrl+D 的 text 是 "\u{4}"，
            // 但快捷键看的是 key = 'd' + modifiers.ctrl
            let text = text
                .as_deref()
                .filter(|text| !text.chars().any(char::is_control))
                .map(Into::into);

            vec![Event::Keyboard(match state {
                ButtonState::Pressed => keyboard::Event::KeyPressed {
                    key: key.clone(),
                    modified_key: key,
                    physical_key: physical,
                    location: Location::Standard,
                    modifiers,
                    text,
                    repeat: false,
                },
                ButtonState::Released => keyboard::Event::KeyReleased {
                    key: key.clone(),
                    modified_key: key,
                    physical_key: physical,
                    location: Location::Standard,
                    modifiers,
                },
            })]
        }
        // 相对位移只给外壳的拖拽几何用（`App` 自己算），iced 的 widget 树
        // 要的是绝对坐标，这条翻不出东西
        InputEvent::PointerMotionRelative { .. } => Vec::new(),
        InputEvent::ImeOpened => vec![Event::InputMethod(iced_core::input_method::Event::Opened)],
        InputEvent::ImePreedit { text, cursor } => vec![Event::InputMethod(
            iced_core::input_method::Event::Preedit(
                text.clone(),
                cursor.map(|(start, end)| start..end),
            ),
        )],
        InputEvent::ImeCommit(text) => vec![Event::InputMethod(
            iced_core::input_method::Event::Commit(text.clone()),
        )],
        InputEvent::ImeClosed => vec![Event::InputMethod(iced_core::input_method::Event::Closed)],
    }
}

pub fn to_iced_button(button: crate::event::MouseButton) -> mouse::Button {
    use crate::event::MouseButton;
    match button {
        MouseButton::Left => mouse::Button::Left,
        MouseButton::Right => mouse::Button::Right,
        MouseButton::Middle => mouse::Button::Middle,
        MouseButton::Back => mouse::Button::Back,
        MouseButton::Forward => mouse::Button::Forward,
        MouseButton::Other(_) => mouse::Button::Other(u16::MAX),
    }
}

pub fn to_iced_scroll(delta: ScrollDelta) -> mouse::ScrollDelta {
    // 方向要取反：`wl_pointer.axis` 正值是「向下滚」（内容往上走），
    // 而 `iced`／`winit` 的 `ScrollDelta` 沿用 macOS 习惯，正值是「向上滚」。
    // 真机实测：不取反时滚轮上下颠倒（往下滚 5 格，列表反而跳回顶部）。
    // 有格数就用格数（滚轮），否则按像素（触控板）。
    if delta.lines != (0.0, 0.0) {
        mouse::ScrollDelta::Lines {
            x: -delta.lines.0,
            y: -delta.lines.1,
        }
    } else {
        mouse::ScrollDelta::Pixels {
            x: -delta.pixels.0,
            y: -delta.pixels.1,
        }
    }
}

pub fn to_iced_modifiers(modifiers: Modifiers) -> IcedModifiers {
    let mut out = IcedModifiers::empty();
    out.set(IcedModifiers::SHIFT, modifiers.shift);
    out.set(IcedModifiers::CTRL, modifiers.ctrl);
    out.set(IcedModifiers::ALT, modifiers.alt);
    out.set(IcedModifiers::LOGO, modifiers.logo);
    out
}

/// keysym → iced 的 `Key`。
///
/// 优先用 keysym（可打印 ASCII 直接当字符），因为 `text` 在带 Ctrl 时是控制字符，
/// 拿它当键名会把 Ctrl+D 变成 `Character("\u{4}")`，快捷键就永远匹配不上。
pub fn to_iced_key(keysym: u32, text: Option<&str>) -> Key {
    if let Some(ch) = printable_ascii(keysym) {
        return Key::Character(ch.to_string().into());
    }
    if let Some(named) = keysym_to_named(keysym) {
        return Key::Named(named);
    }
    if let Some(text) = text.filter(|text| !text.chars().any(char::is_control)) {
        return Key::Character(text.into());
    }
    Key::Unidentified
}

fn printable_ascii(keysym: u32) -> Option<char> {
    // 0x20..=0x7e 与 ASCII 一一对应
    match keysym {
        0x20..=0x7e => char::from_u32(keysym),
        _ => None,
    }
}

/// 只覆盖外壳真正用得到的键；其余留给 `Key::Unidentified`
pub fn keysym_to_named(keysym: u32) -> Option<key::Named> {
    use key::Named;
    Some(match keysym {
        0xff1b => Named::Escape,
        0xff0d => Named::Enter,
        0xff09 => Named::Tab,
        0xff08 => Named::Backspace,
        0xffff => Named::Delete,
        0xff51 => Named::ArrowLeft,
        0xff52 => Named::ArrowUp,
        0xff53 => Named::ArrowRight,
        0xff54 => Named::ArrowDown,
        0xff50 => Named::Home,
        0xff57 => Named::End,
        0xff55 => Named::PageUp,
        0xff56 => Named::PageDown,
        0xff63 => Named::Insert,
        0xffe1 | 0xffe2 => Named::Shift,
        0xffe3 | 0xffe4 => Named::Control,
        0xffe9 | 0xffea => Named::Alt,
        0xffeb | 0xffec => Named::Super,
        0xffe5 => Named::CapsLock,
        _ => return None,
    })
}

/// evdev 扫描码 → iced 的物理键位。用不到全表，够外壳做快捷键判断即可。
pub fn to_iced_physical(code: u32) -> key::Physical {
    use key::Code;
    let code = match code {
        1 => Code::Escape,
        2 => Code::Digit1,
        3 => Code::Digit2,
        4 => Code::Digit3,
        5 => Code::Digit4,
        6 => Code::Digit5,
        7 => Code::Digit6,
        8 => Code::Digit7,
        9 => Code::Digit8,
        10 => Code::Digit9,
        11 => Code::Digit0,
        12 => Code::Minus,
        13 => Code::Equal,
        14 => Code::Backspace,
        15 => Code::Tab,
        16 => Code::KeyQ,
        17 => Code::KeyW,
        18 => Code::KeyE,
        19 => Code::KeyR,
        20 => Code::KeyT,
        21 => Code::KeyY,
        22 => Code::KeyU,
        23 => Code::KeyI,
        24 => Code::KeyO,
        25 => Code::KeyP,
        26 => Code::BracketLeft,
        27 => Code::BracketRight,
        28 => Code::Enter,
        29 => Code::ControlLeft,
        30 => Code::KeyA,
        31 => Code::KeyS,
        32 => Code::KeyD,
        33 => Code::KeyF,
        34 => Code::KeyG,
        35 => Code::KeyH,
        36 => Code::KeyJ,
        37 => Code::KeyK,
        38 => Code::KeyL,
        39 => Code::Semicolon,
        40 => Code::Quote,
        41 => Code::Backquote,
        42 => Code::ShiftLeft,
        43 => Code::Backslash,
        44 => Code::KeyZ,
        45 => Code::KeyX,
        46 => Code::KeyC,
        47 => Code::KeyV,
        48 => Code::KeyB,
        49 => Code::KeyN,
        50 => Code::KeyM,
        51 => Code::Comma,
        52 => Code::Period,
        53 => Code::Slash,
        54 => Code::ShiftRight,
        55 => Code::NumpadMultiply,
        56 => Code::AltLeft,
        57 => Code::Space,
        58 => Code::CapsLock,
        59 => Code::F1,
        60 => Code::F2,
        61 => Code::F3,
        62 => Code::F4,
        63 => Code::F5,
        64 => Code::F6,
        65 => Code::F7,
        66 => Code::F8,
        67 => Code::F9,
        68 => Code::F10,
        87 => Code::F11,
        88 => Code::F12,
        96 => Code::NumpadEnter,
        97 => Code::ControlRight,
        100 => Code::AltRight,
        102 => Code::Home,
        103 => Code::ArrowUp,
        104 => Code::PageUp,
        105 => Code::ArrowLeft,
        106 => Code::ArrowRight,
        107 => Code::End,
        108 => Code::ArrowDown,
        109 => Code::PageDown,
        110 => Code::Insert,
        111 => Code::Delete,
        125 => Code::SuperLeft,
        126 => Code::SuperRight,
        // 认不出来的原样带上（xkb keycode = evdev + 8），保证按下和抬起能配对
        other => return key::Physical::Unidentified(key::NativeCode::Xkb(other + 8)),
    };
    key::Physical::Code(code)
}

// ───────────────────────── 颜色 ─────────────────────────

pub fn to_iced_color(color: Color) -> iced_core::Color {
    iced_core::Color {
        r: color.r as f32 / 255.0,
        g: color.g as f32 / 255.0,
        b: color.b as f32 / 255.0,
        a: color.a as f32 / 255.0,
    }
}

// ───────────────────────── 运行时 ─────────────────────────

#[derive(Debug)]
pub enum RuntimeError {
    /// 这台机器上没有任何可用的离屏渲染后端
    NoRenderer,
    /// 画布 / 尺寸问题
    Paint(PaintError),
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RuntimeError::NoRenderer => write!(f, "创建离屏渲染器失败（没有可用的图形后端）"),
            RuntimeError::Paint(err) => write!(f, "{err}"),
        }
    }
}

impl From<PaintError> for RuntimeError {
    fn from(value: PaintError) -> Self {
        RuntimeError::Paint(value)
    }
}

impl std::error::Error for RuntimeError {}

/// 系统剪贴板后端。
///
/// `iced` 的 `text_input` / `image::viewer` 等控件不会直接碰系统剪贴板：
/// 它们在 `UserInterface::update` 里留下 `Clipboard` 请求，等宿主兑现。
/// 以前这一层把请求丢掉了，所以只有外壳自己走桥的编辑器/备忘录能用；
/// 现在由宿主注入一个后端，这一层统一读写，所有 iced 控件都受益。
pub trait ClipboardBackend: Send + Sync {
    fn read(&self, kind: clipboard::Kind) -> Result<clipboard::Content, clipboard::Error>;

    fn write(&self, content: &clipboard::Content) -> Result<(), clipboard::Error>;
}

/// 一块表面上的 iced 界面：负责建 widget 树、吃事件、出像素。
pub struct UiRuntime<Message> {
    size: Size,
    theme: Theme,
    cache: user_interface::Cache,
    renderer: Renderer,
    /// 复用的 CPU 光栅目标：每帧 `screenshot()` 会新建 5–23 MB 的 RenderContext
    /// 和整帧 Vec，再逐像素换通道；这里改成直接画进 Canvas 的 BGRA 缓冲。
    render_ctx: vello_cpu::RenderContext,
    resources: vello_cpu::Resources,
    /// `render_ctx` 当前的物理像素尺寸；尺寸变了才 reset_and_resize。
    render_size: (u16, u16),
    /// 当前 RenderContext 的线程数。小表面（Dock/菜单）不值得开线程池。
    render_threads: u16,
    /// 上一帧的图层快照：这一帧只光栅化真正变化的矩形。
    damage: Option<iced_vello_cpu::Snapshot>,
    messages: shell::Bus<Message>,
    cursor: mouse::Cursor,
    text_color: iced_core::Color,
    /// 最近一帧 widget 树报出来的指针形状（外壳拿它去设 wayland 光标）
    interaction: mouse::Interaction,
    /// 最近一帧 widget 树请求的输入法状态（文本输入框获得焦点时会是 Enabled）
    input_method: iced_core::InputMethod,
    /// 系统剪贴板；`None` 时保持旧行为（丢弃 iced 的剪贴板请求）
    clipboard: Option<Arc<dyn ClipboardBackend>>,
}

/// 根据表面大小挑光栅线程数：Dock/菜单这类几十万像素以下的表面，
/// 单独建 rayon 线程池的唤醒成本比画本身还高；桌面/窗口才开 4 线程。
fn render_thread_count(width: u16, height: u16) -> u16 {
    let pixels = u32::from(width) * u32::from(height);
    // 大表面最多开 4 个光栅线程：vello 每个 RenderContext 会自建一套
    // rayon 线程池 + 每线程 strip 缓冲，而外壳有壁纸/桌面/多扇窗好几块表面，
    // 全按 8 核开 7 个会把线程和缓冲翻倍。4 个在 8 核上已经能吃到大部分
    // 并行收益；2 核机器则按实际核数退（`available_parallelism()-1`），
    // 不再像以前写死 4 那样超订。
    if pixels >= 400_000 {
        vello_cpu::RenderSettings::default().num_threads.min(4)
    } else {
        0
    }
}

fn render_context(width: u16, height: u16) -> (vello_cpu::RenderContext, u16) {
    let threads = render_thread_count(width, height);
    let settings = vello_cpu::RenderSettings {
        num_threads: threads,
        ..Default::default()
    };
    (
        vello_cpu::RenderContext::new_with(width, height, settings),
        threads,
    )
}

impl<Message> UiRuntime<Message> {
    /// 建一个离屏的 iced 运行时。`vello-cpu` 是纯软件后端，不需要 GPU / 窗口。
    pub fn new(width: u32, height: u32) -> Result<Self, RuntimeError> {
        let settings = renderer::Settings::default();

        // `Headless::new` 是 async 的（wgpu 要等适配器），CPU 后端其实同步返回
        let renderer = iced_futures::futures::executor::block_on(
            <Renderer as renderer::Headless>::new(settings, Some("vello-cpu")),
        )
        .ok_or(RuntimeError::NoRenderer)?;

        let (render_w, render_h) = (width.max(1) as u16, height.max(1) as u16);
        let (render_ctx, render_threads) = render_context(render_w, render_h);

        Ok(Self {
            size: Size::new(width as f32, height as f32),
            theme: Theme::Dark,
            cache: user_interface::Cache::new(),
            renderer,
            render_ctx,
            resources: vello_cpu::Resources::new(),
            render_size: (render_w, render_h),
            render_threads,
            damage: None,
            messages: shell::Bus::new(),
            cursor: mouse::Cursor::Unavailable,
            text_color: iced_core::Color::WHITE,
            interaction: mouse::Interaction::default(),
            input_method: iced_core::InputMethod::Disabled,
            clipboard: None,
        })
    }

    /// 注入系统剪贴板后端；同一块表面只建一次。
    pub fn set_clipboard_backend(&mut self, backend: Arc<dyn ClipboardBackend>) {
        self.clipboard = Some(backend);
    }

    /// 换主题。浅色主题用黑字，深色用白字；外壳要更准确就用 [`Self::set_text_color`]
    pub fn set_theme(&mut self, theme: Theme) {
        self.text_color = if matches!(theme, Theme::Light) {
            iced_core::Color::BLACK
        } else {
            iced_core::Color::WHITE
        };
        self.theme = theme;
    }

    pub fn set_text_color(&mut self, color: iced_core::Color) {
        self.text_color = color;
    }

    /// 光标在不在本表面、在哪个点（外壳做 hover 提示时要用）
    pub fn cursor_position(&self) -> Option<Point> {
        self.cursor.position()
    }

    pub const fn size(&self) -> Size {
        self.size
    }

    /// 最近一帧 widget 树报出来的指针形状。
    ///
    /// 外壳把它翻成 [`crate::CursorShape`] 再调 `LayerHost::set_cursor`。
    /// 没有事件时保留上一次的值——指针没动，形状就不该跳。
    pub const fn interaction(&self) -> mouse::Interaction {
        self.interaction
    }

    /// 最近一帧的输入法请求。外壳据此对当前焦点表面发送
    /// `zwp_text_input_v3.enable/disable`，并把光标矩形报给输入法候选框。
    pub fn input_method(&self) -> &iced_core::InputMethod {
        &self.input_method
    }

    /// 合成器给了新尺寸
    pub fn resize(&mut self, width: u32, height: u32) {
        self.size = Size::new(width as f32, height as f32);
    }

    /// 亮一次整屏重画：下一次 `render_at` 不再拿上一帧做 damage 比较。
    ///
    /// 壁纸是静态表面，首帧如果因为输出/资源还没就绪画成黑的，后面没有事件
    /// 会再弄脏它。外壳启动补画时必须调这个，否则 `Dirty::All` 只是“再画一遍”，
    /// iced 的 damage 仍然是空的，一帧像素都不会写。
    pub fn invalidate(&mut self) {
        self.damage = None;
    }

    /// 喂一批 iced 事件，返回 widget 产生的消息
    pub fn update<'a>(&mut self, element: Element<'a, Message>, events: &[Event]) -> Vec<Message>
    where
        Message: 'a,
    {
        // 光标位置是 iced 判断 hover 的依据，得在 update 之前同步。
        // 离开表面要清成 `Unavailable`，否则按钮会一直亮着（合成器已经把光标挪走了）
        for event in events {
            match event {
                Event::Mouse(mouse::Event::CursorMoved { position }) => {
                    self.cursor = mouse::Cursor::Available(*position);
                }
                Event::Mouse(mouse::Event::CursorLeft) => {
                    self.cursor = mouse::Cursor::Unavailable;
                }
                _ => {}
            }
        }

        let mut ui = UserInterface::build(
            element,
            self.size,
            std::mem::take(&mut self.cache),
            &mut self.renderer,
        );

        // `update` 的返回值里有 widget 树认为「指针现在该长什么样」；
        // 这是光标形状的唯一来源（按钮 → 手、输入框 → I 型、窗口边 → 缩放箭头）。
        let (mut state, _statuses) = ui.update(
            &window::Headless,
            &shell::Waker::noop(),
            events,
            self.cursor,
            &mut self.renderer,
            &mut self.messages,
        );

        // 把这一帧留下的剪贴板请求兑现成系统读写，再把结果作为
        // `Event::Clipboard` 喂回同一棵 widget 树——`text_input` 的粘贴、
        // 图片查看器的复制都靠这条回路。最多两轮：控件通常在一轮里就消费完，
        // 设上限是为了防止某个控件反复发请求把 UI 线程卡死。
        if let Some(backend) = self.clipboard.clone() {
            for _ in 0..2 {
                let requests = match &state {
                    user_interface::State::Updated { clipboard, .. } => clipboard.clone(),
                    _ => break,
                };

                if requests.reads.is_empty() && requests.write.is_none() {
                    break;
                }

                let mut replies = Vec::with_capacity(requests.reads.len() + 1);
                for kind in requests.reads {
                    let result = backend.read(kind).map(Arc::new);
                    replies.push(Event::Clipboard(clipboard::Event::Read(result)));
                }
                if let Some(content) = requests.write {
                    let result = backend.write(&content);
                    replies.push(Event::Clipboard(clipboard::Event::Written(result)));
                }

                let (next, _) = ui.update(
                    &window::Headless,
                    &shell::Waker::noop(),
                    &replies,
                    self.cursor,
                    &mut self.renderer,
                    &mut self.messages,
                );
                state = next;
            }
        }

        if let user_interface::State::Updated {
            mouse_interaction,
            input_method,
            ..
        } = state
        {
            self.interaction = mouse_interaction;
            self.input_method = input_method;
        }
        self.cache = ui.into_cache();
        self.messages.drain().map(|(message, _)| message).collect()
    }

    /// 把焦点交给某个 widget（按 `Id` 找，例如 Spotlight 的输入框）。
    ///
    /// iced 里的正路是 `Task::focus(id)`，但那要宿主跑 executor；这一层不跑
    /// `Task`（[`Self::update`] 把 actions 丢掉了），所以直接对刚建好的 widget
    /// 树跑一次 focus 操作。焦点状态留在 `cache` 里，下一帧重建时接着用——
    /// 只要 widget 树的结构不变（`Id` 不变），光标就不会掉。
    pub fn focus<'a>(&mut self, element: Element<'a, Message>, id: iced_core::widget::Id)
    where
        Message: 'a,
    {
        let mut ui = UserInterface::build(
            element,
            self.size,
            std::mem::take(&mut self.cache),
            &mut self.renderer,
        );

        ui.operate(
            &self.renderer,
            // 操作不产生消息，`T` 用 `()` 就够（`dyn Operation` 就是 `Operation<()>`）
            &mut iced_core::widget::operation::focusable::focus::<()>(id.clone()),
        );

        // 光标挪到末尾：新建的输入框会先被 `overwrite` 成外部传进来的值，
        // 那个操作把光标放在开头——接着打字就插到第一个字前面去了。
        ui.operate(
            &self.renderer,
            &mut iced_core::widget::operation::text_input::move_cursor_to_end::<()>(id),
        );

        self.cache = ui.into_cache();
    }

    /// 画一帧到 `canvas`（尺寸必须和运行时一致）
    pub fn render<'a>(
        &mut self,
        element: Element<'a, Message>,
        canvas: &mut Canvas<'_>,
        background: Color,
    ) -> Result<(), RuntimeError>
    where
        Message: 'a,
    {
        self.render_at(element, canvas, background, 1.0)
    }

    /// 按 `scale` 倍渲染：画布是**物理像素**（逻辑尺寸 × scale）。
    ///
    /// 布局仍然全用逻辑像素（`self.size`），缩放发生在最后一步截图：iced 的
    /// `screenshot` 会带上 application scale，文字与圆角都按物理尺寸重新光栅化，
    /// 不是把 1x 图放大——这正是高分屏去糊的关键。
    pub fn render_at<'a>(
        &mut self,
        element: Element<'a, Message>,
        canvas: &mut Canvas<'_>,
        background: Color,
        scale: f32,
    ) -> Result<(), RuntimeError>
    where
        Message: 'a,
    {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let (width, height) = canvas.size();

        // 逻辑尺寸 = 物理尺寸 / scale。宿主每轮按逻辑矩形 resize 过，这里
        // 正常情况下是空操作；只在外界尺寸真的变了（configure、缩放切换）
        // 时兜底，保证布局跟画布一致。
        let logical = Size::new(width as f32 / scale, height as f32 / scale);
        if (logical.width - self.size.width).abs() > 0.5
            || (logical.height - self.size.height).abs() > 0.5
        {
            self.resize(
                logical.width.round().max(1.0) as u32,
                logical.height.round().max(1.0) as u32,
            );
        }

        let mut ui = UserInterface::build(
            element,
            self.size,
            std::mem::take(&mut self.cache),
            &mut self.renderer,
        );

        // 先过一个 RedrawRequested，widget 才有机会刷新自己的缓存。
        // 这一步产生的消息留在 bus 里，下一次 `update` 会一起交出去，不丢。
        let _ = ui.update(
            &window::Headless,
            &shell::Waker::noop(),
            &[Event::Window(window::Event::RedrawRequested(
                iced_core::time::Instant::now(),
            ))],
            self.cursor,
            &mut self.renderer,
            &mut self.messages,
        );

        ui.draw(
            &mut self.renderer,
            &self.theme,
            &renderer::Style {
                text_color: self.text_color,
            },
            self.cursor,
        );

        self.cache = ui.into_cache();

        // 直接把这一帧光栅进 Canvas 的 BGRA 缓冲：
        //   - RenderContext / Resources 复用，不再每帧 new 5–23 MB；
        //   - 不再走 `screenshot()` 的整帧 Vec + 逐像素换通道；
        //   - 只在本帧真正画到的像素上做一次 R/B 交换。
        let (width, height) = canvas.size();
        let (render_w, render_h) = (width.max(1) as u16, height.max(1) as u16);
        let desired_threads = render_thread_count(render_w, render_h);
        if self.render_threads != desired_threads {
            let (context, threads) = render_context(render_w, render_h);
            self.render_ctx = context;
            self.render_threads = threads;
            self.render_size = (render_w, render_h);
            self.damage = None;
        } else if self.render_size != (render_w, render_h) {
            self.render_ctx.reset_and_resize(render_w, render_h);
            self.render_size = (render_w, render_h);
            self.damage = None;
        }
        self.render_ctx.reset();

        let viewport = iced_graphics::Viewport::with_physical_size(
            Size::new(width, height),
            renderer::Scale {
                window: 1.0,
                application: scale,
            },
        );
        let background = to_iced_color(background);

        // 图层比较必须在 `draw` 之前做：`damage` 读的是本帧已经构建好的
        // 图层，`draw` 只负责把它编码成 vello 路径。
        let damage = if !canvas.is_frame_started() {
            // 新画布没有上一帧可保留：整块画，别只画 iced 的局部 damage。
            vec![iced_core::Rectangle::with_size(viewport.logical_size())]
        } else {
            match &self.damage {
                Some(previous) => self.renderer.damage(previous, &viewport, background),
                None => vec![iced_core::Rectangle::with_size(viewport.logical_size())],
            }
        };

        // iced 的 damage 是逻辑坐标；Canvas / wl_shm 要物理像素。
        // 只把真正变化的矩形并进画布，wayland 那边就不再整面收/整面上传。
        let logical = viewport.logical_size();
        let full = damage.iter().any(|rect| {
            rect.x <= 0.0
                && rect.y <= 0.0
                && rect.x + rect.width >= logical.width
                && rect.y + rect.height >= logical.height
        });
        if full {
            canvas.mark_full();
        } else {
            for rect in &damage {
                let x0 = (rect.x * scale).floor().max(0.0) as i32;
                let y0 = (rect.y * scale).floor().max(0.0) as i32;
                let x1 = ((rect.x + rect.width) * scale).ceil() as i32;
                let y1 = ((rect.y + rect.height) * scale).ceil() as i32;
                canvas.add_damage(Rect::new(x0, y0, x1 - x0, y1 - y0));
            }
        }

        let need = width as usize * height as usize * 4;
        let buffer = canvas.bytes_mut();
        self.renderer.draw_damaged(
            &mut self.render_ctx,
            &mut self.resources,
            &viewport,
            background,
            &mut buffer[..need],
            &damage,
        );
        self.damage = Some(self.renderer.snapshot(background));

        // vello_cpu 的 PixmapMut 输出本来就是 wl_shm 要的预乘 BGRA
        // （旧链路 screenshot() + blit_rgba() 各换一次通道，正好抵消）；
        // 这里直接留在 Canvas 里，一次拷贝都不做。
        Ok(())
    }

    /// 量一块视图在 `max` 之内想要多大，**不画、也不改运行器自己的尺寸**。
    ///
    /// 浮层表面（菜单、控制中心、Spotlight）的高度由内容决定，而 layer surface
    /// 必须在 `create` 之前就把尺寸报给合成器——所以先在离屏这里跑一遍 layout。
    /// 做法和 `UserInterface::build` 完全一样（`tree.diff` → `widget.layout`），
    /// 只是把结果从 `tree.size` 读出来，不建画布。
    ///
    /// `max` 给上界而不是无穷大：有 `Fill` 高度的视图在无穷大里会量出无穷大，
    /// 给个屏幕大小反而能拿到「撑满屏幕」这种答案，和真机一致。
    pub fn measure<'a>(&mut self, element: Element<'a, Message>, max: iced_core::Size) -> Size
    where
        Message: 'a,
    {
        use iced_core::{Widget, layout, widget};

        let mut element = element;
        let mut tree = widget::Tree::new(&element);

        tree.diff(&mut element);
        element.layout(
            &mut tree,
            &self.renderer,
            &layout::Limits::new(Size::ZERO, max),
        );

        tree.size
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::MouseButton;
    use crate::renderer::PixelFormat;
    use iced_core::widget::Widget;

    #[test]
    fn identical_frames_only_damage_the_changed_pixels() {
        let mut runtime = UiRuntime::<()>::new(200, 100).unwrap();
        let mut pixels = vec![0u8; 200 * 100 * 4];

        let view = || -> Element<'_, ()> {
            iced_widget::container(iced_widget::text("hello"))
                .width(200.0)
                .height(100.0)
                ._boxed()
        };

        {
            let mut canvas =
                Canvas::new(&mut pixels, 200, 100, PixelFormat::Argb8888).unwrap();
            canvas.begin_frame();
            runtime
                .render(view(), &mut canvas, Color::WHITE)
                .expect("first frame");
            assert!(!canvas.damage().is_empty(), "第一帧必须整块画");
        }

        {
            let mut canvas =
                Canvas::new(&mut pixels, 200, 100, PixelFormat::Argb8888).unwrap();
            canvas.begin_frame();
            runtime
                .render(view(), &mut canvas, Color::WHITE)
                .expect("second frame");
            assert!(
                canvas.damage().is_empty(),
                "同一棵树重画不应该产生脏区，实际 {:?}",
                canvas.damage()
            );
        }
    }

    #[test]
    fn motion_becomes_cursor_moved() {
        let events = to_iced(&InputEvent::PointerMotion {
            surface: 0,
            x: 12.0,
            y: 7.5,
        });
        assert_eq!(events.len(), 1);
        match &events[0] {
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                assert_eq!(*position, Point::new(12.0, 7.5));
            }
            other => panic!("拿到 {other:?}"),
        }
    }

    #[test]
    fn press_moves_cursor_first_then_presses() {
        let events = to_iced(&InputEvent::PointerButton {
            surface: 0,
            x: 40.0,
            y: 10.0,
            button: MouseButton::Left,
            state: ButtonState::Pressed,
            serial: 7,
        });
        assert_eq!(events.len(), 2, "先挪光标再按下，否则 hover 状态是错的");
        assert!(matches!(
            events[0],
            Event::Mouse(mouse::Event::CursorMoved { .. })
        ));
        assert!(matches!(
            events[1],
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
        ));
    }

    #[test]
    fn scroll_prefers_lines_when_present() {
        assert_eq!(
            to_iced_scroll(ScrollDelta {
                pixels: (0.0, -40.0),
                lines: (0.0, -3.0),
            }),
            mouse::ScrollDelta::Lines { x: 0.0, y: 3.0 },
            "滚轮给的是格数，别换算成像素；方向要取反"
        );
        assert_eq!(
            to_iced_scroll(ScrollDelta {
                pixels: (1.5, -8.0),
                lines: (0.0, 0.0),
            }),
            mouse::ScrollDelta::Pixels { x: -1.5, y: 8.0 },
            "触控板只有像素量，方向同样取反"
        );
    }

    #[test]
    fn modifiers_map_to_bitflags() {
        let modifiers = to_iced_modifiers(Modifiers {
            shift: true,
            ctrl: true,
            alt: false,
            logo: false,
            caps_lock: true,
            num_lock: false,
        });
        assert!(modifiers.shift());
        assert!(modifiers.control());
        assert!(!modifiers.alt());
        assert!(!modifiers.logo());
    }

    /// 这条是接 Ctrl+D 换肤的前提：不能把控制字符当成键名
    #[test]
    fn ctrl_d_still_reads_as_character_d() {
        assert_eq!(to_iced_key(0x64, Some("\u{4}")), Key::Character("d".into()));

        // 但 text 字段不能把控制字符塞进去
        let events = to_iced(&InputEvent::Key {
            surface: 0,
            code: 32,
            keysym: 0x64,
            text: Some("\u{4}".into()),
            state: ButtonState::Pressed,
            modifiers: Modifiers {
                ctrl: true,
                ..Modifiers::NONE
            },
        });
        match &events[0] {
            Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                text,
                modifiers,
                physical_key,
                ..
            }) => {
                assert_eq!(*key, Key::Character("d".into()));
                assert_eq!(*text, None, "控制字符不该出现在 text 里");
                assert!(modifiers.control());
                assert!(
                    matches!(physical_key, key::Physical::Code(key::Code::KeyD)),
                    "拿到 {physical_key:?}"
                );
            }
            other => panic!("拿到 {other:?}"),
        }
    }

    #[test]
    fn named_keys_use_keysyms_not_text() {
        assert_eq!(to_iced_key(0xff1b, None), Key::Named(key::Named::Escape));
        assert_eq!(to_iced_key(0xff52, None), Key::Named(key::Named::ArrowUp));
        // 空格是可打印 ASCII，走字符分支
        assert_eq!(to_iced_key(0x20, Some(" ")), Key::Character(" ".into()));
        // 认不出来就 Unidentified，别瞎猜
        assert_eq!(to_iced_key(0x0100_0000, None), Key::Unidentified);
    }

    #[test]
    fn unknown_evdev_codes_keep_their_scancode() {
        match to_iced_physical(200) {
            key::Physical::Unidentified(key::NativeCode::Xkb(code)) => {
                assert_eq!(code, 208, "xkb keycode = evdev + 8");
            }
            other => panic!("拿到 {other:?}"),
        }
        assert!(matches!(
            to_iced_physical(30),
            key::Physical::Code(key::Code::KeyA)
        ));
    }

    /// 这条不是测翻译，是测「谁在维护光标状态」：离开表面后必须清掉，
    /// 否则 iced 认为光标还停在按钮上，hover 会一直亮着。
    #[test]
    fn leaving_the_surface_clears_the_cursor() {
        use iced_widget::core::widget::Widget;

        #[derive(Debug)]
        enum Message {}

        let mut runtime: UiRuntime<Message> = match UiRuntime::new(64, 32) {
            Ok(runtime) => runtime,
            // 没有渲染后端的环境（比如无头 CI）跳过，不当失败
            Err(_) => return,
        };

        let enter = to_iced(&InputEvent::PointerEnter {
            surface: 0,
            x: 8.0,
            y: 4.0,
        });
        let _ = runtime.update(iced_widget::text("x")._boxed(), &enter);
        assert_eq!(runtime.cursor_position(), Some(Point::new(8.0, 4.0)));

        let leave = to_iced(&InputEvent::PointerLeave { surface: 0 });
        let _ = runtime.update(iced_widget::text("x")._boxed(), &leave);
        assert_eq!(runtime.cursor_position(), None, "离开后不该还留着旧坐标");
    }

    /// iced 的剪贴板请求必须由宿主兑现，再把结果喂回控件。
    /// 这条用真的 `text_input` 走一遍「⌘V → 读剪贴板 → 粘贴」。
    #[test]
    fn clipboard_read_is_replayed_into_text_input() {
        use iced_widget::core::widget::Widget;

        #[derive(Debug, Clone, PartialEq)]
        enum Message {
            Input(String),
        }

        struct FakeClipboard;

        impl ClipboardBackend for FakeClipboard {
            fn read(&self, kind: clipboard::Kind) -> Result<clipboard::Content, clipboard::Error> {
                assert_eq!(kind, clipboard::Kind::Text);
                Ok(clipboard::Content::Text("pasted".into()))
            }

            fn write(&self, _content: &clipboard::Content) -> Result<(), clipboard::Error> {
                Ok(())
            }
        }

        let mut runtime: UiRuntime<Message> = match UiRuntime::new(240, 40) {
            Ok(runtime) => runtime,
            Err(_) => return,
        };
        runtime.set_clipboard_backend(Arc::new(FakeClipboard));

        let view = || {
            iced_widget::text_input("", "")
                .id("clipboard-test")
                .on_input(Message::Input)
                ._boxed()
        };

        runtime.focus(
            view(),
            iced_core::widget::Id::new("clipboard-test"),
        );

        let messages = runtime.update(
            view(),
            &[Event::Keyboard(keyboard::Event::KeyPressed {
                key: Key::Character("v".into()),
                modified_key: Key::Character("v".into()),
                physical_key: key::Physical::Code(key::Code::KeyV),
                location: Location::Standard,
                modifiers: IcedModifiers::CTRL,
                text: None,
                repeat: false,
            })],
        );

        assert!(
            messages.iter().any(|message| {
                matches!(message, Message::Input(text) if text == "pasted")
            }),
            "⌘V 应该把剪贴板内容粘进输入框，实际消息：{messages:?}"
        );
    }

    /// `render_at` 的 scale 必须真的作用到物理画布：2x 时逻辑铺满等于物理
    /// 铺满，而不是内容只画在左上角四分之一、其余留空。
    #[test]
    fn rendering_at_scale_two_fills_the_physical_canvas() {
        use crate::renderer::PixelFormat;
        use iced_widget::core::widget::Widget;
        use iced_widget::core::{Background, Color as IcedColor, Length};

        #[derive(Debug)]
        enum Message {}

        let mut runtime: UiRuntime<Message> = match UiRuntime::new(64, 32) {
            Ok(runtime) => runtime,
            Err(_) => return,
        };

        let view = iced_widget::container(
            iced_widget::Space::new()
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .style(|_| iced_widget::container::Style {
            background: Some(Background::Color(IcedColor::from_rgb(0.0, 1.0, 0.0))),
            ..Default::default()
        })
        .width(Length::Fill)
        .height(Length::Fill);

        let mut pixels = vec![0u8; PixelFormat::Xrgb8888.stride(128) * 64];
        let mut canvas = Canvas::new(&mut pixels, 128, 64, PixelFormat::Xrgb8888).unwrap();
        runtime
            .render_at(view._boxed(), &mut canvas, Color::TRANSPARENT, 2.0)
            .unwrap();

        let pixel = |x: usize, y: usize| {
            let stride = PixelFormat::Xrgb8888.stride(128) as usize;
            let index = y * stride + x * 4;
            [pixels[index], pixels[index + 1], pixels[index + 2]]
        };
        // XRGB8888 是 BGRA 字节序：绿色看第 2 个字节
        assert!(pixel(120, 56)[1] > 200, "右下角也要铺到：{:?}", pixel(120, 56));
        assert!(pixel(4, 4)[1] > 200, "左上角当然要铺到");
    }
}
