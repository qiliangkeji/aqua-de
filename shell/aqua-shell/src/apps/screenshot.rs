//! 截图工作台：截图落盘后自动打开，可画框、打码、复制、另存。
//!
//! 的缺口是「截完只能自己找文件，不能进剪贴板，也不能标注」。niri 的
//! `ScreenshotScreen` 已经在 `ScreenshotCaptured` 事件里把落盘路径送回来
//! （`aqua-niri::Event::Screenshot(Some(path))`），这里就接住它：
//!
//! - 画布按窗口大小等比铺开，坐标统一存成 0..1 的归一化值，窗口缩放不丢标注；
//! - 「矩形」画红色边框，「马赛克」在导出时按块取平均色，预览里用棋盘格示意；
//! - 「复制」直接调用系统剪贴板后端（layer 运行时不跑 iced 的 Task，不能只
//!   返回 `iced::clipboard::write`）；「存储」在原图旁写 `*-annotated.png`。
//!
//! 没有用 `image::viewer`：它自带缩放/平移，标注坐标要跟着它的内部变换走，
//! 反而更绕。截图工作台固定「整张图装进窗口」，这正是截图后最常见的动作。

use std::path::PathBuf;

use aqua_theme::TextStyle;
use aqua_ui::glyph::{self, Sym};
use aqua_ui::{IntoElement, label};
use iced::widget::canvas::{self, Canvas, Frame, Geometry};
use iced::widget::{column, container, image as picture, mouse_area, row, stack};
use iced::{Alignment, Color, Element, Length, Point, Rectangle, Size};

use crate::app::{App, Message};
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
use crate::config;
use crate::i18n::{t, t_fmt};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Rect,
    Mosaic,
    /// 箭头：从按下点指向松开点
    Arrow,
    /// 高亮：半透明黄色色块，压住正文但不挡字
    Highlight,
}

#[derive(Debug, Clone, Copy)]
pub struct Mark {
    pub tool: Tool,
    /// 归一化坐标（0..1），相对原图
    pub start: (f32, f32),
    pub end: (f32, f32),
}

#[derive(Debug, Clone, Copy)]
pub struct Drag {
    pub tool: Tool,
    pub start: (f32, f32),
    pub current: (f32, f32),
}

pub struct Model {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    rgba: Vec<u8>,
    handle: Option<iced::widget::image::Handle>,
    pub tool: Tool,
    pub marks: Vec<Mark>,
    pub drag: Option<Drag>,
    pub status: Option<String>,
    pub error: Option<String>,
    /// 画布实际尺寸，由 `draw` 每帧写回；鼠标消息用它把局部坐标换成归一化坐标。
    canvas: std::cell::Cell<(f32, f32)>,
    pub hover: Option<(f32, f32)>,
    /// 延时截屏倒计时：(剩余秒数, 是否区域模式)。每秒由 App::Tick 减一。
    pub countdown: Option<(u32, bool)>,
    /// 这次会话里打开过的截图（新的在前），历史侧栏用。
    pub history: Vec<PathBuf>,
    pub show_history: bool,
    /// 存储格式：false = PNG，true = JPEG
    pub save_jpeg: bool,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Tool(Tool),
    Undo,
    Clear,
    Copy,
    Save,
    /// `true` 走 slurp 选区域，`false` 直接抓整屏。
    Capture(bool),
    /// 延时截屏：N 秒后再抓（同一套 Capture 逻辑，只是先倒数）
    CaptureDelay(u32, bool),
    /// 取消还没到点的延时截屏
    CancelDelay,
    ToggleHistory,
    /// 从历史里挑第 N 条（0 是最新）
    OpenHistory(usize),
    /// 切换存储格式 PNG / JPEG
    ToggleSaveFormat,
    Hover(f32, f32),
    Begin,
    DragStart(f32, f32),
    DragMove(f32, f32),
    DragMoveLocal(f32, f32),
    DragEnd,
}

impl Model {
    pub fn empty() -> Self {
        Self {
            path: PathBuf::new(),
            width: 1,
            height: 1,
            rgba: Vec::new(),
            handle: None,
            tool: Tool::Rect,
            marks: Vec::new(),
            drag: None,
            status: None,
            error: Some(t("没有截图", "No screenshot").to_string()),
            canvas: std::cell::Cell::new((900.0, 540.0)),
            hover: None,
            countdown: None,
            history: Vec::new(),
            show_history: false,
            save_jpeg: false,
        }
    }

    pub fn open(path: PathBuf) -> Self {
        let mut model = Self::empty();
        model.load(path);
        model
    }

    /// 在同一扇工作台里换一张图：重新解码、清掉上一张的标注。
    ///
    /// 截图应用内“截取区域/整屏”后不新开窗口，直接复用当前窗口，
    /// 所以这里不能只改 `path`，否则旧标注会落到新图上。
    pub fn load(&mut self, path: PathBuf) {
        // 换图前把上一张记进历史（同一张重复打开就不重复记）。
        if !self.path.as_os_str().is_empty() && self.path != path {
            // 目标图如果本来就在历史里，也要先摘掉，否则切回去会出现两条同名。
            self.history.retain(|old| old != &self.path && old != &path);
            self.history.insert(0, self.path.clone());
            self.history.truncate(12);
        }
        self.path = path;
        self.error = None;
        self.status = None;
        self.marks.clear();
        self.drag = None;
        self.hover = None;

        let decoded = match image::open(&self.path) {
            Ok(image) => image.to_rgba8(),
            Err(error) => {
                self.width = 1;
                self.height = 1;
                self.rgba.clear();
                self.handle = None;
                self.error = Some(format!(
                    "{}{error}",
                    crate::i18n::t("无法读取截图：", "Couldn't read the screenshot: ")
                ));
                return;
            }
        };

        self.width = decoded.width().max(1);
        self.height = decoded.height().max(1);
        self.rgba = decoded.into_raw();
        self.handle = Some(iced::widget::image::Handle::from_rgba(
            self.width,
            self.height,
            self.rgba.clone(),
        ));
    }

    pub fn title(&self) -> String {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| t("截图", "Screenshot").to_string())
    }

    /// 画布局部坐标 → 原图归一化坐标。
    pub fn norm_from_local(&self, x: f32, y: f32) -> (f32, f32) {
        let (w, h) = self.canvas.get();
        let fit = fit_rect(Size::new(w, h), self.width, self.height);
        norm_point(fit, Point::new(x, y))
    }

    pub(crate) fn push_mark(&mut self, start: (f32, f32), end: (f32, f32), tool: Tool) {
        // 小于 3 个原图像素的拖动当误触，不留下一个看不见的小点。
        let Some(mark) = mark_from_drag(tool, start, end, self.width, self.height) else {
            return;
        };
        self.marks.push(mark);
        self.status = Some(match tool {
            Tool::Rect => t("已画框", "Rectangle added").to_string(),
            Tool::Mosaic => t("已打码", "Mosaic added").to_string(),
            Tool::Arrow => t("已加箭头", "Arrow added").to_string(),
            Tool::Highlight => t("已加高亮", "Highlight added").to_string(),
        });
    }

    /// 开始延时截屏：每秒由 `App::Tick` 调 `tick_countdown` 推进。
    ///
    /// 用全局 Tick 而不是 iced 的 Task：真机跑的是自己的 wayland 循环，
    /// 不执行 iced 运行时，只有 `Message::Tick` 两边都稳定。
    pub fn start_countdown(&mut self, seconds: u32, region: bool) {
        let seconds = seconds.max(1);
        self.countdown = Some((seconds, region));
        self.status = Some(t_fmt(
            "{} 秒后截屏，期间可以先切到要拍的画面…",
            "Capturing in {} s — switch to what you want to capture…",
            &[seconds.to_string()],
        ));
    }

    pub fn cancel_countdown(&mut self) {
        if self.countdown.take().is_some() {
            self.status = Some(t("已取消延时截屏", "Delayed capture cancelled").to_string());
        }
    }

    /// 倒数一秒。归零时返回该用哪种模式截屏（`Some(region)`）。
    pub fn tick_countdown(&mut self) -> Option<bool> {
        let (left, region) = self.countdown?;
        if left <= 1 {
            self.countdown = None;
            return Some(region);
        }
        self.countdown = Some((left - 1, region));
        self.status = Some(t_fmt(
            "{} 秒后截屏…",
            "Capturing in {} s…",
            &[(left - 1).to_string()],
        ));
        None
    }

    /// 合成后的 RGBA。预览用原图 + 画布标注；导出时把马赛克真正像素化。
    pub fn composed(&self) -> Vec<u8> {
        compose(&self.rgba, self.width, self.height, &self.marks)
    }

    pub fn copy_to_clipboard(&mut self) -> bool {
        let content = iced::advanced::graphics::core::clipboard::Content::Image(
            iced::advanced::graphics::core::clipboard::Image {
                rgba: iced::advanced::graphics::core::Bytes::from(self.composed()),
                size: Size::new(self.width, self.height),
            },
        );

        use aqua_layer::ClipboardBackend;
        match crate::sysclip::SystemClipboard::new().write(&content) {
            Ok(()) => {
                self.status = Some(t("已复制到剪贴板", "Copied to clipboard").to_string());
                true
            }
            Err(error) => {
                self.status = Some(t_fmt(
                    "复制失败：{}",
                    "Copy failed: {}",
                    &[format!("{error:?}")],
                ));
                false
            }
        }
    }

    pub fn save_annotated(&mut self) -> Result<(), String> {
        let jpeg = self.save_jpeg;
        let mut output = self.path.clone();
        let stem = output
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())
            .unwrap_or_else(|| "screenshot".to_string());
        output.set_file_name(format!(
            "{stem}-annotated.{}",
            if jpeg { "jpg" } else { "png" }
        ));

        let rgba = self.composed();
        let saved = if jpeg {
            // JPEG 没有 alpha：先铺白底，否则半透明像素会变成黑边。
            let mut rgb = Vec::with_capacity((self.width * self.height * 3) as usize);
            for pixel in rgba.chunks_exact(4) {
                let alpha = pixel[3] as f32 / 255.0;
                for channel in &pixel[..3] {
                    let value = *channel as f32 * alpha + 255.0 * (1.0 - alpha);
                    rgb.push(value.round() as u8);
                }
            }
            image::save_buffer_with_format(
                &output,
                &rgb,
                self.width,
                self.height,
                image::ColorType::Rgb8,
                image::ImageFormat::Jpeg,
            )
        } else {
            image::save_buffer_with_format(
                &output,
                &rgba,
                self.width,
                self.height,
                image::ColorType::Rgba8,
                image::ImageFormat::Png,
            )
        };

        match saved {
            Ok(()) => {
                let name = output
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| output.display().to_string());
                self.status = Some(t_fmt("已存储：{}", "Saved: {}", &[name]));
                Ok(())
            }
            Err(error) => {
                let message = t_fmt("存储失败：{}", "Save failed: {}", &[error.to_string()]);
                self.status = Some(message.clone());
                Err(message)
            }
        }
    }
}

fn ordered(a: f32, b: f32) -> (f32, f32) {
    if a <= b { (a, b) } else { (b, a) }
}

/// 一次拖动 → 一个标注；小于 3 个原图像素视为误触。
///
/// 截图工作台与预览共用：两边都把归一化坐标换成 `Mark` 再存。
pub(crate) fn mark_from_drag(
    tool: Tool,
    start: (f32, f32),
    end: (f32, f32),
    width: u32,
    height: u32,
) -> Option<Mark> {
    let (x0, x1) = ordered(start.0, end.0);
    let (y0, y1) = ordered(start.1, end.1);
    if (x1 - x0) * (width as f32) < 3.0 || (y1 - y0) * (height as f32) < 3.0 {
        return None;
    }
    Some(Mark {
        tool,
        start: (x0, y0),
        end: (x1, y1),
    })
}

/// 把标注真正合成进 RGBA（存储 / 复制用）。
pub(crate) fn compose(rgba: &[u8], width: u32, height: u32, marks: &[Mark]) -> Vec<u8> {
    let mut out = rgba.to_vec();
    for mark in marks {
        let (x0, y0, x1, y1) = mark_pixels(mark, width, height);
        match mark.tool {
            Tool::Rect => draw_border(&mut out, width, height, x0, y0, x1, y1, [255, 59, 48, 255]),
            Tool::Mosaic => pixelate(&mut out, width, height, x0, y0, x1, y1),
            Tool::Arrow => draw_arrow(&mut out, width, height, x0, y0, x1, y1),
            Tool::Highlight => blend_highlight(&mut out, width, height, x0, y0, x1, y1),
        }
    }
    out
}

pub(crate) fn mark_pixels(mark: &Mark, width: u32, height: u32) -> (u32, u32, u32, u32) {
    let x0 = (mark.start.0.clamp(0.0, 1.0) * width as f32).round() as u32;
    let y0 = (mark.start.1.clamp(0.0, 1.0) * height as f32).round() as u32;
    let x1 = (mark.end.0.clamp(0.0, 1.0) * width as f32).round() as u32;
    let y1 = (mark.end.1.clamp(0.0, 1.0) * height as f32).round() as u32;
    (
        x0.min(width.saturating_sub(1)),
        y0.min(height.saturating_sub(1)),
        x1.min(width),
        y1.min(height),
    )
}

pub(crate) fn draw_border(
    out: &mut [u8],
    width: u32,
    height: u32,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    color: [u8; 4],
) {
    let thickness = ((width.min(height) as f32 / 240.0).round() as u32).max(2);
    let mut paint = |x: u32, y: u32| {
        if x >= width || y >= height {
            return;
        }
        let offset = ((y * width + x) * 4) as usize;
        out[offset..offset + 4].copy_from_slice(&color);
    };

    for t in 0..thickness {
        for x in x0..x1 {
            paint(x, y0.saturating_add(t));
            paint(x, y1.saturating_sub(1 + t).max(y0));
        }
        for y in y0..y1 {
            paint(x0.saturating_add(t), y);
            paint(x1.saturating_sub(1 + t).max(x0), y);
        }
    }
}

/// 高亮：在选区上叠一层半透明黄。压住底色但还能看清字。
pub(crate) fn blend_highlight(
    out: &mut [u8],
    width: u32,
    height: u32,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
) {
    const ALPHA: f32 = 0.35;
    for y in y0..y1.min(height) {
        for x in x0..x1.min(width) {
            let offset = ((y * width + x) * 4) as usize;
            for (channel, tint) in [255.0f32, 214.0, 10.0].into_iter().enumerate() {
                let base = out[offset + channel] as f32;
                out[offset + channel] = (base * (1.0 - ALPHA) + tint * ALPHA).round() as u8;
            }
        }
    }
}

/// 一支带箭头的线：杆 + 两条回折的头。全部用实心小方块拼，
/// 不依赖 GPU 的 stroke 实现（软件渲染下 line join 会丢）。
pub(crate) fn draw_arrow(
    out: &mut [u8],
    width: u32,
    height: u32,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
) {
    let thickness = ((width.min(height) as f32 / 320.0).round() as u32).clamp(2, 8);
    let color = [255, 59, 48, 255];
    line_segment(out, width, height, x0, y0, x1, y1, thickness, color);

    let dx = x1 as f32 - x0 as f32;
    let dy = y1 as f32 - y0 as f32;
    let length = (dx * dx + dy * dy).sqrt();
    if length < 1.0 {
        return;
    }
    let ux = dx / length;
    let uy = dy / length;
    let head = (length * 0.22).clamp(10.0, 48.0);
    for angle in [0.55f32, -0.55f32] {
        let (sin, cos) = angle.sin_cos();
        // 从箭尖往回折：方向 = -（单位向量旋转 ±angle）
        let rx = -(ux * cos - uy * sin);
        let ry = -(ux * sin + uy * cos);
        let ex = (x1 as f32 + rx * head).round().max(0.0) as u32;
        let ey = (y1 as f32 + ry * head).round().max(0.0) as u32;
        line_segment(out, width, height, x1, y1, ex, ey, thickness, color);
    }
}

/// 在 RGBA 缓冲上画一条粗线段（DDA + 方形笔刷）。
#[allow(clippy::too_many_arguments)]
pub(crate) fn line_segment(
    out: &mut [u8],
    width: u32,
    height: u32,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
    thickness: u32,
    color: [u8; 4],
) {
    let dx = x1 as f32 - x0 as f32;
    let dy = y1 as f32 - y0 as f32;
    let steps = dx.abs().max(dy.abs()).max(1.0) as u32;
    let half = thickness / 2;
    for step in 0..=steps {
        let t = step as f32 / steps as f32;
        let cx = (x0 as f32 + dx * t).round() as i64;
        let cy = (y0 as f32 + dy * t).round() as i64;
        for oy in -(half as i64)..=(half as i64) {
            for ox in -(half as i64)..=(half as i64) {
                let x = cx + ox;
                let y = cy + oy;
                if x < 0 || y < 0 || x >= width as i64 || y >= height as i64 {
                    continue;
                }
                let offset = ((y as u32 * width + x as u32) * 4) as usize;
                out[offset..offset + 4].copy_from_slice(&color);
            }
        }
    }
}

pub(crate) fn pixelate(
    out: &mut [u8],
    width: u32,
    height: u32,
    x0: u32,
    y0: u32,
    x1: u32,
    y1: u32,
) {
    if x1 <= x0 || y1 <= y0 {
        return;
    }

    let block = ((width.min(height) as f32 / 90.0).round() as u32).clamp(4, 24);
    let mut by = y0;
    while by < y1 {
        let mut bx = x0;
        while bx < x1 {
            let ex = (bx + block).min(x1);
            let ey = (by + block).min(y1);
            let mut sum = [0u64; 3];
            let mut count = 0u64;

            for y in by..ey {
                for x in bx..ex {
                    let offset = ((y * width + x) * 4) as usize;
                    sum[0] += out[offset] as u64;
                    sum[1] += out[offset + 1] as u64;
                    sum[2] += out[offset + 2] as u64;
                    count += 1;
                }
            }

            if count > 0 {
                let color = [
                    (sum[0] / count) as u8,
                    (sum[1] / count) as u8,
                    (sum[2] / count) as u8,
                    255,
                ];
                for y in by..ey {
                    for x in bx..ex {
                        let offset = ((y * width + x) * 4) as usize;
                        out[offset..offset + 4].copy_from_slice(&color);
                    }
                }
            }

            bx += block;
        }
        by += block;
    }
}

/// 图片在画布里的等比矩形（相对画布左上角）。
pub(crate) fn fit_rect(canvas: Size, width: u32, height: u32) -> Rectangle {
    let iw = width.max(1) as f32;
    let ih = height.max(1) as f32;
    let scale = (canvas.width / iw).min(canvas.height / ih).max(0.0001);
    let w = iw * scale;
    let h = ih * scale;
    Rectangle::new(
        Point::new((canvas.width - w) / 2.0, (canvas.height - h) / 2.0),
        Size::new(w, h),
    )
}

pub(crate) fn norm_point(fit: Rectangle, point: Point) -> (f32, f32) {
    (
        ((point.x - fit.x) / fit.width.max(0.0001)).clamp(0.0, 1.0),
        ((point.y - fit.y) / fit.height.max(0.0001)).clamp(0.0, 1.0),
    )
}

pub(crate) fn screen_point(fit: Rectangle, point: (f32, f32)) -> Point {
    Point::new(
        fit.x + point.0.clamp(0.0, 1.0) * fit.width,
        fit.y + point.1.clamp(0.0, 1.0) * fit.height,
    )
}

pub(crate) fn paint_border(frame: &mut Frame, rect: Rectangle, color: Color, width: f32) {
    frame.fill_rectangle(rect.position(), Size::new(rect.width, width), color);
    frame.fill_rectangle(
        Point::new(rect.x, rect.y + rect.height - width),
        Size::new(rect.width, width),
        color,
    );
    frame.fill_rectangle(rect.position(), Size::new(width, rect.height), color);
    frame.fill_rectangle(
        Point::new(rect.x + rect.width - width, rect.y),
        Size::new(width, rect.height),
        color,
    );
}

/// 把已有标注与正在拖的框画到画布上。截图工作台与预览共用同一套观感：
/// 矩形是红框，马赛克先用棋盘格表示，拖动中的框是黄框。
pub(crate) fn paint_annotations(
    frame: &mut Frame,
    fit: Rectangle,
    marks: &[Mark],
    drag: Option<Drag>,
) {
    for mark in marks {
        let start = screen_point(fit, mark.start);
        let end = screen_point(fit, mark.end);
        let rect = Rectangle::new(
            Point::new(start.x.min(end.x), start.y.min(end.y)),
            Size::new((end.x - start.x).abs(), (end.y - start.y).abs()),
        );

        match mark.tool {
            Tool::Rect => paint_border(frame, rect, Color::from_rgb8(255, 59, 48), 3.0),
            Tool::Highlight => frame.fill_rectangle(
                rect.position(),
                rect.size(),
                Color::from_rgba(1.0, 0.84, 0.04, 0.35),
            ),
            Tool::Arrow => paint_arrow(frame, start, end, Color::from_rgb8(255, 59, 48), 3.0),
            Tool::Mosaic => {
                // 预览用棋盘格表示「这里会被像素化」；导出时才真正取平均色。
                let cell: f32 = 7.0;
                let mut y = rect.y;
                let mut row = 0;
                while y < rect.y + rect.height {
                    let mut x = rect.x;
                    let mut col = 0;
                    while x < rect.x + rect.width {
                        let color = if (row + col) % 2 == 0 {
                            Color::from_rgba(0.08, 0.08, 0.10, 0.72)
                        } else {
                            Color::from_rgba(0.45, 0.45, 0.50, 0.72)
                        };
                        frame.fill_rectangle(
                            Point::new(x, y),
                            Size::new(
                                cell.min(rect.x + rect.width - x),
                                cell.min(rect.y + rect.height - y),
                            ),
                            color,
                        );
                        x += cell;
                        col += 1;
                    }
                    y += cell;
                    row += 1;
                }
            }
        }
    }

    if let Some(drag) = drag {
        let start = screen_point(fit, drag.start);
        let end = screen_point(fit, drag.current);
        if drag.tool == Tool::Arrow {
            paint_arrow(frame, start, end, Color::from_rgb8(255, 214, 10), 2.0);
            return;
        }
        let rect = Rectangle::new(
            Point::new(start.x.min(end.x), start.y.min(end.y)),
            Size::new((end.x - start.x).abs(), (end.y - start.y).abs()),
        );
        paint_border(frame, rect, Color::from_rgb8(255, 214, 10), 2.0);
    }
}

/// 画布上的箭头预览：一段粗线 + 两条回折的头。
pub(crate) fn paint_arrow(frame: &mut Frame, from: Point, to: Point, color: Color, width: f32) {
    let daub = |frame: &mut Frame, x: f32, y: f32| {
        frame.fill_rectangle(
            Point::new(x - width / 2.0, y - width / 2.0),
            Size::new(width, width),
            color,
        );
    };
    let draw_segment = |frame: &mut Frame, a: Point, b: Point| {
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let steps = dx.abs().max(dy.abs()).max(1.0).round() as u32;
        for step in 0..=steps {
            let t = step as f32 / steps as f32;
            daub(frame, a.x + dx * t, a.y + dy * t);
        }
    };
    draw_segment(frame, from, to);

    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let length = (dx * dx + dy * dy).sqrt();
    if length < 1.0 {
        return;
    }
    let ux = dx / length;
    let uy = dy / length;
    let head = (length * 0.22).clamp(10.0, 48.0);
    for angle in [0.55f32, -0.55f32] {
        let (sin, cos) = angle.sin_cos();
        let rx = -(ux * cos - uy * sin);
        let ry = -(ux * sin + uy * cos);
        draw_segment(frame, to, Point::new(to.x + rx * head, to.y + ry * head));
    }
}

struct Painter<'a> {
    model: &'a Model,
    id: u64,
}

impl<'a> canvas::Program<Message> for Painter<'a> {
    type State = ();

    fn update(
        &self,
        _state: &mut Self::State,
        event: &iced::Event,
        bounds: Rectangle,
        cursor: iced::mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        let point = cursor.position_in(bounds)?;
        let fit = fit_rect(bounds.size(), self.model.width, self.model.height);
        if !fit.contains(point) && self.model.drag.is_none() {
            return None;
        }
        let norm = norm_point(fit, point);

        match event {
            iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)) => {
                Some(
                    canvas::Action::publish(Message::Screenshot(
                        self.id,
                        Msg::DragStart(norm.0, norm.1),
                    ))
                    .and_capture(),
                )
            }
            iced::Event::Mouse(iced::mouse::Event::CursorMoved { .. })
                if self.model.drag.is_some() =>
            {
                Some(
                    canvas::Action::publish(Message::Screenshot(
                        self.id,
                        Msg::DragMove(norm.0, norm.1),
                    ))
                    .and_capture(),
                )
            }
            iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left))
                if self.model.drag.is_some() =>
            {
                Some(
                    canvas::Action::publish(Message::Screenshot(self.id, Msg::DragEnd))
                        .and_capture(),
                )
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        self.model.canvas.set((bounds.width, bounds.height));

        let fit = fit_rect(bounds.size(), self.model.width, self.model.height);
        paint_annotations(&mut frame, fit, &self.model.marks, self.model.drag);

        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        bounds: Rectangle,
        cursor: iced::mouse::Cursor,
    ) -> iced::mouse::Interaction {
        let Some(point) = cursor.position_in(bounds) else {
            return iced::mouse::Interaction::default();
        };
        let fit = fit_rect(bounds.size(), self.model.width, self.model.height);
        if fit.contains(point) {
            iced::mouse::Interaction::Crosshair
        } else {
            iced::mouse::Interaction::default()
        }
    }
}

/// 截屏文件落在设置里的目录；没配就还是 `~/Pictures/Screenshots`。
#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn capture_dir() -> PathBuf {
    let configured = config::load().screenshot_dir;
    let configured = configured.trim();
    if !configured.is_empty() {
        return config::expand_tilde(std::path::Path::new(configured));
    }
    config::home()
        .map(|home| home.join("Pictures/Screenshots"))
        .unwrap_or_else(|| config::config_dir().join("Screenshots"))
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
fn capture_path() -> Result<PathBuf, String> {
    let dir = capture_dir();
    std::fs::create_dir_all(&dir).map_err(|error| {
        t_fmt(
            "建不了截图目录 {}：{}",
            "Couldn't create the screenshot folder {}: {}",
            &[dir.display().to_string(), error.to_string()],
        )
    })?;
    let stamp = chrono::Local::now().format("%Y-%m-%d %H.%M.%S");
    Ok(dir.join(format!("Screenshot {stamp}.png")))
}

/// 调 `grim` 截屏：区域模式先跑 `slurp` 取几何，再交给 grim。
///
/// 只在 Linux/Wayland 成立；Windows 设计预览没有合成器，直接返回可读错误，
/// 不让界面以为“截了一张空图”。`grim`/`slurp` 由 `tools/rootfs-tools.sh`
/// 装进镜像，所以这里只做运行时探测，不内置抓屏后端。
pub fn capture(region: bool) -> Result<PathBuf, String> {
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        let path = capture_path()?;
        let output = if region {
            let slurp = std::process::Command::new("slurp")
                .output()
                .map_err(|error| {
                    t_fmt(
                        "无法启动 slurp（wlr-screencopy 区域选择）：{}",
                        "Couldn't start slurp (region selection): {}",
                        &[error.to_string()],
                    )
                })?;
            if !slurp.status.success() {
                return Err(t("已取消区域截屏", "Region capture cancelled").to_string());
            }
            let geometry = String::from_utf8_lossy(&slurp.stdout).trim().to_string();
            if geometry.is_empty() {
                return Err(t("没有选中区域", "No region selected").to_string());
            }
            std::process::Command::new("grim")
                .arg("-g")
                .arg(&geometry)
                .arg(&path)
                .output()
        } else {
            std::process::Command::new("grim").arg(&path).output()
        };

        let output = output.map_err(|error| {
            t_fmt(
                "无法启动 grim（截屏后端）：{}",
                "Couldn't start grim (screenshot backend): {}",
                &[error.to_string()],
            )
        })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(if stderr.is_empty() {
                t("grim 截屏失败", "grim failed to capture the screen").to_string()
            } else {
                t_fmt("grim 截屏失败：{}", "grim failed: {}", &[stderr])
            });
        }
        Ok(path)
    }
    #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
    {
        let _ = region;
        Err(t(
            "应用内截屏需要 Linux/Wayland 的 grim + slurp；当前系统没有合成器。",
            "In-app capture needs grim + slurp on Linux/Wayland; this system has no compositor.",
        )
        .to_string())
    }
}

pub fn toolbar<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let tool_button = |name: String, tool: Tool| -> Element<'a, Message> {
        let selected = model.tool == tool;
        mouse_area(
            container(label(
                name,
                TextStyle::Footnote,
                if selected {
                    aqua.palette.label_on_accent
                } else {
                    aqua.palette.label
                },
            ))
            .width(Length::Shrink)
            .padding(iced::Padding {
                top: 4.0,
                right: 9.0,
                bottom: 4.0,
                left: 9.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(if selected {
                    aqua.palette.accent
                } else {
                    aqua.palette.fill_tertiary
                })),
                border: aqua_ui::glass::rounded_corners(7.0, false),
                ..container::Style::default()
            }),
        )
        .on_press(Message::Screenshot(id, Msg::Tool(tool)))
        .interaction(iced::mouse::Interaction::Pointer)
        .el()
    };

    let action_button = |name: &'static str, message: Msg| -> Element<'a, Message> {
        mouse_area(
            container(label(name, TextStyle::Footnote, aqua.palette.label)).width(Length::Shrink),
        )
        .on_press(Message::Screenshot(id, message))
        .interaction(iced::mouse::Interaction::Pointer)
        .el()
    };

    row![
        glyph::sym_sized(Sym::GRID, 16.0, 18.0, aqua.palette.label_secondary),
        aqua_ui::gap(Length::Fixed(6.0), Length::Fixed(0.0)),
        tool_button(t("矩形", "Rectangle").to_string(), Tool::Rect),
        tool_button(t("马赛克", "Mosaic").to_string(), Tool::Mosaic),
        tool_button(t("箭头", "Arrow").to_string(), Tool::Arrow),
        tool_button(t("高亮", "Highlight").to_string(), Tool::Highlight),
        action_button(t("撤销", "Undo"), Msg::Undo),
        action_button(t("清空", "Clear"), Msg::Clear),
        action_button(t("历史", "History"), Msg::ToggleHistory),
        action_button(
            if model.save_jpeg { "JPG" } else { "PNG" },
            Msg::ToggleSaveFormat
        ),
        action_button(t("复制", "Copy"), Msg::Copy),
        action_button(t("存储", "Save"), Msg::Save),
    ]
    .spacing(8.0)
    .align_y(Alignment::Center)
    .el()
}

/// 历史侧栏：只放这次会话打开过的图，点名字切回去。
fn history_panel<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let mut items: Vec<Element<'a, Message>> = vec![label(
        t("这次打开过的", "Opened this session"),
        TextStyle::Footnote,
        aqua.palette.label_secondary,
    )];

    if model.history.is_empty() {
        items.push(label(
            t("还没有别的截图", "Nothing else yet"),
            TextStyle::Footnote,
            aqua.palette.label_tertiary,
        ));
    }

    for (index, path) in model.history.iter().enumerate() {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string());
        let selected = path == &model.path;
        items.push(
            mouse_area(
                container(label(
                    name,
                    TextStyle::Footnote,
                    if selected {
                        aqua.palette.accent
                    } else {
                        aqua.palette.label
                    },
                ))
                .width(Length::Fill)
                .padding(iced::Padding {
                    top: 4.0,
                    right: 6.0,
                    bottom: 4.0,
                    left: 6.0,
                })
                .style(move |_theme| container::Style {
                    background: selected.then(|| aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
                    border: aqua_ui::glass::rounded_corners(5.0, false),
                    ..container::Style::default()
                }),
            )
            .on_press(Message::Screenshot(id, Msg::OpenHistory(index)))
            .interaction(iced::mouse::Interaction::Pointer)
            .el(),
        );
    }

    container(
        iced::widget::scrollable(column(items).spacing(4.0))
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .width(Length::Fixed(184.0))
    .height(Length::Fill)
    .padding(10.0)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(Color::from_rgb8(30, 30, 33))),
        ..container::Style::default()
    })
    .el()
}

pub fn view<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    if let Some(error) = &model.error {
        return container(
            column![
                glyph::sym_sized(Sym::GRID, 32.0, 44.0, aqua.palette.label_tertiary),
                aqua_ui::gap(0.0, 10.0),
                label(
                    error.as_str(),
                    TextStyle::Body,
                    aqua.palette.label_secondary
                ),
            ]
            .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .el();
    }

    let hint = model.status.as_deref().unwrap_or_else(|| {
        if model.marks.is_empty() {
            t(
                "拖动鼠标框选；选「马赛克」后框住要遮挡的区域",
                "Drag to select; choose Mosaic to redact",
            )
        } else {
            t("可以继续添加标注", "Add more annotations")
        }
    });

    // 截屏入口不放标题栏：标题栏还要塞四个标注工具，再加四个按钮会被裁掉。
    // footer 本来就有一行留白，正好放「现在拍 / 延时拍」。
    let capture_label_color = aqua.palette.label_secondary;
    let capture_button = move |name: &'static str, message: Msg| -> Element<'a, Message> {
        mouse_area(label(name, TextStyle::Footnote, capture_label_color))
            .on_press(Message::Screenshot(id, message))
            .interaction(iced::mouse::Interaction::Pointer)
            .el()
    };

    let mut footer_items: Vec<Element<'a, Message>> = vec![
        capture_button(t("区域截屏", "Capture Area"), Msg::Capture(true)),
        capture_button(t("整屏", "Full Screen"), Msg::Capture(false)),
        capture_button(t("3 秒", "3 s"), Msg::CaptureDelay(3, false)),
        capture_button(t("5 秒", "5 s"), Msg::CaptureDelay(5, false)),
        capture_button(t("10 秒", "10 s"), Msg::CaptureDelay(10, false)),
    ];
    if model.countdown.is_some() {
        footer_items.push(capture_button(t("取消延时", "Cancel"), Msg::CancelDelay));
    }
    footer_items.push(aqua_ui::gap(Length::Fill, Length::Shrink));
    footer_items.push(label(
        hint,
        TextStyle::Footnote,
        aqua.palette.label_secondary,
    ));

    let footer = container(
        row(footer_items)
            .width(Length::Fill)
            .height(Length::Fill)
            .spacing(14.0)
            .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fixed(26.0))
    .padding(iced::Padding {
        top: 0.0,
        right: 12.0,
        bottom: 0.0,
        left: 12.0,
    })
    .align_y(Alignment::Center)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(Color::from_rgb8(24, 24, 26))),
        ..container::Style::default()
    });

    // 截图本体和标注必须分成两层画。
    let base: Element<'a, Message> = if let Some(handle) = &model.handle {
        picture(handle.clone())
            .width(Length::Fill)
            .height(Length::Fill)
            .content_fit(iced::ContentFit::Contain)
            .el()
    } else {
        container(aqua_ui::gap(Length::Fill, Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .el()
    };

    let canvas = mouse_area(stack![
        base,
        Canvas::new(Painter { model, id })
            .width(Length::Fill)
            .height(Length::Fill)
    ])
    .on_press(Message::Screenshot(id, Msg::Begin))
    .on_move(move |point: Point| Message::Screenshot(id, Msg::DragMoveLocal(point.x, point.y)))
    .on_release(Message::Screenshot(id, Msg::DragEnd))
    .interaction(iced::mouse::Interaction::Crosshair);

    // 「历史」不是文件浏览器：只列这次会话里真正打开过的截图，点一下就切回去。
    let stage: Element<'a, Message> = if model.show_history {
        row![history_panel(app, model, id), canvas.el()]
            .width(Length::Fill)
            .height(Length::Fill)
            .el()
    } else {
        canvas.el()
    };

    let body = container(
        column![stage, footer]
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(Color::from_rgb8(24, 24, 26))),
        ..container::Style::default()
    });

    body.el()
}

pub fn default_size() -> (f32, f32) {
    (900.0, 640.0)
}

/// 给测试用：不经过窗口也能走完「画框 → 合成」。
#[cfg(test)]
pub fn test_model(width: u32, height: u32) -> Model {
    let mut model = Model::empty();
    model.width = width;
    model.height = height;
    model.rgba = vec![128; (width * height * 4) as usize];
    model.error = None;
    model
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loading_another_capture_clears_old_marks() {
        let dir = std::env::temp_dir().join("aqua-de-screenshot-reload");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let first = dir.join("first.png");
        let second = dir.join("second.png");

        image::save_buffer(&first, &[255u8; 4 * 4 * 4], 4, 4, image::ColorType::Rgba8).unwrap();
        image::save_buffer(&second, &[0u8; 2 * 2 * 4], 2, 2, image::ColorType::Rgba8).unwrap();

        let mut model = Model::open(first);
        assert_eq!(model.width, 4);
        model.marks.push(Mark {
            tool: Tool::Rect,
            start: (0.1, 0.1),
            end: (0.5, 0.5),
        });

        model.load(second);
        assert_eq!(model.width, 2, "换图后尺寸要跟着换");
        assert!(model.marks.is_empty(), "旧标注不能落到新截图上");
        assert!(model.error.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rectangle_border_is_painted_on_all_four_sides() {
        let mut model = test_model(40, 30);
        model.marks.push(Mark {
            tool: Tool::Rect,
            start: (0.25, 0.25),
            end: (0.75, 0.75),
        });
        let out = model.composed();
        let pixel = |x: u32, y: u32| {
            let offset = ((y * 40 + x) * 4) as usize;
            &out[offset..offset + 4]
        };
        assert_eq!(pixel(10, 8), &[255, 59, 48, 255]);
        assert_eq!(pixel(10, 22), &[255, 59, 48, 255]);
        assert_eq!(pixel(10, 10), &[255, 59, 48, 255]);
    }

    #[test]
    fn mosaic_replaces_the_region_with_a_flat_block() {
        let mut model = test_model(40, 40);
        // 左边红、右边蓝，交界落在 4px 马赛克块的中间，块平均后应得到紫色。
        for y in 0..40 {
            for x in 0..40 {
                let offset = ((y * 40 + x) * 4) as usize;
                if x < 22 {
                    model.rgba[offset] = 255;
                    model.rgba[offset + 1] = 0;
                    model.rgba[offset + 2] = 0;
                } else {
                    model.rgba[offset] = 0;
                    model.rgba[offset + 1] = 0;
                    model.rgba[offset + 2] = 255;
                }
                model.rgba[offset + 3] = 255;
            }
        }
        model.marks.push(Mark {
            tool: Tool::Mosaic,
            start: (0.0, 0.0),
            end: (1.0, 1.0),
        });
        let out = model.composed();
        let offset = ((20 * 40 + 20) * 4) as usize;
        assert_eq!(&out[offset..offset + 4], &[127, 0, 127, 255]);
    }

    #[test]
    fn tiny_drags_do_not_create_marks() {
        let mut model = test_model(100, 100);
        model.push_mark((0.5, 0.5), (0.501, 0.501), Tool::Rect);
        assert!(model.marks.is_empty());
    }

    #[test]
    fn a_rect_mark_reaches_the_canvas_pixels() {
        let app = crate::app::App::new(false, false, false);
        let mut model = test_model(400, 400);
        model.handle = Some(iced::widget::image::Handle::from_rgba(
            400,
            400,
            vec![255u8; 400 * 400 * 4],
        ));
        model.push_mark((0.25, 0.25), (0.75, 0.75), Tool::Rect);
        assert_eq!(model.marks.len(), 1);

        let mut runtime = aqua_layer::UiRuntime::<Message>::new(800, 800).unwrap();
        let mut buffer = vec![0u8; 800 * 800 * 4];
        {
            let mut canvas =
                aqua_layer::Canvas::new(&mut buffer, 800, 800, aqua_layer::PixelFormat::Argb8888)
                    .unwrap();
            runtime
                .render(view(&app, &model, 7), &mut canvas, aqua_layer::Color::WHITE)
                .unwrap();
        }

        // 红色边框：BGRX 与 RGBA 两种排布都认，避免测试被像素格式绊住
        let red = buffer.chunks_exact(4).any(|p| {
            (p[0] > 200 && p[1] < 120 && p[2] < 120) || (p[2] > 200 && p[1] < 120 && p[0] < 120)
        });
        assert!(red, "画布上没有出现红色标注边框");
    }

    #[test]
    fn a_failed_save_is_reported() {
        let mut model = test_model(4, 4);
        // 父目录不存在：保存必须失败，并把「存储失败」原因交回调用方，
        // App 才能弹「截图没有保存」通知。
        model.path = std::path::PathBuf::from("/aqua-no-such-dir/shot.png");
        let error = model.save_annotated().unwrap_err();
        assert!(error.starts_with("存储失败"), "{error}");
        assert!(
            model
                .status
                .as_deref()
                .is_some_and(|s| s.starts_with("存储失败"))
        );
    }

    #[test]
    fn arrow_paints_a_shaft_and_a_head() {
        let mut model = test_model(80, 80);
        model.marks.push(Mark {
            tool: Tool::Arrow,
            start: (0.1, 0.1),
            end: (0.9, 0.9),
        });
        let out = model.composed();
        let is_red = |x: u32, y: u32| {
            let offset = ((y * 80 + x) * 4) as usize;
            out[offset] > 200 && out[offset + 1] < 120 && out[offset + 2] < 120
        };
        // 杆的中段
        assert!(is_red(40, 40), "箭杆上应该有红色");
        // 箭头两侧必须有像素离箭杆更远（说明画出了回折的头）
        let head = (0..80)
            .flat_map(|y| (0..80).map(move |x| (x, y)))
            .any(|(x, y)| is_red(x, y) && (x as i32 - y as i32).abs() > 4);
        assert!(head, "箭头应该有张开的头部");
    }

    #[test]
    fn highlight_tints_without_erasing_the_underlying_text() {
        let mut model = test_model(20, 20);
        // 底图是深灰字，高亮后应更亮但仍保留层次（不能糊成纯黄）。
        for pixel in model.rgba.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[40, 40, 40, 255]);
        }
        model.marks.push(Mark {
            tool: Tool::Highlight,
            start: (0.0, 0.0),
            end: (1.0, 1.0),
        });
        let out = model.composed();
        let offset = ((10 * 20 + 10) * 4) as usize;
        assert!(out[offset] > 40, "高亮要把底色提亮");
        assert!(out[offset + 2] < 40, "蓝色分量该被黄色压下去");
        assert_eq!(out[offset + 3], 255, "高亮不能动透明度");
    }

    #[test]
    fn countdown_fires_after_the_requested_seconds() {
        let mut model = test_model(10, 10);
        model.start_countdown(2, false);
        assert_eq!(model.tick_countdown(), None, "第一秒还没到点");
        assert_eq!(model.tick_countdown(), Some(false), "第二秒到点");
        assert!(model.countdown.is_none(), "到点后计时器要清掉");

        model.start_countdown(5, true);
        model.cancel_countdown();
        assert!(model.countdown.is_none());
        assert_eq!(model.tick_countdown(), None, "取消后不再触发截屏");
    }

    #[test]
    fn opening_another_capture_keeps_history() {
        let dir = std::env::temp_dir().join("aqua-de-screenshot-history");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let first = dir.join("first.png");
        let second = dir.join("second.png");
        image::save_buffer(&first, &[255u8; 4 * 4 * 4], 4, 4, image::ColorType::Rgba8).unwrap();
        image::save_buffer(&second, &[0u8; 2 * 2 * 4], 2, 2, image::ColorType::Rgba8).unwrap();

        let mut model = Model::open(first.clone());
        model.load(second);
        assert_eq!(model.history, vec![first], "换图后上一张要进历史");

        // 从历史切回去：当前这张会补进历史，历史里不该出现重复项。
        model.load(model.history[0].clone());
        assert_eq!(model.history.len(), 1);
        assert!(model.history.iter().all(|path| path != &model.path));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_as_jpeg_writes_a_jpg_next_to_the_source() {
        let dir = std::env::temp_dir().join("aqua-de-screenshot-jpeg");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("shot.png");
        image::save_buffer(&source, &[200u8; 8 * 8 * 4], 8, 8, image::ColorType::Rgba8).unwrap();

        let mut model = Model::open(source);
        model.save_jpeg = true;
        model.save_annotated().unwrap();
        let jpeg = dir.join("shot-annotated.jpg");
        assert!(jpeg.exists(), "JPEG 应该落在原图同目录");
        let decoded = image::open(&jpeg).unwrap();
        assert_eq!(decoded.width(), 8);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fitted_rect_keeps_aspect_ratio_and_centers() {
        let fit = fit_rect(Size::new(200.0, 100.0), 400, 100);
        assert_eq!(fit.width, 200.0);
        assert_eq!(fit.height, 50.0);
        assert_eq!(fit.y, 25.0);
    }

    #[test]
    fn canvas_receives_a_press_through_the_layer_runtime() {
        let app = crate::app::App::new(false, false, false);
        let model = test_model(800, 600);
        let mut runtime = aqua_layer::UiRuntime::<Message>::new(900, 640).unwrap();
        let mut buffer = vec![0u8; 900 * 640 * 4];
        {
            let mut canvas =
                aqua_layer::Canvas::new(&mut buffer, 900, 640, aqua_layer::PixelFormat::Argb8888)
                    .unwrap();
            runtime
                .render(view(&app, &model, 7), &mut canvas, aqua_layer::Color::WHITE)
                .unwrap();
        }

        let events = [
            iced::Event::Mouse(iced::mouse::Event::CursorMoved {
                position: Point::new(450.0, 300.0),
            }),
            iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)),
        ];
        let messages = runtime.update(view(&app, &model, 7), &events);
        assert!(
            messages
                .iter()
                .any(|message| matches!(message, Message::Screenshot(7, Msg::DragStart(..)))),
            "画布没收到按下：{messages:?}"
        );
    }
}
