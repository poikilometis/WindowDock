use std::io;

use windowdock_layout::Rect;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, POINT},
    Graphics::Gdi::ScreenToClient,
    UI::Input::KeyboardAndMouse::{SetFocus, VK_END, VK_F2, VK_HOME, VK_LEFT, VK_RIGHT},
};

use crate::desktop::ui::{Button, redraw, scaled};

use super::{Desktop, FIRST_TAB, MAX_TAB_BUTTONS};

#[derive(Default)]
pub(super) struct TabStrip {
    first: usize,
    visible: usize,
    selected: String,
    bounds: Option<Rect>,
    wheel: i32,
}

impl Desktop {
    pub(super) fn layout_tabs(&mut self, right: i32, margin: i32, height: i32) -> io::Result<()> {
        let wanted = scaled(self.dpi, 132);
        let available = (right - margin).max(0);
        let workspaces = &self.session.profile.settings.workspaces;
        if available < scaled(self.dpi, 52) {
            self.tab_strip.bounds = None;
            self.tab_strip.visible = 0;
            for (_, button) in &mut self.tabs {
                button.position(None);
            }
            return Ok(());
        }
        let visible =
            ((available + margin) / (wanted + margin)).clamp(1, MAX_TAB_BUTTONS as i32) as usize;
        let active = &self.session.profile.settings.selected_workspace;
        let active_at = workspaces
            .iter()
            .position(|tab| &tab.id == active)
            .unwrap_or(0);
        let state = &mut self.tab_strip;
        let was_visible =
            (state.first..state.first.saturating_add(state.visible)).contains(&active_at);
        state.first = state.first.min(workspaces.len().saturating_sub(visible));
        if state.selected != *active || was_visible && visible < state.visible {
            state.first = state
                .first
                .clamp(active_at.saturating_sub(visible - 1), active_at);
        }
        state.selected.clone_from(active);
        state.visible = visible;
        state.bounds = Some(Rect::new(0, 0, right.max(0), height + 2 * margin));
        let shown = workspaces.iter().skip(state.first).take(visible);
        if self.tabs.len() < shown.len() {
            let added = shown
                .clone()
                .enumerate()
                .skip(self.tabs.len())
                .map(|(index, tab)| {
                    Ok((
                        tab.id.clone(),
                        Button::create(self.window, FIRST_TAB + index as u16, &tab.name)?,
                    ))
                })
                .collect::<io::Result<Vec<_>>>()?;
            self.tabs.extend(added);
        }
        self.tabs.truncate(shown.len());
        let width = wanted.min(available);
        for (index, ((id, button), workspace)) in self.tabs.iter_mut().zip(shown).enumerate() {
            let rebound = *id != workspace.id;
            id.clone_from(&workspace.id);
            if button.label != workspace.name {
                button.label(workspace.name.clone());
            } else if rebound {
                redraw(button.hwnd);
            }
            button.position(Some(Rect::new(
                margin + index as i32 * (width + margin),
                margin,
                width,
                height,
            )));
        }
        Ok(())
    }

    pub(in crate::desktop) fn scroll_tab_strip(
        &mut self,
        delta: i32,
        horizontal: bool,
        position: LPARAM,
    ) -> bool {
        let mut point = POINT {
            x: i32::from(position as i16),
            y: i32::from((position >> 16) as i16),
        };
        // SAFETY: Converts an owned POINT for the live main window.
        if unsafe { ScreenToClient(self.window, &mut point) } == 0
            || self.tab_strip.bounds.is_none_or(|area| {
                point.x < area.x
                    || point.x >= area.right()
                    || point.y < area.y
                    || point.y >= area.bottom()
            })
        {
            return false;
        }
        let state = &mut self.tab_strip;
        if self.gesture.is_some() {
            return true;
        }
        state.wheel += if horizontal { delta } else { -delta };
        let steps = state.wheel / 120;
        state.wheel %= 120;
        let first = state.first.saturating_add_signed(steps as isize).min(
            self.session
                .profile
                .settings
                .workspaces
                .len()
                .saturating_sub(state.visible),
        );
        if first != state.first {
            state.first = first;
            self.layout_dirty = true;
            self.sync();
        }
        true
    }

    pub(super) fn rename_tab_control(&mut self, id: &str) {
        self.cancel_gesture();
        match self.rename_workspace(self.window, id) {
            Ok(true) => self.update_controls(),
            Ok(false) => {}
            Err(error) => {
                self.set_status(error.to_string());
                self.sync();
            }
        }
    }

    pub(in crate::desktop) fn tab_keyboard(&mut self, anchor: HWND, key: u16) -> bool {
        let Some((focused, _)) = self.tabs.iter().find(|(_, button)| button.hwnd == anchor) else {
            return false;
        };
        let Some(index) = self
            .session
            .profile
            .settings
            .workspaces
            .iter()
            .position(|tab| &tab.id == focused)
        else {
            return false;
        };
        let last = self.session.profile.settings.workspaces.len() - 1;
        let destination = match key {
            VK_LEFT => index.saturating_sub(1),
            VK_RIGHT => (index + 1).min(last),
            VK_HOME => 0,
            VK_END => last,
            VK_F2 => {
                self.rename_tab_control(&focused.clone());
                return true;
            }
            _ => return false,
        };
        let id = self.session.profile.settings.workspaces[destination]
            .id
            .clone();
        self.select_tab(&id);
        self.update_controls();
        if let Some((_, button)) = self.tabs.iter().find(|(tab, _)| *tab == id) {
            // SAFETY: The target control belongs to the calling UI thread.
            unsafe {
                SetFocus(button.hwnd);
            }
        }
        true
    }

    pub(super) fn select_tab(&mut self, id: &str) -> bool {
        let was_notes = self
            .update
            .notes
            .as_mut()
            .is_some_and(|notes| std::mem::take(&mut notes.active));
        if id == self.session.profile.settings.selected_workspace && !was_notes {
            return false;
        }
        self.session.select(id);
        self.scroll = 0;
        self.horizontal_scroll = 0;
        true
    }
}
