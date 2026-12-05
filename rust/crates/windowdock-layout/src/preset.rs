use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::{LayoutMetrics, MAX_CAPACITY, Rect, Size, SplitPath};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LayoutMode {
    Master,
    Dual,
    Stack,
    Adaptive,
    Custom,
    #[default]
    #[serde(other)]
    Grid,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LayoutSettings {
    pub mode: LayoutMode,
    /// Zero chooses the number of columns to suit the current viewport.
    pub columns: usize,
    pub master_ratio: f64,
    pub primary_ratio: f64,
    pub dual_ratio: f64,
    pub column_weights: Vec<f64>,
    pub row_weights: Vec<f64>,
}

impl Default for LayoutSettings {
    fn default() -> Self {
        Self {
            mode: LayoutMode::Grid,
            columns: 0,
            master_ratio: 0.60,
            primary_ratio: 0.58,
            dual_ratio: 0.50,
            column_weights: Vec::new(),
            row_weights: Vec::new(),
        }
    }
}

impl LayoutSettings {
    /// Applies a drag relative to the geometry at the start of the drag.
    pub fn resize(&mut self, divider: &Divider, delta: i32) -> bool {
        let Some((first, total)) = divider.resize_pair(delta) else {
            return false;
        };
        let ratio = f64::from(first) / f64::from(total);
        match &divider.target {
            DividerTarget::Master => self.master_ratio = ratio,
            DividerTarget::Dual => self.dual_ratio = ratio,
            DividerTarget::Primary => self.primary_ratio = ratio,
            DividerTarget::Columns { after, weights } | DividerTarget::Rows { after, weights } => {
                if *after >= weights.len().saturating_sub(1) {
                    return false;
                }
                let mut updated = weights.to_vec();
                updated[*after] = f64::from(first);
                updated[*after + 1] = f64::from(total - first);
                match divider.target {
                    DividerTarget::Columns { .. } => self.column_weights = updated,
                    _ => self.row_weights = updated,
                }
            }
            DividerTarget::Split(_) => return false,
        }
        true
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum DividerTarget {
    Master,
    Dual,
    Primary,
    Columns { after: usize, weights: Arc<[f64]> },
    Rows { after: usize, weights: Arc<[f64]> },
    Split(SplitPath),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Divider {
    pub bounds: Rect,
    /// A vertical divider resizes a horizontal pair of tiles.
    pub vertical: bool,
    pub first: i32,
    pub second: i32,
    pub minimum: i32,
    pub second_minimum: i32,
    pub target: DividerTarget,
}

impl Divider {
    pub(crate) fn resize_pair(&self, delta: i32) -> Option<(i32, i32)> {
        let total = self.first.checked_add(self.second)?;
        let maximum = total.checked_sub(self.second_minimum)?;
        if total <= 0 || self.minimum < 0 || self.second_minimum < 0 || maximum < self.minimum {
            return None;
        }
        Some((
            self.first
                .saturating_add(delta)
                .clamp(self.minimum, maximum),
            total,
        ))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LayoutPlan {
    pub extent: Size,
    /// Indexed by layout slot, including unused positions.
    pub tiles: Vec<Rect>,
    pub dividers: Vec<Divider>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotTile {
    pub slot: usize,
    pub bounds: Rect,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorkspacePlan {
    pub extent: Size,
    /// Includes free slots in presets, and only the visible slots for stack and zoom.
    pub tiles: Vec<SlotTile>,
    pub dividers: Vec<Divider>,
    pub stacked: bool,
}

fn ratio(value: f64, fallback: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value.min(1.0)
    } else {
        fallback
    }
}

/// Builds the grid, master/side, or dual/primary preset with resizable dividers.
/// Stack, adaptive and custom modes use the ordinary grid for this calculation.
#[must_use]
pub fn plan_grid(
    slot_count: usize,
    metrics: LayoutMetrics,
    settings: &LayoutSettings,
) -> LayoutPlan {
    let count = slot_count.min(MAX_CAPACITY);
    if count == 0 {
        return LayoutPlan::default();
    }
    let LayoutMetrics {
        viewport,
        minimum,
        gap,
    } = metrics.normalized();
    let Size { width, height } = viewport;
    let gap = gap.min((width - 1) / 2);
    let mut plan = LayoutPlan {
        tiles: Vec::with_capacity(count),
        ..LayoutPlan::default()
    };
    let available = width - 3 * gap;
    if settings.mode == LayoutMode::Master && count > 1 && available >= 2 * minimum.width {
        let first = ((f64::from(available) * ratio(settings.master_ratio, 0.60)) as i32)
            .clamp(minimum.width, available - minimum.width);
        let second = available - first;
        let main_height = (height - 2 * gap).max(minimum.height);
        plan.tiles.push(Rect::new(gap, gap, first, main_height));
        let side_height = fill_grid(
            &mut plan,
            count - 1,
            Rect::new(first + 2 * gap, gap, second, main_height),
            minimum,
            gap,
            settings,
            false,
        );
        let content_height = main_height.max(side_height);
        plan.dividers.push(Divider {
            bounds: Rect::new(first + gap, gap, gap, content_height),
            vertical: true,
            first,
            second,
            minimum: minimum.width,
            second_minimum: minimum.width,
            target: DividerTarget::Master,
        });
        plan.extent = Size::new(width, content_height + 2 * gap);
    } else if settings.mode == LayoutMode::Dual && count > 2 && available >= 2 * minimum.width {
        let first_height = ((f64::from(height - 3 * gap) * ratio(settings.primary_ratio, 0.58))
            as i32)
            .max(minimum.height);
        let second_height = (height - 3 * gap - first_height).max(minimum.height);
        let first_width = ((f64::from(available) * ratio(settings.dual_ratio, 0.50)) as i32)
            .clamp(minimum.width, available - minimum.width);
        plan.tiles
            .push(Rect::new(gap, gap, first_width, first_height));
        plan.tiles.push(Rect::new(
            first_width + 2 * gap,
            gap,
            available - first_width,
            first_height,
        ));
        let bottom_height = fill_grid(
            &mut plan,
            count - 2,
            Rect::new(gap, first_height + 2 * gap, width - 2 * gap, second_height),
            minimum,
            gap,
            settings,
            true,
        );
        plan.dividers.push(Divider {
            bounds: Rect::new(first_width + gap, gap, gap, first_height),
            vertical: true,
            first: first_width,
            second: available - first_width,
            minimum: minimum.width,
            second_minimum: minimum.width,
            target: DividerTarget::Dual,
        });
        plan.dividers.push(Divider {
            bounds: Rect::new(gap, first_height + gap, width - 2 * gap, gap),
            vertical: false,
            first: first_height,
            second: second_height,
            minimum: minimum.height,
            second_minimum: minimum.height,
            target: DividerTarget::Primary,
        });
        plan.extent = Size::new(width, 3 * gap + first_height + bottom_height);
    } else {
        let content_height = fill_grid(
            &mut plan,
            count,
            Rect::new(gap, gap, width - 2 * gap, (height - 2 * gap).max(1)),
            minimum,
            gap,
            settings,
            true,
        );
        plan.extent = Size::new(width, content_height + 2 * gap);
    }
    plan
}

fn fill_grid(
    plan: &mut LayoutPlan,
    count: usize,
    area: Rect,
    minimum: Size,
    gap: i32,
    settings: &LayoutSettings,
    row_dividers: bool,
) -> i32 {
    let width = area.width + 2 * gap;
    let height = area.height + 2 * gap;
    let max_columns = ((width - gap) / (minimum.width + gap)).max(1) as usize;
    let automatic = (count as f64 * f64::from(width) / f64::from(height)
        * f64::from(minimum.height)
        / f64::from(minimum.width))
    .sqrt()
    .ceil() as usize;
    let preferred = if settings.columns == 0 {
        automatic
    } else {
        settings.columns.min(6)
    };
    let columns = count.min(preferred.clamp(1, max_columns));
    let rows = count.div_ceil(columns);
    let widths = allocate(
        area.width - gap * (columns as i32 - 1),
        columns,
        minimum.width,
        &settings.column_weights,
    );
    let widths = &widths[..columns];
    let height_span = (rows as i32 * minimum.height).max(area.height - gap * (rows as i32 - 1));
    let heights = allocate(height_span, rows, minimum.height, &settings.row_weights);
    let heights = &heights[..rows];
    let extent = heights.iter().sum::<i32>() + gap * (rows as i32 - 1);
    let row_weights = (row_dividers && rows > 1)
        .then(|| heights.iter().copied().map(f64::from).collect::<Arc<[_]>>());

    let mut y = area.y;
    for (row, &height) in heights.iter().enumerate() {
        let mut x = area.x;
        let outstanding = count - row * columns;
        for &width in widths.iter().take(outstanding) {
            plan.tiles.push(Rect::new(x, y, width, height));
            x += width + gap;
        }
        if let Some((weights, second)) = row_weights.as_ref().zip(heights.get(row + 1)) {
            plan.dividers.push(Divider {
                bounds: Rect::new(area.x, y + height, area.width, gap),
                vertical: false,
                first: height,
                second: *second,
                minimum: minimum.height,
                second_minimum: minimum.height,
                target: DividerTarget::Rows {
                    after: row,
                    weights: Arc::clone(weights),
                },
            });
        }
        y += height + gap;
    }

    if columns > 1 {
        let weights = widths.iter().copied().map(f64::from).collect::<Arc<[_]>>();
        let mut boundary = area.x;
        for (column, pair) in widths.windows(2).enumerate() {
            let first = pair[0];
            let second = pair[1];
            let minimum = minimum.width.min((first + second) / 2);
            boundary += first;
            plan.dividers.push(Divider {
                bounds: Rect::new(boundary, area.y, gap, extent),
                vertical: true,
                first,
                second,
                minimum,
                second_minimum: minimum,
                target: DividerTarget::Columns {
                    after: column,
                    weights: Arc::clone(&weights),
                },
            });
            boundary += gap;
        }
    }
    extent
}

fn allocate(span: i32, count: usize, minimum: i32, weights: &[f64]) -> [i32; MAX_CAPACITY] {
    let span = span.max(count as i32);
    let minimum = minimum.clamp(1, span / count as i32);
    let mut values = [1.0_f64; MAX_CAPACITY];
    let values = &mut values[..count];
    if weights.len() == count {
        for (value, &weight) in values.iter_mut().zip(weights) {
            if weight.is_finite() && weight > 0.0 {
                *value = weight;
            }
        }
    }
    let largest = values.iter().copied().fold(0.0, f64::max);
    // Keep proportional arithmetic finite even with very large or very small saved weights.
    if largest > f64::MAX / f64::from(span) || largest < f64::MIN_POSITIVE {
        for value in &mut *values {
            *value = (*value / largest).max(f64::MIN_POSITIVE);
        }
    }
    let mut sizes = [0; MAX_CAPACITY];
    let mut remaining = span;
    loop {
        let sum: f64 = values
            .iter()
            .zip(&sizes)
            .filter_map(|(&value, &size)| (size == 0).then_some(value))
            .sum();
        let before = remaining;
        for (size, value) in sizes.iter_mut().zip(&*values) {
            if *size == 0 && f64::from(remaining) * value / sum < f64::from(minimum) {
                *size = minimum;
                remaining -= minimum;
            }
        }
        if !sizes[..count].contains(&0) {
            sizes[count - 1] += remaining;
            return sizes;
        }
        if remaining != before {
            continue;
        }
        let mut last = 0;
        let mut used = 0;
        for (index, (size, value)) in sizes.iter_mut().zip(&*values).enumerate() {
            if *size == 0 {
                *size = ((f64::from(remaining) * value / sum).floor() as i32).max(minimum);
                last = index;
                used += *size;
            }
        }
        sizes[last] += remaining - used;
        return sizes;
    }
}

/// Chooses which panel slots are visible, keeping preset gap positions available
/// to the caller for drag targets. The caller supplies its remembered stack panel as `active`.
#[must_use]
pub fn plan_workspace(
    metrics: LayoutMetrics,
    settings: &LayoutSettings,
    live_slots: &[usize],
    slot_count: usize,
    active: Option<usize>,
    pinned: Option<usize>,
    zoomed: Option<usize>,
) -> WorkspacePlan {
    let metrics = metrics.normalized();
    let viewport = metrics.viewport;
    let Some(last_live) = live_slots
        .iter()
        .copied()
        .filter(|&slot| slot < MAX_CAPACITY)
        .max()
    else {
        return WorkspacePlan {
            extent: viewport,
            ..WorkspacePlan::default()
        };
    };
    let contains = |slot: &usize| *slot < MAX_CAPACITY && live_slots.contains(slot);
    let gap = metrics
        .gap
        .min((viewport.width.min(viewport.height) - 1) / 2);
    let filling_tile = Rect::new(
        gap,
        gap,
        viewport.width - 2 * gap,
        viewport.height - 2 * gap,
    );
    if let Some(slot) = zoomed.filter(contains) {
        return WorkspacePlan {
            extent: viewport,
            tiles: vec![SlotTile {
                slot,
                bounds: filling_tile,
            }],
            ..WorkspacePlan::default()
        };
    }

    let preset = (settings.mode != LayoutMode::Stack)
        .then(|| plan_grid(slot_count.max(last_live + 1), metrics, settings));
    if let Some(plan) = preset.filter(|plan| {
        settings.mode != LayoutMode::Adaptive || plan.extent.height <= viewport.height
    }) {
        return WorkspacePlan {
            extent: Size::new(viewport.width, viewport.height.max(plan.extent.height)),
            tiles: plan
                .tiles
                .into_iter()
                .enumerate()
                .map(|(slot, bounds)| SlotTile { slot, bounds })
                .collect(),
            dividers: plan.dividers,
            stacked: false,
        };
    }

    let active = active
        .filter(contains)
        .or_else(|| live_slots.iter().copied().filter(contains).min())
        .unwrap_or(last_live);
    let pinned = pinned.filter(|slot| *slot != active && contains(slot));
    let min_pair_width = 2 * metrics.minimum.width + 3 * gap;
    let min_pair_height = 2 * metrics.minimum.height + 3 * gap;
    let mut active_bounds = filling_tile;
    let mut tiles = Vec::with_capacity(2);
    if let Some(slot) = pinned {
        if viewport.width >= min_pair_width {
            let split = (viewport.width - 3 * gap) / 2;
            let bounds = Rect::new(gap, gap, split, filling_tile.height);
            active_bounds.x += split + gap;
            active_bounds.width -= split + gap;
            tiles.push(SlotTile { slot, bounds });
        } else if viewport.height >= min_pair_height {
            let split = (viewport.height - 3 * gap) / 2;
            let bounds = Rect::new(gap, gap, filling_tile.width, split);
            active_bounds.y += split + gap;
            active_bounds.height -= split + gap;
            tiles.push(SlotTile { slot, bounds });
        }
    }
    tiles.push(SlotTile {
        slot: active,
        bounds: active_bounds,
    });
    WorkspacePlan {
        extent: viewport,
        tiles,
        dividers: vec![],
        stacked: true,
    }
}
