//! 渲染层：一帧像素怎么画、怎么交给合成器。
//!
//! `renderer.rs` 的职责是「wgpu swapchain 绑到 `wl_surface` / shm 回退」。
//! 实际落地时先做 **shm 回退**：云主机上没有 `/dev/dri`，Vulkan 起不来，wgpu 那条路
//! 在这台机器上一行都验证不了。反过来 shm 是纯 CPU 的，一定跑得动，而且它才是
//! 合成器没 GPU、或者 wgpu 初始化失败时的兜底路径。
//!
//! 分层刻意做成「画布与后端无关」：
//!
//! - [`Canvas`]：一块 ARGB8888 像素缓冲 + 圆角、渐变、描边、预乘混合。
//!   这一层不认 wayland，可在 Windows 上单测（`cargo test -p aqua-layer`）。
//! - [`shm`]（仅 Linux）：把 `Canvas` 的内容拷进 `wl_shm` 缓冲，`attach` + `damage`
//!   + `commit`。双缓冲 + `wl_buffer.release` 判断能不能复用。
//!
//! 以后接 wgpu，只需要再写一个「把同样的几何录成 draw call」的后端；颜色、圆角、
//! 布局这些代码不用动——这正是把 [`Canvas`] 抽出来的理由。

use std::fmt;

use crate::input_region::Rect;

// ───────────────────────── 像素格式 ─────────────────────────

/// `wl_shm` 的两种 32 位格式。内存里都是 `B, G, R, A` 四个字节（小端）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    /// 带 alpha，且**预乘**。要半透明的 layer surface 必须用它。
    Argb8888,
    /// alpha 位被合成器忽略，用于完全不透明的表面（壁纸、纯色背板）。
    Xrgb8888,
}

impl PixelFormat {
    pub const fn bytes_per_pixel(self) -> usize {
        4
    }

    /// 行距：shell 的表面宽度都是整数、无缩放，所以就是 `width * 4`
    pub const fn stride(self, width: u32) -> usize {
        width as usize * self.bytes_per_pixel()
    }

    pub const fn is_premultiplied(self) -> bool {
        matches!(self, PixelFormat::Argb8888)
    }
}

// ───────────────────────── 颜色 ─────────────────────────

/// 直通（非预乘）的 sRGB 颜色，写法和设计稿里的一致：`Color::hex(0x007AFF)`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Color = Color::rgba(0, 0, 0, 0);
    pub const WHITE: Color = Color::rgb(255, 255, 255);
    pub const BLACK: Color = Color::rgb(0, 0, 0);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// `0xRRGGBB`
    pub const fn hex(rgb: u32) -> Self {
        Self {
            r: ((rgb >> 16) & 0xFF) as u8,
            g: ((rgb >> 8) & 0xFF) as u8,
            b: (rgb & 0xFF) as u8,
            a: 255,
        }
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    /// 线性插值，`t = 0` 取 `self`
    pub fn lerp(self, other: Color, t: f32) -> Color {
        let t = t.clamp(0.0, 1.0);
        let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
        Color {
            r: mix(self.r, other.r),
            g: mix(self.g, other.g),
            b: mix(self.b, other.b),
            a: mix(self.a, other.a),
        }
    }

    /// 写进缓冲时的四字节，已按 ARGB8888 的要求预乘
    pub const fn premultiplied(self) -> [u8; 4] {
        let a = self.a as u32;
        [
            ((self.b as u32 * a + 127) / 255) as u8,
            ((self.g as u32 * a + 127) / 255) as u8,
            ((self.r as u32 * a + 127) / 255) as u8,
            self.a,
        ]
    }
}

// ───────────────────────── 画布 ─────────────────────────

/// 一块可直接改写的像素缓冲（ARGB8888 / XRGB8888 布局）
#[derive(Debug)]
pub struct Canvas<'a> {
    data: &'a mut [u8],
    width: u32,
    height: u32,
    format: PixelFormat,
    /// 本帧真正改到的物理像素包围盒。`begin_frame()` 清空，
    /// `render_at()` 按 iced 的 damage 列表累加；wayland 只上传/报脏这一块。
    damage: Rect,
    /// 这一帧有没有开始记脏。`Canvas::new()` 默认整块脏，但第一次
    /// `add_damage()` 会先清空——这样直接调 `render_at()` 的宿主也不会
    /// 把「默认整块」和「本帧局部」并成整块。
    frame_started: bool,
}

impl<'a> Canvas<'a> {
    /// `data` 至少要有 `stride * height` 字节
    pub fn new(
        data: &'a mut [u8],
        width: u32,
        height: u32,
        format: PixelFormat,
    ) -> Result<Self, PaintError> {
        let need = format.stride(width) * height as usize;
        if data.len() < need {
            return Err(PaintError::BufferTooSmall {
                need,
                got: data.len(),
            });
        }
        Ok(Self {
            data,
            width,
            height,
            format,
            // 默认整块都算脏：调用方没有 begin_frame()/add_damage() 时
            //（截图、离屏合成、测试）仍然是完整一帧。
            damage: Rect::new(0, 0, width as i32, height as i32),
            frame_started: false,
        })
    }

    pub const fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub const fn width(&self) -> u32 {
        self.width
    }

    pub const fn height(&self) -> u32 {
        self.height
    }

    pub const fn format(&self) -> PixelFormat {
        self.format
    }

    pub fn stride(&self) -> usize {
        self.format.stride(self.width)
    }

    pub fn bytes(&self) -> &[u8] {
        self.data
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        self.data
    }

    /// 开始新一帧：先把脏区清空，再由各次 `render_at()` 往里并。
    /// 一帧只调用一次；同一块画布上多次 render（合成模式的首帧补画）
    /// 会自然合并成并集。
    pub fn begin_frame(&mut self) {
        self.damage = Rect::new(0, 0, 0, 0);
        self.frame_started = true;
    }

    /// 本帧脏区（物理像素）。空矩形表示这一帧什么都没变。
    pub fn damage(&self) -> Rect {
        self.damage
    }

    /// 这块画布有没有开始记脏。没有的话，`render_at()` 必须按整块画：
    /// 新画布 / 截图 / 离屏合成没有上一帧像素可保留。
    pub fn is_frame_started(&self) -> bool {
        self.frame_started
    }

    /// 整块都脏：尺寸变化、首帧、主题切换时用。
    pub fn mark_full(&mut self) {
        self.damage = Rect::new(0, 0, self.width as i32, self.height as i32);
        self.frame_started = true;
    }

    /// 并入一块脏矩形（物理像素，自动裁到画布内）。
    pub fn add_damage(&mut self, rect: Rect) {
        // 调用方没显式 begin_frame()：这是一块新画布 / 截图 / 离屏合成，
        // 默认整块脏，不能把默认值清掉，否则只会画出 damage 那几条。
        if !self.frame_started {
            return;
        }
        let Some(rect) = rect.clamp(self.width as i32, self.height as i32) else {
            return;
        };
        if self.damage.is_empty() {
            self.damage = rect;
            return;
        }

        let x0 = self.damage.x.min(rect.x);
        let y0 = self.damage.y.min(rect.y);
        let x1 = self.damage.right().max(rect.right());
        let y1 = self.damage.bottom().max(rect.bottom());
        self.damage = Rect::new(x0, y0, x1 - x0, y1 - y0);
    }

    /// 把另一张画布叠到本画布的 `(x, y)` 处（预乘 source-over）。
    ///
    /// 合成器/预览要按表面拼图时用它：每块表面各自画进自己的画布，
    /// 再按 z 序贴到整屏画布上——和合成器做的事一模一样。
    pub fn draw_canvas(&mut self, src: &Canvas<'_>, x: i32, y: i32) {
        let (src_w, src_h) = src.size();
        let src_stride = src.stride();
        let dst_stride = self.stride();

        for sy in 0..src_h as i32 {
            let dy = y + sy;
            if dy < 0 || dy >= self.height as i32 {
                continue;
            }
            for sx in 0..src_w as i32 {
                let dx = x + sx;
                if dx < 0 || dx >= self.width as i32 {
                    continue;
                }

                let s = &src.data[sy as usize * src_stride + sx as usize * 4..][..4];
                let a = s[3] as u32;
                if a == 0 {
                    continue;
                }

                let d = &mut self.data[dy as usize * dst_stride + dx as usize * 4..][..4];
                if a == 255 {
                    d.copy_from_slice(s);
                    continue;
                }

                // 预乘源的 over：out = src + dst * (1 - a)
                let inv = 255 - a;
                for channel in 0..4 {
                    let out = s[channel] as u32 + (d[channel] as u32 * inv + 127) / 255;
                    d[channel] = out.min(255) as u8;
                }
            }
        }
    }

    /// 把一张 **预乘** RGBA 像素（每像素 R,G,B,A，`stride == width * 4`）铺进画布。
    ///
    /// 这是给 iced 用的通道：`iced_vello_cpu` 截图出来就是预乘 RGBA
    /// （`tests/iced_render.rs::translucent_pixels_arrive_premultiplied` 钉住了这条），
    /// 而 wl_shm 要的是预乘 BGRA，所以这里只做换序。**不要再乘 alpha**：
    /// 透明底上乘第二次会整体发暗。
    pub fn blit_rgba(&mut self, rgba: &[u8]) -> Result<(), PaintError> {
        let need = self.width as usize * self.height as usize * 4;
        if rgba.len() < need {
            return Err(PaintError::BufferTooSmall {
                need,
                got: rgba.len(),
            });
        }

        let opaque = self.format == PixelFormat::Xrgb8888;
        let stride = self.stride();

        for y in 0..self.height as usize {
            let src = &rgba[y * self.width as usize * 4..(y + 1) * self.width as usize * 4];
            let dst = &mut self.data[y * stride..y * stride + self.width as usize * 4];

            for (src, dst) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                let a = if opaque { 255 } else { src[3] };
                dst[0] = src[2];
                dst[1] = src[1];
                dst[2] = src[0];
                dst[3] = a;
            }
        }

        Ok(())
    }

    /// 整块铺色（不混合，直接覆盖）。新一帧都从它开始。
    pub fn clear(&mut self, color: Color) {
        let len = self.stride() * self.height as usize;
        if color == Color::TRANSPARENT {
            // 最常见的路径：透明表面整块归零，直接 memset。
            self.data[..len].fill(0);
        } else {
            let px = color.premultiplied();
            for chunk in self.data[..len].chunks_exact_mut(4) {
                chunk.copy_from_slice(&px);
            }
        }
        self.mark_full();
    }

    /// 源覆盖混合（premultiplied over）。`coverage` 是抗锯齿覆盖率，0..=1。
    fn blend(&mut self, x: u32, y: u32, color: Color, coverage: f32) {
        if x >= self.width || y >= self.height {
            return;
        }
        let a = (color.a as f32 / 255.0) * coverage.clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }

        let idx = y as usize * self.stride() + x as usize * 4;
        let dst = &mut self.data[idx..idx + 4];
        let inv = 1.0 - a;

        let r = color.r as f32 * a + dst[2] as f32 * inv;
        let g = color.g as f32 * a + dst[1] as f32 * inv;
        let b = color.b as f32 * a + dst[0] as f32 * inv;
        let out_a = a * 255.0 + dst[3] as f32 * inv;

        dst[0] = b.round().clamp(0.0, 255.0) as u8;
        dst[1] = g.round().clamp(0.0, 255.0) as u8;
        dst[2] = r.round().clamp(0.0, 255.0) as u8;
        dst[3] = out_a.round().clamp(0.0, 255.0) as u8;
    }

    /// 矩形铺色（不做抗锯齿，边缘就是硬边）
    pub fn fill_rect(&mut self, rect: Rect, color: Color) {
        let (x0, y0, x1, y1) = self.clip(rect);
        for y in y0..y1 {
            for x in x0..x1 {
                self.blend(x as u32, y as u32, color, 1.0);
            }
        }
    }

    /// 圆角矩形，`radius` 单位是像素
    pub fn fill_round_rect(&mut self, rect: Rect, radius: f32, color: Color) {
        self.fill_round_rect_gradient(rect, radius, color, color);
    }

    /// 圆角矩形 + 纵向渐变
    pub fn fill_round_rect_gradient(&mut self, rect: Rect, radius: f32, top: Color, bottom: Color) {
        let height = rect.height.max(1) as f32;
        let base = rect.y as f32;
        self.paint_rounded(rect, |px, py| {
            let t = (py - base) / height;
            (top.lerp(bottom, t), rounded_coverage(px, py, rect, radius))
        });
    }

    /// 圆角矩形描边（向内，`thickness` 像素）
    pub fn stroke_round_rect(&mut self, rect: Rect, radius: f32, thickness: f32, color: Color) {
        if thickness <= 0.0 {
            return;
        }
        let inset = thickness as i32;
        let inner = Rect::new(
            rect.x + inset,
            rect.y + inset,
            rect.width - inset * 2,
            rect.height - inset * 2,
        );
        let inner_radius = (radius - thickness).max(0.0);

        self.paint_rounded(rect, |px, py| {
            let outer = rounded_coverage(px, py, rect, radius);
            let hole = if inner.is_empty() {
                0.0
            } else {
                rounded_coverage(px, py, inner, inner_radius)
            };
            (color, (outer - hole).clamp(0.0, 1.0))
        });
    }

    /// 纵向渐变矩形（不圆角）
    pub fn fill_rect_gradient(&mut self, rect: Rect, top: Color, bottom: Color) {
        let height = rect.height.max(1) as f32;
        let base = rect.y as f32;
        let (x0, y0, x1, y1) = self.clip(rect);
        for y in y0..y1 {
            let t = (y as f32 + 0.5 - base) / height;
            let color = top.lerp(bottom, t);
            for x in x0..x1 {
                self.blend(x as u32, y as u32, color, 1.0);
            }
        }
    }

    /// 矩形与画布的交集（左闭右开）
    fn clip(&self, rect: Rect) -> (i32, i32, i32, i32) {
        let x0 = rect.x.max(0);
        let y0 = rect.y.max(0);
        let x1 = rect.right().min(self.width as i32);
        let y1 = rect.bottom().min(self.height as i32);
        if x1 <= x0 || y1 <= y0 {
            (0, 0, 0, 0)
        } else {
            (x0, y0, x1, y1)
        }
    }

    /// 圆角几何的公共循环：`shader` 决定每个像素的颜色与覆盖率
    fn paint_rounded<F>(&mut self, rect: Rect, mut shader: F)
    where
        F: FnMut(f32, f32) -> (Color, f32),
    {
        if rect.is_empty() {
            return;
        }
        let (x0, y0, x1, y1) = self.clip(rect);
        for y in y0..y1 {
            for x in x0..x1 {
                let (color, coverage) = shader(x as f32 + 0.5, y as f32 + 0.5);
                if coverage > 0.0 {
                    self.blend(x as u32, y as u32, color, coverage);
                }
            }
        }
    }
}

/// 圆角矩形的有符号距离场，负值在内侧
fn rounded_rect_distance(px: f32, py: f32, rect: Rect, radius: f32) -> f32 {
    let w = rect.width as f32;
    let h = rect.height as f32;
    let r = radius.clamp(0.0, w.min(h) * 0.5);

    // 以矩形中心为原点；`qx/qy` 是「到圆角圆心那条线」的距离
    let qx = (px - (rect.x as f32 + w * 0.5)).abs() - (w * 0.5 - r);
    let qy = (py - (rect.y as f32 + h * 0.5)).abs() - (h * 0.5 - r);

    let outside = qx.max(0.0).hypot(qy.max(0.0));
    outside + qx.max(qy).min(0.0) - r
}

/// 1px 解析抗锯齿：距离场在 ±0.5px 之间过渡
fn rounded_coverage(px: f32, py: f32, rect: Rect, radius: f32) -> f32 {
    (0.5 - rounded_rect_distance(px, py, rect, radius)).clamp(0.0, 1.0)
}

// ───────────────────────── 导出 ─────────────────────────

/// 把画布导成 24 位 BMP。
///
/// 给调试与视觉回归用：截图工具会被 DPI、遮挡、合成器差异影响，而 BMP 是
/// 「这段视图 + 这个尺寸」的确定输出，改完代码跑一遍就能逐像素比。
/// 画布是预乘 BGRA，这里还原成直通 BGR（BMP 没有 alpha 通道）。
pub fn write_bmp(canvas: &Canvas<'_>, path: impl AsRef<std::path::Path>) -> std::io::Result<()> {
    use std::io::Write;

    let (width, height) = canvas.size();
    let stride = canvas.stride();
    let data = canvas.bytes();

    let row = (width as usize * 3 + 3) & !3;
    let image_size = row * height as usize;
    let file_size = 54 + image_size;

    let mut out = Vec::with_capacity(file_size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes()); // 正数 = 自下而上
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(image_size as u32).to_le_bytes());
    out.extend_from_slice(&[0u8; 16]);

    for y in (0..height as usize).rev() {
        let mut line = vec![0u8; row];
        for x in 0..width as usize {
            let src = &data[y * stride + x * 4..][..4];
            let alpha = src[3].max(1) as u32;
            line[x * 3] = ((src[0] as u32 * 255 / alpha).min(255)) as u8;
            line[x * 3 + 1] = ((src[1] as u32 * 255 / alpha).min(255)) as u8;
            line[x * 3 + 2] = ((src[2] as u32 * 255 / alpha).min(255)) as u8;
        }
        out.extend_from_slice(&line);
    }

    std::fs::File::create(path)?.write_all(&out)
}

// ───────────────────────── 错误 ─────────────────────────

#[derive(Debug)]
pub enum PaintError {
    /// 给的缓冲比 `stride * height` 小
    BufferTooSmall { need: usize, got: usize },
    /// 画布尺寸和合成器 configure 的尺寸不一致（说明上层没跟着 Resize 走）
    SizeMismatch {
        expected: (u32, u32),
        actual: (u32, u32),
    },
    /// 生命周期闸门拒绝了这一帧（没 configure / 正在 remap / 输出全没了 / 已销毁）
    Lifecycle(crate::lifecycle::CommitError),
    /// 两块缓冲都还在合成器手里
    NoFreeBuffer,
    /// 表面下标越界
    UnknownSurface(usize),
    /// shm 池创建 / 扩容 / 映射失败
    Shm(String),
    /// 建 `wl_region` 失败
    Region(String),
}

impl fmt::Display for PaintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PaintError::BufferTooSmall { need, got } => {
                write!(f, "缓冲太小：需要 {need} 字节，只有 {got}")
            }
            PaintError::SizeMismatch { expected, actual } => {
                write!(f, "尺寸不符：合成器给 {expected:?}，画布是 {actual:?}")
            }
            PaintError::Lifecycle(err) => write!(f, "生命周期不允许绘制：{err:?}"),
            PaintError::NoFreeBuffer => write!(f, "两块缓冲都被合成器占着，等 release"),
            PaintError::UnknownSurface(index) => write!(f, "没有第 {index} 块表面"),
            PaintError::Shm(err) => write!(f, "共享内存出错：{err}"),
            PaintError::Region(err) => write!(f, "输入区域出错：{err}"),
        }
    }
}

impl std::error::Error for PaintError {}

/// 一帧画完的结果，给上层做节流用
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PaintOutcome {
    pub size: (u32, u32),
    /// 这块表面至今提交过多少帧
    pub frame: u64,
    /// 这一帧是否顺手注册了新的 frame callback
    pub requested_callback: bool,
}

// ───────────────────────── Linux：shm 后端 ─────────────────────────

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
pub mod shm {
    use std::collections::VecDeque;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    use smithay_client_toolkit::shm::{Shm, raw::RawPool};
    use wayland_client::{
        Connection, Dispatch, QueueHandle,
        protocol::{wl_buffer, wl_shm},
    };

    use super::{Canvas, PaintError, PixelFormat};
    use crate::input_region::Rect;
    use crate::wayland::HostState;

    /// `wl_buffer` 的 userdata：这块缓冲是不是还被合成器占着。
    ///
    /// 只有 `release` 是可靠凭据——`attach` 之后立刻复用同一块缓冲会让合成器
    /// 读到正在被改写的像素（撕裂或花屏）。
    pub struct BufferTag(pub Arc<AtomicBool>);

    impl Dispatch<wl_buffer::WlBuffer, BufferTag, HostState> for HostState {
        fn event(
            _state: &mut HostState,
            _proxy: &wl_buffer::WlBuffer,
            event: wl_buffer::Event,
            data: &BufferTag,
            _conn: &Connection,
            _qh: &QueueHandle<HostState>,
        ) {
            if let wl_buffer::Event::Release = event {
                data.0.store(false, Ordering::Release);
            }
        }
    }

    pub fn wl_format(format: PixelFormat) -> wl_shm::Format {
        match format {
            PixelFormat::Argb8888 => wl_shm::Format::Argb8888,
            PixelFormat::Xrgb8888 => wl_shm::Format::Xrgb8888,
        }
    }

    /// shm 池子的尺寸上限。协议只收 i32 字节数，算错一位就会变成负数，
    /// 服务器那边报 `invalid wl_shm_pool size`，整条连接立刻判死、外壳重启。
    pub const MAX_POOL_BYTES: usize = 512 << 20;

    /// 池子涨到这个数就整块重开（见 [`ShmPool::ensure`]）。
    ///
    /// 表面尺寸一变就要新切两块缓冲，旧的那两块还留在池子里。窗口贴着
    /// 屏幕边拖动时表面尺寸会按 8px 台阶变几次，`SurfaceBuffers` 会把**用过的
    /// 尺寸**记下来、回到同一尺寸直接复用，于是常见的贴边往返根本不长池子；
    /// 只有从没到过的尺寸才往池尾加。池尾加到 160MB 才丢掉旧池重开——重开
    /// 那一刻所有表面都得重开缓冲、重画一帧，是能摸到的一顿，所以宁肯占着
    /// 内存也不要经常触发（真机 4G 内存，160MB shm 不算什么）。
    pub const RESET_POOL_BYTES: usize = 160 << 20;

    /// 整个进程共用的一块 shm pool，各表面从池尾切自己的缓冲。
    ///
    /// 池子只增不减（协议也只允许变大）。表面重建（键盘三态 remap）会另开新块，
    /// 旧块作废——外壳表面数量是个位数、remap 极少发生，这点浪费可以接受，
    /// 换来的是「永远不复用可能还在屏上的偏移」这条简单不变式。
    #[derive(Default)]
    pub struct ShmPool {
        pool: Option<RawPool>,
        /// 池子重开过几次。表面靠它判断手里的偏移还有没有效。
        generation: u64,
    }

    impl ShmPool {
        pub fn new() -> Self {
            Self {
                pool: None,
                generation: 0,
            }
        }

        /// 已经切出去多少字节
        pub fn len(&self) -> usize {
            self.pool.as_ref().map(RawPool::len).unwrap_or(0)
        }

        pub fn is_empty(&self) -> bool {
            self.len() == 0
        }

        /// 池子的「代」。整块重开时 +1，之前切出去的偏移全部作废。
        pub fn generation(&self) -> u64 {
            self.generation
        }

        /// 涨到上限就整块重开（单独一个函数，好让表面在挑偏移**之前**先问一次）
        fn maybe_reset(&mut self) {
            if self.len() >= RESET_POOL_BYTES {
                if std::env::var_os("AQUA_TRACE_PTR").is_some() {
                    eprintln!("[pool] 到 {} 字节，整块重开", self.len());
                }
                self.pool = None;
                self.generation += 1;
            }
        }

        fn ensure(&mut self, shm: &Shm, need: usize) -> Result<(), PaintError> {
            // 协议只收 i32 字节数：算错一位就会变成负数，服务器那边报
            // `invalid wl_shm_pool size`，整个连接立刻判死、外壳重启。
            // 这里先自己拦下——宁可这一帧不画，也不能把进程带走。
            if need > MAX_POOL_BYTES {
                return Err(PaintError::Shm(format!(
                    "池子要 {need} 字节，超出上限 {}",
                    MAX_POOL_BYTES
                )));
            }
            if std::env::var_os("AQUA_TRACE_PTR").is_some() && self.len() < need {
                eprintln!("[pool] 长到 need={need}（原来 {}）", self.len());
            }
            // 涨到上限就整块重开：旧缓冲跟着表面下一帧一起作废，池子回到 0
            self.maybe_reset();
            match &mut self.pool {
                Some(pool) if pool.len() >= need => Ok(()),
                Some(pool) => pool
                    .resize(need)
                    .map_err(|err| PaintError::Shm(err.to_string())),
                None => {
                    let pool =
                        RawPool::new(need, shm).map_err(|err| PaintError::Shm(err.to_string()))?;
                    self.pool = Some(pool);
                    Ok(())
                }
            }
        }

        fn create_buffer(
            &mut self,
            offset: usize,
            width: i32,
            height: i32,
            format: PixelFormat,
            busy: Arc<AtomicBool>,
            qh: &QueueHandle<HostState>,
        ) -> wl_buffer::WlBuffer {
            let pool = self.pool.as_mut().expect("ensure 之后池子一定存在");
            let stride = format.stride(width as u32) as i32;
            pool.create_buffer(
                offset as i32,
                width,
                height,
                stride,
                wl_format(format),
                BufferTag(busy),
                qh,
            )
        }

        /// 把画布内容拷进池子。只拷 `damage` 覆盖的物理像素：
        /// 桌面/窗口一帧通常只有几十像素高的变化，没必要每帧搬 5–23 MB。
        fn write(
            &mut self,
            offset: usize,
            canvas: &Canvas<'_>,
            damage: Rect,
        ) -> Result<(), PaintError> {
            let pool = self
                .pool
                .as_mut()
                .ok_or_else(|| PaintError::Shm("池子还没建好".into()))?;

            let frame_len = canvas.stride() * canvas.height() as usize;
            let mapped = pool.mmap();
            if offset + frame_len > mapped.len() {
                return Err(PaintError::Shm(format!(
                    "越界写：{offset}+{frame_len} > {}",
                    mapped.len()
                )));
            }

            let Some(rect) = damage.clamp(canvas.width() as i32, canvas.height() as i32) else {
                return Ok(());
            };
            let stride = canvas.stride();
            let bytes = canvas.bytes();
            for y in rect.y..rect.bottom() {
                let row = y as usize * stride;
                let start = row + rect.x as usize * 4;
                let end = start + rect.width as usize * 4;
                mapped[offset + start..offset + end].copy_from_slice(&bytes[start..end]);
            }
            Ok(())
        }

        /// 把一张**现成的**预乘 ARGB 位图放进池子，返回它的 `wl_buffer`。
        ///
        /// 光标走的不是 `Canvas` 那条路（32×32 的小图，没必要为一帧开一块画布），
        /// 但缓冲的分配规则一样：只从池尾切、永不复用可能还在屏上的偏移。
        pub fn image_buffer(
            &mut self,
            shm: &Shm,
            qh: &QueueHandle<HostState>,
            width: i32,
            height: i32,
            bytes: &[u8],
        ) -> Result<wl_buffer::WlBuffer, PaintError> {
            if width <= 0 || height <= 0 {
                return Err(PaintError::Shm(format!("图片尺寸非法：{width}x{height}")));
            }

            let len = width as usize * height as usize * 4;
            if bytes.len() < len {
                return Err(PaintError::Shm(format!(
                    "像素不足：要 {len} 字节，只有 {}",
                    bytes.len()
                )));
            }

            let base = self.len();
            self.ensure(shm, base + len)?;

            let busy = Arc::new(AtomicBool::new(false));
            let buffer = self.create_buffer(
                base,
                width,
                height,
                PixelFormat::Argb8888,
                busy,
                qh,
            );

            let pool = self.pool.as_mut().expect("ensure 之后池子一定存在");
            let mapped = pool.mmap();
            mapped[base..base + len].copy_from_slice(&bytes[..len]);

            Ok(buffer)
        }
    }

    /// 一块表面的双缓冲：一块在屏上，一块在画
    #[derive(Default)]
    pub struct SurfaceBuffers {
        size: (i32, i32),
        format: Option<PixelFormat>,
        slots: Vec<Slot>,
        /// 这块表面用过的其它尺寸 → 当初切给它的池内偏移。
        ///
        /// 拖窗口贴到屏幕边时，表面的外扩会被一点点压小（投影让位），尺寸
        /// 于是按 8px 台阶变几次。池子只增不减，来回拖几趟就能把 64MB 用满、
        /// 触发整池重开（所有表面一起重新 mmap + 重画，真机上是明显的一顿）。
        /// 记住「这个尺寸以前切过哪一段」，回到同一个尺寸就直接复用，
        /// 池子只在这块表面**从没到过的尺寸**上才长。
        seen: Vec<((i32, i32), usize)>,
        /// 上次对齐的池子代数：对不上就把 `seen` / `slots` 全作废
        generation: u64,
        /// 最近若干帧的脏矩形。局部上传是「从当前画布抠一块写进某块槽」，
        /// 如果这块槽上次写完之后又错过了别的帧，必须把那些帧的脏区一起
        /// 补进去，否则静止界面会在两块缓冲之间来回闪。
        history: VecDeque<(u64, Rect)>,
        /// 已 upload 过多少帧（空帧不 upload，不占号）
        frame: u64,
    }

    struct Slot {
        buffer: wl_buffer::WlBuffer,
        offset: usize,
        busy: Arc<AtomicBool>,
        /// 这块槽上次写到了哪一帧；`None` 表示还没完整写过，第一次必须整块拷贝。
        synced_frame: Option<u64>,
    }

    impl SurfaceBuffers {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn size(&self) -> (i32, i32) {
            self.size
        }

        pub fn count(&self) -> usize {
            self.slots.len()
        }

        /// 尺寸 / 格式变了就重开两块；否则原样复用
        pub fn prepare(
            &mut self,
            pool: &mut ShmPool,
            shm: &Shm,
            qh: &QueueHandle<HostState>,
            size: (i32, i32),
            format: PixelFormat,
        ) -> Result<(), PaintError> {
            if self.size == size && self.format == Some(format) && !self.slots.is_empty() {
                return Ok(());
            }
            if size.0 <= 0 || size.1 <= 0 {
                return Err(PaintError::Shm(format!("尺寸非法：{size:?}")));
            }

            // 池子整块重开过：手里的偏移全部作废，缓存也一起丢
            let generation = pool.generation();
            if self.generation != generation {
                self.seen.clear();
                self.slots.clear();
                self.size = (0, 0);
                self.format = None;
                self.generation = generation;
            }

            // 尺寸/格式换了就是一套全新的缓冲，旧帧的脏区历史不再适用。
            self.history.clear();
            self.frame = 0;

            let frame_len = format.stride(size.0 as u32) * size.1 as usize;
            // 回到用过的尺寸：直接复用原来那段，池子不长
            let base = self
                .seen
                .iter()
                .find(|(seen, _)| *seen == size)
                .map(|(_, base)| *base)
                .unwrap_or_else(|| pool.len());

            if base == pool.len() {
                if std::env::var_os("AQUA_TRACE_PTR").is_some() {
                    eprintln!("[buf] 换缓冲 {size:?}（原来 {:?}）", self.size);
                }
                pool.ensure(shm, base + frame_len * 2)?;
                // 只记最近 4 个尺寸：拖到边、拖回来、再拖回去这种往返最多碰到
                // 两三档；记太多等于把池子按尺寸数量线性占满。
                if self.seen.len() >= 4 {
                    self.seen.remove(0);
                }
                self.seen.push((size, base));
            }

            let mut slots = Vec::with_capacity(2);
            for i in 0..2 {
                let busy = Arc::new(AtomicBool::new(false));
                let buffer = pool.create_buffer(
                    base + frame_len * i,
                    size.0,
                    size.1,
                    format,
                    Arc::clone(&busy),
                    qh,
                );
                slots.push(Slot {
                    buffer,
                    offset: base + frame_len * i,
                    busy,
                    synced_frame: None,
                });
            }

            self.slots = slots;
            self.size = size;
            self.format = Some(format);
            self.generation = pool.generation();
            Ok(())
        }

        pub fn buffer(&self, index: usize) -> &wl_buffer::WlBuffer {
            &self.slots[index].buffer
        }

        /// 有没有一块已经完整写过的缓冲。空帧（damage 为空）时如果已经有
        /// 内容，就直接 commit、不 attach 新缓冲——否则双缓冲会把另一块
        /// 「上一帧还没收到这次改动」的旧缓冲翻上来，静止界面会闪。
        pub fn has_content(&self) -> bool {
            self.slots.iter().any(|slot| slot.synced_frame.is_some())
        }
    }

    /// 把一帧写进空闲缓冲，返回槽位下标（调用方随后 attach + commit）
    /// 以及这次是否整块重写（第一次用 / 脏区历史缺口）。
    pub fn upload(
        pool: &mut ShmPool,
        buffers: &mut SurfaceBuffers,
        canvas: &Canvas<'_>,
    ) -> Result<(usize, bool), PaintError> {
        let (w, h) = canvas.size();
        if buffers.size() != (w as i32, h as i32) || buffers.format != Some(canvas.format()) {
            return Err(PaintError::SizeMismatch {
                expected: (
                    buffers.size().0.max(0) as u32,
                    buffers.size().1.max(0) as u32,
                ),
                actual: (w, h),
            });
        }

        let slot = buffers
            .slots
            .iter()
            .position(|slot| !slot.busy.load(Ordering::Acquire))
            .ok_or(PaintError::NoFreeBuffer)?;

        let frame = buffers.frame;
        let current = canvas.damage();
        let full_rect = Rect::new(0, 0, w as i32, h as i32);

        // 局部上传写的是「当前画布」的一块。如果这块槽上次写完后错过了
        // 别的帧，必须把那些帧的脏区一起补写进来；历史不完整就退回整块。
        let (write, full) = match buffers.slots[slot].synced_frame {
            None => (full_rect, true),
            Some(synced) => {
                let complete = buffers
                    .history
                    .front()
                    .map(|(oldest, _)| *oldest <= synced.saturating_add(1))
                    .unwrap_or(synced == frame);
                if !complete {
                    (full_rect, true)
                } else {
                    let mut union = current;
                    for (frame, damage) in &buffers.history {
                        if *frame > synced {
                            union = union.union(*damage);
                        }
                    }
                    (union, false)
                }
            }
        };

        pool.write(buffers.slots[slot].offset, canvas, write)?;
        buffers.slots[slot].synced_frame = Some(frame);
        buffers.slots[slot].busy.store(true, Ordering::Release);
        buffers.history.push_back((frame, current));
        if buffers.history.len() > 64 {
            buffers.history.pop_front();
        }
        buffers.frame = frame + 1;
        Ok((slot, full))
    }
}

// ───────────────────────── 单测（Windows 也能跑） ─────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas<'a>(data: &'a mut [u8], w: u32, h: u32) -> Canvas<'a> {
        Canvas::new(data, w, h, PixelFormat::Argb8888).expect("缓冲够大")
    }

    fn pixel(c: &Canvas<'_>, x: u32, y: u32) -> [u8; 4] {
        let idx = y as usize * c.stride() + x as usize * 4;
        let s = &c.bytes()[idx..idx + 4];
        [s[0], s[1], s[2], s[3]]
    }

    #[test]
    fn stride_is_four_bytes_per_pixel() {
        assert_eq!(PixelFormat::Argb8888.stride(1512), 6048);
        assert_eq!(PixelFormat::Xrgb8888.stride(0), 0);
    }

    #[test]
    fn rejects_short_buffer() {
        let mut data = [0u8; 8];
        let err = Canvas::new(&mut data, 4, 4, PixelFormat::Argb8888).unwrap_err();
        assert!(matches!(
            err,
            PaintError::BufferTooSmall { need: 64, got: 8 }
        ));
    }

    #[test]
    fn opaque_fill_writes_bgra_bytes() {
        let mut data = [0u8; 16];
        let mut c = canvas(&mut data, 2, 2);
        c.clear(Color::hex(0x007AFF));
        // 0x007AFF → R=0x00 G=0x7A B=0xFF，内存顺序 B,G,R,A
        assert_eq!(pixel(&c, 0, 0), [0xFF, 0x7A, 0x00, 0xFF]);
        assert_eq!(pixel(&c, 1, 1), [0xFF, 0x7A, 0x00, 0xFF]);
    }

    #[test]
    fn clear_transparent_zeroes_everything() {
        let mut data = [0xEEu8; 16];
        let mut c = canvas(&mut data, 2, 2);
        c.clear(Color::TRANSPARENT);
        assert_eq!(c.bytes(), &[0u8; 16]);
    }

    #[test]
    fn semitransparent_white_over_black_is_mid_gray() {
        let mut data = [0u8; 16];
        let mut c = canvas(&mut data, 2, 2);
        c.clear(Color::BLACK);
        c.fill_rect(Rect::new(0, 0, 2, 2), Color::WHITE.with_alpha(128));
        let px = pixel(&c, 0, 0);
        // 白 50% 盖黑 ≈ 128，允许 ±2 的取整误差
        for ch in &px[..3] {
            assert!((*ch as i32 - 128).abs() <= 2, "看到 {px:?}");
        }
        assert_eq!(px[3], 255, "盖在黑上，alpha 应该饱和");
    }

    #[test]
    fn premultiplied_channels_never_exceed_alpha() {
        let mut data = [0u8; 16];
        let mut c = canvas(&mut data, 2, 2);
        c.clear(Color::TRANSPARENT);
        c.fill_rect(Rect::new(0, 0, 2, 2), Color::hex(0xFF0000).with_alpha(128));
        let [b, g, r, a] = pixel(&c, 0, 0);
        assert!(r <= a && g <= a && b <= a, "预乘后任何通道都不能大于 alpha");
        assert!((r as i32 - 128).abs() <= 2);
        assert!((a as i32 - 128).abs() <= 2);
    }

    #[test]
    fn fill_rect_clips_to_canvas() {
        let mut data = [0u8; 16];
        let mut c = canvas(&mut data, 2, 2);
        c.clear(Color::TRANSPARENT);
        // 完全在外
        c.fill_rect(Rect::new(-8, -8, 4, 4), Color::WHITE);
        assert_eq!(c.bytes(), &[0u8; 16]);
        // 一半在外
        c.fill_rect(Rect::new(-1, -1, 2, 2), Color::WHITE);
        assert_eq!(pixel(&c, 0, 0), [255, 255, 255, 255]);
        assert_eq!(pixel(&c, 1, 1), [0, 0, 0, 0]);
    }

    #[test]
    fn round_rect_keeps_corner_transparent() {
        let mut data = [0u8; 32 * 32 * 4];
        let mut c = canvas(&mut data, 32, 32);
        c.clear(Color::TRANSPARENT);
        c.fill_round_rect(Rect::new(0, 0, 32, 32), 8.0, Color::WHITE);

        assert_eq!(pixel(&c, 0, 0)[3], 0, "圆角外应完全透明");
        assert_eq!(pixel(&c, 1, 1)[3], 0, "圆角外应完全透明");
        assert_eq!(pixel(&c, 16, 16)[3], 255, "中心应不透明");
        assert_eq!(pixel(&c, 16, 1)[3], 255, "上边中点应不透明");
    }

    #[test]
    fn gradient_reaches_both_ends() {
        let mut data = [0u8; 4 * 64 * 4];
        let mut c = canvas(&mut data, 4, 64);
        c.clear(Color::TRANSPARENT);
        c.fill_rect_gradient(
            Rect::new(0, 0, 4, 64),
            Color::hex(0x454545),
            Color::hex(0x1A1A1A),
        );
        let top = pixel(&c, 0, 0);
        let bottom = pixel(&c, 0, 63);
        assert!(
            (top[2] as i32 - 0x45).abs() <= 2,
            "顶部应接近 0x45，看到 {top:?}"
        );
        assert!(
            (bottom[2] as i32 - 0x1A).abs() <= 2,
            "底部应接近 0x1A，看到 {bottom:?}"
        );
    }

    #[test]
    fn stroke_leaves_the_inside_untouched() {
        let mut data = [0u8; 40 * 40 * 4];
        let mut c = canvas(&mut data, 40, 40);
        c.clear(Color::TRANSPARENT);
        c.stroke_round_rect(Rect::new(0, 0, 40, 40), 10.0, 2.0, Color::WHITE);

        assert_eq!(pixel(&c, 20, 20)[3], 0, "描边不该填中间");
        assert!(pixel(&c, 20, 0)[3] > 200, "上边应有描边");
    }

    #[test]
    fn buffer_must_hold_stride_times_height() {
        // 1152×55 的 Dock：stride 4608，整帧 253440 字节
        let need = PixelFormat::Argb8888.stride(1152) * 55;
        assert_eq!(need, 253_440);

        let mut data = vec![0u8; need - 1];
        assert!(Canvas::new(&mut data, 1152, 55, PixelFormat::Argb8888).is_err());

        let mut data = vec![0u8; need];
        assert!(Canvas::new(&mut data, 1152, 55, PixelFormat::Argb8888).is_ok());
    }

    #[test]
    fn blit_rgba_swaps_channels_only() {
        let mut data = [0u8; 2 * 1 * 4];
        let mut c = canvas(&mut data, 2, 1);

        // 不透明红 + 半透明白（vello-cpu 出来的就是预乘值：255×0.5 ≈ 128）
        let rgba = [255, 0, 0, 255, 128, 128, 128, 128];
        c.blit_rgba(&rgba).unwrap();

        // 内存序是 B,G,R,A
        assert_eq!(pixel(&c, 0, 0), [0, 0, 255, 255]);
        assert_eq!(
            pixel(&c, 1, 0),
            [128, 128, 128, 128],
            "预乘输入只换序，不能再乘一次 alpha"
        );
    }

    #[test]
    fn blit_rgba_forces_opaque_on_xrgb() {
        let mut data = [0u8; 4];
        let mut c = Canvas::new(&mut data, 1, 1, PixelFormat::Xrgb8888).unwrap();
        c.blit_rgba(&[10, 20, 30, 0]).unwrap();
        assert_eq!(pixel(&c, 0, 0), [30, 20, 10, 255], "XRGB 没有 alpha 通道");
    }

    #[test]
    fn blit_rgba_rejects_short_buffers() {
        let mut data = [0u8; 4 * 4];
        let mut c = canvas(&mut data, 2, 2);
        assert!(c.blit_rgba(&[0u8; 15]).is_err());
        assert!(c.blit_rgba(&[0u8; 16]).is_ok());
    }

    #[test]
    fn draw_canvas_places_and_blends() {
        let mut src_data = [0u8; 2 * 2 * 4];
        let mut dst_data = [0u8; 6 * 6 * 4];

        {
            let mut src = canvas(&mut src_data, 2, 2);
            src.clear(Color::hex(0xFF0000));
            let mut dst = canvas(&mut dst_data, 6, 6);
            dst.clear(Color::TRANSPARENT);
            dst.draw_canvas(&src, 2, 3);

            assert_eq!(pixel(&dst, 2, 3), [0, 0, 255, 255], "左上角贴到 (2,3)");
            assert_eq!(pixel(&dst, 3, 4), [0, 0, 255, 255]);
            assert_eq!(pixel(&dst, 2, 2)[3], 0, "画布外面不该被涂");
            assert_eq!(pixel(&dst, 4, 3)[3], 0);
        }

        // 半透明叠加：50% 白压在不透明红上
        let mut src_data = [0u8; 4];
        let mut dst_data = [0u8; 4];
        let mut src = canvas(&mut src_data, 1, 1);
        src.clear(Color::WHITE.with_alpha(128));
        let mut dst = canvas(&mut dst_data, 1, 1);
        dst.clear(Color::hex(0xFF0000));
        dst.draw_canvas(&src, 0, 0);

        let out = pixel(&dst, 0, 0);
        assert!(
            out[0] >= 120 && out[0] <= 135,
            "蓝通道应被白色提亮，看到 {out:?}"
        );
        assert!(out[2] >= 120, "红通道应接近 128+，看到 {out:?}");
    }

    #[test]
    fn draw_canvas_clips_at_the_edges() {
        let mut src_data = [0u8; 2 * 2 * 4];
        let mut dst_data = [0u8; 2 * 2 * 4];
        let mut src = canvas(&mut src_data, 2, 2);
        src.clear(Color::WHITE);
        let mut dst = canvas(&mut dst_data, 2, 2);
        dst.clear(Color::TRANSPARENT);

        // 左上角出界：只留右下那一个像素
        dst.draw_canvas(&src, -1, -1);
        assert_eq!(pixel(&dst, 0, 0)[3], 255);
        assert_eq!(pixel(&dst, 1, 1)[3], 0);
    }

    #[test]
    fn fresh_canvas_is_fully_damaged() {
        let mut data = [0u8; 4 * 4 * 4];
        let c = canvas(&mut data, 4, 4);
        assert_eq!(c.damage(), Rect::new(0, 0, 4, 4));
        assert!(!c.is_frame_started());
    }

    #[test]
    fn begin_frame_clears_and_add_damage_unions() {
        let mut data = [0u8; 10 * 10 * 4];
        let mut c = canvas(&mut data, 10, 10);
        c.begin_frame();
        assert!(c.damage().is_empty());

        c.add_damage(Rect::new(1, 2, 3, 4));
        c.add_damage(Rect::new(5, 6, 2, 2));
        assert_eq!(c.damage(), Rect::new(1, 2, 6, 6));
    }

    #[test]
    fn add_damage_clamps_to_the_canvas() {
        let mut data = [0u8; 4 * 4 * 4];
        let mut c = canvas(&mut data, 4, 4);
        c.begin_frame();
        c.add_damage(Rect::new(-2, -2, 4, 4));
        assert_eq!(c.damage(), Rect::new(0, 0, 2, 2));
    }
}
