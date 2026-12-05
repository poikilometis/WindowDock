use std::{
    fs,
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};

use windowdock_l10n::Locale;
use windowdock_profile::{ProfileStore, Workspace};
use windowdock_windows::WindowHandle;
use windows_sys::{
    Win32::{
        Foundation::HWND,
        Graphics::Gdi::{
            CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetPixel,
            ReleaseDC, SelectObject,
        },
        UI::WindowsAndMessaging::*,
    },
    core::w,
};

use super::{Appearance, COLOR_KEY, Rect, Theme};
use crate::desktop::{
    session::Session,
    view::{Desktop, THEME_ACTION},
};

struct NativeWindow(HWND);

impl NativeWindow {
    fn new() -> Self {
        // SAFETY: STATIC is a system class. The fixture owns the resulting window
        // and leaves it hidden to avoid moving the user's foreground window.
        let window = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                w!("STATIC"),
                w!("WindowDock appearance fixture"),
                WS_POPUP | WS_CAPTION | WS_SYSMENU,
                15,
                15,
                720,
                410,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            )
        };
        assert!(!window.is_null());
        Self(window)
    }
}

impl Drop for NativeWindow {
    fn drop(&mut self) {
        // SAFETY: The fixture destroys only its own window, on the creating thread.
        unsafe {
            DestroyWindow(self.0);
        }
    }
}

#[test]
fn theme_preview_can_cancel_or_commit_without_persisting_the_preview() {
    let profile = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(profile.path());
    let owner = NativeWindow::new();
    let session = Session::open(WindowHandle(owner.0 as _), store.clone()).unwrap();
    let mut desktop = Desktop::new(owner.0, session, Locale::default()).unwrap();
    let original = desktop.session.profile.settings.theme_id.clone();
    let pick = |desktop: &mut Desktop, id| {
        let window = desktop.theme_picker_window().expect("theme dialog");
        let mut message = MSG::default();
        // SAFETY: Only our dialog and its owner's queue are used.
        unsafe {
            SendMessageW(window, WM_COMMAND, id, 0);
            assert_ne!(
                PeekMessageW(&mut message, owner.0, THEME_ACTION, THEME_ACTION, PM_REMOVE),
                0
            );
            assert_eq!(message.lParam as HWND, window);
        }
        desktop.process_theme_picker(message.lParam as HWND, message.wParam);
    };

    desktop.show_theme_picker_for_test().unwrap();
    pick(&mut desktop, 101);
    assert_eq!(desktop.session.profile.settings.theme_id, original);
    assert_eq!(desktop.previewed_theme_for_test(), Some(Theme::Light.id()));
    desktop.session.save().unwrap();
    assert_eq!(store.load().unwrap().profile.settings.theme_id, original);
    pick(&mut desktop, IDCANCEL as usize);
    assert_eq!(desktop.previewed_theme_for_test(), None);
    assert!(desktop.theme_picker_window().is_none());
    desktop.show_theme_picker_for_test().unwrap();
    pick(&mut desktop, 104);
    pick(&mut desktop, IDOK as usize);
    desktop.session.save().unwrap();
    assert_eq!(
        store.load().unwrap().profile.settings.theme_id,
        Theme::Beams.id()
    );
}

#[test]
fn wallpaper_pixels_and_transparent_mode_reach_the_native_host() {
    let fixture = tempfile::tempdir().unwrap();
    let path = fixture.path().join("color.bmp");
    let mut bmp = vec![0_u8; 58];
    bmp[..2].copy_from_slice(b"BM");
    for (offset, number) in [(2, 58_u32), (10, 54), (14, 40), (18, 1), (22, 1), (34, 4)] {
        bmp[offset..offset + 4].copy_from_slice(&number.to_le_bytes());
    }
    bmp[26] = 1;
    bmp[28] = 24;
    bmp[54..57].copy_from_slice(&[0x38, 0x79, 0xca]);
    fs::write(&path, bmp).unwrap();

    let host = NativeWindow::new();
    let mut visual = Appearance::new();
    let mut tab = Workspace::new("Wallpaper test");
    tab.background_mode = "image".into();
    tab.background_path = path.to_string_lossy().into_owned();
    visual.configure(host.0, Theme::Light, &tab).unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    while !visual.take_wallpaper().unwrap() {
        assert!(Instant::now() < end, "wallpaper decode did not finish");
        thread::sleep(Duration::from_millis(10));
    }
    // SAFETY: The screen DC is borrowed briefly only to select a compatible format.
    // All pixel drawing and queries use the fixture's own memory bitmap.
    unsafe {
        let screen = GetDC(null_mut());
        assert!(!screen.is_null());
        let dc = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, 90, 50);
        assert!(!dc.is_null() && !bitmap.is_null());
        let previous = SelectObject(dc, bitmap);
        visual.paint(dc, Rect::new(0, 0, 90, 50));
        assert_eq!(GetPixel(dc, 35, 40), 0x0038_79ca);

        tab.background_mode = "transparent".into();
        visual.configure(host.0, Theme::Light, &tab).unwrap();
        let mut key = 0;
        let mut flags = 0;
        let mut alpha = 0;
        assert_ne!(
            GetLayeredWindowAttributes(host.0, &mut key, &mut alpha, &mut flags),
            0
        );
        assert_eq!(flags & LWA_COLORKEY, LWA_COLORKEY);
        assert_eq!(key, COLOR_KEY);
        visual.paint(dc, Rect::new(0, 0, 90, 50));
        assert_eq!(GetPixel(dc, 35, 40), COLOR_KEY);
        SelectObject(dc, previous);
        DeleteObject(bitmap);
        DeleteDC(dc);
        ReleaseDC(null_mut(), screen);
    }
}
