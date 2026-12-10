//! 外壳快捷键：一张可配置的表。
//!
//! 以前快捷键散在三处：`app.rs` 的 `keyboard_message`（Windows 订阅）、
//! `shell.rs` 的 `shortcut`（Linux 输入层）和 `menu.rs` 里的静态角标。
//! 三处各写一份，用户还不能改。现在统一到这里：
//!
//! - [`Binding`]：`cmd+shift+n` 这种文本 ↔ 结构化的组合键，带显示格式；
//! - [`Keymap`]：动作 → 组合键，缺省表复刻原来的 macOS 映射；
//! - [`message`]：动作 → 外壳消息（Finder 的复制/新建等上下文差异在这里分派）；
//! - [`keys_from_iced`] / [`keys_from_keysym`]：两条键盘入口把平台事件翻成 [`Keys`]。
//!
//! 主修饰键（⌘）在 Linux 上是 Super、在 Windows 上是 Ctrl，和系统惯例一致：
//! 用 [`normalize`] 把「Ctrl / Super」归一到「主修饰键 / ⌃」，这样默认表里
//! 的 `cmd+…` 在两个平台都能按到，而 `ctrl+cmd+…` 在 Windows 上是 Ctrl+Win。

use std::collections::BTreeMap;

use crate::apps;

/// 可配置的外壳动作。
///
/// 只收「外壳自己处理、且和 niri 全局绑定不冲突」的键：Spotlight 和锁屏由
/// `niri-config/config.kdl` 的 `Mod+Space` / `Mod+Ctrl+Q` 负责（真实窗口聚焦时
/// 也要生效），放进这张表会和 niri 各触发一次。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Action {
    Settings,
    HideApp,
    HideOthers,
    CloseWindow,
    QuitApp,
    Minimise,
    ToggleFullscreen,
    New,
    NewTab,
    NewFolder,
    Open,
    Save,
    SaveAs,
    Print,
    ConnectServer,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    ShowHidden,
    ClipboardHistory,
    EmojiPicker,
    ToggleTheme,
}

impl Action {
    pub const ALL: [Action; 25] = [
        Action::Settings,
        Action::HideApp,
        Action::HideOthers,
        Action::CloseWindow,
        Action::QuitApp,
        Action::Minimise,
        Action::ToggleFullscreen,
        Action::New,
        Action::NewTab,
        Action::NewFolder,
        Action::Open,
        Action::Save,
        Action::SaveAs,
        Action::Print,
        Action::ConnectServer,
        Action::Undo,
        Action::Redo,
        Action::Cut,
        Action::Copy,
        Action::Paste,
        Action::SelectAll,
        Action::ShowHidden,
        Action::ClipboardHistory,
        Action::EmojiPicker,
        Action::ToggleTheme,
    ];

    /// 写进 `settings.conf` 的键名（`shortcut.<key>=…`）。
    pub fn key(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::HideApp => "hide-app",
            Self::HideOthers => "hide-others",
            Self::CloseWindow => "close-window",
            Self::QuitApp => "quit-app",
            Self::Minimise => "minimise",
            Self::ToggleFullscreen => "fullscreen",
            Self::New => "new",
            Self::NewTab => "new-tab",
            Self::NewFolder => "new-folder",
            Self::Open => "open",
            Self::Save => "save",
            Self::SaveAs => "save-as",
            Self::Print => "print",
            Self::ConnectServer => "connect-server",
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::Cut => "cut",
            Self::Copy => "copy",
            Self::Paste => "paste",
            Self::SelectAll => "select-all",
            Self::ShowHidden => "show-hidden",
            Self::ClipboardHistory => "clipboard-history",
            Self::EmojiPicker => "emoji",
            Self::ToggleTheme => "toggle-theme",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        Self::ALL.into_iter().find(|action| action.key() == text)
    }

    pub fn label(self) -> &'static str {
        use crate::i18n::t;
        match self {
            Self::Settings => t("系统设置", "System Settings"),
            Self::HideApp => t("隐藏当前应用", "Hide current app"),
            Self::HideOthers => t("隐藏其他应用", "Hide other apps"),
            Self::CloseWindow => t("关闭当前窗口", "Close current window"),
            Self::QuitApp => t("退出当前应用", "Quit current app"),
            Self::Minimise => t("最小化窗口", "Minimise window"),
            Self::ToggleFullscreen => t("进入 / 退出全屏幕", "Toggle full screen"),
            Self::New => t("新建窗口 / 文稿", "New window or document"),
            Self::NewTab => t("新建标签页", "New tab"),
            Self::NewFolder => t("新建文件夹", "New folder"),
            Self::Open => t("打开", "Open"),
            Self::Save => t("存储文稿", "Save document"),
            Self::SaveAs => t("存储为…", "Save as…"),
            Self::Print => t("打印…", "Print…"),
            Self::ConnectServer => t("连接服务器…", "Connect to server…"),
            Self::Undo => t("撤销", "Undo"),
            Self::Redo => t("重做", "Redo"),
            Self::Cut => t("剪切", "Cut"),
            Self::Copy => t("复制", "Copy"),
            Self::Paste => t("粘贴", "Paste"),
            Self::SelectAll => t("全选", "Select all"),
            Self::ShowHidden => t("显示隐藏文件", "Show hidden files"),
            Self::ClipboardHistory => t("剪贴板历史", "Clipboard history"),
            Self::EmojiPicker => t("表情与符号", "Emoji & symbols"),
            Self::ToggleTheme => t("切换深浅色", "Toggle light / dark"),
        }
    }

    /// 文本框有焦点时该让给 widget 的动作（iced 的 text_input / text_editor
    /// 自己处理这些键；外壳再截一次会变成「复制了文件、没复制文字」）。
    pub fn is_text_editing(self) -> bool {
        matches!(
            self,
            Self::Cut | Self::Copy | Self::Paste | Self::Undo | Self::Redo | Self::SelectAll
        )
    }
}

/// 组合键里的主键。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Key {
    Space,
    Escape,
    Backspace,
    Char(char),
}

impl Key {
    pub fn as_str(self) -> String {
        match self {
            Self::Space => "space".to_string(),
            Self::Escape => "escape".to_string(),
            Self::Backspace => "backspace".to_string(),
            Self::Char(ch) => ch.to_ascii_lowercase().to_string(),
        }
    }

    /// 菜单角标里的写法：`Space` 写全，字符按大写显示。
    pub fn display(self) -> String {
        match self {
            Self::Space => "Space".to_string(),
            Self::Escape => "Esc".to_string(),
            Self::Backspace => "⌫".to_string(),
            Self::Char(ch) => ch.to_ascii_uppercase().to_string(),
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "space" => Some(Self::Space),
            "escape" | "esc" => Some(Self::Escape),
            "backspace" | "delete" => Some(Self::Backspace),
            text => {
                let mut chars = text.chars();
                match (chars.next(), chars.next()) {
                    (Some(ch), None) if !ch.is_whitespace() => Some(Self::Char(ch)),
                    _ => None,
                }
            }
        }
    }
}

/// 一个组合键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    /// 主修饰键：Linux/mac 是 Super / ⌘，Windows 是 Ctrl
    pub cmd: bool,
    /// 次要的 Control（Windows 上是 Win 键，和 `cmd` 互换）
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: Key,
}

impl Binding {
    pub const fn new(cmd: bool, ctrl: bool, alt: bool, shift: bool, key: Key) -> Self {
        Self {
            cmd,
            ctrl,
            alt,
            shift,
            key,
        }
    }

    /// `cmd+shift+n` → 结构。至少要有一个非 Shift 修饰键：
    /// 光秃秃的字母是文字输入，不能当快捷键。
    pub fn parse(text: &str) -> Option<Self> {
        let mut binding = Self {
            cmd: false,
            ctrl: false,
            alt: false,
            shift: false,
            key: Key::Space,
        };
        let mut key = None;
        for part in text.split('+') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            match part.to_ascii_lowercase().as_str() {
                "cmd" | "command" | "super" | "meta" => binding.cmd = true,
                "ctrl" | "control" => binding.ctrl = true,
                "alt" | "option" | "opt" => binding.alt = true,
                "shift" => binding.shift = true,
                _ => {
                    if key.is_some() {
                        return None;
                    }
                    key = Some(Key::parse(part)?);
                }
            }
        }
        let key = key?;
        // Esc / 退格是录制自己的控制键；`=` 会把配置文件的 `key=value` 切断，
        // `+` 会把组合键文本切错，都不允许绑定。
        if matches!(
            key,
            Key::Escape | Key::Backspace | Key::Char('=') | Key::Char('+')
        ) {
            return None;
        }
        if !binding.cmd && !binding.ctrl && !binding.alt {
            return None;
        }
        binding.key = key;
        if binding.is_reserved() {
            return None;
        }
        Some(binding)
    }

    /// 落盘格式：`cmd+shift+n`。
    pub fn as_str(self) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(5);
        if self.cmd {
            parts.push("cmd");
        }
        if self.ctrl {
            parts.push("ctrl");
        }
        if self.alt {
            parts.push("alt");
        }
        if self.shift {
            parts.push("shift");
        }
        let key = self.key.as_str();
        parts.push(&key);
        parts.join("+")
    }

    /// 菜单角标：`⇧⌘N`（顺序按 macOS：⌃⌥⇧⌘）。
    pub fn display(self) -> String {
        let mut text = String::new();
        if self.ctrl {
            text.push('⌃');
        }
        if self.alt {
            text.push('⌥');
        }
        if self.shift {
            text.push('⇧');
        }
        if self.cmd {
            text.push('⌘');
        }
        text.push_str(&self.key.display());
        text
    }

    fn keys(self) -> Keys {
        Keys {
            cmd: self.cmd,
            ctrl: self.ctrl,
            alt: self.alt,
            shift: self.shift,
            key: self.key,
        }
    }

    /// niri 全局绑定占用的组合：`Mod+Space`（Spotlight）与 `Mod+Ctrl+Q`（锁屏）。
    /// 外壳键表再绑一次会和合成器各触发一次（开→关），所以录制 / 配置都拒绝。
    pub fn is_reserved(self) -> bool {
        let plain = !self.alt && !self.shift;
        (self.cmd && !self.ctrl && plain && self.key == Key::Space)
            || (self.cmd && self.ctrl && plain && self.key == Key::Char('q'))
    }
}

/// 一次按键的归一化修饰键 + 主键。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Keys {
    pub cmd: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: Key,
}

impl Keys {
    pub fn binding(self) -> Option<Binding> {
        if !self.cmd && !self.ctrl && !self.alt {
            return None;
        }
        if matches!(
            self.key,
            Key::Escape | Key::Backspace | Key::Char('=') | Key::Char('+')
        ) {
            return None;
        }
        let binding = Binding::new(self.cmd, self.ctrl, self.alt, self.shift, self.key);
        (!binding.is_reserved()).then_some(binding)
    }
}

/// 把平台修饰键归一到「主修饰键 / ⌃」。
///
/// Windows 的惯例是 Ctrl 当 ⌘、Win 当次要键；Linux / macOS 的 ⌘ 是 Super。
/// 这样默认表里的 `cmd+w` 在 Windows 上是 Ctrl+W，在 Linux 上是 Super+W。
pub const fn normalize(ctrl: bool, alt: bool, shift: bool, logo: bool) -> (bool, bool, bool, bool) {
    if cfg!(target_os = "windows") {
        // (cmd, ctrl, alt, shift)
        (ctrl, logo, alt, shift)
    } else {
        (logo, ctrl, alt, shift)
    }
}

/// iced 的键盘事件 → [`Keys`]。Windows 订阅和 Linux 原生窗口都走这条。
pub fn keys_from_iced(
    key: &iced::keyboard::Key,
    modifiers: iced::keyboard::Modifiers,
) -> Option<Keys> {
    use iced::keyboard::{Key as IcedKey, key::Named};

    let key = match key {
        IcedKey::Named(Named::Space) => Key::Space,
        IcedKey::Named(Named::Escape) => Key::Escape,
        IcedKey::Named(Named::Backspace) => Key::Backspace,
        IcedKey::Character(text) => Key::Char(normalize_shifted(text)?),
        _ => return None,
    };

    let (cmd, ctrl, alt, shift) = normalize(
        modifiers.control(),
        modifiers.alt(),
        modifiers.shift(),
        modifiers.logo(),
    );
    Some(Keys {
        cmd,
        ctrl,
        alt,
        shift,
        key,
    })
}

/// `⇧` 按住时 iced 给的是上档字符（`.` → `>`），按回未上档的键位。
fn normalize_shifted(text: &str) -> Option<char> {
    let ch = text.chars().next()?;
    let ch = match ch {
        '>' => '.',
        '<' => ',',
        '?' => '/',
        ':' => ';',
        '"' => '\'',
        '{' => '[',
        '}' => ']',
        '|' => '\\',
        '~' => '`',
        '!' => '1',
        '@' => '2',
        '#' => '3',
        '$' => '4',
        '%' => '5',
        '^' => '6',
        '&' => '7',
        '*' => '8',
        '(' => '9',
        ')' => '0',
        '_' => '-',
        '+' => '=',
        other => other,
    };
    Some(ch.to_ascii_lowercase())
}

/// X11 keysym + 修饰键 → [`Keys`]（Linux 的 `wl_keyboard` 入口）。
pub fn keys_from_keysym(keysym: u32, modifiers: aqua_layer::Modifiers) -> Option<Keys> {
    let key = match keysym {
        0x20 => Key::Space,
        0xff1b => Key::Escape,
        0xff08 => Key::Backspace,
        // ASCII 可打印字符的 keysym 就是码位；按住 Shift 时 keysym 是上档字符
        // （`.` → `>`），和 iced 那条路一样按回未上档的键位。
        0x21..=0x7e => {
            let ch = keysym as u8 as char;
            Key::Char(normalize_shifted(&ch.to_string())?)
        }
        _ => return None,
    };
    let (cmd, ctrl, alt, shift) = normalize(
        modifiers.ctrl,
        modifiers.alt,
        modifiers.shift,
        modifiers.logo,
    );
    Some(Keys {
        cmd,
        ctrl,
        alt,
        shift,
        key,
    })
}

/// 动作 → 外壳消息。上下文差异（Finder 里 ⌘C 复制文件、⌘N 开新窗口）在这里收口。
pub fn message(action: Action, kind: apps::Kind) -> Option<crate::app::Message> {
    use crate::menu::Command;
    Some(match action {
        Action::Settings => crate::app::Message::Run(Command::OpenSettingsPane),
        Action::HideApp => crate::app::Message::Run(Command::HideApp),
        Action::HideOthers => crate::app::Message::Run(Command::HideOthers),
        Action::CloseWindow => crate::app::Message::Run(Command::CloseWindow),
        Action::QuitApp => crate::app::Message::Run(Command::QuitApp),
        Action::Minimise => crate::app::Message::Run(Command::Minimise),
        Action::ToggleFullscreen => crate::app::Message::ToggleFullscreen,
        Action::New => match kind {
            apps::Kind::Finder => crate::app::Message::Run(Command::NewFinderWindow),
            apps::Kind::Editor => crate::app::Message::Run(Command::NewDocument),
            apps::Kind::Notes => crate::app::Message::Run(Command::NewNote),
            _ => return None,
        },
        Action::NewFolder => match kind {
            apps::Kind::Finder => crate::app::Message::Run(Command::NewFolder),
            _ => return None,
        },
        Action::NewTab => match kind {
            apps::Kind::Finder => crate::app::Message::Run(Command::NewFinderTab),
            _ => return None,
        },
        Action::Open => match kind {
            apps::Kind::Editor => crate::app::Message::Run(Command::OpenFile),
            _ => crate::app::Message::Run(Command::OpenSelected),
        },
        Action::Save => crate::app::Message::Run(Command::Save),
        Action::SaveAs => crate::app::Message::Run(Command::SaveAs),
        Action::Print => match kind {
            apps::Kind::Editor | apps::Kind::Preview => {
                crate::app::Message::Run(Command::PrintDocument)
            }
            _ => return None,
        },
        Action::ConnectServer => match kind {
            apps::Kind::Finder => crate::app::Message::Run(Command::ConnectServer),
            _ => return None,
        },
        Action::Undo => crate::app::Message::Run(Command::Undo),
        Action::Redo => crate::app::Message::Run(Command::Redo),
        Action::Cut => crate::app::Message::Run(if kind == apps::Kind::Finder {
            Command::CutFiles
        } else {
            Command::Cut
        }),
        Action::Copy => crate::app::Message::Run(if kind == apps::Kind::Finder {
            Command::CopyFiles
        } else {
            Command::Copy
        }),
        Action::Paste => crate::app::Message::Run(if kind == apps::Kind::Finder {
            Command::PasteFiles
        } else {
            Command::Paste
        }),
        Action::SelectAll => crate::app::Message::Run(Command::SelectAll),
        Action::ShowHidden => crate::app::Message::Run(Command::ToggleHidden),
        Action::ClipboardHistory => crate::app::Message::ToggleClipboard,
        Action::EmojiPicker => crate::app::Message::Run(Command::EmojiPicker),
        Action::ToggleTheme => crate::app::Message::ToggleTheme,
    })
}

/// 菜单里的命令对应哪个可配置动作（动态角标用）。
pub fn action_of_command(command: &crate::menu::Command) -> Option<Action> {
    use crate::menu::Command;
    Some(match command {
        Command::Settings | Command::OpenSettingsPane => Action::Settings,
        Command::HideApp => Action::HideApp,
        Command::HideOthers => Action::HideOthers,
        Command::CloseWindow => Action::CloseWindow,
        Command::QuitApp => Action::QuitApp,
        Command::Minimise => Action::Minimise,
        Command::ToggleFullscreen => Action::ToggleFullscreen,
        Command::NewFinderWindow | Command::NewDocument | Command::NewNote => Action::New,
        Command::NewFinderTab => Action::NewTab,
        Command::NewFolder => Action::NewFolder,
        Command::OpenFile | Command::OpenSelected => Action::Open,
        Command::Save => Action::Save,
        Command::SaveAs => Action::SaveAs,
        Command::PrintDocument => Action::Print,
        Command::ConnectServer => Action::ConnectServer,
        Command::Undo => Action::Undo,
        Command::Redo => Action::Redo,
        Command::Cut | Command::CutFiles => Action::Cut,
        Command::Copy | Command::CopyFiles => Action::Copy,
        Command::Paste | Command::PasteFiles => Action::Paste,
        Command::SelectAll => Action::SelectAll,
        Command::ToggleHidden => Action::ShowHidden,
        Command::ClipboardHistory => Action::ClipboardHistory,
        Command::EmojiPicker => Action::EmojiPicker,
        Command::ToggleTheme => Action::ToggleTheme,
        _ => return None,
    })
}

/// 动作 → 组合键。缺省表就是原来 `app.rs` / `shell.rs` 里那张硬编码表。
#[derive(Debug, Clone, PartialEq)]
pub struct Keymap {
    /// `None` = 用户清掉了这个动作的快捷键（不是「用默认值」）。
    bindings: BTreeMap<Action, Option<Binding>>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self::preset()
    }
}

impl Keymap {
    pub fn preset() -> Self {
        let mut bindings = BTreeMap::new();
        for action in Action::ALL {
            bindings.insert(action, default_binding(action));
        }
        Self { bindings }
    }

    pub fn binding(&self, action: Action) -> Option<Binding> {
        self.bindings.get(&action).copied().flatten()
    }

    /// 菜单角标；用户清掉了就返回 `None`（菜单不显示角标）。
    pub fn display(&self, action: Action) -> Option<String> {
        self.binding(action).map(Binding::display)
    }

    /// 按下的键命中哪个动作。精确匹配修饰键：`⌘V` 不会命中 `⌃⌘V`。
    pub fn action_for(&self, keys: Keys) -> Option<Action> {
        // 没有修饰键（或只有 Shift）的按键是文字输入，不可能是快捷键；
        // 这里必须先挡掉，否则会和「被清空的绑定（None）」相等。
        let binding = keys.binding()?;
        Action::ALL
            .into_iter()
            .find(|action| self.binding(*action) == Some(binding))
    }

    /// 绑定一个动作；返回被顶掉的另一个动作（同一个组合只能属于一个动作）。
    pub fn set(&mut self, action: Action, binding: Option<Binding>) -> Option<Action> {
        if binding.is_some_and(Binding::is_reserved) {
            // niri 全局绑定的组合不进表，避免和合成器各触发一次
            return None;
        }
        let displaced = binding
            .map(Binding::keys)
            .and_then(|keys| self.action_for(keys))
            .filter(|other| *other != action);
        if let Some(other) = displaced {
            self.bindings.insert(other, None);
        }
        self.bindings.insert(action, binding);
        displaced
    }

    /// 读一行配置（`shortcut.close-window=cmd+w` / `shortcut.copy=none`）。
    pub fn apply_line(&mut self, action: Action, value: &str) {
        let value = value.trim();
        if value.is_empty() || value.eq_ignore_ascii_case("none") || value == "-" {
            self.bindings.insert(action, None);
        } else if let Some(binding) = Binding::parse(value) {
            // 配置文件手写冲突时以文件里靠后的那行为准
            self.set(action, Some(binding));
        }
    }

    /// 和缺省表不一样的项（只有这些写进 `settings.conf`）。
    pub fn overrides(&self) -> Vec<(Action, Option<Binding>)> {
        Action::ALL
            .into_iter()
            .filter(|action| self.binding(*action) != default_binding(*action))
            .map(|action| (action, self.binding(action)))
            .collect()
    }

    pub fn is_default(&self) -> bool {
        self.overrides().is_empty()
    }
}

fn default_binding(action: Action) -> Option<Binding> {
    use Key::*;
    let binding = match action {
        Action::Settings => Binding::new(true, false, false, false, Char(',')),
        Action::HideApp => Binding::new(true, false, false, false, Char('h')),
        Action::HideOthers => Binding::new(true, false, true, false, Char('h')),
        Action::CloseWindow => Binding::new(true, false, false, false, Char('w')),
        Action::QuitApp => Binding::new(true, false, false, false, Char('q')),
        Action::Minimise => Binding::new(true, false, false, false, Char('m')),
        Action::ToggleFullscreen => Binding::new(true, true, false, false, Char('f')),
        Action::New => Binding::new(true, false, false, false, Char('n')),
        Action::NewTab => Binding::new(true, false, false, false, Char('t')),
        Action::NewFolder => Binding::new(true, false, false, true, Char('n')),
        Action::Open => Binding::new(true, false, false, false, Char('o')),
        Action::Save => Binding::new(true, false, false, false, Char('s')),
        Action::SaveAs => Binding::new(true, false, false, true, Char('s')),
        Action::Print => Binding::new(true, false, false, false, Char('p')),
        Action::ConnectServer => Binding::new(true, false, false, false, Char('k')),
        Action::Undo => Binding::new(true, false, false, false, Char('z')),
        Action::Redo => Binding::new(true, false, false, true, Char('z')),
        Action::Cut => Binding::new(true, false, false, false, Char('x')),
        Action::Copy => Binding::new(true, false, false, false, Char('c')),
        Action::Paste => Binding::new(true, false, false, false, Char('v')),
        Action::SelectAll => Binding::new(true, false, false, false, Char('a')),
        Action::ShowHidden => Binding::new(true, false, false, true, Char('.')),
        Action::ClipboardHistory => Binding::new(true, true, false, false, Char('v')),
        Action::EmojiPicker => Binding::new(true, true, false, false, Space),
        Action::ToggleTheme => Binding::new(true, true, false, false, Char('d')),
    };
    Some(binding)
}

/// 录制结果：设置页正在等一个组合键时，键盘层先过这里。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Capture {
    Cancel,
    Clear,
    Bind(Binding),
    /// 既不是取消也不是有效组合（比如单独一个字母）：继续等。
    Ignore,
}

pub fn capture(keys: Keys) -> Capture {
    match keys.key {
        Key::Escape if !keys.cmd && !keys.ctrl && !keys.alt && !keys.shift => Capture::Cancel,
        Key::Backspace if !keys.cmd && !keys.ctrl && !keys.alt => Capture::Clear,
        Key::Escape | Key::Backspace => Capture::Ignore,
        _ => match keys.binding() {
            Some(binding) => Capture::Bind(binding),
            None => Capture::Ignore,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_table_round_trips_through_text() {
        for action in Action::ALL {
            let binding = default_binding(action).expect("缺省表里每个动作都有键");
            let text = binding.as_str();
            let parsed = Binding::parse(&text).unwrap_or_else(|| panic!("{text} 解析失败"));
            assert_eq!(binding, parsed, "{action:?} 序列化 / 解析不对称");
        }
    }

    #[test]
    fn modifier_only_bindings_are_rejected() {
        assert!(Binding::parse("shift+n").is_none(), "光 Shift 不算快捷键");
        assert!(Binding::parse("n").is_none(), "单字母是文字输入");
        assert!(Binding::parse("cmd+escape").is_none(), "Esc 不能绑定");
        assert!(Binding::parse("cmd+backspace").is_none(), "退格不能绑定");
        // `=` 会切断 settings.conf 的 key=value，`+` 会切错组合键文本
        assert!(Binding::parse("cmd+=").is_none(), "等号不能绑定");
        assert!(Binding::parse("cmd++").is_none(), "加号不能绑定");
        // niri 全局绑定：Spotlight（Mod+Space）。锁屏已移除，⌃⌘Q 不再占用。
        assert!(Binding::parse("cmd+space").is_none(), "Spotlight 留给 niri");
        assert!(
            Binding::parse("cmd+ctrl+q").is_none(),
            "Ctrl+Q 仍作为终端保留键"
        );
    }

    #[test]
    fn display_uses_macos_order() {
        let binding = Binding::new(true, true, true, true, Key::Char('n'));
        assert_eq!(binding.display(), "⌃⌥⇧⌘N");
        let save = default_binding(Action::Save).unwrap();
        assert_eq!(save.display(), "⌘S");
    }

    #[test]
    fn binding_a_taken_combo_displaces_the_old_action() {
        let mut keymap = Keymap::preset();
        let cmd_w = Binding::new(true, false, false, false, Key::Char('w'));
        let displaced = keymap.set(Action::Save, Some(cmd_w));
        assert_eq!(displaced, Some(Action::CloseWindow));
        assert_eq!(keymap.binding(Action::CloseWindow), None);
        assert_eq!(keymap.binding(Action::Save), Some(cmd_w));
    }

    #[test]
    fn cleared_actions_stay_cleared_until_reset() {
        let mut keymap = Keymap::preset();
        keymap.set(Action::Copy, None);
        assert_eq!(keymap.binding(Action::Copy), None);
        // 清掉之后 `⌘C` 不该再命中任何动作
        let keys = Keys {
            cmd: true,
            ctrl: false,
            alt: false,
            shift: false,
            key: Key::Char('c'),
        };
        assert_eq!(keymap.action_for(keys), None);
        assert!(!keymap.is_default());
        keymap = Keymap::preset();
        assert!(keymap.is_default());
    }

    #[test]
    fn overrides_only_write_what_changed() {
        let mut keymap = Keymap::preset();
        assert!(keymap.overrides().is_empty());
        keymap.set(Action::Save, None);
        keymap.set(
            Action::Redo,
            Some(Binding::new(true, false, false, false, Key::Char('y'))),
        );
        let overrides = keymap.overrides();
        assert_eq!(overrides.len(), 2);
        assert!(overrides.iter().any(|(action, _)| *action == Action::Save));
        assert!(overrides.iter().any(|(action, _)| *action == Action::Redo));
    }

    /// Windows 上 Ctrl 是主修饰键；Linux 上 Super 是。
    #[test]
    fn normalize_puts_the_primary_modifier_in_the_right_slot() {
        // Ctrl：Windows 上它就是 ⌘，Linux 上它是次要的 ⌃。
        let (cmd, ctrl, alt, shift) = normalize(true, false, false, false);
        if cfg!(target_os = "windows") {
            assert!(cmd && !ctrl, "Windows：Ctrl 落在 ⌘ 位");
        } else {
            assert!(!cmd && ctrl, "Linux：Ctrl 落在 ⌃ 位");
        }
        assert!(!alt && !shift);

        // Super / Win：Linux 上是 ⌘，Windows 上补 ⌃ 位。
        let (cmd, ctrl, _, _) = normalize(false, false, false, true);
        if cfg!(target_os = "windows") {
            assert!(!cmd && ctrl, "Windows：Win 落在 ⌃ 位");
        } else {
            assert!(cmd && !ctrl, "Linux：Super 落在 ⌘ 位");
        }
    }

    #[test]
    fn command_dispatch_is_context_aware() {
        use crate::apps::Kind;
        assert!(matches!(
            message(Action::Copy, Kind::Finder),
            Some(crate::app::Message::Run(crate::menu::Command::CopyFiles))
        ));
        assert!(matches!(
            message(Action::Copy, Kind::Notes),
            Some(crate::app::Message::Run(crate::menu::Command::Copy))
        ));
        assert!(matches!(
            message(Action::New, Kind::Finder),
            Some(crate::app::Message::Run(
                crate::menu::Command::NewFinderWindow
            ))
        ));
        assert!(message(Action::New, Kind::Calculator).is_none());
    }

    #[test]
    fn shifted_punctuation_maps_back_to_the_unshifted_key() {
        assert_eq!(normalize_shifted(">"), Some('.'));
        assert_eq!(normalize_shifted("N"), Some('n'));
        assert_eq!(normalize_shifted("}"), Some(']'));
    }

    #[test]
    fn capture_understands_cancel_clear_and_bind() {
        let esc = Keys {
            cmd: false,
            ctrl: false,
            alt: false,
            shift: false,
            key: Key::Escape,
        };
        assert_eq!(capture(esc), Capture::Cancel);
        let backspace = Keys {
            key: Key::Backspace,
            ..esc
        };
        assert_eq!(capture(backspace), Capture::Clear);
        let plain = Keys {
            cmd: false,
            ctrl: false,
            alt: false,
            shift: false,
            key: Key::Char('a'),
        };
        assert_eq!(capture(plain), Capture::Ignore);
        let combo = Keys { cmd: true, ..plain };
        assert!(matches!(capture(combo), Capture::Bind(_)));
    }
}
