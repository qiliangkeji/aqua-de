//! 外壳应用状态与消息循环。
//!
//! iced 是单向数据流：所有交互都变成 `Message`，在 `update` 里改状态，
//! `view` 重建视图树。
//!
//! 这一层管的是「桌面」：窗口列表、焦点、菜单、Dock、浮层、会话（锁屏/关机）。
//! 每个窗口里跑什么在 `apps` 里，窗口装饰在 `window` 里；菜单命令是两者之间
//! 唯一的桥（`perform`）。文件、设置这些真实副作用最后都落到 `apps` 或
//! `config`，这里不直接碰用户文件。

use std::collections::BTreeSet;
use std::time::Duration;

use crate::{apps, control_center, desktop, drop, menu, notification, osd, status_menu, window};
use aqua_theme::Aqua;
use chrono::Local;
use iced::widget::text_editor;
use iced::{Element, Subscription, Task};

use crate::apps::{finder, notes, settings};
use crate::i18n::t;

/// `--log` 打开后，把每一条 Message 追加写进 message.log，用于交互冒烟排查
pub static LOG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn log(message: &Message) {
    use std::io::Write;
    use std::sync::atomic::Ordering;

    if !LOG.load(Ordering::Relaxed) {
        return;
    }

    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_file_path())
    {
        let _ = writeln!(file, "{message:?}");
    }
}

/// `--log` 的落盘位置：`$AQUA_LOG` 优先，否则 `$XDG_STATE_HOME/aqua/message.log`，
/// 再退回 `$HOME/.local/state/aqua/message.log`。不再写死某个开发机的绝对路径。
fn log_file_path() -> std::path::PathBuf {
    if let Some(path) = std::env::var_os("AQUA_LOG") {
        return std::path::PathBuf::from(path);
    }

    let base = std::env::var_os("XDG_STATE_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|home| std::path::PathBuf::from(home).join(".local").join("state"))
        })
        .unwrap_or_else(std::env::temp_dir);

    let dir = base.join("aqua");
    let _ = std::fs::create_dir_all(&dir);
    dir.join("message.log")
}

/// 从崩溃日志里挑一行给通知卡片：优先 `panicked at`，否则最后一条非空行。
fn crash_summary(log: &str) -> String {
    let line = log
        .lines()
        .rev()
        .find(|line| line.contains("panicked at"))
        .or_else(|| {
            log.lines()
                .rev()
                .find(|line| !line.trim().is_empty() && !line.trim_start().starts_with("---"))
        })
        .unwrap_or("(日志为空)");
    let line = line.trim();
    let mut summary: String = line.chars().take(140).collect();
    if line.chars().count() > 140 {
        summary.push('…');
    }
    summary
}

/// 键盘焦点所在的系统区域（macOS「全键盘控制」的三块自绘外壳）。
///
/// 菜单栏、Dock、状态区都不是 iced 的原生控件，焦点只能由外壳自己记；
/// 视觉统一画 2px 强调色环（见 `aqua_ui::focus`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusArea {
    MenuBar,
    Dock,
    Status,
}

#[derive(Debug, Clone)]
pub enum Message {
    /// 每秒一次，驱动时钟
    Tick,
    /// Esc：关掉所有浮层
    Escape,
    /// 点菜单栏标题（0 苹果 / 1 应用 / 2–7 固定菜单）
    ToggleMenu(usize),
    /// 在某块屏的菜单栏上点开菜单（`surfaces::on_output` 标上的输出下标）。
    ///
    /// 多屏时菜单必须开在「点的那块屏」上：`ToggleMenu` 只带菜单序号，
    /// 位置会被算到主屏去，副屏点「文件」会看到主屏弹出菜单。
    ToggleMenuOn(u8, usize),
    /// niri 那边来的事件（概览 / 键盘布局 / 输出）。
    ///
    /// 只带原始事件，状态存在 `App::niri` 里：脏表面由 `dirty_of` 按事件类型决定，
    /// 视图只读快照。这样 Windows 上没有 niri 也照常编译、照常出图。
    Niri(aqua_niri::Event),
    /// 服务层那边来的事件（音量 / 亮度 / 网络 / 电池 / 媒体）。
    ///
    /// 和 Niri 一样只带原始事件，状态存在 App::bridge 里：
    /// 界面只读投影，不自己再存一份。
    Bridge(aqua_bridge::Event),
    /// 后台任务回来了（目录扫描等）。Linux 上由 `layer_shell` 的主循环
    /// 每圈取一次；Windows 上由 `PollJobs` 订阅取。
    Job(crate::jobs::Job),
    /// 轮询后台队列。只在还有任务在飞的时候订阅，闲时一个 tick 都不发。
    PollJobs,
    /// 进程外控制通道的一行命令（`aqua-shell --cmd …`，见 `ipc.rs`）。
    Ipc(String),
    /// 带回执的控制命令：服务端等 `handle_ipc` 返回后把结果写回 socket。
    IpcRequest(String, std::sync::mpsc::Sender<String>),
    /// 悬停菜单栏标题（菜单已打开时用于横向切换）
    HoverTitle(Option<usize>),
    /// 悬停某块屏菜单栏上的标题（多屏：菜单跟着悬停那块屏走）
    HoverTitleOn(u8, usize),
    /// 悬停菜单栏右侧状态格（0 Wi-Fi / 1 音量 / 2 搜索 / 3 控制中心 / 4 时钟）
    HoverStatus(Option<usize>),
    /// 悬停内置窗口的红绿灯组（整组显示 ×/−/+ 字形）
    HoverTraffic(u64, bool),
    /// 悬停菜单项
    HoverMenuItem(usize),
    /// 点菜单项（执行 `menu::Command`；右键菜单也走这里）
    MenuItemPressed(usize),
    /// 悬停二级菜单项（`usize::MAX` = 离开）
    HoverSubmenu(usize),
    /// 点二级菜单项（执行 `menu::Command`）
    SubmenuPressed(usize),
    /// 深浅色切换
    ToggleTheme,
    /// 防止休眠（caffeine）：关掉空闲压暗/锁屏/睡眠
    ToggleCaffeine,
    /// 当前窗口全屏/退出全屏（⌃⌘F）
    ToggleFullscreen,
    ToggleControlCenter,
    ToggleNotificationCenter,
    /// 通知中心「清除」：清空当前通知栈
    ClearNotifications,
    /// 通知中心内部 Tab/Shift+Tab（5.3.12）
    NotificationFocusStep(isize),
    ToggleSpotlight,
    QueryChanged(String),
    /// 原生窗口收到的键盘事件（Windows 走 iced 订阅；Linux 由 shell 的输入层直接翻）
    /// 焦点区轮转（Tab / Shift+Tab，5.5.2）：菜单栏 → 状态区 → Dock → 窗口。
    FocusCycle {
        backwards: bool,
    },
    Keyboard(iced::keyboard::Event),
    /// 键盘进入某块外壳区域（⌃F2 菜单栏 / ⌃F3 Dock / ⌃F8 状态区）
    FocusArea(FocusArea),
    /// 设置 → 键盘：开始录制某个动作的快捷键
    ShortcutRecord(crate::keymap::Action),
    /// 录制完成：`Some` = 绑定成功，`None` = 用户按 Esc 取消
    ShortcutCaptured(Option<crate::keymap::Binding>),
    /// 清掉某个动作的快捷键（按下后不再触发）
    ShortcutClear(crate::keymap::Action),
    /// 恢复默认快捷键表
    ShortcutReset,
    /// 菜单栏上的指针横坐标（用于把下拉菜单对齐到标题下方）
    MenubarPointer(f32),
    /// Dock 指针位置（相对 Dock 左上角）
    DockHover(Option<f32>),
    /// 指针进/出屏幕底边的 Dock 触发条（自动隐藏用）
    DockEdge(bool),
    /// Dock 放大动画的一帧（只在 `dock_anim.moving()` 时由订阅发出）
    DockAnimTick,
    /// Dock 应用名气泡的延迟检查（只在有候选、气泡还没出来时发）
    DockBubbleTick,
    /// 窗口开合位移动画的一帧（只在有窗口在动时由订阅发出）
    WindowAnimTick,
    /// Dock 点击：启动 / 唤起对应应用
    DockPressed(usize),
    /// Dock 右键
    DockContext(usize),
    /// Dock 叠放：打开下载文件夹里的第 N 项
    DockStackOpen(usize),
    /// Dock 叠放：切换分组方式（种类 / 修改日期）
    DockStackBy(crate::desktop_icons::StackBy),
    /// Dock 叠放：悬停项（面板高亮）
    DockStackHover(Option<usize>),
    /// Dock 叠放：收起面板
    DockStackClose,
    /// Dock 叠放面板里的「打开下载文件夹」
    OpenDockFolder,
    /// 控制中心的开关
    ControlCenterToggle(control_center::Toggle),
    /// 控制中心的行体：展开/收起列表（不带开关语义，5.7.9）
    ControlCenterExpand(Option<control_center::Expand>),
    /// 控制中心内部 Tab/Shift+Tab（5.3.12）
    ControlCenterFocusStep(isize),
    /// 控制中心 Wi-Fi 列表里选一个网络
    ControlCenterWifi(String),
    /// 控制中心蓝牙列表里连/断一个设备
    ControlCenterBluetooth(String),
    /// 控制中心 VPN 行：连/断
    ControlCenterVpn(String),
    /// 控制中心声音卡：切输出设备
    ControlCenterOutput(String),
    /// 菜单栏状态格：打开/切换这块下拉面板
    StatusMenu(status_menu::Panel),
    /// 菜单栏固定状态格被点：⌘ 按下时起拖动，否则走原来的面板 / 设置动作。
    StatusFixedPress(&'static str),
    /// 状态面板里的动作
    StatusMenuMsg(status_menu::Msg),
    /// 深链到设置某一页（控制中心卡片「…」、通知中心齿轮都走这里）
    OpenSettingsPane(settings::Pane),
    /// 控制中心滑杆
    BrightnessChanged(f32),
    VolumeChanged(f32),
    /// 静音开关 / 媒体控制（控制中心「正在播放」与桥命令）
    ToggleMute,
    MediaPlayPause,
    MediaNext,
    MediaPrevious,
    MediaStop,
    /// 通知上的动作按钮（服务层 id + action key）
    NotificationAction(u32, String),
    /// 通知：指针进入/离开某一张
    NotifyHover(Option<usize>),
    /// 通知：在卡片上按下（准备点击或横划）
    NotifyPress(usize),
    /// 通知：横划中的指针位置（表面内坐标，用来算位移）
    NotifySwipe(usize, f32),
    /// 通知：横划中的**相对**位移（按压期间只信这一条，见 `Shell::input`）
    NotifySwipeDelta(f32),
    /// 通知：松开（位移够大就是划走，否则算点击）
    NotifyRelease(usize),
    /// 关掉某张通知（悬停时的 × 按钮）
    DismissNotification(usize),
    FocusWindow(u64),
    /// ⌘Tab / ⌘`：切换器里往前走一步。
    ///
    /// `apps = true` 是应用级（同一个应用只留一格），`false` 是同应用窗口循环。
    SwitchStep {
        apps: bool,
        backwards: bool,
    },
    /// 点切换器里的某一格
    SwitchPick(usize),
    /// 松手 / 回车：切到高亮项
    SwitchCommit,
    /// Esc：收起切换器，不切
    SwitchCancel,
    /// 概览底部工作区条：切到第 N 个工作区（niri `FocusWorkspace`，索引从 0 起）
    WorkspacePress(u8),
    /// 桌面坐标（相对窗口左上角，单位逻辑像素）
    DesktopPointer(f32, f32),
    /// 只记指针位置，不做拖拽/启动台那套副作用。
    ///
    /// 多表面模式（`surfaces::composite() == false`）原来只有 `DesktopPointer`
    /// 这一条会写 `self.pointer`，而它只由合成桌面发——于是 `WindowPress` 算
    /// 抓取锚点时读到的是开机时的 (0,0)，窗口按下就被拽飞十几像素、红绿灯也
    /// 点不中。宿主现在每个指针事件都先发这条。
    PointerAt(f32, f32),
    /// 指针的**相对位移**（拖拽/缩放期间用）。绝对坐标在窗口移动时会带进
    /// 窗口自己的位移，正反馈；这条不会。
    DesktopPointerDelta(f32, f32),
    /// 在某个窗口上按下（聚焦并准备拖拽）
    WindowPress(u64),
    /// 按在窗口内容上（非标题栏）：只聚焦/置前并收起浮层，不开始拖拽
    WindowActivate(u64),
    /// 按在窗口的某条边上（聚焦并准备缩放）
    WindowResizePress(u64, crate::window::Edge),
    /// 红绿灯：关闭/最小化/最佳尺寸
    WindowAction(u64, crate::window::Action),
    /// 右键点内置窗口的标题栏：在指针处弹出「移动 / 拼贴 / 全屏 / 最小化」
    WindowContext(u64),
    /// 点访达标题栏的代理图标：定位到这扇窗当前文件夹的父目录
    WindowProxy(u64),
    /// 标题栏菜单「拼贴到屏幕左/右半边」
    WindowSnap(u64, bool),
    /// 真实窗口：按下标题栏（窗口 id + 屏幕坐标）。开始拖拽并置前。
    ///
    /// 坐标由 `Shell::input` 在表面层给出——widget 的 `on_press` 不带坐标，
    /// 而拖真实窗口必须知道「按在窗口左上角偏多少」，否则一按就跳。
    FramePress(u64, f32, f32),
    /// 真实窗口：拖动中的指针位置（屏幕坐标）
    FrameDrag(u64, f32, f32),
    /// 真实窗口的红黄绿
    FrameAction(u64, crate::window::Action),
    /// 松开鼠标，结束拖拽
    DragEnd,
    /// ↑↓：移动当前浮层的选中项（Spotlight 的结果 / 打开的菜单 / Finder 的行）
    SelectionMove(i32),
    /// ←→：在打开的菜单之间横移（macOS 的菜单可以横着换）
    SelectionStep(i32),
    /// 回车：激活当前选中的那一项（打开应用 / 执行菜单命令 / 打开文件）
    SelectionAccept,
    /// Home / End：跳到当前列表的第一项 / 最后一项
    SelectionEdge(bool),
    /// PageUp / PageDown：翻页（访达里图标三行、列表十行）
    SelectionPage(i32),
    /// 点某条结果（下标 = 当前查询的第几条）
    SpotlightPick(usize),
    /// 在访达中显示 Spotlight 当前选中的文件
    SpotlightReveal,
    /// 把 Spotlight 当前选中文件的路径写进剪贴板
    SpotlightCopyPath,
    /// 指针进到某条结果上（macOS 里指针停在哪个就选哪个）
    SpotlightHover(usize),
    /// 结果行右键：打开 / 打开方式 / 在访达中显示 / 拷贝路径 / 移到废纸篓
    SpotlightContext(usize),
    /// 左键按在空白处：收起所有浮层
    BackgroundPressed,
    /// 桌面右键
    DesktopContext(f32, f32),
    /// 桌面图标：按下（选中 + 记成拖出候选）
    DesktopIconSelect(usize),
    /// 桌面图标：双击打开
    DesktopIconOpen(usize),
    /// 桌面图标：右键菜单
    DesktopIconContext(usize),
    /// 桌面空白处按下：开始框选（host 在背景按下后补发精确坐标）
    DesktopRubberStart(f32, f32),
    /// 框选拖动中
    DesktopRubberMove(f32, f32),
    /// 框选松手
    DesktopRubberEnd,
    /// 桌面 ⌘A / Esc
    DesktopSelectAll,
    DesktopSelectNone,
    /// 桌面 Space：快速查看选中的文件
    DesktopQuickLook,
    /// 桌面右键：自由摆放 / 整理图标
    DesktopToggleFreePlace,
    DesktopArrange,
    /// 桌面：重新命名（Enter；改名框自己发 Changed / Commit / Cancel）
    DesktopRenameStart,
    DesktopRenameChanged(String),
    DesktopRenameCommit,
    DesktopRenameCancel,
    /// 桌面：显示简介（⌘I）
    DesktopGetInfo,
    /// 桌面：「整理方式 / 图标大小 / 网格间距 / 标签位置」
    DesktopSortBy(crate::desktop_icons::DesktopSort),
    DesktopSetIconSize(crate::desktop_icons::DesktopIconSize),
    DesktopToggleWideGap,
    DesktopToggleLabelRight,
    /// 桌面：「使用叠放」开关与叠放方式
    DesktopToggleStacks,
    DesktopStackBy(crate::desktop_icons::StackBy),
    /// Dock 鼠标按下：先记拖动起点，松手才决定点击还是重排
    DockPressStart(usize),
    /// Dock 格子松手（Linux 多表面走 widget 事件，Windows 还会补一条 DragEnd）
    DockRelease,
    /// Dock 窗口卡：还原/置顶某一扇内置窗口（`Vec` 里的 id）
    DockWindowFocus(u64),
    /// 桌面目录变了，重画一次桌面表面（Refresh 只发这一条，不接别的逻辑）
    DesktopIconsRepaint,
    /// 窗口内容区的原始指针（截图工作台这类自绘画布用）。
    /// 吃掉一下点击，什么也不做。
    Nothing,
    /// 菜单栏「录制中」指示：打开设置里的录屏卡片。
    OpenRecordingSettings,
    /// 菜单栏隐私指示（摄像头/麦克风）→ 设置「隐私与安全性」。
    OpenPrivacySettings,

    // ── 应用内容 ──
    Finder(u64, finder::Msg),
    Settings(u64, settings::Msg),
    Editor(u64, crate::apps::editor::Msg),
    Preview(u64, crate::apps::preview::Msg),
    Screenshot(u64, crate::apps::screenshot::Msg),
    Calc(u64, crate::apps::calculator::Msg),
    Calendar(u64, crate::apps::calendar::Msg),
    Photos(u64, crate::apps::photos::Msg),
    Notes(u64, notes::Msg),
    Emoji(u64, crate::apps::emoji::Msg),
    Shelf(u64, crate::apps::shelf::Msg),

    // ── 桌面级动作 ──
    /// 执行一条菜单命令（快捷键也走这里）
    Run(menu::Command),
    /// 打开/关闭启动台
    ToggleLaunchpad,
    /// F11：显示桌面（收起所有窗口，再按一次放回）
    ToggleShowDesktop,
    LaunchpadQuery(String),
    /// 在启动台里按下某个格子（按下先记拖拽候选，松手才算点击）
    LaunchpadPress(usize),
    /// 点某一页的圆点
    LaunchpadPage(usize),
    /// 点开一个文件夹（`index` 是布局里的条目下标）
    LaunchpadFolderOpen(usize),
    /// 点文件夹浮层外面 / Esc：回到网格
    LaunchpadFolderClose,
    /// 开始重命名当前打开的文件夹
    LaunchpadFolderRenameStart,
    /// 重命名输入框内容
    LaunchpadFolderRenameChanged(String),
    /// 确认重命名
    LaunchpadFolderRenameCommit,
    /// 取消重命名，回到标题
    LaunchpadFolderRenameCancel,
    /// 解散当前文件夹
    LaunchpadFolderDissolve,
    /// 把文件夹里的第 n 个应用移回网格
    LaunchpadFolderRemoveApp(usize),
    /// 启动某个应用（`index` 是扁平应用列表下标，见 `App::launchpad_items`）
    LaunchpadPick(usize),
    /// 右键点启动台的格子：`entry` 是布局下标，`pick` 是扁平应用下标
    LaunchpadContext(usize, usize),
    /// 启动台空白处右键：整理 / 恢复默认布局
    LaunchpadBlankContext,
    /// 锁屏 / 关机那几个全屏页面上点一下
    SessionClick,
    /// 剪贴板读回来的文本（粘贴）
    PasteText(Option<String>),
    /// 别的应用把东西拖进了某块表面（`wl_data_device` 的 drop）。
    ///
    /// `kind` 是命中的表面类型（`Window(id)` 才知道该丢给哪个应用），
    /// `mime` 是实际读到的类型，`data` 是原始字节——解析在 `drop` 模块里，
    /// 所以 Windows 侧也能跑同一套单测。
    Dropped {
        kind: Option<crate::surfaces::Kind>,
        /// 松手点的屏幕坐标：Dock 上的文件落点要按它命中具体格子
        point: (f32, f32),
        mime: String,
        data: Vec<u8>,
    },
    /// 模态确认框的出口：确认 / 取消 / 「全部放弃」
    ConfirmAccept,
    ConfirmCancel,
    /// 三键确认框的中间一项：例如退出时「全部放弃」
    ConfirmDiscard,
    /// 0.1 秒心跳：外部拖拽悬停在文件夹上 0.6 秒后自动进入（spring-loading）。
    SpringTick,
    /// 打印面板：选打印机 / 改份数 / 提交 / 取消
    PrintSelect(String),
    PrintCopies(i32),
    PrintSubmit,
    PrintCancel,
    /// 打印选项：页码范围 / 双面 / 纸张 / 方向（缺口 1.6）
    PrintPageRanges(String),
    PrintDuplex(crate::print::Duplex),
    PrintMedia(String),
    PrintLandscape(bool),
    /// 扫描：刷新设备、改选项、开始扫描（缺口 1.6）。
    ScanRefresh,
    ScanSelect(String),
    ScanMode(String),
    ScanResolution(String),
    ScanSource(String),
    ScanPages(bool),
    ScanStart,
    ScanCancel,
    /// 连接到服务器（SMB / SFTP）：打开面板、改三个输入、提交、取消
    ConnectOpen,
    ConnectAddress(String),
    ConnectUser(String),
    ConnectPassword(String),
    ConnectSubmit,
    ConnectCancel,
    /// portal `Access` 权限对话框的两个出口（允许 / 不允许）
    AccessAllow,
    AccessDeny,
    /// portal `Access` 的 `choices` 单选：第几个 choice，选中哪个 option id
    AccessChoice(usize, String),

    // ── 托盘 / polkit / 剪贴板（W5）──
    /// 点托盘图标：左键走 SNI 的 Activate
    TrayPressed(usize),
    /// 右键托盘图标：弹 dbusmenu
    TrayContext(usize),
    /// 悬停第几个托盘图标（只影响菜单栏那一格的高亮）
    HoverTray(Option<usize>),
    /// polkit 密码框里的字
    PolkitInput(String),
    /// polkit：回车 / 点「好」
    PolkitSubmit,
    /// polkit：Esc / 点「取消」
    PolkitCancel,
    /// 剪贴板历史浮层开合
    ToggleClipboard,
    /// 剪贴板浮层里点一条（写回系统剪贴板）
    ClipboardPick(usize),
    /// 剪贴板浮层里上下挪选中项（键盘导航）
    ClipboardMove(isize),
    /// 剪贴板浮层里指针进/出某一条（`None` = 离开全部）
    ClipboardHover(Option<usize>),
    /// 剪贴板浮层「清除」
    ClipboardClear,
    /// 剪贴板搜索框
    ClipboardQuery(String),
    /// 把第 n 条历史固定成片段
    ClipboardPin(usize),
    /// 点片段：写回剪贴板
    ClipboardPickSnippet(usize),
    /// 删除第 n 个片段
    ClipboardUnpin(usize),
    /// 历史列表滚动到 `y`：长列表只建可视那几行（`list_window`），
    /// 窗口得知道滚到哪了。
    ClipboardScrolled(f32),

    // ── 文件选择面板（portal `FileChooser` 的界面侧）──
    /// 点列表里第 n 项
    ChooserSelect(usize),
    /// 双击第 n 项（目录 = 进去，文件 = 直接确认）
    ChooserActivate(usize),
    /// 键盘 ↑↓ 挪选中项
    ChooserMove(i32),
    /// 列表滚动到 `y`：长列表只建可视那几行（`list_window`）
    ChooserScrolled(f32),
    /// 「上一级」
    ChooserUp,
    /// 「存储为」里改文件名
    ChooserName(String),
    /// 「存储为」里敲一个字（全选状态下替换默认名，见 `chooser::Model::type_char`）
    ChooserChar(char),
    /// 「存储为」里退格
    ChooserBackspace,
    /// 「取消」/ Esc / 点背景
    ChooserCancel,
    /// 「打开 / 存储 / 选择」
    ChooserConfirm,
    /// 空格：勾 / 取消勾当前行（多选模式）
    ChooserToggle,
    /// 切过滤器（0 = 全部）
    ChooserFilter(usize),
    /// 点搜索框：把键盘引到文件名搜索（面板没有 widget 焦点）
    ChooserSearchFocus,
    /// 搜索框里敲一个字
    ChooserSearchChar(char),
    /// 搜索框退格
    ChooserSearchBackspace,
    /// 退出搜索：清空查询并交回键盘
    ChooserSearchClear,
    /// 展开 / 收起「前往文件夹」输入行
    ChooserGo,
    /// ⌘⇧G：只展开，不收起
    ChooserGoOpen,
    /// 「前往文件夹」里敲一个字
    ChooserGoChar(char),
    /// 「前往文件夹」退格
    ChooserGoBackspace,
    /// 退出「前往文件夹」
    ChooserGoClose,
    /// 「前往文件夹」回车：解析路径并跳过去
    ChooserGoCommit,
    /// 「新建文件夹」
    ChooserNewFolder,
    /// 左侧栏 / 最近使用：跳到这个位置
    ChooserPlace(std::path::PathBuf),
    /// 覆盖确认里点「返回」（回到面板继续改名）
    ChooserBack,
    /// 覆盖确认里点「替换」
    ChooserReplace,

    // ── 锁屏（W6 收尾）──
    /// 锁屏密码框里的字
    LockInput(String),
    /// 锁屏：回车 / 点「解锁」
    LockSubmit,
    /// 桥回来的 PAM 认证结果
    SessionAuth(bool),
}

/// 正在拖拽的窗口
///
/// **按「表面内坐标 + 合成器眼下的原点」还原整屏指针，再减抓取偏移。**
///
/// 窗口是 layer surface，我们靠改 margin 让它走。合成器每吃一次我们的
/// commit，就会用**新位置**重新算 `motion` 里的「表面内坐标」——真机
/// 的 trace 把这件事量死了：事件里的 `local` 恒等于 `指针 − 上一次 commit
/// 的模型位置`（每步都对得上，误差 < 0.1px）。所以：
///
///   - 拿「表面内坐标 + **按下那一刻**的原点」当整屏坐标 = 每来一条 motion
///     都把窗口自己已经挪过的量再加一遍 → 正反馈，越拖越飞（实测
///     30px 拖成 165px）。
///   - 只吃「表面内坐标的增量」等于把参照系当成冻结的，可合成器其实一直在
///     跟着我们的 commit 换参照系 → 每步只走一半（实测：指针 60px，
///     窗口 30px），这就是「跟手但慢半拍」。
///   - 正确的做法：`整屏指针 = 表面内坐标 + 合成器当前用的原点`，而那个原点
///     就是**上一次 commit 出去的模型位置**（`base`）。减掉抓取偏移直接得到
///     目标位置，是绝对量，不累积、不放大。
///
/// 前提是「commit 之后合成器一定用新原点」——`end_batch` 里每次挪完都
/// `resync()`（flush + roundtrip）把这个前提钉死，两者是配套的。
#[derive(Debug, Clone, Copy)]
pub struct Drag {
    pub id: u64,
    /// 按下那一刻的窗口左上角（整屏坐标）：只用于排查日志和测试断言
    pub origin: (f32, f32),
    /// 按下时指针落在表面内的位置 = 抓取偏移，整段拖拽里不变
    pub grab: (f32, f32),
    /// 合成器眼下给这块表面用的原点 = 上一次 commit 出去的模型位置
    pub base: (f32, f32),
}

/// ⌘-拖动菜单栏托盘图标：记着拖的是谁、现在悬在第几格。
#[derive(Debug, Clone)]
pub struct TrayDrag {
    pub key: String,
    /// 目前悬停的目标（托盘在 `bridge.tray` 里的下标）
    pub hover: usize,
}

/// ⌘-拖动菜单栏固定状态格（输入法 / 天气 / 电池 / 采集 / 录制 / 共享）。
#[derive(Debug, Clone)]
pub struct StatusDrag {
    pub key: &'static str,
    /// 目前悬停的目标格 key；松手时插到它前面
    pub target: Option<&'static str>,
}

/// 正在缩放窗口
#[derive(Debug, Clone, Copy)]
pub struct ResizeDrag {
    pub id: u64,
    pub edge: crate::window::Edge,
    pub grab: (f32, f32),
    /// 按下那一刻的 (x, y, w, h)：缩放全程按它算，不受中间帧影响
    pub origin: (f32, f32, f32, f32),
}

/// 正在横划的通知。
///
/// `anchor` 是「第一次收到移动事件时的指针 x」，不是按下点——`mouse_area` 的
/// `on_press` 只给消息不给坐标，而按下之后的第一个移动事件本来就贴着按下点
/// （差几像素，对 64px 的判定阈值没有影响）。
#[derive(Debug, Clone, Copy)]
pub struct NoteDrag {
    pub index: usize,
    pub anchor: Option<f32>,
    pub dx: f32,
}

/// 桌面空白处拖出来的框选。坐标是屏幕逻辑像素。
#[derive(Debug, Clone)]
pub struct DesktopRubber {
    pub start: (f32, f32),
    pub current: (f32, f32),
    /// ⌘ 拖 = 在原有选择上追加；普通拖会先清空。
    pub additive: bool,
    /// ⌘ 拖开始前已经选中的那批。
    pub base: (std::collections::BTreeSet<usize>, Option<usize>),
}

impl DesktopRubber {
    pub fn rect(&self) -> (f32, f32, f32, f32) {
        let x = self.start.0.min(self.current.0);
        let y = self.start.1.min(self.current.1);
        let w = (self.start.0 - self.current.0).abs();
        let h = (self.start.1 - self.current.1).abs();
        (x, y, w, h)
    }
}

/// 自由摆放模式下按住桌面图标拖动；松开才落盘。
#[derive(Debug, Clone)]
pub struct DesktopIconDrag {
    pub start: (f32, f32),
    pub moved: bool,
    /// 跟着一起挪的选中项及其按下时的原点：多选后拖一个 = 整组移动。
    pub group: Vec<(usize, (f32, f32))>,
    /// 按下前是不是已经是自由摆放。拖到窗口 / Dock 被拒时要原样退回去：
    /// 原来贴网格的不能因为一次没落下的拖动就永久变成自由坐标。
    pub was_free: bool,
    /// 按下前是不是「按种类叠放」。同样为了被拒时还原。
    pub was_stacks: bool,
}

/// 按在 Dock 图标上、还没松手：松手时按位移决定「点击」还是「重排」。
#[derive(Debug, Clone)]
pub struct DockDrag {
    pub key: &'static str,
    pub start_axis: f32,
    pub target: usize,
    pub moved: bool,
    /// 指针已经拖出 Dock 玻璃条：松手就是「从程序坞移除」（macOS 的 puff）
    pub removing: bool,
}

/// 外壳内部拖拽的来源：决定落到「桌面 / 访达」时是复制还是移动。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragSource {
    /// 访达里拖出来的文件：落到别的目录 = 移动。
    Finder,
    /// 照片：拖出去是导出副本，不能把相册里的原图搬走。
    Photos,
    /// 暂存架只是引用，拖到桌面是复制。
    Shelf,
}

impl DragSource {
    fn mode(self) -> crate::drop::DropMode {
        match self {
            Self::Finder => crate::drop::DropMode::Move,
            Self::Photos | Self::Shelf => crate::drop::DropMode::Copy,
        }
    }
}

/// Windows / 开发机上的内部拖拽（没有 Wayland 数据设备可用）。
///
/// Linux 真机上这一条由合成器的 `wl_data_device` 接走；单窗口模式和测试里
/// 指针事件仍在外壳自己手里，就用这条状态在松手时按坐标重新命中落点，
/// 把「访达 → 桌面 / Dock / 别的窗口」和真机对齐。
#[derive(Debug, Clone)]
pub struct InternalDrag {
    pub source: DragSource,
    pub paths: Vec<std::path::PathBuf>,
    pub start: (f32, f32),
}

/// 桌面图标松手后的三种结果：落下了 / 留在桌面新位置 / 弹回原处。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DesktopDrop {
    Handled,
    Keep,
    Rejected,
}

/// 按在启动台图标上、还没松手。
///
/// `mouse_area` 的 `on_press` 不带坐标，起点直接读 `App::pointer`——按下那一刻
/// 外壳刚好会报一次指针位置（Linux 在 `Shell::input`，Windows 在全局订阅）。
/// 位移超过 `DRAG_THRESHOLD` 才算拖拽；否则松手就是一次普通点击。
#[derive(Debug, Clone, Copy)]
pub struct LaunchpadDrag {
    /// 按下的是布局里的第几个条目（应用或文件夹）
    pub from: usize,
    pub origin: (f32, f32),
    pub moved: bool,
}

/// 便签拖到文件夹。
///
/// 便签是普通行、文件夹也是普通行，没有跨 surface 的 DnD；这里在窗口内部
/// 自己跟指针：按下先记候选，位移过 4px 才算真拖，文件夹行的 `on_enter`
/// 把落点写进 `over`，松手（全局 `DragEnd`）时搬文件。
#[derive(Debug, Clone)]
pub struct NotesFolderDrag {
    pub window: u64,
    /// `items` 里的下标（按下时已经选中，`move_current_to` 直接用它）
    pub index: usize,
    pub start: (f32, f32),
    /// 指针当前悬在哪个文件夹行上
    pub over: Option<std::path::PathBuf>,
    pub moved: bool,
}

/// 会话状态：锁屏、睡眠、关机、重启都画在一张全屏页面上（`surfaces::Kind::Session`）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session {
    Awake,
    Locked,
    Sleeping,
    ShuttingDown,
    Restarting,
    LoggedOut,
}

impl Session {
    pub fn asleep(self) -> bool {
        self != Self::Awake
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Awake => "",
            Self::Locked => crate::i18n::t("已锁定", "Locked"),
            Self::Sleeping => crate::i18n::t("睡眠中", "Sleeping"),
            Self::ShuttingDown => crate::i18n::t("已关机", "Shut Down"),
            Self::Restarting => crate::i18n::t("正在重新启动…", "Restarting…"),
            Self::LoggedOut => crate::i18n::t("已退出登录", "Logged Out"),
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Self::Locked => crate::i18n::t("点按任意位置解锁", "Click anywhere to unlock"),
            Self::Sleeping => crate::i18n::t("点按任意位置唤醒", "Click anywhere to wake"),
            Self::ShuttingDown => {
                crate::i18n::t("点按电源按钮开机", "Press the power button to start up")
            }
            Self::Restarting => crate::i18n::t("点按任意位置继续", "Click anywhere to continue"),
            Self::LoggedOut => crate::i18n::t("点按任意位置重新登录", "Click anywhere to log in"),
            Self::Awake => "",
        }
    }
}

pub struct App {
    pub aqua: Aqua,
    pub settings: crate::config::Settings,
    /// niri 侧状态（输出/概览/键盘布局）。Windows 上一直是默认值。
    pub niri: aqua_niri::Snapshot,
    /// 发给 niri 的命令通道（只在 niri 会话里由 `layer_shell` 注入）。
    ///
    /// 电源菜单的「睡眠」要真的关显示器、锁屏要真的冻一帧，命令从这里走。
    /// Windows / 非 niri 会话里是 `None`，对应动作退化成纯外壳动画。
    pub niri_cmd: Option<std::sync::mpsc::Sender<aqua_niri::Command>>,
    /// 启动后第一份输出快照到了没有：到了才把 `settings.displays` 应用一次，
    /// 避免在 niri 还没准备好时把命令发空。
    pub displays_restored: bool,
    /// 服务层（音频/网络/电池/媒体）的快照。服务没起来时是断线态，
    /// 界面退回设计稿里的假值（Windows 出图靠这个保持基线）。
    pub bridge: crate::bridge::State,
    /// 发给服务层的命令通道（只在 Linux 上由 layer_shell 注入）。
    pub bridge_cmd: Option<std::sync::mpsc::Sender<aqua_bridge::Command>>,
    /// 已经提示过「合成器 / 服务层连接断开」。通道一死，后面每条命令都会
    /// 失败；只提示一次，避免用户点一下弹一条同样的通知。
    pub niri_lost: bool,
    pub bridge_lost: bool,
    /// 真实窗口（niri 管的那批）的拖拽状态。窗口表本身在 `self.niri.windows` 里，
    /// 这里只放「正在拖哪一扇、从哪拖的」。
    pub foreign: crate::foreign::State,
    pub clock: String,
    /// 菜单栏是否已经按当前 `clock` 重画过一次。
    ///
    /// 时钟只显示到分钟，`Message::Tick` 却每秒来一次。`dirty_of` 在
    /// `App::update` 之前运行，所以「这一次 Tick 要不要重画菜单栏」只能在
    /// 脏标记里按 `now_string != clock` 判断；首帧菜单栏还得无条件补一次，
    /// 否则开机后要等到下一分钟才有像素。
    pub clock_repainted: bool,
    /// Spotlight 结果缓存：`(键, 结果)`。`results()` 在 `view` 里跑，
    /// 没有缓存时每次重绘都可能起进程/扫盘（见 `spotlight::results`）。
    pub spot_cache: std::cell::RefCell<Option<(u64, Vec<crate::spotlight::Hit>)>>,
    /// 每次重新打开 Spotlight 递增，用来让上面的缓存失效
    /// （文件可能已经变了，不能把上次的搜索结果永远钉住）。
    pub spot_epoch: u64,
    pub menus: Vec<menu::Menu>,
    /// 已经向桥请求过菜单的焦点窗口（id + app_id + pid）；同一扇窗不重复发。
    pub app_menu_requested: Option<(u64, String, Option<i32>)>,
    pub open_menu: Option<usize>,
    pub hover_title: Option<usize>,
    /// 菜单标题在上一帧布局里的左边缘（`menubar::AnchorProbe` 写回，主/副屏各一组）。
    pub menu_anchors: crate::menubar::AnchorSlots,
    /// 悬停的右侧状态格（0 Wi-Fi / 1 搜索 / 2 控制中心 / 3 时钟），用于悬停高亮
    pub hover_status: Option<usize>,
    /// 键盘焦点区域（⌃F2/⌃F3/⌃F8 进入）；`None` = 键盘不在外壳上
    pub focus_area: Option<FocusArea>,
    /// 焦点区域里的序号：菜单栏 0 苹果 / 1 应用名 / 2+ 菜单；Dock 为图标下标；
    /// 状态区沿用 `hover_status` 的 0 Wi-Fi / 1 音量 / 2 蓝牙 / 3 搜索 / 4 控制中心 / 5 时钟
    pub focus_index: usize,
    /// 悬停的内置窗口 id（红绿灯组），用于显示 ×/−/+ 字形
    pub hover_traffic: Option<u64>,
    /// 悬停的托盘图标（和 `hover_status` 分开：托盘是动态的，序号对不上）
    pub hover_tray: Option<usize>,
    /// ⌘-拖动托盘图标重排（松手才写回设置）
    pub tray_drag: Option<TrayDrag>,
    pub status_drag: Option<StatusDrag>,
    /// 真实窗口（niri 里的 GTK/Qt）按 `app_id` 映射出来的「哪些 Dock 项在跑」。
    /// 和设计稿里那串装饰性的 `running` 分开存，最后取并集。
    pub real_running: Vec<bool>,
    /// 已经见过的真实窗口 id：新窗口出现时按「窗口摆放」设置决定浮/平铺。
    /// 只做增量判断，不参与绘制。
    pub seen_windows: std::collections::HashSet<u64>,
    pub hover_item: Option<usize>,
    pub dock_hover: Option<f32>,
    /// 自动隐藏时 Dock 当前是否露出（指针碰底边或停在 Dock 上）
    pub dock_reveal: bool,
    /// 指针是否在屏幕底边那 4px 触发条上
    pub dock_edge: bool,
    /// Dock 放大的动画状态（弹簧追随 + 强度淡入淡出，见 `dock::DockAnim`）
    pub dock_anim: crate::dock::DockAnim,
    /// 气泡候选：指针停在哪一项、从什么时候开始停的（用来做 macOS 那 0.5s 延迟）
    pub dock_bubble_at: Option<(usize, std::time::Instant)>,
    /// 已经露出来的应用名气泡（条目下标）
    pub dock_bubble: Option<usize>,
    /// 刚点过的 Dock 条目（下标 + 起始时间）：图标弹跳 0.6 秒作为启动反馈
    pub dock_bounce: Option<(usize, std::time::Instant)>,
    /// 按在 Dock 图标上、还没松手：拖动重排 vs 点击启动在这里分叉
    pub dock_drag: Option<DockDrag>,
    pub desktop_repaint: bool,
    /// Dock 叠放面板（全屏 overlay 上的一块网格）
    pub dock_stack: Option<crate::dock::Stack>,
    /// 叠放面板里悬停的项
    pub dock_stack_hover: Option<usize>,
    /// Finder 代理图标按下的候选：松手没拖动 = 点击定位父目录
    pub window_proxy: Option<(u64, std::path::PathBuf)>,
    /// 菜单栏指针（真实点击的位置，比字宽估算准）
    pub menubar_x: f32,
    /// 下拉菜单左边缘
    pub menu_anchor: Option<f32>,
    /// 下拉菜单开在哪块屏（`surfaces::screens` 的下标）
    ///
    /// 单屏时恒为 0；多屏时在副屏菜单栏点开的菜单就落在那块屏上。
    pub menu_output: u8,
    /// 与 `assets::DOCK_ICONS` 一一对应的运行状态
    pub running: Vec<bool>,
    pub cc_open: bool,
    /// 通知中心（和 `cc_open` 共用右上角表面，同一时间只开一个）
    pub nc_open: bool,
    /// 通知中心键盘焦点：0 免打扰、1 设置、2 清除（有通知时）、3.. 通知卡
    pub nc_focus: Option<usize>,
    pub nc_keyboard: bool,
    /// 控制中心的业务状态（开关 + 两条滑杆）
    pub cc: control_center::State,
    /// 刚点过蓝牙开关的时刻：服务层回读可能慢半拍，这段时间别用旧快照
    /// 把界面翻回「关闭」，否则用户看到的就是「打开了还显示关闭」。
    pub cc_bluetooth_at: Option<std::time::Instant>,
    /// 文件管理器式展开：控制中心里点了哪一行（Wi-Fi / 蓝牙 / VPN / 输出）
    pub cc_expanded: Option<control_center::Expand>,
    /// 控制中心键盘焦点：0 Wi-Fi 行、1 Wi-Fi 开关、2 蓝牙行、3 蓝牙开关、
    /// 4 VPN 行、5 专注、6 屏幕镜像（见 `control_center::KEYBOARD_TARGETS`）。
    pub cc_focus: Option<usize>,
    /// 控制中心展开列表里的键盘焦点（0..列表长度）；`None` = 焦点在卡片层
    pub cc_list_focus: Option<usize>,
    /// 是否由键盘进入控制中心；鼠标点开时不画焦点环。
    pub cc_keyboard: bool,
    /// 菜单栏状态格的下拉面板（Wi-Fi / 蓝牙 / 声音 / 电池 / 输入法 / 天气）
    pub status_menu: Option<status_menu::State>,
    /// 音量/亮度 OSD（`None` = 当前不显示）
    pub osd: Option<osd::State>,
    pub spotlight_open: bool,
    /// 启动即打开 Spotlight 时，等界面建好再把焦点放进搜索框（见 `update` 里的 `Tick`）
    pub pending_spotlight_focus: bool,
    pub query: String,
    pub notifications: Vec<notification::Model>,
    /// 是否已经收到过桥的第一份通知快照。第一次只建基线，不给历史通知补响铃。
    pub notifications_primed: bool,
    /// 指针压在哪张通知上（决定要不要显示 × 按钮）
    pub note_hover: Option<usize>,
    /// 正在横划的通知
    pub note_drag: Option<NoteDrag>,
    /// 窗口切换器（⌘Tab 应用 / ⌘` 同应用窗口）
    pub switcher: crate::switcher::State,
    pub windows: Vec<window::Model>,
    /// 下一个窗口 id（窗口是动态开的，不能再用下标当身份）
    pub next_window_id: u64,
    /// 聚焦窗口的 id
    pub focused: u64,
    /// 下一次 `sync` 要强制重建表面一次的窗口。
    ///
    /// 点击 Dock / `--cmd open` 唤醒一扇**已经存在**的内置窗口时，外壳只是把
    /// 它提到 `windows` 末尾；layer-shell 没有 raise，合成器也不会把一扇没有
    /// 重新映射的表面提到真实窗口之上（真机：foot 在前面时再开备忘录，
    /// 窗口被 foot 盖住）。重建表面会让 niri 按「新映射的 on-demand 层」重新
    /// 给焦点并提层，代价只是一次 configure。
    pub remap: Option<u64>,
    /// 桌面指针位置（窗口坐标，只用于拖拽）
    pub pointer: (f32, f32),
    /// 桌面图标（`~/Desktop` 的条目、选中项、目录指纹）
    pub desktop_icons: crate::desktop_icons::Model,
    /// 桌面空白处正在拉框
    pub desktop_rubber: Option<DesktopRubber>,
    /// 自由摆放：按住图标拖动
    pub desktop_icon_drag: Option<DesktopIconDrag>,
    /// 备忘录里按住一条便签往文件夹行上拖
    pub notes_folder_drag: Option<NotesFolderDrag>,
    /// 拖动窗口贴边时那块半屏 / 全屏预览（x, y, w, h，窗口局部坐标）
    pub snap_preview: Option<(f32, f32, f32, f32)>,
    /// 从 Finder 往外拖的候选：按下时记，挪过阈值才真的发 `StartDrag`。
    ///
    /// 之所以不能「按下就拖」：单击选中也会按一下，那样每次点文件都会起一次
    /// 跨应用拖动，合成器还会把指针抢走。
    pub drag_out: Option<drop::DragOut>,
    pub drag_out_source: Option<(DragSource, Vec<std::path::PathBuf>, std::time::Instant)>,
    /// 没有 Wayland 数据设备时（Windows / 单窗口预览）的内部拖拽：
    /// 松手时按指针坐标重新命中 Dock / 窗口 / 桌面。
    pub internal_drag: Option<InternalDrag>,
    /// 内部拖拽跟着指针的「一叠纸」缩略图（Windows 没有合成器画的拖拽图标）。
    pub drag_ghost: Option<iced::widget::image::Handle>,
    pub native_dnd: bool,
    /// 外部拖拽正压在某一扇内置窗口上（`DragEnter` / `DragMotion` 置真，
    /// 松手或离开时清掉）。
    ///
    /// 相册行之类的「落点高亮」只在真的在拖的时候亮：普通鼠标划过不该
    /// 整行变强调色。相册行的 `on_enter` 先记落点，这里决定要不要画。
    pub drop_hover: bool,
    /// 相册右键菜单作用的窗口 + 相册（`menu::Command` 是 `Copy` 的，
    /// 带不了 `PathBuf`，目标先存这里）。
    pub album_ctx: Option<(u64, std::path::PathBuf)>,
    /// Spotlight 结果右键时的目标路径（同上，`Command` 带不了 `PathBuf`）。
    pub spot_context: Option<std::path::PathBuf>,
    /// 访达标签页右键作用的窗口 + 下标。
    pub finder_tab_ctx: Option<(u64, usize)>,
    /// 备忘录「移动到文件夹」子菜单的候选目录（菜单位置已定，命令只带下标）。
    pub notes_move_targets: Vec<std::path::PathBuf>,
    /// 该子菜单作用于哪扇备忘录窗口。
    pub notes_move_ctx: Option<u64>,
    /// 暂停共享时记住的目标：niri 的 `ClearDynamicCastTarget` 一执行，
    /// 快照里的 `target` 就变成「未指定」，不自己记一份就没法恢复。
    pub share_target: Option<aqua_niri::ShareTarget>,
    /// 攒好的一条拖出请求，等 `Shell` 这一批命令生成时取走
    drag_request: Option<drop::DragRequest>,
    /// 正在拖拽的窗口
    pub drag: Option<Drag>,
    /// 正在缩放的那扇窗（和 `drag` 互斥）
    pub resize: Option<ResizeDrag>,
    /// Spotlight 当前选中项（在过滤结果中的下标）
    pub spot_index: usize,
    /// 这次 Spotlight 选中是键盘挪出来的（显示 2px 焦点环，鼠标悬停不显示）
    pub spot_keyboard: bool,
    /// 启动台 / 强制退出 共用一块全屏面板
    pub launchpad_open: bool,
    pub force_quit_open: bool,
    pub launchpad_query: String,
    /// ⌘Q 撞上未保存文稿时先挂起：等文稿的关窗确认处理完再退应用
    pub pending_quit: Option<&'static str>,
    /// 启动台布局（应用顺序 + 文件夹），启动时从 `launchpad.conf` 读回
    pub launchpad_layout: crate::launchpad::Layout,
    /// 启动台当前页（0 起；搜索 / 强制退出时恒为 0）
    pub launchpad_page: usize,
    /// F11「显示桌面」：现在是不是把所有窗口都收起来了
    pub show_desktop: bool,
    /// 「显示桌面」收起来的内置窗口 / 真实窗口，再按一次 F11 原样放回
    show_desktop_builtin: Vec<u64>,
    show_desktop_native: Vec<u64>,
    /// 启动台键盘焦点（`launchpad_entries()` 的绝对下标）；`None` = 还没按方向键
    pub launchpad_focus: Option<usize>,
    /// 正在查看的文件夹（`launchpad_layout.entries` 下标）
    pub launchpad_folder: Option<usize>,
    /// 正在重命名文件夹时的输入缓冲
    pub launchpad_rename: String,
    /// 文件夹标题是否处于重命名输入态
    pub launchpad_renaming: bool,
    /// 按在启动台图标上、还没松手：松手时按位移决定「点击」还是「拖放」
    pub launchpad_drag: Option<LaunchpadDrag>,
    /// 刚做完一次拖放：同一次松手后面跟来的 `on_release` 要吃掉，别再启动应用
    pub launchpad_drop_guard: bool,
    /// 锁屏 / 关机等会话页面
    pub session: Session,
    /// 发电源命令之前的会话状态：logind 失败时退回这里（而不是一律回 Awake，
    /// 否则锁屏中尝试关机失败会把锁解开）。
    pub power_prev: Session,
    /// 最近一次采样到的合盖状态（`None` = 没有电池/合盖开关，例如台式机与 VM）。
    ///
    /// niri 只按合盖关内屏，不会替我们锁屏；logind 又常常根本没起来。
    /// 所以外壳自己每秒读一次 `/proc/acpi/button/lid/*/state`，合盖的那一拍
    /// 先把会话锁上——之后无论谁真正挂起，开盖都得重新过密码。
    pub lid_closed: Option<bool>,
    /// 已经为这一轮低电量提示过一次（充电/回升后清掉，避免反复弹）
    pub battery_warned: bool,
    /// 右键菜单
    pub context: Option<menu::ContextMenu>,
    /// 打开的二级菜单（「共享 / 打开方式 / 标签…」）。和右键菜单互斥。
    pub submenu: Option<menu::SubmenuPanel>,
    /// 当前右键菜单是不是某个托盘项的菜单；托盘快照更新时原位重建
    pub tray_context: Option<usize>,
    /// 侧栏开关（View 菜单）
    pub show_sidebar: bool,
    /// `--design`：复现 Pixso 参考图（打开「文件」菜单、铺两张窗口、右上有通知）
    pub design: bool,
    /// 进程启动时间：诊断面板算 uptime。
    pub started: std::time::Instant,
    /// Finder 文件剪贴板：一批路径 + 是否为剪切
    pub file_clipboard: Option<(Vec<std::path::PathBuf>, bool)>,
    /// 已向桥要过一次系统文件剪贴板，等 `Event::ClipboardFiles` 回来就粘贴。
    ///
    /// 访达内部剪贴板为空时才走这条路：⌘V 不能只认自己复制过的东西。
    pub pending_file_paste: bool,
    /// 最近一次已知的 ⌘ / Ctrl 状态。鼠标点选的消息里带不出修饰键，
    /// 只能靠键盘事件记账（Finder 的 ⌘ 点选 / ⇧ 连选）。
    pub pick_command: bool,
    /// 最近一次已知的 ⇧ 状态（同上）。
    pub pick_shift: bool,
    /// 最近一次已知的 ⌥ 状态：绿灯 ⌥ 单击 = 缩放而不是全屏。
    pub pick_alt: bool,
    /// 设置搜索命中的行标题：跳到页面后用它画一圈，告诉用户看哪一行。
    pub settings_highlight: Option<String>,
    /// 下一次 `SelectPane` 完成后要盖上的高亮（搜索命中跳页用）。
    pub settings_pending_highlight: Option<String>,
    /// 最近打开过的文件（本次会话）：苹果菜单「最近使用的项目」直接列出来。
    pub recent_files: Vec<std::path::PathBuf>,
    /// 废纸篓里有没有东西（Dock 图标上的小红点；不再每帧 read_dir）
    pub trash_nonempty: bool,
    /// 「关于 X」窗口的标题：关于本机是产品名，关于某应用是应用名。
    pub about_subject: String,
    /// 模态确认（清倒废纸篓）
    pub confirm: Option<Confirm>,
    /// 打印面板（编辑器 / 预览共用；`None` = 没开）
    pub print: Option<crate::print::Sheet>,
    /// 「连接到服务器」面板（`None` = 没开）
    pub connect: Option<crate::connect::Model>,
    /// portal `Access` 权限对话框（摄像头 / 开机自启等；`None` = 没开）
    pub access: Option<crate::access::Model>,
    /// polkit 认证卡片（`None` = 没有待认证的请求）
    pub polkit: Option<crate::polkit::State>,
    /// 卡片刚出现、还没把焦点放进密码框（等第一次 Tick 再放，见 `update`）
    pub pending_polkit_focus: bool,
    /// 剪贴板历史浮层（`Clipboard` 表面）
    pub clipboard_open: bool,
    /// 剪贴板里选中的那一条（键盘导航用；鼠标高亮看 `clipboard_hover`）
    pub clipboard_index: usize,
    /// 剪贴板历史/片段的搜索词
    pub clipboard_query: String,
    /// 指针正停在剪贴板的哪一条上（`None` = 没悬停，一个都不高亮）
    pub clipboard_hover: Option<usize>,
    /// 历史列表当前的滚动偏移。`clipboard.rs` 用它算可视窗口；
    /// 打开/换搜索词时归零（新列表从头顶开始看）。
    pub clipboard_scroll: f32,
    /// 系统文件选择面板（portal `FileChooser`；`None` = 没开）。
    ///
    /// 面板开着时控制通道那条 `file-chooser` 命令的回执还没发出去——`Sender`
    /// 就存在模型里，用户点「打开 / 取消」时才回话。
    pub chooser: Option<crate::chooser::Model>,
    /// 屏幕是否被空闲压暗（`Dim` 表面）
    pub dim: bool,
    /// 连续多少秒没有输入（`Tick` 每秒 +1，任何输入清零）
    pub idle_seconds: u32,
    /// 上一次算出来的空闲档位，用来判断「刚跨过阈值」
    pub idle_stage: crate::session::IdleStage,
    /// 空闲分级（从设置里拼出来，见 `App::apply_settings`）
    pub idle: crate::session::IdleLadder,
    /// 防止休眠（caffeine）：开着时整套空闲阶梯停用，界面在苹果菜单里标勾。
    pub caffeine: bool,
    /// 系统更新：版本、清单、下载进度、可回滚点、装过的应用。
    ///
    /// 放在 `App` 上而不是设置窗口的 `Model` 里：后台任务回来时要能找到它，
    /// 而设置窗口可能根本没开（自动检查就是开机跑的）。
    pub update: crate::update::View,
    /// 设置页正在录制哪个动作的快捷键（`None` = 没在录）
    pub shortcut_recording: Option<crate::keymap::Action>,
    /// 锁屏密码框里的字（`Session::Locked` 时才有意义）
    pub lock_password: String,
    /// 锁屏错误提示（密码错时写一句，解锁成功后清掉）
    pub lock_error: Option<String>,
    /// 已经发出去、正在等 PAM 回话
    pub lock_busy: bool,
    /// 本次会话连续输错密码的次数（成功解锁清零）。
    pub lock_failures: u32,
    /// 冷却/退避到什么时候：在此之前不接受提交，界面显示倒计时。
    pub lock_retry_at: Option<std::time::Instant>,
}

/// 一个只需要「确认 / 取消」的轻量模态。
#[derive(Debug, Clone)]
pub struct Confirm {
    pub title: String,
    pub body: String,
    pub action: ConfirmAction,
}

/// 确认框按下去要做什么。
///
/// 以前这个模态只服务「清倒废纸篓」，确认按钮写死「清倒」；现在退出多份
/// 未保存文稿、另存为覆盖也要问一句，动作必须跟着场景走。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmAction {
    /// 清倒废纸篓
    EmptyTrash,
    /// 退出某应用：三键——全部存储 / 全部放弃 / 取消
    QuitAll(&'static str),
    /// 另存为覆盖已有文件：两键——替换 / 取消
    OverwriteEditor {
        window: u64,
        path: std::path::PathBuf,
    },
    /// 重置所有设置（语言、Dock、外观等一起回默认）
    ResetSettings,
    /// 预览里有没导出的旋转 / 裁剪 / 标注：三键——导出 / 丢弃 / 取消
    PreviewUnsaved {
        window: u64,
    },
    /// 日历还有没存的新建日程：三键——存储 / 放弃 / 取消
    CalendarDraft {
        window: u64,
    },
}

/// 谁在前台：菜单栏应用名、应用菜单、文件/编辑菜单共用这一个来源。
///
/// 以前菜单栏的名字读 niri 焦点，应用菜单却读内置窗口焦点，两边各算一套：
/// 终端聚焦时菜单栏写着「终端」，点开却是「关于访达 / 隐藏访达 / 退出访达」。
/// 现在两个来源合成一条：用户点过内置窗口就先认它（`focused` 是有效 id），
/// 否则认 niri 报上来的真实焦点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Front {
    /// 外壳自绘窗口在前
    Builtin(apps::Kind),
    /// niri 里的真实窗口在前
    Native { id: u64, name: String },
}

impl Front {
    pub fn name(&self) -> String {
        match self {
            Self::Builtin(kind) => kind.name(),
            Self::Native { name, .. } => name.clone(),
        }
    }

    /// 内置应用种类；真实窗口在前时 `None`。
    pub fn builtin(&self) -> Option<apps::Kind> {
        match self {
            Self::Builtin(kind) => Some(*kind),
            Self::Native { .. } => None,
        }
    }

    pub fn native_id(&self) -> Option<u64> {
        match self {
            Self::Native { id, .. } => Some(*id),
            Self::Builtin(_) => None,
        }
    }
}

/// 废纸篓里有没有东西：Dock 只关心「空/非空」，不列目录。
fn trash_has_items() -> bool {
    std::fs::read_dir(crate::config::trash_dir())
        .map(|mut entries| entries.any(|entry| entry.is_ok()))
        .unwrap_or(false)
}

/// 把桥里的 dbusmenu 树翻成外壳菜单树；分隔线保留，子菜单递归。
fn tray_menu_items(tray: usize, entries: &[aqua_bridge::TrayMenuItem]) -> Vec<menu::Item> {
    let mut items = Vec::new();
    for entry in entries {
        if entry.separator {
            items.push(menu::Item::Separator);
            continue;
        }
        if !entry.children.is_empty() {
            items.push(menu::Item::submenu(
                entry.label.clone(),
                tray_menu_items(tray, &entry.children),
            ));
            continue;
        }
        if entry.enabled {
            let command = menu::Command::TrayItem { tray, id: entry.id };
            // dbusmenu 的图标/快捷键/勾选态全是运行时数据；统一走 TrayAction，
            // 勾位固定，未勾项不会因为少了 6px 而左移。
            let icon = entry
                .icon_name
                .as_deref()
                .and_then(crate::notification::theme_icon_file)
                .map(|path| path.to_string_lossy().to_string());
            items.push(menu::Item::tray_action(
                entry.label.clone(),
                entry.shortcut.clone(),
                icon,
                entry.checked,
                command,
            ));
        } else {
            items.push(menu::Item::disabled(entry.label.clone(), None));
        }
    }
    items
}

impl App {
    /// 由 `layer_shell::run` 在连上 niri 之后调用一次：把命令通道存进来。
    pub fn set_niri_commands(&mut self, tx: std::sync::mpsc::Sender<aqua_niri::Command>) {
        self.niri_cmd = Some(tx);
        self.niri_lost = false;
    }

    /// 往 niri 发一条命令。没连上（Windows / 非 niri 会话）就当没发。
    ///
    /// 只有「接过通道又断了」才提示：断线后每个窗口操作都会失败，静默
    /// 忽略只会表现为「点了没反应」，用户不知道是合成器没了。
    pub fn niri_command(&mut self, command: aqua_niri::Command) {
        let Some(tx) = &self.niri_cmd else {
            return;
        };
        if tx.send(command).is_ok() {
            return;
        }
        self.niri_cmd = None;
        if !self.niri_lost {
            self.niri_lost = true;
            self.alert(
                crate::i18n::t(
                    "合成器连接已断开，窗口操作暂时不可用。",
                    "Lost the compositor connection; window actions are unavailable.",
                )
                .to_string(),
            );
        }
    }

    /// 由 layer_shell::run 在服务层起来之后调用一次：把命令通道存进来。
    pub fn set_bridge_commands(&mut self, tx: std::sync::mpsc::Sender<aqua_bridge::Command>) {
        self.bridge_cmd = Some(tx);
        self.bridge_lost = false;
        // 桥接上之前发的应用菜单请求会掉在地上；这里允许对当前焦点重发一次。
        self.app_menu_requested = None;
        self.sync_menus();
    }

    /// 往服务层发一条命令。服务层没起来就当没发。
    pub fn bridge_command(&mut self, command: aqua_bridge::Command) {
        // 应用启动前统一预检：家目录不可写时，任何应用都建不了自己的配置目录，
        // Chrome 这类会直接静默退出（启动器把 stderr 丢了）。与其让用户对着没
        // 反应的图标反复点，不如当场说清楚为什么——尤其「向导改名后会话还拿
        // 着旧 HOME」这种情况，重启一次就好。
        if matches!(command, aqua_bridge::Command::LaunchApp(_))
            && let Some(reason) = crate::config::home_write_problem()
        {
            let title = crate::i18n::t("应用打不开", "The app won't open").to_string();
            self.notify(&title, &reason);
            return;
        }
        let Some(tx) = &self.bridge_cmd else {
            return;
        };
        if tx.send(command).is_ok() {
            return;
        }
        self.bridge_cmd = None;
        if !self.bridge_lost {
            self.bridge_lost = true;
            self.alert(
                crate::i18n::t(
                    "服务层连接已断开，音量、网络和电源等设置暂时不能改。",
                    "Lost the service connection; sound, network and power settings are unavailable.",
                )
                .to_string(),
            );
        }
    }

    /// 媒体键的屏幕反馈：曲名 / 艺术家来自桥的最近一份快照。
    ///
    /// 没有播放器时也弹一条「媒体 / 没有正在播放的应用」，让人知道按键被收到了，
    /// 而不是像以前那样按下去毫无反应。
    fn show_media_osd(&mut self) {
        let title = self.bridge.media.title.trim().to_string();
        let subtitle = if self.bridge.media.has_media {
            self.bridge.media.subtitle()
        } else {
            String::new()
        };
        self.osd = Some(osd::State::media(
            title,
            subtitle,
            self.bridge.media.playing,
        ));
    }

    /// 进入锁屏：清掉上一次的密码/错误，并把焦点标记留给下一次 `Tick`。
    ///
    /// 锁屏页的密码框是「一出现就要能打字」，但表面/焦点在消息处理里还不存在，
    /// 所以和 polkit 卡片一样，等第一帧之后再 `focus`（见 `update` 的 `Tick`）。
    pub fn lock(&mut self) {
        // 没设锁屏密码时锁屏是**假的**：PAM 没有可验证的口令，任何回车都能进。
        // 与其画一个看似安全的锁屏页，不如直接说明并留在桌面（第 3 节）。
        if !self.settings.account.lock_password {
            self.notify(
                crate::i18n::t("未启用锁屏", "Lock screen is off"),
                crate::i18n::t(
                    "还没有设置锁屏密码。到「设置 → 通用 → 锁屏密码」设置后再试。",
                    "No lock screen password is set. Set one in Settings → General → Lock password.",
                ),
            );
            return;
        }
        // 标记只在 Linux 上落：Windows 没有「崩溃后被守护进程拉起来」这条路，
        // 落一个文件反而会让截图 / 本地跑起来直接进锁屏。
        #[cfg(target_os = "linux")]
        let marker = Some(lock_marker_path());
        #[cfg(not(target_os = "linux"))]
        let marker: Option<std::path::PathBuf> = None;
        self.lock_at(marker.as_deref());
    }

    /// 锁屏并落一个标记文件。
    ///
    /// 标记是给**崩溃重启**用的：外壳被 `aqua-shell-guard` 拉起来时如果这个文件
    /// 还在，就直接进锁屏页。否则「锁着屏 → 外壳 panic → 1 秒后自己回来」等于
    /// 谁碰到键盘都能看见桌面。
    ///
    /// 文件放在 `XDG_RUNTIME_DIR`（0700、tmpfs）：断电重启自然消失，
    /// 别人删不掉也不该能删——删了最多是让下一次崩溃后不锁屏，拿不到任何权限。
    fn lock_at(&mut self, marker: Option<&std::path::Path>) {
        self.session = Session::Locked;
        self.lock_password.clear();
        self.lock_error = None;
        self.lock_busy = false;
        self.close_overlays();
        let Some(marker) = marker else {
            return;
        };
        if let Some(dir) = marker.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(err) = std::fs::write(marker, b"locked\n") {
            eprintln!("[lock] 写锁屏标记 {} 失败：{err}", marker.display());
        }
    }

    /// 回到桌面：清密码、清错误，并把锁屏标记删掉。
    pub fn unlock(&mut self) {
        #[cfg(target_os = "linux")]
        let marker = Some(lock_marker_path());
        #[cfg(not(target_os = "linux"))]
        let marker: Option<std::path::PathBuf> = None;
        self.unlock_at(marker.as_deref());
    }

    fn unlock_at(&mut self, marker: Option<&std::path::Path>) {
        self.session = Session::Awake;
        self.lock_password.clear();
        self.lock_error = None;
        self.lock_busy = false;
        // 解锁成功 = 这次尝试归零；下次锁屏从「手滑两次不惩罚」重新算。
        self.lock_failures = 0;
        self.lock_retry_at = None;
        if let Some(marker) = marker {
            if marker.exists() {
                if let Err(err) = std::fs::remove_file(marker) {
                    eprintln!("[lock] 删锁屏标记 {} 失败：{err}", marker.display());
                }
            }
        }
    }

    /// 进入睡眠：**先锁屏**，再关显示器、交给 logind。
    ///
    /// 以前这里只写 `Session::Sleeping`（还特意注明「false = 不再额外锁一次屏」），
    /// 唤醒时 `SessionClick` 直接 `unlock()` 回桌面——合盖/睡眠等于一键解锁。
    /// 现在睡前统一 `lock()`，`power_prev` 记成 `Locked`：唤醒只恢复到锁屏页，
    /// 必须 PAM 成功才 `unlock()`。
    ///
    /// 没有可用密码（无桥 / 用户明确关了「睡眠后要求密码」）时不假装锁屏，
    /// 保持原会话状态；设置页会持续提示风险。
    pub fn enter_sleep(&mut self) {
        let require = self.settings.require_password_after_sleep
            && self.lock_auth_available()
            && self.settings.account.lock_password;
        if require {
            self.lock();
        }
        self.power_prev = if require {
            Session::Locked
        } else {
            self.session
        };
        self.session = Session::Sleeping;
        self.niri_command(aqua_niri::Command::PowerOffMonitors);
        self.bridge_command(aqua_bridge::Command::Sleep);
    }

    /// 从睡眠页唤醒：恢复到睡前状态（默认是锁屏页），并点亮显示器。
    fn wake_from_sleep(&mut self) {
        self.session = match self.power_prev {
            Session::Sleeping => Session::Locked,
            other => other,
        };
        self.idle_seconds = 0;
        self.idle_stage = crate::session::IdleStage::Awake;
        self.dim = false;
        self.niri_command(aqua_niri::Command::PowerOnMonitors);
        if self.session == Session::Locked {
            self.lock_password.clear();
            self.lock_error = None;
            self.lock_busy = false;
        }
    }

    /// 合盖采样：合上就先锁，开盖不做任何「自动解锁」。
    ///
    /// niri 只按合盖关内屏，不会替外壳锁屏；logind 在很多镜像里根本没起来。
    /// 所以这条路径必须由外壳自己兜住——否则「合盖 10 次、开盖 10 次」里
    /// 只要有一次是 logind 挂起的，就会直接看到桌面。
    fn poll_lid(&mut self) {
        let closed = read_lid_closed();
        let was = self.lid_closed;
        self.lid_closed = closed;

        match (was, closed) {
            (Some(false), Some(true)) => {
                if self.settings.require_password_after_sleep
                    && self.session == Session::Awake
                    && self.lock_auth_available()
                    && self.settings.account.lock_password
                {
                    self.lock();
                }
            }
            // 开盖：如果机器真的睡下去了，会话还停在 Locked（或者外壳重启过、
            // 标记还在）；不要在这里解锁，交给密码框。
            (Some(true), Some(false)) => {
                self.idle_seconds = 0;
                self.idle_stage = crate::session::IdleStage::Awake;
            }
            _ => {}
        }
    }

    /// 退出登录：先落锁屏标记，再落 `aqua-relogin`，最后让 niri 退出。
    ///
    /// 这里**不能**先 `lock()`：那会向合成器申请 ext-session-lock；带着一个
    /// 还锁着的 lock 去 Quit，niri 会在退出路径上拒绝销毁锁（首测就是
    /// `Cannot destroy session lock while locked`，外壳被协议错误打崩、守护又
    /// 把它拉回来，结果 niri 没退）。注销只写标记，锁屏表面由重启后的新外壳
    /// 重新申请。
    fn log_out(&mut self) {
        self.session = Session::LoggedOut;
        self.lock_password.clear();
        self.lock_error = None;
        self.lock_busy = false;
        self.close_overlays();
        #[cfg(target_os = "linux")]
        {
            let lock = lock_marker_path();
            let Some(dir) = lock.parent() else {
                eprintln!("[lock] 锁屏标记没有父目录，取消退出登录");
                self.session = Session::Awake;
                return;
            };
            if let Err(err) = std::fs::create_dir_all(dir) {
                eprintln!("[lock] 建运行时目录失败：{err}，取消退出登录");
                self.session = Session::Awake;
                return;
            }
            if let Err(err) = std::fs::write(&lock, b"locked\n") {
                eprintln!("[lock] 写锁屏标记失败：{err}，取消退出登录");
                self.session = Session::Awake;
                return;
            }
            if let Err(err) = std::fs::write(dir.join("aqua-relogin"), b"relogin\n") {
                eprintln!("[lock] 写重登录标记失败：{err}，取消退出登录");
                let _ = std::fs::remove_file(&lock);
                self.session = Session::Awake;
                return;
            }
        }
        self.niri_command(aqua_niri::Command::QuitSession);
    }

    /// 启动时如果上次是锁屏状态崩的，接着锁。
    pub fn resume_lock_if_marked(&mut self) {
        #[cfg(target_os = "linux")]
        let marker = Some(lock_marker_path());
        #[cfg(not(target_os = "linux"))]
        let marker: Option<std::path::PathBuf> = None;
        self.resume_lock_if_marked_at(marker.as_deref());
    }

    fn resume_lock_if_marked_at(&mut self, marker: Option<&std::path::Path>) {
        if marker.is_some_and(|marker| marker.is_file()) {
            self.session = Session::Locked;
            self.lock_password.clear();
            self.lock_error = None;
            self.lock_busy = false;
        }
    }

    /// 屏幕共享是不是「暂停」状态：有活跃的动态 Cast，但目标被清空了。
    ///
    /// niri 的 IPC 没有 pause/resume，但 `ClearDynamicCastTarget` 会让这一路
    /// 采集变成空画面、会话本身还活着——这就是我们能给出的「暂停」语义。
    pub fn sharing_paused(&self) -> bool {
        self.niri
            .casts
            .iter()
            .any(|cast| cast.active && cast.dynamic && cast.target_ref().is_none())
    }

    /// 锁屏能不能真认证：只有服务层在线（Linux 且桥起来了）才走 PAM，
    /// Windows 出图/没有桥时保持原来的「点按解锁」。
    pub fn lock_auth_available(&self) -> bool {
        self.bridge_cmd.is_some()
    }

    /// 锁屏还差多少秒才能再提交（0 = 现在可以）。
    ///
    /// 冷却期间界面只画倒计时，不再发 PAM：否则「无限重试 + 自动爆破」
    /// 只是被看见，并没有被挡住。
    pub fn lock_wait_seconds(&self) -> u32 {
        let Some(until) = self.lock_retry_at else {
            return 0;
        };
        let now = std::time::Instant::now();
        if until <= now {
            0
        } else {
            (until - now).as_secs_f32().ceil() as u32
        }
    }

    /// 第 `attempt` 次失败后要等多久。
    ///
    /// 前两次立即提示（手滑打错很正常）；第 3 次起按 1/2/4/8/15/20/30 秒递增；
    /// 第 10 次进入 5 分钟冷却。不做永久锁死——重启/等冷却都能回来。
    fn lock_backoff_seconds(attempt: u32) -> u32 {
        match attempt {
            0..=2 => 0,
            3 => 1,
            4 => 2,
            5 => 4,
            6 => 8,
            7 => 15,
            8 => 20,
            9 => 30,
            _ => 300,
        }
    }

    /// 记一次锁屏失败：计数、退避、审计日志（**不含密码**）。
    fn record_lock_failure(&mut self) {
        self.lock_failures = self.lock_failures.saturating_add(1);
        let attempt = self.lock_failures;
        let delay = Self::lock_backoff_seconds(attempt);
        self.lock_retry_at = (delay > 0)
            .then(|| std::time::Instant::now() + std::time::Duration::from_secs(delay as u64));
        Self::audit_lock_failure(attempt, delay);
        self.lock_error = Some(if attempt >= 10 {
            crate::i18n::t(
                "尝试次数过多，已锁定 5 分钟",
                "Too many attempts. Locked for 5 minutes.",
            )
            .to_string()
        } else {
            crate::i18n::t("密码不正确，请重试", "Incorrect password. Try again.").to_string()
        });
    }

    /// 锁屏失败写一行审计：时间、用户名、第几次、退避多久。
    ///
    /// 只写这些——密码永远不进日志。文件在 `~/.local/state/aqua/logs/security.log`。
    fn audit_lock_failure(attempt: u32, delay: u32) {
        use std::io::Write as _;
        // 单测不去写用户真实的状态目录。
        if cfg!(test) {
            return;
        }
        let dir = crate::config::logs_dir();
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("security.log"))
        else {
            return;
        };
        let user = std::env::var("LOGNAME")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_else(|_| "unknown".to_string());
        let _ = writeln!(
            file,
            "{} lock-auth-failed user={user} attempt={attempt} backoff={delay}s",
            chrono::Local::now().format("%Y-%m-%dT%H:%M:%S%z")
        );
    }

    /// 每秒一次的空闲判定（W6 的「空闲分级」）。
    ///
    /// 只在桌面上真的没人操作时走梯子：已经锁屏/睡眠、有模态卡片、
    /// Spotlight/启动台开着的时候都不推进——那些状态本来就该由用户处理完。
    fn tick_idle(&mut self) {
        // 防休眠 = 用户明确要求「现在别压暗/别锁/别睡」。它优先于所有阈值，
        // 而且要把已经压暗的纱撤掉。
        //
        // 外部客户端（播放器看视频、`systemd-inhibit --what=idle`）的抑制剂
        // 由桥从 logind 的 `ListInhibitors` 每 5s 采一次；`idle` 与手动防休眠
        // 同义，`sleep` 只挡睡眠（锁屏仍按阈值走，见下面的档位钳制）。
        let inhibitors = self.bridge.inhibitors;
        if self.caffeine || inhibitors.idle {
            self.idle_seconds = 0;
            self.dim = false;
            self.idle_stage = crate::session::IdleStage::Awake;
            return;
        }

        if self.session != Session::Awake || self.polkit.is_some() || self.confirm.is_some() {
            self.idle_seconds = 0;
            return;
        }

        self.idle_seconds = self.idle_seconds.saturating_add(1);
        let idle = std::time::Duration::from_secs(self.idle_seconds as u64);
        let mut stage = self.idle.stage(idle);

        // 有人在阻止睡眠：最多停到「锁屏」，别把机器睡过去。
        // 锁屏阈值还没到就只压暗；连压暗都关了才回 Awake。
        if inhibitors.sleep && stage == crate::session::IdleStage::Suspend {
            stage = if self.idle.lock_after.is_some_and(|after| idle >= after) {
                crate::session::IdleStage::Lock
            } else if self.settings.idle_dim > 0 {
                crate::session::IdleStage::Dim
            } else {
                crate::session::IdleStage::Awake
            };
        }

        if stage == self.idle_stage {
            return;
        }
        self.idle_stage = stage;

        match stage {
            crate::session::IdleStage::Awake => self.dim = false,
            crate::session::IdleStage::Dim => {
                // 压暗只是画一层纱，不动亮度：动亮度要写回原值，
                // 中途崩掉就会把用户的屏幕留在半黑，不如自己画。
                self.close_overlays();
                self.dim = true;
            }
            crate::session::IdleStage::Lock => {
                // 锁屏页自己会盖住桌面，先把压暗纱撤掉，避免叠两层黑。
                self.dim = false;
                // 没有锁屏密码时不进入锁屏（否则只是一个能按回车通过的假锁屏）。
                if self.settings.account.lock_password {
                    self.lock();
                }
            }
            crate::session::IdleStage::Suspend => {
                self.dim = false;
                // 和菜单里的「睡眠」同一条路：先锁屏，再关显示器、交给 logind。
                self.enter_sleep();
            }
        }
    }

    /// 控制通道里的 `file-chooser` 命令。
    ///
    /// 和别的命令最大的不同：面板要等用户点完才有结果，所以**现在不能回执**。
    /// 请求方（`aqua-shell --cmd` 的调用者，通常是 `aqua-portal`）那条 socket
    /// 就靠 `reply` 挂着，直到用户点「打开 / 取消」我们才 send 一次。
    fn chooser_ipc(&mut self, line: &str, reply: std::sync::mpsc::Sender<String>) -> Task<Message> {
        if crate::chooser::is_cancel(line) {
            if let Some(model) = self.chooser.take() {
                if let Some(pending) = model.reply {
                    let _ = pending.send("ok !cancelled".to_string());
                }
            }
            let _ = reply.send("ok".to_string());
            return Task::none();
        }

        let Some(request) = crate::chooser::parse_request(line) else {
            let _ = reply.send(
                "err 用法：file-chooser <open|save|folder> <目录> [标题] [文件名]".to_string(),
            );
            return Task::none();
        };
        if self.chooser.is_some() {
            let _ = reply.send("err busy".to_string());
            return Task::none();
        }

        // 面板要独占键盘：手里那几块吃键盘的浮层先收起（和 polkit 卡片同一个理由）。
        self.spotlight_open = false;
        self.open_menu = None;
        self.cc_open = false;
        self.nc_open = false;
        self.context = None;
        self.clipboard_open = false;
        eprintln!(
            "[ipc] file-chooser mode={:?} dir={:?} title={:?}",
            request.mode, request.dir, request.title
        );
        self.chooser = Some(crate::chooser::Model::open(request, Some(reply)));
        Task::none()
    }

    /// 关面板并把结果回给还在等的那条连接。
    fn finish_chooser(&mut self, answer: Option<String>) {
        let Some(model) = self.chooser.take() else {
            return;
        };
        if let (Some(reply), Some(answer)) = (model.reply, answer) {
            let _ = reply.send(answer);
        }
    }

    /// 控制通道里的 `access-dialog`（portal `Access`）。
    ///
    /// 和文件面板一样：用户点之前不能回执，`reply` 先存在模型里。
    fn access_ipc(&mut self, line: &str, reply: std::sync::mpsc::Sender<String>) -> Task<Message> {
        if line.trim() == "access-cancel" {
            if let Some(model) = self.access.take() {
                if let Some(pending) = model.reply {
                    let _ = pending.send("ok !cancelled".to_string());
                }
            }
            let _ = reply.send("ok".to_string());
            return Task::none();
        }

        let Some(request) = crate::access::parse_request(line) else {
            let _ = reply.send(
                "err 用法：access-dialog <标题> <副标题> <正文> <app_id> [允许] [拒绝]".to_string(),
            );
            return Task::none();
        };
        if self.access.is_some() {
            let _ = reply.send("err busy".to_string());
            return Task::none();
        }

        // 权限对话框要独占键盘，和 polkit 卡片同一个理由：先把吃键的浮层收起。
        self.spotlight_open = false;
        self.open_menu = None;
        self.cc_open = false;
        self.nc_open = false;
        self.context = None;
        self.clipboard_open = false;
        eprintln!(
            "[ipc] access title={:?} app={:?}",
            request.title, request.app_id
        );
        self.access = Some(crate::access::Model::open(request, Some(reply)));
        Task::none()
    }

    /// 关掉权限对话框并回话。
    fn finish_access(&mut self, allow: bool) {
        if let Some(model) = self.access.take() {
            // 先落盘再回话：portal 拿到 `ok allow` 就会继续，设置页里的
            // 「隐私与安全性」要能立刻看到这条决定。
            if model.request.choices.is_empty() && !model.request.app_id.is_empty() {
                if let Some(capability) = aqua_bridge::permissions::capability_of(
                    &model.request.title,
                    &model.request.body,
                ) {
                    let asked = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|elapsed| elapsed.as_secs())
                        .unwrap_or(0);
                    let mut store = aqua_bridge::permissions::Store::load();
                    if let Err(err) = store.record(
                        &model.request.app_id,
                        capability.key,
                        allow,
                        &model.request.title,
                        asked,
                    ) {
                        eprintln!("[access] 权限表写盘失败：{err}");
                    }
                }
            }
            model.answer(allow);
        }
    }

    /// 控制通道命令解析（`aqua-shell --cmd <line>`，见 `ipc.rs`）。
    ///
    /// 只做字符串路由，所有状态变化仍回到现有 Message/perform 路径，
    /// 不另养一套语义。返回 `(回执, Task)`：回执只表示「命令被接受/参数对不对」，
    /// 不等待异步动作真正完成；未知命令回 `err …`，不再只写日志。
    fn handle_ipc(&mut self, line: &str) -> (String, Task<Message>) {
        macro_rules! ok {
            ($task:expr) => {
                ("ok".to_string(), $task)
            };
        }
        let mut words = line.split_whitespace();
        let Some(command) = words.next() else {
            return ("err 空命令".to_string(), Task::none());
        };
        let argument = words.next();

        match command.to_ascii_lowercase().as_str() {
            "lock" => ok!(self.perform(menu::Command::LockScreen)),
            "sleep" => ok!(self.perform(menu::Command::Sleep)),
            "restart" => ok!(self.perform(menu::Command::Restart)),
            "shutdown" | "poweroff" => ok!(self.perform(menu::Command::ShutDown)),
            "spotlight" => ok!(self.update(Message::ToggleSpotlight)),
            "launchpad" => ok!(self.update(Message::ToggleLaunchpad)),
            "show-desktop" | "desktop" => ok!(self.update(Message::ToggleShowDesktop)),
            "control-center" | "cc" => ok!(self.update(Message::ToggleControlCenter)),
            "notification-center" | "nc" => ok!(self.update(Message::ToggleNotificationCenter)),
            "close" | "escape" => ok!(self.update(Message::Escape)),
            "window-menu" => {
                // aqua_decor 的标题栏右键把 niri 窗口 id 和指针位置传进来。
                // 位置是逻辑坐标，正好和右键菜单表面的坐标系一致。
                let parsed = (|| {
                    let id = words.next()?.parse::<u64>().ok()?;
                    let x = words.next()?.parse::<f32>().ok()?;
                    let y = words.next()?.parse::<f32>().ok()?;
                    Some((id, x, y))
                })();
                match parsed {
                    Some((id, x, y)) => {
                        self.open_native_window_menu(id, x, y);
                        ok!(Task::none())
                    }
                    None => (
                        "err 用法: window-menu <id> <x> <y>".to_string(),
                        Task::none(),
                    ),
                }
            }
            "state" | "status" => {
                let session = if self.session.asleep() {
                    "locked"
                } else {
                    "awake"
                };
                let inhibited = match (self.bridge.inhibitors.idle, self.bridge.inhibitors.sleep) {
                    (false, false) => "none",
                    (true, false) => "idle",
                    (false, true) => "sleep",
                    (true, true) => "idle+sleep",
                };
                // 窗口快照：排障用（红绿灯点不动那类「命中/叠放」问题，先看外壳
                // 自己以为每扇窗在哪、谁有焦点）。格式 id:app:x,y,w,h[:*焦点]。
                let mut panes = String::new();
                for model in &self.windows {
                    if !panes.is_empty() {
                        panes.push(';');
                    }
                    panes.push_str(&format!(
                        "{}:{}:{:.0},{:.0},{:.0},{:.0}{}",
                        model.id,
                        model.app,
                        model.x,
                        model.y,
                        model.w,
                        model.h,
                        if model.id == self.focused { "*" } else { "" }
                    ));
                }
                (
                    format!(
                        "ok session={session} caffeine={} windows={} spotlight={} control_center={} dock_autohide={} dock_reveal={} dock_edge={} dock_hover={:?} shelf={} inhibited={inhibited} volume={:.2} muted={} brightness={:.2} ptr={:.0},{:.0} panes={panes}",
                        self.caffeine,
                        self.windows.len(),
                        self.spotlight_open,
                        self.cc_open,
                        self.settings.dock_autohide,
                        self.dock_reveal,
                        self.dock_edge,
                        self.dock_hover,
                        self.bridge.shelf.len(),
                        self.cc.volume,
                        self.cc.muted,
                        self.cc.brightness,
                        self.pointer.0,
                        self.pointer.1
                    ),
                    Task::none(),
                )
            }
            // 托盘菜单渲染自检：注入一条带图标/快捷键/勾选态的假 SNI，
            // 在右上角把菜单打开。真机没有带 dbusmenu 的托盘程序时，用它
            // 验证勾位、图标列和快捷键列；不影响正常托盘。
            "tray-demo" => {
                use aqua_bridge::{TrayItem, TrayMenuItem};
                let item = TrayItem {
                    key: "demo".to_string(),
                    title: "Demo".to_string(),
                    icon_path: None,
                    menu: vec![
                        TrayMenuItem {
                            id: 1,
                            label: "已启用".to_string(),
                            enabled: true,
                            separator: false,
                            checked: Some(true),
                            icon_name: Some("folder".to_string()),
                            shortcut: Some("Ctrl+E".to_string()),
                            children: Vec::new(),
                        },
                        TrayMenuItem {
                            id: 2,
                            label: "未勾选".to_string(),
                            enabled: true,
                            separator: false,
                            checked: Some(false),
                            icon_name: None,
                            shortcut: None,
                            children: Vec::new(),
                        },
                        TrayMenuItem {
                            id: 3,
                            label: String::new(),
                            enabled: true,
                            separator: true,
                            checked: None,
                            icon_name: None,
                            shortcut: None,
                            children: Vec::new(),
                        },
                        TrayMenuItem {
                            id: 4,
                            label: "退出".to_string(),
                            enabled: true,
                            separator: false,
                            checked: None,
                            icon_name: None,
                            shortcut: Some("Ctrl+Q".to_string()),
                            children: Vec::new(),
                        },
                    ],
                };
                self.bridge.tray.push(item);
                let index = self.bridge.tray.len() - 1;
                let items = tray_menu_items(index, &self.bridge.tray[index].menu);
                self.open_context(view_w() - 300.0, 40.0, items);
                self.tray_context = Some(index);
                ok!(Task::none())
            }
            // 诊断面板的文本版：出问题时用户能直接 `--cmd diag` 把现场发回来。
            // 只读 /proc，不碰系统状态；拿不到的项目写 unknown，不吞掉整行。
            "diag" | "diagnostics" => {
                let session = if self.session.asleep() {
                    "locked"
                } else {
                    "awake"
                };
                let uptime = self.started.elapsed().as_secs();
                let rss_kb = std::fs::read_to_string("/proc/self/status")
                    .ok()
                    .and_then(|status| {
                        status
                            .lines()
                            .find(|line| line.starts_with("VmRSS:"))
                            .and_then(|line| line.split_whitespace().nth(1))
                            .and_then(|value| value.parse::<u64>().ok())
                    })
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "unknown".to_string());
                let log = crate::config::logs_dir().join("aqua-shell.log");
                let crash = crate::config::logs_dir().join("aqua-shell-crash.log");
                let minimized = self
                    .niri
                    .windows
                    .iter()
                    .filter(|window| self.real_window_minimized(window))
                    .count();
                (
                    format!(
                        "ok version={} session={session} uptime={uptime}s windows={} real_windows={} minimized={minimized} outputs={} bridge={} tray={} notifications={} caffeine={} rss_kb={rss_kb} media={} log={} crash_log={}",
                        env!("CARGO_PKG_VERSION"),
                        self.windows.len(),
                        self.niri.windows.len(),
                        self.niri.outputs.len(),
                        if self.bridge.online {
                            "online"
                        } else {
                            "offline"
                        },
                        self.bridge.tray.len(),
                        self.notifications.len(),
                        self.caffeine,
                        media_backends(),
                        log.display(),
                        crash.display(),
                    ),
                    Task::none(),
                )
            }
            "dnd" => {
                let want = match argument {
                    Some("on") => true,
                    Some("off") => false,
                    _ => !self.cc.focus,
                };
                if want == self.cc.focus {
                    ok!(Task::none())
                } else {
                    ok!(self.update(Message::ControlCenterToggle(control_center::Toggle::Focus)))
                }
            }
            "volume" => match argument {
                Some("up") => {
                    ok!(self.update(Message::VolumeChanged((self.cc.volume + 0.05).min(1.0))))
                }
                Some("down") => {
                    ok!(self.update(Message::VolumeChanged((self.cc.volume - 0.05).max(0.0))))
                }
                Some("mute") => ok!(self.update(Message::ToggleMute)),
                _ => ("err volume 需要 up|down|mute".to_string(), Task::none()),
            },
            "media" => match argument {
                Some("play") | Some("pause") | Some("play-pause") | Some("toggle") => {
                    ok!(self.update(Message::MediaPlayPause))
                }
                Some("next") => ok!(self.update(Message::MediaNext)),
                Some("prev") | Some("previous") => ok!(self.update(Message::MediaPrevious)),
                Some("stop") => ok!(self.update(Message::MediaStop)),
                _ => (
                    "err media 需要 play|pause|play-pause|next|prev|stop".to_string(),
                    Task::none(),
                ),
            },
            "mic" => match argument {
                Some("mute") => {
                    self.bridge_command(aqua_bridge::Command::ToggleInputMute);
                    ok!(Task::none())
                }
                _ => ("err mic 需要 mute".to_string(), Task::none()),
            },
            "brightness" => match argument {
                Some("up") => {
                    ok!(self.update(Message::BrightnessChanged(
                        (self.cc.brightness + 0.05).min(1.0)
                    )))
                }
                Some("down") => ok!(self.update(Message::BrightnessChanged(
                    (self.cc.brightness - 0.05).max(0.0)
                ))),
                _ => ("err brightness 需要 up|down".to_string(), Task::none()),
            },
            "open" => {
                if let Some(key) = argument {
                    // activate_app 要 &'static str。
                    // CLI 是低频操作，leak 一条短字符串可以接受。
                    let key: &'static str = Box::leak(key.to_string().into_boxed_str());
                    self.activate_app(key);
                    ok!(Task::none())
                } else {
                    ("err open 需要 <dock-key>".to_string(), Task::none())
                }
            }
            "caffeine" => {
                let want = match argument {
                    Some("on") => true,
                    Some("off") => false,
                    _ => !self.caffeine,
                };
                if want == self.caffeine {
                    ok!(Task::none())
                } else {
                    ok!(self.update(Message::ToggleCaffeine))
                }
            }
            "screenshot" => {
                self.niri_command(aqua_niri::Command::ScreenshotScreen);
                ok!(Task::none())
            }
            // 屏幕共享的动态目标：`share window|display|pause|resume|stop`
            // （真机没有 Cast 客户端时只能验证命令发出去了，采集本身要靠
            // xdg-desktop-portal / OBS）。
            "share" => match argument {
                Some("window") => ok!(self.perform(menu::Command::ShareFocusedWindow)),
                Some("display") => ok!(self.perform(menu::Command::SharePrimaryDisplay)),
                Some("pause") => ok!(self.perform(menu::Command::PauseSharing)),
                Some("resume") => ok!(self.perform(menu::Command::ResumeSharing)),
                Some("stop") => ok!(self.perform(menu::Command::StopSharing)),
                _ => (
                    "err share 需要 window|display|pause|resume|stop".to_string(),
                    Task::none(),
                ),
            },
            // 暂存架：`shelf` 打开窗口、`shelf add <路径>` 入料、`shelf clear` 清空。
            "shelf" => match argument {
                Some("add") => {
                    // 路径可能带空格：先剥掉命令词 `shelf` 与 `add`，剩下的整段都算路径。
                    // 不能用 `split_whitespace` 的第 3 段——连续空格会把路径切碎。
                    let rest = line.trim_start();
                    let rest = rest
                        .split_once(char::is_whitespace)
                        .map(|(_, tail)| tail.trim_start())
                        .unwrap_or("");
                    let rest = rest.strip_prefix("add").unwrap_or("").trim_start();
                    if rest.is_empty() {
                        ("err shelf add 需要 <路径>".to_string(), Task::none())
                    } else {
                        self.bridge_command(aqua_bridge::Command::AddToShelf(vec![
                            rest.to_string(),
                        ]));
                        self.open_shelf();
                        ok!(Task::none())
                    }
                }
                Some("clear") => {
                    self.bridge_command(aqua_bridge::Command::ClearShelf);
                    ok!(Task::none())
                }
                Some("state") => (
                    format!("ok shelf_items={}", self.bridge.shelf.len()),
                    Task::none(),
                ),
                _ => {
                    self.open_shelf();
                    ok!(Task::none())
                }
            },
            "dock-autohide" => {
                let want = match argument {
                    Some("on") => true,
                    Some("off") => false,
                    _ => !self.settings.dock_autohide,
                };
                self.settings.dock_autohide = want;
                self.dock_reveal = !want;
                self.dock_edge = false;
                let _ = crate::config::save(&self.settings);
                ok!(Task::none())
            }
            other => {
                eprintln!("[ipc] 未知命令：{other}（参数：{argument:?}）");
                (
                    format!(
                        "err 未知命令：{other}（支持 lock/sleep/restart/shutdown/spotlight/cc/nc/close/dnd/dock-autohide/volume/brightness/mic/media/open/caffeine/screenshot/share/shelf/state/diag）"
                    ),
                    Task::none(),
                )
            }
        }
    }

    /// Dock 项的运行标记：设计稿里那串装饰 + 真实窗口映射出来的并集。
    ///
    /// 两者必须分开：`running` 是「桌面上看起来该亮的点」，
    /// 真实窗口一关就没了；直接覆盖会让开箱画面少一半指示点。
    pub fn dock_running(&self, index: usize) -> bool {
        // 最近应用段会动态插入 / 删除，下标不能作为唯一真相：先按 key 看
        // 有没有还开着的内置窗口；再退回两份装饰性标记。
        if let Some(key) = crate::dock::items().get(index).map(|item| item.key)
            && self.windows.iter().any(|model| model.app == key)
        {
            return true;
        }
        self.running.get(index).copied().unwrap_or(false)
            || self.real_running.get(index).copied().unwrap_or(false)
    }

    /// 某个 Dock 项对应的真实窗口：优先已经聚焦的那扇，否则取第一扇。
    ///
    /// 被黄灯收进 `aqua-minimized` 的窗口排在最后：同一个应用还有窗口在桌面上时，
    /// 点 Dock 应该先回桌面上的那扇，而不是把最小化的那扇拽回来。
    pub fn real_window_for(&self, key: &str) -> Option<u64> {
        let mut fallback = None;
        let mut minimized = None;
        for window in &self.niri.windows {
            if crate::dock::key_for_app_id(&window.app_id) != Some(key) {
                continue;
            }
            if self.real_window_minimized(window) {
                minimized.get_or_insert(window.id);
                continue;
            }
            if window.focused {
                return Some(window.id);
            }
            fallback.get_or_insert(window.id);
        }
        fallback.or(minimized)
    }

    /// 这个 app 当前是否有真实窗口拿到了焦点。
    ///
    /// Dock 的「再点一次收起」只看真实窗口：Finder 等内置窗口仍按 macOS
    /// 语义置顶，避免把启动台 / 访达的既有交互一起改掉。
    fn real_window_is_front(&self, key: &str) -> bool {
        self.niri.windows.iter().any(|window| {
            crate::dock::key_for_app_id(&window.app_id) == Some(key) && window.focused
        })
    }

    /// 某个 app 最上面那扇被黄灯收进最小化区的真实窗口。
    fn minimized_real_window_for(&self, key: &str) -> Option<u64> {
        self.niri
            .windows
            .iter()
            .rev()
            .find(|window| {
                crate::dock::key_for_app_id(&window.app_id) == Some(key)
                    && self.real_window_minimized(window)
            })
            .map(|window| window.id)
    }

    /// 某扇真实窗口是不是被黄灯收进了最小化区。
    ///
    /// 优先用 niri 在窗口对象上直接给的 `is_minimized`：最小化和工作区切换是两个
    /// 事件，Dock 点击恰好落在中间时，只看 `workspace_id` 会把它当成普通窗口，
    /// 于是只发 FocusWindow、不发 RestoreWindow——用户看到的就是「点 Dock 没反应」。
    pub fn real_window_minimized(&self, window: &aqua_niri::ForeignWindow) -> bool {
        if window.minimized {
            return true;
        }
        let Some(id) = window.workspace_id else {
            return false;
        };
        self.niri
            .workspaces
            .iter()
            .find(|workspace| workspace.id == id)
            .is_some_and(aqua_niri::Workspace::is_aqua_minimized)
    }

    /// 当前聚焦工作区的**可见序号**（1 基，最小化区不占号）。
    ///
    /// `focus-workspace` / `MoveWindowToWorkspace` 的 `Index` 都按这套编号；
    /// 直接用 niri 的 `idx` 会在最小化区排在中间时错位。
    fn active_visible_workspace(&self) -> Option<u8> {
        let active = self
            .niri
            .workspaces
            .iter()
            .find(|workspace| workspace.focused)?;
        let mut list: Vec<&aqua_niri::Workspace> = self
            .niri
            .workspaces
            .iter()
            .filter(|workspace| workspace.output == active.output && !workspace.is_aqua_minimized())
            .collect();
        list.sort_by_key(|workspace| workspace.idx);

        let mut rank = 0u8;
        for workspace in list {
            rank += 1;
            if workspace.id == active.id {
                return Some(rank);
            }
        }
        None
    }

    /// 聚焦一扇真实窗口；被黄灯收起来的先移回当前工作区，再补一条聚焦。
    ///
    /// `RestoreWindow` 自带 `focus: true`：移回工作区时 niri 会直接聚焦它。
    /// 还原后不要再追一条 `FocusWindow`——两条请求之间夹着工作区变更，第二次
    /// 聚焦可能落在一个正在消失的 workspace 上，表现就是 Dock 点了但窗口没出来。
    /// 当前前台应用的 key（内置窗口的 Dock key 或真实窗口的 `app_id`）。
    fn focused_app(&self) -> Option<String> {
        if self.focused != u64::MAX
            && let Some(model) = self.windows.iter().find(|model| model.id == self.focused)
        {
            return Some(model.app.to_string());
        }
        let id = self.niri.focused?;
        self.niri
            .windows
            .iter()
            .find(|window| window.id == id)
            .map(|window| window.app_id.clone())
    }

    /// 切换器候选。前台的那一格放最前，所以第一次 Tab 落到「上一个」。
    ///
    /// `apps = true`：一个应用只留一格（macOS 的 ⌘Tab）；
    /// `apps = false`：只列当前应用的窗口（⌘`）。
    fn switch_entries(&self, apps: bool) -> Vec<crate::switcher::Entry> {
        use crate::switcher::{Entry, Target};

        let current_app = if apps { None } else { self.focused_app() };
        let current = if self.focused != u64::MAX
            && self.windows.iter().any(|model| model.id == self.focused)
        {
            Some(Target::Builtin(self.focused))
        } else {
            self.niri.focused.map(Target::Foreign)
        };

        let mut out: Vec<Entry> = Vec::new();
        // 内置窗口：`windows` 末尾在最前面，倒着取就是前台优先。
        for model in self.windows.iter().rev() {
            if let Some(app) = &current_app
                && model.app != app
            {
                continue;
            }
            out.push(Entry {
                target: Target::Builtin(model.id),
                app: model.app.to_string(),
                name: crate::dock::name_of(model.app)
                    .unwrap_or(model.app)
                    .to_string(),
                title: model.content.title(),
            });
        }
        // 真实窗口：niri 只说「这扇有没有焦点」，同一应用里把聚焦的排前。
        let mut foreign: Vec<&aqua_niri::ForeignWindow> = self.niri.windows.iter().collect();
        foreign.sort_by_key(|window| !window.focused);
        for window in foreign {
            if let Some(app) = &current_app
                && &window.app_id != app
            {
                continue;
            }
            out.push(Entry {
                target: Target::Foreign(window.id),
                app: window.app_id.clone(),
                name: crate::dock::name_of(&window.app_id)
                    .map(str::to_string)
                    .unwrap_or_else(|| window.app_id.clone()),
                title: window.title.clone(),
            });
        }

        if let Some(current) = current
            && let Some(index) = out.iter().position(|entry| entry.target == current)
        {
            let front = out.remove(index);
            out.insert(0, front);
        }

        if apps {
            crate::switcher::dedupe_by_app(out)
        } else {
            out
        }
    }

    /// 切换器选中的目标：两套窗口 id 分派，别混着查（撞号是常态）。
    fn commit_switch(&mut self, target: crate::switcher::Target) {
        match target {
            crate::switcher::Target::Builtin(id) => {
                if let Some(index) = self.windows.iter().position(|model| model.id == id) {
                    self.windows[index].minimized = false;
                    self.raise(id);
                }
            }
            crate::switcher::Target::Foreign(id) => self.focus_real_window(id),
        }
    }

    fn focus_real_window(&mut self, id: u64) {
        // 真实窗口拿到前台：内置窗口的前台标记让出去，菜单栏/应用菜单才会
        // 切到这个真实应用（和点窗口时的 `AquaWindowClicked` 同一条语义）。
        self.focused = u64::MAX;
        let minimized = self
            .niri
            .windows
            .iter()
            .find(|window| window.id == id)
            .is_some_and(|window| self.real_window_minimized(window));
        if minimized {
            let workspace = self.active_visible_workspace().unwrap_or(1);
            self.niri_command(aqua_niri::Command::RestoreWindow { id, workspace });
            return;
        }
        self.niri_command(aqua_niri::Command::FocusWindow(id));
    }

    /// 重新算「哪些 Dock 项真的有窗口在跑」。
    ///
    /// 只看 niri 报上来的真实窗口：外壳自己模拟的窗口已经记在 `running` 里。
    /// 认不出的 `app_id`（终端、浏览器之类 Dock 上没有的）就丢掉——宁可少一个点，
    /// 也不要把一个不相干的应用标成「正在运行」。
    fn refresh_real_running(&mut self) {
        // 先把「哪些外部应用在跑」算出来：`items()` 会把没固定的运行中应用
        // 临时排进 Dock，所以这个集合必须先落地，否则它们连位置都没有。
        let mut desktop_running: Vec<&'static str> = Vec::new();
        for window in &self.niri.windows {
            if let Some(key) = crate::dock::key_for_app_id(&window.app_id)
                && crate::dock::is_desktop_key(key)
            {
                desktop_running.push(key);
            }
        }
        crate::dock::set_running_desktop(&desktop_running);

        let items = crate::dock::items();
        let mut flags = vec![false; items.len()];

        for window in &self.niri.windows {
            let Some(key) = crate::dock::key_for_app_id(&window.app_id) else {
                continue;
            };
            if let Some(index) = items.iter().position(|item| item.key == key) {
                flags[index] = true;
            }
        }

        self.real_running = flags;
    }

    /// 剪贴板历史浮层：开的时候向桥要一次最新历史（cliphist 现查）。
    fn toggle_clipboard(&mut self) {
        self.clipboard_open = !self.clipboard_open;
        self.clipboard_hover = None;
        if self.clipboard_open {
            self.spotlight_open = false;
            self.cc_open = false;
            self.nc_open = false;
            self.open_menu = None;
            self.context = None;
            self.tray_context = None;
            self.clipboard_index = 0;
            self.clipboard_query.clear();
            self.clipboard_scroll = 0.0;
            self.bridge_command(aqua_bridge::Command::RefreshClipboard);
        }
    }

    /// 低电量提示：跨过阈值时弹一条系统通知。
    ///
    /// 以前设置页写着「低电量提示 20%」，但状态区只是一个静态字符串，
    /// 真的掉到 20% 什么也不会发生（13）。这里把阈值接上真电池状态：
    /// - 充电中或电量回到阈值以上 → 允许下一次再提示；
    /// - 每跌进一次阈值只提示一次，避免每秒重复；
    /// - 阈值为 0 表示关闭。
    fn maybe_warn_low_battery(&mut self) {
        let Some(battery) = self.bridge.battery else {
            self.battery_warned = false;
            return;
        };
        let threshold = self.settings.low_battery_warn;
        if threshold == 0 || battery.charging || battery.percent > threshold as u8 {
            self.battery_warned = false;
            return;
        }
        if self.battery_warned {
            return;
        }
        self.battery_warned = true;
        self.notifications.insert(
            0,
            notification::Model {
                live: None,
                app_name: "Aqua".to_string(),
                title: crate::i18n::t("电池电量低", "Low Battery").to_string(),
                body: crate::i18n::t_fmt(
                    "剩余 {}%，请接上电源。",
                    "{}% remaining. Connect a charger.",
                    &[battery.percent.to_string()],
                ),
                time: Local::now().format("%H:%M").to_string(),
                icon: "settings".to_string(),
                icon_path: None,
                app: Some("settings"),
                actions: Vec::new(),
                age_secs: 0,
                timeout_secs: 0,
            },
        );
    }

    /// 取消 polkit 认证：卡片收掉，桥那边把这次 BeginAuthentication 回成失败。
    fn cancel_polkit(&mut self) {
        if self.polkit.take().is_some() {
            self.bridge_command(aqua_bridge::Command::CancelPolkit);
        }
    }

    /// 收起所有浮层（进入压暗/锁屏前用，免得醒来看到一半的菜单）。
    fn close_overlays(&mut self) {
        self.open_menu = None;
        self.submenu = None;
        self.hover_item = None;
        self.cc_open = false;
        self.nc_open = false;
        self.nc_focus = None;
        self.nc_keyboard = false;
        self.cc_expanded = None;
        self.cc_focus = None;
        self.cc_list_focus = None;
        self.cc_keyboard = false;
        self.status_menu = None;
        self.spotlight_open = false;
        self.clipboard_open = false;
        self.context = None;
        self.tray_context = None;
        self.launchpad_open = false;
        self.force_quit_open = false;
        self.launchpad_focus = None;
        self.launchpad_folder = None;
        self.launchpad_renaming = false;
        self.launchpad_rename.clear();
        self.launchpad_drag = None;
    }

    /// 测试用：默认设置、不读磁盘
    pub fn new(design: bool, cc: bool, spotlight: bool) -> Self {
        Self::with_settings(
            crate::config::Settings::default(),
            design,
            cc,
            spotlight,
            true,
        )
    }

    /// 启动用：从磁盘读设置
    pub fn launch(design: bool, cc: bool, spotlight: bool) -> Self {
        // 旧版废纸篓在配置目录里；先搬到 XDG Trash，免得升级后“删掉的文件不见了”。
        crate::config::migrate_legacy_trash();
        // 真机启动不铺 `window::seed()`：那两扇 Finder 是设计稿/截图的种子，
        // 每次开机都弹出来会把桌面盖住。用户点 Dock 的访达再开第一扇。
        let mut app = Self::with_settings(crate::config::load(), design, cc, spotlight, false);
        // 启动台布局和设置分开放：设置是「外观」，布局是用户自己摆的图标。
        // 读不出来就留空，`launchpad_entries` 会按 Dock 顺序生成默认布局。
        app.launchpad_layout = crate::launchpad::Layout::load();
        // 代理写在 GSettings 里，但 Live 每次登录的 dconf 不保证持久；设置文件
        // 说开着就再写一遍，失败也不拦启动（设置页会给具体报错）。
        if app.settings.proxy_enabled {
            let _ = settings::apply_proxy(&app.settings);
        }
        // 上次是锁屏时崩的：守护进程把外壳拉起来后继续锁着，不能直接露桌面。
        app.resume_lock_if_marked();
        // 中文输入法：装了 fcitx5 但没在跑（手动起外壳 / 上次被替换掉）时
        // 在启动阶段补一次。没有引擎时 `available()` 直接返回 false，不拖慢启动。
        if app.settings.ime_enabled {
            crate::ime::ensure_running();
        }
        // 自动检查更新：默认开，24 小时一次。失败不出声（结论留在设置页）。
        app.maybe_auto_check_update();
        app
    }

    /// 上次崩溃过就在下次启动时提示一次。
    ///
    /// panic hook 只负责把现场追加进 `aqua-shell-crash.log`，普通用户不会去翻
    /// `$TMPDIR`。这里拿日志大小 + mtime 做一个标记，同一份日志只提示一次；
    /// 点通知打开设置，诊断卡片里有完整路径。
    pub fn notify_previous_crash(&mut self) {
        let path = crate::config::logs_dir().join("aqua-shell-crash.log");
        let Ok(meta) = std::fs::metadata(&path) else {
            return;
        };
        let modified = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|since| since.as_secs())
            .unwrap_or(0);
        let stamp = format!("{}:{modified}", meta.len());
        let marker = path.with_extension("seen");
        if std::fs::read_to_string(&marker).ok().as_deref() == Some(stamp.as_str()) {
            return;
        }

        let log = std::fs::read_to_string(&path).unwrap_or_default();
        let detail = crash_summary(&log);
        self.notifications.insert(
            0,
            notification::Model {
                live: None,
                app_name: "Aqua".to_string(),
                title: crate::i18n::t("上次运行异常退出", "Aqua DE quit unexpectedly").to_string(),
                body: format!(
                    "{}  {}",
                    detail,
                    crate::i18n::t(
                        "点此打开设置，诊断在「关于」页。",
                        "Open Settings; diagnostics are under About."
                    )
                ),
                time: Local::now().format("%H:%M").to_string(),
                icon: "settings".to_string(),
                icon_path: None,
                app: Some("settings"),
                actions: Vec::new(),
                age_secs: 0,
                timeout_secs: 0,
            },
        );
        if let Err(err) = std::fs::write(&marker, &stamp) {
            // 标记写不进去只会导致下次重复提示，不影响日志本身。
            eprintln!("[crash] 写入 {} 失败：{err}", marker.display());
        }
    }

    /// 开机提示：这次会话跑在内存盘上（没找到状态盘），重启会还原。
    ///
    /// 用户以为「装好了」，重启发现改动全没了，却不知道是存储模式的
    /// 问题——设置页里有一行「存储」，但没人会主动去看。找不到状态盘时主动说一次。
    /// 不是 Aqua 会话（开发机 / Windows）读不到这个文件，也就不提示。
    pub fn notify_storage_mode(&mut self) {
        let Ok(mode) = std::fs::read_to_string("/run/aqua/storage") else {
            return;
        };
        if mode.trim() != "volatile" {
            return;
        }
        self.notify(
            crate::i18n::t("存储：重启会还原", "Storage: resets on reboot"),
            crate::i18n::t(
                "本次是显式 RAM/off 会话：没有找到可用的 ext4 数据盘，重启后改动会全部还原。接一块 ext4 数据盘（卷标不限），下次启动就会自动使用。",
                "This is an explicit RAM/off session: no usable ext4 data disk was found, so changes are lost on reboot. Attach an ext4 data disk (any label); the next boot will use it automatically.",
            ),
        );
        // 这条不是普通提示：用户没看到就会以为「装好了」。留在通知中心直到手动关掉。
        if let Some(note) = self.notifications.first_mut() {
            note.timeout_secs = 0;
        }
    }

    fn with_settings(
        settings: crate::config::Settings,
        design: bool,
        cc: bool,
        spotlight: bool,
        seed_windows: bool,
    ) -> Self {
        // 语言是一个全局量：文案在 `view` 里现取，所以只要在任何一块表面画
        // 第一笔之前定下来就行。
        crate::i18n::set_lang(settings.language);
        // Dock 固定项也必须在第一次 `items()` 之前灌进去：之后无论谁改设置，
        // `apply_settings` 都会重新灌一次并重建运行点。
        crate::dock::set_dock_keys(&settings.dock_apps);
        crate::dock::set_recent_apps(&settings.recent_apps);

        // 运行指示点按 items() 的顺序生成，别再维护一份会跟 Dock 清单错位的
        // 布尔数组：删应用时只改 `dock::items` 一处，指示点就跟着对齐。
        let running: Vec<bool> = crate::dock::items()
            .iter()
            .map(|item| matches!(item.key, "finder" | "photos" | "notes" | "settings"))
            .collect();

        let idle = crate::session::IdleLadder::from_seconds(
            settings.idle_dim,
            settings.idle_lock,
            settings.idle_suspend,
        );
        let caffeine = settings.prevent_sleep;
        let start_with_dock_hidden = settings.dock_autohide;
        let clock = now_string(&settings);

        // 只有设计稿/单测需要两扇 Finder 当背景；真机 `launch` 传 false，
        // 从空桌面起步。`u64::MAX` 是「没有内置窗口聚焦」的既有哨兵。
        let (windows, focused) = if seed_windows {
            (window::seed(), 1)
        } else {
            (Vec::new(), u64::MAX)
        };

        let mut app = Self {
            aqua: settings.aqua(),
            settings,
            // 真机上由 `layer_shell::run` 把 niri 事件灌进来；Windows 上保持断线态
            niri: aqua_niri::Snapshot::default(),
            niri_cmd: None,
            displays_restored: false,
            bridge: crate::bridge::State::default(),
            bridge_cmd: None,
            niri_lost: false,
            bridge_lost: false,
            foreign: crate::foreign::State::default(),
            clock,
            clock_repainted: false,
            spot_cache: std::cell::RefCell::new(None),
            spot_epoch: 0,
            menus: Vec::new(),
            app_menu_requested: None,
            // 设计样张菜单已删除；`--design` 只负责铺窗口/通知，菜单打开
            // 真实存在的「显示」面板（和 main.rs 里写明的参考图一致）。
            open_menu: if design { Some(4) } else { None },
            hover_title: None,
            menu_anchors: crate::menubar::AnchorSlots::default(),
            hover_status: None,
            focus_area: None,
            focus_index: 0,
            hover_traffic: None,
            hover_tray: None,
            tray_drag: None,
            status_drag: None,
            real_running: Vec::new(),
            seen_windows: std::collections::HashSet::new(),
            hover_item: None,
            dock_hover: None,
            dock_reveal: !start_with_dock_hidden,
            dock_edge: false,
            dock_anim: crate::dock::DockAnim::default(),
            dock_bubble_at: None,
            dock_bubble: None,
            dock_bounce: None,
            dock_drag: None,
            desktop_repaint: false,
            dock_stack: None,
            dock_stack_hover: None,
            window_proxy: None,
            menubar_x: 0.0,
            menu_anchor: None,
            menu_output: 0,
            running,
            cc_open: cc,
            nc_open: false,
            nc_focus: None,
            nc_keyboard: false,
            cc: control_center::State::default(),
            cc_bluetooth_at: None,
            cc_expanded: None,
            cc_focus: None,
            cc_list_focus: None,
            cc_keyboard: false,
            status_menu: None,
            osd: None,
            spotlight_open: spotlight,
            // `--spotlight` 启动即打开时，界面还没建好，焦点要等第一帧之后才放得进去
            pending_spotlight_focus: spotlight,
            query: String::new(),
            notifications: notification::initial(design),
            notifications_primed: false,
            note_hover: None,
            note_drag: None,
            windows,
            switcher: crate::switcher::State::default(),
            next_window_id: 2,
            focused,
            remap: None,
            pointer: (0.0, 0.0),
            desktop_icons: if design {
                crate::desktop_icons::Model::empty()
            } else {
                crate::desktop_icons::Model::new()
            },
            desktop_rubber: None,
            desktop_icon_drag: None,
            notes_folder_drag: None,
            snap_preview: None,
            drag_out: None,
            drag_out_source: None,
            internal_drag: None,
            drag_ghost: None,
            native_dnd: true,
            drop_hover: false,
            album_ctx: None,
            spot_context: None,
            finder_tab_ctx: None,
            notes_move_targets: Vec::new(),
            notes_move_ctx: None,
            share_target: None,
            drag_request: None,
            drag: None,
            resize: None,
            spot_index: 0,
            spot_keyboard: false,
            launchpad_open: false,
            show_desktop: false,
            show_desktop_builtin: Vec::new(),
            show_desktop_native: Vec::new(),
            force_quit_open: false,
            launchpad_query: String::new(),
            launchpad_layout: crate::launchpad::Layout::default(),
            launchpad_page: 0,
            launchpad_focus: None,
            launchpad_folder: None,
            launchpad_rename: String::new(),
            launchpad_renaming: false,
            launchpad_drag: None,
            launchpad_drop_guard: false,
            pending_quit: None,
            file_clipboard: None,
            pending_file_paste: false,
            pick_command: false,
            pick_shift: false,
            pick_alt: false,
            settings_highlight: None,
            settings_pending_highlight: None,
            recent_files: Vec::new(),
            trash_nonempty: trash_has_items(),
            about_subject: crate::config::PRODUCT.to_string(),
            confirm: None,
            print: None,
            connect: None,
            access: None,
            polkit: None,
            pending_polkit_focus: false,
            clipboard_open: false,
            clipboard_index: 0,
            clipboard_query: String::new(),
            clipboard_hover: None,
            clipboard_scroll: 0.0,
            chooser: None,
            dim: false,
            idle_seconds: 0,
            idle_stage: crate::session::IdleStage::Awake,
            idle,
            caffeine,
            update: crate::update::View::load(),
            shortcut_recording: None,
            lock_password: String::new(),
            lock_error: None,
            lock_busy: false,
            lock_failures: 0,
            lock_retry_at: None,
            session: Session::Awake,
            power_prev: Session::Awake,
            lid_closed: read_lid_closed(),
            battery_warned: false,
            context: None,
            submenu: None,
            tray_context: None,
            show_sidebar: true,
            design,
            started: std::time::Instant::now(),
        };

        // 没有背光的机器（VM / 台式机）：亮度从「最亮」起步。0.62 是设计稿
        // 上的滑杆位置，用来当真实亮度会让开机第一帧就压一层黑纱。
        // 有背光时桥会很快把真实值推上来，这里不用管。
        if !crate::dim::backlight_present() {
            app.cc.brightness = 1.0;
        }
        // 出图钩子：`AQUA_SHOT_BRIGHTNESS=0.45` 把滑杆摆到指定位置，
        // 配 `AQUA_SOFT_DIM=1` 就能在无背光机器上截到软件调光的样子。
        if let Some(value) = std::env::var("AQUA_SHOT_BRIGHTNESS")
            .ok()
            .and_then(|value| value.parse::<f32>().ok())
        {
            app.cc.brightness = value.clamp(0.0, 1.0);
        }

        // 免打扰是持久设置：控制中心「专注」只是它在会话里的投影。
        app.cc.focus = app.settings.dnd;

        // 启动就把外观写出去，外部应用不用等用户先动一次设置。
        crate::theme_apply::apply(&app.settings);

        app.sync_menus();
        app.restore_geometry();
        app.clamp_windows_to_work_area();
        app
    }

    /// 当前该铺多黑的一层纱（空闲压暗与软件调光取较重的那个）。
    ///
    /// 有真背光时亮度由硬件负责，这里只算空闲那一档；没有背光时把亮度折成
    /// 黑纱透明度（见 `dim.rs`）。`Kind::Dim` 表面因此有两份职责，输入是否
    /// 穿透由 [`App::veil_is_idle`] 区分。
    pub fn veil_alpha(&self) -> f32 {
        self.veil_alpha_with(crate::dim::backlight_present())
    }

    /// 同 [`App::veil_alpha`]，但由调用方说明「这台机器有没有背光」——
    /// 单测要在没有 sysfs 的机器上验两条路径。
    pub fn veil_alpha_with(&self, backlight: bool) -> f32 {
        let idle = if self.dim {
            crate::session::DIM_ALPHA
        } else {
            0.0
        };
        let soft = if backlight {
            0.0
        } else {
            crate::dim::veil(self.cc.brightness)
        };
        idle.max(soft)
    }

    /// 这张黑纱要不要铺出来。
    pub fn veil_active(&self) -> bool {
        self.veil_active_with(crate::dim::backlight_present())
    }

    /// 同 [`App::veil_active`]，背光由调用方给。
    pub fn veil_active_with(&self, backlight: bool) -> bool {
        self.dim || crate::dim::active_with(self.cc.brightness, backlight)
    }

    /// 黑纱是不是「空闲压暗」那一档（是的话点它要唤醒，不是的话要穿透）。
    pub fn veil_is_idle(&self) -> bool {
        self.dim
    }

    /// 把上次退出时的窗口位置套回来（每个应用只套第一扇窗）。
    fn restore_geometry(&mut self) {
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        for model in &mut self.windows {
            let app_key = model.content.kind().app_key();
            if !crate::config::remembers_geometry(app_key) {
                continue;
            }
            if !seen.insert(app_key.to_string()) {
                continue;
            }
            if let Some(&(x, y, w, h)) = self.settings.geometry.get(app_key) {
                model.x = x;
                model.y = y;
                model.w = w;
                model.h = h;
                model.restore = (x, y, w, h);
            }
        }
    }

    /// 拖动/缩放/全屏结束时把当前几何记进设置并落盘。
    fn remember_geometry(&mut self) {
        for model in &self.windows {
            let app_key = model.content.kind().app_key();
            if !crate::config::remembers_geometry(app_key) {
                continue;
            }
            if model.fullscreen || model.minimized {
                continue;
            }
            self.settings
                .geometry
                .insert(app_key.to_string(), (model.x, model.y, model.w, model.h));
        }
        let _ = crate::config::save(&self.settings);
    }

    /// 把启动时写死的窗口收进「菜单栏以下、Dock 以上」。
    ///
    /// `window::seed` 里的两个 Finder 是设计稿坐标（1512×860）；真机输出可能是
    /// 1600×900，也可能更矮。不夹取时窗口下沿会压住 Dock，底部按钮永远点不到。
    fn clamp_windows_to_work_area(&mut self) {
        let screens = crate::surfaces::screens(self);
        let min_y = crate::menubar::HEIGHT + 4.0;

        for model in &mut self.windows {
            // 每扇窗按自己那块输出的尺寸夹：副屏比主屏窄时，主屏的夹取
            // 会把窗口推到副屏外面。
            let (screen_w, screen_h) = screens
                .get(model.output as usize)
                .map(|screen| (screen.width, screen.height))
                .unwrap_or((view_w(), view_h()));
            let max_bottom = (screen_h - WINDOW_BOTTOM_RESERVE).max(min_y + 200.0);
            let max_h = (max_bottom - min_y - 4.0).max(200.0);

            model.w = model.w.min((screen_w - 48.0).max(320.0));
            model.h = model.h.min(max_h);
            model.x = model.x.clamp(8.0, (screen_w - model.w - 8.0).max(8.0));
            model.y = model.y.clamp(min_y, (max_bottom - model.h).max(min_y));
            model.restore = (model.x, model.y, model.w, model.h);
        }
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        log(&message);

        // 只有「打开 Spotlight / 粘贴」这类消息会返回真任务
        let mut task = Task::none();
        let tick = matches!(message, Message::Tick);

        // 任何**用户动作**都算「还在用」：指针动一下、敲一个键都算。
        // 桥事件、niri 事件、动画帧不算（`Tick` 自己也不清，否则永远不空闲）。
        if !matches!(
            message,
            Message::Tick
                | Message::Bridge(_)
                | Message::Niri(_)
                | Message::DockAnimTick
                | Message::DockBubbleTick
                | Message::WindowAnimTick
                | Message::HoverTray(_)
                | Message::NotifySwipeDelta(_)
                | Message::DesktopPointerDelta(_, _)
        ) {
            self.idle_seconds = 0;
            if self.dim {
                self.dim = false;
                self.idle_stage = crate::session::IdleStage::Awake;
            }
        }

        match message {
            Message::Tick => {
                self.clock = now_string(&self.settings);
                self.clock_repainted = true;
                self.poll_lid();
                self.tick_idle();
                self.remind_calendar();
                self.tick_screenshot_countdowns();
                // 照片幻灯片：每秒推一格计时，到点翻页（间隔 3/5/10 秒）。
                // 悬停暂停在 `Model::slideshow_tick` 里判断。
                self.tick_slideshows();

                // 废纸篓状态：每 3 秒最多看一次目录，Dock 的小红点不用每帧 read_dir。
                if self.idle_seconds % 3 == 0 {
                    self.trash_nonempty = trash_has_items();
                }

                // 桌面图标：每 2 秒看一眼目录指纹，变了才重扫并补一帧桌面。
                // 只在真变了时发 `DesktopIconsRepaint`——每秒重画整块桌面太贵。
                if self.idle_seconds % 2 == 0 && self.desktop_icons.refresh_if_changed() {
                    task = Task::done(Message::DesktopIconsRepaint);
                }

                // 音量/亮度提示到点收掉；它不参与布局，下一帧自然消失。
                if self.osd.as_ref().is_some_and(osd::State::expired) {
                    self.osd = None;
                }

                // 启动即打开 Spotlight（`--spotlight`）时，`boot` 阶段界面还不存在，
                // 那时的 widget 操作没有 UI 可以落——所以等到第一次 Tick 再聚焦。
                if std::mem::take(&mut self.pending_spotlight_focus) {
                    task = iced::widget::operation::focus(crate::spotlight::input_id());
                }

                // polkit 卡片是「突然出现」的，焦点也得等表面建好再放
                if self.polkit.is_some() && std::mem::take(&mut self.pending_polkit_focus) {
                    task = iced::widget::operation::focus(crate::polkit::input_id());
                }
            }
            // niri 事件只更新快照；重画哪块表面由 `shell::dirty_of` 决定。
            // 这里不返回任务，也不碰窗口：窗口从来没交给 niri。
            Message::Niri(event) => {
                self.niri.apply(&event);
                // 第一次拿到输出表：把设置里保存的显示器布局再应用一次。
                // 以前只在设置页里发命令，合成器一重启就回到 niri 默认模式。
                if matches!(event, aqua_niri::Event::Outputs(_)) {
                    self.restore_displays();
                }
                // 取色/窗口拾取是 niri 的 Request，不是常驻状态；回包到了
                // 就在这里落地：颜色复制到系统剪贴板，窗口直接聚焦。
                match &event {
                    aqua_niri::Event::ColorPicked(Some(hex)) => {
                        if self.bridge.online {
                            self.bridge_command(aqua_bridge::Command::CopyText(hex.clone()));
                        } else {
                            let _ = iced::clipboard::write(hex.clone());
                        }
                        self.notifications.insert(
                            0,
                            notification::Model {
                                live: None,
                                app_name: "Aqua".to_string(),
                                title: crate::i18n::t("取色器", "Color Picker").to_string(),
                                body: format!("{} {}", crate::i18n::t("已复制", "Copied"), hex),
                                time: Local::now().format("%H:%M").to_string(),
                                icon: "custom".to_string(),
                                icon_path: None,
                                app: None,
                                actions: Vec::new(),
                                age_secs: 0,
                                timeout_secs: 0,
                            },
                        );
                        if self.settings.notification_sound {
                            self.bridge_command(aqua_bridge::Command::PlaySound(
                                "message-new-instant".to_string(),
                            ));
                        }
                    }
                    aqua_niri::Event::WindowPicked(Some(id)) => {
                        // 设置页在「选择窗口…」状态：拾到的这扇记进录屏目标，
                        // 不抢真实窗口的焦点（用户只是要指着它录）。
                        let picked = self.windows.iter_mut().find_map(|model| {
                            let apps::Content::Settings(settings) = &mut model.content else {
                                return None;
                            };
                            if !settings.record_picking {
                                return None;
                            }
                            settings.record_picking = false;
                            settings.record_target = format!("window:{id}");
                            Some(())
                        });
                        if picked.is_some() {
                            self.settings.record_target = format!("window:{id}");
                            let _ = crate::config::save(&self.settings);
                        } else {
                            self.niri_command(aqua_niri::Command::FocusWindow(*id));
                        }
                    }
                    // 指针真的按在真实客户端上 = 它现在在最前面，内置窗口的
                    // 前台标记要让出去（否则它的标题栏一直亮着、Dock 点它成 no-op）。
                    // **不能**拿 `WindowFocus(Some(_))` 推这件事：菜单 / Spotlight
                    // 关掉时 niri 会把焦点还给客户端，也会发那条（实测把刚被
                    // 菜单置前的窗口判成失焦），所以合成器单独发了这条只对应
                    // 「点上去」的事件。
                    aqua_niri::Event::AquaWindowClicked(_) => {
                        if self.focused != u64::MAX {
                            self.focused = u64::MAX;
                        }
                    }
                    // 概览里点中内置窗口：niri 已经把概览关到该工作区，
                    // 这里只负责把本地叠放顺序提到最前（`raise` 同时设前台）。
                    aqua_niri::Event::AquaBuiltinWindowClicked(id) => {
                        self.close_overlays();
                        self.raise(*id);
                    }
                    // 概览里把内置窗口拖到了另一个工作区：niri 已切过去并关掉概览。
                    // 更新本地窗口归属，再置前；不然切回来时窗口还挂在旧工作区。
                    aqua_niri::Event::AquaBuiltinWindowMoved { id, workspace } => {
                        let output = self
                            .niri
                            .workspaces
                            .iter()
                            .find(|entry| entry.id == *workspace)
                            .and_then(|entry| entry.output.as_deref())
                            .and_then(|name| {
                                crate::surfaces::screens(self)
                                    .iter()
                                    .position(|screen| screen.name.as_deref() == Some(name))
                            })
                            .map(|index| index as u8);
                        if let Some(model) = self.windows.iter_mut().find(|model| model.id == *id) {
                            model.workspace = *workspace;
                            model.minimized = false;
                            if let Some(output) = output {
                                model.output = output;
                            }
                        }
                        self.close_overlays();
                        self.raise(*id);
                    }
                    aqua_niri::Event::Screenshot(Some(path)) => {
                        self.open_screenshot(std::path::PathBuf::from(path));
                    }
                    // 新窗口按「窗口摆放」落位：floating = macOS 手感（浮起、能自由拖），
                    // tiling = 交给 niri 平铺。只在窗口**第一次出现**时发一次，
                    // 否则每次快照都会把用户手动平铺的窗口又拎起来。
                    aqua_niri::Event::Windows(windows) => {
                        let floating = self.settings.window_placement != "tiling";
                        let mut seen = std::collections::HashSet::with_capacity(windows.len());
                        for window in windows {
                            seen.insert(window.id);
                            if self.seen_windows.contains(&window.id) || window.floating == floating
                            {
                                continue;
                            }
                            self.niri_command(aqua_niri::Command::SetWindowFloating {
                                id: window.id,
                                floating,
                            });
                        }
                        self.seen_windows = seen;
                    }
                    _ => {}
                }
                // 工作区/焦点/窗口表变了，窗口菜单里的勾选、应用名和「最近使用」
                // 都得重算。输出轮询每秒一次，不能每条都重建菜单。
                if matches!(
                    event,
                    aqua_niri::Event::Workspaces(_)
                        | aqua_niri::Event::WorkspaceActivated { .. }
                        | aqua_niri::Event::Windows(_)
                        | aqua_niri::Event::WindowChanged(_)
                        | aqua_niri::Event::WindowClosed(_)
                        | aqua_niri::Event::WindowFocus(_)
                ) {
                    self.sync_menus();
                }
                // 真实窗口的 app_id 会变（开/关/换 app_id），Dock 的运行标记
                // 得跟着重算——macOS 的 Dock 点也是「真有窗口在跑」才亮。
                self.refresh_real_running();
                // 视口跟着主屏走。以前 Linux 上视口一直是设计基线 1512×860
                // （`swaymsg` 在 niri 会话里不存在），窗口拖到 1600 宽的屏右边
                // 就停在 1512、右下角永远差一截；多屏之后这个数还必须和
                // 「主屏」这块输出一致，菜单栏/通知/窗口的坐标才都在同一套里。
                if let Some(output) = self.niri.primary_output() {
                    let (width, height) = (output.width as f32, output.height as f32);
                    if width >= 960.0
                        && height >= 640.0
                        && ((width - view_w()).abs() > 0.5 || (height - view_h()).abs() > 0.5)
                    {
                        set_viewport(width, height);
                        self.clamp_windows_to_work_area();
                    }
                }

                // 工作区切换 / 输出变化：焦点不能留在已经收起来的窗口上，
                // 否则键盘还会被那扇屏幕上并不存在的窗口拿着。
                if matches!(
                    event,
                    aqua_niri::Event::Workspaces(_)
                        | aqua_niri::Event::WorkspaceActivated { .. }
                        | aqua_niri::Event::Outputs(_)
                ) {
                    self.reconcile_focus();
                }
            }
            Message::Escape => {
                // 正在拖文件时先取消拖动：别让缩略图跟着指针留在屏幕上，
                // 也别让下一次松手真的把文件搬走。
                if self.internal_drag.is_some() || self.drag_ghost.is_some() {
                    self.internal_drag = None;
                    self.drag_ghost = None;
                    self.drag_out = None;
                    return Task::none();
                }
                if self.polkit.is_some() {
                    // polkit 是最上面那一层：Esc 先关它，不能顺手把菜单也收了
                    self.cancel_polkit();
                } else if self.confirm.is_some() {
                    self.confirm = None;
                } else if self.access.is_some() {
                    // Esc 等同「不允许」：portal 侧回 1。
                    self.finish_access(false);
                } else if self.clipboard_open {
                    self.clipboard_open = false;
                } else if self.dim {
                    self.dim = false;
                    self.idle_stage = crate::session::IdleStage::Awake;
                } else if self.dock_stack.is_some() {
                    self.dock_stack = None;
                    self.dock_stack_hover = None;
                } else if self.submenu.is_some() {
                    // 二级菜单先收：父菜单（下拉或右键）留着，Esc 再按一次才收它。
                    self.submenu = None;
                } else if self.context.is_some() {
                    self.context = None;
                } else if self.launchpad_folder.is_some() {
                    // 文件夹浮层在最上面：Esc 先退回网格，再按一次才退出启动台
                    self.launchpad_folder = None;
                } else if self.launchpad_open || self.force_quit_open {
                    self.launchpad_open = false;
                    self.force_quit_open = false;
                    self.launchpad_page = 0;
                    self.launchpad_focus = None;
                } else if self.focus_area.is_some() {
                    // 键盘焦点先退回「区域」这一层：菜单开着就只收菜单，
                    // 再按一次才离开菜单栏；Dock / 状态区一次就退出。
                    if self.open_menu.is_some() {
                        self.open_menu = None;
                        self.hover_item = None;
                    } else {
                        self.focus_area = None;
                    }
                } else if self.nc_focus.is_some() {
                    // Esc 先清通知中心的键盘焦点，再按一次才关面板。
                    self.nc_focus = None;
                } else if self.cc_list_focus.is_some() {
                    // Esc 先退出展开列表，再按一次才关控制中心。
                    self.cc_list_focus = None;
                } else if self.open_menu.is_some()
                    || self.spotlight_open
                    || self.cc_open
                    || self.nc_open
                    || self.status_menu.is_some()
                {
                    self.open_menu = None;
                    self.spotlight_open = false;
                    self.cc_open = false;
                    self.nc_open = false;
                    self.status_menu = None;
                    // Esc 就是「这次搜索结束了」：下一次打开是空的，和 macOS 一致
                    self.query.clear();
                    self.spot_index = 0;
                } else if !self.desktop_icons.selection.is_empty() || self.desktop_rubber.is_some()
                {
                    self.desktop_icons.clear_selection();
                    self.desktop_rubber = None;
                } else if self.focused_kind() == apps::Kind::Calculator {
                    self.focused_calculator_clear();
                }
            }
            Message::ToggleMenu(index) => {
                self.toggle_menu(0, index);
            }
            Message::ToggleMenuOn(output, index) => {
                self.toggle_menu(output, index);
            }
            Message::HoverTitle(index) => {
                self.hover_title = index;
                // 菜单已经打开时，横移即切换到相邻菜单
                if let (Some(current), Some(index)) = (self.open_menu, index) {
                    if index != current {
                        self.open_menu = Some(index);
                        self.hover_item = None;
                        self.submenu = None;
                        // 面板要跟着挪到新标题下面。以前只换 `open_menu` 不改锚点，
                        // 菜单会留在旧标题那一列——内容换了、位置没换。
                        self.menu_anchor = Some(crate::menubar::title_x(
                            self,
                            index,
                            self.bar_has_apple(self.menu_output),
                        ));
                    }
                }
            }
            Message::HoverTitleOn(output, index) => {
                self.hover_title = Some(index);
                if let Some(current) = self.open_menu {
                    if index != current || self.menu_output != output {
                        self.open_menu = Some(index);
                        self.hover_item = None;
                        self.submenu = None;
                        self.menu_output = output;
                        self.menu_anchor = Some(crate::menubar::title_x(
                            self,
                            index,
                            self.bar_has_apple(output),
                        ));
                    }
                }
            }
            Message::HoverStatus(index) => {
                self.hover_status = index;
            }
            // 红绿灯组的悬停：整组显示 ×/−/+，单颗不留字形（和 macOS 一致）
            Message::HoverTraffic(id, inside) => {
                self.hover_traffic = inside.then_some(id);
            }
            Message::HoverMenuItem(index) => {
                self.hover_item = if index == usize::MAX {
                    None
                } else {
                    Some(index)
                };
            }
            Message::HoverSubmenu(index) => {
                if let Some(submenu) = &mut self.submenu {
                    submenu.hover = (index != usize::MAX).then_some(index);
                }
            }
            Message::MenuItemPressed(index) => {
                task = self.activate_menu_item(index);
            }
            Message::SubmenuPressed(index) => {
                task = self.activate_submenu_item(index);
            }
            Message::ToggleTheme => {
                self.settings.appearance = if self.settings.appearance.is_dark() {
                    crate::config::Appearance::Light
                } else {
                    crate::config::Appearance::Dark
                };
                self.apply_settings();
            }
            Message::ToggleCaffeine => {
                self.caffeine = !self.caffeine;
                self.settings.prevent_sleep = self.caffeine;
                if self.caffeine {
                    // 刚打开就从「已经压暗」恢复，不用等下一次 Tick。
                    self.dim = false;
                    self.idle_seconds = 0;
                    self.idle_stage = crate::session::IdleStage::Awake;
                }
                self.apply_settings();
            }
            Message::ToggleFullscreen => self.toggle_fullscreen(),
            Message::ShortcutRecord(action) => {
                self.shortcut_recording = Some(action);
            }
            Message::ShortcutCaptured(binding) => {
                let Some(action) = self.shortcut_recording.take() else {
                    return task;
                };
                let Some(binding) = binding else {
                    // Esc = 取消，不改任何东西
                    return task;
                };
                let displaced = self.settings.shortcuts.set(action, Some(binding));
                self.apply_settings();
                if let Some(other) = displaced {
                    let body = crate::i18n::t_fmt(
                        "「{}」已从「{}」移到「{}」。",
                        "“{}” moved from “{}” to “{}”.",
                        &[
                            binding.display(),
                            other.label().to_string(),
                            action.label().to_string(),
                        ],
                    );
                    self.notify(crate::i18n::t("快捷键冲突", "Shortcut conflict"), &body);
                }
            }
            Message::ShortcutClear(action) => {
                self.shortcut_recording = None;
                self.settings.shortcuts.set(action, None);
                self.apply_settings();
            }
            Message::ShortcutReset => {
                self.shortcut_recording = None;
                self.settings.shortcuts = crate::keymap::Keymap::preset();
                self.apply_settings();
            }
            Message::ToggleControlCenter => {
                if crate::trace::ptr() {
                    eprintln!("[cc] toggle -> {}", !self.cc_open);
                }
                self.cc_open = !self.cc_open;
                self.nc_open = false;
                self.spotlight_open = false;
                self.open_menu = None;
                self.submenu = None;
                self.context = None;
                self.status_menu = None;
                self.cc_expanded = None;
                self.cc_focus = None;
                self.cc_list_focus = None;
                self.cc_keyboard = false;
            }
            Message::ControlCenterFocusStep(delta) => {
                if self.cc_open {
                    // Tab 从展开列表回到卡片层，再继续走下一个目标。
                    self.cc_list_focus = None;
                    self.cc_focus_step(delta);
                }
            }
            Message::StatusMenu(panel) => {
                // 同一格再点一次 = 收起；换一格 = 换面板（位置跟着格子走）。
                if self.status_menu.as_ref().map(|state| state.panel) == Some(panel) {
                    self.status_menu = None;
                } else {
                    let cell = match panel {
                        status_menu::Panel::Wifi => crate::menubar::CellId::Wifi,
                        status_menu::Panel::Bluetooth => crate::menubar::CellId::Bluetooth,
                        status_menu::Panel::Sound => crate::menubar::CellId::Volume,
                        status_menu::Panel::Battery => crate::menubar::CellId::Battery,
                        status_menu::Panel::Ime => crate::menubar::CellId::Ime,
                        status_menu::Panel::Weather => crate::menubar::CellId::Weather,
                    };
                    let x = crate::menubar::status_cell_x(self, cell)
                        .unwrap_or(view_w() - status_menu::WIDTH - 12.0);
                    self.status_menu = Some(status_menu::State::new(panel, x));
                    self.cc_open = false;
                    self.nc_open = false;
                    self.open_menu = None;
                    self.submenu = None;
                    self.context = None;
                    self.spotlight_open = false;
                }
            }
            Message::StatusFixedPress(key) => {
                // ⌘-点固定状态格 = 起拖重排，不弹面板（和托盘图标同一套手势）。
                if self.pick_command {
                    self.status_drag = Some(StatusDrag {
                        key,
                        target: Some(key),
                    });
                    return Task::none();
                }
                return match key {
                    "ime" => self.update(Message::StatusMenu(status_menu::Panel::Ime)),
                    "weather" => self.update(Message::StatusMenu(status_menu::Panel::Weather)),
                    "battery" => self.update(Message::StatusMenu(status_menu::Panel::Battery)),
                    "capture" => self.update(Message::OpenPrivacySettings),
                    "recording" => self.update(Message::OpenRecordingSettings),
                    "sharing" => self.update(Message::ToggleControlCenter),
                    _ => Task::none(),
                };
            }
            Message::StatusMenuMsg(msg) => {
                task = self.status_menu_message(msg);
            }
            Message::OpenSettingsPane(pane) => {
                self.open_settings_pane(pane);
                self.status_menu = None;
                self.cc_open = false;
                self.nc_open = false;
            }
            Message::ToggleNotificationCenter => {
                self.nc_open = !self.nc_open;
                self.nc_focus = None;
                self.nc_keyboard = false;
                self.cc_open = false;
                self.spotlight_open = false;
                self.open_menu = None;
                self.context = None;
                self.nc_focus = None;
                self.nc_keyboard = false;
            }
            Message::NotificationFocusStep(delta) => {
                if self.nc_open {
                    self.nc_focus_step(delta);
                }
            }
            Message::ClearNotifications => {
                // 先让服务层把真实通知都关掉（通知中心清空 = macOS 的「全部清除」）
                let live: Vec<u32> = self
                    .notifications
                    .iter()
                    .filter_map(|model| model.live)
                    .collect();
                for id in live {
                    self.bridge_command(aqua_bridge::Command::CloseNotification(id));
                }
                self.notifications.clear();
                self.note_hover = None;
                self.note_drag = None;
                notification::save_history(&self.notifications);
            }
            Message::ToggleSpotlight => {
                self.spotlight_open = !self.spotlight_open;
                self.cc_open = false;
                self.open_menu = None;
                self.submenu = None;
                self.context = None;

                if self.spotlight_open {
                    // 每次打开都是一次新搜索；焦点必须在输入框里，否则打字没反应
                    self.query.clear();
                    self.spot_index = 0;
                    self.spot_keyboard = false;
                    self.pending_spotlight_focus = false;
                    // 文件可能已经变了：让上一次会话的搜索结果缓存失效
                    self.spot_epoch = self.spot_epoch.wrapping_add(1);
                    task = iced::widget::operation::focus(crate::spotlight::input_id());
                }
            }
            Message::QueryChanged(query) => {
                self.query = query;
                self.spot_index = 0;
                self.spot_keyboard = false;
            }
            Message::FocusArea(area) => return self.focus_area(area),
            Message::FocusCycle { backwards } => self.focus_cycle(backwards),
            Message::Keyboard(event) => {
                // 修饰键单独记账：Finder 的 ⌘ / ⇧ 点选要靠它。
                if let iced::keyboard::Event::ModifiersChanged(modifiers) = &event {
                    self.pick_command = modifiers.command() || modifiers.control();
                    self.pick_shift = modifiers.shift();
                    self.pick_alt = modifiers.alt();
                    // 松开 ⌘ = 确认切换（macOS 就是这个手势）。
                    if self.switcher.is_open() && !(modifiers.command() || modifiers.control()) {
                        return self.update(Message::SwitchCommit);
                    }
                }
                if let Some(message) = self.keyboard_message(&event) {
                    return self.update(message);
                }
            }
            Message::DockHover(x) => {
                self.dock_hover = x;
                self.dock_anim.hover(x);
                // 指针下面是哪一格要按这一帧的放大布局算：放大后图标变宽、
                // 整条会往两侧长，静止坐标会把边缘格子算错。
                let visual_item = x.and_then(|axis| crate::dock::item_at_visual(axis, self));
                if self.settings.dock_autohide {
                    if x.is_some() {
                        // 指针已经在 Dock 上，不再算「底边触发条」。触发条被
                        // Dock 盖住时收不到 leave，不能靠它的状态决定收不收。
                        self.dock_edge = false;
                        self.dock_reveal = true;
                    } else if !self.dock_edge && self.dock_drag.is_none() {
                        // 正在拖着 Dock 图标时不收：拖出去要看到「移除」提示
                        self.dock_reveal = false;
                    }
                }

                // 拖动重排：指针在 Dock 内部横（竖）移，目标格变了就实时换位。
                // 拖出 Dock 表面（`None`）= 进入「移除」区，松手就删掉这一项。
                if let Some(drag) = self.dock_drag.as_mut() {
                    if let Some(axis) = x {
                        drag.removing = false;
                        if (axis - drag.start_axis).abs() >= 6.0 {
                            drag.moved = true;
                        }
                        if drag.moved {
                            let target = visual_item.unwrap_or(drag.target);
                            if target != drag.target && target < self.settings.dock_apps.len() {
                                drag.target = target;
                                if let Some(from) = self
                                    .settings
                                    .dock_apps
                                    .iter()
                                    .position(|key| key == drag.key)
                                {
                                    let key = self.settings.dock_apps.remove(from);
                                    self.settings.dock_apps.insert(target, key);
                                    crate::dock::set_dock_keys(&self.settings.dock_apps);
                                }
                            }
                        }
                    } else if drag.moved {
                        drag.removing = true;
                        self.dock_bubble = None;
                        self.dock_bubble_at = None;
                    }
                }

                // 应用名气泡：只有指针在同一个图标上停够时间才露（横扫 Dock 时不闪）
                let candidate = visual_item;
                let same = match (candidate, self.dock_bubble_at) {
                    (Some(a), Some((b, _))) => a == b,
                    (None, None) => true,
                    _ => false,
                };
                if !same {
                    self.dock_bubble_at = candidate.map(|index| (index, std::time::Instant::now()));
                    self.dock_bubble = None;
                }
            }
            Message::DockEdge(inside) => {
                self.dock_edge = inside;
                if self.settings.dock_autohide {
                    self.dock_reveal = inside || self.dock_hover.is_some();
                }
            }
            Message::DockAnimTick => {
                self.dock_anim.advance(std::time::Instant::now());
                if self
                    .dock_bounce
                    .is_some_and(|(_, since)| since.elapsed() >= crate::dock::BOUNCE_DURATION)
                {
                    self.dock_bounce = None;
                }
            }
            Message::DockBubbleTick => {
                if let Some((index, since)) = self.dock_bubble_at {
                    if self.dock_bubble != Some(index)
                        && since.elapsed() >= crate::dock::BUBBLE_DELAY
                    {
                        self.dock_bubble = Some(index);
                    }
                }
            }
            Message::WindowAnimTick => {
                let now = std::time::Instant::now();
                for model in &mut self.windows {
                    model.anim.advance(now);
                    if model.anim.minimize_finished() {
                        // 动画到底：这一帧才真正收进 Dock。内容不再画，
                        // Dock 圆点/窗口列表照旧按 `minimized` 过滤。
                        model.minimized = true;
                        model.anim.settle();
                    }
                }
                let before = self.windows.len();
                self.windows.retain(|model| !model.anim.finished());
                if self.windows.len() != before
                    && self.focused != u64::MAX
                    && !self.windows.iter().any(|model| model.id == self.focused)
                {
                    self.focused = self.focus_candidate();
                }
            }
            Message::MenubarPointer(x) => {
                self.menubar_x = x;
            }
            // 鼠标按在 Dock 格子上：先只记起点。松手时位移不够才算点击，
            // 位移够了就是拖动排序，不能一按就启动应用。
            Message::DockPressStart(index) => {
                self.dock_bounce = None;
                let key = crate::dock::items()
                    .get(index)
                    .map(|item| item.key)
                    .unwrap_or("finder");
                self.dock_drag = Some(DockDrag {
                    key,
                    start_axis: self.dock_hover.unwrap_or(0.0),
                    target: index,
                    moved: false,
                    removing: false,
                });
            }
            Message::DockRelease => {
                task = self.finish_dock_drag();
            }
            Message::DockWindowFocus(id) => {
                self.dock_bubble = None;
                self.dock_bubble_at = None;
                self.dock_hover = None;
                self.dock_anim.hover(None);
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    model.minimized = false;
                    model.anim.settle();
                }
                self.close_overlays();
                self.raise(id);
            }
            Message::DockPressed(index) => {
                // 启动/唤起都要有反馈：图标弹一下（0.6s 后由 DockAnimTick 收掉）。
                self.dock_bounce = Some((index, std::time::Instant::now()));
                // Dock 点击命中排查：AQUA_TRACE_PTR=1（或 touch /tmp/aqua-trace-ptr）时打印落在哪个格子。
                // 这是保留的 opt-in 诊断，不是待办事项。
                if crate::trace::ptr() {
                    eprintln!("[dock] pressed index={index}");
                }
                // 启动台已经开着时，再点 Dock 图标应当收起它；否则会先被
                // close_overlays 关掉、再被 activate_app 打开，看起来像没反应。
                if crate::dock::items().get(index).map(|item| item.key) == Some("launchpad")
                    && self.launchpad_open
                {
                    self.launchpad_open = false;
                    self.force_quit_open = false;
                    self.launchpad_query.clear();
                    self.launchpad_page = 0;
                    self.launchpad_focus = None;
                    self.launchpad_folder = None;
                    return Task::none();
                }
                // 点 Dock = 放下手头的浮层（macOS 上也一样），然后启动或唤起
                self.close_overlays();

                if let Some(item) = crate::dock::items().get(index).copied() {
                    // 文件夹 = Dock 叠放：点一下展开内容，而不是直接跳进访达。
                    // 「打开下载文件夹」仍在叠放面板底部，用户要旧行为只多一步。
                    if item.key == "folder" {
                        self.open_dock_stack();
                        return Task::none();
                    }
                    // 该 Dock 项背后已经有真实窗口（终端会聚焦 foot 窗口等），
                    // 且没有同 key 的内置窗口：先把真实窗口叫到前台，不再凭空开内置应用。
                    let builtin_open = self.windows.iter().any(|model| model.app == item.key);
                    if !builtin_open {
                        // 只要还有窗口收在黄灯里，点 Dock 就先还原最上面那扇。
                        // 不再要求「app 已经在前台」：同一个应用还有一扇可见窗口时，
                        // 用户在 Dock 上看到的仍是这个应用，第一下就应该把黄灯里的
                        // 窗口叫出来，而不是先把可见窗口重新聚焦一遍。
                        if let Some(id) = self.minimized_real_window_for(item.key) {
                            self.focus_real_window(id);
                            return Task::none();
                        }
                        if let Some(id) = self.real_window_for(item.key) {
                            // 再点一次：如果这个 app 的真实窗口已经在前台，就把
                            // 它收回黄灯；否则先把窗口叫到前台。等价于 Windows
                            // 任务栏的「点一下还原 / 再点一下最小化」，但只作用于
                            // 真实窗口，内置 Finder 仍走 macOS 语义。
                            if self.real_window_is_front(item.key) {
                                self.niri_command(aqua_niri::Command::MinimizeWindow(id));
                            } else {
                                self.focus_real_window(id);
                            }
                            return Task::none();
                        }
                    } else {
                        // 内置窗口同一套语义：先还原最小化的，再谈置顶。
                        if let Some(id) = self
                            .windows
                            .iter()
                            .rev()
                            .find(|model| {
                                model.app == item.key && model.minimized && !model.anim.closing()
                            })
                            .map(|model| model.id)
                        {
                            if let Some(model) =
                                self.windows.iter_mut().find(|model| model.id == id)
                            {
                                model.minimized = false;
                            }
                            self.raise(id);
                            return Task::none();
                        }
                        // 内置窗口也支持「再点一次收起」。以前只有真实窗口
                        // 有 toggle，访达 / 备忘录 / 设置这些自绘窗口第二次点击
                        // 只会再 raise 一遍，看起来就是「部分应用收不回去」。
                        if let Some(id) = self
                            .windows
                            .iter()
                            .rev()
                            .find(|model| {
                                model.app == item.key && !model.minimized && !model.anim.closing()
                            })
                            .map(|model| model.id)
                            && self.focused == id
                        {
                            self.minimise_window(id);
                            return Task::none();
                        }
                    }
                    self.activate_app(item.key);
                }
            }
            Message::DockContext(index) => {
                let x = self.dock_pointer_screen_x().unwrap_or(view_w() / 2.0);
                let y = view_h() - 90.0;
                self.open_context(x, y, menu::dock_context(self, index));
            }
            Message::DockStackOpen(index) => {
                let path = self
                    .dock_stack
                    .as_ref()
                    .and_then(|stack| stack.entries.get(index))
                    .map(|entry| entry.path.clone());
                self.dock_stack = None;
                self.dock_stack_hover = None;
                if let Some(path) = path {
                    self.open_path(path);
                }
            }
            Message::DockStackBy(by) => {
                self.settings.dock_stack_by = by.key().to_string();
                let _ = crate::config::save(&self.settings);
                if let Some(stack) = &mut self.dock_stack {
                    stack.by = by;
                    let entries = crate::dock::folder_entries(by);
                    stack.total = entries.len();
                    stack.entries = entries
                        .into_iter()
                        .take(crate::dock::STACK_LIMIT)
                        .map(|(path, name, is_dir)| crate::dock::StackEntry { path, name, is_dir })
                        .collect();
                }
                self.dock_stack_hover = None;
            }
            Message::DockStackHover(index) => {
                self.dock_stack_hover = index;
            }
            Message::DockStackClose => {
                self.dock_stack = None;
                self.dock_stack_hover = None;
            }
            Message::OpenDockFolder => {
                self.dock_stack = None;
                self.dock_stack_hover = None;
                self.open_finder_at(crate::dock::folder_dir());
            }
            Message::ControlCenterToggle(which) => {
                // 屏幕镜像只有「正在 Cast」时才是有效操作：点它 = 停止共享。
                // 没有 Cast 时界面已经置灰，这里再兜一层，别翻本地假状态。
                if which == crate::control_center::Toggle::Mirroring {
                    if let Some(cast) = self.niri.casts.iter().find(|cast| cast.active) {
                        let id = cast.session_id;
                        self.niri_command(aqua_niri::Command::StopCast(id));
                    }
                    return Task::none();
                }
                self.cc.toggle(which);
                if which == crate::control_center::Toggle::Bluetooth {
                    self.cc_bluetooth_at = Some(std::time::Instant::now());
                }
                // Wi-Fi / 蓝牙 / 专注走服务层；其余状态只在桥回报后更新。
                match which {
                    crate::control_center::Toggle::Wifi => {
                        self.bridge_command(aqua_bridge::Command::ToggleWifi)
                    }
                    crate::control_center::Toggle::Bluetooth => {
                        self.bridge_command(aqua_bridge::Command::ToggleBluetooth)
                    }
                    crate::control_center::Toggle::Focus => {
                        // 免打扰是持久设置，重启后仍生效。
                        self.settings.dnd = self.cc.focus;
                        let _ = crate::config::save(&self.settings);
                        self.bridge_command(aqua_bridge::Command::SetDnd(self.cc.focus))
                    }
                    _ => {}
                }
            }
            Message::ControlCenterExpand(target) => {
                self.cc_expanded = if self.cc_expanded == target {
                    None
                } else {
                    target
                };
                self.cc_list_focus = None;
            }
            Message::ControlCenterWifi(ssid) => {
                let network = self
                    .bridge
                    .network
                    .wifi_networks
                    .iter()
                    .find(|item| item.ssid == ssid)
                    .cloned();
                let needs_password = network
                    .as_ref()
                    .map(|item| !item.saved && !item.security.is_empty())
                    .unwrap_or(false);
                if needs_password {
                    // 控制中心没有密码输入位：跳到设置→网络，选中它并展开密码框。
                    self.open_wifi_password(ssid);
                    self.cc_open = false;
                } else {
                    self.bridge_command(aqua_bridge::Command::ConnectWifi {
                        ssid,
                        password: None,
                    });
                }
            }
            Message::ControlCenterBluetooth(mac) => {
                let connected = self
                    .bridge
                    .network
                    .bluetooth_devices
                    .iter()
                    .find(|device| device.mac == mac)
                    .map(|device| device.connected)
                    .unwrap_or(false);
                self.bridge_command(if connected {
                    aqua_bridge::Command::DisconnectBluetooth(mac)
                } else {
                    aqua_bridge::Command::ConnectBluetooth(mac)
                });
            }
            Message::ControlCenterVpn(name) => {
                let connected =
                    self.bridge.network.vpn_connected && self.bridge.network.vpn_name == name;
                self.bridge_command(if connected {
                    aqua_bridge::Command::DisconnectVpn(name)
                } else {
                    aqua_bridge::Command::ConnectVpn(name)
                });
            }
            Message::ControlCenterOutput(name) => {
                self.bridge_command(aqua_bridge::Command::SetDefaultSink(name));
            }
            Message::BrightnessChanged(value) => {
                let value = value.clamp(0.0, 1.0);
                self.cc.brightness = value;
                self.bridge.note_brightness_input(value);
                self.osd = Some(osd::State::brightness(value));
                self.bridge_command(aqua_bridge::Command::SetBrightness(value));
            }
            Message::VolumeChanged(value) => {
                let value = value.clamp(0.0, 1.0);
                self.cc.volume = value;
                // 本地先生效，命令再下去；回读由 bridge::INPUT_GRACE 挡住。
                self.bridge.note_volume_input(value);
                self.osd = Some(osd::State::volume(value, self.bridge.audio.muted));
                self.bridge_command(aqua_bridge::Command::SetVolume(value));
            }
            Message::ToggleMute => {
                let muted = !self.bridge.audio.muted;
                self.bridge.note_mute_input(muted);
                self.cc.muted = muted;
                self.osd = Some(osd::State::muted(self.bridge.audio.volume));
                self.bridge_command(aqua_bridge::Command::ToggleMute);
            }
            Message::MediaPlayPause => {
                self.bridge_command(aqua_bridge::Command::MediaPlayPause);
                self.show_media_osd();
            }
            Message::MediaNext => {
                self.bridge_command(aqua_bridge::Command::MediaNext);
                self.show_media_osd();
            }
            Message::MediaPrevious => {
                self.bridge_command(aqua_bridge::Command::MediaPrevious);
                self.show_media_osd();
            }
            Message::MediaStop => {
                self.bridge_command(aqua_bridge::Command::MediaStop);
                self.bridge.media.playing = false;
                self.show_media_osd();
            }
            Message::NotificationAction(id, key) => {
                self.bridge_command(aqua_bridge::Command::InvokeNotificationAction { id, key });
                // 动作发出去后卡片就收掉；服务层随后会发新的通知快照。
                self.notifications.retain(|model| model.live != Some(id));
                self.note_hover = None;
                self.note_drag = None;
            }
            // 进程外命令：解析后回到常规消息路径，状态机只留一份。
            Message::Ipc(line) => {
                let (answer, next) = self.handle_ipc(&line);
                if answer.starts_with("err") {
                    eprintln!("[ipc] {answer}");
                }
                task = next;
            }
            Message::Job(job) => self.apply_job(job),
            Message::PollJobs => {
                while let Some(job) = crate::jobs::try_recv() {
                    self.apply_job(job);
                }
            }
            Message::IpcRequest(line, reply) => {
                // 文件选择面板 / 权限对话框的回执要等用户操作，不能走
                // 「同步处理再回话」那条路。
                if crate::chooser::is_command(&line) {
                    task = self.chooser_ipc(&line, reply);
                } else if crate::access::is_command(&line) {
                    task = self.access_ipc(&line, reply);
                } else {
                    let (answer, next) = self.handle_ipc(&line);
                    let _ = reply.send(answer);
                    task = next;
                }
            }
            Message::Bridge(event) => {
                if let aqua_bridge::Event::Notifications(items) = &event {
                    // 第一次快照只建基线：启动时历史里那几条不该补响铃。
                    let known: Vec<u32> = self
                        .notifications
                        .iter()
                        .filter_map(|model| model.live)
                        .collect();
                    let has_new = items.iter().any(|item| !known.contains(&item.id));
                    let play_sound = self.notifications_primed
                        && has_new
                        && self.settings.notification_sound
                        && !self.cc.focus;

                    // 服务层给的是「当前还挂着的通知」，本地还留着历史；
                    // 合并时按标题+正文去重，历史不能被一次快照冲掉。
                    let incoming: Vec<notification::Model> =
                        items.iter().map(notification::from_bridge).collect();
                    self.merge_notifications(incoming);
                    self.notifications_primed = true;
                    self.note_hover = None;
                    self.note_drag = None;

                    if play_sound {
                        self.bridge_command(aqua_bridge::Command::PlaySound(
                            "message-new-instant".to_string(),
                        ));
                    }
                }

                // 托盘：图标数一变，悬停下标就可能指到别人身上
                if let aqua_bridge::Event::Tray(items) = &event {
                    if items.len() != self.bridge.tray.len() {
                        self.hover_tray = None;
                    }
                }

                // polkit 请求：新请求才清空密码（同一条请求重复上报不能把用户
                // 已经打的字冲掉）
                if let aqua_bridge::Event::Polkit(prompt) = &event {
                    match prompt {
                        Some(prompt) => {
                            let same = self
                                .polkit
                                .as_ref()
                                .is_some_and(|state| state.prompt == *prompt);
                            if !same {
                                self.polkit = Some(crate::polkit::State::new(prompt.clone()));
                                self.pending_polkit_focus = true;
                                // 认证卡片来了就别让别的东西抢键盘
                                self.spotlight_open = false;
                                self.open_menu = None;
                                self.cc_open = false;
                                self.nc_open = false;
                                self.context = None;
                            }
                        }
                        None => {
                            self.polkit = None;
                            self.pending_polkit_focus = false;
                        }
                    }
                }

                // 剪贴板快照：选中项夹回范围
                if let aqua_bridge::Event::Clipboard(items) = &event {
                    self.clipboard_index = self.clipboard_index.min(items.len().saturating_sub(1));
                }

                // 系统剪贴板回话：这是 ⌘V 请求的结果，直接粘到当前文本控件。
                if let aqua_bridge::Event::ClipboardText(Some(text)) = &event {
                    self.paste_into_focused(text);
                }

                // 文件剪贴板回话：⌘V 在访达里发起的请求，结果贴进前台访达窗口。
                if let aqua_bridge::Event::ClipboardFiles(paths) = &event
                    && self.pending_file_paste
                {
                    self.pending_file_paste = false;
                    let paths: Vec<std::path::PathBuf> =
                        paths.iter().map(std::path::PathBuf::from).collect();
                    self.paste_files_from_system(paths);
                }

                // 电源命令失败：界面已经切到「正在关机/睡眠」，必须退回来，
                // 否则用户盯着一个永远不会完成的关机页，只能长按电源键。
                if let aqua_bridge::Event::PowerFailed { action, message } = &event {
                    // 睡眠前关掉的显示器要重新点亮，否则回执弹在黑的屏幕上。
                    if *action == aqua_bridge::PowerAction::Sleep {
                        self.niri_command(aqua_niri::Command::PowerOnMonitors);
                    }
                    self.session = self.power_prev;
                    // 桥是纯数据层，不知道界面语言；动作名到外壳再挑一版。
                    let action_name = if crate::i18n::english() {
                        action.label_en()
                    } else {
                        action.label()
                    };
                    self.alert(
                        crate::i18n::t_fmt(
                            "{}没有成功：{}",
                            "Couldn't {}. {}",
                            &[action_name.to_string(), message.clone()],
                        )
                        .to_string(),
                    );
                }

                // 密码错：卡片留着，把错误写在下面，等用户重输。
                // 服务层的原文是 PAM 的本地化消息（常常是西语/英语混杂），
                // 界面上统一成一句中文；原文留给日志排查。
                if let aqua_bridge::Event::PolkitFailed(message) = &event {
                    if !message.is_empty() {
                        eprintln!("[polkit] 认证失败：{message}");
                    }
                    if let Some(state) = self.polkit.as_mut() {
                        state.busy = false;
                        state.password.clear();
                        state.input_epoch = state.input_epoch.wrapping_add(1);
                        state.error = Some(
                            crate::i18n::t("密码不正确，请重试", "Incorrect password. Try again.")
                                .to_string(),
                        );
                    }
                }

                // 锁屏密码的 PAM 回执：必须由外壳消费，成功才真正解锁。
                // 删锁屏时不能把这条一并删了，否则界面会永远停在「解锁中…」。
                if let aqua_bridge::Event::Auth(ok) = event {
                    return self.update(Message::SessionAuth(ok));
                }

                // 改密码回执（第 3 节）：设置页的账户卡片必须给出明确结果，
                // 并把「已设置」状态落盘——否则下一次 OOBE 跳过判断会把
                // 用户刚设的密码又当成没有。
                if let aqua_bridge::Event::PasswordChanged(ok) = &event {
                    let ok = *ok;
                    let message = if ok {
                        crate::i18n::t("锁屏密码已更新。", "Lock password updated.").to_string()
                    } else {
                        crate::i18n::t(
                            "改密码失败：当前密码不正确，或系统拒绝了这次修改。",
                            "Couldn't change the password: wrong current password, or the system refused it.",
                        )
                        .to_string()
                    };
                    for model in self.windows.iter_mut() {
                        if let apps::Content::Settings(settings_model) = &mut model.content {
                            settings_model.pwd_busy = false;
                            settings_model.pwd_current.clear();
                            settings_model.pwd_new.clear();
                            settings_model.pwd_confirm.clear();
                            settings_model.pwd_notice = Some(message.clone());
                        }
                    }
                    if ok {
                        self.settings.account.lock_password = true;
                        // 设了密码就把被跳过关掉的自动锁屏恢复成缺省。
                        if self.settings.idle_lock == 0 {
                            self.settings.idle_lock = 300;
                        }
                        self.apply_settings();
                    }
                    return Task::none();
                }

                let volume_before = self.bridge.audio.volume;
                let muted_before = self.bridge.audio.muted;
                let brightness_before = self.bridge.brightness;
                let was_online = self.bridge.online;
                // `.desktop` 目录变了要重灌 Dock 的桌面项；其它事件不用碰，
                // 每个采样节拍都克隆一遍几百条应用没有意义。
                let apps_changed = matches!(event, aqua_bridge::Event::Apps(_));
                let app_menu_changed = matches!(event, aqua_bridge::Event::AppMenu(_));
                self.bridge.apply(event);
                self.maybe_warn_low_battery();
                if app_menu_changed {
                    // 菜单树到了：重算顶层标题与下拉项；旧菜单如果开着，
                    // `sync_menus` 会因为标题变化把它收起来。
                    self.sync_menus();
                }
                if apps_changed {
                    crate::dock::set_desktop_apps(&self.bridge.apps);
                    // Dock 的条目数可能变了：把悬停/气泡的旧下标清掉，下一帧重算。
                    self.hover_item = None;
                    self.dock_bubble = None;
                    self.dock_bubble_at = None;
                    self.refresh_real_running();
                }

                // 托盘菜单开着时，服务层每秒的新快照要原地换内容；
                // 菜单本身（位置、开合）不动，只替换 items。
                if let Some(index) = self.tray_context {
                    if self.context.is_some() {
                        if let Some(item) = self.bridge.tray.get(index) {
                            let mut items = tray_menu_items(index, &item.menu);
                            if items.is_empty() {
                                items = vec![menu::Item::disabled(
                                    crate::i18n::t(
                                        "（这个托盘项没有菜单）",
                                        "(This tray item has no menu)",
                                    ),
                                    None,
                                )];
                            }
                            if let Some(context) = self.context.as_mut() {
                                context.items = items;
                                let len = context.items.len();
                                if self.hover_item.is_some_and(|hover| hover >= len) {
                                    self.hover_item = None;
                                }
                            }
                        } else {
                            self.context = None;
                            self.tray_context = None;
                        }
                    }
                }

                // 真实值同步进控制中心。
                if self.bridge.online {
                    // 刚连上服务层：把持久化的免打扰推过去，别让服务层以为没开。
                    if !was_online {
                        self.bridge_command(aqua_bridge::Command::SetDnd(self.cc.focus));
                    }
                    self.cc.wifi = self.bridge.network.wifi;
                    // 蓝牙开关刚点过：服务层快照可能还停在旧值，3 秒内先信
                    // 本地（一旦回读和本地一致就立刻解除）。
                    let bt_fresh = self
                        .cc_bluetooth_at
                        .is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(3));
                    if bt_fresh && self.bridge.network.bluetooth != self.cc.bluetooth {
                        // 保留本地乐观值，等下一份快照
                    } else {
                        self.cc.bluetooth = self.bridge.network.bluetooth;
                        self.cc_bluetooth_at = None;
                    }
                    self.cc.wifi_ssid = self.bridge.network.ssid.clone();
                    self.cc.muted = self.bridge.audio.muted;
                    if (self.bridge.audio.volume - volume_before).abs() > f32::EPSILON
                        || self.bridge.audio.muted != muted_before
                    {
                        self.cc.volume = self.bridge.audio.volume;
                    }
                    if (self.bridge.brightness - brightness_before).abs() > f32::EPSILON {
                        self.cc.brightness = self.bridge.brightness;
                    }
                    // 媒体键走 niri 直接调 wpctl/brightnessctl，外壳只能靠桥回读
                    // 发现变化；第一次连上时不弹（否则开机会莫名闪一下）。
                    if was_online
                        && ((self.bridge.audio.volume - volume_before).abs() > 0.001
                            || self.bridge.audio.muted != muted_before)
                    {
                        self.osd = Some(osd::State::volume(
                            self.bridge.audio.volume,
                            self.bridge.audio.muted,
                        ));
                    }
                    if was_online && (self.bridge.brightness - brightness_before).abs() > 0.001 {
                        self.osd = Some(osd::State::brightness(self.bridge.brightness));
                    }
                    // 「正在播放」：有真播放器就报真歌名；没有就留空，
                    // 视图会显示「未在播放」，不再塞设计稿的假歌名。
                    if self.bridge.has_media() {
                        self.cc.media_title = self.bridge.media.title.clone();
                        self.cc.media_subtitle = self.bridge.media.subtitle();
                    } else {
                        self.cc.media_title.clear();
                        self.cc.media_subtitle.clear();
                    }
                }
            }
            Message::NotifyHover(index) => {
                self.note_hover = index;

                // 这里**不能**顺手 `note_drag = None`：横划时卡片跟着手指走、
                // 指针很快就离开卡片原来的矩形，`on_exit` 立刻把这次拖拽取消，
                // 卡片弹回原位、松手也不算划走（真机就卡在这）。
                // 取消拖拽只认松手：`Shell::input` 在左键 release 时补一条
                // `NotifyRelease`，不管指针在不在卡片上都会到。
            }
            Message::NotifyPress(index) => {
                self.note_drag = Some(NoteDrag {
                    index,
                    anchor: None,
                    dx: 0.0,
                });
            }
            Message::NotifySwipe(index, x) => {
                if let Some(drag) = self.note_drag.as_mut() {
                    if drag.index == index {
                        let anchor = *drag.anchor.get_or_insert(x);
                        drag.dx = (x - anchor)
                            .clamp(-notification::SWIPE_LIMIT, notification::SWIPE_LIMIT);
                    }
                }
            }
            // 横划的**相对**位移：和拖窗口同一套理由——按下之后合成器给的绝对
            // 坐标不可靠（真机实测：按下后通知表面收不到 motion，卡片一动不动），
            // 而 `zwp_relative_pointer_v1` 的原始增量在按压期间一直是好的。
            Message::NotifySwipeDelta(dx) => {
                if let Some(drag) = self.note_drag.as_mut() {
                    drag.dx =
                        (drag.dx + dx).clamp(-notification::SWIPE_LIMIT, notification::SWIPE_LIMIT);
                }
            }
            Message::NotifyRelease(index) => {
                // 只有「在卡片上按下过」才走到这里：点 × 的按下被子控件吃掉，
                // 不会留下 note_drag，所以不会误触发「点开应用」。
                if let Some(drag) = self.note_drag.filter(|drag| drag.index == index) {
                    self.note_drag = None;

                    if drag.dx.abs() >= notification::SWIPE_DISMISS {
                        self.dismiss_notification(index);
                    } else {
                        // 没划走就是点击：打开通知所属的应用，同时把通知收掉
                        let app = self.notifications.get(index).and_then(|model| model.app);
                        self.dismiss_notification(index);
                        if let Some(app) = app {
                            self.activate_app(app);
                        }
                    }
                }
            }
            Message::DismissNotification(index) => {
                self.dismiss_notification(index);
            }
            Message::SwitchStep { apps, backwards } => {
                if self.switcher.is_open() {
                    self.switcher.step(backwards);
                } else {
                    let entries = self.switch_entries(apps);
                    if self.switcher.begin(entries) && backwards {
                        // Shift+Tab：第一次就该落到最后一个
                        let len = self.switcher.entries.len();
                        if len > 1 {
                            self.switcher.index = Some(len - 1);
                        }
                    }
                }
            }
            Message::SwitchPick(index) => {
                if let Some(entry) = self.switcher.pick(index) {
                    self.commit_switch(entry.target);
                }
            }
            Message::SwitchCommit => {
                if let Some(entry) = self.switcher.close() {
                    self.commit_switch(entry.target);
                }
            }
            Message::SwitchCancel => self.switcher.cancel(),
            Message::FocusWindow(id) => {
                self.raise(id);
            }
            // 概览里的工作区条：niri 是唯一真相，外壳只发一条命令。
            Message::WorkspacePress(index) => {
                self.niri_command(aqua_niri::Command::FocusWorkspace(index));
            }
            Message::PointerAt(x, y) => {
                self.pointer = (x, y);
                if self.tray_drag.is_some() {
                    if let Some(index) = crate::menubar::tray_at(self, x) {
                        if let Some(drag) = &mut self.tray_drag {
                            drag.hover = index;
                        }
                    }
                }
                if self.status_drag.is_some() {
                    let target = crate::menubar::status_key_at(self, x);
                    if let Some(drag) = &mut self.status_drag
                        && target.is_some()
                    {
                        drag.target = target;
                    }
                }
            }
            Message::DesktopPointer(x, y) => {
                self.pointer = (x, y);
                if self.tray_drag.is_some() {
                    if let Some(index) = crate::menubar::tray_at(self, x) {
                        if let Some(drag) = &mut self.tray_drag {
                            drag.hover = index;
                        }
                    }
                }
                if self.status_drag.is_some() {
                    let target = crate::menubar::status_key_at(self, x);
                    if let Some(drag) = &mut self.status_drag
                        && target.is_some()
                    {
                        drag.target = target;
                    }
                }
                // 便签往文件夹上拖：挪过 4px 才算拖，单击仍是选中。
                if let Some(drag) = self.notes_folder_drag.as_mut() {
                    let (dx, dy) = (x - drag.start.0, y - drag.start.1);
                    if dx * dx + dy * dy >= 16.0 {
                        drag.moved = true;
                    }
                }
                // 启动台拖拽：超过 6px 才算「拖」，否则松手仍是点击
                if let Some(drag) = &mut self.launchpad_drag {
                    let (dx, dy) = (x - drag.origin.0, y - drag.origin.1);
                    if dx * dx + dy * dy >= 36.0 {
                        drag.moved = true;
                    }
                }
                // 桌面自由摆放：按住图标拖动时改坐标，不再起跨应用拖动。
                if let Some(drag) = self.desktop_icon_drag.as_mut() {
                    let (dx, dy) = (x - drag.start.0, y - drag.start.1);
                    if dx * dx + dy * dy >= 16.0 {
                        drag.moved = true;
                    }
                    if drag.moved {
                        // 第一次真的挪动：把当前网格快照成自由坐标。之后
                        // `position()` 才认这些坐标，图标跟着指针走。
                        self.desktop_icons
                            .start_free_place_from_grid(view_w(), view_h());
                        let (dx, dy) = (x - drag.start.0, y - drag.start.1);
                        let group = drag.group.clone();
                        for (index, (ox, oy)) in group {
                            self.desktop_icons.set_position(
                                index,
                                ox + dx,
                                oy + dy,
                                view_w(),
                                view_h(),
                            );
                        }
                    }
                } else {
                    // Finder 拖出：同一个阈值，够数就攒一条 `StartDrag` 给后端
                    self.advance_drag_out();
                }
                self.drag_to(x, y);
            }
            Message::DesktopPointerDelta(dx, dy) => {
                // 原始增量（相对指针模式）：直接按增量挪，不经过整屏坐标——
                // 那条路上指针位置是累加出来的，和合成器眼里的表面对不上。
                self.pointer = (self.pointer.0 + dx, self.pointer.1 + dy);
                if self.drag.is_some() {
                    self.apply_drag_delta(dx, dy);
                } else if self.resize.is_some() {
                    let (x, y) = self.pointer;
                    self.drag_to(x, y);
                }
                // 相对指针模式也要拖动桌面图标：按「起点 + 累计位移」摆放，
                // 和绝对坐标那条路保持同一套落点。
                if let Some(drag) = self.desktop_icon_drag.as_mut() {
                    let (x, y) = self.pointer;
                    let (dx, dy) = (x - drag.start.0, y - drag.start.1);
                    if dx * dx + dy * dy >= 16.0 {
                        drag.moved = true;
                    }
                    if drag.moved {
                        self.desktop_icons
                            .start_free_place_from_grid(view_w(), view_h());
                        let group = drag.group.clone();
                        let (dx, dy) = (x - drag.start.0, y - drag.start.1);
                        for (index, (ox, oy)) in group {
                            self.desktop_icons.set_position(
                                index,
                                ox + dx,
                                oy + dy,
                                view_w(),
                                view_h(),
                            );
                        }
                    }
                }
            }
            Message::WindowActivate(id) => {
                // 点窗口内容也算「离开菜单/浮层」；只置前，不启动拖拽。
                self.close_overlays();
                self.raise(id);
                self.resize = None;
            }
            Message::WindowPress(id) => {
                // 点窗口也等于「离开菜单/浮层」，macOS 上菜单不会粘着窗口
                self.close_overlays();
                self.raise(id);
                self.resize = None;
                if let Some(model) = self.windows.iter().find(|m| m.id == id) {
                    // 拖拽抓取锚点排查：opt-in（AQUA_TRACE_PTR=1 或 /tmp/aqua-trace-ptr）时打印。
                    if crate::trace::ptr() {
                        eprintln!(
                            "[press] id={id} pointer={:?} rect=({:.1},{:.1})",
                            self.pointer, model.x, model.y
                        );
                    }
                    self.drag = Some(Drag {
                        id,
                        origin: (model.x, model.y),
                        // 抓取点是「指针在窗口里的位置」，按下那一刻合成器用的
                        // 原点就是模型位置，所以它等于当时的表面内坐标
                        grab: (self.pointer.0 - model.x, self.pointer.1 - model.y),
                        // 表面还没动过，合成器眼下的原点 = 当前模型位置
                        base: (model.x, model.y),
                    });
                }
            }
            Message::WindowResizePress(id, edge) => {
                self.raise(id);
                self.drag = None;
                self.snap_preview = None;
                if let Some(model) = self.windows.iter().find(|m| m.id == id) {
                    self.resize = Some(ResizeDrag {
                        id,
                        edge,
                        grab: self.pointer,
                        origin: (model.x, model.y, model.w, model.h),
                    });
                }
            }
            Message::DragEnd => {
                // 托盘图标重排先收口：它不属于窗口拖拽，走自己的结果。
                self.commit_tray_drag();
                self.commit_status_drag();
                // 代理图标：候选还在 = 没挪过阈值，这次是点击，不是拖出。
                let proxy_click = if self.drag_out.is_some() {
                    self.window_proxy.take()
                } else {
                    self.window_proxy = None;
                    None
                };
                // 松手还没挪够阈值：这一次只是点选，别起拖动
                self.drag_out = None;
                if let Some((_, cwd)) = proxy_click {
                    self.reveal_finder_proxy(cwd);
                }
                self.desktop_rubber = None;
                // 访达的列宽 / 侧栏 / 收藏拖拽没有自己的 on_release：
                // 全局松手时收口，否则 is_dragging() 永远为真，整窗
                // pointer move 会一直挂着。
                for model in &mut self.windows {
                    if let crate::apps::Content::Finder(finder) = &mut model.content {
                        finder.drag_cancel();
                    }
                }
                if let Some(drag) = self.desktop_icon_drag.take() {
                    if drag.moved {
                        match self.finish_desktop_drag(&drag) {
                            DesktopDrop::Handled => {}
                            DesktopDrop::Keep => self.desktop_icons.save_layout(),
                            DesktopDrop::Rejected => self.cancel_desktop_drag(&drag),
                        }
                    }
                }
                // 访达 / 照片 / 暂存架的内部拖拽（Windows 单窗口）：松手时
                // 按指针重新命中 Dock / 窗口 / 桌面，不再「拖了没反应」。
                if let Some(drag) = self.internal_drag.take() {
                    self.drag_ghost = None;
                    self.finish_internal_drag(drag);
                }
                // 便签拖到文件夹行上松手：搬文件 + 清高亮。
                if let Some(drag) = self.notes_folder_drag.take() {
                    if drag.moved
                        && let Some(dir) = drag.over.clone()
                    {
                        let mut landed = false;
                        if let Some(model) = self.windows.iter_mut().find(|m| m.id == drag.window)
                            && let Some(board) = model.content.notes_mut()
                        {
                            board.move_current_to(&dir);
                            landed = true;
                        }
                        if landed {
                            let name = dir
                                .file_name()
                                .map(|name| name.to_string_lossy().to_string())
                                .unwrap_or_default();
                            self.notify(
                                crate::i18n::t("备忘录", "Notes"),
                                &crate::i18n::t_fmt(
                                    "已移到「{}」",
                                    "Moved to “{}”",
                                    &[name],
                                ),
                            );
                        }
                    }
                    for model in &mut self.windows {
                        if let Some(board) = model.content.notes_mut() {
                            board.drop_target = None;
                        }
                    }
                }
                if self.dock_drag.is_some() {
                    task = self.finish_dock_drag();
                }
                // 启动台拖放：松手位置换算成格子，排序 / 建文件夹 / 收进文件夹
                if let Some(drag) = self.launchpad_drag.take() {
                    if drag.moved {
                        self.launchpad_drop(drag.from);
                        // 同一次松手后面还会来一条 on_release，别再当成点击
                        self.launchpad_drop_guard = true;
                    }
                }
                let had_drag = self.drag.is_some() || self.resize.is_some();
                self.snap_preview = None;
                // 拖到屏幕边缘松手：左/右拼半屏、顶部最大化。只在该窗口
                // 真的被挪过时才吸附，否则「点一下标题栏」也会把窗口弹成半屏。
                if let Some(drag) = self.drag {
                    let moved = self
                        .windows
                        .iter()
                        .find(|model| model.id == drag.id)
                        .is_some_and(|model| (model.x, model.y) != drag.origin);
                    if moved {
                        self.snap_after_drag(drag.id);
                    }
                }
                self.drag = None;
                self.resize = None;
                // 真实窗口的拖拽也在这里收尾：松手是全局语义，不该分两套
                self.foreign.end();
                if had_drag {
                    self.remember_geometry();
                }
            }
            Message::WindowAction(id, action) => {
                // 关窗/最小化/最佳化都不是拖拽的一部分。双击标题栏会先发 WindowPress
                // 再发 Zoom，不在这儿收掉拖拽状态的话，松开前指针一动窗口就跳回旧位置。
                self.drag = None;
                self.resize = None;
                self.snap_preview = None;

                match action {
                    crate::window::Action::Close => self.close_window(id),
                    crate::window::Action::Minimize => self.minimise_window(id),
                    crate::window::Action::Fullscreen => {
                        if self.pick_alt {
                            self.zoom_window(id);
                        } else {
                            self.fullscreen_window(id);
                        }
                    }
                    crate::window::Action::Zoom => self.zoom_window(id),
                }
            }
            Message::WindowContext(id) => {
                self.close_overlays();
                self.raise(id);
                let items = vec![
                    menu::Item::action(
                        crate::i18n::t("移动窗口", "Move Window"),
                        None,
                        menu::Command::WindowMove(id),
                    ),
                    menu::Item::Separator,
                    menu::Item::action(
                        crate::i18n::t("将窗口拼贴到屏幕左半边", "Tile Window to Left of Screen"),
                        None,
                        menu::Command::WindowSnap { id, right: false },
                    ),
                    menu::Item::action(
                        crate::i18n::t("将窗口拼贴到屏幕右半边", "Tile Window to Right of Screen"),
                        None,
                        menu::Command::WindowSnap { id, right: true },
                    ),
                    menu::Item::Separator,
                    menu::Item::action(
                        crate::i18n::t("进入全屏幕", "Enter Full Screen"),
                        Some("⌃⌘F"),
                        menu::Command::WindowFullscreen(id),
                    ),
                    menu::Item::action(
                        crate::i18n::t("最小化", "Minimize"),
                        Some("⌘M"),
                        menu::Command::WindowMinimize(id),
                    ),
                ];
                self.open_context(self.pointer.0, self.pointer.1, items);
            }
            Message::WindowProxy(id) => {
                // macOS 的代理图标：点它 = 在访达里定位这扇窗代表的文件夹；
                // 拖它 = 把整个文件夹交给 `drop::DragRequest`。按下先只记候选，
                // 指针挪过阈值才真发拖动（见 `advance_drag_out`），松手没动
                // 才走点击（见 `DragEnd`）。
                let Some(cwd) = self
                    .windows
                    .iter()
                    .find(|model| model.id == id)
                    .and_then(|model| model.content.finder())
                    .map(|finder| finder.cwd.clone())
                else {
                    return task;
                };
                self.window_proxy = Some((id, cwd.clone()));
                self.begin_drag_out(Some(id), vec![cwd]);
            }
            Message::WindowSnap(id, right) => self.snap_window(id, right),
            Message::FramePress(id, x, y) => {
                // 按真实窗口的标题栏 = 置前 + 准备拖拽。
                // 置前必须走 niri：这些窗口的叠放归它管，外壳只挂框。
                if let Some(window) = self.niri.windows.iter().find(|w| w.id == id).cloned() {
                    self.foreign.begin(&window, (x, y));
                }
                if let Some(tx) = &self.niri_cmd {
                    let _ = tx.send(aqua_niri::Command::FocusWindow(id));
                }
            }
            Message::FrameDrag(id, x, y) => {
                // 位置没变就不发（拖动时 60Hz 的 motion 里大量重复）
                if let Some((nx, ny)) = self
                    .foreign
                    .track(id, x, y, (view_w(), view_h()))
                    .map(|(nx, ny)| crate::foreign::niri_position(nx, ny))
                {
                    if let Some(tx) = &self.niri_cmd {
                        let _ = tx.send(aqua_niri::Command::MoveWindow { id, x: nx, y: ny });
                    }
                }
            }
            Message::FrameAction(id, action) => {
                self.foreign.end();
                let Some(window) = self.niri.windows.iter().find(|w| w.id == id) else {
                    return task;
                };
                let command = match action {
                    crate::window::Action::Close => aqua_niri::Command::CloseWindow(id),
                    crate::window::Action::Fullscreen => {
                        // 真实窗口的全屏归 niri；先把它置前，否则全屏的是别人。
                        if let Some(tx) = &self.niri_cmd {
                            let _ = tx.send(aqua_niri::Command::FocusWindow(id));
                            let _ = tx.send(aqua_niri::Command::Action("FullscreenWindow"));
                        }
                        return task;
                    }
                    crate::window::Action::Zoom => {
                        // niri 没有"切换"动作，得先看现在是最大化还是有尺寸
                        let (_, height) = window.layout.size;
                        let work = (view_h() - crate::menubar::HEIGHT) as u32;
                        aqua_niri::Command::ZoomWindow {
                            id,
                            maximize: height + 4 < work,
                        }
                    }
                    // 黄灯：niri 没有 minimize。先只收起拖拽状态，留给下一步
                    // （要用一个专用工作区装"最小化"的窗口，niri 那边才看不见它）
                    crate::window::Action::Minimize => return task,
                };
                if let Some(tx) = &self.niri_cmd {
                    let _ = tx.send(command);
                }
            }
            Message::SelectionMove(delta) => {
                // ↑↓ 对「当前打开的那一层」生效：Spotlight 开着就走结果，菜单开着就走菜单项。
                // 两个都关着就交给 Finder 挪选中行。
                if self.focus_area == Some(FocusArea::MenuBar) {
                    if self.open_menu.is_some() {
                        self.menu_move(delta);
                    } else if delta > 0 {
                        self.open_menu = Some(self.focus_index);
                        self.menu_output = 0;
                        self.hover_item = None;
                        self.menu_anchor =
                            Some(crate::menubar::title_x(self, self.focus_index, true));
                        self.menu_move(1);
                    }
                } else if self.focus_area.is_some() {
                    // Dock / 状态区没有纵向列表：↑↓ 不挪，别把焦点吃掉。
                } else if self.cc_open {
                    if self.cc_list_focus.is_some() {
                        self.cc_list_step(delta as isize);
                    } else {
                        self.cc_focus_step(delta as isize);
                    }
                } else if self.nc_open {
                    self.nc_focus_step(delta as isize);
                } else if self.launchpad_open {
                    self.launchpad_move(delta as isize * crate::launchpad::COLUMNS as isize);
                } else if self.spotlight_open {
                    let count = self.spotlight_results().len();
                    if count > 0 {
                        let next = self.spot_index as i32 + delta;
                        self.spot_index = next.clamp(0, count as i32 - 1) as usize;
                        // 键盘挪出来的选中项才配 2px 焦点环；鼠标悬停只铺底色。
                        self.spot_keyboard = true;
                    }
                } else if self.open_menu.is_some() || self.context.is_some() {
                    self.menu_move(delta);
                } else if !self.session.asleep() {
                    if self.desktop_keyboard_active() && !self.desktop_icons.entries.is_empty() {
                        self.desktop_move(delta);
                    } else {
                        self.finder_move_selection(delta);
                    }
                }
            }
            Message::SelectionStep(delta) => {
                // ←→ 只对菜单有意义：Spotlight 是一列竖着的清单，横着没有下一项。
                if self.focus_area.is_some() {
                    task = self.focus_move(delta);
                } else if self.cc_open {
                    if self.cc_list_focus.is_some() {
                        self.cc_list_step(delta as isize);
                    } else {
                        self.cc_focus_step(delta as isize);
                    }
                } else if self.nc_open {
                    self.nc_focus_step(delta as isize);
                } else if self.launchpad_open {
                    self.launchpad_step(delta as isize);
                } else if !self.spotlight_open && self.open_menu.is_some() {
                    self.menu_step(delta);
                } else if self.desktop_keyboard_active() && !self.desktop_icons.entries.is_empty() {
                    // ←→ 跨一列（方向键的 delta 是 ±1，列距是 rows）
                    self.desktop_move(delta * crate::desktop_icons::rows(view_h()) as i32);
                } else if self.focused_kind() == apps::Kind::Finder {
                    // 图标视图挪一格；列表 / 分栏 / 画廓左键上卷、右键进目录。
                    let show_hidden = self.settings.show_hidden;
                    let id = self.focused;
                    if let Some(finder) = self
                        .windows
                        .iter_mut()
                        .find(|model| model.id == id)
                        .and_then(|model| model.content.finder_mut())
                    {
                        finder.step_horizontal(delta, show_hidden);
                    }
                }
            }
            Message::SelectionAccept => {
                if self.focus_area.is_some() {
                    task = self.focus_accept();
                } else if self.cc_open {
                    task = self.cc_accept();
                } else if self.nc_open {
                    task = self.nc_accept();
                } else if self.desktop_keyboard_active() {
                    if let Some(index) = self.desktop_icons.selected {
                        task = self.update(Message::DesktopIconOpen(index));
                    }
                } else if self.launchpad_open {
                    task = self.launchpad_accept();
                } else if self.spotlight_open {
                    self.spotlight_accept();
                } else if self.open_menu.is_some() || self.context.is_some() {
                    task = self.menu_accept();
                } else if self.focused_kind() == apps::Kind::Finder {
                    // macOS：Enter 是重命名，⌘O 才是打开。改名框出现后自动聚焦，
                    // 用户可以直接打字，回车提交。已经在改名时这次回车归输入框
                    // （`on_submit` 发 RenameCommit），不能再开一次改名把草稿冲掉。
                    let renaming = self
                        .windows
                        .iter()
                        .find(|model| model.id == self.focused)
                        .and_then(|model| model.content.finder())
                        .is_some_and(|finder| finder.renaming.is_some());
                    if !renaming {
                        task = self.update(Message::Finder(
                            self.focused,
                            crate::apps::finder::Msg::RenameStart,
                        ));
                    }
                }
            }
            Message::SelectionEdge(last) => {
                if self.focused_kind() == apps::Kind::Finder {
                    let show_hidden = self.settings.show_hidden;
                    let id = self.focused;
                    if let Some(finder) = self
                        .windows
                        .iter_mut()
                        .find(|model| model.id == id)
                        .and_then(|model| model.content.finder_mut())
                    {
                        finder.select_edge(last, show_hidden);
                    }
                }
            }
            Message::SelectionPage(delta) => {
                if self.focused_kind() == apps::Kind::Finder {
                    let show_hidden = self.settings.show_hidden;
                    let id = self.focused;
                    if let Some(finder) = self
                        .windows
                        .iter_mut()
                        .find(|model| model.id == id)
                        .and_then(|model| model.content.finder_mut())
                    {
                        finder.select_page(delta, show_hidden);
                    }
                }
            }
            Message::SpotlightPick(index) => {
                if self.spotlight_open {
                    self.spot_index = index;
                    self.spotlight_accept();
                }
            }
            Message::SpotlightReveal => {
                if self.spotlight_open {
                    if let Some(crate::spotlight::Hit::File(path)) =
                        crate::spotlight::results(self).get(self.spot_index)
                    {
                        let directory = if path.is_dir() {
                            path.clone()
                        } else {
                            path.parent().unwrap_or(path).to_path_buf()
                        };
                        self.close_overlays();
                        self.open_finder_at(directory);
                    }
                }
            }
            Message::SpotlightCopyPath => {
                if self.spotlight_open {
                    if let Some(crate::spotlight::Hit::File(path)) =
                        crate::spotlight::results(self).get(self.spot_index)
                    {
                        self.bridge_command(aqua_bridge::Command::CopyText(
                            path.to_string_lossy().to_string(),
                        ));
                    }
                }
            }
            Message::SpotlightHover(index) => {
                // 指针就是选择：停在结果上就换选中项，接着按回车打开的就是它
                if self.spotlight_open {
                    self.spot_index = index;
                    self.spot_keyboard = false;
                }
            }
            Message::SpotlightContext(index) => {
                if !self.spotlight_open {
                    return Task::none();
                }
                self.spot_index = index;
                let target = match crate::spotlight::results(self).get(index) {
                    Some(crate::spotlight::Hit::File(path)) => Some(path.clone()),
                    _ => None,
                };
                if let Some(path) = target {
                    self.spot_context = Some(path);
                    let items = vec![
                        menu::Item::action(
                            crate::i18n::t("打开", "Open"),
                            None,
                            menu::Command::SpotlightOpen,
                        ),
                        menu::Item::submenu(
                            crate::i18n::t("打开方式", "Open With"),
                            vec![
                                menu::Item::action(
                                    crate::i18n::t("文本编辑", "TextEdit"),
                                    None,
                                    menu::Command::SpotlightOpenWith("editor"),
                                ),
                                menu::Item::action(
                                    crate::i18n::t("预览", "Preview"),
                                    None,
                                    menu::Command::SpotlightOpenWith("preview"),
                                ),
                            ],
                        ),
                        menu::Item::Separator,
                        menu::Item::action(
                            crate::i18n::t("在访达中显示", "Show in Finder"),
                            None,
                            menu::Command::SpotlightRevealHere,
                        ),
                        menu::Item::action(
                            crate::i18n::t("拷贝路径", "Copy Path"),
                            None,
                            menu::Command::SpotlightCopyLocation,
                        ),
                    ];
                    self.open_context(self.pointer.0, self.pointer.1, items);
                }
            }
            Message::BackgroundPressed => {
                // 点桌面 = 焦点回桌面，否则之后的方向键 / ⌘A 还会发给上一位窗口。
                self.focused = u64::MAX;
                // 点桌面空白 = 取消图标选中；⌘ 拖框选要保留原来的选择当底。
                let base = if self.pick_command {
                    (
                        self.desktop_icons.selection.clone(),
                        self.desktop_icons.selected,
                    )
                } else {
                    (std::collections::BTreeSet::new(), None)
                };
                if !self.pick_command {
                    self.desktop_icons.clear_selection();
                }
                self.desktop_icon_drag = None;
                self.drag_out = None;
                let point = self.pointer;
                self.desktop_rubber = Some(DesktopRubber {
                    start: point,
                    current: point,
                    additive: self.pick_command,
                    base,
                });
                if self.context.is_some() {
                    self.context = None;
                    self.submenu = None;
                } else {
                    self.close_overlays();
                }
            }
            Message::DesktopRubberStart(x, y) => {
                let point = (x, y);
                if let Some(rubber) = self.desktop_rubber.as_mut() {
                    rubber.start = point;
                    rubber.current = point;
                } else {
                    self.desktop_rubber = Some(DesktopRubber {
                        start: point,
                        current: point,
                        additive: self.pick_command,
                        base: (std::collections::BTreeSet::new(), None),
                    });
                }
            }
            Message::DesktopRubberMove(x, y) => {
                // 只有按下背景之后才画选框；单窗口模式里 `mouse_area` 的
                // `on_move` 对普通悬停也会发这条消息。
                let Some(rubber) = self.desktop_rubber.as_mut() else {
                    return Task::none();
                };
                rubber.current = (x, y);
                let rect = rubber.rect();
                let additive = rubber.additive;
                let base = rubber.base.0.clone();
                if rect.2 < 3.0 && rect.3 < 3.0 {
                    return Task::none();
                }
                let mut indices = crate::desktop_icons::hits_in_rect(self, rect)
                    .into_iter()
                    .collect::<std::collections::BTreeSet<_>>();
                if additive {
                    indices.extend(base);
                }
                let primary = crate::desktop_icons::hit(self, x, y)
                    .or_else(|| indices.iter().next().copied());
                self.desktop_icons.set_selection(indices, primary);
            }
            Message::DesktopRubberEnd => {
                self.desktop_rubber = None;
            }
            Message::DesktopSelectAll => self.desktop_icons.select_all(),
            Message::DesktopSelectNone => self.desktop_icons.clear_selection(),
            Message::DesktopQuickLook => {
                if let Some(path) = self.desktop_icons.selected_path() {
                    let path = path.to_path_buf();
                    if path.is_file() {
                        self.open_preview(path);
                    }
                }
            }
            Message::DesktopToggleFreePlace => {
                if !self.desktop_icons.toggle_free_place() {
                    // 切回贴网格：清掉自由坐标，免得下次再开时旧位置复活。
                    self.desktop_icons.positions.clear();
                    self.desktop_icons.save_layout();
                }
            }
            Message::DesktopArrange => self.desktop_icons.arrange(),
            Message::DesktopRenameStart => {
                self.desktop_icons.start_rename(None);
                if self.desktop_icons.rename.is_some() {
                    return iced::widget::operation::focus(crate::desktop_icons::rename_input_id());
                }
            }
            Message::DesktopRenameChanged(draft) => self.desktop_icons.rename_draft(draft),
            Message::DesktopRenameCommit => match self.desktop_icons.commit_rename() {
                Ok(_) => {}
                Err(error) => self.alert(error),
            },
            Message::DesktopRenameCancel => self.desktop_icons.cancel_rename(),
            Message::DesktopGetInfo => {
                if let Some(path) = self
                    .desktop_icons
                    .selected_path()
                    .map(std::path::Path::to_path_buf)
                {
                    self.show_info_at(path);
                }
            }
            Message::DesktopSortBy(sort) => self.desktop_icons.set_sort(sort),
            Message::DesktopSetIconSize(size) => self.desktop_icons.set_icon_size(size),
            Message::DesktopToggleWideGap => self.desktop_icons.toggle_wide_gap(),
            Message::DesktopToggleLabelRight => self.desktop_icons.toggle_label_right(),
            Message::DesktopToggleStacks => {
                self.desktop_icons.toggle_stacks();
            }
            Message::DesktopStackBy(by) => self.desktop_icons.set_stack_by(by),
            Message::DesktopContext(x, y) => {
                self.open_context(
                    x,
                    y,
                    menu::desktop_context(
                        self.desktop_icons.free_place,
                        self.desktop_icons.stacks,
                        self.desktop_icons.stack_by,
                        self.desktop_icons.sort,
                        self.desktop_icons.icon_size,
                        self.desktop_icons.wide_gap,
                        self.desktop_icons.label_right,
                    ),
                );
            }
            // 按下图标：按修饰键改选择集，并记成拖动候选；指针挪过阈值就
            // 转成自由摆放（见 `DesktopPointer`），单击不会移动，也不改布局模式。
            //
            // 叠放卡是「一格 = 一组」：点收着的卡会整组选中并展开，
            // 点展开的卡收回一摞；拖动收着的卡带走整组（走文件拖出）。
            Message::DesktopIconSelect(index) => {
                let Some(item) = self.desktop_icons.cell_at(index) else {
                    return Task::none();
                };
                if item.stack {
                    self.focused = u64::MAX;
                    self.context = None;
                    self.desktop_icons.toggle_stack(item.key.clone());
                    let indices: BTreeSet<usize> = item.members.iter().copied().collect();
                    self.desktop_icons
                        .set_selection(indices, item.members.first().copied());
                    self.drag_out = None;
                    let paths: Vec<std::path::PathBuf> = item
                        .members
                        .iter()
                        .filter_map(|index| self.desktop_icons.entries.get(*index))
                        .map(|entry| entry.path.clone())
                        .collect();
                    if !item.expanded {
                        self.begin_drag_out(None, paths);
                    }
                    return Task::none();
                }
                let Some(index) = item.first() else {
                    return Task::none();
                };
                if self.desktop_icons.entries.get(index).is_some() {
                    self.focused = u64::MAX;
                    self.context = None;
                    if self.pick_command {
                        self.desktop_icons.toggle(index);
                    } else if self.pick_shift {
                        self.desktop_icons.select_range(index);
                    } else if !self.desktop_icons.is_selected(index) {
                        self.desktop_icons.select_only(index);
                    } else {
                        self.desktop_icons.selected = Some(index);
                    }

                    // 按下就先记成「可能要移动」。真正超过阈值时才落成自由摆放
                    // （见 `DesktopPointer`）：单击不移动，不该悄悄改布局模式。
                    let (x, y) = self
                        .desktop_icons
                        .position(index, view_w(), view_h())
                        .unwrap_or((0.0, 0.0));
                    let group = if self.desktop_icons.is_selected(index)
                        && self.desktop_icons.selection.len() > 1
                    {
                        self.desktop_icons
                            .selection
                            .iter()
                            .filter_map(|index| {
                                self.desktop_icons
                                    .position(*index, view_w(), view_h())
                                    .map(|position| (*index, position))
                            })
                            .collect()
                    } else {
                        vec![(index, (x, y))]
                    };
                    self.desktop_icon_drag = Some(DesktopIconDrag {
                        start: self.pointer,
                        moved: false,
                        group,
                        was_free: self.desktop_icons.free_place,
                        was_stacks: self.desktop_icons.stacks,
                    });
                    self.drag_out = None;
                }
            }
            Message::DesktopIconOpen(index) => {
                let Some(item) = self.desktop_icons.cell_at(index) else {
                    return Task::none();
                };
                if item.stack {
                    self.desktop_icons.toggle_stack(item.key.clone());
                    self.drag_out = None;
                    return Task::none();
                }
                if let Some(path) = item
                    .first()
                    .and_then(|index| self.desktop_icons.entries.get(index))
                    .map(|entry| entry.path.clone())
                {
                    self.drag_out = None;
                    self.open_path(path);
                }
            }
            Message::DesktopIconContext(index) => {
                let Some(item) = self.desktop_icons.cell_at(index) else {
                    return Task::none();
                };
                let all_selected = item
                    .members
                    .iter()
                    .all(|index| self.desktop_icons.is_selected(*index));
                if !all_selected {
                    let indices: BTreeSet<usize> = item.members.iter().copied().collect();
                    self.desktop_icons
                        .set_selection(indices, item.members.first().copied());
                } else if let Some(first) = item.first() {
                    self.desktop_icons.selected = Some(first);
                }
                self.drag_out = None;
                let volume = item
                    .first()
                    .and_then(|index| self.desktop_icons.entries.get(index))
                    .is_some_and(|entry| entry.kind == crate::desktop_icons::IconKind::Volume);
                let (x, y) = self.pointer;
                self.open_context(x, y, menu::desktop_icon_context(volume));
            }
            // Update 只在目录真的变了时发这一条：它本身不改状态，
            // 作用是把「桌面」标脏（`shell::dirty_of`）。
            Message::DesktopIconsRepaint => {}
            // spring-loading：谁在等就检查谁；到点就进目录（同一帧内完成，
            // 不用再发一条消息）。
            Message::SpringTick => self.spring_tick(),
            Message::Nothing => {}
            Message::OpenRecordingSettings => {
                self.set_settings_pane(settings::Pane::Battery);
                self.activate_app("settings");
            }
            Message::OpenPrivacySettings => {
                self.set_settings_pane(settings::Pane::Privacy);
                self.activate_app("settings");
            }

            // ── 应用内容 ──
            Message::Finder(id, msg) => {
                if self.focused != id {
                    self.raise(id);
                }
                task = self.finder_event(id, msg);
            }
            Message::Settings(id, msg) => {
                if self.focused != id {
                    self.raise(id);
                }
                task = self.settings_event(id, msg);
            }
            Message::Editor(id, msg) => {
                if self.focused != id {
                    self.raise(id);
                }
                task = self.editor_event(id, msg);
            }
            Message::Preview(id, msg) => {
                if self.focused != id {
                    self.raise(id);
                }
                // 标注存储失败在窗口外也要能看见。
                let mut save_error = None;
                let mut copy_text = None;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let apps::Content::Preview(preview) = &mut model.content {
                        match msg {
                            crate::apps::preview::Msg::TextAction => {}
                            crate::apps::preview::Msg::CopySelection => {
                                copy_text = preview.selection_text();
                            }
                            crate::apps::preview::Msg::Reload => preview.reload(),
                            crate::apps::preview::Msg::PrevPage => preview.turn_page(-1),
                            crate::apps::preview::Msg::NextPage => preview.turn_page(1),
                            crate::apps::preview::Msg::ToggleBookmark => preview.toggle_bookmark(),
                            crate::apps::preview::Msg::JumpBookmark(index) => {
                                preview.jump_bookmark(index)
                            }
                            crate::apps::preview::Msg::Step(delta) => {
                                if let Some(path) = preview.step(delta) {
                                    preview.load(path);
                                }
                            }
                            crate::apps::preview::Msg::ToggleAnnotate => preview.toggle_annotate(),
                            crate::apps::preview::Msg::AnnotTool(tool) => preview.set_tool(tool),
                            crate::apps::preview::Msg::AnnotUndo => preview.undo_mark(),
                            crate::apps::preview::Msg::AnnotClear => preview.clear_marks(),
                            crate::apps::preview::Msg::AnnotSave => {
                                if let Err(error) = preview.save_annotated() {
                                    save_error = Some(error);
                                }
                            }
                            crate::apps::preview::Msg::Rotate(clockwise) => {
                                if let Err(error) = preview.rotate(clockwise) {
                                    save_error = Some(error);
                                }
                            }
                            crate::apps::preview::Msg::ToggleCrop => {
                                // 裁剪借标注画布选区域：没进标注模式就一起进去。
                                if !preview.annotate {
                                    preview.toggle_annotate();
                                }
                                preview.crop = !preview.crop;
                                if preview.crop {
                                    preview.annot_status = Some(
                                        crate::i18n::t("拖出要保留的区域", "Drag the area to keep")
                                            .to_string(),
                                    );
                                }
                            }
                            crate::apps::preview::Msg::Export(jpeg) => {
                                if let Err(error) = preview.export(jpeg) {
                                    save_error = Some(error);
                                }
                            }
                            crate::apps::preview::Msg::ToggleThumbs => {
                                preview.thumbs = !preview.thumbs;
                            }
                            crate::apps::preview::Msg::JumpPage(index) => {
                                preview.show_page(index);
                            }
                            crate::apps::preview::Msg::Hover(x, y) => {
                                if preview.annotate {
                                    let point = preview.norm_from_local(x, y);
                                    preview.hover = Some(point);
                                    if let Some(drag) = &mut preview.drag {
                                        drag.current = point;
                                    }
                                }
                            }
                            crate::apps::preview::Msg::Begin => {
                                if preview.annotate && preview.drag.is_none() {
                                    let start = preview.hover.unwrap_or((0.5, 0.5));
                                    preview.drag = Some(crate::apps::screenshot::Drag {
                                        tool: preview.tool,
                                        start,
                                        current: start,
                                    });
                                }
                            }
                            crate::apps::preview::Msg::DragStart(x, y) => {
                                if preview.annotate {
                                    preview.drag = Some(crate::apps::screenshot::Drag {
                                        tool: preview.tool,
                                        start: (x, y),
                                        current: (x, y),
                                    });
                                }
                            }
                            crate::apps::preview::Msg::DragMove(x, y) => {
                                if let Some(drag) = &mut preview.drag {
                                    drag.current = (x, y);
                                }
                            }
                            crate::apps::preview::Msg::DragMoveLocal(x, y) => {
                                let point = preview.norm_from_local(x, y);
                                preview.hover = Some(point);
                                if let Some(drag) = &mut preview.drag {
                                    drag.current = point;
                                }
                            }
                            crate::apps::preview::Msg::DragEnd => {
                                if let Some(drag) = preview.drag.take() {
                                    if preview.crop {
                                        if let Err(error) =
                                            preview.crop_to(drag.start, drag.current)
                                        {
                                            save_error = Some(error);
                                        }
                                    } else {
                                        preview.push_mark(drag.start, drag.current, drag.tool);
                                    }
                                }
                            }
                            crate::apps::preview::Msg::ToggleText => preview.toggle_text_mode(),
                            crate::apps::preview::Msg::TextPress(x, y) => {
                                preview.select_at((x, y), false)
                            }
                            crate::apps::preview::Msg::TextDrag(x, y) => {
                                preview.select_at((x, y), true)
                            }
                            crate::apps::preview::Msg::TextRelease => {}
                            crate::apps::preview::Msg::SearchChanged(query) => {
                                preview.set_search(query)
                            }
                            crate::apps::preview::Msg::FindNext => preview.find_next(1),
                            crate::apps::preview::Msg::FindPrev => preview.find_next(-1),
                            crate::apps::preview::Msg::SelectAllText => preview.select_all_text(),
                        }
                    }
                }
                if let Some(text) = copy_text {
                    return iced::clipboard::write(text).discard();
                }
                if let Some(error) = save_error {
                    self.notify(
                        crate::i18n::t("预览操作没有完成", "The preview action didn't finish"),
                        &error,
                    );
                }
            }
            Message::Screenshot(id, msg) => {
                if self.focused != id {
                    self.raise(id);
                }
                // 存储失败要在窗口外也能看见：关闭工作台后 footer 就没了，
                // 所以顺手往通知栈顶放一条（失败别只写日志）。
                let mut save_error = None;
                // 截屏是阻塞的（要等 slurp 选完区域），不能握着窗口的可变借用来做，
                // 先记下来，出了借用再执行。
                let mut capture_now = None;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let apps::Content::Screenshot(shot) = &mut model.content {
                        match msg {
                            crate::apps::screenshot::Msg::Capture(region) => {
                                capture_now = Some(region);
                            }
                            crate::apps::screenshot::Msg::CaptureDelay(seconds, region) => {
                                shot.start_countdown(seconds, region);
                            }
                            crate::apps::screenshot::Msg::CancelDelay => shot.cancel_countdown(),
                            crate::apps::screenshot::Msg::ToggleHistory => {
                                shot.show_history = !shot.show_history;
                            }
                            crate::apps::screenshot::Msg::OpenHistory(index) => {
                                if let Some(path) = shot.history.get(index).cloned() {
                                    shot.load(path);
                                }
                            }
                            crate::apps::screenshot::Msg::ToggleSaveFormat => {
                                shot.save_jpeg = !shot.save_jpeg;
                                shot.status = Some(if shot.save_jpeg {
                                    crate::i18n::t("存储格式：JPEG", "Save format: JPEG")
                                        .to_string()
                                } else {
                                    crate::i18n::t("存储格式：PNG", "Save format: PNG").to_string()
                                });
                            }
                            crate::apps::screenshot::Msg::Tool(tool) => shot.tool = tool,
                            crate::apps::screenshot::Msg::Undo => {
                                if shot.marks.pop().is_some() {
                                    shot.status = Some(
                                        crate::i18n::t("已撤销上一条标注", "Undid the last mark")
                                            .to_string(),
                                    );
                                }
                            }
                            crate::apps::screenshot::Msg::Clear => {
                                shot.marks.clear();
                                shot.drag = None;
                                shot.status = Some(
                                    crate::i18n::t("已清空标注", "Cleared all marks").to_string(),
                                );
                            }
                            crate::apps::screenshot::Msg::Copy => {
                                shot.copy_to_clipboard();
                            }
                            crate::apps::screenshot::Msg::Save => {
                                if let Err(error) = shot.save_annotated() {
                                    save_error = Some(error);
                                }
                            }
                            crate::apps::screenshot::Msg::Hover(x, y) => {
                                let point = shot.norm_from_local(x, y);
                                shot.hover = Some(point);
                                if let Some(drag) = &mut shot.drag {
                                    drag.current = point;
                                }
                            }
                            crate::apps::screenshot::Msg::Begin => {
                                let start = shot.hover.unwrap_or((0.5, 0.5));
                                shot.drag = Some(crate::apps::screenshot::Drag {
                                    tool: shot.tool,
                                    start,
                                    current: start,
                                });
                            }
                            crate::apps::screenshot::Msg::DragMoveLocal(x, y) => {
                                let point = shot.norm_from_local(x, y);
                                if let Some(drag) = &mut shot.drag {
                                    drag.current = point;
                                }
                            }
                            crate::apps::screenshot::Msg::DragStart(x, y) => {
                                shot.drag = Some(crate::apps::screenshot::Drag {
                                    tool: shot.tool,
                                    start: (x, y),
                                    current: (x, y),
                                });
                            }
                            crate::apps::screenshot::Msg::DragMove(x, y) => {
                                if let Some(drag) = &mut shot.drag {
                                    drag.current = (x, y);
                                }
                            }
                            crate::apps::screenshot::Msg::DragEnd => {
                                if let Some(drag) = shot.drag.take() {
                                    shot.push_mark(drag.start, drag.current, drag.tool);
                                }
                            }
                        }
                    }
                }
                if let Some(error) = save_error {
                    self.notify(
                        crate::i18n::t("截图没有保存", "Screenshot not saved"),
                        &error,
                    );
                }
                if let Some(region) = capture_now {
                    self.capture_screenshot(id, region);
                }
            }
            Message::Calc(id, msg) => {
                if self.focused != id {
                    self.raise(id);
                }
                let mut refresh_rates = false;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let apps::Content::Calculator(calc) = &mut model.content {
                        match msg {
                            crate::apps::calculator::Msg::Press(key) => calc.key(key),
                            crate::apps::calculator::Msg::ToggleAngle => calc.toggle_angle(),
                            crate::apps::calculator::Msg::ToggleHistory => calc.toggle_history(),
                            crate::apps::calculator::Msg::ClearHistory => calc.clear_history(),
                            crate::apps::calculator::Msg::ToggleConvert => calc.toggle_convert(),
                            crate::apps::calculator::Msg::SetConvertKind(kind) => {
                                calc.set_convert_kind(kind)
                            }
                            crate::apps::calculator::Msg::CycleFrom(delta) => {
                                calc.cycle_convert_unit(true, delta)
                            }
                            crate::apps::calculator::Msg::CycleTo(delta) => {
                                calc.cycle_convert_unit(false, delta)
                            }
                            crate::apps::calculator::Msg::ConvertInput(text) => {
                                calc.set_convert_input(text)
                            }
                            crate::apps::calculator::Msg::ToggleBase => calc.toggle_base(),
                            crate::apps::calculator::Msg::SetBase(base) => calc.set_base(base),
                            crate::apps::calculator::Msg::BaseInput(text) => {
                                calc.set_base_input(text)
                            }
                            crate::apps::calculator::Msg::ToggleCurrency => calc.toggle_currency(),
                            crate::apps::calculator::Msg::CycleCurrencyFrom(delta) => {
                                calc.cycle_currency(true, delta)
                            }
                            crate::apps::calculator::Msg::CycleCurrencyTo(delta) => {
                                calc.cycle_currency(false, delta)
                            }
                            crate::apps::calculator::Msg::CurrencyInput(text) => {
                                calc.set_currency_input(text)
                            }
                            crate::apps::calculator::Msg::RememberConversion => {
                                calc.remember_conversion()
                            }
                            crate::apps::calculator::Msg::RememberCurrency => {
                                calc.remember_currency()
                            }
                            crate::apps::calculator::Msg::RefreshRates => {
                                refresh_rates = true;
                                calc.begin_rate_refresh();
                            }
                            crate::apps::calculator::Msg::ShowKeys => calc.show_keys(),
                            crate::apps::calculator::Msg::AddCustomUnit => calc.add_custom_unit(),
                            crate::apps::calculator::Msg::CustomNameChanged(text) => {
                                calc.set_custom_name(text)
                            }
                            crate::apps::calculator::Msg::CustomFactorChanged(text) => {
                                calc.set_custom_factor(text)
                            }
                            crate::apps::calculator::Msg::RemoveCustomUnit(index) => {
                                calc.remove_custom_unit(index)
                            }
                            crate::apps::calculator::Msg::ToggleDate => calc.toggle_date(),
                            crate::apps::calculator::Msg::DateFrom(text) => {
                                calc.set_date_from(text)
                            }
                            crate::apps::calculator::Msg::DateTo(text) => calc.set_date_to(text),
                            crate::apps::calculator::Msg::DateDays(text) => {
                                calc.set_date_days(text)
                            }
                            crate::apps::calculator::Msg::SetBitOp(op) => calc.set_bit_op(op),
                            crate::apps::calculator::Msg::BitOperand(text) => {
                                calc.set_bit_operand(text)
                            }
                            crate::apps::calculator::Msg::ApplyBitOp => calc.apply_bit_op(),
                            crate::apps::calculator::Msg::CycleWord => calc.cycle_word(),
                            crate::apps::calculator::Msg::ToggleSigned => calc.toggle_signed(),
                        }
                    }
                }
                if refresh_rates
                    && !crate::jobs::spawn_rates_fetch(crate::apps::calculator::RATES_URL)
                {
                    if let Some(model) = self.windows.iter_mut().find(|model| model.id == id)
                        && let apps::Content::Calculator(calc) = &mut model.content
                    {
                        calc.rate_refresh_unavailable();
                    }
                }
            }
            Message::Notes(id, msg) => {
                if self.focused != id {
                    self.raise(id);
                }
                self.notes_event(id, msg);
            }
            Message::Emoji(id, msg) => {
                if self.focused != id {
                    self.raise(id);
                }
                self.emoji_event(id, msg);
            }
            Message::Shelf(id, msg) => {
                if self.focused != id {
                    self.raise(id);
                }
                // 列表的唯一真相是 `app.bridge.shelf`；这里只改本地选中项与状态行。
                let entries = self.bridge.shelf.clone();
                let mut status: Option<(String, bool)> = None;
                let mut reveal: Option<std::path::PathBuf> = None;
                // 按下卡片就记一个拖出候选：挪过阈值才真起拖（同 Finder）
                let mut drag_path: Option<std::path::PathBuf> = None;
                let count = entries.len();

                match msg {
                    crate::apps::shelf::Msg::Select(index) => {
                        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id)
                            && let apps::Content::Shelf(shelf) = &mut model.content
                        {
                            shelf.selected = (index < count).then_some(index);
                        }
                        drag_path = entries
                            .get(index)
                            .filter(|entry| !entry.path.is_empty())
                            .map(|entry| std::path::PathBuf::from(&entry.path));
                    }
                    crate::apps::shelf::Msg::CopyOne(index) => {
                        if let Some(entry) = entries.get(index) {
                            self.bridge_command(aqua_bridge::Command::CopyShelfItem(
                                entry.id.clone(),
                            ));
                            status = Some((
                                crate::i18n::t_fmt(
                                    "已拷贝「{}」到剪贴板",
                                    "Copied “{}” to the clipboard",
                                    &[entry.name.clone()],
                                ),
                                false,
                            ));
                        }
                    }
                    crate::apps::shelf::Msg::Remove(index) => {
                        if let Some(entry) = entries.get(index) {
                            self.bridge_command(aqua_bridge::Command::RemoveShelfItem(
                                entry.id.clone(),
                            ));
                            status = Some((
                                crate::i18n::t_fmt(
                                    "「{}」已移出暂存架",
                                    "Removed “{}” from the shelf",
                                    &[entry.name.clone()],
                                ),
                                false,
                            ));
                        }
                    }
                    crate::apps::shelf::Msg::CopyAll => {
                        self.bridge_command(aqua_bridge::Command::CopyShelfAll);
                        status = Some((
                            crate::i18n::t_fmt(
                                "已拷贝 {} 个项目到剪贴板",
                                "Copied {} items to the clipboard",
                                &[count.to_string()],
                            ),
                            false,
                        ));
                    }
                    crate::apps::shelf::Msg::Clear => {
                        self.bridge_command(aqua_bridge::Command::ClearShelf);
                        status = Some((
                            crate::i18n::t("暂存架已清空", "The shelf is now empty").to_string(),
                            false,
                        ));
                    }
                    crate::apps::shelf::Msg::Reveal(index) => {
                        if let Some(entry) = entries.get(index) {
                            let path = std::path::PathBuf::from(&entry.path);
                            reveal = Some(
                                path.parent()
                                    .map(|parent| parent.to_path_buf())
                                    .unwrap_or(path),
                            );
                        }
                    }
                    crate::apps::shelf::Msg::CycleSort => {
                        if let Some(shelf) = self
                            .windows
                            .iter_mut()
                            .find(|model| model.id == id)
                            .and_then(|model| match &mut model.content {
                                apps::Content::Shelf(shelf) => Some(shelf),
                                _ => None,
                            })
                        {
                            shelf.sort = shelf.sort.next();
                        }
                    }
                    crate::apps::shelf::Msg::ToggleDescending => {
                        if let Some(shelf) = self
                            .windows
                            .iter_mut()
                            .find(|model| model.id == id)
                            .and_then(|model| match &mut model.content {
                                apps::Content::Shelf(shelf) => Some(shelf),
                                _ => None,
                            })
                        {
                            shelf.descending = !shelf.descending;
                        }
                    }
                    crate::apps::shelf::Msg::ToggleGroup => {
                        if let Some(shelf) = self
                            .windows
                            .iter_mut()
                            .find(|model| model.id == id)
                            .and_then(|model| match &mut model.content {
                                apps::Content::Shelf(shelf) => Some(shelf),
                                _ => None,
                            })
                        {
                            shelf.group = !shelf.group;
                        }
                    }
                    crate::apps::shelf::Msg::Preview(index) => {
                        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id)
                            && let apps::Content::Shelf(shelf) = &mut model.content
                        {
                            shelf.preview = (index < count).then_some(index);
                        }
                    }
                    crate::apps::shelf::Msg::ClosePreview => {
                        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id)
                            && let apps::Content::Shelf(shelf) = &mut model.content
                        {
                            shelf.preview = None;
                        }
                    }
                    crate::apps::shelf::Msg::BeginRename(index) => {
                        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id)
                            && let apps::Content::Shelf(shelf) = &mut model.content
                        {
                            shelf.renaming =
                                entries.get(index).map(|entry| (index, entry.name.clone()));
                            shelf.preview = None;
                        }
                    }
                    crate::apps::shelf::Msg::RenameInput(text) => {
                        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id)
                            && let apps::Content::Shelf(shelf) = &mut model.content
                            && let Some((_, draft)) = &mut shelf.renaming
                        {
                            *draft = text;
                        }
                    }
                    crate::apps::shelf::Msg::RenameCancel => {
                        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id)
                            && let apps::Content::Shelf(shelf) = &mut model.content
                        {
                            shelf.renaming = None;
                        }
                    }
                    crate::apps::shelf::Msg::RenameCommit => {
                        // 暂存架存的是真实路径：改名就是改磁盘上的文件名，
                        // 然后让服务层把旧条目换成新路径（不然刷新会把条目丢掉）。
                        let mut renamed: Option<(String, std::path::PathBuf)> = None;
                        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id)
                            && let apps::Content::Shelf(shelf) = &mut model.content
                            && let Some((index, draft)) = shelf.renaming.clone()
                        {
                            let draft = draft.trim().to_string();
                            if draft.is_empty() {
                                shelf.status = Some((
                                    crate::i18n::t("名字不能为空", "The name can't be empty")
                                        .to_string(),
                                    true,
                                ));
                            } else if let Some(entry) = entries.get(index) {
                                let old = std::path::PathBuf::from(&entry.path);
                                let new = old.with_file_name(&draft);
                                if new == old {
                                    shelf.renaming = None;
                                } else if new.exists() {
                                    shelf.status = Some((
                                        crate::i18n::t_fmt(
                                            "「{}」已经存在",
                                            "“{}” already exists",
                                            &[draft.clone()],
                                        ),
                                        true,
                                    ));
                                } else {
                                    match std::fs::rename(&old, &new) {
                                        Ok(()) => {
                                            shelf.renaming = None;
                                            shelf.status = Some((
                                                crate::i18n::t_fmt(
                                                    "已改名为「{}」",
                                                    "Renamed to “{}”",
                                                    &[draft.clone()],
                                                ),
                                                false,
                                            ));
                                            renamed = Some((entry.id.clone(), new));
                                        }
                                        Err(error) => {
                                            shelf.status = Some((
                                                crate::i18n::t_fmt(
                                                    "改名失败：{}",
                                                    "Rename failed: {}",
                                                    &[error.to_string()],
                                                ),
                                                true,
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                        if let Some((old_id, new_path)) = renamed {
                            self.bridge_command(aqua_bridge::Command::RemoveShelfItem(old_id));
                            self.bridge_command(aqua_bridge::Command::AddToShelf(vec![
                                new_path.to_string_lossy().to_string(),
                            ]));
                        }
                    }
                }

                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id)
                    && let apps::Content::Shelf(shelf) = &mut model.content
                {
                    if let Some((text, error)) = status {
                        shelf.status = Some((text, error));
                    }
                    // 移除 / 清空之后，选中项要夹回当前范围。
                    shelf.selected = shelf.selected.filter(|index| *index < count);
                }

                if let Some(path) = reveal {
                    self.open_finder_at(path);
                }
                if let Some(path) = drag_path {
                    // 拖出暂存架：落到访达 / 桌面 / 其他应用，走同一套 DragOut
                    self.begin_drag_out(Some(id), vec![path]);
                }
            }
            Message::Calendar(id, msg) => {
                if self.focused != id {
                    self.raise(id);
                }
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let apps::Content::Calendar(calendar) = &mut model.content {
                        // 文件面板的消息先给面板，其余照旧进 apply
                        if !calendar.sheet_message(&msg) {
                            calendar.apply(msg);
                        }
                    }
                }
            }

            Message::Photos(id, msg) => {
                if self.focused != id {
                    self.raise(id);
                }
                let mut open = None;
                // 照片网格里按下就记一个拖出候选：挪过阈值才真起拖（同 Finder）
                let mut drag_path: Option<std::path::PathBuf> = None;
                // 相册行右键的目标：借不到 `&mut self` 开菜单，先带出来
                let mut album_menu: Option<std::path::PathBuf> = None;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let apps::Content::Photos(photos) = &mut model.content {
                        match msg {
                            crate::apps::photos::Msg::Select(index) => {
                                photos.selected = Some(index);
                                drag_path = photos.images.get(index).cloned();
                            }
                            crate::apps::photos::Msg::Refresh => photos.reload(),
                            crate::apps::photos::Msg::GridScrolled(offset, viewport) => {
                                // P0-3：只记滚动状态，下一帧据此决定解码哪几行。
                                photos.grid_scroll = offset;
                                photos.grid_viewport = viewport;
                            }
                            crate::apps::photos::Msg::OpenAlbum(album) => photos.open_album(album),
                            crate::apps::photos::Msg::Open(path) => open = Some(path),
                            crate::apps::photos::Msg::Rotate(clockwise) => {
                                photos.rotate_selected(clockwise);
                            }
                            crate::apps::photos::Msg::RestoreOriginal => {
                                photos.restore_selected();
                            }
                            crate::apps::photos::Msg::TrashSelected => {
                                photos.trash_selected();
                            }
                            crate::apps::photos::Msg::ImportClipboard => {
                                photos.import_clipboard();
                            }
                            crate::apps::photos::Msg::BeginCrop => photos.begin_crop(),
                            crate::apps::photos::Msg::CancelCrop => photos.cancel_crop(),
                            crate::apps::photos::Msg::CropHover(x, y) => {
                                photos.crop_hover(x, y);
                            }
                            crate::apps::photos::Msg::CropPress => photos.crop_press(),
                            crate::apps::photos::Msg::CropRelease => photos.crop_release(),
                            crate::apps::photos::Msg::CropApply => {
                                photos.apply_crop();
                            }
                            crate::apps::photos::Msg::BeginAdjust => photos.begin_adjust(),
                            crate::apps::photos::Msg::CancelAdjust => photos.cancel_adjust(),
                            crate::apps::photos::Msg::AdjustChanged(channel, value) => {
                                photos.adjust_changed(channel, value);
                            }
                            crate::apps::photos::Msg::AdjustFilter(filter) => {
                                photos.set_adjust_filter(filter);
                            }
                            crate::apps::photos::Msg::ResetAdjust => photos.reset_adjust(),
                            crate::apps::photos::Msg::AdjustApply => {
                                photos.apply_adjust();
                            }
                            crate::apps::photos::Msg::ImportFromFile => {
                                photos.open_import_sheet();
                            }
                            crate::apps::photos::Msg::Sheet(sheet_msg) => {
                                photos.sheet_message(sheet_msg);
                            }
                            crate::apps::photos::Msg::NewAlbum => photos.new_album(),
                            crate::apps::photos::Msg::RenameAlbum(album) => {
                                photos.rename_album(album);
                            }
                            crate::apps::photos::Msg::DeleteAlbum(album) => {
                                photos.delete_album(album);
                            }
                            crate::apps::photos::Msg::AlbumNameChanged(name) => {
                                if let Some(dialog) = photos.album_dialog.as_mut() {
                                    dialog.name = name;
                                }
                            }
                            crate::apps::photos::Msg::AlbumSave => {
                                photos.album_save();
                            }
                            crate::apps::photos::Msg::AlbumCancel => photos.album_cancel(),
                            crate::apps::photos::Msg::SetFilter(filter) => {
                                photos.set_filter(filter)
                            }
                            crate::apps::photos::Msg::ToggleFavorite => {
                                photos.toggle_favorite();
                            }
                            crate::apps::photos::Msg::ToggleHidden => {
                                photos.toggle_hidden();
                            }
                            crate::apps::photos::Msg::BeginSlideshow => photos.begin_slideshow(),
                            crate::apps::photos::Msg::SlideshowStep(delta) => {
                                photos.slideshow_step(delta)
                            }
                            crate::apps::photos::Msg::EndSlideshow => photos.slideshow = false,
                            crate::apps::photos::Msg::SlideshowInterval => {
                                photos.cycle_slideshow_interval()
                            }
                            crate::apps::photos::Msg::SlideshowHover(hover) => {
                                photos.set_slideshow_hover(hover)
                            }
                            crate::apps::photos::Msg::AlbumDropHover(album) => {
                                // 只有真的在拖才记落点：普通悬停不该改变松手去向
                                if self.drop_hover {
                                    photos.set_drop_album(album);
                                }
                            }
                            crate::apps::photos::Msg::AlbumContext(album) => {
                                album_menu = photos.album_context_target(album.as_deref());
                            }
                            crate::apps::photos::Msg::SaveCopy => {
                                photos.save_copy();
                            }
                        }
                    }
                }
                if let Some(path) = open {
                    self.open_path(path);
                }
                if let Some(path) = drag_path {
                    self.begin_drag_out(Some(id), vec![path]);
                }
                if let Some(album) = album_menu {
                    self.open_photos_album_menu(id, album);
                }
            }

            Message::ConfirmAccept => {
                if let Some(confirm) = self.confirm.take() {
                    match confirm.action {
                        ConfirmAction::EmptyTrash => {
                            let mut trash = finder::Model::new(crate::config::trash_dir());
                            if trash.empty_trash() {
                                self.alert(
                                    crate::i18n::t("废纸篓已清倒。", "The Trash has been emptied.")
                                        .to_string(),
                                );
                            }
                        }
                        ConfirmAction::QuitAll(key) => {
                            // 「全部存储」：有路径的直接写盘，没路径的取消退出并把
                            // 那扇窗推到前面走「存储为」，不静默丢内容。
                            if self.save_all_documents(key) {
                                self.quit_now(key);
                            }
                        }
                        ConfirmAction::OverwriteEditor { window, path } => {
                            self.editor_save_to(window, path);
                        }
                        ConfirmAction::PreviewUnsaved { window } => {
                            // 「导出」= 把当前缓存图（含标注）另存到原文件旁边，再关窗
                            let exported = self
                                .windows
                                .iter_mut()
                                .find(|model| model.id == window)
                                .and_then(|model| model.content.preview_mut())
                                .map(|preview| preview.export(false));
                            match exported {
                                Some(Ok(path)) => {
                                    let name = path
                                        .file_name()
                                        .map(|name| name.to_string_lossy().to_string())
                                        .unwrap_or_else(|| path.display().to_string());
                                    self.alert(crate::i18n::t_fmt(
                                        "已导出：{}",
                                        "Exported: {}",
                                        &[name],
                                    ));
                                    self.close_window_now(window);
                                }
                                // 导出失败就不关窗：内容还在，用户能再试一次
                                Some(Err(error)) => self.alert(error),
                                None => self.close_window_now(window),
                            }
                        }
                        ConfirmAction::CalendarDraft { window } => {
                            // 「存储」：走日历自己的 SaveEvent；校验没过就留在窗口里
                            let mut saved = false;
                            if let Some(model) = self.windows.iter_mut().find(|model| model.id == window)
                                && let Some(calendar) = model.content.calendar_mut()
                            {
                                calendar.apply(crate::apps::calendar::Msg::SaveEvent);
                                saved = !calendar.editing;
                            }
                            if saved {
                                self.close_window_now(window);
                            }
                        }
                        ConfirmAction::ResetSettings => {
                            self.settings = crate::config::Settings::default();
                            self.set_language(self.settings.language);
                            self.apply_settings();
                            self.save_settings();
                        }
                    }
                }
            }
            Message::ConfirmDiscard => {
                if let Some(confirm) = self.confirm.take() {
                    match confirm.action {
                        // 「全部放弃」：不改盘，直接退出。
                        ConfirmAction::QuitAll(key) => self.quit_now(key),
                        // 预览「丢弃」：不要缓存图，直接关窗；原文件从来没动过
                        ConfirmAction::PreviewUnsaved { window } => self.close_window_now(window),
                        // 日历「放弃」：清掉表单，再关窗
                        ConfirmAction::CalendarDraft { window } => {
                            if let Some(model) = self.windows.iter_mut().find(|model| model.id == window)
                                && let Some(calendar) = model.content.calendar_mut()
                            {
                                calendar.discard_draft();
                            }
                            self.close_window_now(window);
                        }
                        // 其他场景没有「放弃」这一档；按取消处理，绝不误删。
                        _ => {}
                    }
                }
            }
            Message::ConfirmCancel => {
                self.confirm = None;
            }
            Message::PrintSelect(name) => {
                if let Some(sheet) = self.print.as_mut() {
                    sheet.selected = Some(name);
                    sheet.error = None;
                }
            }
            Message::PrintCopies(delta) => {
                if let Some(sheet) = self.print.as_mut() {
                    sheet.add_copies(delta);
                }
            }
            Message::PrintSubmit => self.submit_print(),
            Message::PrintCancel => self.close_print(),
            Message::PrintPageRanges(value) => {
                if let Some(sheet) = self.print.as_mut() {
                    sheet.options.page_ranges = value;
                    sheet.error = None;
                }
            }
            Message::PrintDuplex(duplex) => {
                if let Some(sheet) = self.print.as_mut() {
                    sheet.options.duplex = duplex;
                }
            }
            Message::PrintMedia(media) => {
                if let Some(sheet) = self.print.as_mut() {
                    sheet.options.media = media;
                }
            }
            Message::PrintLandscape(on) => {
                if let Some(sheet) = self.print.as_mut() {
                    sheet.options.landscape = on;
                }
            }
            Message::ScanRefresh => {
                if let Some(scan) = self.settings_scan_mut() {
                    scan.refresh_devices();
                }
            }
            Message::ScanSelect(name) => {
                if let Some(scan) = self.settings_scan_mut() {
                    scan.options.device = name;
                    scan.error = None;
                }
            }
            Message::ScanMode(mode) => {
                if let Some(scan) = self.settings_scan_mut() {
                    scan.options.mode = crate::scan::ScanMode::parse(&mode);
                }
            }
            Message::ScanResolution(value) => {
                if let (Ok(resolution), Some(scan)) =
                    (value.parse::<u32>(), self.settings_scan_mut())
                {
                    scan.options.resolution = resolution;
                }
            }
            Message::ScanSource(source) => {
                if let Some(scan) = self.settings_scan_mut() {
                    scan.options.source = if source == "adf" {
                        crate::scan::ScanSource::Adf
                    } else {
                        crate::scan::ScanSource::Flatbed
                    };
                    // 多页只有送稿器做得到；切回平板时把勾选一并放下。
                    scan.options.pages = scan.options.source == crate::scan::ScanSource::Adf;
                }
            }
            Message::ScanPages(on) => {
                if let Some(scan) = self.settings_scan_mut() {
                    scan.options.pages = on;
                }
            }
            Message::ScanStart => {
                if let Some(scan) = self.settings_scan_mut() {
                    scan.start();
                }
            }
            Message::ScanCancel => {
                if let Some(scan) = self.settings_scan_mut() {
                    scan.cancel();
                }
            }
            Message::ConnectOpen => self.open_connect(),
            Message::ConnectAddress(value) => {
                if let Some(model) = self.connect.as_mut() {
                    model.address = value;
                    model.error = None;
                }
            }
            Message::ConnectUser(value) => {
                if let Some(model) = self.connect.as_mut() {
                    model.user = value;
                }
            }
            Message::ConnectPassword(value) => {
                if let Some(model) = self.connect.as_mut() {
                    model.password = value;
                }
            }
            Message::ConnectSubmit => self.submit_connect(),
            Message::ConnectCancel => self.connect = None,
            Message::AccessAllow => self.finish_access(true),
            Message::AccessDeny => self.finish_access(false),
            Message::AccessChoice(index, option) => {
                if let Some(model) = self.access.as_mut() {
                    if let Some(choice) = model.request.choices.get_mut(index) {
                        choice.selected = option;
                    }
                }
            }

            // ── 桌面级动作 ──
            Message::Run(command) => {
                task = self.perform(command);
            }
            Message::ToggleLaunchpad => {
                self.launchpad_open = !self.launchpad_open;
                self.force_quit_open = false;
                self.launchpad_query.clear();
                self.launchpad_page = 0;
                self.launchpad_folder = None;
                self.launchpad_drag = None;
                self.launchpad_focus = None;
                self.open_menu = None;
                self.context = None;
                self.cc_open = false;
                self.nc_open = false;
                self.spotlight_open = false;

                if self.launchpad_open {
                    task = iced::widget::operation::focus(crate::launchpad::input_id());
                }
            }
            Message::ToggleShowDesktop => self.toggle_show_desktop(),
            Message::LaunchpadQuery(query) => {
                self.launchpad_query = query;
                // 搜索结果不分页、没有文件夹
                self.launchpad_page = 0;
                self.launchpad_folder = None;
                self.launchpad_focus = None;
            }
            Message::LaunchpadPage(page) => {
                self.launchpad_page = page;
                self.launchpad_focus = None;
            }
            Message::LaunchpadPress(index) => {
                // 按下只记候选：松手时位移够大才算拖拽（见 `DragEnd`）
                self.launchpad_drop_guard = false;
                self.launchpad_drag = Some(LaunchpadDrag {
                    from: index,
                    origin: self.pointer,
                    moved: false,
                });
            }
            Message::LaunchpadContext(index, pick) => {
                if self.force_quit_open {
                    return Task::none();
                }
                let Some(entry) = self.launchpad_layout.entries.get(index).cloned() else {
                    return Task::none();
                };
                let mut items = Vec::new();
                match &entry {
                    crate::launchpad::Entry::App(_) => {
                        items.push(menu::Item::action(
                            crate::i18n::t("打开", "Open"),
                            None,
                            menu::Command::LaunchpadOpen(pick),
                        ));
                        if let crate::launchpad::Entry::App(key) = &entry {
                            let command = crate::dock::is_desktop_key(key)
                                .then_some(menu::Command::LaunchpadReveal(*key));
                            items.push(menu::Item::maybe(
                                crate::i18n::t("在访达中显示", "Show in Finder"),
                                None,
                                command,
                            ));
                        }
                        let folders: Vec<(usize, String)> = self
                            .launchpad_layout
                            .entries
                            .iter()
                            .enumerate()
                            .filter_map(|(folder_index, entry)| match entry {
                                crate::launchpad::Entry::Folder(folder)
                                    if folder_index != index =>
                                {
                                    Some((folder_index, folder.name.clone()))
                                }
                                _ => None,
                            })
                            .collect();
                        if !folders.is_empty() {
                            items.push(menu::Item::Submenu {
                                label: crate::i18n::t("移到文件夹", "Move to Folder").to_string(),
                                children: folders
                                    .into_iter()
                                    .map(|(folder, name)| {
                                        menu::Item::action(
                                            name,
                                            None,
                                            menu::Command::LaunchpadMoveTo {
                                                entry: index,
                                                folder,
                                            },
                                        )
                                    })
                                    .collect(),
                            });
                        }
                        items.push(menu::Item::Separator);
                        let key = match entry {
                            crate::launchpad::Entry::App(key) => key,
                            _ => unreachable!(),
                        };
                        items.push(menu::Item::action(
                            crate::i18n::t("从启动台移除", "Remove from Launchpad"),
                            None,
                            menu::Command::LaunchpadHide(key),
                        ));
                    }
                    crate::launchpad::Entry::Folder(_) => {
                        items.push(menu::Item::action(
                            crate::i18n::t("打开", "Open"),
                            None,
                            menu::Command::LaunchpadFolder(index),
                        ));
                        items.push(menu::Item::Separator);
                        items.push(menu::Item::action(
                            crate::i18n::t("解散文件夹", "Dissolve Folder"),
                            None,
                            menu::Command::LaunchpadDissolve(index),
                        ));
                    }
                }
                items.push(menu::Item::Separator);
                items.push(menu::Item::action(
                    crate::i18n::t("整理启动台", "Sort Launchpad"),
                    None,
                    menu::Command::LaunchpadSort,
                ));
                self.open_context(self.pointer.0, self.pointer.1, items);
            }
            Message::LaunchpadBlankContext => {
                if self.force_quit_open {
                    return Task::none();
                }
                let items = vec![
                    menu::Item::action(
                        crate::i18n::t("整理启动台", "Sort Launchpad"),
                        None,
                        menu::Command::LaunchpadSort,
                    ),
                    menu::Item::action(
                        crate::i18n::t("恢复默认布局", "Reset Launchpad Layout"),
                        None,
                        menu::Command::LaunchpadReset,
                    ),
                ];
                self.open_context(self.pointer.0, self.pointer.1, items);
            }
            Message::LaunchpadFolderOpen(index) => {
                // 拖完松手时 on_release 也会来：拖拽那次不能顺手打开文件夹
                if self.launchpad_drop_guard {
                    self.launchpad_drop_guard = false;
                    return Task::none();
                }
                if self.launchpad_drag.take().is_some_and(|drag| drag.moved) {
                    return Task::none();
                }
                self.launchpad_folder = Some(index);
                self.launchpad_renaming = false;
            }
            Message::LaunchpadFolderClose => {
                self.launchpad_folder = None;
                self.launchpad_renaming = false;
            }
            Message::LaunchpadFolderRenameStart => {
                if let Some(index) = self.launchpad_folder
                    && let Some(crate::launchpad::Entry::Folder(folder)) =
                        self.launchpad_layout.entries.get(index)
                {
                    self.launchpad_rename = folder.name.clone();
                    self.launchpad_renaming = true;
                }
            }
            Message::LaunchpadFolderRenameChanged(name) => {
                self.launchpad_rename = name;
            }
            Message::LaunchpadFolderRenameCommit => {
                let Some(index) = self.launchpad_folder else {
                    return Task::none();
                };
                if self
                    .launchpad_layout
                    .rename_folder(index, &self.launchpad_rename)
                {
                    self.launchpad_renaming = false;
                    if let Err(error) = self.launchpad_layout.save() {
                        self.notify(
                            crate::i18n::t("启动台布局没有保存", "Launchpad layout wasn't saved"),
                            &error,
                        );
                    }
                } else {
                    self.notify(
                        crate::i18n::t("这个文件夹名字不能用", "That folder name can't be used"),
                        crate::i18n::t(
                            "名字不能为空，也不能和别的文件夹重名。",
                            "It can't be empty or match another folder.",
                        ),
                    );
                }
            }
            Message::LaunchpadFolderRenameCancel => {
                self.launchpad_renaming = false;
            }
            Message::LaunchpadFolderDissolve => {
                let Some(index) = self.launchpad_folder else {
                    return Task::none();
                };
                if self.launchpad_layout.dissolve_folder(index) {
                    self.launchpad_folder = None;
                    self.launchpad_renaming = false;
                    if let Err(error) = self.launchpad_layout.save() {
                        self.notify(
                            crate::i18n::t("启动台布局没有保存", "Launchpad layout wasn't saved"),
                            &error,
                        );
                    }
                }
            }
            Message::LaunchpadFolderRemoveApp(app_index) => {
                let Some(index) = self.launchpad_folder else {
                    return Task::none();
                };
                if self.launchpad_layout.remove_from_folder(index, app_index) {
                    if let Err(error) = self.launchpad_layout.save() {
                        self.notify(
                            crate::i18n::t("启动台布局没有保存", "Launchpad layout wasn't saved"),
                            &error,
                        );
                    }
                }
            }
            Message::LaunchpadPick(index) => {
                // 拖拽松手（Windows 上 on_release 可能先到）：这次不算点击
                if self.launchpad_drag.is_some_and(|drag| drag.moved) {
                    self.launchpad_drag = None;
                    return Task::none();
                }
                if self.launchpad_drop_guard {
                    self.launchpad_drop_guard = false;
                    return Task::none();
                }
                if let Some(key) = self.launchpad_items().get(index).map(|item| item.key) {
                    let quitting = self.force_quit_open;
                    self.launchpad_open = false;
                    self.force_quit_open = false;
                    self.launchpad_query.clear();
                    self.launchpad_page = 0;
                    self.launchpad_focus = None;
                    self.launchpad_folder = None;
                    self.launchpad_drag = None;
                    if quitting {
                        // 「强制退出」面板对外部应用要真的强退（`pkill -KILL`），
                        // 内置窗口没有进程，只能关窗。
                        if crate::dock::is_desktop_key(key) {
                            self.force_quit_desktop(key);
                        } else {
                            self.quit_app(key);
                        }
                    } else {
                        self.activate_app(key);
                    }
                }
            }
            Message::SessionClick => match self.session {
                // 睡眠页点一下只「唤醒」：恢复到睡前状态。睡前锁了就停在
                // 锁屏页等密码，绝不直接回桌面。
                Session::Sleeping => self.wake_from_sleep(),
                // 有服务层时锁屏必须走密码（PAM）；没有桥（Windows 出图）才保留点按解锁。
                Session::Locked if self.lock_auth_available() => {}
                _ => self.unlock(),
            },
            Message::LockInput(text) => {
                if !self.lock_busy {
                    self.lock_password = text;
                    self.lock_error = None;
                }
            }
            Message::LockSubmit => {
                if !self.lock_auth_available() {
                    self.unlock();
                    return Task::none();
                }
                // 冷却/退避期间不发 PAM：按钮上已经有倒计时，点了也只会干等。
                if self.lock_wait_seconds() > 0 {
                    return Task::none();
                }
                if self.lock_busy || self.lock_password.is_empty() {
                    return Task::none();
                }
                self.lock_busy = true;
                self.lock_error = None;
                self.bridge_command(aqua_bridge::Command::Unlock(self.lock_password.clone()));
            }
            Message::SessionAuth(ok) => {
                self.lock_busy = false;
                if ok {
                    self.lock_failures = 0;
                    self.lock_retry_at = None;
                    self.unlock();
                } else {
                    self.lock_password.clear();
                    self.record_lock_failure();
                }
            }
            Message::PasteText(text) => {
                if let Some(text) = text {
                    self.paste_into_focused(&text);
                }
            }
            // 跨应用拖放：解析 + 落盘都在 `crate::drop` 里（那边有单测），
            // 这里只负责把结果变成一条通知。
            Message::Dropped {
                kind,
                point,
                mime,
                data,
            } => {
                let payload = crate::drop::payload(&mime, &data);
                // 落回来的是不是「我们自己刚拖出去的那批文件」？是的话按来源决定
                // 移动还是复制（访达 → 桌面 = 移动，别在原文件夹留一份）。
                let mode = self.drop_mode_for(&payload);
                crate::drop::run_payload(self, kind, point, payload, mode);
                // 一次拖动只投一次：落点状态用完就清，别留给下一次
                self.drop_hover = false;
                self.clear_photo_drop_targets();
            }

            // ── 托盘 ──────────────────────────────────────────────────────
            Message::TrayPressed(index) => {
                // ⌘-点托盘图标 = 起拖重排，不激活它（菜单栏状态图标的规矩）。
                if self.pick_command {
                    if let Some(item) = self.bridge.tray.get(index) {
                        self.tray_drag = Some(TrayDrag {
                            key: item.key.clone(),
                            hover: index,
                        });
                    }
                    return Task::none();
                }
                // 左键 = 激活（SNI Activate）：菜单栏的托盘图标主要就是这个动作。
                // 有菜单的项在 macOS 上左键也弹菜单，但拿不到菜单内容前先按
                // SNI 的约定走——右键弹菜单，左键激活。
                self.close_overlays();
                self.bridge_command(aqua_bridge::Command::TrayActivate(index));
            }
            Message::TrayContext(index) => {
                if let Some(item) = self.bridge.tray.get(index) {
                    let x = crate::menubar::tray_x(self, index).unwrap_or(view_w() / 2.0);
                    let y = crate::menubar::HEIGHT + 4.0;
                    let items = tray_menu_items(index, &item.menu);
                    let items = if items.is_empty() {
                        vec![menu::Item::disabled(
                            crate::i18n::t(
                                "（这个托盘项没有菜单）",
                                "(This tray item has no menu)",
                            ),
                            None,
                        )]
                    } else {
                        items
                    };
                    self.open_context(x, y, items);
                    self.tray_context = Some(index);
                }
            }
            Message::HoverTray(index) => {
                self.hover_tray = index;
            }

            // ── polkit ────────────────────────────────────────────────────
            Message::PolkitInput(text) => {
                if let Some(state) = self.polkit.as_mut() {
                    state.password = text;
                    // 一打字就把上一次的「密码不正确」擦掉
                    state.error = None;
                }
            }
            Message::PolkitSubmit => {
                let mut send = None;
                if let Some(state) = self.polkit.as_mut() {
                    if !state.busy {
                        if state.password.is_empty() {
                            state.error = Some(
                                crate::i18n::t("请输入密码", "Enter your password").to_string(),
                            );
                        } else {
                            let password = std::mem::take(&mut state.password);
                            state.input_epoch = state.input_epoch.wrapping_add(1);
                            state.busy = true;
                            state.error = None;
                            send = Some(password);
                        }
                    }
                }
                if let Some(password) = send {
                    self.bridge_command(aqua_bridge::Command::AnswerPolkit(password));
                }
            }
            Message::PolkitCancel => {
                self.cancel_polkit();
            }

            // ── 文件选择面板─────────────────────────────────────
            Message::ChooserSelect(index) => {
                if let Some(model) = self.chooser.as_mut() {
                    // 多选模式下单击文件 = 勾选 / 取消勾选；Shift+单击选一段。
                    if self.pick_shift {
                        model.shift_click(index);
                    } else {
                        model.click(index);
                    }
                }
            }
            Message::ChooserToggle => {
                if let Some(model) = self.chooser.as_mut() {
                    model.toggle_cursor();
                }
            }
            Message::ChooserFilter(index) => {
                if let Some(model) = self.chooser.as_mut() {
                    model.set_filter(index);
                }
            }
            Message::ChooserSearchFocus => {
                if let Some(model) = self.chooser.as_mut() {
                    model.search_focus = true;
                }
            }
            Message::ChooserSearchChar(ch) => {
                if let Some(model) = self.chooser.as_mut() {
                    model.search_char(ch);
                }
            }
            Message::ChooserSearchBackspace => {
                if let Some(model) = self.chooser.as_mut() {
                    model.search_backspace();
                }
            }
            Message::ChooserSearchClear => {
                if let Some(model) = self.chooser.as_mut() {
                    model.search_focus = false;
                    model.set_search(String::new());
                }
            }
            Message::ChooserGo => {
                if let Some(model) = self.chooser.as_mut() {
                    model.toggle_go();
                }
            }
            Message::ChooserGoOpen => {
                if let Some(model) = self.chooser.as_mut() {
                    model.open_go();
                }
            }
            Message::ChooserGoChar(ch) => {
                if let Some(model) = self.chooser.as_mut() {
                    model.go_char(ch);
                }
            }
            Message::ChooserGoBackspace => {
                if let Some(model) = self.chooser.as_mut() {
                    model.go_backspace();
                }
            }
            Message::ChooserGoClose => {
                if let Some(model) = self.chooser.as_mut() {
                    model.go_close();
                }
            }
            Message::ChooserGoCommit => {
                let jumped = self
                    .chooser
                    .as_mut()
                    .and_then(|model| model.go_commit())
                    .map(|path| path.display().to_string());
                if jumped.is_none() {
                    self.notify(
                        t("找不到这个文件夹", "No such folder"),
                        t("检查路径后重试", "Check the path and try again"),
                    );
                }
            }
            Message::ChooserNewFolder => {
                let failed = self
                    .chooser
                    .as_mut()
                    .is_some_and(|model| model.new_folder().is_none());
                if failed {
                    self.notify(
                        t("无法新建文件夹", "Could not create folder"),
                        t(
                            "请检查当前目录是否可写。",
                            "Check that this folder is writable.",
                        ),
                    );
                }
            }
            Message::ChooserPlace(path) => {
                if let Some(model) = self.chooser.as_mut() {
                    model.open_place(&path);
                }
            }
            Message::ChooserBack => {
                if let Some(model) = self.chooser.as_mut() {
                    model.replace_prompt = None;
                }
            }
            Message::ChooserReplace => {
                let answer = self
                    .chooser
                    .as_mut()
                    .filter(|model| model.replace_prompt.is_some())
                    .and_then(|model| {
                        model.replace_prompt = None;
                        model.answer()
                    });
                if answer.is_some() {
                    self.finish_chooser(answer);
                }
            }
            Message::ChooserActivate(index) => {
                let mut answer = None;
                if let Some(model) = self.chooser.as_mut() {
                    if let Some(entry) = model.entries.get(index).cloned() {
                        if entry.dir {
                            model.navigate(&entry.path);
                        } else {
                            model.selected = Some(index);
                            // 双击 = 「就开这一个」：多选里清掉勾选，别把别的带出去。
                            model.marked.clear();
                            answer = model.answer();
                        }
                    }
                }
                if answer.is_some() {
                    self.finish_chooser(answer);
                }
            }
            Message::ChooserMove(delta) => {
                if let Some(model) = self.chooser.as_mut() {
                    model.move_selection(delta);
                }
            }
            Message::ChooserScrolled(offset) => {
                if let Some(model) = self.chooser.as_mut() {
                    model.scroll = offset.max(0.0);
                }
            }
            Message::ChooserUp => {
                if let Some(model) = self.chooser.as_mut() {
                    model.up();
                }
            }
            Message::ChooserName(value) => {
                if let Some(model) = self.chooser.as_mut() {
                    model.name = value;
                    // 用户已经动过名字，后续键入按「追加 / 删除」处理。
                    model.name_selected = false;
                }
            }
            Message::ChooserChar(ch) => {
                if let Some(model) = self.chooser.as_mut() {
                    // 改名字 = 放弃刚才那次覆盖确认。
                    model.replace_prompt = None;
                    model.type_char(ch);
                }
            }
            Message::ChooserBackspace => {
                if let Some(model) = self.chooser.as_mut() {
                    model.replace_prompt = None;
                    model.backspace();
                }
            }
            Message::ChooserCancel => {
                self.finish_chooser(Some("ok !cancelled".to_string()));
            }
            Message::ChooserConfirm => {
                // 打开模式里回车 = 「进目录」或「选这个文件」；存储/选目录模式
                // 回车就是确认（文件名/目录已经由输入和选中项决定）。
                // 存储撞上同名文件时先问「要替换吗」，不直接覆盖。
                let mut enter = None;
                let mut answer = None;
                if let Some(model) = self.chooser.as_mut() {
                    if model.replace_prompt.is_some() {
                        model.replace_prompt = None;
                        answer = model.answer();
                    } else {
                        if model.mode == crate::chooser::Mode::Open {
                            if let Some(entry) = model
                                .selected
                                .and_then(|index| model.entries.get(index))
                                .cloned()
                            {
                                if entry.dir {
                                    enter = Some(entry.path);
                                }
                            }
                        }
                        if enter.is_none() {
                            match (model.mode, model.confirm_path()) {
                                (crate::chooser::Mode::Save, Some(path)) if path.exists() => {
                                    model.replace_prompt = Some(path);
                                }
                                _ => answer = model.answer(),
                            }
                        }
                    }
                }
                if let Some(path) = enter {
                    if let Some(model) = self.chooser.as_mut() {
                        model.navigate(&path);
                    }
                } else if answer.is_some() {
                    // 还不能确认（打开模式没选文件 / 存储名为空）就什么都不做，
                    // 面板留着让用户继续选——比「悄悄关掉」好排查。
                    self.finish_chooser(answer);
                }
            }

            // ── 剪贴板浮层 ────────────────────────────────────────────────
            Message::ToggleClipboard => {
                self.toggle_clipboard();
            }
            Message::ClipboardHover(index) => {
                if self.clipboard_hover != index {
                    self.clipboard_hover = index;
                }
            }
            Message::ClipboardMove(delta) => {
                let len = self.bridge.clipboard.len();
                if len == 0 {
                    self.clipboard_index = 0;
                } else {
                    let index = self.clipboard_index as isize + delta;
                    self.clipboard_index = index.clamp(0, len as isize - 1) as usize;
                }
            }
            Message::ClipboardPick(index) => {
                if let Some(entry) = self.bridge.clipboard.get(index) {
                    let id = entry.id.clone();
                    self.bridge_command(aqua_bridge::Command::CopyClipboard(id));
                }
                self.clipboard_open = false;
            }
            Message::ClipboardClear => {
                self.bridge_command(aqua_bridge::Command::ClearClipboard);
                self.bridge.clipboard.clear();
            }
            Message::ClipboardQuery(value) => {
                self.clipboard_query = value;
                self.clipboard_index = 0;
                self.clipboard_hover = None;
                // 新列表从头顶看起：留着旧偏移会直接滚到中段
                self.clipboard_scroll = 0.0;
            }
            Message::ClipboardPin(index) => {
                if let Some(entry) = self.bridge.clipboard.get(index) {
                    let id = entry.id.clone();
                    self.bridge_command(aqua_bridge::Command::PinClipboard(id));
                }
            }
            Message::ClipboardPickSnippet(index) => {
                if let Some(snippet) = self.bridge.clipboard_snippets.get(index) {
                    let id = snippet.id.clone();
                    self.bridge_command(aqua_bridge::Command::CopySnippet(id));
                }
                self.clipboard_open = false;
            }
            Message::ClipboardUnpin(index) => {
                if let Some(snippet) = self.bridge.clipboard_snippets.get(index) {
                    let id = snippet.id.clone();
                    self.bridge_command(aqua_bridge::Command::UnpinSnippet(id));
                }
            }
            Message::ClipboardScrolled(offset) => {
                self.clipboard_scroll = offset.max(0.0);
            }
        }

        if !tick {
            self.sync_menus();
        }

        task
    }

    // ── 应用事件 ─────────────────────────────────────────────────────────────

    /// 给当前 Finder 选中项设 / 清标签。其他应用收到这条命令时什么也不做。
    fn set_finder_tag(&mut self, tag: Option<crate::config::TagColor>) {
        let show_hidden = self.settings.show_hidden;
        let id = self.focused;
        let Some(model) = self.windows.iter_mut().find(|model| model.id == id) else {
            return;
        };
        let Some(finder) = model.content.finder_mut() else {
            return;
        };
        let paths = finder.selected_paths(show_hidden);
        if paths.is_empty() {
            return;
        }
        if let Err(error) = finder.set_tags(&paths, tag) {
            finder.error = Some(error);
        }
    }

    /// 点击 Finder 代理图标：打开父目录并选中这个文件夹。
    fn reveal_finder_proxy(&mut self, cwd: std::path::PathBuf) {
        let Some(target) = cwd.parent().map(|parent| parent.to_path_buf()) else {
            return;
        };
        let show_hidden = self.settings.show_hidden;
        let opened = self.open_finder_at(target);
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == opened)
            && let Some(finder) = model.content.finder_mut()
        {
            finder.select_path(&cwd, show_hidden);
        }
    }

    /// 按下 Finder 某一行：先记成「拖出候选」，指针挪过阈值才真发。
    ///
    /// 多选时 `paths` 是全部选中项（和 macOS 一样：从选中项里拖 = 拖一整组）。
    /// `window` 为 `None` 表示来源是桌面图标——桌面上没有内置窗口可关，
    /// 候选也就不该因为「窗口没了」而作废。
    fn begin_drag_out(&mut self, window: Option<u64>, paths: Vec<std::path::PathBuf>) {
        if paths.is_empty() {
            self.drag_out = None;
            return;
        }
        self.drag_out = Some(drop::DragOut {
            window,
            paths,
            start: self.pointer,
        });
    }

    /// 指针动了：候选够阈值就变成一条待发请求（只发一次）。
    pub fn advance_drag_out(&mut self) {
        let Some(candidate) = self.drag_out.as_ref() else {
            return;
        };
        // 窗口在按压期间被关掉：这次拖动没有来源，直接作废
        if let Some(window) = candidate.window
            && !self.windows.iter().any(|model| model.id == window)
        {
            self.drag_out = None;
            return;
        }
        let (x0, y0) = candidate.start;
        let (x, y) = self.pointer;
        let (dx, dy) = (x - x0, y - y0);
        if dx * dx + dy * dy < drop::DRAG_OUT_SLOP * drop::DRAG_OUT_SLOP {
            return;
        }
        let candidate = self.drag_out.take().expect("上面刚确认有候选");
        // 来源应用决定落到桌面 / 访达时是复制还是移动（访达 = 移动，照片 / 暂存架
        // = 复制）。两条路都要用，先算出来。
        let source = candidate
            .window
            .and_then(|id| self.windows.iter().find(|model| model.id == id))
            .map(|model| match model.app {
                "photos" => DragSource::Photos,
                "shelf" => DragSource::Shelf,
                _ => DragSource::Finder,
            })
            .unwrap_or(DragSource::Finder);
        // Windows / 单窗口预览没有 Wayland 数据设备：不发给合成器，
        // 自己留一份「从哪来、拖了什么」，松手时按指针命中落点。
        if !self.native_dnd {
            let count = candidate.paths.len();
            self.internal_drag = Some(InternalDrag {
                source,
                paths: candidate.paths,
                start: candidate.start,
            });
            let icon = crate::drag_icon::file_card(count);
            self.drag_ghost = Some(iced::widget::image::Handle::from_rgba(
                icon.width,
                icon.height,
                icon.rgba,
            ));
            return;
        }
        // 一次只拖一种类型：文件列表。接收端（别的应用）自己按 uri-list 取。
        self.drag_request = Some(drop::DragRequest::files(&candidate.paths));
        // 记下「这次是我们自己拖的」：落回自己表面时按来源决定移动还是复制。
        self.drag_out_source = Some((source, candidate.paths, std::time::Instant::now()));
    }

    /// `Shell` 每批命令只取一次：取走就清空，避免同一批里发两遍拖动。
    pub fn take_drag_request(&mut self) -> Option<drop::DragRequest> {
        self.drag_request.take()
    }

    /// 这次 drop 该按移动还是复制落盘。
    ///
    /// Wayland 的 drop 只带「数据和落点」，不带「谁拖的」。外壳自己发起的拖动记在
    /// [`App::drag_out_source`] 里：落回来的正是那批路径，就按来源决定（访达 =
    /// 移动，照片 / 暂存架 = 复制）；别的应用拖进来的字节没有可删的源，一律复制。
    /// 来源看完就清，不会把上一次的路径错当成这一次的。
    fn drop_mode_for(&mut self, payload: &drop::Payload) -> drop::DropMode {
        let Some((source, paths, started)) = self.drag_out_source.take() else {
            return drop::DropMode::Copy;
        };
        // 拖动中途丢给别的应用的话我们收不到「结束」，只能靠保质期兜底
        if started.elapsed() > std::time::Duration::from_secs(120) {
            return drop::DropMode::Copy;
        }
        let ours = matches!(
            payload,
            drop::Payload::Files(dropped)
                if !dropped.is_empty() && dropped.iter().all(|path| paths.contains(path))
        );
        if ours {
            source.mode()
        } else {
            drop::DropMode::Copy
        }
    }

    /// 让 aqua-mountd（root）替 Finder 卸卷。普通用户直接 `umount` 会被拒。
    #[cfg(unix)]
    fn eject_volume(path: &std::path::Path) -> Result<(), String> {
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixStream;
        use std::time::Duration;

        let mut stream = UnixStream::connect("/run/aqua-mountd.sock")
            .map_err(|err| format!("连不上挂载守护：{err}"))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        writeln!(stream, "eject {}", path.display()).map_err(|err| err.to_string())?;
        let mut reply = String::new();
        BufReader::new(stream)
            .read_line(&mut reply)
            .map_err(|err| err.to_string())?;
        let reply = reply.trim();
        if reply == "ok" {
            Ok(())
        } else {
            Err(reply.trim_start_matches("err ").to_string())
        }
    }

    #[cfg(not(unix))]
    fn eject_volume(_path: &std::path::Path) -> Result<(), String> {
        Err("仅支持 Linux".to_string())
    }

    /// spring-loading：外部拖拽停在文件夹上行超过 0.6 秒就进那个目录。
    /// 只动窗口自己的内容，外面什么都不用管。
    fn spring_tick(&mut self) {
        let show_hidden = self.settings.show_hidden;
        let mut enter: Vec<(u64, std::path::PathBuf)> = Vec::new();
        for model in self.windows.iter_mut() {
            if let Some(finder) = model.content.finder_mut() {
                if let Some(path) = finder.spring_due(show_hidden) {
                    enter.push((model.id, path));
                }
            }
        }
        for (id, path) in enter {
            if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                if let Some(finder) = model.content.finder_mut() {
                    finder.navigate(path);
                }
            }
        }
    }

    fn finder_event(&mut self, id: u64, msg: finder::Msg) -> Task<Message> {
        let show_hidden = self.settings.show_hidden;
        let clipboard = self.file_clipboard.clone();
        let mut open_path: Option<std::path::PathBuf> = None;
        let mut quick_look: Option<std::path::PathBuf> = None;
        let mut toggle_hidden = false;
        let mut context: Option<usize> = None;
        let mut set_clipboard: Option<(Vec<std::path::PathBuf>, bool)> = None;
        let mut clear_cut = false;
        let mut emptied_trash = false;
        // 内部剪贴板空时 ⌘V 要去系统剪贴板取文件（见 `request_system_paste`）
        let mut system_paste = false;
        // 外接卷推出：走 aqua-mountd 的 socket（普通用户没有 umount 权限）。
        let mut ejected: Option<(std::path::PathBuf, Result<(), String>)> = None;
        // 这次按下要不要记成拖出候选（只对普通/⌘/⇧ 点选的那一行起效）
        let mut drag_paths: Option<Vec<std::path::PathBuf>> = None;
        // 改名框刚出现：要把键盘焦点送进去（Enter 改名后直接能打字）
        let mut focus_rename = false;
        // 标签页被拖出右边：松手后在那个目录开一个新窗。
        let mut detached_window: Option<std::path::PathBuf> = None;
        // 侧栏收藏右键：借用结束后再开菜单。
        let mut favorite_menu: Option<usize> = None;
        // 标签页右键：同样是借用结束后再开菜单。
        let mut tab_menu: Option<usize> = None;

        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            let Some(finder) = model.content.finder_mut() else {
                return Task::none();
            };

            match msg {
                finder::Msg::Back => finder.back(),
                finder::Msg::Forward => finder.forward(),
                finder::Msg::Up => finder.up(),
                finder::Msg::Navigate(path) => finder.navigate(path),
                finder::Msg::Select(index) => {
                    // 点第一下就会重绘选中，`mouse_area` 的 double-click 状态
                    // 可能跟着重建丢掉；模型里自己判 450ms 内的第二下。
                    let double =
                        !self.pick_command && !self.pick_shift && finder.register_click(index);
                    // ⌘ 点选切换单项，⇧ 点选连成一段，普通点选只留一项。
                    if self.pick_command {
                        finder.toggle_select(index, show_hidden);
                    } else if self.pick_shift {
                        finder.select_range(index, show_hidden);
                    } else {
                        finder.select_only(index, show_hidden);
                    }
                    finder.info = None;
                    // 双击：目录进去，文件交给系统默认程序。等价于原来的 Open。
                    if double && finder.should_open(index) {
                        if let Some(entry) = finder.entry(index, show_hidden) {
                            if entry.is_dir {
                                finder.navigate(entry.path);
                            } else {
                                open_path = Some(entry.path);
                            }
                        }
                    }
                    // 按压 = 拖出候选。多选时把整组带上（⌘ 点选刚切换过，
                    // 所以这里读的是最新的一份选中集）。双击进目录时不要
                    // 拿新目录的第一项当拖拽源。
                    if !double {
                        drag_paths = Some(finder.selected_paths(show_hidden));
                    }
                }
                finder::Msg::SelectNone => finder.clear_selection(),
                finder::Msg::RubberPressed(additive) => finder.rubber_press(additive),
                finder::Msg::RubberMove(x, y) => {
                    let shown = finder.shown(show_hidden);
                    finder.rubber_move(x, y, &shown);
                }
                finder::Msg::RubberEnd => finder.rubber_end(),
                finder::Msg::SelectAll => finder.select_all(show_hidden),
                finder::Msg::Context(index) => {
                    // 右键点在已选中的项上：保留多选，批量菜单继续可用；
                    // 点在未选中的项上：改成只选它。
                    if finder.is_index_selected(index, show_hidden) {
                        finder.make_lead(index, show_hidden);
                    } else {
                        finder.select_only(index, show_hidden);
                    }
                    finder.info = None;
                    context = Some(index);
                }
                finder::Msg::Open(index) => {
                    if finder.should_open(index) {
                        finder.select_only(index, show_hidden);
                        if let Some(entry) = finder.entry(index, show_hidden) {
                            if entry.is_dir {
                                finder.navigate(entry.path);
                            } else {
                                open_path = Some(entry.path);
                            }
                        }
                    }
                }
                finder::Msg::OpenSelected => {
                    if let Some(entry) = finder.current_entry(show_hidden) {
                        if entry.is_dir {
                            finder.navigate(entry.path);
                        } else {
                            open_path = Some(entry.path);
                        }
                    }
                }
                finder::Msg::QuickLook => {
                    if let Some(entry) = finder.current_entry(show_hidden) {
                        if !entry.is_dir {
                            quick_look = Some(entry.path);
                        }
                    }
                }
                finder::Msg::QueryChanged(query) => {
                    finder.query = query;
                    // P1-2：先在内存里给即时结果，递归 + 正文匹配交给后台。
                    // 以前每个按键都在 UI 线程里 `collect_search`，最坏一次
                    // 200 × 512KB 的读取，输入六个字母就是几百 MB。
                    finder.preview_search();
                    if !finder.query.trim().is_empty() {
                        finder.search_token = crate::jobs::next_token();
                        let token = finder.search_token;
                        let spawned = crate::jobs::spawn_dir_search(
                            token,
                            finder.cwd.clone(),
                            finder.query.clone(),
                        );
                        // 线程起不来：退回同步扫描，宁可卡一下也不能搜不出东西
                        if !spawned {
                            finder.refresh_search();
                        }
                    }
                    finder.select_first(show_hidden);
                    finder.info = None;
                }
                finder::Msg::StripScrolled(offset, viewport) => {
                    // P1-4：只记两个数，胶片下一帧按它决定建哪一段。
                    finder.strip_scroll = offset;
                    finder.strip_viewport = viewport;
                }
                finder::Msg::SortBy(sort) => {
                    if finder.sort == sort {
                        finder.ascending = !finder.ascending;
                    } else {
                        finder.sort = sort;
                        finder.ascending = true;
                    }
                    // 排序变了：焦点下标要跟着选中的路径走
                    finder.sync_lead(show_hidden);
                }
                finder::Msg::NewFolder => {
                    if let Some(path) = finder.new_folder() {
                        let index = finder
                            .shown(show_hidden)
                            .iter()
                            .position(|entry| entry.path == path)
                            .unwrap_or(0);
                        finder.renaming = Some(finder::Rename {
                            index,
                            draft: path
                                .file_name()
                                .map(|name| name.to_string_lossy().to_string())
                                .unwrap_or_default(),
                        });
                    }
                }
                finder::Msg::RenameStart => {
                    if let Some(index) = finder.selected {
                        if let Some(entry) = finder.entry(index, show_hidden) {
                            finder.renaming = Some(finder::Rename {
                                index,
                                draft: entry.name,
                            });
                            focus_rename = true;
                        }
                    }
                }
                finder::Msg::RenameChanged(draft) => {
                    if let Some(rename) = finder.renaming.as_mut() {
                        rename.draft = draft;
                    }
                }
                finder::Msg::RenameCommit => {
                    if let Some(rename) = finder.renaming.clone() {
                        if finder.rename_at(rename.index, &rename.draft, show_hidden) {
                            finder.renaming = None;
                        }
                    }
                }
                finder::Msg::RenameCancel => finder.renaming = None,
                finder::Msg::MakeAlias => {
                    if let Some(entry) = finder.current_entry(show_hidden) {
                        match crate::apps::finder::make_alias(&entry.path) {
                            Ok(path) => finder.reload(Some(&path)),
                            Err(error) => finder.error = Some(error),
                        }
                    }
                }
                finder::Msg::MoveToTrash => {
                    finder.trash_selected(show_hidden);
                }
                finder::Msg::PutBack => {
                    finder.put_back_selected(show_hidden);
                }
                finder::Msg::EmptyTrash => {
                    emptied_trash = finder.empty_trash();
                }
                finder::Msg::CopySelection => {
                    let paths = finder.selected_paths(show_hidden);
                    if !paths.is_empty() {
                        set_clipboard = Some((paths, false));
                    }
                }
                finder::Msg::CutSelection => {
                    let paths = finder.selected_paths(show_hidden);
                    if !paths.is_empty() {
                        set_clipboard = Some((paths, true));
                    }
                }
                finder::Msg::PasteFiles => {
                    if let Some((paths, cut)) = clipboard {
                        if finder.paste_files(&paths, cut) && cut {
                            clear_cut = true;
                        }
                    } else {
                        // 内部剪贴板空：去系统剪贴板里找文件（别的文件管理器复制的）。
                        system_paste = true;
                    }
                }
                finder::Msg::DuplicateFiles => {
                    finder.duplicate_selected(show_hidden);
                }
                finder::Msg::CompressSelection => {
                    finder.compress_selected(show_hidden);
                }
                finder::Msg::ExtractSelection => {
                    finder.extract_selected(show_hidden);
                }
                finder::Msg::ToggleHidden => toggle_hidden = true,
                finder::Msg::Refresh => finder.refresh(),
                finder::Msg::Eject(path) => {
                    // 只认外接卷的挂载点，别让一条消息把 / 或 /home 卸了。
                    let allowed = path.starts_with("/run/media")
                        || path.starts_with("/media")
                        || path.starts_with("/mnt");
                    if allowed {
                        let result = Self::eject_volume(&path);
                        if result.is_ok() {
                            // 空挂载点立刻收掉，侧栏刷新时这个卷就消失了。
                            let _ = std::fs::remove_dir(&path);
                        }
                        ejected = Some((path, result));
                    }
                }
                finder::Msg::ShowInfo(index) => {
                    // 权限 / 属主在打开这一刻读一次（面板每帧重画，不能 stat）
                    finder.open_info(index, show_hidden);
                }
                finder::Msg::CloseInfo => {
                    finder.info = None;
                    finder.info_detail = None;
                }
                finder::Msg::SetAccess(class, access) => {
                    if let Some(index) = finder.info {
                        finder.set_access(index, class, access, show_hidden);
                    }
                }
                finder::Msg::SetView(view) => finder.view = view,
                finder::Msg::NewTab => finder.new_tab(),
                finder::Msg::SelectTab(index) => finder.select_tab(index),
                finder::Msg::CloseTab(index) => {
                    finder.close_tab(index);
                }
                finder::Msg::GoToStart => {
                    finder.goto = Some(finder.cwd.display().to_string());
                    finder.error = None;
                }
                finder::Msg::GoToChanged(text) => finder.goto = Some(text),
                finder::Msg::GoToCommit => {
                    if let Some(text) = finder.goto.clone() {
                        if finder.go_to(&text, show_hidden) {
                            // 路径已经用掉，别把对话框留在原地
                            finder.goto = None;
                        }
                    }
                }
                finder::Msg::GoToCancel => finder.goto = None,
                finder::Msg::PasteReplace => {
                    if let Some(prompt) = finder.pending_replace.take() {
                        if finder.paste_files_with(&prompt.sources, prompt.cut, true) && prompt.cut
                        {
                            clear_cut = true;
                        }
                    }
                }
                finder::Msg::PasteKeepBoth => {
                    if let Some(prompt) = finder.pending_replace.take() {
                        if finder.paste_files_with(&prompt.sources, prompt.cut, false) && prompt.cut
                        {
                            clear_cut = true;
                        }
                    }
                }
                finder::Msg::PasteCancel => finder.pending_replace = None,
                finder::Msg::BatchRenameStart => {
                    if finder.selected_count(show_hidden) >= 2 {
                        finder.batch = Some("{name} 2".to_string());
                        finder.error = None;
                    }
                }
                finder::Msg::BatchRenameChanged(text) => finder.batch = Some(text),
                finder::Msg::BatchRenameCommit => {
                    if let Some(pattern) = finder.batch.clone() {
                        if finder.batch_rename(&pattern, show_hidden) {
                            finder.batch = None;
                        }
                    }
                }
                finder::Msg::BatchRenameCancel => finder.batch = None,
                // ── type-ahead / 指针跟手 / 拖拽与 spring-loading ──────────
                //
                // 这些消息在 `finder` 里各自有实现（`typeahead_push` /
                // `drag_*` / `spring_*`），外壳只负责把窗口里的事件转过去。
                finder::Msg::Typeahead(text) => finder.typeahead_push(&text, show_hidden),
                finder::Msg::TypeaheadBackspace => finder.typeahead_backspace(),
                finder::Msg::PointerMove(x, y) => {
                    // 列宽 / 侧栏宽 / 标签页 / 收藏的拖动都在这里跟手；
                    // 没有拖动时它什么也不做。
                    finder.drag_move(x, y);
                }
                finder::Msg::ColumnPress(sort) => {
                    finder.drag_press(finder::DragGrip::Column(sort));
                }
                finder::Msg::SidebarPress => finder.drag_press(finder::DragGrip::Sidebar),
                finder::Msg::TabPress(index) => {
                    finder.select_tab(index);
                    finder.drag_press(finder::DragGrip::Tab(index));
                }
                finder::Msg::DuplicateTab(index) => finder.duplicate_tab(index),
                finder::Msg::CloseOtherTabs(index) => {
                    finder.close_other_tabs(index);
                }
                finder::Msg::TabContext(index) => tab_menu = Some(index),
                finder::Msg::FavoritePress(index) => {
                    finder.drag_press(finder::DragGrip::Favorite(index));
                }
                finder::Msg::DragRelease => {
                    // 标签页被拖到最后一页右边：松手开一个新窗。
                    if let Some(path) = finder.drag_release() {
                        detached_window = Some(path);
                    }
                }
                finder::Msg::FavoriteRemove(index) => finder.remove_favorite(index),
                finder::Msg::FavoriteContext(index) => favorite_menu = Some(index),
                finder::Msg::FavoriteAdd(path) => {
                    finder.add_favorite(path);
                }
                finder::Msg::FavoriteAddCurrent => {
                    let cwd = finder.cwd.clone();
                    finder.add_favorite(cwd);
                }
                finder::Msg::SpringEnter(index) => finder.spring_enter(index, show_hidden),
                finder::Msg::SpringLeave(index) => finder.spring_leave(index),
                finder::Msg::SpringFire(_) => {
                    // 计时到点才进目录；token 由 `spring` 自己的 `Instant` 兜住。
                    if let Some(path) = finder.spring_due(show_hidden) {
                        finder.navigate(path);
                    }
                }
                finder::Msg::TagFilter(tag) => {
                    finder.tag_filter = tag;
                    finder.clear_selection();
                    finder.select_first(show_hidden);
                }
                finder::Msg::DragEnter => finder.external_drag = true,
                finder::Msg::DragLeave => {
                    finder.external_drag = false;
                    finder.spring = None;
                }
            }
        }

        if toggle_hidden {
            self.settings.show_hidden = !self.settings.show_hidden;
            self.save_settings();
        }
        if let Some(path) = detached_window {
            self.open_finder_at(path);
        }
        if let Some(index) = favorite_menu {
            let (x, y) = self.pointer;
            let items = vec![menu::Item::tray_action(
                crate::i18n::t("从侧栏移除", "Remove from Sidebar"),
                None,
                None,
                None,
                menu::Command::FavoriteRemove(index),
            )];
            self.open_context(x, y, items);
        }
        if let Some(index) = tab_menu {
            // 标签页右键：关闭 / 关闭其他 / 复制这一页
            let count = self
                .windows
                .iter()
                .find(|model| model.id == id)
                .and_then(|model| model.content.finder())
                .map(|finder| finder.tab_count())
                .unwrap_or(0);
            let mut items = vec![menu::Item::action(
                crate::i18n::t("关闭标签页", "Close Tab"),
                None,
                menu::Command::FinderTabClose(index),
            )];
            if count > 1 {
                items.push(menu::Item::action(
                    crate::i18n::t("关闭其他标签页", "Close Other Tabs"),
                    None,
                    menu::Command::FinderTabCloseOthers(index),
                ));
            }
            items.push(menu::Item::Separator);
            items.push(menu::Item::action(
                crate::i18n::t("复制标签页", "Duplicate Tab"),
                None,
                menu::Command::FinderTabDuplicate(index),
            ));
            let (x, y) = self.pointer;
            self.finder_tab_ctx = Some((id, index));
            self.open_context(x, y, items);
        }
        if let Some(clipboard) = set_clipboard {
            // 内部状态照旧（剪切/粘贴的语义、撤销都要它），同时写一份到系统
            // 剪贴板：外部文件管理器能粘贴，暂存架也走同一条服务层实现。
            self.copy_paths_to_system(clipboard.0.clone());
            self.file_clipboard = Some(clipboard);
        }
        if clear_cut {
            self.file_clipboard = None;
        }
        if system_paste {
            self.request_system_paste();
        }
        if emptied_trash {
            self.alert(crate::i18n::t("废纸篓已清倒。", "The Trash has been emptied.").to_string());
        }
        if let Some((path, result)) = ejected {
            if result.is_ok() {
                // 卸掉的正是当前目录时先回个人目录，不然列表读的是已经不存在的路径。
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(finder) = model.content.finder_mut() {
                        if finder.cwd.starts_with(&path) {
                            let home = crate::config::home()
                                .unwrap_or_else(|| std::path::PathBuf::from("/"));
                            finder.navigate(home);
                        }
                        finder.refresh();
                    }
                }
            } else {
                self.alert(
                    crate::i18n::t(
                        "无法推出该磁盘，可能还有文件在使用。",
                        "Could not eject the disk; it may still be in use.",
                    )
                    .to_string(),
                );
            }
        }
        if let Some(paths) = drag_paths {
            self.begin_drag_out(Some(id), paths);
        }
        if let Some(path) = open_path {
            self.open_path(path);
        }
        if let Some(path) = quick_look {
            self.open_preview(path);
        }
        if let Some(index) = context {
            let (x, y) = self.pointer;
            let items = menu::file_context(self, id, index);
            self.open_context(x, y, items);
        }
        if focus_rename {
            iced::widget::operation::focus(format!("finder-rename-{id}"))
        } else {
            Task::none()
        }
    }

    /// 设置窗口里的扫描仪面板。扫描状态跟着设置窗口活（关窗即丢），
    /// 和打印面板 `App::print` 不同：打印机是全局队列，扫描只是一次性向导。
    fn settings_scan_mut(&mut self) -> Option<&mut crate::scan::Sheet> {
        self.windows
            .iter_mut()
            .find_map(|model| match &mut model.content {
                apps::Content::Settings(settings) => Some(&mut settings.scan),
                _ => None,
            })
    }

    fn settings_event(&mut self, id: u64, msg: settings::Msg) -> Task<Message> {
        let mut apply = false;
        let mut reveal = false;
        let mut command = None;
        let mut input_changed = false;
        // 设置页里要发给 niri 的命令（窗口拾取）：`settings_model` 还借着
        // `self.windows`，不能在里面直接调 `self.niri_command`。
        let mut niri_command: Option<aqua_niri::Command> = None;
        let mut ntp_change: Option<bool> = None;
        let mut ntp_server: Option<String> = None;
        let mut manual_time: Option<String> = None;
        let mut time_notice: Option<String> = None;

        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            let apps::Content::Settings(settings_model) = &mut model.content else {
                return Task::none();
            };

            match msg {
                settings::Msg::SelectPane(pane) => {
                    self.settings_highlight = None;
                    if pane == settings::Pane::General {
                        settings_model.refresh_notes();
                        // 账户卡片：草稿随设置走，别把上一次没保存的输入带进新窗口。
                        settings_model.display_name = self.settings.account.display.clone();
                        settings_model.pwd_notice = None;
                        settings_model.pwd_busy = false;
                        settings_model.pwd_current.clear();
                        settings_model.pwd_new.clear();
                        settings_model.pwd_confirm.clear();
                        settings_model.screenshot_dir = self.settings.screenshot_dir.clone();
                        settings_model.recording_dir = self.settings.recording_dir.clone();
                        settings_model.save_dirs_notice = None;
                        settings_model.refresh_autostart();
                        settings_model.refresh_default_apps();
                        settings_model.default_app_pick = None;
                    }
                    if pane == settings::Pane::Wallpaper {
                        settings_model.refresh_wallpapers();
                    }
                    if pane == settings::Pane::SoftwareUpdate {
                        // 进页就重扫：用户很可能刚往「下载」里丢了个 .deb。
                        self.update.refresh_local();
                        self.update.notice = None;
                    }
                    if pane == settings::Pane::Battery {
                        // 录屏选项：从设置带出来，设备表进页面读一次 `pactl`。
                        settings_model.record_target = self.settings.record_target.clone();
                        settings_model.record_audio = self.settings.record_audio.clone();
                        settings_model.record_audio_device =
                            self.settings.record_audio_device.clone();
                        settings_model.record_devices = aqua_bridge::record_sources();
                        settings_model.record_picking = false;
                        settings_model.record_notice = None;
                    }
                    if pane == settings::Pane::DateTime {
                        settings_model.refresh_time_status();
                    }
                    if pane == settings::Pane::Printers {
                        settings_model.refresh_printers();
                        // 扫描仪只在这页打开时列一次：`scanimage -L` 会真去
                        // 敲 USB，不该每帧都跑。
                        if settings_model.scan.devices.is_empty() && !settings_model.scan.loading {
                            settings_model.scan.refresh_devices();
                        }
                    }
                    if pane == settings::Pane::Privacy {
                        settings_model.refresh_permissions();
                    }
                    if pane == settings::Pane::About {
                        settings_model.refresh_services();
                    }
                    settings_model.pane = pane;
                    self.settings_highlight = self.settings_pending_highlight.take();
                }
                settings::Msg::SelectPaneHit(pane, label) => {
                    // 高亮要等 SelectPane 做完刷新再盖，否则会被它清掉。
                    self.settings_pending_highlight = Some(label);
                    settings_model.search.clear();
                    return Task::done(Message::Settings(id, settings::Msg::SelectPane(pane)));
                }
                settings::Msg::SetAppearance(appearance) => {
                    self.settings.appearance = appearance;
                    apply = true;
                }
                settings::Msg::SetAccent(accent) => {
                    self.settings.accent = accent;
                    apply = true;
                }
                settings::Msg::SetWallpaper(choice) => {
                    self.settings.wallpaper = choice;
                    // 选内置浅/深/跟随外观时，清掉之前的自定义图；否则桌面仍按
                    // custom_wallpaper 画，按钮看起来没生效。
                    self.settings.custom_wallpaper = None;
                    apply = true;
                }
                settings::Msg::SetCustomWallpaper(path) => {
                    self.settings.custom_wallpaper = path;
                    apply = true;
                }
                settings::Msg::RefreshWallpapers => {
                    settings_model.refresh_wallpapers();
                }
                settings::Msg::SetTimezone(zone) => {
                    self.settings.timezone = zone.clone();
                    apply = true;
                    let detail = crate::i18n::t_fmt(
                        "已请求切换到「{}」。系统会弹一次授权，确认后生效。",
                        "Requested a switch to “{}”. Approve the authorization prompt to finish.",
                        &[zone.clone()],
                    );
                    self.request_time_change(vec!["set-timezone", zone.as_str()], &detail);
                }
                settings::Msg::SyncTime => {
                    self.request_time_change(
                        vec!["set-ntp", "true"],
                        crate::i18n::t(
                            "已请求网络校时；有 systemd 时交给 timesyncd，本系统没有 systemd 当 PID1，由 chrony 立即 step。",
                            "Requested network time sync; timesyncd handles it with systemd, chrony steps it here (no systemd as PID 1).",
                        ),
                    );
                }
                settings::Msg::SettingsSearch(query) => {
                    settings_model.search = query;
                    self.settings_highlight = None;
                }
                settings::Msg::TimezoneQuery(query) => {
                    settings_model.tz_query = query;
                }
                settings::Msg::NtpServerChanged(value) => {
                    settings_model.ntp_server = Some(value);
                }
                settings::Msg::ManualTimeChanged(value) => {
                    settings_model.manual_time = value;
                }
                // 其余要动系统 / 写 niri 的动作先记下来，等本次借用结束后再做
                //（`settings_model` 借用着 `self.windows`，中途调 `&mut self` 会撞车）。
                settings::Msg::ToggleNtp(enabled) => {
                    ntp_change = Some(enabled);
                }
                settings::Msg::ApplyNtpServer => {
                    let server = settings_model
                        .ntp_server
                        .clone()
                        .unwrap_or_else(|| self.settings.ntp_server.clone());
                    if settings::valid_ntp_server(&server) {
                        ntp_server = Some(server);
                    } else {
                        settings_model.time_notice = Some(crate::i18n::t(
                            "服务器地址不合法：只能有字母、数字、点、横线、下划线和冒号。",
                            "Invalid server: only letters, digits, dot, dash, underscore and colon are allowed.",
                        )
                        .to_string());
                    }
                }
                settings::Msg::ApplyManualTime => {
                    match settings::parse_manual_time(&settings_model.manual_time) {
                        Ok(time) => manual_time = Some(time),
                        Err(error) => settings_model.time_notice = Some(error),
                    }
                }
                // 触控板 / 鼠标：改设置并立刻写进 niri 用户配置（15）。
                settings::Msg::SetTrackpadNaturalScroll(value) => {
                    self.settings.trackpad_natural_scroll = value;
                    input_changed = true;
                }
                settings::Msg::SetTrackpadTap(value) => {
                    self.settings.trackpad_tap = value;
                    input_changed = true;
                }
                settings::Msg::SetTrackpadClickfinger(value) => {
                    self.settings.trackpad_clickfinger = value;
                    input_changed = true;
                }
                settings::Msg::SetTrackpadDrag(value) => {
                    self.settings.trackpad_drag = value;
                    input_changed = true;
                }
                settings::Msg::SetTrackpadAccelProfile(value) => {
                    self.settings.trackpad_accel_profile = value;
                    input_changed = true;
                }
                settings::Msg::SetTrackpadSpeed(value) => {
                    self.settings.trackpad_accel_speed = value.clamp(-1.0, 1.0);
                    input_changed = true;
                }
                settings::Msg::SetMouseSpeed(value) => {
                    self.settings.mouse_accel_speed = value.clamp(-1.0, 1.0);
                    input_changed = true;
                }
                settings::Msg::SetMouseLeftHanded(value) => {
                    self.settings.mouse_left_handed = value;
                    input_changed = true;
                }
                settings::Msg::SetMouseNaturalScroll(value) => {
                    self.settings.mouse_natural_scroll = value;
                    input_changed = true;
                }
                settings::Msg::SetOutputScale(output_name, scale) => {
                    self.niri_command(aqua_niri::Command::SetOutputScale {
                        output: output_name.clone(),
                        scale,
                    });
                    self.remember_display(&output_name, |pref| pref.scale = scale);
                    apply = true;
                }
                settings::Msg::SetOutputMode(output_name, width, height, refresh_mhz) => {
                    self.niri_command(aqua_niri::Command::SetOutputMode {
                        output: output_name.clone(),
                        width,
                        height,
                        refresh_mhz,
                    });
                    self.remember_display(&output_name, |pref| {
                        pref.width = width;
                        pref.height = height;
                        pref.refresh_mhz = refresh_mhz;
                    });
                    apply = true;
                }
                settings::Msg::SetOutputPosition(output_name, x, y) => {
                    self.niri_command(aqua_niri::Command::SetOutputPosition {
                        output: output_name.clone(),
                        x,
                        y,
                    });
                    self.remember_display(&output_name, |pref| {
                        pref.x = x;
                        pref.y = y;
                    });
                    apply = true;
                }
                settings::Msg::SetOutputTransform(output_name, transform) => {
                    self.niri_command(aqua_niri::Command::SetOutputTransform {
                        output: output_name.clone(),
                        transform: transform.clone(),
                    });
                    self.remember_display(&output_name, |pref| pref.transform = transform);
                    apply = true;
                }
                settings::Msg::SetDockScale(value) => {
                    self.settings.dock_scale = value.clamp(0.75, 1.2);
                    apply = true;
                }
                settings::Msg::ToggleDockAutohide(value) => {
                    self.settings.dock_autohide = value;
                    self.dock_reveal = !value;
                    self.dock_edge = false;
                    apply = true;
                }
                settings::Msg::SetDockPosition(value) => {
                    self.settings.dock_position = value;
                    self.dock_anim.reset();
                    self.dock_hover = None;
                    self.dock_bubble = None;
                    self.dock_bubble_at = None;
                    // 换边后先露一次，免得自动隐藏状态下用户以为 Dock 没了。
                    self.dock_reveal = true;
                    apply = true;
                }
                settings::Msg::DockPin(key, pinned) => {
                    self.settings.dock_apps.retain(|known| known != &key);
                    if pinned {
                        if crate::dock::pinnable_key(&key).is_some() {
                            self.settings.dock_apps.push(key);
                        }
                    }
                    apply = true;
                }
                settings::Msg::DockMove(key, delta) => {
                    if let Some(index) = self
                        .settings
                        .dock_apps
                        .iter()
                        .position(|known| known == &key)
                    {
                        let target = index as i32 + delta;
                        if target >= 0 && (target as usize) < self.settings.dock_apps.len() {
                            self.settings.dock_apps.swap(index, target as usize);
                        }
                    }
                    apply = true;
                }
                settings::Msg::DockReset => {
                    self.settings.dock_apps = crate::dock::DEFAULT_DOCK_KEYS
                        .iter()
                        .map(|key| (*key).to_string())
                        .collect();
                    apply = true;
                }
                settings::Msg::ToggleMagnify(value) => {
                    self.settings.magnify = value;
                    // 关掉放大时把动画归零，否则手上停着的那一帧会冻在放大状态
                    if !value {
                        self.dock_anim.reset();
                    }
                    apply = true;
                }
                settings::Msg::ToggleReduceMotion(value) => {
                    self.settings.reduce_motion = value;
                    if value {
                        self.dock_anim.reset();
                        self.dock_bounce = None;
                        self.settle_window_animations();
                    }
                    apply = true;
                }
                settings::Msg::ToggleHighContrast(value) => {
                    self.settings.high_contrast = value;
                    apply = true;
                }
                settings::Msg::ToggleReduceTransparency(value) => {
                    self.settings.reduce_transparency = value;
                    apply = true;
                }
                settings::Msg::SetTextScale(percent) => {
                    // 全局字号：改完立刻把主题按新比例算一遍
                    self.settings.text_scale = percent.clamp(70, 200);
                    aqua_theme::set_text_scale(self.settings.text_scale);
                    apply = true;
                }
                settings::Msg::ToggleNotificationSound(value) => {
                    self.settings.notification_sound = value;
                    apply = true;
                }
                settings::Msg::ToggleNotificationPreview(value) => {
                    self.settings.notification_preview = value;
                    apply = true;
                }
                settings::Msg::SetLowBatteryWarn(value) => {
                    self.settings.low_battery_warn = value.min(100);
                    // 阈值变了，允许按新阈值重新提示一次。
                    self.battery_warned = false;
                    apply = true;
                }
                settings::Msg::SetAppMuted(app_name, muted) => {
                    self.settings
                        .notification_muted
                        .retain(|known| known != &app_name);
                    if muted {
                        self.settings.notification_muted.push(app_name);
                    }
                    apply = true;
                }
                settings::Msg::ToggleClock(value) => {
                    self.settings.clock_24h = value;
                    apply = true;
                }
                settings::Msg::ToggleHidden(value) => {
                    self.settings.show_hidden = value;
                    apply = true;
                }
                settings::Msg::ToggleWeather(value) => {
                    // 菜单栏尾部的天气格由 `settings.show_weather` 控制（5.7.7）。
                    self.settings.show_weather = value;
                    apply = true;
                }
                settings::Msg::SetLanguage(language) => {
                    self.set_language(language);
                    apply = true;
                }
                settings::Msg::SetIdleDim(value) => {
                    self.settings.idle_dim = value;
                    apply = true;
                }
                settings::Msg::SetIdleLock(value) => {
                    self.settings.idle_lock = value;
                    apply = true;
                }
                settings::Msg::SetIdleSuspend(value) => {
                    self.settings.idle_suspend = value;
                    apply = true;
                }
                settings::Msg::ToggleCaffeine(value) => {
                    self.settings.prevent_sleep = value;
                    apply = true;
                }
                settings::Msg::SelectSink(name) => {
                    command = Some(aqua_bridge::Command::SetDefaultSink(name));
                }
                settings::Msg::SelectSource(name) => {
                    command = Some(aqua_bridge::Command::SetDefaultSource(name));
                }
                settings::Msg::SetInputVolume(value) => {
                    // 先把滑块钉在用户拖到的位置，桥回读回来之前别弹回去。
                    settings_model.input_volume_preview = Some(value.clamp(0.0, 1.0));
                    command = Some(aqua_bridge::Command::SetInputVolume(value));
                }
                settings::Msg::ToggleInputMute => {
                    command = Some(aqua_bridge::Command::ToggleInputMute);
                }
                settings::Msg::RescanWifi => {
                    command = Some(aqua_bridge::Command::RescanWifi);
                }
                settings::Msg::RefreshPrinters => {
                    settings_model.refresh_printers();
                }
                settings::Msg::CancelPrintJobs => {
                    settings_model.cancel_print_jobs();
                }
                settings::Msg::PrinterNameChanged(value) => {
                    settings_model.printer_name = value;
                }
                settings::Msg::PrinterUriChanged(value) => {
                    settings_model.printer_uri = value;
                }
                settings::Msg::PrinterModelChanged(value) => {
                    settings_model.printer_model = value;
                }
                settings::Msg::AddPrinter => {
                    settings_model.add_printer();
                }
                settings::Msg::RemovePrinter(name) => {
                    settings_model.remove_printer(&name);
                }
                settings::Msg::SetDefaultPrinter(name) => {
                    settings_model.set_default_printer(&name);
                }
                settings::Msg::SelectWifi(ssid) => {
                    if settings_model.selected_wifi.as_deref() != Some(&ssid) {
                        settings_model.wifi_password.clear();
                    }
                    settings_model.selected_wifi = Some(ssid);
                }
                settings::Msg::WifiPasswordChanged(password) => {
                    settings_model.wifi_password = password;
                }
                settings::Msg::ConnectWifi => {
                    if let Some(ssid) = settings_model.selected_wifi.clone() {
                        let password = (!settings_model.wifi_password.is_empty())
                            .then(|| settings_model.wifi_password.clone());
                        command = Some(aqua_bridge::Command::ConnectWifi { ssid, password });
                    }
                }
                settings::Msg::DisconnectWifi => {
                    let ssid = self.bridge.network.ssid.clone();
                    if !ssid.is_empty() {
                        command = Some(aqua_bridge::Command::DisconnectWifi(ssid));
                    }
                }
                settings::Msg::ForgetWifi(ssid) => {
                    if settings_model.selected_wifi.as_deref() == Some(ssid.as_str()) {
                        settings_model.selected_wifi = None;
                        settings_model.wifi_password.clear();
                    }
                    settings_model.network_notice = None;
                    command = Some(aqua_bridge::Command::ForgetWifi(ssid));
                }
                settings::Msg::NetworkForm(key) => {
                    settings_model.network_form = key;
                    settings_model.network_notice = None;
                }
                settings::Msg::HiddenSsidChanged(value) => {
                    settings_model.hidden_ssid = value;
                    settings_model.network_notice = None;
                }
                settings::Msg::HiddenSecurityChanged(security) => {
                    settings_model.hidden_security = security;
                    settings_model.network_notice = None;
                }
                settings::Msg::HiddenPasswordChanged(value) => {
                    settings_model.hidden_password = value;
                    settings_model.network_notice = None;
                }
                settings::Msg::ConnectHiddenWifi => {
                    let ssid = settings_model.hidden_ssid.trim().to_string();
                    let password = settings_model.hidden_password.clone();
                    let security = settings_model.hidden_security;
                    match aqua_bridge::netcfg::validate_ssid(&ssid).and_then(|()| {
                        aqua_bridge::netcfg::validate_wifi_secret(security, &password)
                    }) {
                        Ok(()) => {
                            settings_model.network_notice = None;
                            command = Some(aqua_bridge::Command::ConnectHiddenWifi {
                                ssid,
                                password,
                                security,
                            });
                        }
                        Err(error) => {
                            settings_model.network_notice = Some(error.to_string());
                        }
                    }
                }
                settings::Msg::EapSsidChanged(value) => {
                    settings_model.eap_ssid = value;
                    settings_model.network_notice = None;
                }
                settings::Msg::EapMethodChanged(value) => {
                    settings_model.eap_method = value;
                    settings_model.network_notice = None;
                }
                settings::Msg::EapIdentityChanged(value) => {
                    settings_model.eap_identity = value;
                    settings_model.network_notice = None;
                }
                settings::Msg::EapPasswordChanged(value) => {
                    settings_model.eap_password = value;
                    settings_model.network_notice = None;
                }
                settings::Msg::EapCaCertChanged(value) => {
                    settings_model.eap_ca_cert = value;
                    settings_model.network_notice = None;
                }
                settings::Msg::ConnectEnterpriseWifi => {
                    let config = aqua_bridge::netcfg::EnterpriseWifi {
                        ssid: settings_model.eap_ssid.trim().to_string(),
                        eap: settings_model.eap_method.clone(),
                        identity: settings_model.eap_identity.trim().to_string(),
                        password: settings_model.eap_password.clone(),
                        ca_cert: settings_model.eap_ca_cert.trim().to_string(),
                        phase2: if settings_model.eap_method.eq_ignore_ascii_case("peap") {
                            "mschapv2".into()
                        } else if settings_model.eap_method.eq_ignore_ascii_case("ttls") {
                            "pap".into()
                        } else {
                            String::new()
                        },
                    };
                    match config.validate() {
                        Ok(()) => {
                            settings_model.network_notice = None;
                            command = Some(aqua_bridge::Command::ConnectEnterpriseWifi(config));
                        }
                        Err(error) => {
                            settings_model.network_notice = Some(error.to_string());
                        }
                    }
                }
                settings::Msg::VpnImportPathChanged(value) => {
                    settings_model.vpn_import_path = value;
                    settings_model.network_notice = None;
                }
                settings::Msg::ImportVpn => {
                    let path = settings_model.vpn_import_path.trim().to_string();
                    match aqua_bridge::netcfg::validate_import_path(&path) {
                        Ok(()) => {
                            settings_model.network_notice = None;
                            settings_model.vpn_import_path.clear();
                            command = Some(aqua_bridge::Command::ImportVpn(path));
                        }
                        Err(error) => {
                            settings_model.network_notice = Some(error.to_string());
                        }
                    }
                }
                settings::Msg::WgNameChanged(value) => {
                    settings_model.wg_name = value;
                    settings_model.network_notice = None;
                }
                settings::Msg::WgPrivateKeyChanged(value) => {
                    settings_model.wg_private_key = value;
                    settings_model.network_notice = None;
                }
                settings::Msg::WgAddressChanged(value) => {
                    settings_model.wg_address = value;
                    settings_model.network_notice = None;
                }
                settings::Msg::WgPeerKeyChanged(value) => {
                    settings_model.wg_peer_key = value;
                    settings_model.network_notice = None;
                }
                settings::Msg::WgEndpointChanged(value) => {
                    settings_model.wg_endpoint = value;
                    settings_model.network_notice = None;
                }
                settings::Msg::WgAllowedIpsChanged(value) => {
                    settings_model.wg_allowed_ips = value;
                    settings_model.network_notice = None;
                }
                settings::Msg::AddWireGuard => {
                    let spec = aqua_bridge::netcfg::WireGuardSpec {
                        name: settings_model.wg_name.trim().to_string(),
                        private_key: settings_model.wg_private_key.trim().to_string(),
                        address: settings_model.wg_address.trim().to_string(),
                        peer_public_key: settings_model.wg_peer_key.trim().to_string(),
                        endpoint: settings_model.wg_endpoint.trim().to_string(),
                        allowed_ips: settings_model.wg_allowed_ips.trim().to_string(),
                        keepalive: 25,
                        dns: String::new(),
                    };
                    match spec.validate() {
                        Ok(()) => {
                            settings_model.network_notice = None;
                            command = Some(aqua_bridge::Command::AddWireGuard(spec));
                        }
                        Err(error) => {
                            settings_model.network_notice = Some(error.to_string());
                        }
                    }
                }
                settings::Msg::OpenPortalLogin => {
                    settings_model.network_notice = None;
                    command = Some(aqua_bridge::Command::OpenPortalLogin);
                }
                settings::Msg::ScanBluetooth => {
                    command = Some(aqua_bridge::Command::ScanBluetooth);
                }
                settings::Msg::SelectBluetooth(mac) => {
                    settings_model.selected_bluetooth = Some(mac);
                }
                settings::Msg::ConnectBluetooth => {
                    if let Some(mac) = settings_model.selected_bluetooth.clone() {
                        command = Some(aqua_bridge::Command::ConnectBluetooth(mac));
                    }
                }
                settings::Msg::DisconnectBluetooth => {
                    if let Some(mac) = settings_model.selected_bluetooth.clone() {
                        command = Some(aqua_bridge::Command::DisconnectBluetooth(mac));
                    }
                }
                settings::Msg::ForgetBluetooth => {
                    if let Some(mac) = settings_model.selected_bluetooth.clone() {
                        settings_model.selected_bluetooth = None;
                        command = Some(aqua_bridge::Command::BluetoothForget(mac));
                    }
                }
                settings::Msg::VpnNameChanged(name) => {
                    settings_model.vpn_name = name;
                    settings_model.network_notice = None;
                }
                settings::Msg::ConnectVpn => {
                    match aqua_bridge::netcfg::validate_vpn_name(&settings_model.vpn_name) {
                        Ok(()) => {
                            settings_model.network_notice = None;
                            let name = settings_model.vpn_name.trim().to_string();
                            command = Some(aqua_bridge::Command::ConnectVpn(name));
                        }
                        Err(error) => {
                            settings_model.network_notice = Some(error.to_string());
                        }
                    }
                }
                settings::Msg::DisconnectVpn => {
                    match aqua_bridge::netcfg::validate_vpn_name(&settings_model.vpn_name) {
                        Ok(()) => {
                            settings_model.network_notice = None;
                            let name = settings_model.vpn_name.trim().to_string();
                            command = Some(aqua_bridge::Command::DisconnectVpn(name));
                        }
                        Err(error) => {
                            settings_model.network_notice = Some(error.to_string());
                        }
                    }
                }
                settings::Msg::HotspotSsidChanged(ssid) => {
                    settings_model.hotspot_ssid = ssid;
                    settings_model.network_notice = None;
                }
                settings::Msg::HotspotPasswordChanged(password) => {
                    settings_model.hotspot_password = password;
                    settings_model.network_notice = None;
                }
                settings::Msg::StartHotspot => {
                    match aqua_bridge::netcfg::validate_hotspot(
                        &settings_model.hotspot_ssid,
                        &settings_model.hotspot_password,
                    ) {
                        Ok(()) => {
                            settings_model.network_notice = None;
                            command = Some(aqua_bridge::Command::StartHotspot {
                                ssid: settings_model.hotspot_ssid.trim().to_string(),
                                password: settings_model.hotspot_password.clone(),
                            });
                        }
                        Err(error) => {
                            settings_model.network_notice = Some(error.to_string());
                        }
                    }
                }
                settings::Msg::StopHotspot => {
                    settings_model.network_notice = None;
                    command = Some(aqua_bridge::Command::StopHotspot);
                }
                settings::Msg::StaticInterfaceChanged(interface) => {
                    settings_model.static_interface = interface;
                    settings_model.network_notice = None;
                }
                settings::Msg::StaticAddressChanged(address) => {
                    settings_model.static_address = address;
                    settings_model.network_notice = None;
                }
                settings::Msg::StaticPrefixChanged(prefix) => {
                    settings_model.static_prefix = prefix;
                    settings_model.network_notice = None;
                }
                settings::Msg::StaticGatewayChanged(gateway) => {
                    settings_model.static_gateway = gateway;
                    settings_model.network_notice = None;
                }
                settings::Msg::StaticDnsChanged(dns) => {
                    settings_model.static_dns = dns;
                    settings_model.network_notice = None;
                }
                settings::Msg::ApplyStaticIpv4 => {
                    let interface = settings_model.static_interface.trim().to_string();
                    let prefix = settings_model.static_prefix.trim().parse::<u8>();
                    if interface.is_empty() {
                        settings_model.network_notice = Some("先填网卡名（例如 enp3s0）".into());
                    } else {
                        match prefix {
                            Ok(prefix) => {
                                let config = aqua_bridge::netcfg::StaticIpv4 {
                                    address: settings_model.static_address.trim().to_string(),
                                    prefix,
                                    gateway: settings_model.static_gateway.trim().to_string(),
                                    dns: settings_model.static_dns.trim().to_string(),
                                };
                                match config.validate() {
                                    Ok(()) => {
                                        settings_model.network_notice = None;
                                        command = Some(aqua_bridge::Command::SetStaticIpv4 {
                                            interface,
                                            address: config.address,
                                            prefix,
                                            gateway: config.gateway,
                                            dns: config.dns,
                                        });
                                    }
                                    Err(error) => {
                                        settings_model.network_notice = Some(error.to_string());
                                    }
                                }
                            }
                            Err(_) => {
                                settings_model.network_notice = Some("前缀要是 1–32 的数字".into());
                            }
                        }
                    }
                }
                settings::Msg::ClearStaticIpv4 => {
                    let interface = settings_model.static_interface.trim().to_string();
                    if interface.is_empty() {
                        settings_model.network_notice = Some("先填网卡名（例如 enp3s0）".into());
                    } else {
                        settings_model.network_notice = None;
                        command = Some(aqua_bridge::Command::ClearStaticIpv4(interface));
                    }
                }
                settings::Msg::ToggleProxy(enabled) => {
                    self.settings.proxy_enabled = enabled;
                    apply = true;
                    settings_model.proxy_notice =
                        Some(match settings::apply_proxy(&self.settings) {
                            Ok(()) if enabled => t(
                                "已写入系统代理；新打开的应用会读取这套设置。",
                                "System proxy written; newly launched apps will pick it up.",
                            )
                            .to_string(),
                            Ok(()) => t("系统代理已关闭。", "System proxy is off.").to_string(),
                            Err(error) => error,
                        });
                }
                settings::Msg::ProxyHttpChanged(value) => {
                    self.settings.proxy_http = value;
                    settings_model.proxy_notice = None;
                }
                settings::Msg::ProxyHttpsChanged(value) => {
                    self.settings.proxy_https = value;
                    settings_model.proxy_notice = None;
                }
                settings::Msg::ProxySocksChanged(value) => {
                    self.settings.proxy_socks = value;
                    settings_model.proxy_notice = None;
                }
                settings::Msg::ProxyIgnoreChanged(value) => {
                    self.settings.proxy_ignore = value;
                    settings_model.proxy_notice = None;
                }
                settings::Msg::ApplyProxy => {
                    self.settings.proxy_enabled = true;
                    apply = true;
                    settings_model.proxy_notice =
                        Some(match settings::apply_proxy(&self.settings) {
                            Ok(()) => t(
                                "已写入系统代理；新打开的应用会读取这套设置。",
                                "System proxy written; newly launched apps will pick it up.",
                            )
                            .to_string(),
                            Err(error) => error,
                        });
                }
                settings::Msg::SetPowerMode(mode) => {
                    command = Some(aqua_bridge::Command::SetPowerMode(mode));
                }
                settings::Msg::RecordShortcut(action) => {
                    self.shortcut_recording = Some(action);
                }
                settings::Msg::ClearShortcut(action) => {
                    self.shortcut_recording = None;
                    self.settings.shortcuts.set(action, None);
                    apply = true;
                }
                settings::Msg::ResetShortcuts => {
                    self.shortcut_recording = None;
                    self.settings.shortcuts = crate::keymap::Keymap::preset();
                    apply = true;
                }
                settings::Msg::SetXkbLayout(value) => {
                    self.settings.xkb_layout = crate::config::sanitize_xkb(&value);
                    self.settings.input_notice = None;
                }
                settings::Msg::SetXkbVariant(value) => {
                    self.settings.xkb_variant = crate::config::sanitize_xkb(&value);
                    self.settings.input_notice = None;
                }
                settings::Msg::SetXkbOptions(value) => {
                    self.settings.xkb_options = value;
                    self.settings.input_notice = None;
                }
                settings::Msg::SetImeEnabled(on) => {
                    self.settings.ime_enabled = on;
                    self.settings.input_notice = None;
                }
                settings::Msg::SetImeSources(value) => {
                    self.settings.ime_sources = crate::config::sanitize_xkb(&value);
                    self.settings.input_notice = None;
                }
                settings::Msg::ApplyInputSettings => {
                    // 布局与输入法一起写：niri 的 config.kdl + fcitx5 的 profile。
                    let notice = match crate::niri_input::apply(&self.settings) {
                        Ok(path) => {
                            crate::niri_input::write_ime_profile(&self.settings).ok();
                            // fcitx5 只在启动时读 profile；能重启就重启，
                            // 起不来（没装 / 没在跑）也不影响布局已经生效。
                            crate::ime::restart(self.settings.ime_enabled);
                            crate::i18n::t_fmt(
                                "已写入 {}，niri 会自动重载。",
                                "Written to {}; niri reloads automatically.",
                                &[path.display().to_string()],
                            )
                        }
                        Err(error) => {
                            format!("{}：{error}", crate::i18n::t("应用失败", "Failed to apply"))
                        }
                    };
                    self.settings.input_notice = Some(notice);
                    apply = true;
                }
                settings::Msg::OpenImeSettings => {
                    let _ = std::process::Command::new("fcitx5-configtool").spawn();
                    self.settings.input_notice = Some(
                        crate::i18n::t(
                            "已尝试打开 fcitx5 配置工具；没反应说明没装 fcitx5-configtool。",
                            "Tried to open the fcitx5 config tool; nothing happening means it isn't installed.",
                        )
                        .to_string(),
                    );
                }
                settings::Msg::ToggleRecording => {
                    // 范围与音频在开录前定好：`window` = 当前前台真实窗口，
                    // `window:<id>` = 设置页里点「选择窗口」拾到的那一扇。
                    if self.bridge.record.phase == aqua_bridge::RecordPhase::Stopped {
                        match record_scope(&self.settings, &self.niri.windows) {
                            Ok(target) => {
                                settings_model.record_notice = None;
                                command = Some(aqua_bridge::Command::StartRecording {
                                    directory: recording_directory(&self.settings),
                                    target: Some(target),
                                    audio: record_audio_choice(&self.settings),
                                });
                            }
                            // 选的窗口已经关掉/没上屏：说清楚，不要偷偷改录整屏。
                            Err(message) => settings_model.record_notice = Some(message),
                        }
                    } else {
                        command = Some(aqua_bridge::Command::StopRecording);
                    }
                }
                settings::Msg::TogglePauseRecording => {
                    command = Some(aqua_bridge::Command::TogglePauseRecording);
                }
                settings::Msg::RecordTargetChanged(value) => {
                    settings_model.record_target = value.clone();
                    settings_model.record_picking = false;
                    self.settings.record_target = value;
                    apply = true;
                }
                settings::Msg::RecordAudioChanged(value) => {
                    settings_model.record_audio = value.clone();
                    self.settings.record_audio = value;
                    apply = true;
                    if self.settings.record_audio == "device"
                        && settings_model.record_devices.is_empty()
                    {
                        settings_model.record_devices = aqua_bridge::record_sources();
                    }
                }
                settings::Msg::RecordAudioDeviceChanged(device) => {
                    settings_model.record_audio_device = device.clone();
                    self.settings.record_audio_device = device;
                    apply = true;
                }
                settings::Msg::RecordPickWindow => {
                    settings_model.record_picking = true;
                    niri_command = Some(aqua_niri::Command::PickWindow);
                }
                settings::Msg::RefreshRecordDevices => {
                    settings_model.record_devices = aqua_bridge::record_sources();
                }
                settings::Msg::SetWindowPlacement(value) => {
                    let value = if value == "tiling" {
                        "tiling"
                    } else {
                        "floating"
                    };
                    self.settings.window_placement = value.to_string();
                    // 立刻把现有窗口摆到新一层。这一轮只带一条（消息只有一个
                    // 命令位），剩下的靠新窗口路径在下一轮快照里补齐；重复设同一层
                    // 是幂等的，不会来回抖。
                    let floating = value != "tiling";
                    if let Some(window) = self
                        .niri
                        .windows
                        .iter()
                        .find(|window| window.floating != floating)
                    {
                        niri_command = Some(aqua_niri::Command::SetWindowFloating {
                            id: window.id,
                            floating,
                        });
                    }
                    apply = true;
                }
                settings::Msg::RevokePermission(app_id, capability) => {
                    let mut store = aqua_bridge::permissions::Store::load();
                    match store.revoke(&app_id, &capability) {
                        Ok(_) => settings_model.refresh_permissions(),
                        Err(err) => eprintln!("[settings] 撤销权限失败：{err}"),
                    }
                    // 刚撤销的授权要立刻反映到 portal 侧：它每次都重新读盘，
                    // 不需要额外通知；这里只要把设置页的列表刷新。
                }
                settings::Msg::Reset => {
                    // 一键立即恢复语言、Dock、外观太狠：先问一句。
                    self.confirm = Some(Confirm {
                        title: crate::i18n::t("重置所有设置？", "Reset all settings?").to_string(),
                        body: crate::i18n::t(
                            "语言、Dock、外观、快捷键等都会恢复默认。这个操作不能撤销。",
                            "Language, Dock, appearance, shortcuts and more will return to their defaults. This can’t be undone.",
                        )
                        .to_string(),
                        action: ConfirmAction::ResetSettings,
                    });
                }
                settings::Msg::RevealConfig => reveal = true,
                // 账户（第 3 节）：显示名只影响 Aqua 的锁屏/菜单栏，密码走 PAM。
                settings::Msg::SetDisplayDraft(value) => {
                    settings_model.display_name = value;
                    settings_model.pwd_notice = None;
                }
                settings::Msg::SaveDisplayName => {
                    let value = settings_model.display_name.trim().to_string();
                    if value.chars().count() > 64 {
                        settings_model.pwd_notice = Some(
                            crate::i18n::t(
                                "显示名最多 64 个字符。",
                                "Display name is limited to 64 characters.",
                            )
                            .to_string(),
                        );
                    } else {
                        self.settings.account.display = value;
                        apply = true;
                        settings_model.pwd_notice = Some(
                            crate::i18n::t("显示名已保存。", "Display name saved.").to_string(),
                        );
                    }
                }
                settings::Msg::PwdCurrent(value) => {
                    settings_model.pwd_current = value;
                    settings_model.pwd_notice = None;
                }
                settings::Msg::PwdNew(value) => {
                    settings_model.pwd_new = value;
                    settings_model.pwd_notice = None;
                }
                settings::Msg::PwdConfirm(value) => {
                    settings_model.pwd_confirm = value;
                    settings_model.pwd_notice = None;
                }
                settings::Msg::ApplyPassword => {
                    if settings_model.pwd_busy {
                        // 已经在等桥回话，忽略连点（PAM 改密不能排队重放）。
                    } else if settings_model.pwd_current.is_empty() {
                        settings_model.pwd_notice = Some(
                            crate::i18n::t(
                                "先输入当前密码。",
                                "Enter your current password first.",
                            )
                            .to_string(),
                        );
                    } else if settings_model.pwd_new.chars().count() < 4 {
                        settings_model.pwd_notice = Some(
                            crate::i18n::t(
                                "新密码至少 4 个字符。",
                                "The new password needs at least 4 characters.",
                            )
                            .to_string(),
                        );
                    } else if settings_model.pwd_new != settings_model.pwd_confirm {
                        settings_model.pwd_notice = Some(
                            crate::i18n::t(
                                "两次输入的新密码不一致。",
                                "The new passwords don't match.",
                            )
                            .to_string(),
                        );
                    } else {
                        settings_model.pwd_busy = true;
                        settings_model.pwd_notice =
                            Some(crate::i18n::t("正在写入…", "Applying…").to_string());
                        let current = settings_model.pwd_current.clone();
                        let new = settings_model.pwd_new.clone();
                        command = Some(aqua_bridge::Command::ChangePassword { current, new });
                    }
                }
                settings::Msg::ScreenshotDir(value) => {
                    settings_model.screenshot_dir = value;
                    settings_model.save_dirs_notice = None;
                }
                settings::Msg::RecordingDir(value) => {
                    settings_model.recording_dir = value;
                    settings_model.save_dirs_notice = None;
                }
                settings::Msg::SaveSaveDirs => {
                    let validate = |raw: &str| -> Result<String, String> {
                        let value = raw.trim();
                        if value.chars().count() > 4096 || value.contains('\n') {
                            return Err(crate::i18n::t(
                                "路径太长或包含换行，不能保存。",
                                "Path is too long or contains a newline.",
                            )
                            .to_string());
                        }
                        if value.is_empty() || value.starts_with('/') || value.starts_with("~/") {
                            Ok(value.to_string())
                        } else {
                            Err(crate::i18n::t(
                                "路径必须从 / 或 ~/ 开始，不能保存。",
                                "Path must start with / or ~/.",
                            )
                            .to_string())
                        }
                    };
                    match (
                        validate(&settings_model.screenshot_dir),
                        validate(&settings_model.recording_dir),
                    ) {
                        (Ok(shots), Ok(records)) => {
                            self.settings.screenshot_dir = shots;
                            self.settings.recording_dir = records;
                            apply = true;
                            settings_model.save_dirs_notice = Some(
                                crate::i18n::t("保存位置已更新。", "Save locations updated.")
                                    .to_string(),
                            );
                        }
                        (Err(message), _) | (_, Err(message)) => {
                            settings_model.save_dirs_notice = Some(message);
                        }
                    }
                }
                settings::Msg::ToggleAutostart(file, enabled) => {
                    match crate::autostart::set_enabled(&file, enabled) {
                        Ok(()) => {
                            settings_model.refresh_autostart();
                            settings_model.autostart_notice = Some(
                                crate::i18n::t("登录项已更新。", "Login item updated.").to_string(),
                            );
                        }
                        Err(message) => settings_model.autostart_notice = Some(message),
                    }
                }
                settings::Msg::RemoveAutostart(file) => match crate::autostart::remove(&file) {
                    Ok(()) => {
                        settings_model.refresh_autostart();
                        settings_model.autostart_notice =
                            Some(crate::i18n::t("已移除。", "Removed.").to_string());
                    }
                    Err(message) => settings_model.autostart_notice = Some(message),
                },
                settings::Msg::RefreshAutostart => settings_model.refresh_autostart(),
                settings::Msg::PickDefaultApp(index) => {
                    if index < crate::default_apps::CATEGORIES.len() {
                        settings_model.default_app_pick = Some(index);
                        settings_model.default_apps_notice = None;
                    }
                }
                settings::Msg::CloseDefaultPicker => settings_model.default_app_pick = None,
                settings::Msg::RunDoctor => {
                    let output = std::process::Command::new("aqua-doctor")
                        .arg("--quiet")
                        .output();
                    settings_model.doctor_notice = Some(match output {
                        Ok(output) => {
                            let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
                            let stderr = String::from_utf8_lossy(&output.stderr);
                            if !stderr.trim().is_empty() {
                                if !text.trim().is_empty() {
                                    text.push('\n');
                                }
                                text.push_str(stderr.trim());
                            }
                            if text.trim().is_empty() {
                                if output.status.success() {
                                    crate::i18n::t(
                                        "全部检查通过（aqua-doctor --quiet）。",
                                        "All checks passed (aqua-doctor --quiet).",
                                    )
                                    .to_string()
                                } else {
                                    format!(
                                        "aqua-doctor 退出码 {}，但没有输出 FAIL 行。",
                                        output.status.code().unwrap_or(-1)
                                    )
                                }
                            } else {
                                let mut text = text.trim().to_string();
                                if text.chars().count() > 4000 {
                                    text = text.chars().take(4000).collect::<String>()
                                        + "\n…（输出已截断）";
                                }
                                text
                            }
                        }
                        Err(error) => {
                            format!("找不到 aqua-doctor（{error}）；它只在 Aqua 镜像里安装。")
                        }
                    });
                }
                // ── 软件更新 ─────────────────────────────────────
                //
                // 状态都在 `self.update` 上；这里只做「改状态 + 丢后台任务」，
                // 真正的网络、解包、提权在 `jobs` 和 `update` 里。
                settings::Msg::UpdateUrlDraft(value) => self.update.url_draft = value,
                settings::Msg::UpdateMirrorDraft(value) => self.update.mirror_draft = value,
                settings::Msg::SaveUpdateConfig => {
                    let draft = self.update.url_draft.trim().to_string();
                    if !draft.is_empty() {
                        self.update.config.manifest_url = draft;
                    }
                    self.update.url_draft.clear();
                    // 镜像前缀和地址不一样：空就是「真的去掉前缀」，
                    // 所以草稿一开始就等于配置值（见 `update::View::load`）。
                    self.update.config.mirror = self.update.mirror_draft.trim().to_string();
                    self.update.notice = Some(match self.update.config.save() {
                        Ok(()) => {
                            crate::i18n::t("更新服务器已保存。", "Update server saved.").to_string()
                        }
                        Err(error) => error,
                    });
                }
                settings::Msg::ToggleAutoUpdate(value) => {
                    self.update.config.auto_check = value;
                    self.update.notice = self.update.config.save().err();
                }
                settings::Msg::SetUpdateChannel(channel) => {
                    self.update.config.channel = channel;
                    self.update.notice = self.update.config.save().err();
                    // 换通道要重新看清单：稳定版可能根本没这一版。
                    if !self.update.config.manifest_url.is_empty() {
                        self.start_update_check();
                    }
                }
                settings::Msg::UpdateCheck => self.start_update_check(),
                settings::Msg::UpdateDownload => {
                    if let Some(manifest) = self.update.availability.manifest().cloned() {
                        let token = crate::jobs::next_token();
                        self.update.token = token;
                        self.update.phase = crate::update::Phase::Downloading;
                        self.update.received = 0;
                        self.update.total = manifest.rootfs_size.unwrap_or(0);
                        self.update.notice = None;
                        if !crate::jobs::spawn_update_download(token, manifest) {
                            self.update.phase = crate::update::Phase::Idle;
                            self.update.notice = Some(
                                crate::i18n::t("起不了下载线程。", "Could not start the download.")
                                    .to_string(),
                            );
                        }
                    }
                }
                settings::Msg::UpdateInstall => {
                    // 用清单版本算出来的路径，不用「盘上最新的那个包」：
                    // 后者可能是上一版留下的，装错了要回滚一次才知道。
                    let expected = self
                        .update
                        .availability
                        .manifest()
                        .map(crate::update::bundle_path);
                    match expected.filter(|path| path.exists()) {
                        Some(bundle) => {
                            let token = crate::jobs::next_token();
                            self.update.token = token;
                            self.update.phase = crate::update::Phase::Installing;
                            self.update.notice = None;
                            if !crate::jobs::spawn_update_install(token, bundle) {
                                self.update.phase = crate::update::Phase::Idle;
                                self.update.notice = Some(
                                    crate::i18n::t(
                                        "起不了安装线程。",
                                        "Could not start the install.",
                                    )
                                    .to_string(),
                                );
                            }
                        }
                        None => {
                            self.update.notice = Some(
                                crate::i18n::t(
                                    "这个版本的更新包不在盘上，先下载。",
                                    "This version’s package isn’t on disk yet — download it first.",
                                )
                                .to_string(),
                            );
                        }
                    }
                }
                settings::Msg::UpdateRollback(name) => {
                    let token = crate::jobs::next_token();
                    self.update.token = token;
                    self.update.phase = crate::update::Phase::Installing;
                    self.update.notice =
                        Some(crate::i18n::t("正在回滚…", "Rolling back…").to_string());
                    if !crate::jobs::spawn_update_rollback(token, name) {
                        self.update.phase = crate::update::Phase::Idle;
                        self.update.notice = Some(
                            crate::i18n::t("起不了回滚线程。", "Could not start the rollback.")
                                .to_string(),
                        );
                    }
                }
                settings::Msg::RefreshUpdate => {
                    self.update.refresh_local();
                    self.update.notice =
                        Some(crate::i18n::t("列表已刷新。", "List refreshed.").to_string());
                }
                settings::Msg::InstallPackage(path) => {
                    let token = crate::jobs::next_token();
                    self.update.token = token;
                    self.update.notice = Some(format!(
                        "{}：{}",
                        crate::i18n::t("正在安装", "Installing"),
                        path.display()
                    ));
                    if !crate::jobs::spawn_app_install(token, path) {
                        self.update.notice = Some(
                            crate::i18n::t("起不了安装线程。", "Could not start the install.")
                                .to_string(),
                        );
                    }
                }
                settings::Msg::UninstallApp(app) => {
                    let token = crate::jobs::next_token();
                    self.update.token = token;
                    self.update.notice = Some(format!(
                        "{}：{}",
                        crate::i18n::t("正在卸载", "Uninstalling"),
                        app.name
                    ));
                    if !crate::jobs::spawn_app_uninstall(token, app) {
                        self.update.notice = Some(
                            crate::i18n::t("起不了卸载线程。", "Could not start the uninstall.")
                                .to_string(),
                        );
                    }
                }
                settings::Msg::ChooseDefaultApp(desktop_id) => {
                    if let Some(index) = settings_model.default_app_pick
                        && let Some(category) = crate::default_apps::CATEGORIES.get(index)
                    {
                        if let Some(path) = crate::default_apps::user_path() {
                            match crate::default_apps::set_default(&path, category, &desktop_id) {
                                Ok(()) => {
                                    settings_model.refresh_default_apps();
                                    settings_model.default_app_pick = None;
                                    settings_model.default_apps_notice = Some(
                                        crate::i18n::t("默认应用已更新。", "Default app updated.")
                                            .to_string(),
                                    );
                                }
                                Err(message) => settings_model.default_apps_notice = Some(message),
                            }
                        } else {
                            settings_model.default_apps_notice =
                                Some("找不到 ~/.config，无法写 mimeapps.list".to_string());
                        }
                    }
                }
            }
        }

        // 触控板 / 鼠标写 niri 配置，和设置落盘分开：写失败不影响设置本身。
        if input_changed {
            self.apply_input_settings();
            apply = true;
        }
        if let Some(enabled) = ntp_change {
            self.settings.ntp_enabled = enabled;
            apply = true;
            self.request_ntp_change(enabled);
            time_notice = Some(if enabled {
                crate::i18n::t(
                    "已请求打开网络时间；有 systemd 时交给 timesyncd，否则让 chrony 上线。",
                    "Requested network time on; timesyncd with systemd, otherwise chrony goes online.",
                )
                .to_string()
            } else {
                crate::i18n::t(
                    "已请求关闭网络时间；现在可以在下面手动设置时间。",
                    "Requested network time off; you can now set the time manually below.",
                )
                .to_string()
            });
        }
        if let Some(server) = ntp_server {
            self.settings.ntp_server = server.clone();
            apply = true;
            self.request_ntp_server(&server);
            time_notice = Some(crate::i18n::t_fmt(
                "已请求把 NTP 服务器设为「{}」。",
                "Requested NTP server “{}”.",
                &[server],
            ));
        }
        if let Some(time) = manual_time {
            self.settings.ntp_enabled = false;
            apply = true;
            self.request_time_change(
                vec!["set-time", time.as_str()],
                &crate::i18n::t_fmt(
                    "已请求把系统时间设为 {}。",
                    "Requested system time {}.",
                    &[time.clone()],
                ),
            );
            time_notice = Some(crate::i18n::t_fmt(
                "已请求设置时间为 {}；需要授权，失败时会提示原因。",
                "Requested setting the time to {}; approve the prompt to finish.",
                &[time],
            ));
        }
        if time_notice.is_some() || ntp_change.is_some() {
            if let Some(model) = self.windows.iter_mut().find(|model| model.id == id)
                && let apps::Content::Settings(settings_model) = &mut model.content
            {
                if let Some(notice) = time_notice {
                    settings_model.time_notice = Some(notice);
                }
                settings_model.refresh_time_status();
            }
        }
        if apply {
            self.apply_settings();
        }
        if let Some(niri_command) = niri_command {
            self.niri_command(niri_command);
        }
        if let Some(command) = command {
            self.bridge_command(command);
        }
        if reveal {
            self.open_finder_at(crate::config::config_dir());
        }
        Task::none()
    }

    fn editor_event(&mut self, id: u64, msg: crate::apps::editor::Msg) -> Task<Message> {
        use crate::apps::editor::Msg;

        let mut new_window = false;
        let mut closed = false;
        let mut cancelled_quit = false;
        let mut clipboard: Option<Task<Message>> = None;
        let mut overwrite: Option<std::path::PathBuf> = None;
        // 退出正挂起时又弹了「存储为」：用户点取消就等于放弃这次 ⌘Q，
        // 不清标记的话，下次关这扇窗会莫名其妙把整个应用退掉。
        let quit_pending = self.pending_quit.is_some();

        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            let Some(editor) = model.content.editor_mut() else {
                return Task::none();
            };

            match msg {
                Msg::Edit(action) => {
                    let is_edit = action.is_edit();
                    editor.content.perform(action);
                    if is_edit {
                        editor.edited();
                    }
                }
                Msg::New => new_window = true,
                Msg::Open => editor.open_sheet(),
                Msg::Save => {
                    if editor.path.is_some() {
                        editor.save();
                    } else {
                        editor.save_sheet();
                    }
                }
                Msg::SaveAs => editor.save_sheet(),
                Msg::Sheet(sheet_msg) => {
                    if quit_pending && matches!(&sheet_msg, crate::apps::sheet::Msg::Cancel) {
                        cancelled_quit = true;
                    }
                    editor.sheet_message(sheet_msg);
                }
                Msg::CloseSheet => editor.sheet = None,
                Msg::RequestClose => {
                    editor.request_close();
                }
                Msg::ConfirmSave => editor.confirm_save(),
                Msg::ConfirmDiscard => editor.confirm_discard(),
                Msg::ConfirmCancel => {
                    editor.confirm_close = false;
                    cancelled_quit = true;
                }
                Msg::Undo => {
                    editor
                        .content
                        .perform(text_editor::Action::Edit(text_editor::Edit::Undo));
                    editor.dirty = true;
                }
                Msg::Redo => {
                    editor
                        .content
                        .perform(text_editor::Action::Edit(text_editor::Edit::Redo));
                    editor.dirty = true;
                }
                Msg::SelectAll => {
                    editor.content.perform(text_editor::Action::SelectAll);
                }
                Msg::ToggleFind => {
                    editor.find_open = !editor.find_open;
                    if !editor.find_open {
                        editor.status = None;
                    }
                }
                Msg::ToggleGoto => {
                    editor.goto_open = !editor.goto_open;
                    if !editor.goto_open {
                        editor.status = None;
                    }
                }
                Msg::GotoChanged(value) => editor.goto = value,
                Msg::GotoCommit => editor.goto_line(),
                Msg::CycleEncoding => editor.cycle_encoding(),
                Msg::FindChanged(value) => editor.find = value,
                Msg::FindNext => editor.find_next(false),
                Msg::FindPrevious => editor.find_next(true),
                Msg::ReplaceChanged(value) => editor.replace = value,
                Msg::ReplaceAll => editor.replace_all(),
                Msg::Cut => {
                    if let Some(selection) = editor.content.selection() {
                        clipboard = Some(iced::clipboard::write(selection).discard());
                        editor
                            .content
                            .perform(text_editor::Action::Edit(text_editor::Edit::Delete));
                        editor.dirty = true;
                    }
                }
                Msg::Copy => {
                    if let Some(selection) = editor.content.selection() {
                        clipboard = Some(iced::clipboard::write(selection).discard());
                    }
                }
                Msg::PasteText(text) => {
                    editor
                        .content
                        .perform(text_editor::Action::Edit(text_editor::Edit::Paste(
                            std::sync::Arc::new(text),
                        )));
                    editor.dirty = true;
                }
            }

            closed = editor.take_closed();
            overwrite = editor.take_overwrite();
        }

        if let Some(path) = overwrite {
            // 覆盖提示放在最上层：这一步不确认，原文件就没了。
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| path.display().to_string());
            self.confirm = Some(Confirm {
                title: crate::i18n::t_fmt(
                    "替换“{}”？",
                    "Replace “{}”?",
                    std::slice::from_ref(&name),
                ),
                body: crate::i18n::t(
                    "目标文件夹里已经有同名文件。替换会覆盖它的内容，无法撤销。",
                    "A file with the same name already exists. Replacing it can't be undone.",
                )
                .to_string(),
                action: ConfirmAction::OverwriteEditor { window: id, path },
            });
        }

        if new_window {
            self.open_editor_blank();
        }
        if closed {
            self.close_window(id);
            self.resume_pending_quit();
        }
        if cancelled_quit {
            self.pending_quit = None;
        }

        clipboard.unwrap_or_else(Task::none)
    }

    fn notes_event(&mut self, id: u64, msg: notes::Msg) {
        // 便签右键菜单：借用结束后再开（`open_context` 要 &mut self）
        let mut notes_menu: Option<Vec<menu::Item>> = None;
        // 便签拖动：按下只算「候选」，真挪没挪由 App 看指针位移定。
        let mut drag_start: Option<usize> = None;
        let open = {
            let Some(model) = self.windows.iter_mut().find(|model| model.id == id) else {
                return;
            };
            let apps::Content::Notes(board) = &mut model.content else {
                return;
            };

            let mut open: Option<std::path::PathBuf> = None;
            match msg {
                notes::Msg::Select(index) => board.select(index),
                notes::Msg::QueryChanged(query) => board.query = query,
                notes::Msg::Edit(action) => board.edit(action),
                notes::Msg::New => board.new_note(),
                notes::Msg::Delete => board.delete_note(),
                notes::Msg::Save => board.flush(),
                notes::Msg::Reload => board.reload(),
                notes::Msg::OpenFolder(folder) => board.open_folder(folder),
                notes::Msg::NewFolder => board.new_folder(),
                notes::Msg::RenameFolder => board.begin_rename_folder(),
                notes::Msg::DeleteFolder => board.begin_delete_folder(),
                notes::Msg::FolderNameChanged(name) => board.set_folder_name(name),
                notes::Msg::SaveFolder => board.save_folder_rename(),
                notes::Msg::CancelFolder => board.cancel_folder_action(),
                notes::Msg::ConfirmDeleteFolder => board.confirm_delete_folder(),
                notes::Msg::FilterTag(tag) => board.set_tag_filter(tag),
                notes::Msg::TogglePreview => board.toggle_preview(),
                notes::Msg::ToggleTask(line) => board.toggle_task(line),
                notes::Msg::InsertImage => match crate::apps::notes::save_clipboard_image() {
                    Ok((_path, markdown)) => {
                        board.append_text(&format!(
                            "\n![{}]({markdown})\n",
                            crate::i18n::t("图片", "image")
                        ));
                        board.status = Some(
                            crate::i18n::t("已插入剪贴板图片", "Clipboard image inserted")
                                .to_string(),
                        );
                    }
                    Err(error) => board.status = Some(error),
                },
                notes::Msg::Markdown(style) => board.insert_markdown(style),
                notes::Msg::InsertImageFromFile => board.open_image_sheet(),
                notes::Msg::Sheet(inner) => {
                    board.sheet_message(&inner);
                }
                notes::Msg::Context(index) => {
                    board.select(index);
                    let targets = board.move_targets();
                    self.notes_move_targets =
                        targets.iter().map(|(_, path)| path.clone()).collect();
                    self.notes_move_ctx = Some(id);
                    notes_menu = Some(vec![menu::Item::submenu(
                        crate::i18n::t("移动到文件夹", "Move to Folder"),
                        targets
                            .iter()
                            .enumerate()
                            .map(|(index, (name, _))| {
                                menu::Item::action(
                                    name.clone(),
                                    None,
                                    menu::Command::NotesMoveTo(index),
                                )
                            })
                            .collect(),
                    )]);
                }
                notes::Msg::MoveToFolder(folder) => board.move_current_to(&folder),
                notes::Msg::BeginDrag(index) => {
                    board.select(index);
                    drag_start = Some(index);
                }
                notes::Msg::DragOver(target) => {
                    // 只有「真的在拖」时才亮落点：普通鼠标划过不该变强调色。
                    // 进入别的行本身已经说明挪过位置，这里按指针距离补一次判定，
                    // 免得 hover 事件比 motion 先到、落点被 4px 阈值吃掉。
                    let ready = self.notes_folder_drag.as_ref().is_some_and(|drag| {
                        drag.moved || {
                            let (dx, dy) =
                                (self.pointer.0 - drag.start.0, self.pointer.1 - drag.start.1);
                            dx * dx + dy * dy >= 16.0
                        }
                    });
                    if ready {
                        if let Some(drag) = self.notes_folder_drag.as_mut() {
                            drag.moved = true;
                            drag.over = target.clone();
                        }
                        board.drop_target = target;
                    }
                }
                notes::Msg::OpenAttachment(index) => {
                    open = board
                        .attachments()
                        .get(index)
                        .map(|attachment| attachment.path.clone());
                }
            }
            open
        };

        if let Some(path) = open {
            self.open_path(path);
        }
        if let Some(items) = notes_menu {
            let (x, y) = self.pointer;
            self.open_context(x, y, items);
        }
        if let Some(index) = drag_start {
            self.notes_folder_drag = Some(NotesFolderDrag {
                window: id,
                index,
                start: self.pointer,
                over: None,
                moved: false,
            });
        }
    }

    fn emoji_event(&mut self, id: u64, msg: crate::apps::emoji::Msg) {
        let picked = {
            let Some(model) = self.windows.iter_mut().find(|model| model.id == id) else {
                return;
            };
            let apps::Content::Emoji(picker) = &mut model.content else {
                return;
            };
            crate::apps::emoji::update(picker, msg)
        };

        if let Some(emoji) = picked {
            if self.bridge.online {
                self.bridge_command(aqua_bridge::Command::CopyText(emoji));
            } else {
                let _ = iced::clipboard::write(emoji);
            }
        }
    }

    // ── 命令执行 ─────────────────────────────────────────────────────────────
    //
    // 菜单项、快捷键、右键菜单、Dock 最终都收敛到这里：
    // 状态怎么改只有一处，几条入口就不会各写一套、慢慢走偏。

    fn perform(&mut self, command: menu::Command) -> Task<Message> {
        match command {
            menu::Command::AboutMac | menu::Command::AboutAqua => {
                self.about_subject = crate::config::PRODUCT.to_string();
                self.open_static(apps::Kind::About);
            }
            menu::Command::AboutApp => {
                self.about_subject = match self.front() {
                    // 真实应用没有自己的「关于」面板，用它的显示名开外壳的静态页，
                    // 至少标题和菜单栏写的是同一个应用。
                    Front::Native { name, .. } => name,
                    Front::Builtin(kind) => {
                        if kind == apps::Kind::Finder {
                            crate::config::PRODUCT.to_string()
                        } else {
                            kind.name()
                        }
                    }
                };
                self.open_static(apps::Kind::About);
            }
            menu::Command::Settings | menu::Command::OpenSettingsPane => {
                self.activate_app("settings");
            }
            // 苹果菜单「软件更新…」：开设置并直接停在更新页。
            menu::Command::SoftwareUpdate => {
                self.activate_app("settings");
                for model in self.windows.iter_mut() {
                    if let Some(settings) = model.content.settings_mut() {
                        settings.pane = settings::Pane::SoftwareUpdate;
                        settings.search.clear();
                    }
                }
                // 进页就重扫：用户可能刚往「下载」里丢了个包。
                self.update.refresh_local();
            }
            menu::Command::ForceQuit => {
                self.launchpad_open = false;
                self.force_quit_open = true;
                self.launchpad_query.clear();
                self.launchpad_page = 0;
                self.launchpad_focus = None;
                self.launchpad_folder = None;
                self.open_menu = None;
                self.context = None;
            }
            menu::Command::LockScreen => {
                self.lock();
            }
            menu::Command::Sleep => {
                // macOS 合盖/睡眠会关掉显示器；这里交给 niri 的 DPMS，
                // 真睡下去交给 logind。**睡前必须锁屏**（27.2）：所有进入睡眠
                // 的路径都走 `enter_sleep`，避免「睡得着、醒来直接桌面」。
                self.enter_sleep();
            }
            menu::Command::Restart => {
                self.bridge_command(aqua_bridge::Command::Restart);
                self.power_prev = self.session;
                self.session = Session::Restarting;
            }
            menu::Command::ShutDown => {
                self.bridge_command(aqua_bridge::Command::ShutDown);
                self.power_prev = self.session;
                self.session = Session::ShuttingDown;
            }
            menu::Command::ToggleCaffeine => {
                return self.update(Message::ToggleCaffeine);
            }

            menu::Command::HideApp => match self.front() {
                // 真实应用没有「隐藏」协议，最小化到黄灯是最接近的语义。
                // 同一 app_id 的窗口一起收，才像「隐藏整个应用」。
                Front::Native { id, .. } => {
                    for window in self.native_app_windows(id) {
                        self.niri_command(aqua_niri::Command::MinimizeWindow(window));
                    }
                    self.focused = u64::MAX;
                }
                Front::Builtin(kind) => {
                    let key = kind.app_key();
                    for model in self.windows.iter_mut().filter(|model| model.app == key) {
                        model.minimized = true;
                    }
                    self.focused = self.focus_candidate();
                }
            },
            menu::Command::HideOthers => {
                // 「隐藏其他」= 只剩当前应用：内置窗口全收，真实窗口也全收
                // （保留前台那一扇）。两套窗口体系都要被这一条命令覆盖。
                let front = self.front();
                let keep = front.native_id();
                let others: Vec<u64> = self
                    .niri
                    .windows
                    .iter()
                    .filter(|window| Some(window.id) != keep)
                    .filter(|window| !self.real_window_minimized(window))
                    .map(|window| window.id)
                    .collect();
                for id in others {
                    self.niri_command(aqua_niri::Command::MinimizeWindow(id));
                }

                match front {
                    Front::Builtin(kind) => {
                        let key = kind.app_key();
                        for model in self.windows.iter_mut().filter(|model| model.app != key) {
                            model.minimized = true;
                        }
                    }
                    Front::Native { .. } => {
                        for model in self.windows.iter_mut() {
                            model.minimized = true;
                        }
                        self.focused = u64::MAX;
                    }
                }
            }
            menu::Command::DockPinApp(key, pinned) => {
                self.settings.dock_apps.retain(|known| known != key);
                if pinned && crate::dock::pinnable_key(key).is_some() {
                    self.settings.dock_apps.push(key.to_string());
                }
                self.apply_settings();
            }
            menu::Command::DockStackBy(by) => {
                return self.update(Message::DockStackBy(by));
            }
            menu::Command::OpenDockFolder => {
                return self.update(Message::OpenDockFolder);
            }
            menu::Command::ShowAllApps => self.bring_all_to_front(),
            menu::Command::DockForceQuitApp(key) => self.force_quit_desktop(key),
            menu::Command::QuitApp | menu::Command::DockQuitApp(_) => match command {
                menu::Command::DockQuitApp(key) => self.quit_app(key),
                _ => match self.front() {
                    // 真实应用：关它的所有窗口（客户端在没有窗口后通常自己退出）。
                    // 外壳没有进程句柄，这是最接近「退出应用」的做法。
                    Front::Native { id, .. } => {
                        for window in self.native_app_windows(id) {
                            self.niri_command(aqua_niri::Command::CloseWindow(window));
                        }
                    }
                    Front::Builtin(kind) => self.quit_app(kind.app_key()),
                },
            },

            menu::Command::NewFinderWindow => {
                let path = self
                    .focused_window()
                    .and_then(|model| model.content.finder())
                    .map(|finder| finder.cwd.clone())
                    .or_else(|| crate::config::home())
                    .unwrap_or_else(|| std::env::temp_dir());
                self.open_finder_at(path);
            }
            menu::Command::NewFinderTab => {
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(finder) = model.content.finder_mut() {
                        finder.new_tab();
                    }
                }
            }
            menu::Command::DesktopOpen => {
                let paths: Vec<_> = self
                    .desktop_icons
                    .selected_paths()
                    .into_iter()
                    .map(std::path::Path::to_path_buf)
                    .collect();
                for path in paths {
                    self.open_path(path);
                }
            }
            menu::Command::DesktopReveal => {
                if let Some(path) = self
                    .desktop_icons
                    .selected_path()
                    .map(|path| path.to_path_buf())
                {
                    let parent = path
                        .parent()
                        .map(|parent| parent.to_path_buf())
                        .unwrap_or(path);
                    self.open_finder_at(parent);
                }
            }
            menu::Command::DesktopTrash => {
                let paths: Vec<_> = self
                    .desktop_icons
                    .selected_paths()
                    .into_iter()
                    .map(std::path::Path::to_path_buf)
                    .collect();
                let mut failure = None;
                for path in &paths {
                    if let Err(error) = crate::desktop_icons::trash(path) {
                        failure = Some((path.clone(), error));
                        break;
                    }
                }
                match failure {
                    None => {
                        self.desktop_icons.reload();
                        self.desktop_icons.clear_selection();
                    }
                    Some((path, error)) => self.alert(format!(
                        "{}{}",
                        crate::i18n::t("移到废纸篓失败：", "Couldn't move it to the Trash: "),
                        crate::drop::friendly_error(&path, &error)
                    )),
                }
            }
            menu::Command::DesktopToggleFreePlace => {
                return self.update(Message::DesktopToggleFreePlace);
            }
            menu::Command::DesktopArrange => {
                return self.update(Message::DesktopArrange);
            }
            menu::Command::DesktopRename => {
                return self.update(Message::DesktopRenameStart);
            }
            menu::Command::DesktopGetInfo => {
                return self.update(Message::DesktopGetInfo);
            }
            menu::Command::DesktopDuplicate => match self.desktop_icons.duplicate_selected() {
                Ok(0) => {}
                Ok(_) => {}
                Err(error) => self.alert(error),
            },
            menu::Command::DesktopAlias => match self.desktop_icons.alias_selected() {
                Ok(0) => {}
                Ok(_) => {}
                Err(error) => self.alert(error),
            },
            menu::Command::DesktopCompress => {
                if let Err(error) = self.desktop_icons.compress_selected() {
                    self.alert(error);
                }
            }
            menu::Command::DesktopTag(color) => {
                self.desktop_icons.set_tag(color);
            }
            menu::Command::DesktopSort(sort) => {
                return self.update(Message::DesktopSortBy(sort));
            }
            menu::Command::DesktopIconSize(size) => {
                return self.update(Message::DesktopSetIconSize(size));
            }
            menu::Command::DesktopWideGap => {
                return self.update(Message::DesktopToggleWideGap);
            }
            menu::Command::DesktopLabelRight => {
                return self.update(Message::DesktopToggleLabelRight);
            }
            menu::Command::DesktopToggleStacks => {
                return self.update(Message::DesktopToggleStacks);
            }
            menu::Command::DesktopStackBy(by) => {
                return self.update(Message::DesktopStackBy(by));
            }
            menu::Command::FavoriteRemove(index) => {
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(finder) = model.content.finder_mut() {
                        finder.remove_favorite(index);
                    }
                }
            }
            menu::Command::WindowMove(id) => {
                self.raise(id);
                if let Some(model) = self.windows.iter().find(|model| model.id == id) {
                    // 菜单里点「移动窗口」时指针就在标题栏那一带：抓取点取
                    // 指针相对窗口的位置，第一次移动不会跳。
                    self.drag = Some(Drag {
                        id,
                        origin: (model.x, model.y),
                        grab: (self.pointer.0 - model.x, self.pointer.1 - model.y),
                        base: (model.x, model.y),
                    });
                }
            }
            menu::Command::WindowSnap { id, right } => self.snap_window(id, right),
            menu::Command::WindowFullscreen(id) => {
                self.fullscreen_window(id);
            }
            menu::Command::WindowMinimize(id) => self.minimise_window(id),
            menu::Command::ShareCopyLink => {
                if let Some(text) = self.focused_file_uris() {
                    return iced::clipboard::write(text).discard();
                }
            }
            menu::Command::ShareByMail => {
                if let Some(uris) = self.focused_file_uris() {
                    let subject = self.front().name().replace(' ', "%20");
                    let body = uris.replace('\n', "%0A");
                    let uri = format!("mailto:?subject={subject}&body={body}");
                    self.open_uri(uri);
                }
            }
            menu::Command::FavoriteAddSelected => {
                let id = self.focused;
                let show_hidden = self.settings.show_hidden;
                let path = self
                    .windows
                    .iter()
                    .find(|model| model.id == id)
                    .and_then(|model| model.content.finder())
                    .and_then(|finder| {
                        finder
                            .selected_paths(show_hidden)
                            .into_iter()
                            .find(|path| path.is_dir())
                    });
                if let Some(path) = path {
                    if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                        if let Some(finder) = model.content.finder_mut() {
                            finder.add_favorite(path);
                        }
                    }
                }
            }
            menu::Command::LaunchpadOpen(pick) => {
                self.launchpad_open = false;
                self.launchpad_query.clear();
                if let Some(key) = self.launchpad_items().get(pick).map(|item| item.key) {
                    self.activate_app(key);
                }
            }
            menu::Command::LaunchpadFolder(index) => {
                self.launchpad_folder = Some(index);
                self.launchpad_renaming = false;
            }
            menu::Command::LaunchpadHide(key) => {
                // 先把布局和「当前可见」对齐，再藏：直接对未清理的 entries
                // 动手会把已经被 sanitize 丢掉的旧项又留下。
                let available = self.launchpad_available();
                self.launchpad_layout.sanitize(&available);
                if self.launchpad_layout.hide(key) || self.launchpad_layout.hidden.contains(&key) {
                    self.launchpad_page = 0;
                    if let Err(error) = self.launchpad_layout.save() {
                        self.notify(
                            crate::i18n::t("启动台布局没有保存", "Launchpad layout wasn't saved"),
                            &error,
                        );
                    }
                }
            }
            menu::Command::LaunchpadMoveTo { entry, folder } => {
                self.launchpad_layout.add_to_folder(entry, folder);
                if let Err(error) = self.launchpad_layout.save() {
                    self.notify(
                        crate::i18n::t("启动台布局没有保存", "Launchpad layout wasn't saved"),
                        &error,
                    );
                }
            }
            menu::Command::LaunchpadDissolve(index) => {
                if self.launchpad_layout.dissolve_folder(index) {
                    self.launchpad_folder = None;
                    if let Err(error) = self.launchpad_layout.save() {
                        self.notify(
                            crate::i18n::t("启动台布局没有保存", "Launchpad layout wasn't saved"),
                            &error,
                        );
                    }
                }
            }
            menu::Command::LaunchpadSort => {
                self.launchpad_layout.sort_by_name();
                self.launchpad_layout.save().ok();
            }
            menu::Command::LaunchpadReset => {
                let available = self.launchpad_available();
                self.launchpad_layout = crate::launchpad::Layout::default_for(&available);
                self.launchpad_page = 0;
                self.launchpad_folder = None;
                self.launchpad_focus = None;
                if let Err(error) = self.launchpad_layout.save() {
                    self.notify(
                        crate::i18n::t("启动台布局没有保存", "Launchpad layout wasn't saved"),
                        &error,
                    );
                }
            }
            menu::Command::NativeWindow { id, action } => match action {
                menu::NativeWindowAction::Maximize => {
                    self.niri_command(aqua_niri::Command::ZoomWindow { id, maximize: true });
                }
                menu::NativeWindowAction::Fullscreen => {
                    // niri 的 FullscreenWindow 只作用于焦点窗口：先聚焦再切，
                    // 两条 IPC 按顺序处理，效果等价于「对这扇窗全屏」。
                    self.niri_command(aqua_niri::Command::FocusWindow(id));
                    self.niri_command(aqua_niri::Command::Action("FullscreenWindow"));
                }
                menu::NativeWindowAction::Minimize => {
                    self.niri_command(aqua_niri::Command::MinimizeWindow(id));
                }
                menu::NativeWindowAction::Close => {
                    self.niri_command(aqua_niri::Command::CloseWindow(id));
                }
                menu::NativeWindowAction::MoveLeft => {
                    self.niri_command(aqua_niri::Command::FocusWindow(id));
                    self.niri_command(aqua_niri::Command::Action("MoveWindowToMonitorLeft"));
                }
                menu::NativeWindowAction::MoveRight => {
                    self.niri_command(aqua_niri::Command::FocusWindow(id));
                    self.niri_command(aqua_niri::Command::Action("MoveWindowToMonitorRight"));
                }
            },
            menu::Command::LaunchpadReveal(key) => {
                if let Some(app) = crate::dock::desktop_app(key)
                    && let Some(path) = crate::dock::desktop_file_path(&app.id)
                    && let Some(parent) = path.parent()
                {
                    let show_hidden = self.settings.show_hidden;
                    let opened = self.open_finder_at(parent.to_path_buf());
                    if let Some(model) = self.windows.iter_mut().find(|model| model.id == opened)
                        && let Some(finder) = model.content.finder_mut()
                    {
                        finder.select_path(&path, show_hidden);
                    }
                }
            }
            menu::Command::DesktopEject => {
                if let Some(path) = self
                    .desktop_icons
                    .selected_path()
                    .map(|path| path.to_path_buf())
                {
                    match Self::eject_volume(&path) {
                        Ok(()) => {
                            let _ = std::fs::remove_dir(&path);
                            self.desktop_icons.selected = None;
                            self.desktop_icons.reload();
                        }
                        Err(error) => self.alert(format!(
                            "{}{error}",
                            crate::i18n::t("推出失败：", "Couldn't eject the volume: ")
                        )),
                    }
                }
            }
            menu::Command::DesktopNewFolder => {
                let desktop = crate::config::home()
                    .map(|home| home.join("Desktop"))
                    .filter(|path| path.is_dir())
                    .unwrap_or_else(|| crate::config::home().unwrap_or_default());
                let name = crate::config::unique_name(
                    &desktop,
                    crate::i18n::t("未命名文件夹", "Untitled Folder"),
                    None,
                );
                match std::fs::create_dir(desktop.join(&name)) {
                    Ok(()) => {
                        self.desktop_icons.reload();
                        self.open_finder_at(desktop);
                    }
                    Err(error) => {
                        self.alert(format!(
                            "{}{error}",
                            crate::i18n::t("新建文件夹失败：", "Couldn't create the folder: ")
                        ));
                    }
                }
            }
            menu::Command::NewFolder => {
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(finder) = model.content.finder_mut() {
                        finder.new_folder();
                    }
                }
            }
            menu::Command::NewDocument => {
                self.open_editor_blank();
            }
            menu::Command::NewNote => {
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let apps::Content::Notes(board) = &mut model.content {
                        board.new_note();
                    }
                }
            }
            menu::Command::OpenSelected => {
                let id = self.focused;
                let mut open_path = None;

                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(finder) = model.content.finder_mut() {
                        let show_hidden = self.settings.show_hidden;
                        if let Some(entry) = finder.current_entry(show_hidden) {
                            if entry.is_dir {
                                finder.navigate(entry.path);
                            } else {
                                open_path = Some(entry.path);
                            }
                        }
                    }
                }

                if let Some(path) = open_path {
                    self.open_path(path);
                }
            }
            menu::Command::OpenFile => {
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(editor) = model.content.editor_mut() {
                        editor.open_sheet();
                    }
                }
            }
            menu::Command::OpenWith(key) => {
                let id = self.focused;
                let path = self
                    .windows
                    .iter()
                    .find(|model| model.id == id)
                    .and_then(|model| model.content.finder())
                    .and_then(|finder| finder.current_entry(self.settings.show_hidden))
                    .map(|entry| entry.path);
                if let Some(path) = path {
                    self.open_path_with(path, key);
                }
            }
            menu::Command::PrintDocument => self.open_print(),
            menu::Command::ConnectServer => self.open_connect(),
            menu::Command::Save => {
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(editor) = model.content.editor_mut() {
                        if editor.path.is_some() {
                            editor.save();
                        } else {
                            editor.save_sheet();
                        }
                    }
                }
            }
            menu::Command::SaveAs => {
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(editor) = model.content.editor_mut() {
                        editor.save_sheet();
                    }
                }
            }
            menu::Command::DeleteNote => {
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let apps::Content::Notes(board) = &mut model.content {
                        board.delete_note();
                    }
                }
            }
            menu::Command::CloseWindow => {
                // Finder 有多个标签页时 ⌘W 先关当前页；只剩一页才关窗。
                let id = self.focused;
                let mut closed_tab = false;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(finder) = model.content.finder_mut() {
                        let active = finder.active_tab();
                        closed_tab = finder.close_tab(active);
                    }
                }
                if !closed_tab {
                    self.close_front();
                }
            }
            menu::Command::GetInfo => {
                let id = self.focused;
                let show_hidden = self.settings.show_hidden;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(finder) = model.content.finder_mut() {
                        // ⌘I / 右键「显示简介」都要把权限读出来，不能只摆个面板
                        if let Some(index) = finder.selected {
                            finder.open_info(index, show_hidden);
                        }
                    }
                }
            }
            menu::Command::QuickLook => {
                let show_hidden = self.settings.show_hidden;
                let id = self.focused;
                let path = self
                    .windows
                    .iter()
                    .find(|model| model.id == id)
                    .and_then(|model| model.content.finder())
                    .and_then(|finder| finder.current_entry(show_hidden))
                    .filter(|entry| !entry.is_dir)
                    .map(|entry| entry.path);
                if let Some(path) = path {
                    self.open_preview(path);
                }
            }
            menu::Command::RenameSelected => {
                let show_hidden = self.settings.show_hidden;
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(finder) = model.content.finder_mut() {
                        if let Some(index) = finder.selected {
                            if let Some(entry) = finder.entry(index, show_hidden) {
                                finder.renaming = Some(finder::Rename {
                                    index,
                                    draft: entry.name,
                                });
                            }
                        }
                    }
                }
            }
            menu::Command::BatchRename => {
                let show_hidden = self.settings.show_hidden;
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(finder) = model.content.finder_mut() {
                        if finder.selected_count(show_hidden) >= 2 {
                            finder.batch = Some("{name} 2".to_string());
                            finder.error = None;
                        } else {
                            finder.error = Some(
                                crate::i18n::t(
                                    "批量重命名至少需要选中两项",
                                    "Select at least two items to rename in bulk",
                                )
                                .to_string(),
                            );
                        }
                    }
                }
            }
            menu::Command::GoToFolder => {
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(finder) = model.content.finder_mut() {
                        finder.goto = Some(finder.cwd.display().to_string());
                        finder.error = None;
                    }
                }
            }
            menu::Command::MoveToTrash => {
                let show_hidden = self.settings.show_hidden;
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(finder) = model.content.finder_mut() {
                        finder.trash_selected(show_hidden);
                    }
                }
            }
            menu::Command::PutBack => {
                let show_hidden = self.settings.show_hidden;
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(finder) = model.content.finder_mut() {
                        finder.put_back_selected(show_hidden);
                    }
                }
            }
            menu::Command::EmptyTrash | menu::Command::EmptyBin => {
                let trash = crate::config::trash_dir();
                let count = std::fs::read_dir(&trash)
                    .map(|read| {
                        read.filter_map(|entry| entry.ok())
                            .filter(|entry| entry.file_name() != std::ffi::OsStr::new(".origins"))
                            .count()
                    })
                    .unwrap_or(0);
                if count == 0 {
                    self.alert(
                        crate::i18n::t("废纸篓已经是空的。", "The Trash is already empty.")
                            .to_string(),
                    );
                } else {
                    self.confirm = Some(Confirm {
                        title: crate::i18n::t("清倒废纸篓？", "Empty the Trash?").to_string(),
                        body: crate::i18n::t_fmt(
                            "这会永久删除 {} 个项目，操作不可撤销。",
                            "This permanently deletes {} items and can't be undone.",
                            &[count.to_string()],
                        ),
                        action: ConfirmAction::EmptyTrash,
                    });
                }
            }

            menu::Command::Undo | menu::Command::Redo | menu::Command::SelectAll => {
                let id = self.focused;
                let show_hidden = self.settings.show_hidden;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    match &mut model.content {
                        apps::Content::Editor(editor) => {
                            match command {
                                menu::Command::Undo => editor
                                    .content
                                    .perform(text_editor::Action::Edit(text_editor::Edit::Undo)),
                                menu::Command::Redo => editor
                                    .content
                                    .perform(text_editor::Action::Edit(text_editor::Edit::Redo)),
                                _ => editor.content.perform(text_editor::Action::SelectAll),
                            }
                            editor.dirty = true;
                        }
                        apps::Content::Notes(board) => {
                            match command {
                                menu::Command::Undo => board
                                    .content
                                    .perform(text_editor::Action::Edit(text_editor::Edit::Undo)),
                                menu::Command::Redo => board
                                    .content
                                    .perform(text_editor::Action::Edit(text_editor::Edit::Redo)),
                                _ => board.content.perform(text_editor::Action::SelectAll),
                            }
                            board.dirty = true;
                            board.flush();
                        }
                        apps::Content::Finder(finder) => {
                            if command == menu::Command::Undo {
                                finder.undo();
                            } else if command == menu::Command::SelectAll {
                                finder.select_all(show_hidden);
                            }
                        }
                        // PDF 文字层：⌘A 选中当前页的全部文字。
                        apps::Content::Preview(preview) => {
                            if command == menu::Command::SelectAll {
                                preview.select_all_text();
                            }
                        }
                        _ => {}
                    }
                }
            }
            menu::Command::Cut | menu::Command::Copy | menu::Command::Paste => {
                let clipboard = self.clipboard_command(command);
                let paste = self.paste_task_if_needed(command);
                return Task::batch([clipboard, paste]);
            }
            menu::Command::CopyFiles => {
                let id = self.focused;
                self.finder_event(id, finder::Msg::CopySelection);
            }
            menu::Command::CutFiles => {
                let id = self.focused;
                self.finder_event(id, finder::Msg::CutSelection);
            }
            menu::Command::PasteFiles => {
                let id = self.focused;
                self.finder_event(id, finder::Msg::PasteFiles);
            }
            menu::Command::DuplicateFiles => {
                let id = self.focused;
                self.finder_event(id, finder::Msg::DuplicateFiles);
            }
            menu::Command::MakeAlias => {
                let id = self.focused;
                self.finder_event(id, finder::Msg::MakeAlias);
            }
            menu::Command::SetTag(color) => self.set_finder_tag(Some(color)),
            menu::Command::ClearTag => self.set_finder_tag(None),
            menu::Command::CompressSelection => {
                let id = self.focused;
                self.finder_event(id, finder::Msg::CompressSelection);
            }
            menu::Command::ExtractSelection => {
                let id = self.focused;
                self.finder_event(id, finder::Msg::ExtractSelection);
            }
            menu::Command::AddToShelf => {
                let id = self.focused;
                let show_hidden = self.settings.show_hidden;
                let paths: Vec<String> = self
                    .windows
                    .iter()
                    .find(|model| model.id == id)
                    .and_then(|model| model.content.finder())
                    .map(|finder| {
                        finder
                            .selected_paths(show_hidden)
                            .into_iter()
                            .map(|path| path.to_string_lossy().to_string())
                            .collect()
                    })
                    .unwrap_or_default();

                if paths.is_empty() {
                    self.alert(
                        crate::i18n::t(
                            "先在访达里选中一个文件，再添加到暂存架。",
                            "Select a file in Finder first.",
                        )
                        .to_string(),
                    );
                } else if self.bridge_cmd.is_none() {
                    // Windows 出图 / 服务层没起来：明确说不支持，别静默吞掉。
                    self.alert(
                        crate::i18n::t(
                            "暂存架需要服务层（Linux 桌面）才能保存项目。",
                            "The shelf needs the service layer (Linux desktop).",
                        )
                        .to_string(),
                    );
                } else {
                    self.bridge_command(aqua_bridge::Command::AddToShelf(paths));
                    // 顺手把暂存架开出来，用户能立刻看到入料结果。
                    self.open_shelf();
                }
            }
            menu::Command::OpenShelf => self.open_shelf(),

            // 照片相册行右键：目标在打开菜单时已经存进 `album_ctx`
            menu::Command::PhotosAlbumOpen => {
                if let Some((id, album)) = self.album_ctx.clone() {
                    if let Some(model) = self.windows.iter_mut().find(|model| model.id == id)
                        && let apps::Content::Photos(photos) = &mut model.content
                    {
                        photos.open_album(Some(album));
                    }
                }
            }
            menu::Command::PhotosAlbumRename => {
                if let Some((id, album)) = self.album_ctx.clone() {
                    if let Some(model) = self.windows.iter_mut().find(|model| model.id == id)
                        && let apps::Content::Photos(photos) = &mut model.content
                    {
                        photos.rename_album(album);
                    }
                }
            }
            menu::Command::PhotosAlbumDelete => {
                if let Some((id, album)) = self.album_ctx.clone() {
                    if let Some(model) = self.windows.iter_mut().find(|model| model.id == id)
                        && let apps::Content::Photos(photos) = &mut model.content
                    {
                        // 走相册对话框的删除确认，不直接落盘
                        photos.delete_album(album);
                    }
                }
            }
            menu::Command::PhotosAlbumReveal => {
                if let Some((_, album)) = self.album_ctx.clone() {
                    self.open_finder_at(album);
                }
            }

            // Spotlight 结果右键：目标在打开菜单时已存进 `spot_context`
            menu::Command::SpotlightOpen => {
                if let Some(path) = self.spot_context.clone() {
                    self.close_overlays();
                    self.open_path(path);
                }
            }
            menu::Command::SpotlightOpenWith(app_key) => {
                if let Some(path) = self.spot_context.clone() {
                    self.close_overlays();
                    self.open_path_with(path, app_key);
                }
            }
            menu::Command::SpotlightRevealHere => {
                if let Some(path) = self.spot_context.clone() {
                    let directory = if path.is_dir() {
                        path
                    } else {
                        path.parent().unwrap_or(&path).to_path_buf()
                    };
                    self.close_overlays();
                    self.open_finder_at(directory);
                }
            }
            menu::Command::SpotlightCopyLocation => {
                if let Some(path) = self.spot_context.clone() {
                    self.bridge_command(aqua_bridge::Command::CopyText(
                        path.to_string_lossy().to_string(),
                    ));
                }
            }

            // 访达标签页右键：目标在打开菜单时已存进 `finder_tab_ctx`
            // 备忘录整理：目标路径在打开菜单时存好，命令只带下标
            menu::Command::NotesMoveTo(index) => {
                if let Some(id) = self.notes_move_ctx
                    && let Some(folder) = self.notes_move_targets.get(index).cloned()
                {
                    if let Some(model) = self.windows.iter_mut().find(|model| model.id == id)
                        && let Some(board) = model.content.notes_mut()
                    {
                        board.move_current_to(&folder);
                    }
                }
            }
            menu::Command::FinderTabClose(index) => {
                if let Some((id, _)) = self.finder_tab_ctx {
                    let closed = self
                        .windows
                        .iter_mut()
                        .find(|model| model.id == id)
                        .and_then(|model| model.content.finder_mut())
                        .map(|finder| finder.close_tab(index))
                        .unwrap_or(false);
                    if !closed {
                        // 只剩一页：按 macOS 的规矩关掉整扇窗
                        self.close_window(id);
                    }
                }
            }
            menu::Command::FinderTabCloseOthers(index) => {
                if let Some((id, _)) = self.finder_tab_ctx {
                    if let Some(model) = self.windows.iter_mut().find(|model| model.id == id)
                        && let Some(finder) = model.content.finder_mut()
                    {
                        finder.close_other_tabs(index);
                    }
                }
            }
            menu::Command::FinderTabDuplicate(index) => {
                if let Some((id, _)) = self.finder_tab_ctx {
                    if let Some(model) = self.windows.iter_mut().find(|model| model.id == id)
                        && let Some(finder) = model.content.finder_mut()
                    {
                        finder.duplicate_tab(index);
                    }
                }
            }

            menu::Command::CopyPath => {
                let id = self.focused;
                let show_hidden = self.settings.show_hidden;
                let text = self
                    .windows
                    .iter()
                    .find(|model| model.id == id)
                    .and_then(|model| model.content.finder())
                    .map(|finder| {
                        finder
                            .selected_paths(show_hidden)
                            .iter()
                            .map(|path| path.display().to_string())
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .filter(|text| !text.is_empty());

                if let Some(text) = text {
                    if self.bridge.online {
                        self.bridge_command(aqua_bridge::Command::CopyText(text));
                        return Task::none();
                    }
                    return iced::clipboard::write(text).discard();
                }
            }

            menu::Command::FinderView(view) => {
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(finder) = model.content.finder_mut() {
                        finder.view = view;
                    }
                }
            }
            menu::Command::Sort(sort) => {
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(finder) = model.content.finder_mut() {
                        if finder.sort == sort {
                            finder.ascending = !finder.ascending;
                        } else {
                            finder.sort = sort;
                            finder.ascending = true;
                        }
                    }
                }
            }
            menu::Command::IconSize(size) => {
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(finder) = model.content.finder_mut() {
                        finder.icon_size = size;
                    }
                }
            }
            menu::Command::Arrange(arrange) => {
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(finder) = model.content.finder_mut() {
                        finder.arrange = arrange;
                    }
                }
            }
            menu::Command::ToggleHidden => {
                self.settings.show_hidden = !self.settings.show_hidden;
                self.save_settings();
            }
            menu::Command::ToggleTheme => {
                self.settings.appearance = if self.settings.appearance.is_dark() {
                    crate::config::Appearance::Light
                } else {
                    crate::config::Appearance::Dark
                };
                self.apply_settings();
            }
            menu::Command::GoBack => {
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(finder) = model.content.finder_mut() {
                        finder.back();
                    }
                }
            }
            menu::Command::GoForward => {
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(finder) = model.content.finder_mut() {
                        finder.forward();
                    }
                }
            }
            menu::Command::GoUp => {
                let id = self.focused;
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    if let Some(finder) = model.content.finder_mut() {
                        finder.up();
                    }
                }
            }
            menu::Command::ToggleSidebar => self.show_sidebar = !self.show_sidebar,

            menu::Command::Minimise => self.minimise_front(),
            menu::Command::Zoom => self.zoom_front(),
            menu::Command::ToggleFullscreen => self.toggle_fullscreen(),
            menu::Command::MoveWindowToMonitor(action) => {
                // 前台是内置窗口时由外壳自己搬：它不在 niri 的窗口表里，
                // `MoveWindowToMonitor*` 对它没有任何作用（以前点了没反应）。
                let dir = crate::surfaces::ScreenDir::from_action(action);
                let handled = dir.is_some_and(|dir| {
                    self.focused != u64::MAX && self.move_builtin_window(self.focused, dir)
                });
                if !handled {
                    self.niri_command(aqua_niri::Command::Action(action));
                }
            }
            menu::Command::FocusWorkspace(index) => {
                if let Some(tx) = &self.niri_cmd {
                    let _ = tx.send(aqua_niri::Command::FocusWorkspace(index));
                }
            }
            menu::Command::OpenRecent(index) => {
                if let Some(path) = self.recent_files.get(index).cloned() {
                    self.open_path(path);
                }
            }
            menu::Command::BringAllToFront => self.bring_all_to_front(),
            menu::Command::FocusWindow(id) => {
                // 两套窗口 id 各自成域：内置窗口（Dock 里那几个）用外壳自己的
                // 自增 id，真实窗口用 niri 的 id。两个域都是从 1 开始的小整数，
                // **撞号是常态**——先按内置窗口找，找不到才当 niri 的 id 发出去。
                //
                // 以前这里只查内置窗口：Dock 右键「窗口」列表里的真实窗口点了
                // 没反应，撞上同号的内置窗口时还会把人家提到前台。
                if let Some(index) = self.windows.iter().position(|model| model.id == id) {
                    self.windows[index].minimized = false;
                    self.raise(id);
                } else {
                    // 真实窗口：黄灯收起过的要先移回当前工作区（`focus_real_window`）。
                    self.focus_real_window(id);
                }
            }
            menu::Command::FocusRealWindow(id) => self.focus_real_window(id),
            menu::Command::PickColor => self.niri_command(aqua_niri::Command::PickColor),
            menu::Command::PickWindow => self.niri_command(aqua_niri::Command::PickWindow),
            menu::Command::ShareFocusedWindow => {
                if let Some(id) = self.niri.focused {
                    let title = self
                        .niri
                        .windows
                        .iter()
                        .find(|window| window.id == id)
                        .map(|window| window.title.clone())
                        .unwrap_or_default();
                    self.share_target = Some(aqua_niri::ShareTarget::Window(id));
                    self.niri_command(aqua_niri::Command::SetDynamicCastWindow(id));
                    self.notify(
                        crate::i18n::t("正在共享窗口", "Sharing Window"),
                        &crate::i18n::t_fmt(
                            "共享源已切到「{}」",
                            "Cast target is now “{}”",
                            &[title],
                        ),
                    );
                } else if let Some(id) = self
                    .windows
                    .iter()
                    .find(|window| window.id == self.focused && !window.minimized)
                    .map(|window| window.id)
                {
                    // 内置窗口不是 xdg-toplevel，没有 niri 窗口 id；但它有唯一
                    // layer namespace，合成器可以只采集这一块表面。
                    let title = self
                        .windows
                        .iter()
                        .find(|window| window.id == id)
                        .map(|window| window.title().to_owned())
                        .unwrap_or_default();
                    let namespace = format!("aqua-window:{id}");
                    self.share_target = Some(aqua_niri::ShareTarget::Layer(namespace.clone()));
                    self.niri_command(aqua_niri::Command::SetDynamicCastLayer(namespace));
                    self.notify(
                        crate::i18n::t("正在共享窗口", "Sharing Window"),
                        &crate::i18n::t_fmt(
                            "共享源已切到「{}」",
                            "Cast target is now “{}”",
                            &[title],
                        ),
                    );
                } else {
                    self.alert(
                        crate::i18n::t(
                            "先打开或点中一扇窗口，再共享它。",
                            "Open or focus a window first.",
                        )
                        .to_string(),
                    );
                }
            }
            menu::Command::SharePrimaryDisplay => {
                if let Some(name) = self.niri.outputs.first().map(|output| output.name.clone()) {
                    self.share_target = Some(aqua_niri::ShareTarget::Output(name.clone()));
                    self.niri_command(aqua_niri::Command::SetDynamicCastMonitor(name.clone()));
                    self.notify(
                        crate::i18n::t("正在共享显示器", "Sharing Display"),
                        &crate::i18n::t_fmt("共享源已切到 {}", "Cast target is now {}", &[name]),
                    );
                } else {
                    self.alert(
                        crate::i18n::t(
                            "还没有拿到 niri 的输出列表，稍后再试。",
                            "No niri output list yet — try again in a moment.",
                        )
                        .to_string(),
                    );
                }
            }
            menu::Command::StopSharing => {
                self.share_target = None;
                if let Some(cast) = self.niri.casts.iter().find(|cast| cast.active) {
                    self.niri_command(aqua_niri::Command::StopCast(cast.session_id));
                } else {
                    // 没有活跃会话时至少把动态目标清掉，画面不再跟着窗口跑。
                    self.niri_command(aqua_niri::Command::ClearDynamicCastTarget);
                }
            }
            menu::Command::PauseSharing => {
                // 目标要趁清空之前记下来：清空之后 niri 的快照里只剩「未指定」。
                if self.share_target.is_none() {
                    self.share_target = self
                        .niri
                        .casts
                        .iter()
                        .find(|cast| cast.active && cast.dynamic)
                        .and_then(|cast| cast.target_ref());
                }
                if self.share_target.is_some() {
                    self.niri_command(aqua_niri::Command::ClearDynamicCastTarget);
                    self.notify(
                        crate::i18n::t("已暂停共享", "Sharing Paused"),
                        crate::i18n::t(
                            "观众看不到画面，共享会话还在；点「继续共享」恢复。",
                            "Viewers see nothing; the session stays alive. Choose Resume Sharing to come back.",
                        ),
                    );
                } else {
                    self.alert(crate::i18n::t(
                        "这一路共享不是动态目标（例如外部应用自己发起的），niri 没有暂停接口，只能停止共享。",
                        "This cast isn't a dynamic target (an external app started it); niri has no pause — stop sharing instead.",
                    ).to_string());
                }
            }
            menu::Command::ResumeSharing => {
                match self.share_target.clone() {
                    Some(aqua_niri::ShareTarget::Window(id)) => {
                        self.niri_command(aqua_niri::Command::SetDynamicCastWindow(id));
                    }
                    Some(aqua_niri::ShareTarget::Output(name)) => {
                        self.niri_command(aqua_niri::Command::SetDynamicCastMonitor(name));
                    }
                    Some(aqua_niri::ShareTarget::Layer(namespace)) => {
                        self.niri_command(aqua_niri::Command::SetDynamicCastLayer(namespace));
                    }
                    None => {
                        self.alert(crate::i18n::t(
                            "没有记住的共享目标。先选「共享当前窗口」或「共享主显示器」。",
                            "No remembered target. Pick Share Focused Window or Share Primary Display first.",
                        ).to_string());
                        return Task::none();
                    }
                }
                self.notify(
                    crate::i18n::t("已继续共享", "Sharing Resumed"),
                    self.share_target
                        .as_ref()
                        .map(aqua_niri::ShareTarget::label)
                        .unwrap_or_default()
                        .as_str(),
                );
            }

            menu::Command::Help => self.open_static(apps::Kind::Help),
            menu::Command::ChangeWallpaper => {
                self.activate_app("settings");
                self.set_settings_pane(settings::Pane::Wallpaper);
            }
            menu::Command::OpenApp(key) => self.activate_app(key),
            menu::Command::ShowAllWindows(key) => {
                for model in self.windows.iter_mut().filter(|model| model.app == key) {
                    model.minimized = false;
                }
                if let Some(id) = self
                    .windows
                    .iter()
                    .rev()
                    .find(|model| model.app == key)
                    .map(|model| model.id)
                {
                    self.raise(id);
                }
            }
            menu::Command::RevealConfig => {
                self.open_finder_at(crate::config::config_dir());
            }

            // 托盘菜单项：走 dbusmenu 的 Event，服务层负责把点击送给应用
            menu::Command::TrayItem { tray, id } => {
                self.bridge_command(aqua_bridge::Command::TrayMenuItem { tray, id });
            }
            menu::Command::ForeignItem(id) => {
                if let Some(menu) = &self.bridge.app_menu {
                    self.bridge_command(aqua_bridge::Command::AppMenuItem {
                        bus_name: menu.bus_name.clone(),
                        path: menu.path.clone(),
                        id,
                    });
                }
            }
            menu::Command::ClipboardHistory => self.toggle_clipboard(),
            menu::Command::EmojiPicker => {
                self.clipboard_open = false;
                self.open_static(apps::Kind::Emoji);
            }
        }

        Task::none()
    }

    fn paste_task_if_needed(&mut self, command: menu::Command) -> Task<Message> {
        if command == menu::Command::Paste {
            if self.bridge.online {
                self.bridge_command(aqua_bridge::Command::ReadClipboard);
                Task::none()
            } else {
                iced::clipboard::read_text()
                    .map(|result| Message::PasteText(result.ok().map(|text| text.to_string())))
            }
        } else {
            Task::none()
        }
    }

    fn clipboard_command(&mut self, command: menu::Command) -> Task<Message> {
        let id = self.focused;
        let Some(model) = self.windows.iter_mut().find(|model| model.id == id) else {
            return Task::none();
        };

        let mut text_out: Option<String> = None;

        match &mut model.content {
            apps::Content::Editor(editor) => match command {
                menu::Command::Copy => {
                    text_out = editor.content.selection();
                }
                menu::Command::Cut => {
                    text_out = editor.content.selection();
                    if text_out.is_some() {
                        editor
                            .content
                            .perform(text_editor::Action::Edit(text_editor::Edit::Delete));
                        editor.dirty = true;
                    }
                }
                _ => {}
            },
            apps::Content::Notes(board) => match command {
                menu::Command::Copy => {
                    text_out = board.content.selection();
                }
                menu::Command::Cut => {
                    text_out = board.content.selection();
                    if text_out.is_some() {
                        board
                            .content
                            .perform(text_editor::Action::Edit(text_editor::Edit::Delete));
                        board.dirty = true;
                        board.flush();
                    }
                }
                _ => {}
            },
            // PDF 文字层：⌘C 复制当前选区（和工具栏上那颗「复制选中」同一个入口）。
            apps::Content::Preview(preview) => {
                if command == menu::Command::Copy {
                    text_out = preview.selected_text();
                }
            }
            _ => {}
        }

        match text_out {
            Some(text) if self.bridge.online => {
                self.bridge_command(aqua_bridge::Command::CopyText(text));
                Task::none()
            }
            Some(text) => iced::clipboard::write(text).discard(),
            None => Task::none(),
        }
    }

    pub(crate) fn paste_into_focused(&mut self, text: &str) {
        let id = self.focused;
        let Some(model) = self.windows.iter_mut().find(|model| model.id == id) else {
            return;
        };

        match &mut model.content {
            apps::Content::Editor(editor) => {
                editor
                    .content
                    .perform(text_editor::Action::Edit(text_editor::Edit::Paste(
                        std::sync::Arc::new(text.to_string()),
                    )));
                editor.dirty = true;
            }
            apps::Content::Notes(board) => {
                board
                    .content
                    .perform(text_editor::Action::Edit(text_editor::Edit::Paste(
                        std::sync::Arc::new(text.to_string()),
                    )));
                board.dirty = true;
                board.flush();
            }
            _ => {}
        }
    }

    fn activate_menu_item(&mut self, index: usize) -> Task<Message> {
        // 右键菜单：同一套面板、同一套消息，命令从 context 里取。
        // 「打开方式 / 共享 / 标签」这类子菜单不执行命令，先把二级面板弹出来。
        if let Some(context) = self.context.take() {
            let item = context.items.get(index);
            if matches!(item, Some(menu::Item::Submenu { .. })) {
                self.context = Some(context);
                self.open_submenu(index);
                return Task::none();
            }
            let command = item.and_then(menu::Item::command);
            self.hover_item = None;
            if let Some(command) = command {
                return self.perform(command);
            }
            return Task::none();
        }

        // 先按「当前展开的菜单 + 项下标」翻成命令，再关菜单——
        // 菜单是组件，命令是业务，两者只在这里碰一次面。
        let item = self
            .open_menu
            .and_then(|menu| self.menus.get(menu))
            .and_then(|menu| menu.items.get(index));

        // 子菜单项：父菜单留着，二级面板贴在它右边。
        if matches!(item, Some(menu::Item::Submenu { .. })) {
            self.open_submenu(index);
            return Task::none();
        }

        let command = item.and_then(menu::Item::command);

        // 置灰项没有命令：回车落在它身上时连菜单都不该收（鼠标点不到它，
        // 但键盘理论上能走到——先在这儿堵住）
        let Some(command) = command else {
            return Task::none();
        };

        self.submenu = None;
        self.open_menu = None;
        self.hover_item = None;
        self.perform(command)
    }

    /// 点二级菜单项：命令执行完，父菜单和二级菜单一起收。
    fn activate_submenu_item(&mut self, index: usize) -> Task<Message> {
        let Some(submenu) = self.submenu.take() else {
            return Task::none();
        };
        let command = submenu.items.get(index).and_then(menu::Item::command);
        self.open_menu = None;
        self.context = None;
        self.hover_item = None;
        match command {
            Some(command) => self.perform(command),
            None => Task::none(),
        }
    }

    /// 把 `items[index]` 的子菜单弹在父面板右边；右边放不下就翻到左边。
    ///
    /// 父面板可能是菜单栏下拉，也可能是右键菜单。两者的左上角都已知
    /// （菜单栏按 `menu_x_fit`、右键按 `ContextMenu`），纵向偏移用
    /// `menu::item_offset` 和菜单行高同一套算，所以二级菜单正好贴着父项。
    fn open_submenu(&mut self, index: usize) -> bool {
        let (parent_x, parent_y, offset, title, children) =
            if let Some(context) = &self.context {
                let Some(menu::Item::Submenu { label, children }) = context.items.get(index) else {
                    return false;
                };
                (
                    context.x,
                    context.y,
                    menu::item_offset(&context.items, index),
                    label.clone(),
                    children.clone(),
                )
            } else if let Some(menu) = self.open_menu.and_then(|menu| self.menus.get(menu)) {
                let Some(menu::Item::Submenu { label, children }) = menu.items.get(index) else {
                    return false;
                };
                (
                    self.menu_x_fit(view_w(), menu::PANEL_WIDTH),
                    crate::menubar::HEIGHT + 4.0,
                    menu::item_offset(&menu.items, index),
                    label.clone(),
                    children.clone(),
                )
            } else {
                return false;
            };

        let screen_w = view_w();
        let screen_h = view_h();
        let height = menu::panel_height(&children);

        // 先试右边（和父面板压 4px，macOS 的二级菜单也不是完全贴边），
        // 放不下再翻到左边，最后再夹回屏幕内。
        let mut x = parent_x + menu::PANEL_WIDTH - 4.0;
        if x + menu::PANEL_WIDTH > screen_w - 8.0 {
            x = parent_x - menu::PANEL_WIDTH + 4.0;
        }
        x = x.clamp(8.0, (screen_w - menu::PANEL_WIDTH - 8.0).max(8.0));

        let mut y = parent_y + offset;
        let max_y = (screen_h - height - 8.0).max(crate::menubar::HEIGHT + 4.0);
        y = y.clamp(crate::menubar::HEIGHT + 4.0, max_y);

        self.submenu = Some(menu::SubmenuPanel {
            title,
            x: x.round(),
            y: y.round(),
            items: children,
            hover: None,
        });
        self.hover_item = None;
        true
    }

    /// ↑↓ 在打开的菜单里走一格。
    fn menu_move(&mut self, delta: i32) {
        // 二级菜单开着时，方向键在子菜单里走；关掉（← 或 Esc）才回父菜单。
        if let Some(submenu) = &mut self.submenu {
            let live: Vec<usize> = submenu
                .items
                .iter()
                .enumerate()
                .filter(|(_, item)| item.command().is_some())
                .map(|(index, _)| index)
                .collect();
            let Some(first) = live.first().copied() else {
                return;
            };
            let current = submenu.hover;
            submenu.hover = Some(match current {
                None if delta > 0 => first,
                None => live.last().copied().unwrap_or(first),
                Some(current) if delta > 0 => live
                    .iter()
                    .copied()
                    .find(|index| *index > current)
                    .unwrap_or(current),
                Some(current) => live
                    .iter()
                    .copied()
                    .rev()
                    .find(|index| *index < current)
                    .unwrap_or(current),
            });
            return;
        }

        let items = if let Some(context) = &self.context {
            &context.items
        } else if let Some(menu) = self.open_menu.and_then(|index| self.menus.get(index)) {
            &menu.items
        } else {
            return;
        };

        let live: Vec<usize> = items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.command().is_some())
            .map(|(index, _)| index)
            .collect();

        let Some(first) = live.first().copied() else {
            return; // 整份菜单都是灰的（Help 就是），键盘没处走
        };

        let next = match self.hover_item {
            None if delta > 0 => first,
            None => live.last().copied().unwrap_or(first),
            Some(current) if delta > 0 => live
                .iter()
                .copied()
                .find(|index| *index > current)
                .unwrap_or(current),
            Some(current) => live
                .iter()
                .copied()
                .rev()
                .find(|index| *index < current)
                .unwrap_or(current),
        };

        self.hover_item = Some(next);
    }

    /// ←→：换到相邻的菜单，面板跟着挪到新标题下面。
    fn menu_step(&mut self, delta: i32) {
        let Some(index) = self.open_menu else {
            return;
        };
        let count = self.menus.len() as i32;
        if count == 0 {
            return;
        }

        let index_i = index as i32;
        let next = (index_i + delta + count) % count;
        if next == index_i {
            return;
        }

        self.open_menu = Some(next as usize);
        self.hover_item = None;
        self.submenu = None;
        self.menu_anchor = Some(crate::menubar::title_x(
            self,
            next as usize,
            self.bar_has_apple(self.menu_output),
        ));
    }

    /// 回车：执行当前选中的那一项。
    fn menu_accept(&mut self) -> Task<Message> {
        if let Some(index) = self.submenu.as_ref().and_then(|submenu| submenu.hover) {
            return self.activate_submenu_item(index);
        }
        if let Some(index) = self.hover_item {
            return self.activate_menu_item(index);
        }
        Task::none()
    }

    // ── 全键盘控制：菜单栏 / Dock / 状态区 ──────────────────────────────────

    /// 菜单栏这一格是不是键盘焦点（0 苹果 / 1 应用 / 2+ 菜单）。
    pub fn bar_focused(&self, index: usize) -> bool {
        self.focus_area == Some(FocusArea::MenuBar) && self.focus_index == index
    }

    /// Dock 这一项是不是键盘焦点。
    pub fn dock_focused(&self, index: usize) -> bool {
        self.focus_area == Some(FocusArea::Dock) && self.focus_index == index
    }

    /// 状态区这一格是不是键盘焦点（序号与 `HoverStatus` 一致）。
    pub fn status_focused(&self, id: usize) -> bool {
        self.focus_area == Some(FocusArea::Status) && self.focus_index == id
    }

    /// 状态区里当前画得出来的格子，键盘只在这些格里走。
    fn live_status_ids(&self) -> Vec<usize> {
        let mut ids = vec![0, 1];
        // 蓝牙关闭时菜单栏仍保留置灰图标（menubar::trailing_ids），
        // 焦点列表必须跟着它走，否则键盘永远落不到这一格。
        if self.bridge.online {
            ids.push(2);
        }
        ids.extend([3, 4, 5]);
        ids
    }

    /// Dock 里可聚焦的图标下标（分隔条不是图标，不占焦点）。
    fn live_dock_ids(&self) -> Vec<usize> {
        (0..crate::dock::items().len()).collect()
    }

    /// ⌃F2 / ⌃F3 / ⌃F8：把键盘焦点交给外壳的一块区域。
    fn focus_area(&mut self, area: FocusArea) -> Task<Message> {
        self.focus_area = Some(area);
        self.context = None;
        self.submenu = None;
        self.open_menu = None;
        self.hover_item = None;
        self.focus_index = match area {
            FocusArea::MenuBar => 0,
            FocusArea::Dock => self.live_dock_ids().first().copied().unwrap_or(0),
            FocusArea::Status => self.live_status_ids().first().copied().unwrap_or(0),
        };
        Task::none()
    }

    /// Tab / Shift+Tab：菜单栏 → 状态区 → Dock → 窗口，Shift 反向。
    /// 进到「窗口」这一站就把外壳焦点还回去，窗口里的自绘列表继续用方向键/回车。
    fn focus_cycle(&mut self, backwards: bool) {
        // 浮层里的自绘列表：第一次 Tab 先把焦点送进结果/格子，再 Tab 才轮转外壳。
        if self.focus_area.is_none() && self.spotlight_open && !self.spot_keyboard {
            if !self.spotlight_results().is_empty() {
                self.spot_keyboard = true;
                return;
            }
        }
        if self.focus_area.is_none() && self.launchpad_open && self.launchpad_focus.is_none() {
            if !self.launchpad_entries().is_empty() {
                self.launchpad_focus = Some(0);
                return;
            }
        }

        let next = if backwards {
            match self.focus_area {
                None => Some(FocusArea::Dock),
                Some(FocusArea::MenuBar) => None,
                Some(FocusArea::Status) => Some(FocusArea::MenuBar),
                Some(FocusArea::Dock) => Some(FocusArea::Status),
            }
        } else {
            match self.focus_area {
                None => Some(FocusArea::MenuBar),
                Some(FocusArea::MenuBar) => Some(FocusArea::Status),
                Some(FocusArea::Status) => Some(FocusArea::Dock),
                Some(FocusArea::Dock) => None,
            }
        };

        self.open_menu = None;
        self.submenu = None;
        self.context = None;
        self.hover_item = None;
        match next {
            Some(area) => {
                let _ = self.focus_area(area);
            }
            None => {
                self.focus_area = None;
                // 窗口这一站：Spotlight / 启动台已经开着时，Tab 直接落进它的列表。
                if self.spotlight_open && !self.spotlight_results().is_empty() {
                    self.spot_keyboard = true;
                }
                if self.launchpad_open && self.launchpad_focus.is_none() {
                    self.launchpad_focus = self.launchpad_entries().first().map(|_| 0);
                }
            }
        }
    }

    /// 焦点区域里横向/纵向走一格。
    fn focus_move(&mut self, delta: i32) -> Task<Message> {
        let Some(area) = self.focus_area else {
            return Task::none();
        };

        match area {
            FocusArea::MenuBar => {
                let count = self.menus.len() as i32;
                if count == 0 {
                    return Task::none();
                }
                let next = (self.focus_index as i32 + delta).rem_euclid(count);
                self.focus_index = next as usize;
                // 菜单已经开着就跟着换到新标题下面；没开只挪焦点，按 ↓/回车再开。
                if self.open_menu.is_some() {
                    self.open_menu = Some(self.focus_index);
                    self.hover_item = None;
                    self.menu_output = 0;
                    self.menu_anchor = Some(crate::menubar::title_x(self, self.focus_index, true));
                }
            }
            FocusArea::Dock => {
                let ids = self.live_dock_ids();
                if ids.is_empty() {
                    return Task::none();
                }
                let current = ids
                    .iter()
                    .position(|id| *id == self.focus_index)
                    .unwrap_or(0);
                let next = (current as i32 + delta).rem_euclid(ids.len() as i32);
                self.focus_index = ids[next as usize];
            }
            FocusArea::Status => {
                let ids = self.live_status_ids();
                if ids.is_empty() {
                    return Task::none();
                }
                let current = ids
                    .iter()
                    .position(|id| *id == self.focus_index)
                    .unwrap_or(0);
                let next = (current as i32 + delta).rem_euclid(ids.len() as i32);
                self.focus_index = ids[next as usize];
            }
        }
        Task::none()
    }

    /// 回车：激活焦点所在的菜单标题 / Dock 图标 / 状态格。
    fn focus_accept(&mut self) -> Task<Message> {
        let Some(area) = self.focus_area else {
            return Task::none();
        };

        match area {
            FocusArea::MenuBar => {
                if self.open_menu.is_some() {
                    self.menu_accept()
                } else {
                    self.open_menu = Some(self.focus_index);
                    self.menu_output = 0;
                    self.hover_item = None;
                    self.menu_anchor = Some(crate::menubar::title_x(self, self.focus_index, true));
                    // 打开后直接落到第一条可执行项，再按一次回车就执行。
                    self.menu_move(1);
                    Task::none()
                }
            }
            FocusArea::Dock => {
                let index = self.focus_index;
                self.focus_area = None;
                self.update(Message::DockPressed(index))
            }
            FocusArea::Status => {
                let index = self.focus_index;
                self.focus_area = None;
                match index {
                    0 | 1 | 2 | 4 => self.update(Message::ToggleControlCenter),
                    3 => self.update(Message::ToggleSpotlight),
                    5 => self.update(Message::ToggleNotificationCenter),
                    _ => Task::none(),
                }
            }
        }
    }

    /// 真实窗口标题栏右键：由 aqua_decor 通过 `--cmd window-menu` 调起。
    ///
    /// 菜单项走 `menu::Command::NativeWindow`，动作直接转成 niri IPC；
    /// 菜单表面就是外壳现有的右键菜单，所以视觉和内置窗口完全同一条路径。
    fn open_native_window_menu(&mut self, id: u64, x: f32, y: f32) {
        let action = |label: String, action| {
            menu::Item::action(label, None, menu::Command::NativeWindow { id, action })
        };
        let items = vec![
            menu::Item::Header(crate::i18n::t("窗口", "Window").to_string()),
            action(
                crate::i18n::t("缩放", "Zoom").to_string(),
                menu::NativeWindowAction::Maximize,
            ),
            action(
                crate::i18n::t("全屏", "Fullscreen").to_string(),
                menu::NativeWindowAction::Fullscreen,
            ),
            menu::Item::Separator,
            action(
                crate::i18n::t("最小化", "Minimize").to_string(),
                menu::NativeWindowAction::Minimize,
            ),
            action(
                crate::i18n::t("关闭", "Close").to_string(),
                menu::NativeWindowAction::Close,
            ),
            menu::Item::Separator,
            action(
                crate::i18n::t("移到左侧显示器", "Move to Left Display").to_string(),
                menu::NativeWindowAction::MoveLeft,
            ),
            action(
                crate::i18n::t("移到右侧显示器", "Move to Right Display").to_string(),
                menu::NativeWindowAction::MoveRight,
            ),
        ];
        self.open_context(x, y, items);
    }

    /// 打开 Dock 的下载文件夹叠放：在 Dock 上方展开一块 4×3 的图标网格，
    /// 面板外点击收起，`Esc` 也收起。
    fn open_dock_stack(&mut self) {
        let by = crate::desktop_icons::StackBy::from_key(&self.settings.dock_stack_by);
        let entries = crate::dock::folder_entries(by);
        let total = entries.len();
        let entries: Vec<crate::dock::StackEntry> = entries
            .into_iter()
            .take(crate::dock::STACK_LIMIT)
            .map(|(path, name, is_dir)| crate::dock::StackEntry { path, name, is_dir })
            .collect();
        self.dock_stack = Some(crate::dock::Stack {
            entries,
            total,
            by,
            anchor_x: self.pointer.0,
        });
        self.dock_stack_hover = None;
        // 叠放和右键菜单互斥；否则点面板外会先命中菜单。
        self.context = None;
        self.open_menu = None;
        self.spotlight_open = false;
        self.launchpad_open = false;
        self.force_quit_open = false;
    }

    /// 相册行右键菜单：打开 / 重命名 / 删除 / 在访达中显示。
    ///
    /// 以前重命名或删除别的相册必须先点开它、再滚到侧栏底部找按钮；
    /// 现在任意一行右键就能直接做。
    fn open_photos_album_menu(&mut self, id: u64, album: std::path::PathBuf) {
        self.close_overlays();
        self.raise(id);
        self.album_ctx = Some((id, album));
        let items = vec![
            menu::Item::action(
                crate::i18n::t("打开相册", "Open Album"),
                None,
                menu::Command::PhotosAlbumOpen,
            ),
            menu::Item::Separator,
            menu::Item::action(
                crate::i18n::t("重命名…", "Rename…"),
                None,
                menu::Command::PhotosAlbumRename,
            ),
            menu::Item::action(
                crate::i18n::t("删除…", "Delete…"),
                None,
                menu::Command::PhotosAlbumDelete,
            ),
            menu::Item::Separator,
            menu::Item::action(
                crate::i18n::t("在访达中显示", "Show in Finder"),
                None,
                menu::Command::PhotosAlbumReveal,
            ),
        ];
        self.open_context(self.pointer.0, self.pointer.1, items);
    }

    /// 打开右键菜单（位置夹在屏幕里）
    fn open_context(&mut self, x: f32, y: f32, items: Vec<menu::Item>) {
        if items.is_empty() {
            return;
        }
        self.open_menu = None;
        self.submenu = None;
        self.cc_open = false;
        self.nc_open = false;
        self.spotlight_open = false;
        self.hover_item = None;
        self.tray_context = None;
        let height = menu::panel_height(&items);
        let floor = crate::menubar::HEIGHT + 4.0;
        let y = y.clamp(floor, (view_h() - height - 8.0).max(floor));
        self.context = Some(menu::ContextMenu::new(
            x.clamp(8.0, view_w() - menu::PANEL_WIDTH - 10.0),
            y,
            items,
        ));
    }

    /// 托盘图标的显示顺序：按 `settings.tray_order` 排，没记过的保持原顺序。
    ///
    /// 返回的是 `bridge.tray` 的下标，消息 / 命中测试仍然用原下标，
    /// 只有画和算位置的地方按这个顺序走。
    pub fn tray_display_order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.bridge.tray.len()).collect();
        let saved = &self.settings.tray_order;
        order.sort_by_key(|index| {
            saved
                .iter()
                .position(|key| key == &self.bridge.tray[*index].key)
                .unwrap_or(usize::MAX)
        });
        order
    }

    /// 松手：把拖着的图标插到悬停那格的位置，写回设置。
    fn commit_tray_drag(&mut self) {
        let Some(drag) = self.tray_drag.take() else {
            return;
        };
        let Some(from) = self
            .bridge
            .tray
            .iter()
            .position(|item| item.key == drag.key)
        else {
            return;
        };
        let mut order = self.tray_display_order();
        let Some(at) = order.iter().position(|index| *index == from) else {
            return;
        };
        order.remove(at);
        let target = order
            .iter()
            .position(|index| *index == drag.hover)
            .unwrap_or(order.len());
        order.insert(target, from);
        self.settings.tray_order = order
            .into_iter()
            .map(|index| self.bridge.tray[index].key.clone())
            .collect();
        self.save_settings();
    }

    /// 松手：把拖着的固定状态格插到悬停格前面，写回 `settings.status_order`。
    fn commit_status_drag(&mut self) {
        let Some(drag) = self.status_drag.take() else {
            return;
        };
        let Some(target) = drag.target else {
            return;
        };
        if target == drag.key {
            return;
        }
        let mut order = crate::menubar::fixed_status_keys(self);
        order.retain(|key| *key != drag.key);
        let at = order
            .iter()
            .position(|key| *key == target)
            .unwrap_or(order.len());
        order.insert(at, drag.key);
        self.settings.status_order = order.into_iter().map(str::to_string).collect();
        self.save_settings();
    }

    fn dock_pointer_screen_x(&self) -> Option<f32> {
        let relative = self.dock_hover?;
        let width = crate::dock::width(self.settings.dock_scale);
        Some((view_w() - width) / 2.0 + relative)
    }

    /// 打开当前选中的那条结果（回车与鼠标点击共用）
    fn spotlight_accept(&mut self) {
        if let Some(hit) = self.spotlight_results().get(self.spot_index).cloned() {
            match hit {
                crate::spotlight::Hit::App(key) => self.activate_app(key),
                crate::spotlight::Hit::Foreign(index) => {
                    // 真实应用：外壳不管它的窗口，交给服务层 `gtk-launch` 起进程，
                    // 窗口随后由 niri 报回来（Dock 的运行点、Dock 图标的映射都会跟上）。
                    if let Some(entry) = self.bridge.apps.get(index) {
                        let id = entry.id.clone();
                        self.bridge_command(aqua_bridge::Command::LaunchApp(id));
                    }
                }
                crate::spotlight::Hit::File(path) => {
                    self.open_path(path);
                }
                crate::spotlight::Hit::Calculator { value, .. } => {
                    self.open_calculator_result(value);
                }
                crate::spotlight::Hit::Setting(pane) => {
                    self.open_settings_pane(pane);
                }
                crate::spotlight::Hit::Action(command) => {
                    let _ = self.perform(command);
                }
            }
        }
        self.spotlight_open = false;
        self.query.clear();
        self.spot_index = 0;
    }

    /// Spotlight 算式回车：打开计算器并直接把结果写进显示。
    fn open_calculator_result(&mut self, value: f64) {
        self.activate_app("calculator");
        let id = self.focused;
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            if let apps::Content::Calculator(calc) = &mut model.content {
                calc.set_result(value);
            }
        }
    }

    fn finder_move_selection(&mut self, delta: i32) {
        let show_hidden = self.settings.show_hidden;
        let id = self.focused;
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            if let Some(finder) = model.content.finder_mut() {
                let count = finder.shown(show_hidden).len();
                if count == 0 {
                    return;
                }
                // 图标视图上下按一整行走，其余视图挪一行；Spotlight 等浮层不走这里。
                finder.step_vertical(delta, show_hidden);
            }
        }
    }

    fn focused_calculator_clear(&mut self) {
        let id = self.focused;
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            if let apps::Content::Calculator(calc) = &mut model.content {
                calc.key('c');
            }
        }
    }

    // ── 窗口 ─────────────────────────────────────────────────────────────────

    /// 后台任务回来了：找到正在等这个 token 的窗口套用结果。
    ///
    /// 找不到是正常的——用户可能在结果回来之前就关了窗口或翻了别的目录，
    /// 这时候悄悄丢掉，不能把旧目录的内容盖到新目录上。
    fn apply_job(&mut self, job: crate::jobs::Job) {
        match job {
            crate::jobs::Job::DirScanned { token, result } => {
                let Some(finder) = self
                    .windows
                    .iter_mut()
                    .filter_map(|model| model.content.finder_mut())
                    .find(|finder| finder.wants(token))
                else {
                    return;
                };
                finder.apply_scan(token, result);
            }
            crate::jobs::Job::DirSearched { token, query, hits } => {
                let Some(finder) = self
                    .windows
                    .iter_mut()
                    .filter_map(|model| model.content.finder_mut())
                    .find(|finder| finder.wants_search(token))
                else {
                    return;
                };
                finder.apply_search(token, &query, hits);
            }
            // 缩略图后台解完（P0-3）：结果已经在 `assets` 的缓存里，这里没有
            // 状态要改；它的作用只是让 `dirty_of` 认出「照片窗该重画了」。
            crate::jobs::Job::ThumbReady { .. } => {}
            crate::jobs::Job::PdfRendered { token, result } => {
                let Some(preview) = self
                    .windows
                    .iter_mut()
                    .filter_map(|model| model.content.preview_mut())
                    .find(|preview| preview.wants(token))
                else {
                    return;
                };
                preview.apply_pdf(token, result);
            }
            crate::jobs::Job::PdfTextExtracted { token, result } => {
                let Some(preview) = self
                    .windows
                    .iter_mut()
                    .filter_map(|model| model.content.preview_mut())
                    .find(|preview| preview.wants_text(token))
                else {
                    return;
                };
                preview.apply_pdf_text(token, result);
            }
            crate::jobs::Job::FileOpDone {
                token,
                targets,
                verb,
                result,
            } => {
                let failure = result.as_ref().err().cloned();
                let handled = self
                    .windows
                    .iter_mut()
                    .filter_map(|model| model.content.finder_mut())
                    .find(|finder| finder.wants_op(token))
                    .map(|finder| finder.apply_file_op(token, targets, verb, result));

                // Finder 窗口里的红色横幅只在窗口开着时看得到；失败时再往
                // 通知栈顶放一条，用户切走了也知道文件没复制成功。
                if handled == Some(false) {
                    if let Some(error) = failure {
                        self.notify(
                            &crate::i18n::t_fmt("{}失败", "{} failed", &[verb.to_string()]),
                            &error,
                        );
                    }
                }
            }
            crate::jobs::Job::RatesFetched { result } => {
                // 汇率是每扇计算器窗口各自的一份缓存；一次更新把所有窗口都刷一遍。
                for model in self.windows.iter_mut() {
                    if let apps::Content::Calculator(calc) = &mut model.content {
                        calc.apply_rates_result(result.clone());
                    }
                }
            }
            crate::jobs::Job::PrintersListed { token, result } => {
                if let Some(sheet) = self.print.as_mut() {
                    sheet.apply_printers(token, result);
                }
            }
            crate::jobs::Job::PrintSubmitted { token, result } => {
                if let Some(sheet) = self.print.as_mut() {
                    sheet.apply_submitted(token, result);
                }
            }
            crate::jobs::Job::ScannedDevicesListed { token, result } => {
                for model in self.windows.iter_mut() {
                    if let apps::Content::Settings(settings) = &mut model.content {
                        settings.scan.apply_devices(token, result.clone());
                    }
                }
            }
            crate::jobs::Job::ScanFinished { token, result } => {
                for model in self.windows.iter_mut() {
                    if let apps::Content::Settings(settings) = &mut model.content {
                        settings.scan.apply_scanned(token, result.clone());
                    }
                }
            }
            crate::jobs::Job::ServerMounted { token, result } => {
                self.finish_connect(token, result);
            }
            // ── 软件更新 ─────────────────────────────────────────
            //
            // 回执里的 `token` 对不上就丢掉：用户可能连点了两次，
            // 拿旧结果去覆盖新状态会让界面倒退。
            crate::jobs::Job::UpdateChecked {
                token,
                availability,
            } => {
                if token != self.update.token {
                    return;
                }
                self.update.phase = crate::update::Phase::Idle;
                self.update.availability = availability;
                // 记下检查时间：自动检查的 24 小时节流就看它。
                self.update.config.last_check = chrono::Local::now().timestamp();
                let _ = self.update.config.save();
                // 清单换了，盘上「已下载」的判断也要跟着换。
                self.update.refresh_local();
                if let Some(manifest) = self.update.availability.manifest() {
                    let path = crate::update::bundle_path(manifest);
                    if path.exists() {
                        self.update.bundle = Some(path);
                    } else {
                        self.update.bundle = None;
                    }
                }
            }
            crate::jobs::Job::UpdateProgress {
                token,
                received,
                total,
            } => {
                if token != self.update.token {
                    return;
                }
                self.update.received = received;
                if total > 0 {
                    self.update.total = total;
                }
            }
            crate::jobs::Job::UpdateDownloaded { token, result } => {
                if token != self.update.token {
                    return;
                }
                self.update.phase = crate::update::Phase::Idle;
                self.update.notice = Some(match result {
                    Ok(path) => {
                        self.update.bundle = Some(path);
                        crate::i18n::t(
                            "下载完成，sha256 校验通过。",
                            "Downloaded; sha256 verified.",
                        )
                        .to_string()
                    }
                    Err(error) => error,
                });
            }
            crate::jobs::Job::UpdateInstalled { token, result } => {
                if token != self.update.token {
                    return;
                }
                self.update.phase = crate::update::Phase::Idle;
                self.update.notice = Some(match result {
                    Ok(report) => {
                        // 装完重读 build 与回滚点：这张卡马上要显示新版本。
                        self.update.build = crate::update::BuildInfo::current();
                        self.update.refresh_local();
                        // 版本已经追平，别再让「安装」按钮指向刚装过的那个包。
                        self.update.bundle = None;
                        self.update.availability = crate::update::Availability::UpToDate;
                        crate::i18n::t_fmt(
                            "已更新到 {}（{} 个文件）。注销后生效，旧文件在 {}，可一键回滚。",
                            "Updated to {} ({} files). Log out to apply; the old files are in {} for rollback.",
                            &[
                                report.version,
                                report.files.to_string(),
                                report.backup.display().to_string(),
                            ],
                        )
                    }
                    Err(error) => error,
                });
            }
            crate::jobs::Job::UpdateRolledBack { token, result } => {
                if token != self.update.token {
                    return;
                }
                self.update.phase = crate::update::Phase::Idle;
                self.update.build = crate::update::BuildInfo::current();
                self.update.refresh_local();
                self.update.notice = Some(match result {
                    Ok(text) => text,
                    Err(error) => error,
                });
            }
            crate::jobs::Job::AppInstallFinished { token, result } => {
                if token != self.update.token {
                    return;
                }
                self.update.notice = Some(match result {
                    Ok(text) => text,
                    Err(error) => error,
                });
                // 装/卸完立刻刷新两张列表，别让用户再点一次「刷新」。
                self.update.refresh_local();
            }
        }
    }

    /// 发一次「检查更新」。地址没配就直接说清楚，不去打网络。
    fn start_update_check(&mut self) {
        let url = self.update.manifest_url();
        if url.trim().is_empty() {
            self.update.availability = crate::update::Availability::Failed(
                crate::i18n::t(
                    "还没有配置更新服务器（这一栏填 manifest 地址）。",
                    "No update server configured yet (fill in a manifest URL).",
                )
                .to_string(),
            );
            return;
        }
        let token = crate::jobs::next_token();
        self.update.token = token;
        self.update.phase = crate::update::Phase::Checking;
        self.update.notice = None;
        if !crate::jobs::spawn_update_check(
            token,
            url,
            self.update.build.clone(),
            self.update.config.channel,
        ) {
            self.update.phase = crate::update::Phase::Idle;
            self.update.notice = Some(
                crate::i18n::t("起不了检查线程。", "Could not start the update check.").to_string(),
            );
        }
    }

    /// 开机自动检查：只在「开了自动检查 + 配了服务器 + 24 小时没查过」时触发。
    ///
    /// 检查失败不弹通知——大部分时候是没网，开机弹一句「检查更新失败」
    /// 只会让人以为系统坏了。结论留在设置页里，用户点进去才看到。
    fn maybe_auto_check_update(&mut self) {
        let config = &self.update.config;
        if !config.auto_check || config.manifest_url.trim().is_empty() || !config.stale(24) {
            return;
        }
        self.start_update_check();
    }

    /// 关掉前台窗口：真实窗口交给 niri，内置窗口走自绘关窗（含未保存确认）。
    fn close_front(&mut self) {
        match self.front() {
            Front::Native { id, .. } => {
                self.niri_command(aqua_niri::Command::CloseWindow(id));
            }
            Front::Builtin(_) => {
                if self.focused != u64::MAX {
                    self.close_window(self.focused);
                }
            }
        }
    }

    /// 最小化前台窗口（黄灯）。
    fn minimise_front(&mut self) {
        match self.front() {
            Front::Native { id, .. } => {
                self.niri_command(aqua_niri::Command::MinimizeWindow(id));
                self.focused = u64::MAX;
            }
            Front::Builtin(_) => {
                if self.focused != u64::MAX {
                    self.minimise_window(self.focused);
                }
            }
        }
    }

    /// 缩放前台窗口（绿灯）：真实窗口按当前高度决定是最大化还是收回。
    fn zoom_front(&mut self) {
        match self.front() {
            Front::Native { id, .. } => {
                let height = self
                    .niri
                    .windows
                    .iter()
                    .find(|window| window.id == id)
                    .map(|window| window.layout.size.1)
                    .unwrap_or(0);
                let work = (view_h() - crate::menubar::HEIGHT) as u32;
                self.niri_command(aqua_niri::Command::ZoomWindow {
                    id,
                    maximize: height + 4 < work,
                });
            }
            Front::Builtin(_) => {
                if self.focused != u64::MAX {
                    self.zoom_window(self.focused);
                }
            }
        }
    }

    pub fn close_window(&mut self, id: u64) {
        // 日历「新建日程」填了一半就关窗：以前整份草稿直接蒸发。
        if let Some(model) = self.windows.iter().find(|model| model.id == id)
            && let Some(calendar) = model.content.calendar()
            && calendar.has_draft()
        {
            let name = calendar
                .draft_title
                .trim()
                .is_empty()
                .then(|| crate::i18n::t("未命名日程", "Untitled Event").to_string())
                .unwrap_or_else(|| calendar.draft_title.trim().to_string());
            self.confirm = Some(Confirm {
                title: crate::i18n::t("要存储这条日程吗？", "Do you want to save this event?")
                    .to_string(),
                body: crate::i18n::t_fmt(
                    "「{}」还没存进日历，关窗后填写的内容会丢失。",
                    "“{}” hasn’t been added to the calendar yet; closing will discard what you typed.",
                    &[name],
                ),
                action: ConfirmAction::CalendarDraft { window: id },
            });
            return;
        }
        // 预览里的旋转 / 裁剪 / 标注只活在缓存图里，关窗前必须问一句：
        // 以前按红点直接销毁窗口，用户以为改的是原文件、结果全丢。
        if let Some(model) = self.windows.iter().find(|model| model.id == id)
            && let Some(preview) = model.content.preview()
            && preview.has_unsaved_edits()
        {
            let name = preview.title();
            self.confirm = Some(Confirm {
                title: crate::i18n::t("要保留对图片的更改吗？", "Do you want to keep the changes?")
                    .to_string(),
                body: crate::i18n::t_fmt(
                    "「{}」的旋转、裁剪或标注还没导出。导出会另存一份副本，原文件不受影响。",
                    "Your rotation, crop, or marks on “{}” haven’t been exported. Exporting saves a copy; the original stays untouched.",
                    &[name],
                ),
                action: ConfirmAction::PreviewUnsaved { window: id },
            });
            return;
        }
        self.close_window_now(id);
    }

    /// 真正销毁窗口（编辑器的未保存检查已在外层走过）。
    fn close_window_now(&mut self, id: u64) {
        // 编辑器有未保存内容时先问一句，不能直接扔
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            if let Some(editor) = model.content.editor_mut() {
                if !editor.request_close() {
                    return;
                }
            }
            if let apps::Content::Notes(board) = &mut model.content {
                board.flush();
            }
        }

        if !self.settings.reduce_motion && crate::window::animations_enabled() {
            if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                model.anim.close();
            }
            if self.focused == id {
                self.focused = self.focus_candidate();
            }
            return;
        }

        let before = self.windows.len();
        self.windows.retain(|model| model.id != id);

        if self.windows.len() != before && self.focused == id {
            // 焦点交给最上层还看得见的窗口（最小化的不能再接焦点）
            self.focused = self.focus_candidate();
        }
    }

    pub(crate) fn minimise_window(&mut self, id: u64) {
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            if crate::window::animations_enabled() && !self.settings.reduce_motion {
                // 向下滑出一整屏，落到 Dock 后面；到点由 `WindowAnimTick` 收口。
                let distance = (view_h() - model.render_y() + 12.0).max(120.0);
                model.anim.minimize(distance);
            } else {
                model.minimized = true;
                model.anim.settle();
            }
            // 不清 `zoomed`：macOS 收进 Dock 再点回来还是最大化状态。
            // 以前这里把 zoomed 置 false，窗口回来时几何仍是满屏、外扩却按普通窗口算，
            // 表面被裁成 1600x900 而内容被 inset 挤偏——真机就是这么把侧栏
            // 画到屏幕外、标题栏上下错位的。
        }
        if self.focused == id {
            // `focus_candidate` 跳过 minimizing 的窗口，焦点当场转移；
            // 动画只是视觉残留，不再吃键盘。
            self.focused = self.focus_candidate();
        }
    }

    /// F11：显示桌面 / 放回所有窗口。
    ///
    /// 内置窗口走黄灯同一条最小化路径（有动画），真实窗口交给 niri 的
    /// `MinimizeWindow`；恢复时内置窗口直接取消 `minimized`，真实窗口用
    /// `RestoreWindow` 按当前可见工作区放回。
    pub(crate) fn toggle_show_desktop(&mut self) {
        if self.show_desktop {
            self.show_desktop = false;
            for id in std::mem::take(&mut self.show_desktop_builtin) {
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    model.minimized = false;
                    model.anim.settle();
                }
            }
            let workspace = self.active_visible_workspace().unwrap_or(1);
            for id in std::mem::take(&mut self.show_desktop_native) {
                self.niri_command(aqua_niri::Command::RestoreWindow { id, workspace });
            }
            self.focused = self.focus_candidate();
            return;
        }

        // 浮层先收：桌面上留一块 Spotlight 不叫「显示桌面」。
        self.close_overlays();
        self.show_desktop = true;
        let builtin: Vec<u64> = self
            .windows
            .iter()
            .filter(|model| !model.minimized)
            .map(|model| model.id)
            .collect();
        for id in &builtin {
            self.minimise_window(*id);
        }
        self.show_desktop_builtin = builtin;

        let native: Vec<u64> = self
            .niri
            .windows
            .iter()
            .filter(|window| !self.real_window_minimized(window))
            .map(|window| window.id)
            .collect();
        for id in &native {
            self.niri_command(aqua_niri::Command::MinimizeWindow(*id));
        }
        self.show_desktop_native = native;
        self.focused = u64::MAX;
    }

    /// 键盘事件该不该落到桌面：没有窗口接管焦点、也没有浮层/菜单抢键。
    pub(crate) fn desktop_keyboard_active(&self) -> bool {
        self.focused == u64::MAX
            && self.focus_area.is_none()
            && !self.spotlight_open
            && !self.cc_open
            && !self.nc_open
            && !self.launchpad_open
            && !self.force_quit_open
            && self.open_menu.is_none()
            && self.context.is_none()
            && self.status_menu.is_none()
            && !self.session.asleep()
    }

    /// Dock 松手：没拖动就是点击启动，拖动过就把新顺序落盘；
    /// 拖出 Dock 表面则把这一项从固定项里删掉（macOS 的 puff）。
    fn finish_dock_drag(&mut self) -> Task<Message> {
        let Some(drag) = self.dock_drag.take() else {
            return Task::none();
        };
        if drag.moved && drag.removing {
            self.dock_bubble = None;
            self.dock_bubble_at = None;
            self.dock_hover = None;
            self.dock_anim.hover(None);
            // 拖到桌面上松手：先做一个应用替身（macOS 的 alias），再从 Dock
            // 移除。拖到别的窗口 / 菜单栏不算「放到桌面」，只按原逻辑移除。
            self.place_dock_alias_on_desktop(drag.key);
            if !self.drop_dock_key(drag.key) {
                // 拖出去的不是固定项（比如文件夹/废纸篓）：什么都不做
                return Task::none();
            }
            self.apply_settings();
            Task::none()
        } else if drag.moved {
            // 顺序已经在 DockHover 里实时换过，这里只负责落盘。
            self.apply_settings();
            Task::none()
        } else {
            let index = crate::dock::items()
                .iter()
                .position(|item| item.key == drag.key)
                .unwrap_or(drag.target);
            self.update(Message::DockPressed(index))
        }
    }

    /// 从固定项里删掉一个 key；没删到返回 false（文件夹/废纸篓这类不可移除项）。
    fn drop_dock_key(&mut self, key: &str) -> bool {
        let before = self.settings.dock_apps.len();
        self.settings.dock_apps.retain(|known| known != key);
        if self.settings.dock_apps.len() == before {
            return false;
        }
        crate::dock::set_dock_keys(&self.settings.dock_apps);
        true
    }

    /// 从程序坞拖到桌面松手：写一个 `.app` 替身，双击能回到同一个应用。
    ///
    /// 只对应用项做；下载文件夹 / 废纸篓 / 用户自己拖进来的文件本来就有实体，
    /// 拖出 Dock 只是「取消固定」，不再复制一份。
    fn place_dock_alias_on_desktop(&mut self, key: &'static str) {
        if key == "folder"
            || key == "trash"
            || key == "launchpad"
            || crate::dock::is_item_key(key)
            || !self.pointer_over_desktop()
        {
            return;
        }
        let Some(name) = crate::dock::name_of(key) else {
            return;
        };
        match crate::desktop_icons::create_app_shortcut(&self.desktop_icons.dir, key) {
            Ok(path) => {
                self.desktop_icons.reload();
                // 替身是刚写出来的：不管这次松手走的是 `DragEnd` 还是 `DockRelease`，
                // 下一帧都得把桌面那一块重画一遍。
                self.desktop_repaint = true;
                let file = path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_default();
                self.notify(
                    crate::i18n::t("程序坞", "Dock"),
                    &crate::i18n::t_fmt(
                        "已把「{}」的替身放到桌面（{}）",
                        "Put an alias of “{}” on the Desktop ({})",
                        &[name.to_string(), file],
                    ),
                );
            }
            Err(error) => {
                self.notify(crate::i18n::t("程序坞", "Dock"), &error);
            }
        }
    }

    /// `pump` 在每条消息 `update` 之后问一句：桌面是不是刚被改过？取完即清。
    pub fn take_desktop_repaint(&mut self) -> bool {
        std::mem::take(&mut self.desktop_repaint)
    }

    /// 「桌面」的几何判定：不在 Dock、菜单栏、任何可见窗口上，就算桌面。
    fn pointer_over_desktop(&self) -> bool {
        let (x, y) = self.pointer;
        if x < 0.0 || y < 0.0 || x >= view_w() || y >= view_h() {
            return false;
        }
        if y < crate::menubar::HEIGHT || crate::dock::contains(self, x, y) {
            return false;
        }
        !self.windows.iter().rev().any(|model| {
            !model.minimized
                && crate::surfaces::window_visible(self, model)
                && x >= model.x
                && x < model.x + model.w
                && y >= model.y
                && y < model.y + model.h
        })
    }

    /// 桌面方向键：↑↓ 走一格，←→ 走一列；⇧ 从锚点连选。
    fn desktop_move(&mut self, delta: i32) {
        let count = self.desktop_icons.entries.len();
        if count == 0 {
            return;
        }
        let Some(current) = self
            .desktop_icons
            .selected
            .or_else(|| self.desktop_icons.selection.iter().next().copied())
        else {
            self.desktop_icons.select_only(0);
            return;
        };
        let step = delta;
        let next = (current as i32 + step).clamp(0, count as i32 - 1) as usize;
        if self.pick_shift {
            self.desktop_icons.select_range(next);
        } else {
            self.desktop_icons.select_only(next);
        }
    }

    /// 下一个能接焦点的窗口：最上层、没最小化、也没在关闭动画里的那一扇
    fn focus_candidate(&self) -> u64 {
        self.windows
            .iter()
            .rev()
            .find(|model| {
                !model.minimized
                    && !model.anim.closing()
                    && !model.anim.minimizing()
                    && crate::surfaces::window_visible(self, model)
            })
            .map(|model| model.id)
            .unwrap_or(u64::MAX)
    }

    /// 用户正在看的那块输出（`surfaces::screens` 的下标）。
    ///
    /// 跟随 niri 的全局焦点工作区；没有 niri 会话 / 还没报输出时回落到主屏。
    pub fn focus_output(&self) -> u8 {
        let screens = crate::surfaces::screens(self);
        if screens.is_empty() {
            return 0;
        }
        self.niri
            .focused_workspace()
            .and_then(|workspace| workspace.output.as_deref())
            .and_then(|name| {
                screens
                    .iter()
                    .position(|screen| screen.name.as_deref() == Some(name))
            })
            .unwrap_or_else(|| crate::surfaces::primary(&screens)) as u8
    }

    /// 当前焦点工作区的 id；没有 niri 会话时是 0（= 窗口不绑定工作区）。
    pub fn active_workspace(&self) -> u64 {
        self.niri
            .focused_workspace()
            .map(|workspace| workspace.id)
            .unwrap_or(0)
    }

    /// 把一扇内置窗口「叫到眼前」：在别的工作区就先切过去，在别的屏上就搬过来。
    ///
    /// Dock 点击、窗口菜单、Spotlight 都走这条：窗口有了工作区归属以后，
    /// 光 `raise` 只是改了模型里的前后顺序，屏幕上它还在别的桌面里。
    fn reveal_window(&mut self, id: u64) {
        let Some((output, workspace)) = self
            .windows
            .iter()
            .find(|model| model.id == id)
            .map(|model| (model.output, model.workspace))
        else {
            return;
        };
        let visible = self
            .windows
            .iter()
            .find(|model| model.id == id)
            .is_some_and(|model| crate::surfaces::window_visible(self, model));
        if visible {
            self.raise(id);
            return;
        }

        if output == self.focus_output() && workspace != 0 {
            // 同一块屏、另一个工作区：切过去（macOS 点 Dock 也是这个行为）
            self.switch_to_workspace(workspace);
            self.raise(id);
            return;
        }

        // 另一块屏（或者工作区信息还没到）：把窗口搬到眼前这块屏的当前工作区。
        // 不搬的话，屏幕上什么都不会发生，用户只会觉得「点了一下没反应」。
        let target_output = self.focus_output();
        let screens = crate::surfaces::screens(self);
        let (screen_w, screen_h) = screens
            .get(target_output as usize)
            .map(|screen| (screen.width, screen.height))
            .unwrap_or((view_w(), view_h()));
        let active = self.active_workspace();
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            model.output = target_output;
            if active != 0 {
                model.workspace = active;
            }
            model.minimized = false;
            model.x = model.x.clamp(0.0, (screen_w - model.w).max(0.0));
            model.y = model.y.clamp(
                crate::menubar::HEIGHT,
                (screen_h - model.h).max(crate::menubar::HEIGHT),
            );
        }
        self.raise(id);
    }

    /// 切到某个工作区（按可见序号发 `FocusWorkspace`；最小化区不占号）。
    fn switch_to_workspace(&self, workspace: u64) {
        if workspace == 0 {
            return;
        }
        let rank = self
            .niri
            .workspaces
            .iter()
            .filter(|workspace| !workspace.is_aqua_minimized())
            .position(|candidate| candidate.id == workspace);
        if let Some(rank) = rank {
            if let Some(tx) = &self.niri_cmd {
                let _ = tx.send(aqua_niri::Command::FocusWorkspace(rank as u8 + 1));
            }
        }
    }

    /// 工作区切换之后：焦点如果留在已经收起来的窗口上，交给还看得见的那一扇。
    ///
    /// 不这么做的话，键盘会被一扇屏幕上并不存在的窗口拿着（`keyboard_target`
    /// 还认它），表现就是「切回工作区以后打不了字」。
    fn reconcile_focus(&mut self) {
        let still_visible = self
            .windows
            .iter()
            .find(|model| model.id == self.focused)
            .is_some_and(|model| crate::surfaces::window_visible(self, model));
        if !still_visible {
            self.focused = self.focus_candidate();
        }
    }

    /// 把内置窗口挪到相邻显示器（窗口菜单「移到显示器」）。
    ///
    /// 返回 `false` 表示当前没有内置窗口可挪（交给 niri 的
    /// `MoveWindowToMonitor*` 去处理真实窗口）。
    pub(crate) fn move_builtin_window(&mut self, id: u64, dir: crate::surfaces::ScreenDir) -> bool {
        let screens = crate::surfaces::screens(self);
        let Some(model) = self.windows.iter().find(|model| model.id == id) else {
            return false;
        };
        let index = (model.output as usize).min(screens.len().saturating_sub(1));
        let Some(target) = crate::surfaces::neighbour(&screens, index, dir) else {
            return false;
        };
        let Some(target_screen) = screens.get(target).cloned() else {
            return false;
        };

        // 目标屏上此刻激活的工作区：不跟着换，窗口会被 `window_visible`
        // 判成「不属于这个桌面」，挪过去等于凭空消失。
        let workspace = self
            .niri
            .workspaces
            .iter()
            .find(|workspace| {
                workspace.active && workspace.output.as_deref() == target_screen.name.as_deref()
            })
            .map(|workspace| workspace.id)
            .unwrap_or(0);

        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            // 按相对位置搬：主屏左上角那扇挪到副屏还是左上角附近。
            let source = screens
                .get(index)
                .cloned()
                .unwrap_or_else(|| target_screen.clone());
            let rx = if source.width > 1.0 {
                model.x / source.width
            } else {
                0.0
            };
            let ry = if source.height > 1.0 {
                model.y / source.height
            } else {
                0.0
            };

            model.output = target as u8;
            model.workspace = workspace;

            if model.fullscreen {
                model.x = 0.0;
                model.y = 0.0;
                model.w = target_screen.width;
                model.h = target_screen.height;
            } else if model.zoomed {
                model.x = 0.0;
                model.y = crate::menubar::HEIGHT;
                model.w = target_screen.width;
                model.h = target_screen.height - crate::menubar::HEIGHT;
            } else {
                let max_x = (target_screen.width - model.w).max(0.0);
                let max_y = (target_screen.height - model.h).max(crate::menubar::HEIGHT);
                model.x = (rx * target_screen.width).clamp(0.0, max_x);
                model.y = (ry * target_screen.height).clamp(crate::menubar::HEIGHT, max_y);
            }
        }

        self.raise(id);
        true
    }

    pub(crate) fn zoom_window(&mut self, id: u64) {
        // 「铺满」是按这扇窗所在的那块输出算的：副屏上最大化不该按主屏的宽高。
        let screens = crate::surfaces::screens(self);
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            model.anim.settle();
            let (screen_w, screen_h) = screens
                .get(model.output as usize)
                .map(|screen| (screen.width, screen.height))
                .unwrap_or((view_w(), view_h()));
            if model.zoomed {
                let (x, y, w, h) = model.restore;
                model.x = x;
                model.y = y;
                model.w = w;
                model.h = h;
                model.zoomed = false;
            } else {
                model.restore = (model.x, model.y, model.w, model.h);
                // 最大化铺满「菜单栏以下、输出以内」。`surfaces::scene` 对
                // `zoomed` 的窗口不下发投影外扩，所以这里可以真的取满宽高，
                // 不会被 sway 裁掉（真机：以前 1552 宽 + 左右各 100 外扩
                // 超出 1600，右边 152px 内容整块被切）。
                model.x = 0.0;
                model.y = crate::menubar::HEIGHT;
                model.w = screen_w;
                model.h = screen_h - crate::menubar::HEIGHT;
                model.zoomed = true;
            }
        }
    }

    /// 把内置窗口拼到屏幕左 / 右半边（标题栏右键菜单）。
    ///
    /// 和 macOS 的「将窗口拼贴到屏幕左/右半边」同义：占满菜单栏以下的工作区，
    /// 宽度取一半。已经全屏 / 最大化的窗口先退回普通状态再拼，否则退出全屏时
    /// 会拿拼贴后的几何当恢复点。
    pub(crate) fn snap_window(&mut self, id: u64, right: bool) {
        let screens = crate::surfaces::screens(self);
        let Some(model) = self.windows.iter_mut().find(|model| model.id == id) else {
            return;
        };
        model.anim.settle();
        model.minimized = false;
        let (screen_w, screen_h) = screens
            .get(model.output as usize)
            .map(|screen| (screen.width, screen.height))
            .unwrap_or((view_w(), view_h()));
        if model.fullscreen {
            let (x, y, w, h) = model.fullscreen_restore;
            model.x = x;
            model.y = y;
            model.w = w;
            model.h = h;
            model.fullscreen = false;
        }
        if model.zoomed {
            let (x, y, w, h) = model.restore;
            model.x = x;
            model.y = y;
            model.w = w;
            model.h = h;
            model.zoomed = false;
        }
        model.restore = (model.x, model.y, model.w, model.h);
        let half = (screen_w / 2.0).round();
        model.x = if right { screen_w - half } else { 0.0 };
        model.y = crate::menubar::HEIGHT;
        model.w = half;
        model.h = (screen_h - crate::menubar::HEIGHT).max(120.0);
        self.remember_geometry();
    }

    /// 指定内置窗口全屏/退出全屏（绿灯单击）。
    ///
    /// 按窗口自己所在的那块屏取几何，副屏全屏不会铺到主屏尺寸。
    pub(crate) fn fullscreen_window(&mut self, id: u64) -> bool {
        let screens = crate::surfaces::screens(self);
        let Some(model) = self.windows.iter_mut().find(|model| model.id == id) else {
            return false;
        };
        if model.minimized {
            return false;
        }
        model.anim.settle();
        let (screen_w, screen_h) = screens
            .get(model.output as usize)
            .map(|screen| (screen.width, screen.height))
            .unwrap_or((view_w(), view_h()));
        if model.fullscreen {
            let (x, y, w, h) = model.fullscreen_restore;
            model.x = x;
            model.y = y;
            model.w = w;
            model.h = h;
            model.fullscreen = false;
        } else {
            model.fullscreen_restore = (model.x, model.y, model.w, model.h);
            model.x = 0.0;
            model.y = 0.0;
            model.w = screen_w;
            model.h = screen_h;
            model.fullscreen = true;
            // 全屏优先于「最佳尺寸」，退出后回到全屏前的几何。
            model.zoomed = false;
        }
        self.remember_geometry();
        true
    }

    /// 当前焦点窗口全屏/退出全屏。
    ///
    /// 内置窗口自己铺满；焦点不在内置窗口时，把命令交给 niri 的
    /// `FullscreenWindow`（不动窗口几何，由合成器管）。
    fn toggle_fullscreen(&mut self) {
        if self.focused_window().is_some_and(|model| !model.minimized) {
            self.fullscreen_window(self.focused);
            return;
        }

        if let Some(window) = self.niri.windows.iter().find(|window| window.focused) {
            if let Some(tx) = &self.niri_cmd {
                let _ = tx.send(aqua_niri::Command::Action("FullscreenWindow"));
            }
            let _ = window;
        }
    }

    fn bring_all_to_front(&mut self) {
        for model in &mut self.windows {
            model.minimized = false;
        }
        if let Some(id) = self.windows.last().map(|model| model.id) {
            self.focused = id;
        }
    }

    /// 强制退出外部应用：按 `.desktop` 的 `Exec` 取可执行名，`pkill -KILL -x`。
    ///
    /// 和「退出」分开：退出是关窗（应用自己决定要不要保留进程），这个是
    /// 用户明确要它立刻死；只对 `.desktop` 应用有意义。
    fn force_quit_desktop(&mut self, key: &'static str) {
        let Some(id) = crate::dock::desktop_id(key) else {
            return;
        };
        self.bridge_command(aqua_bridge::Command::QuitApp { id, force: true });
        crate::dock::clear_running_desktop(key);
        self.refresh_real_running();
    }

    /// 打开打印面板：编辑器打「眼前这份缓冲区」（未保存的改动也算），
    /// 预览打当前文件。别的应用没有可打印的文档，不弹。
    fn open_print(&mut self) {
        // 先把「打什么」取成 owned 值：后面要 `self.notify` / 改字段，
        // 不能一边拿着 `focused_window()` 的借用一边改 `self`。
        let job = {
            let Some(model) = self.focused_window() else {
                return;
            };
            match &model.content {
                apps::Content::Editor(editor) => {
                    crate::print::write_temp(editor.content.text().as_str())
                        .map(|path| (editor.title(), path, true))
                }
                apps::Content::Preview(preview) => preview
                    .path
                    .clone()
                    .map(|path| (preview.title(), path, false))
                    .ok_or_else(|| {
                        crate::i18n::t("预览里没有打开的文件。", "No file is open in Preview.")
                            .to_string()
                    }),
                _ => return,
            }
        };

        let (title, path, temporary) = match job {
            Ok(job) => job,
            Err(error) => {
                self.notify(crate::i18n::t("无法打印", "Cannot Print"), &error);
                return;
            }
        };

        self.close_print();
        self.print = Some(crate::print::Sheet::new(title, path, temporary));
        self.refresh_printers();
    }

    /// 列打印机（后台跑 `lpstat`；线程起不来就同步跑一次）。
    fn refresh_printers(&mut self) {
        let Some(sheet) = self.print.as_mut() else {
            return;
        };
        let token = crate::jobs::next_token();
        sheet.list_token = token;
        sheet.loading = true;
        sheet.error = None;

        if !crate::jobs::spawn_printers(token) {
            let result = crate::print::list_printers();
            sheet.apply_printers(token, result);
        }
    }

    /// 提交打印任务。
    fn submit_print(&mut self) {
        let Some(sheet) = self.print.as_mut() else {
            return;
        };
        if sheet.loading || sheet.busy || sheet.done.is_some() {
            return;
        }
        let Some(printer) = sheet.selected.clone() else {
            sheet.error =
                Some(crate::i18n::t("没有选择打印机。", "No printer selected.").to_string());
            return;
        };

        let token = crate::jobs::next_token();
        sheet.submit_token = token;
        sheet.busy = true;
        sheet.error = None;

        let path = sheet.path.clone();
        let copies = sheet.copies;
        let title = sheet.title.clone();
        let options = sheet.options.clone();
        if !crate::jobs::spawn_print(
            token,
            path.clone(),
            printer.clone(),
            copies,
            title.clone(),
            options.clone(),
        ) {
            let result = crate::print::submit_with(&path, &printer, copies, &title, &options);
            sheet.apply_submitted(token, result);
        }
    }

    /// 关掉打印面板；编辑器留下的临时文件一起收掉。
    fn close_print(&mut self) {
        if let Some(sheet) = self.print.take() {
            sheet.cleanup();
        }
    }

    /// 打开「连接到服务器」。不重置已经输入了一半的内容：
    /// 用户关掉面板再打开，地址还在。
    fn open_connect(&mut self) {
        self.open_menu = None;
        self.spotlight_open = false;
        self.clipboard_open = false;
        if self.connect.is_none() {
            self.connect = Some(crate::connect::Model::default());
        }
    }

    /// 解析地址、拼凭据，再把 `gio mount` 丢到后台。
    fn submit_connect(&mut self) {
        let uri = {
            let Some(model) = self.connect.as_ref() else {
                return;
            };
            if model.busy {
                return;
            }
            let target = match crate::connect::parse_target(&model.address) {
                Ok(target) => target,
                Err(error) => {
                    if let Some(model) = self.connect.as_mut() {
                        model.error = Some(error);
                    }
                    return;
                }
            };
            crate::connect::build_uri(&target, &model.user, &model.password)
        };

        let token = crate::jobs::next_token();
        let Some(model) = self.connect.as_mut() else {
            return;
        };
        model.token = token;
        model.busy = true;
        model.error = None;

        if !crate::jobs::spawn_server_mount(token, uri.clone()) {
            let result = crate::connect::mount(&uri);
            self.finish_connect(token, result);
        }
    }

    /// 挂载返回：陈旧 token 丢弃；成功就关面板并在访达里打开挂载点。
    fn finish_connect(&mut self, token: u64, result: Result<std::path::PathBuf, String>) {
        {
            let Some(model) = self.connect.as_mut() else {
                return;
            };
            if model.token != token {
                return;
            }
            model.busy = false;
            if let Err(error) = &result {
                model.error = Some(error.clone());
                return;
            }
        }

        let Ok(path) = result else {
            return;
        };
        self.connect = None;
        self.open_finder_at(path.clone());
        self.notify(
            crate::i18n::t("已连接服务器", "Server Connected"),
            &path.display().to_string(),
        );
    }

    fn quit_app(&mut self, key: &'static str) {
        // 外部应用：关掉它在 niri 里的每一扇窗；客户端通常最后一个窗口关了
        // 就自己退。要「立刻死」走 `force_quit_desktop`（pkill）。
        if crate::dock::is_desktop_key(key) {
            let windows: Vec<u64> = self
                .niri
                .windows
                .iter()
                .filter(|window| crate::dock::key_for_app_id(&window.app_id) == Some(key))
                .map(|window| window.id)
                .collect();
            for id in windows {
                self.niri_command(aqua_niri::Command::CloseWindow(id));
            }
            crate::dock::clear_running_desktop(key);
            self.refresh_real_running();
            return;
        }

        if key == "finder" {
            // Finder 是常驻进程：只关窗，不「退出」
            self.windows.retain(|model| model.app != key);
            self.focused = self.focus_candidate();
            return;
        }

        // 文稿有未保存内容时不能悄悄退。以前只找第一扇，确认完剩下几扇还脏
        // 就永远停在「退出挂起」；现在分两种：一扇走逐窗确认，多扇先给
        // 「全部存储 / 全部放弃 / 取消」。
        let dirty: Vec<u64> = self
            .windows
            .iter()
            .filter(|model| {
                model.app == key
                    && model
                        .content
                        .editor()
                        .is_some_and(|editor| editor.dirty || editor.confirm_close)
            })
            .map(|model| model.id)
            .collect();

        if dirty.len() > 1 {
            let name = self
                .windows
                .iter()
                .find(|model| model.app == key)
                .map(|model| model.kind().name())
                .unwrap_or_else(|| key.to_string());
            self.confirm = Some(Confirm {
                title: crate::i18n::t_fmt(
                    "要存储对「{}」文稿的更改吗？",
                    "Do you want to save the changes to the {} documents?",
                    std::slice::from_ref(&name),
                ),
                body: crate::i18n::t_fmt(
                    "有 {} 份文稿尚未保存。不存储的话，这些更改会丢失。",
                    "{} documents have unsaved changes. If you don't save them, your changes will be lost.",
                    &[dirty.len().to_string()],
                ),
                action: ConfirmAction::QuitAll(key),
            });
            return;
        }

        if let Some(id) = dirty.first().copied() {
            if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                if let Some(editor) = model.content.editor_mut() {
                    editor.request_close();
                }
            }
            self.focused = id;
            self.raise(id);
            self.pending_quit = Some(key);
            return;
        }

        self.quit_now(key);
    }

    /// 「全部存储」：逐份写盘。任何一份失败（只读、没文件名）都不退出，
    /// 把那一份推到前面让用户处理，避免「以为存了其实丢了」。
    fn save_all_documents(&mut self, key: &'static str) -> bool {
        let mut failed: Option<u64> = None;
        let mut ok = true;

        for model in self.windows.iter_mut().filter(|model| model.app == key) {
            let Some(editor) = model.content.editor_mut() else {
                continue;
            };
            if !editor.dirty {
                continue;
            }
            if editor.path.is_some() {
                if !editor.save() {
                    ok = false;
                    failed = Some(model.id);
                }
            } else {
                ok = false;
                failed = Some(model.id);
            }
        }

        if let Some(id) = failed {
            self.focused = id;
            self.raise(id);
            if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                if let Some(editor) = model.content.editor_mut() {
                    editor.save_sheet();
                }
            }
            self.alert(
                crate::i18n::t(
                    "还有文稿没能保存（未命名或写入失败），已取消退出。",
                    "Some documents couldn't be saved (no filename or write failed); quitting was cancelled.",
                )
                .to_string(),
            );
        }

        ok
    }

    /// 覆盖确认通过：按用户选的路径真正写盘。
    fn editor_save_to(&mut self, window: u64, path: std::path::PathBuf) {
        let mut closed = false;
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == window) {
            if let Some(editor) = model.content.editor_mut() {
                editor.save_to(path);
                closed = editor.take_closed();
            }
        }
        if closed {
            self.close_window(window);
            self.resume_pending_quit();
        }
    }

    fn quit_now(&mut self, key: &'static str) {
        self.windows.retain(|model| model.app != key);
        if let Some(index) = crate::dock::items().iter().position(|item| item.key == key) {
            if let Some(flag) = self.running.get_mut(index) {
                *flag = false;
            }
        }
        self.focused = self.focus_candidate();
    }

    /// 关窗确认处理完之后检查：如果退出被挂起，还有别的脏文稿，就把下一扇
    /// 推到前面继续确认。
    ///
    /// 以前这里发现还有脏文稿只 `return`，而挂起状态又清不掉——⌘Q 永远停在
    /// 第二扇文稿上，既不退也不问。现在逐个走完，最后一扇处理完才真退出。
    fn resume_pending_quit(&mut self) {
        let Some(key) = self.pending_quit else {
            return;
        };

        let next = self
            .windows
            .iter()
            .find(|model| {
                model.app == key
                    && model
                        .content
                        .editor()
                        .is_some_and(|editor| editor.dirty || editor.confirm_close)
            })
            .map(|model| model.id);

        if let Some(id) = next {
            self.focused = id;
            self.raise(id);
            if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                if let Some(editor) = model.content.editor_mut()
                    && !editor.confirm_close
                {
                    editor.request_close();
                }
            }
            return;
        }

        self.pending_quit = None;
        self.quit_now(key);
    }

    /// 启动 / 唤起一个 Dock 应用。
    ///
    /// macOS 的语义：没运行就启动；在运行就把它的窗口提到最前；窗口都收起来了就
    /// 还原一扇；一扇都不剩（关了窗但进程还在）就再开一扇。
    /// 记一次「最近使用」：Dock 的最近应用段最多 5 个，最新在最前。
    ///
    /// 写回设置是刻意的：macOS 重启后最近应用还在；Dock 的宽度也会跟着
    /// 变，所以这里顺手重建一次运行点，免得 `running/real_running` 的
    /// 下标和 `items()` 错位。
    fn remember_recent_app(&mut self, key: &'static str) {
        let before = crate::dock::recent_keys();
        crate::dock::push_recent(key);
        let after = crate::dock::recent_keys();
        if before == after {
            return;
        }
        self.settings.recent_apps = after.iter().map(|key| (*key).to_string()).collect();
        let _ = crate::config::save(&self.settings);
        self.refresh_real_running();
    }

    pub fn activate_app(&mut self, key: &'static str) {
        self.remember_recent_app(key);
        if key == "launchpad" {
            // 先收浮层再打开启动台。以前是先 `launchpad_open = true` 再
            // `close_overlays()`，而 close_overlays 里正好会把 launchpad_open
            // 置回 false——点 Dock 的启动台图标等于什么都没发生。
            self.close_overlays();
            self.launchpad_open = true;
            self.force_quit_open = false;
            self.launchpad_query.clear();
            self.launchpad_page = 0;
            self.launchpad_focus = None;
            self.launchpad_folder = None;
            return;
        }

        if key == "folder" {
            let path = crate::config::home()
                .map(|home| home.join("Downloads"))
                .unwrap_or_else(|| std::env::temp_dir());
            self.open_finder_at(path);
            return;
        }

        if key == "trash" {
            let _ = crate::config::ensure_dir(&crate::config::trash_dir());
            self.open_finder_at(crate::config::trash_dir());
            return;
        }

        // 用户从桌面拖进 Dock 的文件 / 文件夹：点一下按路径打开。
        // 不记「最近应用」、也不亮运行点——它不是应用，只是个入口。
        if let Some(path) = crate::dock::item_path(key) {
            if path.exists() {
                self.open_path(path);
            } else {
                let title = crate::i18n::t("找不到这个项目", "Item not found").to_string();
                self.notify(&title, &path.display().to_string());
            }
            return;
        }

        // `.desktop` 应用：外壳没有它的窗口模型，只能「有窗口就聚焦，没有就启动」。
        if let Some(app) = crate::dock::desktop_app(key) {
            if let Some(id) = self
                .niri
                .windows
                .iter()
                .rev()
                .find(|window| crate::dock::key_for_app_id(&window.app_id) == Some(key))
                .map(|window| window.id)
            {
                self.focus_real_window(id);
                return;
            }
            self.bridge_command(aqua_bridge::Command::LaunchApp(app.id));
            return;
        }

        let items = crate::dock::items();
        let dock_index = items.iter().position(|item| item.key == key);
        let builtin = crate::dock::BUILTIN_APPS.contains(&key);
        let pinnable = crate::dock::PINNABLE_APPS.contains(&key);
        if dock_index.is_none() && !builtin && !pinnable {
            return;
        }

        // Dock 上的「终端」不是一个自绘窗口，而是 niri 里的 foot：有 foot 就
        // 聚焦最近的，没有就 Spawn 一个。以前这里一路走到 `open_app_window`，
        // 弹出「这个应用还没有接入本构建」的占位窗，图标接了但点开是假的。
        if key == "elyoffice" && self.niri_cmd.is_some() {
            // ElyOffice 是真实 Wayland 应用，不是外壳自绘窗口：已经有任一模块
            // （ElyMark/ElyDoc/...）在跑就聚焦它，否则 Spawn 套件入口。
            if let Some(id) = self.minimized_real_window_for("elyoffice").or_else(|| {
                self.niri
                    .windows
                    .iter()
                    .rev()
                    .find(|window| crate::dock::key_for_app_id(&window.app_id) == Some("elyoffice"))
                    .map(|window| window.id)
            }) {
                self.focus_real_window(id);
                return;
            }

            if !command_available("elyoffice") {
                self.alert(
                    crate::i18n::t(
                        "没有找到 ElyOffice：`elyoffice` 不在 PATH 里。",
                        "ElyOffice isn't installed: `elyoffice` is not on PATH.",
                    )
                    .to_string(),
                );
                return;
            }
            self.niri_command(aqua_niri::Command::Spawn {
                command: vec!["elyoffice".into()],
            });
            return;
        }

        if key == "terminal" && self.niri_cmd.is_some() {
            if let Some(id) = self.minimized_real_window_for("terminal").or_else(|| {
                self.niri
                    .windows
                    .iter()
                    .rev()
                    .find(|window| crate::dock::key_for_app_id(&window.app_id) == Some("terminal"))
                    .map(|window| window.id)
            }) {
                self.focus_real_window(id);
                return;
            }

            if !command_available("foot") {
                self.alert(
                    crate::i18n::t(
                        "没有找到终端程序 foot：`foot` 不在 PATH 里。",
                        "The terminal program `foot` isn't on PATH.",
                    )
                    .to_string(),
                );
                return;
            }
            self.niri_command(aqua_niri::Command::Spawn {
                command: vec!["foot".into()],
            });
            if let Some(index) = dock_index {
                if let Some(flag) = self.running.get_mut(index) {
                    *flag = true;
                }
            }
            return;
        }

        if let Some(index) = dock_index {
            if let Some(flag) = self.running.get_mut(index) {
                *flag = true;
            }
        }

        // 1) 已经有一扇可见窗口：把最上面那扇提到最前。
        //
        // 例外：这个 app 已经有窗口在前台，同时还有别的窗口最小化着——
        // 那就先把最小化的那扇还原回来。macOS 上最小化窗口是 Dock 右侧的
        // 独立缩略图，我们没有，只有 app 图标；不做这一步的话，窗口一旦
        // 点黄灯收进 Dock 就再也拿不回来了（真机实测）。
        if let Some(id) = self
            .windows
            .iter()
            .rev()
            .find(|model| model.app == key && !model.minimized && !model.anim.closing())
            .map(|model| model.id)
        {
            let already_front = self.focused == id;
            let has_minimized = self
                .windows
                .iter()
                .any(|model| model.app == key && model.minimized);
            if !(already_front && has_minimized) {
                // 叫到眼前：在别的工作区/别的屏上要先搬回来，光 raise 用户看不到
                self.reveal_window(id);
                // 已有表面不会因为 raise 重新映射；记一笔，让 `sync` 重建它，
                // 合成器才会把这扇内置窗口重新提到真实窗口之上。
                if !already_front {
                    self.remap = Some(id);
                }
                return;
            }
        }

        // 2) 前台已经是这个 app，但还有窗口收着：还原最上面那扇**最小化的**。
        // 以前这里找的是「最上面那扇」而不是「最上面那扇最小化的」，于是当前台
        // 那扇被重新 raise 一遍，黄灯里的窗口永远轮不到——点 Dock 看起来没反应。
        if let Some(id) = self
            .windows
            .iter()
            .rev()
            .find(|model| model.app == key && model.minimized && !model.anim.closing())
            .or_else(|| {
                self.windows
                    .iter()
                    .rev()
                    .find(|model| model.app == key && !model.anim.closing())
            })
            .map(|model| model.id)
        {
            if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                model.minimized = false;
            }
            self.reveal_window(id);
            return;
        }

        // 3) 进程在、窗口没了（或者根本没启动过）：开一扇新的
        self.open_app_window(key);
    }

    fn open_app_window(&mut self, key: &'static str) -> u64 {
        let kind = apps::Kind::from_dock(key);
        let (w, h) = kind.default_size();
        self.push_window(kind, key, w, h)
    }

    /// 开一扇应用窗口：从当前最上层窗口右下错开，越界就回到起始位。
    fn push_window(&mut self, kind: apps::Kind, app: &'static str, w: f32, h: f32) -> u64 {
        // 新窗口开在「当前看的那块屏」上：副屏上点 Dock，窗口不该跑到主屏去。
        let screens = crate::surfaces::screens(self);
        let output = self.focus_output();
        let (screen_w, screen_h) = screens
            .get(output as usize)
            .map(|screen| (screen.width, screen.height))
            .unwrap_or((view_w(), view_h()));

        // 上次退出时记住的几何：只还原每个应用的第一扇窗；同一应用再开
        // 新窗仍按级联，不然所有访达窗口会叠在同一个位置。以前这里只写了
        // `settings.geometry`，却从没在新窗口上读过，重启后窗口大小/位置
        // 全部回到默认值——这就是「有些东西每次重启都复原」的来源之一。
        let app_key = kind.app_key();
        let saved = if crate::config::remembers_geometry(app_key)
            && !self
                .windows
                .iter()
                .any(|model| model.content.kind().app_key() == app_key)
        {
            self.settings.geometry.get(app_key).copied()
        } else {
            None
        };

        // 小屏上不让窗口大于工作区；标题栏和 Dock 必须留得下。
        let w = saved
            .map(|(_, _, w, _)| w)
            .unwrap_or(w)
            .min(screen_w - 48.0);
        let h = saved
            .map(|(_, _, _, h)| h)
            .unwrap_or(h)
            .min(screen_h - crate::menubar::HEIGHT - 96.0);

        let (mut x, mut y) = if let Some((x, y, _, _)) = saved {
            (x, y)
        } else {
            let (mut x, mut y) = self
                .windows
                .iter()
                .rev()
                .filter(|model| model.output == output)
                .find(|model| !model.minimized)
                .map(|model| (model.x + 28.0, model.y + 28.0))
                .unwrap_or((200.0, 118.0));

            // 级联到底了就回到起点：至少留 200px 在 Dock 之上，别让新窗口只剩个标题栏
            if x + w > screen_w - 24.0 || y + 200.0 > screen_h - 84.0 {
                x = 200.0;
                y = 118.0;
            }
            (x, y)
        };

        // 整扇窗都要在菜单栏和 Dock 之间可见，否则底部的按钮永远点不到。
        // 这里不能只减 `dock::height`：Dock 的内容框贴着底、投影和放大状态还会
        // 往上多占一截，实测 600 高的 Finder 仍旧压住图标约 28px。
        let max_x = (screen_w - w - 24.0).max(0.0);
        x = x.clamp(0.0, max_x);
        let max_y = (screen_h - WINDOW_BOTTOM_RESERVE - h).max(crate::menubar::HEIGHT);
        if y < crate::menubar::HEIGHT {
            y = crate::menubar::HEIGHT;
        } else if y > max_y {
            y = max_y;
        }

        let id = self.next_window_id;
        self.next_window_id += 1;

        // 新窗口落在「用户正在看的那块屏、那个工作区」上：macOS 的新窗口
        // 也是开在当前桌面里，切工作区时跟着收起来。
        let workspace = self.active_workspace();

        self.windows.push(window::Model {
            id,
            app,
            output,
            workspace,
            x,
            y,
            w,
            h,
            minimized: false,
            zoomed: false,
            fullscreen: false,
            fullscreen_restore: (x, y, w, h),
            restore: (x, y, w, h),
            content: apps::Content::new(kind),
            anim: if !self.settings.reduce_motion && crate::window::animations_enabled() {
                crate::window::Anim::opening()
            } else {
                crate::window::Anim::default()
            },
        });

        // 新窗口在最上层
        self.focused = id;
        id
    }

    pub(crate) fn open_static(&mut self, kind: apps::Kind) {
        // 「关于本机」是单窗口面板：macOS 里再点一次只是把它提到前面。
        //
        // 以前每点一次就 push 一扇新的——`--cmd state` 的 `panes=` 里 id 3、4
        // 并存，屏幕上却只看得见最上面那扇：另外两扇既被
        // 终端盖住、又被最上面那扇盖住，用户只会觉得「点了一下没反应」，
        // 关掉最上面那扇才发现下面还压着两扇。
        if kind == apps::Kind::About {
            if let Some(id) = self
                .windows
                .iter()
                .rev()
                .find(|model| model.app == kind.app_key())
                .map(|model| model.id)
            {
                if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                    model.minimized = false;
                }
                self.raise(id);
                return;
            }
        }

        let (w, h) = kind.default_size();
        self.push_window(kind, kind.app_key(), w, h);
    }

    /// 打开暂存架窗口（已经开着就提到前台）。
    pub fn open_shelf(&mut self) {
        self.activate_app("shelf");
    }

    /// 打开 Finder 到某个目录（新窗口，和 macOS 的「新建 Finder 窗口」一致）
    /// 记住一个刚打开过的文件（最近的排前面，最多 8 条）。
    fn remember_recent(&mut self, path: &std::path::Path) {
        if !path.is_file() {
            return;
        }
        self.recent_files.retain(|known| known != path);
        self.recent_files.insert(0, path.to_path_buf());
        self.recent_files.truncate(8);
        self.sync_menus();
    }

    pub fn open_finder_at(&mut self, path: std::path::PathBuf) -> u64 {
        let path = if path.is_dir() {
            path
        } else {
            crate::config::home().unwrap_or_else(|| std::env::temp_dir())
        };
        let id = self.push_window(apps::Kind::Finder, "finder", 898.0, 600.0);
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            // 运行时第一次读盘也走后台：大目录（或网络盘）以前会在 `Model::new`
            // 里同步 stat 完再返回，打开窗口时整个桌面跟着卡住。
            // 单测仍用同步构造，测试里没法等后台线程回包。
            model.content = apps::Content::Finder(if cfg!(test) {
                finder::Model::new(path)
            } else {
                finder::Model::new_background(path)
            });
        }
        id
    }

    /// 桌面的「显示简介」（⌘I）：打开父目录的访达窗口，并在这一项上展开简介。
    pub fn show_info_at(&mut self, path: std::path::PathBuf) {
        let parent = path
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| path.clone());
        let id = self.open_finder_at(parent);
        let show_hidden = self.settings.show_hidden;
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            if let Some(finder) = model.content.finder_mut() {
                // 后台读盘线程还没回来：这里同步读一次，保证简介落在正确的行上。
                finder.reload(None);
                finder.open_info_at(&path, show_hidden);
            }
        }
    }

    pub fn open_editor(&mut self, path: std::path::PathBuf) -> u64 {
        self.remember_recent(&path);
        let id = self.push_window(apps::Kind::Editor, "editor", 640.0, 520.0);
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            model.content = apps::Content::Editor(crate::apps::editor::Model::open(path));
        }
        id
    }

    fn open_editor_blank(&mut self) -> u64 {
        let id = self.push_window(apps::Kind::Editor, "editor", 640.0, 520.0);
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            model.content = apps::Content::Editor(crate::apps::editor::Model::new());
        }
        let _ = self.running.get_mut(23);
        id
    }

    /// 出图 / 测试前把所有窗口动画落到终态，避免截到半截位移动画。
    pub fn settle_window_animations(&mut self) {
        for model in &mut self.windows {
            model.anim.settle();
        }
    }

    /// 出图验收「显示简介」的共享与权限那一段：`AQUA_SHOT_INFO=1`。
    ///
    /// 只在 `--shot` 里用：在临时目录摆三份文件，打开 Finder 并在第一份上
    /// 打开简介面板。测试结束不清理——`%TEMP%/aqua-info-demo` 下次直接复用，
    /// 权限改动过反而能把状态一起截进去。
    pub fn show_info_demo(&mut self) {
        let dir = std::env::temp_dir().join("aqua-info-demo");
        let _ = std::fs::create_dir_all(&dir);
        for name in ["年度报告.txt", "预算.csv", "搬砖.png"] {
            let path = dir.join(name);
            if !path.exists() {
                let _ = std::fs::write(&path, "Aqua DE\n");
            }
        }
        let id = self.open_finder_at(dir);
        let show_hidden = self.settings.show_hidden;
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            if let Some(finder) = model.content.finder_mut() {
                // 让读盘先回来：出图路径的 Finder 是后台线程读目录
                finder.reload(None);
                finder.open_info(0, show_hidden);
            }
        }
    }

    /// 出图验收照片裁剪：`AQUA_SHOT_PHOTOS_CROP=1`。
    ///
    /// 只在 `--shot` 里用：临时目录摆一张 640×400 的渐变 PNG，打开照片窗口
    /// 选中它并进入裁剪模式，好让「大图 + 暗角 + 四角把手」进画面。
    pub fn show_photos_crop_demo(&mut self) {
        let dir = std::env::temp_dir().join("aqua-photos-crop-demo");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("风景.png");
        if !path.exists() {
            // 一张四色块的图：裁剪之后肉眼能看出裁掉的是哪一块
            let (w, h) = (640u32, 400u32);
            let mut rgba = Vec::with_capacity((w * h * 4) as usize);
            for y in 0..h {
                for x in 0..w {
                    let (r, g, b) = match (x < w / 2, y < h / 2) {
                        (true, true) => (0xF2, 0xC9, 0x6B),
                        (false, true) => (0x6B, 0xB5, 0xF2),
                        (true, false) => (0x7B, 0xD1, 0x8C),
                        (false, false) => (0xE0, 0x8B, 0x8B),
                    };
                    rgba.extend_from_slice(&[r, g, b, 255]);
                }
            }
            let _ = ::image::save_buffer(&path, &rgba, w, h, ::image::ColorType::Rgba8);
        }

        let id = self.open_app_window("photos");
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            if let Some(photos) = model.content.photos_mut() {
                photos.root = dir.clone();
                photos.open_album(Some(dir));
                photos.selected = photos.images.iter().position(|image| *image == path);
                photos.begin_crop();
            }
        }
    }

    /// 出图验收文本编辑的语法高亮：`AQUA_SHOT_EDITOR_SYNTAX=1`。
    ///
    /// 路径只用来决定语言（`.rs`），不读写磁盘；内容摆在内存里，
    /// 覆盖关键字、类型、字符串、数字、宏和注释几种颜色。
    pub fn show_editor_syntax_demo(&mut self) {
        self.windows.clear();
        self.notifications.clear();
        self.desktop_icons = crate::desktop_icons::Model::empty();

        let id = self.open_app_window("editor");
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            model.w = 900.0;
            model.h = 620.0;
            if let apps::Content::Editor(editor) = &mut model.content {
                editor.path = Some(std::path::PathBuf::from("syntax-demo.rs"));
                editor.content = iced::widget::text_editor::Content::with_text(
                    r#"// Aqua DE · 语法高亮
use std::collections::HashMap;

#[derive(Debug, Clone)]
struct Session {
    user: String,
    score: u32,
}

fn main() {
    let mut scores: HashMap<&str, u32> = HashMap::new();
    scores.insert("ada", 42);
    scores.insert("grace", 97);

    for (name, score) in &scores {
        println!("{name}: {score}");
    }
}
"#,
                );
                editor.dirty = false;
                // 直接贴内容绕过了 `load`：字数缓存要补一次，否则状态栏是 0 字。
                editor.recount();
                editor.status = Some("Rust · 语法高亮".to_string());
            }
        }
    }

    /// 出图验收照片调整：`AQUA_SHOT_PHOTOS_ADJUST=1`。
    ///
    /// 用一张程序生成的「海边日落」，把亮度 / 对比度 / 饱和度与复古滤镜
    /// 摆到肉眼能分辨的位置，出的是和真机同一条视图路径。
    pub fn show_photos_adjust_demo(&mut self) {
        let dir = std::env::temp_dir().join("aqua-photos-adjust-demo");
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("海边日落.png");
        if !path.exists() {
            demo_sunset(&path);
        }

        // 出图只看照片窗口：设计稿预置的 Finder、通知与真实桌面文件都会压上来
        self.windows.clear();
        self.notifications.clear();
        self.desktop_icons = crate::desktop_icons::Model::empty();

        let id = self.open_app_window("photos");
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            if let Some(photos) = model.content.photos_mut() {
                photos.root = dir.clone();
                photos.open_album(Some(dir.clone()));
                photos.selected = photos.images.iter().position(|image| *image == path);
                photos.begin_adjust();
                photos.adjust_changed(crate::apps::photos::AdjustChannel::Brightness, 6.0);
                photos.adjust_changed(crate::apps::photos::AdjustChannel::Contrast, 12.0);
                photos.adjust_changed(crate::apps::photos::AdjustChannel::Saturation, -15.0);
                photos.set_adjust_filter(crate::apps::photos::Filter::Sepia);
            }
        }
    }

    /// 出图验收「导入…」文件选择面板：`AQUA_SHOT_PHOTOS_IMPORT=1`。
    ///
    /// 面板里只列图片和文件夹（`Sheet::open_matching`），不把同目录的文本混进来。
    pub fn show_photos_import_demo(&mut self) {
        let dir = std::env::temp_dir().join("aqua-photos-import-demo");
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::create_dir_all(dir.join("旅行"));
        let colors = [
            ("海边.png", [90u8, 140, 190, 255]),
            ("城市.png", [190, 150, 110, 255]),
            ("雪山.png", [210, 220, 230, 255]),
        ];
        for (name, color) in colors {
            let path = dir.join(name);
            if !path.exists() {
                let pixels = [color; 64 * 48];
                let _ = ::image::save_buffer(
                    &path,
                    &pixels.concat(),
                    64,
                    48,
                    ::image::ColorType::Rgba8,
                );
            }
        }

        self.windows.clear();
        self.notifications.clear();
        self.desktop_icons = crate::desktop_icons::Model::empty();

        let id = self.open_app_window("photos");
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            if let Some(photos) = model.content.photos_mut() {
                photos.root = dir.clone();
                photos.open_album(Some(dir));
                photos.open_import_sheet();
            }
        }
    }

    /// 出图验收「从 Finder 拖出去」：`AQUA_SHOT_DRAGOUT=1`。 ///
    /// 拖拽本身没有静态像素：按钮一按下，合成器就把指针抓走、后续 motion
    /// 不再发给我们，画面里能拍到的只有**源状态**——一扇 Finder 里三项
    /// 多选，正好就是「从选中项拖出去」那份选中集。
    pub fn show_drag_out_demo(&mut self) {
        let dir = std::env::temp_dir().join("aqua-dragout-demo");
        let _ = std::fs::create_dir_all(&dir);
        for (name, body) in [
            ("季度预算.xlsx", "numbers\n"),
            ("海边照片.png", "png\n"),
            ("项目笔记.md", "notes\n"),
        ] {
            let path = dir.join(name);
            if !path.exists() {
                let _ = std::fs::write(&path, body);
            }
        }
        let id = self.open_finder_at(dir);
        let show_hidden = self.settings.show_hidden;
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            if let Some(finder) = model.content.finder_mut() {
                // 出图路径的 Finder 是后台线程读目录，先让它读回来再全选
                finder.reload(None);
                finder.select_all(show_hidden);
            }
        }
    }

    /// 出图验收备忘录：`preview` 直接进 Markdown 预览，`edit` 留在编辑器。
    ///
    /// 只在 `--shot` 里用：内容与标签都摆在内存里，不碰用户的 Notes 目录。
    pub fn show_notes_demo(&mut self, preview: bool) {
        let Some(model) = self
            .windows
            .iter_mut()
            .find(|model| matches!(model.content, apps::Content::Notes(_)))
        else {
            return;
        };
        let apps::Content::Notes(board) = &mut model.content else {
            return;
        };

        let image = std::env::current_dir()
            .map(|dir| dir.join("assets").join("wallpaper.png"))
            .unwrap_or_else(|_| std::path::PathBuf::from("assets/wallpaper.png"));
        let body = format!(
            "# 周末计划\n\n这周把 #旅行 和 #清单 收个尾。\n\n## 待办\n\n- 订酒店\n- 打包相机\n- 检查 **充电器**\n\n> 出发前再看一眼天气。\n\n```\npack list\n```\n\n![壁纸]({})\n",
            image.to_string_lossy()
        );

        board.content = text_editor::Content::with_text(&body);
        board.chars = body.chars().count();
        board.selected = Some(0);
        board.preview = preview;
        board.tag_filter = None;
        board.items = vec![
            crate::apps::notes::Item {
                path: std::env::temp_dir().join("aqua-notes-demo.md"),
                title: "周末计划".to_string(),
                preview: "这周把 #旅行 和 #清单 收个尾。".to_string(),
                modified: std::time::SystemTime::now(),
                tags: vec!["旅行".to_string(), "清单".to_string()],
            },
            crate::apps::notes::Item {
                path: std::env::temp_dir().join("aqua-notes-demo2.md"),
                title: "读书笔记".to_string(),
                preview: "第三章讲的是 #旅行 的意义。".to_string(),
                modified: std::time::SystemTime::UNIX_EPOCH,
                tags: vec!["旅行".to_string()],
            },
        ];
        board.folders.clear();
    }

    /// 出图验收单位换算面板：`--shot` 时由 `AQUA_SHOT_CALC_CONVERT` 调，
    /// 直接把已经打开的计算器切到换算页，省得靠鼠标坐标点。
    pub fn show_calc_convert(&mut self) {
        self.show_calc_panel("convert");
    }

    /// 出图验收计算器面板：`convert` / `base` / `currency` / `custom`。
    pub fn show_calc_panel(&mut self, panel: &str) {
        if let Some(model) = self
            .windows
            .iter_mut()
            .find(|model| matches!(model.content, apps::Content::Calculator(_)))
        {
            if let apps::Content::Calculator(calc) = &mut model.content {
                calc.show_keys();
                match panel {
                    "base" => calc.toggle_base(),
                    "currency" => calc.toggle_currency(),
                    "custom" => {
                        calc.toggle_convert();
                        calc.set_convert_kind(crate::apps::calculator::ConvertKind::Custom);
                        // 出图用：摆一个待添加的单位，表单不是空的。
                        calc.set_custom_name("杯".to_string());
                        calc.set_custom_factor("0.25".to_string());
                    }
                    _ => {
                        if !calc.show_convert() {
                            calc.toggle_convert();
                        }
                    }
                }
            }
        }
    }

    pub fn open_preview(&mut self, path: std::path::PathBuf) -> u64 {
        self.remember_recent(&path);
        let id = self.push_window(apps::Kind::Preview, "preview", 720.0, 560.0);
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            // PDF 渲染可能要几秒：窗口先出来、转圈，渲染完再回填
            let mut preview = crate::apps::preview::Model::empty();
            preview.background = true;
            preview.load(path);
            model.content = apps::Content::Preview(preview);
        }
        id
    }

    /// niri 截完图会把落盘路径送回来（`ScreenshotCaptured`）；直接开截图
    /// 工作台，省得用户再去 `~/Pictures/Screenshots` 里翻。
    pub fn open_screenshot(&mut self, path: std::path::PathBuf) -> u64 {
        // 固定截图路径会反复覆盖同一个文件；重复截图时复用已经开着的截图
        // 工作台，而不是每按一次 ⌘⇧3 就再堆一扇窗。
        if let Some(id) = self
            .windows
            .iter()
            .rev()
            .find(|model| model.app == "screenshot")
            .map(|model| model.id)
        {
            if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                model.content =
                    apps::Content::Screenshot(crate::apps::screenshot::Model::open(path));
                model.minimized = false;
            }
            self.raise(id);
            self.remap = Some(id);
            return id;
        }

        let (width, height) = apps::Kind::Screenshot.default_size();
        let id = self.push_window(apps::Kind::Screenshot, "screenshot", width, height);
        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            model.content = apps::Content::Screenshot(crate::apps::screenshot::Model::open(path));
        }
        id
    }

    /// 打开一个路径：目录进 Finder，文本进编辑器，图片进预览，办公文档进
    /// ElyOffice，其余交给系统 MIME 关联。Finder 双击、Spotlight、编辑器
    /// 「打开」都走这里。
    pub(crate) fn open_path(&mut self, path: std::path::PathBuf) {
        if path.is_dir() {
            self.open_finder_at(path);
            return;
        }

        // 桌面替身 / 普通 `.desktop`：应用 key 能对上就照常启动；对不上再按
        // `Exec=` 开，最后才落到系统 MIME 关联。Dock 拖到桌面生成的替身
        // 走的就是这一条，双击能回到应用，而不是把 `.app` 当未知文件。
        if let Some(key) = crate::desktop_icons::shortcut_app(&path) {
            self.activate_app(key);
            return;
        }
        if let Some(command) = crate::desktop_icons::shortcut_exec(&path) {
            self.spawn_command(command);
            return;
        }

        // 软件包先交给内置的 ustan（Aqua 的安装器）。按扩展名判断，不靠 MIME：
        // 镜像里的 MIME 表是打包时生成的，AppImage/snap 这类类型缺一条定义，
        // 双击就变成「没反应」；扩展名是确定的，ustan 后端也是按它分流的。
        // `xdg-open` 那条路留着——右键「用其他应用打开」仍按 MIME 关联走。
        if is_package_file(&path) && command_available("ustan-gui") {
            self.spawn_command(vec![
                "ustan-gui".to_string(),
                path.display().to_string(),
            ]);
            return;
        }

        match finder::open_with(&path) {
            finder::OpenWith::Editor => {
                self.open_editor(path);
            }
            finder::OpenWith::Preview => {
                self.open_preview(path);
            }
            finder::OpenWith::ElyOffice => {
                self.open_in_elyoffice(path);
            }
            finder::OpenWith::Finder => {
                self.open_finder_at(path);
            }
            finder::OpenWith::External => {
                self.open_external(path);
            }
        }
    }

    /// 办公文档交给 ElyOffice：和 Dock 图标同一个入口（真实 Wayland 应用）。
    fn open_in_elyoffice(&mut self, path: std::path::PathBuf) {
        if self.niri_cmd.is_some() {
            if command_available("elyoffice") {
                self.niri_command(aqua_niri::Command::Spawn {
                    command: vec!["elyoffice".to_string(), path.display().to_string()],
                });
            } else {
                // 镜像里没装 ElyOffice：别让「双击 docx」变成没反应，
                // 退回系统 MIME 关联，至少有个能用的应用接手。
                self.alert(
                    crate::i18n::t(
                        "没有找到 ElyOffice，已改用系统默认应用打开。",
                        "ElyOffice isn't installed; opening with the system default app.",
                    )
                    .to_string(),
                );
                self.open_external(path);
            }
            return;
        }
        // 没接合成器（开发机 / Live 之外的会话）：退回系统关联，别把这次打开吞掉。
        self.open_external(path);
    }

    /// 把一批文件写进系统剪贴板（`text/uri-list`）。
    ///
    /// 和暂存架的「复制」共用服务层 `ShelfService::copy_paths`：访达自己不再
    /// 维护一套私有剪贴板语义，两个入口的行为才对得上。
    fn copy_paths_to_system(&mut self, paths: Vec<std::path::PathBuf>) {
        if self.bridge.online {
            self.bridge_command(aqua_bridge::Command::CopyPaths(
                paths
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect(),
            ));
            return;
        }

        // 桥没接上（开发机 / 服务层没起来）：至少把路径文本放进剪贴板，
        // 别让 ⌘C 完全没有反馈。
        let text = paths
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let _: Task<Message> = iced::clipboard::write(text).discard();
    }

    /// ⌘V 时内部剪贴板为空：向服务层要系统剪贴板的 `text/uri-list`。
    fn request_system_paste(&mut self) {
        if self.bridge.online {
            self.pending_file_paste = true;
            self.bridge_command(aqua_bridge::Command::ReadClipboardFiles);
            return;
        }
        self.alert(
            crate::i18n::t(
                "系统剪贴板不可用，无法粘贴其他应用复制的文件。",
                "The system clipboard is unavailable; can't paste files copied elsewhere.",
            )
            .to_string(),
        );
    }

    /// 把系统剪贴板里的一批文件粘进前台访达窗口。
    fn paste_files_from_system(&mut self, paths: Vec<std::path::PathBuf>) {
        if paths.is_empty() {
            self.alert(
                crate::i18n::t("剪贴板里没有文件。", "There are no files on the clipboard.")
                    .to_string(),
            );
            return;
        }

        let id = if self.focused != u64::MAX {
            self.focused
        } else {
            self.windows
                .iter()
                .rev()
                .find(|model| model.app == "finder" && !model.minimized)
                .map(|model| model.id)
                .unwrap_or(u64::MAX)
        };

        if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
            if let Some(finder) = model.content.finder_mut() {
                // 外部剪贴板只表达「这些文件」，没有剪切标记，按复制处理。
                finder.paste_files(&paths, false);
            }
        }
    }

    /// 当前前台访达窗口所选文件的 `file://` 链接（一行一个）。
    ///
    /// 没选中任何东西时退回当前目录：右键菜单是右点某一行弹出来的，
    /// 但「共享」也可能从菜单栏触发，给一个可用的默认值比置灰好。
    fn focused_file_uris(&self) -> Option<String> {
        let show_hidden = self.settings.show_hidden;
        let finder = self
            .windows
            .iter()
            .find(|model| model.id == self.focused)
            .and_then(|model| model.content.finder())?;
        let mut paths = finder.selected_paths(show_hidden);
        if paths.is_empty() {
            paths.push(finder.cwd.clone());
        }
        Some(
            paths
                .iter()
                .map(|path| file_uri(path))
                .collect::<Vec<_>>()
                .join("\n"),
        )
    }

    /// 交给系统打开一个 URI（`mailto:`、`file:`）。
    fn open_uri(&mut self, uri: String) {
        let command = if cfg!(windows) {
            vec![
                "cmd".to_string(),
                "/C".to_string(),
                "start".to_string(),
                String::new(),
                uri,
            ]
        } else {
            vec!["xdg-open".to_string(), uri]
        };

        if self.niri_cmd.is_some() {
            self.niri_command(aqua_niri::Command::Spawn { command });
            return;
        }

        if let Some((program, args)) = command.split_first() {
            let _ = std::process::Command::new(program).args(args).spawn();
        }
    }

    /// 交给系统 MIME 关联：压缩包、音视频、未知格式都走 `xdg-open`。
    ///
    /// 以前这里是弹「没有关联的内置应用」——用户明明装了归档器/播放器，
    /// Finder 却说打不开。现在只要能叫起系统默认应用就算闭合。
    fn open_external(&mut self, path: std::path::PathBuf) {
        let command = if cfg!(windows) {
            vec![
                "cmd".to_string(),
                "/C".to_string(),
                "start".to_string(),
                String::new(),
                path.display().to_string(),
            ]
        } else {
            vec!["xdg-open".to_string(), path.display().to_string()]
        };

        // 有 niri 时走它的 Spawn：不阻塞外壳，子进程也不会挂在外壳的会话外面。
        self.spawn_command(command);
    }

    /// 起一个外部命令：有 niri 走它的 `Spawn`，没有就本机 `Command`。
    fn spawn_command(&mut self, command: Vec<String>) {
        if command.is_empty() {
            return;
        }
        if self.niri_cmd.is_some() {
            self.niri_command(aqua_niri::Command::Spawn { command });
            return;
        }
        if let Some((program, args)) = command.split_first() {
            let _ = std::process::Command::new(program).args(args).spawn();
        }
    }

    /// 用户从「打开方式」里明确选了一个内置应用；目录永远交给 Finder。
    pub(crate) fn open_path_with(&mut self, path: std::path::PathBuf, app_key: &str) {
        if path.is_dir() {
            self.open_finder_at(path);
            return;
        }

        match app_key {
            "editor" => {
                self.open_editor(path);
            }
            "preview" => {
                self.open_preview(path);
            }
            "elyoffice" => self.open_in_elyoffice(path),
            // 「其他应用…」：明确要求系统关联，不按内置后缀表重猜一遍。
            "external" => self.open_external(path),
            _ => self.open_path(path),
        }
    }

    pub fn alert(&mut self, body: String) {
        self.notifications.insert(
            0,
            notification::Model {
                live: None,
                app_name: "Aqua".to_string(),
                title: crate::i18n::t("提示", "Notice").to_string(),
                body,
                time: "now".to_string(),
                icon: "custom".to_string(),
                icon_path: None,
                app: None,
                actions: Vec::new(),
                age_secs: 0,
                timeout_secs: 0,
            },
        );
        notification::save_history(&self.notifications);
    }

    /// 把服务层刚推来的「当前通知」并进本地历史：同一条（标题+正文）只留一份。
    pub(crate) fn merge_notifications(&mut self, incoming: Vec<notification::Model>) {
        let mut merged = incoming;
        for existing in self.notifications.drain(..) {
            if !merged
                .iter()
                .any(|item| item.title == existing.title && item.body == existing.body)
            {
                merged.push(existing);
            }
        }
        merged.truncate(notification::HISTORY_LIMIT);
        self.notifications = merged;
        notification::save_history(&self.notifications);
    }

    fn set_settings_pane(&mut self, pane: settings::Pane) {
        self.settings_highlight = None;
        self.settings_pending_highlight = None;
        let id = self
            .windows
            .iter()
            .rev()
            .find(|model| model.app == "settings")
            .map(|model| model.id);

        if let Some(id) = id {
            if let Some(model) = self.windows.iter_mut().find(|model| model.id == id) {
                if let apps::Content::Settings(settings_model) = &mut model.content {
                    settings_model.pane = pane;
                }
            }
        }
    }

    /// 从状态格 / 控制中心 / 通知中心深链到设置某一页：
    /// 窗口没开就先开，再切页，最后把窗口提到前台。
    fn open_settings_pane(&mut self, pane: settings::Pane) {
        let existed = self.windows.iter().any(|model| model.app == "settings");
        self.activate_app("settings");
        self.set_settings_pane(pane);
        if existed
            && let Some(id) = self
                .windows
                .iter()
                .rev()
                .find(|model| model.app == "settings")
                .map(|model| model.id)
        {
            self.raise(id);
        }
    }

    /// 打开设置→网络，并选中某个 Wi-Fi，密码框直接对着它。
    /// 控制中心没有密码输入位，加密网络只能把用户送到这里。
    fn open_wifi_password(&mut self, ssid: String) {
        self.open_settings_pane(settings::Pane::Network);
        if let Some(model) = self
            .windows
            .iter_mut()
            .rev()
            .find(|model| model.app == "settings")
            && let apps::Content::Settings(state) = &mut model.content
        {
            state.selected_wifi = Some(ssid);
            state.wifi_password.clear();
        }
    }

    /// 状态面板的动作 → 桥命令 / 设置。返回需要执行的 Task（输入框焦点）。
    fn status_menu_message(&mut self, msg: status_menu::Msg) -> Task<Message> {
        use status_menu::Msg;

        let Some(mut state) = self.status_menu.take() else {
            return Task::none();
        };
        let mut keep = true;
        let mut task = Task::none();

        match msg {
            Msg::Hover(index) => state.hover = index,
            Msg::WifiTurnOn => {
                // 桥已经报「开着」时不要再发 ToggleWifi——那会把它关掉。
                self.cc.wifi = true;
                if !self.bridge.network.wifi {
                    self.bridge_command(aqua_bridge::Command::ToggleWifi);
                }
            }
            Msg::WifiTurnOff => {
                self.cc.wifi = false;
                if self.bridge.network.wifi {
                    self.bridge_command(aqua_bridge::Command::ToggleWifi);
                }
            }
            Msg::WifiPick(ssid) => {
                let network = self
                    .bridge
                    .network
                    .wifi_networks
                    .iter()
                    .find(|item| item.ssid == ssid)
                    .cloned();
                let needs_password = network
                    .as_ref()
                    .map(|item| !item.saved && !item.security.is_empty())
                    .unwrap_or(false);
                if needs_password {
                    state.wifi_password_for = Some(ssid);
                    state.wifi_password.clear();
                    task = iced::widget::operation::focus(status_menu::input_id());
                } else {
                    self.bridge_command(aqua_bridge::Command::ConnectWifi {
                        ssid,
                        password: None,
                    });
                }
            }
            Msg::WifiPassword(value) => state.wifi_password = value,
            Msg::WifiJoin => {
                if let Some(ssid) = state.wifi_password_for.take() {
                    let password = state.wifi_password.trim().to_string();
                    state.wifi_password.clear();
                    self.bridge_command(aqua_bridge::Command::ConnectWifi {
                        ssid,
                        password: (!password.is_empty()).then_some(password),
                    });
                }
                keep = false;
            }
            Msg::WifiDisconnect => {
                let ssid = self.bridge.network.ssid.clone();
                if !ssid.is_empty() {
                    self.bridge_command(aqua_bridge::Command::DisconnectWifi(ssid));
                }
            }
            Msg::WifiOtherToggle => {
                state.other_wifi = !state.other_wifi;
                if state.other_wifi {
                    task = iced::widget::operation::focus(status_menu::other_input_id());
                }
            }
            Msg::WifiOtherSsid(value) => state.other_ssid = value,
            Msg::WifiOtherJoin => {
                let ssid = state.other_ssid.trim().to_string();
                if !ssid.is_empty() {
                    // 隐藏网络也是加密的居多：先收密码，不直接拿空密码去试。
                    state.other_wifi = false;
                    state.other_ssid.clear();
                    state.wifi_password_for = Some(ssid);
                    state.wifi_password.clear();
                    task = iced::widget::operation::focus(status_menu::input_id());
                }
            }
            Msg::Rescan => {
                self.bridge_command(aqua_bridge::Command::RescanWifi);
                self.bridge_command(aqua_bridge::Command::ScanBluetooth);
            }
            Msg::VpnToggle(name) => {
                let connected =
                    self.bridge.network.vpn_connected && self.bridge.network.vpn_name == name;
                self.bridge_command(if connected {
                    aqua_bridge::Command::DisconnectVpn(name)
                } else {
                    aqua_bridge::Command::ConnectVpn(name)
                });
            }
            Msg::BluetoothToggle(mac) => {
                let connected = self
                    .bridge
                    .network
                    .bluetooth_devices
                    .iter()
                    .find(|device| device.mac == mac)
                    .map(|device| device.connected)
                    .unwrap_or(false);
                self.bridge_command(if connected {
                    aqua_bridge::Command::DisconnectBluetooth(mac)
                } else {
                    aqua_bridge::Command::ConnectBluetooth(mac)
                });
            }
            Msg::OutputPick(name) => {
                self.bridge_command(aqua_bridge::Command::SetDefaultSink(name));
            }
            Msg::PowerMode(mode) => {
                self.bridge_command(aqua_bridge::Command::SetPowerMode(mode));
                self.bridge.power = mode;
            }
            Msg::BatteryWarn => {
                // 20 → 30 → 50 → 关闭 → 20：几次点击就能走到想要的档位。
                self.settings.low_battery_warn = match self.settings.low_battery_warn {
                    0..=20 => 30,
                    21..=30 => 50,
                    31..=50 => 0,
                    _ => 20,
                };
                self.battery_warned = false;
                self.apply_settings();
            }
            Msg::ImeToggle => {
                crate::ime::toggle();
                keep = true;
            }
            Msg::ImePinyin => {
                // 菜单点一下就把 fcitx5 拉起来并切到拼音；失败（没装/没引擎）
                // 明确说一句，别让用户对着一个打勾的菜单继续打不出字。
                if !crate::ime::use_pinyin() {
                    self.notify(
                        crate::i18n::t("中文输入法不可用", "Chinese input unavailable"),
                        crate::i18n::t(
                            "没有找到 fcitx5 或拼音引擎，请安装 fcitx5-chinese-addons。",
                            "fcitx5 or its Pinyin engine was not found. Install fcitx5-chinese-addons.",
                        ),
                    );
                }
                keep = true;
            }
            Msg::ImeEnglish => {
                crate::ime::use_english();
                keep = true;
            }
            Msg::ImePick(index) => {
                if let Some(sender) = &self.niri_cmd {
                    let _ = sender.send(aqua_niri::Command::SwitchLayout(index.min(255) as u8));
                }
                keep = false;
            }
            Msg::HideWeather => {
                self.settings.show_weather = false;
                self.apply_settings();
                keep = false;
            }
            Msg::Settings(pane) => {
                self.open_settings_pane(pane);
                keep = false;
            }
        }

        if keep {
            self.status_menu = Some(state);
        }
        task
    }

    fn dismiss_notification(&mut self, index: usize) {
        if index < self.notifications.len() {
            let closed = self.notifications.remove(index);
            // 真实通知要回告服务层（它会顺手发 NotificationClosed），
            // 外壳自己造的那种没有 id，纯本地收掉就行。
            if let Some(id) = closed.live {
                self.bridge_command(aqua_bridge::Command::CloseNotification(id));
            }
        }

        // 下标会整体前移，指针/拖拽状态不能留着
        self.note_hover = None;
        if self
            .note_drag
            .is_some_and(|drag| drag.index == index || drag.index >= self.notifications.len())
        {
            self.note_drag = None;
        }
        notification::save_history(&self.notifications);
    }

    // ── 设置 ─────────────────────────────────────────────────────────────────

    /// 切换界面语言：全局文案、菜单、时钟和窗口里缓存的本地化字段一起换。
    ///
    /// 很多地方把「加载那一刻的文案」存进了模型（Finder 的 `Entry.kind`、状态行、
    /// 编辑器的“已存储到 …”），只换 `i18n` 全局量会让同一块界面中英混杂。
    /// 这里统一在语言变化时重算那些缓存。
    pub fn set_language(&mut self, language: crate::i18n::Lang) {
        let changed = self.settings.language != language;
        self.settings.language = language;
        crate::i18n::set_lang(language);
        if !changed {
            return;
        }

        self.clock = now_string(&self.settings);
        self.sync_menus();
        for model in &mut self.windows {
            match &mut model.content {
                apps::Content::Finder(finder) => finder.reload(None),
                apps::Content::Editor(editor) => editor.status = None,
                apps::Content::Notes(notes) => notes.status = None,
                apps::Content::Calculator(calc) => calc.relocalize(),
                _ => {}
            }
        }
    }

    fn apply_settings(&mut self) {
        // Dock 条目可能被增删/重排：先按 key 把旧的运行点迁移到新顺序上，
        // 再灌新清单。直接留旧数组会让指示点错位到别的应用。
        let old_items = crate::dock::items();
        let old_running = std::mem::take(&mut self.running);
        let old_real = std::mem::take(&mut self.real_running);
        crate::dock::set_dock_keys(&self.settings.dock_apps);
        let new_items = crate::dock::items();
        let carry = |old: &[bool], key: &str| -> bool {
            old_items
                .iter()
                .position(|item| item.key == key)
                .and_then(|index| old.get(index).copied())
                .unwrap_or(false)
        };
        self.running = new_items
            .iter()
            .map(|item| carry(&old_running, item.key))
            .collect();
        self.real_running = new_items
            .iter()
            .map(|item| carry(&old_real, item.key))
            .collect();
        // 指针悬停的是旧几何，换条目后一律清掉，下一帧重新命中。
        self.hover_item = None;
        self.hover_tray = None;
        self.dock_hover = None;

        self.aqua = self.settings.aqua();
        // 外观也同步给 GTK / Qt / portal：设置页换深浅色，别的应用要跟着换（6）。
        crate::theme_apply::apply(&self.settings);
        self.clock = now_string(&self.settings);
        // 防休眠也可能从设置页改，统一以 Settings 为准。
        self.caffeine = self.settings.prevent_sleep;
        // 空闲阶梯也是设置的一部分：改完不用重启，下一次 Tick 就按新秒数走。
        self.idle = crate::session::IdleLadder::from_seconds(
            self.settings.idle_dim,
            self.settings.idle_lock,
            self.settings.idle_suspend,
        );
        self.save_settings();
    }

    fn save_settings(&mut self) {
        if let Err(error) = crate::config::save(&self.settings) {
            // 写不进去必须让用户看见：否则「改了设置，重启又变回去」查不出原因。
            let title = crate::i18n::t("设置没有保存", "Settings weren't saved").to_string();
            self.notify(&title, &error);
        }
    }

    /// 把某块输出的当前布局记进 `settings.displays`（重启后按这份恢复）。
    fn remember_display(
        &mut self,
        name: &str,
        change: impl FnOnce(&mut crate::config::DisplayPref),
    ) {
        let Some(output) = self.niri.outputs.iter().find(|output| output.name == name) else {
            return;
        };
        let refresh_mhz = output
            .current_mode
            .and_then(|index| output.modes.get(index))
            .map(|mode| mode.refresh_mhz)
            .unwrap_or(0);
        let mut pref = crate::config::DisplayPref {
            name: output.name.clone(),
            width: output.width,
            height: output.height,
            refresh_mhz,
            scale: output.scale,
            transform: output.transform.clone(),
            x: output.x,
            y: output.y,
        };
        change(&mut pref);
        self.settings
            .displays
            .retain(|existing| existing.name != pref.name);
        self.settings.displays.push(pref);
    }

    /// 第一份输出快照到达后，把保存的显示器布局再应用一次。
    fn restore_displays(&mut self) {
        if self.displays_restored {
            return;
        }
        self.displays_restored = true;
        let prefs = self.settings.displays.clone();
        for pref in prefs {
            if pref.width > 0 && pref.height > 0 && pref.refresh_mhz > 0 {
                self.niri_command(aqua_niri::Command::SetOutputMode {
                    output: pref.name.clone(),
                    width: pref.width,
                    height: pref.height,
                    refresh_mhz: pref.refresh_mhz,
                });
            }
            self.niri_command(aqua_niri::Command::SetOutputScale {
                output: pref.name.clone(),
                scale: pref.scale,
            });
            self.niri_command(aqua_niri::Command::SetOutputPosition {
                output: pref.name.clone(),
                x: pref.x,
                y: pref.y,
            });
            self.niri_command(aqua_niri::Command::SetOutputTransform {
                output: pref.name.clone(),
                transform: pref.transform,
            });
        }
    }

    /// 触控板 / 鼠标设置：写 niri 用户配置；失败才提醒（成功是常态，不刷通知）。
    fn apply_input_settings(&mut self) {
        if let Err(error) = crate::niri_input::apply(&self.settings) {
            self.notify(
                crate::i18n::t(
                    "触控板 / 鼠标设置没有生效",
                    "Trackpad / mouse settings didn't apply",
                ),
                &error,
            );
        }
    }
    /// 打开 / 关闭网络时间。timedatectl 在 Live 镜像里没有 systemd 可用，
    /// 那种系统上交给 chrony 的 online/offline。
    fn request_ntp_change(&mut self, enabled: bool) {
        #[cfg(target_os = "linux")]
        {
            let has_systemd = std::path::Path::new("/run/systemd/system").exists();
            let (program, args): (&str, Vec<&str>) = match (enabled, has_systemd) {
                (true, true) => ("timedatectl", vec!["set-ntp", "true"]),
                (false, true) => ("timedatectl", vec!["set-ntp", "false"]),
                (true, false) => ("chronyc", vec!["online"]),
                (false, false) => ("chronyc", vec!["offline"]),
            };
            self.spawn_pkexec(program, &args);
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = enabled;
            self.notify(
                crate::i18n::t("只在 Linux 会话里可用", "Only available in a Linux session"),
                crate::i18n::t("这里没有 timedatectl。", "There is no timedatectl here."),
            );
        }
    }

    /// 追加一台 NTP 服务器（chrony）。systemd-timesyncd 不读这里，
    /// 设置页已经写明了——不假装能改。
    fn request_ntp_server(&mut self, server: &str) {
        #[cfg(target_os = "linux")]
        {
            if !std::path::Path::new("/run/systemd/system").exists() {
                self.spawn_pkexec("chronyc", &["add", "server", server, "iburst"]);
            } else {
                self.notify(
                    crate::i18n::t("服务器没有改动", "Server unchanged"),
                    crate::i18n::t(
                        "这台机器用 systemd-timesyncd，服务器在 /etc/systemd/timesyncd.conf；外壳不直接改系统配置文件。",
                        "This machine uses systemd-timesyncd; servers live in /etc/systemd/timesyncd.conf, which the shell doesn't rewrite.",
                    ),
                );
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = server;
        }
    }

    /// `pkexec <program> <args…>`：异步起进程，失败只报一句。
    #[cfg(target_os = "linux")]
    fn spawn_pkexec(&mut self, program: &str, args: &[&str]) {
        match std::process::Command::new("pkexec")
            .arg(program)
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            Ok(_) => self.notify(
                crate::i18n::t("需要管理员授权", "Administrator approval required"),
                crate::i18n::t(
                    "确认系统弹出的授权后生效。",
                    "Approve the authorization prompt to finish.",
                ),
            ),
            Err(_) => self.notify(
                crate::i18n::t("无法修改系统设置", "Couldn't change the system setting"),
                crate::i18n::t("找不到 pkexec。", "pkexec is missing."),
            ),
        }
    }

    /// 改系统时间/时区要 root：走 `pkexec timedatectl …`，由外壳的 polkit
    /// 代理弹授权卡片。命令是异步 spawn 的，不阻塞渲染线程。
    fn request_time_change(&mut self, args: Vec<&str>, detail: &str) {
        #[cfg(target_os = "linux")]
        {
            // Live 镜像没有 systemd 当 PID1：`timedatectl set-ntp true` 只会失败。
            // NTP 由 /init 拉起的 chronyd 负责，这里直接让它 step 一次。
            let chrony_only = args.as_slice() == ["set-ntp", "true"]
                && !std::path::Path::new("/run/systemd/system").exists();
            let program = if chrony_only {
                "chronyc"
            } else {
                "timedatectl"
            };
            let program_args: Vec<&str> = if chrony_only {
                vec!["makestep"]
            } else {
                args.clone()
            };
            match std::process::Command::new("pkexec")
                .arg(program)
                .args(&program_args)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
            {
                Ok(_) => self.notify(
                    crate::i18n::t("需要管理员授权", "Administrator approval required"),
                    detail,
                ),
                Err(_) => self.notify(
                    crate::i18n::t("无法修改系统时间", "Couldn't change the system time"),
                    crate::i18n::t(
                        "找不到 pkexec，或这台机器既没有 systemd 也没有 chrony。",
                        "pkexec is missing, or this machine has neither systemd nor chrony.",
                    ),
                ),
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = args;
            self.notify(
                crate::i18n::t("只在 Linux 会话里可用", "Only available in a Linux session"),
                detail,
            );
        }
    }

    /// 外壳自己造一条通知（`live: None` = 不来自服务层，不需要 CloseNotification）
    pub(crate) fn notify(&mut self, title: &str, body: &str) {
        self.notify_from("settings", title, body);
    }

    /// 指定来源应用的通知。`app` 同时决定点击卡片要打开谁。
    fn notify_from(&mut self, app: &'static str, title: &str, body: &str) {
        self.notifications.insert(
            0,
            notification::Model {
                live: None,
                app_name: "Aqua".to_string(),
                title: title.to_string(),
                body: body.to_string(),
                time: crate::i18n::t("刚刚", "now").to_string(),
                icon: app.to_string(),
                icon_path: None,
                app: Some(app),
                actions: Vec::new(),
                age_secs: 0,
                timeout_secs: 8,
            },
        );
    }

    /// 日历到点提醒：所有打开着的日历窗口扫一遍，按「日期|时间|标题」去重。
    ///
    /// 本地日历没有系统级守护进程；这里只能在外壳活着、且没锁屏时提醒。
    /// 锁屏时跳过而不是延迟——解锁后补一条过时提醒没有意义。
    fn remind_calendar(&mut self) {
        if self.session != Session::Awake {
            return;
        }

        let now = chrono::Local::now().naive_local();
        let mut due: Vec<(String, String)> = Vec::new();
        for model in &mut self.windows {
            if let apps::Content::Calendar(calendar) = &mut model.content {
                due.extend(calendar.due_reminders(now));
            }
        }
        // 多扇日历窗口各有一份 fired 表，这里再按同一个键去重。
        due.sort();
        due.dedup();

        for (time, title) in due {
            let body = format!("{time}  {title}");
            self.notify_from(
                "calendar",
                crate::i18n::t("日历提醒", "Calendar reminder"),
                &body,
            );
        }
    }

    fn sync_menus(&mut self) {
        self.request_focused_app_menu();
        let before: Vec<String> = self.menus.iter().map(|menu| menu.title.clone()).collect();
        let menus = menu::menus(self);
        let after: Vec<String> = menus.iter().map(|menu| menu.title.clone()).collect();
        // 顶层菜单换了（焦点从内置切到真实应用，或应用导出的菜单变了）：
        // 旧的下拉下标已经对不上，必须先收起。
        if !self.menus.is_empty() && before != after {
            self.open_menu = None;
        }
        self.menus = menus;
    }

    /// 前台换成另一扇真实窗口时，向桥要一次它导出的 DBusMenu。
    ///
    /// 同一扇窗只请求一次；回执为空也记在 `app_menu_requested` 里，
    /// 避免每次 niri 事件都去 D-Bus 重问一个根本不导出菜单的应用。
    fn request_focused_app_menu(&mut self) {
        let key = self.niri.focused.and_then(|id| {
            self.niri
                .windows
                .iter()
                .find(|window| window.id == id)
                .map(|window| (window.id, window.app_id.clone(), window.pid))
        });
        if key == self.app_menu_requested {
            return;
        }
        self.app_menu_requested = key.clone();
        self.open_menu = None;
        match key {
            Some((window_id, app_id, pid)) => {
                self.bridge_command(aqua_bridge::Command::RequestAppMenu {
                    window_id,
                    app_id,
                    pid,
                });
            }
            None => {
                // 回内置窗口：立刻丢掉旧应用的菜单，不等桥回话。
                self.bridge.app_menu = None;
            }
        }
    }

    /// 延时截屏的每秒推进：倒数到 0 就真的抓一张，回填同一扇工作台。
    fn tick_screenshot_countdowns(&mut self) {
        let mut due: Vec<(u64, bool)> = Vec::new();
        for model in &mut self.windows {
            if let apps::Content::Screenshot(shot) = &mut model.content {
                if let Some(region) = shot.tick_countdown() {
                    due.push((model.id, region));
                }
            }
        }
        for (id, region) in due {
            self.capture_screenshot(id, region);
        }
    }

    /// 照片幻灯片每秒推一帧：到点的窗口翻到下一张。
    ///
    /// 重画哪块表面由 `shell::dirty_of` 用同一个判定（`slideshow_due_ids`）
    /// 决定，所以这里只改模型，不需要额外发消息。
    fn tick_slideshows(&mut self) {
        const DT: f32 = 1.0;
        for model in &mut self.windows {
            if let apps::Content::Photos(photos) = &mut model.content {
                photos.slideshow_tick(DT);
            }
        }
    }

    /// 这一秒哪些照片窗口会因为幻灯片翻页而变（给 `dirty_of` 用）。
    pub fn slideshow_due_ids(&self) -> Vec<u64> {        self.windows
            .iter()
            .filter(|model| {
                model
                    .content
                    .photos_due(1.0)
                    .unwrap_or(false)
            })
            .map(|model| model.id)
            .collect()
    }

    /// 外部拖拽离开 / 松手：把照片窗口记着的相册落点清掉，免得下一次
    /// 普通拖入还带着上次的目标。
    pub fn clear_photo_drop_targets(&mut self) {
        for model in &mut self.windows {
            if let apps::Content::Photos(photos) = &mut model.content {
                photos.set_drop_album(None);
            }
        }
    }

    /// 抓一张（区域或整屏）并灌进指定工作台。失败只写回 status，
    /// 因为「取消区域选择」是正常操作，不该弹通知。
    fn capture_screenshot(&mut self, id: u64, region: bool) {
        let result = crate::apps::screenshot::capture(region);
        let Some(model) = self.windows.iter_mut().find(|model| model.id == id) else {
            return;
        };
        let apps::Content::Screenshot(shot) = &mut model.content else {
            return;
        };
        match result {
            Ok(path) => {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.display().to_string());
                shot.load(path);
                if shot.error.is_none() {
                    shot.status = Some(crate::i18n::t_fmt("已截取：{}", "Captured: {}", &[name]));
                }
            }
            Err(error) => shot.status = Some(error),
        }
    }

    /// 指针下的窗口（只看可见窗口，后开的在上）。
    ///
    /// 合成模式只有一块整屏表面，缩放边和右键菜单都得靠这个从坐标反查窗口。
    pub fn window_at(&self, point: (f32, f32)) -> Option<u64> {
        self.windows
            .iter()
            .rev()
            .filter(|model| !model.minimized)
            .find(|model| {
                point.0 >= model.x
                    && point.0 < model.x + model.w
                    && point.1 >= model.y
                    && point.1 < model.y + model.h
            })
            .map(|model| model.id)
    }

    pub fn focused_window(&self) -> Option<&window::Model> {
        self.windows.iter().find(|model| model.id == self.focused)
    }

    pub fn focused_kind(&self) -> apps::Kind {
        self.focused_window()
            .map(|model| model.kind())
            .unwrap_or(apps::Kind::Finder)
    }

    /// 真实窗口的显示名：先按已知 `app_id` 映射到 Dock 名（foot → 终端），
    /// 认不出来就用 `app_id`，再退到窗口标题。
    pub fn native_window_name(window: &aqua_niri::ForeignWindow) -> String {
        let app_id = window.app_id.trim();
        if !app_id.is_empty() {
            if let Some(key) = crate::dock::key_for_app_id(app_id)
                && let Some(name) = crate::dock::name_of(key)
            {
                return name.to_string();
            }
            return app_id.to_string();
        }

        let title = window.title.trim();
        if !title.is_empty() {
            return title.to_string();
        }
        crate::i18n::t("应用", "App").to_string()
    }

    /// 同一个真实应用的所有窗口：按 `app_id` 聚合，`app_id` 空的只算它自己。
    ///
    /// 「隐藏 <应用>」「退出 <应用>」在 macOS 上作用于整个应用，不能只动
    /// 前台那一扇窗；外壳没有进程句柄，窗口集合就是它能看到的应用边界。
    pub fn native_app_windows(&self, id: u64) -> Vec<u64> {
        let Some(app_id) = self
            .niri
            .windows
            .iter()
            .find(|window| window.id == id)
            .map(|window| window.app_id.trim().to_string())
        else {
            return vec![id];
        };

        if app_id.is_empty() {
            return vec![id];
        }

        self.niri
            .windows
            .iter()
            .filter(|window| window.app_id.trim() == app_id)
            .map(|window| window.id)
            .collect()
    }

    /// 当前前台应用：内置窗口和真实窗口只留一个判据。
    pub fn front(&self) -> Front {
        // 内置窗口在前：`focused` 是有效 id。用户点真实窗口时
        // `AquaWindowClicked` 会把它清成 `u64::MAX`，所以这一个字段就够判断。
        if self.focused != u64::MAX
            && let Some(model) = self.focused_window()
            && !model.minimized
        {
            return Front::Builtin(model.kind());
        }

        if let Some(window) = self.niri.windows.iter().find(|window| window.focused) {
            return Front::Native {
                id: window.id,
                name: Self::native_window_name(window),
            };
        }

        // 谁都不在前台（真实窗口全关、内置窗口都在最小化区）：回到最上面
        // 那扇还看得见的内置窗口；一扇都没有才是访达。
        let fallback = self.focus_candidate();
        Front::Builtin(
            self.windows
                .iter()
                .find(|model| model.id == fallback)
                .map(|model| model.kind())
                .unwrap_or(apps::Kind::Finder),
        )
    }

    /// 前台内置应用；真实窗口在前时 `None`（菜单据此不摆 Finder/编辑器的条目）。
    pub fn front_kind(&self) -> Option<apps::Kind> {
        self.front().builtin()
    }

    // ── 订阅 ─────────────────────────────────────────────────────────────────

    /// 把一条键盘事件翻成外壳消息（Windows 的订阅和 Linux 的输入层共用同一套语义）
    fn keyboard_message(&self, event: &iced::keyboard::Event) -> Option<Message> {
        use iced::keyboard::{Key, key::Named};

        let iced::keyboard::Event::KeyPressed { key, modifiers, .. } = event else {
            return None;
        };

        // 锁屏页自己吃键。ISO 上表面是锁上那一刻新建的，`operation::focus`
        // 落不进去（真机点一下才能打字），所以干脆不依赖 widget 焦点：
        // 键盘交互是 Exclusive，按键总会到外壳，这里直接攒密码。
        if self.session == Session::Locked && self.lock_auth_available() {
            if self.lock_busy {
                return None;
            }
            match key {
                Key::Character(text) => {
                    let mut password = self.lock_password.clone();
                    for ch in text.chars() {
                        if !ch.is_control() && password.chars().count() < 64 {
                            password.push(ch);
                        }
                    }
                    return Some(Message::LockInput(password));
                }
                Key::Named(Named::Backspace) => {
                    let mut password = self.lock_password.clone();
                    password.pop();
                    return Some(Message::LockInput(password));
                }
                Key::Named(Named::Enter) => return Some(Message::LockSubmit),
                _ => return None,
            }
        }

        let command_key = modifiers.command() || modifiers.control();
        let kind = self.focused_kind();
        let focused = self.focused;

        // 切换器开着：Tab / ` 继续走，回车提交，Esc 取消，其余键吞掉
        //（macOS 在切换器里也不把字母打进应用）。
        if self.switcher.is_open() {
            return match key {
                Key::Named(Named::Escape) => Some(Message::SwitchCancel),
                Key::Named(Named::Enter) => Some(Message::SwitchCommit),
                Key::Named(Named::Tab) => Some(Message::SwitchStep {
                    apps: true,
                    backwards: modifiers.shift(),
                }),
                Key::Character(text) if text == "`" => Some(Message::SwitchStep {
                    apps: false,
                    backwards: modifiers.shift(),
                }),
                _ => Some(Message::Nothing),
            };
        }

        // 控制中心开着：Tab / Shift+Tab 在内部控件间走（5.3.12）。
        if self.cc_open {
            if let Key::Named(Named::Tab) = key {
                return Some(Message::ControlCenterFocusStep(if modifiers.shift() {
                    -1
                } else {
                    1
                }));
            }
        }
        if self.nc_open {
            if let Key::Named(Named::Tab) = key {
                return Some(Message::NotificationFocusStep(if modifiers.shift() {
                    -1
                } else {
                    1
                }));
            }
        }

        // Tab / Shift+Tab：外壳焦点顺序（5.5.2）。控制中心/通知中心已在上面
        // 自己接管；其余情况下在菜单栏 → 状态区 → Dock → 窗口之间轮转。
        if !command_key && !modifiers.alt() {
            if let Key::Named(Named::Tab) = key {
                return Some(Message::FocusCycle {
                    backwards: modifiers.shift(),
                });
            }
        }

        // ⌘Tab 应用切换 / ⌘` 同应用窗口循环（27.1）。
        if command_key {
            match key {
                Key::Named(Named::Tab) => {
                    return Some(Message::SwitchStep {
                        apps: true,
                        backwards: modifiers.shift(),
                    });
                }
                Key::Character(text) if text == "`" => {
                    return Some(Message::SwitchStep {
                        apps: false,
                        backwards: modifiers.shift(),
                    });
                }
                _ => {}
            }
        }

        // 设置页正在录制快捷键：这一下按键归录制，不再往下走。
        // Esc 取消、退格清除、带 ⌘/⌃/⌥ 的组合绑定；单字母继续等。
        if let Some(action) = self.shortcut_recording {
            let Some(keys) = crate::keymap::keys_from_iced(key, *modifiers) else {
                return Some(Message::Nothing);
            };
            return match crate::keymap::capture(keys) {
                crate::keymap::Capture::Cancel => Some(Message::ShortcutCaptured(None)),
                crate::keymap::Capture::Clear => Some(Message::ShortcutClear(action)),
                crate::keymap::Capture::Bind(binding) => {
                    Some(Message::ShortcutCaptured(Some(binding)))
                }
                crate::keymap::Capture::Ignore => None,
            };
        }

        // 打印面板打开时，按键不再落到下面的应用窗口：Esc 取消、Enter 提交。
        if self.print.is_some() {
            return match key {
                Key::Named(Named::Escape) => Some(Message::PrintCancel),
                Key::Named(Named::Enter) => Some(Message::PrintSubmit),
                _ => Some(Message::Nothing),
            };
        }

        // 连接服务器面板里有三个输入框：只有 Esc 归外壳，其余（含回车）
        // 必须留给 `text_input`，否则地址都打不进去。
        if self.connect.is_some() {
            return match key {
                Key::Named(Named::Escape) => Some(Message::ConnectCancel),
                _ => None,
            };
        }

        // 可配置快捷键（⌘W / ⌘N / ⌘C …）。必须在硬编码的上下文分支之前：
        // 用户把某个动作清掉之后，这里不命中，下面也不会再兜底——
        // 否则「清掉 ⌘C」按下去还是会复制，设置页就成了假开关。
        // 桌面图标正在改名：回车提交、Esc 取消，其余键留给 `text_input`。
        if self.desktop_icons.rename.is_some() {
            return match key {
                Key::Named(Named::Enter) => Some(Message::DesktopRenameCommit),
                Key::Named(Named::Escape) => Some(Message::DesktopRenameCancel),
                _ => None,
            };
        }

        // 桌面没有输入框：⌘A / ⌘⌫ / ⌘O / Space 这些直接归图标选择集。
        if self.desktop_keyboard_active() && !self.desktop_icons.entries.is_empty() {
            // Enter 是改名（macOS 的桌面/Finder 都是）；打开走 ⌘O 或双击。
            if !command_key && matches!(key, Key::Named(Named::Enter)) {
                return Some(Message::DesktopRenameStart);
            }
            if command_key {
                match key {
                    Key::Character(text) if text.eq_ignore_ascii_case("a") => {
                        return Some(Message::DesktopSelectAll);
                    }
                    Key::Named(Named::Backspace) => {
                        return Some(Message::Run(menu::Command::DesktopTrash));
                    }
                    Key::Character(text) if text.eq_ignore_ascii_case("o") => {
                        return Some(Message::Run(menu::Command::DesktopOpen));
                    }
                    Key::Character(text) if text.eq_ignore_ascii_case("i") => {
                        return Some(Message::DesktopGetInfo);
                    }
                    Key::Character(text) if text.eq_ignore_ascii_case("d") => {
                        return Some(Message::Run(menu::Command::DesktopDuplicate));
                    }
                    Key::Character(text) if text.eq_ignore_ascii_case("l") => {
                        return Some(Message::Run(menu::Command::DesktopAlias));
                    }
                    Key::Named(Named::Space) => {
                        return Some(Message::DesktopQuickLook);
                    }
                    _ => {}
                }
            } else if matches!(key, Key::Named(Named::Space)) {
                return Some(Message::DesktopQuickLook);
            }
        }

        if command_key {
            if let Some(keys) = crate::keymap::keys_from_iced(key, *modifiers) {
                if let Some(action) = self.settings.shortcuts.action_for(keys) {
                    if let Some(message) = crate::keymap::message(action, kind) {
                        return Some(message);
                    }
                }
            }
        }

        // 文件选择面板：Esc 取消、Enter 确认、↑↓ 挪、存储模式还要收文件名
        //（Windows 走这条订阅；Linux 在 `host::dispatch` 里同语义处理）
        if self.access.is_some() {
            return match key {
                Key::Named(Named::Enter) => Some(Message::AccessAllow),
                Key::Named(Named::Escape) => Some(Message::AccessDeny),
                _ => Some(Message::Nothing),
            };
        }

        // ⌘⇧G：文件选择器「前往文件夹」（macOS 的标准快捷键）。
        if command_key
            && modifiers.shift()
            && self.chooser.is_some()
            && matches!(key, Key::Character(text) if text.eq_ignore_ascii_case("g"))
        {
            return Some(Message::ChooserGoOpen);
        }

        if let Some(model) = self.chooser.as_ref() {
            let save = model.mode == crate::chooser::Mode::Save;
            let asking = model.replace_prompt.is_some();
            let multiple = model.multiple;
            // 「前往文件夹」输入行开着时，字符全部归它（同搜索框的规则）。
            if model.go_open {
                return Some(match key {
                    Key::Named(Named::Escape) => Message::ChooserGoClose,
                    Key::Named(Named::Backspace) => Message::ChooserGoBackspace,
                    Key::Named(Named::Enter) => Message::ChooserGoCommit,
                    Key::Character(text) => match text.chars().next() {
                        Some(ch) => Message::ChooserGoChar(ch),
                        None => Message::Nothing,
                    },
                    _ => Message::Nothing,
                });
            }
            // 搜索框有键盘时，字符先归搜索；Enter 仍然确认，Esc 先退出搜索。
            if model.search_focus {
                match key {
                    Key::Named(Named::Escape) => return Some(Message::ChooserSearchClear),
                    Key::Named(Named::Backspace) => {
                        return Some(Message::ChooserSearchBackspace);
                    }
                    Key::Character(text) => {
                        return Some(match text.chars().next() {
                            Some(ch) => Message::ChooserSearchChar(ch),
                            None => Message::Nothing,
                        });
                    }
                    Key::Named(Named::Enter) => {}
                    _ => return Some(Message::Nothing),
                }
            }
            return match key {
                Key::Named(Named::Escape) if asking => Some(Message::ChooserBack),
                Key::Named(Named::Escape) => Some(Message::ChooserCancel),
                Key::Named(Named::Enter) => Some(Message::ChooserConfirm),
                Key::Named(Named::ArrowUp) => Some(Message::ChooserMove(-1)),
                Key::Named(Named::ArrowDown) => Some(Message::ChooserMove(1)),
                Key::Named(Named::Space) if multiple && !save => Some(Message::ChooserToggle),
                Key::Named(Named::Backspace) if save => Some(Message::ChooserBackspace),
                Key::Character(text) if save => {
                    // 逐字走 `Model::type_char`，全选状态才能正确替换默认名。
                    match text.chars().next() {
                        Some(ch) => Some(Message::ChooserChar(ch)),
                        None => Some(Message::Nothing),
                    }
                }
                // 面板开着时别的键都吞掉，别漏给底下的窗口。
                _ => Some(Message::Nothing),
            };
        }

        // 剪贴板浮层：↑↓ 挪选中项、Enter 写回、Esc 关掉
        //（Windows 走这条订阅；Linux 在 `host::dispatch` 里同语义处理）
        if self.clipboard_open {
            match key {
                Key::Named(Named::ArrowUp) => return Some(Message::ClipboardMove(-1)),
                Key::Named(Named::ArrowDown) => return Some(Message::ClipboardMove(1)),
                Key::Named(Named::Enter) => {
                    return Some(Message::ClipboardPick(self.clipboard_index));
                }
                Key::Named(Named::Escape) => return Some(Message::ToggleClipboard),
                _ => return None,
            }
        }

        // macOS 的全键盘控制：⌃F2 菜单栏、⌃F3 Dock、⌃F8 状态区。
        // 必须排在可配置快捷键之前——用户把 ⌃F2 绑给别的动作时，系统入口仍要在。
        if modifiers.control() && !modifiers.alt() && !modifiers.shift() {
            match key {
                Key::Named(Named::F2) => return Some(Message::FocusArea(FocusArea::MenuBar)),
                Key::Named(Named::F3) => return Some(Message::FocusArea(FocusArea::Dock)),
                Key::Named(Named::F8) => return Some(Message::FocusArea(FocusArea::Status)),
                _ => {}
            }
        }

        if command_key {
            if matches!(key, Key::Named(Named::Backspace)) {
                if modifiers.shift() {
                    return Some(Message::Run(menu::Command::EmptyTrash));
                }
                if kind == apps::Kind::Finder {
                    let in_trash = self
                        .windows
                        .iter()
                        .find(|model| model.id == focused)
                        .and_then(|model| model.content.finder())
                        .is_some_and(|finder| finder.cwd == crate::config::trash_dir());
                    return Some(Message::Run(if in_trash {
                        menu::Command::PutBack
                    } else {
                        menu::Command::MoveToTrash
                    }));
                }
                return None;
            }

            // 剩下的是不参与配置的上下文快捷键：
            // ⌘I 简介、Finder 的 ⌘D 制作副本；⌘⌫、⌘↑、⌘[、⌘] 与 ⌘Space 在上下两段。
            if let Key::Character(text) = key {
                let text = text.to_lowercase();
                let command = match text.as_str() {
                    "i" => Some(menu::Command::GetInfo),
                    "d" if kind == apps::Kind::Finder => Some(menu::Command::DuplicateFiles),
                    "l" if kind == apps::Kind::Finder => {
                        return Some(Message::Finder(
                            focused,
                            crate::apps::finder::Msg::MakeAlias,
                        ));
                    }
                    _ => None,
                };

                if let Some(command) = command {
                    return Some(Message::Run(command));
                }
            }

            if matches!(key, Key::Named(Named::Space)) {
                // Finder 里空格是快速预览；其他应用里仍是 Spotlight。
                if kind == apps::Kind::Finder {
                    return Some(Message::Finder(
                        focused,
                        crate::apps::finder::Msg::QuickLook,
                    ));
                }
                return Some(Message::ToggleSpotlight);
            }

            // Finder 的「上一层 / 后退 / 前进」：菜单里写着 ⌘↑、⌘[、⌘]
            if kind == apps::Kind::Finder {
                match key {
                    Key::Named(Named::ArrowUp) => {
                        return Some(Message::Finder(focused, crate::apps::finder::Msg::Up));
                    }
                    Key::Character(text) if text == "[" => {
                        return Some(Message::Finder(focused, crate::apps::finder::Msg::Back));
                    }
                    Key::Character(text) if text == "]" => {
                        return Some(Message::Finder(focused, crate::apps::finder::Msg::Forward));
                    }
                    _ => {}
                }
            }
        }

        // Spotlight 打开时，字符直接进搜索框（Windows 上没有 shell 的 widget 输入层）
        if self.spotlight_open && !command_key {
            match key {
                Key::Character(text) => {
                    let mut query = self.query.clone();
                    query.push_str(text);
                    return Some(Message::QueryChanged(query));
                }
                Key::Named(Named::Backspace) => {
                    let mut query = self.query.clone();
                    query.pop();
                    return Some(Message::QueryChanged(query));
                }
                _ => {}
            }
        }

        match key {
            Key::Named(Named::Escape) => Some(Message::Escape),
            Key::Named(Named::ArrowDown) => Some(Message::SelectionMove(1)),
            Key::Named(Named::ArrowUp) => Some(Message::SelectionMove(-1)),
            Key::Named(Named::ArrowLeft) => Some(Message::SelectionStep(-1)),
            Key::Named(Named::ArrowRight) => Some(Message::SelectionStep(1)),
            Key::Named(Named::Home) => Some(Message::SelectionEdge(false)),
            Key::Named(Named::End) => Some(Message::SelectionEdge(true)),
            Key::Named(Named::PageUp) => Some(Message::SelectionPage(-1)),
            Key::Named(Named::PageDown) => Some(Message::SelectionPage(1)),
            Key::Named(Named::Enter) => {
                if kind == apps::Kind::Calculator {
                    Some(Message::Calc(
                        focused,
                        crate::apps::calculator::Msg::Press('='),
                    ))
                } else {
                    Some(Message::SelectionAccept)
                }
            }
            Key::Named(Named::Backspace) if kind == apps::Kind::Calculator => Some(Message::Calc(
                focused,
                crate::apps::calculator::Msg::Press('\u{8}'),
            )),
            Key::Character(text) if kind == apps::Kind::Calculator => {
                let ch = text.chars().next()?;
                matches!(
                    ch,
                    '0'..='9' | '.' | '+' | '-' | '*' | '/' | '%' | 'c' | 'C'
                )
                .then(|| Message::Calc(focused, crate::apps::calculator::Msg::Press(ch)))
            }
            _ => None,
        }
    }

    /// 气泡还等着露（有候选、但还没画出来）：决定要不要继续发 tick。
    pub fn dock_bubble_pending(&self) -> bool {
        match self.dock_bubble_at {
            // 一直 tick 到真的露出来为止（`DockBubbleTick` 里按 `BUBBLE_DELAY` 判定），
            // 露出来之后订阅就停了
            Some((index, _)) => self.dock_bubble != Some(index),
            None => false,
        }
    }

    /// Dock 顶上那张「缩略图气泡 / 移出提示」是不是正画着。
    ///
    /// 画着时输入区要包含顶部那段（卡片要点得到）；平时扣掉，别吞桌面点击。
    pub fn dock_float_visible(&self) -> bool {
        self.dock_bubble.is_some()
            || self
                .dock_drag
                .as_ref()
                .is_some_and(|drag| drag.moved && drag.removing)
    }

    pub fn subscription(&self) -> Subscription<Message> {
        let clock = iced::time::every(Duration::from_secs(1)).map(move |_| Message::Tick);

        let keys = iced::keyboard::listen().map(Message::Keyboard);

        let mouse = iced::event::listen().filter_map(|event| match event {
            // 指针位置用全局事件读：窗口坐标、不受布局命中测试影响，拖拽最稳
            iced::Event::Mouse(iced::mouse::Event::CursorMoved { position }) => {
                Some(Message::DesktopPointer(position.x, position.y))
            }
            // 框选拖到窗口外再松手时，iced 收不到 ButtonReleased；
            // 指针一旦离开窗口就把框选收掉，避免蓝框一直挂在桌面上。
            iced::Event::Mouse(iced::mouse::Event::CursorLeft) => {
                Some(Message::DesktopRubberEnd)
            }
            // 拖框时 Alt-Tab / 点别的窗口：焦点丢了也不会有 ButtonReleased。
            iced::Event::Window(iced::window::Event::Unfocused) => {
                Some(Message::DesktopRubberEnd)
            }
            iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left)) => {
                Some(Message::DragEnd)
            }
            _ => None,
        });

        // Dock 放大动画：只在真的在动的时候开 60fps tick，
        // 停下来订阅就没消息了（否则静止的 Dock 每秒白画 60 张 1232×85 的玻璃条）。
        let dock = if self.dock_anim.moving() || self.dock_bounce.is_some() {
            iced::time::every(Duration::from_millis(16)).map(|_| Message::DockAnimTick)
        } else {
            Subscription::none()
        };

        // 应用名气泡的等待：只在有候选、气泡还没出来时开 tick（出来后自动停）
        let bubble = if self.dock_bubble_pending() {
            iced::time::every(Duration::from_millis(16)).map(|_| Message::DockBubbleTick)
        } else {
            Subscription::none()
        };

        // 窗口开合位移：同样只在有窗口在动的时候开 60fps tick。
        let window = if self.windows.iter().any(|model| model.anim.moving()) {
            iced::time::every(Duration::from_millis(16)).map(|_| Message::WindowAnimTick)
        } else {
            Subscription::none()
        };

        // 后台任务：只在还有活儿的时候开 30ms 轮询，停下就自动没了
        let jobs = if crate::jobs::pending() {
            iced::time::every(Duration::from_millis(30)).map(|_| Message::PollJobs)
        } else {
            Subscription::none()
        };

        // spring-loading：外部拖拽停在文件夹上时每 100ms 看一眼够不够 0.6 秒，
        // 没人在等就自动停掉。
        let spring = if self.windows.iter().any(|model| {
            model
                .content
                .finder()
                .is_some_and(|finder| finder.spring.is_some())
        }) {
            iced::time::every(Duration::from_millis(100)).map(|_| Message::SpringTick)
        } else {
            Subscription::none()
        };

        Subscription::batch([clock, keys, mouse, dock, bubble, window, jobs, spring])
    }

    pub fn theme(&self) -> iced::Theme {
        if self.aqua.is_dark() {
            iced::Theme::Dark
        } else {
            iced::Theme::Light
        }
    }

    pub fn view(&self) -> Element<'_, Message> {
        desktop::view(self)
    }

    /// 下拉菜单左边缘
    ///
    /// 取整：菜单在真机上是独立 layer surface，而 layer 的 margin 只有整数——
    /// 这里就取整，单窗口预览和表面合成才会落在同一列像素上（否则字会差半像素）。
    pub fn menu_x(&self) -> f32 {
        let x = self.menu_anchor.unwrap_or_else(|| {
            let output = self.menu_output;
            crate::menubar::title_x(
                self,
                self.open_menu.unwrap_or(0),
                self.bar_has_apple(output),
            )
        });

        x.round()
    }

    /// 下拉菜单左边缘，并保证整块面板留在**它自己那块屏**里。
    ///
    /// macOS 的菜单挨到右边缘会整体往左让一截；这里只做平移（不改内容对齐），
    /// 因为面板本身是固定宽的。副屏比主屏窄时这条是必须的：副屏最右边那个
    /// 「帮助」菜单按 1512 的坐标算出来会戳到屏外，被合成器裁掉半个面板。
    pub fn menu_x_fit(&self, screen_w: f32, panel_w: f32) -> f32 {
        let room = (screen_w - panel_w).max(0.0);
        self.menu_x().clamp(0.0, room)
    }

    /// 这块菜单栏前面有没有苹果标志那一槽（主屏有、副屏没有）。
    ///
    /// 菜单标题的落点是按字宽累加算出来的，少一槽整个序列就偏一个苹果的宽度，
    /// 所以「哪块屏」这件事得传到 [`crate::menubar::title_x`] 里。
    fn bar_has_apple(&self, output: u8) -> bool {
        let screens = crate::surfaces::screens(self);
        crate::surfaces::primary(&screens) as u8 == output
    }

    /// 点菜单栏标题：开着就收，没开就在**这块屏**上打开（`output` 见 [`Self::menu_output`]）。
    fn toggle_menu(&mut self, output: u8, index: usize) {
        if self.open_menu == Some(index) && self.menu_output == output {
            self.open_menu = None;
        } else {
            self.open_menu = Some(index);
            self.menu_output = output;
            // 点开时把菜单位置对齐到标题下方；有真实指针坐标就用它，否则按字宽估算。
            // 两个坐标都是**那块菜单栏表面内部的**坐标，正好等于那块输出的局部坐标。
            self.menu_anchor = Some(if self.menubar_x > 1.0 {
                (self.menubar_x - 6.0).max(6.0)
            } else {
                crate::menubar::title_x(self, index, self.bar_has_apple(output))
            });
        }
        self.hover_item = None;
        self.submenu = None;
        self.context = None;
        self.cc_open = false;
        self.nc_open = false;
        self.spotlight_open = false;
        self.status_menu = None;
        self.cc_expanded = None;
    }

    /// 把某个窗口提到最前（vec 末尾 = 最上层），并设为聚焦。
    pub fn raise(&mut self, id: u64) {
        let Some(index) = self.windows.iter().position(|m| m.id == id) else {
            return;
        };
        if index == self.windows.len() - 1 {
            self.focused = id;
            return;
        }

        let model = self.windows.remove(index);
        self.windows.push(model);
        self.focused = id;
    }

    /// 把「指针在整屏坐标系里的位置」落到拖拽/缩放几何上。
    ///
    /// 绝对坐标（`DesktopPointer`）和原始增量（`DesktopPointerDelta`）两条路
    /// 都走这里。拖窗口按「表面内坐标 + 合成器眼下的原点（`Drag::base`）」还原
    /// 出指针的整屏位置，再减抓取偏移（见 `Drag` 的说明）：这是绝对量，
    /// 不累积，窗口自己挪多少都不会回到这个量里。
    fn drag_to(&mut self, x: f32, y: f32) {
        // 缩放：右边/下边推着走，左边/上边反过来钉住另一侧（几何在 window::resized 里）
        if let Some(resize) = self.resize {
            if let Some(model) = self.windows.iter_mut().find(|m| m.id == resize.id) {
                let (nx, ny, nw, nh) = crate::window::resized(
                    resize.origin,
                    resize.edge,
                    x - resize.grab.0,
                    y - resize.grab.1,
                    (view_w(), view_h()),
                    crate::menubar::HEIGHT,
                );
                model.x = nx;
                model.y = ny;
                model.w = nw;
                model.h = nh;
                // 手动改过大小就不再算「最佳尺寸」状态
                model.zoomed = false;
            }
        } else if let Some(drag) = self.drag {
            // 事件里的 x/y = 合成器给的表面内坐标 + 外壳当时的模型原点，
            // 减回去才是**合成器真正算出来的**表面内坐标
            let Some(model) = self.windows.iter().find(|m| m.id == drag.id) else {
                return;
            };
            let (lx, ly) = (x - model.x, y - model.y);
            // 加回合成器眼下用的原点（上一次 commit 出去的模型位置）= 指针的
            // 整屏位置；再减掉按下时的抓取偏移，直接得到窗口该在的左上角。
            // 这是绝对量：不累积、也不会把窗口自己刚挪过的位移再算一遍。
            let (nx, ny) = (
                lx + drag.base.0 - drag.grab.0,
                ly + drag.base.1 - drag.grab.1,
            );
            self.apply_drag_to(nx, ny);
            if crate::trace::ptr() {
                if let Some(model) = self.windows.iter().find(|m| m.id == drag.id) {
                    eprintln!(
                        "[drag] pointer=({x:.1},{y:.1}) local=({lx:.1},{ly:.1}) grab={:?} base={:?} model=({:.1},{:.1})",
                        drag.grab, drag.base, model.x, model.y
                    );
                }
            }
        }
    }

    /// 桌面图标松手后的三种结果：落下了 / 留在桌面新位置 / 弹回原处。
    fn finish_desktop_drag(&mut self, drag: &DesktopIconDrag) -> DesktopDrop {
        let (x, y) = self.pointer;
        let dragged: Vec<usize> = drag.group.iter().map(|(index, _)| *index).collect();
        let paths: Vec<std::path::PathBuf> = dragged
            .iter()
            .filter_map(|index| self.desktop_icons.cell_at(*index))
            .filter(|cell| !cell.stack)
            .filter_map(|cell| {
                cell.first()
                    .and_then(|index| self.desktop_icons.entries.get(index))
                    .map(|entry| entry.path.clone())
            })
            .collect();
        if paths.is_empty() {
            return DesktopDrop::Rejected;
        }

        // 1) Dock：priority over everything below it.
        //
        // - 压中某个应用图标、拖的又是普通文稿 → 用那个应用打开；
        // - 拖的是应用替身 / 文件夹，或者落在格子之间的空白 → 固定到程序坞；
        // - 废纸篓 / 下载文件夹交给 `drop` 统一处理。
        if crate::dock::contains(self, x, y) {
            let slot = crate::dock::hit(self, x, y);
            // 空白处 = 固定；压中应用图标时，文件夹 / 应用替身也按「固定」处理。
            // 但下载文件夹、废纸篓和用户自定义目录必须交给下面的 drop：
            // 否则把桌面文件夹拖到废纸篓会被当成「固定到程序坞」。
            let pin_whole = match slot {
                None => true,
                Some(index) => crate::dock::items().get(index).is_some_and(|item| {
                    item.key != "folder"
                        && item.key != "trash"
                        && crate::dock::item_path(item.key).is_none()
                        && paths
                            .iter()
                            .all(|path| path.is_dir() || crate::desktop_icons::shortcut_app(path).is_some())
                }),
            };
            if pin_whole {
                let at = slot
                    .unwrap_or(self.settings.dock_apps.len())
                    .min(self.settings.dock_apps.len());
                let added = self.pin_paths_to_dock(&paths, at);
                return if added > 0 {
                    DesktopDrop::Handled
                } else {
                    DesktopDrop::Rejected
                };
            }
            let outcome = crate::drop::apply_at_mode(
                self,
                Some(crate::surfaces::Kind::Dock),
                Some((x, y)),
                crate::drop::Payload::Files(paths),
                crate::drop::DropMode::Move,
            );
            // 用 Dock 应用打开 / 在访达中显示：原文件没动，图标要退回原位，
            // 不能留在 Dock 底下（那也是用户看到的「桌面上还留一份」）。
            let snap_back = slot
                .and_then(|index| crate::dock::items().get(index).copied())
                .is_some_and(|item| {
                    if item.key == "folder" || item.key == "trash" {
                        return false;
                    }
                    crate::dock::item_path(item.key)
                        .map(|path| !path.is_dir())
                        .unwrap_or(true)
                });
            let result = self.desktop_drop_outcome(crate::i18n::t("程序坞", "Dock"), outcome);
            if snap_back && result == DesktopDrop::Handled {
                self.cancel_desktop_drag(drag);
            }
            return result;
        }

        // 2) 菜单栏不是落点：弹回原处，别把图标藏在菜单栏下面。
        if y < crate::menubar::HEIGHT {
            return DesktopDrop::Rejected;
        }

        // 3) 窗口：访达 = 移进当前目录；编辑器 / 预览 / 便签 = 就地打开或插入；
        //    其余窗口（包括最小化的、别的桌面上的）不接，弹回原处。
        if let Some(id) = self.window_at((x, y)) {
            let is_finder = self
                .windows
                .iter()
                .find(|model| model.id == id)
                .is_some_and(|model| model.content.finder().is_some());
            let outcome = crate::drop::apply_at_mode(
                self,
                Some(crate::surfaces::Kind::Window(id)),
                Some((x, y)),
                crate::drop::Payload::Files(paths),
                crate::drop::DropMode::Move,
            );
            let result = self.desktop_drop_outcome(crate::i18n::t("桌面", "Desktop"), outcome);
            // 只有访达真的把文件搬走了；编辑器 / 预览 / 照片 / 便签只是「打开」
            // 或「导入一份」，桌面上的原件还在，图标该回原位。
            if !is_finder && result == DesktopDrop::Handled {
                self.cancel_desktop_drag(drag);
            }
            return result;
        }

        // 4) 桌面文件夹：移进去。落点在拖动的图标自己身上时不算。
        if let Some(target) = crate::desktop_icons::hit(self, x, y)
            && !dragged.contains(&target)
            && let Some(cell) = self.desktop_icons.cell_at(target)
            && !cell.stack
            && let Some(entry) = cell
                .first()
                .and_then(|index| self.desktop_icons.entries.get(index))
            && entry.kind != crate::desktop_icons::IconKind::File
            && entry.path.is_dir()
        {
            let outcome = crate::drop::apply_at_mode(
                self,
                Some(crate::surfaces::Kind::Wallpaper),
                Some((x, y)),
                crate::drop::Payload::Files(paths),
                crate::drop::DropMode::Move,
            );
            return self.desktop_drop_outcome(crate::i18n::t("桌面", "Desktop"), outcome);
        }

        // 5) 还是桌面（空白处）：位置就是用户放下的位置，保留。
        DesktopDrop::Keep
    }

    /// 桌面图标没落到任何接住它的地方：退回到按下前的布局。
    ///
    /// 原来贴网格的，连「拖动自动转自由摆放」这一步一起撤销——不然一次没落下
    /// 的拖动会把整个桌面永久改成自由坐标，图标还会停在窗口底下。
    fn cancel_desktop_drag(&mut self, drag: &DesktopIconDrag) {
        if drag.was_stacks {
            self.desktop_icons.stacks = true;
        }
        if drag.was_free {
            for (index, (x, y)) in &drag.group {
                self.desktop_icons
                    .set_position(*index, *x, *y, view_w(), view_h());
            }
        } else {
            self.desktop_icons.free_place = false;
            self.desktop_icons.positions.clear();
        }
        self.desktop_icons.save_layout();
    }

    /// 把一次 `drop` 的结果翻成桌面拖动的收尾动作，并统一弹通知。
    fn desktop_drop_outcome(
        &mut self,
        title: &str,
        outcome: crate::drop::Outcome,
    ) -> DesktopDrop {
        match outcome {
            crate::drop::Outcome::Handled(message) => {
                self.notify(title, &message);
                DesktopDrop::Handled
            }
            crate::drop::Outcome::Failed(message) => {
                self.notify(title, &message);
                DesktopDrop::Rejected
            }
            crate::drop::Outcome::Ignored => DesktopDrop::Rejected,
        }
    }

    /// 把一批桌面条目固定到程序坞（app 替身按应用固定，其余按本地路径）。
    ///
    /// 返回真正新增的条数：全被去重时调用方要当成「没落下」，让图标弹回去。
    fn pin_paths_to_dock(&mut self, paths: &[std::path::PathBuf], at: usize) -> usize {
        let mut added = 0usize;
        let mut slot = at.min(self.settings.dock_apps.len());
        for path in paths {
            let key = if let Some(key) = crate::desktop_icons::shortcut_app(path) {
                key.to_string()
            } else {
                crate::dock::item_key(path).to_string()
            };
            if self.settings.dock_apps.iter().any(|known| known == &key) {
                continue;
            }
            self.settings.dock_apps.insert(slot + added, key);
            added += 1;
        }
        if added > 0 {
            self.apply_settings();
            self.notify(
                crate::i18n::t("程序坞", "Dock"),
                &crate::i18n::t_fmt(
                    "已固定 {} 个项目到程序坞",
                    "Pinned {} item(s) to the Dock",
                    &[added.to_string()],
                ),
            );
        }
        added
    }

    /// 内部拖拽的落点：Dock 整条玻璃优先，其次窗口，最后桌面；
    /// 菜单栏和其它浮层返回 `None`（不接）。
    fn internal_drop_target(&self, (x, y): (f32, f32)) -> Option<crate::surfaces::Kind> {
        if crate::dock::contains(self, x, y) {
            return Some(crate::surfaces::Kind::Dock);
        }
        if y < crate::menubar::HEIGHT {
            return None;
        }
        if let Some(id) = self
            .windows
            .iter()
            .rev()
            .filter(|model| {
                !model.minimized && crate::surfaces::window_visible(self, model)
            })
            .find(|model| {
                x >= model.x && x < model.x + model.w && y >= model.y && y < model.y + model.h
            })
            .map(|model| model.id)
        {
            return Some(crate::surfaces::Kind::Window(id));
        }
        Some(crate::surfaces::Kind::Wallpaper)
    }

    /// 内部拖拽松手：按来源决定移动还是复制，再复用 `drop` 的落点规则。
    fn finish_internal_drag(&mut self, drag: InternalDrag) {
        let (x, y) = self.pointer;
        if x < 0.0 || y < 0.0 || x >= view_w() || y >= view_h() {
            return;
        }
        let Some(kind) = self.internal_drop_target((x, y)) else {
            return;
        };
        // 「复制」来源（照片 / 暂存架）只是引用或导出：不能因为拖到废纸篓
        // 就把相册原图 / 暂存架指向的源文件删掉。
        if drag.source.mode() == crate::drop::DropMode::Copy
            && matches!(kind, crate::surfaces::Kind::Dock)
            && let Some(index) = crate::dock::hit(self, x, y)
            && crate::dock::items()
                .get(index)
                .is_some_and(|item| item.key == "trash")
        {
            self.notify(
                crate::i18n::t("拖放", "Drag & Drop"),
                crate::i18n::t(
                    "照片和暂存架里的项目不能直接移到废纸篓。",
                    "Items from Photos or the Shelf can't be moved to the Trash.",
                ),
            );
            return;
        }
        let outcome = crate::drop::apply_at_mode(
            self,
            Some(kind),
            Some((x, y)),
            crate::drop::Payload::Files(drag.paths),
            drag.source.mode(),
        );
        let title = match drag.source {
            DragSource::Finder => crate::i18n::t("访达", "Finder"),
            DragSource::Photos => crate::i18n::t("照片", "Photos"),
            DragSource::Shelf => crate::i18n::t("暂存架", "Shelf"),
        };
        let _ = self.desktop_drop_outcome(title, outcome);
    }

    /// 松手时按指针位置吸附：顶部最大化、左右各拼半屏。
    /// 拖动过程中的贴边落位在 `live_edge_snap` 里，这里兜住「松手时刚好在
    /// 边缘、但最后一次 motion 没赶上」的情况。
    fn snap_after_drag(&mut self, id: u64) {
        const EDGE: f32 = 8.0;
        let screens = crate::surfaces::screens(self);
        let Some(model) = self.windows.iter().find(|model| model.id == id) else {
            return;
        };
        let Some(screen) = screens.get(model.output as usize) else {
            return;
        };
        let (width,) = (screen.width,);
        let (px, py) = self.pointer;

        if py <= crate::menubar::HEIGHT as f32 + EDGE {
            // 顶部：最大化。`zoom_window` 自己会在还原点之间切换。
            if !self.windows.iter().any(|model| model.id == id && model.zoomed) {
                self.zoom_window(id);
            }
        } else if px <= EDGE {
            self.snap_window(id, false);
        } else if px >= width - EDGE {
            self.snap_window(id, true);
        }
    }

    /// 拖动**过程中**贴边就把窗口当场落成半屏 / 最大化。
    ///
    /// macOS 在这里会先浮一块半透明预览矩形。我们的窗口是 layer surface，
    /// 再开一层预览得新加 `Kind`、还要跟合成器同步 `exclusive`，收益不如
    /// 「直接落位」——用户还没松手就已经看见最终的半屏结果，松手即确认，
    /// 拖回中间也不会留一块幽灵浮层。
    fn update_edge_preview(&mut self, id: u64) {
        const EDGE: f32 = 8.0;
        self.snap_preview = None;
        let Some(drag) = self.drag else {
            return;
        };
        let (px, py) = self.pointer;
        if (px, py) == (0.0, 0.0) {
            return;
        }
        let Some(model) = self.windows.iter().find(|m| m.id == id) else {
            return;
        };
        // 还贴在原地（刚按下、只是抖了一下）不算：避免从最大化状态往下拖时
        // 指针擦过菜单栏就闪一块全屏预览。
        if (model.x - drag.origin.0).abs() < 16.0 && (model.y - drag.origin.1).abs() < 16.0 {
            return;
        }
        let screens = crate::surfaces::screens(self);
        let Some(screen) = screens.get(model.output as usize) else {
            return;
        };
        let top = crate::menubar::HEIGHT as f32;
        let (width, height) = (screen.width, screen.height - top);
        self.snap_preview = if py <= top + EDGE {
            Some((0.0, top, width, height))
        } else if px <= EDGE {
            Some((0.0, top, width / 2.0, height))
        } else if px >= screen.width - EDGE {
            Some((width / 2.0, top, width / 2.0, height))
        } else {
            None
        };
    }

    /// 把正在拖的窗口直接放到 (nx, ny)（夹在所在输出的屏内）。
    ///
    /// 绝对坐标路径（`drag_to` 换算出来的目标位置）和原始增量路径
    /// （`DesktopPointerDelta`）最后都落到这里，保证两条路的夹边规则一样。
    fn apply_drag_to(&mut self, nx: f32, ny: f32) {
        let Some(drag) = self.drag else {
            return;
        };
        // 贴边时先浮一块半屏 / 全屏预览，松手才真落位。
        self.update_edge_preview(drag.id);
        let screens = crate::surfaces::screens(self);
        if screens.is_empty() {
            return;
        }

        // 先把「要不要换屏」算出来，再动窗口：这一步要读当前几何。
        let (screen, target) = {
            let Some(model) = self.windows.iter().find(|m| m.id == drag.id) else {
                return;
            };
            let index = (model.output as usize).min(screens.len() - 1);
            let screen = &screens[index];
            // 窗口大部分已经拖出某条边（不是贴边）才换屏：贴边只是夹住，
            // 真拖出去才把窗口交给邻居屏，和 macOS 的跨屏拖动一致。
            let direction = if nx + model.w < 8.0 {
                Some(crate::surfaces::ScreenDir::Left)
            } else if nx > screen.width - 8.0 {
                Some(crate::surfaces::ScreenDir::Right)
            } else if ny + model.h < crate::menubar::HEIGHT {
                Some(crate::surfaces::ScreenDir::Up)
            } else if ny > screen.height - 8.0 {
                Some(crate::surfaces::ScreenDir::Down)
            } else {
                None
            };
            let target = direction
                .and_then(|dir| crate::surfaces::neighbour(&screens, index, dir))
                .map(|target| (target, screen.clone()));
            (screen, target)
        };

        if let Some((target_index, source)) = target {
            let target_screen = &screens[target_index];
            // 目标屏上此刻激活的工作区：窗口搬过去就归它，否则会被
            // `window_visible` 判成「不属于这个桌面」而直接消失。
            let workspace = self
                .niri
                .workspaces
                .iter()
                .find(|workspace| {
                    workspace.active && workspace.output.as_deref() == target_screen.name.as_deref()
                })
                .map(|workspace| workspace.id)
                .unwrap_or(0);

            // 保持整屏空间里的视觉位置：从哪条边出去，就从对面那条边进来。
            let (global_x, global_y) = (source.x + nx, source.y + ny);
            let (local_x, local_y) = (global_x - target_screen.x, global_y - target_screen.y);

            if let Some(model) = self.windows.iter_mut().find(|m| m.id == drag.id) {
                model.output = target_index as u8;
                model.workspace = workspace;
                let max_x = (target_screen.width - model.w).max(0.0);
                let max_y = (target_screen.height - model.h).max(crate::menubar::HEIGHT);
                model.x = local_x.clamp(0.0, max_x);
                model.y = local_y.clamp(crate::menubar::HEIGHT, max_y);
            }
            // 表面换了输出 = 一拆一建，合成器眼里的原点跟着变；`base` 必须
            // 同步成新位置，否则下一次 motion 会把窗口拽回旧屏。
            if let Some(drag) = self.drag.as_mut() {
                if let Some(model) = self.windows.iter().find(|m| m.id == drag.id) {
                    drag.base = (model.x, model.y);
                }
            }
            return;
        }

        // 夹在「整块都在屏内」：窗口是 layer surface，外边那圈投影靠
        // margin 外扩出来，一旦内容越过输出边缘，外扩就会被合成器裁成
        // 负值，而负 padding 会让内容整体偏移（实测：模型 y=338 的
        // 窗口画在 300，点击和画面差 38px）。宁可拖不出屏幕。
        if let Some(model) = self.windows.iter_mut().find(|m| m.id == drag.id) {
            let max_x = (screen.width - model.w).max(0.0);
            let max_y = (screen.height - model.h).max(crate::menubar::HEIGHT);
            model.x = nx.clamp(0.0, max_x);
            model.y = ny.clamp(crate::menubar::HEIGHT, max_y);
        }
    }

    /// 按增量挪正在拖的窗口（相对指针模式直接走这里）。
    fn apply_drag_delta(&mut self, dx: f32, dy: f32) {
        if dx == 0.0 && dy == 0.0 {
            return;
        }
        let Some(drag) = self.drag else {
            return;
        };
        let Some(model) = self.windows.iter().find(|m| m.id == drag.id) else {
            return;
        };
        let (nx, ny) = (model.x + dx, model.y + dy);
        if crate::trace::ptr() {
            eprintln!(
                "[dlt] d=({dx:.1},{dy:.1}) from=({:.1},{:.1}) -> ({nx:.1},{ny:.1})",
                model.x, model.y
            );
        }
        self.apply_drag_to(nx, ny);
    }

    /// Spotlight 的过滤结果。
    ///
    /// 应用名 + 个人目录顶两层里的文件名（最多 6 条文件），view 与键盘导航共用。
    pub fn spotlight_results(&self) -> Vec<crate::spotlight::Hit> {
        crate::spotlight::results(self)
    }

    /// 启动台里能摆出来的全部应用 key（Dock 应用 + 不在 Dock 上的内置应用）。
    ///
    /// 顺序只是「默认布局」用的兜底：真正显示顺序看 `launchpad_layout`。
    fn launchpad_available(&self) -> Vec<&'static str> {
        self.launchpad_available_from(&crate::dock::items())
    }

    /// 同上，但复用调用方已经取到的 Dock 列表：`dock::items()` 要给每项查图标。
    fn launchpad_available_from(&self, dock: &[crate::dock::Item]) -> Vec<&'static str> {
        let mut keys: Vec<&'static str> = dock
            .iter()
            .filter(|item| !matches!(item.key, "launchpad" | "trash" | "folder"))
            .map(|item| item.key)
            .collect();

        // Dock 之外的内置应用。「关于本机」「帮助」不是应用，别塞进来。
        // 暂存架以前只能从菜单/右键打开（连启动台都找不到），现在和别的
        // 内置应用一样有独立入口。
        for key in ["editor", "preview", "calculator", "shelf"] {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }

        // 机器上装的所有 `.desktop` 应用：macOS 的启动台就是「全部应用」，
        // 只列内置的那十几个等于把外部应用藏起来。
        for key in crate::dock::desktop_keys() {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        keys
    }

    /// 清理过的启动台布局：去掉不存在的应用，空了就上默认布局。
    fn launchpad_layout_now(&self, available: &[&'static str]) -> crate::launchpad::Layout {
        let mut layout = self.launchpad_layout.clone();
        layout.sanitize(available);
        if layout.entries.is_empty() {
            layout = crate::launchpad::Layout::default_for(available);
        }
        layout
    }

    /// 启动台键盘挪格：↑↓ 一次一行；←→ 一次一格，走到本页边缘再翻页。
    fn launchpad_move(&mut self, delta: isize) {
        let entries = self.launchpad_entries();
        if entries.is_empty() {
            self.launchpad_focus = None;
            return;
        }
        let pages = crate::launchpad::page_count(entries.len());
        let page = self.launchpad_page.min(pages - 1);
        self.launchpad_page = page;
        let start = page * crate::launchpad::PAGE_SIZE;
        let end = (start + crate::launchpad::PAGE_SIZE).min(entries.len());
        if self.launchpad_focus.is_none() {
            // 第一次按方向键先把焦点落在本页第一个（向上则最后一个）格子上；
            // 再按一次才真正挪格，避免「一按就跳过第一行」。
            self.launchpad_focus = Some(if delta < 0 { end - 1 } else { start });
            return;
        }
        let current = match self.launchpad_focus {
            Some(index) if index >= start && index < end => index,
            _ if delta < 0 => end - 1,
            _ => start,
        };
        let next = (current as isize + delta).clamp(start as isize, end as isize - 1);
        self.launchpad_focus = Some(next as usize);
    }

    /// 启动台左右键：本页内横移；在左右边缘继续按就翻到相邻页。
    fn launchpad_step(&mut self, delta: isize) {
        let entries = self.launchpad_entries();
        if entries.is_empty() {
            self.launchpad_focus = None;
            return;
        }
        let pages = crate::launchpad::page_count(entries.len());
        let page = self.launchpad_page.min(pages - 1);
        self.launchpad_page = page;
        let start = page * crate::launchpad::PAGE_SIZE;
        let end = (start + crate::launchpad::PAGE_SIZE).min(entries.len());

        let Some(current) = self
            .launchpad_focus
            .filter(|index| *index >= start && *index < end)
        else {
            self.launchpad_focus = Some(if delta < 0 { end - 1 } else { start });
            return;
        };

        if delta > 0 && current + 1 >= end && page + 1 < pages {
            self.launchpad_page = page + 1;
            self.launchpad_focus = Some((page + 1) * crate::launchpad::PAGE_SIZE);
            return;
        }
        if delta < 0 && current == start && page > 0 {
            self.launchpad_page = page - 1;
            self.launchpad_focus = Some(start - 1);
            return;
        }
        let next = (current as isize + delta).clamp(start as isize, end as isize - 1);
        self.launchpad_focus = Some(next as usize);
    }

    /// 控制中心内部 Tab/方向键：在 8 个可操作目标间循环。
    fn cc_focus_step(&mut self, delta: isize) {
        let count = crate::control_center::KEYBOARD_TARGETS as isize;
        let base = match self.cc_focus {
            Some(index) => index as isize,
            None if delta < 0 => 0,
            None => count - 1,
        };
        self.cc_focus = Some((base + delta).rem_euclid(count) as usize);
        self.cc_keyboard = true;
    }

    /// 通知中心键盘目标数：免打扰 / 设置 /（有通知时）清除 / 最多五张应用卡。
    fn nc_target_count(&self) -> usize {
        let controls = if self.notifications.is_empty() { 2 } else { 3 };
        controls + crate::notification_center::card_groups(&self.notifications).len()
    }

    fn nc_focus_step(&mut self, delta: isize) {
        let count = self.nc_target_count() as isize;
        let base = match self.nc_focus {
            Some(index) => index as isize,
            None if delta < 0 => 0,
            None => count - 1,
        };
        self.nc_focus = Some((base + delta).rem_euclid(count) as usize);
        self.nc_keyboard = true;
    }

    /// 通知中心回车：免打扰、设置、清除或打开当前应用卡。
    fn nc_accept(&mut self) -> Task<Message> {
        self.nc_keyboard = true;
        let has_clear = !self.notifications.is_empty();
        let cards_start = if has_clear { 3 } else { 2 };
        match self.nc_focus.unwrap_or(0) {
            0 => self.update(Message::ControlCenterToggle(control_center::Toggle::Focus)),
            1 => {
                self.open_settings_pane(crate::apps::settings::Pane::Notifications);
                self.status_menu = None;
                self.cc_open = false;
                self.nc_open = false;
                Task::none()
            }
            2 if has_clear => self.update(Message::ClearNotifications),
            index => {
                let groups = crate::notification_center::card_groups(&self.notifications);
                let Some(group) = groups.get(index.saturating_sub(cards_start)) else {
                    return Task::none();
                };
                if let Some(notification) = group.last().copied() {
                    self.update(Message::NotifyPress(notification))
                } else {
                    Task::none()
                }
            }
        }
    }

    /// 当前展开列表里可键盘选择的行数。
    fn cc_list_len(&self) -> usize {
        match self.cc_expanded {
            Some(control_center::Expand::Wifi) => {
                if self.bridge.network.wifi {
                    self.bridge.network.wifi_networks.len().min(8)
                } else {
                    1
                }
            }
            Some(control_center::Expand::Bluetooth) => {
                if self.bridge.network.bluetooth {
                    self.bridge.network.bluetooth_devices.len().min(8)
                } else {
                    1
                }
            }
            Some(control_center::Expand::Vpn) => self.bridge.network.vpn_connections.len().min(8),
            Some(control_center::Expand::Sound) => self.bridge.audio_devices.sinks.len().min(6),
            None => 0,
        }
    }

    /// 展开列表内的方向键：只在这一组行里循环，不跳回卡片层。
    fn cc_list_step(&mut self, delta: isize) {
        let count = self.cc_list_len();
        if count == 0 {
            self.cc_list_focus = None;
            return;
        }
        let base = self.cc_list_focus.unwrap_or(0) as isize;
        self.cc_list_focus = Some((base + delta).rem_euclid(count as isize) as usize);
        self.cc_keyboard = true;
    }

    /// 展开列表回车：执行当前网络 / 蓝牙设备 / VPN / 输出设备。
    fn cc_list_accept(&mut self) -> Task<Message> {
        let Some(index) = self.cc_list_focus else {
            return Task::none();
        };
        self.cc_keyboard = true;
        match self.cc_expanded {
            Some(control_center::Expand::Wifi) => {
                if !self.bridge.network.wifi {
                    return self.update(Message::ControlCenterToggle(control_center::Toggle::Wifi));
                }
                let mut ordered: Vec<&aqua_bridge::WifiNetwork> =
                    self.bridge.network.wifi_networks.iter().collect();
                ordered.sort_by(|left, right| {
                    right
                        .connected
                        .cmp(&left.connected)
                        .then(right.saved.cmp(&left.saved))
                        .then(right.signal.cmp(&left.signal))
                });
                if let Some(ssid) = ordered.get(index).map(|network| network.ssid.clone()) {
                    self.update(Message::ControlCenterWifi(ssid))
                } else {
                    Task::none()
                }
            }
            Some(control_center::Expand::Bluetooth) => {
                if !self.bridge.network.bluetooth {
                    return self.update(Message::ControlCenterToggle(
                        control_center::Toggle::Bluetooth,
                    ));
                }
                if let Some(mac) = self
                    .bridge
                    .network
                    .bluetooth_devices
                    .get(index)
                    .map(|device| device.mac.clone())
                {
                    self.update(Message::ControlCenterBluetooth(mac))
                } else {
                    Task::none()
                }
            }
            Some(control_center::Expand::Vpn) => {
                if let Some(name) = self.bridge.network.vpn_connections.get(index).cloned() {
                    self.update(Message::ControlCenterVpn(name))
                } else {
                    Task::none()
                }
            }
            Some(control_center::Expand::Sound) => {
                if let Some(name) = self
                    .bridge
                    .audio_devices
                    .sinks
                    .get(index)
                    .map(|sink| sink.name.clone())
                {
                    self.update(Message::ControlCenterOutput(name))
                } else {
                    Task::none()
                }
            }
            None => Task::none(),
        }
    }

    /// 控制中心回车：行体展开、开关切射频、专注/镜像切开关。
    fn cc_accept(&mut self) -> Task<Message> {
        if self.cc_list_focus.is_some() {
            return self.cc_list_accept();
        }
        self.cc_keyboard = true;
        match self.cc_focus.unwrap_or(0) {
            0 => {
                let target = control_center::Expand::Wifi;
                let task = self.update(Message::ControlCenterExpand(Some(target)));
                if self.cc_expanded == Some(target) {
                    self.cc_list_focus = Some(0);
                }
                task
            }
            1 => self.update(Message::ControlCenterToggle(control_center::Toggle::Wifi)),
            2 => {
                let target = control_center::Expand::Bluetooth;
                let task = self.update(Message::ControlCenterExpand(Some(target)));
                if self.cc_expanded == Some(target) {
                    self.cc_list_focus = Some(0);
                }
                task
            }
            3 => self.update(Message::ControlCenterToggle(
                control_center::Toggle::Bluetooth,
            )),
            4 => {
                let target = control_center::Expand::Vpn;
                let task = self.update(Message::ControlCenterExpand(Some(target)));
                if self.cc_expanded == Some(target) {
                    self.cc_list_focus = Some(0);
                }
                task
            }
            5 => self.update(Message::ControlCenterToggle(control_center::Toggle::Focus)),
            6 => self.update(Message::ControlCenterToggle(
                control_center::Toggle::Mirroring,
            )),
            7 => {
                let target = control_center::Expand::Sound;
                let task = self.update(Message::ControlCenterExpand(Some(target)));
                if self.cc_expanded == Some(target) {
                    self.cc_list_focus = Some(0);
                }
                task
            }
            _ => Task::none(),
        }
    }

    /// 启动台回车：应用直接启动，文件夹打开。
    fn launchpad_accept(&mut self) -> Task<Message> {
        let Some(index) = self.launchpad_focus else {
            return Task::none();
        };
        let Some(entry) = self.launchpad_entries().get(index).cloned() else {
            return Task::none();
        };
        match entry {
            crate::launchpad::Entry::App(key) => {
                let Some(pick) = self
                    .launchpad_items()
                    .iter()
                    .position(|item| item.key == key)
                else {
                    return Task::none();
                };
                self.update(Message::LaunchpadPick(pick))
            }
            crate::launchpad::Entry::Folder(_) => self.update(Message::LaunchpadFolderOpen(index)),
        }
    }

    /// 当前布局（已按可用应用清理 / 补全），给视图和拖放共用。
    ///
    /// 搜索结果与「强制退出」是扁平的：前者要跨文件夹找应用，后者只列运行中的，
    /// 两者都不该出现文件夹和分页。
    pub fn launchpad_entries(&self) -> Vec<crate::launchpad::Entry> {
        let dock = crate::dock::items();
        let available = self.launchpad_available_from(&dock);
        let layout = self.launchpad_layout_now(&available);
        self.launchpad_entries_in(&dock, &layout)
    }

    /// 启动台视图一帧要的那两样，一趟算齐（S6）。
    ///
    /// 以前 `view` 先 `launchpad_entries()` 再 `launchpad_items()`：各自走一遍
    /// `dock::items()` + `.desktop` 目录 + 布局克隆 + `sanitize`。启动台开着
    /// 的时候这是每帧成本（拖动时还更多）。
    pub fn launchpad_view_data(&self) -> (Vec<crate::launchpad::Entry>, Vec<crate::dock::Item>) {
        let dock = crate::dock::items();
        let available = self.launchpad_available_from(&dock);
        let layout = self.launchpad_layout_now(&available);
        let entries = self.launchpad_entries_in(&dock, &layout);
        let items = self.launchpad_items_in(&dock, &layout);
        (entries, items)
    }

    fn launchpad_entries_in(
        &self,
        dock: &[crate::dock::Item],
        layout: &crate::launchpad::Layout,
    ) -> Vec<crate::launchpad::Entry> {
        if self.force_quit_open || !self.launchpad_query.trim().is_empty() {
            return self
                .launchpad_items_in(dock, layout)
                .into_iter()
                .map(|item| crate::launchpad::Entry::App(item.key))
                .collect();
        }
        layout.entries.clone()
    }

    /// 启动台里的应用（搜索过滤后，扁平顺序 = 布局顺序）。
    ///
    /// 「强制退出」复用同一块面板，但只列正在运行的：能强退一个没启动的进程没有意义。
    ///
    /// macOS 的启动台铺的是「机器上所有应用」，真机在启动台里搜 `calc` 却是
    /// 「没有匹配的应用」——Spotlight 能找到、启动台找不到，属于明显的功能缺口。
    pub fn launchpad_items(&self) -> Vec<crate::dock::Item> {
        let dock = crate::dock::items();
        let available = self.launchpad_available_from(&dock);
        let layout = self.launchpad_layout_now(&available);
        self.launchpad_items_in(&dock, &layout)
    }

    fn launchpad_items_in(
        &self,
        dock: &[crate::dock::Item],
        layout: &crate::launchpad::Layout,
    ) -> Vec<crate::dock::Item> {
        let query = self.launchpad_query.trim().to_lowercase();
        let mut items = Vec::new();

        for key in layout.apps() {
            // 和 Spotlight 用同一套匹配：中文名、英文名、别名、key 都算
            if !crate::dock::matches_query(key, &query) {
                continue;
            }
            if self.force_quit_open {
                let dock_index = dock.iter().position(|item| item.key == key);
                let running = dock_index.is_some_and(|index| self.dock_running(index))
                    || self.windows.iter().any(|model| model.app == key);
                if !running {
                    continue;
                }
            }
            items.push(crate::dock::item_for(key));
        }

        items
    }

    /// 启动台拖放松手：按指针落点决定排序 / 建文件夹 / 收进文件夹。
    fn launchpad_drop(&mut self, from: usize) {
        let entries = self.launchpad_entries();
        let pages = crate::launchpad::page_count(entries.len());
        let page = self.launchpad_page.min(pages - 1);
        let start = page * crate::launchpad::PAGE_SIZE;
        let visible = entries
            .len()
            .saturating_sub(start)
            .min(crate::launchpad::PAGE_SIZE);
        let Some(hit) = crate::launchpad::cell_at(self.pointer, view_w(), visible) else {
            return;
        };

        let available = self.launchpad_available();
        let mut layout = self.launchpad_layout.clone();
        layout.sanitize(&available);
        if layout.entries.is_empty() {
            layout = crate::launchpad::Layout::default_for(&available);
        }
        if from >= layout.entries.len() {
            return;
        }

        let target = (start + hit.slot).min(layout.entries.len());
        if hit.on_icon && target < layout.entries.len() {
            match (&layout.entries[from], &layout.entries[target]) {
                // 两个应用叠在一起 = 建文件夹
                (crate::launchpad::Entry::App(_), crate::launchpad::Entry::App(_)) => {
                    layout.make_folder(from, target);
                }
                // 拖到文件夹图标上 = 收进去
                (crate::launchpad::Entry::App(_), crate::launchpad::Entry::Folder(_)) => {
                    layout.add_to_folder(from, target);
                }
                _ => layout.move_entry(from, target),
            }
        } else {
            layout.move_entry(from, target);
        }

        if layout.entries != self.launchpad_layout.entries {
            self.launchpad_layout = layout;
            self.launchpad_page = self.launchpad_page.min(
                crate::launchpad::page_count(self.launchpad_layout.entries.len()).saturating_sub(1),
            );
            if let Err(error) = self.launchpad_layout.save() {
                self.notify(
                    crate::i18n::t("启动台布局没有保存", "Launchpad layout wasn't saved"),
                    &error,
                );
            }
        }
    }
}

/// 真实应用是否真的能从 PATH 启动。
///
/// niri 的 `Spawn` 是单向请求：二进制缺失时只会静默失败，Dock 仍点亮运行点，
/// 使用者只看到「没反应」。终端 / ElyOffice / Finder 的「打开方式」在发请求
/// 前先问一句，缺了就直接说清楚。
///
/// 测试和 Windows 预览里没有这些外部程序，一律放行，保持原有命令断言。
pub fn command_available(program: &str) -> bool {
    if cfg!(test) || !cfg!(target_os = "linux") {
        return true;
    }
    std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {program} >/dev/null 2>&1"))
        .status()
        .is_ok_and(|status| status.success())
}

/// 双击后该交给安装器 ustan 的软件包。
///
/// 只认 ustan 后端确实能处理的扩展名（deb/rpm/AppImage/snap/flatpak/exe/msi/jar），
/// 压缩包不在内：zip/tar 仍归归档器，ustan 只在「打开方式」里当候选。
fn is_package_file(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .is_some_and(|ext| {
            matches!(
                ext.as_str(),
                "deb" | "rpm" | "appimage" | "snap" | "flatpak" | "flatpakref" | "exe" | "msi"
                    | "jar"
            )
        })
}

/// 设计画布默认尺寸（16:9 左右的桌面逻辑视口）。真实运行时由
/// `init_viewport` 按屏幕工作区和缩放算出，`--shot` 与测试保持这个基线。
pub const DESIGN_W: f32 = 1512.0;
pub const DESIGN_H: f32 = 860.0;

/// 媒体键三个后端在不在 PATH 里，写进 `--cmd diag`。
///
/// 媒体键（音量/亮度/播放）先交给外壳，外壳不在才落到 `wpctl` / `brightnessctl` /
/// `playerctl`。真机上「按了没反应」时，这一行能直接区分是外壳的问题还是
/// 底层工具根本没装——不用再靠人猜（物理按键只能真机验，
/// 但至少让现场自己说得清）。
pub fn media_backends() -> String {
    fn has(name: &str) -> bool {
        std::env::var_os("PATH")
            .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(name).is_file()))
    }

    format!(
        "wpctl={} playerctl={} brightnessctl={}",
        if has("wpctl") { "yes" } else { "no" },
        if has("playerctl") { "yes" } else { "no" },
        if has("brightnessctl") { "yes" } else { "no" },
    )
}

/// 窗口下沿要给 Dock 留的空间：Dock 55 + 底部 4 + 投影/放大余量。
/// 单用 `dock::height` 会在 Dock 放大或投影外扩时差出二三十像素，窗口正好压住图标。
const WINDOW_BOTTOM_RESERVE: f32 = 96.0;

thread_local! {
    /// 当前逻辑视口（不是物理像素；已经除过系统缩放）。
    ///
    /// 放线程本地而不是进程级原子：`cargo test` 默认并行，一个 resize 用例
    /// 改全局值会把别的用例的几何断言带偏。真实运行时界面只活在一个
    /// 线程上（Windows 事件循环 / Linux 的 layer-shell 主循环），语义不变。
    static VIEW_PX: std::cell::Cell<(u32, u32)> =
        const { std::cell::Cell::new((DESIGN_W as u32, DESIGN_H as u32)) };
    /// `set_viewport` 真的改了尺寸时置位。启动时外壳先按设计基线 1512×860
    /// 建表面，随后才从 niri 读到真实输出；如果只改全局视口不通知表面，
    /// 已经画过一帧的静态壁纸会停在旧尺寸/旧状态（真机首启整屏黑壁纸，
    /// 重启外壳才恢复）。`Shell::update` 在每次批处理末尾取走这个标记，
    /// 补一轮整屏重画。
    static VIEW_DIRTY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// 当前逻辑视口宽（不是物理像素；已经除过系统缩放）
pub fn view_w() -> f32 {
    VIEW_PX.with(|view| view.get().0 as f32)
}

/// 当前逻辑视口高
pub fn view_h() -> f32 {
    VIEW_PX.with(|view| view.get().1 as f32)
}

pub fn set_viewport(width: f32, height: f32) {
    // 下限只挡住「0 或负数」这类不可能的值。以前钳到 960×640，`--size 800x600`
    // 会被悄悄改成 960×640，界面比屏幕还宽；小屏/嵌入式窗口需要按真实尺寸排。
    let (width, height) = (width.clamp(320.0, 7680.0), height.clamp(240.0, 4320.0));
    let next = (width.round() as u32, height.round() as u32);
    let changed = VIEW_PX.with(|view| {
        let old = view.get();
        if old != next {
            view.set(next);
            true
        } else {
            false
        }
    });
    if changed {
        VIEW_DIRTY.with(|dirty| dirty.set(true));
    }
}

/// 取走「视口变过」标记；`Shell::update` 用它补一整帧。
pub fn take_viewport_dirty() -> bool {
    VIEW_DIRTY.with(|dirty| dirty.replace(false))
}

/// `WxH` 或 `W,H`，允许小数
pub fn parse_viewport(text: &str) -> Option<(f32, f32)> {
    let text = text.trim().to_lowercase().replace(',', "x");
    let (w, h) = text.split_once('x')?;
    let (w, h): (f32, f32) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    (w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0).then_some((w, h))
}

/// 启动时确定视口：
/// 1. `--size WxH` / `AQUA_VIEW_SIZE` 明确指定优先；
/// 2. 真实窗口按主屏工作区 ÷ DPI 缩放；
/// 3. `--shot` 和测试保持 1512×860，保证验收图可复现。
pub fn init_viewport(explicit: Option<&str>, detect_screen: bool) {
    if let Some(size) = explicit.and_then(parse_viewport) {
        set_viewport(size.0, size.1);
        return;
    }
    if let Ok(size) = std::env::var("AQUA_VIEW_SIZE") {
        if let Some(size) = parse_viewport(&size) {
            set_viewport(size.0, size.1);
            return;
        }
    }
    if detect_screen {
        if let Some((width, height)) = detect_screen_size() {
            set_viewport(width, height);
        }
    }
}

#[cfg(windows)]
fn detect_screen_size() -> Option<(f32, f32)> {
    use std::process::Command;

    let script = r#"Add-Type -AssemblyName System.Windows.Forms
$b = [System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea
"$($b.Width) $($b.Height)""#;
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let mut parts = text.split_whitespace();
    let width: f32 = parts.next()?.parse().ok()?;
    let height: f32 = parts.next()?.parse().ok()?;
    // System.Windows.Forms 在 DPI 感知的 PowerShell 里返回的就是逻辑工作区，
    // 不再除缩放，避免 125% 屏被缩成 1229×653。
    Some((width, height))
}

#[cfg(not(windows))]
fn detect_screen_size() -> Option<(f32, f32)> {
    use std::process::Command;

    // Wayland 下 first choice：sway 的 `get_outputs -p` 会直接给出当前模式。
    // 没有这一步时外壳会停在设计基线 1512×860，而真实输出是 1600×900，
    // 结果是桌面只铺左上角、右边和下边各留一条灰边，命中测试也跟着偏。
    if let Ok(output) = Command::new("swaymsg")
        .args(["-t", "get_outputs", "-p"])
        .output()
    {
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            if let Some(size) = parse_sway_current_mode(&text) {
                return Some(size);
            }
        }
    }

    // X11 / XWayland 下读 xrandr 的主屏。
    let output = Command::new("xrandr").arg("--current").output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        if let Some(pos) = line.find(" connected primary ") {
            let rest = &line[pos + " connected primary ".len()..];
            let size = rest.split_whitespace().next()?;
            let (w, h) = size.split_once('x')?;
            return Some((w.parse().ok()?, h.parse().ok()?));
        }
    }
    None
}

/// 从 `swaymsg -t get_outputs -p` 的文本里取当前模式。
///
/// 形如：`  Current mode: 1600x900 @ 60.000 Hz`
fn parse_sway_current_mode(text: &str) -> Option<(f32, f32)> {
    for line in text.lines() {
        let Some(rest) = line.trim().strip_prefix("Current mode:") else {
            continue;
        };
        let size = rest.trim().split_whitespace().next()?;
        if let Some((w, h)) = size.split_once('x') {
            let (w, h): (f32, f32) = (w.parse().ok()?, h.parse().ok()?);
            if w >= 960.0 && h >= 640.0 {
                return Some((w, h));
            }
        }
    }
    None
}

/// 窗口设置：无边框。
///
/// 设计画布是 1512×982（Pixso 的桌面画板），本机显示器是 1536×864，
/// 所以这里取 1512×860 让整块画布完整可见；布局本身按画布尺寸写死，
/// 换成 982 高时只是多出壁纸区域。
pub fn window_settings() -> iced::window::Settings {
    iced::window::Settings {
        size: iced::Size::new(view_w(), view_h()),
        decorations: false,
        position: iced::window::Position::Centered,
        ..iced::window::Settings::default()
    }
}

/// 菜单栏时钟格式：12/24 小时跟着设置走
///
/// `pub(crate)`：`shell::dirty_of` 要在 Tick 时比较「这一秒的时钟文本变了没有」，
/// 只有变了才重画菜单栏（S1）。格式本身不贵，一秒算两次可以接受。
pub(crate) fn now_string(settings: &crate::config::Settings) -> String {
    // 中文界面用 macOS 中文版的写法：`12月3日 周三 21:26` / `12月3日 周三 下午9:26`。
    // 英文界面保持 `Wed 3 Dec 9:26 PM` 那种顺序。
    let now = Local::now();
    let english = crate::i18n::english();

    let text = match (english, settings.clock_24h) {
        (true, true) => now.format("%a %b %-d %H:%M").to_string(),
        (true, false) => now.format("%a %b %-d %-I:%M %p").to_string(),
        (false, true) => now.format("%-m月%-d日 %a %H:%M").to_string(),
        (false, false) => now.format("%-m月%-d日 %a %-I:%M %p").to_string(),
    };

    if english {
        return text;
    }

    let mut text = text;
    for (from, to) in [
        ("Mon", "周一"),
        ("Tue", "周二"),
        ("Wed", "周三"),
        ("Thu", "周四"),
        ("Fri", "周五"),
        ("Sat", "周六"),
        ("Sun", "周日"),
        ("AM", "上午"),
        ("PM", "下午"),
    ] {
        text = text.replace(from, to);
    }
    text
}

/// 出图用的「海边日落」：程序生成 720×480，不引入示例照片依赖。
fn demo_sunset(path: &std::path::Path) {
    let (width, height) = (720u32, 480u32);
    let horizon = 300.0f32;
    let sun = (520.0f32, 150.0f32);
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let (mut r, mut g, mut b) = if (y as f32) < horizon {
                let t = (y as f32 / horizon).clamp(0.0, 1.0);
                (
                    246.0 * (1.0 - t) + 224.0 * t,
                    197.0 * (1.0 - t) + 122.0 * t,
                    107.0 * (1.0 - t) + 95.0 * t,
                )
            } else {
                let t = ((y as f32 - horizon) / (height as f32 - horizon)).clamp(0.0, 1.0);
                let wave = ((x as f32 * 0.04 + y as f32 * 0.22).sin() * 4.0) * (1.0 - t);
                (
                    58.0 * (1.0 - t) + 26.0 * t + wave,
                    112.0 * (1.0 - t) + 56.0 * t + wave,
                    142.0 * (1.0 - t) + 86.0 * t + wave,
                )
            };

            // 太阳与柔和边缘
            let dx = x as f32 - sun.0;
            let dy = y as f32 - sun.1;
            let distance = (dx * dx + dy * dy).sqrt();
            if distance < 76.0 {
                let glow = if distance < 58.0 {
                    0.92
                } else {
                    (1.0 - (distance - 58.0) / 18.0).clamp(0.0, 1.0) * 0.92
                };
                r = r * (1.0 - glow) + 255.0 * glow;
                g = g * (1.0 - glow) + 236.0 * glow;
                b = b * (1.0 - glow) + 172.0 * glow;
            }

            // 海面上一道竖直的反光
            if (y as f32) > horizon && (x as f32 - sun.0).abs() < 46.0 {
                let depth = ((y as f32 - horizon) / (height as f32 - horizon)).clamp(0.0, 1.0);
                let reflection = (1.0 - depth) * 42.0;
                r += reflection;
                g += reflection * 0.85;
                b += reflection * 0.55;
            }

            // 底边压暗，给画面一个落点
            if y > height - 26 {
                let shade = (height - y) as f32 / 26.0;
                r *= 0.78 + 0.22 * shade;
                g *= 0.78 + 0.22 * shade;
                b *= 0.78 + 0.22 * shade;
            }

            rgba.extend_from_slice(&[
                r.clamp(0.0, 255.0) as u8,
                g.clamp(0.0, 255.0) as u8,
                b.clamp(0.0, 255.0) as u8,
                255,
            ]);
        }
    }
    let _ = ::image::save_buffer(path, &rgba, width, height, ::image::ColorType::Rgba8);
}

/// 锁屏标记文件：外壳崩溃重启后，用它判断「上次是锁着的」。
///
/// `XDG_RUNTIME_DIR` 是 0700 的 tmpfs，重启即消失；拿不到时退回临时目录。
pub fn lock_marker_path() -> std::path::PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .filter(|dir| dir.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    dir.join("aqua-locked")
}

/// 合盖开关状态：`Some(true)` = 合上了。
///
/// 读 `/proc/acpi/button/lid/*/state`（内核 ACPI 按钮接口）。台式机、VM
/// 没有这个节点，返回 `None`，调用方就不要做合盖判断。
/// 每次只读一个几十字节的文件，一秒一次可以接受。
pub fn read_lid_closed() -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        let dir = std::fs::read_dir("/proc/acpi/button/lid").ok()?;
        for entry in dir.filter_map(|entry| entry.ok()) {
            let state = entry.path().join("state");
            let Ok(text) = std::fs::read_to_string(state) else {
                continue;
            };
            // 内容形如 `state:      open` / `state:      closed`
            let value = text
                .split_once(':')
                .map(|(_, value)| value.trim())
                .unwrap_or(text.trim());
            return Some(value.eq_ignore_ascii_case("closed"));
        }
        None
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// 设置里的录屏目录（展开 `~`）；空 = 让桥落回 `~/Videos`。
///
/// 做成自由函数而不是 `&self` 方法：设置页的消息处理正借着 `self.windows`，
/// 里面只能碰 `self.settings` 这种单个字段。
fn recording_directory(settings: &crate::config::Settings) -> Option<String> {
    let dir = settings.recording_dir.trim();
    if dir.is_empty() {
        return None;
    }
    Some(
        crate::config::expand_tilde(std::path::Path::new(dir))
            .to_string_lossy()
            .into_owned(),
    )
}

/// 设置里的录屏范围 → 桥的 [`aqua_bridge::RecordScope`]。
///
/// `window` 用当前前台真实窗口，`window:<id>` 用设置页拾到的那一扇；
/// 拿不到几何就报错（**不要**静默退回整屏——那是最典型的假闭环）。
fn record_scope(
    settings: &crate::config::Settings,
    windows: &[aqua_niri::ForeignWindow],
) -> Result<aqua_bridge::RecordScope, String> {
    let value = settings.record_target.trim();

    if let Some(name) = value.strip_prefix("monitor:") {
        if !name.is_empty() {
            return Ok(aqua_bridge::RecordScope::Monitor(name.to_string()));
        }
    }

    if value == "window" || value.starts_with("window:") {
        let wanted = value
            .strip_prefix("window:")
            .and_then(|raw| raw.trim().parse::<u64>().ok());
        let window = match wanted {
            Some(id) => windows
                .iter()
                .find(|window| window.id == id)
                .ok_or_else(|| format!("窗口 #{id} 已经不在了，重新选一扇")),
            None => windows
                .iter()
                .find(|window| window.focused)
                .ok_or_else(|| "现在没有前台真实窗口；先点一扇，或改用整屏".to_string()),
        }?;

        let rect = crate::foreign::window_rect(window)
            .ok_or_else(|| format!("窗口 #{} 还没有上屏几何，换一扇或改用整屏", window.id))?;
        if rect.width < 1.0 || rect.height < 1.0 {
            return Err(format!("窗口 #{} 的尺寸是 0，没法录", window.id));
        }
        return Ok(aqua_bridge::RecordScope::Window {
            id: window.id,
            x: rect.x.round() as i32,
            y: rect.y.round() as i32,
            width: rect.width.round() as i32,
            height: rect.height.round() as i32,
        });
    }

    Ok(aqua_bridge::RecordScope::Screen)
}

/// 设置里的音频选择 → 桥的 [`aqua_bridge::RecordAudioChoice`]。
fn record_audio_choice(
    settings: &crate::config::Settings,
) -> Option<aqua_bridge::RecordAudioChoice> {
    match settings.record_audio.as_str() {
        "none" => Some(aqua_bridge::RecordAudioChoice::None),
        "desktop" => Some(aqua_bridge::RecordAudioChoice::Desktop),
        "mic" => Some(aqua_bridge::RecordAudioChoice::Microphone),
        "both" => Some(aqua_bridge::RecordAudioChoice::Both),
        "device" => {
            let id = settings.record_audio_device.trim();
            (!id.is_empty()).then(|| aqua_bridge::RecordAudioChoice::Device(id.to_string()))
        }
        _ => None,
    }
}

/// `file://` 链接：只保留 URI 里可以直接出现的字符，其余按字节转义。
///
/// 共享菜单要把本地路径发给别的应用 / 邮件，`/Users/a/My File.txt` 里的空格
/// 不转义会被 `mailto:` 的查询串截断。
fn file_uri(path: &std::path::Path) -> String {
    let mut out = String::from("file://");
    for byte in path.to_string_lossy().bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod record_tests {
    use super::*;

    fn window(id: u64, focused: bool, tile_pos: Option<(f64, f64)>) -> aqua_niri::ForeignWindow {
        aqua_niri::ForeignWindow {
            id,
            title: format!("window {id}"),
            app_id: "foot".into(),
            pid: None,
            focused,
            workspace_id: Some(1),
            minimized: false,
            urgent: false,
            floating: true,
            layout: aqua_niri::WindowLayout {
                tile_pos,
                offset: (0.0, 0.0),
                size: (800, 600),
                tile_size: (800.0, 600.0),
            },
        }
    }

    fn settings(target: &str, audio: &str, device: &str) -> crate::config::Settings {
        crate::config::Settings {
            record_target: target.to_string(),
            record_audio: audio.to_string(),
            record_audio_device: device.to_string(),
            ..crate::config::Settings::default()
        }
    }

    #[test]
    fn default_target_is_the_whole_screen() {
        let scope = record_scope(&settings("screen", "desktop", ""), &[]);
        assert_eq!(scope, Ok(aqua_bridge::RecordScope::Screen));
    }

    #[test]
    fn monitor_target_keeps_the_output_name() {
        let scope = record_scope(&settings("monitor:DP-1", "desktop", ""), &[]);
        assert_eq!(scope, Ok(aqua_bridge::RecordScope::Monitor("DP-1".into())));
    }

    #[test]
    fn window_target_uses_the_focused_window_rect() {
        let windows = [
            window(1, false, Some((0.0, 0.0))),
            window(2, true, Some((120.4, 60.6))),
        ];
        let scope = record_scope(&settings("window", "desktop", ""), &windows);
        assert_eq!(
            scope,
            Ok(aqua_bridge::RecordScope::Window {
                id: 2,
                x: 120,
                y: 61,
                width: 800,
                height: 600,
            })
        );
    }

    #[test]
    fn picked_window_wins_over_the_focused_one() {
        let windows = [
            window(7, false, Some((10.0, 20.0))),
            window(8, true, Some((0.0, 0.0))),
        ];
        let scope = record_scope(&settings("window:7", "desktop", ""), &windows);
        assert!(matches!(
            scope,
            Ok(aqua_bridge::RecordScope::Window {
                id: 7,
                x: 10,
                y: 20,
                ..
            })
        ));
    }

    /// 选中的窗口关掉了/没有几何时必须报错，不能偷偷录整屏。
    #[test]
    fn missing_window_is_an_error_not_a_silent_fallback() {
        let picked = settings("window:99", "desktop", "");
        assert!(record_scope(&picked, &[]).is_err());

        let no_geometry = [window(3, true, None)];
        let error = record_scope(&settings("window", "desktop", ""), &no_geometry)
            .expect_err("没几何要报错");
        assert!(error.contains("几何"));
    }

    #[test]
    fn audio_choice_maps_every_mode() {
        assert_eq!(
            record_audio_choice(&settings("screen", "none", "")),
            Some(aqua_bridge::RecordAudioChoice::None)
        );
        assert_eq!(
            record_audio_choice(&settings("screen", "mic", "")),
            Some(aqua_bridge::RecordAudioChoice::Microphone)
        );
        assert_eq!(
            record_audio_choice(&settings("screen", "both", "")),
            Some(aqua_bridge::RecordAudioChoice::Both)
        );
        assert_eq!(
            record_audio_choice(&settings("screen", "device", "alsa_input.usb.mic")),
            Some(aqua_bridge::RecordAudioChoice::Device(
                "alsa_input.usb.mic".into()
            ))
        );
        // 选了「指定设备」但没挑源 = 交回默认。
        assert_eq!(record_audio_choice(&settings("screen", "device", "")), None);
    }
}

#[cfg(test)]
mod media_tests {
    use super::*;

    #[test]
    fn crash_notice_prefers_the_panic_line() {
        let log = "--- 1700000000 ---\nthread 'main' panicked at src/app.rs:1:1:\nboom\nstack backtrace:\n   0: ...\n";
        assert_eq!(
            crash_summary(log),
            "thread 'main' panicked at src/app.rs:1:1:"
        );
        assert_eq!(crash_summary(""), "(日志为空)");
    }

    #[test]
    fn launch_does_not_seed_finder_windows() {
        let app = App::with_settings(
            crate::config::Settings::default(),
            false,
            false,
            false,
            false,
        );
        assert!(app.windows.is_empty(), "真机启动应落在空桌面");
        assert_eq!(app.focused, u64::MAX, "没有内置窗口时不应指向不存在的 id");
    }

    #[test]
    fn minimized_flag_wins_even_before_workspace_event() {
        let mut app = App::new(false, false, false);
        app.niri.windows = vec![aqua_niri::ForeignWindow {
            id: 42,
            title: "foot".into(),
            app_id: "foot".into(),
            pid: Some(7),
            focused: false,
            workspace_id: None,
            minimized: true,
            urgent: false,
            floating: true,
            layout: Default::default(),
        }];

        assert!(app.real_window_minimized(&app.niri.windows[0]));
        assert_eq!(app.real_window_for("terminal"), Some(42));
    }

    #[test]
    fn notify_puts_the_message_on_top() {
        let mut app = App::new(false, false, false);
        let before = app.notifications.len();

        app.notify("设置没有保存", "磁盘只读");

        assert_eq!(app.notifications.len(), before + 1);
        assert_eq!(app.notifications[0].title, "设置没有保存");
        assert_eq!(app.notifications[0].body, "磁盘只读");
        assert_eq!(
            app.notifications[0].live, None,
            "外壳自己造的通知不归服务层管"
        );
        assert_eq!(app.notifications[0].app, Some("settings"));
    }

    #[test]
    fn bridge_notifications_merge_into_local_history() {
        let mut app = App::new(false, false, false);
        let model = |title: &str, body: &str| notification::Model {
            live: Some(1),
            app_name: "Aqua".to_string(),
            title: title.to_string(),
            body: body.to_string(),
            time: "now".to_string(),
            icon: "custom".to_string(),
            icon_path: None,
            app: None,
            actions: Vec::new(),
            age_secs: 0,
            timeout_secs: 0,
        };
        app.notifications = vec![model("旧通知", "保留")];

        // 服务层每次轮询都会重发当前通知；同一条不能越并越多。
        app.merge_notifications(vec![model("当前", "新的"), model("旧通知", "保留")]);
        assert_eq!(app.notifications.len(), 2);
        assert_eq!(app.notifications[0].title, "当前");
        assert_eq!(app.notifications[1].title, "旧通知");
    }

    #[test]
    fn mute_is_local_immediately_and_sets_osd() {
        let mut app = App::new(false, false, false);
        let _ = app.update(Message::VolumeChanged(0.5));
        assert!(app.osd.is_some(), "拖音量要弹 OSD");

        let _ = app.update(Message::ToggleMute);
        assert!(app.bridge.audio.muted);
        assert!(app.cc.muted);
        let osd = app.osd.as_ref().expect("静音也要弹 OSD");
        assert_eq!(osd.kind, crate::osd::Kind::Volume);
        assert!(osd.muted);
    }

    #[test]
    fn fullscreen_fills_the_view_and_restores() {
        let mut app = App::new(false, false, false);
        app.focused = 1;
        let before = app
            .windows
            .iter()
            .find(|model| model.id == 1)
            .map(|model| (model.x, model.y, model.w, model.h))
            .expect("seed 里有一扇 Finder");

        app.toggle_fullscreen();
        let full = app.windows.iter().find(|model| model.id == 1).unwrap();
        assert!(full.fullscreen);
        assert_eq!((full.x, full.y), (0.0, 0.0));
        assert_eq!((full.w, full.h), (view_w(), view_h()));

        app.toggle_fullscreen();
        let back = app.windows.iter().find(|model| model.id == 1).unwrap();
        assert!(!back.fullscreen);
        assert_eq!((back.x, back.y, back.w, back.h), before);
    }

    #[test]
    fn notification_action_dismisses_the_card() {
        let mut app = App::new(false, false, false);
        app.notifications = vec![notification::Model {
            live: Some(7),
            app_name: "Aqua".to_string(),
            title: "Download".to_string(),
            body: "done".to_string(),
            time: "now".to_string(),
            icon: "custom".to_string(),
            icon_path: None,
            app: None,
            actions: vec![("open".to_string(), "Open".to_string())],
            age_secs: 0,
            timeout_secs: 0,
        }];
        let _ = app.update(Message::NotificationAction(7, "open".to_string()));
        assert!(app.notifications.is_empty());
    }

    /// 剪贴板改成虚拟列表后，滚动偏移只由 `on_scroll` 写，换搜索词要归零。
    #[test]
    fn the_clipboard_scroll_offset_follows_scrolling_and_resets_on_a_new_query() {
        let mut app = App::new(false, false, false);
        app.clipboard_open = true;
        app.clipboard_scroll = 500.0;

        let _ = app.update(Message::ClipboardQuery("src".to_string()));
        assert_eq!(app.clipboard_scroll, 0.0, "新列表从头顶看起");

        let _ = app.update(Message::ClipboardScrolled(132.0));
        assert_eq!(app.clipboard_scroll, 132.0);
        // 合成器偶尔会给负数（橡皮筋），夹到 0 才不会算出反向窗口
        let _ = app.update(Message::ClipboardScrolled(-8.0));
        assert_eq!(app.clipboard_scroll, 0.0);
    }
}

#[cfg(test)]
mod viewport_tests {
    use super::*;

    #[test]
    fn sway_current_mode_drives_the_viewport() {
        let text = "\
Output Virtual-1 'Unknown' (focused)
  Current mode: 1600x900 @ 60.000 Hz
  Position: 0,0
  Scale factor: 1.00
";
        assert_eq!(parse_sway_current_mode(text), Some((1600.0, 900.0)));
    }

    #[test]
    fn sway_output_without_a_mode_is_ignored() {
        let text = "Output HEADLESS-1 'headless'\n  Current mode: 800x600\n";
        assert_eq!(parse_sway_current_mode(text), None);
    }

    #[test]
    fn small_and_fractional_viewports_are_accepted() {
        assert_eq!(parse_viewport("800x600"), Some((800.0, 600.0)));
        assert_eq!(parse_viewport("1280.5, 720.25"), Some((1280.5, 720.25)));
        assert_eq!(parse_viewport("0x600"), None);
        assert_eq!(parse_viewport("800x-1"), None);
        assert_eq!(parse_viewport("abc"), None);
    }
}

#[cfg(test)]
mod niri_command_tests {
    use super::*;

    /// 睡眠要真的把显示器关掉，不是只画一个黑屏。
    #[test]
    fn sleep_turns_the_monitors_off() {
        let mut app = App::new(false, false, false);
        let (tx, rx) = std::sync::mpsc::channel();
        app.set_niri_commands(tx);

        let _ = app.perform(menu::Command::Sleep);

        assert_eq!(
            rx.try_recv().ok(),
            Some(aqua_niri::Command::PowerOffMonitors)
        );
        assert_eq!(app.session, Session::Sleeping);
    }

    /// 不在 niri 会话里（Windows）：动作照旧，只是没有命令可发。
    #[test]
    fn outside_niri_the_actions_still_work() {
        let mut app = App::new(false, false, false);
        let _ = app.perform(menu::Command::Sleep);
        assert_eq!(app.session, Session::Sleeping);
    }

    /// 第 3 节：没设锁屏密码时不能画一个按回车就过的假锁屏。
    #[test]
    fn lock_is_refused_without_a_password() {
        let mut app = App::new(false, false, false);
        app.settings.account.lock_password = false;
        app.lock();
        assert_ne!(app.session, Session::Locked, "没有密码时不进锁屏页");

        app.settings.account.lock_password = true;
        app.lock();
        assert_eq!(app.session, Session::Locked, "设过密码后照常锁屏");
    }

    /// 27.2：睡眠前必须先锁屏；唤醒只回到锁屏页，绝不直接回桌面。
    #[test]
    fn sleep_locks_first_and_wakes_to_the_lock_screen() {
        let mut app = App::new(false, false, false);
        let (tx, _rx) = std::sync::mpsc::channel();
        app.set_bridge_commands(tx);
        assert!(app.lock_auth_available(), "有桥才能走 PAM");

        let _ = app.perform(menu::Command::Sleep);
        assert_eq!(app.session, Session::Sleeping);
        assert_eq!(app.power_prev, Session::Locked, "睡前状态必须记成锁屏");

        // 点一下只是「唤醒」，恢复到睡前状态
        let _ = app.update(Message::SessionClick);
        assert_eq!(app.session, Session::Locked, "唤醒后必须停在锁屏页");
    }

    /// 关掉「睡眠后要求密码」时才允许直接回桌面（用户明确选择）。
    #[test]
    fn sleep_without_password_requirement_returns_to_desktop() {
        let mut app = App::new(false, false, false);
        let (tx, _rx) = std::sync::mpsc::channel();
        app.set_bridge_commands(tx);
        app.settings.require_password_after_sleep = false;

        let _ = app.perform(menu::Command::Sleep);
        assert_eq!(app.session, Session::Sleeping);
        assert_eq!(app.power_prev, Session::Awake);

        let _ = app.update(Message::SessionClick);
        assert_eq!(app.session, Session::Awake);
    }

    /// 27.4：连续输错要递增退避，第 10 次进入 5 分钟冷却。
    #[test]
    fn wrong_password_escalates_and_then_cools_down() {
        let mut app = App::new(false, false, false);
        for _ in 0..2 {
            let _ = app.update(Message::SessionAuth(false));
        }
        assert_eq!(app.lock_failures, 2);
        assert_eq!(app.lock_wait_seconds(), 0, "前两次不惩罚");

        for _ in 0..8 {
            let _ = app.update(Message::SessionAuth(false));
        }
        assert_eq!(app.lock_failures, 10);
        assert!(
            app.lock_wait_seconds() >= 295,
            "第 10 次应当进入 5 分钟冷却，实际 {}s",
            app.lock_wait_seconds()
        );
    }

    /// 冷却期间点「解锁」不发 PAM，避免无限重试。
    #[test]
    fn lock_submit_is_ignored_during_cooldown() {
        let mut app = App::new(false, false, false);
        let (tx, rx) = std::sync::mpsc::channel();
        app.set_bridge_commands(tx);
        for _ in 0..10 {
            let _ = app.update(Message::SessionAuth(false));
        }
        while rx.try_recv().is_ok() {}

        app.lock_password = "hunter2".to_string();
        let _ = app.update(Message::LockSubmit);
        assert!(rx.try_recv().is_err(), "冷却中不应发出 Unlock 命令");
        assert!(!app.lock_busy);
    }

    /// 解锁成功要把失败计数清零。
    #[test]
    fn successful_unlock_resets_the_failure_counter() {
        let mut app = App::new(false, false, false);
        let (tx, _rx) = std::sync::mpsc::channel();
        app.set_bridge_commands(tx);
        let _ = app.update(Message::SessionAuth(false));
        assert_eq!(app.lock_failures, 1);
        let _ = app.update(Message::SessionAuth(true));
        assert_eq!(app.session, Session::Awake);
        assert_eq!(app.lock_failures, 0);
        assert!(app.lock_retry_at.is_none());
    }

    fn cast(target: &str, dynamic: bool) -> aqua_niri::proto::Cast {
        aqua_niri::proto::Cast {
            stream_id: 1,
            session_id: 9,
            kind: "pipe_wire".to_string(),
            target: target.to_string(),
            active: true,
            dynamic,
        }
    }

    /// niri 没有 pause/resume，暂停 = 清空动态目标；恢复要记得原来的目标。
    #[test]
    fn pausing_a_dynamic_cast_clears_the_target_and_resume_restores_it() {
        let mut app = App::new(false, false, false);
        let (tx, rx) = std::sync::mpsc::channel();
        app.set_niri_commands(tx);
        app.niri.casts = vec![cast("窗口 #3", true)];
        assert!(!app.sharing_paused());

        let _ = app.perform(menu::Command::PauseSharing);
        assert_eq!(
            rx.try_recv().ok(),
            Some(aqua_niri::Command::ClearDynamicCastTarget)
        );
        assert_eq!(
            app.share_target,
            Some(aqua_niri::ShareTarget::Window(3)),
            "清空之前要把目标记下来"
        );

        // niri 的快照随后变成「未指定」——这时才算暂停
        app.niri.casts = vec![cast("未指定", true)];
        assert!(app.sharing_paused());

        let _ = app.perform(menu::Command::ResumeSharing);
        assert_eq!(
            rx.try_recv().ok(),
            Some(aqua_niri::Command::SetDynamicCastWindow(3))
        );
        assert_eq!(app.share_target, Some(aqua_niri::ShareTarget::Window(3)));
    }

    /// 外部应用发起的 Cast 不是动态目标：不能假装暂停，要把话说清楚。
    #[test]
    fn pausing_a_non_dynamic_cast_explains_why_it_cannot() {
        let mut app = App::new(false, false, false);
        app.niri.casts = vec![cast("输出 Virtual-1", false)];
        let before = app.notifications.len();

        let _ = app.perform(menu::Command::PauseSharing);

        assert_eq!(app.share_target, None);
        assert_eq!(
            app.notifications.len(),
            before + 1,
            "应当给出一条「这一路不能暂停」的提示"
        );
    }
}

#[cfg(test)]
mod clipboard_tests {
    use super::*;

    fn entry(id: &str) -> aqua_bridge::ClipboardEntry {
        aqua_bridge::ClipboardEntry {
            id: id.to_string(),
            preview: id.to_string(),
            is_image: false,
            image_path: None,
            pinned: false,
        }
    }

    /// ↑↓ 在历史条数内夹紧，空历史也不越界。
    #[test]
    fn arrow_keys_clamp_within_history() {
        let mut app = App::new(false, false, false);
        assert_eq!(app.clipboard_index, 0);
        let _ = app.update(Message::ClipboardMove(-1));
        assert_eq!(app.clipboard_index, 0, "空历史不越界");

        app.bridge.clipboard = vec![entry("a"), entry("b"), entry("c")];
        app.clipboard_index = 0;
        let _ = app.update(Message::ClipboardMove(1));
        assert_eq!(app.clipboard_index, 1);
        let _ = app.update(Message::ClipboardMove(1));
        let _ = app.update(Message::ClipboardMove(1));
        assert_eq!(app.clipboard_index, 2, "到底停住");
        let _ = app.update(Message::ClipboardMove(-1));
        assert_eq!(app.clipboard_index, 1);
    }
}

#[cfg(test)]
mod tray_menu_tests {
    use super::*;

    fn entry(id: i32, label: &str, checked: Option<bool>) -> aqua_bridge::TrayMenuItem {
        aqua_bridge::TrayMenuItem {
            id,
            label: label.to_string(),
            enabled: true,
            separator: false,
            checked,
            icon_name: None,
            shortcut: None,
            children: Vec::new(),
        }
    }

    /// dbusmenu 的 checkmark/radio 必须落到壳层菜单的勾上；普通项也走
    /// `TrayAction`，勾位固定，不会因为未勾而左移。
    #[test]
    fn checked_tray_items_render_a_check_glyph() {
        let items = tray_menu_items(
            0,
            &[
                entry(1, "Show", Some(true)),
                entry(2, "Hide", Some(false)),
                entry(3, "Quit", None),
            ],
        );

        assert!(matches!(
            items[0],
            menu::Item::TrayAction {
                checked: Some(true),
                ..
            }
        ));
        assert!(matches!(
            items[1],
            menu::Item::TrayAction {
                checked: Some(false),
                ..
            }
        ));
        assert!(matches!(
            items[2],
            menu::Item::TrayAction { checked: None, .. }
        ));
    }

    /// 快捷键是运行时字符串，必须原样到菜单层（不能用静态表吞掉）。
    #[test]
    fn tray_shortcuts_survive_the_projection() {
        let mut with_shortcut = entry(1, "Save", None);
        with_shortcut.shortcut = Some("Ctrl+S".to_string());
        let items = tray_menu_items(0, &[with_shortcut]);
        assert!(matches!(
            &items[0],
            menu::Item::TrayAction {
                shortcut: Some(shortcut),
                ..
            } if shortcut == "Ctrl+S"
        ));
    }
}

#[cfg(test)]
mod caffeine_tests {
    use super::*;

    /// 防休眠开着时，空闲梯子一步都不许走；已经压暗的纱要立刻撤掉。
    #[test]
    fn caffeine_keeps_the_idle_ladder_awake() {
        let mut app = App::new(false, false, false);
        app.caffeine = true;
        app.dim = true;
        app.idle_stage = crate::session::IdleStage::Dim;
        app.idle_seconds = 10_000;

        app.tick_idle();

        assert_eq!(app.idle_stage, crate::session::IdleStage::Awake);
        assert!(!app.dim);
        assert_eq!(app.idle_seconds, 0);
    }

    /// 关掉之后梯子恢复：5 分钟应当已经压暗（默认 240/600/1800）。
    #[test]
    fn without_caffeine_the_ladder_still_runs() {
        let mut app = App::new(false, false, false);
        app.caffeine = false;
        app.idle_seconds = 300;

        app.tick_idle();

        assert_eq!(app.idle_stage, crate::session::IdleStage::Dim);
        assert!(app.dim);
        assert_eq!(app.session, Session::Awake);
    }

    /// 外部客户端声明「别按空闲算」（播放器看视频 / `systemd-inhibit --what=idle`）：
    /// 和手动防休眠一样，梯子一步都不走，已经压暗的纱要撤掉。
    #[test]
    fn external_idle_inhibitor_keeps_the_ladder_awake() {
        let mut app = App::new(false, false, false);
        app.bridge.inhibitors = aqua_bridge::IdleInhibitors {
            idle: true,
            sleep: false,
        };
        app.dim = true;
        app.idle_stage = crate::session::IdleStage::Dim;
        app.idle_seconds = 10_000;

        app.tick_idle();

        assert_eq!(app.idle_stage, crate::session::IdleStage::Awake);
        assert!(!app.dim);
        assert_eq!(app.idle_seconds, 0);
    }

    /// 只拦睡眠的抑制剂：压暗照常，但不许把机器睡过去。
    /// 这里把自动锁屏关掉，单独验「睡眠被拦时最多停在压暗」。
    #[test]
    fn external_sleep_inhibitor_stops_at_dim() {
        let mut app = App::new(false, false, false);
        app.settings.idle_lock = 0;
        app.idle = crate::session::IdleLadder::from_seconds(
            app.settings.idle_dim,
            0,
            app.settings.idle_suspend,
        );
        app.bridge.inhibitors = aqua_bridge::IdleInhibitors {
            idle: false,
            sleep: true,
        };
        app.idle_seconds = 719;

        app.tick_idle();
        assert_eq!(app.idle_stage, crate::session::IdleStage::Dim);
        assert!(app.dim);

        // 继续等过 sleep 阈值：档位钳在 Dim，不会进 Sleeping
        app.idle_seconds = 1799;
        app.tick_idle();

        assert_eq!(app.idle_stage, crate::session::IdleStage::Dim);
        assert_ne!(app.session, Session::Sleeping);
    }

    /// 自动锁屏恢复：默认 600 秒到点必须进锁屏，不是只压暗。
    #[test]
    fn auto_lock_reaches_the_lock_screen() {
        let mut app = App::new(false, false, false);
        app.idle_seconds = 599;

        app.tick_idle();

        assert_eq!(app.idle_stage, crate::session::IdleStage::Lock);
        assert_eq!(app.session, Session::Locked);
        assert!(!app.dim);
    }

    /// 点菜单里的「共享 / 打开方式」：父菜单留着，二级面板贴在右边。
    ///
    /// 以前 `Item::Submenu` 的 `command()` 是 `None`，点下去什么都不会发生，
    /// 用户看到的就是「共享下面没有东西」。这里把「弹二级面板」这条路径钉住。
    #[test]
    fn submenu_item_opens_a_flyout_and_keeps_the_parent_menu() {
        let mut app = App::new(false, false, false);
        app.menus = vec![menu::Menu {
            title: "T".into(),
            items: vec![
                menu::Item::action("A", None, menu::Command::OpenShelf),
                menu::Item::submenu(
                    "共享",
                    vec![menu::Item::action("共享窗口", None, menu::Command::OpenShelf)],
                ),
            ],
        }];
        app.open_menu = Some(0);

        let _ = app.activate_menu_item(1);

        assert_eq!(app.open_menu, Some(0), "父菜单不能被收掉");
        let submenu = app.submenu.as_ref().expect("应弹出二级面板");
        assert_eq!(submenu.title, "共享");
        assert_eq!(submenu.items.len(), 1);
        assert!(submenu.x >= 8.0);
        assert!(submenu.x + menu::PANEL_WIDTH <= view_w(), "面板不能戳出屏幕");
        assert!(submenu.y >= crate::menubar::HEIGHT);

        // 点父菜单里的普通项：二级面板要跟着父菜单一起收。
        let _ = app.activate_menu_item(0);
        assert!(app.submenu.is_none());
        assert!(app.open_menu.is_none());
    }
}

#[cfg(test)]
mod language_tests {
    use super::*;

    /// 切语言不能只改全局量：菜单、时钟、Finder 里缓存的「种类」都要跟着换。
    #[test]
    fn switching_language_relocalizes_menus_clock_and_finder_labels() {
        crate::i18n::set_lang(crate::i18n::Lang::Zh);
        let mut app = App::new(false, false, false);
        assert!(
            app.menus.iter().any(|menu| menu.title == "文件"),
            "中文基线菜单：{:?}",
            app.menus.iter().map(|menu| &menu.title).collect::<Vec<_>>()
        );

        app.set_language(crate::i18n::Lang::En);

        assert!(
            app.menus.iter().any(|menu| menu.title == "File"),
            "菜单要跟着语言重建：{:?}",
            app.menus.iter().map(|menu| &menu.title).collect::<Vec<_>>()
        );
        assert!(app.menus.iter().all(|menu| menu.title != "文件"));
        assert!(!app.clock.contains('月'), "时钟：{}", app.clock);

        for model in &app.windows {
            if let apps::Content::Finder(finder) = &model.content {
                for entry in &finder.entries {
                    assert!(
                        !entry
                            .kind
                            .chars()
                            .any(|ch| ('\u{4e00}'..='\u{9fff}').contains(&ch)),
                        "Finder 条目种类还是旧语言：{}",
                        entry.kind
                    );
                }
            }
        }

        crate::i18n::set_lang(crate::i18n::Lang::Zh);
    }
}

#[cfg(test)]
mod keyboard_focus_tests {
    use super::*;

    /// ⌃F2 进入菜单栏：←→ 在苹果/应用/五个菜单之间循环，回车开菜单。
    #[test]
    fn menu_bar_focus_wraps_and_opens() {
        let mut app = App::new(false, false, false);
        let _ = app.focus_area(FocusArea::MenuBar);
        assert_eq!(app.focus_area, Some(FocusArea::MenuBar));
        assert_eq!(app.focus_index, 0);

        app.focus_move(1);
        assert_eq!(app.focus_index, 1);
        app.focus_move(-1);
        assert_eq!(app.focus_index, 0);
        // 往左从第一项绕到最后一项，不能停在 0 不动
        app.focus_move(-1);
        assert_eq!(app.focus_index, app.menus.len() - 1);

        let _ = app.focus_accept();
        assert_eq!(app.open_menu, Some(app.menus.len() - 1));
    }

    /// ⌃F3 进入 Dock：←→ 跳过中间分隔符。
    #[test]
    fn dock_focus_skips_the_separator() {
        let mut app = App::new(false, false, false);
        let _ = app.focus_area(FocusArea::Dock);
        let mut seen = std::collections::HashSet::new();

        for _ in 0..crate::dock::items().len() {
            assert!(
                app.focus_index < crate::dock::items().len(),
                "焦点不能落到图标范围外"
            );
            seen.insert(app.focus_index);
            app.focus_move(1);
        }
        assert_eq!(seen.len(), crate::dock::items().len());
    }

    /// ⌃F8 进入状态区：只走画得出来的格子（蓝牙关着时跳过 2）。
    #[test]
    fn status_focus_only_visits_visible_cells() {
        let mut app = App::new(false, false, false);
        let _ = app.focus_area(FocusArea::Status);
        assert_eq!(app.focus_index, 0, "从 Wi-Fi 开始");

        app.focus_move(1);
        assert_eq!(app.focus_index, 1, "音量");
        app.focus_move(1);
        assert!(app.focus_index == 2 || app.focus_index == 3);

        app.focus_move(-1);
        assert_eq!(app.focus_index, 1);
    }

    /// 启动台：方向键先落第一格，再按 7 列挪；不会一按就跳过第一行。
    #[test]
    fn launchpad_focus_moves_by_grid() {
        let mut app = App::new(false, false, false);
        app.launchpad_open = true;
        app.launchpad_page = 0;
        app.launchpad_focus = None;
        assert!(app.launchpad_entries().len() > 1, "测试环境要有应用");

        let _ = app.update(Message::SelectionStep(1));
        assert_eq!(app.launchpad_focus, Some(0), "第一次按键落第一格");
        let _ = app.update(Message::SelectionStep(1));
        assert_eq!(app.launchpad_focus, Some(1), "再按一次向右挪一格");
        let _ = app.update(Message::SelectionMove(1));
        assert_eq!(
            app.launchpad_focus,
            Some(1 + crate::launchpad::COLUMNS),
            "向下挪一行"
        );
    }

    /// 控制中心：Tab/方向键在 8 个目标间循环，回车能展开 Wi-Fi、切开关。
    #[test]
    fn control_center_focus_walks_targets_and_toggles() {
        let mut app = App::new(false, false, false);
        app.cc_open = true;
        app.cc_focus = None;

        let _ = app.update(Message::ControlCenterFocusStep(1));
        assert_eq!(app.cc_focus, Some(0), "第一次 Tab 落 Wi-Fi 行");
        assert!(app.cc_keyboard);

        let _ = app.update(Message::ControlCenterFocusStep(1));
        assert_eq!(app.cc_focus, Some(1), "再 Tab 到 Wi-Fi 开关");

        let before = app.cc.wifi;
        let _ = app.cc_accept();
        assert_ne!(app.cc.wifi, before, "回车切 Wi-Fi 开关");

        app.cc_focus = Some(0);
        let _ = app.cc_accept();
        assert_eq!(
            app.cc_expanded,
            Some(crate::control_center::Expand::Wifi),
            "回车在 Wi-Fi 行体上展开列表"
        );

        app.bridge.network.wifi = true;
        app.bridge.network.wifi_networks = vec![
            aqua_bridge::WifiNetwork {
                ssid: "qingdao-5G".into(),
                signal: 90,
                security: "WPA2".into(),
                ..Default::default()
            },
            aqua_bridge::WifiNetwork {
                ssid: "Aqua-Guest".into(),
                signal: 40,
                security: "WPA2".into(),
                ..Default::default()
            },
        ];
        app.cc_list_focus = Some(0);
        let _ = app.update(Message::SelectionMove(1));
        assert_eq!(app.cc_list_focus, Some(1), "展开列表里方向键选中下一条网络");
        let _ = app.update(Message::Escape);
        assert_eq!(app.cc_list_focus, None, "Esc 先退出展开列表");
        assert!(app.cc_open, "列表退出不应顺手关掉控制中心");

        app.cc_focus = Some(0);
        let _ = app.update(Message::ControlCenterFocusStep(-1));
        assert_eq!(app.cc_focus, Some(7), "Shift+Tab 从第一项绕到声音卡");
    }

    #[test]
    fn notification_center_keyboard_walks_controls_and_cards() {
        let mut app = App::new(false, false, false);
        app.notifications = crate::notification::seed();
        app.nc_open = true;

        let _ = app.update(Message::NotificationFocusStep(1));
        assert_eq!(app.nc_focus, Some(0), "第一次 Tab 落免打扰");
        let _ = app.update(Message::NotificationFocusStep(1));
        assert_eq!(app.nc_focus, Some(1), "再 Tab 到设置齿轮");
        let _ = app.update(Message::NotificationFocusStep(1));
        assert_eq!(app.nc_focus, Some(2), "有通知时第三站是清除");
        let _ = app.update(Message::NotificationFocusStep(1));
        assert_eq!(app.nc_focus, Some(3), "清除之后是第一张应用卡");
        assert_eq!(app.nc_target_count(), 5, "三控制项 + 两张应用卡");

        let _ = app.update(Message::NotificationFocusStep(-1));
        assert_eq!(app.nc_focus, Some(2), "Shift+Tab 回到清除");

        app.nc_focus = Some(0);
        let before = app.cc.focus;
        let _ = app.nc_accept();
        assert_ne!(app.cc.focus, before, "回车在免打扰上切专注状态");

        app.nc_focus = Some(2);
        let _ = app.nc_accept();
        assert!(app.notifications.is_empty(), "回车在清除上清空通知");
        assert_eq!(app.nc_target_count(), 2, "清空后只剩免打扰与设置");
    }

    #[test]
    fn tab_cycles_menu_status_dock_and_window() {
        let mut app = App::new(false, false, false);
        app.focus_area = None;

        app.focus_cycle(false);
        assert_eq!(app.focus_area, Some(FocusArea::MenuBar), "第一站菜单栏");
        app.focus_cycle(false);
        assert_eq!(app.focus_area, Some(FocusArea::Status), "第二站状态区");
        app.focus_cycle(false);
        assert_eq!(app.focus_area, Some(FocusArea::Dock), "第三站 Dock");
        app.focus_cycle(false);
        assert_eq!(app.focus_area, None, "第四站交回窗口");

        app.focus_cycle(true);
        assert_eq!(
            app.focus_area,
            Some(FocusArea::Dock),
            "Shift+Tab 反向回 Dock"
        );
        app.focus_cycle(true);
        assert_eq!(app.focus_area, Some(FocusArea::Status));
        app.focus_cycle(true);
        assert_eq!(app.focus_area, Some(FocusArea::MenuBar));
        app.focus_cycle(true);
        assert_eq!(app.focus_area, None);
    }

    #[test]
    fn tab_enters_spotlight_results_and_launchpad_grid() {
        let mut app = App::new(false, false, false);
        app.spotlight_open = true;
        app.focus_area = None;
        app.spot_keyboard = false;
        app.focus_cycle(false);
        assert!(app.spot_keyboard, "Spotlight 开着时第一次 Tab 落结果列表");

        let mut app = App::new(false, false, false);
        app.launchpad_open = true;
        app.focus_area = None;
        app.launchpad_focus = None;
        app.focus_cycle(false);
        assert_eq!(app.launchpad_focus, Some(0), "启动台第一次 Tab 落第一格");
    }

    #[test]
    fn green_light_fullscreen_targets_its_window_and_alt_zooms() {
        let mut app = App::new(false, false, false);
        let id = app.windows.first().expect("至少有一扇窗").id;

        app.pick_alt = false;
        let _ = app.update(Message::WindowAction(id, crate::window::Action::Fullscreen));
        assert!(
            app.windows
                .iter()
                .find(|model| model.id == id)
                .unwrap()
                .fullscreen,
            "绿灯单击进全屏"
        );

        let _ = app.update(Message::WindowAction(id, crate::window::Action::Fullscreen));
        assert!(
            !app.windows
                .iter()
                .find(|model| model.id == id)
                .unwrap()
                .fullscreen,
            "再点绿灯退出全屏"
        );

        app.pick_alt = true;
        let _ = app.update(Message::WindowAction(id, crate::window::Action::Fullscreen));
        let model = app.windows.iter().find(|model| model.id == id).unwrap();
        assert!(model.zoomed && !model.fullscreen, "⌥ 单击绿灯只缩放");
    }

    #[test]
    fn settings_search_hit_switches_pane_and_highlights_row() {
        let mut app = App::new(false, false, false);
        app.activate_app("settings");
        let id = app
            .windows
            .iter()
            .rev()
            .find(|model| model.app == "settings")
            .expect("设置窗口")
            .id;

        let task = app.settings_event(
            id,
            settings::Msg::SelectPaneHit(settings::Pane::Accessibility, "降低透明度".to_string()),
        );
        drop(task);
        // SelectPaneHit 只是排队，真正切页要靠再派一次消息；这里直接确认
        // 高亮挂起值，再由 SelectPane 在下一轮落成。
        assert_eq!(
            app.settings_pending_highlight.as_deref(),
            Some("降低透明度")
        );

        let _ = app.settings_event(id, settings::Msg::SelectPane(settings::Pane::Accessibility));
        assert_eq!(
            app.settings_highlight.as_deref(),
            Some("降低透明度"),
            "切页完成后高亮落到对应行"
        );
        let model = match &app
            .windows
            .iter()
            .find(|model| model.id == id)
            .unwrap()
            .content
        {
            apps::Content::Settings(model) => model,
            _ => panic!("设置窗口内容"),
        };
        assert_eq!(model.pane, settings::Pane::Accessibility);
        assert!(
            model.search.is_empty(),
            "点结果后清空搜索，避免侧栏继续只剩命中页"
        );
    }

    /// Esc 先收菜单，再退出菜单栏焦点；Dock/状态区一次退干净。
    #[test]
    fn escape_unwinds_focus_before_the_rest() {
        let mut app = App::new(false, false, false);
        let _ = app.focus_area(FocusArea::MenuBar);
        let _ = app.focus_accept();
        assert!(app.open_menu.is_some());

        let _ = app.update(Message::Escape);
        assert!(app.open_menu.is_none(), "第一次 Esc 只收菜单");
        assert_eq!(app.focus_area, Some(FocusArea::MenuBar));

        let _ = app.update(Message::Escape);
        assert_eq!(app.focus_area, None, "第二次 Esc 才离开菜单栏");
    }
}

#[cfg(test)]
mod ipc_tests {
    use super::*;

    #[test]
    fn saved_window_geometry_is_restored_for_the_first_window() {
        let mut settings = crate::config::Settings::default();
        settings.geometry.insert(
            "calculator".to_string(),
            (321.0, 222.0, 333.0, 444.0),
        );
        let mut app = App::with_settings(settings, false, false, false, false);
        app.push_window(apps::Kind::Calculator, "calculator", 240.0, 320.0);

        let model = app
            .windows
            .iter()
            .find(|model| model.app == "calculator")
            .expect("计算器窗口");
        assert_eq!((model.x, model.y), (321.0, 222.0));
        assert_eq!((model.w, model.h), (333.0, 444.0));
    }

    /// 控制通道保留 `lock`，但 `logout` 仍随账户入口删除。
    #[test]
    fn ipc_lock_locks_but_logout_is_gone() {
        let mut app = App::new(false, false, false);
        let (tx, _rx) = std::sync::mpsc::channel();
        app.set_bridge_commands(tx);

        let _ = app.update(Message::Ipc("lock".to_string()));
        assert_eq!(app.session, Session::Locked);

        let mut account = App::new(false, false, false);
        let _ = account.update(Message::Ipc("logout".to_string()));
        assert_eq!(account.session, Session::Awake, "退出登录入口必须保持删除");
    }

    /// PAM 的 Auth 回执要真的把锁屏解开，否则会永远停在「解锁中…」。
    #[test]
    fn auth_event_unlocks_the_session() {
        let mut app = App::new(false, false, false);
        app.lock();
        app.lock_busy = true;

        let _ = app.update(Message::Bridge(aqua_bridge::Event::Auth(true)));

        assert_eq!(app.session, Session::Awake);
        assert!(!app.lock_busy);
        assert!(app.lock_password.is_empty());
    }

    /// `dnd on` 要落到服务层（不是只翻外壳那一格）。
    #[test]
    fn ipc_dnd_on_sends_the_bridge_command() {
        let mut app = App::new(false, false, false);
        let (tx, rx) = std::sync::mpsc::channel();
        app.set_bridge_commands(tx);

        let _ = app.update(Message::Ipc("dnd on".to_string()));

        assert!(app.cc.focus);
        assert!(
            rx.try_iter()
                .any(|command| matches!(command, aqua_bridge::Command::SetDnd(true))),
            "专注打开要通知服务层"
        );
    }

    /// 未知命令不能改状态，也不能 panic。
    #[test]
    fn ipc_unknown_command_is_ignored() {
        let mut app = App::new(false, false, false);
        let (tx, _rx) = std::sync::mpsc::channel();
        app.set_bridge_commands(tx);

        let _ = app.update(Message::Ipc("definitely-not-a-command".to_string()));

        assert_eq!(app.session, Session::Awake);
        assert!(!app.cc.focus);
    }

    /// `--cmd state` 要回一串可读状态，脚本能拿它判断外壳活着、锁没锁。
    #[test]
    fn ipc_state_answers_with_a_status_line() {
        let mut app = App::new(false, false, false);
        let (reply, answer) = std::sync::mpsc::channel();
        let _ = app.update(Message::IpcRequest("state".to_string(), reply));
        let answer = answer
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("state 必须有回执");

        assert!(answer.starts_with("ok "), "回执：{answer}");
        assert!(answer.contains("session=awake"), "回执：{answer}");
        assert!(answer.contains("caffeine=false"), "回执：{answer}");
        assert!(answer.contains("windows="), "回执：{answer}");
        assert!(answer.contains("inhibited=none"), "回执：{answer}");
    }

    /// 参数缺失 / 未知命令要明确回 `err`，不能再静默退出 0。
    #[test]
    fn ipc_errors_come_back_as_err() {
        let mut app = App::new(false, false, false);
        for line in ["volume", "brightness", "open", "nope"] {
            let (reply, answer) = std::sync::mpsc::channel();
            let _ = app.update(Message::IpcRequest(line.to_string(), reply));
            let answer = answer
                .recv_timeout(std::time::Duration::from_secs(1))
                .expect("每条命令都要回执");
            assert!(answer.starts_with("err "), "{line} → {answer}");
        }
    }

    /// 从 `config.kdl` 里抠出所有 `--cmd '…'` / `--cmd "…"`。
    ///
    /// 合成器配置和外壳的 IPC 是两份代码，改一边忘另一边不会有编译错误——
    /// 真机上表现就是「按了媒体键没反应」。这个测试把两边钉在一起。
    fn ipc_commands_in_config(kdl: &str) -> Vec<String> {
        let mut out = Vec::new();
        for line in kdl.lines() {
            // 只认真正的绑定行；注释里也会出现 `--cmd` 字样。
            if !line.contains("spawn") || !line.contains("--cmd") {
                continue;
            }
            let mut rest = line;
            while let Some(pos) = rest.find("--cmd") {
                rest = &rest[pos + "--cmd".len()..];
                // `spawn "aqua-shell" "--cmd" "spotlight"` 里紧跟在 `--cmd` 后面的
                // 是它的收尾引号；`spawn-sh "... --cmd 'volume up' ..."` 后面是空白
                // 加开引号。两种都先跳过空白与引号，再读到下一个引号为止。
                let Some(start) = rest
                    .char_indices()
                    .find(|(_, ch)| !ch.is_whitespace() && *ch != '"' && *ch != '\'')
                    .map(|(index, _)| index)
                else {
                    break;
                };
                let tail = &rest[start..];
                let end = tail
                    .find(|ch| ch == '"' || ch == '\'')
                    .unwrap_or(tail.len());
                let command = tail[..end].trim();
                if !command.is_empty() {
                    out.push(command.to_string());
                }
                rest = &tail[end..];
            }
        }
        out
    }

    /// 媒体键 / 亮度键的绑定必须都能被 `handle_ipc` 认出来。
    #[test]
    fn every_command_bound_in_the_compositor_config_is_known_to_ipc() {
        let kdl = include_str!("../../../niri-config/config.kdl");
        let commands = ipc_commands_in_config(kdl);
        assert!(
            commands.len() >= 8,
            "config.kdl 里至少要留着媒体键 / 亮度键那几条，实际：{commands:?}"
        );
        for command in &commands {
            let mut app = App::new(false, false, false);
            let (reply, answer) = std::sync::mpsc::channel();
            let _ = app.update(Message::IpcRequest(command.clone(), reply));
            let answer = answer
                .recv_timeout(std::time::Duration::from_secs(1))
                .expect("每条命令都要回执");
            assert!(
                !answer.starts_with("err 未知命令"),
                "config.kdl 绑定了 `{command}`，但 IPC 不认识：{answer}"
            );
            assert!(
                !answer.starts_with("err "),
                "config.kdl 绑定的 `{command}` 参数不合法：{answer}"
            );
        }

        // 关键路径单独钉一下：媒体键全部走外壳，而不是直连 playerctl。
        for expected in [
            "volume up",
            "volume down",
            "volume mute",
            "mic mute",
            "media play-pause",
            "media prev",
            "media next",
            "media stop",
            "brightness up",
            "brightness down",
        ] {
            assert!(
                commands.iter().any(|command| command == expected),
                "config.kdl 少了 `{expected}`"
            );
        }
    }

    /// 会话入口必须是守护脚本，不是「while :; do aqua-shell; sleep 1; done」。
    ///
    /// 以前外壳一启动就 panic，那条循环会永远 1 秒一次地重启：串口刷满、CPU 白烧，
    /// stderr 也没落到 `/tmp/aqua-shell.log`。`mk-iso.sh` 会装这个脚本，但配置或
    /// 脚本被改回去时这里要直接红。
    #[test]
    fn the_session_entry_is_the_shell_guard_not_a_bare_loop() {
        let kdl = include_str!("../../../niri-config/config.kdl");
        let spawn = kdl
            .lines()
            .find(|line| line.contains("spawn-sh-at-startup"))
            .unwrap_or_default();
        assert!(
            spawn.contains("/usr/local/bin/aqua-session"),
            "spawn 行应当先走会话入口：{spawn}"
        );
        assert!(
            !spawn.contains("while :;"),
            "不该再在 config 里写死重启循环：{spawn}"
        );

        let session = include_str!("../../../tools/aqua-session");
        assert!(
            session.contains("/usr/local/bin/aqua-shell-guard"),
            "会话入口必须 exec 守护脚本"
        );

        let guard = include_str!("../../../tools/aqua-shell-guard");
        assert!(guard.contains("AQUA_SHELL_MAX_RESTARTS"));
        assert!(guard.contains("GIVEUP"), "连续崩要放弃并留一行原因");
        assert!(
            guard.contains("/tmp/aqua-shell.log"),
            "stderr 要落到固定日志"
        );
    }

    /// 再次激活一扇已经开着的内置窗口，要标记重建表面，合成器才会提层。
    #[test]
    fn reactivating_an_existing_window_requests_a_remap() {
        let mut app = App::new(false, false, false);
        app.activate_app("notes");
        let notes = app
            .windows
            .iter()
            .rev()
            .find(|model| model.app == "notes")
            .expect("备忘录窗口")
            .id;
        app.focused = 1;
        app.remap = None;

        app.activate_app("notes");

        assert_eq!(app.focused, notes);
        assert_eq!(app.remap, Some(notes), "已有窗口要重建一次表面才能提层");
    }

    #[test]
    fn elyoffice_builtin_spawns_the_suite_instead_of_a_placeholder_window() {
        let mut app = App::new(false, false, false);
        let (tx, rx) = std::sync::mpsc::channel();
        app.set_niri_commands(tx);

        app.activate_app("elyoffice");

        assert_eq!(
            rx.try_recv().ok(),
            Some(aqua_niri::Command::Spawn {
                command: vec!["elyoffice".into()]
            }),
            "启动台里的 ElyOffice 应该 Spawn 真实套件入口"
        );
        assert!(
            app.windows.iter().all(|model| model.app != "elyoffice"),
            "不应该生成 Generic 占位窗"
        );
    }

    #[test]
    fn terminal_dock_item_spawns_foot_instead_of_a_placeholder_window() {
        let mut app = App::new(false, false, false);
        let (tx, rx) = std::sync::mpsc::channel();
        app.set_niri_commands(tx);

        app.activate_app("terminal");

        assert_eq!(
            rx.try_recv().ok(),
            Some(aqua_niri::Command::Spawn {
                command: vec!["foot".into()]
            }),
            "终端图标应该 Spawn foot，不能开自绘占位窗"
        );
        assert!(
            app.windows.iter().all(|model| model.app != "terminal"),
            "不应该再生成 Generic 占位窗口"
        );
    }

    #[test]
    fn terminal_dock_item_focuses_an_existing_foot_window() {
        let mut app = App::new(false, false, false);
        let (tx, rx) = std::sync::mpsc::channel();
        app.set_niri_commands(tx);
        app.niri.windows.push(aqua_niri::ForeignWindow {
            id: 42,
            title: "foot".into(),
            app_id: "foot".into(),
            pid: None,
            focused: false,
            workspace_id: None,
            minimized: false,
            urgent: false,
            floating: true,
            layout: Default::default(),
        });

        app.activate_app("terminal");

        assert_eq!(
            rx.try_recv().ok(),
            Some(aqua_niri::Command::FocusWindow(42))
        );
        assert!(app.windows.iter().all(|model| model.app != "terminal"));
    }

    fn foot_window(id: u64, focused: bool, minimized: bool) -> aqua_niri::ForeignWindow {
        aqua_niri::ForeignWindow {
            id,
            title: "foot".into(),
            app_id: "foot".into(),
            pid: None,
            focused,
            workspace_id: if minimized { Some(3) } else { Some(1) },
            minimized,
            urgent: false,
            floating: true,
            layout: Default::default(),
        }
    }

    /// 同一个 app 已经有一扇前台窗口，另一扇收在黄灯里：再次激活必须还原
    /// 最小化的那扇，而不是把前台窗口重新聚焦一遍。
    #[test]
    fn terminal_activation_prefers_the_minimized_window() {
        let mut app = App::new(false, false, false);
        let (tx, rx) = std::sync::mpsc::channel();
        app.set_niri_commands(tx);
        app.niri.windows.push(foot_window(1, true, false));
        app.niri.windows.push(foot_window(2, false, true));
        app.niri.focused = Some(1);

        app.activate_app("terminal");

        assert_eq!(
            rx.try_recv().ok(),
            Some(aqua_niri::Command::RestoreWindow {
                id: 2,
                workspace: 1
            }),
            "黄灯里的 foot 要还原，不能只 FocusWindow(1)"
        );
    }

    /// 拖出 Dock：指针离开表面就把这一项标成「待移除」，回来说明用户改主意了。
    #[test]
    fn dragging_a_dock_icon_out_arms_removal_and_cancels_on_return() {
        let mut app = App::new(false, false, false);
        let key = app.settings.dock_apps[0].clone();
        let pinned = crate::dock::items()
            .iter()
            .find(|item| item.key == key)
            .map(|item| item.key)
            .expect("第一个固定项要在 Dock 清单里");
        let index = crate::dock::items()
            .iter()
            .position(|item| item.key == pinned)
            .expect("固定项下标");
        let axis = 200.0;

        let _ = app.update(Message::DockPressStart(index));
        assert!(!app.dock_drag.as_ref().unwrap().removing);

        // 挪过阈值 + 离开 Dock 表面 → 待移除
        app.dock_hover = Some(axis + 10.0);
        let _ = app.update(Message::DockHover(Some(axis + 10.0)));
        let _ = app.update(Message::DockHover(None));
        let drag = app.dock_drag.as_ref().expect("拖动还在");
        assert!(drag.moved, "横向挪过阈值要算拖动");
        assert!(drag.removing, "离开 Dock 表面要进入移除态");

        // 指针回到 Dock 上 → 取消移除，继续按重排处理
        let _ = app.update(Message::DockHover(Some(axis)));
        assert!(!app.dock_drag.as_ref().unwrap().removing);

        // 真的删一次：固定项少一个；不存在的项返回 false
        let before = app.settings.dock_apps.len();
        assert!(app.drop_dock_key(pinned));
        assert_eq!(app.settings.dock_apps.len(), before - 1);
        assert!(!app.settings.dock_apps.iter().any(|known| known == pinned));
        assert!(!app.drop_dock_key("trash"), "废纸篓不是固定项，不能删");
    }

    #[test]
    fn dock_click_restores_minimized_window_when_the_app_is_front() {
        let mut app = App::new(false, false, false);
        let (tx, rx) = std::sync::mpsc::channel();
        app.set_niri_commands(tx);
        app.niri.windows.push(foot_window(1, true, false));
        app.niri.windows.push(foot_window(2, false, true));
        app.niri.focused = Some(1);
        let index = crate::dock::items()
            .iter()
            .position(|item| item.key == "terminal")
            .expect("Dock 里应该有终端");

        let _ = app.update(Message::DockPressed(index));

        assert_eq!(
            rx.try_recv().ok(),
            Some(aqua_niri::Command::RestoreWindow {
                id: 2,
                workspace: 1
            }),
            "前台 app 的 Dock 点击要先还原黄灯里的窗口"
        );
    }

    /// 同一个 app 有可见窗口、但都不在前台时，第一下 Dock 也要先还原黄灯里的。
    #[test]
    fn dock_click_restores_minimized_window_even_when_app_is_not_front() {
        let mut app = App::new(false, false, false);
        let (tx, rx) = std::sync::mpsc::channel();
        app.set_niri_commands(tx);
        app.niri.windows.push(foot_window(1, false, false));
        app.niri.windows.push(foot_window(2, false, true));
        app.niri.focused = None;
        let index = crate::dock::items()
            .iter()
            .position(|item| item.key == "terminal")
            .expect("Dock 里应该有终端");

        let _ = app.update(Message::DockPressed(index));

        assert_eq!(
            rx.try_recv().ok(),
            Some(aqua_niri::Command::RestoreWindow {
                id: 2,
                workspace: 1
            }),
            "不在前台也要优先还原最小化的那扇"
        );
    }

    /// 再点一次 Dock：前台真实窗口没有黄灯窗时，要把它收回最小化区。
    #[test]
    fn dock_click_again_minimizes_front_real_window() {
        let mut app = App::new(false, false, false);
        let (tx, rx) = std::sync::mpsc::channel();
        app.set_niri_commands(tx);
        app.niri.windows.push(foot_window(1, true, false));
        app.niri.focused = Some(1);
        let index = crate::dock::items()
            .iter()
            .position(|item| item.key == "terminal")
            .expect("Dock 里应该有终端");

        let _ = app.update(Message::DockPressed(index));

        assert_eq!(
            rx.try_recv().ok(),
            Some(aqua_niri::Command::MinimizeWindow(1)),
            "前台真实窗口再点 Dock 应该收起"
        );
    }

    #[test]
    fn dock_click_again_minimizes_front_builtin_window() {
        let mut app = App::new(false, false, false);
        let id = app.open_app_window("notes");
        let index = crate::dock::items()
            .iter()
            .position(|item| item.key == "notes")
            .expect("Dock 里应该有备忘录");
        app.focused = id;

        let _ = app.update(Message::DockPressed(index));

        let model = app
            .windows
            .iter()
            .find(|model| model.id == id)
            .expect("备忘录窗口还在");
        assert!(model.minimized, "前台内置窗口再点 Dock 应该收起");
    }

    #[test]
    fn a_second_screenshot_reuses_the_open_workbench() {
        let root = std::env::temp_dir().join("aqua-de-screenshot-reuse");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let first = root.join("first.png");
        let second = root.join("second.png");
        for path in [&first, &second] {
            image::save_buffer(path, &[255, 0, 0, 255], 1, 1, image::ColorType::Rgba8).unwrap();
        }

        let mut app = App::new(false, false, false);
        let id = app.open_screenshot(first.clone());
        let again = app.open_screenshot(second.clone());

        assert_eq!(id, again, "重复截图应该复用同一扇工作台");
        assert_eq!(
            app.windows
                .iter()
                .filter(|model| model.app == "screenshot")
                .count(),
            1
        );
        let model = app.windows.iter().find(|model| model.id == id).unwrap();
        assert_eq!(model.title(), "second.png", "内容要换成最新截图");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Finder 选中一个文件 → 「添加到暂存架」要发桥命令并打开暂存架窗口。
    #[test]
    fn adding_a_finder_selection_puts_it_on_the_shelf() {
        let root = std::env::temp_dir().join("aqua-de-shelf-add");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("shelf-note.txt");
        std::fs::write(&file, "hello shelf").unwrap();

        let mut app = App::new(false, false, false);
        let (tx, rx) = std::sync::mpsc::channel();
        app.set_bridge_commands(tx);

        let id = app.open_finder_at(root.clone());
        app.focused = id;
        let show_hidden = app.settings.show_hidden;
        if let Some(model) = app.windows.iter_mut().find(|model| model.id == id)
            && let Some(finder) = model.content.finder_mut()
        {
            let index = (0..finder.entries.len()).find(|index| {
                finder
                    .entry(*index, show_hidden)
                    .is_some_and(|entry| entry.path == file)
            });
            if let Some(index) = index {
                finder.select_only(index, show_hidden);
            }
            assert!(
                finder.selected.is_some(),
                "测试文件应该出现在 Finder 列表里"
            );
        }

        let _ = app.update(Message::Run(menu::Command::AddToShelf));

        match rx.try_recv().ok() {
            Some(aqua_bridge::Command::AddToShelf(paths)) => {
                assert_eq!(paths, vec![file.to_string_lossy().to_string()]);
            }
            other => panic!("应该发 AddToShelf，实际：{other:?}"),
        }
        assert!(
            app.windows.iter().any(|model| model.app == "shelf"),
            "入料后应该把暂存架窗口打开"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ipc_shelf_add_accepts_paths_with_spaces() {
        let mut app = App::new(false, false, false);
        let (tx, rx) = std::sync::mpsc::channel();
        app.set_bridge_commands(tx);

        let (reply, answer) = std::sync::mpsc::channel();
        let _ = app.update(Message::IpcRequest(
            "shelf add /home/aqua/My Files/report.pdf".to_string(),
            reply,
        ));
        let answer = answer
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("shelf add 必须有回执");
        assert_eq!(answer, "ok", "shelf add 成功时回执应为 ok");

        match rx.try_recv().ok() {
            Some(aqua_bridge::Command::AddToShelf(paths)) => {
                assert_eq!(paths, vec!["/home/aqua/My Files/report.pdf"]);
            }
            other => panic!("应该发 AddToShelf，实际：{other:?}"),
        }
        assert!(app.windows.iter().any(|model| model.app == "shelf"));
    }

    /// 在 Finder 行上按下 + 指针挪过 6px → 攒一条 `text/uri-list` 的拖出请求；
    /// 只挪几像素 / 先松手都不该起拖（否则单击选中会被合成器抢走指针）。
    #[test]
    fn finder_row_press_then_move_starts_uri_list_drag() {
        let root = std::env::temp_dir().join("aqua-de-drag-out");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("drag me.txt");
        std::fs::write(&file, "x").unwrap();

        let mut app = App::new(false, false, false);
        app.pointer = (100.0, 100.0);
        let id = app.open_finder_at(root.clone());
        let show_hidden = app.settings.show_hidden;
        let index = {
            let model = app.windows.iter_mut().find(|model| model.id == id).unwrap();
            let finder = model.content.finder_mut().unwrap();
            (0..finder.entries.len())
                .find(|index| {
                    finder
                        .entry(*index, show_hidden)
                        .is_some_and(|entry| entry.path == file)
                })
                .expect("测试文件应该出现在 Finder 列表里")
        };

        let _ = app.update(Message::Finder(id, finder::Msg::Select(index)));
        assert!(app.drag_out.is_some(), "按下就该有候选");

        // 只挪 3px：还是在点选
        let _ = app.update(Message::DesktopPointer(103.0, 100.0));
        assert!(app.take_drag_request().is_none(), "3px 不该起拖");

        let _ = app.update(Message::DesktopPointer(120.0, 100.0));
        let request = app.take_drag_request().expect("够阈值就该攒一条拖出请求");
        assert_eq!(request.mimes, vec![drop::URI_LIST_MIME.to_string()]);
        let text = String::from_utf8(request.payload).unwrap();
        assert!(text.contains("drag%20me.txt"), "空格要百分号编码：{text}");
        // 缩略图一起攒出来：一次拖一份，就不该有数量徽标
        let icon = request.icon.expect("拖动应当带一张缩略图");
        assert_eq!(icon.scale, crate::drag_icon::SCALE);
        assert!(app.drag_out.is_none(), "发出去之后候选就该清掉");

        // 再按一次但直接松手：候选被丢掉，之后乱动也不会起拖
        let _ = app.update(Message::Finder(id, finder::Msg::Select(index)));
        let _ = app.update(Message::DragEnd);
        let _ = app.update(Message::DesktopPointer(300.0, 300.0));
        assert!(app.take_drag_request().is_none(), "松手之后的移动不该起拖");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 桌面图标：按下选中；挪过阈值就把网格快照成自由坐标并跟着指针走，
    /// 不是起跨应用拖动（那是 Finder 行的行为）。
    #[test]
    fn desktop_icon_press_then_move_moves_the_icon() {
        let root = std::env::temp_dir().join("aqua-de-desktop-move");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("桌面 文件.txt");
        std::fs::write(&file, "x").unwrap();

        let mut app = App::new(false, false, false);
        app.desktop_icons.dir = root.clone();
        app.desktop_icons.reload();
        // 测试机可能留有桌面布局；这个用例只验证「默认网格下第一次拖」。
        app.desktop_icons.free_place = false;
        app.desktop_icons.positions.clear();
        let index = app
            .desktop_icons
            .entries
            .iter()
            .position(|entry| entry.path == file)
            .expect("桌面目录里的文件要能列出来");

        app.pointer = (1400.0, 60.0);
        let _ = app.update(Message::DesktopIconSelect(index));
        assert_eq!(app.desktop_icons.selected, Some(index));
        assert!(app.desktop_icon_drag.is_some(), "按下要记成移动候选");
        assert!(app.drag_out.is_none(), "桌面图标不该起跨应用拖动");
        assert!(
            !app.desktop_icons.free_place,
            "还没挪动，网格模式不能被改掉"
        );

        let before = app
            .desktop_icons
            .position(index, crate::app::view_w(), crate::app::view_h())
            .expect("图标有位置");

        // 只挪 3px：这仍然是点击，不该改布局模式
        let _ = app.update(Message::DesktopPointer(1397.0, 60.0));
        assert!(!app.desktop_icons.free_place);

        // 够阈值：自动切到自由摆放，位置跟着指针走
        let _ = app.update(Message::DesktopPointer(1380.0, 80.0));
        assert!(app.desktop_icons.free_place, "拖动应当自动启用自由摆放");
        let after = app
            .desktop_icons
            .position(index, crate::app::view_w(), crate::app::view_h())
            .expect("图标有位置");
        assert_eq!(after, (before.0 - 20.0, before.1 + 20.0));
        assert!(app.take_drag_request().is_none(), "这不是跨应用拖动");

        let _ = app.update(Message::DragEnd);
        assert!(app.desktop_icon_drag.is_none(), "松手要收掉拖拽状态");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 双击桌面上的文本文件 → 用内置编辑器打开；点空白 → 取消选中。
    #[test]
    fn desktop_icon_double_click_opens_the_file() {
        let root = std::env::temp_dir().join("aqua-de-desktop-open");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("note.txt");
        std::fs::write(&file, "hello").unwrap();

        let mut app = App::new(false, false, false);
        app.desktop_icons.dir = root.clone();
        app.desktop_icons.reload();
        let index = app
            .desktop_icons
            .entries
            .iter()
            .position(|entry| entry.path == file)
            .expect("note.txt");

        let _ = app.update(Message::DesktopIconOpen(index));
        assert!(
            app.windows.iter().any(|model| model.app == "editor"),
            "双击文本文件应该开编辑器，实际窗口：{:?}",
            app.windows
                .iter()
                .map(|model| model.app)
                .collect::<Vec<_>>()
        );

        let _ = app.update(Message::DesktopIconSelect(index));
        assert_eq!(app.desktop_icons.selected, Some(index));
        let _ = app.update(Message::BackgroundPressed);
        assert_eq!(app.desktop_icons.selected, None, "点桌面空白要取消选中");

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 图标右键菜单：打开 / 在访达中显示 / 改名 / 副本 / 替身 / 压缩 /
    /// 标签（子菜单）/ 显示简介 / 移到废纸篓。
    #[test]
    fn desktop_icon_context_menu_has_open_reveal_and_trash() {
        let mut app = App::new(false, false, false);
        app.desktop_icons.seed_sample();
        let _ = app.update(Message::DesktopIconContext(1));

        let context = app.context.as_ref().expect("右键要长出菜单");
        let labels: Vec<_> = context
            .items
            .iter()
            .filter_map(|item| match item {
                menu::Item::Action { label, command, .. } => Some((label.as_str(), *command)),
                _ => None,
            })
            .collect();
        assert_eq!(
            labels.len(),
            8,
            "打开 / 在访达中显示 / 改名 / 副本 / 替身 / 压缩 / 简介 / 废纸篓"
        );
        assert_eq!(labels[0].1, Some(menu::Command::DesktopOpen));
        assert_eq!(labels[1].1, Some(menu::Command::DesktopReveal));
        assert_eq!(labels[2].1, Some(menu::Command::DesktopRename));
        assert_eq!(labels[3].1, Some(menu::Command::DesktopDuplicate));
        assert_eq!(labels[4].1, Some(menu::Command::DesktopAlias));
        assert_eq!(labels[5].1, Some(menu::Command::DesktopCompress));
        assert_eq!(labels[6].1, Some(menu::Command::DesktopGetInfo));
        assert_eq!(labels[7].1, Some(menu::Command::DesktopTrash));
        assert!(
            context
                .items
                .iter()
                .any(|item| matches!(item, menu::Item::Submenu { .. })),
            "标签是子菜单"
        );
        assert_eq!(app.desktop_icons.selected, Some(1), "右键也要选中该项");
    }

    /// 照片网格里也能把图拖出去：按下选中 → 挪过 6px 才起拖。
    #[test]
    fn photo_tile_press_then_move_starts_a_uri_list_drag() {
        let root = std::env::temp_dir().join("aqua-de-photos-drag-out");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let photo = root.join("shot one.png");
        // 内容不重要：网格只按扩展名收文件，这里也不渲染
        std::fs::write(&photo, b"not a real png").unwrap();

        let mut app = App::new(false, false, false);
        app.pointer = (240.0, 180.0);
        app.activate_app("photos");
        let id = app
            .windows
            .iter()
            .find(|model| model.app == "photos")
            .map(|model| model.id)
            .expect("照片窗口应该打开了");
        app.windows
            .iter_mut()
            .find(|model| model.id == id)
            .and_then(|model| model.content.photos_mut())
            .expect("照片模型")
            .open_album(Some(root.clone()));

        let _ = app.update(Message::Photos(id, crate::apps::photos::Msg::Select(0)));
        assert!(app.drag_out.is_some(), "按下就该有拖出候选");

        let _ = app.update(Message::DesktopPointer(243.0, 180.0));
        assert!(app.take_drag_request().is_none(), "3px 仍然是点选");

        let _ = app.update(Message::DesktopPointer(260.0, 180.0));
        let request = app.take_drag_request().expect("够阈值就该起拖");
        assert_eq!(request.mimes, vec![drop::URI_LIST_MIME.to_string()]);
        let text = String::from_utf8(request.payload).unwrap();
        assert!(
            text.contains("shot%20one.png"),
            "照片路径也要百分号编码：{text}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 锁屏标记：崩溃重启后仍锁着，解锁必须把它删掉。
    #[test]
    fn the_lock_marker_survives_a_restart_until_unlocked() {        let dir = std::env::temp_dir().join(format!("aqua-lock-marker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("aqua-locked");

        let mut app = App::new(false, false, false);
        assert_eq!(app.session, Session::Awake);
        app.lock_at(Some(&marker));
        assert_eq!(app.session, Session::Locked);
        assert!(marker.is_file(), "锁屏要落标记");

        // 模拟「外壳崩了 → 新进程启动」：只看文件，跟进程内状态无关
        let mut restarted = App::new(false, false, false);
        restarted.resume_lock_if_marked_at(Some(&marker));
        assert_eq!(restarted.session, Session::Locked, "重启后必须还是锁着的");

        // 解锁把标记删掉；再重启就是正常桌面
        restarted.unlock_at(Some(&marker));
        assert_eq!(restarted.session, Session::Awake);
        assert!(!marker.exists(), "解锁后标记必须消失");

        let mut third = App::new(false, false, false);
        third.resume_lock_if_marked_at(Some(&marker));
        assert_eq!(third.session, Session::Awake);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 桌面图标拖到访达窗口：**移进**访达当前目录，不能复制一份、
    /// 让桌面上还留着一个原文件（用户报的「拖过去还留一份」）。
    #[test]
    fn desktop_icon_dropped_on_finder_moves_instead_of_copying() {
        let root = std::env::temp_dir().join("aqua-de-dnd-finder");
        let desktop = std::env::temp_dir().join("aqua-de-dnd-finder-desktop");
        for dir in [&root, &desktop] {
            let _ = std::fs::remove_dir_all(dir);
            std::fs::create_dir_all(dir).unwrap();
        }
        let file = desktop.join("报告.txt");
        std::fs::write(&file, "hello").unwrap();

        let mut app = App::new(false, false, false);
        app.desktop_icons.dir = desktop.clone();
        app.desktop_icons.reload();
        let index = app
            .desktop_icons
            .entries
            .iter()
            .position(|entry| entry.path == file)
            .expect("桌面上的报告");
        let id = app.open_finder_at(root.clone());
        let (win_x, win_y) = app
            .windows
            .iter()
            .find(|model| model.id == id)
            .map(|model| (model.x, model.y))
            .unwrap();

        let start = app
            .desktop_icons
            .position(index, view_w(), view_h())
            .expect("图标有位置");
        app.pointer = start;
        let _ = app.update(Message::DesktopIconSelect(index));
        // 拖到访达窗口内部（避开标题栏的红绿灯）
        let _ = app.update(Message::DesktopPointer(win_x + 60.0, win_y + 90.0));
        assert!(app.desktop_icon_drag.as_ref().is_some_and(|drag| drag.moved));
        let _ = app.update(Message::DragEnd);

        assert!(!file.exists(), "桌面上的原文件应当被移走，不能留一份");
        assert!(root.join("报告.txt").is_file(), "文件应当出现在访达当前目录");
        assert!(
            app.desktop_icons.entries.iter().all(|entry| entry.path != file),
            "桌面模型里也不该再有它"
        );

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&desktop);
    }

    /// 访达里把文件拖到桌面：单窗口模式没有 Wayland 数据设备，走内部拖拽，
    /// 松手时按桌面坐标移进 ~/Desktop（不是留在原地）。
    #[test]
    fn dragging_a_finder_row_to_the_desktop_moves_the_file() {
        let root = std::env::temp_dir().join("aqua-de-dnd-desktop");
        let desktop = std::env::temp_dir().join("aqua-de-dnd-desktop-target");
        for dir in [&root, &desktop] {
            let _ = std::fs::remove_dir_all(dir);
            std::fs::create_dir_all(dir).unwrap();
        }
        let file = root.join("笔记.md");
        std::fs::write(&file, "# hi").unwrap();

        let mut app = App::new(false, false, false);
        app.native_dnd = false;
        app.desktop_icons.dir = desktop.clone();
        app.desktop_icons.reload();
        app.pointer = (80.0, 80.0);
        let id = app.open_finder_at(root.clone());
        let show_hidden = app.settings.show_hidden;
        let row = {
            let model = app.windows.iter_mut().find(|model| model.id == id).unwrap();
            let finder = model.content.finder_mut().unwrap();
            (0..finder.entries.len())
                .find(|index| {
                    finder
                        .entry(*index, show_hidden)
                        .is_some_and(|entry| entry.path == file)
                })
                .expect("测试文件应该出现在访达列表里")
        };
        let _ = app.update(Message::Finder(id, crate::apps::finder::Msg::Select(row)));
        // 挪够阈值：没有原生 DnD 时应当攒一笔内部拖拽
        let _ = app.update(Message::DesktopPointer(120.0, 80.0));
        assert!(
            app.internal_drag.is_some(),
            "单窗口模式要留下内部拖拽状态"
        );
        assert!(
            app.take_drag_request().is_none(),
            "不该再假装发给合成器"
        );

        // 松手点离开访达窗口，落在桌面空白处（左侧贴边、Dock 之上）
        let drop_point = (4.0, view_h() - 180.0);
        app.pointer = drop_point;
        assert!(
            app.windows.iter().all(|model| !(drop_point.0 >= model.x
                && drop_point.0 < model.x + model.w
                && drop_point.1 >= model.y
                && drop_point.1 < model.y + model.h)),
            "测试落点不该压在窗口上"
        );
        let _ = app.update(Message::DragEnd);

        assert!(!file.exists(), "原目录里的文件应当被移走");
        assert!(desktop.join("笔记.md").is_file(), "文件应当出现在桌面");
        assert!(app.desktop_icons.entries.iter().any(|entry| entry.path == desktop.join("笔记.md")));

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&desktop);
    }

    #[test]
    fn a_native_drag_back_to_the_desktop_moves_the_file() {
        let root = std::env::temp_dir().join("aqua-de-native-dnd");
        let desktop = std::env::temp_dir().join("aqua-de-native-dnd-target");
        for dir in [&root, &desktop] {
            let _ = std::fs::remove_dir_all(dir);
            std::fs::create_dir_all(dir).unwrap();
        }
        let file = root.join("笔记.md");
        std::fs::write(&file, "# hi").unwrap();

        let mut app = App::new(false, false, false);
        app.native_dnd = true;
        app.desktop_icons.dir = desktop.clone();
        app.desktop_icons.reload();
        app.pointer = (80.0, 80.0);
        let id = app.open_finder_at(root.clone());
        let show_hidden = app.settings.show_hidden;
        let row = {
            let model = app.windows.iter_mut().find(|model| model.id == id).unwrap();
            let finder = model.content.finder_mut().unwrap();
            (0..finder.entries.len())
                .find(|index| {
                    finder
                        .entry(*index, show_hidden)
                        .is_some_and(|entry| entry.path == file)
                })
                .expect("测试文件应该出现在访达列表里")
        };
        let _ = app.update(Message::Finder(id, crate::apps::finder::Msg::Select(row)));
        let _ = app.update(Message::DesktopPointer(120.0, 80.0));
        assert!(
            app.take_drag_request().is_some(),
            "真机应当把拖动发给合成器"
        );
        // 合成器递回来的就是发出去的那批路径（同一套 uri-list 往返）
        let source = app
            .drag_out_source
            .as_ref()
            .map(|(_, paths, _)| paths.clone())
            .expect("来源要记下来");
        assert_eq!(source.len(), 1, "只选了一行");

        // 合成器把 drop 递回来，落点在自己的桌面表面。负载直接给解析好的形式：
        // Windows 上 `file://` 的往返解不出盘符路径，这条逻辑本身与平台无关。
        let payload = crate::drop::Payload::Files(source.clone());
        let mode = app.drop_mode_for(&payload);
        assert_eq!(mode, crate::drop::DropMode::Move, "自己的拖动要按移动处理");
        crate::drop::run_payload(
            &mut app,
            Some(crate::surfaces::Kind::Desktop),
            (4.0, view_h() - 180.0),
            payload,
            mode,
        );

        assert!(!source[0].exists(), "原目录里的文件应当被移走");
        assert!(desktop.join("笔记.md").is_file(), "文件应当出现在桌面");
        assert!(
            app.drag_out_source.is_none(),
            "来源用完就清，别留给下一次拖动"
        );

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&desktop);
    }

    /// 桌面图标拖到程序坞的空白玻璃条：固定成 Dock 项目（不是弹回去）。
    #[test]
    fn desktop_folder_dropped_on_dock_blank_is_pinned() {
        let desktop = std::env::temp_dir().join("aqua-de-dnd-pin");
        let _ = std::fs::remove_dir_all(&desktop);
        std::fs::create_dir_all(&desktop).unwrap();
        let folder = desktop.join("项目资料");
        std::fs::create_dir_all(&folder).unwrap();

        let mut app = App::new(false, false, false);
        let before = app.settings.dock_apps.clone();
        app.desktop_icons.dir = desktop.clone();
        app.desktop_icons.reload();
        let index = app
            .desktop_icons
            .entries
            .iter()
            .position(|entry| entry.path == folder)
            .expect("桌面上的文件夹");

        // Dock 左端的内边距：落在玻璃条里，但没有压中任何图标。
        let (w, h) = crate::dock::surface_size(&app);
        let left = (view_w() - w) / 2.0;
        let top = view_h() - aqua_theme::metrics::DOCK_MARGIN_BOTTOM - h;
        app.pointer = (left + 2.0, top + h - 8.0);
        assert!(crate::dock::contains(&app, app.pointer.0, app.pointer.1));
        assert_eq!(crate::dock::hit(&app, app.pointer.0, app.pointer.1), None);

        let position = app.desktop_icons.position(index, view_w(), view_h()).unwrap();
        app.desktop_icon_drag = Some(DesktopIconDrag {
            start: position,
            moved: true,
            group: vec![(index, position)],
            was_free: false,
            was_stacks: false,
        });
        let _ = app.update(Message::DragEnd);

        let key = crate::dock::item_key(&folder);
        assert!(
            app.settings.dock_apps.iter().any(|known| known == key),
            "文件夹应当被固定到程序坞，实际：{:?}",
            app.settings.dock_apps
        );
        assert_eq!(crate::dock::item_path(key), Some(folder.clone()));
        let pinned = crate::dock::items()
            .into_iter()
            .find(|item| item.key == key)
            .expect("固定的文件夹应当出现在 Dock 模型里");
        assert_eq!(pinned.name, "项目资料");
        let _ = crate::dock::icon_handle(key);

        // 还原共享的 Dock 清单，免得影响别的用例
        app.settings.dock_apps = before;
        crate::dock::set_dock_keys(&app.settings.dock_apps);
        let _ = std::fs::remove_dir_all(&desktop);
    }

    #[test]
    fn desktop_icon_dropped_on_the_trash_is_trashed() {
        let desktop = std::env::temp_dir().join(format!("aqua-de-dnd-trash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&desktop);
        std::fs::create_dir_all(&desktop).unwrap();
        // 名字带进程号：测试失败时残留在真废纸篓里也容易认出来。
        let name = format!("拖去废纸篓-{}.txt", std::process::id());
        let file = desktop.join(&name);
        std::fs::write(&file, "x").unwrap();

        let mut app = App::new(false, false, false);
        app.desktop_icons.dir = desktop.clone();
        app.desktop_icons.reload();
        app.desktop_icons.free_place = false;
        app.desktop_icons.positions.clear();
        let index = app
            .desktop_icons
            .entries
            .iter()
            .position(|entry| entry.path == file)
            .expect("桌面文件");

        let start = app
            .desktop_icons
            .position(index, view_w(), view_h())
            .expect("图标有位置");
        app.pointer = (start.0 + 8.0, start.1 + 8.0);
        let _ = app.update(Message::DesktopIconSelect(index));
        assert!(app.desktop_icon_drag.is_some(), "按下要记成拖动候选");

        // 扫出「指针落在废纸篓图标上」的一个真实玻璃条坐标。
        let trash = crate::dock::items()
            .iter()
            .position(|item| item.key == "trash")
            .expect("Dock 永远有废纸篓");
        let (w, h) = crate::dock::surface_size(&app);
        let left = (view_w() - w) / 2.0;
        let top = view_h() - aqua_theme::metrics::DOCK_MARGIN_BOTTOM - h;
        let y = top + h - 20.0;
        let mut drop_point = None;
        let mut x = left;
        while x < left + w {
            if crate::dock::hit(&app, x, y) == Some(trash) {
                drop_point = Some((x, y));
                break;
            }
            x += 1.0;
        }
        let (tx, ty) = drop_point.expect("扫不到废纸篓的格子");
        let _ = app.update(Message::DesktopPointer(tx, ty));
        assert!(
            app.desktop_icon_drag.as_ref().is_some_and(|drag| drag.moved),
            "指针移到废纸篓应当已经过拖动阈值"
        );

        let _ = app.update(Message::DragEnd);

        assert!(!file.exists(), "桌面上的文件应当被移走");
        assert!(app.trash_nonempty, "废纸篓状态要更新");
        // 清掉这次测试写进真回收站的文件，别给用户留垃圾。
        if let Ok(read) = std::fs::read_dir(crate::config::trash_dir()) {
            for entry in read.flatten() {
                if entry.file_name().to_string_lossy() == name {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        let _ = std::fs::remove_dir_all(&desktop);
    }

    /// 从程序坞把应用拖到桌面：生成一个双击能启动的 `.app` 替身，再从 Dock 移除。
    #[test]
    fn dock_icon_dropped_on_desktop_leaves_an_alias() {
        let desktop = std::env::temp_dir().join("aqua-de-dock-alias");
        let _ = std::fs::remove_dir_all(&desktop);
        std::fs::create_dir_all(&desktop).unwrap();

        let mut app = App::new(false, false, false);
        let before = app.settings.dock_apps.clone();
        // 默认 Dock 里不一定有计算器（用户可能删过），先确保它在，
        // 这样 `drop_dock_key` 才能验证「拖出即移除」。
        if !app.settings.dock_apps.iter().any(|known| known == "calculator") {
            app.settings.dock_apps.push("calculator".to_string());
            crate::dock::set_dock_keys(&app.settings.dock_apps);
        }
        app.desktop_icons.dir = desktop.clone();
        app.desktop_icons.reload();
        // 贴左边、Dock 之上的桌面空白（种子 Finder 窗口不占这里）
        app.pointer = (4.0, view_h() - 180.0);
        assert!(
            app.windows.iter().all(|model| !(app.pointer.0 >= model.x
                && app.pointer.0 < model.x + model.w
                && app.pointer.1 >= model.y
                && app.pointer.1 < model.y + model.h)),
            "替身落点不该压在窗口上"
        );
        app.dock_drag = Some(DockDrag {
            key: "calculator",
            start_axis: 0.0,
            target: 0,
            moved: true,
            removing: true,
        });
        let _ = app.update(Message::DragEnd);

        let alias = std::fs::read_dir(&desktop)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| path.extension().is_some_and(|ext| ext == "app"))
            .unwrap_or_else(|| {
                panic!(
                    "桌面上应当出现 .app 替身；通知：{:?}",
                    app.notifications
                        .iter()
                        .map(|note| (note.title.as_str(), note.body.as_str()))
                        .collect::<Vec<_>>()
                )
            });
        let body = std::fs::read_to_string(&alias).unwrap();
        assert!(body.contains("X-Aqua-App=calculator"), "替身内容：{body}");
        assert_eq!(
            crate::desktop_icons::shortcut_app(&alias),
            Some("calculator")
        );
        assert!(
            !app.settings.dock_apps.iter().any(|known| known == "calculator"),
            "拖出去后应当从程序坞移除"
        );

        app.settings.dock_apps = before;
        crate::dock::set_dock_keys(&app.settings.dock_apps);
        let _ = std::fs::remove_dir_all(&desktop);
    }

    /// 拖到菜单栏这种不接的地方：图标要退回按下前的网格，不能留在屏幕顶上。
    #[test]
    fn rejected_desktop_drag_restores_the_grid_layout() {
        let desktop = std::env::temp_dir().join("aqua-de-dnd-reject");
        let _ = std::fs::remove_dir_all(&desktop);
        std::fs::create_dir_all(&desktop).unwrap();
        let file = desktop.join("便签.txt");
        std::fs::write(&file, "x").unwrap();

        let mut app = App::new(false, false, false);
        app.desktop_icons.dir = desktop.clone();
        app.desktop_icons.reload();
        let index = app
            .desktop_icons
            .entries
            .iter()
            .position(|entry| entry.path == file)
            .expect("桌面文件");
        let original = app.desktop_icons.position(index, view_w(), view_h()).unwrap();
        app.pointer = original;
        let _ = app.update(Message::DesktopIconSelect(index));
        // 拖到菜单栏（y < 菜单栏高度）
        let _ = app.update(Message::DesktopPointer(700.0, 5.0));
        assert!(app.desktop_icons.free_place, "拖动时临时进入自由摆放");
        let _ = app.update(Message::DragEnd);

        assert!(!app.desktop_icons.free_place, "没落下就要退回网格");
        assert!(app.desktop_icons.positions.is_empty(), "临时坐标要清掉");
        assert_eq!(
            app.desktop_icons.position(index, view_w(), view_h()),
            Some(original),
            "图标应当回到原位"
        );

        let _ = std::fs::remove_dir_all(&desktop);
    }
}
