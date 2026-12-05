use std::{
    io,
    ptr::{null, null_mut},
};

use windowdock_l10n::Locale;
use windowdock_layout::Rect;
use windowdock_updates::UpdateNotes;
use windows_sys::{
    Win32::{
        Foundation::HWND,
        Graphics::Gdi::{DEFAULT_GUI_FONT, GetStockObject},
        UI::WindowsAndMessaging::*,
    },
    core::w,
};

use crate::desktop::ui::{Button, wide};

pub(in crate::desktop::view) const NOTES: u16 = 7;
pub(in crate::desktop::view) const CLOSE_NOTES: u16 = 8;

pub(in crate::desktop::view) struct NotesPage {
    pub tab: Button,
    pub close: Button,
    pub active: bool,
    pub anchor_workspace: String,
    text: HWND,
    bounds: Option<Rect>,
}

impl NotesPage {
    pub fn new(
        owner: HWND,
        locale: Locale,
        workspace: &str,
        notes: UpdateNotes,
    ) -> io::Result<Self> {
        let heading = locale
            .get("Update.WhatsNewVersion")
            .replace("{0}", &notes.version);
        let text = wide(&format!(
            "{heading}\r\n\r\n{}",
            readable_notes(&notes.notes)
        ));
        let tab = Button::create(owner, NOTES, locale.get("Update.WhatsNew"))?;
        let close = Button::create(owner, CLOSE_NOTES, "×")?;
        // SAFETY: The control belongs to the UI thread and copies the full UTF-16 content.
        // Only plain text is written here. URLs in remote release notes are inert.
        let control = unsafe {
            let control = CreateWindowExW(
                0,
                w!("EDIT"),
                w!(""),
                WS_CHILD
                    | WS_TABSTOP
                    | WS_VSCROLL
                    | (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32,
                0,
                0,
                0,
                0,
                owner,
                null_mut(),
                null_mut(),
                null(),
            );
            if control.is_null() {
                return Err(io::Error::last_os_error());
            }
            SendMessageW(
                control,
                WM_SETFONT,
                GetStockObject(DEFAULT_GUI_FONT) as usize,
                0,
            );
            SetWindowTextW(control, text.as_ptr());
            control
        };
        Ok(Self {
            tab,
            close,
            active: true,
            anchor_workspace: workspace.to_owned(),
            text: control,
            bounds: None,
        })
    }

    pub fn position(&mut self, workspace: &str, bounds: Rect) -> bool {
        if self.anchor_workspace != workspace {
            self.active = false;
        }
        let next = self.active.then_some(bounds);
        if next != self.bounds {
            // SAFETY: The native control belongs to this editor and lives on its UI thread.
            unsafe {
                if let Some(bounds) = next {
                    SetWindowPos(
                        self.text,
                        null_mut(),
                        bounds.x,
                        bounds.y,
                        bounds.width,
                        bounds.height,
                        SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
                    );
                } else {
                    ShowWindow(self.text, SW_HIDE);
                }
            }
            self.bounds = next;
        }
        self.active
    }
}

impl Drop for NotesPage {
    fn drop(&mut self) {
        // SAFETY: The note editor belongs to this window thread and is dropped with its page.
        unsafe { DestroyWindow(self.text) };
    }
}

fn readable_notes(markdown: &str) -> String {
    markdown
        .lines()
        .map(|line| {
            line.trim_start_matches('#')
                .trim_start()
                .replace("**", "")
                .replace('`', "")
        })
        .collect::<Vec<_>>()
        .join("\r\n")
}
