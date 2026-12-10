use aqua_niri::ForeignWindow;
use aqua_theme::{TextStyle, TrafficLight, metrics};
use aqua_ui::IntoElement;
use iced::widget::{column, container, mouse_area, row};
use iced::{Alignment, Border, Color, Element, Length, Padding};

use crate::app::{App, Message};
use crate::foreign::TITLEBAR;
use crate::window::Action;

/// 标题栏的圆角**必须**等于窗口自己的圆角（`metrics::WINDOW_RADIUS`）：
/// 真实窗口的上两个角是 niri 按 `geometry-corner-radius` 裁的，外挂标题栏
/// 要是圆得小一点，那几像素就会露出窗口底色，看着像"套了两层壳"。
const RADIUS: f32 = metrics::WINDOW_RADIUS;

pub fn view<'a>(app: &'a App, window: &'a ForeignWindow) -> Element<'a, Message> {
    let aqua = app.aqua;
    let active = window.focused;

    let title = if window.title.is_empty() {
        window.app_id.clone()
    } else {
        window.title.clone()
    };
    // 和自绘窗口同一套配色：标题用 `label`，失焦时整条变浅灰、标题降一级。
    let color = if active {
        aqua.palette.label
    } else {
        aqua.palette.label_secondary
    };

    let bar = row![
        lights(app, window, active),
        container(aqua_ui::label(title, TextStyle::Title3, color))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .padding(Padding {
                top: 0.0,
                // 给右边留出和左边红绿灯等宽的空位，标题才是真的居中
                right: crate::foreign::lights_width(),
                bottom: 0.0,
                left: 0.0,
            })
            .el(),
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .spacing(metrics::TRAFFIC_GAP)
    .align_y(Alignment::Center);

    let frame = container(bar)
        .width(Length::Fill)
        .height(Length::Fixed(TITLEBAR))
        .padding(Padding {
            top: 0.0,
            right: 12.0,
            bottom: 0.0,
            left: metrics::TRAFFIC_LEFT,
        })
        .style(move |_theme| container::Style {
            // 底色和自绘窗口一致（`window_bg`），不另调一套灰：
            // 两种窗框并排放的时候，差一个色阶都能看出来。
            background: Some(aqua_ui::glass::solid(if active {
                aqua.palette.window_bg
            } else {
                aqua.palette.window_bg_inactive
            })),
            border: Border {
                color: aqua.palette.separator,
                // 1px 通边：左右跟着窗口边、顶跟着圆角、**底边正好是标题栏
                // 和内容之间那条 hairline**（自绘窗口里那根是单独画的，
                // 这里没有独立的 widget，就用边框兼一份）。
                width: 1.0,
                radius: iced::border::Radius {
                    top_left: RADIUS,
                    top_right: RADIUS,
                    bottom_right: 0.0,
                    bottom_left: 0.0,
                },
            },
            text_color: Some(color),
            snap: false,
            ..container::Style::default()
        })
        .el();

    // 整条不可见地包一层，把「按下红黄绿」之外的区域留给 `Shell::input` 的拖拽；
    // 这里不挂 `mouse_area`，因为挂了会把按下事件从表面层截走。
    frame
}

/// 红黄绿。和 `window::lights` 同一套尺寸，消息换成 `FrameAction`。
fn lights<'a>(app: &'a App, window: &'a ForeignWindow, active: bool) -> Element<'a, Message> {
    let aqua = app.aqua;
    let id = window.id;

    let mut out: Vec<Element<'a, Message>> = Vec::with_capacity(3);
    for (slot, kind) in TrafficLight::ALL.into_iter().enumerate() {
        let color = if active {
            aqua.palette.traffic(kind)
        } else {
            aqua.palette.traffic_inactive
        };
        let action = match slot {
            0 => Action::Close,
            1 => Action::Minimize,
            _ => Action::Zoom,
        };

        out.push(
            mouse_area(
                container(aqua_ui::gap(
                    Length::Fixed(metrics::TRAFFIC_DOT),
                    Length::Fixed(metrics::TRAFFIC_DOT),
                ))
                .width(Length::Fixed(metrics::TRAFFIC_DOT))
                .height(Length::Fixed(metrics::TRAFFIC_DOT))
                .style(move |_theme| container::Style {
                    background: Some(aqua_ui::glass::solid(color)),
                    border: Border {
                        color: Color::from_rgba(0.0, 0.0, 0.0, 0.06),
                        width: 0.5,
                        radius: (metrics::TRAFFIC_DOT / 2.0).into(),
                    },
                    ..container::Style::default()
                })
                .el(),
            )
            .on_press(Message::FrameAction(id, action))
            .interaction(iced::mouse::Interaction::Pointer)
            .el(),
        );
    }

    row(out)
        .spacing(metrics::TRAFFIC_GAP)
        .align_y(Alignment::Center)
        .el()
}
