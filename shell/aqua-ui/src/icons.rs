//! 矢量图标：用 canvas 直接画，不依赖字体图标，任意缩放不失真。
//!
//! 对应「右侧图标 16×16 / 间距 12」与指示点尺寸。

use std::sync::OnceLock;

use iced::advanced::image;
use iced::widget::canvas::{self, Frame, Geometry, Path, Stroke};
use iced::{Color, Element, Length, Point, Rectangle, Renderer, Size, Theme, mouse};

use crate::IntoElement;

/// 线宽基准
const W: f32 = 1.4;

/// 菜单栏 / 开机 / 关于本机共用的品牌图形。
///
/// 菜单栏只有 15~17px，直接用全彩 SVG 会糊成一团，所以在小尺寸下使用
/// 由同一张 SVG 导出的白色剪影；全彩版本用于 About 等大图。
const BRAND_MARK_WHITE: &[u8] = include_bytes!("../../../assets/brand/aqua-mark-white.png");

/// 同一个剪影的黑色版本：菜单栏墨色跟着壁纸走，亮壁纸上要黑标。
///
/// 由白色剪影取 alpha、RGB 归零生成（256 方，17px 下仍有 15 倍采样）。
const BRAND_MARK_INK: &[u8] = include_bytes!("../../../assets/brand/aqua-mark-ink.png");

fn brand_mark_white() -> image::Handle {
    static HANDLE: OnceLock<image::Handle> = OnceLock::new();
    HANDLE
        .get_or_init(|| image::Handle::from_bytes(BRAND_MARK_WHITE))
        .clone()
}

fn brand_mark_ink() -> image::Handle {
    static HANDLE: OnceLock<image::Handle> = OnceLock::new();
    HANDLE
        .get_or_init(|| image::Handle::from_bytes(BRAND_MARK_INK))
        .clone()
}

fn rounded(rect: Rectangle, radius: f32) -> Path {
    Path::rounded_rectangle(rect.position(), rect.size(), radius.into())
}

/// 一个图标
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    Wifi,
    /// 弱信号：只画最内一圈弧 + 圆点（菜单栏按 `LinkGlyph` 分档）
    WifiWeak,
    /// 无线关闭：一道斜杠压在三圈弧上
    WifiOff,
    Search,
    ControlCenter,
    Battery,
    /// 电池按百分比分档；菜单栏不再永远画同一格。
    BatteryEmpty,
    BatteryQuarter,
    BatteryHalf,
    BatteryThreeQuarters,
    BatteryFull,
    Speaker,
    ChevronRight,
    ChevronDown,
    /// 关闭（通知右上角的 ×）
    Close,
    Apple,
    Play,
    Pause,
    /// 上一首 / 下一首（媒体键，控制中心用）
    Previous,
    Next,
    Sun,
    Moon,
    Plus,
    Check,
    /// 实心圆点：设计稿菜单里 `Item with Symbol` 的符号
    Dot,
    // ── Finder 侧栏 / 设置 / 托盘用的那批 ──────────────────────────────────
    Folder,
    Documents,
    Home,
    Desktop,
    Download,
    Cloud,
    Trash,
    Tag,
    Clock,
    Shared,
    Network,
    Lock,
    User,
    Grid,
    Calculator,
    Gear,
    Bluetooth,
    Airdrop,
    /// 推出（Finder 侧栏的外接卷）
    Eject,
}

/// 把 `Glyph` 画在给定区域里。
pub fn draw(frame: &mut Frame, glyph: Glyph, area: Rectangle, color: Color) {
    let size = area.size();
    let u = size.width.min(size.height);
    let cx = area.x + size.width / 2.0;
    let cy = area.y + size.height / 2.0;
    let c = Point::new(cx, cy);

    match glyph {
        Glyph::Wifi | Glyph::WifiWeak | Glyph::WifiOff => {
            let rings: &[f32] = if matches!(glyph, Glyph::WifiWeak) {
                &[0.22]
            } else {
                &[0.58, 0.40, 0.22]
            };
            wifi(
                frame,
                cx,
                cy,
                u,
                color,
                rings,
                matches!(glyph, Glyph::WifiOff),
            );
        }
        Glyph::Search => {
            let r = u * 0.28;
            let center = Point::new(cx - u * 0.06, cy - u * 0.06);
            frame.stroke(
                &Path::circle(center, r),
                Stroke::default().with_width(W + 0.2).with_color(color),
            );
            let a = std::f32::consts::FRAC_PI_4;
            let start = Point::new(center.x + r * a.cos(), center.y + r * a.sin());
            let end = Point::new(cx + u * 0.30, cy + u * 0.30);
            let mut p = Path::new(|b| {
                b.move_to(start);
                b.line_to(end);
            });
            frame.stroke(
                &mut p,
                Stroke::default()
                    .with_width(W + 0.3)
                    .with_color(color)
                    .with_line_cap(canvas::LineCap::Round),
            );
        }
        Glyph::ControlCenter => {
            // macOS 的「两个开关」：上面那条是空心胶囊 + 左端实心旋钮，
            // 下面那条是实心胶囊 + 右端挖空旋钮（不是两条一样粗的空心胶囊）。
            let w = u * 0.82;
            let h = u * 0.36;
            let gap = u * 0.19;
            let left = cx - w / 2.0;
            let r = h / 2.0;
            // 旋钮比胶囊内高再小一圈，实心那条挖出来的洞才不会啃到外沿
            let knob = r - W;

            let top = Rectangle::new(Point::new(left, cy - gap / 2.0 - h), Size::new(w, h));
            let bottom = Point::new(left, cy + gap / 2.0);

            frame.stroke(
                &rounded(top, r),
                Stroke::default().with_width(W).with_color(color),
            );
            frame.fill(
                &Path::circle(Point::new(left + r, cy - gap / 2.0 - r), knob),
                color,
            );

            // 实心胶囊上挖一个洞：两条子路径 + EvenOdd 填充（旋钮就是那个洞）
            frame.fill(
                &Path::new(|b| {
                    b.rounded_rectangle(bottom, Size::new(w, h), r.into());
                    b.circle(Point::new(left + w - r, cy + gap / 2.0 + r), knob);
                    b.close();
                }),
                canvas::Fill {
                    style: canvas::Style::Solid(color),
                    rule: canvas::fill::Rule::EvenOdd,
                },
            );
        }
        Glyph::Battery
        | Glyph::BatteryEmpty
        | Glyph::BatteryQuarter
        | Glyph::BatteryHalf
        | Glyph::BatteryThreeQuarters
        | Glyph::BatteryFull => {
            let w = u * 0.80;
            let h = u * 0.40;
            let rect = Rectangle::new(Point::new(cx - w / 2.0, cy - h / 2.0), Size::new(w, h));
            frame.stroke(
                &rounded(rect, 2.5),
                Stroke::default().with_width(1.1).with_color(color),
            );
            let fill = match glyph {
                Glyph::BatteryEmpty => 0.06,
                Glyph::BatteryQuarter => 0.28,
                Glyph::BatteryHalf => 0.52,
                Glyph::BatteryThreeQuarters => 0.76,
                _ => 0.94,
            };
            let inner = Rectangle::new(
                Point::new(cx - w / 2.0 + 1.7, cy - h / 2.0 + 1.7),
                Size::new((w - 3.4) * fill, h - 3.4),
            );
            frame.fill(&rounded(inner, 1.2), color);
        }
        Glyph::Speaker => {
            let s = u * 0.30;
            let mut p = Path::new(|b| {
                b.move_to(Point::new(cx - s * 1.6, cy - s * 0.5));
                b.line_to(Point::new(cx - s * 0.6, cy - s * 0.5));
                b.line_to(Point::new(cx + s * 0.3, cy - s * 1.0));
                b.line_to(Point::new(cx + s * 0.3, cy + s * 1.0));
                b.line_to(Point::new(cx - s * 0.6, cy + s * 0.5));
                b.line_to(Point::new(cx - s * 1.6, cy + s * 0.5));
                b.close();
            });
            frame.fill(&mut p, color);
            for (i, r) in [0.55f32, 0.80].iter().enumerate() {
                let rr = s * *r;
                let mut arc = Path::new(|b| {
                    let steps = 16;
                    let start = -0.9;
                    let end = 0.9;
                    for k in 0..=steps {
                        let a = start + (end - start) * (k as f32 / steps as f32);
                        let pt = Point::new(cx + s * 0.4 + rr * a.cos(), cy + rr * a.sin());
                        if k == 0 {
                            b.move_to(pt);
                        } else {
                            b.line_to(pt);
                        }
                    }
                });
                frame.stroke(
                    &mut arc,
                    Stroke::default()
                        .with_width(W - 0.1)
                        .with_color(color)
                        .with_line_cap(canvas::LineCap::Round),
                );
                let _ = i;
            }
        }
        Glyph::ChevronRight => {
            let s = u * 0.18;
            let mut p = Path::new(|b| {
                b.move_to(Point::new(cx - s * 0.5, cy - s));
                b.line_to(Point::new(cx + s * 0.5, cy));
                b.line_to(Point::new(cx - s * 0.5, cy + s));
            });
            frame.stroke(
                &mut p,
                Stroke::default()
                    .with_width(W)
                    .with_color(color)
                    .with_line_cap(canvas::LineCap::Round)
                    .with_line_join(canvas::LineJoin::Round),
            );
        }
        Glyph::ChevronDown => {
            let s = u * 0.16;
            let mut p = Path::new(|b| {
                b.move_to(Point::new(cx - s, cy - s * 0.6));
                b.line_to(Point::new(cx, cy + s * 0.6));
                b.line_to(Point::new(cx + s, cy - s * 0.6));
            });
            frame.stroke(
                &mut p,
                Stroke::default()
                    .with_width(W - 0.2)
                    .with_color(color)
                    .with_line_cap(canvas::LineCap::Round)
                    .with_line_join(canvas::LineJoin::Round),
            );
        }
        Glyph::Close => {
            let s = u * 0.20;
            let mut p = Path::new(|b| {
                b.move_to(Point::new(cx - s, cy - s));
                b.line_to(Point::new(cx + s, cy + s));
                b.move_to(Point::new(cx + s, cy - s));
                b.line_to(Point::new(cx - s, cy + s));
            });
            frame.stroke(
                &mut p,
                Stroke::default()
                    .with_width(W)
                    .with_color(color)
                    .with_line_cap(canvas::LineCap::Round),
            );
        }
        Glyph::Apple => {
            // 系统品牌标：由 assets/brand/aqua-mark.svg 导出的剪影。
            // SVG 是 1024 方图，图形本身留了约 10% 安全边距，所以这里按正方形
            // 放置，不再另加缩放；小尺寸下也能保持笔画和负空间。
            //
            // 剪影只有白 / 黑两版：这个图标不是描边图形，tint 不了，只能按
            // 传进来的墨色深浅选版本。菜单栏在亮壁纸上下发黑墨，这里就画黑的，
            // 否则米白栏上会浮一个看不见的白苹果。
            let side = u.min(size.width).min(size.height);
            let bounds = Rectangle::new(
                Point::new(cx - side * 0.5, cy - side * 0.5),
                Size::new(side, side),
            );
            let mark = if color.r + color.g + color.b > 1.5 {
                brand_mark_white()
            } else {
                brand_mark_ink()
            };
            frame.draw_image(bounds, image::Image::new(mark));
        }
        Glyph::Play => {
            let s = u * 0.30;
            let mut p = Path::new(|b| {
                b.move_to(Point::new(cx - s * 0.55, cy - s));
                b.line_to(Point::new(cx + s * 0.9, cy));
                b.line_to(Point::new(cx - s * 0.55, cy + s));
                b.close();
            });
            frame.fill(&mut p, color);
        }
        Glyph::Pause => {
            let w = u * 0.10;
            let h = u * 0.30;
            frame.fill(
                &rounded(
                    Rectangle::new(Point::new(cx - w * 2.0, cy - h), Size::new(w, h * 2.0)),
                    1.0,
                ),
                color,
            );
            frame.fill(
                &rounded(
                    Rectangle::new(Point::new(cx + w, cy - h), Size::new(w, h * 2.0)),
                    1.0,
                ),
                color,
            );
        }
        Glyph::Previous => {
            let s = u * 0.24;
            // 两个左向三角 + 左侧竖条
            for off in [0.0, -u * 0.26] {
                let mut p = Path::new(|b| {
                    b.move_to(Point::new(cx + s * 0.9 + off, cy - s));
                    b.line_to(Point::new(cx - s * 0.1 + off, cy));
                    b.line_to(Point::new(cx + s * 0.9 + off, cy + s));
                    b.close();
                });
                frame.fill(&mut p, color);
            }
            frame.fill(
                &rounded(
                    Rectangle::new(
                        Point::new(cx - u * 0.40, cy - s),
                        Size::new(u * 0.07, s * 2.0),
                    ),
                    1.0,
                ),
                color,
            );
        }
        Glyph::Next => {
            let s = u * 0.24;
            // 两个右向三角 + 右侧竖条
            for off in [0.0, u * 0.26] {
                let mut p = Path::new(|b| {
                    b.move_to(Point::new(cx - s * 0.9 + off, cy - s));
                    b.line_to(Point::new(cx + s * 0.1 + off, cy));
                    b.line_to(Point::new(cx - s * 0.9 + off, cy + s));
                    b.close();
                });
                frame.fill(&mut p, color);
            }
            frame.fill(
                &rounded(
                    Rectangle::new(
                        Point::new(cx + u * 0.33, cy - s),
                        Size::new(u * 0.07, s * 2.0),
                    ),
                    1.0,
                ),
                color,
            );
        }
        Glyph::Sun => {
            let r = u * 0.16;
            frame.fill(&Path::circle(c, r), color);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::FRAC_PI_4;
                let inner = r * 1.7;
                let outer = r * 2.4;
                let mut p = Path::new(|b| {
                    b.move_to(Point::new(cx + inner * a.cos(), cy + inner * a.sin()));
                    b.line_to(Point::new(cx + outer * a.cos(), cy + outer * a.sin()));
                });
                frame.stroke(
                    &mut p,
                    Stroke::default()
                        .with_width(W - 0.1)
                        .with_color(color)
                        .with_line_cap(canvas::LineCap::Round),
                );
            }
        }
        Glyph::Moon => {
            let r = u * 0.30;
            let mut p = Path::new(|b| {
                let steps = 40;
                let start = std::f32::consts::PI * 0.42;
                let end = std::f32::consts::PI * 1.58;
                for k in 0..=steps {
                    let a = start + (end - start) * (k as f32 / steps as f32);
                    let pt = Point::new(cx + r * a.cos(), cy + r * a.sin());
                    if k == 0 {
                        b.move_to(pt);
                    } else {
                        b.line_to(pt);
                    }
                }
                let r2 = r * 0.86;
                let c2 = Point::new(cx + r * 0.42, cy);
                for k in 0..=steps {
                    let a = end - (end - start) * (k as f32 / steps as f32);
                    b.line_to(Point::new(c2.x + r2 * a.cos(), c2.y + r2 * a.sin()));
                }
                b.close();
            });
            frame.fill(&mut p, color);
        }
        Glyph::Plus => {
            let s = u * 0.26;
            let mut p = Path::new(|b| {
                b.move_to(Point::new(cx - s, cy));
                b.line_to(Point::new(cx + s, cy));
                b.move_to(Point::new(cx, cy - s));
                b.line_to(Point::new(cx, cy + s));
            });
            frame.stroke(
                &mut p,
                Stroke::default()
                    .with_width(W + 0.2)
                    .with_color(color)
                    .with_line_cap(canvas::LineCap::Round),
            );
        }
        Glyph::Check => {
            let s = u * 0.28;
            let mut p = Path::new(|b| {
                b.move_to(Point::new(cx - s, cy + s * 0.05));
                b.line_to(Point::new(cx - s * 0.25, cy + s * 0.7));
                b.line_to(Point::new(cx + s, cy - s * 0.65));
            });
            frame.stroke(
                &mut p,
                Stroke::default()
                    .with_width(W + 0.3)
                    .with_color(color)
                    .with_line_cap(canvas::LineCap::Round)
                    .with_line_join(canvas::LineJoin::Round),
            );
        }
        Glyph::Dot => {
            let r = u * 0.16;
            frame.fill(&Path::circle(Point::new(cx, cy), r), color);
        }
        // ── 下面这批替代原来的符号字体（见 `Glyph` 的注释）────────────────────
        Glyph::Folder => {
            // 身子 + 左边那个标签头，两块同色叠在一起就是一个文件夹
            let w = u * 0.86;
            let h = u * 0.56;
            let left = cx - w / 2.0;
            let top = cy - h / 2.0 + u * 0.07;

            frame.fill(
                &rounded(
                    Rectangle::new(Point::new(left, top + h * 0.28), Size::new(w, h * 0.82)),
                    u * 0.10,
                ),
                color,
            );
            frame.fill(
                &rounded(
                    Rectangle::new(Point::new(left, top), Size::new(w * 0.46, h * 0.42)),
                    u * 0.09,
                ),
                color,
            );
        }
        Glyph::Documents => {
            // 一页纸：右上角折角 + 两条文字线
            let w = u * 0.56;
            let h = u * 0.72;
            let left = cx - w / 2.0;
            let top = cy - h / 2.0;
            let fold = w * 0.34;
            let mut p = Path::new(|b| {
                b.move_to(Point::new(left, top));
                b.line_to(Point::new(left + w - fold, top));
                b.line_to(Point::new(left + w, top + fold));
                b.line_to(Point::new(left + w, top + h));
                b.line_to(Point::new(left, top + h));
                b.close();
            });
            frame.stroke(
                &mut p,
                Stroke::default()
                    .with_width(W * 0.85)
                    .with_color(color)
                    .with_line_join(canvas::LineJoin::Round),
            );
            let mut fold_line = Path::new(|b| {
                b.move_to(Point::new(left + w - fold, top));
                b.line_to(Point::new(left + w - fold, top + fold));
                b.line_to(Point::new(left + w, top + fold));
            });
            frame.stroke(
                &mut fold_line,
                Stroke::default().with_width(W * 0.75).with_color(color),
            );
            for k in [0.48f32, 0.66] {
                let mut line = Path::new(|b| {
                    b.move_to(Point::new(left + w * 0.2, top + h * k));
                    b.line_to(Point::new(left + w * 0.8, top + h * k));
                });
                frame.stroke(
                    &mut line,
                    Stroke::default().with_width(W * 0.7).with_color(color),
                );
            }
        }
        Glyph::Home => {
            // 屋脊 + 屋身（屋顶压到屋身上一点，看着才连在一起）
            let w = u * 0.76;
            let h = u * 0.66;
            let left = cx - w / 2.0;
            let top = cy - h / 2.0;
            let mut roof = Path::new(|b| {
                b.move_to(Point::new(left, top + h * 0.46));
                b.line_to(Point::new(cx, top));
                b.line_to(Point::new(left + w, top + h * 0.46));
            });
            frame.stroke(
                &mut roof,
                Stroke::default()
                    .with_width(W)
                    .with_color(color)
                    .with_line_cap(canvas::LineCap::Round)
                    .with_line_join(canvas::LineJoin::Round),
            );
            let mut body = Path::new(|b| {
                b.move_to(Point::new(left + w * 0.14, top + h * 0.42));
                b.line_to(Point::new(left + w * 0.14, top + h));
                b.line_to(Point::new(left + w * 0.86, top + h));
                b.line_to(Point::new(left + w * 0.86, top + h * 0.42));
            });
            frame.stroke(
                &mut body,
                Stroke::default()
                    .with_width(W)
                    .with_color(color)
                    .with_line_join(canvas::LineJoin::Round),
            );
        }
        Glyph::Desktop => {
            // 显示器：屏幕 + 脖子 + 底座
            let w = u * 0.84;
            let h = u * 0.52;
            let left = cx - w / 2.0;
            let top = cy - h / 2.0 - u * 0.08;
            frame.stroke(
                &rounded(
                    Rectangle::new(Point::new(left, top), Size::new(w, h)),
                    u * 0.06,
                ),
                Stroke::default().with_width(W * 0.9).with_color(color),
            );
            let mut stand = Path::new(|b| {
                b.move_to(Point::new(cx, top + h));
                b.line_to(Point::new(cx, top + h + u * 0.12));
                b.move_to(Point::new(cx - u * 0.20, top + h + u * 0.13));
                b.line_to(Point::new(cx + u * 0.20, top + h + u * 0.13));
            });
            frame.stroke(
                &mut stand,
                Stroke::default()
                    .with_width(W * 0.9)
                    .with_color(color)
                    .with_line_cap(canvas::LineCap::Round),
            );
        }
        Glyph::Download => {
            // 向下的箭头 + 一个接收的托盘
            let mut arrow = Path::new(|b| {
                b.move_to(Point::new(cx, cy - u * 0.36));
                b.line_to(Point::new(cx, cy + u * 0.08));
                b.move_to(Point::new(cx - u * 0.18, cy - u * 0.10));
                b.line_to(Point::new(cx, cy + u * 0.10));
                b.line_to(Point::new(cx + u * 0.18, cy - u * 0.10));
            });
            frame.stroke(
                &mut arrow,
                Stroke::default()
                    .with_width(W)
                    .with_color(color)
                    .with_line_cap(canvas::LineCap::Round)
                    .with_line_join(canvas::LineJoin::Round),
            );
            let mut tray = Path::new(|b| {
                b.move_to(Point::new(cx - u * 0.34, cy + u * 0.14));
                b.line_to(Point::new(cx - u * 0.34, cy + u * 0.34));
                b.line_to(Point::new(cx + u * 0.34, cy + u * 0.34));
                b.line_to(Point::new(cx + u * 0.34, cy + u * 0.14));
            });
            frame.stroke(
                &mut tray,
                Stroke::default()
                    .with_width(W)
                    .with_color(color)
                    .with_line_join(canvas::LineJoin::Round),
            );
        }
        Glyph::Cloud => {
            // 三个圆 + 一条底边，同色叠起来就是一朵云
            let base_y = cy + u * 0.16;
            frame.fill(
                &rounded(
                    Rectangle::new(
                        Point::new(cx - u * 0.34, cy - u * 0.02),
                        Size::new(u * 0.68, u * 0.24),
                    ),
                    u * 0.12,
                ),
                color,
            );
            frame.fill(
                &Path::circle(Point::new(cx - u * 0.16, cy + u * 0.02), u * 0.20),
                color,
            );
            frame.fill(
                &Path::circle(Point::new(cx + u * 0.06, cy - u * 0.06), u * 0.26),
                color,
            );
            let _ = base_y;
        }
        Glyph::Trash => {
            // 桶盖 + 桶身 + 两道竖线
            let w = u * 0.56;
            let h = u * 0.56;
            let top = cy - h / 2.0;
            let mut lid = Path::new(|b| {
                b.move_to(Point::new(cx - w * 0.62, top + u * 0.06));
                b.line_to(Point::new(cx + w * 0.62, top + u * 0.06));
                b.move_to(Point::new(cx - w * 0.22, top + u * 0.06));
                b.line_to(Point::new(cx - w * 0.18, top - u * 0.06));
                b.line_to(Point::new(cx + w * 0.18, top - u * 0.06));
                b.line_to(Point::new(cx + w * 0.22, top + u * 0.06));
            });
            frame.stroke(
                &mut lid,
                Stroke::default()
                    .with_width(W * 0.9)
                    .with_color(color)
                    .with_line_cap(canvas::LineCap::Round)
                    .with_line_join(canvas::LineJoin::Round),
            );
            let mut body = Path::new(|b| {
                b.move_to(Point::new(cx - w * 0.48, top + u * 0.14));
                b.line_to(Point::new(cx - w * 0.38, top + h + u * 0.08));
                b.line_to(Point::new(cx + w * 0.38, top + h + u * 0.08));
                b.line_to(Point::new(cx + w * 0.48, top + u * 0.14));
            });
            frame.stroke(
                &mut body,
                Stroke::default()
                    .with_width(W * 0.9)
                    .with_color(color)
                    .with_line_join(canvas::LineJoin::Round),
            );
            for dx in [-w * 0.16, w * 0.16] {
                let mut line = Path::new(|b| {
                    b.move_to(Point::new(cx + dx, top + u * 0.24));
                    b.line_to(Point::new(cx + dx, top + h * 0.86));
                });
                frame.stroke(
                    &mut line,
                    Stroke::default().with_width(W * 0.75).with_color(color),
                );
            }
        }
        Glyph::Tag => {
            // 标签：左边一个圆孔，右边一个尖角
            let w = u * 0.72;
            let h = u * 0.50;
            let left = cx - w / 2.0;
            let top = cy - h / 2.0;
            frame.fill(
                &Path::new(|b| {
                    b.move_to(Point::new(left + w * 0.34, top));
                    b.line_to(Point::new(left + w, top));
                    b.line_to(Point::new(left + w, top + h));
                    b.line_to(Point::new(left + w * 0.34, top + h));
                    b.line_to(Point::new(left, cy));
                    b.close();
                    b.circle(Point::new(left + w * 0.28, cy), u * 0.055);
                    b.close();
                }),
                canvas::Fill {
                    style: canvas::Style::Solid(color),
                    rule: canvas::fill::Rule::EvenOdd,
                },
            );
        }
        Glyph::Clock => {
            let r = u * 0.38;
            frame.stroke(
                &Path::circle(c, r),
                Stroke::default().with_width(W * 0.95).with_color(color),
            );
            let mut hands = Path::new(|b| {
                b.move_to(Point::new(cx, cy - r * 0.62));
                b.line_to(Point::new(cx, cy));
                b.line_to(Point::new(cx + r * 0.52, cy + r * 0.30));
            });
            frame.stroke(
                &mut hands,
                Stroke::default()
                    .with_width(W * 0.9)
                    .with_color(color)
                    .with_line_cap(canvas::LineCap::Round)
                    .with_line_join(canvas::LineJoin::Round),
            );
        }
        Glyph::Shared => {
            // 方框上开个口，一支箭头从口里往外指
            let w = u * 0.60;
            let h = u * 0.52;
            let left = cx - w / 2.0;
            let top = cy - h / 2.0 + u * 0.16;
            let gap = w * 0.22;
            let mut box_path = Path::new(|b| {
                b.move_to(Point::new(left, top + h * 0.24));
                b.line_to(Point::new(left, top));
                b.line_to(Point::new(cx - gap, top));
                b.move_to(Point::new(cx + gap, top));
                b.line_to(Point::new(left + w, top));
                b.line_to(Point::new(left + w, top + h));
                b.line_to(Point::new(left, top + h));
                b.line_to(Point::new(left, top + h * 0.70));
            });
            frame.stroke(
                &mut box_path,
                Stroke::default()
                    .with_width(W * 0.9)
                    .with_color(color)
                    .with_line_join(canvas::LineJoin::Round),
            );
            let mut arrow = Path::new(|b| {
                b.move_to(Point::new(cx, cy - u * 0.44));
                b.line_to(Point::new(cx, top + u * 0.02));
                b.move_to(Point::new(cx - u * 0.13, cy - u * 0.30));
                b.line_to(Point::new(cx, cy - u * 0.45));
                b.line_to(Point::new(cx + u * 0.13, cy - u * 0.30));
            });
            frame.stroke(
                &mut arrow,
                Stroke::default()
                    .with_width(W * 0.85)
                    .with_color(color)
                    .with_line_cap(canvas::LineCap::Round)
                    .with_line_join(canvas::LineJoin::Round),
            );
        }
        Glyph::Network => {
            // 三个节点：上面一个、下面两个，各连一条线
            let top_node = Point::new(cx, cy - u * 0.26);
            let left_node = Point::new(cx - u * 0.28, cy + u * 0.24);
            let right_node = Point::new(cx + u * 0.28, cy + u * 0.24);
            let mut links = Path::new(|b| {
                b.move_to(top_node);
                b.line_to(left_node);
                b.move_to(top_node);
                b.line_to(right_node);
                b.move_to(left_node);
                b.line_to(right_node);
            });
            frame.stroke(
                &mut links,
                Stroke::default().with_width(W * 0.85).with_color(color),
            );
            for node in [top_node, left_node, right_node] {
                frame.fill(&Path::circle(node, u * 0.10), color);
            }
        }
        Glyph::Lock => {
            // 锁身 + 上面那个半圆锁梁
            let w = u * 0.56;
            let h = u * 0.40;
            let top = cy - h * 0.10;
            frame.fill(
                &rounded(
                    Rectangle::new(Point::new(cx - w / 2.0, top), Size::new(w, h)),
                    u * 0.08,
                ),
                color,
            );
            let mut shackle = Path::new(|b| {
                let r = w * 0.30;
                let steps = 20;
                for k in 0..=steps {
                    let a = std::f32::consts::PI + std::f32::consts::PI * (k as f32 / steps as f32);
                    let pt = Point::new(cx + r * a.cos(), top + r * a.sin() * 0.9);
                    if k == 0 {
                        b.move_to(pt);
                    } else {
                        b.line_to(pt);
                    }
                }
            });
            frame.stroke(
                &mut shackle,
                Stroke::default()
                    .with_width(W * 1.1)
                    .with_color(color)
                    .with_line_cap(canvas::LineCap::Round),
            );
        }
        Glyph::User => {
            // 一个圆头 + 一段肩膀
            frame.fill(
                &Path::circle(Point::new(cx, cy - u * 0.16), u * 0.20),
                color,
            );
            let mut shoulders = Path::new(|b| {
                let r = u * 0.34;
                let steps = 22;
                for k in 0..=steps {
                    let a = std::f32::consts::PI * (0.06 + 0.88 * (k as f32 / steps as f32));
                    let pt = Point::new(cx - r * a.cos(), cy + u * 0.16 + r * a.sin() * 0.85);
                    if k == 0 {
                        b.move_to(pt);
                    } else {
                        b.line_to(pt);
                    }
                }
                b.close();
            });
            frame.fill(&mut shoulders, color);
        }
        Glyph::Grid => {
            // 2×2 的小方块
            let cell = u * 0.32;
            let gap = u * 0.10;
            for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                frame.fill(
                    &rounded(
                        Rectangle::new(
                            Point::new(
                                cx + dx * (cell + gap) / 2.0 - cell / 2.0,
                                cy + dy * (cell + gap) / 2.0 - cell / 2.0,
                            ),
                            Size::new(cell, cell),
                        ),
                        u * 0.05,
                    ),
                    color,
                );
            }
        }
        Glyph::Eject => {
            // 经典的「⏏」：上面一个三角，下面一条横线
            let w = u * 0.60;
            let h = u * 0.26;
            let top = cy - u * 0.06;
            let mut triangle = Path::new(|b| {
                b.move_to(Point::new(cx, top - h));
                b.line_to(Point::new(cx - w / 2.0, top));
                b.line_to(Point::new(cx + w / 2.0, top));
                b.close();
            });
            frame.fill(&mut triangle, color);
            let mut base = Path::new(|b| {
                b.move_to(Point::new(cx - w / 2.0, cy + u * 0.26));
                b.line_to(Point::new(cx + w / 2.0, cy + u * 0.26));
            });
            frame.stroke(
                &mut base,
                Stroke::default()
                    .with_width(W)
                    .with_color(color)
                    .with_line_cap(canvas::LineCap::Round),
            );
        }
        Glyph::Calculator => {
            let w = u * 0.58;
            let h = u * 0.78;
            let left = cx - w / 2.0;
            let top = cy - h / 2.0;
            frame.stroke(
                &rounded(
                    Rectangle::new(Point::new(left, top), Size::new(w, h)),
                    u * 0.08,
                ),
                Stroke::default().with_width(W).with_color(color),
            );
            // 上半是显示屏，下半是 3×2 的按键点
            frame.fill(
                &rounded(
                    Rectangle::new(
                        Point::new(left + w * 0.16, top + h * 0.12),
                        Size::new(w * 0.68, h * 0.20),
                    ),
                    u * 0.03,
                ),
                color,
            );
            for row in 0..2 {
                for col in 0..3 {
                    let dot = u * 0.035;
                    frame.fill(
                        &Path::circle(
                            Point::new(
                                left + w * (0.25 + col as f32 * 0.25),
                                top + h * (0.56 + row as f32 * 0.20),
                            ),
                            dot,
                        ),
                        color,
                    );
                }
            }
        }
        Glyph::Gear => {
            // 一圈齿轮：八个齿 + 中间的孔
            let ring = u * 0.23;
            let teeth = 8;
            for k in 0..teeth {
                let a = k as f32 * std::f32::consts::TAU / teeth as f32;
                let inner = ring * 0.80;
                // 齿别伸太长：太长在 12px 下会读成一朵花，而不像齿轮
                let outer = ring * 1.34;
                let half = 0.15;
                let mut tooth = Path::new(|b| {
                    b.move_to(Point::new(
                        cx + inner * (a - half).cos(),
                        cy + inner * (a - half).sin(),
                    ));
                    b.line_to(Point::new(
                        cx + outer * (a - half * 0.7).cos(),
                        cy + outer * (a - half * 0.7).sin(),
                    ));
                    b.line_to(Point::new(
                        cx + outer * (a + half * 0.7).cos(),
                        cy + outer * (a + half * 0.7).sin(),
                    ));
                    b.line_to(Point::new(
                        cx + inner * (a + half).cos(),
                        cy + inner * (a + half).sin(),
                    ));
                    b.close();
                });
                frame.fill(&mut tooth, color);
            }
            frame.fill(
                &Path::new(|b| {
                    b.circle(c, ring * 1.02);
                    b.circle(c, ring * 0.42);
                    b.close();
                }),
                canvas::Fill {
                    style: canvas::Style::Solid(color),
                    rule: canvas::fill::Rule::EvenOdd,
                },
            );
        }
        Glyph::Bluetooth => {
            let spine = u * 0.40;
            let wing = u * 0.22;
            let mut p = Path::new(|b| {
                b.move_to(Point::new(cx, cy - spine));
                b.line_to(Point::new(cx, cy + spine));
                b.move_to(Point::new(cx, cy - spine));
                b.line_to(Point::new(cx + wing, cy - spine * 0.45));
                b.line_to(Point::new(cx - wing, cy + spine * 0.45));
                b.move_to(Point::new(cx, cy + spine));
                b.line_to(Point::new(cx + wing, cy + spine * 0.45));
                b.line_to(Point::new(cx - wing, cy - spine * 0.45));
            });
            frame.stroke(
                &mut p,
                Stroke::default()
                    .with_width(W)
                    .with_color(color)
                    .with_line_cap(canvas::LineCap::Round)
                    .with_line_join(canvas::LineJoin::Round),
            );
        }
        Glyph::Airdrop => {
            // 两道同心弧 + 底下一个点
            let pivot = Point::new(cx, cy + u * 0.30);
            let stroke = Stroke::default()
                .with_width(W * 0.95)
                .with_color(color)
                .with_line_cap(canvas::LineCap::Round);
            for r in [u * 0.52, u * 0.32].map(|r| r) {
                let mut arc = Path::new(|b| {
                    let steps = 20;
                    let half = std::f32::consts::FRAC_PI_3;
                    let start = std::f32::consts::PI - half;
                    let end = std::f32::consts::TAU + half;
                    for k in 0..=steps {
                        let a = start + (end - start) * (k as f32 / steps as f32);
                        let pt = Point::new(pivot.x + r * a.cos(), pivot.y + r * a.sin());
                        if k == 0 {
                            b.move_to(pt);
                        } else {
                            b.line_to(pt);
                        }
                    }
                });
                frame.stroke(&mut arc, stroke);
            }
            frame.fill(
                &Path::circle(Point::new(cx, cy + u * 0.30), u * 0.08),
                color,
            );
        }
    }
}

/// canvas 程序包装
struct IconCanvas {
    glyph: Glyph,
    color: Color,
}

impl<Message> canvas::Program<Message> for IconCanvas {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        draw(
            &mut frame,
            self.glyph,
            Rectangle::new(Point::ORIGIN, bounds.size()),
            self.color,
        );
        vec![frame.into_geometry()]
    }
}

/// Wi-Fi 弧线：`rings` 从外到内给半径系数（u 的倍数）。
///
/// 强/中/弱只改弧的圈数；关闭再压一道 45° 斜杠。弧心落在圆点上方偏移处，
/// 整体保持 90° 楔形，16px 图标框里不会裁到最外圈。
fn wifi(frame: &mut Frame, cx: f32, cy: f32, u: f32, color: Color, rings: &[f32], off: bool) {
    let pivot = Point::new(cx, cy + u * 0.19);
    let stroke = Stroke::default()
        .with_width(W * 0.95)
        .with_color(color)
        .with_line_cap(canvas::LineCap::Round);

    for r in rings.iter().map(|t| u * t) {
        let mut p = Path::new(|b| {
            let steps = 24;
            let half = std::f32::consts::FRAC_PI_4;
            let start = std::f32::consts::PI * 1.5 - half;
            let end = std::f32::consts::PI * 1.5 + half;
            for k in 0..=steps {
                let a = start + (end - start) * (k as f32 / steps as f32);
                let pt = Point::new(pivot.x + r * a.cos(), pivot.y + r * a.sin());
                if k == 0 {
                    b.move_to(pt);
                } else {
                    b.line_to(pt);
                }
            }
        });
        frame.stroke(&mut p, stroke);
    }

    frame.fill(&Path::circle(pivot, u * 0.075), color);

    if off {
        let mut slash = Path::new(|b| {
            b.move_to(Point::new(cx - u * 0.34, cy - u * 0.34));
            b.line_to(Point::new(cx + u * 0.34, cy + u * 0.34));
        });
        frame.stroke(&mut slash, stroke.with_width(W * 1.05));
    }
}

/// 生成一个固定尺寸的图标 Element
pub fn icon<'a, Message: 'a>(glyph: Glyph, size: f32, color: Color) -> Element<'a, Message> {
    canvas::Canvas::new(IconCanvas { glyph, color })
        .width(Length::Fixed(size))
        .height(Length::Fixed(size))
        .el()
}

/// 生成一个居中、带固定命中框的图标
pub fn icon_boxed<'a, Message: 'a>(
    glyph: Glyph,
    size: f32,
    box_size: f32,
    color: Color,
) -> Element<'a, Message> {
    iced::widget::container(icon(glyph, size, color))
        .width(Length::Fixed(box_size))
        .height(Length::Fixed(box_size))
        .align_x(iced::Alignment::Center)
        .align_y(iced::Alignment::Center)
        .el()
}
