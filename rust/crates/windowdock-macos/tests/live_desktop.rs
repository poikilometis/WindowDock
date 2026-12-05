#[cfg(target_os = "macos")]
fn main() -> std::io::Result<()> {
    use std::{
        fs, io,
        path::Path,
        process::{Child, Command},
        time::{Duration, Instant},
    };

    use objc2::rc::autoreleasepool;
    use objc2_app_kit::{NSRunningApplication, NSWorkspace};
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

    fn wait_for<T>(
        fixture: &mut Fixture,
        stage: &str,
        mut sample: impl FnMut() -> io::Result<Option<T>>,
    ) -> io::Result<T> {
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            if let Some(status) = fixture.0.try_wait()? {
                return Err(io::Error::other(format!(
                    "{stage}: fixture exited with {status}."
                )));
            }
            let result = sample()
                .map_err(|error| io::Error::new(error.kind(), format!("{stage}: {error}")))?;
            if let Some(result) = result {
                return Ok(result);
            }
            // SAFETY: this is the system-defined run-loop mode for the test's main thread.
            let mode = unsafe { kCFRunLoopDefaultMode };
            CFRunLoop::run_in_mode(mode, 0.025, true);
            std::thread::sleep(Duration::from_millis(25));
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("{stage}: fixture PID {} timed out.", fixture.0.id()),
        ))
    }

    fn registration(pid: u32) -> String {
        autoreleasepool(|_| {
            let Some(app) =
                NSRunningApplication::runningApplicationWithProcessIdentifier(pid as i32)
            else {
                return "The fixture PID is absent from AppKit".into();
            };
            format!(
                "AppKit activation policy {:?}, launch date {}, finished launching {}, active {}",
                app.activationPolicy(),
                app.launchDate().is_some(),
                app.isFinishedLaunching(),
                app.isActive()
            )
        })
    }

    fn is_frontmost(pid: u32) -> bool {
        autoreleasepool(|_| {
            NSWorkspace::sharedWorkspace()
                .frontmostApplication()
                .is_some_and(|app| app.processIdentifier() == pid as i32)
        })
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
    let started = Instant::now();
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
    println!("Compiled AppKit fixture in {:.2?}.", started.elapsed());

    let ready = directory.path().join("windows-ready");
    let mut fixture = Fixture(Command::new(fixture_path).arg(&ready).spawn()?);
    let pid = fixture.0.id();
    println!("Launched AppKit fixture PID {pid}.");
    wait_for(&mut fixture, "Start AppKit event loop", || {
        Ok(ready.is_file().then_some(()))
    })?;
    println!("AppKit event loop started. Discovering both fixture windows.");

    let mut fixture_titles = Vec::new();
    let (first, second) = wait_for(&mut fixture, "Discover both AppKit fixture windows", || {
        let windows = backend.windows()?;
        let owned = || {
            windows
                .iter()
                .filter(|window| window.process_id == Some(pid))
        };
        fixture_titles = owned().map(|window| window.title.clone()).collect();
        let first = owned().find(|window| window.title == "WindowDock Fixture A");
        let second = owned().find(|window| window.title == "WindowDock Fixture B");
        Ok(first
            .zip(second)
            .map(|(first, second)| (first.clone(), second.clone())))
    })
    .map_err(|error| {
        io::Error::new(
            error.kind(),
            format!(
                "{error} {}. WindowDock titles for this PID: {fixture_titles:?}.",
                registration(pid)
            ),
        )
    })?;
    println!("Discovered fixture windows A and B. Arranging window B.");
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

    println!("Arrangement verified. Requesting keyboard focus for fixture window B.");
    let mut focused = None;
    let focus = backend.focus(second.id).and_then(|()| {
        wait_for(&mut fixture, "Verify keyboard focus on fixture window B", || {
            focused = backend.focused()?;
            Ok((focused == Some(second.id)).then_some(()))
        })
    }).map_err(|error| {
        io::Error::new(error.kind(), format!(
            "{error} Fixture frontmost: {}. Expected {:?} for B, last focused ID {focused:?}. Fixture A has ID {:?}.",
            is_frontmost(pid), second.id, first.id,
        ))
    });
    if let Err(error) = &focus {
        eprintln!("{error}");
    }
    println!("Restoring fixture window B to its original bounds.");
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
    focus?;
    println!("AppKit fixture discovery, selective arrangement, focus and restore passed.");
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn main() {}
