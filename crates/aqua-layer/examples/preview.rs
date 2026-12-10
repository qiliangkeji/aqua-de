//! 把一帧 iced 界面导出成 BMP，用来看「离屏渲染到底长什么样」。
//!
//! 不需要 wayland、不需要 GPU，Windows 和 Linux 都能跑：
//!
//! ```text
//! cargo run -p aqua-layer --example preview -- iced-preview.bmp
//! ```
//!
//! 存在的意义：`runtime` 这条链路（iced → screenshot → Canvas）出问题时，
//! 先看这张图就能分清是「渲染错」还是「上屏错」。

use std::env;

use aqua_layer::{Canvas, Color, Element, PixelFormat, RuntimeError, UiRuntime};
use iced_widget::core::widget::Widget;
use iced_widget::{button, column, container, text};

const W: u32 = 480;
const H: u32 = 240;

#[derive(Debug, Clone, Copy)]
enum Message {
    Pressed,
}

struct State {
    clicks: u32,
}

impl State {
    fn view(&self) -> Element<'_, Message> {
        let headline = text("iced 0.15 · vello-cpu").size(20);

        let button = button(text(format!("点击计数：{}", self.clicks)).size(14))
            .padding([8, 18])
            .on_press(Message::Pressed);

        let card: Element<'_, Message> = container(
            column![headline, button]
                .spacing(16)
                .align_x(iced_widget::core::Alignment::Center),
        )
        .width(360)
        .height(140)
        .center_x(360)
        .center_y(140)
        .style(|_theme: &iced_widget::core::Theme| container::Style {
            background: Some(iced_widget::core::Background::Color(
                iced_widget::core::Color::from_rgba(1.0, 1.0, 1.0, 0.08),
            )),
            border: iced_widget::core::Border {
                radius: 16.0.into(),
                width: 1.0,
                color: iced_widget::core::Color::from_rgba(1.0, 1.0, 1.0, 0.18),
            },
            ..container::Style::default()
        })
        ._boxed();

        container(card)
            .width(W as f32)
            .height(H as f32)
            .center_x(W as f32)
            .center_y(H as f32)
            .style(|_theme: &iced_widget::core::Theme| container::Style {
                // 壁纸那层已经画过渐变，这里保持全透明，只在预览里给个底色
                background: Some(iced_widget::core::Background::Color(
                    iced_widget::core::Color::from_rgb8(0x1B, 0x2A, 0x5E),
                )),
                ..container::Style::default()
            })
            ._boxed()
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = env::args()
        .nth(1)
        .unwrap_or_else(|| "iced-preview.bmp".into());

    let mut runtime: UiRuntime<Message> = UiRuntime::new(W, H).map_err(RuntimeError::from)?;
    let state = State { clicks: 0 };

    let mut data = vec![0u8; (W * H * 4) as usize];
    {
        let mut canvas = Canvas::new(&mut data, W, H, PixelFormat::Argb8888)?;
        runtime.render(state.view(), &mut canvas, Color::TRANSPARENT)?;
        aqua_layer::write_bmp(&canvas, &path)?;
    }

    println!("写出 {path}（{W}×{H}）");
    Ok(())
}
