//! 照片：把 `Pictures` 里的图片排成网格，双击交给预览。
//!
//! 不做图库数据库：目录里有什么就显示什么，刷新一次就是重新读盘。
//! 这样在 Windows 预览壳和 Linux 上都不依赖任何系统相册服务。

use std::path::{Path, PathBuf};

use aqua_theme::TextStyle;
use aqua_ui::glyph::{self, Sym};
use aqua_ui::{IntoElement, label};
use iced::widget::canvas::{self, Frame, Geometry, Path as CanvasPath, Stroke};
use iced::widget::slider::{Handle as SliderHandle, HandleShape, Rail};
use iced::widget::{
    Stack, column, container, image, mouse_area, row, scrollable, slider, stack, text_input,
};
use iced::{
    Alignment, Color, ContentFit, Element, Length, Padding, Point, Rectangle, Renderer, Size,
    Theme, mouse,
};

use crate::app::{App, Message};
use crate::apps::sheet;
use crate::config;
use serde::{Deserialize, Serialize};

const CARD_W: f32 = 160.0;
/// 网格一行的步高：96 缩略图 + 上下 8 内边距 + 6 间隔 + 一行文件名 + 12 行距。
///
/// 只是用来估「第几行在可视区里」，估大估小都由 overscan 兜住。
const GRID_ROW_STEP: f32 = 150.0;
/// 视口外多解码几行。
const GRID_OVERSCAN: usize = 2;
/// 视口上下各预取几行：滚过去时后台已经解好，滚动不再一格一格等。
const GRID_PREFETCH: usize = 2;

/// 幻灯片的默认停留时间（秒）。3 / 5 / 10 三档，按一下切换。
pub const SLIDESHOW_DEFAULT_SECS: f32 = 5.0;
/// 幻灯片可选间隔
pub const SLIDESHOW_INTERVALS: [f32; 3] = [3.0, 5.0, 10.0];

pub struct Model {
    /// 「图库」根目录，通常是 `~/Pictures`。
    pub root: PathBuf,
    /// 当前正在看的目录；`root` 本身或它下面的一层相册。
    pub dir: PathBuf,
    /// `root` 下的一层子目录，作为相册列在侧栏。
    pub albums: Vec<PathBuf>,
    pub images: Vec<PathBuf>,
    pub selected: Option<usize>,
    pub error: Option<String>,
    /// 操作成功后的提示（旋转 / 导入 / 移入废纸篓）
    pub status: Option<String>,
    /// 旋转过的图片用字节句柄：`Handle::from_path` 的 id 按路径算，
    /// 原地写回后渲染器会继续用旧缓存，缩略图看起来「没转」。
    handles: std::collections::HashMap<PathBuf, image::Handle>,
    /// 裁剪模式：`Some` 时视图换成「大图 + 可拖的选框」。
    pub crop: Option<Crop>,
    /// 调整模式：`Some` 时视图换成「大图 + 亮度 / 对比度 / 饱和度 + 滤镜」。
    pub adjust: Option<Adjust>,
    /// 「导入…」的文件选择面板（复用编辑器 / Finder 的自绘面板）
    pub sheet: Option<sheet::Sheet>,
    /// 新建/重命名/删除相册的小对话框
    pub album_dialog: Option<AlbumDialog>,
    /// 当前侧栏筛选（全部 / 收藏 / 隐藏）
    pub filter: ViewFilter,
    /// 收藏与隐藏的绝对路径（持久化到配置目录）
    pub favorites: Vec<PathBuf>,
    pub hidden: Vec<PathBuf>,
    /// 幻灯片模式：整窗只显示当前照片
    pub slideshow: bool,
    /// 幻灯片每张停留几秒（3 / 5 / 10，默认 5）
    pub slideshow_interval: f32,
    /// 距离下一张还差攒了多少秒（`Message::Tick` 每秒加一）
    pub slideshow_elapsed: f32,
    /// 指针压在照片上：幻灯片暂停（macOS 的「悬停暂停」）
    pub slideshow_hover: bool,
    /// 外部拖拽正压在哪个相册行上（`None` = 没在相册行上）
    ///
    /// 相册行是跨应用拖放的落点：拖动时由 `on_enter` 写入，松手时
    /// `drop::import_into_photos` 读它决定「复制进哪个相册」，而不是
    /// 永远落到当前打开的相册。
    pub drop_album: Option<PathBuf>,
    /// 网格的纵向滚动状态（偏移 + 视口高）。`view` 用它决定**解码哪几行**的
    /// 缩略图：没滚到的地方先画占位，滚进来再解码（P0-3）。
    pub grid_scroll: f32,
    pub grid_viewport: f32,
}

#[derive(Debug, Clone)]
pub struct AlbumDialog {
    /// 正在改的相册；`None` 表示新建。
    pub original: Option<PathBuf>,
    pub name: String,
    /// 删除确认：不复用文件名输入，只显示相册名和确认按钮。
    pub deleting: bool,
}

/// 裁剪框（坐标都归一化到图片本身，0..1）。
#[derive(Clone, Debug, PartialEq)]
pub struct Crop {
    /// `x0, y0, x1, y1`
    pub rect: [f32; 4],
    /// 图片原始像素，用来算显示比例与最终裁剪范围
    pub size: (u32, u32),
    /// 指针最近一次落在图上的归一化位置
    ///
    /// `mouse_area::on_press` 不带坐标，按下时只能拿「最近一次 move」来判
    /// 按在了哪个角上；指针要按到角上，必然先从别处移过来，所以这个值一定是新的。
    pub hover: (f32, f32),
    pub drag: Option<CropHandle>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CropHandle {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
    /// 按在框里、不在角上：整框平移
    Move,
}

/// 滤镜。都是纯像素运算，不依赖外部库；`Original` 只走滑杆。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Filter {
    Original,
    Mono,
    Sepia,
    Vivid,
    Cool,
    Warm,
}

impl Filter {
    pub fn label(self) -> &'static str {
        match self {
            Self::Original => crate::i18n::t("原片", "Original"),
            Self::Mono => crate::i18n::t("黑白", "Mono"),
            Self::Sepia => crate::i18n::t("复古", "Sepia"),
            Self::Vivid => crate::i18n::t("鲜艳", "Vivid"),
            Self::Cool => crate::i18n::t("冷色", "Cool"),
            Self::Warm => crate::i18n::t("暖色", "Warm"),
        }
    }

    const ALL: [Self; 6] = [
        Self::Original,
        Self::Mono,
        Self::Sepia,
        Self::Vivid,
        Self::Cool,
        Self::Warm,
    ];
}

/// 三根滑杆分别对应哪个通道。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AdjustChannel {
    Brightness,
    Contrast,
    Saturation,
}

impl AdjustChannel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Brightness => crate::i18n::t("亮度", "Brightness"),
            Self::Contrast => crate::i18n::t("对比度", "Contrast"),
            Self::Saturation => crate::i18n::t("饱和度", "Saturation"),
        }
    }
}

/// 一组调整参数。像素函数只认这个，UI 状态与写盘共用同一份定义。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Adjustment {
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub filter: Filter,
}

impl Default for Adjustment {
    fn default() -> Self {
        Self {
            brightness: 0.0,
            contrast: 0.0,
            saturation: 0.0,
            filter: Filter::Original,
        }
    }
}

/// 调整模式的运行状态：预览源、当前参数、以及已经算好的预览句柄。
pub struct Adjust {
    pub path: PathBuf,
    pub size: (u32, u32),
    pub tune: Adjustment,
    preview_source: ::image::RgbaImage,
    pub preview: image::Handle,
    pub preview_size: (u32, u32),
}

/// 选框最小边长（归一化）。太小之后四个角会叠在一起，拖不出来。
const CROP_MIN: f32 = 0.05;
/// 判「按在角上」的半径（归一化）
const CROP_HANDLE: f32 = 0.035;
/// 裁剪预览的显示上限（窗口里给它的位置就这么大）
const CROP_MAX_W: f32 = 520.0;
const CROP_MAX_H: f32 = 330.0;

/// 调整预览的显示上限。比裁剪小一点：右边还要放 220px 的参数栏。
const ADJUST_MAX_W: f32 = 470.0;
const ADJUST_MAX_H: f32 = 330.0;
const ADJUST_PANEL_W: f32 = 214.0;
/// 文件选择面板认的图片扩展名（与 `is_image` 同一份）。
const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "bmp", "webp", "tif", "tiff"];

/// 侧栏的图库筛选。「图库」看全部（隐藏的不算），另外两档只看收藏 / 隐藏。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewFilter {
    All,
    Favorites,
    Hidden,
}

/// 收藏 / 隐藏按绝对路径存在配置目录里，和图片文件本身分开。
#[derive(Default, Serialize, Deserialize)]
struct LibraryTable {
    #[serde(default)]
    favorites: Vec<String>,
    #[serde(default)]
    hidden: Vec<String>,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Select(usize),
    Open(PathBuf),
    Refresh,
    /// `None` = 回到整个图库。
    OpenAlbum(Option<PathBuf>),
    /// 顺时针 / 逆时针旋转 90°
    Rotate(bool),
    /// 还原到第一次编辑前（.aqua-originals 里的备份）
    RestoreOriginal,
    /// 当前图片移入废纸篓
    TrashSelected,
    /// 把系统剪贴板里的图片存进当前相册
    ImportClipboard,
    /// 进入裁剪模式（读一次图片尺寸）
    BeginCrop,
    CancelCrop,
    /// 指针在图上移动：归一化坐标
    CropHover(f32, f32),
    /// 按下：按最近一次 hover 决定在拖哪个角
    CropPress,
    CropRelease,
    /// 按当前选框真的裁一刀并写回
    CropApply,
    /// 进入调整模式（读一次图片，生成预览源）
    BeginAdjust,
    CancelAdjust,
    /// 拖滑杆：通道 + 新值（-100..100）
    AdjustChanged(AdjustChannel, f32),
    AdjustFilter(Filter),
    /// 三根滑杆与滤镜一起复位
    ResetAdjust,
    /// 把当前调整真的写回原图
    AdjustApply,
    /// 打开「导入…」文件选择面板
    ImportFromFile,
    /// 文件选择面板里的一条消息
    Sheet(sheet::Msg),
    NewAlbum,
    RenameAlbum(PathBuf),
    DeleteAlbum(PathBuf),
    AlbumNameChanged(String),
    AlbumSave,
    AlbumCancel,
    /// 侧栏筛选：全部 / 收藏 / 隐藏
    SetFilter(ViewFilter),
    /// 收藏 / 取消收藏当前照片
    ToggleFavorite,
    /// 隐藏 / 取消隐藏当前照片
    ToggleHidden,
    /// 进入幻灯片
    BeginSlideshow,
    /// 幻灯片里上一张 / 下一张
    SlideshowStep(isize),
    EndSlideshow,
    /// 把当前照片另存一份副本（不改原图）
    SaveCopy,
    /// 幻灯片间隔切到下一档（3s → 5s → 10s）
    SlideshowInterval,
    /// 指针进入 / 离开幻灯片里的照片：悬停暂停
    SlideshowHover(bool),
    /// 外部拖拽压到相册行上（`None` = 离开）
    AlbumDropHover(Option<PathBuf>),
    /// 相册行右键：打开、重命名、删除、在访达中显示
    AlbumContext(Option<PathBuf>),
    /// 网格纵向滚动：偏移、视口高（只影响要解码哪几行）
    GridScrolled(f32, f32),
}

impl Model {
    pub fn new() -> Self {
        let root = config::home()
            .map(|home| home.join("Pictures"))
            .filter(|path| path.is_dir())
            .or_else(|| config::home())
            .unwrap_or_else(|| std::env::temp_dir());
        let mut model = Self {
            root: root.clone(),
            dir: root,
            albums: Vec::new(),
            images: Vec::new(),
            selected: None,
            error: None,
            status: None,
            handles: std::collections::HashMap::new(),
            crop: None,
            adjust: None,
            sheet: None,
            album_dialog: None,
            filter: ViewFilter::All,
            favorites: Vec::new(),
            hidden: Vec::new(),
            slideshow: false,
            slideshow_interval: SLIDESHOW_DEFAULT_SECS,
            slideshow_elapsed: 0.0,
            slideshow_hover: false,
            drop_album: None,
            grid_scroll: 0.0,
            grid_viewport: 0.0,
        };
        model.load_library();
        model.reload();
        model
    }

    pub fn new_album(&mut self) {
        self.album_dialog = Some(AlbumDialog {
            original: None,
            name: String::new(),
            deleting: false,
        });
    }

    pub fn rename_album(&mut self, album: PathBuf) {
        let name = album
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        self.album_dialog = Some(AlbumDialog {
            original: Some(album),
            name,
            deleting: false,
        });
    }

    pub fn delete_album(&mut self, album: PathBuf) {
        let name = album
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        self.album_dialog = Some(AlbumDialog {
            original: Some(album),
            name,
            deleting: true,
        });
    }

    pub fn album_cancel(&mut self) {
        self.album_dialog = None;
    }

    /// 相册对话框的「存储 / 删除」。返回是否真的改了磁盘。
    pub fn album_save(&mut self) -> bool {
        let Some(dialog) = self.album_dialog.take() else {
            return false;
        };
        if dialog.deleting {
            let Some(album) = dialog.original else {
                return false;
            };
            return self.trash_album(&album);
        }

        let name = dialog.name.trim();
        if name.is_empty() || name.contains(['/', '\\']) || name == "." || name == ".." {
            self.error = Some(
                crate::i18n::t(
                    "相册名不能为空，也不能包含路径分隔符",
                    "The album name can’t be empty or contain slashes",
                )
                .to_string(),
            );
            self.album_dialog = Some(dialog);
            return false;
        }

        let target = self.root.join(name);
        let original = dialog.original.clone();
        if original.as_ref() == Some(&target) {
            return false;
        }
        if target.exists() {
            self.error = Some(crate::i18n::t_fmt(
                "已经有叫「{}」的相册了",
                "An album named “{}” already exists",
                &[name.to_string()],
            ));
            self.album_dialog = Some(dialog);
            return false;
        }

        let result = match &original {
            Some(album) => std::fs::rename(album, &target),
            None => std::fs::create_dir(&target),
        };
        if let Err(error) = result {
            self.error = Some(format!(
                "{}{error}",
                crate::i18n::t("相册操作失败：", "Couldn't update the album: ")
            ));
            self.album_dialog = Some(dialog);
            return false;
        }

        self.error = None;
        self.status = Some(if original.is_some() {
            crate::i18n::t_fmt(
                "相册已重命名为「{}」",
                "Renamed the album to “{}”",
                &[name.to_string()],
            )
        } else {
            crate::i18n::t_fmt(
                "已新建相册「{}」",
                "Created the album “{}”",
                &[name.to_string()],
            )
        });
        self.open_album(Some(target));
        true
    }

    /// 相册整个移进废纸篓，照片不会真的删掉。
    fn trash_album(&mut self, album: &Path) -> bool {
        self.trash_album_into(album, &config::trash_dir())
    }

    fn trash_album_into(&mut self, album: &Path, trash: &Path) -> bool {
        let Some(name) = album
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
        else {
            return false;
        };
        if let Err(error) = config::ensure_dir(trash) {
            self.error = Some(format!(
                "{}{error}",
                crate::i18n::t("废纸篓目录创建失败：", "Couldn't create the Trash folder: ")
            ));
            return false;
        }
        let target = trash.join(config::unique_name(trash, &name, None));
        if let Err(error) = std::fs::rename(album, &target) {
            self.error = Some(format!(
                "{}{error}",
                crate::i18n::t("移到废纸篓失败：", "Couldn't move it to the Trash: ")
            ));
            return false;
        }
        if !cfg!(test) {
            let _ = config::remember_trash_origin(&target, album);
        }
        if self.dir == album {
            self.dir = self.root.clone();
        }
        self.error = None;
        self.status = Some(crate::i18n::t_fmt(
            "已把相册「{}」移到废纸篓",
            "Moved the album “{}” to the Trash",
            &[name],
        ));
        self.reload();
        true
    }

    /// 切到某个相册；传 `None` 回图库。目录不存在时退回图库。
    pub fn open_album(&mut self, album: Option<PathBuf>) {
        let next = album
            .filter(|path| path.is_dir())
            .unwrap_or_else(|| self.root.clone());
        self.dir = next;
        self.filter = ViewFilter::All;
        self.slideshow = false;
        self.crop = None;
        self.adjust = None;
        self.sheet = None;
        self.reload();
    }

    fn refresh_albums(&mut self) {
        self.albums = scan_albums(&self.root);
    }

    pub fn reload(&mut self) {
        self.reload_keep(None);
    }

    /// 重新读目录，尽量保留 `keep` 的选中（旋转 / 导入之后）。
    pub fn reload_keep(&mut self, keep: Option<&Path>) {
        self.refresh_albums();
        let previous = keep
            .map(Path::to_path_buf)
            .or_else(|| self.selected_path().cloned());
        match std::fs::read_dir(&self.dir) {
            Ok(read) => {
                let mut images: Vec<PathBuf> = read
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
                self.images = images;
                self.selected = previous
                    .and_then(|path| self.images.iter().position(|image| *image == path))
                    .or_else(|| (!self.images.is_empty()).then_some(0));
                let images = &self.images;
                self.handles.retain(|path, _| images.contains(path));
                self.error = None;
            }
            Err(error) => {
                self.images.clear();
                self.selected = None;
                self.error = Some(crate::i18n::t_fmt(
                    "无法打开「{}」：{}",
                    "Couldn't open “{}”: {}",
                    &[self.dir.display().to_string(), error.to_string()],
                ));
            }
        }
    }

    pub fn selected_path(&self) -> Option<&PathBuf> {
        self.selected.and_then(|index| self.images.get(index))
    }

    // ── 收藏 / 隐藏 / 筛选 ──────────────────────────────────────────────

    fn library_file() -> PathBuf {
        config::config_dir().join("Photos").join("library.json")
    }

    /// 读收藏 / 隐藏表。文件不存在或坏掉都按空表处理——图库照常能看。
    fn load_library(&mut self) {
        let table: LibraryTable = std::fs::read_to_string(Self::library_file())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        self.favorites = table.favorites.into_iter().map(PathBuf::from).collect();
        self.hidden = table.hidden.into_iter().map(PathBuf::from).collect();
    }

    fn save_library(&mut self) {
        let file = Self::library_file();
        let Some(parent) = file.parent() else {
            return;
        };
        if let Err(error) = config::ensure_dir(parent) {
            self.error = Some(format!(
                "{}{error}",
                crate::i18n::t(
                    "无法创建图库配置目录：",
                    "Couldn't create the library folder: "
                )
            ));
            return;
        }
        let table = LibraryTable {
            favorites: self
                .favorites
                .iter()
                .map(|path| path.to_string_lossy().to_string())
                .collect(),
            hidden: self
                .hidden
                .iter()
                .map(|path| path.to_string_lossy().to_string())
                .collect(),
        };
        match serde_json::to_string_pretty(&table) {
            Ok(text) => {
                if let Err(error) = std::fs::write(&file, text) {
                    self.error = Some(format!(
                        "{}{error}",
                        crate::i18n::t("收藏没有保存：", "Couldn't save the favourites: ")
                    ));
                }
            }
            Err(error) => {
                self.error = Some(format!(
                    "{}{error}",
                    crate::i18n::t("收藏没有保存：", "Couldn't save the favourites: ")
                ));
            }
        }
    }

    pub fn is_favorite(&self, path: &Path) -> bool {
        self.favorites.iter().any(|favorite| favorite == path)
    }

    pub fn is_hidden(&self, path: &Path) -> bool {
        self.hidden.iter().any(|hidden| hidden == path)
    }

    /// 当前筛选下应该显示的照片（`images` 的下标，顺序不变）。
    ///
    /// 「图库」隐藏被隐藏的照片；「收藏」「隐藏」各自只看对应表。
    pub fn visible_indices(&self) -> Vec<usize> {
        self.images
            .iter()
            .enumerate()
            .filter(|(_, path)| match self.filter {
                ViewFilter::All => !self.is_hidden(path),
                ViewFilter::Favorites => self.is_favorite(path) && !self.is_hidden(path),
                ViewFilter::Hidden => self.is_hidden(path),
            })
            .map(|(index, _)| index)
            .collect()
    }

    pub fn set_filter(&mut self, filter: ViewFilter) {
        self.filter = filter;
        self.slideshow = false;
        self.crop = None;
        self.adjust = None;
        // 选中的照片可能不在新筛选里：落到第一张可见的。
        let visible = self.visible_indices();
        self.selected = visible.first().copied();
    }

    /// 收藏 / 取消收藏当前照片。返回是否真的改了。
    pub fn toggle_favorite(&mut self) -> bool {
        let Some(path) = self.selected_path().cloned() else {
            return false;
        };
        if let Some(index) = self.favorites.iter().position(|favorite| *favorite == path) {
            self.favorites.remove(index);
            self.status = Some(crate::i18n::t("已取消收藏", "Removed from Favourites").to_string());
        } else {
            self.favorites.push(path.clone());
            self.status = Some(crate::i18n::t("已收藏", "Added to Favourites").to_string());
        }
        self.save_library();
        if self.filter == ViewFilter::Favorites && !self.is_favorite(&path) {
            self.selected = self.visible_indices().first().copied();
        }
        true
    }

    /// 隐藏 / 取消隐藏当前照片。隐藏不会动文件，只是不再出现在「图库」。
    pub fn toggle_hidden(&mut self) -> bool {
        let Some(path) = self.selected_path().cloned() else {
            return false;
        };
        if let Some(index) = self.hidden.iter().position(|hidden| *hidden == path) {
            self.hidden.remove(index);
            self.status = Some(crate::i18n::t("已取消隐藏", "Unhidden").to_string());
        } else {
            self.hidden.push(path);
            self.status = Some(
                crate::i18n::t(
                    "已隐藏（可在侧栏「隐藏」里找回）",
                    "Hidden (find it under Hidden)",
                )
                .to_string(),
            );
        }
        self.save_library();
        if self.filter != ViewFilter::Hidden {
            let visible = self.visible_indices();
            if self.selected.is_some_and(|index| !visible.contains(&index)) {
                self.selected = visible.first().copied();
            }
        }
        true
    }

    // ── 幻灯片 / 另存副本 ──────────────────────────────────────────────

    pub fn begin_slideshow(&mut self) {
        if self.visible_indices().is_empty() {
            self.status = Some(
                crate::i18n::t("这里没有可以播放的照片", "There are no photos to play").to_string(),
            );
            return;
        }
        self.slideshow = true;
        self.slideshow_elapsed = 0.0;
        self.slideshow_hover = false;
        self.crop = None;
        self.adjust = None;
    }

    /// 幻灯片里上一张 / 下一张：只在当前筛选的可见照片之间走，**首尾循环**。
    ///
    /// 自动播放（每 3–10 秒一张）到末尾要能绕回第一张，否则放到最后就停住，
    /// 投到电视上当中背景时最扫兴。
    pub fn slideshow_step(&mut self, delta: isize) {
        let visible = self.visible_indices();
        if visible.is_empty() {
            self.slideshow = false;
            return;
        }
        let current = self
            .selected
            .and_then(|index| visible.iter().position(|visible| *visible == index))
            .unwrap_or(0);
        let len = visible.len() as isize;
        let next = (current as isize + delta).rem_euclid(len) as usize;
        self.selected = Some(visible[next]);
        self.slideshow_elapsed = 0.0;
    }

    /// 幻灯片这一秒该不该翻页：正在播放、没被指针压住、停留时间到了。
    ///
    /// `dt` 是距上一次检查过了多少秒（外壳的 `Tick` 是 1 秒）。
    pub fn slideshow_due(&self, dt: f32) -> bool {
        self.slideshow && !self.slideshow_hover && self.slideshow_elapsed + dt >= self.slideshow_interval
    }

    /// 推进一步幻灯片的计时；到点就翻到下一张。返回是否真的翻页了。
    pub fn slideshow_tick(&mut self, dt: f32) -> bool {
        if !self.slideshow {
            return false;
        }
        if self.slideshow_hover {
            // 悬停暂停：计时停在原地，移开后接着走完整的一段
            return false;
        }
        self.slideshow_elapsed += dt;
        if self.slideshow_elapsed + f32::EPSILON < self.slideshow_interval {
            return false;
        }
        self.slideshow_step(1);
        true
    }

    /// 悬停暂停 / 恢复。
    pub fn set_slideshow_hover(&mut self, hover: bool) {
        self.slideshow_hover = hover;
    }

    /// 间隔切到下一档（3s → 5s → 10s → 3s），并从当前这张重新计时。
    pub fn cycle_slideshow_interval(&mut self) {
        let current = SLIDESHOW_INTERVALS
            .iter()
            .position(|secs| (*secs - self.slideshow_interval).abs() < f32::EPSILON)
            .unwrap_or(1);
        self.slideshow_interval = SLIDESHOW_INTERVALS[(current + 1) % SLIDESHOW_INTERVALS.len()];
        self.slideshow_elapsed = 0.0;
    }


    /// 把当前照片另存为「<名字> 副本.<后缀>」，原图与编辑结果都不动。
    pub fn save_copy(&mut self) -> bool {
        let Some(path) = self.selected_path().cloned() else {
            return false;
        };
        let stem = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())
            .unwrap_or_else(|| "photo".to_string());
        let extension = path
            .extension()
            .map(|extension| extension.to_string_lossy().to_string());
        let name = config::unique_name(&self.dir, &format!("{stem} 副本"), extension.as_deref());
        let target = self.dir.join(name);
        match std::fs::copy(&path, &target) {
            Ok(_) => {
                self.error = None;
                self.status = Some(crate::i18n::t_fmt(
                    "已另存为「{}」",
                    "Saved a copy as “{}”",
                    &[target
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_default()],
                ));
                self.reload_keep(Some(&target));
                true
            }
            Err(error) => {
                self.error = Some(format!(
                    "{}{error}",
                    crate::i18n::t("另存失败：", "Couldn't save a copy: ")
                ));
                false
            }
        }
    }

    /// 进入裁剪模式：读一次图片尺寸，选框默认是四边各留 4%。
    pub fn begin_crop(&mut self) {
        let Some(path) = self.selected_path().cloned() else {
            return;
        };
        let size = ::image::image_dimensions(&path).unwrap_or((0, 0));
        if size.0 == 0 || size.1 == 0 {
            self.error = Some(format!(
                "{}{}",
                crate::i18n::t("图片读取失败：", "Couldn't read the image: "),
                path.display()
            ));
            return;
        }
        self.status = None;
        self.error = None;
        self.adjust = None;
        self.sheet = None;
        self.crop = Some(Crop {
            rect: [0.04, 0.04, 0.96, 0.96],
            size,
            hover: (0.5, 0.5),
            drag: None,
        });
    }

    pub fn cancel_crop(&mut self) {
        self.crop = None;
    }

    /// 进入调整模式：读一次原图（PNG/JPEG/GIF/WebP/BMP/TIFF），生成一份 ≤470×330 的预览源。
    pub fn begin_adjust(&mut self) {
        let Some(path) = self.selected_path().cloned() else {
            return;
        };
        self.status = None;
        self.error = None;
        self.crop = None;
        self.sheet = None;
        match load_adjust_source(&path) {
            Ok((preview_source, size)) => {
                let (preview_size, preview) =
                    preview_handle(&preview_source, Adjustment::default());
                self.adjust = Some(Adjust {
                    path,
                    size,
                    tune: Adjustment::default(),
                    preview_source,
                    preview,
                    preview_size,
                });
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub fn cancel_adjust(&mut self) {
        self.adjust = None;
    }

    /// 拖滑杆。值钳在 -100..100，预览用缩略源重算（不碰原图）。
    pub fn adjust_changed(&mut self, channel: AdjustChannel, value: f32) {
        let Some(adjust) = self.adjust.as_mut() else {
            return;
        };
        let value = if value.is_finite() {
            value.clamp(-100.0, 100.0)
        } else {
            return;
        };
        match channel {
            AdjustChannel::Brightness => adjust.tune.brightness = value,
            AdjustChannel::Contrast => adjust.tune.contrast = value,
            AdjustChannel::Saturation => adjust.tune.saturation = value,
        }
        adjust.rebuild_preview();
    }

    pub fn set_adjust_filter(&mut self, filter: Filter) {
        if let Some(adjust) = self.adjust.as_mut() {
            adjust.tune.filter = filter;
            adjust.rebuild_preview();
        }
    }

    pub fn reset_adjust(&mut self) {
        if let Some(adjust) = self.adjust.as_mut() {
            adjust.tune = Adjustment::default();
            adjust.rebuild_preview();
        }
    }

    /// 把当前参数应用到原图并原地写回。失败时保留调整状态，方便用户改小一点重试。
    pub fn apply_adjust(&mut self) -> bool {
        let Some(adjust) = self.adjust.as_ref() else {
            return false;
        };
        let path = adjust.path.clone();
        let tune = adjust.tune;
        if let Err(error) = backup_original(&self.root, &path) {
            self.status = None;
            self.error = Some(error);
            return false;
        }
        match tune_file(&path, tune) {
            Ok((width, height)) => {
                self.adjust = None;
                self.handles.remove(&path);
                self.reload_keep(Some(&path));
                self.status = Some(crate::i18n::t_fmt(
                    "已调整「{}」为 {} × {}",
                    "Adjusted “{}” at {} × {}",
                    &[
                        path.file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                        width.to_string(),
                        height.to_string(),
                    ],
                ));
                self.error = None;
                true
            }
            Err(error) => {
                self.status = None;
                self.error = Some(error);
                false
            }
        }
    }

    /// 打开「导入…」面板，只列图片和文件夹。
    pub fn open_import_sheet(&mut self) {
        self.crop = None;
        self.adjust = None;
        self.sheet = Some(sheet::Sheet::open_matching(
            self.dir.clone(),
            IMAGE_EXTENSIONS,
        ));
    }

    /// 文件选择面板里的一条消息。确认时把选中的图片复制进当前相册。
    pub fn sheet_message(&mut self, msg: sheet::Msg) -> bool {
        // 「前往文件夹」这类面板自身的消息，先在面板里消化掉
        if let Some(sheet) = self.sheet.as_mut() {
            if sheet.common(&msg) {
                return false;
            }
        }
        match msg {
            sheet::Msg::Cancel => {
                self.sheet = None;
                false
            }
            sheet::Msg::Confirm => {
                let Some(target) = self.sheet.as_ref().and_then(|sheet| sheet.target()) else {
                    return false;
                };
                self.sheet = None;
                self.import_path(&target);
                true
            }
            other => {
                let Some(sheet) = self.sheet.as_mut() else {
                    return false;
                };
                match other {
                    sheet::Msg::Up => sheet.up(),
                    sheet::Msg::Navigate(path) => sheet.navigate(path),
                    sheet::Msg::Select(index) => sheet.select(index),
                    sheet::Msg::Activate(index) => sheet.activate(index),
                    sheet::Msg::NameChanged(name) => sheet.name = name,
                    sheet::Msg::QueryChanged(query) => sheet.set_query(query),
                    sheet::Msg::NewFolder => sheet.new_folder(),
                    sheet::Msg::ToggleGo
                    | sheet::Msg::GoChanged(_)
                    | sheet::Msg::GoCommit => {} // common() 已处理
                    sheet::Msg::BeginRename(index) => sheet.begin_rename(index),
                    sheet::Msg::RenameCommit => {
                        sheet.rename_commit();
                    }
                    sheet::Msg::RenameCancel => sheet.rename_cancel(),
                    sheet::Msg::Delete(index) => {
                        sheet.trash(index);
                    }
                    // Cancel / Confirm 已在上面处理，这里不会出现
                    sheet::Msg::Cancel | sheet::Msg::Confirm => {}
                }
                false
            }
        }
    }

    /// 指针在图上移动（归一化坐标）。正在拖就顺手改选框。
    pub fn crop_hover(&mut self, x: f32, y: f32) {
        let Some(crop) = self.crop.as_mut() else {
            return;
        };
        let x = if x.is_finite() {
            x.clamp(0.0, 1.0)
        } else {
            return;
        };
        let y = if y.is_finite() {
            y.clamp(0.0, 1.0)
        } else {
            return;
        };
        let (previous_x, previous_y) = crop.hover;
        crop.hover = (x, y);
        if let Some(handle) = crop.drag {
            crop.rect = match handle {
                // 平移用前后两点的差，不然一按下去框心就跳到指针上
                CropHandle::Move => shift_rect(crop.rect, x - previous_x, y - previous_y),
                corner => move_rect(crop.rect, corner, x, y),
            };
        }
    }

    /// 按下：按最近一次 hover 判断是拖角还是平移整框。
    pub fn crop_press(&mut self) {
        let Some(crop) = self.crop.as_mut() else {
            return;
        };
        crop.drag = handle_at(crop.rect, crop.hover.0, crop.hover.1);
    }

    pub fn crop_release(&mut self) {
        if let Some(crop) = self.crop.as_mut() {
            crop.drag = None;
        }
    }

    /// 按当前选框裁剪并原地写回。成功返回 `true`。
    pub fn apply_crop(&mut self) -> bool {
        let Some(crop) = self.crop.take() else {
            return false;
        };
        let Some(path) = self.selected_path().cloned() else {
            return false;
        };
        if let Err(error) = backup_original(&self.root, &path) {
            self.error = Some(error);
            self.crop = None;
            return false;
        }
        let Some((x, y, width, height)) = crop_pixels(crop.rect, crop.size.0, crop.size.1) else {
            return false;
        };
        match crop_file(&path, x, y, width, height) {
            Ok(()) => {
                // 原地写回：字节句柄缓存必须丢掉，否则缩略图还是旧图
                self.handles.remove(&path);
                self.reload_keep(Some(&path));
                self.status = Some(crate::i18n::t_fmt(
                    "已裁剪为 {} × {}",
                    "Cropped to {} × {}",
                    &[width.to_string(), height.to_string()],
                ));
                self.error = None;
                true
            }
            Err(error) => {
                self.error = Some(error);
                false
            }
        }
    }

    /// 旋转当前图片 90° 并原地写回（PNG/JPEG/GIF/WebP/BMP/TIFF）。
    pub fn rotate_selected(&mut self, clockwise: bool) -> bool {
        let Some(path) = self.selected_path().cloned() else {
            return false;
        };
        if let Err(error) = backup_original(&self.root, &path) {
            self.status = None;
            self.error = Some(error);
            return false;
        }
        match rotate_file(&path, clockwise) {
            Ok(()) => {
                // 原地写回后换一个字节句柄，绕开按路径缓存旧像素的渲染器
                if let Ok(bytes) = std::fs::read(&path) {
                    self.handles
                        .insert(path.clone(), image::Handle::from_bytes(bytes));
                }
                self.error = None;
                self.status = Some(crate::i18n::t_fmt(
                    "已旋转「{}」",
                    "Rotated “{}”",
                    &[path
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_default()],
                ));
                self.reload_keep(Some(&path));
                true
            }
            Err(error) => {
                self.status = None;
                self.error = Some(error);
                false
            }
        }
    }

    /// 把当前图片还原到第一次编辑前。没有备份就报错，不静默什么都不做。
    pub fn restore_selected(&mut self) -> bool {
        let Some(path) = self.selected_path().cloned() else {
            return false;
        };
        match restore_original(&self.root, &path) {
            Ok(()) => {
                self.handles.remove(&path);
                self.reload_keep(Some(&path));
                self.error = None;
                self.status = Some(crate::i18n::t_fmt(
                    "已还原「{}」的原图",
                    "Restored the original of “{}”",
                    &[path
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_default()],
                ));
                true
            }
            Err(error) => {
                self.status = None;
                self.error = Some(error);
                false
            }
        }
    }

    /// 当前图片移入废纸篓（保留原位置索引，Finder 的「放回原处」能用）。
    pub fn trash_selected(&mut self) -> bool {
        let Some(path) = self.selected_path().cloned() else {
            return false;
        };
        self.trash_into(&path, &config::trash_dir())
    }

    fn trash_into(&mut self, path: &Path, trash: &Path) -> bool {
        let Some(name) = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
        else {
            return false;
        };
        if let Err(error) = config::ensure_dir(trash) {
            self.error = Some(format!(
                "{}{error}",
                crate::i18n::t("废纸篓目录创建失败：", "Couldn't create the Trash folder: ")
            ));
            return false;
        }

        let target = trash.join(config::unique_name(trash, &name, None));
        let moved = std::fs::rename(path, &target).or_else(|_| {
            std::fs::copy(path, &target)?;
            std::fs::remove_file(path)
        });
        match moved {
            Ok(()) => {
                // 单测不写用户真实的废纸篓索引（只验证搬移本身）
                let origin = if cfg!(test) {
                    Ok(())
                } else {
                    config::remember_trash_origin(&target, path)
                };
                if let Err(error) = origin {
                    self.error = Some(format!(
                        "{}{error}",
                        crate::i18n::t("已移到废纸篓，但", "Moved to the Trash, but ")
                    ));
                } else {
                    self.error = None;
                }
                self.status = Some(crate::i18n::t_fmt(
                    "已把「{}」移到废纸篓",
                    "Moved “{}” to the Trash",
                    &[name],
                ));
                self.reload_keep(None);
                true
            }
            Err(error) => {
                self.status = None;
                self.error = Some(format!(
                    "{}{error}",
                    crate::i18n::t("移到废纸篓失败：", "Couldn't move it to the Trash: ")
                ));
                false
            }
        }
    }

    /// 把系统剪贴板里的图片存进当前相册（没有文件选择器 / 拖放时的入口）。
    pub fn import_clipboard(&mut self) -> bool {
        match save_clipboard_png(&self.dir) {
            Ok(path) => {
                self.error = None;
                self.status = Some(crate::i18n::t_fmt(
                    "已导入「{}」",
                    "Imported “{}”",
                    &[path
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_default()],
                ));
                self.reload_keep(Some(&path));
                true
            }
            Err(error) => {
                self.status = None;
                self.error = Some(error);
                false
            }
        }
    }

    pub fn title(&self) -> String {
        crate::i18n::t("照片", "Photos").to_string()
    }

    /// 外部拖进来（或文件选择器选中）的一个图片文件：**复制**进当前相册。
    ///
    /// 和剪贴板导入共用「相册目录 + 不重名」的规则；源文件原地不动，
    /// 和 macOS 把照片拖进「照片」应用的语义一致。
    pub fn import_path(&mut self, source: &Path) -> bool {
        let album = self.dir.clone();
        self.import_path_into(&album, source)
    }

    /// 复制一张图片进指定相册（拖到相册行 = 进那个相册，不是当前相册）。
    ///
    /// 目标不是当前打开的相册时只记状态、不重载网格——用户眼睛还在原来的
    /// 相册里，列表不该突然换掉；切过去时 `open_album` 会重新读盘。
    pub fn import_path_into(&mut self, album: &Path, source: &Path) -> bool {
        if !is_image(source) {
            self.status = None;
            self.error = Some(crate::i18n::t_fmt(
                "「{}」不是图片",
                "“{}” isn’t an image",
                &[source
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default()],
            ));
            return false;
        }
        let Some(name) = source.file_name() else {
            return false;
        };
        let stem = source
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned())
            .unwrap_or_else(|| name.to_string_lossy().into_owned());
        let ext = source
            .extension()
            .map(|ext| ext.to_string_lossy().into_owned());

        if let Err(error) = config::ensure_dir(album) {
            self.error = Some(format!(
                "{}{error}",
                crate::i18n::t("相册目录创建失败：", "Couldn't create the album folder: ")
            ));
            return false;
        }

        let target = album.join(config::unique_name(album, &stem, ext.as_deref()));
        if let Err(error) = std::fs::copy(source, &target) {
            self.status = None;
            self.error = Some(format!(
                "{}{error}",
                crate::i18n::t("导入失败：", "Couldn't import it: ")
            ));
            return false;
        }

        self.error = None;
        self.status = Some(crate::i18n::t_fmt(
            "已导入「{}」到「{}」",
            "Imported “{}” into “{}”",
            &[
                target
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                album
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| album.display().to_string()),
            ],
        ));
        if self.dir == album {
            self.reload_keep(Some(&target));
        } else {
            self.refresh_albums();
        }
        true
    }

    /// 拖拽悬停 / 离开相册行：只记落点，松手时由 `drop` 读。
    pub fn set_drop_album(&mut self, album: Option<PathBuf>) {
        self.drop_album = album;
    }

    /// 相册行右键落点：给 App 用来拼「打开 / 重命名 / 删除 / 在访达中显示」。
    pub fn album_context_target(&self, album: Option<&Path>) -> Option<PathBuf> {
        match album {
            Some(path) if path.is_dir() => Some(path.to_path_buf()),
            // 「图库」行：对根目录做同样的操作
            None => Some(self.root.clone()),
            _ => None,
        }
    }
}

impl Adjust {
    /// 用缩略预览源重算一张预览图。滑杆每动一次都会走这里；
    /// 源图最多 470×330，几十万像素，不需要节流。
    fn rebuild_preview(&mut self) {
        let (size, handle) = preview_handle(&self.preview_source, self.tune);
        self.preview_size = size;
        self.preview = handle;
    }
}

/// 读原图并缩成预览源；同时返回原图尺寸。所有能编辑的位图都走这里。
fn load_adjust_source(path: &Path) -> Result<(::image::RgbaImage, (u32, u32)), String> {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_lowercase())
        .unwrap_or_default();
    if edit_format(path).is_none() {
        return Err(unsupported_format_message(EditOp::Tune, &extension));
    }

    let picture = ::image::open(path).map_err(|error| {
        format!(
            "{}{error}",
            crate::i18n::t("图片读取失败：", "Couldn't read the image: ")
        )
    })?;
    let size = (picture.width(), picture.height());
    if size.0 == 0 || size.1 == 0 {
        return Err(crate::i18n::t("图片尺寸为 0", "The image has no pixels").to_string());
    }

    let (preview_w, preview_h) = fit_size(size.0, size.1, ADJUST_MAX_W, ADJUST_MAX_H);
    let preview = picture
        .resize(
            preview_w.max(1.0) as u32,
            preview_h.max(1.0) as u32,
            ::image::imageops::FilterType::Triangle,
        )
        .to_rgba8();
    Ok((preview, size))
}

/// 预览源 + 参数 → `(尺寸, 句柄)`。
fn preview_handle(source: &::image::RgbaImage, tune: Adjustment) -> ((u32, u32), image::Handle) {
    let tuned = tune_image(source, tune);
    let size = tuned.dimensions();
    (
        size,
        image::Handle::from_rgba(size.0, size.1, tuned.into_raw()),
    )
}

/// 对整张图应用参数（alpha 原样保留）。
fn tune_image(source: &::image::RgbaImage, tune: Adjustment) -> ::image::RgbaImage {
    let mut output = source.clone();
    for pixel in output.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        let [r, g, b] = tune_pixel(r, g, b, tune);
        pixel.0 = [r, g, b, a];
    }
    output
}

/// 一个像素的调整：亮度 → 对比度 → 饱和度 → 滤镜，最后统一钳位。
fn tune_pixel(r: u8, g: u8, b: u8, tune: Adjustment) -> [u8; 3] {
    let [mut red, mut green, mut blue] = [r as f32, g as f32, b as f32];

    // 亮度：±100 映射到 ±127.5 个色阶
    let shift = tune.brightness * 1.275;
    red += shift;
    green += shift;
    blue += shift;

    // 对比度：0 不动，-100 全灰，+100 约两倍
    let factor = (100.0 + tune.contrast) / 100.0;
    let around = |channel: f32| (channel - 128.0) * factor + 128.0;
    red = around(red);
    green = around(green);
    blue = around(blue);

    // 饱和度：朝 luma 收 / 远离
    let saturation = (100.0 + tune.saturation) / 100.0;
    let luma = 0.299 * red + 0.587 * green + 0.114 * blue;
    let toward = |channel: f32| luma + (channel - luma) * saturation;
    red = toward(red);
    green = toward(green);
    blue = toward(blue);

    // 滤镜最后上。黑白、复古这类是固定调色，不再受饱和度影响。
    let [red, green, blue] = match tune.filter {
        Filter::Original => [red, green, blue],
        Filter::Mono => {
            let gray = 0.299 * red + 0.587 * green + 0.114 * blue;
            [gray, gray, gray]
        }
        Filter::Sepia => [
            0.393 * red + 0.769 * green + 0.189 * blue,
            0.349 * red + 0.686 * green + 0.168 * blue,
            0.272 * red + 0.534 * green + 0.131 * blue,
        ],
        Filter::Vivid => {
            let luma = 0.299 * red + 0.587 * green + 0.114 * blue;
            let boost = |channel: f32| (luma + (channel - luma) * 1.35 - 128.0) * 1.1 + 128.0;
            [boost(red), boost(green), boost(blue)]
        }
        Filter::Cool => [red * 0.92, green * 0.99, blue * 1.08],
        Filter::Warm => [red * 1.08, green * 1.00, blue * 0.92],
    };

    [
        red.round().clamp(0.0, 255.0) as u8,
        green.round().clamp(0.0, 255.0) as u8,
        blue.round().clamp(0.0, 255.0) as u8,
    ]
}

fn is_hidden(path: &Path) -> bool {
    path.file_name()
        .map(|name| name.to_string_lossy().starts_with('.'))
        .unwrap_or(false)
}

/// `root` 下的一层可见子目录，按名称排序。只扫一层，避免把整棵图片树读进内存。
fn scan_albums(root: &Path) -> Vec<PathBuf> {
    let mut albums: Vec<PathBuf> = std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && !is_hidden(path))
        .collect();
    albums.sort_by(|a, b| {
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
    albums
}

pub(crate) fn is_image(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_lowercase())
            .as_deref(),
        Some("png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tif" | "tiff")
    )
}

/// 原图备份目录：藏在图库根目录下，`scan_albums` 会跳过点目录，用户看不到相册。
fn originals_root(root: &Path) -> PathBuf {
    root.join(".aqua-originals")
}

fn original_path(root: &Path, photo: &Path) -> PathBuf {
    let relative = photo.strip_prefix(root).unwrap_or_else(|_| {
        Path::new(
            photo
                .file_name()
                .unwrap_or_else(|| std::ffi::OsStr::new("photo")),
        )
    });
    originals_root(root).join(relative)
}

fn backup_original(root: &Path, photo: &Path) -> Result<(), String> {
    let backup = original_path(root, photo);
    if backup.exists() {
        return Ok(());
    }
    if let Some(parent) = backup.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            format!(
                "{}{error}",
                crate::i18n::t(
                    "原图备份目录创建失败：",
                    "Couldn't create the original backup folder: "
                )
            )
        })?;
    }
    std::fs::copy(photo, &backup).map(|_| ()).map_err(|error| {
        format!(
            "{}{error}",
            crate::i18n::t(
                "编辑前无法备份原图，已取消：",
                "Couldn't back up the original, edit cancelled: "
            )
        )
    })
}

/// 把备份复制回原路径。只覆盖编辑后的文件，不动备份本身。
fn restore_original(root: &Path, photo: &Path) -> Result<(), String> {
    let backup = original_path(root, photo);
    if !backup.exists() {
        return Err(
            crate::i18n::t("这张照片没有原图备份", "This photo has no original backup").to_string(),
        );
    }
    std::fs::copy(&backup, photo).map(|_| ()).map_err(|error| {
        format!(
            "{}{error}",
            crate::i18n::t("还原原图失败：", "Couldn't restore the original: ")
        )
    })
}

/// 可编辑位图的后缀 → `image` 编码器。GIF/WebP/BMP/TIFF 在 0.25 里都有编码器；
/// HEIC/RAW 不在 `image` 能力范围内，仍会明确报“不支持”，不假装成功。
fn edit_format(path: &Path) -> Option<::image::ImageFormat> {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_lowercase())
        .as_deref()
    {
        Some("png") => Some(::image::ImageFormat::Png),
        Some("jpg" | "jpeg") => Some(::image::ImageFormat::Jpeg),
        Some("gif") => Some(::image::ImageFormat::Gif),
        Some("webp") => Some(::image::ImageFormat::WebP),
        Some("bmp") => Some(::image::ImageFormat::Bmp),
        Some("tif" | "tiff") => Some(::image::ImageFormat::Tiff),
        _ => None,
    }
}

#[derive(Clone, Copy)]
enum EditOp {
    Rotate,
    Crop,
    Tune,
}

fn unsupported_format_message(op: EditOp, extension: &str) -> String {
    let (zh, en) = match op {
        EditOp::Rotate => (
            "只支持旋转 PNG / JPEG / GIF / WebP / BMP / TIFF，当前是「{}」",
            "Only PNG / JPEG / GIF / WebP / BMP / TIFF can be rotated; this is “{}”",
        ),
        EditOp::Crop => (
            "只支持裁剪 PNG / JPEG / GIF / WebP / BMP / TIFF，当前是「{}」",
            "Only PNG / JPEG / GIF / WebP / BMP / TIFF can be cropped; this is “{}”",
        ),
        EditOp::Tune => (
            "只支持调整 PNG / JPEG / GIF / WebP / BMP / TIFF，当前是「{}」",
            "Only PNG / JPEG / GIF / WebP / BMP / TIFF can be adjusted; this is “{}”",
        ),
    };
    crate::i18n::t_fmt(zh, en, &[extension.to_string()])
}

/// 原地旋转 90° 并写回。
fn rotate_file(path: &Path, clockwise: bool) -> Result<(), String> {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_lowercase())
        .unwrap_or_default();
    let Some(format) = edit_format(path) else {
        return Err(unsupported_format_message(EditOp::Rotate, &extension));
    };

    let picture = ::image::open(path).map_err(|error| {
        format!(
            "{}{error}",
            crate::i18n::t("图片读取失败：", "Couldn't read the image: ")
        )
    })?;
    let rotated = if clockwise {
        picture.rotate90()
    } else {
        picture.rotate270()
    };
    rotated.save_with_format(path, format).map_err(|error| {
        format!(
            "{}{error}",
            crate::i18n::t("图片写回失败：", "Couldn't write the image back: ")
        )
    })
}

/// 等比缩到 `max_w × max_h` 的盒子里。小图也放大到框内，否则 16×16 的图标
/// 放在 640 宽的预览区里根本找不到选框。
fn fit_size(iw: u32, ih: u32, max_w: f32, max_h: f32) -> (f32, f32) {
    if iw == 0 || ih == 0 {
        return (max_w, max_h);
    }
    let scale = (max_w / iw as f32).min(max_h / ih as f32);
    (
        (iw as f32 * scale).round().max(1.0),
        (ih as f32 * scale).round().max(1.0),
    )
}

/// 按下时按最近一次 hover 决定拖哪个角；不在角上但在框内 → 平移整框。
fn handle_at(rect: [f32; 4], x: f32, y: f32) -> Option<CropHandle> {
    let [x0, y0, x1, y1] = rect;
    let near = |cx: f32, cy: f32| (x - cx).abs() <= CROP_HANDLE && (y - cy).abs() <= CROP_HANDLE;
    if near(x0, y0) {
        Some(CropHandle::TopLeft)
    } else if near(x1, y0) {
        Some(CropHandle::TopRight)
    } else if near(x0, y1) {
        Some(CropHandle::BottomLeft)
    } else if near(x1, y1) {
        Some(CropHandle::BottomRight)
    } else if x > x0 && x < x1 && y > y0 && y < y1 {
        Some(CropHandle::Move)
    } else {
        None
    }
}

/// 拖角：被拖的那条边跟指针走，另一条边不动；小于 [`CROP_MIN`] 就顶住。
fn move_rect(rect: [f32; 4], handle: CropHandle, x: f32, y: f32) -> [f32; 4] {
    let [mut x0, mut y0, mut x1, mut y1] = rect;
    match handle {
        CropHandle::TopLeft => {
            x0 = x.min(x1 - CROP_MIN);
            y0 = y.min(y1 - CROP_MIN);
        }
        CropHandle::TopRight => {
            x1 = x.max(x0 + CROP_MIN);
            y0 = y.min(y1 - CROP_MIN);
        }
        CropHandle::BottomLeft => {
            x0 = x.min(x1 - CROP_MIN);
            y1 = y.max(y0 + CROP_MIN);
        }
        CropHandle::BottomRight => {
            x1 = x.max(x0 + CROP_MIN);
            y1 = y.max(y0 + CROP_MIN);
        }
        // 平移不经过这里：那要用前后两点的差（见 `shift_rect`）
        CropHandle::Move => {}
    }
    [
        x0.clamp(0.0, 1.0),
        y0.clamp(0.0, 1.0),
        x1.clamp(0.0, 1.0),
        y1.clamp(0.0, 1.0),
    ]
}

/// 平移整框：按指针位移走，撞到边就停，尺寸不变。
fn shift_rect(rect: [f32; 4], dx: f32, dy: f32) -> [f32; 4] {
    let [x0, y0, x1, y1] = rect;
    let width = x1 - x0;
    let height = y1 - y0;
    let nx = (x0 + dx).clamp(0.0, 1.0 - width);
    let ny = (y0 + dy).clamp(0.0, 1.0 - height);
    [nx, ny, nx + width, ny + height]
}

/// 归一化选框 → 像素矩形 `(x, y, w, h)`，至少 1×1。
fn crop_pixels(rect: [f32; 4], iw: u32, ih: u32) -> Option<(u32, u32, u32, u32)> {
    if iw == 0 || ih == 0 {
        return None;
    }
    let left = (rect[0] * iw as f32).round().clamp(0.0, (iw - 1) as f32) as u32;
    let top = (rect[1] * ih as f32).round().clamp(0.0, (ih - 1) as f32) as u32;
    let right = (rect[2] * iw as f32)
        .round()
        .clamp((left + 1) as f32, iw as f32) as u32;
    let bottom = (rect[3] * ih as f32)
        .round()
        .clamp((top + 1) as f32, ih as f32) as u32;
    Some((left, top, right - left, bottom - top))
}

/// 原地裁剪并写回。先写同名临时文件再 rename：中途失败不会留下半张图。
fn crop_file(path: &Path, x: u32, y: u32, width: u32, height: u32) -> Result<(), String> {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_lowercase())
        .unwrap_or_default();
    let Some(format) = edit_format(path) else {
        return Err(unsupported_format_message(EditOp::Crop, &extension));
    };

    let picture = ::image::open(path).map_err(|error| {
        format!(
            "{}{error}",
            crate::i18n::t("图片读取失败：", "Couldn't read the image: ")
        )
    })?;
    if width == 0
        || height == 0
        || x.saturating_add(width) > picture.width()
        || y.saturating_add(height) > picture.height()
    {
        return Err(
            crate::i18n::t("裁剪范围超出图片边界", "The crop area is outside the image")
                .to_string(),
        );
    }

    let cropped = picture.crop_imm(x, y, width, height);
    let temporary = path.with_extension("aqua-crop.tmp");
    cropped
        .save_with_format(&temporary, format)
        .map_err(|error| {
            format!(
                "{}{error}",
                crate::i18n::t("裁剪写回失败：", "Couldn't write the cropped image: ")
            )
        })?;
    std::fs::rename(&temporary, path).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        format!(
            "{}{error}",
            crate::i18n::t("裁剪写回失败：", "Couldn't write the cropped image: ")
        )
    })
}

/// 对原图应用参数并原地写回。和裁剪一样先写临时文件再 rename。
fn tune_file(path: &Path, tune: Adjustment) -> Result<(u32, u32), String> {
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_lowercase())
        .unwrap_or_default();
    let Some(format) = edit_format(path) else {
        return Err(unsupported_format_message(EditOp::Tune, &extension));
    };

    let picture = ::image::open(path).map_err(|error| {
        format!(
            "{}{error}",
            crate::i18n::t("图片读取失败：", "Couldn't read the image: ")
        )
    })?;
    let size = (picture.width(), picture.height());
    let tuned = tune_image(&picture.to_rgba8(), tune);
    // JPEG 编码器不接 RGBA；转回 RGB 再写，PNG 保留 alpha。
    let output = if matches!(format, ::image::ImageFormat::Jpeg) {
        let rgb = ::image::DynamicImage::ImageRgba8(tuned).to_rgb8();
        ::image::DynamicImage::ImageRgb8(rgb)
    } else {
        ::image::DynamicImage::ImageRgba8(tuned)
    };
    let temporary = path.with_extension("aqua-adjust.tmp");
    output
        .save_with_format(&temporary, format)
        .map_err(|error| {
            format!(
                "{}{error}",
                crate::i18n::t("调整写回失败：", "Couldn't write the adjusted image: ")
            )
        })?;
    std::fs::rename(&temporary, path).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        format!(
            "{}{error}",
            crate::i18n::t("调整写回失败：", "Couldn't write the adjusted image: ")
        )
    })?;
    Ok(size)
}

/// 剪贴板图片 → 当前相册里的 PNG，返回新路径。
fn save_clipboard_png(dir: &Path) -> Result<PathBuf, String> {
    use aqua_layer::ClipboardBackend;
    use iced::advanced::graphics::core::clipboard::{Content, Kind};

    let backend = crate::sysclip::SystemClipboard::new();
    let content = backend.read(Kind::Image).map_err(|error| {
        format!(
            "{}{error:?}",
            crate::i18n::t(
                "读取剪贴板图片失败：",
                "Couldn't read the clipboard image: "
            )
        )
    })?;
    let Content::Image(picture) = content else {
        return Err(
            crate::i18n::t("剪贴板里没有图片", "There's no image in the clipboard").to_string(),
        );
    };

    let width = picture.size.width;
    let height = picture.size.height;
    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(4);
    if width == 0 || height == 0 || picture.rgba.len() != expected {
        return Err(
            crate::i18n::t("剪贴板图片格式不对", "The clipboard image is malformed").to_string(),
        );
    }

    config::ensure_dir(dir).map_err(|error| {
        format!(
            "{}{error}",
            crate::i18n::t("相册目录创建失败：", "Couldn't create the album folder: ")
        )
    })?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let name = config::unique_name(
        dir,
        &format!("{}-{stamp}", crate::i18n::t("导入", "Imported")),
        Some("png"),
    );
    let path = dir.join(name);
    ::image::save_buffer(
        &path,
        &picture.rgba,
        width,
        height,
        ::image::ColorType::Rgba8,
    )
    .map_err(|error| {
        format!(
            "{}{error}",
            crate::i18n::t("图片保存失败：", "Couldn't save the image: ")
        )
    })?;
    Ok(path)
}

pub fn view<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;

    let button = |text: &'a str, message: Message| -> Element<'a, Message> {
        mouse_area(
            container(label(text, TextStyle::Body, aqua.palette.label))
                .padding(Padding {
                    top: 5.0,
                    right: 11.0,
                    bottom: 5.0,
                    left: 11.0,
                })
                .style(move |_theme| container::Style {
                    background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
                    border: aqua_ui::glass::rounded_corners(8.0, false),
                    ..container::Style::default()
                }),
        )
        .on_press(message)
        .el()
    };

    let visible = model.visible_indices();
    let mut title = column![
        label(model.title(), TextStyle::Title2, aqua.palette.label),
        label(
            crate::i18n::t_fmt(
                "{} 张 · {}",
                "{} photos · {}",
                &[visible.len().to_string(), model.dir.display().to_string()],
            ),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        ),
    ];
    if let Some(status) = &model.status {
        title = title.push(label(
            status.clone(),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        ));
    }

    let cropping = model.crop.is_some() && model.selected_path().is_some();
    let adjusting = model.adjust.is_some() && model.selected_path().is_some();

    let primary_button = |text: &'a str, message: Message| -> Element<'a, Message> {
        mouse_area(
            container(label(text, TextStyle::Body, aqua.palette.label_on_accent))
                .padding(Padding {
                    top: 5.0,
                    right: 11.0,
                    bottom: 5.0,
                    left: 11.0,
                })
                .style(move |_theme| container::Style {
                    background: Some(aqua_ui::glass::solid(aqua.palette.accent)),
                    border: aqua_ui::glass::rounded_corners(8.0, false),
                    ..container::Style::default()
                }),
        )
        .on_press(message)
        .el()
    };

    let actions: Element<'a, Message> = if cropping {
        row![
            button(
                crate::i18n::t("取消", "Cancel"),
                Message::Photos(id, Msg::CancelCrop),
            ),
            aqua_ui::gap(Length::Fill, Length::Shrink),
            primary_button(
                crate::i18n::t("裁剪", "Crop"),
                Message::Photos(id, Msg::CropApply),
            ),
        ]
        .spacing(6.0)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .el()
    } else if adjusting {
        row![
            button(
                crate::i18n::t("取消", "Cancel"),
                Message::Photos(id, Msg::CancelAdjust),
            ),
            aqua_ui::gap(Length::Fill, Length::Shrink),
            primary_button(
                crate::i18n::t("完成", "Done"),
                Message::Photos(id, Msg::AdjustApply),
            ),
        ]
        .spacing(6.0)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .el()
    } else {
        row![
            button(
                crate::i18n::t("另存副本", "Save Copy"),
                Message::Photos(id, Msg::SaveCopy),
            ),
            button(
                if model
                    .selected_path()
                    .is_some_and(|path| model.is_favorite(path))
                {
                    crate::i18n::t("取消收藏", "Unfavourite")
                } else {
                    crate::i18n::t("收藏", "Favourite")
                },
                Message::Photos(id, Msg::ToggleFavorite),
            ),
            button(
                if model
                    .selected_path()
                    .is_some_and(|path| model.is_hidden(path))
                {
                    crate::i18n::t("取消隐藏", "Unhide")
                } else {
                    crate::i18n::t("隐藏", "Hide")
                },
                Message::Photos(id, Msg::ToggleHidden),
            ),
            button(
                crate::i18n::t("幻灯片", "Slideshow"),
                Message::Photos(id, Msg::BeginSlideshow),
            ),
            button(
                crate::i18n::t("调整", "Adjust"),
                Message::Photos(id, Msg::BeginAdjust),
            ),
            button(
                crate::i18n::t("裁剪", "Crop"),
                Message::Photos(id, Msg::BeginCrop),
            ),
            button(
                crate::i18n::t("左转", "Rotate L"),
                Message::Photos(id, Msg::Rotate(false)),
            ),
            button(
                crate::i18n::t("右转", "Rotate R"),
                Message::Photos(id, Msg::Rotate(true)),
            ),
            button(
                crate::i18n::t("还原原图", "Restore"),
                Message::Photos(id, Msg::RestoreOriginal),
            ),
            button(
                crate::i18n::t("废纸篓", "Trash"),
                Message::Photos(id, Msg::TrashSelected),
            ),
            button(
                crate::i18n::t("导入…", "Import…"),
                Message::Photos(id, Msg::ImportFromFile),
            ),
            button(
                crate::i18n::t("剪贴板", "Clipboard"),
                Message::Photos(id, Msg::ImportClipboard),
            ),
            button(
                crate::i18n::t("刷新", "Refresh"),
                Message::Photos(id, Msg::Refresh),
            ),
        ]
        .spacing(6.0)
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .el()
    };

    let header = column![title, aqua_ui::gap(0.0, 8.0), actions].width(Length::Fill);

    let body: Element<'a, Message> = if cropping {
        crop_editor(app, model, id)
    } else if adjusting {
        adjust_editor(app, model, id)
    } else if let Some(error) = &model.error {
        empty_state(app, error.clone())
    } else {
        // 可见列表一次算齐：空判断和建格子用的是同一份，别每帧建两个 Vec。
        let visible = model.visible_indices();
        if visible.is_empty() {
            let message = match model.filter {
                ViewFilter::Favorites => crate::i18n::t(
                    "还没有收藏的照片。选中一张照片后点「收藏」。",
                    "No favourites yet. Select a photo and choose Favourite.",
                ),
                ViewFilter::Hidden => crate::i18n::t("没有被隐藏的照片。", "No hidden photos."),
                ViewFilter::All => crate::i18n::t(
                    "这里还没有图片。点「导入…」挑图片，或把图片放进「图片」文件夹。",
                    "There are no photos here yet. Click Import… to pick some, or put them in the Pictures folder.",
                ),
            };
            empty_state(app, message.to_string())
        } else {
            let mut rows: Vec<Element<'a, Message>> = Vec::new();
            // 只解码可视区那几行的缩略图（P0-3）：行本身还是全建，滚动条、
            // 滚动位置和键盘选中的行为都不变，只是没滚到的地方先不读盘。
            let window_height = app
                .windows
                .iter()
                .find(|window| window.id == id)
                .map(|window| (window.h - 140.0).max(200.0))
                .unwrap_or(700.0);
            let (decode_first, decode_end) = grid_window(
                visible.len().div_ceil(3),
                model.grid_scroll,
                model.grid_viewport,
                window_height,
            );
            // 首帧（还没收到滚动消息）同步解：开窗第一眼就得有图，不能先给
            // 一片灰块；之后滚动中新出现的格子交给后台，UI 线程不等解码。
            let eager = model.grid_viewport <= 0.0;
            // 上下各预取两行：1,000 张的图库滚起来时，下一屏多半已经解好了。
            let rows_total = visible.len().div_ceil(3);
            for row_index in decode_first.saturating_sub(GRID_PREFETCH)
                ..(decode_end + GRID_PREFETCH).min(rows_total)
            {
                if row_index >= decode_first && row_index < decode_end {
                    continue;
                }
                let from = (row_index * 3).min(visible.len());
                let to = (row_index * 3 + 3).min(visible.len());
                for index in &visible[from..to] {
                    crate::assets::thumb_prefetch(&model.images[*index].to_string_lossy(), 336, 192);
                }
            }
            for (row_index, chunk) in visible.chunks(3).enumerate() {
                let pick = if row_index < decode_first || row_index >= decode_end {
                    Pick::Skip
                } else if eager {
                    Pick::Sync
                } else {
                    Pick::Async
                };
                let cells: Vec<Element<'a, Message>> = chunk
                    .iter()
                    .map(|index| {
                        let path = &model.images[*index];
                        card(
                            app,
                            id,
                            *index,
                            path,
                            model.selected == Some(*index),
                            model.handles.get(path).cloned(),
                            model.is_favorite(path),
                            model.is_hidden(path),
                            pick,
                        )
                    })
                    .collect();
                rows.push(row(cells).spacing(12.0).width(Length::Fill).el());
            }

            scrollable(container(column(rows).spacing(12.0)).padding(Padding {
                top: 4.0,
                right: 2.0,
                bottom: 20.0,
                left: 2.0,
            }))
            .height(Length::Fill)
            .on_scroll(move |scroll| {
                Message::Photos(
                    id,
                    Msg::GridScrolled(
                        scroll.viewport.absolute_offset().y,
                        scroll.viewport.bounds.height,
                    ),
                )
            })
            .el()
        }
    };

    let content: Element<'a, Message> = if cropping || adjusting {
        body
    } else {
        row![album_sidebar(app, model, id), body]
            .spacing(18.0)
            .height(Length::Fill)
            .el()
    };

    let base = container(column![header, aqua_ui::gap(0.0, 16.0), content].padding(24.0))
        .width(Length::Fill)
        .height(Length::Fill)
        .el();

    if model.slideshow {
        return stack![base, slideshow_view(app, model, id)]
            .width(Length::Fill)
            .height(Length::Fill)
            .el();
    }

    if let Some(dialog) = &model.album_dialog {
        return stack![base, album_dialog_view(app, dialog, id)]
            .width(Length::Fill)
            .height(Length::Fill)
            .el();
    }

    if let Some(sheet) = &model.sheet {
        let sheet_view = sheet::view(app, sheet, id, move |msg| {
            Message::Photos(id, Msg::Sheet(msg))
        });
        return stack![base, sheet_view]
            .width(Length::Fill)
            .height(Length::Fill)
            .el();
    }

    base
}

/// 幻灯片：整窗压暗，只留当前照片、页码和上一张 / 下一张。
///
/// 自动播放由外壳的每秒 `Tick` 驱动（`Model::slideshow_tick`）：间隔 3 / 5 / 10 秒
/// 可切，末张循环回第一张，指针压在照片上时暂停。这样 Linux 真机（没有 iced
/// 运行时）和 Windows 预览壳走的是同一条计时路径。
fn slideshow_view<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let visible = model.visible_indices();
    let position = model
        .selected
        .and_then(|index| visible.iter().position(|visible| *visible == index))
        .unwrap_or(0);

    let picture: Element<'a, Message> = model
        .selected_path()
        .map(|path| {
            image(
                model
                    .handles
                    .get(path)
                    .cloned()
                    .unwrap_or_else(|| image::Handle::from_path(path)),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .content_fit(ContentFit::Contain)
            .el()
        })
        .unwrap_or_else(|| aqua_ui::gap(Length::Fill, Length::Fill).el());

    let circle = |text: &'a str, message: Message| -> Element<'a, Message> {
        mouse_area(
            container(label(text, TextStyle::Title3, Color::WHITE))
                .padding(Padding {
                    top: 6.0,
                    right: 14.0,
                    bottom: 6.0,
                    left: 14.0,
                })
                .style(move |_theme| container::Style {
                    background: Some(aqua_ui::glass::solid(Color::from_rgba(0.0, 0.0, 0.0, 0.5))),
                    border: aqua_ui::glass::rounded_corners(18.0, false),
                    ..container::Style::default()
                }),
        )
        .on_press(message)
        .interaction(mouse::Interaction::Pointer)
        .el()
    };

    let caption = model
        .selected_path()
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();

    let interval_chip = mouse_area(
        container(label(
            crate::i18n::t_fmt(
                "{} 秒",
                "{}s",
                &[format!("{}", model.slideshow_interval as u32)],
            ),
            TextStyle::Footnote,
            Color::WHITE,
        ))
        .padding(Padding {
            top: 6.0,
            right: 12.0,
            bottom: 6.0,
            left: 12.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(Color::from_rgba(0.0, 0.0, 0.0, 0.5))),
            border: aqua_ui::glass::rounded_corners(18.0, false),
            ..container::Style::default()
        }),
    )
    .on_press(Message::Photos(id, Msg::SlideshowInterval))
    .interaction(mouse::Interaction::Pointer)
    .el();

    let chrome = row![
        circle("‹", Message::Photos(id, Msg::SlideshowStep(-1))),
        label(
            format!("{} / {}", position + 1, visible.len()),
            TextStyle::Body,
            Color::WHITE,
        ),
        circle("›", Message::Photos(id, Msg::SlideshowStep(1))),
        interval_chip,
        aqua_ui::gap(Length::Fill, Length::Shrink),
        label(
            caption,
            TextStyle::Footnote,
            Color::from_rgba(1.0, 1.0, 1.0, 0.8)
        ),
        aqua_ui::gap(Length::Fill, Length::Shrink),
        circle(
            crate::i18n::t("结束", "Done"),
            Message::Photos(id, Msg::EndSlideshow),
        ),
    ]
    .spacing(10.0)
    .align_y(Alignment::Center)
    .width(Length::Fill);

    // 指针压在照片上就暂停计时（移开继续），和 macOS 的幻灯片一致。
    let picture = mouse_area(picture)
        .on_enter(Message::Photos(id, Msg::SlideshowHover(true)))
        .on_exit(Message::Photos(id, Msg::SlideshowHover(false)))
        .el();

    container(
        column![
            aqua_ui::gap(Length::Fixed(12.0), Length::Fixed(12.0)),
            container(chrome).padding(Padding {
                top: 0.0,
                right: 20.0,
                bottom: 8.0,
                left: 20.0,
            }),
            picture,
        ]
        .width(Length::Fill)
        .height(Length::Fill),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(Color::from_rgb8(8, 8, 10))),
        ..container::Style::default()
    })
    .el()
}

/// 裁剪模式：大图 + 半透明遮罩 + 四角把手。拖动全部由 `mouse_area::on_move`
/// 送进来（`on_press` 不带坐标，所以按下时用「最近一次 hover」判把手）。
fn crop_editor<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let Some(crop) = model.crop.as_ref() else {
        return empty_state(
            app,
            crate::i18n::t("没有可裁剪的图片", "There's no photo to crop").to_string(),
        );
    };
    let Some(path) = model.selected_path() else {
        return empty_state(
            app,
            crate::i18n::t("没有可裁剪的图片", "There's no photo to crop").to_string(),
        );
    };

    let (width, height) = fit_size(crop.size.0, crop.size.1, CROP_MAX_W, CROP_MAX_H);
    let picture = image(
        model
            .handles
            .get(path)
            .cloned()
            .unwrap_or_else(|| image::Handle::from_path(path)),
    )
    .width(Length::Fixed(width))
    .height(Length::Fixed(height))
    .content_fit(ContentFit::Fill);

    let overlay = canvas::Canvas::new(CropOverlay { rect: crop.rect })
        .width(Length::Fixed(width))
        .height(Length::Fixed(height));

    let hit = mouse_area(
        container(overlay)
            .width(Length::Fixed(width))
            .height(Length::Fixed(height)),
    )
    .on_move(move |point: Point| {
        Message::Photos(id, Msg::CropHover(point.x / width, point.y / height))
    })
    .on_press(Message::Photos(id, Msg::CropPress))
    .on_release(Message::Photos(id, Msg::CropRelease));

    // `Stack` 的子项必须同一类型：先都 `.el()` 成 `Element`，否则图片和鼠标区混不进去
    let stacked = container(
        Stack::with_children(vec![picture.el(), hit.el()])
            .width(Length::Fixed(width))
            .height(Length::Fixed(height)),
    )
    .width(Length::Fixed(width))
    .height(Length::Fixed(height));

    let hint = crate::i18n::t_fmt(
        "拖动四角改选框，框内拖动可平移 · 原图 {} × {}",
        "Drag a corner to resize, drag inside to move · source {} × {}",
        &[crop.size.0.to_string(), crop.size.1.to_string()],
    );

    container(
        column![
            stacked,
            aqua_ui::gap(0.0, 10.0),
            label(hint, TextStyle::Footnote, aqua.palette.label_secondary),
        ]
        .align_x(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .el()
}

/// 调整模式：左边大预览，右边是亮度 / 对比度 / 饱和度与滤镜。
fn adjust_editor<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let Some(adjust) = model.adjust.as_ref() else {
        return empty_state(
            app,
            crate::i18n::t("没有可调整的图片", "There's no photo to adjust").to_string(),
        );
    };

    let (width, height) = (adjust.preview_size.0 as f32, adjust.preview_size.1 as f32);
    let preview = image(adjust.preview.clone())
        .width(Length::Fixed(width))
        .height(Length::Fixed(height))
        .content_fit(ContentFit::Fill);

    let hint = crate::i18n::t_fmt(
        "预览 {} × {} · 原图 {} × {} · 「完成」写回原图",
        "Preview {} × {} · source {} × {} · Done writes it back",
        &[
            adjust.preview_size.0.to_string(),
            adjust.preview_size.1.to_string(),
            adjust.size.0.to_string(),
            adjust.size.1.to_string(),
        ],
    );

    let stage = container(
        column![
            preview,
            aqua_ui::gap(0.0, 10.0),
            label(hint, TextStyle::Footnote, aqua.palette.label_secondary),
        ]
        .align_x(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(Alignment::Center)
    .align_y(Alignment::Center);

    let inspector = container(column![
        label(
            crate::i18n::t("调整", "Adjust"),
            TextStyle::Title3,
            aqua.palette.label
        ),
        aqua_ui::gap(0.0, 12.0),
        adjust_slider(app, id, AdjustChannel::Brightness, adjust.tune.brightness,),
        aqua_ui::gap(0.0, 8.0),
        adjust_slider(app, id, AdjustChannel::Contrast, adjust.tune.contrast),
        aqua_ui::gap(0.0, 8.0),
        adjust_slider(app, id, AdjustChannel::Saturation, adjust.tune.saturation),
        aqua_ui::gap(0.0, 16.0),
        label(
            crate::i18n::t("滤镜", "Filter"),
            TextStyle::Title3,
            aqua.palette.label
        ),
        aqua_ui::gap(0.0, 8.0),
        filter_grid(app, id, adjust.tune.filter),
        aqua_ui::gap(Length::Fill, Length::Shrink),
        reset_button(app, id),
    ])
    .width(Length::Fixed(ADJUST_PANEL_W))
    .height(Length::Fill)
    .padding(14.0)
    .style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(aqua.palette.sidebar_bg)),
        border: aqua_ui::glass::rounded_corners(10.0, false),
        ..container::Style::default()
    });

    row![stage, inspector]
        .spacing(18.0)
        .height(Length::Fill)
        .el()
}

fn adjust_slider<'a>(
    app: &App,
    id: u64,
    channel: AdjustChannel,
    value: f32,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let shown = if value.abs() < 0.5 {
        "0".to_string()
    } else {
        format!("{value:+.0}")
    };

    let fill = aqua.palette.accent;
    let rest = aqua.palette.fill_primary;
    let edge = aqua.palette.control_border;
    let handle = if aqua.is_dark() {
        Color::from_rgba(1.0, 1.0, 1.0, 0.92)
    } else {
        Color::WHITE
    };

    let track = slider(-100.0..=100.0, value, move |new_value| {
        Message::Photos(id, Msg::AdjustChanged(channel, new_value))
    })
    .step(1.0)
    .height(18.0)
    .style(move |_theme, _status| slider::Style {
        rail: Rail {
            backgrounds: (iced::Background::Color(fill), iced::Background::Color(rest)),
            width: 5.0,
            border: iced::Border {
                color: Color::TRANSPARENT,
                width: 0.0,
                radius: 3.0.into(),
            },
        },
        handle: SliderHandle {
            shape: HandleShape::Circle { radius: 6.0 },
            background: iced::Background::Color(handle),
            border_width: 0.5,
            border_color: edge,
        },
    });

    column![
        row![
            label(channel.label(), TextStyle::Footnote, aqua.palette.label),
            aqua_ui::gap(Length::Fill, Length::Shrink),
            label(shown, TextStyle::Footnote, aqua.palette.label_secondary),
        ]
        .align_y(Alignment::Center),
        track,
    ]
    .spacing(2.0)
    .width(Length::Fill)
    .el()
}

fn filter_grid<'a>(app: &App, id: u64, current: Filter) -> Element<'a, Message> {
    let mut rows: Vec<Element<'a, Message>> = Vec::new();
    for chunk in Filter::ALL.chunks(3) {
        let cells: Vec<Element<'a, Message>> = chunk
            .iter()
            .map(|filter| filter_chip(app, id, *filter, current == *filter))
            .collect();
        rows.push(row(cells).spacing(5.0).width(Length::Fill).el());
    }
    column(rows).spacing(5.0).width(Length::Fill).el()
}

fn filter_chip<'a>(app: &App, id: u64, filter: Filter, selected: bool) -> Element<'a, Message> {
    let aqua = app.aqua;
    mouse_area(
        container(label(
            filter.label(),
            TextStyle::Footnote,
            if selected {
                aqua.palette.label_on_accent
            } else {
                aqua.palette.label
            },
        ))
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .padding(Padding {
            top: 5.0,
            right: 6.0,
            bottom: 5.0,
            left: 6.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(if selected {
                aqua.palette.accent
            } else {
                aqua.palette.fill_tertiary
            })),
            border: aqua_ui::glass::rounded_corners(8.0, false),
            ..container::Style::default()
        }),
    )
    .on_press(Message::Photos(id, Msg::AdjustFilter(filter)))
    .el()
}

fn reset_button<'a>(app: &App, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    mouse_area(
        container(label(
            crate::i18n::t("复位", "Reset"),
            TextStyle::Footnote,
            aqua.palette.label_secondary,
        ))
        .width(Length::Fill)
        .align_x(Alignment::Center)
        .padding(Padding {
            top: 6.0,
            right: 8.0,
            bottom: 6.0,
            left: 8.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
            border: aqua_ui::glass::rounded_corners(8.0, false),
            ..container::Style::default()
        }),
    )
    .on_press(Message::Photos(id, Msg::ResetAdjust))
    .el()
}

/// 裁剪切选框：只画（暗角 + 白边 + 三分线 + 四角方块），交互在 `mouse_area` 上。
struct CropOverlay {
    rect: [f32; 4],
}

impl<Message> canvas::Program<Message> for CropOverlay {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let (width, height) = (bounds.width, bounds.height);
        let [x0, y0, x1, y1] = self.rect;
        let left = x0 * width;
        let top = y0 * height;
        let right = x1 * width;
        let bottom = y1 * height;

        // 框外压暗：四条矩形（比「整块 + 挖洞」少一次 even-odd 填充）
        let dim = Color::from_rgba(0.0, 0.0, 0.0, 0.45);
        frame.fill_rectangle(Point::ORIGIN, Size::new(width, top.max(0.0)), dim);
        frame.fill_rectangle(
            Point::new(0.0, bottom),
            Size::new(width, (height - bottom).max(0.0)),
            dim,
        );
        frame.fill_rectangle(
            Point::new(0.0, top),
            Size::new(left.max(0.0), (bottom - top).max(0.0)),
            dim,
        );
        frame.fill_rectangle(
            Point::new(right, top),
            Size::new((width - right).max(0.0), (bottom - top).max(0.0)),
            dim,
        );

        let border = CanvasPath::rectangle(
            Point::new(left, top),
            Size::new((right - left).max(0.0), (bottom - top).max(0.0)),
        );
        frame.stroke(
            &border,
            Stroke::default().with_color(Color::WHITE).with_width(1.5),
        );

        // 三分线：构图时唯一有用的参考
        let thirds = Stroke::default()
            .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.35))
            .with_width(1.0);
        for step in 1..3 {
            let x = left + (right - left) * step as f32 / 3.0;
            frame.stroke(
                &CanvasPath::line(Point::new(x, top), Point::new(x, bottom)),
                thirds,
            );
            let y = top + (bottom - top) * step as f32 / 3.0;
            frame.stroke(
                &CanvasPath::line(Point::new(left, y), Point::new(right, y)),
                thirds,
            );
        }

        for (cx, cy) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
            let square = Rectangle::new(Point::new(cx - 4.0, cy - 4.0), Size::new(8.0, 8.0));
            frame.fill_rectangle(square.position(), square.size(), Color::WHITE);
            frame.stroke(
                &CanvasPath::rectangle(square.position(), square.size()),
                Stroke::default()
                    .with_color(Color::from_rgba(0.0, 0.0, 0.0, 0.5))
                    .with_width(1.0),
            );
        }

        vec![frame.into_geometry()]
    }
}

/// 侧栏：整个图库 + `~/Pictures` 下的一层相册目录。没有子目录时只显示图库。
fn album_sidebar<'a>(app: &App, model: &'a Model, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let mut items: Vec<Element<'a, Message>> = vec![album_row(
        app,
        id,
        crate::i18n::t("图库", "Library").to_string(),
        None,
        model.dir == model.root && model.filter == ViewFilter::All,
        model.drop_album.as_ref() == Some(&model.root),
    )];
    items.push(filter_row(
        app,
        id,
        crate::i18n::t("收藏", "Favourites").to_string(),
        ViewFilter::Favorites,
        model.filter == ViewFilter::Favorites,
    ));
    items.push(filter_row(
        app,
        id,
        crate::i18n::t("隐藏", "Hidden").to_string(),
        ViewFilter::Hidden,
        model.filter == ViewFilter::Hidden,
    ));
    items.push(aqua_ui::gap(0.0, 8.0));
    for album in &model.albums {
        let name = album
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        items.push(album_row(
            app,
            id,
            name,
            Some(album.clone()),
            model.dir == *album,
            model.drop_album.as_ref() == Some(album),
        ));
    }

    let mut rows = items;
    rows.push(aqua_ui::gap(0.0, 10.0));
    rows.push(
        mouse_area(
            container(
                row![
                    label("＋", TextStyle::Footnote, aqua.palette.accent),
                    label(
                        crate::i18n::t("新建相册", "New Album"),
                        TextStyle::Footnote,
                        aqua.palette.accent,
                    )
                ]
                .spacing(4.0)
                .align_y(Alignment::Center),
            )
            .padding(Padding {
                top: 4.0,
                right: 8.0,
                bottom: 4.0,
                left: 8.0,
            }),
        )
        .on_press(Message::Photos(id, Msg::NewAlbum))
        .el(),
    );
    if model.dir != model.root {
        let current = model.dir.clone();
        rows.push(
            row![
                mouse_area(label(
                    crate::i18n::t("重命名", "Rename"),
                    TextStyle::Footnote,
                    aqua.palette.label_secondary,
                ))
                .on_press(Message::Photos(id, Msg::RenameAlbum(current.clone())))
                .el(),
                aqua_ui::gap(10.0, 0.0),
                mouse_area(label(
                    crate::i18n::t("删除", "Delete"),
                    TextStyle::Footnote,
                    aqua.palette.red,
                ))
                .on_press(Message::Photos(id, Msg::DeleteAlbum(current)))
                .el(),
            ]
            .padding(Padding {
                top: 2.0,
                right: 8.0,
                bottom: 2.0,
                left: 10.0,
            })
            .el(),
        );
    }

    container(column(rows).spacing(2.0).width(Length::Fill))
        .width(Length::Fixed(156.0))
        .height(Length::Fill)
        .padding(Padding {
            top: 2.0,
            right: 4.0,
            bottom: 2.0,
            left: 0.0,
        })
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.sidebar_bg)),
            border: aqua_ui::glass::rounded_corners(10.0, false),
            ..container::Style::default()
        })
        .el()
}

fn filter_row<'a>(
    app: &App,
    id: u64,
    name: String,
    filter: ViewFilter,
    selected: bool,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let color = if selected {
        aqua.palette.accent
    } else {
        aqua.palette.label_secondary
    };
    mouse_area(
        container(label(name, TextStyle::Footnote, color))
            .width(Length::Fill)
            .padding(Padding {
                top: 5.0,
                right: 8.0,
                bottom: 5.0,
                left: 10.0,
            }),
    )
    .on_press(Message::Photos(id, Msg::SetFilter(filter)))
    .interaction(mouse::Interaction::Pointer)
    .el()
}

fn album_row<'a>(
    app: &App,
    id: u64,
    name: String,
    album: Option<PathBuf>,
    selected: bool,
    dropping: bool,
) -> Element<'a, Message> {
    let aqua = app.aqua;
    let color = if selected {
        aqua.palette.accent
    } else {
        aqua.palette.label_secondary
    };
    // 拖拽悬停：整行刷成强调色淡底 + 强调色描边，松手就落进这一行。
    let background = if dropping {
        Some(aqua_ui::glass::solid(Color {
            a: 0.18,
            ..aqua.palette.accent
        }))
    } else if selected {
        Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary))
    } else {
        None
    };
    let border = if dropping {
        iced::Border {
            color: aqua.palette.accent,
            width: 1.0,
            radius: 8.0.into(),
        }
    } else {
        aqua_ui::glass::rounded_corners(8.0, false)
    };
    let hover_album = album.clone();
    let context_album = album.clone();
    mouse_area(
        container(row![
            glyph::sym_sized(Sym::FOLDER, 14.0, 16.0, color),
            aqua_ui::gap(8.0, 0.0),
            label(name, TextStyle::Body, color),
        ])
        .width(Length::Fill)
        .padding(Padding {
            top: 6.0,
            right: 8.0,
            bottom: 6.0,
            left: 8.0,
        })
        .style(move |_theme| container::Style {
            background,
            border,
            ..container::Style::default()
        }),
    )
    .on_press(Message::Photos(id, Msg::OpenAlbum(album)))
    .on_right_press(Message::Photos(id, Msg::AlbumContext(context_album)))
    // 外部拖拽压到这一行：记住落点（只在真的在拖时 App 才会用）
    .on_enter(Message::Photos(
        id,
        Msg::AlbumDropHover(hover_album.clone()),
    ))
    .on_exit(Message::Photos(id, Msg::AlbumDropHover(None)))
    .interaction(mouse::Interaction::Pointer)
    .el()
}

/// 新建/重命名/删除相册的模态小面板。
fn album_dialog_view<'a>(app: &App, dialog: &'a AlbumDialog, id: u64) -> Element<'a, Message> {
    let aqua = app.aqua;
    let dim = container(iced::widget::Space::new())
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(Color::from_rgba(0.0, 0.0, 0.0, 0.22))),
            ..container::Style::default()
        });

    let title = if dialog.deleting {
        crate::i18n::t("删除相册", "Delete Album")
    } else if dialog.original.is_some() {
        crate::i18n::t("重命名相册", "Rename Album")
    } else {
        crate::i18n::t("新建相册", "New Album")
    };

    let mut children: Vec<Element<'a, Message>> =
        vec![label(title, TextStyle::Title3, aqua.palette.label).into()];

    if dialog.deleting {
        children.push(
            label(
                crate::i18n::t_fmt(
                    "「{}」和里面的照片会一起移到废纸篓。",
                    "“{}” and its photos will be moved to the Trash.",
                    &[dialog.name.clone()],
                ),
                TextStyle::Body,
                aqua.palette.label_secondary,
            )
            .into(),
        );
    } else {
        children.push(
            text_input(crate::i18n::t("相册名", "Album name"), &dialog.name)
                .on_input(move |name| Message::Photos(id, Msg::AlbumNameChanged(name)))
                .on_submit(Message::Photos(id, Msg::AlbumSave))
                .size(13.0)
                .padding(7.0)
                .id(format!("album-name-{id}"))
                .width(Length::Fill)
                .el(),
        );
    }

    let cancel = album_button(
        app,
        crate::i18n::t("取消", "Cancel"),
        false,
        Message::Photos(id, Msg::AlbumCancel),
    );
    let confirm = album_button(
        app,
        if dialog.deleting {
            crate::i18n::t("移到废纸篓", "Move to Trash")
        } else {
            crate::i18n::t("存储", "Save")
        },
        true,
        Message::Photos(id, Msg::AlbumSave),
    );
    children.push(
        row![aqua_ui::gap(Length::Fill, Length::Shrink), cancel, confirm]
            .spacing(8.0)
            .align_y(Alignment::Center)
            .el(),
    );

    let panel = container(column(children).spacing(10.0))
        .width(Length::Fixed(360.0))
        .padding(18.0)
        .style(move |_theme| container::Style {
            background: Some(aqua_ui::glass::solid(aqua.palette.content_bg)),
            border: iced::Border {
                color: aqua.palette.separator,
                width: 1.0,
                radius: 12.0.into(),
            },
            ..container::Style::default()
        });

    let centered = container(panel)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center);

    stack![dim, centered]
        .width(Length::Fill)
        .height(Length::Fill)
        .el()
}

fn album_button<'a>(
    app: &App,
    text: &'a str,
    primary: bool,
    message: Message,
) -> Element<'a, Message> {
    let aqua = app.aqua;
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
}

fn empty_state<'a>(app: &App, text: String) -> Element<'a, Message> {
    let aqua = app.aqua;
    container(
        column![
            glyph::sym_sized(Sym::GRID, 34.0, 46.0, aqua.palette.label_tertiary),
            aqua_ui::gap(0.0, 10.0),
            label(text, TextStyle::Body, aqua.palette.label_secondary),
        ]
        .align_x(Alignment::Center),
    )
    .width(Length::Fill)
    .height(Length::Fill)
    .align_x(Alignment::Center)
    .align_y(Alignment::Center)
    .el()
}

/// 网格这一帧要解码哪几行（左闭右开）。
///
/// 行本身照样全建（滚动条长度、滚动位置、键盘选中都不变），只有缩略图
/// 解码被限制在这个窗口里。首帧还没收到滚动消息时按窗口高度估一屏。
fn grid_window(rows: usize, offset: f32, viewport: f32, fallback: f32) -> (usize, usize) {
    if rows == 0 {
        return (0, 0);
    }
    let viewport = if viewport > 0.0 { viewport } else { fallback };
    let offset = offset.max(0.0).min((rows as f32 - 1.0) * GRID_ROW_STEP);
    let first = ((offset / GRID_ROW_STEP).floor() as usize).saturating_sub(GRID_OVERSCAN);
    let visible = (viewport / GRID_ROW_STEP).ceil() as usize + 1;
    let end = (first + visible + GRID_OVERSCAN * 2).min(rows);
    (first, end)
}

/// 这一格的缩略图怎么来。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pick {
    /// 还在视口外：不读盘，先留底色。
    Skip,
    /// 首屏：同步解（开窗第一眼就得有图）。
    Sync,
    /// 滚动中新出现的格子：只查缓存，缺的丢后台，先画占位。
    Async,
}

/// 一张照片卡片。`pick` 决定这一格的缩略图是同步解、异步等还是先不读。
fn card<'a>(
    app: &App,
    id: u64,
    index: usize,
    path: &Path,
    selected: bool,
    handle: Option<image::Handle>,
    favorite: bool,
    hidden: bool,
    pick: Pick,
) -> Element<'a, Message> {
    let aqua = app.aqua;

    let picture = |handle: image::Handle| -> Element<'a, Message> {
        image(handle)
            .width(Length::Fixed(CARD_W - 16.0))
            .height(Length::Fixed(96.0))
            .content_fit(ContentFit::Cover)
            .el()
    };

    // 已经解码好的（旋转过 / 打开过）直接用；否则按 `pick` 来：
    // 首屏同步、滚动中异步、视口外先不读（P0-3）。异步那档拿不到图就先画
    // 底色，后台解完会有一条 `Job::ThumbReady` 把这一屏标脏重画。
    let thumb: Element<'a, Message> = if let Some(handle) = handle {
        picture(handle)
    } else {
        let path_text = path.to_string_lossy();
        let resolved = match pick {
            Pick::Skip => None,
            Pick::Sync => Some(crate::assets::thumb_handle(&path_text, 336, 192)),
            Pick::Async => crate::assets::thumb_async(&path_text, 336, 192),
        };
        match resolved {
            Some(handle) => picture(handle),
            None => aqua_ui::gap(Length::Fill, Length::Fill),
        }
    };

    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default();
    // 收藏 / 隐藏直接标在文件名前，网格里一眼能看出来。
    let badge = match (favorite, hidden) {
        (true, true) => "★ ◌ ",
        (true, false) => "★ ",
        (false, true) => "◌ ",
        (false, false) => "",
    };
    let name = format!("{badge}{name}");

    let content = column![
        container(thumb)
            .width(Length::Fixed(CARD_W - 16.0))
            .height(Length::Fixed(96.0))
            .style(move |_theme| container::Style {
                background: Some(aqua_ui::glass::solid(aqua.palette.fill_tertiary)),
                border: aqua_ui::glass::rounded_corners(9.0, false),
                ..container::Style::default()
            }),
        aqua_ui::gap(0.0, 6.0),
        label(name, TextStyle::Footnote, aqua.palette.label),
    ]
    .width(Length::Fixed(CARD_W))
    .padding(8.0)
    .align_x(Alignment::Center);

    mouse_area(container(content).style(move |_theme| container::Style {
        background: Some(aqua_ui::glass::solid(if selected {
            aqua.palette.fill_secondary
        } else {
            aqua.palette.card_bg
        })),
        border: iced::Border {
            color: if selected {
                aqua.palette.accent
            } else {
                aqua.palette.separator
            },
            width: if selected { 2.0 } else { 1.0 },
            radius: 12.0.into(),
        },
        ..container::Style::default()
    }))
    .on_press(Message::Photos(id, Msg::Select(index)))
    .on_double_click(Message::Photos(id, Msg::Open(path.to_path_buf())))
    .el()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_are_filtered_by_extension() {
        let dir = std::env::temp_dir().join("aqua-de-photos-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.PNG"), b"x").unwrap();
        std::fs::write(dir.join("b.txt"), b"x").unwrap();
        std::fs::write(dir.join("c.jpeg"), b"x").unwrap();

        let read = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.is_file() && is_image(path))
            .count();
        assert_eq!(read, 2);
        assert!(is_image(Path::new("x.webp")));
        assert!(!is_image(Path::new("x.svg")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_grid_only_decodes_the_rows_near_the_viewport() {
        assert_eq!(grid_window(0, 0.0, 700.0, 700.0), (0, 0));

        // 没有滚动：只解码前几行（一屏 ≈ 5 行 + overscan）
        let (first, end) = grid_window(1000, 0.0, 700.0, 700.0);
        assert_eq!(first, 0);
        assert!(end <= 12, "首屏不能把整库都解码：{end}");

        // 滚到第 300 行：从第 298 行开始，窗口高度有限
        let (first, end) = grid_window(1000, 300.0 * GRID_ROW_STEP, 700.0, 700.0);
        assert_eq!(first, 300 - GRID_OVERSCAN);
        assert!(end < 320, "窗口不能无限大：{end}");

        // 滚到底：不越界
        let (first, end) = grid_window(10, 99999.0, 700.0, 700.0);
        assert_eq!(end, 10);
        assert!(first < 10);
    }

    #[test]
    fn albums_are_one_level_and_skip_hidden_folders() {
        let dir = std::env::temp_dir().join("aqua-de-photos-albums-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("旅行")).unwrap();
        std::fs::create_dir_all(dir.join("家庭")).unwrap();
        std::fs::create_dir_all(dir.join(".cache")).unwrap();
        std::fs::write(dir.join("not-a-folder.jpg"), b"x").unwrap();

        let albums = scan_albums(&dir);
        let names: Vec<String> = albums
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["家庭", "旅行"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn albums_can_be_created_renamed_and_trashed() {
        let dir = std::env::temp_dir().join("aqua-de-photos-album-edit-test");
        let trash = std::env::temp_dir().join("aqua-de-photos-album-trash-test");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&trash);
        std::fs::create_dir_all(&dir).unwrap();

        let mut model = model_for(&dir);
        model.new_album();
        if let Some(dialog) = model.album_dialog.as_mut() {
            dialog.name = "旅行".to_string();
        }
        assert!(model.album_save());
        assert!(dir.join("旅行").is_dir());
        assert_eq!(model.dir, dir.join("旅行"));

        model.rename_album(dir.join("旅行"));
        if let Some(dialog) = model.album_dialog.as_mut() {
            dialog.name = "假期".to_string();
        }
        assert!(model.album_save());
        assert!(!dir.join("旅行").exists());
        assert!(dir.join("假期").is_dir());
        assert_eq!(model.dir, dir.join("假期"));

        assert!(model.trash_album_into(&dir.join("假期"), &trash));
        assert!(!dir.join("假期").exists());
        assert!(trash.join("假期").is_dir());
        assert_eq!(model.dir, dir, "删掉当前相册要退回图库");

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&trash);
    }

    #[test]
    fn rotating_a_wide_png_swaps_its_dimensions() {
        let dir = std::env::temp_dir().join("aqua-de-photos-rotate-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("wide.png");
        // 2×1 的 PNG，转 90° 之后应该变成 1×2
        let rgba = [255, 0, 0, 255, 0, 255, 0, 255];
        ::image::save_buffer(&path, &rgba, 2, 1, ::image::ColorType::Rgba8).unwrap();

        rotate_file(&path, true).expect("PNG 应当能旋转");
        let picture = ::image::open(&path).unwrap();
        assert_eq!((picture.width(), picture.height()), (1, 2));

        rotate_file(&path, false).expect("逆时针转回来");
        let picture = ::image::open(&path).unwrap();
        assert_eq!((picture.width(), picture.height()), (2, 1));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotating_a_bmp_really_swaps_its_dimensions() {
        let dir = std::env::temp_dir().join("aqua-de-photos-rotate-bmp-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("wide.bmp");
        let rgba = [10, 20, 30, 255, 40, 50, 60, 255];
        ::image::save_buffer(&path, &rgba, 2, 1, ::image::ColorType::Rgba8).unwrap();

        rotate_file(&path, true).expect("BMP 现在应当能旋转");
        let picture = ::image::open(&path).unwrap();
        assert_eq!((picture.width(), picture.height()), (1, 2));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotating_an_unsupported_format_is_reported_not_faked() {
        let dir = std::env::temp_dir().join("aqua-de-photos-rotate-heic-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.heic");
        std::fs::write(&path, b"not a real bitmap").unwrap();
        let error = rotate_file(&path, true).expect_err("HEIC 不在支持范围");
        assert!(error.contains("PNG"), "错误要说明支持哪些格式：{error}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fit_size_keeps_the_aspect_inside_the_box() {
        // 宽图顶到宽度上限
        assert_eq!(fit_size(400, 200, 640.0, 400.0), (640.0, 320.0));
        // 高图顶到高度上限
        assert_eq!(fit_size(200, 400, 640.0, 400.0), (200.0, 400.0));
        // 小方图也放大（不然找不到四角的把手）
        assert_eq!(fit_size(16, 16, 640.0, 400.0), (400.0, 400.0));
        // 没有尺寸时不至于除零
        assert_eq!(fit_size(0, 0, 640.0, 400.0), (640.0, 400.0));
    }

    #[test]
    fn handles_are_picked_by_corner_and_inside_means_move() {
        let rect = [0.1, 0.1, 0.9, 0.9];
        assert_eq!(handle_at(rect, 0.1, 0.1), Some(CropHandle::TopLeft));
        assert_eq!(handle_at(rect, 0.9, 0.1), Some(CropHandle::TopRight));
        assert_eq!(handle_at(rect, 0.1, 0.9), Some(CropHandle::BottomLeft));
        assert_eq!(handle_at(rect, 0.9, 0.9), Some(CropHandle::BottomRight));
        assert_eq!(handle_at(rect, 0.5, 0.5), Some(CropHandle::Move));
        // 框外什么都不做
        assert_eq!(handle_at(rect, 0.02, 0.02), None);
        assert_eq!(handle_at(rect, 0.5, 0.98), None);
    }

    #[test]
    fn dragging_a_corner_stops_at_the_minimum_and_the_border() {
        let rect = [0.1, 0.1, 0.9, 0.9];
        // 右下角往回拖过头：不能越过最小边长
        let dragged = move_rect(rect, CropHandle::BottomRight, 0.1, 0.1);
        assert!(
            (dragged[2] - dragged[0] - CROP_MIN).abs() < 1e-6,
            "{dragged:?}"
        );
        assert!(
            (dragged[3] - dragged[1] - CROP_MIN).abs() < 1e-6,
            "{dragged:?}"
        );
        // 左上角拖到负坐标：夹在 0
        let dragged = move_rect(rect, CropHandle::TopLeft, -0.5, -0.5);
        assert_eq!((dragged[0], dragged[1]), (0.0, 0.0));
        // 只动被拖的那个角
        let dragged = move_rect(rect, CropHandle::TopLeft, 0.3, 0.2);
        assert_eq!((dragged[2], dragged[3]), (0.9, 0.9));
        assert!((dragged[0] - 0.3).abs() < 1e-6 && (dragged[1] - 0.2).abs() < 1e-6);
    }

    #[test]
    fn shifting_keeps_the_size_and_stops_at_the_edges() {
        let rect = [0.2, 0.2, 0.5, 0.5];
        let moved = shift_rect(rect, 0.1, -0.05);
        assert!((moved[0] - 0.3).abs() < 1e-6 && (moved[1] - 0.15).abs() < 1e-6);
        assert!((moved[2] - 0.6).abs() < 1e-6 && (moved[3] - 0.45).abs() < 1e-6);
        // 一路拖到右下：撞边后尺寸不变
        let moved = shift_rect(rect, 9.0, 9.0);
        assert!((moved[2] - 1.0).abs() < 1e-6 && (moved[3] - 1.0).abs() < 1e-6);
        assert!((moved[2] - moved[0] - 0.3).abs() < 1e-6);
        assert!((moved[3] - moved[1] - 0.3).abs() < 1e-6);
    }

    #[test]
    fn crop_pixels_rounds_and_never_leaves_the_image() {
        assert_eq!(
            crop_pixels([0.0, 0.0, 0.5, 0.5], 100, 80),
            Some((0, 0, 50, 40))
        );
        // 右下角贴边：不能算出越界的宽高
        let (x, y, width, height) = crop_pixels([0.99, 0.99, 1.0, 1.0], 10, 10).unwrap();
        assert_eq!((x, y), (9, 9));
        assert_eq!((width, height), (1, 1));
        assert_eq!(crop_pixels([0.0, 0.0, 1.0, 1.0], 0, 10), None);
    }

    #[test]
    fn cropping_a_png_really_cuts_pixels() {
        let dir = std::env::temp_dir().join("aqua-de-photos-crop-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("stripe.png");
        // 4×1：红 绿 蓝 白
        let rgba = [
            255, 0, 0, 255, //
            0, 255, 0, 255, //
            0, 0, 255, 255, //
            255, 255, 255, 255,
        ];
        ::image::save_buffer(&path, &rgba, 4, 1, ::image::ColorType::Rgba8).unwrap();

        // 只留中间两列（绿、蓝）
        crop_file(&path, 1, 0, 2, 1).expect("PNG 应当能裁剪");
        let picture = ::image::open(&path).unwrap();
        assert_eq!((picture.width(), picture.height()), (2, 1));
        let pixels = picture.to_rgba8();
        assert_eq!(pixels.get_pixel(0, 0).0, [0, 255, 0, 255]);
        assert_eq!(pixels.get_pixel(1, 0).0, [0, 0, 255, 255]);

        // 越界的范围要报错，而不是裁出一张空图
        assert!(crop_file(&path, 1, 0, 5, 1).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cropping_an_unsupported_format_is_reported_not_faked() {
        let dir = std::env::temp_dir().join("aqua-de-photos-crop-heic-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.heic");
        std::fs::write(&path, b"not a real bitmap").unwrap();
        let error = crop_file(&path, 0, 0, 1, 1).expect_err("HEIC 不在支持范围");
        assert!(error.contains("PNG"), "错误要说明支持哪些格式：{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_crop_writes_the_file_back_and_reports_the_new_size() {
        let dir = std::env::temp_dir().join("aqua-de-photos-apply-crop-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("wide.png");
        let rgba = vec![0u8; 4 * 2 * 4];
        ::image::save_buffer(&path, &rgba, 4, 2, ::image::ColorType::Rgba8).unwrap();

        let mut model = Model {
            root: dir.clone(),
            dir: dir.clone(),
            albums: Vec::new(),
            images: vec![path.clone()],
            selected: Some(0),
            error: None,
            status: None,
            handles: std::collections::HashMap::new(),
            crop: None,
            adjust: None,
            sheet: None,
            album_dialog: None,
            filter: ViewFilter::All,
            favorites: Vec::new(),
            hidden: Vec::new(),
            slideshow: false,
            slideshow_interval: SLIDESHOW_DEFAULT_SECS,
            slideshow_elapsed: 0.0,
            slideshow_hover: false,
            drop_album: None,
            grid_scroll: 0.0,
            grid_viewport: 0.0,
        };
        model.begin_crop();
        let crop = model.crop.as_mut().expect("进入裁剪模式");
        assert_eq!(crop.size, (4, 2));
        crop.rect = [0.0, 0.0, 0.5, 1.0];

        assert!(model.apply_crop());
        assert!(model.crop.is_none(), "裁完要退出裁剪模式");
        let picture = ::image::open(&path).unwrap();
        assert_eq!((picture.width(), picture.height()), (2, 2));
        assert!(
            model
                .status
                .as_deref()
                .is_some_and(|status| status.contains("2")),
            "状态要写清新尺寸：{:?}",
            model.status
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn trashing_moves_the_file_into_the_given_trash_folder() {
        let dir = std::env::temp_dir().join("aqua-de-photos-trash-test");
        let _ = std::fs::remove_dir_all(&dir);
        let trash = dir.join("trash");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("photo.png");
        std::fs::write(&path, b"pixels").unwrap();

        let mut model = Model {
            root: dir.clone(),
            dir: dir.clone(),
            albums: Vec::new(),
            images: vec![path.clone()],
            selected: Some(0),
            error: None,
            status: None,
            handles: std::collections::HashMap::new(),
            crop: None,
            adjust: None,
            sheet: None,
            album_dialog: None,
            filter: ViewFilter::All,
            favorites: Vec::new(),
            hidden: Vec::new(),
            slideshow: false,
            slideshow_interval: SLIDESHOW_DEFAULT_SECS,
            slideshow_elapsed: 0.0,
            slideshow_hover: false,
            drop_album: None,
            grid_scroll: 0.0,
            grid_viewport: 0.0,
        };
        assert!(model.trash_into(&path, &trash));
        assert!(!path.exists(), "原位置要消失");
        assert!(trash.join("photo.png").exists(), "文件要落进废纸篓");

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn model_for(dir: &Path) -> Model {
        Model {
            root: dir.to_path_buf(),
            dir: dir.to_path_buf(),
            albums: Vec::new(),
            images: Vec::new(),
            selected: None,
            error: None,
            status: None,
            handles: std::collections::HashMap::new(),
            crop: None,
            adjust: None,
            sheet: None,
            album_dialog: None,
            filter: ViewFilter::All,
            favorites: Vec::new(),
            hidden: Vec::new(),
            slideshow: false,
            slideshow_interval: SLIDESHOW_DEFAULT_SECS,
            slideshow_elapsed: 0.0,
            slideshow_hover: false,
            drop_album: None,
            grid_scroll: 0.0,
            grid_viewport: 0.0,
        }
    }

    /// 收藏 / 隐藏只影响列表，不碰文件；三档筛选各看各的。
    #[test]
    fn favourites_and_hidden_filter_the_grid() {
        let dir = std::env::temp_dir().join("aqua-de-photos-filter-test");
        let mut model = model_for(&dir);
        model.images = vec![dir.join("a.png"), dir.join("b.png"), dir.join("c.png")];
        model.favorites = vec![dir.join("a.png"), dir.join("c.png")];
        model.hidden = vec![dir.join("a.png")];

        assert_eq!(model.visible_indices(), vec![1, 2], "图库不含隐藏的照片");

        model.filter = ViewFilter::Favorites;
        assert_eq!(model.visible_indices(), vec![2], "收藏里也要排除隐藏的");

        model.filter = ViewFilter::Hidden;
        assert_eq!(model.visible_indices(), vec![0]);

        model.set_filter(ViewFilter::All);
        assert_eq!(model.selected, Some(1), "换筛选后选中要落到第一张可见的");
    }

    /// 幻灯片翻页只在可见照片之间走，末张循环回第一张（自动播放要能一直放）。
    #[test]
    fn slideshow_steps_within_visible_photos_and_loops() {
        let dir = std::env::temp_dir().join("aqua-de-photos-slideshow-test");
        let mut model = model_for(&dir);
        model.images = vec![dir.join("a.png"), dir.join("b.png"), dir.join("c.png")];
        model.hidden = vec![dir.join("b.png")];
        model.selected = Some(0);

        model.begin_slideshow();
        assert!(model.slideshow);

        model.slideshow_step(1);
        assert_eq!(model.selected, Some(2), "跳过隐藏的那张");

        model.slideshow_step(1);
        assert_eq!(model.selected, Some(0), "最后一张循环回第一张");

        model.slideshow_step(-1);
        assert_eq!(model.selected, Some(2), "第一张往前也回到最后一张");
    }

    /// 自动播放：间隔到点才翻页，悬停暂停，改间隔立即重新计时。
    #[test]
    fn slideshow_autoplay_honours_interval_and_hover() {
        let dir = std::env::temp_dir().join("aqua-de-photos-slideshow-timer-test");
        let mut model = model_for(&dir);
        model.images = vec![dir.join("a.png"), dir.join("b.png"), dir.join("c.png")];
        model.selected = Some(0);
        model.begin_slideshow();

        // 默认 5 秒：4 秒还不翻，第 5 秒翻
        for _ in 0..4 {
            assert!(!model.slideshow_tick(1.0));
        }
        assert_eq!(model.selected, Some(0));
        assert!(model.slideshow_tick(1.0));
        assert_eq!(model.selected, Some(1));

        // 悬停暂停：指针压着时计时不走
        model.set_slideshow_hover(true);
        for _ in 0..10 {
            assert!(!model.slideshow_tick(1.0));
        }
        assert_eq!(model.selected, Some(1), "悬停期间不翻页");
        model.set_slideshow_hover(false);

        // 连放到末尾后继续循环
        assert!(model.slideshow_tick(5.0));
        assert_eq!(model.selected, Some(2));
        assert!(model.slideshow_tick(5.0));
        assert_eq!(model.selected, Some(0), "末尾回到第一张");

        // 间隔切换：3 → 5 → 10 → 3，且重新计时
        assert_eq!(model.slideshow_interval, 5.0);
        model.cycle_slideshow_interval();
        assert_eq!(model.slideshow_interval, 10.0);
        model.cycle_slideshow_interval();
        assert_eq!(model.slideshow_interval, 3.0);
        assert_eq!(model.slideshow_elapsed, 0.0);
    }

    /// 另存副本写出一个新文件，原图保持不变。
    #[test]
    fn saving_a_copy_leaves_the_original_alone() {
        let dir = std::env::temp_dir().join("aqua-de-photos-copy-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("shot.png");
        std::fs::write(&path, b"original").unwrap();

        let mut model = model_for(&dir);
        model.images.push(path.clone());
        model.selected = Some(0);

        assert!(model.save_copy());
        let copy = dir.join("shot 副本.png");
        assert!(copy.exists(), "副本要写进同一目录");
        assert_eq!(std::fs::read(&copy).unwrap(), b"original");
        assert_eq!(std::fs::read(&path).unwrap(), b"original", "原图不能动");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn editing_backs_up_the_original_and_restores_it() {
        let dir = std::env::temp_dir().join("aqua-de-photos-original-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("wide.png");
        let rgba = [255, 0, 0, 255, 0, 255, 0, 255];
        ::image::save_buffer(&path, &rgba, 2, 1, ::image::ColorType::Rgba8).unwrap();

        let mut model = model_for(&dir);
        model.images.push(path.clone());
        model.selected = Some(0);

        assert!(
            model.rotate_selected(true),
            "旋转应当成功：{:?}",
            model.error
        );
        let backup = original_path(&dir, &path);
        assert!(backup.exists(), "第一次编辑前必须留下原图备份");

        let rotated = ::image::open(&path).unwrap();
        assert_eq!((rotated.width(), rotated.height()), (1, 2));

        assert!(model.restore_selected(), "有备份就应当能还原");
        let restored = ::image::open(&path).unwrap();
        assert_eq!(
            (restored.width(), restored.height()),
            (2, 1),
            "还原后应回到未旋转的尺寸"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn brightness_and_contrast_move_the_right_way() {
        let base = tune_pixel(100, 100, 100, Adjustment::default());
        assert_eq!(base, [100, 100, 100], "默认参数不能改像素");

        let brighter = tune_pixel(
            100,
            100,
            100,
            Adjustment {
                brightness: 20.0,
                ..Adjustment::default()
            },
        );
        assert!(brighter[0] > 120, "亮度 +20 应该明显变亮：{brighter:?}");

        let low = tune_pixel(
            64,
            64,
            64,
            Adjustment {
                contrast: 50.0,
                ..Adjustment::default()
            },
        );
        let high = tune_pixel(
            192,
            192,
            192,
            Adjustment {
                contrast: 50.0,
                ..Adjustment::default()
            },
        );
        assert!(low[0] < 64, "暗部要更暗：{low:?}");
        assert!(high[0] > 192, "亮部要更亮：{high:?}");
    }

    #[test]
    fn negative_hundred_saturation_is_exactly_gray() {
        let gray = tune_pixel(
            255,
            20,
            80,
            Adjustment {
                saturation: -100.0,
                ..Adjustment::default()
            },
        );
        assert_eq!(gray[0], gray[1]);
        assert_eq!(gray[1], gray[2]);
    }

    #[test]
    fn filters_tint_and_never_touch_alpha() {
        let warm = tune_pixel(
            128,
            128,
            128,
            Adjustment {
                filter: Filter::Warm,
                ..Adjustment::default()
            },
        );
        assert!(warm[0] > warm[2], "暖色要红多于蓝：{warm:?}");

        let cool = tune_pixel(
            128,
            128,
            128,
            Adjustment {
                filter: Filter::Cool,
                ..Adjustment::default()
            },
        );
        assert!(cool[2] > cool[0], "冷色要蓝多于红：{cool:?}");

        let source = ::image::RgbaImage::from_pixel(1, 1, ::image::Rgba([128, 128, 128, 77]));
        let alpha = tune_image(
            &source,
            Adjustment {
                filter: Filter::Sepia,
                ..Adjustment::default()
            },
        );
        assert_eq!(alpha.get_pixel(0, 0).0[3], 77, "alpha 必须原样保留");
    }

    #[test]
    fn preview_source_fits_the_box_and_keeps_the_ratio() {
        let dir = std::env::temp_dir().join("aqua-de-photos-adjust-preview-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("wide.png");
        let rgba = vec![128u8; 4 * 800 * 200];
        ::image::save_buffer(&path, &rgba, 800, 200, ::image::ColorType::Rgba8).unwrap();

        let (preview, size) = load_adjust_source(&path).expect("PNG 能读");
        assert_eq!(size, (800, 200));
        assert!(preview.width() <= ADJUST_MAX_W as u32);
        assert!(preview.height() <= ADJUST_MAX_H as u32);
        let ratio = preview.width() as f32 / preview.height() as f32;
        assert!(
            (ratio - 4.0).abs() < 0.05,
            "预览比例应保持 4:1，实际 {ratio}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn adjusting_writes_the_file_back_and_clears_the_mode() {
        let dir = std::env::temp_dir().join("aqua-de-photos-adjust-apply-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gray.png");
        let rgba = [
            100, 100, 100, 255, //
            200, 200, 200, 255,
        ];
        ::image::save_buffer(&path, &rgba, 2, 1, ::image::ColorType::Rgba8).unwrap();

        let mut model = model_for(&dir);
        model.images = vec![path.clone()];
        model.selected = Some(0);
        model.begin_adjust();
        assert!(model.adjust.is_some(), "应进入调整模式：{:?}", model.error);
        model.adjust_changed(AdjustChannel::Brightness, 10.0);
        assert!(model.apply_adjust());
        assert!(model.adjust.is_none(), "写回后退出调整模式");

        let picture = ::image::open(&path).unwrap().to_rgba8();
        assert!(
            picture.get_pixel(0, 0).0[0] > 100,
            "亮度 +10 后像素应变亮：{:?}",
            picture.get_pixel(0, 0)
        );
        assert!(
            model.status.as_deref().is_some_and(|s| s.contains("2 × 1")),
            "状态要写回尺寸：{:?}",
            model.status
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn adjusting_a_jpeg_writes_back_without_an_alpha_error() {
        let dir = std::env::temp_dir().join("aqua-de-photos-adjust-jpeg-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("photo.jpg");
        let rgb = vec![120u8; 3 * 8 * 8];
        ::image::save_buffer(&path, &rgb, 8, 8, ::image::ColorType::Rgb8).unwrap();

        let mut model = model_for(&dir);
        model.images = vec![path.clone()];
        model.selected = Some(0);
        model.begin_adjust();
        assert!(model.adjust.is_some(), "JPEG 应能进调整：{:?}", model.error);
        model.adjust_changed(AdjustChannel::Contrast, 8.0);
        assert!(
            model.apply_adjust(),
            "JPEG 写回不能报 RGBA 不支持：{:?}",
            model.error
        );

        let picture = ::image::open(&path).unwrap();
        assert_eq!((picture.width(), picture.height()), (8, 8));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn adjusting_an_unsupported_format_is_reported() {
        let dir = std::env::temp_dir().join("aqua-de-photos-adjust-heic-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("x.heic");
        std::fs::write(&path, b"not a bitmap").unwrap();

        let mut model = model_for(&dir);
        model.images = vec![path];
        model.selected = Some(0);
        model.begin_adjust();
        assert!(model.adjust.is_none());
        assert!(
            model.error.as_deref().is_some_and(|e| e.contains("PNG")),
            "错误要说明支持哪些格式：{:?}",
            model.error
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_import_sheet_only_lists_images_and_folders() {
        let dir = std::env::temp_dir().join("aqua-de-photos-sheet-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("旅行")).unwrap();
        std::fs::write(dir.join("a.png"), b"png").unwrap();
        std::fs::write(dir.join("b.txt"), b"txt").unwrap();
        std::fs::write(dir.join("c.jpg"), b"jpg").unwrap();

        let sheet = sheet::Sheet::open_matching(dir.clone(), IMAGE_EXTENSIONS);
        let names: Vec<String> = sheet.items.iter().map(|item| item.name.clone()).collect();
        assert_eq!(names, vec!["旅行", "a.png", "c.jpg"], "只列图片与文件夹");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn confirming_the_import_sheet_copies_the_photo_into_the_album() {
        let dir = std::env::temp_dir().join("aqua-de-photos-sheet-import-test");
        let source = dir.join("source");
        let album = dir.join("album");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&source).unwrap();
        std::fs::create_dir_all(&album).unwrap();
        let photo = source.join("海边.png");
        let rgba = [10, 20, 30, 255, 40, 50, 60, 255];
        ::image::save_buffer(&photo, &rgba, 2, 1, ::image::ColorType::Rgba8).unwrap();

        let mut model = model_for(&album);
        model.open_import_sheet();
        let sheet = model.sheet.as_mut().expect("打开导入面板");
        sheet.dir = source.clone();
        sheet.reload();
        let index = sheet
            .items
            .iter()
            .position(|item| item.name == "海边.png")
            .expect("面板里应有图片");
        sheet.select(index);
        assert!(model.sheet_message(sheet::Msg::Confirm));

        assert!(album.join("海边.png").exists(), "导入是复制进相册");
        assert!(photo.exists(), "源文件不能被搬走");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
