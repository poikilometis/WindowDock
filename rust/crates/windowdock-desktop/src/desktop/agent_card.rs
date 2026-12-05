use std::{
    io,
    mem::size_of,
    ptr::{null, null_mut},
};

use windowdock_l10n::Locale;
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, RECT, WPARAM,
        },
        Graphics::Gdi::{COLOR_WINDOW, DEFAULT_GUI_FONT, GetStockObject, GetSysColorBrush},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
    core::w,
};

use super::ui::{scaled, wide};

pub(super) const AGENT_CARD_ACTION: u32 = WM_APP + 2;
const CLASS: *const u16 = w!("WindowDock.Rust.AgentCard");
const LIST: u16 = 110;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Inbox,
    History,
    Live,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Show(Mode),
    Open,
    ToggleRead,
    Snooze,
    Rebind,
    Close,
    Cloud,
}

impl Action {
    pub fn from_command(command: usize) -> Option<Self> {
        Some(match command {
            1 => Self::Show(Mode::Inbox),
            2 => Self::Show(Mode::History),
            3 => Self::Show(Mode::Live),
            4 => Self::Open,
            5 => Self::ToggleRead,
            6 => Self::Snooze,
            7 => Self::Rebind,
            8 => Self::Close,
            9 => Self::Cloud,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Inbox(String),
    Live(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Row {
    pub label: String,
    pub target: Target,
}

pub(super) struct AgentCard {
    hwnd: HWND,
    list: HWND,
    pub mode: Mode,
    rows: Vec<Row>,
    empty: String,
}

impl AgentCard {
    pub fn open(owner: HWND, anchor: HWND, dpi: u32, locale: Locale) -> io::Result<Self> {
        register()?;
        // SAFETY: The owner HWND belongs to this process and all strings live through the native call.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_CONTROLPARENT,
                CLASS,
                wide(locale.get("Workflow.AgentActivity")).as_ptr(),
                WS_POPUP | WS_BORDER | WS_CLIPCHILDREN,
                0,
                0,
                scaled(dpi, 424),
                scaled(dpi, 342),
                owner,
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            )
        };
        if hwnd.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut card = Self {
            hwnd,
            list: null_mut(),
            mode: Mode::Inbox,
            rows: Vec::new(),
            empty: String::new(),
        };
        let row_buttons = [
            (1, "AgentInbox.Inbox", 9, 8, 96),
            (2, "AgentInbox.History", 111, 8, 86),
            (3, "AgentInbox.Live", 203, 8, 82),
            (9, "CloudAgents.Title", 291, 8, 123),
            (4, "Workflow.Open", 9, 302, 70),
            (5, "AgentInbox.MarkRead", 85, 302, 91),
            (6, "AgentInbox.Snooze", 182, 302, 94),
            (7, "AgentInbox.Rebind", 282, 302, 68),
            (8, "BasicDialogs.Close", 356, 302, 57),
        ];
        for (id, key, left, top, width) in row_buttons {
            create_control(
                hwnd,
                id,
                w!("BUTTON"),
                locale.get(key),
                [left, top, width, 29].map(|size| scaled(dpi, size)),
                BS_PUSHBUTTON as u32,
            )?;
        }
        card.list = create_control(
            hwnd,
            LIST,
            w!("LISTBOX"),
            "",
            [9, 44, 405, 250].map(|size| scaled(dpi, size)),
            LBS_NOTIFY as u32 | WS_VSCROLL | WS_BORDER,
        )?;
        card.position(anchor);
        // SAFETY: The newly-created card belongs to the current thread. Showing it was a user action.
        unsafe {
            ShowWindow(hwnd, SW_SHOWNORMAL);
            windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(card.list);
        }
        Ok(card)
    }

    pub fn position(&self, anchor: HWND) {
        let mut header = RECT::default();
        let mut card = RECT::default();
        // SAFETY: Both HWNDs are live. Each RECT pointer is valid for GetWindowRect.
        unsafe {
            if GetWindowRect(anchor, &mut header) != 0 && GetWindowRect(self.hwnd, &mut card) != 0 {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOP,
                    header.right - (card.right - card.left),
                    header.bottom + 5,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                );
            }
        }
    }

    pub fn set_rows(&mut self, rows: Vec<Row>, empty: &str) {
        if rows == self.rows && empty == self.empty {
            return;
        }
        let target = self.selected().cloned();
        self.rows = rows;
        self.empty = empty.to_owned();
        let selected = target
            .and_then(|target| self.rows.iter().position(|row| row.target == target))
            .unwrap_or_default();
        // SAFETY: The list copies the terminated labels synchronously and never retains these pointers.
        unsafe {
            SendMessageW(self.list, WM_SETREDRAW, 0, 0);
            SendMessageW(self.list, LB_RESETCONTENT, 0, 0);
            if self.rows.is_empty() {
                SendMessageW(self.list, LB_ADDSTRING, 0, wide(empty).as_ptr() as LPARAM);
            } else {
                for row in &self.rows {
                    SendMessageW(
                        self.list,
                        LB_ADDSTRING,
                        0,
                        wide(&row.label).as_ptr() as LPARAM,
                    );
                }
                SendMessageW(self.list, LB_SETCURSEL, selected, 0);
            }
            SendMessageW(self.list, WM_SETREDRAW, 1, 0);
            for id in 4..=7 {
                let button = GetDlgItem(self.hwnd, id);
                let enabled =
                    !self.rows.is_empty() && (self.mode != Mode::Live || id == 4 || id == 7);
                windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                    button,
                    i32::from(enabled),
                );
            }
        }
        super::ui::redraw(self.list);
    }

    pub fn selected(&self) -> Option<&Target> {
        // SAFETY: LB_GETCURSEL answers with a scalar index for our live list.
        let index = unsafe { SendMessageW(self.list, LB_GETCURSEL, 0, 0) };
        self.rows
            .get(usize::try_from(index).ok()?)
            .map(|row| &row.target)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }
}

impl Drop for AgentCard {
    fn drop(&mut self) {
        // SAFETY: The popup and controls were created by the same thread that owns this object.
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}

fn register() -> io::Result<()> {
    // SAFETY: All class resources are owned by the OS or by the current executable.
    unsafe {
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            hInstance: GetModuleHandleW(null()),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: GetSysColorBrush(COLOR_WINDOW),
            lpfnWndProc: Some(card_proc),
            lpszClassName: CLASS,
            ..WNDCLASSEXW::default()
        };
        if RegisterClassExW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn create_control(
    parent: HWND,
    id: u16,
    class: *const u16,
    text: &str,
    bounds: [i32; 4],
    style: u32,
) -> io::Result<HWND> {
    let [x, y, width, height] = bounds;
    let text = wide(text);
    // SAFETY: The parent is on this UI thread, and the terminated caption is valid during creation.
    unsafe {
        let window = CreateWindowExW(
            0,
            class,
            text.as_ptr(),
            WS_VISIBLE | WS_CHILD | WS_TABSTOP | style,
            x,
            y,
            width,
            height,
            parent,
            usize::from(id) as _,
            null_mut(),
            null(),
        );
        if window.is_null() {
            return Err(io::Error::last_os_error());
        }
        SendMessageW(
            window,
            WM_SETFONT,
            GetStockObject(DEFAULT_GUI_FONT) as WPARAM,
            1,
        );
        Ok(window)
    }
}

unsafe extern "system" fn card_proc(hwnd: HWND, message: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: The OS provides the HWND and parameters. The owner receives only scalar action IDs.
    unsafe {
        let id = wp as u16;
        let notification = (wp >> 16) as u16;
        let command = match message {
            WM_CLOSE => Some(8),
            WM_COMMAND if id == LIST && notification == LBN_DBLCLK as u16 => Some(4),
            WM_COMMAND if (1..=8).contains(&id) && notification == BN_CLICKED as u16 => Some(id),
            _ => None,
        };
        if let Some(command) = command {
            PostMessageW(
                GetWindow(hwnd, GW_OWNER),
                AGENT_CARD_ACTION,
                usize::from(command),
                0,
            );
            return 0;
        }
        DefWindowProcW(hwnd, message, wp, lp)
    }
}
