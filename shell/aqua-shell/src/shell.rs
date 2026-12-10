//! 外壳主循环（平台中立）。
//!
//! 三样东西：`App`（状态）、`SurfaceHost`（一块表面一个 `UiRuntime`）、
//! 一张「已经让平台建好的表面」表。循环本身只产出 [`Command`]，
//! 怎么执行由平台决定：
//!
//! - Windows：没人执行。窗口版仍走 `desktop::view`，`--shot` 直接问宿主要像素；
//! - Linux：`layer_shell` 把命令翻译成 `LayerHost` 调用（create / apply_layout /
//!   set_keyboard_interactivity / destroy / paint）。
//!
//! 这样拆的好处是「什么时候建、什么时候重排、什么时候重绘」这段逻辑
//! 全部能在 Windows 上单测——真机上最容易错的就是这些时序，不是 wayland 调用本身。

use aqua_layer::Canvas;
use aqua_layer::{
    Anchor, CursorShape, Exclusive, KeyboardInteractivity, Layer, Margins, RuntimeError,
    SurfaceSpec, namespaces,
};

use crate::app::{App, Message, view_h, view_w};
use crate::host::SurfaceHost;
use crate::surfaces::{self, Kind, Screen, Surface};

/// 平台要执行的一条动作
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// 新建一块 layer surface（尺寸/位置/层都在这份规格里）
    Create { kind: Kind, spec: SurfaceSpec },
    /// 位置或尺寸变了：重新 set_anchor / set_margin / set_size 后 commit
    Relayout { kind: Kind, spec: SurfaceSpec },
    /// 键盘交互三态变了：只能 unmap → 改 → 再 map
    Keyboard {
        kind: Kind,
        mode: KeyboardInteractivity,
    },
    /// 这块表面该销毁了（窗口关掉、通知清空）
    Destroy { kind: Kind },
    /// 重画一帧并提交
    Paint { kind: Kind },
    /// 换指针形状（Linux 上用自绘位图，Windows 由 winit 自己处理）
    Cursor(CursorShape),
    /// 把一份数据「拖出去」（跨应用拖放的发送侧）。
    ///
    /// 外壳只负责说明「有哪些类型、内容是什么、缩略图长什么样」，真正建
    /// `wl_data_source` / 图标表面和挑 origin surface 由后端做——外壳不知道
    /// 表面下标，也不该知道。
    StartDrag {
        mimes: Vec<String>,
        payload: Vec<u8>,
        icon: Option<crate::drag_icon::Icon>,
    },
}

/// 谁要重画。
///
/// 浮层成了独立表面之后，「一条消息脏好几块」变成常态（点菜单栏标题：
/// 菜单栏的高亮变了，下面的菜单也要重排），所以这里记一组而不是一块。
#[derive(Clone, Debug, PartialEq)]
enum Dirty {
    None,
    These(Vec<Kind>),
    /// 除壁纸外全部。
    ///
    /// 壁纸是 1600×900 的 cover 图，软件渲染实测 **108ms**；窗口置顶、开菜单、
    /// 换焦点这些事根本不动壁纸的像素。以前这些都走 `All`，于是「点一下窗口」
    /// 就要 0.2 秒——这才是鼠标感觉发黏的根。壁纸只有换深浅色时才需要重画。
    AllButWallpaper,
    All,
}

impl Dirty {
    fn one(kind: Kind) -> Self {
        Self::These(vec![kind])
    }

    fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::All, _) | (_, Self::All) => Self::All,
            // AllButWallpaper 是「壁纸以外全部」，再叠 These 还是它
            (Self::AllButWallpaper, Self::These(_)) | (Self::These(_), Self::AllButWallpaper) => {
                Self::AllButWallpaper
            }
            (Self::AllButWallpaper, _) | (_, Self::AllButWallpaper) => Self::AllButWallpaper,
            (Self::None, other) => other,
            (this, Self::None) => this,
            (Self::These(mut a), Self::These(b)) => {
                for kind in b {
                    if !a.contains(&kind) {
                        a.push(kind);
                    }
                }
                Self::These(a)
            }
        }
    }

    fn to_commands(&self, kinds: &[Kind]) -> Vec<Command> {
        match self {
            Self::None => Vec::new(),
            Self::These(wanted) => kinds
                .iter()
                .filter(|kind| wanted.contains(kind))
                .map(|kind| Command::Paint { kind: *kind })
                .collect(),
            Self::AllButWallpaper => kinds
                .iter()
                .filter(|kind| **kind != Kind::Wallpaper)
                .map(|kind| Command::Paint { kind: *kind })
                .collect(),
            Self::All => kinds
                .iter()
                .map(|kind| Command::Paint { kind: *kind })
                .collect(),
        }
    }
}

/// 一条消息会弄脏哪块表面。
///
/// 全是保守估计：宁可多画一块，不要漏画——漏画在真机上表现为「点了没反应」，
/// 极难查。等浮层都成了独立表面，这里的映射会自然变精确。
///
/// 带 `app` 是因为有几条消息**要看状态才知道有没有事**：Spotlight 没开的时候，
/// 回车和方向键什么都不做，不该触发整屏重画（真机上按着回车就会一直闪）。
fn dirty_of(app: &App, message: &Message) -> Dirty {
    static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let mut dirty = dirty_of_inner(app, message);
    // Linux 合成模式只有 Wallpaper / Desktop 两块表面。消息还是按老粒度
    // 标脏（Dock、Menubar、Window…），这里统一折成「桌面重画」。
    // 不折的话 `Paint { kind: Dock }` 在 live 列表里找不到，等于什么都没画，
    // 真机表现就是 Dock 悬停不亮、菜单点不开。
    if surfaces::composite() {
        // 合成模式没有表面 margin 可改：拖拽/缩放的每一步都必须重画桌面，
        // 否则窗口模型动了、屏幕上的像素还停在原地。
        if matches!(
            message,
            Message::DesktopPointer(_, _) | Message::DesktopPointerDelta(_, _)
        ) && (app.drag.is_some()
            || app.resize.is_some()
            || app
                .desktop_icon_drag
                .as_ref()
                .is_some_and(|drag| drag.moved))
        {
            dirty = Dirty::one(Kind::Desktop);
        }
        dirty = match dirty {
            Dirty::None => Dirty::None,
            Dirty::All => Dirty::All,
            Dirty::These(ref kinds)
                if kinds.iter().all(|kind| *kind == Kind::Wallpaper) && !kinds.is_empty() =>
            {
                Dirty::one(Kind::Wallpaper)
            }
            _ => Dirty::one(Kind::Desktop),
        };
    }
    if *TRACE.get_or_init(|| std::env::var_os("AQUA_DIRTY_TRACE").is_some()) {
        eprintln!("dirty {message:?} -> {dirty:?}");
    }
    dirty
}

fn dirty_of_inner(app: &App, message: &Message) -> Dirty {
    match message {
        // 时钟只显示到分钟（`%H:%M`），以前却每秒重画一次菜单栏：60 次里
        // 大约 59 次像素完全一样，还顺带把壁纸亮度、IME 查询这些小成本放大
        // 60 倍。现在只在「时钟文本真的变了」或「输入法状态变了」时补画；
        // 开机第一帧靠 `clock_repainted` 无条件补一次。
        Message::Tick => {
            let mut kinds = vec![Kind::Osd];
            // 照片幻灯片到点翻页：只重画那一扇照片窗，别拖上整块桌面。
            kinds.extend(
                app.slideshow_due_ids()
                    .into_iter()
                    .map(Kind::Window),
            );
            let clock_changed = !app.clock_repainted
                || crate::app::now_string(&app.settings) != app.clock;
            // 注意：这里必须**无条件**问一次输入法状态。写成
            // `clock_changed || take_changed()` 会因为短路在「时钟刚变」的那一拍
            // 跳过 `take_changed`，把变化留到下一秒才报，等于每次都多画一帧。
            let ime_changed = crate::ime::take_changed();
            if clock_changed || ime_changed {
                kinds.push(Kind::Menubar);
            }
            Dirty::These(kinds)
        }
        // 指针位置只是外壳内部记账（`WindowPress` 拿它算拖拽锚点），不改像素。
        // 每条输入事件都会带一条，算成脏就要每帧重画整屏。
        Message::PointerAt(..) => Dirty::None,
        // 点桌面：关着浮层、也没有选中项时不该重画任何东西；有浮层要收就全画，
        // 只是取消图标选中就只重画壁纸/图标层。
        Message::BackgroundPressed => {
            if app.open_menu.is_some()
                || app.context.is_some()
                || app.spotlight_open
                || app.cc_open
                || app.nc_open
                || app.status_menu.is_some()
            {
                Dirty::All
            } else {
                let mut kinds: Vec<Kind> = Vec::new();
                if !app.desktop_icons.selection.is_empty() || app.desktop_icons.selected.is_some() {
                    kinds.push(Kind::Wallpaper);
                    kinds.push(Kind::Desktop);
                }
                if app.focused != u64::MAX {
                    // 焦点从窗口回桌面：所有窗口的标题栏要退成失焦，
                    // 菜单栏的应用名也要切回“访达”。
                    kinds.extend(app.windows.iter().map(|model| Kind::Window(model.id)));
                    kinds.push(Kind::Menubar);
                }
                if kinds.is_empty() {
                    Dirty::None
                } else {
                    Dirty::These(kinds)
                }
            }
        }
        Message::DesktopRubberStart(..) => Dirty::None,
        // 选框拖动每帧都会来：它只画在壁纸/图标层，别把窗口和菜单栏一起重画。
        Message::DesktopRubberMove(..) | Message::DesktopRubberEnd => {
            Dirty::These(vec![Kind::Wallpaper, Kind::Desktop])
        }
        Message::DesktopIconSelect(_)
        | Message::DesktopSelectAll
        | Message::DesktopSelectNone
        | Message::DesktopToggleFreePlace
        | Message::DesktopRenameStart
        | Message::DesktopRenameChanged(_)
        | Message::DesktopRenameCommit
        | Message::DesktopRenameCancel
        | Message::DesktopSortBy(_)
        | Message::DesktopSetIconSize(_)
        | Message::DesktopToggleWideGap
        | Message::DesktopToggleLabelRight
        | Message::DesktopToggleStacks
        | Message::DesktopStackBy(_)
        | Message::DesktopArrange => {
            let mut kinds = vec![Kind::Wallpaper, Kind::Desktop, Kind::Menu];
            if app.focused != u64::MAX {
                // 点桌面图标也会把焦点收回桌面：窗口标题栏要退成失焦。
                kinds.extend(app.windows.iter().map(|model| Kind::Window(model.id)));
                kinds.push(Kind::Menubar);
            }
            Dirty::These(kinds)
        }
        Message::DesktopQuickLook => Dirty::AllButWallpaper,
        Message::DockPressStart(_) => Dirty::one(Kind::Dock),
        Message::DockRelease => {
            if app
                .dock_drag
                .as_ref()
                .is_some_and(|drag| drag.moved && drag.removing)
            {
                Dirty::These(vec![Kind::Dock, Kind::Wallpaper, Kind::Desktop])
            } else {
                Dirty::one(Kind::Dock)
            }
        }
        Message::DesktopIconsRepaint => Dirty::These(vec![Kind::Wallpaper, Kind::Desktop]),
        // 双击会开窗，右键会长出一层菜单：都可能改桌面图标选中态，
        // 而图标和壁纸画在同一块表面，保守全画。
        Message::DesktopIconOpen(_) | Message::DesktopIconContext(_) => Dirty::All,
        // ⌘I 会新开（或提到前面）一扇访达窗口
        Message::DesktopGetInfo => Dirty::All,
        Message::Job(crate::jobs::Job::DirScanned { token, .. }) => app
            .windows
            .iter()
            .find(|model| {
                model
                    .content
                    .finder()
                    .is_some_and(|finder| finder.wants(*token))
            })
            .map(|model| Dirty::one(Kind::Window(model.id)))
            .unwrap_or(Dirty::None),
        // 搜索结果只改发起它的那扇窗（P1-2）。
        Message::Job(crate::jobs::Job::DirSearched { token, .. }) => app
            .windows
            .iter()
            .find(|model| {
                model
                    .content
                    .finder()
                    .is_some_and(|finder| finder.wants_search(*token))
            })
            .map(|model| Dirty::one(Kind::Window(model.id)))
            .unwrap_or(Dirty::None),
        // 缩略图后台解完（P0-3）：只影响正在显示图片的窗（照片网格 / 访达画廊 /
        // 便签预览里的配图）。一批图会连着回来好几条，`layer_shell` 把同一圈的
        // 任务合成一次 tick，这里的 `These` 也跟着合并成一次重画。
        Message::Job(crate::jobs::Job::ThumbReady { .. }) => {
            let mut kinds: Vec<Kind> = app
                .windows
                .iter()
                .filter(|model| {
                    model.content.photos().is_some()
                        || model.content.finder().is_some()
                        || model.content.notes().is_some()
                })
                .map(|model| Kind::Window(model.id))
                .collect();
            // 剪贴板浮层的 48×48 小图也走这条后台管线：解码好了要重画浮层，
            // 否则占位块会一直挂在那儿等下一次别的消息顺手重画。
            if app.clipboard_open {
                kinds.push(Kind::Clipboard);
            }
            if kinds.is_empty() {
                Dirty::None
            } else {
                Dirty::These(kinds)
            }
        }
        Message::Job(crate::jobs::Job::PdfRendered { token, .. }) => app
            .windows
            .iter()
            .find(|model| {
                model
                    .content
                    .preview()
                    .is_some_and(|preview| preview.wants(*token))
            })
            .map(|model| Dirty::one(Kind::Window(model.id)))
            .unwrap_or(Dirty::None),
        Message::Job(crate::jobs::Job::PdfTextExtracted { token, .. }) => app
            .windows
            .iter()
            .find(|model| {
                model
                    .content
                    .preview()
                    .is_some_and(|preview| preview.wants_text(*token))
            })
            .map(|model| Dirty::one(Kind::Window(model.id)))
            .unwrap_or(Dirty::None),
        // 复制/解压/清倒的结果只改发起它的访达窗；失败时才多一张通知。
        Message::Job(crate::jobs::Job::FileOpDone { token, result, .. }) => {
            // 桌面图标和壁纸同在一块表面：文件操作可能落到 ~/Desktop，
            // 这块也要带上（低频动作，不心疼）。
            let mut kinds = vec![Kind::Wallpaper, Kind::Desktop];
            if let Some(model) = app.windows.iter().find(|model| {
                model
                    .content
                    .finder()
                    .is_some_and(|finder| finder.wants_op(*token))
            }) {
                kinds.push(Kind::Window(model.id));
            }
            if result.is_err() {
                kinds.push(Kind::Notification);
            }
            Dirty::These(kinds)
        }
        Message::Job(crate::jobs::Job::UpdateProgress { .. }) => Dirty::These(
            app.windows
                .iter()
                .filter(|model| {
                    model
                        .content
                        .settings()
                        .is_some_and(|settings| settings.pane == crate::apps::settings::Pane::SoftwareUpdate)
                })
                .map(|model| Kind::Window(model.id))
                .collect(),
        ),
        // 其余后台任务回来可能改了 Finder 列表 / 安装进度 / 更新卡片；
        // 窗口 id 藏在结果里，这里不拆，除壁纸外全画（低频，不是每帧）。
        Message::Job(_) => Dirty::AllButWallpaper,
        // 轮询本身什么都没变——真取到任务会再发一条 `Job`
        Message::PollJobs => Dirty::None,
        // 跨应用拖放：落盘可能改了 Finder 列表、桌面图标，还会弹一条通知
        // （桌面图标和壁纸同一块表面，保守全画；拖放是低频动作）。
        Message::Dropped { .. } => Dirty::All,
        // 自动隐藏：Dock 表面要增删/重建，壁纸不动。
        Message::DockEdge(_) => Dirty::AllButWallpaper,
        // 打开设置窗口可能新建一块 Window 表面，壁纸不动。
        Message::OpenRecordingSettings | Message::OpenPrivacySettings => Dirty::AllButWallpaper,
        // niri：概览开着时 Dock 收起（场景里会少一块表面，sync 负责删）；
        // 真实窗口的外挂标题栏跟着一起收（它们的窗口在概览里被缩放，标题栏不会）
        Message::Niri(aqua_niri::Event::Overview(open)) => {
            if app.niri.overview == *open {
                Dirty::None
            } else {
                let mut kinds: Vec<Kind> = app
                    .niri
                    .windows
                    .iter()
                    .map(|window| Kind::Frame(window.id))
                    .collect();
                kinds.push(Kind::Dock);
                Dirty::These(kinds)
            }
        }
        // 键盘布局换了：只有菜单栏右侧的 IME 指示要重画
        Message::Niri(aqua_niri::Event::Layouts(_))
        | Message::Niri(aqua_niri::Event::LayoutSwitched(_)) => Dirty::one(Kind::Menubar),
        // 输出变了：可能多一块屏（多出壁纸/菜单栏表面），也可能分辨率变了
        // （视口跟着主屏走，Dock 居中、窗口夹取全都要重算）。这种事一辈子碰不到
        // 几次，直接全画，别去算哪几块脏。
        Message::Niri(aqua_niri::Event::Outputs(_)) => Dirty::All,
        // 工作区换了：窗口菜单里的勾选、概览底部工作区条的高亮都要跟着变。
        Message::Niri(
            aqua_niri::Event::Workspaces(_)
            | aqua_niri::Event::WorkspaceActivated { .. }
            | aqua_niri::Event::WorkspaceUrgency { .. }
            | aqua_niri::Event::WorkspaceActiveWindow { .. },
        ) => Dirty::These(vec![Kind::Menubar, Kind::WorkspaceBar]),
        Message::Niri(aqua_niri::Event::Connected { .. }) => Dirty::None,
        // 真实窗口的事件：只重画标题栏（每条 1600×40，比任何一块窗口都便宜）。
        // 几何变化（`WindowLayouts`）连像素都不用重画——位置是 margin 的事，
        // 缓冲原样留着，`sync` 只发一条 `Relayout`。
        Message::Niri(aqua_niri::Event::WindowLayouts(_)) => Dirty::None,
        // 取色成功会往通知栈里插一条「已复制」；通知中心开着时也要重画列表。
        Message::Niri(aqua_niri::Event::ColorPicked(_)) => {
            Dirty::These(vec![Kind::Notification, Kind::ControlCenter])
        }
        Message::Niri(
            aqua_niri::Event::Windows(_)
            | aqua_niri::Event::WindowChanged(_)
            | aqua_niri::Event::WindowClosed(_)
            | aqua_niri::Event::WindowFocus(_),
        ) => Dirty::These(
            app.niri
                .windows
                .iter()
                .map(|window| Kind::Frame(window.id))
                .collect(),
        ),
        // 用户点了一扇真实窗口：内置窗口的「前台」标记要让出去，
        // 所有窗口的标题栏 / 标题栏颜色都要跟着重画。
        Message::Niri(aqua_niri::Event::AquaWindowClicked(_)) => {
            let mut kinds: Vec<Kind> = app
                .niri
                .windows
                .iter()
                .map(|window| Kind::Frame(window.id))
                .collect();
            kinds.extend(app.windows.iter().map(|window| Kind::Window(window.id)));
            Dirty::These(kinds)
        }
        Message::Niri(_) => Dirty::None,
        Message::Keyboard(event) => {
            use iced::keyboard::Event;
            if matches!(
                event,
                Event::ModifiersChanged(_) | Event::KeyReleased { .. }
            ) {
                // 监视器里的 ⌘ 松开 = 确认切换，会撤掉整层切换器；
                // 其它修饰键/释放不改像素。
                return if app.switcher.is_open() {
                    Dirty::AllButWallpaper
                } else {
                    Dirty::None
                };
            }

            if app.session == crate::app::Session::Locked {
                Dirty::one(Kind::Session)
            } else if app.switcher.is_open() {
                Dirty::AllButWallpaper
            } else if app.cc_open || app.nc_open {
                Dirty::These(vec![Kind::ControlCenter, Kind::Notification])
            } else if app.shortcut_recording.is_some()
                || app.print.is_some()
                || app.connect.is_some()
                || app.access.is_some()
                || app.chooser.is_some()
            {
                Dirty::AllButWallpaper
            } else if app.spotlight_open {
                Dirty::one(Kind::Spotlight)
            } else if app.desktop_keyboard_active() {
                Dirty::These(vec![Kind::Wallpaper, Kind::Desktop, Kind::Menubar])
            } else {
                app.windows
                    .iter()
                    .find(|model| model.id == app.focused)
                    .map(|model| Dirty::one(Kind::Window(model.id)))
                    .unwrap_or(Dirty::None)
            }
        }
        // 切换器开合 / 高亮移动：只影响窗口与浮层，不必重画壁纸
        Message::SwitchStep { .. }
        | Message::SwitchPick(_)
        | Message::SwitchCommit
        | Message::SwitchCancel => Dirty::AllButWallpaper,
        // 快捷键录制 / 改键会重画设置页与菜单角标，壁纸不动
        Message::ShortcutRecord(_)
        | Message::ShortcutCaptured(_)
        | Message::ShortcutClear(_)
        | Message::ShortcutReset => Dirty::AllButWallpaper,

        Message::DockHover(x) => {
            // 值没变就别画：指针在 Dock 上停着时 iced 会反复重发同一条 hover，
            // 每条都画一遍 1232×129 的玻璃条（串口里一条拖拽路径上有上千次
            // `paint Dock`）。放大本身只跟 x 有关，x 不变、画面就不变。
            //
            // 但「拖出 Dock」这一下必须画：`x == None` 且拖动已经过阈值时，
            // Dock 上要长出「移出程序坞」的提示。
            let arming = app
                .dock_drag
                .as_ref()
                .is_some_and(|drag| drag.moved && drag.removing);
            if app.dock_hover == *x && !arming {
                return Dirty::None;
            }
            Dirty::one(Kind::Dock)
        }
        // 动画的每一帧都只影响 Dock 那一块表面
        Message::DockAnimTick => Dirty::one(Kind::Dock),
        Message::WindowAnimTick => {
            let dock_changed = app.windows.iter().any(|model| {
                model.anim.moving() && (model.anim.minimizing() || model.anim.closing())
            });
            if dock_changed {
                Dirty::one(Kind::Dock)
            } else {
                Dirty::None
            }
        }
        // 气泡到点露出来的那一帧才画；等待期间每 16ms 一帧不重画（见 `dock::BUBBLE_DELAY`）
        Message::DockBubbleTick => match app.dock_bubble_at {
            Some((_, since))
                if app.dock_bubble.is_none() && since.elapsed() >= crate::dock::BUBBLE_DELAY =>
            {
                Dirty::one(Kind::Dock)
            }
            _ => Dirty::None,
        },
        // 点 Dock 会启动/唤起应用：Dock 的指示点、窗口层、浮层都可能变
        Message::DockPressed(_) => Dirty::AllButWallpaper,
        // 点窗口卡：收起气泡 + 还原/置顶窗口
        Message::DockWindowFocus(_) => Dirty::AllButWallpaper,

        Message::DismissNotification(_)
        | Message::NotifyHover(_)
        | Message::NotifyPress(_)
        | Message::NotifySwipe(_, _)
        | Message::NotifySwipeDelta(_)
        | Message::NotifyRelease(_) => Dirty::one(Kind::Notification),

        // 菜单栏自己的高亮（标题悬停、指针位置）。菜单开着时横移 = 换菜单：
        // 面板的内容和位置都变了，得连 Menu 一起画——只画菜单栏会留一张旧面板在那儿。
        Message::HoverTitle(index) => {
            if app.hover_title == *index {
                return Dirty::None;
            }
            let mut dirty = vec![Kind::Menubar];
            if app.open_menu.is_some() {
                dirty.push(Kind::Menu);
            }
            Dirty::These(dirty)
        }
        // 多屏：悬停到另一块屏的菜单栏标题上，菜单会跟过去，两块屏都要重画
        Message::HoverTitleOn(output, index) => {
            let moved = app.menu_output != *output && app.open_menu.is_some();
            if app.hover_title == Some(*index) && !moved {
                return Dirty::None;
            }
            let kind = if *output == 0 {
                Kind::Menu
            } else {
                Kind::MenuOn(*output)
            };
            let menu_bar = if *output == 0 {
                Kind::Menubar
            } else {
                Kind::MenubarOn(*output)
            };
            let mut dirty = vec![menu_bar, kind];
            if app.open_menu.is_some() {
                dirty.push(Kind::Menu);
                dirty.push(Kind::Menubar);
            }
            Dirty::These(dirty)
        }
        Message::MenubarPointer(_) => Dirty::one(Kind::Menubar),
        Message::HoverStatus(index) => {
            if app.hover_status == *index {
                Dirty::None
            } else {
                Dirty::one(Kind::Menubar)
            }
        }
        // 红绿灯字形只画在那一扇窗的标题栏上
        Message::HoverTraffic(id, inside) => {
            if app.hover_traffic == inside.then_some(*id) {
                Dirty::None
            } else {
                Dirty::one(Kind::Window(*id))
            }
        }

        // 开合菜单：标题高亮在菜单栏，面板在下拉菜单表面
        Message::ToggleMenu(_) => Dirty::These(vec![Kind::Menubar, Kind::Menu]),
        Message::ToggleMenuOn(output, _) => {
            let menu_bar = if *output == 0 {
                Kind::Menubar
            } else {
                Kind::MenubarOn(*output)
            };
            let menu = if *output == 0 {
                Kind::Menu
            } else {
                Kind::MenuOn(*output)
            };
            // 主屏的下拉菜单也要画：从副屏切回主屏时它得跟着出现/消失
            Dirty::These(vec![menu_bar, menu, Kind::Menubar, Kind::Menu])
        }

        // 菜单项悬停只影响面板自己
        Message::HoverMenuItem(_) => Dirty::one(Kind::Menu),
        // 二级菜单：悬停只改它自己；按下会执行命令并收菜单，保守全画
        Message::HoverSubmenu(_) => Dirty::one(Kind::Submenu),
        Message::SubmenuPressed(_) => Dirty::All,

        // 按下菜单项 = 关菜单 + 执行命令（动窗口 / 开窗 / 置顶），保守全画
        Message::MenuItemPressed(_) => Dirty::All,

        // 控制中心开合会让通知让位（`scene` 里就是这么写的）
        Message::ToggleControlCenter => Dirty::These(vec![Kind::ControlCenter, Kind::Notification]),
        // 通知中心同样占用右上角表面；清空通知还要重画通知栈
        Message::ToggleNotificationCenter => {
            Dirty::These(vec![Kind::ControlCenter, Kind::Notification])
        }
        Message::ClearNotifications => Dirty::These(vec![Kind::ControlCenter, Kind::Notification]),

        // 控制中心的开关与滑杆改它自己；音量/亮度还要弹 OSD。
        Message::ControlCenterToggle(_) | Message::ControlCenterFocusStep(_) => {
            Dirty::one(Kind::ControlCenter)
        }
        Message::NotificationFocusStep(_) => Dirty::one(Kind::ControlCenter),
        // 展开列表会改面板高度，表面要重新量；列表里的动作会改桥状态。
        // 这些都不动壁纸。
        Message::ControlCenterExpand(_)
        | Message::ControlCenterWifi(_)
        | Message::ControlCenterBluetooth(_)
        | Message::ControlCenterVpn(_)
        | Message::ControlCenterOutput(_) => Dirty::AllButWallpaper,
        // 状态格面板是独立表面：开/关要增删表面，面板里的动作会改桥状态。
        Message::StatusMenu(_) => Dirty::AllButWallpaper,
        Message::StatusMenuMsg(_) => Dirty::AllButWallpaper,
        Message::OpenSettingsPane(_) => Dirty::AllButWallpaper,
        Message::BrightnessChanged(_) | Message::VolumeChanged(_) => {
            // 没有背光时亮度就是那张黑纱的透明度，Dim 表面必须一起重画，
            // 否则滑杆动了、屏幕没变（副屏最多两张，多报几个 Kind 不会报错：
            // `Dirty::to_commands` 只挑真实存在的那几块）。
            Dirty::These(vec![
                Kind::ControlCenter,
                Kind::Osd,
                Kind::Dim,
                Kind::DimOn(0),
                Kind::DimOn(1),
            ])
        }
        // 静音/媒体键会改控制中心图标，也可能触发 OSD；保守重画桌面
        Message::ToggleMute
        | Message::MediaPlayPause
        | Message::MediaNext
        | Message::MediaPrevious
        | Message::MediaStop => Dirty::AllButWallpaper,
        // 概览里的工作区条：点了之后高亮会跟着 niri 的 Workspaces 事件变，
        // 先把整条工作区条重画一遍（它只有几十像素高）。
        Message::WorkspacePress(_) => Dirty::one(Kind::WorkspaceBar),
        Message::NotificationAction(_, _) => {
            Dirty::These(vec![Kind::Notification, Kind::ControlCenter])
        }
        // 服务层的事件两头都要动：菜单栏的 Wi-Fi / 电池格，控制中心的真值
        // 服务层的事件两头都要动：菜单栏的 Wi-Fi / 电池格，控制中心的真值。
        // 托盘、polkit、启动器索引、剪贴板各有自己的表面，按事件分派，
        // 免得「插了个 U 盘」把授权卡片和剪贴板浮层也重画一遍。
        Message::Bridge(event) => match event {
            aqua_bridge::Event::Tray(_) => {
                let mut kinds = vec![Kind::Menubar];
                // 托盘菜单开着时，快照会原位替换 `context.items`；
                // 不把 ContextMenu 标脏，内容只会在内存里变、表面不重画。
                if app.tray_context.is_some() && app.context.is_some() {
                    kinds.push(Kind::ContextMenu);
                }
                Dirty::These(kinds)
            }
            // 应用菜单换了：主副屏的标题都要重画；旧下拉如果被收起，
            // 菜单表面也要跟着消失。
            aqua_bridge::Event::AppMenu(_) => {
                let mut kinds = vec![Kind::Menubar, Kind::Menu];
                for index in 1..app.niri.outputs.len() {
                    kinds.push(Kind::MenubarOn(index as u8));
                    kinds.push(Kind::MenuOn(index as u8));
                }
                Dirty::These(kinds)
            }
            aqua_bridge::Event::Polkit(_) | aqua_bridge::Event::PolkitFailed(_) => {
                Dirty::These(vec![Kind::Modal, Kind::Menubar])
            }
            aqua_bridge::Event::Clipboard(_) | aqua_bridge::Event::ClipboardSnippets(_) => {
                Dirty::one(Kind::Clipboard)
            }
            aqua_bridge::Event::Lyrics(_) => {
                let mut kinds = vec![Kind::ControlCenter];
                if app.session == crate::app::Session::Locked {
                    kinds.push(Kind::Session);
                }
                Dirty::These(kinds)
            }
            // 锁屏认证结果：成功要把整块锁屏表面撤掉，不能只重画菜单栏。
            aqua_bridge::Event::Auth(_) => Dirty::AllButWallpaper,
            aqua_bridge::Event::Apps(_) => Dirty::These(vec![Kind::Spotlight, Kind::Launchpad]),
            // 暂存架快照会变：拖进来的文件由服务层收下，回包晚一步，
            // 只重画开着的暂存架窗口，别让整块桌面跟着抖一下。
            aqua_bridge::Event::Shelf(_) => {
                let shelves: Vec<u64> = app
                    .windows
                    .iter()
                    .filter(|window| matches!(window.content, crate::apps::Content::Shelf(_)))
                    .map(|window| window.id)
                    .collect();
                if shelves.is_empty() {
                    Dirty::None
                } else {
                    Dirty::These(shelves.into_iter().map(Kind::Window).collect())
                }
            }
            // 抑制剂只改 App 里的下一轮空闲判定，屏幕像素这一秒不变。
            aqua_bridge::Event::Inhibitors(_) => Dirty::None,
            // 亮度回读：媒体键/其它客户端改了亮度时外壳只能靠这条事件知道。
            // 没有背光的机器上它还要重画那块黑纱，所以比别的服务事件多两块。
            aqua_bridge::Event::Brightness(_) => Dirty::These(vec![
                Kind::Menubar,
                Kind::ControlCenter,
                Kind::Osd,
                Kind::Dim,
                Kind::DimOn(0),
                Kind::DimOn(1),
            ]),
            _ => {
                let mut kinds = vec![
                    Kind::Menubar,
                    Kind::ControlCenter,
                    Kind::Notification,
                    Kind::Osd,
                ];
                // 设置窗口里展示的 Wi-Fi/蓝牙/声音/电池/录屏都来自桥事件；
                // 不重画窗口的话，命令发出去了但界面一直停在旧快照。
                for window in &app.windows {
                    if matches!(window.content, crate::apps::Content::Settings(_)) {
                        kinds.push(Kind::Window(window.id));
                    }
                }
                Dirty::These(kinds)
            }
        },

        // Spotlight：打开、输入、结果上下移动都只动它自己
        Message::ToggleSpotlight | Message::QueryChanged(_) => Dirty::one(Kind::Spotlight),

        // ↑↓：Spotlight 开着动结果，菜单开着动菜单项，都没开就挪 Finder 的选中行
        Message::SelectionMove(_) => {
            if app.spotlight_open {
                Dirty::one(Kind::Spotlight)
            } else if app.context.is_some() {
                Dirty::one(Kind::ContextMenu)
            } else if app.open_menu.is_some() {
                Dirty::one(Kind::Menu)
            } else if app.focused_kind() == crate::apps::Kind::Finder {
                Dirty::one(Kind::Window(app.focused))
            } else {
                Dirty::None
            }
        }

        // Home / End / Page：只挪访达的选中行
        Message::SelectionEdge(_) | Message::SelectionPage(_) => {
            if app
                .windows
                .iter()
                .any(|model| model.id == app.focused && model.content.finder().is_some())
            {
                Dirty::one(Kind::Window(app.focused))
            } else {
                Dirty::None
            }
        }
        // ←→：换菜单，菜单栏的高亮和面板一起变
        Message::SelectionStep(_) => {
            if app.open_menu.is_some() && !app.spotlight_open {
                Dirty::These(vec![Kind::Menubar, Kind::Menu])
            } else if app
                .windows
                .iter()
                .any(|model| model.id == app.focused && model.content.finder().is_some())
            {
                // 访达里 ←→ 会挪格 / 上卷 / 进目录
                Dirty::one(Kind::Window(app.focused))
            } else {
                Dirty::None
            }
        }

        // 回车：Spotlight 打开应用，菜单执行命令——两件事都可能开窗、动窗口层，保守全画。
        // 没选中任何项时 `App` 不会收菜单，这里也不该重画。
        Message::SelectionAccept => {
            if app.spotlight_open {
                Dirty::AllButWallpaper
            } else if (app.open_menu.is_some() || app.context.is_some()) && app.hover_item.is_some()
            {
                Dirty::AllButWallpaper
            } else if app
                .windows
                .iter()
                .any(|model| model.id == app.focused && model.content.finder().is_some())
            {
                // 访达里回车 = 重命名，会把列表行换成输入框
                Dirty::one(Kind::Window(app.focused))
            } else {
                Dirty::None
            }
        }
        Message::SpotlightHover(_) => {
            if app.spotlight_open {
                Dirty::one(Kind::Spotlight)
            } else {
                Dirty::None
            }
        }

        // 点某条结果会打开应用，保守全画；关着就什么都不做
        Message::SpotlightPick(_) => {
            if app.spotlight_open {
                Dirty::AllButWallpaper
            } else {
                Dirty::None
            }
        }

        // 点桌面只在真关掉了什么东西时才重画：桌面上随便点一下不该整屏闪
        Message::BackgroundPressed => {
            if app.open_menu.is_some()
                || app.cc_open
                || app.nc_open
                || app.spotlight_open
                || app.clipboard_open
                || app.context.is_some()
            {
                Dirty::AllButWallpaper
            } else {
                Dirty::None
            }
        }

        // 右键菜单开合：菜单栏高亮不一定变，但菜单表面肯定变
        // 右键菜单只多一块表面；顺手把菜单栏高亮/Dock 按下态补一下即可
        Message::DockContext(_) | Message::DesktopContext(_, _) => {
            Dirty::These(vec![Kind::Menubar, Kind::Dock, Kind::ContextMenu])
        }

        // Dock 叠放：开、关、换分组都会增删整块表面；悬停只重画面板。
        Message::DockStackOpen(_) | Message::DockStackBy(_) | Message::DockStackClose => {
            Dirty::AllButWallpaper
        }
        Message::DockStackHover(_) => Dirty::one(Kind::DockStack),

        // 启动台/强制退出/会话页面都是整屏，进来出去都要整屏重画
        Message::ToggleLaunchpad
        | Message::LaunchpadPick(_)
        | Message::SessionClick
        | Message::Run(_) => Dirty::AllButWallpaper,

        // 搜索框输入只改面板自己
        Message::LaunchpadQuery(_) => Dirty::one(Kind::Launchpad),

        // 按下图标只是记拖拽候选，画面不变；翻页 / 开关文件夹要重画面板
        Message::LaunchpadPress(_) => Dirty::None,
        Message::LaunchpadPage(_)
        | Message::LaunchpadFolderOpen(_)
        | Message::LaunchpadFolderClose
        | Message::LaunchpadFolderRenameStart
        | Message::LaunchpadFolderRenameChanged(_)
        | Message::LaunchpadFolderRenameCommit
        | Message::LaunchpadFolderRenameCancel
        | Message::LaunchpadFolderDissolve
        | Message::LaunchpadFolderRemoveApp(_) => Dirty::one(Kind::Launchpad),

        // 应用内容：窗口层、标题、状态栏都在这扇窗里，只画那一扇
        // 指针在窗口里移动只更新悬停 / 拖拽的中间状态，不改像素；
        // 只有正按着列宽 / 侧栏 / 标签页拖的时候才改布局，要画这一扇窗。
        Message::Finder(id, crate::apps::finder::Msg::PointerMove(..)) => {
            let dragging = app
                .windows
                .iter()
                .find(|model| model.id == *id)
                .and_then(|model| model.content.finder())
                .is_some_and(|finder| finder.is_dragging());
            if dragging {
                Dirty::one(Kind::Window(*id))
            } else {
                Dirty::None
            }
        }
        Message::Finder(_, crate::apps::finder::Msg::SpringEnter(_))
        | Message::Finder(_, crate::apps::finder::Msg::SpringLeave(_))
        | Message::Finder(_, crate::apps::finder::Msg::DragEnter)
        | Message::Finder(_, crate::apps::finder::Msg::DragLeave) => Dirty::None,
        // 悬停计时到点才真正跳目录：只改这一扇窗，别把壁纸和整桌都带上。
        Message::Finder(id, crate::apps::finder::Msg::SpringFire(_)) => {
            Dirty::one(Kind::Window(*id))
        }

        // 第一次点进一扇没聚焦的窗口：App 会把它置顶（`raise`），
        // z 序变了，只画这扇窗会留下旧的前后关系，必须整屏重画。
        Message::Finder(id, _)
        | Message::Settings(id, _)
        | Message::Editor(id, _)
        | Message::Preview(id, _)
        | Message::Screenshot(id, _)
        | Message::Calc(id, _)
        | Message::Calendar(id, _)
        | Message::Photos(id, _)
        | Message::Notes(id, _)
        | Message::Emoji(id, _)
        | Message::Shelf(id, _)
            if app.focused != *id =>
        {
            // 会置前：窗口层重建时每扇窗都会被重画，这里只补菜单栏和 Dock
            Dirty::These(vec![Kind::Menubar, Kind::Dock])
        }

        // Finder 右键会新开一块右键菜单表面：只画窗口的话菜单只建不画
        Message::Finder(id, crate::apps::finder::Msg::Context(_)) => {
            Dirty::These(vec![Kind::Window(*id), Kind::ContextMenu])
        }

        Message::Settings(id, msg) => {
            use crate::apps::settings::Msg;
            match msg {
                // 主题 / 强调色 / 壁纸 / 语言：所有表面都可能变
                Msg::SetAppearance(_)
                | Msg::SetAccent(_)
                | Msg::SetWallpaper(_)
                | Msg::SetCustomWallpaper(_)
                | Msg::SetLanguage(_)
                | Msg::Reset => Dirty::All,
                // 高对比度 / 降低透明度：桌面图标文字也在壁纸那块表面里
                Msg::ToggleHighContrast(_) | Msg::ToggleReduceTransparency(_) => Dirty::All,
                // Dock 自己的尺寸 / 位置 / 固定项：Dock + 设置窗口
                Msg::ToggleMagnify(_)
                | Msg::ToggleReduceMotion(_)
                | Msg::SetDockScale(_)
                | Msg::ToggleDockAutohide(_)
                | Msg::SetDockPosition(_)
                | Msg::DockPin(_, _)
                | Msg::DockMove(_, _)
                | Msg::DockReset => Dirty::These(vec![Kind::Window(*id), Kind::Dock]),
                // 菜单栏上的时钟 / 天气 / 账户名 / 录屏指示 / 电源
                Msg::ToggleClock(_)
                | Msg::ToggleHidden(_)
                | Msg::ToggleWeather(_)
                | Msg::ToggleCaffeine(_)
                | Msg::SaveDisplayName
                | Msg::ToggleRecording
                | Msg::TogglePauseRecording
                | Msg::SetPowerMode(_)
                | Msg::SetTimezone(_)
                | Msg::SyncTime
                | Msg::ToggleNtp(_)
                | Msg::NtpServerChanged(_)
                | Msg::ApplyNtpServer
                | Msg::ManualTimeChanged(_)
                | Msg::ApplyManualTime => Dirty::These(vec![Kind::Window(*id), Kind::Menubar]),
                // 声音 / 蓝牙：控制中心开着时那几张卡也要跟着变
                Msg::SelectSink(_)
                | Msg::SelectSource(_)
                | Msg::SetInputVolume(_)
                | Msg::ToggleInputMute
                | Msg::ScanBluetooth
                | Msg::SelectBluetooth(_)
                | Msg::ConnectBluetooth
                | Msg::DisconnectBluetooth
                | Msg::ForgetBluetooth => {
                    Dirty::These(vec![Kind::Window(*id), Kind::ControlCenter])
                }
                _ => Dirty::one(Kind::Window(*id)),
            }
        }

        Message::Finder(id, _)
        | Message::Editor(id, _)
        | Message::Preview(id, _)
        | Message::Screenshot(id, _)
        | Message::Calc(id, _)
        | Message::Calendar(id, _)
        | Message::Photos(id, _)
        | Message::Notes(id, _)
        | Message::Emoji(id, _)
        | Message::Shelf(id, _) => Dirty::one(Kind::Window(*id)),

        // 粘贴是异步回来的，落点还是当前窗口
        Message::PasteText(_) => Dirty::one(Kind::Window(app.focused)),

        // 截图画布的原始指针：只重画那扇窗。

        // 真实窗口的标题栏：按下/拖动只改窗口位置（niri 那边的事），
        // 外壳自己的像素一个都不变；红黄绿的效果由随后的事件回来驱动重画。
        Message::FramePress(_, _, _) | Message::FrameDrag(_, _, _) | Message::FrameAction(_, _) => {
            Dirty::None
        }

        // 浮层面板留白上的一下点击：吃掉就好，画面不变
        Message::Nothing => Dirty::None,

        // 指针位置只改窗口的 margin，**不改像素**：窗口是一块独立的 layer surface，
        // 挪位置交给合成器（`Relayout`），窗口自己的缓冲原样留着就行。
        // 以前这里返回 `Dirty::All`，拖一下鼠标就把壁纸 + 菜单栏 + Dock + 所有窗口
        // 全部重画一遍（软件渲染下每帧几十上百毫秒），真机表现就是「拖拽卡死」。
        // 缩放会把表面尺寸改大/改小，那种情况由 `Engine` 按「尺寸变了」补一帧，
        // 只补被缩放的那扇窗，仍然不用整屏重画。
        Message::DesktopPointer(_, _) => {
            // 桌面图标自由摆放：坐标已经写进模型，必须重画图标层才能跟手。
            // 窗口拖拽仍然交给合成器挪表面，不在这里重画。
            if app
                .desktop_icon_drag
                .as_ref()
                .is_some_and(|drag| drag.moved)
            {
                Dirty::These(vec![Kind::Wallpaper, Kind::Desktop])
            } else {
                Dirty::None
            }
        }
        // 拖拽/缩放的每一小步位移：和绝对坐标一样，只改 margin 不改像素
        Message::DesktopPointerDelta(_, _) => {
            if app
                .desktop_icon_drag
                .as_ref()
                .is_some_and(|drag| drag.moved)
            {
                Dirty::These(vec![Kind::Wallpaper, Kind::Desktop])
            } else {
                Dirty::None
            }
        }

        // 松手只是结束手势，画面没有任何变化：拖拽中像素一直是好的，
        // 缩放后的最后一帧也由 `Engine::resized` 按尺寸补上了。
        // 启动台拖放例外：布局（顺序 / 文件夹）在松手时变了，面板要重画。
        // 桌面图标拖动松手要把最后一格落点画出来。
        Message::DragEnd => {
            if app.launchpad_drag.is_some() {
                Dirty::one(Kind::Launchpad)
            } else if app
                .desktop_icon_drag
                .as_ref()
                .is_some_and(|drag| drag.moved)
            {
                Dirty::These(vec![Kind::Wallpaper, Kind::Desktop])
            } else if app
                .dock_drag
                .as_ref()
                .is_some_and(|drag| drag.moved && drag.removing)
            {
                Dirty::These(vec![Kind::Dock, Kind::Wallpaper, Kind::Desktop])
            } else {
                Dirty::None
            }
        }

        // 指针在窗口里移动只更新悬停 / 拖拽的中间状态，不改像素；
        // spring-loading 的 enter/leave 也只是记一个时间点。
        Message::Finder(_, crate::apps::finder::Msg::PointerMove(..))
        | Message::Finder(_, crate::apps::finder::Msg::SpringEnter(_))
        | Message::Finder(_, crate::apps::finder::Msg::SpringLeave(_))
        | Message::Finder(_, crate::apps::finder::Msg::DragEnter)
        | Message::Finder(_, crate::apps::finder::Msg::DragLeave) => Dirty::None,

        // 点窗口/点标题栏：三种消息（外框的 FocusWindow、内容区的 WindowActivate、
        // 标题栏的 WindowPress）分开算，别一律整屏。
        Message::FocusWindow(id) | Message::WindowPress(id) | Message::WindowActivate(id) => {
            let top = app.windows.last().map(|model| model.id);
            let overlays = app.open_menu.is_some()
                || app.cc_open
                || app.nc_open
                || app.spotlight_open
                || app.context.is_some();

            if top == Some(*id) && app.focused == *id && !overlays {
                // 点的是本来就最前、已经聚焦的窗口：一个像素都不用动
                Dirty::None
            } else if top == Some(*id) {
                // 只换焦点/收浮层：菜单栏的应用名与标题高亮、两扇窗的标题栏
                let mut dirty = vec![Kind::Menubar, Kind::Window(*id)];
                if app.focused != *id {
                    dirty.push(Kind::Window(app.focused));
                }
                Dirty::These(dirty)
            } else {
                // 置前会重建整个窗口层，重建本身就把每扇窗画了；这里只补菜单栏
                Dirty::These(vec![Kind::Menubar])
            }
        }

        // 只有换深浅色才真的要重画壁纸（它是 1600×900 的 cover 图，一帧 108ms）
        Message::ToggleTheme => Dirty::All,
        // 防休眠会影响苹果菜单的勾、设置页的开关和压暗层，壁纸不动。
        Message::ToggleCaffeine => Dirty::AllButWallpaper,
        // 控制通道的命令在一行里可能改任何状态（锁屏、开 Spotlight、开关 DND…），
        // 解析后的内层消息不会再经过这里，所以整屏重画。
        Message::Ipc(_) | Message::IpcRequest(_, _) => Dirty::All,

        // 托盘：左键激活可能拉起应用的窗口，保守一点整屏（除壁纸）；
        // 右键只是弹一块菜单表面。
        Message::TrayPressed(_) => Dirty::AllButWallpaper,
        Message::TrayContext(_) => Dirty::These(vec![Kind::Menubar, Kind::ContextMenu]),
        Message::HoverTray(index) => {
            if app.hover_tray == *index {
                Dirty::None
            } else {
                Dirty::one(Kind::Menubar)
            }
        }

        // 授权卡片：打字只改卡片自己；提交/取消会让整块表面消失或换成确认框
        Message::PolkitInput(_) => {
            if app.polkit.is_some() {
                Dirty::one(Kind::Modal)
            } else {
                Dirty::None
            }
        }
        Message::PolkitSubmit | Message::PolkitCancel => Dirty::AllButWallpaper,

        // 锁屏：打字只改会话页；提交/认证结果会让整页消失（回到桌面）
        Message::LockInput(_) => {
            if app.session == crate::app::Session::Locked {
                Dirty::one(Kind::Session)
            } else {
                Dirty::None
            }
        }
        Message::LockSubmit | Message::SessionAuth(_) => Dirty::AllButWallpaper,

        // 剪贴板浮层：开合会增删表面；点一条/清空只改浮层内容
        Message::ToggleClipboard => Dirty::AllButWallpaper,
        Message::ClipboardPick(_)
        | Message::ClipboardMove(_)
        | Message::ClipboardClear
        | Message::ClipboardQuery(_)
        | Message::ClipboardPin(_)
        | Message::ClipboardPickSnippet(_)
        | Message::ClipboardUnpin(_)
        | Message::ClipboardHover(_)
        | Message::ClipboardScrolled(_) => Dirty::one(Kind::Clipboard),

        // 文件选择面板：单独一块 `Modal` 表面（和 polkit 同档），只重画它自己。
        Message::ChooserSelect(_)
        | Message::ChooserActivate(_)
        | Message::ChooserMove(_)
        | Message::ChooserScrolled(_)
        | Message::ChooserUp
        | Message::ChooserName(_)
        | Message::ChooserChar(_)
        | Message::ChooserBackspace
        | Message::ChooserToggle
        | Message::ChooserFilter(_)
        | Message::ChooserSearchFocus
        | Message::ChooserSearchChar(_)
        | Message::ChooserSearchBackspace
        | Message::ChooserSearchClear
        | Message::ChooserNewFolder
        | Message::ChooserPlace(_)
        | Message::ChooserBack
        | Message::ChooserReplace
        | Message::ChooserConfirm
        | Message::ChooserCancel => Dirty::one(Kind::Modal),

        // portal `Access` 权限框：和文件面板同一块 `Modal` 表面。
        Message::AccessAllow | Message::AccessDeny | Message::AccessChoice(_, _) => {
            Dirty::one(Kind::Modal)
        }

        // 打印面板：选项只改卡片；取消会让整块表面消失。
        Message::PrintSelect(_) | Message::PrintCopies(_) | Message::PrintSubmit => {
            Dirty::one(Kind::Modal)
        }
        Message::PrintCancel => Dirty::AllButWallpaper,
        // 连接服务器：改输入只重画卡片；开/关会让 Modal 表面出现或消失。
        Message::ConnectAddress(_)
        | Message::ConnectUser(_)
        | Message::ConnectPassword(_)
        | Message::ConnectSubmit => Dirty::one(Kind::Modal),
        Message::ConnectOpen | Message::ConnectCancel => Dirty::AllButWallpaper,

        // 其余都会动窗口层或整体外观：Esc、换焦点、窗口操作。
        // 壁纸不动 → 走 AllButWallpaper，省掉最大的一笔。
        Message::Escape
        | Message::FocusArea(_)
        | Message::FocusCycle { .. }
        | Message::WindowResizePress(_, _)
        | Message::WindowAction(_, _)
        | Message::ToggleFullscreen
        | Message::ConfirmAccept
        | Message::ConfirmCancel
        | Message::ConfirmDiscard
        | Message::SpotlightReveal
        | Message::SpotlightCopyPath => Dirty::AllButWallpaper,

        // 新增消息默认整屏重画：漏画一帧比多画一帧难查得多。
        // 想让某条消息更省，就在上面给它单独一条最小脏区。
        _ => Dirty::All,
    }
}

/// 一块表面在合成器那边长什么样。
///
/// 尺寸直接用**表面框**（内容 + 投影外扩，已经夹在输出内），
/// 位置用 margin 表达——layer surface 只有锚点 + 留白，没有「坐标」。
pub fn spec_for(
    surface: &Surface,
    screens: &[Screen],
    dock_position: crate::config::DockPosition,
    // 当前聚焦的内置窗口 id（`App::focused`）。只有它拿 `OnDemand` 键盘，
    // 其余窗口是 `None`——合成器把 on-demand 焦点当成「最前面那扇」。
    focused: u64,
) -> SurfaceSpec {
    let rect = surface.rect;
    let (width, height) = rect.pixel_size();

    let mut spec = match surface.kind {
        // 铺满输出、最底层、不吃输入
        Kind::Wallpaper | Kind::WallpaperOn(_) => SurfaceSpec::wallpaper(namespaces::WALLPAPER),

        // Linux 合成模式：一整块可交互桌面，窗口/Dock/菜单栏/浮层都在里面。
        // 放 Bottom，压在壁纸（Background）之上，没有任何同层窗口需要重排。
        Kind::Desktop => SurfaceSpec {
            namespace: "aqua-desktop".to_string(),
            layer: Layer::Bottom,
            anchor: Anchor::TOP.union(Anchor::LEFT),
            margins: Margins {
                top: 0,
                right: 0,
                bottom: 0,
                left: 0,
            },
            exclusive: Exclusive::Ignore,
            keyboard: KeyboardInteractivity::OnDemand,
            size: Some((width, height)),
            output: None,
        },

        // 概览里的工作区导航条：底部居中、不占独占区、不吃键盘。
        // 只锚 BOTTOM 时合成器会水平居中，和 Dock 的摆法一致。
        Kind::WorkspaceBar => SurfaceSpec {
            namespace: "aqua-workspace-bar".to_string(),
            layer: Layer::Top,
            anchor: Anchor::BOTTOM,
            margins: Margins {
                top: 0,
                right: 0,
                bottom: (view_h() - (rect.y + rect.height)).round().max(0.0) as i32,
                left: 0,
            },
            exclusive: Exclusive::Ignore,
            keyboard: KeyboardInteractivity::None,
            size: Some((width, height)),
            output: None,
        },

        // 顶部通栏。菜单栏现在是全透明表面，不能再占 layer-shell 独占区：
        // 否则 niri 会把壁纸排在 34px 下面，顶部露出 background-color 黑条。
        // 窗口的 34px 顶部留白改由 niri 的 `layout.struts.top` 承担。
        // 菜单栏不吃键盘：它没有输入框，Esc 之类的快捷键由外壳统一处理。
        // 宽度显式给表面框：`top_bar` 默认 width=0 靠合成器拉伸，但 niri 会
        // 按首帧缓冲宽度（旧视口 1512）定下来，之后改内容宽度不会再 configure。
        Kind::Menubar | Kind::MenubarOn(_) => SurfaceSpec {
            keyboard: KeyboardInteractivity::None,
            size: Some((width, height)),
            exclusive: Exclusive::Ignore,
            ..SurfaceSpec::top_bar(namespaces::MENUBAR, height)
        },

        // Dock：贴边；底部横向，左右竖向；**不占独占区**
        Kind::Dock => {
            let position = dock_position;
            let (anchor, margins) = if position.is_vertical() {
                (
                    if position == crate::config::DockPosition::Right {
                        Anchor::RIGHT.union(Anchor::TOP)
                    } else {
                        Anchor::LEFT.union(Anchor::TOP)
                    },
                    Margins {
                        top: rect.y.round().max(0.0) as i32,
                        right: if position == crate::config::DockPosition::Right {
                            (view_w() - (rect.x + rect.width)).round().max(0.0) as i32
                        } else {
                            0
                        },
                        bottom: 0,
                        left: if position == crate::config::DockPosition::Left {
                            rect.x.round().max(0.0) as i32
                        } else {
                            0
                        },
                    },
                )
            } else {
                (
                    Anchor::BOTTOM,
                    Margins {
                        top: 0,
                        right: 0,
                        bottom: (view_h() - (rect.y + rect.height)).round().max(0.0) as i32,
                        left: 0,
                    },
                )
            };
            SurfaceSpec {
                namespace: namespaces::DOCK.to_string(),
                layer: Layer::Top,
                anchor,
                margins,
                exclusive: Exclusive::Ignore,
                keyboard: KeyboardInteractivity::None,
                size: Some((width, height)),
                output: None,
            }
        }

        // 自动隐藏的触发条：贴边一条 4px 的输入表面，不画像素。
        // 底部是整宽横条；左右停靠是整高一竖条。
        Kind::DockTrigger => {
            let position = dock_position;
            let (anchor, margins) = if position.is_vertical() {
                (
                    if position == crate::config::DockPosition::Right {
                        Anchor::RIGHT.union(Anchor::TOP)
                    } else {
                        Anchor::LEFT.union(Anchor::TOP)
                    },
                    Margins {
                        top: 0,
                        right: if position == crate::config::DockPosition::Right {
                            (view_w() - (rect.x + rect.width)).round().max(0.0) as i32
                        } else {
                            0
                        },
                        bottom: 0,
                        left: if position == crate::config::DockPosition::Left {
                            rect.x.round().max(0.0) as i32
                        } else {
                            0
                        },
                    },
                )
            } else {
                (
                    Anchor::BOTTOM.union(Anchor::LEFT),
                    Margins {
                        top: 0,
                        right: 0,
                        bottom: 0,
                        left: 0,
                    },
                )
            };
            SurfaceSpec {
                namespace: "aqua-dock-trigger".to_string(),
                layer: Layer::Top,
                anchor,
                margins,
                exclusive: Exclusive::Ignore,
                keyboard: KeyboardInteractivity::None,
                size: Some((width, height)),
                output: None,
            }
        }

        // 音量/亮度 OSD：贴底居中、在 Dock 之上；不接键盘/点击。
        Kind::Osd => SurfaceSpec {
            namespace: "aqua-osd".to_string(),
            layer: Layer::Top,
            anchor: Anchor::BOTTOM.union(Anchor::LEFT),
            margins: Margins {
                top: 0,
                right: 0,
                bottom: (view_h() - (rect.y + rect.height)).round().max(0.0) as i32,
                left: rect.x.round().max(0.0) as i32,
            },
            exclusive: Exclusive::Ignore,
            keyboard: KeyboardInteractivity::None,
            size: Some((width, height)),
            output: None,
        },

        // 通知：右上角浮层，不占位、不抢键盘。
        // 必须留在 Top 层而不是 Overlay：Overlay 会盖住菜单栏右侧的
        // 状态区（Wi‑Fi / 搜索 / 控制中心），让这些按钮点不到。
        // 同一层里菜单栏创建得比通知晚，仍然画在通知上面。
        Kind::Notification => SurfaceSpec {
            namespace: namespaces::NOTIFICATION.to_string(),
            layer: Layer::Top,
            anchor: Anchor::TOP.union(Anchor::RIGHT),
            margins: Margins {
                top: rect.y.round().max(0.0) as i32,
                right: (view_w() - (rect.x + rect.width)).round().max(0.0) as i32,
                bottom: 0,
                left: 0,
            },
            exclusive: Exclusive::Ignore,
            keyboard: KeyboardInteractivity::None,
            size: Some((width, height)),
            output: None,
        },

        // 窗口：暂时也用 layer surface（长期是 xdg-shell）。放 Bottom 层：
        // 压着壁纸、被 Dock/菜单栏/通知盖住，和现在的 z 序一致
        // 普通窗口挂 Bottom：真实窗口（niri 管的那层）在它之上，这是 macOS 的
        // 常规层级。截图工作台例外——它是覆盖全屏的工具窗，必须在合成器里
        // 压在真实窗口之上，否则点击先被真实窗口吃掉，由 `surface.top`
        // 标出来挂 Top 层。Top 层里 Dock/菜单栏先创建，截图窗后创建会盖住它们，
        // 正好符合「全屏截图时工具窗在最前」的直觉。
        //
        // **键盘三态就是「置前」信号**：layer-shell 没有 raise 请求，
        // 同一层里的先后也改不了（建得早的反而在上面），唯一能被运行期改动、
        // 且合成器认作「最前面这扇」的只有 on-demand 键盘焦点——niri 的
        // `focused_aqua_window()` 正是拿它把窗口提到真实窗口之上（连命中测试
        // 一起改，见 niri 的 `render()` / `surface_under`）。
        // 所以：聚焦的那扇是 `OnDemand`，其余一律 `None`。焦点一变，
        // `needs_remap_from` 就为真，`sync` 对两扇窗各发一条 `Command::Keyboard`
        // （协议原生原地改，不重建表面、不闪），niri 那边「变 None → 让出焦点」
        // 已有，本轮补上「变 OnDemand → 拿走焦点」。
        // 这样「模型里的 focused」「屏幕上压在最上面的那扇」「点击落到的那扇」
        // 三者才是同一个，也不会再出现失焦窗口被终端盖住还点不到的情况。
        Kind::Window(id) => SurfaceSpec {
            // 唯一 namespace：合成器按窗口共享时要精确找到这一块 layer 表面。
            // 旧前缀 `aqua-window` 仍然保留，niri 的放置/提层逻辑只看前缀。
            namespace: format!("aqua-window:{id}"),
            layer: if surface.top {
                Layer::Top
            } else {
                Layer::Bottom
            },
            anchor: Anchor::TOP.union(Anchor::LEFT),
            margins: Margins {
                top: rect.y.round().max(0.0) as i32,
                right: 0,
                bottom: 0,
                left: rect.x.round().max(0.0) as i32,
            },
            exclusive: Exclusive::Ignore,
            keyboard: if id == focused {
                KeyboardInteractivity::OnDemand
            } else {
                KeyboardInteractivity::None
            },
            size: Some((width, height)),
            output: None,
        },

        // 真实窗口的外挂标题栏。
        //
        // **必须挂 Overlay**：niri 的真实窗口夹在 Bottom 与 Top 之间，挂在
        // Bottom/Top 的 layer surface 永远没法"贴在窗口上沿"——要么被窗口盖住，
        // 要么盖住整个窗口。Overlay 是唯一能停在窗口之上的层。
        // 不吃键盘：打字归窗口本体（原生 IME、原生剪贴板都在那边）。
        Kind::Frame(_) => SurfaceSpec {
            namespace: "aqua-frame".to_string(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP.union(Anchor::LEFT),
            margins: Margins {
                top: rect.y.round().max(0.0) as i32,
                right: 0,
                bottom: 0,
                left: rect.x.round().max(0.0) as i32,
            },
            exclusive: Exclusive::Ignore,
            keyboard: KeyboardInteractivity::None,
            size: Some((width, height)),
            output: None,
        },

        // 下拉菜单：挂在标题左下方。菜单比菜单栏高，必须自己一块表面，
        // 否则超出 34px 的部分会被合成器裁掉
        Kind::Menu | Kind::MenuOn(_) => SurfaceSpec {
            namespace: namespaces::MENU.to_string(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP.union(Anchor::LEFT),
            margins: Margins {
                top: rect.y.round().max(0.0) as i32,
                right: 0,
                bottom: 0,
                left: rect.x.round().max(0.0) as i32,
            },
            exclusive: Exclusive::Ignore,
            // 菜单开着的时候键盘归它：↑↓ 走项、回车执行、←→ 换菜单。
            // 独占的理由和 Spotlight 一样——一打开就要能按键，不能等一次点击。
            keyboard: KeyboardInteractivity::Exclusive,
            size: Some((width, height)),
            output: None,
        },

        // 控制中心：右上角，贴着右边缘留 8
        Kind::ControlCenter => SurfaceSpec {
            namespace: namespaces::CONTROL_CENTER.to_string(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP.union(Anchor::RIGHT),
            margins: Margins {
                top: rect.y.round().max(0.0) as i32,
                right: (view_w() - (rect.x + rect.width)).round().max(0.0) as i32,
                bottom: 0,
                left: 0,
            },
            exclusive: Exclusive::Ignore,
            keyboard: KeyboardInteractivity::None,
            size: Some((width, height)),
            output: None,
        },

        // 状态格下拉面板：锚 TOP+LEFT，位置由 App 算好（贴对应状态格）。
        // 键盘独占：Wi-Fi 密码框要能直接打字。
        Kind::StatusMenu => SurfaceSpec {
            namespace: "aqua-status-menu".to_string(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP.union(Anchor::LEFT),
            margins: Margins {
                top: rect.y.round().max(0.0) as i32,
                right: 0,
                bottom: 0,
                left: rect.x.round().max(0.0) as i32,
            },
            exclusive: Exclusive::Ignore,
            keyboard: KeyboardInteractivity::Exclusive,
            size: Some((width, height)),
            output: None,
        },

        // Spotlight：只锚 TOP、不锚左右 ——layer shell 会把这种表面水平居中，
        // 正好是设计稿要的位置，不用自己算 x
        Kind::Spotlight => SurfaceSpec {
            namespace: namespaces::SPOTLIGHT.to_string(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP,
            margins: Margins {
                top: rect.y.round().max(0.0) as i32,
                right: 0,
                bottom: 0,
                left: 0,
            },
            exclusive: Exclusive::Ignore,
            // 搜索框要一打开就能打字，所以独占键盘
            keyboard: KeyboardInteractivity::Exclusive,
            size: Some((width, height)),
            output: None,
        },

        // 启动台：铺满输出、压在窗口之上；搜索框要键盘
        Kind::Launchpad => SurfaceSpec {
            namespace: "aqua-launchpad".to_string(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP.union(Anchor::LEFT),
            margins: Margins::default(),
            exclusive: Exclusive::Ignore,
            keyboard: KeyboardInteractivity::Exclusive,
            size: Some((width, height)),
            output: None,
        },

        // Dock 叠放：透明全屏背板 + 贴 Dock 上沿的网格，Esc 收起；独占键盘才能收到 Esc
        Kind::DockStack => SurfaceSpec {
            namespace: "aqua-dock-stack".to_string(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP.union(Anchor::LEFT),
            margins: Margins::default(),
            exclusive: Exclusive::Ignore,
            keyboard: KeyboardInteractivity::Exclusive,
            size: Some((width, height)),
            output: None,
        },

        // 会话页面：铺满输出、最上层。锁屏时要能直接打密码（PAM），
        // 所以独占键盘；睡眠/关机页没有输入框，多拿一份键盘也无害。
        Kind::Session | Kind::SessionOn(_) => SurfaceSpec {
            namespace: "aqua-session".to_string(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP.union(Anchor::LEFT),
            margins: Margins::default(),
            exclusive: Exclusive::Ignore,
            keyboard: KeyboardInteractivity::Exclusive,
            size: Some((width, height)),
            output: None,
        },

        // 右键菜单 / 二级菜单：和下拉菜单同一种面板，只是位置来自指针或父面板
        Kind::ContextMenu | Kind::Submenu => SurfaceSpec {
            namespace: if matches!(surface.kind, Kind::Submenu) {
                "aqua-submenu".to_string()
            } else {
                "aqua-context-menu".to_string()
            },
            layer: Layer::Overlay,
            anchor: Anchor::TOP.union(Anchor::LEFT),
            margins: Margins {
                top: rect.y.round().max(0.0) as i32,
                right: 0,
                bottom: 0,
                left: rect.x.round().max(0.0) as i32,
            },
            exclusive: Exclusive::Ignore,
            keyboard: KeyboardInteractivity::Exclusive,
            size: Some((width, height)),
            output: None,
        },

        // 空闲压暗：铺满输出的一层黑纱。**必须挂 Overlay**——它在 Top 层之上，
        // 连菜单栏和 Dock 一起压暗；不吃键盘，点一下由它自己发「醒过来」。
        Kind::Dim | Kind::DimOn(_) => SurfaceSpec {
            namespace: "aqua-dim".to_string(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP.union(Anchor::LEFT),
            margins: Margins::default(),
            exclusive: Exclusive::Ignore,
            keyboard: KeyboardInteractivity::None,
            size: Some((width, height)),
            output: None,
        },

        // 授权卡片/确认框：偏上的居中浮层，**独占键盘**（密码要能直接打）
        Kind::Modal => SurfaceSpec {
            namespace: "aqua-modal".to_string(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP.union(Anchor::LEFT),
            margins: Margins {
                top: rect.y.round().max(0.0) as i32,
                right: 0,
                bottom: 0,
                left: rect.x.round().max(0.0) as i32,
            },
            exclusive: Exclusive::Ignore,
            keyboard: KeyboardInteractivity::Exclusive,
            size: Some((width, height)),
            output: None,
        },

        // 剪贴板历史：顶部居中（只锚 TOP，合成器自动水平居中），和 Spotlight 一样
        Kind::Clipboard => SurfaceSpec {
            namespace: "aqua-clipboard".to_string(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP,
            margins: Margins {
                top: rect.y.round().max(0.0) as i32,
                right: 0,
                bottom: 0,
                left: 0,
            },
            exclusive: Exclusive::Ignore,
            // 打开时要抢键盘：↑↓ 选、Enter 写回、Esc 关。
            // 表面只在浮层开着时存在，关掉就还给下面的窗口。
            keyboard: KeyboardInteractivity::Exclusive,
            size: Some((width, height)),
            output: None,
        },
    };

    // 挂到哪块输出上。`None`（Windows、`--shot`、或者还没来得及报输出的机器）
    // 就交给合成器挑——单屏时它挑哪块都一样。
    spec.output = surface
        .output
        .and_then(|index| screens.get(index as usize))
        .and_then(|screen| screen.name.clone());

    spec
}

/// 外壳主循环。平台只负责执行 [`Command`]。
pub struct Shell {
    pub app: App,
    host: SurfaceHost,
    /// 已经让平台建好的表面（按 z 序），用来算「新建 / 重排 / 销毁」
    live: Vec<(Kind, SurfaceSpec)>,
    /// 平台能不能给**原始位移**（wayland 的 `zwp_relative_pointer_v1`）。
    ///
    /// 能：拖拽期间丢掉绝对坐标，只吃增量。绝对坐标带表面原点，而表面正被
    /// 我们自己挪，合成器算坐标时用的还是上一帧的位置——用它就会正反馈。
    /// 不能（Windows 的 iced 窗口）：只能用绝对坐标，那是准的。
    relative_pointer: bool,
    /// 合成模式下这一轮改动了控件树（开/关窗、换层），需要再渲染一遍才出像素。
    composite_second_frame: bool,
    /// 新建表面第一帧只完成布局，自定义绘制（Dock 玻璃/图标、菜单栏标志）要
    /// 第二帧才落像素。这里记「还没补过第二帧」的表面，`paint` 时对它们多渲染一次。
    second_frame_kinds: std::collections::HashSet<Kind>,
    /// 上一轮每块外挂标题栏露没露着。翻转的那一轮要补 `Paint`（见 [`Shell::sync`]）。
    frame_shown: std::collections::HashMap<u64, bool>,
    /// 上一轮键盘归谁（[`surfaces::keyboard_target`]）。变回窗口的那一轮要把
    /// on-demand 焦点重新要一遍——独占浮层一关，合成器那边就没人拿着它了。
    last_keyboard_target: Option<Kind>,
    /// 首次凑齐表面后强制整屏再画一遍。
    ///
    /// 外壳可能在 niri 还没把输出/视口准备好时就画了首帧：壁纸是静态表面，
    /// 之后没有时钟或鼠标事件再弄脏它，首帧一黑就永远黑（真机首启整屏黑壁纸，
    /// 手工重启外壳才恢复）。等到第一个 Tick，让外壳把首帧真正落下去。
    boot_repaint: bool,
    /// 启动时间：即使没有 Tick，也不能永远不补画。
    boot_at: std::time::Instant,
}

impl Shell {
    pub fn new(app: App) -> Self {
        Self {
            app,
            host: SurfaceHost::new(),
            live: Vec::new(),
            relative_pointer: false,
            composite_second_frame: false,
            second_frame_kinds: std::collections::HashSet::new(),
            frame_shown: std::collections::HashMap::new(),
            last_keyboard_target: None,
            // 单元测试构造的 Shell 没有真实输出，首帧补画会让每一条
            // “不该重画”的断言都多出整屏；只在正式二进制里启用。
            boot_repaint: !cfg!(test),
            boot_at: std::time::Instant::now(),
        }
    }

    /// 平台能不能提供原始位移（仅 Linux/wayland 会打开）
    pub fn set_relative_pointer(&mut self, on: bool) {
        self.relative_pointer = on;
    }

    pub fn host(&self) -> &SurfaceHost {
        &self.host
    }

    /// 已经建好的表面（按 z 序）
    pub fn live(&self) -> &[(Kind, SurfaceSpec)] {
        &self.live
    }

    /// 按当前状态对齐表面集合，产出建 / 改 / 删三类命令。
    pub fn sync(&mut self) -> Result<Vec<Command>, RuntimeError> {
        // 先对齐宿主（运行器复用、尺寸变化重建）
        self.host.sync(&self.app)?;

        // 键盘目标由状态决定（Spotlight 或打开的菜单），不是「最上面那块可交互表面」。
        // 必须在 `host.sync` 之后设：它会把这个值过滤到「当前还活着」的表面里。
        self.host
            .set_keyboard(crate::surfaces::keyboard_target(&self.app));

        let scene = surfaces::scene(&self.app, &self.host.overlays());
        let mut commands = Vec::new();
        let debug = std::env::var_os("AQUA_DEBUG").is_some();
        if debug {
            eprintln!("sync: scene={} live={}", scene.len(), self.live.len());
            for model in &self.app.windows {
                eprintln!(
                    "  [win] id={} app={} ({:.1},{:.1} {:.1}x{:.1}) min={}",
                    model.id, model.app, model.x, model.y, model.w, model.h, model.minimized
                );
            }
        }

        // 账本保持场景顺序（底→顶），和表面表、命中测试一致；命令顺序另说。
        let screens = surfaces::screens(&self.app);
        let live: Vec<(Kind, SurfaceSpec)> = scene
            .iter()
            .map(|surface| {
                (
                    surface.kind,
                    spec_for(
                        surface,
                        &screens,
                        self.app.settings.dock_position,
                        self.app.focused,
                    ),
                )
            })
            .collect();

        // layer-shell 没有 raise 请求：同一层里的表面，创建得早的反而在上面
        //（sway/wlroots 的层表面栈是后建的压在下面）。所以窗口不能按 `app.windows`
        // 的正序建，要**倒序**：最上面的窗口先建，最下面的最后建。
        // 但「谁在最上面」变了**不重建**。现在合成器会把被点中/正在拖的那扇
        // `aqua-window` 从 Bottom 那一遍跳过、单独提到真实窗口之上（见 niri 的
        // `focused_aqua_window`），焦点窗口的 z 序由合成器负责；剩下没焦点的窗口
        // 之间保持建的时候的先后就够了——它们本来就互相压不到（真压到时点一下
        // 被压的那扇，它拿到 on-demand 焦点、立刻被提层）。
        let new_windows: Vec<Kind> = scene
            .iter()
            .filter(|surface| matches!(surface.kind, Kind::Window(_)))
            .map(|surface| surface.kind)
            .collect();

        // 第一遍：算出每块表面该怎么变。
        let mut planned = Vec::with_capacity(scene.len());
        let mut window_planned = Vec::with_capacity(new_windows.len());
        for surface in scene {
            let spec = spec_for(
                &surface,
                &screens,
                self.app.settings.dock_position,
                self.app.focused,
            );
            let kind = surface.kind;
            let previous = self
                .live
                .iter()
                .find(|(live_kind, _)| *live_kind == kind)
                .map(|(_, spec)| spec);

            let keyboard = previous.is_some_and(|previous| spec.needs_remap_from(previous));
            // 换输出：`set_output` 只在 map 之前有效，改不了，只能拆了重建。
            // 键盘三态虽然也要 unmap→map，但那是在同一块 wl_surface 上做的
            //（`Command::Keyboard`），走不到这里。
            let moved_output = previous.is_some_and(|previous| spec.output != previous.output);
            let item = (surface, spec, previous.is_some(), keyboard, moved_output);
            if matches!(kind, Kind::Window(_)) {
                window_planned.push(item);
            } else {
                planned.push(item);
            }
        }

        // 非窗口表面按场景顺序处理。
        for (surface, spec, existed, keyboard, moved_output) in planned {
            let kind = surface.kind;
            if existed && moved_output {
                commands.push(Command::Destroy { kind });
                commands.push(Command::Create {
                    kind,
                    spec: spec.clone(),
                });
            } else if existed {
                if keyboard {
                    commands.push(Command::Keyboard {
                        kind,
                        mode: spec.keyboard,
                    });
                } else if let Some((_, previous)) =
                    self.live.iter().find(|(live_kind, _)| *live_kind == kind)
                {
                    if spec.needs_relayout_from(previous) {
                        commands.push(Command::Relayout {
                            kind,
                            spec: spec.clone(),
                        });
                    }
                }
            } else {
                commands.push(Command::Create {
                    kind,
                    spec: spec.clone(),
                });
            }
        }

        // 窗口：最上面的先建（倒序）。已经存在的窗口一律不动——z 序变化由合成器
        // 提层处理，外壳不再重建表面。
        let remap = self.app.remap.take();
        for (surface, spec, existed, keyboard, moved_output) in window_planned.into_iter().rev() {
            let kind = surface.kind;
            let force = matches!(kind, Kind::Window(id) if Some(id) == remap);
            if !existed || force {
                if existed {
                    commands.push(Command::Destroy { kind });
                }
                commands.push(Command::Create {
                    kind,
                    spec: spec.clone(),
                });
            } else if moved_output {
                // 主屏换人（或者窗口从「没有输出信息」变成有）：同上，只能重建
                commands.push(Command::Destroy { kind });
                commands.push(Command::Create {
                    kind,
                    spec: spec.clone(),
                });
            } else if keyboard {
                commands.push(Command::Keyboard {
                    kind,
                    mode: spec.keyboard,
                });
            } else if let Some((_, previous)) =
                self.live.iter().find(|(live_kind, _)| *live_kind == kind)
            {
                if spec.needs_relayout_from(previous) {
                    commands.push(Command::Relayout {
                        kind,
                        spec: spec.clone(),
                    });
                }
            }
        }

        for (kind, _) in &self.live {
            if !live.iter().any(|(live_kind, _)| live_kind == kind) {
                commands.push(Command::Destroy { kind: *kind });
            }
        }

        self.live = live;

        // 独占浮层（苹果菜单 / Spotlight / 授权框）关掉之后，on-demand 焦点没人拿：
        // 合成器在「点到非 OnDemand 的表面」时就把 `layer_shell_on_demand_focus`
        // 清掉（点菜单那一下正好如此），菜单一关窗口不会自己拿回来。表现是菜单关掉
        // 后窗口掉回真实窗口下面、菜单栏也换成了底下那个客户端（实测：第二次
        // 点「关于本机」把 foot 提到了前面）。所以键盘目标变回窗口时，把它的
        // on-demand 焦点重新要一遍——**先让出再拿走**，合成器只认这个「翻上来」的沿。
        let target = surfaces::keyboard_target(&self.app);
        if target != self.last_keyboard_target {
            self.last_keyboard_target = target;
            if let Some(kind @ Kind::Window(_)) = target {
                if let Some((_, spec)) = self.live.iter().find(|(k, _)| *k == kind) {
                    commands.push(Command::Keyboard {
                        kind,
                        mode: KeyboardInteractivity::None,
                    });
                    commands.push(Command::Keyboard {
                        kind,
                        mode: spec.keyboard,
                    });
                }
            }
        }

        // 标题栏「露 / 收」翻转的那一帧要补一次 `Paint`。
        //
        // 窗口移动/改尺寸在 `dirty_of` 里是 `Dirty::None`——几何靠 margin 走，
        // 内容不用重画。但「被压住收起来」和「重新露出来」变的是**内容**：
        // 前者要把上一次那张白条擦掉（不擦就是桌面残影），后者要立刻补上标题栏。
        // 状态变化本身不会让任何东西变脏，所以在这里自己对账、补一条 `Paint`。
        self.frame_shown.retain(|id, _| {
            self.live
                .iter()
                .any(|(kind, _)| matches!(kind, Kind::Frame(other) if other == id))
        });
        for (kind, _) in &self.live {
            let Kind::Frame(id) = kind else {
                continue;
            };
            let Some(window) = self.app.niri.windows.iter().find(|w| w.id == *id) else {
                continue;
            };
            let shown = surfaces::frame_visible(&self.app, window);
            // `insert` 回的是上一轮的值；第一次见（None）由 `Create` 自己画，不补
            if let Some(previous) = self.frame_shown.insert(*id, shown) {
                if previous != shown {
                    commands.push(Command::Paint { kind: *kind });
                }
            }
        }

        if debug {
            eprintln!("sync: {} commands", commands.len());
        }

        // 新建的表面第一帧只完成布局（见 `Shell::paint`）：在这里统一登记，
        // 等它 configure 完真正 `paint` 时补第二遍。放在 `sync` 里而不是
        // `pump` 里，是因为启动首轮走的是 `Engine::sync` → `Shell::sync`。
        for command in &commands {
            if let Command::Create { kind, .. } = command {
                self.second_frame_kinds.insert(*kind);
            }
        }
        Ok(commands)
    }

    /// 同步「后端表面下标 → 表面类型」，供输入路由把合成器下标翻译成 `Kind`。
    pub fn set_surface_kinds(&mut self, pairs: &[(Kind, usize)]) {
        self.host.set_surface_kinds(pairs);
    }

    /// 同步「表面类型 → 真实原点」，输入坐标按它从屏幕换算到表面内。
    pub fn set_surface_origins(&mut self, pairs: &[(Kind, (f32, f32))]) {
        self.host.set_surface_origins(pairs);
    }

    /// 平台递进来一条输入。
    pub fn input(&mut self, event: &aqua_layer::InputEvent) -> Result<Vec<Command>, RuntimeError> {
        // 外部拖拽压在某块表面上：把拖动位置当成一次「悬停」喂给 widget 树，
        // 让 `mouse_area::on_enter` 正常触发（spring-loading 就靠它）。
        // `DragEnter` / `DragMotion` 的坐标是整屏逻辑坐标，`host::hover`
        // 负责换算成表面内坐标。
        if let aqua_layer::InputEvent::DragEnter {
            surface,
            x,
            y,
            mimes: _,
        } = event
        {
            let kind = self
                .host
                .kind_at(*surface)
                .or_else(|| self.host.hit((*x, *y)));
            // 进入外部拖拽：相册行之类的落点高亮这时才允许亮起来
            self.app.drop_hover = true;
            let mut messages = Vec::new();
            if let Some(Kind::Window(id)) = kind {
                let is_finder = self
                    .app
                    .windows
                    .iter()
                    .any(|model| model.id == id && model.content.finder().is_some());
                if is_finder {
                    messages.push(Message::Finder(id, crate::apps::finder::Msg::DragEnter));
                }
            }
            messages.extend(self.host.drag_hover(&self.app, kind, *x, *y));
            return self.pump(messages);
        }
        if let aqua_layer::InputEvent::DragMotion { surface, x, y } = event {
            let kind = self
                .host
                .kind_at(*surface)
                .or_else(|| self.host.hit((*x, *y)));
            self.app.drop_hover = true;
            let messages = self.host.drag_hover(&self.app, kind, *x, *y);
            return self.pump(messages);
        }
        if let aqua_layer::InputEvent::DragLeave { surface } = event {
            let kind = self.host.kind_at(*surface);
            self.app.drop_hover = false;
            self.app.clear_photo_drop_targets();
            let mut messages = Vec::new();
            if let Some(Kind::Window(id)) = kind {
                let is_finder = self
                    .app
                    .windows
                    .iter()
                    .any(|model| model.id == id && model.content.finder().is_some());
                if is_finder {
                    messages.push(Message::Finder(id, crate::apps::finder::Msg::DragLeave));
                }
            }
            messages.extend(self.host.drag_leave(&self.app, kind));
            return self.pump(messages);
        }

        // 跨应用拖放：松手那一刻才有数据，直接交给 `App`（解析/落盘在 `drop` 里）。
        //
        // 必须在快捷键和 widget 分发**之前**处理：拖放不是键盘也不是点击，
        // 走下面那套路由只会被当成一次「指针动了」。
        if let aqua_layer::InputEvent::Drop {
            surface,
            x,
            y,
            mime,
            data,
        } = event
        {
            let kind = self
                .host
                .kind_at(*surface)
                .or_else(|| self.host.hit((*x, *y)));
            self.app.drop_hover = false;
            return self.pump([Message::Dropped {
                kind,
                point: (*x, *y),
                mime: mime.clone(),
                data: data.clone(),
            }]);
        }

        // 鼠标点选拿不到修饰键：在按键进 widget 之前先记账，Finder 的
        // ⌘ 点选 / ⇧ 连选靠它（Windows 侧由 `Message::Keyboard` 记同一份状态）。
        match event {
            aqua_layer::InputEvent::ModifiersChanged { modifiers }
            | aqua_layer::InputEvent::Key { modifiers, .. } => {
                self.app.pick_command = modifiers.logo || modifiers.ctrl;
                self.app.pick_shift = modifiers.shift;
            }
            _ => {}
        }

        // 键盘先过外壳：Esc / ↑↓ / 回车是外壳自己的快捷键，不该交给 widget。
        // 字母、退格这些翻不成快捷键，照旧喂给焦点表面（Spotlight 的输入框）。
        //
        // 文本框有焦点时，⌘C / ⌘V / ⌘Z 这类编辑键要让给 widget——iced 的
        // text_input / text_editor 自己处理它们，外壳再截一次会变成
        // 「复制了文件、没复制文字」。IME 打开就是「有文本框在等字」。
        let text_focused = self
            .host
            .ime()
            .is_some_and(|(_, ime)| matches!(ime, iced::advanced::InputMethod::Enabled { .. }));
        if let Some(message) = shortcut(&self.app, event, text_focused) {
            return self.pump([message]);
        }

        let mut messages = Vec::new();

        // 指针落在别的表面上 = 已经离开 Dock，放大状态要收掉。
        //
        // Dock 只在自己收到 pointer 事件时才能发 `on_exit`：启动台/菜单/通知中心
        // 这些浮层盖在 Dock 上面时，指针是走进浮层再走开的，Dock 一辈子等不到
        // exit——真机开过一次启动台之后，Launchpad 图标就一直放大着回来。
        // 合成器知道每一条事件落在哪块表面，这里顺手对一下账最省事。
        //
        // 只对「移动/进入」对账：按下、抬起这类按钮事件不能清放大。点击 Dock
        // 图标时合成器报的表面下标可能落后一帧（新窗口刚映射），旧代码会在
        // 按下那一刻把 dock_hover 清成 None——表现就是图标被点一下立刻缩小。
        if matches!(
            event,
            aqua_layer::InputEvent::PointerMotion { .. }
                | aqua_layer::InputEvent::PointerEnter { .. }
        ) {
            if let Some(index) = event.surface() {
                if let Some(kind) = self.host.kind_at(index) {
                    if self.app.dock_hover.is_some() && !matches!(kind, Kind::Dock) {
                        messages.push(Message::DockHover(None));
                    }
                }
            }
        }

        // 拖拽/缩放要看「指针现在在哪」，而 widget 树只会把移动翻成 hover，不会给 App
        // 消息（Windows 上是 `App::subscription` 在做这件事）。按下时报一次位置（抓取锚点），
        // 拖动中每次移动都报；只是路过不报，免得每个鼠标移动都整屏重画。
        let dragging = self.app.drag.is_some() || self.app.resize.is_some();
        // 桌面图标拖动：表面不动，但每一条 motion 都要喂给 App，否则
        // `DesktopPointer` 永远不更新，图标按下去就僵在原地。
        let moving_desktop_icon = self.app.desktop_icon_drag.is_some();
        // 启动台拖拽不是窗口拖拽：按钮永远是绝对映射（表面铺满输出、不会自
        // 己挪），不需要相对增量那套。
        let launchpad_drag = self.app.launchpad_drag.is_some();
        // Finder 拖出：候选还在时每一次移动都要报坐标，否则 `advance_drag_out`
        // 永远看不到位移，拖出就是「按下去不动」（按压后 widget 不再给坐标）。
        let drag_out = self.app.drag_out.is_some();

        // 真实窗口的标题栏：拖拽在这里起（widget 的 `on_press` 不带坐标）。
        //
        // 红黄绿那一段留给 widget（它有 `FrameAction`），其余整条都是拖拽把手。
        // 拖动中的 motion 由隐式 grab 送进来，坐标是整屏的（`InputEvent` 一直是
        // 屏幕坐标，`feed` 里才减表面原点），所以能直接拿去算窗口新位置。
        if let Some((x, y)) = event.position() {
            // 目标表面：合成器给的下标优先（layer 模式一个窗口一块表面），
            // 拿不到就按坐标命中（winit 单窗口模式所有表面合成在一起）。
            //
            // **拖动中一律还给正在拖的那扇**：指针早就跑出那 40px 高的标题栏了，
            // 再按坐标命中会落到窗口内容/壁纸上，拖到一半就断（Wayland 的隐式
            // grab 就是这个语义，winit 上没有合成器帮忙，得自己补）。
            let frame = match self.app.foreign.drag {
                Some(drag) if matches!(event, aqua_layer::InputEvent::PointerMotion { .. }) => {
                    Some(Kind::Frame(drag.id))
                }
                _ => event
                    .surface()
                    .and_then(|index| self.host.kind_at(index))
                    .filter(|kind| matches!(kind, Kind::Frame(_)))
                    .or_else(|| self.host.hit((x, y))),
            };

            if let Some(Kind::Frame(id)) = frame {
                // 标题栏内坐标 = 整屏坐标 − 这块表面的内容原点。
                //
                // **必须用表面内坐标，不能用整屏坐标**：拖动中我们一直在改这块
                // 表面的 margin，而合成器抓在指针里的表面并不会真的跟着挪，
                // 它发回来的 motion 还是按旧原点算的；两者一加就是拖拽自激
                // （构建机实测：指针走 100px，窗口跑 410px）。表面内坐标
                // 相对「合成器眼里的表面」是准的，拿它的增量算窗口位置就是我们
                // 要的 1:1。
                let origin = self
                    .host
                    .content(Kind::Frame(id))
                    .map(|rect| (rect.x, rect.y))
                    .unwrap_or((0.0, 0.0));
                let (lx, ly) = (x - origin.0, y - origin.1);

                match event {
                    aqua_layer::InputEvent::PointerButton {
                        button: aqua_layer::MouseButton::Left,
                        state: aqua_layer::ButtonState::Pressed,
                        ..
                    } => {
                        // 红黄绿那一段留给 widget（它有 `FrameAction`），其余整条都是把手
                        if !crate::foreign::on_lights(lx) {
                            messages.push(Message::FramePress(id, lx, ly));
                        }
                    }
                    aqua_layer::InputEvent::PointerMotion { .. }
                        if self.app.foreign.drag.is_some() =>
                    {
                        messages.push(Message::FrameDrag(id, lx, ly));
                    }
                    _ => {}
                }
            }
        }

        if let Some((x, y)) = event.position() {
            // 拖拽/缩放期间**不再吃绝对坐标**：合成器给的表面内坐标参照的是它
            // 上一次排版的位置，我们同时在改 margins，两者相加就是把窗口自己的
            // 位移又算了一遍（实测拖 100px 跑 664px）。位移改由
            // `PointerMotionRelative` 的原始增量负责。按下那一刻绝对坐标还是准的
            // （那时 surface 是静止的），所以抓取锚点仍然用它。
            //
            // 平台给不了原始位移时（Windows 的 iced 窗口）不能这么干，否则连拖都拖不动。
            //
            // 此前这里还有一条「200ms 没收到相对位移就回落到绝对坐标」的看门狗。
            // 真机证明它比问题本身更糟：用户按住不动 200ms 再拖，看门狗已经把模式
            // 翻回绝对坐标，下一条 motion 就是被污染的坐标，窗口当场跳一下。
            // 现在支持与否在启动时问一次（`has_relative_pointer`），之后不再改；
            // 万一真遇到「声明了却不发」的合成器，下面的自动升级还能兜住。
            let wanted = match event {
                aqua_layer::InputEvent::PointerButton { .. } => !dragging,
                aqua_layer::InputEvent::PointerMotion { .. } => {
                    drag_out
                        || launchpad_drag
                        || moving_desktop_icon
                        || self.app.dock_drag.is_some()
                        || (dragging && !self.relative_pointer)
                }
                _ => false,
            };

            if wanted {
                // 拖拽每步的指针/窗口位置：opt-in（AQUA_TRACE_PTR=1 或 /tmp/aqua-trace-ptr）时打印。
                if crate::trace::ptr() {
                    let model = self
                        .app
                        .drag
                        .and_then(|d| self.app.windows.iter().find(|m| m.id == d.id))
                        .map(|m| (m.x, m.y));
                    eprintln!(
                        "[drag] surf={:?} screen=({x:.1},{y:.1}) grab={:?} origin={:?} model={:?}",
                        event.surface(),
                        self.app.drag.map(|d| d.grab),
                        self.app.drag.map(|d| d.origin),
                        model
                    );
                }
                messages.push(Message::DesktopPointer(x, y));
            }
        }

        // 拖拽 / 缩放期间的位移：原始增量，跟表面放哪儿无关，不存在正反馈。
        // 不在拖拽时直接丢掉——没人需要它，留着只会白跑一遍消息循环。
        //
        // niri 的**绝对**指针路径（绝对设备、VM、winit）原来不发 relative motion，
        // 现在补上了（`on_pointer_motion_absolute` 里 `pointer.relative_motion`），
        // 于是这条增量路在真机上第一次真正跑起来：它不看表面在哪，也就不会因为
        // 「表面被自己挪走」把位移算两遍。合成的第一步仍然可能走绝对坐标，
        // 这里的自动升级把那一步之后的所有帧都钉在增量上。
        if let aqua_layer::InputEvent::PointerMotionRelative { dx, dy } = event {
            if dragging && !self.relative_pointer {
                self.relative_pointer = true;
                if crate::trace::ptr() {
                    eprintln!("[ok] 首次收到相对位移，拖拽切到原始增量");
                }
            }
            if dragging && self.relative_pointer {
                messages.push(Message::DesktopPointerDelta(*dx, *dy));
            } else if self.app.note_drag.is_some() {
                messages.push(Message::NotifySwipeDelta(*dx));
            }
        }

        // 松手 = 这一次拖拽/缩放结束。Windows 上这条由 `App::subscription` 发，
        // Linux 侧没人发的话，窗口会一直跟着指针走。
        if matches!(
            event,
            aqua_layer::InputEvent::PointerButton {
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Released,
                ..
            }
        ) {
            messages.push(Message::DragEnd);

            // 通知卡片：松手时指针往往已经在卡片外面了（都划出去一两百像素），
            // widget 的 `on_release` 不会触发。这里替它收尾，否则横划永远划不走。
            if let Some(drag) = self.app.note_drag {
                messages.push(Message::NotifyRelease(drag.index));
            }
        }

        messages.extend(self.host.dispatch(&self.app, event));

        // 形状可能随这一条事件变了（进入文本输入框、压到窗口边、开始拖拽）。
        // 每次都发一条 `Cursor` 命令：`LayerHost` 内部按形状去重，不会重复发协议。
        let mut commands = self.pump(messages)?;

        if matches!(event, aqua_layer::InputEvent::PointerAxis { .. }) {
            if let Some(kind) = event.surface().and_then(|index| self.host.kind_at(index)) {
                commands.extend(Dirty::one(kind).to_commands(&self.host.kinds()));
            }
        }

        commands.push(Command::Cursor(self.cursor_shape()));
        Ok(commands)
    }

    /// 指针现在该长什么样。
    ///
    /// 两个「状态优先于命中」的覆盖：
    /// - 正在拖窗口 → 抓紧的手（指针可能已经离开标题栏了）；
    /// - 正在缩放 → 那条边的缩放箭头（指针跑出 6px 命中带也还保持）。
    pub fn cursor_shape(&self) -> CursorShape {
        if let Some(resize) = self.app.resize.as_ref() {
            return CursorShape::from_interaction(resize.edge.cursor());
        }
        if self.app.drag.is_some() || self.app.foreign.drag.is_some() {
            return CursorShape::Grabbing;
        }
        // 悬停真实窗口的标题栏 = 可以拖（那条标题栏自己没有 widget，光标得在这里给）
        if matches!(self.host.hover(), Some(Kind::Frame(_))) {
            return CursorShape::Grab;
        }
        CursorShape::from_interaction(self.host.cursor())
    }

    /// 正在被拖 / 被缩放的那块窗口表面（没有就是 `None`）。
    ///
    /// `Engine` 拿它做「一批事件只提交一次移动」：窗口一挪，合成器发给后续
    /// motion 的表面内坐标就换了参照系，事件之间提交会让拖拽自激跑偏。
    ///
    /// 真实窗口的标题栏**不在**这里：那块表面在拖拽期间根本不会被合成器挪动
    /// （指针抓着它），拖拽换算走表面内坐标，见 [`crate::foreign::Drag`]。
    pub fn dragged_window(&self) -> Option<Kind> {
        self.app
            .drag
            .map(|drag| Kind::Window(drag.id))
            .or_else(|| self.app.resize.map(|resize| Kind::Window(resize.id)))
    }

    /// 不来自输入的消息（时钟、订阅、平台杂项）。
    pub fn tick(
        &mut self,
        messages: impl IntoIterator<Item = Message>,
    ) -> Result<Vec<Command>, RuntimeError> {
        self.pump(messages)
    }

    fn pump(
        &mut self,
        messages: impl IntoIterator<Item = Message>,
    ) -> Result<Vec<Command>, RuntimeError> {
        let mut dirty = Dirty::None;
        // 启动补画要等时钟 Tick：首帧往往在输出 configure 之前就画完了，
        // 立即补画还是同一张黑图；等第一次 Tick，niri / 资源都已就绪。
        let mut saw_tick = false;
        let mut sync_needed = false;

        for message in messages {
            if matches!(message, Message::Tick) {
                saw_tick = true;
            }
            let quiet = matches!(
                message,
                Message::PointerAt(..)
                    | Message::FramePress(..)
                    | Message::FrameDrag(..)
                    | Message::FrameAction(..)
                    | Message::Finder(_, crate::apps::finder::Msg::PointerMove(..))
                    | Message::Finder(_, crate::apps::finder::Msg::SpringEnter(_))
                    | Message::Finder(_, crate::apps::finder::Msg::SpringLeave(_))
                    | Message::Finder(_, crate::apps::finder::Msg::DragEnter)
                    | Message::Finder(_, crate::apps::finder::Msg::DragLeave)
            );
            if !quiet {
                sync_needed = true;
            }
            if surfaces::composite()
                && matches!(
                    message,
                    Message::DockPressed(_)
                        | Message::DockPressStart(_)
                        | Message::DockRelease
                        | Message::FocusWindow(_)
                        | Message::WindowPress(_)
                        | Message::WindowActivate(_)
                        | Message::WindowAction(_, _)
                        | Message::MenuItemPressed(_)
                        | Message::ToggleMenu(_)
                        | Message::ToggleSpotlight
                        | Message::ToggleControlCenter
                        | Message::ToggleNotificationCenter
                        | Message::Ipc(_)
                        | Message::IpcRequest(_, _)
                )
            {
                self.composite_second_frame = true;
            }
            dirty = dirty.merge(dirty_of(&self.app, &message));
            let _ = self.app.update(message);
            // `dirty_of` 是按消息类型在 update **之前**猜的；update 里顺手往桌面
            // 写了东西（拖出 Dock 的替身）猜不到。桌面自己举手就补画一次。
            if self.app.take_desktop_repaint() {
                dirty = dirty.merge(Dirty::These(vec![
                    Kind::Wallpaper,
                    Kind::Desktop,
                    Kind::Dock,
                ]));
            }
        }

        // 视口（主屏逻辑尺寸）是外壳布局的基准。启动时默认 1512×860，
        // 真实输出往往晚一轮才读到；这时已经建好并画过的静态表面不能只改
        // 全局变量，否则壁纸会停在旧视口/首帧黑图（真机首启整屏黑壁纸）。
        // 视口真的变了就补一轮整屏重画，等新表面建完后再统一提交。
        if crate::app::take_viewport_dirty() {
            dirty = dirty.merge(Dirty::All);
            sync_needed = true;
        }

        // 状态变了，表面集合可能也得跟着变（窗口最小化、通知被划走、菜单开合）
        let first_sync = self.live.is_empty();
        let mut commands = if sync_needed || first_sync {
            self.sync()?
        } else {
            Vec::new()
        };

        // 合成模式的 iced 树在**第一次**布局时只排位置，Dock / 菜单栏这类
        // `stack!` + 绝对定位的层要等第二次 render 才真正出像素。开机第一帧
        // 如果只 render 一次，真机上就是壁纸和状态栏在、Dock 整块不见，直到
        // 用户开一个窗口（`FocusWindow` 会置 `composite_second_frame`）才补上。
        // 这里把「第一次 sync」也标成需要补第二帧，Dock 在开机首帧就出来。
        if first_sync {
            self.composite_second_frame = true;
        }

        // 新建的表面无论如何要画一帧
        for command in &commands {
            if let Command::Create { kind, .. } = command {
                dirty = dirty.merge(Dirty::one(*kind));
            }
        }

        // 首次凑齐表面后再补一轮整屏。启动首帧可能早于 niri 输出/视口就绪，
        // 静态壁纸没有后续事件可依赖，必须在这里兜一次底。优先等第一个 Tick；
        // 没有 Tick 的异常路径最多等 1.2 秒。
        let boot_due = saw_tick || self.boot_at.elapsed() >= std::time::Duration::from_millis(1200);
        if self.boot_repaint && boot_due && !self.live.is_empty() {
            dirty = dirty.merge(Dirty::All);
            // 首轮补画也走两遍：`boot_repaint` 可能发生在第一次 `sync` 的
            // 下一拍，此时 iced 树只完成过布局，Dock 仍然需要第二遍 render。
            self.composite_second_frame = true;
            self.boot_repaint = false;
        }

        let kinds = self.host.kinds();
        commands.extend(dirty.to_commands(&kinds));

        // 拖出请求只可能在处理消息时攒出来（Finder 行按下 + 指针挪过阈值）。
        // 统一在这里发：`Shell::input` 和 `Shell::tick` 都不用各补一遍。
        if let Some(request) = self.app.take_drag_request() {
            commands.push(Command::StartDrag {
                mimes: request.mimes,
                payload: request.payload,
                icon: request.icon,
            });
        }

        Ok(commands)
    }

    /// 画一帧某块表面（画布尺寸必须等于该表面的 `rect.pixel_size() × scale`）。
    ///
    /// `scale` 由后端给（高分屏 1.5 / 2）：布局仍用逻辑像素，只有最后光栅化
    /// 按物理像素走。
    pub fn paint(
        &mut self,
        kind: Kind,
        canvas: &mut Canvas<'_>,
        scale: f32,
    ) -> Result<(), RuntimeError> {
        // 壁纸只有换深浅色 / 换图 / 启动补画才会进这里。它没有局部交互，
        // 每次都必须整块重画：只靠 iced damage 的话，首帧黑掉的像素没有
        // 任何“变化区域”，补画会变成空帧，屏幕永远黑。
        if kind == Kind::Wallpaper {
            self.host.invalidate(kind);
        }
        self.host.render(
            &self.app,
            kind,
            canvas,
            aqua_layer::Color::TRANSPARENT,
            scale,
        )?;

        // 合成模式的 iced 树是长期复用的：新增/删除窗口后的第一次 render
        // 只完成布局，像素要等下一帧。这里在原地再跑一遍，让新窗口立刻出现，
        // 而不是等用户再动一下鼠标。
        if kind == Kind::Desktop && self.composite_second_frame {
            self.composite_second_frame = false;
            self.host.render(
                &self.app,
                kind,
                canvas,
                aqua_layer::Color::TRANSPARENT,
                scale,
            )?;
        }

        // 多表面模式没有 Desktop 那块合成长树，每个 Kind 都是自己的 iced 树。
        // 新建表面的第一帧同样只完成布局：Dock 的玻璃/图标、菜单栏的苹果标志
        // 这类自定义绘制要第二帧才有像素。以前只有 `Kind::Desktop` 会补第二帧，
        // 于是开机后 Dock 整块不见、要等鼠标扫到才出现。这里按 Kind 记账。
        if self.second_frame_kinds.remove(&kind) {
            // 第二帧必须按整块重画：第一帧的 iced damage 快照里已经有这些图层，
            // 只是图片图集/自定义绘制还没落到画布。不 invalidate 的话第二帧的
            // damage 是空的，`draw_damaged` 直接跳过，等于没补——真机上就是
            // Dock 玻璃/图标、菜单栏苹果标志一直空着，等鼠标扫到才出现。
            self.host.invalidate(kind);
            self.host.render(
                &self.app,
                kind,
                canvas,
                aqua_layer::Color::TRANSPARENT,
                scale,
            )?;
        }

        Ok(())
    }

    /// 最近一次输入后，文本框要求的输入法状态（kind + 光标）。
    pub fn ime(&self) -> Option<(Kind, &iced::advanced::InputMethod)> {
        self.host.ime().map(|(kind, ime)| (*kind, ime))
    }
}

/// 键盘事件 → 外壳快捷键。
///
/// Linux 上由这里翻 `wl_keyboard` 的 keysym；Windows 上 `App::subscription`
/// 用 iced 的 `Key` 翻成同样的消息。两张表要一起改——**语义只有一份**，
/// 在 `App::update` 里（↑↓/回车看「当前打开的是 Spotlight 还是菜单」）。
///
/// 认不出来的键返回 `None`：那是要交给 widget 的文字输入（字母、退格、
/// 左右移动光标、IME 组字），外壳不该截胡。
fn shortcut(app: &App, event: &aqua_layer::InputEvent, text_focused: bool) -> Option<Message> {
    use aqua_layer::{ButtonState, InputEvent};

    let InputEvent::Key {
        keysym,
        state,
        modifiers,
        text,
        ..
    } = event
    else {
        return None;
    };

    if *state != ButtonState::Pressed {
        // 切换器模式下，松开 ⌘ / ⌃ 就是「确认切换」——Linux 这边收不到
        // iced 的 `ModifiersChanged`，只能盯主修饰键自己的按键释放。
        if app.switcher.is_open() && matches!(*keysym, 0xffeb | 0xffec | 0xffe3 | 0xffe4) {
            return Some(Message::SwitchCommit);
        }
        return None;
    }

    // 切换器开着：Tab / ` 继续走，回车提交，Esc 取消，其余键吞掉。
    if app.switcher.is_open() {
        return match *keysym {
            0xff1b => Some(Message::SwitchCancel),
            0xff0d | 0xff8d => Some(Message::SwitchCommit),
            0xff09 => Some(Message::SwitchStep {
                apps: true,
                backwards: modifiers.shift,
            }),
            0x0060 => Some(Message::SwitchStep {
                apps: false,
                backwards: modifiers.shift,
            }),
            _ => Some(Message::Nothing),
        };
    }

    // ⌘Tab 应用切换 / ⌘` 同应用窗口循环（27.1）。
    // X11 keysym：Tab = 0xff09，反引号 = 0x0060。
    let command = modifiers.logo || modifiers.ctrl;
    if command && *keysym == 0xff09 {
        return Some(Message::SwitchStep {
            apps: true,
            backwards: modifiers.shift,
        });
    }
    if command && *keysym == 0x0060 {
        return Some(Message::SwitchStep {
            apps: false,
            backwards: modifiers.shift,
        });
    }

    // 打印面板开着时，键盘归它：Esc 取消、Enter 提交，其余吞掉。
    if app.print.is_some() {
        return match *keysym {
            0xff1b => Some(Message::PrintCancel),
            0xff0d | 0xff8d => Some(Message::PrintSubmit),
            _ => Some(Message::Nothing),
        };
    }

    // 连接服务器面板开着时，按键先归三个输入框：⌘V 粘贴、退格、文字都要
    // 进去。Esc 也返回 None，交给 `host::dispatch` 处理（那里只拦 Esc）。
    if app.connect.is_some() {
        return None;
    }

    // 文件选择面板开着时，键盘先归它（↑↓ 选、回车确认、Esc 取消、存储名要收字）。
    //
    // 必须在下面那堆兜底（尤其 `0xff1b => Message::Escape`）之前返回 None：
    // Esc 被当成「关掉所有浮层」时，它不认识选择面板，表现就是面板开着、
    // Esc 按下去毫无反应（实测）。返回 None 后按键落到
    // `host::dispatch` 的 chooser 分支。
    if app.chooser.is_some() {
        return None;
    }

    // 访达 type-ahead：没有文本框在等字时，字母 / 数字 / 退格用来跳到
    // 名字前缀匹配的那一项（macOS 的「打字选中」）。
    //
    // `text_focused` 是「有 text_input 在等字」的信号：搜索框、改名框拿
    // 焦点时字母归它们，这里必须让开，否则同一个字母会被打两遍。
    // 浮层开着时也不能抢：Spotlight 的输入框不是每次都有 IME 焦点报上来。
    let overlay_open = app.spotlight_open
        || app.open_menu.is_some()
        || app.cc_open
        || app.nc_open
        || app.launchpad_open
        || app.status_menu.is_some()
        || app.switcher.is_open();
    if !text_focused && !command && !modifiers.alt && !overlay_open {
        let focused = app.focused;
        let finder = app
            .windows
            .iter()
            .find(|window| window.id == focused)
            .and_then(|window| window.content.finder());
        if let Some(finder) = finder {
            // 对话框 / 改名框开着时不算 type-ahead。
            let typing_elsewhere = finder.goto.is_some()
                || finder.batch.is_some()
                || finder.pending_replace.is_some()
                || finder.renaming.is_some();
            if !typing_elsewhere {
                if *keysym == 0xff08 {
                    // 退格：缩短前缀。
                    return Some(Message::Finder(
                        focused,
                        crate::apps::finder::Msg::TypeaheadBackspace,
                    ));
                }
                // 空格是快速预览，不参与前缀。
                if *keysym != 0x0020 {
                    if let Some(text) = text {
                        if text.chars().any(|ch| !ch.is_control()) {
                            return Some(Message::Finder(
                                focused,
                                crate::apps::finder::Msg::Typeahead(text.clone()),
                            ));
                        }
                    }
                }
            }
        }
    }

    // 设置页正在录制：这一下按键归录制，不再往下走。
    if let Some(action) = app.shortcut_recording {
        let Some(keys) = crate::keymap::keys_from_keysym(*keysym, *modifiers) else {
            return Some(Message::Nothing);
        };
        return match crate::keymap::capture(keys) {
            crate::keymap::Capture::Cancel => Some(Message::ShortcutCaptured(None)),
            crate::keymap::Capture::Clear => Some(Message::ShortcutClear(action)),
            crate::keymap::Capture::Bind(binding) => Some(Message::ShortcutCaptured(Some(binding))),
            crate::keymap::Capture::Ignore => None,
        };
    }

    // 可配置快捷键。文本框有焦点时把编辑类动作让给 widget。
    if let Some(keys) = crate::keymap::keys_from_keysym(*keysym, *modifiers) {
        if let Some(action) = app.settings.shortcuts.action_for(keys) {
            if !(text_focused && action.is_text_editing()) {
                if let Some(message) = crate::keymap::message(action, app.focused_kind()) {
                    return Some(message);
                }
            }
        }
    }

    // ←/→ 只在菜单开着时归外壳。Spotlight 的输入框里它们是「移动光标」，
    // 必须留给 widget——这也是「认不出来就返回 None」那条规矩的由来。
    let menu_keys = app.open_menu.is_some() && !app.spotlight_open;

    let pick = app.spotlight_open
        || menu_keys
        || app.context.is_some()
        || app.launchpad_open
        || app.force_quit_open;

    // X11 keysym：XK_Escape / XK_Left / XK_Up / XK_Right / XK_Down / XK_Return / XK_KP_Enter
    match *keysym {
        0xff1b => Some(Message::Escape),
        0x20 if modifiers.logo => Some(Message::ToggleSpotlight),
        0xff51 if menu_keys => Some(Message::SelectionStep(-1)),
        0xff53 if menu_keys => Some(Message::SelectionStep(1)),
        0xff52 if pick => Some(Message::SelectionMove(-1)),
        0xff54 if pick => Some(Message::SelectionMove(1)),
        0xff0d | 0xff8d if pick => Some(Message::SelectionAccept),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::view_h;

    /// 假平台：只记账，不碰 wayland
    #[derive(Default)]
    struct MockPlatform {
        surfaces: Vec<(Kind, SurfaceSpec)>,
    }

    impl MockPlatform {
        fn apply(&mut self, commands: &[Command]) {
            for command in commands {
                match command {
                    Command::Create { kind, spec } | Command::Relayout { kind, spec } => {
                        if let Some(slot) = self.surfaces.iter_mut().find(|(k, _)| k == kind) {
                            slot.1 = spec.clone();
                        } else {
                            self.surfaces.push((*kind, spec.clone()));
                        }
                    }
                    Command::Destroy { kind } => {
                        self.surfaces.retain(|(k, _)| k != kind);
                    }
                    Command::Keyboard { kind, mode } => {
                        // 原地改：表面还在，只有键盘三态变
                        if let Some(slot) = self.surfaces.iter_mut().find(|(k, _)| k == kind) {
                            slot.1.keyboard = *mode;
                        }
                    }
                    Command::Paint { .. } | Command::Cursor(_) | Command::StartDrag { .. } => {}
                }
            }
        }

        fn kind_of(&self, kind: Kind) -> Option<&SurfaceSpec> {
            self.surfaces
                .iter()
                .find(|(k, _)| *k == kind)
                .map(|(_, spec)| spec)
        }

        fn paints(commands: &[Command]) -> Vec<Kind> {
            commands
                .iter()
                .filter_map(|command| match command {
                    Command::Paint { kind } => Some(*kind),
                    _ => None,
                })
                .collect()
        }
    }

    fn shell() -> Shell {
        let mut app = App::new(false, false, false);
        app.notifications.clear();
        Shell::new(app)
    }

    /// 「这扇窗的表面会不会被建出来」：只有 `Create` 算（置前不重建表面）。
    fn creates_window(commands: &[Command], id: u64) -> bool {
        commands.iter().any(|command| match command {
            Command::Create {
                kind: Kind::Window(kind_id),
                ..
            } => *kind_id == id,
            _ => false,
        })
    }

    #[test]
    fn first_sync_creates_one_surface_per_kind() {
        let mut shell = shell();
        let commands = shell.sync().expect("同步");
        let mut platform = MockPlatform::default();
        platform.apply(&commands);

        assert_eq!(platform.surfaces.len(), shell.host().len());
        assert_eq!(
            commands
                .iter()
                .filter(|c| matches!(c, Command::Create { .. }))
                .count(),
            platform.surfaces.len(),
            "第一次同步全是 Create"
        );

        // 菜单栏与壁纸的规格要说得清
        assert_eq!(
            platform.kind_of(Kind::Menubar).unwrap().layer,
            Layer::Top,
            "菜单栏在 Top 层"
        );
        assert_eq!(
            platform.kind_of(Kind::Wallpaper).unwrap().layer,
            Layer::Background
        );
        assert_eq!(
            platform.kind_of(Kind::Wallpaper).unwrap().keyboard,
            KeyboardInteractivity::None
        );
    }

    #[test]
    fn second_sync_is_a_no_op() {
        let mut shell = shell();
        shell.sync().expect("第一次");
        let commands = shell.sync().expect("第二次");

        assert!(
            commands.is_empty(),
            "状态没变就不该再有命令，实际 {commands:?}"
        );
    }

    /// 多屏：接上第二块输出后，外壳要真的**给那块输出建**一条菜单栏和一张壁纸，
    /// 而且 `SurfaceSpec::output` 得写出输出名（wayland 靠这个名字找 `wl_output`）。
    ///
    /// 主屏故意报成设计基线 1512×860：`Message::Niri` 会把视口改成主屏尺寸，
    /// 这里不改，免得污染别的测试共用的全局视口。
    #[test]
    fn a_second_output_gets_its_own_menubar_and_wallpaper() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        let output = |name: &str, x: i32, width: u32, height: u32| aqua_niri::Output {
            name: name.into(),
            x,
            y: 0,
            width,
            height,
            scale: 1.0,
            transform: "Normal".into(),
            modes: Vec::new(),
            current_mode: None,
        };
        let commands = shell
            .tick([Message::Niri(aqua_niri::Event::Outputs(vec![
                output("Virtual-1", 0, 1512, 860),
                output("HDMI-A-1", 1512, 1280, 900),
            ]))])
            .expect("输出事件");
        platform.apply(&commands);

        let second_bar = platform.kind_of(Kind::MenubarOn(1)).expect("副屏菜单栏");
        assert_eq!(
            second_bar.output.as_deref(),
            Some("HDMI-A-1"),
            "菜单栏必须点名挂到副屏那块输出上"
        );
        assert_eq!(second_bar.layer, Layer::Top);

        let second_wall = platform.kind_of(Kind::WallpaperOn(1)).expect("副屏壁纸");
        assert_eq!(second_wall.output.as_deref(), Some("HDMI-A-1"));
        assert_eq!(
            platform.kind_of(Kind::Wallpaper).unwrap().output.as_deref(),
            Some("Virtual-1"),
            "主屏壁纸仍然挂在主屏"
        );

        // 副屏上不该长出 Dock，也不该多出第二套通知/控制中心
        assert!(platform.kind_of(Kind::Dock).unwrap().output.as_deref() == Some("Virtual-1"));
        assert_eq!(
            platform
                .surfaces
                .iter()
                .filter(|(kind, _)| matches!(kind, Kind::Menubar | Kind::MenubarOn(_)))
                .count(),
            2
        );
    }

    #[test]
    fn moving_a_window_only_relayouts_that_surface() {
        let mut shell = shell();
        shell.sync().expect("第一次");

        // 手动挪一下第一个窗口，扮演拖拽结束
        shell.app.windows[0].x += 40.0;
        shell.app.windows[0].y += 24.0;

        let commands = shell.sync().expect("再同步");
        let window = shell.app.windows[0].id;

        assert!(
            commands.iter().any(|c| matches!(
                c,
                Command::Relayout { kind: Kind::Window(id), .. } if *id == window
            )),
            "窗口挪了要 Relayout，实际 {commands:?}"
        );
        assert!(
            !commands.iter().any(|c| matches!(c, Command::Create { .. })),
            "表面已经在了，不该重建"
        );
    }

    #[test]
    fn minimizing_a_window_destroys_its_surface() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        let window = shell.app.windows[0].id;
        let commands = shell
            .tick([Message::WindowAction(
                window,
                crate::window::Action::Minimize,
            )])
            .expect("最小化");
        platform.apply(&commands);

        assert!(
            platform.kind_of(Kind::Window(window)).is_none(),
            "表面该没了"
        );
        assert!(
            commands
                .iter()
                .any(|c| matches!(c, Command::Destroy { kind: Kind::Window(id) } if *id == window)),
            "要明确发 Destroy，实际 {commands:?}"
        );
    }

    #[test]
    fn animation_tick_does_not_repaint_window_pixels() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        // 开窗动画：像素从第一帧起就不变，只有 margin 在动。
        shell.app.windows[0].anim = crate::window::Anim::opening();
        let commands = shell.tick([Message::WindowAnimTick]).expect("动画 tick");

        assert!(
            MockPlatform::paints(&commands).is_empty(),
            "动画 tick 不该重画任何表面，实际 {commands:?}"
        );
        assert!(
            commands
                .iter()
                .any(|c| matches!(c, Command::Relayout { kind: Kind::Window(id), .. } if *id == shell.app.windows[0].id)),
            "位置还是要靠 Relayout 推过去，实际 {commands:?}"
        );
    }

    #[test]
    fn typing_in_settings_does_not_repaint_the_whole_desktop() {
        let mut app = App::new(false, false, false);
        app.activate_app("settings");
        let id = app
            .windows
            .iter()
            .rev()
            .find(|window| window.app == "settings")
            .expect("设置窗口")
            .id;

        let dirty = dirty_of(
            &app,
            &Message::Settings(id, crate::apps::settings::Msg::SettingsSearch("abc".into())),
        );
        assert!(
            matches!(&dirty, Dirty::These(kinds) if kinds == &vec![Kind::Window(id)]),
            "设置里打字只该重画设置窗口，实际 {dirty:?}"
        );

        let dirty = dirty_of(
            &app,
            &Message::Settings(
                id,
                crate::apps::settings::Msg::SetAppearance(crate::config::Appearance::Dark),
            ),
        );
        assert!(matches!(dirty, Dirty::All), "换外观仍要整屏重画");
    }

    #[test]
    fn dock_click_brings_the_app_to_front_and_repaints() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));
        // 前台窗口再点 Dock 会收起，所以先把焦点让给「别的 app」，
        // 这一条才测得到「点 Dock 把 Finder 提到前台」。
        shell.app.focused = u64::MAX;

        let dock = shell.host().content(Kind::Dock).expect("有 Dock");
        let point = (
            dock.x + 8.0 + 18.0,
            dock.y + dock.height - aqua_theme::metrics::DOCK_HEIGHT / 2.0,
        );

        let mut commands = Vec::new();
        for state in [
            aqua_layer::ButtonState::Pressed,
            aqua_layer::ButtonState::Released,
        ] {
            commands.extend(
                shell
                    .input(&aqua_layer::InputEvent::PointerButton {
                        surface: 0,
                        x: point.0,
                        y: point.1,
                        button: aqua_layer::MouseButton::Left,
                        state,
                        serial: 3,
                    })
                    .expect("输入"),
            );
        }

        // 点 Dock 现在会唤起应用（可能改 z 序、还原窗口），保守全画
        let paints = MockPlatform::paints(&commands);
        assert!(paints.contains(&Kind::Dock), "Dock 自己总得画：{paints:?}");
        assert!(
            paints.contains(&Kind::Window(1)),
            "Finder 的前窗要跟着重画（置顶/还原）：{paints:?}"
        );
        assert_eq!(
            shell.app.focused, 1,
            "点 Finder 的 Dock 图标应当把它的前窗置顶"
        );
    }

    #[test]
    fn dock_click_on_a_stopped_app_creates_its_window_surface() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        // calendar 在种子里是「没运行」，点它应当启动并开一扇窗
        let position = crate::dock::items()
            .iter()
            .position(|item| item.key == "calendar")
            .expect("Dock 里有 Calendar");
        let shell_dock = shell.host().content(Kind::Dock).expect("有 Dock");

        // 第 position 个格子的中心：左边距 8 + position ×（36 图标 + 9 间距）+ 半个图标
        let x = shell_dock.x
            + aqua_theme::metrics::DOCK_PAD
            + position as f32 * (aqua_theme::metrics::DOCK_ICON + aqua_theme::metrics::DOCK_GAP)
            + aqua_theme::metrics::DOCK_ICON / 2.0;

        let _ = shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x,
                y: shell_dock.y + shell_dock.height - aqua_theme::metrics::DOCK_HEIGHT / 2.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 5,
            })
            .expect("按下");
        let commands = shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x,
                y: shell_dock.y + shell_dock.height - aqua_theme::metrics::DOCK_HEIGHT / 2.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Released,
                serial: 6,
            })
            .expect("松手启动");

        let opened = shell
            .app
            .windows
            .iter()
            .find(|model| model.app == "calendar")
            .expect("点 Calendar 应当开一扇属于它的窗口");

        assert!(
            creates_window(&commands, opened.id),
            "新窗口要建一块表面：{commands:?}"
        );
        assert!(shell.app.running[position], "启动后 Dock 指示点要亮");
    }

    #[test]
    fn dock_click_restores_a_minimised_window_of_the_same_app() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        // 窗口 1 是前台那扇，收进 Dock
        shell
            .tick([Message::WindowAction(1, crate::window::Action::Minimize)])
            .expect("最小化");
        assert!(
            !shell.host().kinds().contains(&Kind::Window(1)),
            "收起来就不该再有表面"
        );

        let position = crate::dock::items()
            .iter()
            .position(|item| item.key == "finder")
            .expect("Dock 里有 Finder");
        let dock = shell.host().content(Kind::Dock).expect("有 Dock");
        let x = dock.x
            + aqua_theme::metrics::DOCK_PAD
            + position as f32 * (aqua_theme::metrics::DOCK_ICON + aqua_theme::metrics::DOCK_GAP)
            + aqua_theme::metrics::DOCK_ICON / 2.0;

        shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x,
                y: dock.y + dock.height - aqua_theme::metrics::DOCK_HEIGHT / 2.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 61,
            })
            .expect("按下 Dock 上的 Finder");
        shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x,
                y: dock.y + dock.height - aqua_theme::metrics::DOCK_HEIGHT / 2.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Released,
                serial: 62,
            })
            .expect("松手点 Dock 上的 Finder");

        assert!(
            !shell
                .app
                .windows
                .iter()
                .find(|m| m.id == 1)
                .expect("窗口 1 还在")
                .minimized,
            "再点一次 Dock 要把最小化的窗口还原"
        );
    }

    #[test]
    fn a_zoomed_window_has_no_shadow_bleed() {
        let mut app = App::new(false, false, false);
        app.windows[0].zoomed = true;
        let id = app.windows[0].id;

        let scene = surfaces::scene(&app, &surfaces::Overlays::default());
        let surface = scene
            .iter()
            .find(|surface| surface.kind == Kind::Window(id))
            .expect("窗口表面");

        assert_eq!(surface.bleed(), surfaces::Bleed::NONE, "最大化不留投影");
        assert!(
            surface.rect.x + surface.rect.width <= view_w() + 0.5
                && surface.rect.y + surface.rect.height <= view_h() + 0.5,
            "表面不能超出输出：{:?}",
            surface.rect
        );
    }

    /// 手动拖到铺满整屏的普通窗口（`zoomed == false`）同样不能带外扩：
    /// `Surface::new` 会把伸出屏幕的那几边夹成 0，剩下一圈不完整的 padding，
    /// `inset()` 一垫就把内容挤窄、整体错位（真机：最大化窗口收进 Dock 再点回来，
    /// 侧栏被画到屏幕外、标题栏里的红绿灯从 x=80 跳到 x=57）。
    #[test]
    fn a_window_filling_the_output_has_no_shadow_bleed() {
        let mut app = App::new(false, false, false);
        app.windows[0].x = 0.0;
        app.windows[0].y = crate::menubar::HEIGHT;
        app.windows[0].w = view_w();
        app.windows[0].h = view_h() - crate::menubar::HEIGHT;
        app.windows[0].zoomed = false;
        let id = app.windows[0].id;

        let scene = surfaces::scene(&app, &surfaces::Overlays::default());
        let surface = scene
            .iter()
            .find(|surface| surface.kind == Kind::Window(id))
            .expect("窗口表面");

        assert_eq!(surface.bleed(), surfaces::Bleed::NONE, "铺满整屏不留投影");
        assert_eq!(surface.rect.width, view_w(), "表面正好等于输出宽");
        assert_eq!(
            surface.rect.height,
            view_h() - crate::menubar::HEIGHT,
            "表面正好等于菜单栏以下的高度"
        );
    }

    /// 收进 Dock 不许清掉最大化状态：点回来还是最大化（macOS 行为）。
    /// 清了的话窗口几何仍是满屏、外扩却按普通窗口算，表面会被裁歪。
    #[test]
    fn minimising_keeps_the_zoom_state() {
        let mut app = App::new(false, false, false);
        let id = app.windows[1].id;

        app.zoom_window(id);
        assert!(app.windows[1].zoomed, "先最大化");

        app.minimise_window(id);
        assert!(app.windows[1].minimized, "收进 Dock");
        assert!(app.windows[1].zoomed, "最大化状态要留着");

        // 收起来时几何仍是「菜单栏以下铺满」，但表面对它已经没有外扩了
        let scene = surfaces::scene(&app, &surfaces::Overlays::default());
        assert!(
            !scene.iter().any(|surface| surface.kind == Kind::Window(id)),
            "最小化的窗口不该再有表面"
        );
    }

    /// 端到端：点控制中心的 Wi-Fi 一行，状态真的翻过去。
    #[test]
    fn clicking_the_wifi_row_in_control_center_flips_it() {
        let mut app = App::new(false, true, false);
        app.cc = Default::default();
        let mut shell = Shell::new(app);
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        let cc = shell
            .host()
            .content(Kind::ControlCenter)
            .expect("控制中心表面该在");

        // 面板留白 8 + 卡片留白 12 + 卡片头 16 + 间距 12 + 第一行 26 的一半
        let row = (cc.x + 80.0, cc.y + 8.0 + 12.0 + 16.0 + 12.0 + 13.0);
        // 右侧独立开关：卡片内容宽 148-24，开关 26 宽贴右，取它的中心
        let switch = (cc.x + 8.0 + 12.0 + (148.0 - 24.0) - 13.0, row.1);
        assert!(shell.app.cc.wifi, "前提：Wi-Fi 默认开着");

        // 行体不再是开关：点正文不能把无线关掉（文档 5.7.9 的点击陷阱）
        for state in [
            aqua_layer::ButtonState::Pressed,
            aqua_layer::ButtonState::Released,
        ] {
            shell
                .input(&aqua_layer::InputEvent::PointerButton {
                    surface: 0,
                    x: row.0,
                    y: row.1,
                    button: aqua_layer::MouseButton::Left,
                    state,
                    serial: 13,
                })
                .expect("点 Wi-Fi 行体");
        }
        assert!(shell.app.cc.wifi, "点行体不该改射频状态");
        assert_eq!(
            shell.app.cc_expanded,
            Some(crate::control_center::Expand::Wifi),
            "点行体应该展开 Wi-Fi 列表"
        );

        for state in [
            aqua_layer::ButtonState::Pressed,
            aqua_layer::ButtonState::Released,
        ] {
            shell
                .input(&aqua_layer::InputEvent::PointerButton {
                    surface: 0,
                    x: switch.0,
                    y: switch.1,
                    button: aqua_layer::MouseButton::Left,
                    state,
                    serial: 14,
                })
                .expect("点 Wi-Fi 开关");
        }

        assert!(!shell.app.cc.wifi, "只有右侧 switch 才关 Wi-Fi");
    }

    /// 端到端：在显示器滑杆上按下去，亮度要跟着指针走。
    #[test]
    fn pressing_the_brightness_slider_sets_the_value() {
        let mut app = App::new(false, true, false);
        app.cc = Default::default();
        let mut shell = Shell::new(app);
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        let cc = shell
            .host()
            .content(Kind::ControlCenter)
            .expect("控制中心表面该在");

        // 滑杆轨道：面板左边距 8 + 卡片留白 12，宽 304 - 24
        let track_left = cc.x + 8.0 + 12.0;
        let track_w = 304.0 - 24.0;
        // 连接卡片 160 + 间隙 8，滑杆卡片高 76，轨道贴着卡片底部（留白 12、轨高 20）
        let y = cc.y + 8.0 + 160.0 + 8.0 + 76.0 - 12.0 - 10.0;
        let x = track_left + track_w * 0.8;

        shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x,
                y,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 14,
            })
            .expect("按下滑杆");

        let brightness = shell.app.cc.brightness;
        assert!(
            (brightness - 0.8).abs() < 0.06,
            "按在 80% 处，亮度该在 0.8 附近，实际 {brightness}"
        );
    }

    #[test]
    fn clock_tick_only_repaints_the_menubar() {
        let mut shell = shell();
        shell.sync().expect("第一次");

        let commands = shell.tick([Message::Tick]).expect("走秒");
        assert_eq!(MockPlatform::paints(&commands), vec![Kind::Menubar]);
    }

    /// 同一分钟内再 Tick：时钟文本没变，菜单栏不该重画（S1）。
    ///
    /// 以前是 `Dirty::These([Menubar, Osd])` 每秒一次——60 次里有 59 次像素
    /// 完全一样，还把壁纸亮度、IME 查询这些顺带成本也放大了 60 倍。
    #[test]
    fn a_tick_inside_the_same_minute_leaves_the_menubar_alone() {
        let mut shell = shell();
        shell.sync().expect("第一次");
        // 第一拍：补首帧，菜单栏要画一次
        shell.tick([Message::Tick]).expect("首帧");
        // 第二拍：同一分钟内，没有 OSD 时一条 paint 都不该有
        let commands = shell.tick([Message::Tick]).expect("同一分钟");
        assert!(
            !MockPlatform::paints(&commands).contains(&Kind::Menubar),
            "同一分钟内秒针不该重画菜单栏：{:?}",
            MockPlatform::paints(&commands)
        );
    }

    /// 端到端：点菜单栏 File → 点第一项 New Finder Window → 真的多一扇窗。
    ///
    /// 这条用例走的是和真机一样的命中路径（先命中菜单栏表面，再命中菜单表面），
    /// 能兜住「菜单能展开、但项点了没反应」这类问题。
    #[test]
    fn clicking_new_finder_window_in_the_file_menu_opens_a_window() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        let file = (
            crate::menubar::title_x(&shell.app, 2, true) + 10.0,
            crate::menubar::HEIGHT / 2.0,
        );

        let mut commands = Vec::new();
        for state in [
            aqua_layer::ButtonState::Pressed,
            aqua_layer::ButtonState::Released,
        ] {
            commands.extend(
                shell
                    .input(&aqua_layer::InputEvent::PointerButton {
                        surface: 0,
                        x: file.0,
                        y: file.1,
                        button: aqua_layer::MouseButton::Left,
                        state,
                        serial: 7,
                    })
                    .expect("点菜单栏"),
            );
        }
        platform.apply(&commands);

        assert_eq!(shell.app.open_menu, Some(2), "点 File 要展开它的菜单");
        let menu = shell.host().content(Kind::Menu).expect("菜单表面该建出来");

        // 面板顶留白 5 + 第一行 24 的一半
        let item = (menu.x + menu.width / 2.0, menu.y + 5.0 + 12.0);

        let mut commands = Vec::new();
        for state in [
            aqua_layer::ButtonState::Pressed,
            aqua_layer::ButtonState::Released,
        ] {
            commands.extend(
                shell
                    .input(&aqua_layer::InputEvent::PointerButton {
                        surface: 0,
                        x: item.0,
                        y: item.1,
                        button: aqua_layer::MouseButton::Left,
                        state,
                        serial: 8,
                    })
                    .expect("点菜单项"),
            );
        }
        platform.apply(&commands);

        assert_eq!(shell.app.open_menu, None, "点完要收菜单");
        assert_eq!(shell.app.windows.len(), 3, "New Finder Window 该多一扇窗");

        let opened = shell
            .app
            .windows
            .last()
            .map(|model| model.id)
            .expect("有新窗口");
        assert!(
            platform.kind_of(Kind::Window(opened)).is_some(),
            "新窗口要真的建出表面"
        );
    }

    /// 菜单项压在 Dock 上时，合成器可能把点击报成 Dock。
    ///
    /// 贴底弹出的右键菜单最后几项和 Dock 是重叠的；niri 的指针焦点偶尔还停在
    /// 上一帧的 Dock 上，事件下标就是 Dock。以前外壳无条件信下标，菜单收不
    /// 到点击，表现为「点菜单项没反应、菜单也不关」。菜单 z 序最高，
    /// 坐标命中在它里面就该把点击还给菜单。
    #[test]
    fn menu_item_click_lands_even_if_the_compositor_reports_the_dock() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        let dock = shell.host().content(Kind::Dock).expect("Dock 表面");
        shell.app.context = Some(crate::menu::ContextMenu::new(
            dock.x + 20.0,
            (dock.y - 10.0).max(crate::menubar::HEIGHT + 8.0),
            vec![crate::menu::Item::action(
                "关于本机",
                None,
                crate::menu::Command::AboutMac,
            )],
        ));
        platform.apply(&shell.sync().expect("开右键菜单"));

        let menu = shell
            .host()
            .content(Kind::ContextMenu)
            .expect("右键菜单表面");
        assert!(
            menu.y + menu.height > dock.y,
            "用例前提：菜单要盖到 Dock（menu={menu:?} dock={dock:?}）"
        );

        shell.set_surface_kinds(&[(Kind::Dock, 0), (Kind::ContextMenu, 1)]);
        let before = shell.app.windows.len();

        let commands = shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x: menu.x + menu.width / 2.0,
                y: menu.y + menu.height / 2.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 21,
            })
            .expect("点菜单项");
        platform.apply(&commands);

        assert!(shell.app.context.is_none(), "点完菜单要收");
        assert_eq!(
            shell.app.windows.len(),
            before + 1,
            "菜单项的命令要真的执行（关于本机 = 多一扇窗）"
        );
    }

    /// 两扇以上脏文稿：先给「全部存储 / 全部放弃 / 取消」，不能只问第一扇
    /// 就把退出挂在那里。
    #[test]
    fn quitting_many_dirty_documents_offers_save_all_first() {
        let mut app = App::new(false, false, false);
        let _ = app.update(Message::Run(crate::menu::Command::NewDocument));
        let first = app.focused;
        let _ = app.update(Message::Run(crate::menu::Command::NewDocument));
        let second = app.focused;

        for id in [first, second] {
            if let Some(model) = app.windows.iter_mut().find(|model| model.id == id) {
                if let Some(editor) = model.content.editor_mut() {
                    editor.dirty = true;
                }
            }
        }

        let _ = app.update(Message::Run(crate::menu::Command::QuitApp));
        assert_eq!(
            app.confirm.as_ref().map(|confirm| &confirm.action),
            Some(&crate::app::ConfirmAction::QuitAll("editor")),
            "多份脏文稿要先问全部存储还是全部放弃"
        );
        assert_eq!(app.pending_quit, None, "批处理不经过逐窗挂起");
        assert_eq!(
            app.windows
                .iter()
                .filter(|model| model.app == "editor")
                .count(),
            2,
            "还没做选择，文稿一份都不能少"
        );

        let _ = app.update(Message::ConfirmDiscard);
        assert!(
            !app.windows.iter().any(|model| model.app == "editor"),
            "「全部放弃」要把整个应用退掉"
        );
    }

    /// 只有一份脏文稿时 ⌘Q 走逐窗确认；在「存储为」里点取消等于放弃退出。
    /// 不把 `pending_quit` 清掉的话，下次关这扇窗会顺手退掉整个编辑器。
    #[test]
    fn cancelling_the_save_sheet_gives_up_the_pending_quit() {
        let mut app = App::new(false, false, false);
        let _ = app.update(Message::Run(crate::menu::Command::NewDocument));
        let id = app.focused;
        if let Some(model) = app.windows.iter_mut().find(|model| model.id == id) {
            if let Some(editor) = model.content.editor_mut() {
                editor.dirty = true;
            }
        }

        let _ = app.update(Message::Run(crate::menu::Command::QuitApp));
        assert_eq!(app.pending_quit, Some("editor"), "逐窗确认要挂起退出");
        assert!(
            app.confirm.is_none(),
            "一份脏文稿不该弹「全部存储 / 全部放弃」"
        );

        let _ = app.update(Message::Editor(id, crate::apps::editor::Msg::ConfirmSave));
        let _ = app.update(Message::Editor(
            id,
            crate::apps::editor::Msg::Sheet(crate::apps::sheet::Msg::Cancel),
        ));

        assert_eq!(app.pending_quit, None, "取消「存储为」之后不能再记着退出");
        assert!(
            app.windows.iter().any(|model| model.id == id),
            "取消退出不能顺手把文稿窗口关掉"
        );
    }

    /// logind 失败时要退回来：不能把用户永远留在「正在关机」页。
    #[test]
    fn a_failed_power_command_returns_to_the_previous_session() {
        let mut app = App::new(false, false, false);
        app.notifications.clear();

        let _ = app.update(Message::Run(crate::menu::Command::ShutDown));
        assert_eq!(app.session, crate::app::Session::ShuttingDown);

        let _ = app.update(Message::Bridge(aqua_bridge::Event::PowerFailed {
            action: aqua_bridge::PowerAction::ShutDown,
            message: "没有 logind".to_string(),
        }));

        assert_eq!(
            app.session,
            crate::app::Session::Awake,
            "失败后要回退会话状态"
        );
        assert!(
            app.notifications
                .first()
                .is_some_and(|note| note.body.contains("关机") && note.body.contains("没有 logind")),
            "失败原因要作为提示写出来"
        );
    }

    /// 菜单栏的应用名和应用菜单必须来自同一个前台判断。
    #[test]
    fn menu_bar_and_application_menu_agree_on_a_real_window() {
        let mut app = App::new(false, false, false);
        // 用户点过真实窗口：内置窗口的 focused 标记被让出去。
        app.focused = u64::MAX;
        app.niri.windows.push(aqua_niri::ForeignWindow {
            id: 42,
            title: "vim".to_string(),
            app_id: "foot".to_string(),
            pid: None,
            focused: true,
            workspace_id: Some(1),
            minimized: false,
            urgent: false,
            floating: true,
            layout: aqua_niri::WindowLayout {
                tile_pos: None,
                offset: (0.0, 0.0),
                size: (800, 600),
                tile_size: (800.0, 600.0),
            },
        });

        assert_eq!(
            app.front(),
            crate::app::Front::Native {
                id: 42,
                name: "终端".to_string(),
            },
            "foot 要按 Dock 的名字显示成终端"
        );
        assert_eq!(crate::menu::app_name(&app), "终端");
        let application = crate::menu::menus(&app)
            .into_iter()
            .find(|menu| menu.title == "终端")
            .expect("应用菜单要跟着前台应用走");
        assert!(
            application.items.iter().any(|item| matches!(
                item,
                crate::menu::Item::Action {
                    command: Some(crate::menu::Command::QuitApp),
                    ..
                }
            )),
            "应用菜单里的退出要作用在这个真实应用上"
        );
    }

    /// 通道断掉之后不能装作没发生：窗口操作会全部失效，只提示一次。
    #[test]
    fn a_dead_compositor_channel_is_reported_once() {
        let mut app = App::new(false, false, false);
        app.notifications.clear();
        let (tx, rx) = std::sync::mpsc::channel();
        drop(rx);
        app.set_niri_commands(tx);

        app.niri_command(aqua_niri::Command::PowerOnMonitors);
        assert!(app.niri_cmd.is_none(), "断掉的通道要丢回 None");
        assert_eq!(app.notifications.len(), 1);
        assert!(
            app.notifications[0].body.contains("合成器"),
            "提示要说清是合成器断了"
        );

        app.niri_command(aqua_niri::Command::PowerOnMonitors);
        assert_eq!(app.notifications.len(), 1, "同一条断线不能反复提示");
    }

    /// 服务层断开同理；音量/网络/电源全靠它，静默失败等于按了没反应。
    #[test]
    fn a_dead_service_channel_is_reported_once() {
        let mut app = App::new(false, false, false);
        app.notifications.clear();
        let (tx, rx) = std::sync::mpsc::channel();
        drop(rx);
        app.set_bridge_commands(tx);

        app.bridge_command(aqua_bridge::Command::ReadClipboard);
        assert!(app.bridge_cmd.is_none());
        assert_eq!(app.notifications.len(), 1);
        assert!(app.notifications[0].body.contains("服务层"));
        app.bridge_command(aqua_bridge::Command::ReadClipboard);
        assert_eq!(app.notifications.len(), 1);
    }

    /// 「隐藏 / 退出 <应用>」要覆盖同一个 app_id 的所有窗口，不只前台那扇。
    #[test]
    fn a_real_app_is_grouped_by_app_id_for_hide_and_quit() {
        let mut app = App::new(false, false, false);
        app.focused = u64::MAX;
        let window = |id: u64, app_id: &str, focused: bool| aqua_niri::ForeignWindow {
            id,
            title: String::new(),
            app_id: app_id.to_string(),
            pid: None,
            focused,
            workspace_id: Some(1),
            minimized: false,
            urgent: false,
            floating: true,
            layout: aqua_niri::WindowLayout {
                tile_pos: None,
                offset: (0.0, 0.0),
                size: (800, 600),
                tile_size: (800.0, 600.0),
            },
        };
        app.niri.windows = vec![
            window(42, "foot", true),
            window(43, "foot", false),
            window(44, "firefox", false),
            window(45, "", false),
        ];

        assert_eq!(
            app.native_app_windows(42),
            vec![42, 43],
            "foot 的两扇窗一起"
        );
        assert_eq!(
            app.native_app_windows(45),
            vec![45],
            "app_id 为空的窗口不能跟别的应用混在一起"
        );
    }

    /// ⌘Q 遇到未保存文稿：先弹关窗确认，确认丢弃后才真正退出整个应用。
    #[test]
    fn quitting_waits_for_a_dirty_editor() {
        let mut app = App::new(false, false, false);
        let _ = app.update(Message::Run(crate::menu::Command::NewDocument));
        let id = app.focused;
        if let Some(model) = app.windows.iter_mut().find(|model| model.id == id) {
            if let Some(editor) = model.content.editor_mut() {
                editor.dirty = true;
            }
        }

        let _ = app.update(Message::Run(crate::menu::Command::QuitApp));
        assert_eq!(app.pending_quit, Some("editor"));
        assert!(
            app.windows.iter().any(|model| model.id == id),
            "确认之前不能把文稿窗口扔掉"
        );
        let confirming = app
            .windows
            .iter()
            .find(|model| model.id == id)
            .and_then(|model| model.content.editor())
            .is_some_and(|editor| editor.confirm_close);
        assert!(confirming, "要向用户显示关窗确认");

        let _ = app.update(Message::Editor(
            id,
            crate::apps::editor::Msg::ConfirmDiscard,
        ));
        assert!(!app.windows.iter().any(|model| model.app == "editor"));
        assert_eq!(app.pending_quit, None, "确认后要把挂起的退出做完");
    }

    /// 端到端：按住通知往左划，松手后通知消失。
    #[test]
    fn dragging_a_notification_away_dismisses_it() {
        let mut app = App::new(false, false, false);
        app.notifications = crate::notification::seed();
        let mut shell = Shell::new(app);
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        let stack = shell
            .host()
            .content(Kind::Notification)
            .expect("通知表面该在");

        let y = stack.y + 24.0;
        let start = stack.x + stack.width / 2.0;

        let mut commands = Vec::new();
        commands.extend(
            shell
                .input(&aqua_layer::InputEvent::PointerButton {
                    surface: 0,
                    x: start,
                    y,
                    button: aqua_layer::MouseButton::Left,
                    state: aqua_layer::ButtonState::Pressed,
                    serial: 9,
                })
                .expect("按住"),
        );

        // 两次移动：第一次定锚点，第二次才是位移
        for (serial, x) in [(10, start - 6.0), (11, start - 100.0)] {
            commands.extend(
                shell
                    .input(&aqua_layer::InputEvent::PointerMotion { surface: 0, x, y })
                    .expect("划动"),
            );
        }

        commands.extend(
            shell
                .input(&aqua_layer::InputEvent::PointerButton {
                    surface: 0,
                    x: start - 100.0,
                    y,
                    button: aqua_layer::MouseButton::Left,
                    state: aqua_layer::ButtonState::Released,
                    serial: 12,
                })
                .expect("松手"),
        );
        platform.apply(&commands);

        assert_eq!(shell.app.notifications.len(), 1, "划走一张，剩一张");
        assert!(
            !commands.iter().any(|command| matches!(
                command,
                Command::Create {
                    kind: Kind::Window(_),
                    ..
                }
            )),
            "划走不是点击，不该顺手开应用"
        );
    }

    /// 端到端：按在窗口右下角拖动 → 命中带真的在视图里（没被内容遮住），
    /// 窗口两轴一起变大，并且发出了重排。
    #[test]
    fn dragging_a_window_corner_resizes_it() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        let window = 1;
        let content = shell
            .host()
            .content(Kind::Window(window))
            .expect("窗口表面");
        let (x0, y0) = (content.x, content.y);
        let (w0, h0) = (content.width, content.height);

        let mut commands = shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x: x0 + w0 - 3.0,
                y: y0 + h0 - 3.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 21,
            })
            .expect("按住角");

        assert!(
            shell.app.resize.is_some(),
            "按在右下角该起一次缩放（命中带被内容挡住就会变成普通拖拽）"
        );
        assert!(shell.app.drag.is_none(), "缩放和拖拽不能同时挂着");

        commands.extend(
            shell
                .input(&aqua_layer::InputEvent::PointerMotion {
                    surface: 0,
                    x: x0 + w0 + 21.0,
                    y: y0 + h0 + 17.0,
                })
                .expect("拖角"),
        );

        let model = shell
            .app
            .windows
            .iter()
            .find(|m| m.id == window)
            .expect("窗口还在");
        assert_eq!((model.w, model.h), (w0 + 24.0, h0 + 20.0));
        assert_eq!((model.x, model.y), (x0, y0), "左上角要钉住");

        assert!(
            commands.iter().any(|c| matches!(
                c,
                Command::Relayout { kind: Kind::Window(id), .. } if *id == window
            )),
            "尺寸变了要 Relayout，实际 {commands:?}"
        );
    }

    /// 绿灯缩放：铺满菜单栏以下的整块输出，再点一次回到原样。
    #[test]
    fn zooming_a_window_fills_the_work_area_and_restores() {
        let mut app = App::new(false, false, false);
        app.notifications.clear();
        let id = app.focused;
        let before = app
            .windows
            .iter()
            .find(|m| m.id == id)
            .map(|m| (m.x, m.y, m.w, m.h))
            .expect("种子窗口");

        let _ = app.update(Message::WindowAction(id, crate::window::Action::Zoom));
        let model = app.windows.iter().find(|m| m.id == id).expect("窗口还在");
        assert!(model.zoomed, "绿灯要真的置上最大化标记");
        assert_eq!(
            (model.x, model.y, model.w, model.h),
            (
                0.0,
                crate::menubar::HEIGHT,
                crate::app::view_w(),
                crate::app::view_h() - crate::menubar::HEIGHT
            ),
            "最大化 = 菜单栏以下铺满，不能留外扩（外扩会被合成器裁掉）"
        );

        let _ = app.update(Message::WindowAction(id, crate::window::Action::Zoom));
        let model = app.windows.iter().find(|m| m.id == id).expect("窗口还在");
        assert!(!model.zoomed);
        assert_eq!(
            (model.x, model.y, model.w, model.h),
            before,
            "再点一次绿灯要回到原来的几何，不能只把标记清掉"
        );
    }

    /// 指针离开 Dock：放大状态要收掉。
    ///
    /// Dock 只能靠自己的 pointer 事件发 `on_exit`；被启动台/菜单盖住时它收不到，
    /// 放大就永远卡在那个图标上（真机复现）。这里直接验宿主侧的对账。
    #[test]
    fn leaving_the_dock_clears_the_magnified_icon() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        shell.app.dock_hover = Some(300.0);
        shell.set_surface_kinds(&[(Kind::Dock, 0), (Kind::Menubar, 1)]);

        // 指针在菜单栏上动：说明已经离开 Dock 了
        let commands = shell
            .input(&aqua_layer::InputEvent::PointerMotion {
                surface: 1,
                x: 640.0,
                y: 16.0,
            })
            .expect("动一下");
        assert_eq!(shell.app.dock_hover, None, "离开 Dock 要收掉放大");
        assert!(
            MockPlatform::paints(&commands).contains(&Kind::Dock),
            "收放大得重画 Dock，实际 {commands:?}"
        );

        // 在 Dock 自己身上动：不能误清。坐标是**表面内**的，图标行贴着玻璃条底部。
        shell.app.dock_hover = Some(420.0);
        let dock = shell.host().content(Kind::Dock).expect("Dock 表面");
        let _ = shell
            .input(&aqua_layer::InputEvent::PointerMotion {
                surface: 0,
                x: dock.x + 196.0,
                y: dock.y + dock.height - 20.0,
            })
            .expect("在 Dock 上动");
        assert!(
            shell.app.dock_hover.is_some(),
            "指针还在 Dock 上时放大不能收（实际 {:?}）",
            shell.app.dock_hover
        );
    }

    /// 点 Dock 图标时不能把放大状态清掉。
    ///
    /// 按下那一刻合成器报的表面下标可能还是上一帧的（新窗口刚映射），旧代码
    /// 拿它和 Dock 对账，直接把 `dock_hover` 清成 None——视觉上就是图标被点
    /// 一下立刻缩小。按钮事件不该参与「指针离开 Dock」的对账。
    #[test]
    fn pressing_a_dock_icon_keeps_it_magnified() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        shell.app.dock_hover = Some(300.0);
        shell.set_surface_kinds(&[(Kind::Dock, 0), (Kind::Menubar, 1)]);
        let dock = shell.host().content(Kind::Dock).expect("Dock 表面");

        let _ = shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 1, // 故意给一个过期的下标
                x: dock.x + 60.0,
                y: dock.y + dock.height - aqua_theme::metrics::DOCK_HEIGHT / 2.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 33,
            })
            .expect("按下");

        assert!(
            shell.app.dock_hover.is_some(),
            "按 Dock 图标不能清掉悬停，否则图标会在点击瞬间缩小（实际 {:?}）",
            shell.app.dock_hover
        );
    }

    /// 端到端：点空白桌面 = 收起浮层。壁纸是唯一「没有 widget、只接一下点击」的表面。
    #[test]
    fn clicking_the_desktop_closes_the_menu() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));
        platform.apply(&shell.tick([Message::ToggleMenu(3)]).expect("开菜单"));
        assert!(platform.kind_of(Kind::Menu).is_some(), "菜单表面该在");

        // (60, 500)：不在菜单（187..431）、不在任何窗口（x≥200）、也不在 Dock 上
        let commands = shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x: 60.0,
                y: 500.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 31,
            })
            .expect("点桌面");
        platform.apply(&commands);

        assert_eq!(shell.app.open_menu, None, "点桌面要把菜单收起来");
        assert!(platform.kind_of(Kind::Menu).is_none(), "菜单表面要销毁");
    }

    #[test]
    fn clicking_content_of_a_background_window_raises_it() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));
        assert_eq!(shell.app.focused, 1, "前提：后开的 Finder 在前");

        // 窗口 0 在 (200,118)：侧栏 240 宽，标题栏 52 高，
        // 下面第一个分区标题 30 高，再往下是「个人目录」那一行。
        let commands = shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x: 300.0,
                y: 260.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 34,
            })
            .expect("点后台窗口的侧栏");

        assert_eq!(shell.app.focused, 0, "点内容要把窗口 0 提到最前");
        assert!(
            !MockPlatform::paints(&commands).is_empty(),
            "换前后关系必须重画"
        );
    }

    /// 右键点桌面：在指针处开「新建文件夹 / 更改壁纸 / 系统设置」菜单。
    #[test]
    fn right_clicking_the_desktop_opens_the_desktop_menu() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        let commands = shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x: 60.0,
                y: 500.0,
                button: aqua_layer::MouseButton::Right,
                state: aqua_layer::ButtonState::Pressed,
                serial: 33,
            })
            .expect("右键点桌面");
        platform.apply(&commands);

        let context = shell.app.context.as_ref().expect("桌面右键菜单该打开");
        assert_eq!(context.x, 60.0, "菜单贴着指针，不要跑到屏幕中间");
        assert_eq!(context.y, 500.0);
        assert_eq!(
            match &context.items[0] {
                crate::menu::Item::Action { label, .. } => label.as_str(),
                _ => panic!("第一项应该是动作"),
            },
            "新建文件夹"
        );
        assert!(
            platform.kind_of(Kind::ContextMenu).is_some(),
            "右键菜单表面要建出来"
        );
        assert!(
            !MockPlatform::paints(&commands).is_empty(),
            "新开的菜单要画，不能只建表面"
        );
    }

    /// 从一批命令里取最后一条光标命令（每条输入都必须带一条）
    fn cursor_of(commands: &[Command]) -> CursorShape {
        commands
            .iter()
            .rev()
            .find_map(|command| match command {
                Command::Cursor(shape) => Some(*shape),
                _ => None,
            })
            .expect("每条输入都该带一条光标命令")
    }

    fn hover(shell: &mut Shell, x: f32, y: f32) -> Vec<Command> {
        shell
            .input(&aqua_layer::InputEvent::PointerMotion { surface: 0, x, y })
            .expect("移动指针")
    }

    /// 桌面是箭头、标题栏是张开的手、窗口边是缩放箭头——指针形状必须跟着命中走。
    #[test]
    fn the_cursor_shape_follows_what_is_under_the_pointer() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        // 空白桌面（壁纸）：箭头
        assert_eq!(
            cursor_of(&hover(&mut shell, 60.0, 500.0)),
            CursorShape::Default,
            "桌面上应当是箭头"
        );

        // 窗口 0 的实际内容框：别在测试里手抄几何，挪了就得跟着改。
        // （后开的窗口 1 压在窗口 0 的右下角上，所以底边取左边那段、角取左下角。）
        let window = shell.app.windows.first().expect("有窗口").id;
        let rect = shell
            .host()
            .content(Kind::Window(window))
            .expect("窗口表面该在");

        // 标题栏（52 高，避开左右红绿灯和工具栏按钮）
        assert_eq!(
            cursor_of(&hover(&mut shell, rect.x + 400.0, rect.y + 22.0)),
            CursorShape::Grab,
            "标题栏是拖拽把手，应当是张开的手"
        );

        // 左边那条 6px 命中带
        assert_eq!(
            cursor_of(&hover(&mut shell, rect.x + 2.0, rect.y + 300.0)),
            CursorShape::ResizeH,
            "窗口左边应当是左右缩放"
        );

        // 顶边命中带（底边可能被 Dock 盖住，Dock 在 z 序上确实该赢）
        assert_eq!(
            cursor_of(&hover(&mut shell, rect.x + 100.0, rect.y + 3.0)),
            CursorShape::ResizeV,
            "窗口顶边应当是上下缩放"
        );

        // 左上角 12px 方块（比顶边带高，落在这里才不会被顶边抢走）
        assert_eq!(
            cursor_of(&hover(&mut shell, rect.x + 8.0, rect.y + 8.0)),
            CursorShape::ResizeNWSE,
            "左上角应当是对角缩放 ↘"
        );
    }

    /// 输入框上必须是 I 型光标（否则用户没法判断能不能打字）。
    #[test]
    fn the_spotlight_search_field_gets_a_text_cursor() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));
        platform.apply(
            &shell
                .tick([Message::ToggleSpotlight])
                .expect("开 Spotlight"),
        );

        let content = shell
            .host()
            .content(Kind::Spotlight)
            .expect("Spotlight 表面该在");

        // 面板 680 宽、搜索行 62 高；往里 120px、往下 30px 一定在输入框里
        let commands = hover(&mut shell, content.x + 120.0, content.y + 30.0);

        assert_eq!(
            cursor_of(&commands),
            CursorShape::Text,
            "搜索框上应当是 I 型光标"
        );
    }

    /// 拖拽/缩放期间形状要锁住：指针跑出标题栏/命中带也不能跳回箭头。
    #[test]
    fn dragging_keeps_the_grabbing_cursor_even_away_from_the_title_bar() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        // 按在窗口 0 的标题栏上 → 开始拖
        shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x: 600.0,
                y: 140.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 71,
            })
            .expect("按标题栏");
        assert!(shell.app.drag.is_some(), "前提：已经进入拖拽");

        // 拖到桌面空白处：形状仍然是「抓紧的手」
        let commands = hover(&mut shell, 60.0, 500.0);
        assert_eq!(
            cursor_of(&commands),
            CursorShape::Grabbing,
            "拖拽中应当是抓紧的手"
        );

        // 松手 → 回到箭头
        let commands = shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x: 60.0,
                y: 500.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Released,
                serial: 72,
            })
            .expect("松手");
        assert_eq!(cursor_of(&commands), CursorShape::Default, "松手后回到箭头");
    }

    /// 指针离开我们的表面（合成器发 PointerLeave）时要清掉悬停，形状回到箭头。
    #[test]
    fn leaving_the_surface_clears_the_pointer_shape() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        hover(&mut shell, 600.0, 140.0);
        assert_eq!(shell.host().cursor(), iced::mouse::Interaction::Grab);

        let commands = shell
            .input(&aqua_layer::InputEvent::PointerLeave { surface: 0 })
            .expect("离开");
        assert_eq!(cursor_of(&commands), CursorShape::Default, "离开后回到箭头");
        assert_eq!(shell.host().cursor(), iced::mouse::Interaction::None);
    }

    /// 什么都没开的时候点桌面：别整屏重画（"点了没反应"不该等于"闪一下"）。
    #[test]
    fn clicking_the_empty_desktop_drops_window_focus() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));
        assert_ne!(shell.app.focused, u64::MAX, "前提：有窗口在前台");

        let commands = shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x: 60.0,
                y: 500.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 32,
            })
            .expect("点桌面");

        let paints = MockPlatform::paints(&commands);
        assert!(
            paints.iter().any(|kind| matches!(kind, Kind::Window(_))),
            "窗口标题栏要从「前台」退成「失焦」，实际 {commands:?}"
        );
        assert!(
            !paints.iter().any(|kind| matches!(kind, Kind::Wallpaper)),
            "只点桌面不该重画壁纸，实际 {commands:?}"
        );
        assert_eq!(shell.app.focused, u64::MAX, "焦点回桌面");
    }

    #[test]
    fn clicking_a_spotlight_result_opens_it() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));
        platform.apply(&shell.tick([Message::ToggleSpotlight]).expect("开"));

        let content = shell.host().content(Kind::Spotlight).expect("面板");
        // 面板 = 输入行 56 + 分隔线 1 + 结果列表（上留白 6、行高 44）
        let point = (content.x + 100.0, content.y + 63.0 + 22.0);

        let commands = shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x: point.0,
                y: point.1,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 41,
            })
            .expect("点第一条");
        platform.apply(&commands);

        assert!(!shell.app.spotlight_open, "点完就收起来");
        assert!(
            platform.kind_of(Kind::Spotlight).is_none(),
            "面板表面要销毁"
        );
    }

    /// 端到端：双击标题栏 = 绿灯那一下。
    #[test]
    fn double_clicking_the_title_bar_zooms_the_window() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        // 窗口 0 的标题栏（内容区从 x=440 起，避开菜单和上层的窗口 1）
        let point = (600.0, 140.0);
        for serial in 0..2 {
            shell
                .input(&aqua_layer::InputEvent::PointerButton {
                    surface: 0,
                    x: point.0,
                    y: point.1,
                    button: aqua_layer::MouseButton::Left,
                    state: aqua_layer::ButtonState::Pressed,
                    serial: 50 + serial,
                })
                .expect("按下");
            shell
                .input(&aqua_layer::InputEvent::PointerButton {
                    surface: 0,
                    x: point.0,
                    y: point.1,
                    button: aqua_layer::MouseButton::Left,
                    state: aqua_layer::ButtonState::Released,
                    serial: 60 + serial,
                })
                .expect("松开");
        }

        let model = shell
            .app
            .windows
            .iter()
            .find(|m| m.id == 0)
            .expect("窗口 0 还在");
        assert!(model.zoomed, "双击标题栏要最佳化");

        let (x, y) = (model.x, model.y);
        shell
            .input(&aqua_layer::InputEvent::PointerMotion {
                surface: 0,
                x: point.0 + 6.0,
                y: point.1 + 4.0,
            })
            .expect("再动一下");
        let after = shell
            .app
            .windows
            .iter()
            .find(|m| m.id == 0)
            .expect("窗口 0 还在");
        assert_eq!((after.x, after.y), (x, y), "最佳化之后不该还挂着拖拽");
    }

    /// 端到端：松手之后窗口不再跟着指针（`DragEnd` 在 Linux 侧也得有人发）。
    #[test]
    fn releasing_the_button_ends_the_drag() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        let start = (600.0, 140.0);
        let mut commands = shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x: start.0,
                y: start.1,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 70,
            })
            .expect("按住标题栏");
        commands.extend(
            shell
                .input(&aqua_layer::InputEvent::PointerMotion {
                    surface: 0,
                    x: start.0 + 40.0,
                    y: start.1 + 10.0,
                })
                .expect("拖动"),
        );
        platform.apply(&commands);

        let moved = shell
            .app
            .windows
            .iter()
            .find(|m| m.id == 0)
            .map(|m| (m.x, m.y))
            .expect("窗口 0");
        assert_eq!(moved, (240.0, 128.0), "按住拖了 (40,10)");

        shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x: start.0 + 40.0,
                y: start.1 + 10.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Released,
                serial: 71,
            })
            .expect("松手");
        shell
            .input(&aqua_layer::InputEvent::PointerMotion {
                surface: 0,
                x: 1000.0,
                y: 300.0,
            })
            .expect("再动");

        let after = shell
            .app
            .windows
            .iter()
            .find(|m| m.id == 0)
            .map(|m| (m.x, m.y))
            .expect("窗口 0");
        assert_eq!(after, moved, "松手之后再动指针，窗口不该跟着走");
    }

    /// SSD 下真实窗口的标题栏归合成器：外壳既不建 Frame 表面，也不转发拖拽。
    ///
    /// 此前这条测的是「外壳把标题栏拖拽翻成 `MoveFloatingWindow`」；标题栏
    /// 搬进 niri 之后，niri 自己在 `HitType::AquaTitlebar` 上起 `MoveGrab`，
    /// 外壳这条路上再发一次 `MoveWindow` 就会和合成器抢着改位置（两边都按自己的
    /// 锚点算，窗口会跳）。
    #[test]
    fn ssd_means_real_window_titlebars_belong_to_the_compositor() {
        use std::sync::mpsc::channel;

        let mut shell = shell();
        let (tx, rx) = channel();
        shell.app.niri_cmd = Some(tx);

        let foot = aqua_niri::ForeignWindow {
            id: 5,
            title: "hello".into(),
            app_id: "foot".into(),
            pid: Some(1),
            focused: true,
            workspace_id: None,
            minimized: false,
            urgent: false,
            floating: true,
            layout: crate::foreign::layout((300.0, 200.0), (696, 494)),
        };
        shell.app.niri.apply(&aqua_niri::Event::Windows(vec![foot]));
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("同步表面"));

        assert!(
            !shell
                .host
                .kinds()
                .iter()
                .any(|k| matches!(k, Kind::Frame(_))),
            "SSD 下不该再有标题栏表面，实际 {:?}",
            shell.host.kinds()
        );

        // 标题栏那一段（窗口上沿外 20px）在外壳这里没有表面可命中
        let grab = (640.0, 200.0 - crate::foreign::TITLEBAR / 2.0);
        assert!(
            !matches!(shell.host.hit(grab), Some(Kind::Frame(_))),
            "标题栏不归外壳命中，实际 {:?}",
            shell.host.hit(grab)
        );

        // 按下去也不会开始外壳自己的拖拽，更不会替合成器发 FocusWindow
        shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x: grab.0,
                y: grab.1,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 81,
            })
            .expect("按标题栏位置");
        assert!(
            shell.app.foreign.drag.is_none(),
            "SSD 下外壳不该接管真实窗口的拖拽"
        );
        assert!(rx.try_recv().is_err(), "外壳不该再发窗口管理命令");

        // 继续移动也一样：没有任何 IPC
        shell
            .input(&aqua_layer::InputEvent::PointerMotion {
                surface: 0,
                x: grab.0 + 100.0,
                y: grab.1 + 60.0,
            })
            .expect("拖动");
        assert!(rx.try_recv().is_err(), "移动期间也不该有命令");
    }

    /// 拖拽在 wayland 上只吃**原始增量**：绝对坐标一律丢掉。 ///
    /// 此前的真机故障：拖 100px 窗口跑 664px。根因是绝对坐标 = 合成器给的
    /// 表面内坐标 + 我们算的表面原点，而表面正被我们自己挪，合成器算表面内
    /// 坐标时用的还是上一帧的位置——窗口自己的位移被重复计入，正反馈发散。
    /// 这条测试把「绝对坐标必须被忽略、增量必须 1:1 全额入账」钉住。
    #[test]
    fn a_wayland_drag_follows_raw_deltas_and_ignores_absolute_positions() {
        let mut shell = shell();
        shell.set_relative_pointer(true);
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        // 按住标题栏（按下这一刻绝对坐标还是准的，用来定抓取锚点）
        shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x: 600.0,
                y: 140.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 90,
            })
            .expect("按住标题栏");

        let before = shell
            .app
            .windows
            .iter()
            .find(|m| m.id == 0)
            .map(|m| (m.x, m.y))
            .expect("窗口 0");

        // 绝对坐标报了一个「被污染」的位置（真实故障里它一路跑到 1464）
        let mut commands = shell
            .input(&aqua_layer::InputEvent::PointerMotion {
                surface: 0,
                x: 1464.0,
                y: 262.0,
            })
            .expect("脏绝对坐标");
        assert!(
            !commands
                .iter()
                .any(|c| matches!(c, Command::Relayout { .. })),
            "拖拽期间绝对坐标不该挪窗口，实际 {commands:?}"
        );

        // 原始增量：100px 就是 100px，一步一步累积
        for _ in 0..10 {
            commands = shell
                .input(&aqua_layer::InputEvent::PointerMotionRelative { dx: 10.0, dy: 0.0 })
                .expect("增量");
        }
        platform.apply(&commands);

        let after = shell
            .app
            .windows
            .iter()
            .find(|m| m.id == 0)
            .map(|m| (m.x, m.y))
            .expect("窗口 0");
        assert_eq!(
            after,
            (before.0 + 100.0, before.1),
            "原始增量要 1:1 全额入账，一分不多一分不少"
        );
        assert!(
            commands.iter().any(|c| matches!(
                c,
                Command::Relayout {
                    kind: Kind::Window(0),
                    ..
                }
            )),
            "增量必须落到合成器的 margin 上，实际 {commands:?}"
        );
    }

    #[test]
    fn a_wayland_drag_uses_absolute_positions_until_a_relative_event_arrives() {
        let mut shell = shell();
        // 故意不调 set_relative_pointer：模拟「合成器声明了相对指针但不发事件」
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x: 600.0,
                y: 140.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 90,
            })
            .expect("按住标题栏");

        let before = shell
            .app
            .windows
            .iter()
            .find(|m| m.id == 0)
            .map(|m| (m.x, m.y))
            .expect("窗口 0");

        let commands = shell
            .input(&aqua_layer::InputEvent::PointerMotion {
                surface: 0,
                x: 660.0,
                y: 200.0,
            })
            .expect("绝对坐标");
        platform.apply(&commands);

        let after = shell
            .app
            .windows
            .iter()
            .find(|m| m.id == 0)
            .map(|m| (m.x, m.y))
            .expect("窗口 0");
        assert_eq!(
            after,
            (before.0 + 60.0, before.1 + 60.0),
            "没收到相对事件时，绝对坐标要 1:1 拖动窗口"
        );
    }

    /// 反过来：真收到一条相对事件，才升级成「只吃增量」，之后绝对坐标一律丢掉。
    #[test]
    fn the_first_relative_event_upgrades_the_drag_after_absolute_fallback() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x: 600.0,
                y: 140.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 91,
            })
            .expect("按住标题栏");

        // 第一条相对事件：升级模式，同时按增量挪
        shell
            .input(&aqua_layer::InputEvent::PointerMotionRelative { dx: 10.0, dy: 0.0 })
            .expect("相对增量");

        // 升级之后，脏绝对坐标不能再挪窗口
        let commands = shell
            .input(&aqua_layer::InputEvent::PointerMotion {
                surface: 0,
                x: 1464.0,
                y: 262.0,
            })
            .expect("脏绝对坐标");
        assert!(
            !commands
                .iter()
                .any(|c| matches!(c, Command::Relayout { .. })),
            "升级之后绝对坐标不该再挪窗口，实际 {commands:?}"
        );
    }

    /// 滚轮必须让指针所在的那块表面重画一帧。
    ///
    /// `iced` 的 `scrollable` 把滚动偏移存在自己肚子里，不产生 Message，
    /// 所以 `dirty_of` 拿不到任何变化——不补这一帧，真机上滚轮就完全没反应
    /// （此前的实际状态：`InputEvent::PointerAxis` 全系统没人处理）。
    #[test]
    fn the_wheel_repaints_the_surface_under_the_pointer() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        let index = shell
            .host()
            .kinds()
            .iter()
            .position(|kind| *kind == Kind::Window(0))
            .expect("窗口 0 的表面");

        let commands = shell
            .input(&aqua_layer::InputEvent::PointerAxis {
                surface: index,
                x: 600.0,
                y: 400.0,
                delta: aqua_layer::ScrollDelta {
                    lines: (0.0, -3.0),
                    pixels: (0.0, 0.0),
                },
            })
            .expect("滚轮");

        assert!(
            commands.iter().any(|command| matches!(
                command,
                Command::Paint {
                    kind: Kind::Window(0)
                }
            )),
            "滚轮必须补一帧，实际 {commands:?}"
        );
    }

    /// 窗口不能被拖出屏幕底边。
    ///
    /// 越界会让 layer surface 的外扩变成负值（`view_h - 内容底` < 0），
    /// 负外扩在渲染时是负 padding，把整块内容往上顶——真机上模型 y=338 的
    /// 窗口画在 y=300，点击位置和画面对不上 38px。
    #[test]
    fn a_window_cannot_be_dragged_off_the_bottom() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x: 600.0,
                y: 140.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 95,
            })
            .expect("按住标题栏");
        let commands = shell
            .input(&aqua_layer::InputEvent::PointerMotion {
                surface: 0,
                x: 600.0,
                y: 2000.0,
            })
            .expect("往下拖出屏幕");
        platform.apply(&commands);

        let model = shell
            .app
            .windows
            .iter()
            .find(|m| m.id == 0)
            .expect("窗口 0");
        assert_eq!(
            (model.x, model.y + model.h),
            (200.0, crate::app::view_h()),
            "窗口底边应当停在输出底边"
        );

        let rect = shell.host().rect(Kind::Window(0)).expect("表面");
        assert!(
            rect.y + rect.height <= crate::app::view_h(),
            "窗口贴到屏幕底边时，表面也必须整块留在输出里：niri 会把伸手出去的\
             表面**压小**，画布一少就是整窗重排（真机：拖到右边被压成 832 宽）；\
             实际 rect={rect:?}"
        );
        assert_eq!(
            rect.height,
            model.h + 64.0,
            "下边那圈投影被屏幕切掉（64 是上边留着的一圈），内容高度不变"
        );
        assert_eq!(rect.width, model.w + 128.0, "左右都还有余量，宽度是完整的");
    }

    #[test]
    fn dragging_only_relayouts_and_does_not_repaint() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x: 600.0,
                y: 140.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 80,
            })
            .expect("按住标题栏");
        let before = shell.host().content(Kind::Window(0)).expect("窗口 0").x;
        let commands = shell
            .input(&aqua_layer::InputEvent::PointerMotion {
                surface: 0,
                x: 930.0,
                y: 160.0,
            })
            .expect("拖");

        assert!(
            commands.iter().any(|c| matches!(
                c,
                Command::Relayout {
                    kind: Kind::Window(0),
                    ..
                }
            )),
            "拖动必须把新位置发给合成器，实际 {commands:?}"
        );
        assert!(
            MockPlatform::paints(&commands).is_empty(),
            "拖动中不该重画任何表面（像素没变），实际 {:?}",
            MockPlatform::paints(&commands)
        );
        let after = shell.host().content(Kind::Window(0)).expect("窗口 0").x;
        assert!(after > before, "窗口模型位置要跟着指针走");
    }

    #[test]
    fn pressing_the_front_window_paints_nothing() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        // 窗口 1 是最上面那扇；点它内容区里的任意一点（置前/聚焦已经在它身上）
        let rect = shell.host().content(Kind::Window(1)).expect("窗口 1");
        let commands = shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x: rect.x + 200.0,
                y: rect.y + 15.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 81,
            })
            .expect("按住最上面那扇窗");

        assert!(
            MockPlatform::paints(&commands).is_empty(),
            "点已经在前面的窗口不该重画，实际 {:?}（全部命令 {commands:?}）",
            MockPlatform::paints(&commands)
        );
    }

    /// 点后面的窗口会置前：窗口层要重建（重建自会出图），但**壁纸不该重画**。
    #[test]
    fn raising_a_window_never_repaints_the_wallpaper() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        // 窗口 0 此刻被窗口 1 压着，点它内容区：会置前
        let rect = shell.host().content(Kind::Window(0)).expect("窗口 0");
        let commands = shell
            .input(&aqua_layer::InputEvent::PointerButton {
                surface: 0,
                x: rect.x + 20.0,
                y: rect.y + 15.0,
                button: aqua_layer::MouseButton::Left,
                state: aqua_layer::ButtonState::Pressed,
                serial: 82,
            })
            .expect("按住后面的窗口");

        let paints = MockPlatform::paints(&commands);
        assert!(
            !paints.contains(&Kind::Wallpaper),
            "壁纸 108ms 一帧，置顶窗口跟它没关系，实际 {paints:?}"
        );
        assert!(
            paints.contains(&Kind::Menubar),
            "换焦点后菜单栏的应用名会变，得画，实际 {paints:?}"
        );
    }

    #[test]
    fn theme_toggle_repaints_everything() {
        let mut shell = shell();
        shell.sync().expect("第一次");

        let commands = shell.tick([Message::ToggleTheme]).expect("换肤");
        let paints = MockPlatform::paints(&commands);

        assert_eq!(paints.len(), shell.host().len(), "换肤要全部重画");
    }

    #[test]
    fn dock_surface_margins_leave_no_negative_gap() {
        let mut shell = shell();
        shell.sync().expect("同步");

        let (_, spec) = shell
            .live()
            .iter()
            .find(|(kind, _)| *kind == Kind::Dock)
            .expect("有 Dock");
        assert_eq!(spec.margins.bottom, 0, "外扩夹在屏幕内，底部留白是 0");
        assert_eq!(spec.layer, Layer::Top);
        assert_eq!(spec.exclusive, Exclusive::Ignore, "Dock 不占独占区");
    }

    #[test]
    fn the_screenshot_workbench_sits_in_the_top_layer() {
        // 截图工作台视觉上盖住真实窗口，但 Bottom 层的表面在合成器里
        // 排在真实窗口下面，指针全被真实窗口吃掉。它必须挂 Top 层。
        let mut app = App::new(true, false, false);
        let id = app.open_screenshot(std::path::PathBuf::from("assets/icons/terminal.png"));
        let mut shell = Shell::new(app);
        shell.sync().expect("同步");

        let (_, spec) = shell
            .live()
            .iter()
            .find(|(kind, _)| *kind == Kind::Window(id))
            .expect("有截图窗");
        assert_eq!(spec.layer, Layer::Top, "截图工作台要压在真实窗口之上");

        // 普通窗口仍留在 Bottom：只有截图这一扇抬层，别把层级整体翻过来。
        let mut app = App::new(true, false, false);
        app.activate_app("finder");
        let id = app
            .windows
            .iter()
            .find(|model| model.app == "finder")
            .map(|model| model.id)
            .expect("Finder 窗已打开");
        let mut shell = Shell::new(app);
        shell.sync().expect("同步");
        let (_, spec) = shell
            .live()
            .iter()
            .find(|(kind, _)| *kind == Kind::Window(id))
            .expect("有 Finder 窗");
        assert_eq!(spec.layer, Layer::Bottom, "普通窗口仍在真实窗口下面");
    }

    #[test]
    fn menu_surface_hangs_under_its_title() {
        let mut shell = Shell::new(App::new(true, false, false));
        shell.sync().expect("同步");

        let (_, spec) = shell
            .live()
            .iter()
            .find(|(kind, _)| *kind == Kind::Menu)
            .expect("菜单展开时该有自己的表面");

        assert_eq!(spec.layer, Layer::Overlay, "菜单压在窗口之上");
        assert_eq!(spec.anchor, Anchor::TOP.union(Anchor::LEFT));
        assert_eq!(spec.exclusive, Exclusive::Ignore);
        assert_eq!(
            spec.keyboard,
            KeyboardInteractivity::Exclusive,
            "菜单开着要能用键盘走项，所以独占"
        );

        // 表面比面板大：投影要那圈空间
        let (width, _) = spec.requested_size().expect("菜单表面有确定尺寸");
        assert!(width > crate::menu::PANEL_WIDTH as u32);
    }

    #[test]
    fn control_center_is_pinned_to_the_top_right() {
        let mut shell = Shell::new(App::new(false, true, false));
        shell.sync().expect("同步");

        let (_, spec) = shell
            .live()
            .iter()
            .find(|(kind, _)| *kind == Kind::ControlCenter)
            .expect("控制中心该有自己的表面");

        assert_eq!(spec.layer, Layer::Overlay);
        assert_eq!(spec.anchor, Anchor::TOP.union(Anchor::RIGHT));
        // 外扩一路顶到屏幕边，所以两个 margin 都是 0（负 margin 协议不允许）
        assert_eq!(spec.margins.right, 0);
        assert_eq!(spec.margins.top, 0);
        assert_eq!(spec.exclusive, Exclusive::Ignore);
    }

    #[test]
    fn spotlight_is_centered_by_anchoring_only_the_top() {
        let mut shell = Shell::new(App::new(false, false, true));
        shell.sync().expect("同步");

        let (_, spec) = shell
            .live()
            .iter()
            .find(|(kind, _)| *kind == Kind::Spotlight)
            .expect("Spotlight 该有自己的表面");

        // 只锚 TOP、不锚左右：layer shell 会把这类表面水平居中，正好是设计稿的位置
        assert_eq!(spec.anchor, Anchor::TOP);
        assert_eq!(
            spec.keyboard,
            KeyboardInteractivity::Exclusive,
            "一打开就能打字"
        );

        let (width, _) = spec.requested_size().expect("有确定尺寸");
        assert_eq!(
            width,
            (aqua_theme::metrics::SPOTLIGHT_W + 128.0) as u32,
            "680 的面板 + 左右各 64 的投影空间"
        );
    }

    #[test]
    fn closing_the_menu_destroys_its_surface() {
        let mut shell = Shell::new(App::new(true, false, false));
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        assert!(platform.kind_of(Kind::Menu).is_some(), "打开时该有菜单表面");

        let commands = shell.tick([Message::Escape]).expect("关菜单");
        platform.apply(&commands);

        assert!(platform.kind_of(Kind::Menu).is_none(), "关掉后表面该消失");
        assert!(
            commands
                .iter()
                .any(|c| matches!(c, Command::Destroy { kind: Kind::Menu })),
            "要明确发 Destroy，实际 {commands:?}"
        );
    }

    #[test]
    fn opening_the_menu_repaints_the_menubar_too() {
        let mut shell = shell();
        shell.sync().expect("第一次");

        let commands = shell.tick([Message::ToggleMenu(3)]).expect("点标题");
        let paints = MockPlatform::paints(&commands);

        assert!(
            paints.contains(&Kind::Menubar),
            "标题高亮在菜单栏上：{paints:?}"
        );
        assert!(
            paints.contains(&Kind::Menu),
            "面板自己是新建的，要画一帧：{paints:?}"
        );
    }

    #[test]
    fn notification_surface_is_pinned_to_the_top_right() {
        let mut app = App::new(false, false, false);
        app.notifications = crate::notification::seed().into_iter().take(1).collect();
        let mut shell = Shell::new(app);
        shell.sync().expect("同步");

        let (_, spec) = shell
            .live()
            .iter()
            .find(|(kind, _)| *kind == Kind::Notification)
            .expect("有通知表面");

        assert_eq!(spec.layer, Layer::Top);
        assert_eq!(spec.anchor, Anchor::TOP.union(Anchor::RIGHT));
        assert!(spec.margins.top < view_h() as i32);
        assert_eq!(spec.keyboard, KeyboardInteractivity::None, "通知不该抢键盘");
    }

    // ── 键盘 ────────────────────────────────────────────────────────────────

    /// 敲一个功能键。keysym 用 X11 常量：Esc 0xff1b、↑ 0xff52、↓ 0xff54、Return 0xff0d
    fn key(keysym: u32) -> aqua_layer::InputEvent {
        aqua_layer::InputEvent::Key {
            surface: 0,
            code: 0,
            keysym,
            text: None,
            state: aqua_layer::ButtonState::Pressed,
            modifiers: aqua_layer::Modifiers::NONE,
        }
    }

    /// 敲一个可打印字符（ASCII，keysym 就是码位）
    fn typing(text: &str) -> aqua_layer::InputEvent {
        aqua_layer::InputEvent::Key {
            surface: 0,
            code: 0,
            keysym: text.chars().next().expect("非空") as u32,
            text: Some(text.to_string()),
            state: aqua_layer::ButtonState::Pressed,
            modifiers: aqua_layer::Modifiers::NONE,
        }
    }

    /// 键盘只给两处：Spotlight（打字）和打开的菜单（↑↓ / 回车 / ←→）。
    /// 控制中心、通知、Dock、菜单栏都是纯指针的。
    #[test]
    fn only_the_spotlight_and_an_open_menu_take_the_keyboard() {
        let mut shell = Shell::new(App::new(true, true, true));
        shell.sync().expect("同步");

        for (kind, spec) in shell.live() {
            match kind {
                Kind::Spotlight | Kind::Menu => assert_eq!(
                    spec.keyboard,
                    KeyboardInteractivity::Exclusive,
                    "{kind:?} 打开就要能直接按键"
                ),
                // 窗口的键盘三态是「置前」信号：只有聚焦那扇拿 OnDemand
                Kind::Window(id) => assert_eq!(
                    spec.keyboard,
                    if *id == shell.app.focused {
                        KeyboardInteractivity::OnDemand
                    } else {
                        KeyboardInteractivity::None
                    },
                    "{kind:?} 的键盘三态要和 focused 一致"
                ),
                other => assert_eq!(
                    spec.keyboard,
                    KeyboardInteractivity::None,
                    "{other:?} 不该吃键盘"
                ),
            }
        }
    }

    /// 窗口的「置前」信号就是键盘三态。
    ///
    /// layer-shell 没有 raise 请求、同一层里的先后又在 map 时定死，合成器只认
    /// on-demand 焦点决定谁压在真实窗口之上（niri 的 `focused_aqua_window()`）。
    /// 所以换焦点必须是「聚焦那扇 OnDemand、其余 None」，而且**只发键盘命令**：
    /// 重建表面会闪一帧，还会把层固定在创建时那一档。
    #[test]
    fn focusing_another_window_only_flips_the_keyboard() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        shell.app.open_static(crate::apps::Kind::About);
        let about = shell.app.focused;
        shell.app.open_static(crate::apps::Kind::Help);
        let help = shell.app.focused;
        assert_ne!(about, help, "两扇不同的窗");

        shell.app.focused = about;
        platform.apply(&shell.sync().expect("第一次"));
        assert_eq!(
            platform.kind_of(Kind::Window(about)).unwrap().keyboard,
            KeyboardInteractivity::OnDemand,
            "聚焦的窗口要拿 on-demand 焦点（合成器据此把它提到真实窗口之上）"
        );
        assert_eq!(
            platform.kind_of(Kind::Window(help)).unwrap().keyboard,
            KeyboardInteractivity::None,
            "没聚焦的窗口别攥着 on-demand 焦点"
        );

        shell.app.focused = help;
        let commands = shell.sync().expect("换焦点");
        assert!(
            !creates_window(&commands, about) && !creates_window(&commands, help),
            "置前不该重建表面：{commands:?}"
        );
        assert!(
            !commands.iter().any(|command| matches!(
                command,
                Command::Destroy {
                    kind: Kind::Window(_)
                }
            )),
            "置前不该销毁表面：{commands:?}"
        );
        platform.apply(&commands);
        assert_eq!(
            platform.kind_of(Kind::Window(help)).unwrap().keyboard,
            KeyboardInteractivity::OnDemand
        );
        assert_eq!(
            platform.kind_of(Kind::Window(about)).unwrap().keyboard,
            KeyboardInteractivity::None,
            "原来那扇要让出焦点，否则它会一直压在真实窗口之上"
        );
    }

    #[test]
    fn opening_about_twice_reuses_the_same_window() {
        let mut app = App::new(false, false, false);
        app.notifications.clear();
        let before = app.windows.len();
        app.open_static(crate::apps::Kind::About);

        let id = app.focused;
        assert_eq!(app.windows.len(), before + 1, "第一下要开一扇");

        app.open_static(crate::apps::Kind::About);
        assert_eq!(app.windows.len(), before + 1, "「关于本机」不该堆窗");
        assert_eq!(app.focused, id, "再点一次只是把它提到前面");
    }

    /// 菜单收起来之后键盘要交还：桌面上不该有人还攥着 wl_keyboard。
    #[test]
    fn closing_the_menu_releases_the_keyboard() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        platform.apply(&shell.tick([Message::ToggleMenu(1)]).expect("开菜单"));
        assert_eq!(
            shell.host().keyboard_target(),
            Some(Kind::Menu),
            "开着菜单键盘归它"
        );
        assert_eq!(
            platform.kind_of(Kind::Menu).unwrap().keyboard,
            KeyboardInteractivity::Exclusive
        );

        platform.apply(&shell.input(&key(0xff1b)).expect("Esc"));
        assert_eq!(
            shell.host().keyboard_target(),
            Some(Kind::Window(shell.app.focused)),
            "Esc 之后交还——交给前台窗口（窗口里的输入框要靠它收字）"
        );
        assert!(platform.kind_of(Kind::Menu).is_none(), "面板要跟着销毁");
    }

    /// 菜单关掉之后，窗口要把 on-demand 焦点**重新要一遍**。
    ///
    /// 合成器是「谁拿 on-demand 谁压在真实窗口之上」，而点菜单那一下会把它
    /// 清掉（菜单本身是 Exclusive，不走 on-demand），菜单一关就没人拿着了：
    /// 窗口掉回真实窗口下面、菜单栏也换成底下那个客户端。所以键盘目标变回
    /// 窗口时先 `None` 再 `OnDemand` 翻一次——合成器只认这个沿。
    #[test]
    fn closing_a_menu_takes_the_on_demand_focus_back() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));
        let window = shell.host().keyboard_target().expect("有前台窗口");
        assert!(matches!(window, Kind::Window(_)));

        platform.apply(&shell.tick([Message::ToggleMenu(1)]).expect("开菜单"));
        let commands = shell.input(&key(0xff1b)).expect("Esc");

        let flips: Vec<KeyboardInteractivity> = commands
            .iter()
            .filter_map(|command| match command {
                Command::Keyboard { kind, mode } if *kind == window => Some(*mode),
                _ => None,
            })
            .collect();
        assert_eq!(
            flips,
            vec![KeyboardInteractivity::None, KeyboardInteractivity::OnDemand],
            "关菜单要把 on-demand 焦点先让出再拿走：{commands:?}"
        );
    }

    /// ↓ 落在第一项可执行的菜单项上，而且只重画面板这一块。
    #[test]
    fn arrow_down_selects_the_first_enabled_menu_item() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));
        platform.apply(&shell.tick([Message::ToggleMenu(1)]).expect("开菜单"));

        let commands = shell.input(&key(0xff54)).expect("↓");

        assert_eq!(shell.app.hover_item, Some(0), "第一项是 New Finder Window");
        assert_eq!(
            MockPlatform::paints(&commands),
            vec![Kind::Menu],
            "选中项变了只重画面板"
        );
    }

    /// 回车执行选中的那一条：File 的第一项会开一扇窗，菜单收起来。
    #[test]
    fn enter_runs_the_selected_menu_item() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));
        platform.apply(&shell.tick([Message::ToggleMenu(1)]).expect("开菜单"));

        shell.input(&key(0xff54)).expect("↓");
        let commands = shell.input(&key(0xff0d)).expect("回车");
        platform.apply(&commands);

        assert_eq!(shell.app.windows.len(), 3, "回车要真的开窗");
        assert_eq!(shell.app.open_menu, None);
        assert!(
            commands
                .iter()
                .any(|c| matches!(c, Command::Destroy { kind: Kind::Menu })),
            "菜单要跟着收起：{commands:?}"
        );
    }

    /// → 换到右边的菜单：面板挪位置、菜单栏换高亮，两块都要重画。
    #[test]
    fn right_arrow_steps_to_the_next_menu() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));
        platform.apply(&shell.tick([Message::ToggleMenu(3)]).expect("开 View 菜单"));
        let before = shell.app.menu_x();

        let commands = shell.input(&key(0xff53)).expect("→");
        platform.apply(&commands);

        assert_eq!(shell.app.open_menu, Some(4), "View 右边是 Item");
        assert_ne!(shell.app.menu_x(), before, "面板要真的挪过去");
        let paints = MockPlatform::paints(&commands);
        assert!(paints.contains(&Kind::Menu), "面板内容变了：{paints:?}");
        assert!(
            paints.contains(&Kind::Menubar),
            "标题高亮也变了：{paints:?}"
        );
    }

    /// 菜单开着时把指针横到别的标题上：面板得跟着换内容、换位置。
    ///
    /// 这是个真出现过的漏画：`HoverTitle` 只算菜单栏脏，面板留着上一份。
    #[test]
    fn hovering_another_title_repaints_the_panel() {
        let mut shell = shell();
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));
        platform.apply(&shell.tick([Message::ToggleMenu(3)]).expect("开 View 菜单"));

        let commands = shell.tick([Message::HoverTitle(Some(4))]).expect("横移");
        let paints = MockPlatform::paints(&commands);

        assert_eq!(shell.app.open_menu, Some(4));
        assert!(paints.contains(&Kind::Menu), "面板要重画：{paints:?}");
        assert!(
            paints.contains(&Kind::Menubar),
            "标题高亮也要画：{paints:?}"
        );
    }

    /// Esc：关掉 Spotlight、销毁表面、键盘目标交还。
    #[test]
    fn escape_closes_the_spotlight_and_releases_the_keyboard() {
        let mut shell = Shell::new(App::new(false, false, true));
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        assert_eq!(
            shell.host().keyboard_target(),
            Some(Kind::Spotlight),
            "开着的时候键盘该归 Spotlight"
        );

        let commands = shell.input(&key(0xff1b)).expect("Esc");
        platform.apply(&commands);

        assert!(!shell.app.spotlight_open);
        assert_eq!(
            shell.host().keyboard_target(),
            Some(Kind::Window(shell.app.focused)),
            "关掉后键盘回前台窗口，不该悬空"
        );
        assert!(
            platform.kind_of(Kind::Spotlight).is_none(),
            "表面要跟着消失"
        );
        assert!(
            commands.iter().any(|c| matches!(
                c,
                Command::Destroy {
                    kind: Kind::Spotlight
                }
            )),
            "要明确发 Destroy，实际 {commands:?}"
        );
    }

    /// 首次凑齐表面后要补一轮整屏：只有这一轮允许把静态壁纸重新画一遍，
    /// 之后同样的空输入必须恢复“不动就不画”。
    #[test]
    fn first_frame_repaints_all_static_surfaces_exactly_once() {
        let mut shell = shell();
        shell.sync().expect("第一次");
        shell.boot_repaint = true;
        shell.boot_at = std::time::Instant::now() - std::time::Duration::from_secs(2);

        let first = shell.input(&key(0xff0d)).expect("首次补画");
        let painted = MockPlatform::paints(&first);
        assert!(
            painted.contains(&Kind::Wallpaper),
            "首帧补画必须包含壁纸：{painted:?}"
        );
        assert!(
            painted.contains(&Kind::Dock) && painted.contains(&Kind::Menubar),
            "首帧补画必须覆盖 Dock 和菜单栏：{painted:?}"
        );

        let second = shell.input(&key(0xff0d)).expect("第二次空输入");
        assert!(
            MockPlatform::paints(&second).is_empty(),
            "补画只发生一次，第二次空输入不该重画：{:?}",
            MockPlatform::paints(&second)
        );
    }

    /// 桌面上按回车什么都不做——连一帧都不该重画。
    #[test]
    fn enter_without_the_spotlight_is_a_no_op() {
        let mut shell = shell();
        shell.sync().expect("第一次");
        let windows = shell.app.windows.len();

        let commands = shell.input(&key(0xff0d)).expect("回车");

        assert_eq!(shell.app.windows.len(), windows, "桌面上回车不能开窗");
        assert!(
            MockPlatform::paints(&commands).is_empty(),
            "没有状态变化就不该重画：{:?}",
            MockPlatform::paints(&commands)
        );
    }

    /// 打字要真的进到搜索框里：这条同时验了「键盘目标」和「焦点回填」。
    #[test]
    fn typing_goes_into_the_spotlight_query() {
        let mut shell = Shell::new(App::new(false, false, true));
        shell.sync().expect("第一次");

        for ch in ["p", "h", "o"] {
            shell.input(&typing(ch)).expect("打字");
        }

        assert_eq!(shell.app.query, "pho", "打进去的字要进查询");
        let apps: Vec<&str> = shell
            .app
            .spotlight_results()
            .into_iter()
            .filter_map(|hit| match hit {
                crate::spotlight::Hit::App(key) => Some(key),
                _ => None,
            })
            .collect();
        assert_eq!(apps, vec!["photos"], "过滤结果要跟着查询走");
    }

    /// Spotlight 里 ←→ 是「移动光标」，不能叫外壳当成菜单切换吃掉。
    ///
    /// 外壳的快捷键入口是「先截胡、截不到才喂 widget」，所以 ←→ 必须按状态判：
    /// 只有菜单开着才翻成 `SelectionStep`，否则原样交给输入框。
    #[test]
    fn arrows_in_the_spotlight_still_move_the_caret() {
        let mut shell = Shell::new(App::new(false, false, true));
        shell.sync().expect("第一次");

        for ch in ["s", "a", "f"] {
            shell.input(&typing(ch)).expect("打字");
        }
        assert_eq!(shell.app.query, "saf");

        shell.input(&key(0xff51)).expect("←");
        shell.input(&typing("x")).expect("打字");

        assert_eq!(shell.app.query, "saxf", "← 该把光标移回一格，x 插在 f 前面");
    }

    /// 连续开关：每轮重建表面、每轮焦点都要回到输入框。
    ///
    /// 「结果条数一变面板高度就变 → 运行器重建」是真实发生的事，所以这里
    /// 两轮打不同的字，第二轮必须还能进来。
    #[test]
    fn spotlight_focus_survives_closing_and_reopening() {
        let mut shell = Shell::new(App::new(false, false, false));
        let mut platform = MockPlatform::default();
        platform.apply(&shell.sync().expect("第一次"));

        for (round, ch) in ["s", "m"].into_iter().enumerate() {
            let commands = shell.tick([Message::ToggleSpotlight]).expect("打开");
            platform.apply(&commands);

            let spec = platform.kind_of(Kind::Spotlight).expect("打开时该有表面");
            assert_eq!(
                spec.keyboard,
                KeyboardInteractivity::Exclusive,
                "第 {round} 轮：打开就要独占键盘"
            );
            assert_eq!(
                shell.host().keyboard_target(),
                Some(Kind::Spotlight),
                "第 {round} 轮：键盘目标没设上"
            );

            shell.input(&typing(ch)).expect("打字");
            assert_eq!(shell.app.query, ch, "第 {round} 轮：焦点没回填");

            let commands = shell.input(&key(0xff1b)).expect("Esc");
            platform.apply(&commands);
            assert!(
                platform.kind_of(Kind::Spotlight).is_none(),
                "第 {round} 轮：关掉后表面要销毁"
            );
            assert!(shell.app.query.is_empty(), "第 {round} 轮：关掉要清查询");
        }
    }

    /// 方向键在开着的时候只重画 Spotlight；越界就停在最后一条。
    #[test]
    fn arrow_keys_move_the_selection_only_while_open() {
        let mut shell = Shell::new(App::new(false, false, true));
        shell.sync().expect("第一次");

        let commands = shell.input(&key(0xff54)).expect("↓");
        assert_eq!(shell.app.spot_index, 1);
        assert_eq!(
            MockPlatform::paints(&commands),
            vec![Kind::Spotlight],
            "选中项变了只重画 Spotlight"
        );

        for _ in 0..20 {
            shell.input(&key(0xff54)).expect("↓");
        }
        assert!(
            shell.app.spot_index < shell.app.spotlight_results().len(),
            "越界要夹住"
        );
    }

    // ── 可配置快捷键（Linux 输入层） ──────────────────────────────────────────

    fn combo(keysym: u32, modifiers: aqua_layer::Modifiers) -> aqua_layer::InputEvent {
        aqua_layer::InputEvent::Key {
            surface: 0,
            code: 0,
            keysym,
            text: None,
            state: aqua_layer::ButtonState::Pressed,
            modifiers,
        }
    }

    fn logo() -> aqua_layer::Modifiers {
        // 主修饰键：Linux 是 Super，Windows 是 Ctrl（见 `keymap::normalize`）
        if cfg!(target_os = "windows") {
            aqua_layer::Modifiers {
                ctrl: true,
                ..aqua_layer::Modifiers::NONE
            }
        } else {
            aqua_layer::Modifiers {
                logo: true,
                ..aqua_layer::Modifiers::NONE
            }
        }
    }

    fn secondary() -> aqua_layer::Modifiers {
        if cfg!(target_os = "windows") {
            aqua_layer::Modifiers {
                logo: true,
                ..aqua_layer::Modifiers::NONE
            }
        } else {
            aqua_layer::Modifiers {
                ctrl: true,
                ..aqua_layer::Modifiers::NONE
            }
        }
    }

    fn both() -> aqua_layer::Modifiers {
        aqua_layer::Modifiers {
            ctrl: true,
            logo: true,
            ..aqua_layer::Modifiers::NONE
        }
    }

    #[test]
    fn super_shortcuts_reach_the_shell_keymap() {
        let app = App::new(false, false, false);
        let message = shortcut(&app, &combo('w' as u32, logo()), false).expect("⌘W 要命中");
        assert!(matches!(
            message,
            Message::Run(crate::menu::Command::CloseWindow)
        ));

        let message = shortcut(&app, &combo('s' as u32, logo()), false).expect("⌘S 要命中");
        assert!(matches!(message, Message::Run(crate::menu::Command::Save)));

        // ⌃⌘D 切深浅色（旧版在 Linux 上是 Ctrl+D）
        let message = shortcut(&app, &combo('d' as u32, both()), false).expect("⌃⌘D 要命中");
        assert!(matches!(message, Message::ToggleTheme));

        // 只有主修饰键 + D 不再是快捷键：已经并入可配置表
        assert!(shortcut(&app, &combo('d' as u32, logo()), false).is_none());
    }

    #[test]
    fn clearing_a_binding_stops_the_key() {
        let mut app = App::new(false, false, false);
        app.settings
            .shortcuts
            .set(crate::keymap::Action::Copy, None);
        assert!(
            shortcut(&app, &combo('c' as u32, logo()), false).is_none(),
            "清掉 ⌘C 之后不能再复制"
        );
    }

    #[test]
    fn text_inputs_keep_their_editing_shortcuts() {
        let app = App::new(false, false, false);
        // 文本框有焦点：⌘C 让给 widget，⌘S 仍然归外壳
        assert!(
            shortcut(&app, &combo('c' as u32, logo()), true).is_none(),
            "文本框里的 ⌘C 是复制文字"
        );
        let message = shortcut(&app, &combo('s' as u32, logo()), true).expect("⌘S 仍要保存");
        assert!(matches!(message, Message::Run(crate::menu::Command::Save)));
    }

    #[test]
    fn recording_captures_the_next_combo() {
        let mut app = App::new(false, false, false);
        app.shortcut_recording = Some(crate::keymap::Action::Save);
        let shift_logo = aqua_layer::Modifiers {
            shift: true,
            ..logo()
        };

        match shortcut(&app, &combo('k' as u32, shift_logo), false) {
            Some(Message::ShortcutCaptured(Some(binding))) => {
                assert_eq!(binding.display(), "⇧⌘K");
            }
            other => panic!("录制要拿到 ⇧⌘K，实际 {other:?}"),
        }

        // Esc 取消
        match shortcut(&app, &key(0xff1b), false) {
            Some(Message::ShortcutCaptured(None)) => {}
            other => panic!("Esc 要取消录制，实际 {other:?}"),
        }
    }

    /// 选框每挪一像素只该重画壁纸/桌面，不能把所有窗口和菜单栏一起拖下水。
    #[test]
    fn rubber_band_moves_only_touch_the_desktop_layers() {
        let app = App::new(false, false, false);
        let dirty = dirty_of_inner(&app, &Message::DesktopRubberMove(12.0, 34.0));
        assert_eq!(
            dirty,
            Dirty::These(vec![Kind::Wallpaper, Kind::Desktop]),
            "选框移动只影响桌面层"
        );
    }

    /// 桌面图标拖动时坐标已经写进模型，必须把图标层标脏，否则画面不跟手。
    #[test]
    fn desktop_icon_drag_repaints_the_icon_layer() {
        let mut app = App::new(false, false, false);
        app.desktop_icon_drag = Some(crate::app::DesktopIconDrag {
            start: (10.0, 10.0),
            moved: true,
            group: Vec::new(),
            was_free: true,
            was_stacks: false,
        });
        let dirty = dirty_of_inner(&app, &Message::DesktopPointer(20.0, 20.0));
        assert_eq!(
            dirty,
            Dirty::These(vec![Kind::Wallpaper, Kind::Desktop]),
            "图标拖动必须重画图标层"
        );
    }
}
