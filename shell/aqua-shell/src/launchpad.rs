//! 启动台（Launchpad）与「强制退出」共用的全屏面板。
//!
//! macOS 的启动台是「铺满屏幕的应用网格 + 顶部搜索 + 分页圆点」，图标还能
//! 拖拽排序、拖到另一个图标上合成文件夹。布局存在
//! `$XDG_CONFIG_HOME/aqua-de/launchpad.conf`（Windows 是 `%APPDATA%\AquaDE\`），
//! 一行一个 `app=` 或 `folder=名字:应用1,应用2`，手改也能读。
//!
//! 强制退出复用同一块面板，只列正在运行的应用（见 `App::launchpad_items`）。

use aqua_theme::TextStyle;
use aqua_ui::glyph::{self, Sym};
use aqua_ui::icons::{self, Glyph};
use aqua_ui::label;
use iced::widget::{Space, column, container, image, mouse_area, row, text_input};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Message, view_h, view_w};
use crate::dock;
use aqua_ui::IntoElement;

/// 搜索框的 widget id（打开启动台时外壳把焦点放进来）
pub fn input_id() -> iced::widget::Id {
    iced::widget::Id::new("aqua.launchpad.input")
}

/// 每行几个应用（macOS 在 16:9 桌面上是 7 列）。
pub(crate) const COLUMNS: usize = 7;

/// 一页摆几行。macOS 是 7×3，超过就横向翻页。
const ROWS: usize = 3;

/// 一页最多几个条目（应用或文件夹）。
pub const PAGE_SIZE: usize = COLUMNS * ROWS;

/// 格子尺寸：图标 86 的底 + 8 间距 + 16 行高的名字。
const CELL_W: f32 = 112.0;
const CELL_H: f32 = 110.0;
const ICON_SIZE: f32 = 86.0;
const GAP_X: f32 = 38.0;
const ROW_GAP: f32 = 28.0;

/// 第一行格子顶部到面板顶部的距离。
///
/// 54（顶部留白）+ 32（标题行高）+ 18 + 38（搜索框）+ 28；和 `view` 里的
/// 间距是同一套数字，拖放命中测试靠它把指针换算成格子。
const GRID_TOP: f32 = 170.0;

// ─────────────────────────────────────────────────────────────────────────────
// 布局模型与持久化
// ─────────────────────────────────────────────────────────────────────────────

/// 启动台里的一个条目：应用，或者用户拖出来的文件夹。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    App(&'static str),
    Folder(Folder),
}

/// 用户拖出来的文件夹：名字 + 里面的应用（按加入顺序）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub name: String,
    pub apps: Vec<&'static str>,
}

/// 启动台布局：条目顺序就是网格顺序，21 个一页。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Layout {
    pub entries: Vec<Entry>,
    /// 被「从启动台移除」藏起来的应用。还在配置里留一行，重装 / 升级后
    /// 不会自己冒回来；「恢复」只需要把它从这张表里拿掉。
    pub hidden: Vec<&'static str>,
}

impl Layout {
    /// 按可用应用生成默认布局（Dock 顺序 + 不在 Dock 上的内置应用）。
    pub fn default_for(available: &[&'static str]) -> Self {
        Self {
            entries: available.iter().map(|key| Entry::App(key)).collect(),
            hidden: Vec::new(),
        }
    }

    /// 用当前可用的应用清理布局：丢掉未知 / 重复的应用，空文件夹不保留，
    /// 新版本新增而配置里没有的应用补在末尾。
    ///
    /// 每次画启动台都会跑一遍，所以用户手改配置删掉几行也不会把界面弄坏。
    pub fn sanitize(&mut self, available: &[&'static str]) {
        self.hidden.retain(|key| available.contains(key));
        let hidden = self.hidden.clone();
        let mut seen: Vec<&'static str> = Vec::new();
        let mut clean: Vec<Entry> = Vec::new();

        for entry in self.entries.drain(..) {
            match entry {
                Entry::App(key) => {
                    if available.contains(&key) && !seen.contains(&key) && !hidden.contains(&key) {
                        seen.push(key);
                        clean.push(Entry::App(key));
                    }
                }
                Entry::Folder(folder) => {
                    let apps: Vec<&'static str> = folder
                        .apps
                        .into_iter()
                        .filter(|key| {
                            available.contains(key) && !seen.contains(key) && !hidden.contains(key)
                        })
                        .collect();
                    seen.extend(apps.iter().copied());
                    if !apps.is_empty() {
                        clean.push(Entry::Folder(Folder {
                            name: folder.name,
                            apps,
                        }));
                    }
                }
            }
        }

        for key in available {
            if !seen.contains(key) && !hidden.contains(key) {
                clean.push(Entry::App(*key));
            }
        }

        self.entries = clean;
    }

    /// 从启动台移除一个应用（不删文件，只从网格里藏起来）。
    ///
    /// 文件夹里最后一项被藏掉时，文件夹本身也一起消失。
    pub fn hide(&mut self, key: &'static str) -> bool {
        let before = self.entries.len();
        self.entries.retain_mut(|entry| match entry {
            Entry::App(app) => *app != key,
            Entry::Folder(folder) => {
                folder.apps.retain(|app| *app != key);
                !folder.apps.is_empty()
            }
        });
        if !self.hidden.contains(&key) {
            self.hidden.push(key);
        }
        before != self.entries.len()
    }

    /// 把被藏起来的应用全部放回网格末尾（「恢复全部」）。
    pub fn restore_hidden(&mut self) -> bool {
        if self.hidden.is_empty() {
            return false;
        }
        for key in self.hidden.drain(..) {
            self.entries.push(Entry::App(key));
        }
        true
    }

    /// 按名字排序（「整理启动台」）。文件夹排在应用后面，保持可预期。
    pub fn sort_by_name(&mut self) {
        self.entries.sort_by_key(|entry| match entry {
            Entry::App(key) => (0, crate::dock::item_for(key).name.to_lowercase()),
            Entry::Folder(folder) => (1, folder.name.to_lowercase()),
        });
    }

    /// 扁平应用顺序（搜索、强制退出、启动台点击共用）。
    pub fn apps(&self) -> Vec<&'static str> {
        let mut apps = Vec::new();
        for entry in &self.entries {
            match entry {
                Entry::App(key) => apps.push(*key),
                Entry::Folder(folder) => apps.extend(folder.apps.iter().copied()),
            }
        }
        apps
    }

    /// 把 `from` 挪到插入位 `to`（`to` 是删除前的下标，允许等于长度 = 末尾）。
    pub fn move_entry(&mut self, from: usize, to: usize) {
        if from >= self.entries.len() {
            return;
        }
        let entry = self.entries.remove(from);
        let to = if from < to { to - 1 } else { to };
        let to = to.min(self.entries.len());
        self.entries.insert(to, entry);
    }

    /// 把两个应用合成一个文件夹，落在两者中靠前的位置。
    pub fn make_folder(&mut self, source: usize, target: usize) {
        let (source_key, target_key) = match (self.entries.get(source), self.entries.get(target)) {
            (Some(Entry::App(a)), Some(Entry::App(b))) => (*a, *b),
            _ => return,
        };
        if source_key == target_key {
            return;
        }

        let name = self.fresh_folder_name();
        let insert_at = source.min(target);
        let (first, second) = if source < target {
            (source, target)
        } else {
            (target, source)
        };

        // 先删大下标再删小下标，避免前一次删除让后一个位置偏移
        self.entries.remove(second);
        self.entries.remove(first);
        let insert_at = insert_at.min(self.entries.len());
        self.entries.insert(
            insert_at,
            Entry::Folder(Folder {
                name,
                apps: vec![source_key, target_key],
            }),
        );
    }

    /// 把 `source` 这个应用收进 `folder`。
    pub fn add_to_folder(&mut self, source: usize, folder: usize) {
        let key = match self.entries.get(source) {
            Some(Entry::App(key)) => *key,
            _ => return,
        };
        if matches!(self.entries.get(folder), Some(Entry::Folder(_))) {
            self.entries.remove(source);
            // 删掉 source 后文件夹下标可能要往前挪一位
            let folder = if source < folder { folder - 1 } else { folder };
            if let Some(Entry::Folder(model)) = self.entries.get_mut(folder) {
                model.apps.push(key);
            }
        }
    }

    /// 重命名文件夹。空名字或与另一个文件夹重名时拒绝，返回是否改成功。
    pub fn rename_folder(&mut self, index: usize, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        let duplicated = self.entries.iter().enumerate().any(|(other, entry)| {
            other != index && matches!(entry, Entry::Folder(folder) if folder.name == name)
        });
        if duplicated {
            return false;
        }
        match self.entries.get_mut(index) {
            Some(Entry::Folder(folder)) => {
                folder.name = name.to_string();
                true
            }
            _ => false,
        }
    }

    /// 解散文件夹：把里面的应用按原顺序吐回网格，文件夹本身消失。
    pub fn dissolve_folder(&mut self, index: usize) -> bool {
        if !matches!(self.entries.get(index), Some(Entry::Folder(_))) {
            return false;
        }
        let Entry::Folder(folder) = self.entries.remove(index) else {
            return false;
        };
        let apps: Vec<Entry> = folder.apps.into_iter().map(Entry::App).collect();
        let at = index.min(self.entries.len());
        for (offset, entry) in apps.into_iter().enumerate() {
            self.entries.insert(at + offset, entry);
        }
        true
    }

    /// 把文件夹里的第 `app_index` 个应用移回网格（放在文件夹原位置之后）。
    pub fn remove_from_folder(&mut self, index: usize, app_index: usize) -> bool {
        let key = match self.entries.get_mut(index) {
            Some(Entry::Folder(folder)) => {
                if app_index >= folder.apps.len() {
                    return false;
                }
                folder.apps.remove(app_index)
            }
            _ => return false,
        };
        let at = (index + 1).min(self.entries.len());
        self.entries.insert(at, Entry::App(key));
        if matches!(self.entries.get(index), Some(Entry::Folder(folder)) if folder.apps.is_empty())
        {
            self.entries.remove(index);
        }
        true
    }

    /// 新文件夹的名字：「文件夹」「文件夹 2」……避免同名。
    fn fresh_folder_name(&self) -> String {
        let base = crate::i18n::t("文件夹", "Folder");
        let taken = |name: &str| {
            self.entries
                .iter()
                .any(|entry| matches!(entry, Entry::Folder(folder) if folder.name == name))
        };
        if !taken(base) {
            return base.to_string();
        }
        for n in 2..100 {
            let name = format!("{base} {n}");
            if !taken(&name) {
                return name;
            }
        }
        base.to_string()
    }

    pub fn render(&self) -> String {
        let mut text = String::from("# Aqua DE 启动台布局（app=应用；folder=名字:应用1,应用2）\n");
        if !self.hidden.is_empty() {
            text.push_str("hidden=");
            text.push_str(&self.hidden.join(","));
            text.push('\n');
        }
        for entry in &self.entries {
            match entry {
                Entry::App(key) => {
                    text.push_str("app=");
                    text.push_str(key);
                    text.push('\n');
                }
                Entry::Folder(folder) => {
                    text.push_str("folder=");
                    text.push_str(&folder.name);
                    text.push(':');
                    text.push_str(&folder.apps.join(","));
                    text.push('\n');
                }
            }
        }
        text
    }

    pub fn parse(text: &str) -> Self {
        let mut layout = Self::default();

        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };

            match key.trim() {
                "app" => {
                    if let Some(key) = crate::dock::pinnable_key(value) {
                        layout.entries.push(Entry::App(key));
                    }
                }
                "folder" => {
                    let (name, apps) = value.split_once(':').unwrap_or((value, ""));
                    let apps: Vec<&'static str> = apps
                        .split(',')
                        .filter_map(crate::dock::pinnable_key)
                        .collect();
                    if apps.is_empty() {
                        continue;
                    }
                    let name = name.trim();
                    layout.entries.push(Entry::Folder(Folder {
                        name: if name.is_empty() {
                            crate::i18n::t("文件夹", "Folder").to_string()
                        } else {
                            name.to_string()
                        },
                        apps,
                    }));
                }
                "hidden" => {
                    layout.hidden = value
                        .split(',')
                        .filter_map(crate::dock::pinnable_key)
                        .collect();
                }
                _ => {}
            }
        }

        layout
    }

    pub fn path() -> std::path::PathBuf {
        crate::config::config_dir().join("launchpad.conf")
    }

    pub fn load() -> Self {
        std::fs::read_to_string(Self::path())
            .map(|text| Self::parse(&text))
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        // 单元测试不该写用户真正的配置目录（拖放用例会走到这里）
        if cfg!(test) {
            return Ok(());
        }
        let dir = crate::config::config_dir();
        crate::config::ensure_dir(&dir).map_err(|error| {
            crate::i18n::t_fmt(
                "建不了配置目录 {}：{}",
                "Couldn't create the config folder {}: {}",
                &[dir.display().to_string(), error.to_string()],
            )
        })?;
        let path = Self::path();
        std::fs::write(&path, self.render()).map_err(|error| {
            crate::i18n::t_fmt(
                "写不了 {}：{}",
                "Couldn't write {}: {}",
                &[path.display().to_string(), error.to_string()],
            )
        })
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 命中测试（拖放用）
// ─────────────────────────────────────────────────────────────────────────────

/// 指针落在第几格，以及是不是落在图标本身上。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellHit {
    /// 页内槽位（0..PAGE_SIZE；等于条目数表示「追加到末尾」）
    pub slot: usize,
    /// 落在 86×86 的图标上：拖到应用上 = 建文件夹，拖到文件夹上 = 收进去；
    /// 落在格子边缘 / 名字上则只是排序。
    pub on_icon: bool,
}

/// 一页有几页（空列表也算一页，界面上不会显示圆点）。
pub fn page_count(len: usize) -> usize {
    ((len + PAGE_SIZE - 1) / PAGE_SIZE).max(1)
}

/// 指针 → 页内槽位。`visible` 是本页实际有几个条目。
pub fn cell_at(point: (f32, f32), width: f32, visible: usize) -> Option<CellHit> {
    if visible == 0 {
        return None;
    }

    let row_w = COLUMNS as f32 * CELL_W + (COLUMNS as f32 - 1.0) * GAP_X;
    let left = (width - row_w) / 2.0;
    let top = GRID_TOP;
    let bottom = top + ROWS as f32 * CELL_H + (ROWS as f32 - 1.0) * ROW_GAP;

    if point.0 < left - GAP_X / 2.0 || point.0 > left + row_w + GAP_X / 2.0 {
        return None;
    }
    if point.1 < top - ROW_GAP / 2.0 || point.1 > bottom + ROW_GAP / 2.0 {
        return None;
    }

    let step_x = CELL_W + GAP_X;
    let step_y = CELL_H + ROW_GAP;
    let column = (((point.0 - left + GAP_X / 2.0) / step_x).floor() as isize)
        .clamp(0, COLUMNS as isize - 1) as usize;
    let row = (((point.1 - top + ROW_GAP / 2.0) / step_y).floor() as isize)
        .clamp(0, ROWS as isize - 1) as usize;

    let slot = row * COLUMNS + column;
    // 落在本页还没占用的槽 = 追加到末尾
    if slot >= visible {
        return Some(CellHit {
            slot: visible,
            on_icon: false,
        });
    }

    let cell_x = left + column as f32 * step_x;
    let cell_y = top + row as f32 * step_y;
    let icon_left = cell_x + (CELL_W - ICON_SIZE) / 2.0;
    let on_icon = point.0 >= icon_left
        && point.0 <= icon_left + ICON_SIZE
        && point.1 >= cell_y
        && point.1 <= cell_y + ICON_SIZE;

    Some(CellHit { slot, on_icon })
}

// ─────────────────────────────────────────────────────────────────────────────
// 视图
// ─────────────────────────────────────────────────────────────────────────────

pub fn view(app: &App) -> Element<'_, Message> {
    let aqua = app.aqua;
    let dark = aqua.is_dark();

    let title = if app.force_quit_open {
        crate::i18n::t("强制退出应用", "Force Quit Applications")
    } else {
        crate::i18n::t("启动台", "Launchpad")
    };

    let search = text_input(
        crate::i18n::t("搜索应用", "Search apps"),
        &app.launchpad_query,
    )
    .id(input_id())
    .on_input(Message::LaunchpadQuery)
    .size(15)
    .padding(Padding {
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    })
    .style(move |_theme, _status| text_input::Style {
        background: iced::Background::Color(Color::TRANSPARENT),
        border: iced::Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 0.0.into(),
        },
        placeholder: Color::from_rgba(1.0, 1.0, 1.0, 0.55),
        value: Color::WHITE,
        selection: aqua.palette.accent.scale_alpha(0.45),
    });

    let search_bar = container(
        row![
            icons::icon(Glyph::Search, 16.0, Color::from_rgba(1.0, 1.0, 1.0, 0.7)),
            aqua_ui::gap(8.0, 0.0),
            container(search).width(Length::Fill),
        ]
        .align_y(Alignment::Center),
    )
    .width(Length::Fixed(320.0))
    .height(Length::Fixed(38.0))
    .padding(Padding {
        top: 0.0,
        right: 12.0,
        bottom: 0.0,
        left: 12.0,
    })
    .align_y(Alignment::Center)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(Color::from_rgba(1.0, 1.0, 1.0, 0.16))),
        border: iced::Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.22),
            width: 1.0,
            radius: 10.0.into(),
        },
        ..container::Style::default()
    });

    let (entries, flat) = app.launchpad_view_data();
    let pages = page_count(entries.len());
    let page = app.launchpad_page.min(pages - 1);
    let start = page * PAGE_SIZE;
    let page_entries: Vec<&Entry> = entries.iter().skip(start).take(PAGE_SIZE).collect();
    let mut rows: Vec<Element<'_, Message>> = Vec::new();

    for (row_index, chunk) in page_entries.chunks(COLUMNS).enumerate() {
        let mut cells: Vec<Element<'_, Message>> = Vec::new();

        for (column, entry) in chunk.iter().enumerate() {
            let index = start + row_index * COLUMNS + column;
            cells.push(cell(
                app,
                &flat,
                entry,
                index,
                app.launchpad_focus == Some(index),
            ));
        }

        rows.push(
            container(row(cells).spacing(GAP_X).align_y(Alignment::Start))
                .width(Length::Fill)
                .align_x(Alignment::Center)
                .el(),
        );
    }

    if rows.is_empty() {
        rows.push(
            container(label(
                crate::i18n::t("没有匹配的应用", "No matching apps"),
                TextStyle::Title3,
                Color::from_rgba(1.0, 1.0, 1.0, 0.7),
            ))
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .el(),
        );
    }

    let mut dots: Vec<Element<'_, Message>> = Vec::new();
    if pages > 1 {
        for index in 0..pages {
            let active = index == page;
            let dot = container(
                Space::new()
                    .width(Length::Fixed(10.0))
                    .height(Length::Fixed(10.0)),
            )
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(Color::from_rgba(
                    1.0,
                    1.0,
                    1.0,
                    if active { 0.95 } else { 0.48 },
                ))),
                border: iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 4.0.into(),
                },
                ..container::Style::default()
            });
            dots.push(
                mouse_area(dot)
                    .on_press(Message::LaunchpadPage(index))
                    .interaction(iced::mouse::Interaction::Pointer)
                    .el(),
            );
        }
    }

    let dots_block = container(row(dots).spacing(12.0))
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .padding(Padding {
            top: 0.0,
            right: 0.0,
            bottom: 14.0,
            left: 0.0,
        });

    let hint = if app.force_quit_open {
        crate::i18n::t(
            crate::i18n::t(
                "点一个应用强制退出。未保存的内容会丢失。",
                "Pick an app to force quit. Unsaved work will be lost.",
            ),
            "Pick an app to force quit. Unsaved work will be lost.",
        )
    } else {
        crate::i18n::t(
            crate::i18n::t(
                "点应用打开；滚轮或双指横滑翻页；拖动图标可排序，拖到图标上建文件夹。Esc 退出。",
                "Click to open; scroll to flip pages; drag to reorder or make a folder. Esc to exit.",
            ),
            "Click to open; scroll to flip pages; drag to reorder or make a folder. Esc to exit.",
        )
    };

    let body = column![
        aqua_ui::gap(0.0, 54.0),
        container(label(
            title,
            TextStyle::LargeTitle,
            Color::from_rgba(1.0, 1.0, 1.0, 0.96)
        ))
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .el(),
        aqua_ui::gap(0.0, 18.0),
        container(search_bar)
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .el(),
        aqua_ui::gap(0.0, 28.0),
        column(rows).spacing(ROW_GAP),
        // 竖向 Fill（宽要 Shrink）：把圆点和提示推到底部，和 macOS 一样
        aqua_ui::gap(Length::Shrink, Length::Fill),
        dots_block,
        container(label(
            hint,
            TextStyle::Footnote,
            Color::from_rgba(1.0, 1.0, 1.0, 0.62)
        ))
        .width(Length::Fill)
        .align_x(Alignment::Center)
        // 底部给 Dock 让出位置：提示不能压在 Dock 上（出图时 Dock 在启动台上层）
        .padding(Padding {
            top: 0.0,
            right: 0.0,
            bottom: 96.0,
            left: 0.0,
        })
        .el(),
    ]
    .width(Length::Fill)
    .height(Length::Fill);

    let backdrop = container(Space::new())
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_theme| container::Style {
            // 深色磨砂：不吸壁纸的细节，避免图标和壁纸纹理打架
            background: Some(aqua_ui::glass::vertical(
                if dark {
                    Color::from_rgba(0.04, 0.05, 0.07, 0.90)
                } else {
                    Color::from_rgba(0.08, 0.10, 0.16, 0.82)
                },
                Color::from_rgba(0.03, 0.04, 0.06, 0.94),
            )),
            ..container::Style::default()
        });

    // 空白处右键：整理 / 恢复默认布局。放在最底层，图标格子仍然先命中。
    let backdrop = mouse_area(backdrop)
        .on_right_press(Message::LaunchpadBlankContext)
        .el();

    // 滚轮 / 触控板翻页。分页只靠底部圆点太隐蔽：26 个应用分两页时，
    // 第二页的应用在第一页完全看不到，很容易以为「没装上」。
    // 只包一层 `mouse_area`：格子、搜索框仍然先拿到点击，这里只吃滚轮；
    // 文件夹浮层开着时不翻页（底下的网格已经不在视野里）。
    let body: Element<'_, Message> = if app.launchpad_folder.is_none() && pages > 1 {
        mouse_area(body)
            .on_scroll(move |delta| {
                let (x, y) = match delta {
                    iced::mouse::ScrollDelta::Lines { x, y }
                    | iced::mouse::ScrollDelta::Pixels { x, y } => (x, y),
                };
                // 竖向滚轮、横向双指都认；向下 / 向左 = 下一页。
                let step = if x.abs() > y.abs() { x } else { y };
                let next = if step < 0.0 {
                    (page + 1).min(pages - 1)
                } else if step > 0.0 {
                    page.saturating_sub(1)
                } else {
                    page
                };
                Message::LaunchpadPage(next)
            })
            .el()
    } else {
        body.el()
    };

    let panel = container(body)
        .width(Length::Fixed(view_w()))
        .height(Length::Fixed(view_h()));

    let base = iced::widget::stack![backdrop, panel]
        .width(Length::Fill)
        .height(Length::Fill)
        .el();

    // 文件夹浮层：盖在网格上；点外面或 Esc 回到网格
    match app
        .launchpad_folder
        .and_then(|index| folder_layer(app, &entries, &flat, index))
    {
        Some(layer) => iced::widget::stack![base, layer]
            .width(Length::Fill)
            .height(Length::Fill)
            .el(),
        None => base,
    }
}

fn cell<'a>(
    app: &App,
    flat: &[dock::Item],
    entry: &Entry,
    index: usize,
    focused: bool,
) -> Element<'a, Message> {
    match entry {
        Entry::App(key) => {
            let item = flat
                .iter()
                .find(|item| item.key == *key)
                .copied()
                .unwrap_or_else(|| item_of(key));
            let pick = flat
                .iter()
                .position(|item| item.key == *key)
                .unwrap_or(index);
            app_cell(app, item, index, pick, focused)
        }
        Entry::Folder(folder) => folder_cell(folder, index, focused, app.aqua.palette.focus_ring),
    }
}

fn item_of(key: &'static str) -> dock::Item {
    dock::item_for(key)
}

/// 一个应用格子。
///
/// 按下只记拖拽候选（`LaunchpadPress`），松手才是点击（`LaunchpadPick`）；
/// 位移大了由全局的 `DragEnd` 接管成拖放。
fn app_cell<'a>(
    app: &App,
    item: dock::Item,
    entry_index: usize,
    pick: usize,
    focused: bool,
) -> Element<'a, Message> {
    let force_quit = app.force_quit_open;
    let label_text = if force_quit {
        crate::i18n::t_fmt("退出 {}", "Quit {}", &[item.name.to_string()])
    } else {
        item.name.to_string()
    };
    let focus_color = if focused {
        app.aqua.palette.focus_ring
    } else {
        Color::TRANSPARENT
    };
    let content = app_content(force_quit, item, label_text, focused, focus_color);

    let area = mouse_area(content).interaction(iced::mouse::Interaction::Pointer);
    if force_quit {
        area.on_press(Message::LaunchpadPick(pick)).el()
    } else {
        area.on_press(Message::LaunchpadPress(entry_index))
            .on_right_press(Message::LaunchpadContext(entry_index, pick))
            .on_release(Message::LaunchpadPick(pick))
            .el()
    }
}

/// 一个文件夹格子：4 个迷你图标 + 名字。
fn folder_cell<'a>(
    folder: &Folder,
    index: usize,
    focused: bool,
    focus_color: Color,
) -> Element<'a, Message> {
    let icon = container(folder_tile(folder))
        .width(Length::Fixed(ICON_SIZE))
        .height(Length::Fixed(ICON_SIZE))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(Color::from_rgba(1.0, 1.0, 1.0, 0.10))),
            border: iced::Border {
                color: if focused {
                    focus_color
                } else {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.14)
                },
                width: if focused {
                    aqua_theme::metrics::FOCUS_RING
                } else {
                    1.0
                },
                radius: 20.0.into(),
            },
            ..container::Style::default()
        });

    let content = column![
        icon,
        aqua_ui::gap(0.0, 8.0),
        container(label(
            folder.name.clone(),
            TextStyle::Body,
            Color::from_rgba(1.0, 1.0, 1.0, 0.94)
        ))
        .width(Length::Fixed(CELL_W))
        .align_x(Alignment::Center)
        .el(),
    ]
    .width(Length::Fixed(CELL_W))
    .align_x(Alignment::Center);

    mouse_area(content)
        .on_press(Message::LaunchpadPress(index))
        .on_right_press(Message::LaunchpadContext(index, index))
        .on_release(Message::LaunchpadFolderOpen(index))
        .interaction(iced::mouse::Interaction::Pointer)
        .el()
}

/// 文件夹图标的 2×2 迷你预览。
fn folder_tile<'a>(folder: &Folder) -> Element<'a, Message> {
    // 只读 key（`&'static str`）造图标，返回的元素不借用 folder
    fn mini(folder: &Folder, index: usize) -> Element<'static, Message> {
        match folder.apps.get(index) {
            Some(key) => image(crate::dock::icon_handle(key))
                .width(Length::Fixed(30.0))
                .height(Length::Fixed(30.0))
                .content_fit(iced::ContentFit::Contain)
                .el(),
            None => Space::new()
                .width(Length::Fixed(30.0))
                .height(Length::Fixed(30.0))
                .el(),
        }
    }

    column![
        row![mini(folder, 0), mini(folder, 1)].spacing(4.0),
        row![mini(folder, 2), mini(folder, 3)].spacing(4.0),
    ]
    .spacing(4.0)
    .el()
}

/// 文件夹浮层里的小按钮。
fn folder_action<'a>(text: &'a str, message: Message) -> Element<'a, Message> {
    mouse_area(
        container(label(
            text,
            TextStyle::Footnote,
            Color::from_rgba(1.0, 1.0, 1.0, 0.92),
        ))
        .padding(Padding {
            top: 7.0,
            right: 12.0,
            bottom: 7.0,
            left: 12.0,
        })
        .style(|_theme| container::Style {
            background: Some(aqua_ui::glass::solid(Color::from_rgba(1.0, 1.0, 1.0, 0.12))),
            border: iced::Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.16),
                width: 1.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        }),
    )
    .on_press(message)
    .interaction(iced::mouse::Interaction::Pointer)
    .el()
}

/// 文件夹浮层：标题 + 里面应用的网格，点应用直接启动。
fn folder_layer<'a>(
    app: &'a App,
    entries: &[Entry],
    flat: &[dock::Item],
    index: usize,
) -> Option<Element<'a, Message>> {
    let Entry::Folder(folder) = entries.get(index)? else {
        return None;
    };
    let mut rows: Vec<Element<'a, Message>> = Vec::new();
    let mut cells: Vec<Element<'a, Message>> = Vec::new();

    for (app_index, key) in folder.apps.iter().enumerate() {
        let item = flat
            .iter()
            .find(|item| item.key == *key)
            .copied()
            .unwrap_or_else(|| item_of(key));
        let pick = flat.iter().position(|item| item.key == *key).unwrap_or(0);
        cells.push(
            column![
                mouse_area(app_content(
                    app.force_quit_open,
                    item,
                    item.name.to_string(),
                    false,
                    Color::TRANSPARENT,
                ))
                .on_press(Message::LaunchpadPick(pick))
                .interaction(iced::mouse::Interaction::Pointer),
                folder_action(
                    crate::i18n::t("移出", "Remove"),
                    Message::LaunchpadFolderRemoveApp(app_index),
                ),
            ]
            .spacing(4.0)
            .align_x(Alignment::Center)
            .el(),
        );
        if cells.len() == 5 {
            rows.push(
                row(std::mem::take(&mut cells))
                    .spacing(18.0)
                    .align_y(Alignment::Start)
                    .el(),
            );
        }
    }
    if !cells.is_empty() {
        rows.push(row(cells).spacing(18.0).align_y(Alignment::Start).el());
    }

    let title: Element<'a, Message> = if app.launchpad_renaming {
        row![
            text_input(
                crate::i18n::t("文件夹名字", "Folder name"),
                &app.launchpad_rename
            )
            .on_input(Message::LaunchpadFolderRenameChanged)
            .on_submit(Message::LaunchpadFolderRenameCommit)
            .width(Length::Fixed(340.0))
            .size(22)
            .padding(Padding {
                top: 6.0,
                right: 10.0,
                bottom: 6.0,
                left: 10.0,
            }),
            folder_action(
                crate::i18n::t("确定", "Done"),
                Message::LaunchpadFolderRenameCommit
            ),
            folder_action(
                crate::i18n::t("取消", "Cancel"),
                Message::LaunchpadFolderRenameCancel
            ),
        ]
        .spacing(8.0)
        .align_y(Alignment::Center)
        .el()
    } else {
        row![
            label(
                folder.name.clone(),
                TextStyle::Title1,
                Color::from_rgba(1.0, 1.0, 1.0, 0.96)
            ),
            folder_action(
                crate::i18n::t("重命名", "Rename"),
                Message::LaunchpadFolderRenameStart
            ),
            folder_action(
                crate::i18n::t("解散文件夹", "Ungroup"),
                Message::LaunchpadFolderDissolve
            ),
        ]
        .spacing(14.0)
        .align_y(Alignment::Center)
        .el()
    };

    let panel = container(
        column![
            title,
            aqua_ui::gap(0.0, 20.0),
            column(rows).spacing(18.0),
            aqua_ui::gap(0.0, 18.0),
            label(
                crate::i18n::t("点应用打开；Esc 返回。", "Pick an app. Esc goes back."),
                TextStyle::Footnote,
                Color::from_rgba(1.0, 1.0, 1.0, 0.62),
            ),
        ]
        .align_x(Alignment::Center),
    )
    .width(Length::Fixed(704.0))
    .padding(Padding {
        top: 28.0,
        right: 36.0,
        bottom: 24.0,
        left: 36.0,
    })
    .style(|_theme| container::Style {
        background: Some(aqua_ui::glass::solid(Color::from_rgba(
            0.08, 0.09, 0.12, 0.94,
        ))),
        border: iced::Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.16),
            width: 1.0,
            radius: 20.0.into(),
        },
        ..container::Style::default()
    });

    // 点面板留白不该关掉文件夹：把按下的消息吃掉（`Nothing` 什么也不做）
    let panel = mouse_area(panel).on_press(Message::Nothing);

    let backdrop = mouse_area(
        container(Space::new())
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_theme| container::Style {
                background: Some(aqua_ui::glass::solid(Color::from_rgba(
                    0.02, 0.02, 0.03, 0.55,
                ))),
                ..container::Style::default()
            }),
    )
    .on_press(Message::LaunchpadFolderClose);

    Some(
        iced::widget::stack![
            backdrop,
            container(panel)
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .el(),
    )
}

/// 应用格子的共同内容：图标圆角底 + 名字。
fn app_content<'a>(
    force_quit: bool,
    item: dock::Item,
    label_text: String,
    focused: bool,
    focus_color: Color,
) -> Element<'a, Message> {
    let icon = container(
        image(crate::dock::icon_handle(item.key))
            .width(Length::Fixed(70.0))
            .height(Length::Fixed(70.0))
            .content_fit(iced::ContentFit::Contain),
    )
    .width(Length::Fixed(ICON_SIZE))
    .height(Length::Fixed(ICON_SIZE))
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(if force_quit {
            aqua_theme::status::DANGER.scale_alpha(0.18)
        } else {
            Color::from_rgba(1.0, 1.0, 1.0, 0.06)
        })),
        border: iced::Border {
            color: focus_color,
            width: if focused {
                aqua_theme::metrics::FOCUS_RING
            } else {
                0.0
            },
            radius: 20.0.into(),
        },
        ..container::Style::default()
    });

    column![
        icon,
        aqua_ui::gap(0.0, 8.0),
        container(label(
            label_text,
            TextStyle::Body,
            Color::from_rgba(1.0, 1.0, 1.0, 0.94)
        ))
        .width(Length::Fixed(CELL_W))
        .align_x(Alignment::Center)
        .el(),
    ]
    .width(Length::Fixed(CELL_W))
    .align_x(Alignment::Center)
    .el()
}

/// 强制退出面板里的一条说明用图标（没有运行中的进程时）
pub fn empty_icon(app: &App) -> Element<'_, Message> {
    glyph::sym_sized(Sym::GRID, 40.0, 40.0, app.aqua.palette.label_tertiary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::SurfaceHost;
    use crate::surfaces::Kind;
    use aqua_layer::event::ButtonState;
    use aqua_layer::{InputEvent, MouseButton};

    /// 第 index 个应用格子中心的屏幕坐标（默认布局：7 列、从 y=170 起）。
    fn app_center(index: usize) -> (f32, f32) {
        let row_w = COLUMNS as f32 * CELL_W + (COLUMNS as f32 - 1.0) * GAP_X;
        let left = (crate::app::view_w() - row_w) / 2.0;
        let column = index % COLUMNS;
        let row = index / COLUMNS;
        (
            left + column as f32 * (CELL_W + GAP_X) + CELL_W / 2.0,
            GRID_TOP + row as f32 * (CELL_H + ROW_GAP) + ICON_SIZE / 2.0,
        )
    }

    /// 启动台里点应用图标必须真的启动它。
    ///
    /// 这条走完整的「Launchpad 表面 → 按下 → 松手 → LaunchpadPick → activate_app」，
    /// 不再只测 App::update：表面路由错了、图标被别的层盖住都会在这里露出来。
    #[test]
    fn clicking_a_launchpad_icon_opens_the_app() {
        let mut app = App::new(false, false, false);
        app.launchpad_open = true;
        let mut host = SurfaceHost::new();
        host.sync(&app).expect("建表面");

        let (x, y) = app_center(1); // 第二格是「照片」

        let pressed = host.dispatch(
            &app,
            &InputEvent::PointerButton {
                surface: 0,
                x,
                y,
                button: MouseButton::Left,
                state: ButtonState::Pressed,
                serial: 41,
            },
        );
        assert!(
            pressed
                .iter()
                .any(|message| matches!(message, Message::LaunchpadPress(1))),
            "按下第二格应当只记拖拽候选，实际 {pressed:?}"
        );
        for message in pressed {
            let _ = app.update(message);
        }
        assert!(app.launchpad_open, "还没松手，启动台不能收");

        let released = host.dispatch(
            &app,
            &InputEvent::PointerButton {
                surface: 0,
                x,
                y,
                button: MouseButton::Left,
                state: ButtonState::Released,
                serial: 41,
            },
        );
        assert!(
            released
                .iter()
                .any(|message| matches!(message, Message::LaunchpadPick(1))),
            "原地松手应当发 LaunchpadPick(1)，实际 {released:?}"
        );

        for message in released {
            let _ = app.update(message);
        }
        assert!(!app.launchpad_open, "选完应用后启动台要收起");
        assert!(
            app.windows.iter().any(|model| model.app == "photos"),
            "点「照片」应当真的开一扇照片窗口"
        );
    }

    /// 点 Dock 的启动台图标必须把启动台打开。
    ///
    /// 旧实现 `activate_app("launchpad")` 先把 launchpad_open 置 true，随后
    /// `close_overlays()` 又把它置回 false——点一下等于什么都没发生。
    #[test]
    fn opening_the_launchpad_from_the_dock_sticks() {
        let mut app = App::new(false, false, false);
        app.activate_app("launchpad");
        assert!(app.launchpad_open, "启动台必须保持打开");
        assert!(!app.force_quit_open);
    }

    /// 启动台开着时，点 Dock 的启动台图标必须还能被 Dock 收到并收起。
    ///
    /// 启动台是全屏 Overlay（z=5），Dock 在 Top 层（z=2）；按 z 命中时 Dock
    /// 会被启动台吞掉。`hit` 只在「本来命中 Launchpad、点又落在 Dock 内容框」
    /// 时把目标让回 Dock，这条测试钉住这个例外。
    #[test]
    fn dock_icon_stays_clickable_over_an_open_launchpad() {
        let mut app = App::new(false, false, false);
        app.launchpad_open = true;
        let mut host = SurfaceHost::new();
        host.sync(&app).expect("建表面");
        let dock = host.content(Kind::Dock).expect("Dock 表面");

        let position = 1; // launchpad 是 Dock 第二格
        let x = dock.x
            + aqua_theme::metrics::DOCK_PAD
            + position as f32 * (aqua_theme::metrics::DOCK_ICON + aqua_theme::metrics::DOCK_GAP)
            + aqua_theme::metrics::DOCK_ICON / 2.0;

        let mut clicked = Vec::new();
        for (serial, state) in [(42, ButtonState::Pressed), (43, ButtonState::Released)] {
            clicked.extend(host.dispatch(
                &app,
                &InputEvent::PointerButton {
                    surface: 0,
                    x,
                    y: dock.y + dock.height - aqua_theme::metrics::DOCK_HEIGHT / 2.0,
                    button: MouseButton::Left,
                    state,
                    serial,
                },
            ));
        }
        assert!(
            clicked
                .iter()
                .any(|message| matches!(message, Message::DockPressStart(1))),
            "启动台开着时 Dock 图标仍要能点，实际 {clicked:?}"
        );
        assert!(
            clicked
                .iter()
                .any(|message| matches!(message, Message::DockRelease)),
            "松手要产生 DockRelease，实际 {clicked:?}"
        );

        for message in clicked {
            let _ = app.update(message);
        }
        assert!(!app.launchpad_open, "再点一次启动台图标应当收起");
    }

    /// 把一个图标拖到另一个图标上 = 建文件夹，两个应用都收进去。
    #[test]
    fn dragging_an_icon_onto_another_makes_a_folder() {
        let mut app = App::new(false, false, false);
        app.launchpad_open = true;

        let _ = app.update(Message::LaunchpadPress(0)); // 访达
        let (x, y) = app_center(1); // 照片
        let _ = app.update(Message::DesktopPointer(x, y));
        let _ = app.update(Message::DragEnd);

        let entries = app.launchpad_entries();
        match &entries[0] {
            Entry::Folder(folder) => {
                assert_eq!(folder.apps, vec!["finder", "photos"]);
            }
            other => panic!("第一个条目应当是文件夹，实际 {other:?}"),
        }
        assert!(
            !entries
                .iter()
                .any(|entry| matches!(entry, Entry::App("photos"))),
            "照片已经收进文件夹，网格里不该再有独立图标"
        );
        assert!(app.launchpad_open, "拖放不该顺手关掉启动台");
    }

    /// 拖到本页的空位 = 排序到末尾（不建文件夹）。
    #[test]
    fn dragging_an_icon_to_an_empty_slot_reorders() {
        let mut app = App::new(false, false, false);
        app.launchpad_open = true;
        let before = app.launchpad_entries().len();

        let _ = app.update(Message::LaunchpadPress(0)); // 访达
        let (x, y) = app_center(PAGE_SIZE - 1); // 第 3 行最后一个空位
        let _ = app.update(Message::DesktopPointer(x, y));
        let _ = app.update(Message::DragEnd);

        let entries = app.launchpad_entries();
        assert_eq!(entries.len(), before);
        assert_eq!(
            entries.last(),
            Some(&Entry::App("finder")),
            "访达应当被排到末尾，实际 {entries:?}"
        );
    }

    /// 拖动只是把应用拖进文件夹，不改变总数。
    #[test]
    fn dragging_an_app_onto_a_folder_files_it() {
        let mut layout = Layout::default();
        layout.entries = vec![
            Entry::App("finder"),
            Entry::Folder(Folder {
                name: "工作".to_string(),
                apps: vec!["editor"],
            }),
        ];
        layout.add_to_folder(0, 1);
        assert_eq!(
            layout.entries,
            vec![Entry::Folder(Folder {
                name: "工作".to_string(),
                apps: vec!["editor", "finder"],
            })]
        );
    }

    /// 布局文件往返：顺序、文件夹名字、成员都不能丢。
    #[test]
    fn layout_survives_a_render_parse_round_trip() {
        let layout = Layout {
            hidden: Vec::new(),
            entries: vec![
                Entry::App("finder"),
                Entry::Folder(Folder {
                    name: "工作".to_string(),
                    apps: vec!["editor", "preview"],
                }),
                Entry::App("calculator"),
            ],
        };
        assert_eq!(Layout::parse(&layout.render()), layout);
    }

    /// 配置里多出来的、删掉的应用不能把布局弄乱：未知项丢弃，缺的补在末尾。
    #[test]
    fn folders_can_be_renamed_dissolved_and_emptied() {
        let mut layout = Layout {
            hidden: Vec::new(),
            entries: vec![
                Entry::App("finder"),
                Entry::Folder(Folder {
                    name: "工作".to_string(),
                    apps: vec!["photos", "notes"],
                }),
                Entry::App("calendar"),
            ],
        };

        assert!(!layout.rename_folder(1, "  "));
        assert!(layout.rename_folder(1, "工作"), "改成原名是无害的空操作");
        assert!(layout.rename_folder(1, "资料"));
        assert_eq!(
            layout.entries[1],
            Entry::Folder(Folder {
                name: "资料".to_string(),
                apps: vec!["photos", "notes"],
            })
        );

        assert!(layout.remove_from_folder(1, 0));
        assert_eq!(
            layout.entries[1],
            Entry::Folder(Folder {
                name: "资料".to_string(),
                apps: vec!["notes"],
            })
        );
        assert_eq!(
            layout.entries[2],
            Entry::App("photos"),
            "移出的应用落在文件夹后面"
        );

        assert!(layout.remove_from_folder(1, 0));
        assert_eq!(layout.entries[1], Entry::App("notes"), "空文件夹要自己消失");

        let mut layout = Layout {
            hidden: Vec::new(),
            entries: vec![
                Entry::Folder(Folder {
                    name: "工作".to_string(),
                    apps: vec!["photos", "notes"],
                }),
                Entry::App("finder"),
            ],
        };
        assert!(layout.dissolve_folder(0));
        assert_eq!(
            layout.entries,
            vec![
                Entry::App("photos"),
                Entry::App("notes"),
                Entry::App("finder"),
            ]
        );
    }

    #[test]
    fn sanitize_drops_unknown_and_appends_new_apps() {
        let available = ["finder", "photos", "notes"];
        let mut layout = Layout {
            hidden: Vec::new(),
            entries: vec![
                Entry::App("finder"),
                Entry::App("launchpad"),
                Entry::Folder(Folder {
                    name: "工作".to_string(),
                    apps: vec!["photos", "ghost"],
                }),
                Entry::App("finder"),
            ],
        };
        layout.sanitize(&available);
        assert_eq!(
            layout.entries,
            vec![
                Entry::App("finder"),
                Entry::Folder(Folder {
                    name: "工作".to_string(),
                    apps: vec!["photos"],
                }),
                Entry::App("notes"),
            ]
        );
    }

    /// 右键「从启动台移除」：藏起来的应用不会在 sanitize 时被补回来，
    /// 布局文件往返也记得它；「恢复全部」再吐回网格。
    #[test]
    fn hidden_apps_stay_hidden_across_round_trip() {
        let available = ["finder", "notes", "calculator"];
        let mut layout = Layout::default_for(&available);
        assert!(layout.hide("notes"));
        layout.sanitize(&available);
        assert_eq!(
            layout.entries,
            vec![Entry::App("finder"), Entry::App("calculator")],
            "藏起来的应用不能被 sanitize 补到末尾"
        );
        assert_eq!(layout.hidden, vec!["notes"]);

        let parsed = Layout::parse(&layout.render());
        assert_eq!(parsed.hidden, vec!["notes"]);
        assert_eq!(parsed.entries, layout.entries);

        let mut restored = parsed;
        assert!(restored.restore_hidden());
        restored.sanitize(&available);
        assert!(restored.hidden.is_empty());
        assert!(restored.apps().contains(&"notes"));
    }

    /// 分页与拖放命中：21 个一格，空位按「追加」处理。
    #[test]
    fn page_and_hit_test_math() {
        assert_eq!(page_count(0), 1);
        assert_eq!(page_count(21), 1);
        assert_eq!(page_count(22), 2);
        assert_eq!(page_count(43), 3);

        let width = crate::app::view_w();
        let (x, y) = app_center(0);
        let hit = cell_at((x, y), width, 10).expect("第一格");
        assert_eq!(hit.slot, 0);
        assert!(hit.on_icon, "格子中心应当算落在图标上");

        let (x, y) = app_center(PAGE_SIZE - 1);
        let hit = cell_at((x, y), width, 10).expect("空位");
        assert_eq!(hit.slot, 10, "空位应当换算成「追加到末尾」");
        assert!(!hit.on_icon);
    }
}
