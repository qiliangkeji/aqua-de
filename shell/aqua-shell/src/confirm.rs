//! 一个最小的模态确认框。
//!
//! 用在不可撤销或会丢内容的操作前：清倒废纸篓、多个文稿未保存时退出、
//! 另存为覆盖已有文件。动作类型带着各自的上下文（要退哪个应用、存到哪个
//! 路径），这里只负责问一句并把选择发回去，不直接动文件。

use aqua_theme::TextStyle;
use aqua_ui::{IntoElement, label};
use iced::widget::{column, container, mouse_area, row};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, ConfirmAction, Message};

pub fn view(app: &App) -> Element<'_, Message> {
    let aqua = app.aqua;
    let Some(confirm) = &app.confirm else {
        return aqua_ui::gap(Length::Fill, Length::Fill);
    };

    let (accept_label, discard_label) = match confirm.action {
        ConfirmAction::EmptyTrash => (crate::i18n::t("清倒", "Empty"), None),
        ConfirmAction::QuitAll(_) => (
            crate::i18n::t("全部存储", "Save All"),
            Some(crate::i18n::t("全部放弃", "Don't Save")),
        ),
        ConfirmAction::OverwriteEditor { .. } => (crate::i18n::t("替换", "Replace"), None),
        ConfirmAction::PreviewUnsaved { .. } => (
            crate::i18n::t("导出", "Export"),
            Some(crate::i18n::t("丢弃", "Don't Save")),
        ),
        ConfirmAction::CalendarDraft { .. } => (
            crate::i18n::t("存储", "Save"),
            Some(crate::i18n::t("放弃", "Don't Save")),
        ),
        ConfirmAction::ResetSettings => (crate::i18n::t("重置", "Reset"), None),
    };

    let cancel = mouse_area(
        container(label(
            crate::i18n::t("取消", "Cancel"),
            TextStyle::Body,
            aqua.palette.label,
        ))
        .padding(Padding {
            top: 7.0,
            right: 18.0,
            bottom: 7.0,
            left: 18.0,
        }),
    )
    .on_press(Message::ConfirmCancel);

    let accept = mouse_area(
        container(label(accept_label, TextStyle::Body, Color::WHITE)).padding(Padding {
            top: 7.0,
            right: 18.0,
            bottom: 7.0,
            left: 18.0,
        }),
    )
    .on_press(Message::ConfirmAccept);

    // 顺序按 macOS：次要动作在左、取消居中、主按钮在右。
    let mut buttons: Vec<Element<'_, Message>> = vec![aqua_ui::gap(Length::Fill, Length::Shrink)];

    if let Some(discard_label) = discard_label {
        let discard = mouse_area(
            container(label(discard_label, TextStyle::Body, aqua.palette.label)).padding(Padding {
                top: 7.0,
                right: 18.0,
                bottom: 7.0,
                left: 18.0,
            }),
        )
        .on_press(Message::ConfirmDiscard);

        buttons.push(
            mouse_area(container(discard).style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
                border: aqua_ui::glass::rounded_corners(7.0, false),
                ..container::Style::default()
            }))
            .el(),
        );
    }

    buttons.push(
        mouse_area(container(cancel).style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
            border: aqua_ui::glass::rounded_corners(7.0, false),
            ..container::Style::default()
        }))
        .el(),
    );

    buttons.push(
        mouse_area(container(accept).style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.accent)),
            border: aqua_ui::glass::rounded_corners(7.0, false),
            ..container::Style::default()
        }))
        .el(),
    );

    let card = container(
        column![
            label(
                confirm.title.as_str(),
                TextStyle::Title3,
                aqua.palette.label
            ),
            aqua_ui::gap(0.0, 8.0),
            label(
                confirm.body.as_str(),
                TextStyle::Body,
                aqua.palette.label_secondary
            ),
            aqua_ui::gap(0.0, 20.0),
            row(buttons).spacing(10.0).align_y(Alignment::Center),
        ]
        .width(Length::Fixed(420.0)),
    )
    .padding(24.0)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.card_bg)),
        border: aqua_ui::glass::rounded_corners(14.0, false),
        ..container::Style::default()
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
