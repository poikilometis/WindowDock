use std::{
    ffi::OsString,
    fs,
    io::{self, Write},
    path::Path,
    process::Command,
    ptr::null_mut,
};

use serde_json::Value;
use windowdock_windows::{DockHost, Placement, Rect, WindowHandle, candidate_for, diagnostics_cli};
use windows_sys::Win32::{
    Foundation::{HWND, LRESULT},
    UI::{HiDpi::*, Input::Ime::*, WindowsAndMessaging::*},
};

use super::{create_window, fixture_class, owner, pump, rect, start_child, styles};

#[path = "composition.rs"]
mod composition;
#[path = "integrity.rs"]
mod integrity;
pub(super) use composition::{DRAW_COMPOSITION, draw_composition, remove_composition};
pub(super) use integrity::restricted_attach;

pub(super) const CHECK_IME: u32 = WM_APP + 41;
const EDIT_ID: usize = 606;
const EDITOR_TITLE: &str = "WindowDock DPI and IME fixture";
const INPUT_CONTEXT: *const u16 = windows_sys::w!("WindowDock.Test.InputContext");

pub(super) fn fixture() -> io::Result<()> {
    let bounds = Rect {
        x: 120,
        y: 145,
        width: 360,
        height: 245,
    };
    // SAFETY: this changes only the fixture thread. Each new top-level window inherits its
    // thread's current DPI context. All created windows remain in this child process.
    let (editor, compositor) = unsafe {
        let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE);
        assert!(!previous.is_null());
        let editor = create_window(EDITOR_TITLE, bounds, null_mut(), WS_EX_NOACTIVATE);
        let edit = CreateWindowExW(
            0,
            windows_sys::w!("Edit"),
            windows_sys::w!("Fixture"),
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | ES_AUTOHSCROLL as u32,
            8,
            8,
            200,
            28,
            editor.0,
            EDIT_ID as _,
            fixture_class(),
            null_mut(),
        );
        assert!(!edit.is_null());
        let input = ImmCreateContext();
        assert!(!input.is_null());
        ImmAssociateContext(edit, input);
        assert_ne!(SetPropW(editor.0, INPUT_CONTEXT, input), 0);
        assert_eq!(ime_context_preserved(editor.0), 1);

        assert!(
            !SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_null()
        );
        let compositor = create_window(
            "WindowDock nonredirected compositor fixture",
            Rect { x: 500, ..bounds },
            null_mut(),
            WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
        );
        assert!(!SetThreadDpiAwarenessContext(previous).is_null());
        ShowWindow(editor.0, SW_SHOWNOACTIVATE);
        ShowWindow(compositor.0, SW_SHOWNOACTIVATE);
        (editor, compositor)
    };
    composition::install(compositor.0)?;
    println!(
        "COMPATIBILITY {} {}",
        editor.0 as isize, compositor.0 as isize
    );
    io::stdout().flush()?;
    pump();
    Ok(())
}

pub(super) fn ime_context_preserved(window: HWND) -> LRESULT {
    // SAFETY: this runs inside the fixture that owns the Edit control and its IME context.
    // The property is an opaque context handle, and an acquired context is always released.
    unsafe {
        let expected = GetPropW(window, INPUT_CONTEXT);
        let edit = GetDlgItem(window, EDIT_ID as i32);
        if expected.is_null() || edit.is_null() {
            return 0;
        }
        let context = ImmGetContext(edit);
        if context.is_null() {
            return 0;
        }
        let preserved = context == expected;
        ImmReleaseContext(edit, context);
        LRESULT::from(preserved)
    }
}

pub(super) fn remove_ime_context(window: HWND) {
    // SAFETY: this is called during destruction of a fixture-owned window. Only
    // the test IME context stored on this window can be released here.
    unsafe {
        let context = RemovePropW(window, INPUT_CONTEXT);
        if !context.is_null() {
            ImmDestroyContext(context);
        }
    }
}

fn check_ime(window: WindowHandle) {
    let mut result = 0;
    // SAFETY: the custom message targets the exact fixture and carries no cross-process pointer.
    let delivered = unsafe {
        SendMessageTimeoutW(
            window.0 as HWND,
            CHECK_IME,
            0,
            0,
            SMTO_ABORTIFHUNG,
            1000,
            &mut result,
        )
    };
    assert_ne!(delivered, 0, "IME fixture did not respond");
    assert_eq!(result, 1, "the fixture Edit lost its input context");
}

fn report(output: &Path, name: &str, window: WindowHandle) -> io::Result<Value> {
    let path = output.join(name);
    diagnostics_cli(&[
        OsString::from("--window-diagnostics"),
        path.clone().into_os_string(),
        OsString::from("--hwnd"),
        OsString::from(window.0.to_string()),
    ])
    .expect("diagnostics command recognized")?;
    let report: Value = serde_json::from_slice(&fs::read(path)?)?;
    assert_eq!(report["schema_version"], 1);
    let windows = report["windows"].as_array().expect("diagnostic windows");
    assert_eq!(windows.len(), 1);
    assert_eq!(windows[0]["hwnd"], format!("0x{:x}", window.0));
    assert!(windows[0]["keyboard_language_id"].as_u64().unwrap() > 0);
    assert!(windows[0]["has_imm_ime"].is_boolean());
    assert!(windows[0]["security"]["integrity_rid"].is_number());
    assert!(windows[0].get("title").is_none());
    Ok(windows[0].clone())
}

pub(super) fn run(output: &Path) -> io::Result<()> {
    fs::create_dir_all(output)?;
    let mut command = Command::new(std::env::current_exe()?);
    command.arg("--fixture-compatibility-windows");
    let (_fixture, [edit, compositor]) = start_child(&mut command, "COMPATIBILITY ");
    let original =
        [edit, compositor].map(|window| (owner(window), styles(window), rect(window.0 as HWND)));
    let unaware = report(output, "dpi-unaware-before.json", edit)?;
    let aware = report(output, "nonredirected-before.json", compositor)?;
    assert_eq!(unaware["dpi_awareness"], "unaware");
    assert_eq!(unaware["dpi"], 96);
    assert_eq!(aware["dpi_awareness"], "per_monitor_v2");
    assert_eq!(aware["no_redirection_bitmap"], true);
    assert!(
        aware["observations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|flag| flag == "compositor_sensitive_style")
    );
    check_ime(edit);
    let before_frame = composition::verify(compositor, 0, "before docking")?;

    let host = super::window(
        "WindowDock compatibility host",
        88,
        88,
        700,
        400,
        null_mut(),
    );
    // SAFETY: this is a fixture-only host and the show command preserves activation.
    unsafe { ShowWindow(host.0, SW_SHOWNOACTIVATE) };
    let mut backend = DockHost::new(WindowHandle(host.0 as isize))?;
    for window in [edit, compositor] {
        backend.attach(&candidate_for(window, true).expect("available fixture window"))?;
    }
    let bounds = Rect {
        x: 100,
        y: 110,
        width: 286,
        height: 197,
    };
    backend.synchronize(
        true,
        &[
            Placement {
                window: edit,
                bounds,
                clip: None,
            },
            Placement {
                window: compositor,
                bounds: Rect { x: 410, ..bounds },
                clip: None,
            },
        ],
    )?;
    check_ime(edit);
    let docked_frame = composition::verify(compositor, 1, "while docked")?;
    backend.release_all()?;
    check_ime(edit);
    let restored_frame = composition::verify(compositor, 2, "after restoration")?;
    for (index, window) in [edit, compositor].into_iter().enumerate() {
        let actual = (owner(window), styles(window), rect(window.0 as HWND));
        assert_eq!(actual, original[index]);
    }
    let restored = report(output, "nonredirected-restored.json", compositor)?;
    assert_eq!(restored["no_redirection_bitmap"], true);
    assert_eq!(restored["bounds"], aware["bounds"]);
    println!(
        "PASS mixed DPI awareness, retained native Edit input context, and nonredirected window restoration"
    );
    fs::write(
        output.join("directcomposition-frames.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "rasterizer": "D3D11 WARP",
            "verification": "readback from DirectComposition surface and compositor commit completion",
            "frames": [before_frame, docked_frame, restored_frame],
        }))?,
    )?;
    println!(
        "PASS DirectComposition surface renders and commits red, green, and blue WARP frames across docking and restoration"
    );
    integrity::run(edit, &unaware)?;
    Ok(())
}
