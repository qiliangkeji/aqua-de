//! Finder：真实文件系统浏览器。
//!
//! 这一层不碰窗口装饰（标题栏、红绿灯在 `window.rs`），只负责「一个目录的
//! 内容」：侧栏位置、工具栏、列表、状态栏。所有动作都落到 `std::fs`，
//! 所以窗口里看到的东西和磁盘上的是同一份——没有假数据。
//!
//! 删除走「搬到应用废纸篓」（`config::trash_dir()`），真正的删除要再点一次
//! 「清倒废纸篓」；这是这台桌面上唯一会动用户文件的路径，两道门是有意的。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use aqua_theme::{TextStyle, metrics};
use aqua_ui::glyph::{self, Sym};
use aqua_ui::{IntoElement, label};
use iced::Color;
use iced::widget::{
    Space, column, container, image as picture, mouse_area, row, scrollable, stack, text_input,
};
use iced::{Alignment, Background, Element, Length, Padding};

use crate::app::{App, Message};
use crate::apps::perm;
use crate::config;

/// 排序键
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    Name,
    Modified,
    Size,
    Kind,
}

impl Sort {
    pub fn label(self) -> &'static str {
        use crate::i18n::t;
        match self {
            Self::Name => t("名称", "Name"),
            Self::Modified => t("修改日期", "Date Modified"),
            Self::Size => t("大小", "Size"),
            Self::Kind => t("种类", "Kind"),
        }
    }
}

/// 图标视图的图标大小预设。格子与字形一起缩放，列数按可用宽度自动算。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconSize {
    Small,
    Medium,
    Large,
}

impl IconSize {
    pub fn label(self) -> &'static str {
        use crate::i18n::t;
        match self {
            Self::Small => t("小", "Small"),
            Self::Medium => t("中", "Medium"),
            Self::Large => t("大", "Large"),
        }
    }

    /// 单元格边长（图标 + 名字）
    pub fn cell(self) -> f32 {
        match self {
            Self::Small => 76.0,
            Self::Medium => 104.0,
            Self::Large => 136.0,
        }
    }

    /// 字形高度；宽度按比例收一点
    pub fn glyph(self) -> f32 {
        match self {
            Self::Small => 30.0,
            Self::Medium => 44.0,
            Self::Large => 58.0,
        }
    }

    /// 这个宽度下一行能放几格（至少 1 格）
    fn columns(self, width: f32) -> usize {
        let slot = self.cell() + 8.0;
        ((width.max(0.0) / slot).floor() as usize).max(1)
    }
}

/// 图标 / 列表的整理（分组）方式；组内仍按当前排序。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrange {
    None,
    Kind,
    Modified,
}

impl Arrange {
    pub fn label(self) -> &'static str {
        use crate::i18n::t;
        match self {
            Self::None => t("不整理", "None"),
            Self::Kind => t("种类", "Kind"),
            Self::Modified => t("修改日期", "Date Modified"),
        }
    }
}

/// 一行文件
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    /// `name` 的小写副本，**只用于排序**。
    ///
    /// 以前 `Sort::Name` 的比较器里每次比较都 `to_lowercase()` 两个名字：
    /// 10,000 项约 12 万次比较、24 万次临时 `String` 分配。小写在扫描时算一次，
    /// 比较器只做 `&str` 比较。
    pub sort_name: String,
    /// 搜索结果显示相对路径（`docs/notes/a.md`）；普通目录里就是文件名。
    pub display: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: SystemTime,
    pub kind: &'static str,
}

/// 正在重命名的那一行
#[derive(Debug, Clone)]
pub struct Rename {
    pub index: usize,
    pub draft: String,
}

/// 正在后台跑的文件操作。`token` 防止关窗/换目录后旧结果盖回来。
#[derive(Debug, Clone)]
pub struct PendingOp {
    pub token: u64,
    pub verb: &'static str,
    /// 成功后把这个操作生成 / 覆盖的路径推进撤销栈（复制 / 解压 / 压缩为真）。
    pub undo: bool,
    /// 复制类操作：每个目标继承对应源的标签。
    pub tags: Vec<(PathBuf, PathBuf)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    List,
    Icons,
    /// 分栏：左边当前文件夹，右边是选中项的详情。
    Columns,
    /// 画廊：大图 + 底部缩略图带。
    Gallery,
}

impl View {
    pub fn label(self) -> String {
        match self {
            View::List => crate::i18n::t("列表", "List").to_string(),
            View::Icons => crate::i18n::t("图标", "Icons").to_string(),
            View::Columns => crate::i18n::t("分栏", "Columns").to_string(),
            View::Gallery => crate::i18n::t("画廊", "Gallery").to_string(),
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            View::List => View::Icons,
            View::Icons => View::Columns,
            View::Columns => View::Gallery,
            View::Gallery => View::List,
        }
    }
}

pub struct Model {
    pub cwd: PathBuf,
    pub entries: Vec<Entry>,
    /// 焦点项下标（重命名 / 简介 / 方向键用它）。高亮与批量操作看 `selection`。
    pub selected: Option<usize>,
    /// 多选：选中的路径集合。用路径而不是下标，排序 / 过滤后不会错位。
    pub selection: BTreeSet<PathBuf>,
    /// ⇧ 连选的锚点路径。
    pub anchor: Option<PathBuf>,
    /// 浏览历史与当前位置（浏览器式的前进后退）
    pub history: Vec<PathBuf>,
    pub at: usize,
    pub query: String,
    /// 递归搜索缓存；`query` 非空时 `shown()` 读它，不在每帧 walk 磁盘。
    search: Vec<Entry>,
    /// 当前这轮搜索的号：后台结果回来时按它丢弃过期查询（P1-2）。
    pub search_token: u64,
    /// 画廊底部胶片的横向滚动状态（偏移 + 视口宽）。`gallery_view` 用它
    /// 只建可视那一段并只解码那几张小图（P1-4）。
    pub strip_scroll: f32,
    pub strip_viewport: f32,
    pub sort: Sort,
    pub ascending: bool,
    pub renaming: Option<Rename>,
    /// 打开失败、权限不足之类的提示，显示在列表上方
    pub error: Option<String>,
    /// 「显示简介」面板对应的行
    pub info: Option<usize>,
    /// 简介面板里「共享与权限」那一段的数据（`perm::detail` 一次读齐）。
    ///
    /// 不放进 `Entry`：权限只是面板要看的，列表里一万行不该每行都 stat 一遍。
    pub info_detail: Option<perm::Detail>,
    /// 视图：列表 / 图标 / 分栏 / 画廊；默认列表
    pub view: View,
    /// 图标视图的格子大小
    pub icon_size: IconSize,
    /// 整理（分组）方式：不整理 / 按种类 / 按修改日期
    pub arrange: Arrange,
    /// 读盘走后台线程。桌面上的窗口是 `true`；单测默认 `false`，
    /// 这样 `navigate()` 的语义仍然是「回来就能看到新目录」。
    pub background: bool,
    /// 正在等后台线程把目录读回来
    pub loading: bool,
    /// 每次发起读取都换一个号；回来的号对不上就丢掉（连续按 ←/→ 时旧结果
    /// 不能盖掉新目录）
    token: u64,
    /// 不在主线程跑的复制 / 解压 / 清倒；`None` 表示当前空闲。
    pub pending: Option<PendingOp>,
    /// 可撤销的本地操作（重命名 / 移入废纸篓 / 新建文件夹 / 复制解压压缩），最多 [`MAX_UNDO`] 条。
    undo: Vec<Undo>,
    /// 路径 → 标签色（`finder_tags.json`）。窗口打开时读一次，改标签时写回。
    pub tags: std::collections::BTreeMap<PathBuf, crate::config::TagColor>,
    /// 标签页；`tabs[active_tab]` 是当前页的过期快照，切页前会用当前字段覆盖。
    tabs: Vec<TabState>,
    active_tab: usize,
    /// 「前往文件夹」对话框的输入（`None` 表示关着）
    pub goto: Option<String>,
    /// 「批量重命名」的模板（`None` 表示关着）
    pub batch: Option<String>,
    /// 粘贴撞名时等待用户决定
    pub pending_replace: Option<ReplacePrompt>,
    /// 最近去过的文件夹（侧栏「最近使用」，持久化）
    pub recents: Vec<PathBuf>,
    /// 图标视图上次布局的列数：方向键上下按一整行走（行优先网格）。
    pub grid_columns: std::cell::Cell<usize>,
    /// 上一次按下的行号 + 时间：`mouse_area` 的 double-click 在列表重建后
    /// 会丢状态，这里自己判 450ms 内的第二下，保证目录/文件双击一定能开。
    pub last_click: Option<(usize, std::time::Instant)>,
    /// 双击兜底和 `mouse_area` 的 `on_double_click` 可能同帧各开一次：
    /// 记一下刚开过的「行号 + 当时所在的目录」，200ms 内不重复开。
    /// 行号必须带上目录：换到另一个目录后，同一个行号是另一个文件，
    /// 不能拿上一目录的「刚开过」去压它，否则新目录里的文件会像没反应。
    pub last_open: Option<(usize, std::path::PathBuf, std::time::Instant)>,
    /// 图标视图空白处拖出的选框
    pub rubber: Option<RubberBand>,
    /// 空白处已按下、还没开始拖（第一次 `on_move` 才算起点）
    pub rubber_armed: Option<bool>,
    /// 列表列宽（可拖，持久化到 `finder-layout.json`）
    pub widths: ColumnWidths,
    /// 侧栏宽度（可拖）
    pub sidebar_w: f32,
    /// 侧栏「个人收藏」：用户自己拖进来 / 从菜单加的文件夹
    pub favorites: Vec<PathBuf>,
    /// 标签筛选：`Some` 时只显示带这个标签的项
    pub tag_filter: Option<config::TagColor>,
    /// 过滤 + 排序结果的缓存：`(状态键, 列表)`。
    ///
    /// `shown()` 以前每次调用都克隆整份目录、再带 `to_lowercase()` 排序：
    /// 10,000 项约 3 万次分配 + 24 万次临时字符串分配，而 `view`、选中、
    /// 键盘动作、右键菜单都在反复调它。缓存命中时共享同一个 `Rc`，
    /// 一次分配都不做。
    shown_cache: std::cell::RefCell<Option<(u64, std::rc::Rc<Vec<Entry>>)>>,
    /// type-ahead 缓冲（连续输入 0.8 秒内的字符合成一次前缀）
    pub typeahead: String,
    /// 上一次 type-ahead 输入的时间；超过 `TYPEAHEAD_WINDOW` 就重新开始
    pub typeahead_at: Option<std::time::Instant>,
    /// 正在拖的抓手（列宽 / 侧栏宽 / 标签页 / 收藏）
    pub drag: Option<DragState>,
    /// 外部拖拽悬停在一个文件夹上：`(shown 下标, 开始时间)`
    pub spring: Option<(usize, std::time::Instant)>,
    /// 有外部拖拽正压在这扇窗上（spring-loading 只在这时候起效）
    pub external_drag: bool,
}

/// 图标视图的 rubber-band：起点、当前点和按下前的选择（⇧ / ⌘ 时追加）。
#[derive(Debug, Clone)]
pub struct RubberBand {
    pub start: (f32, f32),
    pub current: (f32, f32),
    pub additive: bool,
    pub base: BTreeSet<PathBuf>,
}

impl RubberBand {
    /// 左上角 + 宽高（负方向拖也归一化）。
    pub fn rect(&self) -> (f32, f32, f32, f32) {
        let x = self.start.0.min(self.current.0);
        let y = self.start.1.min(self.current.1);
        (
            x,
            y,
            (self.start.0 - self.current.0).abs(),
            (self.start.1 - self.current.1).abs(),
        )
    }
}

/// Finder 的撤销记录。只覆盖「能无损反向」的操作：重命名、移入废纸篓、
/// 新建空文件夹，以及后台完成的复制 / 解压 / 压缩（记录生成路径，撤销时删掉）。
/// 剪切不记：源已经搬走，反向移动会把用户在新位置改过的内容一起搬回去。
#[derive(Debug, Clone)]
enum Undo {
    Renamed {
        from: PathBuf,
        to: PathBuf,
    },
    Trashed {
        from: PathBuf,
        to: PathBuf,
    },
    CreatedFolder(PathBuf),
    /// 复制 / 制作副本 / 解压 / 压缩生成的新路径
    Created(PathBuf),
}

const MAX_UNDO: usize = 40;

/// 粘贴时撞上同名项，等用户决定「替换」还是「保留两者」。
#[derive(Debug, Clone)]
pub struct ReplacePrompt {
    pub sources: Vec<PathBuf>,
    pub cut: bool,
    pub name: String,
    /// 撞上的是文件夹：macOS 这时候问的是「合并」，不是「替换」。
    pub mergeable: bool,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Back,
    Forward,
    Up,
    Navigate(PathBuf),
    Select(usize),
    SelectNone,
    /// ⌘A：全选当前列表
    SelectAll,
    /// 右键：先选中，再由 App 在指针处开文件菜单
    Context(usize),
    Open(usize),
    OpenSelected,
    QueryChanged(String),
    SortBy(Sort),
    NewFolder,
    RenameStart,
    RenameChanged(String),
    RenameCommit,
    RenameCancel,
    MoveToTrash,
    PutBack,
    EmptyTrash,
    CopySelection,
    CutSelection,
    PasteFiles,
    DuplicateFiles,
    /// 选中的文件/文件夹压成压缩包
    CompressSelection,
    /// 选中的压缩包解到同目录
    ExtractSelection,
    ToggleHidden,
    Refresh,
    ShowInfo(usize),
    CloseInfo,
    /// 简介面板里改权限：谁、改成什么（`chmod` 语义，见 `perm.rs`）
    SetAccess(perm::Class, perm::Access),
    /// 空格快速预览当前选中项
    QuickLook,
    /// 推出外接卷（`/run/media` 下的挂载点）
    Eject(PathBuf),
    /// 切换视图
    SetView(View),
    /// 新建标签页（沿用当前目录）
    NewTab,
    /// 切到第 n 个标签页
    SelectTab(usize),
    /// 关掉第 n 个标签页
    CloseTab(usize),
    /// 打开「前往文件夹」对话框（⇧⌘G）
    GoToStart,
    GoToChanged(String),
    GoToCommit,
    GoToCancel,
    /// 打开「批量重命名」对话框（选中 ≥ 2 项时可用）
    BatchRenameStart,
    BatchRenameChanged(String),
    BatchRenameCommit,
    BatchRenameCancel,
    /// 粘贴撞名：用剪贴板里的覆盖同名项（旧的进废纸篓）
    PasteReplace,
    /// 粘贴撞名：保留两份，新来的用「名字 2」
    PasteKeepBoth,
    PasteCancel,
    /// 图标视图空白处：按下（参数 = ⇧ / ⌘ 追加选择）、拖动、松手
    RubberPressed(bool),
    RubberMove(f32, f32),
    RubberEnd,
    /// 给选中项建一个符号链接（macOS 的「制作替身」）
    MakeAlias,
    /// type-ahead：可打印字符（一次可能一整段，IME 提交时会出现）
    Typeahead(String),
    /// type-ahead：退格缩短前缀
    TypeaheadBackspace,
    /// 指针在窗口里移动（根视图统一报一次，列宽 / 侧栏宽 / 标签页都在这里跟手）
    PointerMove(f32, f32),
    /// 画廊胶片横向滚动：偏移、视口宽（只影响要建哪一段）
    StripScrolled(f32, f32),
    /// 开始拖列宽（表头分隔条）
    ColumnPress(Sort),
    /// 放开列宽 / 侧栏宽 / 标签页
    DragRelease,
    /// 开始拖侧栏分隔条
    SidebarPress,
    /// 侧栏收藏：按下第几项、拖动、放手（重排）
    FavoritePress(usize),
    /// 从侧栏移除一项收藏
    FavoriteRemove(usize),
    /// 收藏夹右键：开一个只有「从侧栏移除」的小菜单
    FavoriteContext(usize),
    /// 把某个文件夹加进侧栏收藏
    FavoriteAdd(PathBuf),
    /// 把当前目录加进侧栏收藏（侧栏空白右键 / 「添加到侧栏」）
    FavoriteAddCurrent,
    /// 侧栏「标签」行：筛选 / 取消筛选
    TagFilter(Option<config::TagColor>),
    /// 标签页：按下第几页、拖动、放手（换位 / 拖出去开新窗）
    TabPress(usize),
    /// 标签页右键：关闭 / 关闭其他 / 复制
    TabContext(usize),
    /// 复制这一页
    DuplicateTab(usize),
    /// 只留这一页
    CloseOtherTabs(usize),
    /// 外部拖拽进入这扇窗（`mimes` 只用来判断「有东西在拖」）
    DragEnter,
    /// 外部拖拽离开 / 松手
    DragLeave,
    /// 拖到文件夹上停住（spring-loading 计时开始）
    SpringEnter(usize),
    /// 离开那一行（取消计时）
    SpringLeave(usize),
    /// 计时到点（token 对不上就丢掉）
    SpringFire(u64),
}

/// 一个非活动标签页的完整浏览状态。活动页的状态仍在 `Model` 自己的字段里，
/// 切页时把两边对调；这样所有沿用 `Model` 字段的函数都不用改签名。
#[derive(Debug, Clone)]
struct TabState {
    cwd: PathBuf,
    entries: Vec<Entry>,
    selected: Option<usize>,
    selection: BTreeSet<PathBuf>,
    anchor: Option<PathBuf>,
    history: Vec<PathBuf>,
    at: usize,
    query: String,
    search: Vec<Entry>,
    sort: Sort,
    ascending: bool,
    error: Option<String>,
    info: Option<usize>,
    info_detail: Option<perm::Detail>,
    view: View,
    icon_size: IconSize,
    arrange: Arrange,
    loading: bool,
    token: u64,
}

impl Model {
    pub fn new(path: PathBuf) -> Self {
        let mut model = Self::empty(path);
        model.history.push(model.cwd.clone());
        model.reload(None);
        model.tabs.push(model.snapshot());
        model
    }

    /// 桌面窗口用：先返回一个「正在读取」的模型，真正的目录扫描交给后台线程。
    ///
    /// 以前 `open_finder_at` 先 `Model::new` 再 `background = true`，第一次
    /// `reload` 仍然在主线程同步读盘——打开大目录时整个外壳都会停住。
    pub fn new_background(path: PathBuf) -> Self {
        let mut model = Self::empty(path);
        model.background = true;
        model.history.push(model.cwd.clone());
        model.refresh();
        model.tabs.push(model.snapshot());
        model
    }

    fn empty(path: PathBuf) -> Self {
        let layout = load_layout();
        Self {
            cwd: path,
            entries: Vec::new(),
            selected: None,
            selection: BTreeSet::new(),
            anchor: None,
            history: Vec::new(),
            at: 0,
            query: String::new(),
            search: Vec::new(),
            search_token: 0,
            strip_scroll: 0.0,
            strip_viewport: 0.0,
            sort: Sort::Name,
            ascending: true,
            renaming: None,
            error: None,
            info: None,
            info_detail: None,
            view: View::List,
            icon_size: IconSize::Medium,
            arrange: Arrange::None,
            background: false,
            loading: false,
            token: 0,
            pending: None,
            undo: Vec::new(),
            tags: config::load_tags(),
            tabs: Vec::new(),
            active_tab: 0,
            goto: None,
            batch: None,
            pending_replace: None,
            recents: load_recents(),
            grid_columns: std::cell::Cell::new(4),
            rubber: None,
            rubber_armed: None,
            last_click: None,
            last_open: None,
            widths: ColumnWidths {
                modified: layout.modified,
                size: layout.size,
                kind: layout.kind,
            },
            sidebar_w: layout.sidebar.clamp(SIDEBAR_MIN, SIDEBAR_MAX),
            favorites: layout
                .favorites
                .iter()
                .map(PathBuf::from)
                .filter(|path| path.is_dir())
                .collect(),
            tag_filter: None,
            shown_cache: std::cell::RefCell::new(None),
            typeahead: String::new(),
            typeahead_at: None,
            drag: None,
            spring: None,
            external_drag: false,
        }
    }

    fn snapshot(&self) -> TabState {
        TabState {
            cwd: self.cwd.clone(),
            entries: self.entries.clone(),
            selected: self.selected,
            selection: self.selection.clone(),
            anchor: self.anchor.clone(),
            history: self.history.clone(),
            at: self.at,
            query: self.query.clone(),
            search: self.search.clone(),
            sort: self.sort,
            ascending: self.ascending,
            error: self.error.clone(),
            info: self.info,
            info_detail: self.info_detail.clone(),
            view: self.view,
            icon_size: self.icon_size,
            arrange: self.arrange,
            loading: self.loading,
            token: self.token,
        }
    }

    fn restore(&mut self, tab: TabState) {
        self.cwd = tab.cwd;
        self.entries = tab.entries;
        self.selected = tab.selected;
        self.selection = tab.selection;
        self.anchor = tab.anchor;
        self.history = tab.history;
        self.at = tab.at;
        self.query = tab.query;
        self.search = tab.search;
        self.sort = tab.sort;
        self.ascending = tab.ascending;
        self.error = tab.error;
        self.info = tab.info;
        self.info_detail = tab.info_detail;
        self.view = tab.view;
        self.icon_size = tab.icon_size;
        self.arrange = tab.arrange;
        self.loading = tab.loading;
        self.token = tab.token;
        // 切页时正在改名的行已经不属于当前页，直接取消，避免提交到别的目录。
        self.renaming = None;
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len().max(1)
    }

    pub fn active_tab(&self) -> usize {
        self.active_tab
    }

    /// 标签标题：活动页以当前字段为准（`tabs[active]` 是过期快照）。
    pub fn tab_title(&self, index: usize) -> String {
        let path = if index == self.active_tab {
            &self.cwd
        } else {
            match self.tabs.get(index) {
                Some(tab) => &tab.cwd,
                None => return String::new(),
            }
        };
        match path.file_name() {
            Some(name) => name.to_string_lossy().to_string(),
            None => path.display().to_string(),
        }
    }

    pub fn new_tab(&mut self) {
        if self.tabs.is_empty() {
            self.tabs.push(self.snapshot());
        }
        self.tabs[self.active_tab] = self.snapshot();
        let mut tab = self.snapshot();
        tab.history = vec![tab.cwd.clone()];
        tab.at = 0;
        tab.query.clear();
        tab.search.clear();
        tab.info = None;
        tab.info_detail = None;
        self.tabs.insert(self.active_tab + 1, tab);
        self.active_tab += 1;
        let state = self.tabs[self.active_tab].clone();
        self.restore(state);
    }

    pub fn select_tab(&mut self, index: usize) {
        if index == self.active_tab || index >= self.tabs.len() {
            return;
        }
        self.tabs[self.active_tab] = self.snapshot();
        self.active_tab = index;
        let state = self.tabs[index].clone();
        self.restore(state);
    }

    /// 关标签页；只剩一个时返回 `false`（交给调用方决定要不要关窗）。
    pub fn close_tab(&mut self, index: usize) -> bool {
        if self.tabs.len() <= 1 || index >= self.tabs.len() {
            return false;
        }
        self.tabs[self.active_tab] = self.snapshot();
        self.tabs.remove(index);
        if index < self.active_tab {
            self.active_tab -= 1;
        } else if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        }
        let state = self.tabs[self.active_tab].clone();
        self.restore(state);
        true
    }

    /// 复制标签页：在它右边插一份同样的目录 / 视图状态，并切过去。
    pub fn duplicate_tab(&mut self, index: usize) {
        if index >= self.tabs.len() && !self.tabs.is_empty() {
            return;
        }
        if self.tabs.is_empty() {
            self.tabs.push(self.snapshot());
        }
        self.tabs[self.active_tab] = self.snapshot();
        let mut copy = self.tabs[index.min(self.tabs.len() - 1)].clone();
        copy.info = None;
        copy.info_detail = None;
        self.tabs.insert(index + 1, copy);
        self.active_tab = index + 1;
        let state = self.tabs[self.active_tab].clone();
        self.restore(state);
    }

    /// 关掉除 `index` 之外的所有标签页；返回是否真的关了东西。
    pub fn close_other_tabs(&mut self, index: usize) -> bool {
        if self.tabs.len() <= 1 || index >= self.tabs.len() {
            return false;
        }
        self.tabs[self.active_tab] = self.snapshot();
        let keep = self.tabs[index].clone();
        self.tabs = vec![keep];
        self.active_tab = 0;
        let state = self.tabs[0].clone();
        self.restore(state);
        true
    }

    /// 拖标签页换位；活动页跟着它走。
    pub fn move_tab(&mut self, from: usize, to: usize) {
        if from == to || from >= self.tabs.len() || to >= self.tabs.len() {
            return;
        }
        self.tabs[self.active_tab] = self.snapshot();
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        if self.active_tab == from {
            self.active_tab = to;
        } else if from < self.active_tab && to >= self.active_tab {
            self.active_tab -= 1;
        } else if from > self.active_tab && to <= self.active_tab {
            self.active_tab += 1;
        }
        let state = self.tabs[self.active_tab].clone();
        self.restore(state);
    }

    /// 把第 `index` 页摘出来单独开窗：返回它的目录，调用方负责建窗口。
    /// 只剩一页时不摘（拖动只是换位），返回 `None`。
    pub fn detach_tab(&mut self, index: usize) -> Option<PathBuf> {
        if self.tabs.len() <= 1 || index >= self.tabs.len() {
            return None;
        }
        self.tabs[self.active_tab] = self.snapshot();
        let cwd = self.tabs[index].cwd.clone();
        self.tabs.remove(index);
        if index < self.active_tab {
            self.active_tab -= 1;
        } else if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        }
        let state = self.tabs[self.active_tab].clone();
        self.restore(state);
        Some(cwd)
    }

    /// type-ahead：连续打字凑前缀，选中第一个名字以它开头的项。
    ///
    /// macOS 的另一个约定是「同一个字母连按 = 在同类候选间轮换」，这里也照做：
    /// 打 `f` 选 `Finder.app`，再打一个 `f` 跳到下一个 `f` 开头的项。
    pub fn typeahead_push(&mut self, text: &str, show_hidden: bool) {
        const WINDOW: std::time::Duration = std::time::Duration::from_millis(800);
        let now = std::time::Instant::now();
        let fresh = self
            .typeahead_at
            .is_none_or(|at| now.duration_since(at) > WINDOW);
        self.typeahead_at = Some(now);

        let typed: String = text.to_lowercase();
        let single = {
            let mut chars = typed.chars();
            match (chars.next(), chars.next()) {
                (Some(ch), None) => Some(ch),
                _ => None,
            }
        };

        // 同一个字母连按：前缀不变，从当前项往后找下一个。
        let cycle = !fresh
            && single.is_some_and(|ch| {
                !self.typeahead.is_empty() && self.typeahead.chars().all(|c| c == ch)
            });

        if fresh {
            self.typeahead.clear();
        }
        if !cycle {
            self.typeahead.push_str(&typed);
        }
        let prefix = self.typeahead.clone();
        if prefix.is_empty() {
            return;
        }

        let after = self.selected.filter(|_| cycle);
        let shown = self.shown(show_hidden);
        let start = after.map(|index| index + 1).unwrap_or(0);
        let found = (0..shown.len())
            .map(|offset| (start + offset) % shown.len())
            .find(|index| {
                let entry = &shown[*index];
                entry.name.to_lowercase().starts_with(&prefix)
                    || entry.display.to_lowercase().starts_with(&prefix)
            });
        if let Some(index) = found {
            self.select_only(index, show_hidden);
        }
    }

    pub fn typeahead_backspace(&mut self) {
        if self.typeahead.pop().is_none() {
            return;
        }
        self.typeahead_at = Some(std::time::Instant::now());
    }

    pub fn typeahead_reset(&mut self) {
        self.typeahead.clear();
        self.typeahead_at = None;
    }

    pub fn set_column(&mut self, sort: Sort, width: f32) {
        self.widths.set(sort, width);
    }

    pub fn set_sidebar(&mut self, width: f32) {
        self.sidebar_w = width.clamp(SIDEBAR_MIN, SIDEBAR_MAX);
    }

    /// 侧栏收藏：去重、只收真实目录。
    pub fn add_favorite(&mut self, path: PathBuf) -> bool {
        if !path.is_dir() || self.favorites.contains(&path) {
            return false;
        }
        self.favorites.push(path);
        self.save_layout();
        true
    }

    pub fn remove_favorite(&mut self, index: usize) {
        if index < self.favorites.len() {
            self.favorites.remove(index);
            self.save_layout();
        }
    }

    pub fn move_favorite(&mut self, from: usize, to: usize) {
        if from == to || from >= self.favorites.len() || to >= self.favorites.len() {
            return;
        }
        let path = self.favorites.remove(from);
        self.favorites.insert(to, path);
    }

    /// 列宽 / 侧栏宽 / 收藏写回 `finder-layout.json`。
    pub fn save_layout(&self) {
        if cfg!(test) {
            return;
        }
        let _ = config::ensure_dir(&config::config_dir());
        let layout = LayoutFile {
            sidebar: self.sidebar_w,
            modified: self.widths.modified,
            size: self.widths.size,
            kind: self.widths.kind,
            favorites: self
                .favorites
                .iter()
                .map(|path| path.display().to_string())
                .collect(),
        };
        if let Ok(body) = serde_json::to_string_pretty(&layout) {
            let _ = std::fs::write(layout_file(), body);
        }
    }

    /// 按下某个抓手。坐标等第一次 `PointerMove` 再补——`on_press` 没有位置。
    pub fn drag_press(&mut self, grip: DragGrip) {
        let base = match grip {
            DragGrip::Column(sort) => self.widths.get(sort).unwrap_or(0.0),
            DragGrip::Sidebar => self.sidebar_w,
            DragGrip::Tab(index) => index as f32,
            DragGrip::Favorite(index) => index as f32,
        };
        self.drag = Some(DragState {
            grip,
            start: None,
            base,
            moved: false,
            detach: false,
        });
    }

    /// 是否正按着列 / 侧栏 / 标签页 / 收藏在拖：拖的时候指针移动会改布局，必须重画。
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// 指针移动：列 / 侧栏按像素改宽，标签页 / 收藏按行换位。
    pub fn drag_move(&mut self, x: f32, y: f32) {
        let Some(mut drag) = self.drag else {
            return;
        };
        let Some((sx, sy)) = drag.start else {
            self.drag = Some(DragState {
                start: Some((x, y)),
                ..drag
            });
            return;
        };
        let (dx, dy) = (x - sx, y - sy);
        if dx.abs() + dy.abs() > 4.0 {
            drag.moved = true;
        }

        match drag.grip {
            DragGrip::Column(sort) => self.widths.set(sort, drag.base + dx),
            DragGrip::Sidebar => {
                self.sidebar_w = (drag.base + dx).clamp(SIDEBAR_MIN, SIDEBAR_MAX);
            }
            DragGrip::Tab(from) => {
                let tabs = self.tab_count();
                let raw = drag.base + (dx / 150.0).round();
                if raw >= tabs as f32 {
                    // 拖到最后一页右边：松手开新窗
                    drag.detach = true;
                } else {
                    drag.detach = false;
                    let target = raw.clamp(0.0, tabs as f32 - 1.0) as usize;
                    if drag.moved && target != from {
                        self.move_tab(from, target);
                        drag.grip = DragGrip::Tab(target);
                        // 换位后基准跟着走，否则会连续来回跳。
                        drag.base = target as f32;
                        drag.start = Some((x, y));
                    }
                }
            }
            DragGrip::Favorite(from) => {
                let last = self.favorites.len().saturating_sub(1);
                let raw = drag.base + (dy / 24.0).round();
                if last > 0 {
                    let target = raw.clamp(0.0, last as f32) as usize;
                    let from = from.min(last);
                    if drag.moved && target != from {
                        self.move_favorite(from, target);
                        drag.grip = DragGrip::Favorite(target);
                        drag.base = target as f32;
                        drag.start = Some((x, y));
                    }
                }
            }
        }
        self.drag = Some(drag);
    }

    /// 松手：标签页被拖出右边时返回它的目录，调用方负责开新窗。
    pub fn drag_release(&mut self) -> Option<PathBuf> {
        let drag = self.drag.take()?;
        self.save_layout();
        match drag.grip {
            DragGrip::Tab(index) if drag.detach && drag.moved => self.detach_tab(index),
            _ => None,
        }
    }

    /// 全局 DragEnd 的兜底收口：列宽 / 侧栏 / 收藏的拖拽没有自己的
    /// `on_release`，不在这里清掉的话 `is_dragging()` 会一直为真，
    /// 整窗的 pointer move 也永远挂着。
    pub fn drag_cancel(&mut self) {
        if self.drag.take().is_some() {
            self.save_layout();
        }
    }

    /// 外部拖拽压在某个文件夹行上：起一个 0.6 秒的计时。
    pub fn spring_enter(&mut self, index: usize, show_hidden: bool) {
        if !self.external_drag {
            return;
        }
        let Some(entry) = self.shown(show_hidden).get(index).cloned() else {
            self.spring = None;
            return;
        };
        if !entry.is_dir {
            self.spring = None;
            return;
        }
        // 同一行反复 enter 不重置计时，否则指针微抖就永远进不去。
        if self.spring.is_none_or(|(known, _)| known != index) {
            self.spring = Some((index, std::time::Instant::now()));
        }
    }

    pub fn spring_leave(&mut self, index: usize) {
        if self.spring.is_some_and(|(known, _)| known == index) {
            self.spring = None;
        }
    }

    /// 计时到点：还停在那一行、还是目录，就进去。
    pub fn spring_due(&mut self, show_hidden: bool) -> Option<PathBuf> {
        let (index, at) = self.spring?;
        if at.elapsed() < SPRING_DELAY {
            return None;
        }
        self.spring = None;
        let entry = self.shown(show_hidden).get(index).cloned()?;
        entry.is_dir.then_some(entry.path)
    }

    /// 重新读目录。`keep` 是希望继续选中的路径（刷新/重命名后保持选中）。
    ///
    /// 这是**同步**版本：本地变更（新建/重命名/粘贴）之后用它，目录本来就在
    /// 内存里，代价只有一次 `readdir`。用户点开新目录走 [`Self::refresh`]，
    /// 桌面窗口会把它丢给后台线程。
    pub fn reload(&mut self, keep: Option<&Path>) {
        self.token = crate::jobs::next_token();
        self.loading = false;
        self.last_click = None;
        // 另一个 Finder 窗口可能刚改过标签：每次重读目录时同步一次账本。
        // 单测不读用户真实配置（否则开发机上的标签会把断言带偏）。
        if !cfg!(test) {
            self.tags = config::load_tags();
        }

        match scan_dir(&self.cwd) {
            Ok(entries) => {
                self.entries = entries;
                self.error = None;

                // 重读后路径可能已经变了：不在列表里的选中项要丢掉。
                self.selection
                    .retain(|path| self.entries.iter().any(|entry| &entry.path == path));
                if let Some(path) = keep.filter(|path| {
                    self.entries
                        .iter()
                        .any(|entry| entry.path.as_path() == *path)
                }) {
                    // 复制 / 重命名之后把焦点放到新路径上
                    self.select_only_path(path);
                } else if self.selection.is_empty() && !self.entries.is_empty() {
                    // 保持旧行为：非空目录默认选中第一项
                    if let Some(path) = self.shown(true).first().map(|entry| entry.path.clone()) {
                        self.select_only_path(&path);
                    }
                } else {
                    self.sync_lead(true);
                }
            }
            Err(error) => {
                self.entries.clear();
                self.selected = None;
                self.selection.clear();
                self.anchor = None;
                self.error = Some(error);
            }
        }

        self.info = None;
        self.info_detail = None;
        if self.query.trim().is_empty() {
            self.search.clear();
        } else {
            self.refresh_search();
        }
    }

    /// 换目录/刷新时用：桌面窗口把读盘扔给后台线程，单测仍然同步。
    ///
    /// 此前这里是同步 `read_dir`：一个 20 万项的目录能把整个外壳卡住
    /// 十几秒。现在主线程只负责发起，结果从 `jobs` 队列回来。
    pub fn refresh(&mut self) {
        if !self.background {
            self.reload(None);
            return;
        }

        let token = crate::jobs::next_token();
        self.token = token;
        self.loading = true;
        self.last_click = None;
        self.entries.clear();
        self.selected = None;
        self.selection.clear();
        self.anchor = None;
        self.error = None;
        self.info = None;
        self.info_detail = None;
        self.search.clear();

        if !crate::jobs::spawn_dir_scan(token, self.cwd.clone()) {
            // 线程都起不来（极少见）就别一直转圈
            self.loading = false;
            self.reload(None);
        }
    }

    /// 后台线程把目录读回来了。号对不上说明用户已经翻了别的目录，丢掉。
    pub fn apply_scan(&mut self, token: u64, result: Result<Vec<Entry>, String>) -> bool {
        if token != self.token {
            return false;
        }

        self.loading = false;
        match result {
            Ok(entries) => {
                self.entries = entries;
                self.error = None;
                self.selection.clear();
                self.anchor = None;
                if let Some(path) = self.shown(true).first().map(|entry| entry.path.clone()) {
                    self.select_only_path(&path);
                } else {
                    self.selected = None;
                }
            }
            Err(error) => {
                self.entries.clear();
                self.selected = None;
                self.selection.clear();
                self.anchor = None;
                self.error = Some(error);
            }
        }

        self.info = None;
        self.info_detail = None;
        if self.query.trim().is_empty() {
            self.search.clear();
        } else {
            self.refresh_search();
        }

        // 后台读盘是异步的：标签页存的是「加载中」快照，切走再切回来
        // 会回到空列表；结果落地后把当前标签页同步一份。
        if self.active_tab < self.tabs.len() {
            self.tabs[self.active_tab] = self.snapshot();
        }

        true
    }

    /// 这个扫描结果是不是在等我
    pub fn wants(&self, token: u64) -> bool {
        self.loading && self.token == token
    }

    /// 后台文件操作是不是这个窗口发起的
    pub fn wants_op(&self, token: u64) -> bool {
        self.pending.as_ref().is_some_and(|op| op.token == token)
    }

    /// 发起一个后台文件操作；线程起不来就返回 false，调用方退回同步执行。
    fn start_file_op(
        &mut self,
        op: crate::jobs::FileOp,
        verb: &'static str,
        undo: bool,
        tags: Vec<(PathBuf, PathBuf)>,
    ) -> bool {
        let token = crate::jobs::next_token();
        self.pending = Some(PendingOp {
            token,
            verb,
            undo,
            tags,
        });
        if crate::jobs::spawn_file_op(token, op, verb) {
            true
        } else {
            self.pending = None;
            false
        }
    }

    /// 后台文件操作回来了：成功就刷新并选中目标，失败留在红色横幅里。
    pub fn apply_file_op(
        &mut self,
        token: u64,
        targets: Vec<PathBuf>,
        verb: &'static str,
        result: Result<(), String>,
    ) -> bool {
        let Some(pending) = self.pending.take() else {
            return false;
        };
        if pending.token != token {
            // 不是这个窗口发起的：状态原样放回去
            self.pending = Some(pending);
            return false;
        }

        // 批量操作中途失败时，已经完成的那些照样可以撤销、标签照样要跟过去。
        if pending.undo {
            for target in &targets {
                self.push_undo(Undo::Created(target.clone()));
            }
        }
        for (from, to) in &pending.tags {
            self.copy_tag(from, to);
        }

        match result {
            Ok(()) => {
                self.error = None;
                // 清倒废纸篓（唯一没有目标的成功操作）：废纸篓里的标签一起清掉
                if targets.is_empty() {
                    let trash = config::trash_dir();
                    let before = self.tags.len();
                    self.tags.retain(|path, _| !path.starts_with(&trash));
                    if self.tags.len() != before {
                        let _ = config::save_tags(&self.tags);
                    }
                }
                self.reload(targets.last().map(PathBuf::as_path));
                true
            }
            Err(error) => {
                if !targets.is_empty() {
                    self.reload(targets.last().map(PathBuf::as_path));
                }
                self.error = Some(crate::i18n::t_fmt(
                    "{}失败：{}",
                    "{} failed: {}",
                    &[verb.to_string(), error.to_string()],
                ));
                false
            }
        }
    }

    /// 递归搜索当前目录（深度 4、最多 400 条）。
    ///
    /// 同步版本，只给「后台线程起不来」的兜底和测试用。正常输入走
    /// [`crate::jobs::spawn_dir_search`]：UI 线程只做内存过滤，扫盘在后台，
    /// 旧结果按号丢弃。
    pub fn refresh_search(&mut self) {
        self.search = search_dir(&self.cwd, &self.query);
    }

    /// 输入框改字的**即时**反馈：先在当前目录里按名字过滤。
    ///
    /// 只读内存（`sort_name` 是扫描时算好的小写），不 `read_dir`、不递归。
    /// 递归/正文匹配的结果晚 200ms 由后台任务替换。
    pub fn preview_search(&mut self) {
        let query = self.query.trim().to_lowercase();
        if query.is_empty() {
            self.search.clear();
            return;
        }
        self.search = self
            .entries
            .iter()
            .filter(|entry| entry.sort_name.contains(&query))
            .cloned()
            .collect();
    }

    /// 后台搜索结果回来：号或词对不上就丢掉。
    ///
    /// 用户连敲 `budget` 六个字母时会有六个 token，只有最后一个的结果算数；
    /// `hits` 为 `None` 表示那条查询在 debounce 里就被取代了，什么都没扫。
    pub fn apply_search(&mut self, token: u64, query: &str, hits: Option<Vec<Entry>>) -> bool {
        if token != self.search_token || query != self.query {
            return false;
        }
        if let Some(hits) = hits {
            self.search = hits;
        }
        true
    }

    /// 这条后台搜索结果是发给我的吗（脏标记用）。
    pub fn wants_search(&self, token: u64) -> bool {
        self.search_token == token
    }

    /// 过滤 + 排序后的行（视图与动作都基于它）
    ///
    /// 返回的是缓存的一份拷贝：调用方会改/持有它，但**排序、过滤只在状态变化
    /// 后做一次**。视图请用 [`Model::shown_shared`]，连这份拷贝都省掉。
    pub fn shown(&self, show_hidden: bool) -> Vec<Entry> {
        (*self.shown_shared(show_hidden)).clone()
    }

    /// `shown()` 的共享版本：同一份列表用 `Rc` 交给视图，不再每帧复制整份目录。
    pub fn shown_shared(&self, show_hidden: bool) -> std::rc::Rc<Vec<Entry>> {
        let key = self.shown_key(show_hidden);
        if let Some((cached, entries)) = self.shown_cache.borrow().as_ref() {
            if *cached == key {
                return entries.clone();
            }
        }

        let entries = std::rc::Rc::new(self.compute_shown(show_hidden));
        *self.shown_cache.borrow_mut() = Some((key, entries.clone()));
        entries
    }

    /// 缓存键：把所有会改变「可见行/顺序」的状态压成一个 u64。
    ///
    /// 名字、目录标记、大小、时间、种类都参与哈希：同名换文件、外部改动、
    /// 改标签都能立刻失效，不需要在每个变更点手动 `bump()`（那种做法漏一处
    /// 就是「列表顺序永远停在旧状态」）。哈希是 O(n) 但零分配，比排序便宜一个量级。
    fn shown_key(&self, show_hidden: bool) -> u64 {
        use std::hash::{Hash, Hasher};

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.query.hash(&mut hasher);
        (match self.sort {
            Sort::Name => 0u8,
            Sort::Modified => 1,
            Sort::Size => 2,
            Sort::Kind => 3,
        })
        .hash(&mut hasher);
        self.ascending.hash(&mut hasher);
        show_hidden.hash(&mut hasher);
        self.tag_filter.map(|tag| tag.key()).hash(&mut hasher);

        // 标签表的「哪些路径有什么颜色」直接影响成员筛选，整表入哈希
        // （通常只有几十项，成本可以忽略）。
        for (path, color) in &self.tags {
            path.hash(&mut hasher);
            color.key().hash(&mut hasher);
        }

        let source = if self.query.trim().is_empty() {
            &self.entries
        } else {
            &self.search
        };
        source.len().hash(&mut hasher);
        for entry in source.iter() {
            entry.name.hash(&mut hasher);
            entry.path.hash(&mut hasher);
            entry.is_dir.hash(&mut hasher);
            entry.size.hash(&mut hasher);
            entry.kind.hash(&mut hasher);
            entry.modified.hash(&mut hasher);
        }
        hasher.finish()
    }

    fn compute_shown(&self, show_hidden: bool) -> Vec<Entry> {
        let query = self.query.trim().to_lowercase();
        let source = if query.is_empty() {
            &self.entries
        } else {
            &self.search
        };
        let mut entries: Vec<Entry> = source
            .iter()
            .filter(|entry| show_hidden || !entry.name.starts_with('.'))
            // 侧栏「标签」筛选：只留带这个色标的项。
            .filter(|entry| {
                self.tag_filter
                    .is_none_or(|tag| self.tags.get(&entry.path) == Some(&tag))
            })
            .cloned()
            .collect();

        // 目录永远排在文件前面（和访达一致），组内再按字段排 / 反排。
        // 名字排序只比较扫描时算好的小写副本：比较器里不再分配字符串。
        let sort = self.sort;
        let ascending = self.ascending;
        entries.sort_by(|a, b| {
            let ordering = match sort {
                Sort::Name => a.sort_name.cmp(&b.sort_name).then(a.name.cmp(&b.name)),
                Sort::Modified => a.modified.cmp(&b.modified),
                Sort::Size => a.size.cmp(&b.size),
                Sort::Kind => a.kind.cmp(b.kind).then(a.sort_name.cmp(&b.sort_name)),
            };
            let ordering = if ascending {
                ordering
            } else {
                ordering.reverse()
            };
            match (a.is_dir, b.is_dir) {
                (true, false) => std::cmp::Ordering::Less,
                (false, true) => std::cmp::Ordering::Greater,
                _ => ordering,
            }
        });

        entries
    }

    pub fn entry(&self, index: usize, show_hidden: bool) -> Option<Entry> {
        // 走共享缓存：只克隆真正要还回去的那一行，不再复制整份列表。
        self.shown_shared(show_hidden).get(index).cloned()
    }

    /// 打开「显示简介」：选中这一行，并把权限 / 属主读出来存进 `info_detail`。
    ///
    /// 只在打开这一刻 stat 一次。面板每帧重画，不能在 `view` 里读盘。
    pub fn open_info(&mut self, index: usize, show_hidden: bool) {
        let Some(entry) = self.entry(index, show_hidden) else {
            return;
        };
        self.select_only(index, show_hidden);
        self.info = Some(index);
        self.info_detail = perm::detail(&entry.path);
    }

    /// 按路径打开「显示简介」（桌面 ⌘I 用）。返回是否找到了这一项。
    pub fn open_info_at(&mut self, path: &Path, show_hidden: bool) -> bool {
        let Some(index) = self
            .shown(show_hidden)
            .iter()
            .position(|entry| entry.path == path)
        else {
            return false;
        };
        self.open_info(index, show_hidden);
        true
    }

    /// 简介面板里改一类主体的访问权限（`chmod` 的语义，执行位原样保留）。
    pub fn set_access(
        &mut self,
        index: usize,
        class: perm::Class,
        access: perm::Access,
        show_hidden: bool,
    ) {
        let Some(entry) = self.entry(index, show_hidden) else {
            return;
        };
        let Some(detail) = self.info_detail.clone() else {
            return;
        };
        let mode = perm::with_access(detail.mode, class, access);
        if mode == detail.mode {
            return;
        }
        match perm::set_mode(&entry.path, mode) {
            Ok(()) => {
                self.error = None;
                self.info_detail = perm::detail(&entry.path);
            }
            Err(err) => {
                self.error = Some(format!("{}: {err}", entry.path.display()));
                // 失败时把面板上的值也读回来，别让界面显示成「已经改了」
                self.info_detail = perm::detail(&entry.path);
            }
        }
    }

    /// 按整理方式分组；返回的 `usize` 仍是 `shown()` 里的全局下标，
    /// 视图据此发 Select / Context，不会因为插入组标题而错位。
    fn arrange_entries<'a>(
        entries: &'a [Entry],
        arrange: Arrange,
    ) -> Vec<(Option<String>, Vec<(usize, &'a Entry)>)> {
        match arrange {
            Arrange::None => vec![(None, entries.iter().enumerate().collect())],
            Arrange::Kind => {
                let mut groups: Vec<(String, Vec<(usize, &'a Entry)>)> = Vec::new();
                for (index, entry) in entries.iter().enumerate() {
                    match groups.iter_mut().find(|(known, _)| known == entry.kind) {
                        Some((_, items)) => items.push((index, entry)),
                        None => groups.push((entry.kind.to_string(), vec![(index, entry)])),
                    }
                }
                groups
                    .into_iter()
                    .map(|(title, items)| (Some(title), items))
                    .collect()
            }
            Arrange::Modified => {
                let titles = [
                    crate::i18n::t("今天", "Today"),
                    crate::i18n::t("昨天", "Yesterday"),
                    crate::i18n::t("最近 7 天", "Previous 7 Days"),
                    crate::i18n::t("更早", "Earlier"),
                ];
                let mut items: [Vec<(usize, &'a Entry)>; 4] = Default::default();
                for (index, entry) in entries.iter().enumerate() {
                    items[date_rank(entry.modified)].push((index, entry));
                }
                titles
                    .into_iter()
                    .zip(items)
                    .filter(|(_, items)| !items.is_empty())
                    .map(|(title, items)| (Some(title.to_string()), items))
                    .collect()
            }
        }
    }

    pub fn current_entry(&self, show_hidden: bool) -> Option<Entry> {
        let shown = self.shown(show_hidden);
        if self.selection.is_empty() {
            return self.selected.and_then(|index| shown.get(index).cloned());
        }
        if let Some(index) = self.selected
            && let Some(entry) = shown.get(index)
            && self.selection.contains(&entry.path)
        {
            return Some(entry.clone());
        }
        shown
            .into_iter()
            .find(|entry| self.selection.contains(&entry.path))
    }

    /// 路径是否在选择集合里（视图高亮用路径，排序 / 过滤后不会错位）。
    pub fn is_selected(&self, path: &Path) -> bool {
        self.selection.contains(path)
    }

    /// 当前可见的选中项数量。状态栏每帧都问，不能在这里再克隆 / 排序一遍列表。
    pub fn selected_count(&self, show_hidden: bool) -> usize {
        if self.selection.is_empty() {
            return if self.selected.is_some() { 1 } else { 0 };
        }
        let query = self.query.trim().to_lowercase();
        let source = if query.is_empty() {
            &self.entries
        } else {
            &self.search
        };
        source
            .iter()
            .filter(|entry| show_hidden || !entry.name.starts_with('.'))
            .filter(|entry| query.is_empty() || entry.name.to_lowercase().contains(&query))
            .filter(|entry| self.selection.contains(&entry.path))
            .count()
    }

    /// 当前选中的条目（按列表顺序）。集合为空时退回焦点项，单选语义不变。
    pub fn selected_entries(&self, show_hidden: bool) -> Vec<Entry> {
        let shown = self.shown(show_hidden);
        if self.selection.is_empty() {
            return self
                .selected
                .and_then(|index| shown.get(index).cloned())
                .into_iter()
                .collect();
        }
        shown
            .into_iter()
            .filter(|entry| self.selection.contains(&entry.path))
            .collect()
    }

    /// 选中项的路径（剪贴板 / 批量操作 / 标签用）。
    pub fn selected_paths(&self, show_hidden: bool) -> Vec<PathBuf> {
        self.selected_entries(show_hidden)
            .into_iter()
            .map(|entry| entry.path)
            .collect()
    }

    /// 只选中这一项（普通点选、键盘上下移动）。
    /// 记录一次单击；450ms 内又点同一行就当成双击。
    ///
    /// `mouse_area` 自带的 `on_double_click` 依赖 widget 内部状态，但点第一下
    /// 会改选中并把行重建掉，列表/图标视图在真机上偶尔收不到第二下，表现
    /// 就是「点目录没反应」。这里用模型里的时间戳兜底。
    pub fn register_click(&mut self, index: usize) -> bool {
        let now = std::time::Instant::now();
        let double = self.last_click.is_some_and(|(last, at)| {
            last == index && now.duration_since(at) <= std::time::Duration::from_millis(450)
        });
        self.last_click = Some((index, now));
        double
    }

    /// 双击只开一次：`Select` 的兜底和 widget 的 `on_double_click` 可能都到。
    pub fn should_open(&mut self, index: usize) -> bool {
        let now = std::time::Instant::now();
        if self.last_open.as_ref().is_some_and(|(last, cwd, at)| {
            *last == index
                && cwd == &self.cwd
                && now.duration_since(*at) <= std::time::Duration::from_millis(200)
        }) {
            return false;
        }
        self.last_open = Some((index, self.cwd.clone(), now));
        true
    }

    pub fn select_only(&mut self, index: usize, show_hidden: bool) {
        self.selected = Some(index);
        self.selection.clear();
        self.anchor = self.entry(index, show_hidden).map(|entry| entry.path);
        if let Some(path) = &self.anchor {
            self.selection.insert(path.clone());
        }
    }

    /// ⌘ / Ctrl 点选：把这一项加进选择集合，或从里面去掉。
    pub fn toggle_select(&mut self, index: usize, show_hidden: bool) {
        let Some(entry) = self.entry(index, show_hidden) else {
            return;
        };
        if self.selection.remove(&entry.path) {
            // 取消的正好是锚点：下一次 ⇧ 点选退回从焦点项起算
            if self.anchor.as_deref() == Some(entry.path.as_path()) {
                self.anchor = None;
            }
            self.selected = Some(index);
            if self.selection.is_empty() {
                self.selected = None;
                self.anchor = None;
            } else {
                self.sync_lead(show_hidden);
            }
        } else {
            self.selection.insert(entry.path.clone());
            self.selected = Some(index);
            self.anchor = Some(entry.path);
        }
    }

    /// ⇧ 点选：从锚点连续选到这一项。
    pub fn select_range(&mut self, index: usize, show_hidden: bool) {
        let shown = self.shown(show_hidden);
        if shown.is_empty() {
            return;
        }
        let index = index.min(shown.len() - 1);
        let anchor = self
            .anchor
            .as_ref()
            .and_then(|path| shown.iter().position(|entry| &entry.path == path))
            .or(self.selected.filter(|selected| *selected < shown.len()))
            .unwrap_or(index);

        let (low, high) = if anchor <= index {
            (anchor, index)
        } else {
            (index, anchor)
        };
        self.selection = shown[low..=high]
            .iter()
            .map(|entry| entry.path.clone())
            .collect();
        self.selected = Some(index);
    }

    /// ⌘A：全选当前列表。
    pub fn select_all(&mut self, show_hidden: bool) {
        let shown = self.shown(show_hidden);
        self.selection = shown.iter().map(|entry| entry.path.clone()).collect();
        self.selected = (!shown.is_empty()).then_some(0);
        self.anchor = shown.first().map(|entry| entry.path.clone());
    }

    /// 清空选择（Esc / 点空白）。
    pub fn clear_selection(&mut self) {
        self.selection.clear();
        self.selected = None;
        self.anchor = None;
        self.info = None;
        self.info_detail = None;
    }

    /// 某个渲染下标是不是已经在多选里。
    pub fn is_index_selected(&self, index: usize, show_hidden: bool) -> bool {
        self.entry(index, show_hidden)
            .is_some_and(|entry| self.selection.contains(&entry.path))
    }

    /// 右键：点在已选中的项上保留多选，只把焦点挪过去。
    pub fn make_lead(&mut self, index: usize, show_hidden: bool) {
        self.selected = Some(index);
        self.anchor = self.entry(index, show_hidden).map(|entry| entry.path);
    }

    /// 过滤 / 排序变化后把焦点对齐到仍然选中的那一项。
    pub fn sync_lead(&mut self, show_hidden: bool) {
        let shown = self.shown(show_hidden);
        if let Some(path) = &self.anchor
            && self.selection.contains(path)
            && let Some(index) = shown.iter().position(|entry| &entry.path == path)
        {
            self.selected = Some(index);
            return;
        }
        self.selected = shown
            .iter()
            .position(|entry| self.selection.contains(&entry.path));
    }

    /// 把选择收成单独一项（按路径，不依赖当前排序）。
    fn select_only_path(&mut self, path: &Path) {
        self.selection.clear();
        self.selection.insert(path.to_path_buf());
        self.anchor = Some(path.to_path_buf());
        self.selected = self.shown(true).iter().position(|entry| entry.path == path);
    }

    /// 过滤 / 换目录后选中第一项。
    pub fn select_first(&mut self, show_hidden: bool) {
        let first = self
            .shown(show_hidden)
            .first()
            .map(|entry| entry.path.clone());
        self.selection.clear();
        self.anchor = None;
        self.selected = None;
        if let Some(path) = first {
            self.select_only_path(&path);
        }
    }

    /// ↑↓：图标视图按一整行走（行优先网格），其他视图挪一行。
    pub fn step_vertical(&mut self, delta: i32, show_hidden: bool) {
        let count = self.shown(show_hidden).len();
        if count == 0 {
            return;
        }
        let step = if self.view == View::Icons {
            self.grid_columns.get().max(1) as i32
        } else {
            1
        };
        self.move_to(
            self.selected.unwrap_or(0) as i32 + delta * step,
            count,
            show_hidden,
        );
    }

    /// ←→：图标视图挪一格；列表 / 分栏 / 画廊左键上卷、右键进目录（macOS 的
    /// 「列表左右切目录」；文件不在这里打开，回车 / ⌘O 才打开）。
    pub fn step_horizontal(&mut self, delta: i32, show_hidden: bool) {
        if self.view == View::Icons {
            let count = self.shown(show_hidden).len();
            if count == 0 {
                return;
            }
            self.move_to(
                self.selected.unwrap_or(0) as i32 + delta,
                count,
                show_hidden,
            );
            return;
        }
        // 列表 / 分栏 / 画廊：← 上卷（空目录也能回上一层）
        if delta < 0 {
            self.up();
            return;
        }
        let count = self.shown(show_hidden).len();
        if count == 0 {
            return;
        }
        let Some(entry) = self
            .selected
            .and_then(|index| self.shown(show_hidden).get(index).cloned())
        else {
            return;
        };
        if entry.is_dir {
            self.navigate(entry.path);
        }
    }

    fn move_to(&mut self, index: i32, count: usize, show_hidden: bool) {
        let index = index.clamp(0, count as i32 - 1) as usize;
        self.select_only(index, show_hidden);
        self.info = None;
        self.info_detail = None;
    }

    /// Home / End。
    pub fn select_edge(&mut self, last: bool, show_hidden: bool) {
        let count = self.shown(show_hidden).len();
        if count == 0 {
            return;
        }
        self.move_to(if last { count as i32 - 1 } else { 0 }, count, show_hidden);
    }

    /// PageUp / PageDown：图标视图翻三行，其余视图十行。
    pub fn select_page(&mut self, pages: i32, show_hidden: bool) {
        let count = self.shown(show_hidden).len();
        if count == 0 {
            return;
        }
        let page = if self.view == View::Icons {
            self.grid_columns.get().max(1) * 3
        } else {
            10
        } as i32;
        self.move_to(
            self.selected.unwrap_or(0) as i32 + pages * page,
            count,
            show_hidden,
        );
    }

    // ── 图标视图 rubber-band ──────────────────────────────────────────────

    /// 空白处按下：开始框选（⇧ / ⌘ 时保留原来的选择）。
    pub fn rubber_press(&mut self, additive: bool) {
        self.rubber_armed = Some(additive);
        self.rubber = None;
        if !additive {
            self.selection.clear();
            self.selected = None;
            self.anchor = None;
        }
    }

    /// 拖动中：第一次移动才定起点（`mouse_area.on_press` 不带坐标）。
    pub fn rubber_move(&mut self, x: f32, y: f32, shown: &[Entry]) {
        if self.rubber.is_none() {
            let Some(additive) = self.rubber_armed else {
                return;
            };
            self.rubber = Some(RubberBand {
                start: (x, y),
                current: (x, y),
                additive,
                base: if additive {
                    self.selection.clone()
                } else {
                    BTreeSet::new()
                },
            });
        }
        let Some(rubber) = self.rubber.as_mut() else {
            return;
        };
        rubber.current = (x, y);
        let rect = rubber.rect();
        if rect.2 < 1.0 && rect.3 < 1.0 {
            return;
        }
        let base = rubber.base.clone();

        // 分组标题会改变纵向起点，这一档只对「不整理」保证几何精确；
        // 有分组时仍按同一套格子估，宁可少选也不选错项。
        let mut selection = base;
        let columns = self.grid_columns.get().max(1);
        for (index, entry) in shown.iter().enumerate() {
            let cell = grid_cell_rect(index, columns, self.icon_size);
            if rects_intersect(rect, cell) {
                selection.insert(entry.path.clone());
            }
        }
        self.selected = shown
            .iter()
            .position(|entry| selection.contains(&entry.path));
        self.anchor = self.selected.map(|index| shown[index].path.clone());
        self.selection = selection;
    }

    /// 松手：选框消失，选择留下。
    pub fn rubber_end(&mut self) {
        self.rubber = None;
        self.rubber_armed = None;
    }

    /// 选框在网格内容坐标系里的位置（视图直接画）。
    pub fn rubber_rect(&self) -> Option<(f32, f32, f32, f32)> {
        self.rubber.as_ref().map(|rubber| rubber.rect())
    }

    /// 换目录并压入历史
    pub fn navigate(&mut self, path: PathBuf) {
        if !path.is_dir() {
            self.error = Some(crate::i18n::t_fmt(
                "「{}」不是一个文件夹",
                "“{}” isn't a folder",
                &[path.display().to_string()],
            ));
            return;
        }

        if path != self.cwd {
            self.query.clear();
            self.search.clear();
            self.history.truncate(self.at + 1);
            if self.history.last() != Some(&path) {
                self.history.push(path.clone());
                self.at = self.history.len() - 1;
            } else {
                self.at = self.history.len() - 1;
            }
            self.cwd = path;
            self.query.clear();
        }

        self.remember_place(&self.cwd.clone());
        self.refresh();
    }

    /// 记一条「最近使用」；同一路径只留一条，最多 5 条。
    pub fn remember_place(&mut self, path: &Path) {
        if cfg!(test) || !path.is_dir() {
            return;
        }
        let path = path.to_path_buf();
        self.recents.retain(|old| old != &path);
        self.recents.insert(0, path);
        self.recents.truncate(5);
        save_recents(&self.recents);
    }

    /// 「前往文件夹」：接受 `~`、`~/xxx`、绝对路径，也可以贴一个文件路径
    /// （会跳到它所在目录并选中它）。
    pub fn go_to(&mut self, input: &str, show_hidden: bool) -> bool {
        let raw = input.trim().trim_matches(|ch| ch == '"' || ch == '\'');
        if raw.is_empty() {
            self.error = Some(crate::i18n::t("请输入路径", "Type a path").to_string());
            return false;
        }

        let path = if raw == "~" {
            config::home().unwrap_or_else(|| self.cwd.clone())
        } else if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
            config::home()
                .map(|home| home.join(rest))
                .unwrap_or_else(|| self.cwd.join(rest))
        } else {
            PathBuf::from(raw)
        };
        let path = if path.is_absolute() {
            path
        } else {
            self.cwd.join(path)
        };

        if path.is_dir() {
            self.navigate(path);
            self.goto = None;
            self.error = None;
            return true;
        }
        if path.is_file() {
            let parent = path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.cwd.clone());
            self.navigate(parent);
            if let Some(index) = self
                .shown(show_hidden)
                .iter()
                .position(|entry| entry.path == path)
            {
                self.select_only(index, show_hidden);
            }
            self.goto = None;
            self.error = None;
            return true;
        }

        self.error = Some(crate::i18n::t_fmt(
            "找不到「{}」",
            "“{}” doesn't exist",
            &[path.display().to_string()],
        ));
        false
    }

    /// 在当前列表里选中某个路径（不在列表里就什么都不做）。
    ///
    /// 代理图标 / 「在访达中显示」先跳到父目录，再用它把子项点亮。
    pub fn select_path(&mut self, path: &Path, show_hidden: bool) {
        if let Some(index) = self
            .shown(show_hidden)
            .iter()
            .position(|entry| entry.path == path)
        {
            self.select_only(index, show_hidden);
        }
    }

    pub fn back(&mut self) {
        if self.at > 0 {
            self.at -= 1;
            if let Some(path) = self.history.get(self.at).cloned() {
                self.cwd = path;
                self.query.clear();
                self.refresh();
            }
        }
    }

    pub fn forward(&mut self) {
        if self.at + 1 < self.history.len() {
            self.at += 1;
            if let Some(path) = self.history.get(self.at).cloned() {
                self.cwd = path;
                self.query.clear();
                self.refresh();
            }
        }
    }

    pub fn up(&mut self) {
        if let Some(parent) = self.cwd.parent().map(Path::to_path_buf) {
            self.history.truncate(self.at + 1);
            self.history.push(parent.clone());
            self.at = self.history.len() - 1;
            self.cwd = parent;
            self.query.clear();
            self.refresh();
        }
    }

    pub fn new_folder(&mut self) -> Option<PathBuf> {
        let name = config::unique_name(
            &self.cwd,
            crate::i18n::t("未命名文件夹", "Untitled Folder"),
            None,
        );
        let path = self.cwd.join(&name);
        match std::fs::create_dir(&path) {
            Ok(()) => {
                self.reload(Some(&path));
                self.push_undo(Undo::CreatedFolder(path.clone()));
                Some(path)
            }
            Err(error) => {
                self.error = Some(format!(
                    "{}{error}",
                    crate::i18n::t("新建文件夹失败：", "Couldn't create the folder: ")
                ));
                None
            }
        }
    }

    /// 把当前选中的路径交给 App 的文件剪贴板。
    pub fn selected_path(&self, show_hidden: bool) -> Option<PathBuf> {
        self.current_entry(show_hidden).map(|entry| entry.path)
    }

    /// 某个路径的标签色。
    pub fn tag_for(&self, path: &Path) -> Option<crate::config::TagColor> {
        self.tags.get(path).copied()
    }

    /// 设置 / 清除标签并落盘；写盘失败时把内存里的表还原。
    pub fn set_tag(
        &mut self,
        path: &Path,
        tag: Option<crate::config::TagColor>,
    ) -> Result<(), String> {
        self.set_tags(std::slice::from_ref(&path.to_path_buf()), tag)
    }

    /// 给一批路径设 / 清标签；整批只写一次盘。
    pub fn set_tags(
        &mut self,
        paths: &[PathBuf],
        tag: Option<crate::config::TagColor>,
    ) -> Result<(), String> {
        let previous = self.tags.clone();
        for path in paths {
            match tag {
                Some(color) => {
                    self.tags.insert(path.clone(), color);
                }
                None => {
                    self.tags.remove(path);
                }
            }
        }
        if let Err(error) = config::save_tags(&self.tags) {
            self.tags = previous;
            return Err(format!(
                "{}{error}",
                crate::i18n::t("标签没有保存：", "Couldn't save the tag: ")
            ));
        }
        Ok(())
    }

    /// 重命名 / 移动之后把标签跟着搬过去（标签写盘失败不回滚文件操作）。
    fn move_tag(&mut self, from: &Path, to: &Path) {
        if let Some(color) = self.tags.remove(from) {
            self.tags.insert(to.to_path_buf(), color);
            let _ = config::save_tags(&self.tags);
        }
    }

    /// 复制之后让副本继承源标签（macOS 的标签也是跟着副本走的）。
    ///
    /// 目标不在盘上时什么都不做：批量复制中途失败的那几项不该在账本里留下幽灵。
    fn copy_tag(&mut self, from: &Path, to: &Path) {
        if !to.exists() {
            return;
        }
        if let Some(color) = self.tags.get(from).copied() {
            self.tags.insert(to.to_path_buf(), color);
            let _ = config::save_tags(&self.tags);
        }
    }

    /// 撤销复制 / 解压时清掉生成路径的标签。
    fn drop_tag(&mut self, path: &Path) {
        if self.tags.remove(path).is_some() {
            let _ = config::save_tags(&self.tags);
        }
    }

    /// 是否有可撤销的 Finder 操作（菜单/快捷键据此给提示）。
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// 撤销最近一次重命名 / 移入废纸篓 / 新建文件夹。
    ///
    /// 目标已存在时不覆盖，宁可报错也不丢用户后来放进去的文件。
    pub fn undo(&mut self) -> bool {
        let Some(action) = self.undo.pop() else {
            self.error =
                Some(crate::i18n::t("没有可撤销的操作", "There's nothing to undo").to_string());
            return false;
        };

        match action {
            Undo::Renamed { from, to } => {
                if !to.exists() {
                    self.error = Some(crate::i18n::t_fmt(
                        "「{}」已经不存在，无法撤销重命名",
                        "“{}” no longer exists; can't undo the rename",
                        &[to.display().to_string()],
                    ));
                    return false;
                }
                match move_no_overwrite(&to, &from) {
                    Ok(()) => {
                        self.move_tag(&to, &from);
                        self.reload(Some(&from));
                        true
                    }
                    Err(error) => {
                        self.error = Some(format!(
                            "{}{error}",
                            crate::i18n::t("撤销重命名失败：", "Couldn't undo the rename: ")
                        ));
                        self.undo.push(Undo::Renamed { from, to });
                        false
                    }
                }
            }
            Undo::Trashed { from, to } => {
                if !to.exists() {
                    self.error = Some(crate::i18n::t_fmt(
                        "废纸篓里的「{}」已经不在了",
                        "“{}” is no longer in the Trash",
                        &[to.display().to_string()],
                    ));
                    return false;
                }
                match move_no_overwrite(&to, &from) {
                    Ok(()) => {
                        // 文件已经回去了，原位置账本也要清掉，免得同名文件下次误用。
                        if let Some(name) = to.file_name() {
                            let _ = config::take_trash_origin(&name.to_string_lossy());
                        }
                        self.move_tag(&to, &from);
                        self.reload(Some(&from));
                        true
                    }
                    Err(error) => {
                        self.error = Some(format!(
                            "{}{error}",
                            crate::i18n::t(
                                "撤销「移到废纸篓」失败：",
                                "Couldn't undo the move to Trash: "
                            )
                        ));
                        self.undo.push(Undo::Trashed { from, to });
                        false
                    }
                }
            }
            Undo::CreatedFolder(path) => match std::fs::remove_dir(&path) {
                Ok(()) => {
                    self.reload(None);
                    true
                }
                Err(error) => {
                    self.error = Some(format!(
                        "{}{error}",
                        crate::i18n::t(
                            "撤销新建文件夹失败（可能已有内容）：",
                            "Couldn't undo the new folder (it may not be empty): "
                        )
                    ));
                    self.undo.push(Undo::CreatedFolder(path));
                    false
                }
            },
            Undo::Created(path) => {
                if !path.exists() {
                    self.error = Some(crate::i18n::t_fmt(
                        "「{}」已经不存在，无法撤销",
                        "“{}” no longer exists; can't undo",
                        &[path.display().to_string()],
                    ));
                    return false;
                }
                // 窗口正在这个目录里：删掉它等于把用户脚下的地板抽走
                if path == self.cwd || self.cwd.starts_with(&path) {
                    self.error = Some(crate::i18n::t_fmt(
                        "窗口正在「{}」里，先离开再撤销",
                        "This window is inside “{}”; leave it before undoing",
                        &[path.display().to_string()],
                    ));
                    self.undo.push(Undo::Created(path));
                    return false;
                }

                let removed = if path.is_dir() {
                    std::fs::remove_dir_all(&path)
                } else {
                    std::fs::remove_file(&path)
                };
                match removed {
                    Ok(()) => {
                        self.drop_tag(&path);
                        self.reload(None);
                        true
                    }
                    Err(error) => {
                        self.error = Some(format!(
                            "{}{error}",
                            crate::i18n::t(
                                "撤销复制 / 解压失败（可能已被修改）：",
                                "Couldn't undo the copy / extraction (it may have changed): "
                            )
                        ));
                        self.undo.push(Undo::Created(path));
                        false
                    }
                }
            }
        }
    }

    fn push_undo(&mut self, action: Undo) {
        self.undo.push(action);
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
    }

    /// 替换粘贴时，把挡路的旧项搬进废纸篓（可撤销），再让新内容落位。
    fn move_existing_to_trash(&mut self, target: &Path) -> Result<(), String> {
        let trash = config::trash_dir();
        config::ensure_dir(&trash).map_err(|error| {
            format!(
                "{}{error}",
                crate::i18n::t("准备废纸篓失败：", "Couldn't prepare the Trash: ")
            )
        })?;
        let name = target
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| crate::i18n::t("未命名", "Untitled").to_string());
        let dest = trash.join(config::unique_name(&trash, &name, None));

        let result = std::fs::rename(target, &dest).or_else(|_| {
            copy_path(target, &dest)?;
            if target.is_dir() {
                std::fs::remove_dir_all(target)
            } else {
                std::fs::remove_file(target)
            }
        });
        result.map_err(|error| {
            format!(
                "{}{error}",
                crate::i18n::t("替换失败：", "Couldn't replace: ")
            )
        })?;

        config::remember_trash_origin(&dest, target);
        self.push_undo(Undo::Trashed {
            from: target.to_path_buf(),
            to: dest,
        });
        Ok(())
    }

    /// 把 `source` 目录**并进** `target`（macOS 的「替换」对文件夹其实是合并）。
    ///
    /// 规则和 Finder 一致：目标里没有的项直接搬进去；同名的文件替换（旧的进
    /// 废纸篓、可撤销）；同名目录继续往下并，而不是整棵换掉——这就是以前
    /// 「整个目录先扔废纸篓再放新的」会把用户自己放进去的文件一起带走的那条路。
    ///
    /// 出错就停在那一步：已经并进去的留着（和 Finder 中途报错的表现一样），
    /// 调用方负责把第一个错误报给用户。
    fn merge_dir_into(&mut self, source: &Path, target: &Path, cut: bool) -> Result<(), String> {
        let entries = std::fs::read_dir(source).map_err(|error| {
            format!(
                "{}{error}",
                crate::i18n::t("读取文件夹失败：", "Couldn't read the folder: ")
            )
        })?;

        for entry in entries {
            let entry = entry.map_err(|error| {
                format!(
                    "{}{error}",
                    crate::i18n::t("读取文件夹失败：", "Couldn't read the folder: ")
                )
            })?;
            let from = entry.path();
            let to = target.join(entry.file_name());

            if to.exists() {
                if from.is_dir() && to.is_dir() {
                    self.merge_dir_into(&from, &to, cut)?;
                    // 剪切时子目录里的项已经被一个个搬走，空壳要收掉
                    if cut {
                        let _ = std::fs::remove_dir(&from);
                    }
                    continue;
                }
                // 同名的文件（或一边文件一边目录）：旧的进废纸篓，新的落位
                self.move_existing_to_trash(&to)?;
            }

            if cut {
                move_path(&from, &to).map_err(|error| {
                    format!("{}{error}", crate::i18n::t("移动失败：", "Couldn't move: "))
                })?;
                self.move_tag(&from, &to);
            } else {
                copy_path(&from, &to).map_err(|error| {
                    format!("{}{error}", crate::i18n::t("拷贝失败：", "Couldn't copy: "))
                })?;
                self.copy_tag(&from, &to);
                self.push_undo(Undo::Created(to.clone()));
            }
        }
        Ok(())
    }

    /// 单路径粘贴（老调用点 / 单测）。
    pub fn paste_file(&mut self, source: &Path, cut: bool) -> bool {
        let sources = [source.to_path_buf()];
        self.paste_files(&sources, cut)
    }

    /// `paste` 的源在文件剪贴板里；批量路径逐个落盘，最后统一刷新。
    /// 撞上同名项时先不落盘，记下这次粘贴等用户选「替换 / 保留两者」。
    pub fn paste_files(&mut self, sources: &[PathBuf], cut: bool) -> bool {
        for source in sources {
            if !source.exists() {
                continue;
            }
            if source.is_dir() && self.cwd.starts_with(source) {
                continue;
            }
            if cut && source.parent() == Some(self.cwd.as_path()) {
                continue;
            }
            let Some(name) = source.file_name() else {
                continue;
            };
            let target = self.cwd.join(name);
            // 粘回原位（源和目标就是同一个路径）：不弹窗、也不动它。
            // 「替换」会先把目标扔进废纸篓，对着自己替换等于把源删掉。
            if target == source.as_path() {
                continue;
            }
            if target.exists() {
                self.pending_replace = Some(ReplacePrompt {
                    sources: sources.to_vec(),
                    cut,
                    name: name.to_string_lossy().to_string(),
                    // 两边都是文件夹才谈得上合并；文件撞文件只有替换。
                    mergeable: target.is_dir() && source.is_dir(),
                });
                return false;
            }
        }
        self.paste_files_with(sources, cut, false)
    }

    pub fn paste_files_with(&mut self, sources: &[PathBuf], cut: bool, replace: bool) -> bool {
        let mut usable = Vec::new();
        let mut failed = false;
        for source in sources {
            if !source.exists() {
                self.error = Some(
                    crate::i18n::t(
                        "剪贴板里的文件已经不存在了",
                        "The file in the clipboard no longer exists",
                    )
                    .to_string(),
                );
                failed = true;
                continue;
            }
            if source.is_dir() && self.cwd.starts_with(source) {
                self.error = Some(
                    crate::i18n::t(
                        "不能把文件夹粘贴到它自己里面",
                        "You can't paste a folder into itself",
                    )
                    .to_string(),
                );
                failed = true;
                continue;
            }
            // 剪切回原目录等于没动；拷贝则生成「名字 2」
            if cut && source.parent() == Some(self.cwd.as_path()) {
                continue;
            }
            usable.push(source.clone());
        }

        if usable.is_empty() {
            // 全是「剪回原目录」这种无操作：算成功，让剪贴板可以清掉。
            return !failed;
        }

        // 同一批里重名也要错开：先占住已经挑好的名字，再查磁盘。
        let mut reserved = BTreeSet::new();
        let mut plan: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(usable.len());
        for source in &usable {
            let name = source
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| crate::i18n::t("未命名", "Untitled").to_string());
            let ext = source.extension().and_then(|ext| ext.to_str());
            let stem = source
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or(&name);
            let target = if replace {
                self.cwd.join(&name)
            } else {
                self.cwd
                    .join(unique_name_reserving(&self.cwd, stem, ext, &reserved))
            };
            if !replace {
                if let Some(name) = target.file_name() {
                    reserved.insert(name.to_string_lossy().to_string());
                }
            }
            plan.push((source.clone(), target));
        }

        // 源就是目标（粘回原位）：「替换」会先扔废纸篓，对自身替换等于删源，
        // 这里直接跳过。
        plan.retain(|(source, target)| source.as_path() != target.as_path());

        if plan.is_empty() {
            return !failed;
        }

        // 复制大目录可能要几十秒；桌面窗口把它交给后台线程。剪切走 rename，
        // 通常瞬间完成，留在主线程反而能保证「剪贴板是否清掉」的语义。
        if self.background && !cut && !replace {
            let ops = plan
                .iter()
                .map(|(from, to)| crate::jobs::FileOp::Copy {
                    from: from.clone(),
                    to: to.clone(),
                })
                .collect();
            if self.start_file_op(
                crate::jobs::FileOp::Batch { ops },
                crate::i18n::t("拷贝", "Copy"),
                true,
                plan.clone(),
            ) {
                return true;
            }
        }

        let mut copied = 0;
        let mut first_error = None;
        let mut last_target = None;
        for (source, target) in &plan {
            if replace && target.exists() {
                // 文件夹撞文件夹：按 macOS 的语义合并，别把整棵目录扔进废纸篓
                if source.is_dir() && target.is_dir() {
                    match self.merge_dir_into(source, target, cut) {
                        Ok(()) => {
                            if cut {
                                let _ = std::fs::remove_dir(source);
                            }
                            copied += 1;
                            last_target = Some(target.clone());
                        }
                        Err(error) => {
                            if first_error.is_none() {
                                first_error = Some(error);
                            }
                        }
                    }
                    continue;
                }
                if let Err(error) = self.move_existing_to_trash(target) {
                    self.error = Some(error);
                    continue;
                }
            }
            let result = if cut {
                move_path(source, target)
            } else {
                copy_path(source, target)
            };
            match result {
                Ok(()) => {
                    if cut {
                        self.move_tag(source, target);
                    } else {
                        self.copy_tag(source, target);
                        self.push_undo(Undo::Created(target.clone()));
                    }
                    copied += 1;
                    last_target = Some(target.clone());
                }
                Err(error) => {
                    if first_error.is_none() {
                        // 合并那条路给的是已经带上下文的 String，这里统一成同一型别
                        first_error = Some(error.to_string());
                    }
                }
            }
        }

        if let Some(error) = first_error {
            self.error = Some(crate::i18n::t_fmt(
                "{}失败：{}",
                "{} failed: {}",
                &[
                    if cut {
                        crate::i18n::t("移动", "Move").to_string()
                    } else {
                        crate::i18n::t("拷贝", "Copy").to_string()
                    },
                    error.to_string(),
                ],
            ));
        }
        if let Some(target) = &last_target {
            self.reload(Some(target));
        }
        if cut {
            copied == plan.len()
        } else {
            copied > 0
        }
    }

    /// 在当前目录里给选中的每一项做一份「名字 副本」。
    pub fn duplicate_selected(&mut self, show_hidden: bool) -> bool {
        let entries = self.selected_entries(show_hidden);
        if entries.is_empty() {
            return false;
        }

        let mut reserved = BTreeSet::new();
        let mut plan: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(entries.len());
        for entry in &entries {
            let ext = entry.path.extension().and_then(|ext| ext.to_str());
            let stem = entry
                .path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or(&entry.name);
            let target = self.cwd.join(unique_name_reserving(
                &self.cwd,
                &format!("{stem} {}", crate::i18n::t("副本", "copy")),
                ext,
                &reserved,
            ));
            if let Some(name) = target.file_name() {
                reserved.insert(name.to_string_lossy().to_string());
            }
            plan.push((entry.path.clone(), target));
        }

        if self.background {
            let ops = plan
                .iter()
                .map(|(from, to)| crate::jobs::FileOp::Copy {
                    from: from.clone(),
                    to: to.clone(),
                })
                .collect();
            if self.start_file_op(
                crate::jobs::FileOp::Batch { ops },
                crate::i18n::t("制作副本", "Duplicate"),
                true,
                plan.clone(),
            ) {
                return true;
            }
        }

        let mut made = 0;
        let mut first_error = None;
        let mut last_target = None;
        for (from, to) in &plan {
            match copy_path(from, to) {
                Ok(()) => {
                    self.copy_tag(from, to);
                    self.push_undo(Undo::Created(to.clone()));
                    made += 1;
                    last_target = Some(to.clone());
                }
                Err(error) => {
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
            }
        }
        if let Some(error) = first_error {
            self.error = Some(format!(
                "{}{error}",
                crate::i18n::t("制作副本失败：", "Couldn't duplicate: ")
            ));
        }
        if let Some(target) = &last_target {
            self.reload(Some(target));
        }
        made > 0
    }

    /// 把选中项压成 zip；没有 `zip` 时退回 `tar.gz`。
    ///
    /// 多选且都在同一目录时打成一个「归档.zip」（和 macOS 一样）；
    /// 搜索结果跨目录时按各自所在目录分别打包。
    pub fn compress_selected(&mut self, show_hidden: bool) -> bool {
        let entries = self.selected_entries(show_hidden);
        if entries.is_empty() {
            return false;
        }

        let same_parent = entries
            .iter()
            .all(|entry| entry.path.parent() == entries[0].path.parent());
        let jobs: Vec<(PathBuf, String, Vec<String>)> = if same_parent {
            let parent = entries[0]
                .path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.cwd.clone());
            let stem = if entries.len() == 1 {
                entries[0]
                    .path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or(&entries[0].name)
                    .to_string()
            } else {
                crate::i18n::t("归档", "Archive").to_string()
            };
            let children = entries
                .iter()
                .map(|entry| {
                    entry
                        .path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| entry.name.clone())
                })
                .collect();
            vec![(parent, stem, children)]
        } else {
            entries
                .iter()
                .map(|entry| {
                    let parent = entry
                        .path
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_else(|| self.cwd.clone());
                    let stem = entry
                        .path
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .unwrap_or(&entry.name)
                        .to_string();
                    let child = entry
                        .path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| entry.name.clone());
                    (parent, stem, vec![child])
                })
                .collect()
        };

        if self.background {
            let ops = jobs
                .into_iter()
                .map(|(parent, stem, children)| crate::jobs::FileOp::Compress {
                    parent,
                    stem,
                    children,
                })
                .collect();
            return self.start_file_op(
                crate::jobs::FileOp::Batch { ops },
                crate::i18n::t("压缩", "Compress"),
                true,
                Vec::new(),
            );
        }

        let mut last_target = None;
        let mut first_error = None;
        for (parent, stem, children) in &jobs {
            match compress_children(parent, stem, children) {
                Ok(target) => last_target = Some(target),
                Err(error) => {
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
            }
        }
        if let Some(error) = first_error {
            self.error = Some(error);
        }
        if let Some(target) = &last_target {
            self.reload(Some(target));
        }
        last_target.is_some()
    }

    /// 把选中的压缩包解到各自同目录下新建的文件夹。
    pub fn extract_selected(&mut self, show_hidden: bool) -> bool {
        let entries: Vec<Entry> = self
            .selected_entries(show_hidden)
            .into_iter()
            .filter(|entry| !entry.is_dir)
            .collect();
        if entries.is_empty() {
            self.error =
                Some(crate::i18n::t("只能解压文件", "Only files can be extracted").to_string());
            return false;
        }

        let mut plan: Vec<(Entry, PathBuf)> = Vec::with_capacity(entries.len());
        for entry in entries {
            let parent = entry
                .path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.cwd.clone());
            let stem = archive_stem(&entry.path);
            let dest = parent.join(config::unique_name(&parent, &stem, None));
            if let Err(error) = std::fs::create_dir_all(&dest) {
                self.error = Some(format!(
                    "{}{error}",
                    crate::i18n::t(
                        "无法创建解压目录：",
                        "Couldn't create the extraction folder: "
                    )
                ));
                // 已经建出来的目录别留下空壳
                for (_, created) in &plan {
                    let _ = std::fs::remove_dir_all(created);
                }
                return false;
            }
            plan.push((entry, dest));
        }

        if self.background {
            let ops = plan
                .iter()
                .map(|(entry, dest)| crate::jobs::FileOp::Extract {
                    archive: entry.path.clone(),
                    dest: dest.clone(),
                    zip: entry
                        .path
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip")),
                })
                .collect();
            if self.start_file_op(
                crate::jobs::FileOp::Batch { ops },
                crate::i18n::t("解压", "Extract"),
                true,
                Vec::new(),
            ) {
                return true;
            }
            for (_, dest) in &plan {
                let _ = std::fs::remove_dir_all(dest);
            }
            self.error = Some(
                crate::i18n::t(
                    "解压失败：无法启动后台线程",
                    "Extraction failed: couldn't start the background thread",
                )
                .to_string(),
            );
            return false;
        }

        let mut last_target = None;
        let mut first_error = None;
        for (entry, dest) in &plan {
            let zip = entry
                .path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"));
            let status = if zip {
                std::process::Command::new("unzip")
                    .args([
                        "-q",
                        "-o",
                        &entry.path.to_string_lossy(),
                        "-d",
                        &dest.to_string_lossy(),
                    ])
                    .status()
            } else {
                std::process::Command::new("tar")
                    .args([
                        "-xf",
                        &entry.path.to_string_lossy(),
                        "-C",
                        &dest.to_string_lossy(),
                    ])
                    .status()
            };
            match status {
                Ok(status) if status.success() => last_target = Some(dest.clone()),
                Ok(_) => {
                    let _ = std::fs::remove_dir(dest);
                    if first_error.is_none() {
                        first_error = Some(
                            crate::i18n::t(
                                "解压失败：压缩包格式不支持或文件损坏",
                                "Extraction failed: unsupported archive or corrupted file",
                            )
                            .to_string(),
                        );
                    }
                }
                Err(error) => {
                    let _ = std::fs::remove_dir(dest);
                    if first_error.is_none() {
                        first_error = Some(format!(
                            "{}{error}",
                            crate::i18n::t("解压失败：", "Extraction failed: ")
                        ));
                    }
                }
            }
        }
        if let Some(error) = first_error {
            self.error = Some(error);
        }
        if let Some(target) = &last_target {
            self.reload(Some(target));
        }
        last_target.is_some()
    }

    pub fn rename_at(&mut self, index: usize, new_name: &str, show_hidden: bool) -> bool {
        let new_name = new_name.trim();
        if new_name.is_empty() || new_name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        {
            self.error = Some(
                crate::i18n::t(
                    "名字不能为空，也不能包含斜杠等保留字符",
                    "The name can't be empty or contain slashes or other reserved characters",
                )
                .to_string(),
            );
            return false;
        }

        let Some(entry) = self.entry(index, show_hidden) else {
            return false;
        };
        let target = entry.path.with_file_name(new_name);

        if target == entry.path {
            return true;
        }
        if target.exists() {
            self.error = Some(crate::i18n::t_fmt(
                "「{}」已经存在",
                "“{}” already exists",
                &[new_name.to_string()],
            ));
            return false;
        }

        match std::fs::rename(&entry.path, &target) {
            Ok(()) => {
                self.move_tag(&entry.path, &target);
                self.push_undo(Undo::Renamed {
                    from: entry.path.clone(),
                    to: target.clone(),
                });
                self.reload(Some(&target));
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

    /// 批量重命名：模板支持 `{name}`（原名，不含扩展名）、`{n}`（序号）、
    /// `{n:2}`（补零序号）、`{ext}`（扩展名）。不含 `{ext}` 时自动保留原扩展名；
    /// 模板里一个占位符都没有就自动在末尾补序号。整批先算出目标名，重名/非法
    /// 就一个都不改，避免改到一半留下半套名字。
    pub fn batch_rename(&mut self, pattern: &str, show_hidden: bool) -> bool {
        let template = pattern.trim();
        if template.is_empty() {
            self.error =
                Some(crate::i18n::t("请输入文件名模板", "Type a name pattern").to_string());
            return false;
        }

        let entries: Vec<Entry> = self
            .shown(show_hidden)
            .iter()
            .filter(|entry| self.selection.contains(&entry.path))
            .cloned()
            .collect();
        if entries.len() < 2 {
            self.error = Some(
                crate::i18n::t(
                    "批量重命名至少需要选中两项",
                    "Select at least two items to rename in bulk",
                )
                .to_string(),
            );
            return false;
        }

        let mut plan: Vec<(PathBuf, PathBuf, String)> = Vec::with_capacity(entries.len());
        let mut seen: Vec<String> = Vec::with_capacity(entries.len());

        for (position, entry) in entries.iter().enumerate() {
            let name = batch_name_for(template, &entry.path, position + 1);

            if name.is_empty()
                || name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
                || name == "."
                || name == ".."
            {
                self.error = Some(crate::i18n::t_fmt(
                    "「{}」不能作为文件名",
                    "“{}” isn't a valid file name",
                    &[name],
                ));
                return false;
            }

            let key = name.to_lowercase();
            if seen.contains(&key) {
                self.error = Some(crate::i18n::t_fmt(
                    "有两个文件会叫「{}」",
                    "Two files would be named “{}”",
                    &[name],
                ));
                return false;
            }
            seen.push(key);

            let target = entry.path.with_file_name(&name);
            if target != entry.path {
                let same_on_disk = target.to_string_lossy().to_lowercase()
                    == entry.path.to_string_lossy().to_lowercase();
                if target.exists() && !same_on_disk {
                    self.error = Some(crate::i18n::t_fmt(
                        "「{}」已经存在",
                        "“{}” already exists",
                        &[name],
                    ));
                    return false;
                }
            }
            plan.push((entry.path.clone(), target, name));
        }

        let mut renamed = 0;
        for (from, to, name) in plan {
            if from == to {
                renamed += 1;
                continue;
            }
            match std::fs::rename(&from, &to) {
                Ok(()) => {
                    self.move_tag(&from, &to);
                    self.push_undo(Undo::Renamed { from, to });
                    renamed += 1;
                }
                Err(error) => {
                    self.error = Some(format!(
                        "{}{error}",
                        crate::i18n::t_fmt("「{}」重命名失败：", "Couldn't rename “{}”: ", &[name])
                    ));
                    break;
                }
            }
        }

        self.batch = None;
        self.reload(None);
        renamed > 0
    }

    /// 把选中的每一行搬进废纸篓
    pub fn trash_selected(&mut self, show_hidden: bool) -> bool {
        let entries = self.selected_entries(show_hidden);
        if entries.is_empty() {
            return false;
        }
        let trash = config::trash_dir();
        if self.cwd == trash {
            // 已经在废纸篓里：再“移到废纸篓”只会把文件在自己目录里改名
            return false;
        }
        let _ = config::ensure_dir(&trash);

        let mut moved = 0;
        let mut first_error = None;
        let mut index_error = None;
        for entry in entries {
            let name = config::unique_name(&trash, &entry.name, None);
            let target = trash.join(name);

            let result = std::fs::rename(&entry.path, &target).or_else(|_| {
                // 跨盘时 rename 会失败：文件退回复制 + 删除；目录不在这一步硬搬
                if entry.is_dir {
                    return Err(std::io::Error::other(crate::i18n::t(
                        "跨盘移动文件夹需要手动处理",
                        "Moving folders across disks has to be done manually",
                    )));
                }
                std::fs::copy(&entry.path, &target)?;
                std::fs::remove_file(&entry.path)
            });

            match result {
                Ok(()) => {
                    // 文件已经搬进废纸篓，索引写不进去不能反过来报「移动失败」；
                    // 但「放回原处」会失效，所以留一条能看见的提示。
                    if let Err(error) = config::remember_trash_origin(&target, &entry.path) {
                        if index_error.is_none() {
                            index_error = Some(error);
                        }
                    }
                    self.move_tag(&entry.path, &target);
                    self.push_undo(Undo::Trashed {
                        from: entry.path.clone(),
                        to: target,
                    });
                    moved += 1;
                }
                Err(error) => {
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
            }
        }

        if let Some(error) = index_error {
            self.error = Some(format!(
                "{}{error}",
                crate::i18n::t("已移到废纸篓，但", "Moved to the Trash, but ")
            ));
        } else if let Some(error) = first_error {
            self.error = Some(format!(
                "{}{error}",
                crate::i18n::t("移到废纸篓失败：", "Couldn't move it to the Trash: ")
            ));
        }
        self.reload(None);
        moved > 0
    }

    /// 把废纸篓里选中的项放回各自原来的位置。
    pub fn put_back_selected(&mut self, show_hidden: bool) -> bool {
        if self.cwd != config::trash_dir() {
            return false;
        }
        let entries = self.selected_entries(show_hidden);
        if entries.is_empty() {
            return false;
        }

        let mut restored = 0;
        let mut first_error = None;
        for entry in entries {
            let Some(origin) = config::take_trash_origin(&entry.name) else {
                if first_error.is_none() {
                    first_error = Some(crate::i18n::t_fmt(
                        "「{}」没有原位置记录（可能是从旧版本移进来的）",
                        "“{}” has no recorded original location (it may come from an older version)",
                        &[entry.name.clone()],
                    ));
                }
                continue;
            };

            let parent = origin
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| self.cwd.clone());
            if let Err(error) = config::ensure_dir(&parent) {
                let _ = config::remember_trash_origin(&entry.path, &origin);
                if first_error.is_none() {
                    first_error = Some(format!(
                        "{}{error}",
                        crate::i18n::t(
                            "原文件夹已不可用：",
                            "The original folder is unavailable: "
                        )
                    ));
                }
                continue;
            }

            // 原位置已经有同名文件时不覆盖：挑一个「名字 2」
            let target = if origin.exists() {
                let name = origin
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| entry.name.clone());
                let ext = origin.extension().and_then(|ext| ext.to_str());
                let stem = origin
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or(&name);
                parent.join(config::unique_name(&parent, stem, ext))
            } else {
                origin.clone()
            };

            let moved = std::fs::rename(&entry.path, &target).or_else(|_| {
                if entry.is_dir {
                    return Err(std::io::Error::other(crate::i18n::t(
                        "跨盘放回文件夹需要手动处理",
                        "Restoring folders across disks has to be done manually",
                    )));
                }
                std::fs::copy(&entry.path, &target)?;
                std::fs::remove_file(&entry.path)
            });

            match moved {
                Ok(()) => {
                    self.move_tag(&entry.path, &target);
                    restored += 1;
                }
                Err(error) => {
                    let _ = config::remember_trash_origin(&entry.path, &origin);
                    if first_error.is_none() {
                        first_error = Some(format!(
                            "{}{error}",
                            crate::i18n::t("放回原处失败：", "Couldn't put it back: ")
                        ));
                    }
                }
            }
        }

        if let Some(error) = first_error {
            self.error = Some(error);
        }
        if restored > 0 {
            self.reload(None);
        }
        restored > 0
    }

    pub fn empty_trash(&mut self) -> bool {
        let trash = config::trash_dir();
        if self.background {
            if let Err(error) = config::ensure_dir(&trash) {
                self.error = Some(format!(
                    "{}{error}",
                    crate::i18n::t("清倒废纸篓失败：", "Couldn't empty the Trash: ")
                ));
                return false;
            }
            let op = crate::jobs::FileOp::EmptyTrash { dir: trash.clone() };
            if self.start_file_op(
                op,
                crate::i18n::t("清倒废纸篓", "Empty Trash"),
                false,
                Vec::new(),
            ) {
                return true;
            }
        }

        match std::fs::read_dir(&trash) {
            Ok(read) => {
                for entry in read.filter_map(|entry| entry.ok()) {
                    let path = entry.path();
                    if path.file_name().is_some_and(|name| name == ".origins") {
                        continue;
                    }
                    let result = if path.is_dir() {
                        std::fs::remove_dir_all(&path)
                    } else {
                        std::fs::remove_file(&path)
                    };
                    if let Err(error) = result {
                        self.error = Some(format!(
                            "{}{error}",
                            crate::i18n::t("清倒废纸篓失败：", "Couldn't empty the Trash: ")
                        ));
                        return false;
                    }
                }
                let _ = std::fs::remove_file(config::trash_index_path());
                config::clear_trash_info();
                self.reload(None);
                true
            }
            Err(_) => {
                // 废纸篓目录不存在时，原来的「创建成功就算清空」会把
                // 权限不足吞掉；这里至少让用户看到失败。
                match config::ensure_dir(&trash) {
                    Ok(()) => {
                        self.reload(None);
                        true
                    }
                    Err(error) => {
                        self.error = Some(format!(
                            "{}{error}",
                            crate::i18n::t("清倒废纸篓失败：", "Couldn't empty the Trash: ")
                        ));
                        false
                    }
                }
            }
        }
    }

    /// 窗口标题：当前目录名
    pub fn title(&self) -> String {
        // 特殊目录（桌面/文稿/下载…）显示本地化名字，其余照真名
        if let Some(name) = display_name(&self.cwd) {
            return name.to_string();
        }

        self.cwd
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| self.cwd.display().to_string())
    }
}

/// 递归搜索：广度有限（深度 4、最多 400 条），跳过符号链接，避免从 home
/// 一路扫到 `/` 或形成环。只在查询变化时调用，不放进 `view()`。
///
/// 文件名优先；文件名不中时，对常见文本文件再查一遍内容（最多读 200 个，
/// 每个 512 KB 以内），这样「搜个函数名」也能找到文件。
fn collect_search(
    root: &Path,
    directory: &Path,
    query: &str,
    depth: usize,
    out: &mut Vec<Entry>,
    content_budget: &mut usize,
) {
    const MAX_DEPTH: usize = 4;
    const MAX_RESULTS: usize = 400;
    if depth > MAX_DEPTH || out.len() >= MAX_RESULTS {
        return;
    }

    let Ok(read) = std::fs::read_dir(directory) else {
        return;
    };
    // 单字母搜索不读正文：每个键都扫 200 个文件会把输入卡住。
    let content_search = query.chars().count() >= 2;
    for entry in read.filter_map(|entry| entry.ok()) {
        if out.len() >= MAX_RESULTS {
            return;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        let is_dir = file_type.is_dir();
        let name_matches = name.to_lowercase().contains(query);
        let content_matches =
            content_search && !is_dir && !name_matches && *content_budget > 0 && {
                *content_budget -= 1;
                file_contains(&path, query)
            };
        if name_matches || content_matches {
            let metadata = entry.metadata().ok();
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .to_string();
            out.push(Entry {
                display: relative,
                kind: kind_label(&path, is_dir),
                path: path.clone(),
                is_dir,
                size: metadata.as_ref().map(std::fs::Metadata::len).unwrap_or(0),
                modified: metadata
                    .and_then(|metadata| metadata.modified().ok())
                    .unwrap_or(SystemTime::UNIX_EPOCH),
                sort_name: name.to_lowercase(),
                name: name.clone(),
            });
        }
        if is_dir
            && depth < MAX_DEPTH
            && !matches!(
                name.as_str(),
                ".git" | "node_modules" | "target" | ".cache" | "vendor"
            )
        {
            collect_search(root, &path, query, depth + 1, out, content_budget);
        }
    }
}

/// 文本文件里是否包含查询词。只认常见源码/文档后缀，二进制一律跳过。
fn file_contains(path: &Path, query: &str) -> bool {
    const MAX_BYTES: u64 = 512 * 1024;
    const TEXT_EXTENSIONS: &[&str] = &[
        "txt", "md", "markdown", "rs", "toml", "yaml", "yml", "json", "js", "jsx", "ts", "tsx",
        "css", "html", "htm", "xml", "csv", "tsv", "sh", "bash", "zsh", "py", "go", "c", "h", "cc",
        "cpp", "hpp", "java", "kt", "rb", "php", "swift", "lua", "sql", "ini", "conf", "cfg",
        "log", "nix", "cmake",
    ];
    let Some(extension) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    if !TEXT_EXTENSIONS
        .iter()
        .any(|known| known.eq_ignore_ascii_case(extension))
    {
        return false;
    }
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return false;
    }
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    String::from_utf8_lossy(&bytes)
        .to_lowercase()
        .contains(query)
}

/// 递归搜索一个目录（深度 4、最多 400 条，正文匹配最多读 200 个文件）。
///
/// 抽成自由函数给后台线程用：`jobs` 不该拿 `&mut Model`，UI 线程也不该等它。
pub fn search_dir(cwd: &Path, query: &str) -> Vec<Entry> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    // 内容搜索最多读 200 个文件，避免在大目录里把磁盘读穿。
    let mut budget = 200usize;
    collect_search(cwd, cwd, &query, 0, &mut found, &mut budget);
    found
}

/// 读一个目录并整理成列表。
///
/// 纯函数、不碰 `self`：后台线程和同步路径共用同一份逻辑，
/// 这样「后台读回来的列表」和「本地变更后重读的列表」保证完全一样。
pub fn scan_dir(cwd: &Path) -> Result<Vec<Entry>, String> {
    let trash = config::trash_dir();
    let read = std::fs::read_dir(cwd).map_err(|error| {
        crate::i18n::t_fmt(
            "无法打开「{}」：{}",
            "Couldn't open “{}”: {}",
            &[cwd.display().to_string(), error.to_string()],
        )
    })?;

    let mut entries: Vec<Entry> = read
        .filter_map(|entry| entry.ok())
        .filter_map(|entry| {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();

            // 废纸篓的「原位置账本」是内部数据，不当作可操作文件列出来。
            // 先按名字排掉，别为一个永远不显示的条目做 stat。
            if cwd == trash && name == ".origins" {
                return None;
            }
            let metadata = entry.metadata().ok()?;
            let sort_name = name.to_lowercase();

            Some(Entry {
                kind: kind_label(&path, metadata.is_dir()),
                path,
                is_dir: metadata.is_dir(),
                size: metadata.len(),
                modified: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                display: name.clone(),
                sort_name,
                name,
            })
        })
        .collect();

    // 小写只算一次：几万项的目录里，比较器里反复分配 String 会把排序拖慢。
    entries.sort_by_cached_key(|entry| (!entry.is_dir, entry.sort_name.clone()));

    Ok(entries)
}

/// 递归拷贝：文件直接 copy，目录先建再逐个孩子拷贝。
pub(crate) fn copy_path(from: &Path, to: &Path) -> std::io::Result<()> {
    let metadata = std::fs::metadata(from)?;
    if metadata.is_dir() {
        std::fs::create_dir(to)?;
        for child in std::fs::read_dir(from)? {
            let child = child?;
            copy_path(&child.path(), &to.join(child.file_name()))?;
        }
        Ok(())
    } else {
        std::fs::copy(from, to).map(|_| ())
    }
}

/// 移动：同盘 rename；跨盘时退回复制后删源（目录也能递归处理）。
pub(crate) fn move_path(from: &Path, to: &Path) -> std::io::Result<()> {
    match std::fs::rename(from, to) {
        Ok(()) => Ok(()),
        Err(_) => {
            copy_path(from, to)?;
            if from.is_dir() {
                std::fs::remove_dir_all(from)
            } else {
                std::fs::remove_file(from)
            }
        }
    }
}

/// 批量粘贴 / 批量副本用的查名：磁盘上不存在，且这一批里还没被占用。
/// 制作替身（macOS 的 alias）：Unix 上就是符号链接，其他平台退回复制。
///
/// 返回新建的路径；同名已存在时用「名字 的替身 2」。
pub fn make_alias(path: &Path) -> Result<PathBuf, String> {
    let parent = path.parent().ok_or_else(|| {
        crate::i18n::t("这个位置不能放替身。", "Can't create an alias here.").to_string()
    })?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "item".to_string());
    let stem = crate::i18n::t_fmt("{} 的替身", "{} alias", &[name]);
    let target = parent.join(config::unique_name(parent, &stem, None));

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(path, &target).map_err(|error| {
            crate::i18n::t_fmt(
                "制作替身失败了：{}",
                "Couldn't create the alias: {}",
                &[error.to_string()],
            )
        })?;
    }
    #[cfg(not(unix))]
    {
        if path.is_dir() {
            crate::drop::copy_tree(path, &target).map_err(|error| {
                crate::i18n::t_fmt(
                    "制作替身失败了：{}",
                    "Couldn't create the alias: {}",
                    &[error.to_string()],
                )
            })?;
        } else {
            std::fs::copy(path, &target).map_err(|error| {
                crate::i18n::t_fmt(
                    "制作替身失败了：{}",
                    "Couldn't create the alias: {}",
                    &[error.to_string()],
                )
            })?;
        }
    }

    Ok(target)
}

fn unique_name_reserving(
    dir: &Path,
    stem: &str,
    ext: Option<&str>,
    reserved: &BTreeSet<String>,
) -> String {
    let join = |stem: &str, n: u32| match (n, ext) {
        (0, Some(ext)) => format!("{stem}.{ext}"),
        (0, None) => stem.to_string(),
        (_, Some(ext)) => format!("{stem} {}.{ext}", n + 1),
        (_, None) => format!("{stem} {}", n + 1),
    };

    let mut n = 0;
    loop {
        let candidate = join(stem, n);
        if !dir.join(&candidate).exists() && !reserved.contains(&candidate) {
            return candidate;
        }
        n += 1;
        if n > 999 {
            return format!("{stem} {}", chrono::Local::now().timestamp());
        }
    }
}

/// 把一个目录里的若干子项压成一个压缩包；没有 `zip` 就退回 `tar.gz`。
///
/// 返回最终生成的压缩包路径。`stem` 只是候选名，重名时自动加序号。
pub fn compress_children(
    parent: &Path,
    stem: &str,
    children: &[String],
) -> Result<PathBuf, String> {
    let zip_name = config::unique_name(parent, stem, Some("zip"));
    let zip = std::process::Command::new("zip")
        .current_dir(parent)
        .args(["-r", "-q", &zip_name])
        .args(children)
        .status();
    if zip.is_ok_and(|status| status.success()) {
        return Ok(parent.join(zip_name));
    }
    // zip 失败可能留下半截文件；删掉再走 tar，免得用户看到
    // 一个打不开的 .zip 旁边还多一个 .tar.gz。
    let _ = std::fs::remove_file(parent.join(&zip_name));

    let tar_name = config::unique_name(parent, stem, Some("tar.gz"));
    let target = parent.join(&tar_name);
    let tar = std::process::Command::new("tar")
        .args([
            "-czf",
            &target.to_string_lossy(),
            "-C",
            &parent.to_string_lossy(),
        ])
        .args(children)
        .status();
    match tar {
        Ok(status) if status.success() => Ok(target),
        Ok(_) => Err(crate::i18n::t(
            "压缩失败：zip/tar 都没有成功",
            "Compression failed: neither zip nor tar worked",
        )
        .to_string()),
        Err(error) => Err(format!(
            "{}{error}",
            crate::i18n::t("压缩失败：", "Compression failed: ")
        )),
    }
}

/// 压缩包去掉完整后缀后的名字：`a.tar.gz` → `a`，`b.zip` → `b`。
fn archive_stem(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Archive".to_string());
    let lower = name.to_lowercase();
    for suffix in [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tgz", ".zip"] {
        if lower.ends_with(suffix) {
            return name[..name.len() - suffix.len()].to_string();
        }
    }
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or(name)
}

/// 修改日期分组：0 今天 / 1 昨天 / 2 最近 7 天 / 3 更早。
/// 时钟偏差导致的「未来时间」也归到今天。
fn date_rank(modified: SystemTime) -> usize {
    let date: chrono::DateTime<chrono::Local> = modified.into();
    let days = (chrono::Local::now().date_naive() - date.date_naive()).num_days();
    match days {
        ..=0 => 0,
        1 => 1,
        2..=7 => 2,
        _ => 3,
    }
}

/// 文件种类（Finder 右列）
pub fn kind_label(path: &Path, is_dir: bool) -> &'static str {
    use crate::i18n::t;

    if is_dir {
        return t("文件夹", "Folder");
    }

    match path
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .as_deref()
    {
        Some("txt") | Some("md") | Some("log") | Some("csv") => t("文本文稿", "Text Document"),
        Some("rs") | Some("toml") | Some("json") | Some("yaml") | Some("yml") => {
            t("源代码", "Source Code")
        }
        Some("png") | Some("jpg") | Some("jpeg") | Some("bmp") | Some("gif") | Some("webp") => {
            t("图像", "Image")
        }
        Some("pdf") => t("PDF 文稿", "PDF Document"),
        Some("html") | Some("htm") => t("网页", "Web Page"),
        Some("mp3") | Some("wav") | Some("flac") => t("音频", "Audio"),
        Some("mp4") | Some("mov") | Some("mkv") => t("视频", "Movie"),
        Some("exe") | Some("msi") => t("应用程序", "Application"),
        Some("dll") => t("动态库", "Library"),
        Some("zip") | Some("7z") | Some("rar") => t("压缩包", "Archive"),
        _ => t("文稿", "Document"),
    }
}

/// 这个后缀该由哪个应用打开。
///
/// 顺序是「内置 → 办公套件 → 系统 MIME」。以前只认图片/文本/PDF，docx、
/// 压缩包、音视频双击都提示「没有关联的内置应用」——Finder 成了死胡同。
/// 现在未知后缀一律交给系统（`xdg-open`），由 `.desktop` 的 MIME 关联决定，
/// 至少有出口，也不再替用户判断「打不开」。
pub fn open_with(path: &Path) -> OpenWith {
    if path.is_dir() {
        return OpenWith::Finder;
    }

    match path
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .as_deref()
    {
        Some("png") | Some("jpg") | Some("jpeg") | Some("bmp") | Some("gif") | Some("webp")
        | Some("ico") | Some("tif") | Some("tiff") | Some("pdf") => OpenWith::Preview,
        Some("txt") | Some("md") | Some("log") | Some("csv") | Some("rs") | Some("toml")
        | Some("json") | Some("yaml") | Some("yml") | Some("conf") | Some("ini") | Some("html")
        | Some("htm") => OpenWith::Editor,
        // 办公文档交给 ElyOffice 套件；它不在时 xdg-open 仍会按 MIME 找别的
        // 办公应用（WPS / LibreOffice），不会再弹「没有关联」。
        Some("doc") | Some("docx") | Some("xls") | Some("xlsx") | Some("ppt") | Some("pptx")
        | Some("odt") | Some("ods") | Some("odp") | Some("rtf") => OpenWith::ElyOffice,
        // 压缩包、音视频、字体、未知格式：系统默认应用
        _ => OpenWith::External,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenWith {
    Finder,
    Editor,
    Preview,
    /// 内置办公套件（真实 Wayland 应用，由 Dock 那套 Spawn 拉起）
    ElyOffice,
    /// 系统 MIME 关联：`xdg-open`
    External,
}

// ─────────────────────────────────────────────────────────────────────────────
// 位置（侧栏）
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Debug)]
pub struct Place {
    pub name: String,
    pub path: PathBuf,
    pub glyph: Sym,
    /// 外接卷（`/run/media` 等）：侧栏给它一个「推出」按钮
    pub volume: bool,
}

/// 侧栏「个人收藏」：只列真实存在的目录，缺的不占位。
pub fn places() -> Vec<Place> {
    let mut out = Vec::new();
    let mut push = |name: &'static str, path: Option<PathBuf>, glyph: Sym| {
        if let Some(path) = path {
            if path.is_dir() {
                out.push(Place {
                    name: name.to_string(),
                    path,
                    glyph,
                    volume: false,
                });
            }
        }
    };

    let home = config::home();
    let t = crate::i18n::t;
    push(t("个人目录", "Home"), home.clone(), Sym::HOME);
    push(
        t("桌面", "Desktop"),
        home.as_ref().map(|h| h.join("Desktop")),
        Sym::DESKTOP,
    );
    push(
        t("文稿", "Documents"),
        home.as_ref().map(|h| h.join("Documents")),
        Sym::DOCUMENTS,
    );
    push(
        t("下载", "Downloads"),
        home.as_ref().map(|h| h.join("Downloads")),
        Sym::DOWNLOAD,
    );
    push(
        t("图片", "Pictures"),
        home.as_ref().map(|h| h.join("Pictures")),
        Sym::GRID,
    );

    out
}

/// 特殊目录的显示名。
///
/// 磁盘上永远是 `Desktop` / `Documents` 这些真名（改不动，也不该改），
/// macOS 是靠 `.localized` 文件夹让 Finder 显示成本地化名字的。这里做同一件事：
/// 列表里认识的几个特殊目录按当前语言显示，其余一律照真名——
/// 这就是「一半中文一半英文」的另一半来源，也是唯一能在不改文件系统的前提下修掉的做法。
pub fn display_name(path: &Path) -> Option<&'static str> {
    use crate::i18n::t;

    // 只看「个人目录的直接子项」，更深的地方（比如文稿里的 Downloads）不翻译。
    // 这里用 strip_prefix 而不是 `path.parent() == home`：`$HOME` 带尾斜杠、
    // 或者 home 本身是指向别处的符号链接时，parent 比较会静默失配——真机上
    // 就有一版是这么让 Templates / Videos 两个目录漏了中文的。
    let home = config::home()?;
    let rel = path.strip_prefix(&home).ok()?;
    let mut parts = rel.components();
    let name = match (parts.next(), parts.next()) {
        (Some(std::path::Component::Normal(name)), None) => name.to_string_lossy(),
        _ => return None,
    };

    let name = name.trim();
    let hit = |want: &str| name.eq_ignore_ascii_case(want);
    Some(if hit("Desktop") {
        t("桌面", "Desktop")
    } else if hit("Documents") {
        t("文稿", "Documents")
    } else if hit("Downloads") {
        t("下载", "Downloads")
    } else if hit("Pictures") {
        t("图片", "Pictures")
    } else if hit("Music") {
        t("音乐", "Music")
    } else if hit("Movies") {
        t("影片", "Movies")
    } else if hit("Public") {
        t("公共", "Public")
    } else if hit("Applications") {
        t("应用程序", "Applications")
    } else if hit("Templates") {
        t("模板", "Templates")
    } else if hit("Videos") {
        t("影片", "Videos")
    } else {
        return None;
    })
}

// ─────────────────────────────────────────────────────────────────────────────
// 视图
// ─────────────────────────────────────────────────────────────────────────────

/// 列表里显示的名字：特殊目录用本地化名，其余照磁盘真名。
fn shown_name(entry: &Entry) -> String {
    if entry.display != entry.name {
        return entry.display.clone();
    }
    display_name(&entry.path)
        .map(str::to_string)
        .unwrap_or_else(|| entry.name.clone())
}

/// 标签色小圆点（列表与图标视图共用）。
fn tag_dot<'a>(color: crate::config::TagColor) -> Element<'a, Message> {
    container(aqua_ui::gap(8.0, 8.0))
        .width(Length::Fixed(8.0))
        .height(Length::Fixed(8.0))
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(color.color())),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 4.0.into(),
            },
            ..container::Style::default()
        })
        .el()
}

fn icon_for(entry: &Entry, accent: Color, dim: Color) -> Element<'static, Message> {
    let glyph = if entry.is_dir {
        Sym::FOLDER
    } else {
        match open_with(&entry.path) {
            OpenWith::Editor => Sym::DOCUMENTS,
            OpenWith::Preview => Sym::GRID,
            _ => Sym::FOLDER,
        }
    };
    let color = if entry.is_dir { accent } else { dim };
    glyph::sym_sized(glyph, 13.0, 18.0, color)
}

/// 列表的列宽。名称列吃掉剩下的宽度，另外三列可以拖。
///
/// 默认值和 `metrics` 同级：三列加起来 282，正好是 1512 宽窗口下名称列还剩
/// 一大半的比例；拖窄了也不许低于 [`COLUMN_MIN`]，否则「修改日期」会被截成
/// 一个省略号。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColumnWidths {
    pub modified: f32,
    pub size: f32,
    pub kind: f32,
}

/// 一列最窄能拖到多少（再窄连标题都放不下）。
pub const COLUMN_MIN: f32 = 56.0;
/// 一列最宽：再宽名称列就没地方了。
pub const COLUMN_MAX: f32 = 320.0;

impl Default for ColumnWidths {
    fn default() -> Self {
        Self {
            modified: 110.0,
            size: 84.0,
            kind: 88.0,
        }
    }
}

impl ColumnWidths {
    /// 这一列能不能拖（名称列是 `Fill`，没有固定宽度）。
    pub fn get(self, sort: Sort) -> Option<f32> {
        match sort {
            Sort::Modified => Some(self.modified),
            Sort::Size => Some(self.size),
            Sort::Kind => Some(self.kind),
            _ => None,
        }
    }

    pub fn set(&mut self, sort: Sort, width: f32) {
        let width = width.clamp(COLUMN_MIN, COLUMN_MAX);
        match sort {
            Sort::Modified => self.modified = width,
            Sort::Size => self.size = width,
            Sort::Kind => self.kind = width,
            _ => {}
        }
    }
}

/// 访达窗口的「用户改过的外观」：列宽、侧栏宽、侧栏收藏。和标签色
/// （`finder-tags.json`）分开存：那个是文件属性，这个是窗口偏好。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct LayoutFile {
    #[serde(default = "default_sidebar_width")]
    sidebar: f32,
    #[serde(default = "default_column_modified")]
    modified: f32,
    #[serde(default = "default_column_size")]
    size: f32,
    #[serde(default = "default_column_kind")]
    kind: f32,
    #[serde(default)]
    favorites: Vec<String>,
}

fn default_sidebar_width() -> f32 {
    SIDEBAR
}
fn default_column_modified() -> f32 {
    110.0
}
fn default_column_size() -> f32 {
    84.0
}
fn default_column_kind() -> f32 {
    88.0
}

fn layout_file() -> PathBuf {
    config::config_dir().join("finder-layout.json")
}

fn load_layout() -> LayoutFile {
    if cfg!(test) {
        return LayoutFile {
            sidebar: default_sidebar_width(),
            modified: default_column_modified(),
            size: default_column_size(),
            kind: default_column_kind(),
            favorites: Vec::new(),
        };
    }
    std::fs::read_to_string(layout_file())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or(LayoutFile {
            sidebar: default_sidebar_width(),
            modified: default_column_modified(),
            size: default_column_size(),
            kind: default_column_kind(),
            favorites: Vec::new(),
        })
}

/// 侧栏最窄 / 最宽。再窄一列图标都放不下，再宽内容区就没了。
pub const SIDEBAR_MIN: f32 = 150.0;
pub const SIDEBAR_MAX: f32 = 340.0;

fn recents_file() -> PathBuf {
    config::config_dir().join("finder-recents.json")
}

/// 文件选择面板复用访达的「最近文件夹」；没有 XBEL 时侧栏不至于空着。
pub(crate) fn load_recents_public() -> Vec<PathBuf> {
    load_recents()
}

fn load_recents() -> Vec<PathBuf> {
    if cfg!(test) {
        return Vec::new();
    }
    let Ok(text) = std::fs::read_to_string(recents_file()) else {
        return Vec::new();
    };
    serde_json::from_str::<Vec<String>>(&text)
        .map(|paths| {
            paths
                .into_iter()
                .map(PathBuf::from)
                .filter(|path| path.is_dir())
                .take(5)
                .collect()
        })
        .unwrap_or_default()
}

fn save_recents(recents: &[PathBuf]) {
    if cfg!(test) {
        return;
    }
    let _ = config::ensure_dir(&config::config_dir());
    let paths: Vec<String> = recents
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    if let Ok(body) = serde_json::to_string_pretty(&paths) {
        let _ = std::fs::write(recents_file(), body);
    }
}

/// 拖拽抓手：按下的那一条边 / 那一页。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DragGrip {
    Column(Sort),
    Sidebar,
    Tab(usize),
    Favorite(usize),
}

/// 一次拖拽的起点。`start` 在第一次 `PointerMove` 才填——`on_press` 不带坐标。
#[derive(Debug, Clone, Copy)]
pub struct DragState {
    pub grip: DragGrip,
    pub start: Option<(f32, f32)>,
    pub base: f32,
    pub moved: bool,
    /// 标签页被拖到最后一页右边：松手要摘出来单独开窗
    pub detach: bool,
}

/// 外部拖拽停在文件夹上多久才 spring-load 进目录（macOS 约 0.6 秒）。
pub const SPRING_DELAY: std::time::Duration = std::time::Duration::from_millis(600);

/// 侧栏和内容之间的分隔条（5px 宽，指针在上面是左右箭头）。
pub fn sidebar_resizer(id: u64) -> Element<'static, Message> {
    mouse_area(aqua_ui::gap(Length::Fixed(5.0), Length::Fill))
        .on_press(Message::Finder(id, Msg::SidebarPress))
        .interaction(iced::mouse::Interaction::ResizingHorizontally)
        .el()
}

/// 侧栏的挂载快照：GVfs 服务器、`/proc/mounts` 里的网络挂载、本机/外接卷。
///
/// 这些以前都在 `Finder::view` 里现读现扫：每次点击、滚动、输入都会
/// `read_to_string("/proc/mounts")` + 扫 4 个挂载根 + 对每个网络挂载
/// `is_dir()`。本地盘上这是浪费；碰上失效的 NFS/SMB 挂载，`is_dir()` 能在
/// UI 线程里阻塞好几秒——表现就是「Finder 每次点击都卡一下」，profile 里
/// 还看不出来（时间都在 syscall）。
///
/// 现在最多每 [`MOUNT_TTL`] 重建一次，view 只读快照。
#[derive(Debug, Default)]
struct MountSnapshot {
    servers: Vec<(String, PathBuf)>,
    network: Vec<(String, PathBuf)>,
    drives: Vec<(String, PathBuf, bool)>,
}

/// 挂载快照的有效期。挂载/卸载是低频事件，5 秒的延迟用户感知不到；
/// 插上 U 盘最多 5 秒后出现在侧栏。
const MOUNT_TTL: std::time::Duration = std::time::Duration::from_secs(5);

fn mount_snapshot() -> std::sync::Arc<MountSnapshot> {
    use std::sync::{Arc, Mutex, OnceLock};

    static CACHE: OnceLock<Mutex<Option<(std::time::Instant, Arc<MountSnapshot>)>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(None));
    let mut cache = match cache.lock() {
        Ok(cache) => cache,
        Err(poisoned) => poisoned.into_inner(),
    };

    if let Some((at, snapshot)) = cache.as_ref() {
        if at.elapsed() < MOUNT_TTL {
            return snapshot.clone();
        }
    }

    // 先收集完再放锁内写回：`is_dir()` 可能慢，但同一时刻只有一个 UI 线程在问。
    let snapshot = Arc::new(MountSnapshot {
        servers: crate::connect::server_places(),
        network: network_places(),
        drives: drives(),
    });
    *cache = Some((std::time::Instant::now(), snapshot.clone()));
    snapshot
}

/// 侧栏（不含标题栏：红绿灯由 `window::traffic_bar` 拼在最上面）
pub fn sidebar<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let mut rows: Vec<Element<'a, Message>> = Vec::with_capacity(16);

    rows.push(section(app, crate::i18n::t("个人收藏", "Favourites")));
    // 用户自己钉的文件夹在前（可拖着重排 / 右键移除），系统位置在后。
    for (index, path) in model.favorites.iter().enumerate() {
        let selected = model.cwd == *path;
        rows.push(favorite_row(app, id, index, path, selected));
    }
    for place in places() {
        let selected = model.cwd == place.path;
        rows.push(place_row(app, id, place, selected));
    }

    if !model.recents.is_empty() {
        rows.push(section(app, crate::i18n::t("最近使用", "Recents")));
        for path in model.recents.iter().take(4) {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .or_else(|| display_name(path).map(str::to_string))
                .unwrap_or_else(|| path.display().to_string());
            let selected = model.cwd == *path;
            rows.push(place_row(
                app,
                id,
                Place {
                    name,
                    path: path.clone(),
                    glyph: Sym::CLOCK,
                    volume: false,
                },
                selected,
            ));
        }
    }

    rows.push(section(app, crate::i18n::t("应用程序", "Applications")));
    if let Some(dir) = apps_dir() {
        let selected = model.cwd == dir;
        rows.push(place_row(
            app,
            id,
            Place {
                name: crate::i18n::t("应用程序", "Applications").to_string(),
                path: dir,
                glyph: Sym::GRID,
                volume: false,
            },
            selected,
        ));
    }

    rows.push(section(app, crate::i18n::t("网络", "Network")));
    rows.push(
        mouse_area(
            container(
                row![
                    aqua_ui::glyph::sym_sized(
                        Sym::CLOUD,
                        14.0,
                        14.0,
                        app.aqua.palette.label_secondary,
                    ),
                    aqua_ui::gap(9.0, 0.0),
                    label(
                        crate::i18n::t("连接服务器…", "Connect to Server…"),
                        TextStyle::Body,
                        app.aqua.palette.label,
                    ),
                ]
                .align_y(Alignment::Center)
                .padding(Padding {
                    top: 4.0,
                    right: 12.0,
                    bottom: 4.0,
                    left: 18.0,
                }),
            )
            .width(Length::Fill),
        )
        .on_press(Message::ConnectOpen)
        .el(),
    );

    let mounts = mount_snapshot();
    let (servers, network) = (&mounts.servers, &mounts.network);
    for (name, path) in servers.iter().chain(network.iter()) {
        let selected = model.cwd == *path;
        rows.push(place_row(
            app,
            id,
            Place {
                name: name.clone(),
                path: path.clone(),
                glyph: Sym::CLOUD,
                volume: false,
            },
            selected,
        ));
    }
    if servers.is_empty() && network.is_empty() {
        rows.push(
            container(label(
                crate::i18n::t("没有已挂载的网络位置", "No network locations mounted"),
                TextStyle::Caption,
                app.aqua.palette.label_secondary,
            ))
            .padding(Padding {
                top: 2.0,
                right: 12.0,
                bottom: 6.0,
                left: 18.0,
            })
            .el(),
        );
    }

    rows.push(section(app, crate::i18n::t("其他", "Other")));
    let trash = config::trash_dir();
    let trash_selected = model.cwd == trash;
    rows.push(place_row(
        app,
        id,
        Place {
            name: crate::i18n::t("废纸篓", "Trash").to_string(),
            path: trash,
            glyph: Sym::TRASH,
            volume: false,
        },
        trash_selected,
    ));

    rows.push(section(app, crate::i18n::t("位置", "Locations")));
    for (name, path, volume) in &mounts.drives {
        rows.push(place_row(
            app,
            id,
            Place {
                name: name.clone(),
                path: path.clone(),
                glyph: if *volume { Sym::FOLDER } else { Sym::CLOUD },
                volume: *volume,
            },
            false,
        ));
    }

    // 标签筛选：点一行只看这个颜色，再点一次恢复全部。
    rows.push(section(app, crate::i18n::t("标签", "Tags")));
    for tag in config::TagColor::ALL {
        let selected = model.tag_filter == Some(tag);
        rows.push(tag_row(app, id, tag, selected));
    }

    column(rows).spacing(0.0).width(Length::Fill).el()
}

/// 侧栏里的一个收藏夹。拖它 = 重排，右键 = 移除。
fn favorite_row<'a>(
    app: &App,
    id: u64,
    index: usize,
    path: &Path,
    selected: bool,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| {
            display_name(path)
                .map(str::to_string)
                .unwrap_or_else(|| path.display().to_string())
        });

    let inner = row![
        glyph::sym_sized(Sym::FOLDER, 13.0, 16.0, aqua.palette.accent),
        label(name, TextStyle::Body, aqua.palette.label),
    ]
    .spacing(7.0)
    .height(Length::Fixed(24.0))
    .padding(Padding {
        top: 0.0,
        right: 10.0,
        bottom: 0.0,
        left: 8.0,
    })
    .align_y(Alignment::Center);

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
                background: selected.then(|| aqua_ui::glass::solid(aqua.palette.fill_secondary)),
                border: iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 6.0.into(),
                },
                ..container::Style::default()
            }),
    )
    .on_press(Message::Finder(id, Msg::FavoritePress(index)))
    .on_right_press(Message::Finder(id, Msg::FavoriteContext(index)))
    .el()
}

/// 侧栏「标签」行：一个色点 + 名字；选中时整行高亮。
fn tag_row<'a>(app: &App, id: u64, tag: config::TagColor, selected: bool) -> Element<'a, Message> {
    let aqua = app.aqua;
    let rgb = tag.color();
    let inner = row![
        container(aqua_ui::gap(Length::Fixed(10.0), Length::Fixed(10.0)))
            .width(Length::Fixed(10.0))
            .height(Length::Fixed(10.0))
            .style(move |_theme| container::Style {
                background: Some(Background::Color(rgb)),
                border: iced::Border {
                    radius: aqua_theme::radius::pill(10.0).into(),
                    ..iced::Border::default()
                },
                ..container::Style::default()
            }),
        label(tag.label(), TextStyle::Body, aqua.palette.label),
    ]
    .spacing(7.0)
    .height(Length::Fixed(24.0))
    .padding(Padding {
        top: 0.0,
        right: 10.0,
        bottom: 0.0,
        left: 8.0,
    })
    .align_y(Alignment::Center);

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
                background: selected.then(|| aqua_ui::glass::solid(aqua.palette.fill_secondary)),
                border: iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 6.0.into(),
                },
                ..container::Style::default()
            }),
    )
    .on_press(Message::Finder(
        id,
        Msg::TagFilter(if selected { None } else { Some(tag) }),
    ))
    .el()
}

/// 已经挂载的网络卷（`/proc/mounts` 里的 cifs / nfs / sshfs）。Windows 暂无。
fn network_places() -> Vec<(String, PathBuf)> {
    #[cfg(target_os = "windows")]
    {
        Vec::new()
    }

    #[cfg(not(target_os = "windows"))]
    {
        let Ok(text) = std::fs::read_to_string("/proc/mounts") else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for line in text.lines() {
            let mut parts = line.split_whitespace();
            let Some(_device) = parts.next() else {
                continue;
            };
            let Some(mount) = parts.next() else {
                continue;
            };
            let Some(fs) = parts.next() else {
                continue;
            };
            let is_network = matches!(fs, "cifs" | "smb3" | "nfs" | "nfs4" | "sshfs")
                || fs.starts_with("fuse.sshfs");
            if !is_network {
                continue;
            }
            // /proc/mounts 把空格写成 `\040`
            let mount = mount.replace("\\040", " ");
            let path = PathBuf::from(&mount);
            if !path.is_dir() {
                continue;
            }
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| mount.clone());
            out.push((name, path));
        }
        out
    }
}

/// 系统的「应用程序」目录（Linux 上是 .desktop 目录，Windows 上是开始菜单）。
fn apps_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .map(|root| root.join("Microsoft/Windows/Start Menu/Programs"))
            .filter(|path| path.is_dir())
    }

    #[cfg(not(target_os = "windows"))]
    {
        [
            "/usr/share/applications",
            "/Applications",
            "/usr/local/share/applications",
        ]
        .into_iter()
        .map(PathBuf::from)
        .find(|path| path.is_dir())
    }
}

/// 「位置」一栏：本机磁盘 + 外接卷。外接卷（第三项为 true）带「推出」按钮。
fn drives() -> Vec<(String, PathBuf, bool)> {
    use crate::i18n::t;

    #[cfg(target_os = "windows")]
    {
        ["C", "D", "E", "F"]
            .into_iter()
            .filter_map(|letter| {
                let path = PathBuf::from(format!("{letter}:\\"));
                path.is_dir().then_some((
                    match letter {
                        "C" => t("系统盘", "System"),
                        "D" => t("数据盘", "Data"),
                        "E" => t("工作盘", "Work"),
                        _ => t("磁盘", "Disk"),
                    }
                    .to_string(),
                    path,
                    false,
                ))
            })
            .collect()
    }

    #[cfg(not(target_os = "windows"))]
    {
        let mut out = vec![(
            t("根目录", "Macintosh HD").to_string(),
            PathBuf::from("/"),
            false,
        )];

        let user = std::env::var_os("USER")
            .or_else(|| std::env::var_os("LOGNAME"))
            .map(|user| user.to_string_lossy().into_owned())
            .unwrap_or_else(|| "aqua".to_string());
        let mut mounts = vec![
            PathBuf::from("/run/media").join(&user),
            PathBuf::from("/media").join(&user),
        ];
        mounts.push(PathBuf::from("/media"));
        mounts.push(PathBuf::from("/mnt"));
        let mut seen = std::collections::HashSet::new();
        for root in mounts {
            let Ok(read) = std::fs::read_dir(&root) else {
                continue;
            };
            for entry in read.filter_map(|entry| entry.ok()) {
                let path = entry.path();
                if path.is_dir() && seen.insert(path.clone()) {
                    out.push((entry.file_name().to_string_lossy().to_string(), path, true));
                }
            }
        }
        out
    }
}

fn section<'a>(app: &App, title: &'a str) -> Element<'a, Message> {
    container(label(
        title,
        TextStyle::Subheadline,
        app.aqua.palette.label_secondary,
    ))
    .height(Length::Fixed(22.0))
    .padding(Padding {
        top: 8.0,
        right: 12.0,
        bottom: 0.0,
        left: 16.0,
    })
    .align_y(Alignment::End)
    .width(Length::Fill)
    .el()
}

fn place_row<'a>(app: &App, id: u64, place: Place, selected: bool) -> Element<'a, Message> {
    let aqua = app.aqua;
    let accent = aqua.palette.accent;
    let Place {
        name,
        path,
        glyph,
        volume,
    } = place;

    let mut items: Vec<Element<'a, Message>> = vec![
        glyph::sym_sized(glyph, 13.0, 16.0, accent),
        label(name, TextStyle::Body, aqua.palette.label),
    ];
    if volume {
        items.push(container(Space::new().width(Length::Fill)).el());
        items.push(
            mouse_area(glyph::sym_sized(
                Sym::EJECT,
                11.0,
                14.0,
                aqua.palette.label_tertiary,
            ))
            .on_press(Message::Finder(id, Msg::Eject(path.clone())))
            .el(),
        );
    }

    let inner = row(items)
        .spacing(7.0)
        .height(Length::Fixed(24.0))
        .padding(Padding {
            top: 0.0,
            right: 10.0,
            bottom: 0.0,
            left: 8.0,
        })
        .align_y(Alignment::Center);

    let path = path;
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
                background: selected.then(|| aqua_ui::glass::solid(aqua.palette.fill_secondary)),
                border: iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 6.0.into(),
                },
                ..container::Style::default()
            }),
    )
    .on_press(Message::Finder(id, Msg::Navigate(path)))
    .el()
}

fn crumb<'a>(app: &App, id: u64, model: &'a Model) -> Element<'a, Message> {
    let aqua = app.aqua;
    let components: Vec<PathBuf> = model.cwd.ancestors().map(Path::to_path_buf).collect();
    let mut items: Vec<Element<'a, Message>> = Vec::with_capacity(components.len() * 2);

    for (index, path) in components.iter().rev().enumerate() {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string());

        if index > 0 {
            items.push(glyph::sym_sized(
                Sym::CHEVRON_RIGHT,
                8.0,
                12.0,
                aqua.palette.label_tertiary,
            ));
        }

        let target = path.clone();
        items.push(
            mouse_area(label(
                name,
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            ))
            .on_press(Message::Finder(id, Msg::Navigate(target)))
            .el(),
        );
    }

    row(items)
        .spacing(3.0)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .el()
}

/// 标签栏：活动页高亮，右侧「+」继续开新页。
/// 一个标签页的宽度（拖拽换位按它折算目标页）。
pub const TAB_W: f32 = 148.0;

fn tab_bar<'a>(app: &App, model: &Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let mut tabs: Vec<Element<'a, Message>> = Vec::with_capacity(model.tab_count() + 1);

    for index in 0..model.tab_count() {
        let active = index == model.active_tab();
        let title = model.tab_title(index);
        let close = mouse_area(label("×", TextStyle::Footnote, aqua.palette.label_tertiary))
            .on_press(Message::Finder(id, Msg::CloseTab(index)))
            .interaction(iced::mouse::Interaction::Pointer)
            .el();

        tabs.push(
            mouse_area(
                container(
                    row![
                        label(title, TextStyle::Footnote, aqua.palette.label),
                        aqua_ui::gap(4.0, 0.0),
                        close
                    ]
                    .align_y(Alignment::Center),
                )
                .width(Length::Fixed(TAB_W))
                .height(Length::Fixed(26.0))
                .padding(Padding {
                    top: 0.0,
                    right: 8.0,
                    bottom: 0.0,
                    left: 10.0,
                })
                .style(move |_theme| container::Style {
                    background: active.then(|| aqua_ui::glass::solid(aqua.palette.fill_secondary)),
                    border: iced::Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: 6.0.into(),
                    },
                    ..container::Style::default()
                }),
            )
            .on_press(Message::Finder(id, Msg::TabPress(index)))
            // 中键 = 关闭（浏览器和 macOS 访达习惯一致）；右键给三项菜单
            .on_middle_press(Message::Finder(id, Msg::CloseTab(index)))
            .on_right_press(Message::Finder(id, Msg::TabContext(index)))
            .el(),
        );
    }

    tabs.push(
        mouse_area(
            container(label("+", TextStyle::Title3, aqua.palette.label_secondary))
                .width(Length::Fixed(24.0))
                .height(Length::Fixed(24.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .on_press(Message::Finder(id, Msg::NewTab))
        .interaction(iced::mouse::Interaction::Pointer)
        .el(),
    );

    container(
        mouse_area(row(tabs).spacing(2.0).align_y(Alignment::Center))
            .on_release(Message::Finder(id, Msg::DragRelease))
            .el(),
    )
    .padding(Padding {
        top: 4.0,
        right: 10.0,
        bottom: 4.0,
        left: 10.0,
    })
    .width(Length::Fill)
    .el()
}

/// 工具栏右侧：搜索框 + 新建文件夹
/// 按模板算出一个文件的新名字（批量重命名与预览共用的唯一实现）。
fn batch_name_for(template: &str, path: &Path, index: usize) -> String {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_default();
    let ext = path
        .extension()
        .map(|ext| ext.to_string_lossy().to_string())
        .unwrap_or_default();
    let has_ext = template.contains("{ext}");
    let auto_index =
        !template.contains("{name}") && !template.contains("{n}") && !template.contains("{n:");
    let mut rendered = render_batch_pattern(template, &stem, &ext, index);
    if auto_index {
        rendered.push(' ');
        rendered.push_str(&index.to_string());
    }
    if has_ext {
        rendered.trim_end_matches('.').to_string()
    } else if ext.is_empty() {
        rendered
    } else {
        format!("{rendered}.{ext}")
    }
}

/// 展开批量重命名模板里的 `{name}` / `{ext}` / `{n}` / `{n:2}`。
fn render_batch_pattern(template: &str, stem: &str, ext: &str, index: usize) -> String {
    let mut out = String::with_capacity(template.len() + stem.len());
    let mut rest = template;

    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            // 没有配对的 `}`：原样保留，别把用户写的东西吞掉。
            out.push_str(&rest[open..]);
            return out;
        };
        let token = &after[..close];
        match token {
            "name" => out.push_str(stem),
            "ext" => out.push_str(ext),
            "n" => out.push_str(&index.to_string()),
            _ if token.starts_with("n:") => {
                let width = token[2..].trim().parse::<usize>().unwrap_or(0);
                if width > 0 {
                    out.push_str(&format!("{index:0width$}"));
                } else {
                    out.push_str(&index.to_string());
                }
            }
            _ => {
                // 不认识的占位符当普通文字
                out.push('{');
                out.push_str(token);
                out.push('}');
            }
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

pub fn toolbar<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let field = text_input(crate::i18n::t("搜索", "Search"), &model.query)
        .id(format!("finder-search-{id}"))
        .on_input(move |text| Message::Finder(id, Msg::QueryChanged(text)))
        .size(12.0)
        .padding(Padding {
            top: 5.0,
            right: 9.0,
            bottom: 5.0,
            left: 9.0,
        })
        .width(Length::Fixed(180.0))
        .style(move |_theme, _status| text_input::Style {
            background: aqua_ui::glass::solid(aqua.palette.fill_tertiary),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 6.0.into(),
            },
            placeholder: aqua.palette.label_secondary,
            value: aqua.palette.label,
            selection: aqua.palette.selection,
        });

    let plus = mouse_area(
        container(glyph::sym_sized(
            Sym::FOLDER,
            12.0,
            16.0,
            aqua.palette.label_secondary,
        ))
        .width(Length::Fixed(24.0))
        .height(Length::Fixed(24.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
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
    .on_press(Message::Finder(id, Msg::NewFolder))
    .interaction(iced::mouse::Interaction::Pointer);

    // 前往文件夹：标题栏只放一个小入口，真正的输入放在覆盖层里。
    let go = mouse_area(
        container(label(
            crate::i18n::t("前往", "Go"),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        ))
        .height(Length::Fixed(24.0))
        .padding(Padding {
            top: 0.0,
            right: 8.0,
            bottom: 0.0,
            left: 8.0,
        })
        .align_y(Alignment::Center)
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
    .on_press(Message::Finder(id, Msg::GoToStart))
    .interaction(iced::mouse::Interaction::Pointer);

    let view_button = mouse_area(
        container(
            row![
                label(model.view.label(), TextStyle::Footnote, aqua.palette.label),
                glyph::sym_sized(Sym::CHEVRON_DOWN, 8.0, 10.0, aqua.palette.label_secondary),
            ]
            .spacing(4.0)
            .align_y(Alignment::Center),
        )
        .height(Length::Fixed(24.0))
        .padding(Padding {
            top: 0.0,
            right: 8.0,
            bottom: 0.0,
            left: 8.0,
        })
        .align_y(Alignment::Center)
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
    .on_press(Message::Finder(id, Msg::SetView(model.view.cycle())))
    .interaction(iced::mouse::Interaction::Pointer);

    row![view_button, field, plus, go]
        .spacing(8.0)
        .align_y(Alignment::Center)
        .el()
}

/// 内容区（标题栏与侧栏之外的部分）
pub fn view<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let active = app.focused == id;
    // 视图只借用缓存（`Rc`），不再每帧复制整份目录 + 重排。
    let shown_shared = model.shown_shared(app.settings.show_hidden);
    let shown: &[Entry] = shown_shared.as_slice();

    // ── 上面：标签栏 + 路径 + 错误提示 ──
    let mut head: Vec<Element<'a, Message>> = Vec::with_capacity(4);
    if model.tab_count() > 1 {
        head.push(tab_bar(app, model, id));
    }
    head.push(
        container(crumb(app, id, model))
            .padding(Padding {
                top: 6.0,
                right: 12.0,
                bottom: 6.0,
                left: 12.0,
            })
            .el(),
    );

    if let Some(error) = &model.error {
        head.push(
            container(label(error.as_str(), TextStyle::Footnote, aqua.palette.red))
                .padding(Padding {
                    top: 0.0,
                    right: 12.0,
                    bottom: 6.0,
                    left: 14.0,
                })
                .width(Length::Fill)
                .el(),
        );
    }

    if model.view == View::List {
        head.push(header_row(app, id, model));
    }

    // ── 列表 / 图标网格 / 分栏 / 画廊 ──
    let body: Element<'a, Message> = match model.view {
        View::Icons => {
            // 格子大小由预设决定，列数按窗口内容宽度自动算（侧栏开着要扣掉）。
            let width = app
                .windows
                .iter()
                .find(|window| window.id == id)
                .map(|window| window.w - if app.show_sidebar { SIDEBAR } else { 0.0 })
                .unwrap_or(default_size().0 - SIDEBAR);
            grid_view(
                app,
                model,
                id,
                shown,
                active,
                model.icon_size.columns(width - 24.0),
            )
        }
        View::Columns => columns_view(app, model, id, shown, active),
        View::Gallery => gallery_view(app, model, id, shown, active),
        View::List => {
            let mut rows: Vec<Element<'a, Message>> = Vec::with_capacity(shown.len());
            if shown.is_empty() {
                rows.push(empty_hint(app, model));
            }

            for (title, entries) in Model::arrange_entries(shown, model.arrange) {
                if let Some(title) = title {
                    rows.push(group_header(app, title));
                }
                for (index, entry) in entries {
                    rows.push(file_row(app, model, id, index, entry, active));
                }
            }

            if let Some(info) = model.info.and_then(|index| shown.get(index)) {
                rows.push(
                    container(info_panel(app, model, info, id))
                        .padding(Padding {
                            top: 10.0,
                            right: 0.0,
                            bottom: 10.0,
                            left: 12.0,
                        })
                        .el(),
                );
            }

            column(rows).spacing(0.0).width(Length::Fill).el()
        }
    };

    let list = scrollable(body)
        .id(format!("finder-list-{id}"))
        .height(Length::Fill);

    // 列表 / 分栏 / 画廊的空白处点击清空选择：垫一层背景，行自己的
    // `mouse_area` 会先吃掉点击，剩下的才落到底下这层。
    let list = stack![
        mouse_area(
            container(aqua_ui::gap(Length::Fill, Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill)
        )
        .on_press(Message::Finder(id, Msg::SelectNone))
        .el(),
        list
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .el();

    let content = column![
        column(head).spacing(0.0).width(Length::Fill),
        list,
        status_bar(app, model, id, shown.len())
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .el();

    if let Some(draft) = &model.goto {
        return stack![content, goto_overlay(app, id, draft)].el();
    }
    if let Some(pattern) = &model.batch {
        let picked: Vec<(String, String)> = shown
            .iter()
            .filter(|entry| model.selection.contains(&entry.path))
            .take(6)
            .enumerate()
            .map(|(position, entry)| {
                (
                    entry.display.clone(),
                    batch_name_for(pattern, &entry.path, position + 1),
                )
            })
            .collect();
        let total = shown
            .iter()
            .filter(|entry| model.selection.contains(&entry.path))
            .count();
        return stack![
            content,
            batch_overlay(app, model, id, pattern, picked, total)
        ]
        .el();
    }
    if let Some(prompt) = &model.pending_replace {
        return stack![content, replace_overlay(app, id, prompt)].el();
    }
    content
}

/// 「前往文件夹」覆盖层：一层压暗、一个居中的输入卡。
fn goto_overlay<'a>(app: &App, id: u64, draft: &'a str) -> Element<'a, Message> {
    let aqua = app.aqua;

    let dim = container(Space::new())
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_theme| container::Style {
            background: Some(
                Color {
                    a: 0.28,
                    ..Color::BLACK
                }
                .into(),
            ),
            ..container::Style::default()
        });

    let field = text_input(
        crate::i18n::t(
            "路径，例如 ~/Documents 或 /home",
            "Path, e.g. ~/Documents or /home",
        ),
        draft,
    )
    .id(format!("finder-goto-{id}"))
    .on_input(move |text| Message::Finder(id, Msg::GoToChanged(text)))
    .on_submit(Message::Finder(id, Msg::GoToCommit))
    .size(13.0)
    .padding(Padding {
        top: 7.0,
        right: 10.0,
        bottom: 7.0,
        left: 10.0,
    })
    .width(Length::Fill)
    .style(move |_theme, _status| text_input::Style {
        background: aqua_ui::glass::solid(aqua.palette.fill_tertiary),
        border: iced::Border {
            color: aqua.palette.separator,
            width: 1.0,
            radius: 6.0.into(),
        },
        placeholder: aqua.palette.label_secondary,
        value: aqua.palette.label,
        selection: aqua.palette.selection,
    });

    let button = |text: String, primary: bool| -> Element<'a, Message> {
        let foreground = if primary {
            Color::WHITE
        } else {
            aqua.palette.label
        };
        let background = if primary {
            aqua.palette.accent
        } else {
            aqua.palette.fill_tertiary
        };
        container(label(text, TextStyle::Footnote, foreground))
            .height(Length::Fixed(26.0))
            .padding(Padding {
                top: 0.0,
                right: 14.0,
                bottom: 0.0,
                left: 14.0,
            })
            .align_y(Alignment::Center)
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(background)),
                border: iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 6.0.into(),
                },
                ..container::Style::default()
            })
            .el()
    };

    let cancel = mouse_area(button(crate::i18n::t("取消", "Cancel").to_string(), false))
        .on_press(Message::Finder(id, Msg::GoToCancel))
        .interaction(iced::mouse::Interaction::Pointer);
    let confirm = mouse_area(button(crate::i18n::t("前往", "Go").to_string(), true))
        .on_press(Message::Finder(id, Msg::GoToCommit))
        .interaction(iced::mouse::Interaction::Pointer);

    let card = container(
        column![
            label(
                crate::i18n::t("前往文件夹", "Go to Folder"),
                TextStyle::Body,
                aqua.palette.label,
            ),
            field,
            row![Space::new().width(Length::Fill), cancel, confirm]
                .spacing(8.0)
                .align_y(Alignment::Center),
        ]
        .spacing(12.0)
        .width(Length::Fill),
    )
    .width(Length::Fixed(440.0))
    .padding(Padding {
        top: 16.0,
        right: 16.0,
        bottom: 16.0,
        left: 16.0,
    })
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.content_bg)),
        border: iced::Border {
            color: aqua.palette.separator,
            width: 1.0,
            radius: 12.0.into(),
        },
        ..container::Style::default()
    });

    let center = container(card)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);

    stack![dim, center].el()
}

/// 「批量重命名」覆盖层：模板输入 + 前几项的改名预览。
fn batch_overlay<'a>(
    app: &App,
    model: &'a Model,
    id: u64,
    pattern: &'a str,
    picked: Vec<(String, String)>,
    total: usize,
) -> Element<'a, Message> {
    let aqua = app.aqua;

    let dim = container(Space::new())
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_theme| container::Style {
            background: Some(
                Color {
                    a: 0.28,
                    ..Color::BLACK
                }
                .into(),
            ),
            ..container::Style::default()
        });

    let field = text_input(
        crate::i18n::t("例如 照片-{n:2}", "e.g. Photo-{n:2}"),
        pattern,
    )
    .id(format!("finder-batch-{id}"))
    .on_input(move |text| Message::Finder(id, Msg::BatchRenameChanged(text)))
    .on_submit(Message::Finder(id, Msg::BatchRenameCommit))
    .size(13.0)
    .padding(Padding {
        top: 7.0,
        right: 10.0,
        bottom: 7.0,
        left: 10.0,
    })
    .width(Length::Fill)
    .style(move |_theme, _status| text_input::Style {
        background: aqua_ui::glass::solid(aqua.palette.fill_tertiary),
        border: iced::Border {
            color: aqua.palette.separator,
            width: 1.0,
            radius: 6.0.into(),
        },
        placeholder: aqua.palette.label_secondary,
        value: aqua.palette.label,
        selection: aqua.palette.selection,
    });

    let hint = label(
        crate::i18n::t(
            "{name} 原名 · {n} 序号 · {n:2} 补零 · {ext} 扩展名",
            "{name} original · {n} number · {n:2} padded · {ext} extension",
        ),
        TextStyle::Caption,
        aqua.palette.label_secondary,
    );

    let mut preview_rows: Vec<Element<'a, Message>> = Vec::new();
    for (display, new_name) in picked {
        preview_rows.push(
            row![
                container(label(
                    display,
                    TextStyle::Caption,
                    aqua.palette.label_secondary,
                ))
                .width(Length::FillPortion(2)),
                glyph::sym_sized(Sym::CHEVRON_RIGHT, 8.0, 10.0, aqua.palette.label_secondary),
                container(label(new_name, TextStyle::Caption, aqua.palette.label))
                    .width(Length::FillPortion(2)),
            ]
            .spacing(8.0)
            .align_y(Alignment::Center)
            .el(),
        );
    }
    if total > 6 {
        preview_rows.push(
            label(
                crate::i18n::t_fmt("…还有 {} 项", "…and {} more", &[(total - 6).to_string()]),
                TextStyle::Caption,
                aqua.palette.label_secondary,
            )
            .el(),
        );
    }

    let error_row: Element<'a, Message> = match &model.error {
        Some(error) => label(error.as_str(), TextStyle::Caption, aqua.palette.red).el(),
        None => Space::new().height(Length::Fixed(0.0)).el(),
    };

    let cancel = mouse_area(dialog_button(
        app,
        crate::i18n::t("取消", "Cancel").to_string(),
        false,
    ))
    .on_press(Message::Finder(id, Msg::BatchRenameCancel))
    .interaction(iced::mouse::Interaction::Pointer);
    let confirm = mouse_area(dialog_button(
        app,
        crate::i18n::t("重命名", "Rename").to_string(),
        true,
    ))
    .on_press(Message::Finder(id, Msg::BatchRenameCommit))
    .interaction(iced::mouse::Interaction::Pointer);

    let card = container(
        column![
            label(
                crate::i18n::t("批量重命名", "Rename Multiple Items"),
                TextStyle::Body,
                aqua.palette.label,
            ),
            field,
            hint,
            column(preview_rows).spacing(4.0).width(Length::Fill),
            error_row,
            row![Space::new().width(Length::Fill), cancel, confirm]
                .spacing(8.0)
                .align_y(Alignment::Center),
        ]
        .spacing(10.0)
        .width(Length::Fill),
    )
    .width(Length::Fixed(480.0))
    .padding(Padding {
        top: 16.0,
        right: 16.0,
        bottom: 16.0,
        left: 16.0,
    })
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.content_bg)),
        border: iced::Border {
            color: aqua.palette.separator,
            width: 1.0,
            radius: 12.0.into(),
        },
        ..container::Style::default()
    });

    let center = container(card)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);

    stack![dim, center].el()
}

/// 粘贴撞名：替换 / 保留两者 / 取消。
fn replace_overlay<'a>(app: &App, id: u64, prompt: &ReplacePrompt) -> Element<'a, Message> {
    let aqua = app.aqua;

    let dim = container(Space::new())
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_theme| container::Style {
            background: Some(
                Color {
                    a: 0.28,
                    ..Color::BLACK
                }
                .into(),
            ),
            ..container::Style::default()
        });

    let cancel = mouse_area(dialog_button(
        app,
        crate::i18n::t("取消", "Cancel").to_string(),
        false,
    ))
    .on_press(Message::Finder(id, Msg::PasteCancel))
    .interaction(iced::mouse::Interaction::Pointer);
    let keep = mouse_area(dialog_button(
        app,
        crate::i18n::t("保留两者", "Keep Both").to_string(),
        false,
    ))
    .on_press(Message::Finder(id, Msg::PasteKeepBoth))
    .interaction(iced::mouse::Interaction::Pointer);
    let replace = mouse_area(dialog_button(
        app,
        if prompt.mergeable {
            crate::i18n::t("合并", "Merge").to_string()
        } else {
            crate::i18n::t("替换", "Replace").to_string()
        },
        true,
    ))
    .on_press(Message::Finder(id, Msg::PasteReplace))
    .interaction(iced::mouse::Interaction::Pointer);

    let ask = if prompt.mergeable {
        crate::i18n::t_fmt(
            "「{}」已经在这个文件夹里。要把它和这份文件夹合并吗？同名文件会被替换，旧文件进废纸篓，其余内容保留。",
            "“{}” is already in this folder. Merge the two folders? Same-name files are replaced (the old ones go to the Trash) and everything else is kept.",
            &[prompt.name.clone()],
        )
    } else {
        crate::i18n::t_fmt(
            "「{}」已经在这个文件夹里。要替换它（旧文件会进废纸篓），还是保留两者？",
            "“{}” is already in this folder. Replace it (the old one goes to the Trash), or keep both?",
            &[prompt.name.clone()],
        )
    };

    let card = container(
        column![
            label(
                crate::i18n::t("已存在同名项", "An item with the same name exists"),
                TextStyle::Body,
                aqua.palette.label,
            ),
            label(ask, TextStyle::Footnote, aqua.palette.label_secondary),
            row![Space::new().width(Length::Fill), cancel, keep, replace]
                .spacing(8.0)
                .align_y(Alignment::Center),
        ]
        .spacing(12.0)
        .width(Length::Fill),
    )
    .width(Length::Fixed(440.0))
    .padding(Padding {
        top: 16.0,
        right: 16.0,
        bottom: 16.0,
        left: 16.0,
    })
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.content_bg)),
        border: iced::Border {
            color: aqua.palette.separator,
            width: 1.0,
            radius: 12.0.into(),
        },
        ..container::Style::default()
    });

    let center = container(card)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);

    stack![dim, center].el()
}

/// 覆盖层里的小按钮。
fn dialog_button<'a>(app: &App, text: String, primary: bool) -> Element<'a, Message> {
    let aqua = app.aqua;
    let foreground = if primary {
        Color::WHITE
    } else {
        aqua.palette.label
    };
    let background = if primary {
        aqua.palette.accent
    } else {
        aqua.palette.fill_tertiary
    };
    container(label(text, TextStyle::Footnote, foreground))
        .height(Length::Fixed(26.0))
        .padding(Padding {
            top: 0.0,
            right: 14.0,
            bottom: 0.0,
            left: 14.0,
        })
        .align_y(Alignment::Center)
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(background)),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 6.0.into(),
            },
            ..container::Style::default()
        })
        .el()
}

/// 分栏视图：左栏是当前目录，右栏是选中项的详情（图片直接预览）。
fn columns_view<'a>(
    app: &App,
    model: &Model,
    id: u64,
    shown: &[Entry],
    active: bool,
) -> Element<'a, Message> {
    let aqua = app.aqua;

    let mut rows: Vec<Element<'a, Message>> = Vec::with_capacity(shown.len());
    if shown.is_empty() {
        rows.push(empty_hint(app, model));
    }
    for (index, entry) in shown.iter().enumerate() {
        rows.push(compact_row(app, model, id, index, entry, active));
    }
    let left = container(scrollable(column(rows).spacing(0.0)).height(Length::Fill))
        .width(Length::FillPortion(3))
        .height(Length::Fill);

    let detail: Element<'a, Message> = match model.selected.and_then(|index| shown.get(index)) {
        Some(entry) => {
            let preview: Element<'a, Message> = if previewable(&entry.path) {
                picture(crate::assets::thumb_handle(&entry.path.to_string_lossy(), 800, 600))
                    .width(Length::Fill)
                    .height(Length::Fixed(190.0))
                    .content_fit(iced::ContentFit::Contain)
                    .el()
            } else {
                container(glyph::sym_sized(
                    if entry.is_dir {
                        Sym::FOLDER
                    } else {
                        Sym::DOCUMENTS
                    },
                    56.0,
                    56.0,
                    if entry.is_dir {
                        aqua.palette.accent
                    } else {
                        aqua.palette.label_secondary
                    },
                ))
                .width(Length::Fill)
                .height(Length::Fixed(120.0))
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .el()
            };

            let meta = format!(
                "{} · {}",
                entry.kind,
                if entry.is_dir {
                    crate::i18n::t("文件夹", "Folder").to_string()
                } else {
                    config::fmt_size(entry.size)
                }
            );
            column![
                preview,
                aqua_ui::gap(0.0, 10.0),
                label(entry.display.clone(), TextStyle::Title3, aqua.palette.label),
                aqua_ui::gap(0.0, 4.0),
                label(meta, TextStyle::Footnote, aqua.palette.label_secondary),
                label(
                    config::fmt_time(entry.modified),
                    TextStyle::Footnote,
                    aqua.palette.label_secondary
                ),
                aqua_ui::gap(0.0, 10.0),
                label(
                    entry.path.to_string_lossy().to_string(),
                    TextStyle::Caption,
                    aqua.palette.label_tertiary
                ),
            ]
            .spacing(2.0)
            .width(Length::Fill)
            .padding(Padding {
                top: 8.0,
                right: 4.0,
                bottom: 8.0,
                left: 4.0,
            })
            .el()
        }
        None => container(label(
            crate::i18n::t("选一项查看详情", "Select an item to see its details"),
            TextStyle::Footnote,
            aqua.palette.label_tertiary,
        ))
        .padding(12.0)
        .el(),
    };

    let right = container(scrollable(detail).height(Length::Fill))
        .width(Length::FillPortion(2))
        .height(Length::Fill)
        .padding(Padding {
            top: 0.0,
            right: 12.0,
            bottom: 0.0,
            left: 14.0,
        });

    row![
        left,
        container(aqua_ui::gap(Length::Fixed(1.0), Length::Fill))
            .width(Length::Fixed(1.0))
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.separator)),
                ..container::Style::default()
            }),
        right,
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .el()
}

/// 分栏左栏的一行：图标 + 名字 + 标签点，比列表视图窄。
fn compact_row<'a>(
    app: &App,
    model: &Model,
    id: u64,
    index: usize,
    entry: &Entry,
    active: bool,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let selected = model.selection.contains(&entry.path);

    let mut content = row![
        icon_for(entry, aqua.palette.accent, aqua.palette.label_secondary),
        aqua_ui::gap(6.0, 0.0),
        container(label(
            entry.display.clone(),
            TextStyle::Body,
            if selected {
                aqua.palette.label_on_accent
            } else {
                aqua.palette.label
            },
        ))
        .width(Length::Fill)
        .clip(true)
        .el(),
    ]
    .align_y(Alignment::Center)
    .width(Length::Fill);

    if let Some(tag) = model.tag_for(&entry.path) {
        content = content.push(tag_dot(tag));
    }

    let cell = container(content)
        .padding(Padding {
            top: 5.0,
            right: 10.0,
            bottom: 5.0,
            left: 12.0,
        })
        .width(Length::Fill)
        .style(move |_theme| container::Style {
            background: selected.then(|| aqua_ui::glass::solid(aqua.palette.selection)),
            ..container::Style::default()
        });

    let _ = active;
    mouse_area(cell)
        .on_press(Message::Finder(id, Msg::Select(index)))
        .on_double_click(Message::Finder(id, Msg::Open(index)))
        .on_right_press(Message::Finder(id, Msg::Context(index)))
        .el()
}

/// 画廊视图：上面大预览，下面一条可横向滚动的缩略图带。
fn gallery_view<'a>(
    app: &App,
    model: &Model,
    id: u64,
    shown: &[Entry],
    active: bool,
) -> Element<'a, Message> {
    let aqua = app.aqua;

    let stage: Element<'a, Message> = match model.selected.and_then(|index| shown.get(index)) {
        Some(entry) => {
            let preview: Element<'a, Message> = if previewable(&entry.path) {
                picture(crate::assets::thumb_handle(&entry.path.to_string_lossy(), 800, 600))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(iced::ContentFit::Contain)
                    .el()
            } else {
                container(glyph::sym_sized(
                    if entry.is_dir {
                        Sym::FOLDER
                    } else {
                        Sym::DOCUMENTS
                    },
                    72.0,
                    72.0,
                    aqua.palette.label_secondary,
                ))
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .el()
            };
            column![
                container(preview)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .padding(14.0),
                container(
                    column![
                        label(entry.display.clone(), TextStyle::Body, aqua.palette.label),
                        label(
                            format!(
                                "{} · {}",
                                entry.kind,
                                if entry.is_dir {
                                    crate::i18n::t("文件夹", "Folder").to_string()
                                } else {
                                    config::fmt_size(entry.size)
                                }
                            ),
                            TextStyle::Caption,
                            aqua.palette.label_secondary
                        ),
                    ]
                    .spacing(2.0)
                )
                .padding(Padding {
                    top: 0.0,
                    right: 12.0,
                    bottom: 8.0,
                    left: 12.0,
                }),
            ]
            .height(Length::Fill)
            .el()
        }
        None => container(label(
            crate::i18n::t("选一张图片", "Pick a picture"),
            TextStyle::Body,
            aqua.palette.label_tertiary,
        ))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .el(),
    };

    let mut strip: Vec<Element<'a, Message>> = Vec::new();
    let (first, end) = strip_window(
        shown.len(),
        model.strip_scroll,
        model.strip_viewport,
        // 首帧还没收到滚动消息：按这扇窗的宽度先建一屏多一点
        app.windows
            .iter()
            .find(|window| window.id == id)
            .map(|window| window.w)
            .unwrap_or(1200.0),
    );
    // 左右补空白，把没建的那几段的位置占住（宽度必须和真实条目一致，
    // 否则滚动条长度和滚动位置都会跳）。
    if first > 0 {
        strip.push(aqua_ui::gap(first as f32 * STRIP_STEP, 0.0));
    }
    // 左右各预取几格的缩略图：滚到那儿就是内存命中，不用在 UI 线程解原图。
    for index in end..(end + STRIP_PREFETCH).min(shown.len()) {
        let entry = &shown[index];
        if previewable(&entry.path) {
            crate::assets::thumb_prefetch(&entry.path.to_string_lossy(), 152, 116);
        }
    }
    for index in first.saturating_sub(STRIP_PREFETCH)..first {
        let entry = &shown[index];
        if previewable(&entry.path) {
            crate::assets::thumb_prefetch(&entry.path.to_string_lossy(), 152, 116);
        }
    }
    for index in first..end {
        let entry = &shown[index];
        let selected = model.selection.contains(&entry.path);
        let thumb: Element<'a, Message> = if previewable(&entry.path) {
            picture(crate::assets::thumb_handle(
                &entry.path.to_string_lossy(),
                152,
                116,
            ))
                .width(Length::Fixed(76.0))
                .height(Length::Fixed(58.0))
                .content_fit(iced::ContentFit::Cover)
                .el()
        } else {
            container(glyph::sym_sized(
                if entry.is_dir {
                    Sym::FOLDER
                } else {
                    Sym::DOCUMENTS
                },
                28.0,
                34.0,
                aqua.palette.label_secondary,
            ))
            .width(Length::Fixed(76.0))
            .height(Length::Fixed(58.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .el()
        };
        strip.push(
            // 右边留 STRIP_GAP：整行 `spacing(0)`，间隔算进每个格子的宽度里，
            // 补白宽度才能和格子对齐。
            container(
                mouse_area(
                    container(thumb)
                        .padding(3.0)
                        .style(move |_theme| container::Style {
                            background: selected
                                .then(|| aqua_ui::glass::solid(aqua.palette.selection)),
                            border: iced::Border {
                                color: if selected {
                                    aqua.palette.accent
                                } else {
                                    Color::TRANSPARENT
                                },
                                width: 2.0,
                                radius: 6.0.into(),
                            },
                            ..container::Style::default()
                        }),
                )
                .on_press(Message::Finder(id, Msg::Select(index)))
                .on_double_click(Message::Finder(id, Msg::Open(index)))
                .on_right_press(Message::Finder(id, Msg::Context(index)))
                .el(),
            )
            .padding(Padding {
                top: 0.0,
                right: STRIP_GAP,
                bottom: 0.0,
                left: 0.0,
            })
            .el(),
        );
    }
    if end < shown.len() {
        strip.push(aqua_ui::gap((shown.len() - end) as f32 * STRIP_STEP, 0.0));
    }

    let _ = active;
    let filmstrip = container(
        scrollable(row(strip).spacing(0.0))
            .horizontal()
            .height(Length::Fixed(70.0))
            // 只记偏移和视口宽：下一帧按它决定建哪一段（滚动事件很密，
            // 这个处理只写两个 f32，没有别的副作用）。
            .on_scroll(move |scroll| {
                Message::Finder(
                    id,
                    Msg::StripScrolled(
                        scroll.viewport.absolute_offset().x,
                        scroll.viewport.bounds.width,
                    ),
                )
            }),
    )
    .width(Length::Fill)
    .padding(Padding {
        top: 4.0,
        right: 8.0,
        bottom: 4.0,
        left: 8.0,
    })
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
        ..container::Style::default()
    });

    column![stage, filmstrip]
        .width(Length::Fill)
        .height(Length::Fill)
        .el()
}

/// 画廊胶片一格的宽度：76 缩略图 + 3×2 内边距 + 4 间隔。
const STRIP_STEP: f32 = 86.0;
/// 格子之间的间隔。
const STRIP_GAP: f32 = 4.0;
/// 视口外多建几格：快速滚动时不至于白一屏。
const STRIP_OVERSCAN: usize = 4;
/// 左右各预取几格的缩略图：滚动时后台已经解好，UI 线程不用等。
const STRIP_PREFETCH: usize = 8;

/// 画廊胶片这一帧要建哪一段（左闭右开）。
///
/// 以前把 `shown` 全部建成格子、每格都 `thumb_handle`：一个 1,000 张图的目录
/// 打开画廊就是 1,000 次同步解码。现在只建可视区 ± overscan，缩放
/// （`thumb_handle`）自然也只发生在这几格上。
///
/// 左右两段用 `gap(格数 × STRIP_STEP)` 补白，整行 `spacing(0)`，三段的宽度
/// 加起来恒等于 `n × STRIP_STEP`，滚动条长度和滚动位置都不会跳。
fn strip_window(n: usize, offset: f32, viewport: f32, fallback: f32) -> (usize, usize) {
    if n == 0 {
        return (0, 0);
    }
    // 首帧还没收到滚动消息：按窗口宽度估一屏，宁可多建几格
    let viewport = if viewport > 0.0 {
        viewport
    } else {
        fallback.max(STRIP_STEP)
    };
    let offset = offset.max(0.0).min((n as f32 - 1.0) * STRIP_STEP);
    let first = ((offset / STRIP_STEP).floor() as usize).saturating_sub(STRIP_OVERSCAN);
    let visible = (viewport / STRIP_STEP).ceil() as usize + 1;
    let end = (first + visible + STRIP_OVERSCAN * 2).min(n);
    (first, end)
}

fn previewable(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tif" | "tiff")
    )
}

fn empty_hint<'a>(app: &App, model: &Model) -> Element<'a, Message> {
    container(label(
        if model.loading {
            crate::i18n::t("正在读取…", "Loading…")
        } else if model.query.is_empty() {
            crate::i18n::t("文件夹是空的", "Folder is empty")
        } else {
            crate::i18n::t("没有匹配的项目", "No matches")
        },
        TextStyle::Body,
        app.aqua.palette.label_secondary,
    ))
    .padding(Padding {
        top: 40.0,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    })
    .width(Length::Fill)
    .align_x(Alignment::Center)
    .el()
}

/// 图标视图：格子大小由「图标大小」决定，列数按可用宽度自动排；分组时每组单独起一段。
/// 图标视图里第 `index` 格在内容坐标系里的矩形（和 `grid_view` 的
/// 12/14 内边距、6 横距、10 行距同源）。
fn grid_cell_rect(index: usize, columns: usize, size: IconSize) -> (f32, f32, f32, f32) {
    let columns = columns.max(1);
    let cell = size.cell();
    let row = index / columns;
    let column = index % columns;
    (
        12.0 + column as f32 * (cell + 6.0),
        14.0 + row as f32 * (cell + 10.0),
        cell,
        cell,
    )
}

fn rects_intersect(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)) -> bool {
    a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
}

fn grid_view<'a>(
    app: &App,
    model: &Model,
    id: u64,
    shown: &[Entry],
    active: bool,
    columns: usize,
) -> Element<'a, Message> {
    if shown.is_empty() {
        return empty_hint(app, model);
    }

    let columns = columns.max(1);
    let mut rows: Vec<Element<'a, Message>> = Vec::with_capacity(shown.len() / columns + 2);
    for (title, entries) in Model::arrange_entries(shown, model.arrange) {
        if let Some(title) = title {
            rows.push(group_header(app, title));
        }
        for chunk in entries.chunks(columns) {
            let mut cells: Vec<Element<'a, Message>> = Vec::with_capacity(chunk.len());
            for (index, entry) in chunk {
                cells.push(grid_cell(app, model, id, *index, entry, active));
            }
            rows.push(row(cells).spacing(6.0).el());
        }
    }

    model.grid_columns.set(columns);
    let content = column(rows)
        .spacing(10.0)
        .padding(Padding {
            top: 14.0,
            right: 12.0,
            bottom: 14.0,
            left: 12.0,
        })
        .width(Length::Fill)
        .height(Length::Fill)
        .el();

    // 选框画在网格内容坐标里（和 `grid_cell_rect` 同一套内边距 / 间距），
    // 跟着 scrollable 一起滚，不会和格子错位。
    let mut layers: Vec<Element<'a, Message>> = vec![content];
    if let Some((x, y, w, h)) = model.rubber_rect() {
        let (w, h) = (w.max(1.0), h.max(1.0));
        let accent = app.aqua.palette.accent;
        layers.push(offset_at(
            x,
            y,
            container(aqua_ui::gap(Length::Fixed(w), Length::Fixed(h)))
                .width(Length::Fixed(w))
                .height(Length::Fixed(h))
                .style(move |_theme| container::Style {
                    background: Some(Background::Color(Color { a: 0.12, ..accent })),
                    border: iced::Border {
                        color: accent,
                        width: 1.0,
                        radius: aqua_theme::radius::CONTROL.into(),
                    },
                    ..container::Style::default()
                })
                .el(),
        ));
    }

    mouse_area(stack(layers).width(Length::Fill).height(Length::Fill))
        .on_press(Message::Finder(
            id,
            Msg::RubberPressed(app.pick_shift || app.pick_command),
        ))
        .on_move(move |point| Message::Finder(id, Msg::RubberMove(point.x, point.y)))
        .on_release(Message::Finder(id, Msg::RubberEnd))
        .el()
}

/// 左上角绝对定位（和 `desktop_icons` 的 `at` 同构）。
fn offset_at<'a>(x: f32, y: f32, child: Element<'a, Message>) -> Element<'a, Message> {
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

/// 分组标题（种类 / 今天 / 昨天…）
fn group_header<'a>(app: &App, title: String) -> Element<'a, Message> {
    container(label(
        title,
        TextStyle::Footnote,
        app.aqua.palette.label_secondary,
    ))
    .padding(Padding {
        top: 6.0,
        right: 12.0,
        bottom: 2.0,
        left: 14.0,
    })
    .width(Length::Fill)
    .el()
}

fn grid_cell<'a>(
    app: &App,
    model: &Model,
    id: u64,
    index: usize,
    entry: &Entry,
    active: bool,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let selected = model.is_selected(&entry.path) && active;
    let cell_size = model.icon_size.cell();
    let glyph_h = model.icon_size.glyph();
    let glyph_w = (glyph_h * 0.86).round();

    let glyph = if entry.is_dir {
        glyph::sym_sized(Sym::FOLDER, glyph_w, glyph_h, aqua.palette.accent)
    } else {
        match open_with(&entry.path) {
            OpenWith::Editor => glyph::sym_sized(
                Sym::DOCUMENTS,
                glyph_w,
                glyph_h,
                aqua.palette.label_secondary,
            ),
            OpenWith::Preview => {
                glyph::sym_sized(Sym::GRID, glyph_w, glyph_h, aqua.palette.label_secondary)
            }
            _ => glyph::sym_sized(Sym::FOLDER, glyph_w, glyph_h, aqua.palette.label_secondary),
        }
    };

    let name = container(label(
        shown_name(entry),
        TextStyle::Caption,
        if selected {
            aqua.palette.label_on_accent
        } else {
            aqua.palette.label
        },
    ))
    .width(Length::Fill)
    .align_x(Alignment::Center)
    .el();

    let mut lines = column![glyph].spacing(6.0).align_x(Alignment::Center);
    if let Some(tag) = model.tag_for(&entry.path) {
        lines = lines.push(tag_dot(tag));
    }
    let cell = container(lines.push(name))
        .width(Length::Fixed(cell_size))
        .height(Length::Fixed(cell_size))
        .padding(Padding {
            top: 8.0,
            right: 4.0,
            bottom: 6.0,
            left: 4.0,
        })
        .style(move |_theme| container::Style {
            background: selected.then(|| aqua_ui::glass::solid(aqua.palette.selection)),
            border: iced::Border {
                color: if selected && active {
                    aqua.palette.focus_ring
                } else {
                    Color::TRANSPARENT
                },
                width: if selected && active {
                    metrics::FOCUS_RING
                } else {
                    0.0
                },
                radius: 8.0.into(),
            },
            ..container::Style::default()
        });

    mouse_area(cell)
        .on_press(Message::Finder(id, Msg::Select(index)))
        .on_double_click(Message::Finder(id, Msg::Open(index)))
        .on_right_press(Message::Finder(id, Msg::Context(index)))
        .el()
}

fn header_row<'a>(app: &App, id: u64, model: &Model) -> Element<'a, Message> {
    let aqua = app.aqua;

    container(
        row![
            sort_header(app, id, model, Sort::Name.label(), Sort::Name, None),
            sort_header(
                app,
                id,
                model,
                Sort::Modified.label(),
                Sort::Modified,
                Some(model.widths.modified)
            ),
            sort_header(
                app,
                id,
                model,
                Sort::Size.label(),
                Sort::Size,
                Some(model.widths.size)
            ),
            sort_header(
                app,
                id,
                model,
                Sort::Kind.label(),
                Sort::Kind,
                Some(model.widths.kind)
            ),
        ]
        .height(Length::Fixed(24.0))
        .padding(Padding {
            top: 0.0,
            right: 12.0,
            bottom: 0.0,
            left: 12.0,
        })
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
        ..container::Style::default()
    })
    .el()
}

/// 一列表头。`width = None` 是名称列（吃掉剩余宽度），其余列右侧带
/// 一条 5px 的拖拽分隔条——和 macOS 一样，指针压上去会变成左右箭头。
fn sort_header<'a>(
    app: &App,
    id: u64,
    model: &Model,
    title: &'a str,
    sort: Sort,
    width: Option<f32>,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let arrow = if model.sort == sort {
        if model.ascending { " ↑" } else { " ↓" }
    } else {
        ""
    };

    let text = label(
        format!("{title}{arrow}"),
        TextStyle::Footnote,
        if model.sort == sort {
            aqua.palette.label
        } else {
            aqua.palette.label_secondary
        },
    );

    let label_area = mouse_area(
        container(text)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::Center)
            .padding(Padding {
                top: 0.0,
                right: 6.0,
                bottom: 0.0,
                left: 6.0,
            }),
    )
    .on_press(Message::Finder(id, Msg::SortBy(sort)))
    .el();

    let Some(width) = width else {
        return container(label_area).width(Length::Fill).el();
    };

    let grip = mouse_area(aqua_ui::gap(Length::Fixed(5.0), Length::Fixed(24.0)))
        .on_press(Message::Finder(id, Msg::ColumnPress(sort)))
        .interaction(iced::mouse::Interaction::ResizingHorizontally)
        .el();

    container(
        stack![
            container(label_area)
                .width(Length::Fill)
                .height(Length::Fixed(24.0))
                .align_y(Alignment::Center),
            container(grip)
                .width(Length::Fill)
                .height(Length::Fixed(24.0))
                .align_x(Alignment::End),
        ]
        .width(Length::Fill),
    )
    .width(Length::Fixed(width))
    .el()
}

fn file_row<'a>(
    app: &App,
    model: &Model,
    id: u64,
    index: usize,
    entry: &Entry,
    active: bool,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let selected = model.is_selected(&entry.path);
    let renaming = model
        .renaming
        .as_ref()
        .filter(|rename| rename.index == index);

    let text_color = if selected && active {
        aqua.palette.label_on_accent
    } else {
        aqua.palette.label
    };
    let dim_color = if selected && active {
        aqua.palette.label_on_accent
    } else {
        aqua.palette.label_secondary
    };

    let name: Element<'a, Message> = if let Some(rename) = renaming {
        let draft = rename.draft.clone();
        text_input("", draft)
            .on_input(move |text| Message::Finder(id, Msg::RenameChanged(text)))
            .on_submit(Message::Finder(id, Msg::RenameCommit))
            .size(12.0)
            .padding(2.0)
            .id(format!("finder-rename-{id}"))
            .width(Length::Fill)
            .el()
    } else {
        let mut parts: Vec<Element<'a, Message>> = Vec::with_capacity(3);
        if let Some(tag) = model.tag_for(&entry.path) {
            parts.push(tag_dot(tag));
        }
        parts.push(icon_for(
            entry,
            aqua.palette.accent,
            aqua.palette.label_secondary,
        ));
        parts.push(aqua_ui::label_ellipsis(
            shown_name(entry),
            TextStyle::Body,
            text_color,
        ));
        row(parts).spacing(6.0).align_y(Alignment::Center).el()
    };

    let date = label(
        config::fmt_time(entry.modified),
        TextStyle::Caption,
        dim_color,
    );
    let size = label(
        if entry.is_dir {
            "--".to_string()
        } else {
            config::fmt_size(entry.size)
        },
        TextStyle::Caption,
        dim_color,
    );
    let kind = label(entry.kind, TextStyle::Caption, dim_color);

    let content = container(
        row![
            container(name).width(Length::Fill),
            container(date).width(Length::Fixed(110.0)),
            container(size).width(Length::Fixed(84.0)),
            container(kind).width(Length::Fixed(88.0)),
        ]
        .height(Length::Fixed(26.0))
        .padding(Padding {
            top: 0.0,
            right: 4.0,
            bottom: 0.0,
            left: 6.0,
        })
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .style(move |_theme| container::Style {
        background: selected.then(|| {
            aqua_ui::glass::solid(if active {
                aqua.palette.selection
            } else {
                aqua.palette.selection_unfocused
            })
        }),
        border: iced::Border {
            color: if selected && active {
                aqua.palette.focus_ring
            } else {
                Color::TRANSPARENT
            },
            width: if selected && active {
                metrics::FOCUS_RING
            } else {
                0.0
            },
            radius: 4.0.into(),
        },
        ..container::Style::default()
    });

    mouse_area(content)
        .on_press(Message::Finder(id, Msg::Select(index)))
        .on_double_click(Message::Finder(id, Msg::Open(index)))
        .on_right_press(Message::Finder(id, Msg::Context(index)))
        // spring-loading：外部拖拽停在文件夹上 0.6 秒自动进去
        .on_enter(Message::Finder(id, Msg::SpringEnter(index)))
        .on_exit(Message::Finder(id, Msg::SpringLeave(index)))
        .el()
}

fn info_panel<'a>(app: &App, model: &Model, entry: &Entry, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let mut rows = column![
        label(shown_name(entry), TextStyle::Title3, aqua.palette.label),
        aqua_ui::gap(0.0, 6.0),
        kv(app, crate::i18n::t("种类", "Kind"), entry.kind.to_string(),),
        kv(
            app,
            crate::i18n::t("位置", "Where"),
            entry
                .path
                .parent()
                .map(|p| p.display().to_string())
                .unwrap_or_default()
        ),
        kv(
            app,
            crate::i18n::t("大小", "Size"),
            if entry.is_dir {
                "—".to_string()
            } else {
                config::fmt_size(entry.size)
            }
        ),
        kv(
            app,
            crate::i18n::t("修改时间", "Modified"),
            config::fmt_time(entry.modified),
        ),
    ]
    .spacing(3.0);

    // 共享与权限：权限位可改，属主只读。
    //
    // 行的标题用真实名字（用户名 / 组名 / `其他人`），和 macOS 的
    // 「共享与权限」一致；否则「所有者」会同时出现在 kv 与 chip 行上，
    // 两行长得像却不是一回事。属主那两行只是标签——改所有者要 root。
    if let Some(detail) = model.info_detail.as_ref() {
        rows = rows
            .push(aqua_ui::gap(0.0, 6.0))
            .push(kv(
                app,
                crate::i18n::t("权限", "Privilege"),
                format!("{}（{}）", detail.text(), detail.octal()),
            ))
            .push(aqua_ui::gap(0.0, 4.0))
            .push(label(
                crate::i18n::t("共享与权限", "Sharing & Permissions"),
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            ));
        let names = [
            (perm::Class::Owner, detail.owner.clone()),
            (perm::Class::Group, detail.group.clone()),
            (
                perm::Class::Other,
                crate::i18n::t("其他人", "Others").to_string(),
            ),
        ];
        for (class, name) in names {
            rows = rows.push(access_row(app, class, name, detail.mode, id));
        }
    }

    rows = rows.push(aqua_ui::gap(0.0, 8.0)).push(
        mouse_area(label(
            crate::i18n::t("关闭简介", "Close Info"),
            TextStyle::Body,
            aqua.palette.accent,
        ))
        .on_press(Message::Finder(id, Msg::CloseInfo))
        .el(),
    );

    container(rows)
        .padding(14.0)
        .width(Length::Fixed(320.0))
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.card_bg)),
            border: iced::Border {
                color: aqua.palette.separator,
                width: 1.0,
                radius: 10.0.into(),
            },
            ..container::Style::default()
        })
        .el()
}

/// 一行「谁 + 四档访问权限」。`name` 是真实属主名 / 组名 / 「其他人」。
fn access_row<'a>(
    app: &App,
    class: perm::Class,
    name: String,
    mode: u32,
    id: u64,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let current = perm::access_of(mode, class);

    let mut chips: Vec<Element<'a, Message>> = Vec::with_capacity(perm::Access::ALL.len() * 2);
    for access in perm::Access::ALL {
        if !chips.is_empty() {
            chips.push(aqua_ui::gap(Length::Fixed(4.0), Length::Fixed(0.0)));
        }
        let active = access == current;
        chips.push(
            mouse_area(
                container(label(
                    access.label(),
                    TextStyle::Footnote,
                    if active {
                        aqua.palette.label_on_accent
                    } else {
                        aqua.palette.label_secondary
                    },
                ))
                .padding(Padding {
                    top: 3.0,
                    right: 6.0,
                    bottom: 3.0,
                    left: 6.0,
                })
                .style(move |_theme| container::Style {
                    background: Some(aqua_ui::glass::solid(if active {
                        aqua.palette.accent
                    } else {
                        aqua.palette.card_bg
                    })),
                    border: iced::Border {
                        color: if active {
                            aqua.palette.accent
                        } else {
                            aqua.palette.separator
                        },
                        width: 1.0,
                        radius: 4.0.into(),
                    },
                    ..container::Style::default()
                }),
            )
            .on_press(Message::Finder(id, Msg::SetAccess(class, access)))
            .el(),
        );
    }

    row![
        container(label(
            name,
            TextStyle::Footnote,
            aqua.palette.label_secondary
        ))
        .width(Length::Fixed(76.0)),
        // 左对齐并占满：四档 chip 的文字宽度会随「选中项加粗」变一点，
        // 不锁左边界的话三行的 chip 会各自居中，看起来错开几像素。
        container(row(chips).spacing(0.0))
            .width(Length::Fill)
            .align_x(Alignment::Start),
    ]
    .spacing(4.0)
    .align_y(Alignment::Center)
    .el()
}

fn kv<'a>(app: &App, key: &'a str, value: String) -> Element<'a, Message> {
    let aqua = app.aqua;
    row![
        container(label(
            key,
            TextStyle::Footnote,
            aqua.palette.label_secondary
        ))
        .width(Length::Fixed(76.0)),
        label(value, TextStyle::Footnote, aqua.palette.label),
    ]
    .spacing(4.0)
    .el()
}

fn status_bar<'a>(app: &App, model: &Model, id: u64, count: usize) -> Element<'a, Message> {
    let aqua = app.aqua;
    let in_trash = model.cwd == config::trash_dir();
    let selected = model.selected_count(app.settings.show_hidden);

    let text = if model.loading {
        // 后台读盘还没回来：别显示「0 项」骗人
        crate::i18n::t("正在读取…", "Loading…").to_string()
    } else if in_trash {
        let items = std::fs::read_dir(config::trash_dir())
            .map(|read| read.count())
            .unwrap_or(0);
        crate::i18n::t_fmt("{} 项 · 废纸篓", "{} items · Trash", &[items.to_string()])
    } else if selected > 1 {
        crate::i18n::t_fmt(
            "{} 项 · 已选择 {} 项",
            "{} items · {} selected",
            &[count.to_string(), selected.to_string()],
        )
    } else {
        crate::i18n::t_fmt("{} 项", "{} items", &[count.to_string()])
    };

    let trailing: Element<'a, Message> = if in_trash {
        mouse_area(label(
            crate::i18n::t("清倒废纸篓", "Empty Trash"),
            TextStyle::Footnote,
            aqua.palette.accent,
        ))
        .on_press(Message::Finder(id, Msg::EmptyTrash))
        .el()
    } else {
        aqua_ui::gap(0.0, 0.0)
    };

    container(
        row![
            label(text, TextStyle::Footnote, aqua.palette.label_secondary),
            aqua_ui::gap(Length::Fill, Length::Shrink),
            trailing,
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
    })
    .el()
}

/// Finder 窗口的建议尺寸
pub fn default_size() -> (f32, f32) {
    (898.0, 600.0)
}

/// 撤销时把 `from` 搬回 `to`：目标已存在就报错，绝不覆盖。
/// 跨盘时 `rename` 会失败，文件退回复制 + 删除；目录不硬搬。
fn move_no_overwrite(from: &Path, to: &Path) -> std::io::Result<()> {
    if to.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            crate::i18n::t_fmt(
                "「{}」已经存在",
                "“{}” already exists",
                &[to.display().to_string()],
            ),
        ));
    }

    std::fs::rename(from, to).or_else(|_| {
        if from.is_dir() {
            return Err(std::io::Error::other(crate::i18n::t(
                "跨盘撤销文件夹需要手动处理",
                "Undoing folder operations across disks has to be done manually",
            )));
        }
        std::fs::copy(from, to)?;
        std::fs::remove_file(from)
    })
}

/// 侧栏宽度沿用设计稿
pub const SIDEBAR: f32 = metrics::SIDEBAR;

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("aqua-de-finder-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn view_switch_cycles_through_all_four_layouts() {
        let mut view = View::List;
        let order = [View::Icons, View::Columns, View::Gallery, View::List];
        for expected in order {
            view = view.cycle();
            assert_eq!(view, expected);
        }
        assert_eq!(View::Columns.label(), "分栏");
        assert_eq!(View::Gallery.label(), "画廊");
    }

    #[test]
    fn arrows_walk_the_icon_grid_by_rows_and_cells() {
        let dir = scratch("icon-arrows");
        for name in [
            "a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "f.txt", "g.txt",
        ] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let mut model = Model::new(dir.clone());
        model.view = View::Icons;
        model.grid_columns.set(3);
        model.select_only(0, true);

        // 行优先：↓ 走一整行（3 格），→ 走一格
        model.step_vertical(1, true);
        assert_eq!(model.selected, Some(3));
        model.step_horizontal(1, true);
        assert_eq!(model.selected, Some(4));
        model.step_vertical(-1, true);
        assert_eq!(model.selected, Some(1));
        model.step_horizontal(-1, true);
        assert_eq!(model.selected, Some(0));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stale_search_result_never_replaces_the_newer_query() {
        let dir = scratch("search-stale");
        std::fs::write(dir.join("budget.txt"), b"x").unwrap();
        std::fs::write(dir.join("budget-2025.txt"), b"x").unwrap();

        let mut model = Model::new(dir.clone());
        // 第一轮：搜 "budget"，后台还在跑（只出内存里的即时结果）
        model.query = "budget".into();
        model.search_token = 7;
        model.preview_search();
        assert_eq!(model.search.len(), 2);

        // 用户又敲了几个字，号换成了 8
        model.query = "budget-2".into();
        model.search_token = 8;

        // 7 号带着旧词回来：丢弃，屏幕上的即时结果不许被旧结果盖掉
        let stale = model.entries.clone();
        assert!(!model.apply_search(7, "budget", Some(stale)));
        assert_eq!(model.search.len(), 2, "过期结果不许覆盖新查询");

        // 8 号回来才生效
        let fresh: Vec<Entry> = model
            .entries
            .iter()
            .filter(|entry| entry.name.contains("budget-2"))
            .cloned()
            .collect();
        assert!(model.apply_search(8, "budget-2", Some(fresh)));
        assert_eq!(model.search.len(), 1);
        assert_eq!(model.search[0].name, "budget-2025.txt");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_search_reads_memory_only_and_ignores_case() {
        let dir = scratch("search-preview");
        std::fs::write(dir.join("Notes.TXT"), b"x").unwrap();
        std::fs::write(dir.join("photo.png"), b"x").unwrap();
        let model = Model::new(dir.clone());

        // 大小写不同也能命中：比较的是扫描时算好的小写 sort_name
        let mut preview = Model::new(dir.clone());
        preview.query = "NOTES".into();
        preview.preview_search();
        assert_eq!(preview.search.len(), 1);
        assert_eq!(preview.search[0].name, "Notes.TXT");

        // 空查询直接清空，不留旧结果
        preview.query = "   ".into();
        preview.preview_search();
        assert!(preview.search.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_filmstrip_only_builds_the_visible_slice() {
        // 空目录什么都不建
        assert_eq!(strip_window(0, 0.0, 800.0, 1200.0), (0, 0));

        // 一屏 800px ≈ 10 格，两侧各留 4 格 overscan
        let (first, end) = strip_window(1000, 0.0, 800.0, 1200.0);
        assert_eq!(first, 0);
        assert_eq!(end, 11 + STRIP_OVERSCAN * 2);

        // 滚到第 500 格：只建 496..515
        let (first, end) = strip_window(1000, 500.0 * STRIP_STEP, 800.0, 1200.0);
        assert_eq!(first, 500 - STRIP_OVERSCAN);
        assert_eq!(end, first + 11 + STRIP_OVERSCAN * 2);

        // 滚过头 / 目录很短：不越界，而且最后一段一定建出来
        assert_eq!(strip_window(30, 99999.0, 800.0, 1200.0), (25, 30));

        // 首帧没有视口信息：用窗口宽度兜底，同样是有限的一段
        let (first, end) = strip_window(10_000, 0.0, 0.0, 1200.0);
        assert_eq!(first, 0);
        assert!(end < 30, "兜底也不能把 1 万格全建出来：{end}");
    }

    #[test]
    fn list_left_goes_up_and_right_enters_a_folder() {
        let dir = scratch("list-arrows");
        let sub = dir.join("子目录");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(dir.join("z.txt"), b"x").unwrap();

        let mut model = Model::new(dir.clone());
        let index = model
            .shown(true)
            .iter()
            .position(|entry| entry.name == "子目录")
            .unwrap();
        model.select_only(index, true);
        model.step_horizontal(1, true);
        assert_eq!(model.cwd, sub, "→ 应进入文件夹");

        model.step_horizontal(-1, true);
        assert_eq!(model.cwd, dir, "← 应回到上一层");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn home_end_and_page_jump_through_the_list() {
        let dir = scratch("edges");
        for index in 0..25 {
            std::fs::write(dir.join(format!("{index:02}.txt")), b"x").unwrap();
        }
        let mut model = Model::new(dir.clone());

        model.select_edge(true, true);
        assert_eq!(model.selected, Some(24), "End 到末项");
        model.select_edge(false, true);
        assert_eq!(model.selected, Some(0), "Home 到首项");

        model.select_page(1, true);
        assert_eq!(model.selected, Some(10), "PageDown 十行");
        model.select_page(-1, true);
        assert_eq!(model.selected, Some(0));
        model.select_page(9, true);
        assert_eq!(model.selected, Some(24), "翻过头要夹在末项");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rubber_band_selects_every_cell_it_touches() {
        let dir = scratch("rubber");
        for name in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "f.txt"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let mut model = Model::new(dir.clone());
        model.view = View::Icons;
        model.grid_columns.set(3);
        model.select_only(0, true);

        let cell = model.icon_size.cell();
        model.rubber_press(false);
        let shown = model.shown(true);
        model.rubber_move(0.0, 0.0, &shown);
        model.rubber_move(12.0 + 3.0 * (cell + 6.0), 14.0 + 2.0 * cell + 10.0, &shown);
        assert_eq!(model.selection.len(), 6, "前两行六格都要选中");
        model.rubber_end();
        assert!(model.rubber_rect().is_none(), "松手后选框要消失");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn make_alias_leaves_the_original_alone() {
        let dir = scratch("alias");
        let file = dir.join("报告.txt");
        std::fs::write(&file, b"hello").unwrap();

        let alias = make_alias(&file).unwrap();
        assert!(alias.exists(), "替身要真的落在磁盘上");
        assert!(file.exists(), "原文件不能被搬走");
        assert!(
            alias
                .file_name()
                .unwrap()
                .to_string_lossy()
                .contains("替身")
        );

        #[cfg(unix)]
        assert_eq!(std::fs::read_link(&alias).unwrap(), file);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tabs_keep_independent_history_and_close_back_to_the_first() {
        let dir = scratch("tabs");
        let sub = dir.join("子目录");
        std::fs::create_dir(&sub).unwrap();

        let mut model = Model::new(dir.clone());
        model.navigate(sub.clone());
        assert_eq!(model.tab_count(), 1);

        model.new_tab();
        assert_eq!(model.tab_count(), 2, "新标签页要留在窗口里");
        model.navigate(dir.clone());
        assert_eq!(model.cwd, dir);

        model.select_tab(0);
        assert_eq!(model.cwd, sub, "切回去要恢复原来的目录");

        model.select_tab(1);
        assert_eq!(model.cwd, dir);

        assert!(model.close_tab(1), "关掉第二页后应回到第一页");
        assert_eq!(model.tab_count(), 1);
        assert_eq!(model.cwd, sub);
        assert!(!model.close_tab(0), "只剩一页时不能关，交给关窗逻辑");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_matches_file_contents_not_only_names() {
        let dir = scratch("content-search");
        std::fs::write(dir.join("周报.md"), "本周重点：重构搜索索引").unwrap();

        let mut model = Model::new(dir.clone());
        model.query = "搜索索引".to_string();
        model.refresh_search();

        let shown = model.shown(true);
        assert_eq!(shown.len(), 1, "文件名不含查询词，但正文命中");
        assert_eq!(shown[0].name, "周报.md");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loads_real_directory() {
        let dir = scratch("loads");
        std::fs::write(dir.join("笔记.txt"), b"hello").unwrap();
        std::fs::create_dir(dir.join("子目录")).unwrap();

        let model = Model::new(dir.clone());
        let shown = model.shown(true);

        assert_eq!(shown.len(), 2);
        assert!(shown[0].is_dir, "文件夹排在最前");
        assert_eq!(shown[1].name, "笔记.txt");
        assert_eq!(shown[1].size, 5);
        assert_eq!(shown[1].kind, "文本文稿");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_background_file_op_stays_visible() {
        let dir = scratch("op-failed");
        let mut model = Model::new(dir.clone());
        let token = crate::jobs::next_token();
        model.pending = Some(PendingOp {
            token,
            verb: "拷贝",
            undo: false,
            tags: Vec::new(),
        });

        assert!(!model.apply_file_op(token, Vec::new(), "拷贝", Err("磁盘已满".to_string())));
        assert_eq!(
            model.error.as_deref(),
            Some("拷贝失败：磁盘已满"),
            "后台失败必须留在红色横幅里，不能静默丢掉"
        );
        assert!(model.pending.is_none(), "失败后要恢复空闲，否则永远转圈");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn query_filters_and_rename_round_trips() {
        let dir = scratch("rename");
        std::fs::write(dir.join("alpha.txt"), b"a").unwrap();
        std::fs::write(dir.join("beta.txt"), b"b").unwrap();

        let mut model = Model::new(dir.clone());
        model.query = "alp".to_string();
        model.refresh_search();
        assert_eq!(model.shown(true).len(), 1);

        model.query.clear();
        let index = model
            .shown(true)
            .iter()
            .position(|entry| entry.name == "beta.txt")
            .unwrap();
        assert!(model.rename_at(index, "gamma.txt", true));
        assert!(dir.join("gamma.txt").exists());
        assert!(!dir.join("beta.txt").exists());

        assert!(model.can_undo());
        assert!(model.undo(), "⌘Z 要把重命名反向执行");
        assert!(dir.join("beta.txt").exists());
        assert!(!dir.join("gamma.txt").exists());
        assert!(!model.can_undo(), "撤销栈只能弹一次");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn undoing_a_new_folder_removes_it_only_when_empty() {
        let dir = scratch("undo-new-folder");
        let mut model = Model::new(dir.clone());

        let folder = model.new_folder().expect("新建文件夹要成功");
        assert!(folder.is_dir());
        assert!(model.undo());
        assert!(!folder.exists(), "空文件夹要能被撤销删掉");

        let folder = model.new_folder().unwrap();
        std::fs::write(folder.join("keep.txt"), b"x").unwrap();
        assert!(!model.undo(), "有内容时不能假装撤销成功");
        assert!(folder.exists(), "失败时文件必须还在");
        assert!(
            model
                .error
                .as_deref()
                .unwrap()
                .contains("撤销新建文件夹失败")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_refuses_to_overwrite_a_reappeared_file() {
        let dir = scratch("undo-conflict");
        std::fs::write(dir.join("old.txt"), b"old").unwrap();
        let mut model = Model::new(dir.clone());
        let index = model
            .shown(true)
            .iter()
            .position(|entry| entry.name == "old.txt")
            .unwrap();
        assert!(model.rename_at(index, "new.txt", true));

        // 用户撤销前又手动建了一个 old.txt：不能覆盖它。
        std::fs::write(dir.join("old.txt"), b"newer").unwrap();
        assert!(!model.undo());
        assert_eq!(std::fs::read(dir.join("old.txt")).unwrap(), b"newer");
        assert!(dir.join("new.txt").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 后台复制 / 解压 / 压缩成功后要能 ⌘Z：删掉生成的文件或目录。
    #[test]
    fn a_finished_background_copy_can_be_undone() {
        let dir = scratch("undo-created");
        std::fs::write(dir.join("source.txt"), b"hello").unwrap();
        let mut model = Model::new(dir.clone());

        let copied = dir.join("source 2.txt");
        std::fs::write(&copied, b"hello").unwrap();
        let token = crate::jobs::next_token();
        model.pending = Some(PendingOp {
            token,
            verb: "拷贝",
            undo: true,
            tags: Vec::new(),
        });
        assert!(model.apply_file_op(token, vec![copied.clone()], "拷贝", Ok(())));
        assert!(copied.exists());

        assert!(model.undo(), "复制完成后的第一下 ⌘Z 要删掉副本");
        assert!(!copied.exists(), "副本应当被删掉");
        assert!(dir.join("source.txt").exists(), "源文件不能被碰");

        // 解压出来的目录也一样，递归删
        let extracted = dir.join("archive");
        std::fs::create_dir_all(extracted.join("sub")).unwrap();
        std::fs::write(extracted.join("sub").join("a.txt"), b"x").unwrap();
        model.push_undo(Undo::Created(extracted.clone()));
        assert!(model.undo());
        assert!(!extracted.exists());
    }

    #[test]
    fn undo_created_refuses_to_delete_the_current_folder() {
        let dir = scratch("undo-cwd");
        let child = dir.join("child");
        std::fs::create_dir(&child).unwrap();
        let mut model = Model::new(child.clone());
        model.push_undo(Undo::Created(child.clone()));
        assert!(!model.undo(), "不能把窗口脚下的目录删掉");
        assert!(child.exists());
        assert!(model.error.as_deref().unwrap().contains("先离开再撤销"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tags_set_and_clear_on_a_file() {
        let dir = scratch("tags");
        let file = dir.join("a.txt");
        std::fs::write(&file, b"x").unwrap();
        let mut model = Model::new(dir.clone());

        assert_eq!(model.tag_for(&file), None);
        assert!(
            model
                .set_tag(&file, Some(crate::config::TagColor::Blue))
                .is_ok()
        );
        assert_eq!(model.tag_for(&file), Some(crate::config::TagColor::Blue));

        // 重命名后标签跟着走
        let index = model
            .shown(true)
            .iter()
            .position(|entry| entry.name == "a.txt")
            .unwrap();
        assert!(model.rename_at(index, "b.txt", true));
        let renamed = dir.join("b.txt");
        assert_eq!(
            model.tag_for(&renamed),
            Some(crate::config::TagColor::Blue),
            "重命名后标签要跟着文件"
        );
        assert_eq!(model.tag_for(&file), None);

        // 制作副本继承标签
        let index = model
            .shown(true)
            .iter()
            .position(|entry| entry.name == "b.txt")
            .unwrap();
        model.selected = Some(index);
        assert!(model.duplicate_selected(true));
        let copy = model.selected_path(true).expect("副本应当被选中");
        assert_eq!(
            model.tag_for(&copy),
            Some(crate::config::TagColor::Blue),
            "副本要继承源标签"
        );

        assert!(model.set_tag(&renamed, None).is_ok());
        assert_eq!(model.tag_for(&renamed), None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn emptying_the_trash_drops_its_tags() {
        let dir = scratch("tags-trash");
        let mut model = Model::new(dir.clone());
        model.tags.insert(
            config::trash_dir().join("gone.txt"),
            crate::config::TagColor::Red,
        );

        let token = crate::jobs::next_token();
        model.pending = Some(PendingOp {
            token,
            verb: "清倒废纸篓",
            undo: false,
            tags: Vec::new(),
        });
        assert!(model.apply_file_op(token, Vec::new(), "清倒废纸篓", Ok(())));
        assert!(
            !model
                .tags
                .contains_key(&config::trash_dir().join("gone.txt")),
            "清倒之后废纸篓里的标签也要清掉"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn navigation_history_moves_both_ways() {
        let dir = scratch("nav");
        let child = dir.join("child");
        std::fs::create_dir(&child).unwrap();

        let mut model = Model::new(dir.clone());
        model.navigate(child.clone());
        assert_eq!(model.cwd, child);
        model.back();
        assert_eq!(model.cwd, dir);
        model.forward();
        assert_eq!(model.cwd, child);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn paste_copy_and_cut_round_trip() {
        let dir = scratch("paste");
        let source = dir.join("a.txt");
        std::fs::write(&source, b"hello").unwrap();
        let target_dir = dir.join("target");
        std::fs::create_dir(&target_dir).unwrap();

        let mut model = Model::new(target_dir.clone());
        assert!(model.paste_file(&source, false));
        assert!(target_dir.join("a.txt").exists());
        assert!(source.exists(), "拷贝不能删源");
        assert!(!model.paste_file(&source, false), "同名时先问再落盘");
        assert!(model.pending_replace.is_some());
        model.pending_replace = None;
        assert!(model.paste_files_with(&[source.clone()], false, false));
        assert!(target_dir.join("a 2.txt").exists(), "保留两者要自动挑名字");

        let cut_source = dir.join("cut.txt");
        std::fs::write(&cut_source, b"cut").unwrap();
        assert!(model.paste_file(&cut_source, true));
        assert!(target_dir.join("cut.txt").exists());
        assert!(!cut_source.exists(), "剪切后源应消失");

        let mut origin = Model::new(dir.clone());
        let index = origin
            .shown(true)
            .iter()
            .position(|entry| entry.name == "a.txt")
            .unwrap();
        origin.select_only(index, true);
        assert!(origin.duplicate_selected(true));
        assert!(dir.join("a 副本.txt").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ⌘ 点选切换单项，⇧ 点选从锚点连成一段，⌘A 全选。
    #[test]
    fn multi_selection_toggles_and_extends_from_the_anchor() {
        let dir = scratch("multi-select");
        for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }

        let mut model = Model::new(dir.clone());
        let shown = model.shown(true);
        assert_eq!(shown.len(), 4);
        assert_eq!(model.selection.len(), 1, "打开目录默认选中第一项");

        model.select_only(0, true);
        model.toggle_select(2, true);
        assert_eq!(model.selection.len(), 2);
        assert!(model.is_selected(&dir.join("a.txt")));
        assert!(model.is_selected(&dir.join("c.txt")));
        assert_eq!(model.selected, Some(2), "最后点的那项是焦点");

        // 再 ⌘ 点一次取消，焦点回到剩下的那一项
        model.toggle_select(2, true);
        assert_eq!(model.selection.len(), 1);
        assert!(model.is_selected(&dir.join("a.txt")));
        assert!(!model.is_selected(&dir.join("c.txt")));

        // ⇧ 点选从锚点（a）连到 d
        model.select_range(3, true);
        assert_eq!(model.selection.len(), 4);
        assert_eq!(model.selected, Some(3));
        assert_eq!(model.selected_count(true), 4);

        model.clear_selection();
        assert!(model.selection.is_empty());
        assert_eq!(model.selected, None);

        model.select_all(true);
        assert_eq!(model.selected_paths(true).len(), 4);
        assert_eq!(model.selected, Some(0));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 批量「制作副本」要给每一项都生成一份，并且都能撤销。
    #[test]
    fn bulk_duplicate_copies_every_selected_item() {
        let dir = scratch("bulk-duplicate");
        std::fs::write(dir.join("one.txt"), b"1").unwrap();
        std::fs::write(dir.join("two.txt"), b"2").unwrap();

        let mut model = Model::new(dir.clone());
        model.select_all(true);
        assert_eq!(model.selection.len(), 2);
        assert!(model.duplicate_selected(true));

        assert!(dir.join("one 副本.txt").exists());
        assert!(dir.join("two 副本.txt").exists());
        assert_eq!(model.selection.len(), 1, "完成后焦点落在最后一份副本上");
        assert!(model.undo(), "批量副本可以一起撤销最后一份");
        assert!(!dir.join("two 副本.txt").exists());
        assert!(model.undo(), "再按一次撤销第一份");
        assert!(!dir.join("one 副本.txt").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 批量粘贴同一批路径时，重名要彼此错开，不能互相覆盖。
    #[test]
    fn bulk_paste_avoids_collisions_within_the_batch() {
        let dir = scratch("bulk-paste");
        let left = dir.join("left");
        let right = dir.join("right");
        let target = dir.join("target");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        std::fs::create_dir(&target).unwrap();
        std::fs::write(left.join("same.txt"), b"left").unwrap();
        std::fs::write(right.join("same.txt"), b"right").unwrap();

        let mut model = Model::new(target.clone());
        let sources = vec![left.join("same.txt"), right.join("same.txt")];
        assert!(model.paste_files(&sources, false));
        assert_eq!(std::fs::read(target.join("same.txt")).unwrap(), b"left");
        assert_eq!(
            std::fs::read(target.join("same 2.txt")).unwrap(),
            b"right",
            "同一批里的重名要自动加序号"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 图标大小预设要同时放大格子与字形，列数随宽度变化。
    #[test]
    fn icon_size_presets_scale_cells_and_columns() {
        assert!(IconSize::Small.cell() < IconSize::Medium.cell());
        assert!(IconSize::Medium.cell() < IconSize::Large.cell());
        assert!(IconSize::Small.glyph() < IconSize::Large.glyph());
        assert_eq!(IconSize::Medium.cell(), 104.0, "默认仍是原来的格子大小");
        assert_eq!(IconSize::Medium.glyph(), 44.0);

        assert_eq!(IconSize::Large.columns(0.0), 1, "再窄也至少放一格");
        let narrow = IconSize::Large.columns(200.0);
        let wide = IconSize::Large.columns(800.0);
        assert!(wide > narrow, "宽窗口要排更多列");
        assert!(wide >= 5, "800px 至少要能放下 5 个 136px 的格子");
    }

    /// 按种类分组，组内下标仍是 `shown()` 的全局下标。
    #[test]
    fn arranging_by_kind_groups_and_keeps_global_indices() {
        let dir = scratch("arrange-kind");
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        std::fs::write(dir.join("b.png"), b"y").unwrap();
        std::fs::create_dir(dir.join("sub")).unwrap();

        let model = Model::new(dir.clone());
        let shown = model.shown(true);
        let groups = Model::arrange_entries(&shown, Arrange::Kind);

        assert_eq!(groups.len(), 3, "文件夹 / 文本文稿 / 图像各一组");
        assert_eq!(groups[0].0.as_deref(), Some("文件夹"));
        assert_eq!(groups[1].0.as_deref(), Some("文本文稿"));
        assert_eq!(groups[2].0.as_deref(), Some("图像"));

        let indices: Vec<usize> = groups
            .iter()
            .flat_map(|(_, items)| items.iter().map(|(index, _)| *index))
            .collect();
        assert_eq!(
            indices,
            (0..shown.len()).collect::<Vec<_>>(),
            "分组不能打乱选择 / 右键用的全局下标"
        );

        let flat = Model::arrange_entries(&shown, Arrange::None);
        assert_eq!(flat.len(), 1);
        assert!(flat[0].0.is_none(), "不整理时不画组标题");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 按修改日期分组时今天在最前，一个月前的归「更早」。
    #[test]
    fn the_sidebar_mount_snapshot_is_shared_between_views() {
        // 侧栏每次 view 都会问一次：TTL 内必须复用同一份快照，
        // 否则就是每次点击/滚动都重新读 /proc/mounts、扫挂载根。
        let first = mount_snapshot();
        let second = mount_snapshot();
        assert!(
            std::sync::Arc::ptr_eq(&first, &second),
            "同一 TTL 内的两次 view 必须共享同一份挂载快照"
        );
    }

    #[test]
    fn arranging_by_modified_puts_today_before_older() {
        let now = SystemTime::now();
        let make = |name: &str, modified: SystemTime| Entry {
            name: name.to_string(),
            sort_name: name.to_lowercase(),
            display: name.to_string(),
            path: PathBuf::from(name),
            is_dir: false,
            size: 0,
            modified,
            kind: "文稿",
        };
        let entries = vec![
            make(
                "old.txt",
                now - std::time::Duration::from_secs(30 * 24 * 3600),
            ),
            make("today.txt", now),
        ];

        let groups = Model::arrange_entries(&entries, Arrange::Modified);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].0.as_deref(), Some("今天"));
        assert_eq!(groups[0].1[0].1.name, "today.txt");
        assert_eq!(groups[1].0.as_deref(), Some("更早"));
        assert_eq!(groups[1].1[0].1.name, "old.txt");
        assert_eq!(date_rank(now), 0);
    }

    #[test]
    fn open_with_routes_by_extension() {
        assert_eq!(open_with(Path::new("a.txt")), OpenWith::Editor);
        assert_eq!(open_with(Path::new("a.PNG")), OpenWith::Preview);
        assert_eq!(open_with(Path::new("a.docx")), OpenWith::ElyOffice);
        assert_eq!(open_with(Path::new("a.xlsx")), OpenWith::ElyOffice);
        assert_eq!(open_with(Path::new("a.pptx")), OpenWith::ElyOffice);
        // 压缩包 / 音视频 / 未知格式不再「没有关联」，统一交给系统 MIME。
        assert_eq!(open_with(Path::new("a.zip")), OpenWith::External);
        assert_eq!(open_with(Path::new("a.mp4")), OpenWith::External);
        assert_eq!(open_with(Path::new("a.exe")), OpenWith::External);
        // 真正存在的目录才当目录；单纯没后缀的文件也交给系统。
        let dir = std::env::temp_dir();
        assert_eq!(open_with(&dir), OpenWith::Finder);
        assert_eq!(open_with(Path::new("README")), OpenWith::External);
    }

    /// 个人目录的直接子项按语言显示；再深一层、或者不在 home 下的一律照真名。
    /// 这条守的是「Templates / Videos 这类发行版自带目录不能漏中文」。
    #[test]
    fn display_name_only_touches_direct_children_of_home() {
        crate::i18n::set_lang(crate::i18n::Lang::Zh);
        let home = config::home().expect("要能拿到 home");
        for (dir, zh) in [
            ("Desktop", "桌面"),
            ("Documents", "文稿"),
            ("Downloads", "下载"),
            ("Pictures", "图片"),
            ("Music", "音乐"),
            ("Movies", "影片"),
            ("Public", "公共"),
            ("Applications", "应用程序"),
            ("Templates", "模板"),
            ("Videos", "影片"),
        ] {
            assert_eq!(
                display_name(&home.join(dir)),
                Some(zh),
                "{dir} 要显示成中文"
            );
        }
        // 大小写 / 尾空格都得认（有的镜像里是 `videos`）
        assert_eq!(display_name(&home.join("templates")), Some("模板"));
        // 更深的地方不翻译：文稿里的 Downloads 还是它自己
        assert_eq!(
            display_name(&home.join("Documents").join("Downloads")),
            None
        );
        // 个人目录自己不是在翻译表里的名字
        assert_eq!(display_name(&home), None);

        crate::i18n::set_lang(crate::i18n::Lang::En);
        assert_eq!(display_name(&home.join("Templates")), Some("Templates"));
        crate::i18n::set_lang(crate::i18n::Lang::Zh);
    }

    /// 桌面窗口换目录必须「立刻返回」，列表由后台线程补上。
    #[test]
    fn background_navigation_returns_immediately_and_fills_in_later() {
        let _guard = crate::jobs::TEST_LOCK.lock().unwrap();

        let dir = scratch("async-nav");
        let child = dir.join("child");
        std::fs::create_dir(&child).unwrap();
        std::fs::write(child.join("inner.txt"), b"x").unwrap();

        let mut model = Model::new(dir.clone());
        assert!(!model.loading, "同步构造时不该有后台读盘");

        model.background = true;
        model.navigate(child.clone());

        assert!(model.loading, "navigate 应该立刻返回，把读盘留给后台");
        assert!(model.entries.is_empty(), "旧目录的内容要先清掉");
        assert_eq!(model.cwd, child);

        let mut applied = false;
        for _ in 0..300 {
            while let Some(job) = crate::jobs::try_recv() {
                if let crate::jobs::Job::DirScanned { token, result } = job {
                    applied |= model.apply_scan(token, result);
                }
            }
            if applied {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        assert!(applied, "后台结果应该 3 秒内回到模型");
        assert!(!model.loading);
        assert!(
            model
                .shown(true)
                .iter()
                .any(|entry| entry.name == "inner.txt")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 连点两次目录：先发出去的那次结果晚回来，不能盖掉后面的目录。
    #[test]
    fn a_stale_scan_result_is_ignored() {
        let dir = scratch("stale");
        std::fs::write(dir.join("a.txt"), b"a").unwrap();

        let mut model = Model::new(dir.clone());
        let stale = model.token;
        model.refresh(); // 领了一个新号
        assert_ne!(stale, model.token);

        assert!(!model.apply_scan(stale, Ok(Vec::new())), "旧号必须被丢掉");
        assert!(!model.entries.is_empty(), "旧结果不能清空当前列表");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn go_to_opens_a_folder_and_reveals_a_file() {
        let dir = scratch("goto");
        let sub = dir.join("Child");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(dir.join("note.txt"), b"x").unwrap();

        let mut model = Model::new(dir.clone());
        assert!(model.go_to(sub.to_str().unwrap(), true));
        assert_eq!(model.cwd, sub);
        assert!(model.goto.is_none());

        let file = dir.join("note.txt");
        assert!(model.go_to(file.to_str().unwrap(), true));
        assert_eq!(model.cwd, dir, "贴文件路径要落到它所在目录");
        assert!(model.goto.is_none());

        assert!(!model.go_to("~/definitely-not-here-aqua", true));
        assert!(model.error.as_deref().unwrap().contains("找不到"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn batch_rename_expands_numbers_and_keeps_extensions() {
        let dir = scratch("batch-rename");
        std::fs::write(dir.join("a.txt"), b"a").unwrap();
        std::fs::write(dir.join("b.txt"), b"b").unwrap();
        std::fs::write(dir.join("c.txt"), b"c").unwrap();

        let mut model = Model::new(dir.clone());
        model.select_all(true);
        assert!(model.batch_rename("图片-{n:2}", true));

        assert!(dir.join("图片-01.txt").exists());
        assert!(dir.join("图片-02.txt").exists());
        assert!(dir.join("图片-03.txt").exists());
        assert!(!dir.join("a.txt").exists(), "旧名字要真的消失");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn batch_rename_changes_nothing_when_a_target_exists() {
        let dir = scratch("batch-conflict");
        std::fs::write(dir.join("a.txt"), b"a").unwrap();
        std::fs::write(dir.join("b.txt"), b"b").unwrap();
        std::fs::write(dir.join("x-1.txt"), b"keep").unwrap();

        let mut model = Model::new(dir.clone());
        model.select_all(true);
        assert!(!model.batch_rename("x-{n}", true));
        assert!(dir.join("a.txt").exists(), "整批冲突时一个都不许改");
        assert!(dir.join("b.txt").exists());
        assert!(model.error.as_deref().unwrap().contains("已经存在"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pasting_onto_an_existing_name_asks_instead_of_guessing() {
        let dir = scratch("paste-conflict");
        let source_dir = dir.join("from");
        let target_dir = dir.join("to");
        std::fs::create_dir(&source_dir).unwrap();
        std::fs::create_dir(&target_dir).unwrap();
        std::fs::write(source_dir.join("same.txt"), b"new").unwrap();
        std::fs::write(target_dir.join("same.txt"), b"old").unwrap();

        let mut model = Model::new(target_dir.clone());
        let source = source_dir.join("same.txt");

        assert!(!model.paste_files(&[source.clone()], false));
        let prompt = model.pending_replace.as_ref().expect("撞名要先问");
        assert_eq!(prompt.name, "same.txt");
        assert_eq!(
            std::fs::read_to_string(target_dir.join("same.txt")).unwrap(),
            "old",
            "用户还没选，目标文件不能被动过"
        );

        // 选「保留两者」：老的还在，新来的叫 same 2.txt
        model.pending_replace = None;
        assert!(model.paste_files_with(&[source], false, false));
        assert_eq!(
            std::fs::read_to_string(target_dir.join("same.txt")).unwrap(),
            "old"
        );
        assert!(target_dir.join("same 2.txt").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 文件夹撞文件夹时，「替换」应该是 macOS 那种合并：目标里原有的别的
    /// 文件要留下，同名文件被换掉（旧的进废纸篓），子目录继续往下并。
    #[test]
    fn replacing_a_folder_merges_instead_of_wiping_it() {
        let dir = scratch("merge");
        let target = dir.join("Project");
        let source = dir.join("incoming").join("Project");
        std::fs::create_dir_all(target.join("sub")).unwrap();
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(target.join("keep.txt"), b"mine").unwrap();
        std::fs::write(target.join("same.txt"), b"old").unwrap();
        std::fs::write(target.join("sub").join("old-sub.txt"), b"old-sub").unwrap();
        std::fs::write(source.join("same.txt"), b"new").unwrap();
        std::fs::write(source.join("added.txt"), b"added").unwrap();
        std::fs::create_dir(source.join("sub")).unwrap();
        std::fs::write(source.join("sub").join("new-sub.txt"), b"new-sub").unwrap();

        let mut model = Model::new(dir.clone());

        // 先问一句：撞上的是文件夹，要说「合并」
        assert!(!model.paste_files(&[source.clone()], false));
        let prompt = model.pending_replace.as_ref().expect("撞名要先问");
        assert!(prompt.mergeable, "两边都是目录，应当合并");

        model.pending_replace = None;
        assert!(model.paste_files_with(&[source.clone()], false, true));

        let target_root = dir.join("Project");
        assert_eq!(
            std::fs::read_to_string(target_root.join("keep.txt")).unwrap(),
            "mine",
            "目标里原本的内容不能丢"
        );
        assert_eq!(
            std::fs::read_to_string(target_root.join("same.txt")).unwrap(),
            "new",
            "同名文件要被新的盖掉"
        );
        assert!(target_root.join("added.txt").exists(), "新文件要进来");
        assert!(
            target_root.join("sub").join("old-sub.txt").exists(),
            "同名子目录要合并，不能整棵换掉"
        );
        assert!(target_root.join("sub").join("new-sub.txt").exists());
        assert!(source.join("same.txt").exists(), "拷贝不该动源目录");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 剪切合并：源目录里的东西一个个搬走，空壳收掉。
    #[test]
    fn a_cut_merge_empties_the_source() {
        let dir = scratch("merge-cut");
        let source = dir.join("src").join("Folder");
        let target = dir.join("dst").join("Folder");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(source.join("a.txt"), b"a").unwrap();
        std::fs::write(target.join("b.txt"), b"b").unwrap();

        let mut model = Model::new(dir.join("dst"));
        assert!(model.paste_files_with(&[source.clone()], true, true));

        assert!(target.join("a.txt").exists());
        assert!(target.join("b.txt").exists(), "目标原有文件不能被卷走");
        assert!(!source.join("a.txt").exists());
        assert!(!source.exists(), "搬空的源目录要收掉");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 文件撞文件仍然是替换：旧的进废纸篓（可撤销），不是合并。
    #[test]
    fn a_file_conflict_is_not_marked_mergeable() {
        let dir = scratch("merge-file");
        let source_dir = dir.join("src");
        let target_dir = dir.join("dst");
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::write(source_dir.join("note.txt"), b"new").unwrap();
        std::fs::write(target_dir.join("note.txt"), b"old").unwrap();

        let mut model = Model::new(target_dir.clone());
        assert!(!model.paste_files(&[source_dir.join("note.txt")], false));
        let prompt = model.pending_replace.as_ref().expect("撞名要先问");
        assert!(!prompt.mergeable);

        model.pending_replace = None;
        assert!(model.paste_files_with(&[source_dir.join("note.txt")], false, true));
        assert_eq!(
            std::fs::read_to_string(target_dir.join("note.txt")).unwrap(),
            "new"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 行重建后 widget 的 double-click 状态会丢；模型自己判第二下。
    #[test]
    fn a_second_click_on_the_same_row_counts_as_double_click() {
        let dir = scratch("double-click");
        let mut model = Model::new(dir.clone());
        assert!(!model.register_click(2), "第一下只是选中");
        assert!(model.register_click(2), "450ms 内第二下要开");
        assert!(model.should_open(2), "第一次打开放行");
        assert!(!model.should_open(2), "同帧的 on_double_click 不能重复开");

        // 换到另一个目录后，行号 2 已经是另一个文件：上一目录的「刚开过」
        // 不能把这次双击压掉，否则表现就是点了没反应。
        model.cwd = dir.join("another-folder");
        assert!(model.should_open(2), "跨目录的同一下标必须重新放行");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 桌面首开走后台构造：先返回加载态，不阻塞主线程。
    #[test]
    fn background_constructor_returns_before_the_scan_finishes() {
        let dir = scratch("background-open");
        std::fs::write(dir.join("note.txt"), b"hello").unwrap();
        let mut model = Model::new_background(dir.clone());
        assert!(model.loading, "后台构造应处于读取中");
        assert!(model.entries.is_empty(), "读盘结果还没回来");

        let entries = scan_dir(&dir).expect("scan");
        assert!(model.apply_scan(model.token, Ok(entries)));
        assert!(!model.loading);
        assert!(model.entries.iter().any(|entry| entry.name == "note.txt"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
