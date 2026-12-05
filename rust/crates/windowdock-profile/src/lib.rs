//! Read and update the portable WindowDock profile format.

mod displays;
mod model;
mod reset;
mod snapshots;
mod store;
mod templates;

pub use displays::{DisplayLayoutProfile, DisplayPlacement, display_layout_key};
pub use model::{
    DEFAULT_BACKGROUND, Groups, MAX_CAPACITY, Profile, SavedPanel, Settings, SurfaceStyle,
    UNASSIGNED_SLOT, Workspace, new_id, now_utc_ticks,
};
pub use reset::ResetOptions;
pub use snapshots::{
    SnapshotChange, SnapshotLibrary, SnapshotRestore, SnapshotTabDiff, WorkspaceSnapshot,
};
pub use store::{LoadedProfile, ProfileError, ProfileStore, ProfileWarning};
pub use templates::{MappedTemplate, TemplateBinding, TemplateBindingKind, WorkspaceTemplate};
