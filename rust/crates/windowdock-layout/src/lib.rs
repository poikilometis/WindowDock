//! Workspace geometry, preset and custom layouts, and stable panel slots.

#![forbid(unsafe_code)]

mod custom;
mod geometry;
mod preset;
mod slots;

pub use custom::{CustomPlan, CustomTile, MAX_AREAS, SplitArea, SplitPath, plan_custom};
pub use geometry::{LayoutMetrics, Rect, Size, project_to_work_area};
pub use preset::{
    Divider, DividerTarget, LayoutMode, LayoutPlan, LayoutSettings, SlotTile, WorkspacePlan,
    plan_grid, plan_workspace,
};
pub use slots::{MAX_CAPACITY, choose_layout_slot, free_layout_slots};
