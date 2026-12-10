//! PDF 文本层：把 `pdftotext -bbox-layout` 的 XML 变成能选、能搜的词框。
//!
//! 预览把 PDF 每一页渲染成 PNG 再当图片看（见 `apps/preview.rs`），所以文字
//! 不是自己画出来的，而是**叠**在那张图上的一层：每页一串词框，坐标归一化到
//! 0..1（左上原点），画布上按 `screenshot::fit_rect` 缩放，和标注同一套算法。
//! 这样翻页、缩放、窗口尺寸变化都不用重新算文字位置。
//!
//! 为什么不内嵌一个 PDF 库：外壳要保持“一个二进制 + 系统里已有的 poppler”，
//! `pdftotext` 本来就和 `pdftoppm` 一起装在镜像里（`tools/rootfs-tools.sh`）。
//! 缺这个工具时这里给出明确错误，界面照旧看图，不会假装能选字。
//!
//! 词框来自 poppler 的排版分析，**顺序就是阅读顺序**：选区取两词之间的下标
//! 区间即可，不用再做一次行列排序。

use std::path::Path;

/// 一个词框。坐标是归一化的：`0..1`，左上角是 (0, 0)。
#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    pub text: String,
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    /// 行号（同一个 `<line>` 里的词同号）。选区换行靠它，不靠 y 相近去猜。
    pub line: u16,
}

impl Word {
    pub fn contains(&self, point: (f32, f32)) -> bool {
        point.0 >= self.x0 && point.0 <= self.x1 && point.1 >= self.y0 && point.1 <= self.y1
    }

    /// 点离这个框多远：框内是 0，框外按横向/纵向缺口算。
    fn distance(&self, point: (f32, f32)) -> (f32, f32) {
        let dx = if point.0 < self.x0 {
            self.x0 - point.0
        } else if point.0 > self.x1 {
            point.0 - self.x1
        } else {
            0.0
        };
        let dy = if point.1 < self.y0 {
            self.y0 - point.1
        } else if point.1 > self.y1 {
            point.1 - self.y1
        } else {
            0.0
        };
        (dx, dy)
    }
}

/// 一页的文字层。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PageText {
    /// 页面尺寸（PDF 点）。渲染图是按比例缩放的，所以只需要宽高判比例。
    pub width: f32,
    pub height: f32,
    /// 阅读顺序的词
    pub words: Vec<Word>,
}

impl PageText {
    pub fn is_empty(&self) -> bool {
        self.words.iter().all(|word| word.text.trim().is_empty())
    }

    /// 点在哪个词上。
    ///
    /// 点在空白处（行尾、行间）也要给一个词：拖选时鼠标一离开文字就会跳到
    /// 别处的话，选区根本拉不长。所以命中不到就取「同一行横向最近」，再不行
    /// 取「纵向最近」——纵向权重大，宁可跳到本行末尾，也不要跳到隔壁段。
    pub fn word_at(&self, point: (f32, f32)) -> Option<usize> {
        if self.words.is_empty() {
            return None;
        }
        if let Some(index) = self.words.iter().position(|word| word.contains(point)) {
            return Some(index);
        }

        let mut best: Option<(f32, usize)> = None;
        for (index, word) in self.words.iter().enumerate() {
            let (dx, dy) = word.distance(point);
            // 行距（dy）比字距（dx）贵 4 倍：同一行里横着漂移是正常的拖动，
            // 跨到上下行则多半是用户想换行选。
            let score = dy * 4.0 + dx;
            if best.is_none_or(|(current, _)| score < current) {
                best = Some((score, index));
            }
        }
        best.map(|(_, index)| index)
    }

    /// `anchor` 到 `focus` 之间的文字（含两端，顺序自动纠正）。
    ///
    /// 同一行用空格隔开，换行补 `\n`；中日韩字之间不加空格（poppler 会把
    /// 一整个中文词/句当一个 word，硬塞空格反而变成“你 好”）。
    pub fn text_between(&self, anchor: usize, focus: usize) -> String {
        let (start, end) = if anchor <= focus {
            (anchor, focus)
        } else {
            (focus, anchor)
        };
        let mut out = String::new();
        let mut last: Option<&Word> = None;
        for word in self.words.iter().skip(start).take(end - start + 1) {
            let text = word.text.trim();
            if text.is_empty() {
                continue;
            }
            if let Some(previous) = last {
                if previous.line == word.line {
                    if needs_space(previous.text.trim(), text) {
                        out.push(' ');
                    }
                } else {
                    out.push('\n');
                }
            }
            out.push_str(text);
            last = Some(word);
        }
        out
    }

    /// 选区的外接框（归一化），用来画高亮或滚动到可见位置。
    pub fn bounds_between(&self, anchor: usize, focus: usize) -> Option<(f32, f32, f32, f32)> {
        let (start, end) = if anchor <= focus {
            (anchor, focus)
        } else {
            (focus, anchor)
        };
        let mut bounds: Option<(f32, f32, f32, f32)> = None;
        for word in self.words.iter().skip(start).take(end - start + 1) {
            bounds = Some(match bounds {
                Some((x0, y0, x1, y1)) => (
                    x0.min(word.x0),
                    y0.min(word.y0),
                    x1.max(word.x1),
                    y1.max(word.y1),
                ),
                None => (word.x0, word.y0, word.x1, word.y1),
            });
        }
        bounds
    }
}

/// 两段文字之间要不要插空格。
///
/// 中日韩之间不加（poppler 会把一句中文切成几个词，硬塞空格就成了“你 好”）；
/// 其余情况都加——包括 `&Rust` 这种以符号开头的词，不加会粘成 `world&Rust`。
fn needs_space(left: &str, right: &str) -> bool {
    let left = left.chars().last();
    let right = right.chars().next();
    match (left, right) {
        (Some(a), Some(b)) => !is_cjk(a) && !is_cjk(b),
        _ => false,
    }
}

/// 这个字符属不属于中日韩文字块（判断分词间要不要空格用）。
fn is_cjk(character: char) -> bool {
    matches!(
        character as u32,
        0x2E80..=0x2FFF     // 部首扩展
            | 0x3000..=0x303F // CJK 标点
            | 0x3040..=0x30FF // 假名
            | 0x3400..=0x4DBF // 扩展 A
            | 0x4E00..=0x9FFF // 基本区
            | 0xF900..=0xFAFF // 兼容汉字
            | 0xFF00..=0xFFEF // 全角符号
            | 0xAC00..=0xD7AF // 谚文
    )
}

/// 一处搜索命中：`page` 页上 `start..=end` 这些词。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    pub page: usize,
    pub start: usize,
    pub end: usize,
}

/// 一次最多记这么多命中：几万处的 PDF 不值得全存，界面也不该滚。
pub const MAX_HITS: usize = 500;

/// 在整本 PDF 里找 `query`（大小写不敏感）。
///
/// 只在同一行里找：跨行的短语要靠“段落重排”才能匹配，而 PDF 的行是被排版
/// 定死的，跨行多半是同一句话被折断，硬匹配会把半句话也算进去。
pub fn find_hits(pages: &[PageText], query: &str) -> Vec<Hit> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }

    let mut hits = Vec::new();
    for (page_index, page) in pages.iter().enumerate() {
        // 按行分组：`line` 相同且下标连续的词算一行
        let mut cursor = 0;
        while cursor < page.words.len() {
            let line = page.words[cursor].line;
            let mut end = cursor;
            while end + 1 < page.words.len() && page.words[end + 1].line == line {
                end += 1;
            }
            find_in_line(page, page_index, cursor, end, &needle, &mut hits);
            if hits.len() >= MAX_HITS {
                hits.truncate(MAX_HITS);
                return hits;
            }
            cursor = end + 1;
        }
    }
    hits
}

/// 一行里找；`word_start ..= word_end` 是这一行在整页词表里的下标区间。
fn find_in_line(
    page: &PageText,
    page_index: usize,
    word_start: usize,
    word_end: usize,
    needle: &str,
    hits: &mut Vec<Hit>,
) {
    // 把这一行拼成一个字符串，同时记住每个词占的字符区间
    let mut line = String::new();
    let mut spans: Vec<(usize, usize, usize)> = Vec::new(); // (词下标, 起始字符, 结束字符)
    let mut last_line = None;
    for index in word_start..=word_end {
        let word = &page.words[index];
        let text = word.text.trim();
        if text.is_empty() {
            continue;
        }
        if last_line.is_some() && needs_space(line.trim_end(), text) {
            line.push(' ');
        }
        let start = line.chars().count();
        line.push_str(text);
        let end = line.chars().count();
        spans.push((index, start, end));
        last_line = Some(());
    }
    if spans.is_empty() {
        return;
    }

    let haystack: Vec<char> = line.to_lowercase().chars().collect();
    let needle_chars: Vec<char> = needle.chars().collect();
    if needle_chars.len() > haystack.len() {
        return;
    }

    let mut offset = 0;
    while offset + needle_chars.len() <= haystack.len() {
        if haystack[offset..offset + needle_chars.len()] == needle_chars[..] {
            // 命中的字符区间 [offset, offset + len) 落到哪些词上
            let mut first = None;
            let mut last = None;
            for (word_index, start, end) in &spans {
                if *end > offset && *start < offset + needle_chars.len() {
                    first.get_or_insert(*word_index);
                    last = Some(*word_index);
                }
            }
            if let (Some(start), Some(end)) = (first, last) {
                hits.push(Hit {
                    page: page_index,
                    start,
                    end,
                });
            }
            offset += needle_chars.len().max(1);
        } else {
            offset += 1;
        }
    }
}

/// 跑一次 `pdftotext`，把整本的文字层拿回来。
///
/// 失败时给的是给人看的中文/英文句子：缺工具、加密、损坏分别说清楚，
/// 界面上不用再猜。
pub fn extract(path: &Path) -> Result<Vec<PageText>, String> {
    let output = std::process::Command::new("pdftotext")
        .args(["-bbox-layout", "-enc", "UTF-8", "-q"])
        .arg(path)
        .arg("-")
        .output()
        .map_err(|error| {
            format!(
                "{}{error}",
                crate::i18n::t(
                    "无法启动 pdftotext（poppler-utils 没装）：",
                    "Couldn't start pdftotext (poppler-utils is missing): "
                )
            )
        })?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let pages = parse_bbox_layout(&stdout);
    if !pages.is_empty() {
        return Ok(pages);
    }

    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr.trim();
    Err(crate::i18n::t_fmt(
        "PDF 文字层读取失败：{}",
        "Couldn't read the PDF text layer: {}",
        &[if detail.is_empty() {
            crate::i18n::t(
                "这份 PDF 没有文字层（可能是扫描件）",
                "this PDF has no text layer (it may be a scan)",
            )
            .to_string()
        } else {
            detail.to_string()
        }],
    ))
}

/// 解析 `pdftotext -bbox-layout` 的 XHTML。
///
/// 只用最朴素的标签扫描：poppler 的输出结构固定（`page > block > flow > line > word`），
/// 引号也只有双引号。为了这点结构去引一个 XML 库，值不上。
pub fn parse_bbox_layout(xml: &str) -> Vec<PageText> {
    let mut pages: Vec<PageText> = Vec::new();
    let mut line: u16 = 0;
    let mut cursor = 0usize;

    while let Some(open) = xml[cursor..].find('<') {
        let start = cursor + open;
        let Some(close) = xml[start..].find('>').map(|offset| start + offset) else {
            break;
        };
        let tag = &xml[start + 1..close];
        cursor = close + 1;

        if let Some(rest) = tag.strip_prefix("page") {
            if !rest.is_empty() && !rest.starts_with(|c: char| c.is_whitespace() || c == '/') {
                continue;
            }
            pages.push(PageText {
                width: attr_f32(rest, "width").unwrap_or(0.0),
                height: attr_f32(rest, "height").unwrap_or(0.0),
                words: Vec::new(),
            });
            line = 0;
            continue;
        }

        if tag.starts_with("line") {
            line = line.saturating_add(1);
            continue;
        }

        let Some(rest) = tag.strip_prefix("word") else {
            continue;
        };
        if !rest.is_empty() && !rest.starts_with(|c: char| c.is_whitespace() || c == '/') {
            continue;
        }

        // 词的正文在 `>` 和 `</word>` 之间
        let Some(text_end) = xml[cursor..].find("</word>").map(|offset| cursor + offset) else {
            break;
        };
        let text = decode_entities(xml[cursor..text_end].trim());
        cursor = text_end + "</word>".len();

        let Some(page) = pages.last_mut() else {
            continue;
        };
        let width = page.width.max(1.0);
        let height = page.height.max(1.0);
        page.words.push(Word {
            text,
            x0: attr_f32(rest, "xMin").unwrap_or(0.0) / width,
            y0: attr_f32(rest, "yMin").unwrap_or(0.0) / height,
            x1: attr_f32(rest, "xMax").unwrap_or(0.0) / width,
            y1: attr_f32(rest, "yMax").unwrap_or(0.0) / height,
            line,
        });
    }

    pages
}

fn attr_f32(tag: &str, name: &str) -> Option<f32> {
    let key = format!("{name}=\"");
    let start = tag.find(&key)? + key.len();
    let rest = &tag[start..];
    let end = rest.find('"')?;
    rest[..end].trim().parse().ok()
}

/// XML 实体还原：`&amp;` 之类，外加数字实体。
fn decode_entities(text: &str) -> String {
    if !text.contains('&') {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(position) = rest.find('&') {
        out.push_str(&rest[..position]);
        let tail = &rest[position..];
        let Some(end) = tail.find(';').filter(|end| *end <= 10) else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        let entity = &tail[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            other => other
                .strip_prefix('#')
                .and_then(|number| {
                    if let Some(hex) = number
                        .strip_prefix('x')
                        .or_else(|| number.strip_prefix('X'))
                    {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        number.parse::<u32>().ok()
                    }
                })
                .and_then(char::from_u32),
        };
        match decoded {
            Some(character) => out.push(character),
            None => out.push_str(&tail[..=end]),
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<body>
<doc>
<page width="600.000000" height="800.000000">
<block xMin="1" yMin="1" xMax="9" yMax="9">
<flow xMin="1" yMin="1" xMax="9" yMax="9">
<line xMin="60" yMin="80" xMax="240" yMax="100">
<word xMin="60.000000" yMin="80.000000" xMax="120.000000" yMax="100.000000">Hello</word>
<word xMin="126.000000" yMin="80.000000" xMax="200.000000" yMax="100.000000">world</word>
<word xMin="206.000000" yMin="80.000000" xMax="240.000000" yMax="100.000000">&amp;Rust</word>
</line>
<line xMin="60" yMin="120" xMax="280" yMax="140">
<word xMin="60.000000" yMin="120.000000" xMax="140.000000" yMax="140.000000">Second</word>
<word xMin="146.000000" yMin="120.000000" xMax="280.000000" yMax="140.000000">line</word>
</line>
</flow>
</block>
</page>
<page width="600.000000" height="800.000000">
<line xMin="0" yMin="0" xMax="600" yMax="20">
<word xMin="0.000000" yMin="0.000000" xMax="300.000000" yMax="20.000000">你好</word>
<word xMin="300.000000" yMin="0.000000" xMax="420.000000" yMax="20.000000">世界</word>
</line>
</page>
</doc>
</body>
</html>
"#;

    fn sample() -> Vec<PageText> {
        parse_bbox_layout(SAMPLE)
    }

    #[test]
    fn parses_pages_lines_and_words() {
        let pages = sample();
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].width, 600.0);
        assert_eq!(pages[0].words.len(), 5);
        assert_eq!(pages[0].words[0].text, "Hello");
        assert_eq!(pages[0].words[2].text, "&Rust", "XML 实体要还原");
        assert_eq!(pages[0].words[0].line, 1);
        assert_eq!(pages[0].words[3].line, 2);
        assert_eq!(pages[1].words[0].text, "你好");
    }

    #[test]
    fn boxes_are_normalized_to_the_page() {
        let pages = sample();
        let word = &pages[0].words[0];
        assert!((word.x0 - 0.1).abs() < 1e-5);
        assert!((word.y0 - 0.1).abs() < 1e-5);
        assert!((word.x1 - 0.2).abs() < 1e-5);
        assert!((word.y1 - 0.125).abs() < 1e-5);
    }

    #[test]
    fn hitting_a_point_prefers_the_word_under_it() {
        let pages = sample();
        let index = pages[0].word_at((0.13, 0.11)).expect("落在 Hello 上");
        assert_eq!(index, 0);
    }

    #[test]
    fn blank_space_falls_back_to_the_same_line() {
        let pages = sample();
        // 行尾空白：y 在第一行、x 超出最后一个词
        let index = pages[0].word_at((0.98, 0.11)).expect("行尾也要有词");
        assert_eq!(index, 2, "同一行里取横向最近的词");
    }

    #[test]
    fn selection_joins_with_spaces_and_newlines() {
        let pages = sample();
        assert_eq!(pages[0].text_between(0, 2), "Hello world &Rust");
        assert_eq!(
            pages[0].text_between(0, 3),
            "Hello world &Rust\nSecond",
            "换行处补 \\n"
        );
        assert_eq!(
            pages[0].text_between(3, 0),
            "Hello world &Rust\nSecond",
            "反着拉也要按阅读顺序给"
        );
    }

    #[test]
    fn cjk_words_are_not_glued_with_spaces() {
        let pages = sample();
        assert_eq!(pages[1].text_between(0, 1), "你好世界");
    }

    #[test]
    fn selection_bounds_cover_every_selected_word() {
        let pages = sample();
        let (x0, y0, x1, y1) = pages[0].bounds_between(0, 3).unwrap();
        assert!((x0 - 0.1).abs() < 1e-5);
        assert!((y0 - 0.1).abs() < 1e-5);
        assert!(
            (x1 - 240.0 / 600.0).abs() < 1e-5,
            "选区里最右的词 xMax 是 240"
        );
        assert!((y1 - 0.175).abs() < 1e-5);
    }

    #[test]
    fn search_finds_words_and_phrases() {
        let pages = sample();
        let hits = find_hits(&pages, "world");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].page, 0);
        assert_eq!((hits[0].start, hits[0].end), (1, 1));

        let phrase = find_hits(&pages, "hello world");
        assert_eq!(phrase.len(), 1);
        assert_eq!((phrase[0].start, phrase[0].end), (0, 1));
    }

    #[test]
    fn search_is_case_insensitive_and_crosses_pages() {
        let pages = sample();
        let hits = find_hits(&pages, "SECOND");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].start, 3);

        let cjk = find_hits(&pages, "世界");
        assert_eq!(cjk.len(), 1);
        assert_eq!(cjk[0].page, 1);
    }

    #[test]
    fn search_ignores_blank_queries() {
        let pages = sample();
        assert!(find_hits(&pages, "   ").is_empty());
    }

    #[test]
    fn empty_document_parses_to_no_pages() {
        assert!(parse_bbox_layout("").is_empty());
        assert!(parse_bbox_layout("<html><body></body></html>").is_empty());
    }

    #[test]
    fn a_scanned_page_has_no_words_but_still_exists() {
        let pages =
            parse_bbox_layout(r#"<doc><page width="600.000000" height="800.000000"></page></doc>"#);
        assert_eq!(pages.len(), 1);
        assert!(pages[0].is_empty());
    }
}
