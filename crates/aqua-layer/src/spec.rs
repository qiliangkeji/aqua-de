//! 表面规格：与协议无关的纯数据。
//!
//! 这里是「外壳的哪一层、贴在哪个边、占多大、要不要独占区」的唯一真相，
//! 对应 `surface.rs` 上半部分。真正的 wayland 对象在
//! `wayland.rs` 里按这些字段去创建，所以本模块可以在任何平台编译与测试。

/// 挂在哪一层（对应 `zwlr_layer_shell_v1::layer`）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    /// 壁纸、桌面底图
    Background,
    /// 桌面图标一类
    Bottom,
    /// 菜单栏、Dock、通知（默认层）
    Top,
    /// 锁屏、Spotlight 这类要盖住一切的
    Overlay,
}

impl Layer {
    /// 协议里的枚举值：background=0, bottom=1, top=2, overlay=3
    pub const fn protocol_value(self) -> u32 {
        match self {
            Layer::Background => 0,
            Layer::Bottom => 1,
            Layer::Top => 2,
            Layer::Overlay => 3,
        }
    }
}

/// 贴边锚点。不依赖 bitflags crate，自己用一个 u8 位集。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Anchor(u8);

impl Anchor {
    pub const NONE: Anchor = Anchor(0);
    pub const TOP: Anchor = Anchor(1 << 0);
    pub const BOTTOM: Anchor = Anchor(1 << 1);
    pub const LEFT: Anchor = Anchor(1 << 2);
    pub const RIGHT: Anchor = Anchor(1 << 3);

    pub const fn union(self, other: Anchor) -> Anchor {
        Anchor(self.0 | other.0)
    }

    pub const fn contains(self, other: Anchor) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    /// 水平方向两侧都贴住：意味着要横向铺满（宽度由合成器决定）
    pub const fn stretches_horizontally(self) -> bool {
        self.contains(Anchor::LEFT) && self.contains(Anchor::RIGHT)
    }

    /// 竖直方向两侧都贴住：意味着要纵向铺满
    pub const fn stretches_vertically(self) -> bool {
        self.contains(Anchor::TOP) && self.contains(Anchor::BOTTOM)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// 四边留白（逻辑像素，协议单位就是逻辑像素）
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Margins {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

impl Margins {
    pub const ZERO: Margins = Margins {
        top: 0,
        right: 0,
        bottom: 0,
        left: 0,
    };

    pub const fn all(value: i32) -> Self {
        Self {
            top: value,
            right: value,
            bottom: value,
            left: value,
        }
    }

    pub const fn symmetric(horizontal: i32, vertical: i32) -> Self {
        Self {
            top: vertical,
            right: horizontal,
            bottom: vertical,
            left: horizontal,
        }
    }
}

/// 独占区：影响其他窗口的最大化区域
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exclusive {
    /// 不占位（浮层一律用它）
    Ignore,
    /// 独占 `px` 高/宽（菜单栏、Dock）
    Zone(i32),
}

impl Exclusive {
    /// 协议里的取值：-1 = ignore，>=0 = 具体像素
    pub const fn protocol_value(self) -> i32 {
        match self {
            Exclusive::Ignore => -1,
            Exclusive::Zone(px) => px,
        }
    }
}

/// 键盘交互三态
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyboardInteractivity {
    None,
    OnDemand,
    Exclusive,
}

impl KeyboardInteractivity {
    pub const fn protocol_value(self) -> u32 {
        match self {
            KeyboardInteractivity::None => 0,
            KeyboardInteractivity::OnDemand => 1,
            KeyboardInteractivity::Exclusive => 2,
        }
    }
}

/// 一个 layer surface 的完整规格
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceSpec {
    /// 给合成器看的名字（`zwlr_layer_surface_v1::set_namespace`），
    /// 规则、调试、`niri msg` 都靠它认人
    pub namespace: String,
    pub layer: Layer,
    pub anchor: Anchor,
    pub margins: Margins,
    pub exclusive: Exclusive,
    pub keyboard: KeyboardInteractivity,
    /// `None` = 交给合成器按 anchor 决定；`Some` = 固定尺寸
    pub size: Option<(u32, u32)>,
    /// 挂到哪块输出上（按 `wl_output` 的 name，比如 `Virtual-1`）。
    ///
    /// `None` = 不指定，合成器把自己挑一块（niri 挑当前焦点那块）。
    /// 多屏时**必须**指定：菜单栏、壁纸这类每屏一张的表面要是都不指定，
    /// 它们会全挤到同一块输出上，另一块屏幕就只剩黑底。
    pub output: Option<String>,
}

impl SurfaceSpec {
    /// 全屏、不吃输入、不占位：壁纸层
    pub fn wallpaper(namespace: impl Into<String>) -> Self {
        Self {
            namespace: namespace.into(),
            layer: Layer::Background,
            anchor: Anchor::TOP
                .union(Anchor::BOTTOM)
                .union(Anchor::LEFT)
                .union(Anchor::RIGHT),
            margins: Margins::ZERO,
            exclusive: Exclusive::Ignore,
            keyboard: KeyboardInteractivity::None,
            size: None,
            output: None,
        }
    }

    /// 贴顶的通栏条（菜单栏）：高度固定，独占同名高度
    pub fn top_bar(namespace: impl Into<String>, height: u32) -> Self {
        Self {
            namespace: namespace.into(),
            layer: Layer::Top,
            anchor: Anchor::TOP.union(Anchor::LEFT).union(Anchor::RIGHT),
            margins: Margins::ZERO,
            exclusive: Exclusive::Zone(height as i32),
            keyboard: KeyboardInteractivity::OnDemand,
            size: Some((0, height)),
            output: None,
        }
    }

    /// 贴底的居中小条（Dock）：宽度固定、底部留白、独占「高度 + 留白」
    pub fn bottom_dock(namespace: impl Into<String>, width: u32, height: u32, gap: i32) -> Self {
        Self {
            namespace: namespace.into(),
            layer: Layer::Top,
            anchor: Anchor::BOTTOM,
            margins: Margins {
                top: 0,
                right: 0,
                bottom: gap,
                left: 0,
            },
            exclusive: Exclusive::Zone(height as i32 + gap),
            keyboard: KeyboardInteractivity::OnDemand,
            size: Some((width, height)),
            output: None,
        }
    }

    /// 浮层（菜单、通知、Spotlight）：不占位、要键盘
    pub fn popup(namespace: impl Into<String>, width: u32, height: u32) -> Self {
        Self {
            namespace: namespace.into(),
            layer: Layer::Overlay,
            anchor: Anchor::TOP,
            margins: Margins::ZERO,
            exclusive: Exclusive::Ignore,
            keyboard: KeyboardInteractivity::Exclusive,
            size: Some((width, height)),
            output: None,
        }
    }

    /// 首个 configure 之前不能 attach buffer。
    /// 这里给出「期望尺寸」，真正的尺寸以合成为准。
    pub fn requested_size(&self) -> Option<(u32, u32)> {
        self.size
    }

    /// 规格变了要不要重新 map：键盘交互三态只能靠 unmap→map 切换。
    pub fn needs_remap_from(&self, other: &SurfaceSpec) -> bool {
        // 输出也算：`wl_layer_surface.set_output` 只在 map 之前有效，
        // 映射好之后想把一块表面挪到另一块屏幕，只能拆了重建。
        self.keyboard != other.keyboard || self.output != other.output
    }

    /// 独占区变了要不要重新 commit 让合成器重排。
    pub fn needs_relayout_from(&self, other: &SurfaceSpec) -> bool {
        self.exclusive != other.exclusive
            || self.anchor != other.anchor
            || self.margins != other.margins
            || self.size != other.size
    }
}

/// `wp_fractional_scale_v1.preferred_scale` → 渲染倍率。
///
/// 单位是 120 分之一（120 = 1.0x，180 = 1.5x）。夹在 1.0..=3.0：
/// 小于 1 的缩放没意义（合成器自己会缩），超过 3 倍在 4K 屏上就是 8K 渲染，
/// 纯 CPU 光栅化扛不住。
pub fn scale_factor(preferred: u32) -> f32 {
    if preferred == 0 {
        return 1.0;
    }
    (preferred as f32 / 120.0).clamp(1.0, 3.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchor_bits_match_protocol_order() {
        // 协议顺序：top=1, bottom=2, left=4, right=8
        assert_eq!(Anchor::TOP.bits(), 1);
        assert_eq!(Anchor::BOTTOM.bits(), 2);
        assert_eq!(Anchor::LEFT.bits(), 4);
        assert_eq!(Anchor::RIGHT.bits(), 8);
    }

    #[test]
    fn stretching_needs_both_sides() {
        let both = Anchor::LEFT.union(Anchor::RIGHT);
        assert!(both.stretches_horizontally());
        assert!(!Anchor::LEFT.stretches_horizontally());

        let vertical = Anchor::TOP.union(Anchor::BOTTOM);
        assert!(vertical.stretches_vertically());
    }

    #[test]
    fn exclusive_zone_protocol_values() {
        assert_eq!(Exclusive::Ignore.protocol_value(), -1);
        assert_eq!(Exclusive::Zone(34).protocol_value(), 34);
    }

    #[test]
    fn menubar_dock_popup_specs_are_sane() {
        let bar = SurfaceSpec::top_bar("aqua-menubar", 34);
        assert_eq!(bar.layer, Layer::Top);
        assert!(bar.anchor.stretches_horizontally());
        assert_eq!(bar.exclusive, Exclusive::Zone(34));
        assert_eq!(bar.size, Some((0, 34)), "0 表示宽度交给合成器");

        let dock = SurfaceSpec::bottom_dock("aqua-dock", 1152, 55, 4);
        assert_eq!(dock.exclusive, Exclusive::Zone(59), "56 高 + 4 底边");
        assert!(dock.anchor.contains(Anchor::BOTTOM));

        let popup = SurfaceSpec::popup("aqua-spotlight", 680, 300);
        assert_eq!(popup.layer, Layer::Overlay);
        assert_eq!(popup.keyboard, KeyboardInteractivity::Exclusive);
        assert_eq!(popup.exclusive, Exclusive::Ignore);
    }

    #[test]
    fn fractional_scale_is_120ths_and_clamped() {
        assert_eq!(scale_factor(120), 1.0);
        assert_eq!(scale_factor(150), 1.25);
        assert_eq!(scale_factor(180), 1.5);
        assert_eq!(scale_factor(240), 2.0);
        assert_eq!(scale_factor(360), 3.0);
        assert_eq!(scale_factor(480), 3.0, "4x 屏也最多按 3x 画");
        assert_eq!(scale_factor(0), 1.0, "没报过就按逻辑像素画");
    }

    #[test]
    fn remap_rules_follow_the_six_pitfalls() {
        let a = SurfaceSpec::top_bar("aqua-menubar", 34);
        let mut b = a.clone();
        b.keyboard = KeyboardInteractivity::Exclusive;
        assert!(a.needs_remap_from(&b), "键盘交互变化必须重新 map");
        assert!(!a.needs_relayout_from(&b));

        let mut c = a.clone();
        c.exclusive = Exclusive::Zone(40);
        assert!(a.needs_relayout_from(&c), "独占区变化要重新 commit");
        assert!(!a.needs_remap_from(&c));
    }

    /// 换输出只能拆了重建：`set_output` 在 map 之前才有效。
    #[test]
    fn moving_a_surface_to_another_output_forces_a_remap() {
        let main = SurfaceSpec::top_bar("aqua-menubar", 34);
        assert_eq!(main.output, None, "默认交给合成器挑输出");

        let mut second = main.clone();
        second.output = Some("HDMI-A-1".into());
        assert!(main.needs_remap_from(&second), "换了输出必须重新 map");

        let mut same = second.clone();
        same.size = Some((1280, 34));
        assert!(!second.needs_remap_from(&same), "同一个输出上改宽度不用重建");
        assert!(second.needs_relayout_from(&same));
    }
}
