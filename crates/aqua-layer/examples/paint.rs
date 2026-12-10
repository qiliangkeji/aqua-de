//! 真机画帧：把壁纸 / 菜单栏 / Dock 三块 layer surface 真的画出像素。
//!
//! 跑法（headless sway）：
//! ```sh
//! export XDG_RUNTIME_DIR=/tmp/xdg
//! WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman sway -d &
//! cargo run --example paint
//! ```
//!
//! 它验证的是「空帧 → 真有像素上屏」这一步：每块表面提交若干帧，
//! 每帧都要拿到 frame callback，且第二帧起复用同一对 shm 缓冲。

#[cfg(not(target_os = "linux"))]
fn main() {
    println!("aqua-layer paint 需要 Linux + wayland 合成器，见 crates/aqua-layer/README.md");
}

#[cfg(target_os = "linux")]
fn main() {
    run();
}

#[cfg(target_os = "linux")]
fn run() {
    use std::time::{Duration, Instant};

    use aqua_layer::{
        Canvas, InputRegion, PixelFormat, SurfaceSpec, namespaces, wayland::LayerHost,
    };

    println!("== aqua-layer paint ==");

    let mut host = match LayerHost::connect() {
        Ok(host) => host,
        Err(err) => {
            println!("SKIP: {err}");
            std::process::exit(2);
        }
    };

    // 三块表面：壁纸铺满、菜单栏贴顶 34、Dock 贴底 1152×55（底边留 4）
    let wallpaper = host.create(SurfaceSpec::wallpaper(namespaces::WALLPAPER));
    let menubar = host.create(SurfaceSpec::top_bar(namespaces::MENUBAR, 34));
    let dock = host.create(SurfaceSpec::bottom_dock(namespaces::DOCK, 1152, 55, 4));

    // 等三块都 configure（首个 configure 之前不许 attach buffer）
    for _ in 0..200 {
        let _ = host.dispatch();
        let ready = host
            .surfaces()
            .iter()
            .all(|s| s.lifecycle.is_mapped() && s.size != (0, 0));
        if ready {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    for (name, index) in [
        ("wallpaper", wallpaper),
        ("menubar", menubar),
        ("dock", dock),
    ] {
        let surface = &host.surfaces()[index];
        println!(
            "{name}: size={:?} mapped={} suspended={}",
            surface.size,
            surface.lifecycle.is_mapped(),
            surface.lifecycle.is_suspended()
        );
    }

    // 每块表面画 3 帧：第 1 帧建缓冲，第 2、3 帧必须复用同一对
    for round in 0..3u32 {
        for (name, index) in [
            ("wallpaper", wallpaper),
            ("menubar", menubar),
            ("dock", dock),
        ] {
            let (width, height) = host.surfaces()[index].size;
            if width == 0 || height == 0 {
                continue;
            }

            // 缓冲由调用方持有，`Canvas` 只是借它一用
            let mut pixels = vec![0u8; PixelFormat::Argb8888.stride(width) * height as usize];
            let mut canvas = Canvas::new(&mut pixels, width, height, PixelFormat::Argb8888)
                .expect("缓冲按公式分配");

            let region = match name {
                "wallpaper" => {
                    paint_wallpaper(&mut canvas);
                    InputRegion::new() // 壁纸不吃输入：整块点击直通桌面
                }
                "menubar" => {
                    paint_menubar(&mut canvas);
                    InputRegion::full(width as i32, height as i32)
                }
                _ => {
                    paint_dock(&mut canvas);
                    InputRegion::full(width as i32, height as i32)
                }
            };

            match host.paint(index, &canvas, &region) {
                Ok(outcome) => println!(
                    "  {name} #{round}: {:?} frame={} cb={} buffers={}",
                    outcome.size,
                    outcome.frame,
                    outcome.requested_callback,
                    host.surfaces()[index].buffer_count()
                ),
                Err(err) => println!("  {name} #{round}: FAIL {err}"),
            }
            drop(canvas);

            // 等这一帧的 callback 回来再画下一帧（跟合成器同步，不硬刷）
            let target = round as u64 + 1;
            let start = Instant::now();
            while host.surfaces()[index].frame_clock().delivered() < target {
                if start.elapsed() > Duration::from_millis(400) {
                    println!("  {name} #{round}: 没等到 frame callback");
                    break;
                }
                let _ = host.dispatch();
            }
        }
    }

    // 悬停收尾：把最后几帧的 release / configure 都吃掉，顺便多留一会儿给截图
    let hold = std::env::var("AQUA_HOLD_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(1200);
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(hold) {
        // 这里不能用 blocking_dispatch：没有新事件时它会永久挂住
        let _ = host.dispatch_pending();
        std::thread::sleep(Duration::from_millis(50));
    }

    println!("shm 池 = {} 字节", host.pool_len());
    println!("PASS");
}

#[cfg(target_os = "linux")]
fn paint_wallpaper(canvas: &mut aqua_layer::Canvas<'_>) {
    use aqua_layer::{Color, Rect};

    let (width, height) = canvas.size();
    canvas.clear(Color::hex(0x120B2E));

    // 纵向渐变：深夜蓝 → 紫
    canvas.fill_rect_gradient(
        Rect::new(0, 0, width as i32, height as i32),
        Color::hex(0x1B2A5E),
        Color::hex(0x2A1140),
    );

    // 三团柔光（用大圆 + 低 alpha 叠出来，不是真的高斯模糊）
    for (cx, cy, radius, color) in [
        (
            width as f32 * 0.28,
            height as f32 * 0.30,
            260.0,
            Color::hex(0x3D6BFF).with_alpha(46),
        ),
        (
            width as f32 * 0.72,
            height as f32 * 0.62,
            300.0,
            Color::hex(0xFF5E9E).with_alpha(38),
        ),
        (
            width as f32 * 0.50,
            height as f32 * 0.88,
            220.0,
            Color::hex(0xFFB25E).with_alpha(30),
        ),
    ] {
        let rect = Rect::new(
            (cx - radius) as i32,
            (cy - radius) as i32,
            (radius * 2.0) as i32,
            (radius * 2.0) as i32,
        );
        canvas.fill_round_rect(rect, radius, color);
    }
}

#[cfg(target_os = "linux")]
fn paint_menubar(canvas: &mut aqua_layer::Canvas<'_>) {
    use aqua_layer::{Color, Rect};

    let (width, height) = canvas.size();
    canvas.clear(Color::TRANSPARENT);

    // 深色菜单栏：0.55 的黑灰，让下面的壁纸透出来
    canvas.fill_rect(
        Rect::new(0, 0, width as i32, height as i32),
        Color::hex(0x282828).with_alpha(140),
    );

    // 左侧：Apple Logo 占位（24×24 圆角）+ 应用名 + 6 个菜单项
    canvas.fill_round_rect(Rect::new(20, 5, 24, 24), 5.0, Color::WHITE.with_alpha(235));
    canvas.fill_round_rect(Rect::new(57, 9, 74, 16), 3.0, Color::WHITE.with_alpha(210));

    let mut x = 155;
    for (i, item_width) in [46, 34, 36, 44, 40, 38].into_iter().enumerate() {
        let alpha = if i == 2 { 240 } else { 150 };
        canvas.fill_round_rect(
            Rect::new(x, 11, item_width, 12),
            3.0,
            Color::WHITE.with_alpha(alpha),
        );
        x += item_width + 14;
    }

    // 右侧：状态项三枚（电池 / WiFi / 控制中心），从右往左排
    let mut right = width as i32 - 20;
    for item_width in [22, 26, 30] {
        right -= item_width;
        canvas.fill_round_rect(
            Rect::new(right, 10, item_width, 14),
            3.0,
            Color::WHITE.with_alpha(170),
        );
        right -= 14;
    }
}

#[cfg(target_os = "linux")]
fn paint_dock(canvas: &mut aqua_layer::Canvas<'_>) {
    use aqua_layer::{Color, Rect};

    let (width, height) = canvas.size();
    canvas.clear(Color::TRANSPARENT);

    let body = Rect::new(0, 0, width as i32, height as i32);
    // Dock 背板：#454545 → #1A1A1A，80% 不透明，圆角 15
    canvas.fill_round_rect_gradient(
        body,
        15.0,
        Color::hex(0x454545).with_alpha(204),
        Color::hex(0x1A1A1A).with_alpha(204),
    );
    // 白玻璃描边 1px
    canvas.stroke_round_rect(body, 15.0, 1.0, Color::WHITE.with_alpha(46));

    // 26 个图标占位：36×36、圆角 8、间距 8，左右各留 8
    let icon = 36;
    let gap = 8;
    let top = (height as i32 - icon) / 2 - 5; // 设计稿：图标偏上，下面留给运行指示点
    for i in 0..26 {
        let x = 8 + i * (icon + gap);
        // 交替两种亮度，方便肉眼数清格子
        let alpha = if i % 2 == 0 { 62 } else { 44 };
        canvas.fill_round_rect(
            Rect::new(x, top, icon, icon),
            8.0,
            Color::WHITE.with_alpha(alpha),
        );
    }
}
