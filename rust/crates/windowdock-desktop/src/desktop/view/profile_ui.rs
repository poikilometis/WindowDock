mod reset;
mod template;
#[cfg(test)]
mod tests;

use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
    io,
};

use windowdock_l10n::Locale;
use windowdock_profile::{
    MAX_CAPACITY, Profile, ProfileStore, ResetOptions, SavedPanel, SnapshotChange, Workspace,
    WorkspaceSnapshot, WorkspaceTemplate,
};
use windowdock_windows::monitors;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::*,
};

use super::{Desktop, LAYOUTS};
use crate::desktop::{
    dialogs::{DialogTemplate, pick_local_file, rename_tab},
    ui::{popup, wide},
};
use reset::reset_dialog;
use template::map_template;

const BUTTON: u16 = 0x0080;
const EDIT: u16 = 0x0081;
const STATIC: u16 = 0x0082;
const COMBO: u16 = 0x0085;
const LABEL: u16 = u16::MAX;
const PROFILE_MENU_LABELS: [&str; 4] = [
    "Snapshots.Save",
    "Snapshots.Open",
    "Snapshots.ExportTemplate",
    "Snapshots.ImportTemplate",
];

impl Desktop {
    pub(super) fn profile_menu(&mut self, anchor: HWND) -> io::Result<bool> {
        match popup(
            self.window,
            anchor,
            PROFILE_MENU_LABELS.map(|key| (self.locale.get(key).to_owned(), true)),
        ) {
            Some(0) => self.save_workspace_snapshot(),
            Some(1) => self.open_workspace_snapshot(anchor),
            Some(2) => self.export_workspace_template(),
            Some(3) => self.import_workspace_template(),
            _ => Ok(false),
        }
    }

    fn save_workspace_snapshot(&mut self) -> io::Result<bool> {
        let locale = self.locale;
        if let Some(name) = rename_tab(
            self.window,
            locale.get("Snapshots.Save"),
            locale.get("EditorWindow.Name"),
            &self.session.profile.settings.current().name,
            locale.get("BackgroundWindow.Save"),
            locale.get("EditorWindow.Cancel"),
        )? {
            let snapshot = WorkspaceSnapshot::capture(&self.session.profile, &name);
            ProfileStore::new(self.session.path())
                .save_snapshot(&snapshot)
                .map_err(io::Error::other)?;
            self.set_status(locale.get("Snapshots.Saved").replace("{0}", &name));
        }
        Ok(false)
    }

    fn open_workspace_snapshot(&mut self, anchor: HWND) -> io::Result<bool> {
        let library = ProfileStore::new(self.session.path())
            .list_snapshots()
            .map_err(io::Error::other)?;
        if library.snapshots.is_empty() {
            let status = library.warnings.first().map_or_else(
                || self.locale.get("Snapshots.Empty").to_owned(),
                ToString::to_string,
            );
            self.set_status(status);
            return Ok(false);
        }
        let rows = library.snapshots.iter().map(|snapshot| {
            let counts = self
                .locale
                .get("Snapshots.TabWindowCounts")
                .replace("{0}", &snapshot.tabs.len().to_string())
                .replace("{1}", &snapshot.panels.len().to_string());
            (format!("{} · {counts}", snapshot.name), true)
        });
        if let Some(index) = popup(self.window, anchor, rows) {
            let snapshot = &library.snapshots[index];
            let session = &self.session.profile;
            if let Some(tab) = preview_snapshot(self.window, self.locale, session, snapshot)? {
                return self.restore_workspace_snapshot(snapshot, tab.as_deref());
            }
        }
        Ok(false)
    }

    fn restore_workspace_snapshot(
        &mut self,
        snapshot: &WorkspaceSnapshot,
        tab: Option<&str>,
    ) -> io::Result<bool> {
        self.session.prune_closed();
        let displays = monitors()?
            .into_iter()
            .map(|monitor| monitor.device)
            .collect();
        let live_roles = self.session.live.keys().cloned().collect();
        let mut plan = snapshot
            .plan_restore(&self.session.profile, tab, &live_roles, &displays)
            .map_err(io::Error::other)?;
        let checkpoint = self
            .session
            .checkpoint_with_rules(self.locale.get("Snapshots.Restore"));
        let mut unreleased = Vec::new();
        for id in plan.release_roles {
            if self.session.release(&id).is_err()
                && let Some(panel) = self
                    .session
                    .profile
                    .groups
                    .panels
                    .iter()
                    .find(|panel| panel.id == id)
            {
                unreleased.push(panel.clone());
            }
        }
        let had_unreleased = !unreleased.is_empty();
        preserve_unreleased(&mut plan.profile, self.locale, unreleased);
        plan.profile
            .groups
            .suppressed
            .clone_from(&self.session.profile.groups.suppressed);
        let reconnect = plan
            .profile
            .groups
            .panels
            .iter()
            .filter(|panel| {
                tab.is_none_or(|id| id == panel.workspace_id)
                    && !self.session.live.contains_key(&panel.id)
            })
            .map(|panel| panel.id.clone())
            .collect::<HashSet<_>>();
        self.session.profile = plan.profile;
        self.session.record(checkpoint);
        self.session.zoomed = None;
        self.scroll = 0;
        self.session.changed();
        let status = self
            .locale
            .get(if had_unreleased {
                "Snapshots.RestoredWithUnreleased"
            } else {
                "Snapshots.Restored"
            })
            .replace("{0}", &snapshot.name);
        self.set_status(status);
        if !reconnect.is_empty() {
            self.session.reconnect_scoped(Some(&reconnect))?;
        }
        Ok(true)
    }

    fn export_workspace_template(&mut self) -> io::Result<bool> {
        let locale = self.locale;
        if let Some(path) = pick_local_file(
            self.window,
            locale.get("Snapshots.ExportTemplate"),
            locale.get("Snapshots.TemplateFile"),
            "*.json",
            Some(("windowdock-template.json", "json")),
        )? {
            let template =
                WorkspaceTemplate::capture(&self.session.profile).map_err(io::Error::other)?;
            template.save(&path).map_err(io::Error::other)?;
            self.set_status(locale.get("Snapshots.Exported").to_owned());
        }
        Ok(false)
    }

    fn import_workspace_template(&mut self) -> io::Result<bool> {
        let locale = self.locale;
        let Some(path) = pick_local_file(
            self.window,
            locale.get("Snapshots.ImportTemplate"),
            locale.get("Snapshots.TemplateFile"),
            "*.json",
            None,
        )?
        else {
            return Ok(false);
        };
        let template = WorkspaceTemplate::read(&path).map_err(io::Error::other)?;
        let monitors = monitors()?;
        let Some((mappings, enable_rules)) =
            map_template(self.window, locale, &template, &monitors)?
        else {
            return Ok(false);
        };
        let connected = monitors.into_iter().map(|monitor| monitor.device).collect();
        let mapped = template
            .map(&mappings, &connected, enable_rules)
            .map_err(io::Error::other)?;
        let status = locale
            .get("Snapshots.Imported")
            .replace("{0}", &mapped.tabs.len().to_string())
            .replace("{1}", &mapped.rules.len().to_string())
            .replace("{2}", &mapped.skipped_rules.to_string());
        let checkpoint = self
            .session
            .checkpoint_with_rules(locale.get("Snapshots.ImportTemplate"));
        if self.session.profile.apply_template(mapped) {
            self.session.record(checkpoint);
            self.scroll = 0;
            self.session.zoomed = None;
            self.session.changed();
            self.set_status(status);
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) fn reset_profile(&mut self) -> io::Result<bool> {
        if self.restart_for_reset
            || self.projects.launching()
            || self.terminal_ui.busy()
            || self.update.busy()
        {
            self.set_status(self.locale.get("ProfileReset.Busy").to_owned());
            return Ok(false);
        }
        let selection = reset_dialog(
            self.window,
            self.locale,
            &self.session.path().to_string_lossy(),
        )?;
        if let Some(options) = selection {
            self.queue_profile_reset(options)?;
        }
        Ok(false)
    }

    fn queue_profile_reset(&mut self, options: ResetOptions) -> io::Result<()> {
        // A queued reset seals the saved profile. Finish the preceding autosave
        // and persist unselected changes before writing the request.
        self.cancel_gesture();
        self.end_divider_resize(true);
        self.save_workspace_state()?;
        let pending = self
            .session
            .profile
            .groups
            .panels
            .iter()
            .filter(|role| !self.session.live.contains_key(&role.id))
            .map(|role| role.id.clone())
            .collect();
        let store = ProfileStore::new(self.session.path());
        store
            .queue_reset(options, &pending)
            .map_err(io::Error::other)?;
        // SAFETY: The payload-free close runs on the owner UI thread and returns
        // foreign windows before the queued reset can apply in the next process.
        if unsafe { PostMessageW(self.window, WM_CLOSE, 0, 0) } == 0 {
            let error = io::Error::last_os_error();
            store.cancel_reset().map_err(io::Error::other)?;
            return Err(error);
        }
        self.restart_for_reset = true;
        Ok(())
    }
}

fn preserve_unreleased(profile: &mut Profile, locale: Locale, panels: Vec<SavedPanel>) {
    for batch in panels.chunks(MAX_CAPACITY) {
        let fallback = profile
            .settings
            .new_workspace(locale.get("Snapshots.UnreleasedTab"));
        fallback.capacity = MAX_CAPACITY;
        fallback.layout_slot_count = batch.len();
        fallback.active_panel_id = batch.first().map(|panel| panel.id.clone());
        let destination = fallback.id.clone();
        profile
            .groups
            .panels
            .extend(batch.iter().enumerate().map(|(slot, panel)| {
                let mut panel = panel.clone();
                panel.workspace_id.clone_from(&destination);
                panel.order = slot;
                panel
            }));
    }
}

const SCOPE: u16 = 12;
const CURRENT: u16 = 13;
const SAVED: u16 = 14;

struct SnapshotPreview<'a> {
    snapshot: &'a WorkspaceSnapshot,
    locale: Locale,
    columns: Vec<(String, String)>,
}

impl SnapshotPreview<'_> {
    fn fill(&self, dialog: HWND, selection: usize) {
        let Some((before, after)) = self.columns.get(selection) else {
            return;
        };
        // SAFETY: The preview's static text controls copy the UTF-16 data synchronously.
        unsafe {
            SetDlgItemTextW(dialog, i32::from(CURRENT), wide(before).as_ptr());
            SetDlgItemTextW(dialog, i32::from(SAVED), wide(after).as_ptr());
        }
    }
}

fn preview_snapshot(
    owner: HWND,
    locale: Locale,
    profile: &Profile,
    snapshot: &WorkspaceSnapshot,
) -> io::Result<Option<Option<String>>> {
    let mut before_all = String::new();
    let mut after_all = String::new();
    let mut tabs = HashMap::new();
    for tab in snapshot.compare(profile) {
        let key = match tab.change {
            SnapshotChange::Added => "Snapshots.Change.Added",
            SnapshotChange::Removed => "Snapshots.Change.Removed",
            SnapshotChange::Modified => "Snapshots.Change.Modified",
            SnapshotChange::Same => "Snapshots.Change.Same",
        };
        let mut before = String::new();
        let mut after = String::new();
        for (text, workspace, panels, rules) in [
            (
                &mut before,
                tab.before,
                &tab.current_panels,
                &tab.current_rules,
            ),
            (&mut after, tab.after, &tab.saved_panels, &tab.saved_rules),
        ] {
            if let Some(workspace) = workspace {
                write_tab_preview(text, locale, locale.get(key), workspace, panels, rules);
            }
        }
        before_all.push_str(&before);
        after_all.push_str(&after);
        if let Some(workspace) = tab.after {
            tabs.insert(workspace.id.as_str(), (before, after));
        }
    }
    let columns = [(before_all, after_all)]
        .into_iter()
        .chain(
            snapshot
                .tabs
                .iter()
                .map(|tab| tabs.remove(tab.id.as_str()).unwrap_or_default()),
        )
        .collect();
    let context = SnapshotPreview {
        locale,
        snapshot,
        columns,
    };
    let title = format!("{} · {}", locale.get("Snapshots.Preview"), snapshot.name);
    let mut dialog = DialogTemplate::new(&title, [527, 287]);
    dialog.item(
        STATIC,
        LABEL,
        [10, 9, 87, 12],
        0,
        locale.get("Snapshots.RestoreScope"),
    );
    dialog.item(
        COMBO,
        SCOPE,
        [101, 6, 416, 113],
        WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
        "",
    );
    let preview_style =
        WS_BORDER | WS_TABSTOP | WS_VSCROLL | (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32;
    for (x, label, id) in [
        (10, "Snapshots.Current", CURRENT),
        (268, "Snapshots.Snapshot", SAVED),
    ] {
        dialog.item(STATIC, LABEL, [x, 30, 249, 13], 0, locale.get(label));
        dialog.item(EDIT, id, [x, 45, 249, 184], preview_style, "");
    }
    dialog.item(
        STATIC,
        LABEL,
        [10, 234, 507, 25],
        0,
        locale.get("Snapshots.RestoreHelp"),
    );
    add_confirm(&mut dialog, locale, [324, 261], "Snapshots.Restore");
    // SAFETY: The preview context and its borrowed snapshot survive the modal call.
    let result =
        unsafe { dialog.show(owner, Some(snapshot_proc), (&raw const context) as LPARAM) }?;
    if result <= 0 {
        return Ok(None);
    }
    let selected = match result as usize - 1 {
        0 => None,
        index => Some(snapshot.tabs[index - 1].id.clone()),
    };
    Ok(Some(selected))
}

fn write_tab_preview(
    result: &mut String,
    locale: Locale,
    status: &str,
    tab: &Workspace,
    panels: &[&SavedPanel],
    rules: &[&serde_json::Value],
) {
    let layout = LAYOUTS
        .iter()
        .find(|(_, id)| tab.layout == *id)
        .map_or(tab.layout.as_str(), |(label, _)| locale.get(label));
    let _ = write!(result, "{} · {status}\r\n{layout}\r\n", tab.name);
    let mut windows = panels.to_vec();
    windows.sort_by_key(|panel| panel.order);
    for panel in windows {
        let label = if panel.alias.is_empty() {
            &panel.title
        } else {
            &panel.alias
        };
        if panel.order < MAX_CAPACITY {
            let _ = write!(result, "{}. {label}\r\n", panel.order + 1);
        } else {
            let _ = write!(result, "• {label}\r\n");
        }
    }
    if panels.is_empty() {
        let _ = write!(result, "{}\r\n", locale.get("Snapshots.NoWindows"));
    }
    for rule in rules {
        if let Some(name) = rule.get("Name").and_then(serde_json::Value::as_str) {
            let key = if rule.get("Exclude").and_then(serde_json::Value::as_bool) == Some(true) {
                "Snapshots.Exclusion"
            } else {
                "Snapshots.CaptureRule"
            };
            let _ = write!(result, "{} · {name}\r\n", locale.get(key));
        }
    }
    result.push_str("\r\n");
}

fn add_confirm(dialog: &mut DialogTemplate, locale: Locale, [x, y]: [u16; 2], key: &str) {
    dialog.item(
        BUTTON,
        IDOK as u16,
        [x, y, 108, 17],
        WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        locale.get(key),
    );
    dialog.item(
        BUTTON,
        IDCANCEL as u16,
        [x + 114, y, 79, 17],
        WS_TABSTOP | BS_PUSHBUTTON as u32,
        locale.get("EditorWindow.Cancel"),
    );
}

unsafe extern "system" fn snapshot_proc(
    dialog: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    // SAFETY: GetWindowLongPtr reads our scoped modal context. All controls belong to
    // this dialog and labels are copied by their synchronous messages.
    unsafe {
        if msg == WM_INITDIALOG {
            SetWindowLongPtrW(dialog, GWLP_USERDATA, lparam);
            let context = &*(lparam as *const SnapshotPreview<'_>);
            let combo = GetDlgItem(dialog, i32::from(SCOPE));
            for name in [context.locale.get("Snapshots.AllTabs")]
                .into_iter()
                .chain(context.snapshot.tabs.iter().map(|tab| tab.name.as_str()))
            {
                SendMessageW(combo, CB_ADDSTRING, 0, wide(name).as_ptr() as LPARAM);
            }
            SendMessageW(combo, CB_SETCURSEL, 0, 0);
            context.fill(dialog, 0);
            return 1;
        }
        let command = wparam as u16;
        if msg == WM_CLOSE || (msg == WM_COMMAND && command == IDCANCEL as u16) {
            EndDialog(dialog, 0);
            return 1;
        }
        if msg != WM_COMMAND {
            return 0;
        }
        let context =
            (GetWindowLongPtrW(dialog, GWLP_USERDATA) as *const SnapshotPreview<'_>).as_ref();
        let selection = SendDlgItemMessageW(dialog, i32::from(SCOPE), CB_GETCURSEL, 0, 0);
        if let Some(context) = context
            && selection >= 0
            && (selection as usize) < context.columns.len()
        {
            if command == IDOK as u16 {
                EndDialog(dialog, selection + 1);
                return 1;
            }
            if command == SCOPE && (wparam >> 16) as u32 == CBN_SELCHANGE {
                context.fill(dialog, selection as usize);
                return 1;
            }
        }
        0
    }
}
