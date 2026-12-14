//! 会话页面：锁屏、睡眠、关机、重启、退出登录。
//!
//! 这些状态不是「另一个应用」，而是整台机器被占用——所以画成一块覆盖一切的全屏表面
//! （`surfaces::Kind::Session`），点一下回到桌面。真机上是 logind/DPMS 的活，
//! 这里做的是**外壳的可达闭环**：Apple 菜单里的五个电源动作都能进、都能出来。
//!
//! 本文件同时是**空闲分级**的落点（W6）：分档策略是纯函数（[`IdleLadder`]），
//! 由 `App::Tick` 每秒问一次「现在到哪一档了」，到了就压暗 / 锁屏 / 睡眠。
//! 策略不放在 `aqua-services::idle` 里：那个模块整套 `cfg(any(target_os = "linux", target_os = "freebsd"))`，
//! 外壳在 Windows 上也要编译、也要单测这条梯子。

use std::time::Duration;

use aqua_theme::TextStyle;
use aqua_ui::glyph::{self, Sym};
use aqua_ui::label;
use iced::widget::{column, container, mouse_area};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Message, Session, view_h, view_w};
use crate::i18n::t;
use aqua_ui::IntoElement;

/// 空闲分级：压暗 → 锁屏 → 睡眠。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdleLadder {
    /// 多久没输入就压暗；`None` = 不压暗
    pub dim_after: Option<Duration>,
    /// 多久没输入就锁屏；`None` = 不自动锁
    pub lock_after: Option<Duration>,
    /// 多久没输入就睡眠；`None` = 不自动睡
    pub suspend_after: Option<Duration>,
}

/// 现在该处于哪一档。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleStage {
    Awake,
    /// 屏幕压暗（一层黑纱），动一下鼠标就回来
    Dim,
    /// 锁屏页
    Lock,
    /// 已交给 logind 睡眠
    Suspend,
}

impl Default for IdleLadder {
    fn default() -> Self {
        Self {
            // 和 `config::Settings::default()` 对齐；`App` 会按用户设置覆盖。
            dim_after: Some(Duration::from_secs(240)),
            lock_after: Some(Duration::from_secs(600)),
            suspend_after: Some(Duration::from_secs(1800)),
        }
    }
}

impl IdleLadder {
    /// 从设置里的三个秒数（0 = 关）拼出来。
    pub fn from_seconds(dim: u32, lock: u32, suspend: u32) -> Self {
        let at = |seconds: u32| {
            if seconds == 0 {
                None
            } else {
                Some(Duration::from_secs(seconds as u64))
            }
        };
        Self {
            dim_after: at(dim),
            lock_after: at(lock),
            suspend_after: at(suspend),
        }
    }

    /// 空闲了 `idle` 这么久，该在哪一档。
    ///
    /// 取**最高**的那一档：三个阈值可以任意组合，配成「4 分钟压暗、
    /// 10 分钟锁、30 分钟睡」时 12 分钟只能是锁屏，不能退回压暗。
    /// 另外锁屏一定晚于压暗、睡眠一定晚于锁屏这条顺序**不在这里校验**——
    /// 用户把 `idle_lock` 配成 60、`idle_dim` 配成 600 时，60 秒就直接锁，
    /// 与「压暗」无关，这是配置的意图，不该被静默改写。
    pub fn stage(&self, idle: Duration) -> IdleStage {
        if self.suspend_after.is_some_and(|after| idle >= after) {
            return IdleStage::Suspend;
        }
        if self.lock_after.is_some_and(|after| idle >= after) {
            return IdleStage::Lock;
        }
        if self.dim_after.is_some_and(|after| idle >= after) {
            return IdleStage::Dim;
        }
        IdleStage::Awake
    }
}

pub fn view(app: &App) -> Element<'_, Message> {
    view_sized(app, view_w(), view_h())
}

/// 指定尺寸的会话页：多屏时副屏锁屏表面可能比主屏大/小，不能都按
/// `view_w()/view_h()` 画，否则大屏边缘会漏出桌面。
pub fn view_sized(app: &App, width: f32, height: f32) -> Element<'_, Message> {
    let (glyph_kind, tint) = match app.session {
        Session::Locked | Session::LoggedOut => (Sym::LOCK, Color::from_rgba(1.0, 1.0, 1.0, 0.9)),
        Session::Sleeping => (Sym::MOON, Color::from_rgba(0.75, 0.82, 1.0, 0.9)),
        Session::ShuttingDown => (Sym::CLOCK, Color::from_rgba(1.0, 1.0, 1.0, 0.72)),
        Session::Restarting => (Sym::CLOCK, Color::from_rgba(1.0, 0.9, 0.7, 0.9)),
        Session::Awake => (Sym::LOCK, Color::WHITE),
    };

    let mut body = column![
        avatar(app),
        aqua_ui::gap(0.0, 14.0),
        glyph::sym_sized(glyph_kind, 30.0, 30.0, tint),
        aqua_ui::gap(0.0, 10.0),
        label(
            app.session.title(),
            TextStyle::LargeTitle,
            Color::from_rgba(1.0, 1.0, 1.0, 0.96)
        ),
        aqua_ui::gap(0.0, 10.0),
        label(
            app.clock.clone(),
            TextStyle::Title3,
            Color::from_rgba(1.0, 1.0, 1.0, 0.72)
        ),
        aqua_ui::gap(0.0, 26.0),
    ]
    .align_x(Alignment::Center)
    .spacing(0.0);

    // 锁屏也能看到当前媒体和同步歌词：服务层有 MPRIS 时才有内容。
    if app.bridge.media.has_media {
        body = body.push(aqua_ui::gap(0.0, 14.0)).push(label(
            format!("♪ {} — {}", app.bridge.media.title, app.bridge.media.artist),
            TextStyle::Footnote,
            Color::from_rgba(1.0, 1.0, 1.0, 0.58),
        ));
        if let Some(line) = app
            .bridge
            .lyrics
            .as_ref()
            .and_then(|lyrics: &aqua_bridge::LyricsState| lyrics.current_text())
        {
            body = body.push(aqua_ui::gap(0.0, 8.0)).push(label(
                line,
                TextStyle::Body,
                Color::from_rgba(1.0, 1.0, 1.0, 0.86),
            ));
        }
    }
    body = body.push(aqua_ui::gap(0.0, 26.0));

    // 锁屏页：服务层在线就给真密码框（走 PAM），否则保持「点按解锁」。
    let auth = app.session == Session::Locked && app.lock_auth_available();
    if auth {
        body = body
            .push(label(
                t("输入密码解锁", "Enter your password to unlock"),
                TextStyle::Body,
                Color::from_rgba(1.0, 1.0, 1.0, 0.62),
            ))
            .push(aqua_ui::gap(0.0, 16.0))
            .push(lock_form(app));
    } else {
        body = body.push(label(
            app.session.hint(),
            TextStyle::Body,
            Color::from_rgba(1.0, 1.0, 1.0, 0.62),
        ));
    }

    // 锁屏通知：只列最近 3 条，标题 + 摘要，不抢密码框的位置。
    if app.session == Session::Locked && !app.bridge.notifications.is_empty() {
        body = body
            .push(aqua_ui::gap(0.0, 22.0))
            .push(lock_notifications(app));
    }

    let panel = container(body)
        .width(Length::Fixed(width))
        .height(Length::Fixed(height))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::vertical(
                Color::from_rgba(0.05, 0.06, 0.09, 0.97),
                Color::from_rgba(0.02, 0.02, 0.03, 0.99),
            )),
            ..container::Style::default()
        });

    // 整块表面都是「唤醒按钮」：睡眠/关机等状态不需要瞄准某个小按钮。
    // 真锁屏（要密码）时不挂点击——键盘直接进外壳，点哪儿都不该动状态。
    if auth {
        panel.el()
    } else {
        mouse_area(panel).on_press(Message::SessionClick).el()
    }
}

/// 锁屏头像：`~/.face` 是图片时画图片，否则用用户名首字母做字母头像。
/// 不做圆形裁剪（iced 的 image 没有裁剪半径），用圆角方块，和系统设置保持一致。
fn avatar<'a>(_app: &App) -> Element<'a, Message> {
    if let Some(path) = crate::config::home().map(|home| home.join(".face"))
        && path.is_file()
    {
        return container(
            iced::widget::image(iced::widget::image::Handle::from_path(path))
                .width(64.0)
                .height(64.0),
        )
        .width(Length::Fixed(64.0))
        .height(Length::Fixed(64.0))
        .style(|_theme| container::Style {
            border: iced::Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.24),
                width: 1.0,
                radius: 32.0.into(),
            },
            ..container::Style::default()
        })
        .el();
    }

    let user = std::env::var("LOGNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "Aqua".to_string());
    let initial = user
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "A".to_string());

    container(label(
        initial,
        TextStyle::Title2,
        Color::from_rgba(1.0, 1.0, 1.0, 0.92),
    ))
    .width(Length::Fixed(64.0))
    .height(Length::Fixed(64.0))
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .style(|_theme| container::Style {
        background: Some(aqua_ui::glass::solid(Color::from_rgba(1.0, 1.0, 1.0, 0.14))),
        border: iced::Border {
            color: Color::from_rgba(1.0, 1.0, 1.0, 0.26),
            width: 1.0,
            radius: 32.0.into(),
        },
        ..container::Style::default()
    })
    .el()
}

/// 锁屏通知：最多 3 条，最近的在最上面；只显示应用名、标题和一行正文。
fn lock_notifications<'a>(app: &'a App) -> Element<'a, Message> {
    let mut rows: Vec<Element<'a, Message>> = vec![
        label(
            t("通知", "Notifications"),
            TextStyle::Footnote,
            Color::from_rgba(1.0, 1.0, 1.0, 0.58),
        )
        .into(),
    ];
    for notification in app.bridge.notifications.iter().rev().take(3) {
        let mut lines = column![
            label(
                notification.app_name.as_str(),
                TextStyle::Caption,
                Color::from_rgba(1.0, 1.0, 1.0, 0.58),
            ),
            label(
                notification.summary.as_str(),
                TextStyle::Body,
                Color::from_rgba(1.0, 1.0, 1.0, 0.92),
            ),
        ]
        .spacing(2.0)
        .width(Length::Fill);
        if !notification.body.trim().is_empty() {
            lines = lines.push(label(
                notification.body.as_str(),
                TextStyle::Footnote,
                Color::from_rgba(1.0, 1.0, 1.0, 0.62),
            ));
        }
        rows.push(
            container(lines)
                .width(Length::Fixed(300.0))
                .padding(Padding {
                    top: 8.0,
                    right: 12.0,
                    bottom: 8.0,
                    left: 12.0,
                })
                .style(|_theme| container::Style {
                    background: Some(aqua_ui::glass::solid(Color::from_rgba(1.0, 1.0, 1.0, 0.10))),
                    border: iced::Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: 10.0.into(),
                    },
                    ..container::Style::default()
                })
                .el(),
        );
    }

    column(rows).spacing(6.0).align_x(Alignment::Center).el()
}

/// 锁屏的密码行：输入框 + 「解锁」按钮 + 错误提示。
fn lock_form(app: &App) -> Element<'_, Message> {
    let aqua = app.aqua;
    let count = app.lock_password.chars().count();
    let dots: Element<'_, Message> = if count == 0 {
        label(
            t("密码", "Password"),
            TextStyle::Body,
            Color::from_rgba(1.0, 1.0, 1.0, 0.45),
        )
    } else {
        label("●".repeat(count), TextStyle::Body, Color::WHITE)
    };
    let input = container(dots)
        .padding(Padding {
            top: 8.0,
            right: 12.0,
            bottom: 8.0,
            left: 12.0,
        })
        .align_x(Alignment::Start)
        .align_y(Alignment::Center)
        .width(Length::Fixed(260.0))
        .height(Length::Fixed(36.0))
        .style(|_theme| container::Style {
            background: Some(Color::from_rgba(1.0, 1.0, 1.0, 0.10).into()),
            border: iced::Border {
                color: Color::from_rgba(1.0, 1.0, 1.0, 0.28),
                width: 1.0,
                radius: 8.0.into(),
            },
            ..container::Style::default()
        });

    let accept_text = if app.lock_busy {
        t("解锁中…", "Unlocking…")
    } else {
        t("解锁", "Unlock")
    };
    let accept_bg = if app.lock_busy {
        aqua.palette.accent.scale_alpha(0.55)
    } else {
        aqua.palette.accent
    };
    let accept = mouse_area(
        container(label(accept_text, TextStyle::Body, Color::WHITE))
            .padding(Padding {
                top: 8.0,
                right: 22.0,
                bottom: 8.0,
                left: 22.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(accept_bg)),
                border: aqua_ui::glass::rounded_corners(9.0, false),
                ..container::Style::default()
            }),
    )
    .on_press(Message::LockSubmit)
    .el();

    let mut form = column![input].align_x(Alignment::Center).spacing(0.0);
    if let Some(error) = &app.lock_error {
        form = form.push(aqua_ui::gap(0.0, 10.0)).push(label(
            error.as_str(),
            TextStyle::Footnote,
            Color::from_rgb(1.0, 0.55, 0.52),
        ));
    }
    form = form.push(aqua_ui::gap(0.0, 14.0)).push(accept);

    form.el()
}

/// 压暗的那层纱。
///
/// 40% 黑：足够看出「机器快睡了」，又还看得清桌面在画什么（macOS 的
/// 屏保前压暗差不多就是这个量级）。点一下当「我还在」——真机上动鼠标也醒，
/// 但 `Dim` 表面在最上面，指针事件本来就会被它吃掉，点一下最直接。
///
/// 空闲压暗的默认不透明度。
pub const DIM_ALPHA: f32 = 0.40;

/// 空闲压暗用的整屏黑纱（点一下唤醒）。
pub fn view_dim() -> Element<'static, Message> {
    view_veil_sized(view_w(), view_h(), DIM_ALPHA, true)
}

/// 一块指定透明度的黑纱。
///
/// `wake` 决定它吃不吃点击：空闲压暗要「点一下唤醒」，而亮度软件调光
/// 只是把画面压暗，指针必须继续落到下面的窗口上（否则调暗等于把桌面锁了）。
pub fn view_veil_sized(
    width: f32,
    height: f32,
    alpha: f32,
    wake: bool,
) -> Element<'static, Message> {
    let veil = container(
        iced::widget::Space::new()
            .width(Length::Fixed(width))
            .height(Length::Fixed(height)),
    )
    .width(Length::Fixed(width))
    .height(Length::Fixed(height))
    .style(move |_theme| container::Style {
        background: Some(Color::from_rgba(0.0, 0.0, 0.0, alpha.clamp(0.0, 1.0)).into()),
        ..container::Style::default()
    });

    if wake {
        mouse_area(veil).on_press(Message::SessionClick).el()
    } else {
        veil.el()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seconds(value: u64) -> Duration {
        Duration::from_secs(value)
    }

    #[test]
    fn ladder_walks_dim_then_lock_then_suspend() {
        let ladder = IdleLadder::default();

        assert_eq!(ladder.stage(Duration::ZERO), IdleStage::Awake);
        assert_eq!(ladder.stage(seconds(239)), IdleStage::Awake);
        assert_eq!(ladder.stage(seconds(240)), IdleStage::Dim);
        assert_eq!(ladder.stage(seconds(599)), IdleStage::Dim);
        assert_eq!(ladder.stage(seconds(600)), IdleStage::Lock);
        assert_eq!(ladder.stage(seconds(1799)), IdleStage::Lock);
        assert_eq!(ladder.stage(seconds(1800)), IdleStage::Suspend);
    }

    #[test]
    fn zero_seconds_disables_that_step() {
        let ladder = IdleLadder::from_seconds(0, 0, 0);
        assert_eq!(ladder.stage(seconds(86_400)), IdleStage::Awake);
        assert_eq!(ladder.dim_after, None);
    }

    #[test]
    fn skipping_dim_still_locks() {
        let ladder = IdleLadder::from_seconds(0, 60, 0);
        assert_eq!(ladder.stage(seconds(59)), IdleStage::Awake);
        assert_eq!(ladder.stage(seconds(60)), IdleStage::Lock);
    }

    #[test]
    fn a_shorter_suspend_wins_over_a_longer_lock() {
        // 故意配反：30 秒就睡，10 分钟才锁。睡眠是更高的一档，必须直接睡。
        let ladder = IdleLadder::from_seconds(10, 600, 30);
        assert_eq!(ladder.stage(seconds(30)), IdleStage::Suspend);
    }
}
