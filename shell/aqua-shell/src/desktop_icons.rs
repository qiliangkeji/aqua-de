//! 桌面图标：把 `~/Desktop` 里的东西直接摆在壁纸上。
//!
//! macOS 的桌面就是一层 Finder：文件夹/文件按网格从右上角往下排，单击选中、
//! 双击打开、右键出菜单、拖动可以自由摆放。这里只做这四件事，
//! **不接管**桌面本身的点击——图标之外的区域仍然落到壁纸层（收起浮层）。
//!
//! 三个刻意的取舍：
//!
//! - **默认网格，拖动自动转自由摆放**。平时按 macOS 的默认流式排布（右上起、
//!   一列满了往左）；第一次拖动会把当前网格快照成坐标并写进 `desktop.json`，
//!   之后图标就停在手放的地方。单击不移动，不会悄悄改布局模式。
//! - **目录内容变化靠 mtime**。每秒 tick 里只 `metadata` 一下目录，变了才重扫；
//!   不引 inotify（Linux 之外没有，Windows 出图也要能跑）。
//! - **图标是画出来的**（[`crate::drag_icon`] 的纸张/文件夹），不是字体符号：
//!   字体缺字会变方框，画出来的在任何机器上都一样。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use aqua_theme::TextStyle;
use aqua_ui::IntoElement;
use aqua_ui::label;
use iced::widget::{column, container, image, mouse_area, row, stack, text, text_input};
use iced::{Alignment, Background, Border, Color, ContentFit, Element, Length, Padding};
use serde::{Deserialize, Serialize};

use crate::app::{App, Message, view_h, view_w};

/// 默认（中）格子的宽高（逻辑像素）。标签一行，格子比图标略高一点。
/// 图标大小可在桌面右键「查看显示选项」里改，实际尺寸走 [`Model::cell`]。
pub const CELL_W: f32 = 96.0;
pub const CELL_H: f32 = 98.0;
/// 图标本体的默认显示边长（纸张是 46×56 的比例，按高度装进这个方框）
pub const ICON: f32 = 64.0;
/// 第一行距屏幕顶部：菜单栏 34 + 10
pub const PAD_TOP: f32 = 44.0;
/// 网格右边缘留白
pub const PAD_RIGHT: f32 = 18.0;
/// 底部给 Dock 让出的高度（Dock 悬停放大也不会压到图标）
pub const PAD_BOTTOM: f32 = 112.0;

/// 图标大小预设：格子与字形一起缩放，列数按屏幕高度自动算。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopIconSize {
    Small,
    Medium,
    Large,
}

impl DesktopIconSize {
    pub const ALL: [Self; 3] = [Self::Small, Self::Medium, Self::Large];

    pub fn label(self) -> &'static str {
        use crate::i18n::t;
        match self {
            Self::Small => t("小", "Small"),
            Self::Medium => t("中", "Medium"),
            Self::Large => t("大", "Large"),
        }
    }

    /// 持久化用的稳定键（写进 `desktop.json`，不跟界面语言走）。
    pub fn key(self) -> &'static str {
        match self {
            Self::Small => "small",
            Self::Medium => "medium",
            Self::Large => "large",
        }
    }

    pub fn from_key(key: &str) -> Self {
        match key {
            "small" => Self::Small,
            "large" => Self::Large,
            _ => Self::Medium,
        }
    }

    /// 图标本体的显示边长
    pub fn icon(self) -> f32 {
        match self {
            Self::Small => 52.0,
            Self::Medium => ICON,
            Self::Large => 80.0,
        }
    }

    /// 一个格子的宽高；标签一行，格子比图标略高一点。
    pub fn cell(self) -> (f32, f32) {
        match self {
            Self::Small => (86.0, 88.0),
            Self::Medium => (CELL_W, CELL_H),
            Self::Large => (116.0, 118.0),
        }
    }
}

/// 桌面「整理方式」——右键菜单里的排序键。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopSort {
    Name,
    Kind,
    Modified,
    Size,
}

impl DesktopSort {
    pub const ALL: [Self; 4] = [Self::Name, Self::Kind, Self::Modified, Self::Size];

    pub fn label(self) -> &'static str {
        use crate::i18n::t;
        match self {
            Self::Name => t("名称", "Name"),
            Self::Kind => t("种类", "Kind"),
            Self::Modified => t("修改日期", "Date Modified"),
            Self::Size => t("大小", "Size"),
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Kind => "kind",
            Self::Modified => "modified",
            Self::Size => "size",
        }
    }

    pub fn from_key(key: &str) -> Self {
        match key {
            "kind" => Self::Kind,
            "modified" => Self::Modified,
            "size" => Self::Size,
            _ => Self::Name,
        }
    }
}

/// 桌面「使用叠放」的分组键。
///
/// macOS 只给两种：种类（文稿、图片、文件夹…）和日期（今天、昨天…）。
/// 分组结果不落盘——文件一动就应该换组；落盘的只有「开没开 + 按什么分」。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StackBy {
    Kind,
    Date,
}

impl StackBy {
    pub const ALL: [Self; 2] = [Self::Kind, Self::Date];

    pub fn label(self) -> &'static str {
        use crate::i18n::t;
        match self {
            Self::Kind => t("种类", "Kind"),
            Self::Date => t("修改日期", "Date Modified"),
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Kind => "kind",
            Self::Date => "date",
        }
    }

    pub fn from_key(key: &str) -> Self {
        match key {
            "date" => Self::Date,
            _ => Self::Kind,
        }
    }
}

/// 桌面上的一个「格子」：普通图标只有一项，叠放卡是一组。
///
/// 视图、命中、框选、坐标持久化都必须走 [`Model::cells`]——否则叠放一开，
/// 画出来的格子和点得到的格子就对不上了。
#[derive(Clone, Debug)]
pub struct Cell {
    /// 坐标 / 展开状态的键：普通格是文件路径，叠放格是 `stack:<组键>`。
    pub key: PathBuf,
    pub name: String,
    pub kind: IconKind,
    /// `entries` 里的下标（叠放卡 = 整组成员）
    pub members: Vec<usize>,
    /// 是不是一张叠放卡（成员 ≥ 1 且 `stacks` 开着）
    pub stack: bool,
    /// 这一摞当前是展开状态
    pub expanded: bool,
}

impl Cell {
    pub fn count(&self) -> usize {
        self.members.len()
    }

    pub fn first(&self) -> Option<usize> {
        self.members.first().copied()
    }
}

/// 文件类型只分两类：文件夹和文件。颜色/形状够区分，扩展名不该在桌面上
/// 变成十几种图标——Finder 里已经有完整的一套。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconKind {
    Volume,
    Folder,
    File,
}

/// 桌面上的一个条目
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub kind: IconKind,
    /// 「整理方式：修改日期」用；目录读不到时是 `None`
    pub modified: Option<SystemTime>,
    /// 「整理方式：大小」用；文件夹记 0
    pub size: u64,
}

impl Entry {
    fn modified(&self) -> Option<SystemTime> {
        self.modified
    }

    fn size(&self) -> u64 {
        self.size
    }

    /// 测试/出图用的最小构造：不比真实读盘多带元数据。
    pub fn new(path: PathBuf, name: String, kind: IconKind) -> Self {
        Self {
            path,
            name,
            kind,
            modified: None,
            size: 0,
        }
    }
}

/// 桌面的排序规则（`reload` 与测试共用一份，别写两遍）。
pub fn sort_entries(entries: &mut [Entry], sort: DesktopSort) {
    // 卷永远排最前：U 盘/移动硬盘插上就该在第一屏看见。其余按用户选的
    // 「整理方式」；名称/种类两种沿用 Finder 的「文件夹在前」。
    entries.sort_by(|a, b| {
        let volume = (a.kind != IconKind::Volume).cmp(&(b.kind != IconKind::Volume));
        let folders = match sort {
            DesktopSort::Name | DesktopSort::Kind => {
                (a.kind == IconKind::File).cmp(&(b.kind == IconKind::File))
            }
            DesktopSort::Modified | DesktopSort::Size => std::cmp::Ordering::Equal,
        };
        let name = a.name.to_lowercase().cmp(&b.name.to_lowercase());
        let exact = a.name.cmp(&b.name);
        volume.then(folders).then(match sort {
            DesktopSort::Name => name.then(exact),
            DesktopSort::Kind => kind_rank(a.kind)
                .cmp(&kind_rank(b.kind))
                .then(name)
                .then(exact),
            // 修改日期默认新在前，大小默认大在前——和 Finder 的列头第一次点一致
            DesktopSort::Modified => b.modified().cmp(&a.modified()).then(name).then(exact),
            DesktopSort::Size => b.size().cmp(&a.size()).then(name).then(exact),
        })
    });
}

/// 目录指纹：mtime + 目录项数。只看 mtime 的话，同一秒内「删一个再建一个」
/// 在粗粒度文件系统上可能看不出来；带上项数就不会。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
}

pub struct Model {
    /// 盯着的目录（`~/Desktop` 或 XDG 指定的桌面）
    pub dir: PathBuf,
    pub entries: Vec<Entry>,
    /// 当前认到的外接卷（挂载点）。桌面把它们排在文件前面；
    /// 每 tick 比一次，插拔 U 盘后桌面会自己刷新。
    pub volumes: Vec<PathBuf>,
    /// 主选中项（菜单 / 打开 / 简介都拿它）；多选集合见 `selection`。
    pub selected: Option<usize>,
    /// 多选集合。普通点选只留一项，⌘ 点选切换，⇧ 连选补齐一段。
    pub selection: BTreeSet<usize>,
    /// ⇧ 连选的锚点。
    pub anchor: Option<usize>,
    /// 自由摆放：拖动图标改位置；关掉时按右上角网格流式排布。
    pub free_place: bool,
    /// 自由摆放的坐标（屏幕逻辑像素，相对桌面左上角），按绝对路径存。
    pub positions: BTreeMap<PathBuf, (f32, f32)>,
    /// 正在重新命名的那一格（Enter 开始，回车提交、Esc 取消）。
    pub rename: Option<Rename>,
    /// 整理方式：名称 / 种类 / 修改日期 / 大小
    pub sort: DesktopSort,
    /// 图标大小预设
    pub icon_size: DesktopIconSize,
    /// 网格间距是否放宽（「查看显示选项 → 网格间距：宽」）
    pub wide_gap: bool,
    /// 标签放在图标右侧（macOS 的「标签位置：右」）
    pub label_right: bool,
    /// 「使用叠放」：同类文件收成一摞。与 `free_place` 互斥（叠放要靠网格定位）。
    pub stacks: bool,
    /// 叠放按什么分组
    pub stack_by: StackBy,
    /// 当前展开的那一摞（`Cell::key`）；`None` = 全部收着。
    pub expanded: Option<PathBuf>,
    stamp: Option<Stamp>,
    /// 只报一次：目录读不了时给一条可见提示，别每秒刷屏
    pub error: Option<String>,
}

/// 桌面图标的重命名草稿
#[derive(Clone, Debug)]
pub struct Rename {
    pub index: usize,
    pub draft: String,
}

/// `~/.local/state/aqua/desktop.json` 的内容。路径用字符串，方便手改。
#[derive(Debug, Default, Serialize, Deserialize)]
struct LayoutFile {
    #[serde(default)]
    free: bool,
    #[serde(default)]
    positions: BTreeMap<String, [f32; 2]>,
    /// 整理方式（`name` / `kind` / `modified` / `size`）
    #[serde(default)]
    sort: String,
    /// 图标大小（`small` / `medium` / `large`）
    #[serde(default)]
    icon_size: String,
    /// 网格间距放宽
    #[serde(default)]
    wide_gap: bool,
    /// 标签在图标右侧
    #[serde(default)]
    label_right: bool,
    /// 使用叠放
    #[serde(default)]
    stacks: bool,
    /// 叠放方式（`kind` / `date`）
    #[serde(default)]
    stack_by: String,
}

impl Model {
    pub fn new() -> Self {
        let dir = desktop_dir();
        let mut model = Self {
            dir,
            entries: Vec::new(),
            volumes: Vec::new(),
            selected: None,
            selection: BTreeSet::new(),
            anchor: None,
            free_place: false,
            positions: BTreeMap::new(),
            rename: None,
            sort: DesktopSort::Name,
            icon_size: DesktopIconSize::Medium,
            wide_gap: false,
            label_right: false,
            stacks: false,
            stack_by: StackBy::Kind,
            expanded: None,
            stamp: None,
            error: None,
        };
        if !cfg!(test) {
            model.load_layout();
        }
        model.reload();
        model
    }

    /// 空模型：`--design` 出图用。设计稿的桌面没有图标，也不该把出图机的
    /// `~/Desktop` 混进基线图里。
    pub fn empty() -> Self {
        Self {
            dir: desktop_dir(),
            entries: Vec::new(),
            volumes: Vec::new(),
            selected: None,
            selection: BTreeSet::new(),
            anchor: None,
            free_place: false,
            positions: BTreeMap::new(),
            rename: None,
            sort: DesktopSort::Name,
            icon_size: DesktopIconSize::Medium,
            wide_gap: false,
            label_right: false,
            stacks: false,
            stack_by: StackBy::Kind,
            expanded: None,
            stamp: None,
            error: None,
        }
    }

    /// 当前格子尺寸（图标大小 + 「标签位置：右」+ 网格间距）。
    ///
    /// 桌面图标是绝对定位的，格子尺寸必须和视图、命中测试共用一份，
    /// 否则点了半天点不到图标。
    pub fn cell(&self) -> (f32, f32) {
        let (mut w, mut h) = self.icon_size.cell();
        if self.label_right {
            // 标签挪到右边：格子变成「图标 + 一行字」的横向长条
            w += self.label_width() + 12.0;
            h = h.max(self.icon_size.icon() + 14.0);
        }
        (w, h)
    }

    /// 右侧标签可用的宽度
    pub fn label_width(&self) -> f32 {
        78.0
    }

    /// 格子之间的额外间距（「网格间距：宽」）
    pub fn gap(&self) -> f32 {
        if self.wide_gap { 18.0 } else { 0.0 }
    }

    /// 一列能放几个格子
    pub fn rows(&self, height: f32) -> usize {
        let (_, cell_h) = self.cell();
        let usable = (height - PAD_TOP - PAD_BOTTOM).max(cell_h);
        (((usable + self.gap()) / (cell_h + self.gap())).floor() as usize).max(1)
    }

    /// 第 `index` 个格子的左上角；放不下（超出最左一列）返回 `None`。
    ///
    /// macOS 的流向：从右上角开始**向下**，一列满了往左一列。
    pub fn slot(&self, index: usize, width: f32, height: f32) -> Option<(f32, f32)> {
        let (cell_w, cell_h) = self.cell();
        let stride_x = cell_w + self.gap();
        let stride_y = cell_h + self.gap();
        let rows = self.rows(height);
        let column = index / rows;
        let row = index % rows;
        let x = width - PAD_RIGHT - cell_w - column as f32 * stride_x;
        if x < 8.0 {
            return None;
        }
        Some((x, PAD_TOP + row as f32 * stride_y))
    }

    /// 当前要画的格子。叠放关着时一格一项；开着时同类收成一摞，
    /// 展开的那一摞把自己连同成员一起摊开。
    pub fn cells(&self) -> Vec<Cell> {
        if !self.stacks {
            return self
                .entries
                .iter()
                .enumerate()
                .map(|(index, entry)| Cell {
                    key: entry.path.clone(),
                    name: entry.name.clone(),
                    kind: entry.kind,
                    members: vec![index],
                    stack: false,
                    expanded: false,
                })
                .collect();
        }

        // 组键按第一项出现的顺序排（`entries` 已经按用户的排序键排过）：
        // 叠放不该自己发明一套顺序。
        let mut order: Vec<PathBuf> = Vec::new();
        let mut groups: BTreeMap<PathBuf, Vec<usize>> = BTreeMap::new();
        for (index, entry) in self.entries.iter().enumerate() {
            let key = self.stack_key(entry);
            if !groups.contains_key(&key) {
                order.push(key.clone());
            }
            groups.entry(key).or_default().push(index);
        }

        let mut cells = Vec::with_capacity(order.len());
        for key in order {
            let members = groups.remove(&key).unwrap_or_default();
            let Some(first) = members.first().copied() else {
                continue;
            };
            let entry = &self.entries[first];
            let expanded = self.expanded.as_ref() == Some(&key);
            cells.push(Cell {
                name: self.stack_name(&key, entry),
                kind: stack_icon_kind(&key, entry.kind),
                key,
                members: members.clone(),
                stack: true,
                expanded,
            });
            // 展开：成员接在这一摞后面，点哪一项就打开哪一项。
            if expanded && members.len() > 1 {
                for index in members {
                    let entry = &self.entries[index];
                    cells.push(Cell {
                        key: entry.path.clone(),
                        name: entry.name.clone(),
                        kind: entry.kind,
                        members: vec![index],
                        stack: false,
                        expanded: false,
                    });
                }
            }
        }
        cells
    }

    /// 一条文件属于哪一摞（`stack:<by>:<组>`，组名是稳定 ASCII，落盘不跟语言走）。
    fn stack_key(&self, entry: &Entry) -> PathBuf {
        let group = match self.stack_by {
            StackBy::Kind => kind_stack_key(entry),
            StackBy::Date => date_stack_key(entry.modified),
        };
        PathBuf::from(format!("stack:{}:{group}", self.stack_by.key()))
    }

    /// 叠放卡上的字：用一个成员代表这一组。
    fn stack_name(&self, key: &Path, entry: &Entry) -> String {
        use crate::i18n::t;
        let group = key
            .to_str()
            .and_then(|text| text.rsplit(':').next())
            .unwrap_or_default();
        match self.stack_by {
            StackBy::Kind => match group {
                "folder" => t("文件夹", "Folders").to_string(),
                "disk" => t("磁盘", "Disks").to_string(),
                "image" => t("图片", "Images").to_string(),
                "document" => t("文稿", "Documents").to_string(),
                "archive" => t("归档", "Archives").to_string(),
                "movie" => t("影片", "Movies").to_string(),
                "audio" => t("音乐", "Music").to_string(),
                _ => entry.name.clone(),
            },
            StackBy::Date => match group {
                "today" => t("今天", "Today").to_string(),
                "yesterday" => t("昨天", "Yesterday").to_string(),
                "week" => t("过去 7 天", "Previous 7 Days").to_string(),
                "month" => t("过去 30 天", "Previous 30 Days").to_string(),
                _ => t("更早", "Earlier").to_string(),
            },
        }
    }

    /// 第 `index` 个格子（视图 / 命中 / 拖拽共用的唯一入口）。
    pub fn cell_at(&self, index: usize) -> Option<Cell> {
        self.cells().into_iter().nth(index)
    }

    /// 某个格子的左上角。叠放要靠网格，所以只用 `positions` 里的自由坐标。
    pub fn cell_position(&self, index: usize, width: f32, height: f32) -> Option<(f32, f32)> {
        let cell = self.cell_at(index)?;
        let (cell_w, cell_h) = self.cell();
        if self.free_place
            && let Some((x, y)) = self.positions.get(&cell.key)
        {
            return Some((
                x.clamp(0.0, (width - cell_w).max(0.0)),
                y.clamp(PAD_TOP, (height - PAD_BOTTOM - cell_h).max(PAD_TOP)),
            ));
        }
        self.slot(index, width, height)
    }

    /// 展开一摞（点开叠放卡）。
    pub fn expand_stack(&mut self, key: PathBuf) {
        self.expanded = Some(key);
    }

    pub fn collapse_stack(&mut self) {
        self.expanded = None;
    }

    /// 开着叠放时点一张卡：收着的展开，展开的收起。
    pub fn toggle_stack(&mut self, key: PathBuf) {
        if self.expanded.as_ref() == Some(&key) {
            self.expanded = None;
        } else {
            self.expanded = Some(key);
        }
    }

    /// 「使用叠放」开关。和自由摆放互斥：叠放要靠网格槽位，自由坐标下没有格子。
    pub fn toggle_stacks(&mut self) -> bool {
        self.stacks = !self.stacks;
        if self.stacks {
            self.free_place = false;
            self.expanded = None;
        }
        self.save_layout();
        self.stacks
    }

    pub fn set_stack_by(&mut self, by: StackBy) {
        self.stack_by = by;
        self.expanded = None;
        self.save_layout();
    }

    /// 重扫目录。目录不存在不是错误（很多机器没有 `~/Desktop`），只是空。
    pub fn reload(&mut self) {
        // 选中项按路径保留：排序变化后下标会换，按 index 硬留会把选中挪到
        // 另一个文件上。
        let selected_paths: Vec<PathBuf> = self
            .selected_paths()
            .into_iter()
            .map(Path::to_path_buf)
            .collect();
        let primary_path = self.selected_path().map(Path::to_path_buf);

        let mut entries = Vec::new();
        let mut error = None;

        match std::fs::read_dir(&self.dir) {
            Ok(read) => {
                for entry in read.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    // 桌面不显示点文件：`.DS_Store` 之类的实现细节不该占格子
                    if name.starts_with('.') {
                        continue;
                    }
                    let path = entry.path();
                    let meta = entry.metadata().ok();
                    let kind = if path.is_dir() {
                        IconKind::Folder
                    } else {
                        IconKind::File
                    };
                    entries.push(Entry {
                        path,
                        name,
                        kind,
                        modified: meta.as_ref().and_then(|meta| meta.modified().ok()),
                        size: meta.as_ref().map(|meta| meta.len()).unwrap_or(0),
                    });
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => error = Some(format!("{}: {err}", self.dir.display())),
        }

        // 外接卷排在桌面文件前面：U 盘/移动硬盘插上就该在第一屏看见。
        let volumes = external_volumes();
        for path in &volumes {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| path.display().to_string());
            entries.push(Entry {
                path: path.clone(),
                name,
                kind: IconKind::Volume,
                modified: None,
                size: 0,
            });
        }

        // 卷永远排最前：U 盘/移动硬盘插上就该在第一屏看见。其余按用户选的
        // 「整理方式」；名称/种类两种沿用 Finder 的「文件夹在前」。
        sort_entries(&mut entries, self.sort);

        self.entries = entries;
        self.volumes = volumes;
        self.selection = selected_paths
            .iter()
            .filter_map(|path| self.entries.iter().position(|entry| &entry.path == path))
            .collect();
        self.selected = primary_path
            .and_then(|path| self.entries.iter().position(|entry| entry.path == path))
            .or_else(|| self.selection.iter().next().copied());
        self.anchor = self.selected;
        self.stamp = stamp_of(&self.dir);
        self.error = error;
    }

    /// tick 里调用：目录没变就什么都不做。
    pub fn refresh_if_changed(&mut self) -> bool {
        // 桌面目录和挂载表都要看：U 盘插拔不会改 `~/Desktop` 的 mtime。
        if stamp_of(&self.dir) == self.stamp && external_volumes() == self.volumes {
            return false;
        }
        self.reload();
        true
    }

    pub fn selected_path(&self) -> Option<&Path> {
        self.selected
            .or_else(|| self.selection.iter().next().copied())
            .and_then(|index| self.entries.get(index))
            .map(|entry| entry.path.as_path())
    }

    /// 当前选中的所有路径（按桌面顺序，主选中项稳定在前）。
    pub fn selected_paths(&self) -> Vec<&Path> {
        let mut indices: Vec<usize> = self.selection.iter().copied().collect();
        if let Some(selected) = self.selected {
            indices.retain(|index| *index != selected);
            indices.insert(0, selected);
        }
        indices
            .into_iter()
            .filter_map(|index| self.entries.get(index))
            .map(|entry| entry.path.as_path())
            .collect()
    }

    pub fn is_selected(&self, index: usize) -> bool {
        self.selection.contains(&index) || self.selected == Some(index)
    }

    /// 普通点击：只留这一项，并把它设为锚点。
    pub fn select_only(&mut self, index: usize) {
        if index >= self.entries.len() {
            return;
        }
        self.selection.clear();
        self.selection.insert(index);
        self.selected = Some(index);
        self.anchor = Some(index);
    }

    /// ⌘ 点击：切换单项，锚点保持不动（和 Finder 一致）。
    pub fn toggle(&mut self, index: usize) {
        if index >= self.entries.len() {
            return;
        }
        if self.selection.remove(&index) {
            self.selected = self.selection.iter().next().copied();
        } else {
            self.selection.insert(index);
            self.selected = Some(index);
        }
        if self.anchor.is_none() {
            self.anchor = Some(index);
        }
    }

    /// ⇧ 点击：从锚点连到这一项，替换掉原来的整段选择。
    pub fn select_range(&mut self, index: usize) {
        let Some(anchor) = self.anchor else {
            self.select_only(index);
            return;
        };
        if index >= self.entries.len() {
            return;
        }
        let (from, to) = if anchor <= index {
            (anchor, index)
        } else {
            (index, anchor)
        };
        self.selection = (from..=to).collect();
        self.selected = Some(index);
    }

    pub fn select_all(&mut self) {
        self.selection = (0..self.entries.len()).collect();
        self.selected = self.entries.len().checked_sub(1);
        if self.anchor.is_none() {
            self.anchor = self.selected;
        }
    }

    pub fn clear_selection(&mut self) {
        self.selection.clear();
        self.selected = None;
        self.anchor = None;
    }

    /// 设某组下标为选中（框选结果）。空组时 `primary` 为 `None`。
    pub fn set_selection(&mut self, indices: BTreeSet<usize>, primary: Option<usize>) {
        self.selection = indices;
        self.selected = primary.filter(|index| self.selection.contains(index));
        if self.selected.is_none() {
            self.selected = self.selection.iter().next().copied();
        }
        if self.selected.is_some() && self.anchor.is_none() {
            self.anchor = self.selected;
        }
    }

    /// 图标当前的左上角：自由摆放优先，没有记录就回落到网格。
    pub fn position(&self, index: usize, width: f32, height: f32) -> Option<(f32, f32)> {
        let (cell_w, cell_h) = self.cell();
        if self.free_place
            && let Some(entry) = self.entries.get(index)
            && let Some((x, y)) = self.positions.get(&entry.path)
        {
            return Some((
                x.clamp(0.0, (width - cell_w).max(0.0)),
                y.clamp(PAD_TOP, (height - PAD_BOTTOM - cell_h).max(PAD_TOP)),
            ));
        }
        self.slot(index, width, height)
    }

    pub fn set_position(&mut self, index: usize, x: f32, y: f32, width: f32, height: f32) {
        let Some(entry) = self.entries.get(index) else {
            return;
        };
        let path = entry.path.clone();
        let (cell_w, cell_h) = self.cell();
        let x = x.clamp(0.0, (width - cell_w).max(0.0));
        let y = y.clamp(PAD_TOP, (height - PAD_BOTTOM - cell_h).max(PAD_TOP));
        self.positions.insert(path, (x, y));
    }

    /// 「整理图标」：清掉自由坐标，回到默认网格；模式保持不变。
    pub fn arrange(&mut self) {
        self.positions.clear();
        self.save_layout();
    }

    /// 第一次拖图标时，把当前网格快照成自由坐标。
    ///
    /// macOS 的桌面图标本来就能随手拖，不该先让用户去右键菜单勾「自由摆放」。
    /// 这里只在指针真的挪过阈值后调用（单击不会走到），所以默认的网格排布
    /// 不会被一次选中破坏；快照之后每个图标都有坐标，拖动不会重叠。
    pub fn start_free_place_from_grid(&mut self, width: f32, height: f32) -> bool {
        if self.free_place {
            return false;
        }
        self.free_place = true;
        self.stacks = false;
        self.expanded = None;
        for index in 0..self.entries.len() {
            if let Some((x, y)) = self.slot(index, width, height) {
                self.positions
                    .insert(self.entries[index].path.clone(), (x, y));
            }
        }
        self.save_layout();
        true
    }

    pub fn toggle_free_place(&mut self) -> bool {
        self.free_place = !self.free_place;
        if self.free_place {
            // 叠放卡是一摞格子，没法和「按像素摆」同时成立。
            self.stacks = false;
            self.expanded = None;
        }
        self.save_layout();
        self.free_place
    }

    /// 「整理方式」：换排序键后重排，并把选择按路径留住（`reload` 自己会留）。
    pub fn set_sort(&mut self, sort: DesktopSort) {
        self.sort = sort;
        self.reload();
        self.save_layout();
    }

    pub fn set_icon_size(&mut self, size: DesktopIconSize) {
        self.icon_size = size;
        self.save_layout();
    }

    pub fn toggle_wide_gap(&mut self) {
        self.wide_gap = !self.wide_gap;
        self.save_layout();
    }

    pub fn toggle_label_right(&mut self) {
        self.label_right = !self.label_right;
        self.save_layout();
    }

    fn layout_path() -> PathBuf {
        crate::config::state_dir().join("desktop.json")
    }

    pub fn load_layout(&mut self) {
        self.load_layout_from(&Self::layout_path());
    }

    fn load_layout_from(&mut self, path: &Path) {
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let Ok(layout) = serde_json::from_str::<LayoutFile>(&text) else {
            return;
        };
        self.free_place = layout.free;
        self.sort = DesktopSort::from_key(&layout.sort);
        self.icon_size = DesktopIconSize::from_key(&layout.icon_size);
        self.wide_gap = layout.wide_gap;
        self.label_right = layout.label_right;
        self.stacks = layout.stacks;
        self.stack_by = StackBy::from_key(&layout.stack_by);
        self.expanded = None;
        self.positions = layout
            .positions
            .into_iter()
            .map(|(path, [x, y])| (PathBuf::from(path), (x, y)))
            .collect();
    }

    pub fn save_layout(&self) {
        if cfg!(test) {
            return;
        }
        let _ = self.save_layout_to(&Self::layout_path());
    }

    fn save_layout_to(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            crate::config::ensure_dir(parent).map_err(|error| error.to_string())?;
        }
        let layout = LayoutFile {
            free: self.free_place,
            positions: self
                .positions
                .iter()
                .map(|(path, (x, y))| (path.display().to_string(), [*x, *y]))
                .collect(),
            sort: self.sort.key().to_string(),
            icon_size: self.icon_size.key().to_string(),
            wide_gap: self.wide_gap,
            label_right: self.label_right,
            stacks: self.stacks,
            stack_by: self.stack_by.key().to_string(),
        };
        let body = serde_json::to_string_pretty(&layout).map_err(|error| error.to_string())?;
        crate::atomic::write_with_backup(path, body.as_bytes()).map_err(|error| error.to_string())
    }

    /// Enter：从当前选中项开始改名。
    pub fn start_rename(&mut self, index: Option<usize>) {
        let index = index.or(self.selected);
        let Some(index) = index else { return };
        let Some(entry) = self.entries.get(index) else {
            return;
        };
        // 外接卷不给改名：卷标是文件系统的事，改了下次插拔就回来
        if entry.kind == IconKind::Volume {
            return;
        }
        self.rename = Some(Rename {
            index,
            draft: entry.name.clone(),
        });
    }

    pub fn rename_draft(&mut self, text: String) {
        if let Some(rename) = &mut self.rename {
            rename.draft = text;
        }
    }

    pub fn cancel_rename(&mut self) {
        self.rename = None;
    }

    /// 提交改名。成功返回 `Ok(Some(新路径))`；名字没变返回 `Ok(None)`。
    pub fn commit_rename(&mut self) -> Result<Option<PathBuf>, String> {
        let Some(rename) = self.rename.take() else {
            return Ok(None);
        };
        let name = rename.draft.trim().to_string();
        let Some(entry) = self.entries.get(rename.index) else {
            return Ok(None);
        };
        if name.is_empty() || name == entry.name {
            return Ok(None);
        }
        if name.contains('/') || name == "." || name == ".." {
            return Err(crate::i18n::t(
                "名字里不能有「/」，也不能是 . 或 ..",
                "The name can’t contain “/” or be “.” or “..”.",
            )
            .to_string());
        }
        let target = entry
            .path
            .parent()
            .map(|parent| parent.join(&name))
            .unwrap_or_else(|| PathBuf::from(&name));
        if target.exists() {
            return Err(crate::i18n::t_fmt(
                "「{}」已经存在。",
                "“{}” already exists.",
                &[name.clone()],
            ));
        }
        let old = entry.path.clone();
        std::fs::rename(&old, &target).map_err(|error| {
            crate::i18n::t_fmt(
                "重新命名失败：{}",
                "Couldn't rename it: {}",
                &[error.to_string()],
            )
        })?;
        // 自由摆放的坐标跟着文件走，不然改个名图标就飞回网格
        if let Some(position) = self.positions.remove(&old) {
            self.positions.insert(target.clone(), position);
        }
        self.selection.clear();
        self.selected = Some(rename.index);
        self.selection.insert(rename.index);
        self.reload();
        if let Some(index) = self.entries.iter().position(|entry| entry.path == target) {
            self.select_only(index);
        }
        self.save_layout();
        Ok(Some(target))
    }

    /// 桌面右键「制作副本」，一次给每个选中项复制一份。
    pub fn duplicate_selected(&mut self) -> Result<usize, String> {
        let paths: Vec<PathBuf> = self
            .selected_paths()
            .into_iter()
            .map(Path::to_path_buf)
            .collect();
        if paths.is_empty() {
            return Ok(0);
        }
        let mut count = 0;
        for path in paths {
            let Some(parent) = path.parent() else {
                continue;
            };
            let stem = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| {
                    path.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default()
                });
            let ext = path
                .extension()
                .map(|ext| ext.to_string_lossy().into_owned());
            let name = crate::config::unique_name(parent, &stem, ext.as_deref());
            let target = parent.join(name);
            if path.is_dir() {
                crate::drop::copy_tree(&path, &target)?;
            } else {
                std::fs::copy(&path, &target).map_err(|error| {
                    crate::i18n::t_fmt(
                        "复制「{}」失败：{}",
                        "Couldn't copy “{}”: {}",
                        &[path.display().to_string(), error.to_string()],
                    )
                })?;
            }
            count += 1;
        }
        self.reload();
        self.save_layout();
        Ok(count)
    }

    /// 「制作替身」：软链到同目录；源是卷时链到卷根。
    pub fn alias_selected(&mut self) -> Result<usize, String> {
        let paths: Vec<PathBuf> = self
            .selected_paths()
            .into_iter()
            .map(Path::to_path_buf)
            .collect();
        let mut count = 0;
        for path in paths {
            let Some(parent) = path.parent() else {
                continue;
            };
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let stem = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| name.clone());
            let ext = path
                .extension()
                .map(|ext| ext.to_string_lossy().into_owned());
            // 替身名字统一成「原名 替身」，重名自动编号
            let base = crate::i18n::t_fmt("{} 替身", "{} alias", &[stem]);
            let target_name = crate::config::unique_name(parent, &base, ext.as_deref());
            let target = parent.join(target_name);
            #[cfg(unix)]
            std::os::unix::fs::symlink(&path, &target).map_err(|error| {
                crate::i18n::t_fmt(
                    "制作替身失败：{}",
                    "Couldn't make the alias: {}",
                    &[error.to_string()],
                )
            })?;
            #[cfg(not(unix))]
            {
                // Windows 上给普通文件建软链要管理员权限，复制一份最稳。
                if path.is_dir() {
                    crate::drop::copy_tree(&path, &target)?;
                } else {
                    std::fs::copy(&path, &target).map_err(|error| error.to_string())?;
                }
            }
            count += 1;
        }
        self.reload();
        self.save_layout();
        Ok(count)
    }

    /// 「压缩」：把选中项压成一个包，放在桌面。
    pub fn compress_selected(&mut self) -> Result<PathBuf, String> {
        let paths: Vec<PathBuf> = self
            .selected_paths()
            .into_iter()
            .map(Path::to_path_buf)
            .collect();
        let Some(first) = paths.first() else {
            return Err(crate::i18n::t(
                "先选中要压缩的项目。",
                "Select something to compress first.",
            )
            .to_string());
        };
        let (parent, children) = if paths.len() == 1 {
            if first.is_dir() {
                (
                    first.clone(),
                    std::fs::read_dir(first)
                        .map_err(|error| error.to_string())?
                        .flatten()
                        .map(|entry| entry.file_name().to_string_lossy().into_owned())
                        .collect::<Vec<_>>(),
                )
            } else {
                let parent = first
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| self.dir.clone());
                let name = first
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (parent, vec![name])
            }
        } else if let Some(parent) = first.parent() {
            (
                parent.to_path_buf(),
                paths
                    .iter()
                    .filter_map(|path| {
                        path.file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                    })
                    .collect(),
            )
        } else {
            return Err(
                crate::i18n::t("找不到父目录。", "Couldn't find the parent folder.").to_string(),
            );
        };
        let stem = first
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| crate::i18n::t("归档", "Archive").to_string());
        let archive = crate::apps::finder::compress_children(&parent, &stem, &children)?;
        if archive.parent() != Some(self.dir.as_path()) {
            let name = archive
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let target = self
                .dir
                .join(crate::config::unique_name(&self.dir, &name, None));
            if let Err(error) = std::fs::rename(&archive, &target) {
                return Err(error.to_string());
            }
            self.reload();
            return Ok(target);
        }
        self.reload();
        Ok(archive)
    }

    /// 给选中项打标签（`None` = 清除）。
    pub fn set_tag(&mut self, tag: Option<crate::config::TagColor>) -> usize {
        let paths: Vec<PathBuf> = self
            .selected_paths()
            .into_iter()
            .map(Path::to_path_buf)
            .collect();
        let mut tags = crate::config::load_tags();
        for path in &paths {
            match tag {
                Some(color) => {
                    tags.insert(path.clone(), color);
                }
                None => {
                    tags.remove(path);
                }
            }
        }
        let _ = crate::config::save_tags(&tags);
        paths.len()
    }

    /// 出图用：不看真实目录，摆一组固定的条目（`AQUA_SHOT_DESKTOP_ICONS=1`）。
    ///
    /// 只在 `--shot` 里调用，不进正常运行路径。
    pub fn seed_sample(&mut self) {
        let home = PathBuf::from("/Users/aqua/Desktop");
        let samples = [
            ("项目资料", IconKind::Folder),
            ("截图 2026-12-05.png", IconKind::File),
            ("预算.numbers", IconKind::File),
            ("设计稿.fig", IconKind::File),
            ("说明.txt", IconKind::File),
            ("归档", IconKind::Folder),
        ];
        self.entries = samples
            .into_iter()
            .map(|(name, kind)| Entry {
                path: home.join(name),
                name: name.to_string(),
                kind,
                modified: None,
                size: 0,
            })
            .collect();
        self.selected = Some(1);
        self.selection = [1].into_iter().collect();
        self.anchor = Some(1);
        self.stamp = None;
        self.volumes = Vec::new();
        self.error = None;
    }
}

impl Default for Model {
    fn default() -> Self {
        Self::new()
    }
}

/// 桌面排序：外接卷 0、文件夹 1、文件 2。
fn kind_rank(kind: IconKind) -> u8 {
    match kind {
        IconKind::Volume => 0,
        IconKind::Folder => 1,
        IconKind::File => 2,
    }
}

/// 「按种类叠放」的组名。只看扩展名，不做 MIME 嗅探——桌面上摆一本书
/// 不该为此去读每个文件头。
fn kind_stack_key(entry: &Entry) -> &'static str {
    if entry.kind == IconKind::Volume {
        return "disk";
    }
    if entry.kind == IconKind::Folder {
        return "folder";
    }
    let ext = entry
        .path
        .extension()
        .map(|ext| ext.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "bmp" | "svg" | "tif" | "tiff" => {
            "image"
        }
        "txt" | "md" | "rtf" | "pdf" | "doc" | "docx" | "pages" | "numbers" | "key" | "odt" => {
            "document"
        }
        "zip" | "tar" | "gz" | "bz2" | "xz" | "7z" | "rar" | "dmg" => "archive",
        "mp4" | "mov" | "mkv" | "avi" | "webm" => "movie",
        "mp3" | "m4a" | "wav" | "flac" | "aac" | "ogg" => "audio",
        _ => "other",
    }
}

/// 叠放卡的图标形状：文件夹摞还是纸摞。
fn stack_icon_kind(key: &Path, fallback: IconKind) -> IconKind {
    let group = key
        .to_str()
        .and_then(|text| text.rsplit(':').next())
        .unwrap_or_default();
    match group {
        "folder" => IconKind::Folder,
        "disk" => IconKind::Volume,
        _ => match fallback {
            IconKind::Volume => IconKind::Volume,
            IconKind::Folder => IconKind::Folder,
            IconKind::File => IconKind::File,
        },
    }
}

/// 「按修改日期叠放」的组名。只按 24h 天粒度算，跨时区/夏令时误差在
/// 桌面叠放里看不出来，不值得为此引一个时区库。
fn date_stack_key(modified: Option<SystemTime>) -> &'static str {
    let Some(modified) = modified else {
        return "earlier";
    };
    let Ok(now) = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH) else {
        return "earlier";
    };
    let Ok(then) = modified.duration_since(SystemTime::UNIX_EPOCH) else {
        return "earlier";
    };
    const DAY: u64 = 24 * 60 * 60;
    let today = now.as_secs() / DAY;
    let day = then.as_secs() / DAY;
    match today.saturating_sub(day) {
        0 => "today",
        1 => "yesterday",
        2..=7 => "week",
        8..=30 => "month",
        _ => "earlier",
    }
}

fn stamp_of(dir: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(dir).ok()?;
    Some(Stamp {
        modified: meta.modified().ok(),
        len: meta.len(),
    })
}

/// 外接卷的挂载点（U 盘、移动硬盘、光驱）。
///
/// udisks / gvfs 默认把它们挂在 `/run/media/<user>/<label>` 或 `/media/<user>/<label>`；
/// `mount` 手工挂的通常在 `/mnt/<label>`。只看这三个位置，**不**扫整个根，
/// 免得把 `/`、`/home` 这类系统挂载画到桌面上。
pub fn external_volumes() -> Vec<PathBuf> {
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .ok()
        .filter(|name| !name.is_empty());

    let mut roots = Vec::new();
    if let Some(user) = &user {
        roots.push(PathBuf::from("/run/media").join(user));
        roots.push(PathBuf::from("/media").join(user));
    }
    roots.push(PathBuf::from("/mnt"));

    let mut found = Vec::new();
    for root in roots {
        let Ok(read) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            // `/mnt` 下经常有建好但没挂东西的空目录；只认真正的挂载点，
            // 免得桌面上凭空多出几个“磁盘”。
            if path.is_dir() && is_mount_point(&path) {
                found.push(path);
            }
        }
    }
    found.sort();
    found.dedup();
    found
}

/// 这个目录是不是 `/proc/self/mountinfo` 里的挂载点。
///
/// mountinfo 的第五列是挂载点，空格/制表符/反斜杠会被转义成 `\040` 等八进制。
fn is_mount_point(path: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        let Ok(text) = std::fs::read_to_string("/proc/self/mountinfo") else {
            return false;
        };
        let target = path.to_string_lossy();
        text.lines().any(|line| {
            line.split_whitespace()
                .nth(4)
                .map(unescape_mount)
                .is_some_and(|mount| mount == target)
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        false
    }
}

#[cfg(target_os = "linux")]
fn unescape_mount(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'\\'
            && index + 3 < bytes.len()
            && bytes[index + 1..index + 4]
                .iter()
                .all(|byte| (b'0'..=b'7').contains(byte))
        {
            let value = (u32::from(bytes[index + 1] - b'0') * 64
                + u32::from(bytes[index + 2] - b'0') * 8
                + u32::from(bytes[index + 3] - b'0')) as u8;
            out.push(value);
            index += 4;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 拖到 Dock 的应用 → 桌面替身（macOS 的 alias）。
///
/// 不是符号链接：内置应用的「本体」在壳里，没有可链的文件；这里写一份最小的
/// `.desktop` 文本，名字用 `.app`（桌面上看起来就是一个应用）。双击时
/// [`shortcut_app`] 认出 `X-Aqua-App`，直接照常启动，不依赖 `xdg-open` 怎么
/// 处理 `.desktop`。
pub fn create_app_shortcut(dir: &Path, key: &str) -> Result<PathBuf, String> {
    let Some(name) = crate::dock::name_of(key) else {
        return Err(crate::i18n::t("这个应用没有名字，没法做替身", "This app has no name").to_string());
    };
    if dir.as_os_str().is_empty() {
        return Err(crate::i18n::t("找不到桌面目录", "No Desktop folder").to_string());
    }
    std::fs::create_dir_all(dir).map_err(|error| {
        crate::i18n::t_fmt(
            "创建桌面目录失败：{}",
            "Couldn't create the Desktop folder: {}",
            &[error.to_string()],
        )
    })?;
    let file_name = crate::config::unique_name(dir, name, Some("app"));
    let path = dir.join(file_name);
    let body = format!(
        "[Desktop Entry]\nType=Application\nVersion=1.0\nName={name}\nExec=aqua-shell --open {key}\nX-Aqua-App={key}\nTerminal=false\n"
    );
    std::fs::write(&path, body).map_err(|error| {
        crate::i18n::t_fmt(
            "写入替身失败：{}",
            "Couldn't write the alias: {}",
            &[error.to_string()],
        )
    })?;
    Ok(path)
}

/// `.app` / `.desktop` 快捷方式 → 内置或已安装应用 key。
///
/// 只认两种来源：`X-Aqua-App=`（我们自己写的替身）和 `Exec=aqua-shell --open <key>`
/// （方便用户手写 / 旧版本）。普通 `.desktop` 再按文件名对一次已安装应用目录，
/// 对不上就返回 `None`，交给 [`shortcut_exec`] 或系统默认方式打开。
pub fn shortcut_app(path: &Path) -> Option<&'static str> {
    let text = shortcut_text(path)?;
    for line in text.lines() {
        let line = line.trim();
        if let Some(value) = line.strip_prefix("X-Aqua-App=") {
            if let Some(key) = app_key_from_value(value.trim()) {
                return Some(key);
            }
        }
        if let Some(value) = line.strip_prefix("Exec=") {
            if let Some(key) = exec_open_key(value) {
                return Some(key);
            }
        }
    }
    // 普通 `.desktop`：文件名就是已安装应用目录里的 id。
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("desktop"))
    {
        let id = path.file_name()?.to_string_lossy().into_owned();
        return crate::dock::desktop_apps()
            .into_iter()
            .find(|app| app.id == id)
            .map(|app| app.key);
    }
    None
}

/// `.desktop` 的 `Exec=` → 可执行的参数表（去掉 `%U` / `%f` 这类占位符）。
///
/// 只做最小解析：按空白切分、去引号。真正带空格或 shell 转义的 `Exec`
/// 本来就很少见，解析不了时返回 `None` 比猜错命令安全。
pub fn shortcut_exec(path: &Path) -> Option<Vec<String>> {
    let text = shortcut_text(path)?;
    let value = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("Exec="))?;
    let args: Vec<String> = value
        .split_whitespace()
        .filter(|arg| !arg.starts_with('%'))
        .map(|arg| arg.trim_matches('"').to_string())
        .filter(|arg| !arg.is_empty())
        .collect();
    (!args.is_empty()).then_some(args)
}

/// 只读 `.app` / `.desktop` 的正文；普通文件返回 `None`（不为一颗图标读大文件）。
fn shortcut_text(path: &Path) -> Option<String> {
    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    if ext != "app" && ext != "desktop" {
        return None;
    }
    let text = std::fs::read_to_string(path).ok()?;
    // 避免把桌面上一本刚好叫 `.app` 的小说整个读进来。
    (text.len() <= 1024 * 1024).then_some(text)
}

/// 桌面格子每帧都要问「这个替身是哪个应用」，不能每帧读一次盘。
///
/// 缓存按「路径 + mtime」失效：替身写完就不再变，删掉重建 mtime 会变。
/// 桌面上的替身一只手数得过来，超过 256 条直接清空，免得删文件后越攒越多。
fn shortcut_app_cached(path: &Path) -> Option<&'static str> {
    use std::cell::RefCell;
    use std::collections::HashMap;

    let ext = path.extension()?.to_string_lossy().to_ascii_lowercase();
    if ext != "app" && ext != "desktop" {
        return None;
    }
    let stamp = std::fs::metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok());

    thread_local! {
        static CACHE: RefCell<HashMap<PathBuf, (Option<SystemTime>, Option<&'static str>)>> =
            RefCell::new(HashMap::new());
    }

    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((known, key)) = cache.get(path) {
            if *known == stamp {
                return *key;
            }
        }
        if cache.len() >= 256 {
            cache.clear();
        }
        let key = shortcut_app(path);
        cache.insert(path.to_path_buf(), (stamp, key));
        key
    })
}

/// `X-Aqua-App=` 的值 → 应用 key（内置名字或 `desktop:<id>`）。
fn app_key_from_value(value: &str) -> Option<&'static str> {
    if let Some(id) = value.strip_prefix(crate::dock::DESKTOP_PREFIX) {
        return crate::dock::desktop_apps()
            .into_iter()
            .find(|app| app.id.eq_ignore_ascii_case(id))
            .map(|app| app.key);
    }
    crate::dock::pinnable_key(value)
}

/// `Exec=aqua-shell --open <key>` → key。
fn exec_open_key(value: &str) -> Option<&'static str> {
    let args: Vec<&str> = value.split_whitespace().collect();
    let index = args.iter().position(|arg| *arg == "--open")?;
    app_key_from_value(args.get(index + 1)?)
}

/// 桌面目录：先看 `~/.config/user-dirs.dirs` 的 `XDG_DESKTOP_DIR`（中文环境
/// 通常是 `~/桌面`），没有再退回 `~/Desktop`。
pub fn desktop_dir() -> PathBuf {
    let Some(home) = crate::config::home() else {
        return PathBuf::new();
    };
    let user_dirs = std::fs::read_to_string(home.join(".config/user-dirs.dirs")).ok();
    desktop_dir_from(&home, user_dirs.as_deref())
}

/// 纯函数版：给测试用，也让「怎么解析」这件事只写一遍。
pub fn desktop_dir_from(home: &Path, user_dirs: Option<&str>) -> PathBuf {    if let Some(text) = user_dirs {
        for line in text.lines() {
            let line = line.trim();
            let Some(rest) = line.strip_prefix("XDG_DESKTOP_DIR=") else {
                continue;
            };
            let value = rest.trim().trim_matches('"');
            if value.is_empty() {
                continue;
            }
            if let Some(relative) = value.strip_prefix("$HOME/") {
                return home.join(relative);
            }
            if value == "$HOME" {
                return home.to_path_buf();
            }
            if value.starts_with('/') {
                return PathBuf::from(value);
            }
        }
    }
    home.join("Desktop")
}

/// 一列能放几个格子（默认中号图标；实际布局走 [`Model::rows`]）
pub fn rows(height: f32) -> usize {
    let usable = (height - PAD_TOP - PAD_BOTTOM).max(CELL_H);
    ((usable / CELL_H).floor() as usize).max(1)
}

/// 第 `index` 个格子的左上角（默认中号图标；实际布局走 [`Model::slot`]）。
///
/// macOS 的流向：从右上角开始**向下**，一列满了往左一列。
pub fn slot(index: usize, width: f32, height: f32) -> Option<(f32, f32)> {
    let rows = rows(height);
    let column = index / rows;
    let row = index % rows;
    let x = width - PAD_RIGHT - CELL_W - column as f32 * CELL_W;
    if x < 8.0 {
        return None;
    }
    Some((x, PAD_TOP + row as f32 * CELL_H))
}

/// 标签最多占多少「半角单位」：中文算 2，ASCII 算 1。
///
/// 96px 的格子在 11px 字号下，去掉左右各 6px 的内边距只剩 84px；一个单位
/// 大约 5.5px，所以上限取 14（≈77px）。超了截断加省略号，不做两行——
/// 两行会把格子高度撑破，网格就不齐了。
pub const LABEL_UNITS: usize = 14;

/// 某个格子宽度下标签能占的单位数（「查看显示选项」改了图标大小也跟着变）
pub fn label_units(cell_w: f32) -> usize {
    (((cell_w - 12.0) / 5.5).floor() as usize).max(4)
}

pub fn fit_label(name: &str) -> String {
    fit_label_units(name, LABEL_UNITS)
}

/// 按单位宽度截断：超了补一个省略号。
pub fn fit_label_units(name: &str, max_units: usize) -> String {
    let mut units = 0;
    let mut out = String::new();
    for ch in name.chars() {
        let w = if ch.is_ascii() { 1 } else { 2 };
        if units + w > max_units {
            out.push('…');
            break;
        }
        units += w;
        out.push(ch);
    }
    out
}

/// 桌面改名输入框的稳定 id：改名开始时要靠它把焦点送进去。
pub fn rename_input_id() -> String {
    "desktop-rename".to_string()
}

fn folder_handle() -> image::Handle {
    static HANDLE: std::sync::OnceLock<image::Handle> = std::sync::OnceLock::new();
    HANDLE
        .get_or_init(|| {
            let icon = crate::drag_icon::folder_card();
            image::Handle::from_rgba(icon.width, icon.height, icon.rgba)
        })
        .clone()
}

fn file_handle() -> image::Handle {
    static HANDLE: std::sync::OnceLock<image::Handle> = std::sync::OnceLock::new();
    HANDLE
        .get_or_init(|| {
            let icon = crate::drag_icon::file_card(1);
            image::Handle::from_rgba(icon.width, icon.height, icon.rgba)
        })
        .clone()
}

/// 外接卷图标：画一块银色硬盘（顶上一道槽、右下角一颗指示灯），
/// 不依赖字体里的 drive 字形——缺字会变方框。
fn drive_icon<'a>(app: &'a App, icon: f32) -> Element<'a, Message> {
    let body = container(
        column![
            container(aqua_ui::gap(Length::Fixed(26.0), Length::Fixed(2.0)))
                .width(Length::Fixed(26.0))
                .height(Length::Fixed(2.0))
                .style(move |_theme| container::Style {
                    background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.22))),
                    border: Border {
                        radius: aqua_theme::radius::pill(2.0).into(),
                        ..Border::default()
                    },
                    ..container::Style::default()
                }),
            aqua_ui::gap(Length::Fill, Length::Fill),
            container(aqua_ui::gap(Length::Fixed(5.0), Length::Fixed(5.0)))
                .width(Length::Fixed(5.0))
                .height(Length::Fixed(5.0))
                .style(move |_theme| container::Style {
                    background: Some(Background::Color(app.aqua.palette.accent)),
                    border: Border {
                        radius: 3.0.into(),
                        ..Border::default()
                    },
                    ..container::Style::default()
                }),
        ]
        .align_x(Alignment::End)
        .padding(Padding {
            top: 8.0,
            right: 8.0,
            bottom: 7.0,
            left: 8.0,
        }),
    )
    .width(Length::Fixed(54.0))
    .height(Length::Fixed(38.0))
    .style(move |_theme| container::Style {
        background: Some(Background::Color(Color::from_rgb(0.83, 0.85, 0.88))),
        border: Border {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.18),
            width: 0.5,
            radius: 4.0.into(),
        },
        ..container::Style::default()
    });

    container(body)
        .width(Length::Fixed(icon))
        .height(Length::Fixed(icon))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .el()
}

/// 整层桌面图标。空目录时返回一个零尺寸的占位，不进 `stack`。
pub fn view(app: &App) -> Element<'_, Message> {
    let (width, height) = (view_w(), view_h());
    let mut layers: Vec<Element<'_, Message>> = Vec::new();
    // 绑成局部变量：`cells()` 每次调用都新建一份，直接接 `.iter()` 会让
    // 视图借用临时值。
    let cells = app.desktop_icons.cells();
    for (index, item) in cells.iter().enumerate() {
        let Some((x, y)) = app.desktop_icons.cell_position(index, width, height) else {
            break;
        };
        layers.push(at(x, y, cell_area(app, index, item)));
    }
    // 框选：半透明强调色 + 1px 边，压在图标上面（与 macOS 的框选一致）。
    if let Some(rect) = app.desktop_rubber.as_ref().map(|rubber| rubber.rect()) {
        let (w, h) = (rect.2.max(1.0), rect.3.max(1.0));
        let accent = app.aqua.palette.accent;
        layers.push(at(
            rect.0,
            rect.1,
            container(aqua_ui::gap(Length::Fixed(w), Length::Fixed(h)))
                .width(Length::Fixed(w))
                .height(Length::Fixed(h))
                .style(move |_theme| container::Style {
                    background: Some(Background::Color(Color { a: 0.12, ..accent })),
                    border: Border {
                        color: Color { a: 0.9, ..accent },
                        width: 1.0,
                        radius: 4.0.into(),
                    },
                    ..container::Style::default()
                })
                .el(),
        ));
    }
    if layers.is_empty() {
        return container(aqua_ui::gap(0.0, 0.0)).el();
    }
    stack(layers).width(Length::Fill).height(Length::Fill).el()
}

/// 壁纸表面：底下是壁纸，上面是桌面图标。
///
/// 多表面模式下壁纸本身就是那块「接点击的底」，图标必须画在它上面；
/// 单独一块表面做不到——它要么挡住壁纸的点击，要么在 niri 里排不到窗口下面。
pub fn with_wallpaper<'a>(app: &'a App, base: Element<'a, Message>) -> Element<'a, Message> {
    // 即便桌面没有图标，框选矩形也要能画出来；`view` 在两者都没有时
    // 返回 0×0 的 gap，不会挡住壁纸的点击。
    stack(vec![base, view(app)])
        .width(Length::Fill)
        .height(Length::Fill)
        .el()
}

/// 屏幕坐标 → **格子**下标（叠放卡算一格）。
///
/// 多表面模式下壁纸表面不喂 widget 树，由 `host` 先用这个函数判断
/// 「这一下是不是点在图标上」。
pub fn hit_cell(app: &App, x: f32, y: f32) -> Option<usize> {
    let (cell_w, cell_h) = app.desktop_icons.cell();
    for index in 0..app.desktop_icons.cells().len() {
        let Some((sx, sy)) = app.desktop_icons.cell_position(index, view_w(), view_h()) else {
            break;
        };
        if x >= sx && x < sx + cell_w && y >= sy && y < sy + cell_h {
            return Some(index);
        }
    }
    None
}

/// 屏幕坐标 → 条目下标。叠放卡返回第一个成员——调用方（框选锚点、
/// 拖放落点）只需要一个代表。
pub fn hit(app: &App, x: f32, y: f32) -> Option<usize> {
    let index = hit_cell(app, x, y)?;
    app.desktop_icons
        .cell_at(index)
        .and_then(|cell| cell.first())
}

/// 与矩形相交的所有格子成员（框选用）。坐标系是屏幕逻辑像素。
pub fn hits_in_rect(app: &App, rect: (f32, f32, f32, f32)) -> Vec<usize> {
    let (rx, ry, rw, rh) = rect;
    let (right, bottom) = (rx + rw, ry + rh);
    let (cell_w, cell_h) = app.desktop_icons.cell();
    let mut hits = Vec::new();
    for index in 0..app.desktop_icons.cells().len() {
        let Some((x, y)) = app.desktop_icons.cell_position(index, view_w(), view_h()) else {
            break;
        };
        if x < right && x + cell_w > rx && y < bottom && y + cell_h > ry {
            if let Some(cell) = app.desktop_icons.cell_at(index) {
                hits.extend(cell.members);
            }
        }
    }
    hits.sort_unstable();
    hits.dedup();
    hits
}

/// 叠放卡：三张错位的同类图标 + 右下角数量角标。
///
/// 错位用外框 padding 做（不是绝对坐标），所以图标大小一换，三层仍然叠在
/// 同一个格子里，不会有一层露到格子外。
fn stack_icon<'a>(app: &'a App, icon: f32, count: usize) -> Element<'a, Message> {
    let aqua = app.aqua;
    let mut layers: Vec<Element<'a, Message>> = Vec::with_capacity(4);
    let offsets = [
        (icon * 0.10, 0.0),
        (icon * 0.05, icon * 0.05),
        (0.0, icon * 0.10),
    ];
    for (step, (dx, dy)) in offsets.into_iter().enumerate() {
        // 后面两层略小，像一摞纸；最前面那张是原尺寸。
        let size = if step == 2 { icon } else { icon * 0.92 };
        layers.push(
            container(
                image(folder_handle())
                    .width(Length::Fixed(size))
                    .height(Length::Fixed(size))
                    .content_fit(ContentFit::Contain),
            )
            .width(Length::Fixed(icon))
            .height(Length::Fixed(icon))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .padding(Padding {
                top: dy,
                right: 0.0,
                bottom: 0.0,
                left: dx,
            })
            .el(),
        );
    }

    let badge_w = 20.0;
    let badge_h = 16.0;
    let badge = container(label(
        count.to_string(),
        TextStyle::Subheadline,
        aqua.palette.label_on_accent,
    ))
    .width(Length::Fixed(badge_w))
    .height(Length::Fixed(badge_h))
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.accent)),
        border: Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.85),
            width: 1.0,
            radius: aqua_theme::radius::pill(badge_h).into(),
        },
        ..container::Style::default()
    });
    layers.push(
        container(badge)
            .width(Length::Fixed(icon))
            .height(Length::Fixed(icon))
            .align_x(Alignment::End)
            .align_y(Alignment::End)
            .padding(Padding {
                top: 0.0,
                right: 0.0,
                bottom: 2.0,
                left: 0.0,
            })
            .el(),
    );

    stack(layers)
        .width(Length::Fixed(icon))
        .height(Length::Fixed(icon))
        .el()
}

fn cell<'a>(app: &'a App, index: usize, item: &Cell) -> Element<'a, Message> {
    let selected = item
        .members
        .iter()
        .any(|index| app.desktop_icons.is_selected(*index));
    let accent = app.aqua.palette.accent;
    let (cell_w, cell_h) = app.desktop_icons.cell();
    let icon = app.desktop_icons.icon_size.icon();
    // 叠放卡用组名，普通格用文件名。名字在这里复制一份：`cells()` 是临时
    // 值，视图不能借用它。
    let name = item.name.clone();
    let renaming = item
        .members
        .first()
        .and_then(|_| app.desktop_icons.rename.as_ref())
        .filter(|rename| !item.stack && rename.index == item.members[0]);

    let icon_view: Element<'a, Message> = if item.stack {
        stack_icon(app, icon, item.count())
    } else {
        match item.kind {
            IconKind::Volume => drive_icon(app, icon),
            IconKind::Folder => image(folder_handle())
                .width(Length::Fixed(icon))
                .height(Length::Fixed(icon))
                .content_fit(ContentFit::Contain)
                .el(),
            IconKind::File => {
                let app_key = item
                    .members
                    .first()
                    .and_then(|index| app.desktop_icons.entries.get(*index))
                    .and_then(|entry| shortcut_app_cached(&entry.path));
                match app_key {
                    Some(key) => image(crate::dock::icon_handle(key))
                        .width(Length::Fixed(icon))
                        .height(Length::Fixed(icon))
                        .content_fit(ContentFit::Contain)
                        .el(),
                    None => image(file_handle())
                        .width(Length::Fixed(icon))
                        .height(Length::Fixed(icon))
                        .content_fit(ContentFit::Contain)
                        .el(),
                }
            }
        }
    };

    let tag = item
        .members
        .first()
        .filter(|_| !item.stack)
        .and_then(|index| app.desktop_icons.entries.get(*index))
        .and_then(|entry| crate::config::tag_of(&entry.path));

    let pill = if selected {
        Color { a: 0.92, ..accent }
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.46)
    };
    let label_el: Element<'a, Message> = if let Some(rename) = renaming {
        // 改名框沿用 macOS 的白底小输入框；宽度跟着格子走
        text_input("", &rename.draft)
            .on_input(Message::DesktopRenameChanged)
            .on_submit(Message::DesktopRenameCommit)
            .size(11.0)
            .padding(Padding {
                top: 1.0,
                right: 4.0,
                bottom: 1.0,
                left: 4.0,
            })
            .id(crate::desktop_icons::rename_input_id())
            .width(Length::Fixed((cell_w - 16.0).max(60.0)))
            .el()
    } else {
        container(
            text(fit_label_units(&name, label_units(cell_w)))
                .size(11.0)
                .color(Color::WHITE)
                .center(),
        )
        .padding(Padding {
            top: 1.0,
            right: 6.0,
            bottom: 1.0,
            left: 6.0,
        })
        .style(move |_theme| container::Style {
            background: Some(Background::Color(pill)),
            border: Border {
                radius: 4.0.into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .el()
    };

    let with_tag = |glyph: Element<'a, Message>| -> Element<'a, Message> {
        match tag {
            Some(color) => {
                let rgb = color.color();
                stack![
                    glyph,
                    container(aqua_ui::gap(Length::Fixed(8.0), Length::Fixed(8.0)))
                        .width(Length::Fixed(8.0))
                        .height(Length::Fixed(8.0))
                        .style(move |_theme| container::Style {
                            background: Some(Background::Color(rgb)),
                            border: Border {
                                color: Color::from_rgba(1.0, 1.0, 1.0, 0.85),
                                width: 1.0,
                                radius: 4.0.into(),
                            },
                            ..container::Style::default()
                        })
                        .el()
                ]
                .width(Length::Fixed(icon))
                .height(Length::Fixed(icon))
                .el()
            }
            None => glyph,
        }
    };

    let body: Element<'a, Message> = if app.desktop_icons.label_right {
        row![
            with_tag(icon_view),
            container(label_el)
                .width(Length::Fixed(app.desktop_icons.label_width()))
                .align_y(Alignment::Center)
                .el()
        ]
        .spacing(0.0)
        .align_y(Alignment::Center)
        .el()
    } else {
        column![with_tag(icon_view), label_el]
            .spacing(2.0)
            .align_x(Alignment::Center)
            .el()
    };

    let _ = index;
    container(body)
        .width(Length::Fixed(cell_w))
        .height(Length::Fixed(cell_h))
        .padding(Padding {
            top: 6.0,
            right: 4.0,
            bottom: 4.0,
            left: 4.0,
        })
        .align_x(if app.desktop_icons.label_right {
            Alignment::Start
        } else {
            Alignment::Center
        })
        .align_y(if app.desktop_icons.label_right {
            Alignment::Center
        } else {
            Alignment::Start
        })
        .style(move |_theme| container::Style {
            background: selected.then(|| Background::Color(Color { a: 0.24, ..accent })),
            border: Border {
                radius: 10.0.into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .el()
}

/// 按下选中（同时记成拖出候选）、双击打开、右键出菜单。
///
/// 三个回调都挂在**格子**上而不是图标图片上：图片四周有透明边，
/// 点在透明边上也该算点到这个图标（macOS 就是这样）。
fn cell_area<'a>(app: &'a App, index: usize, item: &Cell) -> Element<'a, Message> {
    let area = mouse_area(cell(app, index, item))
        .on_press(Message::DesktopIconSelect(index))
        .on_double_click(Message::DesktopIconOpen(index))
        .on_right_press(Message::DesktopIconContext(index));
    area.el()
}

/// 左上角绝对定位（和 `desktop.rs` 里的 `at` 同构）。
fn at<'a>(x: f32, y: f32, child: Element<'a, Message>) -> Element<'a, Message> {
    container(child)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Start)
        .align_y(Alignment::Start)
        .padding(Padding {
            top: y,
            right: 0.0,
            bottom: 0.0,
            left: x,
        })
        .el()
}

/// 把桌面上的一个条目移进废纸篓（和 Finder 用同一份目录与来源索引）。
pub fn trash(path: &Path) -> Result<PathBuf, String> {
    let trash = crate::config::trash_dir();
    crate::config::ensure_dir(&trash).map_err(|error| error.to_string())?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "未命名".to_string());
    let unique = crate::config::unique_name(&trash, &name, None);
    let target = trash.join(unique);
    // 同盘 rename 最快；桌面目录在 U 盘 / 另一块盘时 rename 会 EXDEV，
    // 退回「复制 + 删除源」。Finder 对文件夹拒绝跨盘，桌面图标不该跟着拒绝：
    // 用户拖到废纸篓的预期是「东西不见了」，复制完整棵树再删源是安全顺序。
    if let Err(rename_error) = std::fs::rename(path, &target) {
        let copied = if path.is_dir() {
            crate::drop::copy_tree(path, &target)
        } else {
            std::fs::copy(path, &target)
                .map(|_| ())
                .map_err(|error| error.to_string())
        };
        copied.map_err(|error| {
            crate::i18n::t_fmt(
                "移到废纸篓失败：{}（{}）",
                "Couldn't move it to the Trash: {} ({})",
                &[error, rename_error.to_string()],
            )
        })?;
        if path.is_dir() {
            std::fs::remove_dir_all(path).map_err(|error| error.to_string())?;
        } else {
            std::fs::remove_file(path).map_err(|error| error.to_string())?;
        }
    }
    let _ = crate::config::remember_trash_origin(&target, path);
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dock 拖出来的 `.app` 替身：解析回同一个应用 key，双击能真的启动。
    #[test]
    fn app_shortcut_roundtrips_and_starts_the_app() {
        let dir = std::env::temp_dir().join("aqua-de-app-shortcut");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let path = create_app_shortcut(&dir, "calculator").expect("应当写出替身");
        assert_eq!(path.extension().and_then(|ext| ext.to_str()), Some("app"));
        assert_eq!(shortcut_app(&path), Some("calculator"));
        assert!(
            std::fs::read_to_string(&path)
                .unwrap()
                .contains("X-Aqua-App=calculator")
        );

        let mut app = App::new(false, false, false);
        app.desktop_icons.dir = dir.clone();
        app.desktop_icons.reload();
        let index = app
            .desktop_icons
            .entries
            .iter()
            .position(|entry| entry.path == path)
            .expect("替身应当出现在桌面条目里");
        let _ = app.update(Message::DesktopIconOpen(index));
        assert!(
            app.windows.iter().any(|model| model.app == "calculator"),
            "双击替身应当启动计算器，实际窗口：{:?}",
            app.windows
                .iter()
                .map(|model| model.app)
                .collect::<Vec<_>>()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn first_slot_is_top_right_and_the_column_fills_downward() {
        let (w, h) = (1512.0, 982.0);
        let (x0, y0) = slot(0, w, h).expect("第一个格子要放得下");
        assert_eq!(x0, w - PAD_RIGHT - CELL_W);
        assert_eq!(y0, PAD_TOP);

        let (x1, y1) = slot(1, w, h).expect("第二个格子");
        assert_eq!(x1, x0, "同一列 x 不变");
        assert_eq!(y1, y0 + CELL_H, "向下排");

        let per_column = rows(h);
        let (x2, y2) = slot(per_column, w, h).expect("换列");
        assert_eq!(x2, x0 - CELL_W, "一列满了往左");
        assert_eq!(y2, PAD_TOP);
    }

    #[test]
    fn icons_beyond_the_left_edge_are_dropped() {
        let (w, h) = (600.0, 600.0);
        let capacity = ((w - PAD_RIGHT - CELL_W - 8.0).max(0.0) / CELL_W).floor() as usize + 1;
        let total = capacity * rows(h);
        assert!(slot(total - 1, w, h).is_some(), "最后一个放得下");
        assert!(slot(total, w, h).is_none(), "再多一个就该丢掉");
    }

    /// 桌面格子每帧都要问「这个替身是哪个应用」，走带缓存的那条：
    /// 第一次读盘、第二次命中缓存，答案必须一样；普通文件不当替身。
    #[test]
    fn a_desktop_app_shortcut_resolves_through_the_cache() {
        let dir = std::env::temp_dir().join("aqua-de-shortcut-cache");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let path = create_app_shortcut(&dir, "calculator").expect("应当写出替身");
        assert_eq!(shortcut_app_cached(&path), Some("calculator"));
        assert_eq!(
            shortcut_app_cached(&path),
            Some("calculator"),
            "缓存命中也要给同一个答案"
        );

        let plain = dir.join("笔记.md");
        std::fs::write(&plain, "x").unwrap();
        assert_eq!(shortcut_app_cached(&plain), None, "普通文件不当替身");
        assert_eq!(shortcut_app_cached(&plain), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_dirs_override_is_honoured() {
        let home = Path::new("/home/aqua");
        let text = "# 由 xdg-user-dirs 写\nXDG_DESKTOP_DIR=\"$HOME/桌面\"\n";
        assert_eq!(desktop_dir_from(home, Some(text)), home.join("桌面"));
        // 绝对路径原样用
        assert_eq!(
            desktop_dir_from(home, Some("XDG_DESKTOP_DIR=\"/srv/desk\"")),
            PathBuf::from("/srv/desk")
        );
        // 没有配置 / 配置为空：退回 macOS 的 Desktop
        assert_eq!(desktop_dir_from(home, None), home.join("Desktop"));
        assert_eq!(
            desktop_dir_from(home, Some("XDG_DESKTOP_DIR=\"\"")),
            home.join("Desktop")
        );
    }

    #[test]
    fn labels_are_truncated_by_visual_width() {
        assert_eq!(fit_label("短"), "短");
        assert_eq!(fit_label("a-very-long-file-name.txt"), "a-very-long-fi…");
        // 中文一个字算两个单位：第 8 个汉字时会截断
        let long = "一二三四五六七八九十";
        assert_eq!(fit_label(long), "一二三四五六七…");
    }

    #[test]
    fn selection_supports_command_shift_and_select_all() {
        let mut model = Model::empty();
        model.dir = PathBuf::new();
        model.entries = (0..4)
            .map(|index| {
                Entry::new(
                    PathBuf::from(format!("/d/{index}.txt")),
                    format!("{index}.txt"),
                    IconKind::File,
                )
            })
            .collect();

        model.select_only(1);
        assert_eq!(model.selection, [1].into_iter().collect());

        // ⌘ 点：加一项，锚点不动
        model.toggle(3);
        assert_eq!(model.selection, [1, 3].into_iter().collect());
        assert_eq!(model.anchor, Some(1));

        // ⇧ 点：从锚点 1 连到 2，替换掉原来的整段
        model.select_range(2);
        assert_eq!(model.selection, [1, 2].into_iter().collect());

        model.select_all();
        assert_eq!(model.selection.len(), 4);
        model.clear_selection();
        assert!(model.selection.is_empty() && model.selected.is_none());
    }

    #[test]
    fn rubber_band_hits_every_cell_it_touches() {
        let mut app = crate::app::App::new(false, false, true);
        app.desktop_icons.seed_sample();
        let all = hits_in_rect(&app, (0.0, 0.0, view_w() + 10.0, view_h() + 10.0));
        assert_eq!(all.len(), app.desktop_icons.entries.len());

        let (x, y) = slot(0, view_w(), view_h()).expect("第一格");
        let one = hits_in_rect(&app, (x + 2.0, y + 2.0, 20.0, 20.0));
        assert_eq!(one, vec![0]);
    }

    #[test]
    fn hovering_the_desktop_does_not_start_a_selection_band() {
        let mut app = crate::app::App::new(false, false, false);
        app.desktop_icons.seed_sample();
        app.desktop_icons.clear_selection();
        let _ = app.update(Message::DesktopRubberMove(300.0, 300.0));
        assert!(app.desktop_rubber.is_none(), "没按下就不该有选框");
        assert!(app.desktop_icons.selection.is_empty(), "悬停不该选中图标");
    }

    #[test]
    fn free_layout_moves_the_whole_selected_group() {
        let mut app = crate::app::App::new(false, false, false);
        app.desktop_icons.seed_sample();
        app.desktop_icons.free_place = true;
        app.desktop_icons.clear_selection();
        for index in 0..3 {
            app.desktop_icons
                .set_position(index, 10.0 + index as f32 * 10.0, 100.0, 1512.0, 860.0);
        }
        app.desktop_icons.set_selection((0..3).collect(), Some(0));
        app.pointer = (50.0, 50.0);
        app.desktop_icon_drag = Some(crate::app::DesktopIconDrag {
            start: (50.0, 50.0),
            moved: false,
            group: (0..3)
                .map(|index| (index, (10.0 + index as f32 * 10.0, 100.0)))
                .collect(),
            was_free: true,
            was_stacks: false,
        });

        let _ = app.update(Message::DesktopPointer(60.0, 70.0));
        for index in 0..3 {
            let entry = &app.desktop_icons.entries[index];
            assert_eq!(
                app.desktop_icons.positions.get(&entry.path),
                Some(&(20.0 + index as f32 * 10.0, 120.0)),
                "第 {index} 格没跟着整组移动"
            );
        }
    }

    #[test]
    fn free_layout_round_trips_through_desktop_json() {
        let dir = std::env::temp_dir().join(format!(
            "aqua-desktop-layout-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).expect("临时目录");
        let path = dir.join("desktop.json");

        let mut model = Model::empty();
        model.entries = vec![Entry::new(
            PathBuf::from("/d/a.txt"),
            "a.txt".into(),
            IconKind::File,
        )];
        model.free_place = true;
        model.set_position(0, 123.0, 234.0, 1512.0, 860.0);
        model.save_layout_to(&path).expect("写 desktop.json");

        let mut loaded = Model::empty();
        loaded.load_layout_from(&path);
        assert!(loaded.free_place);
        assert_eq!(
            loaded.positions.get(&PathBuf::from("/d/a.txt")),
            Some(&(123.0, 234.0))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folder_sort_puts_directories_first_then_names() {
        let mut model = Model::empty();
        model.dir = PathBuf::new();
        model.entries = vec![
            Entry::new(PathBuf::from("/d/b.txt"), "b.txt".into(), IconKind::File),
            Entry::new(PathBuf::from("/d/Alpha"), "Alpha".into(), IconKind::Folder),
            Entry::new(
                PathBuf::from("/run/media/aqua/USB"),
                "USB".into(),
                IconKind::Volume,
            ),
            Entry::new(PathBuf::from("/d/a.txt"), "a.txt".into(), IconKind::File),
            Entry::new(PathBuf::from("/d/zeta"), "zeta".into(), IconKind::Folder),
        ];
        sort_entries(&mut model.entries, DesktopSort::Name);
        let names: Vec<_> = model.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["USB", "Alpha", "zeta", "a.txt", "b.txt"]);
        // 选中态在重排后夹回范围
        model.selected = Some(99);
        model.selected = model.selected.filter(|i| *i < model.entries.len());
        assert_eq!(model.selected, None);
    }

    /// 桌面上「选中一个」的路径必须能变成一条 `text/uri-list` 拖动请求。
    #[test]
    fn a_selected_path_becomes_a_uri_list() {
        let paths = [PathBuf::from("/home/aqua/Desktop/说明.txt")];
        let request = crate::drop::DragRequest::files(&paths);
        let payload = String::from_utf8(request.payload.clone()).expect("utf-8");
        assert!(payload.contains("file:///home/aqua/Desktop/"), "{payload}");
        assert!(request.icon.is_some(), "拖出去要带缩略图");
    }

    /// 「整理方式」：名称/种类把文件夹排前，日期/大小按数值倒序（不强制文件夹在前）。
    #[test]
    fn sort_modes_reorder_the_desktop() {
        let mut entries = vec![
            Entry {
                modified: Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(10)),
                size: 5,
                ..Entry::new(
                    PathBuf::from("/d/old.txt"),
                    "old.txt".into(),
                    IconKind::File,
                )
            },
            Entry {
                modified: Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(30)),
                size: 99,
                ..Entry::new(
                    PathBuf::from("/d/new.txt"),
                    "new.txt".into(),
                    IconKind::File,
                )
            },
            Entry::new(PathBuf::from("/d/Dir"), "Dir".into(), IconKind::Folder),
        ];

        let mut by_date = entries.clone();
        sort_entries(&mut by_date, DesktopSort::Modified);
        let names: Vec<_> = by_date.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names[0], "new.txt", "修改日期新的在前");
        assert_eq!(names[1], "old.txt");

        let mut by_size = entries.clone();
        sort_entries(&mut by_size, DesktopSort::Size);
        let names: Vec<_> = by_size.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names[0], "new.txt", "大的在前");
        assert_eq!(names[2], "Dir", "文件夹不参与大小比较（记 0）");

        sort_entries(&mut entries, DesktopSort::Kind);
        assert_eq!(entries[0].name, "Dir", "种类排序文件夹在前");
    }

    /// 「查看显示选项」改了图标大小 / 网格间距 / 标签位置，格子和排列一起变。
    #[test]
    fn display_options_change_the_grid() {
        let mut model = Model::empty();
        let (mw, mh) = model.cell();
        let medium_rows = model.rows(982.0);
        let (mx, _) = model.slot(0, 1512.0, 982.0).expect("第一格");

        model.set_icon_size(DesktopIconSize::Large);
        let (lw, lh) = model.cell();
        assert!(lw > mw && lh > mh, "大图标的格子必须更大");
        assert!(model.rows(982.0) < medium_rows, "大图标一列放得少");
        let (lx, _) = model.slot(0, 1512.0, 982.0).expect("第一格");
        assert_eq!(lx + lw, mx + mw, "右边贴同一道边");

        model.set_icon_size(DesktopIconSize::Medium);
        model.toggle_wide_gap();
        let (gx0, gy0) = model.slot(0, 1512.0, 982.0).expect("第一格");
        let rows = model.rows(982.0);
        let (_, gy1) = model.slot(1, 1512.0, 982.0).expect("第二格");
        assert!(gy1 - gy0 > CELL_H, "宽松网格的行距更大");
        let (gx2, _) = model.slot(rows, 1512.0, 982.0).expect("换列");
        assert!(gx0 - gx2 > CELL_W, "列距也跟着放大");
        assert_eq!(model.gap(), 18.0);

        model.toggle_label_right();
        let (rw, rh) = model.cell();
        assert!(rw > CELL_W, "标签在右侧时格子变宽");
        assert!(rh >= model.icon_size.icon());
    }

    /// Enter 改名：提交后文件真的换名，自由坐标与选中都跟着走。
    #[test]
    fn rename_moves_the_file_and_keeps_its_place() {
        let dir = std::env::temp_dir().join("aqua-de-desktop-rename");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("临时目录");
        let old = dir.join("a.txt");
        std::fs::write(&old, b"a").expect("写文件");

        let mut model = Model::empty();
        model.dir = dir.clone();
        model.entries = vec![Entry::new(old.clone(), "a.txt".into(), IconKind::File)];
        model.free_place = true;
        model.positions.insert(old.clone(), (10.0, 100.0));
        model.select_only(0);

        model.start_rename(Some(0));
        model.rename_draft("b.txt".into());
        let moved = model
            .commit_rename()
            .expect("改名要成功")
            .expect("名字变了");
        assert_eq!(moved, dir.join("b.txt"));
        assert!(moved.exists() && !old.exists());
        assert_eq!(model.positions.get(&moved), Some(&(10.0, 100.0)));
        assert_eq!(model.selected_path(), Some(moved.as_path()));

        // 重名要报错，且原文件不动
        model.start_rename(Some(0));
        model.rename_draft("b.txt".into());
        assert!(model.commit_rename().is_err() || model.rename.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 桌面右键「制作副本」「制作替身」各留一份，且不覆盖原件。
    #[test]
    fn duplicate_and_alias_leave_the_original_alone() {
        let dir = std::env::temp_dir().join("aqua-de-desktop-dup");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("临时目录");
        let file = dir.join("note.txt");
        std::fs::write(&file, b"hi").expect("写文件");

        let mut model = Model::empty();
        model.dir = dir.clone();
        model.reload();
        model.select_only(0);
        assert_eq!(model.duplicate_selected().expect("副本"), 1);

        model.reload();
        let names: Vec<_> = model.entries.iter().map(|e| e.name.as_str()).collect();
        assert!(
            names.contains(&"note 2.txt") || names.contains(&"note copy.txt"),
            "{names:?}"
        );
        assert!(file.exists(), "原件不能被挪走");

        model.select_only(0);
        assert_eq!(model.alias_selected().expect("替身"), 1);
        model.reload();
        assert!(model.entries.len() >= 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 叠放：同组收成一格；点开那一摞会把成员摊在它后面；再点收起。
    /// 视图、命中、框选共用 `cells()`，所以「点得到」和「画得出」永远同一格。
    #[test]
    fn stacks_collapse_by_kind_and_expand_in_place() {
        let mut model = Model::empty();
        model.dir = PathBuf::new();
        model.entries = vec![
            Entry::new(PathBuf::from("/d/a.png"), "a.png".into(), IconKind::File),
            Entry::new(PathBuf::from("/d/b.png"), "b.png".into(), IconKind::File),
            Entry::new(
                PathBuf::from("/d/notes.txt"),
                "notes.txt".into(),
                IconKind::File,
            ),
            Entry::new(PathBuf::from("/d/工作"), "工作".into(), IconKind::Folder),
        ];
        model.stacks = true;
        model.stack_by = StackBy::Kind;

        let cells = model.cells();
        assert_eq!(cells.len(), 3, "两张 png 收成一摞");
        let images = cells
            .iter()
            .find(|cell| cell.key.to_string_lossy().ends_with(":image"))
            .expect("图片叠放卡");
        assert_eq!(images.count(), 2);
        assert!(
            cells
                .iter()
                .any(|cell| cell.key.to_string_lossy().ends_with(":document"))
        );
        assert!(
            cells
                .iter()
                .any(|cell| cell.key.to_string_lossy().ends_with(":folder"))
        );
        assert!(!images.name.is_empty(), "叠放卡要有组名");

        model.expand_stack(images.key.clone());
        let expanded = model.cells();
        assert_eq!(expanded.len(), 5, "两张成员接在叠放卡后面");
        assert!(expanded[0].expanded);
        assert_eq!(expanded[1].members.len(), 1);

        model.collapse_stack();
        assert_eq!(model.cells().len(), 3);
    }

    /// 自由摆放的坐标要跟着 `desktop.json` 回来：重启后图标还在手放的位置。
    #[test]
    fn free_positions_survive_a_layout_roundtrip() {
        let path = std::env::temp_dir().join("aqua-de-desktop-positions.conf");
        let _ = std::fs::remove_file(&path);

        let mut model = Model::empty();
        model.entries = vec![
            Entry::new(
                PathBuf::from("/home/a/Desktop/one.txt"),
                "one.txt".to_string(),
                IconKind::File,
            ),
            Entry::new(
                PathBuf::from("/home/a/Desktop/two.txt"),
                "two.txt".to_string(),
                IconKind::File,
            ),
        ];
        model.free_place = true;
        model.positions.insert(
            PathBuf::from("/home/a/Desktop/one.txt"),
            (120.0, 240.0),
        );
        model.positions.insert(
            PathBuf::from("/home/a/Desktop/two.txt"),
            (300.0, 360.0),
        );
        model.save_layout_to(&path).expect("写布局");

        let mut loaded = Model::empty();
        loaded.entries = model.entries.clone();
        loaded.load_layout_from(&path);
        assert!(loaded.free_place);
        assert_eq!(
            loaded.position(0, 1512.0, 982.0),
            Some((120.0, 240.0))
        );
        assert_eq!(
            loaded.position(1, 1512.0, 982.0),
            Some((300.0, 360.0))
        );

        let _ = std::fs::remove_file(&path);
    }

    /// 「使用叠放」与「自由摆放」互斥：叠放要靠网格槽位，自由坐标里没有格子。
    /// 开关本身落盘，下次登录还是同一套桌面。
    #[test]
    fn stacks_and_free_place_are_exclusive_and_persist() {
        let path = std::env::temp_dir().join("aqua-de-desktop-stack.conf");
        let _ = std::fs::remove_file(&path);

        let mut model = Model::empty();
        model.free_place = true;
        assert!(model.toggle_stacks());
        assert!(!model.free_place, "开叠放要关掉自由摆放");
        model.set_stack_by(StackBy::Date);
        model.save_layout_to(&path);

        let mut loaded = Model::empty();
        loaded.load_layout_from(&path);
        assert!(loaded.stacks);
        assert_eq!(loaded.stack_by, StackBy::Date);
        assert!(!loaded.free_place);

        // 反向：开自由摆放要关掉叠放
        loaded.free_place = false;
        loaded.stacks = true;
        assert!(loaded.toggle_free_place());
        assert!(!loaded.stacks);
        let _ = std::fs::remove_file(&path);
    }
}
