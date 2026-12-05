mod preview;

use std::{collections::HashSet, io};

use windowdock_layout::{Rect, SplitPath};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, POINT, WPARAM},
    Graphics::Gdi::{ClientToScreen, HDC, ScreenToClient},
    System::SystemServices::{MK_CONTROL, MK_SHIFT},
    UI::{
        Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, SetFocus},
        WindowsAndMessaging::{WM_LBUTTONDBLCLK, WM_LBUTTONDOWN},
    },
};

use self::preview::Preview;
use super::Desktop;
use crate::desktop::ui::{Palette, fill, native_rect, redraw, scaled};

#[derive(Default)]
pub(super) struct Selection {
    anchor: Option<String>,
    ids: HashSet<String>,
}

impl Selection {
    pub fn contains(&self, id: &str) -> bool {
        self.ids.contains(id)
    }

    fn select(&mut self, id: &str, ordered: &[&str], control: bool, shift: bool) {
        let range = self
            .anchor
            .as_ref()
            .and_then(|anchor| ordered.iter().position(|&item| item == anchor))
            .zip(ordered.iter().position(|&item| item == id));
        if shift && let Some((from, to)) = range {
            self.ids.retain(|id| !ordered.contains(&id.as_str()));
            self.ids.extend(
                ordered[from.min(to)..=from.max(to)]
                    .iter()
                    .map(|&id| id.to_owned()),
            );
        } else if control {
            if !self.ids.remove(id) {
                self.ids.insert(id.to_owned());
            }
        } else {
            self.ids.clear();
            self.ids.insert(id.to_owned());
        }
        self.anchor = Some(id.to_owned());
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum Destination {
    Tab(String),
    Panel(String),
    Slot(usize),
    Area(SplitPath),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct DropZone {
    pub destination: Destination,
    pub bounds: Rect,
}

#[derive(Clone, PartialEq, Eq)]
enum Source {
    Panel(String),
    Tab(String),
}

pub(super) struct Gesture {
    source: Source,
    anchor: HWND,
    start: POINT,
    keep_selection: bool,
    active: bool,
    target: Option<DropZone>,
    preview: Option<Preview>,
}

impl Desktop {
    pub(in crate::desktop) fn pointer_down(
        &mut self,
        message: u32,
        anchor: HWND,
        flags: WPARAM,
        position: LPARAM,
    ) -> bool {
        let source = self
            .panes
            .iter()
            .find(|pane| pane.header.hwnd == anchor && pane.outline.is_some())
            .map(|pane| Source::Panel(pane.id.clone()))
            .or_else(|| {
                self.tabs
                    .iter()
                    .find(|(_, button)| button.hwnd == anchor && button.bounds().is_some())
                    .map(|(id, _)| Source::Tab(id.clone()))
            });
        let Some(source) = source else {
            return false;
        };
        if message == WM_LBUTTONDBLCLK
            && let Source::Tab(id) = &source
        {
            self.rename_tab_control(id);
            return true;
        }
        let mut keep_selection = false;
        if let Source::Panel(id) = &source {
            if message == WM_LBUTTONDBLCLK {
                self.session.zoomed = if self.session.zoomed.as_ref() == Some(id) {
                    None
                } else {
                    Some(id.clone())
                };
                self.scroll = 0;
                self.update_controls();
                return true;
            }
            if flags as u32 & (MK_CONTROL | MK_SHIFT) != 0 {
                self.select_panel(
                    id,
                    flags as u32 & MK_CONTROL != 0,
                    flags as u32 & MK_SHIFT != 0,
                );
                keep_selection = true;
            }
        }
        if message != WM_LBUTTONDOWN {
            return false;
        }
        let mut start = client_point(position);
        // SAFETY: Input is converted between our own HWNDs. Set capture only in response
        // to a pointer action on one of our live controls.
        unsafe {
            if ClientToScreen(anchor, &mut start) == 0
                || ScreenToClient(self.window, &mut start) == 0
            {
                return false;
            }
            SetFocus(anchor);
            SetCapture(self.window);
            if GetCapture() != self.window {
                return false;
            }
        }
        self.gesture = Some(Gesture {
            source,
            anchor,
            start,
            keep_selection,
            active: false,
            target: None,
            preview: None,
        });
        true
    }

    pub(in crate::desktop) fn pointer_move(&mut self, position: LPARAM) -> bool {
        let Some(mut gesture) = self.gesture.take() else {
            return false;
        };
        let point = client_point(position);
        if gesture.active
            || (point.x - gesture.start.x).abs() + (point.y - gesture.start.y).abs()
                >= scaled(self.dpi, 6)
        {
            let first = !gesture.active;
            if first {
                gesture.active = true;
                let caption = self.drag_title(&gesture.source);
                gesture.preview = Preview::new(self.window, self.dpi, self.palette, caption).ok();
            }
            let target = self.drop_target(&gesture.source, point);
            if first || gesture.target != target {
                gesture.target = target;
                if let Some(preview) = &gesture.preview {
                    let (hint, valid) = self.drag_hint(&gesture.source, gesture.target.as_ref());
                    preview.set_destination(hint, valid);
                }
                self.redraw_selection();
            }
            if let Some(preview) = &gesture.preview {
                let mut screen = point;
                // SAFETY: This converts a local POINT from our live top-level owner.
                if unsafe { ClientToScreen(self.window, &mut screen) } != 0 {
                    preview.place(screen);
                }
            }
        }
        self.gesture = Some(gesture);
        true
    }

    pub(in crate::desktop) fn pointer_up(&mut self, position: LPARAM) -> bool {
        if !self.pointer_move(position) {
            return false;
        }
        let Some(gesture) = self.gesture.take() else {
            return false;
        };
        self.release_gesture_capture();
        let target = gesture.target;
        drop(gesture.preview);
        let result = if gesture.active {
            target.map_or(Ok(false), |target| {
                self.apply_drop(gesture.source, target.destination)
            })
        } else {
            match gesture.source {
                Source::Panel(id) => {
                    if !gesture.keep_selection {
                        self.select_panel(&id, false, false);
                        self.session.remember_activation(&id);
                    }
                    Ok(false)
                }
                Source::Tab(id) => {
                    if let Some(index) = self.tabs.iter().position(|(tab, _)| tab == &id) {
                        self.command(super::FIRST_TAB + index as u16, gesture.anchor);
                    }
                    Ok(false)
                }
            }
        };
        match result {
            Ok(true) => self.update_controls(),
            Ok(false) => self.redraw_selection(),
            Err(error) => {
                self.set_status(error.to_string());
                self.sync();
            }
        }
        true
    }

    pub(in crate::desktop) fn cancel_gesture(&mut self) -> bool {
        if self.gesture.take().is_none() {
            return false;
        }
        self.release_gesture_capture();
        self.redraw_selection();
        true
    }

    fn release_gesture_capture(&self) {
        // SAFETY: Release only a capture owned by this app's main window.
        unsafe {
            if GetCapture() == self.window {
                ReleaseCapture();
            }
        }
    }

    fn select_panel(&mut self, id: &str, control: bool, shift: bool) {
        let list = self
            .panes
            .iter()
            .map(|pane| pane.id.as_str())
            .collect::<Vec<_>>();
        self.selection.select(id, &list, control, shift);
        self.clear_panel_attention(id);
        self.redraw_selection();
    }

    pub(super) fn select_all_panels(&mut self) {
        self.selection
            .ids
            .extend(self.panes.iter().map(|pane| pane.id.clone()));
        self.redraw_selection();
    }

    pub(super) fn clear_panel_selection(&mut self) {
        self.selection = Selection::default();
        self.redraw_selection();
    }

    pub(super) fn selected_panels(&self, source: Option<&str>) -> Vec<String> {
        if let Some(source) = source.filter(|id| !self.selection.contains(id)) {
            return vec![source.to_owned()];
        }
        let mut selected = self
            .session
            .live_panels()
            .filter(|panel| self.selection.contains(&panel.id))
            .collect::<Vec<_>>();
        selected.sort_by_key(|panel| panel.order);
        selected.into_iter().map(|panel| panel.id.clone()).collect()
    }

    pub(super) fn redraw_selection(&self) {
        redraw(self.window);
        for pane in &self.panes {
            redraw(pane.header.hwnd);
            redraw(pane.menu.hwnd);
        }
        for (_, button) in &self.tabs {
            redraw(button.hwnd);
        }
    }

    pub(super) fn drag_tab_palette(&self, id: &str) -> Palette {
        let mut palette = self.palette;
        if self
            .gesture
            .as_ref()
            .and_then(|gesture| gesture.target.as_ref())
            .is_some_and(
                |zone| matches!(&zone.destination, Destination::Tab(target) if target == id),
            )
        {
            palette.border = palette.focus;
            palette.control = palette.selected;
        }
        palette
    }

    fn drop_target(&self, source: &Source, point: POINT) -> Option<DropZone> {
        if let Some((id, bounds)) = self
            .tabs
            .iter()
            .filter_map(|(id, button)| Some((id, button.bounds()?)))
            .find(|(_, rect)| contains(*rect, point))
        {
            let source_id = match source {
                Source::Panel(_) => &self.session.profile.settings.selected_workspace,
                Source::Tab(id) => id,
            };
            if id != source_id {
                return Some(DropZone {
                    destination: Destination::Tab(id.clone()),
                    bounds,
                });
            }
        }
        let Source::Panel(id) = source else {
            return None;
        };
        if let Some((pane, bounds)) = self
            .panes
            .iter()
            .filter_map(|pane| Some((pane, pane.outline?)))
            .find(|(pane, bounds)| pane.id.as_str() != id && contains(*bounds, point))
        {
            return Some(DropZone {
                destination: Destination::Panel(pane.id.clone()),
                bounds,
            });
        }
        self.empty_drop_zones
            .iter()
            .find(|zone| contains(zone.bounds, point))
            .cloned()
    }

    fn drag_title(&self, source: &Source) -> String {
        match source {
            Source::Panel(id) => {
                let count = self.selected_panels(Some(id)).len();
                if count > 1 {
                    return self
                        .locale
                        .get("PanelDragPreview.MovingWindows")
                        .replace("{0}", &count.to_string());
                }
                self.panes
                    .iter()
                    .find(|pane| pane.id == *id)
                    .map(|pane| pane.caption.clone())
                    .unwrap_or_default()
            }
            Source::Tab(id) => self
                .session
                .profile
                .settings
                .workspace(id)
                .map(|tab| tab.name.clone())
                .unwrap_or_default(),
        }
    }

    fn drag_hint(&self, source: &Source, target: Option<&DropZone>) -> (String, bool) {
        let (key, valid) = match target.map(|zone| &zone.destination) {
            Some(Destination::Tab(id)) => {
                if let Source::Panel(source) = source
                    && !self
                        .session
                        .can_move_panels(&self.selected_panels(Some(source)), id)
                {
                    ("PanelDragPreview.ThisTabHasNoFreeSlots", false)
                } else if let Some(tab) = self.session.profile.settings.workspace(id) {
                    return (
                        self.locale
                            .get("PanelDragPreview.MoveToTab")
                            .replace("{0}", &tab.name),
                        true,
                    );
                } else {
                    ("PanelDragPreview.DropOntoAPanelOrTab", false)
                }
            }
            Some(Destination::Panel(_)) => ("PanelDragPreview.SwapPanels", true),
            Some(Destination::Slot(_) | Destination::Area(_)) => {
                ("PanelDragPreview.MoveToFreeSlot", true)
            }
            None => ("PanelDragPreview.DropOntoAPanelOrTab", false),
        };
        (self.locale.get(key).to_owned(), valid)
    }

    fn apply_drop(&mut self, source: Source, target: Destination) -> io::Result<bool> {
        let operation = match (&source, &target) {
            (Source::Panel(_), Destination::Tab(_)) => "WorkspaceSession.MoveWindows",
            (Source::Panel(_), _) => "WorkspaceSession.PanelOrder",
            (Source::Tab(_), _) => "WorkspaceSession.TabOrder",
        };
        let undo = self.session.checkpoint(self.locale.get(operation));
        let changed = match (source, target) {
            (Source::Panel(id), Destination::Panel(target)) => {
                if !self.session.live.contains_key(&id) || !self.session.live.contains_key(&target)
                {
                    return Ok(false);
                }
                self.session.swap_panels(&id, &target)?;
                true
            }
            (Source::Panel(id), Destination::Tab(target)) => {
                let selected = self.selected_panels(Some(&id));
                if !self.session.can_move_panels(&selected, &target) {
                    return Ok(false);
                }
                self.move_selected(&selected, &target)?
            }
            (Source::Panel(id), Destination::Slot(slot)) => {
                self.session.move_panel_to_slot(&id, slot)
            }
            (Source::Panel(id), Destination::Area(area)) => {
                self.session.move_panel_to_area(&id, area)?
            }
            (Source::Tab(id), Destination::Tab(target)) => {
                let workspaces = &mut self.session.profile.settings.workspaces;
                let first = workspaces.iter().position(|tab| tab.id == id);
                let second = workspaces.iter().position(|tab| tab.id == target);
                if let Some((first, second)) = first.zip(second) {
                    let tab = workspaces.remove(first);
                    workspaces.insert(second, tab);
                    self.session.changed();
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if changed {
            self.session.record(undo);
        }
        Ok(changed)
    }

    pub(super) fn move_selected(&mut self, ids: &[String], target: &str) -> io::Result<bool> {
        if !self.session.move_panels(ids, target)? {
            return Ok(false);
        }
        self.session.select(target);
        self.scroll = 0;
        Ok(true)
    }

    pub(super) fn draw_drag_indicators(&self, dc: HDC) {
        let Some(gesture) = &self.gesture else {
            return;
        };
        if !gesture.active {
            return;
        }
        if let Source::Panel(id) = &gesture.source
            && let Some(bounds) = self
                .panes
                .iter()
                .find(|pane| pane.id == *id)
                .and_then(|pane| pane.outline)
        {
            outline(dc, bounds, scaled(self.dpi, 1), self.palette.secondary);
        }
        if let Some(target) = &gesture.target {
            outline(dc, target.bounds, scaled(self.dpi, 2), self.palette.focus);
        }
    }
}

fn outline(dc: HDC, area: Rect, depth: i32, color: u32) {
    let depth = depth.min(area.width / 2).min(area.height / 2);
    if depth < 1 {
        return;
    }
    for band in [
        Rect::new(area.x, area.y, area.width, depth),
        Rect::new(area.x, area.bottom() - depth, area.width, depth),
        Rect::new(area.x, area.y, depth, area.height),
        Rect::new(area.right() - depth, area.y, depth, area.height),
    ] {
        fill(dc, &native_rect(band), color);
    }
}

fn contains(rect: Rect, point: POINT) -> bool {
    (rect.x..rect.right()).contains(&point.x) && (rect.y..rect.bottom()).contains(&point.y)
}

fn client_point(position: LPARAM) -> POINT {
    POINT {
        x: i32::from(position as i16),
        y: i32::from((position >> 16) as i16),
    }
}
