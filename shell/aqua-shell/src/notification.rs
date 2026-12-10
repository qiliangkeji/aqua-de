use aqua_theme::{TextStyle, metrics};
use aqua_ui::icons;
use aqua_ui::label;
use iced::widget::{column, container, image, mouse_area, row, stack};
use iced::{Alignment, Color, Element, Length, Padding};
use serde::{Deserialize, Serialize};

use crate::app::{App, Message};
use crate::config;
use aqua_ui::IntoElement;

/// 横划多远算「划走」（逻辑像素）
pub const SWIPE_DISMISS: f32 = 64.0;
/// 拖动位移的上限：再远也没有意义，还容易把卡片拖出表面
pub const SWIPE_LIMIT: f32 = metrics::NOTIFICATION_W;

pub struct Model {
    /// 服务层的通知 id；None 表示外壳自己造的。
    /// 有了它才能把「划走 / 点 ×」翻译成 CloseNotification。
    pub live: Option<u32>,
    /// 发通知的应用名（服务层原文；外壳自造的通知写 "Aqua"）。
    /// 按应用静音用它比对——图标键是猜出来的，不能当身份。
    pub app_name: String,
    pub title: String,
    pub body: String,
    pub time: String,
    /// 图标键（ssets::dock_handle 认的那套名字；兜底是第一个图标）
    pub icon: String,
    /// 服务层 `app_icon` 直接给的图片文件。有它时优先于内置图标键。
    pub icon_path: Option<String>,
    /// 点卡片要打开的内置应用；None 就只收掉通知（真实通知多半不属于 Dock 应用）。
    /// 必须是 'static：窗口/应用句柄那套都是编译期常量表。
    pub app: Option<&'static str>,
    /// 服务层给的 action 按钮：(key, 文案)。空表 = 没有动作。
    pub actions: Vec<(String, String)>,
    /// 已经存在多久（秒）与服务层给的显示时长（秒）。`timeout_secs == 0`
    /// 表示永久显示；否则到点后横幅收掉，通知中心仍保留历史。
    pub age_secs: u64,
    pub timeout_secs: u64,
}

pub fn seed() -> Vec<Model> {
    vec![
        Model {
            live: None,
            app_name: "Notes".to_string(),
            title: "Jane Appleseed".to_string(),
            body: crate::i18n::t(
                "今晚的设计评审改到 20:00，记得带上 Dock 的稿子。",
                "Tonight's design review moved to 20:00 — bring the Dock draft.",
            )
            .to_string(),
            time: "now".to_string(),
            icon: "notes".to_string(),
            icon_path: None,
            app: Some("notes"),
            actions: Vec::new(),
            age_secs: 0,
            timeout_secs: 0,
        },
        Model {
            live: None,
            app_name: "Photos".to_string(),
            title: crate::i18n::t("照片", "Photos").to_string(),
            body: crate::i18n::t("新的回忆影片已准备好。", "A new memory movie is ready.")
                .to_string(),
            time: "9:38 AM".to_string(),
            icon: "photos".to_string(),
            icon_path: None,
            app: Some("photos"),
            actions: Vec::new(),
            age_secs: 0,
            timeout_secs: 0,
        },
    ]
}

/// 通知中心在磁盘上的样子：只存「看得见的内容」，不存服务层 id、
/// 已存在多久和显示时长——这些是本次会话的运行状态，重启后重新算。
#[derive(Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    app_name: String,
    title: String,
    body: String,
    time: String,
    icon: String,
    #[serde(default)]
    icon_path: Option<String>,
    #[serde(default)]
    app: Option<String>,
    #[serde(default)]
    actions: Vec<(String, String)>,
}

pub const HISTORY_LIMIT: usize = 200;

pub fn history_path() -> std::path::PathBuf {
    config::config_dir().join("notifications.json")
}

/// 读回上次退出前的通知中心。空表表示没有历史（第一次启动）。
pub fn load_history() -> Vec<Model> {
    if cfg!(test) {
        return Vec::new();
    }
    let Ok(text) = std::fs::read_to_string(history_path()) else {
        return Vec::new();
    };
    let Ok(items) = serde_json::from_str::<Vec<Stored>>(&text) else {
        return Vec::new();
    };
    items
        .into_iter()
        .take(HISTORY_LIMIT)
        .map(|item| Model {
            live: None,
            app_name: item.app_name,
            title: item.title,
            body: item.body,
            time: item.time,
            icon: item.icon,
            icon_path: item.icon_path,
            // 只认当前构建里还存在的应用键，Dock 改了不至于点开一个不存在的应用。
            app: item.app.and_then(|key| {
                crate::dock::BUILTIN_APPS
                    .iter()
                    .copied()
                    .find(|known| *known == key.as_str())
            }),
            actions: item.actions,
            age_secs: 0,
            // 历史不自动消失：重启后仍能在通知中心回看。
            timeout_secs: 0,
        })
        .collect()
}

/// 启动时铺什么：设计稿要两条示例；真实桌面从历史里接着来，
/// 没有历史就是空的通知中心（macOS 开机时也不会替你造通知）。
pub fn initial(design: bool) -> Vec<Model> {
    // 测试沿用设计稿的两条示例：surface / 命中测试都按这个基线数。
    if design || cfg!(test) {
        seed()
    } else {
        load_history()
    }
}

/// 把通知中心写回磁盘。失败就算了：通知不是数据，不该为此打断界面。
pub fn save_history(items: &[Model]) {
    if cfg!(test) {
        return;
    }
    let stored: Vec<Stored> = items
        .iter()
        .take(HISTORY_LIMIT)
        .map(|item| Stored {
            app_name: item.app_name.clone(),
            title: item.title.clone(),
            body: item.body.clone(),
            time: item.time.clone(),
            icon: item.icon.clone(),
            icon_path: item.icon_path.clone(),
            app: item.app.map(str::to_string),
            actions: item.actions.clone(),
        })
        .collect();
    let Ok(text) = serde_json::to_string_pretty(&stored) else {
        return;
    };
    // 通知历史也走原子写：写到一半断电不能把上次的整份历史截成 0 字节。
    let _ = crate::atomic::write_with_backup(&history_path(), text.as_bytes());
}

/// 通知图标：服务层只给应用名 / 图标名，不认识就回落到 custom。
pub fn icon_for(app_name: &str, app_icon: &str) -> String {
    let probe = format!("{app_name} {app_icon}").to_lowercase();
    let hit = [
        ("message", "messages"),
        ("chat", "messages"),
        ("discord", "messages"),
        ("signal", "messages"),
        ("telegram", "messages"),
        ("whatsapp", "messages"),
        ("slack", "messages"),
        ("mail", "mail"),
        ("music", "music"),
        ("spotify", "music"),
        ("player", "music"),
        ("calendar", "calendar"),
        ("term", "terminal"),
        ("alacritty", "terminal"),
        ("kitty", "terminal"),
        ("foot", "terminal"),
        ("console", "terminal"),
        ("setting", "settings"),
    ];
    for (needle, key) in hit {
        if probe.contains(needle) {
            return key.to_string();
        }
    }
    "custom".to_string()
}

/// 服务层 `app_icon` 可能是主题图标名，也可能直接是绝对路径 / `file://`。
/// 后者才能在通知里显示应用自己的彩色图标。
fn icon_file(app_icon: &str) -> Option<String> {
    let path = app_icon.strip_prefix("file://").unwrap_or(app_icon);
    let path = std::path::Path::new(path);
    if path.is_absolute() {
        return path.is_file().then(|| path.to_string_lossy().to_string());
    }
    theme_icon_file(app_icon).map(|path| path.to_string_lossy().to_string())
}

fn is_svg(path: &str) -> bool {
    path.to_ascii_lowercase().ends_with(".svg")
}

/// 在 XDG 图标目录里按主题名找 PNG / SVG。
///
/// 桌面通知的 `app_icon` 经常只给 `slack` / `spotify-client` 这种主题名，
/// 不是文件路径。PNG 直接交给 iced 的 `image`，SVG 交给 `svg` 控件；
/// 都找不到才回落内置图标。
pub(crate) fn theme_icon_file(name: &str) -> Option<std::path::PathBuf> {
    // 正负结果都缓存：连续通知（聊天/构建/邮件爆发）里的同一个主题名不该
    // 每次都把 `/usr/share/icons` 下的主题 × 尺寸 × 类别目录树再走一遍。
    // 「找不到」比「找得到」更贵，所以 `None` 也必须记下来。
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Option<std::path::PathBuf>>>,
    > = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));

    // 图标名可能带 `@2x` 之类的后缀变体，按原名缓存即可（一次通知只查一两个名字）。
    if let Ok(cache) = cache.lock() {
        if let Some(hit) = cache.get(name) {
            return hit.clone();
        }
    }

    let found = theme_icon_file_uncached(name);

    if let Ok(mut cache) = cache.lock() {
        // 上限只是防御未知的长尾输入；正常桌面几十个图标名就够用。
        if cache.len() >= 512 {
            cache.clear();
        }
        cache.insert(name.to_string(), found.clone());
    }
    found
}

fn theme_icon_file_uncached(name: &str) -> Option<std::path::PathBuf> {
    let mut roots = Vec::new();
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME") {
        roots.push(std::path::PathBuf::from(data_home).join("icons"));
    } else if let Some(home) = std::env::var_os("HOME") {
        roots.push(std::path::PathBuf::from(home).join(".local/share/icons"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(std::path::PathBuf::from(home).join(".icons"));
    }
    let data_dirs = std::env::var_os("XDG_DATA_DIRS")
        .map(|value| value.to_string_lossy().into_owned())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".to_string());
    for dir in data_dirs.split(':').filter(|dir| !dir.is_empty()) {
        roots.push(std::path::PathBuf::from(dir).join("icons"));
    }
    roots.push(std::path::PathBuf::from("/usr/share/pixmaps"));
    find_theme_icon(&roots, name)
}

/// 只允许普通图标名：带 `/`、`\` 或 `..` 的一律不查，避免拼出目录外路径。
fn find_theme_icon(roots: &[std::path::PathBuf], name: &str) -> Option<std::path::PathBuf> {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
        return None;
    }

    // dbusmenu 的 `icon-name` 不一定是应用图标：`folder` 在 places、
    // `edit-copy` 在 actions、`audio-volume-high` 在 status。按类别都找一遍，
    // 否则托盘菜单只有文字、左边空一块。
    const CATEGORIES: [&str; 6] = [
        "apps",
        "places",
        "actions",
        "status",
        "devices",
        "mimetypes",
    ];
    for extension in ["png", "svg"] {
        for root in roots {
            let direct = root.join(format!("{name}.{extension}"));
            if direct.is_file() {
                return Some(direct);
            }

            // root/<theme>/<size>/<category>/<name>.<ext> 是最常见的布局；
            // 也接受 root/<theme>/<category>/<name>.<ext> 与 root/<size>/<category>/...
            let Ok(themes) = std::fs::read_dir(root) else {
                continue;
            };
            for theme in themes.flatten() {
                let theme_path = theme.path();
                if !theme_path.is_dir() {
                    continue;
                }
                let direct = theme_path.join(format!("{name}.{extension}"));
                if direct.is_file() {
                    return Some(direct);
                }
                for category in CATEGORIES {
                    let candidate = theme_path
                        .join(category)
                        .join(format!("{name}.{extension}"));
                    if candidate.is_file() {
                        return Some(candidate);
                    }
                }
                let Ok(sizes) = std::fs::read_dir(&theme_path) else {
                    continue;
                };
                for size in sizes.flatten() {
                    let size_path = size.path();
                    if !size_path.is_dir() {
                        continue;
                    }
                    for category in CATEGORIES {
                        let candidate =
                            size_path.join(category).join(format!("{name}.{extension}"));
                        if candidate.is_file() {
                            return Some(candidate);
                        }
                    }
                }
            }
        }
    }
    None
}

/// 把服务层的通知摊成卡片模型。
pub fn from_bridge(item: &aqua_bridge::Notification) -> Model {
    Model {
        live: Some(item.id),
        // 标题空的时候退到应用名，别渲染一张没有标题的卡片
        app_name: item.app_name.clone(),
        title: if item.summary.is_empty() {
            item.app_name.clone()
        } else {
            item.summary.clone()
        },
        body: item.body.clone(),
        time: item.time_text(),
        icon: icon_for(&item.app_name, &item.app_icon),
        icon_path: icon_file(&item.app_icon),
        app: None,
        actions: item.actions.clone(),
        age_secs: item.age_secs,
        timeout_secs: item.timeout_secs,
    }
}

pub fn view<'a>(app: &App, model: &'a Model, index: usize) -> Element<'a, Message> {
    let aqua = app.aqua;

    let dx = app
        .note_drag
        .filter(|drag| drag.index == index)
        .map(|drag| drag.dx)
        .unwrap_or(0.0);
    // 正在划的卡片不显示 ×（手已经在卡片上了，再冒个按钮只会碍事）
    let hovered = app.note_hover == Some(index) && dx == 0.0;

    let icon_handle = match model.icon_path.as_deref() {
        Some(path) if !is_svg(path) => Some(crate::assets::path_handle(path)),
        _ => None,
    };
    let icon_body: Element<'a, Message> = match (model.icon_path.as_deref(), icon_handle) {
        (Some(path), _) if is_svg(path) => {
            iced::widget::svg(iced::widget::svg::Handle::from_path(path))
                .width(32.0)
                .height(32.0)
                .el()
        }
        (_, Some(handle)) => image(handle).width(32.0).height(32.0).el(),
        _ => image(crate::assets::dock_handle(model.icon.as_str()))
            .width(32.0)
            .height(32.0)
            .el(),
    };
    let icon = container(icon_body)
        .width(Length::Fixed(metrics::NOTIFICATION_ICON))
        .height(Length::Fixed(metrics::NOTIFICATION_ICON))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_theme| container::Style {
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        });

    // 悬停时右上角让位给 ×：时间先收起来，不然两个东西叠在一起
    let trailing: Element<'a, Message> = if hovered {
        aqua_ui::gap(Length::Fixed(0.0), Length::Fixed(0.0)).into()
    } else {
        label(
            model.time.as_str(),
            TextStyle::Footnote,
            aqua.palette.label_tertiary,
        )
    };

    // 「显示预览」关掉时，横幅只报「有新通知」：标题和正文都不上屏（13）。
    // 外壳自己造的通知（live = None，比如崩溃/低电量）是系统消息，照常显示。
    let hide_preview = !app.settings.notification_preview && model.live.is_some();
    let title_text: Element<'a, Message> = if hide_preview {
        aqua_ui::label_ellipsis(
            crate::i18n::t("新通知", "New Notification"),
            TextStyle::BodyEmphasized,
            aqua.palette.label,
        )
    } else {
        aqua_ui::label_ellipsis(
            model.title.as_str(),
            TextStyle::BodyEmphasized,
            aqua.palette.label,
        )
    };
    // 正文最多两行：超出的部分在第二行末尾省略，不许顶出 77 高的卡片。
    let body_text: Element<'a, Message> = if hide_preview {
        aqua_ui::label_ellipsis(
            crate::i18n::t("打开通知中心查看", "Open Notification Center to view"),
            TextStyle::Callout,
            aqua.palette.label_secondary,
        )
    } else {
        aqua_ui::label_clamped(
            model.body.as_str(),
            TextStyle::Callout,
            aqua.palette.label_secondary,
            2.0,
        )
    };

    // 标题占满剩下的宽度、时间靠右：中间不再放 `Fill` 占位，否则两个 Fill
    // 会平分剩余空间，长标题能用的宽度只剩一半，省略号提前出现。
    let texts = column![
        row![container(title_text).width(Length::Fill), trailing,]
            .align_y(Alignment::Center)
            .width(Length::Fill),
        aqua_ui::gap(Length::Fixed(0.0), Length::Fixed(2.0)),
        body_text,
    ]
    .spacing(0.0)
    .width(Length::Fill);

    let card = row![
        icon,
        aqua_ui::gap(Length::Fixed(10.0), Length::Fixed(0.0)),
        texts
    ]
    .padding(Padding {
        top: 12.0,
        right: 14.0,
        bottom: 12.0,
        left: 12.0,
    })
    .width(Length::Fixed(metrics::NOTIFICATION_W))
    .height(Length::Fixed(metrics::NOTIFICATION_H))
    .align_y(Alignment::Start);

    let panel = container(card).style(move |_theme| {
        aqua_ui::glass::material(
            aqua,
            metrics::NOTIFICATION_RADIUS,
            aqua_theme::Elevation::Menu,
        )
    });

    // 悬停时的 × 盖在卡片右上角（叠层不参与布局，所以文字不会因为按钮出现而跳动）
    let overlay: Element<'a, Message> = container(if hovered {
        close_button(app, index)
    } else {
        aqua_ui::gap(Length::Fixed(0.0), Length::Fixed(0.0)).into()
    })
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(Alignment::End)
    .align_y(Alignment::Start)
    .padding(Padding {
        top: 6.0,
        right: 8.0,
        bottom: 0.0,
        left: 0.0,
    })
    .el();

    let body = stack![panel, overlay].el();
    let shifted = shift(body, dx);
    // 固定格子：位移只在格子里做，指针坐标系不跟着卡片跑
    let cell = container(shifted)
        .width(Length::Fixed(metrics::NOTIFICATION_W))
        .height(Length::Fixed(metrics::NOTIFICATION_H));

    mouse_area(cell)
        .on_press(Message::NotifyPress(index))
        .on_move(move |point| Message::NotifySwipe(index, point.x))
        .on_release(Message::NotifyRelease(index))
        .on_enter(Message::NotifyHover(Some(index)))
        .on_exit(Message::NotifyHover(None))
        .el()
}

/// 把卡片横向挪 `dx`：正数右移，负数左移。
///
/// 用 `Offset`（布局平移）而不是内边距：内边距会把 344 宽的卡片挤窄，
/// 文字跟着重新折行，看着像"卡片被压扁"而不是"整张滑走"（macOS 是整体平移）。
/// 平移只改子节点的 `translation`，命中区跟着卡片走，拖动仍然跟手。
fn shift<'a>(card: Element<'a, Message>, dx: f32) -> Element<'a, Message> {
    if dx == 0.0 {
        return card;
    }
    aqua_ui::Offset::new(card, dx, 0.0).el()
}

/// 右上角的关闭按钮：18px 圆底 + 8px 的 ×
fn close_button<'a>(app: &App, index: usize) -> Element<'a, Message> {
    let aqua = app.aqua;

    mouse_area(
        container(icons::icon(
            icons::Glyph::Close,
            8.0,
            aqua.palette.label_secondary,
        ))
        .width(Length::Fixed(18.0))
        .height(Length::Fixed(18.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        }),
    )
    .on_press(Message::DismissNotification(index))
    .interaction(iced::mouse::Interaction::Pointer)
    .el()
}

/// 通知堆叠区域
pub fn stack_view<'a>(app: &'a App) -> Element<'a, Message> {
    let mut cards: Vec<Element<'a, Message>> = Vec::with_capacity(app.notifications.len());

    for (index, model) in app
        .notifications
        .iter()
        .enumerate()
        // 按应用静音：命中就只进通知中心，不弹横幅。
        .filter(|(_, model)| {
            !app.settings
                .notification_muted
                .iter()
                .any(|muted| muted == &model.app_name)
        })
        .filter(|(_, model)| model.timeout_secs == 0 || model.age_secs < model.timeout_secs)
        .take(3)
    {
        cards.push(view(app, model, index));
    }

    column(cards)
        .spacing(8.0)
        .width(Length::Fixed(metrics::NOTIFICATION_W))
        .el()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 卡片的固定高度里必须真的塞得下「一行标题 + 两行正文」。
    ///
    /// 正文用 `label_clamped(…, 2.0)` 把高度裁到两行，这个上限一旦超过卡片
    /// 的可用高度，正文就会顶出圆角、盖住下面的卡片。字号、行高、内边距
    /// 任何一项被调大都会在这里先炸，而不是等出图才发现。
    #[test]
    fn the_card_fits_a_two_line_body() {
        let (_, title_line, _) = TextStyle::BodyEmphasized.spec();
        let (_, body_line, _) = TextStyle::Callout.spec();

        // 卡片行：上下各 12 的内边距（见 `card` 里的 Padding）
        let available = metrics::NOTIFICATION_H - 12.0 - 12.0;
        // 文本列：标题 + 2px 间隔 + 两行正文
        let needed = title_line + 2.0 + body_line * 2.0;

        assert!(
            needed <= available,
            "两行正文要 {needed}，卡片只剩 {available}（NOTIFICATION_H = {}）",
            metrics::NOTIFICATION_H
        );
    }

    #[test]
    fn theme_icons_are_found_in_places_and_actions_too() {
        let root = std::env::temp_dir().join("aqua-theme-icon-test");
        let _ = std::fs::remove_dir_all(&root);
        let places = root.join("TestTheme/16x16/places");
        let actions = root.join("TestTheme/16x16/actions");
        std::fs::create_dir_all(&places).unwrap();
        std::fs::create_dir_all(&actions).unwrap();
        std::fs::write(places.join("folder.png"), b"png").unwrap();
        std::fs::write(actions.join("edit-copy.png"), b"png").unwrap();

        assert_eq!(
            find_theme_icon(std::slice::from_ref(&root), "folder").as_deref(),
            Some(places.join("folder.png").as_path())
        );
        assert_eq!(
            find_theme_icon(std::slice::from_ref(&root), "edit-copy").as_deref(),
            Some(actions.join("edit-copy.png").as_path())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn icons_follow_the_app_name() {
        assert_eq!(icon_for("Signal", ""), "messages");
        assert_eq!(icon_for("Spotify", "spotify"), "music");
        assert_eq!(icon_for("org.gnome.Calendar", ""), "calendar");
        assert_eq!(icon_for("Alacritty", ""), "terminal");
        assert_eq!(icon_for("SomeApp", "some-app"), "custom");
    }

    #[test]
    fn bridge_items_become_cards() {
        let item = aqua_bridge::Notification {
            id: 7,
            app_name: "Signal".to_string(),
            summary: String::new(),
            body: "hi".to_string(),
            ..Default::default()
        };
        let model = from_bridge(&item);
        assert_eq!(model.live, Some(7));
        // 没有标题就用应用名兜底
        assert_eq!(model.title, "Signal");
        assert_eq!(model.app, None);
        assert_eq!(model.icon, "messages");
    }

    #[test]
    fn theme_icon_names_resolve_to_png_files() {
        let root =
            std::env::temp_dir().join(format!("aqua-notification-icons-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let apps = root.join("hicolor/48x48/apps");
        std::fs::create_dir_all(&apps).unwrap();
        let icon = apps.join("slack.png");
        std::fs::write(&icon, b"not-a-real-png").unwrap();

        let scalable = root.join("hicolor/scalable/apps");
        std::fs::create_dir_all(&scalable).unwrap();
        let svg = scalable.join("spotify.svg");
        std::fs::write(&svg, b"<svg/>").unwrap();

        assert_eq!(find_theme_icon(&[root.clone()], "slack"), Some(icon));
        assert_eq!(find_theme_icon(&[root.clone()], "spotify"), Some(svg));
        assert_eq!(find_theme_icon(&[root.clone()], "missing"), None);
        // 目录穿越不能拼到 root 外
        assert_eq!(find_theme_icon(&[root.clone()], "../slack"), None);

        std::fs::remove_dir_all(root).unwrap();
    }
}
