//! 真机输入冒烟：菜单栏只留一小段能点，浮层整块能点，然后把收到的事件打出来。
//!
//! headless sway 没有输入设备，但可以用 sway 自己的命令把指针挪过去、按下去，
//! 用 `wtype` 往有键盘焦点的表面打字——这比「相信事件会来」可靠得多。
//!
//! ```sh
//! export XDG_RUNTIME_DIR=/tmp/xdg WAYLAND_DISPLAY=wayland-1
//! ./target/debug/examples/input > /tmp/input.log 2>&1 &
//! swaymsg seat - cursor set 100 20 # 命中菜单栏的可交互段
//! swaymsg seat - cursor set 600 20 # 落在透明段：应该收不到任何事件
//! swaymsg seat - cursor set 640 160 # 浮层
//! swaymsg seat - cursor press button1; swaymsg seat - cursor release button1
//! wtype "hi"
//! ```

#[cfg(not(target_os = "linux"))]
fn main() {
    println!("aqua-layer input 需要 Linux + wayland 合成器，见 crates/aqua-layer/README.md");
}

#[cfg(target_os = "linux")]
fn main() {
    run();
}

#[cfg(target_os = "linux")]
fn run() {
    use std::time::{Duration, Instant};

    use aqua_layer::{
        Canvas, Color, InputRegion, PixelFormat, Rect, SurfaceSpec, namespaces, wayland::LayerHost,
    };

    println!("== aqua-layer input ==");

    let mut host = match LayerHost::connect() {
        Ok(host) => host,
        Err(err) => {
            println!("SKIP: {err}");
            std::process::exit(2);
        }
    };

    // 菜单栏：整块表面 1280×34，但只有 x∈[20,200) 这一段吃事件
    let menubar = host.create(SurfaceSpec::top_bar(namespaces::MENUBAR, 34));

    // 浮层：400×160，距顶 120，要键盘（Exclusive 才会拿到焦点）
    let mut popup_spec = SurfaceSpec::popup(namespaces::SPOTLIGHT, 400, 160);
    popup_spec.margins.top = 120;
    let popup = host.create(popup_spec);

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

    // 两块都画一帧：没有 buffer 的表面拿不到输入
    for (index, radius, color, alpha) in [
        (menubar, 0.0, Color::hex(0x282828), 140),
        (popup, 12.0, Color::hex(0x1E1E1E), 235),
    ] {
        let (width, height) = host.surfaces()[index].size;
        if width == 0 || height == 0 {
            continue;
        }
        let mut pixels = vec![0u8; PixelFormat::Argb8888.stride(width) * height as usize];
        let mut canvas =
            Canvas::new(&mut pixels, width, height, PixelFormat::Argb8888).expect("按公式分配");
        canvas.clear(Color::TRANSPARENT);
        let body = Rect::new(0, 0, width as i32, height as i32);
        let fill = color.with_alpha(alpha);
        if radius > 0.0 {
            canvas.fill_round_rect(body, radius, fill);
            canvas.stroke_round_rect(body, radius, 1.0, Color::WHITE.with_alpha(40));
        } else {
            canvas.fill_rect(body, fill);
        }

        let region = if index == menubar {
            let mut region = InputRegion::new();
            region.push(Rect::new(20, 0, 180, height as i32));
            region
        } else {
            InputRegion::full(width as i32, height as i32)
        };

        match host.paint(index, &canvas, &region) {
            Ok(outcome) => println!(
                "painted {:?} size={:?} input={} rects",
                index,
                outcome.size,
                region
                    .clone()
                    .normalize(width as i32, height as i32)
                    .rects()
                    .len()
            ),
            Err(err) => println!("FAIL paint {index}: {err}"),
        }
        let _ = host.dispatch();
    }

    println!("READY（菜单栏只认 x∈[20,200)，浮层 y∈[120,280) 整块可点）");

    // 一直转事件循环，由外部 `timeout` 结束；期间把每条事件打出来
    let started = Instant::now();
    loop {
        let _ = host.dispatch();
        while let Some(event) = host.poll_event() {
            println!("  [{:>5}ms] {event:?}", started.elapsed().as_millis());
        }
        if started.elapsed() > Duration::from_secs(120) {
            break;
        }
    }
}
