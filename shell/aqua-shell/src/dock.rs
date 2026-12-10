//! Dock。
//!
//! 设计稿规格：高 55、圆角 15、图标 36×36、单元 36×47、间距 9、内边距 8、
//! 指示点 4×4、分隔线 1×36、放大上限 1.8×。
//! 放大用高斯衰减 的「指针驱动、不进 update 的业务状态」思路——
//! 只把指针 x 存进 `App`，缩放由 `view` 纯函数算出来。

use aqua_theme::{TextStyle, metrics};
use aqua_ui::label;
use iced::advanced::renderer::Renderer as _;
use iced::advanced::widget::Tree;
use iced::advanced::{Layout, layout, mouse, renderer as iced_renderer};
use iced::widget::{Space, column, container, image, mouse_area, row, stack};
use iced::{Alignment, Background, Color, Element, Length, Padding, Point, Rectangle, Size};

use std::cell::RefCell;
use std::collections::HashSet;
use std::time::Instant;

use crate::app::{App, Message};
use crate::assets;
use crate::desktop_icons::StackBy;
use aqua_ui::IntoElement;

/// 真实窗口的 `app_id` → Dock 项 key。
///
/// niri 报的是 Wayland 的 `app_id`（GTK 用反域名，Qt 用可执行名），和 Dock 那套
/// macOS 名字完全对不上。这里只认「确定是同一个东西」的几组：把 Nautilus 当成
/// Finder、把 GNOME 系工具映射到对应应用；终端、浏览器这些 Dock 上没有对应项
/// 的直接返回 `None`，不硬凑。
pub fn key_for_app_id(app_id: &str) -> Option<&'static str> {
    let id = app_id.trim().to_ascii_lowercase();
    if id.is_empty() {
        return None;
    }

    // 先按完整 id 匹，再退回「最后一个点之后的名字」（`org.gnome.Nautilus` → nautilus）
    let short = id.rsplit('.').next().unwrap_or(&id);

    for name in [id.as_str(), short] {
        let key = match name {
            "nautilus" | "org.gnome.nautilus" | "files" | "thunar" | "pcmanfm" | "dolphin" => {
                "finder"
            }
            "gnome-text-editor"
            | "gedit"
            | "kate"
            | "org.gnome.texteditor"
            | "code"
            | "code-oss"
            | "codium"
            | "zed"
            | "sublime_text"
            | "com.visualstudio.code" => "editor",
            "gnome-calculator" | "kcalc" | "org.gnome.calculator" => "calculator",
            "eog" | "loupe" | "org.gnome.loupe" | "org.gnome.eog" | "gwenview" => "preview",
            "gnome-settings"
            | "gnome-control-center"
            | "systemsettings"
            | "org.gnome.settings"
            | "pavucontrol"
            | "nm-connection-editor"
            | "blueman-manager" => "settings",
            "foot"
            | "alacritty"
            | "kitty"
            | "wezterm"
            | "org.wezfurlong.wezterm"
            | "gnome-terminal"
            | "konsole"
            | "xterm"
            | "xfce4-terminal"
            | "tilix" => "terminal",
            "gnome-calendar" | "org.gnome.calendar" | "gnome-clocks" => "calendar",
            "gnome-photos" | "org.gnome.photos" | "cheese" => "photos",
            // ElyOffice 的套件入口和各模块都归到同一个内置应用，窗口聚焦 / 标题 /
            // 启动台运行态都能对上；Dock 只放一个入口（现在是第 8 个）。
            "ely-mark" | "elyoffice" | "ely-office" | "ely-doc" | "ely-table" | "ely-show"
            | "ely-pdf" | "ely-mail" | "ely-tree" => "elyoffice",
            _ => continue,
        };
        return Some(key);
    }

    // 不是内置应用：按 `.desktop` 的 id 对一次（`firefox.desktop` ↔ `firefox`，
    // 也认 `org.mozilla.firefox` 这种反域名里的最后一段）。
    let desktop = DESKTOP_APPS.with(|list| {
        list.borrow().iter().find_map(|app| {
            let desktop_id = app.id.to_ascii_lowercase();
            let stem = desktop_id.strip_suffix(".desktop").unwrap_or(&desktop_id);
            // `.desktop` 自身也可能带反域名（`org.mozilla.firefox.desktop`），
            // 而 Wayland 客户端报的 app_id 常常只有 `firefox`。
            let tail = stem.rsplit('.').next().unwrap_or(stem);
            (id == desktop_id
                || id == stem
                || short == stem
                || short == desktop_id
                || short == tail)
                .then_some(app.key)
        })
    });
    if desktop.is_some() {
        return desktop;
    }

    None
}

// ── `.desktop` 应用（真实应用进 Dock） ──────────────────────────────────────
//
// Dock 原来是「一张硬编码的 macOS 应用表」：只有内置 key，外部应用最多在
// Spotlight 里能搜到、在 Dock 上没有位置。macOS 的 Dock 不是这样长的——装了什么
// 就能留什么，跑起来的应用也自己冒出来。
//
// 做法不是把整套 key 换成枚举（`Item` 是 `Copy`，`key: &'static str` 的假设
// 铺满了 dock / launchpad / 菜单命令 / 设置持久化），而是给 `.desktop` 的 id
// **造一个 `&'static str`**：`desktop:<id>`，用一次泄漏换掉全链路改造。应用目录
// 是有限的几百个，字符串也就几百条，换算下来比重构便宜得多，也不会跟现有
// 代码的 `Copy` 语义打架。

/// 外部应用 key 的前缀。持久化（`dock.items=`）也用它，人看一眼能认出来。
pub const DESKTOP_PREFIX: &str = "desktop:";

/// 用户从桌面拖进 Dock 的文件 / 文件夹。
///
/// macOS 的 Dock 右段本来就放得下文件夹（叠放）和文稿；这里的做法比接一整套
/// `Stack` 模型便宜：把绝对路径编进 key（`item:/home/a/项目`），`items()` 里
/// 照常算进布局与命中，点一下就用 Finder / 默认应用打开。路径里的冒号不参与
/// 拆分（Windows 盘符 `C:\` 也安全），只剥最前面的前缀。
pub const ITEM_PREFIX: &str = "item:";

/// 一个本地路径 → Dock 项 key（同一个路径只泄漏一次字符串）。
pub fn item_key(path: &std::path::Path) -> &'static str {
    intern(&format!("{ITEM_PREFIX}{}", path.display()))
}

/// Dock 项 key 还原成本地路径；不是自定义项就返回 `None`。
pub fn item_path(key: &str) -> Option<std::path::PathBuf> {
    key.strip_prefix(ITEM_PREFIX)
        .filter(|path| !path.is_empty())
        .map(std::path::PathBuf::from)
}

/// 这个 key 是不是「用户拖进来的文件 / 文件夹」。
pub fn is_item_key(key: &str) -> bool {
    key.starts_with(ITEM_PREFIX)
}

/// 一个装进 Dock 的外部应用。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopApp {
    /// `desktop:<id>`，内部化成 `&'static str`
    pub key: &'static str,
    /// `.desktop` 的 id（`firefox.desktop`）
    pub id: String,
    /// 显示名（已按语言挑好）
    pub name: &'static str,
    /// 图标文件（`.desktop` 解析出来的绝对路径）
    pub icon: Option<&'static str>,
}

thread_local! {
    /// 当前装了什么（由 `Event::Apps` 灌进来）。
    static DESKTOP_APPS: RefCell<Vec<DesktopApp>> = const { RefCell::new(Vec::new()) };
    /// 正在跑、但没固定的外部应用：Dock 临时给它们留位置。
    static DESKTOP_RUNNING: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
    /// 最近用过的应用（最多 5 个，最新的在前）。不包含已固定项与运行中的外部应用。
    static RECENT: RefCell<Vec<&'static str>> = const { RefCell::new(Vec::new()) };
    /// 下载文件夹的条目数缓存：Dock 每帧都画，不能每帧 `read_dir`。
    static FOLDER_COUNT: RefCell<Option<(Instant, usize)>> = const { RefCell::new(None) };
    /// 字符串池：同一个 id / 名字只泄漏一次。
    static INTERNED: RefCell<HashSet<&'static str>> = RefCell::new(HashSet::new());
}

/// Dock 最近应用段的上限（macOS 的「最近应用」默认也是 3–5 个）。
pub const MAX_RECENT: usize = 5;

/// Dock 叠放面板里的一项。
#[derive(Debug, Clone)]
pub struct StackEntry {
    pub path: std::path::PathBuf,
    pub name: String,
    pub is_dir: bool,
}

/// 展开中的 Dock 叠放。
#[derive(Debug, Clone)]
pub struct Stack {
    pub entries: Vec<StackEntry>,
    /// 文件夹里的总项数（面板最多列 12 项）
    pub total: usize,
    pub by: StackBy,
    /// 文件夹图标的屏幕横坐标：面板以它为中心，贴 Dock 上沿展开。
    pub anchor_x: f32,
}

/// 叠放面板一次最多列 12 项：4 列 × 3 行，正好是一屏内不用滚的高度。
pub const STACK_LIMIT: usize = 12;
/// 叠放面板宽度：4×72 的格子 + 3×8 的列距 + 左右 14 的内边距。
pub const STACK_WIDTH: f32 = 340.0;
/// 单格宽度。
const STACK_CELL_W: f32 = 72.0;

/// 一个可用作最近应用的 key：内置应用或已安装的外部应用。
fn is_app_key(key: &str) -> bool {
    key != "folder"
        && key != "trash"
        && key != "launchpad"
        && !is_item_key(key)
        && name_of(key).is_some()
}

/// 从设置里恢复最近应用。只保留仍然可用的 key，截到上限。
pub fn set_recent_apps(keys: &[String]) {
    let mut clean: Vec<&'static str> = Vec::new();
    for key in keys {
        let key = key.trim();
        let known = if let Some(known) = PINNABLE_APPS.iter().copied().find(|known| *known == key) {
            Some(known)
        } else {
            key.strip_prefix(DESKTOP_PREFIX)
                .filter(|id| !id.is_empty())
                .map(desktop_key)
        };
        let Some(known) = known else {
            continue;
        };
        if (is_app_key(known) || is_desktop_key(known)) && !clean.contains(&known) {
            clean.push(known);
        }
        if clean.len() == MAX_RECENT {
            break;
        }
    }
    RECENT.with(|recent| *recent.borrow_mut() = clean);
}

/// 记一次应用激活：去重、置顶、截到 5 个。
pub fn push_recent(key: &'static str) {
    if !is_app_key(key) {
        return;
    }
    RECENT.with(|recent| {
        let mut recent = recent.borrow_mut();
        recent.retain(|known| *known != key);
        recent.insert(0, key);
        recent.truncate(MAX_RECENT);
    });
}

/// 当前最近应用（拷贝，避免借用跨函数）。
pub fn recent_keys() -> Vec<&'static str> {
    RECENT.with(|recent| recent.borrow().clone())
}

/// 下载文件夹；和 Dock 的「下载」项、启动台文件夹保持一致。
pub fn folder_dir() -> std::path::PathBuf {
    crate::config::home()
        .map(|home| home.join("Downloads"))
        .unwrap_or_else(|| std::env::temp_dir())
}

/// 下载文件夹里可见条目的数量（供叠放角标用，2 秒缓存）。
pub fn folder_count() -> usize {
    let now = Instant::now();
    if let Some((stamp, count)) = FOLDER_COUNT.with(|cache| *cache.borrow())
        && now.duration_since(stamp).as_secs_f32() < 2.0
    {
        return count;
    }
    let count = std::fs::read_dir(folder_dir())
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
                .count()
        })
        .unwrap_or(0);
    FOLDER_COUNT.with(|cache| *cache.borrow_mut() = Some((now, count)));
    count
}

/// 下载文件夹的条目，按 Dock 叠放方式排序。
///
/// 返回 `(路径, 名字, 是否目录)`。只列可见条目；目录排在前、再按名字/日期，
/// 菜单里一眼能看出「哪些是文件夹」。
pub fn folder_entries(by: StackBy) -> Vec<(std::path::PathBuf, String, bool)> {
    let mut entries: Vec<(
        std::path::PathBuf,
        String,
        bool,
        Option<std::time::SystemTime>,
    )> = std::fs::read_dir(folder_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                return None;
            }
            let path = entry.path();
            let is_dir = entry.file_type().ok()?.is_dir();
            let modified = entry.metadata().ok().and_then(|meta| meta.modified().ok());
            Some((path, name, is_dir, modified))
        })
        .collect();

    match by {
        StackBy::Kind => entries.sort_by(|left, right| {
            let kind = |is_dir: bool, path: &std::path::Path| {
                if is_dir {
                    "0".to_string()
                } else {
                    format!(
                        "1{}",
                        path.extension()
                            .map(|ext| ext.to_string_lossy().to_lowercase())
                            .unwrap_or_default()
                    )
                }
            };
            kind(left.2, &left.0)
                .cmp(&kind(right.2, &right.0))
                .then_with(|| left.1.to_lowercase().cmp(&right.1.to_lowercase()))
        }),
        StackBy::Date => entries.sort_by(|left, right| {
            right
                .3
                .cmp(&left.3)
                .then_with(|| left.1.to_lowercase().cmp(&right.1.to_lowercase()))
        }),
    }

    entries
        .into_iter()
        .map(|(path, name, is_dir, _)| (path, name, is_dir))
        .collect()
}

/// 外部应用对应的 `.desktop` 文件（用于「在访达中显示」）。
///
/// `AppEntry` 只带 id，不带路径；按 XDG 的应用目录顺序找第一个存在的文件。
pub fn desktop_file_path(id: &str) -> Option<std::path::PathBuf> {
    let id = id.trim();
    if id.is_empty() {
        return None;
    }
    let file = if id.ends_with(".desktop") {
        id.to_string()
    } else {
        format!("{id}.desktop")
    };
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    if let Some(data) = std::env::var_os("XDG_DATA_HOME") {
        roots.push(std::path::PathBuf::from(data).join("applications"));
    }
    if let Some(home) = crate::config::home() {
        roots.push(home.join(".local/share/applications"));
        roots.push(home.join(".local/share/flatpak/exports/share/applications"));
    }
    roots.push(std::path::PathBuf::from("/usr/local/share/applications"));
    roots.push(std::path::PathBuf::from("/usr/share/applications"));
    roots.push(std::path::PathBuf::from(
        "/var/lib/flatpak/exports/share/applications",
    ));
    roots
        .into_iter()
        .map(|root| root.join(&file))
        .find(|path| path.is_file())
}

/// 把一个字符串变成进程内唯一的 `&'static str`。
///
/// 泄漏是有意的：这些字符串就是应用目录的投影，数量有上限（几百个名字），
/// 而且要和 `&'static str` 的旧接口兼容。
fn intern(text: &str) -> &'static str {
    INTERNED.with(|pool| {
        let mut pool = pool.borrow_mut();
        if let Some(found) = pool.get(text) {
            return *found;
        }
        let leaked: &'static str = Box::leak(text.to_string().into_boxed_str());
        pool.insert(leaked);
        leaked
    })
}

/// 外部应用的 key（`desktop:<id>`）
pub fn desktop_key(id: &str) -> &'static str {
    intern(&format!("{DESKTOP_PREFIX}{}", id.trim()))
}

/// 灌入应用目录（`Event::Apps`）。重复 id 只留第一条。
pub fn set_desktop_apps(apps: &[aqua_bridge::AppEntry]) {
    let mut catalog: Vec<DesktopApp> = Vec::with_capacity(apps.len());
    for app in apps {
        let id = app.id.trim();
        if id.is_empty() || catalog.iter().any(|known| known.id == id) {
            continue;
        }
        let name = if app.name.trim().is_empty() {
            id
        } else {
            app.name.trim()
        };
        catalog.push(DesktopApp {
            key: intern(&format!("{DESKTOP_PREFIX}{id}")),
            id: id.to_string(),
            name: intern(name),
            icon: app
                .icon_path
                .as_deref()
                .filter(|path| !path.trim().is_empty())
                .map(intern),
        });
    }
    // 名字排序：Dock 的「保留在程序坞」、启动台的新应用都按稳定顺序出现
    catalog.sort_by(|left, right| left.name.to_lowercase().cmp(&right.name.to_lowercase()));
    DESKTOP_APPS.with(|list| *list.borrow_mut() = catalog);
}

/// 当前装了什么（拷贝一份，避免调用方拿着借用跨函数）
pub fn desktop_apps() -> Vec<DesktopApp> {
    DESKTOP_APPS.with(|list| list.borrow().clone())
}

/// 按 key 找外部应用
pub fn desktop_app(key: &str) -> Option<DesktopApp> {
    if !is_desktop_key(key) {
        return None;
    }
    DESKTOP_APPS.with(|list| list.borrow().iter().find(|app| app.key == key).cloned())
}

/// 这个 key 是不是外部应用
pub fn is_desktop_key(key: &str) -> bool {
    key.starts_with(DESKTOP_PREFIX)
}

/// 外部应用的 id（启动 / 退出要用）
pub fn desktop_id(key: &str) -> Option<String> {
    desktop_app(key).map(|app| app.id)
}

/// 当前在跑的外部应用（`refresh_real_running` 从 niri 窗口算出来）。
pub fn set_running_desktop(keys: &[&'static str]) {
    let mut clean: Vec<&'static str> = Vec::new();
    for key in keys {
        if !clean.contains(key) {
            clean.push(*key);
        }
    }
    DESKTOP_RUNNING.with(|list| *list.borrow_mut() = clean);
}

/// 退出了一个：立刻从运行集合里摘掉（Dock 的临时图标要马上收）。
pub fn clear_running_desktop(key: &str) {
    DESKTOP_RUNNING.with(|list| list.borrow_mut().retain(|known| *known != key));
}

/// 全部已安装外部应用的 key（启动台用）
pub fn desktop_keys() -> Vec<&'static str> {
    DESKTOP_APPS.with(|list| list.borrow().iter().map(|app| app.key).collect())
}

/// Dock 条目
#[derive(Clone, Copy)]
pub struct Item {
    pub key: &'static str,
    pub name: &'static str,
    pub bytes: &'static [u8],
}

/// 可固定到 Dock 的应用（顺序即「添加应用」列表的默认顺序）。
///
/// 前 8 个是默认 Dock 项，后 5 个是内置但默认不在 Dock 上的应用；
/// 用户可以在 设置 → 桌面与程序坞 里任意增删 / 排序。
pub const PINNABLE_APPS: &[&str] = &[
    "finder",
    "launchpad",
    "photos",
    "calendar",
    "notes",
    "settings",
    "terminal",
    "elyoffice",
    "editor",
    "preview",
    "calculator",
    "shelf",
    "about",
    "help",
];

/// 默认 Dock 固定项（8 个应用）。
pub const DEFAULT_DOCK_KEYS: &[&str] = &[
    "finder",
    "launchpad",
    "photos",
    "calendar",
    "notes",
    "settings",
    "terminal",
    "elyoffice",
];

/// 应用名（中文, 英文）。与 Dock 当前顺序解耦：应用被移出 Dock 后，
/// 设置页 / Spotlight / 窗口标题仍然要能取到名字。
const APP_META: &[(&str, &str, &str)] = &[
    ("finder", "访达", "Finder"),
    ("launchpad", "启动台", "Launchpad"),
    ("photos", "照片", "Photos"),
    ("calendar", "日历", "Calendar"),
    ("notes", "备忘录", "Notes"),
    ("settings", "系统设置", "System Settings"),
    ("terminal", "终端", "Terminal"),
    ("elyoffice", "ElyOffice", "ElyOffice"),
    ("editor", "文本编辑", "TextEdit"),
    ("preview", "预览", "Preview"),
    ("calculator", "计算器", "Calculator"),
    ("shelf", "暂存架", "Shelf"),
    ("about", "关于本机", "About This Mac"),
    ("help", "帮助", "Help"),
];

thread_local! {
    /// 当前 Dock 固定项（只存应用 key；文件夹 / 废纸篓永远在末尾）。
    ///
    /// 线程本地而不是全局：`cargo test` 并行时各用例互不影响；
    /// 真实 UI 只活在一个线程上，`App::with_settings` 启动时设一次即可。
    static DOCK_KEYS: RefCell<Vec<&'static str>> =
        RefCell::new(DEFAULT_DOCK_KEYS.to_vec());
}

/// 应用 key 是否可固定；返回规范化的 key。
///
/// 内置应用按白名单；外部应用只要当前目录里还装着就允许（`desktop:<id>`）。
pub fn pinnable_key(key: &str) -> Option<&'static str> {
    let key = key.trim();
    if let Some(known) = PINNABLE_APPS.iter().copied().find(|known| *known == key) {
        return Some(known);
    }
    desktop_app(key).map(|app| app.key)
}

/// 设置 Dock 固定项：忽略未知 key 与重复项；允许空列表（只剩文件夹 / 废纸篓）。
///
/// 外部应用允许暂时不在目录里（服务层还没连上、U 盘里的 `.desktop` 暂时拔了）：
/// 先记下来，`items()` 在目录回来后再显示。启动早期就丢掉的话，用户固定过
/// 的应用会静默消失。
pub fn set_dock_keys(keys: &[String]) {
    let mut clean: Vec<&'static str> = Vec::new();
    for key in keys {
        let trimmed = key.trim();
        let known = if let Some(known) = PINNABLE_APPS
            .iter()
            .copied()
            .find(|known| *known == trimmed)
        {
            known
        } else if is_item_key(trimmed) {
            // 自定义项：路径本身就是身份。文件暂时不在（U 盘拔了）也先留着，
            // `items()` 会把它藏起来，插回去就回来。
            let Some(path) = trimmed
                .strip_prefix(ITEM_PREFIX)
                .filter(|path| !path.is_empty())
            else {
                continue;
            };
            item_key(std::path::Path::new(path))
        } else if let Some(id) = trimmed
            .strip_prefix(DESKTOP_PREFIX)
            .filter(|id| !id.is_empty())
        {
            desktop_key(id)
        } else {
            continue;
        };
        if !clean.contains(&known) {
            clean.push(known);
        }
    }
    DOCK_KEYS.with(|order| *order.borrow_mut() = clean);
}

/// 当前 Dock 固定项（不含文件夹 / 废纸篓）。
pub fn dock_keys() -> Vec<&'static str> {
    DOCK_KEYS.with(|order| order.borrow().clone())
}

/// Dock 条目（当前固定项 + 文件夹 + 废纸篓）
///
/// 用户明确移除了 Safari、信息、邮件、地图、FaceTime、电话、通讯录、Apple TV、
/// 音乐、Keynote、Pages、Numbers、App Store、游戏、iPhone 镜像、Siri、设计。
/// 名字是「中文, 英文」两列：Dock 气泡、启动台、菜单栏的应用菜单、窗口标题
/// 全都取这里，所以只要 `t()` 一换，整块桌面的应用名就一起换语言。
pub fn items() -> Vec<Item> {
    let mut keys = dock_keys();

    // 正在跑、但没固定的外部应用：macOS 会把它们临时放进 Dock，
    // 位置在分隔线左边（固定项之后）。
    for key in DESKTOP_RUNNING.with(|list| list.borrow().clone()) {
        if !keys.contains(&key) && desktop_app(key).is_some() {
            keys.push(key);
        }
    }

    // 固定了、但当前没装（或目录还没回来）的外部应用不占位：宁可少一项，
    // 也不要画一个点不开的空图标。自定义的文件 / 文件夹同理（U 盘拔掉后不占格）。
    keys.retain(|key| {
        if is_desktop_key(key) {
            desktop_app(key).is_some()
        } else if is_item_key(key) {
            item_path(key).is_some_and(|path| path.exists())
        } else {
            true
        }
    });

    // 最近应用：固定项 / 运行中应用之后、分隔线之前。已经出现在 Dock 上的
    // 不重复占位；空列表时整段消失（宽度、命中都跟着少一截）。
    for key in recent_keys() {
        if !keys.contains(&key) && is_app_key(key) {
            keys.push(key);
        }
    }

    keys.push("folder");
    keys.push("trash");

    keys.into_iter().map(item_for).collect()
}

/// 按 key 造一条 Dock 项（Dock / 启动台 / Spotlight 共用一份名字与图标）。
pub fn item_for(key: &'static str) -> Item {
    Item {
        key,
        name: name_of(key).unwrap_or(key),
        // 外部应用 / 自定义项的图标来自磁盘或内置文件夹图，这里留空，
        // 免得把 Finder 的图标当成它的 `bytes` 存着造成误会。
        bytes: if is_desktop_key(key) || is_item_key(key) {
            &[]
        } else {
            assets::dock_icon(key)
        },
    }
}

/// Dock / 启动台图标的句柄（内置走内嵌 PNG，外部应用走 `.desktop` 的图标文件）。
///
/// 必须走缓存：`Handle::from_bytes/from_path` 每次都发新 id，图集很快被占满。
pub fn icon_handle(key: &str) -> image::Handle {
    if is_desktop_key(key) {
        if let Some(path) = desktop_app(key).and_then(|app| app.icon) {
            return assets::path_handle(path);
        }
        // 没有图标的 `.desktop`：用一个中性的占位，别画成 Finder
        return assets::dock_handle("custom");
    }
    if is_item_key(key) {
        // 文件夹用 Dock 的文件夹图，文件用中性文稿占位；不按扩展名去解码缩略图，
        // Dock 每帧都会画，几十个文件同时求缩略图会把图集撑爆。
        let folder = item_path(key).is_some_and(|path| path.is_dir());
        return assets::dock_handle(if folder { "folder" } else { "custom" });
    }
    assets::dock_handle(key)
}

/// 应用名（Dock、启动台、Spotlight、窗口标题共用；与当前 Dock 顺序无关）
pub fn name_of(key: &str) -> Option<&'static str> {
    if key == "folder" {
        return Some(crate::i18n::t("下载", "Downloads"));
    }
    if key == "trash" {
        return Some(crate::i18n::t("废纸篓", "Trash"));
    }
    // 外部应用：名字来自 `.desktop`（`Name=`），已经是当前语言
    if is_desktop_key(key) {
        return desktop_app(key).map(|app| app.name);
    }
    // 自定义项：文件名（不带目录），没有文件名就退回整条路径
    if let Some(path) = item_path(key) {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        return Some(intern(&name));
    }

    APP_META
        .iter()
        .find(|(known, _, _)| *known == key)
        .map(|(_, zh, en)| crate::i18n::t(zh, en))
}

/// Spotlight 的额外检索词：应用名是英文/中文的一种，用户往往按另一种打。
///
/// 这些词只参与搜索，不改变菜单栏和 Dock 的显示名。
pub fn search_terms(key: &str) -> &'static [&'static str] {
    match key {
        "finder" => &["访达", "文件管理器", "file manager"],
        "launchpad" => &["启动台", "launcher"],
        "photos" => &["照片", "图库", "photo"],
        "calendar" => &["日历", "日程", "calendar"],
        "notes" => &["备忘录", "笔记", "note"],
        "settings" => &["系统设置", "设置", "偏好设置", "preferences"],
        "terminal" => &["终端", "terminal", "shell"],
        "folder" => &["下载", "downloads"],
        "trash" => &["废纸篓", "垃圾", "bin"],
        "editor" => &["文本编辑", "编辑器", "textedit", "text editor", "editor"],
        "preview" => &["预览", "看图", "quick look", "preview"],
        "calculator" => &["计算器", "calculator", "calc"],
        "shelf" => &["暂存架", "暂存", "shelf", "shelves"],
        "elyoffice" => &[
            "ElyOffice",
            "ely",
            "office",
            "办公",
            "文档",
            "word",
            "excel",
            "ppt",
            "pdf",
            "mail",
        ],
        "about" => &["关于本机", "关于", "about"],
        "help" => &["帮助", "help"],
        _ => &[],
    }
}

/// 应用是否命中搜索词（名称、key、英文/中文别名都算）。
pub fn matches_query(key: &str, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }

    name_of(key)
        .map(|name| name.to_lowercase().contains(&query))
        .unwrap_or(false)
        || key.to_lowercase().contains(&query)
        || search_terms(key)
            .iter()
            .any(|term| term.to_lowercase().contains(&query))
}

/// 不在 Dock 上、但必须能被 Spotlight 找到的内置应用。
pub const BUILTIN_APPS: &[&str] = &["editor", "preview", "calculator", "shelf", "about", "help"];

fn separator_after() -> usize {
    items().len().saturating_sub(2)
}

/// 分隔条占的槽宽（那条 1px 的线居中在槽里，槽宽才算进总宽）。
///
/// 固定 12 或 13：让整条 Dock 的总宽保持偶数。否则 1512 / 1600 宽屏居中会落在
/// x.5 上，复合和单视图各舍入到不同像素，图标边缘会差 1px。
/// 条目数随用户增删变化，所以这个补偿必须每帧按当前条目算。
fn separator_slot() -> f32 {
    let items = items().len() as f32;
    let base =
        metrics::DOCK_PAD * 2.0 + metrics::DOCK_ICON * items + 12.0 + metrics::DOCK_GAP * items;
    if (base.round() as i64) % 2 == 0 {
        12.0
    } else {
        13.0
    }
}

/// 计算每个子项的中心 x（与 Row 的 spacing/padding 对齐）
///
/// 分隔槽按 `separator_slot()` 算，不是那条 1px 的线本身：格子层里
/// `separator()` 占的就是整个槽宽。以前这里用 1px，后面两格（文件夹/废纸篓）
/// 的中心比真实格子偏左 10px，气泡和点击范围都会跟着偏。
fn centers(k: f32) -> Vec<f32> {
    let mut out = Vec::with_capacity(26);
    let mut left = metrics::DOCK_PAD * k;
    let separator_after = separator_after();
    let separator = separator_slot();

    for index in 0..items().len() {
        // 文件夹/废纸篓之前插入分隔线
        if index == separator_after {
            out.push(left + separator * k / 2.0);
            left += (separator + metrics::DOCK_GAP) * k;
        }

        out.push(left + metrics::DOCK_ICON * k / 2.0);
        left += (metrics::DOCK_ICON + metrics::DOCK_GAP) * k;
    }

    out
}

/// 高斯放大：`scale = 1 + (max-1)·gain·exp(-d²/(2σ²))`
///
/// `gain` 是动画淡入淡出的强度（0..1）：0 = 完全平铺，1 = 常态放大。
fn scale_at(center: f32, cursor: Option<f32>, k: f32, gain: f32) -> f32 {
    let Some(cx) = cursor else {
        return 1.0;
    };
    if gain <= 0.0 {
        return 1.0;
    }

    let d = (cx - center) / (metrics::DOCK_ICON * k);
    let sigma = metrics::DOCK_MAG_SIGMA;
    let raw =
        1.0 + (metrics::DOCK_MAX_SCALE - 1.0) * gain * (-(d * d) / (2.0 * sigma * sigma)).exp();

    raw.clamp(1.0, metrics::DOCK_MAX_SCALE)
}

/// 静止布局下指针停在哪个条目上（空档 / 分隔槽返回 `None`）。
///
/// 入参是 Dock 内容的局部 x。实际交互（悬停气泡 / 拖放落点 / 排序）要走
/// [`item_at_visual`]：Dock 放大后图标会变宽、整条会挪位，静止坐标只适合
/// 出图和单测。
pub fn item_at(local_x: f32, k: f32) -> Option<usize> {
    let k = k.clamp(0.75, 1.2);
    let centers = centers(k);
    // 两个图标的中缝算边界：超过就说明指针已经落在下一个格子上了
    let reach = (metrics::DOCK_ICON + metrics::DOCK_GAP) * k / 2.0;

    let mut best: Option<(usize, f32)> = None;
    for index in 0..items().len() {
        let slot = index + usize::from(index >= separator_after());
        let d = (centers[slot] - local_x).abs();
        if best.is_none_or(|(_, best_d)| d < best_d) {
            best = Some((index, d));
        }
    }

    best.filter(|(_, d)| *d <= reach).map(|(index, _)| index)
}

/// 玻璃条左右各能比设计宽度多长出来多少。
///
/// 上限是表面外扩（`surfaces::bleed(Kind::Dock)` 左右各 40）：再长就被缓冲边裁掉，
/// 而且合成器的模糊/投影是按整个表面矩形算的，多出去的部分会变成一圈看不见内容的
/// 磨砂边。留 2px 余量给圆角和抗锯齿。
pub const MAG_OVERHANG: f32 = 38.0;

/// 每个槽在这一帧的实际宽度（分隔槽恒为 12，图标按高斯放大算）。
fn slot_widths(k: f32, cursor: Option<f32>, gain: f32) -> Vec<f32> {
    let base = metrics::DOCK_ICON * k;
    let centers = centers(k);
    (0..centers.len())
        .map(|slot| {
            if slot == separator_after() {
                separator_slot() * k
            } else {
                base * scale_at(centers[slot], cursor, k, gain)
            }
        })
        .collect()
}

/// 玻璃条的自然宽度：内边距 + 所有槽 + 槽间固定 9 的缝。
fn natural_width(widths: &[f32], k: f32) -> f32 {
    let gaps = widths.len().saturating_sub(1) as f32;
    2.0 * metrics::DOCK_PAD * k + widths.iter().sum::<f32>() + metrics::DOCK_GAP * k * gaps
}

/// 从 `left` 起按宽度逐个落位（间隙恒定），返回每个槽的中心。
fn place(widths: &[f32], left: f32, k: f32) -> Vec<f32> {
    let mut out = Vec::with_capacity(widths.len());
    let mut edge = left;
    for (slot, width) in widths.iter().enumerate() {
        out.push(edge + width / 2.0);
        edge += width;
        if slot + 1 < widths.len() {
            edge += metrics::DOCK_GAP * k;
        }
    }
    out
}

/// 真长不下了（贴边放大 + 屏太窄）才收倍率：只收"多出来的那部分"，绝不低于 1×。
///
/// 与旧版的区别是**先让整条变宽**，宽到外扩上限还有富余才动手收倍率——
/// 旧版一上来就在 1152 的定宽里压缩间隙，所以贴边时图标会明显变小。
fn shrink_to_fit(widths: &[f32], max: f32, k: f32) -> Vec<f32> {
    let base = metrics::DOCK_ICON * k;
    let excess: f32 = widths
        .iter()
        .enumerate()
        .filter(|(slot, _)| *slot != separator_after())
        .map(|(_, w)| (w - base).max(0.0))
        .sum();
    if excess <= 0.01 {
        return widths.to_vec();
    }

    let natural = natural_width(widths, k);
    let keep = ((natural - max) / excess).clamp(0.0, 1.0);
    let f = 1.0 - keep;

    widths
        .iter()
        .enumerate()
        .map(|(slot, w)| {
            if slot == separator_after() {
                *w
            } else {
                base + (w - base) * f
            }
        })
        .collect()
}

/// 指针在 `cursor` 时整条 Dock 的样子：每槽宽度、每槽中心、玻璃条宽度。
///
/// 三个量一起返回是因为它们必须同源：图标按"这一帧的真实宽度"排，
/// 玻璃条按同一排的总长画，指针跨格时才不会出现"图标长出去了、条没跟上"。
fn layout(k: f32, cursor: Option<f32>, gain: f32) -> (Vec<f32>, Vec<f32>, f32) {
    layout_in(k, cursor, gain, width(k))
}

/// 竖向 Dock 也要按同一套「主轴线」排布：`extent` 是这条主轴的总长，
/// 左右停靠时换成屏幕可用高度；其他计算（槽宽 / 中心 / 收倍率）完全复用。
fn layout_in(k: f32, cursor: Option<f32>, gain: f32, extent: f32) -> (Vec<f32>, Vec<f32>, f32) {
    let mut widths = slot_widths(k, cursor, gain);
    let max = extent + 2.0 * MAG_OVERHANG;
    if natural_width(&widths, k) > max {
        widths = shrink_to_fit(&widths, max, k);
    }

    let strip = natural_width(&widths, k);
    // 整条居中：主轴起点先空出 (设计长 − 实际长)/2，再进内边距
    let left = (extent - strip) / 2.0 + metrics::DOCK_PAD * k;
    (place(&widths, left, k), widths, strip)
}

/// 指针追随的弹簧角频率（rad/s）：临界阻尼下约 120ms 到位，
/// 手感上"跟手"但不生硬——直接从指针算（旧版）会一格一格跳。
const SPRING_OMEGA: f32 = 26.0;
/// 放大强度的淡入速率（1/s）：进 Dock 约 90ms 长出来。
const GAIN_IN: f32 = 26.0;
/// 淡出速率：比淡入稍慢，缩回去更柔和（macOS 也是收得比放得慢，但都不到 200ms）。
const GAIN_OUT: f32 = 18.0;

/// Dock 放大的动画状态（指针驱动、不进业务状态）。
///
/// 三件事：
/// 1. 指针 x 用**临界阻尼弹簧**追，横扫时图标像波浪依次起伏，而不是逐格跳；
/// 2. 放大强度**淡入**（进 Dock 时图标"长"出来）；
/// 3. 指针离开时强度**淡出**，图标收回原状——旧版这里是一帧啪地缩回去。
///
/// 只在 `moving()` 为真时才让上层开 60fps tick，停下来就不画。
#[derive(Debug)]
pub struct DockAnim {
    /// 平滑后的指针 x（Dock 内容坐标系，含左内边距）
    x: f32,
    /// 指针目标位置；`None` = 指针不在 Dock 上
    target: Option<f32>,
    /// 放大强度 0..1
    gain: f32,
    /// 弹簧速度（px/s）
    velocity: f32,
    /// 上一帧时间；`None` = 等下一帧再起算 dt（避免把空闲期算成一大帧）
    last: Option<Instant>,
}

impl Default for DockAnim {
    fn default() -> Self {
        Self {
            x: 0.0,
            target: None,
            gain: 0.0,
            velocity: 0.0,
            last: None,
        }
    }
}

impl DockAnim {
    /// 指针进/出 Dock。刚进来时位置直接就位（否则图标会从上一次的位置滑过来），
    /// 只让强度做淡入。
    pub fn hover(&mut self, x: Option<f32>) {
        let was_idle = !self.moving();

        match x {
            Some(x) => {
                if self.target.is_none() {
                    self.x = x;
                    self.velocity = 0.0;
                }
                self.target = Some(x);
            }
            None => self.target = None,
        }

        if was_idle {
            self.last = None;
        }
    }

    /// 直接摆到"指针停在 x"的稳态（出图 / 截图验收用，跳过动画）。
    pub fn settle(&mut self, x: f32) {
        self.x = x;
        self.target = Some(x);
        self.gain = 1.0;
        self.velocity = 0.0;
        self.last = None;
    }

    /// 清空动画（关掉放大开关时用）。
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// 推进一步，返回是否还需要下一帧。
    pub fn advance(&mut self, now: Instant) -> bool {
        let dt = match self.last {
            Some(last) => {
                let raw = now
                    .saturating_duration_since(last)
                    .as_secs_f32()
                    .clamp(0.0, 0.05);
                // 慢放时把时间"走慢"：dt / 倍率，动画实际耗时就变成 N 倍
                raw / Self::time_scale()
            }
            None => 0.0,
        };
        self.last = Some(now);

        if dt > 0.0 {
            match self.target {
                Some(target) => {
                    // 临界阻尼弹簧：a = ω²(目标 − x) − 2ωv
                    let accel = SPRING_OMEGA * SPRING_OMEGA * (target - self.x)
                        - 2.0 * SPRING_OMEGA * self.velocity;
                    self.velocity += accel * dt;
                    self.x += self.velocity * dt;
                }
                None => self.velocity = 0.0,
            }

            let goal = if self.target.is_some() { 1.0 } else { 0.0 };
            let rate = if goal > self.gain { GAIN_IN } else { GAIN_OUT };
            self.gain += (goal - self.gain) * (1.0 - (-rate * dt).exp());
            // 2% 以内就收工：0.8 倍放大再差 2%，视觉上不到 1.6% 的尺寸差，看不出来，
            // 但能让 tick 早十几帧停掉（不白画）。
            if (goal - self.gain).abs() < 0.02 {
                self.gain = goal;
            }

            self.trace();
        }

        self.moving()
    }

    /// 调参用：`AQUA_TRACE_DOCK=1` 把每帧的 gain / x 落到 `dock-anim.log`
    /// （这个二进制是 windows_subsystem，stderr 看不到，只能写文件）。
    fn trace(&self) {
        use std::io::Write;
        if std::env::var_os("AQUA_TRACE_DOCK").is_none() {
            return;
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open("E:\\macos\\aqua-de\\dock-anim.log")
        {
            let _ = writeln!(file, "{:.4} {:.2} {:.1}", self.gain, self.x, self.velocity);
        }
    }

    /// 还在动吗（决定要不要继续开 60fps tick）。
    pub fn moving(&self) -> bool {
        let goal = if self.target.is_some() { 1.0 } else { 0.0 };
        let at_rest = match self.target {
            Some(target) => (target - self.x).abs() < 0.2 && self.velocity.abs() < 2.0,
            None => true,
        };
        !(at_rest && (goal - self.gain).abs() < 0.02)
    }

    /// 给高斯曲线用的指针位置（强度归零后就没必要了）。
    pub fn cursor(&self) -> Option<f32> {
        (self.gain > 0.0 || self.target.is_some()).then_some(self.x)
    }

    pub fn gain(&self) -> f32 {
        self.gain
    }

    /// 调试钩子：`AQUA_DOCK_ANIM=8` 把动画放慢 8 倍，方便截图抓中间帧。
    fn time_scale() -> f32 {
        static SCALE: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
        *SCALE.get_or_init(|| {
            std::env::var("AQUA_DOCK_ANIM")
                .ok()
                .and_then(|value| value.parse::<f32>().ok())
                .filter(|value| *value > 0.0)
                .unwrap_or(1.0)
        })
    }
}

pub fn view(app: &App) -> Element<'_, Message> {
    if app.settings.dock_position.is_vertical() {
        view_vertical(app)
    } else {
        view_horizontal(app)
    }
}

/// Dock 叠放的展开面板：全屏透明 overlay 上的一块 4×3 网格。
///
/// 面板本身没有单独的 layer surface，所以不受 Dock 那条 55px 高的表面限制；
/// 全屏的那层只画一块透明背板，点面板外就关（`DockStackClose`）。
pub fn stack_view(app: &App) -> Element<'_, Message> {
    let Some(stack) = &app.dock_stack else {
        return aqua_ui::gap(Length::Fill, Length::Fill).el();
    };
    let aqua = app.aqua;
    let palette = aqua.palette;

    let mut rows: Vec<Element<'_, Message>> = Vec::new();
    for (row_index, chunk) in stack.entries.chunks(4).enumerate() {
        let mut cells: Vec<Element<'_, Message>> = Vec::new();
        for (column, entry) in chunk.iter().enumerate() {
            let index = row_index * 4 + column;
            let hovered = app.dock_stack_hover == Some(index);
            let glyph = if entry.is_dir {
                aqua_ui::glyph::Sym::FOLDER
            } else if entry.path.extension().is_some_and(|ext| {
                matches!(
                    ext.to_string_lossy().to_ascii_lowercase().as_str(),
                    "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg"
                )
            }) {
                aqua_ui::glyph::Sym::GRID
            } else {
                aqua_ui::glyph::Sym::DOCUMENTS
            };
            let color = if entry.is_dir {
                palette.accent
            } else {
                palette.label_secondary
            };
            let icon = aqua_ui::glyph::sym_sized(glyph, 28.0, 44.0, color);
            let name = container(aqua_ui::label_ellipsis(
                entry.name.as_str(),
                TextStyle::Body,
                aqua.text(),
            ))
            .width(Length::Fixed(STACK_CELL_W))
            .align_x(Alignment::Center);
            let cell = column![icon, name]
                .spacing(4.0)
                .width(Length::Fixed(STACK_CELL_W))
                .align_x(Alignment::Center);
            let tile = container(cell)
                .padding([4.0, 2.0])
                .style(move |_theme| container::Style {
                    background: hovered.then(|| aqua_ui::glass::solid(palette.selection)),
                    border: iced::Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: aqua_theme::radius::ROW.into(),
                    },
                    ..container::Style::default()
                });
            cells.push(
                mouse_area(tile)
                    .on_press(Message::DockStackOpen(index))
                    .on_enter(Message::DockStackHover(Some(index)))
                    .on_exit(Message::DockStackHover(None))
                    .el(),
            );
        }
        rows.push(row(cells).spacing(8.0).el());
    }

    let header = row![
        label(
            crate::i18n::t("下载", "Downloads"),
            TextStyle::Headline,
            aqua.text()
        ),
        Space::new().width(Length::Fill),
        label(
            format!("{} {}", stack.total, crate::i18n::t("项", "items")),
            TextStyle::Body,
            palette.label_secondary
        )
    ]
    .align_y(Alignment::Center);

    let grid_height = if rows.is_empty() {
        72.0
    } else {
        rows.len() as f32 * 72.0 + (rows.len() as f32 - 1.0) * 8.0
    };
    let body: Element<'_, Message> = if rows.is_empty() {
        container(label(
            crate::i18n::t("文件夹为空", "Folder is empty"),
            TextStyle::Body,
            palette.label_secondary,
        ))
        .width(Length::Fill)
        .height(Length::Fixed(grid_height))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .el()
    } else {
        column(rows)
            .spacing(8.0)
            .height(Length::Fixed(grid_height))
            .el()
    };

    let footer = row![
        mouse_area(label(
            crate::i18n::t("打开下载文件夹", "Open Downloads"),
            TextStyle::Body,
            palette.accent,
        ))
        .on_press(Message::OpenDockFolder)
        .el(),
        Space::new().width(Length::Fill),
        mouse_area(label(
            crate::i18n::t("种类", "Kind"),
            TextStyle::Body,
            if stack.by == StackBy::Kind {
                palette.accent
            } else {
                palette.label_secondary
            },
        ))
        .on_press(Message::DockStackBy(StackBy::Kind))
        .el(),
        mouse_area(label(
            crate::i18n::t("日期", "Date"),
            TextStyle::Body,
            if stack.by == StackBy::Date {
                palette.accent
            } else {
                palette.label_secondary
            },
        ))
        .on_press(Message::DockStackBy(StackBy::Date))
        .el()
    ]
    .spacing(12.0)
    .align_y(Alignment::Center);

    let separator = container(aqua_ui::gap(Length::Fill, Length::Fixed(1.0)))
        .width(Length::Fill)
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(palette.separator)),
            ..container::Style::default()
        });

    let panel = container(
        column![header, separator, body, footer]
            .spacing(8.0)
            .width(Length::Fill),
    )
    .width(Length::Fixed(STACK_WIDTH))
    .padding(14.0)
    .style(move |_theme| {
        aqua_ui::glass::material(aqua, aqua_theme::radius::PANEL, aqua_theme::Elevation::Menu)
    });

    let (x, bottom_gap) = if app.settings.dock_position.is_vertical() {
        // 竖排 Dock：面板贴在 Dock 内侧，不压在图标上；垂直方向先贴底。
        let (dock_w, _) = surface_size(app);
        let x = if app.settings.dock_position == crate::config::DockPosition::Right {
            crate::app::view_w() - dock_w - STACK_WIDTH - 8.0
        } else {
            4.0 + dock_w + 8.0
        };
        (
            x.clamp(8.0, (crate::app::view_w() - STACK_WIDTH - 8.0).max(8.0)),
            8.0,
        )
    } else {
        // 底部 Dock：以点击的文件夹图标的 x 为中心，贴 Dock 上沿展开。
        let x = (stack.anchor_x - STACK_WIDTH / 2.0)
            .clamp(8.0, (crate::app::view_w() - STACK_WIDTH - 8.0).max(8.0));
        let gap = metrics::DOCK_MARGIN_BOTTOM + height(app.settings.dock_scale) + 20.0;
        (x, gap)
    };

    // 透明背板吞掉面板外的点击；面板自己在上层，格子 / 按钮先命中。
    let backdrop = mouse_area(
        container(Space::new())
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .on_press(Message::DockStackClose)
    .el();
    // 贴 Dock 上沿：用 `align_y(End)` + 底部留 Dock 高度，比按屏幕高度算 y 稳，
    // 换分辨率或 Dock 缩放都不会把面板算到半空中。
    let positioned = container(row![Space::new().width(Length::Fixed(x)), panel])
        .width(Length::Fill)
        .height(Length::Fill)
        .align_y(Alignment::End)
        .padding(Padding {
            top: 0.0,
            right: 0.0,
            bottom: bottom_gap,
            left: 0.0,
        });

    stack![backdrop, positioned].el()
}

fn view_horizontal(app: &App) -> Element<'_, Message> {
    let aqua = app.aqua;
    let k = app.settings.dock_scale.clamp(0.75, 1.2);
    let items = items();
    let base = metrics::DOCK_ICON * k;
    let bar_h = metrics::DOCK_HEIGHT * k;
    // 底部 Dock 的内容比玻璃条高一截：上面那段给放大图标与悬停气泡
    let total = content_height(k);

    let mut children: Vec<Element<'_, Message>> = Vec::with_capacity(26);
    let mut handles: Vec<image::Handle> = Vec::with_capacity(items.len());
    let mut dots: Vec<bool> = Vec::with_capacity(items.len());
    let mut badges: Vec<bool> = Vec::with_capacity(items.len());
    let mut stacks: Vec<usize> = Vec::with_capacity(items.len());

    // 放大可以在设置里关掉；关掉后高斯曲线不再吃指针位置
    let (cursor, gain) = if app.settings.magnify && !app.settings.reduce_motion {
        (app.dock_anim.cursor(), app.dock_anim.gain())
    } else {
        (None, 0.0)
    };

    for (index, item) in items.iter().enumerate() {
        if index == separator_after() {
            children.push(separator(k));
        }

        let center = centers(k)[index + usize::from(index >= separator_after())];
        let running = app.dock_running(index);

        // 用缓存过的 handle：`Handle::from_bytes` 每次都发一个新 id，
        // iced 的图片缓存按 id 命中，等于每帧把十来个 PNG 重新解码一遍。
        handles.push(icon_handle(item.key));
        dots.push(running);
        // 废纸篓非空时右上角一颗红点（macOS 用「满篓」图标，我们没那张素材，
        // 但状态必须看得见；三秒内由 App::Tick 刷新）。
        badges.push(item.key == "trash" && app.trash_nonempty);
        stacks.push(if item.key == "folder" {
            folder_count()
        } else {
            0
        });
        children.push(cell(app, *item, index, center - base / 2.0, k));
    }

    // 放大时整条按真实宽度变宽（间隙保持 9），长不下才收倍率——
    // 和 macOS 一样：图标长大、条跟着长，而不是把邻居挤扁。
    let (arranged, sizes_all, strip) = layout(k, cursor, gain);
    let separator_x = arranged[separator_after()];
    let xs: Vec<f32> = arranged
        .into_iter()
        .enumerate()
        .filter(|(slot, _)| *slot != separator_after())
        .map(|(_, x)| x)
        .collect();
    let sizes: Vec<f32> = sizes_all
        .iter()
        .enumerate()
        .filter(|(slot, _)| *slot != separator_after())
        .map(|(_, w)| *w)
        .collect();

    // 应用名气泡：位置跟放大后的图标走（图标长上去、气泡继续踩在它头顶）。
    // 只在指针停够 `BUBBLE_DELAY` 之后才露（见 `App::dock_bubble`）。
    //
    // 拖动图标离开 Dock 时换成「移出程序坞」的红色提示：是松手就删的最后确认。
    let removing = app
        .dock_drag
        .as_ref()
        .is_some_and(|drag| drag.moved && drag.removing);
    let bubble: Element<'_, Message> = if removing {
        let top = total - (metrics::DOCK_DOT + metrics::DOCK_DOT_GAP) * k - metrics::DOCK_ICON * k;
        aqua_ui::Offset::above(remove_bubble(), width(k) / 2.0, top - BUBBLE_GAP).el()
    } else {
        match app.dock_bubble.and_then(|index| {
            let item = items.get(index)?;
            let side = sizes.get(index).copied().unwrap_or(base);
            let top = total - (metrics::DOCK_DOT + metrics::DOCK_DOT_GAP) * k - side;
            Some((item.name, index, xs.get(index).copied().unwrap_or(0.0), top))
        }) {
            Some((name, index, center, top)) => {
                // 气泡是单行文字，仍夹在表面里，边缘图标上的字不会被裁掉
                let bubble = name_bubble(app, index, name);
                let half = bubble_width(app, index) / 2.0;
                let max_x = (width(k) - half - 4.0).max(half + 4.0);
                let center = center.clamp(half + 4.0, max_x);
                aqua_ui::Offset::above(bubble, center, top - BUBBLE_GAP).el()
            }
            None => aqua_ui::gap(Length::Fixed(0.0), Length::Fixed(0.0)).el(),
        }
    };

    // 玻璃条也交给 `DockStrip` 画。原因和图标一样：iced 的布局会把超过父容器
    // 宽度的东西夹回 1152（`Limits::width` 里 `amount.min(max)`），无论
    // `Length::Fixed(strip)` 还是负内边距都推不出这条 40px 的外扩——
    // 放大时条只会被整体推歪、并不会变宽（本地出图抓到的就是这个）。
    // 所以整条宽度只在 `DockStrip::draw` 里落地，静止时 strip == width，
    // 画出来和原来那条玻璃条逐像素一致。
    let glass =
        aqua_ui::glass::dark_material(aqua, metrics::DOCK_RADIUS, aqua_theme::Elevation::Menu);

    let bounce = if app.settings.reduce_motion {
        None
    } else {
        app.dock_bounce.and_then(|(index, since)| {
            let t = since.elapsed().as_secs_f32() / BOUNCE_DURATION.as_secs_f32();
            (t < 1.0).then(|| (index, (t * std::f32::consts::PI).sin() * 14.0 * k))
        })
    };

    let strip_widget = DockStrip {
        handles,
        centers: xs,
        sizes,
        dots,
        badges,
        stacks,
        bounce,
        focus: (app.focus_area == Some(crate::app::FocusArea::Dock)).then_some(app.focus_index),
        focus_color: aqua.palette.focus_ring,
        separator: separator_x,
        k,
        bottom: total - (metrics::DOCK_DOT + metrics::DOCK_DOT_GAP) * k,
        height: total,
        glass,
        bar_left: (width(k) - strip) / 2.0,
        bar_w: strip,
        bar_h,
    };

    // 点击/悬停还是交给透明的格子（顶层），玻璃条在最底层，图标夹在中间
    let cells = row(children)
        .spacing(metrics::DOCK_GAP * k)
        .padding(Padding {
            top: metrics::DOCK_PAD * k,
            right: metrics::DOCK_PAD * k,
            bottom: 0.0,
            left: metrics::DOCK_PAD * k,
        })
        .height(Length::Fixed(total))
        .align_y(Alignment::End);

    // 整条 Dock 的透明命中层：格子之间的 9px 缝和玻璃边缘也能算「指针还在
    // Dock 上」，否则横扫时逐格 exit 会把自动隐藏的 Dock 收回去。
    let hover = mouse_area(
        container(aqua_ui::gap(Length::Fill, Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill),
    )
    .on_move(|point: Point| Message::DockHover(Some(point.x)))
    .on_exit(Message::DockHover(None))
    .el();

    // 气泡压在命中层上面（它本身不吃点击，只负责显示）；格子仍在最顶层。
    stack![strip_widget.el(), hover, bubble, cells.el()]
        .width(Length::Fixed(width(k)))
        .height(Length::Fixed(total))
        .el()
}

/// 左 / 右停靠：把同一套主轴排布竖过来，图标在玻璃条里从上往下排。
/// 放大仍然只沿主轴（纵向）发生，玻璃条跟着变长；横向厚度保持 85。
fn view_vertical(app: &App) -> Element<'_, Message> {
    let aqua = app.aqua;
    let k = app.settings.dock_scale.clamp(0.75, 1.2);
    let items = items();
    let base = metrics::DOCK_ICON * k;
    let cross = height(k);
    let bar_cross = metrics::DOCK_HEIGHT * k;
    let total = extent(k, true);
    let right = app.settings.dock_position == crate::config::DockPosition::Right;

    let mut children: Vec<Element<'_, Message>> = Vec::with_capacity(26);
    let mut handles: Vec<image::Handle> = Vec::with_capacity(items.len());
    let mut dots: Vec<bool> = Vec::with_capacity(items.len());
    let mut badges: Vec<bool> = Vec::with_capacity(items.len());
    let mut stacks: Vec<usize> = Vec::with_capacity(items.len());

    let (cursor, gain) = if app.settings.magnify && !app.settings.reduce_motion {
        (app.dock_anim.cursor(), app.dock_anim.gain())
    } else {
        (None, 0.0)
    };

    for (index, item) in items.iter().enumerate() {
        if index == separator_after() {
            children.push(separator_vertical(k, cross));
        }

        let center = centers(k)[index + usize::from(index >= separator_after())];
        let running = app.dock_running(index);

        handles.push(icon_handle(item.key));
        dots.push(running);
        badges.push(item.key == "trash" && app.trash_nonempty);
        stacks.push(if item.key == "folder" {
            folder_count()
        } else {
            0
        });
        children.push(cell_vertical(
            app,
            *item,
            index,
            center - base / 2.0,
            k,
            cross,
        ));
    }

    let (arranged, sizes_all, strip) = layout_in(k, cursor, gain, total);
    let separator_y = arranged[separator_after()];
    let ys: Vec<f32> = arranged
        .into_iter()
        .enumerate()
        .filter(|(slot, _)| *slot != separator_after())
        .map(|(_, y)| y)
        .collect();
    let sizes: Vec<f32> = sizes_all
        .iter()
        .enumerate()
        .filter(|(slot, _)| *slot != separator_after())
        .map(|(_, w)| *w)
        .collect();

    // 气泡还是踩在图标「头顶」：竖向 Dock 里会压住上一个图标，
    // 但只在指针停 500ms 后出现，先保证不额外引入一套侧向锚点。
    // 拖出去时换成「移出程序坞」：竖 Dock 里贴在玻璃条中线下沿，保证看得见。
    let removing = app
        .dock_drag
        .as_ref()
        .is_some_and(|drag| drag.moved && drag.removing);
    let bubble: Element<'_, Message> = if removing {
        let bar_top = ((total - strip) / 2.0).max(0.0);
        aqua_ui::Offset::above(
            remove_bubble(),
            cross / 2.0,
            bar_top + metrics::DOCK_HEIGHT * k / 2.0,
        )
        .el()
    } else {
        match app.dock_bubble.and_then(|index| {
            let item = items.get(index)?;
            let side = sizes.get(index).copied().unwrap_or(base);
            let top = ys.get(index).copied().unwrap_or(0.0) - side / 2.0 - BUBBLE_GAP;
            Some((item.name, index, cross / 2.0, top))
        }) {
            Some((name, index, center, top)) => {
                aqua_ui::Offset::above(name_bubble(app, index, name), center, top).el()
            }
            None => aqua_ui::gap(Length::Fixed(0.0), Length::Fixed(0.0)).el(),
        }
    };

    let glass =
        aqua_ui::glass::dark_material(aqua, metrics::DOCK_RADIUS, aqua_theme::Elevation::Menu);
    let bounce = if app.settings.reduce_motion {
        None
    } else {
        app.dock_bounce.and_then(|(index, since)| {
            let t = since.elapsed().as_secs_f32() / BOUNCE_DURATION.as_secs_f32();
            (t < 1.0).then(|| (index, (t * std::f32::consts::PI).sin() * 14.0 * k))
        })
    };

    let strip_widget = DockStripVertical {
        handles,
        centers: ys,
        sizes,
        dots,
        badges,
        stacks,
        bounce,
        focus: (app.focus_area == Some(crate::app::FocusArea::Dock)).then_some(app.focus_index),
        focus_color: aqua.palette.focus_ring,
        separator: separator_y,
        k,
        cross,
        bar_cross,
        bar_main_left: (total - strip) / 2.0,
        bar_main: strip,
        dot_cross: if right {
            cross - bar_cross + metrics::DOCK_DOT_GAP * k + metrics::DOCK_DOT * k
        } else {
            bar_cross - metrics::DOCK_DOT_GAP * k - metrics::DOCK_DOT * k
        },
        right,
        glass,
    };

    // 玻璃条在表面里是居中的，透明命中格也必须跟着下移；
    // 否则图在屏幕中间、命中区却贴在顶部，悬停 / 点击全对不上。
    let bar_top = ((total - strip) / 2.0).max(0.0);
    let cells = column(children)
        .spacing(metrics::DOCK_GAP * k)
        .padding(Padding {
            top: bar_top + metrics::DOCK_PAD * k,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        })
        .width(Length::Fixed(cross))
        .height(Length::Fixed(total))
        .align_x(Alignment::Center);

    let hover = mouse_area(
        container(aqua_ui::gap(Length::Fill, Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill),
    )
    // DockHover / item_at 用的是「内容坐标」（从玻璃条起点算），
    // 这里把表面的绝对 y 减回内容坐标。
    .on_move(move |point: Point| Message::DockHover(Some(point.y - bar_top)))
    .on_exit(Message::DockHover(None))
    .el();

    stack![strip_widget.el(), bubble, hover, cells.el()]
        .width(Length::Fixed(cross))
        .height(Length::Fixed(total))
        .el()
}

/// 指针要在一个图标上停这么久才弹应用名气泡（macOS 也是延迟后弹，横扫 Dock 时不闪）。
pub const BUBBLE_DELAY: std::time::Duration = std::time::Duration::from_millis(500);

/// 点 Dock 的弹跳时长（只做一次上抛，不做落地二次弹）。
pub const BOUNCE_DURATION: std::time::Duration = std::time::Duration::from_millis(600);

/// 气泡底边和图标顶之间留的缝
const BUBBLE_GAP: f32 = 7.0;

/// 拖出 Dock 时的「移出程序坞」提示（红色实底，松手就删）。
fn remove_bubble<'a>() -> Element<'a, Message> {
    container(label(
        crate::i18n::t("移出程序坞", "Remove from Dock"),
        TextStyle::Subheadline,
        Color::WHITE,
    ))
    .padding(Padding {
        top: 3.0,
        right: 9.0,
        bottom: 3.0,
        left: 9.0,
    })
    .style(|_theme| container::Style {
        // 系统红只有一处来源：`status::DANGER`（和低电量、录制点同一个红）
        background: Some(aqua_ui::glass::solid(aqua_theme::status::DANGER)),
        border: iced::Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.24),
            width: 1.0,
            radius: 6.0.into(),
        },
        ..container::Style::default()
    })
    .el()
}

/// Dock 里能看到的一扇窗口（内置窗口；真实窗口仍走 niri）。
#[derive(Clone, Debug)]
pub struct DockWindow {
    pub id: u64,
    pub title: String,
    pub minimized: bool,
}

/// 某个 Dock 项背后的窗口，按叠放自上而下。收进黄灯的也列出来——
/// 点卡片就是还原，和 macOS 的窗口列表一致。
pub fn dock_windows(app: &App, key: &str) -> Vec<DockWindow> {
    app.windows
        .iter()
        .rev()
        .filter(|model| model.app == key && !model.anim.closing())
        .map(|model| DockWindow {
            id: model.id,
            title: model.title(),
            minimized: model.minimized,
        })
        .collect()
}

/// 应用名气泡本体。
///
/// 只报应用名（有窗口时补一句「N 个窗口 · 标题」）。曾经这里摆过
/// 「缩略图 + 标题」的窗口卡，但 Dock 不是 Windows 任务栏：一块悬停就弹出来的
/// 小窗会盖住 Dock 上沿和下面的窗口，也让「移到图标上等一下」变成误触。
/// 窗口切换交给点 Dock 图标 / 菜单栏「窗口」菜单。
fn name_bubble<'a>(app: &'a crate::app::App, index: usize, name: &'a str) -> Element<'a, Message> {
    let line = bubble_line(app, index, name);
    container(label(line, TextStyle::Subheadline, Color::WHITE))
        .padding(Padding {
            top: 3.0,
            right: 9.0,
            bottom: 3.0,
            left: 9.0,
        })
        .style(|_theme| container::Style {
            background: Some(aqua_ui::glass::solid(Color::from_rgba(
                0.13, 0.13, 0.15, 0.92,
            ))),
            border: iced::Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.16),
                width: 1.0,
                radius: 6.0.into(),
            },
            ..container::Style::default()
        })
        .el()
}

/// 气泡里那一行字：应用名 + 窗口数 / 最近一扇窗口的标题。
fn bubble_line(app: &App, index: usize, name: &str) -> String {
    let Some(item) = items().get(index).copied() else {
        return name.to_string();
    };
    let windows = dock_windows(app, item.key);
    let extra = match windows.as_slice() {
        [] => String::new(),
        [only] => format!(" · {}", only.title),
        [first, ..] => format!(" · {} 个窗口 · {}", windows.len(), first.title),
    };
    let mut line = format!("{name}{extra}");
    if line.chars().count() > 52 {
        line = format!("{}…", line.chars().take(52).collect::<String>());
    }
    line
}

/// 气泡的估算宽度（用来把它夹在 Dock 表面里，边缘图标上的字不会被裁掉）。
fn bubble_width(app: &App, index: usize) -> f32 {
    let Some(item) = items().get(index).copied() else {
        return 0.0;
    };
    // 文字气泡：按字符估宽（中英文都按 7px 算，宁可高估）
    let chars = bubble_line(app, index, item.name).chars().count();
    (chars.min(52) as f32 * 7.0 + 18.0).clamp(60.0, 380.0)
}

/// Dock 的图标层：按放大系数直接画（可以超出槽位，甚至向上越过玻璃条）。
struct DockStrip {
    handles: Vec<image::Handle>,
    centers: Vec<f32>,
    /// 这一帧每个图标的实际边长（高斯算出来的，贴边时会收一点）
    sizes: Vec<f32>,
    /// 哪些图标在运行（指示点跟着图标走）
    dots: Vec<bool>,
    /// 哪些图标要右上角红点（目前只有非空废纸篓）
    badges: Vec<bool>,
    /// 文件夹叠放：条目数大于 0 时，在图标后面画 2 层错位卡
    stacks: Vec<usize>,
    /// 正在弹跳的图标：`(下标, 向上偏移)`；只抬图标，不动命中格和指示点
    bounce: Option<(usize, f32)>,
    /// 键盘焦点图标（⌃F3 进入 Dock 后 ←→ 走）；画 2px 强调色环
    focus: Option<usize>,
    focus_color: iced::Color,
    /// 分隔线中心（内容坐标，跟着重排一起挪）
    separator: f32,
    /// 与图标同一套缩放系数，给指示点用
    k: f32,
    /// 图标底边到内容顶边的距离（底下留指示点那一条）
    bottom: f32,
    height: f32,
    /// 玻璃条的样式（渐变 + 边框 + 投影），和菜单栏那套玻璃同源
    glass: container::Style,
    /// 玻璃条左缘（内容坐标；放大时会是负数，往左右各外扩一点）
    bar_left: f32,
    /// 玻璃条宽度（跟着放大一起长，静止时正好等于设计宽 1152）
    bar_w: f32,
    bar_h: f32,
}

/// 竖向 Dock 的图标层：主轴是 y，横向厚度固定；和横向版分开画，
/// 避免把所有 `bottom/left` 语义拧成一套容易看错的坐标。
struct DockStripVertical {
    handles: Vec<image::Handle>,
    centers: Vec<f32>,
    sizes: Vec<f32>,
    dots: Vec<bool>,
    badges: Vec<bool>,
    /// 文件夹叠放：条目数大于 0 时，在图标后面画 2 层错位卡
    stacks: Vec<usize>,
    /// `(下标, 向屏幕内弹出的横向偏移)`；左右方向由 `right` 决定符号
    bounce: Option<(usize, f32)>,
    /// 键盘焦点图标（竖向 Dock）
    focus: Option<usize>,
    focus_color: iced::Color,
    separator: f32,
    k: f32,
    /// 表面厚度（85），也是 stack 的宽
    cross: f32,
    /// 玻璃条厚度（55）
    bar_cross: f32,
    /// 玻璃条主轴起点（放大时会小于 0）
    bar_main_left: f32,
    /// 玻璃条主轴长度（静止时等于表面主轴长）
    bar_main: f32,
    /// 运行指示点的中心 x
    dot_cross: f32,
    right: bool,
    glass: container::Style,
}

/// 文件夹叠放：在图标后面画两层错位卡片，露出左上角的「一摞」边缘。
///
/// 只画轮廓，不碰图标本身；数量为 0 的普通条目直接跳过。
fn draw_stack_layers(renderer: &mut iced::Renderer, rect: Rectangle, count: usize) {
    if count == 0 {
        return;
    }
    for layer in (1..=2).rev() {
        let offset = layer as f32 * 2.0;
        let bounds = Rectangle::new(Point::new(rect.x - offset, rect.y - offset), rect.size());
        renderer.fill_quad(
            iced::advanced::renderer::Quad {
                bounds,
                border: iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: aqua_theme::radius::CARD.into(),
                },
                shadow: iced::Shadow::default(),
                snap: true,
            },
            Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.10 + layer as f32 * 0.04)),
        );
    }
}

impl iced::advanced::widget::Meta for DockStripVertical {}

impl iced::advanced::Widget<Message, iced::Theme, iced::Renderer> for DockStripVertical {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(self.cross), Length::Fill)
    }

    fn layout(&mut self, tree: &mut Tree, _renderer: &iced::Renderer, limits: &layout::Limits) {
        tree.size = layout::atomic(limits, Length::Fixed(self.cross), Length::Fill);
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &iced_renderer::Style,
        layout: Layout,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        use iced::advanced::image::Renderer as _;

        let bounds = layout.bounds();
        let bar_x = if self.right {
            bounds.x + self.cross - self.bar_cross
        } else {
            bounds.x
        };
        renderer.fill_quad(
            iced::advanced::renderer::Quad {
                bounds: Rectangle::new(
                    Point::new(bar_x, bounds.y + self.bar_main_left),
                    Size::new(self.bar_cross, self.bar_main),
                ),
                border: self.glass.border,
                shadow: self.glass.shadow,
                snap: self.glass.snap,
            },
            self.glass
                .background
                .unwrap_or(Background::Color(Color::TRANSPARENT)),
        );

        let bar_center = if self.right {
            bounds.x + self.cross - self.bar_cross / 2.0
        } else {
            bounds.x + self.bar_cross / 2.0
        };
        let sep_w = metrics::DOCK_SEPARATOR_H * self.k;
        let sep_h = metrics::DOCK_SEPARATOR_W * self.k;
        renderer.fill_quad(
            iced::advanced::renderer::Quad {
                bounds: Rectangle::new(
                    Point::new(
                        bar_center - sep_w / 2.0,
                        bounds.y + self.separator - sep_h / 2.0,
                    ),
                    Size::new(sep_w, sep_h),
                ),
                border: iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 0.0.into(),
                },
                shadow: iced::Shadow::default(),
                snap: true,
            },
            Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.22)),
        );

        for (index, handle) in self.handles.iter().enumerate() {
            let side = self.sizes[index];
            let lift = self
                .bounce
                .filter(|(bounced, _)| *bounced == index)
                .map(|(_, offset)| offset)
                .unwrap_or(0.0);
            let dx = if self.right { -lift } else { lift };
            let rect = Rectangle::new(
                Point::new(
                    bar_center - side / 2.0 + dx,
                    bounds.y + self.centers[index] - side / 2.0,
                ),
                Size::new(side, side),
            );
            draw_stack_layers(renderer, rect, self.stacks[index]);
            renderer.draw_image(
                iced::advanced::image::Image::new(handle.clone()),
                rect,
                rect,
            );
        }

        // 键盘焦点：图标外圈 2px 强调色，比放大/悬停的视觉都轻，但不会被漏看。
        if let Some(index) = self.focus
            && let (Some(side), Some(center)) = (
                self.sizes.get(index).copied(),
                self.centers.get(index).copied(),
            )
        {
            let ring = Rectangle::new(
                Point::new(
                    bar_center - side / 2.0 - 2.0,
                    bounds.y + center - side / 2.0 - 2.0,
                ),
                Size::new(side + 4.0, side + 4.0),
            );
            renderer.fill_quad(
                iced::advanced::renderer::Quad {
                    bounds: ring,
                    border: iced::Border {
                        color: self.focus_color,
                        width: 2.0,
                        radius: 10.0.into(),
                    },
                    shadow: iced::Shadow::default(),
                    snap: true,
                },
                Background::Color(Color::TRANSPARENT),
            );
        }

        for (index, badge) in self.badges.iter().enumerate() {
            if !badge {
                continue;
            }
            let side = self.sizes[index];
            let radius = (side * 0.11).clamp(3.0, 8.0);
            let rect = Rectangle::new(
                Point::new(
                    bar_center + side * 0.34,
                    bounds.y + self.centers[index] - side / 2.0 + side * 0.12,
                ),
                Size::new(radius * 2.0, radius * 2.0),
            );
            renderer.fill_quad(
                iced::advanced::renderer::Quad {
                    bounds: rect,
                    border: iced::Border {
                        color: Color::from_rgba(1.0, 1.0, 1.0, 0.85),
                        width: 1.0,
                        radius: radius.into(),
                    },
                    shadow: iced::Shadow::default(),
                    snap: true,
                },
                Background::Color(aqua_theme::status::DANGER),
            );
        }

        let dot = metrics::DOCK_DOT * self.k;
        for (index, running) in self.dots.iter().enumerate() {
            if !running {
                continue;
            }
            let rect = Rectangle::new(
                Point::new(
                    self.dot_cross - dot / 2.0,
                    bounds.y + self.centers[index] - dot / 2.0,
                ),
                Size::new(dot, dot),
            );
            renderer.fill_quad(
                iced::advanced::renderer::Quad {
                    bounds: rect,
                    border: iced::Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: (dot / 2.0).into(),
                    },
                    shadow: iced::Shadow::default(),
                    snap: true,
                },
                Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.62)),
            );
        }
    }
}

fn cell_vertical<'a>(
    app: &App,
    _item: Item,
    index: usize,
    top: f32,
    k: f32,
    cross: f32,
) -> Element<'a, Message> {
    let base = metrics::DOCK_ICON * k;
    let bar_cross = metrics::DOCK_HEIGHT * k;
    let right = app.settings.dock_position == crate::config::DockPosition::Right;

    let slot = aqua_ui::gap(Length::Fixed(bar_cross), Length::Fixed(base));
    let frame = container(slot)
        .width(Length::Fixed(cross))
        .height(Length::Fixed(base))
        .align_x(if right {
            Alignment::End
        } else {
            Alignment::Start
        })
        .align_y(Alignment::Center);

    mouse_area(frame)
        .on_press(Message::DockPressStart(index))
        .on_release(Message::DockRelease)
        .on_right_press(Message::DockContext(index))
        .on_move(move |point: Point| Message::DockHover(Some(point.y + top)))
        .on_exit(Message::DockHover(None))
        .interaction(iced::mouse::Interaction::Pointer)
        .el()
}

fn separator_vertical<'a>(k: f32, cross: f32) -> Element<'a, Message> {
    aqua_ui::gap(Length::Fixed(cross), Length::Fixed(separator_slot() * k)).el()
}

impl iced::advanced::widget::Meta for DockStrip {}

impl iced::advanced::Widget<Message, iced::Theme, iced::Renderer> for DockStrip {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fixed(self.height))
    }

    fn layout(&mut self, tree: &mut Tree, _renderer: &iced::Renderer, limits: &layout::Limits) {
        tree.size = layout::atomic(limits, Length::Fill, Length::Fixed(self.height));
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &iced_renderer::Style,
        layout: Layout,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        use iced::advanced::image::Renderer as _;

        let bounds = layout.bounds();

        renderer.fill_quad(
            iced::advanced::renderer::Quad {
                bounds: Rectangle::new(
                    Point::new(
                        bounds.x + self.bar_left,
                        bounds.y + self.height - self.bar_h,
                    ),
                    Size::new(self.bar_w, self.bar_h),
                ),
                border: self.glass.border,
                shadow: self.glass.shadow,
                snap: self.glass.snap,
            },
            self.glass
                .background
                .unwrap_or(Background::Color(Color::TRANSPARENT)),
        );

        // 分隔线：画在图标之前（也就是压在图标底下），位置跟着重排走
        let sep_w = metrics::DOCK_SEPARATOR_W * self.k;
        let sep_h = metrics::DOCK_SEPARATOR_H * self.k;
        renderer.fill_quad(
            iced::advanced::renderer::Quad {
                bounds: Rectangle::new(
                    Point::new(
                        bounds.x + self.separator - sep_w / 2.0,
                        bounds.y + self.bottom - sep_h,
                    ),
                    Size::new(sep_w, sep_h),
                ),
                border: iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 0.0.into(),
                },
                shadow: iced::Shadow::default(),
                snap: true,
            },
            Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.22)),
        );

        for (index, handle) in self.handles.iter().enumerate() {
            let side = self.sizes[index];
            let lift = self
                .bounce
                .filter(|(bounced, _)| *bounced == index)
                .map(|(_, offset)| offset)
                .unwrap_or(0.0);
            let rect = Rectangle::new(
                Point::new(
                    bounds.x + self.centers[index] - side / 2.0,
                    bounds.y + self.bottom - side - lift,
                ),
                Size::new(side, side),
            );
            draw_stack_layers(renderer, rect, self.stacks[index]);
            renderer.draw_image(
                iced::advanced::image::Image::new(handle.clone()),
                rect,
                rect,
            );
        }

        // 键盘焦点：图标外圈 2px 强调色（⌃F3 进入 Dock 后的当前位置）。
        if let Some(index) = self.focus
            && let (Some(side), Some(center)) = (
                self.sizes.get(index).copied(),
                self.centers.get(index).copied(),
            )
        {
            let ring = Rectangle::new(
                Point::new(
                    bounds.x + center - side / 2.0 - 2.0,
                    bounds.y + self.bottom - side - 2.0,
                ),
                Size::new(side + 4.0, side + 4.0),
            );
            renderer.fill_quad(
                iced::advanced::renderer::Quad {
                    bounds: ring,
                    border: iced::Border {
                        color: self.focus_color,
                        width: 2.0,
                        radius: 10.0.into(),
                    },
                    shadow: iced::Shadow::default(),
                    snap: true,
                },
                Background::Color(Color::TRANSPARENT),
            );
        }

        // 非空废纸篓：图标右上角一颗红点，大小随 Dock 缩放。
        for (index, badge) in self.badges.iter().enumerate() {
            if !badge {
                continue;
            }
            let side = self.sizes[index];
            let radius = (side * 0.11).clamp(3.0, 8.0);
            let rect = Rectangle::new(
                Point::new(
                    bounds.x + self.centers[index] + side * 0.34,
                    bounds.y + self.bottom - side + side * 0.12,
                ),
                Size::new(radius * 2.0, radius * 2.0),
            );
            renderer.fill_quad(
                iced::advanced::renderer::Quad {
                    bounds: rect,
                    border: iced::Border {
                        color: Color::from_rgba(1.0, 1.0, 1.0, 0.85),
                        width: 1.0,
                        radius: radius.into(),
                    },
                    shadow: iced::Shadow::default(),
                    snap: true,
                },
                Background::Color(aqua_theme::status::DANGER),
            );
        }

        // 运行指示点跟着图标一起挪：格子是静止的命中区，再把点画在格子里
        // 就会出现「放大的图标走开了、点还留在原地」。
        let dot = metrics::DOCK_DOT * self.k;
        for (index, running) in self.dots.iter().enumerate() {
            if !running {
                continue;
            }
            let rect = Rectangle::new(
                Point::new(
                    bounds.x + self.centers[index] - dot / 2.0,
                    // 图标底边往下留一个间隙，再落点（和旧版格子里那条位置一致）
                    bounds.y + self.bottom + metrics::DOCK_DOT_GAP * self.k,
                ),
                Size::new(dot, dot),
            );
            renderer.fill_quad(
                iced::advanced::renderer::Quad {
                    bounds: rect,
                    border: iced::Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: (dot / 2.0).into(),
                    },
                    shadow: iced::Shadow::default(),
                    snap: true,
                },
                Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.62)),
            );
        }
    }
}

fn cell<'a>(app: &'a App, item: Item, index: usize, left: f32, k: f32) -> Element<'a, Message> {
    let base = metrics::DOCK_ICON * k;

    let slot = aqua_ui::gap(Length::Fixed(base), Length::Fixed(base));

    // 底下那条留给指示点的高度照旧空着，格子内容高度不变
    let spacer = aqua_ui::gap(
        Length::Fixed(0.0),
        Length::Fixed((metrics::DOCK_DOT + metrics::DOCK_DOT_GAP) * k),
    );

    let content: Element<'a, Message> = column![slot, spacer]
        .width(Length::Fixed(base))
        .align_x(Alignment::Center)
        .el();

    // 文件夹叠放角标：条目数。macOS 把数量画在叠放图标右上角；这里用
    // 强调色小药丸，和废纸篓红点区分开（那是「有东西」，这是「有几件」）。
    let content = if item.key == "folder" {
        let count = folder_count();
        if count > 0 {
            let badge = container(label(count.to_string(), TextStyle::Footnote, Color::WHITE))
                .padding(Padding {
                    top: 1.0,
                    right: 4.0,
                    bottom: 1.0,
                    left: 4.0,
                })
                .style(move |_theme| container::Style {
                    background: Some(aqua_ui::glass::solid(app.aqua.palette.accent)),
                    border: iced::Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: aqua_theme::radius::pill(7.0).into(),
                    },
                    ..container::Style::default()
                });
            stack![
                content,
                container(badge)
                    .width(Length::Fixed(base))
                    .height(Length::Fixed(base))
                    .align_x(Alignment::End)
                    .align_y(Alignment::Start)
            ]
            .width(Length::Fixed(base))
            .height(Length::Fixed(base))
            .el()
        } else {
            content
        }
    } else {
        content
    };

    // 格子高度撑到「内容高 - 底边距」，这样它从玻璃条顶端一直吃到 Dock 内容顶端：
    // 指针停在放大后的图标上（玻璃条以上那段透明区）时，悬停和点击都还算数。
    let frame = container(content)
        .width(Length::Fixed(base))
        .height(Length::Fixed(
            height(k) - metrics::DOCK_MARGIN_BOTTOM * 2.0 - metrics::DOCK_PAD * k,
        ))
        .align_y(Alignment::End);

    let _ = app;
    let _ = item;

    mouse_area(frame)
        .on_press(Message::DockPressStart(index))
        .on_release(Message::DockRelease)
        .on_right_press(Message::DockContext(index))
        .on_move(move |point: Point| Message::DockHover(Some(point.x + left)))
        .on_exit(Message::DockHover(None))
        .interaction(iced::mouse::Interaction::Pointer)
        .el()
}

fn separator<'a>(k: f32) -> Element<'a, Message> {
    // 只占位、不画线：线改由 `DockStrip` 画在图标**下面**。
    // 以前线是格子层（最上层）画的，放大后图标会挪到分隔槽上，
    // 那条线就压在图标身上（真机在文件夹上看到一条竖线）。
    aqua_ui::gap(
        Length::Fixed(separator_slot() * k),
        Length::Fixed(metrics::DOCK_CELL_H * k),
    )
    .el()
}

/// Dock 整体宽度（用于居中摆放与申请 layer surface）。
///
/// 子项 = 当前固定应用 + 文件夹 + 废纸篓 + 1 个分隔槽；
/// 槽间缝的数量等于子项数（分隔槽两侧各一条）。
pub fn width(k: f32) -> f32 {
    let items = items().len() as f32;
    k * (metrics::DOCK_PAD * 2.0
        + metrics::DOCK_ICON * items
        + separator_slot()
        + metrics::DOCK_GAP * items)
}

/// Dock 内容高度：玻璃条 55 + 顶上留给放大图标的一段（k=1 时 = 85）
pub fn height(k: f32) -> f32 {
    (metrics::DOCK_HEIGHT + metrics::DOCK_MAG_ROOM) * k
}

/// Dock 内容高度（底部）：玻璃条 55 + 放大图标 30 + 悬停气泡预留 78
/// （k=1 时 = 163）。竖向 Dock 的厚度仍走 [`height`]。
pub fn content_height(k: f32) -> f32 {
    height(k) + metrics::DOCK_BUBBLE_ROOM * k
}

/// 主轴长度：底部是设计宽 1152；左右是「菜单栏以下、屏幕以内」的可用高度。
/// 13 个图标放不下时由 `layout_in` 收放大倍率，不会把玻璃条伸出屏幕。
pub fn extent(k: f32, vertical: bool) -> f32 {
    if vertical {
        (crate::app::view_h() - crate::menubar::HEIGHT - 24.0).max(320.0)
    } else {
        width(k)
    }
}

/// layer surface 的申请尺寸：底部是「宽 × 高」，左右是「厚 × 长」。
pub fn surface_size(app: &crate::app::App) -> (f32, f32) {
    surface_size_for(
        app.settings.dock_scale.clamp(0.75, 1.2),
        app.settings.dock_position.is_vertical(),
    )
}

/// 屏幕坐标命中 Dock 的哪个格子。文件拖放 / 悬停都要和真实表面几何一致。
pub fn hit(app: &crate::app::App, x: f32, y: f32) -> Option<usize> {
    bar_axis(app, x, y).and_then(|axis| item_at_visual(axis, app))
}

/// 按**这一帧真正画出来的**放大布局命中条目。
///
/// 静止时和 [`item_at`] 完全一样；放大时图标会变宽、整条玻璃往两侧长，
/// 再用静止坐标命中的话，落在放大图标外侧的那一下会算到隔壁的空白：
/// 真机上就是从访达拖文件到废纸篓，明明压在篓子上却「没反应」。
pub fn item_at_visual(local_x: f32, app: &crate::app::App) -> Option<usize> {
    let k = app.settings.dock_scale.clamp(0.75, 1.2);
    let (cursor, gain) = if app.settings.magnify && !app.settings.reduce_motion {
        (app.dock_anim.cursor(), app.dock_anim.gain())
    } else {
        (None, 0.0)
    };
    let vertical = app.settings.dock_position.is_vertical();
    let (centers, sizes, _) = layout_in(k, cursor, gain, extent(k, vertical));
    let separator_after = separator_after();

    let mut best: Option<(usize, f32)> = None;
    for index in 0..items().len() {
        let slot = index + usize::from(index >= separator_after);
        let Some(center) = centers.get(slot).copied() else {
            continue;
        };
        let d = (center - local_x).abs();
        // 命中宽度跟着这一帧的视觉宽度走：放大后图标两侧都还算它。
        let reach = (sizes.get(slot).copied().unwrap_or(metrics::DOCK_ICON * k)
            + metrics::DOCK_GAP * k)
            / 2.0;
        if d <= reach && best.is_none_or(|(_, best_d)| d < best_d) {
            best = Some((index, d));
        }
    }
    best.map(|(index, _)| index)
}

/// 指针是否落在 Dock 的**玻璃条**上（含格子之间的缝与右侧空白）。
///
/// 拖放要区分「掉在某个图标上」和「掉在 Dock 上但没压中图标」：前者交给
/// 应用 / 废纸篓 / 下载，后者是把文件固定到程序坞。`hit` 对缝和空白返回
/// `None`，光靠它分不出「Dock 空白」和「Dock 之外」。
pub fn contains(app: &crate::app::App, x: f32, y: f32) -> bool {
    bar_axis(app, x, y).is_some()
}

/// Dock 那块 layer 表面的矩形 `(left, top, w, h)`，整屏逻辑坐标。
///
/// 底部 Dock 的表面比玻璃条高一截：顶上留着放大区 + 气泡区（`content_height`）。
fn surface_rect(app: &crate::app::App) -> (f32, f32, f32, f32) {
    let (w, h) = surface_size(app);
    let (left, top) = if app.settings.dock_position.is_vertical() {
        (
            if app.settings.dock_position == crate::config::DockPosition::Right {
                crate::app::view_w() - w - 4.0
            } else {
                4.0
            },
            ((crate::app::view_h() - h) / 2.0).max(crate::menubar::HEIGHT),
        )
    } else {
        (
            (crate::app::view_w() - w) / 2.0,
            crate::app::view_h() - metrics::DOCK_MARGIN_BOTTOM - h,
        )
    };
    (left, top, w, h)
}

/// 指针是否落在 Dock 那块**表面**的矩形里（含放大区 / 气泡区那截透明带）。
///
/// 和 [`contains`] 的区别：`contains` 只认玻璃条。拖放时合成器报「落点表面 =
/// Dock」，但指针可能在玻璃条上方那条透明带里——那一截是桌面，不能吞掉落点
/// 那一截是桌面，不能吞掉落点。
pub fn surface_contains(app: &crate::app::App, x: f32, y: f32) -> bool {
    let (left, top, w, h) = surface_rect(app);
    if y < top || y >= top + h {
        return false;
    }
    if app.settings.dock_position.is_vertical() {
        return x >= left && x < left + w;
    }
    // 底部：横向按这一帧的玻璃条宽度算（放大时比内容框宽）。
    let (bar_left, bar_len) = horizontal_bar_span(app);
    x >= left + bar_left && x < left + bar_left + bar_len
}

/// 命中玻璃条时返回主轴坐标（底部 Dock 是内容内 x，竖向是内容内 y）。
///
/// 主轴坐标必须和 `layout_in` 的那套坐标一致（都从内容框左上角量），
/// 不能减掉玻璃条自己的起点：放大时玻璃条会往两侧长，减掉起点等于把
/// 整条图标排布又往左挪了一截，命中会落到隔壁格子上。
fn bar_axis(app: &crate::app::App, x: f32, y: f32) -> Option<f32> {
    let (left, top, w, h) = surface_rect(app);
    let vertical = app.settings.dock_position.is_vertical();
    if y < top || y >= top + h {
        return None;
    }
    if vertical {
        if x < left || x >= left + w {
            return None;
        }
        let (bar_top, bar_len) = vertical_bar_span(app);
        if y < top + bar_top || y >= top + bar_top + bar_len {
            return None;
        }
        Some(y - top)
    } else {
        // 内容框顶上还有放大区与气泡区：那里不是 Dock 的格子，
        // 拖放/点击都不该按「落在 Dock 上」算。
        let bar = metrics::DOCK_HEIGHT * app.settings.dock_scale.clamp(0.75, 1.2);
        if y < top + h - bar {
            return None;
        }
        // 放大时玻璃条比内容框宽：两侧伸进表面外扩的那一截仍然算 Dock。
        let (bar_left, bar_len) = horizontal_bar_span(app);
        if x < left + bar_left || x >= left + bar_left + bar_len {
            return None;
        }
        Some(x - left)
    }
}

/// 底部 Dock 玻璃条在内容框里的可见范围 `(left, length)`。
///
/// 静止时就是整个内容宽；放大时整条会往两侧长（最多各 `MAG_OVERHANG`），
/// 输入区和落点命中都得跟着走，否则放大的边角图标看得见、点不到、
/// 文件也放不上去。
pub fn horizontal_bar_span(app: &crate::app::App) -> (f32, f32) {
    let k = app.settings.dock_scale.clamp(0.75, 1.2);
    let total = extent(k, false);
    let (cursor, gain) = if app.settings.magnify && !app.settings.reduce_motion {
        (app.dock_anim.cursor(), app.dock_anim.gain())
    } else {
        (None, 0.0)
    };
    let (_, _, strip) = layout_in(k, cursor, gain, total);
    (((total - strip) / 2.0).max(-MAG_OVERHANG), strip)
}

/// 竖向 Dock 玻璃条在表面主轴上的可见范围 `(top, length)`。
///
/// 表面为了放大预留了整屏高度，但玻璃条静止时只占中间一段；layer surface
/// 的输入区必须跟着玻璃条走，否则左右两侧那两条空白会吞掉桌面点击。
pub fn vertical_bar_span(app: &crate::app::App) -> (f32, f32) {
    let k = app.settings.dock_scale.clamp(0.75, 1.2);
    let total = extent(k, true);
    let (cursor, gain) = if app.settings.magnify && !app.settings.reduce_motion {
        (app.dock_anim.cursor(), app.dock_anim.gain())
    } else {
        (None, 0.0)
    };
    let (_, _, strip) = layout_in(k, cursor, gain, total);
    (((total - strip) / 2.0).max(0.0), strip.min(total))
}

/// `surface_size` 的纯函数部分：测试不依赖 App，也能量出「厚 × 长」。
fn surface_size_for(k: f32, vertical: bool) -> (f32, f32) {
    if vertical {
        (height(k), extent(k, true))
    } else {
        (width(k), content_height(k))
    }
}

/// 玻璃条上方那段「放大图标会占用」的高度：它不吃指针事件
/// （否则 Dock 上面 30px 的桌面就点不到了，见 `engine::content_rect`）。
pub fn mag_room(k: f32) -> f32 {
    metrics::DOCK_MAG_ROOM * k
}

/// 底部 Dock 内容框里**平时**该扣掉的顶部高度：放大区 + 悬停气泡区。
///
/// 气泡真在屏幕上时只扣放大区——应用名要能看见（见 `engine::content_rect`）。
pub fn head_room(k: f32) -> f32 {
    (metrics::DOCK_MAG_ROOM + metrics::DOCK_BUBBLE_ROOM) * k
}

/// 测试用：把主轴布局的内部函数露给 `drop` / `app` 的回归用例，
/// 让它们能用和视图完全一样的放大坐标构造落点。
#[cfg(test)]
pub(crate) fn separator_after_for_tests() -> usize {
    separator_after()
}

#[cfg(test)]
pub(crate) fn centers_for_tests(k: f32) -> Vec<f32> {
    centers(k)
}

#[cfg(test)]
pub(crate) fn layout_for_tests(k: f32, cursor: Option<f32>, gain: f32) -> (Vec<f32>, Vec<f32>, f32) {
    layout(k, cursor, gain)
}

#[cfg(test)]
mod recent_tests {
    use super::*;

    #[test]
    fn recent_apps_dedupe_and_stop_at_five() {
        // 每个测试线程有自己的 thread-local：不会影响同一进程里的布局测试。
        set_dock_keys(&["finder".to_string()]);
        set_recent_apps(&[]);

        for key in [
            "terminal",
            "notes",
            "calculator",
            "photos",
            "editor",
            "terminal",
        ] {
            push_recent(key);
        }

        let recent = recent_keys();
        assert_eq!(recent.len(), MAX_RECENT, "最近应用最多 5 个");
        assert_eq!(recent[0], "terminal", "再次激活要置顶，而不是重复占位");
        assert_eq!(
            recent.iter().filter(|key| **key == "terminal").count(),
            1,
            "同一个应用只能出现一次"
        );

        // 最近应用段排在固定项之后、文件夹 / 废纸篓之前；已经固定的 finder 不重复。
        let items = items();
        let finder = items.iter().position(|item| item.key == "finder").unwrap();
        let folder = items.iter().position(|item| item.key == "folder").unwrap();
        let recent_positions: Vec<usize> = recent
            .iter()
            .filter_map(|key| items.iter().position(|item| item.key == *key))
            .collect();
        assert!(!recent_positions.is_empty());
        assert!(
            recent_positions
                .iter()
                .all(|at| *at > finder && *at < folder)
        );
    }

    #[test]
    fn recents_can_be_restored_from_settings() {
        set_recent_apps(&[
            "terminal".into(),
            "terminal".into(),
            "missing-app".into(),
            "notes".into(),
        ]);
        assert_eq!(recent_keys(), vec!["terminal", "notes"]);
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    /// 指针扫过整条 Dock：任何位置都不许图标互相压住，
    /// 玻璃条也不许比设计宽度窄、不许长过外扩上限（否则会被表面边缘裁掉）。
    #[test]
    fn icons_stay_inside_the_surface_even_near_the_edges() {
        let k = 1.0;
        let mut x = 0.0f32;
        while x <= width(k) {
            let (xs, ws, strip) = layout(k, Some(x), 1.0);

            assert!(
                strip >= width(k) - 0.01,
                "指针在 {x:.1} 时玻璃条比设计宽度还窄：{strip:.2} < {:.2}",
                width(k)
            );
            assert!(
                strip <= width(k) + 2.0 * MAG_OVERHANG + 0.01,
                "指针在 {x:.1} 时玻璃条长过外扩上限：{strip:.2}"
            );

            // 条居中：条左边到首图标左缘、末图标右缘到条右边的留白要一样
            let strip_left = (width(k) - strip) / 2.0;
            let pad = metrics::DOCK_PAD * k;
            let left_pad = xs[0] - ws[0] / 2.0 - strip_left;
            let right_pad = strip_left + strip - (xs[xs.len() - 1] + ws[ws.len() - 1] / 2.0);
            assert!(
                (left_pad - right_pad).abs() < 0.02 && left_pad >= pad - 0.02,
                "指针在 {x:.1} 时玻璃条没居中：左 {left_pad:.2} / 右 {right_pad:.2}（pad {pad:.2}）"
            );

            for i in 0..xs.len() - 1 {
                let gap = (xs[i + 1] - xs[i]) - (ws[i] + ws[i + 1]) / 2.0;
                assert!(
                    gap >= -0.01,
                    "指针在 {x:.1} 时槽 {i} 压住了邻居（{gap:.2}px）"
                );
            }
            x += 1.0;
        }
    }

    /// 放大时整条变宽、间隙保持 9（不再压缩），指针下那个图标留在原格中心附近。
    #[test]
    fn magnifying_widens_the_strip_and_keeps_the_gaps() {
        let k = 1.0;
        let centers = centers(k);
        let cursor = centers[3];
        let (xs, ws, strip) = layout(k, Some(cursor), 1.0);

        assert!(
            strip > width(k) + 20.0,
            "放大时玻璃条要变宽：{strip:.1} vs {:.1}",
            width(k)
        );

        // 中间图标左右两侧的放大是对称的，它自己应该几乎不动
        assert!(
            (xs[3] - centers[3]).abs() < 1.0,
            "指针下的图标被挪走了：{} → {}",
            centers[3],
            xs[3]
        );

        // 间隙全等于 9（这一档还没到收倍率的上限）
        for i in 0..xs.len() - 1 {
            let gap = (xs[i + 1] - xs[i]) - (ws[i] + ws[i + 1]) / 2.0;
            assert!(
                (gap - metrics::DOCK_GAP * k).abs() < 0.02,
                "槽 {i} 的间隙不是 9：{gap:.2}"
            );
        }
    }

    /// 贴边放大也要"整条变宽"：倍率不许被压到 1.2× 那种程度。
    #[test]
    fn hovering_the_edge_still_magnifies_fully() {
        let k = 1.0;
        let centers = centers(k);
        let base = metrics::DOCK_ICON * k;
        let (_, ws, strip) = layout(k, Some(centers[0]), 1.0);

        assert!(
            (ws[0] - base * metrics::DOCK_MAX_SCALE).abs() < 0.5,
            "最左边一格该长到满格：{}",
            ws[0]
        );
        assert!(strip > width(k), "贴边也要让条变宽");
    }

    /// 没有放大时，布局必须和等距的 `centers()` 逐位一致（静止外观零变化）。
    #[test]
    fn layout_is_identity_when_nothing_is_magnified() {
        let k = 1.0;
        let centers = centers(k);
        let (xs, ws, strip) = layout(k, None, 0.0);

        assert_eq!(strip, width(k));
        for (i, (a, b)) in centers.iter().zip(xs.iter()).enumerate() {
            assert!((a - b).abs() < 0.01, "槽 {i}: {a} vs {b}");
        }
        for (slot, w) in ws.iter().enumerate() {
            let expected = if slot == separator_after() {
                separator_slot() * k
            } else {
                metrics::DOCK_ICON * k
            };
            assert!(
                (w - expected).abs() < 0.01,
                "槽 {slot} 宽度 {w} != {expected}"
            );
        }
    }

    /// 指针扫一遍，量相邻两帧每个图标的最大位移——
    /// 位移太大会在指针跨过格子边界时看出「跳一下」。
    #[test]
    fn layout_has_no_visible_jump_while_crossing_cells() {
        let k = 1.0;
        let layout_at = |cursor: f32| layout(k, Some(cursor), 1.0).0;

        let mut worst = 0.0f32;
        let mut prev = layout_at(0.0);
        let mut x = 0.5;
        while x <= width(k) {
            let now = layout_at(x);
            for i in 0..now.len() {
                worst = worst.max((now[i] - prev[i]).abs());
            }
            prev = now;
            x += 0.5;
        }
        println!("最大单帧位移 {worst:.2}px");
        assert!(worst < 2.0, "指针跨格子时图标会跳 {worst:.1}px");
    }

    /// 气泡要挂在「指针下那个图标」上：每个格子的中心都得认出自己那一条，
    /// 分隔槽和 Dock 外面不能认出任何条目。
    #[test]
    fn item_at_maps_the_pointer_to_the_icon_under_it() {
        let k = 1.0;
        let centers = centers(k);
        let base = metrics::DOCK_ICON * k;

        for (index, _) in items().iter().enumerate() {
            let slot = index + usize::from(index >= separator_after());
            assert_eq!(
                item_at(centers[slot], k),
                Some(index),
                "槽 {slot} 中心认错条目"
            );
            // 格子左边缘往里 2px 也要认得出来（气泡跟着指针走，不能只在正中心才对）
            assert_eq!(
                item_at(centers[slot] - base / 2.0 + 2.0, k),
                Some(index),
                "槽 {slot} 左边缘认错条目"
            );
            assert_eq!(
                item_at(centers[slot] + base / 2.0 - 2.0, k),
                Some(index),
                "槽 {slot} 右边缘认错条目"
            );
        }

        assert_eq!(item_at(-30.0, k), None, "Dock 左边外面不该有气泡");
        assert_eq!(item_at(width(k) + 30.0, k), None, "Dock 右边外面不该有气泡");
    }

    /// 左右停靠时表面是「厚 × 长」，不是把底部的「宽 × 高」原样转 90°：
    /// 厚度仍是设计高，长度取菜单栏以下的可用高度。
    #[test]
    fn vertical_surface_is_thick_and_long() {
        let k = 1.0;
        let (thick, long) = surface_size_for(k, true);
        assert!(
            (thick - height(k)).abs() < 0.01,
            "竖向厚度 {thick} != {}",
            height(k)
        );
        assert!(long >= 320.0, "竖向长度 {long} 不该低于 320");
        assert!(long > thick * 4.0, "竖向表面没有真的变长：{thick} × {long}");

        let (wide, high) = surface_size_for(k, false);
        assert!((wide - width(k)).abs() < 0.01);
        assert!(
            (high - content_height(k)).abs() < 0.01,
            "底部表面要含悬停气泡那一截"
        );
    }

    /// 竖向排布复用主轴算法：静止时图标不越出玻璃条两端，指针放大也不越出表面。
    #[test]
    fn vertical_layout_stays_inside_the_long_axis() {
        let k = 1.0;
        let long = extent(k, true);

        for cursor in [None, Some(0.0), Some(long / 2.0), Some(long)] {
            let (xs, ws, strip) =
                layout_in(k, cursor, if cursor.is_some() { 1.0 } else { 0.0 }, long);
            assert!(
                strip <= long + 2.0 * MAG_OVERHANG + 0.01,
                "指针 {cursor:?} 时玻璃条伸出表面：{strip:.2} > {long:.2}"
            );
            let first = xs[0] - ws[0] / 2.0;
            let last = xs[xs.len() - 1] + ws[ws.len() - 1] / 2.0;
            let start = (long - strip) / 2.0;
            assert!(
                first >= start - 0.01,
                "首图标越过上端：{first:.2} < {start:.2}"
            );
            assert!(
                last <= start + strip + 0.01,
                "末图标越过下端：{last:.2} > {:.2}",
                start + strip
            );
        }
    }

    /// 竖向表面预留了整屏高度，但输入区只该覆盖玻璃条：上下空白必须让给桌面。
    #[test]
    fn vertical_bar_span_does_not_cover_the_whole_surface() {
        let mut app = crate::app::App::new(false, false, false);
        app.settings.dock_position = crate::config::DockPosition::Left;
        let total = extent(1.0, true);
        let (top, length) = vertical_bar_span(&app);

        assert!(top > 0.0, "静默 Dock 不该从表面顶端开始：top={top}");
        assert!(
            length < total - 1.0,
            "玻璃条不该占满整条表面：{length} vs {total}"
        );
        assert!(
            top + length <= total + 0.01,
            "玻璃条越出表面：{} > {total}",
            top + length
        );
    }

    /// 文件拖放的落点必须按真实表面几何命中格子，不能按表面下标猜。
    #[test]
    fn hit_finds_the_first_and_last_dock_cell() {
        let app = crate::app::App::new(false, false, false);
        let (w, h) = surface_size(&app);
        let left = (crate::app::view_w() - w) / 2.0;
        let top = crate::app::view_h() - metrics::DOCK_MARGIN_BOTTOM - h;
        let y = top + h * 0.75;

        let mut first = None;
        let mut last = None;
        let mut x = left;
        while x < left + w {
            match hit(&app, x, y) {
                Some(0) if first.is_none() => first = Some(x),
                Some(index) => last = Some((index, x)),
                None => {}
            }
            x += 1.0;
        }
        assert!(first.is_some(), "扫遍整条 Dock 都没命中第 0 格");
        assert_eq!(last.map(|(index, _)| index), Some(items().len() - 1));
        assert_eq!(hit(&app, left - 20.0, y), None);
        assert_eq!(hit(&app, left + w + 20.0, y), None);
    }

    /// 放大后的最右一格（废纸篓）必须仍然命中：落点按这一帧的视觉布局算，
    /// 不能拿静止坐标去猜。否则文件压在放大后的篓子上会算成空白 / 隔壁格。
    #[test]
    fn a_magnified_edge_icon_is_still_hittable() {
        let mut app = crate::app::App::new(false, false, false);
        let k = app.settings.dock_scale.clamp(0.75, 1.2);
        let trash = items()
            .iter()
            .position(|item| item.key == "trash")
            .expect("Dock 永远有废纸篓");
        let slot = trash + usize::from(trash >= separator_after());
        let cursor = centers(k)[slot];
        app.dock_anim.settle(cursor);

        let (arranged, sizes, _) = layout(k, Some(cursor), 1.0);
        let (w, h) = surface_size(&app);
        let left = (crate::app::view_w() - w) / 2.0;
        let top = crate::app::view_h() - metrics::DOCK_MARGIN_BOTTOM - h;
        let y = top + h - 18.0;

        let visual_center = left + arranged[slot];
        assert_eq!(
            hit(&app, visual_center, y),
            Some(trash),
            "放大后的图标中心应当命中废纸篓"
        );
        let visual_right = visual_center + sizes[slot] / 2.0 - 2.0;
        assert_eq!(
            hit(&app, visual_right, y),
            Some(trash),
            "放大图标的右半边也应当命中废纸篓（右侧进了表面外扩区）"
        );
    }

    /// Dock 图标拖动排序：按下不启动应用，悬停换格时实时换位。
    #[test]
    fn dragging_a_dock_icon_reorders_without_launching_it() {
        let mut app = crate::app::App::new(false, false, false);
        let before = app.settings.dock_apps.clone();
        let windows = app.windows.len();

        let k = app.settings.dock_scale.clamp(0.75, 1.2);
        let (centers, _, _) = layout(k, None, 0.0);
        app.dock_hover = Some(centers[0]);
        let _ = app.update(crate::app::Message::DockPressStart(0));
        let _ = app.update(crate::app::Message::DockHover(Some(centers[1])));

        assert_eq!(app.windows.len(), windows, "按下/换位阶段不许启动应用");
        assert_ne!(
            app.settings.dock_apps[0], before[0],
            "拖到下一格后原第 0 格应让位"
        );
        assert!(app.settings.dock_apps.contains(&before[0]));
        assert_eq!(
            app.dock_drag.as_ref().map(|drag| drag.target),
            app.settings
                .dock_apps
                .iter()
                .position(|key| *key == before[0])
        );
    }
}

#[cfg(test)]
mod search_tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn english_aliases_find_builtin_apps() {
        assert!(matches_query("calculator", "calculator"));
        assert!(matches_query("calculator", "calc"));
        assert!(matches_query("settings", "系统设置"));
        assert!(matches_query("settings", "settings"));
        assert!(matches_query("notes", "备忘录"));
    }

    #[test]
    fn unrelated_queries_do_not_match() {
        assert!(!matches_query("calculator", "safari"));
        assert!(!matches_query("settings", "no-such-app"));
    }

    #[test]
    fn every_builtin_app_has_a_visible_name() {
        for key in BUILTIN_APPS {
            assert!(name_of(key).is_some(), "内置应用 {key} 没有显示名");
        }
    }

    /// 真实窗口的 app_id → Dock key：认识的要落到真实存在的项上，
    /// 不认识的不许瞎认（宁可不多一个点）。
    #[test]
    fn app_ids_map_to_real_dock_items() {
        let keys: Vec<&str> = items().iter().map(|item| item.key).collect();

        for (app_id, key) in [
            ("org.gnome.Nautilus", "finder"),
            ("nautilus", "finder"),
            ("org.gnome.TextEditor", "editor"),
            ("gnome-calculator", "calculator"),
            ("org.gnome.Loupe", "preview"),
            ("com.visualstudio.code", "editor"),
            ("foot", "terminal"),
            ("alacritty", "terminal"),
            ("org.wezfurlong.wezterm", "terminal"),
            ("gnome-terminal", "terminal"),
            ("ely-office", "elyoffice"),
            ("ely-mark", "elyoffice"),
            ("ely-doc", "elyoffice"),
            ("ely-table", "elyoffice"),
            ("ely-show", "elyoffice"),
            ("ely-pdf", "elyoffice"),
            ("ely-mail", "elyoffice"),
            ("ely-tree", "elyoffice"),
        ] {
            assert_eq!(
                key_for_app_id(app_id),
                Some(key),
                "{app_id} 应当映射到 {key}"
            );
            // 目标要么在 Dock 上，要么是「Dock 外的内置应用」（editor/preview/…）
            assert!(
                keys.contains(&key) || name_of(key).is_some(),
                "映射目标 {key} 得是一个真实存在的应用"
            );
        }

        // 已经删掉的应用不许再借真实窗口「复活」成 Dock 项。
        for app_id in [
            "firefox",
            "com.google.Chrome",
            "org.gimp.GIMP",
            "com.spotify.Client",
            "libreoffice-writer",
            "org.gnome.Software",
        ] {
            assert_eq!(key_for_app_id(app_id), None, "{app_id} 已不在产品里");
        }

        assert_eq!(key_for_app_id(""), None);
        assert_eq!(key_for_app_id("  "), None);
    }

    /// 放大要"淡入 → 渐隐 → 停"，不是一帧到位、一帧归零。
    #[test]
    fn magnification_eases_in_and_out() {
        let mut anim = DockAnim::default();
        let mut now = Instant::now();

        anim.hover(Some(300.0));
        assert!(anim.gain() < 0.05, "刚进 Dock 不该一帧就放大到底");
        assert!(anim.moving());

        for _ in 0..10 {
            now += Duration::from_millis(16);
            anim.advance(now);
        }
        assert!(
            anim.gain() > 0.9,
            "约 150ms 内要长到接近满：{}",
            anim.gain()
        );
        let cursor = anim.cursor().expect("放大中要给指针位置");
        assert!(
            (cursor - 300.0).abs() < 1.0,
            "弹簧应该已经跟到指针附近：{cursor}"
        );

        anim.hover(None);
        for _ in 0..4 {
            now += Duration::from_millis(16);
            anim.advance(now);
        }
        let mid = anim.gain();
        assert!(
            mid > 0.2 && mid < 0.95,
            "离开 Dock 是渐隐，不是一帧归零：{mid}"
        );

        for _ in 0..40 {
            now += Duration::from_millis(16);
            anim.advance(now);
        }
        assert!(!anim.moving(), "淡出结束后要停下来，别再开 tick");
        assert_eq!(anim.gain(), 0.0);
    }

    /// 指针横向扫过：位置是追过去的，不是瞬间跳过去。
    #[test]
    fn cursor_follows_with_lag() {
        let mut anim = DockAnim::default();
        let mut now = Instant::now();
        anim.hover(Some(100.0));
        for _ in 0..20 {
            now += Duration::from_millis(16);
            anim.advance(now);
        }

        anim.hover(Some(600.0));
        // 第一帧只用来给 dt 起算（`last` 为空时 dt=0），第二帧才开始动
        now += Duration::from_millis(16);
        anim.advance(now);
        now += Duration::from_millis(16);
        anim.advance(now);
        let first = anim.cursor().unwrap();
        assert!(first > 100.0 && first < 600.0, "第一帧应该在路上：{first}");

        for _ in 0..30 {
            now += Duration::from_millis(16);
            anim.advance(now);
        }
        assert!((anim.cursor().unwrap() - 600.0).abs() < 1.0, "最终要跟到位");
    }

    /// 固定项增删/重排后，Dock 条目、分隔线与名字都要跟着走。
    #[test]
    fn dock_items_follow_the_pinned_order() {
        let old: Vec<String> = dock_keys().iter().map(|key| (*key).to_string()).collect();

        set_dock_keys(&["terminal".to_string(), "finder".to_string()]);
        let keys: Vec<&str> = items().iter().map(|item| item.key).collect();
        assert_eq!(keys, vec!["terminal", "finder", "folder", "trash"]);
        assert_eq!(separator_after(), 2, "分隔线要挪到最后一个固定应用之后");
        assert_eq!(
            name_of("finder"),
            Some(crate::i18n::t("访达", "Finder")),
            "移出/重排后名字仍然取得到"
        );

        set_dock_keys(&old);
    }

    /// 未知 key 和重复 key 要被忽略；允许清空到只剩文件夹/废纸篓。
    #[test]
    fn dock_keys_are_sanitized() {
        let old: Vec<String> = dock_keys().iter().map(|key| (*key).to_string()).collect();

        set_dock_keys(&[
            "finder".to_string(),
            "not-an-app".to_string(),
            "finder".to_string(),
            "editor".to_string(),
        ]);
        assert_eq!(dock_keys(), vec!["finder", "editor"]);

        set_dock_keys(&[]);
        let keys: Vec<&str> = items().iter().map(|item| item.key).collect();
        assert_eq!(keys, vec!["folder", "trash"]);
        assert_eq!(separator_after(), 0);

        set_dock_keys(&old);
    }

    /// 任意固定数量下总宽都必须是偶数：否则 1512/1600 屏居中会差 1px。
    #[test]
    fn every_dock_width_stays_even() {
        let old: Vec<String> = dock_keys().iter().map(|key| (*key).to_string()).collect();

        for count in 0..=PINNABLE_APPS.len() {
            let keys: Vec<String> = PINNABLE_APPS[..count]
                .iter()
                .map(|key| (*key).to_string())
                .collect();
            set_dock_keys(&keys);
            let width = width(1.0);
            assert!(
                (width - width.round()).abs() < 0.001,
                "{count} 个固定项时宽度不是整数：{width}"
            );
            assert_eq!(
                width.round() as i64 % 2,
                0,
                "{count} 个固定项时宽度不是偶数：{width}"
            );
        }

        set_dock_keys(&old);
    }

    /// `.desktop` 应用进 Dock：固定后是一个正常条目，名字来自 `Name=`，
    /// 图标交给 `icon_handle`（`bytes` 为空）。
    #[test]
    fn a_desktop_app_can_be_pinned_into_the_dock() {
        let old: Vec<String> = dock_keys().iter().map(|key| (*key).to_string()).collect();

        set_desktop_apps(&[fake_app("firefox.desktop", "Firefox")]);
        let key = desktop_key("firefox.desktop");
        set_dock_keys(&["finder".to_string(), key.to_string()]);

        let items = items();
        let index = items
            .iter()
            .position(|item| item.key == key)
            .expect("固定的外部应用必须在 Dock 里");
        assert_eq!(items[index].name, "Firefox");
        assert!(
            items[index].bytes.is_empty(),
            "外部应用的图标不走内嵌 bytes"
        );
        assert_eq!(items.last().map(|item| item.key), Some("trash"));

        set_desktop_apps(&[]);
        set_dock_keys(&old);
    }

    /// 没固定但在跑的外部应用：Dock 临时给它一个位置（macOS 行为），
    /// 退出后立刻消失。
    #[test]
    fn a_running_desktop_app_gets_a_temporary_slot() {
        let old: Vec<String> = dock_keys().iter().map(|key| (*key).to_string()).collect();
        set_dock_keys(&["finder".to_string()]);
        set_desktop_apps(&[fake_app("org.gnome.Calculator.desktop", "Calculator")]);

        let key = desktop_key("org.gnome.Calculator.desktop");
        set_running_desktop(&[key]);
        let list = items();
        let index = list
            .iter()
            .position(|item| item.key == key)
            .expect("运行中的外部应用要有临时图标");
        assert!(index > 0, "临时图标排在固定项之后");

        clear_running_desktop(key);
        assert!(items().iter().all(|item| item.key != key));

        set_desktop_apps(&[]);
        set_dock_keys(&old);
    }

    /// 固定的应用被卸载（或目录暂时读不到）时不占位；装回来又自动出现。
    #[test]
    fn a_pinned_but_missing_desktop_app_hides_until_it_returns() {
        let old: Vec<String> = dock_keys().iter().map(|key| (*key).to_string()).collect();

        set_desktop_apps(&[fake_app("code.desktop", "Code")]);
        let key = desktop_key("code.desktop");
        set_dock_keys(&[key.to_string()]);
        assert!(items().iter().any(|item| item.key == key));

        set_desktop_apps(&[]);
        assert!(!items().iter().any(|item| item.key == key));
        assert!(
            dock_keys().contains(&key),
            "暂时看不到也要留在设置里，回来才能自动显形"
        );

        set_desktop_apps(&[fake_app("code.desktop", "Code")]);
        assert!(items().iter().any(|item| item.key == key));

        set_desktop_apps(&[]);
        set_dock_keys(&old);
    }

    /// niri 的 `app_id` 可能带 `.desktop`、可能只有主名、也可能是反向域名：
    /// 三种都要能对到同一个 `.desktop` 条目。
    #[test]
    fn a_window_app_id_matches_the_desktop_entry() {
        set_desktop_apps(&[fake_app("org.mozilla.firefox.desktop", "Firefox")]);
        let key = desktop_key("org.mozilla.firefox.desktop");

        for app_id in [
            "org.mozilla.firefox",
            "firefox",
            "org.mozilla.firefox.desktop",
        ] {
            assert_eq!(key_for_app_id(app_id), Some(key), "app_id={app_id}");
        }

        set_desktop_apps(&[]);
    }

    /// 测试用 `.desktop` 条目。
    fn fake_app(id: &str, name: &str) -> aqua_bridge::AppEntry {
        aqua_bridge::AppEntry {
            id: id.to_string(),
            name: name.to_string(),
            generic_name: String::new(),
            comment: String::new(),
            keywords: Vec::new(),
            icon_path: None,
            exec: format!("{} %U", name.to_lowercase()),
            terminal: false,
        }
    }
}
