//! 菜单栏。
//!
//! 规格全部来自 Pixso `Menu Bar` 组件：
//! 高 34、左右内边距 10/20、苹果按钮 33×24 r6、应用名 13pt/600、
//! 菜单标题 13pt + 水平内边距 8、右侧图标 16×16 间距 12、时间 13pt。
//!
//! 菜单槽位是 8 个：0 苹果、1 应用名、2–7 固定六项。苹果按钮和应用名是两块，
//! 各自弹出自己的菜单（以前共用 0 号槽，没法同时有「关于本机」和「关于 Finder」）。
//!
//! # 墨色跟着壁纸走
//!
//! macOS 的菜单栏是「浮在壁纸上的一层材质」，字是黑是白不取决于深浅色外观，
//! 取决于**它后面那块壁纸**：亮壁纸配黑字，暗壁纸配白字。这里以前写死
//! `rgba(255,255,255,0.96)` + 16% 黑纱，米白壁纸下白字只剩 2.4:1 对比度。
//! 现在 [`Tone`] 从壁纸顶部条带的亮度算出来（[`assets::wallpaper_luminance`]），
//! 顺带把压暗/提亮的 alpha 也定成「刚好够读」的强度。
//!
//! # 状态区有预算
//!
//! 右侧托盘 / 输入法 / 天气这些格子可以很多，`Fill` 被压到 0 之后整行会溢出，
//! 把左边的「文件 / 编辑 / 显示」挤出屏幕。这里先按 [`CellId`] 的优先级给右侧
//! 算一个宽度预算（[`keep_ids`]），放不下的非关键格直接不画——非关键格的
//! 内容在控制中心 / 设置里都有入口，而应用菜单被挤掉就没有第二个入口了。

use aqua_theme::{TextStyle, metrics, rgba};
use aqua_ui::icons::{self, Glyph};
use aqua_ui::label;
use iced::widget::{container, mouse_area, row, stack};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Message, view_w};
use aqua_ui::IntoElement;

/// 菜单栏高度
pub const HEIGHT: f32 = metrics::MENUBAR_HEIGHT;

/// 底部那条 1px 分隔线的高度（画在栏内，不吃布局）。
const HAIRLINE: f32 = 1.0;

const INK_CROSSOVER: f32 = 0.42;

pub fn view(app: &App) -> Element<'_, Message> {
    bar(app, true)
}

/// 副屏那条菜单栏：macOS 在副屏上**只留左边的应用菜单**——苹果菜单、时钟、
/// 控制中心、Wi-Fi、Spotlight 都只出现在主屏（状态区跟着主屏走）。
pub fn view_secondary(app: &App) -> Element<'_, Message> {
    bar(app, false)
}

// ─────────────────────────────────────────────────────────────────────────────
// 配色
// ─────────────────────────────────────────────────────────────────────────────

/// 菜单栏的三套材质。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToneStyle {
    /// 默认：全透明，不铺底色，壁纸直接透出来
    Glass,
    /// 降低透明度：实底，不透视壁纸
    Flat,
    /// 高对比度：实底 + 纯黑/纯白
    Contrast,
}

/// 一条菜单栏用到的全部颜色。
///
/// 以前每个格子各写各的：图标 `rgba(255,255,255,0.96)`、悬停白 0.12、打开白 0.22、
/// 未激活工作区白 0.55、背景 16%→10% 黑。换一种壁纸就得改五处，还改不全。
#[derive(Debug, Clone, Copy)]
pub struct Tone {
    /// 主文字 / 图标
    pub ink: Color,
    /// 次级文字（未激活的工作区、置灰的图标）
    pub ink_dim: Color,
    /// 悬停蒙层
    pub hover: Color,
    /// 打开菜单 / 控制中心的蒙层
    pub press: Color,
    /// 背景渐变上端
    pub top: Color,
    /// 背景渐变下端
    pub bottom: Color,
    /// 底部 1px 分隔线
    pub hairline: Color,
    /// 键盘焦点环（由 `tone()` 从主题覆盖）
    pub focus_ring: Color,
}

impl Tone {
    /// 由壁纸亮度决定实底档的纸色；透明档不铺底、固定白字。
    ///
    /// 透明档以前是深色玻璃（黑纱 0.55 + 白字），在浅色壁纸下会压出一条
    /// 很重的黑带。现在完全不铺底色，墨色按用户要求固定纯白，壁纸原样透出来。
    ///
    /// `luminance` 只影响实底 / 高对比度档的纸色，以及透明档悬停蒙层的深浅。
    pub fn of(luminance: f32, style: ToneStyle) -> Self {
        let luminance = luminance.clamp(0.0, 1.0);
        let bright = luminance >= INK_CROSSOVER;

        let (ink, ink_dim) = match style {
            ToneStyle::Contrast => {
                if bright {
                    (rgba(0x000000, 1.0), rgba(0x000000, 0.72))
                } else {
                    (rgba(0xFFFFFF, 1.0), rgba(0xFFFFFF, 0.78))
                }
            }
            // 透明档固定白字，和壁纸亮暗无关。白字在浅色壁纸上对比度会偏低，
            // 这是明确的设计选择；悬停/按下用黑蒙层把字托起来。
            ToneStyle::Glass => (rgba(0xFFFFFF, 1.0), rgba(0xFFFFFF, 0.70)),
            ToneStyle::Flat => {
                if bright {
                    (rgba(0x000000, 0.85), rgba(0x000000, 0.45))
                } else {
                    (rgba(0xFFFFFF, 0.96), rgba(0xFFFFFF, 0.55))
                }
            }
        };

        // 悬停/按下的蒙层：透明档统一用黑蒙层，白字压上去仍然清楚。
        let (hover, press) = match style {
            ToneStyle::Glass => (rgba(0x000000, 0.18), rgba(0x000000, 0.30)),
            _ => {
                if bright {
                    (rgba(0x000000, 0.06), rgba(0x000000, 0.12))
                } else {
                    (rgba(0xFFFFFF, 0.12), rgba(0xFFFFFF, 0.22))
                }
            }
        };

        let (top, bottom) = match style {
            ToneStyle::Glass => {
                // 透明档：不铺任何底色，壁纸直接透出来。文字可读性交给
                // 上面的自适应墨色，不再用深色玻璃把壁纸压暗。
                (Color::TRANSPARENT, Color::TRANSPARENT)
            }
            // 实底档的兜底纸色。真正渲染时用的是主题里的 `palette.menubar_bg`
            // （见 [`tone`]），这里只是没有主题可问时的同色近似。
            ToneStyle::Flat => {
                let paper = if bright {
                    rgba(0xF7F7F7, 1.0)
                } else {
                    rgba(0x1E1E1E, 1.0)
                };
                (paper, paper)
            }
            ToneStyle::Contrast => {
                let paper = if bright {
                    rgba(0xFFFFFF, 1.0)
                } else {
                    rgba(0x000000, 1.0)
                };
                (paper, paper)
            }
        };

        Self {
            ink,
            ink_dim,
            hover,
            press,
            top,
            bottom,
            hairline: match style {
                // 透明档连底部分隔线也不画，否则会在壁纸上留一条横线。
                ToneStyle::Glass => Color::TRANSPARENT,
                _ if !bright => rgba(0xFFFFFF, 0.10),
                _ => rgba(0x000000, 0.12),
            },
            focus_ring: if style == ToneStyle::Glass || !bright {
                rgba(0x0A84FF, 0.65)
            } else {
                rgba(0x007AFF, 0.55)
            },
        }
    }

    /// 当前设置对应的材质档：高对比度优先，其次降低透明度。
    pub fn style(high_contrast: bool, reduce_transparency: bool) -> ToneStyle {
        if high_contrast {
            ToneStyle::Contrast
        } else if reduce_transparency {
            ToneStyle::Flat
        } else {
            ToneStyle::Glass
        }
    }
}

/// 当前这条菜单栏的配色。
///
/// 透明档不铺底色，墨色按壁纸顶部条带的亮度切：亮壁纸黑字、暗壁纸白字；
/// 实底档（降低透明度 / 高对比度）改成读主题里的 `palette.menubar_bg`——
/// 那张纸在 `with_reduced_transparency` 里等于窗口底、在 `with_high_contrast`
/// 里等于纯黑/纯白，这样菜单栏和它下面的窗口是同一种纸，接缝看不出来。
pub fn tone(app: &App) -> Tone {
    let luminance = crate::assets::wallpaper_luminance(
        app.settings.custom_wallpaper.as_deref(),
        app.settings.wallpaper_is_dark(),
    );
    let style = Tone::style(app.settings.high_contrast, app.settings.reduce_transparency);
    let mut tone = Tone::of(luminance, style);
    if style != ToneStyle::Glass {
        // 实底不能带 alpha：主题里的 `menubar_bg` 在玻璃档本来就有 alpha，
        // 万一某个主题忘了覆盖，这里也得把它压成不透明。
        let paper = Color {
            a: 1.0,
            ..app.aqua.palette.menubar_bg
        };
        tone.top = paper;
        tone.bottom = paper;
    }
    // 高对比度下主题给的是实色强调色；普通模式是半透明环。
    tone.focus_ring = app.aqua.palette.focus_ring;
    tone
}

// ─────────────────────────────────────────────────────────────────────────────
// 布局
// ─────────────────────────────────────────────────────────────────────────────

fn bar(app: &App, primary: bool) -> Element<'_, Message> {
    let tone = tone(app);

    let mut leading: Vec<Element<'_, Message>> = Vec::with_capacity(9);
    // 苹果菜单只在主屏：副屏的菜单栏从应用名开始。
    if primary {
        leading.push(apple(app, tone));
    }
    leading.push(app_name(app, tone));

    for offset in 0..crate::menu::titles_for(app).len() {
        let index = offset + 2;
        leading.push(anchor(
            index,
            primary,
            &app.menu_anchors,
            title_item(app, index, tone),
        ));
    }

    // 右侧：先按预算决定谁能留下，再按 macOS 的视觉顺序排。
    let all = trailing_ids(app, primary);
    let budget = status_budget(app, primary);
    let kept = keep_ids(app, &all, budget);

    let mut trailing: Vec<Element<'_, Message>> = Vec::with_capacity(kept.len());
    for id in &kept {
        if let Some(cell) = cell(app, *id, tone) {
            trailing.push(cell);
        }
    }

    let trailing = row(trailing)
        .spacing(metrics::STATUS_GAP)
        .align_y(Alignment::Center);

    let bar = row![
        row(leading).spacing(0.0).align_y(Alignment::Center),
        aqua_ui::gap(Length::Fill, Length::Shrink),
        trailing,
    ]
    .height(Length::Fixed(HEIGHT))
    .padding(Padding {
        top: 0.0,
        right: metrics::MENUBAR_PAD_RIGHT,
        bottom: 0.0,
        left: metrics::MENUBAR_PAD_LEFT,
    })
    .align_y(Alignment::Center);

    let fill = container(bar)
        .width(Length::Fill)
        .height(Length::Fixed(HEIGHT))
        .style(move |_theme| container::Style {
            // 全透明时不要下发一个 alpha=0 的渐变：某些渲染路径会把
            // 透明渐变当成黑色实心块，菜单栏又会变成一条黑带。直接不画。
            background: if tone.top.a > 0.0 || tone.bottom.a > 0.0 {
                Some(aqua_ui::glass::vertical(tone.top, tone.bottom))
            } else {
                None
            },
            ..container::Style::default()
        });

    // 底部 1px：贴在栏内、不吃布局，所以菜单项的垂直中线仍然对在 17px。
    // 用 `width: 0` 的边框画不出来（边框四边同宽，还会在屏幕顶端多一条线），
    // 这里单独铺一层 1px 的实色。
    let hairline = container(aqua_ui::gap(Length::Fill, Length::Fixed(HAIRLINE)))
        .width(Length::Fill)
        .height(Length::Fixed(HAIRLINE))
        .style(move |_theme| container::Style {
            background: (tone.hairline.a > 0.0)
                .then(|| aqua_ui::glass::solid(tone.hairline)),
            ..container::Style::default()
        });

    let layered = stack![
        fill,
        container(hairline)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_y(Alignment::End)
    ]
    .width(Length::Fill)
    .height(Length::Fixed(HEIGHT));

    mouse_area(layered)
        .on_move(|point| Message::MenubarPointer(point.x))
        .el()
}

/// 右侧状态区的一格。宽度与优先级都从这里查，视图和菜单定位共用一套。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CellId {
    Ime,
    Workspace,
    Weather,
    Tray(usize),
    Wifi,
    Volume,
    Bluetooth,
    Battery,
    Capture,
    Recording,
    Sharing,
    Search,
    ControlCenter,
    Clock,
}

/// 第 `id` 格在菜单栏里的实际宽度。
///
/// 必须和视图里画出来的宽度一致：`keep_ids` 用它在放不下时做取舍，`tray_x`
/// 用它倒推托盘菜单的锚点。定宽格子直接给常数，带文字的格子按 [`text_w`] 估。
pub fn cell_width(app: &App, id: CellId) -> f32 {
    match id {
        CellId::Ime => {
            // 和 `ime_cell` 画出来的字走同一个来源：以前宽度按 niri 布局算，
            // fcitx5 切到「拼」时格宽还按「US」算，右边会空一截 / 挤到下一格。
            let fallback = app.niri.layout_label().unwrap_or_default();
            let text = crate::ime::label(&fallback);
            text_w(&text, TextStyle::Body.size()) + 12.0
        }
        CellId::Workspace => {
            let count = visible_workspaces(app).len() as f32;
            if count <= 1.0 {
                0.0
            } else {
                // 每格：左右各 5 的内边距 + 一位数字；格与格之间 2。
                count * (10.0 + text_w("8", TextStyle::Caption.size())) + (count - 1.0) * 2.0
            }
        }
        CellId::Weather => app
            .bridge
            .weather
            .as_ref()
            .map(|weather| {
                text_w(&format!("{}°", weather.temp_c), TextStyle::Footnote.size()) + 6.0
            })
            .unwrap_or(0.0),
        CellId::Tray(_) => metrics::STATUS_CELL,
        CellId::Wifi => wifi_cell_width(app),
        CellId::Volume | CellId::Bluetooth | CellId::Search | CellId::ControlCenter => {
            metrics::STATUS_CELL
        }
        CellId::Battery => 58.0,
        CellId::Capture => capture_width(app),
        CellId::Recording => 72.0,
        CellId::Sharing => 70.0,
        CellId::Clock => text_w(&app.clock, TextStyle::Body.size()) + 20.0,
    }
}

fn capture_text(app: &App) -> String {
    let capture = &app.bridge.capture;
    let mut text = match (capture.camera, capture.microphone) {
        (true, true) => crate::i18n::t("摄像头 · 麦克风", "Camera · Mic").to_string(),
        (true, false) => crate::i18n::t("摄像头", "Camera").to_string(),
        _ => crate::i18n::t("麦克风", "Mic").to_string(),
    };
    if let Some(first) = capture.apps().first() {
        let short: String = first.chars().take(12).collect();
        text.push_str(" · ");
        text.push_str(&short);
    }
    text
}

fn capture_width(app: &App) -> f32 {
    metrics::STATUS_DOT + 5.0 + text_w(&capture_text(app), TextStyle::Footnote.size()) + 12.0
}

/// 右侧格子的优先级：数字小的先留下。
///
/// 控制中心、时钟、Wi-Fi、音量、搜索是「没有第二入口」的（关掉 Wi-Fi 之后
/// 只能从这几格进控制中心），所以排最前；天气、输入法、工作区在别处都有入口，
/// 屏幕窄时最先让位。
fn priority(id: CellId) -> u8 {
    match id {
        CellId::ControlCenter | CellId::Clock => 0,
        CellId::Wifi => 1,
        CellId::Volume | CellId::Search => 2,
        CellId::Battery => 3,
        CellId::Bluetooth => 4,
        CellId::Capture => 5,
        CellId::Recording => 6,
        CellId::Sharing => 7,
        CellId::Tray(index) => 20u8.saturating_add(index.min(20) as u8),
        CellId::Ime => 40,
        CellId::Workspace => 41,
        CellId::Weather => 42,
    }
}

/// 右侧状态区按视觉顺序排的格子（主屏才有状态区）。
fn trailing_ids(app: &App, primary: bool) -> Vec<CellId> {
    let mut ids = Vec::with_capacity(10);
    if !primary {
        return ids;
    }

    // 固定系统格先按用户拖出来的顺序排；托盘仍走自己的 `tray_order`。
    // 分隔点按「原本在托盘右边的格子数」算：默认顺序不变，拖过之后也不会
    // 把电池 / 采集这些格整批甩到托盘左边。
    let fixed = ordered_fixed(app, fixed_status_ids(app));
    let post = fixed
        .iter()
        .filter(|id| {
            matches!(
                id,
                CellId::Battery | CellId::Capture | CellId::Recording | CellId::Sharing
            )
        })
        .count();
    let split = fixed.len().saturating_sub(post);
    ids.extend(fixed.iter().take(split).copied());

    // 托盘：第三方应用挂上来的图标，按 macOS 的规矩排在系统状态格左边。
    // 顺序由 `settings.tray_order` 决定（⌘-拖动重排），新出现的保持原顺序。
    for index in app.tray_display_order() {
        ids.push(CellId::Tray(index));
    }

    ids.extend(fixed.iter().skip(split).copied());

    ids.push(CellId::Search);
    ids.push(CellId::ControlCenter);
    ids.push(CellId::Clock);
    ids
}

/// 可参与 ⌘-拖动重排的固定系统格（不含托盘、搜索、控制中心、时钟）。
fn fixed_status_ids(app: &App) -> Vec<CellId> {
    let mut ids = Vec::with_capacity(7);
    if app.niri.layout_label().is_some() || crate::ime::current().is_some() {
        ids.push(CellId::Ime);
    }
    if visible_workspaces(app).len() > 1 {
        ids.push(CellId::Workspace);
    }
    if app.settings.show_weather && app.bridge.weather.is_some() {
        ids.push(CellId::Weather);
    }
    if app.bridge.battery.is_some() {
        ids.push(CellId::Battery);
    }
    if app.bridge.capture.camera || app.bridge.capture.microphone {
        ids.push(CellId::Capture);
    }
    if app.bridge.record.phase != aqua_bridge::RecordPhase::Stopped {
        ids.push(CellId::Recording);
    }
    if app.niri.sharing() {
        ids.push(CellId::Sharing);
    }
    ids
}

/// 固定格的持久化 key；托盘 / 时钟这些不参与。
pub fn fixed_key(id: CellId) -> Option<&'static str> {
    match id {
        CellId::Ime => Some("ime"),
        CellId::Workspace => Some("workspace"),
        CellId::Weather => Some("weather"),
        CellId::Battery => Some("battery"),
        CellId::Capture => Some("capture"),
        CellId::Recording => Some("recording"),
        CellId::Sharing => Some("sharing"),
        _ => None,
    }
}

/// 按 `settings.status_order` 排固定格；没记过的保持默认顺序。
fn ordered_fixed(app: &App, mut ids: Vec<CellId>) -> Vec<CellId> {
    if app.settings.status_order.is_empty() {
        return ids;
    }
    ids.sort_by_key(|id| {
        fixed_key(*id)
            .and_then(|key| {
                app.settings
                    .status_order
                    .iter()
                    .position(|saved| saved == key)
            })
            .unwrap_or(usize::MAX)
    });
    ids
}

/// 当前可见的固定格 key（按实际显示顺序）。提交拖动时用它做基准。
pub fn fixed_status_keys(app: &App) -> Vec<&'static str> {
    ordered_fixed(app, fixed_status_ids(app))
        .into_iter()
        .filter_map(fixed_key)
        .collect()
}

/// 指针落在哪个固定状态格上（⌘-拖动重排用）。
pub fn status_key_at(app: &App, x: f32) -> Option<&'static str> {
    let ids = keep_ids(app, &trailing_ids(app, true), status_budget(app, true));
    let total: f32 = ids
        .iter()
        .map(|cell| cell_width(app, *cell).max(0.0))
        .sum::<f32>()
        + (ids.len().saturating_sub(1) as f32) * metrics::STATUS_GAP;
    let mut cursor = view_w() - metrics::MENUBAR_PAD_RIGHT - total;
    for id in ids {
        let width = cell_width(app, id).max(0.0);
        if x >= cursor && x < cursor + width {
            return fixed_key(id);
        }
        cursor += width + metrics::STATUS_GAP;
    }
    None
}

/// 左侧（苹果 + 应用名 + 菜单标题）占掉的宽度。
fn leading_width(app: &App, primary: bool) -> f32 {
    let mut width = 0.0;
    if primary {
        // 苹果按钮 + 它和后面那格之间的 11px。
        width += metrics::APPLE_W;
    }
    width += text_w(&crate::menu::app_name(app), TextStyle::Headline.size()) + 20.0;
    for title in crate::menu::titles_for(app) {
        width += text_w(&title, TextStyle::Body.size()) + metrics::MENU_TITLE_PAD * 2.0;
    }
    width
}

/// 右侧状态区能用的宽度：扣掉左右内边距和左边整排，再留 16px 的呼吸位。
fn status_budget(app: &App, primary: bool) -> f32 {
    let taken =
        metrics::MENUBAR_PAD_LEFT + metrics::MENUBAR_PAD_RIGHT + leading_width(app, primary);
    (view_w() - taken - 16.0).max(0.0)
}

/// 在 `budget` 里按优先级挑格子；返回的仍按**视觉顺序**。
///
/// 至少留一格（控制中心）：预算再小也要能进控制中心关 Wi-Fi，否则窄屏上
/// 用户会掉进「状态区全没了、也打不开设置」的死角。
fn keep_ids(app: &App, ids: &[CellId], budget: f32) -> Vec<CellId> {
    let mut ranked: Vec<(u8, usize)> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| (priority(*id), index))
        .collect();
    ranked.sort_by_key(|(rank, index)| (*rank, *index));

    let mut keep = vec![false; ids.len()];
    let mut used = 0.0;
    let mut count = 0usize;
    for (_, index) in ranked {
        let width = cell_width(app, ids[index]).max(0.0);
        let gap = if count == 0 { 0.0 } else { metrics::STATUS_GAP };
        if used + gap + width <= budget || count == 0 {
            used += gap + width;
            keep[index] = true;
            count += 1;
        }
    }

    ids.iter()
        .zip(keep)
        .filter_map(|(id, keep)| keep.then_some(*id))
        .collect()
}

/// 第 `id` 格在菜单栏里的左边缘（屏幕坐标）。
///
/// 状态菜单是独立表面，开的时候要在 `update` 里算位置；这里按 `keep_ids`
/// 的实际取舍倒推每一格的左边缘，再让调用方把面板居中对齐到格子上。
/// 找不到（窄屏上被挤掉）返回 `None`，调用方退到右边缘贴齐。
pub fn status_cell_x(app: &App, id: CellId) -> Option<f32> {
    let ids = keep_ids(app, &trailing_ids(app, true), status_budget(app, true));
    let total: f32 = ids
        .iter()
        .map(|cell| cell_width(app, *cell).max(0.0))
        .sum::<f32>()
        + (ids.len().saturating_sub(1) as f32) * metrics::STATUS_GAP;
    let mut x = view_w() - metrics::MENUBAR_PAD_RIGHT - total;

    for cell in ids {
        let width = cell_width(app, cell).max(0.0);
        if cell == id {
            // 面板比格子宽得多：格子中心对齐面板中心，再往右伸出去的部分
            // 由 `surfaces::scene` 统一往左收。
            return Some(x + width / 2.0 - crate::status_menu::WIDTH / 2.0);
        }
        x += width + metrics::STATUS_GAP;
    }
    None
}

/// 一格的视图。没后端/不该出现的格子返回 `None`，不会在行里占位。
fn cell<'a>(app: &'a App, id: CellId, tone: Tone) -> Option<Element<'a, Message>> {
    match id {
        CellId::Ime => ime(app, tone),
        CellId::Workspace => workspace(app, tone),
        CellId::Weather => weather(app, tone),
        CellId::Tray(index) => tray_item(app, index, tone),
        CellId::Wifi => Some(wifi(app, tone)),
        CellId::Volume => Some(volume(app, tone)),
        CellId::Bluetooth => bluetooth(app, tone),
        CellId::Battery => battery(app, tone),
        CellId::Capture => capture(app, tone),
        CellId::Recording => recording(app, tone),
        CellId::Sharing => sharing(app, tone),
        CellId::Search => Some(search(app, tone)),
        CellId::ControlCenter => Some(control_center(app, tone)),
        CellId::Clock => Some(clock(app, tone)),
    }
}

/// 菜单标题在**上一帧布局**里落到的左边缘（逻辑像素，相对菜单栏表面）。
///
/// 为什么要有它：菜单面板是独立表面，开菜单时只能在 `update` 里算位置；而 iced
/// 的 `view()` 不拿 renderer，量不了字宽。所以让每个标题在 `draw` 时把自己的
/// bounds 写回来——一帧之后 [`title_x`] 读到的就是真值，字体回退、中英混排、
/// 用户换了系统字号都不再靠估算。
///
/// 主屏和副屏各一组：副屏没有苹果槽，两边的同一序号天然差一个苹果的宽度，
/// 共用一个槽位会让菜单跑到隔壁屏的偏移上。
#[derive(Debug, Clone, Default)]
pub struct AnchorSlots(std::rc::Rc<std::cell::RefCell<Vec<[Option<f32>; 2]>>>);

impl AnchorSlots {
    fn put(&self, index: usize, primary: bool, x: f32) {
        let mut slots = self.0.borrow_mut();
        if slots.len() <= index {
            slots.resize(index + 1, [None; 2]);
        }
        slots[index][usize::from(!primary)] = Some(x);
    }

    pub(crate) fn get(&self, index: usize, primary: bool) -> Option<f32> {
        self.0
            .borrow()
            .get(index)
            .and_then(|slot| slot[usize::from(!primary)])
    }
}

/// 透明包装：画完子元素后把落到的 x 记进 [`AnchorSlots`]。
///
/// 只做透传（尺寸/布局/事件/悬停全是子元素的），唯一副作用是这次记录。
struct AnchorProbe<'a> {
    index: usize,
    primary: bool,
    slots: AnchorSlots,
    content: Element<'a, Message>,
}

fn anchor<'a>(
    index: usize,
    primary: bool,
    slots: &AnchorSlots,
    content: Element<'a, Message>,
) -> Element<'a, Message> {
    AnchorProbe {
        index,
        primary,
        slots: slots.clone(),
        content,
    }
    .el()
}

impl iced::advanced::widget::Meta for AnchorProbe<'_> {}

impl<'a> iced::advanced::Widget<Message, iced::Theme, iced::Renderer> for AnchorProbe<'a> {
    fn tag(&self) -> iced::advanced::widget::tree::Tag {
        self.content.tag()
    }

    fn state(&self) -> iced::advanced::widget::tree::State {
        self.content.state()
    }

    fn diff(&mut self, tree: &mut iced::advanced::widget::Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn size(&self) -> iced::Size<Length> {
        self.content.size()
    }

    fn layout(
        &mut self,
        tree: &mut iced::advanced::widget::Tree,
        renderer: &iced::Renderer,
        limits: &iced::advanced::layout::Limits,
    ) {
        let child = &mut tree.children[0];
        self.content.layout(child, renderer, limits);
        tree.size = child.size;
    }

    fn operate(
        &mut self,
        tree: &mut iced::advanced::widget::Tree,
        layout: iced::advanced::Layout,
        viewport: &iced::Rectangle,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        let (layout, tree) = layout.iter_mut(&mut tree.children).next().unwrap();
        self.content
            .operate(tree, layout, viewport, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut iced::advanced::widget::Tree,
        event: &iced::Event,
        layout: iced::advanced::Layout,
        cursor: iced::advanced::mouse::Cursor,
        renderer: &iced::Renderer,
        shell: &mut iced::advanced::Shell<'_, Message>,
        viewport: &iced::Rectangle,
    ) {
        let (layout, tree) = layout.iter_mut(&mut tree.children).next().unwrap();
        self.content
            .update(tree, event, layout, cursor, renderer, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &iced::advanced::widget::Tree,
        layout: iced::advanced::Layout,
        cursor: iced::advanced::mouse::Cursor,
        viewport: &iced::Rectangle,
        renderer: &iced::Renderer,
    ) -> iced::advanced::mouse::Interaction {
        let (layout, tree) = layout.iter(&tree.children).next().unwrap();
        self.content
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &iced::advanced::widget::Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &iced::advanced::renderer::Style,
        layout: iced::advanced::Layout,
        cursor: iced::advanced::mouse::Cursor,
        viewport: &iced::Rectangle,
    ) {
        self.slots.put(self.index, self.primary, layout.bounds().x);

        let (layout, tree) = layout.iter(&tree.children).next().unwrap();
        self.content
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut iced::advanced::widget::Tree,
        layout: iced::advanced::Layout,
        renderer: &iced::Renderer,
        viewport: &iced::Rectangle,
        translation: iced::Vector,
        window: iced::Size,
    ) -> Vec<iced::advanced::overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        let (layout, tree) = layout.iter_mut(&mut tree.children).next().unwrap();
        self.content
            .overlay(tree, layout, renderer, viewport, translation, window)
    }
}

/// 菜单标题的左边缘（用于把下拉菜单对齐到标题下方）。
///
/// 优先用上一帧布局量到的真值（[`AnchorSlots`]）；还没画过这一屏时退回估算。
///
/// `apple`：这块菜单栏前面有没有苹果标志那一槽——主屏有，副屏没有
/// （和 [`bar`] 的 `primary` 是同一个判断）。
pub fn title_x(app: &App, menu_index: usize, apple: bool) -> f32 {
    if let Some(x) = app.menu_anchors.get(menu_index, apple) {
        return x;
    }
    title_x_estimate(app, menu_index, apple)
}

/// 估算版：iced 不做文本测量，按字宽估（小写 0.485em、大写 0.62em、空格 0.26em）。
///
/// 只在首帧之前（或这块表面还没画过）用；中英混排时差 1–2px。
fn title_x_estimate(app: &App, menu_index: usize, apple: bool) -> f32 {
    let mut x = metrics::MENUBAR_PAD_LEFT;

    // 苹果本身（序号 0）：副屏上没有这一项，退回最左边，别让菜单跑到屏外
    if menu_index == 0 {
        return x;
    }
    if apple {
        x += metrics::APPLE_W;
    }

    let app_name = crate::menu::app_name(app);
    if menu_index == 1 {
        return x;
    }

    x += text_w(&app_name, TextStyle::Headline.size()) + 20.0;

    for (offset, title) in crate::menu::titles_for(app).iter().enumerate() {
        if offset + 2 == menu_index {
            return x;
        }
        x += text_w(title, TextStyle::Body.size()) + metrics::MENU_TITLE_PAD * 2.0;
    }

    x
}

fn text_w(text: &str, size: f32) -> f32 {
    text.chars()
        .map(|c| {
            if c.is_ascii_uppercase() {
                0.62
            } else if c == ' ' {
                0.26
            } else if c.is_ascii_punctuation() {
                0.30
            } else if c.is_ascii() {
                0.485
            } else {
                1.0
            }
        })
        .sum::<f32>()
        * size
}

/// 参与编号和排序的工作区（黄灯的 `aqua-minimized` 不算）。
fn visible_workspaces(app: &App) -> Vec<(u8, &aqua_niri::Workspace)> {
    app.niri
        .workspaces
        .iter()
        .filter(|workspace| !workspace.is_aqua_minimized())
        .take(8)
        .enumerate()
        .map(|(index, workspace)| (index as u8 + 1, workspace))
        .collect()
}

fn apple<'a>(app: &App, tone: Tone) -> Element<'a, Message> {
    let hovered = app.open_menu == Some(0);
    let focused = app.bar_focused(0);

    let cell = container(icons::icon(Glyph::Apple, 17.0, tone.ink))
        .width(Length::Fixed(metrics::APPLE_W))
        .height(Length::Fixed(metrics::APPLE_H))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_theme| container::Style {
            background: hovered.then(|| aqua_ui::glass::solid(tone.press)),
            border: iced::Border {
                color: if focused {
                    tone.focus_ring
                } else {
                    Color::TRANSPARENT
                },
                width: if focused { metrics::FOCUS_RING } else { 0.0 },
                radius: 6.0.into(),
            },
            ..container::Style::default()
        });

    mouse_area(cell)
        .on_press(Message::ToggleMenu(0))
        .on_enter(Message::HoverTitle(Some(0)))
        .on_exit(Message::HoverTitle(None))
        .el()
}

fn app_name<'a>(app: &App, tone: Tone) -> Element<'a, Message> {
    let active = app.open_menu == Some(1);
    let hovered = app.hover_title == Some(1);
    let focused = app.bar_focused(1);

    let cell = container(label(
        crate::menu::app_name(app),
        TextStyle::Headline,
        tone.ink,
    ))
    .height(Length::Fixed(metrics::APPLE_H))
    .padding(Padding {
        top: 0.0,
        right: 9.0,
        bottom: 0.0,
        left: 11.0,
    })
    .align_y(Alignment::Center)
    .style(move |_theme| container::Style {
        background: if active {
            Some(aqua_ui::glass::solid(tone.press))
        } else if hovered {
            Some(aqua_ui::glass::solid(tone.hover))
        } else {
            None
        },
        border: iced::Border {
            color: if focused {
                tone.focus_ring
            } else {
                Color::TRANSPARENT
            },
            width: if focused { metrics::FOCUS_RING } else { 0.0 },
            radius: 6.0.into(),
        },
        ..container::Style::default()
    });

    mouse_area(cell)
        .on_press(Message::ToggleMenu(1))
        .on_enter(Message::HoverTitle(Some(1)))
        .on_exit(Message::HoverTitle(None))
        .el()
}

fn title_item<'a>(app: &App, index: usize, tone: Tone) -> Element<'a, Message> {
    let open = app.open_menu == Some(index);
    let hovered = app.hover_title == Some(index);
    let focused = app.bar_focused(index);

    let title = app
        .menus
        .get(index)
        .map(|menu| menu.title.clone())
        .unwrap_or_default();

    let background = if open {
        Some(tone.press)
    } else if hovered {
        Some(tone.hover)
    } else {
        None
    };

    let style = if open {
        TextStyle::BodyEmphasized
    } else {
        TextStyle::Body
    };

    let cell = container(label(title, style, tone.ink))
        .height(Length::Fixed(metrics::APPLE_H))
        .padding(Padding {
            top: 0.0,
            right: metrics::MENU_TITLE_PAD,
            bottom: 0.0,
            left: metrics::MENU_TITLE_PAD,
        })
        .align_y(Alignment::Center)
        .style(move |_theme| container::Style {
            background: background.map(aqua_ui::glass::solid),
            border: iced::Border {
                color: if focused {
                    tone.focus_ring
                } else {
                    Color::TRANSPARENT
                },
                width: if focused { metrics::FOCUS_RING } else { 0.0 },
                radius: 6.0.into(),
            },
            ..container::Style::default()
        });

    mouse_area(cell)
        .on_press(Message::ToggleMenu(index))
        .on_enter(Message::HoverTitle(Some(index)))
        .on_exit(Message::HoverTitle(None))
        .el()
}

/// 状态格底板：固定 30×24、圆角 6，悬停/打开时给一层同色的蒙。
///
/// 格子必须**连成一片**（间距 4）而不是「图标宽 + 12 缝」——后者看起来图标挨着，
/// 实际可点区只有 20px，手指/鼠标稍微偏一点就落进缝里，表现为「点图标没反应」。
fn status_frame<'a>(
    inner: Element<'a, Message>,
    open: bool,
    hovered: bool,
    focused: bool,
    tone: Tone,
) -> Element<'a, Message> {
    status_frame_width(inner, metrics::STATUS_CELL, open, hovered, focused, tone)
}

fn status_frame_width<'a>(
    inner: Element<'a, Message>,
    width: f32,
    open: bool,
    hovered: bool,
    focused: bool,
    tone: Tone,
) -> Element<'a, Message> {
    let background = if open {
        Some(tone.press)
    } else if hovered {
        Some(tone.hover)
    } else {
        None
    };

    container(inner)
        .width(Length::Fixed(width))
        .height(Length::Fixed(metrics::APPLE_H))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_theme| container::Style {
            background: background.map(aqua_ui::glass::solid),
            border: if focused {
                iced::Border {
                    color: tone.focus_ring,
                    width: metrics::FOCUS_RING,
                    // 状态格是 6px 圆角；焦点环用 5 让描边落在格子里面。
                    radius: aqua_theme::radius::CONTROL.into(),
                }
            } else {
                iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 6.0.into(),
                }
            },
            ..container::Style::default()
        })
        .el()
}

fn status_menu_open(app: &App, panel: crate::status_menu::Panel) -> bool {
    app.status_menu
        .as_ref()
        .is_some_and(|state| state.panel == panel)
}

/// Wi-Fi：点它打开控制中心（Wi-Fi 开关就在里面）。
///
/// VPN 连接时同一格里加一把锁和 `VPN` 字样：macOS 把 VPN 放在 Wi-Fi 菜单里，
/// 这里没有下拉菜单，就用同一格的状态徽标表达，避免再占一个悬停槽位。
fn wifi<'a>(app: &App, tone: Tone) -> Element<'a, Message> {
    let hovered = app.hover_status == Some(0);
    // 服务层说关了就把笔压暗，别假装还是满格。
    let ink = if app.bridge.online && !app.bridge.network.wifi {
        tone.ink_dim
    } else {
        tone.ink
    };
    let glyph = wifi_glyph(app);
    let vpn = app.bridge.online && app.bridge.network.vpn_connected;
    let inner: Element<'a, Message> = if vpn {
        row![
            icons::icon(glyph, metrics::STATUS_ICON, ink),
            aqua_ui::gap(4.0, 0.0),
            icons::icon(Glyph::Lock, 12.0, ink),
            aqua_ui::gap(4.0, 0.0),
            label("VPN", TextStyle::Footnote, ink),
        ]
        .align_y(Alignment::Center)
        .el()
    } else {
        icons::icon(glyph, metrics::STATUS_ICON, ink)
    };
    mouse_area(status_frame_width(
        inner,
        wifi_cell_width(app),
        app.cc_open || status_menu_open(app, crate::status_menu::Panel::Wifi),
        hovered,
        app.status_focused(0),
        tone,
    ))
    .on_press(Message::StatusMenu(crate::status_menu::Panel::Wifi))
    .on_enter(Message::HoverStatus(Some(0)))
    .on_exit(Message::HoverStatus(None))
    .el()
}

fn wifi_cell_width(app: &App) -> f32 {
    if app.bridge.online && app.bridge.network.vpn_connected {
        metrics::STATUS_CELL + 32.0
    } else {
        metrics::STATUS_CELL
    }
}

/// 状态格按真实链路换图：有线 / Wi-Fi 强 / 弱 / 已开未连 / 关闭。
///
/// Windows 出图时桥是断线态，仍退回实心 Wi-Fi，和设计基线逐像素一致。
fn wifi_glyph(app: &App) -> Glyph {
    if !app.bridge.online {
        return Glyph::Wifi;
    }
    match app.bridge.network.glyph_kind() {
        aqua_bridge::LinkGlyph::Wired => Glyph::Network,
        aqua_bridge::LinkGlyph::WifiWeak => Glyph::WifiWeak,
        aqua_bridge::LinkGlyph::Off => Glyph::WifiOff,
        aqua_bridge::LinkGlyph::WifiStrong | aqua_bridge::LinkGlyph::WifiOn => Glyph::Wifi,
    }
}

/// 音量：macOS 菜单栏的喇叭。静音时压暗；点它进控制中心调滑杆。
fn volume<'a>(app: &App, tone: Tone) -> Element<'a, Message> {
    let hovered = app.hover_status == Some(1);
    let ink = if app.bridge.online && app.bridge.audio.muted {
        tone.ink_dim
    } else {
        tone.ink
    };
    mouse_area(status_frame(
        icons::icon(Glyph::Speaker, metrics::STATUS_ICON, ink),
        app.cc_open || status_menu_open(app, crate::status_menu::Panel::Sound),
        hovered,
        app.status_focused(1),
        tone,
    ))
    .on_press(Message::StatusMenu(crate::status_menu::Panel::Sound))
    .on_enter(Message::HoverStatus(Some(1)))
    .on_exit(Message::HoverStatus(None))
    .el()
}

/// 蓝牙：桥在线就常驻；关闭时图标置灰，点它仍然进控制中心。
fn bluetooth<'a>(app: &App, tone: Tone) -> Option<Element<'a, Message>> {
    if !app.bridge.online {
        return None;
    }
    let on = app.bridge.network.bluetooth;
    let hovered = app.hover_status == Some(2);
    Some(
        mouse_area(status_frame(
            icons::icon(
                Glyph::Bluetooth,
                metrics::STATUS_ICON,
                if on { tone.ink } else { tone.ink_dim },
            ),
            status_menu_open(app, crate::status_menu::Panel::Bluetooth),
            hovered,
            app.status_focused(2),
            tone,
        ))
        .on_press(Message::StatusMenu(crate::status_menu::Panel::Bluetooth))
        .on_enter(Message::HoverStatus(Some(2)))
        .on_exit(Message::HoverStatus(None))
        .el(),
    )
}

/// 电池图标按电量分五档。100% 不该和 21% 画成同一个填充。
fn battery_glyph(percent: u8) -> Glyph {
    match percent {
        0..=10 => Glyph::BatteryEmpty,
        11..=35 => Glyph::BatteryQuarter,
        36..=60 => Glyph::BatteryHalf,
        61..=85 => Glyph::BatteryThreeQuarters,
        _ => Glyph::BatteryFull,
    }
}

/// 电池：只有服务层真报了一块电池才出现（虚拟机 / 台式机上不占位，
/// 菜单栏右侧的间距就不会莫名其妙多一格）。
fn battery<'a>(app: &App, tone: Tone) -> Option<Element<'a, Message>> {
    let battery = app.bridge.battery?;
    // 充电时用强调色，低电量用红色，和 macOS 一个意思。
    let ink = if battery.charging {
        app.aqua.palette.accent
    } else if battery.percent <= 20 {
        aqua_theme::status::DANGER
    } else {
        tone.ink
    };
    let icon: Element<'a, Message> =
        icons::icon(battery_glyph(battery.percent), metrics::STATUS_ICON, ink);
    let percent = label(
        format!("{}%", battery.percent.min(100)),
        TextStyle::Footnote,
        ink,
    );
    let content = row![icon, aqua_ui::gap(3.0, 0.0), percent]
        .align_y(Alignment::Center)
        .el();
    Some(
        mouse_area(status_frame_width(
            content,
            58.0,
            status_menu_open(app, crate::status_menu::Panel::Battery),
            app.hover_status == Some(6),
            false,
            tone,
        ))
        .on_press(Message::StatusFixedPress("battery"))
        .on_enter(Message::HoverStatus(Some(6)))
        .on_exit(Message::HoverStatus(None))
        .el(),
    )
}

fn capture<'a>(app: &'a App, tone: Tone) -> Option<Element<'a, Message>> {
    let capture = &app.bridge.capture;
    if !capture.camera && !capture.microphone {
        return None;
    }

    let amber = aqua_theme::status::AMBER;
    let dot = container(aqua_ui::gap(metrics::STATUS_DOT, metrics::STATUS_DOT))
        .width(Length::Fixed(metrics::STATUS_DOT))
        .height(Length::Fixed(metrics::STATUS_DOT))
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(amber)),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: aqua_theme::radius::pill(metrics::STATUS_DOT).into(),
            },
            ..container::Style::default()
        });
    let content = row![
        dot,
        aqua_ui::gap(5.0, 0.0),
        label(capture_text(app), TextStyle::Footnote, tone.ink)
    ]
    .align_y(Alignment::Center)
    .el();

    Some(
        mouse_area(status_frame_width(
            content,
            capture_width(app),
            false,
            false,
            false,
            tone,
        ))
        .on_press(Message::StatusFixedPress("capture"))
        .el(),
    )
}

fn recording<'a>(app: &App, tone: Tone) -> Option<Element<'a, Message>> {
    use aqua_bridge::RecordPhase;

    let record = &app.bridge.record;
    if record.phase == RecordPhase::Stopped {
        return None;
    }

    let red = aqua_theme::status::DANGER;
    let dot = container(aqua_ui::gap(metrics::STATUS_DOT, metrics::STATUS_DOT))
        .width(Length::Fixed(metrics::STATUS_DOT))
        .height(Length::Fixed(metrics::STATUS_DOT))
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(red)),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: aqua_theme::radius::pill(metrics::STATUS_DOT).into(),
            },
            ..container::Style::default()
        });
    let minutes = record.duration_secs / 60;
    let seconds = record.duration_secs % 60;
    let text = if record.phase == RecordPhase::Paused {
        crate::i18n::t("已暂停", "Paused").to_string()
    } else {
        format!("{minutes}:{seconds:02}")
    };
    let content = row![
        dot,
        aqua_ui::gap(5.0, 0.0),
        label(text, TextStyle::Footnote, tone.ink)
    ]
    .align_y(Alignment::Center)
    .el();

    Some(
        mouse_area(status_frame_width(content, 72.0, false, false, false, tone))
            .on_press(Message::StatusFixedPress("recording"))
            .el(),
    )
}

/// 屏幕共享：niri 的 casts 里只要有一路活跃就显示。macOS 用紫色/蓝紫点，
/// 这里沿用共享图标 + 系统强调色；点击打开控制中心（镜像卡片在那里）。
fn sharing<'a>(app: &App, tone: Tone) -> Option<Element<'a, Message>> {
    if !app.niri.sharing() {
        return None;
    }
    let accent = app.aqua.palette.accent;
    let content = row![
        icons::icon(Glyph::Shared, metrics::STATUS_ICON, accent),
        aqua_ui::gap(4.0, 0.0),
        label(
            crate::i18n::t("共享中", "Sharing"),
            TextStyle::Footnote,
            accent
        ),
    ]
    .align_y(Alignment::Center)
    .el();

    Some(
        mouse_area(status_frame_width(
            content,
            70.0,
            app.cc_open,
            false,
            false,
            tone,
        ))
        .on_press(Message::StatusFixedPress("sharing"))
        .el(),
    )
}

fn search<'a>(app: &App, tone: Tone) -> Element<'a, Message> {
    let hovered = app.hover_status == Some(3);

    mouse_area(status_frame(
        icons::icon(Glyph::Search, metrics::STATUS_ICON, tone.ink),
        app.spotlight_open,
        hovered,
        app.status_focused(3),
        tone,
    ))
    .on_press(Message::ToggleSpotlight)
    .on_enter(Message::HoverStatus(Some(3)))
    .on_exit(Message::HoverStatus(None))
    .el()
}

fn control_center<'a>(app: &App, tone: Tone) -> Element<'a, Message> {
    let hovered = app.hover_status == Some(4);

    mouse_area(status_frame(
        icons::icon(Glyph::ControlCenter, metrics::STATUS_ICON, tone.ink),
        app.cc_open,
        hovered,
        app.status_focused(4),
        tone,
    ))
    .on_press(Message::ToggleControlCenter)
    .on_enter(Message::HoverStatus(Some(4)))
    .on_exit(Message::HoverStatus(None))
    .el()
}

/// 工作区胶囊：niri 有工作区时才出现；当前区高亮，点一下切过去。
///
/// 黄灯的 `aqua-minimized` 区不算：它不占号，`FocusWorkspace` 的 `Index`
/// 在 niri 侧也是按可见工作区数的，所以这里直接用连续的可见序号。
fn workspace<'a>(app: &'a App, tone: Tone) -> Option<Element<'a, Message>> {
    let visible = visible_workspaces(app);
    if visible.len() <= 1 {
        return None;
    }
    let cells: Vec<Element<'a, Message>> = visible
        .into_iter()
        .map(|(rank, workspace)| {
            let active = workspace.focused;
            let color = if active { tone.ink } else { tone.ink_dim };
            let label = label(format!("{rank}"), TextStyle::Caption, color);
            mouse_area(
                container(label)
                    .padding(Padding {
                        top: 2.0,
                        right: 5.0,
                        bottom: 2.0,
                        left: 5.0,
                    })
                    .style(move |_theme| container::Style {
                        background: active.then_some(iced::Background::Color(tone.press)),
                        border: iced::Border {
                            color: Color::TRANSPARENT,
                            width: 0.0,
                            radius: 4.0.into(),
                        },
                        ..container::Style::default()
                    }),
            )
            .on_press(Message::Run(crate::menu::Command::FocusWorkspace(rank)))
            .interaction(iced::mouse::Interaction::Pointer)
            .el()
        })
        .collect();
    Some(row(cells).spacing(2.0).align_y(Alignment::Center).el())
}

/// 天气：服务层拿到 wttr.in 的结果时显示温度；拿不到就整格消失。
fn weather<'a>(app: &'a App, tone: Tone) -> Option<Element<'a, Message>> {
    if !app.settings.show_weather {
        return None;
    }
    let weather = app.bridge.weather.as_ref()?;
    let hovered = app.hover_status == Some(8);
    let content = label(
        format!("{}°", weather.temp_c),
        TextStyle::Footnote,
        tone.ink,
    );
    Some(
        mouse_area(status_frame_width(
            content,
            cell_width(app, CellId::Weather),
            status_menu_open(app, crate::status_menu::Panel::Weather),
            hovered,
            false,
            tone,
        ))
        .on_press(Message::StatusFixedPress("weather"))
        .on_enter(Message::HoverStatus(Some(8)))
        .on_exit(Message::HoverStatus(None))
        .el(),
    )
}

fn ime<'a>(app: &'a App, tone: Tone) -> Option<Element<'a, Message>> {
    let fallback = app.niri.layout_label().unwrap_or_default();
    let text = crate::ime::label(&fallback);
    if text.is_empty() {
        return None;
    }
    let hovered = app.hover_status == Some(7);
    Some(
        mouse_area(status_frame_width(
            label(text, TextStyle::Body, tone.ink),
            cell_width(app, CellId::Ime),
            status_menu_open(app, crate::status_menu::Panel::Ime),
            hovered,
            false,
            tone,
        ))
        .on_press(Message::StatusFixedPress("ime"))
        .on_enter(Message::HoverStatus(Some(7)))
        .on_exit(Message::HoverStatus(None))
        .el(),
    )
}

/// 托盘图标：一个 SNI 项一格，左键激活、右键弹 dbusmenu。
///
/// 图标走服务层已经解析好的绝对路径（`/tmp/aqua_tray_icons/*.png` 或图标主题里
/// 找到的 png/svg）。路径不存在、也没有可画的图形时退回一个通用方框——
/// 宁可画个占位，也不要让用户看不出「这里有个程序挂上来了」。
fn tray_item<'a>(app: &'a App, index: usize, tone: Tone) -> Option<Element<'a, Message>> {
    let item = app.bridge.tray.get(index)?;
    let hovered = app.hover_tray == Some(index);
    // 位图和 SVG 都要认：有些 SNI 程序（输入法、网络管理器）只装 SVG
    // 图标，服务层把 `.svg` 路径原样写进 `icon_path`。只在扩展名上分支，
    // 路径不存在时仍然退回通用方框。
    let icon: Element<'a, Message> = match item.icon_path.as_deref().filter(|path| {
        let lower = path.to_lowercase();
        std::path::Path::new(path).is_file()
            && (lower.ends_with(".png")
                || lower.ends_with(".jpg")
                || lower.ends_with(".jpeg")
                || lower.ends_with(".webp")
                || lower.ends_with(".svg"))
    }) {
        Some(path) if path.to_lowercase().ends_with(".svg") => {
            iced::widget::svg::Svg::new(iced::widget::svg::Handle::from_path(path))
                .width(18.0)
                .height(18.0)
                .el()
        }
        Some(path) => iced::widget::image(crate::assets::path_handle(path))
            .width(18.0)
            .height(18.0)
            .el(),
        None => {
            aqua_ui::glyph::sym_sized(aqua_ui::glyph::Sym::GRID, 16.0, 16.0, rgba(0x000000, 0.0))
        }
    };

    Some(
        mouse_area(status_frame(icon, false, hovered, false, tone))
            .on_press(Message::TrayPressed(index))
            .on_right_press(Message::TrayContext(index))
            .on_enter(Message::HoverTray(Some(index)))
            .on_exit(Message::HoverTray(None))
            .el(),
    )
}

/// 第 `index` 个托盘图标的左边缘（屏幕坐标），用来把右键菜单对齐到它下面。
///
/// iced 没有「读某个控件的位置」的接口，所以和 [`title_x`] 一样按已知宽度
/// 从右边倒推。以前是手写一串「时钟 → 控制中心 → 搜索 → 电池 → 蓝牙 →
/// 音量 → Wi-Fi」，漏掉采集/录制/共享三格就会偏 100 多像素；现在直接走
/// [`keep_ids`] 的真实结果，加减的格子会自动跟上。
pub fn tray_x(app: &App, index: usize) -> Option<f32> {
    let all = trailing_ids(app, true);
    let kept = keep_ids(app, &all, status_budget(app, true));

    let mut right = view_w() - metrics::MENUBAR_PAD_RIGHT;
    for id in kept.iter().rev() {
        let width = cell_width(app, *id);
        let left = right - width;
        if *id == CellId::Tray(index) {
            return Some(left);
        }
        right = left - metrics::STATUS_GAP;
    }
    None
}

/// 指针落在哪个托盘图标上（返回 `bridge.tray` 的下标）。
///
/// 和 [`tray_x`] 同一套倒推：⌘-拖动重排时用它找插入目标。
pub fn tray_at(app: &App, x: f32) -> Option<usize> {
    let all = trailing_ids(app, true);
    let kept = keep_ids(app, &all, status_budget(app, true));

    let mut right = view_w() - metrics::MENUBAR_PAD_RIGHT;
    for id in kept.iter().rev() {
        let width = cell_width(app, *id);
        let left = right - width;
        if let CellId::Tray(index) = id {
            if x >= left && x < right {
                return Some(*index);
            }
        }
        right = left - metrics::STATUS_GAP;
    }
    None
}

fn clock<'a>(app: &'a App, tone: Tone) -> Element<'a, Message> {
    let open = app.nc_open;
    let hovered = app.hover_status == Some(5);

    let background = if open {
        Some(tone.press)
    } else if hovered {
        Some(tone.hover)
    } else {
        None
    };

    // 时钟格宽随文字走，但左右各给 10 的余量，避免文字贴着可点区边缘
    let cell = container(label(&app.clock, TextStyle::Body, tone.ink))
        .padding(Padding {
            top: 0.0,
            right: 10.0,
            bottom: 0.0,
            left: 10.0,
        })
        .height(Length::Fixed(metrics::APPLE_H))
        .align_y(Alignment::Center)
        .style(move |_theme| container::Style {
            background: background.map(aqua_ui::glass::solid),
            border: if app.status_focused(5) {
                iced::Border {
                    color: tone.focus_ring,
                    width: metrics::FOCUS_RING,
                    radius: aqua_theme::radius::CONTROL.into(),
                }
            } else {
                iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 6.0.into(),
                }
            },
            ..container::Style::default()
        });

    mouse_area(cell)
        .on_press(Message::ToggleNotificationCenter)
        .on_enter(Message::HoverStatus(Some(5)))
        .on_exit(Message::HoverStatus(None))
        .el()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 副屏没有苹果那一槽：整排标题都要左移一个苹果宽度。
    ///
    /// 这个值是下拉菜单的兜底落点（没有真实指针坐标时才用到），差一槽就会
    /// 让菜单对不上标题——副屏上尤其明显，因为偏移量占屏宽的比例更大。
    #[test]
    fn the_secondary_bar_has_no_apple_slot() {
        let app = App::new(false, false, false);
        let slot = metrics::APPLE_W;

        for index in 1..crate::menu::titles_for(&app).len() + 2 {
            let primary = title_x(&app, index, true);
            let secondary = title_x(&app, index, false);
            assert_eq!(
                secondary,
                primary - slot,
                "第 {index} 项在副屏上应当左移一个苹果槽"
            );
        }

        // 序号 0 是苹果自己：副屏上没这一项，落点仍在最左边（别跑到负坐标）
        assert_eq!(title_x(&app, 0, false), metrics::MENUBAR_PAD_LEFT);
    }

    #[test]
    fn a_measured_anchor_beats_the_estimate() {
        let mut app = App::new(false, false, false);
        let guessed = title_x(&app, 3, true);

        // 布局量到真值之后，菜单必须贴着它走——估算值不再参与
        app.menu_anchors.put(3, true, guessed + 6.5);
        assert_eq!(title_x(&app, 3, true), guessed + 6.5);

        // 副屏是另一组槽位：主屏量到的位置不能串过去
        let secondary = title_x(&app, 3, false);
        assert_ne!(secondary, guessed + 6.5);
        assert_eq!(secondary, title_x(&app, 3, false));

        // 没量过的序号仍然退回估算（第一帧之前不能把菜单位置算成 0）
        assert_eq!(title_x(&app, 4, true), title_x_estimate(&app, 4, true));
    }

    #[test]
    fn fixed_status_cells_follow_the_dragged_order() {
        let mut app = App::new(false, false, false);
        app.settings.status_order = vec!["battery".into(), "ime".into()];

        // 只排固定格；天气没在顺序里，保持默认位置落在最后。
        let ordered = ordered_fixed(&app, vec![CellId::Ime, CellId::Weather, CellId::Battery]);
        let keys: Vec<&str> = ordered.into_iter().filter_map(fixed_key).collect();
        assert_eq!(keys, vec!["battery", "ime", "weather"]);

        app.settings.status_order.clear();
        let ordered = ordered_fixed(&app, vec![CellId::Ime, CellId::Weather, CellId::Battery]);
        let keys: Vec<&str> = ordered.into_iter().filter_map(fixed_key).collect();
        assert_eq!(
            keys,
            vec!["ime", "weather", "battery"],
            "没拖过就保持默认顺序"
        );
    }

    #[test]
    fn battery_glyph_tracks_the_charge() {
        assert_eq!(battery_glyph(0), Glyph::BatteryEmpty);
        assert_eq!(battery_glyph(10), Glyph::BatteryEmpty);
        assert_eq!(battery_glyph(11), Glyph::BatteryQuarter);
        assert_eq!(battery_glyph(35), Glyph::BatteryQuarter);
        assert_eq!(battery_glyph(36), Glyph::BatteryHalf);
        assert_eq!(battery_glyph(60), Glyph::BatteryHalf);
        assert_eq!(battery_glyph(61), Glyph::BatteryThreeQuarters);
        assert_eq!(battery_glyph(85), Glyph::BatteryThreeQuarters);
        assert_eq!(battery_glyph(86), Glyph::BatteryFull);
        assert_eq!(battery_glyph(100), Glyph::BatteryFull);
    }

    /// Wi-Fi / 蓝牙 / 声音只在控制中心里留一套，状态区不再各占一格。
    #[test]
    fn status_area_does_not_duplicate_control_center_items() {
        let app = App::new(false, false, false);
        let ids = trailing_ids(&app, true);

        assert!(!ids.contains(&CellId::Wifi));
        assert!(!ids.contains(&CellId::Volume));
        assert!(!ids.contains(&CellId::Bluetooth));
        assert!(ids.contains(&CellId::ControlCenter), "控制中心入口必须保留");
    }

    /// 透明档不铺底色，墨色固定纯白，不再跟壁纸亮度切黑。
    #[test]
    fn glass_is_transparent_and_uses_white_ink() {
        for luminance in [0.10, 0.46, 0.90] {
            let tone = Tone::of(luminance, ToneStyle::Glass);
            assert_eq!(tone.top, Color::TRANSPARENT, "透明档不能铺底色");
            assert_eq!(tone.bottom, Color::TRANSPARENT);
            assert_eq!(tone.ink, rgba(0xFFFFFF, 1.0), "透明档固定白字");
        }
    }

    /// 实底 / 高对比度档的纸色和墨色要保证 4.5:1。
    ///
    /// 透明档按用户要求固定白字，浅色壁纸上的对比度不再由这里保证；
    /// 这条只管有实底纸色的两档。
    #[test]
    fn solid_styles_stay_readable() {
        fn linear(value: f32) -> f32 {
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        }
        fn ratio(a: f32, b: f32) -> f32 {
            let (a, b) = (linear(a), linear(b));
            let (high, low) = if a > b { (a, b) } else { (b, a) };
            (high + 0.05) / (low + 0.05)
        }

        let mut steps = 0;
        for step in 0..=100 {
            let luminance = step as f32 / 100.0;
            for style in [ToneStyle::Flat, ToneStyle::Contrast] {
                let tone = Tone::of(luminance, style);

                // 栏底：纸色按 alpha 叠在壁纸上（sRGB 空间混合，和合成器一致）
                let scrim = tone.top;
                let background = luminance * (1.0 - scrim.a) + scrim.r * scrim.a;

                // 字：墨色再按自己的 alpha 叠在栏底上
                let ink = background * (1.0 - tone.ink.a) + tone.ink.r * tone.ink.a;

                let contrast = ratio(ink, background);
                assert!(
                    contrast >= 4.5,
                    "壁纸亮度 {luminance:.2}（{style:?}）下只有 {contrast:.2}:1"
                );
                steps += 1;
            }
        }
        assert_eq!(steps, 202);
    }

    /// 透明档不能偷偷铺纱；否则又会变成深色玻璃。
    #[test]
    fn transparent_glass_has_no_scrim() {
        let tone = Tone::of(0.46, ToneStyle::Glass);
        assert_eq!(tone.top, Color::TRANSPARENT);
        assert_eq!(tone.bottom, Color::TRANSPARENT);
        assert_eq!(tone.hairline, Color::TRANSPARENT);
        assert_eq!(tone.top.a, 0.0);
    }

    /// 降低透明度 / 高对比度：实底、不透视壁纸，墨色纯黑纯白。
    #[test]
    fn flat_and_contrast_styles_are_solid() {
        let flat = Tone::of(0.46, ToneStyle::Flat);
        assert_eq!(flat.top.a, 1.0, "降低透明度必须是实底");
        assert_eq!(flat.top, flat.bottom);
        assert_eq!(flat.ink, rgba(0x000000, 0.85));

        let contrast = Tone::of(0.10, ToneStyle::Contrast);
        assert_eq!(contrast.top.a, 1.0, "高对比度必须是实底");
        assert_eq!(contrast.ink, rgba(0xFFFFFF, 1.0));
        assert_eq!(contrast.top, rgba(0x000000, 1.0));
    }

    /// 窄屏只留关键格：应用菜单（左侧）永远有位置，状态区让位。
    #[test]
    fn a_tight_bar_drops_the_optional_cells_first() {
        let app = App::new(false, false, false);
        let ids = vec![
            CellId::Weather,
            CellId::Tray(0),
            CellId::Wifi,
            CellId::Volume,
            CellId::Search,
            CellId::ControlCenter,
            CellId::Clock,
        ];

        // 够宽：一个都不丢
        let all = keep_ids(&app, &ids, 400.0);
        assert_eq!(all.len(), ids.len());

        // 只够控制中心 + 时钟 + Wi-Fi：留下的必须是这三格（没有第二入口）
        let clock = cell_width(&app, CellId::Clock);
        let core = metrics::STATUS_CELL * 2.0 + clock + metrics::STATUS_GAP * 2.0;
        let tight = keep_ids(&app, &ids, core + 2.0);
        assert!(tight.contains(&CellId::ControlCenter));
        assert!(tight.contains(&CellId::Clock));
        assert!(tight.contains(&CellId::Wifi));
        assert!(!tight.contains(&CellId::Weather), "天气最先让位");
        assert!(!tight.contains(&CellId::Tray(0)), "托盘在天气之后才让位");

        // 预算小到只放得下一格：控制中心优先（关 Wi-Fi 的入口不能丢）
        let none = keep_ids(&app, &ids, 0.0);
        assert_eq!(none.len(), 1);
        assert_eq!(none[0], CellId::ControlCenter);
    }

    /// 状态区宽度不能吃掉左边整排：预算 = 屏宽 - 左右内边距 - 左侧 - 呼吸位。
    #[test]
    fn the_status_area_never_eats_the_app_menus() {
        let app = App::new(false, false, false);
        let budget = status_budget(&app, true);
        assert!(budget > 0.0);

        let ids = trailing_ids(&app, true);
        let kept = keep_ids(&app, &ids, budget);
        let used = if kept.is_empty() {
            0.0
        } else {
            kept.iter().map(|id| cell_width(&app, *id)).sum::<f32>()
                + metrics::STATUS_GAP * (kept.len() as f32 - 1.0)
        };
        assert!(used <= budget + 0.5, "保留的格子 {used} 超过预算 {budget}");
        assert!(leading_width(&app, true) > 0.0);
    }
}
