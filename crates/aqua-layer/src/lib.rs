//! `aqua-layer`：layer-shell 多表面后端。
//!
//! 模块结构：
//!
//! | 模块 | 职责 | 平台 |
//! | --- | --- | --- |
//! | [`spec`] | 表面规格（层 / 锚点 / 留白 / 独占区 / 键盘三态） | 通用，可测 |
//! | [`lifecycle`] | 六条生命周期坑的状态机 | 通用，可测 |
//! | [`input_region`] | 可交互矩形 → `wl_region` 的合并与裁剪 | 通用，可测 |
//! | [`frame_clock`] | 跟合成器 frame callback 的帧节流 | 通用，可测 |
//! | [`renderer`] | 画布（圆角 / 渐变 / 预乘混合）+ shm 上屏 | 画布可测，shm 仅 Linux |
//! | [`event`] | 指针 / 键盘事件类型与码值映射、事件队列 | 通用，可测 |
//! | [`runtime`] | 输入翻译成 iced 事件 + iced 离屏渲染到画布 | 通用，可测 |
//! | [`wayland`] | 真正创建 `zwlr_layer_surface_v1` 的胶水 | 仅 Linux |

pub mod cursor;
pub mod event;
pub mod frame_clock;
pub mod input_region;
pub mod lifecycle;
pub mod renderer;
pub mod runtime;
pub mod spec;

#[cfg(target_os = "linux")]
pub mod wayland;

pub use cursor::{CursorImage, CursorShape};
pub use event::{ButtonState, EventQueue, InputEvent, Modifiers, MouseButton, ScrollDelta};
pub use frame_clock::{FrameClock, FrameTicket};
pub use input_region::{InputRegion, Rect};
pub use lifecycle::{CommitError, DestroyPlan, Reaction, SurfaceEvent, SurfaceLifecycle};
pub use renderer::{Canvas, Color, PaintError, PaintOutcome, PixelFormat, write_bmp};
pub use runtime::{ClipboardBackend, Element, RuntimeError, Theme, UiRuntime, to_iced};
pub use spec::{Anchor, Exclusive, KeyboardInteractivity, Layer, Margins, SurfaceSpec};

/// 外壳用到的表面清单（名字要稳定，规则与调试都靠它）
pub mod namespaces {
    pub const WALLPAPER: &str = "aqua-wallpaper";
    pub const MENUBAR: &str = "aqua-menubar";
    pub const DOCK: &str = "aqua-dock";
    pub const MENU: &str = "aqua-menu";
    pub const NOTIFICATION: &str = "aqua-notification";
    pub const CONTROL_CENTER: &str = "aqua-control-center";
    pub const SPOTLIGHT: &str = "aqua-spotlight";
}
