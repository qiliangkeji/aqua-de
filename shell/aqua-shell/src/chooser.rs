//! 系统文件选择面板。
//!
//! 谁在用：`xdg-desktop-portal` 按接口路由到 `aqua-portal` 的
//! `org.freedesktop.impl.portal.FileChooser`，后者把参数折成一行控制命令
//! `file-chooser …` 发给外壳；外壳开这块面板，用户点「打开」后把路径回给
//! 那条命令的连接，portal 再翻成 `uris` 交给应用。
//!
//! 为什么不做成一类图层表面：合成模式下 `surfaces::keyboard_target` 恒为
//! `Kind::Desktop`、`dirty_of` 把所有 kind 折叠成一块画布，浮层都是
//! `desktop::view_impl` 里的普通 iced 图层；键盘则走 `host::dispatch` 直接
//! 翻成消息（和 polkit 认证卡、剪贴板浮层同一个套路），不依赖 widget 焦点。
//! 这样不用新开 `Kind`，也不动 `to_iced` 的键盘路径。
//!
//! 命令语法（portal 拼、外壳解析，二者只在这里对齐）：
//!
//! ```text
//! file-chooser <open|save|folder> <百分号编码的目录> [<编码的标题> [<编码的文件名>]]
//! file-chooser-cancel
//! ```
//!
//! 回执只有两种：`ok <绝对路径>` / `err cancelled`（外加 `err busy`）。

use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use aqua_theme::{Elevation, TextStyle};
use aqua_ui::icons::Glyph;
use aqua_ui::{IntoElement, label};
use iced::widget::{Column, column, container, mouse_area, scrollable};
use iced::{Alignment, Background, Color, Element, Length, Padding};

use crate::app::{App, Message};
use crate::i18n::t;

/// 面板尺寸：比访达窗口窄一点，1600×900 上居中不压菜单栏。
pub const WIDTH: f32 = 760.0;
pub const HEIGHT: f32 = 580.0;
/// 列表可视高度（剩下的留给标题、路径、文件名、按钮）
const LIST_H: f32 = 320.0;
const ROW_H: f32 = 30.0;
/// 行间距（`list_window` 撑空白时也按这个算）
const LIST_GAP: f32 = 2.0;
/// 视口上下各多建几行：滚动时先建好，不至于先看见一片空白
const OVERSCAN: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Open,
    Save,
    Folder,
}

impl Mode {
    pub fn parse(text: &str) -> Option<Mode> {
        match text {
            "open" => Some(Mode::Open),
            "save" => Some(Mode::Save),
            "folder" => Some(Mode::Folder),
            _ => None,
        }
    }
    fn heading(self) -> (&'static str, &'static str) {
        match self {
            Mode::Open => ("打开", "Open"),
            Mode::Save => ("存储", "Save"),
            Mode::Folder => ("选择文件夹", "Choose Folder"),
        }
    }

    fn confirm_label(self) -> (&'static str, &'static str) {
        match self {
            Mode::Open => ("打开", "Open"),
            Mode::Save => ("存储", "Save"),
            Mode::Folder => ("选择", "Choose"),
        }
    }
}

/// 一个过滤器（门户 `filters` 的一项：名字 + 若干 glob 和/或 MIME）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filter {
    pub name: String,
    pub globs: Vec<String>,
    /// 门户 1.19+ `a(sa(us))` 里的 `type=1`。按扩展名推断 MIME 后匹配，
    /// 支持 `text/*` 这种一级通配。
    pub mimes: Vec<String>,
}

impl Filter {
    /// 文件名是否命中这个过滤器。glob 按文件名比；MIME 用扩展名推断，
    /// 大小写不敏感——`*.PNG` 和 `*.png` 对用户是一回事。
    pub fn matches(&self, name: &str) -> bool {
        if self.globs.iter().any(|glob| glob_match(glob, name)) {
            return true;
        }
        if self.mimes.is_empty() {
            return false;
        }
        let mime = mime_guess::from_path(name).first_or_octet_stream();
        let mime = mime.essence_str().to_ascii_lowercase();
        self.mimes
            .iter()
            .any(|pattern| mime_pattern_matches(pattern, &mime))
    }
}

/// `text/*`、`*/*` 或精确 MIME。pattern 已由门户百分号解码。
fn mime_pattern_matches(pattern: &str, mime: &str) -> bool {
    let pattern = pattern.trim().to_ascii_lowercase();
    if pattern == "*/*" || pattern == mime {
        return true;
    }
    match pattern.strip_suffix("/*") {
        Some(top) => mime
            .split_once('/')
            .is_some_and(|(actual_top, _)| actual_top == top),
        None => false,
    }
}

/// 通配符匹配：`*` 任意长、`?` 一个字符，大小写不敏感。
///
/// 不引 glob crate：这里只需要文件名级别的匹配，回溯写法十几行就够，
/// 也省得为了一个 `*` 多背一个依赖。
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.to_lowercase().chars().collect();
    let text: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut mark = 0usize;
    while ti < text.len() {
        if pi < pattern.len() && (pattern[pi] == '?' || pattern[pi] == text[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pattern.len() && pattern[pi] == '*' {
            star = Some(pi);
            pi += 1;
            mark = ti;
        } else if let Some(position) = star {
            pi = position + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
    }
    pi == pattern.len()
}

/// portal 传来的一次请求（已解码）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub mode: Mode,
    pub dir: Option<PathBuf>,
    pub title: String,
    /// `SaveFile` 的默认文件名
    pub name: String,
    /// `multiple`：打开模式允许一次交回多个文件
    pub multiple: bool,
    /// `filters`：后缀过滤器（空 = 不过滤）
    pub filters: Vec<Filter>,
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub dir: bool,
}

#[derive(Debug)]
pub struct Model {
    pub mode: Mode,
    pub cwd: PathBuf,
    /// 过滤 + 排序后的可见行（视图和选择都用它）。
    pub entries: Vec<Entry>,
    /// 当前目录的**原始**列表：进目录时读一次，搜索/切过滤器只在内存里过。
    ///
    /// 以前 `set_search` / `search_char` 每个按键都调 `refresh()`，
    /// 而 `refresh()` 又 `read_dir` 一遍——注释说「目录已经读完了」，代码却
    /// 重新读盘。10k 文件的目录里打字就是每键一次 `read_dir` + 全量小写排序，
    /// 目录在网络盘上会直接卡死。
    raw: Vec<Entry>,
    pub selected: Option<usize>,
    /// portal 给的标题（空 = 用模式的默认标题）
    pub title: String,
    /// 左侧栏：个人收藏 + 可移动卷（复用 Finder 的 `places()`）
    pub places: Vec<crate::apps::finder::Place>,
    /// 「最近使用」文件（XBEL；解析不了就留空）
    pub recents: Vec<PathBuf>,
    /// 文件名搜索（当前目录过滤，不递归）
    pub search: String,
    /// 搜索框是否在接收键盘。面板的键盘是全局分发的，没有 widget 焦点，
    /// 所以用一个显式标记把按键引到搜索框。
    pub search_focus: bool,
    /// 选中文件的轻量预览（文本前几行 / 图片缩略 / PDF 提示）
    pub quick: Option<QuickPreview>,
    /// 「存储为」里正在编辑的文件名（目录浏览模式下无意义）
    pub name: String,
    /// 名字是否处于「全选」状态：刚打开时默认名（`未命名` 或 portal 给的
    /// `current_name`）整段选中，第一次敲字符应当**替换**它而不是往后接——
    /// 否则 实测会把 `probe.txt` 接成 `未命名probe.txt`。
    pub name_selected: bool,
    /// 打开模式允许多选（门户 `multiple`）。多选时单击文件是「勾选/取消」，
    /// 目录仍是单击选中、双击进入。
    pub multiple: bool,
    /// 后缀过滤器（门户 `filters`）；空 = 不过滤、不显示筛选条。
    pub filters: Vec<Filter>,
    /// 当前过滤器：0 = 全部，`i` = `filters[i - 1]`。
    pub filter_index: usize,
    /// 多选时勾了哪些行（`entries` 的下标，升序）。
    pub marked: Vec<usize>,
    /// 在**别的目录**里勾过的文件。用户换目录后当前 `entries` 里没有这些行，
    /// 但确认时仍要一起交回（门户 `multiple` 没有限制同一目录）。
    pub marked_elsewhere: Vec<PathBuf>,
    /// 存储模式撞上同名文件时的「要替换吗」：`Some(path)` = 正在问。
    pub replace_prompt: Option<PathBuf>,
    /// 「前往文件夹」输入行是否展开（工具栏那颗按钮 / ⌘⇧G）。
    ///
    /// 面板的键盘是全局分发的，没有 widget 焦点；和搜索框一样用一个显式标记
    /// 把按键引到输入行，否则打字会落到「存储为」的文件名上。
    pub go_open: bool,
    /// 「前往文件夹」里敲到一半的路径（支持 `~`，相对路径按当前目录）。
    pub go_text: String,
    /// 列表当前的滚动偏移。`view` 用它算可视窗口（`list_window`），
    /// 只建看得见的那几十行；换目录/换过滤器/改搜索词时归零。
    pub scroll: f32,
    /// 面板关掉时要回话的那条连接（`None` = 只演示，没人等结果）
    pub reply: Option<Sender<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickPreview {
    pub path: PathBuf,
    pub text: Option<String>,
    pub image: bool,
    pub pdf: bool,
    pub size: u64,
}

impl Model {
    pub fn open(request: Request, reply: Option<Sender<String>>) -> Model {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let cwd = request
            .dir
            .filter(|path| path.is_dir())
            .or_else(|| home.filter(|path| path.is_dir()))
            .unwrap_or_else(|| PathBuf::from("/"));

        let filters = request.filters;
        let mut model = Model {
            mode: request.mode,
            cwd,
            entries: Vec::new(),
            raw: Vec::new(),
            selected: None,
            title: request.title,
            places: crate::apps::finder::places(),
            recents: recent_files(),
            search: String::new(),
            search_focus: false,
            quick: None,
            name: request.name,
            name_selected: request.mode == Mode::Save,
            // 多选只对「打开文件」有意义：目录选择器交一个目录，存储交一个文件。
            multiple: request.multiple && request.mode == Mode::Open,
            // 有过滤器时默认选第一个（和 GTK / 访达一致），用户可切到「全部」。
            filter_index: usize::from(!filters.is_empty()),
            filters,
            marked: Vec::new(),
            marked_elsewhere: Vec::new(),
            replace_prompt: None,
            go_open: false,
            go_text: String::new(),
            scroll: 0.0,
            reply,
        };
        model.refresh();
        if model.mode == Mode::Save && model.name.trim().is_empty() {
            model.name = t("未命名", "Untitled").to_string();
        }
        model
    }

    /// 重读当前目录。读不了（权限、已被删）就当空目录，不 panic。
    ///
    /// 两处过滤：目录模式只列文件夹（列文件只会让人误点）；有当前过滤器时
    /// 文件必须命中 glob（文件夹永远显示，否则没法往下钻）。
    pub fn refresh(&mut self) {
        let mut raw = Vec::new();
        if let Ok(read) = std::fs::read_dir(&self.cwd) {
            for item in read.flatten() {
                let path = item.path();
                let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                    continue;
                };
                // 隐藏文件默认不显示：选择器是给普通用户用的，`~/.config` 这类
                // 目录列出来只会让人误点。
                if name.starts_with('.') {
                    continue;
                }
                let dir = item.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
                raw.push(Entry { name, path, dir });
            }
        }
        self.raw = raw;
        self.apply_filter();
    }

    /// 只重算「可见行」：在当前目录的原始列表上按目录模式 / 后缀过滤器 /
    /// 搜索词过滤，再排序。**不读盘**，所以搜索框每个按键都可以放心调。
    fn apply_filter(&mut self) {
        let folder_only = self.mode == Mode::Folder;
        let filter = self
            .filter_index
            .checked_sub(1)
            .and_then(|index| self.filters.get(index))
            .cloned();

        let query = self.search.trim().to_lowercase();
        let mut entries: Vec<Entry> = self
            .raw
            .iter()
            .filter(|entry| {
                if !entry.dir {
                    if folder_only {
                        return false;
                    }
                    if let Some(filter) = &filter {
                        if !filter.matches(&entry.name) {
                            return false;
                        }
                    }
                }
                if !query.is_empty() && !entry.name.to_lowercase().contains(&query) {
                    return false;
                }
                true
            })
            .cloned()
            .collect();

        // 目录在前、文件在后；同类按不区分大小写排序（访达的习惯）。
        // `sort_by_cached_key` 让小写只算一次，比较器里不再分配 String。
        entries.sort_by_cached_key(|entry| (!entry.dir, entry.name.to_lowercase()));
        // 换目录 / 切过滤器前，把当前勾选搬到「别处勾选」；刷新后再把本目录
        // 里仍存在的路径映射回下标，这样跨目录多选不会丢。
        let leaving: Vec<PathBuf> = self
            .marked
            .iter()
            .filter_map(|index| self.entries.get(*index))
            .filter(|entry| !entry.dir)
            .map(|entry| entry.path.clone())
            .collect();
        for path in leaving {
            if !self.marked_elsewhere.contains(&path) {
                self.marked_elsewhere.push(path);
            }
        }
        self.entries = entries;
        self.selected = None;
        // 列表换了（换目录 / 换过滤器 / 改搜索词）：滚动位置从头算，
        // 否则会停在上一个列表的中段，看起来像是「打开就跳过了前几条」。
        self.scroll = 0.0;
        self.marked.clear();
        for (index, entry) in self.entries.iter().enumerate() {
            if !entry.dir && self.marked_elsewhere.contains(&entry.path) {
                self.marked.push(index);
            }
        }
        let visible: Vec<PathBuf> = self
            .marked
            .iter()
            .filter_map(|index| self.entries.get(*index))
            .map(|entry| entry.path.clone())
            .collect();
        self.marked_elsewhere.retain(|path| !visible.contains(path));
        self.quick = None;
    }

    /// 搜索框里改字：只重算可见行，**不重读目录**。
    pub fn set_search(&mut self, text: String) {
        if self.search == text {
            return;
        }
        self.search = text;
        self.apply_filter();
    }

    /// 搜索框里敲一个字 / 退格。
    pub fn search_char(&mut self, ch: char) {
        if self.search.chars().count() < 80 {
            self.search.push(ch);
            self.apply_filter();
        }
    }

    pub fn search_backspace(&mut self) {
        if self.search.pop().is_some() {
            self.apply_filter();
        }
    }

    /// 点左侧栏：目录直接进；最近使用的文件则进它所在目录并选中它。
    pub fn open_place(&mut self, path: &Path) {
        if path.is_dir() {
            self.search.clear();
            self.search_focus = false;
            self.navigate(path);
            return;
        }
        if let Some(parent) = path.parent() {
            self.search.clear();
            self.search_focus = false;
            self.navigate(parent);
            self.selected = self.entries.iter().position(|entry| entry.path == *path);
            self.refresh_quick();
        }
    }

    /// 工具栏「新建文件夹」：在当前目录建一个不重名的「未命名文件夹」。
    /// 存储模式下直接进去，省得用户建完还要再双击一次。
    pub fn new_folder(&mut self) -> Option<PathBuf> {
        let mut index = 0usize;
        let path = loop {
            let name = if index == 0 {
                t("未命名文件夹", "Untitled Folder").to_string()
            } else {
                format!("{} {index}", t("未命名文件夹", "Untitled Folder"))
            };
            let candidate = self.cwd.join(name);
            if !candidate.exists() {
                break candidate;
            }
            index += 1;
            if index > 200 {
                return None;
            }
        };
        if std::fs::create_dir(&path).is_err() {
            return None;
        }
        self.search.clear();
        self.refresh();
        self.selected = self.entries.iter().position(|entry| entry.path == path);
        if self.mode == Mode::Save {
            self.navigate(&path);
        } else {
            self.refresh_quick();
        }
        Some(path)
    }

    /// 选中项变了才读一次预览；每帧读文件会把列表拖慢。
    pub fn refresh_quick(&mut self) {
        let Some(path) = self.selected_path().filter(|path| path.is_file()) else {
            self.quick = None;
            return;
        };
        if self.quick.as_ref().is_some_and(|quick| quick.path == path) {
            return;
        }
        let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
        let extension = path
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase())
            .unwrap_or_default();
        let image = matches!(
            extension.as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tif" | "tiff"
        );
        let pdf = extension == "pdf";
        let text = if image || pdf {
            None
        } else {
            // 只读前 4 KiB：二进制文件里挑出可打印行，避免把整个文件读进内存。
            std::fs::File::open(&path)
                .ok()
                .and_then(|file| {
                    use std::io::Read;
                    let mut buffer = vec![0u8; 4096];
                    let read = file.take(buffer.len() as u64).read(&mut buffer).ok()?;
                    buffer.truncate(read);
                    Some(buffer)
                })
                .map(|bytes| {
                    let text = String::from_utf8_lossy(&bytes);
                    text.lines()
                        .filter(|line| !line.trim().is_empty())
                        .take(12)
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .filter(|text| !text.is_empty())
        };
        self.quick = Some(QuickPreview {
            path,
            text,
            image,
            pdf,
            size,
        });
    }

    pub fn navigate(&mut self, path: &Path) {
        if path.is_dir() {
            self.cwd = path.to_path_buf();
            self.replace_prompt = None;
            self.refresh();
        }
    }

    pub fn up(&mut self) {
        if let Some(parent) = self.cwd.parent() {
            let parent = parent.to_path_buf();
            self.navigate(&parent);
        }
    }

    // ── 前往文件夹 ──────────────────────────────────────────────────────
    // macOS 的打开面板可以 ⌘⇧G 直接敲路径，也能点面包屑逐级回退。两件事都
    // 得先让 `cwd` 能"写"进来——以前只有一个「上一级」，深目录里想回
    // `~/Downloads` 只能一级一级点。

    /// 展开或收起「前往文件夹」输入行。
    pub fn toggle_go(&mut self) {
        self.go_open = !self.go_open;
        self.go_text.clear();
        if self.go_open {
            // 键盘只能被一个输入框占用：开前往就退出搜索。
            self.search_focus = false;
            self.set_search(String::new());
        }
    }

    /// 只打开、不切换（⌘⇧G 用；工具栏那颗按钮是 toggle）。
    pub fn open_go(&mut self) {
        if !self.go_open {
            self.toggle_go();
        }
    }

    pub fn go_char(&mut self, ch: char) {
        if self.go_text.chars().count() < 240 {
            self.go_text.push(ch);
        }
    }

    pub fn go_backspace(&mut self) {
        self.go_text.pop();
    }

    pub fn go_close(&mut self) {
        self.go_open = false;
        self.go_text.clear();
    }

    /// 把输入行里的路径解析成绝对路径：支持 `~`、`~/x` 和相对当前目录。
    pub fn go_target(&self) -> Option<PathBuf> {
        let text = self.go_text.trim();
        if text.is_empty() {
            return None;
        }
        // USERPROFILE（Windows 预览）/ HOME（Linux 真机）都认。
        let home = crate::config::home();
        let expanded = if text == "~" {
            home.clone()?
        } else if let Some(rest) = text.strip_prefix("~/") {
            home?.join(rest)
        } else {
            PathBuf::from(text)
        };
        Some(if expanded.is_absolute() {
            expanded
        } else {
            self.cwd.join(expanded)
        })
    }

    /// 回车：是目录就进去；不是就留着输入行让用户改。
    pub fn go_commit(&mut self) -> Option<PathBuf> {
        let target = self.go_target()?;
        if target.is_dir() {
            self.go_close();
            self.navigate(&target);
            Some(target)
        } else {
            None
        }
    }

    /// 「存储为」里敲一个字：全选状态下**替换**默认名，否则追加（上限 120 字）。
    pub fn type_char(&mut self, ch: char) {
        if self.name_selected {
            self.name = ch.to_string();
            self.name_selected = false;
        } else if self.name.chars().count() < 120 {
            self.name.push(ch);
        }
    }

    /// 「存储为」里退格：全选状态先清空默认名，之后才逐字删。
    pub fn backspace(&mut self) {
        if self.name_selected {
            self.name.clear();
            self.name_selected = false;
        } else {
            self.name.pop();
        }
    }

    pub fn selected_path(&self) -> Option<PathBuf> {
        self.selected
            .and_then(|index| self.entries.get(index))
            .map(|entry| entry.path.clone())
    }

    /// 多选模式下勾了哪些文件（目录不参与勾选；含其它目录的勾选）。
    pub fn marked_paths(&self) -> Vec<PathBuf> {
        let mut paths = self.marked_elsewhere.clone();
        paths.extend(
            self.marked
                .iter()
                .filter_map(|index| self.entries.get(*index))
                .filter(|entry| !entry.dir)
                .map(|entry| entry.path.clone()),
        );
        paths.sort();
        paths.dedup();
        paths
    }

    pub fn is_marked(&self, index: usize) -> bool {
        self.marked.binary_search(&index).is_ok()
    }

    /// 单击一行：多选模式里文件是「勾选 / 取消」，其余情况都是挪光标。
    pub fn click(&mut self, index: usize) {
        if index >= self.entries.len() {
            return;
        }
        self.selected = Some(index);
        if !self.multiple || self.entries[index].dir {
            self.refresh_quick();
            return;
        }
        match self.marked.binary_search(&index) {
            Ok(position) => {
                self.marked.remove(position);
            }
            Err(position) => self.marked.insert(position, index),
        }
        self.refresh_quick();
    }

    /// Shift+单击：从当前光标到目标行整段勾选（目录跳过，游标落到目标）。
    /// 访达 / GTK 的区间选择语义；只在多选文件模式生效。
    pub fn shift_click(&mut self, index: usize) {
        if index >= self.entries.len() {
            return;
        }
        if !self.multiple || self.entries[index].dir {
            self.click(index);
            return;
        }
        let anchor = self.selected.unwrap_or(index);
        self.selected = Some(index);
        let (start, end) = if anchor <= index {
            (anchor, index)
        } else {
            (index, anchor)
        };
        self.marked.clear();
        for row in start..=end {
            if !self.entries[row].dir {
                self.marked.push(row);
            }
        }
        self.refresh_quick();
    }

    /// 空格键：勾 / 取消勾当前行（多选模式）。
    pub fn toggle_cursor(&mut self) {
        if let Some(index) = self.selected {
            self.click(index);
        }
    }

    /// 切过滤器（0 = 全部），重新读目录。
    pub fn set_filter(&mut self, index: usize) {
        if index > self.filters.len() || index == self.filter_index {
            return;
        }
        self.filter_index = index;
        self.refresh();
    }

    /// 键盘 ↑↓ 挪选中项；到头就停住（不循环，和列表控件一致）。
    pub fn move_selection(&mut self, delta: i32) {
        if self.entries.is_empty() {
            self.selected = None;
            return;
        }
        let last = self.entries.len() as i32 - 1;
        let next = self.selected.map(|index| index as i32).unwrap_or(-1) + delta;
        self.selected = Some(next.clamp(0, last) as usize);
        self.refresh_quick();
    }

    /// 当前状态下「打开/存储」应该交出去的全部路径；空 = 还不能确认。
    pub fn confirm_paths(&self) -> Vec<PathBuf> {
        match self.mode {
            // 目录模式：选中目录就交它，什么都没选就交当前目录（等价于
            // 「用这个文件夹」）。
            Mode::Folder => vec![
                self.selected_path()
                    .filter(|path| path.is_dir())
                    .unwrap_or_else(|| self.cwd.clone()),
            ],
            Mode::Save => {
                let name = self.name.trim();
                if name.is_empty() {
                    return Vec::new();
                }
                let path = self.cwd.join(name);
                // 同名目录不能当文件存
                if path.is_dir() {
                    return Vec::new();
                }
                vec![path]
            }
            // 打开模式只交文件；选中的是目录得先双击进去。
            Mode::Open => {
                let marked = self.marked_paths();
                if self.multiple && !marked.is_empty() {
                    marked
                } else {
                    self.selected_path()
                        .filter(|path| path.is_file())
                        .into_iter()
                        .collect()
                }
            }
        }
    }

    /// 第一候选（旧的单值接口，测试与「找到默认路径」还在用）。
    pub fn confirm_path(&self) -> Option<PathBuf> {
        self.confirm_paths().into_iter().next()
    }

    /// 多选确认按钮上的计数（`None` = 按普通按钮显示）。
    pub fn marked_count(&self) -> Option<usize> {
        let count = self.marked_paths().len();
        (self.multiple && count > 0).then_some(count)
    }

    pub fn heading(&self) -> &str {
        if self.title.is_empty() {
            t(self.mode.heading().0, self.mode.heading().1)
        } else {
            &self.title
        }
    }

    /// 关面板时回话；`None` = 还没选好 / 没人等结果（演示模式）。
    ///
    /// 取消也要用 `ok` 开头：对控制通道来说「用户按了取消」是一次成功的问答，
    /// 不是传输失败。多个文件就回多行，每行 `ok <绝对路径>`——portal 侧逐行收。
    pub fn answer(&self) -> Option<String> {
        self.reply.as_ref()?;
        let paths = self.confirm_paths();
        if paths.is_empty() {
            return None;
        }
        Some(
            paths
                .iter()
                .map(|path| format!("ok {}", path.display()))
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }
}

/// 控制通道里这一行是不是文件选择器命令（含 cancel）。
pub fn is_command(line: &str) -> bool {
    line.trim_start().starts_with("file-chooser")
}

pub fn is_cancel(line: &str) -> bool {
    line.trim() == "file-chooser-cancel"
}

/// 解析 portal 拼出来的那一行：`file-chooser <mode> <dir> <title> <flags> <filters> <name>`。
///
/// 后面三个字段是第七十九轮加的（多选 / 过滤器）；`<name>` 是 `splitn` 的最后一段，
/// 所以文件名里有空格也不怕。老的四段写法不再支持（两端同轮升级）。
pub fn parse_request(line: &str) -> Option<Request> {
    let rest = line.trim().strip_prefix("file-chooser")?;
    let rest = rest.trim_start_matches(' ');
    let mut parts = rest.splitn(6, ' ');
    let mode = Mode::parse(parts.next()?)?;
    let dir = parts
        .next()
        .map(percent_decode)
        .filter(|text| !text.is_empty() && text != "-")
        .map(PathBuf::from);
    let title = parts.next().map(percent_decode).unwrap_or_default();
    let flags = parts.next().unwrap_or("-");
    let filters = parts.next().map(parse_filters).unwrap_or_default();
    let name = parts.next().map(percent_decode).unwrap_or_default();
    Some(Request {
        mode,
        dir,
        title,
        name,
        multiple: flags.split(',').any(|flag| flag == "multiple"),
        filters,
    })
}

/// `名称:g:glob1;m:mime|名称2:…` → 过滤器列表。
///
/// 每个模式带 `g:` / `m:` 前缀（门户 1.19+ 的 type 0/1）；老版本没有前缀，
/// 一律当 glob，保证和前端的旧消息兼容。名字与模式都是百分号编码的。
fn parse_filters(text: &str) -> Vec<Filter> {
    if text.is_empty() || text == "-" {
        return Vec::new();
    }
    text.split('|')
        .filter_map(|item| {
            let (name, patterns) = item.split_once(':')?;
            let mut globs = Vec::new();
            let mut mimes = Vec::new();
            for token in patterns.split(';') {
                let decoded = percent_decode(token);
                if decoded.is_empty() {
                    continue;
                }
                if let Some(glob) = decoded.strip_prefix("g:") {
                    globs.push(glob.to_string());
                } else if let Some(mime) = decoded.strip_prefix("m:") {
                    mimes.push(mime.to_string());
                } else {
                    // 旧格式：没有类型前缀，按 glob 处理。
                    globs.push(decoded);
                }
            }
            if globs.is_empty() && mimes.is_empty() {
                return None;
            }
            Some(Filter {
                name: percent_decode(name),
                globs,
                mimes,
            })
        })
        .collect()
}

/// `%XX` 还原成字节再按 UTF-8 解释（中文标题、带空格的路径都要能过）。
pub fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let high = (bytes[index + 1] as char).to_digit(16);
            let low = (bytes[index + 2] as char).to_digit(16);
            if let (Some(high), Some(low)) = (high, low) {
                out.push((high * 16 + low) as u8);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 「最近使用」文件：读 GTK/XDG 的 `recently-used.xbel`。
///
/// 只做最小解析——找 `href="file://…"`，百分号解码后保留仍存在的文件。
/// 没有 XBEL（刚开机、从没用过 GTK 应用）时退回 Finder 的最近文件夹，
/// 至少侧栏不是空的。
pub fn recent_files() -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = Vec::new();
    let xbel = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .map(|root| root.join("recently-used.xbel"));
    if let Some(xbel) = xbel
        && let Ok(text) = std::fs::read_to_string(xbel)
    {
        for line in text.lines() {
            let Some(start) = line.find("href=\"file://") else {
                continue;
            };
            let rest = &line[start + "href=\"file://".len()..];
            let Some(end) = rest.find('"') else {
                continue;
            };
            let decoded = percent_decode(&rest[..end]);
            let path = if decoded.starts_with('/') {
                PathBuf::from(decoded)
            } else {
                PathBuf::from(format!("/{decoded}"))
            };
            if path.is_file() && !paths.contains(&path) {
                paths.push(path);
            }
            if paths.len() >= 5 {
                break;
            }
        }
    }
    if paths.is_empty() {
        paths = crate::apps::finder::load_recents_public();
    }
    paths
}

// ───────────────────────── 界面 ─────────────────────────

/// 左侧栏：个人收藏/可移动卷（Finder 的 `places()`）+ 最近使用文件。
/// 头部路径面包屑。
///
/// 以前这里只有一行灰字 `cwd.display()`：看得见、点不动，想回上一级只能按
/// 「上一级」一格一格退，深目录里想跳到 `~/Downloads` 得退到根再进。现在每
/// 一级都是可点的胶囊，点了直接 `ChooserPlace`。
fn breadcrumb(app: &App, cwd: &Path) -> Element<'static, Message> {
    let aqua = app.aqua;
    let mut crumbs: Vec<(String, PathBuf)> = Vec::new();
    let mut prefix = PathBuf::new();
    for part in cwd.components() {
        prefix.push(part.as_os_str());
        let name = match part {
            std::path::Component::RootDir => "/".to_string(),
            std::path::Component::CurDir => continue,
            _ => part.as_os_str().to_string_lossy().into_owned(),
        };
        crumbs.push((name, prefix.clone()));
    }

    // 层级太深时只留末尾几级，避免把 760pt 的面板头部撑破。
    let start = crumbs.len().saturating_sub(4);
    let mut row = iced::widget::row![].align_y(Alignment::Center);
    if start > 0 {
        row = row.push(label("…", TextStyle::Caption, aqua.palette.label_tertiary));
        row = row.push(label("›", TextStyle::Caption, aqua.palette.label_tertiary));
    }
    let last = crumbs.len().saturating_sub(1);
    for (index, (name, path)) in crumbs.into_iter().enumerate().skip(start) {
        if index > start {
            row = row.push(label("›", TextStyle::Caption, aqua.palette.label_tertiary));
        }
        let current = index == last;
        let color = if current {
            aqua.palette.label
        } else {
            aqua.palette.label_secondary
        };
        let text = container(label(name, TextStyle::Caption, color)).padding(Padding {
            top: 2.0,
            right: 4.0,
            bottom: 2.0,
            left: 4.0,
        });
        if current {
            row = row.push(text.el());
        } else {
            row = row.push(mouse_area(text).on_press(Message::ChooserPlace(path)).el());
        }
    }
    row.el()
}

fn places_sidebar<'a>(app: &App, model: &'a Model) -> Element<'a, Message> {
    let aqua = app.aqua;
    let mut rows: Vec<Element<'a, Message>> = Vec::with_capacity(16);
    rows.push(
        container(label(
            t("个人收藏", "Favourites"),
            TextStyle::Caption,
            aqua.palette.label_tertiary,
        ))
        .padding(Padding {
            top: 2.0,
            right: 6.0,
            bottom: 2.0,
            left: 6.0,
        })
        .el(),
    );
    for place in model.places.iter().take(8) {
        let selected = model.cwd == place.path;
        let color = if selected {
            aqua.palette.label_on_accent
        } else {
            aqua.palette.label
        };
        let background = if selected {
            Some(aqua_ui::glass::solid(aqua.palette.accent))
        } else {
            None
        };
        rows.push(
            mouse_area(
                container(
                    iced::widget::row![
                        aqua_ui::icons::icon(
                            Glyph::Folder,
                            13.0,
                            if selected {
                                aqua.palette.label_on_accent
                            } else {
                                aqua.palette.accent
                            },
                        ),
                        aqua_ui::gap(Length::Fixed(6.0), Length::Fixed(0.0)),
                        label(place.name.as_str(), TextStyle::Caption, color),
                    ]
                    .align_y(Alignment::Center)
                    .padding(Padding {
                        top: 4.0,
                        right: 6.0,
                        bottom: 4.0,
                        left: 6.0,
                    }),
                )
                .width(Length::Fill)
                .style(move |_theme| container::Style {
                    background,
                    border: aqua_ui::glass::rounded_corners(5.0, false),
                    ..container::Style::default()
                }),
            )
            .on_press(Message::ChooserPlace(place.path.clone()))
            .el(),
        );
    }
    if !model.recents.is_empty() {
        rows.push(
            container(label(
                t("最近使用", "Recents"),
                TextStyle::Caption,
                aqua.palette.label_tertiary,
            ))
            .padding(Padding {
                top: 10.0,
                right: 6.0,
                bottom: 2.0,
                left: 6.0,
            })
            .el(),
        );
        for path in model.recents.iter().take(4) {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            rows.push(
                mouse_area(
                    container(label(
                        name,
                        TextStyle::Caption,
                        aqua.palette.label_secondary,
                    ))
                    .width(Length::Fill)
                    .padding(Padding {
                        top: 3.0,
                        right: 6.0,
                        bottom: 3.0,
                        left: 6.0,
                    }),
                )
                .on_press(Message::ChooserPlace(path.clone()))
                .el(),
            );
        }
    }
    container(Column::with_children(rows).spacing(1.0))
        .width(Length::Fixed(150.0))
        .height(Length::Fixed(LIST_H))
        .padding(Padding {
            top: 4.0,
            right: 4.0,
            bottom: 4.0,
            left: 0.0,
        })
        .el()
}

/// 右侧轻量预览：图片给缩略图，文本给前几行，PDF 只报类型（真正的渲染
/// 在「预览」应用里，面板不重复实现 PDF 管线）。
fn quick_preview<'a>(app: &App, model: &'a Model) -> Element<'a, Message> {
    let aqua = app.aqua;
    let mut rows: Vec<Element<'a, Message>> = Vec::with_capacity(6);
    rows.push(label(
        t("预览", "Preview"),
        TextStyle::Caption,
        aqua.palette.label_tertiary,
    ));
    if let Some(quick) = &model.quick {
        let name = quick
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        rows.push(label(name, TextStyle::Caption, aqua.palette.label));
        rows.push(label(
            format!("{} KB", quick.size.div_ceil(1024)),
            TextStyle::Caption,
            aqua.palette.label_tertiary,
        ));
        if quick.image {
            rows.push(
                iced::widget::image(crate::assets::thumb_handle(&quick.path.to_string_lossy(), 1000, 240))
                    .width(Length::Fill)
                    .height(Length::Fixed(120.0))
                    .content_fit(iced::ContentFit::Contain)
                    .el(),
            );
        } else if quick.pdf {
            rows.push(label(
                t(
                    "PDF 文档，用「预览」打开查看版面",
                    "PDF — open in Preview to see pages",
                ),
                TextStyle::Caption,
                aqua.palette.label_secondary,
            ));
        } else if let Some(text) = &quick.text {
            rows.push(
                label(
                    text.as_str(),
                    TextStyle::Caption,
                    aqua.palette.label_secondary,
                )
                .el(),
            );
        } else {
            rows.push(label(
                t("没有可预览的内容", "Nothing to preview"),
                TextStyle::Caption,
                aqua.palette.label_tertiary,
            ));
        }
    } else {
        rows.push(label(
            t("选中一个文件", "Select a file"),
            TextStyle::Caption,
            aqua.palette.label_tertiary,
        ));
    }
    container(Column::with_children(rows).spacing(4.0))
        .width(Length::Fixed(180.0))
        .height(Length::Fixed(LIST_H))
        .padding(Padding {
            top: 6.0,
            right: 8.0,
            bottom: 4.0,
            left: 10.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(
                aqua.palette.fill_secondary.scale_alpha(0.35),
            )),
            border: aqua_ui::glass::rounded_corners(8.0, false),
            ..container::Style::default()
        })
        .el()
}

pub fn view(app: &App) -> Element<'_, Message> {
    let aqua = app.aqua;
    let Some(model) = app.chooser.as_ref() else {
        return aqua_ui::gap(Length::Fill, Length::Fill);
    };

    let head = iced::widget::row![
        label(model.heading(), TextStyle::Title3, aqua.palette.label),
        aqua_ui::gap(Length::Fill, Length::Shrink),
        mouse_area(chip(
            t("前往", "Go").to_string(),
            aqua.palette.label,
            if model.go_open {
                aqua.palette.accent.scale_alpha(0.22)
            } else {
                aqua.palette.fill_secondary
            },
        ))
        .on_press(Message::ChooserGo)
        .el(),
        aqua_ui::gap(Length::Fixed(8.0), Length::Fixed(0.0)),
        mouse_area(chip(
            t("新建文件夹", "New Folder").to_string(),
            aqua.palette.label,
            aqua.palette.fill_secondary,
        ))
        .on_press(Message::ChooserNewFolder)
        .el(),
        aqua_ui::gap(Length::Fixed(8.0), Length::Fixed(0.0)),
        mouse_area(chip(
            t("上一级", "Up").to_string(),
            aqua.palette.label,
            aqua.palette.fill_secondary,
        ))
        .on_press(Message::ChooserUp)
        .el(),
    ]
    .align_y(Alignment::Center)
    .width(Length::Fill);

    // 搜索框：点一下才收键盘（面板的键盘是全局分发的，没有 widget 焦点）。
    let search_text = if model.search.is_empty() {
        t("搜索当前文件夹", "Search this folder").to_string()
    } else {
        model.search.clone()
    };
    let search_color = if model.search.is_empty() {
        aqua.palette.label_tertiary
    } else {
        aqua.palette.label
    };
    let search = mouse_area(
        container(
            iced::widget::row![
                aqua_ui::icons::icon(Glyph::Search, 13.0, aqua.palette.label_tertiary),
                aqua_ui::gap(Length::Fixed(6.0), Length::Fixed(0.0)),
                label(search_text, TextStyle::Caption, search_color),
                aqua_ui::gap(Length::Fill, Length::Shrink),
                if model.search_focus {
                    label("⌘F", TextStyle::Caption, aqua.palette.label_tertiary)
                } else {
                    aqua_ui::gap(Length::Fixed(0.0), Length::Fixed(0.0))
                },
            ]
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding(Padding {
            top: 5.0,
            right: 8.0,
            bottom: 5.0,
            left: 8.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(if model.search_focus {
                aqua.palette.fill_secondary
            } else {
                aqua.palette.fill_secondary.scale_alpha(0.55)
            })),
            border: aqua_ui::glass::rounded_corners(6.0, false),
            ..container::Style::default()
        }),
    )
    .on_press(Message::ChooserSearchFocus)
    .el();

    // 路径面包屑：每一级都能点回去（深目录里不用一路「上一级」）。
    let cwd = breadcrumb(app, &model.cwd);

    // 「前往文件夹」输入行：⌘⇧G 的动作，路径支持 `~` 与相对当前目录。
    let go_row: Element<'_, Message> = if model.go_open {
        let text = if model.go_text.is_empty() {
            t("输入文件夹路径，例如 ~/Downloads", "Type a folder path, e.g. ~/Downloads")
                .to_string()
        } else {
            model.go_text.clone()
        };
        let color = if model.go_text.is_empty() {
            aqua.palette.label_tertiary
        } else {
            aqua.palette.label
        };
        container(
            iced::widget::row![
                aqua_ui::icons::icon(Glyph::Search, 13.0, aqua.palette.label_tertiary),
                aqua_ui::gap(Length::Fixed(6.0), Length::Fixed(0.0)),
                label(text, TextStyle::Caption, color),
                aqua_ui::gap(Length::Fill, Length::Shrink),
                label("↩", TextStyle::Caption, aqua.palette.label_tertiary),
            ]
            .align_y(Alignment::Center),
        )
        .width(Length::Fill)
        .padding(Padding {
            top: 5.0,
            right: 8.0,
            bottom: 5.0,
            left: 8.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
            border: aqua_ui::glass::rounded_corners(6.0, false),
            ..container::Style::default()
        })
        .el()
    } else {
        aqua_ui::gap(Length::Fill, Length::Fixed(0.0))
    };

    // 过滤器切换条：只在应用给了 `filters` 时出现（「全部」永远排第一）。
    let filter_row: Element<'_, Message> = if model.filters.is_empty() {
        aqua_ui::gap(Length::Fill, Length::Fixed(0.0))
    } else {
        let mut chips: Vec<Element<'_, Message>> = Vec::new();
        let names = std::iter::once(t("全部", "All").to_string())
            .chain(model.filters.iter().map(|filter| filter.name.clone()));
        for (index, name) in names.enumerate() {
            let active = index == model.filter_index;
            chips.push(
                mouse_area(chip(
                    name,
                    if active {
                        aqua.palette.label_on_accent
                    } else {
                        aqua.palette.label
                    },
                    if active {
                        aqua.palette.accent
                    } else {
                        aqua.palette.fill_secondary
                    },
                ))
                .on_press(Message::ChooserFilter(index))
                .el(),
            );
            chips.push(aqua_ui::gap(Length::Fixed(6.0), Length::Fixed(0.0)));
        }
        iced::widget::row(chips)
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .el()
    };

    let list_h = if model.filters.is_empty() {
        LIST_H
    } else {
        LIST_H - 34.0
    };

    // 只建可视窗口那几十行：`entries` 可能是上万个文件，而视口只有 LIST_H 高。
    // 键盘选中的行一定在窗口里（选中项会滚出视口时窗口向它延伸）。
    let window = crate::list_window::rows(
        model.entries.len(),
        ROW_H,
        LIST_GAP,
        list_h,
        model.scroll,
        OVERSCAN,
        model.selected,
    );
    let mut rows: Vec<Element<'_, Message>> = Vec::with_capacity(window.len());
    for index in window.start..window.end {
        let entry = &model.entries[index];
        let selected = model.selected == Some(index);
        let marked = model.is_marked(index);
        let background = if marked {
            Some(aqua_ui::glass::solid(aqua.palette.accent.scale_alpha(0.30)))
        } else if selected {
            Some(aqua_ui::glass::solid(aqua.palette.accent.scale_alpha(0.14)))
        } else {
            None
        };
        let (glyph, color) = if entry.dir {
            (Glyph::Folder, aqua.palette.accent)
        } else {
            (Glyph::Documents, aqua.palette.label_secondary)
        };
        let tail: Element<'_, Message> = if entry.dir {
            aqua_ui::icons::icon(Glyph::ChevronRight, 12.0, aqua.palette.label_tertiary)
        } else if model.multiple {
            if marked {
                aqua_ui::icons::icon(Glyph::Check, 14.0, aqua.palette.accent)
            } else {
                aqua_ui::gap(Length::Fixed(14.0), Length::Fixed(0.0))
            }
        } else {
            aqua_ui::gap(Length::Fixed(0.0), Length::Fixed(0.0))
        };
        let row = iced::widget::row![
            aqua_ui::icons::icon(glyph, 16.0, color),
            aqua_ui::gap(Length::Fixed(10.0), Length::Fixed(0.0)),
            label(entry.name.as_str(), TextStyle::Body, aqua.text()),
            aqua_ui::gap(Length::Fill, Length::Shrink),
            tail,
        ]
        .align_y(Alignment::Center)
        .height(Length::Fixed(ROW_H))
        .padding(Padding {
            top: 0.0,
            right: 12.0,
            bottom: 0.0,
            left: 10.0,
        });

        rows.push(
            mouse_area(
                container(row)
                    .width(Length::Fill)
                    .style(move |_theme| container::Style {
                        background,
                        border: aqua_ui::glass::rounded_corners(6.0, false),
                        ..container::Style::default()
                    }),
            )
            .on_press(Message::ChooserSelect(index))
            .on_double_click(Message::ChooserActivate(index))
            .el(),
        );
    }

    let list: Element<'_, Message> = if rows.is_empty() {
        // 空目录提示不进滚动区：它是唯一的「行」，虚拟化没有意义
        scrollable(
            container(label(
                t("（空文件夹）", "(Empty folder)"),
                TextStyle::Caption,
                aqua.palette.label_tertiary,
            ))
            .padding(12.0),
        )
        .height(Length::Fixed(list_h))
        .el()
    } else {
        // 上下空白用 container 的 padding 撑，`column` 的 spacing 只负责行间距，
        // 这样「顶部空白 + 建出来的行 + 底部空白」精确等于内容总高。
        let block = container(Column::with_children(rows).spacing(LIST_GAP))
            .padding(Padding {
                top: window.top,
                right: 0.0,
                bottom: window.bottom,
                left: 0.0,
            })
            .width(Length::Fill);
        scrollable(block)
            .height(Length::Fixed(list_h))
            .on_scroll(|scroll| {
                Message::ChooserScrolled(scroll.viewport.absolute_offset().y)
            })
            .el()
    };

    let body = iced::widget::row![
        places_sidebar(app, model),
        aqua_ui::gap(Length::Fixed(8.0), Length::Fixed(0.0)),
        container(list).width(Length::Fill),
        aqua_ui::gap(Length::Fixed(8.0), Length::Fixed(0.0)),
        quick_preview(app, model),
    ]
    .height(Length::Fixed(LIST_H))
    .width(Length::Fill);

    let name_row: Element<'_, Message> = if model.mode == Mode::Save {
        // 全选状态给个可见反馈（蓝底白字），不然「敲一下就没了」很突然。
        let selected = model.name_selected;
        column![
            label(
                t("存储为", "Save as"),
                TextStyle::Caption,
                aqua.palette.label_secondary
            ),
            container(label(
                model.name.as_str(),
                TextStyle::Body,
                if selected {
                    aqua.palette.label_on_accent
                } else {
                    aqua.text()
                }
            ))
            .width(Length::Fill)
            .padding(Padding {
                top: 6.0,
                right: 10.0,
                bottom: 6.0,
                left: 10.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(if selected {
                    aqua.palette.accent
                } else {
                    aqua.palette.fill_secondary
                })),
                border: aqua_ui::glass::rounded_corners(6.0, false),
                ..container::Style::default()
            })
            .el(),
        ]
        .spacing(4.0)
        .el()
    } else {
        aqua_ui::gap(Length::Fill, Length::Fixed(0.0))
    };

    let (confirm_cn, confirm_en) = model.mode.confirm_label();
    let footer: Element<'_, Message> = if let Some(path) = &model.replace_prompt {
        // 覆盖确认：存储模式撞上同名文件，先把「要不要替换」问清楚再回话。
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        column![
            label(
                format!("“{}”已存在。要替换吗？", name),
                TextStyle::Body,
                aqua.palette.label,
            ),
            iced::widget::row![
                aqua_ui::gap(Length::Fill, Length::Shrink),
                mouse_area(chip(
                    t("返回", "Back").to_string(),
                    aqua.palette.label,
                    aqua.palette.fill_secondary,
                ))
                .on_press(Message::ChooserBack)
                .el(),
                aqua_ui::gap(Length::Fixed(10.0), Length::Fixed(0.0)),
                mouse_area(chip(
                    t("替换", "Replace").to_string(),
                    aqua.palette.label_on_accent,
                    aqua.palette.accent,
                ))
                .on_press(Message::ChooserReplace)
                .el(),
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill),
        ]
        .spacing(6.0)
        .el()
    } else {
        let confirm: String = match model.marked_count() {
            Some(count) => format!("{}({count})", t(confirm_cn, confirm_en)),
            None => t(confirm_cn, confirm_en).to_string(),
        };
        iced::widget::row![
            aqua_ui::gap(Length::Fill, Length::Shrink),
            mouse_area(chip(
                t("取消", "Cancel").to_string(),
                aqua.palette.label,
                aqua.palette.fill_secondary,
            ))
            .on_press(Message::ChooserCancel)
            .el(),
            aqua_ui::gap(Length::Fixed(10.0), Length::Fixed(0.0)),
            mouse_area(chip(
                confirm,
                aqua.palette.label_on_accent,
                aqua.palette.accent,
            ))
            .on_press(Message::ChooserConfirm)
            .el(),
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .el()
    };

    let panel = container(
        column![
            head,
            aqua_ui::gap(Length::Fill, Length::Fixed(2.0)),
            search,
            cwd,
            go_row,
            aqua_ui::gap(Length::Fill, Length::Fixed(4.0)),
            filter_row,
            body,
            name_row,
            aqua_ui::gap(Length::Fill, Length::Fixed(6.0)),
            footer,
        ]
        .padding(20.0)
        .spacing(4.0),
    )
    .width(Length::Fixed(WIDTH))
    .height(Length::Fixed(HEIGHT))
    .style(move |_theme| aqua_ui::glass::material(aqua, 14.0, Elevation::Window));

    // 面板自己把点击吞掉（`Nothing`），只剩背景那层能关掉面板。
    let panel = mouse_area(panel).on_press(Message::Nothing);

    mouse_area(
        container(panel)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_theme| container::Style {
                background: Some(Background::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.28))),
                ..container::Style::default()
            }),
    )
    .on_press(Message::ChooserCancel)
    .el()
}

/// 小圆角按钮（标题栏 / 底部 / 筛选条都用它）。
///
/// 收 String 而不是 &str：筛选条的名字是循环里的临时量，借用版本
/// 会活不过当次迭代。
fn chip(text: String, color: Color, background: Color) -> Element<'static, Message> {
    container(label(text, TextStyle::Body, color))
        .padding(Padding {
            top: 6.0,
            right: 14.0,
            bottom: 6.0,
            left: 14.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(background)),
            border: aqua_ui::glass::rounded_corners(7.0, false),
            ..container::Style::default()
        })
        .el()
}

// 图标名在 `aqua_ui::icons` 里叫 `Glyph`；上面已经 use 进来。

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("aqua-chooser-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("建临时目录");
        path
    }

    #[test]
    fn parses_portal_command() {
        let request =
            parse_request("file-chooser open %2Fhome%2Faqua%20x %E6%89%93%E5%BC%80 - -").unwrap();
        assert_eq!(request.mode, Mode::Open);
        assert_eq!(request.dir, Some(PathBuf::from("/home/aqua x")));
        assert_eq!(request.title, "打开");
        assert_eq!(request.name, "");

        let request = parse_request("file-chooser save /tmp %E5%AD%98 - - -report.txt").unwrap();
        assert_eq!(request.mode, Mode::Save);
        assert_eq!(request.name, "-report.txt");

        // 目录给 `-`：回退到家目录（由 `Model::open` 兜）
        let request = parse_request("file-chooser folder -").unwrap();
        assert_eq!(request.mode, Mode::Folder);
        assert_eq!(request.dir, None);

        assert_eq!(parse_request("file-chooser nope /tmp"), None);
        assert_eq!(parse_request("state"), None);
    }

    #[test]
    fn decodes_percent_escapes() {
        assert_eq!(percent_decode("a%20b"), "a b");
        assert_eq!(percent_decode("%E4%B8%AD%E6%96%87"), "中文");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("%2Ftmp"), "/tmp");
    }

    #[test]
    fn lists_dirs_first_and_skips_hidden() {
        let dir = temp_dir("list");
        std::fs::write(dir.join("beta.txt"), b"x").unwrap();
        std::fs::write(dir.join("Alpha.txt"), b"x").unwrap();
        std::fs::write(dir.join(".hidden"), b"x").unwrap();
        std::fs::create_dir(dir.join("zeta")).unwrap();

        let mut model = Model::open(
            Request {
                mode: Mode::Open,
                dir: Some(dir.clone()),
                title: String::new(),
                name: String::new(),
                multiple: false,
                filters: Vec::new(),
            },
            None,
        );
        let names: Vec<&str> = model
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(names, vec!["zeta", "Alpha.txt", "beta.txt"]);
        assert_eq!(model.heading(), "打开");

        // 进目录、再回上一级
        let zeta = model.entries[0].path.clone();
        model.navigate(&zeta);
        assert_eq!(model.cwd, zeta);
        model.up();
        assert_eq!(model.cwd, dir);
    }

    #[test]
    fn confirms_only_what_makes_sense() {
        let dir = temp_dir("confirm");
        std::fs::write(dir.join("note.txt"), b"x").unwrap();
        std::fs::create_dir(dir.join("sub")).unwrap();

        let mut model = Model::open(
            Request {
                mode: Mode::Open,
                dir: Some(dir.clone()),
                title: String::new(),
                name: String::new(),
                multiple: false,
                filters: Vec::new(),
            },
            None,
        );
        // 没选任何东西：打开模式不能确认，目录模式给当前目录
        assert_eq!(model.confirm_path(), None);
        model.mode = Mode::Folder;
        assert_eq!(model.confirm_path(), Some(dir.clone()));

        // 选中目录：打开模式仍然不确认（得双击进去），目录模式交目录
        model.selected = Some(0); // "sub"
        model.mode = Mode::Open;
        assert_eq!(model.confirm_path(), None);
        model.mode = Mode::Folder;
        assert_eq!(model.confirm_path(), Some(dir.join("sub")));

        // 选中文件：打开模式交文件
        model.selected = Some(1); // "note.txt"
        model.mode = Mode::Open;
        assert_eq!(model.confirm_path(), Some(dir.join("note.txt")));

        // 存储模式看文件名，空名 / 同名目录都不算数
        model.mode = Mode::Save;
        model.name = "  ".to_string();
        assert_eq!(model.confirm_path(), None);
        model.name = "sub".to_string();
        assert_eq!(model.confirm_path(), None);
        model.name = "out.txt".to_string();
        assert_eq!(model.confirm_path(), Some(dir.join("out.txt")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn answers_through_the_stored_channel() {
        let (tx, rx) = std::sync::mpsc::channel();
        let dir = temp_dir("answer");
        let mut model = Model::open(
            Request {
                mode: Mode::Folder,
                dir: Some(dir.clone()),
                title: String::new(),
                name: String::new(),
                multiple: false,
                filters: Vec::new(),
            },
            Some(tx),
        );
        model.selected = None;
        assert_eq!(model.answer(), Some(format!("ok {}", dir.display())));
        assert!(rx.try_recv().is_err(), "回执要等用户确认才发");

        // 打开模式什么都没选：还不能确认（不能把面板悄悄关掉）
        model.mode = Mode::Open;
        assert_eq!(model.answer(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 列表换了（换目录 / 改搜索词）滚动位置必须归零：否则会停在上一个
    /// 列表的中段，看起来像「打开就跳过了前几条」。
    #[test]
    fn a_new_listing_starts_scrolled_to_the_top() {
        let dir = temp_dir("scroll-reset");
        for index in 0..30 {
            std::fs::write(dir.join(format!("f{index:02}.txt")), b"x").unwrap();
        }
        let mut model = Model::open(
            Request {
                mode: Mode::Open,
                dir: Some(dir.clone()),
                title: String::new(),
                name: String::new(),
                multiple: false,
                filters: Vec::new(),
            },
            None,
        );
        model.scroll = 640.0;
        model.set_search("f1".to_string());
        assert_eq!(model.scroll, 0.0, "改搜索词后回到列表顶部");

        model.scroll = 640.0;
        model.refresh();
        assert_eq!(model.scroll, 0.0, "重读目录后回到列表顶部");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keyboard_selection_stops_at_the_edges() {
        let dir = temp_dir("keys");
        std::fs::write(dir.join("one.txt"), b"x").unwrap();
        std::fs::write(dir.join("two.txt"), b"x").unwrap();
        let mut model = Model::open(
            Request {
                mode: Mode::Open,
                dir: Some(dir.clone()),
                title: String::new(),
                name: String::new(),
                multiple: false,
                filters: Vec::new(),
            },
            None,
        );
        model.move_selection(1);
        assert_eq!(model.selected, Some(0));
        model.move_selection(1);
        assert_eq!(model.selected, Some(1));
        model.move_selection(1);
        assert_eq!(model.selected, Some(1), "到底就停住");
        model.move_selection(-5);
        assert_eq!(model.selected, Some(0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn typing_replaces_the_prefilled_save_name() {
        let dir = temp_dir("name");
        let mut model = Model::open(
            Request {
                mode: Mode::Save,
                dir: Some(dir.clone()),
                title: String::new(),
                name: String::new(),
                multiple: false,
                filters: Vec::new(),
            },
            None,
        );
        // 打开时默认名是全选状态，盘上显示蓝底。
        assert_eq!(model.name, "未命名");
        assert!(model.name_selected);

        // 第一次敲字 = 替换（实测的 bug：原来会接成「未命名probe.txt」）
        model.type_char('p');
        assert_eq!(model.name, "p");
        assert!(!model.name_selected);
        for ch in "robe.txt".chars() {
            model.type_char(ch);
        }
        assert_eq!(model.name, "probe.txt");
        assert_eq!(model.confirm_path(), Some(dir.join("probe.txt")));

        // 再退格只删最后一个字，不会把整段清掉
        model.backspace();
        assert_eq!(model.name, "probe.tx");

        // portal 传了 current_name 时也是全选，敲字直接替换
        let mut model = Model::open(
            Request {
                mode: Mode::Save,
                dir: Some(dir.clone()),
                title: String::new(),
                name: "out.txt".to_string(),
                multiple: false,
                filters: Vec::new(),
            },
            None,
        );
        assert!(model.name_selected);
        model.backspace();
        assert_eq!(model.name, "", "全选状态下退格先清空");
        model.type_char('a');
        assert_eq!(model.name, "a");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_filters_the_current_folder_and_clears() {
        let dir = temp_dir("search");
        std::fs::write(dir.join("report.txt"), b"x").unwrap();
        std::fs::write(dir.join("photo.png"), b"x").unwrap();
        std::fs::create_dir(dir.join("reports")).unwrap();
        let mut model = Model::open(
            Request {
                mode: Mode::Open,
                dir: Some(dir.clone()),
                title: String::new(),
                name: String::new(),
                multiple: false,
                filters: Vec::new(),
            },
            None,
        );
        assert_eq!(model.entries.len(), 3);
        model.search_char('r');
        model.search_char('e');
        model.search_char('p');
        let names: Vec<&str> = model
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(names, vec!["reports", "report.txt"]);
        model.search_backspace();
        assert_eq!(model.search, "re");
        model.set_search(String::new());
        assert_eq!(model.entries.len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn go_row_jumps_to_a_typed_folder() {
        let dir = temp_dir("go");
        let target = dir.join("nested");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        let mut model = Model::open(
            Request {
                mode: Mode::Open,
                dir: Some(dir.clone()),
                title: String::new(),
                name: String::new(),
                multiple: false,
                filters: Vec::new(),
            },
            None,
        );

        // 输入行没开时 toggle 打开它，并让搜索框让出键盘。
        model.search_focus = true;
        model.toggle_go();
        assert!(model.go_open);
        assert!(!model.search_focus);

        // 绝对路径进目录。
        for ch in target.display().to_string().chars() {
            model.go_char(ch);
        }
        assert_eq!(model.go_commit(), Some(target.clone()));
        assert_eq!(model.cwd, target);
        assert!(!model.go_open, "跳完就收起输入行");

        // 文件不是目录：不跳，输入行留着让用户改。
        model.toggle_go();
        for ch in dir.join("a.txt").display().to_string().chars() {
            model.go_char(ch);
        }
        assert_eq!(model.go_commit(), None);
        assert_eq!(model.cwd, target);
        assert!(model.go_open);

        // Esc 收起。
        model.go_close();
        assert!(!model.go_open);
        assert!(model.go_text.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_folder_is_unique_and_save_mode_enters_it() {
        let dir = temp_dir("new-folder");
        std::fs::create_dir(dir.join(crate::i18n::t("未命名文件夹", "Untitled Folder"))).unwrap();
        let mut model = Model::open(
            Request {
                mode: Mode::Open,
                dir: Some(dir.clone()),
                title: String::new(),
                name: String::new(),
                multiple: false,
                filters: Vec::new(),
            },
            None,
        );
        let first = model.new_folder().expect("建目录");
        assert!(first.is_dir());
        assert_ne!(first.file_name().unwrap(), "未命名文件夹");
        let second = model.new_folder().expect("建第二个不重名目录");
        assert_ne!(first, second);

        model.mode = Mode::Save;
        let created = model.new_folder().expect("存储模式建目录");
        assert_eq!(model.cwd, created, "存储模式建完直接进去");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quick_preview_reads_a_few_text_lines() {
        let dir = temp_dir("quick");
        std::fs::write(dir.join("note.txt"), b"first\n\nsecond\nthird\n").unwrap();
        std::fs::write(dir.join("pic.png"), b"not really a png").unwrap();
        let mut model = Model::open(
            Request {
                mode: Mode::Open,
                dir: Some(dir.clone()),
                title: String::new(),
                name: String::new(),
                multiple: false,
                filters: Vec::new(),
            },
            None,
        );
        let note = model
            .entries
            .iter()
            .position(|entry| entry.name == "note.txt")
            .unwrap();
        model.click(note);
        let quick = model.quick.as_ref().expect("有预览");
        let text = quick.text.as_deref().unwrap();
        assert!(text.contains("first"));
        assert!(text.contains("third"));
        assert!(!text.contains("second\n\n"), "空行被折叠");

        let pic = model
            .entries
            .iter()
            .position(|entry| entry.name == "pic.png")
            .unwrap();
        model.click(pic);
        assert!(model.quick.as_ref().unwrap().image);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn glob_matching_handles_star_and_question() {
        assert!(glob_match("*.png", "Photo.PNG"));
        assert!(glob_match("*", "anything"));
        assert!(glob_match("a?c.txt", "abc.txt"));
        assert!(!glob_match("*.png", "photo.jpg"));
        assert!(!glob_match("a?c.txt", "abbc.txt"));
        assert!(glob_match("*.tar.*", "x.tar.gz"));
        assert!(glob_match("note*", "note"));
    }

    #[test]
    fn parses_filters_and_multiple_flag() {
        let line = "file-chooser open /tmp - multiple \
                    %E6%96%87%E6%9C%AC:g:*.txt;m:text%2Fplain|%E5%9B%BE%E7%89%87:g:*.png -";
        let request = parse_request(line).unwrap();
        assert!(request.multiple);
        assert_eq!(request.filters.len(), 2);
        assert_eq!(request.filters[0].name, "文本");
        assert_eq!(request.filters[0].globs, vec!["*.txt"]);
        assert_eq!(request.filters[0].mimes, vec!["text/plain"]);
        assert_eq!(request.filters[1].name, "图片");

        // 老的四段写法（没有 flags / filters）仍然认
        let request = parse_request("file-chooser save /tmp %E5%AD%98 - - -report.txt").unwrap();
        assert!(!request.multiple);
        assert!(request.filters.is_empty());
        assert_eq!(request.name, "-report.txt");
    }

    #[test]
    fn mime_filters_match_extensions_and_type_wildcards() {
        let filter = Filter {
            name: "文本".into(),
            globs: Vec::new(),
            mimes: vec!["text/plain".into(), "text/*".into()],
        };
        assert!(filter.matches("note.txt"));
        assert!(filter.matches("README.md"));
        assert!(!filter.matches("photo.png"));
        assert!(
            Filter {
                name: "任意".into(),
                globs: Vec::new(),
                mimes: vec!["*/*".into()],
            }
            .matches("anything.bin")
        );
    }

    #[test]
    fn multiple_mode_marks_files_and_returns_all_of_them() {
        let dir = temp_dir("multi");
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        std::fs::write(dir.join("b.txt"), b"x").unwrap();
        std::fs::create_dir(dir.join("sub")).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut model = Model::open(
            Request {
                mode: Mode::Open,
                dir: Some(dir.clone()),
                title: String::new(),
                name: String::new(),
                multiple: true,
                filters: Vec::new(),
            },
            Some(tx),
        );
        // 排序：目录在前 → sub, a.txt, b.txt
        model.click(1);
        model.click(2);
        assert_eq!(model.marked_count(), Some(2));
        assert_eq!(
            model.confirm_paths(),
            vec![dir.join("a.txt"), dir.join("b.txt")]
        );
        let answer = model.answer().unwrap();
        assert_eq!(
            answer,
            format!(
                "ok {}\nok {}",
                dir.join("a.txt").display(),
                dir.join("b.txt").display()
            )
        );
        // 再点一次 = 取消勾选
        model.click(1);
        assert_eq!(model.marked_count(), Some(1));
        // 单击目录只挪光标，不参与勾选
        model.click(0);
        assert_eq!(model.marked_count(), Some(1));
        assert_eq!(model.selected, Some(0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shift_click_marks_a_contiguous_range() {
        let dir = temp_dir("shift");
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        std::fs::create_dir(dir.join("sub")).unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut model = Model::open(
            Request {
                mode: Mode::Open,
                dir: Some(dir.clone()),
                title: String::new(),
                name: String::new(),
                multiple: true,
                filters: Vec::new(),
            },
            Some(tx),
        );
        // 排序：sub, a.txt, b.txt, c.txt
        model.selected = Some(1);
        model.shift_click(3);
        assert_eq!(
            model.confirm_paths(),
            vec![dir.join("a.txt"), dir.join("b.txt"), dir.join("c.txt")]
        );
        // 反向 Shift+单击仍从当前光标（3）拉回 1
        model.shift_click(1);
        assert_eq!(model.marked_count(), Some(3));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn multiple_selection_survives_directory_changes() {
        let root = temp_dir("crossdir");
        let left = root.join("left");
        let right = root.join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.txt"), b"x").unwrap();
        std::fs::write(right.join("b.txt"), b"x").unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut model = Model::open(
            Request {
                mode: Mode::Open,
                dir: Some(left.clone()),
                title: String::new(),
                name: String::new(),
                multiple: true,
                filters: Vec::new(),
            },
            Some(tx),
        );
        model.click(0);
        assert_eq!(model.marked_count(), Some(1));
        model.navigate(&right);
        model.click(0);
        assert_eq!(model.marked_count(), Some(2));
        assert_eq!(
            model.confirm_paths(),
            vec![left.join("a.txt"), right.join("b.txt")]
        );
        // 回到 left：a.txt 重新变成当前行勾选，计数不重复
        model.navigate(&left);
        assert_eq!(model.marked_count(), Some(2));
        assert_eq!(model.marked.len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn filters_hide_non_matching_files_and_keep_dirs() {
        let dir = temp_dir("filter");
        std::fs::write(dir.join("note.txt"), b"x").unwrap();
        std::fs::write(dir.join("photo.png"), b"x").unwrap();
        std::fs::create_dir(dir.join("sub")).unwrap();
        let mut model = Model::open(
            Request {
                mode: Mode::Open,
                dir: Some(dir.clone()),
                title: String::new(),
                name: String::new(),
                multiple: false,
                filters: vec![Filter {
                    name: "文本".to_string(),
                    globs: vec!["*.txt".to_string()],
                    mimes: Vec::new(),
                }],
            },
            None,
        );
        // 默认选第一个过滤器：只剩目录 + note.txt
        assert_eq!(model.filter_index, 1);
        let names: Vec<&str> = model
            .entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(names, vec!["sub", "note.txt"]);
        // 切到「全部」：photo.png 回来
        model.set_filter(0);
        assert_eq!(model.entries.len(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folder_mode_lists_directories_only() {
        let dir = temp_dir("folder-only");
        std::fs::write(dir.join("file.txt"), b"x").unwrap();
        std::fs::create_dir(dir.join("sub")).unwrap();
        let model = Model::open(
            Request {
                mode: Mode::Folder,
                dir: Some(dir.clone()),
                title: String::new(),
                name: String::new(),
                multiple: false,
                filters: Vec::new(),
            },
            None,
        );
        assert_eq!(model.entries.len(), 1);
        assert!(model.entries[0].dir);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
