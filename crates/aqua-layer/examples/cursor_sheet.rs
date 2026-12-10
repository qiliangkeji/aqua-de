//! 光标预览图：把每个形状放大 4 倍摆在浅/深两段背景上，方便肉眼核对。
//!
//! ```text
//! cargo run -p aqua-layer --example cursor_sheet
//! ```
//!
//! 输出 `screenshots/cursor-sheet.png`（相对工程根）。

use aqua_layer::cursor;
use image::{ImageBuffer, Rgba};

const SCALE: u32 = 4;
const PAD: u32 = 12;
const COLS: u32 = 5;

fn main() {
    let shapes = cursor::CursorShape::ALL;
    let cell = cursor::SIZE * SCALE + PAD * 2;
    let rows = (shapes.len() as u32).div_ceil(COLS);

    let width = cell * COLS;
    let height = cell * rows;
    let mut sheet = ImageBuffer::from_pixel(width, height, Rgba([0, 0, 0, 255]));

    for (index, shape) in shapes.iter().enumerate() {
        let image = cursor::image(*shape);
        let col = index as u32 % COLS;
        let row = index as u32 / COLS;
        let origin_x = col * cell + PAD;
        let origin_y = row * cell + PAD;

        // 左半浅色、右半深色：同一张图在两种背景上都要看得见
        for y in 0..cursor::SIZE * SCALE {
            for x in 0..cursor::SIZE * SCALE {
                let px = origin_x + x;
                let py = origin_y + y;

                let light = col % 2 == 0;
                let bg = if light {
                    [242, 242, 247]
                } else {
                    [32, 32, 36]
                };

                let sx = x / SCALE;
                let sy = y / SCALE;
                let alpha = image.alpha_at(sx, sy) as f32 / 255.0;
                let sample = ((sy * image.width + sx) * 4) as usize;
                let b = image.bytes[sample] as f32;
                let g = image.bytes[sample + 1] as f32;
                let r = image.bytes[sample + 2] as f32;

                let mix = |channel: u8, src: f32| {
                    (src + channel as f32 * (1.0 - alpha)).round().clamp(0.0, 255.0) as u8
                };
                let pixel = Rgba([
                    mix(bg[0], r),
                    mix(bg[1], g),
                    mix(bg[2], b),
                    255,
                ]);
                sheet.put_pixel(px, py, pixel);
            }
        }
    }

    let path = std::path::Path::new("screenshots/cursor-sheet.png");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    sheet.save(path).expect("写不出光标预览图");
    println!("{} 个形状 → {}", shapes.len(), path.display());
}
