//! 符号字形（`Sym`）。
//!
//! 名字取 `Sym` 而不是 `Glyph`，是为了和 [`crate::icons::Glyph`]（canvas 矢量图标）
//! 区分开——两者在同一个视图里经常一起用。
//!
//! **画法只有一种：canvas 矢量**（`crate::icons`）。
//! 早先这里走的是「系统符号字体」——`Font::with_family("Segoe Fluent Icons")`，
//! 再喂一个私用区码位。Windows 上确实好看，可 Linux 上根本没有这个字体，
//! 那些字符就整片渲染成豆腐块方框（真机上 Finder 侧栏的文件夹、设置页的分页图标、
//! 控制中心的月亮/亮度全是白框）。现在 `Sym` 只是一张码位到矢量的对照表，
//! 任何系统、任何 DPI 都画得出来。

use iced::{Color, Element};

use crate::icons::{self, Glyph};

/// 取字形。保留原来的「一个码位」的形状，调用点不用改。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sym(pub char);

impl Sym {
    /// 侧栏：最近使用
    pub const CLOCK: Sym = Sym('\u{E823}');
    /// 侧栏：共享
    pub const SHARED: Sym = Sym('\u{E72D}');
    /// 侧栏：桌面
    pub const DESKTOP: Sym = Sym('\u{E7F4}');
    /// 侧栏：文稿
    pub const DOCUMENTS: Sym = Sym('\u{E8A5}');
    /// 侧栏：下载
    pub const DOWNLOAD: Sym = Sym('\u{E896}');
    /// 侧栏：云盘
    pub const CLOUD: Sym = Sym('\u{E753}');
    /// 侧栏：个人目录
    pub const HOME: Sym = Sym('\u{E80F}');
    /// 侧栏：网络
    pub const NETWORK: Sym = Sym('\u{E968}');
    /// 侧栏：废纸篓
    pub const TRASH: Sym = Sym('\u{E74D}');
    /// 侧栏：标签
    pub const TAG: Sym = Sym('\u{E8EC}');
    /// 侧栏：文件夹
    pub const FOLDER: Sym = Sym('\u{E8B7}');

    pub const CHEVRON_DOWN: Sym = Sym('\u{E70D}');
    pub const CHEVRON_RIGHT: Sym = Sym('\u{E76C}');
    pub const SEARCH: Sym = Sym('\u{E721}');
    pub const SETTINGS: Sym = Sym('\u{E713}');
    pub const PLAY: Sym = Sym('\u{E768}');
    pub const PAUSE: Sym = Sym('\u{E769}');
    pub const WIFI: Sym = Sym('\u{E701}');
    pub const BLUETOOTH: Sym = Sym('\u{E702}');
    pub const VOLUME: Sym = Sym('\u{E767}');
    pub const BRIGHTNESS: Sym = Sym('\u{E706}');
    pub const MOON: Sym = Sym('\u{E708}');
    pub const AIRDROP: Sym = Sym('\u{E7F8}');
    pub const BATTERY: Sym = Sym('\u{E83F}');
    pub const LOCK: Sym = Sym('\u{E72E}');
    pub const USER: Sym = Sym('\u{E77B}');
    pub const GRID: Sym = Sym('\u{E80A}');
    pub const DOT: Sym = Sym('\u{E915}');
    /// Finder 侧栏：推出外接卷
    pub const EJECT: Sym = Sym('\u{E7F9}');

    /// 这张码位对应的矢量图标（唯一的一处对照表）
    pub fn glyph(self) -> Glyph {
        match self.0 {
            '\u{E823}' => Glyph::Clock,
            '\u{E72D}' => Glyph::Shared,
            '\u{E7F4}' => Glyph::Desktop,
            '\u{E8A5}' => Glyph::Documents,
            '\u{E896}' => Glyph::Download,
            '\u{E753}' => Glyph::Cloud,
            '\u{E80F}' => Glyph::Home,
            '\u{E968}' => Glyph::Network,
            '\u{E74D}' => Glyph::Trash,
            '\u{E8EC}' => Glyph::Tag,
            '\u{E8B7}' => Glyph::Folder,
            '\u{E70D}' => Glyph::ChevronDown,
            '\u{E76C}' => Glyph::ChevronRight,
            '\u{E721}' => Glyph::Search,
            '\u{E713}' => Glyph::Gear,
            '\u{E768}' => Glyph::Play,
            '\u{E769}' => Glyph::Pause,
            '\u{E701}' => Glyph::Wifi,
            '\u{E702}' => Glyph::Bluetooth,
            '\u{E767}' => Glyph::Speaker,
            '\u{E706}' => Glyph::Sun,
            '\u{E708}' => Glyph::Moon,
            '\u{E7F8}' => Glyph::Airdrop,
            '\u{E83F}' => Glyph::Battery,
            '\u{E72E}' => Glyph::Lock,
            '\u{E77B}' => Glyph::User,
            '\u{E80A}' => Glyph::Grid,
            '\u{E915}' => Glyph::Dot,
            '\u{E7F9}' => Glyph::Eject,
            // 没登记的码位：画一个实心点，别留一块空白
            _ => Glyph::Dot,
        }
    }
}

/// 渲染一个符号，尺寸 = 字号。
pub fn sym<'a, Message: 'a>(kind: Sym, size: f32, color: Color) -> Element<'a, Message> {
    icons::icon(kind.glyph(), size, color)
}

/// 渲染符号并指定外框尺寸，用于严格对齐设计稿的 16×16 状态图标。
pub fn sym_sized<'a, Message: 'a>(
    kind: Sym,
    size: f32,
    box_size: f32,
    color: Color,
) -> Element<'a, Message> {
    icons::icon_boxed(kind.glyph(), size, box_size, color)
}

pub const FLUENT: &str = "";

#[cfg(test)]
mod tests {
    use super::*;

    /// 每个常量都要落到一个**真实的**矢量图标上。
    ///
    /// 以前这里是字体码位，Linux 上缺字体就变方框；现在换成矢量之后，
    /// 唯一的坑是「表里漏了一条，全落到兜底的圆点上」——所以逐个查一遍。
    #[test]
    fn every_symbol_maps_to_its_own_glyph() {
        let all = [
            (Sym::CLOCK, Glyph::Clock),
            (Sym::SHARED, Glyph::Shared),
            (Sym::DESKTOP, Glyph::Desktop),
            (Sym::DOCUMENTS, Glyph::Documents),
            (Sym::DOWNLOAD, Glyph::Download),
            (Sym::CLOUD, Glyph::Cloud),
            (Sym::HOME, Glyph::Home),
            (Sym::NETWORK, Glyph::Network),
            (Sym::TRASH, Glyph::Trash),
            (Sym::TAG, Glyph::Tag),
            (Sym::FOLDER, Glyph::Folder),
            (Sym::CHEVRON_DOWN, Glyph::ChevronDown),
            (Sym::CHEVRON_RIGHT, Glyph::ChevronRight),
            (Sym::SEARCH, Glyph::Search),
            (Sym::SETTINGS, Glyph::Gear),
            (Sym::PLAY, Glyph::Play),
            (Sym::PAUSE, Glyph::Pause),
            (Sym::WIFI, Glyph::Wifi),
            (Sym::BLUETOOTH, Glyph::Bluetooth),
            (Sym::VOLUME, Glyph::Speaker),
            (Sym::BRIGHTNESS, Glyph::Sun),
            (Sym::MOON, Glyph::Moon),
            (Sym::AIRDROP, Glyph::Airdrop),
            (Sym::BATTERY, Glyph::Battery),
            (Sym::LOCK, Glyph::Lock),
            (Sym::USER, Glyph::User),
            (Sym::GRID, Glyph::Grid),
            (Sym::DOT, Glyph::Dot),
            (Sym::EJECT, Glyph::Eject),
        ];

        for (sym, glyph) in all {
            assert_eq!(sym.glyph(), glyph, "{sym:?} 的矢量图标对不上");
        }
    }
}
