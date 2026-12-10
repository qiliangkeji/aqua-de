//! 概览（Mission Control）打开时贴在屏幕底部的工作区导航条。
//!
//! 以前概览一开，外壳只会把 Dock 收起来，工作区与窗口由 niri 自己画——
//! 外壳既不知道有几个工作区、也没法点一下切过去。
//! 这条玻璃条把 niri 的工作区快照投影出来：序号 + 窗口数，当前区高亮，
//! 有一个工作区在要焦点时显示橙点，点一下就是 `FocusWorkspace`。
//!
//! 它只在概览打开时进场景（见 `surfaces::scene`），平时不占位、不吃输入。

use aqua_theme::{Elevation, TextStyle};
use aqua_ui::{IntoElement, label};
use iced::widget::{column, container, mouse_area, row};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Message};

/// 整条玻璃条的高度（内容 32 + 上下各 6 的内边距）
pub const HEIGHT: f32 = 44.0;
/// 单个工作区胶囊的宽 / 高
pub const PILL_W: f32 = 56.0;
pub const PILL_H: f32 = 32.0;
/// 胶囊间距
const GAP: f32 = 6.0;
/// 玻璃条左右内边距
const PAD: f32 = 8.0;
/// 最多画几个：niri 默认 9 个工作区，10 个足够，再多会占满整条屏。
const MAX: usize = 10;

/// 这一帧要画几个工作区。
///
/// `aqua-minimized` 是黄灯收窗口用的隐藏区，不在导航条上占位，
/// 否则用户会看到多出来的一格、⌘1..9 的编号也像错了一位。
pub fn shown(app: &App) -> usize {
    app.niri
        .workspaces
        .iter()
        .filter(|workspace| !workspace.is_aqua_minimized())
        .count()
        .min(MAX)
}

/// 可见工作区 + 它们的**可见序号**（1 基）。
///
/// 序号不能直接用 niri 的 `idx`：隐藏区插在中间时物理号会跳号，
/// 而 `FocusWorkspace` 的 `Index` 在 niri 侧也是按可见序号算的。
fn visible(app: &App) -> impl Iterator<Item = (u8, &aqua_niri::Workspace)> + '_ {
    app.niri
        .workspaces
        .iter()
        .filter(|workspace| !workspace.is_aqua_minimized())
        .enumerate()
        .map(|(index, workspace)| (index as u8 + 1, workspace))
        .take(MAX)
}

/// 表面宽度：工作区越多越宽，居中摆放。
pub fn surface_width(app: &App) -> f32 {
    let count = shown(app) as f32;
    PAD * 2.0 + count * PILL_W + (count - 1.0).max(0.0) * GAP
}

fn window_count(app: &App, workspace: &aqua_niri::Workspace) -> usize {
    let real = app
        .niri
        .windows
        .iter()
        .filter(|window| window.workspace_id == Some(workspace.id))
        .count();
    // 内置窗口也属于工作区（见 `surfaces::window_visible`）：不在缩略图里
    // 至少要在导航条的数字上算进去，否则「访达开着，这一格却是 0」。
    let builtin = app
        .windows
        .iter()
        .filter(|model| model.workspace == workspace.id && !model.minimized)
        .count();
    real + builtin
}

pub fn view(app: &App) -> Element<'_, Message> {
    let aqua = app.aqua;

    let mut cells: Vec<Element<'_, Message>> = Vec::with_capacity(shown(app) * 2);
    for (rank, workspace) in visible(app) {
        if rank > 1 {
            cells.push(aqua_ui::gap(Length::Fixed(GAP), Length::Fixed(0.0)));
        }

        let focused = workspace.focused;
        let count = window_count(app, workspace);
        let detail = if count == 0 {
            String::from("—")
        } else {
            format!("{count}")
        };

        let body = column![
            label(
                format!("{rank}"),
                TextStyle::BodyEmphasized,
                if focused {
                    aqua.palette.label_on_accent
                } else {
                    aqua.palette.label
                },
            ),
            label(
                detail,
                TextStyle::Footnote,
                if focused {
                    aqua.palette.label_on_accent.scale_alpha(0.78)
                } else {
                    aqua.palette.label_secondary
                },
            ),
        ]
        .spacing(1.0)
        .align_x(Alignment::Center);

        let pill = container(body)
            .width(Length::Fixed(PILL_W))
            .height(Length::Fixed(PILL_H))
            .center(Length::Fixed(PILL_W))
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(if focused {
                    aqua.palette.accent
                } else {
                    aqua.palette.fill_secondary
                })),
                border: iced::Border {
                    color: if workspace.urgent {
                        aqua.palette.accent
                    } else {
                        Color::TRANSPARENT
                    },
                    width: if workspace.urgent { 1.5 } else { 0.0 },
                    radius: 10.0.into(),
                },
                ..container::Style::default()
            });

        cells.push(
            mouse_area(pill)
                .on_press(Message::WorkspacePress(rank))
                .el(),
        );
    }

    container(row(cells).align_y(Alignment::Center))
        .width(Length::Fixed(surface_width(app)))
        .height(Length::Fixed(HEIGHT))
        .padding(Padding {
            top: 6.0,
            right: PAD,
            bottom: 6.0,
            left: PAD,
        })
        .style(move |_theme| aqua_ui::glass::material(aqua, 16.0, Elevation::Menu))
        .el()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace(idx: u8, windows: usize, focused: bool) -> (aqua_niri::Workspace, Vec<u64>) {
        let workspace = aqua_niri::Workspace {
            id: u64::from(idx) + 1,
            idx,
            name: None,
            output: None,
            urgent: false,
            active: true,
            focused,
            active_window: None,
        };
        (workspace, (0..windows as u64).collect())
    }

    #[test]
    fn width_grows_with_the_number_of_workspaces() {
        let mut app = App::new(false, false, false);
        assert_eq!(surface_width(&app), PAD * 2.0, "没有工作区时只剩内边距");

        let (first, _) = workspace(0, 0, true);
        app.niri.workspaces = vec![first];
        let one = surface_width(&app);
        assert!((one - (PAD * 2.0 + PILL_W)).abs() < 0.01);

        let (second, _) = workspace(1, 0, false);
        app.niri.workspaces.push(second);
        let two = surface_width(&app);
        assert!((two - (PAD * 2.0 + PILL_W * 2.0 + GAP)).abs() < 0.01);
    }

    /// 窗口计数只看 niri 快照；不属于任何工作区的窗口不能算进来。
    #[test]
    fn window_counts_follow_the_niri_snapshot() {
        let mut app = App::new(false, false, false);
        let (first, _) = workspace(0, 2, true);
        app.niri.workspaces = vec![first.clone()];
        let window = |id: u64, workspace_id: Option<u64>| aqua_niri::ForeignWindow {
            id,
            title: format!("w{id}"),
            app_id: "foot".into(),
            pid: Some(1),
            focused: false,
            workspace_id,
            minimized: false,
            urgent: false,
            floating: true,
            layout: Default::default(),
        };
        app.niri.windows = vec![
            window(1, Some(first.id)),
            window(2, Some(first.id)),
            window(3, None),
        ];

        assert_eq!(window_count(&app, &first), 2);
    }

    #[test]
    fn only_ten_workspaces_are_shown() {
        let mut app = App::new(false, false, false);
        app.niri.workspaces = (0..14).map(|idx| workspace(idx, 0, idx == 0).0).collect();
        assert_eq!(shown(&app), MAX);
    }

    /// 黄灯的最小化区不能出现在导航条上，序号也要连续（1..N）。
    #[test]
    fn minimized_workspace_is_hidden_and_numbering_stays_contiguous() {
        let mut app = App::new(false, false, false);
        let (first, _) = workspace(1, 0, true);
        let (second, _) = workspace(2, 0, false);
        let (mut hidden, _) = workspace(3, 0, false);
        hidden.name = Some("aqua-minimized".to_string());

        app.niri.workspaces = vec![first, second, hidden];
        assert_eq!(shown(&app), 2, "最小化区不占格");
        let ranks: Vec<u8> = visible(&app).map(|(rank, _)| rank).collect();
        assert_eq!(ranks, vec![1, 2], "可见工作区仍从 1 连续编号");
    }
}
