//! 材质：Pixso `Materials` 页的玻璃 / 阴影 / 分隔线。
//!
//! iced 没有 `backdrop_blur`，所以这里只输出半透明色块 +
//! 边缘高光 + 阴影；真正的背景模糊由合成器 glass pass 负责。视觉上靠
//! 「上亮下暗的两段渐变 + 1px 白色描边」模拟 27 的 Liquid Glass。

use aqua_theme::{Aqua, Elevation};
use iced::widget::container;
use iced::{Background, Border, Color, Shadow, Vector, gradient};

/// 竖直渐变（上 → 下）
pub fn vertical(top: Color, bottom: Color) -> Background {
    Background::Gradient(gradient::Gradient::Linear(
        gradient::Linear::new(std::f32::consts::PI / 2.0)
            .add_stop(0.0, top)
            .add_stop(1.0, bottom),
    ))
}

/// 纯色背景
pub fn solid(color: Color) -> Background {
    Background::Color(color)
}

/// 玻璃面板：用于菜单、控制中心、通知。
pub fn material(aqua: Aqua, radius: f32, elevation: Elevation) -> container::Style {
    let (top, bottom) = aqua.glass();
    let (offset_y, blur, alpha, _) = elevation.primary();

    container::Style {
        background: Some(vertical(top, bottom)),
        border: Border {
            color: aqua.palette.glass_edge,
            width: 1.0,
            radius: radius.into(),
        },
        shadow: Shadow {
            color: Color {
                a: alpha,
                ..Color::BLACK
            },
            offset: Vector::new(0.0, offset_y),
            blur_radius: blur,
        },
        text_color: Some(aqua.text()),
        snap: false,
    }
}

/// 几乎不透的玻璃：给「背后可能是任意内容」的面板用。
///
/// 合成器只给菜单栏 / Dock 开 `background-effect blur`（见 `niri-config/config.kdl`），
/// 剪贴板浮层、polkit 卡片背后可能正好是一篇白底文档或一张亮图。0.62 的白
/// 玻璃叠白文档 = 字和字糊在一起，所以这里把 `glass()` 的两段色按自身 alpha
/// 混到 `window_bg` 上，再统一抬到 0.97 ——观感还是玻璃，但正文读得清。
pub fn opaque_material(aqua: Aqua, radius: f32, elevation: Elevation) -> container::Style {
    let (top, bottom) = aqua.glass();
    let base = aqua.palette.window_bg;
    let flush = |color: Color| Color {
        r: color.r * color.a + base.r * (1.0 - color.a),
        g: color.g * color.a + base.g * (1.0 - color.a),
        b: color.b * color.a + base.b * (1.0 - color.a),
        a: 0.97,
    };
    let mut style = material(aqua, radius, elevation);
    style.background = Some(vertical(flush(top), flush(bottom)));
    style
}

/// 深色玻璃（Dock）：设计稿是 #454545 → #1A1A1A 渐变再叠一层白。
pub fn dark_material(_aqua: Aqua, radius: f32, elevation: Elevation) -> container::Style {
    let (offset_y, blur, alpha, _) = elevation.primary();

    container::Style {
        background: Some(vertical(
            Color::from_rgba(0.34, 0.34, 0.34, 0.62),
            Color::from_rgba(0.10, 0.10, 0.10, 0.62),
        )),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.24),
            width: 1.0,
            radius: radius.into(),
        },
        shadow: Shadow {
            color: Color {
                a: (alpha + 0.15).min(0.75),
                ..Color::BLACK
            },
            offset: Vector::new(0.0, offset_y * 0.2),
            blur_radius: blur * 0.4,
        },
        text_color: Some(Color::WHITE),
        snap: false,
    }
}

/// 窗口背板：不透明，带外投影
pub fn window_surface(aqua: Aqua, radius: f32) -> container::Style {
    let (offset_y, blur, alpha, _) = Elevation::Window.primary();

    container::Style {
        background: Some(solid(aqua.palette.window_bg)),
        border: Border {
            color: aqua.palette.separator,
            width: 1.0,
            radius: radius.into(),
        },
        shadow: Shadow {
            color: Color {
                a: alpha,
                ..Color::BLACK
            },
            offset: Vector::new(0.0, offset_y),
            blur_radius: blur,
        },
        text_color: Some(aqua.text()),
        snap: false,
    }
}

/// 无背景、仅用于排版
pub fn plain() -> container::Style {
    container::Style::default()
}

/// 单侧圆角（左竖条 / 右竖条），用于窗口侧栏
pub fn rounded_corners(radius: f32, left: bool) -> Border {
    let r = iced::border::Radius {
        top_left: if left { radius } else { 0.0 },
        top_right: if left { 0.0 } else { radius },
        bottom_right: if left { 0.0 } else { radius },
        bottom_left: if left { radius } else { 0.0 },
    };

    Border {
        color: Color::TRANSPARENT,
        width: 0.0,
        radius: r,
    }
}

/// 分隔线
pub fn hairline(aqua: Aqua) -> container::Style {
    container::Style {
        background: Some(solid(aqua.palette.separator)),
        ..container::Style::default()
    }
}
