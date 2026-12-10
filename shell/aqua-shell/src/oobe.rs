//! 首次开机向导（OOBE）。
//!
//! 形态按全屏向导，共五页：语言 / 地区与时区 / 键盘 / 账户 / 摘要。
//!
//! ## 为什么是独立窗口，不是 layer surface
//!
//! 真机桌面走 `--layer-shell`（菜单栏 / Dock / 桌面各一块 layer surface），
//! 但向导要的是「一块能收键盘的普通窗口」：`engine` 那套表面布局是按桌面
//! 三件套算的，往里塞一块全屏 OOBE 会牵动 surfaces / engine 的每一处尺寸判断。
//! 这里直接走 iced 自己的窗口路径（和 Windows 预览壳同一条），niri 把它当普通
//! 窗口铺满屏，键盘 / 焦点都是原生行为。
//!
//! ## 账户与密码为什么在向导里
//!
//! 系统只有一种形态：ISO 启动就是正式系统，没有「安装到磁盘」这一步，也就没有
//! 安装器来建账户。所以**账户是向导的责任**：用户名、显示名、密码在这一页填，
//! 写进 `/run/aqua/account.env`（0600，只活在本次启动的 tmpfs 里），然后请求
//! 整会话 relogin —— niri 退出后由 `/init` 以 root 落盘（改名、搬状态盘上的
//! 家目录、加组、`chpasswd`），再 `exec /init` 用新身份重拉会话。
//!
//! 为什么不在这里直接改：向导以普通用户身份跑，写不了 `/etc/passwd`、
//! `/etc/shadow`，也搬不动状态盘上的家目录；而且改名时旧会话还在跑，root 侧
//! 落盘必须等会话退出。
//!
//! ## 向导不能被绕过
//!
//! 没有「跳过」：账户页不填完，主按钮就是灰的；向导没写完就退出时
//! `aqua-session` 会再拉一次（而不是回落桌面）。否则用户会落进一个**没有密码
//! 的默认账户**桌面 —— 密码既然由向导负责，这条兜底就不能留。

use aqua_theme::{Palette, TextStyle};
use aqua_ui::{IntoElement, gap, label};
use iced::widget::{column, container, mouse_area, row, text_input};
use iced::{Alignment, Color, Element, Length, Padding};

/// 四角同样半径的圆角边框（glass::rounded_corners 只圆一侧，卡片不能直接用）。
fn rounded(radius: f32) -> iced::Border {
    iced::Border {
        color: Color::TRANSPARENT,
        width: 0.0,
        radius: radius.into(),
    }
}

use crate::i18n::Lang;

/// 五页的顺序就是数组下标，`PAGE_COUNT` 给底部的进度点用。
const PAGE_COUNT: usize = 5;

const PAGE_LANGUAGE: usize = 0;
const PAGE_REGION: usize = 1;
const PAGE_KEYBOARD: usize = 2;
const PAGE_ACCOUNT: usize = 3;
const PAGE_SUMMARY: usize = 4;

/// 时区选项：`(IANA 名, 中文名, 英文名, 中文副标题, 英文副标题)`
const ZONES: [(&str, &str, &str, &str, &str); 4] = [
    (
        "Asia/Shanghai",
        "中国 · 北京",
        "China · Beijing",
        "UTC+8 · 简体中文环境的默认值",
        "UTC+8 · default for Chinese",
    ),
    (
        "Asia/Tokyo",
        "日本 · 东京",
        "Japan · Tokyo",
        "UTC+9",
        "UTC+9",
    ),
    (
        "Europe/London",
        "英国 · 伦敦",
        "United Kingdom · London",
        "UTC+0 / 夏令时 UTC+1",
        "UTC+0 / UTC+1 in summer",
    ),
    (
        "America/New_York",
        "美国 · 纽约",
        "United States · New York",
        "UTC−5 / 夏令时 UTC−4",
        "UTC−5 / UTC−4 in summer",
    ),
];

/// 键盘选项：`(xkb 布局名, 中文名, 英文名)`
const KEYBOARDS: [(&str, &str, &str); 3] = [
    ("us", "美式英语", "U.S. English"),
    ("gb", "英式英语", "British English"),
    ("de", "德语", "German"),
];

/// 密码长度下限：和 root 侧 `chpasswd` 之前的那道校验保持一致。
const PASSWORD_MIN: usize = 8;
/// 密码长度上限：root 侧按 128 拒绝更长的输入。
const PASSWORD_MAX: usize = 128;
/// 用户名长度上限（Linux 习惯 32）。
const USERNAME_MAX: usize = 32;

#[derive(Debug, Clone)]
pub enum Message {
    PickLang(Lang),
    PickZone(usize),
    PickKeyboard(usize),
    Username(String),
    Display(String),
    Password(String),
    Confirm(String),
    ToggleShowPassword,
    Next,
    Back,
}

/// 向导状态：页面 + 三个选择 + 账户三件套。
pub struct Oobe {
    page: usize,
    lang: Lang,
    zone: usize,
    keyboard: usize,
    username: String,
    display: String,
    password: String,
    confirm: String,
    show_password: bool,
    aqua: Palette,
}

impl Default for Oobe {
    fn default() -> Self {
        Self {
            page: PAGE_LANGUAGE,
            // 默认读设置里的语言：上一轮如果已经选过英文，这次向导也用英文起
            lang: crate::config::load().language,
            zone: 0,
            keyboard: 0,
            username: String::new(),
            display: String::new(),
            password: String::new(),
            confirm: String::new(),
            show_password: false,
            aqua: Palette::LIGHT,
        }
    }
}

impl Oobe {
    fn t(&self, zh: &'static str, en: &'static str) -> &'static str {
        match self.lang {
            Lang::Zh => zh,
            _ => en,
        }
    }

    fn zone(&self) -> &'static str {
        ZONES[self.zone].0
    }

    fn xkb(&self) -> &'static str {
        KEYBOARDS[self.keyboard].0
    }

    fn lang_env(&self) -> &'static str {
        match self.lang {
            Lang::Zh => "zh_CN.UTF-8",
            _ => "en_US.UTF-8",
        }
    }

    fn language_env(&self) -> &'static str {
        match self.lang {
            Lang::Zh => "zh_CN:zh",
            _ => "en_US:en",
        }
    }

    // ── 账户校验 ────────────────────────────────────────────────────────────
    // 这里只是「别让用户填一个 root 侧会拒绝的东西」，真正的安全边界在
    // /init：它以 root 读这个文件，必须再做一遍白名单校验（正则、保留名、
    // 已存在的用户）。两边规则保持一致，否则用户会看到「按钮可点但没生效」。

    /// 用户名：小写字母开头，只含小写字母 / 数字 / `_` / `-`，最长 32。
    fn username_ok(&self) -> bool {
        let name = self.username.trim();
        let bytes = name.as_bytes();
        !bytes.is_empty()
            && bytes.len() <= USERNAME_MAX
            && bytes[0].is_ascii_lowercase()
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
            && name != "root"
            && name != "nobody"
    }

    /// 显示名可留空；填了就不能带 `:` / `,`（passwd 的字段分隔符），最长 64。
    fn display_ok(&self) -> bool {
        let display = self.display.trim();
        display.is_empty()
            || (display.chars().count() <= 64 && !display.contains(':') && !display.contains(','))
    }

    /// 密码：8..=128 位，两次输入一致。
    fn password_ok(&self) -> bool {
        let len = self.password.chars().count();
        (PASSWORD_MIN..=PASSWORD_MAX).contains(&len) && self.password == self.confirm
    }

    fn account_ok(&self) -> bool {
        self.username_ok() && self.display_ok() && self.password_ok()
    }

    /// 选完之后：写 `/run/aqua/oobe.env`（语言 / 时区 / 键盘，交给 root 侧
    /// watcher 落盘）+ `/run/aqua/account.env`（账户，交给 relogin 时的 `/init`
    /// 落盘）→ 请求整会话 relogin。
    ///
    /// 以前有「选的和当前一致就直接 exec 外壳」的快路径；账户落地必须等会话
    /// 退出，所以现在**一律 relogin**。代价是回到启动画面重进一次（约十几秒）。
    fn finish(&self) -> ! {
        let _ = std::fs::create_dir_all("/run/aqua");
        let body = format!(
            "lang={}\nlanguage={}\nui={}\ntimezone={}\nxkb={}\n",
            self.lang_env(),
            self.language_env(),
            self.lang.key(),
            self.zone(),
            self.xkb()
        );
        let _ = std::fs::write("/run/aqua/oobe.env", body);

        // 账户文件只有一行密码，权限收到 0600：/run/aqua 是 0755 aqua:aqua，
        // 默认 0644 会让同机其它用户读到明文。root 侧读它不受权限影响。
        let account = format!(
            "username={}\ndisplay={}\npassword={}\n",
            self.username.trim(),
            self.display.trim(),
            self.password
        );
        let account_path = "/run/aqua/account.env";
        let _ = std::fs::write(account_path, account);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(
                account_path,
                std::fs::Permissions::from_mode(0o600),
            );
        }

        // 外壳自己的设置（语言）：下次启动直接按它起
        let mut settings = crate::config::load();
        settings.language = self.lang;
        let _ = crate::config::save(&settings);

        // root 侧 watcher 每 0.5s 轮询一次；等它把 /etc/localtime、
        // /etc/default/locale、profile.d 都写下去（账户不在它那儿处理）。
        std::thread::sleep(std::time::Duration::from_millis(1200));

        // 交棒：整会话 relogin。
        //
        // 为什么不是直接 exec 外壳：账户改名要动 /etc/passwd 和状态盘上的家
        // 目录，必须在没有会话进程跑的时候由 root 做。/run/user/1000/aqua-relogin
        // 是 /init 已有的重登录通道：niri 一退，脚本看到标记就应用账户并
        // `exec /init`，新 niri 按新身份起，之后所有子进程都是新环境。
        let relogin = std::path::Path::new("/run/user/1000/aqua-relogin");
        // /run/user/1000 由 /init 建好并 chown 给用户；万一没有就补一个，否则
        // 标记永远写不进去，用户会一直卡在「向导 → 重试」的循环里。
        let _ = std::fs::create_dir_all("/run/user/1000");
        if std::fs::write(relogin, b"oobe").is_err() {
            // 标记写不了就**不能**交棒：没写 oobe-done，aqua-session 会再拉
            // 一次向导，而不是把用户放进一个没设密码的桌面。
            eprintln!("[oobe] 写 relogin 标记失败，退出等待重试");
            std::process::exit(1);
        }

        // 让 niri 退出。
        let quit = std::process::Command::new("niri")
            .args(["msg", "action", "quit", "--skip-confirmation"])
            .status();
        eprintln!("[oobe] 已请求退出合成器（{quit:?}），等它真的走完");

        // 以「合成器进程还在不在」为准。10 秒还没走就补一个 SIGTERM（niri 装了
        // 信号处理，会干净退出；真被信号收掉退出码是非零，但标记在，/init 照样
        // relogin）。20 秒还在才放弃，交给 aqua-session 重来。
        let mut waited = 0;
        while niri_alive() && waited < 40 {
            if waited == 20 {
                if let Some(pid) = niri_pid() {
                    eprintln!("[oobe] 合成器 10 秒没退，补发 SIGTERM（pid={pid}）");
                    let _ = std::process::Command::new("kill")
                        .args(["-TERM", &pid.to_string()])
                        .status();
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
            waited += 1;
        }
        if niri_alive() {
            eprintln!("[oobe] 合成器 20 秒后仍在，退出等待 aqua-session 重来");
            std::process::exit(1);
        }
        eprintln!("[oobe] 合成器已退出，交给 /init");
        std::process::exit(0);
    }

    pub fn update(&mut self, message: Message) {
        match message {
            Message::PickLang(lang) => self.lang = lang,
            Message::PickZone(index) => self.zone = index.min(ZONES.len() - 1),
            Message::PickKeyboard(index) => self.keyboard = index.min(KEYBOARDS.len() - 1),
            Message::Username(value) => self.username = value,
            Message::Display(value) => self.display = value,
            Message::Password(value) => self.password = value,
            Message::Confirm(value) => self.confirm = value,
            Message::ToggleShowPassword => self.show_password = !self.show_password,
            Message::Back => {
                self.page = self.page.saturating_sub(1);
            }
            Message::Next => {
                if self.page == PAGE_ACCOUNT && !self.account_ok() {
                    // 按钮本来是灰的；键盘回车之类的路径兜住，别让非法账户过关。
                    return;
                }
                if self.page >= PAGE_SUMMARY {
                    self.finish();
                } else {
                    self.page += 1;
                }
            }
        }
    }

    // ── 视图 ────────────────────────────────────────────────────────────────

    pub fn view(&self) -> Element<'_, Message> {
        let card = container(column![self.headline(), gap(0.0, 18.0), self.body()].spacing(0.0))
            .width(Length::Fixed(760.0))
            .padding(Padding {
                top: 26.0,
                right: 40.0,
                bottom: 26.0,
                left: 40.0,
            })
            .style(move |_theme| container::Style {
                background: Some(iced::Background::Color(Color::WHITE)),
                border: rounded(18.0),
                ..container::Style::default()
            });

        let content = column![
            gap(Length::Shrink, Length::Fill),
            card,
            gap(Length::Shrink, Length::Fill)
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center);

        container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding(24.0)
            .style(move |_theme| container::Style {
                background: Some(iced::Background::Color(aqua_ui::theme::rgb(0xF2F2F7))),
                ..container::Style::default()
            })
            .el()
    }

    /// 顶部：品牌名 + 进度点
    fn headline(&self) -> Element<'_, Message> {
        let aqua = self.aqua;
        let mut dots = row![].spacing(6.0).align_y(Alignment::Center);
        for index in 0..PAGE_COUNT {
            let on = index <= self.page;
            dots = dots.push(
                container(gap(Length::Fill, Length::Fill))
                    .width(Length::Fixed(if index == self.page { 18.0 } else { 7.0 }))
                    .height(Length::Fixed(7.0))
                    .style(move |_theme| container::Style {
                        background: Some(iced::Background::Color(if on {
                            aqua.accent
                        } else {
                            aqua.fill_tertiary
                        })),
                        border: rounded(4.0),
                        ..container::Style::default()
                    })
                    .el(),
            );
        }

        row![
            label("Aqua DE", TextStyle::BodyEmphasized, aqua.label_secondary),
            gap(Length::Fill, Length::Shrink),
            dots,
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .el()
    }

    /// 中部：标题 + 副标题 + 当前页 + 底部按钮
    fn body(&self) -> Element<'_, Message> {
        let aqua = self.aqua;
        let (title, subtitle) = match self.page {
            PAGE_LANGUAGE => (
                self.t("选择你的语言", "Choose your language"),
                self.t(
                    "之后的向导和桌面文案都用这个语言。",
                    "The rest of setup and the desktop will use this language.",
                ),
            ),
            PAGE_REGION => (
                self.t("选择你的地区", "Choose your region"),
                self.t(
                    "决定时区、日期与时间的写法。",
                    "This sets your time zone and date and time formats.",
                ),
            ),
            PAGE_KEYBOARD => (
                self.t("选择键盘布局", "Choose your keyboard layout"),
                self.t(
                    "按你键盘上的实际印字选；中文输入法不在这一步。",
                    "Pick the layout printed on your keyboard. Input methods come later.",
                ),
            ),
            PAGE_ACCOUNT => (
                self.t("创建你的账户", "Create your account"),
                self.t(
                    "用户名、显示名和登录密码。密码用于锁屏和授权，装在状态盘上。",
                    "User name, display name and password. The password locks the screen and authorises changes.",
                ),
            ),
            _ => (
                self.t("一切就绪", "You're all set"),
                self.t(
                    "确认一下选择，然后开始使用 Aqua DE。",
                    "Review your choices, then start using Aqua DE.",
                ),
            ),
        };

        let page: Element<'_, Message> = match self.page {
            PAGE_LANGUAGE => self.page_language(),
            PAGE_REGION => self.page_region(),
            PAGE_KEYBOARD => self.page_keyboard(),
            PAGE_ACCOUNT => self.page_account(),
            _ => self.page_summary(),
        };

        column![
            gap(Length::Fill, Length::Shrink),
            label(title, TextStyle::Title1, aqua.label),
            gap(0.0, 6.0),
            label(subtitle, TextStyle::Body, aqua.label_secondary),
            gap(0.0, 22.0),
            page,
            gap(0.0, 24.0),
            self.footer(),
        ]
        .width(Length::Fill)
        .el()
    }

    fn page_language(&self) -> Element<'_, Message> {
        let mut list = column![].spacing(6.0);
        for lang in Lang::ALL {
            list = list.push(self.option_row(
                lang.label(),
                "",
                lang == self.lang,
                Message::PickLang(lang),
            ));
        }
        list.width(Length::Fill).el()
    }

    fn page_region(&self) -> Element<'_, Message> {
        let mut list = column![].spacing(6.0);
        for (index, zone) in ZONES.iter().enumerate() {
            let (_, zh, en, sub_zh, sub_en) = *zone;
            list = list.push(self.option_row(
                self.t(zh, en),
                self.t(sub_zh, sub_en),
                index == self.zone,
                Message::PickZone(index),
            ));
        }
        list.width(Length::Fill).el()
    }

    fn page_keyboard(&self) -> Element<'_, Message> {
        let mut list = column![].spacing(6.0);
        for (index, board) in KEYBOARDS.iter().enumerate() {
            let (_, zh, en) = *board;
            list = list.push(self.option_row(
                self.t(zh, en),
                "",
                index == self.keyboard,
                Message::PickKeyboard(index),
            ));
        }
        list.width(Length::Fill).el()
    }

    /// 一行输入框：标题 + 输入框 +（可选）红字错误。
    ///
    /// 返回值跟着 `value` 的生命周期走：iced 的 `text_input` 直接借用它，所以
    /// 不能写 `Element<'_, Message>`（那是 `&self` 的生命周期，调用方传进来的
    /// 字符串借用比它短，编译器会报 lifetime may not live long enough）。
    fn field<'a>(
        &self,
        title: &'static str,
        placeholder: &'static str,
        value: &'a str,
        secure: bool,
        error: Option<&'static str>,
        on_input: fn(String) -> Message,
    ) -> Element<'a, Message> {
        let aqua = self.aqua;
        let style = move |_theme: &iced::Theme, _status| text_input::Style {
            background: iced::Background::Color(aqua.fill_secondary),
            border: iced::Border {
                color: aqua.control_border,
                width: 1.0,
                radius: 8.0.into(),
            },
            placeholder: aqua.label_tertiary,
            value: aqua.label,
            selection: aqua.selection,
        };
        let mut block = column![
            label(title, TextStyle::Callout, aqua.label_secondary),
            // 输入框自带底色与边框（见 style），外层容器只管内边距，别再画一层
            // 边框——两层叠出来会看到一圈重影。
            container(
                text_input(placeholder, value)
                    .secure(secure)
                    .on_input(on_input)
                    .size(15)
                    .width(Length::Fill)
                    .style(style),
            )
            .padding(Padding {
                top: 2.0,
                right: 0.0,
                bottom: 2.0,
                left: 0.0,
            })
            .width(Length::Fill),
        ]
        .spacing(6.0);
        if let Some(message) = error {
            block = block.push(label(message, TextStyle::Caption, aqua.red));
        }
        block.width(Length::Fill).el()
    }

    fn page_account(&self) -> Element<'_, Message> {
        let aqua = self.aqua;
        let username_touched = !self.username.trim().is_empty();
        let password_touched = !self.password.is_empty();
        let confirm_touched = !self.confirm.is_empty();
        let mismatch = confirm_touched && self.password != self.confirm;

        let username_error = if username_touched && !self.username_ok() {
            Some(self.t(
                "小写字母开头，只含小写字母、数字、下划线或连字符，最长 32 位。",
                "Start with a lowercase letter; use lowercase letters, digits, _ or - only (max 32).",
            ))
        } else {
            None
        };
        let password_error = if password_touched && !self.password_ok() && !mismatch {
            Some(self.t(
                "密码至少 8 位、最多 128 位。",
                "The password must be 8 to 128 characters.",
            ))
        } else {
            None
        };
        let confirm_error = if mismatch {
            Some(self.t("两次输入的密码不一致。", "The two passwords do not match."))
        } else {
            None
        };

        let toggle = self.text_button(
            if self.show_password {
                self.t("隐藏密码", "Hide password")
            } else {
                self.t("显示密码", "Show password")
            },
            aqua.accent,
            Message::ToggleShowPassword,
        );

        column![
            self.field(
                self.t("用户名", "User name"),
                self.t("例如 aqua", "e.g. aqua"),
                &self.username,
                false,
                username_error,
                Message::Username,
            ),
            self.field(
                self.t("显示名（可选）", "Display name (optional)"),
                self.t("登录界面和关于本机里显示的名字", "Shown in About This Mac"),
                &self.display,
                false,
                None,
                Message::Display,
            ),
            self.field(
                self.t("密码", "Password"),
                self.t("至少 8 位", "At least 8 characters"),
                &self.password,
                !self.show_password,
                password_error,
                Message::Password,
            ),
            self.field(
                self.t("确认密码", "Confirm password"),
                self.t("再输一遍", "Type it again"),
                &self.confirm,
                !self.show_password,
                confirm_error,
                Message::Confirm,
            ),
            row![gap(Length::Fill, Length::Shrink), toggle]
                .align_y(Alignment::Center)
                .width(Length::Fill),
        ]
        .spacing(12.0)
        .width(Length::Fill)
        .el()
    }

    fn page_summary(&self) -> Element<'_, Message> {
        let aqua = self.aqua;
        let zone = ZONES[self.zone];
        let board = KEYBOARDS[self.keyboard];
        let display = self.display.trim();
        let rows = [
            (self.t("语言", "Language"), self.lang.label().to_string()),
            (
                self.t("时区", "Time zone"),
                format!("{} · {}", self.t(zone.1, zone.2), self.zone()),
            ),
            (
                self.t("键盘", "Keyboard"),
                self.t(board.1, board.2).to_string(),
            ),
            (
                self.t("账户", "Account"),
                if display.is_empty() {
                    self.username.trim().to_string()
                } else {
                    format!("{}（{}）", self.username.trim(), display)
                },
            ),
        ];

        let mut list = column![].spacing(10.0);
        for (name, value) in rows {
            list = list.push(
                row![
                    label(name, TextStyle::Body, aqua.label_secondary),
                    gap(Length::Fill, Length::Shrink),
                    label(value, TextStyle::BodyEmphasized, aqua.label),
                ]
                .align_y(Alignment::Center)
                .width(Length::Fill)
                .el(),
            );
        }
        list = list.push(gap(0.0, 4.0));
        list = list.push(label(
            self.t(
                "账户与密码会在重新进入桌面时生效；语言与时区立即生效，键盘布局在下次启动生效。",
                "The account and password apply when the desktop reloads; language and time zone apply now, the keyboard layout on next boot.",
            ),
            TextStyle::Callout,
            aqua.label_tertiary,
        ));
        list.width(Length::Fill).el()
    }

    /// 一行可选项：标题 +（可选）副标题 + 右侧选中圈
    fn option_row(
        &self,
        title: &'static str,
        subtitle: &'static str,
        selected: bool,
        message: Message,
    ) -> Element<'static, Message> {
        let aqua = self.aqua;
        // 选中行整条是强调色底：文字必须翻成白色，否则深蓝底 + 黑字读不清
        let title_color = if selected {
            aqua.label_on_accent
        } else {
            aqua.label
        };
        let mut text_column =
            column![label(title, TextStyle::BodyEmphasized, title_color)].spacing(2.0);
        if !subtitle.is_empty() {
            let sub_color = if selected {
                aqua_theme::with_alpha(aqua.label_on_accent, 0.82)
            } else {
                aqua.label_secondary
            };
            text_column = text_column.push(label(subtitle, TextStyle::Callout, sub_color));
        }

        let mark = container(gap(Length::Fill, Length::Fill))
            .width(Length::Fixed(16.0))
            .height(Length::Fixed(16.0))
            .style(move |_theme| container::Style {
                background: Some(iced::Background::Color(if selected {
                    aqua.accent
                } else {
                    Color::TRANSPARENT
                })),
                border: iced::Border {
                    color: if selected {
                        aqua.accent
                    } else {
                        aqua.control_border
                    },
                    width: 1.0,
                    radius: 8.0.into(),
                },
                ..container::Style::default()
            })
            .el();

        let background = if selected {
            aqua.selection
        } else {
            aqua.fill_secondary
        };

        mouse_area(
            container(
                row![text_column, gap(Length::Fill, Length::Shrink), mark]
                    .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .padding(Padding {
                top: 8.0,
                right: 16.0,
                bottom: 8.0,
                left: 16.0,
            })
            .style(move |_theme| container::Style {
                background: Some(iced::Background::Color(background)),
                border: rounded(10.0),
                ..container::Style::default()
            }),
        )
        .on_press(message)
        .el()
    }

    fn footer(&self) -> Element<'_, Message> {
        let aqua = self.aqua;
        let back = if self.page > 0 && self.page < PAGE_SUMMARY {
            self.text_button(self.t("返回", "Back"), aqua.label, Message::Back)
        } else {
            gap(0.0, 0.0)
        };
        // 账户页没填完不能往下走：按钮画成灰的，也不挂 on_press。
        let enabled = self.page != PAGE_ACCOUNT || self.account_ok();
        let next = self.primary_button(
            if self.page == PAGE_SUMMARY {
                self.t("开始使用", "Start Using")
            } else {
                self.t("继续", "Continue")
            },
            enabled,
        );

        row![gap(Length::Fill, Length::Shrink), back, gap(0.0, 3.0), next]
            .align_y(Alignment::Center)
            .width(Length::Fill)
            .el()
    }

    fn text_button(
        &self,
        text: &'static str,
        color: Color,
        message: Message,
    ) -> Element<'static, Message> {
        mouse_area(
            container(label(text, TextStyle::BodyEmphasized, color)).padding(Padding {
                top: 8.0,
                right: 14.0,
                bottom: 8.0,
                left: 14.0,
            }),
        )
        .on_press(message)
        .el()
    }

    fn primary_button(&self, text: &'static str, enabled: bool) -> Element<'static, Message> {
        let aqua = self.aqua;
        let background = if enabled {
            aqua.accent
        } else {
            aqua.fill_tertiary
        };
        let foreground = if enabled {
            aqua.label_on_accent
        } else {
            aqua.label_tertiary
        };
        let content = container(label(text, TextStyle::BodyEmphasized, foreground))
            .padding(Padding {
                top: 9.0,
                right: 22.0,
                bottom: 9.0,
                left: 22.0,
            })
            .style(move |_theme| container::Style {
                background: Some(iced::Background::Color(background)),
                border: rounded(9.0),
                ..container::Style::default()
            });
        if enabled {
            mouse_area(content).on_press(Message::Next).el()
        } else {
            content.el()
        }
    }
}

/// 扫 `/proc` 找合成器进程（argv[0] 的基名是 `niri`）。
///
/// 交棒时**只能**用「进程还在不在」判断 niri 有没有真的退出：`niri msg action
/// quit` 的退出码不可信（niri 收到 quit 就关事件循环，回执可能写不回 socket）。
fn niri_pid() -> Option<u32> {
    let entries = std::fs::read_dir("/proc").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(cmdline) = std::fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let text = String::from_utf8_lossy(&cmdline);
        let argv0 = text.split('\0').next().unwrap_or_default();
        let base = argv0.rsplit('/').next().unwrap_or(argv0);
        if base == "niri" {
            if let Ok(pid) = name.parse::<u32>() {
                return Some(pid);
            }
        }
    }
    None
}

fn niri_alive() -> bool {
    niri_pid().is_some()
}

/// `--oobe`：跑向导，结束后请求整会话 relogin（见 [`Oobe::finish`]）。
///
/// 窗口要**铺满整屏**：macOS 的 Setup Assistant 不接受"一个小窗浮在桌面上"。
/// `Settings.fullscreen` 在 niri 上只是 map 之前的请求，合成器可能不理；
/// boot 里再补一条 `set_mode(Fullscreen)`，两边都发一次，幂等。
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    iced::application(
        boot,
        |state: &mut Oobe, message| state.update(message),
        Oobe::view,
    )
    .title("Aqua DE")
    .theme(|_state: &Oobe| iced::Theme::Light)
    .window(iced::window::Settings {
        size: iced::Size::new(1600.0, 900.0),
        fullscreen: true,
        decorations: false,
        position: iced::window::Position::Centered,
        ..iced::window::Settings::default()
    })
    // 向导不允许被「关掉」：niri 的 Mod+Q 是 close-window，桌面上的习惯动作
    // 会发一个 xdg_toplevel close 请求。iced 默认收到 CloseRequested 就关窗，
    // 进程一退 aqua-session 就会重拉向导——用户看到的是「向导关不掉」。
    // 关掉这个行为以后，CloseRequested 被忽略，向导只能靠「开始使用」走
    // finish()。
    .exit_on_close_request(false)
    .antialiasing(true)
    .run()?;
    Ok(())
}

/// 初始状态 + 「窗口起来后进全屏」的任务。
fn boot() -> (Oobe, iced::Task<Message>) {
    let task = iced::window::latest().then(|id| match id {
        Some(id) => iced::window::set_mode::<Message>(id, iced::window::Mode::Fullscreen),
        None => iced::Task::none(),
    });
    (Oobe::default(), task)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 五页：语言 / 地区 / 键盘 / 账户 / 摘要。账户页必须夹在键盘和摘要之间。
    #[test]
    fn five_pages_with_account_step() {
        let mut oobe = Oobe::default();
        assert_eq!(oobe.page, PAGE_LANGUAGE);
        for expected in 1..=PAGE_ACCOUNT {
            oobe.update(Message::Next);
            assert_eq!(oobe.page, expected);
        }
        // 账户页没填完不许过（细节见 account_step_blocks_until_valid）。
        assert_eq!(oobe.page, PAGE_ACCOUNT);
        oobe.update(Message::Next);
        assert_eq!(oobe.page, PAGE_ACCOUNT, "空账户不能进摘要页");
        oobe.username = "aqua".into();
        oobe.password = "longenough".into();
        oobe.confirm = "longenough".into();
        oobe.update(Message::Next);
        assert_eq!(oobe.page, PAGE_SUMMARY);
        assert_eq!(PAGE_COUNT, 5);
        assert_eq!(PAGE_ACCOUNT, 3);
        assert_eq!(PAGE_SUMMARY, 4);
    }

    /// 账户页没填完不能往下走：非法账户停在原地。
    #[test]
    fn account_step_blocks_until_valid() {
        let mut oobe = Oobe::default();
        oobe.page = PAGE_ACCOUNT;
        oobe.update(Message::Next);
        assert_eq!(oobe.page, PAGE_ACCOUNT, "空账户不能进摘要页");

        oobe.username = "Aqua".into();
        oobe.password = "short".into();
        oobe.confirm = "short".into();
        assert!(!oobe.account_ok());
        oobe.update(Message::Next);
        assert_eq!(oobe.page, PAGE_ACCOUNT);

        oobe.username = "aqua2".into();
        oobe.password = "longenough".into();
        oobe.confirm = "longenough".into();
        assert!(oobe.account_ok());
    }

    /// 用户名规则：只收小写开头 + 小写/数字/_/-，拒绝 root 和超长。
    #[test]
    fn username_rules() {
        let mut oobe = Oobe::default();
        for good in ["aqua", "a", "zhang_san", "user-01", "a0"] {
            oobe.username = good.into();
            assert!(oobe.username_ok(), "{good} 应该合法");
        }
        for bad in ["", "Aqua", "1aqua", "root", "nobody", "a b", "张三", &"a".repeat(33)] {
            oobe.username = bad.into();
            assert!(!oobe.username_ok(), "{bad} 应该被拒绝");
        }
    }

    /// 显示名可空；填了不能带 passwd 的字段分隔符，也不能超过 64。
    #[test]
    fn display_rules() {
        let mut oobe = Oobe::default();
        oobe.display = String::new();
        assert!(oobe.display_ok());
        oobe.display = "张三".into();
        assert!(oobe.display_ok());
        oobe.display = "a:b".into();
        assert!(!oobe.display_ok());
        oobe.display = "a,b".into();
        assert!(!oobe.display_ok());
        oobe.display = "x".repeat(65);
        assert!(!oobe.display_ok());
    }

    /// 密码：8..=128 且两次一致。
    #[test]
    fn password_rules() {
        let mut oobe = Oobe::default();
        oobe.password = "1234567".into();
        oobe.confirm = "1234567".into();
        assert!(!oobe.password_ok(), "7 位太短");
        oobe.password = "12345678".into();
        oobe.confirm = "12345678".into();
        assert!(oobe.password_ok());
        oobe.confirm = "123456789".into();
        assert!(!oobe.password_ok(), "两次不一致");
        oobe.password = "x".repeat(129);
        oobe.confirm = "x".repeat(129);
        assert!(!oobe.password_ok(), "超过 128");
    }
}
