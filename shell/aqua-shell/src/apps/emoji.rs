//! 表情与符号选择器。
//!
//! 数据和 `aqua-services` 共用同一份 `emoji.json`（include_str!，编译期嵌入），
//! 避免服务层一套、外壳再抄一套。点一个表情就写系统剪贴板，随后可以 ⌘V 到
//! 任意文本控件。

use aqua_theme::TextStyle;
use aqua_ui::{IntoElement, label};
use iced::widget::{column, container, mouse_area, row, scrollable, text_input};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Message};
use crate::i18n::t;

const DATA: &str = include_str!("../../../../crates/aqua-services/assets/emoji.json");
const COLUMNS: usize = 9;
const MAX_SHOWN: usize = 324;

#[derive(Debug, Clone, serde::Deserialize)]
pub struct Entry {
    pub emoji: String,
    pub name: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    pub category: String,
}

/// 分类顺序；`all` 是伪分类。
pub const CATEGORIES: &[(&str, &str, &str)] = &[
    ("all", "全部", "All"),
    ("recents", "最近", "Recents"),
    ("favorites", "收藏", "Favourites"),
    ("people", "表情", "People"),
    ("nature", "自然", "Nature"),
    ("food", "食物", "Food"),
    ("activity", "活动", "Activity"),
    ("travel", "旅行", "Travel"),
    ("objects", "物品", "Objects"),
    ("symbols", "符号", "Symbols"),
    ("flags", "旗帜", "Flags"),
];

pub struct Model {
    pub entries: Vec<Entry>,
    pub query: String,
    pub category: usize,
    pub status: String,
    /// 最近点过的表情（新的在前）
    pub recents: Vec<String>,
    /// 收藏的表情（按收藏顺序）
    pub favorites: Vec<String>,
    /// 肤色：0 = 默认（黄色），1..5 = Fitzpatrick 1–5。
    pub tone: u8,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct Prefs {
    #[serde(default)]
    recents: Vec<String>,
    #[serde(default)]
    favorites: Vec<String>,
    #[serde(default)]
    tone: u8,
}

fn prefs_path() -> std::path::PathBuf {
    crate::config::config_dir().join("emoji-prefs.json")
}

fn load_prefs() -> Prefs {
    if cfg!(test) {
        return Prefs::default();
    }
    std::fs::read_to_string(prefs_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_prefs(model: &Model) {
    if cfg!(test) {
        return;
    }
    let prefs = Prefs {
        recents: model.recents.clone(),
        favorites: model.favorites.clone(),
        tone: model.tone,
    };
    let _ = crate::config::ensure_dir(&crate::config::config_dir());
    if let Ok(text) = serde_json::to_string_pretty(&prefs) {
        let _ = std::fs::write(prefs_path(), text);
    }
}

#[derive(Debug, Clone)]
pub enum Msg {
    QueryChanged(String),
    Category(usize),
    Pick(String),
    /// 星标切换收藏
    ToggleFavorite(String),
    /// 选肤色：0 = 默认，1..5 = Fitzpatrick。
    Tone(u8),
}

/// 支持肤色修饰符的常见单人表情（VS16 已去掉，ZWJ 组合不在此列）。
/// 静态表比引入一份 Unicode 属性库便宜；表外的表情原样输出。
const SKIN_BASES: &[&str] = &[
    "👋", "🤚", "🖐", "✋", "🖖", "👌", "🤌", "🤏", "✌", "🤞", "🤟", "🤘", "🤙", "👈", "👉", "👆",
    "🖕", "👇", "☝", "👍", "👎", "✊", "👊", "🤛", "🤜", "👏", "🙌", "👐", "🤲", "🤝", "🙏", "💪",
    "🦵", "🦶", "👂", "👃", "👶", "🧒", "👦", "👧", "🧑", "👱", "👨", "🧔", "👩", "🧓", "👴", "👵",
    "🙍", "🙎", "🙅", "🙆", "💁", "🙋", "🧏", "🙇", "🤦", "🤷", "👮", "🕵", "💂", "🥷", "👷", "🤴",
    "👸", "👳", "👲", "🧕", "🤵", "👰", "🤰", "🤱", "👼", "🎅", "🤶", "🦸", "🦹", "🧙", "🧚", "🧛",
    "🧜", "🧝", "🧞", "🧟", "💆", "💇", "🚶", "🧍", "🧎", "🏃", "💃", "🕺", "🕴", "👯", "🧖", "🧗",
    "🤺", "🏇", "⛷", "🏂", "🏌", "🏄", "🚣", "🏊", "⛹", "🏋", "🚴", "🚵", "🤸", "🤼", "🤽", "🤾",
    "🤹", "🧘", "🛀", "🛌", "👭", "👫", "👬", "💏", "💑", "👪",
];

const TONE_MODIFIERS: [char; 5] = [
    '\u{1F3FB}',
    '\u{1F3FC}',
    '\u{1F3FD}',
    '\u{1F3FE}',
    '\u{1F3FF}',
];

/// 给支持肤色的表情加上修饰符；ZWJ 家庭/职业组合与表外表情原样返回，
/// 避免把 👨‍👩‍👧 这类序列拼坏。
fn toned(emoji: &str, tone: u8) -> String {
    if tone == 0 || tone > 5 || emoji.contains('\u{200D}') {
        return emoji.to_string();
    }
    let base = emoji.trim_end_matches('\u{FE0F}');
    if !SKIN_BASES.contains(&base) {
        return emoji.to_string();
    }
    format!("{base}{}", TONE_MODIFIERS[(tone - 1) as usize])
}

impl Model {
    pub fn new() -> Self {
        let entries = serde_json::from_str::<Vec<Entry>>(DATA).unwrap_or_default();
        let prefs = load_prefs();
        Self {
            entries,
            query: String::new(),
            category: 0,
            status: t("点一个表情即复制", "Click an emoji to copy").to_string(),
            recents: prefs.recents,
            favorites: prefs.favorites,
            tone: prefs.tone.min(5),
        }
    }

    /// 按分类和查询过滤；查询匹配名称、分类和关键词。
    pub fn filtered(&self) -> Vec<&Entry> {
        let query = self.query.trim().to_lowercase();
        let category = CATEGORIES
            .get(self.category)
            .map(|(key, _, _)| *key)
            .unwrap_or("all");

        if category == "recents" || category == "favorites" {
            let wanted = if category == "recents" {
                &self.recents
            } else {
                &self.favorites
            };
            return wanted
                .iter()
                .filter_map(|emoji| {
                    self.entries
                        .iter()
                        .find(|entry| &entry.emoji == emoji)
                        .filter(|entry| {
                            query.is_empty()
                                || entry.name.to_lowercase().contains(&query)
                                || entry
                                    .keywords
                                    .iter()
                                    .any(|keyword| keyword.to_lowercase().contains(&query))
                        })
                })
                .collect();
        }

        self.entries
            .iter()
            .filter(|entry| category == "all" || entry.category == category)
            .filter(|entry| {
                query.is_empty()
                    || entry.name.to_lowercase().contains(&query)
                    || entry.category.to_lowercase().contains(&query)
                    || entry
                        .keywords
                        .iter()
                        .any(|keyword| keyword.to_lowercase().contains(&query))
            })
            .collect()
    }
}

impl Default for Model {
    fn default() -> Self {
        Self::new()
    }
}

/// 改模型；返回要写系统剪贴板的表情（由 `App` 决定走桥还是 iced）。
pub fn update(model: &mut Model, msg: Msg) -> Option<String> {
    match msg {
        Msg::QueryChanged(query) => model.query = query,
        Msg::Category(category) => model.category = category,
        Msg::Pick(emoji) => {
            let shown = toned(&emoji, model.tone);
            model.status = crate::i18n::t_fmt("已复制 {}", "Copied {}", &[shown.clone()]);
            model.recents.retain(|old| old != &emoji);
            model.recents.insert(0, emoji.clone());
            model.recents.truncate(18);
            save_prefs(model);
            return Some(shown);
        }
        Msg::ToggleFavorite(emoji) => {
            if let Some(index) = model.favorites.iter().position(|old| old == &emoji) {
                model.favorites.remove(index);
                model.status = crate::i18n::t("已取消收藏", "Removed from favourites").to_string();
            } else {
                model.favorites.push(emoji);
                model.status = crate::i18n::t("已收藏", "Added to favourites").to_string();
            }
            save_prefs(model);
        }
        Msg::Tone(tone) => {
            model.tone = tone.min(5);
            model.status = if model.tone == 0 {
                crate::i18n::t("默认肤色", "Default skin tone").to_string()
            } else {
                crate::i18n::t_fmt("肤色 {}", "Skin tone {}", &[model.tone.to_string()])
            };
            save_prefs(model);
        }
    }
    None
}

pub fn view<'a>(app: &'a App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let search = text_input(
        t("搜索表情名称或关键词", "Search name or keyword"),
        &model.query,
    )
    .id(format!("emoji-search-{id}"))
    .on_input(move |text| Message::Emoji(id, Msg::QueryChanged(text)))
    .size(12.0)
    .padding(Padding {
        top: 6.0,
        right: 9.0,
        bottom: 6.0,
        left: 9.0,
    })
    .width(Length::Fill)
    .style(move |_theme, _status| text_input::Style {
        background: aqua_ui::glass::solid(aqua.palette.fill_tertiary),
        border: iced::Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: 6.0.into(),
        },
        placeholder: aqua.palette.label_tertiary,
        value: aqua.palette.label,
        selection: aqua.palette.accent,
    });

    let tabs: Vec<Element<'a, Message>> = CATEGORIES
        .iter()
        .enumerate()
        .map(|(index, (_, zh, en))| {
            let active = index == model.category;
            let text = t(zh, en);
            mouse_area(
                container(label(
                    text,
                    TextStyle::Footnote,
                    if active {
                        aqua.palette.accent
                    } else {
                        aqua.palette.label_secondary
                    },
                ))
                .padding(Padding {
                    top: 4.0,
                    right: 8.0,
                    bottom: 4.0,
                    left: 8.0,
                })
                .style(move |_theme| container::Style {
                    background: active.then(|| aqua_ui::glass::solid(aqua.palette.fill_secondary)),
                    border: iced::Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: 6.0.into(),
                    },
                    ..container::Style::default()
                }),
            )
            .on_press(Message::Emoji(id, Msg::Category(index)))
            .el()
        })
        .collect();

    let tone_row: Vec<Element<'a, Message>> = (0..=5u8)
        .map(|tone| {
            let active = model.tone == tone;
            mouse_area(
                container(label(
                    toned("🖐", tone),
                    TextStyle::Title3,
                    aqua.palette.label,
                ))
                .padding(Padding {
                    top: 2.0,
                    right: 5.0,
                    bottom: 2.0,
                    left: 5.0,
                })
                .style(move |_theme| container::Style {
                    background: active.then(|| aqua_ui::glass::solid(aqua.palette.fill_secondary)),
                    border: iced::Border {
                        color: if active {
                            aqua.palette.accent
                        } else {
                            Color::TRANSPARENT
                        },
                        width: if active { 1.0 } else { 0.0 },
                        radius: 6.0.into(),
                    },
                    ..container::Style::default()
                }),
            )
            .on_press(Message::Emoji(id, Msg::Tone(tone)))
            .interaction(iced::mouse::Interaction::Pointer)
            .el()
        })
        .collect();

    let filtered = model.filtered();
    let count = filtered.len();
    let cells: Vec<Element<'a, Message>> = filtered
        .into_iter()
        .take(MAX_SHOWN)
        .map(|entry| {
            let emoji = entry.emoji.clone();
            let shown = toned(&entry.emoji, model.tone);
            let starred = model.favorites.contains(&entry.emoji);
            let pick = Message::Emoji(id, Msg::Pick(emoji.clone()));
            let star = Message::Emoji(id, Msg::ToggleFavorite(entry.emoji.clone()));
            let icon = mouse_area(
                container(label(shown, TextStyle::Title3, aqua.palette.label))
                    .width(Length::Fixed(38.0))
                    .height(Length::Fixed(34.0))
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .on_press(pick);
            let star = mouse_area(label(
                if starred { "★" } else { "☆" },
                TextStyle::Caption,
                if starred {
                    aqua.palette.orange
                } else {
                    aqua.palette.label_tertiary
                },
            ))
            .on_press(star)
            .interaction(iced::mouse::Interaction::Pointer);

            container(column![icon, star].spacing(0.0).align_x(Alignment::Center))
                .width(Length::Fixed(38.0))
                .height(Length::Fixed(50.0))
                .el()
        })
        .collect();

    let mut grid: Vec<Element<'a, Message>> = Vec::with_capacity(cells.len() / COLUMNS + 1);
    let mut line: Vec<Element<'a, Message>> = Vec::with_capacity(COLUMNS);
    for cell in cells {
        line.push(cell);
        if line.len() == COLUMNS {
            grid.push(row(std::mem::take(&mut line)).spacing(2.0).el());
        }
    }
    if !line.is_empty() {
        grid.push(row(line).spacing(2.0).el());
    }

    let body: Element<'a, Message> = if grid.is_empty() {
        container(label(
            t("没有匹配的表情", "No matching emoji"),
            TextStyle::Callout,
            aqua.palette.label_tertiary,
        ))
        .padding(Padding {
            top: 24.0,
            right: 0.0,
            bottom: 24.0,
            left: 0.0,
        })
        .el()
    } else {
        scrollable(column(grid).spacing(2.0))
            .height(Length::Fill)
            .el()
    };

    let hint = if count > MAX_SHOWN {
        crate::i18n::t_fmt(
            "显示前 {} 个，共 {} 个；继续输入可缩小范围",
            "Showing first {} of {}; type to narrow",
            &[MAX_SHOWN.to_string(), count.to_string()],
        )
    } else {
        crate::i18n::t_fmt("{} 个表情", "{} emoji", &[count.to_string()])
    };

    column![
        row![
            label(
                t("表情与符号", "Emoji & Symbols"),
                TextStyle::Headline,
                aqua.palette.label
            ),
            aqua_ui::gap(Length::Fill, Length::Shrink),
            label(
                model.status.as_str(),
                TextStyle::Footnote,
                aqua.palette.label_secondary
            ),
        ]
        .align_y(Alignment::Center),
        aqua_ui::gap(0.0, 8.0),
        search,
        aqua_ui::gap(0.0, 6.0),
        row(tabs).spacing(2.0).wrap(),
        aqua_ui::gap(0.0, 4.0),
        row(tone_row).spacing(1.0).wrap(),
        aqua_ui::gap(0.0, 4.0),
        label(hint, TextStyle::Footnote, aqua.palette.label_tertiary),
        aqua_ui::gap(0.0, 4.0),
        container(body).height(Length::Fill).width(Length::Fill),
    ]
    .padding(Padding {
        top: 14.0,
        right: 14.0,
        bottom: 12.0,
        left: 14.0,
    })
    .width(Length::Fill)
    .height(Length::Fill)
    .el()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_parses_and_search_matches_keywords() {
        let model = Model::new();
        assert!(model.entries.len() > 1000, "应加载完整表情表");

        let model = Model {
            query: "happy".to_string(),
            ..model
        };
        let hits = model.filtered();
        assert!(!hits.is_empty());
        assert!(hits.iter().any(|entry| entry.emoji == "😀"));
    }

    #[test]
    fn recents_and_favorites_filter_in_order() {
        let mut model = Model::new();
        update(&mut model, Msg::Pick("😀".to_string()));
        update(&mut model, Msg::Pick("🚀".to_string()));

        let recents = CATEGORIES
            .iter()
            .position(|(key, _, _)| *key == "recents")
            .unwrap();
        model.category = recents;
        let hits = model.filtered();
        assert_eq!(hits[0].emoji, "🚀", "最近点过的排最前");
        assert_eq!(hits[1].emoji, "😀");

        update(&mut model, Msg::ToggleFavorite("😀".to_string()));
        let favorites = CATEGORIES
            .iter()
            .position(|(key, _, _)| *key == "favorites")
            .unwrap();
        model.category = favorites;
        let hits = model.filtered();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].emoji, "😀");

        update(&mut model, Msg::ToggleFavorite("😀".to_string()));
        assert!(model.favorites.is_empty(), "再点一次取消收藏");
    }

    #[test]
    fn category_filter_excludes_other_categories() {
        let category = CATEGORIES
            .iter()
            .position(|(key, _, _)| *key == "food")
            .unwrap();
        let model = Model {
            category,
            ..Model::new()
        };
        let hits = model.filtered();
        assert!(!hits.is_empty());
        assert!(hits.iter().all(|entry| entry.category == "food"));
    }

    #[test]
    fn skin_tone_applies_to_modifier_bases_only() {
        assert_eq!(toned("👋", 0), "👋");
        assert_eq!(toned("👋", 1), "👋🏻");
        assert_eq!(toned("👋", 5), "👋🏿");
        // 带 VS16 的基础表情：先去掉 VS16 再接修饰符。
        assert_eq!(toned("✌️", 3), "✌🏽");
        // 不支持肤色的符号和 ZWJ 组合保持原样，不能拼坏。
        assert_eq!(toned("🚀", 2), "🚀");
        assert_eq!(toned("👨‍👩‍👧", 2), "👨‍👩‍👧");
        assert_eq!(toned("👋", 9), "👋", "越界肤色不生效");
    }

    #[test]
    fn picking_copies_the_toned_variant_but_remembers_the_base() {
        let mut model = Model::new();
        model.tone = 4;
        let copied = update(&mut model, Msg::Pick("👋".to_string()));
        assert_eq!(copied.as_deref(), Some("👋🏾"));
        assert_eq!(
            model.recents[0], "👋",
            "最近记录存基础表情，换肤色后还能重新着色"
        );

        update(&mut model, Msg::Tone(2));
        assert_eq!(model.tone, 2);
        update(&mut model, Msg::Tone(99));
        assert_eq!(model.tone, 5, "肤色上限是 5");
    }
}
