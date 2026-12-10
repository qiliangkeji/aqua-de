pub mod glass;
pub mod glyph;
pub mod icons;

/// 键盘焦点环：全系统只从这里取描边。
///
/// 自绘控件（菜单栏标题、状态格、Dock 图标、启动台格子、访达行）都能用，
/// 好处是「焦点在哪」长得一样：2px 强调色、圆角跟控件一致。菜单里的选中行
/// 是整块强调色，不用这个环（两圈会互相打架）；需要时传 `focused = false`。
pub mod focus {
    use aqua_theme::{Aqua, metrics};
    use iced::{Border, Color};

    /// 焦点环描边。未聚焦时返回同圆角的透明描边，方便直接塞进现有 `Border`。
    pub fn ring(aqua: Aqua, radius: f32, focused: bool) -> Border {
        Border {
            color: if focused {
                aqua.palette.focus_ring
            } else {
                Color::TRANSPARENT
            },
            width: if focused { metrics::FOCUS_RING } else { 0.0 },
            radius: radius.into(),
        }
    }
}

pub use aqua_theme as theme;

use aqua_theme::TextStyle;
use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Tree, tree};
use iced::advanced::{Shell, Widget, overlay, renderer};
use iced::widget::scrollable::{Direction, Scrollbar};
use iced::widget::{container, scrollable, text};
use iced::{Color, Element, Event, Length, Rectangle, Size, Vector, mouse};

pub trait IntoElement<'a, Message>: Sized {
    fn el(self) -> Element<'a, Message>;
}

impl<'a, Message, W> IntoElement<'a, Message> for W
where
    W: Widget<Message, iced::Theme, iced::Renderer> + 'a,
{
    fn el(self) -> Element<'a, Message> {
        self._boxed()
    }
}

/// 文本节点，按 Pixso 的 `Text Styles` 字号/行高/字重输出。
pub fn label<'a, Message: 'a>(
    content: impl text::IntoFragment<'a>,
    style: TextStyle,
    color: Color,
) -> Element<'a, Message> {
    let (size, line_height, weight) = style.spec();
    let font = iced::Font {
        weight,
        ..style.font()
    };

    text(content)
        .size(size)
        // iced 的 `line_height(f32)` 是「字号的倍数」，这里把设计稿的绝对行高换算成倍数
        .line_height(line_height / size)
        .font(font)
        .color(color)
        // 桌面组件的行高/卡片都是按单行量的：放不下时不换行，交给外层
        // 横向滚动或裁切，避免两行文字把固定高度的行顶出去。
        .wrapping(text::Wrapping::None)
        .el()
}

/// 单行文本，宽度不够时**横向滚动**而不是换行/省略。
///
/// 用在侧栏搜索命中、设置项标题这类「文字必须完整可读、但行高固定」的位置。
/// 高度按一行算，滚动条本身留在这一行里，不会把下面的行顶开。
pub fn label_scroll_x<'a, Message: 'a>(
    content: impl text::IntoFragment<'a>,
    style: TextStyle,
    color: Color,
) -> Element<'a, Message> {
    let (size, line_height, weight) = style.spec();
    let font = iced::Font {
        weight,
        ..style.font()
    };

    scrollable(
        text(content)
            .size(size)
            .line_height(line_height / size)
            .font(font)
            .color(color)
            .wrapping(text::Wrapping::None),
    )
    // 字号只有一行高：滚动条用隐藏款，滑块留在文字下沿会像一条灰色下划线。
    // 触控板横向滑动 / 横向滚轮仍然能滚，鼠标滚轮不会把这一行带走。
    .direction(Direction::Horizontal(Scrollbar::hidden()))
    .width(Length::Fill)
    .height(Length::Fixed(line_height))
    .el()
}

/// 固定行高的单行文本，用于菜单/列表行，避免基线抖动。
pub fn label_row<'a, Message: 'a>(
    content: impl text::IntoFragment<'a>,
    style: TextStyle,
    color: Color,
    height: f32,
) -> Element<'a, Message> {
    let (size, _, weight) = style.spec();
    let font = iced::Font {
        weight,
        ..style.font()
    };

    container(
        text(content)
            .size(size)
            .font(font)
            .color(color)
            .wrapping(text::Wrapping::None),
    )
    .height(Length::Fixed(height))
    .align_y(iced::Alignment::Center)
    .el()
}

/// 单行文本，放不下时在**末尾**省略（访达文件名、通知标题用）。
///
/// `label` 只管画字，宽度不够时 iced 会直接把后半截裁掉，看起来像句子没写完
/// （"2026 年度产品规划草稿.do"）。macOS 的列表行和横幅标题都是保留开头、
/// 用「…」收尾，这里就是那个行为：`Wrapping::None` + `Ellipsis::End`。
///
/// 必须配合 `Length::Fill` 的宽度约束使用——不给上限，文本按自然宽度排版，
/// 永远不会触发省略。
pub fn label_ellipsis<'a, Message: 'a>(
    content: impl text::IntoFragment<'a>,
    style: TextStyle,
    color: Color,
) -> Element<'a, Message> {
    let (size, line_height, weight) = style.spec();
    let font = iced::Font {
        weight,
        ..style.font()
    };

    text(content)
        .size(size)
        .line_height(line_height / size)
        .font(font)
        .color(color)
        .wrapping(text::Wrapping::None)
        .ellipsis(text::Ellipsis::End)
        .width(Length::Fill)
        .el()
}

/// 多行文本，超过 `lines` 行就在最后一行末尾省略（通知正文用）。
///
/// 高度本身就是省略的依据：cosmic-text 的 `Ellipsize::End` 带一个高度上限，
/// 超出的行不画、末行补「…」，所以卡片高度固定时正文不会顶出卡片边缘。
pub fn label_clamped<'a, Message: 'a>(
    content: impl text::IntoFragment<'a>,
    style: TextStyle,
    color: Color,
    lines: f32,
) -> Element<'a, Message> {
    let (size, line_height, weight) = style.spec();
    let font = iced::Font {
        weight,
        ..style.font()
    };

    text(content)
        .size(size)
        .line_height(line_height / size)
        .font(font)
        .color(color)
        .wrapping(text::Wrapping::Word)
        .ellipsis(text::Ellipsis::End)
        .width(Length::Fill)
        .height(Length::Fixed(line_height * lines))
        .el()
}

/// 横向占位，把后面的内容推到右边
pub fn hspace<'a, Message: 'a>() -> Element<'a, Message> {
    gap(Length::Fill, Length::Shrink)
}

/// 固定尺寸的空隙。`Space::new()` 不接受尺寸参数，
/// 这里统一包一层，避免各处手写 `.width().height()`。
pub fn gap<'a, Message: 'a>(
    width: impl Into<Length>,
    height: impl Into<Length>,
) -> Element<'a, Message> {
    iced::widget::Space::new().width(width).height(height).el()
}

/// 居中容器
pub fn center<'a, Message: 'a>(
    child: impl Widget<Message, iced::Theme, iced::Renderer> + 'a,
) -> Element<'a, Message> {
    container(child)
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(iced::Alignment::Center)
        .align_y(iced::Alignment::Center)
        .el()
}

/// 把内容整体平移 `(dx, dy)` 再画，自己仍占原来的位置。
///
/// 位移写进子节点的 `translation`，所以**画在哪、命中就在哪**，而且不改变自己
/// 的尺寸——父容器照旧按原来的格子排邻座。通知横划用它代替「加内边距」：
/// 内边距会把 344 宽的卡片挤窄，文字跟着重新折行（macOS 是整个卡片平移）。
pub struct Offset<'a, Message> {
    content: Element<'a, Message>,
    dx: f32,
    dy: f32,
    /// `Some((x, y))` = 锚点模式：水平居中在 `x`、底边贴 `y`（此时忽略 dx/dy）。
    /// 宽度要等子节点量完才知道（气泡、tooltip 都是这样定位的）。
    anchor: Option<(f32, f32)>,
}

impl<'a, Message> Offset<'a, Message> {
    /// 相对平移：在自己的布局位置基础上再挪 `(dx, dy)`。
    pub fn new(content: Element<'a, Message>, dx: f32, dy: f32) -> Self {
        Self {
            content,
            dx,
            dy,
            anchor: None,
        }
    }

    /// 锚点定位：内容**水平居中在 `x`、底边贴 `y`**（Dock 的应用名气泡）。
    pub fn above(content: Element<'a, Message>, x: f32, y: f32) -> Self {
        Self {
            content,
            dx: 0.0,
            dy: 0.0,
            anchor: Some((x, y)),
        }
    }
}

impl<Message> iced::advanced::widget::Meta for Offset<'_, Message> {}

impl<Message> Widget<Message, iced::Theme, iced::Renderer> for Offset<'_, Message> {
    fn tag(&self) -> tree::Tag {
        self.content.tag()
    }

    fn state(&self) -> tree::State {
        self.content.state()
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.size()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &iced::Renderer, limits: &layout::Limits) {
        self.content.layout(&mut tree.children[0], renderer, limits);

        // 只挪子节点，不动自己的尺寸：父容器仍然按未平移的格子计算布局
        let size = tree.children[0].size;
        tree.children[0].translation = match self.anchor {
            Some((x, y)) => Vector::new(x - size.width / 2.0, y - size.height),
            None => Vector::new(self.dx, self.dy),
        };
        tree.size = size;
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let (layout, tree) = layout.iter(&tree.children).next().unwrap();

        self.content
            .draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let (layout, tree) = layout.iter_mut(&mut tree.children).next().unwrap();

        self.content
            .update(tree, event, layout, cursor, renderer, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let (layout, tree) = layout.iter(&tree.children).next().unwrap();

        self.content
            .mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        let (layout, tree) = layout.iter_mut(&mut tree.children).next().unwrap();

        self.content
            .operate(tree, layout, viewport, renderer, operation);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
        window: Size,
    ) -> Vec<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        let (layout, tree) = layout.iter_mut(&mut tree.children).next().unwrap();

        self.content
            .overlay(tree, layout, renderer, viewport, translation, window)
    }
}
