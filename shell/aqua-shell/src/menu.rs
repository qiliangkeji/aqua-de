//! 菜单模型与菜单树。
//!
//! 菜单按**当前前台应用**现算（`menus(app)`）：应用名、可用的文件命令、编辑命令
//! 都随窗口变。菜单项只声明 [`Command`]，真正怎么执行全在 `App::perform`——
//! 这是「菜单」和「业务」之间唯一的接口。
//!
//! 菜单里不保留设计样张：每个可点项都必须有真实行为，没后端的项一律置灰，
//! 不假装能点。样张只活在设计稿里，不能进生产菜单栏。

use aqua_theme::{Aqua, TextStyle, metrics};
use aqua_ui::icons::{self, Glyph};
use aqua_ui::label;
use iced::widget::{column, container, mouse_area, row};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Message};
use crate::apps::{Kind, finder};
use crate::i18n::{self, t};
use aqua_ui::IntoElement;

/// 真实窗口标题栏右键里能做的事（niri 窗口 id + 动作）。
///
/// 平铺合成器没有「自由拖到任意位置」的窗口菜单语义；这里只暴露 niri
/// 真有的动作：最大化、全屏、最小化、关闭、移到左右显示器。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NativeWindowAction {
    Maximize,
    Fullscreen,
    Minimize,
    Close,
    MoveLeft,
    MoveRight,
}

/// 菜单命令
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    // ── Apple 菜单 ──
    AboutMac,
    Settings,
    ForceQuit,
    /// 锁定屏幕（⌃⌘Q）；退出登录已随账户入口删除
    LockScreen,
    Sleep,
    Restart,
    ShutDown,
    /// 防止休眠（caffeine）：暂停空闲压暗/睡眠
    ToggleCaffeine,

    // ── 应用菜单 ──
    AboutApp,
    HideApp,
    HideOthers,
    ShowAllApps,
    QuitApp,

    // ── 文件 ──
    NewFinderWindow,
    /// 在当前 Finder 窗口里开一个新标签页
    NewFinderTab,
    NewFolder,
    NewDocument,
    NewNote,
    OpenSelected,
    OpenFile,
    /// 用指定内置应用打开当前选中的 Finder 文件（editor / preview / finder）
    OpenWith(&'static str),
    Save,
    SaveAs,
    /// 打印当前文档（编辑器打缓冲区，预览打当前文件）
    PrintDocument,
    /// 连接到服务器（访达，SMB / SFTP）
    ConnectServer,
    DeleteNote,
    CloseWindow,
    GetInfo,
    /// Finder 空格快速预览
    QuickLook,
    RenameSelected,
    /// Finder：按模板批量重命名选中的多项
    BatchRename,
    /// Finder：⇧⌘G 前往文件夹
    GoToFolder,
    MoveToTrash,
    PutBack,
    EmptyTrash,
    EmptyBin,

    // ── 编辑 ──
    Undo,
    Redo,
    Cut,
    Copy,
    CopyPath,
    Paste,
    SelectAll,
    /// Finder 的文件剪贴板（进程内，不碰系统剪贴板）
    CopyFiles,
    CutFiles,
    PasteFiles,
    DuplicateFiles,
    /// Finder：给选中项做替身（Unix 符号链接）
    MakeAlias,
    /// Finder 标签：设成某种颜色 / 清除
    SetTag(crate::config::TagColor),
    ClearTag,
    /// Finder：压成 zip（没有 zip 时 tar.gz）
    CompressSelection,
    /// Finder：解压到同目录
    ExtractSelection,
    /// Finder：把选中的文件放进暂存架
    AddToShelf,
    /// 打开暂存架窗口
    OpenShelf,

    // ── 照片：相册行右键（目标暂存在 `App::album_ctx`，变体保持 Copy） ──
    /// 打开这个相册
    PhotosAlbumOpen,
    /// 重命名这个相册
    PhotosAlbumRename,
    /// 删除这个相册（移到废纸篓，先弹确认）
    PhotosAlbumDelete,
    /// 在访达中显示这个相册目录
    PhotosAlbumReveal,

    /// Spotlight 结果右键（目标暂存在 `App::spot_context`）
    /// 打开这一条
    SpotlightOpen,
    /// 用指定内置应用打开（editor / preview）
    SpotlightOpenWith(&'static str),
    /// 在访达中显示
    SpotlightRevealHere,
    /// 拷贝路径
    SpotlightCopyLocation,

    // ── 访达标签页右键（目标暂存在 `App::finder_tab_ctx`） ──
    /// 关闭第 N 个标签页（最后一页则关窗）
    FinderTabClose(usize),
    /// 只留第 N 个标签页
    FinderTabCloseOthers(usize),
    /// 复制第 N 个标签页
    FinderTabDuplicate(usize),

    // ── 备忘录整理：目标文件夹下标暂存在 `App::notes_move_targets` ──
    /// 把当前便签移到第 N 个候选文件夹
    NotesMoveTo(usize),

    // ── 显示 ──
    Sort(finder::Sort),
    /// Finder 视图切换
    FinderView(finder::View),
    /// Finder 图标视图的格子大小
    IconSize(finder::IconSize),
    /// Finder 的整理（分组）方式
    Arrange(finder::Arrange),
    ToggleHidden,
    /// 深浅色外观切换（⌃⌘D）
    ToggleTheme,
    GoBack,
    GoForward,
    GoUp,
    ToggleSidebar,

    // ── 窗口 ──
    Minimise,
    Zoom,
    /// 切到第 N 个工作区（niri `FocusWorkspace`，索引从 0 起）
    FocusWorkspace(u8),
    /// 打开「最近使用的项目」里的第 N 条
    OpenRecent(usize),
    /// 当前窗口全屏/退出全屏（⌃⌘F）
    ToggleFullscreen,
    /// 内置窗口标题栏右键：开始拖动这扇窗（菜单里点「移动窗口」）。
    WindowMove(u64),
    /// 内置窗口标题栏右键：拼到屏幕左 / 右半边。
    WindowSnap {
        id: u64,
        right: bool,
    },
    WindowFullscreen(u64),
    WindowMinimize(u64),
    /// 把当前真实窗口挪到相邻显示器（niri `MoveWindowToMonitor*` 动作）
    MoveWindowToMonitor(&'static str),
    BringAllToFront,
    FocusWindow(u64),
    /// 聚焦一扇**真实**窗口（niri id）。和 `FocusWindow` 分开是因为两套 id
    /// 各自从 1 开始，撞号是常态：菜单里点真实窗口时不能再按内置 id 猜。
    FocusRealWindow(u64),
    /// 进入 niri 的取色抓取，成功后复制 `#RRGGBB`
    PickColor,
    /// 进入 niri 的窗口拾取，选中后聚焦那扇真实窗口
    PickWindow,
    /// 把当前聚焦的真实窗口设成屏幕共享的动态目标
    ShareFocusedWindow,
    /// 把主显示器设成屏幕共享的动态目标
    SharePrimaryDisplay,
    /// 停止共享：有活跃 Cast 就停掉，否则只清动态目标
    StopSharing,
    /// 暂停共享：清掉动态目标（观众看不到画面），共享会话仍然活着
    PauseSharing,
    /// 继续共享：把记住的目标重新设回去
    ResumeSharing,

    // ── 帮助 ──
    Help,
    AboutAqua,

    // ── 右键菜单 ──
    DesktopNewFolder,
    /// 桌面图标：打开选中的那一个
    DesktopOpen,
    /// 桌面图标：在访达中显示（打开父目录）
    DesktopReveal,
    /// 桌面图标：移到废纸篓
    DesktopTrash,
    /// 桌面上的外接卷：推出（卸载）
    DesktopEject,
    /// 桌面：自由摆放 / 贴回网格
    DesktopToggleFreePlace,
    /// 桌面：整理图标（清掉自由坐标）
    DesktopArrange,
    /// 桌面图标：重新命名（Enter）
    DesktopRename,
    /// 桌面图标：显示简介（⌘I，开在访达里）
    DesktopGetInfo,
    /// 桌面图标：制作副本
    DesktopDuplicate,
    /// 桌面图标：制作替身（软链）
    DesktopAlias,
    /// 桌面图标：压缩
    DesktopCompress,
    /// 桌面图标：打标签 / 清除（`None`）
    DesktopTag(Option<crate::config::TagColor>),
    /// 桌面：整理方式
    DesktopSort(crate::desktop_icons::DesktopSort),
    /// 桌面：图标大小
    DesktopIconSize(crate::desktop_icons::DesktopIconSize),
    /// 桌面：切换网格间距
    DesktopWideGap,
    /// 桌面：切换标签位置（底 / 右）
    DesktopLabelRight,
    /// 桌面：使用叠放
    DesktopToggleStacks,
    /// 桌面：叠放方式（种类 / 修改日期）
    DesktopStackBy(crate::desktop_icons::StackBy),
    /// 访达侧栏：把第 n 个收藏移除
    FavoriteRemove(usize),
    ChangeWallpaper,
    OpenApp(&'static str),
    ShowAllWindows(&'static str),
    DockQuitApp(&'static str),
    /// Dock 右键「强制退出」：只对外部 `.desktop` 应用有意义
    DockForceQuitApp(&'static str),
    /// 在 Dock 右键里直接保留 / 移除固定项
    DockPinApp(&'static str, bool),
    /// Dock 叠放：切换分组方式
    DockStackBy(crate::desktop_icons::StackBy),
    /// Dock 叠放：打开下载文件夹本身
    OpenDockFolder,
    RevealConfig,
    OpenSettingsPane,
    SoftwareUpdate,

    /// 访达「共享」子菜单：拷贝所选文件的 `file://` 链接
    ShareCopyLink,
    /// 访达「共享」子菜单：用默认邮件客户端发出去
    ShareByMail,
    /// 把当前选中的文件夹收进侧栏收藏
    FavoriteAddSelected,
    /// 启动台右键：打开某个应用（扁平下标）
    LaunchpadOpen(usize),
    /// 启动台右键：打开一个文件夹（布局下标）
    LaunchpadFolder(usize),
    /// 启动台右键：从网格里藏起来
    LaunchpadHide(&'static str),
    /// 启动台右键：把一个条目挪进某个文件夹
    LaunchpadMoveTo {
        entry: usize,
        folder: usize,
    },
    /// 启动台右键：解散一个文件夹
    LaunchpadDissolve(usize),
    /// 启动台空白处右键：按名字整理
    LaunchpadSort,
    /// 启动台右键：恢复默认布局（取消隐藏 / 文件夹，按默认顺序重排）
    LaunchpadReset,
    /// 启动台右键：在访达里显示外部 `.desktop` 文件
    LaunchpadReveal(&'static str),
    /// 真实窗口标题栏右键：对 niri 窗口 id 执行一个动作
    NativeWindow {
        id: u64,
        action: NativeWindowAction,
    },
    /// 托盘菜单里点了一项（dbusmenu 的 item id）
    TrayItem {
        tray: usize,
        id: i32,
    },
    /// 第三方应用导出的全局菜单项；bus/path 存在 `App::bridge.app_menu` 里，
    /// 这里只带 dbusmenu 的 item id，保证 `Command` 仍然 `Copy`。
    ForeignItem(i32),
    /// 剪贴板历史浮层（Edit 菜单 / ⌃⌘V）
    ClipboardHistory,
    /// 打开「表情与符号」窗口（⌃⌘Space）
    EmojiPicker,
}

/// 一个菜单项
#[derive(Debug, Clone)]
pub enum Item {
    Action {
        label: String,
        shortcut: Option<&'static str>,
        /// 用户改过快捷键之后的角标（见 `keymap`）；`Some("")` = 明确不显示。
        shortcut_override: Option<String>,
        /// `None` = 没有后端，渲染成置灰且不接点击
        command: Option<Command>,
    },
    /// 带符号的菜单项
    ActionWithGlyph {
        label: String,
        glyph: Glyph,
        shortcut: Option<&'static str>,
        shortcut_override: Option<String>,
        command: Option<Command>,
    },
    /// 托盘（dbusmenu）项：图标、快捷键和勾选态都是运行时数据，
    /// 不能塞进上面两个用 `&'static str` 的变体。
    TrayAction {
        label: String,
        shortcut: Option<String>,
        /// 已解析成绝对路径的 PNG；找不到图标时为 `None`。
        icon: Option<String>,
        /// `Some(true)` 画勾，`Some(false)` 留空勾位，`None` 是普通项。
        checked: Option<bool>,
        command: Option<Command>,
    },
    /// 小标题
    Header(String),
    Separator,
    Submenu {
        label: String,
        children: Vec<Item>,
    },
}

impl Item {
    pub fn action(
        label: impl Into<String>,
        shortcut: Option<&'static str>,
        command: Command,
    ) -> Self {
        Item::Action {
            label: label.into(),
            shortcut,
            shortcut_override: None,
            command: Some(command),
        }
    }

    /// 没有后端的项：置灰、不接点击
    pub fn disabled(label: impl Into<String>, shortcut: Option<&'static str>) -> Self {
        Item::Action {
            label: label.into(),
            shortcut,
            shortcut_override: None,
            command: None,
        }
    }

    /// 有命令就可用，没有就置灰——菜单项比较多的分支用它少写一截
    pub fn maybe(
        label: impl Into<String>,
        shortcut: Option<&'static str>,
        command: Option<Command>,
    ) -> Self {
        Item::Action {
            label: label.into(),
            shortcut,
            shortcut_override: None,
            command,
        }
    }

    pub fn glyph(
        label: impl Into<String>,
        glyph: Glyph,
        shortcut: Option<&'static str>,
        command: Command,
    ) -> Self {
        Item::ActionWithGlyph {
            label: label.into(),
            glyph,
            shortcut,
            shortcut_override: None,
            command: Some(command),
        }
    }

    /// 菜单实际显示的角标：用户改过就用手改的，否则用静态缺省。
    fn shortcut_text(&self) -> Option<&str> {
        match self {
            Item::Action {
                shortcut,
                shortcut_override,
                ..
            }
            | Item::ActionWithGlyph {
                shortcut,
                shortcut_override,
                ..
            } => match shortcut_override {
                Some(text) if text.is_empty() => None,
                Some(text) => Some(text.as_str()),
                None => *shortcut,
            },
            _ => None,
        }
    }

    /// 把用户快捷键表套到菜单角标上（递归子菜单）。
    fn apply_keymap(&mut self, keymap: &crate::keymap::Keymap) {
        match self {
            Item::Action {
                command: Some(command),
                shortcut_override,
                ..
            }
            | Item::ActionWithGlyph {
                command: Some(command),
                shortcut_override,
                ..
            } => {
                if let Some(action) = crate::keymap::action_of_command(command) {
                    // 空串 = 用户清掉了绑定，渲染时按「没有角标」处理
                    *shortcut_override = Some(keymap.display(action).unwrap_or_default());
                }
            }
            Item::Submenu { children, .. } => {
                for child in children {
                    child.apply_keymap(keymap);
                }
            }
            _ => {}
        }
    }

    pub fn header(label: impl Into<String>) -> Self {
        Item::Header(label.into())
    }

    pub fn submenu(label: impl Into<String>, children: Vec<Item>) -> Self {
        Item::Submenu {
            label: label.into(),
            children,
        }
    }

    /// 托盘项：动态图标/快捷键/勾选态，命令仍是 `TrayItem`。
    pub fn tray_action(
        label: impl Into<String>,
        shortcut: Option<String>,
        icon: Option<String>,
        checked: Option<bool>,
        command: Command,
    ) -> Self {
        Item::TrayAction {
            label: label.into(),
            shortcut,
            icon,
            checked,
            command: Some(command),
        }
    }

    /// 这一项要执行的命令（分隔线、小标题、子菜单都没有）
    pub fn command(&self) -> Option<Command> {
        match self {
            Item::Action { command, .. }
            | Item::ActionWithGlyph { command, .. }
            | Item::TrayAction { command, .. } => *command,
            Item::Header(_) | Item::Separator | Item::Submenu { .. } => None,
        }
    }

    /// 悬停能停上去的项：有命令的，以及带子菜单的。
    fn is_hoverable(&self) -> bool {
        match self {
            Item::Action { command, .. }
            | Item::ActionWithGlyph { command, .. }
            | Item::TrayAction { command, .. } => command.is_some(),
            Item::Submenu { .. } => true,
            Item::Header(_) | Item::Separator => false,
        }
    }
}

/// 一个顶层菜单
#[derive(Debug, Clone)]
pub struct Menu {
    pub title: String,
    pub items: Vec<Item>,
}

/// 菜单栏上固定显示的五个标题（应用名与苹果按钮另算，见 `menubar`）
///
/// 跟着语言变，所以是函数不是常量表。数量和顺序必须和 `menus()` 里
/// 「苹果 / 应用之后的五项」严格一致：菜单栏按这里的下标去点 `menus()`。
pub fn titles() -> [&'static str; 5] {
    [
        t("文件", "File"),
        t("编辑", "Edit"),
        t("显示", "View"),
        t("窗口", "Window"),
        t("帮助", "Help"),
    ]
}

/// 当前菜单栏该显示哪些顶层标题。
///
/// 真实应用导出 DBusMenu 时，文件/编辑/显示/窗口/帮助由它自己的菜单树决定，
/// 数量和文字都可能变；没有导出就回退固定五项。苹果菜单与应用菜单不在这里，
/// 它们由 `menubar` 单独画。
pub fn titles_for(app: &App) -> Vec<String> {
    if let Some(menus) = foreign_menus(app) {
        return menus.into_iter().map(|menu| menu.title).collect();
    }
    titles().iter().map(|title| (*title).to_string()).collect()
}

/// 前台真实应用导出的顶层菜单；`None` = 没有导出 / 回执已经过期。
fn foreign_menus(app: &App) -> Option<Vec<Menu>> {
    let menu = app.bridge.app_menu.as_ref()?;
    // 焦点已经换走：旧回执不能挂在别人的菜单栏上。
    if Some(menu.window_id) != app.niri.focused {
        return None;
    }

    let mut menus = Vec::new();
    for root in &menu.roots {
        push_foreign_root(root, &mut menus);
    }
    if menus.is_empty() { None } else { Some(menus) }
}

/// 顶层项一般就是 File/Edit；个别应用把所有东西塞在一个空标题的根节点下，
/// 这时把它的子项提升成顶层，避免菜单栏出现一个没有文字的格子。
fn push_foreign_root(root: &aqua_bridge::TrayMenuItem, menus: &mut Vec<Menu>) {
    if root.separator {
        return;
    }
    if root.label.trim().is_empty() {
        for child in &root.children {
            push_foreign_root(child, menus);
        }
        return;
    }
    menus.push(Menu {
        title: root.label.trim().to_string(),
        items: foreign_items(&root.children),
    });
}

fn foreign_items(items: &[aqua_bridge::TrayMenuItem]) -> Vec<Item> {
    items
        .iter()
        .filter_map(|item| {
            if item.separator {
                return Some(Item::Separator);
            }
            let label = item.label.trim();
            if label.is_empty() {
                return None;
            }
            if !item.children.is_empty() {
                return Some(Item::submenu(label, foreign_items(&item.children)));
            }
            let icon = item
                .icon_name
                .as_deref()
                .and_then(crate::notification::theme_icon_file)
                .map(|path| path.to_string_lossy().to_string());
            Some(Item::TrayAction {
                label: label.to_string(),
                shortcut: item.shortcut.clone(),
                icon,
                checked: item.checked,
                command: item.enabled.then_some(Command::ForeignItem(item.id)),
            })
        })
        .collect()
}

/// 菜单面板宽度
pub const PANEL_WIDTH: f32 = 244.0;

/// Finder 的「打开方式」子菜单：只列真的有文件查看器的内置应用。
///
/// 最后一项交给系统关联（`xdg-open`）：内置查看器覆盖不到的后缀，
/// 用户在菜单里也有一个明确的出口，而不是对着「没有关联」的提示发呆。
fn open_with_items() -> Vec<Item> {
    vec![
        Item::action(t("文本编辑", "TextEdit"), None, Command::OpenWith("editor")),
        Item::action(t("预览", "Preview"), None, Command::OpenWith("preview")),
        Item::action(
            t("ElyOffice", "ElyOffice"),
            None,
            Command::OpenWith("elyoffice"),
        ),
        Item::Separator,
        Item::action(
            t("其他应用…", "Other…"),
            None,
            Command::OpenWith("external"),
        ),
    ]
}

/// 菜单树的顺序：0 苹果、1 应用、2–6 五个固定菜单
pub fn menus(app: &App) -> Vec<Menu> {
    let mut menus = vec![apple(app), application(app)];
    match foreign_menus(app) {
        // 真实应用导出了菜单：文件/编辑/显示/窗口/帮助整套换成它的树。
        Some(foreign) => menus.extend(foreign),
        None => menus.extend([file(app), edit(app), view(app), window(app), help(app)]),
    }
    // 用户改过快捷键后，菜单角标跟着走（否则改键之后菜单还在说旧组合）。
    for menu in &mut menus {
        for item in &mut menu.items {
            item.apply_keymap(&app.settings.shortcuts);
        }
    }
    menus
}

fn apple(app: &App) -> Menu {
    let mut recent: Vec<Item> = Vec::new();
    for (index, path) in app.recent_files.iter().take(6).enumerate() {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string());
        recent.push(Item::action(name, None, Command::OpenRecent(index)));
    }
    if recent.is_empty() {
        recent.push(Item::disabled(t("最近使用的项目", "Recent Items"), None));
    } else {
        recent.insert(0, Item::disabled(t("最近使用的项目", "Recent Items"), None));
    }

    let mut items = vec![
        Item::action(t("关于本机", "About This Mac"), None, Command::AboutMac),
        Item::Separator,
    ];
    // 系统不再有「安装到磁盘」这一步：ISO 启动就是正式系统，账户与密码
    // 由首次开机向导收集，改动落在状态盘上。苹果菜单里因此没有安装入口。
    items.push(Item::action(
        t("系统设置…", "System Settings…"),
        Some("⌘,"),
        Command::Settings,
    ));
    // 和 macOS 一样：系统设置下面就是软件更新，找版本号不用先翻进设置。
    items.push(Item::action(
        t("软件更新…", "Software Update…"),
        None,
        Command::SoftwareUpdate,
    ));
    items.push(Item::Separator);
    items.extend(recent);
    items.extend([
        Item::Separator,
        Item::action(
            t("强制退出…", "Force Quit…"),
            Some("⌥⌘⎋"),
            Command::ForceQuit,
        ),
        Item::Separator,
        Item::action(t("睡眠", "Sleep"), None, Command::Sleep),
        Item::action(t("重新启动…", "Restart…"), None, Command::Restart),
        Item::action(t("关机…", "Shut Down…"), None, Command::ShutDown),
        Item::Separator,
        // 没设锁屏密码时锁屏是假的（PAM 没有可验证的口令），
        // 置灰比点一下再弹「未启用锁屏」更直接（第 3 节）。
        if app.settings.account.lock_password {
            Item::action(
                t("锁定屏幕", "Lock Screen"),
                Some("⌃⌘Q"),
                Command::LockScreen,
            )
        } else {
            Item::disabled(
                t("锁定屏幕（未设置密码）", "Lock Screen (no password)"),
                Some("⌃⌘Q"),
            )
        },
        Item::Separator,
        if app.caffeine {
            Item::glyph(
                t("防止休眠", "Prevent Sleep"),
                Glyph::Check,
                None,
                Command::ToggleCaffeine,
            )
        } else {
            Item::action(
                t("防止休眠", "Prevent Sleep"),
                None,
                Command::ToggleCaffeine,
            )
        },
    ]);

    Menu {
        title: "Apple".to_string(),
        items,
    }
}

fn application(app: &App) -> Menu {
    let front = app.front();
    let name = front.name();
    // 真实应用在前：隐藏 / 退出都要落到那扇 niri 窗口上，不能再去关访达。
    // 它的文件/编辑菜单由 `foreign_menus` 单独接管；这里只保留应用级动作。
    let native = front.native_id().is_some();
    // 「设置…」是外壳的设置，不是真实应用的首选项；真实应用没有向外壳暴露
    // 「偏好设置」的通道，置灰比点了没反应更诚实。
    let settings = if native {
        Item::disabled(t("设置…", "Settings…"), Some("⌘,"))
    } else {
        Item::action(t("设置…", "Settings…"), Some("⌘,"), Command::Settings)
    };

    let items = vec![
        Item::action(
            i18n::t_fmt("关于 {}", "About {}", std::slice::from_ref(&name)),
            None,
            Command::AboutApp,
        ),
        Item::Separator,
        settings,
        Item::Separator,
        Item::action(
            i18n::t_fmt("隐藏 {}", "Hide {}", std::slice::from_ref(&name)),
            Some("⌘H"),
            Command::HideApp,
        ),
        Item::action(
            t("隐藏其他", "Hide Others"),
            Some("⌥⌘H"),
            Command::HideOthers,
        ),
        Item::action(t("全部显示", "Show All"), None, Command::ShowAllApps),
        Item::Separator,
        Item::action(
            i18n::t_fmt("退出 {}", "Quit {}", std::slice::from_ref(&name)),
            Some("⌘Q"),
            Command::QuitApp,
        ),
    ];

    Menu { title: name, items }
}

fn file(app: &App) -> Menu {
    let Some(kind) = app.front_kind() else {
        // 真实应用在前：外壳读不到它的文档菜单（新建/保存/打印都在客户端里），
        // 只保留外壳真能做到的通用项，绝不把访达的「新建文件夹/移到废纸篓」
        // 摆成当前应用的菜单。
        return Menu {
            title: t("文件", "File").to_string(),
            items: vec![
                Item::action(
                    t("关闭窗口", "Close Window"),
                    Some("⌘W"),
                    Command::CloseWindow,
                ),
                Item::Separator,
                Item::action(t("退出", "Quit"), Some("⌘Q"), Command::QuitApp),
            ],
        };
    };
    let window = app.focused_window();

    let items = match kind {
        Kind::Finder => {
            let mut items = vec![
                Item::action(
                    t("新建访达窗口", "New Finder Window"),
                    Some("⌘N"),
                    Command::NewFinderWindow,
                ),
                Item::action(
                    t("新建标签页", "New Tab"),
                    Some("⌘T"),
                    Command::NewFinderTab,
                ),
                Item::action(
                    t("新建文件夹", "New Folder"),
                    Some("⇧⌘N"),
                    Command::NewFolder,
                ),
                Item::Separator,
                Item::action(
                    t("连接服务器…", "Connect to Server…"),
                    Some("⌘K"),
                    Command::ConnectServer,
                ),
                Item::Separator,
                Item::action(
                    t("连接服务器…", "Connect to Server…"),
                    Some("⌘K"),
                    Command::ConnectServer,
                ),
                Item::Separator,
                Item::maybe(t("打开", "Open"), Some("⌘O"), Some(Command::OpenSelected)),
                Item::Submenu {
                    label: t("打开方式", "Open With").to_string(),
                    children: open_with_items(),
                },
                Item::maybe(
                    t("制作副本", "Duplicate"),
                    Some("⌘D"),
                    Some(Command::DuplicateFiles),
                ),
                Item::maybe(
                    t("制作替身", "Make Alias"),
                    Some("⌘L"),
                    Some(Command::MakeAlias),
                ),
                Item::maybe(
                    t("压缩", "Compress"),
                    None,
                    Some(Command::CompressSelection),
                ),
                Item::maybe(t("解压", "Extract"), None, Some(Command::ExtractSelection)),
                Item::maybe(
                    t("添加到暂存架", "Add to Shelf"),
                    None,
                    Some(Command::AddToShelf),
                ),
                Item::action(
                    t("关闭窗口", "Close Window"),
                    Some("⌘W"),
                    Command::CloseWindow,
                ),
                Item::Separator,
                Item::maybe(
                    t("显示简介", "Get Info"),
                    Some("⌘I"),
                    Some(Command::GetInfo),
                ),
                Item::maybe(t("重新命名", "Rename"), None, Some(Command::RenameSelected)),
                Item::maybe(
                    t("批量重命名…", "Rename Multiple…"),
                    Some("⇧⌘R"),
                    Some(Command::BatchRename),
                ),
            ];

            if window
                .and_then(|model| model.content.finder())
                .is_some_and(|finder| finder.cwd == crate::config::trash_dir())
            {
                items.push(Item::Separator);
                items.push(Item::maybe(
                    t("放回原处", "Put Back"),
                    Some("⌘⌫"),
                    Some(Command::PutBack),
                ));
                items.push(Item::action(
                    t("清倒废纸篓", "Empty Trash"),
                    Some("⇧⌘⌫"),
                    Command::EmptyTrash,
                ));
            } else {
                items.push(Item::Separator);
                items.push(Item::maybe(
                    t("移到废纸篓", "Move to Trash"),
                    Some("⌘⌫"),
                    Some(Command::MoveToTrash),
                ));
            }

            items
        }
        Kind::Editor => vec![
            Item::action(
                t("新建文稿", "New Document"),
                Some("⌘N"),
                Command::NewDocument,
            ),
            Item::action(t("打开…", "Open…"), Some("⌘O"), Command::OpenFile),
            Item::Separator,
            Item::action(t("存储", "Save"), Some("⌘S"), Command::Save),
            Item::action(t("存储为…", "Save As…"), Some("⇧⌘S"), Command::SaveAs),
            Item::Separator,
            Item::action(t("打印…", "Print…"), Some("⌘P"), Command::PrintDocument),
            Item::Separator,
            Item::action(
                t("关闭窗口", "Close Window"),
                Some("⌘W"),
                Command::CloseWindow,
            ),
        ],
        Kind::Notes => vec![
            Item::action(t("新建便签", "New Note"), Some("⌘N"), Command::NewNote),
            Item::maybe(
                t("删除便签", "Delete Note"),
                Some("⌘⌫"),
                Some(Command::DeleteNote),
            ),
            Item::Separator,
            Item::action(
                t("关闭窗口", "Close Window"),
                Some("⌘W"),
                Command::CloseWindow,
            ),
        ],
        Kind::Preview => {
            // 没打开文件时打印没有意义，置灰比弹一个空面板诚实。
            let printable = app.focused_window().is_some_and(|model| {
                matches!(&model.content, crate::apps::Content::Preview(preview) if preview.path.is_some())
            });
            vec![
                Item::maybe(
                    t("打印…", "Print…"),
                    Some("⌘P"),
                    printable.then_some(Command::PrintDocument),
                ),
                Item::Separator,
                Item::action(
                    t("关闭窗口", "Close Window"),
                    Some("⌘W"),
                    Command::CloseWindow,
                ),
            ]
        }
        _ => vec![Item::action(
            t("关闭窗口", "Close Window"),
            Some("⌘W"),
            Command::CloseWindow,
        )],
    };

    Menu {
        title: t("文件", "File").to_string(),
        items,
    }
}

fn edit(app: &App) -> Menu {
    let kind = app.front_kind();
    let textual = matches!(kind, Some(Kind::Editor | Kind::Notes));
    let finder = kind == Some(Kind::Finder);

    let mut items = vec![
        Item::maybe(
            t("撤销", "Undo"),
            Some("⌘Z"),
            textual.then_some(Command::Undo),
        ),
        Item::maybe(
            t("重做", "Redo"),
            Some("⇧⌘Z"),
            textual.then_some(Command::Redo),
        ),
        Item::Separator,
        Item::maybe(
            t("剪切", "Cut"),
            Some("⌘X"),
            if finder {
                Some(Command::CutFiles)
            } else {
                textual.then_some(Command::Cut)
            },
        ),
        Item::maybe(
            t("拷贝", "Copy"),
            Some("⌘C"),
            if textual {
                Some(Command::Copy)
            } else if finder {
                Some(Command::CopyFiles)
            } else {
                None
            },
        ),
        Item::maybe(
            t("粘贴", "Paste"),
            Some("⌘V"),
            if finder {
                Some(Command::PasteFiles)
            } else {
                textual.then_some(Command::Paste)
            },
        ),
        Item::Separator,
        Item::maybe(
            t("全选", "Select All"),
            Some("⌘A"),
            (textual || finder).then_some(Command::SelectAll),
        ),
        Item::Separator,
        // 托盘和剪贴板都是「系统级」的（不属于哪个应用），放在 Edit 底部，
        // 和 macOS 的「剪贴板历史」第三方工具位置一致。
        // 没有 cliphist 的平台（FreeBSD 首版）直接不渲染入口。
        Item::maybe(
            t("剪贴板历史…", "Clipboard History…"),
            Some("⌃⌘V"),
            aqua_platform::caps::caps()
                .clipboard_history
                .then_some(Command::ClipboardHistory),
        ),
        Item::action(
            t("表情与符号…", "Emoji & Symbols…"),
            Some("⌃⌘Space"),
            Command::EmojiPicker,
        ),
    ];

    if finder {
        items.push(Item::Separator);
        items.push(Item::action(
            t("拷贝路径", "Copy Path"),
            None,
            Command::CopyPath,
        ));
        items.push(Item::action(
            t("显示隐藏文件", "Show Hidden Files"),
            Some("⇧⌘."),
            Command::ToggleHidden,
        ));
    }

    Menu {
        title: t("编辑", "Edit").to_string(),
        items,
    }
}

fn view(app: &App) -> Menu {
    let kind = app.front_kind();
    let mut items: Vec<Item> = Vec::new();

    if kind == Some(Kind::Finder) {
        let sort = app
            .focused_window()
            .and_then(|model| model.content.finder())
            .map(|finder| finder.sort)
            .unwrap_or(finder::Sort::Name);

        let sort_item = |label: &str, value: finder::Sort| {
            let command = Command::Sort(value);
            if sort == value {
                Item::glyph(label, Glyph::Check, None, command)
            } else {
                Item::action(label, None, command)
            }
        };

        let view = app
            .focused_window()
            .and_then(|model| model.content.finder())
            .map(|finder| finder.view)
            .unwrap_or(finder::View::List);

        let view_item = |label: &str, shortcut: &'static str, value: finder::View| {
            let command = Command::FinderView(value);
            if view == value {
                Item::glyph(label, Glyph::Check, Some(shortcut), command)
            } else {
                Item::action(label, Some(shortcut), command)
            }
        };
        items.push(view_item("以列表显示", "⌘2", finder::View::List));
        items.push(view_item("以图标显示", "⌘1", finder::View::Icons));
        items.push(view_item("以分栏显示", "⌘3", finder::View::Columns));
        items.push(view_item("以画廊显示", "⌘4", finder::View::Gallery));
        items.push(Item::Separator);
        items.push(Item::header(t("排序方式", "Sort By")));
        items.push(sort_item(t("名称", "Name"), finder::Sort::Name));
        items.push(sort_item(
            t("修改日期", "Date Modified"),
            finder::Sort::Modified,
        ));
        items.push(sort_item(t("大小", "Size"), finder::Sort::Size));
        items.push(sort_item(t("种类", "Kind"), finder::Sort::Kind));

        let icon_size = app
            .focused_window()
            .and_then(|model| model.content.finder())
            .map(|finder| finder.icon_size)
            .unwrap_or(finder::IconSize::Medium);
        let arrange = app
            .focused_window()
            .and_then(|model| model.content.finder())
            .map(|finder| finder.arrange)
            .unwrap_or(finder::Arrange::None);

        items.push(Item::Separator);
        items.push(Item::header(t("图标大小", "Icon Size")));
        for size in [
            finder::IconSize::Small,
            finder::IconSize::Medium,
            finder::IconSize::Large,
        ] {
            let command = Command::IconSize(size);
            items.push(if icon_size == size {
                Item::glyph(size.label(), Glyph::Check, None, command)
            } else {
                Item::action(size.label(), None, command)
            });
        }

        items.push(Item::Separator);
        items.push(Item::header(t("整理方式", "Arrange By")));
        for value in [
            finder::Arrange::None,
            finder::Arrange::Kind,
            finder::Arrange::Modified,
        ] {
            let command = Command::Arrange(value);
            items.push(if arrange == value {
                Item::glyph(value.label(), Glyph::Check, None, command)
            } else {
                Item::action(value.label(), None, command)
            });
        }

        items.push(Item::Separator);
        items.push(Item::maybe(
            t("后退", "Back"),
            Some("⌘["),
            Some(Command::GoBack),
        ));
        items.push(Item::maybe(
            t("前进", "Forward"),
            Some("⌘]"),
            Some(Command::GoForward),
        ));
        items.push(Item::action(
            t("上一层文件夹", "Enclosing Folder"),
            Some("⌘↑"),
            Command::GoUp,
        ));
        items.push(Item::action(
            t("前往文件夹…", "Go to Folder…"),
            Some("⇧⌘G"),
            Command::GoToFolder,
        ));
        items.push(Item::Separator);
        items.push(Item::action(
            t("显示/隐藏侧栏", "Show/Hide Sidebar"),
            Some("⌃⌘S"),
            Command::ToggleSidebar,
        ));
        items.push(Item::action(
            t("显示隐藏文件", "Show Hidden Files"),
            Some("⇧⌘."),
            Command::ToggleHidden,
        ));
    } else if kind.is_some() {
        items.push(Item::action(
            t("进入全屏幕", "Enter Full Screen"),
            Some("⌃⌘F"),
            Command::Zoom,
        ));
        items.push(Item::Separator);
        items.push(Item::action(
            t("显示/隐藏侧栏", "Show/Hide Sidebar"),
            Some("⌃⌘S"),
            Command::ToggleSidebar,
        ));
    } else {
        // 真实应用在前：全屏/缩放由 niri 的动作负责，侧栏不属于它。
        items.push(Item::action(
            t("进入全屏幕", "Enter Full Screen"),
            Some("⌃⌘F"),
            Command::ToggleFullscreen,
        ));
    }

    items.push(Item::Separator);
    items.push(Item::action(
        if app.aqua.is_dark() {
            t("切换到浅色外观", "Use Light Appearance")
        } else {
            t("切换到深色外观", "Use Dark Appearance")
        },
        Some("⌃⌘D"),
        Command::ToggleTheme,
    ));

    Menu {
        title: t("显示", "View").to_string(),
        items,
    }
}

fn window(app: &App) -> Menu {
    let mut items = vec![
        Item::action(t("最小化", "Minimise"), Some("⌘M"), Command::Minimise),
        Item::action(t("缩放", "Zoom"), None, Command::Zoom),
        Item::action(
            t("进入全屏幕", "Enter Full Screen"),
            Some("⌃⌘F"),
            Command::ToggleFullscreen,
        ),
    ];

    if app.niri.connected {
        push_separator(&mut items);
        items.push(Item::action(
            t("拾取窗口", "Pick Window"),
            None,
            Command::PickWindow,
        ));
        items.push(Item::action(
            t("拾取颜色", "Pick Color"),
            None,
            Command::PickColor,
        ));
        // 屏幕共享：niri 的 Cast 有一个「动态目标」，设置后这一路共享采集的就是
        // 选中的窗口 / 显示器。没有按窗口发起共享的入口时，这个能力等于没接。
        //
        // 暂停只在真的有共享时才有意义：没有会话时这一项不占位。
        // niri 没有 pause/resume，暂停 = 清空动态目标（观众看不到画面），
        // 会话本身还在，所以能「继续」。
        let mut share = vec![
            Item::action(
                t("共享当前窗口", "Share Focused Window"),
                None,
                Command::ShareFocusedWindow,
            ),
            Item::action(
                t("共享主显示器", "Share Primary Display"),
                None,
                Command::SharePrimaryDisplay,
            ),
        ];
        if app.niri.sharing() {
            let paused = app.sharing_paused();
            share.push(Item::action(
                if paused {
                    t("继续共享", "Resume Sharing")
                } else {
                    t("暂停共享", "Pause Sharing")
                },
                None,
                if paused {
                    Command::ResumeSharing
                } else {
                    Command::PauseSharing
                },
            ));
            share.push(Item::Separator);
            share.push(Item::action(
                t("停止共享", "Stop Sharing"),
                None,
                Command::StopSharing,
            ));
        } else {
            // 没有会话时「停止共享」只会清一个空目标，置灰比点了没反应更诚实。
            share.push(Item::Separator);
            share.push(Item::disabled(t("停止共享", "Stop Sharing"), None));
        }
        items.push(Item::submenu(t("共享", "Share"), share));
    }

    // 多屏时给当前真实窗口一个「移到显示器」入口；单屏不占位。
    if app.niri.outputs.len() > 1 {
        push_separator(&mut items);
        items.push(Item::submenu(
            t("移到显示器", "Move to Display"),
            vec![
                Item::action(
                    t("左侧显示器", "Display on the Left"),
                    Some("⌃⌘←"),
                    Command::MoveWindowToMonitor("MoveWindowToMonitorLeft"),
                ),
                Item::action(
                    t("右侧显示器", "Display on the Right"),
                    Some("⌃⌘→"),
                    Command::MoveWindowToMonitor("MoveWindowToMonitorRight"),
                ),
                Item::action(
                    t("上方显示器", "Display Above"),
                    None,
                    Command::MoveWindowToMonitor("MoveWindowToMonitorUp"),
                ),
                Item::action(
                    t("下方显示器", "Display Below"),
                    None,
                    Command::MoveWindowToMonitor("MoveWindowToMonitorDown"),
                ),
            ],
        ));
    }

    if !app.windows.is_empty() {
        push_separator(&mut items);
        for model in app.windows.iter().rev().take(9) {
            let title = elide(&model.title(), 28);
            let command = Command::FocusWindow(model.id);
            if app.focused == model.id {
                items.push(Item::glyph(title, Glyph::Check, None, command));
            } else {
                items.push(Item::action(title, None, command));
            }
        }
    }

    // 最小化区（`aqua-minimized`）不是给用户看的桌面，跳过；编号按可见工作区连续算。
    let visible_workspaces: Vec<(u8, &aqua_niri::Workspace)> = app
        .niri
        .workspaces
        .iter()
        .filter(|workspace| !workspace.is_aqua_minimized())
        .take(10)
        .enumerate()
        .map(|(index, workspace)| (index as u8 + 1, workspace))
        .collect();
    if !visible_workspaces.is_empty() {
        push_separator(&mut items);
        items.push(Item::header(t("工作区", "Workspaces")));
        for (rank, workspace) in visible_workspaces {
            let command = Command::FocusWorkspace(rank);
            let title = workspace.name.clone().unwrap_or_else(|| format!("{rank}"));
            if workspace.focused {
                items.push(Item::glyph(title, Glyph::Check, None, command));
            } else {
                items.push(Item::action(title, None, command));
            }
        }
    }

    push_separator(&mut items);
    items.push(Item::action(t("暂存架", "Shelf"), None, Command::OpenShelf));
    items.push(Item::action(
        t("前置全部窗口", "Bring All to Front"),
        None,
        Command::BringAllToFront,
    ));

    Menu {
        title: t("窗口", "Window").to_string(),
        items,
    }
}

fn help(app: &App) -> Menu {
    let _ = app;
    Menu {
        title: t("帮助", "Help").to_string(),
        items: vec![
            Item::action(t("Aqua DE 帮助", "Aqua DE Help"), None, Command::Help),
            Item::action(t("键盘快捷键", "Keyboard Shortcuts"), None, Command::Help),
            Item::Separator,
            Item::action(t("关于 Aqua DE", "About Aqua DE"), None, Command::AboutAqua),
        ],
    }
}

fn elide(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }

    let head: String = text.chars().take(limit.saturating_sub(1)).collect();
    format!("{head}…")
}

/// 只在上一项不是分隔线时补一条。
///
/// 窗口菜单是条件拼出来的：没有真实窗口、没有工作区时，库函数连续 `push`
/// 三条分隔线，用户看到的就是「共享下面只有三条横线」。统一走这里，空段
/// 不会留下多余的分隔线。
fn push_separator(items: &mut Vec<Item>) {
    if !matches!(items.last(), Some(Item::Separator)) {
        items.push(Item::Separator);
    }
}

/// 一个右键菜单：屏幕坐标 + 菜单项
#[derive(Debug, Clone)]
pub struct ContextMenu {
    pub x: f32,
    pub y: f32,
    pub items: Vec<Item>,
}

impl ContextMenu {
    pub fn new(x: f32, y: f32, items: Vec<Item>) -> Self {
        Self { x, y, items }
    }

    pub fn menu(&self) -> Menu {
        Menu {
            title: String::new(),
            items: self.items.clone(),
        }
    }
}

fn is_archive(path: &std::path::Path) -> bool {
    matches!(
        path.extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_lowercase())
            .as_deref(),
        Some("zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "zst" | "7z" | "rar")
    )
}

/// Finder 右键的「标签」子菜单：先「无」，再七种颜色。
fn tag_menu() -> Item {
    let mut children = vec![Item::action(t("无", "None"), None, Command::ClearTag)];
    for color in crate::config::TagColor::ALL {
        children.push(Item::action(color.label(), None, Command::SetTag(color)));
    }
    Item::submenu(t("标签", "Tags"), children)
}

/// 文件行的右键菜单（Finder）
pub fn file_context(app: &App, window: u64, index: usize) -> Vec<Item> {
    let Some(model) = app.windows.iter().find(|model| model.id == window) else {
        return Vec::new();
    };
    let show_hidden = app.settings.show_hidden;
    let Some(entry) = model
        .content
        .finder()
        .and_then(|finder| finder.entry(index, show_hidden))
    else {
        return Vec::new();
    };

    let open = if entry.is_dir {
        Item::action(t("打开", "Open"), Some("⌘O"), Command::OpenSelected)
    } else {
        Item::action(t("打开", "Open"), Some("⌘O"), Command::OpenSelected)
    };

    let in_trash = model
        .content
        .finder()
        .is_some_and(|finder| finder.cwd == crate::config::trash_dir());

    let mut items = vec![open];
    if !entry.is_dir {
        items.push(Item::Submenu {
            label: t("打开方式", "Open With").to_string(),
            children: open_with_items(),
        });
        items.push(Item::action(
            t("快速查看", "Quick Look"),
            Some("Space"),
            Command::QuickLook,
        ));
    }
    items.extend([
        Item::Separator,
        Item::action(t("显示简介", "Get Info"), Some("⌘I"), Command::GetInfo),
        Item::action(t("重新命名", "Rename"), None, Command::RenameSelected),
        tag_menu(),
        Item::action(
            t("制作副本", "Duplicate"),
            Some("⌘D"),
            Command::DuplicateFiles,
        ),
        Item::action(t("制作替身", "Make Alias"), Some("⌘L"), Command::MakeAlias),
        Item::action(t("添加到暂存架", "Add to Shelf"), None, Command::AddToShelf),
        Item::Submenu {
            label: t("共享", "Share").to_string(),
            children: vec![
                Item::action(t("拷贝链接", "Copy Link"), None, Command::ShareCopyLink),
                Item::action(
                    t("通过邮件发送", "Send via Mail"),
                    None,
                    Command::ShareByMail,
                ),
            ],
        },
    ]);
    if entry.is_dir {
        items.push(Item::action(
            t("添加到侧栏", "Add to Sidebar"),
            None,
            Command::FavoriteAddSelected,
        ));
    }
    if model
        .content
        .finder()
        .is_some_and(|finder| finder.selected_count(show_hidden) >= 2)
    {
        items.push(Item::action(
            t("批量重命名…", "Rename Multiple…"),
            Some("⇧⌘R"),
            Command::BatchRename,
        ));
    }
    if is_archive(&entry.path) {
        items.push(Item::action(
            t("解压到此处", "Extract Here"),
            None,
            Command::ExtractSelection,
        ));
    } else {
        items.push(Item::action(
            t("压缩", "Compress"),
            None,
            Command::CompressSelection,
        ));
    }
    items.extend([
        Item::Separator,
        Item::action(t("拷贝", "Copy"), Some("⌘C"), Command::CopyFiles),
        Item::action(t("剪切", "Cut"), Some("⌘X"), Command::CutFiles),
        Item::action(t("拷贝路径", "Copy Path"), None, Command::CopyPath),
        Item::Separator,
    ]);
    if in_trash {
        items.push(Item::action(
            t("放回原处", "Put Back"),
            Some("⌘⌫"),
            Command::PutBack,
        ));
    } else {
        items.push(Item::action(
            t("移到废纸篓", "Move to Trash"),
            Some("⌘⌫"),
            Command::MoveToTrash,
        ));
    }
    items
}

/// 桌面右键菜单
pub fn desktop_context(
    free_place: bool,
    stacks: bool,
    stack_by: crate::desktop_icons::StackBy,
    sort: crate::desktop_icons::DesktopSort,
    icon_size: crate::desktop_icons::DesktopIconSize,
    wide_gap: bool,
    label_right: bool,
) -> Vec<Item> {
    use crate::desktop_icons::{DesktopIconSize, DesktopSort, StackBy};

    let mut stack_items = Vec::with_capacity(StackBy::ALL.len());
    for option in StackBy::ALL {
        stack_items.push(Item::tray_action(
            option.label(),
            None,
            None,
            Some(option == stack_by),
            Command::DesktopStackBy(option),
        ));
    }

    let mut sort_items = Vec::with_capacity(DesktopSort::ALL.len());
    for option in DesktopSort::ALL {
        sort_items.push(Item::tray_action(
            option.label(),
            None,
            None,
            Some(option == sort),
            Command::DesktopSort(option),
        ));
    }

    let mut size_items = Vec::with_capacity(DesktopIconSize::ALL.len());
    for option in DesktopIconSize::ALL {
        size_items.push(Item::tray_action(
            option.label(),
            None,
            None,
            Some(option == icon_size),
            Command::DesktopIconSize(option),
        ));
    }

    vec![
        Item::action(
            t("新建文件夹", "New Folder"),
            Some("⇧⌘N"),
            Command::DesktopNewFolder,
        ),
        Item::Separator,
        // macOS 的「整理方式」在最上面：选一次就把桌面重排一遍
        Item::submenu(t("整理方式", "Sort By"), sort_items),
        Item::action(t("清理", "Clean Up"), None, Command::DesktopArrange),
        Item::action(
            if free_place {
                t("贴回网格", "Snap to Grid")
            } else {
                t("自由摆放", "Free Arrange")
            },
            None,
            Command::DesktopToggleFreePlace,
        ),
        Item::tray_action(
            t("使用叠放", "Use Stacks"),
            None,
            None,
            Some(stacks),
            Command::DesktopToggleStacks,
        ),
        Item::submenu(t("叠放方式", "Stack By"), stack_items),
        Item::Separator,
        Item::submenu(t("图标大小", "Icon Size"), size_items),
        Item::tray_action(
            t("宽松网格", "Wide Grid"),
            None,
            None,
            Some(wide_gap),
            Command::DesktopWideGap,
        ),
        Item::tray_action(
            t("标签在右侧", "Labels on Right"),
            None,
            None,
            Some(label_right),
            Command::DesktopLabelRight,
        ),
        Item::Separator,
        Item::action(
            t("更改壁纸…", "Change Wallpaper…"),
            None,
            Command::ChangeWallpaper,
        ),
        Item::action(
            t("系统设置…", "System Settings…"),
            Some("⌘,"),
            Command::OpenSettingsPane,
        ),
        Item::Separator,
        Item::action(
            t("显示隐藏文件", "Show Hidden Files"),
            Some("⇧⌘."),
            Command::ToggleHidden,
        ),
    ]
}

/// 桌面图标的右键菜单。`volume` = 外接卷（只给推出，不给废纸篓）。
pub fn desktop_icon_context(volume: bool) -> Vec<Item> {
    let mut tag_items = Vec::with_capacity(crate::config::TagColor::ALL.len() + 2);
    for color in crate::config::TagColor::ALL {
        tag_items.push(Item::action(
            color.label(),
            None,
            Command::DesktopTag(Some(color)),
        ));
    }
    tag_items.push(Item::Separator);
    tag_items.push(Item::action(
        t("清除标签", "Clear Tag"),
        None,
        Command::DesktopTag(None),
    ));

    let mut items = vec![
        Item::action(t("打开", "Open"), None, Command::DesktopOpen),
        Item::Separator,
        Item::action(
            t("在访达中显示", "Show in Finder"),
            None,
            Command::DesktopReveal,
        ),
    ];
    if !volume {
        items.push(Item::action(
            t("重新命名", "Rename"),
            Some("↩"),
            Command::DesktopRename,
        ));
        items.push(Item::action(
            t("制作副本", "Duplicate"),
            Some("⌘D"),
            Command::DesktopDuplicate,
        ));
        items.push(Item::action(
            t("制作替身", "Make Alias"),
            Some("⌘L"),
            Command::DesktopAlias,
        ));
        items.push(Item::action(
            t("压缩", "Compress"),
            None,
            Command::DesktopCompress,
        ));
    }
    items.push(Item::submenu(t("标签", "Tags"), tag_items));
    items.push(Item::Separator);
    items.push(Item::action(
        t("显示简介", "Get Info"),
        Some("⌘I"),
        Command::DesktopGetInfo,
    ));
    items.push(Item::Separator);
    if volume {
        // 外接卷没有「移到废纸篓」：拔盘前只该推出，不该往回收站里搬挂载点。
        items.push(Item::action(
            t("推出", "Eject"),
            Some("⌘E"),
            Command::DesktopEject,
        ));
    } else {
        items.push(Item::action(
            t("移到废纸篓", "Move to Trash"),
            Some("⌘⌫"),
            Command::DesktopTrash,
        ));
    }
    items
}

/// Dock 右键菜单
pub fn dock_context(app: &App, index: usize) -> Vec<Item> {
    let Some(item) = crate::dock::items().get(index).copied() else {
        return Vec::new();
    };

    match item.key {
        "trash" => vec![
            Item::action(
                t("打开废纸篓", "Open Trash"),
                None,
                Command::OpenApp("trash"),
            ),
            Item::Separator,
            Item::action(
                t("清倒废纸篓", "Empty Trash"),
                Some("⇧⌘⌫"),
                Command::EmptyBin,
            ),
        ],
        "folder" => vec![
            Item::action(
                t("打开「下载」", "Open Downloads"),
                None,
                Command::OpenApp("folder"),
            ),
            Item::action(
                t("打开下载文件夹", "Open Downloads Folder"),
                None,
                Command::OpenDockFolder,
            ),
            Item::Separator,
            Item::Submenu {
                label: t("叠放方式", "Stack By").to_string(),
                children: crate::desktop_icons::StackBy::ALL
                    .into_iter()
                    .map(|by| Item::action(by.label(), None, Command::DockStackBy(by)))
                    .collect(),
            },
        ],
        "launchpad" => vec![Item::action(
            t("打开启动台", "Open Launchpad"),
            None,
            Command::OpenApp("launchpad"),
        )],
        key => {
            let running =
                app.dock_running(index) || app.windows.iter().any(|model| model.app == key);

            let mut items = vec![Item::action(t("打开", "Open"), None, Command::OpenApp(key))];

            // 固定项才能在 Dock 上直接移除；未固定且可固定的应用可以就地保留。
            let pinned = app.settings.dock_apps.iter().any(|known| known == key);
            if pinned {
                items.push(Item::action(
                    t("从程序坞移除", "Remove from Dock"),
                    None,
                    Command::DockPinApp(key, false),
                ));
            } else if crate::dock::pinnable_key(key).is_some() {
                items.push(Item::action(
                    t("保留在程序坞", "Keep in Dock"),
                    None,
                    Command::DockPinApp(key, true),
                ));
            }

            // 内置窗口同样是这个应用的窗口：列出来，点一条就取消最小化并置顶。
            let builtin: Vec<&crate::window::Model> = app
                .windows
                .iter()
                .filter(|model| model.app == key)
                .take(6)
                .collect();
            if !builtin.is_empty() {
                items.push(Item::Separator);
                for model in builtin {
                    items.push(Item::action(
                        elide(&model.title(), 32),
                        None,
                        Command::FocusWindow(model.id),
                    ));
                }
            }

            // Dock 右键直接列出这个应用真实打开的窗口（最多 6 条）。
            let real: Vec<&aqua_niri::ForeignWindow> = app
                .niri
                .windows
                .iter()
                .filter(|window| crate::dock::key_for_app_id(&window.app_id) == Some(key))
                .take(6)
                .collect();
            if !real.is_empty() {
                items.push(Item::Separator);
                for window in real {
                    items.push(Item::action(
                        elide(&window.title, 32),
                        None,
                        Command::FocusRealWindow(window.id),
                    ));
                }
            }

            if running {
                items.push(Item::action(
                    t("显示所有窗口", "Show All Windows"),
                    None,
                    Command::ShowAllWindows(key),
                ));
                items.push(Item::Separator);
                items.push(Item::action(
                    i18n::t_fmt("退出 {}", "Quit {}", &[item.name.to_string()]),
                    Some("⌘Q"),
                    Command::DockQuitApp(key),
                ));
                // 外部应用才有「强制退出」：内置窗口没有进程可杀。
                if crate::dock::is_desktop_key(key) {
                    items.push(Item::action(
                        i18n::t_fmt("强制退出 {}", "Force Quit {}", &[item.name.to_string()]),
                        Some("⌥⌘⎋"),
                        Command::DockForceQuitApp(key),
                    ));
                }
            }

            items
        }
    }
}

/// 打开的子菜单（菜单栏下拉和右键菜单共用）。
///
/// `x` / `y` 是**屏幕坐标**：layer-shell 的 margin 只认整数，这里取整后由
/// `surfaces::scene` 直接当表面位置用。父面板不关，子菜单贴在它右边；
/// 屏幕右边放不下时翻到左边（见 `App::open_submenu`）。
#[derive(Debug, Clone)]
pub struct SubmenuPanel {
    /// 父项文字，只用于排查/日志，不画标题（macOS 的二级菜单也没有标题）。
    pub title: String,
    pub x: f32,
    pub y: f32,
    pub items: Vec<Item>,
    pub hover: Option<usize>,
}

/// 菜单面板
pub fn panel<'a>(aqua: Aqua, menu: &'a Menu, hovered: Option<usize>) -> Element<'a, Message> {
    panel_items(aqua, &menu.items, hovered)
}

/// 二级菜单面板：悬停/点击都走 `HoverSubmenu` / `SubmenuPressed`，
/// 和父菜单的 `hover_item` 分开记，移回父菜单时高亮不会串。
pub fn panel_submenu<'a>(
    aqua: Aqua,
    items: &'a [Item],
    hovered: Option<usize>,
) -> Element<'a, Message> {
    panel_items_inner(aqua, items, hovered, true)
}

/// 直接按条目切片画面板；右键菜单只存条目，没有 `Menu`。
pub fn panel_items<'a>(
    aqua: Aqua,
    items: &'a [Item],
    hovered: Option<usize>,
) -> Element<'a, Message> {
    panel_items_inner(aqua, items, hovered, false)
}

fn panel_items_inner<'a>(
    aqua: Aqua,
    items: &'a [Item],
    hovered: Option<usize>,
    submenu: bool,
) -> Element<'a, Message> {
    let mut rows: Vec<Element<'a, Message>> = Vec::with_capacity(items.len());

    for (index, item) in items.iter().enumerate() {
        let selected = hovered == Some(index) && item.is_hoverable();

        // 子菜单没有 `Command`（真正执行在二级面板里），但它本身是可点项：
        // 按 `command().is_some()` 判会把「共享 / 移到显示器」画成置灰。
        let enabled = matches!(item, Item::Submenu { .. }) || item.command().is_some();
        let ink = if selected {
            aqua.palette.label_on_accent
        } else {
            text_color(aqua, enabled)
        };
        let shortcut_ink = if selected {
            aqua_theme::with_alpha(aqua.palette.label_on_accent, 0.78)
        } else {
            aqua.palette.label_tertiary
        };

        rows.push(match item {
            Item::Separator => mouse_area(separator(aqua))
                .on_enter(hover_message(submenu, usize::MAX))
                .el(),
            Item::Header(text) => mouse_area(header(aqua, text))
                .on_enter(hover_message(submenu, usize::MAX))
                .el(),
            Item::Action {
                label: text,
                command,
                ..
            } => {
                let enabled = command.is_some();
                let inner = row![
                    label(text.as_str(), TextStyle::Body, ink),
                    aqua_ui::gap(Length::Fill, Length::Shrink),
                    match item.shortcut_text() {
                        Some(s) => label(s, TextStyle::Body, shortcut_ink),
                        None => aqua_ui::gap(0.0, 0.0),
                    },
                ]
                .align_y(Alignment::Center)
                .padding(Padding {
                    top: 0.0,
                    right: 8.0,
                    bottom: 0.0,
                    left: 8.0,
                })
                .width(Length::Fill);

                selectable(aqua, inner, selected, enabled, index, submenu)
            }
            Item::ActionWithGlyph {
                label: text,
                glyph,
                command,
                ..
            } => {
                let enabled = command.is_some();
                let inner = row![
                    icons::icon(*glyph, 12.0, ink),
                    aqua_ui::gap(6.0, 0.0),
                    label(text.as_str(), TextStyle::Body, ink),
                    aqua_ui::gap(Length::Fill, Length::Shrink),
                    match item.shortcut_text() {
                        Some(s) => label(s, TextStyle::Body, shortcut_ink),
                        None => aqua_ui::gap(0.0, 0.0),
                    },
                ]
                .align_y(Alignment::Center)
                .padding(Padding {
                    top: 0.0,
                    right: 8.0,
                    bottom: 0.0,
                    left: 8.0,
                })
                .width(Length::Fill);

                selectable(aqua, inner, selected, enabled, index, submenu)
            }
            Item::TrayAction {
                label: text,
                shortcut,
                icon,
                checked,
                command,
            } => {
                let enabled = command.is_some();
                // 勾位固定 12px：未勾项也留着，图标列才不会左右跳。
                let check = if *checked == Some(true) {
                    icons::icon(Glyph::Check, 12.0, ink).el()
                } else {
                    aqua_ui::gap(12.0, 0.0).el()
                };
                let picture = match icon {
                    Some(path) => iced::widget::image(crate::assets::path_handle(path))
                        .width(12.0)
                        .height(12.0)
                        .el(),
                    None => aqua_ui::gap(12.0, 0.0).el(),
                };
                let inner = row![
                    check,
                    aqua_ui::gap(4.0, 0.0),
                    picture,
                    aqua_ui::gap(6.0, 0.0),
                    label(text.as_str(), TextStyle::Body, ink),
                    aqua_ui::gap(Length::Fill, Length::Shrink),
                    match shortcut {
                        Some(s) => label(s.as_str(), TextStyle::Body, shortcut_ink),
                        None => aqua_ui::gap(0.0, 0.0),
                    },
                ]
                .align_y(Alignment::Center)
                .padding(Padding {
                    top: 0.0,
                    right: 8.0,
                    bottom: 0.0,
                    left: 8.0,
                })
                .width(Length::Fill);

                selectable(aqua, inner, selected, enabled, index, submenu)
            }
            Item::Submenu { label: text, .. } => {
                let inner = row![
                    label(text.as_str(), TextStyle::Body, ink),
                    aqua_ui::gap(Length::Fill, Length::Shrink),
                    icons::icon(
                        Glyph::ChevronRight,
                        10.0,
                        if selected {
                            ink
                        } else {
                            aqua.palette.label_tertiary
                        }
                    ),
                ]
                .align_y(Alignment::Center)
                .padding(Padding {
                    top: 0.0,
                    right: 8.0,
                    bottom: 0.0,
                    left: 8.0,
                })
                .width(Length::Fill);

                selectable(aqua, inner, selected, true, index, submenu)
            }
        });
    }

    let body = container(column(rows).spacing(0.0).width(Length::Fill))
        .padding(Padding {
            top: metrics::MENU_PAD_Y,
            right: metrics::MENU_PAD_X,
            bottom: metrics::MENU_PAD_Y,
            left: metrics::MENU_PAD_X,
        })
        .width(Length::Fixed(PANEL_WIDTH))
        .style(move |_theme| {
            aqua_ui::glass::material(aqua, metrics::MENU_RADIUS, aqua_theme::Elevation::Menu)
        });

    body.el()
}

fn text_color(aqua: Aqua, enabled: bool) -> Color {
    if enabled {
        aqua.text()
    } else {
        aqua.palette.label_tertiary
    }
}

/// 二级菜单用独立的消息，父面板的 `hover_item` 不被子菜单的鼠标移动改掉。
fn hover_message(submenu: bool, index: usize) -> Message {
    if submenu {
        Message::HoverSubmenu(index)
    } else {
        Message::HoverMenuItem(index)
    }
}

/// 统一的「行」：固定 24 高、圆角 8，选中用强调色铺满（macOS 菜单行）
fn selectable<'a>(
    aqua: Aqua,
    inner: impl iced::advanced::Widget<Message, iced::Theme, iced::Renderer> + 'a,
    selected: bool,
    enabled: bool,
    index: usize,
    submenu: bool,
) -> Element<'a, Message> {
    let fill = if selected {
        Some(aqua.palette.selection)
    } else {
        None
    };

    let cell = container(inner)
        .width(Length::Fill)
        .height(Length::Fixed(metrics::MENU_ROW))
        .style(move |_theme| container::Style {
            background: fill.map(aqua_ui::glass::solid),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: metrics::MENU_ROW_RADIUS.into(),
            },
            ..container::Style::default()
        });

    let area = mouse_area(cell).on_exit(hover_message(submenu, usize::MAX));

    if enabled {
        area.on_enter(hover_message(submenu, index))
            .on_press(if submenu {
                Message::SubmenuPressed(index)
            } else {
                Message::MenuItemPressed(index)
            })
            .el()
    } else {
        // 置灰项不接点击；指针压上去要把上一项的高亮摘掉
        area.on_enter(hover_message(submenu, usize::MAX)).el()
    }
}

/// 菜单面板的大致高度：用来在屏幕底部往上翻，避免右键菜单被切掉。
pub fn panel_height(items: &[Item]) -> f32 {
    items_height(items) + metrics::MENU_PAD_Y * 2.0
}

/// 条目从面板顶部到这一项上沿的高度（含面板的上内边距）。
///
/// 二级菜单要贴在父项那一行旁边：父项是第几个、前面有几条分隔线/小标题，
/// 都由这份高度决定。和 [`panel_height`] 用同一套行高，位置才不会偏。
pub fn item_offset(items: &[Item], index: usize) -> f32 {
    metrics::MENU_PAD_Y + items_height(&items[..index.min(items.len())])
}

fn items_height(items: &[Item]) -> f32 {
    items
        .iter()
        .map(|item| match item {
            Item::Separator => metrics::MENU_SEPARATOR,
            Item::Header(_) => metrics::MENU_HEADER,
            _ => metrics::MENU_ROW,
        })
        .sum()
}

fn separator<'a>(aqua: Aqua) -> Element<'a, Message> {
    let line = container(aqua_ui::gap(Length::Fill, Length::Fixed(1.0))).style(move |_theme| {
        container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.separator)),
            ..container::Style::default()
        }
    });

    container(line)
        .height(Length::Fixed(metrics::MENU_SEPARATOR))
        .padding(Padding {
            top: 5.0,
            right: 8.0,
            bottom: 5.0,
            left: 8.0,
        })
        .width(Length::Fill)
        .el()
}

fn header<'a>(aqua: Aqua, text: &'a str) -> Element<'a, Message> {
    container(label(
        text,
        TextStyle::Subheadline,
        aqua.palette.label_secondary,
    ))
    .height(Length::Fixed(metrics::MENU_HEADER))
    .padding(Padding {
        top: 5.0,
        right: 0.0,
        bottom: 4.0,
        left: 8.0,
    })
    .align_y(Alignment::End)
    .width(Length::Fill)
    .el()
}

/// 当前应用名（菜单栏左侧那一个）
pub fn app_name(app: &App) -> String {
    // 和 `application()` 共用 `App::front()`：菜单栏写谁，点开就是谁。
    app.front().name()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 生产菜单里不能有「按下只关菜单」的样张项。
    #[test]
    fn production_menus_have_no_design_sample() {
        let app = App::new(false, false, false);
        let menus = menus(&app);
        assert_eq!(menus.len(), 7, "苹果/应用/文件/编辑/显示/窗口/帮助");
        assert_eq!(
            menus.len(),
            titles().len() + 2,
            "菜单栏标题数和 `menus()` 必须一一对应，否则点「窗口」会开成「帮助」"
        );
        assert!(
            !menus
                .iter()
                .any(|menu| menu.title == "项目" || menu.title == "Item"),
            "第五个菜单是设计样张，不能进生产菜单栏"
        );
    }

    /// Dock 右键要能直接保留 / 移除固定项，而不是只能去设置页。
    /// 窗口菜单是条件拼出来的：没有真实窗口 / 工作区时不能留下连续分隔线。
    ///
    /// 用户反馈「共享下面没有东西，只有三条横线」就是 `window()` 连 push
    /// 三条 `Item::Separator` 造成的；这里把空段拼出来钉住。
    #[test]
    fn window_menu_has_no_stacked_separators() {
        let mut app = App::new(false, false, false);
        app.niri.connected = true;
        app.niri.windows.clear();
        app.niri.workspaces.clear();
        app.windows.clear();

        let menus = menus(&app);
        let window = menus
            .iter()
            .find(|menu| menu.title == t("窗口", "Window"))
            .expect("窗口菜单");
        for pair in window.items.windows(2) {
            assert!(
                !matches!((&pair[0], &pair[1]), (Item::Separator, Item::Separator)),
                "窗口菜单出现连续分隔线"
            );
        }

        // 共享子菜单必须有可点的内容（以前点击没有二级面板，像空菜单）。
        let share = window
            .items
            .iter()
            .find_map(|item| match item {
                Item::Submenu { label, children } if label == t("共享", "Share") => Some(children),
                _ => None,
            })
            .expect("niri 在线时窗口菜单应有共享子菜单");
        assert!(
            share.iter().filter(|item| item.command().is_some()).count() >= 2,
            "共享子菜单至少要能共享窗口 / 显示器"
        );
    }

    #[test]
    fn dock_context_can_pin_and_unpin_directly() {
        fn has_pin(items: &[Item], key: &'static str, pinned: bool) -> bool {
            items.iter().any(|item| match item {
                Item::Action { command, .. } | Item::ActionWithGlyph { command, .. } => {
                    command.as_ref() == Some(&Command::DockPinApp(key, pinned))
                }
                _ => false,
            })
        }

        let mut app = App::new(false, false, false);
        let index = crate::dock::items()
            .iter()
            .position(|item| item.key == "finder")
            .expect("Dock 里应有访达");

        assert!(has_pin(&dock_context(&app, index), "finder", false));
        app.settings.dock_apps.retain(|known| known != "finder");
        assert!(has_pin(&dock_context(&app, index), "finder", true));
    }

    /// 「打开方式」不能只列文本编辑和预览：Office 文档要能明确交给
    /// ElyOffice，剩下的一律给一个「其他应用」的出口。
    #[test]
    fn open_with_menu_offers_elyoffice_and_the_system() {
        fn has_command(items: &[Item], wanted: &Command) -> bool {
            items.iter().any(|item| match item {
                Item::Action { command, .. } | Item::ActionWithGlyph { command, .. } => {
                    command.as_ref() == Some(wanted)
                }
                Item::Submenu { children, .. } => has_command(children, wanted),
                _ => false,
            })
        }

        let app = App::new(false, false, false);
        let menus = menus(&app);
        for wanted in [
            Command::OpenWith("editor"),
            Command::OpenWith("preview"),
            Command::OpenWith("elyoffice"),
            Command::OpenWith("external"),
        ] {
            assert!(
                menus.iter().any(|menu| has_command(&menu.items, &wanted)),
                "文件菜单的「打开方式」少了 {wanted:?}"
            );
        }
    }

    fn find_shortcut(items: &[Item], command: &Command) -> Option<Option<String>> {
        for item in items {
            match item {
                Item::Action {
                    command: Some(item_command),
                    ..
                }
                | Item::ActionWithGlyph {
                    command: Some(item_command),
                    ..
                } if item_command == command => {
                    return Some(item.shortcut_text().map(str::to_string));
                }
                Item::Submenu { children, .. } => {
                    if let Some(found) = find_shortcut(children, command) {
                        return Some(found);
                    }
                }
                _ => {}
            }
        }
        None
    }

    #[test]
    fn tag_menu_has_none_plus_seven_colors() {
        match tag_menu() {
            Item::Submenu { children, .. } => {
                assert_eq!(children.len(), 8, "「无」+ 七种颜色");
                assert!(matches!(
                    &children[1],
                    Item::Action {
                        command: Some(Command::SetTag(_)),
                        ..
                    }
                ));
            }
            _ => panic!("标签必须是子菜单"),
        }
    }

    #[test]
    fn menu_labels_follow_the_keymap() {
        let mut app = crate::app::App::new(false, false, false);
        // 用「显示隐藏文件」验改键：它在查看菜单里恒存在，不随聚焦应用出现/消失
        app.settings.shortcuts.set(
            crate::keymap::Action::ShowHidden,
            Some(crate::keymap::Binding::new(
                true,
                false,
                true,
                false,
                crate::keymap::Key::Char('h'),
            )),
        );
        app.settings
            .shortcuts
            .set(crate::keymap::Action::Copy, None);

        let menus = menus(&app);
        let hidden = menus
            .iter()
            .find_map(|menu| find_shortcut(&menu.items, &Command::ToggleHidden))
            .flatten();
        assert_eq!(hidden.as_deref(), Some("⌥⌘H"), "改键后菜单角标要跟着变");

        let copy = menus
            .iter()
            .find_map(|menu| find_shortcut(&menu.items, &Command::CopyFiles))
            .flatten();
        assert_eq!(copy, None, "清掉的快捷键菜单不显示角标");

        // 没改过的动作仍显示缺省角标
        let window = menus
            .iter()
            .find_map(|menu| find_shortcut(&menu.items, &Command::CloseWindow))
            .flatten();
        assert_eq!(window.as_deref(), Some("⌘W"));
    }

    fn collect_commands(items: &[Item], out: &mut Vec<Command>) {
        for item in items {
            match item {
                Item::Action {
                    command: Some(command),
                    ..
                }
                | Item::ActionWithGlyph {
                    command: Some(command),
                    ..
                } => out.push(*command),
                Item::Submenu { children, .. } => collect_commands(children, out),
                _ => {}
            }
        }
    }

    #[test]
    fn dock_menu_uses_the_real_window_id_space() {
        let mut app = crate::app::App::new(false, false, false);
        // 真实窗口 id 从 1 起，和内置窗口 id 撞号是常态：这里故意用 2。
        app.niri.windows.push(aqua_niri::ForeignWindow {
            id: 2,
            title: "foot".into(),
            app_id: "foot".into(),
            pid: None,
            focused: false,
            workspace_id: Some(9),
            minimized: false,
            urgent: false,
            floating: true,
            layout: Default::default(),
        });
        let index = crate::dock::items()
            .iter()
            .position(|item| item.key == "terminal")
            .expect("Dock 里要有终端");

        let mut commands = Vec::new();
        collect_commands(&dock_context(&app, index), &mut commands);

        assert!(
            commands
                .iter()
                .any(|command| matches!(command, Command::FocusRealWindow(2))),
            "真实窗口必须走 FocusRealWindow，不能落进内置窗口的 id 命名空间"
        );
        assert!(
            !commands
                .iter()
                .any(|command| matches!(command, Command::FocusWindow(2))),
            "撞号的内置 FocusWindow 不能再混进真实窗口列表"
        );
    }

    /// 真实应用导出 DBusMenu 时，顶层标题整套换掉；点项只带 id，
    /// bus/path 留在 `bridge.app_menu`，保证 `Command` 仍然可 Copy。
    #[test]
    fn foreign_menu_replaces_fixed_titles_and_dispatches_item_ids() {
        use aqua_bridge::{AppMenu, TrayMenuItem};

        let mut app = App::new(false, false, false);
        app.niri.focused = Some(7);
        app.niri.windows.push(aqua_niri::ForeignWindow {
            id: 7,
            title: "Test".to_string(),
            app_id: "org.gnome.Test".to_string(),
            pid: Some(4242),
            focused: true,
            workspace_id: Some(1),
            minimized: false,
            urgent: false,
            floating: true,
            layout: Default::default(),
        });
        app.bridge.app_menu = Some(AppMenu {
            window_id: 7,
            app_id: "org.gnome.Test".to_string(),
            bus_name: "org.gnome.Test".to_string(),
            path: "/org/gtk/Application/anonymous".to_string(),
            roots: vec![
                TrayMenuItem {
                    id: 1,
                    label: "文件".to_string(),
                    enabled: true,
                    separator: false,
                    checked: None,
                    icon_name: None,
                    shortcut: None,
                    children: vec![
                        TrayMenuItem {
                            id: 2,
                            label: "新建".to_string(),
                            enabled: true,
                            separator: false,
                            checked: None,
                            icon_name: None,
                            shortcut: Some("Ctrl+N".to_string()),
                            children: Vec::new(),
                        },
                        TrayMenuItem {
                            id: 3,
                            label: String::new(),
                            enabled: false,
                            separator: true,
                            checked: None,
                            icon_name: None,
                            shortcut: None,
                            children: Vec::new(),
                        },
                        TrayMenuItem {
                            id: 4,
                            label: "最近".to_string(),
                            enabled: true,
                            separator: false,
                            checked: None,
                            icon_name: None,
                            shortcut: None,
                            children: vec![TrayMenuItem {
                                id: 5,
                                label: "文档".to_string(),
                                enabled: false,
                                separator: false,
                                checked: None,
                                icon_name: None,
                                shortcut: None,
                                children: Vec::new(),
                            }],
                        },
                    ],
                },
                TrayMenuItem {
                    id: 6,
                    label: "编辑".to_string(),
                    enabled: true,
                    separator: false,
                    checked: None,
                    icon_name: None,
                    shortcut: None,
                    children: vec![TrayMenuItem {
                        id: 7,
                        label: "复制".to_string(),
                        enabled: true,
                        separator: false,
                        checked: Some(true),
                        icon_name: None,
                        shortcut: Some("Ctrl+C".to_string()),
                        children: Vec::new(),
                    }],
                },
            ],
        });

        assert_eq!(
            titles_for(&app),
            vec!["文件".to_string(), "编辑".to_string()]
        );
        let menus = menus(&app);
        assert_eq!(menus.len(), 4, "苹果 + 应用 + 文件 + 编辑");
        assert_eq!(menus[2].title, "文件");
        assert!(matches!(
            &menus[2].items[0],
            Item::TrayAction {
                command: Some(Command::ForeignItem(2)),
                ..
            }
        ));
        assert!(matches!(menus[2].items[1], Item::Separator));
        match &menus[2].items[2] {
            Item::Submenu { children, .. } => assert!(matches!(
                &children[0],
                Item::TrayAction {
                    command: None, // dbusmenu 的 enabled=false
                    ..
                }
            )),
            other => panic!("最近使用应当是子菜单，实际是 {other:?}"),
        }
        assert!(matches!(
            &menus[3].items[0],
            Item::TrayAction {
                checked: Some(true),
                command: Some(Command::ForeignItem(7)),
                ..
            }
        ));
    }

    /// 焦点换了之后旧应用的菜单不能继续挂在菜单栏上。
    #[test]
    fn stale_foreign_menu_falls_back_to_the_shell_menus() {
        use aqua_bridge::{AppMenu, TrayMenuItem};

        let mut app = App::new(false, false, false);
        app.bridge.app_menu = Some(AppMenu {
            window_id: 7,
            app_id: "org.gnome.Test".to_string(),
            bus_name: "org.gnome.Test".to_string(),
            path: "/MenuBar".to_string(),
            roots: vec![TrayMenuItem {
                id: 1,
                label: "文件".to_string(),
                enabled: true,
                separator: false,
                checked: None,
                icon_name: None,
                shortcut: None,
                children: Vec::new(),
            }],
        });
        app.niri.focused = Some(8);
        assert_eq!(
            titles_for(&app),
            titles()
                .iter()
                .map(|title| (*title).to_string())
                .collect::<Vec<_>>()
        );
    }
}
