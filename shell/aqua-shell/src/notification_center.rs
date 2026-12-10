//! 通知中心（点菜单栏时钟弹出）。
//!
//! macOS 的通知中心不是一个独立应用：它把「今天的日期 + 最近的通知」放在
//! 右上角一张玻璃面板里，点通知跳到对应应用，清空后回到空状态。这里复用
//! 通知卡片的模型，但用更宽松的列表排版——面板比单张通知宽，正文可以换行。
//!
//! 面板和控制中心共用 `Kind::ControlCenter` 这块表面：两者都是右上角浮层、
//! 都由菜单栏图标切换，共用一个 surface 可以避免「控制中心开着时通知中心
//! 又占一块，点空白关不掉」这种状态分叉。

use aqua_theme::{TextStyle, metrics};
use aqua_ui::glyph::{self, Sym};
use aqua_ui::{IntoElement, label};
use chrono::{Datelike, Local, Timelike};
use iced::widget::{column, container, image, mouse_area, row, scrollable};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Message};
use crate::i18n::{self, t};

/// 面板宽度：和 `metrics::CC_WIDTH` 一致，两块浮层切换时不会跳宽度
const WIDTH: f32 = metrics::CC_WIDTH;
const MONTHS_EN: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

fn focus_frame<'a>(
    app: &'a App,
    inner: Element<'a, Message>,
    focused: bool,
) -> Element<'a, Message> {
    container(inner)
        .style(move |_theme| container::Style {
            border: iced::Border {
                color: if focused {
                    app.aqua.palette.focus_ring
                } else {
                    Color::TRANSPARENT
                },
                width: if focused { metrics::FOCUS_RING } else { 0.0 },
                radius: 8.0.into(),
            },
            ..container::Style::default()
        })
        .el()
}

pub fn view<'a>(app: &'a App) -> Element<'a, Message> {
    let aqua = app.aqua;
    let ink = aqua.palette.label;
    let secondary = aqua.palette.label_secondary;
    let tertiary = aqua.palette.label_tertiary;
    let keyboard = app.nc_keyboard;
    let focus = app.nc_focus;

    let now = Local::now();
    let date = if i18n::english() {
        format!(
            "{} {}, {}",
            MONTHS_EN[(now.month0() as usize).min(11)],
            now.day(),
            weekday(now.weekday().num_days_from_monday())
        )
    } else {
        format!(
            "{}月{}日 {}",
            now.month(),
            now.day(),
            weekday(now.weekday().num_days_from_monday())
        )
    };
    let time = if app.settings.clock_24h {
        format!("{:02}:{:02}", now.hour(), now.minute())
    } else {
        let (pm, hour12) = now.hour12();
        format!(
            "{}:{:02} {}",
            hour12,
            now.minute(),
            if pm {
                t("下午", "PM")
            } else {
                t("上午", "AM")
            }
        )
    };

    let dnd = focus_frame(
        app,
        mouse_area(
            container(label(
                if app.cc.focus {
                    t("免打扰已开", "Do Not Disturb On")
                } else {
                    t("免打扰", "Do Not Disturb")
                },
                TextStyle::Footnote,
                if app.cc.focus {
                    aqua.palette.accent
                } else {
                    secondary
                },
            ))
            .padding(Padding {
                top: 4.0,
                right: 6.0,
                bottom: 4.0,
                left: 6.0,
            }),
        )
        .on_press(Message::ControlCenterToggle(
            crate::control_center::Toggle::Focus,
        ))
        .el(),
        keyboard && focus == Some(0),
    );

    let mut rows: Vec<Element<'a, Message>> = Vec::with_capacity(app.notifications.len() + 2);

    rows.push(
        row![
            column![
                label(date, TextStyle::Title3, ink),
                aqua_ui::gap(0.0, 2.0),
                label(time, TextStyle::Footnote, tertiary),
            ],
            aqua_ui::gap(Length::Fill, Length::Shrink),
            dnd.el(),
            aqua_ui::gap(Length::Fixed(4.0), Length::Fixed(0.0)),
            // 通知中心里也给一个设置入口（文档 5.7.8）：去设置→通知调横幅/声音。
            focus_frame(
                app,
                mouse_area(glyph::sym_sized(Sym::SETTINGS, 13.0, 16.0, secondary))
                    .on_press(Message::OpenSettingsPane(
                        crate::apps::settings::Pane::Notifications,
                    ))
                    .interaction(iced::mouse::Interaction::Pointer)
                    .el(),
                keyboard && focus == Some(1),
            ),
            aqua_ui::gap(Length::Fixed(4.0), Length::Fixed(0.0)),
            if app.notifications.is_empty() {
                aqua_ui::gap(Length::Fixed(0.0), Length::Fixed(0.0)).el()
            } else {
                focus_frame(
                    app,
                    mouse_area(
                        container(label(t("清除", "Clear"), TextStyle::Footnote, secondary))
                            .padding(Padding {
                                top: 4.0,
                                right: 6.0,
                                bottom: 4.0,
                                left: 6.0,
                            }),
                    )
                    .on_press(Message::ClearNotifications)
                    .el(),
                    keyboard && focus == Some(2),
                )
            },
        ]
        .align_y(Alignment::End)
        .width(Length::Fill)
        .el(),
    );

    rows.push(aqua_ui::gap(0.0, 12.0));

    if app.notifications.is_empty() {
        rows.push(
            container(
                column![
                    glyph::sym_sized(Sym::CLOCK, 30.0, 40.0, tertiary),
                    aqua_ui::gap(0.0, 8.0),
                    label(
                        t("没有新通知", "No New Notifications"),
                        TextStyle::Body,
                        secondary
                    ),
                ]
                .align_x(Alignment::Center),
            )
            .width(Length::Fill)
            .padding(Padding {
                top: 18.0,
                right: 0.0,
                bottom: 18.0,
                left: 0.0,
            })
            .align_x(Alignment::Center)
            .el(),
        );
    } else {
        // macOS 按应用分组：同一个应用的通知并成一张卡，卡头是「应用名 + ×N + 时间」，
        // 卡内按到达顺序列这个应用的通知（新的在上）。
        // 旧实现按 (图标, 标题) 分组，同一个应用换个标题就散成两张卡——读起来不像
        // 一个应用在说话，也没法一眼数出「这个应用攒了几条」。
        let mut list: Vec<Element<'a, Message>> = Vec::new();
        for (card_index, (app_name, indices)) in group_by_app(&app.notifications)
            .into_iter()
            .take(5)
            .enumerate()
        {
            let focused = keyboard && focus == Some(3 + card_index);
            let count = indices.len();
            let newest = &app.notifications[indices[count - 1]];

            let icon = container(
                image(crate::assets::dock_handle(newest.icon.as_str()))
                    .width(24.0)
                    .height(24.0),
            )
            .width(Length::Fixed(24.0))
            .height(Length::Fixed(24.0));

            let head = row![
                icon,
                aqua_ui::gap(8.0, 0.0),
                label(app_name, TextStyle::BodyEmphasized, ink),
                if count > 1 {
                    label(format!("×{count}"), TextStyle::Caption, tertiary)
                } else {
                    aqua_ui::gap(Length::Fixed(0.0), Length::Fixed(0.0)).el()
                },
                aqua_ui::gap(Length::Fill, Length::Shrink),
                label(newest.time.as_str(), TextStyle::Caption, tertiary),
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill);

            let mut card_items = column![head].spacing(8.0);

            // 一张卡最多摊三条，再多的点应用到通知里看。
            for index in indices.iter().rev().take(3) {
                let model = &app.notifications[*index];
                let mut texts = column![
                    label(model.title.as_str(), TextStyle::BodyEmphasized, ink),
                    aqua_ui::gap(0.0, 2.0),
                    label(model.body.as_str(), TextStyle::Callout, secondary),
                ]
                .width(Length::Fill);

                // 动作按钮属于具体某一条通知：只有单条卡才画；合并卡点了发给谁
                // 说不清，干脆不画。
                if count == 1 {
                    if let Some(id) = model.live {
                        if !model.actions.is_empty() {
                            let mut actions = row![].spacing(6.0);
                            for (key, label_text) in model.actions.iter().take(3) {
                                let button = mouse_area(
                                    container(label(
                                        label_text.as_str(),
                                        TextStyle::Caption,
                                        aqua.palette.accent,
                                    ))
                                    .padding(Padding {
                                        top: 3.0,
                                        right: 8.0,
                                        bottom: 3.0,
                                        left: 8.0,
                                    })
                                    .style(move |_theme| {
                                        container::Style {
                                            background: Some(aqua_ui::glass::solid(
                                                aqua.palette.fill_secondary,
                                            )),
                                            border: iced::Border {
                                                color: Color::TRANSPARENT,
                                                width: 0.0,
                                                radius: 6.0.into(),
                                            },
                                            ..container::Style::default()
                                        }
                                    }),
                                )
                                .on_press(Message::NotificationAction(id, key.clone()))
                                .interaction(iced::mouse::Interaction::Pointer)
                                .el();
                                actions = actions.push(button);
                            }
                            texts = texts.push(aqua_ui::gap(0.0, 6.0)).push(actions.el());
                        }
                    }
                }

                let item: Element<'a, Message> = if count == 1 {
                    texts.el()
                } else {
                    mouse_area(texts)
                        .on_press(Message::NotifyPress(*index))
                        .el()
                };
                card_items = card_items.push(item);
            }

            let card = container(card_items)
                .width(Length::Fill)
                .padding(10.0)
                .style(move |_theme| container::Style {
                    background: Some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
                    border: iced::Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: 12.0.into(),
                    },
                    ..container::Style::default()
                });

            let item: Element<'a, Message> = if count == 1 {
                // 单条通知整张卡都能按（和旧版一致），按下进入横划/点开流程。
                mouse_area(card)
                    .on_press(Message::NotifyPress(indices[0]))
                    .el()
            } else {
                card.el()
            };
            list.push(focus_frame(app, item, focused));
        }

        rows.push(
            scrollable(column(list).spacing(6.0))
                .height(Length::Shrink)
                .el(),
        );
    }

    container(column(rows).width(Length::Fill))
        .width(Length::Fixed(WIDTH))
        .padding(Padding {
            top: 14.0,
            right: 14.0,
            bottom: 14.0,
            left: 14.0,
        })
        .style(move |_theme| {
            if aqua.is_dark() {
                aqua_ui::glass::dark_material(aqua, 18.0, aqua_theme::Elevation::Menu)
            } else {
                aqua_ui::glass::material(aqua, 18.0, aqua_theme::Elevation::Menu)
            }
        })
        .el()
}

/// 按应用分组：返回 (应用名, 通知下标)。顺序按各应用第一次出现的时间，
/// 组内下标保持到达顺序（视图再倒过来显示，新的在上）。
///
/// `app_name` 是服务层给的稳定身份；它为空时退回图标键，免得所有没报名字的
/// 通知都并成一组。注意别拿图标当主键——同一套图标会被多个应用复用。
pub(crate) fn group_by_app(models: &[crate::notification::Model]) -> Vec<(&str, Vec<usize>)> {
    let mut groups: Vec<(&str, Vec<usize>)> = Vec::new();
    for (index, model) in models.iter().enumerate() {
        let key = if model.app_name.trim().is_empty() {
            model.icon.as_str()
        } else {
            model.app_name.as_str()
        };
        match groups.iter_mut().find(|group| group.0 == key) {
            Some(group) => group.1.push(index),
            None => groups.push((key, vec![index])),
        }
    }
    groups
}

/// 通知中心实际画出来的应用卡（最多五张），给键盘焦点顺序复用。
pub(crate) fn card_groups(models: &[crate::notification::Model]) -> Vec<Vec<usize>> {
    group_by_app(models)
        .into_iter()
        .take(5)
        .map(|(_, indices)| indices)
        .collect()
}

fn weekday(days_from_monday: u32) -> &'static str {
    match days_from_monday {
        0 => t("星期一", "Mon"),
        1 => t("星期二", "Tue"),
        2 => t("星期三", "Wed"),
        3 => t("星期四", "Thu"),
        4 => t("星期五", "Fri"),
        5 => t("星期六", "Sat"),
        _ => t("星期日", "Sun"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notification::Model;

    fn note(app_name: &str, title: &str, icon: &str) -> Model {
        Model {
            live: None,
            app_name: app_name.to_string(),
            title: title.to_string(),
            body: String::new(),
            time: "10:00".to_string(),
            icon: icon.to_string(),
            icon_path: None,
            app: None,
            actions: Vec::new(),
            age_secs: 0,
            timeout_secs: 0,
        }
    }

    /// 同一个应用换了标题也还是一组：这是本项的核心——按应用分组，不按标题。
    #[test]
    fn notifications_group_by_app_not_by_title() {
        let models = vec![
            note("备忘录", "今晚的评审", "notes"),
            note("照片", "新的回忆影片", "photos"),
            note("备忘录", "购物清单", "notes"),
            note("备忘录", "周报", "notes"),
        ];

        let groups = group_by_app(&models);
        assert_eq!(groups.len(), 2, "两个应用 = 两组，标题不同不该拆开");
        assert_eq!(groups[0].0, "备忘录");
        assert_eq!(groups[0].1, vec![0, 2, 3], "组内保持到达顺序");
        assert_eq!(groups[1].0, "照片");
        assert_eq!(groups[1].1, vec![1]);
    }

    /// 应用名缺失时退回图标键，别把所有匿名通知并成一坨。
    #[test]
    fn anonymous_notifications_fall_back_to_the_icon() {
        let models = vec![
            note("", "一", "notes"),
            note("  ", "二", "music"),
            note("", "三", "notes"),
        ];

        let groups = group_by_app(&models);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].1, vec![0, 2]);
        assert_eq!(groups[1].1, vec![1]);
    }
}
