//! 固定行高长列表的可视窗口计算（S4 的公共件）。
//!
//! iced 的 `scrollable` 不会虚拟化子 widget：`Column` 里塞一万行，每次 view
//! 都要把一万个 widget 建出来、量一遍、贴一遍。文件选择器和剪贴板历史都是
//! 这种结构（行高固定、间距固定），所以只需要算「该建哪几行」，再用上下两个
//! `Space` 把没建的部分撑起来——滚动条长度和滚动位置都不会变。
//!
//! 这里刻意只做纯计算：不碰 widget、不读全局，滚动偏移由调用方从
//! `scrollable::on_scroll` 记下来再传进来。这样窗口逻辑能单测，几行公式
//! 对不对一眼能验证（`top + 建出来的高度 + bottom` 必须精确等于内容总高，
//! 否则滚动位置会一点点漂）。

/// 一段可视（含 overscan）的行区间，外加两端要补的空白高度。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    /// 第一行要建的下标（含）
    pub start: usize,
    /// 最后一行之后的下标（不含）
    pub end: usize,
    /// 建出来的行之前要补多高
    pub top: f32,
    /// 建出来的行之后要补多高
    pub bottom: f32,
}

impl Window {
    /// 这次要建多少行
    pub fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 下标 `index` 在不在这段窗口里
    pub fn contains(&self, index: usize) -> bool {
        index >= self.start && index < self.end
    }
}

/// `total` 行、每行 `row_h`、行间 `gap`，视口高 `viewport`，当前滚动 `offset`。
///
/// - `overscan`：视口上下各多建几行，滚动时不至于先看见一片空白（半行也要算）。
/// - `focus`：必须建出来的那一行（键盘选中的条目）。选中项滚出视口时窗口向它
///   延伸——这个面板没有 `scroll_to` 命令，先保证「选中的行存在」，滚动位置
///   保持原样（和以前不虚拟化时的表现一致，不引入新的跳动）。
pub fn rows(
    total: usize,
    row_h: f32,
    gap: f32,
    viewport: f32,
    offset: f32,
    overscan: usize,
    focus: Option<usize>,
) -> Window {
    if total == 0 {
        return Window {
            start: 0,
            end: 0,
            top: 0.0,
            bottom: 0.0,
        };
    }

    let step = (row_h + gap).max(1.0);
    let content = content_height(total, row_h, gap);
    // 视口未知（首帧还没有滚动消息）时至少按一行估，免得不建任何行
    let viewport = if viewport > 0.0 { viewport } else { step };
    let max_offset = (content - viewport).max(0.0);
    let offset = offset.clamp(0.0, max_offset);

    let mut start = ((offset / step).floor() as usize).saturating_sub(overscan);
    let visible = (viewport / step).ceil() as usize + 1;
    let mut end = (start + visible + overscan * 2).min(total);

    if let Some(index) = focus.filter(|index| *index < total) {
        if index < start {
            start = index.saturating_sub(overscan);
        } else if index >= end {
            end = (index + 1 + overscan).min(total);
        }
    }

    Window {
        start,
        end,
        top: start as f32 * step,
        bottom: (total - end) as f32 * step,
    }
}

/// 内容总高：最后一行后面没有 `gap`。
pub fn content_height(total: usize, row_h: f32, gap: f32) -> f32 {
    if total == 0 {
        return 0.0;
    }
    (total - 1) as f32 * (row_h + gap) + row_h
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 内容总高：10 行、每行 30、间距 2 → 9*32 + 30。
    #[test]
    fn content_height_counts_no_trailing_gap() {
        assert_eq!(content_height(0, 30.0, 2.0), 0.0);
        assert_eq!(content_height(1, 30.0, 2.0), 30.0);
        assert_eq!(content_height(10, 30.0, 2.0), 9.0 * 32.0 + 30.0);
    }

    /// 顶部空白 + 建出来的行 + 底部空白必须精确等于内容总高——
    /// 差一个 gap 都会让滚动条长度和滚动位置慢慢漂。
    #[test]
    fn spacers_add_up_to_the_exact_content_height() {
        let (row_h, gap) = (30.0, 2.0);
        let step = row_h + gap;
        for total in [1usize, 2, 7, 40, 500] {
            for offset in [0.0, 15.0, 320.0, 5000.0] {
                let w = rows(total, row_h, gap, 320.0, offset, 3, None);
                // 建出来的行：行与行之间才有 gap
                let built = if w.len() == 0 {
                    0.0
                } else {
                    (w.len() - 1) as f32 * step + row_h
                };
                let sum = w.top + built + w.bottom;
                let want = content_height(total, row_h, gap);
                assert!(
                    (sum - want).abs() < 0.01,
                    "total={total} offset={offset}: {sum} != {want}"
                );
            }
        }
    }

    /// 滚动到哪，窗口就盖住哪：视口内的每一行都在建出来的范围里。
    #[test]
    fn the_window_covers_the_viewport_while_scrolling() {
        let (row_h, gap, viewport) = (30.0, 2.0, 300.0);
        let total = 1000;
        for offset in [0.0, 33.0, 640.0, 12_345.0, 99_999.0] {
            let w = rows(total, row_h, gap, viewport, offset, 2, None);
            let step = row_h + gap;
            let clamped = offset.min(content_height(total, row_h, gap) - viewport).max(0.0);
            let first_visible = (clamped / step).floor() as usize;
            let last_visible = ((clamped + viewport) / step).floor() as usize;
            assert!(w.start <= first_visible, "offset={offset} 首行没盖住");
            assert!(w.end > last_visible.min(total - 1), "offset={offset} 末行没盖住");
        }
    }

    /// 选中项在窗口外时窗口向它延伸（键盘上下键选到看不见的行也要能画出来）。
    #[test]
    fn the_focused_row_is_always_inside_the_window() {
        let w = rows(1000, 30.0, 2.0, 300.0, 0.0, 2, Some(500));
        assert!(w.contains(500), "选中的行必须在窗口里");
        assert_eq!(w.start, 0, "首帧还没滚动，窗口从第一行起");
        // 往上选回去也一样
        let w = rows(1000, 30.0, 2.0, 300.0, 30_000.0, 2, Some(3));
        assert!(w.contains(3));
    }

    /// 空列表不建行也不留空白；只有一行时不留间距。
    #[test]
    fn an_empty_list_builds_nothing() {
        let w = rows(0, 30.0, 2.0, 300.0, 0.0, 2, None);
        assert_eq!((w.start, w.end), (0, 0));
        assert_eq!((w.top, w.bottom), (0.0, 0.0));
    }

    /// 视口比内容高时（列表不满一屏）offset 会被夹到 0，不建多余的行。
    #[test]
    fn a_short_list_never_scrolls_past_its_end() {
        let w = rows(5, 30.0, 2.0, 400.0, 999.0, 3, None);
        assert_eq!((w.start, w.end), (0, 5));
        assert_eq!(w.top, 0.0);
        assert_eq!(w.bottom, 0.0);
    }

    /// 首帧视口还是 0（滚动消息没来）时也要建出至少一屏的量，否则第一帧是空白。
    #[test]
    fn an_unknown_viewport_still_builds_some_rows() {
        let w = rows(100, 30.0, 2.0, 0.0, 0.0, 2, None);
        assert!(w.len() >= 3, "首帧至少要建几行，实际 {}", w.len());
    }
}
