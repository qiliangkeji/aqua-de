//! 菜单栏状态格的下拉面板（文档 5.7 的 5.7.1–5.7.7）。
//!
//! macOS 的状态区每一项都是一个菜单：Wi-Fi 有网络列表、蓝牙有设备列表、
//! 声音有输出设备、电池有电源模式、输入法有输入源、天气有详情。以前这些
//! 格子全都 `ToggleControlCenter`，点开只有一个开关，用户没法在菜单栏上
//! 完成「换网络 / 连耳机 / 换输出 / 换输入法」这几件最高频的事。
//!
//! 这里是一块独立表面（`Kind::StatusMenu`），内容和控制中心的卡片共用桥的
//! 快照；面板宽度固定、高度按内容量，锚在对应状态格下方，超出屏幕右边会
//! 往左收。

use aqua_bridge::PowerMode;
use aqua_theme::TextStyle;
use aqua_ui::{IntoElement, label, label_ellipsis};
use iced::widget::{column, container, mouse_area, row, text_input};
use iced::{Alignment, Background, Border, Color, Element, Length, Padding};

use crate::app::{App, Message};
use crate::apps::settings::Pane;
use crate::control_center::{self, Toggle};
use crate::i18n::t;

/// 面板宽度。macOS 的 Wi-Fi 菜单大约 270pt，这里取同一个量级。
pub const WIDTH: f32 = 276.0;
const PAD: f32 = 8.0;
const ROW_H: f32 = 28.0;
const MAX_LIST: usize = 6;

/// 哪一格的下拉面板。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Wifi,
    Bluetooth,
    Sound,
    Battery,
    Ime,
    Weather,
}

/// 面板状态。放在 `App` 里，视图只读。
#[derive(Debug, Clone, PartialEq)]
pub struct State {
    pub panel: Panel,
    /// 面板左边缘（屏幕坐标）。
    pub x: f32,
    /// 正在输入密码的 SSID；`None` = 没弹密码框。
    pub wifi_password_for: Option<String>,
    pub wifi_password: String,
    /// 「其他网络…」展开的 SSID 输入框。
    pub other_wifi: bool,
    pub other_ssid: String,
    /// 鼠标停在第几行（只用于高亮，点击仍按行自己的消息）。
    pub hover: Option<usize>,
}

impl Panel {
    /// 出图/脚本用的稳定名字（`AQUA_SHOT_STATUS=wifi`）。
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_lowercase().as_str() {
            "wifi" | "wi-fi" => Some(Self::Wifi),
            "bluetooth" | "bt" => Some(Self::Bluetooth),
            "sound" | "volume" | "audio" => Some(Self::Sound),
            "battery" | "power" => Some(Self::Battery),
            "ime" | "input" => Some(Self::Ime),
            "weather" => Some(Self::Weather),
            _ => None,
        }
    }
}

impl State {
    pub fn new(panel: Panel, x: f32) -> Self {
        Self {
            panel,
            x,
            wifi_password_for: None,
            wifi_password: String::new(),
            other_wifi: false,
            other_ssid: String::new(),
            hover: None,
        }
    }
}

/// 面板里的动作。`App` 负责解释成桥命令/设置跳转。
#[derive(Debug, Clone)]
pub enum Msg {
    Hover(Option<usize>),
    WifiTurnOn,
    WifiTurnOff,
    WifiPick(String),
    WifiPassword(String),
    WifiJoin,
    WifiDisconnect,
    WifiOtherToggle,
    WifiOtherSsid(String),
    WifiOtherJoin,
    Rescan,
    VpnToggle(String),
    BluetoothToggle(String),
    OutputPick(String),
    PowerMode(PowerMode),
    BatteryWarn,
    ImePick(usize),
    ImeToggle,
    /// 切到 fcitx5 的拼音（没在跑就先拉起来）
    ImePinyin,
    /// 收起输入法，走 xkb 英文键盘
    ImeEnglish,
    HideWeather,
    Settings(Pane),
}

pub fn input_id() -> iced::widget::Id {
    iced::widget::Id::new("aqua.status-menu.wifi-password")
}

pub fn other_input_id() -> iced::widget::Id {
    iced::widget::Id::new("aqua.status-menu.wifi-other")
}

pub fn view(app: &App) -> Element<'_, Message> {
    let Some(state) = &app.status_menu else {
        return aqua_ui::gap(Length::Fill, Length::Fill);
    };
    let aqua = app.aqua;

    let mut body = Body::new(app, state);

    match state.panel {
        Panel::Wifi => wifi(&mut body, state),
        Panel::Bluetooth => bluetooth(&mut body, state),
        Panel::Sound => sound(&mut body, state),
        Panel::Battery => battery(&mut body, state),
        Panel::Ime => ime(&mut body, state),
        Panel::Weather => weather(&mut body, state),
    }

    container(body.finish())
        .width(Length::Fixed(WIDTH))
        .padding(Padding::new(PAD))
        .style(move |_theme| aqua_ui::glass::material(aqua, 12.0, aqua_theme::Elevation::Menu))
        .el()
}

// ─────────────────────────────────────────────────────────────────────────────
// 行构造
// ─────────────────────────────────────────────────────────────────────────────

/// 逐行累加的面板体，顺便维护「这一行是第几行」给悬停高亮用。
struct Body<'a> {
    app: &'a App,
    hover: Option<usize>,
    index: usize,
    rows: Vec<Element<'a, Message>>,
}

impl<'a> Body<'a> {
    fn new(app: &'a App, state: &State) -> Self {
        Self {
            app,
            hover: state.hover,
            index: 0,
            rows: Vec::new(),
        }
    }

    fn next_index(&mut self) -> usize {
        let index = self.index;
        self.index += 1;
        index
    }

    fn push(&mut self, element: Element<'a, Message>) {
        self.rows.push(element);
    }

    /// 一行普通菜单项：图标/勾 + 标题 + 右侧说明 + 可选动作。
    fn line(
        &mut self,
        title: impl Into<String>,
        detail: Option<String>,
        checked: bool,
        action: Option<Msg>,
    ) {
        let index = self.next_index();
        let app = self.app;
        let aqua = app.aqua;
        let hovered = self.hover == Some(index);
        let enabled = action.is_some();

        let title = title.into();
        let mut left = row![].align_y(Alignment::Center).spacing(7.0);
        let check: Element<'a, Message> = if checked {
            label("✓", TextStyle::Footnote, aqua.palette.accent)
        } else {
            aqua_ui::gap(10.0, 0.0).el()
        };
        left = left.push(
            container(check)
                .width(Length::Fixed(12.0))
                .align_x(Alignment::Center)
                .el(),
        );

        left = left.push(label_ellipsis(
            title,
            TextStyle::Body,
            if enabled {
                aqua.palette.label
            } else {
                aqua.palette.label_tertiary
            },
        ));
        if let Some(detail) = detail {
            left = left.push(label(
                detail,
                TextStyle::Footnote,
                aqua.palette.label_tertiary,
            ));
        }

        let row = container(left)
            .width(Length::Fill)
            .height(Length::Fixed(ROW_H))
            .padding(Padding {
                top: 0.0,
                right: 8.0,
                bottom: 0.0,
                left: 8.0,
            })
            .align_y(Alignment::Center)
            .style(move |_theme| container::Style {
                background: hovered.then_some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
                border: iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 6.0.into(),
                },
                ..container::Style::default()
            });

        let element: Element<'a, Message> = match action {
            Some(action) => mouse_area(row)
                .on_press(Message::StatusMenuMsg(action))
                .on_enter(Message::StatusMenuMsg(Msg::Hover(Some(index))))
                .on_exit(Message::StatusMenuMsg(Msg::Hover(None)))
                .interaction(iced::mouse::Interaction::Pointer)
                .el(),
            None => container(row).el(),
        };
        self.push(element);
    }

    /// 纯文字行（设置入口、其他网络…），视觉上比列表项轻一点。
    fn link(&mut self, text: &'static str, action: Msg) {
        self.line(text, None, false, Some(action));
    }

    fn section(&mut self, text: &'static str) {
        self.push(
            container(label(
                text,
                TextStyle::Caption,
                self.app.aqua.palette.label_tertiary,
            ))
            .padding(Padding {
                top: 8.0,
                right: 8.0,
                bottom: 3.0,
                left: 8.0,
            })
            .width(Length::Fill)
            .el(),
        );
    }

    fn separator(&mut self) {
        let separator = self.app.aqua.palette.separator;
        self.push(
            container(aqua_ui::gap(Length::Fill, Length::Fixed(1.0)))
                .width(Length::Fill)
                .height(Length::Fixed(1.0))
                .style(move |_theme| container::Style {
                    background: Some(aqua_ui::glass::solid(separator)),
                    ..container::Style::default()
                })
                .el(),
        );
        self.push(aqua_ui::gap(0.0, 5.0));
    }

    /// Wi-Fi / 蓝牙标题行：左侧标题，右侧独立开关（行体不绑开关，5.7.9）。
    fn head(&mut self, title: &'static str, on: bool, toggle: Option<Toggle>) {
        let aqua = self.app.aqua;
        let mut content = row![
            label(title, TextStyle::Headline, aqua.palette.label),
            aqua_ui::gap(Length::Fill, Length::Shrink),
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill);
        if let Some(toggle) = toggle {
            content = content.push(control_center::switch(self.app, on, toggle, false));
        }
        self.push(
            container(content)
                .width(Length::Fill)
                .padding(Padding {
                    top: 2.0,
                    right: 8.0,
                    bottom: 6.0,
                    left: 8.0,
                })
                .el(),
        );
    }

    fn finish(self) -> Element<'a, Message> {
        column(self.rows).spacing(1.0).width(Length::Fill).el()
    }
}

/// 带提示文字的输入框。iced 这一版的 `text_input` 没有内边距参数，
/// 内边距放在外层容器上（和 polkit 卡片同一套做法）。
fn field<'a>(
    app: &App,
    id: iced::widget::Id,
    placeholder: &'static str,
    value: &'a str,
    on_input: fn(String) -> Message,
    on_submit: Message,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    container(
        text_input(placeholder, value)
            .id(id)
            .on_input(on_input)
            .on_submit(on_submit)
            .size(13)
            .width(Length::Fill)
            .style(move |_theme, _status| text_input::Style {
                background: Background::Color(aqua.palette.fill_secondary),
                border: Border {
                    color: aqua.palette.separator,
                    width: 1.0,
                    radius: 6.0.into(),
                },
                placeholder: aqua.palette.label_tertiary,
                value: aqua.text(),
                selection: aqua.palette.accent.scale_alpha(0.35),
            }),
    )
    .padding(Padding {
        top: 4.0,
        right: 8.0,
        bottom: 4.0,
        left: 8.0,
    })
    .width(Length::Fill)
    .el()
}

/// 声音面板里的总音量滑杆（控制中心的声音卡也复用它）。
pub(crate) fn volume_slider(app: &App) -> Element<'_, Message> {
    use iced::widget::slider::{self, Handle, HandleShape, Rail};
    let aqua = app.aqua;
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

    iced::widget::slider(0.0..=1.0, app.cc.volume, Message::VolumeChanged)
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
        })
        .el()
}

fn action_button<'a>(app: &App, text: &'static str, msg: Msg) -> Element<'a, Message> {
    let aqua = app.aqua;
    let button = container(label(text, TextStyle::Footnote, Color::WHITE))
        .padding(Padding {
            top: 5.0,
            right: 10.0,
            bottom: 5.0,
            left: 10.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.accent)),
            border: Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 6.0.into(),
            },
            ..container::Style::default()
        });

    container(
        mouse_area(button)
            .on_press(Message::StatusMenuMsg(msg))
            .interaction(iced::mouse::Interaction::Pointer),
    )
    .align_x(Alignment::End)
    .width(Length::Fill)
    .padding(Padding {
        top: 2.0,
        right: 8.0,
        bottom: 4.0,
        left: 8.0,
    })
    .el()
}

// ─────────────────────────────────────────────────────────────────────────────
// Wi-Fi
// ─────────────────────────────────────────────────────────────────────────────

fn wifi<'a>(body: &mut Body<'a>, state: &'a State) {
    let app = body.app;
    let network = &app.bridge.network;
    let on = app.cc.wifi && (!app.bridge.online || network.wifi);
    body.head("Wi-Fi", on, Some(Toggle::Wifi));

    if !on {
        body.line(
            t("打开 Wi-Fi", "Turn Wi-Fi On"),
            None,
            false,
            Some(Msg::WifiTurnOn),
        );
        body.link(
            t("网络设置…", "Network Settings…"),
            Msg::Settings(Pane::Network),
        );
        return;
    }

    if !network.ssid.is_empty() {
        let detail = Some(t("已连接", "Connected").to_string());
        body.line(
            network.ssid.clone(),
            detail,
            true,
            Some(Msg::WifiDisconnect),
        );
    }

    // 已知网络：NM 里保存过的 SSID（扫描结果未必包含它们）。
    let saved: Vec<String> = network
        .wifi_networks
        .iter()
        .filter(|item| item.saved && !item.ssid.is_empty() && !item.connected)
        .map(|item| item.ssid.clone())
        .collect();
    if !saved.is_empty() {
        body.section(t("已知网络", "Known Networks"));
        for ssid in saved.into_iter().take(MAX_LIST) {
            let secure = network
                .wifi_networks
                .iter()
                .find(|item| item.ssid == ssid)
                .map(|item| !item.security.is_empty())
                .unwrap_or(true);
            let detail = secure.then(|| t("安全", "Secure").to_string());
            body.line(ssid.clone(), detail, false, Some(Msg::WifiPick(ssid)));
        }
    }

    // 扫描结果：离当前网络最近的一批。已保存/已连接的上面已经列过。
    let nearby: Vec<_> = network
        .wifi_networks
        .iter()
        .filter(|item| !item.ssid.is_empty() && !item.connected && !item.saved)
        .take(MAX_LIST)
        .collect();
    body.section(t("附近的网络", "Nearby Networks"));
    if nearby.is_empty() {
        body.line(
            if network.scanning_wifi {
                t("正在扫描…", "Scanning…")
            } else {
                t("没有发现其他网络", "No Other Networks")
            },
            None,
            false,
            None,
        );
    } else {
        for item in nearby {
            let detail = if item.security.is_empty() {
                Some(format!("{}%", item.signal.min(100)))
            } else {
                Some(format!("{}% · {}", item.signal.min(100), item.security))
            };
            body.line(
                item.ssid.clone(),
                detail,
                false,
                Some(Msg::WifiPick(item.ssid.clone())),
            );
        }
    }

    // 密码框：选中加密网络后原地出现，不跳设置页。
    if let Some(ssid) = &state.wifi_password_for {
        body.section(t("输入密码", "Enter Password"));
        body.push(
            container(column![
                label(
                    format!("「{ssid}」"),
                    TextStyle::Footnote,
                    app.aqua.palette.label_secondary
                ),
                aqua_ui::gap(0.0, 4.0),
                field(
                    app,
                    input_id(),
                    t("密码", "Password"),
                    &state.wifi_password,
                    |value| Message::StatusMenuMsg(Msg::WifiPassword(value)),
                    Message::StatusMenuMsg(Msg::WifiJoin),
                ),
                aqua_ui::gap(0.0, 6.0),
                action_button(app, t("加入", "Join"), Msg::WifiJoin),
            ])
            .padding(Padding {
                top: 2.0,
                right: 8.0,
                bottom: 4.0,
                left: 8.0,
            })
            .width(Length::Fill)
            .el(),
        );
    }

    // 其他网络：隐藏 SSID 或扫描没列出来的，手动输名字加入。
    if state.other_wifi {
        body.section(t("其他网络", "Other Network"));
        body.push(
            container(column![
                field(
                    app,
                    other_input_id(),
                    t("网络名称", "Network Name"),
                    &state.other_ssid,
                    |value| Message::StatusMenuMsg(Msg::WifiOtherSsid(value)),
                    Message::StatusMenuMsg(Msg::WifiOtherJoin),
                ),
                aqua_ui::gap(0.0, 6.0),
                action_button(app, t("加入", "Join"), Msg::WifiOtherJoin),
            ])
            .padding(Padding {
                top: 2.0,
                right: 8.0,
                bottom: 4.0,
                left: 8.0,
            })
            .width(Length::Fill)
            .el(),
        );
    } else {
        body.link(t("其他网络…", "Other Network…"), Msg::WifiOtherToggle);
    }

    body.link(t("重新扫描", "Scan Again"), Msg::Rescan);
    // 热点表单在设置→网络；菜单里给一条直达入口（5.7.1）。
    body.link(
        t("创建网络 / 热点…", "Create Network / Hotspot…"),
        Msg::Settings(Pane::Network),
    );
    body.line(
        t("关闭 Wi-Fi", "Turn Wi-Fi Off"),
        None,
        false,
        Some(Msg::WifiTurnOff),
    );

    // VPN 也住在 Wi-Fi 菜单里（macOS 的位置）。
    let vpns = &network.vpn_connections;
    if !vpns.is_empty() || network.vpn_connected {
        body.separator();
        body.section(t("VPN", "VPN"));
        if network.vpn_connected {
            let name = if network.vpn_name.is_empty() {
                t("VPN", "VPN").to_string()
            } else {
                network.vpn_name.clone()
            };
            body.line(name, Some(t("已连接", "Connected").to_string()), true, None);
            if !network.vpn_name.is_empty() {
                body.line(
                    t("断开 VPN", "Disconnect VPN"),
                    None,
                    false,
                    Some(Msg::VpnToggle(network.vpn_name.clone())),
                );
            }
        }
        for name in vpns.iter().filter(|name| **name != network.vpn_name) {
            body.line(
                name.clone(),
                Some(t("未连接", "Not Connected").to_string()),
                false,
                Some(Msg::VpnToggle(name.clone())),
            );
        }
    }

    body.separator();
    body.link(
        t("网络设置…", "Network Settings…"),
        Msg::Settings(Pane::Network),
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// 蓝牙 / 声音 / 电池 / 输入法 / 天气
// ─────────────────────────────────────────────────────────────────────────────

fn bluetooth(body: &mut Body<'_>, _state: &State) {
    let app = body.app;
    let network = &app.bridge.network;
    let on = app.cc.bluetooth && (!app.bridge.online || network.bluetooth);
    body.head(t("蓝牙", "Bluetooth"), on, Some(Toggle::Bluetooth));

    if !on {
        body.line(
            t("打开蓝牙以连接设备", "Turn on Bluetooth to connect devices"),
            None,
            false,
            None,
        );
        body.link(
            t("蓝牙设置…", "Bluetooth Settings…"),
            Msg::Settings(Pane::Network),
        );
        return;
    }

    let paired: Vec<_> = network
        .bluetooth_devices
        .iter()
        .filter(|device| device.paired)
        .collect();
    body.section(t("已配对的设备", "Paired Devices"));
    if paired.is_empty() {
        body.line(
            t("没有已配对的设备", "No Paired Devices"),
            None,
            false,
            None,
        );
    } else {
        for device in paired {
            let detail = if device.connected {
                Some(t("已连接", "Connected").to_string())
            } else {
                Some(t("已配对", "Paired").to_string())
            };
            body.line(
                if device.name.is_empty() {
                    device.mac.clone()
                } else {
                    device.name.clone()
                },
                detail,
                device.connected,
                Some(Msg::BluetoothToggle(device.mac.clone())),
            );
        }
    }

    let nearby: Vec<_> = network
        .bluetooth_devices
        .iter()
        .filter(|device| !device.paired)
        .take(MAX_LIST)
        .collect();
    body.section(t("附近的设备", "Nearby Devices"));
    if nearby.is_empty() {
        body.line(
            if network.scanning_bluetooth {
                t("正在查找…", "Searching…")
            } else {
                t("没有发现其他设备", "No Other Devices")
            },
            None,
            false,
            None,
        );
    } else {
        for device in nearby {
            body.line(
                if device.name.is_empty() {
                    device.mac.clone()
                } else {
                    device.name.clone()
                },
                None,
                false,
                Some(Msg::BluetoothToggle(device.mac.clone())),
            );
        }
    }

    body.separator();
    body.link(
        t("蓝牙设置…", "Bluetooth Settings…"),
        Msg::Settings(Pane::Network),
    );
}

fn sound(body: &mut Body<'_>, _state: &State) {
    let app = body.app;
    let devices = &app.bridge.audio_devices;
    let current = devices
        .sinks
        .iter()
        .find(|device| device.is_default)
        .or_else(|| devices.sinks.first());

    body.head(t("声音", "Sound"), true, None);
    body.push(
        container(column![
            label(
                current
                    .map(|device| device.description.as_str())
                    .unwrap_or(t("没有输出设备", "No Output Device")),
                TextStyle::Footnote,
                app.aqua.palette.label_secondary,
            ),
            aqua_ui::gap(0.0, 4.0),
            volume_slider(app),
        ])
        .padding(Padding {
            top: 2.0,
            right: 8.0,
            bottom: 6.0,
            left: 8.0,
        })
        .width(Length::Fill)
        .el(),
    );

    body.section(t("输出", "Output"));
    if devices.sinks.is_empty() {
        body.line(
            t("没有可用的输出设备", "No Output Devices"),
            None,
            false,
            None,
        );
    } else {
        for device in devices.sinks.iter().take(MAX_LIST) {
            body.line(
                if device.description.is_empty() {
                    device.name.clone()
                } else {
                    device.description.clone()
                },
                None,
                device.is_default,
                Some(Msg::OutputPick(device.name.clone())),
            );
        }
    }

    body.separator();
    body.link(
        t("声音设置…", "Sound Settings…"),
        Msg::Settings(Pane::Sound),
    );
}

fn battery(body: &mut Body<'_>, _state: &State) {
    let app = body.app;
    let Some(battery) = app.bridge.battery else {
        body.head(t("电池", "Battery"), true, None);
        body.line(t("没有检测到电池", "No Battery"), None, false, None);
        body.link(
            t("电池设置…", "Battery Settings…"),
            Msg::Settings(Pane::Battery),
        );
        return;
    };

    body.head(t("电池", "Battery"), true, None);
    let status = if battery.charging {
        t("正在充电", "Charging").to_string()
    } else {
        t("电池供电", "On Battery").to_string()
    };
    body.push(
        container(
            row![
                label(
                    format!("{}%", battery.percent.min(100)),
                    TextStyle::Title2,
                    if battery.charging {
                        app.aqua.palette.accent
                    } else {
                        app.aqua.palette.label
                    },
                ),
                aqua_ui::gap(Length::Fill, Length::Shrink),
                label(
                    status,
                    TextStyle::Footnote,
                    app.aqua.palette.label_secondary
                ),
            ]
            .align_y(Alignment::Center),
        )
        .padding(Padding {
            top: 0.0,
            right: 8.0,
            bottom: 6.0,
            left: 8.0,
        })
        .width(Length::Fill)
        .el(),
    );

    body.section(t("电源模式", "Power Mode"));
    let current = app.bridge.power;
    for (mode, zh, en) in [
        (PowerMode::Performance, "高性能", "High Power"),
        (PowerMode::Balanced, "平衡", "Balanced"),
        (PowerMode::PowerSaver, "节能", "Low Power"),
    ] {
        body.line(t(zh, en), None, current == mode, Some(Msg::PowerMode(mode)));
    }

    body.separator();
    let warn = if app.settings.low_battery_warn == 0 {
        t("关闭", "Off").to_string()
    } else {
        format!("{}%", app.settings.low_battery_warn)
    };
    body.line(
        format!("{}：{}", t("低电量提醒", "Low Battery Warning"), warn),
        Some(t("点击调整", "Click to adjust").to_string()),
        false,
        Some(Msg::BatteryWarn),
    );
    body.link(
        t("电池设置…", "Battery Settings…"),
        Msg::Settings(Pane::Battery),
    );
}

fn ime(body: &mut Body<'_>, _state: &State) {
    let app = body.app;
    body.head(t("输入源", "Input Source"), true, None);

    // ── fcitx5：真正的中文输入 ───────────────────────────────────────────
    //
    // 以前这里只有「输入法：xxx」和下面 niri 的 xkb 布局。xkb 的 `cn`
    // 布局只改标点和键位，**打不出汉字**；用户点「拼音」其实只是换了键盘布局。
    // 现在把 fcitx5 的拼音/英文当成两个明确的输入源列出来，没启动时先启动。
    if crate::ime::available() {
        body.section(t("输入法", "Input Method"));
        match crate::ime::current() {
            Some(name) => {
                let pinyin = crate::ime::short_name(&name) == t("拼", "拼");
                body.line(
                    t("拼音", "Pinyin"),
                    Some(t("中文", "Chinese").to_string()),
                    pinyin,
                    Some(Msg::ImePinyin),
                );
                body.line(
                    t("英文键盘", "English Keyboard"),
                    Some("EN".to_string()),
                    !pinyin,
                    Some(Msg::ImeEnglish),
                );
                body.line(
                    format!("{}：{}", t("当前", "Current"), name),
                    None,
                    false,
                    None,
                );
            }
            None => {
                if crate::ime::pinyin_installed() {
                    body.line(
                        t("启用拼音输入法", "Enable Pinyin"),
                        Some("fcitx5".to_string()),
                        false,
                        Some(Msg::ImePinyin),
                    );
                } else {
                    body.line(
                        t(
                            "已装 fcitx5，但没有中文引擎",
                            "fcitx5 is installed without a Chinese engine",
                        ),
                        None,
                        false,
                        None,
                    );
                }
            }
        }
        body.separator();
    }

    // ── niri 的 xkb 布局：只负责键盘布局，不是输入法 ────────────────────
    let layouts = &app.niri.layouts;
    body.section(t("键盘布局", "Keyboard Layouts"));
    if layouts.names.is_empty() {
        body.line(
            t("没有可用的键盘布局", "No Keyboard Layouts"),
            None,
            false,
            None,
        );
    } else {
        let current = layouts.current as usize;
        for (index, name) in layouts.names.iter().enumerate().take(MAX_LIST) {
            body.line(
                name.clone(),
                // niri 的短名（「拼」/「US」）和菜单栏那一格是同一个来源。
                Some(short_layout(name)),
                index == current,
                Some(Msg::ImePick(index)),
            );
        }
    }

    body.separator();
    body.link(
        t("键盘设置…", "Keyboard Settings…"),
        Msg::Settings(Pane::Keyboard),
    );
}

/// 和 `aqua_niri::Layouts::short` 同一套规则：中文布局给「拼」，英文给括号里
/// 的两位地区码，认不出来的名字退首字母。
fn short_layout(name: &str) -> String {
    let lower = name.to_lowercase();
    // 这里只是 xkb 键盘布局，不是拼音输入法：别再用「拼」让它看起来像
    // 能打汉字。中文布局统一标 CN，真正的拼音入口在上面的「输入法」段。
    if lower.contains("chinese") || lower.contains("pinyin") || name.contains('中') {
        return "CN".to_string();
    }
    if let Some(inner) = name.rsplit('(').next().and_then(|s| s.strip_suffix(')')) {
        let inner = inner.trim();
        if (2..=3).contains(&inner.len()) {
            return inner.to_uppercase();
        }
    }
    name.chars()
        .next()
        .map(|c| c.to_uppercase().collect::<String>())
        .unwrap_or_default()
}

fn weather(body: &mut Body<'_>, _state: &State) {
    let app = body.app;
    let Some(weather) = app.bridge.weather.as_ref() else {
        body.head(t("天气", "Weather"), true, None);
        body.line(
            t("暂时没有天气数据", "Weather data is unavailable"),
            None,
            false,
            None,
        );
        body.separator();
        body.link(t("隐藏天气", "Hide Weather"), Msg::HideWeather);
        return;
    };

    body.push(
        container(
            column![
                label(
                    format!("{}°", weather.temp_c),
                    TextStyle::Title1,
                    app.aqua.palette.label,
                ),
                label(
                    weather.description.clone(),
                    TextStyle::Body,
                    app.aqua.palette.label_secondary,
                ),
                label(
                    weather.city.clone(),
                    TextStyle::Footnote,
                    app.aqua.palette.label_tertiary,
                ),
            ]
            .spacing(3.0),
        )
        .padding(Padding {
            top: 2.0,
            right: 8.0,
            bottom: 8.0,
            left: 8.0,
        })
        .width(Length::Fill)
        .el(),
    );

    body.separator();
    body.link(t("隐藏天气", "Hide Weather"), Msg::HideWeather);
}
