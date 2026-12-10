//! Spotlight：宽 680、输入框 56、结果行 44。
//!
//! 结果分两类：应用（Dock 里那 23 个）和文件（桌面 / 文稿 / 下载三个目录，
//! 两层深）。文件搜索在**有查询词时**才碰磁盘——空查询时 Spotlight 只列应用，
//! 否则每次按 ⌘Space 都要扫一遍 home，打开就卡。

use std::path::{Path, PathBuf};

use aqua_theme::{TextStyle, metrics};
use aqua_ui::glyph::{self, Sym};
use aqua_ui::icons::{self, Glyph};
use aqua_ui::label;
use iced::widget::{column, container, image, mouse_area, text_input};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Message};
use crate::dock;
use aqua_ui::IntoElement;

/// 一条结果。应用点开就切过去，文件点开交给 Finder/编辑器/预览（见 `App::open_path`）。
#[derive(Debug, Clone)]
pub enum Hit {
    App(&'static str),
    /// 真实 `.desktop` 应用：`Event::Apps` 里的下标（数据在 `bridge.apps` 里）。
    /// 不带 `String` 是为了让 `results()` 还能廉价地克隆/比较。
    Foreign(usize),
    File(PathBuf),
    /// 查询本身是一条能算的算式：回车把它送进计算器，结果先在这里显示。
    Calculator {
        expression: String,
        value: f64,
    },
    /// 系统设置里的某一页（文档 5.7.10）：回车直接打开设置并切到该页。
    Setting(crate::apps::settings::Pane),
    /// 系统动作：锁屏、睡眠、重启、关机（文档 5.7.10）。
    Action(crate::menu::Command),
}

/// 输入框的 widget id。
///
/// 打开 Spotlight 时外壳要把焦点放进这里——Windows 上靠 `Task::focus`，
/// Linux 上靠 `UiRuntime::focus`，两边的入口都认这个 id。
pub fn input_id() -> iced::widget::Id {
    iced::widget::Id::new("aqua.spotlight.input")
}

pub fn view(app: &App) -> Element<'_, Message> {
    let aqua = app.aqua;

    let input = text_input(
        crate::i18n::t("Spotlight 搜索", "Spotlight Search"),
        &app.query,
    )
    .id(input_id())
    .on_input(Message::QueryChanged)
    .size(17)
    .padding(Padding {
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
        left: 0.0,
    })
    .style(move |_theme, _status| text_input::Style {
        background: iced::Background::Color(Color::TRANSPARENT),
        border: iced::Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 0.0.into(),
        },
        placeholder: aqua.palette.label_tertiary,
        value: aqua.text(),
        selection: aqua.palette.accent.scale_alpha(0.35),
    });

    let search_row = iced::widget::row![
        icons::icon(Glyph::Search, 20.0, aqua.palette.label_secondary),
        aqua_ui::gap(Length::Fixed(12.0), Length::Fixed(0.0)),
        container(input)
            .width(Length::Fill)
            .align_y(Alignment::Center),
    ]
    .height(Length::Fixed(metrics::SPOTLIGHT_INPUT_H))
    .padding(Padding {
        top: 0.0,
        right: 18.0,
        bottom: 0.0,
        left: 18.0,
    })
    .align_y(Alignment::Center);

    let results = results_view(app);

    let panel = container(column![search_row, hairline(app), results,])
        .width(Length::Fixed(metrics::SPOTLIGHT_W))
        .style(move |_theme| {
            aqua_ui::glass::material(
                aqua,
                metrics::SPOTLIGHT_RADIUS,
                aqua_theme::Elevation::Window,
            )
        });

    panel.el()
}

fn hairline(app: &App) -> Element<'_, Message> {
    let aqua = app.aqua;

    container(aqua_ui::gap(Length::Fill, Length::Fixed(1.0)))
        .width(Length::Fill)
        .height(Length::Fixed(1.0))
        .style(move |_theme| aqua_ui::glass::hairline(aqua))
        .el()
}

fn results_view(app: &App) -> Element<'_, Message> {
    let aqua = app.aqua;
    let hits = crate::spotlight::results(app);

    let rows: Vec<Element<'_, Message>> = hits
        .iter()
        .enumerate()
        .map(|(index, hit)| {
            let selected = index == app.spot_index;

            let (icon, name, detail): (Element<'_, Message>, String, String) = match hit {
                Hit::App(key) => (
                    image(crate::dock::icon_handle(key))
                        .width(24.0)
                        .height(24.0)
                        .el(),
                    dock::name_of(key)
                        .unwrap_or(crate::i18n::t("应用", "App"))
                        .to_string(),
                    crate::i18n::t("应用程序", "Application").to_string(),
                ),
                Hit::Calculator { expression, value } => (
                    icons::icon(Glyph::Calculator, 22.0, aqua.palette.label_secondary),
                    expression.clone(),
                    format!("= {}", trim_float(*value)),
                ),
                Hit::Foreign(index) => match app.bridge.apps.get(*index) {
                    Some(entry) => {
                        let icon: Element<'_, Message> = match entry
                            .icon_path
                            .as_deref()
                            .filter(|path| std::path::Path::new(path).is_file())
                        {
                            Some(path) => image(crate::assets::path_handle(path))
                                .width(24.0)
                                .height(24.0)
                                .el(),
                            None => glyph::sym_sized(
                                Sym::DOCUMENTS,
                                22.0,
                                22.0,
                                aqua.palette.label_secondary,
                            ),
                        };
                        (
                            icon,
                            entry.name.clone(),
                            crate::i18n::t("应用程序", "Application").to_string(),
                        )
                    }
                    None => (
                        glyph::sym_sized(Sym::DOCUMENTS, 22.0, 22.0, aqua.palette.label_secondary),
                        crate::i18n::t("应用", "App").to_string(),
                        crate::i18n::t("应用程序", "Application").to_string(),
                    ),
                },
                Hit::Setting(pane) => (
                    glyph::sym_sized(Sym::SETTINGS, 22.0, 22.0, aqua.palette.label_secondary),
                    pane.title().to_string(),
                    crate::i18n::t("系统设置", "System Settings").to_string(),
                ),
                Hit::Action(command) => (
                    glyph::sym_sized(Sym::SETTINGS, 22.0, 22.0, aqua.palette.label_secondary),
                    action_title(*command).to_string(),
                    crate::i18n::t("系统操作", "System Action").to_string(),
                ),
                Hit::File(path) => {
                    let sym = if path.is_dir() {
                        Sym::FOLDER
                    } else {
                        Sym::DOCUMENTS
                    };
                    let detail = match path.parent() {
                        Some(parent) => {
                            let shown = parent
                                .strip_prefix(crate::config::home().unwrap_or_default())
                                .map(|rest| format!("~/{}", rest.display()))
                                .unwrap_or_else(|_| parent.display().to_string());
                            format!("{} · {}", crate::i18n::t("文件", "File"), shown)
                        }
                        None => crate::i18n::t("文件", "File").to_string(),
                    };
                    (
                        glyph::sym_sized(sym, 24.0, 24.0, aqua.palette.label_secondary),
                        path.file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_else(|| path.display().to_string()),
                        detail,
                    )
                }
            };

            let row = iced::widget::row![
                container(icon)
                    .width(Length::Fixed(24.0))
                    .height(Length::Fixed(24.0)),
                aqua_ui::gap(Length::Fixed(10.0), Length::Fixed(0.0)),
                label(name, TextStyle::Title3, aqua.palette.label),
                aqua_ui::gap(Length::Fill, Length::Shrink),
                label(detail, TextStyle::Footnote, aqua.palette.label_secondary),
            ]
            .height(Length::Fixed(metrics::SPOTLIGHT_ROW_H))
            .padding(Padding {
                top: 0.0,
                right: 12.0,
                bottom: 0.0,
                left: 12.0,
            })
            .align_y(Alignment::Center);

            // 选中行：macOS 的 Spotlight 用中性填充，不跟强调色走（强调色留给 Finder 列表）
            mouse_area(
                container(row)
                    .width(Length::Fill)
                    .padding(Padding {
                        top: 0.0,
                        right: 6.0,
                        bottom: 0.0,
                        left: 6.0,
                    })
                    .style(move |_theme| container::Style {
                        background: selected
                            .then(|| aqua_ui::glass::solid(aqua.palette.fill_secondary)),
                        border: iced::Border {
                            color: if selected && app.spot_keyboard {
                                aqua.palette.focus_ring
                            } else {
                                Color::TRANSPARENT
                            },
                            width: if selected && app.spot_keyboard {
                                aqua_theme::metrics::FOCUS_RING
                            } else {
                                0.0
                            },
                            radius: 8.0.into(),
                        },
                        ..container::Style::default()
                    }),
            )
            // 点一条就打开它；指针停在一条上也换选中项（macOS 里指针就是选择）
            .on_press(Message::SpotlightPick(index))
            .on_right_press(Message::SpotlightContext(index))
            .on_enter(Message::SpotlightHover(index))
            .el()
        })
        .collect();

    if rows.is_empty() {
        container(label(
            crate::i18n::t("没有找到结果", "No results"),
            TextStyle::Callout,
            aqua.palette.label_tertiary,
        ))
        .padding(Padding {
            top: 18.0,
            right: 18.0,
            bottom: 18.0,
            left: 18.0,
        })
        .el()
    } else {
        column![
            column(rows)
                .padding(Padding {
                    top: 6.0,
                    right: 0.0,
                    bottom: 6.0,
                    left: 0.0,
                })
                .el(),
            file_actions(app, &hits),
        ]
        .spacing(0.0)
        .el()
    }
}

/// 选中文件时在列表底部给两个动作：在访达中显示、复制路径。
/// 这两件事不需要退出 Spotlight 再手动找；「打开方式」和「移到废纸篓」
/// 仍交给访达，避免在搜索框里再长出一套文件管理。
fn file_actions<'a>(app: &'a App, hits: &[Hit]) -> Element<'a, Message> {
    let Some(Hit::File(path)) = hits.get(app.spot_index) else {
        return aqua_ui::gap(0.0, 0.0).el();
    };
    let aqua = app.aqua;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string());

    let action = |text: &'static str, message: Message| {
        mouse_area(
            container(label(text, TextStyle::Footnote, aqua.palette.accent)).padding(Padding {
                top: 4.0,
                right: 6.0,
                bottom: 4.0,
                left: 6.0,
            }),
        )
        .on_press(message)
        .interaction(iced::mouse::Interaction::Pointer)
        .el()
    };

    container(
        column![
            hairline(app),
            iced::widget::row![
                label(name, TextStyle::Caption, aqua.palette.label_secondary),
                aqua_ui::gap(Length::Fill, Length::Shrink),
                action(
                    crate::i18n::t("在访达中显示", "Show in Finder"),
                    Message::SpotlightReveal,
                ),
                action(
                    crate::i18n::t("复制路径", "Copy Path"),
                    Message::SpotlightCopyPath,
                ),
            ]
            .padding(Padding {
                top: 6.0,
                right: 12.0,
                bottom: 6.0,
                left: 12.0,
            })
            .align_y(Alignment::Center),
        ]
        .spacing(0.0),
    )
    .width(Length::Fill)
    .el()
}

/// 应用 + 文件，最多 8 条。
///
/// **结果按 `(query, 应用表, epoch)` 缓存**：`results()` 是 `view` 的一部分，
/// 以前鼠标划过结果、窗口重绘都会再调一次，而文件搜索要么起一个
/// `aqua-indexd` 子进程，要么递归扫 10 个根目录并读最多 80×256KB 文件——
/// 指针每动一下就是一次进程/扫盘。现在同一 query 的重绘只读缓存，
/// 换词或重新打开 Spotlight（epoch 变）才真正查一次。
pub fn results(app: &App) -> Vec<Hit> {
    let key = cache_key(app);
    if let Some((cached, hits)) = app.spot_cache.borrow().as_ref() {
        if *cached == key {
            return hits.clone();
        }
    }

    let hits = compute_results(app);
    *app.spot_cache.borrow_mut() = Some((key, hits.clone()));
    hits
}

/// 缓存键：查询词 + 已安装应用数量 + 打开次数。
///
/// 文件系统不是每条消息都会变的，重新打开 Spotlight（`spot_epoch` 递增）
/// 或应用表长度变化就足以让旧结果失效；这样既不会画出过期的应用行，
/// 也不会在鼠标移动时反复扫盘。
fn cache_key(app: &App) -> u64 {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    app.query.hash(&mut hasher);
    app.bridge.apps.len().hash(&mut hasher);
    app.spot_epoch.hash(&mut hasher);
    hasher.finish()
}

fn compute_results(app: &App) -> Vec<Hit> {
    let query = app.query.trim().to_lowercase();
    let mut hits = Vec::with_capacity(8);

    // 用户打进来的东西本身能算，就先给答案（macOS Spotlight 的同一行为）。
    // 只有带数字和运算符才试，避免把「finder」这种纯字母查询送进解析器。
    if looks_like_expression(&query) {
        if let Some(value) = crate::apps::calculator::Model::evaluate(&query) {
            hits.push(Hit::Calculator {
                expression: app.query.trim().to_string(),
                value,
            });
        }
    }

    // 系统设置页与系统动作也进结果（5.7.10）：输入「网络」「锁屏」这类词时，
    // 不该只看到应用和文件。只在有查询词时出现，避免空查询把首屏占满。
    if !query.is_empty() {
        for pane in matching_settings(&query).into_iter().take(3) {
            hits.push(Hit::Setting(pane));
        }
        for command in matching_actions(&query).into_iter().take(2) {
            hits.push(Hit::Action(command));
        }
    }

    for item in dock::items() {
        if hits.len() >= 6 {
            break;
        }
        if matches!(item.key, "launchpad" | "trash" | "folder") {
            continue;
        }
        if dock::matches_query(item.key, &query) {
            hits.push(Hit::App(item.key));
        }
    }

    // Dock 之外的 5 个内置应用（文本编辑 / 预览 / 计算器 / 关于 / 帮助）
    // 也必须能被搜到；否则它们只有 Finder 双击文件这一条入口，等于藏起来了。
    for key in dock::BUILTIN_APPS {
        if hits.len() >= 8 {
            break;
        }
        if hits
            .iter()
            .any(|hit| matches!(hit, Hit::App(k) if k == key))
        {
            continue;
        }
        if dock::matches_query(key, &query) {
            hits.push(Hit::App(key));
        }
    }

    // 空查询不扫盘
    if query.is_empty() {
        return hits;
    }

    // 真实安装的应用（`.desktop` 索引，由桥在启动后和每 30s 拉一遍）。
    // 排在文件前面：用户打「fir」想要的是 Firefox，不是下载目录里叫 fir 的文档。
    for (position, entry) in app.bridge.apps.iter().enumerate() {
        if hits.len() >= 8 {
            break;
        }
        // 已经在 Dock / 启动台里列过的（`desktop:<id>`）就不要再出一条：
        // 同一个 Firefox 出现两次，键盘导航会以为有两份。
        let key = dock::desktop_key(&entry.id);
        if hits
            .iter()
            .any(|hit| matches!(hit, Hit::App(known) if *known == key))
        {
            continue;
        }
        if entry.matches(&query) {
            hits.push(Hit::Foreign(position));
        }
    }

    let room = 8usize.saturating_sub(hits.len());
    if room == 0 {
        return hits;
    }
    for file in search_files(&query, room) {
        hits.push(Hit::File(file));
    }

    hits
}

/// 设置页的搜索索引：中文名、英文名、常用同义词。
fn matching_settings(query: &str) -> Vec<crate::apps::settings::Pane> {
    use crate::apps::settings::Pane;
    const INDEX: &[(Pane, &str, &str, &str)] = &[
        (
            Pane::Network,
            "网络",
            "network",
            "wifi wi-fi 无线 蓝牙 bluetooth vpn 热点",
        ),
        (Pane::Sound, "声音", "sound", "音量 volume 输出 输入 麦克风"),
        (
            Pane::Displays,
            "显示器",
            "displays",
            "亮度 brightness 分辨率 刷新率",
        ),
        (Pane::Battery, "电池", "battery", "电源 节能 电量 power"),
        (Pane::Keyboard, "键盘", "keyboard", "输入法 layout 快捷键"),
        (Pane::Trackpad, "触控板", "trackpad", "手势 轻点"),
        (Pane::Mouse, "鼠标", "mouse", "指针 速度 滚动"),
        (
            Pane::Accessibility,
            "辅助功能",
            "accessibility",
            "缩放 对比度 减弱动态",
        ),
        (Pane::Printers, "打印机", "printers", "打印 扫描"),
        (
            Pane::Notifications,
            "通知",
            "notifications",
            "免打扰 专注 dnd focus",
        ),
        (
            Pane::Desktop,
            "桌面与程序坞",
            "desktop",
            "桌面 程序坞 dock 图标",
        ),
        (
            Pane::Appearance,
            "外观",
            "appearance",
            "深色 浅色 强调色 主题",
        ),
        (Pane::Wallpaper, "墙纸", "wallpaper", "壁纸 背景"),
        (Pane::General, "通用", "general", "语言 language 地区"),
        (
            Pane::SoftwareUpdate,
            "软件更新",
            "software update",
            "更新 升级 update",
        ),
        (
            Pane::DateTime,
            "日期与时间",
            "date & time",
            "时间 时区 timezone 24 小时",
        ),
        (
            Pane::Privacy,
            "隐私与安全性",
            "privacy",
            "权限 摄像头 麦克风 屏幕录制",
        ),
        (Pane::About, "关于", "about", "版本 系统信息"),
    ];

    INDEX
        .iter()
        .filter(|(pane, zh, en, aliases)| {
            pane.title().to_lowercase().contains(query)
                || zh.contains(query)
                || en.contains(query)
                || aliases.split_whitespace().any(|word| word.contains(query))
        })
        .map(|(pane, ..)| *pane)
        .collect()
}

/// 系统动作：只列真正有后端、能立刻执行的几项。
fn matching_actions(query: &str) -> Vec<crate::menu::Command> {
    use crate::menu::Command;
    const INDEX: &[(Command, &str, &str)] = &[
        (Command::LockScreen, "锁定屏幕 锁屏", "lock screen lock"),
        (Command::Sleep, "睡眠", "sleep"),
        (Command::Restart, "重新启动", "restart reboot"),
        (Command::ShutDown, "关机", "shut down shutdown power off"),
        (Command::EmptyBin, "清倒废纸篓", "empty trash bin"),
        (
            Command::ToggleTheme,
            "切换外观",
            "appearance dark light theme 深色 浅色",
        ),
    ];

    INDEX
        .iter()
        .filter(|(command, zh, en)| {
            action_title(*command).to_lowercase().contains(query)
                || zh.contains(query)
                || en.split_whitespace().any(|word| word.contains(query))
        })
        .map(|(command, ..)| *command)
        .collect()
}

/// 系统动作的显示名（和苹果菜单里的文案一致）。
pub fn action_title(command: crate::menu::Command) -> &'static str {
    match command {
        crate::menu::Command::LockScreen => crate::i18n::t("锁定屏幕", "Lock Screen"),
        crate::menu::Command::Sleep => crate::i18n::t("睡眠", "Sleep"),
        crate::menu::Command::Restart => crate::i18n::t("重新启动…", "Restart…"),
        crate::menu::Command::ShutDown => crate::i18n::t("关机…", "Shut Down…"),
        crate::menu::Command::EmptyBin => crate::i18n::t("清倒废纸篓", "Empty Trash"),
        crate::menu::Command::ToggleTheme => {
            crate::i18n::t("切换外观（深色/浅色）", "Toggle Appearance")
        }
        _ => crate::i18n::t("系统操作", "System Action"),
    }
}

fn looks_like_expression(query: &str) -> bool {
    query.chars().any(|ch| ch.is_ascii_digit())
        && query
            .chars()
            .any(|ch| matches!(ch, '+' | '-' | '*' | '/' | 'x' | '×' | '÷' | '(' | ')'))
}

fn trim_float(value: f64) -> String {
    let text = format!("{value:.10}");
    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// 在常用目录里找四层，按名字包含匹配。
///
/// 覆盖桌面、文稿、下载、图片、影片、音乐以及常见代码目录；不扫整个 home，
/// 避免把 `Library`、缓存和 `node_modules` 也拖进来（扫描是同步的）。
fn search_files(query: &str, limit: usize) -> Vec<PathBuf> {
    // 有索引就先问索引：它覆盖整个家目录（以及用户加进来的盘），文件名、
    // 首字母、正文都能命中，而且不占 GUI 线程去递归目录。
    // 索引没建好/没跑时返回空，下面照旧退回目录遍历——不会因为守护进程没起来
    // 就搜不出东西。
    let indexed = crate::index_client::search(query, limit);
    if !indexed.is_empty() {
        return indexed;
    }

    const DEPTH: usize = 4;
    let Some(home) = crate::config::home() else {
        return Vec::new();
    };

    let roots = [
        home.join("Desktop"),
        home.join("Documents"),
        home.join("Downloads"),
        home.join("Pictures"),
        home.join("Movies"),
        home.join("Music"),
        home.join("src"),
        home.join("Projects"),
        home.join("code"),
        home.join("dev"),
    ];

    let mut found = Vec::with_capacity(limit);

    // 先按文件名匹配：命中快，用户输入文件名时不应该先读一堆文件内容。
    for root in &roots {
        if !root.is_dir() {
            continue;
        }
        walk(root, DEPTH, query, limit, &mut found);
        if found.len() >= limit {
            return found;
        }
    }

    // 文件名没占满结果，再查常见文本文件的内容（最多 80 个文件、每个前 256 KB）。
    // 只在查询词非空时走到这里，且仍然限制在同样的常用目录与深度，
    // 不把整个 home、缓存和 node_modules 拖进来。
    let mut budget = MAX_CONTENT_FILES;
    for root in &roots {
        if !root.is_dir() {
            continue;
        }
        walk_content(root, DEPTH, query, limit, &mut found, &mut budget);
        if found.len() >= limit || budget == 0 {
            break;
        }
    }

    found
}

/// 内容检索最多读多少个文本文件；读文件比读目录名贵得多。
const MAX_CONTENT_FILES: usize = 80;
/// 每个文件只读开头这么多字节：预算/待办通常在前几段，没必要整本读。
const MAX_CONTENT_BYTES: u64 = 256 * 1024;

/// 会做内容搜索的后缀；二进制/媒体文件直接跳过。
const TEXT_EXTENSIONS: &[&str] = &[
    "txt", "md", "markdown", "rs", "toml", "json", "yaml", "yml", "js", "mjs", "ts", "tsx", "jsx",
    "css", "scss", "html", "htm", "py", "go", "c", "h", "cc", "cpp", "hpp", "java", "kt", "sh",
    "bash", "zsh", "kdl", "log", "csv", "tsv", "ini", "conf", "cfg", "xml", "sql", "rb", "php",
    "swift", "lua", "nix", "tex",
];

fn is_text_like(path: &Path) -> bool {
    path.extension()
        .map(|extension| {
            let extension = extension.to_string_lossy().to_lowercase();
            TEXT_EXTENSIONS.contains(&extension.as_str())
        })
        .unwrap_or(false)
}

/// 文件内容是否包含查询词（大小写不敏感）。
///
/// 用 `from_utf8_lossy` 而不是 `read_to_string`：配置/日志里混进一个坏字节
/// 不应该让整份文件从搜索结果里消失。
fn content_matches(path: &Path, query: &str) -> bool {
    use std::io::Read;

    if query.is_empty() || !is_text_like(path) {
        return false;
    }
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    if !metadata.is_file() || metadata.len() > 2 * 1024 * 1024 {
        return false;
    }
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut bytes = Vec::new();
    if file
        .take(MAX_CONTENT_BYTES)
        .read_to_end(&mut bytes)
        .is_err()
    {
        return false;
    }
    String::from_utf8_lossy(&bytes)
        .to_lowercase()
        .contains(query)
}

fn walk_content(
    dir: &Path,
    depth: usize,
    query: &str,
    limit: usize,
    found: &mut Vec<PathBuf>,
    budget: &mut usize,
) {
    if depth == 0 || found.len() >= limit || *budget == 0 {
        return;
    }

    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };

    let mut children: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            !path
                .file_name()
                .map(|name| name.to_string_lossy().starts_with('.'))
                .unwrap_or(true)
        })
        .collect();
    children.sort();

    for path in &children {
        if found.len() >= limit || *budget == 0 {
            return;
        }
        if path.is_file() {
            if found.contains(path) || !is_text_like(path) {
                continue;
            }
            *budget = budget.saturating_sub(1);
            if content_matches(path, query) {
                found.push(path.clone());
            }
        }
    }

    for path in children {
        if path.is_dir() && !is_heavy_directory(&path) {
            walk_content(&path, depth - 1, query, limit, found, budget);
        }
    }
}

/// 这些目录里全是生成物/依赖，内容搜索进去只会又慢又吵。
fn is_heavy_directory(path: &Path) -> bool {
    path.file_name()
        .map(|name| {
            matches!(
                name.to_string_lossy().as_ref(),
                "node_modules" | "target" | ".git" | "dist" | "build" | "vendor"
            )
        })
        .unwrap_or(false)
}

fn walk(dir: &Path, depth: usize, query: &str, limit: usize, found: &mut Vec<PathBuf>) {
    if depth == 0 || found.len() >= limit {
        return;
    }

    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };

    // 名字匹配的排前面，目录匹配的再往里找
    let mut children: Vec<PathBuf> = entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| {
            path.file_name()
                .map(|name| !name.to_string_lossy().starts_with('.'))
                .unwrap_or(false)
        })
        .collect();

    children.sort();

    for path in &children {
        if found.len() >= limit {
            return;
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if name.contains(query) {
            found.push(path.clone());
        }
    }

    for path in children {
        if path.is_dir() {
            walk(&path, depth - 1, query, limit, found);
        }
        if found.len() >= limit {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("aqua-spotlight-{}-{}", std::process::id(), name));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 5.7.10：设置页与系统动作要能被搜到，而不是只有应用和文件。
    #[test]
    fn settings_and_system_actions_are_indexed() {
        crate::i18n::set_lang(crate::i18n::Lang::Zh);
        assert!(matching_settings("wifi").contains(&crate::apps::settings::Pane::Network));
        assert!(matching_settings("蓝牙").contains(&crate::apps::settings::Pane::Network));
        assert!(matching_settings("亮度").contains(&crate::apps::settings::Pane::Displays));
        assert!(matching_settings("电池").contains(&crate::apps::settings::Pane::Battery));

        assert!(matching_actions("锁屏").contains(&crate::menu::Command::LockScreen));
        assert!(matching_actions("废纸篓").contains(&crate::menu::Command::EmptyBin));
        assert!(matching_actions("深色").contains(&crate::menu::Command::ToggleTheme));
        assert!(matching_actions("不存在的动作").is_empty());
    }

    #[test]
    fn content_search_finds_text_and_ignores_binaries() {
        let dir = scratch("content");
        let notes = dir.join("预算.md");
        std::fs::write(&notes, "# 第一季度\n服务器预算 12 万\n").unwrap();
        let image = dir.join("photo.png");
        std::fs::write(&image, [0x89, b'P', b'N', b'G', 0, 0, 0]).unwrap();

        assert!(content_matches(&notes, "预算"));
        assert!(content_matches(&notes, "服务器预算"));
        assert!(!content_matches(&notes, "差旅"));
        assert!(!content_matches(&image, "预算"), "二进制文件不读内容");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn content_search_only_walks_text_extensions_and_skips_heavy_dirs() {
        assert!(is_text_like(Path::new("a.RS")));
        assert!(is_text_like(Path::new("notes.md")));
        assert!(!is_text_like(Path::new("photo.heic")));
        assert!(!is_text_like(Path::new("no-extension")));

        assert!(is_heavy_directory(Path::new("/tmp/project/node_modules")));
        assert!(is_heavy_directory(Path::new("/tmp/project/target")));
        assert!(!is_heavy_directory(Path::new("/tmp/project/src")));
    }
}
