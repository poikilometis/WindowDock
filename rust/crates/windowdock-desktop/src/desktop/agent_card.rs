use std::{
    cell::RefCell,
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
        Graphics::Gdi::{
            COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_HIGHLIGHTTEXT, COLOR_HOTLIGHT, COLOR_WINDOW,
            COLOR_WINDOWTEXT, DEFAULT_GUI_FONT, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE,
            DT_VCENTER, DrawFocusRect, DrawTextW, FillRect, GetStockObject, GetSysColor,
            GetSysColorBrush, HDC, SetBkMode, SetTextColor, TRANSPARENT,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_FOCUS, ODS_SELECTED},
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

use super::ui::{scaled, wide};

pub(super) const AGENT_CARD_ACTION: u32 = WM_APP + 2;
const CLASS: *const u16 = w!("WindowDock.Rust.AgentCard");
const LIST: u16 = 110;
const WAITING_ONLY: u16 = 13;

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
    Review,
    SelectionChanged,
    Restore,
    ToggleWaiting,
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
            10 => Self::Review,
            11 => Self::SelectionChanged,
            12 => Self::Restore,
            13 => Self::ToggleWaiting,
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
    pub header: Option<String>,
    pub target: Target,
    pub review: bool,
    pub restore: bool,
    pub needs_attention: bool,
}

#[derive(Default)]
struct ListContent {
    rows: Vec<Row>,
    empty: String,
}

struct CardList {
    dpi: u32,
    content: RefCell<ListContent>,
}

pub(super) struct AgentCard {
    hwnd: HWND,
    list: HWND,
    pub mode: Mode,
    list_state: Box<CardList>,
}

impl AgentCard {
    pub fn open(
        owner: HWND,
        anchor: HWND,
        dpi: u32,
        locale: Locale,
        waiting_only: bool,
    ) -> io::Result<Self> {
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
                scaled(dpi, 378),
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
            list_state: Box::new(CardList {
                dpi,
                content: RefCell::default(),
            }),
        };
        // SAFETY: CardList is boxed and remains at this address until all card controls are destroyed.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&raw const *card.list_state) as isize);
        }
        let row_buttons = [
            (1, "AgentInbox.Inbox", 9, 8, 96),
            (2, "AgentInbox.History", 111, 8, 86),
            (3, "AgentInbox.Live", 203, 8, 82),
            (9, "CloudAgents.Title", 291, 8, 123),
            (10, "TaskFlow.ReviewChanges", 9, 302, 199),
            (12, "AgentInbox.RestoreWindow", 215, 302, 199),
            (4, "Workflow.Open", 9, 338, 70),
            (5, "AgentInbox.MarkRead", 85, 338, 91),
            (6, "AgentInbox.Snooze", 182, 338, 94),
            (7, "AgentInbox.Rebind", 282, 338, 68),
            (8, "BasicDialogs.Close", 356, 338, 57),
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
        let waiting = create_control(
            hwnd,
            WAITING_ONLY,
            w!("BUTTON"),
            locale.get("Workflow.WaitingOnly"),
            [9, 43, 405, 27].map(|size| scaled(dpi, size)),
            (BS_AUTOCHECKBOX | BS_MULTILINE) as u32,
        )?;
        card.list = create_control(
            hwnd,
            LIST,
            w!("LISTBOX"),
            "",
            [9, 44, 405, 250].map(|size| scaled(dpi, size)),
            (LBS_NOTIFY | LBS_OWNERDRAWVARIABLE | LBS_HASSTRINGS | LBS_NOINTEGRALHEIGHT) as u32
                | WS_VSCROLL
                | WS_BORDER,
        )?;
        card.refresh_entry_actions();
        card.position(anchor);
        // SAFETY: The newly-created card belongs to the current thread. Showing it was a user action.
        unsafe {
            SendMessageW(waiting, BM_SETCHECK, usize::from(waiting_only), 0);
            ShowWindow(waiting, SW_HIDE);
            ShowWindow(hwnd, SW_SHOWNORMAL);
            windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(card.list);
        }
        Ok(card)
    }

    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        let live = mode == Mode::Live;
        let dpi = self.list_state.dpi;
        // SAFETY: Both controls are children owned by this card's UI thread.
        unsafe {
            ShowWindow(
                GetDlgItem(self.hwnd, i32::from(WAITING_ONLY)),
                if live { SW_SHOWNA } else { SW_HIDE },
            );
            SetWindowPos(
                self.list,
                null_mut(),
                scaled(dpi, 9),
                scaled(dpi, if live { 74 } else { 44 }),
                scaled(dpi, 405),
                scaled(dpi, if live { 220 } else { 250 }),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    pub fn waiting_only(&self) -> bool {
        // SAFETY: BM_GETCHECK returns the scalar checked state of the card's checkbox.
        unsafe { SendDlgItemMessageW(self.hwnd, i32::from(WAITING_ONLY), BM_GETCHECK, 0, 0) != 0 }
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
        {
            let current = self.list_state.content.borrow();
            if rows == current.rows && empty == current.empty {
                return;
            }
        }
        let target = self.selected();
        self.list_state.content.replace(ListContent {
            rows,
            empty: empty.to_owned(),
        });
        let current = self.list_state.content.borrow();
        let selected = target
            .and_then(|target| current.rows.iter().position(|row| row.target == target))
            .unwrap_or_default();
        let dpi = self.list_state.dpi;
        // SAFETY: The list copies the terminated labels synchronously and never retains these pointers.
        unsafe {
            SendMessageW(self.list, WM_SETREDRAW, 0, 0);
            SendMessageW(self.list, LB_RESETCONTENT, 0, 0);
            if current.rows.is_empty() {
                SendMessageW(self.list, LB_ADDSTRING, 0, wide(empty).as_ptr() as LPARAM);
                SendMessageW(self.list, LB_SETITEMHEIGHT, 0, scaled(dpi, 29) as LPARAM);
            } else {
                for row in &current.rows {
                    let label = row.header.as_ref().map_or_else(
                        || row.label.clone(),
                        |header| format!("{header} · {}", row.label),
                    );
                    let index =
                        SendMessageW(self.list, LB_ADDSTRING, 0, wide(&label).as_ptr() as LPARAM);
                    if let Ok(index) = usize::try_from(index) {
                        let height = scaled(dpi, if row.header.is_some() { 48 } else { 27 });
                        SendMessageW(self.list, LB_SETITEMHEIGHT, index, height as LPARAM);
                    }
                }
                SendMessageW(self.list, LB_SETCURSEL, selected, 0);
            }
            SendMessageW(self.list, WM_SETREDRAW, 1, 0);
            for id in 4..=7 {
                let button = GetDlgItem(self.hwnd, id);
                let enabled =
                    !current.rows.is_empty() && (self.mode != Mode::Live || id == 4 || id == 7);
                windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                    button,
                    i32::from(enabled),
                );
            }
        }
        self.refresh_entry_actions();
        super::ui::redraw(self.list);
    }

    pub fn refresh_entry_actions(&self) {
        let current = self.list_state.content.borrow();
        // SAFETY: the index is read from the list on our live card, and only its buttons are updated.
        unsafe {
            let index = SendMessageW(self.list, LB_GETCURSEL, 0, 0);
            let row = usize::try_from(index)
                .ok()
                .and_then(|index| current.rows.get(index));
            for (id, allowed) in [
                (10, row.is_some_and(|row| row.review)),
                (12, row.is_some_and(|row| row.restore)),
            ] {
                let button = GetDlgItem(self.hwnd, id);
                windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow(
                    button,
                    i32::from(allowed),
                );
                ShowWindow(button, if allowed { SW_SHOWNA } else { SW_HIDE });
            }
        }
    }

    pub fn selected(&self) -> Option<Target> {
        // SAFETY: LB_GETCURSEL answers with a scalar index for our live list.
        let index = unsafe { SendMessageW(self.list, LB_GETCURSEL, 0, 0) };
        self.list_state
            .content
            .borrow()
            .rows
            .get(usize::try_from(index).ok()?)
            .map(|row| row.target.clone())
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }
}

fn paint_row(state: &CardList, item: &DRAWITEMSTRUCT) {
    let Ok(content) = state.content.try_borrow() else {
        return;
    };
    let row = content.rows.get(item.itemID as usize);
    let selected = row.is_some() && item.itemState & ODS_SELECTED != 0;
    let mut bounds = item.rcItem;
    // SAFETY: WM_DRAWITEM supplies this control DC and bounds for the duration of painting.
    unsafe {
        FillRect(item.hDC, &bounds, GetSysColorBrush(COLOR_WINDOW));
        if let Some(header) = row.and_then(|row| row.header.as_ref()) {
            let mut heading = bounds;
            heading.top += scaled(state.dpi, 3);
            heading.bottom = heading.top + scaled(state.dpi, 18);
            draw_line(item.hDC, heading, header, COLOR_GRAYTEXT, state.dpi);
            bounds.top = heading.bottom;
        }
        if selected {
            FillRect(item.hDC, &bounds, GetSysColorBrush(COLOR_HIGHLIGHT));
        }
        let color = match row {
            Some(_) if selected => COLOR_HIGHLIGHTTEXT,
            Some(row) if row.needs_attention => COLOR_HOTLIGHT,
            Some(_) => COLOR_WINDOWTEXT,
            None => COLOR_GRAYTEXT,
        };
        draw_line(
            item.hDC,
            bounds,
            row.map_or(content.empty.as_str(), |row| row.label.as_str()),
            color,
            state.dpi,
        );
        if selected && item.itemState & ODS_FOCUS != 0 {
            DrawFocusRect(item.hDC, &bounds);
        }
    }
}

fn draw_line(
    dc: HDC,
    mut bounds: windows_sys::Win32::Foundation::RECT,
    text: &str,
    color: i32,
    dpi: u32,
) {
    bounds.left += scaled(dpi, 8);
    bounds.right -= scaled(dpi, 8);
    let text = wide(text);
    // SAFETY: The live item DC borrows the text and rectangle only for this paint call.
    unsafe {
        let mode = SetBkMode(dc, TRANSPARENT as i32);
        let previous = SetTextColor(dc, GetSysColor(color));
        DrawTextW(
            dc,
            text.as_ptr(),
            -1,
            &mut bounds,
            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        SetTextColor(dc, previous);
        SetBkMode(dc, mode);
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
            WM_MEASUREITEM if id == LIST && lp != 0 => {
                let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const CardList;
                let item = &mut *(lp as *mut MEASUREITEMSTRUCT);
                if let Some(state) = state.as_ref()
                    && item.CtlID == u32::from(LIST)
                {
                    item.itemHeight = scaled(state.dpi, 27) as u32;
                    return 1;
                }
                None
            }
            WM_DRAWITEM if id == LIST && lp != 0 => {
                let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const CardList;
                let item = &*(lp as *const DRAWITEMSTRUCT);
                if let Some(state) = state.as_ref()
                    && item.CtlID == u32::from(LIST)
                    && item.itemID != u32::MAX
                {
                    paint_row(state, item);
                    return 1;
                }
                None
            }
            WM_CLOSE => Some(8),
            WM_COMMAND if id == LIST && notification == LBN_DBLCLK as u16 => Some(4),
            WM_COMMAND if id == LIST && notification == LBN_SELCHANGE as u16 => Some(11),
            WM_COMMAND
                if ((1..=10).contains(&id) || id == 12 || id == WAITING_ONLY)
                    && notification == BN_CLICKED as u16 =>
            {
                Some(id)
            }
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
