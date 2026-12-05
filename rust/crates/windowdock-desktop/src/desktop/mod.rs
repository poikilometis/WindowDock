mod agent_card;
mod agent_tray;
mod agents;
mod appearance;
mod dialogs;
mod hotkeys;
mod session;
mod ui;
mod view;

use std::{
    cell::{Cell, RefCell},
    env, io,
    mem::size_of,
    process::Command,
    ptr::{null, null_mut},
};

use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME},
        Graphics::Gdi::{
            BeginPaint, EndPaint, MONITOR_DEFAULTTONULL, MonitorFromRect, PAINTSTRUCT,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::DRAWITEMSTRUCT,
            HiDpi::{
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
                SetProcessDpiAwarenessContext,
            },
            Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_ESCAPE, VK_F1, VK_MENU},
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

use windowdock_l10n::Locale;
use windowdock_windows::WindowHandle;

use self::{
    agent_card::{AGENT_CARD_ACTION, Action},
    agents::AGENT_EVENTS,
    appearance::{APPEARANCE_TIMER, WALLPAPER_READY},
    session::Session,
    ui::{report, scaled},
    view::{
        DISPLAY_TIMER, Desktop, HIGHLIGHT_TIMER, MAGNET_TIMER, PRESENTATION_EVENT, TASK_EVENTS,
        THEME_ACTION, UPDATE_ACTION, UpdateAction,
    },
};

const CLASS: *const u16 = w!("WindowDock.Rust.Desktop");
const POLL_TIMER: usize = 1;
const SHELL_SHORTCUT: u32 = WM_APP + 62;
#[derive(Default)]
struct State {
    desktop: RefCell<Option<Desktop>>,
    restart: Cell<bool>,
    display_changed: Cell<bool>,
}

pub(super) fn run(options: crate::LaunchOptions) -> io::Result<()> {
    let active_update =
        options.update_restart && windowdock_updates::in_progress(&env::current_exe()?);
    let store = crate::agent_cli::profile_store(options.profile)?;
    let profile = store.path().to_path_buf();
    let state = Box::<State>::default();
    let window = create_window(&state)?;
    let locale = launch_locale(options.language);
    let mut desktop = Desktop::new(
        window.0,
        Session::open(
            WindowHandle(window.0 as _),
            store.with_default_workspace(locale.get("Models.Agents")),
        )?,
        locale,
    )?;
    let restored = desktop.initialize_workspace_displays();
    let settings = &desktop.session.profile.settings;
    let maximized = restored.map_or(settings.maximized, |(_, maximized)| maximized);
    let width = restored.map_or(settings.window_width, |(bounds, _)| bounds.width);
    let height = restored.map_or(settings.window_height, |(bounds, _)| bounds.height);
    let start_position = restored
        .map(|(bounds, _)| POINT {
            x: bounds.x,
            y: bounds.y,
        })
        .or_else(|| startup_position(&desktop));
    let restore_groups = settings.restore_groups;
    // SAFETY: The live HWND belongs to this thread. Position it before installing
    // Desktop so a reentrant DPI change cannot rescale already-calculated bounds.
    unsafe {
        if let Some(position) = start_position {
            SetWindowPos(
                window.0,
                null_mut(),
                position.x,
                position.y,
                width,
                height,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        } else {
            SetWindowPos(
                window.0,
                null_mut(),
                0,
                0,
                width,
                height,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }
    desktop.set_dpi(window_dpi(window.0));
    if restore_groups {
        if let Err(error) = desktop.reconnect_saved_windows() {
            desktop.set_status(error.to_string());
        }
        desktop.rebuild()?;
    }
    desktop.reopen_projects_at_startup();
    desktop.reopen_terminal_at_startup();
    desktop.start_workspace_windows();
    let agents_ready = desktop.agent_listener_ready();
    state.desktop.replace(Some(desktop));
    // SAFETY: The live HWND and state are owned by this thread for the entire message loop.
    unsafe {
        ShowWindow(
            window.0,
            if maximized {
                SW_SHOWMAXIMIZED
            } else {
                SW_SHOWNORMAL
            },
        );
        if active_update && agents_ready {
            windowdock_updates::mark_update_ready(window.0 as isize);
        }
        SendMessageW(window.0, WM_APP, 0, 0);
        SetTimer(window.0, POLL_TIMER, 650, None);
    }
    let result = message_loop(window.0, &state);
    drop(state.desktop.take());
    drop(window);
    result?;
    if state.restart.get() {
        Command::new(env::current_exe()?)
            .arg("--data-dir")
            .arg(profile)
            .arg("--language")
            .arg(locale.name())
            .spawn()
            .map_err(|error| {
                io::Error::other(
                    locale
                        .get("ProfileReset.RestartFailed")
                        .replace("{0}", &error.to_string()),
                )
            })?;
    }
    Ok(())
}

pub(crate) fn launch_locale(language: Option<String>) -> Locale {
    let language = language
        .or_else(|| env::var("WINDOWDOCK_LANGUAGE").ok())
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(display_language);
    Locale::from_name(&language)
}

fn display_language() -> String {
    let mut count = 0;
    let mut length = 0;
    // SAFETY: The first call asks for the buffer size. The second uses that many writable UTF-16 units.
    unsafe {
        if GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, null_mut(), &mut length) == 0
            || length == 0
            || length > 16_384
        {
            return String::new();
        }
        let mut buffer = vec![0; length as usize];
        if GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            buffer.as_mut_ptr(),
            &mut length,
        ) == 0
        {
            return String::new();
        }
        let first = buffer
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(buffer.len());
        String::from_utf16_lossy(&buffer[..first])
    }
}

fn startup_position(desktop: &Desktop) -> Option<POINT> {
    let settings = &desktop.session.profile.settings;
    let (x, y) = (settings.window_x, settings.window_y);
    if x == i32::MIN || y == i32::MIN {
        return None;
    }
    let rect = RECT {
        left: x,
        top: y,
        right: x.saturating_add(100),
        bottom: y.saturating_add(42),
    };
    // SAFETY: The rect is in screen coordinates and readable throughout this call.
    (!unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONULL) }.is_null()).then_some(POINT { x, y })
}

fn create_window(state: &State) -> io::Result<OwnedWindow> {
    // SAFETY: The registered callback gets the borrowed state pointer from CreateWindowExW.
    // The state remains alive until the resulting window is destroyed on this thread.
    let window = unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hIcon: LoadIconW(instance, 101usize as *const u16),
            hIconSm: LoadIconW(instance, 101usize as *const u16),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            lpszClassName: CLASS,
            ..WNDCLASSEXW::default()
        };
        if RegisterClassExW(&class) == 0 {
            return Err(io::Error::last_os_error());
        }
        CreateWindowExW(
            WS_EX_CONTROLPARENT | WS_EX_APPWINDOW,
            CLASS,
            w!("WindowDock"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1100,
            720,
            null_mut(),
            null_mut(),
            instance,
            (state as *const State).cast(),
        )
    };
    if window.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(OwnedWindow(window))
}

struct OwnedWindow(HWND);

impl Drop for OwnedWindow {
    fn drop(&mut self) {
        // SAFETY: Window creation, use, and destruction all run on the same thread.
        unsafe {
            if IsWindow(self.0) != 0 {
                DestroyWindow(self.0);
            }
        }
    }
}

fn message_loop(window: HWND, state: &State) -> io::Result<()> {
    let mut message = MSG::default();
    loop {
        // SAFETY: MSG is writable, and all calls dispatch on the thread that owns the HWND.
        unsafe {
            match GetMessageW(&mut message, null_mut(), 0, 0) {
                -1 => return Err(io::Error::last_os_error()),
                0 => return Ok(()),
                _ => {
                    if matches!(message.message, WM_LBUTTONDOWN | WM_LBUTTONDBLCLK)
                        && let Ok(mut slot) = state.desktop.try_borrow_mut()
                        && let Some(desktop) = slot.as_mut()
                        && desktop.pointer_down(
                            message.message,
                            message.hwnd,
                            message.wParam,
                            message.lParam,
                        )
                    {
                        continue;
                    }
                    let card_message = state.desktop.try_borrow().ok().and_then(|state| {
                        let desktop = state.as_ref()?;
                        let cards = [
                            desktop.theme_picker_window(),
                            desktop.agent_card_window(),
                            desktop.update_card_window(),
                        ];
                        let root = (!message.hwnd.is_null())
                            .then(|| GetAncestor(message.hwnd, GA_ROOT))?;
                        cards.into_iter().flatten().find(|&card| root == card)
                    });
                    if let Some(card) = card_message
                        && message.message == WM_KEYDOWN
                        && message.wParam
                            == usize::from(
                                windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE,
                            )
                    {
                        PostMessageW(card, WM_CLOSE, 0, 0);
                        continue;
                    }
                    if card_message.is_none()
                        && message.message == WM_KEYDOWN
                        && !message.hwnd.is_null()
                        && GetAncestor(message.hwnd, GA_ROOT) == window
                    {
                        let key = message.wParam as u16;
                        let control = GetKeyState(i32::from(VK_CONTROL)) < 0;
                        let alt = GetKeyState(i32::from(VK_MENU)) < 0;
                        if !control
                            && !alt
                            && let Ok(mut slot) = state.desktop.try_borrow_mut()
                            && let Some(desktop) = slot.as_mut()
                            && desktop.tab_keyboard(message.hwnd, key)
                        {
                            continue;
                        }
                        let command = match key {
                            VK_ESCAPE => Some(1),
                            VK_F1 if !control && !alt => Some(4),
                            0x4e if control && !alt => Some(2),
                            0x41 if control && !alt => Some(3),
                            0x4b if control && !alt => Some(hotkeys::FIND),
                            0x5a if control && !alt => Some(hotkeys::UNDO),
                            _ => None,
                        };
                        if let Some(command) = command {
                            SendMessageW(window, SHELL_SHORTCUT, command as WPARAM, 0);
                            continue;
                        }
                    }
                    let workspace = (!message.hwnd.is_null())
                        .then(|| GetAncestor(message.hwnd, GA_ROOT))
                        .filter(|&root| {
                            state.desktop.try_borrow().is_ok_and(|state| {
                                state
                                    .as_ref()
                                    .is_some_and(|desktop| desktop.is_workspace_window(root))
                            })
                        });
                    if IsDialogMessageW(card_message.or(workspace).unwrap_or(window), &message) == 0
                    {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
            }
        }
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        // SAFETY: WM_NCCREATE includes the valid CREATESTRUCTW sent by CreateWindowExW.
        let create = unsafe { &*(lparam as *const CREATESTRUCTW) };
        // SAFETY: The state points into a Box kept alive through window destruction. The default
        // procedure initializes the native window caption from the same CREATESTRUCTW.
        return unsafe {
            SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
            DefWindowProcW(window, message, wparam, lparam)
        };
    }
    if message == WM_NCDESTROY {
        // SAFETY: Clear the thread-local state pointer before completing native destruction.
        unsafe {
            SetWindowLongPtrW(window, GWLP_USERDATA, 0);
        }
    }
    if message == WM_DESTROY {
        // SAFETY: This is the application's only top-level window and owns the polling timer.
        unsafe {
            KillTimer(window, POLL_TIMER);
            PostQuitMessage(0);
        }
        return 0;
    }
    // SAFETY: The only installed value was the stable State pointer assigned at WM_NCCREATE.
    let state = unsafe { (GetWindowLongPtrW(window, GWLP_USERDATA) as *const State).as_ref() };
    if let Some(state) = state
        && (matches!(message, WM_DISPLAYCHANGE | WM_DEVICECHANGE)
            || message == WM_SETTINGCHANGE && wparam == SPI_SETWORKAREA as usize)
    {
        state.display_changed.set(true);
    }
    if let Some(state) = state
        && let Ok(mut slot) = state.desktop.try_borrow_mut()
        && let Some(desktop) = slot.as_mut()
    {
        if state.display_changed.replace(false) {
            desktop.update_workspace_displays();
        }
        if desktop.tray_message(message, lparam) {
            return 0;
        }
        match message {
            WM_APP | WM_WINDOWPOSCHANGED => desktop.sync(),
            AGENT_EVENTS => {
                desktop.update_agent_events();
                desktop.poll_updates();
                return 0;
            }
            TASK_EVENTS => {
                desktop.poll_tasks();
                return 0;
            }
            AGENT_CARD_ACTION => {
                if let Some(action) = Action::from_command(wparam) {
                    desktop.card_action(action);
                }
                return 0;
            }
            UPDATE_ACTION => {
                if let Some(action) = UpdateAction::from_command(wparam) {
                    desktop.update_action(action);
                }
                return 0;
            }
            THEME_ACTION => {
                desktop.process_theme_picker(lparam as HWND, wparam);
                return 0;
            }
            WALLPAPER_READY => {
                desktop.wallpaper_ready();
                return 0;
            }
            WM_DWMCOMPOSITIONCHANGED => desktop.refresh_material(),
            PRESENTATION_EVENT => {
                return isize::from(desktop.workspace_event(wparam, lparam as HWND));
            }
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut paint = PAINTSTRUCT::default();
                // SAFETY: BeginPaint and EndPaint use the same live HWND and PAINTSTRUCT in WM_PAINT.
                unsafe {
                    let dc = BeginPaint(window, &mut paint);
                    if !dc.is_null() {
                        desktop.paint(dc, &paint.rcPaint);
                    }
                    EndPaint(window, &paint);
                }
                return 0;
            }
            WM_DRAWITEM => {
                // SAFETY: A control's WM_DRAWITEM carries a DRAWITEMSTRUCT valid for this message only.
                if let Some(item) = unsafe { (lparam as *const DRAWITEMSTRUCT).as_ref() } {
                    desktop.paint_button(item);
                    return 1;
                }
            }
            WM_GETMINMAXINFO => {
                // SAFETY: This message supplies a writable MINMAXINFO for the current host.
                let limits = unsafe { &mut *(lparam as *mut MINMAXINFO) };
                limits.ptMinTrackSize.x = scaled(desktop.dpi, 590);
                limits.ptMinTrackSize.y = scaled(desktop.dpi, 275);
            }
            WM_DPICHANGED => {
                // SAFETY: WM_DPICHANGED supplies a suggested new screen rectangle.
                let bounds = unsafe { &*(lparam as *const RECT) };
                desktop.set_dpi((wparam & 0xffff) as u32);
                // SAFETY: The desktop owns this HWND, and the rect remains valid until return.
                unsafe {
                    SetWindowPos(
                        window,
                        null_mut(),
                        bounds.left,
                        bounds.top,
                        bounds.right - bounds.left,
                        bounds.bottom - bounds.top,
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    );
                }
                desktop.sync();
                return 0;
            }
            WM_COMMAND if wparam >> 16 == 0 && lparam != 0 => {
                desktop.command((wparam & 0xffff) as u16, lparam as HWND);
                return 0;
            }
            WM_HOTKEY => {
                desktop.global_shortcut(wparam as i32, lparam as u32);
                return 0;
            }
            SHELL_SHORTCUT => {
                if wparam == 1 && (desktop.cancel_gesture() || desktop.end_divider_resize(false)) {
                    return 0;
                }
                desktop.shell_shortcut(wparam as i32);
                return 0;
            }
            WM_CONTEXTMENU
                if desktop.collect_context(wparam as HWND)
                    || desktop.context_workspace(wparam as HWND)
                    || desktop.context_panel(wparam as HWND) =>
            {
                return 0;
            }
            WM_SETCURSOR if lparam as u16 == HTCLIENT as u16 && desktop.set_divider_cursor() => {
                return 1;
            }
            WM_LBUTTONDOWN if desktop.begin_divider_resize(lparam) => return 0,
            WM_MOUSEMOVE if desktop.pointer_move(lparam) => return 0,
            WM_MOUSEMOVE if desktop.resize_divider(lparam) => return 0,
            WM_LBUTTONUP if desktop.pointer_up(lparam) => return 0,
            WM_LBUTTONUP if desktop.resize_divider(lparam) => {
                desktop.end_divider_resize(true);
                return 0;
            }
            WM_CAPTURECHANGED | WM_CANCELMODE
                if desktop.cancel_gesture() || desktop.end_divider_resize(false) =>
            {
                return 0;
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let delta = i32::from((wparam >> 16) as i16);
                let horizontal = message == WM_MOUSEHWHEEL;
                if desktop.scroll_tab_strip(delta, horizontal, lparam)
                    || desktop.session.host.forward_wheel(message, wparam, lparam)
                    || desktop.scroll(delta, horizontal)
                {
                    return 0;
                }
            }
            WM_TIMER if wparam == POLL_TIMER => {
                desktop.tick();
                return 0;
            }
            WM_TIMER if wparam == HIGHLIGHT_TIMER => {
                desktop.tick_highlight();
                return 0;
            }
            WM_TIMER if wparam == APPEARANCE_TIMER => {
                desktop.tick_appearance();
                return 0;
            }
            WM_TIMER if wparam == DISPLAY_TIMER => {
                desktop.tick_external_layout();
                return 0;
            }
            WM_TIMER if wparam == MAGNET_TIMER => {
                desktop.poll_magnet();
                return 0;
            }
            WM_CLOSE => {
                if desktop.defer_close_for_task() {
                    return 0;
                }
                if let Err(error) = desktop.save_and_close() {
                    desktop.cancel_prepared_update();
                    if std::mem::take(&mut desktop.restart_for_reset) {
                        let store = windowdock_profile::ProfileStore::new(desktop.session.path());
                        if let Err(cancel) = store.cancel_reset() {
                            report(window, &cancel.to_string());
                        }
                    }
                    report(
                        window,
                        &format!("Could not save your workspace.\n\n{error}"),
                    );
                    return 0;
                }
                state.restart.set(desktop.restart_for_reset);
                if let Err(error) = desktop.finish_prepared_update() {
                    report(window, &error.to_string());
                    state.restart.set(true);
                }
                windowdock_updates::clear_update_ready(window as isize);
                drop(slot.take());
            }
            _ => {}
        }
    }
    // SAFETY: Unhandled messages are forwarded with their original parameters.
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

pub(super) fn startup_error(error: &io::Error) {
    report(
        null_mut(),
        &format!("WindowDock could not open.\n\n{error}"),
    );
}

fn window_dpi(window: HWND) -> u32 {
    // SAFETY: A live per-monitor-aware HWND is valid input to GetDpiForWindow.
    unsafe { GetDpiForWindow(window).max(96) }
}
