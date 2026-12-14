//! 桌面合成：把各个「表面」按 z 序叠起来。
//!
//! 在 Linux 上这些层会各自变成独立的 layer-shell 表面；
//! 在 Windows/开发机上则合成到同一个窗口里，方便做像素对比。

use aqua_theme::metrics;
use iced::widget::{container, image, mouse_area, stack};
use iced::{Alignment, ContentFit, Element, Length, Padding};

use crate::app::{App, Message, view_h, view_w};
use crate::{
    control_center, dock, launchpad, menu, menubar, notification, notification_center, osd,
    session, spotlight, window,
};
use aqua_ui::IntoElement;

pub fn view(app: &App) -> Element<'_, Message> {
    view_impl(app, true)
}

/// Linux 合成模式：壁纸由独立的静态表面画，这一块只画窗口与所有界面，
/// 背景保持透明。这样 Dock 悬停、窗口拖动重画时不用再画一遍壁纸。
pub fn view_composite(app: &App) -> Element<'_, Message> {
    view_impl(app, false)
}

fn view_impl<'a>(app: &'a App, with_wallpaper: bool) -> Element<'a, Message> {
    let mut layers: Vec<Element<'a, Message>> = Vec::with_capacity(8);

    // 桌面底。点空白处 = 收起浮层：上面没人接的点击都会落到这里。
    // 合成模式下不能画壁纸（壁纸在另一块静态表面），但点击仍要能兜住。
    if with_wallpaper {
        layers.push(
            mouse_area(wallpaper(
                app.settings.custom_wallpaper.as_deref(),
                app.settings.wallpaper_is_dark(),
            ))
            .on_press(Message::BackgroundPressed)
            .on_move(|point| Message::DesktopRubberMove(point.x, point.y))
            .on_release(Message::DesktopRubberEnd)
            .el(),
        );
    } else {
        layers.push(
            mouse_area(
                container(aqua_ui::gap(Length::Fill, Length::Fill))
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .on_press(Message::BackgroundPressed)
            .on_move(|point| Message::DesktopRubberMove(point.x, point.y))
            .on_release(Message::DesktopRubberEnd)
            .el(),
        );
    }

    // 桌面图标：压在壁纸上、窗口下。空目录时它是一块 0×0 的占位，
    // 不会挡住「点桌面收起浮层」。
    layers.push(crate::desktop_icons::view(app));

    // 窗口（后开的在上）
    for model in app.windows.iter().filter(|m| !m.minimized) {
        layers.push(at(model.x, model.render_y(), window::view(app, model)));
    }

    // 贴边预览：拖窗口压到屏幕边缘时先浮一块半透明的最终位置
    // （左半屏 / 右半屏 / 整个工作区），松手才把窗口真正落过去。
    if let Some((px, py, pw, ph)) = app.snap_preview {
        let aqua = app.aqua;
        layers.push(at(
            px,
            py,
            container(aqua_ui::gap(Length::Fill, Length::Fill))
                .width(Length::Fixed(pw))
                .height(Length::Fixed(ph))
                .style(move |_theme| container::Style {
                    background: Some(aqua_ui::glass::solid(
                        aqua.palette.accent.scale_alpha(0.20),
                    )),
                    border: iced::Border {
                        color: aqua.palette.accent.scale_alpha(0.85),
                        width: 1.0,
                        radius: 12.0.into(),
                    },
                    ..container::Style::default()
                }),
        ));
    }

    // 启动台：盖住窗口，Dock 与菜单栏仍在上层
    if app.launchpad_open || app.force_quit_open {
        layers.push(full(launchpad::view(app)));
    }

    if !app.notifications.is_empty()
        && !app.cc_open
        && !app.nc_open
        && !app.design
        && !app.launchpad_open
        && !app.force_quit_open
        && !app.session.asleep()
    {
        layers.push(top_right(
            metrics::NOTIFICATION_MARGIN,
            metrics::NOTIFICATION_TOP,
            notification::stack_view(app),
        ));
    }

    // Dock：底部横向，左右竖向
    let (dock_w, dock_h) = dock::surface_size(app);
    let (dock_x, dock_y) = if app.settings.dock_position.is_vertical() {
        (
            if app.settings.dock_position == crate::config::DockPosition::Right {
                view_w() - dock_w - 4.0
            } else {
                4.0
            },
            ((view_h() - dock_h) / 2.0).max(crate::menubar::HEIGHT),
        )
    } else {
        (
            (view_w() - dock_w) / 2.0,
            view_h() - metrics::DOCK_MARGIN_BOTTOM - dock_h,
        )
    };
    layers.push(at(dock_x, dock_y, dock::view(app)));

    // 开机首帧 Dock 不见时，先把几何打出来：到底是没进树、算到屏幕外，
    // 还是进了树但 iced 没画。只在每个进程第一次布局时打一行，不影响运行。
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    {
        use std::sync::Once;
        static DOCK_DEBUG: Once = Once::new();
        DOCK_DEBUG.call_once(|| {
            eprintln!(
                "[dock-debug] view={}x{} dock={}x{} at ({}, {}) items={} composite={}",
                view_w(),
                view_h(),
                dock_w,
                dock_h,
                dock_x,
                dock_y,
                dock::items().len(),
                crate::surfaces::composite()
            );
        });
    }

    // 音量/亮度 OSD：压在 Dock 上方、菜单栏下方；不接点击，点它等于点桌面。
    if let Some(state) = &app.osd {
        if !state.expired() {
            layers.push(bottom_center(108.0, osd::view(app, state)));
        }
    }

    // 菜单栏
    layers.push(top_full(menubar::view(app)));

    // 内部拖拽的缩略图（Windows 单窗口）：合成器不画拖拽图标，
    // 自己贴一张「一叠纸」跟着指针，用户才知道手里拿着什么、拿了几份。
    if let Some(handle) = &app.drag_ghost {
        layers.push(at(
            app.pointer.0 - 12.0,
            app.pointer.1 - 8.0,
            image(handle.clone())
                .width(Length::Fixed(crate::drag_icon::WIDTH as f32))
                .height(Length::Fixed(crate::drag_icon::HEIGHT as f32)),
        ));
    }

    // 下拉菜单
    // 面板留白上的点击用 `Nothing` 兜住：不兜的话会穿到壁纸上变成「点桌面」，
    // 点菜单自己的边距反而把菜单关了。
    if let Some(index) = app.open_menu {
        if let Some(model) = app.menus.get(index) {
            layers.push(at(
                app.menu_x_fit(view_w(), menu::PANEL_WIDTH),
                menubar::HEIGHT + 4.0,
                mouse_area(menu::panel(app.aqua, model, app.hover_item)).on_press(Message::Nothing),
            ));
        }
    }

    // 二级菜单（共享 / 打开方式 / 标签…）：贴在父面板右边，
    // 比父菜单高一层，压在它上面。
    if let Some(submenu) = &app.submenu {
        layers.push(at(
            submenu.x,
            submenu.y,
            mouse_area(menu::panel_submenu(
                app.aqua,
                &submenu.items,
                submenu.hover,
            ))
            .on_press(Message::Nothing),
        ));
    }

    // 控制中心
    if app.cc_open || app.nc_open {
        let panel = if app.nc_open {
            notification_center::view(app)
        } else {
            control_center::view(app)
        };
        layers.push(top_right(
            8.0,
            menubar::HEIGHT + 6.0,
            mouse_area(panel).on_press(Message::Nothing),
        ));
    }

    // Spotlight
    if app.spotlight_open {
        layers.push(centered_top(
            158.0,
            mouse_area(spotlight::view(app)).on_press(Message::Nothing),
        ));
    }

    // 剪贴板历史：和 Spotlight 同一条中线
    if app.clipboard_open {
        layers.push(centered_top(
            158.0,
            mouse_area(crate::clipboard::view(app)).on_press(Message::Nothing),
        ));
    }

    // 右键菜单：最新打开的一层，压在其它浮层之上
    if let Some(context) = &app.context {
        layers.push(at(
            context.x,
            context.y,
            mouse_area(menu::panel_items(app.aqua, &context.items, app.hover_item))
                .on_press(Message::Nothing),
        ));
    }

    // Dock 叠放：合成模式只有一块 Desktop 表面，这块网格必须画进同一条
    // layer 栈里；独立表面路径由 `surfaces::scene` 单独建 `Kind::DockStack`。
    if app.dock_stack.is_some() {
        layers.push(full(dock::stack_view(app)));
    }

    // ⌘Tab 切换器：压在窗口与 Dock 之上，但让位给锁屏
    if let Some(switcher) = crate::switcher::view(app) {
        layers.push(switcher);
    }

    // 会话页面：锁屏 / 关机盖住一切
    if app.session.asleep() {
        layers.push(full(session::view(app)));
    }

    // 压暗：空闲时是「点一下唤醒」的黑纱；没有背光的机器上它同时是
    // 亮度滑杆的可见结果（`dim.rs`）。两条来源取较重的那个。
    if app.veil_active() {
        layers.push(full(crate::session::view_veil_sized(
            crate::app::view_w(),
            crate::app::view_h(),
            app.veil_alpha(),
            app.veil_is_idle(),
        )));
    }

    // 模态卡片：polkit 认证优先于确认框（两个同时出现时先让用户输密码）
    if app.polkit.is_some() {
        layers.push(full(crate::polkit::view(app)));
    } else if app.confirm.is_some() {
        layers.push(full(crate::confirm::view(app)));
    }

    stack(layers).width(Length::Fill).height(Length::Fill).el()
}

/// 铺满整块画布
fn full<'a>(
    child: impl iced::advanced::Widget<Message, iced::Theme, iced::Renderer> + 'a,
) -> Element<'a, Message> {
    container(child)
        .width(Length::Fill)
        .height(Length::Fill)
        .el()
}

fn wallpaper<'a>(custom: Option<&std::path::Path>, dark: bool) -> Element<'a, Message> {
    container(
        image(crate::assets::wallpaper_handle_custom(custom, dark))
            .width(Length::Fill)
            .height(Length::Fill)
            .content_fit(ContentFit::Cover),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .el()
}

/// 左上角绝对定位
fn at<'a>(
    x: f32,
    y: f32,
    child: impl iced::advanced::Widget<Message, iced::Theme, iced::Renderer> + 'a,
) -> Element<'a, Message> {
    container(child)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Start)
        .align_y(Alignment::Start)
        .padding(Padding {
            top: y,
            right: 0.0,
            bottom: 0.0,
            left: x,
        })
        .el()
}

/// 顶部通栏（菜单栏）
fn top_full<'a>(
    child: impl iced::advanced::Widget<Message, iced::Theme, iced::Renderer> + 'a,
) -> Element<'a, Message> {
    container(child)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Start)
        .align_y(Alignment::Start)
        .el()
}

/// 右上角
fn top_right<'a>(
    right: f32,
    top: f32,
    child: impl iced::advanced::Widget<Message, iced::Theme, iced::Renderer> + 'a,
) -> Element<'a, Message> {
    container(child)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::End)
        .align_y(Alignment::Start)
        .padding(Padding {
            top,
            right,
            bottom: 0.0,
            left: 0.0,
        })
        .el()
}

/// 底部居中（Dock）
fn bottom_center<'a>(
    bottom: f32,
    child: impl iced::advanced::Widget<Message, iced::Theme, iced::Renderer> + 'a,
) -> Element<'a, Message> {
    container(child)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::End)
        .padding(Padding {
            top: 0.0,
            right: 0.0,
            bottom,
            left: 0.0,
        })
        .el()
}

/// 顶部居中（Spotlight）
fn centered_top<'a>(
    top: f32,
    child: impl iced::advanced::Widget<Message, iced::Theme, iced::Renderer> + 'a,
) -> Element<'a, Message> {
    container(child)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Start)
        .padding(Padding {
            top,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        })
        .el()
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::Point;
    use iced::mouse;

    fn move_to(x: f32, y: f32) -> iced::Event {
        iced::Event::Mouse(mouse::Event::CursorMoved {
            position: Point::new(x, y),
        })
    }

    fn press() -> iced::Event {
        iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
    }

    /// 点浮层面板的留白：面板自己吃掉，不能穿到壁纸上变成「点桌面」把面板关掉。
    ///
    /// 这条只在单窗口合成里成立（每块表面一个 layer surface 时，事件本来就到不了壁纸），
    /// 所以放在这里测，而不是 `shell::tests`。
    #[test]
    fn clicking_a_panel_margin_does_not_reach_the_wallpaper() {
        let mut app = App::new(false, false, false);
        let _ = app.update(Message::ToggleSpotlight);

        let mut runtime =
            aqua_layer::UiRuntime::new(crate::app::view_w() as u32, crate::app::view_h() as u32)
                .expect("离屏运行时");

        // Spotlight 面板：水平居中（1512-680)/2 = 416，顶部 158；行从 x+6 起
        let messages = runtime.update(view(&app), &[move_to(418.0, 300.0), press()]);
        assert!(
            !messages
                .iter()
                .any(|message| matches!(message, Message::BackgroundPressed)),
            "面板留白上的点击不该落到壁纸上，实际 {messages:?}"
        );

        // 对照：同样的点击打在真桌面上，就该是「点桌面」
        let messages = runtime.update(view(&app), &[move_to(60.0, 500.0), press()]);
        assert!(
            messages
                .iter()
                .any(|message| matches!(message, Message::BackgroundPressed)),
            "桌面上点击要能关浮层，实际 {messages:?}"
        );
    }
}
