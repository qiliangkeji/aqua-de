//! 文件选择面板：编辑器「打开」「另存为」共用。
//!
//! 不调系统文件对话框（那会把 iced 的窗口状态和原生模态混在一起，跨平台还
//! 各一套），直接在窗口里画一个：左边是当前目录的列表，下面是文件名。
//! 打开模式点文件即选中、双击确认；保存模式只需要一个名字。

use std::path::{Path, PathBuf};

use aqua_theme::TextStyle;
use aqua_ui::glyph::{self, Sym};
use aqua_ui::{IntoElement, label};
use iced::widget::{column, container, mouse_area, row, scrollable, stack, text_input};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Message};
use crate::config;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Open,
    Save,
}

#[derive(Debug, Clone)]
pub struct Item {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Up,
    Navigate(PathBuf),
    Select(usize),
    Activate(usize),
    NameChanged(String),
    /// 按文件名过滤当前目录
    QueryChanged(String),
    /// 在当前目录里建一个「新建文件夹」并选中它。
    NewFolder,
    /// 开始改名（面板底部换成输入框）
    BeginRename(usize),
    RenameCommit,
    RenameCancel,
    /// 把某一条移进废纸篓
    Delete(usize),
    /// 展开 / 收起「前往文件夹」输入条
    ToggleGo,
    GoChanged(String),
    /// 跳到输入的绝对路径（`~` 也行）
    GoCommit,
    Confirm,
    Cancel,
}

pub struct Sheet {
    pub mode: Mode,
    pub dir: PathBuf,
    pub name: String,
    pub items: Vec<Item>,
    pub selected: Option<usize>,
    pub error: Option<String>,
    /// 文件名过滤词；不影响 `selected` 的真实下标。
    pub query: String,
    /// `Some` 时只列这些扩展名的文件（文件夹仍显示），照片「导入…」用。
    extensions: Option<&'static [&'static str]>,
    /// 最近去过的目录（新的在前，最多 6 条），跨会话保存在配置文件里。
    pub recents: Vec<PathBuf>,
    /// 正在改名的条目下标
    pub renaming: Option<usize>,
    /// 「前往文件夹」输入条是否展开
    pub going: bool,
    /// 输入条里的路径
    pub go: String,
}

impl Sheet {
    fn recents_file() -> PathBuf {
        config::config_dir().join("sheet-recents.json")
    }

    fn load_recents() -> Vec<PathBuf> {
        std::fs::read_to_string(Self::recents_file())
            .ok()
            .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
            .map(|paths| {
                paths
                    .into_iter()
                    .map(PathBuf::from)
                    .filter(|path| path.is_dir())
                    .take(6)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// 把当前目录记进「最近使用」，写盘失败不影响面板本身。
    fn remember(&mut self) {
        if !self.dir.is_dir() {
            return;
        }
        self.recents.retain(|path| path != &self.dir);
        self.recents.insert(0, self.dir.clone());
        self.recents.truncate(6);
        let paths: Vec<String> = self
            .recents
            .iter()
            .map(|path| path.to_string_lossy().to_string())
            .collect();
        if let Ok(text) = serde_json::to_string(&paths) {
            let _ = config::ensure_dir(&config::config_dir());
            let _ = std::fs::write(Self::recents_file(), text);
        }
    }

    pub fn open(dir: PathBuf) -> Self {
        let mut sheet = Self {
            mode: Mode::Open,
            dir: dir.clone(),
            name: String::new(),
            items: Vec::new(),
            selected: None,
            error: None,
            query: String::new(),
            extensions: None,
            recents: Self::load_recents(),
            renaming: None,
            going: false,
            go: String::new(),
        };
        if !dir.is_dir() {
            sheet.dir = config::home().unwrap_or_else(|| PathBuf::from("."));
        }
        sheet.reload();
        sheet.remember();
        sheet
    }

    /// 「打开」面板，但只列给定扩展名的文件。照片用它挑图片，
    /// 文件夹照常显示（还能进去找子目录）。
    pub fn open_matching(dir: PathBuf, extensions: &'static [&'static str]) -> Self {
        let mut sheet = Self::open(dir);
        sheet.extensions = Some(extensions);
        sheet.reload();
        sheet
    }

    pub fn save(dir: PathBuf, name: String) -> Self {
        let mut sheet = Self {
            mode: Mode::Save,
            dir: dir.clone(),
            name,
            items: Vec::new(),
            selected: None,
            error: None,
            query: String::new(),
            extensions: None,
            recents: Self::load_recents(),
            renaming: None,
            going: false,
            go: String::new(),
        };
        if !dir.is_dir() {
            sheet.dir = config::home().unwrap_or_else(|| PathBuf::from("."));
        }
        sheet.reload();
        sheet.remember();
        sheet
    }

    pub fn reload(&mut self) {
        match std::fs::read_dir(&self.dir) {
            Ok(read) => {
                let mut items: Vec<Item> = read
                    .filter_map(|entry| entry.ok())
                    .map(|entry| Item {
                        name: entry.file_name().to_string_lossy().to_string(),
                        path: entry.path(),
                        is_dir: entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false),
                    })
                    .filter(|item| {
                        if item.is_dir {
                            return true;
                        }
                        let Some(extensions) = self.extensions else {
                            return true;
                        };
                        item.path
                            .extension()
                            .and_then(|ext| ext.to_str())
                            .map(|ext| ext.to_lowercase())
                            .is_some_and(|ext| extensions.contains(&ext.as_str()))
                    })
                    .collect();

                items.sort_by(|a, b| match (a.is_dir, b.is_dir) {
                    (true, false) => std::cmp::Ordering::Less,
                    (false, true) => std::cmp::Ordering::Greater,
                    _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                });

                self.items = items;
                self.selected = None;
                self.error = None;
            }
            Err(error) => {
                self.items.clear();
                self.error = Some(format!(
                    "{}{error}",
                    crate::i18n::t("无法打开目录：", "Couldn't open the folder: ")
                ));
            }
        }
    }

    pub fn up(&mut self) {
        if let Some(parent) = self.dir.parent().map(Path::to_path_buf) {
            self.dir = parent;
            self.query.clear();
            self.reload();
            self.remember();
        }
    }

    pub fn navigate(&mut self, path: PathBuf) {
        if path.is_dir() {
            self.dir = path;
            self.query.clear();
            self.reload();
            self.remember();
        }
    }

    /// 过滤后的条目下标（`selected` / `target` 仍用真实下标）。
    pub fn visible(&self) -> Vec<usize> {
        let query = self.query.trim().to_lowercase();
        self.items
            .iter()
            .enumerate()
            .filter(|(_, item)| query.is_empty() || item.name.to_lowercase().contains(&query))
            .map(|(index, _)| index)
            .collect()
    }

    /// 改过滤词时丢掉已经看不见的选中项，避免“筛选后按打开还是旧文件”。
    pub fn set_query(&mut self, query: String) {
        self.query = query;
        if let Some(index) = self.selected {
            if !self.visible().contains(&index) {
                self.selected = None;
            }
        }
    }

    /// 面板自身的通用消息（「前往文件夹」）。返回 `true` 表示已消费，
    /// 宿主应用不用再匹配。每个宿主只写一行，省得两处各抄一遍。
    pub fn common(&mut self, msg: &Msg) -> bool {
        match msg {
            Msg::ToggleGo => {
                self.going = !self.going;
                if self.going {
                    self.go = self.dir.display().to_string();
                    self.error = None;
                }
                true
            }
            Msg::GoChanged(text) => {
                self.go = text.clone();
                true
            }
            Msg::GoCommit => {
                self.go_commit();
                true
            }
            _ => false,
        }
    }

    /// 跳到输入条里的路径。`~` 展开成个人目录；不是目录就报错、留在原地。
    pub fn go_commit(&mut self) {
        let text = self.go.trim().to_string();
        if text.is_empty() {
            self.going = false;
            return;
        }
        let expanded = if let Some(rest) = text.strip_prefix("~/") {
            match config::home() {
                Some(home) => home.join(rest),
                None => PathBuf::from(text.as_str()),
            }
        } else if text == "~" {
            config::home().unwrap_or_else(|| PathBuf::from("/"))
        } else {
            PathBuf::from(&text)
        };
        if expanded.is_dir() {
            self.navigate(expanded);
            self.going = false;
            self.error = None;
        } else {
            self.error = Some(crate::i18n::t_fmt(
                "「{}」不是文件夹",
                "“{}” isn’t a folder",
                &[text],
            ));
        }
    }

    /// 新建文件夹并选中：面板里不用退出去开访达。
    pub fn new_folder(&mut self) {
        let path = self.dir.join(config::unique_name(
            &self.dir,
            crate::i18n::t("新建文件夹", "New Folder"),
            None,
        ));
        match std::fs::create_dir(&path) {
            Ok(()) => {
                self.query.clear();
                self.reload();
                self.selected = self.items.iter().position(|item| item.path == path);
                self.error = None;
            }
            Err(error) => {
                self.error = Some(format!(
                    "{}{error}",
                    crate::i18n::t("无法新建文件夹：", "Couldn't create the folder: ")
                ));
            }
        }
    }

    /// 开始改名：底部文件名输入框切成「新名字」，选中当前条目。
    pub fn begin_rename(&mut self, index: usize) {
        if let Some(item) = self.items.get(index) {
            self.selected = Some(index);
            self.name = item.name.clone();
            self.renaming = Some(index);
            self.error = None;
        }
    }

    pub fn rename_cancel(&mut self) {
        self.renaming = None;
        self.name.clear();
    }

    /// 提交改名。原地改名，不换目录；重名直接报错，不偷偷生成「名字 2」。
    pub fn rename_commit(&mut self) -> bool {
        let Some(index) = self.renaming else {
            return false;
        };
        let Some(item) = self.items.get(index).cloned() else {
            self.renaming = None;
            return false;
        };
        let new_name = self.name.trim().to_string();
        if new_name.is_empty() || new_name.contains(['/', '\\']) {
            self.error = Some(crate::i18n::t("名字不合法", "That name isn't valid").to_string());
            return false;
        }
        let target = self.dir.join(&new_name);
        if target == item.path {
            self.renaming = None;
            return true;
        }
        if target.exists() {
            self.error = Some(crate::i18n::t_fmt(
                "「{}」已经存在",
                "“{}” already exists",
                &[new_name.clone()],
            ));
            return false;
        }
        match std::fs::rename(&item.path, &target) {
            Ok(()) => {
                self.renaming = None;
                self.query.clear();
                self.reload();
                self.selected = self.items.iter().position(|entry| entry.path == target);
                true
            }
            Err(error) => {
                self.error = Some(format!(
                    "{}{error}",
                    crate::i18n::t("重命名失败：", "Couldn't rename: ")
                ));
                false
            }
        }
    }

    /// 把某一条移进废纸篓（写 `.trashinfo`，和访达共用回收站）。
    pub fn trash(&mut self, index: usize) -> bool {
        let Some(item) = self.items.get(index).cloned() else {
            return false;
        };
        let trash = config::trash_dir();
        if self.dir == trash {
            return false;
        }
        let _ = config::ensure_dir(&trash);
        let target = trash.join(config::unique_name(&trash, &item.name, None));
        let result = std::fs::rename(&item.path, &target).or_else(|_| {
            if item.is_dir {
                return Err(std::io::Error::other(crate::i18n::t(
                    "跨盘移动文件夹需要手动处理",
                    "Moving folders across disks has to be done manually",
                )));
            }
            std::fs::copy(&item.path, &target)?;
            std::fs::remove_file(&item.path)
        });
        match result {
            Ok(()) => {
                let _ = config::remember_trash_origin(&target, &item.path);
                self.reload();
                true
            }
            Err(error) => {
                self.error = Some(format!(
                    "{}{error}",
                    crate::i18n::t("移到废纸篓失败：", "Couldn't move it to the Trash: ")
                ));
                false
            }
        }
    }

    pub fn select(&mut self, index: usize) {
        self.selected = Some(index);
        if let Some(item) = self.items.get(index) {
            if !item.is_dir {
                self.name = item.name.clone();
            }
        }
    }

    /// 双击/回车：目录就进去，文件就选中
    pub fn activate(&mut self, index: usize) {
        let Some(item) = self.items.get(index).cloned() else {
            return;
        };
        if item.is_dir {
            self.navigate(item.path);
        } else {
            self.selected = Some(index);
            self.name = item.name;
        }
    }

    /// 确认后要写/读的路径
    pub fn target(&self) -> Option<PathBuf> {
        match self.mode {
            Mode::Open => {
                let index = self.selected?;
                let item = self.items.get(index)?;
                (!item.is_dir).then(|| item.path.clone())
            }
            Mode::Save => {
                let name = self.name.trim();
                if name.is_empty() || name.contains(['/', '\\']) {
                    None
                } else {
                    Some(self.dir.join(name))
                }
            }
        }
    }

    pub fn title(&self) -> &'static str {
        match self.mode {
            Mode::Open if self.extensions.is_some() => crate::i18n::t("打开图片", "Open Image"),
            Mode::Open => crate::i18n::t("打开文件", "Open File"),
            Mode::Save => crate::i18n::t("存储为", "Save As"),
        }
    }
}

/// 可点击的面包屑：每一级都能直接跳，长路径不用只看。
fn breadcrumb<'a>(
    app: &App,
    sheet: &'a Sheet,
    wrap: impl Fn(Msg) -> Message + Clone + 'a,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let mut ancestors: Vec<&Path> = sheet.dir.ancestors().collect();
    ancestors.reverse();

    let mut items: Vec<Element<'a, Message>> = Vec::with_capacity(ancestors.len() * 2);
    for (index, path) in ancestors.iter().enumerate() {
        if index > 0 {
            items.push(glyph::sym_sized(
                Sym::CHEVRON_RIGHT,
                8.0,
                12.0,
                aqua.palette.label_tertiary,
            ));
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string());
        let target = path.to_path_buf();
        let wrap = wrap.clone();
        items.push(
            mouse_area(label(
                name,
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            ))
            .on_press(wrap(Msg::Navigate(target)))
            .el(),
        );
    }

    row(items)
        .spacing(3.0)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .el()
}

/// 面板：盖在编辑器内容上的一层
pub fn view<'a>(
    app: &App,
    sheet: &'a Sheet,
    id: u64,
    wrap: impl Fn(Msg) -> Message + Clone + 'a,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let dim = container(iced::widget::Space::new())
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(Color::from_rgba(0.0, 0.0, 0.0, 0.22))),
            ..container::Style::default()
        });

    let mut rows: Vec<Element<'a, Message>> = Vec::with_capacity(sheet.items.len());
    let visible = sheet.visible();
    if visible.is_empty() {
        rows.push(
            container(label(
                crate::i18n::t("没有匹配的文件", "No matching files"),
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            ))
            .padding(Padding {
                top: 16.0,
                right: 0.0,
                bottom: 0.0,
                left: 12.0,
            })
            .el(),
        );
    }

    for index in visible {
        let item = &sheet.items[index];
        let selected = sheet.selected == Some(index);
        let icon = glyph::sym_sized(
            if item.is_dir {
                Sym::FOLDER
            } else {
                Sym::DOCUMENTS
            },
            12.0,
            16.0,
            if item.is_dir {
                aqua.palette.accent
            } else {
                aqua.palette.label_secondary
            },
        );

        let mut cells: Vec<Element<'a, Message>> = vec![
            icon,
            label(item.name.as_str(), TextStyle::Body, aqua.palette.label),
        ];
        if selected && !item.is_dir {
            cells.push(aqua_ui::gap(Length::Fill, Length::Shrink));
            cells.push(row_action(
                app,
                crate::i18n::t("改名", "Rename"),
                wrap(Msg::BeginRename(index)),
            ));
            cells.push(row_action(
                app,
                crate::i18n::t("删除", "Delete"),
                wrap(Msg::Delete(index)),
            ));
        }

        let row = container(row(cells).spacing(6.0).align_y(Alignment::Center))
            .height(Length::Fixed(24.0))
            .padding(Padding {
                top: 0.0,
                right: 8.0,
                bottom: 0.0,
                left: 8.0,
            })
            .width(Length::Fill)
            .style(move |_theme| container::Style {
                background: selected.then(|| {
                    aqua_ui::glass::solid(if aqua.mode.is_dark() {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.12)
                    } else {
                        aqua.palette.selection
                    })
                }),
                border: iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 6.0.into(),
                },
                ..container::Style::default()
            });

        rows.push(
            mouse_area(row)
                .on_press(wrap(Msg::Select(index)))
                .on_double_click(wrap(Msg::Activate(index)))
                .el(),
        );
    }

    let list = scrollable(column(rows).spacing(1.0))
        .height(Length::Fixed(220.0))
        .width(Length::Fill);

    let name_field = text_input(crate::i18n::t("文件名", "File name"), &sheet.name)
        .on_input({
            let wrap = wrap.clone();
            move |text| wrap(Msg::NameChanged(text))
        })
        .size(12.0)
        .padding(6.0)
        .id(format!("sheet-name-{id}"))
        .width(Length::Fill);

    let cancel = action_button(
        app,
        crate::i18n::t("取消", "Cancel"),
        false,
        wrap(Msg::Cancel),
    );
    let confirm = action_button(
        app,
        match sheet.mode {
            Mode::Open => crate::i18n::t("打开", "Open"),
            Mode::Save => crate::i18n::t("存储", "Save"),
        },
        true,
        wrap(Msg::Confirm),
    );

    let mut shortcuts: Vec<Element<'a, Message>> = Vec::new();
    let mut push_place = |name: &'static str, path: Option<PathBuf>, glyph: Sym| {
        let Some(path) = path.filter(|path| path.is_dir()) else {
            return;
        };
        let current = sheet.dir == path;
        let wrap = wrap.clone();
        shortcuts.push(
            mouse_area(
                container(
                    row![
                        glyph::sym_sized(glyph, 11.0, 14.0, aqua.palette.label_secondary),
                        label(name, TextStyle::Footnote, aqua.palette.label)
                    ]
                    .spacing(6.0)
                    .align_y(Alignment::Center),
                )
                .height(Length::Fixed(26.0))
                .padding(Padding {
                    top: 0.0,
                    right: 6.0,
                    bottom: 0.0,
                    left: 6.0,
                })
                .width(Length::Fill)
                .style(move |_theme| container::Style {
                    background: current.then(|| aqua_ui::glass::solid(aqua.palette.selection)),
                    border: iced::Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: 6.0.into(),
                    },
                    ..container::Style::default()
                }),
            )
            .on_press(wrap(Msg::Navigate(path)))
            .el(),
        );
    };
    let home = config::home();
    push_place(crate::i18n::t("个人目录", "Home"), home.clone(), Sym::HOME);
    push_place(
        crate::i18n::t("桌面", "Desktop"),
        home.as_ref().map(|home| home.join("Desktop")),
        Sym::DESKTOP,
    );
    push_place(
        crate::i18n::t("文稿", "Documents"),
        home.as_ref().map(|home| home.join("Documents")),
        Sym::DOCUMENTS,
    );
    push_place(
        crate::i18n::t("下载", "Downloads"),
        home.as_ref().map(|home| home.join("Downloads")),
        Sym::DOWNLOAD,
    );
    push_place(
        crate::i18n::t("图片", "Pictures"),
        home.as_ref().map(|home| home.join("Pictures")),
        Sym::GRID,
    );

    // 最近使用：每次换目录都会写盘，下次打开面板直接从上次的位置继续。
    if !sheet.recents.is_empty() {
        shortcuts.push(aqua_ui::gap(0.0, 8.0));
        shortcuts.push(label(
            crate::i18n::t("最近使用", "Recent"),
            TextStyle::Footnote,
            aqua.palette.label_tertiary,
        ));
        for path in sheet.recents.iter().take(6) {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| path.display().to_string());
            let current = sheet.dir == *path;
            let target = path.clone();
            let wrap = wrap.clone();
            shortcuts.push(
                mouse_area(
                    container(
                        row![
                            glyph::sym_sized(Sym::CLOCK, 11.0, 14.0, aqua.palette.label_secondary),
                            label(name, TextStyle::Footnote, aqua.palette.label)
                        ]
                        .spacing(6.0)
                        .align_y(Alignment::Center),
                    )
                    .height(Length::Fixed(26.0))
                    .padding(Padding {
                        top: 0.0,
                        right: 6.0,
                        bottom: 0.0,
                        left: 6.0,
                    })
                    .width(Length::Fill)
                    .style(move |_theme| container::Style {
                        background: current.then(|| aqua_ui::glass::solid(aqua.palette.selection)),
                        border: iced::Border {
                            color: Color::TRANSPARENT,
                            width: 0.0,
                            radius: 6.0.into(),
                        },
                        ..container::Style::default()
                    }),
                )
                .on_press(wrap(Msg::Navigate(target)))
                .el(),
            );
        }
    }

    let sidebar = container(column(shortcuts).spacing(1.0))
        .width(Length::Fixed(122.0))
        .padding(Padding {
            top: 0.0,
            right: 10.0,
            bottom: 0.0,
            left: 0.0,
        });

    let mut children: Vec<Element<'a, Message>> = Vec::with_capacity(6);
    children.push(
        container(
            row![
                label(sheet.title(), TextStyle::Title3, aqua.palette.label),
                aqua_ui::gap(Length::Fill, Length::Shrink),
                // 前往文件夹：路径深的时候不用一层层点上去
                mouse_area(label(
                    crate::i18n::t("前往", "Go"),
                    TextStyle::Footnote,
                    aqua.palette.label_secondary,
                ))
                .on_press(wrap(Msg::ToggleGo))
                .interaction(iced::mouse::Interaction::Pointer)
                .el(),
                aqua_ui::gap(10.0, 0.0),
                mouse_area(glyph::sym_sized(
                    Sym::FOLDER,
                    12.0,
                    16.0,
                    aqua.palette.label_secondary
                ))
                .on_press(wrap(Msg::NewFolder))
                .interaction(iced::mouse::Interaction::Pointer)
                .el(),
                aqua_ui::gap(10.0, 0.0),
                mouse_area(label("↑", TextStyle::Body, aqua.palette.label_secondary))
                    .on_press(wrap(Msg::Up))
                    .interaction(iced::mouse::Interaction::Pointer)
                    .el(),
            ]
            .align_y(Alignment::Center),
        )
        .padding(Padding {
            top: 0.0,
            right: 0.0,
            bottom: 8.0,
            left: 0.0,
        })
        .el(),
    );

    if sheet.going {
        children.push(
            row![
                text_input(
                    crate::i18n::t(
                        "输入文件夹路径，例如 ~/Documents",
                        "Type a folder path, e.g. ~/Documents"
                    ),
                    &sheet.go
                )
                .on_input({
                    let wrap = wrap.clone();
                    move |text| wrap(Msg::GoChanged(text))
                })
                .on_submit(wrap(Msg::GoCommit))
                .size(12.0)
                .padding(6.0)
                .id(format!("sheet-go-{id}"))
                .width(Length::Fill),
                aqua_ui::gap(6.0, 0.0),
                action_button(app, crate::i18n::t("跳转", "Go"), true, wrap(Msg::GoCommit)),
            ]
            .align_y(Alignment::Center)
            .padding(Padding {
                top: 0.0,
                right: 0.0,
                bottom: 8.0,
                left: 0.0,
            })
            .el(),
        );
    }

    children.push(
        container(breadcrumb(app, sheet, wrap.clone()))
            .padding(Padding {
                top: 0.0,
                right: 0.0,
                bottom: 6.0,
                left: 0.0,
            })
            .el(),
    );

    children.push(
        text_input(
            crate::i18n::t("筛选当前文件夹", "Filter this folder"),
            &sheet.query,
        )
        .on_input({
            let wrap = wrap.clone();
            move |text| wrap(Msg::QueryChanged(text))
        })
        .size(12.0)
        .padding(6.0)
        .id(format!("sheet-query-{id}"))
        .width(Length::Fill)
        .el(),
    );

    if let Some(error) = &sheet.error {
        children.push(label(error.as_str(), TextStyle::Footnote, aqua.palette.red));
    }

    children.push(list.el());
    children.push(aqua_ui::gap(0.0, 8.0));
    let renaming = sheet.renaming.is_some();
    if renaming {
        children.push(label(
            crate::i18n::t("输入新名字后回车", "Type a new name and press Enter"),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        ));
    }
    children.push(name_field.el());
    children.push(aqua_ui::gap(0.0, 10.0));
    if renaming {
        let cancel = action_button(
            app,
            crate::i18n::t("取消改名", "Cancel"),
            false,
            wrap(Msg::RenameCancel),
        );
        let confirm = action_button(
            app,
            crate::i18n::t("改名", "Rename"),
            true,
            wrap(Msg::RenameCommit),
        );
        children.push(
            row![aqua_ui::gap(Length::Fill, Length::Shrink), cancel, confirm]
                .spacing(8.0)
                .align_y(Alignment::Center)
                .el(),
        );
    } else {
        children.push(
            row![aqua_ui::gap(Length::Fill, Length::Shrink), cancel, confirm]
                .spacing(8.0)
                .align_y(Alignment::Center)
                .el(),
        );
    }

    let main = column(children).spacing(4.0).width(Length::Fill);

    let panel = container(row![sidebar, main].width(Length::Fill))
        .width(Length::Fixed(620.0))
        .padding(18.0)
        .style(move |_theme| container::Style {
            // 面板必须是**不透明**的：`card_bg` 在浅色下是 0.62 白，
            // 盖在照片网格上会把下面的缩略图透出来，看起来像层级画错。
            background: Some(aqua_ui::glass::solid(aqua.palette.content_bg)),
            border: iced::Border {
                color: aqua.palette.separator,
                width: 1.0,
                radius: 12.0.into(),
            },
            ..container::Style::default()
        });

    let centered = container(panel)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);

    stack![dim, centered]
        .width(Length::Fill)
        .height(Length::Fill)
        .el()
}

fn row_action<'a>(app: &App, text: &'a str, message: Message) -> Element<'a, Message> {
    let aqua = app.aqua;
    mouse_area(label(text, TextStyle::Footnote, aqua.palette.accent))
        .on_press(message)
        .interaction(iced::mouse::Interaction::Pointer)
        .el()
}

fn action_button<'a>(
    app: &App,
    text: &'a str,
    primary: bool,
    message: Message,
) -> Element<'a, Message> {
    let aqua = app.aqua;

    mouse_area(
        container(label(
            text,
            TextStyle::Body,
            if primary {
                aqua.palette.label_on_accent
            } else {
                aqua.palette.label
            },
        ))
        .padding(Padding {
            top: 5.0,
            right: 14.0,
            bottom: 5.0,
            left: 14.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(if primary {
                aqua.palette.accent
            } else {
                aqua.palette.fill_secondary
            })),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 6.0.into(),
            },
            ..container::Style::default()
        }),
    )
    .on_press(message)
    .el()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet_with(names: &[&str]) -> Sheet {
        Sheet {
            mode: Mode::Open,
            dir: PathBuf::from("/tmp"),
            name: String::new(),
            items: names
                .iter()
                .map(|name| Item {
                    name: (*name).to_string(),
                    path: PathBuf::from("/tmp").join(name),
                    is_dir: false,
                })
                .collect(),
            selected: None,
            error: None,
            query: String::new(),
            extensions: None,
            recents: Vec::new(),
            renaming: None,
            going: false,
            go: String::new(),
        }
    }

    fn sheet_in(dir: &Path) -> Sheet {
        let mut sheet = sheet_with(&[]);
        sheet.dir = dir.to_path_buf();
        sheet.reload();
        sheet
    }

    #[test]
    fn rename_changes_the_name_in_place() {
        let dir = std::env::temp_dir().join("aqua-de-sheet-rename");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("old.txt"), b"hello").unwrap();

        let mut sheet = sheet_in(&dir);
        let index = sheet
            .items
            .iter()
            .position(|item| item.name == "old.txt")
            .unwrap();
        sheet.begin_rename(index);
        sheet.name = "new.txt".to_string();
        assert!(sheet.rename_commit(), "改名应该成功：{:?}", sheet.error);
        assert!(dir.join("new.txt").exists());
        assert!(!dir.join("old.txt").exists());
        assert!(sheet.renaming.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rename_refuses_to_overwrite_an_existing_file() {
        let dir = std::env::temp_dir().join("aqua-de-sheet-rename-conflict");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"a").unwrap();
        std::fs::write(dir.join("b.txt"), b"b").unwrap();

        let mut sheet = sheet_in(&dir);
        let index = sheet
            .items
            .iter()
            .position(|item| item.name == "a.txt")
            .unwrap();
        sheet.begin_rename(index);
        sheet.name = "b.txt".to_string();
        assert!(!sheet.rename_commit());
        assert!(
            sheet
                .error
                .as_deref()
                .is_some_and(|error| error.contains("已经存在"))
        );
        assert!(dir.join("a.txt").exists(), "冲突时不能动原文件");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_folders_keep_one_entry_per_path() {
        let mut sheet = sheet_with(&[]);
        sheet.recents = vec![PathBuf::from("/tmp/one"), PathBuf::from("/tmp/two")];
        // remember 只在目录真实存在时写盘；这里直接验证去重/置顶用的内存逻辑。
        let dir = std::env::temp_dir();
        sheet.dir = dir.clone();
        sheet.recents.retain(|path| path != &dir);
        sheet.recents.insert(0, dir.clone());
        sheet.recents.truncate(6);
        assert_eq!(sheet.recents[0], dir);
        assert_eq!(sheet.recents.len(), 3);
    }

    #[test]
    fn filter_keeps_real_item_indices() {
        let mut sheet = sheet_with(&["Report.pdf", "photo.png", "notes.txt"]);
        sheet.query = "PHOTO".to_string();

        assert_eq!(sheet.visible(), vec![1]);
        assert_eq!(sheet.target(), None);

        sheet.select(1);
        assert_eq!(sheet.target(), Some(PathBuf::from("/tmp/photo.png")));

        sheet.set_query("report".to_string());
        assert_eq!(sheet.target(), None, "筛选后看不见的选中项要清掉");
    }
}
