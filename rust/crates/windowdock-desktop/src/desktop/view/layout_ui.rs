use std::io;

use windowdock_l10n::Locale;
use windowdock_layout::{MAX_AREAS, MAX_CAPACITY, SplitArea};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::*,
};

use super::Desktop;
use crate::desktop::{dialogs::DialogTemplate, ui::popup};

pub(super) const LAYOUT_ACTIONS: &[&str] = &[
    "MainWindowCommands.SizesAndLimit",
    "MainWindowCommands.GridColumns",
    "MainWindowCommands.ResetProportions",
    "MainWindowCommands.ReturnToGrid",
    "CustomLayout.RemoveArea",
];

impl Desktop {
    pub(super) fn split_panel_area(&mut self, anchor: HWND, panel_id: &str) -> io::Result<bool> {
        let locale = self.locale;
        let labels = ["CustomLayout.SplitRight", "CustomLayout.SplitBelow"];
        let Some(direction) = popup(
            self.window,
            anchor,
            labels.map(|key| (locale.get(key).to_owned(), true)),
        ) else {
            return Ok(false);
        };
        let tab = self.session.profile.settings.current();
        let id = tab.id.clone();
        let (live, pending) = self.split_roles(&id);
        let Some(mut tree) = tab.split_area().or_else(|| SplitArea::from_panels(&live)) else {
            return Ok(false);
        };
        if !tree.reconcile(&live, &pending) || tree.leaves().count() >= MAX_AREAS {
            return Ok(false);
        }
        let position = tree
            .leaves()
            .find_map(|(path, leaf)| (leaf.panel_id.as_deref() == Some(panel_id)).then_some(path));
        if !position.is_some_and(|path| tree.split(path, direction == 0)) {
            return Ok(false);
        }
        let checkpoint = self.session.checkpoint(locale.get("CustomLayout.Split"));
        if let Some(tab) = self.session.profile.settings.workspace_mut(&id) {
            tab.set_split_area(Some(&tree)).map_err(io::Error::other)?;
            tab.layout = "custom".into();
            self.session.zoomed = None;
            self.session.record(checkpoint);
            self.session.changed();
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) fn reconcile_custom_layout(&mut self) -> io::Result<()> {
        let tab = self.session.profile.settings.current();
        if tab.layout != "custom" {
            return Ok(());
        }
        let Some(before) = tab.split_area() else {
            return Ok(());
        };
        let mut tree = before.clone();
        let id = tab.id.clone();
        let (live, pending) = self.split_roles(&id);
        if tree.reconcile(&live, &pending)
            && tree != before
            && let Some(tab) = self.session.profile.settings.workspace_mut(&id)
        {
            tab.set_split_area(Some(&tree)).map_err(io::Error::other)?;
            self.session.changed();
        }
        Ok(())
    }

    fn split_roles(&self, workspace: &str) -> (Vec<String>, Vec<String>) {
        let mut roles = self
            .session
            .profile
            .groups
            .panels
            .iter()
            .filter(|panel| panel.workspace_id == workspace)
            .collect::<Vec<_>>();
        roles.sort_by_key(|panel| panel.order);
        roles
            .into_iter()
            .map(|panel| panel.id.clone())
            .partition(|id| self.session.live.contains_key(id))
    }

    pub(super) fn layout_actions(&self) -> impl Iterator<Item = (String, bool)> {
        let empty = self
            .session
            .profile
            .settings
            .current()
            .split_area()
            .is_some_and(|tree| {
                tree.leaves().count() > 1 && tree.leaves().any(|(_, leaf)| leaf.panel_id.is_none())
            });
        LAYOUT_ACTIONS.iter().enumerate().map(move |(index, key)| {
            (
                self.locale.get(key).to_owned(),
                index != LAYOUT_ACTIONS.len() - 1 || empty,
            )
        })
    }

    pub(super) fn run_layout_action(&mut self, anchor: HWND, index: usize) -> io::Result<bool> {
        let locale = self.locale;
        let state = &self.session.profile.settings;
        let tab = state.current();
        let id = tab.id.clone();
        let checkpoint = self.session.checkpoint(locale.get(LAYOUT_ACTIONS[index]));
        match index {
            0 => {
                let values = [
                    state.min_width as u32,
                    state.min_height as u32,
                    tab.capacity as u32,
                ];
                let Some([width, height, capacity]) = edit_sizes(self.window, locale, values)?
                else {
                    return Ok(false);
                };
                let state = &mut self.session.profile.settings;
                state.min_width = width as i32;
                state.min_height = height as i32;
                if let Some(tab) = state.workspace_mut(&id) {
                    tab.capacity = capacity as usize;
                }
            }
            1 => {
                let labels = (0..=6).map(|columns| {
                    let label = if columns == 0 {
                        locale.get("MainWindowCommands.Automatic").to_owned()
                    } else {
                        columns.to_string()
                    };
                    (label, columns != tab.columns)
                });
                let Some(columns) = popup(self.window, anchor, labels) else {
                    return Ok(false);
                };
                if let Some(tab) = self.session.profile.settings.workspace_mut(&id) {
                    tab.columns = columns;
                    tab.column_weights.clear();
                }
            }
            2 | 3 => {
                if let Some(tab) = self.session.profile.settings.workspace_mut(&id) {
                    tab.row_weights.clear();
                    tab.column_weights.clear();
                    tab.master_ratio = 0.6;
                    tab.primary_ratio = 0.58;
                    tab.dual_ratio = 0.5;
                    if index == 3 {
                        tab.layout = "grid".into();
                        tab.columns = 0;
                    }
                }
                if index == 3 {
                    let mut panels = self
                        .session
                        .profile
                        .groups
                        .panels
                        .iter_mut()
                        .filter(|panel| panel.workspace_id == id)
                        .collect::<Vec<_>>();
                    panels.sort_by_key(|panel| {
                        (!self.session.live.contains_key(&panel.id), panel.order)
                    });
                    for (slot, panel) in panels.iter_mut().enumerate() {
                        panel.order = if slot < MAX_CAPACITY {
                            slot
                        } else {
                            windowdock_profile::UNASSIGNED_SLOT
                        };
                    }
                    if let Some(tab) = self.session.profile.settings.workspace_mut(&id) {
                        tab.layout_slot_count = panels.len().min(MAX_CAPACITY);
                    }
                    self.session.zoomed = None;
                    self.scroll = 0;
                    self.set_status(
                        locale
                            .get("ThemePreview.GridAllWindowsAreShownWithEqual")
                            .to_owned(),
                    );
                }
            }
            4 => {
                let Some(mut tree) = tab.split_area() else {
                    return Ok(false);
                };
                let empty = tree
                    .leaves()
                    .find_map(|(path, leaf)| leaf.panel_id.is_none().then_some(path));
                if !empty.is_some_and(|path| tree.remove_empty(path)) {
                    return Ok(false);
                }
                if let Some(tab) = self.session.profile.settings.workspace_mut(&id) {
                    tab.set_split_area(Some(&tree)).map_err(io::Error::other)?;
                }
            }
            _ => return Ok(false),
        }
        if index != 0 {
            self.session.record(checkpoint);
        }
        self.session.changed();
        Ok(true)
    }
}

const SIZES: [(u16, &str, u32, u32); 3] = [
    (10, "BasicDialogs.MinimumWidth", 320, 1200),
    (11, "BasicDialogs.MinimumHeight", 200, 900),
    (12, "BasicDialogs.WindowsPerTab", 1, MAX_CAPACITY as u32),
];

fn edit_sizes(owner: HWND, locale: Locale, initial: [u32; 3]) -> io::Result<Option<[u32; 3]>> {
    let mut value = initial;
    let mut template =
        DialogTemplate::new(locale.get("BasicDialogs.WindowSizesAndLimit"), [294, 161]);
    for (index, ((id, key, min, max), value)) in SIZES.into_iter().zip(initial).enumerate() {
        let y = 12 + index as u16 * 26;
        template.item(
            0x82,
            u16::MAX,
            [10, y + 2, 194, 14],
            0,
            &format!("{} · {min}–{max}", locale.get(key)),
        );
        template.item(
            0x81,
            id,
            [208, y, 76, 17],
            WS_BORDER | WS_TABSTOP | ES_NUMBER as u32,
            &value.to_string(),
        );
    }
    template.item(
        0x82,
        u16::MAX,
        [10, 86, 274, 33],
        0,
        locale.get("BasicDialogs.TheGridFitsTheAvailableWidthA"),
    );
    template.item(
        0x80,
        IDOK as u16,
        [118, 132, 78, 17],
        WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        locale.get("BackgroundWindow.Save"),
    );
    template.item(
        0x80,
        IDCANCEL as u16,
        [206, 132, 78, 17],
        WS_TABSTOP | BS_PUSHBUTTON as u32,
        locale.get("EditorWindow.Cancel"),
    );
    // SAFETY: The editable size values live until the synchronous modal call returns.
    let result = unsafe { template.show(owner, Some(sizes_proc), (&raw mut value) as LPARAM) }?;
    Ok((result == 1).then_some(value))
}

unsafe extern "system" fn sizes_proc(
    dialog: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    // SAFETY: The user-data pointer refers to the live modal size values. All control
    // messages and output buffers stay on the creating thread.
    unsafe {
        if msg == WM_INITDIALOG {
            SetWindowLongPtrW(dialog, GWLP_USERDATA, lparam);
            return 1;
        }
        if msg == WM_CLOSE || (msg == WM_COMMAND && wparam as u16 == IDCANCEL as u16) {
            EndDialog(dialog, 0);
            return 1;
        }
        if msg == WM_COMMAND && wparam as u16 == IDOK as u16 {
            let mut values = [0; 3];
            for (index, (id, _, min, max)) in SIZES.into_iter().enumerate() {
                let mut translated = 0;
                let value = GetDlgItemInt(dialog, i32::from(id), &mut translated, 0);
                if translated == 0 || !(min..=max).contains(&value) {
                    windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(GetDlgItem(
                        dialog,
                        i32::from(id),
                    ));
                    return 1;
                }
                values[index] = value;
            }
            if let Some(output) =
                (GetWindowLongPtrW(dialog, GWLP_USERDATA) as *mut [u32; 3]).as_mut()
            {
                *output = values;
                EndDialog(dialog, 1);
            }
            return 1;
        }
        0
    }
}
