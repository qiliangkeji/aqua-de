mod images;
pub mod snippets;
pub use snippets::Snippet;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use tokio::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardItem {
    pub id: String,
    pub preview: String,
    pub is_image: bool,
    pub image_path: Option<PathBuf>,
}

pub enum ClipboardContent {
    Text(String),
    Image(Vec<u8>),
}

fn decode_content(bytes: Vec<u8>, is_image: bool) -> Result<ClipboardContent, String> {
    if bytes.is_empty() {
        return Err("clipboard.copy_error".into());
    }
    if is_image {
        let image =
            image::load_from_memory(&bytes).map_err(|_| "clipboard.copy_error".to_string())?;
        if image::guess_format(&bytes).ok() == Some(image::ImageFormat::Png) {
            return Ok(ClipboardContent::Image(bytes));
        }
        let mut png = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut png, image::ImageFormat::Png)
            .map_err(|_| "clipboard.copy_error".to_string())?;
        Ok(ClipboardContent::Image(png.into_inner()))
    } else {
        String::from_utf8(bytes)
            .map(ClipboardContent::Text)
            .map_err(|_| "clipboard.copy_error".to_string())
    }
}

fn has_history_watcher(processes: &str, mime: &str) -> bool {
    processes.lines().any(|line| {
        let arguments: Vec<_> = line.split_whitespace().collect();
        let requested = arguments
            .windows(2)
            .find_map(|pair| matches!(pair[0], "--type" | "-t").then_some(pair[1]))
            .or_else(|| {
                arguments
                    .iter()
                    .find_map(|argument| argument.strip_prefix("--type="))
            });
        requested.is_none_or(|requested| requested.split('/').next() == Some(mime))
            && (arguments.contains(&"--watch") || arguments.contains(&"-w"))
            && arguments.contains(&"cliphist")
            && arguments.contains(&"store")
    })
}

fn local_image_path(text: &str) -> Option<PathBuf> {
    let text = text.trim();
    if text.lines().count() != 1 {
        return None;
    }
    let path = if text.starts_with("file://") {
        reqwest::Url::parse(text).ok()?.to_file_path().ok()?
    } else {
        PathBuf::from(text)
    };
    if !path.is_absolute() {
        return None;
    }
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    matches!(
        extension.as_str(),
        "png" | "jpeg" | "jpg" | "webp" | "gif" | "bmp" | "tiff" | "tif"
    )
    .then_some(path)
}

/// 把 `text/uri-list` 解析成绝对路径表。
///
/// 规则（RFC 2483）：`#` 开头是注释，一行一个 URI；也接受裸路径（有的工具
/// 直接写 `/home/a/b`）。解析不出本地路径的条目直接跳过，不猜。
pub fn parse_uri_list(text: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let path = if line.starts_with("file://") {
            reqwest::Url::parse(line)
                .ok()
                .and_then(|url| url.to_file_path().ok())
        } else if line.starts_with('/') {
            Some(PathBuf::from(line))
        } else {
            None
        };
        if let Some(path) = path {
            let path = path.to_string_lossy().to_string();
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
    }
    paths
}

fn cache_local_image(id: &str, text: &str) -> Option<PathBuf> {    use std::hash::{Hash, Hasher};
    let bytes = std::fs::read(local_image_path(text)?).ok()?;
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hash);
    let cache_dir = PathBuf::from("/tmp/aqua_clipboard");
    std::fs::create_dir_all(&cache_dir).ok()?;
    let path = cache_dir.join(format!("{id}-{:x}-preview.png", hash.finish()));
    if !path.is_file() {
        let ClipboardContent::Image(png) = decode_content(bytes, true).ok()? else {
            return None;
        };
        std::fs::write(&path, png).ok()?;
    }
    Some(path)
}

fn parse_image_preview(raw: &str) -> String {
    let inner = raw
        .strip_prefix("[[ binary data")
        .unwrap_or(raw)
        .trim_end_matches(']')
        .trim();

    let tokens: Vec<&str> = inner.split_whitespace().collect();
    let mut size_part = String::new();
    let mut format_part = String::new();
    let mut dimensions_part = String::new();

    let mut index = 0;
    while index < tokens.len() {
        let token = tokens[index];
        if (token.chars().all(|c| c.is_ascii_digit() || c == '.')
            || token.chars().any(|c| c.is_ascii_digit()))
            && index + 1 < tokens.len()
        {
            let next = tokens[index + 1];
            if next.ends_with('B') || next == "bytes" {
                size_part = format!("{token} {next}");
                index += 2;
                continue;
            }
        }
        if token.contains('x')
            && token.chars().all(|c| c.is_ascii_digit() || c == 'x')
            && !token.starts_with('x')
            && !token.ends_with('x')
        {
            dimensions_part = token.replace('x', "×");
            index += 1;
            continue;
        }
        if matches!(
            token.to_lowercase().as_str(),
            "png" | "jpeg" | "jpg" | "webp" | "gif" | "bmp" | "svg"
        ) {
            format_part = token.to_uppercase();
            index += 1;
            continue;
        }
        index += 1;
    }

    let mut parts = Vec::new();
    if !format_part.is_empty() {
        parts.push(format_part);
    }
    if !dimensions_part.is_empty() {
        parts.push(dimensions_part);
    }
    if !size_part.is_empty() {
        parts.push(size_part);
    }

    if parts.is_empty() {
        if !inner.is_empty() {
            inner.to_string()
        } else {
            String::new()
        }
    } else {
        parts.join(" • ")
    }
}

#[derive(Clone)]
pub struct ClipboardService {
    fallback_history: Arc<Mutex<VecDeque<String>>>,
    snippets: Arc<Mutex<snippets::SnippetsConfig>>,
    images: Arc<Mutex<images::HistoryImages>>,
}

impl Default for ClipboardService {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipboardService {
    pub fn new() -> Self {
        let service = Self {
            fallback_history: Arc::new(Mutex::new(VecDeque::new())),
            snippets: Arc::new(Mutex::new(snippets::SnippetsConfig::load())),
            images: Arc::new(Mutex::new(images::HistoryImages::default())),
        };

        let has_cliphist = Command::new("cliphist")
            .arg("version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);

        if has_cliphist {
            service.ensure_watch_daemon();
        } else {
            let svc = service.clone();
            crate::spawn_tokio(async move {
                svc.start_watcher().await;
            });
        }

        service
    }

    fn ensure_watch_daemon(&self) {
        crate::spawn_tokio(async {
            let output = tokio::process::Command::new("pgrep")
                .args(["-a", "-x", "wl-paste"])
                .output()
                .await;
            let processes = output
                .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
                .unwrap_or_default();
            for mime in ["text", "image"] {
                if !has_history_watcher(&processes, mime) {
                    let _ = tokio::process::Command::new("wl-paste")
                        .args(["--type", mime, "--watch", "cliphist", "store"])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn();
                }
            }
        });
    }

    async fn start_watcher(&self) {
        let mut last_text = String::new();
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;

            if let Ok(out) = tokio::process::Command::new("wl-paste")
                .args(["-t", "text"])
                .output()
                .await
            {
                if out.status.success() {
                    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    if !text.is_empty() && text != last_text {
                        last_text = text.clone();

                        if let Ok(mut guard) = self.fallback_history.lock() {
                            guard.retain(|x| x != &text);
                            guard.push_front(text);
                            if guard.len() > 50 {
                                guard.pop_back();
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn read_text(&self) -> Option<String> {
        let output = Command::new("wl-paste")
            .args(["--no-newline", "--type", "text"])
            .output()
            .or_else(|_| {
                Command::new("xclip")
                    .args(["-selection", "clipboard", "-o"])
                    .output()
            })
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8(output.stdout).ok()?;
        (!text.is_empty()).then_some(text)
    }

    /// 读系统剪贴板里的文件列表（`text/uri-list`）。
    ///
    /// 和 `read_text` 一样靠 `wl-paste`；X11 会话退回 `xclip -t text/uri-list`。
    /// 解析失败或不是文件剪贴板时返回空表，调用方按「没有文件」处理。
    pub fn read_files(&self) -> Vec<String> {
        let output = match Command::new("wl-paste")
            .args(["--no-newline", "--type", "text/uri-list"])
            .output()
            .or_else(|_| {
                Command::new("xclip")
                    .args(["-selection", "clipboard", "-t", "text/uri-list", "-o"])
                    .output()
            }) {
            Ok(output) if output.status.success() => output,
            _ => return Vec::new(),
        };
        parse_uri_list(&String::from_utf8_lossy(&output.stdout))
    }

    pub fn fetch_history(&self) -> Vec<ClipboardItem> {
        let output = Command::new("cliphist").arg("list").output();

        if let Ok(out) = output {
            if out.status.success() {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let mut items = Vec::new();

                for line in stdout.lines() {
                    let line = line.trim();
                    if line.is_empty() {
                        continue;
                    }

                    if let Some((id, rest)) = line.split_once('\t') {
                        let id_trimmed = id.trim();
                        let rest_trimmed = rest.trim();
                        let mut is_image = rest_trimmed.starts_with("[[ binary data")
                            || rest_trimmed.contains("[[ binary data");

                        let (preview, image_path) = if is_image {
                            let clean_preview = parse_image_preview(rest_trimmed);
                            let cache_dir = PathBuf::from("/tmp/aqua_clipboard");
                            let _ = std::fs::create_dir_all(&cache_dir);
                            let file_path = cache_dir.join(format!("{id_trimmed}-preview.png"));

                            let is_cached = std::fs::read(&file_path)
                                .is_ok_and(|bytes| image::load_from_memory(&bytes).is_ok());

                            if !is_cached {
                                if let Ok(out) = Command::new("cliphist")
                                    .args(["decode", id_trimmed])
                                    .output()
                                {
                                    if out.status.success()
                                        && let Ok(ClipboardContent::Image(bytes)) =
                                            decode_content(out.stdout, true)
                                    {
                                        let _ = std::fs::write(&file_path, bytes);
                                    }
                                }
                            }

                            let resolved_path = if std::fs::read(&file_path)
                                .is_ok_and(|bytes| image::load_from_memory(&bytes).is_ok())
                            {
                                Some(file_path)
                            } else {
                                None
                            };

                            (clean_preview, resolved_path)
                        } else {
                            let path = (rest_trimmed.starts_with('/')
                                || rest_trimmed.starts_with("file://"))
                            .then_some(())
                            .and_then(|_| {
                                let output = Command::new("cliphist")
                                    .args(["decode", id_trimmed])
                                    .output()
                                    .ok()?;
                                if !output.status.success() {
                                    return None;
                                }
                                cache_local_image(
                                    id_trimmed,
                                    std::str::from_utf8(&output.stdout).ok()?,
                                )
                            });
                            is_image = path.is_some();
                            (rest_trimmed.to_string(), path)
                        };

                        items.push(ClipboardItem {
                            id: id_trimmed.to_string(),
                            preview,
                            is_image,
                            image_path,
                        });
                    }
                }

                if !items.is_empty() {
                    if let Ok(mut images) = self.images.lock() {
                        images.retain_unique(&mut items);
                    }
                    return items;
                }
            }
        }

        if let Ok(guard) = self.fallback_history.lock() {
            let mut items = guard
                .iter()
                .map(|text| {
                    use std::hash::{Hash, Hasher};
                    let mut hash = std::collections::hash_map::DefaultHasher::new();
                    text.hash(&mut hash);
                    let id = format!("fallback-{:x}", hash.finish());
                    let image_path = cache_local_image(&id, text);
                    ClipboardItem {
                        id,
                        preview: text.clone(),
                        is_image: image_path.is_some(),
                        image_path,
                    }
                })
                .collect();
            if let Ok(mut images) = self.images.lock() {
                images.retain_unique(&mut items);
            }
            return items;
        }

        Vec::new()
    }

    pub fn read_item(&self, item: &ClipboardItem) -> Result<ClipboardContent, String> {
        if !item.is_image
            && self
                .fallback_history
                .lock()
                .is_ok_and(|history| history.iter().any(|text| text == &item.preview))
        {
            return Ok(ClipboardContent::Text(item.preview.clone()));
        }
        if item.is_image
            && let Some(path) = &item.image_path
            && let Ok(bytes) = std::fs::read(path)
            && let Ok(content) = decode_content(bytes, true)
        {
            return Ok(content);
        }
        let output = Command::new("cliphist")
            .args(["decode", &item.id])
            .output()
            .map_err(|_| "clipboard.copy_error".to_string())?;
        if !output.status.success() {
            return Err("clipboard.copy_error".into());
        }
        decode_content(output.stdout, item.is_image)
    }

    pub fn get_item_text(&self, item: &ClipboardItem) -> String {
        if !item.is_image {
            if let Ok(out) = Command::new("cliphist").args(["decode", &item.id]).output() {
                if out.status.success() && !out.stdout.is_empty() {
                    return String::from_utf8_lossy(&out.stdout).to_string();
                }
            }
        }
        item.preview.clone()
    }

    pub fn copy_binary(&self, bytes: &[u8], mime: &str) -> bool {
        let Ok(mut child) = Command::new("wl-copy")
            .args(["--type", mime])
            .stdin(Stdio::piped())
            .spawn()
        else {
            return false;
        };
        let written = child.stdin.take().is_some_and(|mut stdin| {
            use std::io::Write;
            stdin.write_all(bytes).is_ok()
        });
        let success = child.wait().is_ok_and(|status| status.success());
        written && success
    }

    pub fn copy_item(&self, item: &ClipboardItem) -> bool {
        if item.is_image {
            if let Some(ref path) = item.image_path {
                if path.exists() {
                    if let Ok(bytes) = std::fs::read(path) {
                        if self.copy_binary(&bytes, "image/png") {
                            return true;
                        }
                    }
                }
            }
            if let Ok(out) = Command::new("cliphist").args(["decode", &item.id]).output() {
                if out.status.success() && !out.stdout.is_empty() {
                    return self.copy_binary(&out.stdout, "image/png");
                }
            }
            return false;
        }

        if let Ok(out) = Command::new("cliphist").args(["decode", &item.id]).output() {
            if out.status.success() && !out.stdout.is_empty() {
                let text = String::from_utf8_lossy(&out.stdout);
                return self.copy_text(&text);
            }
        }

        self.copy_text(&item.preview)
    }

    pub fn clear_history(&self) -> bool {
        if let Ok(mut guard) = self.fallback_history.lock() {
            guard.clear();
        }
        let _ = Command::new("cliphist").arg("wipe").status();
        let _ = Command::new("wl-copy").arg("-c").status();
        let _ = std::fs::remove_dir_all("/tmp/aqua_clipboard");
        if let Ok(mut images) = self.images.lock() {
            *images = images::HistoryImages::default();
        }
        true
    }

    pub fn get_snippets(&self) -> Vec<Snippet> {
        self.snippets
            .lock()
            .map(|guard| guard.snippets.clone())
            .unwrap_or_default()
    }

    pub fn add_snippet(&self, title: &str, content: &str) -> Option<Snippet> {
        self.add_snippet_with_image(title, content, None)
    }

    pub fn add_snippet_with_image(
        &self,
        title: &str,
        content: &str,
        image_path: Option<&str>,
    ) -> Option<Snippet> {
        let mut guard = self.snippets.lock().ok()?;
        Some(guard.add_with_image(
            title.to_string(),
            content.to_string(),
            image_path.map(str::to_string),
        ))
    }

    /// 复制一个片段：图片片段读回 PNG，文本片段走 `wl-copy`。
    pub fn copy_snippet(&self, id: &str) -> bool {
        let Some(snippet) = self
            .get_snippets()
            .into_iter()
            .find(|snippet| snippet.id == id)
        else {
            return false;
        };
        if let Some(path) = snippet.image_path.as_deref() {
            // 图片片段只复制图片；路径丢了就明确失败，不能退化成复制
            // `PNG • 800×600` 这种预览文字。
            return std::fs::read(path)
                .ok()
                .is_some_and(|bytes| self.copy_binary(&bytes, "image/png"));
        }
        self.copy_text(&snippet.content)
    }

    pub fn remove_snippet(&self, id: &str) -> bool {
        let mut guard = match self.snippets.lock() {
            Ok(guard) => guard,
            Err(_) => return false,
        };
        guard.remove(id)
    }

    pub fn pin_from_history(&self, item: &ClipboardItem) -> bool {
        if item.is_image {
            // 图片片段不能再把 `[[ binary data … ]]` 当文本存：点击时要么复制
            // 图片，要么什么也不做。缓存 PNG 由 `fetch_history` 生成。
            let Some(path) = item.image_path.as_deref() else {
                return false;
            };
            let title = if item.preview.trim().is_empty() {
                "图片".to_string()
            } else {
                format!("图片 · {}", item.preview.trim())
            };
            return self
                .add_snippet_with_image(&title, item.preview.trim(), path.to_str())
                .is_some();
        }

        let content = item.preview.trim();
        if content.is_empty() {
            return false;
        }

        let first_line = content.lines().next().unwrap_or(content).trim();
        let title = if first_line.chars().count() > 30 {
            let truncated: String = first_line.chars().take(27).collect();
            format!("{truncated}...")
        } else {
            first_line.to_string()
        };

        self.add_snippet(&title, content).is_some()
    }

    pub fn is_pinned(&self, content: &str) -> bool {
        self.snippets
            .lock()
            .map(|guard| {
                guard
                    .snippets
                    .iter()
                    .any(|snippet| snippet.content == content)
            })
            .unwrap_or(false)
    }

    pub fn copy_text(&self, text: &str) -> bool {
        let Ok(mut child) = Command::new("wl-copy")
            .args(["--type", "text/plain;charset=utf-8"])
            .stdin(Stdio::piped())
            .spawn()
        else {
            return false;
        };
        let written = child.stdin.take().is_some_and(|mut stdin| {
            use std::io::Write;
            stdin.write_all(text.as_bytes()).is_ok()
        });
        let success = child.wait().is_ok_and(|status| status.success());
        written && success
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text/uri-list` 是 Finder 和其它文件管理器之间唯一的通用格式：
    /// CRLF、注释行、百分号转义、重复条目都要按规范处理。
    #[test]
    fn uri_list_parses_into_absolute_paths() {
        let text = "# comment\r\nfile:///home/a/My%20Doc.txt\r\n\r\nfile:///home/a/b.txt\r\n/home/a/c.txt\r\nhttps://example.com/x\r\n";
        assert_eq!(
            parse_uri_list(text),
            vec![
                "/home/a/My Doc.txt".to_string(),
                "/home/a/b.txt".to_string(),
                "/home/a/c.txt".to_string(),
            ]
        );
        assert!(parse_uri_list("").is_empty());
    }

    #[test]
    fn png_payloads_keep_their_original_encoding_when_copied() {
        let mut source = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 1)
            .write_to(&mut source, image::ImageFormat::Png)
            .expect("PNG fixture");
        let original = source.into_inner();
        let ClipboardContent::Image(copied) =
            decode_content(original.clone(), true).expect("PNG payload")
        else {
            panic!("image payload");
        };
        assert_eq!(copied, original);
    }

    #[test]
    fn general_watchers_cover_images_and_text_without_extra_daemons() {
        for process in [
            "10 wl-paste --watch cliphist store",
            "10 wl-paste -w cliphist store",
        ] {
            assert!(has_history_watcher(process, "image"));
            assert!(has_history_watcher(process, "text"));
        }
        assert!(has_history_watcher(
            "10 wl-paste --type=image/png --watch cliphist store",
            "image"
        ));
        assert!(!has_history_watcher(
            "10 wl-paste --type=image/png --watch cliphist store",
            "text"
        ));
        assert!(!has_history_watcher(
            "10 wl-paste --watch another store",
            "image"
        ));
    }

    #[test]
    fn image_payloads_are_validated_and_normalized_to_png() {
        let mut source = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 1)
            .write_to(&mut source, image::ImageFormat::Jpeg)
            .expect("JPEG fixture");
        let ClipboardContent::Image(bytes) =
            decode_content(source.into_inner(), true).expect("image payload")
        else {
            panic!("image payload");
        };
        assert_eq!(
            image::guess_format(&bytes).expect("image format"),
            image::ImageFormat::Png
        );
        let decoded = image::load_from_memory(&bytes).expect("PNG payload");
        assert_eq!((decoded.width(), decoded.height()), (2, 1));
    }

    #[test]
    fn invalid_clipboard_data_never_becomes_a_copy_payload() {
        assert!(decode_content(Vec::new(), false).is_err());
        assert!(decode_content(vec![0xff], false).is_err());
        assert!(decode_content(b"not an image".to_vec(), true).is_err());
        let ClipboardContent::Text(text) =
            decode_content("primera\nsegunda 🚀".as_bytes().to_vec(), false)
                .expect("UTF-8 payload")
        else {
            panic!("text payload");
        };
        assert_eq!(text, "primera\nsegunda 🚀");
    }

    #[test]
    fn text_watcher_does_not_mask_a_missing_image_watcher() {
        let text = "10 wl-paste --type text --watch cliphist store";
        assert!(has_history_watcher(text, "text"));
        assert!(!has_history_watcher(text, "image"));
        let both = format!("{text}\n11 wl-paste -t image --watch cliphist store");
        assert!(has_history_watcher(&both, "image"));
        assert!(!has_history_watcher(
            "12 wl-paste --type image --watch another store",
            "image"
        ));
    }

    #[test]
    fn local_images_and_file_uris_produce_png_payloads() {
        let directory =
            std::env::temp_dir().join(format!("capsule-image-test-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("fixture directory");
        let source = directory.join("image with spaces.jpg");
        image::DynamicImage::new_rgb8(3, 2)
            .save(&source)
            .expect("JPEG fixture");
        let uri = reqwest::Url::from_file_path(&source).expect("file URI");
        for text in [source.to_string_lossy().into_owned(), uri.to_string()] {
            let path = cache_local_image("local-image-test", &text).expect("cached PNG");
            let bytes = std::fs::read(&path).expect("cached image");
            assert_eq!(
                image::guess_format(&bytes).expect("format"),
                image::ImageFormat::Png
            );
            let decoded = image::load_from_memory(&bytes).expect("PNG");
            assert_eq!((decoded.width(), decoded.height()), (3, 2));
        }
        let first = cache_local_image("local-image-test", &uri.to_string()).expect("first image");
        image::DynamicImage::new_rgb8(4, 2)
            .save(&source)
            .expect("changed fixture");
        let second =
            cache_local_image("local-image-test", &uri.to_string()).expect("changed image");
        assert_ne!(first, second);
        std::fs::write(&source, "invalid image").expect("invalid fixture");
        assert!(cache_local_image("local-image-test", &uri.to_string()).is_none());
        assert!(local_image_path("https://example.com/image.png").is_none());
        assert!(local_image_path("relative.png").is_none());
        assert!(local_image_path("/one.png\n/two.png").is_none());
        std::fs::remove_dir_all(directory).expect("fixture cleanup");
    }

    #[test]
    fn test_parse_image_preview() {
        assert_eq!(
            parse_image_preview("[[ binary data 37 KiB png 563x773 ]]"),
            "PNG • 563×773 • 37 KiB"
        );
        assert_eq!(
            parse_image_preview("[[ binary data 1.2 MiB jpeg 1920x1080 ]]"),
            "JPEG • 1920×1080 • 1.2 MiB"
        );
        assert_eq!(parse_image_preview("[[ binary data 500 B ]]"), "500 B");
        assert_eq!(parse_image_preview("[[ binary data ]]"), "");
    }

    #[test]
    fn test_fetch_history_with_real_cliphist() {
        let service = ClipboardService {
            fallback_history: Arc::new(Mutex::new(VecDeque::new())),
            snippets: Arc::new(Mutex::new(snippets::SnippetsConfig::default())),
            images: Arc::new(Mutex::new(images::HistoryImages::default())),
        };
        let items = service.fetch_history();
        for item in &items {
            if item.is_image {
                assert!(!item.preview.contains("[[ binary data"));
                if let Some(ref path) = item.image_path {
                    assert!(path.exists());
                }
            }
        }
    }
}
