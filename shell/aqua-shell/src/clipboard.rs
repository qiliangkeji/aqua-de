//! 剪贴板历史浮层（W4 收尾）。
//!
//! 数据来自 `aqua-services::clipboard`（`cliphist` 的文本/图片历史，或服务层
//! 自己的兜底历史）。这里只做两件事：把条目画出来、点一条写回系统剪贴板。
//!
//! 位置和 Spotlight 一样挂顶部居中，但更窄（620 → 460）：这些条目是纯文本
//! 预览，宽了只是浪费横向视线。开合由 Edit 菜单的「剪贴板历史…」（⌃⌘V）触发，
//! 每次打开都让桥现查一遍——`cliphist list` 是子进程，不能一直在后台轮询。

use crate::i18n::t;
use aqua_theme::TextStyle;
use aqua_ui::glyph::{self, Sym};
use aqua_ui::{IntoElement, label};
use iced::widget::{column, container, mouse_area, row, text_input};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Message};

pub const WIDTH: f32 = 460.0;
/// 一条的高度
pub const ROW_H: f32 = 44.0;
/// 行间距（`list_window` 的 spacer 也按这个算）
const GAP: f32 = 1.0;
/// 历史列表最多显示的高度（超过就滚动，不再丢弃更早的条目）
pub const MAX_HEIGHT: f32 = 440.0;
/// 一条都没有时留的高度（放提示文案）
const MIN_LIST_H: f32 = 60.0;
/// 视口上下各多建几行：滚动时先建好，不至于先看见一片空白
const OVERSCAN: usize = 4;

pub fn view(app: &App) -> Element<'_, Message> {
    let aqua = app.aqua;
    let query = app.clipboard_query.to_lowercase();

    let clear = mouse_area(
        container(label(
            t("清除", "Clear"),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        ))
        .padding(Padding {
            top: 4.0,
            right: 8.0,
            bottom: 4.0,
            left: 8.0,
        }),
    )
    .on_press(Message::ClipboardClear);

    let header = row![
        label(
            t("剪贴板历史", "Clipboard History"),
            TextStyle::Headline,
            aqua.palette.label
        ),
        aqua_ui::gap(Length::Fill, Length::Shrink),
        clear,
    ]
    .align_y(Alignment::Center);

    let search = text_input(
        t("搜索历史与片段", "Search history and snippets"),
        &app.clipboard_query,
    )
    .on_input(Message::ClipboardQuery)
    .padding(Padding {
        top: 6.0,
        right: 10.0,
        bottom: 6.0,
        left: 10.0,
    })
    .size(13.0)
    .width(Length::Fill);

    // 固定片段优先：它们是用户主动留下的，搜索时也不该被历史淹没。
    // 片段固定画在滚动区**外面**：最多四条，钉住不滚，同时历史那边的
    // 可视窗口（`list_window`）就不用去猜片段区有多高了。
    let snippet_rows: Vec<Element<'_, Message>> = app
        .bridge
        .clipboard_snippets
        .iter()
        .enumerate()
        .filter(|(_, snippet)| {
            query.is_empty()
                || snippet.title.to_lowercase().contains(&query)
                || snippet.content.to_lowercase().contains(&query)
        })
        .take(4)
        .map(|(index, snippet)| {
            let remove = mouse_area(
                container(label("×", TextStyle::Body, aqua.palette.label_tertiary)).padding(
                    Padding {
                        top: 2.0,
                        right: 8.0,
                        bottom: 2.0,
                        left: 8.0,
                    },
                ),
            )
            .on_press(Message::ClipboardUnpin(index));

            let icon = snippet
                .image_path
                .as_deref()
                .filter(|path| std::path::Path::new(path).is_file())
                .map(|path| thumb_slot(path, aqua.palette.fill_tertiary))
                .unwrap_or_else(|| {
                    glyph::sym_sized(Sym::DOCUMENTS, 18.0, 18.0, aqua.palette.accent)
                });

            let clickable = mouse_area(
                row![
                    container(icon)
                        .width(Length::Fixed(24.0))
                        .height(Length::Fixed(24.0)),
                    aqua_ui::gap(Length::Fixed(10.0), Length::Fixed(0.0)),
                    column![
                        label(snippet.title.as_str(), TextStyle::Body, aqua.palette.label),
                        label(
                            preview(&snippet.content),
                            TextStyle::Footnote,
                            aqua.palette.label_secondary,
                        ),
                    ]
                    .spacing(1.0)
                    .width(Length::Fill),
                ]
                .width(Length::Fill)
                .align_y(Alignment::Center),
            )
            .on_press(Message::ClipboardPickSnippet(index));

            let cell = row![clickable, remove]
                .height(Length::Fixed(ROW_H))
                .padding(Padding {
                    top: 0.0,
                    right: 4.0,
                    bottom: 0.0,
                    left: 10.0,
                })
                .align_y(Alignment::Center);

            container(cell)
                .width(Length::Fill)
                .style(move |_theme| container::Style {
                    background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
                    border: iced::Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: 8.0.into(),
                    },
                    ..container::Style::default()
                })
                .el()
        })
        .collect();

    // 历史：先按搜索词过一遍**下标**（不建 widget），再按可视窗口建那几行。
    let visible: Vec<usize> = app
        .bridge
        .clipboard
        .iter()
        .enumerate()
        .filter(|(_, entry)| {
            query.is_empty()
                || entry.preview.to_lowercase().contains(&query)
                || (entry.is_image && query.contains("图"))
        })
        .map(|(index, _)| index)
        .collect();

    let body: Element<'_, Message> = if visible.is_empty() {
        container(label(
            if app.bridge.clipboard.is_empty() {
                t("还没有复制过东西", "Nothing copied yet")
            } else {
                t("没有匹配的条目", "No matching entries")
            },
            TextStyle::Callout,
            aqua.palette.label_tertiary,
        ))
        .padding(Padding {
            top: 16.0,
            right: 4.0,
            bottom: 16.0,
            left: 4.0,
        })
        .el()
    } else {
        let list_h = crate::list_window::content_height(visible.len(), ROW_H, GAP)
            .min(MAX_HEIGHT)
            .max(MIN_LIST_H);

        // 键盘选中的那一条必须在窗口里（否则按 ↓ 会选到看不见的行）
        let focus = visible
            .iter()
            .position(|index| *index == app.clipboard_hover.unwrap_or(app.clipboard_index));
        let window = crate::list_window::rows(
            visible.len(),
            ROW_H,
            GAP,
            list_h,
            app.clipboard_scroll,
            OVERSCAN,
            focus,
        );

        let mut built: Vec<Element<'_, Message>> = Vec::with_capacity(window.len());
        for position in window.start..window.end {
            let index = visible[position];
            let entry = &app.bridge.clipboard[index];
            built.push(history_row(app, index, entry));
        }

        // 上下空白包在 `container` 的 padding 里：`column` 的 spacing 会和
        // 兄弟节点之间的 `Space` 再叠一层间隙，用 padding 才能精确等于总高。
        let block = container(column(built).spacing(GAP))
            .padding(Padding {
                top: window.top,
                right: 0.0,
                bottom: window.bottom,
                left: 0.0,
            })
            .width(Length::Fill);

        iced::widget::scrollable(block)
            .height(Length::Fixed(list_h))
            .on_scroll(|scroll| Message::ClipboardScrolled(scroll.viewport.absolute_offset().y))
            .el()
    };

    let mut shell = column![
        header,
        aqua_ui::gap(0.0, 8.0),
        search,
        aqua_ui::gap(0.0, 6.0),
        hairline(app),
    ]
    .spacing(0.0);

    if !snippet_rows.is_empty() {
        shell = shell
            .push(label(
                crate::i18n::t("片段", "Snippets"),
                TextStyle::Caption,
                aqua.palette.label_secondary,
            ))
            .push(column(snippet_rows).spacing(GAP).el())
            .push(aqua_ui::gap(0.0, 6.0));
        if !visible.is_empty() {
            shell = shell.push(label(
                crate::i18n::t("历史", "History"),
                TextStyle::Caption,
                aqua.palette.label_secondary,
            ));
        }
    }
    shell = shell.push(body);

    container(shell)
        .width(Length::Fixed(WIDTH))
        .padding(Padding {
            top: 12.0,
            right: 12.0,
            bottom: 12.0,
            left: 14.0,
        })
        .style(move |_theme| {
            // 条目背后是任意窗口内容，用近不透明的玻璃（见 `glass::opaque_material`）
            aqua_ui::glass::opaque_material(
                aqua,
                aqua_theme::metrics::SPOTLIGHT_RADIUS,
                aqua_theme::Elevation::Window,
            )
        })
        .el()
}

/// 一条历史：图标 / 文本或图片占位 / 固定按钮。
fn history_row<'a>(
    app: &'a App,
    index: usize,
    entry: &'a aqua_bridge::ClipboardEntry,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    // 指针悬停优先，否则用键盘选中的那一条高亮
    let selected = index == app.clipboard_hover.unwrap_or(app.clipboard_index);

    let icon: Element<'a, Message> = match entry
        .image_path
        .as_deref()
        .filter(|path| std::path::Path::new(path).is_file())
    {
        Some(path) => thumb_slot(path, aqua.palette.fill_tertiary),
        None => {
            // 图片条目没有缩略图时给一个不同的占位，免得和文本混在一起
            let sym = if entry.is_image {
                Sym::GRID
            } else {
                Sym::DOCUMENTS
            };
            glyph::sym_sized(sym, 20.0, 20.0, aqua.palette.label_secondary)
        }
    };

    let text = if entry.is_image {
        t("图片", "Image").to_string()
    } else {
        preview(&entry.preview)
    };

    // 文本和图片都能固定：图片片段存缓存 PNG 的路径，点击时按图片复制。
    let pin: Element<'a, Message> = {
        let mark = if entry.pinned { "★" } else { "☆" };
        mouse_area(
            container(label(mark, TextStyle::Body, aqua.palette.label_secondary)).padding(
                Padding {
                    top: 2.0,
                    right: 7.0,
                    bottom: 2.0,
                    left: 7.0,
                },
            ),
        )
        .on_press(Message::ClipboardPin(index))
        .el()
    };

    let clickable = mouse_area(
        row![
            container(icon)
                .width(Length::Fixed(24.0))
                .height(Length::Fixed(24.0)),
            aqua_ui::gap(Length::Fixed(10.0), Length::Fixed(0.0)),
            container(label(text, TextStyle::Body, aqua.palette.label))
                .width(Length::Fill)
                .el(),
        ]
        .width(Length::Fill)
        .align_y(Alignment::Center),
    )
    .on_press(Message::ClipboardPick(index))
    .on_enter(Message::ClipboardHover(Some(index)))
    .on_exit(Message::ClipboardHover(None));

    let cell = row![clickable, pin]
        .height(Length::Fixed(ROW_H))
        .padding(Padding {
            top: 0.0,
            right: 4.0,
            bottom: 0.0,
            left: 10.0,
        })
        .align_y(Alignment::Center);

    container(cell)
        .width(Length::Fill)
        .style(move |_theme| container::Style {
            background: selected.then(|| aqua_ui::glass::solid(aqua.palette.fill_secondary)),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        })
        .el()
}

/// 24×24 的缩略图槽位。
///
/// 只用 `thumb_async`：命中内存/磁盘就直接画，没有就先画一块同尺寸底色
/// 并丢给后台线程（`assets` 的两条预取线程），解码完由
/// `Job::ThumbReady` 触发重画。以前这里每帧（每条图片条目）同步解码 48×48，
/// 历史里几十张图时打开面板会明显卡一下。
fn thumb_slot<'a>(path: &str, fill: Color) -> Element<'a, Message> {
    match crate::assets::thumb_async(path, 48, 48) {
        Some(handle) => iced::widget::image(handle)
            .width(24.0)
            .height(24.0)
            .el(),
        None => container(aqua_ui::gap(Length::Fill, Length::Fill))
            .width(Length::Fixed(24.0))
            .height(Length::Fixed(24.0))
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(fill)),
                border: iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 6.0.into(),
                },
                ..container::Style::default()
            })
            .el(),
    }
}

fn hairline(app: &App) -> Element<'_, Message> {
    let aqua = app.aqua;
    container(aqua_ui::gap(Length::Fill, Length::Fixed(1.0)))
        .width(Length::Fill)
        .height(Length::Fixed(1.0))
        .style(move |_theme| aqua_ui::glass::hairline(aqua))
        .el()
}

/// 一条预览：换行压成空格、超长截断加省略号。
///
/// 不截断会怎样：复制一整段代码，面板宽度被顶到几千像素（`Length::Fill`
/// 在可测宽里也会按内容撑），整块浮层飞出屏幕。
fn preview(text: &str) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = flat.chars();
    let head: String = chars.by_ref().take(58).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else if head.is_empty() {
        t("（空）", "(empty)").to_string()
    } else {
        head
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_flattens_newlines_and_truncates() {
        // 语言是一个全局量，别的测试可能把它切到英文；这里锁死中文再断言
        crate::i18n::set_lang(crate::i18n::Lang::Zh);
        assert_eq!(preview("a\nb\tc"), "a b c");
        assert_eq!(preview("   "), "（空）");

        let long = "x".repeat(120);
        let shown = preview(&long);
        assert!(shown.ends_with('…'));
        assert_eq!(shown.chars().count(), 59, "58 个字 + 省略号");
    }

    #[test]
    fn short_text_is_untouched() {
        assert_eq!(preview("hello"), "hello");
    }
}
