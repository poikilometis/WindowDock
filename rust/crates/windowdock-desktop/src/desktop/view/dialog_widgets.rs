use std::io;

use windowdock_l10n::Locale;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::{
        Controls::{BST_CHECKED, CheckDlgButton, EM_SETLIMITTEXT, IsDlgButtonChecked},
        Input::KeyboardAndMouse::{EnableWindow, SetFocus},
        WindowsAndMessaging::*,
    },
};

use crate::desktop::{dialogs::DialogTemplate, ui::wide};

pub(super) const OK: u16 = IDOK as u16;
pub(super) const CANCEL: u16 = IDCANCEL as u16;

pub(super) fn label(template: &mut DialogTemplate, rect: [u16; 4], text: &str) {
    template.item(0x82, u16::MAX, rect, 0, text);
}

pub(super) fn input(template: &mut DialogTemplate, id: u16, rect: [u16; 4]) {
    template.item(
        0x81,
        id,
        rect,
        WS_BORDER | WS_TABSTOP | ES_AUTOHSCROLL as u32,
        "",
    );
}

pub(super) fn multiline(template: &mut DialogTemplate, id: u16, rect: [u16; 4]) {
    template.item(
        0x81,
        id,
        rect,
        WS_BORDER
            | WS_TABSTOP
            | WS_VSCROLL
            | (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32,
        "",
    );
}

pub(super) fn list(template: &mut DialogTemplate, id: u16, rect: [u16; 4], multi: bool) {
    let style = LBS_NOTIFY | LBS_NOINTEGRALHEIGHT | if multi { LBS_EXTENDEDSEL } else { 0 };
    template.item(
        0x83,
        id,
        rect,
        WS_BORDER | WS_VSCROLL | WS_TABSTOP | style as u32,
        "",
    );
}

pub(super) fn combo(template: &mut DialogTemplate, id: u16, rect: [u16; 4]) {
    template.item(
        0x85,
        id,
        rect,
        WS_VSCROLL | WS_TABSTOP | CBS_DROPDOWNLIST as u32,
        "",
    );
}

pub(super) fn check(template: &mut DialogTemplate, id: u16, rect: [u16; 4], text: &str) {
    template.item(0x80, id, rect, WS_TABSTOP | BS_AUTOCHECKBOX as u32, text);
}

pub(super) fn button(template: &mut DialogTemplate, id: u16, rect: [u16; 4], text: &str) {
    let style = if id == OK {
        BS_DEFPUSHBUTTON
    } else {
        BS_PUSHBUTTON
    };
    template.item(0x80, id, rect, WS_TABSTOP | style as u32, text);
}

pub(super) fn footer(template: &mut DialogTemplate, locale: Locale, y: u16, ok: &str) {
    button(template, OK, [286, y, 80, 16], ok);
    button(
        template,
        CANCEL,
        [374, y, 80, 16],
        locale.get("EditorWindow.Cancel"),
    );
}

#[derive(Clone, Copy)]
pub(super) struct Dialog(HWND);

impl Dialog {
    pub fn hwnd(self) -> HWND {
        self.0
    }

    pub fn edit(self, id: u16, text: &str, limit: usize) {
        self.message(id, EM_SETLIMITTEXT, limit, 0);
        self.set_text(id, text);
    }

    pub fn set_text(self, id: u16, text: &str) {
        let text = wide(text);
        // SAFETY: this is a native control in our dialog and the UTF-16 string is copied.
        unsafe { SetDlgItemTextW(self.0, i32::from(id), text.as_ptr()) };
    }

    pub fn text(self, id: u16, limit: usize) -> String {
        // SAFETY: The control belongs to the current thread's active modal dialog.
        let length = unsafe { GetWindowTextLengthW(self.control(id)) }.max(0) as usize;
        let mut text = vec![0_u16; limit.min(length) + 1];
        // SAFETY: the live dialog owns the control and the buffer accepts up to limit + 1 units.
        let length =
            unsafe { GetDlgItemTextW(self.0, i32::from(id), text.as_mut_ptr(), text.len() as i32) };
        String::from_utf16_lossy(&text[..length as usize])
    }

    pub fn check(self, id: u16, set: bool) {
        // SAFETY: updates a checkbox belonging to the live dialog.
        unsafe { CheckDlgButton(self.0, i32::from(id), if set { BST_CHECKED } else { 0 }) };
    }

    pub fn checked(self, id: u16) -> bool {
        // SAFETY: reads a checkbox belonging to the live dialog.
        unsafe { IsDlgButtonChecked(self.0, i32::from(id)) == BST_CHECKED }
    }

    pub fn options(
        self,
        id: u16,
        options: impl IntoIterator<Item = impl AsRef<str>>,
        selected: usize,
    ) {
        self.message(id, CB_RESETCONTENT, 0, 0);
        for option in options {
            let text = wide(option.as_ref());
            self.message(id, CB_ADDSTRING, 0, text.as_ptr() as LPARAM);
        }
        self.message(id, CB_SETCURSEL, selected, 0);
    }

    pub fn choice(self, id: u16) -> Option<usize> {
        usize::try_from(self.message(id, CB_GETCURSEL, 0, 0)).ok()
    }

    pub fn rows(self, id: u16, rows: impl IntoIterator<Item = impl AsRef<str>>, multi: bool) {
        self.message(id, WM_SETREDRAW, 0, 0);
        self.message(id, LB_RESETCONTENT, 0, 0);
        for row in rows {
            let text = wide(row.as_ref());
            self.message(id, LB_ADDSTRING, 0, text.as_ptr() as LPARAM);
        }
        if !multi {
            self.message(id, LB_SETCURSEL, 0, 0);
        }
        self.message(id, WM_SETREDRAW, 1, 0);
        crate::desktop::ui::redraw(self.control(id));
    }

    pub fn selected(self, id: u16, multi: bool) -> Vec<usize> {
        if !multi {
            return usize::try_from(self.message(id, LB_GETCURSEL, 0, 0))
                .ok()
                .into_iter()
                .collect();
        }
        let count = usize::try_from(self.message(id, LB_GETSELCOUNT, 0, 0)).unwrap_or_default();
        if count == 0 {
            return Vec::new();
        }
        let mut indices = vec![0_i32; count];
        let actual = self.message(id, LB_GETSELITEMS, count, indices.as_mut_ptr() as LPARAM);
        indices
            .into_iter()
            .take(usize::try_from(actual).unwrap_or_default())
            .filter_map(|index| usize::try_from(index).ok())
            .collect()
    }

    pub fn select(self, id: u16, index: usize) {
        self.message(id, LB_SETCURSEL, index, 0);
    }

    pub fn enable(self, id: u16, enabled: bool) {
        // SAFETY: controls belong to our live dialog on this thread.
        unsafe { EnableWindow(self.control(id), i32::from(enabled)) };
    }

    pub fn focus(self, id: u16) {
        // SAFETY: controls belong to our live dialog on this thread.
        unsafe { SetFocus(self.control(id)) };
    }

    pub fn done(self) {
        // SAFETY: this handle is the synchronous modal dialog owned by this callback.
        unsafe { EndDialog(self.0, 1) };
    }

    pub fn tick(self, milliseconds: u32) {
        // SAFETY: The timer is owned by this live dialog and removed with it.
        unsafe { SetTimer(self.0, 1, milliseconds, None) };
    }

    fn control(self, id: u16) -> HWND {
        // SAFETY: the live modal dialog owns all controls queried by their registered ids.
        unsafe { GetDlgItem(self.0, i32::from(id)) }
    }

    fn message(self, id: u16, message: u32, wparam: WPARAM, lparam: LPARAM) -> isize {
        // SAFETY: synchronous, limited to our own control. Callers hold strings and output
        // buffers for the duration of the relevant message.
        unsafe { SendDlgItemMessageW(self.0, i32::from(id), message, wparam, lparam) }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Event {
    Init,
    Command { id: u16, code: u16 },
    Tick,
}

struct Callback<'a>(&'a dyn Fn(Dialog, Event));

pub(super) fn show(
    owner: HWND,
    template: DialogTemplate,
    callback: &dyn Fn(Dialog, Event),
) -> io::Result<()> {
    let callback = Callback(callback);
    // SAFETY: the stack callback and referenced closure outlive this synchronous dialog call.
    unsafe { template.show(owner, Some(dialog_proc), (&raw const callback) as LPARAM) }.map(drop)
}

unsafe extern "system" fn dialog_proc(
    dialog: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    // SAFETY: the sole stored pointer refers to a stack callback borrowed through show().
    // Each event runs on this thread. Native dialog callbacks may be reentrant.
    unsafe {
        if message == WM_INITDIALOG {
            SetWindowLongPtrW(dialog, GWLP_USERDATA, lparam);
            let callback = &*(lparam as *const Callback<'_>);
            (callback.0)(Dialog(dialog), Event::Init);
            return 0;
        }
        if message == WM_CLOSE || message == WM_COMMAND && wparam as u16 == CANCEL {
            EndDialog(dialog, 0);
            return 1;
        }
        if message == WM_COMMAND || (message == WM_TIMER && wparam == 1) {
            let callback = GetWindowLongPtrW(dialog, GWLP_USERDATA) as *const Callback<'_>;
            if let Some(callback) = callback.as_ref() {
                (callback.0)(
                    Dialog(dialog),
                    if message == WM_TIMER {
                        Event::Tick
                    } else {
                        Event::Command {
                            id: wparam as u16,
                            code: (wparam >> 16) as u16,
                        }
                    },
                );
                return 1;
            }
        }
    }
    0
}
