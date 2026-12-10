//! portal `Access` 的原生权限对话框。
//!
//! 以前这一类「某应用想用摄像头 / 想开机自启」的确认框由
//! `xdg-desktop-portal-gtk` 画：GTK3 的窗口在 Aqua 上没有圆角、字号和
//! 按钮顺序都不是我们的，而且它还会自己抢焦点。这里改成外壳自己画一块
//! 和确认框同款的模态，portal 只负责把 D-Bus 请求转成一行命令。
//!
//! 语义（`org.freedesktop.impl.portal.Access`）：
//! * 允许 → `response=0`
//! * 拒绝 / Esc / 前端 `Request.Close` → `response=1`
//! * 起不来 / 内部错误 → `response=2`
//!
//! 回给 portal 的一行是 `ok allow` / `ok deny` / `ok !cancelled`，和文件
//! 选择面板共用同一个「等待用户」的控制通道。

use aqua_theme::TextStyle;
use aqua_ui::{IntoElement, label};
use iced::widget::{column, container, mouse_area, row};
use iced::{Alignment, Color, Element, Length, Padding};
use serde::{Deserialize, Serialize};

use crate::app::{App, Message};

/// portal `Access` 的 `choices` 单选组（和 `a(ssa(ss)s)` 一一对应）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub options: Vec<(String, String)>,
    pub selected: String,
}

#[derive(Debug, Clone, Default)]
pub struct Request {
    pub title: String,
    pub subtitle: String,
    pub body: String,
    /// 发起请求的应用 id（`org.gnome.Nautilus` 这种）。空 = 不显示。
    pub app_id: String,
    /// 门户给的按钮文案（`options` 里的 `grant_label` / `deny_label`）。
    pub grant_label: String,
    pub deny_label: String,
    /// 门户给的 `choices`；空 = 普通允许 / 拒绝框。
    pub choices: Vec<Choice>,
}

#[derive(Debug)]
pub struct Model {
    pub request: Request,
    /// 面板关掉时要回话的那条连接（`None` = 只演示，没人等结果）
    pub reply: Option<std::sync::mpsc::Sender<String>>,
}

impl Model {
    pub fn open(request: Request, reply: Option<std::sync::mpsc::Sender<String>>) -> Model {
        Model { request, reply }
    }

    /// 回话并把连接放掉。`allow=false` 统一回 `deny`：portal 侧两者都是 1。
    /// 有 `choices` 时，允许的后面跟一段 JSON `[(choice_id, selected_id)]`，
    /// 后端再翻成 `a(ss)`。
    pub fn answer(self, allow: bool) -> Option<String> {
        let text = if allow {
            if self.request.choices.is_empty() {
                "ok allow".to_string()
            } else {
                let selected: Vec<(String, String)> = self
                    .request
                    .choices
                    .iter()
                    .map(|choice| (choice.id.clone(), choice.selected.clone()))
                    .collect();
                match serde_json::to_string(&selected) {
                    Ok(json) => format!("ok allow {json}"),
                    Err(_) => "ok allow".to_string(),
                }
            }
        } else {
            "ok deny".to_string()
        };
        if let Some(reply) = self.reply {
            let _ = reply.send(text);
        }
        None
    }
}

/// 控制通道：`access-dialog <标题> <副标题> <正文> <app_id> [允许文案] [拒绝文案]`。
///
/// 每段都百分号编码过；空字段写 `-`（`split_whitespace` 不会给出空串）。
pub fn is_command(line: &str) -> bool {
    line.trim_start().starts_with("access-dialog ")
        || line.trim() == "access-dialog"
        || is_cancel(line)
}

/// 前端 `Request.Close` 转过来的取消命令。
pub fn is_cancel(line: &str) -> bool {
    line.trim() == "access-cancel"
}

pub fn parse_request(line: &str) -> Option<Request> {
    let mut parts = line.split_whitespace();
    if parts.next()? != "access-dialog" {
        return None;
    }
    let field = |text: &str| -> String {
        if text == "-" {
            String::new()
        } else {
            crate::chooser::percent_decode(text)
        }
    };
    let title = field(parts.next().unwrap_or("-"));
    let subtitle = field(parts.next().unwrap_or("-"));
    let body = field(parts.next().unwrap_or("-"));
    let app_id = field(parts.next().unwrap_or("-"));
    let grant_label = field(parts.next().unwrap_or("-"));
    let deny_label = field(parts.next().unwrap_or("-"));
    let choices_field = field(parts.next().unwrap_or("-"));
    let choices = if choices_field.is_empty() {
        Vec::new()
    } else {
        serde_json::from_str(&choices_field).unwrap_or_else(|err| {
            eprintln!("[access] choices 解析失败：{err}");
            Vec::new()
        })
    };
    Some(Request {
        title,
        subtitle,
        body,
        app_id,
        grant_label,
        deny_label,
        choices,
    })
}

pub fn view(app: &App) -> Element<'_, Message> {
    let aqua = app.aqua;
    let Some(access) = &app.access else {
        return aqua_ui::gap(Length::Fill, Length::Fill);
    };
    let request = &access.request;

    let deny_text = if request.deny_label.is_empty() {
        crate::i18n::t("不允许", "Don't Allow").to_string()
    } else {
        request.deny_label.clone()
    };
    let grant_text = if request.grant_label.is_empty() {
        crate::i18n::t("允许", "Allow").to_string()
    } else {
        request.grant_label.clone()
    };

    let deny = mouse_area(
        container(label(deny_text, TextStyle::Body, aqua.palette.label)).padding(Padding {
            top: 7.0,
            right: 18.0,
            bottom: 7.0,
            left: 18.0,
        }),
    )
    .on_press(Message::AccessDeny);

    let grant = mouse_area(
        container(label(grant_text, TextStyle::Body, Color::WHITE)).padding(Padding {
            top: 7.0,
            right: 18.0,
            bottom: 7.0,
            left: 18.0,
        }),
    )
    .on_press(Message::AccessAllow);

    let mut lines = column![
        label(
            if request.title.is_empty() {
                crate::i18n::t("是否允许？", "Allow?")
            } else {
                request.title.as_str()
            },
            TextStyle::Title3,
            aqua.palette.label,
        ),
        aqua_ui::gap(0.0, 6.0),
    ];
    if !request.subtitle.is_empty() {
        lines = lines.push(label(
            request.subtitle.as_str(),
            TextStyle::Body,
            aqua.palette.label,
        ));
        lines = lines.push(aqua_ui::gap(0.0, 6.0));
    }
    if !request.body.is_empty() {
        lines = lines.push(label(
            request.body.as_str(),
            TextStyle::Body,
            aqua.palette.label_secondary,
        ));
    }
    if !request.app_id.is_empty() {
        lines = lines.push(aqua_ui::gap(0.0, 10.0));
        lines = lines.push(label(
            request.app_id.as_str(),
            TextStyle::Footnote,
            aqua.palette.label_tertiary,
        ));
    }
    for (index, choice) in request.choices.iter().enumerate() {
        lines = lines.push(aqua_ui::gap(0.0, 14.0));
        lines = lines.push(label(
            choice.label.as_str(),
            TextStyle::Body,
            aqua.palette.label,
        ));
        let mut chips = row![].spacing(6.0);
        for (option_id, option_label) in &choice.options {
            let selected = option_id == &choice.selected;
            let option_id = option_id.clone();
            let chip = mouse_area(
                container(label(
                    option_label.as_str(),
                    TextStyle::Footnote,
                    if selected {
                        Color::WHITE
                    } else {
                        aqua.palette.label
                    },
                ))
                .padding(Padding {
                    top: 5.0,
                    right: 12.0,
                    bottom: 5.0,
                    left: 12.0,
                })
                .style(move |_theme| container::Style {
                    background: Some(aqua_ui::glass::solid(if selected {
                        aqua.palette.accent
                    } else {
                        aqua.palette.fill_secondary
                    })),
                    border: aqua_ui::glass::rounded_corners(6.0, false),
                    ..container::Style::default()
                }),
            )
            .on_press(Message::AccessChoice(index, option_id));
            chips = chips.push(chip.el());
        }
        lines = lines.push(chips.el());
    }
    lines = lines.push(aqua_ui::gap(0.0, 20.0));
    lines = lines.push(
        row![
            aqua_ui::gap(Length::Fill, Length::Shrink),
            mouse_area(container(deny).style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
                border: aqua_ui::glass::rounded_corners(7.0, false),
                ..container::Style::default()
            }))
            .el(),
            mouse_area(container(grant).style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.accent)),
                border: aqua_ui::glass::rounded_corners(7.0, false),
                ..container::Style::default()
            }))
            .el(),
        ]
        .spacing(10.0)
        .align_y(Alignment::Center)
        .el(),
    );

    let card = container(lines.width(Length::Fixed(420.0)))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_an_encoded_dialog_request() {
        let request = parse_request(
            "access-dialog %E6%91%84%E5%83%8F%E5%A4%B4 - %E6%9F%90%E5%BA%94%E7%94%A8%E6%83%B3%E4%BD%BF%E7%94%A8%E6%91%84%E5%83%8F%E5%A4%B4 org.gnome.Cheese - -",
        )
        .expect("合法命令");
        assert_eq!(request.title, "摄像头");
        assert!(request.subtitle.is_empty());
        assert!(request.body.contains("摄像头"));
        assert_eq!(request.app_id, "org.gnome.Cheese");
        assert!(request.grant_label.is_empty());
    }

    #[test]
    fn parses_access_choices_and_echoes_the_selection() {
        let choices = r#"[{"id":"share","label":"共享内容","options":[["audio","音频"],["video","视频"]],"selected":"video"}]"#;
        let request = parse_request(&format!(
            "access-dialog %E5%B1%8F%E5%B9%95 - - org.example.App - - {choices}"
        ))
        .expect("合法命令");
        assert_eq!(request.choices.len(), 1);
        assert_eq!(request.choices[0].id, "share");
        assert_eq!(request.choices[0].selected, "video");

        let (tx, rx) = std::sync::mpsc::channel();
        let mut model = Model::open(request, Some(tx));
        model.request.choices[0].selected = "audio".to_string();
        model.answer(true);
        let answer = rx.recv().expect("回执");
        assert!(answer.starts_with("ok allow "));
        let selected: Vec<(String, String)> =
            serde_json::from_str(answer.trim_start_matches("ok allow ")).expect("JSON 回执");
        assert_eq!(selected, vec![("share".to_string(), "audio".to_string())]);
    }

    #[test]
    fn only_access_commands_are_routed() {
        assert!(is_command("access-dialog a b c d"));
        assert!(is_command("access-cancel"));
        assert!(!is_command("file-chooser open /"));
    }
}
