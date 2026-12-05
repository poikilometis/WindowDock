/// Width and height in layout units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Size {
    pub width: i32,
    pub height: i32,
}

impl Size {
    #[must_use]
    pub const fn new(width: i32, height: i32) -> Self {
        Self { width, height }
    }
}

/// A rectangle with right and bottom edges excluded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    #[must_use]
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    #[must_use]
    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }

    #[must_use]
    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
    }

    #[must_use]
    pub fn intersection(self, other: Self) -> Option<Self> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        (right > x && bottom > y)
            .then(|| Self::new(x, y, right.saturating_sub(x), bottom.saturating_sub(y)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayoutMetrics {
    pub viewport: Size,
    pub minimum: Size,
    pub gap: i32,
}

impl LayoutMetrics {
    #[must_use]
    pub const fn new(viewport: Size, minimum: Size, gap: i32) -> Self {
        Self {
            viewport,
            minimum,
            gap,
        }
    }

    pub(crate) fn normalized(self) -> Self {
        // A 64-leaf custom tree can sum a minimum and a gap per node along one axis.
        const LIMIT: i32 = i32::MAX / 256;
        Self {
            viewport: Size::new(
                self.viewport.width.clamp(1, LIMIT),
                self.viewport.height.clamp(1, LIMIT),
            ),
            minimum: Size::new(
                self.minimum.width.clamp(1, LIMIT),
                self.minimum.height.clamp(1, LIMIT),
            ),
            gap: self.gap.clamp(0, LIMIT),
        }
    }
}

/// Maps a tile from a potentially scrollable layout to the monitor's work area.
#[must_use]
pub fn project_to_work_area(tile: Rect, extent: Size, work_area: Rect) -> Option<Rect> {
    if work_area.width <= 0 || work_area.height <= 0 || extent.width <= 0 || extent.height <= 0 {
        return None;
    }

    fn project(edge: i32, axis: i32, length: i32) -> i32 {
        (i64::from(edge.clamp(0, axis)) * i64::from(length) / i64::from(axis)) as i32
    }

    let vertical_extent = extent.height.max(work_area.height);
    let left = project(tile.x, extent.width, work_area.width).min(work_area.width - 1);
    let top = project(tile.y, vertical_extent, work_area.height).min(work_area.height - 1);
    let right = project(tile.right(), extent.width, work_area.width);
    let bottom = project(tile.bottom(), vertical_extent, work_area.height);
    Some(Rect::new(
        work_area.x.saturating_add(left),
        work_area.y.saturating_add(top),
        (right - left).max(1),
        (bottom - top).max(1),
    ))
}
