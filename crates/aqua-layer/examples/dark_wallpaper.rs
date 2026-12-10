//! 把浅色壁纸重映射成深色版，保住同一份构图。
//!
//! 为什么需要它：Pixso 里 `Color Mode=Dark` 那层壁纸的 IMAGE fill 导出出来是
//! **全透明**（1512×982，每像素 A=0），深色外壳没有壁纸就只剩一片黑。设计稿剩下的
//! 深色令牌（窗口、Dock、菜单栏）都是对的，唯独壁纸这张位图是空图，所以这里用
//! 「同一张构图的亮度 → 黑 / 深靛蓝 / 柔紫」三段映射派生一张，README 有记录。
//!
//! 跑法：
//! ```sh
//! cargo run -p aqua-layer --example dark_wallpaper -- assets/wallpaper.png assets/wallpaper-dark.png
//! ```

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let src = args
        .get(1)
        .map(String::as_str)
        .unwrap_or("assets/wallpaper.png");
    let dst = args
        .get(2)
        .map(String::as_str)
        .unwrap_or("assets/wallpaper-dark.png");

    let image = image::open(src)?.to_rgb8();
    let (width, height) = image.dimensions();

    // 三段停点：近黑 → 深靛蓝 → 柔紫高光（B, G, R 顺序无所谓，这里就按 RGB 写）
    const STOPS: [[f32; 3]; 3] = [[6.0, 7.0, 16.0], [27.0, 38.0, 88.0], [122.0, 106.0, 232.0]];

    let mut out = image::RgbImage::new(width, height);
    for (x, y, pixel) in image.enumerate_pixels() {
        let [r, g, b] = pixel.0;
        let luma = (0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32) / 255.0;
        // gamma 压暗：中间调往下走，高光留一点层次，避免整张糊成一片蓝
        let t = luma.powf(1.35) * 0.92;

        let (from, to, k) = if t < 0.5 {
            (STOPS[0], STOPS[1], t / 0.5)
        } else {
            (STOPS[1], STOPS[2], (t - 0.5) / 0.5)
        };

        out.put_pixel(
            x,
            y,
            image::Rgb([
                lerp(from[0], to[0], k).round().clamp(0.0, 255.0) as u8,
                lerp(from[1], to[1], k).round().clamp(0.0, 255.0) as u8,
                lerp(from[2], to[2], k).round().clamp(0.0, 255.0) as u8,
            ]),
        );
    }

    out.save(dst)?;
    println!("写出 {dst}（{width}×{height}）");
    Ok(())
}

fn lerp(from: f32, to: f32, k: f32) -> f32 {
    from + (to - from) * k
}
