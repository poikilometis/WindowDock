use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{Divider, DividerTarget, LayoutMetrics, Rect, Size};

/// Maximum number of leaves in a saved custom layout.
pub const MAX_AREAS: usize = 64;

/// A leaf or divider's position in a particular split tree.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SplitPath {
    bits: u64,
    depth: u8,
}

impl SplitPath {
    pub const ROOT: Self = Self { bits: 0, depth: 0 };

    #[must_use]
    pub const fn child(self, second: bool) -> Option<Self> {
        if self.depth as usize >= MAX_AREAS - 1 {
            return None;
        }
        Some(Self {
            bits: self.bits | ((second as u64) << self.depth),
            depth: self.depth + 1,
        })
    }

    #[must_use]
    pub const fn parent(self) -> Option<Self> {
        if self.depth == 0 {
            return None;
        }
        let depth = self.depth - 1;
        Some(Self {
            bits: self.bits & ((1 << depth) - 1),
            depth,
        })
    }

    fn is_second(self, depth: u8) -> bool {
        self.bits & (1 << depth) != 0
    }
}

/// A binary split tree using the existing workspace JSON representation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct SplitArea {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub panel_id: Option<String>,
    pub side_by_side: bool,
    pub ratio: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first: Option<Box<Self>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub second: Option<Box<Self>>,
}

impl Default for SplitArea {
    fn default() -> Self {
        Self {
            panel_id: None,
            side_by_side: false,
            ratio: 0.5,
            first: None,
            second: None,
        }
    }
}

impl SplitArea {
    /// Builds the initial layout by alternating horizontal and vertical subdivisions.
    #[must_use]
    pub fn from_panels(panels: &[String]) -> Option<Self> {
        fn build(panels: &[String], side_by_side: bool) -> SplitArea {
            if panels.len() < 2 {
                return SplitArea {
                    panel_id: panels.first().cloned(),
                    ..SplitArea::default()
                };
            }
            let (first, second) = panels.split_at(panels.len().div_ceil(2));
            SplitArea {
                side_by_side,
                first: Some(Box::new(build(first, !side_by_side))),
                second: Some(Box::new(build(second, !side_by_side))),
                ..SplitArea::default()
            }
        }
        if panels.len() > MAX_AREAS {
            return None;
        }
        let mut layout = build(panels, true);
        layout.normalize().then_some(layout)
    }

    #[must_use]
    pub const fn is_leaf(&self) -> bool {
        self.first.is_none() && self.second.is_none()
    }

    pub fn leaves(&self) -> impl Iterator<Item = (SplitPath, &Self)> {
        let mut pending = vec![(SplitPath::ROOT, self)];
        std::iter::from_fn(move || {
            while let Some((path, area)) = pending.pop() {
                if area.is_leaf() {
                    return Some((path, area));
                }
                if let Some((first, second)) = area.first.as_deref().zip(area.second.as_deref())
                    && let Some(first_path) = path.child(false)
                    && let Some(second_path) = path.child(true)
                {
                    pending.push((second_path, second));
                    pending.push((first_path, first));
                }
            }
            None
        })
    }

    #[must_use]
    pub fn area(&self, path: SplitPath) -> Option<&Self> {
        let mut area = self;
        for depth in 0..path.depth {
            area = if path.is_second(depth) {
                area.second.as_deref()?
            } else {
                area.first.as_deref()?
            };
        }
        Some(area)
    }

    fn area_mut(&mut self, path: SplitPath) -> Option<&mut Self> {
        let mut area = self;
        for depth in 0..path.depth {
            area = if path.is_second(depth) {
                area.second.as_deref_mut()?
            } else {
                area.first.as_deref_mut()?
            };
        }
        Some(area)
    }

    /// Validates saved IDs and tree shape and resets invalid branch ratios.
    pub fn normalize(&mut self) -> bool {
        fn visit<'area>(
            area: &'area mut SplitArea,
            ids: &mut HashSet<&'area str>,
            remaining: &mut usize,
        ) -> bool {
            if *remaining == 0 {
                return false;
            }
            *remaining -= 1;
            match (area.first.as_deref_mut(), area.second.as_deref_mut()) {
                (Some(first), Some(second)) => {
                    area.panel_id = None;
                    area.ratio = split_ratio(area.ratio);
                    visit(first, ids, remaining) && visit(second, ids, remaining)
                }
                (None, None) => area
                    .panel_id
                    .as_deref()
                    .is_none_or(|id| valid_panel_id(id) && ids.insert(id)),
                _ => false,
            }
        }
        visit(self, &mut HashSet::new(), &mut (2 * MAX_AREAS - 1))
    }

    /// Retains slots for live and pending roles, then places new panels in the
    /// first empty leaf. A full tree may reuse a pending panel's slot.
    pub fn reconcile(&mut self, live: &[String], pending: &[String]) -> bool {
        let live_ids: HashSet<&str> = live.iter().map(String::as_str).collect();
        if live.len() > MAX_AREAS
            || live_ids.len() != live.len()
            || !live_ids.iter().copied().all(valid_panel_id)
            || !self.normalize()
        {
            return false;
        }
        let known_ids: HashSet<&str> = live_ids
            .iter()
            .copied()
            .chain(pending.iter().map(String::as_str))
            .collect();
        let mut paths: Vec<_> = self.leaves().map(|(path, _)| path).collect();
        let mut assigned = HashSet::new();
        for &path in &paths {
            let Some(area) = self.area_mut(path) else {
                return false;
            };
            if let Some(id) = &area.panel_id {
                if known_ids.contains(id.as_str()) {
                    assigned.insert(id.clone());
                } else {
                    area.panel_id = None;
                }
            }
        }
        for id in live.iter().filter(|id| !assigned.contains(*id)) {
            let free = paths
                .iter()
                .copied()
                .find(|&path| self.area(path).is_some_and(|area| area.panel_id.is_none()));
            let target = if let Some(free) = free {
                free
            } else if paths.len() < MAX_AREAS {
                let side_by_side = paths.len() % 2 == 1;
                let Some(path) = paths.pop() else {
                    return false;
                };
                let Some(first) = path.child(false) else {
                    return false;
                };
                let Some(second) = path.child(true) else {
                    return false;
                };
                let Some(area) = self.area_mut(path) else {
                    return false;
                };
                area.subdivide(side_by_side);
                paths.extend([first, second]);
                second
            } else {
                let replacement = paths.iter().copied().find(|&path| {
                    self.area(path)
                        .and_then(|area| area.panel_id.as_deref())
                        .is_some_and(|id| !live_ids.contains(id))
                });
                let Some(replacement) = replacement else {
                    return false;
                };
                replacement
            };
            let Some(area) = self.area_mut(target) else {
                return false;
            };
            area.panel_id = Some(id.clone());
        }
        true
    }

    pub fn split(&mut self, path: SplitPath, side_by_side: bool) -> bool {
        if self.leaves().count() >= MAX_AREAS {
            return false;
        }
        let Some(area) = self.area_mut(path).filter(|area| area.is_leaf()) else {
            return false;
        };
        area.subdivide(side_by_side);
        true
    }

    fn subdivide(&mut self, side_by_side: bool) {
        self.first = Some(Box::new(Self {
            panel_id: self.panel_id.take(),
            ..Self::default()
        }));
        self.second = Some(Box::new(Self::default()));
        self.side_by_side = side_by_side;
        self.ratio = 0.5;
    }

    /// Fills an empty leaf with a new role.
    pub fn assign(&mut self, path: SplitPath, id: String) -> bool {
        if !valid_panel_id(&id)
            || self
                .leaves()
                .any(|(_, area)| area.panel_id.as_ref() == Some(&id))
        {
            return false;
        }
        let Some(area) = self
            .area_mut(path)
            .filter(|area| area.is_leaf() && area.panel_id.is_none())
        else {
            return false;
        };
        area.panel_id = Some(id);
        true
    }

    /// Swaps two leaves, including a move when one of the leaves is empty.
    pub fn swap(&mut self, a: SplitPath, b: SplitPath) -> bool {
        if a == b || !self.area(a).is_some_and(Self::is_leaf) {
            return false;
        }
        let Some(second) = self.area(b).filter(|area| area.is_leaf()) else {
            return false;
        };
        let second_id = second.panel_id.clone();
        let Some(first) = self.area_mut(a) else {
            return false;
        };
        let first_id = std::mem::replace(&mut first.panel_id, second_id);
        let Some(second) = self.area_mut(b) else {
            return false;
        };
        second.panel_id = first_id;
        true
    }

    /// Removes an empty area while keeping its sibling's complete subtree.
    pub fn remove_empty(&mut self, path: SplitPath) -> bool {
        if !self
            .area(path)
            .is_some_and(|area| area.is_leaf() && area.panel_id.is_none())
        {
            return false;
        }
        let Some(parent_path) = path.parent() else {
            return false;
        };
        let Some(parent) = self.area_mut(parent_path) else {
            return false;
        };
        let sibling = if path.is_second(parent_path.depth) {
            parent.first.take()
        } else {
            parent.second.take()
        };
        let Some(sibling) = sibling else { return false };
        *parent = *sibling;
        true
    }

    pub fn resize(&mut self, divider: &Divider, delta: i32) -> bool {
        let DividerTarget::Split(path) = divider.target else {
            return false;
        };
        let Some((first, total)) = divider.resize_pair(delta) else {
            return false;
        };
        let Some(area) = self.area_mut(path).filter(|area| !area.is_leaf()) else {
            return false;
        };
        area.ratio = f64::from(first) / f64::from(total);
        true
    }
}

fn valid_panel_id(id: &str) -> bool {
    !id.is_empty() && id.encode_utf16().take(129).count() <= 128
}

fn split_ratio(ratio: f64) -> f64 {
    if ratio > 0.0 && ratio < 1.0 {
        ratio
    } else {
        0.5
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CustomTile<'layout> {
    pub path: SplitPath,
    pub panel_id: Option<&'layout str>,
    pub bounds: Rect,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CustomPlan<'layout> {
    pub extent: Size,
    pub tiles: Vec<CustomTile<'layout>>,
    pub dividers: Vec<Divider>,
}

struct MeasuredArea<'layout> {
    area: &'layout SplitArea,
    path: SplitPath,
    minimum: Size,
    children: Option<[usize; 2]>,
}

/// Measures subtree minima, then arranges panes and dividers without overlap.
#[must_use]
pub fn plan_custom(root: &SplitArea, metrics: LayoutMetrics) -> Option<CustomPlan<'_>> {
    let LayoutMetrics {
        viewport,
        minimum,
        gap,
    } = metrics.normalized();
    let mut measurements = Vec::new();
    let measured_root = measure(root, SplitPath::ROOT, minimum, gap, &mut measurements)?;
    let tree_minimum = measurements[measured_root].minimum;
    let extent = Size::new(
        viewport.width.max(tree_minimum.width + 2 * gap),
        viewport.height.max(tree_minimum.height + 2 * gap),
    );
    let mut plan = CustomPlan {
        extent,
        tiles: Vec::with_capacity(measurements.len().div_ceil(2)),
        dividers: Vec::with_capacity(measurements.len() / 2),
    };
    let bounds = Rect::new(gap, gap, extent.width - 2 * gap, extent.height - 2 * gap);
    arrange(measured_root, bounds, gap, &measurements, &mut plan);
    Some(plan)
}

fn measure<'layout>(
    area: &'layout SplitArea,
    path: SplitPath,
    minimum: Size,
    gap: i32,
    measurements: &mut Vec<MeasuredArea<'layout>>,
) -> Option<usize> {
    let index = measurements.len();
    if index >= 2 * MAX_AREAS - 1 {
        return None;
    }
    measurements.push(MeasuredArea {
        area,
        path,
        minimum,
        children: None,
    });
    if area.is_leaf() {
        return Some(index);
    }
    let first = measure(
        area.first.as_deref()?,
        path.child(false)?,
        minimum,
        gap,
        measurements,
    )?;
    let second = measure(
        area.second.as_deref()?,
        path.child(true)?,
        minimum,
        gap,
        measurements,
    )?;
    let first_minimum = measurements[first].minimum;
    let second_minimum = measurements[second].minimum;
    measurements[index].minimum = if area.side_by_side {
        Size::new(
            first_minimum.width + gap + second_minimum.width,
            first_minimum.height.max(second_minimum.height),
        )
    } else {
        Size::new(
            first_minimum.width.max(second_minimum.width),
            first_minimum.height + gap + second_minimum.height,
        )
    };
    measurements[index].children = Some([first, second]);
    Some(index)
}

fn arrange<'layout>(
    index: usize,
    bounds: Rect,
    gap: i32,
    measurements: &[MeasuredArea<'layout>],
    plan: &mut CustomPlan<'layout>,
) {
    let current = &measurements[index];
    let Some([first, second]) = current.children else {
        plan.tiles.push(CustomTile {
            path: current.path,
            panel_id: current.area.panel_id.as_deref(),
            bounds,
        });
        return;
    };
    let vertical = current.area.side_by_side;
    let axis = |size: Size| if vertical { size.width } else { size.height };
    let available = axis(Size::new(bounds.width, bounds.height)) - gap;
    let minimum = axis(measurements[first].minimum);
    let second_minimum = axis(measurements[second].minimum);
    let first_size = ((f64::from(available) * split_ratio(current.area.ratio)).round_ties_even()
        as i32)
        .clamp(minimum, available - second_minimum);
    let second_size = available - first_size;
    let (divider, first_bounds, second_bounds) = if vertical {
        (
            Rect::new(bounds.x + first_size, bounds.y, gap, bounds.height),
            Rect::new(bounds.x, bounds.y, first_size, bounds.height),
            Rect::new(
                bounds.x + first_size + gap,
                bounds.y,
                second_size,
                bounds.height,
            ),
        )
    } else {
        (
            Rect::new(bounds.x, bounds.y + first_size, bounds.width, gap),
            Rect::new(bounds.x, bounds.y, bounds.width, first_size),
            Rect::new(
                bounds.x,
                bounds.y + first_size + gap,
                bounds.width,
                second_size,
            ),
        )
    };
    plan.dividers.push(Divider {
        bounds: divider,
        vertical,
        first: first_size,
        second: second_size,
        minimum,
        second_minimum,
        target: DividerTarget::Split(current.path),
    });
    arrange(first, first_bounds, gap, measurements, plan);
    arrange(second, second_bounds, gap, measurements, plan);
}
