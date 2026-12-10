//! 预览：看图、看文本、看 PDF 首页。
//!
//! 图片交给 iced 的 `image::viewer`（滚轮缩放、拖动平移）；纯文本用可滚动的
//! 只读文本；PDF 先用系统自带能力渲染成 PNG（Windows 用 WinRT
//! `Windows.Data.Pdf`，类 Unix 用 poppler 的 `pdftoppm`），再按图片查看。
//! 渲染失败不做假图，直接把真实错误写出来。

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use aqua_theme::TextStyle;
use aqua_ui::glyph::{self, Sym};
use aqua_ui::{IntoElement, label};
use iced::widget::canvas::{self, Canvas, Frame, Geometry};
use iced::widget::text_editor::{self, Binding, KeyPress};
use iced::widget::{
    column, container, image as picture, mouse_area, row, scrollable, stack, text_input,
};
use iced::{Alignment, Color, Element, Length, Padding, Point, Size};
use serde::{Deserialize, Serialize};

use crate::app::{App, Message};
use crate::apps::screenshot::{self, Drag, Mark, Tool};
use crate::config;
use crate::pdf_text::{self, Hit, PageText};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Empty,
    Image,
    Text,
    Pdf,
}

pub struct Model {
    pub path: Option<PathBuf>,
    pub handle: Option<picture::Handle>,
    pub text: Option<String>,
    pub editor: Option<text_editor::Content>,
    /// 纯文本探测到的编码（`UTF-8` / `UTF-16 LE` / `GB18030`…），显示在工具栏。
    pub encoding: Option<&'static str>,
    pub kind: Kind,
    pub error: Option<String>,
    /// 已经渲染出来的 PDF 缓存页
    pub rendered: Option<PathBuf>,
    /// PDF 的全部页（Linux 上 pdftoppm 一次渲染完；Windows 只有首页）
    pub pages: Vec<PathBuf>,
    /// 当前页（0 起）
    pub page: usize,
    /// 这本书里用户加过书签的页（0 起，升序）。
    pub bookmarks: Vec<usize>,
    /// App 打开的窗口走后台渲染；单测默认同步，免得依赖线程时序。
    pub background: bool,
    /// PDF 正在后台渲染（视图显示「正在渲染…」，不显示「没有打开的文件」）。
    pub loading: bool,
    /// 本次加载领的号。换文件后旧任务才回来时，号对不上就丢掉。
    token: u64,
    /// 同一目录里的其他图片（按名称排序），用于上一张 / 下一张。
    pub siblings: Vec<PathBuf>,
    /// 当前图片 / PDF 页的像素尺寸（标注归一化坐标用）。
    pub width: u32,
    pub height: u32,
    /// 旋转 / 裁剪后的临时图（PNG，在预览缓存目录里）。
    ///
    /// 旋转和裁剪都不改原文件：编辑结果先落成缓存图，用户要保留时再「导出」。
    pub edited: Option<PathBuf>,
    /// 已经顺时针转过的角度（0/90/180/270），只用于工具栏提示。
    pub rotation: u16,
    /// 裁剪模式：下一次拖动不画标注，而是裁出选中区域。
    pub crop: bool,
    /// PDF 左侧缩略图条是否展开。
    pub thumbs: bool,
    /// 标注模式：隐藏缩放查看器，换成「图片 + 画布」，拖动即可画框 / 打码。
    pub annotate: bool,
    pub tool: Tool,
    pub marks: Vec<Mark>,
    pub drag: Option<Drag>,
    /// 指针在画布里的归一化位置（按下时用它当起点）。
    pub hover: Option<(f32, f32)>,
    /// 标注栏上的一行提示（已画框 / 已存储 / 撤销）。
    pub annot_status: Option<String>,
    /// 画布实际尺寸，由标注画布每帧写回。
    canvas: Cell<(f32, f32)>,
    /// PDF 文字层：每页的词框。空 = 还没抽（或没有文字层）。
    pub text_pages: Vec<PageText>,
    /// 文字层的状态，决定工具栏提示什么。
    pub text_state: TextState,
    /// 文字选择模式：PDF 专用，开着时底图不再缩放，改用可拖选的叠加层。
    pub text_mode: bool,
    /// 当前页的选区（词下标，`anchor` 是按下那端）。
    pub selection: Option<(usize, usize)>,
    /// 查找框里的词（对整本 PDF 生效）。
    pub search: String,
    /// 整本的命中，按页序。
    pub hits: Vec<Hit>,
    /// 当前命中在 `hits` 里的下标。
    pub hit_index: usize,
    /// 旋转 / 裁剪 / 标注之后没导出就关窗会丢内容：`true` 时标题带圆点，
    /// 关窗要先问「导出 / 丢弃 / 取消」。
    pub dirty: bool,
    /// 文字层正在后台抽取（和渲染各用各的线程）。
    text_loading: bool,
}

/// PDF 文字层的状态。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TextState {
    /// 还没人问过：用户第一次点「文字」才去抽，没打开就不付这份时间。
    #[default]
    Idle,
    Loading,
    Ready,
    /// 抽不出来（缺 `pdftotext`、加密、扫描件…），里面是给人看的原因。
    Unavailable(String),
}

#[derive(Debug, Clone)]
pub enum Msg {
    Reload,
    PrevPage,
    NextPage,
    ToggleBookmark,
    JumpBookmark(usize),
    /// 同目录图片上一张 / 下一张
    Step(isize),
    /// 图片 / PDF 页：进入或退出标注模式
    ToggleAnnotate,
    AnnotTool(Tool),
    AnnotUndo,
    AnnotClear,
    AnnotSave,
    /// 顺时针 / 逆时针转 90°（只改预览，不改原文件）
    Rotate(bool),
    /// 进入 / 退出裁剪模式
    ToggleCrop,
    /// 把当前图（含标注）导出成 PNG / JPEG
    Export(bool),
    /// 展开 / 收起 PDF 缩略图条
    ToggleThumbs,
    /// 跳到某一页
    JumpPage(usize),
    /// 指针在标注画布里移动（局部坐标）
    Hover(f32, f32),
    /// 文本编辑器发了动作（鼠标选择/移动光标）；内容只读，这里只需要重建视图。
    TextAction,
    /// 复制选中的文字（工具栏按钮，键盘 ⌘C 由编辑器自己处理）
    CopySelection,
    /// 鼠标按下（坐标可能还没到，用 hover 兜底）
    Begin,
    DragStart(f32, f32),
    DragMove(f32, f32),
    DragMoveLocal(f32, f32),
    DragEnd,
    /// 进入 / 退出 PDF 文字选择模式
    ToggleText,
    /// 文字层上按下（归一化坐标）
    TextPress(f32, f32),
    /// 拖选（归一化坐标）
    TextDrag(f32, f32),
    /// 松手，选区定稿
    TextRelease,
    /// 查找框改词
    SearchChanged(String),
    /// 下一处 / 上一处命中
    FindNext,
    FindPrev,
    /// 全选当前页的文字
    SelectAllText,
}

impl Model {
    pub fn empty() -> Self {
        Self {
            path: None,
            handle: None,
            text: None,
            editor: None,
            encoding: None,
            kind: Kind::Empty,
            error: None,
            rendered: None,
            pages: Vec::new(),
            page: 0,
            bookmarks: Vec::new(),
            background: false,
            loading: false,
            token: 0,
            siblings: Vec::new(),
            width: 0,
            height: 0,
            edited: None,
            rotation: 0,
            crop: false,
            thumbs: true,            annotate: false,
            tool: Tool::Rect,
            marks: Vec::new(),
            drag: None,
            hover: None,
            annot_status: None,
            canvas: Cell::new((720.0, 480.0)),
            text_pages: Vec::new(),
            text_state: TextState::Idle,
            text_mode: false,
            selection: None,
            search: String::new(),
            hits: Vec::new(),
            hit_index: 0,
            dirty: false,
            text_loading: false,
        }
    }

    /// 打开一个文件。窗口由 `App::open_preview` 创建：它会先把
    /// [`background`](Self::background) 置真，PDF 才不会卡住主线程。
    pub fn load(&mut self, path: PathBuf) {
        self.path = Some(path.clone());
        self.handle = None;
        self.text = None;
        self.editor = None;
        self.encoding = None;
        self.rendered = None;
        self.pages.clear();
        self.page = 0;
        self.bookmarks.clear();
        self.error = None;
        self.kind = Kind::Empty;
        self.loading = false;
        self.siblings.clear();
        self.width = 0;
        self.height = 0;
        self.edited = None;
        self.rotation = 0;
        self.crop = false;
        self.thumbs = true;
        self.annotate = false;
        self.marks.clear();
        self.dirty = false;
        self.drag = None;
        self.hover = None;
        self.annot_status = None;
        self.text_pages.clear();
        self.text_state = TextState::Idle;
        self.text_mode = false;
        self.selection = None;
        self.search.clear();
        self.hits.clear();
        self.hit_index = 0;
        self.text_loading = false;
        // 每次加载都换号：上一个文件的渲染任务回来时会被 apply_pdf 丢掉
        self.token = crate::jobs::next_token();

        if !path.is_file() {
            self.error = Some(crate::i18n::t_fmt(
                "「{}」不存在",
                "“{}” doesn't exist",
                &[path.display().to_string()],
            ));
            return;
        }

        let ext = path
            .extension()
            .map(|ext| ext.to_string_lossy().to_lowercase())
            .unwrap_or_default();

        if is_image(&path) {
            self.kind = Kind::Image;
            self.siblings = sibling_images(&path);
            self.measure(&path);
            self.handle = Some(picture::Handle::from_path(&path));
            return;
        }

        if ext == "pdf" {
            self.kind = Kind::Pdf;

            // 渲染一整本 PDF 要几秒（Windows 还要起 PowerShell），
            // 放主线程会把整个桌面冻住；窗口打开时走后台。
            if self.background
                && crate::jobs::spawn_pdf_render(self.token, path.clone(), render_pdf_pages)
            {
                self.loading = true;
                return;
            }

            self.apply_pdf(self.token, render_pdf_pages(&path));
            return;
        }

        if is_text(&path) {
            self.kind = Kind::Text;
            match read_text(&path) {
                Ok((text, encoding)) => {
                    self.encoding = Some(encoding);
                    self.editor = Some(text_editor::Content::with_text(&text));
                    self.text = Some(text);
                }
                Err(error) => self.error = Some(error),
            }
            return;
        }

        self.error = Some(crate::i18n::t_fmt(
            "「{}」暂不支持预览；支持图片、纯文本和 PDF。",
            "“{}” can't be previewed yet; images, plain text and PDF are supported.",
            &[path
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| path.display().to_string())],
        ));
    }

    pub fn title(&self) -> String {
        let name = self
            .path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| crate::i18n::t("预览", "Preview").to_string());
        if self.dirty {
            // macOS 在关闭按钮里点一个圆点；这里标题前也加一个，
            // 菜单栏、任务切换器和窗口标题三处都能看到「有没导出的改动」。
            format!("• {name}")
        } else {
            name
        }
    }

    /// 有没导出的旋转 / 裁剪 / 标注。
    pub fn has_unsaved_edits(&self) -> bool {
        self.dirty
    }

    pub fn reload(&mut self) {
        if let Some(path) = self.path.clone() {
            self.load(path);
        }
    }

    /// 后台渲染回来了。号不对（已经换文件、或又刷新过一次）就丢。
    pub fn apply_pdf(&mut self, token: u64, result: Result<Vec<PathBuf>, String>) -> bool {
        if token != self.token {
            return false;
        }

        self.loading = false;
        match result {
            Ok(pages) if !pages.is_empty() => {
                self.pages = pages;
                let bookmarks = self
                    .path
                    .clone()
                    .map(|path| load_bookmarks(&path))
                    .unwrap_or_default();
                self.bookmarks = bookmarks
                    .into_iter()
                    .filter(|page| *page < self.pages.len())
                    .collect();
                self.show_page(0);
            }
            Ok(_) => {
                self.error =
                    Some(crate::i18n::t("PDF 没有页面", "The PDF has no pages").to_string())
            }
            Err(error) => self.error = Some(error),
        }
        true
    }

    /// 这个号是不是我正在等的那次渲染
    pub fn wants(&self, token: u64) -> bool {
        self.loading && self.token == token
    }

    /// 这个号是不是我正在等的那次文字层抽取
    pub fn wants_text(&self, token: u64) -> bool {
        self.text_loading && self.token == token
    }

    /// 后台把文字层抽回来了。号不对（已经换文件）就丢。
    pub fn apply_pdf_text(&mut self, token: u64, result: Result<Vec<PageText>, String>) -> bool {
        if token != self.token {
            return false;
        }
        self.text_loading = false;
        match result {
            Ok(pages) => {
                self.text_pages = pages;
                self.text_state = if self.text_pages.iter().any(|page| !page.is_empty()) {
                    TextState::Ready
                } else {
                    // 页在、字没有：扫描件。别让用户对着页面拖半天才发现选不中。
                    TextState::Unavailable(
                        crate::i18n::t(
                            "这份 PDF 没有文字层（多半是扫描件）",
                            "This PDF has no text layer (it's probably a scan)",
                        )
                        .to_string(),
                    )
                };
                self.refresh_hits();
            }
            Err(error) => {
                self.text_pages.clear();
                self.text_state = TextState::Unavailable(error);
            }
        }
        true
    }

    /// 文字层可以选了
    pub fn has_text_layer(&self) -> bool {
        self.text_state == TextState::Ready
            && self
                .text_pages
                .get(self.page)
                .is_some_and(|page| !page.is_empty())
    }

    /// 当前页的文字层
    pub fn page_text(&self) -> Option<&PageText> {
        self.text_pages
            .get(self.page)
            .filter(|page| !page.is_empty())
    }

    /// 进 / 出文字选择模式。第一次进来才去抽文字层。
    pub fn toggle_text_mode(&mut self) {
        if self.kind != Kind::Pdf || self.loading {
            return;
        }
        self.text_mode = !self.text_mode;
        if self.text_mode {
            // 标注和文字选择抢同一个拖动：进文字模式就退出标注。
            self.annotate = false;
            self.drag = None;
            self.ensure_text_layer();
        } else {
            self.selection = None;
        }
    }

    /// 还没抽过就开始抽：窗口走后台，单测同步，免得依赖线程时序。
    fn ensure_text_layer(&mut self) {
        if !matches!(self.text_state, TextState::Idle) {
            return;
        }
        let Some(path) = self.path.clone() else {
            return;
        };
        self.text_state = TextState::Loading;
        self.text_loading = true;
        if self.background
            && crate::jobs::spawn_pdf_text(self.token, path.clone(), pdf_text::extract)
        {
            return;
        }
        let token = self.token;
        let result = pdf_text::extract(&path);
        self.apply_pdf_text(token, result);
    }

    /// 文字层上按下 / 拖动：`anchor` 只有第一次按下时定，后面只动另一端。
    pub fn select_at(&mut self, point: (f32, f32), dragging: bool) {
        let Some(page) = self.page_text() else {
            return;
        };
        let Some(word) = page.word_at(point) else {
            return;
        };
        self.selection = match self.selection {
            Some((anchor, _)) if dragging => Some((anchor, word)),
            _ => Some((word, word)),
        };
    }

    /// 全选当前页
    pub fn select_all_text(&mut self) {
        let Some(page) = self.page_text() else {
            return;
        };
        if page.words.is_empty() {
            return;
        }
        self.selection = Some((0, page.words.len() - 1));
    }

    /// 当前选中的文字（PDF 文字层优先，其次是只读文本编辑器）。
    pub fn selected_text(&self) -> Option<String> {
        if self.kind == Kind::Pdf {
            if let (Some((anchor, focus)), Some(page)) = (self.selection, self.page_text()) {
                let text = page.text_between(anchor, focus);
                if !text.trim().is_empty() {
                    return Some(text);
                }
            }
        }
        self.editor.as_ref()?.selection()
    }

    /// 查找框改词：整本重算命中，并跳到第一处。
    pub fn set_search(&mut self, query: String) {
        self.search = query;
        self.refresh_hits();
        self.jump_to_hit();
    }

    /// 重算命中（换词、换文件、文字层刚回来时都要做）
    pub fn refresh_hits(&mut self) {
        self.hits = pdf_text::find_hits(&self.text_pages, &self.search);
        self.hit_index = 0;
    }

    /// 下一处 / 上一处：跳页 + 选中命中的那几个词。
    pub fn find_next(&mut self, delta: isize) {
        if self.hits.is_empty() {
            return;
        }
        let count = self.hits.len() as isize;
        self.hit_index = (self.hit_index as isize + delta).rem_euclid(count) as usize;
        self.jump_to_hit();
    }

    fn jump_to_hit(&mut self) {
        let Some(hit) = self.hits.get(self.hit_index).copied() else {
            self.selection = None;
            return;
        };
        if hit.page != self.page {
            self.show_page(hit.page);
        }
        self.selection = Some((hit.start, hit.end));
        // 命中的页可能没有文字层（抽的时候少了页），别让选区指向空气
        if self.page_text().is_none() {
            self.selection = None;
        }
    }

    /// 当前命中是第几处（给工具栏显示）
    pub fn hit_label(&self) -> Option<(usize, usize)> {
        (!self.hits.is_empty()).then(|| (self.hit_index + 1, self.hits.len()))
    }

    /// 翻到第 `index` 页（越界就夹住）。
    pub fn show_page(&mut self, index: usize) {
        if self.pages.is_empty() {
            return;
        }
        let index = index.min(self.pages.len() - 1);
        self.page = index;
        let path = self.pages[index].clone();
        self.rendered = Some(path.clone());
        self.measure(&path);
        self.handle = Some(picture::Handle::from_path(path));
        // 标注是按页归一化的：换页就清掉，免得上页的框画到这页；
        // 选区同理（词下标是每页各自的）。
        self.marks.clear();
        self.drag = None;
        self.annot_status = None;
        self.selection = None;
        self.edited = None;
        self.rotation = 0;
        self.crop = false;
        // 上一页的旋转 / 标注已随换页丢弃，别把「未导出」带到这页
        self.dirty = false;
    }

    /// 上一页/下一页：只在 PDF 且不止一页时生效。
    pub fn turn_page(&mut self, delta: isize) {
        if self.kind != Kind::Pdf || self.pages.len() <= 1 {
            return;
        }
        let next = self.page as isize + delta;
        let next = next.clamp(0, self.pages.len() as isize - 1) as usize;
        if next != self.page {
            self.show_page(next);
        }
    }

    /// 当前图片在同目录图片列表里的下标（从 0 起）。
    pub fn sibling_index(&self) -> Option<usize> {
        let path = self.path.as_ref()?;
        self.siblings.iter().position(|image| image == path)
    }

    /// 同目录图片的上一张 / 下一张；到头返回 `None`。
    pub fn step(&mut self, delta: isize) -> Option<PathBuf> {
        if self.kind != Kind::Image || self.siblings.len() <= 1 {
            return None;
        }
        let index = self.sibling_index()?;
        let next = (index as isize + delta).clamp(0, self.siblings.len() as isize - 1) as usize;
        (next != index).then(|| self.siblings[next].clone())
    }

    fn hint(&self) -> &'static str {
        match self.kind {
            Kind::Image => crate::i18n::t("滚轮缩放，拖动平移", "Scroll to zoom, drag to pan"),
            Kind::Pdf => crate::i18n::t(
                "PDF，滚轮缩放，拖动平移",
                "PDF: scroll to zoom, drag to pan",
            ),
            Kind::Text => crate::i18n::t("只读文本，滚轮滚动", "Read-only text; scroll to read"),
            Kind::Empty => crate::i18n::t("没有打开的文件", "No file is open"),
        }
    }

    pub fn is_bookmarked(&self) -> bool {
        self.bookmarks.contains(&self.page)
    }

    /// 当前选中的文字（PDF 文字层 / 纯文本编辑器共用一个入口）。
    pub fn selection_text(&self) -> Option<String> {
        self.selected_text()
    }

    /// 给当前页加/去书签；只对 PDF 生效，结果按路径存到配置目录。
    pub fn toggle_bookmark(&mut self) {
        if self.kind != Kind::Pdf || self.pages.is_empty() {
            return;
        }
        toggle_page(&mut self.bookmarks, self.page);
        if let Some(path) = self.path.as_deref() {
            match save_bookmarks(path, &self.bookmarks) {
                Ok(()) => self.error = None,
                Err(error) => self.error = Some(error),
            }
        }
    }

    /// 跳到书签列表里的第 `index` 个书签。
    pub fn jump_bookmark(&mut self, index: usize) {
        if let Some(page) = self.bookmarks.get(index).copied() {
            self.show_page(page);
        }
    }

    /// 记下当前图片 / PDF 页的像素尺寸（只读文件头，不解码整张）。
    fn measure(&mut self, path: &Path) {
        if let Ok((width, height)) = image::image_dimensions(path) {
            self.width = width.max(1);
            self.height = height.max(1);
        }
    }

    /// 标注落在哪个文件上：图片是原文件（旋转/裁剪过就是缓存图），
    /// PDF 是当前渲染页。
    pub fn annotation_source(&self) -> Option<&Path> {
        match self.kind {
            Kind::Image => self.edited.as_deref().or(self.path.as_deref()),
            Kind::Pdf => self.pages.get(self.page).map(PathBuf::as_path),
            _ => None,
        }
    }

    /// 当前屏幕上的像素来源：编辑过的图优先，其次是原图 / PDF 页。
    fn display_source(&self) -> Option<PathBuf> {
        match self.kind {
            Kind::Image => self.edited.clone().or_else(|| self.path.clone()),
            Kind::Pdf => self.pages.get(self.page).cloned(),
            _ => None,
        }
    }

    /// 换上编辑后的缓存图：尺寸、句柄、标注一起重置。
    fn use_edited(&mut self, path: PathBuf) {
        if let Ok((width, height)) = image::image_dimensions(&path) {
            self.width = width.max(1);
            self.height = height.max(1);
        }
        self.handle = Some(picture::Handle::from_path(&path));
        self.edited = Some(path);
        // 旋转 / 裁剪过的缓存图还没落到用户能拿到的地方
        self.dirty = true;
        // 标注是按旧朝向/旧画幅归一化的，换了画幅必须清掉。
        self.marks.clear();
        self.drag = None;
    }

    /// 顺时针 / 逆时针转 90°。只改预览，原文件不动；要保留请「导出」。
    pub fn rotate(&mut self, clockwise: bool) -> Result<(), String> {
        if self.kind != Kind::Image {
            return Err(crate::i18n::t(
                "目前只支持旋转图片；PDF 页请先导出成图片。",
                "Only images can be rotated; export a PDF page first.",
            )
            .to_string());
        }
        let source = self
            .display_source()
            .ok_or_else(|| crate::i18n::t("没有可旋转的图片", "No image to rotate").to_string())?;
        let decoded = image::open(&source).map_err(|error| {
            format!(
                "{}{error}",
                crate::i18n::t("读不了这张图片：", "Couldn't read the image: ")
            )
        })?;
        let rotated = if clockwise {
            decoded.rotate90()
        } else {
            decoded.rotate270()
        };
        let temp = edit_cache_path(&source, if clockwise { "cw" } else { "ccw" });
        rotated
            .save_with_format(&temp, image::ImageFormat::Png)
            .map_err(|error| {
                format!(
                    "{}{error}",
                    crate::i18n::t("旋转结果写不进缓存：", "Couldn't write the rotated image: ")
                )
            })?;

        self.rotation = (self.rotation + if clockwise { 90 } else { 270 }) % 360;
        self.use_edited(temp);
        self.annot_status = Some(crate::i18n::t_fmt(
            "已旋转到 {}°（导出后才落盘）",
            "Rotated to {}° (export to keep it)",
            &[self.rotation.to_string()],
        ));
        Ok(())
    }

    /// 按归一化矩形裁剪当前图片。选区小于 4 个像素就当误触。
    pub fn crop_to(&mut self, start: (f32, f32), end: (f32, f32)) -> Result<(), String> {
        if self.kind != Kind::Image {
            return Err(crate::i18n::t("只有图片能裁剪", "Only images can be cropped").to_string());
        }
        let source = self
            .display_source()
            .ok_or_else(|| crate::i18n::t("没有可裁剪的图片", "No image to crop").to_string())?;
        let decoded = image::open(&source).map_err(|error| {
            format!(
                "{}{error}",
                crate::i18n::t("读不了这张图片：", "Couldn't read the image: ")
            )
        })?;

        let (x0, x1) = if start.0 <= end.0 {
            (start.0, end.0)
        } else {
            (end.0, start.0)
        };
        let (y0, y1) = if start.1 <= end.1 {
            (start.1, end.1)
        } else {
            (end.1, start.1)
        };
        let width = decoded.width().max(1);
        let height = decoded.height().max(1);
        let left = (x0.clamp(0.0, 1.0) * width as f32).round() as u32;
        let top = (y0.clamp(0.0, 1.0) * height as f32).round() as u32;
        let right = (x1.clamp(0.0, 1.0) * width as f32).round() as u32;
        let bottom = (y1.clamp(0.0, 1.0) * height as f32).round() as u32;
        let crop_width = right.saturating_sub(left);
        let crop_height = bottom.saturating_sub(top);
        if crop_width < 4 || crop_height < 4 {
            return Err(crate::i18n::t("裁剪区域太小", "The crop area is too small").to_string());
        }

        let cropped = decoded.crop_imm(left, top, crop_width, crop_height);
        let temp = edit_cache_path(&source, "crop");
        cropped
            .save_with_format(&temp, image::ImageFormat::Png)
            .map_err(|error| {
                format!(
                    "{}{error}",
                    crate::i18n::t("裁剪结果写不进缓存：", "Couldn't write the cropped image: ")
                )
            })?;
        self.use_edited(temp);
        self.crop = false;
        self.annot_status = Some(crate::i18n::t_fmt(
            "已裁剪为 {} × {}",
            "Cropped to {} × {}",
            &[crop_width.to_string(), crop_height.to_string()],
        ));
        Ok(())
    }

    /// 把当前图（含标注）导出到原文件旁边，返回写出的路径。
    pub fn export(&mut self, jpeg: bool) -> Result<PathBuf, String> {
        let source = self
            .display_source()
            .ok_or_else(|| crate::i18n::t("没有可导出的内容", "Nothing to export").to_string())?;
        let decoded = image::open(&source)
            .map_err(|error| {
                format!(
                    "{}{error}",
                    crate::i18n::t("读不了这张图片：", "Couldn't read the image: ")
                )
            })?
            .to_rgba8();
        let (width, height) = (decoded.width(), decoded.height());
        let rgba = if self.marks.is_empty() {
            decoded.into_raw()
        } else {
            screenshot::compose(decoded.as_raw(), width, height, &self.marks)
        };

        let stem = self
            .path
            .as_deref()
            .and_then(|path| path.file_stem())
            .map(|stem| stem.to_string_lossy().to_string())
            .unwrap_or_else(|| "preview".to_string());
        let extension = if jpeg { "jpg" } else { "png" };
        let output = self
            .path
            .as_deref()
            .and_then(|path| path.parent())
            .unwrap_or_else(|| Path::new("."))
            .join(format!("{stem}-edited.{extension}"));

        let result = if jpeg {
            // JPEG 不支持透明：先铺白底再编码，避免透明区域变成黑块。
            let mut rgb = image::RgbImage::new(width, height);
            for (x, y, pixel) in rgb.enumerate_pixels_mut() {
                let offset = ((y * width + x) * 4) as usize;
                let alpha = rgba[offset + 3] as f32 / 255.0;
                let blend =
                    |channel: u8| (channel as f32 * alpha + 255.0 * (1.0 - alpha)).round() as u8;
                *pixel = image::Rgb([
                    blend(rgba[offset]),
                    blend(rgba[offset + 1]),
                    blend(rgba[offset + 2]),
                ]);
            }
            image::save_buffer_with_format(
                &output,
                rgb.as_raw(),
                width,
                height,
                image::ColorType::Rgb8,
                image::ImageFormat::Jpeg,
            )
        } else {
            image::save_buffer_with_format(
                &output,
                &rgba,
                width,
                height,
                image::ColorType::Rgba8,
                image::ImageFormat::Png,
            )
        };

        result.map_err(|error| {
            format!(
                "{}{error}",
                crate::i18n::t("导出失败：", "Couldn't export: ")
            )
        })?;

        let name = output
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| output.display().to_string());
        self.annot_status = Some(crate::i18n::t_fmt("已导出：{}", "Exported: {}", &[name]));
        // 改动已经落到用户拿得到的文件上，不再是「未导出」
        self.dirty = false;
        Ok(output)
    }

    /// 图片和渲染好的 PDF 页都能画标注。
    pub fn can_annotate(&self) -> bool {
        self.handle.is_some() && self.annotation_source().is_some()
    }

    pub fn toggle_annotate(&mut self) {
        if !self.can_annotate() {
            return;
        }
        self.annotate = !self.annotate;
        if self.annotate {
            // 标注和文字选择抢同一个拖动：进标注就退出文字模式。
            self.text_mode = false;
            self.selection = None;
        }
        self.drag = None;
        self.annot_status = None;
    }

    pub fn set_tool(&mut self, tool: Tool) {
        self.tool = tool;
    }

    /// 画布局部坐标 → 图片归一化坐标。
    pub fn norm_from_local(&self, x: f32, y: f32) -> (f32, f32) {
        let (width, height) = self.canvas.get();
        screenshot::norm_point(
            screenshot::fit_rect(Size::new(width, height), self.width, self.height),
            Point::new(x, y),
        )
    }

    pub fn push_mark(&mut self, start: (f32, f32), end: (f32, f32), tool: Tool) {
        let Some(mark) = screenshot::mark_from_drag(tool, start, end, self.width, self.height)
        else {
            return;
        };
        self.marks.push(mark);
        self.dirty = true;
        self.annot_status = Some(match tool {
            Tool::Rect => crate::i18n::t("已画框", "Rectangle added").to_string(),
            Tool::Mosaic => crate::i18n::t("已打码", "Mosaic added").to_string(),
            Tool::Arrow => crate::i18n::t("已加箭头", "Arrow added").to_string(),
            Tool::Highlight => crate::i18n::t("已加高亮", "Highlight added").to_string(),
        });
    }

    pub fn undo_mark(&mut self) {
        if self.marks.pop().is_some() {
            self.annot_status =
                Some(crate::i18n::t("已撤销上一条标注", "Undid the last mark").to_string());
        }
    }

    pub fn clear_marks(&mut self) {
        if !self.marks.is_empty() {
            self.dirty = true;
        }
        self.marks.clear();
        self.drag = None;
        self.annot_status = Some(crate::i18n::t("已清空标注", "Cleared all marks").to_string());
    }

    /// 把标注真正像素化后存成 PNG：图片是 `<名字>-annotated.png`，
    /// PDF 页是 `<名字>-p<页码>-annotated.png`。
    pub fn save_annotated(&mut self) -> Result<(), String> {
        let source = self
            .annotation_source()
            .map(Path::to_path_buf)
            .ok_or_else(|| {
                crate::i18n::t("当前文件不能标注", "This file can't be annotated").to_string()
            })?;
        let decoded = image::open(&source)
            .map_err(|error| {
                format!(
                    "{}{error}",
                    crate::i18n::t("无法读取图片：", "Couldn't read the image: ")
                )
            })?
            .to_rgba8();
        let (width, height) = (decoded.width(), decoded.height());
        let rgba = screenshot::compose(decoded.as_raw(), width, height, &self.marks);
        // PDF 的像素源是渲染缓存页、编辑过的图片是预览缓存图，
        // 但文件名要按用户打开的原文件起，落在原文件旁边。
        let base = self.path.as_deref().unwrap_or(&source);
        let output = annotated_output_path(base, self.kind, self.page);

        image::save_buffer_with_format(
            &output,
            &rgba,
            width,
            height,
            image::ColorType::Rgba8,
            image::ImageFormat::Png,
        )
        .map_err(|error| {
            format!(
                "{}{error}",
                crate::i18n::t("标注没有保存：", "Couldn't save the annotation: ")
            )
        })?;

        let name = output
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| output.display().to_string());
        self.annot_status = Some(crate::i18n::t_fmt("已存储：{}", "Saved: {}", &[name]));
        self.dirty = false;
        Ok(())
    }
}

pub fn toolbar<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let info = match &model.path {
        Some(path) => {
            let size = std::fs::metadata(path)
                .map(|meta| config::fmt_size(meta.len()))
                .unwrap_or_default();
            if model.kind == Kind::Text {
                let encoding = model.encoding.unwrap_or("UTF-8");
                format!("{size} · {} · {encoding}", model.hint())
            } else if model.kind == Kind::Pdf && model.pages.len() > 1 {
                crate::i18n::t_fmt(
                    "{size} · 第 {}/{} 页 · {}",
                    "{size} · Page {}/{} · {}",
                    &[
                        (model.page + 1).to_string(),
                        model.pages.len().to_string(),
                        model.hint().to_string(),
                    ],
                )
                .replace("{size}", &size)
            } else {
                format!("{size} · {}", model.hint())
            }
        }
        None => model.hint().to_string(),
    };

    let nav: Element<'a, Message> = if model.kind == Kind::Text {
        mouse_area(
            container(label(
                crate::i18n::t("复制选中", "Copy Selection"),
                TextStyle::Footnote,
                aqua.palette.label,
            ))
            .padding(Padding {
                top: 3.0,
                right: 9.0,
                bottom: 3.0,
                left: 9.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
                border: aqua_ui::glass::rounded_corners(6.0, false),
                ..container::Style::default()
            }),
        )
        .on_press(Message::Preview(id, Msg::CopySelection))
        .interaction(iced::mouse::Interaction::Pointer)
        .el()
    } else if model.kind == Kind::Pdf && model.pages.len() > 1 {
        let prev = mouse_area(label("‹", TextStyle::Title3, aqua.palette.label))
            .on_press(Message::Preview(id, Msg::PrevPage))
            .interaction(iced::mouse::Interaction::Pointer);
        let next = mouse_area(label("›", TextStyle::Title3, aqua.palette.label))
            .on_press(Message::Preview(id, Msg::NextPage))
            .interaction(iced::mouse::Interaction::Pointer);
        let star = mouse_area(label(
            if model.is_bookmarked() { "★" } else { "☆" },
            TextStyle::Body,
            if model.is_bookmarked() {
                aqua.palette.accent
            } else {
                aqua.palette.label_secondary
            },
        ))
        .on_press(Message::Preview(id, Msg::ToggleBookmark))
        .interaction(iced::mouse::Interaction::Pointer);
        row![
            star.el(),
            prev.el(),
            label(
                format!("{} / {}", model.page + 1, model.pages.len()),
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            ),
            next.el(),
        ]
        .spacing(10.0)
        .align_y(Alignment::Center)
        .el()
    } else if model.kind == Kind::Pdf {
        let star = mouse_area(label(
            if model.is_bookmarked() { "★" } else { "☆" },
            TextStyle::Body,
            if model.is_bookmarked() {
                aqua.palette.accent
            } else {
                aqua.palette.label_secondary
            },
        ))
        .on_press(Message::Preview(id, Msg::ToggleBookmark))
        .interaction(iced::mouse::Interaction::Pointer);
        star.el()
    } else if model.kind == Kind::Image && model.siblings.len() > 1 {
        let prev = mouse_area(label("‹", TextStyle::Title3, aqua.palette.label))
            .on_press(Message::Preview(id, Msg::Step(-1)))
            .interaction(iced::mouse::Interaction::Pointer);
        let next = mouse_area(label("›", TextStyle::Title3, aqua.palette.label))
            .on_press(Message::Preview(id, Msg::Step(1)))
            .interaction(iced::mouse::Interaction::Pointer);
        let position = model.sibling_index().map(|index| index + 1).unwrap_or(0);
        row![
            prev.el(),
            label(
                format!("{} / {}", position, model.siblings.len()),
                TextStyle::Footnote,
                aqua.palette.label_secondary,
            ),
            next.el(),
        ]
        .spacing(10.0)
        .align_y(Alignment::Center)
        .el()
    } else {
        aqua_ui::gap(0.0, 0.0).el()
    };

    row![
        mouse_area(
            row![
                label(info, TextStyle::Footnote, aqua.palette.label_secondary),
                glyph::sym_sized(Sym::GRID, 12.0, 16.0, aqua.palette.label_secondary),
            ]
            .spacing(6.0)
            .align_y(Alignment::Center)
        )
        .on_press(Message::Preview(id, Msg::Reload))
        .el(),
        aqua_ui::gap(Length::Fill, Length::Shrink),
        edit_actions(app, model, id),
        annotate_toggle(app, model, id),
        text_toggle(app, model, id),
        nav,
    ]
    .spacing(10.0)
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .el()
}

/// 工具栏上的编辑动作：旋转、裁剪、导出、缩略图条。
///
/// 旋转和裁剪只改预览缓存，原文件不动；「导出」才把结果写到原文件旁边。
fn edit_actions<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    if !matches!(model.kind, Kind::Image | Kind::Pdf) {
        return aqua_ui::gap(0.0, 0.0).el();
    }

    let button = |text: &'a str, message: Msg, selected: bool| -> Element<'a, Message> {
        mouse_area(
            container(label(
                text,
                TextStyle::Footnote,
                if selected {
                    aqua.palette.label_on_accent
                } else {
                    aqua.palette.label
                },
            ))
            .padding(Padding {
                top: 3.0,
                right: 7.0,
                bottom: 3.0,
                left: 7.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(if selected {
                    aqua.palette.accent
                } else {
                    aqua.palette.fill_tertiary
                })),
                border: aqua_ui::glass::rounded_corners(6.0, false),
                ..container::Style::default()
            }),
        )
        .on_press(Message::Preview(id, message))
        .interaction(iced::mouse::Interaction::Pointer)
        .el()
    };

    let mut items: Vec<Element<'a, Message>> = Vec::new();
    if model.kind == Kind::Image {
        items.push(button("↺", Msg::Rotate(false), false));
        items.push(button("↻", Msg::Rotate(true), false));
        items.push(button(
            crate::i18n::t("裁剪", "Crop"),
            Msg::ToggleCrop,
            model.crop,
        ));
    }
    items.push(button(
        crate::i18n::t("导出 PNG", "Export PNG"),
        Msg::Export(false),
        false,
    ));
    items.push(button(
        crate::i18n::t("导出 JPEG", "Export JPEG"),
        Msg::Export(true),
        false,
    ));
    if model.kind == Kind::Pdf && model.pages.len() > 1 {
        items.push(button(
            crate::i18n::t("缩略图", "Thumbnails"),
            Msg::ToggleThumbs,
            model.thumbs,
        ));
    }

    row(items).spacing(5.0).align_y(Alignment::Center).el()
}

/// 工具栏上的「标注」开关：只有图片和渲染好的 PDF 页能点。
fn annotate_toggle<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    if !model.can_annotate() {
        return aqua_ui::gap(0.0, 0.0).el();
    }

    let aqua = app.aqua;
    let selected = model.annotate;
    mouse_area(
        container(label(
            crate::i18n::t("标注", "Annotate"),
            TextStyle::Footnote,
            if selected {
                aqua.palette.label_on_accent
            } else {
                aqua.palette.label
            },
        ))
        .padding(iced::Padding {
            top: 4.0,
            right: 9.0,
            bottom: 4.0,
            left: 9.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(if selected {
                aqua.palette.accent
            } else {
                aqua.palette.fill_tertiary
            })),
            border: aqua_ui::glass::rounded_corners(7.0, false),
            ..container::Style::default()
        }),
    )
    .on_press(Message::Preview(id, Msg::ToggleAnnotate))
    .interaction(iced::mouse::Interaction::Pointer)
    .el()
}

/// 工具栏上的「文字」开关：PDF 专用，进文字选择模式（可拖选、查找）。
fn text_toggle<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    if model.kind != Kind::Pdf || model.loading {
        return aqua_ui::gap(0.0, 0.0).el();
    }

    let aqua = app.aqua;
    let selected = model.text_mode;
    mouse_area(
        container(label(
            crate::i18n::t("文字", "Text"),
            TextStyle::Footnote,
            if selected {
                aqua.palette.label_on_accent
            } else {
                aqua.palette.label
            },
        ))
        .padding(Padding {
            top: 4.0,
            right: 9.0,
            bottom: 4.0,
            left: 9.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(if selected {
                aqua.palette.accent
            } else {
                aqua.palette.fill_tertiary
            })),
            border: aqua_ui::glass::rounded_corners(7.0, false),
            ..container::Style::default()
        }),
    )
    .on_press(Message::Preview(id, Msg::ToggleText))
    .interaction(iced::mouse::Interaction::Pointer)
    .el()
}

pub fn view<'a>(app: &App, model: &'a Model, _id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    // PDF 在后台渲染：先给个明确的「在干活」，别让用户以为文件是空的
    if model.loading {
        return container(
            column![
                glyph::sym_sized(Sym::GRID, 32.0, 44.0, aqua.palette.label_tertiary),
                aqua_ui::gap(0.0, 10.0),
                label(
                    crate::i18n::t("正在渲染 PDF…", "Rendering the PDF…"),
                    TextStyle::Body,
                    aqua.palette.label_secondary
                ),
                aqua_ui::gap(0.0, 6.0),
                label(
                    crate::i18n::t(
                        "先干别的，好了会自动出现",
                        "Carry on, it will appear when ready"
                    ),
                    TextStyle::Footnote,
                    aqua.palette.label_tertiary
                ),
            ]
            .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .el();
    }

    if let Some(error) = &model.error {
        return container(
            column![
                glyph::sym_sized(Sym::GRID, 32.0, 44.0, aqua.palette.label_tertiary),
                aqua_ui::gap(0.0, 10.0),
                label(
                    error.as_str(),
                    TextStyle::Body,
                    aqua.palette.label_secondary
                ),
                aqua_ui::gap(0.0, 6.0),
                label(
                    crate::i18n::t(
                        "按工具栏的刷新图标可重新读取",
                        "Click the refresh icon in the toolbar to try again",
                    ),
                    TextStyle::Footnote,
                    aqua.palette.label_tertiary
                ),
            ]
            .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .el();
    }

    if let Some(text) = &model.text {
        let aqua = app.aqua;
        let Some(content) = &model.editor else {
            return container(label(text.as_str(), TextStyle::Body, aqua.palette.label))
                .width(Length::Fill)
                .height(Length::Fill)
                .el();
        };

        let editor = text_editor::TextEditor::new(content)
            .on_action(move |_action| Message::Preview(_id, Msg::TextAction))
            // 只读：保留选择、复制、光标移动，拦掉一切会改内容的按键。
            .key_binding(move |press: KeyPress| {
                let binding = Binding::from_key_press(press)?;
                match binding {
                    Binding::Cut
                    | Binding::Paste
                    | Binding::Undo
                    | Binding::Redo
                    | Binding::Insert(_)
                    | Binding::Enter
                    | Binding::Backspace
                    | Binding::BackspaceWord
                    | Binding::BackspaceLine
                    | Binding::Delete
                    | Binding::DeleteWord
                    | Binding::DeleteLine => None,
                    other => Some(other),
                }
            })
            .padding(18)
            .size(13.0);

        return container(editor)
            .width(Length::Fill)
            .height(Length::Fill)
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.card_bg)),
                ..container::Style::default()
            })
            .el();
    }

    let Some(handle) = &model.handle else {
        return container(
            column![
                glyph::sym_sized(Sym::GRID, 32.0, 44.0, aqua.palette.label_tertiary),
                aqua_ui::gap(0.0, 10.0),
                label(
                    crate::i18n::t(
                        "从 Finder 选中文件按空格，或双击图片 / PDF",
                        "Select a file in Finder and press Space, or double-click an image / PDF",
                    ),
                    TextStyle::Body,
                    aqua.palette.label_secondary
                ),
            ]
            .align_x(Alignment::Center),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .el();
    };

    let viewer: Element<'a, Message> = if model.text_mode && model.kind == Kind::Pdf {
        text_view(app, model, _id)
    } else if model.annotate && model.can_annotate() {
        annotate_view(app, model, _id)
    } else {
        container(
            picture::viewer(handle.clone())
                .min_scale(0.1)
                .max_scale(16.0)
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.card_bg)),
            ..container::Style::default()
        })
        .el()
    };

    let mut body: Vec<Element<'a, Message>> = Vec::new();
    if model.text_mode && model.kind == Kind::Pdf {
        body.push(text_bar(app, model, _id));
    }
    if model.annotate {
        body.push(annotate_bar(app, model, _id));
    }
    if model.kind == Kind::Pdf && !model.bookmarks.is_empty() {
        body.push(bookmarks_bar(app, model, _id));
    }
    if model.kind == Kind::Pdf && model.thumbs && model.pages.len() > 1 {
        body.push(
            row![page_strip(app, model, _id), viewer]
                .width(Length::Fill)
                .height(Length::Fill)
                .el(),
        );
    } else {
        body.push(viewer);
    }

    column(body).width(Length::Fill).height(Length::Fill).el()
}

/// 标注模式：底图按 Contain 铺满，上面盖一层画布接拖动。
///
/// 底图与画布必须分两层：同一层里 iced 会先画 quad 再贴图片，
/// 标注会被图片盖住（截图工作台踩过，见 `screenshot.rs`）。
fn annotate_view<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let _ = app;
    let base: Element<'a, Message> = if let Some(handle) = &model.handle {
        picture::Image::new(handle.clone())
            .width(Length::Fill)
            .height(Length::Fill)
            .content_fit(iced::ContentFit::Contain)
            .el()
    } else {
        container(aqua_ui::gap(Length::Fill, Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .el()
    };

    mouse_area(stack![
        base,
        Canvas::new(Annotator { model, id })
            .width(Length::Fill)
            .height(Length::Fill)
    ])
    .on_press(Message::Preview(id, Msg::Begin))
    .on_move(move |point: Point| Message::Preview(id, Msg::Hover(point.x, point.y)))
    .on_release(Message::Preview(id, Msg::DragEnd))
    .interaction(iced::mouse::Interaction::Crosshair)
    .el()
}

/// 文字选择模式：底图按 Contain 铺满，上面盖一层只负责高亮和拖选的画布。
///
/// 和标注模式同一个结构（底图与画布必须分两层：同一层里 iced 会先画 quad
/// 再贴图片，高亮会被图片整个盖住，截图工作台踩过）。这里不接缩放：选区、
/// 查找命中的坐标都按「整页铺满窗口」算，和 macOS 预览里点「文字」后的手感
/// 一致；要看细节就退出文字模式用滚轮放大。
fn text_view<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let base: Element<'a, Message> = if let Some(handle) = &model.handle {
        picture::Image::new(handle.clone())
            .width(Length::Fill)
            .height(Length::Fill)
            .content_fit(iced::ContentFit::Contain)
            .el()
    } else {
        container(aqua_ui::gap(Length::Fill, Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .el()
    };

    stack![
        base,
        Canvas::new(TextLayer {
            model,
            id,
            accent: app.aqua.palette.accent,
        })
        .width(Length::Fill)
        .height(Length::Fill)
    ]
    .el()
}

/// 文字模式的一行工具：查找框、上一处/下一处、选中信息、复制、全选。
fn text_bar<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let action = |name: &'a str, msg: Msg| -> Element<'a, Message> {
        mouse_area(label(name, TextStyle::Footnote, aqua.palette.label))
            .on_press(Message::Preview(id, msg))
            .interaction(iced::mouse::Interaction::Pointer)
            .el()
    };

    // 状态一行：在读 / 读不出来 / 选中多少字。文字层没准备好时不做假按钮。
    let status: String = match &model.text_state {
        TextState::Idle | TextState::Loading => {
            crate::i18n::t("正在读取文字层…", "Reading the text layer…").to_string()
        }
        TextState::Unavailable(reason) => reason.clone(),
        TextState::Ready => match model.selected_text() {
            Some(text) => crate::i18n::t_fmt(
                "已选 {} 字",
                "{} characters selected",
                &[text.chars().count().to_string()],
            ),
            None => {
                let total: usize = model.text_pages.iter().map(|page| page.words.len()).sum();
                crate::i18n::t_fmt(
                    "拖动选择文字，⌘C 可复制（全书 {} 词）",
                    "Drag to select, ⌘C to copy ({} words in the book)",
                    &[total.to_string()],
                )
            }
        },
    };

    let found = match model.hit_label() {
        Some((current, total)) => {
            crate::i18n::t_fmt("{}/{}", "{}/{}", &[current.to_string(), total.to_string()])
        }
        None => String::new(),
    };

    let ready = model.has_text_layer();
    let nav: Element<'a, Message> = if ready && !model.hits.is_empty() {
        row![
            action("‹", Msg::FindPrev),
            label(found, TextStyle::Footnote, aqua.palette.label_secondary),
            action("›", Msg::FindNext),
        ]
        .spacing(6.0)
        .align_y(Alignment::Center)
        .el()
    } else {
        aqua_ui::gap(0.0, 0.0).el()
    };

    container(
        row![
            text_input(
                crate::i18n::t("在 PDF 中查找", "Find in PDF"),
                &model.search,
            )
            .on_input(move |query| Message::Preview(id, Msg::SearchChanged(query)))
            // 回车 = 下一处（macOS 查找栏的习惯）
            .on_submit(Message::Preview(id, Msg::FindNext))
            .padding(Padding {
                top: 4.0,
                right: 8.0,
                bottom: 4.0,
                left: 8.0,
            })
            .size(12.0)
            .width(Length::Fixed(150.0)),
            nav,
            if ready {
                action(
                    crate::i18n::t("复制选中", "Copy Selection"),
                    Msg::CopySelection,
                )
            } else {
                aqua_ui::gap(0.0, 0.0).el()
            },
            if ready {
                action(crate::i18n::t("全选", "Select All"), Msg::SelectAllText)
            } else {
                aqua_ui::gap(0.0, 0.0).el()
            },
            aqua_ui::gap(Length::Fill, Length::Shrink),
            label(status, TextStyle::Footnote, aqua.palette.label_secondary),
        ]
        .spacing(9.0)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fixed(34.0))
    .padding(Padding {
        top: 0.0,
        right: 12.0,
        bottom: 0.0,
        left: 12.0,
    })
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
        ..container::Style::default()
    })
    .el()
}

/// 文字层的画布：只画高亮（选区 / 查找命中），拖动换算成词下标。
struct TextLayer<'a> {
    model: &'a Model,
    id: u64,
    accent: Color,
}

impl canvas::Program<Message> for TextLayer<'_> {
    /// 是否正在拖选。按下置真、松手置假——选区本身在模型里，
    /// 这里只用来判断“指针移动要不要算拖”。
    type State = bool;

    fn update(
        &self,
        state: &mut Self::State,
        event: &iced::Event,
        bounds: iced::Rectangle,
        cursor: iced::mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        use iced::mouse::{Button, Event as Mouse};

        let point = cursor.position_in(bounds)?;
        let fit = screenshot::fit_rect(bounds.size(), self.model.width, self.model.height);
        let inside = fit.contains(point);
        let norm = screenshot::norm_point(fit, point);

        match event {
            iced::Event::Mouse(Mouse::ButtonPressed(Button::Left)) if inside => {
                *state = true;
                Some(
                    canvas::Action::publish(Message::Preview(
                        self.id,
                        Msg::TextPress(norm.0, norm.1),
                    ))
                    .and_capture(),
                )
            }
            iced::Event::Mouse(Mouse::CursorMoved { .. }) if *state => Some(
                canvas::Action::publish(Message::Preview(self.id, Msg::TextDrag(norm.0, norm.1)))
                    .and_capture(),
            ),
            iced::Event::Mouse(Mouse::ButtonReleased(Button::Left)) if *state => {
                *state = false;
                Some(
                    canvas::Action::publish(Message::Preview(self.id, Msg::TextRelease))
                        .and_capture(),
                )
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: iced::Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        self.model.canvas.set((bounds.width, bounds.height));

        let fit = screenshot::fit_rect(bounds.size(), self.model.width, self.model.height);
        let Some(page) = self.model.page_text() else {
            return vec![frame.into_geometry()];
        };

        // 查找命中：全部标黄，当前那处偏橙。
        for (index, hit) in self.model.hits.iter().enumerate() {
            if hit.page != self.model.page {
                continue;
            }
            let Some(area) = page.bounds_between(hit.start, hit.end) else {
                continue;
            };
            let color = if index == self.model.hit_index {
                Color::from_rgba(1.0, 0.52, 0.0, 0.55)
            } else {
                Color::from_rgba(1.0, 0.82, 0.0, 0.38)
            };
            fill_normalized(&mut frame, fit, area, color);
        }

        // 选区：逐词涂，跨行时天然分成几块（一大块会把行间空白也糊上）。
        if let Some((anchor, focus)) = self.model.selection {
            let (start, end) = if anchor <= focus {
                (anchor, focus)
            } else {
                (focus, anchor)
            };
            let selected = Color {
                a: 0.30,
                ..self.accent
            };
            for word in page.words.iter().skip(start).take(end - start + 1) {
                fill_normalized(
                    &mut frame,
                    fit,
                    (word.x0, word.y0, word.x1, word.y1),
                    selected,
                );
            }
        }

        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        bounds: iced::Rectangle,
        cursor: iced::mouse::Cursor,
    ) -> iced::mouse::Interaction {
        let Some(point) = cursor.position_in(bounds) else {
            return iced::mouse::Interaction::default();
        };
        let fit = screenshot::fit_rect(bounds.size(), self.model.width, self.model.height);
        if fit.contains(point) {
            iced::mouse::Interaction::Text
        } else {
            iced::mouse::Interaction::default()
        }
    }
}

/// 归一化矩形 → 画布矩形并填色。宽高至少半个像素：零宽的词框看不见。
fn fill_normalized(
    frame: &mut Frame,
    fit: iced::Rectangle,
    area: (f32, f32, f32, f32),
    color: Color,
) {
    let (x0, y0, x1, y1) = area;
    let left = fit.x + x0 * fit.width;
    let top = fit.y + y0 * fit.height;
    let width = ((x1 - x0) * fit.width).max(0.5);
    let height = ((y1 - y0) * fit.height).max(0.5);
    frame.fill_rectangle(Point::new(left, top), Size::new(width, height), color);
}

/// 标注工具条：矩形 / 马赛克 / 撤销 / 清空 / 存储 + 一行提示。
fn annotate_bar<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let tool_button = |name: &'a str, tool: Tool| -> Element<'a, Message> {
        let selected = model.tool == tool;
        mouse_area(
            container(label(
                name,
                TextStyle::Caption,
                if selected {
                    aqua.palette.label_on_accent
                } else {
                    aqua.palette.label
                },
            ))
            .padding(iced::Padding {
                top: 3.0,
                right: 8.0,
                bottom: 3.0,
                left: 8.0,
            })
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(if selected {
                    aqua.palette.accent
                } else {
                    aqua.palette.fill_tertiary
                })),
                border: aqua_ui::glass::rounded_corners(6.0, false),
                ..container::Style::default()
            }),
        )
        .on_press(Message::Preview(id, Msg::AnnotTool(tool)))
        .interaction(iced::mouse::Interaction::Pointer)
        .el()
    };

    let action = |name: &'a str, msg: Msg| -> Element<'a, Message> {
        mouse_area(label(name, TextStyle::Footnote, aqua.palette.label))
            .on_press(Message::Preview(id, msg))
            .interaction(iced::mouse::Interaction::Pointer)
            .el()
    };

    let status = if model.crop {
        crate::i18n::t(
            "裁剪：拖出要保留的区域，松手完成",
            "Crop: drag the area to keep, release to apply",
        )
    } else {
        model.annot_status.as_deref().unwrap_or_else(|| {
            crate::i18n::t(
                "拖动鼠标框选；「马赛克」用于遮挡",
                "Drag to select; use Mosaic to redact",
            )
        })
    };

    container(
        row![
            tool_button(crate::i18n::t("矩形", "Rectangle"), Tool::Rect),
            tool_button(crate::i18n::t("马赛克", "Mosaic"), Tool::Mosaic),
            tool_button(crate::i18n::t("箭头", "Arrow"), Tool::Arrow),
            tool_button(crate::i18n::t("高亮", "Highlight"), Tool::Highlight),
            action(crate::i18n::t("撤销", "Undo"), Msg::AnnotUndo),
            action(crate::i18n::t("清空", "Clear"), Msg::AnnotClear),
            action(crate::i18n::t("存储", "Save"), Msg::AnnotSave),
            if model.crop {
                action(crate::i18n::t("取消裁剪", "Cancel Crop"), Msg::ToggleCrop)
            } else {
                aqua_ui::gap(0.0, 0.0).el()
            },
            aqua_ui::gap(Length::Fill, Length::Shrink),
            label(status, TextStyle::Footnote, aqua.palette.label_secondary),
        ]
        .spacing(8.0)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fixed(30.0))
    .padding(iced::Padding {
        top: 0.0,
        right: 12.0,
        bottom: 0.0,
        left: 12.0,
    })
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
        ..container::Style::default()
    })
    .el()
}

/// 标注画布：和截图工作台共用坐标 / 画法，只把消息换成预览的。
struct Annotator<'a> {
    model: &'a Model,
    id: u64,
}

impl<'a> canvas::Program<Message> for Annotator<'a> {
    type State = ();

    fn update(
        &self,
        _state: &mut Self::State,
        event: &iced::Event,
        bounds: iced::Rectangle,
        cursor: iced::mouse::Cursor,
    ) -> Option<canvas::Action<Message>> {
        if !self.model.annotate {
            return None;
        }
        let point = cursor.position_in(bounds)?;
        let fit = screenshot::fit_rect(bounds.size(), self.model.width, self.model.height);
        if !fit.contains(point) && self.model.drag.is_none() {
            return None;
        }
        let norm = screenshot::norm_point(fit, point);

        match event {
            iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)) => {
                Some(
                    canvas::Action::publish(Message::Preview(
                        self.id,
                        Msg::DragStart(norm.0, norm.1),
                    ))
                    .and_capture(),
                )
            }
            iced::Event::Mouse(iced::mouse::Event::CursorMoved { .. })
                if self.model.drag.is_some() =>
            {
                Some(
                    canvas::Action::publish(Message::Preview(
                        self.id,
                        Msg::DragMove(norm.0, norm.1),
                    ))
                    .and_capture(),
                )
            }
            iced::Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left))
                if self.model.drag.is_some() =>
            {
                Some(canvas::Action::publish(Message::Preview(self.id, Msg::DragEnd)).and_capture())
            }
            _ => None,
        }
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: iced::Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        self.model.canvas.set((bounds.width, bounds.height));

        if self.model.annotate {
            let fit = screenshot::fit_rect(bounds.size(), self.model.width, self.model.height);
            screenshot::paint_annotations(&mut frame, fit, &self.model.marks, self.model.drag);
        }

        vec![frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        _state: &Self::State,
        bounds: iced::Rectangle,
        cursor: iced::mouse::Cursor,
    ) -> iced::mouse::Interaction {
        if !self.model.annotate {
            return iced::mouse::Interaction::default();
        }
        let Some(point) = cursor.position_in(bounds) else {
            return iced::mouse::Interaction::default();
        };
        let fit = screenshot::fit_rect(bounds.size(), self.model.width, self.model.height);
        if fit.contains(point) {
            iced::mouse::Interaction::Crosshair
        } else {
            iced::mouse::Interaction::default()
        }
    }
}

/// PDF 左侧缩略图条：点某一页直接翻过去，当前页高亮。
///
/// 缩略图直接用已经渲染好的页 PNG，不额外再渲染一次；页数再多也只是
/// 一列可滚动的图片，内存由 iced 的图片句柄按需加载。
fn page_strip<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let mut items: Vec<Element<'a, Message>> = Vec::with_capacity(model.pages.len());

    for (index, page) in model.pages.iter().enumerate() {
        let selected = index == model.page;
        let thumb = picture::Image::new(picture::Handle::from_path(page))
            .width(Length::Fixed(64.0))
            .height(Length::Fixed(84.0))
            .content_fit(iced::ContentFit::Contain);

        items.push(
            mouse_area(
                container(
                    column![
                        thumb,
                        label(
                            format!("{}", index + 1),
                            TextStyle::Caption,
                            if selected {
                                aqua.palette.label_on_accent
                            } else {
                                aqua.palette.label_secondary
                            },
                        ),
                    ]
                    .spacing(2.0)
                    .align_x(Alignment::Center),
                )
                .padding(Padding {
                    top: 4.0,
                    right: 4.0,
                    bottom: 4.0,
                    left: 4.0,
                })
                .style(move |_theme| container::Style {
                    background: Some(aqua_ui::glass::solid(if selected {
                        aqua.palette.accent
                    } else {
                        Color::TRANSPARENT
                    })),
                    border: aqua_ui::glass::rounded_corners(6.0, false),
                    ..container::Style::default()
                }),
            )
            .on_press(Message::Preview(id, Msg::JumpPage(index)))
            .interaction(iced::mouse::Interaction::Pointer)
            .el(),
        );
    }

    container(
        scrollable(column(items).spacing(6.0).padding(Padding {
            top: 6.0,
            right: 6.0,
            bottom: 6.0,
            left: 6.0,
        }))
        .width(Length::Fixed(88.0))
        .height(Length::Fill),
    )
    .width(Length::Fixed(88.0))
    .height(Length::Fill)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
        ..container::Style::default()
    })
    .el()
}

/// PDF 书签条：每颗星是一个页码，点击直接跳过去。
fn bookmarks_bar<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let mut chips: Vec<Element<'a, Message>> = vec![
        label(
            crate::i18n::t("书签", "Bookmarks"),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        )
        .into(),
    ];
    for (index, page) in model.bookmarks.iter().enumerate() {
        let selected = *page == model.page;
        chips.push(
            mouse_area(
                container(label(
                    format!("{}", page + 1),
                    TextStyle::Caption,
                    if selected {
                        aqua.palette.label_on_accent
                    } else {
                        aqua.palette.label
                    },
                ))
                .padding(iced::Padding {
                    top: 2.0,
                    right: 7.0,
                    bottom: 2.0,
                    left: 7.0,
                })
                .style(move |_theme| container::Style {
                    background: Some(aqua_ui::glass::solid(if selected {
                        aqua.palette.accent
                    } else {
                        aqua.palette.fill_tertiary
                    })),
                    border: aqua_ui::glass::rounded_corners(6.0, false),
                    ..container::Style::default()
                }),
            )
            .on_press(Message::Preview(id, Msg::JumpBookmark(index)))
            .interaction(iced::mouse::Interaction::Pointer)
            .el(),
        );
    }

    container(row(chips).spacing(6.0).align_y(Alignment::Center))
        .width(Length::Fill)
        .padding(iced::Padding {
            top: 5.0,
            right: 12.0,
            bottom: 5.0,
            left: 12.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
            ..container::Style::default()
        })
        .el()
}

/// 预览窗口默认尺寸
pub fn default_size() -> (f32, f32) {
    (720.0, 560.0)
}

/// 标注导出的文件名：图片是 `<名字>-annotated.png`，
/// PDF 页是 `<名字>-p<页码>-annotated.png`，都落在原文件旁边。
fn annotated_output_path(path: &Path, kind: Kind, page: usize) -> PathBuf {
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| "image".to_string());
    let name = if kind == Kind::Pdf {
        format!("{stem}-p{}-annotated.png", page + 1)
    } else {
        format!("{stem}-annotated.png")
    };
    path.with_file_name(name)
}

/// 给 `pages` 加/去一页书签，保持升序且不重复。
fn toggle_page(pages: &mut Vec<usize>, page: usize) {
    if let Some(index) = pages.iter().position(|value| *value == page) {
        pages.remove(index);
    } else {
        pages.push(page);
        pages.sort_unstable();
        pages.dedup();
    }
}

/// 书签按文件路径存在一个 JSON 表里：键是绝对路径，值是 0 起的页码。
#[derive(Default, Serialize, Deserialize)]
struct BookmarkTable(BTreeMap<String, Vec<usize>>);

fn bookmarks_file() -> PathBuf {
    config::config_dir().join("Preview").join("bookmarks.json")
}

fn load_bookmarks(path: &Path) -> Vec<usize> {
    let Ok(text) = std::fs::read_to_string(bookmarks_file()) else {
        return Vec::new();
    };
    let table: BookmarkTable = serde_json::from_str(&text).unwrap_or_default();
    let mut pages = table
        .0
        .get(&path.to_string_lossy().to_string())
        .cloned()
        .unwrap_or_default();
    pages.sort_unstable();
    pages.dedup();
    pages
}

fn save_bookmarks(path: &Path, pages: &[usize]) -> Result<(), String> {
    let file = bookmarks_file();
    if let Some(parent) = file.parent() {
        config::ensure_dir(parent).map_err(|error| {
            format!(
                "{}{error}",
                crate::i18n::t(
                    "无法创建书签目录：",
                    "Couldn't create the bookmarks folder: "
                )
            )
        })?;
    }
    let mut table: BookmarkTable = std::fs::read_to_string(&file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    table
        .0
        .insert(path.to_string_lossy().to_string(), pages.to_vec());
    let text = serde_json::to_string_pretty(&table).map_err(|error| {
        format!(
            "{}{error}",
            crate::i18n::t("无法序列化书签：", "Couldn't serialise the bookmarks: ")
        )
    })?;
    std::fs::write(file, text).map_err(|error| {
        format!(
            "{}{error}",
            crate::i18n::t("书签没有保存：", "Couldn't save the bookmarks: ")
        )
    })
}

/// 旋转 / 裁剪的缓存图：按源文件和操作类型命名，放在预览缓存目录里。
/// 编辑不改原文件，导出时才写回用户目录。
fn edit_cache_path(source: &Path, tag: &str) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    source.hash(&mut hasher);
    std::fs::metadata(source)
        .map(|meta| meta.len())
        .unwrap_or_default()
        .hash(&mut hasher);
    let stem = source
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| "image".to_string());
    let safe: String = stem
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    let dir = config::config_dir().join("Preview").join("edit");
    let _ = config::ensure_dir(&dir);
    dir.join(format!("{safe}-{tag}-{:016x}.png", hasher.finish()))
}

/// 这个路径是不是能按图片预览
pub fn is_image(path: &Path) -> bool {
    matches!(
        path.extension()
            .map(|ext| ext.to_string_lossy().to_lowercase())
            .as_deref(),
        Some("png")
            | Some("jpg")
            | Some("jpeg")
            | Some("bmp")
            | Some("gif")
            | Some("webp")
            | Some("ico")
            | Some("tif")
            | Some("tiff")
    )
}

/// 同目录的图片，按文件名排序；上一张 / 下一张与胶片栏都读它。
fn sibling_images(path: &Path) -> Vec<PathBuf> {
    let Some(parent) = path.parent() else {
        return Vec::new();
    };
    let mut images: Vec<PathBuf> = std::fs::read_dir(parent)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && is_image(path))
        .collect();
    images.sort_by(|a, b| {
        a.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase()
            .cmp(
                &b.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_lowercase(),
            )
    });
    images
}

/// 纯文本（按扩展名判断，最终还会检查是否含 NUL）
pub fn is_text(path: &Path) -> bool {
    matches!(
        path.extension()
            .map(|ext| ext.to_string_lossy().to_lowercase())
            .as_deref(),
        Some("txt")
            | Some("md")
            | Some("log")
            | Some("csv")
            | Some("tsv")
            | Some("rs")
            | Some("toml")
            | Some("json")
            | Some("yaml")
            | Some("yml")
            | Some("conf")
            | Some("ini")
            | Some("html")
            | Some("htm")
            | Some("css")
            | Some("js")
            | Some("ts")
            | Some("sh")
            | Some("py")
            | Some("c")
            | Some("h")
            | Some("cpp")
            | Some("hpp")
    )
}

fn read_text(path: &Path) -> Result<(String, &'static str), String> {
    use std::io::Read;

    const LIMIT: u64 = 16 * 1024 * 1024;

    let file = std::fs::File::open(path).map_err(|error| {
        format!(
            "{}{error}",
            crate::i18n::t("读取失败：", "Couldn't read the file: ")
        )
    })?;
    let total = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            format!(
                "{}{error}",
                crate::i18n::t("读取失败：", "Couldn't read the file: ")
            )
        })?;
    let truncated = bytes.len() as u64 > LIMIT;
    if truncated {
        bytes.truncate(LIMIT as usize);
    }

    let (mut text, encoding) = decode_text(&bytes).ok_or_else(|| {
        crate::i18n::t(
            "这个文件看起来是二进制，不是纯文本。",
            "This file looks binary, not like plain text.",
        )
        .to_string()
    })?;

    if truncated {
        text.push_str(&crate::i18n::t_fmt(
            "\n\n…（文件较大，只显示前 16 MB，共 {}）",
            "\n\n… (the file is large; only the first 16 MB of {} are shown)",
            &[format_bytes(total)],
        ));
    }

    Ok((text, encoding))
}

/// 纯文本编码探测：BOM → UTF-8 → 无 BOM 的 UTF-16 → GB18030。
///
/// 中文用户手里的 `.txt` 很多是 GBK；以前一律 `from_utf8_lossy`，整篇都是
/// 替换字符。这里按“能无损解出来才算”的顺序试，解不出来再报二进制。
fn decode_text(bytes: &[u8]) -> Option<(String, &'static str)> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return std::str::from_utf8(rest)
            .ok()
            .map(|text| (text.to_string(), "UTF-8 BOM"));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let (text, _, errors) = encoding_rs::UTF_16LE.decode(rest);
        if !errors {
            return Some((text.into_owned(), "UTF-16 LE"));
        }
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let (text, _, errors) = encoding_rs::UTF_16BE.decode(rest);
        if !errors {
            return Some((text.into_owned(), "UTF-16 BE"));
        }
    }

    if !bytes.iter().take(8192).any(|byte| *byte == 0) {
        if let Ok(text) = std::str::from_utf8(bytes) {
            return Some((text.to_string(), "UTF-8"));
        }
        let (text, _, errors) = encoding_rs::GB18030.decode(bytes);
        if !errors {
            return Some((text.into_owned(), "GB18030"));
        }
        return None;
    }

    // 没有 BOM 的 UTF-16：ASCII 文本会在奇/偶位置留下一半的 0。
    let sample = &bytes[..bytes.len().min(8192)];
    let odd_zeros = sample
        .iter()
        .skip(1)
        .step_by(2)
        .filter(|b| **b == 0)
        .count();
    let even_zeros = sample.iter().step_by(2).filter(|b| **b == 0).count();
    let pairs = sample.len() / 2;
    if pairs == 0 {
        return None;
    }
    let (encoding, little) = if odd_zeros > pairs / 4 && even_zeros < pairs / 16 {
        (encoding_rs::UTF_16LE, true)
    } else if even_zeros > pairs / 4 && odd_zeros < pairs / 16 {
        (encoding_rs::UTF_16BE, false)
    } else {
        return None;
    };
    let (text, _, errors) = encoding.decode(bytes);
    if errors {
        return None;
    }
    Some((
        text.into_owned(),
        if little { "UTF-16 LE" } else { "UTF-16 BE" },
    ))
}

fn format_bytes(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= MB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    }
}

fn cache_path(path: &Path) -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    std::fs::metadata(path)
        .map(|meta| meta.len())
        .unwrap_or_default()
        .hash(&mut hasher);
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_else(|| "document".to_string());
    let safe: String = stem
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '_'
            }
        })
        .collect();
    config::config_dir()
        .join("Preview")
        .join("cache")
        .join(format!("{safe}-{:016x}.png", hasher.finish()))
}

#[cfg(windows)]
fn render_pdf_first_page(path: &Path) -> Result<PathBuf, String> {
    use std::process::Command;

    let output = cache_path(path);
    if let Some(parent) = output.parent() {
        config::ensure_dir(parent).map_err(|error| {
            format!(
                "{}{error}",
                crate::i18n::t("无法创建预览缓存：", "Couldn't create the preview cache: ")
            )
        })?;
    }
    // 同一路径、同一大小直接复用缓存，避免每次空格都重新起 PowerShell。
    if output.is_file() {
        return Ok(output);
    }

    let script = config::config_dir().join("Preview").join("render_pdf.ps1");
    if let Some(parent) = script.parent() {
        config::ensure_dir(parent).map_err(|error| {
            format!(
                "{}{error}",
                crate::i18n::t("无法创建预览目录：", "Couldn't create the preview folder: ")
            )
        })?;
    }
    std::fs::write(&script, PDF_RENDER_SCRIPT).map_err(|error| {
        format!(
            "{}{error}",
            crate::i18n::t(
                "无法写入 PDF 渲染脚本：",
                "Couldn't write the PDF render script: "
            )
        )
    })?;

    let result = Command::new("powershell.exe")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .arg(path)
        .arg(&output)
        .output()
        .map_err(|error| {
            format!(
                "{}{error}",
                crate::i18n::t(
                    "无法启动系统 PDF 渲染器：",
                    "Couldn't start the system PDF renderer: "
                )
            )
        })?;

    if output.is_file()
        && std::fs::metadata(&output)
            .map(|m| m.len() > 0)
            .unwrap_or(false)
    {
        return Ok(output);
    }

    let stderr = String::from_utf8_lossy(&result.stderr);
    let stdout = String::from_utf8_lossy(&result.stdout);
    let detail = if stderr.trim().is_empty() {
        stdout.trim()
    } else {
        stderr.trim()
    };
    Err(crate::i18n::t_fmt(
        "PDF 渲染失败。{}\n（Windows.Data.Pdf 只负责首页；加密或损坏的 PDF 会失败。）",
        "PDF rendering failed. {}\n(Windows.Data.Pdf only renders the first page; encrypted or corrupted PDFs will fail.)",
        &[if detail.is_empty() {
            crate::i18n::t(
                "系统渲染器没有返回图像",
                "The system renderer returned no image",
            )
            .to_string()
        } else {
            detail.to_string()
        }],
    ))
}

#[cfg(windows)]
fn render_pdf_pages(path: &Path) -> Result<Vec<PathBuf>, String> {
    render_pdf_first_page(path).map(|page| vec![page])
}

/// Linux：`pdftoppm` 一次把整本 PDF 渲染成 PNG 目录，翻页就是换一张图。
/// 缓存目录名带文件路径 + 大小哈希，同一份文件再次打开直接复用。
#[cfg(not(windows))]
fn render_pdf_pages(path: &Path) -> Result<Vec<PathBuf>, String> {
    use std::process::Command;

    let dir = cache_path(path).with_extension("pages");
    let collect = || -> Vec<PathBuf> {
        let mut pages: Vec<PathBuf> = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
            })
            .collect();
        pages.sort_by_key(|path| page_number(path));
        pages
    };

    let cached = collect();
    if !cached.is_empty() {
        return Ok(cached);
    }

    config::ensure_dir(&dir).map_err(|error| {
        format!(
            "{}{error}",
            crate::i18n::t("无法创建 PDF 缓存：", "Couldn't create the PDF cache: ")
        )
    })?;
    let prefix = dir.join("page");
    let result = Command::new("pdftoppm")
        .args(["-png", "-r", "120"])
        .arg(path)
        .arg(&prefix)
        .output()
        .map_err(|error| {
            format!(
                "{}{error}",
                crate::i18n::t(
                    "无法启动 pdftoppm（poppler-utils）：",
                    "Couldn't start pdftoppm (poppler-utils): "
                )
            )
        })?;

    let pages = collect();
    if !pages.is_empty() {
        return Ok(pages);
    }

    let stderr = String::from_utf8_lossy(&result.stderr);
    Err(crate::i18n::t_fmt(
        "PDF 渲染失败：{}",
        "PDF rendering failed: {}",
        &[if stderr.trim().is_empty() {
            crate::i18n::t("pdftoppm 没有返回图像", "pdftoppm returned no image").to_string()
        } else {
            stderr.trim().to_string()
        }],
    ))
}

/// `page-12.png` → 12，用来按自然顺序排页，而不是字典序 1,10,11,2…
#[cfg(not(windows))]
fn page_number(path: &Path) -> u32 {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .and_then(|stem| stem.rsplit(['-', '_']).next().map(str::to_owned))
        .and_then(|tail| tail.parse().ok())
        .unwrap_or(0)
}

#[cfg(windows)]
const PDF_RENDER_SCRIPT: &str = r#"param([string]$PdfPath, [string]$OutPath)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$methods = [System.WindowsRuntimeSystemExtensions].GetMethods()
$asTaskGeneric = ($methods | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]
$asTaskAction = ($methods | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncAction' })[0]
function Await($WinRtTask, $ResultType) {
  $asTask = $asTaskGeneric.MakeGenericMethod($ResultType)
  $netTask = $asTask.Invoke($null, @($WinRtTask))
  $netTask.Wait(-1) | Out-Null
  $netTask.Result
}
function AwaitAction($WinRtAction) {
  $netTask = $asTaskAction.Invoke($null, @($WinRtAction))
  $netTask.Wait(-1) | Out-Null
}
[Windows.Storage.StorageFile, Windows.Storage, ContentType = WindowsRuntime] | Out-Null
[Windows.Data.Pdf.PdfDocument, Windows.Data.Pdf, ContentType = WindowsRuntime] | Out-Null
[Windows.Storage.Streams.InMemoryRandomAccessStream, Windows.Storage.Streams, ContentType = WindowsRuntime] | Out-Null
$file = Await ([Windows.Storage.StorageFile]::GetFileFromPathAsync($PdfPath)) ([Windows.Storage.StorageFile])
$pdf = Await ([Windows.Data.Pdf.PdfDocument]::LoadFromFileAsync($file)) ([Windows.Data.Pdf.PdfDocument])
if ($pdf.PageCount -lt 1) { throw 'PDF 没有页面' }
$page = $pdf.GetPage(0)
$stream = [Windows.Storage.Streams.InMemoryRandomAccessStream]::new()
$opts = [Windows.Data.Pdf.PdfPageRenderOptions]::new()
$opts.DestinationWidth = 1400
AwaitAction ($page.RenderToStreamAsync($stream, $opts))
$stream.Seek(0)
$reader = [Windows.Storage.Streams.DataReader]::new($stream)
Await ($reader.LoadAsync([uint32]$stream.Size)) ([uint32]) | Out-Null
$bytes = New-Object byte[] $stream.Size
$reader.ReadBytes($bytes)
[System.IO.File]::WriteAllBytes($OutPath, $bytes)
$reader.Dispose(); $stream.Dispose(); $page.Dispose()
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_page_turn_clamps_at_both_ends() {
        let mut model = Model::empty();
        model.kind = Kind::Pdf;
        model.pages = vec![
            PathBuf::from("/tmp/page-1.png"),
            PathBuf::from("/tmp/page-2.png"),
            PathBuf::from("/tmp/page-3.png"),
        ];
        model.show_page(0);
        model.turn_page(-1);
        assert_eq!(model.page, 0, "第一页再往前还是第一页");
        model.turn_page(1);
        assert_eq!(model.page, 1);
        model.turn_page(99);
        assert_eq!(model.page, 2, "越界夹到最后一页");
        assert!(model.rendered.as_deref() == Some(Path::new("/tmp/page-3.png")));
    }

    #[test]
    fn bookmarks_toggle_and_stay_sorted() {
        let mut pages = Vec::new();
        toggle_page(&mut pages, 4);
        toggle_page(&mut pages, 1);
        toggle_page(&mut pages, 4);
        assert_eq!(pages, vec![1], "同一页再点一次就是取消");
        toggle_page(&mut pages, 2);
        assert_eq!(pages, vec![1, 2]);
    }

    /// 图片预览可以按同目录顺序上一张 / 下一张，到头不绕回。
    #[test]
    fn image_preview_steps_through_its_folder() {
        let dir = std::env::temp_dir().join("aqua-de-preview-siblings-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["a.png", "b.png", "c.txt", "d.jpg"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }

        let mut model = Model::empty();
        model.load(dir.join("b.png"));
        assert_eq!(model.kind, Kind::Image);
        assert_eq!(model.siblings.len(), 3, "txt 不参与上一张 / 下一张");
        assert_eq!(model.sibling_index(), Some(1));

        let next = model.step(1).expect("下一张");
        assert_eq!(next, dir.join("d.jpg"));

        model.load(dir.join("d.jpg"));
        assert_eq!(model.step(1), None, "最后一张再往后不绕回");
        let previous = model.step(-1).expect("上一张");
        assert_eq!(previous, dir.join("b.png"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 旋转只改预览缓存：像素真的转了，原文件一字节不动，导出才落盘。
    #[test]
    fn rotating_an_image_only_touches_the_cache() {
        let dir = std::env::temp_dir().join("aqua-de-preview-rotate");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tall.png");
        // 20×10：左边红、右边蓝，转 90° 后应该变成 10×20，且红在上。
        let mut image = image::RgbaImage::new(20, 10);
        for (x, _y, pixel) in image.enumerate_pixels_mut() {
            *pixel = if x < 10 {
                image::Rgba([255, 0, 0, 255])
            } else {
                image::Rgba([0, 0, 255, 255])
            };
        }
        image.save(&path).unwrap();
        let original = std::fs::read(&path).unwrap();

        let mut model = Model::empty();
        model.load(path.clone());
        assert_eq!((model.width, model.height), (20, 10));

        model.rotate(true).expect("顺时针旋转");
        assert_eq!((model.width, model.height), (10, 20), "宽高要交换");
        assert_eq!(model.rotation, 90);
        assert!(model.edited.is_some());
        assert_eq!(std::fs::read(&path).unwrap(), original, "原文件不能改");

        let edited = image::open(model.edited.as_ref().unwrap())
            .unwrap()
            .to_rgba8();
        assert_eq!(
            edited.get_pixel(5, 2).0[0],
            255,
            "上边应该是原来的左边（红）"
        );

        model.rotate(false).expect("逆时针转回去");
        assert_eq!((model.width, model.height), (20, 10));
        assert_eq!(model.rotation, 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 裁剪要按选区真的裁掉像素；太小/空的选区报错而不是留一张空图。
    #[test]
    fn cropping_uses_the_selected_region() {
        let dir = std::env::temp_dir().join("aqua-de-preview-crop");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("wide.png");
        image::RgbaImage::from_pixel(80, 40, image::Rgba([9, 9, 9, 255]))
            .save(&path)
            .unwrap();

        let mut model = Model::empty();
        model.load(path);
        model.crop_to((0.25, 0.25), (0.75, 0.75)).expect("裁剪");
        assert_eq!((model.width, model.height), (40, 20));
        assert!(!model.crop, "裁完就退出裁剪模式");

        assert!(
            model.crop_to((0.5, 0.5), (0.5, 0.5)).is_err(),
            "空选区要报错"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 导出把当前像素（含标注）写到原文件旁边，PNG / JPEG 都能出。
    #[test]
    fn exporting_writes_next_to_the_original() {
        let dir = std::env::temp_dir().join("aqua-de-preview-export");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shot.png");
        image::RgbaImage::from_pixel(24, 16, image::Rgba([30, 60, 90, 255]))
            .save(&path)
            .unwrap();

        let mut model = Model::empty();
        model.load(path);
        model.push_mark((0.1, 0.1), (0.9, 0.9), Tool::Rect);

        let png = model.export(false).expect("导出 PNG");
        assert_eq!(png.file_name().unwrap(), "shot-edited.png");
        assert!(png.exists());
        let saved = image::open(&png).unwrap().to_rgba8();
        assert_eq!(saved.dimensions(), (24, 16));

        let jpeg = model.export(true).expect("导出 JPEG");
        assert_eq!(jpeg.file_name().unwrap(), "shot-edited.jpg");
        assert!(jpeg.exists());
        assert_eq!(image::open(&jpeg).unwrap().to_rgb8().dimensions(), (24, 16));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 文本文件没有画布，旋转/裁剪必须明确报错而不是假装成功。
    #[test]
    fn text_cannot_be_rotated_or_cropped() {
        let mut model = Model::empty();
        model.kind = Kind::Text;
        assert!(model.rotate(true).is_err());
        assert!(model.crop_to((0.0, 0.0), (1.0, 1.0)).is_err());
    }

    /// 后台渲染的号对不上时必须原封不动：用户已经切到另一本书，
    /// 旧结果不能把新窗口填成旧内容。
    #[test]
    fn a_stale_pdf_render_is_dropped() {
        let mut model = Model::empty();
        model.kind = Kind::Pdf;
        model.loading = true;
        model.token = 7;

        assert!(model.wants(7));
        assert!(!model.apply_pdf(6, Ok(vec![PathBuf::from("old.png")])));
        assert!(model.loading, "旧结果不能结束新的加载态");
        assert!(model.pages.is_empty());

        assert!(model.apply_pdf(7, Ok(vec![PathBuf::from("new.png")])));
        assert!(!model.loading);
        assert_eq!(model.pages.len(), 1);
        assert!(!model.wants(7), "落地之后就不再等这个号了");
    }

    /// 渲染成功但没有页：给错误，不要显示一张空白页。
    #[test]
    fn a_pdf_without_pages_reports_an_error() {
        let mut model = Model::empty();
        model.kind = Kind::Pdf;
        model.loading = true;
        model.token = 3;

        assert!(model.apply_pdf(3, Ok(Vec::new())));
        assert!(!model.loading);
        assert!(model.error.is_some());
    }

    /// 矩形标注要真正写进导出的 PNG，文件名落在原图旁边。
    #[test]
    fn annotations_are_saved_next_to_the_image() {
        let dir = std::env::temp_dir().join("aqua-de-preview-annotate");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("photo.png");
        image::RgbaImage::from_pixel(40, 30, image::Rgba([10, 20, 30, 255]))
            .save(&path)
            .unwrap();

        let mut model = Model::empty();
        model.load(path.clone());
        assert_eq!(model.kind, Kind::Image);
        assert_eq!((model.width, model.height), (40, 30));
        assert!(model.can_annotate());
        model.toggle_annotate();
        assert!(model.annotate, "图片要能进标注模式");

        model.push_mark((0.1, 0.1), (0.9, 0.9), Tool::Rect);
        assert_eq!(model.marks.len(), 1);
        model.save_annotated().expect("标注要能存成 PNG");

        let output = dir.join("photo-annotated.png");
        assert!(output.exists(), "导出文件应在原图旁边");
        let saved = image::open(&output).unwrap().to_rgba8();
        assert_eq!(saved.dimensions(), (40, 30));
        let border = saved.get_pixel(20, 3);
        assert_eq!(border.0[0], 255, "红色边框要真的画进像素里");
        assert!(
            model
                .annot_status
                .as_deref()
                .is_some_and(|status| status.contains("photo-annotated.png"))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 小于 3 个原图像素的拖动是误触，不该留下看不见的标注。
    #[test]
    fn tiny_drags_do_not_create_marks() {
        let mut model = Model::empty();
        model.kind = Kind::Image;
        model.width = 100;
        model.height = 100;
        model.push_mark((0.5, 0.5), (0.5, 0.5), Tool::Rect);
        assert!(model.marks.is_empty());

        model.push_mark((0.1, 0.1), (0.9, 0.9), Tool::Mosaic);
        assert_eq!(model.marks.len(), 1);
        assert!(model.annot_status.is_some());
        model.undo_mark();
        assert!(model.marks.is_empty());
    }

    /// 文本预览没有画布，开关不能假装进入标注模式。
    #[test]
    fn only_images_and_pdf_pages_can_be_annotated() {
        let mut model = Model::empty();
        model.kind = Kind::Text;
        model.text = Some("hello".to_string());
        assert!(!model.can_annotate());
        model.toggle_annotate();
        assert!(!model.annotate);
    }

    /// 换 PDF 页要清掉上一页的标注，免得上页的框画到这页。
    #[test]
    fn turning_a_pdf_page_clears_marks() {
        let mut model = Model::empty();
        model.kind = Kind::Pdf;
        model.pages = vec![
            PathBuf::from("/tmp/page-1.png"),
            PathBuf::from("/tmp/page-2.png"),
        ];
        model.show_page(0);
        model.marks.push(Mark {
            tool: Tool::Rect,
            start: (0.1, 0.1),
            end: (0.5, 0.5),
        });

        model.show_page(1);
        assert!(model.marks.is_empty());
        assert!(model.annot_status.is_none());
    }

    /// 图片与 PDF 页的导出名要各自正确：PDF 按原书起名并带页码。
    #[test]
    fn annotation_output_names_follow_the_source_kind() {
        assert_eq!(
            annotated_output_path(Path::new("/photos/a.jpg"), Kind::Image, 0),
            PathBuf::from("/photos/a-annotated.png")
        );
        assert_eq!(
            annotated_output_path(Path::new("/books/manual.pdf"), Kind::Pdf, 2),
            PathBuf::from("/books/manual-p3-annotated.png")
        );
    }

    /// 后台线程把渲染结果连同号一起送回来。
    #[test]
    fn pdf_rendering_returns_through_the_job_queue() {
        fn fake_render(_: &Path) -> Result<Vec<PathBuf>, String> {
            Ok(vec![PathBuf::from("/tmp/page-1.png")])
        }

        let _guard = crate::jobs::TEST_LOCK.lock().unwrap();
        let token = crate::jobs::next_token();
        assert!(crate::jobs::spawn_pdf_render(
            token,
            PathBuf::from("/tmp/book.pdf"),
            fake_render
        ));

        let mut got = None;
        for _ in 0..300 {
            if let Some(crate::jobs::Job::PdfRendered {
                token: back,
                result,
            }) = crate::jobs::try_recv()
            {
                got = Some((back, result));
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        let (back, result) = got.expect("后台渲染 3 秒内应该回来");
        assert_eq!(back, token);
        assert_eq!(result.unwrap().len(), 1);
    }

    #[test]
    fn text_preview_reads_past_the_old_512kb_cut() {
        let dir = std::env::temp_dir().join("aqua-de-preview-long-text-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("long.txt");
        let text = "甲".repeat(400_000); // UTF-8 下 1.2 MB，超出旧的 512 KB 上限
        std::fs::write(&path, &text).unwrap();

        let (loaded, encoding) = read_text(&path).expect("纯文本");
        assert_eq!(encoding, "UTF-8");
        assert_eq!(loaded.chars().count(), text.chars().count(), "不能截断");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn text_preview_detects_utf16_without_a_bom() {
        // 纯中文的 UTF-16 没有 BOM 时和 GBK 无法可靠区分；带 ASCII 的
        // 文本会留下成对的 0 字节，这里验的就是这条现实路径。
        let text = "Weekly report 周五 12:00";
        let mut bytes = Vec::new();
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        let (decoded, encoding) = decode_text(&bytes).expect("无 BOM 的 UTF-16 LE");
        assert_eq!(encoding, "UTF-16 LE");
        assert_eq!(decoded, text);
    }

    #[test]
    fn text_preview_falls_back_to_gb18030() {
        let (bytes, _, _) = encoding_rs::GB18030.encode("中文 GBK 文本");
        let (decoded, encoding) = decode_text(&bytes).expect("GB18030");
        assert_eq!(encoding, "GB18030");
        assert_eq!(decoded, "中文 GBK 文本");
    }

    #[test]
    fn text_preview_rejects_binary() {
        assert!(decode_text(&[0x89, 0x50, 0x4E, 0x47, 0x00, 0x1A, 0x0A]).is_none());
    }

    // ── PDF 文字层 ───────────────────────────────────────────────────────────

    /// 造一页带两个词的文字层（归一化坐标），测试不依赖 poppler。
    fn page_with_words(words: &[(&str, u16)]) -> PageText {
        PageText {
            width: 600.0,
            height: 800.0,
            words: words
                .iter()
                .enumerate()
                .map(|(index, (text, line))| pdf_text::Word {
                    text: text.to_string(),
                    x0: 0.1 + index as f32 * 0.2,
                    y0: 0.1 + *line as f32 * 0.1,
                    x1: 0.25 + index as f32 * 0.2,
                    y1: 0.14 + *line as f32 * 0.1,
                    line: *line,
                })
                .collect(),
        }
    }

    fn pdf_model_with_text() -> Model {
        let mut model = Model::empty();
        model.kind = Kind::Pdf;
        model.pages = vec![
            PathBuf::from("/tmp/page-1.png"),
            PathBuf::from("/tmp/page-2.png"),
        ];
        model.text_pages = vec![
            page_with_words(&[("Hello", 1), ("world", 1)]),
            page_with_words(&[("Second", 1), ("page", 1)]),
        ];
        model.text_state = TextState::Ready;
        model.page = 0;
        model
    }

    #[test]
    fn text_mode_selects_words_and_copies_them() {
        let mut model = pdf_model_with_text();
        assert!(!model.text_mode);
        model.text_mode = true;
        assert!(model.has_text_layer());

        model.select_at((0.12, 0.11), false);
        assert_eq!(model.selection, Some((0, 0)), "点在 Hello 上");
        model.select_at((0.35, 0.11), true);
        assert_eq!(model.selection, Some((0, 1)), "拖到 world，锚点不动");
        assert_eq!(model.selected_text().as_deref(), Some("Hello world"));
        assert_eq!(model.selection_text().as_deref(), Some("Hello world"));
    }

    #[test]
    fn selection_does_not_survive_a_page_turn() {
        let mut model = pdf_model_with_text();
        model.text_mode = true;
        model.select_all_text();
        assert!(model.selection.is_some());

        model.turn_page(1);
        assert_eq!(model.selection, None, "词下标是每页各自的，换页必须清空");
    }

    #[test]
    fn select_all_covers_the_whole_page() {
        let mut model = pdf_model_with_text();
        model.select_all_text();
        assert_eq!(model.selection, Some((0, 1)));
        assert_eq!(model.selected_text().as_deref(), Some("Hello world"));
    }

    #[test]
    fn search_jumps_to_the_page_with_the_hit() {
        let mut model = pdf_model_with_text();
        model.set_search("page".to_string());
        assert_eq!(model.hits.len(), 1);
        assert_eq!(model.hits[0].page, 1);
        assert_eq!(model.page, 1, "命中在第二页，查找要跟过去");
        assert_eq!(model.selected_text().as_deref(), Some("page"));
        assert_eq!(model.hit_label(), Some((1, 1)));
    }

    #[test]
    fn find_next_wraps_and_moves_between_hits() {
        let mut model = pdf_model_with_text();
        model.set_search("e".to_string());
        assert!(model.hits.len() >= 2, "两页里都有 e");

        model.find_next(1);
        assert_eq!(model.hit_index, 1);
        model.find_next(-1);
        assert_eq!(model.hit_index, 0);
        model.find_next(-1);
        assert_eq!(
            model.hit_index,
            model.hits.len() - 1,
            "上一处从第一处绕回最后"
        );
    }

    #[test]
    fn a_scanned_pdf_reports_no_text_layer() {
        let mut model = Model::empty();
        model.kind = Kind::Pdf;
        model.pages = vec![PathBuf::from("/tmp/page-1.png")];
        let pages = vec![page_with_words(&[])];
        model.text_pages = pages.clone();
        model.background = false;
        model.token = 42;

        model.apply_pdf_text(42, Ok(pages));
        assert!(matches!(model.text_state, TextState::Unavailable(_)));
        assert!(!model.has_text_layer(), "没有词就没有可选的字");
        assert_eq!(model.selected_text(), None);
    }

    #[test]
    fn a_stale_text_extraction_is_dropped() {
        let mut model = Model::empty();
        model.kind = Kind::Pdf;
        model.token = 7;
        model.text_loading = true;
        model.text_state = TextState::Loading;

        assert!(!model.apply_pdf_text(6, Ok(vec![page_with_words(&[("old", 1)])])));
        assert_eq!(model.text_state, TextState::Loading, "号不对不能落地");

        assert!(model.apply_pdf_text(7, Ok(vec![page_with_words(&[("new", 1)])])));
        assert_eq!(model.text_state, TextState::Ready);
    }

    #[test]
    fn text_mode_is_pdf_only() {
        let mut model = Model::empty();
        model.kind = Kind::Image;
        model.toggle_text_mode();
        assert!(!model.text_mode, "图片没有文字层，按钮也不该有反应");
    }
}
