use super::*;

const TEST_TITLE: &str = "WindowDock isolated X11 fixture";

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
