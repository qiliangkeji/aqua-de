//! 跨应用拖放（接收侧）：把 wayland 读回来的原始字节翻成「要做什么」并落盘。
//!
//! 平台那一半（`wl_data_device` 的 enter/motion/drop）在 `aqua-layer` 里，只在
//! Linux 上存在；**这一半是纯逻辑**，只认 mime + 字节 + 落点类型，所以能在
//! Windows 上跑单测（`cargo test` 里那几条 uri-list 用例就是走这条路）。
//!
//! 落点规则（对齐 macOS 的直觉，但只做我们真能做的）：
//!
//! | 丢到 | 文件 | 图片字节 | 纯文本 |
//! |------|------|----------|--------|
//! | Finder | 移进当前目录（外部拖入按复制） | 存成 PNG 再移进去 | 存成 .txt |
//! | 照片 | 导入（复制进当前相册） | 导入 | 忽略 |
//! | 桌面/壁纸 | 移到 ~/Desktop（外部拖入按复制） | 存到 ~/Desktop | 存成 .txt 到桌面 |
//! | 编辑器 / 预览 / 便签 | 就地打开或插入，不再复制到桌面 | 插入 | 插入文本 |
//! | 其它窗口 | 弹回原处 | 同左 | 忽略（别偷偷改人家文档） |
//!
//! 「复制还是移动」由调用方用 [`DropMode`] 指定：只有外壳自己知道拖的是不是
//! 同一份本地文件；Wayland 收进来的外部拖放没有可删的源，一律复制。

use std::path::{Path, PathBuf};

use crate::app::{App, Message};
use crate::surfaces::Kind;

/// 文件列表的规范类型。发送侧（Finder 往外拖）只声明这一种。
pub const URI_LIST_MIME: &str = "text/uri-list";

/// 一次「从 Finder 往外拖」的候选。
///
/// 按下先记着，指针挪过 [`DRAG_OUT_SLOP`] 才算真拖——不这么做的话每次
/// 单击选中都会顺手起一次跨应用拖动，合成器会把指针抢走，点击就丢了。
#[derive(Debug, Clone, PartialEq)]
pub struct DragOut {
    /// 按下的是哪扇 Finder 窗；`None` = 来源是桌面图标（没有可关的窗口）
    pub window: Option<u64>,
    /// 要拖出去的路径（多选时是全部选中项，按列表顺序）
    pub paths: Vec<PathBuf>,
    /// 按下时的指针位置（窗口坐标），起拖阈值从这里量
    pub start: (f32, f32),
}

/// 指针挪过多少像素算「在拖」而不是「在点」。和启动台拖拽同一个阈值。
pub const DRAG_OUT_SLOP: f32 = 6.0;

/// 攒好的一条「拖出去」请求：类型 + 内容 + 跟着指针的缩略图。
///
/// 缩略图在这里画（纯像素、可单测），后端只负责把它贴到一块 `wl_surface` 上。
/// 不在后端画的原因是那边拿不到「拖了几份」这种语义，也不该为了一个图标
/// 把 iced / 主题依赖拖进 `aqua-layer`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DragRequest {
    pub mimes: Vec<String>,
    pub payload: Vec<u8>,
    pub icon: Option<crate::drag_icon::Icon>,
}

impl DragRequest {
    /// 一组本地路径 → 标准 `text/uri-list` 拖动。
    pub fn files(paths: &[PathBuf]) -> Self {
        Self {
            mimes: vec![URI_LIST_MIME.to_string()],
            payload: uri_list(paths).into_bytes(),
            icon: Some(crate::drag_icon::file_card(paths.len())),
        }
    }
}

/// 本地路径 → `file://` URI（`text/uri-list` 的**发送**侧）。
///
/// 只保留 unreserved 字符与 `/`，其余（空格、`#`、中文……）按 UTF-8 字节
/// `%XX`。和上面的 `percent_decode` 正好互逆，单测里有往返用例。
pub fn uri_for_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut out = String::with_capacity(raw.len() + 16);
    out.push_str("file://");
    for &byte in raw.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// 多个路径 → `text/uri-list` 正文。按规范用 CRLF 分隔，最后一行也带。
pub fn uri_list(paths: &[PathBuf]) -> String {
    let mut out = String::new();
    for path in paths {
        out.push_str(&uri_for_path(path));
        out.push_str("\r\n");
    }
    out
}

/// 一次拖放读到的负载
#[derive(Debug, Clone, PartialEq)]
pub enum Payload {
    /// `text/uri-list` 解析出的本地路径（去重、已跳过注释行与非 file:// 项）
    Files(Vec<PathBuf>),
    /// 纯文本
    Text(String),
    /// 图片原始字节 + 扩展名（`png` / `jpg`）
    Image(Vec<u8>, &'static str),
    /// 认不出来 / 空的
    Empty,
}

/// 处理结果（决定要不要给用户一条通知）
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// 做成了，附一句人话
    Handled(String),
    /// 没做成，附原因
    Failed(String),
    /// 这次拖放不该有反应（比如把一段字丢到照片上）
    Ignored,
}

/// mime + 字节 → 负载。只看我们 accept 过的那几个类型。
pub fn payload(mime: &str, data: &[u8]) -> Payload {
    match mime {
        "text/uri-list" => {
            let paths = paths_from_uri_list(data);
            if paths.is_empty() {
                Payload::Empty
            } else {
                Payload::Files(paths)
            }
        }
        "text/plain" | "text/plain;charset=utf-8" => match text_of(data) {
            Some(text) if !text.trim().is_empty() => Payload::Text(text),
            _ => Payload::Empty,
        },
        "image/png" => Payload::Image(data.to_vec(), "png"),
        "image/jpeg" => Payload::Image(data.to_vec(), "jpg"),
        _ => Payload::Empty,
    }
}

/// `text/uri-list` 是 CRLF 分隔的 URI 列表，`#` 开头是注释。
///
/// 只收 `file://` 的本地文件：`http://` 之类要下载，属于另一个任务
/// （预览 / 浏览器），静默忽略比假装成功好。
pub fn paths_from_uri_list(bytes: &[u8]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for line in text_of(bytes).unwrap_or_default().lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(path) = path_from_file_uri(line) {
            if !out.contains(&path) {
                out.push(path);
            }
        }
    }
    out
}

/// `file:///home/a/b%20c.txt` → `/home/a/b c.txt`。只处理本机路径
/// （`file://host/...` 里的 host 段忽略——Wayland 会话里没有远程文件）。
fn path_from_file_uri(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    // 跳过 authority 段（通常为空；非空时是主机名，路径从下一个 / 开始）
    let path = match rest.find('/') {
        Some(0) => rest,
        Some(at) => &rest[at..],
        None => return None,
    };
    let decoded = percent_decode(path);
    if decoded.is_empty() || decoded == "/" {
        return None;
    }
    Some(PathBuf::from(decoded))
}

/// `%20` → 空格，`%E4%B8%AD` → 「中」。UTF-8 按字节还原，非法序列原样保留。
fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| -> Option<u8> {
                match b {
                    b'0'..=b'9' => Some(b - b'0'),
                    b'a'..=b'f' => Some(b - b'a' + 10),
                    b'A'..=b'F' => Some(b - b'A' + 10),
                    _ => None,
                }
            };
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn text_of(bytes: &[u8]) -> Option<String> {
    String::from_utf8(bytes.to_vec()).ok()
}

/// 落盘方式：复制还是移动。
///
/// 跨应用拖放（Wayland 的 drop）只有「把数据交给我」这一层语义，源应用删不删
/// 自己的文件不归我们管，所以一律按 [`DropMode::Copy`]；外壳内部从访达 / 桌面
/// 拖出来的文件才知道「这是同一份文件」，按目标决定复制还是移动。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropMode {
    Copy,
    Move,
}

/// 真正的落盘 + 路由（无指针坐标：桌面图标 / 单测用）。
pub fn apply(app: &mut App, kind: Option<Kind>, payload: Payload) -> Outcome {
    apply_at_mode(app, kind, None, payload, DropMode::Copy)
}

/// 带松手坐标的路由：Dock 要按坐标命中具体格子。
pub fn apply_at(
    app: &mut App,
    kind: Option<Kind>,
    point: Option<(f32, f32)>,
    payload: Payload,
) -> Outcome {
    apply_at_mode(app, kind, point, payload, DropMode::Copy)
}

/// 带落盘方式的路由：外壳内部的拖动（桌面图标 / 访达）走这条。
pub fn apply_at_mode(
    app: &mut App,
    kind: Option<Kind>,
    point: Option<(f32, f32)>,
    payload: Payload,
    mode: DropMode,
) -> Outcome {
    // 落点窗口：`Kind::Window(id)` 才有内容区，其余（菜单栏/壁纸）当桌面。
    let window = match kind {
        Some(Kind::Window(id)) => app.windows.iter().position(|w| w.id == id),
        _ => None,
    };

    // 照片窗口 + 图片类负载：直接导入，不进 Finder 那条路。
    if let Some(index) = window {
        let is_photos = app.windows[index].content.photos_mut().is_some();
        if is_photos {
            return import_into_photos(app, index, payload);
        }
    }

    // Finder 窗口：复制进它当前目录（和 ⌘V 同一条实现，错误提示也在那边）。
    if let Some(index) = window {
        if app.windows[index].content.finder_mut().is_some() {
            let dir = {
                let Some(model) = app.windows[index].content.finder_mut() else {
                    return Outcome::Ignored;
                };
                model.cwd.clone()
            };
            // 同一块磁盘上「拖进另一个文件夹」是移动（macOS 的默认），
            // 从外部应用拖进来的字节没有可删的源，只能是复制。
            return match mode {
                DropMode::Copy => land(app, Some(index), &dir, payload),
                DropMode::Move => move_into(app, &dir, payload),
            };
        }
    }

    // 暂存架窗口：拖进来的文件直接进架子。架子的 Items 由服务层维护，
    // 和 Finder 右键「添加到暂存架」走同一条桥命令。
    if let Some(index) = window {
        if app.windows[index].content.is_shelf() {
            // 只接文件列表：图片字节/纯文本没有落点目录，宁可不接，
            // 也不背着用户造一个临时文件后再引用它。
            let Payload::Files(paths) = payload else {
                return Outcome::Ignored;
            };
            if app.bridge_cmd.is_none() {
                return Outcome::Failed(
                    crate::i18n::t(
                        "服务层没有起来，暂存架暂时收不了文件。",
                        "The service layer isn't running; the Shelf can't accept files.",
                    )
                    .to_string(),
                );
            }
            let count = paths.len();
            let paths: Vec<String> = paths
                .iter()
                .map(|path| path.display().to_string())
                .collect();
            app.bridge_command(aqua_bridge::Command::AddToShelf(paths));
            return Outcome::Handled(crate::i18n::t_fmt(
                "已加入暂存架：{} 个文件",
                "Added {} file(s) to the Shelf",
                &[count.to_string()],
            ));
        }
    }

    // 文件掉进编辑器 / 预览 / 备忘录窗口：就地打开或插入，别再往桌面复制一份。
    if let (Payload::Files(paths), Some(index)) = (&payload, window) {
        if paths.len() == 1 {
            let path = paths[0].clone();
            if let Some(outcome) = drop_into_app(app, index, &path) {
                return outcome;
            }
        }
    }

    // 文本丢在编辑器里：当成「粘贴到焦点输入框」，不建文件。
    if let (Payload::Text(text), Some(index)) = (&payload, window) {
        if app.windows[index].content.editor_mut().is_some() {
            let text = text.clone();
            app.paste_into_focused(&text);
            return Outcome::Handled(crate::i18n::t("已插入文本", "Text inserted").to_string());
        }
    }

    // 文件掉进认识的窗口但类型不接（比如把目录拖进预览、把压缩包拖进便签）：
    // 弹回原处，绝不复制到桌面——那正是 先前报的那条"桌面上多出一份副本"。
    if window.is_some() && !matches!(payload, Payload::Empty) {
        return Outcome::Ignored;
    }

    if matches!(payload, Payload::Empty) {
        return Outcome::Ignored;
    }

    // Dock：按松手坐标命中的格子决定落点。应用图标=用该应用打开，
    // 废纸篓=移进去，下载=复制进 `~/Downloads`。其余 Dock 空白才落桌面。
    if let (Some(Kind::Dock), Some((x, y))) = (kind, point) {
        if let Some(index) = crate::dock::hit(app, x, y) {
            let Some(item) = crate::dock::items().get(index).copied() else {
                return Outcome::Ignored;
            };
            if item.key == "folder" {
                let Some(home) = crate::config::home() else {
                    return Outcome::Failed(
                        crate::i18n::t("找不到家目录，没地方放", "No home folder to drop into")
                            .to_string(),
                    );
                };
                let downloads = home.join("Downloads");
                return match mode {
                    DropMode::Copy => land(app, None, &downloads, payload),
                    DropMode::Move => move_into(app, &downloads, payload),
                };
            }

            // 用户从桌面拖进来的文件夹也可以当落点：移/复制进去。
            // 自定义的文件项没有「往里放」的语义，接不住就弹回。
            if let Some(dir) = crate::dock::item_path(item.key) {
                if !dir.is_dir() {
                    return Outcome::Ignored;
                }
                return match mode {
                    DropMode::Copy => land(app, None, &dir, payload),
                    DropMode::Move => move_into(app, &dir, payload),
                };
            }

            let Payload::Files(paths) = payload else {
                // 图片字节 / 纯文本没有明确的应用入口：不背着用户造临时文件。
                return Outcome::Ignored;
            };
            let count = paths.len();

            if item.key == "trash" {
                for path in &paths {
                    if let Err(error) = crate::desktop_icons::trash(path) {
                        return Outcome::Failed(format!(
                            "{}{}",
                            crate::i18n::t("移到废纸篓失败：", "Couldn't move it to the Trash: "),
                            friendly_error(path, &error)
                        ));
                    }
                }
                app.desktop_icons.reload();
                app.trash_nonempty = true;
                return Outcome::Handled(crate::i18n::t_fmt(
                    "已移到废纸篓：{} 个文件",
                    "Moved {} file(s) to the Trash",
                    &[count.to_string()],
                ));
            }

            if item.key == "finder" {
                if let Some(parent) = paths.first().and_then(|path| path.parent()) {
                    let parent = parent.to_path_buf();
                    app.open_finder_at(parent);
                }
                return Outcome::Handled(crate::i18n::t_fmt(
                    "已在访达中显示：{} 个文件",
                    "Revealed {} file(s) in Finder",
                    &[count.to_string()],
                ));
            }

            for path in paths {
                app.open_path_with(path, item.key);
            }
            return Outcome::Handled(crate::i18n::t_fmt(
                "已用 Dock 应用打开：{} 个文件",
                "Opened {} file(s) with the Dock app",
                &[count.to_string()],
            ));
        }
        // 玻璃条上、格子之间的空白：弹回原处，不能悄悄复制一份到 ~/Desktop
        // （这正是 5.3.4 的原始症状）。
        if crate::dock::contains(app, x, y) {
            return Outcome::Ignored;
        }
        if !crate::dock::surface_contains(app, x, y) {
            return Outcome::Ignored;
        }
    }

    // 桌面图标落点：拖到桌面上的文件夹/外接卷 → **移进**去（macOS 的桌面
    // 就是 Finder）；拖到普通文件图标不接，免得把文件塞进一个不存在的容器。
    if matches!(
        kind,
        None | Some(Kind::Wallpaper) | Some(Kind::WallpaperOn(_)) | Some(Kind::Desktop)
    ) {
        if let Some((x, y)) = point {
            // `hit` 现在返回的是**格子**下标（叠放卡是一格多个成员），
            // 不能再直接拿它索引 `entries`：那样叠放一开，下标就错位了。
            if let Some(index) = crate::desktop_icons::hit(app, x, y) {
                let member = app
                    .desktop_icons
                    .cells()
                    .get(index)
                    .and_then(|cell| cell.first());
                if let Some(entry) = member.and_then(|member| app.desktop_icons.entries.get(member))
                {
                    let target = entry.path.clone();
                    if entry.kind == crate::desktop_icons::IconKind::File {
                        return Outcome::Ignored;
                    }
                    return move_into(app, &target, payload);
                }
            }
        }
    }

    // 其它任何地方（壁纸、Dock 空白、不认识的窗口）：落到桌面，和 macOS 一样。
    if crate::config::home().is_none() {
        return Outcome::Failed(
            crate::i18n::t("找不到家目录，没地方放", "No home folder to drop into").to_string(),
        );
    }
    let desktop = if app.desktop_icons.dir.as_os_str().is_empty() {
        crate::desktop_icons::desktop_dir()
    } else {
        app.desktop_icons.dir.clone()
    };
    // 外壳内部从访达拖出来的文件：落到桌面就是「移到桌面」，别留一份在原来的
    // 文件夹里（用户报的「拖到桌面还在原处留一份」）。外部应用的字节仍是复制。
    if mode == DropMode::Move {
        return move_into(app, &desktop, payload);
    }
    land(app, None, &desktop, payload)
}

/// 拖进某扇应用窗口时，让窗口自己接住这个文件。
///
/// 以前除了照片和访达，别的窗口都不认负载，最后统一落到桌面；用户想
/// 「用这个编辑器打开 / 插进这篇便签」，结果桌面上多出一份副本。
fn drop_into_app(app: &mut App, index: usize, path: &Path) -> Option<Outcome> {
    let Some(model) = app.windows.get_mut(index) else {
        return None;
    };
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string());

    if let Some(editor) = model.content.editor_mut() {
        if path.is_dir() {
            return None;
        }
        editor.load(path);
        return Some(Outcome::Handled(crate::i18n::t_fmt(
            "已在文本编辑中打开 {}",
            "Opened {} in Text Editor",
            &[name],
        )));
    }
    if let Some(preview) = model.content.preview_mut() {
        if path.is_dir() || !crate::apps::photos::is_image(path) {
            return None;
        }
        preview.load(path.to_path_buf());
        return Some(Outcome::Handled(crate::i18n::t_fmt(
            "已在预览中打开 {}",
            "Opened {} in Preview",
            &[name],
        )));
    }
    if let Some(notes) = model.content.notes_mut() {
        if path.is_dir() || !crate::apps::photos::is_image(path) {
            return None;
        }
        notes.insert_image_from_path(path);
        return Some(Outcome::Handled(crate::i18n::t_fmt(
            "已把 {} 插入便签",
            "Inserted {} into the note",
            &[name],
        )));
    }
    if let Some(calendar) = model.content.calendar_mut() {
        if path.is_dir() || path.extension().is_none_or(|ext| ext != "ics") {
            return None;
        }
        calendar.import_ics_from(path);
        return Some(Outcome::Handled(crate::i18n::t_fmt(
            "已导入日历：{}",
            "Imported calendar: {}",
            &[name],
        )));
    }
    None
}

pub(crate) fn friendly_error(path: &Path, error: &str) -> String {
    let denied = error.contains("os error 13")
        || error.contains("os error 1")
        || error.to_lowercase().contains("permission denied");
    if denied {
        return crate::i18n::t_fmt(
            "没有权限移动「{}」：它在系统目录里，需要管理员权限。",
            "No permission to move “{}”: it lives in a system folder and needs admin rights.",
            &[path.display().to_string()],
        );
    }
    error.to_string()
}

/// 拖到桌面文件夹 / 外接卷上：把负载**移**进目标（同盘 `rename`，
/// 跨盘退回「复制 → 删源」）。返回给通知栏的一句话。
fn move_into(app: &mut App, dir: &Path, payload: Payload) -> Outcome {
    if !dir.is_dir() {
        return Outcome::Ignored;
    }
    let (sources, made) = match materialize(dir, payload) {
        Ok(pair) => pair,
        Err(error) => return Outcome::Failed(error),
    };

    let mut landed = made.clone();
    // 源目录也要刷新：从访达另一个文件夹拖到桌面/别的文件夹时，
    // 只刷目标窗口会让「原来那扇窗」还挂着已经搬走的条目。
    let mut roots: Vec<PathBuf> = Vec::new();
    for source in &sources {
        if let Some(parent) = source.parent() {
            roots.push(parent.to_path_buf());
        }
    }
    for source in sources {
        // 已经在目标目录里（图片/文本刚写进去的）不用再搬。
        if source.parent() == Some(dir) {
            continue;
        }
        // 文件夹拖进自己（或自己的子目录）会把树搬没：直接拒绝。
        if source.is_dir() && dir.starts_with(&source) {
            return Outcome::Failed(
                crate::i18n::t(
                    "不能把文件夹拖进它自己里面。",
                    "You can’t move a folder into itself.",
                )
                .to_string(),
            );
        }
        let Some(name) = source.file_name() else {
            continue;
        };
        let stem = Path::new(name)
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| name.to_string_lossy().into_owned());
        let ext = Path::new(name)
            .extension()
            .map(|ext| ext.to_string_lossy().into_owned());
        let target = dir.join(crate::config::unique_name(dir, &stem, ext.as_deref()));

        if std::fs::rename(&source, &target).is_err() {
            // 跨文件系统（U 盘 → 桌面、桌面 → 挂载点）rename 会 EXDEV
            let copied = if source.is_dir() {
                copy_tree(&source, &target)
            } else {
                std::fs::copy(&source, &target)
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            };
            if let Err(error) = copied {
                return Outcome::Failed(crate::i18n::t_fmt(
                    "移入「{}」失败：{}",
                    "Couldn't move it into “{}”: {}",
                    &[dir.display().to_string(), friendly_error(&source, &error)],
                ));
            }
            let _ = if source.is_dir() {
                std::fs::remove_dir_all(&source)
            } else {
                std::fs::remove_file(&source)
            };
        }
        landed.push(target);
    }

    if landed.is_empty() {
        return Outcome::Ignored;
    }
    app.desktop_icons.reload();
    // 源目录和目标目录的访达窗口都刷新一下
    for window in app.windows.iter_mut() {
        let Some(model) = window.content.finder_mut() else {
            continue;
        };
        if model.cwd == dir || roots.iter().any(|root| root == &model.cwd) {
            model.refresh();
        }
    }
    let names: Vec<String> = landed
        .iter()
        .map(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
        .collect();
    Outcome::Handled(crate::i18n::t_fmt(
        "已移入「{}」：{}",
        "Moved into “{}”: {}",
        &[dir.display().to_string(), names.join("、")],
    ))
}

/// 把负载放成 `dir` 里的真实文件；`files` 是「复制进来的源路径」。
pub(crate) fn land(app: &mut App, finder: Option<usize>, dir: &Path, payload: Payload) -> Outcome {
    let (sources, made) = match materialize(dir, payload) {
        Ok(pair) => pair,
        Err(error) => return Outcome::Failed(error),
    };

    // 已经直接写进目标目录的（图片 / 文本）不用再复制一遍。
    let copies: Vec<PathBuf> = sources
        .iter()
        .filter(|path| path.parent() != Some(dir))
        .cloned()
        .collect();

    let mut landed = made.clone();
    if !copies.is_empty() {
        match finder {
            Some(index) => {
                // 走 Finder 自己的批量粘贴：重名编号、标签继承、撤销栈都在那边。
                let Some(model) = app.windows[index].content.finder_mut() else {
                    return Outcome::Failed(
                        crate::i18n::t("目标窗口已经不在了", "The target window is gone")
                            .to_string(),
                    );
                };
                if !model.paste_files(&copies, false) {
                    return Outcome::Failed(
                        model.error.clone().unwrap_or_else(|| {
                            crate::i18n::t("复制失败", "Copy failed").to_string()
                        }),
                    );
                }
                landed.extend(copies);
            }
            None => {
                if let Err(error) = crate::config::ensure_dir(dir) {
                    return Outcome::Failed(format!("{error}"));
                }
                for source in &copies {
                    match copy_into(source, dir) {
                        Ok(path) => landed.push(path),
                        Err(error) => return Outcome::Failed(error),
                    }
                }
                // Finder 可能正开着桌面目录，刷新一下才能看见新文件。
                for window in app.windows.iter_mut() {
                    let Some(model) = window.content.finder_mut() else {
                        continue;
                    };
                    if model.cwd == dir {
                        model.refresh();
                    }
                }
            }
        }
    }

    if landed.is_empty() {
        return Outcome::Ignored;
    }
    let names: Vec<String> = landed
        .iter()
        .map(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
        .collect();
    Outcome::Handled(crate::i18n::t_fmt(
        "已放到「{}」：{}",
        "Dropped into “{}”: {}",
        &[dir.display().to_string(), names.join("、")],
    ))
}

/// 需要「先写成文件」的负载在这里落成临时/目标文件；
/// 文件列表原样返回（后面要么走 Finder 粘贴，要么自己复制）。
fn materialize(dir: &Path, payload: Payload) -> Result<(Vec<PathBuf>, Vec<PathBuf>), String> {
    match payload {
        Payload::Files(paths) => Ok((paths, Vec::new())),
        Payload::Text(text) => {
            crate::config::ensure_dir(dir).map_err(|error| format!("{error}"))?;
            let name = crate::config::unique_name(
                dir,
                crate::i18n::t("拖入的文本", "Dropped Text"),
                Some("txt"),
            );
            let path = dir.join(name);
            std::fs::write(&path, text).map_err(|error| {
                crate::i18n::t_fmt(
                    "写文本失败：{}",
                    "Couldn't write the text: {}",
                    &[error.to_string()],
                )
            })?;
            Ok((vec![path.clone()], vec![path]))
        }
        Payload::Image(bytes, ext) => {
            crate::config::ensure_dir(dir).map_err(|error| format!("{error}"))?;
            let name = crate::config::unique_name(
                dir,
                crate::i18n::t("拖入的图片", "Dropped Image"),
                Some(ext),
            );
            let path = dir.join(name);
            std::fs::write(&path, bytes).map_err(|error| {
                crate::i18n::t_fmt(
                    "写图片失败：{}",
                    "Couldn't write the image: {}",
                    &[error.to_string()],
                )
            })?;
            Ok((vec![path.clone()], vec![path]))
        }
        Payload::Empty => Ok((Vec::new(), Vec::new())),
    }
}

/// 复制一个文件/目录进 `dir`，重名自动编号。返回新路径。
fn copy_into(source: &Path, dir: &Path) -> Result<PathBuf, String> {
    let Some(name) = source.file_name() else {
        return Err(crate::i18n::t("这个文件没有名字", "That file has no name").to_string());
    };
    let stem = Path::new(name)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_string_lossy().into_owned());
    let ext = Path::new(name)
        .extension()
        .map(|ext| ext.to_string_lossy().into_owned());
    let target = dir.join(crate::config::unique_name(dir, &stem, ext.as_deref()));

    if source.is_dir() {
        copy_tree(source, &target)?;
    } else {
        std::fs::copy(source, &target).map_err(|error| {
            crate::i18n::t_fmt(
                "复制「{}」失败：{}",
                "Couldn't copy “{}”: {}",
                &[name.to_string_lossy().into_owned(), error.to_string()],
            )
        })?;
    }
    Ok(target)
}

pub(crate) fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|error| format!("{error}"))?;
    let entries = std::fs::read_dir(from).map_err(|error| format!("{error}"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let target = to.join(entry.file_name());
        if path.is_dir() {
            copy_tree(&path, &target)?;
        } else {
            std::fs::copy(&path, &target).map_err(|error| format!("{error}"))?;
        }
    }
    Ok(())
}

fn import_into_photos(app: &mut App, index: usize, payload: Payload) -> Outcome {
    let paths: Vec<PathBuf> = match payload {
        Payload::Image(bytes, ext) => {
            // 字节先在系统临时目录落一个，再交给相册复制进去：
            // 相册的导入接口只认路径（和文件选择器共用一个入口）。
            let dir = std::env::temp_dir().join("aqua-drop");
            if let Err(error) = crate::config::ensure_dir(&dir) {
                return Outcome::Failed(format!("{error}"));
            }
            let name = crate::config::unique_name(&dir, "drop", Some(ext));
            let path = dir.join(name);
            if let Err(error) = std::fs::write(&path, bytes) {
                return Outcome::Failed(format!("{error}"));
            }
            vec![path]
        }
        Payload::Files(paths) => paths,
        Payload::Text(_) | Payload::Empty => return Outcome::Ignored,
    };

    let Some(model) = app.windows[index].content.photos_mut() else {
        return Outcome::Ignored;
    };
    // 拖到相册行上：只进那一行代表的相册。没停在相册行时才落当前相册。
    let album = model.drop_album.take();
    let mut imported = 0;
    let mut last_error = None;
    for path in &paths {
        let ok = match &album {
            Some(album) => model.import_path_into(album, path),
            None => model.import_path(path),
        };
        if ok {
            imported += 1;
        } else {
            last_error = model.error.clone();
        }
    }
    // 临时文件用完就删（相册里已经是副本）
    for path in &paths {
        if path.starts_with(std::env::temp_dir().join("aqua-drop")) {
            let _ = std::fs::remove_file(path);
        }
    }

    if imported > 0 {
        let album_name = album
            .as_ref()
            .and_then(|album| album.file_name())
            .map(|name| name.to_string_lossy().to_string());
        match album_name {
            Some(name) => Outcome::Handled(crate::i18n::t_fmt(
                "已把 {} 张照片导入「{}」",
                "Imported {} photo(s) into “{}”",
                &[imported.to_string(), name],
            )),
            None => Outcome::Handled(crate::i18n::t_fmt(
                "已导入 {} 张照片",
                "Imported {} photo(s)",
                &[imported.to_string()],
            )),
        }
    } else {
        Outcome::Failed(last_error.unwrap_or_else(|| {
            crate::i18n::t("没有可导入的图片", "No importable image").to_string()
        }))
    }
}

/// 外壳入口：把一条 `Message::Dropped` 走完并回一条通知文案。
///
/// 放在这里而不是 `App::update` 里，是为了让 `update` 只多一个 `match` 分支。
pub fn handle(app: &mut App, kind: Option<Kind>, mime: &str, data: &[u8]) -> Outcome {
    handle_at(app, kind, None, mime, data)
}

pub fn handle_at(
    app: &mut App,
    kind: Option<Kind>,
    point: Option<(f32, f32)>,
    mime: &str,
    data: &[u8],
) -> Outcome {
    let payload = payload(mime, data);
    apply_at(app, kind, point, payload)
}

/// 通知的标题（中英各一份，跟着 `AQUA_SHOT_LANG` 走）
pub fn title() -> &'static str {
    crate::i18n::t("拖放", "Drag & Drop")
}

/// 供 `App::update` 里那条分支直接用
pub fn run(
    app: &mut App,
    kind: Option<Kind>,
    point: (f32, f32),
    mime: &str,
    data: &[u8],
) -> Vec<Message> {
    run_with_mode(app, kind, point, mime, data, DropMode::Copy)
}

/// 同 [`run`]，但由调用方指定落盘方式。
///
/// 外壳自己发起的拖动（访达 / 桌面图标往外拖）落回自己表面时走这条：Wayland 的
/// drop 不带来源，不告诉它「这是同一份文件」的话只能复制，用户看到的就是
/// 「拖到桌面，原文件夹里还留着一份」。
pub fn run_with_mode(
    app: &mut App,
    kind: Option<Kind>,
    point: (f32, f32),
    mime: &str,
    data: &[u8],
    mode: DropMode,
) -> Vec<Message> {
    let payload = payload(mime, data);
    run_payload(app, kind, point, payload, mode)
}

/// 负载已经解析好的入口：外壳要先看一眼负载才知道该移动还是复制时走这条。
pub fn run_payload(
    app: &mut App,
    kind: Option<Kind>,
    point: (f32, f32),
    payload: Payload,
    mode: DropMode,
) -> Vec<Message> {
    let outcome = apply_at_mode(app, kind, Some(point), payload, mode);
    match outcome {
        Outcome::Handled(body) => {
            app.notify(title(), &body);
            Vec::new()
        }
        Outcome::Failed(body) => {
            app.notify(crate::i18n::t("拖放失败", "Drop Failed"), &body);
            Vec::new()
        }
        Outcome::Ignored => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shelf_window_accepts_file_drops_through_the_bridge() {
        let mut app = App::new(false, false, false);
        app.open_static(crate::apps::Kind::Shelf);
        let id = app
            .windows
            .iter()
            .rev()
            .find(|window| window.app == "shelf")
            .map(|window| window.id)
            .expect("暂存架窗口");
        let (tx, rx) = std::sync::mpsc::channel();
        app.bridge_cmd = Some(tx);

        let outcome = apply(
            &mut app,
            Some(Kind::Window(id)),
            Payload::Files(vec![PathBuf::from("/tmp/a.txt")]),
        );
        assert!(matches!(outcome, Outcome::Handled(_)), "文件要进暂存架");
        assert!(
            matches!(
                rx.try_recv(),
                Ok(aqua_bridge::Command::AddToShelf(paths))
                    if paths == vec!["/tmp/a.txt".to_string()]
            ),
            "拖放要复用 Finder 右键那一条 AddToShelf"
        );

        // 图片字节没有落点目录：不接，也不能假装收下。
        assert_eq!(
            apply(
                &mut app,
                Some(Kind::Window(id)),
                Payload::Image(b"\x89PNG".to_vec(), "png")
            ),
            Outcome::Ignored
        );
    }

    #[test]
    fn a_window_that_takes_no_files_ignores_them_instead_of_copying_to_desktop() {
        let mut app = App::new(false, false, false);
        app.open_static(crate::apps::Kind::Calculator);
        let id = app
            .windows
            .iter()
            .rev()
            .find(|window| window.app == "calculator")
            .map(|window| window.id)
            .expect("计算器窗口");

        assert_eq!(
            apply(
                &mut app,
                Some(Kind::Window(id)),
                Payload::Files(vec![PathBuf::from("/tmp/不该落到桌面.txt")])
            ),
            Outcome::Ignored
        );
    }

    #[test]
    fn uri_list_reads_local_paths_only() {
        let payload = b"file:///home/a/one.txt\r\n# comment\r\nhttps://example.com/x\r\nfile:///home/a/two%20words.md\r\n\r\nfile:///home/a/one.txt\r\n";
        let paths = paths_from_uri_list(payload);
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/home/a/one.txt"),
                PathBuf::from("/home/a/two words.md"),
            ],
            "注释行、非 file:// 项要丢掉；重复项只留一次"
        );
    }

    #[test]
    fn uri_list_decodes_utf8_percent_escapes() {
        let payload = "file:///home/a/%E4%B8%AD%E6%96%87.txt".as_bytes();
        assert_eq!(
            paths_from_uri_list(payload),
            vec![PathBuf::from("/home/a/中文.txt")]
        );
    }

    #[test]
    fn uri_list_with_only_junk_is_empty() {
        assert!(paths_from_uri_list(b"# nothing here\r\n").is_empty());
        assert!(paths_from_uri_list(b"").is_empty());
        // 目录根、file:// 后面没有路径都当无效
        assert!(paths_from_uri_list(b"file:///\r\n").is_empty());
    }

    #[test]
    fn percent_decode_keeps_invalid_sequences() {
        assert_eq!(percent_decode("a%zzb"), "a%zzb");
        assert_eq!(percent_decode("100%"), "100%");
    }

    #[test]
    fn uri_for_path_encodes_spaces_and_utf8() {
        assert_eq!(
            uri_for_path(Path::new("/home/a/one.txt")),
            "file:///home/a/one.txt"
        );
        assert_eq!(
            uri_for_path(Path::new("/home/a/two words.md")),
            "file:///home/a/two%20words.md"
        );
        assert_eq!(
            uri_for_path(Path::new("/home/a/中文.txt")),
            "file:///home/a/%E4%B8%AD%E6%96%87.txt"
        );
        // `#` 不编码会被当成 uri-list 的注释行
        assert_eq!(
            uri_for_path(Path::new("/home/a/x#1.txt")),
            "file:///home/a/x%231.txt"
        );
    }

    #[test]
    fn uri_list_roundtrips_through_receiver() {
        let paths = vec![
            PathBuf::from("/home/a/plain.txt"),
            PathBuf::from("/home/a/with space.txt"),
            PathBuf::from("/home/a/中文 名.md"),
        ];
        let text = uri_list(&paths);
        assert!(text.ends_with("\r\n"), "最后一行也要 CRLF");
        assert_eq!(paths_from_uri_list(text.as_bytes()), paths);
    }

    #[test]
    fn uri_list_of_nothing_is_empty() {
        assert_eq!(uri_list(&[]), "");
    }

    #[test]
    fn payload_picks_kind_by_mime() {
        assert_eq!(
            payload("text/uri-list", b"file:///tmp/x\n"),
            Payload::Files(vec![PathBuf::from("/tmp/x")])
        );
        assert_eq!(
            payload("text/plain", "你好".as_bytes()),
            Payload::Text("你好".to_string())
        );
        assert_eq!(
            payload("image/png", b"\x89PNG"),
            Payload::Image(b"\x89PNG".to_vec(), "png")
        );
        // 空白文本不算负载：拖一段空选择不该落一个空文件
        assert_eq!(payload("text/plain", b"   \n"), Payload::Empty);
        assert_eq!(payload("application/x-weird", b"x"), Payload::Empty);
    }

    /// Dock 上的文件要落到指针下的那个图标，而不是一律掉到桌面。
    #[test]
    fn a_dock_drop_lands_on_the_icon_under_the_pointer() {
        let mut app = App::new(false, false, false);
        let finder = crate::dock::items()
            .iter()
            .position(|item| item.key == "finder")
            .expect("Finder 在 Dock 里");
        let (w, _h) = crate::dock::surface_size(&app);
        let left = (crate::app::view_w() - w) / 2.0;
        let y = crate::app::view_h() - 40.0;
        let mut point = None;
        let mut x = left;
        while x < left + w {
            if crate::dock::hit(&app, x, y) == Some(finder) {
                point = Some((x, y));
                break;
            }
            x += 1.0;
        }
        let point = point.expect("扫不到 Finder 的格子");

        // Dock 空白（甚至表面外）不是桌面：不能掉一份到 ~/Desktop。
        assert_eq!(
            apply_at(
                &mut app,
                Some(Kind::Dock),
                Some((2.0, 2.0)),
                Payload::Files(vec![std::env::temp_dir().join("nowhere.txt")])
            ),
            Outcome::Ignored
        );

        let dir = std::env::temp_dir().join(format!("aqua-dock-drop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("临时目录");
        let file = dir.join("a.txt");
        std::fs::write(&file, b"x").expect("临时文件");

        let outcome = apply_at(
            &mut app,
            Some(Kind::Dock),
            Some(point),
            Payload::Files(vec![file.clone()]),
        );
        assert!(
            matches!(outcome, Outcome::Handled(ref message) if message.contains("访达")),
            "Dock 的 Finder 图标要接管文件拖放：{outcome:?}"
        );
        assert!(
            app.windows.iter().any(|window| window.app == "finder"),
            "应在 Finder 里打开父目录"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_drop_on_the_magnified_trash_reaches_the_trash() {
        let mut app = App::new(false, false, false);
        let k = app.settings.dock_scale.clamp(0.75, 1.2);
        let trash = crate::dock::items()
            .iter()
            .position(|item| item.key == "trash")
            .expect("Dock 永远有废纸篓");
        let slot = trash + usize::from(trash >= crate::dock::separator_after_for_tests());
        let static_centers = crate::dock::centers_for_tests(k);
        app.dock_anim.settle(static_centers[slot]);
        let (arranged, sizes, _) = crate::dock::layout_for_tests(k, Some(static_centers[slot]), 1.0);

        let dir = std::env::temp_dir().join(format!("aqua-dock-mag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("临时目录");
        let name = format!("放大废纸篓-{}.txt", std::process::id());
        let file = dir.join(&name);
        std::fs::write(&file, b"x").expect("临时文件");

        let (w, h) = crate::dock::surface_size(&app);
        let left = (crate::app::view_w() - w) / 2.0;
        let top = crate::app::view_h() - aqua_theme::metrics::DOCK_MARGIN_BOTTOM - h;
        let y = top + h - 18.0;
        let x = left + arranged[slot] + sizes[slot] / 2.0 - 2.0;

        let outcome = apply_at(
            &mut app,
            Some(Kind::Dock),
            Some((x, y)),
            Payload::Files(vec![file.clone()]),
        );
        assert!(
            matches!(outcome, Outcome::Handled(ref message) if message.contains("废纸篓")),
            "放大后的废纸篓应当接住文件：{outcome:?}"
        );
        assert!(!file.exists(), "文件应当已经进回收站");
        // 清理真回收站里的测试文件。
        if let Ok(read) = std::fs::read_dir(crate::config::trash_dir()) {
            for entry in read.flatten() {
                if entry.file_name().to_string_lossy() == name {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 外部应用拖进来的文件（只有 uri-list 字节、没有可删的源）必须落到桌面。
    ///
    /// 这一条覆盖的是接收侧整条落盘路径；真机上「拖不进来」通常先坏在合成器/
    /// 输入区，输入区那半由 `engine` 的 Dock 用例盯着。
    #[test]
    fn an_external_uri_list_drop_lands_on_the_desktop() {
        let mut app = App::new(false, false, false);
        let dir = std::env::temp_dir().join(format!("aqua-ext-src-{}", std::process::id()));
        let desktop = std::env::temp_dir().join(format!("aqua-ext-dst-{}", std::process::id()));
        for path in [&dir, &desktop] {
            let _ = std::fs::remove_dir_all(path);
            std::fs::create_dir_all(path).expect("临时目录");
        }
        let name = format!("外部文件-{}.txt", std::process::id());
        let source = dir.join(&name);
        std::fs::write(&source, b"x").expect("临时文件");
        app.desktop_icons.dir = desktop.clone();
        app.desktop_icons.reload();

        // 平台中立地喂「已经解析好的文件列表」：Windows 的盘符路径不能用
        // `file://` 往返（那只在 Linux 上成立），这里要验的是落盘路由。
        let outcome = apply_at(
            &mut app,
            Some(Kind::Wallpaper),
            Some((40.0, 40.0)),
            Payload::Files(vec![source.clone()]),
        );
        assert!(
            matches!(outcome, Outcome::Handled(ref message) if message.contains("已放到")),
            "外部拖放要落到桌面：{outcome:?}"
        );
        assert!(desktop.join(&name).exists(), "桌面目录里应当出现副本");
        assert!(source.exists(), "外部拖放的源文件不该被删（我们是复制）");

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&desktop);
    }

    #[test]
    fn a_drop_in_the_band_above_the_dock_lands_on_the_desktop() {
        let mut app = App::new(false, false, false);
        let (w, h) = crate::dock::surface_size(&app);
        let x = (crate::app::view_w() - w) / 2.0 + w / 2.0;
        let y = crate::app::view_h() - aqua_theme::metrics::DOCK_MARGIN_BOTTOM - h + 4.0;
        assert!(
            crate::dock::surface_contains(&app, x, y),
            "这一条必须在 Dock 表面之内"
        );
        assert!(
            !crate::dock::contains(&app, x, y),
            "这一条必须在玻璃条之外（放大区里）"
        );

        let dir = std::env::temp_dir().join(format!("aqua-dock-band-{}", std::process::id()));
        let desktop = std::env::temp_dir().join(format!("aqua-dock-band-desktop-{}", std::process::id()));
        for path in [&dir, &desktop] {
            let _ = std::fs::remove_dir_all(path);
            std::fs::create_dir_all(path).expect("临时目录");
        }
        let file = dir.join("band.txt");
        std::fs::write(&file, b"x").expect("临时文件");
        app.desktop_icons.dir = desktop.clone();

        let outcome = apply_at(
            &mut app,
            Some(Kind::Dock),
            Some((x, y)),
            Payload::Files(vec![file.clone()]),
        );
        assert!(
            matches!(outcome, Outcome::Handled(ref message) if message.contains("已放到")),
            "透明带里的落点要按桌面处理：{outcome:?}"
        );
        assert!(
            desktop.join("band.txt").exists(),
            "文件应当落到桌面目录里"
        );
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&desktop);
    }
}
