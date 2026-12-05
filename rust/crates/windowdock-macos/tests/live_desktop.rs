#[cfg(target_os = "macos")]
fn main() -> std::io::Result<()> {
    use std::{
        fs, io,
        path::Path,
        process::{Child, Command},
        time::{Duration, Instant},
    };

    use objc2_core_foundation::{CFRunLoop, kCFRunLoopDefaultMode};
    use windowdock_platform::{Permission, Rect, WindowId};

    let mut backend = windowdock_macos::connect()?;
    let permission = backend.permission();
    let test_windows = match std::env::var("WINDOWDOCK_MACOS_LIVE_TEST").as_deref() {
        Ok("1") => true,
        Ok("if-granted") => permission == Permission::Granted,
        _ => false,
    };
    if !test_windows {
        if permission == Permission::Required {
            let unknown = WindowId(u64::MAX);
            let bounds = Rect {
                x: 0,
                y: 0,
                width: 320,
                height: 240,
            };
            for (operation, result) in [
                ("discover", backend.windows().map(drop)),
                ("identify focus", backend.focused().map(drop)),
                ("arrange", backend.arrange(unknown, bounds)),
                ("focus", backend.focus(unknown)),
                ("restore", backend.restore(unknown)),
            ] {
                assert_eq!(
                    result.unwrap_err().kind(),
                    io::ErrorKind::PermissionDenied,
                    "Untrusted clients must see a permission error when they {operation}."
                );
            }
            println!("The untrusted backend denied discovery, arrangement, focus and restore.");
        }
        println!("Set WINDOWDOCK_MACOS_LIVE_TEST=1 to run the macOS desktop fixture.");
        return Ok(());
    }

    struct Fixture(Child);

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn wait_for<T>(mut sample: impl FnMut() -> io::Result<Option<T>>) -> io::Result<T> {
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if let Some(result) = sample()? {
                return Ok(result);
            }
            // SAFETY: this is the system-defined run-loop mode for the test's main thread.
            let mode = unsafe { kCFRunLoopDefaultMode };
            CFRunLoop::run_in_mode(mode, 0.025, true);
            std::thread::sleep(Duration::from_millis(25));
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "The fixture window did not reach the expected state.",
        ))
    }

    assert_eq!(
        permission,
        Permission::Granted,
        "Grant Accessibility to this test runner before starting the live fixture."
    );
    assert!(!backend.capabilities().dock);

    let directory = tempfile::tempdir()?;
    let contents = directory.path().join("WindowDock Fixture.app/Contents");
    fs::create_dir_all(contents.join("MacOS"))?;
    fs::write(
        contents.join("Info.plist"),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<dict>
    <key>CFBundleExecutable</key><string>WindowDockFixture</string>
    <key>CFBundleIdentifier</key><string>org.windowdock.accessibility-fixture</string>
    <key>CFBundleName</key><string>WindowDock Fixture</string>
    <key>CFBundlePackageType</key><string>APPL</string>
</dict>
</plist>"#,
    )?;
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/windows.swift");
    let fixture_path = contents.join("MacOS/WindowDockFixture");
    let status = Command::new("xcrun")
        .arg("swiftc")
        .arg(source)
        .arg("-o")
        .arg(&fixture_path)
        .status()?;
    if !status.success() {
        return Err(io::Error::other(
            "Could not compile the AppKit window fixture.",
        ));
    }

    let fixture = Fixture(Command::new(fixture_path).spawn()?);
    let pid = Some(fixture.0.id());
    let (first, second) = wait_for(|| {
        let windows = backend.windows()?;
        let first = windows
            .iter()
            .find(|window| window.process_id == pid && window.title == "WindowDock Fixture A");
        let second = windows
            .iter()
            .find(|window| window.process_id == pid && window.title == "WindowDock Fixture B");
        Ok(first
            .zip(second)
            .map(|(first, second)| (first.clone(), second.clone())))
    })?;
    let target = Rect {
        x: first.bounds.x.saturating_add(32),
        y: second.bounds.y,
        width: second.bounds.width.saturating_add(80),
        height: second.bounds.height.saturating_add(40),
    };
    backend.arrange(second.id, target)?;
    let windows = backend.windows()?;
    assert_eq!(
        windows
            .iter()
            .find(|window| window.id == second.id)
            .unwrap()
            .bounds,
        target
    );
    assert_eq!(
        windows
            .iter()
            .find(|window| window.id == first.id)
            .unwrap()
            .bounds,
        first.bounds
    );

    backend.focus(second.id)?;
    wait_for(|| Ok((backend.focused()? == Some(second.id)).then_some(())))?;
    backend.restore(second.id)?;
    assert_eq!(
        backend
            .windows()?
            .iter()
            .find(|window| window.id == second.id)
            .unwrap()
            .bounds,
        second.bounds,
    );
    println!("AppKit fixture discovery, selective arrangement, focus and restore passed.");
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() {}
