//! Aqua DE 外壳入口。
//!
//! ```text
//! cargo run -p aqua-shell # 普通桌面（Windows：单窗口预览壳）
//! cargo run -p aqua-shell -- --design # 复现 Pixso 参考图（打开 View 菜单）
//! cargo run -p aqua-shell -- --layer-shell # Linux：每块表面一个 layer surface
//! ```

// 桌面外壳是 GUI 程序：不要弹出控制台窗口（否则会抢焦点、也会盖住截图）
#![windows_subsystem = "windows"]

mod access;
mod app;
mod apps;
mod assets;
mod autostart;
mod default_apps;
mod atomic;
mod bridge;
mod chooser;
mod clipboard;
mod config;
mod confirm;
mod connect;
mod control_center;
mod desktop;
// 桌面图标：~/Desktop 的条目、网格排布与拖出（纯逻辑在 Linux 之外也可测）
mod desktop_icons;
// 没有背光时的软件调光（亮度键在 VM / 台式机上也要看得见效果）
mod dim;
mod dock;
// 跨应用拖放（接收侧）：mime / uri-list 解析 + 落点路由，纯逻辑、可单测
mod drop;
// 拖出去时跟着指针的那张缩略图（纯像素，可单测）
mod drag_icon;
mod engine;
// 真实窗口（niri 里的 GTK/Qt）的外挂标题栏：几何与拖拽状态机 + 那条标题栏的视图
mod foreign;
mod frame;
mod host;
mod i18n;
mod ime;
mod index_client;
mod launchpad;
#[cfg(unix)]
mod ipc;
mod jobs;
mod keymap;
#[cfg(unix)]
mod layer_shell;
mod list_window;
mod menu;
mod menubar;
mod notification;
mod notification_center;
// 首次开机向导：`--oobe` 单独起一个窗口
mod oobe;
mod osd;
mod pdf_text;
mod polkit;
mod print;
mod scan;
mod session;
mod shell;
mod shot;
mod spotlight;
mod status_menu;
mod surfaces;
mod sysclip;
mod trace;
// 外观下发：GTK settings.ini / gsettings / portal Theme（6）
mod theme_apply;
// ⌘Tab 应用切换 / ⌘` 同应用窗口循环（27.1）
mod switcher;
// 触控板 / 鼠标设置写进 niri 配置（15）
mod niri_input;
mod update;
mod window;
mod workspace_bar;

/// 启动即打开某个应用（`--settings` 是老开关，`--open <dock-key>` 是通用版）。
fn open_initial(app: &mut app::App, settings_open: bool, open_app: Option<&str>) {
    if settings_open {
        app.activate_app("settings");
    }
    if let Some(key) = open_app {
        // `activate_app` 要 `&'static str`：进程活多久这个 key 就活多久，泄漏一次可以接受
        let key: &'static str = Box::leak(key.to_string().into_boxed_str());
        app.activate_app(key);
    }
}

/// `--preview <file>`：启动即用预览打开文件（图片 / 文本 / PDF）。
/// `--quicklook <file>` 是同一个入口，方便脚本或桌面文件关联直接调。
fn open_preview_initial(app: &mut app::App, preview: Option<&str>) {
    if let Some(path) = preview {
        let path = std::path::PathBuf::from(path);
        app.open_preview(path);
    }
}

/// `--cmd` 后面的整段命令。
///
/// 不能只取紧跟着的那一个参数：`aqua-shell --cmd open notes` 会被拆成
/// `["open", "notes"]`，只取第一个就变成「open 没有参数」，真机上表现是
/// 命令退出码 0、窗口/OSD 都没动静（实测 `open notes` / `volume up`）。
fn cmd_text(flags: &[String]) -> Option<String> {
    let index = flags.iter().position(|arg| arg == "--cmd")?;
    let text = flags.get(index + 1..)?.join(" ");
    (!text.trim().is_empty()).then_some(text)
}

pub(crate) const BUILD_TAG: &str = "v0.0.1";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        use std::io::Write as _;
        // 日志落在 `~/.local/state/aqua/logs`（14.7）：`/tmp` 里的崩溃现场
        // 一重启就没了，用户报障时根本拿不到。拿不到 home 才退回临时目录。
        let dir = config::logs_dir();
        let path = if std::fs::create_dir_all(&dir).is_ok() {
            dir.join("aqua-shell-crash.log")
        } else {
            std::env::temp_dir().join("aqua-shell-crash.log")
        };
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let _ = writeln!(
                file,
                "--- {} ---\n{}\n{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
                info,
                std::backtrace::Backtrace::force_capture()
            );
        }
        previous_hook(info);
    }));

    eprintln!(
        "[aqua-shell] 启动 build={} pid={}",
        BUILD_TAG,
        std::process::id()
    );

    let flags: Vec<String> = std::env::args().collect();
    let has = |name: &str| flags.iter().any(|arg| arg == name);
    let value_of = |name: &str| {
        flags
            .iter()
            .position(|arg| arg == name)
            .and_then(|index| flags.get(index + 1))
            .cloned()
    };

    // --design：复现 Pixso 参考图（View 菜单展开）
    // --cc / --spotlight：启动即打开对应浮层，方便截图核对
    // --dark：以深色外观启动（Pixso `Color Mode=Dark` 那套令牌与壁纸）
    let (design, cc, spotlight) = (has("--design"), has("--cc"), has("--spotlight"));
    let nc = has("--nc");
    let dark = has("--dark");
    let settings_open = has("--settings");
    let open_app = value_of("--open");
    let preview_path = value_of("--preview").or_else(|| value_of("--quicklook"));
    let view_size = value_of("--size");

    // --cmd <命令>：把动作发给正在跑的桌面外壳（见 `ipc.rs`）。
    // 必须在 `init_viewport` 之前返回：这条路径不建任何表面，只发一行文本。
    if let Some(command) = cmd_text(&flags) {
        #[cfg(unix)]
        {
            match ipc::send(&command) {
                // `ok` 是日常成功，静默；`state` 之类带数据的回执原样打印。
                Ok(reply) if reply == "ok" => {}
                Ok(reply) => println!("{reply}"),
                Err(err) => {
                    eprintln!("[ipc] {err}");
                    std::process::exit(1);
                }
            }
            return Ok(());
        }
        #[cfg(not(unix))]
        {
            eprintln!("--cmd 只在 Linux/Unix 上可用");
            return Ok(());
        }
    }

    // --update <status|check|download|install|rollback>：更新相关的命令行入口。
    // 和 `--cmd` 一样必须在 `init_viewport` 之前返回：这条路径不建任何表面，
    // 只读写文件（`install` 需要在 root 下跑，见 `update::cli`）。
    if update::cli(&flags) {
        return Ok(());
    }

    // --oobe：首次开机向导（账户 / 密码 / 语言 / 地区 / 键盘）。
    // 它自己开一块 iced 窗口画画，选完写 /run/aqua/oobe.env（语言/时区/键盘）和
    // /run/aqua/account.env（用户名/显示名/密码），再请求整会话 relogin —— 账户
    // 要由 /init 在会话退出后以 root 落盘，所以这里不会 exec 成正常外壳，后面那些
    // 桌面初始化（viewport / layer surface）也都不该跑。
    if has("--oobe") {
        oobe::run()?;
        return Ok(());
    }

    // 视口先定下来：真实窗口按主屏工作区/缩放算，截图保持设计基线。
    app::init_viewport(view_size.as_deref(), !has("--shot"));

    // --log：把 Message 全量写进 message.log（交互排查用）
    if has("--log") {
        app::LOG.store(true, std::sync::atomic::Ordering::Relaxed);
        let _ = std::fs::remove_file("E:\\macos\\aqua-de\\message.log");
    }

    // --shot <out.bmp> [--shot-area desktop|menubar|dock]：无窗口出图，跑完就退。
    // 出图走的就是 layer surface 的渲染路径（见 shot.rs）。
    if let Some(path) = value_of("--shot") {
        let area = value_of("--shot-area")
            .as_deref()
            .and_then(shot::Area::parse)
            .unwrap_or(shot::Area::Desktop);
        // 高分屏验收：`--shot-scale 2` 把单块表面按 2x 物理像素出图
        let shot_scale = value_of("--shot-scale")
            .and_then(|value| value.trim().parse::<f32>().ok())
            .unwrap_or(1.0);

        let mut app = app::App::new(design, cc, spotlight);
        // 出图验收英文界面：`AQUA_SHOT_LANG=en`（`--shot` 不读设置，语言要显式灌进去）
        if std::env::var_os("AQUA_SHOT_LANG")
            .is_some_and(|value| value.to_string_lossy().eq_ignore_ascii_case("en"))
        {
            app.set_language(crate::i18n::Lang::En);
            // 出图用的种子通知是在换语言之前塞进去的，换完重建一遍
            app.notifications = crate::notification::seed();
        }
        if nc {
            app.nc_open = true;
        }
        if dark {
            app.settings.appearance = config::Appearance::Dark;
            app.aqua = app.settings.aqua();
        }
        // 出图验收无障碍档：`AQUA_SHOT_FLAT=1` 等价「降低透明度」，
        // `AQUA_SHOT_CONTRAST=1` 等价「高对比度」（`--shot` 不读设置，只能显式灌）。
        if std::env::var_os("AQUA_SHOT_FLAT").is_some() {
            app.settings.reduce_transparency = true;
            app.aqua = app.aqua.with_reduced_transparency();
        }
        if std::env::var_os("AQUA_SHOT_CONTRAST").is_some() {
            app.settings.high_contrast = true;
            app.aqua = app.aqua.with_high_contrast();
        }
        // 出图验收 Dock 停靠边：`AQUA_SHOT_DOCK=left|right|bottom`
        if let Some(position) = std::env::var_os("AQUA_SHOT_DOCK")
            .and_then(|value| config::DockPosition::parse(&value.to_string_lossy()))
        {
            app.settings.dock_position = position;
        }
        open_initial(&mut app, settings_open, open_app.as_deref());
        open_preview_initial(&mut app, preview_path.as_deref());
        if std::env::var_os("AQUA_SHOT_DOCK_STACK").is_some() {
            let names = [
                ("季度报表.pdf", false),
                ("设计稿.fig", false),
                ("Aqua.dmg", false),
                ("会议记录", true),
                ("截图 2026-12-09.png", false),
                ("素材", true),
                ("安装包", true),
                ("封面.jpg", false),
            ];
            let entries = names
                .iter()
                .map(|(name, is_dir)| crate::dock::StackEntry {
                    path: std::path::PathBuf::from(format!("/tmp/Downloads/{name}")),
                    name: (*name).to_string(),
                    is_dir: *is_dir,
                })
                .collect();
            app.dock_stack = Some(crate::dock::Stack {
                entries,
                total: names.len(),
                by: crate::desktop_icons::StackBy::Kind,
                anchor_x: 960.0,
            });
        }
        // 出图验收状态格下拉：`AQUA_SHOT_STATUS=wifi|bluetooth|sound|battery|ime|weather`
        if let Some(panel) = std::env::var_os("AQUA_SHOT_STATUS")
            .and_then(|value| status_menu::Panel::parse(&value.to_string_lossy()))
        {
            app.status_menu = Some(status_menu::State::new(panel, 1080.0));
            // 出图机没有 NetworkManager/BlueZ，摆一小组固定数据，才能验收有行时的排版。
            if std::env::var_os("AQUA_SHOT_STATUS_DEMO").is_some() {
                app.bridge.online = true;
                let network = &mut app.bridge.network;
                network.wifi = true;
                network.ssid = "qingdao-5G".into();
                network.signal = 82;
                network.vpn_connections = vec!["公司内网".into(), "家庭 WireGuard".into()];
                network.vpn_connected = true;
                network.vpn_name = "公司内网".into();
                network.wifi_networks = vec![
                    aqua_bridge::WifiNetwork {
                        ssid: "qingdao-5G".into(),
                        signal: 82,
                        security: "WPA2".into(),
                        connected: true,
                        saved: true,
                    },
                    aqua_bridge::WifiNetwork {
                        ssid: "qingdao".into(),
                        signal: 64,
                        security: "WPA2".into(),
                        connected: false,
                        saved: true,
                    },
                    aqua_bridge::WifiNetwork {
                        ssid: "Starbucks".into(),
                        signal: 41,
                        security: "".into(),
                        connected: false,
                        saved: false,
                    },
                ];
                network.bluetooth = true;
                network.bluetooth_devices = vec![
                    aqua_bridge::BluetoothDevice {
                        mac: "AA:BB:CC:DD:EE:01".into(),
                        name: "AirPods Pro".into(),
                        connected: true,
                        paired: true,
                    },
                    aqua_bridge::BluetoothDevice {
                        mac: "AA:BB:CC:DD:EE:02".into(),
                        name: "MX Master 3S".into(),
                        connected: false,
                        paired: true,
                    },
                ];
                app.bridge.audio_devices.sinks = vec![
                    aqua_bridge::AudioDevice {
                        name: "alsa_output.usb".into(),
                        description: "USB-C 耳机".into(),
                        is_default: true,
                    },
                    aqua_bridge::AudioDevice {
                        name: "alsa_output.pci".into(),
                        description: "内置扬声器".into(),
                        is_default: false,
                    },
                ];
                app.bridge.battery = Some(aqua_bridge::BatteryState {
                    percent: 76,
                    charging: false,
                });
                app.bridge.weather = Some(aqua_bridge::WeatherState {
                    temp_c: 8,
                    description: "多云".into(),
                    city: "青岛".into(),
                    icon: "cloudy.svg".into(),
                });
                app.cc.wifi = true;
                app.cc.bluetooth = true;
                app.cc.wifi_ssid = network.ssid.clone();
            }
        }
        // 出图验收 Spotlight 键盘选中：`AQUA_SHOT_SPOT_FOCUS=2` 把第 2 条
        // 结果标成键盘选中，验收 2px 焦点环。
        if let Some(index) = std::env::var_os("AQUA_SHOT_SPOT_FOCUS")
            .and_then(|value| value.to_string_lossy().parse::<usize>().ok())
        {
            app.spot_index = index;
            app.spot_keyboard = true;
        }
        // 出图验收控制中心键盘焦点：`AQUA_SHOT_CC_FOCUS=0` 标出第 0 个目标。
        if let Some(index) = std::env::var_os("AQUA_SHOT_CC_FOCUS")
            .and_then(|value| value.to_string_lossy().parse::<usize>().ok())
        {
            app.cc_open = true;
            app.cc_focus = Some(index);
            app.cc_keyboard = true;
        }
        // 出图验收控制中心展开：`AQUA_SHOT_CC_EXPAND=wifi|bluetooth|vpn|sound`
        if let Some(expand) = std::env::var_os("AQUA_SHOT_CC_EXPAND")
            .and_then(|value| control_center::Expand::parse(&value.to_string_lossy()))
        {
            app.cc_open = true;
            app.cc_expanded = Some(expand);
        }
        // 出图验收展开列表里的键盘焦点：`AQUA_SHOT_CC_LIST=1`。
        if let Some(index) = std::env::var_os("AQUA_SHOT_CC_LIST")
            .and_then(|value| value.to_string_lossy().parse::<usize>().ok())
        {
            app.cc_list_focus = Some(index);
            app.cc_keyboard = true;
        }
        if std::env::var_os("AQUA_SHOT_CC_WIFI").is_some() {
            app.cc.wifi = true;
            app.bridge.network.wifi = true;
            app.bridge.network.ssid = "qingdao-5G".into();
            app.bridge.network.wifi_networks = vec![
                aqua_bridge::WifiNetwork {
                    ssid: "qingdao-5G".into(),
                    signal: 82,
                    security: "WPA2".into(),
                    connected: true,
                    saved: true,
                },
                aqua_bridge::WifiNetwork {
                    ssid: "Aqua-Guest".into(),
                    signal: 54,
                    security: "WPA2".into(),
                    connected: false,
                    saved: false,
                },
                aqua_bridge::WifiNetwork {
                    ssid: "Starbucks".into(),
                    signal: 41,
                    security: "".into(),
                    connected: false,
                    saved: false,
                },
            ];
        }
        // 出图验收设置搜索：`AQUA_SHOT_SETTINGS_SEARCH=透明度` 直接停在
        // 外观页并高亮「降低透明度」，不读真实配置。
        if let Some(query) = std::env::var_os("AQUA_SHOT_SETTINGS_SEARCH") {
            let query = query.to_string_lossy().to_string();
            app.activate_app("settings");
            for model in app.windows.iter_mut() {
                if let Some(settings) = model.content.settings_mut() {
                    settings.pane = crate::apps::settings::Pane::Accessibility;
                    settings.search = query.clone();
                }
            }
            app.settings_highlight =
                Some(crate::i18n::t("降低透明度", "Reduce transparency").to_string());
        }
        // 出图验收通知中心键盘焦点：`AQUA_SHOT_NC_FOCUS=3` 标出第三张应用卡。
        if let Some(index) = std::env::var_os("AQUA_SHOT_NC_FOCUS")
            .and_then(|value| value.to_string_lossy().parse::<usize>().ok())
        {
            if app.notifications.is_empty() {
                app.notifications = crate::notification::seed();
            }
            app.nc_open = true;
            app.nc_focus = Some(index);
            app.nc_keyboard = true;
        }
        // 出图验收桌面图标：`AQUA_SHOT_DESKTOP_ICONS=1` 用固定条目（不读真实 ~/Desktop，
        // 出图机可能是空目录；选中的那一项用来同时验收选中态）
        if std::env::var_os("AQUA_SHOT_DESKTOP_ICONS").is_some() {
            app.desktop_icons.seed_sample();
            // 设计稿预置的 Finder 窗口正好压在右上角图标列上；出这张图只看桌面，
            // 先把窗口与通知清掉（图标本身的层级仍由 `desktop::view` 决定）。
            app.windows.clear();
            app.notifications.clear();
        }
        // 出图验收桌面多选与框选：`AQUA_SHOT_DESKTOP_RUBBER=1` 选中前四格
        // 并摆出一个刚好罩住它们的选框（纯视图状态，不模拟鼠标）。
        if std::env::var_os("AQUA_SHOT_DESKTOP_RUBBER").is_some() {
            let selected: std::collections::BTreeSet<usize> = (0..4).collect();
            app.desktop_icons.set_selection(selected, Some(0));
            if let Some((x, y)) = desktop_icons::slot(0, app::view_w(), app::view_h()) {
                let (cell_w, cell_h) = (96.0, 98.0);
                app.desktop_rubber = Some(app::DesktopRubber {
                    start: (x - 8.0, y - 8.0),
                    current: (x + cell_w + 8.0, y + cell_h * 4.0 + 8.0),
                    additive: false,
                    base: (std::collections::BTreeSet::new(), None),
                });
            }
        }
        // 出图验收 Dock 设置页：`AQUA_SHOT_SETTINGS_DESKTOP=1` 直接把设置窗
        // 切到「桌面与程序坞」页（默认落在「通用」，截图点不到侧栏）。
        if std::env::var_os("AQUA_SHOT_SETTINGS_DESKTOP").is_some() {
            for model in &mut app.windows {
                if let apps::Content::Settings(settings) = &mut model.content {
                    settings.pane = apps::settings::Pane::Desktop;
                }
            }
        }
        // 更通用的一版：`AQUA_SHOT_SETTINGS=keyboard|about|displays|…`
        if let Some(pane) = std::env::var_os("AQUA_SHOT_SETTINGS")
            .and_then(|value| apps::settings::Pane::parse(&value.to_string_lossy()))
        {
            for model in &mut app.windows {
                if let apps::Content::Settings(settings) = &mut model.content {
                    settings.pane = pane;
                }
            }
        }
        if std::env::var_os("AQUA_SHOT_CALC_CONVERT").is_some() {
            app.show_calc_convert();
        }
        // 出图验收计算器的其他面板：`AQUA_SHOT_CALC_PANEL=base|currency|custom`
        if let Some(panel) = std::env::var_os("AQUA_SHOT_CALC_PANEL") {
            app.show_calc_panel(&panel.to_string_lossy());
        }
        // 出图验收「显示简介」的共享与权限：`AQUA_SHOT_INFO=1`
        if std::env::var_os("AQUA_SHOT_INFO").is_some() {
            app.show_info_demo();
        }
        // 出图验收照片裁剪：`AQUA_SHOT_PHOTOS_CROP=1`
        if std::env::var_os("AQUA_SHOT_PHOTOS_CROP").is_some() {
            app.show_photos_crop_demo();
        }
        // 出图验收照片调整 / 滤镜：`AQUA_SHOT_PHOTOS_ADJUST=1`
        if std::env::var_os("AQUA_SHOT_PHOTOS_ADJUST").is_some() {
            app.show_photos_adjust_demo();
        }
        // 出图验收照片「导入…」文件选择面板：`AQUA_SHOT_PHOTOS_IMPORT=1`
        if std::env::var_os("AQUA_SHOT_PHOTOS_IMPORT").is_some() {
            app.show_photos_import_demo();
        }
        // 出图验收文本编辑的语法高亮：`AQUA_SHOT_EDITOR_SYNTAX=1`
        if std::env::var_os("AQUA_SHOT_EDITOR_SYNTAX").is_some() {
            app.show_editor_syntax_demo();
        }
        // 出图验收「从 Finder 拖出去」的源状态：`AQUA_SHOT_DRAGOUT=1`
        if std::env::var_os("AQUA_SHOT_DRAGOUT").is_some() {
            app.show_drag_out_demo();
        }
        // 出图验收备忘录：`AQUA_SHOT_NOTES=preview|edit`（内容与标签只在内存里）
        if let Some(mode) = std::env::var_os("AQUA_SHOT_NOTES") {
            app.show_notes_demo(mode.to_string_lossy().as_ref() == "preview");
        }
        app.settle_window_animations();

        // 出图验收 Dock 放大：`AQUA_SHOT_HOVER=400` 假装指针停在 Dock 的 x=400
        // （出图要的是稳态，直接把动画摆到位，不等弹簧）
        if let Some(x) = std::env::var_os("AQUA_SHOT_HOVER") {
            if let Some(x) = x.to_string_lossy().parse::<f32>().ok() {
                app.dock_hover = Some(x);
                app.dock_anim.settle(x);
                // 稳态也包括那 0.5s 的悬停延迟：直接当成已经等到了，气泡一起出图
                app.dock_bubble = dock::item_at_visual(x, &app);
            }
        }
        // 出图验收 Dock 气泡里的窗口名：`AQUA_SHOT_DOCK_BUBBLE=0` 按索引
        // 找一格的真实屏幕坐标再摆出放大稳态与气泡（用 Dock 自己的几何，
        // 不手填 x）。
        if let Some(index) = std::env::var_os("AQUA_SHOT_DOCK_BUBBLE")
            .and_then(|value| value.to_string_lossy().parse::<usize>().ok())
        {
            let (w, _h) = dock::surface_size(&app);
            let left = (app::view_w() - w) / 2.0;
            let y = app::view_h() - 40.0;
            let mut x = left;
            while x < left + w {
                if dock::hit(&app, x, y) == Some(index) {
                    let axis = x - left;
                    app.dock_hover = Some(axis);
                    app.dock_anim.settle(axis);
                    app.dock_bubble = Some(index);
                    break;
                }
                x += 1.0;
            }
        }

        // 出图验收启动台：`AQUA_SHOT_LAUNCHPAD=1` 打开启动台，
        // `AQUA_SHOT_LP_QUERY=calc` 顺便把搜索词填进去（查过滤后的结果）
        if std::env::var_os("AQUA_SHOT_LAUNCHPAD").is_some() {
            app.launchpad_open = true;
            if let Some(query) = std::env::var_os("AQUA_SHOT_LP_QUERY") {
                app.launchpad_query = query.to_string_lossy().into_owned();
            }
            // `AQUA_SHOT_LP_FOCUS=3`：把键盘焦点摆到第 3 格，验收 2px 焦点环。
            if let Some(index) = std::env::var_os("AQUA_SHOT_LP_FOCUS")
                .and_then(|value| value.to_string_lossy().parse::<usize>().ok())
            {
                app.launchpad_focus = Some(index);
            }
            // `AQUA_SHOT_LP_FOLDER=1`：摆一个「工作」文件夹并打开浮层。
            // 布局里只写文件夹，其余应用由 `launchpad_entries` 自动补齐。
            if std::env::var_os("AQUA_SHOT_LP_FOLDER").is_some() {
                app.launchpad_layout = crate::launchpad::Layout {
                    entries: vec![crate::launchpad::Entry::Folder(crate::launchpad::Folder {
                        name: "工作".to_string(),
                        apps: vec!["editor", "preview"],
                    })],
                    ..crate::launchpad::Layout::default()
                };
                app.launchpad_folder = Some(0);
            }
        }

        // 出图验收概览工作区条：`AQUA_SHOT_OVERVIEW=1` 假装 niri 概览开着，
        // 并摆三个工作区（当前区 2 扇窗、第二区 1 扇窗、第三区空），
        // 配合 `--shot-area workspace-bar` 出图。
        if std::env::var_os("AQUA_SHOT_OVERVIEW").is_some() {
            app.niri.overview = true;
            app.niri.connected = true;
            let workspace = |id: u64, idx: u8, focused: bool| aqua_niri::Workspace {
                id,
                idx,
                name: None,
                output: None,
                urgent: false,
                active: true,
                focused,
                active_window: None,
            };
            app.niri.workspaces = vec![
                workspace(1, 0, true),
                workspace(2, 1, false),
                workspace(3, 2, false),
            ];
            let window = |id: u64, workspace_id: u64| aqua_niri::ForeignWindow {
                id,
                title: format!("窗口 {id}"),
                app_id: "foot".into(),
                pid: Some(1),
                focused: false,
                workspace_id: Some(workspace_id),
                minimized: false,
                urgent: false,
                floating: true,
                layout: Default::default(),
            };
            app.niri.windows = vec![window(11, 1), window(12, 1), window(21, 2)];
        }

        //   AQUA_SHOT_TRAY=2 托盘摆两个图标（验证菜单栏断点与右边界）
        //   AQUA_SHOT_CLIP=1 剪贴板浮层（给数字 = 造这么多条，验证长列表窗口）
        //   AQUA_SHOT_POLKIT=1 polkit 认证卡片
        //   AQUA_SHOT_CHOOSER=200 文件选择面板（造 200 个文件）
        //   AQUA_SHOT_DIM=1 空闲压暗
        if let Some(n) = std::env::var_os("AQUA_SHOT_TRAY") {
            let count = n.to_string_lossy().parse::<usize>().unwrap_or(2);
            let icons = [
                "assets/icons/finder.png",
                "assets/icons/calendar.png",
                "assets/icons/music.png",
            ];
            app.bridge.tray = (0..count)
                .map(|index| aqua_bridge::TrayItem {
                    key: format!("shot-tray-{index}"),
                    title: format!("示例 {index}"),
                    icon_path: icons.get(index % icons.len()).map(|path| path.to_string()),
                    menu: vec![
                        aqua_bridge::TrayMenuItem {
                            id: 1,
                            label: "打开".to_string(),
                            enabled: true,
                            separator: false,
                            checked: None,
                            icon_name: None,
                            shortcut: None,
                            children: Vec::new(),
                        },
                        aqua_bridge::TrayMenuItem {
                            id: 0,
                            label: String::new(),
                            enabled: false,
                            separator: true,
                            checked: None,
                            icon_name: None,
                            shortcut: None,
                            children: Vec::new(),
                        },
                        aqua_bridge::TrayMenuItem {
                            id: 2,
                            label: "退出".to_string(),
                            enabled: true,
                            separator: false,
                            checked: None,
                            icon_name: None,
                            shortcut: None,
                            children: Vec::new(),
                        },
                    ],
                })
                .collect();
        }
        // AQUA_SHOT_CLIP：剪贴板浮层。值是条目数（`1` 就是原来的三条演示）；
        // 再配合 AQUA_SHOT_CLIP_SCROLL 预设滚动偏移，用来验证长列表的
        // 可视窗口在头顶 / 中段 / 底部都对得上（行不该重叠、也不该留白）。
        if let Some(value) = std::env::var_os("AQUA_SHOT_CLIP") {
            let count = value.to_string_lossy().parse::<usize>().unwrap_or(0);
            let count = if count <= 1 { 3 } else { count };
            let samples = [
                "复制出来的一段说明文字，用来验证浮层里的省略号",
                "第二段：包含\n换行，应当被压成一行",
                "https://example.com/a/very/long/url/that/needs/to/be/truncated",
            ];
            app.bridge.clipboard = (0..count)
                .map(|index| aqua_bridge::ClipboardEntry {
                    id: format!("shot-{index}"),
                    preview: match index % samples.len() {
                        0 if index == 0 => samples[0].to_string(),
                        0 => format!("第 {index} 条：{}", samples[0]),
                        1 => format!("第 {index} 条：{}", samples[1]),
                        _ => samples[2].to_string(),
                    },
                    is_image: false,
                    image_path: None,
                    pinned: index == 0,
                })
                .collect();
            if let Ok(offset) = std::env::var("AQUA_SHOT_CLIP_SCROLL") {
                app.clipboard_scroll = offset.parse::<f32>().unwrap_or(0.0);
            }
            app.clipboard_open = true;
        }
        // AQUA_SHOT_CHOOSER：文件选择面板。值是目录里的文件数（默认 40），
        // 用来验证长目录下只建可视行时列表仍然连续、行高一致。
        if let Some(value) = std::env::var_os("AQUA_SHOT_CHOOSER") {
            let count = value
                .to_string_lossy()
                .parse::<usize>()
                .unwrap_or(0)
                .max(40);
            let dir = std::env::temp_dir().join("aqua-shot-chooser");
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::create_dir_all(dir.join("子文件夹"));
            for index in 0..count {
                let _ = std::fs::write(dir.join(format!("示例文件-{index:03}.txt")), b"x");
            }
            app.chooser = Some(crate::chooser::Model::open(
                crate::chooser::Request {
                    mode: crate::chooser::Mode::Open,
                    dir: Some(dir),
                    title: String::new(),
                    name: String::new(),
                    multiple: false,
                    filters: Vec::new(),
                },
                None,
            ));
        }
        if std::env::var_os("AQUA_SHOT_POLKIT").is_some() {
            app.polkit = Some(crate::polkit::State::new(aqua_bridge::PolkitPrompt {
                action_id: "org.freedesktop.login1.power-off".to_string(),
                message: "需要认证才能关闭系统".to_string(),
                user_name: "aqua".to_string(),
            }));
        }
        if std::env::var_os("AQUA_SHOT_DIM").is_some() {
            app.dim = true;
        }

        // 出图验收通知中心：`AQUA_SHOT_NOTES=1` 摆几条假通知并打开面板。
        // 故意让同一个应用出现多个不同标题，用来核对「按应用分组」而不是按标题分组。
        if std::env::var_os("AQUA_SHOT_NOTES").is_some() {
            let note = |live: Option<u32>,
                        app_name: &str,
                        title: &str,
                        body: &str,
                        time: &str,
                        icon: &str| {
                crate::notification::Model {
                    live,
                    app_name: app_name.to_string(),
                    title: title.to_string(),
                    body: body.to_string(),
                    time: time.to_string(),
                    icon: icon.to_string(),
                    icon_path: None,
                    app: None,
                    actions: Vec::new(),
                    age_secs: 0,
                    timeout_secs: 0,
                }
            };
            app.notifications = vec![
                note(
                    None,
                    "备忘录",
                    "今晚的评审",
                    "设计评审改到 20:00，记得带上 Dock 的稿子。",
                    "09:12",
                    "notes",
                ),
                note(
                    None,
                    "照片",
                    "新的回忆影片",
                    "「海边」回忆影片已准备好。",
                    "09:40",
                    "photos",
                ),
                note(
                    None,
                    "备忘录",
                    "购物清单",
                    "牛奶、咖啡豆、打印纸。",
                    "09:58",
                    "notes",
                ),
                note(
                    None,
                    "音乐",
                    "正在播放",
                    "Aqua — Overture",
                    "10:03",
                    "music",
                ),
                note(
                    None,
                    "备忘录",
                    "周报",
                    "本周的进度已经整理成三条。",
                    "10:21",
                    "notes",
                ),
            ];
            app.nc_open = true;
            app.cc_open = false;
        }

        // 出图验收暂存架：`AQUA_SHOT_SHELF=1` 摆几条假数据并打开暂存架窗口
        // （桥在 `--shot` 下不起，和服务层真实快照走同一份视图代码）。
        if std::env::var_os("AQUA_SHOT_SHELF").is_some() {
            app.bridge.shelf = vec![
                aqua_bridge::ShelfEntry {
                    id: "shot-shelf-1".into(),
                    path: "/home/aqua/Pictures/wallpaper.png".into(),
                    name: "wallpaper.png".into(),
                    size_bytes: 2_340_000,
                    is_dir: false,
                    is_image: true,
                },
                aqua_bridge::ShelfEntry {
                    id: "shot-shelf-2".into(),
                    path: "/home/aqua/Documents/report.pdf".into(),
                    name: "report.pdf".into(),
                    size_bytes: 845_000,
                    is_dir: false,
                    is_image: false,
                },
                aqua_bridge::ShelfEntry {
                    id: "shot-shelf-3".into(),
                    path: "/home/aqua/Downloads/aqua-copy-src".into(),
                    name: "aqua-copy-src".into(),
                    size_bytes: 0,
                    is_dir: true,
                    is_image: false,
                },
            ];
            app.open_shelf();
        }

        // 出图验收副屏：`AQUA_SHOT_SECOND=1280` 在右边再挂一块 1280 宽的输出，
        // 配合 `--shot-area menubar2` 就能单独看副屏那条菜单栏（测试机只有一块虚拟屏）。
        if let Some(w) = std::env::var_os("AQUA_SHOT_SECOND") {
            if let Some(width) = w.to_string_lossy().parse::<u32>().ok().filter(|w| *w > 0) {
                let output = |name: &str, x: i32, width: u32| aqua_niri::Output {
                    name: name.into(),
                    x,
                    y: 0,
                    width,
                    height: app::view_h() as u32,
                    scale: 1.0,
                    transform: "Normal".into(),
                    modes: Vec::new(),
                    current_mode: None,
                };
                app.niri.apply(&aqua_niri::Event::Outputs(vec![
                    output("Virtual-1", 0, app::view_w() as u32),
                    output("HDMI-A-1", app::view_w() as i32, width),
                ]));
            }
        }

        // 出图验收菜单：`AQUA_SHOT_MENU=window` 打开「窗口」菜单；
        // `AQUA_SHOT_MENU=share` 再把「共享」二级菜单展开（配合 AQUA_SHOT_SECOND
        // 让 niri 处于在线态，共享项才会出现）。
        if let Some(which) = std::env::var_os("AQUA_SHOT_MENU") {
            let which = which.to_string_lossy().to_lowercase();
            // 出图只关心菜单树：`--shot` 不连 niri，把在线态补上，
            // 「共享 / 移到显示器」这些只在在线时出现的项才会进菜单。
            app.niri.connected = true;
            // 菜单在下标加载时已经按「断线」算过一遍，补一条空工作区事件让
            // `App::sync_menus` 重算（和真机 Niri 事件走同一条路）。
            let _ = app.update(app::Message::Niri(aqua_niri::Event::Workspaces(
                Vec::new(),
            )));
            if let Some(index) = app
                .menus
                .iter()
                .position(|menu| menu.title == crate::i18n::t("窗口", "Window"))
            {
                app.open_menu = Some(index);
                app.menu_anchor = Some(crate::menubar::title_x(&app, index, true));
                if which == "share" {
                    let share = app.menus[index].items.iter().position(|item| {
                        matches!(item, crate::menu::Item::Submenu { label, .. } if label == crate::i18n::t("共享", "Share"))
                    });
                    if let Some(item) = share {
                        let _ = app.update(app::Message::MenuItemPressed(item));
                    }
                }
            }
        }

        let path = std::path::PathBuf::from(path);
        if let Err(err) = shot::shoot(area, &app, &path, shot_scale) {
            // 这个二进制是 windows_subsystem，控制台看不到 eprintln，落到文件里
            let _ = std::fs::write(path.with_extension("error.txt"), &err);
            return Err(err.into());
        }
        return Ok(());
    }

    // --layer-shell：Linux 上真的按表面建 layer surface（每块一个 UiRuntime）。
    // Windows 上这个开关没有意义，写个说明文件就退。
    if has("--layer-shell") {
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        {
            let mut app = app::App::launch(design, cc, spotlight);
            if nc {
                app.nc_open = true;
            }
            if dark {
                app.settings.appearance = config::Appearance::Dark;
                app.aqua = app.settings.aqua();
            }
            open_initial(&mut app, settings_open, open_app.as_deref());
            open_preview_initial(&mut app, preview_path.as_deref());
            app.notify_previous_crash();
            app.notify_storage_mode();
            layer_shell::run(app)?;
            return Ok(());
        }

        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        {
            let _ = std::fs::write(
                "E:\\macos\\aqua-de\\layer-shell.error.txt",
                "Windows 上没有 layer-shell：窗口版走 iced::application，\
                 --shot 走离屏合成。要真跑请到 Linux 上编译后再用这个开关。",
            );
            return Ok(());
        }
    }

    iced::application(
        move || {
            let mut app = app::App::launch(design, cc, spotlight);
            // 单窗口模式和 layer-shell 不一样：没有合成器的数据设备可以接管
            // 「拖出应用」，指针事件一直留在自己手里，走内部拖拽那条路。
            app.native_dnd = false;
            if nc {
                app.nc_open = true;
            }
            if dark {
                app.settings.appearance = config::Appearance::Dark;
                app.aqua = app.settings.aqua();
            }
            open_initial(&mut app, settings_open, open_app.as_deref());
            open_preview_initial(&mut app, preview_path.as_deref());
            app.notify_previous_crash();
            app
        },
        app::App::update,
        app::App::view,
    )
    .title("Aqua DE")
    .theme(app::App::theme)
    .subscription(app::App::subscription)
    .window(app::window_settings())
    .antialiasing(true)
    .run()?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::cmd_text;

    fn args(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_string).collect()
    }

    #[test]
    fn cmd_text_keeps_every_word_after_the_flag() {
        assert_eq!(
            cmd_text(&args("aqua-shell --cmd open notes")).as_deref(),
            Some("open notes")
        );
        // shell 把整条命令包成一个参数时也不能丢
        let quoted = vec![
            "aqua-shell".to_string(),
            "--cmd".to_string(),
            "open notes".to_string(),
        ];
        assert_eq!(cmd_text(&quoted).as_deref(), Some("open notes"));
        assert_eq!(cmd_text(&args("aqua-shell --cmd")), None);
        assert_eq!(cmd_text(&args("aqua-shell --cmd   ")), None);
        assert_eq!(cmd_text(&args("aqua-shell --layer-shell")), None);
    }
}
