//! 暂存架。
//!
//! 服务层 `aqua-services::shelf` 早就搬进来了（`ShelfService`：加路径 / 移除 / 清空 /
//! 拷进系统剪贴板），但桥和外壳一直没有消费面，所以「暂存架」是个只有服务没有界面的模块。
//!
//! 这一版把它接起来：
//!
//! - 入料：Finder 右键 / 「文件」菜单的「添加到暂存架」；把文件拖到架子窗口
//!   上也会入架（`drop::apply` 走同一条 `AddToShelf`）；
//! - 拖出：还没有——架子里的卡片不能拖到访达/其他应用，只能拷贝后粘贴；
//! - 展示：一个内置窗口，网格列出文件 / 目录，带大小与图标；
//! - 出料：单条 / 全部拷进系统剪贴板（`text/uri-list` 等，由服务层负责），
//!   或在访达里定位；
//! - 数据：**只读投影 `app.bridge.shelf`**，外壳不再维护第二份列表。

use aqua_theme::TextStyle;
use aqua_ui::glyph::{self, Sym};
use aqua_ui::{IntoElement, label};
use iced::widget::{column, container, image, mouse_area, row, scrollable, stack, text_input};
use iced::{Alignment, Element, Length, Padding};

use crate::app::{App, Message};
use crate::i18n::t;

/// 每个卡片一行放几个。
const COLUMNS: usize = 4;

/// 一个暂存架窗口的本地状态（列表本身在 `app.bridge.shelf`）。
#[derive(Debug, Default)]
pub struct Model {
    /// 当前选中的卡片（下标落在 `app.bridge.shelf` 上）。
    pub selected: Option<usize>,
    /// 底部状态行：`(文案, 是不是错误)`。
    pub status: Option<(String, bool)>,
    pub sort: Sort,
    pub descending: bool,
    /// 按类型分组显示
    pub group: bool,
    /// 正在改名的卡片：`(下标, 输入框里的新名字)`
    pub renaming: Option<(usize, String)>,
    /// 正在快速预览的图片下标
    pub preview: Option<usize>,
}

/// 卡片排序方式。名称/大小/类型，可在工具栏里循环切换。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    #[default]
    Name,
    Size,
    Kind,
}

impl Sort {
    pub fn label(self) -> String {
        match self {
            Sort::Name => t("名称", "Name").to_string(),
            Sort::Size => t("大小", "Size").to_string(),
            Sort::Kind => t("类型", "Kind").to_string(),
        }
    }

    pub fn next(self) -> Self {
        match self {
            Sort::Name => Sort::Size,
            Sort::Size => Sort::Kind,
            Sort::Kind => Sort::Name,
        }
    }
}

/// 分组标题用的四类。文件夹放最前，图片其次，其余文档合并。
pub fn kind_of(entry: &aqua_bridge::ShelfEntry) -> u8 {
    if entry.is_dir {
        0
    } else if entry.is_image {
        1
    } else {
        2
    }
}

fn kind_title(kind: u8) -> String {
    match kind {
        0 => t("文件夹", "Folders").to_string(),
        1 => t("图片", "Images").to_string(),
        _ => t("文件", "Files").to_string(),
    }
}

impl Model {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn title(&self) -> String {
        t("暂存架", "Shelf").to_string()
    }

    /// 按当前排序返回原列表的下标。排序只影响展示，不动服务层顺序。
    pub fn order(&self, items: &[aqua_bridge::ShelfEntry]) -> Vec<usize> {
        let mut indices: Vec<usize> = (0..items.len()).collect();
        indices.sort_by(|left, right| {
            let a = &items[*left];
            let b = &items[*right];
            let ordering = match self.sort {
                Sort::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                Sort::Size => a.size_bytes.cmp(&b.size_bytes),
                Sort::Kind => kind_of(a)
                    .cmp(&kind_of(b))
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
            };
            if self.descending {
                ordering.reverse()
            } else {
                ordering
            }
        });
        indices
    }

    /// 分组模式下的 `(类型, 下标列表)`，顺序固定：文件夹 → 图片 → 文件。
    pub fn groups(&self, items: &[aqua_bridge::ShelfEntry]) -> Vec<(u8, Vec<usize>)> {
        let mut buckets: [Vec<usize>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for index in self.order(items) {
            buckets[kind_of(&items[index]) as usize].push(index);
        }
        buckets
            .into_iter()
            .enumerate()
            .filter(|(_, list)| !list.is_empty())
            .map(|(kind, list)| (kind as u8, list))
            .collect()
    }
}

/// 用户对暂存架做的事。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Msg {
    Select(usize),
    CopyOne(usize),
    Remove(usize),
    CopyAll,
    Clear,
    Reveal(usize),
    /// 轮换排序：名称 → 大小 → 类型
    CycleSort,
    ToggleDescending,
    ToggleGroup,
    /// 打开图片快速预览
    Preview(usize),
    ClosePreview,
    BeginRename(usize),
    RenameInput(String),
    RenameCommit,
    RenameCancel,
}

pub fn default_size() -> (f32, f32) {
    (720.0, 460.0)
}

/// 人类可读的大小（服务层只给了字节数）。
fn formatted_size(entry: &aqua_bridge::ShelfEntry) -> String {
    if entry.is_dir {
        return t("文件夹", "Folder").to_string();
    }
    let bytes = entry.size_bytes;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

fn elide(text: &str, max: usize) -> String {
    let mut out = String::new();
    for (count, ch) in text.chars().enumerate() {
        if count >= max {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

pub fn view<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let items = &app.bridge.shelf;

    let sort_label = format!("{} {}", t("排序", "Sort"), model.sort.label());
    let header = row![
        label(t("暂存架", "Shelf"), TextStyle::Title3, aqua.palette.label),
        label(
            format!("{}", items.len()),
            TextStyle::Caption,
            aqua.palette.label_tertiary
        ),
        aqua_ui::gap(Length::Fill, Length::Shrink),
        chip(app, sort_label, Message::Shelf(id, Msg::CycleSort)),
        chip(
            app,
            if model.descending { "↓" } else { "↑" }.to_string(),
            Message::Shelf(id, Msg::ToggleDescending)
        ),
        chip(
            app,
            if model.group {
                t("分组：开", "Groups: on")
            } else {
                t("分组：关", "Groups: off")
            }
            .to_string(),
            Message::Shelf(id, Msg::ToggleGroup)
        ),
        chip(
            app,
            t("全部拷贝", "Copy All").to_string(),
            Message::Shelf(id, Msg::CopyAll)
        ),
        chip(
            app,
            t("清空", "Clear").to_string(),
            Message::Shelf(id, Msg::Clear)
        ),
    ]
    .spacing(8.0)
    .align_y(Alignment::Center)
    .width(Length::Fill);

    let body: Element<'a, Message> = if items.is_empty() {
        empty_state(app)
    } else if model.group {
        grouped_grid(app, model, id, items)
    } else {
        grid(app, model, id, items, model.order(items))
    };

    let mut children = vec![
        container(header)
            .width(Length::Fill)
            .padding(Padding {
                top: 12.0,
                right: 14.0,
                bottom: 10.0,
                left: 16.0,
            })
            .el(),
        container(body)
            .width(Length::Fill)
            .height(Length::Fill)
            .el(),
    ];

    if let Some((text, error)) = &model.status {
        children.push(
            container(label(
                text.as_str(),
                TextStyle::Footnote,
                if *error {
                    aqua.palette.red
                } else {
                    aqua.palette.label_secondary
                },
            ))
            .width(Length::Fill)
            .padding(Padding {
                top: 6.0,
                right: 14.0,
                bottom: 8.0,
                left: 16.0,
            })
            .el(),
        );
    }

    let content: Element<'a, Message> = column(children)
        .width(Length::Fill)
        .height(Length::Fill)
        .el();

    // 图片快速预览：铺满整窗，只压住界面不新开窗口；Esc/关闭按钮退出。
    if let Some(index) = model.preview
        && let Some(entry) = items.get(index)
    {
        return stack![content, preview_overlay(app, id, entry)]
            .width(Length::Fill)
            .height(Length::Fill)
            .el();
    }

    content
}

fn preview_overlay<'a>(
    app: &'a App,
    id: u64,
    entry: &'a aqua_bridge::ShelfEntry,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let head = row![
        label(elide(&entry.name, 48), TextStyle::Body, aqua.palette.label),
        aqua_ui::gap(Length::Fill, Length::Shrink),
        chip(
            app,
            t("关闭", "Close").to_string(),
            Message::Shelf(id, Msg::ClosePreview)
        ),
    ]
    .spacing(8.0)
    .align_y(Alignment::Center)
    .width(Length::Fill);

    container(
        column![
            head,
            image(image::Handle::from_path(&entry.path))
                .width(Length::Fill)
                .height(Length::Fill)
                .content_fit(iced::ContentFit::Contain),
        ]
        .spacing(10.0),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .padding(16.0)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(iced::Color::from_rgba(
            0.047, 0.047, 0.055, 0.96,
        ))),
        ..container::Style::default()
    })
    .el()
}

fn empty_state<'a>(app: &'a App) -> Element<'a, Message> {
    let aqua = app.aqua;
    container(
        column![
            glyph::sym_sized(Sym::TAG, 44.0, 44.0, aqua.palette.label_tertiary),
            label(
                t("暂存架是空的", "The shelf is empty"),
                TextStyle::Body,
                aqua.palette.label_secondary
            ),
            label(
                t(
                    "在访达里右键文件，选择「添加到暂存架」",
                    "Right-click a file in Finder and choose “Add to Shelf”"
                ),
                TextStyle::Footnote,
                aqua.palette.label_tertiary
            ),
        ]
        .spacing(8.0)
        .align_x(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .el()
}

fn rows_of<'a>(
    app: &'a App,
    model: &'a Model,
    id: u64,
    items: &'a [aqua_bridge::ShelfEntry],
    order: &[usize],
) -> Vec<Element<'a, Message>> {
    let mut rows: Vec<Element<'a, Message>> = Vec::with_capacity(order.len() / COLUMNS + 1);
    for chunk in order.chunks(COLUMNS) {
        let mut cells: Vec<Element<'a, Message>> = Vec::with_capacity(chunk.len());
        for index in chunk {
            cells.push(card(app, model, id, *index, &items[*index]));
        }
        rows.push(row(cells).spacing(10.0).el());
    }
    rows
}

fn grid<'a>(
    app: &'a App,
    model: &'a Model,
    id: u64,
    items: &'a [aqua_bridge::ShelfEntry],
    order: Vec<usize>,
) -> Element<'a, Message> {
    let block = column(rows_of(app, model, id, items, &order))
        .spacing(10.0)
        .padding(Padding {
            top: 4.0,
            right: 14.0,
            bottom: 14.0,
            left: 16.0,
        })
        .width(Length::Fill);

    scrollable(block).height(Length::Fill).el()
}

/// 分组视图：先按类型分节，节内仍按当前排序。
fn grouped_grid<'a>(
    app: &'a App,
    model: &'a Model,
    id: u64,
    items: &'a [aqua_bridge::ShelfEntry],
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let mut blocks: Vec<Element<'a, Message>> = Vec::new();
    for (kind, order) in model.groups(items) {
        blocks.push(
            row![
                label(
                    kind_title(kind),
                    TextStyle::Caption,
                    aqua.palette.label_secondary
                ),
                label(
                    format!("{}", order.len()),
                    TextStyle::Footnote,
                    aqua.palette.label_tertiary
                ),
            ]
            .spacing(6.0)
            .align_y(Alignment::Center)
            .el(),
        );
        for row_element in rows_of(app, model, id, items, &order) {
            blocks.push(row_element);
        }
    }

    scrollable(
        column(blocks)
            .spacing(10.0)
            .padding(Padding {
                top: 4.0,
                right: 14.0,
                bottom: 14.0,
                left: 16.0,
            })
            .width(Length::Fill),
    )
    .height(Length::Fill)
    .el()
}

fn card<'a>(
    app: &'a App,
    model: &'a Model,
    id: u64,
    index: usize,
    entry: &'a aqua_bridge::ShelfEntry,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let selected = model.selected == Some(index);

    let icon = if entry.is_dir {
        glyph::sym_sized(Sym::FOLDER, 30.0, 34.0, aqua.palette.accent)
    } else if entry.is_image {
        glyph::sym_sized(Sym::GRID, 30.0, 34.0, aqua.palette.label_secondary)
    } else {
        glyph::sym_sized(Sym::DOCUMENTS, 30.0, 34.0, aqua.palette.label_secondary)
    };

    let mut action_items: Vec<Element<'a, Message>> = vec![mini(
        app,
        t("拷贝", "Copy"),
        Message::Shelf(id, Msg::CopyOne(index)),
    )];
    if entry.is_image {
        action_items.push(mini(
            app,
            t("预览", "Preview"),
            Message::Shelf(id, Msg::Preview(index)),
        ));
    }
    action_items.push(mini(
        app,
        t("改名", "Rename"),
        Message::Shelf(id, Msg::BeginRename(index)),
    ));
    action_items.push(mini(
        app,
        t("移除", "Remove"),
        Message::Shelf(id, Msg::Remove(index)),
    ));
    let actions = row(action_items).spacing(5.0).align_y(Alignment::Center);

    let name_color = if selected {
        aqua.palette.label_on_accent
    } else {
        aqua.palette.label
    };
    let renaming = model
        .renaming
        .as_ref()
        .filter(|(renaming_index, _)| *renaming_index == index);
    let name_element: Element<'a, Message> = if let Some((_, draft)) = renaming {
        text_input("", draft)
            .on_input(move |text| Message::Shelf(id, Msg::RenameInput(text)))
            .on_submit(Message::Shelf(id, Msg::RenameCommit))
            .size(12.0)
            .padding(4.0)
            .id(format!("shelf-rename-{id}-{index}"))
            .width(Length::Fill)
            .el()
    } else {
        label(elide(&entry.name, 16), TextStyle::Caption, name_color).el()
    };

    let body = column![
        icon,
        name_element,
        label(
            formatted_size(entry),
            TextStyle::Footnote,
            if selected {
                aqua.palette.label_on_accent
            } else {
                aqua.palette.label_tertiary
            },
        ),
        actions,
    ]
    .spacing(4.0)
    .align_x(Alignment::Center);

    let cell = container(body)
        .width(Length::Fill)
        .height(Length::Fixed(118.0))
        .padding(Padding {
            top: 12.0,
            right: 8.0,
            bottom: 8.0,
            left: 8.0,
        })
        .align_x(Alignment::Center)
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(if selected {
                aqua.palette.selection
            } else {
                aqua.palette.fill_tertiary
            })),
            border: aqua_ui::glass::rounded_corners(10.0, false),
            ..container::Style::default()
        });

    mouse_area(cell)
        .on_press(Message::Shelf(id, Msg::Select(index)))
        .on_double_click(Message::Shelf(id, Msg::Reveal(index)))
        .el()
}

fn chip<'a>(app: &'a App, text: String, message: Message) -> Element<'a, Message> {
    let aqua = app.aqua;
    mouse_area(
        container(label(text, TextStyle::Footnote, aqua.palette.label))
            .padding(Padding {
                top: 4.0,
                right: 10.0,
                bottom: 4.0,
                left: 10.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
                border: aqua_ui::glass::rounded_corners(7.0, false),
                ..container::Style::default()
            }),
    )
    .on_press(message)
    .el()
}

fn mini<'a>(app: &'a App, text: &'a str, message: Message) -> Element<'a, Message> {
    let aqua = app.aqua;
    mouse_area(label(text, TextStyle::Footnote, aqua.palette.accent))
        .on_press(message)
        .interaction(iced::mouse::Interaction::Pointer)
        .el()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_human_readable() {
        let mut entry = aqua_bridge::ShelfEntry {
            size_bytes: 900,
            ..Default::default()
        };
        assert_eq!(formatted_size(&entry), "900 B");

        entry.size_bytes = 2048;
        assert_eq!(formatted_size(&entry), "2.0 KB");

        entry.size_bytes = 3 * 1024 * 1024;
        assert_eq!(formatted_size(&entry), "3.0 MB");

        entry.size_bytes = 2 * 1024 * 1024 * 1024;
        assert_eq!(formatted_size(&entry), "2.0 GB");

        entry.is_dir = true;
        assert_eq!(formatted_size(&entry), t("文件夹", "Folder"));
    }

    #[test]
    fn long_names_are_elided() {
        assert_eq!(elide("short.txt", 16), "short.txt");
        assert_eq!(elide("a-very-long-file-name.txt", 8), "a-very-l…");
    }

    fn entry(name: &str, size: u64, is_dir: bool, is_image: bool) -> aqua_bridge::ShelfEntry {
        aqua_bridge::ShelfEntry {
            id: name.to_string(),
            path: format!("/tmp/{name}"),
            name: name.to_string(),
            size_bytes: size,
            is_dir,
            is_image,
        }
    }

    #[test]
    fn cards_sort_by_name_size_and_kind() {
        let items = vec![
            entry("beta.txt", 300, false, false),
            entry("alpha.txt", 100, false, false),
            entry("folder", 0, true, false),
        ];

        let mut model = Model::new();
        assert_eq!(model.order(&items), vec![1, 0, 2], "按名称排");

        model.sort = Sort::Size;
        assert_eq!(model.order(&items), vec![2, 1, 0], "按大小排");

        model.descending = true;
        assert_eq!(model.order(&items), vec![0, 1, 2], "倒序要真的翻过来");
    }

    #[test]
    fn grouping_keeps_folders_then_images_then_files() {
        let items = vec![
            entry("note.md", 10, false, false),
            entry("photo.png", 20, false, true),
            entry("work", 0, true, false),
            entry("readme.txt", 5, false, false),
        ];
        let model = Model::new();
        let groups = model.groups(&items);
        assert_eq!(
            groups.iter().map(|(kind, _)| *kind).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
        assert_eq!(groups[0].1, vec![2]);
        assert_eq!(groups[1].1, vec![1]);
        assert_eq!(groups[2].1, vec![0, 3]);
    }
}
