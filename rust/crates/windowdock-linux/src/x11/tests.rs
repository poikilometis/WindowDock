use super::*;

const TEST_TITLE: &str = "WindowDock isolated X11 fixture";

#[test]
#[ignore = "manual benchmark on an empty private Xvfb display"]
fn profile_x11_discovery() {
    const FIRST_SCANS: usize = 32;
    const REPEATED_SCANS: usize = 96;
    let display = std::env::var("WINDOWDOCK_X11_TEST_DISPLAY")
        .expect("Set WINDOWDOCK_X11_TEST_DISPLAY to the private Xvfb display.");
    let (client, screen) = RustConnection::connect(Some(&display)).unwrap();
    let root = client.setup().roots[screen].root;
    assert!(
        response(client.query_tree(root))
            .unwrap()
            .children
            .is_empty(),
        "The discovery benchmark requires an empty X11 display."
    );
    let atoms = Atoms::new(&client).unwrap().reply().unwrap();
    for window_count in [8, 20, 64] {
        let mut fixtures = Vec::with_capacity(window_count);
        for index in 0..window_count {
            let title = format!("WindowDock benchmark window {index}");
            let xid = fixture_window(&client, root, &title);
            fixtures.push(xid);
            if index % 4 != 0 {
                checked(client.change_property8(
                    PropMode::REPLACE,
                    xid,
                    atoms._NET_WM_NAME,
                    atoms.UTF8_STRING,
                    title.as_bytes(),
                ))
                .unwrap();
            }
        }

        let scan = |backend: &mut X11| {
            let started = Instant::now();
            let windows = backend.windows().unwrap();
            let elapsed = started.elapsed().as_nanos();
            assert_eq!(windows.len(), window_count);
            elapsed
        };
        let mut first = (0..FIRST_SCANS)
            .map(|_| scan(&mut X11::connect_display(Some(&display)).unwrap()))
            .collect::<Vec<_>>();
        let mut backend = X11::connect_display(Some(&display)).unwrap();
        scan(&mut backend);
        let mut repeated = (0..REPEATED_SCANS)
            .map(|_| scan(&mut backend))
            .collect::<Vec<_>>();
        first.sort_unstable();
        repeated.sort_unstable();
        let point = |samples: &[u128], percentile: usize| {
            samples[(samples.len() * percentile).div_ceil(100) - 1] as u64
        };
        println!(
            "{}",
            serde_json::json!({
                "benchmark": "x11_discovery",
                "windows": window_count,
                "first_scan": { "samples": FIRST_SCANS, "p50_ns": point(&first, 50), "p95_ns": point(&first, 95) },
                "repeated_scan": { "samples": REPEATED_SCANS, "p50_ns": point(&repeated, 50), "p95_ns": point(&repeated, 95) },
            })
        );
        drop(backend);
        for xid in fixtures {
            checked(client.destroy_window(xid)).unwrap();
        }
    }
}

#[test]
#[ignore = "requires a dedicated Xvfb display"]
fn discovery_batches_skip_stale_entries_and_refresh_live_metadata() {
    let display = std::env::var("WINDOWDOCK_X11_TEST_DISPLAY")
        .expect("Set WINDOWDOCK_X11_TEST_DISPLAY to the private Xvfb display.");
    let (client, screen) = RustConnection::connect(Some(&display)).unwrap();
    let root = client.setup().roots[screen].root;
    let atoms = Atoms::new(&client).unwrap().reply().unwrap();
    let stale = fixture_window(&client, root, "Stale fixture");
    let hidden = fixture_window(&client, root, "Hidden fixture");
    let live = fixture_window(&client, root, "Legacy title");
    checked(client.destroy_window(stale)).unwrap();
    checked(client.unmap_window(hidden)).unwrap();
    let publish = |ids: &[Xid]| {
        checked(client.change_property32(
            PropMode::REPLACE,
            root,
            atoms._NET_CLIENT_LIST_STACKING,
            AtomEnum::WINDOW,
            ids,
        ))
        .unwrap();
    };
    publish(&[stale, hidden, live]);

    let mut backend = X11::connect_display(Some(&display)).unwrap();
    assert!(!backend.managed);
    let first = backend.windows().unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].title, "Legacy title");
    assert!(first[0].visible);
    assert_eq!(first[0].process_id, Some(std::process::id()));

    checked(client.change_property8(
        PropMode::REPLACE,
        live,
        atoms._NET_WM_NAME,
        atoms.UTF8_STRING,
        b"Current title",
    ))
    .unwrap();
    let resized = rect(50, 70, 260, 140);
    checked(client.configure_window(live, &configure(resized))).unwrap();
    let current = backend.windows().unwrap();
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].id, first[0].id);
    assert_eq!(current[0].title, "Current title");
    assert_eq!(current[0].bounds, resized);

    checked(client.destroy_window(live)).unwrap();
    let replacement = fixture_window(&client, root, "Current title");
    publish(&[stale, hidden, live, replacement]);
    let remaining = backend.windows().unwrap();
    assert_eq!(remaining.len(), 1);
    assert_ne!(remaining[0].id, first[0].id);
    assert_eq!(remaining[0].title, "Current title");
    checked(client.delete_property(root, atoms._NET_CLIENT_LIST_STACKING)).unwrap();
}

#[test]
#[ignore = "requires a dedicated Xvfb display"]
fn owned_board_keeps_foreign_windows_alive_and_restores_the_original_placement() {
    let display = std::env::var("WINDOWDOCK_X11_TEST_DISPLAY")
        .expect("Set WINDOWDOCK_X11_TEST_DISPLAY to the private Xvfb display.");
    let (client, screen) = RustConnection::connect(Some(&display)).unwrap();
    let root = client.setup().roots[screen].root;
    let guest = fixture_window(&client, root, TEST_TITLE);

    let mut backend = X11::connect_display(Some(&display)).unwrap();
    assert!(backend.capabilities().dock);
    let initial = eventually(|| {
        backend
            .windows()
            .unwrap()
            .into_iter()
            .find(|row| row.title == TEST_TITLE)
    });
    let target = rect(160, 170, 350, 220);
    backend.arrange(initial.id, target).unwrap();
    eventually(|| (backend.bounds(guest).unwrap().0 == target).then_some(()));
    backend.focus(initial.id).unwrap();
    eventually(|| (backend.focused().unwrap() == Some(initial.id)).then_some(()));

    let host = backend.dock_host(rect(100, 100, 540, 340)).unwrap() as Xid;
    let tile = rect(12, 14, 330, 200);
    backend.dock(initial.id, u64::from(host), tile).unwrap();
    assert_eq!(response(client.query_tree(guest)).unwrap().parent, host);
    let geometry = response(client.get_geometry(guest)).unwrap();
    assert_eq!(
        (geometry.x, geometry.y, geometry.width, geometry.height),
        (12, 14, 330, 200)
    );
    assert!(
        backend
            .windows()
            .unwrap()
            .iter()
            .any(|row| row.id == initial.id)
    );
    let other_title = "WindowDock other isolated X11 window";
    let other = fixture_window(&client, root, other_title);
    let other_id = eventually(|| {
        backend
            .windows()
            .unwrap()
            .into_iter()
            .find(|window| window.title == other_title)
            .map(|window| window.id)
    });
    let third_title = "WindowDock third isolated X11 window";
    let third = fixture_window(&client, root, third_title);
    let third_id = eventually(|| {
        backend
            .windows()
            .unwrap()
            .into_iter()
            .find(|window| window.title == third_title)
            .map(|window| window.id)
    });
    let placements = [
        (initial.id, rect(12, 14, 0, 200)),
        (other_id, rect(350, 14, 176, 115)),
        (third_id, rect(350, 135, 176, 115)),
    ];
    let error = backend
        .dock_windows(u64::from(host), &placements)
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    for (window, bounds) in
        [guest, other, third]
            .into_iter()
            .zip([tile, placements[1].1, placements[2].1])
    {
        assert_eq!(response(client.query_tree(window)).unwrap().parent, host);
        let geometry = response(client.get_geometry(window)).unwrap();
        assert_eq!(
            (
                i32::from(geometry.x),
                i32::from(geometry.y),
                u32::from(geometry.width),
                u32::from(geometry.height)
            ),
            (bounds.x, bounds.y, bounds.width, bounds.height)
        );
    }
    backend.restore(third_id).unwrap();
    backend.restore(other_id).unwrap();
    checked(client.destroy_window(third)).unwrap();
    backend.focus(other_id).unwrap();
    eventually(|| (backend.focused().unwrap() == Some(other_id)).then_some(()));
    backend.focus(initial.id).unwrap();
    eventually(|| (response(client.get_input_focus()).unwrap().focus == guest).then_some(()));
    checked(client.destroy_window(other)).unwrap();
    assert_eq!(
        backend.focus(other_id).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    if backend.capabilities().clip {
        backend.clip(initial.id, Some(rect(0, 0, 120, 80))).unwrap();
        assert!(
            response(client.shape_query_extents(guest))
                .unwrap()
                .clip_shaped
        );
    }

    // Exercise the same WM_DELETE_WINDOW delivery that the desktop window manager uses.
    let event = ClientMessageEvent::new(
        32,
        host,
        backend.atoms.WM_PROTOCOLS,
        [backend.atoms.WM_DELETE_WINDOW, CURRENT_TIME, 0, 0, 0],
    );
    checked(client.send_event(false, host, EventMask::NO_EVENT, event)).unwrap();
    eventually(|| {
        backend.poll_events().unwrap();
        backend.host.is_none().then_some(())
    });
    eventually(|| (backend.bounds(guest).unwrap().0 == initial.bounds).then_some(()));
    assert!(
        !response(client.shape_query_extents(guest))
            .unwrap()
            .clip_shaped
    );

    let host = backend.dock_host(rect(100, 110, 510, 320)).unwrap() as Xid;
    backend.dock(initial.id, u64::from(host), tile).unwrap();

    // Force regular restoration to fail and verify X11's server-side save set
    // releases the guest when the connection that owns the board is destroyed.
    backend
        .saved
        .get_mut(&initial.id)
        .unwrap()
        .original_bounds
        .width = 0;
    drop(backend);
    eventually(|| {
        let tree = response(client.query_tree(guest)).unwrap();
        (tree.parent != host).then_some(())
    });
    eventually(|| {
        (response(client.get_window_attributes(guest))
            .unwrap()
            .map_state
            == MapState::VIEWABLE)
            .then_some(())
    });
}

fn fixture_window(client: &RustConnection, root: Xid, title: &str) -> Xid {
    let window = client.generate_id().unwrap();
    checked(client.create_window(
        COPY_DEPTH_FROM_PARENT,
        window,
        root,
        20,
        40,
        240,
        120,
        0,
        WindowClass::INPUT_OUTPUT,
        COPY_FROM_PARENT,
        &CreateWindowAux::new(),
    ))
    .unwrap();
    checked(client.change_property8(
        PropMode::REPLACE,
        window,
        AtomEnum::WM_NAME,
        AtomEnum::STRING,
        title.as_bytes(),
    ))
    .unwrap();
    checked(client.map_window(window)).unwrap();
    window
}

fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn eventually<T>(mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(result) = check() {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "The fixture window did not settle."
        );
        thread::sleep(POLL_DELAY);
    }
}
