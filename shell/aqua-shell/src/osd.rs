//! 音量 / 亮度 OSD（屏幕提示）。
//!
//! macOS 调音量、亮度时在屏幕下方浮一块小玻璃条，1 秒多自动消失。这里只
//! 做这一件事：`App` 收到滑杆/媒体键/桥回读的变化时塞一个 [`State`]，桌面
//! 合成层把它画在 Dock 上方；`Tick` 负责到点收掉。
//!
//! 不做动画：OSD 的生命周期只有 1.4s，为它单开一条 60fps 订阅不划算；
//! 出现/消失各一帧，和系统音量条一样是「跳出来」的。

use std::time::{Duration, Instant};

use aqua_theme::TextStyle;
use aqua_ui::glyph::{self, Sym};
use aqua_ui::{IntoElement, label};
use iced::widget::{column, container, row};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Message};
use crate::i18n::t;

/// 面板宽度（和 Dock 的玻璃条比例接近，但不跟着 Dock 缩放）
pub const WIDTH: f32 = 236.0;
/// 面板高度：标题行 18 + 间距 9 + 进度条 6 + 上下内边距 24，多留 1px 余量
pub const HEIGHT: f32 = 58.0;
/// 自动消失时间
pub const VISIBLE: Duration = Duration::from_millis(1400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Volume,
    Brightness,
    Media,
}

/// 当前该显示的 OSD。
#[derive(Debug, Clone)]
pub struct State {
    pub kind: Kind,
    /// 0..1
    pub value: f32,
    pub muted: bool,
    /// 媒体 OSD 的曲名 / 艺术家（音量、亮度为空）
    pub title: String,
    pub subtitle: String,
    pub playing: bool,
    pub shown_at: Instant,
}

impl State {
    pub fn volume(value: f32, muted: bool) -> Self {
        Self {
            kind: Kind::Volume,
            value: value.clamp(0.0, 1.0),
            muted,
            title: String::new(),
            subtitle: String::new(),
            playing: false,
            shown_at: Instant::now(),
        }
    }

    pub fn brightness(value: f32) -> Self {
        Self {
            kind: Kind::Brightness,
            value: value.clamp(0.0, 1.0),
            muted: false,
            title: String::new(),
            subtitle: String::new(),
            playing: false,
            shown_at: Instant::now(),
        }
    }

    /// 媒体键反馈。`title` 为空表示桥还没拿到曲目，只显示「媒体」。
    pub fn media(title: impl Into<String>, subtitle: impl Into<String>, playing: bool) -> Self {
        Self {
            kind: Kind::Media,
            value: 0.0,
            muted: false,
            title: title.into(),
            subtitle: subtitle.into(),
            playing,
            shown_at: Instant::now(),
        }
    }

    /// 静音时仍然显示音量条，只是数字换成「静音」。
    pub fn muted(value: f32) -> Self {
        Self::volume(value, true)
    }

    pub fn expired(&self) -> bool {
        self.shown_at.elapsed() >= VISIBLE
    }

    pub fn percent(&self) -> u32 {
        (self.value.clamp(0.0, 1.0) * 100.0).round() as u32
    }
}

/// ISO 里没有声卡时 `/init` 会导出这个变量：滑杆只记会话值，OSD 要如实说明，
/// 不能让人以为「调了但没声音」是程序坏了。
fn virtual_audio() -> bool {
    std::env::var("AQUA_VIRTUAL_AUDIO").is_ok_and(|value| value == "1")
}

/// 有没有可控背光。台式机 / VMware 没有 `/sys/class/backlight`——这种机器上
/// 亮度改由一层黑纱模拟（见 `dim.rs`），所以 OSD 不能再写「不支持」。
fn software_dim() -> bool {
    !crate::dim::backlight_present()
}

/// 曲名可能很长，OSD 只占 236px；按字符截断并补省略号。
fn shorten(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn panel<'a>(body: iced::widget::Column<Element<'a, Message>>) -> Element<'a, Message> {
    container(body)
        .width(Length::Fixed(WIDTH))
        .padding(Padding {
            top: 12.0,
            right: 14.0,
            bottom: 12.0,
            left: 14.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(Color::from_rgba(
                0.08, 0.08, 0.09, 0.88,
            ))),
            border: iced::Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.16),
                width: 0.5,
                radius: 16.0.into(),
            },
            ..container::Style::default()
        })
        .el()
}

pub fn view<'a>(_app: &'a App, state: &State) -> Element<'a, Message> {
    // 媒体键反馈：曲目在上、艺术家 / 播放状态在下。没有播放器时也显示一条
    // 「媒体」提示——至少让用户知道按键被外壳收到了。
    if state.kind == Kind::Media {
        let title = if state.title.trim().is_empty() {
            t("媒体", "Media").to_string()
        } else {
            shorten(state.title.trim(), 22)
        };
        let subtitle = if !state.subtitle.trim().is_empty() {
            shorten(state.subtitle.trim(), 30)
        } else if state.title.trim().is_empty() {
            t("没有正在播放的应用", "Nothing is playing").to_string()
        } else if state.playing {
            t("播放中", "Playing").to_string()
        } else {
            t("已暂停", "Paused").to_string()
        };

        let head = row![
            glyph::sym_sized(
                if state.playing { Sym::PLAY } else { Sym::PAUSE },
                14.0,
                18.0,
                Color::WHITE
            ),
            aqua_ui::gap(Length::Fixed(8.0), Length::Fixed(0.0)),
            label(title, TextStyle::BodyEmphasized, Color::WHITE),
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill);

        let body = column![
            head,
            aqua_ui::gap(Length::Fixed(0.0), Length::Fixed(2.0)),
            label(
                subtitle,
                TextStyle::Footnote,
                Color::from_rgba(1.0, 1.0, 1.0, 0.66)
            ),
        ];

        return panel(body);
    }

    let (icon, title) = match state.kind {
        Kind::Volume if virtual_audio() => (Sym::VOLUME, t("声音（虚拟输出）", "Sound (virtual)")),
        Kind::Volume => (Sym::VOLUME, t("声音", "Sound")),
        Kind::Brightness if software_dim() => {
            (Sym::BRIGHTNESS, t("亮度（软件调光）", "Brightness (soft)"))
        }
        Kind::Brightness => (Sym::BRIGHTNESS, t("亮度", "Brightness")),
        Kind::Media => unreachable!("上面已经返回"),
    };

    let value_text = match state.kind {
        Kind::Volume if state.muted => t("静音", "Muted").to_string(),
        _ => format!("{}%", state.percent()),
    };

    // 软件调光也画填充：数值真的会改变屏幕上的黑纱，不是"记了个数字"。
    let track_w = WIDTH - 28.0;
    let fill_w = (track_w * state.value.clamp(0.0, 1.0)).max(0.0);

    let fill = container(aqua_ui::gap(Length::Fill, Length::Fill))
        .width(Length::Fixed(fill_w))
        .height(Length::Fixed(6.0))
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(Color::from_rgba(1.0, 1.0, 1.0, 0.92))),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 3.0.into(),
            },
            ..container::Style::default()
        });

    let rest = container(aqua_ui::gap(Length::Fill, Length::Fill))
        .width(Length::Fixed((track_w - fill_w).max(0.0)))
        .height(Length::Fixed(6.0))
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(Color::from_rgba(1.0, 1.0, 1.0, 0.22))),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 3.0.into(),
            },
            ..container::Style::default()
        });

    let head = row![
        glyph::sym_sized(icon, 14.0, 18.0, Color::WHITE),
        aqua_ui::gap(Length::Fixed(8.0), Length::Fixed(0.0)),
        label(
            title,
            TextStyle::Footnote,
            Color::from_rgba(1.0, 1.0, 1.0, 0.78)
        ),
        aqua_ui::gap(Length::Fill, Length::Shrink),
        label(value_text, TextStyle::BodyEmphasized, Color::WHITE),
    ]
    .align_y(Alignment::Center)
    .width(Length::Fill);

    panel(column![head, row![fill, rest]].spacing(9.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_is_rounded_and_clamped() {
        let state = State::volume(0.386, false);
        assert_eq!(state.percent(), 39);
        assert_eq!(State::volume(-1.0, false).percent(), 0);
        assert_eq!(State::brightness(2.0).percent(), 100);
    }

    #[test]
    fn mute_keeps_the_bar_value() {
        let state = State::muted(0.42);
        assert!(state.muted);
        assert!((state.value - 0.42).abs() < f32::EPSILON);
    }

    #[test]
    fn osd_expires_after_the_visible_window() {
        let mut state = State::volume(0.4, false);
        assert!(!state.expired());
        state.shown_at = Instant::now() - VISIBLE - Duration::from_millis(1);
        assert!(state.expired());
    }

    /// 媒体键现在也走 OSD：曲名、艺术家、播放状态都要带过来。
    #[test]
    fn media_state_keeps_track_and_playing_flag() {
        let state = State::media("夜曲", "周杰伦", true);
        assert_eq!(state.kind, Kind::Media);
        assert_eq!(state.title, "夜曲");
        assert_eq!(state.subtitle, "周杰伦");
        assert!(state.playing);
        // 媒体 OSD 不显示百分比，也不该被误判成音量条。
        assert_eq!(state.percent(), 0);
    }

    #[test]
    fn long_titles_are_shortened_for_the_236px_panel() {
        assert_eq!(shorten("short", 10), "short");
        assert_eq!(shorten("一二三四五六", 4), "一二三…");
        assert_eq!(shorten("", 4), "");
    }
}
