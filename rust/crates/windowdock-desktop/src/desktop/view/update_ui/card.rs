use std::{
    io,
    mem::size_of,
    ptr::{null, null_mut},
    time::Instant,
};

use windowdock_l10n::Locale;
use windowdock_layout::Rect;
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
        },
        Graphics::Gdi::{
            BeginPaint, ClientToScreen, CreateRoundRectRgn, CreateSolidBrush, DeleteObject,
            EndPaint, FillRgn, HDC, PAINTSTRUCT, SetWindowRgn,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{Controls::DRAWITEMSTRUCT, WindowsAndMessaging::*},
    },
    core::w,
};

use crate::desktop::ui::{
    Button, Font, Palette, draw_button, fill, native_rect, redraw, scaled, wide,
};

use super::{UPDATE_ACTION, UpdateAction};

const CLASS: *const u16 = w!("WindowDock.Rust.UpdateCard");
const ANIMATION: usize = 1;
const WIDTH: i32 = 325;
const HEIGHT: i32 = 112;
const RADIUS: i32 = 22;

pub(super) struct UpdateCard {
    window: HWND,
    paint: Box<CardPaint>,
    buttons: Vec<Button>,
}

struct CardPaint {
    started: Instant,
    dpi: u32,
    palette: Palette,
    font: Font,
    title: String,
    locale: Locale,
    animated: bool,
}

impl UpdateCard {
    pub fn new(
        owner: HWND,
        dpi: u32,
        palette: Palette,
        locale: Locale,
        version: &str,
    ) -> io::Result<Self> {
        let paint = Box::new(CardPaint {
            started: Instant::now(),
            dpi,
            palette,
            font: Font::new(dpi),
            title: locale.get("Update.Available").replace("{0}", version),
            locale,
            animated: motion_enabled(),
        });
        // SAFETY: The class uses the immutable paint state until the popup is destroyed.
        // The owner belongs to this process and the strings live through the native call.
        let window = unsafe {
            let instance = GetModuleHandleW(null());
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                hInstance: instance,
                lpfnWndProc: Some(card_proc),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                lpszClassName: CLASS,
                ..WNDCLASSEXW::default()
            };
            if RegisterClassExW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(io::Error::last_os_error());
            }
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_CONTROLPARENT,
                CLASS,
                wide(&paint.title).as_ptr(),
                WS_POPUP | WS_CLIPCHILDREN,
                0,
                0,
                scaled(dpi, WIDTH),
                scaled(dpi, HEIGHT),
                owner,
                null_mut(),
                instance,
                (&*paint as *const CardPaint).cast(),
            )
        };
        if window.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut card = Self {
            window,
            paint,
            buttons: Vec::new(),
        };
        for (action, rect) in [
            (UpdateAction::Changes, [14, 58, 168, 31]),
            (UpdateAction::Install, [190, 58, 120, 31]),
            (UpdateAction::Dismiss, [287, 11, 23, 24]),
        ] {
            let [x, y, width, height] = rect.map(|pixels| scaled(dpi, pixels));
            let mut button = Button::create(window, action as u16, action.label(locale))?;
            button.position(Some(Rect::new(x, y, width, height)));
            card.buttons.push(button);
        }
        // SAFETY: Transfer ownership of the region on success. The card owns its timer.
        unsafe {
            let radius = scaled(dpi, RADIUS * 2);
            let region = CreateRoundRectRgn(
                0,
                0,
                scaled(dpi, WIDTH),
                scaled(dpi, HEIGHT),
                radius,
                radius,
            );
            if !region.is_null() && SetWindowRgn(window, region, 0) == 0 {
                DeleteObject(region);
            }
            if card.paint.animated {
                SetTimer(window, ANIMATION, 55, None);
            }
        }
        card.position(owner);
        Ok(card)
    }

    pub fn position(&self, owner: HWND) {
        let mut rect = RECT::default();
        // SAFETY: Both windows and the writable RECT are live on their owner thread.
        unsafe {
            if IsIconic(owner) != 0 || IsWindowVisible(owner) == 0 {
                ShowWindow(self.window, SW_HIDE);
                return;
            }
            if GetClientRect(owner, &mut rect) != 0 {
                let margin = scaled(self.paint.dpi, 12);
                let mut point = POINT {
                    x: (rect.right - scaled(self.paint.dpi, WIDTH) - margin).max(0),
                    y: (rect.bottom - scaled(self.paint.dpi, HEIGHT) - margin).max(0),
                };
                if ClientToScreen(owner, &mut point) != 0 {
                    SetWindowPos(
                        self.window,
                        HWND_TOP,
                        point.x,
                        point.y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
                    );
                }
            }
        }
    }

    pub fn handle(&self) -> HWND {
        self.window
    }
}

impl Drop for UpdateCard {
    fn drop(&mut self) {
        self.buttons.clear();
        // SAFETY: This card owns the HWND and destroys it on its creation thread.
        unsafe { DestroyWindow(self.window) };
    }
}

impl CardPaint {
    fn paint(&self, hdc: HDC) {
        let width = scaled(self.dpi, WIDTH);
        let height = scaled(self.dpi, HEIGHT);
        let edge = scaled(self.dpi, 2);
        let radius = scaled(self.dpi, RADIUS * 2);
        let phase = if self.animated {
            (self.started.elapsed().as_secs_f32() * 0.18).fract()
        } else {
            0.0
        };
        for index in 0..28 {
            let color = gradient(phase + index as f32 / 28.0);
            let strip = RECT {
                left: index * width / 28,
                top: 0,
                right: (index + 1) * width / 28,
                bottom: height,
            };
            fill(hdc, &strip, color);
        }
        // SAFETY: GDI clips the fill to the outer rounded region. The temporary GDI objects
        // belong to this paint call and are never selected into a device context.
        unsafe {
            let diameter = radius - 2 * edge;
            let interior =
                CreateRoundRectRgn(edge, edge, width - edge, height - edge, diameter, diameter);
            let brush = CreateSolidBrush(self.palette.chrome);
            if !interior.is_null() && !brush.is_null() {
                FillRgn(hdc, interior, brush);
            }
            if !brush.is_null() {
                DeleteObject(brush);
            }
            if !interior.is_null() {
                DeleteObject(interior);
            }
        }
        let [x, y, width, height] = [14, 13, 260, 30].map(|size| scaled(self.dpi, size));
        self.font.text(
            hdc,
            &self.title,
            native_rect(Rect::new(x, y, width, height)),
            self.palette.text,
            0,
        );
    }
}

fn motion_enabled() -> bool {
    let mut enabled = 1_i32;
    // SAFETY: SPI_GETCLIENTAREAANIMATION reads the user's preference into one writable BOOL.
    unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&raw mut enabled).cast(), 0);
    }
    enabled != 0
}

fn gradient(position: f32) -> u32 {
    let colors: [[u8; 3]; 5] = [
        [0, 204, 177],
        [28, 160, 251],
        [123, 97, 255],
        [255, 196, 20],
        [0, 204, 177],
    ];
    let position = position.fract() * 4.0;
    let index = position.floor() as usize;
    let blend = position.fract();
    let channel = |channel: usize| {
        let from = f32::from(colors[index][channel]);
        let to = f32::from(colors[index + 1][channel]);
        (from + (to - from) * blend) as u8
    };
    u32::from_le_bytes([channel(0), channel(1), channel(2), 0])
}

unsafe extern "system" fn card_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: GWLP_USERDATA refers to the allocated immutable paint data through window
    // destruction. Commands sent to the owner carry only a scalar action.
    unsafe {
        if message == WM_NCCREATE {
            SetWindowLongPtrW(
                window,
                GWLP_USERDATA,
                (*(lparam as *const CREATESTRUCTW)).lpCreateParams as isize,
            );
        }
        if message == WM_NCDESTROY {
            SetWindowLongPtrW(window, GWLP_USERDATA, 0);
        }
        if let Some(state) = (GetWindowLongPtrW(window, GWLP_USERDATA) as *const CardPaint).as_ref()
        {
            match message {
                WM_ERASEBKGND => return 1,
                WM_PAINT => {
                    let mut paint = PAINTSTRUCT::default();
                    let dc = BeginPaint(window, &mut paint);
                    if !dc.is_null() {
                        state.paint(dc);
                    }
                    EndPaint(window, &paint);
                    return 0;
                }
                WM_TIMER if wparam == ANIMATION => {
                    if IsWindowVisible(window) != 0 {
                        redraw(window);
                    }
                    return 0;
                }
                WM_DRAWITEM => {
                    if let Some(item) = (lparam as *const DRAWITEMSTRUCT).as_ref()
                        && let Some(action) = UpdateAction::from_command(item.CtlID as usize)
                    {
                        draw_button(
                            item,
                            action.label(state.locale),
                            &state.font,
                            state.palette,
                            action == UpdateAction::Install,
                            state.dpi,
                        );
                        return 1;
                    }
                }
                WM_COMMAND if wparam >> 16 == 0 && lparam != 0 => {
                    PostMessageW(
                        GetWindow(window, GW_OWNER),
                        UPDATE_ACTION,
                        wparam & 0xFFFF,
                        0,
                    );
                    return 0;
                }
                WM_CLOSE => {
                    PostMessageW(
                        GetWindow(window, GW_OWNER),
                        UPDATE_ACTION,
                        UpdateAction::Dismiss as usize,
                        0,
                    );
                    return 0;
                }
                WM_DESTROY => {
                    KillTimer(window, ANIMATION);
                }
                _ => {}
            }
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateRectRgn, GetWindowRgn, PtInRegion, UpdateWindow,
    };

    #[test]
    fn rounded_update_card_routes_install_to_its_owner() {
        // SAFETY: This fixture owns both HWNDs, the paint region and the command queue.
        // It creates them without bringing any window to the foreground.
        unsafe {
            let owner = CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("WindowDock update card test"),
                WS_POPUP | WS_CLIPCHILDREN,
                8,
                8,
                490,
                260,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!owner.is_null());
            ShowWindow(owner, SW_SHOWNOACTIVATE);
            let card = UpdateCard::new(
                owner,
                96,
                Palette::from_theme("light"),
                Locale::default(),
                "0.3.1",
            )
            .expect("update fixture opens");
            let region = CreateRectRgn(0, 0, 0, 0);
            assert!(!region.is_null());
            assert_ne!(GetWindowRgn(card.window, region), 0);
            assert_ne!(PtInRegion(region, WIDTH / 2, HEIGHT / 2), 0);
            assert_eq!(PtInRegion(region, 1, 1), 0);
            DeleteObject(region);
            UpdateWindow(card.window);
            let install = GetDlgItem(card.window, UpdateAction::Install as i32);
            assert!(!install.is_null());
            SendMessageW(
                card.window,
                WM_COMMAND,
                UpdateAction::Install as usize,
                install as LPARAM,
            );
            let mut action = MSG::default();
            assert_ne!(
                PeekMessageW(&mut action, owner, UPDATE_ACTION, UPDATE_ACTION, PM_REMOVE),
                0
            );
            assert_eq!(action.wParam, UpdateAction::Install as usize);
            drop(card);
            DestroyWindow(owner);
        }
    }
}
