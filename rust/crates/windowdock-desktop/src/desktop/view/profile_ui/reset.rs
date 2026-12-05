use std::io;

use windowdock_l10n::Locale;
use windowdock_profile::ResetOptions;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    System::SystemServices::SS_NOPREFIX,
    UI::{
        Controls::{BST_CHECKED, BST_UNCHECKED, CheckDlgButton, IsDlgButtonChecked},
        Input::KeyboardAndMouse::EnableWindow,
        WindowsAndMessaging::*,
    },
};

use super::{BUTTON, LABEL, STATIC};
use crate::desktop::{dialogs::DialogTemplate, ui::wide};

pub(super) const ALL: u16 = 10;
const RESET_STATUS: u16 = 11;
pub(super) const FIRST_CATEGORY: u16 = 20;

const CATEGORIES: [(ResetOptions, &str, &str); 12] = [
    (
        ResetOptions::LAYOUT,
        "ProfileReset.Layout",
        "ProfileReset.Layout.Detail",
    ),
    (
        ResetOptions::STARTUP,
        "ProfileReset.Startup",
        "ProfileReset.Startup.Detail",
    ),
    (
        ResetOptions::PENDING_WINDOWS,
        "ProfileReset.PendingWindows",
        "ProfileReset.PendingWindows.Detail",
    ),
    (
        ResetOptions::SAVED_WINDOWS,
        "ProfileReset.SavedWindows",
        "ProfileReset.SavedWindows.Detail",
    ),
    (
        ResetOptions::PROJECTS,
        "ProfileReset.Projects",
        "ProfileReset.Projects.Detail",
    ),
    (
        ResetOptions::RULES,
        "ProfileReset.Rules",
        "ProfileReset.Rules.Detail",
    ),
    (
        ResetOptions::APPEARANCE,
        "ProfileReset.Appearance",
        "ProfileReset.Appearance.Detail",
    ),
    (
        ResetOptions::PREFERENCES,
        "ProfileReset.Preferences",
        "ProfileReset.Preferences.Detail",
    ),
    (
        ResetOptions::AGENT_DATA,
        "ProfileReset.AgentData",
        "ProfileReset.AgentData.Detail",
    ),
    (
        ResetOptions::TERMINAL_HISTORY,
        "ProfileReset.TerminalHistory",
        "ProfileReset.TerminalHistory.Detail",
    ),
    (
        ResetOptions::SNAPSHOTS,
        "ProfileReset.Snapshots",
        "ProfileReset.Snapshots.Detail",
    ),
    (
        ResetOptions::DIAGNOSTICS,
        "ProfileReset.Diagnostics",
        "ProfileReset.Diagnostics.Detail",
    ),
];

pub(super) fn reset_dialog(
    owner: HWND,
    locale: Locale,
    profile: &str,
) -> io::Result<Option<ResetOptions>> {
    let mut template = DialogTemplate::new(locale.get("ProfileReset.Title"), [568, 294]);
    template.item(
        STATIC,
        LABEL,
        [10, 8, 548, 22],
        SS_NOPREFIX,
        &format!("{} · {profile}", locale.get("ProfileReset.ActiveProfile")),
    );
    template.item(
        STATIC,
        LABEL,
        [10, 33, 548, 24],
        SS_NOPREFIX,
        locale.get("ProfileReset.Scope"),
    );
    template.item(
        BUTTON,
        ALL,
        [10, 59, 548, 14],
        WS_TABSTOP | BS_AUTOCHECKBOX as u32,
        locale.get("ProfileReset.SelectAll"),
    );
    for (index, (_, key, detail)) in CATEGORIES.iter().enumerate() {
        let x = 10 + (index as u16 / 6) * 278;
        let y = 81 + (index as u16 % 6) * 29;
        template.item(
            BUTTON,
            FIRST_CATEGORY + index as u16,
            [x, y, 270, 12],
            WS_TABSTOP | BS_AUTOCHECKBOX as u32,
            locale.get(key),
        );
        template.item(
            STATIC,
            LABEL,
            [x + 11, y + 13, 253, 16],
            SS_NOPREFIX,
            locale.get(detail),
        );
    }
    template.item(STATIC, RESET_STATUS, [10, 259, 305, 27], SS_NOPREFIX, "");
    template.item(
        BUTTON,
        IDOK as u16,
        [321, 267, 137, 17],
        WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        locale.get("ProfileReset.Apply"),
    );
    template.item(
        BUTTON,
        IDCANCEL as u16,
        [466, 267, 92, 17],
        WS_TABSTOP | BS_PUSHBUTTON as u32,
        locale.get("EditorWindow.Cancel"),
    );
    // SAFETY: The locale rounds through WM_INITDIALOG as a pointer valid for this
    // synchronous call. The native dialog holds all control handles.
    let result = unsafe { template.show(owner, Some(reset_proc), (&raw const locale) as LPARAM) }?;
    Ok(u16::try_from(result)
        .ok()
        .and_then(ResetOptions::from_bits)
        .filter(|options| *options != ResetOptions::NONE))
}

fn reset_selection(dialog: HWND) -> ResetOptions {
    let mut options = ResetOptions::NONE;
    for (index, (flag, _, _)) in CATEGORIES.iter().enumerate() {
        // SAFETY: The callback owns this live modal dialog and its category controls.
        if unsafe { IsDlgButtonChecked(dialog, i32::from(FIRST_CATEGORY) + index as i32) }
            == BST_CHECKED
        {
            options |= *flag;
        }
    }
    options
}

fn refresh_reset(dialog: HWND, locale: Locale) {
    let options = reset_selection(dialog);
    let status = match options {
        ResetOptions::NONE => locale.get("ProfileReset.ChooseCategory").to_owned(),
        ResetOptions::ALL => locale.get("ProfileReset.FullReset").to_owned(),
        options => locale
            .get("ProfileReset.SelectedCount")
            .replace("{0}", &options.bits().count_ones().to_string()),
    };
    // SAFETY: The synchronous dialog owns these controls and copies the terminated label.
    unsafe {
        CheckDlgButton(
            dialog,
            i32::from(ALL),
            if options == ResetOptions::ALL {
                BST_CHECKED
            } else {
                BST_UNCHECKED
            },
        );
        SetDlgItemTextW(dialog, i32::from(RESET_STATUS), wide(&status).as_ptr());
        EnableWindow(
            GetDlgItem(dialog, IDOK),
            i32::from(options != ResetOptions::NONE),
        );
    }
}

unsafe extern "system" fn reset_proc(
    dialog: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    // SAFETY: Template::show keeps the Locale pointer live, and all user32 calls in this
    // procedure use its modal dialog and controls on the creating thread.
    unsafe {
        if msg == WM_INITDIALOG {
            SetWindowLongPtrW(dialog, GWLP_USERDATA, lparam);
            refresh_reset(dialog, *(lparam as *const Locale));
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
        if command == IDOK as u16 {
            let options = reset_selection(dialog);
            if options != ResetOptions::NONE {
                EndDialog(dialog, options.bits() as isize);
            }
            return 1;
        }
        if command == ALL {
            let selected = IsDlgButtonChecked(dialog, i32::from(ALL));
            for index in 0..CATEGORIES.len() {
                CheckDlgButton(dialog, i32::from(FIRST_CATEGORY) + index as i32, selected);
            }
        }
        if let Some(locale) = (GetWindowLongPtrW(dialog, GWLP_USERDATA) as *const Locale).as_ref() {
            refresh_reset(dialog, *locale);
        }
        1
    }
}
