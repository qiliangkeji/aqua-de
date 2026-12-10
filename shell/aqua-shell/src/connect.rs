//! 连接到服务器（SMB / SFTP / FTP，走 GVfs）。
//!
//! 外壳不自己实现 SMB 协议：`gio mount` 把远端挂到
//! `/run/user/<uid>/gvfs` 下面，再把那个目录交给访达浏览。挂载点本身是
//! 用户态 FUSE 目录，卸载、凭据缓存都归 GVfs 管，和从文件管理器里连服务器
//! 得到的是同一份东西。
//!
//! 凭据：用户名 / 密码写进 URI 的 userinfo（`smb://user:pass@host/share`），
//! 不做明文落盘。`gio` 自己的密码提示需要 GTK 对话框，在 layer-shell 外壳里
//! 弹不出来，所以能填就先填；不填则由 GVfs 的 keyring / 匿名路径处理。

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use aqua_theme::TextStyle;
use aqua_ui::{IntoElement, label};
use iced::widget::{column, container, mouse_area, row, text_input};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Message};
use crate::i18n::t;

/// 解析出来的连接目标。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// 用户输入的原始 URI（可能已经带 userinfo）
    pub uri: String,
    pub scheme: String,
    pub host: String,
    /// SMB 的共享名 / SFTP 的第一段路径（可为空）
    pub share: String,
}

impl Target {
    /// 面板标题里显示的目标
    pub fn display(&self) -> String {
        if self.share.is_empty() {
            format!("{}://{}", self.scheme, self.host)
        } else {
            format!("{}://{}/{}", self.scheme, self.host, self.share)
        }
    }
}

/// 解析用户输入：
/// - `smb://host/share`、`sftp://user@host/path`、`ftp://host`
/// - `//host/share`（补成 smb）
/// - `host/share`（补成 smb://）
pub fn parse_target(raw: &str) -> Result<Target, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(t("请输入服务器地址。", "Enter a server address.").to_string());
    }

    let (scheme, rest) = if let Some((scheme, rest)) = raw.split_once("://") {
        (scheme.to_ascii_lowercase(), rest.to_string())
    } else if let Some(rest) = raw.strip_prefix("//") {
        ("smb".to_string(), rest.to_string())
    } else {
        ("smb".to_string(), raw.to_string())
    };

    if !matches!(scheme.as_str(), "smb" | "sftp" | "ftp") {
        return Err(t(
            "只支持 SMB、SFTP、FTP 地址（例如 smb://nas.local/media）。",
            "Only SMB, SFTP and FTP addresses are supported (e.g. smb://nas.local/media).",
        )
        .to_string());
    }

    let rest = rest.trim_start_matches('/');
    if raw.contains(":///") {
        return Err(t(
            "地址里缺少服务器名。",
            "The address is missing a server name.",
        )
        .to_string());
    }
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    if authority.is_empty() {
        return Err(t(
            "地址里缺少服务器名。",
            "The address is missing a server name.",
        )
        .to_string());
    }
    if authority.chars().any(char::is_whitespace) {
        return Err(t(
            "服务器名里不能有空格。",
            "The server name cannot contain spaces.",
        )
        .to_string());
    }
    // 用户自己写了 `user@host` 就以它为准；这里只取主机名做展示。
    let host = authority.rsplit('@').next().unwrap_or(authority);
    if host.is_empty() {
        return Err(t(
            "地址里缺少服务器名。",
            "The address is missing a server name.",
        )
        .to_string());
    }
    if host.starts_with('.') || host.ends_with('.') {
        return Err(t("服务器名不合法。", "Invalid server name.").to_string());
    }

    let share = path.split('/').next().unwrap_or("").to_string();
    Ok(Target {
        uri: format!("{scheme}://{rest}"),
        scheme,
        host: host.to_string(),
        share,
    })
}

/// 把用户名 / 密码塞进 URI 的 userinfo。
///
/// `gio` 的挂载参数没有单独的凭据选项；这是它唯一接受密码的入口。
/// 已经带了 `@` 的 URI 不覆盖（用户显式写的优先）。
pub fn build_uri(target: &Target, user: &str, password: &str) -> String {
    let user = user.trim();
    if user.is_empty() || target.uri.contains('@') {
        return target.uri.clone();
    }
    let auth = if password.is_empty() {
        encode(user)
    } else {
        format!("{}:{}", encode(user), encode(password))
    };
    let prefix = format!("{}://", target.scheme);
    let rest = target.uri.strip_prefix(&prefix).unwrap_or(&target.uri);
    format!("{prefix}{auth}@{rest}")
}

/// RFC 3986 的 unreserved 之外全部转义（userinfo 里 `@` 和 `:` 必须转义）。
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(*byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

fn decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let Ok(value) = u8::from_str_radix(&text[index + 1..index + 3], 16) {
                out.push(value);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// GVfs 的挂载根目录（每台机器一个，里面一个共享一个目录）。
pub fn gvfs_root() -> Option<PathBuf> {
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
        let root = PathBuf::from(runtime).join("gvfs");
        if root.is_dir() {
            return Some(root);
        }
    }
    // 外壳被 systemd 拉起时 `XDG_RUNTIME_DIR` 不一定在环境里：扫 `/run/user`。
    let entries = std::fs::read_dir("/run/user").ok()?;
    for entry in entries.flatten() {
        let root = entry.path().join("gvfs");
        if root.is_dir() {
            return Some(root);
        }
    }
    None
}

/// GVfs 目录名 → 侧栏名字。
///
/// `smb-share:server=nas,share=media` → `media (nas)`
/// `sftp:host=example.com,user=bob` → `bob@example.com`
pub fn pretty_name(dir: &str) -> String {
    let Some((kind, rest)) = dir.split_once(':') else {
        return decode(dir);
    };
    let mut server = String::new();
    let mut share = String::new();
    let mut user = String::new();
    for part in rest.split(',') {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        match key {
            "server" | "host" => server = decode(value),
            "share" => share = decode(value),
            "user" => user = decode(value),
            _ => {}
        }
    }
    match kind {
        "smb-share" | "smb" if !share.is_empty() && !server.is_empty() => {
            format!("{share} ({server})")
        }
        "smb-share" | "smb" if !server.is_empty() => server,
        "sftp" | "ftp" | "dav" | "davs" if !user.is_empty() && !server.is_empty() => {
            format!("{user}@{server}")
        }
        "sftp" | "ftp" | "dav" | "davs" if !server.is_empty() => server,
        _ => decode(dir),
    }
}

/// 当前 GVfs 里挂着的服务器位置（访达侧栏「服务器」用）。
pub fn server_places() -> Vec<(String, PathBuf)> {
    let Some(root) = gvfs_root() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut places: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| {
            let dir = entry.file_name().to_string_lossy().to_string();
            (pretty_name(&dir), entry.path())
        })
        .collect();
    places.sort_by(|left, right| left.0.to_lowercase().cmp(&right.0.to_lowercase()));
    places
}

fn dir_names(root: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(root)
        .map(|entries| {
            entries
                .flatten()
                .filter(|entry| entry.path().is_dir())
                .map(|entry| entry.file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default()
}

/// 跑 `gio mount`，成功后返回新出现的挂载点。
pub fn mount(uri: &str) -> Result<PathBuf, String> {
    let root = gvfs_root().ok_or_else(|| {
        t(
            "找不到 GVfs（/run/user/<uid>/gvfs）。这台机器没有装 gvfs。",
            "GVfs not found (/run/user/<uid>/gvfs). gvfs is not installed.",
        )
        .to_string()
    })?;
    let before = dir_names(&root);

    let mut child = Command::new("gio")
        .args(["mount", uri])
        .env("LC_ALL", "C")
        .env("LANG", "C")
        .env("GIO_USE_VFS", "gvfs")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                t(
                    "找不到 gio 命令（需要 glib2 / gvfs）。",
                    "The gio command was not found (glib2 / gvfs required).",
                )
                .to_string()
            } else {
                format!("gio：{error}")
            }
        })?;

    // 密码错 / 服务器不可达时 gio 可能一直等输入；30 秒后杀掉，别让面板永远转圈。
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() > Duration::from_secs(30) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(t(
                    "连接超时。检查地址、网络，或密码是否需要单独填写。",
                    "Connection timed out. Check the address, network, and credentials.",
                )
                .to_string());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(error) => return Err(format!("gio：{error}")),
        }
    };

    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_string(&mut stdout);
    }
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }

    if !status.success() {
        let message = stderr.trim();
        let message = message.strip_prefix("gio: ").unwrap_or(message);
        return Err(if message.is_empty() {
            t("连接失败。", "Connection failed.").to_string()
        } else {
            message.to_string()
        });
    }

    let after = dir_names(&root);
    if let Some(fresh) = after.iter().find(|name| !before.contains(name)) {
        return Ok(root.join(fresh));
    }
    // 已经挂过同一个地址时 gvfs 不会新建目录：挑最近修改的那个。
    let newest = std::fs::read_dir(&root)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| {
            let modified = entry.metadata().ok()?.modified().ok()?;
            Some((modified, entry.path()))
        })
        .max_by_key(|(modified, _)| *modified)
        .map(|(_, path)| path);
    newest.ok_or_else(|| {
        t(
            "挂载成功，但在 GVfs 目录里找不到挂载点。",
            "Mounted, but no mount point appeared under GVfs.",
        )
        .to_string()
    })
}

/// 连接面板。
pub struct Model {
    pub address: String,
    pub user: String,
    pub password: String,
    pub busy: bool,
    pub error: Option<String>,
    pub token: u64,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            address: String::new(),
            user: String::new(),
            password: String::new(),
            busy: false,
            error: None,
            token: 0,
        }
    }
}

pub fn input_id() -> iced::widget::Id {
    iced::widget::Id::new("aqua.connect.address")
}

pub fn view(app: &App) -> Element<'_, Message> {
    let aqua = app.aqua;
    let Some(model) = &app.connect else {
        return aqua_ui::gap(Length::Fill, Length::Fill);
    };

    let input_style = move |_theme: &iced::Theme, _status| text_input::Style {
        background: iced::Background::Color(aqua.palette.fill_secondary),
        border: iced::Border {
            color: aqua.palette.separator,
            width: 1.0,
            radius: 6.0.into(),
        },
        placeholder: aqua.palette.label_tertiary,
        value: aqua.text(),
        selection: aqua.palette.accent.scale_alpha(0.35),
    };

    let field_padding = Padding {
        top: 6.0,
        right: 10.0,
        bottom: 6.0,
        left: 10.0,
    };
    let user = container(
        text_input(t("用户名（可选）", "User (optional)"), &model.user)
            .secure(false)
            .on_input(Message::ConnectUser)
            .size(15)
            .width(Length::Fill)
            .style(input_style),
    )
    .padding(field_padding);
    let password = container(
        text_input(t("密码（可选）", "Password (optional)"), &model.password)
            .secure(true)
            .on_input(Message::ConnectPassword)
            .size(15)
            .width(Length::Fill)
            .style(input_style),
    )
    .padding(field_padding);

    let address = container(
        text_input(
            t(
                "smb://服务器/共享 或 sftp://用户@主机/路径",
                "smb://server/share or sftp://user@host/path",
            ),
            &model.address,
        )
        .id(input_id())
        .on_input(Message::ConnectAddress)
        .on_submit(Message::ConnectSubmit)
        .size(15)
        .width(Length::Fill)
        .style(input_style),
    )
    .padding(Padding {
        top: 6.0,
        right: 10.0,
        bottom: 6.0,
        left: 10.0,
    });

    let status: Element<'_, Message> = if let Some(error) = &model.error {
        label(error.as_str(), TextStyle::Caption, aqua.palette.red).el()
    } else if model.busy {
        label(
            t("正在连接…", "Connecting…"),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        )
        .el()
    } else {
        label(
            t(
                "密码只用于本次挂载，不写入配置。",
                "The password is only used for this mount and is not saved.",
            ),
            TextStyle::Caption,
            aqua.palette.label_secondary,
        )
        .el()
    };

    let cancel = mouse_area(
        container(label(
            t("取消", "Cancel"),
            TextStyle::Body,
            aqua.palette.label,
        ))
        .padding(Padding {
            top: 7.0,
            right: 18.0,
            bottom: 7.0,
            left: 18.0,
        }),
    )
    .on_press(Message::ConnectCancel);

    let submit = mouse_area(
        container(label(
            t("连接", "Connect"),
            TextStyle::Body,
            if model.busy {
                aqua.palette.label_secondary
            } else {
                Color::WHITE
            },
        ))
        .padding(Padding {
            top: 7.0,
            right: 20.0,
            bottom: 7.0,
            left: 20.0,
        }),
    )
    .on_press(Message::ConnectSubmit);

    let buttons = row![
        aqua_ui::gap(Length::Fill, Length::Shrink),
        mouse_area(container(cancel).style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.fill_secondary)),
            border: aqua_ui::glass::rounded_corners(7.0, false),
            ..container::Style::default()
        }))
        .el(),
        mouse_area(container(submit).style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(if model.busy {
                aqua.palette.fill_secondary
            } else {
                aqua.palette.accent
            })),
            border: aqua_ui::glass::rounded_corners(7.0, false),
            ..container::Style::default()
        }))
        .el(),
    ]
    .spacing(10.0)
    .align_y(Alignment::Center);

    let card = container(
        column![
            label(
                t("连接到服务器", "Connect to Server"),
                TextStyle::Title3,
                aqua.palette.label
            ),
            aqua_ui::gap(0.0, 4.0),
            label(
                t(
                    "smb://、sftp://、ftp:// 都可以；不写协议按 SMB 处理。",
                    "smb://, sftp:// and ftp:// are supported; bare addresses are treated as SMB."
                ),
                TextStyle::Caption,
                aqua.palette.label_secondary,
            ),
            aqua_ui::gap(0.0, 14.0),
            address,
            aqua_ui::gap(0.0, 8.0),
            row![user, password].spacing(8.0),
            aqua_ui::gap(0.0, 10.0),
            status,
            aqua_ui::gap(0.0, 18.0),
            buttons,
        ]
        .width(Length::Fixed(480.0)),
    )
    .padding(24.0)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.card_bg)),
        border: aqua_ui::glass::rounded_corners(14.0, false),
        ..container::Style::default()
    });

    mouse_area(
        container(card)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .style(move |_theme| container::Style {
                background: Some(iced::Background::Color(Color::from_rgba(
                    0.0, 0.0, 0.0, 0.30,
                ))),
                ..container::Style::default()
            }),
    )
    .on_press(Message::Nothing)
    .el()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_addresses_become_smb() {
        let target = parse_target("nas.local/media").unwrap();
        assert_eq!(target.scheme, "smb");
        assert_eq!(target.host, "nas.local");
        assert_eq!(target.share, "media");
        assert_eq!(target.uri, "smb://nas.local/media");

        let target = parse_target("//nas.local/media").unwrap();
        assert_eq!(target.uri, "smb://nas.local/media");
    }

    #[test]
    fn sftp_and_ftp_keep_their_scheme() {
        let target = parse_target("sftp://bob@host.example/home/bob").unwrap();
        assert_eq!(target.scheme, "sftp");
        assert_eq!(target.host, "host.example");
        assert_eq!(target.share, "home");
        assert_eq!(target.display(), "sftp://host.example/home");
    }

    #[test]
    fn unsupported_schemes_and_empty_hosts_are_rejected() {
        assert!(parse_target("https://example.com").is_err());
        assert!(parse_target("smb:///share").is_err());
        assert!(parse_target("   ").is_err());
        assert!(parse_target("smb://host name/share").is_err());
    }

    #[test]
    fn userinfo_is_percent_encoded_and_never_overwrites_the_input() {
        let target = parse_target("smb://nas.local/media").unwrap();
        assert_eq!(
            build_uri(&target, "bob", "p@ss word"),
            "smb://bob:p%40ss%20word@nas.local/media"
        );
        assert_eq!(
            build_uri(&target, "", "ignored"),
            "smb://nas.local/media",
            "没有用户名时不能凭空塞密码"
        );

        let explicit = parse_target("smb://alice@nas.local/media").unwrap();
        assert_eq!(
            build_uri(&explicit, "bob", "pw"),
            "smb://alice@nas.local/media",
            "URI 里已经写了用户就以它为准"
        );
    }

    #[test]
    fn gvfs_directory_names_become_readable() {
        assert_eq!(
            pretty_name("smb-share:server=nas.local,share=media"),
            "media (nas.local)"
        );
        assert_eq!(
            pretty_name("smb-share:server=nas.local,share=My%20Files"),
            "My Files (nas.local)"
        );
        assert_eq!(
            pretty_name("sftp:host=example.com,user=bob"),
            "bob@example.com"
        );
        assert_eq!(pretty_name("unknown-format"), "unknown-format");
    }
}
