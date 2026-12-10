//! 文本编辑：真实读写磁盘的纯文本编辑器。
//!
//! 状态很少：一份 `text_editor::Content`、一个路径、一个 dirty 位。
//! 「打开」/「另存为」走 [`sheet`] 面板（窗口内自绘的文件选择器），
//! 关窗有未保存修改时先确认——这三条是「闭合」的关键，缺一个用户就会丢字。

use std::path::{Path, PathBuf};

use aqua_theme::TextStyle;
use aqua_ui::{IntoElement, label};
use iced::advanced::text::Position;
use iced::widget::{column, container, mouse_area, row, stack, text_editor, text_input};
use iced::{Alignment, Color, Element, Length, Padding};

use crate::app::{App, Message};
use crate::apps::{finder, sheet};
use crate::config;

pub struct Model {
    pub path: Option<PathBuf>,
    pub content: text_editor::Content,
    pub dirty: bool,
    /// 状态栏的字数缓存（P2-3）。
    ///
    /// `Content::text()` 每次调用都**整份复制**（约 1ms/MB）。放进 `view` 的话，
    /// 鼠标划过、窗口重绘、滚动都会白付一次全量拷贝；这里只在真正改内容的
    /// 地方重算（打开、全部替换、编辑动作），`view` 只读这个数。
    pub chars: usize,
    /// 当前文件的编码。打开时按 BOM 识别，另存 / 存储按它写回。
    pub encoding: Encoding,
    /// 另存为/打开面板
    pub sheet: Option<sheet::Sheet>,
    /// 关窗确认
    pub confirm_close: bool,
    /// 查找/替换条
    pub find_open: bool,
    pub find: String,
    pub replace: String,
    /// 「跳转到行」输入条
    pub goto_open: bool,
    pub goto: String,
    pub status: Option<String>,
    /// 存完这一下就关窗（关窗确认里选了「存储」且原来没有路径）
    close_after_save: bool,
    /// App 看到这个就关窗口
    close_now: bool,
    /// 另存为撞上已有文件：App 取走它去弹「替换 / 取消」。
    ///
    /// 面板本身不写盘——覆盖是不可逆动作，必须先过一道确认。
    pending_overwrite: Option<PathBuf>,
    /// 上次写崩溃恢复草稿的时间（节流用）
    draft_at: Option<std::time::Instant>,
}

/// 支持的文本编码。没有外部编码库：UTF-8 与 UTF-16 足够覆盖系统里常见的文本，
/// GBK 之类的本地编码要等真正的 encoding_rs 依赖。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
}

fn draft_path(path: &Path) -> PathBuf {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    config::config_dir()
        .join("EditorDrafts")
        .join(format!("{:016x}.txt", hasher.finish()))
}

fn write_draft(path: &Path, text: &str) -> std::io::Result<()> {
    let draft = draft_path(path);
    if let Some(dir) = draft.parent() {
        config::ensure_dir(dir)?;
    }
    crate::atomic::write(&draft, text.as_bytes())
}

/// 草稿比源文件新才恢复，避免把上次正常存储前的旧草稿又贴回来。
fn read_fresh_draft(path: &Path) -> Option<String> {
    let draft = draft_path(path);
    let draft_time = std::fs::metadata(&draft).ok()?.modified().ok()?;
    let source_time = std::fs::metadata(path).ok()?.modified().ok()?;
    if draft_time <= source_time {
        return None;
    }
    std::fs::read_to_string(draft).ok()
}

fn clear_draft(path: &Path) {
    let _ = std::fs::remove_file(draft_path(path));
}

impl Encoding {
    pub fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8 BOM",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Utf8 => Self::Utf8Bom,
            Self::Utf8Bom => Self::Utf16Le,
            Self::Utf16Le => Self::Utf16Be,
            Self::Utf16Be => Self::Utf8,
        }
    }

    fn decode_utf16(bytes: &[u8], little: bool) -> String {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| {
                if little {
                    u16::from_le_bytes([pair[0], pair[1]])
                } else {
                    u16::from_be_bytes([pair[0], pair[1]])
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    }
}

/// 语法高亮只做“按后缀选语言”，不猜内容：文件没有后缀就保持纯文本，
/// 改后缀（另存为）后视图下一帧自然换语言。token 用 syntect 的扩展名，
/// 避开各语言在 `find_syntax_by_name` 里的显示名差异。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    Plain,
    Rust,
    Python,
    JavaScript,
    TypeScript,
    Json,
    Toml,
    Yaml,
    Shell,
    C,
    Cpp,
    Go,
    Java,
    Html,
    Css,
    Markdown,
    Xml,
    Sql,
    Ruby,
    Php,
    Swift,
    Kotlin,
    Lua,
    Nix,
    Dockerfile,
    Makefile,
    CMake,
    Ini,
}

impl Syntax {
    pub fn from_path(path: Option<&Path>) -> Self {
        let Some(path) = path else {
            return Self::Plain;
        };

        if let Some(name) = path.file_name().and_then(|name| name.to_str()) {
            let lower = name.to_ascii_lowercase();
            if lower == "dockerfile" || lower.starts_with("dockerfile.") {
                return Self::Dockerfile;
            }
            if matches!(lower.as_str(), "makefile" | "gnumakefile" | "bsdmakefile") {
                return Self::Makefile;
            }
            if lower == "cmakelists.txt" {
                return Self::CMake;
            }
            if lower == "pkgbuild" {
                return Self::Shell;
            }
        }

        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();

        match extension.as_str() {
            "rs" => Self::Rust,
            "py" | "pyw" => Self::Python,
            "js" | "mjs" | "cjs" | "jsx" => Self::JavaScript,
            "ts" | "mts" | "cts" | "tsx" => Self::TypeScript,
            "json" | "jsonc" => Self::Json,
            "toml" => Self::Toml,
            "yaml" | "yml" => Self::Yaml,
            "sh" | "bash" | "zsh" | "fish" => Self::Shell,
            "c" | "h" => Self::C,
            "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => Self::Cpp,
            "go" => Self::Go,
            "java" => Self::Java,
            "html" | "htm" | "xhtml" => Self::Html,
            "css" | "scss" | "sass" | "less" => Self::Css,
            "md" | "markdown" | "mdown" => Self::Markdown,
            "xml" | "svg" | "xul" => Self::Xml,
            "sql" => Self::Sql,
            "rb" | "rake" | "gemspec" => Self::Ruby,
            "php" => Self::Php,
            "swift" => Self::Swift,
            "kt" | "kts" => Self::Kotlin,
            "lua" => Self::Lua,
            "nix" => Self::Nix,
            "ini" | "cfg" | "conf" | "desktop" | "service" => Self::Ini,
            _ => Self::Plain,
        }
    }

    /// syntect 的 `find_syntax_by_token`：扩展名优先，认不出会落到纯文本。
    pub fn token(self) -> &'static str {
        match self {
            Self::Plain => "txt",
            Self::Rust => "rs",
            Self::Python => "py",
            Self::JavaScript => "js",
            Self::TypeScript => "ts",
            Self::Json => "json",
            Self::Toml => "toml",
            Self::Yaml => "yaml",
            Self::Shell => "sh",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::Go => "go",
            Self::Java => "java",
            Self::Html => "html",
            Self::Css => "css",
            Self::Markdown => "md",
            Self::Xml => "xml",
            Self::Sql => "sql",
            Self::Ruby => "rb",
            Self::Php => "php",
            Self::Swift => "swift",
            Self::Kotlin => "kt",
            Self::Lua => "lua",
            Self::Nix => "nix",
            Self::Dockerfile => "dockerfile",
            Self::Makefile => "makefile",
            Self::CMake => "cmake",
            Self::Ini => "ini",
        }
    }

    /// 状态栏用：语言名不翻译（Rust / Python 本身就是名字），纯文本走 i18n。
    pub fn label(self) -> &'static str {
        match self {
            Self::Plain => crate::i18n::t("纯文本", "Plain Text"),
            Self::Rust => "Rust",
            Self::Python => "Python",
            Self::JavaScript => "JavaScript",
            Self::TypeScript => "TypeScript",
            Self::Json => "JSON",
            Self::Toml => "TOML",
            Self::Yaml => "YAML",
            Self::Shell => "Shell",
            Self::C => "C",
            Self::Cpp => "C++",
            Self::Go => "Go",
            Self::Java => "Java",
            Self::Html => "HTML",
            Self::Css => "CSS",
            Self::Markdown => "Markdown",
            Self::Xml => "XML",
            Self::Sql => "SQL",
            Self::Ruby => "Ruby",
            Self::Php => "PHP",
            Self::Swift => "Swift",
            Self::Kotlin => "Kotlin",
            Self::Lua => "Lua",
            Self::Nix => "Nix",
            Self::Dockerfile => "Dockerfile",
            Self::Makefile => "Makefile",
            Self::CMake => "CMake",
            Self::Ini => "INI",
        }
    }
}

/// 按 BOM 识别编码；没有 BOM 就按 UTF-8（非法字节用替换字符，不丢内容）。
fn decode(bytes: &[u8]) -> (String, Encoding) {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        (
            String::from_utf8_lossy(&bytes[3..]).to_string(),
            Encoding::Utf8Bom,
        )
    } else if bytes.starts_with(&[0xFF, 0xFE]) {
        (Encoding::decode_utf16(&bytes[2..], true), Encoding::Utf16Le)
    } else if bytes.starts_with(&[0xFE, 0xFF]) {
        (
            Encoding::decode_utf16(&bytes[2..], false),
            Encoding::Utf16Be,
        )
    } else {
        (String::from_utf8_lossy(bytes).to_string(), Encoding::Utf8)
    }
}

fn encode(text: &str, encoding: Encoding) -> Vec<u8> {
    match encoding {
        Encoding::Utf8 => text.as_bytes().to_vec(),
        Encoding::Utf8Bom => {
            let mut bytes = vec![0xEF, 0xBB, 0xBF];
            bytes.extend_from_slice(text.as_bytes());
            bytes
        }
        Encoding::Utf16Le => {
            let mut bytes = vec![0xFF, 0xFE];
            for unit in text.encode_utf16() {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
            bytes
        }
        Encoding::Utf16Be => {
            let mut bytes = vec![0xFE, 0xFF];
            for unit in text.encode_utf16() {
                bytes.extend_from_slice(&unit.to_be_bytes());
            }
            bytes
        }
    }
}

#[derive(Debug, Clone)]
pub enum Msg {
    Edit(text_editor::Action),
    New,
    Open,
    Save,
    SaveAs,
    Sheet(sheet::Msg),
    RequestClose,
    ConfirmSave,
    ConfirmDiscard,
    ConfirmCancel,
    Undo,
    Redo,
    Cut,
    Copy,
    PasteText(String),
    SelectAll,
    ToggleFind,
    /// 循环切换编码：UTF-8 → UTF-8 BOM → UTF-16 LE → UTF-16 BE
    CycleEncoding,
    FindChanged(String),
    /// 跳到下一处 / 上一处匹配
    FindNext,
    FindPrevious,
    ReplaceChanged(String),
    ReplaceAll,
    ToggleGoto,
    GotoChanged(String),
    GotoCommit,
    CloseSheet,
}

impl Model {
    pub fn new() -> Self {
        Self {
            path: None,
            content: text_editor::Content::new(),
            dirty: false,
            chars: 0,
            encoding: Encoding::Utf8,
            sheet: None,
            confirm_close: false,
            find_open: false,
            find: String::new(),
            replace: String::new(),
            goto_open: false,
            goto: String::new(),
            status: None,
            close_after_save: false,
            close_now: false,
            pending_overwrite: None,
            draft_at: None,
        }
    }

    pub fn open(path: PathBuf) -> Self {
        let mut model = Self::new();
        model.load(&path);
        model
    }

    pub fn with_sheet(mut self, sheet: sheet::Sheet) -> Self {
        self.sheet = Some(sheet);
        self
    }

    pub fn load(&mut self, path: &Path) {
        match std::fs::read(path) {
            Ok(bytes) => {
                let (text, encoding) = decode(&bytes);
                self.content = text_editor::Content::with_text(&text);
                self.path = Some(path.to_path_buf());
                self.encoding = encoding;
                self.dirty = false;
                self.recount();
                if let Some(draft) = read_fresh_draft(path) {
                    // 上次进程被杀/断电时留下的内容比磁盘上的新：先恢复，存一次才清草稿。
                    self.content = text_editor::Content::with_text(&draft);
                    self.dirty = true;
                    self.recount();
                    self.status = Some(
                        crate::i18n::t(
                            "已恢复上次未保存的修改，存储后会清除草稿",
                            "Recovered unsaved changes; saving will clear the draft",
                        )
                        .to_string(),
                    );
                    return;
                }
                self.status = Some(crate::i18n::t_fmt(
                    "已打开 {}（{}）",
                    "Opened {} ({})",
                    &[path.display().to_string(), encoding.label().to_string()],
                ));
            }
            Err(error) => {
                self.status = Some(format!(
                    "{}{error}",
                    crate::i18n::t("打开失败：", "Couldn't open: ")
                ));
            }
        }
    }

    /// 写盘。返回是否成功。按当前编码写回（UTF-8 / BOM / UTF-16）。
    pub fn save(&mut self) -> bool {
        let Some(path) = self.path.clone() else {
            return false;
        };

        match crate::atomic::write_with_backup(
            &path,
            &encode(self.content.text().as_str(), self.encoding),
        ) {
            Ok(()) => {
                self.dirty = false;
                clear_draft(&path);
                self.status = Some(crate::i18n::t_fmt(
                    "已存储到 {}（{}）",
                    "Saved to {} ({})",
                    &[
                        path.display().to_string(),
                        self.encoding.label().to_string(),
                    ],
                ));
                true
            }
            Err(error) => {
                self.status = Some(format!(
                    "{}{error}",
                    crate::i18n::t("存储失败：", "Couldn't save: ")
                ));
                false
            }
        }
    }

    /// 循环切换编码；存储后才会按新编码写盘。
    pub fn cycle_encoding(&mut self) {
        self.encoding = self.encoding.next();
        self.dirty = true;
        self.status = Some(crate::i18n::t_fmt(
            "编码改为 {}，存储后生效",
            "Encoding is now {}; save to apply",
            &[self.encoding.label().to_string()],
        ));
    }

    pub fn title(&self) -> String {
        let name = self
            .path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| crate::i18n::t("未命名", "Untitled").to_string());

        if self.dirty {
            format!("{name} — {}", crate::i18n::t("已编辑", "Edited"))
        } else {
            name
        }
    }

    /// 关窗前问一句：返回 `true` 表示可以直接关。
    pub fn request_close(&mut self) -> bool {
        if self.dirty {
            self.confirm_close = true;
            false
        } else {
            true
        }
    }

    /// 关窗确认里点「存储」：有路径就存完关窗，没路径就弹「存储为」。
    pub fn confirm_save(&mut self) {
        self.confirm_close = false;
        if self.path.is_some() {
            if self.save() {
                self.close_now = true;
            }
        } else {
            self.close_after_save = true;
            self.save_sheet();
        }
    }

    /// 关窗确认里点「不存储」：丢掉改动，直接关。
    pub fn confirm_discard(&mut self) {
        self.confirm_close = false;
        self.dirty = false;
        if let Some(path) = &self.path {
            clear_draft(path);
        }
        self.close_now = true;
    }

    /// 重算状态栏的字数（P2-3）。
    ///
    /// 只在会改内容的地方调：`load`（含草稿恢复）、`edited`（文本编辑动作）、
    /// `replace_all`。光标移动、选中、滚动都不算——那些不改变字数。
    pub(crate) fn recount(&mut self) {
        self.chars = self.content.text().chars().count();
    }

    /// 编辑一下：标记 dirty，并按节流写一份崩溃恢复草稿。
    pub fn edited(&mut self) {
        self.dirty = true;
        self.recount();
        self.persist_draft();
    }

    fn persist_draft(&mut self) {
        if cfg!(test) {
            return;
        }
        let Some(path) = self.path.clone() else {
            return;
        };
        let now = std::time::Instant::now();
        if let Some(last) = self.draft_at {
            if now.duration_since(last) < std::time::Duration::from_millis(700) {
                return;
            }
        }
        if write_draft(&path, self.content.text().as_str()).is_ok() {
            self.draft_at = Some(now);
        }
    }

    /// 关窗确认 / 存完关窗之后，App 用这个判断要不要真的关。
    pub fn take_closed(&mut self) -> bool {
        let closed = self.close_now;
        self.close_now = false;
        closed
    }

    /// 另存为撞上同名文件：取走目标路径，由 App 弹「替换 / 取消」。
    pub fn take_overwrite(&mut self) -> Option<PathBuf> {
        self.pending_overwrite.take()
    }

    /// 用户在覆盖确认里点了「替换」：按这个路径写盘并走完原来的收尾。
    pub fn save_to(&mut self, path: PathBuf) -> bool {
        self.path = Some(path);
        self.sheet = None;
        if !self.save() {
            return false;
        }
        if self.close_after_save {
            self.close_after_save = false;
            self.close_now = true;
        }
        true
    }

    pub fn open_sheet(&mut self) {
        let dir = self
            .path
            .as_ref()
            .and_then(|path| path.parent())
            .map(Path::to_path_buf)
            .or_else(|| config::home().map(|home| home.join("Documents")))
            .unwrap_or_else(|| config::config_dir());

        self.sheet = Some(sheet::Sheet::open(dir));
    }

    /// 查找下一处/上一处并把匹配选中。`text_editor` 只暴露 `move_to(Cursor)`，
    /// 所以这里自己按行找字节下标；不区分大小写会和「全部替换」不一致，保持区分。
    pub fn find_next(&mut self, backwards: bool) {
        if self.find.is_empty() {
            self.status = Some(crate::i18n::t("查找内容为空", "Nothing to find").to_string());
            return;
        }

        let count = self.content.line_count();
        if count == 0 {
            return;
        }
        let lines: Vec<String> = (0..count)
            .filter_map(|index| self.content.line(index).map(|line| line.text.to_string()))
            .collect();
        if lines.is_empty() {
            return;
        }

        let cursor = self.content.cursor();
        let anchor = cursor.selection.unwrap_or(cursor.position);
        let lower = if (anchor.line, anchor.index) < (cursor.position.line, cursor.position.index) {
            anchor
        } else {
            cursor.position
        };
        let upper = if (anchor.line, anchor.index) > (cursor.position.line, cursor.position.index) {
            anchor
        } else {
            cursor.position
        };
        let has_selection = cursor.selection.is_some();
        let (start_line, start_byte) = if backwards {
            (lower.line, lower.index)
        } else if has_selection {
            (upper.line, upper.index)
        } else {
            (cursor.position.line, cursor.position.index)
        };
        let start_line = start_line.min(lines.len() - 1);

        for offset in 0..lines.len() {
            let line = if backwards {
                (start_line + lines.len() - offset) % lines.len()
            } else {
                (start_line + offset) % lines.len()
            };
            let text = &lines[line];
            let from = if offset == 0 {
                start_byte.min(text.len())
            } else if backwards {
                text.len()
            } else {
                0
            };
            if !text.is_char_boundary(from) {
                continue;
            }
            let found = if backwards {
                text.get(..from).and_then(|before| before.rfind(&self.find))
            } else {
                text.get(from..)
                    .and_then(|after| after.find(&self.find).map(|index| from + index))
            };
            if let Some(index) = found {
                let end = index + self.find.len();
                self.content.move_to(text_editor::Cursor {
                    position: Position { line, index },
                    selection: Some(Position { line, index: end }),
                });
                self.status = Some(crate::i18n::t_fmt(
                    "第 {} 行 · 找到「{}」",
                    "Line {} · found “{}”",
                    &[(line + 1).to_string(), self.find.clone()],
                ));
                return;
            }
        }

        self.status = Some(crate::i18n::t("没有匹配内容", "No matches").to_string());
    }

    /// 跳转到指定行（1 起）。只移动光标，不选中内容。
    pub fn goto_line(&mut self) {
        let raw = self.goto.trim();
        let Ok(number) = raw.parse::<usize>() else {
            self.status = Some(
                crate::i18n::t("请输入行号，例如 42", "Type a line number, e.g. 42").to_string(),
            );
            return;
        };
        let lines = self.content.line_count().max(1);
        if number == 0 || number > lines {
            self.status = Some(crate::i18n::t_fmt(
                "行号超出范围（共 {} 行）",
                "Line out of range ({} lines)",
                &[lines.to_string()],
            ));
            return;
        }

        self.content.move_to(text_editor::Cursor {
            position: Position {
                line: number - 1,
                index: 0,
            },
            selection: None,
        });
        self.goto_open = false;
        self.status = Some(crate::i18n::t_fmt(
            "已跳到第 {} 行",
            "Jumped to line {}",
            &[number.to_string()],
        ));
    }

    /// 全部替换。text_editor 没有暴露「按区间替换」，所以用整段重建；
    /// 代价是光标回到开头，但比让用户逐条找要诚实。
    pub fn replace_all(&mut self) {
        if self.find.is_empty() {
            self.status = Some(crate::i18n::t("查找内容为空", "Nothing to find").to_string());
            return;
        }

        let text = self.content.text();
        let count = text.matches(&self.find).count();
        if count == 0 {
            self.status = Some(crate::i18n::t("没有匹配内容", "No matches").to_string());
            return;
        }

        let replaced = text.replace(&self.find, &self.replace);
        self.content = text_editor::Content::with_text(&replaced);
        self.dirty = true;
        self.recount();
        self.status = Some(crate::i18n::t_fmt(
            "已替换 {} 处",
            "Replaced {} occurrences",
            &[count.to_string()],
        ));
    }

    pub fn save_sheet(&mut self) {
        let dir = self
            .path
            .as_ref()
            .and_then(|path| path.parent())
            .map(Path::to_path_buf)
            .or_else(|| config::home().map(|home| home.join("Documents")))
            .unwrap_or_else(|| config::config_dir());

        let name = self
            .path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| crate::i18n::t("未命名.txt", "Untitled.txt").to_string());

        self.sheet = Some(sheet::Sheet::save(dir, name));
    }

    /// 处理文件面板里的一条消息；返回 `true` 表示面板已完成一次打开/保存。
    pub fn sheet_message(&mut self, msg: sheet::Msg) -> bool {
        let Some(sheet) = self.sheet.as_mut() else {
            return false;
        };

        // 「前往文件夹」这类面板自身的消息，先在面板里消化掉
        if sheet.common(&msg) {
            return false;
        }

        match msg {
            sheet::Msg::Up => sheet.up(),
            sheet::Msg::Navigate(path) => sheet.navigate(path),
            sheet::Msg::Select(index) => sheet.select(index),
            sheet::Msg::Activate(index) => sheet.activate(index),
            sheet::Msg::NameChanged(name) => sheet.name = name,
            sheet::Msg::QueryChanged(query) => sheet.set_query(query),
            sheet::Msg::NewFolder => sheet.new_folder(),
            sheet::Msg::BeginRename(index) => sheet.begin_rename(index),
            sheet::Msg::RenameCommit => {
                sheet.rename_commit();
            }
            sheet::Msg::RenameCancel => sheet.rename_cancel(),
            sheet::Msg::Delete(index) => {
                sheet.trash(index);
            }
            sheet::Msg::Cancel => {
                self.sheet = None;
                self.close_after_save = false;
                return false;
            }
            sheet::Msg::ToggleGo | sheet::Msg::GoChanged(_) | sheet::Msg::GoCommit => {} // 上面 common() 已处理
            sheet::Msg::Confirm => {
                let mode = sheet.mode;
                let Some(target) = sheet.target() else {
                    return false;
                };

                match mode {
                    sheet::Mode::Open => {
                        self.load(&target);
                        self.sheet = None;
                    }
                    sheet::Mode::Save => {
                        if target.exists() && self.path.as_ref() != Some(&target) {
                            self.pending_overwrite = Some(target);
                            return false;
                        }
                        self.path = Some(target);
                        if self.save() {
                            self.sheet = None;
                            if self.close_after_save {
                                self.close_after_save = false;
                                self.close_now = true;
                            }
                        }
                    }
                }
                return true;
            }
        }

        false
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 视图
// ─────────────────────────────────────────────────────────────────────────────

pub fn toolbar<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let button = |text: String, message: Message| -> Element<'a, Message> {
        mouse_area(
            container(label(text, TextStyle::Footnote, aqua.palette.label))
                .padding(Padding {
                    top: 4.0,
                    right: 10.0,
                    bottom: 4.0,
                    left: 10.0,
                })
                .style(move |_theme| container::Style {
                    background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
                    border: iced::Border {
                        color: Color::TRANSPARENT,
                        width: 0.0,
                        radius: 6.0.into(),
                    },
                    ..container::Style::default()
                }),
        )
        .on_press(message)
        .el()
    };

    row![
        button(
            crate::i18n::t("打开", "Open").to_string(),
            Message::Editor(id, Msg::Open),
        ),
        button(
            crate::i18n::t("存储", "Save").to_string(),
            Message::Editor(id, Msg::Save),
        ),
        button(
            format!(
                "{} {}",
                crate::i18n::t("编码", "Encoding"),
                model.encoding.label()
            ),
            Message::Editor(id, Msg::CycleEncoding),
        ),
        button(
            if model.find_open {
                crate::i18n::t("隐藏查找", "Hide Find")
            } else {
                crate::i18n::t("查找", "Find")
            }
            .to_string(),
            Message::Editor(id, Msg::ToggleFind)
        ),
        button(
            crate::i18n::t("跳转", "Go to Line").to_string(),
            Message::Editor(id, Msg::ToggleGoto),
        ),
    ]
    .spacing(6.0)
    .align_y(Alignment::Center)
    .el()
}

pub fn view<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let syntax = Syntax::from_path(model.path.as_deref());

    let editor = text_editor(&model.content)
        .on_action(move |action| Message::Editor(id, Msg::Edit(action)))
        .highlight(syntax.token())
        .padding(Padding {
            top: 14.0,
            right: 16.0,
            bottom: 14.0,
            left: 16.0,
        })
        .size(13.0)
        .height(Length::Fill)
        .style(move |_theme, _status| text_editor::Style {
            background: aqua_ui::glass::solid(aqua.palette.card_bg),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 0.0.into(),
            },
            placeholder: aqua.palette.label_tertiary,
            value: aqua.palette.label,
            selection: aqua.palette.selection,
        });

    let lines = model.content.line_count().max(1);
    let current_line = (model.content.cursor().position.line + 1).min(lines);
    let chars = model.chars;
    let status_text = model
        .status
        .clone()
        .unwrap_or_else(|| crate::i18n::t("纯文本", "Plain Text").to_string());

    let status = container(
        row![
            label(
                crate::i18n::t_fmt(
                    "第 {} / {} 行 · {} 字 · {} · {}",
                    "Line {} of {} · {} characters · {} · {}",
                    &[
                        current_line.to_string(),
                        lines.to_string(),
                        chars.to_string(),
                        model.encoding.label().to_string(),
                        syntax.label().to_string(),
                    ],
                ),
                TextStyle::Footnote,
                aqua.palette.label_secondary
            ),
            aqua_ui::gap(Length::Fill, Length::Shrink),
            label(
                status_text,
                TextStyle::Footnote,
                aqua.palette.label_secondary
            ),
        ]
        .align_y(Alignment::Center),
    )
    .height(Length::Fixed(24.0))
    .padding(Padding {
        top: 0.0,
        right: 12.0,
        bottom: 0.0,
        left: 12.0,
    })
    .width(Length::Fill)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
        ..container::Style::default()
    });

    let mut panes: Vec<Element<'a, Message>> = Vec::with_capacity(4);
    if model.goto_open {
        panes.push(goto_bar(app, model, id));
    }
    if model.find_open {
        panes.push(find_bar(app, model, id));
    }
    panes.push(editor.el());
    panes.push(status.el());
    let base = column(panes).width(Length::Fill).height(Length::Fill);

    if let Some(sheet) = &model.sheet {
        let sheet_view = sheet::view(app, sheet, id, move |msg| {
            Message::Editor(id, Msg::Sheet(msg))
        });
        return stack![base, sheet_view]
            .width(Length::Fill)
            .height(Length::Fill)
            .el();
    }

    if model.confirm_close {
        return stack![base, confirm(app, id)]
            .width(Length::Fill)
            .height(Length::Fill)
            .el();
    }

    base.el()
}

fn goto_bar<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let input = text_input(
        crate::i18n::t("行号，例如 42", "Line number, e.g. 42"),
        &model.goto,
    )
    .id(format!("editor-goto-{id}"))
    .on_input(move |value| Message::Editor(id, Msg::GotoChanged(value)))
    .on_submit(Message::Editor(id, Msg::GotoCommit))
    .padding(Padding {
        top: 5.0,
        right: 8.0,
        bottom: 5.0,
        left: 8.0,
    })
    .size(12.0)
    .width(Length::Fixed(160.0));

    let go = mouse_area(
        container(label(
            crate::i18n::t("跳转", "Go"),
            TextStyle::Footnote,
            aqua.palette.label_on_accent,
        ))
        .padding(Padding {
            top: 5.0,
            right: 10.0,
            bottom: 5.0,
            left: 10.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.accent)),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 6.0.into(),
            },
            ..container::Style::default()
        }),
    )
    .on_press(Message::Editor(id, Msg::GotoCommit));

    let close = mouse_area(
        container(label("×", TextStyle::Body, aqua.palette.label_secondary)).padding(Padding {
            top: 2.0,
            right: 8.0,
            bottom: 2.0,
            left: 8.0,
        }),
    )
    .on_press(Message::Editor(id, Msg::ToggleGoto));

    container(
        row![input, go, aqua_ui::gap(Length::Fill, Length::Shrink), close]
            .spacing(6.0)
            .align_y(Alignment::Center),
    )
    .padding(Padding {
        top: 6.0,
        right: 10.0,
        bottom: 6.0,
        left: 10.0,
    })
    .width(Length::Fill)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
        border: iced::Border {
            color: aqua.palette.separator,
            width: 0.0,
            radius: 0.0.into(),
        },
        ..container::Style::default()
    })
    .el()
}

fn find_bar<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let input = |placeholder: &'a str, value: &'a str| {
        text_input(placeholder, value)
            .padding(Padding {
                top: 5.0,
                right: 8.0,
                bottom: 5.0,
                left: 8.0,
            })
            .size(12.0)
            .width(Length::Fill)
    };

    let replace = mouse_area(
        container(label(
            crate::i18n::t("全部替换", "Replace All"),
            TextStyle::Footnote,
            aqua.palette.label_on_accent,
        ))
        .padding(Padding {
            top: 5.0,
            right: 10.0,
            bottom: 5.0,
            left: 10.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.accent)),
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 6.0.into(),
            },
            ..container::Style::default()
        }),
    )
    .on_press(Message::Editor(id, Msg::ReplaceAll));

    let arrow = |text: &'a str, message: Message| -> Element<'a, Message> {
        mouse_area(
            container(label(text, TextStyle::Body, aqua.palette.label_secondary)).padding(
                Padding {
                    top: 3.0,
                    right: 7.0,
                    bottom: 3.0,
                    left: 7.0,
                },
            ),
        )
        .on_press(message)
        .interaction(iced::mouse::Interaction::Pointer)
        .el()
    };

    let close = mouse_area(
        container(label("×", TextStyle::Body, aqua.palette.label_secondary)).padding(Padding {
            top: 2.0,
            right: 8.0,
            bottom: 2.0,
            left: 8.0,
        }),
    )
    .on_press(Message::Editor(id, Msg::ToggleFind));

    container(
        row![
            input(crate::i18n::t("查找", "Find"), &model.find)
                .on_input(move |value| Message::Editor(id, Msg::FindChanged(value)))
                .on_submit(Message::Editor(id, Msg::FindNext)),
            arrow("↑", Message::Editor(id, Msg::FindPrevious)),
            arrow("↓", Message::Editor(id, Msg::FindNext)),
            input(crate::i18n::t("替换为", "Replace with"), &model.replace)
                .on_input(move |value| Message::Editor(id, Msg::ReplaceChanged(value))),
            replace,
            close,
        ]
        .spacing(6.0)
        .align_y(Alignment::Center),
    )
    .padding(Padding {
        top: 6.0,
        right: 10.0,
        bottom: 6.0,
        left: 10.0,
    })
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
        ..container::Style::default()
    })
    .el()
}

fn confirm<'a>(app: &App, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let dim = container(iced::widget::Space::new())
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(Color::from_rgba(0.0, 0.0, 0.0, 0.24))),
            ..container::Style::default()
        });

    let button = |text: &'a str, primary: bool, message: Message| -> Element<'a, Message> {
        mouse_area(
            container(label(
                text,
                TextStyle::Body,
                if primary {
                    aqua.palette.label_on_accent
                } else {
                    aqua.palette.label
                },
            ))
            .padding(Padding {
                top: 5.0,
                right: 14.0,
                bottom: 5.0,
                left: 14.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(if primary {
                    aqua.palette.accent
                } else {
                    aqua.palette.fill_secondary
                })),
                border: iced::Border {
                    color: Color::TRANSPARENT,
                    width: 0.0,
                    radius: 6.0.into(),
                },
                ..container::Style::default()
            }),
        )
        .on_press(message)
        .el()
    };

    let panel = container(
        column![
            label(
                crate::i18n::t(
                    "要存储对本文稿的更改吗？",
                    "Do you want to save the changes to this document?"
                ),
                TextStyle::Title3,
                aqua.palette.label
            ),
            aqua_ui::gap(0.0, 4.0),
            label(
                crate::i18n::t(
                    "如果不存储，这次的修改会丢失。",
                    "If you don't save, your changes will be lost."
                ),
                TextStyle::Footnote,
                aqua.palette.label_secondary
            ),
            aqua_ui::gap(0.0, 14.0),
            row![
                button(
                    crate::i18n::t("不存储", "Don't Save"),
                    false,
                    Message::Editor(id, Msg::ConfirmDiscard)
                ),
                aqua_ui::gap(Length::Fill, Length::Shrink),
                button(
                    crate::i18n::t("取消", "Cancel"),
                    false,
                    Message::Editor(id, Msg::ConfirmCancel)
                ),
                button(
                    crate::i18n::t("存储", "Save"),
                    true,
                    Message::Editor(id, Msg::ConfirmSave)
                ),
            ]
            .spacing(8.0)
            .align_y(Alignment::Center)
            .el(),
        ]
        .spacing(0.0),
    )
    .width(Length::Fixed(400.0))
    .padding(18.0)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.card_bg)),
        border: iced::Border {
            color: aqua.palette.separator,
            width: 1.0,
            radius: 12.0.into(),
        },
        ..container::Style::default()
    });

    stack![
        dim,
        container(panel)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
    ]
    .width(Length::Fill)
    .height(Length::Fill)
    .el()
}

/// 编辑器窗口的默认尺寸
pub fn default_size() -> (f32, f32) {
    (640.0, 520.0)
}

/// 文件类型判断复用 Finder 的那一份
pub fn kind_label(path: &Path) -> &'static str {
    finder::kind_label(path, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_all_rebuilds_content_and_marks_dirty() {
        let mut model = Model::new();
        model.content = text_editor::Content::with_text("one two one");
        model.find = "one".to_string();
        model.replace = "1".to_string();
        model.replace_all();
        assert_eq!(model.content.text(), "1 two 1");
        assert!(model.dirty);
        assert_eq!(model.status.as_deref(), Some("已替换 2 处"));
        assert_eq!(model.chars, 7, "替换之后字数缓存要跟着变");
    }

    /// 状态栏的字数只在改内容时重算（P2-3）：编辑 +1，打开时按文件长度来。
    #[test]
    fn the_cached_char_count_follows_the_buffer() {
        let mut model = Model::new();
        model.content = text_editor::Content::with_text("hello 世界");
        model.recount();
        assert_eq!(model.chars, 8, "中英文都按字符算");

        model
            .content
            .perform(text_editor::Action::Edit(text_editor::Edit::Insert('!')));
        model.edited();
        assert_eq!(model.chars, 9);

        // 移动光标不改变字数，也不该影响缓存
        model.content.perform(text_editor::Action::Move(
            text_editor::Motion::Left,
        ));
        assert_eq!(model.chars, 9);
    }

    #[test]
    fn replace_all_with_empty_query_does_not_touch_content() {
        let mut model = Model::new();
        model.content = text_editor::Content::with_text("keep");
        model.replace_all();
        assert_eq!(model.content.text(), "keep");
        assert_eq!(model.status.as_deref(), Some("查找内容为空"));
    }

    /// 四种编码都要能无损往返，并且 BOM 能识别回原编码。
    #[test]
    fn every_encoding_round_trips() {
        let text = "你好 aqua\nsecond line";
        for encoding in [
            Encoding::Utf8,
            Encoding::Utf8Bom,
            Encoding::Utf16Le,
            Encoding::Utf16Be,
        ] {
            let (decoded, detected) = decode(&encode(text, encoding));
            assert_eq!(decoded, text, "{encoding:?} 内容丢字");
            assert_eq!(detected, encoding, "{encoding:?} BOM 识别错");
        }
    }

    /// 打开 UTF-16 LE 文件后编码要跟着变；存储按同一编码写回。
    #[test]
    fn opening_and_saving_utf16_keeps_the_encoding() {
        let dir = std::env::temp_dir().join("aqua-de-editor-encoding-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("utf16.txt");
        std::fs::write(&path, encode("hello 世界", Encoding::Utf16Le)).unwrap();

        let mut model = Model::open(path.clone());
        assert_eq!(model.encoding, Encoding::Utf16Le);
        assert_eq!(model.content.text(), "hello 世界");

        model.content = text_editor::Content::with_text("changed 世界");
        model.dirty = true;
        assert!(model.save());
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.starts_with(&[0xFF, 0xFE]), "UTF-16 LE 要带 BOM");
        let (text, detected) = decode(&bytes);
        assert_eq!(text, "changed 世界");
        assert_eq!(detected, Encoding::Utf16Le);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_next_wraps_and_previous_goes_back() {
        let mut model = Model::new();
        model.content = text_editor::Content::with_text("alpha\nbeta alpha\ngamma");
        model.find = "alpha".to_string();

        model.find_next(false);
        let cursor = model.content.cursor();
        assert_eq!(cursor.selection.unwrap().line, 0, "第一处");

        model.find_next(false);
        let cursor = model.content.cursor();
        assert_eq!(cursor.selection.unwrap().line, 1, "第二处在下一行");

        model.find_next(false);
        let cursor = model.content.cursor();
        assert_eq!(cursor.selection.unwrap().line, 0, "到底后回到开头");

        model.find_next(true);
        let cursor = model.content.cursor();
        assert_eq!(cursor.selection.unwrap().line, 1, "往前找回到第二处");
    }

    #[test]
    fn jumping_to_a_line_moves_the_cursor_and_validates_the_range() {
        let mut model = Model::new();
        model.content = text_editor::Content::with_text("one\ntwo\nthree");
        model.goto_open = true;
        model.goto = "3".to_string();

        model.goto_line();
        assert_eq!(model.content.cursor().position.line, 2, "第三行从 0 起是 2");
        assert!(!model.goto_open, "跳完就收起输入条");
        assert!(model.status.as_deref().unwrap().contains("第 3 行"));

        model.goto = "99".to_string();
        model.goto_line();
        assert!(model.status.as_deref().unwrap().contains("超出范围"));
        assert_eq!(
            model.content.cursor().position.line,
            2,
            "失败时不能乱动光标"
        );

        model.goto = "abc".to_string();
        model.goto_line();
        assert!(model.status.as_deref().unwrap().contains("请输入行号"));
    }

    #[test]
    fn cycling_encoding_marks_the_document_dirty() {
        let mut model = Model::new();
        assert_eq!(model.encoding, Encoding::Utf8);
        model.cycle_encoding();
        assert_eq!(model.encoding, Encoding::Utf8Bom);
        assert!(model.dirty, "换编码要提示用户存盘");
        assert!(model.status.as_deref().unwrap().contains("UTF-8 BOM"));
    }

    /// 后缀 → 语言：大小写不敏感；没有后缀 / 认不出的后缀保持纯文本。
    #[test]
    fn syntax_follows_the_file_extension() {
        let cases = [
            ("main.rs", Syntax::Rust),
            ("APP.PY", Syntax::Python),
            ("web.tsx", Syntax::TypeScript),
            ("Cargo.toml", Syntax::Toml),
            ("Dockerfile", Syntax::Dockerfile),
            ("dockerfile.dev", Syntax::Dockerfile),
            ("Makefile", Syntax::Makefile),
            ("CMakeLists.txt", Syntax::CMake),
            ("notes.md", Syntax::Markdown),
            ("README", Syntax::Plain),
            ("archive.unknownext", Syntax::Plain),
        ];
        for (name, expected) in cases {
            assert_eq!(
                Syntax::from_path(Some(Path::new(name))),
                expected,
                "{name} 的语言判断错"
            );
        }
        assert_eq!(Syntax::from_path(None), Syntax::Plain);
    }

    /// 每个非纯文本语言都要有自己的 token，不能全落到同一个高亮解析器。
    #[test]
    fn every_syntax_has_a_nonempty_token() {
        let syntaxes = [
            Syntax::Rust,
            Syntax::Python,
            Syntax::JavaScript,
            Syntax::TypeScript,
            Syntax::Json,
            Syntax::Toml,
            Syntax::Yaml,
            Syntax::Shell,
            Syntax::C,
            Syntax::Cpp,
            Syntax::Go,
            Syntax::Java,
            Syntax::Html,
            Syntax::Css,
            Syntax::Markdown,
            Syntax::Xml,
            Syntax::Sql,
            Syntax::Ruby,
            Syntax::Php,
            Syntax::Swift,
            Syntax::Kotlin,
            Syntax::Lua,
            Syntax::Nix,
            Syntax::Dockerfile,
            Syntax::Makefile,
            Syntax::CMake,
            Syntax::Ini,
        ];
        for syntax in syntaxes {
            assert!(!syntax.token().is_empty(), "{syntax:?} 缺 token");
            assert!(!syntax.label().is_empty(), "{syntax:?} 缺语言名");
        }
    }
}
