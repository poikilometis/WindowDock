use windowdock_layout::{Divider, DividerTarget, LayoutMode, LayoutSettings, SplitArea};
use windowdock_profile::Workspace;
use windows_sys::Win32::{
    Foundation::{LPARAM, POINT},
    Graphics::Gdi::ScreenToClient,
    UI::{
        Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, SetFocus},
        WindowsAndMessaging::{GetCursorPos, IDC_SIZENS, IDC_SIZEWE, LoadCursorW, SetCursor},
    },
};

use super::Desktop;
use crate::desktop::session::UndoFrame;

pub(super) struct ResizeDrag {
    workspace: String,
    original: Proportions,
    divider: Divider,
    start: i32,
    delta: i32,
    undo: UndoFrame,
}

enum Proportions {
    Preset(LayoutSettings),
    Custom(SplitArea),
}

pub(super) fn layout_settings(tab: &Workspace) -> LayoutSettings {
    let mode = match tab.layout.as_str() {
        "master" => LayoutMode::Master,
        "dual" => LayoutMode::Dual,
        "stack" => LayoutMode::Stack,
        "adaptive" => LayoutMode::Adaptive,
        "custom" => LayoutMode::Custom,
        _ => LayoutMode::Grid,
    };
    LayoutSettings {
        mode,
        columns: tab.columns,
        master_ratio: tab.master_ratio,
        primary_ratio: tab.primary_ratio,
        dual_ratio: tab.dual_ratio,
        column_weights: tab.column_weights.clone(),
        row_weights: tab.row_weights.clone(),
    }
}

impl Proportions {
    fn apply(&self, tab: &mut Workspace, divider: &Divider, delta: i32) -> bool {
        match self {
            Self::Preset(base) => {
                let mut next = base.clone();
                if delta != 0 && !next.resize(divider, delta) {
                    return false;
                }
                tab.master_ratio = next.master_ratio;
                tab.primary_ratio = next.primary_ratio;
                tab.dual_ratio = next.dual_ratio;
                tab.column_weights = next.column_weights;
                tab.row_weights = next.row_weights;
                true
            }
            Self::Custom(original) => {
                let mut next = original.clone();
                (delta == 0 || next.resize(divider, delta))
                    && tab.set_split_area(Some(&next)).is_ok()
            }
        }
    }
}

impl Desktop {
    fn divider_at(&self, point: POINT) -> Option<&Divider> {
        self.dividers.iter().find(|divider| {
            let rect = divider.bounds;
            (rect.x..rect.right()).contains(&point.x) && (rect.y..rect.bottom()).contains(&point.y)
        })
    }

    pub(in crate::desktop) fn set_divider_cursor(&self) -> bool {
        let mut point = POINT::default();
        // SAFETY: POINT is writable; screen conversion uses our live UI window.
        unsafe {
            if GetCursorPos(&mut point) == 0 || ScreenToClient(self.window, &mut point) == 0 {
                return false;
            }
            let vertical = self
                .divider_drag
                .as_ref()
                .map(|drag| drag.divider.vertical)
                .or_else(|| self.divider_at(point).map(|divider| divider.vertical));
            if let Some(vertical) = vertical {
                let shape = if vertical { IDC_SIZEWE } else { IDC_SIZENS };
                SetCursor(LoadCursorW(std::ptr::null_mut(), shape));
                return true;
            }
        }
        false
    }

    pub(in crate::desktop) fn begin_divider_resize(&mut self, position: LPARAM) -> bool {
        let point = client_point(position);
        let Some(divider) = self.divider_at(point).cloned() else {
            return false;
        };
        let tab = self.session.profile.settings.current();
        let original = if matches!(divider.target, DividerTarget::Split(_)) {
            let Some(tree) = tab.split_area() else {
                return false;
            };
            Proportions::Custom(tree)
        } else {
            Proportions::Preset(layout_settings(tab))
        };
        // SAFETY: Capture and focus are assigned only to our window on mouse-down.
        unsafe {
            SetCapture(self.window);
            if GetCapture() != self.window {
                return false;
            }
            SetFocus(self.window);
        }
        self.divider_drag = Some(ResizeDrag {
            workspace: tab.id.clone(),
            start: axis(point, divider.vertical),
            divider,
            delta: 0,
            original,
            undo: self
                .session
                .checkpoint(self.locale.get("WorkspaceSession.LayoutProportions")),
        });
        true
    }

    pub(in crate::desktop) fn resize_divider(&mut self, position: LPARAM) -> bool {
        let Some(drag) = &mut self.divider_drag else {
            return false;
        };
        if drag.workspace != self.session.profile.settings.selected_workspace {
            return self.end_divider_resize(false);
        }
        let delta = axis(client_point(position), drag.divider.vertical) - drag.start;
        if delta != drag.delta
            && let Some(tab) = self.session.profile.settings.workspace_mut(&drag.workspace)
            && drag.original.apply(tab, &drag.divider, delta)
        {
            drag.delta = delta;
            self.layout_dirty = true;
            self.sync();
        }
        true
    }

    pub(in crate::desktop) fn end_divider_resize(&mut self, commit: bool) -> bool {
        let Some(drag) = self.divider_drag.take() else {
            return false;
        };
        // SAFETY: Release only this window's capture, never capture owned by another control.
        unsafe {
            if GetCapture() == self.window {
                ReleaseCapture();
            }
        }
        if drag.delta != 0 {
            if commit {
                self.session.record(drag.undo);
            } else if let Some(tab) = self.session.profile.settings.workspace_mut(&drag.workspace) {
                drag.original.apply(tab, &drag.divider, 0);
            }
            self.session.changed();
            self.layout_dirty = true;
            self.sync();
        }
        true
    }
}

fn client_point(position: LPARAM) -> POINT {
    POINT {
        x: i32::from(position as i16),
        y: i32::from((position >> 16) as i16),
    }
}

fn axis(point: POINT, vertical: bool) -> i32 {
    if vertical { point.x } else { point.y }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windowdock_layout::{LayoutMetrics, Size, plan_custom};

    #[test]
    fn custom_divider_tracks_the_total_delta_and_restores_its_original_split() {
        let tree = SplitArea::from_panels(&["left".into(), "right".into()]).unwrap();
        let metrics = LayoutMetrics::new(Size::new(900, 600), Size::new(100, 100), 6);
        let start = plan_custom(&tree, metrics).unwrap();
        let divider = &start.dividers[0];
        let baseline = Proportions::Custom(tree.clone());
        let mut tab = Workspace::new("Fixture");
        tab.set_split_area(Some(&tree)).unwrap();
        let initial_x = divider.bounds.x;
        for travel in [60, 110, -40, 0] {
            assert!(baseline.apply(&mut tab, divider, travel));
            let current = tab.split_area().unwrap();
            let moved = plan_custom(&current, metrics).unwrap();
            assert_eq!(moved.dividers[0].bounds.x, initial_x + travel);
        }
        assert_eq!(tab.split_area(), Some(tree));
    }
}
