//! 内置应用：窗口里真正跑的「程序」。
//!
//! 一个窗口 = 一个应用实例。`window::Model` 只留窗口几何（位置、尺寸、
//! 最大化/最小化），内容全在 [`Content`] 里；标题栏、工具栏、侧栏也都由
//! 各应用自己决定（macOS 的 Finder / 系统设置 / 备忘录本来就不是一种窗口）。
//!
//! 这一层同时是「打开某种文件该进哪个应用」的唯一入口（`open_path`），
//! Finder 双击、Spotlight 选文件、编辑器打开都走它，避免三处各猜一遍后缀。

pub mod calculator;
pub mod calendar;
pub mod editor;
pub mod emoji;
pub mod finder;
pub mod notes;
/// 文件权限 / 属主（Finder「显示简介」用）。纯逻辑，Windows 上单测照跑。
pub mod perm;
pub mod photos;
pub mod preview;
pub mod screenshot;
pub mod settings;
pub mod sheet;
pub mod shelf;

use aqua_theme::TextStyle;
use aqua_ui::glyph::{self, Sym};
use aqua_ui::{IntoElement, label};
use iced::widget::{column, container, image, mouse_area, row};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Message};
use crate::assets;
use crate::config;

/// 应用种类（决定窗口内容与「关于」菜单里的名字）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Finder,
    Settings,
    Editor,
    Preview,
    Screenshot,
    Photos,
    Calculator,
    Calendar,
    Notes,
    Emoji,
    Shelf,
    About,
    Help,
    Generic(&'static str),
}

impl Kind {
    pub fn from_dock(key: &'static str) -> Self {
        match key {
            "finder" | "folder" | "trash" => Self::Finder,
            "settings" => Self::Settings,
            "photos" => Self::Photos,
            "calendar" => Self::Calendar,
            "notes" => Self::Notes,
            "emoji" => Self::Emoji,
            "shelf" => Self::Shelf,
            "editor" => Self::Editor,
            "preview" => Self::Preview,
            "screenshot" => Self::Screenshot,
            "calculator" => Self::Calculator,
            "about" => Self::About,
            "help" => Self::Help,
            _ => Self::Generic(key),
        }
    }

    /// 「关于 Finder」里的名字
    pub fn name(self) -> String {
        use crate::i18n::t;

        match self {
            Self::Finder => t("访达", "Finder").to_string(),
            Self::Settings => t("系统设置", "System Settings").to_string(),
            Self::Editor => t("文本编辑", "TextEdit").to_string(),
            Self::Preview => t("预览", "Preview").to_string(),
            Self::Screenshot => t("截图", "Screenshot").to_string(),
            Self::Photos => t("照片", "Photos").to_string(),
            Self::Calculator => t("计算器", "Calculator").to_string(),
            Self::Calendar => t("日历", "Calendar").to_string(),
            Self::Notes => t("备忘录", "Notes").to_string(),
            Self::Emoji => t("表情与符号", "Emoji & Symbols").to_string(),
            Self::Shelf => t("暂存架", "Shelf").to_string(),
            Self::About => t("关于本机", "About This Mac").to_string(),
            Self::Help => t("帮助", "Help").to_string(),
            Self::Generic(key) => crate::dock::name_of(key)
                .unwrap_or(t("应用", "App"))
                .to_string(),
        }
    }

    pub fn app_key(self) -> &'static str {
        match self {
            Self::Finder => "finder",
            Self::Settings => "settings",
            Self::Editor => "editor",
            Self::Preview => "preview",
            Self::Screenshot => "screenshot",
            Self::Photos => "photos",
            Self::Calculator => "calculator",
            Self::Calendar => "calendar",
            Self::Notes => "notes",
            Self::Emoji => "emoji",
            Self::Shelf => "shelf",
            Self::About => "about",
            Self::Help => "help",
            Self::Generic(key) => key,
        }
    }

    /// 有没有「侧栏 + 红绿灯在侧栏顶部」这套 Finder 式结构
    pub fn has_sidebar(self) -> bool {
        matches!(self, Self::Finder | Self::Settings | Self::Notes)
    }

    pub fn default_size(self) -> (f32, f32) {
        match self {
            Self::Finder => finder::default_size(),
            Self::Settings => (760.0, 540.0),
            Self::Editor => (640.0, 520.0),
            Self::Preview => (720.0, 560.0),
            Self::Screenshot => screenshot::default_size(),
            Self::Photos => (760.0, 560.0),
            Self::Calculator => calculator::default_size(),
            // 月历 + 右侧日程栏并排：日程要留得下，不能再按只有月网格的高度给。
            Self::Calendar => (720.0, 540.0),
            Self::Notes => (720.0, 500.0),
            Self::Emoji => (600.0, 520.0),
            Self::Shelf => shelf::default_size(),
            Self::About => (420.0, 300.0),
            Self::Help => (620.0, 480.0),
            // 没有专有实现的 key 只可能落到占位页，给一个不会越界的默认窗口。
            Self::Generic(_) => (700.0, 500.0),
        }
    }
}

/// 窗口内容
pub enum Content {
    Finder(finder::Model),
    Settings(settings::Model),
    Editor(editor::Model),
    Preview(preview::Model),
    Screenshot(screenshot::Model),
    Photos(photos::Model),
    Calculator(calculator::Model),
    Calendar(calendar::Model),
    Notes(notes::Model),
    Emoji(emoji::Model),
    Shelf(shelf::Model),
    Static(Kind),
}

impl Content {
    pub fn new(kind: Kind) -> Self {
        match kind {
            Kind::Finder => {
                let path = config::home().unwrap_or_else(|| std::env::temp_dir());
                Self::Finder(finder::Model::new(path))
            }
            Kind::Settings => Self::Settings(settings::Model::new()),
            Kind::Editor => Self::Editor(editor::Model::new()),
            Kind::Preview => Self::Preview(preview::Model::empty()),
            Kind::Screenshot => Self::Screenshot(screenshot::Model::empty()),
            Kind::Photos => Self::Photos(photos::Model::new()),
            Kind::Calculator => Self::Calculator(calculator::Model::new()),
            Kind::Calendar => Self::Calendar(calendar::Model::new()),
            Kind::Notes => Self::Notes(notes::Model::new()),
            Kind::Emoji => Self::Emoji(emoji::Model::new()),
            Kind::Shelf => Self::Shelf(shelf::Model::new()),
            // 花名册之外的应用不再有专有实现：保留占位页，至少能看见
            // 「这个应用还没有接入本构建」，而不是凭空造一个壳。
            other => Self::Static(other),
        }
    }

    pub fn kind(&self) -> Kind {
        match self {
            Self::Finder(_) => Kind::Finder,
            Self::Settings(_) => Kind::Settings,
            Self::Editor(_) => Kind::Editor,
            Self::Preview(_) => Kind::Preview,
            Self::Screenshot(_) => Kind::Screenshot,
            Self::Photos(_) => Kind::Photos,
            Self::Calculator(_) => Kind::Calculator,
            Self::Calendar(_) => Kind::Calendar,
            Self::Notes(_) => Kind::Notes,
            Self::Emoji(_) => Kind::Emoji,
            Self::Shelf(_) => Kind::Shelf,
            Self::Static(kind) => *kind,
        }
    }

    pub fn title(&self) -> String {
        match self {
            Self::Finder(model) => model.title(),
            Self::Editor(model) => model.title(),
            Self::Preview(model) => model.title(),
            Self::Screenshot(model) => model.title(),
            Self::Photos(model) => model.title(),
            Self::Notes(_) => crate::i18n::t("备忘录", "Notes").to_string(),
            Self::Emoji(_) => crate::i18n::t("表情与符号", "Emoji & Symbols").to_string(),
            Self::Shelf(model) => model.title(),
            Self::Settings(_) => crate::i18n::t("系统设置", "System Settings").to_string(),
            Self::Calculator(_) => crate::i18n::t("计算器", "Calculator").to_string(),
            Self::Calendar(model) => model.title(),
            Self::Static(kind) => kind.name(),
        }
    }

    pub fn finder(&self) -> Option<&finder::Model> {
        match self {
            Self::Finder(model) => Some(model),
            _ => None,
        }
    }

    pub fn preview(&self) -> Option<&preview::Model> {
        match self {
            Self::Preview(model) => Some(model),
            _ => None,
        }
    }

    pub fn notes_mut(&mut self) -> Option<&mut notes::Model> {
        match self {
            Self::Notes(model) => Some(model),
            _ => None,
        }
    }

    /// 只读的便签模型：外壳判「缩略图回来以后哪几扇窗要重画」用。
    pub fn notes(&self) -> Option<&notes::Model> {
        match self {
            Self::Notes(model) => Some(model),
            _ => None,
        }
    }

    pub fn calendar(&self) -> Option<&calendar::Model> {        match self {
            Self::Calendar(model) => Some(model),
            _ => None,
        }
    }

    pub fn calendar_mut(&mut self) -> Option<&mut calendar::Model> {
        match self {
            Self::Calendar(model) => Some(model),
            _ => None,
        }
    }

    pub fn finder_mut(&mut self) -> Option<&mut finder::Model> {
        match self {
            Self::Finder(model) => Some(model),
            _ => None,
        }
    }

    pub fn editor_mut(&mut self) -> Option<&mut editor::Model> {
        match self {
            Self::Editor(model) => Some(model),
            _ => None,
        }
    }

    pub fn editor(&self) -> Option<&editor::Model> {
        match self {
            Self::Editor(model) => Some(model),
            _ => None,
        }
    }

    /// 这扇窗是不是暂存架（跨应用拖入的落点判断）。
    pub fn is_shelf(&self) -> bool {
        matches!(self, Self::Shelf(_))
    }

    pub fn photos_mut(&mut self) -> Option<&mut photos::Model> {
        match self {
            Self::Photos(model) => Some(model),
            _ => None,
        }
    }

    /// 只读的照片模型：外壳判「这张缩略图回来后哪几扇窗要重画」用。
    pub fn photos(&self) -> Option<&photos::Model> {
        match self {
            Self::Photos(model) => Some(model),
            _ => None,
        }
    }

    /// 这扇窗的幻灯片这一秒要不要翻页（`None` = 不是照片窗）。
    ///
    /// 只有「该翻页」时才算脏：静止的幻灯片不该每秒重画一整扇窗。
    pub fn photos_due(&self, dt: f32) -> Option<bool> {
        match self {
            Self::Photos(model) => Some(model.slideshow_due(dt)),
            _ => None,
        }
    }

    pub fn screenshot_mut(&mut self) -> Option<&mut screenshot::Model> {
        match self {
            Self::Screenshot(model) => Some(model),
            _ => None,
        }
    }

    pub fn preview_mut(&mut self) -> Option<&mut preview::Model> {
        match self {
            Self::Preview(model) => Some(model),
            _ => None,
        }
    }

    /// 侧栏宽度：访达可拖，其它应用沿用统一值。
    pub fn sidebar_width(&self) -> Option<f32> {
        match self {
            Self::Finder(model) => Some(model.sidebar_w),
            _ => None,
        }
    }

    /// 设置窗口的模型：苹果菜单「软件更新…」要直接把它切到指定页。
    pub fn settings_mut(&mut self) -> Option<&mut settings::Model> {
        match self {
            Self::Settings(model) => Some(model),
            _ => None,
        }
    }

    pub fn settings(&self) -> Option<&settings::Model> {
        match self {
            Self::Settings(model) => Some(model),
            _ => None,
        }
    }
}

/// 这个应用窗口的侧栏（返回 `None` 就是没有侧栏的普通窗口）
pub fn sidebar<'a>(app: &'a App, content: &'a Content, id: u64) -> Option<Element<'a, Message>> {
    match content {
        Content::Finder(model) => Some(finder::sidebar(app, model, id)),
        Content::Settings(model) => Some(settings::sidebar(app, model, id)),
        Content::Notes(model) => Some(notes::sidebar(app, model, id)),
        _ => None,
    }
}

/// 标题栏右侧的工具栏（搜索框、保存按钮之类）
pub fn toolbar<'a>(app: &'a App, content: &'a Content, id: u64) -> Option<Element<'a, Message>> {
    match content {
        Content::Finder(model) => Some(finder::toolbar(app, model, id)),
        Content::Editor(model) => Some(editor::toolbar(app, model, id)),
        Content::Preview(model) => Some(preview::toolbar(app, model, id)),
        Content::Screenshot(model) => Some(screenshot::toolbar(app, model, id)),
        Content::Notes(model) => Some(notes::toolbar(app, model, id)),
        _ => None,
    }
}

/// 正文
pub fn view<'a>(app: &'a App, content: &'a Content, id: u64) -> Element<'a, Message> {
    match content {
        Content::Finder(model) => finder::view(app, model, id),
        Content::Settings(model) => settings::view(app, model, id),
        Content::Editor(model) => editor::view(app, model, id),
        Content::Preview(model) => preview::view(app, model, id),
        Content::Screenshot(model) => screenshot::view(app, model, id),
        Content::Photos(model) => photos::view(app, model, id),
        Content::Calculator(model) => calculator::view(app, model, id),
        Content::Calendar(model) => calendar::view(app, model, id),
        Content::Notes(model) => notes::view(app, model, id),
        Content::Emoji(model) => emoji::view(app, model, id),
        Content::Shelf(model) => shelf::view(app, model, id),
        Content::Static(Kind::About) => about(app),
        Content::Static(Kind::Help) => help(app),
        Content::Static(kind) => placeholder(app, *kind, id),
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 固定内容的窗口
// ─────────────────────────────────────────────────────────────────────────────

fn about<'a>(app: &'a App) -> Element<'a, Message> {
    let aqua = app.aqua;
    let subject = app.about_subject.as_str();
    let is_product = subject == config::PRODUCT;
    let version = if is_product {
        crate::i18n::t_fmt("版本 {}", "Version {}", &[config::VERSION.to_string()])
    } else {
        crate::i18n::t(
            "内置应用 · 随 Aqua DE 提供",
            "Built-in app · Ships with Aqua DE",
        )
        .to_string()
    };
    let footer = if is_product {
        crate::i18n::t(
            "本机文件、设置与便签都保存在上面这个目录里。",
            "Local files, settings and notes all live in the folder above.",
        )
    } else {
        crate::i18n::t(
            "该应用与系统共用同一份 Aqua DE 设置和外壳。",
            "This app shares the same Aqua DE settings and shell as the system.",
        )
    };

    let logo = container(
        image(assets::dock_handle("custom"))
            .width(Length::Fixed(72.0))
            .height(Length::Fixed(72.0)),
    )
    .width(Length::Fill)
    .align_x(Alignment::Center)
    .el();

    column![
        aqua_ui::gap(0.0, 22.0),
        logo,
        aqua_ui::gap(0.0, 12.0),
        container(label(subject, TextStyle::Title2, aqua.palette.label))
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .el(),
        container(label(
            version,
            TextStyle::Footnote,
            aqua.palette.label_secondary
        ))
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .el(),
        aqua_ui::gap(0.0, 18.0),
        centered_row(
            app,
            crate::i18n::t("系统", "System"),
            format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        ),
        centered_row(
            app,
            crate::i18n::t("外壳", "Shell"),
            "Aqua Shell (iced 0.15)".to_string(),
        ),
        centered_row(
            app,
            crate::i18n::t("配置", "Config"),
            config::config_dir().display().to_string(),
        ),
        aqua_ui::gap(Length::Fill, Length::Shrink),
        container(label(
            footer,
            TextStyle::Caption,
            aqua.palette.label_tertiary,
        ))
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .padding(Padding {
            top: 0.0,
            right: 16.0,
            bottom: 14.0,
            left: 16.0,
        })
        .el(),
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .el()
}

fn centered_row<'a>(app: &'a App, key: &'a str, value: String) -> Element<'a, Message> {
    let aqua = app.aqua;
    container(
        row![
            container(label(
                key,
                TextStyle::Footnote,
                aqua.palette.label_secondary
            ))
            .width(Length::Fixed(56.0)),
            label(value, TextStyle::Footnote, aqua.palette.label),
        ]
        .spacing(6.0),
    )
    .width(Length::Fill)
    .align_x(Alignment::Center)
    .padding(Padding {
        top: 2.0,
        right: 24.0,
        bottom: 2.0,
        left: 24.0,
    })
    .el()
}

fn help<'a>(app: &'a App) -> Element<'a, Message> {
    let aqua = app.aqua;

    let shortcuts: &[(&str, &str, &str)] = &[
        ("⌘N", "新建窗口 / 新建文稿", "New window / new document"),
        ("⇧⌘N", "Finder：新建文件夹", "Finder: new folder"),
        ("⌘O", "打开文件", "Open a file"),
        (
            "⌘C / ⌘X / ⌘V",
            "拷贝 / 剪切 / 粘贴（Finder 与文本）",
            "Copy / cut / paste (Finder and text)",
        ),
        ("⌘D", "Finder：制作副本", "Finder: duplicate"),
        ("⌘S", "保存", "Save"),
        ("⌘⇧S", "另存为", "Save As"),
        ("⌘W", "关闭窗口", "Close window"),
        ("⌘M", "最小化", "Minimise"),
        ("⌘Q", "退出应用", "Quit app"),
        ("⌘,", "系统设置", "System Settings"),
        ("⌘Space", "Spotlight 搜索", "Spotlight search"),
        (
            "⌘↑",
            "Finder：上一层文件夹",
            "Finder: go to enclosing folder",
        ),
        ("⌘[ / ⌘]", "Finder：后退 / 前进", "Finder: back / forward"),
        ("⌘I", "Finder：显示简介", "Finder: Get Info"),
        (
            "⌘⌫",
            "Finder：移到废纸篓（在废纸篓里是放回原处）",
            "Finder: move to Trash (or Put Back inside the Trash)",
        ),
        ("⇧⌘⌫", "Finder：清倒废纸篓", "Finder: empty the Trash"),
        ("⇧⌘.", "Finder：显示隐藏文件", "Finder: show hidden files"),
        ("Esc", "关闭菜单 / 面板", "Close menus / panels"),
    ];

    let mut rows: Vec<Element<'a, Message>> = Vec::with_capacity(shortcuts.len() + 4);
    rows.push(
        container(label(
            crate::i18n::t("键盘快捷键", "Keyboard Shortcuts"),
            TextStyle::Title3,
            aqua.palette.label,
        ))
        .padding(Padding {
            top: 0.0,
            right: 0.0,
            bottom: 8.0,
            left: 0.0,
        })
        .el(),
    );

    for (keys, zh, en) in shortcuts {
        rows.push(
            row![
                container(label(*keys, TextStyle::Body, aqua.palette.label))
                    .width(Length::Fixed(96.0)),
                label(
                    crate::i18n::t(zh, en),
                    TextStyle::Body,
                    aqua.palette.label_secondary
                ),
            ]
            .padding(Padding {
                top: 4.0,
                right: 0.0,
                bottom: 4.0,
                left: 0.0,
            })
            .el(),
        );
    }

    rows.push(aqua_ui::gap(0.0, 14.0));
    rows.push(label(
        crate::i18n::t(
            "提示：Finder 里双击文本文件会交给「文本编辑」，双击图片会交给「预览」。\n删除的文件先放进「废纸篓」，在废纸篓里再点「清倒废纸篓」才真正删除。",
            "Tip: in Finder, double-click a text file to open it in TextEdit and an image to open it in Preview.\nDeleted files go to the Trash first; open the Trash and choose Empty Trash to remove them for good.",
        ),
        TextStyle::Footnote,
        aqua.palette.label_secondary,
    ));

    container(column(rows).spacing(2.0))
        .padding(24.0)
        .width(Length::Fill)
        .height(Length::Fill)
        .el()
}

fn placeholder<'a>(app: &'a App, kind: Kind, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let key = kind.app_key();
    let icon: Element<'a, Message> = if assets::dock_icon(key).is_empty() {
        glyph::sym_sized(Sym::GRID, 44.0, 60.0, aqua.palette.label_tertiary)
    } else {
        image(assets::dock_handle(key))
            .width(Length::Fixed(76.0))
            .height(Length::Fixed(76.0))
            .el()
    };

    let body = column![
        aqua_ui::gap(0.0, 40.0),
        container(icon)
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .el(),
        aqua_ui::gap(0.0, 16.0),
        container(label(kind.name(), TextStyle::Title2, aqua.palette.label))
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .el(),
        aqua_ui::gap(0.0, 6.0),
        container(label(
            crate::i18n::t(
                "这个应用还没有接入本构建。Finder、系统设置、文本编辑、预览、计算器、备忘录、日历与照片已经可用。",
                "This app isn't wired into this build yet. Finder, Settings, TextEdit, Preview, Calculator, Notes, Calendar and Photos are available.",
            ),
            TextStyle::Body,
            aqua.palette.label_secondary,
        ))
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .el(),
        aqua_ui::gap(0.0, 20.0),
        container(
            mouse_area(
                container(label(
                    crate::i18n::t("关闭窗口", "Close Window"),
                    TextStyle::Body,
                    aqua.palette.label,
                ))
                    .padding(Padding {
                        top: 6.0,
                        right: 16.0,
                        bottom: 6.0,
                        left: 16.0,
                    })
                    .style(move |_theme| container::Style {
                        background: Some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
                        border: iced::Border {
                            color: Color::TRANSPARENT,
                            width: 0.0,
                            radius: 6.0.into(),
                        },
                        ..container::Style::default()
                    }),
            )
            .on_press(Message::WindowAction(id, crate::window::Action::Close))
            .el(),
        )
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .el(),
    ];

    container(body)
        .width(Length::Fill)
        .height(Length::Fill)
        .el()
}

// ─────────────────────────────────────────────────────────────────────────────
// 打开文件 / 应用
// ─────────────────────────────────────────────────────────────────────────────

/// 双击文件、Spotlight 选文件、编辑器「打开」都从这里分派。
///
/// 返回 `true` 表示这次打开会自己开一个新窗口（调用方不用再动当前窗口）。
pub fn open_path(app: &mut App, path: std::path::PathBuf) -> bool {
    // 只留一条分派链：关联表在 `finder::open_with`，真正的打开动作在
    // `App::open_path`（内置应用 / ElyOffice / xdg-open 都在那里收口）。
    app.open_path(path);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dock 上除「终端」（真实 foot 窗口）和启动台 / 文件夹 / 废纸篓外，
    /// 每个应用都必须有真正的 `Content`，不能落回占位页。
    /// 这是「没有假应用」的最低回归线。
    #[test]
    fn every_dock_app_has_real_content() {
        for key in ["finder", "photos", "calendar", "notes", "settings"] {
            let content = Content::new(Kind::from_dock(key));
            assert!(
                !matches!(content, Content::Static(_)),
                "Dock 应用 {key} 仍然是占位页"
            );
        }
    }

    #[test]
    fn dock_app_titles_follow_the_language() {
        // 默认语言是简体中文：内置应用名走 `Kind::name()`，也就是这里的这串。
        crate::i18n::set_lang(crate::i18n::Lang::Zh);

        let titles = [
            ("photos", "照片"),
            ("notes", "备忘录"),
            ("settings", "系统设置"),
        ];
        for (key, expected) in titles {
            let content = Content::new(Kind::from_dock(key));
            assert_eq!(content.title(), expected, "{key} 的窗口标题不对");
        }

        // 英文界面下 Dock 清单里的名字必须是英文（窗口标题由各应用自己定，
        // 比如照片/日历会显示内容名，这里只验应用清单这一层）。
        crate::i18n::set_lang(crate::i18n::Lang::En);
        assert_eq!(crate::dock::name_of("photos"), Some("Photos"));
        crate::i18n::set_lang(crate::i18n::Lang::Zh);
    }

    /// 用户点名删掉的 17 个应用，不能再从 Dock 清单里冒出来。
    #[test]
    fn removed_apps_are_not_in_the_dock() {
        let keys: Vec<&str> = crate::dock::items().iter().map(|item| item.key).collect();
        for key in [
            "safari",
            "messages",
            "mail",
            "maps",
            "facetime",
            "phone",
            "contacts",
            "appletv",
            "music",
            "keynote",
            "pages",
            "numbers",
            "appstore",
            "games",
            "iphonemirroring",
            "siri",
            "custom",
            // 系统安装器已经整个删掉：向导负责账户，状态盘负责持久化，
            // 这条回归线防止它再从 Dock / Kind 里冒出来。
            "installer",
        ] {
            assert!(!keys.contains(&key), "{key} 已经删除，不能再出现在 Dock");
        }
    }
}
