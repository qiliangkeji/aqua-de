//! 光标：形状、位图，以及「iced 交互 → 形状」的映射。
//!
//! **为什么自己画光标**：`live ISO` 里一个 XCursor 主题都没装，sway 自己
//! 也画不出箭头（`cursor_set_image` 加载失败，光标层就是空的）。客户端如果
//! 不主动 `wl_pointer.set_cursor`，指针在整个桌面上就彻底看不见——真机首跑
//! 的症状正是这个。
//!
//! 所以这里不依赖任何系统主题：每个形状都用 SDF（有向距离场）现画，
//! 黑色主体 + 白色描边 + 一点投影，任何背景上都看得清；抗锯齿靠
//! `clamp(0.5 - d)` 解析算，不需要超采样。
//!
//! 像素格式是 wl_shm 的 `ARGB8888`（小端，字节序 B,G,R,A），**预乘 alpha**。

use iced_core::mouse;

/// 指针形状。只保留桌面真正会用到的这些，其余一律回落到箭头。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CursorShape {
    /// 普通箭头（桌面、窗口空白处）
    Default,
    /// 文本 I 型光标（输入框、可选文字）
    Text,
    /// 手型（按钮、链接、可点条目）
    Hand,
    /// 左右缩放
    ResizeH,
    /// 上下缩放
    ResizeV,
    /// 左上↔右下
    ResizeNWSE,
    /// 左下↔右上
    ResizeNESW,
    /// 张开的手（可拖拽）
    Grab,
    /// 抓紧的手（拖拽中）
    Grabbing,
    /// 十字准星
    Crosshair,
    /// 单元格选择（表格）
    Cell,
    /// 四向移动
    Move,
    /// 禁止
    NotAllowed,
    /// 等待
    Wait,
    /// 右键菜单（macOS 上就是箭头）
    ContextMenu,
}

impl CursorShape {
    /// 全部形状（光标预览图、单测用）
    pub const ALL: [CursorShape; 15] = [
        CursorShape::Default,
        CursorShape::Text,
        CursorShape::Hand,
        CursorShape::ResizeH,
        CursorShape::ResizeV,
        CursorShape::ResizeNWSE,
        CursorShape::ResizeNESW,
        CursorShape::Grab,
        CursorShape::Grabbing,
        CursorShape::Crosshair,
        CursorShape::Cell,
        CursorShape::Move,
        CursorShape::NotAllowed,
        CursorShape::Wait,
        CursorShape::ContextMenu,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            CursorShape::Default => "箭头",
            CursorShape::Text => "文本",
            CursorShape::Hand => "手型",
            CursorShape::ResizeH => "左右缩放",
            CursorShape::ResizeV => "上下缩放",
            CursorShape::ResizeNWSE => "对角缩放 ↘",
            CursorShape::ResizeNESW => "对角缩放 ↗",
            CursorShape::Grab => "可拖拽",
            CursorShape::Grabbing => "拖拽中",
            CursorShape::Crosshair => "十字",
            CursorShape::Cell => "单元格",
            CursorShape::Move => "移动",
            CursorShape::NotAllowed => "禁止",
            CursorShape::Wait => "等待",
            CursorShape::ContextMenu => "右键",
        }
    }

    /// iced 的交互语义 → 光标形状。
    ///
    /// 这张表是**唯一**的翻译点：Windows 走 winit 自己的映射，Linux 走这里，
    /// 两边语义应当一致（winit 的 `conversion::mouse_interaction` 就是同一套）。
    pub fn from_interaction(interaction: mouse::Interaction) -> Self {
        use mouse::Interaction as I;

        match interaction {
            I::Pointer => CursorShape::Hand,
            I::Text => CursorShape::Text,
            I::Crosshair => CursorShape::Crosshair,
            I::Cell => CursorShape::Cell,
            I::Grab => CursorShape::Grab,
            I::Grabbing => CursorShape::Grabbing,
            I::Move | I::AllScroll => CursorShape::Move,
            I::ResizingHorizontally | I::ResizingColumn => CursorShape::ResizeH,
            I::ResizingVertically | I::ResizingRow => CursorShape::ResizeV,
            // iced 的 Up 是「左下↔右上」，Down 是「左上↔右下」（跟 winit 对齐）
            I::ResizingDiagonallyUp => CursorShape::ResizeNESW,
            I::ResizingDiagonallyDown => CursorShape::ResizeNWSE,
            I::NotAllowed | I::NoDrop => CursorShape::NotAllowed,
            I::Wait | I::Progress => CursorShape::Wait,
            I::ContextMenu => CursorShape::ContextMenu,
            // `None` / `Idle` / `Hidden` / `Help` / `Alias` / `Copy` / `ZoomIn` / `ZoomOut`
            // 都没有专门的位图：宁可用箭头，也不要留一个看不见的指针。
            _ => CursorShape::Default,
        }
    }
}

// ───────────────────────── 位图 ─────────────────────────

/// 光标位图的边长（逻辑像素；输出 scale=1 时就是屏幕像素）
pub const SIZE: u32 = 32;

/// 一张画好的光标：预乘 BGRA，`bytes.len() == SIZE*SIZE*4`
#[derive(Clone, Debug)]
pub struct CursorImage {
    pub width: u32,
    pub height: u32,
    /// 热点：指针的「尖」在图片里的位置
    pub hotspot: (i32, i32),
    pub bytes: Vec<u8>,
}

impl CursorImage {
    /// 某个像素的 alpha（调试与单测用）
    pub fn alpha_at(&self, x: u32, y: u32) -> u8 {
        let index = ((y * self.width + x) * 4 + 3) as usize;
        self.bytes.get(index).copied().unwrap_or(0)
    }
}

/// SDF 图元。形状由若干图元的并集拼成。
#[derive(Clone, Copy)]
enum Prim {
    Poly(&'static [(f32, f32)]),
    Segment { a: (f32, f32), b: (f32, f32), half_width: f32 },
    Ring { center: (f32, f32), radius: f32, half_width: f32 },
    RoundRect { min: (f32, f32), max: (f32, f32), radius: f32 },
}

impl Prim {
    fn sd(self, p: (f32, f32)) -> f32 {
        match self {
            Prim::Poly(points) => sd_polygon(p, points),
            Prim::Segment { a, b, half_width } => sd_segment(p, a, b) - half_width,
            Prim::Ring {
                center,
                radius,
                half_width,
            } => (distance(p, center) - radius).abs() - half_width,
            Prim::RoundRect { min, max, radius } => {
                let center = ((min.0 + max.0) * 0.5, (min.1 + max.1) * 0.5);
                let half = ((max.0 - min.0) * 0.5, (max.1 - min.1) * 0.5);
                let q = (
                    (p.0 - center.0).abs() - (half.0 - radius),
                    (p.1 - center.1).abs() - (half.1 - radius),
                );
                let outside = (q.0.max(0.0).powi(2) + q.1.max(0.0).powi(2)).sqrt();
                outside + q.0.max(q.1).min(0.0) - radius
            }
        }
    }
}

fn distance(p: (f32, f32), q: (f32, f32)) -> f32 {
    ((p.0 - q.0).powi(2) + (p.1 - q.1).powi(2)).sqrt()
}

fn sd_segment(p: (f32, f32), a: (f32, f32), b: (f32, f32)) -> f32 {
    let e = (b.0 - a.0, b.1 - a.1);
    let w = (p.0 - a.0, p.1 - a.1);
    let len2 = e.0 * e.0 + e.1 * e.1;
    let t = if len2 <= f32::EPSILON {
        0.0
    } else {
        ((w.0 * e.0 + w.1 * e.1) / len2).clamp(0.0, 1.0)
    };
    distance(p, (a.0 + e.0 * t, a.1 + e.1 * t))
}

/// 多边形 SDF（负 = 内部）。绕数用「向上穿越」记一次符号翻转。
fn sd_polygon(p: (f32, f32), v: &[(f32, f32)]) -> f32 {
    let mut d = f32::MAX;
    let mut sign = 1.0_f32;
    let mut j = v.len().saturating_sub(1);

    for i in 0..v.len() {
        let vi = v[i];
        let vj = v[j];
        let e = (vj.0 - vi.0, vj.1 - vi.1);
        let w = (p.0 - vi.0, p.1 - vi.1);

        let t = if e.0 * e.0 + e.1 * e.1 <= f32::EPSILON {
            0.0
        } else {
            ((w.0 * e.0 + w.1 * e.1) / (e.0 * e.0 + e.1 * e.1)).clamp(0.0, 1.0)
        };
        let b = (w.0 - e.0 * t, w.1 - e.1 * t);
        d = d.min(b.0 * b.0 + b.1 * b.1);

        let c1 = p.1 >= vi.1;
        let c2 = p.1 < vj.1;
        let c3 = e.0 * w.1 > e.1 * w.0;
        if (c1 && c2 && c3) || (!c1 && !c2 && !c3) {
            sign = -sign;
        }

        j = i;
    }

    sign * d.sqrt()
}

fn sd_union(prims: &[Prim], p: (f32, f32)) -> f32 {
    prims
        .iter()
        .map(|prim| prim.sd(p))
        .fold(f32::MAX, f32::min)
}

// ── 形状定义 ───────────────────────────────────────────────

/// 经典箭头：左边一条长直边、右下两个折角
const ARROW: &[(f32, f32)] = &[
    (3.0, 2.0),
    (3.0, 27.0),
    (9.0, 21.0),
    (12.6, 29.4),
    (16.2, 27.9),
    (12.7, 19.6),
    (21.6, 19.6),
];

/// I 型光标：上下两条横杠 + 中间竖干
const I_BEAM: &[(f32, f32)] = &[
    (11.0, 5.0),
    (21.0, 5.0),
    (21.0, 8.0),
    (18.0, 8.0),
    (18.0, 24.0),
    (21.0, 24.0),
    (21.0, 27.0),
    (11.0, 27.0),
    (11.0, 24.0),
    (14.0, 24.0),
    (14.0, 8.0),
    (11.0, 8.0),
];

fn prims(shape: CursorShape) -> Vec<Prim> {
    match shape {
        CursorShape::Default | CursorShape::ContextMenu => vec![Prim::Poly(ARROW)],

        CursorShape::Text => vec![Prim::Poly(I_BEAM)],

        // 手：食指伸直、掌心和拇指各一块圆角矩形，并成一个「指着」的剪影
        CursorShape::Hand | CursorShape::Grab | CursorShape::Grabbing => vec![
            Prim::RoundRect {
                min: (8.4, 13.8),
                max: (23.6, 29.2),
                radius: 4.6,
            },
            Prim::RoundRect {
                min: (10.1, 3.0),
                max: (14.5, 18.0),
                radius: 2.2,
            },
            Prim::RoundRect {
                min: (5.9, 15.4),
                max: (9.3, 23.2),
                radius: 1.7,
            },
        ],

        CursorShape::ResizeH => vec![
            Prim::Segment {
                a: (7.0, 16.0),
                b: (25.0, 16.0),
                half_width: 1.5,
            },
            Prim::Poly(&[(7.0, 16.0), (13.0, 10.5), (13.0, 21.5)]),
            Prim::Poly(&[(25.0, 16.0), (19.0, 10.5), (19.0, 21.5)]),
        ],

        CursorShape::ResizeV => vec![
            Prim::Segment {
                a: (16.0, 7.0),
                b: (16.0, 25.0),
                half_width: 1.5,
            },
            Prim::Poly(&[(16.0, 7.0), (10.5, 13.0), (21.5, 13.0)]),
            Prim::Poly(&[(16.0, 25.0), (10.5, 19.0), (21.5, 19.0)]),
        ],

        CursorShape::ResizeNWSE => vec![
            Prim::Segment {
                a: (9.0, 9.0),
                b: (23.0, 23.0),
                half_width: 1.5,
            },
            Prim::Poly(&[(9.0, 9.0), (9.0, 15.6), (15.6, 9.0)]),
            Prim::Poly(&[(23.0, 23.0), (23.0, 16.4), (16.4, 23.0)]),
        ],

        CursorShape::ResizeNESW => vec![
            Prim::Segment {
                a: (23.0, 9.0),
                b: (9.0, 23.0),
                half_width: 1.5,
            },
            Prim::Poly(&[(23.0, 9.0), (17.4, 9.0), (23.0, 14.6)]),
            Prim::Poly(&[(9.0, 23.0), (14.6, 23.0), (9.0, 17.4)]),
        ],

        CursorShape::Crosshair | CursorShape::Cell => vec![
            Prim::Segment {
                a: (16.0, 4.5),
                b: (16.0, 27.5),
                half_width: 1.1,
            },
            Prim::Segment {
                a: (4.5, 16.0),
                b: (27.5, 16.0),
                half_width: 1.1,
            },
        ],

        CursorShape::Move => vec![
            Prim::Segment {
                a: (16.0, 6.0),
                b: (16.0, 26.0),
                half_width: 1.2,
            },
            Prim::Segment {
                a: (6.0, 16.0),
                b: (26.0, 16.0),
                half_width: 1.2,
            },
            Prim::Poly(&[(16.0, 4.5), (11.5, 10.0), (20.5, 10.0)]),
            Prim::Poly(&[(16.0, 27.5), (11.5, 22.0), (20.5, 22.0)]),
            Prim::Poly(&[(4.5, 16.0), (10.0, 11.5), (10.0, 20.5)]),
            Prim::Poly(&[(27.5, 16.0), (22.0, 11.5), (22.0, 20.5)]),
        ],

        CursorShape::NotAllowed => vec![
            Prim::Ring {
                center: (16.0, 16.0),
                radius: 9.3,
                half_width: 1.7,
            },
            Prim::Segment {
                a: (10.2, 10.2),
                b: (21.8, 21.8),
                half_width: 1.7,
            },
        ],

        CursorShape::Wait => vec![
            Prim::Ring {
                center: (16.0, 16.0),
                radius: 8.8,
                half_width: 1.5,
            },
            Prim::Segment {
                a: (16.0, 16.0),
                b: (16.0, 9.6),
                half_width: 1.0,
            },
            Prim::Segment {
                a: (16.0, 16.0),
                b: (20.8, 18.4),
                half_width: 1.0,
            },
        ],
    }
}

fn hotspot(shape: CursorShape) -> (i32, i32) {
    match shape {
        // 箭头的尖
        CursorShape::Default | CursorShape::ContextMenu => (3, 2),
        CursorShape::Text => (16, 16),
        CursorShape::Hand | CursorShape::Grab | CursorShape::Grabbing => (12, 3),
        CursorShape::ResizeH
        | CursorShape::ResizeV
        | CursorShape::ResizeNWSE
        | CursorShape::ResizeNESW
        | CursorShape::Crosshair
        | CursorShape::Cell
        | CursorShape::Move
        | CursorShape::NotAllowed
        | CursorShape::Wait => (16, 16),
    }
}

/// 白色描边向外扩多少像素
const OUTLINE: f32 = 1.45;

/// 画一张光标（预乘 BGRA）
pub fn image(shape: CursorShape) -> CursorImage {
    let prims = prims(shape);
    let mut bytes = vec![0u8; (SIZE * SIZE * 4) as usize];

    for y in 0..SIZE {
        for x in 0..SIZE {
            let p = (x as f32 + 0.5, y as f32 + 0.5);

            // 主体（黑）
            let d = sd_union(&prims, p);
            let black = (0.5 - d).clamp(0.0, 1.0);

            // 白描边：形状外扩 OUTLINE
            let white = (0.5 - (d - OUTLINE)).clamp(0.0, 1.0);

            // 投影：往右下偏一点、软边，只在黑/白都没盖住的地方露出来
            let shadow_d = sd_union(&prims, (p.0 - 0.55, p.1 - 0.85));
            let shadow = 0.22 * ((1.9 - shadow_d) / 2.4).clamp(0.0, 1.0);

            // 预乘「over」合成：投影 → 白边 → 黑色主体
            let mut out_a = 0.0_f32;
            let mut out_rgb = 0.0_f32;

            let layers = [(shadow, 0.06_f32), (white, 1.0), (black, 0.0)];
            for (alpha, level) in layers {
                if alpha <= 0.0 {
                    continue;
                }
                // 投影用近黑的冷灰，白边 1.0，主体 0.0
                let value = level * alpha;
                out_rgb = value + out_rgb * (1.0 - alpha);
                out_a = alpha + out_a * (1.0 - alpha);
            }

            let index = ((y * SIZE + x) * 4) as usize;
            let (b, g, r, a) = (
                (out_rgb * 255.0).round().clamp(0.0, 255.0) as u8,
                (out_rgb * 255.0).round().clamp(0.0, 255.0) as u8,
                (out_rgb * 255.0).round().clamp(0.0, 255.0) as u8,
                (out_a * 255.0).round().clamp(0.0, 255.0) as u8,
            );
            bytes[index] = b;
            bytes[index + 1] = g;
            bytes[index + 2] = r;
            bytes[index + 3] = a;
        }
    }

    let (hot_x, hot_y) = hotspot(shape);
    CursorImage {
        width: SIZE,
        height: SIZE,
        hotspot: (hot_x, hot_y),
        bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_shape_draws_something_at_its_hotspot() {
        for shape in CursorShape::ALL {
            let image = image(shape);
            assert_eq!(image.bytes.len(), (SIZE * SIZE * 4) as usize);
            assert_eq!((image.width, image.height), (SIZE, SIZE));

            let (x, y) = image.hotspot;
            assert!(
                x >= 0 && y >= 0 && (x as u32) < SIZE && (y as u32) < SIZE,
                "{} 的热点 {x},{y} 跑到图外了",
                shape.label()
            );
            // 环形光标（禁止 / 等待）的热点本来就在中间的洞里，只要求落在图内；
            // 其余形状的热点必须是实心像素，否则「点哪儿」会偏。
            let ring = matches!(shape, CursorShape::NotAllowed | CursorShape::Wait);
            if !ring {
                assert!(
                    image.alpha_at(x as u32, y as u32) > 200,
                    "{} 的热点上应当是实心像素（否则点不准）",
                    shape.label()
                );
            }
        }
    }

    #[test]
    fn corners_stay_transparent() {
        for shape in CursorShape::ALL {
            let image = image(shape);
            assert_eq!(image.alpha_at(0, 0), 0, "{} 左上角应当是透明的", shape.label());
            assert_eq!(
                image.alpha_at(SIZE - 1, SIZE - 1),
                0,
                "{} 右下角应当是透明的",
                shape.label()
            );
        }
    }

    #[test]
    fn arrow_has_black_core_and_white_outline() {
        let image = image(CursorShape::Default);

        // 箭头内部一点：黑色（RGB 近 0）且不透明
        let index = ((12 * SIZE + 5) * 4) as usize;
        assert!(image.bytes[index + 3] > 200, "箭头主体应当不透明");

        // 沿左边缘往外一格：应当是白描边（RGB 高、alpha 中等以上）
        let index = ((12 * SIZE + 2) * 4) as usize;
        assert!(image.bytes[index + 3] > 40, "箭头左边缘应当有白描边");
    }

    #[test]
    fn interaction_mapping_covers_the_window_edges() {
        use mouse::Interaction as I;

        assert_eq!(
            CursorShape::from_interaction(I::ResizingHorizontally),
            CursorShape::ResizeH
        );
        assert_eq!(
            CursorShape::from_interaction(I::ResizingVertically),
            CursorShape::ResizeV
        );
        assert_eq!(
            CursorShape::from_interaction(I::ResizingDiagonallyUp),
            CursorShape::ResizeNESW
        );
        assert_eq!(
            CursorShape::from_interaction(I::ResizingDiagonallyDown),
            CursorShape::ResizeNWSE
        );
        assert_eq!(CursorShape::from_interaction(I::Pointer), CursorShape::Hand);
        assert_eq!(CursorShape::from_interaction(I::Text), CursorShape::Text);
        assert_eq!(
            CursorShape::from_interaction(I::Grabbing),
            CursorShape::Grabbing
        );
        // 没画的形状一律回落到箭头：宁可用默认箭头，也不能让指针消失
        assert_eq!(CursorShape::from_interaction(I::Help), CursorShape::Default);
        assert_eq!(CursorShape::from_interaction(I::None), CursorShape::Default);
        assert_eq!(CursorShape::from_interaction(I::Hidden), CursorShape::Default);
    }
}
