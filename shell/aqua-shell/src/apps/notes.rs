//! 备忘录：一个文件夹里的 Markdown 便签，边打边存。
//!
//! 存储就是 `配置目录/Notes/*.md`——用别的编辑器打开、往里面丢文件、
//! 删文件，备忘录这边刷新一下就能看到。没有数据库，也就没有导出/迁移问题。

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use aqua_theme::TextStyle;
use aqua_ui::glyph::{self, Sym};
use aqua_ui::{IntoElement, label};
use iced::advanced::text::Position;
use iced::widget::{column, container, mouse_area, row, scrollable, stack, text_editor, text_input};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Message};
use crate::apps::sheet;
use crate::config;
use crate::i18n::t;

pub struct Item {
    pub path: PathBuf,
    pub title: String,
    pub preview: String,
    pub modified: SystemTime,
    /// 便签正文里的 `#标签`（`# 标题` 不算）。
    pub tags: Vec<String>,
}

pub struct Model {
    pub items: Vec<Item>,
    pub selected: Option<usize>,
    pub content: text_editor::Content,
    pub dirty: bool,
    /// 状态栏的字数（P2-3）。`content.text()` 会整份复制，不能每帧算；
    /// 只在装载便签和编辑后（`refresh_current_meta` 那份文本上）顺带更新。
    pub chars: usize,
    pub status: Option<String>,
    /// 侧栏搜索：按标题/预览过滤；选中索引仍是 `items` 的真实下标。
    pub query: String,
    /// 当前文件夹；`Notes` 根目录或它下面的一层子目录。
    pub folder: PathBuf,
    /// `Notes` 下的一层子目录。
    pub folders: Vec<PathBuf>,
    /// 标签筛选；`None` 是全部。
    pub tag_filter: Option<String>,
    /// Markdown 预览（只读渲染）。
    pub preview: bool,
    /// 正在重命名的文件夹（原路径 + 草稿名）
    pub folder_edit: Option<(PathBuf, String)>,
    /// 等待确认删除的文件夹
    pub folder_delete: Option<PathBuf>,
    /// 「从文件插入图片」的文件面板（和编辑器 / 照片共用 `apps::sheet`）
    pub sheet: Option<sheet::Sheet>,
    /// 右键菜单里「移动到文件夹」的候选（下标 → 路径），`Command` 带不了 `PathBuf`
    pub move_targets: Vec<PathBuf>,
    /// 正在被拖动的便签悬在哪个文件夹上（高亮）。
    pub drop_target: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Select(usize),
    QueryChanged(String),
    Edit(text_editor::Action),
    New,
    Delete,
    Save,
    Reload,
    OpenFolder(PathBuf),
    NewFolder,
    RenameFolder,
    DeleteFolder,
    FolderNameChanged(String),
    SaveFolder,
    CancelFolder,
    ConfirmDeleteFolder,
    FilterTag(Option<String>),
    TogglePreview,
    /// 预览里点清单项：切换第 N 行的 `- [ ]` / `- [x]`
    ToggleTask(usize),
    InsertImage,
    /// 从文件选择图片插入：不再只认剪贴板
    InsertImageFromFile,
    /// 文件面板里的一条消息
    Sheet(sheet::Msg),
    /// 右键某条便签：菜单要列出「移动到文件夹」
    Context(usize),
    /// 按住便签：候选拖动起点（真拖动由 App 按指针位移判定）
    BeginDrag(usize),
    /// 拖动中悬停到某个文件夹行（`None` = 离开）
    DragOver(Option<PathBuf>),
    /// 把选中的便签移到这个文件夹
    MoveToFolder(PathBuf),
    OpenAttachment(usize),
    /// 工具栏插入 Markdown 结构（标题 / 列表 / 引用 / 清单 / 粗体 / 斜体）
    Markdown(MarkdownStyle),
}

/// 工具栏能插入的 Markdown 结构。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkdownStyle {
    Heading,
    List,
    Quote,
    Task,
    Bold,
    Italic,
}

impl MarkdownStyle {
    /// 行首前缀；`None` 表示成对包裹行内文字。
    fn prefix(self) -> Option<&'static str> {
        match self {
            Self::Heading => Some("## "),
            Self::List => Some("- "),
            Self::Quote => Some("> "),
            Self::Task => Some("- [ ] "),
            Self::Bold | Self::Italic => None,
        }
    }

    fn marker(self) -> &'static str {
        match self {
            Self::Bold => "**",
            Self::Italic => "_",
            _ => "",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Heading => crate::i18n::t("标题", "Heading"),
            Self::List => crate::i18n::t("列表", "List"),
            Self::Quote => crate::i18n::t("引用", "Quote"),
            Self::Task => crate::i18n::t("清单", "Checklist"),
            Self::Bold => crate::i18n::t("粗体", "Bold"),
            Self::Italic => crate::i18n::t("斜体", "Italic"),
        }
    }
}

/// 便签里引用的一个附件（Markdown 图片 / 链接）。
#[derive(Debug, Clone, PartialEq)]
pub struct Attachment {
    pub label: String,
    pub path: PathBuf,
    pub is_image: bool,
}

impl Model {
    pub fn new() -> Self {
        let dir = config::notes_dir();
        let dir_error = config::ensure_dir(&dir).err().map(|error| {
            crate::i18n::t_fmt(
                "无法创建便签目录：{}",
                "Could not create the notes folder: {}",
                &[error.to_string()],
            )
        });

        let mut model = Self {
            items: Vec::new(),
            selected: None,
            content: text_editor::Content::new(),
            dirty: false,
            chars: 0,
            status: None,
            query: String::new(),
            folder: dir,
            folders: Vec::new(),
            tag_filter: None,
            preview: false,
            folder_edit: None,
            folder_delete: None,
            sheet: None,
            move_targets: Vec::new(),
            drop_target: None,
        };

        model.reload();

        let welcome_error = if model.items.is_empty() {
            model.create_welcome()
        } else {
            model.select(0);
            None
        };

        // reload / select 成功时会把 status 清空，所以失败提示要在它们之后再落。
        model.status = welcome_error.or(dir_error);

        model
    }

    /// 首次启动的欢迎便签。写不进去要让人看见，不能只留一个空列表。
    fn create_welcome(&mut self) -> Option<String> {
        let path =
            config::notes_dir().join(crate::i18n::t("欢迎使用备忘录.md", "Welcome to Notes.md"));
        let text = crate::i18n::t(
            "# 欢迎使用备忘录\n\n· 左边是便签列表，点一下就切换。\n· 打字会自动保存到配置目录的 Notes 文件夹。\n· 侧栏可以建文件夹，把便签分门别类。\n· 这里写的是纯 Markdown，用文本编辑打开也一样。\n",
            "# Welcome to Notes\n\n· The list on the left holds your notes; click one to switch.\n· Typing saves automatically to the Notes folder in the config directory.\n· Use the sidebar to create folders and organise your notes.\n· Everything is plain Markdown, so you can open it in TextEdit too.\n",
        );
        let error = crate::atomic::write(&path, text.as_bytes())
            .err()
            .map(|error| {
                crate::i18n::t_fmt(
                    "无法创建欢迎便签：{}",
                    "Could not create the welcome note: {}",
                    &[error.to_string()],
                )
            });
        self.folder = config::notes_dir();
        self.reload();
        if let Some(index) = self.items.iter().position(|item| item.path == path) {
            self.select(index);
        }
        error
    }

    fn refresh_folders(&mut self) {
        self.folders = scan_folders(&config::notes_dir());
    }

    /// 切到某个文件夹；目录不存在时退回 `Notes` 根目录。
    pub fn open_folder(&mut self, folder: PathBuf) {
        self.flush();
        self.folder = if folder.is_dir() {
            folder
        } else {
            config::notes_dir()
        };
        self.query.clear();
        self.tag_filter = None;
        self.selected = None;
        self.reload();
        if !self.items.is_empty() {
            self.select(0);
        } else {
            self.content = text_editor::Content::new();
            self.chars = 0;
        }
    }

    pub fn new_folder(&mut self) {
        self.flush();
        let root = config::notes_dir();
        let _ = config::ensure_dir(&root);
        let name = config::unique_name(&root, crate::i18n::t("新建文件夹", "New Folder"), None);
        let path = root.join(name);
        match std::fs::create_dir_all(&path) {
            Ok(()) => self.open_folder(path),
            Err(error) => {
                self.status = Some(format!(
                    "{}{error}",
                    crate::i18n::t("新建文件夹失败：", "Couldn't create the folder: ")
                ))
            }
        }
    }

    pub fn begin_rename_folder(&mut self) {
        if self.folder == config::notes_dir() {
            return;
        }
        let name = self
            .folder
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        self.folder_delete = None;
        self.folder_edit = Some((self.folder.clone(), name));
    }

    pub fn begin_delete_folder(&mut self) {
        if self.folder == config::notes_dir() {
            return;
        }
        self.folder_edit = None;
        self.folder_delete = Some(self.folder.clone());
    }

    pub fn cancel_folder_action(&mut self) {
        self.folder_edit = None;
        self.folder_delete = None;
    }

    pub fn set_folder_name(&mut self, name: String) {
        if let Some((_, draft)) = self.folder_edit.as_mut() {
            *draft = name;
        }
    }

    pub fn save_folder_rename(&mut self) {
        let Some((original, name)) = self.folder_edit.take() else {
            return;
        };
        let name = name.trim();
        if name.is_empty() || name.contains(['/', '\\']) || name == "." || name == ".." {
            self.status = Some(
                crate::i18n::t(
                    "文件夹名不能为空，也不能包含路径分隔符",
                    "The folder name can’t be empty or contain slashes",
                )
                .to_string(),
            );
            self.folder_edit = Some((original, name.to_string()));
            return;
        }
        let root = config::notes_dir();
        let target = root.join(name);
        if target == original {
            return;
        }
        if target.exists() {
            self.status = Some(crate::i18n::t_fmt(
                "已经有叫「{}」的文件夹了",
                "A folder named “{}” already exists",
                &[name.to_string()],
            ));
            self.folder_edit = Some((original, name.to_string()));
            return;
        }
        match std::fs::rename(&original, &target) {
            Ok(()) => {
                if self.folder == original {
                    self.folder = target.clone();
                }
                self.refresh_folders();
                self.status = Some(crate::i18n::t_fmt(
                    "文件夹已重命名为「{}」",
                    "Renamed the folder to “{}”",
                    &[name.to_string()],
                ));
            }
            Err(error) => {
                self.status = Some(format!(
                    "{}{error}",
                    crate::i18n::t("重命名失败：", "Couldn't rename the folder: ")
                ));
                self.folder_edit = Some((original, name.to_string()));
            }
        }
    }

    pub fn confirm_delete_folder(&mut self) {
        let Some(folder) = self.folder_delete.take() else {
            return;
        };
        let root = config::notes_dir();
        if folder == root {
            return;
        }
        let Some(name) = folder
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
        else {
            return;
        };
        let trash = config::trash_dir();
        if let Err(error) = config::ensure_dir(&trash) {
            self.status = Some(format!(
                "{}{error}",
                crate::i18n::t("废纸篓目录创建失败：", "Couldn't create the Trash folder: ")
            ));
            return;
        }
        let target = trash.join(config::unique_name(&trash, &name, None));
        if let Err(error) = std::fs::rename(&folder, &target) {
            self.status = Some(format!(
                "{}{error}",
                crate::i18n::t("移到废纸篓失败：", "Couldn't move it to the Trash: ")
            ));
            return;
        }
        if !cfg!(test) {
            let _ = config::remember_trash_origin(&target, &folder);
        }
        self.status = Some(crate::i18n::t_fmt(
            "文件夹「{}」已移到废纸篓",
            "Moved the folder “{}” to the Trash",
            &[name],
        ));
        if self.folder == folder {
            self.open_folder(root);
        } else {
            self.refresh_folders();
        }
    }

    pub fn reload(&mut self) {
        let dir = self.folder.clone();
        let _ = config::ensure_dir(&dir);
        self.refresh_folders();

        let mut items: Vec<Item> = std::fs::read_dir(&dir)
            .map(|read| {
                read.filter_map(|entry| entry.ok())
                    .filter_map(|entry| {
                        let path = entry.path();
                        if path.extension().map(|ext| ext != "md").unwrap_or(true) {
                            return None;
                        }

                        let text = std::fs::read_to_string(&path).unwrap_or_default();
                        let title = text
                            .lines()
                            .map(str::trim)
                            .find(|line| !line.is_empty())
                            .map(|line| line.trim_start_matches('#').trim().to_string())
                            .filter(|line| !line.is_empty())
                            .unwrap_or_else(|| {
                                path.file_stem()
                                    .map(|stem| stem.to_string_lossy().to_string())
                                    .unwrap_or_else(|| {
                                        crate::i18n::t("未命名", "Untitled").to_string()
                                    })
                            });

                        let preview = text
                            .lines()
                            .map(str::trim)
                            .filter(|line| !line.is_empty() && !line.starts_with('#'))
                            .next()
                            .unwrap_or("")
                            .chars()
                            .take(40)
                            .collect::<String>();

                        Some(Item {
                            modified: entry
                                .metadata()
                                .ok()
                                .and_then(|meta| meta.modified().ok())
                                .unwrap_or(SystemTime::UNIX_EPOCH),
                            path,
                            title,
                            preview,
                            tags: parse_tags(&text),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        items.sort_by(|a, b| b.modified.cmp(&a.modified));
        self.items = items;

        if let Some(selected) = self.selected {
            if selected >= self.items.len() {
                self.selected = self.items.len().checked_sub(1);
            }
        }
    }

    pub fn select(&mut self, index: usize) {
        if self.selected == Some(index) {
            return;
        }
        self.flush();

        let Some(item) = self.items.get(index) else {
            return;
        };

        match std::fs::read_to_string(&item.path) {
            Ok(text) => {
                self.content = text_editor::Content::with_text(&text);
                // 文本已经在手上：字数顺手算掉，view 里不必再复制一遍（P2-3）。
                self.chars = text.chars().count();
                self.selected = Some(index);
                self.dirty = false;
                self.status = None;
            }
            Err(error) => {
                self.status = Some(format!(
                    "{}{error}",
                    crate::i18n::t("打不开便签：", "Couldn't open the note: ")
                ));
            }
        }
    }

    pub fn current_path(&self) -> Option<PathBuf> {
        self.selected
            .and_then(|index| self.items.get(index))
            .map(|item| item.path.clone())
    }

    /// `(真实下标, 条目)`，按标题/预览做大小写不敏感过滤，再按标签筛。
    pub fn filtered(&self) -> Vec<(usize, &Item)> {
        let query = self.query.trim().to_lowercase();
        self.items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                query.is_empty()
                    || item.title.to_lowercase().contains(&query)
                    || item.preview.to_lowercase().contains(&query)
            })
            .filter(|(_, item)| match &self.tag_filter {
                Some(tag) => item.tags.iter().any(|item_tag| item_tag == tag),
                None => true,
            })
            .collect()
    }

    /// 当前文件夹里出现过的标签（按出现次数降序、同次数按名字）。
    pub fn all_tags(&self) -> Vec<(String, usize)> {
        let mut counts: std::collections::BTreeMap<String, usize> =
            std::collections::BTreeMap::new();
        for item in &self.items {
            for tag in &item.tags {
                *counts.entry(tag.clone()).or_insert(0) += 1;
            }
        }
        let mut list: Vec<(String, usize)> = counts.into_iter().collect();
        list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        list
    }

    pub fn set_tag_filter(&mut self, tag: Option<String>) {
        self.tag_filter = tag.filter(|tag| !tag.trim().is_empty());
    }

    pub fn toggle_preview(&mut self) {
        self.flush();
        self.preview = !self.preview;
    }

    pub fn preview(&self) -> bool {
        self.preview
    }

    /// 当前便签引用的附件（Markdown 图片 / 链接），相对路径按便签所在目录解析。
    pub fn attachments(&self) -> Vec<Attachment> {
        let base = self
            .current_path()
            .and_then(|path| path.parent().map(|parent| parent.to_path_buf()))
            .unwrap_or_else(|| self.folder.clone());
        markdown_refs(&self.content.text())
            .into_iter()
            .map(|(label, raw, is_image)| {
                let path = PathBuf::from(&raw);
                let path = if path.is_absolute() {
                    path
                } else {
                    base.join(path)
                };
                Attachment {
                    label,
                    path,
                    is_image,
                }
            })
            .collect()
    }

    /// 在正文末尾追加一段文本（插入图片 / 附件链接用）。
    ///
    /// iced 的 `text_editor::Content` 没有「按区间替换」的公开 API，但有
    /// `Move(DocumentEnd)` + `Insert(char)`：一段一段插进去，光标停在末尾，
    /// 编辑器状态不会像整段重建那样丢历史。
    pub fn append_text(&mut self, text: &str) {
        if self.current_path().is_none() {
            return;
        }
        self.content
            .perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
        for ch in text.chars() {
            self.content
                .perform(text_editor::Action::Edit(text_editor::Edit::Insert(ch)));
        }
        self.dirty = true;
        self.flush();
        self.refresh_current_meta();
    }

    /// 打开「从文件插入图片」的面板：以前只能读剪贴板，现在也能挑文件。
    pub fn open_image_sheet(&mut self) {
        let start = config::home()
            .map(|home| home.join("Pictures"))
            .filter(|dir| dir.is_dir())
            .unwrap_or_else(config::notes_dir);
        self.sheet = Some(sheet::Sheet::open_matching(
            start,
            &["png", "jpg", "jpeg", "gif", "webp", "bmp", "heic"],
        ));
    }

    /// 把选中的图片复制进 `Notes/Attachments` 并插到正文末尾。
    pub fn insert_image_from_path(&mut self, source: &Path) {
        let looks_like_image = source
            .extension()
            .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
            .is_some_and(|ext| {
                matches!(
                    ext.as_str(),
                    "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "heic"
                )
            });
        if !looks_like_image {
            self.status = Some(crate::i18n::t(
                "只能插入图片文件",
                "Only image files can be inserted",
            )
            .to_string());
            return;
        }
        let dir = config::notes_dir().join("Attachments");
        if let Err(error) = config::ensure_dir(&dir) {
            self.status = Some(crate::i18n::t_fmt(
                "无法创建附件目录：{}",
                "Could not create the attachments folder: {}",
                &[error.to_string()],
            ));
            return;
        }
        let Some(name) = source.file_name().map(|name| name.to_string_lossy().to_string())
        else {
            return;
        };
        let stem = source
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())
            .unwrap_or_else(|| name.clone());
        let ext = source
            .extension()
            .map(|ext| ext.to_string_lossy().to_string());
        let file_name = config::unique_name(&dir, &stem, ext.as_deref());
        let target = dir.join(&file_name);
        if let Err(error) = std::fs::copy(source, &target) {
            self.status = Some(crate::i18n::t_fmt(
                "复制图片失败：{}",
                "Could not copy the image: {}",
                &[error.to_string()],
            ));
            return;
        }
        let markdown = format!("\n![{stem}](attachments/{file_name})\n");
        self.append_text(&markdown);
        self.status = Some(crate::i18n::t_fmt("已插入 {}", "Inserted {}", &[name]));
    }

    /// 面板消息：返回 true 表示这条已经被便签吃掉了。
    pub fn sheet_message(&mut self, msg: &sheet::Msg) -> bool {
        let Some(panel) = self.sheet.as_mut() else {
            return false;
        };
        if panel.common(msg) {
            return true;
        }
        match msg {
            sheet::Msg::Confirm => {
                let target = panel.target();
                self.sheet = None;
                if let Some(target) = target {
                    self.insert_image_from_path(&target);
                }
            }
            sheet::Msg::Cancel => self.sheet = None,
            _ => {}
        }
        true
    }

    /// 把当前便签移到另一个文件夹：应用内就能整理，不必去文件系统里搬。
    pub fn move_current_to(&mut self, folder: &Path) {
        let Some(path) = self.current_path() else {
            return;
        };
        if path.parent() == Some(folder) {
            return;
        }
        if !folder.is_dir() {
            self.status = Some(crate::i18n::t("目标文件夹不在了", "That folder is gone").to_string());
            return;
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        let target = folder.join(config::unique_name(folder, &name, None));
        if let Err(error) = std::fs::rename(&path, &target) {
            self.status = Some(crate::i18n::t_fmt(
                "移动失败：{}",
                "Couldn't move the note: {}",
                &[error.to_string()],
            ));
            return;
        }
        self.dirty = false;
        self.folder = folder.to_path_buf();
        self.folders = scan_folders(&config::notes_dir());
        self.reload();
        if let Some(index) = self.items.iter().position(|item| item.path == target) {
            self.selected = None;
            self.select(index);
        }
        self.status = Some(crate::i18n::t_fmt(
            "已移到 {}",
            "Moved to {}",
            &[folder
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| folder.display().to_string())],
        ));
    }

    /// 右键菜单要列的目标：根目录 + 所有子文件夹，去掉当前所在的那个。
    pub fn move_targets(&self) -> Vec<(String, PathBuf)> {
        let root = config::notes_dir();
        let current = self
            .current_path()
            .and_then(|path| path.parent().map(|parent| parent.to_path_buf()));
        let mut out: Vec<(String, PathBuf)> = Vec::new();
        if current.as_deref() != Some(root.as_path()) {
            out.push((crate::i18n::t("备忘录", "Notes").to_string(), root.clone()));
        }
        for folder in &self.folders {
            if current.as_deref() == Some(folder.as_path()) {
                continue;
            }
            let name = folder
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            out.push((name, folder.clone()));
        }
        out
    }

    /// 工具栏插入 Markdown：标题/列表/引用/清单插在行首，粗体/斜体成对包裹，
    /// 光标落在中间直接接着打字。
    pub fn insert_markdown(&mut self, style: MarkdownStyle) {
        if self.current_path().is_none() {
            return;
        }
        let cursor = self.content.cursor();
        let position = cursor.selection.unwrap_or(cursor.position);

        if let Some(prefix) = style.prefix() {
            self.content.move_to(text_editor::Cursor {
                position: Position {
                    line: position.line,
                    index: 0,
                },
                selection: None,
            });
            self.insert_chars(prefix);
        } else {
            let marker = style.marker();
            // 先插闭合标记，再回到原位置插开头，光标自然落在两者之间。
            self.content.move_to(text_editor::Cursor {
                position: cursor.position,
                selection: None,
            });
            self.insert_chars(marker);
            self.content.move_to(text_editor::Cursor {
                position: cursor.position,
                selection: None,
            });
            self.insert_chars(marker);
        }

        self.dirty = true;
        self.flush();
        self.refresh_current_meta();
    }

    fn insert_chars(&mut self, text: &str) {
        for ch in text.chars() {
            self.content
                .perform(text_editor::Action::Edit(text_editor::Edit::Insert(ch)));
        }
    }

    /// 把当前便签的标题 / 预览 / 标签从正文重算（编辑后调用）。
    fn refresh_current_meta(&mut self) {
        let text = self.content.text();
        // 状态栏的字数就在这份文本上顺手算掉（P2-3）：这份拷贝本来就要做
        // （标题/预览/标签都从它来），view 里不必每帧再来一次全量复制。
        self.chars = text.chars().count();
        let Some(index) = self.selected else {
            return;
        };
        let Some(item) = self.items.get_mut(index) else {
            return;
        };
        item.title = text
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map(|line| line.trim_start_matches('#').trim().to_string())
            .filter(|line| !line.is_empty())
            .unwrap_or_else(|| item.title.clone());
        item.preview = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .next()
            .unwrap_or("")
            .chars()
            .take(40)
            .collect();
        item.tags = parse_tags(&text);
    }

    /// 有修改就写回（切换便签、关窗前都调一下）
    pub fn flush(&mut self) {
        if !self.dirty {
            return;
        }

        let Some(path) = self.current_path() else {
            return;
        };

        match crate::atomic::write_with_backup(&path, self.content.text().as_bytes()) {
            Ok(()) => {
                self.dirty = false;
                self.status = None;
            }
            Err(error) => {
                self.status = Some(format!(
                    "{}{error}",
                    crate::i18n::t("保存失败：", "Couldn't save: ")
                ));
            }
        }
    }

    pub fn edit(&mut self, action: text_editor::Action) {
        self.content.perform(action);
        self.dirty = true;

        // 边打边存：便签很小，一次写几十字节，比「忘记存」便宜
        self.flush();
        self.refresh_current_meta();
    }

    /// 预览里点了一下清单项：把那一行的 `- [ ]` / `- [x]` 翻过来，立刻落盘。
    pub fn toggle_task(&mut self, line: usize) {
        let text = self.content.text();
        let mut segments: Vec<String> = text.split_inclusive('\n').map(str::to_string).collect();
        let Some(segment) = segments.get_mut(line) else {
            return;
        };
        let (body, newline) = match segment.strip_suffix('\n') {
            Some(body) => (body.to_string(), "\n"),
            None => (segment.clone(), ""),
        };
        let indent = body.len() - body.trim_start().len();
        let trimmed = &body[indent..];
        let toggled = if let Some(rest) = trimmed.strip_prefix("- [ ] ") {
            format!("- [x] {rest}")
        } else if let Some(rest) = trimmed.strip_prefix("- [x] ") {
            format!("- [ ] {rest}")
        } else if let Some(rest) = trimmed.strip_prefix("* [ ] ") {
            format!("* [x] {rest}")
        } else if let Some(rest) = trimmed.strip_prefix("* [x] ") {
            format!("* [ ] {rest}")
        } else {
            return;
        };
        *segment = format!("{}{toggled}{newline}", &body[..indent]);

        self.content = text_editor::Content::with_text(&segments.concat());
        self.dirty = true;
        self.flush();
        self.refresh_current_meta();
    }

    pub fn new_note(&mut self) {
        self.flush();
        let dir = self.folder.clone();
        let _ = config::ensure_dir(&dir);
        let name = config::unique_name(&dir, crate::i18n::t("新建便签", "New Note"), Some("md"));
        let path = dir.join(name);

        let seed = crate::i18n::t("# 新建便签\n\n", "# New Note\n\n");
        if crate::atomic::write(&path, seed.as_bytes()).is_ok() {
            self.reload();
            if let Some(index) = self.items.iter().position(|item| item.path == path) {
                self.selected = None;
                self.select(index);
            }
        }
    }

    pub fn delete_note(&mut self) {
        let Some(path) = self.current_path() else {
            return;
        };

        let trash = config::trash_dir();
        let _ = config::ensure_dir(&trash);
        let name = config::unique_name(
            &trash,
            &path.file_name().unwrap_or_default().to_string_lossy(),
            None,
        );
        let target = trash.join(&name);

        let moved = std::fs::rename(&path, &target)
            .or_else(|_| std::fs::copy(&path, &target).and_then(|_| std::fs::remove_file(&path)));

        if let Err(error) = moved {
            self.status = Some(format!(
                "{}{error}",
                crate::i18n::t("删除失败：", "Couldn't delete: ")
            ));
            return;
        }

        self.dirty = false;
        self.selected = None;
        self.reload();

        if self.items.is_empty() {
            self.content = text_editor::Content::new();
            self.chars = 0;
        } else {
            self.select(0);
        }
    }

    pub fn title(&self) -> String {
        self.selected
            .and_then(|index| self.items.get(index))
            .map(|item| item.title.clone())
            .unwrap_or_else(|| crate::i18n::t("备忘录", "Notes").to_string())
    }
}

/// `#标签` 解析：跳过 `# 标题`（`#` 后是空格）和代码块。
///
/// 标签允许字母 / 数字 / 中文 / `_` / `-` / `/`；`#tag,` 这种尾部标点会被截掉。
fn parse_tags(text: &str) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    let mut in_code = false;

    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        for word in line.split_whitespace() {
            let Some(rest) = word.strip_prefix('#') else {
                continue;
            };
            // `# 标题` / `## 二级标题`：这里 rest 是空串或以 # 开头，不是标签。
            if rest.is_empty() || rest.starts_with('#') {
                continue;
            }
            let tag: String = rest
                .chars()
                .take_while(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '-' | '/'))
                .collect();
            if tag.is_empty() || !tag.chars().any(|ch| ch.is_alphabetic()) {
                continue;
            }
            tags.push(tag);
        }
    }

    tags.sort();
    tags.dedup();
    tags
}

/// 从 Markdown 正文里找图片 / 链接引用：`(label, target, is_image)`。
///
/// 不引 Markdown 解析库：备忘录只需要「预览 + 列附件」，按 `](` 扫一遍足够；
/// 外链（http / https / mailto）不算附件。
fn markdown_refs(text: &str) -> Vec<(String, String, bool)> {
    let mut refs: Vec<(String, String, bool)> = Vec::new();

    for (pos, _) in text.match_indices("](") {
        let before = &text[..pos];
        let Some(open) = before.rfind('[') else {
            continue;
        };
        let image = open > 0 && before.as_bytes()[open - 1] == b'!';
        let label = before[open + 1..].to_string();

        let rest = &text[pos + 2..];
        let Some(end) = rest.find(')') else {
            continue;
        };
        // Markdown 允许 `path "title"`；取空白前的路径。
        let target = rest[..end].split_whitespace().next().unwrap_or("").trim();
        if target.is_empty()
            || target.starts_with("http://")
            || target.starts_with("https://")
            || target.starts_with("mailto:")
        {
            continue;
        }
        refs.push((label, target.to_string(), image));
    }

    refs
}

/// 把系统剪贴板里的图片存进 `Notes/Attachments`，返回 (绝对路径, Markdown 路径)。
///
/// 这是没有文件选择器 / 跨应用拖放时的「插入图片」入口：先截图或复制图片，
/// 再在备忘录里点「插入图片」。
pub fn save_clipboard_image() -> Result<(PathBuf, String), String> {
    use aqua_layer::ClipboardBackend;
    use iced::advanced::graphics::core::clipboard::{Content, Kind};

    let backend = crate::sysclip::SystemClipboard::new();
    let content = backend.read(Kind::Image).map_err(|error| {
        format!(
            "{}{error:?}",
            crate::i18n::t(
                "读取剪贴板图片失败：",
                "Couldn't read the clipboard image: "
            )
        )
    })?;
    let Content::Image(picture) = content else {
        return Err(
            crate::i18n::t("剪贴板里没有图片", "There's no image in the clipboard").to_string(),
        );
    };

    let width = picture.size.width;
    let height = picture.size.height;
    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if width == 0 || height == 0 || picture.rgba.len() != expected {
        return Err(
            crate::i18n::t("剪贴板图片格式不对", "The clipboard image is malformed").to_string(),
        );
    }

    let dir = config::notes_dir().join("Attachments");
    config::ensure_dir(&dir).map_err(|error| {
        format!(
            "{}{error}",
            crate::i18n::t(
                "附件目录创建失败：",
                "Couldn't create the attachments folder: "
            )
        )
    })?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let name = config::unique_name(
        &dir,
        &format!("{}-{stamp}", crate::i18n::t("图片", "Image")),
        Some("png"),
    );
    let path = dir.join(name);

    image::save_buffer(&path, &picture.rgba, width, height, image::ColorType::Rgba8).map_err(
        |error| {
            format!(
                "{}{error}",
                crate::i18n::t("图片保存失败：", "Couldn't save the image: ")
            )
        },
    )?;

    let markdown = path.to_string_lossy().to_string();
    Ok((path, markdown))
}

/// `Notes` 下的一层可见子目录，按名称排序。
fn scan_folders(root: &Path) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_dir()
                && !path
                    .file_name()
                    .map(|name| name.to_string_lossy().starts_with('.'))
                    .unwrap_or(false)
        })
        .collect();
    folders.sort_by(|a, b| {
        a.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase()
            .cmp(
                &b.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_lowercase(),
            )
    });
    folders
}

// ─────────────────────────────────────────────────────────────────────────────
// 视图
// ─────────────────────────────────────────────────────────────────────────────

pub fn sidebar<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let mut rows: Vec<Element<'a, Message>> = Vec::with_capacity(model.items.len() + 6);

    rows.push(
        container(label(
            crate::i18n::t("备忘录", "Notes"),
            TextStyle::Subheadline,
            aqua.palette.label_secondary,
        ))
        .height(Length::Fixed(28.0))
        .padding(Padding {
            top: 10.0,
            right: 12.0,
            bottom: 0.0,
            left: 16.0,
        })
        .align_y(Alignment::End)
        .width(Length::Fill)
        .el(),
    );

    // 文件夹条：根目录「备忘录」+ 一层子文件夹，末尾一个「＋」。
    let mut folder_rows: Vec<Element<'a, Message>> = vec![folder_row(
        app,
        id,
        crate::i18n::t("备忘录", "Notes").to_string(),
        config::notes_dir(),
        model.folder == config::notes_dir(),
        model.drop_target.as_deref() == Some(config::notes_dir().as_path()),
        Message::Notes(id, Msg::OpenFolder(config::notes_dir())),
    )];
    for folder in &model.folders {
        let name = folder
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        folder_rows.push(folder_row(
            app,
            id,
            name,
            folder.clone(),
            model.folder == *folder,
            model.drop_target.as_deref() == Some(folder.as_path()),
            Message::Notes(id, Msg::OpenFolder(folder.clone())),
        ));
    }
    if let Some((_, name)) = &model.folder_edit {
        folder_rows.push(
            row![
                text_input(crate::i18n::t("文件夹名", "Folder name"), name)
                    .on_input(move |name| Message::Notes(id, Msg::FolderNameChanged(name)))
                    .on_submit(Message::Notes(id, Msg::SaveFolder))
                    .size(11.0)
                    .padding(Padding {
                        top: 3.0,
                        right: 5.0,
                        bottom: 3.0,
                        left: 5.0,
                    })
                    .width(Length::Fill),
                mouse_area(label("✓", TextStyle::Body, aqua.palette.accent))
                    .on_press(Message::Notes(id, Msg::SaveFolder))
                    .el(),
                mouse_area(label("×", TextStyle::Body, aqua.palette.label_tertiary))
                    .on_press(Message::Notes(id, Msg::CancelFolder))
                    .el(),
            ]
            .spacing(4.0)
            .align_y(Alignment::Center)
            .padding(Padding {
                top: 2.0,
                right: 8.0,
                bottom: 2.0,
                left: 8.0,
            })
            .el(),
        );
    } else if model.folder_delete.is_some() {
        folder_rows.push(
            column![
                label(
                    crate::i18n::t("把这个文件夹移到废纸篓？", "Move this folder to the Trash?"),
                    TextStyle::Caption,
                    aqua.palette.label_secondary,
                ),
                row![
                    mouse_area(label(
                        crate::i18n::t("移到废纸篓", "Move to Trash"),
                        TextStyle::Caption,
                        aqua.palette.red,
                    ))
                    .on_press(Message::Notes(id, Msg::ConfirmDeleteFolder))
                    .el(),
                    mouse_area(label(
                        crate::i18n::t("取消", "Cancel"),
                        TextStyle::Caption,
                        aqua.palette.label_secondary,
                    ))
                    .on_press(Message::Notes(id, Msg::CancelFolder))
                    .el(),
                ]
                .spacing(10.0),
            ]
            .spacing(2.0)
            .padding(Padding {
                top: 3.0,
                right: 8.0,
                bottom: 3.0,
                left: 8.0,
            })
            .el(),
        );
    } else if model.folder != config::notes_dir() {
        folder_rows.push(
            row![
                mouse_area(label(
                    crate::i18n::t("重命名", "Rename"),
                    TextStyle::Caption,
                    aqua.palette.label_secondary,
                ))
                .on_press(Message::Notes(id, Msg::RenameFolder))
                .el(),
                mouse_area(label(
                    crate::i18n::t("删除", "Delete"),
                    TextStyle::Caption,
                    aqua.palette.red,
                ))
                .on_press(Message::Notes(id, Msg::DeleteFolder))
                .el(),
            ]
            .spacing(10.0)
            .padding(Padding {
                top: 3.0,
                right: 8.0,
                bottom: 3.0,
                left: 8.0,
            })
            .el(),
        );
    }
    folder_rows.push(
        mouse_area(
            container(label(
                crate::i18n::t("＋ 新建文件夹", "＋ New Folder"),
                TextStyle::Caption,
                aqua.palette.accent,
            ))
            .padding(Padding {
                top: 3.0,
                right: 8.0,
                bottom: 3.0,
                left: 8.0,
            }),
        )
        .on_press(Message::Notes(id, Msg::NewFolder))
        .el(),
    );
    rows.push(
        container(column(folder_rows).spacing(1.0))
            .padding(Padding {
                top: 2.0,
                right: 10.0,
                bottom: 4.0,
                left: 10.0,
            })
            .width(Length::Fill)
            .el(),
    );

    // 标签：从正文 `#标签` 现算，点一下只看这个标签的便签。
    let tags = model.all_tags();
    if !tags.is_empty() {
        rows.push(
            container(label(
                t("标签", "Tags"),
                TextStyle::Subheadline,
                aqua.palette.label_secondary,
            ))
            .padding(Padding {
                top: 6.0,
                right: 12.0,
                bottom: 2.0,
                left: 16.0,
            })
            .el(),
        );

        let mut tag_rows: Vec<Element<'a, Message>> = Vec::with_capacity(tags.len() + 1);
        tag_rows.push(tag_row(
            app,
            id,
            t("全部", "All").to_string(),
            0,
            model.tag_filter.is_none(),
            Msg::FilterTag(None),
        ));
        for (tag, count) in tags.iter().take(12) {
            tag_rows.push(tag_row(
                app,
                id,
                tag.clone(),
                *count,
                model.tag_filter.as_deref() == Some(tag.as_str()),
                Msg::FilterTag(Some(tag.clone())),
            ));
        }
        rows.push(
            container(column(tag_rows).spacing(1.0))
                .padding(Padding {
                    top: 0.0,
                    right: 10.0,
                    bottom: 4.0,
                    left: 10.0,
                })
                .width(Length::Fill)
                .el(),
        );
    }

    rows.push(
        container(
            text_input(crate::i18n::t("搜索", "Search"), &model.query)
                .id(format!("notes-search-{id}"))
                .on_input(move |text| Message::Notes(id, Msg::QueryChanged(text)))
                .size(12.0)
                .padding(Padding {
                    top: 5.0,
                    right: 8.0,
                    bottom: 5.0,
                    left: 8.0,
                })
                .style(move |_theme, _status| text_input::Style {
                    background: aqua_ui::glass::solid(aqua.palette.fill_tertiary),
                    border: iced::Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: 6.0.into(),
                    },
                    placeholder: aqua.palette.label_tertiary,
                    value: aqua.palette.label,
                    selection: aqua.palette.accent,
                }),
        )
        .padding(Padding {
            top: 6.0,
            right: 10.0,
            bottom: 2.0,
            left: 10.0,
        })
        .width(Length::Fill)
        .el(),
    );

    let filtered = model.filtered();
    if filtered.is_empty() && !model.query.trim().is_empty() {
        rows.push(
            container(label(
                crate::i18n::t("没有匹配的便签", "No matching notes"),
                TextStyle::Caption,
                aqua.palette.label_secondary,
            ))
            .padding(Padding {
                top: 8.0,
                right: 12.0,
                bottom: 8.0,
                left: 16.0,
            })
            .el(),
        );
    }

    for (index, item) in filtered {
        let selected = model.selected == Some(index);

        let inner = column![
            label(item.title.as_str(), TextStyle::Body, aqua.palette.label),
            label(
                if item.preview.is_empty() {
                    crate::i18n::t("空白便签", "Blank note")
                } else {
                    item.preview.as_str()
                },
                TextStyle::Caption,
                aqua.palette.label_secondary,
            ),
        ]
        .spacing(1.0)
        .padding(Padding {
            top: 5.0,
            right: 8.0,
            bottom: 5.0,
            left: 8.0,
        });

        rows.push(
            mouse_area(
                container(inner)
                    .width(Length::Fill)
                    .padding(Padding {
                        top: 0.0,
                        right: 8.0,
                        bottom: 0.0,
                        left: 8.0,
                    })
                    .style(move |_theme| container::Style {
                        background: selected
                            .then(|| aqua_ui::glass::solid(aqua.palette.fill_secondary)),
                        border: iced::Border {
                            color: Color::TRANSPARENT,
                            width: 0.0,
                            radius: 6.0.into(),
                        },
                        ..container::Style::default()
                    }),
            )
            .on_press(Message::Notes(id, Msg::BeginDrag(index)))
            .on_right_press(Message::Notes(id, Msg::Context(index)))
            .el(),
        );
    }

    column(rows).spacing(1.0).width(Length::Fill).el()
}

fn folder_row<'a>(
    app: &App,
    id: u64,
    name: String,
    path: PathBuf,
    selected: bool,
    dropping: bool,
    message: Message,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let color = if selected || dropping {
        aqua.palette.accent
    } else {
        aqua.palette.label_secondary
    };
    // 拖动中的便签悬在这行上：整行换成强调色底 + 一圈描边（同照片相册行）。
    let drop_path = path.clone();
    mouse_area(
        container(
            row![
                glyph::sym_sized(Sym::FOLDER, 11.0, 13.0, color),
                aqua_ui::gap(6.0, 0.0),
                label(name, TextStyle::Caption, color),
                aqua_ui::gap(Length::Fill, Length::Shrink),
                if dropping {
                    label(
                        crate::i18n::t("移到这里", "Move here"),
                        TextStyle::Caption,
                        aqua.palette.accent,
                    )
                } else {
                    aqua_ui::gap(Length::Fixed(0.0), Length::Fixed(0.0))
                },
            ]
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding(Padding {
            top: 3.0,
            right: 6.0,
            bottom: 3.0,
            left: 6.0,
        })
        .style(move |_theme| container::Style {
            background: if dropping {
                Some(aqua_ui::glass::solid(
                    aqua.palette.accent.scale_alpha(0.18),
                ))
            } else if selected {
                Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary))
            } else {
                None
            },
            border: iced::Border {
                color: if dropping {
                    aqua.palette.accent
                } else {
                    Color::TRANSPARENT
                },
                width: if dropping { 1.0 } else { 0.0 },
                radius: 6.0.into(),
            },
            ..container::Style::default()
        }),
    )
    .on_press(message)
    .on_enter(Message::Notes(id, Msg::DragOver(Some(drop_path))))
    .on_exit(Message::Notes(id, Msg::DragOver(None)))
    .el()
}

fn tag_row<'a>(
    app: &App,
    _id: u64,
    name: String,
    count: usize,
    selected: bool,
    message: Msg,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let color = if selected {
        aqua.palette.accent
    } else {
        aqua.palette.label_secondary
    };

    mouse_area(
        container(
            row![
                label("#", TextStyle::Caption, color),
                aqua_ui::gap(3.0, 0.0),
                label(name, TextStyle::Caption, color),
                aqua_ui::gap(Length::Fill, Length::Shrink),
                label(
                    if count == 0 {
                        String::new()
                    } else {
                        count.to_string()
                    },
                    TextStyle::Caption,
                    aqua.palette.label_tertiary,
                ),
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .width(Length::Fill)
        .padding(Padding {
            top: 3.0,
            right: 6.0,
            bottom: 3.0,
            left: 6.0,
        })
        .style(move |_theme| container::Style {
            background: selected.then(|| aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 6.0.into(),
            },
            ..container::Style::default()
        }),
    )
    .on_press(Message::Notes(_id, message))
    .el()
}

pub fn toolbar<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let new = mouse_area(
        container(
            row![
                label("+", TextStyle::Body, aqua.palette.label_secondary),
                label(
                    crate::i18n::t("新建", "New"),
                    TextStyle::Footnote,
                    aqua.palette.label,
                ),
            ]
            .spacing(4.0)
            .align_y(Alignment::Center),
        )
        .padding(Padding {
            top: 4.0,
            right: 9.0,
            bottom: 4.0,
            left: 9.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 6.0.into(),
            },
            ..container::Style::default()
        }),
    )
    .on_press(Message::Notes(id, Msg::New));

    let delete = mouse_area(
        container(
            row![
                glyph::sym_sized(Sym::TRASH, 11.0, 14.0, aqua.palette.red),
                label(
                    crate::i18n::t("删除", "Delete"),
                    TextStyle::Footnote,
                    aqua.palette.red,
                ),
            ]
            .spacing(4.0)
            .align_y(Alignment::Center),
        )
        .padding(Padding {
            top: 4.0,
            right: 9.0,
            bottom: 4.0,
            left: 9.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 6.0.into(),
            },
            ..container::Style::default()
        }),
    )
    .on_press(Message::Notes(id, Msg::Delete));

    let preview = toolbar_chip(
        app,
        if model.preview {
            t("编辑", "Edit")
        } else {
            t("预览", "Preview")
        },
        Message::Notes(id, Msg::TogglePreview),
    );
    let insert = (!model.preview).then(|| {
        toolbar_chip(
            app,
            t("插入图片", "Insert Image"),
            Message::Notes(id, Msg::InsertImage),
        )
    });
    // 从文件插入：以前只有剪贴板一条路
    let insert_file = (!model.preview).then(|| {
        toolbar_chip(
            app,
            t("从文件…", "From File…"),
            Message::Notes(id, Msg::InsertImageFromFile),
        )
    });

    let mut bar = row![new, delete];
    if !model.preview {
        for style in [
            MarkdownStyle::Heading,
            MarkdownStyle::List,
            MarkdownStyle::Quote,
            MarkdownStyle::Task,
            MarkdownStyle::Bold,
            MarkdownStyle::Italic,
        ] {
            bar = bar.push(toolbar_chip(
                app,
                style.label(),
                Message::Notes(id, Msg::Markdown(style)),
            ));
        }
    }
    if let Some(insert) = insert {
        bar = bar.push(insert);
    }
    if let Some(insert_file) = insert_file {
        bar = bar.push(insert_file);
    }
    bar.push(preview)
        .spacing(6.0)
        .align_y(Alignment::Center)
        .el()
}

/// 工具栏上的文字胶囊（预览 / 插入图片）。
fn toolbar_chip<'a>(app: &App, text: &'a str, message: Message) -> Element<'a, Message> {
    let aqua = app.aqua;
    mouse_area(
        container(label(text, TextStyle::Footnote, aqua.palette.label))
            .padding(Padding {
                top: 4.0,
                right: 9.0,
                bottom: 4.0,
                left: 9.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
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

pub fn view<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let body: Element<'a, Message> = if model.preview {
        preview_view(app, model, id)
    } else {
        text_editor(&model.content)
            .on_action(move |action| Message::Notes(id, Msg::Edit(action)))
            .padding(Padding {
                top: 14.0,
                right: 16.0,
                bottom: 14.0,
                left: 16.0,
            })
            .size(13.0)
            .height(Length::Fill)
            .style(move |_theme, _status| text_editor::Style {
                background: aqua_ui::glass::solid(aqua.palette.card_bg),
                border: iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 0.0.into(),
                },
                placeholder: aqua.palette.label_tertiary,
                value: aqua.palette.label,
                selection: aqua.palette.selection,
            })
            .el()
    };

    // 编辑态在状态栏上方显示附件条；预览态正文里已经能看到图片。
    let attachments = if model.preview {
        Vec::new()
    } else {
        model.attachments()
    };
    let attachment_strip: Option<Element<'a, Message>> = if attachments.is_empty() {
        None
    } else {
        let mut chips: Vec<Element<'a, Message>> = Vec::with_capacity(attachments.len() + 1);
        chips.push(label(
            t("附件", "Attachments"),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        ));
        for (index, attachment) in attachments.iter().take(6).enumerate() {
            let name = attachment
                .path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| attachment.label.clone());
            chips.push(
                mouse_area(label(name, TextStyle::Caption, aqua.palette.accent))
                    .on_press(Message::Notes(id, Msg::OpenAttachment(index)))
                    .el(),
            );
        }
        Some(
            container(row(chips).spacing(8.0).align_y(Alignment::Center))
                .height(Length::Fixed(24.0))
                .padding(Padding {
                    top: 0.0,
                    right: 12.0,
                    bottom: 0.0,
                    left: 12.0,
                })
                .width(Length::Fill)
                .style(move |_theme| container::Style {
                    background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
                    ..container::Style::default()
                })
                .el(),
        )
    };

    let status_text = model
        .status
        .clone()
        .unwrap_or_else(|| t("已自动保存", "Saved automatically").to_string());

    let status = container(
        row![
            label(
                crate::i18n::t_fmt(
                    "{} 字",
                    "{} chars",
                    &[model.chars.to_string()]
                ),
                TextStyle::Footnote,
                aqua.palette.label_secondary
            ),
            aqua_ui::gap(Length::Fill, Length::Shrink),
            label(
                status_text,
                TextStyle::Footnote,
                aqua.palette.label_secondary
            ),
        ]
        .align_y(Alignment::Center),
    )
    .height(Length::Fixed(24.0))
    .padding(Padding {
        top: 0.0,
        right: 12.0,
        bottom: 0.0,
        left: 12.0,
    })
    .width(Length::Fill)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
        ..container::Style::default()
    });

    let mut children: Vec<Element<'a, Message>> = vec![body];
    if let Some(strip) = attachment_strip {
        children.push(strip);
    }
    children.push(status.el());

    let pane = column(children)
        .width(Length::Fill)
        .height(Length::Fill)
        .el();

    // 「从文件插入图片」的文件面板浮在便签上
    match model.sheet.as_ref() {
        Some(panel) => stack![
            pane,
            sheet::view(app, panel, id, move |msg| Message::Notes(id, Msg::Sheet(msg)))
        ]
        .el(),
        None => pane,
    }
}

/// Markdown 预览：标题 / 清单 / 表格 / 列表 / 引用 / 代码块 / 图片，够读便签即可。
fn preview_view<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let text = model.content.text();
    let base = model
        .current_path()
        .and_then(|path| path.parent().map(|parent| parent.to_path_buf()))
        .unwrap_or_else(|| model.folder.clone());

    let lines: Vec<&str> = text.lines().collect();
    let mut blocks: Vec<Element<'a, Message>> = Vec::new();
    let mut index = 0;

    while index < lines.len() {
        let raw = lines[index];
        let trimmed = raw.trim_start();

        // 代码块：整段等宽，保留缩进。
        if trimmed.starts_with("```") {
            index += 1;
            let mut code: Vec<String> = Vec::new();
            while index < lines.len() && !lines[index].trim_start().starts_with("```") {
                code.push(lines[index].to_string());
                index += 1;
            }
            index += 1;
            let mut rows: Vec<Element<'a, Message>> = Vec::new();
            for line in code {
                rows.push(
                    iced::widget::text(line)
                        .size(11.0)
                        .font(iced::Font::MONOSPACE)
                        .color(aqua.palette.label)
                        .el(),
                );
            }
            blocks.push(
                container(column(rows).spacing(2.0))
                    .width(Length::Fill)
                    .padding(Padding {
                        top: 8.0,
                        right: 10.0,
                        bottom: 8.0,
                        left: 10.0,
                    })
                    .style(move |_theme| container::Style {
                        background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
                        border: aqua_ui::glass::rounded_corners(8.0, false),
                        ..container::Style::default()
                    })
                    .el(),
            );
            continue;
        }

        if trimmed.is_empty() {
            blocks.push(aqua_ui::gap(0.0, 6.0));
            index += 1;
            continue;
        }

        // 表格：`| a | b |` 后跟 `|---|---|`。一次吃掉所有连续的 `|` 行。
        if trimmed.starts_with('|')
            && index + 1 < lines.len()
            && is_table_separator(lines[index + 1])
        {
            let mut header: Vec<Element<'a, Message>> = Vec::new();
            for cell in split_table_row(trimmed) {
                header.push(table_cell(app, cell, true, Length::Fill));
            }
            let mut rows: Vec<Element<'a, Message>> = vec![
                container(row(header).spacing(1.0).width(Length::Fill))
                    .width(Length::Fill)
                    .style(move |_theme| container::Style {
                        background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
                        ..container::Style::default()
                    })
                    .el(),
            ];
            index += 2;
            while index < lines.len() && lines[index].trim_start().starts_with('|') {
                let mut cells: Vec<Element<'a, Message>> = Vec::new();
                for cell in split_table_row(lines[index].trim_start()) {
                    cells.push(table_cell(app, cell, false, Length::Fill));
                }
                rows.push(
                    container(row(cells).spacing(1.0).width(Length::Fill))
                        .width(Length::Fill)
                        .el(),
                );
                index += 1;
            }
            blocks.push(
                container(column(rows).spacing(1.0).width(Length::Fill))
                    .width(Length::Fill)
                    .style(move |_theme| container::Style {
                        border: aqua_ui::glass::rounded_corners(6.0, true),
                        ..container::Style::default()
                    })
                    .el(),
            );
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("### ") {
            blocks.push(label(rest.to_string(), TextStyle::Title3, aqua.palette.label).el());
        } else if let Some(rest) = trimmed.strip_prefix("## ") {
            blocks.push(label(rest.to_string(), TextStyle::Title2, aqua.palette.label).el());
        } else if let Some(rest) = trimmed.strip_prefix("# ") {
            blocks.push(label(rest.to_string(), TextStyle::Title1, aqua.palette.label).el());
        } else if let Some((checked, rest)) = task_item(trimmed) {
            // 清单项在预览里可直接点：勾上/取消都会写回 Markdown。
            let mark = if checked { "☑" } else { "☐" };
            blocks.push(
                mouse_area(
                    row![
                        label(
                            mark,
                            TextStyle::Body,
                            if checked {
                                aqua.palette.accent
                            } else {
                                aqua.palette.label_secondary
                            },
                        ),
                        aqua_ui::gap(6.0, 0.0),
                        label(
                            strip_inline(rest),
                            TextStyle::Body,
                            if checked {
                                aqua.palette.label_secondary
                            } else {
                                aqua.palette.label
                            },
                        ),
                    ]
                    .align_y(Alignment::Start),
                )
                .on_press(Message::Notes(id, Msg::ToggleTask(index)))
                .interaction(iced::mouse::Interaction::Pointer)
                .el(),
            );
        } else if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("+ "))
        {
            blocks.push(
                row![
                    label("•", TextStyle::Body, aqua.palette.label_secondary),
                    aqua_ui::gap(6.0, 0.0),
                    label(strip_inline(rest), TextStyle::Body, aqua.palette.label),
                ]
                .align_y(Alignment::Start)
                .el(),
            );
        } else if let Some((alt, target)) = image_ref(trimmed) {
            let path = resolve_note_path(&base, &target);
            if path.is_file() {
                // 1200×360 一张就是 1.7MB RGBA，几十张会把一帧拖成几百毫秒；
                // 只查缓存，缺的交给后台缩略图线程，先画一块同高的底色（P2-3）。
                let path_text = path.to_string_lossy();
                let picture: Element<'a, Message> =
                    match crate::assets::thumb_async(&path_text, 1200, 360) {
                        Some(handle) => iced::widget::image(handle)
                            .width(Length::Fill)
                            .height(Length::Fixed(180.0))
                            .content_fit(iced::ContentFit::Contain)
                            .el(),
                        None => container(aqua_ui::gap(Length::Fill, Length::Fill))
                            .width(Length::Fill)
                            .height(Length::Fixed(180.0))
                            .style(move |_theme| container::Style {
                                background: Some(aqua_ui::glass::solid(
                                    aqua.palette.fill_tertiary,
                                )),
                                ..container::Style::default()
                            })
                            .el(),
                    };
                blocks.push(picture);
                if !alt.is_empty() {
                    blocks.push(label(alt, TextStyle::Footnote, aqua.palette.label_tertiary).el());
                }
            } else {
                blocks.push(
                    label(
                        t("（图片不存在）", "(image missing)"),
                        TextStyle::Footnote,
                        aqua.palette.label_tertiary,
                    )
                    .el(),
                );
            }
        } else if let Some(rest) = trimmed.strip_prefix("> ") {
            blocks.push(
                row![
                    container(aqua_ui::gap(Length::Fixed(2.0), Length::Fill))
                        .width(Length::Fixed(2.0))
                        .height(Length::Fill)
                        .style(move |_theme| container::Style {
                            background: Some(aqua_ui::glass::solid(aqua.palette.separator)),
                            ..container::Style::default()
                        }),
                    label(
                        strip_inline(rest),
                        TextStyle::Body,
                        aqua.palette.label_secondary
                    ),
                ]
                .spacing(8.0)
                .height(Length::Fixed(20.0))
                .align_y(Alignment::Center)
                .el(),
            );
        } else {
            blocks.push(label(strip_inline(trimmed), TextStyle::Body, aqua.palette.label).el());
        }

        index += 1;
    }

    if blocks.is_empty() {
        blocks.push(
            label(
                t("这篇便签还是空的。", "This note is empty."),
                TextStyle::Body,
                aqua.palette.label_tertiary,
            )
            .el(),
        );
    }

    scrollable(
        column(blocks)
            .spacing(4.0)
            .padding(Padding {
                top: 14.0,
                right: 18.0,
                bottom: 14.0,
                left: 18.0,
            })
            .width(Length::Fill),
    )
    .height(Length::Fill)
    .el()
}

/// `- [ ] 标题` / `- [x] 标题` → (是否勾选, 正文)。
fn task_item(line: &str) -> Option<(bool, &str)> {
    if let Some(rest) = line
        .strip_prefix("- [ ] ")
        .or_else(|| line.strip_prefix("* [ ] "))
    {
        return Some((false, rest));
    }
    line.strip_prefix("- [x] ")
        .or_else(|| line.strip_prefix("* [x] "))
        .map(|rest| (true, rest))
}

/// Markdown 表格的分隔行：`|---|:--:|`。
fn is_table_separator(line: &str) -> bool {
    let trimmed = line.trim();
    if !trimmed.starts_with('|') {
        return false;
    }
    let cells = split_table_row(trimmed);
    !cells.is_empty()
        && cells.iter().all(|cell| {
            !cell.is_empty()
                && cell.chars().all(|ch| ch == '-' || ch == ':')
                && cell.chars().any(|ch| ch == '-')
        })
}

fn split_table_row(line: &str) -> Vec<String> {
    line.trim()
        .trim_start_matches('|')
        .trim_end_matches('|')
        .split('|')
        .map(|cell| strip_inline(cell.trim()))
        .collect()
}

fn table_cell<'a>(app: &App, cell: String, header: bool, width: Length) -> Element<'a, Message> {
    let aqua = app.aqua;
    container(label(
        cell,
        if header {
            TextStyle::Footnote
        } else {
            TextStyle::Body
        },
        if header {
            aqua.palette.label
        } else {
            aqua.palette.label_secondary
        },
    ))
    .width(width)
    .padding(Padding {
        top: 5.0,
        right: 9.0,
        bottom: 5.0,
        left: 9.0,
    })
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(if header {
            aqua.palette.fill_tertiary
        } else {
            aqua.palette.card_bg
        })),
        ..container::Style::default()
    })
    .el()
}

/// `![alt](path)` → (alt, path)；普通链接返回 `None`。
fn image_ref(line: &str) -> Option<(String, String)> {
    let start = line.find("![")?;
    let rest = &line[start + 2..];
    let close = rest.find("](")?;
    let alt = rest[..close].to_string();
    let after = &rest[close + 2..];
    let end = after.find(')')?;
    let target = after[..end].split_whitespace().next()?.to_string();
    Some((alt, target))
}

fn resolve_note_path(base: &Path, target: &str) -> PathBuf {
    let path = PathBuf::from(target);
    if path.is_absolute() {
        path
    } else {
        base.join(path)
    }
}

/// 预览时把 `**粗体**`、`*斜体*`、`` `代码` ``、`[文字](链接)` 的标记去掉。
///
/// iced 的 `label` 不接 spans，做真正的富文本要另起一套；备忘录的目标是
/// 「能读」，先把标记清掉，不假装有排版。
fn strip_inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '*' | '`' | '~' => {}
            '[' => {
                // `[文字](链接)` → 文字
                let mut label = String::new();
                let mut closed = false;
                for next in chars.by_ref() {
                    if next == ']' {
                        closed = true;
                        break;
                    }
                    label.push(next);
                }
                if closed && chars.peek() == Some(&'(') {
                    for next in chars.by_ref() {
                        if next == ')' {
                            break;
                        }
                    }
                }
                out.push_str(&label);
            }
            other => out.push(other),
        }
    }
    out
}

/// 便签目录里所有文件（设置里显示数量用）
pub fn count() -> usize {
    std::fs::read_dir(config::notes_dir())
        .map(|read| {
            read.filter_map(|entry| entry.ok())
                .filter(|entry| {
                    entry
                        .path()
                        .extension()
                        .map(|ext| ext == "md")
                        .unwrap_or(false)
                })
                .count()
        })
        .unwrap_or(0)
}

/// 这个路径在不在便签目录里（Finder 打开时判断用，暂时没用上）
pub fn owns(path: &Path) -> bool {
    path.starts_with(config::notes_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(title: &str, preview: &str) -> Item {
        Item {
            path: PathBuf::from(format!("/tmp/{title}.md")),
            title: title.to_string(),
            preview: preview.to_string(),
            modified: SystemTime::UNIX_EPOCH,
            tags: Vec::new(),
        }
    }

    /// 状态栏字数跟着编辑走（P2-3）：`edit()` 在 `refresh_current_meta` 那份
    /// 文本上顺手算，view 里不再每帧复制整篇便签。
    #[test]
    fn the_cached_char_count_follows_edits() {
        let mut model = Model::new();
        model.content = text_editor::Content::with_text("便签 hello");
        model.refresh_current_meta();
        assert_eq!(model.chars, 8);

        model.edit(text_editor::Action::Edit(text_editor::Edit::Insert('!')));
        assert_eq!(model.chars, 9);
    }

    #[test]
    fn search_filters_title_and_preview_but_keeps_real_indices() {
        let model = Model {
            items: vec![note("Alpha", "first line"), note("Beta", "alpha mentioned")],
            selected: Some(0),
            content: text_editor::Content::new(),
            dirty: false,
            chars: 0,
            status: None,
            query: "alpha".to_string(),
            folder: config::notes_dir(),
            folders: Vec::new(),
            tag_filter: None,
            preview: false,
            folder_edit: None,
            folder_delete: None,
            sheet: None,
            move_targets: Vec::new(),
            drop_target: None,
        };

        let hits = model.filtered();
        assert_eq!(hits.len(), 2, "标题和预览都算命中");
        assert_eq!(hits[1].0, 1, "第二篇的真实下标仍是 1");

        let model = Model {
            query: "beta".to_string(),
            ..model
        };
        let hits = model.filtered();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0, 1);
    }

    #[test]
    fn moving_a_note_moves_the_file_and_refreshes_the_list() {
        let root = std::env::temp_dir().join("aqua-de-notes-move-test");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("工作")).unwrap();
        let from = root.join("草稿.md");
        std::fs::write(&from, b"# Draft\n").unwrap();

        let mut model = Model {
            items: vec![note("Draft", "")],
            selected: Some(0),
            content: text_editor::Content::new(),
            dirty: false,
            chars: 0,
            status: None,
            query: String::new(),
            folder: root.clone(),
            folders: vec![root.join("工作")],
            tag_filter: None,
            preview: false,
            folder_edit: None,
            folder_delete: None,
            sheet: None,
            move_targets: Vec::new(),
            drop_target: None,
        };
        model.items[0].path = from.clone();

        model.move_current_to(&root.join("工作"));

        assert!(!from.exists(), "原位置不能再留一份");
        assert!(root.join("工作").join("草稿.md").exists(), "文件要在目标文件夹里");
        assert_eq!(model.folder, root.join("工作"), "列表要跟着切到新文件夹");
        assert_eq!(model.selected, Some(0), "移动后保持选中");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn folders_are_one_level_and_skip_hidden() {
        let root = std::env::temp_dir().join("aqua-de-notes-folders-test");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("工作")).unwrap();
        std::fs::create_dir_all(root.join("生活")).unwrap();
        std::fs::create_dir_all(root.join(".trash")).unwrap();
        std::fs::write(root.join("note.md"), b"x").unwrap();

        let names: Vec<String> = scan_folders(&root)
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["工作", "生活"]);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn markdown_toolbar_inserts_prefixes_and_pair_markers() {
        let dir = std::env::temp_dir().join("aqua-de-notes-markdown-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("note.md");
        std::fs::write(&path, b"hello").unwrap();

        let mut model = Model {
            items: vec![Item {
                path: path.clone(),
                title: "note".to_string(),
                preview: "hello".to_string(),
                modified: SystemTime::UNIX_EPOCH,
                tags: Vec::new(),
            }],
            selected: Some(0),
            content: text_editor::Content::with_text("hello"),
            dirty: false,
            chars: 5,
            status: None,
            query: String::new(),
            folder: dir.clone(),
            folders: Vec::new(),
            tag_filter: None,
            preview: false,
            folder_edit: None,
            folder_delete: None,
            sheet: None,
            move_targets: Vec::new(),
            drop_target: None,
        };

        model.insert_markdown(MarkdownStyle::Heading);
        assert!(model.content.text().starts_with("## hello"));

        model.insert_markdown(MarkdownStyle::Bold);
        assert!(
            model.content.text().contains("****"),
            "没有选区时粗体插入一对标记，光标停在中间：{}",
            model.content.text()
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            model.content.text()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 标签解析：`# 标题` / `##` 不算，代码块里的 `#tag` 也不算。    #[test]
    fn tags_skip_headings_and_code_blocks() {
        let body = "# 标题\n买 #工作 的东西\n## 二级\n```\n#不是标签\n```\n再来 #生活 #工作";
        assert_eq!(
            parse_tags(body),
            vec!["工作".to_string(), "生活".to_string()]
        );

        // 尾部标点要截掉
        assert_eq!(parse_tags("今天 #重要, 明天"), vec!["重要".to_string()]);
    }

    /// Markdown 引用：图片和链接都收，外链不算附件。
    #[test]
    fn markdown_refs_find_images_and_local_links() {
        let body = "![图](Attachments/a.png) 和 [文档](notes/b.md)，外链 [x](https://e.com) 不算";
        let refs = markdown_refs(body);
        assert_eq!(refs.len(), 2);
        assert_eq!(refs[0].0, "图");
        assert_eq!(refs[0].1, "Attachments/a.png");
        assert!(refs[0].2);
        assert_eq!(refs[1].0, "文档");
        assert!(!refs[1].2);
    }

    #[test]
    fn inline_markdown_is_stripped_for_preview() {
        assert_eq!(strip_inline("**粗体** 和 *斜体*"), "粗体 和 斜体");
        assert_eq!(strip_inline("`code` 与 [文字](u)"), "code 与 文字");
    }

    /// 标签筛选：选中一个标签后只剩带它的便签。
    #[test]
    fn tag_filter_narrows_the_list() {
        let mut alpha = note("Alpha", "first");
        alpha.tags = vec!["工作".to_string()];
        let mut beta = note("Beta", "second");
        beta.tags = vec!["生活".to_string()];

        let mut model = Model {
            items: vec![alpha, beta],
            selected: Some(0),
            content: text_editor::Content::new(),
            dirty: false,
            chars: 0,
            status: None,
            query: String::new(),
            folder: config::notes_dir(),
            folders: Vec::new(),
            tag_filter: Some("工作".to_string()),
            preview: false,
            folder_edit: None,
            folder_delete: None,
            sheet: None,
            move_targets: Vec::new(),
            drop_target: None,
        };
        assert_eq!(model.filtered().len(), 1);
        assert_eq!(model.all_tags().len(), 2);

        model.set_tag_filter(None);
        assert_eq!(model.filtered().len(), 2);
    }

    /// 追加文本：插入图片走的就是这条路径，写完要立即落盘。
    #[test]
    fn append_text_writes_to_the_current_note() {
        let root = std::env::temp_dir().join("aqua-de-notes-append");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("append.md");
        std::fs::write(&path, "# 追加\n").unwrap();

        let mut model = Model {
            items: vec![Item {
                path: path.clone(),
                title: "追加".into(),
                preview: String::new(),
                modified: SystemTime::UNIX_EPOCH,
                tags: Vec::new(),
            }],
            selected: Some(0),
            content: text_editor::Content::with_text("# 追加\n"),
            dirty: false,
            chars: 5,
            status: None,
            query: String::new(),
            folder: root.clone(),
            folders: Vec::new(),
            tag_filter: None,
            preview: false,
            folder_edit: None,
            folder_delete: None,
            sheet: None,
            move_targets: Vec::new(),
            drop_target: None,
        };

        model.append_text("\n![图](Attachments/a.png)\n");
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("![图](Attachments/a.png)"));
        assert_eq!(model.attachments().len(), 1);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn toggling_a_task_rewrites_only_that_line_and_keeps_the_rest() {
        let mut model = Model {
            items: Vec::new(),
            selected: None,
            content: text_editor::Content::with_text("# 清单\n\n- [ ] 写报告\n- [x] 回邮件\n"),
            dirty: false,
            chars: 26,
            status: None,
            query: String::new(),
            folder: config::notes_dir(),
            folders: Vec::new(),
            tag_filter: None,
            preview: true,
            folder_edit: None,
            folder_delete: None,
            sheet: None,
            move_targets: Vec::new(),
            drop_target: None,
        };

        model.toggle_task(2);
        assert_eq!(
            model.content.text(),
            "# 清单\n\n- [x] 写报告\n- [x] 回邮件\n",
            "只翻第 2 行，标题和另一项都不动"
        );
        model.toggle_task(3);
        assert_eq!(
            model.content.text(),
            "# 清单\n\n- [x] 写报告\n- [ ] 回邮件\n"
        );
        assert!(model.dirty, "没有当前文件时也不能假装已存盘");
    }

    #[test]
    fn table_separator_and_cells_are_recognised() {
        assert!(is_table_separator("|---|:--:|---|"));
        assert!(is_table_separator("|---|"), "单列表格也合法");
        assert!(!is_table_separator("| a | b |"), "普通行不是分隔行");
        assert_eq!(
            split_table_row("| 名称 | 数量 | **粗体** |"),
            vec!["名称", "数量", "粗体"]
        );
    }
}
