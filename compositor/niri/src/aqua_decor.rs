//! Aqua 风格的窗口装饰（服务端标题栏 / SSD）。
//!
//! 标题栏由 niri 直接作为窗口 tile 的渲染元素画出来，于是它和窗口共享同一套叠放
//! 顺序、同一份 damage，不再有外挂 layer surface 的「框跟着窗口跑、框压在别的窗口上」
//! 的问题——所有 Wayland 客户端自动都有这套外观。
//!
//! 几何：每个 tile 的高度里预留 `BAR_HEIGHT`，客户端内容整体下移 40px，
//! 上面 40px 由这里画标题栏（见 `Tile::window_loc` / `Tile::request_tile_size`）。
//!
//! 圆角：`border.frag` 这个 shader 在 `border_width = 0` 时其实会**画满**整个圆角
//! 矩形（`border_width > 0` 才是从中间挖空做成描边），所以直接用
//! [`BorderRenderElement`] 当圆角实心矩形用：
//!   * 标题栏：`bar_w × 40`，左上/右上圆角 `CORNER_RADIUS`，下方两角直角；
//!   * 三颗灯：`DOT × DOT`，四角都是 `DOT / 2`，也就是正圆。
//! 元素常驻在 `Tile` 里、每帧 `update()` 改参数（ID 不变，damage 正确），渲染时
//! `clone().with_location()` 推出去。
//!
//! 没有 border shader 的渲染器自动退回 [`SolidColorBuffer`]（直角矩形）。
//!
//! 配色跟着外观走：外壳切换深浅色时会把结果写进 `~/.config/aqua-de/theme`，
//! 这里 500ms 内跟上（见 [`palette`]），真实窗口和外壳内置窗口不会一深一浅。
//!
//! 环境变量：`AQUA_DECOR=0` 关闭标题栏（默认开）；`AQUA_DECOR_THEME=dark|light`
//! 强制配色（默认读上面的文件）。

use niri_config::{Color, CornerRadius, GradientInterpolation};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::Color32F;
use smithay::backend::renderer::element::Kind;
use smithay::utils::{Logical, Point, Rectangle, Size, Transform};

use crate::render_helpers::border::BorderRenderElement;
use crate::render_helpers::renderer::NiriRenderer;
use crate::render_helpers::solid_color::SolidColorBuffer;
use crate::render_helpers::texture::{TextureBuffer, TextureRenderElement};

/// 标题栏高度（和 aqua-shell 的 `metrics::TITLEBAR_COMPACT` 保持一致）。
pub const BAR_HEIGHT: f64 = 40.0;

// CSD 的处理沿革（这段只留结论，代码见 [`reserve_for`]）：
//
// v330/v331 让 CSD 应用走 overlay——系统栏直接盖在客户端顶部。GTK4 / libadwaita、
// GPUI 的 headerbar 通常高于 40px，按钮、搜索框、标签被压住，用户看到的是
// 「标题栏遮住了应用」，回退。
// v332 改成"所有窗口都 reserve"，于是 CSD 应用变成两条标题栏。
// 现在按客户端协商到的 decoration 分叉：明确 ClientSide 的不叠系统栏（一条），
// 其余照旧 reserve（不遮挡）。

/// 标题栏上方两角的圆角半径。
///
/// 要和窗口内容自己的 `geometry-corner-radius`（config.kdl 里是 16）一致，
/// 否则标题栏和下面的内容在左右边缘会接不上、出现一个小台阶。
pub const CORNER_RADIUS: f32 = 16.0;
/// 红绿灯直径、间距、到左边缘的距离。
///
/// 和 `aqua-theme::metrics`（`TRAFFIC_DOT` / `TRAFFIC_GAP` / `TRAFFIC_LEFT`）是同一套数，
/// 外壳画的标题栏和这里画的那条必须分毫不差：以前合成器是 12/8/16，内置窗口是
/// 14/13/20，同一颗红绿灯在真实窗口和内置窗口里会横移 22px，点起来要重新瞄准。
/// `aqua-shell/tests/visual_consistency.rs` 盯着这三个数。
const DOT: f64 = 14.0;
const DOT_GAP: f64 = 13.0;
const DOT_LEFT: f64 = 20.0;

/// 一套标题栏配色，值都从 `aqua-theme` 的调色板来，并且已经压到底色上
/// （shader 画的是实心色块，不做 alpha 叠色）。
#[derive(Debug, Clone, Copy)]
struct Palette {
    bar: Color32F,
    bar_inactive: Color32F,
    hairline: Color32F,
    ink: Color32F,
    lights: [Color32F; 3],
    lights_inactive: [Color32F; 3],
}

fn light_palette() -> Palette {
    Palette {
        // Light.window_bg #FFFFFF：和外壳内置窗口的窗口底一致，接缝处看不出拼条。
        bar: Color32F::new(1.0, 1.0, 1.0, 1.0),
        // Light.window_bg_inactive #FAFAFA
        bar_inactive: Color32F::new(0.98039216, 0.98039216, 0.98039216, 1.0),
        // Light.separator（10% 黑）压在 #FFFFFF 上
        hairline: Color32F::new(0.9, 0.9, 0.9, 1.0),
        // Light.label（85% 黑）压在 #FFFFFF 上，和外壳标题的字色一致
        ink: Color32F::new(0.15, 0.15, 0.15, 1.0),
        lights: [
            Color32F::new(1.0, 0.23137255, 0.1882353, 1.0), // #FF3B30
            Color32F::new(1.0, 0.8, 0.0, 1.0),              // #FFCC00
            Color32F::new(0.15686275, 0.8039216, 0.25490198, 1.0), // #28CD41
        ],
        // Light.traffic_inactive #D8D8D8
        lights_inactive: [Color32F::new(0.84705883, 0.84705883, 0.84705883, 1.0); 3],
    }
}

fn dark_palette() -> Palette {
    Palette {
        // Dark.window_bg #1E1E1E
        bar: Color32F::new(0.11764706, 0.11764706, 0.11764706, 1.0),
        // Dark.window_bg_inactive #1A1A1A
        bar_inactive: Color32F::new(0.101960786, 0.101960786, 0.101960786, 1.0),
        // Dark.separator（12% 白）压在 #1E1E1E 上
        hairline: Color32F::new(0.22352941, 0.22352941, 0.22352941, 1.0),
        // Dark.label（85% 白）压在 #1E1E1E 上
        ink: Color32F::new(0.86764705, 0.86764705, 0.86764705, 1.0),
        lights: [
            Color32F::new(1.0, 0.27058825, 0.22745098, 1.0), // #FF453A
            Color32F::new(1.0, 0.8392157, 0.039215688, 1.0), // #FFD60A
            Color32F::new(0.19607843, 0.84313726, 0.29411766, 1.0), // #32D74B
        ],
        // Dark.traffic_inactive #4A4A4A
        lights_inactive: [Color32F::new(0.2901961, 0.2901961, 0.2901961, 1.0); 3],
    }
}

/// 外壳把当前外观写在 `~/.config/aqua-de/theme`（`theme_apply.rs`：
/// `dark=0|1`、`accent=r,g,b`）。合成器不链接外壳，只能读这份文件。
fn theme_file() -> Option<std::path::PathBuf> {
    if let Some(dir) = std::env::var_os("AQUA_DE_CONFIG") {
        return Some(std::path::PathBuf::from(dir).join("theme"));
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".config"))
        })?;
    Some(base.join("aqua-de").join("theme"))
}

fn read_dark() -> Option<bool> {
    let text = std::fs::read_to_string(theme_file()?).ok()?;
    for line in text.lines() {
        if let Some(value) = line.trim().strip_prefix("dark=") {
            return Some(matches!(
                value.trim(),
                "1" | "true" | "yes" | "dark"
            ));
        }
    }
    None
}

/// 当前是深色还是浅色。
///
/// `update()` 每帧每扇窗都要问一次，这里按 500ms 节流：一次 stat + 一次读文本，
/// 打完字切外观的延迟最多半秒，平时是纯内存读。`AQUA_DECOR_THEME=dark|light`
/// 可以绕过文件强制一把（真机上排查配色用）。
fn dark() -> bool {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    static CHECKED_MS: AtomicU64 = AtomicU64::new(0);
    static DARK: AtomicBool = AtomicBool::new(false);

    if let Some(forced) = std::env::var_os("AQUA_DECOR_THEME") {
        return forced == "dark";
    }

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0);
    let last = CHECKED_MS.load(Ordering::Relaxed);
    if now.saturating_sub(last) < 500 {
        return DARK.load(Ordering::Relaxed);
    }
    CHECKED_MS.store(now, Ordering::Relaxed);

    // 读不到就按浅色：文件是外壳第一次应用外观时写的，没写之前按浅色最安全。
    let dark = read_dark().unwrap_or(false);
    DARK.store(dark, Ordering::Relaxed);
    dark
}

fn palette() -> Palette {
    if dark() {
        dark_palette()
    } else {
        light_palette()
    }
}

// ---- 窗口标题 ----
//
// 底色、分隔线、红绿灯都是纯几何（border shader 就够），但窗口标题是**文字**：
// niri 里没有文字层，这里用 pangocairo 把整行标题光栅化成一张小图，再当纹理交给
// GL 画上去（和热键浮层 `ui/hotkey_overlay.rs` 同一套做法）。
//
// 纹理按 (文字, 可用宽度, scale, 焦点) 缓存：标题没变时每帧只是把同一块纹理
// 克隆出来画一遍——纹理 ID 稳定，damage tracker 认得出「这块没变」，不会让
// 标题栏每帧都算脏；标题变了才重新光栅化并换一块纹理。

/// 标题字号（logical px）。macOS 标题栏是 13pt。
const TITLE_SIZE: f64 = 13.0;
/// 标题左右各留的空位：左边红绿灯占到 88（20 + 14×3 + 13×2），右边留一样多，
/// 标题才是真的居中。
const TITLE_MARGIN: f64 = 88.0;
/// 失焦时标题压到 45%。
const TITLE_INK_INACTIVE_ALPHA: f64 = 0.45;

/// 缓存键：标题文字、可用宽度（物理像素）、缩放、是否聚焦、墨色。
#[derive(Debug, PartialEq, Eq)]
struct TitleKey {
    text: String,
    max_px: i32,
    scale_bits: u64,
    active: bool,
    ink: [u8; 3],
}

/// 一份光栅化结果。
struct TitleRaster {
    data: Vec<u8>,
    width: i32,
    height: i32,
}

/// 每扇窗一份的标题缓存。
///
/// 只缓存**光栅结果**，纹理每帧现建：niri 的 `TtyRenderer` 每帧换渲染上下文，
/// 跨帧留着的 `TextureBuffer` 到下一帧就不是这个 frame 的了（`draw` 里
/// `context_id` 对不上会静默跳过），所以纹理不能跨帧复用。一行 30×17 的
/// 小图每帧重传一次，代价可以忽略；真正贵的是 pango 排版，那个仍然缓存。
struct TitleCache {
    key: Option<TitleKey>,
    raster: Option<TitleRaster>,
}

impl std::fmt::Debug for TitleCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TitleCache")
            .field("key", &self.key)
            .field("cached", &self.raster.is_some())
            .finish()
    }
}

pub fn enabled() -> bool {
    match std::env::var_os("AQUA_DECOR") {
        Some(v) => v != "0",
        None => true,
    }
}

/// 客户端明确自绘标题栏（xdg-decoration / KDE decoration 协商成 CSD）时，
/// 还要不要再叠一条系统标题栏。
///
/// 默认不叠：GTK4 / libadwaita、Firefox、Electron、GPUI 这些客户端自己就画一条
/// 47~56px 的栏，再压一条 40px 的系统栏就是标准的「CSD 双标题栏」——两条栏的
/// 高度、底色、按钮位置都不一样，是这个项目最好认的一处视觉不一致。撤掉系统栏后
/// 窗口只剩客户端自己那条，和 macOS 上这些应用的形态一致。
///
/// 只有**明确协商成 ClientSide** 的客户端才会走到这里（没声明 decoration 的窗口
/// `has_csd()` 是 false，仍然拿系统栏），所以不会出现「什么都不画」的裸窗口。
///
/// `AQUA_CSD_BAR=1` 回到旧行为（系统栏 + 客户端栏并存），给真机上遇到
/// 「声明 CSD 却没画栏」的怪客户端兜底。
pub fn csd_bar() -> bool {
    match std::env::var_os("AQUA_CSD_BAR") {
        Some(v) => v != "0",
        None => false,
    }
}

/// 这扇窗要不要在 tile 顶部预留系统标题栏。
pub fn reserve_for(has_csd: bool) -> bool {
    enabled() && (!has_csd || csd_bar())
}

/// 第 `index` 颗灯在标题栏里的圆心（相对标题栏左上角）。
pub fn light_center(index: usize) -> (f64, f64) {
    (
        DOT_LEFT + DOT / 2. + index as f64 * (DOT + DOT_GAP),
        BAR_HEIGHT / 2.,
    )
}

/// 第 `index` 颗灯在标题栏里的左上角（相对标题栏左上角）。
pub fn light_location(index: usize) -> (f64, f64) {
    let (cx, cy) = light_center(index);
    (cx - DOT / 2., cy - DOT / 2.)
}

/// 命中哪一颗红绿灯（坐标相对 tile 左上角）。不在灯上返回 `None`。
pub fn light_at(x: f64, y: f64) -> Option<usize> {
    if (y - BAR_HEIGHT / 2.).abs() > DOT / 2. + 4. {
        return None;
    }
    for i in 0..3 {
        let (cx, _) = light_center(i);
        if (x - cx).abs() <= DOT / 2. + 4. {
            return Some(i);
        }
    }
    None
}

/// 一扇窗口的标题栏元素组（底色 / 下沿分隔线 / 三颗灯）。
///
/// 纯色 buffer 用于兜底（无 border shader 时）以及分隔线；圆角底色和三颗圆灯是
/// 常驻的 [`BorderRenderElement`]，每帧只更新参数，ID 稳定。
#[derive(Debug)]
pub struct AquaDecor {
    pub bg: SolidColorBuffer,
    pub hairline: SolidColorBuffer,
    pub lights: [SolidColorBuffer; 3],
    bg_rrect: BorderRenderElement,
    light_dots: [BorderRenderElement; 3],
    /// 标题纹理缓存（见 [`TitleCache`]）。
    title: std::cell::RefCell<TitleCache>,
    /// 上一次 `update` 记下的状态：标题的光栅化要跟着这几样走。
    active: bool,
    scale: f64,
    width: f64,
    /// 当前这套外观的配色（深浅色切换时跟着换）。
    palette: Palette,
}

impl AquaDecor {
    pub fn new() -> Self {
        Self {
            bg: SolidColorBuffer::new((1., 1.), [0., 0., 0., 0.]),
            hairline: SolidColorBuffer::new((1., 1.), [0., 0., 0., 0.]),
            lights: [
                SolidColorBuffer::new((DOT, DOT), [0., 0., 0., 0.]),
                SolidColorBuffer::new((DOT, DOT), [0., 0., 0., 0.]),
                SolidColorBuffer::new((DOT, DOT), [0., 0., 0., 0.]),
            ],
            bg_rrect: BorderRenderElement::empty(),
            light_dots: [
                BorderRenderElement::empty(),
                BorderRenderElement::empty(),
                BorderRenderElement::empty(),
            ],
            title: std::cell::RefCell::new(TitleCache {
                key: None,
                raster: None,
            }),
            active: true,
            scale: 1.,
            width: 0.,
            palette: light_palette(),
        }
    }

    /// 圆角标题栏底色（左上/右上圆角，下方直角）。
    pub fn bg_rrect(&self) -> &BorderRenderElement {
        &self.bg_rrect
    }

    /// 第 `index` 颗灯的圆形元素。
    pub fn light_dot(&self, index: usize) -> &BorderRenderElement {
        &self.light_dots[index]
    }

    pub fn update(&mut self, tile_size: Size<f64, Logical>, active: bool, scale: f64) {
        let palette = palette();
        self.palette = palette;

        let bg_color = if active { palette.bar } else { palette.bar_inactive };
        let colors = if active { palette.lights } else { palette.lights_inactive };

        self.bg.update((tile_size.w, BAR_HEIGHT), bg_color);
        self.hairline.update((tile_size.w, 1.), palette.hairline);
        for (buffer, color) in self.lights.iter_mut().zip(colors) {
            buffer.update((DOT, DOT), color);
        }

        let bar_width = tile_size.w.max(CORNER_RADIUS as f64 * 2.);
        let bar_size = Size::from((bar_width, BAR_HEIGHT));
        let bar_radius = CornerRadius {
            top_left: CORNER_RADIUS,
            top_right: CORNER_RADIUS,
            bottom_right: 0.,
            bottom_left: 0.,
        };
        update_rrect(
            &mut self.bg_rrect,
            bar_size,
            bg_color,
            bar_radius,
            scale,
        );

        let dot_size = Size::from((DOT, DOT));
        let dot_radius = CornerRadius {
            top_left: (DOT / 2.) as f32,
            top_right: (DOT / 2.) as f32,
            bottom_right: (DOT / 2.) as f32,
            bottom_left: (DOT / 2.) as f32,
        };
        for (elem, color) in self.light_dots.iter_mut().zip(colors) {
            update_rrect(elem, dot_size, color, dot_radius, scale);
        }

        // 标题纹理跟着这三样走，记下来给 `title_element` 用。
        self.active = active;
        self.scale = scale;
        self.width = tile_size.w;
    }

    /// 标题栏里的窗口标题。
    ///
    /// 传进来的 `title` 为空（窗口还没报标题）就不画。调用方负责按 z 序 push：
    /// 这个元素要压在底色之上、红绿灯之下。
    pub fn title_element<R: NiriRenderer>(
        &self,
        renderer: &mut R,
        title: &str,
        location: Point<f64, Logical>,
        alpha: f32,
    ) -> Option<TextureRenderElement<R::NiriTextureId>> {
        let max_px = ((self.width - TITLE_MARGIN * 2.) * self.scale).floor() as i32;
        let key = TitleKey {
            text: title.to_owned(),
            max_px,
            scale_bits: self.scale.to_bits(),
            active: self.active,
            ink: [
                (self.palette.ink.r() * 255.0).round() as u8,
                (self.palette.ink.g() * 255.0).round() as u8,
                (self.palette.ink.b() * 255.0).round() as u8,
            ],
        };

        let mut cache = self.title.borrow_mut();
        if cache.key.as_ref() != Some(&key) {
            // 先记 key 再光栅化：pango 排版失败也不要在下一帧重来一遍。
            cache.raster = if title.is_empty() || max_px <= 8 || self.scale <= 0. {
                None
            } else {
                raster_title(&key)
            };
            log::debug!(
                "aqua-title {:?} width={} max_px={} scale={} raster={:?}",
                key.text,
                self.width,
                max_px,
                self.scale,
                cache.raster.as_ref().map(|r| (r.width, r.height))
            );
            cache.key = Some(key);
        }

        let raster = cache.raster.as_ref()?;
        let buffer = TextureBuffer::from_memory(
            renderer,
            &raster.data,
            Fourcc::Argb8888,
            (raster.width, raster.height),
            false,
            self.scale,
            Transform::Normal,
            Vec::new(),
        )
        .ok()?;
        let size = buffer.logical_size();
        let text_loc = Point::from((
            location.x + ((self.width - size.w) / 2.).max(TITLE_MARGIN),
            location.y + (BAR_HEIGHT - size.h) / 2.,
        ));
        Some(TextureRenderElement::from_texture_buffer(
            buffer,
            text_loc,
            alpha,
            None,
            None,
            Kind::Unspecified,
        ))
    }
}

/// 把一行标题光栅化成 ARGB 像素。
///
/// 字号按 `scale` 放大成物理像素再画（`TextureBuffer` 那边同样带 `scale`），
/// 所以 HiDPI 下是清晰的矢量字形，不是放大位图。超宽时用 pango 的省略号截断。
fn raster_title(key: &TitleKey) -> Option<TitleRaster> {
    use pangocairo::cairo::{Antialias, Context, FontOptions, Format, ImageSurface};
    use pangocairo::pango::{self, EllipsizeMode, FontDescription, Weight};

    let scale = f64::from_bits(key.scale_bits);
    if key.max_px <= 8 || scale <= 0. {
        return None;
    }

    let mut font = FontDescription::from_string("sans");
    font.set_absolute_size(TITLE_SIZE * scale * f64::from(pango::SCALE));
    font.set_weight(Weight::Semibold);

    // 先量一遍：标题短的时候画布就按文字宽度开，元素位置才好算居中。
    let probe = ImageSurface::create(Format::ARgb32, 1, 1).ok()?;
    let probe_cr = Context::new(&probe).ok()?;
    let layout = pangocairo::functions::create_layout(&probe_cr);
    layout.context().set_round_glyph_positions(false);
    layout.set_font_description(Some(&font));
    layout.set_text(&key.text);
    let (text_w, text_h) = layout.pixel_size();

    let width = text_w.clamp(1, key.max_px);
    let height = text_h.max(1);
    let surface = ImageSurface::create(Format::ARgb32, width, height).ok()?;
    let cr = Context::new(&surface).ok()?;
    // 灰阶抗锯齿：子像素抗锯齿会在字形边缘留下彩色描边，浅灰底上很明显。
    if let Ok(mut options) = FontOptions::new() {
        options.set_antialias(Antialias::Gray);
        cr.set_font_options(&options);
    }

    let layout = pangocairo::functions::create_layout(&cr);
    layout.context().set_round_glyph_positions(false);
    layout.set_font_description(Some(&font));
    layout.set_ellipsize(EllipsizeMode::End);
    layout.set_width(key.max_px * pango::SCALE);
    layout.set_text(&key.text);

    let alpha = if key.active {
        1.0
    } else {
        TITLE_INK_INACTIVE_ALPHA
    };
    let [ink_r, ink_g, ink_b] = key.ink;
    cr.set_source_rgba(
        f64::from(ink_r) / 255.0,
        f64::from(ink_g) / 255.0,
        f64::from(ink_b) / 255.0,
        alpha,
    );
    cr.move_to(0., 0.);
    pangocairo::functions::show_layout(&cr, &layout);
    cr.status().ok()?;
    drop(cr);

    let data = surface.take_data().ok()?;
    let data = data.to_vec();
    // 空图（字体缺字、全裁掉）当没有：省得每帧传一张透明纹理。
    let ink = data.iter().filter(|b| **b != 0).count();
    log::debug!("aqua-title raster {}x{} text={:?}x{:?} ink={}", width, height, text_w, text_h, ink);
    if ink == 0 {
        return None;
    }
    Some(TitleRaster {
        data,
        width,
        height,
    })
}

/// 把 `elem` 更新成一块实心圆角矩形。
///
/// `border_width = 0` → shader 不做「挖空」，整块填满；圆角由 `corner_radius` 决定，
/// 四角都等于半边长时就是正圆。
fn update_rrect(
    elem: &mut BorderRenderElement,
    size: Size<f64, Logical>,
    color: Color32F,
    corner_radius: CornerRadius,
    scale: f64,
) {
    let rect = Rectangle::from_size(size);
    let color = Color::from_color32f(color);
    elem.update(
        size,
        rect, // gradient_area
        GradientInterpolation::default(),
        color, // color_from
        color, // color_to（同一个颜色 = 纯色填充）
        0.,    // angle
        rect,  // geometry
        0.,    // border_width = 0 → 实心，不是描边
        corner_radius,
        scale as f32,
        1., // alpha，真正渲染时再 with_alpha
    );
}
