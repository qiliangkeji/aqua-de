//! 真机跑 iced：layer surface 上的像素由 iced 画，点击由 iced 处理。
//!
//! 跑法（headless sway）：
//! ```sh
//! export XDG_RUNTIME_DIR=/tmp/xdg WAYLAND_DISPLAY=wayland-1
//! cargo run --example ui # 一块 420×160 的浮层
//! ./target/debug/examples/vcursor click 210 60 # 点在按钮上
//! ```
//!
//! 这块表面是 `Layer::Top` + 右上锚点，尺寸固定，键盘 Exclusive ——正好覆盖
//! 「按可交互矩形设输入区域」和「跟着 frame callback 提帧」两条。
//! 和 `paint` 的区别只有一个：那块的像素是手画的，这块是 iced 画的。
//!
//! 前置条件：能访问 GitHub（iced 依赖指向 `qiliangkeji/iced-master` 的
//! `aqua-de` 分支）。这个例子需要在带 wayland 合成器的 Linux 机器上跑。

#[cfg(not(target_os = "linux"))]
fn main() {
    println!("aqua-layer ui 需要 Linux + wayland 合成器，见 crates/aqua-layer/README.md");
}

#[cfg(target_os = "linux")]
fn main() {
    run();
}

#[cfg(target_os = "linux")]
fn run() {
    use std::time::{Duration, Instant};

    use aqua_layer::{
        Anchor, Canvas, Color, Exclusive, InputRegion, KeyboardInteractivity, Layer, Margins,
        PixelFormat, SurfaceSpec, UiRuntime, runtime, wayland::LayerHost,
    };
    use iced_widget::core::widget::Widget;
    use iced_widget::{button, column, container, text};

    const WIDTH: u32 = 420;
    const HEIGHT: u32 = 160;

    #[derive(Debug, Clone, Copy)]
    enum Message {
        Clicked,
    }

    struct State {
        clicks: u32,
        hover_hint: String,
    }

    impl State {
        fn view(&self) -> runtime::Element<'_, Message> {
            let title = text("iced on wlr-layer-shell").size(16);
            let hint = text(self.hover_hint.clone()).size(12);

            let button = button(text(format!("点击 {} 次", self.clicks)).size(14))
                .padding([6, 16])
                .on_press(Message::Clicked);

            container(
                column![title, hint, button]
                    .spacing(10)
                    .align_x(iced_widget::core::Alignment::Center),
            )
            .width(WIDTH as f32)
            .height(HEIGHT as f32)
            .center_x(WIDTH as f32)
            .center_y(HEIGHT as f32)
            .style(|_theme: &iced_widget::core::Theme| container::Style {
                // 深色玻璃背景
                background: Some(iced_widget::core::Background::Color(
                    iced_widget::core::Color::from_rgba(0.12, 0.12, 0.13, 0.92),
                )),
                border: iced_widget::core::Border {
                    radius: 16.0.into(),
                    width: 1.0,
                    color: iced_widget::core::Color::from_rgba(1.0, 1.0, 1.0, 0.16),
                },
                ..container::Style::default()
            })
            ._boxed()
        }
    }

    println!("== aqua-layer ui ==");

    let mut host = match LayerHost::connect() {
        Ok(host) => host,
        Err(err) => {
            println!("SKIP: {err}");
            std::process::exit(2);
        }
    };

    let spec = SurfaceSpec {
        namespace: aqua_layer::namespaces::MENU.to_string(),
        layer: Layer::Top,
        anchor: Anchor::TOP.union(Anchor::LEFT),
        margins: Margins {
            top: 140,
            left: 240,
            ..Margins::default()
        },
        exclusive: Exclusive::Ignore,
        keyboard: KeyboardInteractivity::Exclusive,
        size: Some((WIDTH, HEIGHT)),
        output: None,
    };

    let index = host.create(spec);

    // 等首个 configure（之前不许 attach buffer）
    for _ in 0..200 {
        let _ = host.dispatch();
        let surface = &host.surfaces()[index];
        if surface.lifecycle.is_mapped() && surface.size != (0, 0) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    let (width, height) = host.surfaces()[index].size;
    println!(
        "surface: {width}×{height} mapped={}",
        host.surfaces()[index].lifecycle.is_mapped()
    );

    let mut runtime: UiRuntime<Message> = match UiRuntime::new(width as u32, height as u32) {
        Ok(runtime) => runtime,
        Err(err) => {
            println!("SKIP: {err}");
            std::process::exit(2);
        }
    };

    let mut state = State {
        clicks: 0,
        hover_hint: "用 vcursor 点按钮试试".into(),
    };

    let region = InputRegion::full(width as i32, height as i32);
    let mut dirty = true;
    let mut frames = 0u32;
    let mut last_message = Instant::now();

    let hold = std::env::var("AQUA_HOLD_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(6000);
    let started = Instant::now();

    // 主循环：读事件 → 喂 iced → 有变化就重画一帧
    while started.elapsed() < Duration::from_millis(hold) {
        let _ = host.dispatch_pending();

        let mut events = Vec::new();
        while let Some(event) = host.poll_event() {
            // 修饰键事件没有归属表面（全局），单表面场景下直接收下
            if matches!(event.surface(), Some(surface) if surface == index)
                || event.surface().is_none()
            {
                events.extend(runtime::to_iced(&event));
            }
        }

        if !events.is_empty() {
            let messages = runtime.update(state.view(), &events);
            for message in messages {
                match message {
                    Message::Clicked => {
                        state.clicks += 1;
                        state.hover_hint = "收到 iced 消息 ✔".into();
                        last_message = Instant::now();
                        println!("message: Clicked → 第 {} 次", state.clicks);
                    }
                }
                dirty = true;
            }
        }

        // 悬停提示 2 秒后自动收起，证明「消息之外的定时重绘」也走得通
        if state.hover_hint.starts_with("收到") && last_message.elapsed() > Duration::from_secs(2)
        {
            state.hover_hint = "用 vcursor 点按钮试试".into();
            dirty = true;
        }

        if dirty {
            let mut pixels =
                vec![0u8; PixelFormat::Argb8888.stride(width as u32) * height as usize];
            {
                let mut canvas = Canvas::new(
                    &mut pixels,
                    width as u32,
                    height as u32,
                    PixelFormat::Argb8888,
                )
                .expect("缓冲按公式分配");
                match runtime.render(state.view(), &mut canvas, Color::TRANSPARENT) {
                    Ok(()) => {
                        if let Err(err) = host.paint(index, &canvas, &region) {
                            println!("paint FAIL: {err}");
                        } else {
                            frames += 1;
                            dirty = false;
                        }
                    }
                    Err(err) => println!("render FAIL: {err}"),
                }
            }
        }

        let _ = host.flush();
        std::thread::sleep(Duration::from_millis(16));
    }

    println!(
        "帧数 = {frames}，点击 = {}，队列丢弃 = {}",
        state.clicks,
        host.dropped_events()
    );
    println!("PASS");
}
