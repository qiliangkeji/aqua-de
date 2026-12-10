//! 内嵌资源：壁纸与 Dock 图标，全部来自 Pixso 设计稿导出，
//! 保证与设计稿同一套素材（不是重新绘制的近似图）。

/// 桌面壁纸（Pixso `Desktop Wallpaper / Color Mode=Light`，1512×982）
pub const WALLPAPER: &[u8] = include_bytes!("../../../assets/wallpaper.png");

/// 深色壁纸（Pixso `Desktop Wallpaper / Color Mode=Dark` 4349:11784，1512×982）
pub const WALLPAPER_DARK: &[u8] = include_bytes!("../../../assets/wallpaper-dark.png");

/// Dock 图标顺序与设计稿 `Menu Bar and Dock / Dock / Mode=Light` 完全一致
pub const DOCK_ICONS: &[(&str, &[u8])] = &[
    ("finder", include_bytes!("../../../assets/icons/finder.png")),
    (
        "launchpad",
        include_bytes!("../../../assets/icons/launchpad.png"),
    ),
    ("safari", include_bytes!("../../../assets/icons/safari.png")),
    (
        "messages",
        include_bytes!("../../../assets/icons/messages.png"),
    ),
    ("mail", include_bytes!("../../../assets/icons/mail.png")),
    ("maps", include_bytes!("../../../assets/icons/maps.png")),
    ("photos", include_bytes!("../../../assets/icons/photos.png")),
    (
        "facetime",
        include_bytes!("../../../assets/icons/facetime.png"),
    ),
    ("phone", include_bytes!("../../../assets/icons/phone.png")),
    (
        "calendar",
        include_bytes!("../../../assets/icons/calendar.png"),
    ),
    (
        "contacts",
        include_bytes!("../../../assets/icons/contacts.png"),
    ),
    ("notes", include_bytes!("../../../assets/icons/notes.png")),
    (
        "appletv",
        include_bytes!("../../../assets/icons/appletv.png"),
    ),
    ("music", include_bytes!("../../../assets/icons/music.png")),
    (
        "keynote",
        include_bytes!("../../../assets/icons/keynote.png"),
    ),
    ("pages", include_bytes!("../../../assets/icons/pages.png")),
    (
        "numbers",
        include_bytes!("../../../assets/icons/numbers.png"),
    ),
    (
        "appstore",
        include_bytes!("../../../assets/icons/appstore.png"),
    ),
    ("games", include_bytes!("../../../assets/icons/games.png")),
    (
        "iphonemirroring",
        include_bytes!("../../../assets/icons/iphonemirroring.png"),
    ),
    ("siri", include_bytes!("../../../assets/icons/siri.png")),
    (
        "settings",
        include_bytes!("../../../assets/icons/settings.png"),
    ),
    ("custom", include_bytes!("../../../assets/icons/custom.png")),
    ("folder", include_bytes!("../../../assets/icons/folder.png")),
    ("trash", include_bytes!("../../../assets/icons/trash.png")),
    (
        "calculator",
        include_bytes!("../../../assets/icons/calculator.png"),
    ),
    ("editor", include_bytes!("../../../assets/icons/editor.png")),
    (
        "terminal",
        include_bytes!("../../../assets/icons/terminal.png"),
    ),
    (
        "preview",
        include_bytes!("../../../assets/icons/preview.png"),
    ),
    (
        "elyoffice",
        include_bytes!("../../../assets/icons/elyoffice.png"),
    ),
    ("shelf", include_bytes!("../../../assets/icons/shelf.png")),
];

/// 按名字取图标字节
pub fn dock_icon(name: &str) -> &'static [u8] {
    DOCK_ICONS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, b)| *b)
        .unwrap_or(DOCK_ICONS[0].1)
}

// ── 图像句柄缓存 ──────────────────────────────────────────────────────────────

use std::sync::OnceLock;

use iced::widget::image;

static WALLPAPER_HANDLE: OnceLock<image::Handle> = OnceLock::new();
static WALLPAPER_DARK_HANDLE: OnceLock<image::Handle> = OnceLock::new();
static ICON_HANDLES: OnceLock<Vec<(&'static str, image::Handle)>> = OnceLock::new();

/// 壁纸句柄（全局唯一）
pub fn wallpaper_handle() -> image::Handle {
    WALLPAPER_HANDLE
        .get_or_init(|| image::Handle::from_bytes(WALLPAPER))
        .clone()
}

/// 深色壁纸句柄；`dark` 由 `Aqua::is_dark()` 决定
pub fn wallpaper_handle_for(dark: bool) -> image::Handle {
    if dark {
        WALLPAPER_DARK_HANDLE
            .get_or_init(|| image::Handle::from_bytes(WALLPAPER_DARK))
            .clone()
    } else {
        wallpaper_handle()
    }
}

/// 用户自定义壁纸；文件读不到时退回内置浅/深色，不让桌面变黑。
pub fn wallpaper_handle_custom(path: Option<&std::path::Path>, dark: bool) -> image::Handle {
    let Some(path) = path else {
        return wallpaper_handle_for(dark);
    };
    if !path.is_file() {
        return wallpaper_handle_for(dark);
    }
    path.to_str()
        .map(path_handle)
        .unwrap_or_else(|| wallpaper_handle_for(dark))
}

// ── 壁纸亮度 ──────────────────────────────────────────────────────────────────
//
// 菜单栏、Dock 这类「贴在壁纸上」的界面，字的黑白不能写死：同一套浅色界面
// 铺在米白壁纸上要黑字，铺在深色壁纸上要白字。合成器那边（`aqua_decor`）只
// 需要知道深/浅；外壳这里要更细一档，所以直接从壁纸像素算。

/// 菜单栏取样的条带高度：壁纸顶部 12%。
///
/// 菜单栏只压在最上面 34px，取整图平均会把「亮壁纸的暗角 / 暗壁纸的亮天」
/// 混进来，算出来的亮度和栏底实际颜色对不上。
const LUMA_BAND: f32 = 0.12;

pub const BUILTIN_LIGHT_LUMINANCE: f32 = 0.46;
pub const BUILTIN_DARK_LUMINANCE: f32 = 0.12;

/// 壁纸顶部条带的平均亮度（0..1，sRGB 三通道按 Rec.709 加权）。
///
/// 结果按 `(路径, 修改时间)` 缓存：菜单栏每帧都会问一次，真正解码只在换壁纸
/// 之后发生一次。读不到文件时退回内置壁纸的实测值，界面不会因为一张坏图变灰。
///
/// **先比 key，再决定要不要读字节**：以前内置壁纸也走 `to_vec()`（浅色
/// 2.1MB），菜单栏每次构建都拷一遍——时钟每秒 Tick 时就是 2.1MB/s 的纯浪费。
/// 现在内置壁纸直接返回实测常量，自定义壁纸也先 `metadata` 比 mtime，
/// 命中缓存时一个字节都不读。
pub fn wallpaper_luminance(path: Option<&std::path::Path>, dark: bool) -> f32 {
    use std::sync::Mutex;

    let fallback = if dark {
        BUILTIN_DARK_LUMINANCE
    } else {
        BUILTIN_LIGHT_LUMINANCE
    };

    // 没有自定义壁纸（或文件已经不在了）：常量，连解码器都不进。
    let Some(path) = path.filter(|path| path.is_file()) else {
        return fallback;
    };

    // 修改时间进 key：用户换了同名的壁纸文件，缓存要跟着失效。
    let stamp = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|time| time.as_secs())
        .unwrap_or(0);
    let key = format!("{}#{stamp}", path.display());

    static CACHE: OnceLock<Mutex<Option<(String, f32)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    let mut cache = match cache.lock() {
        Ok(cache) => cache,
        Err(poisoned) => poisoned.into_inner(),
    };
    if let Some((cached_key, value)) = cache.as_ref() {
        if *cached_key == key {
            return *value;
        }
    }

    // 只有 key 变了才读文件（拿锁期间只做一次 read，不重复解码同一张图）。
    let Ok(bytes) = std::fs::read(path) else {
        return fallback;
    };

    // `image` 在这里已经被 `iced::widget::image` 占名，真正的解码库要写全路径。
    let value = ::image::load_from_memory(&bytes)
        .ok()
        .map(|image| band_luminance(&image))
        .unwrap_or(fallback);
    *cache = Some((key, value));
    value
}

/// 一张壁纸顶部 `LUMA_BAND` 条带的平均亮度。
///
/// 先缩到 64×64 再平均：菜单栏只需要「这块大概多亮」，逐像素扫 4K 图是浪费；
/// 缩略后每行代表原图约 1/64，取前 4 行正好是顶部 6%，和 34px/982px 的
/// 真实比例同一量级。返回 gamma 编码后的亮度（不是线性光），因为要回答的是
/// 「看上去亮不亮」，不是「物理上多少尼特」。
fn band_luminance(image: &::image::DynamicImage) -> f32 {
    let small = image.resize_exact(64, 64, ::image::imageops::FilterType::Triangle);
    let rgba = small.to_rgba8();
    let rows = ((64.0 * LUMA_BAND).round() as u32).clamp(1, 64);

    let mut sum = 0.0;
    let mut count = 0.0;
    for y in 0..rows {
        for x in 0..64 {
            let pixel = rgba.get_pixel(x, y);
            sum += 0.2126 * f32::from(pixel[0])
                + 0.7152 * f32::from(pixel[1])
                + 0.0722 * f32::from(pixel[2]);
            count += 1.0;
        }
    }
    (sum / count / 255.0).clamp(0.0, 1.0)
}

fn icon_handles() -> &'static Vec<(&'static str, image::Handle)> {
    ICON_HANDLES.get_or_init(|| {
        DOCK_ICONS
            .iter()
            .map(|(name, bytes)| (*name, image::Handle::from_bytes(*bytes)))
            .collect()
    })
}

/// Dock 图标句柄（按名字命中缓存）
pub fn dock_handle(name: &str) -> image::Handle {
    let handles = icon_handles();

    handles
        .iter()
        .find(|(key, _)| *key == name)
        .map(|(_, handle)| handle.clone())
        .unwrap_or_else(|| handles[0].1.clone())
}

/// 磁盘图片的句柄（托盘图标 / 真应用的 `.desktop` 图标）。
///
/// 必须缓存：iced 的图片图集按「句柄 id」分配槽位，每次都 `from_path`
/// 会得到新 id，图集很快被占满——也就是「只有前几张图能显示」。
/// 同一个路径第二次来必须拿到同一个句柄。
///
/// **读成字节，不交给渲染器按路径加载**：`Handle::Path` 的解码在
/// `iced_graphics::image` 里，vello-cpu 出图与 layer 表面走的不是同一条
/// 图片加载路径，实测托盘图标会静默退回占位方框。托盘图标只有几 KB，
/// 首次读一次、之后全命中缓存，开销可以忽略。
pub fn path_handle(path: &str) -> image::Handle {
    use std::collections::{HashMap, VecDeque};
    use std::sync::Mutex;

    /// 文件句柄缓存上限。托盘/Spotlight 会碰到成百上千个不同图标；没有上限时
    /// 每翻一次目录就多留几 MB，长时间不重启内存只涨不落。
    const LIMIT: usize = 256;

    /// 缓存里**原始字节**的总预算。
    ///
    /// 只按条数封顶不够：一张 1024×1024 的 4K 壁纸缩略 / 一张 24MP JPEG
    /// 就是几十 MB，256 条能吃掉几个 GB。按字节封顶后，条目数只是第二道闸。
    const BYTE_BUDGET: usize = 48 * 1024 * 1024;

    struct Cache {
        map: HashMap<String, (image::Handle, usize)>,
        order: VecDeque<String>,
        /// 当前缓存里所有句柄的字节总和（RGBA 句柄按 `w * h * 4` 算）
        bytes: usize,
    }

    static PATH_HANDLES: OnceLock<Mutex<Cache>> = OnceLock::new();

    let cache = PATH_HANDLES.get_or_init(|| {
        Mutex::new(Cache {
            map: HashMap::new(),
            order: VecDeque::new(),
            bytes: 0,
        })
    });
    let mut cache = match cache.lock() {
        Ok(cache) => cache,
        // 锁中毒（别的线程在这里 panic 过）：退回「不缓存」，至少画得出来
        Err(poisoned) => poisoned.into_inner(),
    };

    if let Some((handle, _)) = cache.map.get(path) {
        return handle.clone();
    }

    let is_svg = path.to_lowercase().ends_with(".svg");
    let (handle, weight) = match std::fs::read(path) {
        // `.svg` 图标不能直接当字节喂给渲染器：iced 的图片解码只认位图，
        // SVG 会返回 "image format could not be determined"，然后被跳过——
        // 表现就是 Fcitx5 / xterm 这类只装 SVG 图标的应用在 Dock、
        // 启动台、Spotlight 里全是空方块。这里先用 resvg 光栅化成位图。
        Ok(bytes) if is_svg => match rasterize_svg(&bytes, SVG_ICON_SIDE) {
            Some((width, height, rgba)) => {
                let weight = rgba.len();
                (image::Handle::from_rgba(width, height, rgba), weight)
            }
            None => {
                eprintln!("[icon] SVG 解析失败，先用占位图标顶上：{path}");
                (dock_handle("custom"), 0)
            }
        },
        Ok(bytes) => {
            let weight = bytes.len();
            (image::Handle::from_bytes(bytes), weight)
        }
        // 读不到（权限/路径暂时不可达）时退回路径句柄，让渲染器再试一次。
        // 这种句柄不占我们的字节预算（解码不在我们这边）。
        Err(_) => (image::Handle::from_path(path), 0),
    };

    // 先按条数、再按字节数淘汰：都从最旧的开始。
    while cache.map.len() >= LIMIT || (!cache.order.is_empty() && cache.bytes + weight > BYTE_BUDGET)
    {
        let Some(oldest) = cache.order.pop_front() else {
            break;
        };
        if let Some((_, freed)) = cache.map.remove(&oldest) {
            cache.bytes = cache.bytes.saturating_sub(freed);
        }
    }
    cache.bytes = cache.bytes.saturating_add(weight);
    cache
        .map
        .insert(path.to_string(), (handle.clone(), weight));
    cache.order.push_back(path.to_string());
    handle
}

// ─────────────────────────────────────────────────────────────────────────────
// 缩略图：内存缓存 + 磁盘缓存 + 后台预取（P0-3）
// ─────────────────────────────────────────────────────────────────────────────
//
// Finder 的图片条、桌面预览、照片网格都会对一整列照片取图。`path_handle`
// 为了修「图集槽位耗尽」会把**原始文件字节**缓存下来；一张 24MP JPEG 就是
// 8–15MB，256 个路径能吃掉好几 GB。缩略图按目标尺寸（列表 152×116、大预览
// 800×600、网格 336×192）解码一次，缓存总量按 32MB 字节预算回收。
//
// 为什么还要磁盘（P0-3）：解一张 24MP JPEG 要几十毫秒，一千张的图库每次
// 启动都把首屏那十几张重解一遍，卡的就是这 300–600ms。解好的 RGBA 按
// 「路径 + mtime + 尺寸」落盘，下次只读一张几十 KB 的小文件（1–2ms）；
// mtime 变了文件名就变了，原图改过不会读到旧缩略图。

struct ThumbCache {
    map: std::collections::HashMap<String, (image::Handle, usize)>,
    order: std::collections::VecDeque<String>,
    bytes: usize,
}

/// 张数上限只是防「小缩略图」无限多；真正兜内存的是字节上限。
const THUMB_LIMIT: usize = 512;
const THUMB_BYTES: usize = 32 * 1024 * 1024;

static THUMB_CACHE: OnceLock<std::sync::Mutex<ThumbCache>> = OnceLock::new();

fn thumb_lock() -> std::sync::MutexGuard<'static, ThumbCache> {
    let cache = THUMB_CACHE.get_or_init(|| {
        std::sync::Mutex::new(ThumbCache {
            map: std::collections::HashMap::new(),
            order: std::collections::VecDeque::new(),
            bytes: 0,
        })
    });
    match cache.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn thumb_key(path: &str, max_w: u32, max_h: u32) -> String {
    format!("{path}#{max_w}x{max_h}")
}

/// 内存命中就直接给：不碰磁盘、不解码、不投后台。
fn thumb_lookup(path: &str, max_w: u32, max_h: u32) -> Option<image::Handle> {
    let cache = thumb_lock();
    cache
        .map
        .get(&thumb_key(path, max_w, max_h))
        .map(|(handle, _)| handle.clone())
}

/// 塞进内存缓存并按字节预算淘汰最旧的。
fn thumb_store(path: &str, max_w: u32, max_h: u32, handle: image::Handle, size: usize) {
    let key = thumb_key(path, max_w, max_h);
    let mut cache = thumb_lock();
    if cache.map.contains_key(&key) {
        return;
    }
    cache.bytes = cache.bytes.saturating_add(size);
    cache.map.insert(key.clone(), (handle, size));
    cache.order.push_back(key);
    while (cache.bytes > THUMB_BYTES || cache.map.len() > THUMB_LIMIT) && cache.order.len() > 1 {
        let Some(oldest) = cache.order.pop_front() else {
            break;
        };
        if let Some((_, freed)) = cache.map.remove(&oldest) {
            cache.bytes = cache.bytes.saturating_sub(freed);
        }
    }
}

/// 磁盘条目名：`路径 + mtime + 尺寸` 的哈希。
///
/// 不看文件内容（那要整份读一遍，白解压），只看 mtime：编辑器改图一定会
/// 更新 mtime，缩略图就自然失效了。
fn thumb_disk_name(path: &str, max_w: u32, max_h: u32) -> Option<String> {
    use std::hash::{Hash, Hasher};

    let stamp = std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    stamp.hash(&mut hasher);
    max_w.hash(&mut hasher);
    max_h.hash(&mut hasher);
    Some(format!("{:016x}.rgba", hasher.finish()))
}

fn thumb_dir() -> std::path::PathBuf {
    crate::config::cache_dir().join("thumbs")
}

/// 磁盘文件：`AQTH` + 宽 + 高 + 非预乘 RGBA。
///
/// 存原始像素而不是 PNG：写盘 0.2ms、读回 1ms（336×192 约 258KB），
/// 省掉一次 PNG 编解码；缓存目录按 [`THUMB_DISK_BYTES`] 封顶，不怕涨。
fn thumb_disk_read_in(
    dir: &std::path::Path,
    path: &str,
    max_w: u32,
    max_h: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    let name = thumb_disk_name(path, max_w, max_h)?;
    let bytes = std::fs::read(dir.join(name)).ok()?;
    if bytes.len() < 12 || &bytes[..4] != b"AQTH" {
        return None;
    }
    let width = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    let height = u32::from_le_bytes(bytes[8..12].try_into().ok()?);
    let raw = bytes[12..].to_vec();
    // 半截文件（写到一半被杀）会在这里被丢掉，重新解一次就好。
    if raw.len() != width as usize * height as usize * 4 {
        return None;
    }
    Some((width, height, raw))
}

/// 太大的缩略图不值得落盘：800×600 的大预览一张 1.9MB，读回来还不如重解。
/// 上限放在 1200×360（便签配图，432k）之上、大预览之下。
const THUMB_DISK_MAX_PIXELS: u32 = 512_000;
/// 磁盘缓存上限；超了按最旧的删到一半。
const THUMB_DISK_BYTES: u64 = 256 * 1024 * 1024;
/// 每写这么多次扫一遍目录，别每次都 `read_dir`。
const THUMB_SWEEP_EVERY: u64 = 64;

static THUMB_WRITES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn thumb_disk_write_in(
    dir: &std::path::Path,
    path: &str,
    max_w: u32,
    max_h: u32,
    width: u32,
    height: u32,
    raw: &[u8],
) {
    use std::sync::atomic::Ordering;

    if max_w.saturating_mul(max_h) > THUMB_DISK_MAX_PIXELS {
        return;
    }
    let Some(name) = thumb_disk_name(path, max_w, max_h) else {
        return;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }

    let mut out = Vec::with_capacity(12 + raw.len());
    out.extend_from_slice(b"AQTH");
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(raw);

    // 先写临时文件再 rename：读到一半的进程不会拿到半截图；序号保证两个
    // 线程同时写同一张也不会互相踩临时文件。
    let seq = THUMB_WRITES.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!("{name}.{seq}.tmp"));
    if std::fs::write(&tmp, &out).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    if std::fs::rename(&tmp, dir.join(&name)).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    thumb_disk_sweep(dir);
}

/// 目录超预算就按 mtime 从旧到新删到一半。
fn thumb_disk_sweep(dir: &std::path::Path) {
    use std::sync::atomic::Ordering;

    if THUMB_WRITES.load(Ordering::Relaxed) % THUMB_SWEEP_EVERY != 0 {
        return;
    }
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, u64, std::path::PathBuf)> = Vec::new();
    let mut total = 0u64;
    for entry in read.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        total += meta.len();
        files.push((
            meta.modified().unwrap_or(std::time::UNIX_EPOCH),
            meta.len(),
            entry.path(),
        ));
    }
    if total <= THUMB_DISK_BYTES {
        return;
    }
    files.sort_by_key(|(at, _, _)| *at);
    let mut left = total;
    for (_, size, path) in files {
        if left <= THUMB_DISK_BYTES / 2 {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            left = left.saturating_sub(size);
        }
    }
}

fn thumb_decode(path: &str, max_w: u32, max_h: u32) -> Option<(u32, u32, Vec<u8>)> {
    let bytes = std::fs::read(path).ok()?;
    let reader = ::image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let image = reader.decode().ok()?;
    let thumb = image.thumbnail(max_w, max_h).to_rgba8();
    let (width, height) = thumb.dimensions();
    Some((width, height, thumb.into_raw()))
}

/// 磁盘命中就搬进内存，返回句柄。
fn thumb_disk_load(path: &str, max_w: u32, max_h: u32) -> Option<image::Handle> {
    let (width, height, raw) = thumb_disk_read_in(&thumb_dir(), path, max_w, max_h)?;
    let size = raw.len();
    let handle = image::Handle::from_rgba(width, height, raw);
    thumb_store(path, max_w, max_h, handle.clone(), size);
    Some(handle)
}

/// 缩略图句柄：内存 → 磁盘 → 解码（解完顺手落盘）。
///
/// 会阻塞调用线程（几十毫秒/张）。视口里的第一屏走这条；滚动中新出现的
/// 格子用 [`thumb_async`]，别在 UI 线程上等解码。
pub fn thumb_handle(path: &str, max_w: u32, max_h: u32) -> image::Handle {
    if let Some(handle) = thumb_lookup(path, max_w, max_h) {
        return handle;
    }
    if let Some(handle) = thumb_disk_load(path, max_w, max_h) {
        return handle;
    }
    match thumb_decode(path, max_w, max_h) {
        Some((width, height, raw)) => {
            let size = raw.len();
            thumb_disk_write_in(&thumb_dir(), path, max_w, max_h, width, height, &raw);
            let handle = image::Handle::from_rgba(width, height, raw);
            thumb_store(path, max_w, max_h, handle.clone(), size);
            handle
        }
        // 解不开（权限 / 不是图片）：退回路径句柄，让渲染器再试一次。
        // 这种句柄不占字节预算；也记进缓存，免得每帧都去 `read` 一次失败。
        None => {
            let handle = path_handle(path);
            thumb_store(path, max_w, max_h, handle.clone(), 0);
            handle
        }
    }
}

/// 视口里的格子用的异步版：只查内存/磁盘，**不在 UI 线程解码**。
///
/// 都没有就投给后台并返回 `None`，调用方先画占位；解完会有一条
/// `Job::ThumbReady`，外壳拿它把照片窗口标脏重画，下一帧就是内存命中。
pub fn thumb_async(path: &str, max_w: u32, max_h: u32) -> Option<image::Handle> {
    if let Some(handle) = thumb_lookup(path, max_w, max_h) {
        return Some(handle);
    }
    if let Some(handle) = thumb_disk_load(path, max_w, max_h) {
        return Some(handle);
    }
    thumb_prefetch(path, max_w, max_h);
    None
}

// ── 后台预取 ────────────────────────────────────────────────────────────────

struct ThumbRequest {
    path: String,
    max_w: u32,
    max_h: u32,
}

/// 在途上限：用户一路滑到底时预取没有意义，队列涨起来只会让真正滚到的
/// 位置排在后面。
const THUMB_INFLIGHT_MAX: usize = 48;
/// 两条解码线程：够把下一屏在一两帧里解完，又不会把 CPU 抢光。
/// （mpsc 的 `Receiver` 不能多线程共享，所以一条线程一个队列、轮着投。）
const THUMB_THREADS: usize = 2;

static THUMB_QUEUES: OnceLock<Vec<std::sync::mpsc::Sender<ThumbRequest>>> = OnceLock::new();
static THUMB_INFLIGHT: OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = OnceLock::new();
static THUMB_NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn thumb_inflight() -> std::sync::MutexGuard<'static, std::collections::HashSet<String>> {
    let set = THUMB_INFLIGHT.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
    match set.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn thumb_queues() -> &'static Vec<std::sync::mpsc::Sender<ThumbRequest>> {
    THUMB_QUEUES.get_or_init(|| {
        (0..THUMB_THREADS)
            .map(|index| {
                let (tx, rx) = std::sync::mpsc::channel::<ThumbRequest>();
                let _ = std::thread::Builder::new()
                    .name(format!("aqua-thumb-{index}"))
                    .spawn(move || {
                        while let Ok(request) = rx.recv() {
                            let _ = thumb_handle(&request.path, request.max_w, request.max_h);
                            thumb_inflight()
                                .remove(&thumb_key(&request.path, request.max_w, request.max_h));
                            // 只是「这一屏可以重画了」的信号：结果已经在缓存里。
                            crate::jobs::notify(crate::jobs::Job::ThumbReady {
                                path: request.path,
                                width: request.max_w,
                                height: request.max_h,
                            });
                        }
                    });
                tx
            })
            .collect()
    })
}

/// 让后台把这张图先解好（滚动前预取 / 视口里缺图时补）。
///
/// 已经在内存、已经在途、或者队列太长，都直接返回——重复投递没有意义。
pub fn thumb_prefetch(path: &str, max_w: u32, max_h: u32) {
    use std::sync::atomic::Ordering;

    if thumb_lookup(path, max_w, max_h).is_some() {
        return;
    }
    let key = thumb_key(path, max_w, max_h);
    {
        let mut inflight = thumb_inflight();
        if inflight.len() >= THUMB_INFLIGHT_MAX || !inflight.insert(key.clone()) {
            return;
        }
    }
    let queues = thumb_queues();
    let slot = THUMB_NEXT.fetch_add(1, Ordering::Relaxed) % queues.len();
    let sent = queues[slot].send(ThumbRequest {
        path: path.to_string(),
        max_w,
        max_h,
    });
    if sent.is_err() {
        // 线程没起来（极少见）：把在途标记撤掉，别让这张图永远排不进队。
        thumb_inflight().remove(&key);
    }
}

/// SVG 图标光栅化的目标边长（逻辑像素）。Dock 图标最大 64、
/// 启动台 76、Spotlight 40，取 128 足够 2x 屏用，又不至于吃内存。
const SVG_ICON_SIDE: u32 = 128;

/// 把 SVG 字节光栅化成直通 alpha 的 RGBA8，返回 `(宽, 高, 像素)`。
///
/// tiny-skia 的像素是**预乘**的，iced / vello 要的是非预乘，
/// 所以逐像素 `demultiply()` 一次；不这么做半透明边缘会发灰。
fn rasterize_svg(bytes: &[u8], side: u32) -> Option<(u32, u32, Vec<u8>)> {
    let options = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_data(bytes, &options).ok()?;

    let size = tree.size();
    let src_w = size.width().max(0.01);
    let src_h = size.height().max(0.01);
    let scale = (side as f32 / src_w.max(src_h)).min(16.0);
    let width = ((src_w * scale).round() as u32).max(1);
    let height = ((src_h * scale).round() as u32).max(1);

    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(width as f32 / src_w, height as f32 / src_h),
        &mut pixmap.as_mut(),
    );

    let mut rgba = Vec::with_capacity((width as usize) * (height as usize) * 4);
    for pixel in pixmap.pixels() {
        let color = pixel.demultiply();
        rgba.extend_from_slice(&[color.red(), color.green(), color.blue(), color.alpha()]);
    }
    Some((width, height, rgba))
}

#[cfg(test)]
mod svg_icon_tests {
    use super::rasterize_svg;

    const ICON: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64">
        <rect x="8" y="8" width="48" height="48" rx="12" fill="#f5b73d"/>
        <circle cx="32" cy="32" r="10" fill="#2b2b2b"/>
    </svg>"##;

    #[test]
    fn svg_icon_becomes_bitmap() {
        let (w, h, rgba) = rasterize_svg(ICON, 128).expect("内置 SVG 必须能画出来");
        assert_eq!((w, h), (128, 128));
        assert_eq!(rgba.len(), 128 * 128 * 4);
        // 中心应该有实心圆：alpha 不能是 0
        let center = ((64 * 128) + 64) * 4;
        assert!(rgba[center + 3] > 0, "中心像素不应透明");
    }

    /// 拿真实的系统图标做冒烟测试：`AQUA_SVG_PROBE` 指向一个 `.svg` 时，
    /// 它必须能画出来。没设变量（Windows 构建、精简 rootfs）就跳过。
    #[test]
    fn real_svg_icon_rasterizes() {
        let Ok(path) = std::env::var("AQUA_SVG_PROBE") else {
            return;
        };
        let bytes = std::fs::read(&path).expect("AQUA_SVG_PROBE 指向的文件必须存在");
        let (w, h, rgba) =
            rasterize_svg(&bytes, 128).unwrap_or_else(|| panic!("{path} 应该能光栅化"));
        assert!(w > 0 && h > 0 && rgba.iter().any(|byte| *byte != 0));
    }

    #[test]
    fn broken_svg_returns_none_instead_of_panicking() {
        assert!(rasterize_svg(b"not an svg at all", 64).is_none());
    }
}

#[cfg(test)]
mod wallpaper_luma_tests {
    use super::*;

    /// 两张内置壁纸的亮度必须真实反映「浅色是亮的、深色是暗的」。
    ///
    /// 菜单栏的黑白墨色就靠这两个数分叉：浅色壁纸如果算出来偏暗，界面会
    /// 在米白背景上继续写白字（就是这一步之前的样子）。
    #[test]
    fn wallpaper_luminance_tracks_the_builtin_papers() {
        let light = wallpaper_luminance(None, false);
        let dark = wallpaper_luminance(None, true);

        assert!(
            (0.30..=0.65).contains(&light),
            "浅色壁纸顶部应当是中高明度，实测 {light}"
        );
        assert!(dark < 0.25, "深色壁纸顶部应当压得够暗，实测 {dark}");
        assert!(
            light - dark > 0.20,
            "两张壁纸的亮度差太小（{light} / {dark}），菜单栏没法据此选墨色"
        );
    }

    /// 换壁纸之后结果要跟着变，同一张图第二次问不再解码。
    #[test]
    fn wallpaper_luminance_caches_per_file() {
        let dir = std::env::temp_dir().join("aqua-luma-test");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("white.png");

        let white = ::image::RgbaImage::from_pixel(8, 8, ::image::Rgba([255, 255, 255, 255]));
        white.save(&path).expect("写测试壁纸");
        let first = wallpaper_luminance(Some(&path), false);
        let second = wallpaper_luminance(Some(&path), false);
        assert!(first > 0.95, "纯白壁纸应当接近 1，实测 {first}");
        assert_eq!(first, second);

        // 缺文件时退回内置值，不能把菜单栏算成透明黑
        let missing = dir.join("does-not-exist.png");
        let fallback = wallpaper_luminance(Some(&missing), false);
        assert!((0.30..=0.65).contains(&fallback));

        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod thumb_cache_tests {
    use super::*;

    /// 造一张真的 PNG（缩略图解码器只认图片，不认随便几个字节）。
    fn write_png(dir: &std::path::Path, name: &str) -> std::path::PathBuf {
        let _ = std::fs::create_dir_all(dir);
        let path = dir.join(name);
        let pixels = ::image::RgbaImage::from_fn(64, 48, |x, y| {
            ::image::Rgba([(x * 4) as u8, (y * 5) as u8, 120, 255])
        });
        pixels.save(&path).expect("写测试图");
        path
    }

    /// 落盘 → 读回：尺寸和像素都要对得上，半截文件必须被丢掉。
    #[test]
    fn thumbnails_survive_a_disk_round_trip() {
        let dir = std::env::temp_dir().join("aqua-thumb-disk");
        let _ = std::fs::remove_dir_all(&dir);
        let cache = dir.join("cache");
        let source = write_png(&dir, "source.png");
        let path = source.to_string_lossy().to_string();

        let (width, height, raw) =
            thumb_decode(&path, 32, 24).expect("测试图必须能解出来");
        thumb_disk_write_in(&cache, &path, 32, 24, width, height, &raw);

        let (back_w, back_h, back) =
            thumb_disk_read_in(&cache, &path, 32, 24).expect("刚写的缩略图应当能读回");
        assert_eq!((back_w, back_h), (width, height));
        assert_eq!(back, raw);

        // 尺寸对不上就直接当没有（旧版本 / 半截文件）
        assert!(thumb_disk_read_in(&cache, &path, 64, 48).is_none());

        // 原图 mtime 变了，文件名跟着变：不会读到旧缩略图
        let name_before = thumb_disk_name(&path, 32, 24);
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&source, b"changed").unwrap();
        assert_ne!(thumb_disk_name(&path, 32, 24), name_before);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 后台预取真的会把图解好放进内存缓存（不靠 UI 线程）。
    #[test]
    fn prefetch_warms_the_memory_cache() {
        let dir = std::env::temp_dir().join("aqua-thumb-prefetch");
        let _ = std::fs::remove_dir_all(&dir);
        let source = write_png(&dir, "warm.png");
        let path = source.to_string_lossy().to_string();

        assert!(thumb_lookup(&path, 40, 30).is_none());
        thumb_prefetch(&path, 40, 30);
        let mut hit = false;
        for _ in 0..300 {
            if thumb_lookup(&path, 40, 30).is_some() {
                hit = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(hit, "预取 3 秒内应当解完并进内存缓存");

        // 解完的图不该还挂在「在途」里，否则这张图再也投不进队列
        assert!(!thumb_inflight().contains(&thumb_key(&path, 40, 30)));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 解不开的文件不能每帧都去 `read` 一次失败：第二问必须是缓存命中。
    #[test]
    fn broken_files_are_remembered_as_path_handles() {
        let dir = std::env::temp_dir().join("aqua-thumb-broken");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("not-an-image.png");
        std::fs::write(&source, b"definitely not a png").unwrap();
        let path = source.to_string_lossy().to_string();

        let _ = thumb_handle(&path, 20, 20);
        assert!(
            thumb_lookup(&path, 20, 20).is_some(),
            "解不开的路径也要记住，别每个重画都重读一遍"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
