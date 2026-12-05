use std::{collections::VecDeque, mem::size_of, ptr::null_mut};

use windowdock_services::cloud::Agent;
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM},
        UI::{
            Shell::*,
            WindowsAndMessaging::{
                IDI_APPLICATION, LoadIconW, RegisterWindowMessageW, SendMessageW, WM_APP,
                WM_CONTEXTMENU, WM_GETICON,
            },
        },
    },
    core::w,
};

const CALLBACK: u32 = WM_APP + 0xb1;
const MAX_NOTIFICATIONS: usize = 64;

pub(super) enum TrayAction {
    Open,
    Activate(String),
    HookTest(String),
    Cloud(Box<Agent>),
}

pub(super) struct Tray {
    owner: HWND,
    taskbar_message: u32,
    registered: bool,
    next_id: u16,
    pending: VecDeque<(u16, TrayAction)>,
}

impl Tray {
    pub fn new(owner: HWND) -> Self {
        // SAFETY: The registered message name is a static UTF-16 literal.
        let taskbar_message = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        let mut tray = Self {
            owner,
            taskbar_message,
            registered: false,
            next_id: 2,
            pending: VecDeque::new(),
        };
        tray.registered = tray.register(1, false);
        tray
    }

    pub fn notify(&mut self, action: TrayAction, message: &str) -> bool {
        let id = loop {
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1).max(2);
            if !self.pending.iter().any(|(registered, _)| *registered == id) {
                break id;
            }
        };
        let mut data = self.data(id, NIF_INFO);
        put(&mut data.szInfo, message);
        put(&mut data.szInfoTitle, "WindowDock");
        data.dwInfoFlags = NIIF_INFO | NIIF_NOSOUND;
        if !self.register(id, true) {
            return false;
        }
        if !send(NIM_MODIFY, &mut data) {
            self.delete(id);
            return false;
        }
        self.pending.push_back((id, action));
        if self.pending.len() > MAX_NOTIFICATIONS
            && let Some((id, _)) = self.pending.pop_front()
        {
            self.delete(id);
        }
        true
    }

    pub fn message(&mut self, message: u32, parameter: LPARAM) -> Option<TrayAction> {
        if self.taskbar_message != 0 && message == self.taskbar_message {
            self.pending.clear();
            self.registered = self.register(1, false);
            return None;
        }
        if message != CALLBACK {
            return None;
        }
        let event = (parameter as u32) & 0xffff;
        let id = ((parameter as u32) >> 16) as u16;
        if id == 1 && [NIN_SELECT, NIN_SELECT + 1, WM_CONTEXTMENU].contains(&event) {
            return Some(TrayAction::Open);
        }
        if event != NIN_BALLOONUSERCLICK {
            return None;
        }
        let index = self
            .pending
            .iter()
            .position(|(pending, _)| *pending == id)?;
        let (_, target) = self.pending.remove(index)?;
        self.delete(id);
        Some(target)
    }

    fn register(&self, id: u16, hidden: bool) -> bool {
        let flags = NIF_MESSAGE
            | NIF_ICON
            | if hidden {
                NIF_STATE
            } else {
                NIF_TIP | NIF_SHOWTIP
            };
        let mut data = self.data(id, flags);
        data.uCallbackMessage = CALLBACK;
        // SAFETY: The owner is on this UI thread. The class icon and fallback are shared handles.
        data.hIcon = unsafe {
            let icon = SendMessageW(self.owner, WM_GETICON, 0, 0)
                as windows_sys::Win32::UI::WindowsAndMessaging::HICON;
            if icon.is_null() {
                LoadIconW(null_mut(), IDI_APPLICATION)
            } else {
                icon
            }
        };
        if hidden {
            data.dwState = NIS_HIDDEN;
            data.dwStateMask = NIS_HIDDEN;
        } else {
            put(&mut data.szTip, "WindowDock");
        }
        if !send(NIM_ADD, &mut data) {
            return false;
        }
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        if send(NIM_SETVERSION, &mut data) {
            return true;
        }
        self.delete(id);
        false
    }

    fn data(&self, id: u16, flags: u32) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.owner,
            uID: u32::from(id),
            uFlags: flags,
            ..NOTIFYICONDATAW::default()
        }
    }

    fn delete(&self, id: u16) {
        send(NIM_DELETE, &mut self.data(id, 0));
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        for (id, _) in &self.pending {
            self.delete(*id);
        }
        if self.registered {
            self.delete(1);
        }
    }
}

fn send(message: u32, data: &mut NOTIFYICONDATAW) -> bool {
    // SAFETY: The structure has been initialized with the correct size and outlives the call.
    unsafe { Shell_NotifyIconW(message, data) != 0 }
}

fn put<const N: usize>(buffer: &mut [u16; N], text: &str) {
    let mut offset = 0;
    for ch in text.chars().filter(|ch| *ch != '\0') {
        if offset + ch.len_utf16() >= N {
            break;
        }
        offset += ch.encode_utf16(&mut buffer[offset..]).len();
    }
    buffer[offset] = 0;
}
