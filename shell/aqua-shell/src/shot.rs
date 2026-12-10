//! 无窗口出图：把某块表面（或整屏合成）用 `aqua-layer` 的 `UiRuntime` 渲成 BMP。
//!
//! 三个用途：
//!
//! 1. **视觉回归**：不依赖窗口、不抢焦点、不受 DPI 与遮挡影响，同一份代码永远
//!    出同一张图。以前只能靠 `PrintWindow` 截图，机器上换个缩放比例就全变了。
//! 2. **迁移前哨**：它走的就是 layer surface 的渲染路径（同一套视图 + 同一个
//!    `UiRuntime` + 同一套 `Canvas` 像素搬运）。
//! 3. **拆分验收**：`desktop` 这张图现在是**按表面一块块画完再拼起来的**，
//!    和单窗口那条老路径出图对齐，就说明拆分没丢层、没错位。
//!
//! 这也是为什么渲染器要先切到 `vello-cpu`：`iced::Renderer` 与
//! `aqua_layer::runtime::Renderer` 是同一个类型，视图才能原样递过去。

use std::path::Path;

use aqua_layer::{Canvas, Color, PixelFormat};

use crate::app::{App, view_h, view_w};
use crate::host::SurfaceHost;
use crate::surfaces::Kind;

/// 可单独出图的东西
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Area {
    /// 整屏：按表面一块块画完再拼起来（壁纸 + 窗口 + Dock + 菜单栏 + 浮层 + 通知）
    Desktop,
    /// 单块表面
    Surface(Kind),
}

impl Area {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "desktop" | "screen" => Some(Self::Desktop),
            "menubar" | "menu-bar" => Some(Self::Surface(Kind::Menubar)),
            // 副屏那条（需要 `AQUA_SHOT_SECOND=<宽度>` 先挂上第二块输出）
            "menubar2" | "menu-bar-2" => Some(Self::Surface(Kind::MenubarOn(1))),
            "dock" => Some(Self::Surface(Kind::Dock)),
            "dock-stack" | "stack" => Some(Self::Surface(Kind::DockStack)),
            "notification" | "notify" => Some(Self::Surface(Kind::Notification)),
            "wallpaper" => Some(Self::Surface(Kind::Wallpaper)),
            "menu" => Some(Self::Surface(Kind::Menu)),
            "control-center" | "cc" => Some(Self::Surface(Kind::ControlCenter)),
            // 状态格下拉（先 `AQUA_SHOT_STATUS=wifi` 摆好面板）
            "status-menu" | "status" => Some(Self::Surface(Kind::StatusMenu)),
            "spotlight" => Some(Self::Surface(Kind::Spotlight)),
            // 概览工作区导航条（需要 `AQUA_SHOT_OVERVIEW=1` 先摆好工作区快照）
            "workspace-bar" | "spaces" => Some(Self::Surface(Kind::WorkspaceBar)),
            _ => None,
        }
    }

    /// 这块表面在合成器里会拿到的逻辑尺寸
    pub fn size(self, host: &SurfaceHost) -> (u32, u32) {
        match self {
            Self::Desktop => (view_w() as u32, view_h() as u32),
            Self::Surface(kind) => host
                .rect(kind)
                .map(|rect| rect.pixel_size())
                .unwrap_or((1, 1)),
        }
    }
}

/// 渲染并写成 24 位 BMP。背景用全透明：真实上屏时下面压的是别的东西。
///
/// `scale` 只对单块表面生效（用来验收高分屏）：画布按物理像素开，布局仍按
/// 逻辑像素，和真实 `wp_fractional_scale_v1` 路径一致。整屏合成固定 1x。
pub fn shoot(area: Area, app: &App, path: &Path, scale: f32) -> Result<(), String> {
    let mut host = SurfaceHost::new();
    host.sync(app).map_err(|err| err.to_string())?;

    let (width, height) = area.size(&host);
    let scale = match area {
        Area::Desktop => 1.0,
        Area::Surface(_) if scale.is_finite() && scale >= 1.0 => scale.min(3.0),
        Area::Surface(_) => 1.0,
    };
    let width = (width as f32 * scale).round() as u32;
    let height = (height as f32 * scale).round() as u32;

    let mut pixels = vec![0u8; PixelFormat::Argb8888.stride(width) * height as usize];
    let mut canvas = Canvas::new(&mut pixels, width, height, PixelFormat::Argb8888)
        .map_err(|err| err.to_string())?;

    match area {
        Area::Desktop => host
            .composite(app, &mut canvas, Color::TRANSPARENT)
            .map_err(|err| err.to_string())?,
        Area::Surface(kind) => {
            // 单独一块表面时给个不透明底，否则整张图是透明的，看图的人会以为没画出来
            let background = match kind {
                Kind::Wallpaper => Color::TRANSPARENT,
                _ => Color::hex(0x101018),
            };
            host.render(app, kind, &mut canvas, background, scale)
                .map_err(|err| err.to_string())?;
        }
    }

    aqua_layer::write_bmp(&canvas, path).map_err(|err| err.to_string())?;
    Ok(())
}
