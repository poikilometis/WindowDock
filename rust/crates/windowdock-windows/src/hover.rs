use std::cell::OnceCell;
use std::collections::HashMap;
use std::io;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, IsWindowEnabled};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::catalog::claim;
use crate::console::ConsoleWheel;
use crate::native::{Rect, WindowHandle, owner};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct HoverTarget {
    pub(crate) window: WindowHandle,
    pub(crate) host: WindowHandle,
    pub(crate) claim: usize,
    pub(crate) bounds: Rect,
    pub(crate) console: bool,
    pub(crate) terminal: bool,
}

struct Routes {
    targets: RwLock<Vec<HoverTarget>>,
    console_ticks: Mutex<HashMap<usize, i32>>,
    raw_console: Option<ConsoleWheel>,
    wheel_lines: u32,
}

thread_local! {
    static ROUTES: OnceCell<Arc<Routes>> = const { OnceCell::new() };
}

/// Keeps the system's low-level wheel callback on a separate message pump.
pub(crate) struct HoverWheel {
    routes: Arc<Routes>,
    thread_id: u32,
    worker: Option<JoinHandle<()>>,
}

impl HoverWheel {
    pub(crate) fn start(host: WindowHandle) -> io::Result<Self> {
        let mut lines = 3;
        // SAFETY: SPI_GETWHEELSCROLLLINES writes one u32 to the provided address.
        unsafe {
            SystemParametersInfoW(
                SPI_GETWHEELSCROLLLINES,
                0,
                (&mut lines as *mut u32).cast(),
                0,
            )
        };
        let routes = Arc::new(Routes {
            targets: RwLock::new(Vec::new()),
            console_ticks: Mutex::new(HashMap::new()),
            raw_console: ConsoleWheel::start(host).ok(),
            wheel_lines: lines,
        });
        let (ready, waiting) = mpsc::sync_channel(1);
        let shared = Arc::clone(&routes);
        let worker = thread::Builder::new()
            .name("WindowDock hover wheel".into())
            .spawn(move || pump(shared, ready))?;
        let thread_id = waiting
            .recv_timeout(Duration::from_secs(2))
            .map_err(|error| {
                io::Error::other(format!(
                    "Hover scroll message pump did not start ({error})."
                ))
            })??;
        Ok(Self {
            routes,
            thread_id,
            worker: Some(worker),
        })
    }

    pub(crate) fn update(&self, targets: impl Iterator<Item = HoverTarget> + Clone) {
        if self
            .routes
            .targets
            .read()
            .is_ok_and(|snapshot| snapshot.iter().copied().eq(targets.clone()))
        {
            return;
        }
        if let Ok(mut snapshot) = self.routes.targets.write() {
            snapshot.clear();
            snapshot.extend(targets);
        }
    }

    pub(crate) fn forward(&self, message: u32, wparam: usize, lparam: isize) -> bool {
        let point = POINT {
            x: lparam as i16 as i32,
            y: (lparam >> 16) as i16 as i32,
        };
        self.routes
            .forward(message, point, (wparam >> 16) as i16, Some(wparam as u16))
    }
}

impl Drop for HoverWheel {
    fn drop(&mut self) {
        if let Some(worker) = &self.routes.raw_console {
            worker.stop();
        }
        self.update(std::iter::empty());
        // SAFETY: the live worker has already created its private thread-message queue.
        if unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) } != 0
            && let Some(worker) = self.worker.take()
        {
            let _ = worker.join();
        }
    }
}

fn pump(routes: Arc<Routes>, ready: mpsc::SyncSender<io::Result<u32>>) {
    let mut message = MSG::default();
    ROUTES.with(|slot| {
        let _ = slot.set(routes);
    });
    // SAFETY: the queue is created by PeekMessage on the worker thread. Passing this process's
    // module handle allows Win32 to call the static WH_MOUSE_LL callback on this same thread.
    let hook = unsafe {
        PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE);
        SetWindowsHookExW(WH_MOUSE_LL, Some(wheel_hook), GetModuleHandleW(null()), 0)
    };
    if hook.is_null() {
        let _ = ready.send(Err(io::Error::last_os_error()));
        return;
    }
    // SAFETY: the API returns the worker thread ID by value.
    let thread_id = unsafe { GetCurrentThreadId() };
    if ready.send(Ok(thread_id)).is_ok() {
        // SAFETY: `message` remains initialized and writable throughout the local message pump.
        unsafe {
            while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
    // SAFETY: the worker owns the valid hook returned by SetWindowsHookEx.
    unsafe { UnhookWindowsHookEx(hook) };
}

unsafe extern "system" fn wheel_hook(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32
        && data != 0
        && matches!(message as u32, WM_MOUSEWHEEL | WM_MOUSEHWHEEL)
    {
        // SAFETY: WH_MOUSE_LL supplies a readable MSLLHOOKSTRUCT for HC_ACTION wheel events.
        let event = unsafe { &*(data as *const MSLLHOOKSTRUCT) };
        if ROUTES
            .try_with(|slot| {
                slot.get().is_some_and(|routes| {
                    routes.forward(
                        message as u32,
                        event.pt,
                        (event.mouseData >> 16) as i16,
                        None,
                    )
                })
            })
            .unwrap_or(false)
        {
            return 1;
        }
    }
    // SAFETY: forwards the original callback parameters. Win32 ignores the first argument.
    unsafe { CallNextHookEx(null_mut(), code, message, data) }
}

impl Routes {
    fn forward(
        &self,
        message: u32,
        point: POINT,
        delta: i16,
        explicit_modifiers: Option<u16>,
    ) -> bool {
        if !matches!(message, WM_MOUSEWHEEL | WM_MOUSEHWHEEL) || delta == 0 {
            return false;
        }
        if !self
            .targets
            .try_read()
            .is_ok_and(|targets| targets.iter().any(|target| contains(target.bounds, point)))
        {
            return false;
        }
        // SAFETY: opaque HWND queries ensure neither a menu nor another application at the
        // cursor can be bypassed to scroll a window that happens to lie underneath.
        let root = unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) };
        let Some(target) = self.targets.try_read().ok().and_then(|targets| {
            targets
                .iter()
                .find(|target| target.window.hwnd() == root && contains(target.bounds, point))
                .copied()
        }) else {
            return false;
        };
        if !is_active_target(&target) {
            return false;
        }
        let modifiers = explicit_modifiers.unwrap_or_else(modifiers);

        if target.console
            && modifiers == 0
            && message == WM_MOUSEWHEEL
            && console_has_scrollback(root)
            && let Ok(mut ticks) = self.console_ticks.try_lock()
        {
            if ticks.len() >= 128 && !ticks.contains_key(&target.claim) {
                ticks.clear();
            }
            let remainder = ticks.entry(target.claim).or_default();
            let pages = self.wheel_lines == u32::MAX;
            let motion = (i32::from(delta)
                * if pages {
                    1
                } else {
                    self.wheel_lines.min(512) as i32
                }
                + *remainder)
                .clamp(-512 * WHEEL_DELTA as i32, 512 * WHEEL_DELTA as i32);
            let count = motion / WHEEL_DELTA as i32;
            *remainder = motion % WHEEL_DELTA as i32;
            drop(ticks);
            let command = match (pages, count > 0) {
                (true, true) => SB_PAGEUP,
                (true, false) => SB_PAGEDOWN,
                (false, true) => SB_LINEUP,
                (false, false) => SB_LINEDOWN,
            };
            for delivered in 0..count.unsigned_abs() {
                // SAFETY: posts a system scroll action to the verified console HWND.
                if unsafe { PostMessageW(root, WM_VSCROLL, command as usize, 0) } == 0 {
                    // Keeping the original event after a partial delivery scrolls
                    // the target and the foreground application for one gesture.
                    return delivered != 0;
                }
            }
            return true;
        }

        if target.console
            && modifiers == 0
            && self.raw_console.as_ref().is_some_and(|worker| {
                worker.send(
                    target.window,
                    target.host,
                    target.claim,
                    message,
                    point,
                    delta,
                )
            })
        {
            return true;
        }

        // Windows Terminal uses the top-level XAML host's wheel handler.
        let destination = if target.terminal {
            root
        } else {
            deepest_child_at(root, point)
        };
        let keys_and_delta = ((delta as u16 as usize) << 16) | usize::from(modifiers);
        let position = ((point.y as u16 as u32) << 16) | u32::from(point.x as u16);
        // SAFETY: Win32 validates the opaque target and all message fields are passed by value.
        // A failed post leaves the original wheel event available to Windows.
        unsafe { PostMessageW(destination, message, keys_and_delta, position as isize) != 0 }
    }
}

fn is_active_target(target: &HoverTarget) -> bool {
    let window = target.window.hwnd();
    // SAFETY: these are read-only queries on opaque HWNDs. When the destination already has
    // foreground, leave the event on Windows' existing path to its focused child.
    unsafe {
        IsWindowVisible(window) != 0
            && IsWindowEnabled(window) != 0
            && GetForegroundWindow() != window
            && owner(window) == target.host.hwnd()
            && claim(window) == target.claim
    }
}

fn console_has_scrollback(window: HWND) -> bool {
    let mut scroll = SCROLLINFO {
        cbSize: size_of::<SCROLLINFO>() as u32,
        fMask: SIF_RANGE | SIF_PAGE,
        ..Default::default()
    };
    // SAFETY: the storage has the Win32 size and SB_VERT requests the visible scrollbar bounds.
    (unsafe { GetScrollInfo(window, SB_VERT, &mut scroll) != 0 })
        && (i64::from(scroll.nMax) - i64::from(scroll.nMin) + 1) > i64::from(scroll.nPage)
        && scroll.nPage > 0
}

fn deepest_child_at(mut root: HWND, point: POINT) -> HWND {
    for _ in 0..32 {
        let mut client = point;
        // SAFETY: read-only HWND queries use a stack-local writable point. The child query
        // skips overlays and disabled or hidden children of each verified parent.
        let child = unsafe {
            if ScreenToClient(root, &mut client) == 0 {
                return root;
            }
            ChildWindowFromPointEx(
                root,
                client,
                CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT,
            )
        };
        if child.is_null() || child == root {
            return root;
        }
        root = child;
    }
    root
}

fn modifiers() -> u16 {
    const KEYS: [(i32, u16); 7] = [
        (1, 1),
        (2, 2),
        (0x10, 4),
        (0x11, 8),
        (4, 16),
        (5, 32),
        (6, 64),
    ];
    KEYS.into_iter().fold(0, |state, (key, bit)| {
        // SAFETY: Win32 reads the selected virtual key state, without changing focus.
        if unsafe { GetAsyncKeyState(key) } < 0 {
            state | bit
        } else {
            state
        }
    })
}

fn contains(rect: Rect, point: POINT) -> bool {
    rect.valid()
        && rect.x <= point.x
        && point.x < rect.x + rect.width
        && rect.y <= point.y
        && point.y < rect.y + rect.height
}
