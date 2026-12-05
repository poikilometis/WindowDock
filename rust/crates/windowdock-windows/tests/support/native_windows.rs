use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::ptr::{null, null_mut};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windowdock_windows::{
    DockHost, Placement, Rect, WindowHandle, candidate_for, enumerate_windows, foreground_window,
    monitors, recover_orphans, run_guardian,
};
use windows_sys::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{CreateRectRgn, GetWindowRgnBox, SetWindowRgn};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const FIXTURE_CLASS: *const u16 = windows_sys::w!("WindowDock.Test.ForeignWindow");
const WHEEL_RECEIVED: *const u16 = windows_sys::w!("WindowDock.Test.WheelReceived");

pub fn run() -> std::io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match args.as_slice() {
        [command, journal] if command == "--native-guard" => run_guardian(Path::new(journal)),
        [command] if command == "--fixture-windows" => {
            foreign_window_fixture();
            Ok(())
        }
        [command, profile, handle] if command == "--fixture-dock" => {
            dock_fixture(
                Path::new(profile),
                WindowHandle(handle.to_str().unwrap().parse().unwrap()),
            );
            Ok(())
        }
        _ => {
            catalog_batch_layout_visibility_and_drop_restore_real_windows();
            println!(
                "PASS catalog, batch layout, tab visibility and graceful native window restoration"
            );
            guardian_restores_after_host_termination();
            println!(
                "PASS crash guardian returns the original foreign window and removes the journal"
            );
            Ok(())
        }
    }
}

struct Fixture(Child);

impl Drop for Fixture {
    fn drop(&mut self) {
        // The exact fixture process is ours and owns only the two temporary windows.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct OwnWindow(HWND);

impl Drop for OwnWindow {
    fn drop(&mut self) {
        // SAFETY: this test-owned Win32 window was created on the current thread.
        unsafe { DestroyWindow(self.0) };
    }
}

fn window(title: &str, x: i32, y: i32, width: i32, height: i32, owner: HWND) -> OwnWindow {
    let title: Vec<_> = title.encode_utf16().chain([0]).collect();
    let instance = fixture_class();
    // SAFETY: use the registered fixture class, valid UTF-16 strings, and no create-data pointer.
    let handle = unsafe {
        CreateWindowExW(
            0,
            FIXTURE_CLASS,
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            x,
            y,
            width,
            height,
            owner,
            null_mut(),
            instance,
            null_mut(),
        )
    };
    assert!(
        !handle.is_null(),
        "create fixture window: {}",
        std::io::Error::last_os_error()
    );
    OwnWindow(handle)
}

fn fixture_class() -> HINSTANCE {
    static INSTANCE: OnceLock<usize> = OnceLock::new();
    *INSTANCE.get_or_init(|| {
        // SAFETY: null requests the executable module of this isolated test process.
        let instance = unsafe { GetModuleHandleW(null()) };
        let class = WNDCLASSW {
            hInstance: instance,
            lpszClassName: FIXTURE_CLASS,
            lpfnWndProc: Some(fixture_proc),
            ..Default::default()
        };
        // SAFETY: the class name and callback are static for the lifetime of the test process.
        let atom = unsafe { RegisterClassW(&class) };
        assert_ne!(atom, 0, "register fixture class");
        instance as usize
    }) as HINSTANCE
}

unsafe extern "system" fn fixture_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: this callback receives only HWNDs of the registered fixture class. The
    // wheel value is an opaque property without memory ownership.
    unsafe {
        if message == WM_MOUSEWHEEL && wparam != 0 {
            SetPropW(window, WHEEL_RECEIVED, wparam as _);
            return 0;
        }
        if message == WM_NCDESTROY {
            RemovePropW(window, WHEEL_RECEIVED);
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

fn rect(handle: HWND) -> Rect {
    let mut bounds = RECT::default();
    // SAFETY: the fixture HWND is opaque and `bounds` provides writable storage.
    assert_ne!(unsafe { GetWindowRect(handle, &mut bounds) }, 0);
    Rect {
        x: bounds.left,
        y: bounds.top,
        width: bounds.right - bounds.left,
        height: bounds.bottom - bounds.top,
    }
}

fn original_region(handle: HWND) -> (i32, i32, i32, i32) {
    let mut bounds = RECT::default();
    // SAFETY: the fixture HWND is opaque and `bounds` provides writable storage.
    assert_ne!(unsafe { GetWindowRgnBox(handle, &mut bounds) }, 0);
    (bounds.left, bounds.top, bounds.right, bounds.bottom)
}

fn visible(window: WindowHandle) -> bool {
    // SAFETY: this is an opaque handle to a window controlled by the fixture.
    unsafe { IsWindowVisible(window.0 as HWND) != 0 }
}

fn owner(window: WindowHandle) -> WindowHandle {
    // SAFETY: queries the fixture's owner via its opaque handle.
    WindowHandle(unsafe { GetWindow(window.0 as HWND, GW_OWNER) } as isize)
}

fn styles(window: WindowHandle) -> (i32, i32) {
    // SAFETY: both queries request the style attributes of a test-controlled window.
    unsafe {
        (
            GetWindowLongW(window.0 as HWND, GWL_STYLE),
            GetWindowLongW(window.0 as HWND, GWL_EXSTYLE),
        )
    }
}

fn foreign_window_fixture() {
    let hidden_owner = window("WindowDock test helper owner", 80, 80, 100, 100, null_mut());
    let first = window(
        "WindowDock native fixture 1",
        140,
        180,
        364,
        236,
        hidden_owner.0,
    );
    let second = window(
        "WindowDock native fixture 2",
        200,
        220,
        372,
        244,
        null_mut(),
    );
    // SAFETY: create one fixture-owned region and transfer it to Win32. Both test windows are
    // shown without stealing focus. The hidden helper owner remains hidden.
    unsafe {
        let region = CreateRectRgn(12, 9, 300, 204);
        assert!(!region.is_null());
        assert_ne!(SetWindowRgn(first.0, region, 0), 0);
        ShowWindow(first.0, SW_SHOWNOACTIVATE);
        ShowWindow(second.0, SW_SHOWNOACTIVATE);
    }
    println!(
        "WINDOWS {} {} {}",
        hidden_owner.0 as isize, first.0 as isize, second.0 as isize
    );
    std::io::stdout().flush().unwrap();
    pump();
}

fn pump() {
    let mut message = MSG::default();
    // SAFETY: `message` remains alive and writable through the fixture event loop.
    unsafe {
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

fn start_fixture() -> (Fixture, [WindowHandle; 3]) {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.arg("--fixture-windows");
    start_child(&mut command, "WINDOWS ")
}

fn start_child<const N: usize>(
    command: &mut Command,
    prefix: &'static str,
) -> (Fixture, [WindowHandle; N]) {
    let mut fixture = Fixture(
        command
            .stdout(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap(),
    );
    let pipe = fixture.0.stdout.take().unwrap();
    let (writer, reader) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        for line in BufReader::new(pipe).lines().map_while(Result::ok) {
            if let Some(record) = line.strip_prefix(prefix) {
                let values: Vec<_> = record
                    .split_whitespace()
                    .map(|value| WindowHandle(value.parse().unwrap()))
                    .collect();
                let _ = writer.send(<[WindowHandle; N]>::try_from(values).unwrap());
                break;
            }
        }
    });
    let handles = reader
        .recv_timeout(Duration::from_secs(8))
        .expect("the child provided its native windows");
    (fixture, handles)
}

fn catalog_batch_layout_visibility_and_drop_restore_real_windows() {
    let (_fixture, [initial_owner, first, second]) = start_fixture();
    let original = rect(first.0 as HWND);
    let initial_region = original_region(first.0 as HWND);
    let initial_styles = styles(first);
    let host = window("WindowDock native test host", 88, 88, 700, 400, null_mut());
    // SAFETY: this test owns the just-created host. No activation is requested.
    unsafe { ShowWindow(host.0, SW_SHOWNOACTIVATE) };

    let catalog = enumerate_windows(false).unwrap();
    assert!(
        catalog
            .iter()
            .all(|candidate| candidate.handle != WindowHandle(host.0 as isize))
    );
    assert!(
        catalog.iter().any(|candidate| candidate.handle == first),
        "a hidden helper owner must not exclude a visible app"
    );
    let candidate = candidate_for(first, false).unwrap();
    let second_candidate = candidate_for(second, false).unwrap();
    let mut stale = candidate.clone();
    stale.process_start_ticks -= 1;

    let mut backend = DockHost::new(WindowHandle(host.0 as isize)).unwrap();
    assert!(backend.attach(&stale).is_err());
    backend.attach(&candidate).unwrap();
    backend.attach(&second_candidate).unwrap();
    assert!(backend.attach(&candidate).is_err());
    assert!(candidate_for(first, true).is_none());
    assert!(backend.is_alive(first));
    // SAFETY: verifies that the fixture window remains its own top-level ancestor.
    let root = unsafe { GetAncestor(first.0 as HWND, GA_ROOT) };
    assert_eq!(root, first.0 as HWND);
    assert_eq!(owner(first), WindowHandle(host.0 as isize));

    let left = Rect {
        x: 120,
        y: 180,
        width: 290,
        height: 190,
    };
    let right = Rect {
        x: 426,
        y: 180,
        width: 290,
        height: 190,
    };
    let layout = [
        Placement {
            window: first,
            bounds: left,
        },
        Placement {
            window: second,
            bounds: right,
        },
    ];
    backend.synchronize(true, &layout).unwrap();
    assert_eq!(rect(first.0 as HWND), left);
    assert_eq!(rect(second.0 as HWND), right);
    assert!(visible(first));
    verify_hover(&mut backend, &host, first, left);
    assert!(backend.supports_opacity(first));
    assert!(backend.set_opacity(first, 65).unwrap());
    assert_ne!(styles(first).1 as u32 & WS_EX_LAYERED, 0);
    assert!(backend.set_opacity(first, 100).unwrap());
    assert_eq!(styles(first).1 as u32 & WS_EX_LAYERED, 0);

    let screens = monitors().unwrap();
    assert!(
        screens
            .iter()
            .any(|monitor| monitor.primary && monitor.work_area.width > 0)
    );
    let detached = window(
        "WindowDock test detached host",
        310,
        120,
        500,
        300,
        null_mut(),
    );
    // SAFETY: this test owns the just-created host. No activation is requested.
    unsafe { ShowWindow(detached.0, SW_SHOWNOACTIVATE) };
    let detached_handle = WindowHandle(detached.0 as isize);
    backend.register_workspace_host(detached_handle).unwrap();
    backend.set_workspace_host(second, detached_handle).unwrap();
    backend
        .synchronize_host(detached_handle, true, &layout[1..])
        .unwrap();
    backend.synchronize(false, &[]).unwrap();
    assert_eq!(owner(second), detached_handle);
    assert!(!visible(first));
    assert!(visible(second));
    backend.release_workspace_host(detached_handle).unwrap();
    assert_eq!(owner(second), WindowHandle(host.0 as isize));
    backend.synchronize(true, &layout[1..]).unwrap();
    assert!(!visible(first));
    assert!(visible(second));
    backend.synchronize(false, &layout).unwrap();
    assert!(!visible(second));
    drop(backend);

    assert_eq!(owner(first), initial_owner);
    assert!(visible(first));
    assert_eq!(styles(first), initial_styles);
    assert_eq!(rect(first.0 as HWND), original);
    assert_eq!(original_region(first.0 as HWND), initial_region);
    assert!(candidate_for(first, true).is_some());
}

fn verify_hover(backend: &mut DockHost, host: &OwnWindow, target: WindowHandle, bounds: Rect) {
    // SAFETY: raise only the test-owned host without asking Windows to change foreground.
    let moved = unsafe {
        SetWindowPos(
            host.0,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
    };
    assert_ne!(moved, 0);
    backend.set_hover_enabled(true).unwrap();
    let foreground = foreground_window();
    let point = ((bounds.x + 40) as u16 as u32) | (((bounds.y + 40) as u16 as u32) << 16);
    let wheel = 120 << 16;
    assert!(
        backend.forward_wheel(WM_MOUSEWHEEL, wheel, point as isize),
        "the isolated inactive pane did not receive the hover wheel"
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    let received = loop {
        // SAFETY: observes the wheel test marker on the isolated target fixture HWND.
        let received = unsafe { GetPropW(target.0 as HWND, WHEEL_RECEIVED) } as usize;
        if received != 0 || Instant::now() >= deadline {
            break received;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(received, wheel);
    assert_eq!(foreground_window(), foreground);
    backend.set_hover_enabled(false).unwrap();
}

struct Profile(PathBuf);

impl Profile {
    fn new() -> Self {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "windowdock-guard-test-{}-{time}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn has_journal(&self) -> bool {
        fs::read_dir(&self.0).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("native-session-")
        })
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

fn dock_fixture(profile: &Path, pane: WindowHandle) {
    let candidate = candidate_for(pane, false).unwrap();
    let host = window("WindowDock crash test host", 88, 88, 700, 400, null_mut());
    // SAFETY: this test owns the just-created host. No activation is requested.
    unsafe { ShowWindow(host.0, SW_SHOWNOACTIVATE) };
    let handle = WindowHandle(host.0 as isize);
    let mut backend = DockHost::with_guardian(handle, profile).unwrap();
    backend.attach(&candidate).unwrap();
    backend
        .synchronize(
            true,
            &[Placement {
                window: pane,
                bounds: Rect {
                    x: 122,
                    y: 145,
                    width: 290,
                    height: 190,
                },
            }],
        )
        .unwrap();
    println!("DOCK {}", handle.0);
    std::io::stdout().flush().unwrap();
    pump();
}

fn guardian_restores_after_host_termination() {
    let profile = Profile::new();
    let (_fixture, [original_owner, foreign, _]) = start_fixture();
    let original_bounds = rect(foreign.0 as HWND);
    let original_styles = styles(foreign);
    let initial_region = original_region(foreign.0 as HWND);
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .arg("--fixture-dock")
        .arg(&profile.0)
        .arg(foreign.0.to_string());
    let (mut host, [host_handle]) = start_child(&mut command, "DOCK ");
    assert_eq!(owner(foreign), host_handle);
    assert_ne!(rect(foreign.0 as HWND), original_bounds);
    assert!(profile.has_journal());
    assert_eq!(
        recover_orphans(&profile.0).unwrap(),
        0,
        "a live host must not be recovered"
    );
    assert_eq!(owner(foreign), host_handle);

    host.0.kill().unwrap();
    host.0.wait().unwrap();
    let deadline = Instant::now() + Duration::from_secs(8);
    while profile.has_journal() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !profile.has_journal(),
        "the guard did not consume the crash journal"
    );
    assert_eq!(owner(foreign), original_owner);
    assert!(visible(foreign));
    assert_eq!(styles(foreign), original_styles);
    assert_eq!(rect(foreign.0 as HWND), original_bounds);
    assert_eq!(original_region(foreign.0 as HWND), initial_region);
    assert!(candidate_for(foreign, true).is_some());
}
