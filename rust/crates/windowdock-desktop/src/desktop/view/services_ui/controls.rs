use std::{io, sync::mpsc, thread};

use windowdock_l10n::Locale;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::*,
};

use crate::desktop::{dialogs::DialogTemplate, ui::wide};

pub(super) fn label_item(dialog: &mut DialogTemplate, rect: [u16; 4], text: &str) {
    dialog.item(0x82, u16::MAX, rect, 0, text);
}

pub(super) fn label_control(dialog: &mut DialogTemplate, id: u16, rect: [u16; 4]) {
    dialog.item(0x82, id, rect, 0, "");
}

pub(super) fn button_item(dialog: &mut DialogTemplate, id: u16, rect: [u16; 4], text: &str) {
    dialog.item(0x80, id, rect, WS_TABSTOP | BS_PUSHBUTTON as u32, text);
}

pub(super) fn checkbox_item(dialog: &mut DialogTemplate, id: u16, rect: [u16; 4], text: &str) {
    dialog.item(0x80, id, rect, WS_TABSTOP | BS_AUTOCHECKBOX as u32, text);
}

pub(super) fn edit_item(
    dialog: &mut DialogTemplate,
    id: u16,
    rect: [u16; 4],
    multiline: bool,
    readonly: bool,
) {
    let scrolling = if multiline {
        (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32 | WS_VSCROLL
    } else {
        ES_AUTOHSCROLL as u32
    };
    let readonly = if readonly { ES_READONLY as u32 } else { 0 };
    dialog.item(
        0x81,
        id,
        rect,
        WS_TABSTOP | WS_BORDER | scrolling | readonly,
        "",
    );
}

pub(super) fn standard_buttons(dialog: &mut DialogTemplate, locale: Locale, width: u16, top: u16) {
    dialog.item(
        0x80,
        IDOK as u16,
        [width - 164, top, 74, 16],
        WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        locale.get("BackgroundWindow.Save"),
    );
    button_item(
        dialog,
        IDCANCEL as u16,
        [width - 84, top, 74, 16],
        locale.get("EditorWindow.Cancel"),
    );
}

pub(super) const TICK: usize = 1;

pub(super) fn work<T: Send + 'static>(
    label: &str,
    run: impl FnOnce() -> T + Send + 'static,
) -> io::Result<mpsc::Receiver<T>> {
    let (send, receive) = mpsc::sync_channel(1);
    thread::Builder::new().name(label.into()).spawn(move || {
        let _ = send.send(run());
    })?;
    Ok(receive)
}

pub(super) fn set_text(window: HWND, id: u16, text: &str) {
    // SAFETY: Only called for live dialog controls on their owning thread.
    unsafe { SetDlgItemTextW(window, i32::from(id), wide(text).as_ptr()) };
}

pub(super) fn read_text(window: HWND, id: u16, capacity: usize) -> String {
    // SAFETY: The edit is part of the caller's live dialog on its own thread.
    let control = unsafe { GetDlgItem(window, i32::from(id)) };
    // SAFETY: Windows measures the text of the current thread's live edit control.
    let length = unsafe { GetWindowTextLengthW(control) }.max(0) as usize;
    let mut buffer = vec![0; length.min(capacity) + 1];
    // SAFETY: The buffer has this many UTF-16 units and the control is still live.
    let count = unsafe { GetWindowTextW(control, buffer.as_mut_ptr(), buffer.len() as i32) };
    String::from_utf16_lossy(&buffer[..count as usize])
}

pub(super) fn send(window: HWND, id: u16, msg: u32, wparam: WPARAM, lparam: LPARAM) -> isize {
    // SAFETY: Calls target child windows of a live modal dialog, on its own thread.
    // Callers supply the message-specific scalar or a live buffer for a synchronous copy.
    unsafe { SendDlgItemMessageW(window, i32::from(id), msg, wparam, lparam) }
}

pub(super) fn add_string(window: HWND, id: u16, msg: u32, text: &str) {
    // SAFETY: The list or combo box synchronously copies the terminated label.
    unsafe { SendDlgItemMessageW(window, i32::from(id), msg, 0, wide(text).as_ptr() as LPARAM) };
}

pub(super) fn checked(window: HWND, id: u16) -> bool {
    send(window, id, BM_GETCHECK, 0, 0) == 1
}

pub(super) fn set_check(window: HWND, id: u16, checked: bool) {
    send(window, id, BM_SETCHECK, usize::from(checked), 0);
}

pub(super) fn enable(window: HWND, id: u16, enabled: bool) {
    // SAFETY: The control belongs to the caller's live dialog on the UI thread.
    unsafe {
        windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
            GetDlgItem(window, i32::from(id)),
            enabled.into(),
        );
    }
}

pub(super) fn cancel(window: HWND, msg: u32, command: WPARAM) -> isize {
    if msg == WM_CLOSE || (msg == WM_COMMAND && command as u16 == IDCANCEL as u16) {
        // SAFETY: The modal dialog is open, and EndDialog schedules its destruction.
        unsafe { EndDialog(window, 0) };
        1
    } else {
        0
    }
}
