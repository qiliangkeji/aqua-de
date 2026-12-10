//! 输入区域：按「当前可交互矩形」算 `wl_region`。
//!
//! 第一条原则：整块表面都收事件的话，透明区域会把桌面上的点击吃掉。
//! 外壳的菜单栏 / Dock / 浮层都是「大表面 + 小块可见」，所以必须每帧重算。
//!
//! 这里只做几何：矩形合并 + 越界裁剪，产出可以直接喂给
//! `wl_region::add(x, y, w, h)` 的整数矩形。

/// 逻辑像素矩形（左上角 + 宽高）
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub const fn right(&self) -> i32 {
        self.x + self.width
    }

    pub const fn bottom(&self) -> i32 {
        self.y + self.height
    }

    /// 两块的包围盒；空矩形直接让位。只用于「一次拷贝要覆盖哪些像素」，
    /// 不参与输入区域的按行合并。
    pub fn union(self, other: Rect) -> Rect {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return self;
        }
        let x0 = self.x.min(other.x);
        let y0 = self.y.min(other.y);
        let x1 = self.right().max(other.right());
        let y1 = self.bottom().max(other.bottom());
        Rect::new(x0, y0, x1 - x0, y1 - y0)
    }

    /// 与另一块矩形在**同一行**（y 与高一致）且左右相接/重叠时合并
    fn mergeable_row(&self, other: &Rect) -> bool {
        self.y == other.y && self.height == other.height && other.x <= self.right()
    }

    fn union_row(&self, other: &Rect) -> Rect {
        let x = self.x.min(other.x);
        let right = self.right().max(other.right());
        Rect::new(x, self.y, right - x, self.height)
    }

    /// 裁到表面范围内（越界的部分协议也不认）
    pub fn clamp(&self, width: i32, height: i32) -> Option<Rect> {
        let x0 = self.x.max(0);
        let y0 = self.y.max(0);
        let x1 = self.right().min(width);
        let y1 = self.bottom().min(height);

        if x1 <= x0 || y1 <= y0 {
            None
        } else {
            Some(Rect::new(x0, y0, x1 - x0, y1 - y0))
        }
    }
}

/// 一组输入矩形
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InputRegion {
    rects: Vec<Rect>,
}

impl InputRegion {
    pub fn new() -> Self {
        Self::default()
    }

    /// 整块表面都吃事件
    pub fn full(width: i32, height: i32) -> Self {
        let mut region = Self::new();
        region.push(Rect::new(0, 0, width, height));
        region
    }

    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    pub fn rects(&self) -> &[Rect] {
        &self.rects
    }

    pub fn push(&mut self, rect: Rect) {
        if !rect.is_empty() {
            self.rects.push(rect);
        }
    }

    /// 规范化：裁边、去空、按行合并、稳定排序。
    /// 结果可以直接逐条 `wl_region::add`。
    pub fn normalize(mut self, width: i32, height: i32) -> Self {
        let mut rects: Vec<Rect> = self
            .rects
            .drain(..)
            .filter_map(|r| r.clamp(width, height))
            .collect();

        rects.sort_by_key(|r| (r.y, r.x));

        let mut merged: Vec<Rect> = Vec::with_capacity(rects.len());
        for rect in rects {
            match merged.last_mut() {
                Some(last) if last.mergeable_row(&rect) => {
                    *last = last.union_row(&rect);
                }
                _ => merged.push(rect),
            }
        }

        Self { rects: merged }
    }

    /// 面积占比，用来判断「这块表面到底是不是全交互」
    pub fn coverage(&self, width: i32, height: i32) -> f32 {
        if width <= 0 || height <= 0 {
            return 0.0;
        }
        let area: i32 = self
            .rects
            .iter()
            .map(|r| r.width.max(0) * r.height.max(0))
            .sum();
        area as f32 / (width * height) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_cells_in_same_row_merge() {
        let mut region = InputRegion::new();
        region.push(Rect::new(0, 0, 100, 34));
        region.push(Rect::new(100, 0, 80, 34));
        region.push(Rect::new(180, 0, 20, 34));

        let region = region.normalize(1512, 34);
        assert_eq!(region.rects(), &[Rect::new(0, 0, 200, 34)]);
    }

    #[test]
    fn different_rows_do_not_merge() {
        let mut region = InputRegion::new();
        region.push(Rect::new(0, 0, 100, 34));
        region.push(Rect::new(0, 40, 100, 34));

        let region = region.normalize(1512, 100);
        assert_eq!(region.rects().len(), 2);
    }

    #[test]
    fn out_of_bounds_rects_are_clamped_away() {
        let mut region = InputRegion::new();
        region.push(Rect::new(-50, -50, 40, 40)); // 完全在外
        region.push(Rect::new(-10, 0, 20, 10)); // 一半在外

        let region = region.normalize(100, 100);
        assert_eq!(region.rects(), &[Rect::new(0, 0, 10, 10)]);
    }

    #[test]
    fn dock_style_holes_are_preserved() {
        // Dock 表面的实际可交互区：整条 + 上方 8px 的放大溢出区
        let mut region = InputRegion::new();
        region.push(Rect::new(0, 8, 1152, 55));
        let region = region.normalize(1152, 63);
        assert_eq!(region.rects(), &[Rect::new(0, 8, 1152, 55)]);
        assert!((region.coverage(1152, 63) - 0.873).abs() < 0.01);
    }

    #[test]
    fn full_region_covers_everything() {
        let region = InputRegion::full(680, 300);
        assert!((region.coverage(680, 300) - 1.0).abs() < f32::EPSILON);
    }
}
