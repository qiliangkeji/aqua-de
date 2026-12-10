//! 拖出文件时跟着指针的那张「缩略图」。
//!
//! Wayland 的 `wl_data_source.start_drag` 第三个参数是一块**图标表面**：不给它
//! 就只有合成器自己画的一点反馈（niri 什么都不画），用户拖出去时看不出自己
//! 手里拿着什么、拿了几份。这一模块只负责把那张图画出来——纯像素运算，
//! 不碰 wayland，所以 Windows 上也能单测。
//!
//! 画的是 macOS 那种「一叠纸」：
//!
//! - 白纸 + 右上角折角 + 三条内容线；
//! - 拖多份时右下角一个圆形徽标写数量（>9 显示 `9+`）；
//! - 整张图四周留一点透明边给投影，避免贴到指针上像块硬纸板。
//!
//! 所有尺寸按**逻辑像素**写，实际位图固定按 [`SCALE`] 倍出（2x）：图标很小，
//! 一位一位地算不贵，高分屏上却是「清楚」和「糊」的差别。合成器按
//! `set_buffer_scale(2)` 把它缩回逻辑尺寸。

/// 图标位图相对逻辑尺寸的倍率。固定 2x：1x 屏上合成器会缩，2x 屏上正好。
pub const SCALE: u32 = 2;

/// 逻辑尺寸（含四周的透明留白）
pub const WIDTH: u32 = 46;
pub const HEIGHT: u32 = 56;

/// 一张画好的图标：直通 alpha 的 RGBA，行优先。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Icon {
    pub width: u32,
    pub height: u32,
    pub scale: u32,
    pub rgba: Vec<u8>,
}

impl Icon {
    /// 每个像素 4 字节，给后端算缓冲大小用
    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }
}

/// 纸的轮廓：右上角削掉一块给折角，其余三边是 3px 的小圆角（用斜切近似）。
fn page_outline() -> Vec<(f32, f32)> {
    vec![
        (8.0, 4.0),
        (31.0, 4.0),
        (41.0, 14.0),
        (41.0, 46.0),
        (38.0, 50.0),
        (8.0, 50.0),
        (5.0, 47.0),
        (5.0, 7.0),
    ]
}

/// 一叠纸。`count` 是这次拖出去的份数（0 / 1 都画一张没有徽标的）。
pub fn file_card(count: usize) -> Icon {
    let mut canvas = Canvas::new(WIDTH * SCALE, HEIGHT * SCALE);
    let s = SCALE as f32;

    // 投影：整体往下偏 2，三层薄薄地叠出软边（不用真高斯，够看）。
    for (grow, alpha) in [(1.6_f32, 0.05_f32), (0.8, 0.06), (0.0, 0.08)] {
        let shadow = page_outline()
            .into_iter()
            .map(|(x, y)| {
                let cx = 23.0;
                let cy = 27.0;
                (
                    cx + (x - cx) * (1.0 + grow * 0.02),
                    cy + (y - cy) * (1.0 + grow * 0.02) + 2.0,
                )
            })
            .collect::<Vec<_>>();
        canvas.fill_polygon(&shadow, [0.0, 0.0, 0.0, alpha]);
    }

    // 纸
    let page = page_outline()
        .into_iter()
        .map(|(x, y)| (x * s, y * s))
        .collect::<Vec<_>>();
    canvas.fill_polygon(&page, [0.995, 0.995, 1.0, 1.0]);

    // 折角：从削掉的那条斜边往里折一个浅灰三角
    canvas.fill_triangle(
        (31.0 * s, 4.0 * s),
        (41.0 * s, 14.0 * s),
        (31.0 * s, 14.0 * s),
        [0.90, 0.91, 0.945, 1.0],
    );
    canvas.fill_triangle(
        (31.0 * s, 4.0 * s),
        (41.0 * s, 14.0 * s),
        (37.0 * s, 10.0 * s),
        [0.975, 0.978, 0.99, 1.0],
    );

    // 三条内容线：越往下越短，像一页真的写了字
    let ink = [0.62, 0.65, 0.71, 1.0];
    for (y, right) in [(21.0_f32, 30.5_f32), (26.5, 34.0), (32.0, 26.5)] {
        canvas.fill_rounded(
            Rect {
                x: 10.0 * s,
                y: y * s,
                w: (right - 10.0) * s,
                h: 1.6 * s,
            },
            0.8 * s,
            ink,
        );
    }

    // 左下角的类型小块：一眼能看出「这是文件」而不是一张空白页
    canvas.fill_rounded(
        Rect {
            x: 10.0 * s,
            y: 38.5 * s,
            w: 9.0 * s,
            h: 5.0 * s,
        },
        1.2 * s,
        [0.31, 0.55, 0.98, 1.0],
    );

    if count >= 2 {
        badge(&mut canvas, count);
    }

    Icon {
        width: WIDTH * SCALE,
        height: HEIGHT * SCALE,
        scale: SCALE,
        rgba: canvas.px,
    }
}

/// 桌面上文件夹的图标（同样是 2x 的 46×56 版心）。
///
/// 和「一叠纸」共用一张画布，摆放时两者能对齐；形状用 macOS 那种
/// 「后面一块深色标签 + 前面一个浅色文件袋」的两层蓝，深色壁纸上也立得住。
pub fn folder_card() -> Icon {
    let mut canvas = Canvas::new(WIDTH * SCALE, HEIGHT * SCALE);
    let s = SCALE as f32;

    // 投影：和纸张同一个方向（下偏 2px），三层软边
    for (grow, alpha) in [(1.6_f32, 0.05_f32), (0.8, 0.06), (0.0, 0.08)] {
        canvas.fill_rounded(
            Rect {
                x: (5.0 - grow * 0.4) * s,
                y: (17.0 - grow * 0.4 + 2.0) * s,
                w: (37.0 + grow * 0.8) * s,
                h: (30.0 + grow * 0.8) * s,
            },
            4.0 * s,
            [0.0, 0.0, 0.0, alpha],
        );
    }

    // 后层：左侧那块「标签」，比文件袋高出一截
    canvas.fill_rounded(
        Rect {
            x: 5.0 * s,
            y: 13.0 * s,
            w: 21.0 * s,
            h: 10.0 * s,
        },
        2.6 * s,
        [0.20, 0.47, 0.82, 1.0],
    );
    // 后层：文件袋主体（深一档的蓝，露在浅色前片上方）
    canvas.fill_rounded(
        Rect {
            x: 5.0 * s,
            y: 17.0 * s,
            w: 37.0 * s,
            h: 30.0 * s,
        },
        3.6 * s,
        [0.23, 0.53, 0.90, 1.0],
    );

    // 前片：浅蓝，顶部留一条深色边，像真的开口
    canvas.fill_rounded(
        Rect {
            x: 5.0 * s,
            y: 20.0 * s,
            w: 37.0 * s,
            h: 27.0 * s,
        },
        3.2 * s,
        [0.33, 0.64, 0.99, 1.0],
    );

    // 前片顶部的高光：只铺中间一段，别把圆角顶穿
    canvas.fill_rounded(
        Rect {
            x: 7.0 * s,
            y: 20.6 * s,
            w: 33.0 * s,
            h: 1.2 * s,
        },
        0.6 * s,
        [0.55, 0.78, 1.0, 0.9],
    );

    Icon {
        width: WIDTH * SCALE,
        height: HEIGHT * SCALE,
        scale: SCALE,
        rgba: canvas.px,
    }
}

/// 右下角的数量徽标：白字压在红圆上。
fn badge(canvas: &mut Canvas, count: usize) {
    let s = SCALE as f32;
    let (cx, cy, r) = (35.0 * s, 45.0 * s, 9.0 * s);

    // 白色描边先铺一圈，深色壁纸上徽标也不会和纸糊在一起
    canvas.fill_circle(cx, cy, r + 1.4 * s, [1.0, 1.0, 1.0, 0.96]);
    canvas.fill_circle(cx, cy, r, [0.98, 0.27, 0.25, 1.0]);

    let text = if count > 9 {
        "9+".to_string()
    } else {
        count.to_string()
    };
    // 一位数用 2px 格子，两位数缩到 1.35px；都是 3×5 点阵。
    let cell = if text.len() > 1 { 1.35 } else { 2.0 } * s;
    let gap = 0.7 * s;
    let glyph_w = 3.0 * cell;
    let total = text.len() as f32 * glyph_w + (text.len() as f32 - 1.0) * gap;
    let mut x = cx - total / 2.0;
    let y = cy - 2.5 * cell;
    for ch in text.chars() {
        draw_glyph(canvas, ch, x, y, cell);
        x += glyph_w + gap;
    }
}

/// 3×5 点阵数字。只画徽标里会出现的 0–9 与 `+`。
fn draw_glyph(canvas: &mut Canvas, ch: char, x: f32, y: f32, cell: f32) {
    const DIGITS: [[&str; 5]; 10] = [
        ["111", "101", "101", "101", "111"],
        ["010", "110", "010", "010", "111"],
        ["111", "001", "111", "100", "111"],
        ["111", "001", "111", "001", "111"],
        ["101", "101", "111", "001", "001"],
        ["111", "100", "111", "001", "111"],
        ["111", "100", "111", "101", "111"],
        ["111", "001", "010", "010", "010"],
        ["111", "101", "111", "101", "111"],
        ["111", "101", "111", "001", "111"],
    ];
    let rows: [&str; 5] = match ch {
        '0'..='9' => DIGITS[ch as usize - '0' as usize],
        '+' => ["000", "010", "111", "010", "000"],
        _ => return,
    };
    let white = [1.0, 1.0, 1.0, 1.0];
    for (row, line) in rows.iter().enumerate() {
        for (col, bit) in line.chars().enumerate() {
            if bit != '1' {
                continue;
            }
            canvas.fill_rect(
                Rect {
                    x: x + col as f32 * cell,
                    y: y + row as f32 * cell,
                    w: cell,
                    h: cell,
                },
                white,
            );
        }
    }
}

#[derive(Clone, Copy)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

/// 一张很小的直通 alpha 画布。坐标都是位图像素。
struct Canvas {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

impl Canvas {
    fn new(w: u32, h: u32) -> Self {
        Self {
            w,
            h,
            px: vec![0; (w * h * 4) as usize],
        }
    }

    /// 预乘前的 src-over：`out = src*a + dst*(1-a)`。
    fn blend(&mut self, x: i32, y: i32, color: [f32; 4]) {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return;
        }
        let a = color[3].clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let i = ((y as u32 * self.w + x as u32) * 4) as usize;
        let inv = 1.0 - a;
        for channel in 0..3 {
            let dst = self.px[i + channel] as f32 / 255.0;
            let out = color[channel] * a + dst * inv;
            self.px[i + channel] = (out.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
        let dst_a = self.px[i + 3] as f32 / 255.0;
        self.px[i + 3] = ((a + dst_a * inv).clamp(0.0, 1.0) * 255.0).round() as u8;
    }

    fn fill_rect(&mut self, rect: Rect, color: [f32; 4]) {
        let x0 = rect.x.floor() as i32;
        let y0 = rect.y.floor() as i32;
        let x1 = (rect.x + rect.w).ceil() as i32;
        let y1 = (rect.y + rect.h).ceil() as i32;
        for y in y0..y1 {
            for x in x0..x1 {
                // 边缘 1px 抗锯齿：按覆盖面积给 alpha
                let cover = axis_cover(x as f32, rect.x, rect.x + rect.w)
                    * axis_cover(y as f32, rect.y, rect.y + rect.h);
                if cover <= 0.0 {
                    continue;
                }
                let mut c = color;
                c[3] *= cover;
                self.blend(x, y, c);
            }
        }
    }

    fn fill_rounded(&mut self, rect: Rect, radius: f32, color: [f32; 4]) {
        let r = radius.min(rect.w / 2.0).min(rect.h / 2.0).max(0.0);
        let pad = 2.0;
        let x0 = (rect.x - pad).floor() as i32;
        let y0 = (rect.y - pad).floor() as i32;
        let x1 = (rect.x + rect.w + pad).ceil() as i32;
        let y1 = (rect.y + rect.h + pad).ceil() as i32;
        for y in y0..y1 {
            for x in x0..x1 {
                let d = rounded_sd(x as f32 + 0.5, y as f32 + 0.5, rect, r);
                let cover = (0.5 - d).clamp(0.0, 1.0);
                if cover <= 0.0 {
                    continue;
                }
                let mut c = color;
                c[3] *= cover;
                self.blend(x, y, c);
            }
        }
    }

    fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, color: [f32; 4]) {
        let x0 = (cx - radius - 1.0).floor() as i32;
        let y0 = (cy - radius - 1.0).floor() as i32;
        let x1 = (cx + radius + 1.0).ceil() as i32;
        let y1 = (cy + radius + 1.0).ceil() as i32;
        for y in y0..y1 {
            for x in x0..x1 {
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                let d = (dx * dx + dy * dy).sqrt() - radius;
                let cover = (0.5 - d).clamp(0.0, 1.0);
                if cover <= 0.0 {
                    continue;
                }
                let mut c = color;
                c[3] *= cover;
                self.blend(x, y, c);
            }
        }
    }

    /// 凸多边形：3×3 超采样算覆盖，边缘足够平滑。
    fn fill_polygon(&mut self, pts: &[(f32, f32)], color: [f32; 4]) {
        if pts.len() < 3 {
            return;
        }
        let min_x = pts.iter().map(|p| p.0).fold(f32::MAX, f32::min).floor() as i32 - 1;
        let max_x = pts.iter().map(|p| p.0).fold(f32::MIN, f32::max).ceil() as i32 + 1;
        let min_y = pts.iter().map(|p| p.1).fold(f32::MAX, f32::min).floor() as i32 - 1;
        let max_y = pts.iter().map(|p| p.1).fold(f32::MIN, f32::max).ceil() as i32 + 1;
        let samples = [
            (1.0 / 6.0, 1.0 / 6.0),
            (0.5, 1.0 / 6.0),
            (5.0 / 6.0, 1.0 / 6.0),
            (1.0 / 6.0, 0.5),
            (0.5, 0.5),
            (5.0 / 6.0, 0.5),
            (1.0 / 6.0, 5.0 / 6.0),
            (0.5, 5.0 / 6.0),
            (5.0 / 6.0, 5.0 / 6.0),
        ];
        for y in min_y..max_y {
            for x in min_x..max_x {
                let mut hits = 0;
                for (ox, oy) in samples {
                    if point_in_polygon(x as f32 + ox, y as f32 + oy, pts) {
                        hits += 1;
                    }
                }
                if hits == 0 {
                    continue;
                }
                let mut c = color;
                c[3] *= hits as f32 / samples.len() as f32;
                self.blend(x, y, c);
            }
        }
    }

    /// 三角形：重心坐标判内外，边缘按覆盖面积做 AA。
    fn fill_triangle(&mut self, a: (f32, f32), b: (f32, f32), c: (f32, f32), color: [f32; 4]) {
        self.fill_polygon(&[a, b, c], color);
    }
}

fn axis_cover(v: f32, lo: f32, hi: f32) -> f32 {
    // 像素 [v, v+1) 与 [lo, hi) 的交集长度
    let a = v.max(lo);
    let b = (v + 1.0).min(hi);
    (b - a).clamp(0.0, 1.0)
}

fn rounded_sd(x: f32, y: f32, rect: Rect, radius: f32) -> f32 {
    let (cx, cy) = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
    let (hw, hh) = (rect.w / 2.0, rect.h / 2.0);
    let qx = (x - cx).abs() - (hw - radius);
    let qy = (y - cy).abs() - (hh - radius);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    outside + qx.max(qy).min(0.0) - radius
}

/// 射线法。顶点顺序无所谓，凸的凹的都对（我们只喂简单多边形）。
fn point_in_polygon(x: f32, y: f32, pts: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let mut j = pts.len() - 1;
    for i in 0..pts.len() {
        let (xi, yi) = pts[i];
        let (xj, yj) = pts[j];
        if ((yi > y) != (yj > y)) && (x < (xj - xi) * (y - yi) / (yj - yi) + xi) {
            inside = !inside;
        }
        j = i;
    }
    inside
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(icon: &Icon, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * icon.width + x) * 4) as usize;
        [
            icon.rgba[i],
            icon.rgba[i + 1],
            icon.rgba[i + 2],
            icon.rgba[i + 3],
        ]
    }

    fn at(icon: &Icon, logical_x: f32, logical_y: f32) -> [u8; 4] {
        pixel(
            icon,
            (logical_x * SCALE as f32) as u32,
            (logical_y * SCALE as f32) as u32,
        )
    }

    #[test]
    fn card_is_2x_and_has_transparent_margins() {
        let icon = file_card(1);
        assert_eq!(icon.width, WIDTH * SCALE);
        assert_eq!(icon.height, HEIGHT * SCALE);
        assert_eq!(icon.scale, SCALE);
        assert_eq!(icon.rgba.len(), icon.byte_len());
        // 四个角必须真的是透明的：合成器会把图标贴到指针上，硬边很难看
        for (x, y) in [(0, 0), (icon.width - 1, 0), (0, icon.height - 1)] {
            assert_eq!(pixel(&icon, x, y)[3], 0, "({x},{y}) 应当透明");
        }
    }

    #[test]
    fn the_page_is_white_and_the_fold_is_grey() {
        let icon = file_card(1);
        let paper = at(&icon, 20.0, 34.0);
        assert!(paper[3] > 250, "纸面要不透明：{paper:?}");
        assert!(
            paper[0] > 235 && paper[1] > 235 && paper[2] > 235,
            "纸面应当接近白色：{paper:?}"
        );

        // 折角三角 (31,4)-(41,14)-(31,14) 里面
        let fold = at(&icon, 34.0, 9.0);
        assert!(fold[3] > 200, "折角要不透明：{fold:?}");
        assert!(
            fold[0] < paper[0] && fold[2] >= fold[0],
            "折角应当比纸面灰：{fold:?} vs {paper:?}"
        );

        // 削掉的角必须是透明的
        assert_eq!(at(&icon, 40.5, 4.6)[3], 0, "右上角应当被削掉");
    }

    fn red_pixels(icon: &Icon) -> usize {
        icon.rgba
            .chunks_exact(4)
            .filter(|px| px[0] > 200 && px[1] < 120 && px[2] < 120 && px[3] > 200)
            .count()
    }

    #[test]
    fn a_single_file_has_no_badge_but_several_do() {
        let one = file_card(1);
        let two = file_card(2);
        assert_eq!(red_pixels(&one), 0, "一份时不该画徽标");
        assert!(
            red_pixels(&two) > 200,
            "两份时徽标应当是红色，实际红像素 {}",
            red_pixels(&two)
        );
    }

    #[test]
    fn more_than_nine_shows_9_plus() {
        // 徽标里画了字：中心附近必须有白色像素。
        let icon = file_card(12);
        let mut white = 0;
        for x in 31..40 {
            for y in 41..50 {
                let px = at(&icon, x as f32, y as f32);
                if px[0] > 230 && px[1] > 230 && px[2] > 230 && px[3] > 200 {
                    white += 1;
                }
            }
        }
        assert!(white >= 6, "9+ 应当有足够多的白字像素，实际 {white}");
    }

    #[test]
    fn zero_and_one_are_the_same_single_page() {
        assert_eq!(file_card(0).rgba, file_card(1).rgba);
    }

    #[test]
    fn the_folder_is_blue_with_a_taller_tab_on_the_left() {
        let icon = folder_card();
        assert_eq!(icon.width, WIDTH * SCALE);
        assert_eq!(icon.height, HEIGHT * SCALE);
        // 四角透明，贴到壁纸上没有硬边
        for (x, y) in [(0, 0), (icon.width - 1, 0), (0, icon.height - 1)] {
            assert_eq!(pixel(&icon, x, y)[3], 0, "({x},{y}) 应当透明");
        }

        let body = at(&icon, 24.0, 36.0);
        assert!(body[3] > 250, "文件袋要不透明：{body:?}");
        assert!(
            body[2] > body[0] + 60 && body[2] > body[1],
            "文件袋应当是蓝色：{body:?}"
        );

        // 标签在左上、比袋身高：袋身顶部（y=21）只有左半边有后层
        let tab = at(&icon, 10.0, 14.5);
        assert!(tab[3] > 200, "标签要不透明：{tab:?}");
        assert!(tab[2] > tab[0], "标签也应当是蓝色：{tab:?}");
        assert_eq!(at(&icon, 34.0, 14.5)[3], 0, "标签右边不该有东西");
    }
}
