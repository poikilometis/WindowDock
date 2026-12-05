use std::{
    cell::RefCell,
    io,
    ptr::{null, null_mut},
};

use windowdock_layout::Rect;
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM,
        },
        Graphics::Gdi::{
            BeginPaint, CreateRoundRectRgn, DeleteObject, EndPaint, PAINTSTRUCT, SetWindowRgn,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
    core::w,
};

use crate::desktop::ui::{Font, Palette, fill, native_rect, redraw, scaled};

const CLASS: *const u16 = w!("WindowDock.Rust.DragPreview");
const WIDTH: i32 = 262;
const HEIGHT: i32 = 58;

pub(super) struct Preview {
    window: HWND,
    paint: Box<Paint>,
}

struct Paint {
    dpi: u32,
    palette: Palette,
    font: Font,
    title: String,
    hint: RefCell<(String, bool)>,
}

impl Preview {
    pub fn new(owner: HWND, dpi: u32, palette: Palette, title: String) -> io::Result<Self> {
        let paint = Box::new(Paint {
            dpi,
            palette,
            font: Font::new(dpi),
            title,
            hint: RefCell::default(),
        });
        // SAFETY: The owner and popup belong to this UI thread. The class uses the
        // boxed data until Preview destroys the HWND, then releases the data.
        let window = unsafe {
            let instance = GetModuleHandleW(null());
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                hInstance: instance,
                lpszClassName: CLASS,
                lpfnWndProc: Some(preview_proc),
                ..WNDCLASSEXW::default()
            };
            if RegisterClassExW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(io::Error::last_os_error());
            }
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_TOPMOST,
                CLASS,
                w!(""),
                WS_POPUP,
                0,
                0,
                scaled(dpi, WIDTH),
                scaled(dpi, HEIGHT),
                owner,
                null_mut(),
                instance,
                (&*paint as *const Paint).cast(),
            )
        };
        if window.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: The window manager takes the region on success. Keep no alias.
        unsafe {
            let radius = scaled(dpi, 20);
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
        }
        Ok(Self { window, paint })
    }

    pub fn set_destination(&self, hint: String, valid: bool) {
        let changed = {
            let current = self.paint.hint.borrow();
            current.0 != hint || current.1 != valid
        };
        if changed {
            self.paint.hint.replace((hint, valid));
            redraw(self.window);
        }
    }

    pub fn place(&self, point: POINT) {
        let offset = scaled(self.paint.dpi, 16);
        // SAFETY: Moves our transient tooltip without changing the foreground window.
        unsafe {
            SetWindowPos(
                self.window,
                null_mut(),
                point.x + offset,
                point.y + offset,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOZORDER | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
        }
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        // SAFETY: This UI thread owns the sole reference to the popup HWND.
        unsafe {
            DestroyWindow(self.window);
        }
    }
}

unsafe extern "system" fn preview_proc(
    window: HWND,
    message: u32,
    wp: WPARAM,
    lp: LPARAM,
) -> LRESULT {
    // SAFETY: WM_NCCREATE supplies a live CREATESTRUCTW. GWLP_USERDATA holds the
    // stable Paint allocated for this HWND by Preview::new.
    unsafe {
        match message {
            WM_NCCREATE => {
                let create = &*(lp as *const CREATESTRUCTW);
                SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
            }
            WM_NCDESTROY => {
                SetWindowLongPtrW(window, GWLP_USERDATA, 0);
            }
            WM_NCHITTEST => return HTTRANSPARENT as LRESULT,
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                if let Some(paint) =
                    (GetWindowLongPtrW(window, GWLP_USERDATA) as *const Paint).as_ref()
                {
                    let mut ps = PAINTSTRUCT::default();
                    let dc = BeginPaint(window, &mut ps);
                    if !dc.is_null() {
                        let scale = |px| scaled(paint.dpi, px);
                        let width = scale(WIDTH);
                        let height = scale(HEIGHT);
                        let stroke = scale(2);
                        let hint = paint.hint.borrow();
                        let palette = paint.palette;
                        fill(
                            dc,
                            &native_rect(Rect::new(0, 0, width, height)),
                            if hint.1 {
                                palette.focus
                            } else {
                                palette.border
                            },
                        );
                        fill(
                            dc,
                            &native_rect(Rect::new(
                                stroke,
                                stroke,
                                width - 2 * stroke,
                                height - 2 * stroke,
                            )),
                            palette.chrome,
                        );
                        paint.font.text(
                            dc,
                            &paint.title,
                            native_rect(Rect::new(
                                scale(12),
                                scale(6),
                                width - scale(24),
                                scale(24),
                            )),
                            palette.text,
                            0,
                        );
                        paint.font.text(
                            dc,
                            &hint.0,
                            native_rect(Rect::new(
                                scale(12),
                                scale(30),
                                width - scale(24),
                                scale(18),
                            )),
                            palette.secondary,
                            0,
                        );
                    }
                    EndPaint(window, &ps);
                    return 0;
                }
            }
            _ => {}
        }
        DefWindowProcW(window, message, wp, lp)
    }
}
