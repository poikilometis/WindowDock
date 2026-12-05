use std::{io, ptr::null_mut};

use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{
        CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET,
        DEFAULT_PITCH, DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DeleteObject,
        DrawTextW, FillRect, FrameRect, HDC, HFONT, InvalidateRect, OUT_DEFAULT_PRECIS,
        SelectObject, SetBkMode, SetTextColor, TRANSPARENT, UpdateWindow,
    },
    UI::{
        Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_SELECTED},
        WindowsAndMessaging::{
            AppendMenuW, BS_OWNERDRAW, CreatePopupMenu, CreateWindowExW, DestroyMenu,
            DestroyWindow, GetWindowRect, HMENU, MB_ICONERROR, MB_OK, MF_GRAYED, MF_POPUP,
            MF_STRING, MessageBoxW, SW_HIDE, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW,
            SetWindowPos, ShowWindow, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTALIGN,
            TPM_RIGHTBUTTON, TrackPopupMenuEx, WS_CHILD, WS_TABSTOP,
        },
    },
};

use windowdock_layout::Rect;

pub(super) fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16()
        .map(|unit| if unit == 0 { 0xfffd } else { unit })
        .chain([0])
        .collect()
}

const fn rgb(red: u8, green: u8, blue: u8) -> u32 {
    u32::from_le_bytes([red, green, blue, 0])
}

#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub background: u32,
    pub chrome: u32,
    pub border: u32,
    pub control: u32,
    pub selected: u32,
    pub pressed: u32,
    pub text: u32,
    pub secondary: u32,
    pub focus: u32,
}

impl Palette {
    pub fn from_theme(theme: &str) -> Self {
        if theme == "light" {
            return Self {
                background: rgb(239, 240, 243),
                chrome: rgb(249, 249, 251),
                border: rgb(210, 212, 218),
                control: rgb(255, 255, 255),
                selected: rgb(220, 232, 250),
                pressed: rgb(199, 222, 251),
                text: rgb(29, 29, 31),
                secondary: rgb(100, 101, 109),
                focus: rgb(0, 100, 220),
            };
        }
        if theme == "beams" {
            return Self {
                background: rgb(9, 12, 21),
                chrome: rgb(23, 29, 44),
                border: rgb(52, 66, 95),
                control: rgb(35, 48, 73),
                selected: rgb(42, 62, 99),
                pressed: rgb(48, 71, 115),
                text: rgb(243, 246, 255),
                secondary: rgb(173, 186, 210),
                focus: rgb(160, 197, 255),
            };
        }
        Self {
            background: rgb(24, 25, 29),
            chrome: rgb(34, 35, 40),
            border: rgb(64, 65, 74),
            control: rgb(46, 47, 54),
            selected: rgb(50, 65, 87),
            pressed: rgb(56, 76, 105),
            text: rgb(244, 244, 247),
            secondary: rgb(170, 171, 181),
            focus: rgb(139, 188, 255),
        }
    }
}

pub(super) fn scaled(dpi: u32, logical: i32) -> i32 {
    let physical = i64::from(logical) * i64::from(dpi.max(96));
    ((physical + 48) / 96).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

pub(super) fn native_rect(rect: Rect) -> RECT {
    RECT {
        left: rect.x,
        top: rect.y,
        right: rect.x.saturating_add(rect.width),
        bottom: rect.y.saturating_add(rect.height),
    }
}

pub(super) struct Button {
    pub hwnd: HWND,
    pub label: String,
    bounds: Option<Rect>,
}

impl Button {
    pub fn bounds(&self) -> Option<Rect> {
        self.bounds
    }

    pub fn create(window: HWND, id: u16, label: impl Into<String>) -> io::Result<Self> {
        let label = label.into();
        let caption = wide(&label);
        // SAFETY: Caption and class are NUL-terminated, and the live parent owns the control.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                windows_sys::core::w!("BUTTON"),
                caption.as_ptr(),
                WS_CHILD | WS_TABSTOP | BS_OWNERDRAW as u32,
                0,
                0,
                0,
                0,
                window,
                usize::from(id) as _,
                null_mut(),
                null_mut(),
            )
        };
        if hwnd.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            hwnd,
            label,
            bounds: None,
        })
    }

    pub fn position(&mut self, bounds: Option<Rect>) {
        if self.bounds == bounds {
            return;
        }
        // SAFETY: The control belongs to the calling UI thread and self holds its handle.
        let changed = unsafe {
            if let Some(rect) = bounds {
                SetWindowPos(
                    self.hwnd,
                    null_mut(),
                    rect.x,
                    rect.y,
                    rect.width,
                    rect.height,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
                ) != 0
            } else {
                ShowWindow(self.hwnd, SW_HIDE);
                true
            }
        };
        if changed {
            self.bounds = bounds;
        }
    }
}

impl Button {
    pub fn label(&mut self, label: String) {
        if self.label == label {
            return;
        }
        let text = wide(&label);
        // SAFETY: The control belongs to this UI thread. Win32 copies the terminated label.
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::SetWindowTextW(self.hwnd, text.as_ptr());
        }
        self.label = label;
        redraw(self.hwnd);
    }
}

impl Drop for Button {
    fn drop(&mut self) {
        // SAFETY: The child controls are destroyed on their creation thread, before the parent.
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}

pub(super) struct Font(HFONT);

impl Font {
    pub fn new(dpi: u32) -> Self {
        // SAFETY: The font name is a static NUL-terminated UTF-16 literal.
        Self(unsafe {
            CreateFontW(
                -scaled(dpi, 13),
                0,
                0,
                0,
                500,
                0,
                0,
                0,
                u32::from(DEFAULT_CHARSET),
                u32::from(OUT_DEFAULT_PRECIS),
                u32::from(CLIP_DEFAULT_PRECIS),
                u32::from(CLEARTYPE_QUALITY),
                u32::from(DEFAULT_PITCH),
                windows_sys::core::w!("Segoe UI"),
            )
        })
    }

    pub fn text(&self, dc: HDC, label: &str, mut rect: RECT, color: u32, alignment: u32) {
        let caption = wide(label);
        // SAFETY: The caller supplies a paint DC. The strings and rect outlive the call, and GDI state is restored.
        unsafe {
            let previous_font = if self.0.is_null() {
                null_mut()
            } else {
                SelectObject(dc, self.0)
            };
            let previous_mode = SetBkMode(dc, TRANSPARENT as i32);
            let previous_color = SetTextColor(dc, color);
            DrawTextW(
                dc,
                caption.as_ptr(),
                -1,
                &mut rect,
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX | alignment,
            );
            SetTextColor(dc, previous_color);
            SetBkMode(dc, previous_mode);
            if !previous_font.is_null() {
                SelectObject(dc, previous_font);
            }
        }
    }
}

impl Drop for Font {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: The font belongs to self and is not selected in any DC when this is called.
            unsafe {
                DeleteObject(self.0);
            }
        }
    }
}

pub(super) fn fill(dc: HDC, rect: &RECT, color: u32) {
    paint_brush(dc, rect, color, false);
}

fn paint_brush(dc: HDC, rect: &RECT, color: u32, frame: bool) {
    // SAFETY: The caller supplies a paint DC and a valid rect. The owned brush is destroyed after the call.
    unsafe {
        let brush = CreateSolidBrush(color);
        if !brush.is_null() {
            if frame {
                FrameRect(dc, rect, brush);
            } else {
                FillRect(dc, rect, brush);
            }
            DeleteObject(brush);
        }
    }
}

pub(super) fn draw_button(
    item: &DRAWITEMSTRUCT,
    label: &str,
    font: &Font,
    palette: Palette,
    selected: bool,
    dpi: u32,
) {
    draw_button_surface(item, label, font, palette, selected, dpi, |_, _| {});
}

pub(super) fn draw_button_surface(
    item: &DRAWITEMSTRUCT,
    label: &str,
    font: &Font,
    palette: Palette,
    selected: bool,
    dpi: u32,
    surface: impl FnOnce(HDC, &RECT),
) {
    let background = if item.itemState & ODS_SELECTED != 0 {
        palette.pressed
    } else if selected {
        palette.selected
    } else {
        palette.control
    };
    let border = if item.itemState & ODS_FOCUS != 0 {
        palette.focus
    } else {
        palette.border
    };
    let rect = item.rcItem;
    fill(item.hDC, &rect, background);
    surface(item.hDC, &rect);
    paint_brush(item.hDC, &rect, border, true);
    let padding = scaled(dpi, 8).min((rect.right - rect.left).max(0) / 2);
    font.text(
        item.hDC,
        label,
        RECT {
            left: rect.left + padding,
            right: rect.right - padding,
            ..rect
        },
        palette.text,
        0,
    );
}

pub(super) fn popup(
    owner: HWND,
    anchor: HWND,
    labels: impl IntoIterator<Item = (String, bool)>,
) -> Option<usize> {
    let menu = PopupMenu::new()?;
    let mut count = 0;
    for (index, (label, enabled)) in labels.into_iter().enumerate() {
        if !menu.append(&label, index + 1, if enabled { 0 } else { MF_GRAYED }) {
            break;
        }
        count += 1;
    }
    if count == 0 {
        return None;
    }
    menu.select(owner, anchor, false)
        .filter(|index| *index < count)
}

pub(super) enum MenuItem<T> {
    Command(String, bool, T),
    Branch(String, Vec<Self>),
}

pub(super) fn popup_tree<T>(owner: HWND, anchor: HWND, items: Vec<MenuItem<T>>) -> Option<T> {
    let mut actions = Vec::new();
    let menu = build_menu(items, &mut actions)?;
    let index = menu.select(owner, anchor, true)?;
    (index < actions.len()).then(|| actions.swap_remove(index))
}

fn build_menu<T>(items: Vec<MenuItem<T>>, actions: &mut Vec<T>) -> Option<PopupMenu> {
    let menu = PopupMenu::new()?;
    for item in items {
        match item {
            MenuItem::Command(label, enabled, action) => {
                if !menu.append(
                    &label,
                    actions.len() + 1,
                    if enabled { 0 } else { MF_GRAYED },
                ) {
                    return None;
                }
                actions.push(action);
            }
            MenuItem::Branch(label, items) => {
                let mut submenu = build_menu(items, actions)?;
                if !menu.append(&label, submenu.0 as usize, MF_POPUP) {
                    return None;
                }
                // The parent now owns the submenu and releases it in DestroyMenu.
                submenu.0 = null_mut();
            }
        }
    }
    Some(menu)
}

struct PopupMenu(HMENU);

impl PopupMenu {
    fn new() -> Option<Self> {
        // SAFETY: The resulting menu is owned by this value until it is attached to a parent.
        let menu = unsafe { CreatePopupMenu() };
        (!menu.is_null()).then_some(Self(menu))
    }

    fn append(&self, label: &str, id: usize, flags: u32) -> bool {
        let label = wide(&label.replace('&', "&&"));
        // SAFETY: The menu is live and copies the terminated label. For MF_POPUP, id is a
        // live menu that the caller relinquishes after a successful append.
        unsafe { AppendMenuW(self.0, MF_STRING | flags, id, label.as_ptr()) != 0 }
    }

    fn select(&self, owner: HWND, anchor: HWND, align_right: bool) -> Option<usize> {
        let mut rect = RECT::default();
        // SAFETY: Owner and anchor are on the current thread. The menu and RECT stay live.
        let selected = unsafe {
            if GetWindowRect(anchor, &mut rect) == 0 {
                return None;
            }
            let (align, x) = if align_right {
                (TPM_RIGHTALIGN, rect.right)
            } else {
                (TPM_LEFTALIGN, rect.left)
            };
            TrackPopupMenuEx(
                self.0,
                align | TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                x,
                rect.bottom,
                owner,
                std::ptr::null(),
            )
        };
        usize::try_from(selected).ok()?.checked_sub(1)
    }
}

impl Drop for PopupMenu {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: This value uniquely owns the menu and its attached submenus.
            unsafe { DestroyMenu(self.0) };
        }
    }
}

#[cfg(test)]
#[test]
fn native_submenus_keep_unique_command_ids_and_are_destroyed_with_the_parent() {
    use MenuItem::{Branch, Command};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetMenuItemID, GetMenuState, GetSubMenu, IsMenu, MF_BYPOSITION,
    };

    let items = vec![
        Command("Collect".into(), true, "collect"),
        Branch(
            "Workspaces".into(),
            vec![Command("Restore".into(), false, "restore")],
        ),
        Command("Help".into(), true, "help"),
    ];
    let mut actions = Vec::new();
    let menu = build_menu(items, &mut actions).unwrap();
    // SAFETY: These queries use the live menus created on this thread. IsMenu also accepts
    // a destroyed handle and reports that it no longer identifies a menu.
    unsafe {
        let submenu = GetSubMenu(menu.0, 1);
        assert_ne!(IsMenu(submenu), 0);
        assert_eq!(GetMenuItemID(menu.0, 0), 1);
        assert_eq!(GetMenuItemID(submenu, 0), 2);
        assert_eq!(GetMenuItemID(menu.0, 2), 3);
        assert_eq!(
            GetMenuState(submenu, 0, MF_BYPOSITION) & MF_GRAYED,
            MF_GRAYED
        );
        assert_eq!(actions, ["collect", "restore", "help"]);
        drop(menu);
        assert_eq!(IsMenu(submenu), 0);
    }
}

pub(super) fn redraw(window: HWND) {
    // SAFETY: The window lives on this thread. Null means invalidate its entire client region.
    unsafe {
        InvalidateRect(window, std::ptr::null(), 0);
    }
}

pub(super) fn report(window: HWND, message: &str) {
    let message = wide(message);
    // SAFETY: Both strings are terminated and live through the synchronous dialog call.
    unsafe {
        MessageBoxW(
            window,
            message.as_ptr(),
            windows_sys::core::w!("WindowDock"),
            MB_OK | MB_ICONERROR,
        );
        UpdateWindow(window);
    }
}
