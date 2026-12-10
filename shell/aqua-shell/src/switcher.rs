//! ⌘Tab 应用切换器 / ⌘` 同应用窗口循环（27.1）。
//!
//! macOS 的两条切换：
//!
//! - 按住 ⌘ 连按 Tab：在**应用**之间轮换，松手切过去；
//! - 按住 ⌘ 连按 `：在**当前应用的窗口**之间轮换。
//!
//! 外壳能直接切的有两批窗口：自己画的内置窗口（`App::windows`）和 niri 管的
//! 真实窗口（`App::niri.windows`）。两批 id 各自成域、还会撞号，所以这里用
//! [`Target`] 把来源带在身上，提交时再分派（内置走 `raise`，真实走
//! `focus_real_window`），不靠「先查内置、查不到当真实」的撞号兜底。
//!
//! 顺带补上一条真实窗口之间「上一个窗口」的全局能力：niri 侧
//! `Mod+Tab` 直接绑 `focus-window-previous`（见 `niri-config/config.kdl`），
//! 外壳没拿到焦点时也能用。

use aqua_theme::TextStyle;
use aqua_ui::IntoElement;
use aqua_ui::label;
use iced::widget::{column, container, image, mouse_area, row};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Message};

/// 切换目标：两套窗口 id 不能混着用。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// 外壳自己画的内置窗口
    Builtin(u64),
    /// niri 里的真实窗口（GTK / Qt / foot）
    Foreign(u64),
}

/// 切换器里的一格。
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub target: Target,
    /// 应用 key（内置是 `dock` 的 key，真实是 `app_id`），图标与合并都按它
    pub app: String,
    /// 显示名（应用名）
    pub name: String,
    /// 窗口标题（⌘` 模式显示，⌘Tab 模式做副标题）
    pub title: String,
}

/// 切换器状态。`index == None` 就是没打开。
#[derive(Debug, Default, Clone)]
pub struct State {
    pub entries: Vec<Entry>,
    pub index: Option<usize>,
}

impl State {
    pub fn is_open(&self) -> bool {
        self.index.is_some()
    }

    /// 打开并预选「上一个」。macOS 第一次 Tab 落在上一个应用上，
    /// 所以有多项时从 1 开始（0 是当前应用）。
    pub fn begin(&mut self, entries: Vec<Entry>) -> bool {
        self.entries = entries;
        if self.entries.is_empty() {
            self.index = None;
            return false;
        }
        self.index = Some(usize::from(self.entries.len() > 1));
        true
    }

    /// 再按一次 Tab（`backwards` = Shift+Tab）。
    pub fn step(&mut self, backwards: bool) {
        let (Some(index), len) = (self.index, self.entries.len()) else {
            return;
        };
        if len == 0 {
            return;
        }
        self.index = Some(if backwards {
            (index + len - 1) % len
        } else {
            (index + 1) % len
        });
    }

    pub fn current(&self) -> Option<&Entry> {
        let index = self.index?;
        self.entries
            .get(index.min(self.entries.len().saturating_sub(1)))
    }

    /// 收起并返回要高亮切换到的条目。
    pub fn close(&mut self) -> Option<Entry> {
        let entry = self.current().cloned();
        self.index = None;
        self.entries.clear();
        entry
    }

    /// Esc：收起且不切。
    pub fn cancel(&mut self) {
        self.index = None;
        self.entries.clear();
    }

    /// 点某一格：直接切到它。
    pub fn pick(&mut self, index: usize) -> Option<Entry> {
        if index < self.entries.len() {
            self.index = Some(index);
        }
        self.close()
    }
}

/// ⌘Tab 模式：同一个应用只留一格（已经按前台顺序排好，留第一格）。
pub fn dedupe_by_app(entries: Vec<Entry>) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::with_capacity(entries.len());
    for entry in entries {
        if out.iter().any(|kept| kept.app == entry.app) {
            continue;
        }
        out.push(entry);
    }
    out
}

/// 画切换器；没打开时返回 `None`（合成层不用加空层）。
pub fn view(app: &App) -> Option<Element<'_, Message>> {
    let state = &app.switcher;
    let selected = state.index?;
    if state.entries.is_empty() {
        return None;
    }

    let dark = app.aqua.is_dark();
    let name_color = if dark {
        Color::WHITE
    } else {
        Color::from_rgb(0.1, 0.1, 0.12)
    };
    let hint_color = if dark {
        Color::from_rgba(1.0, 1.0, 1.0, 0.6)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.55)
    };

    let mut tiles: Vec<Element<'_, Message>> = Vec::with_capacity(state.entries.len());
    for (index, entry) in state.entries.iter().enumerate() {
        let active = index == selected;
        let icon = image(crate::dock::icon_handle(&entry.app))
            .width(Length::Fixed(56.0))
            .height(Length::Fixed(56.0));

        let mut cell = column![
            icon,
            label(entry.name.clone(), TextStyle::Caption, name_color),
        ]
        .spacing(6.0)
        .align_x(Alignment::Center);

        // 当前这一格显示窗口标题，⌘` 时才能分清同名窗口。
        if active {
            cell = cell.push(label(
                truncate(&entry.title, 22),
                TextStyle::Caption,
                hint_color,
            ));
        }

        let tile = container(cell)
            .width(Length::Fixed(108.0))
            .padding(Padding {
                top: 10.0,
                right: 6.0,
                bottom: 10.0,
                left: 6.0,
            })
            .style(move |_theme| container::Style {
                background: Some(iced::Background::Color(if active {
                    if dark {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.22)
                    } else {
                        Color::from_rgba(0.0, 0.0, 0.0, 0.08)
                    }
                } else {
                    Color::TRANSPARENT
                })),
                border: iced::Border {
                    color: if active {
                        app.aqua.palette.accent
                    } else {
                        Color::TRANSPARENT
                    },
                    width: 2.0,
                    radius: 14.0.into(),
                },
                ..container::Style::default()
            });

        tiles.push(mouse_area(tile).on_press(Message::SwitchPick(index)).el());
    }

    let row = row(tiles).spacing(10.0).align_y(Alignment::Center);
    let panel = container(row)
        .padding(Padding {
            top: 16.0,
            right: 18.0,
            bottom: 16.0,
            left: 18.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(if dark {
                Color::from_rgba(0.08, 0.09, 0.12, 0.94)
            } else {
                Color::from_rgba(0.97, 0.97, 0.98, 0.96)
            })),
            border: iced::Border {
                color: if dark {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.16)
                } else {
                    Color::from_rgba(0.0, 0.0, 0.0, 0.10)
                },
                width: 1.0,
                radius: 20.0.into(),
            },
            shadow: iced::Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, 0.35),
                offset: iced::Vector::new(0.0, 10.0),
                blur_radius: 28.0,
            },
            ..container::Style::default()
        });

    Some(
        container(panel)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .el(),
    )
}

fn truncate(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(app: &str, id: u64) -> Entry {
        Entry {
            target: Target::Builtin(id),
            app: app.to_string(),
            name: app.to_string(),
            title: format!("{app} {id}"),
        }
    }

    #[test]
    fn first_tab_skips_the_current_app() {
        let mut state = State::default();
        assert!(state.begin(vec![entry("finder", 1), entry("notes", 2)]));
        assert_eq!(state.current().unwrap().app, "notes");
        state.step(false);
        assert_eq!(state.current().unwrap().app, "finder");
        state.step(false);
        assert_eq!(state.current().unwrap().app, "notes");
        state.step(true);
        assert_eq!(state.current().unwrap().app, "finder");
    }

    #[test]
    fn single_app_is_selected_immediately() {
        let mut state = State::default();
        state.begin(vec![entry("finder", 1)]);
        assert_eq!(state.current().unwrap().app, "finder");
    }

    #[test]
    fn dedupe_keeps_frontmost_window_per_app() {
        let entries = vec![entry("finder", 3), entry("finder", 2), entry("notes", 1)];
        let apps = dedupe_by_app(entries);
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].target, Target::Builtin(3));
    }

    #[test]
    fn closing_reports_target_and_clears() {
        let mut state = State::default();
        state.begin(vec![entry("finder", 1), entry("notes", 2)]);
        let picked = state.close().unwrap();
        assert_eq!(picked.target, Target::Builtin(2));
        assert!(!state.is_open());

        state.begin(vec![entry("finder", 1), entry("notes", 2)]);
        state.cancel();
        assert!(!state.is_open());
    }
}
