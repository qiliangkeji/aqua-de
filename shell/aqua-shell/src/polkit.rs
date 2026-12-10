//! polkit 认证弹窗（W5）。
//!
//! 桥那边注册了 polkit 的 AuthenticationAgent：任何需要提权的动作（装包、
//! 改系统设置、挂载）都会把一条 `BeginAuthentication` 递过来。以前它只打在
//! 终端日志里，界面上什么也不发生——现在变成这张卡片。
//!
//! 几个和 macOS 对齐的细节：
//! * 密码框是 `password(true)`，输入不回显；
//! * **回车即提交**，Esc 即取消（`App` 的 Escape 分支里最先处理它）；
//! * 密码错时卡片不关，只把错误写在下面——polkit 的 cookie 在本次认证里
//!   一直有效，重输就行，不用重新发起一遍动作；
//! * 认证期间按钮置灰（`busy`），避免连点叠出两个 helper 进程。

use aqua_theme::TextStyle;
use aqua_ui::glyph::{self, Sym};
use aqua_ui::{IntoElement, label};
use iced::widget::{column, container, mouse_area, row, text_input};
use iced::{Alignment, Color, Element, Length, Padding};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::app::{App, Message};
use crate::i18n::{t, t_fmt};

/// 卡片宽度（`host::measure_overlays` 用它当上界）
pub const WIDTH: f32 = 420.0;

/// 输入框的 widget id：卡片一出现就要把焦点放进来。
pub fn input_id() -> iced::widget::Id {
    iced::widget::Id::new("aqua.polkit.password")
}

/// 一张正在等的认证请求 + 本地输入状态。
#[derive(Debug, Clone)]
pub struct State {
    pub prompt: aqua_bridge::PolkitPrompt,
    pub password: String,
    pub error: Option<String>,
    /// 已经发出去、正在等 helper 回话
    pub busy: bool,
    /// 密码框的 widget 身份。密码被外部清空（认证失败）或换了请求时递增，
    /// 让 iced 重建 TextInput 的树状态；否则 secure 输入框会保留上一轮的
    /// 掩码字符，用户删掉再输会把旧密码拼回去。
    pub input_epoch: u64,
}

/// 用进程内单调 epoch 区分不同请求；不能每次从 0 开始，否则新请求会复用
/// 上一张卡片的 TextInput 状态。
static NEXT_INPUT_EPOCH: AtomicU64 = AtomicU64::new(1);

impl State {
    pub fn new(prompt: aqua_bridge::PolkitPrompt) -> Self {
        Self {
            prompt,
            password: String::new(),
            error: None,
            busy: false,
            input_epoch: NEXT_INPUT_EPOCH.fetch_add(1, Ordering::Relaxed),
        }
    }

    /// 值得给用户看的标题：polkit 的 `message` 常常是
    /// 「Authentication is required to …」，太长，取动作名做副标题。
    ///
    /// logind 这几条是我们自己菜单发出去的，直接翻成人话——把
    /// `org.freedesktop.login1.power-off` 原样印在卡片上没人看得懂。
    /// 别的动作（装包、改网络…）保留 action id，方便按日志追。
    pub fn action_line(&self) -> String {
        let action = self.prompt.action_id.trim();
        if action.is_empty() {
            return String::new();
        }
        match action {
            "org.freedesktop.login1.power-off" => t("关机", "Shut Down").to_string(),
            "org.freedesktop.login1.power-off-multiple-sessions" => {
                t("关机（会结束其他会话）", "Shut Down (ends other sessions)").to_string()
            }
            "org.freedesktop.login1.reboot" => t("重新启动", "Restart").to_string(),
            "org.freedesktop.login1.reboot-multiple-sessions" => t(
                "重新启动（会结束其他会话）",
                "Restart (ends other sessions)",
            )
            .to_string(),
            "org.freedesktop.login1.suspend" => t("睡眠", "Sleep").to_string(),
            "org.freedesktop.login1.hibernate" => t("休眠", "Hibernate").to_string(),
            "org.freedesktop.login1.set-wallpaper" => t("更换壁纸", "Change Wallpaper").to_string(),
            other => other.to_string(),
        }
    }
}

pub fn view(app: &App) -> Element<'_, Message> {
    let aqua = app.aqua;
    let Some(state) = &app.polkit else {
        return aqua_ui::gap(Length::Fill, Length::Fill);
    };

    // iced 这个版本的 `text_input` 没有 `padding`：内边距放在外面的容器上，
    // 输入框自己撑满容器宽度。
    let input = container(
        text_input(t("密码", "Password"), &state.password)
            .id(input_id())
            .secure(true)
            .on_input(Message::PolkitInput)
            .on_submit(Message::PolkitSubmit)
            .size(15)
            .width(Length::Fill)
            .style(move |_theme, _status| text_input::Style {
                background: iced::Background::Color(aqua.palette.fill_secondary),
                border: iced::Border {
                    color: aqua.palette.separator,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                placeholder: aqua.palette.label_tertiary,
                value: aqua.text(),
                selection: aqua.palette.accent.scale_alpha(0.35),
            }),
    )
    .padding(Padding {
        top: 6.0,
        right: 10.0,
        bottom: 6.0,
        left: 10.0,
    });
    // epoch 变化时 keyed_column 会丢弃这棵子树的状态，secure TextInput 的
    // 掩码缓冲也跟着重建；认证失败后清空密码才真的能从空开始重输。
    let input = iced::widget::keyed_column([(state.input_epoch, input.el())])
        .width(Length::Fill);

    let mut body = column![
        row![
            glyph::sym_sized(Sym::LOCK, 20.0, 20.0, aqua.palette.label_secondary),
            aqua_ui::gap(10.0, 0.0),
            label(
                t("需要认证", "Authentication Required"),
                TextStyle::Title3,
                aqua.palette.label
            ),
        ]
        .align_y(Alignment::Center),
        aqua_ui::gap(0.0, 10.0),
        label(
            state.prompt.message.as_str(),
            TextStyle::Body,
            aqua.palette.label_secondary
        ),
    ]
    .width(Length::Fill)
    .spacing(0.0);

    if let Some(action) = Some(state.action_line()).filter(|line| !line.is_empty()) {
        body = body.push(aqua_ui::gap(0.0, 6.0)).push(label(
            action,
            TextStyle::Footnote,
            aqua.palette.label_tertiary,
        ));
    }

    body = body
        .push(aqua_ui::gap(0.0, 8.0))
        .push(label(
            t_fmt("用户 {}", "User {}", &[state.prompt.user_name.clone()]),
            TextStyle::Footnote,
            aqua.palette.label_tertiary,
        ))
        .push(aqua_ui::gap(0.0, 14.0))
        .push(input.el());

    if let Some(error) = &state.error {
        body = body.push(aqua_ui::gap(0.0, 8.0)).push(label(
            error.as_str(),
            TextStyle::Footnote,
            aqua.palette.red,
        ));
    }

    let cancel = mouse_area(
        container(label(
            t("取消", "Cancel"),
            TextStyle::Body,
            aqua.palette.label,
        ))
        .padding(Padding {
            top: 7.0,
            right: 18.0,
            bottom: 7.0,
            left: 18.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
            border: aqua_ui::glass::rounded_corners(7.0, false),
            ..container::Style::default()
        }),
    )
    .on_press(Message::PolkitCancel)
    .el();

    let accept_text = if state.busy {
        t("认证中…", "Authenticating…")
    } else {
        t("好", "OK")
    };
    let accept_color = if state.busy {
        Color::from_rgba(1.0, 1.0, 1.0, 0.7)
    } else {
        Color::WHITE
    };
    let accept_bg = if state.busy {
        aqua.palette.accent.scale_alpha(0.55)
    } else {
        aqua.palette.accent
    };
    let accept = mouse_area(
        container(label(accept_text, TextStyle::Body, accept_color))
            .padding(Padding {
                top: 7.0,
                right: 20.0,
                bottom: 7.0,
                left: 20.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(accept_bg)),
                border: aqua_ui::glass::rounded_corners(7.0, false),
                ..container::Style::default()
            }),
    )
    .on_press(Message::PolkitSubmit)
    .el();

    body = body.push(aqua_ui::gap(0.0, 20.0)).push(
        row![aqua_ui::gap(Length::Fill, Length::Shrink), cancel, accept]
            .spacing(10.0)
            .align_y(Alignment::Center)
            .el(),
    );

    let card = container(body)
        .width(Length::Fixed(WIDTH))
        .padding(24.0)
        .style(move |_theme| {
            aqua_ui::glass::opaque_material(aqua, 14.0, aqua_theme::Elevation::Window)
        });

    mouse_area(
        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_theme| container::Style {
                background: Some(iced::Background::Color(Color::from_rgba(
                    0.0, 0.0, 0.0, 0.30,
                ))),
                ..container::Style::default()
            }),
    )
    .on_press(Message::Nothing)
    .el()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(action: &str) -> aqua_bridge::PolkitPrompt {
        aqua_bridge::PolkitPrompt {
            action_id: action.to_string(),
            message: "需要认证才能继续".to_string(),
            user_name: "aqua".to_string(),
        }
    }

    #[test]
    fn a_new_prompt_starts_empty_and_idle() {
        let state = State::new(prompt("org.freedesktop.packagekit.install"));
        assert!(state.password.is_empty());
        assert!(state.error.is_none());
        assert!(!state.busy);
    }

    #[test]
    fn action_line_is_blank_when_polkit_sends_no_action_id() {
        assert_eq!(State::new(prompt("")).action_line(), "");
    }

    #[test]
    fn logind_actions_read_as_plain_chinese() {
        // 断言的是中文文案，先把全局语言锁到中文
        crate::i18n::set_lang(crate::i18n::Lang::Zh);
        // 自己菜单发出去的四条必须是人话，别的动作保留 id 以便查日志
        assert_eq!(
            State::new(prompt("org.freedesktop.login1.power-off")).action_line(),
            "关机"
        );
        assert_eq!(
            State::new(prompt("org.freedesktop.login1.suspend")).action_line(),
            "睡眠"
        );
        assert_eq!(
            State::new(prompt("org.freedesktop.udisks2.filesystem-mount")).action_line(),
            "org.freedesktop.udisks2.filesystem-mount"
        );
    }
}
