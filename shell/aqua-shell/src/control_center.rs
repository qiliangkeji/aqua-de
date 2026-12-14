use aqua_theme::{TextStyle, metrics};
use aqua_ui::glyph::{self, Sym};
use aqua_ui::icons;
use aqua_ui::label;
use aqua_ui::label_ellipsis;
use iced::widget::slider::{Handle, HandleShape, Rail};
use iced::widget::{column, container, mouse_area, row, slider};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

use crate::app::{App, Message};
use crate::i18n::t;
use aqua_ui::IntoElement;

/// 连接卡片高（两行 76 + 间隙 8）
const CONNECTIVITY_H: f32 = 160.0;
/// 控制中心里键盘 Tab 会经过的目标数（Wi-Fi 行/开关、蓝牙行/开关、VPN 行、
/// 专注、屏幕镜像、声音；与 `App::cc_focus` 的编号一一对应）。
pub const KEYBOARD_TARGETS: usize = 8;
/// 卡片内部留白
const CARD_PAD: f32 = 12.0;

/// 控制中心里能点的开关
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toggle {
    Wifi,
    Bluetooth,
    Focus,
    Mirroring,
}

/// 可以在卡片里原地展开的列表（文档 5.7.9）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expand {
    Wifi,
    Bluetooth,
    Vpn,
    Sound,
}

impl Expand {
    /// 出图/脚本用的稳定名字（`AQUA_SHOT_CC_EXPAND=wifi`）。
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_lowercase().as_str() {
            "wifi" | "wi-fi" => Some(Self::Wifi),
            "bluetooth" | "bt" => Some(Self::Bluetooth),
            "vpn" => Some(Self::Vpn),
            "sound" | "volume" | "audio" => Some(Self::Sound),
            _ => None,
        }
    }
}

impl Toggle {
    /// 这台设备上真的有后端吗？
    ///
    /// 隔空投送没有 Linux 后端，已经按文档 5.7.12 从面板里拿掉，不再用
    /// 一颗永久置灰的开关占位。
    pub fn available(self) -> bool {
        true
    }

    /// 带上运行时状态的可用性：屏幕镜像只有在真的有一段 Cast 正在跑时才有意义
    /// （点它 = 停止共享）；没有 Cast 时发起投屏的后端还没接，置灰而不是假装能点。
    pub fn available_with(self, casting: bool) -> bool {
        match self {
            Toggle::Mirroring => casting,
            other => other.available(),
        }
    }
}

/// 控制中心的业务状态。
///
/// 全部是「开关 + 0..1 的滑杆」——真机上这些值由 NetworkManager / BlueZ /
/// PipeWire / logind 提供，现在先落在应用状态里，接口形状不变。
#[derive(Debug, Clone, PartialEq)]
pub struct State {
    pub wifi: bool,
    /// 当前连着的 Wi-Fi 名字。
    pub wifi_ssid: String,
    pub bluetooth: bool,
    pub focus: bool,
    pub mirroring: bool,
    pub brightness: f32,
    pub volume: f32,
    /// 当前是否静音（服务层回读或本地点了喇叭）
    pub muted: bool,
    /// 「正在播放」那一行的标题/副标题。
    ///
    /// 只有真的有 MPRIS 播放器时才有值（服务层同步过来）；没有播放器就是空，
    /// 视图不画这张卡片——不塞占位曲名冒充「在播」。
    pub media_title: String,
    pub media_subtitle: String,
}

impl Default for State {
    fn default() -> Self {
        Self {
            wifi: true,
            wifi_ssid: "qingdao-5G".to_string(),
            bluetooth: true,
            focus: false,
            mirroring: false,
            // 与设计稿里滑杆的初始位置一致（显示器 62%、声音 38%）
            brightness: 0.62,
            volume: 0.38,
            muted: false,
            media_title: String::new(),
            media_subtitle: String::new(),
        }
    }
}

impl State {
    pub fn toggle(&mut self, which: Toggle) {
        match which {
            Toggle::Wifi => self.wifi = !self.wifi,
            Toggle::Bluetooth => self.bluetooth = !self.bluetooth,
            Toggle::Focus => self.focus = !self.focus,
            Toggle::Mirroring => self.mirroring = !self.mirroring,
        }
    }

    /// 连接类卡片第二行的文案跟着开关走（macOS 的写法：开着报网络名/状态，关掉写「关闭」）
    pub fn wifi_text(&self) -> &str {
        if !self.wifi {
            t("关闭", "Off")
        } else if self.wifi_ssid.is_empty() {
            // 连上了但服务层还没报名字（或走的是有线）
            t("已开启", "On")
        } else {
            &self.wifi_ssid
        }
    }

    pub fn bluetooth_text(&self) -> &'static str {
        if self.bluetooth {
            t("已开启", "On")
        } else {
            t("关闭", "Off")
        }
    }

    pub fn focus_text(&self) -> &'static str {
        if self.focus {
            t("开启", "On")
        } else {
            t("关闭", "Off")
        }
    }

    /// 屏幕镜像那一行在没有可投设备时的文案。
    pub fn mirroring_unavailable_text(&self) -> &'static str {
        t("未检测到显示器", "No Display")
    }
}

pub fn view(app: &App) -> Element<'_, Message> {
    let aqua = app.aqua;
    let cc = &app.cc;
    let expanded = app.cc_expanded;
    let keyboard = app.cc_keyboard;
    let focus = app.cc_focus;

    // 左：连接（Wi-Fi / 蓝牙 / VPN），点行体展开列表，右侧开关单独改射频
    let wifi_rows = wifi_expansion(app, expanded == Some(Expand::Wifi), app.cc_list_focus);
    let bluetooth_rows =
        bluetooth_expansion(app, expanded == Some(Expand::Bluetooth), app.cc_list_focus);
    let vpn_rows = vpn_expansion(app, expanded == Some(Expand::Vpn), app.cc_list_focus);
    let expansion_h = match expanded {
        Some(Expand::Wifi) if !wifi_rows.is_empty() => list_height(wifi_rows.len()) + 18.0,
        Some(Expand::Bluetooth) if !bluetooth_rows.is_empty() => {
            list_height(bluetooth_rows.len()) + 18.0
        }
        Some(Expand::Vpn) if !vpn_rows.is_empty() => list_height(vpn_rows.len()) + 18.0,
        _ => 0.0,
    };

    let mut connections = column![
        row![
            label(
                t("连接", "Connectivity"),
                TextStyle::Footnote,
                aqua.palette.label_tertiary,
            ),
            aqua_ui::gap(Length::Fill, Length::Shrink),
            more_dot(
                app,
                Message::OpenSettingsPane(crate::apps::settings::Pane::Network)
            ),
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill),
        toggle_row(
            app,
            Sym::WIFI,
            "Wi-Fi",
            cc.wifi_text(),
            cc.wifi,
            Some(Toggle::Wifi),
            Some(Expand::Wifi),
            expanded == Some(Expand::Wifi),
            keyboard && focus == Some(0),
            keyboard && focus == Some(1),
        ),
        // 没有 BlueZ（FreeBSD 首版）就不渲染蓝牙行。
        if aqua_platform::caps::caps().bluetooth {
            toggle_row(
                app,
                Sym::BLUETOOTH,
                t("蓝牙", "Bluetooth"),
                cc.bluetooth_text(),
                cc.bluetooth,
                Some(Toggle::Bluetooth),
                Some(Expand::Bluetooth),
                expanded == Some(Expand::Bluetooth),
                keyboard && focus == Some(2),
                keyboard && focus == Some(3),
            )
        } else {
            aqua_ui::gap(0.0, 0.0).el()
        },
        toggle_row(
            app,
            Sym::NETWORK,
            "VPN",
            vpn_status(app),
            app.bridge.network.vpn_connected,
            None,
            Some(Expand::Vpn),
            expanded == Some(Expand::Vpn),
            keyboard && focus == Some(4),
            false,
        ),
    ]
    .spacing(12.0);

    if !wifi_rows.is_empty() {
        connections = connections
            .push(expansion_separator(app))
            .push(column(wifi_rows).spacing(0.0).el());
    }
    if !bluetooth_rows.is_empty() {
        connections = connections
            .push(expansion_separator(app))
            .push(column(bluetooth_rows).spacing(0.0).el());
    }
    if !vpn_rows.is_empty() {
        connections = connections
            .push(expansion_separator(app))
            .push(column(vpn_rows).spacing(0.0).el());
    }

    let connectivity = card(
        app,
        connections,
        metrics::CC_CARD_W,
        CONNECTIVITY_H + expansion_h,
    );

    // 屏幕镜像：只有 niri 真报了一段活跃 Cast 才可点（点它 = 停止共享）；
    // 否则没有发起投屏的后端，这一行置灰，文案也别写「关闭」冒充可开关。
    let casting = app.niri.sharing();
    let mirroring_on = cc.mirroring || casting;
    let mirroring_text = if casting {
        t("共享中", "Sharing")
    } else {
        cc.mirroring_unavailable_text()
    };
    let right = column![
        card(
            app,
            with_more_bottom_right(
                app,
                tile(
                    app,
                    Sym::MOON,
                    t("专注", "Focus"),
                    cc.focus_text(),
                    cc.focus,
                    Toggle::Focus,
                    keyboard && focus == Some(5),
                ),
                Message::OpenSettingsPane(crate::apps::settings::Pane::Notifications),
            ),
            metrics::CC_CARD_W,
            metrics::CC_CARD_H,
        ),
        card(
            app,
            with_more_bottom_right(
                app,
                tile(
                    app,
                    Sym::DESKTOP,
                    t("屏幕镜像", "Screen Mirroring"),
                    mirroring_text,
                    mirroring_on,
                    Toggle::Mirroring,
                    keyboard && focus == Some(6),
                ),
                Message::OpenSettingsPane(crate::apps::settings::Pane::Displays),
            ),
            metrics::CC_CARD_W,
            metrics::CC_CARD_H,
        ),
    ]
    .spacing(metrics::CC_GAP);

    let top = row![
        connectivity,
        aqua_ui::gap(Length::Fixed(metrics::CC_GAP), Length::Fixed(0.0)),
        right
    ]
    .align_y(Alignment::Start);

    let mut body = column![
        top,
        slider_card(
            app,
            Sym::BRIGHTNESS,
            t("显示器", "Display"),
            cc.brightness,
            Message::BrightnessChanged,
            None,
            Some(Message::OpenSettingsPane(
                crate::apps::settings::Pane::Displays
            )),
        ),
        sound_card(app, keyboard && focus == Some(7), app.cc_list_focus,),
    ]
    .spacing(metrics::CC_GAP);

    // 没有播放器就别画这张卡：否则是一张带封面渐变和三个媒体键、点了没反应的假卡片。
    if shows_now_playing(app) {
        body = body.push(now_playing(app));
    }

    container(body)
        .width(Length::Fixed(metrics::CC_WIDTH))
        .padding(Padding::new(metrics::CC_PAD))
        .style(move |_theme| {
            aqua_ui::glass::material(aqua, metrics::CC_CARD_RADIUS, aqua_theme::Elevation::Menu)
        })
        .el()
}

/// 展开区在卡片里占的高度：分隔线 + 上下留白 + 每行 22。
fn list_height(rows: usize) -> f32 {
    if rows == 0 {
        0.0
    } else {
        9.0 + rows as f32 * 22.0
    }
}

/// VPN 行的状态文字：优先隧道名，其次「未连接」。
fn vpn_status(app: &App) -> &str {
    let network = &app.bridge.network;
    if network.vpn_connected && !network.vpn_name.is_empty() {
        &network.vpn_name
    } else if network.vpn_connections.is_empty() {
        t("未配置", "Not Configured")
    } else {
        t("未连接", "Not Connected")
    }
}

/// 展开区顶部的细分隔线。
fn expansion_separator(app: &App) -> Element<'_, Message> {
    container(aqua_ui::gap(Length::Fill, Length::Fixed(0.5)))
        .width(Length::Fill)
        .height(Length::Fixed(5.0))
        .style(move |_theme| container::Style {
            border: iced::Border {
                color: app.aqua.palette.control_border,
                width: 0.0,
                radius: 0.0.into(),
            },
            ..container::Style::default()
        })
        .el()
}

/// 展开列表的一行：键盘焦点在它上面时加 2px 内描边。
fn expansion_row<'a>(
    app: &'a App,
    inner: Element<'a, Message>,
    focused: bool,
) -> Element<'a, Message> {
    container(inner)
        .width(Length::Fill)
        .style(move |_theme| container::Style {
            border: iced::Border {
                color: if focused {
                    app.aqua.palette.focus_ring
                } else {
                    Color::TRANSPARENT
                },
                width: if focused { metrics::FOCUS_RING } else { 0.0 },
                radius: 4.0.into(),
            },
            ..container::Style::default()
        })
        .el()
}

/// Wi-Fi 展开列表：当前网络 → 已保存 → 附近网络，最多 8 条。
fn wifi_expansion<'a>(
    app: &'a App,
    open: bool,
    list_focus: Option<usize>,
) -> Vec<Element<'a, Message>> {
    if !open {
        return Vec::new();
    }
    let aqua = app.aqua;
    if !app.bridge.network.wifi {
        return vec![
            expansion_note(app, t("Wi-Fi 已关闭", "Wi-Fi is off")),
            expansion_action(
                app,
                t("打开 Wi-Fi", "Turn Wi-Fi On"),
                Message::ControlCenterToggle(Toggle::Wifi),
            ),
        ];
    }

    let networks = &app.bridge.network.wifi_networks;
    let mut ordered: Vec<&aqua_bridge::WifiNetwork> = networks.iter().collect();
    ordered.sort_by(|left, right| {
        right
            .connected
            .cmp(&left.connected)
            .then(right.saved.cmp(&left.saved))
            .then(right.signal.cmp(&left.signal))
    });

    let mut rows = Vec::new();
    for (index, network) in ordered.into_iter().take(8).enumerate() {
        let row = row![
            if network.connected {
                check_mark(app)
            } else {
                aqua_ui::gap(Length::Fixed(10.0), Length::Fixed(14.0))
            },
            aqua_ui::gap(Length::Fixed(6.0), Length::Fixed(0.0)),
            container(label_ellipsis(
                network.ssid.as_str(),
                TextStyle::Footnote,
                aqua.palette.label,
            ))
            .width(Length::Fill)
            .align_y(Alignment::Center),
            if network.security.is_empty() {
                aqua_ui::gap(Length::Fixed(0.0), Length::Fixed(0.0))
            } else {
                glyph::sym_sized(Sym::LOCK, 10.0, 12.0, aqua.palette.label_tertiary)
            },
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .height(Length::Fixed(22.0));

        rows.push(
            mouse_area(expansion_row(app, row.el(), list_focus == Some(index)))
                .on_press(Message::ControlCenterWifi(network.ssid.clone()))
                .interaction(iced::mouse::Interaction::Pointer)
                .el(),
        );
    }

    if rows.is_empty() {
        rows.push(expansion_note(
            app,
            t("没有扫描到网络", "No Networks Found"),
        ));
    }
    rows
}

/// 蓝牙展开列表：已配对的设备，点一行连/断。
fn bluetooth_expansion<'a>(
    app: &'a App,
    open: bool,
    list_focus: Option<usize>,
) -> Vec<Element<'a, Message>> {
    if !open {
        return Vec::new();
    }
    let aqua = app.aqua;
    if !app.bridge.network.bluetooth {
        return vec![
            expansion_note(app, t("蓝牙已关闭", "Bluetooth is off")),
            expansion_action(
                app,
                t("打开蓝牙", "Turn Bluetooth On"),
                Message::ControlCenterToggle(Toggle::Bluetooth),
            ),
        ];
    }

    let mut rows = Vec::new();
    for (index, device) in app
        .bridge
        .network
        .bluetooth_devices
        .iter()
        .take(8)
        .enumerate()
    {
        rows.push(
            mouse_area(expansion_row(
                app,
                row![
                    if device.connected {
                        check_mark(app)
                    } else {
                        aqua_ui::gap(Length::Fixed(10.0), Length::Fixed(14.0))
                    },
                    aqua_ui::gap(Length::Fixed(6.0), Length::Fixed(0.0)),
                    container(label_ellipsis(
                        device.name.as_str(),
                        TextStyle::Footnote,
                        aqua.palette.label,
                    ))
                    .width(Length::Fill)
                    .align_y(Alignment::Center),
                    label(
                        if device.connected {
                            t("已连接", "Connected")
                        } else if device.paired {
                            t("已配对", "Paired")
                        } else {
                            ""
                        },
                        TextStyle::Caption,
                        aqua.palette.label_tertiary,
                    ),
                ]
                .align_y(Alignment::Center)
                .width(Length::Fill)
                .height(Length::Fixed(22.0))
                .el(),
                list_focus == Some(index),
            ))
            .on_press(Message::ControlCenterBluetooth(device.mac.clone()))
            .interaction(iced::mouse::Interaction::Pointer)
            .el(),
        );
    }

    if rows.is_empty() {
        rows.push(expansion_note(
            app,
            t("没有已配对的设备", "No Paired Devices"),
        ));
    }
    rows
}

/// VPN 展开列表：点一行连/断。
fn vpn_expansion<'a>(
    app: &'a App,
    open: bool,
    list_focus: Option<usize>,
) -> Vec<Element<'a, Message>> {
    if !open {
        return Vec::new();
    }
    let aqua = app.aqua;
    if app.bridge.network.vpn_connections.is_empty() {
        return vec![expansion_note(app, t("没有已保存的 VPN", "No Saved VPNs"))];
    }

    app.bridge
        .network
        .vpn_connections
        .iter()
        .take(8)
        .enumerate()
        .map(|(index, name)| {
            let connected =
                app.bridge.network.vpn_connected && app.bridge.network.vpn_name == *name;
            mouse_area(expansion_row(
                app,
                row![
                    if connected {
                        check_mark(app)
                    } else {
                        aqua_ui::gap(Length::Fixed(10.0), Length::Fixed(14.0))
                    },
                    aqua_ui::gap(Length::Fixed(6.0), Length::Fixed(0.0)),
                    container(label_ellipsis(
                        name.as_str(),
                        TextStyle::Footnote,
                        aqua.palette.label,
                    ))
                    .width(Length::Fill)
                    .align_y(Alignment::Center),
                    label(
                        if connected {
                            t("断开", "Disconnect")
                        } else {
                            t("连接", "Connect")
                        },
                        TextStyle::Caption,
                        aqua.palette.label_tertiary,
                    ),
                ]
                .align_y(Alignment::Center)
                .width(Length::Fill)
                .height(Length::Fixed(22.0))
                .el(),
                list_focus == Some(index),
            ))
            .on_press(Message::ControlCenterVpn(name.clone()))
            .interaction(iced::mouse::Interaction::Pointer)
            .el()
        })
        .collect()
}

/// 列表里的「当前项」勾：没有 CHECK 字形，用一段固定宽度的文本，
/// 和空位同宽，保证每行的名字都在同一列。
fn check_mark(app: &App) -> Element<'_, Message> {
    container(label("✓", TextStyle::Caption, app.aqua.palette.accent))
        .width(Length::Fixed(10.0))
        .height(Length::Fixed(14.0))
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .el()
}

fn expansion_note<'a>(app: &App, text: &'a str) -> Element<'a, Message> {
    container(label(
        text,
        TextStyle::Footnote,
        app.aqua.palette.label_tertiary,
    ))
    .width(Length::Fill)
    .height(Length::Fixed(22.0))
    .align_y(Alignment::Center)
    .el()
}

fn expansion_action<'a>(app: &App, text: &'a str, message: Message) -> Element<'a, Message> {
    mouse_area(
        container(label(text, TextStyle::Footnote, app.aqua.palette.accent))
            .width(Length::Fill)
            .height(Length::Fixed(22.0))
            .align_y(Alignment::Center),
    )
    .on_press(message)
    .interaction(iced::mouse::Interaction::Pointer)
    .el()
}

/// 声音卡：标题右侧「…」进设置，标题行本身点开输出设备列表。
fn sound_card<'a>(app: &'a App, focused: bool, list_focus: Option<usize>) -> Element<'a, Message> {
    let aqua = app.aqua;
    let cc = &app.cc;
    let open = app.cc_expanded == Some(Expand::Sound);
    let sinks = &app.bridge.audio_devices.sinks;
    let current = sinks
        .iter()
        .find(|sink| sink.is_default)
        .map(|sink| sink.description.as_str())
        .unwrap_or(t("没有输出设备", "No Output Device"));

    let mut lines = column![].spacing(0.0);
    let mut extra = 0.0;
    if open {
        if sinks.is_empty() {
            lines = lines.push(expansion_note(app, t("没有检测到输出设备", "No Output")));
            extra = 22.0;
        } else {
            for (index, sink) in sinks.iter().take(6).enumerate() {
                lines = lines.push(
                    mouse_area(expansion_row(
                        app,
                        row![
                            if sink.is_default {
                                check_mark(app)
                            } else {
                                aqua_ui::gap(Length::Fixed(10.0), Length::Fixed(14.0))
                            },
                            aqua_ui::gap(Length::Fixed(6.0), Length::Fixed(0.0)),
                            container(label_ellipsis(
                                sink.description.as_str(),
                                TextStyle::Footnote,
                                aqua.palette.label,
                            ))
                            .width(Length::Fill)
                            .align_y(Alignment::Center),
                        ]
                        .align_y(Alignment::Center)
                        .width(Length::Fill)
                        .height(Length::Fixed(22.0))
                        .el(),
                        list_focus == Some(index),
                    ))
                    .on_press(Message::ControlCenterOutput(sink.name.clone()))
                    .interaction(iced::mouse::Interaction::Pointer)
                    .el(),
                );
                extra += 22.0;
            }
        }
    }

    let card_w = metrics::CC_WIDTH - metrics::CC_PAD * 2.0;
    let head = mouse_area(
        row![
            glyph::sym_sized(Sym::VOLUME, 12.0, 16.0, aqua.palette.label_secondary),
            aqua_ui::gap(Length::Fixed(6.0), Length::Fixed(0.0)),
            label(t("声音", "Sound"), TextStyle::Body, aqua.palette.label),
            aqua_ui::gap(Length::Fixed(6.0), Length::Fixed(0.0)),
            container(label_ellipsis(
                current,
                TextStyle::Caption,
                aqua.palette.label_tertiary
            ))
            .width(Length::Fill)
            .align_y(Alignment::Center),
            chevron(app, open),
            aqua_ui::gap(Length::Fixed(4.0), Length::Fixed(0.0)),
            mouse_area(glyph::sym_sized(
                Sym::VOLUME,
                12.0,
                16.0,
                if cc.muted {
                    aqua.palette.label_tertiary
                } else {
                    aqua.palette.label_secondary
                },
            ))
            .on_press(Message::ToggleMute)
            .interaction(iced::mouse::Interaction::Pointer)
            .el(),
            aqua_ui::gap(Length::Fixed(4.0), Length::Fixed(0.0)),
            more_dot(
                app,
                Message::OpenSettingsPane(crate::apps::settings::Pane::Sound)
            ),
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill),
    )
    .on_press(Message::ControlCenterExpand(Some(Expand::Sound)))
    .interaction(iced::mouse::Interaction::Pointer);

    let head = container(head)
        .width(Length::Fill)
        .style(move |_theme| container::Style {
            border: iced::Border {
                color: if focused {
                    aqua.palette.focus_ring
                } else {
                    Color::TRANSPARENT
                },
                width: if focused { metrics::FOCUS_RING } else { 0.0 },
                radius: 8.0.into(),
            },
            ..container::Style::default()
        })
        .el();

    let mut inner = column![
        head,
        aqua_ui::gap(0.0, 6.0),
        // 声音卡必须有总音量滑杆：之前只列输出设备，用户只能去状态栏
        // 的面板里调音量，控制中心这张卡等于半个摆设。
        crate::status_menu::volume_slider(app),
    ]
    .height(Length::Fill);
    if open {
        inner = inner
            .push(expansion_separator(app))
            .push(lines.el())
            .push(aqua_ui::gap(Length::Fill, Length::Fill));
    } else {
        inner = inner.push(aqua_ui::gap(Length::Fill, Length::Fill));
    }

    let height = if open {
        // 76 的基准卡高里，卡头 + 内边距只占 40，其余是单行卡的留白；
        // 展开时按「40 + 分隔线 + 行数 × 22」重新量，别把那段留白也算进去。
        (40.0_f32 + extra + 5.0).max(metrics::CC_CARD_H) + 26.0
    } else {
        metrics::CC_CARD_H + 26.0
    };
    card(app, inner, card_w, height)
}

fn chevron(app: &App, open: bool) -> Element<'_, Message> {
    glyph::sym_sized(
        if open {
            Sym::CHEVRON_DOWN
        } else {
            Sym::CHEVRON_RIGHT
        },
        10.0,
        14.0,
        app.aqua.palette.label_tertiary,
    )
}

/// 卡片底板：白 0.86 + 极细描边
fn card<'a>(
    app: &App,
    child: impl iced::advanced::Widget<Message, iced::Theme, iced::Renderer> + 'a,
    width: f32,
    height: f32,
) -> Element<'a, Message> {
    let aqua = app.aqua;

    container(child)
        .width(Length::Fixed(width))
        .height(Length::Fixed(height))
        .padding(Padding::new(CARD_PAD))
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(if aqua.is_dark() {
                Color::from_rgba(1.0, 1.0, 1.0, 0.10)
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, 0.86)
            })),
            border: iced::Border {
                color: aqua.palette.control_border,
                width: 0.5,
                radius: metrics::CC_CARD_RADIUS.into(),
            },
            ..container::Style::default()
        })
        .el()
}

/// 卡片右上/右下角的小「…」：跳设置页（文档 5.7.8）。
fn more_dot<'a>(app: &App, message: Message) -> Element<'a, Message> {
    mouse_area(
        container(label("…", TextStyle::Body, app.aqua.palette.label_tertiary))
            .width(Length::Fixed(20.0))
            .height(Length::Fixed(16.0))
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .on_press(message)
    .interaction(iced::mouse::Interaction::Pointer)
    .el()
}

/// 单行卡片放完内容后，右下角再压一个「…」，不和右上角的开关抢位置。
fn with_more_bottom_right<'a>(
    app: &App,
    content: Element<'a, Message>,
    message: Message,
) -> Element<'a, Message> {
    let dot = container(more_dot(app, message))
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::End)
        .align_y(Alignment::End)
        .padding(Padding::new(4.0));
    iced::widget::stack![content, dot].el()
}

/// 连接类的一行：圆形徽标 + 名称 + 状态 + 右侧独立开关。
///
/// 以前整行都是开关：想点开 Wi-Fi 列表的人一按就把无线关了（文档 5.7.9 的
/// 点击陷阱）。现在只有右侧 switch 改射频状态，行体只负责展开列表。
#[allow(clippy::too_many_arguments)]
fn toggle_row<'a>(
    app: &'a App,
    kind: Sym,
    name: &'a str,
    status: &'a str,
    on: bool,
    toggle: Option<Toggle>,
    expand: Option<Expand>,
    open: bool,
    focused: bool,
    switch_focused: bool,
) -> Element<'a, Message> {
    let aqua = app.aqua;

    let badge = container(glyph::sym(
        kind,
        11.0,
        if on { Color::WHITE } else { aqua.palette.label },
    ))
    .width(Length::Fixed(26.0))
    .height(Length::Fixed(26.0))
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(if on {
            aqua.palette.accent
        } else {
            aqua.palette.fill_secondary
        })),
        border: iced::Border {
            color: Color::TRANSPARENT,
            width: 0.0,
            radius: aqua_theme::radius::pill(26.0).into(),
        },
        ..container::Style::default()
    });

    let mut body = row![
        badge,
        aqua_ui::gap(Length::Fixed(10.0), Length::Fixed(0.0)),
        column![
            label(name, TextStyle::Body, aqua.palette.label),
            // 卡片只有 124 内宽，右边还有开关：状态文字必须省略收尾，
            // 否则 SSID 会被裁成半截（"qingdao-5G" → "qingdao-"）。
            label_ellipsis(status, TextStyle::Footnote, aqua.palette.label_tertiary),
        ]
        .spacing(1.0)
        .width(Length::Fill),
    ]
    .align_y(Alignment::Center)
    .width(Length::Fill);

    // Wi-Fi / 蓝牙行右边已经有 switch，再塞一个 chevron 会把 SSID 挤成
    // 「qingda…」。macOS 的连接卡也没有这个箭头：行体本身可点展开。
    // 只有 VPN 这种没有 switch 的行才画 chevron，提示「点开有列表」。
    if expand.is_some() && toggle.is_none() {
        body = body.push(chevron(app, open));
    }

    // 只有 Wi-Fi / 蓝牙有「开关」语义；VPN 没有独立射频开关，只展开列表。
    if let Some(toggle) = toggle {
        if matches!(toggle, Toggle::Wifi | Toggle::Bluetooth) {
            body = body
                .push(aqua_ui::gap(6.0, 0.0))
                .push(switch(app, on, toggle, switch_focused));
        }
    }

    let content = container(body)
        .width(Length::Fill)
        .style(move |_theme| container::Style {
            border: iced::Border {
                color: if focused {
                    aqua.palette.focus_ring
                } else {
                    Color::TRANSPARENT
                },
                width: if focused { metrics::FOCUS_RING } else { 0.0 },
                radius: aqua_theme::radius::ROW.into(),
            },
            ..container::Style::default()
        })
        .el();
    match expand {
        Some(target) => mouse_area(content)
            .on_press(Message::ControlCenterExpand(Some(target)))
            .interaction(iced::mouse::Interaction::Pointer)
            .el(),
        None => content,
    }
}

/// 26×16 的独立开关：轨道强调色/灰、白色旋钮，和设置页的开关同一套视觉。
pub(crate) fn switch<'a>(
    app: &App,
    on: bool,
    toggle: Toggle,
    focused: bool,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let available = toggle.available_with(app.niri.sharing());
    let track = container(
        container(aqua_ui::gap(10.0, 10.0))
            .width(Length::Fixed(10.0))
            .height(Length::Fixed(10.0))
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(Color::WHITE)),
                border: iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: aqua_theme::radius::pill(10.0).into(),
                },
                ..container::Style::default()
            }),
    )
    .width(Length::Fixed(26.0))
    .height(Length::Fixed(16.0))
    .padding(Padding {
        top: 3.0,
        right: if on { 3.0 } else { 13.0 },
        bottom: 3.0,
        left: if on { 13.0 } else { 3.0 },
    })
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(if on {
            aqua.palette.accent
        } else {
            aqua.palette.fill_tertiary
        })),
        border: iced::Border {
            color: if focused {
                // 开关轨道本身就是强调蓝，再用蓝色焦点环会糊成一块；
                // 这里用 on-accent 的白色描边把「键盘正停在开关上」画出来。
                aqua.palette.label_on_accent
            } else if on {
                Color::TRANSPARENT
            } else {
                aqua.palette.control_border
            },
            width: if focused {
                metrics::FOCUS_RING
            } else if on {
                0.0
            } else {
                0.5
            },
            radius: aqua_theme::radius::pill(16.0).into(),
        },
        ..container::Style::default()
    });

    let area = mouse_area(track);
    if available {
        area.on_press(Message::ControlCenterToggle(toggle))
            .interaction(iced::mouse::Interaction::Pointer)
            .el()
    } else {
        area.interaction(iced::mouse::Interaction::NotAllowed).el()
    }
}

/// 单行卡片（专注 / 屏幕镜像）：内容整体垂直居中
fn tile<'a>(
    app: &'a App,
    kind: Sym,
    title: &'a str,
    status: &'a str,
    on: bool,
    toggle: Toggle,
    focused: bool,
) -> Element<'a, Message> {
    container(toggle_row(
        app,
        kind,
        title,
        status,
        on,
        Some(toggle),
        None,
        false,
        focused,
        false,
    ))
    .width(Length::Fill)
    .height(Length::Fill)
    .align_y(Alignment::Center)
    .el()
}

/// 滑杆卡片：标签贴顶、滑杆贴底。
///
/// 用 iced 自带的 `slider`：按下、拖动、拖出卡片都归它管，
/// 我们只负责样式（6px 胶囊轨道 + 白色圆点手柄）。
fn slider_card<'a>(
    app: &App,
    kind: Sym,
    title: &'a str,
    value: f32,
    on_change: fn(f32) -> Message,
    muted: Option<bool>,
    more: Option<Message>,
) -> Element<'a, Message> {
    let aqua = app.aqua;

    let card_w = metrics::CC_WIDTH - metrics::CC_PAD * 2.0;

    let fill = if aqua.is_dark() {
        Color::from_rgba(1.0, 1.0, 1.0, 0.92)
    } else {
        Color::from_rgba(0.0, 0.0, 0.0, 0.55)
    };
    let rest = aqua.palette.fill_primary;
    let handle = if aqua.is_dark() {
        Color::from_rgba(1.0, 1.0, 1.0, 0.92)
    } else {
        Color::WHITE
    };
    let edge = aqua.palette.control_border;

    let track = slider(0.0..=1.0, value, on_change)
        .step(0.01)
        .height(20.0)
        .width(Length::Fill)
        .style(move |_theme, _status| slider::Style {
            rail: Rail {
                backgrounds: (Background::Color(fill), Background::Color(rest)),
                width: 6.0,
                border: Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 3.0.into(),
                },
            },
            handle: Handle {
                shape: HandleShape::Circle { radius: 6.0 },
                background: Background::Color(handle),
                border_width: 0.5,
                border_color: edge,
            },
        });

    // 标签贴顶、滑杆贴底：中间用可伸缩的空隙撑开（macOS 的滑杆卡就是这个节奏）
    let mut head = row![
        glyph::sym_sized(kind, 12.0, 16.0, aqua.palette.label_secondary),
        aqua_ui::gap(Length::Fixed(6.0), Length::Fixed(0.0)),
        label(title, TextStyle::Body, aqua.palette.label),
    ]
    .align_y(Alignment::Center)
    .width(Length::Fill);

    // 音量卡右上角是喇叭：点一下静音/取消静音；静音时图标换成灰色。
    if let Some(muted) = muted {
        head = head.push(aqua_ui::gap(Length::Fill, Length::Shrink)).push(
            mouse_area(glyph::sym_sized(
                Sym::VOLUME,
                12.0,
                16.0,
                if muted {
                    aqua.palette.label_tertiary
                } else {
                    aqua.palette.label_secondary
                },
            ))
            .on_press(Message::ToggleMute)
            .interaction(iced::mouse::Interaction::Pointer)
            .el(),
        );
    }

    if let Some(message) = more {
        head = head
            .push(aqua_ui::gap(Length::Fill, Length::Shrink))
            .push(more_dot(app, message));
    }

    let inner = container(column![
        head,
        aqua_ui::gap(Length::Fill, Length::Fill),
        track,
    ])
    .height(Length::Fill);

    card(app, inner, card_w, metrics::CC_CARD_H)
}

/// 控制中心要不要显示「正在播放」：只有真有播放器（MPRIS 在线且报了曲名）才显示。
fn shows_now_playing(app: &App) -> bool {
    app.bridge.has_media()
}

fn now_playing<'a>(app: &'a App) -> Element<'a, Message> {
    let aqua = app.aqua;
    let card_w = metrics::CC_WIDTH - metrics::CC_PAD * 2.0;

    // 曲名/歌手都取播放器报的真值（`shows_now_playing` 已经保证有标题）。
    let title = app.bridge.media.title.as_str();
    let artist = app.bridge.media.artist.as_str();
    let subtitle = app
        .bridge
        .lyrics
        .as_ref()
        .and_then(|lyrics: &aqua_bridge::LyricsState| lyrics.current_text())
        .unwrap_or(artist);

    let art: Element<'a, Message> = match app
        .bridge
        .media
        .art_path
        .as_deref()
        .filter(|path| std::path::Path::new(path).is_file())
    {
        Some(path) => container(
            iced::widget::image(crate::assets::thumb_handle(path, 104, 104))
                .width(52.0)
                .height(52.0)
                .content_fit(iced::ContentFit::Cover),
        )
        .width(Length::Fixed(52.0))
        .height(Length::Fixed(52.0))
        .clip(true)
        .style(move |_theme| container::Style {
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: aqua_theme::radius::pill(16.0).into(),
            },
            ..container::Style::default()
        })
        .el(),
        None => container(aqua_ui::gap(Length::Fill, Length::Fill))
            .width(Length::Fixed(52.0))
            .height(Length::Fixed(52.0))
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::vertical(
                    aqua.palette.accent,
                    aqua.palette.purple,
                )),
                border: iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: aqua_theme::radius::pill(16.0).into(),
                },
                ..container::Style::default()
            })
            .el(),
    };

    let controls = row![
        media_button(
            icons::Glyph::Previous,
            Message::MediaPrevious,
            aqua.palette.label,
        ),
        media_button(
            if app.bridge.media.playing {
                icons::Glyph::Pause
            } else {
                icons::Glyph::Play
            },
            Message::MediaPlayPause,
            aqua.palette.label,
        ),
        media_button(icons::Glyph::Next, Message::MediaNext, aqua.palette.label),
    ]
    .spacing(12.0)
    .align_y(Alignment::Center);

    let body = row![
        art,
        aqua_ui::gap(Length::Fixed(12.0), Length::Fixed(0.0)),
        column![
            label(title, TextStyle::BodyEmphasized, aqua.palette.label),
            label(subtitle, TextStyle::Footnote, aqua.palette.label_tertiary),
        ]
        .spacing(2.0)
        .width(Length::Fill),
        controls,
    ]
    .align_y(Alignment::Center);

    container(body)
        .width(Length::Fixed(card_w))
        .height(Length::Fixed(metrics::CC_CARD_H))
        .padding(Padding::new(CARD_PAD))
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(if aqua.is_dark() {
                Color::from_rgba(1.0, 1.0, 1.0, 0.10)
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, 0.86)
            })),
            border: iced::Border {
                color: aqua.palette.control_border,
                width: 0.5,
                radius: metrics::CC_CARD_RADIUS.into(),
            },
            ..container::Style::default()
        })
        .el()
}

/// 「正在播放」右侧的媒体键：图标 + 可点击区域，鼠标悬停变手型。
fn media_button<'a>(glyph: icons::Glyph, message: Message, color: Color) -> Element<'a, Message> {
    mouse_area(icons::icon(glyph, 14.0, color))
        .on_press(message)
        .interaction(iced::mouse::Interaction::Pointer)
        .el()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggles_flip_one_flag_at_a_time() {
        // 断言的是中文文案，先把全局语言锁到中文
        crate::i18n::set_lang(crate::i18n::Lang::Zh);
        let mut state = State::default();

        state.toggle(Toggle::Wifi);
        assert!(!state.wifi);
        assert_eq!(state.wifi_text(), "关闭");
        assert!(state.bluetooth, "别的开关不能被带着一起翻");

        state.toggle(Toggle::Wifi);
        assert!(state.wifi);
        assert_eq!(state.wifi_text(), "qingdao-5G");

        state.toggle(Toggle::Focus);
        assert!(state.focus);
        assert_eq!(state.focus_text(), "开启");
    }

    /// 文案与开关必须是同一份状态：关掉 Wi-Fi 就不该还报着网络名
    #[test]
    fn status_texts_follow_the_state() {
        crate::i18n::set_lang(crate::i18n::Lang::Zh);
        let off = State {
            wifi: false,
            bluetooth: false,
            focus: false,
            mirroring: false,
            ..State::default()
        };

        assert_eq!(off.wifi_text(), "关闭");
        assert_eq!(off.bluetooth_text(), "关闭");
        assert!(Toggle::Wifi.available());
        assert_eq!(off.focus_text(), "关闭");
        assert_eq!(off.mirroring_unavailable_text(), "未检测到显示器");
    }

    /// 服务层只报了「Wi-Fi 开着」但没报名字时，别显示一个空字符串
    #[test]
    fn wifi_text_falls_back_when_ssid_is_unknown() {
        crate::i18n::set_lang(crate::i18n::Lang::Zh);
        let mut state = State::default();
        state.wifi_ssid.clear();
        assert_eq!(state.wifi_text(), "已开启");
        state.wifi_ssid = "aqua-lab".to_string();
        assert_eq!(state.wifi_text(), "aqua-lab");
    }

    #[test]
    fn default_sliders_match_the_design_frame() {
        let state = State::default();
        assert!((state.brightness - 0.62).abs() < f32::EPSILON);
        assert!((state.volume - 0.38).abs() < f32::EPSILON);
    }

    /// 屏幕镜像没有 Cast 时不能点：点了什么也不会发生，必须置灰。
    #[test]
    fn mirroring_is_greyed_out_without_a_cast() {
        crate::i18n::set_lang(crate::i18n::Lang::Zh);
        assert!(
            !Toggle::Mirroring.available_with(false),
            "没有 Cast 时不该可点"
        );
        assert!(
            Toggle::Mirroring.available_with(true),
            "有 Cast 时点它 = 停止共享"
        );
        assert!(Toggle::Wifi.available_with(false));

        let text = State::default().mirroring_unavailable_text();
        assert_eq!(text, "未检测到显示器");
        assert_ne!(text, "关闭", "别用「关闭」冒充一个能开的开关");
    }

    /// 没有播放器就不摆假卡片：占位曲名必须从默认状态里消失。
    #[test]
    fn no_placeholder_track_without_a_player() {
        let state = State::default();
        assert!(state.media_title.is_empty());
        assert!(state.media_subtitle.is_empty());

        let bridge = crate::bridge::State::default();
        assert!(!bridge.has_media(), "默认桥没有播放器，卡片不该出现");
    }
}
