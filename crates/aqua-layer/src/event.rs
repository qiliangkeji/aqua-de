//! 输入事件：把 wayland 的 pointer / keyboard 事件翻成外壳能直接用的形状。
//!
//! 事件映射表在这里落地。和 `renderer.rs` 一样分成两半：
//!
//! - 事件类型本身、按钮码、修饰键位、滚动量的换算——纯数据，任何平台可测。
//! - 真正的 `wl_pointer` / `wl_keyboard` 接线在 `wayland.rs`，它只做「认人 + 填字段」。
//!
//! 一条重要的协议事实：**指针事件只会送给「输入区域命中的最上面那块表面」**。
//! 所以这里不需要自己做命中测试——`InputRegion` 设下去之后，透明处的点击
//! 合成器就直接漏给下面了。这也意味着「收不到事件」本身就是正确行为，
//! 不能当成 bug 去补。

/// 鼠标按钮。协议里给的是 Linux input 的 `BTN_*` 码，不是 0/1/2。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
    /// 其余按键原样保留（游戏鼠标的侧键、画笔的笔尖等）
    Other(u32),
}

impl MouseButton {
    /// `BTN_LEFT` = 0x110 … `BTN_TASK` = 0x117
    pub const fn from_evdev(code: u32) -> Self {
        match code {
            0x110 => MouseButton::Left,
            0x111 => MouseButton::Right,
            0x112 => MouseButton::Middle,
            0x113 => MouseButton::Back,
            0x114 => MouseButton::Forward,
            0x115 => MouseButton::Forward,
            0x116 => MouseButton::Back,
            other => MouseButton::Other(other),
        }
    }

    /// 交通灯那种「主按钮」判断
    pub const fn is_primary(self) -> bool {
        matches!(self, MouseButton::Left)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonState {
    Pressed,
    Released,
}

/// 键盘修饰键。字段名跟 SCTK / iced 都对得上，位序自己定（`bits()` 只用于比较）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    /// Windows 键 / Command 键
    pub logo: bool,
    pub caps_lock: bool,
    pub num_lock: bool,
}

impl Modifiers {
    pub const NONE: Modifiers = Modifiers {
        shift: false,
        ctrl: false,
        alt: false,
        logo: false,
        caps_lock: false,
        num_lock: false,
    };

    /// 只关心「按下时带没带这些修饰键」时的位集
    pub const fn bits(self) -> u8 {
        (self.shift as u8)
            | (self.ctrl as u8) << 1
            | (self.alt as u8) << 2
            | (self.logo as u8) << 3
            | (self.caps_lock as u8) << 4
            | (self.num_lock as u8) << 5
    }

    /// 从 `wl_keyboard.modifiers` 的 `depressed` 位掩码还原
    pub const fn from_depressed(depressed: u32) -> Self {
        use wayland_mods::*;
        Self {
            shift: depressed & SHIFT != 0,
            ctrl: depressed & CONTROL != 0,
            alt: depressed & MOD1 != 0,
            logo: depressed & MOD4 != 0,
            caps_lock: depressed & LOCK != 0,
            num_lock: depressed & MOD2 != 0,
        }
    }
}

/// `wl_keyboard.modifiers` 里的位序（和 xkb 的默认修饰键映射一致）
pub mod wayland_mods {
    pub const SHIFT: u32 = 1 << 0;
    pub const LOCK: u32 = 1 << 1;
    pub const CONTROL: u32 = 1 << 2;
    pub const MOD1: u32 = 1 << 3;
    pub const MOD2: u32 = 1 << 4;
    pub const MOD4: u32 = 1 << 6;
}

/// 滚轮 / 双指滚动。`pixels` 是连续量，`lines` 是格数，两者择一使用。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollDelta {
    pub pixels: (f32, f32),
    pub lines: (f32, f32),
}

impl ScrollDelta {
    pub const ZERO: ScrollDelta = ScrollDelta {
        pixels: (0.0, 0.0),
        lines: (0.0, 0.0),
    };

    /// 一帧里既没有像素增量也没有格数（只有 `stop` 标志时会这样）
    pub fn is_empty(&self) -> bool {
        self.pixels.0 == 0.0 && self.pixels.1 == 0.0 && self.lines.0 == 0.0 && self.lines.1 == 0.0
    }
}

/// 外壳收到的一条输入。`surface` 是 [`crate::wayland::LayerHost::create`] 返回的下标。
#[derive(Clone, Debug, PartialEq)]
pub enum InputEvent {
    /// 指针进入某块表面（坐标是表面内部的逻辑像素）
    PointerEnter {
        surface: usize,
        x: f32,
        y: f32,
    },
    PointerLeave {
        surface: usize,
    },
    PointerMotion {
        surface: usize,
        x: f32,
        y: f32,
    },
    PointerButton {
        surface: usize,
        x: f32,
        y: f32,
        button: MouseButton,
        state: ButtonState,
        serial: u32,
    },
    PointerAxis {
        surface: usize,
        x: f32,
        y: f32,
        delta: ScrollDelta,
    },
    /// 指针的**原始位移**（`zwp_relative_pointer_v1`），跟表面放在哪无关。
    ///
    /// 拖窗口只能用这个：绝对坐标是「合成器给的表面内坐标 + 我们算的表面原点」，
    /// 而合成器算表面内坐标时用的是它**上一次排版**的位置。我们一边改 margins
    /// 一边收绝对坐标，等于把窗口自己的位移又加了一遍——拖 100px 能跑 600px。
    /// 相对事件完全不经过表面原点，没有这条正反馈。
    PointerMotionRelative {
        dx: f32,
        dy: f32,
    },
    /// 外部应用拖着一份数据进了某块表面（`wl_data_device` 的 `enter`）。
    ///
    /// `mimes` 是源端声明的类型列表，外壳只挑自己认识的（`text/uri-list` /
    /// `text/plain*` / `image/*`）。拖动过程本身不传数据——Wayland 的 DnD
    /// 是「松手才建立 fd 传字节」，这也正好省掉每划过一像素就解析一次。
    DragEnter {
        surface: usize,
        x: f32,
        y: f32,
        mimes: Vec<String>,
    },
    /// 拖着东西在某块表面上移动（坐标是整屏逻辑坐标，和指针一致）
    DragMotion {
        surface: usize,
        x: f32,
        y: f32,
    },
    /// 拖出了某块表面（没松手）
    DragLeave {
        surface: usize,
    },
    /// 松手：数据已经读完。`mime` 是实际读的类型，`data` 是原始字节。
    ///
    /// 解析（`text/uri-list` → 路径）交给上层：`aqua-layer` 只认字节，
    /// 不认「文件」这个概念，Windows 侧也不会因为多了个 Linux 语义而变复杂。
    Drop {
        surface: usize,
        x: f32,
        y: f32,
        mime: String,
        data: Vec<u8>,
    },
    /// 键盘焦点进了某块表面（只有 `keyboard_interactivity` 是 OnDemand / Exclusive 才会有）
    FocusEnter {
        surface: usize,
    },
    FocusLeave {
        surface: usize,
    },
    Key {
        surface: usize,
        /// evdev raw code（`KEY_*`），做快捷键用这个，别用字符
        code: u32,
        /// 解释后的 keysym（`xkb::Keysym` 的原始值）
        keysym: u32,
        /// 这一下打出来的文字（无则 `None`，例如功能键、或 release 事件）
        text: Option<String>,
        state: ButtonState,
        modifiers: Modifiers,
    },
    ModifiersChanged {
        modifiers: Modifiers,
    },
    /// 输入法打开：之后可能收到 preedit / commit。
    ImeOpened,
    /// 正在组字。`cursor` 是字节区间，对应 iced 的 `Preedit`。
    ImePreedit {
        text: String,
        cursor: Option<(usize, usize)>,
    },
    /// 上屏：这段文字要插进当前焦点输入框。
    ImeCommit(String),
    /// 输入法关闭。
    ImeClosed,
}

impl InputEvent {
    /// 指针位置（整屏逻辑坐标）；键盘/焦点事件没有
    pub const fn position(&self) -> Option<(f32, f32)> {
        match self {
            InputEvent::PointerEnter { x, y, .. }
            | InputEvent::PointerMotion { x, y, .. }
            | InputEvent::PointerButton { x, y, .. }
            | InputEvent::PointerAxis { x, y, .. }
            | InputEvent::DragEnter { x, y, .. }
            | InputEvent::DragMotion { x, y, .. }
            | InputEvent::Drop { x, y, .. } => Some((*x, *y)),
            _ => None,
        }
    }

    /// 换一个宿主：目标表面改成 `surface`，指针坐标从整屏坐标减去表面原点。
    ///
    /// 外壳做「一块表面一个运行时」时，整屏坐标（合成器给的）要变成
    /// 表面内坐标（iced 要的）——所有表面共用这一个函数，别各写一遍。
    pub fn retarget(&self, surface: usize, dx: f32, dy: f32) -> Self {
        match self {
            InputEvent::PointerEnter { x, y, .. } => InputEvent::PointerEnter {
                surface,
                x: x - dx,
                y: y - dy,
            },
            InputEvent::PointerLeave { .. } => InputEvent::PointerLeave { surface },
            InputEvent::PointerMotion { x, y, .. } => InputEvent::PointerMotion {
                surface,
                x: x - dx,
                y: y - dy,
            },
            InputEvent::PointerButton {
                x,
                y,
                button,
                state,
                serial,
                ..
            } => InputEvent::PointerButton {
                surface,
                x: x - dx,
                y: y - dy,
                button: *button,
                state: *state,
                serial: *serial,
            },
            InputEvent::PointerAxis { x, y, delta, .. } => InputEvent::PointerAxis {
                surface,
                x: x - dx,
                y: y - dy,
                delta: *delta,
            },
            InputEvent::FocusEnter { .. } => InputEvent::FocusEnter { surface },
            InputEvent::FocusLeave { .. } => InputEvent::FocusLeave { surface },
            InputEvent::Key {
                code,
                keysym,
                text,
                state,
                modifiers,
                ..
            } => InputEvent::Key {
                surface,
                code: *code,
                keysym: *keysym,
                text: text.clone(),
                state: *state,
                modifiers: *modifiers,
            },
            InputEvent::ModifiersChanged { modifiers } => InputEvent::ModifiersChanged {
                modifiers: *modifiers,
            },
            InputEvent::PointerMotionRelative { dx, dy } => {
                InputEvent::PointerMotionRelative {
                    dx: *dx,
                    dy: *dy,
                }
            }
            // 拖放：坐标同样是整屏逻辑坐标，换算规则和指针完全一样。
            InputEvent::DragEnter { x, y, mimes, .. } => InputEvent::DragEnter {
                surface,
                x: x - dx,
                y: y - dy,
                mimes: mimes.clone(),
            },
            InputEvent::DragMotion { x, y, .. } => InputEvent::DragMotion {
                surface,
                x: x - dx,
                y: y - dy,
            },
            InputEvent::DragLeave { .. } => InputEvent::DragLeave { surface },
            InputEvent::Drop {
                x, y, mime, data, ..
            } => InputEvent::Drop {
                surface,
                x: x - dx,
                y: y - dy,
                mime: mime.clone(),
                data: data.clone(),
            },
            // 输入法事件不绑表面：合成器只把它发给当前键盘焦点上的 text-input。
            InputEvent::ImeOpened => InputEvent::ImeOpened,
            InputEvent::ImePreedit { text, cursor } => InputEvent::ImePreedit {
                text: text.clone(),
                cursor: *cursor,
            },
            InputEvent::ImeCommit(text) => InputEvent::ImeCommit(text.clone()),
            InputEvent::ImeClosed => InputEvent::ImeClosed,
        }
    }

    /// 这条事件属于哪块表面；`ModifiersChanged` 没有归属
    pub const fn surface(&self) -> Option<usize> {
        match self {
            InputEvent::PointerEnter { surface, .. }
            | InputEvent::PointerLeave { surface }
            | InputEvent::PointerMotion { surface, .. }
            | InputEvent::PointerButton { surface, .. }
            | InputEvent::PointerAxis { surface, .. }
            | InputEvent::FocusEnter { surface }
            | InputEvent::FocusLeave { surface }
            | InputEvent::Key { surface, .. }
            | InputEvent::DragEnter { surface, .. }
            | InputEvent::DragMotion { surface, .. }
            | InputEvent::DragLeave { surface }
            | InputEvent::Drop { surface, .. } => Some(*surface),
            InputEvent::ModifiersChanged { .. } => None,
            // 相对位移不属于任何表面（它跟指针在谁上面无关）
            InputEvent::PointerMotionRelative { .. } => None,
            // 输入法事件只给当前焦点，不需要按表面路由
            InputEvent::ImeOpened
            | InputEvent::ImePreedit { .. }
            | InputEvent::ImeCommit(_)
            | InputEvent::ImeClosed => None,
        }
    }
}

// ───────────────────────── 事件队列 ─────────────────────────

use std::collections::VecDeque;

/// 环形事件队列：wayland 回调往里塞，上层按需取。
///
/// 有上限是刻意的——shell 卡住一段时间后，攒下几千条陈旧 motion 毫无意义，
/// 丢掉最旧的比慢慢追上更好。
#[derive(Debug)]
pub struct EventQueue {
    events: VecDeque<InputEvent>,
    capacity: usize,
    dropped: u64,
}

impl Default for EventQueue {
    fn default() -> Self {
        Self::new(1024)
    }
}

impl EventQueue {
    pub fn new(capacity: usize) -> Self {
        Self {
            events: VecDeque::with_capacity(capacity),
            capacity,
            dropped: 0,
        }
    }

    pub fn push(&mut self, event: InputEvent) {
        if self.events.len() >= self.capacity {
            self.events.pop_front();
            self.dropped += 1;
        }
        self.events.push_back(event);
    }

    pub fn pop(&mut self) -> Option<InputEvent> {
        self.events.pop_front()
    }

    /// 丢掉排着的指针位置事件（`PointerMotion`），别的（按键、松手、滚轮）都留着。
    ///
    /// 只在「表面刚被挪过 + 已经和合成器往返过」之后调用：那一刻队列里的 motion
    /// 全是合成器按**旧**表面位置算出来的表面内坐标，套上刚更新的原点等于把位移
    /// 算了第二遍——拖窗口自激就是这么来的（真机：指针走 10px，窗口跳 420px）。
    ///
    /// 丢掉不心疼：`PointerMotion` 只是「指针现在在哪」，下一帧就会再来一条；
    /// 而且这批事件对应的画面我们本来也没提交过。
    pub fn drop_motion(&mut self) {
        self.events
            .retain(|event| !matches!(event, InputEvent::PointerMotion { .. }));
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// 因为队列满被丢掉的条数（调试用，别拿来做逻辑）
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_use_linux_input_codes() {
        assert_eq!(MouseButton::from_evdev(0x110), MouseButton::Left);
        assert_eq!(MouseButton::from_evdev(0x111), MouseButton::Right);
        assert_eq!(MouseButton::from_evdev(0x112), MouseButton::Middle);
        assert_eq!(MouseButton::from_evdev(0x113), MouseButton::Back);
        assert_eq!(MouseButton::from_evdev(0x114), MouseButton::Forward);
        assert_eq!(MouseButton::from_evdev(0x999), MouseButton::Other(0x999));
        assert!(MouseButton::Left.is_primary());
        assert!(!MouseButton::Right.is_primary());
    }

    #[test]
    fn depressed_mask_matches_xkb_modifier_layout() {
        // 只按 Ctrl：1<<2
        let mods = Modifiers::from_depressed(1 << 2);
        assert!(mods.ctrl);
        assert!(!mods.shift && !mods.alt && !mods.logo);

        // Ctrl + Shift + Super
        let mods = Modifiers::from_depressed((1 << 2) | (1 << 0) | (1 << 6));
        assert!(mods.ctrl && mods.shift && mods.logo);
        assert!(!mods.alt);
        assert_eq!(mods.bits(), 0b0000_1011);
    }

    #[test]
    fn empty_scroll_is_detectable() {
        assert!(ScrollDelta::ZERO.is_empty());
        assert!(
            !ScrollDelta {
                pixels: (0.0, -12.0),
                lines: (0.0, 0.0)
            }
            .is_empty()
        );
        assert!(
            !ScrollDelta {
                pixels: (0.0, 0.0),
                lines: (0.0, 3.0)
            }
            .is_empty()
        );
    }

    #[test]
    fn modifier_events_have_no_surface() {
        let event = InputEvent::ModifiersChanged {
            modifiers: Modifiers::NONE,
        };
        assert_eq!(event.surface(), None);

        let event = InputEvent::PointerMotion {
            surface: 2,
            x: 10.0,
            y: 4.0,
        };
        assert_eq!(event.surface(), Some(2));
    }

    #[test]
    fn queue_drops_oldest_when_full() {
        let mut queue = EventQueue::new(2);
        for x in 0..3 {
            queue.push(InputEvent::PointerMotion {
                surface: 0,
                x: x as f32,
                y: 0.0,
            });
        }
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.dropped(), 1);
        // 最旧那条（x = 0）应该被挤掉
        match queue.pop() {
            Some(InputEvent::PointerMotion { x, .. }) => assert_eq!(x, 1.0),
            other => panic!("拿到的是 {other:?}"),
        }
    }

    #[test]
    fn queue_is_fifo() {
        let mut queue = EventQueue::default();
        queue.push(InputEvent::FocusEnter { surface: 0 });
        queue.push(InputEvent::FocusLeave { surface: 0 });
        assert_eq!(queue.pop(), Some(InputEvent::FocusEnter { surface: 0 }));
        assert_eq!(queue.pop(), Some(InputEvent::FocusLeave { surface: 0 }));
        assert_eq!(queue.pop(), None);
        assert!(queue.is_empty());
    }

    #[test]
    fn retarget_moves_pointer_coordinates_into_a_surface() {
        // 整屏 (300, 200) 上的一个点击，落到原点在 (180, 801) 的 Dock 上
        let event = InputEvent::PointerButton {
            surface: 9,
            x: 300.0,
            y: 820.0,
            button: MouseButton::Left,
            state: ButtonState::Pressed,
            serial: 11,
        };

        let local = event.retarget(3, 180.0, 801.0);

        assert_eq!(local.surface(), Some(3), "归属要换成目标表面");
        assert_eq!(local.position(), Some((120.0, 19.0)));
    }

    #[test]
    fn retarget_leaves_keyboard_and_modifiers_alone() {
        let key = InputEvent::Key {
            surface: 1,
            code: 38,
            keysym: 0x61,
            text: Some("a".to_string()),
            state: ButtonState::Pressed,
            modifiers: Modifiers::NONE,
        };

        let moved = key.retarget(4, 100.0, 50.0);
        assert_eq!(moved.surface(), Some(4));
        assert_eq!(moved.position(), None, "键盘事件没有坐标");

        // 修饰键没有归属，retarget 之后仍然没有
        let mods = InputEvent::ModifiersChanged {
            modifiers: Modifiers::NONE,
        };
        assert_eq!(mods.retarget(2, 0.0, 0.0).surface(), None);
    }
}
