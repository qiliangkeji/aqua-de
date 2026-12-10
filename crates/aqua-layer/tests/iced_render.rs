//! 真跑一遍 iced：建 widget 树、画到画布、点一下拿回消息。
//!
//! 这里不碰 wayland，纯 Windows 也能跑，验证的是 `runtime` 这一层的两件事：
//! 「`iced_vello_cpu` 的截图能落进 `Canvas`」和「指针事件能变成 widget 的消息」。

use aqua_layer::{
    ButtonState, Canvas, Color, InputEvent, Modifiers, MouseButton, PixelFormat, RuntimeError,
    UiRuntime,
};
use iced_widget::core::widget::Widget;
use iced_widget::{button, container, text};

// 画布尺寸与按钮位置（按钮 120×40，居中）
const W: u32 = 240;
const H: u32 = 120;
const BUTTON_W: f32 = 120.0;
const BUTTON_H: f32 = 40.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Message {
    Pressed,
}

struct State {
    pressed: bool,
}

impl State {
    fn view(&self) -> aqua_layer::Element<'_, Message> {
        let label = if self.pressed { "已按下" } else { "点我" };

        let button = button(text(label).size(14))
            .width(BUTTON_W)
            .height(BUTTON_H)
            .on_press(Message::Pressed);

        let content: aqua_layer::Element<'_, Message> = container(button)
            .width(W as f32)
            .height(H as f32)
            .center_x(W as f32)
            .center_y(H as f32)
            .style(|_theme| container::Style {
                background: Some(iced_widget::core::Background::Color(iced_core_color(
                    0x10, 0x10, 0x18,
                ))),
                ..container::Style::default()
            })
            ._boxed();

        content
    }
}

fn iced_core_color(r: u8, g: u8, b: u8) -> iced_widget::core::Color {
    iced_widget::core::Color::from_rgb8(r, g, b)
}

fn canvas_size() -> (usize, usize) {
    (W as usize, H as usize)
}

fn pixel(data: &[u8], x: usize, y: usize) -> [u8; 4] {
    let idx = (y * W as usize + x) * 4;
    [data[idx], data[idx + 1], data[idx + 2], data[idx + 3]]
}

/// 画一帧，返回画布快照（BGRA 预乘）
fn frame(
    runtime: &mut UiRuntime<Message>,
    state: &State,
    data: &mut [u8],
) -> Result<(), RuntimeError> {
    let mut canvas = Canvas::new(data, W, H, PixelFormat::Argb8888).expect("画布尺寸不对");
    runtime.render(state.view(), &mut canvas, Color::hex(0x101018))?;
    Ok(())
}

fn runtime() -> UiRuntime<Message> {
    UiRuntime::new(W, H).expect("这台机器上没有可用的离屏渲染后端")
}

#[test]
fn renders_widgets_into_the_canvas() {
    let mut runtime = runtime();
    let state = State { pressed: false };

    let mut data = vec![0u8; W as usize * H as usize * 4];
    frame(&mut runtime, &state, &mut data).unwrap();

    let (cx, cy) = (W as usize / 2, H as usize / 2);
    let center = pixel(&data, cx, cy);
    let corner = pixel(&data, 1, 1);

    // 角落里是容器底色 #101018（B,G,R 顺序）
    assert_eq!(corner[..3], [0x18, 0x10, 0x10], "底色不对，看到 {corner:?}");
    // 按钮实心覆盖了中间，颜色必须和底色不同
    assert_ne!(
        center[..3],
        corner[..3],
        "按钮没画出来，中间还是底色 {center:?}"
    );
    assert_eq!(center[3], 255, "容器是不透明的，alpha 应满");
}

#[test]
fn click_produces_a_message() {
    let mut runtime = runtime();
    let mut state = State { pressed: false };

    let (cx, cy) = (W as f32 / 2.0, H as f32 / 2.0);
    let pointer = |state| InputEvent::PointerButton {
        surface: 0,
        x: cx,
        y: cy,
        button: MouseButton::Left,
        state,
        serial: 1,
    };

    // 光标先进来，再按下抬起
    let mut events = aqua_layer::runtime::to_iced(&InputEvent::PointerMotion {
        surface: 0,
        x: cx,
        y: cy,
    });
    events.extend(aqua_layer::runtime::to_iced(&pointer(ButtonState::Pressed)));
    events.extend(aqua_layer::runtime::to_iced(&pointer(
        ButtonState::Released,
    )));

    let messages = runtime.update(state.view(), &events);
    assert_eq!(messages, vec![Message::Pressed], "点按钮没拿到消息");

    state.pressed = true;

    // 文案变了之后重画，画面应该跟着变
    let mut before = vec![0u8; W as usize * H as usize * 4];
    frame(&mut runtime, &State { pressed: false }, &mut before).unwrap();

    let mut after = vec![0u8; W as usize * H as usize * 4];
    frame(&mut runtime, &state, &mut after).unwrap();

    assert_ne!(before, after, "pressed 状态变了，画面必须跟着变");
}

#[test]
fn clicking_outside_the_button_stays_silent() {
    let mut runtime = runtime();
    let state = State { pressed: false };

    let events = aqua_layer::runtime::to_iced(&InputEvent::PointerButton {
        surface: 0,
        x: 6.0,
        y: 6.0,
        button: MouseButton::Left,
        state: ButtonState::Pressed,
        serial: 2,
    });
    let mut events = events;
    events.extend(aqua_layer::runtime::to_iced(&InputEvent::PointerButton {
        surface: 0,
        x: 6.0,
        y: 6.0,
        button: MouseButton::Left,
        state: ButtonState::Released,
        serial: 3,
    }));

    assert!(
        runtime.update(state.view(), &events).is_empty(),
        "点空白处不该有消息"
    );
}

#[test]
fn modifiers_reach_the_widget_tree() {
    // 这条不是测 widget，是保证「Ctrl 按下」能作为独立事件进 iced，外壳才能做快捷键
    let mut runtime = runtime();
    let state = State { pressed: false };
    let events = aqua_layer::runtime::to_iced(&InputEvent::ModifiersChanged {
        modifiers: Modifiers {
            ctrl: true,
            ..Modifiers::NONE
        },
    });
    assert!(runtime.update(state.view(), &events).is_empty());
}

/// 解不出来的图不能把渲染器打崩。
///
/// `vello_cpu` 的图片缓存第一次解码失败时会把 `None` 存进 cache；以前第二次画
/// 同一个 handle 会 `.expect("Image should be allocated")` panic，整个外壳进程
/// 退出（用户看到的就是「应用黑屏闪退」）。这里连画两帧都必须 Ok。
#[test]
fn undecodable_image_is_skipped_instead_of_panicking() {
    // 不是任何图片格式：PNG / JPEG 的头都对不上
    let broken = iced_widget::image::Handle::from_bytes(vec![0u8, 1, 2, 3, 4]);

    let mut runtime = runtime();
    let mut data = vec![0u8; W as usize * H as usize * 4];

    for frame_index in 0..2 {
        let view: aqua_layer::Element<'_, Message> = container(
            iced_widget::image::Image::new(broken.clone())
                .width(64.0)
                .height(64.0),
        )
        .width(W as f32)
        .height(H as f32)
        .center_x(W as f32)
        .center_y(H as f32)
        ._boxed();

        let mut canvas = Canvas::new(&mut data, W, H, PixelFormat::Argb8888).expect("画布");
        runtime
            .render(view, &mut canvas, Color::hex(0x101018))
            .unwrap_or_else(|err| panic!("第 {frame_index} 帧：坏图只能不画，不能报错：{err}"));
    }
}

#[test]
fn canvas_size_follows_the_surface() {
    let mut runtime = runtime();
    assert_eq!(
        canvas_size(),
        (
            runtime.size().width as usize,
            runtime.size().height as usize
        )
    );

    runtime.resize(300, 200);
    assert_eq!(runtime.size().width, 300.0);
    assert_eq!(runtime.size().height, 200.0);
}

/// 半透明色块压在透明底上：画布里存的是不是预乘色？
///
/// 这条钉住的是 `blit_rgba` 的约定。半透明白 a=128：预乘后 RGB≈128，
/// 直通则 RGB≈255。以前整屏都是不透明背景，乘不乘看不出来；拆成多表面后
/// 每块表面都是透明底，乘错就整体发灰/发亮。
#[test]
fn translucent_pixels_arrive_premultiplied() {
    use iced_widget::core::{Background, Border, Padding};

    let mut runtime = runtime();
    let mut data = vec![0u8; W as usize * H as usize * 4];

    let veil: aqua_layer::Element<'_, Message> = container("")
        .width(W as f32)
        .height(H as f32)
        .padding(Padding::default())
        .style(|_theme| container::Style {
            background: Some(Background::Color(iced_widget::core::Color::from_rgba(
                1.0, 1.0, 1.0, 0.5,
            ))),
            border: Border::default(),
            ..container::Style::default()
        })
        ._boxed();

    {
        let mut canvas = Canvas::new(&mut data, W, H, PixelFormat::Argb8888).expect("画布");
        runtime
            .render(veil, &mut canvas, Color::TRANSPARENT)
            .expect("渲染");
    }

    let px = pixel(&data, W as usize / 2, H as usize / 2);
    assert!(
        (120..=136).contains(&px[3]),
        "alpha 应约等于 128，看到 {px:?}"
    );
    assert!(
        (120..=136).contains(&px[0]),
        "RGB 应已预乘（≈128）；若接近 255 说明截图是直通、blit 该再乘一次，看到 {px:?}"
    );
}

/// Spotlight 那种场景：打开时把焦点放进输入框，之后按的键要变成 `on_input`。
///
/// 这条钉住两件事：`UiRuntime::focus` 真的把 `Focusable` 交出去了，以及
/// 焦点在「重建一次 widget 树」之后还在（外壳每帧都重建，焦点掉不掉全看缓存）。
#[test]
fn focus_sends_typing_into_the_input() {
    use iced_widget::{Id, text_input};

    #[derive(Debug, Clone, PartialEq)]
    enum Search {
        Query(String),
    }

    const INPUT: &str = "aqua.test.input";

    fn view<'a>(value: &'a str) -> aqua_layer::Element<'a, Search> {
        text_input("搜索", value)
            .id(Id::new(INPUT))
            .on_input(Search::Query)
            .width(W as f32)
            ._boxed()
    }

    /// 敲一个字：evdev 30 = 'a'，keysym 0x61
    fn typing(code: u32, keysym: u32, text: &str) -> Vec<iced_widget::core::Event> {
        aqua_layer::runtime::to_iced(&InputEvent::Key {
            surface: 0,
            code,
            keysym,
            text: Some(text.to_string()),
            state: ButtonState::Pressed,
            modifiers: Modifiers::NONE,
        })
    }

    let mut runtime: UiRuntime<Search> = UiRuntime::new(W, 60).expect("离屏渲染器");
    let mut value = String::new();

    // 没聚焦：键落到空处，不该有消息
    assert!(
        runtime
            .update(view(&value), &typing(30, 0x61, "a"))
            .is_empty(),
        "没聚焦时输入框不该吃字符"
    );

    // 聚焦之后：字符变成 on_input
    runtime.focus(view(&value), Id::new(INPUT));
    let messages = runtime.update(view(&value), &typing(30, 0x61, "a"));
    assert_eq!(
        messages,
        vec![Search::Query("a".into())],
        "焦点没落到输入框上"
    );

    // 外壳改完状态再重建一次树：焦点不能掉（Spotlight 每次输入都会重建）
    value.push('a');
    let messages = runtime.update(view(&value), &typing(48, 0x62, "b"));
    assert_eq!(
        messages,
        vec![Search::Query("ab".into())],
        "重建一帧后焦点丢了"
    );
}
