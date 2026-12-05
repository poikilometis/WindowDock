use super::*;

#[test]
fn rejects_an_oversized_sway_reply_before_allocating() {
    let (client, mut server) = UnixStream::pair().unwrap();
    let send = std::thread::spawn(move || {
        let mut header = [0; 14];
        server.read_exact(&mut header).unwrap();
        assert_eq!(&header[..6], MAGIC);
        assert_eq!(
            u32::from_ne_bytes(header[10..].try_into().unwrap()),
            GET_TREE
        );
        header[6..10].copy_from_slice(&((MAX_REPLY + 1) as u32).to_ne_bytes());
        server.write_all(&header).unwrap();
    });
    let error = Ipc(client).request::<Node>(GET_TREE, b"").err().unwrap();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    send.join().unwrap();
}

#[test]
fn a_sway_command_reports_partial_failure() {
    let (client, mut server) = UnixStream::pair().unwrap();
    let send = std::thread::spawn(move || {
        let mut header = [0; 14];
        server.read_exact(&mut header).unwrap();
        let size = u32::from_ne_bytes(header[6..10].try_into().unwrap());
        let mut command = vec![0; size as usize];
        server.read_exact(&mut command).unwrap();
        assert_eq!(&command, b"[con_id=42] move absolute position 10 px 15 px");
        let body = br#"[{"success":true},{"success":false,"error":"The other request failed"}]"#;
        header[6..10].copy_from_slice(&(body.len() as u32).to_ne_bytes());
        server.write_all(&header).unwrap();
        server.write_all(body).unwrap();
    });
    let error = Ipc(client)
        .command("[con_id=42] move absolute position 10 px 15 px", 2)
        .unwrap_err();
    assert_eq!(error.to_string(), "The other request failed");
    send.join().unwrap();
}

#[test]
fn extracts_native_and_xwayland_windows_without_claiming_tiled_arrangement() {
    let tree: Node = serde_json::from_str(
        r#"{
        "id": 1, "type": "root", "nodes": [{
            "id": 2, "type": "output", "nodes": [{
                "id": 3, "type": "workspace",
                "rect": {"x": -800, "y": 0, "width": 800, "height": 600},
                "nodes": [{
                    "id": 4, "type": "con", "pid": 42, "window": 1024,
                    "name": "XWayland", "visible": true,
                    "rect": {"x": -800, "y": 0, "width": 400, "height": 400}
                }],
                "floating_nodes": [{
                    "id": 5, "type": "con", "pid": 24, "app_id": "test.fixture",
                    "name": "; exit", "visible": true, "focused": true,
                    "rect": {"x": -380, "y": 0, "width": 320, "height": 240}
                }]
            }]
        }]
    }"#,
    )
    .unwrap();
    let mut windows = Vec::new();
    tree.collect(None, false, &mut windows);
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0].identity.xwayland_window, Some(1024));
    assert_eq!(
        windows[0]
            .validate_bounds(windows[0].window.bounds)
            .unwrap_err()
            .kind(),
        io::ErrorKind::Unsupported,
    );
    let floating = &windows[1];
    assert!(floating.focused);
    assert_eq!(floating.window.title, "; exit");
    assert!(floating.validate_bounds(floating.window.bounds).is_ok());
    let outside = Rect {
        x: 10,
        ..floating.window.bounds
    };
    assert_eq!(
        floating.validate_bounds(outside).unwrap_err().kind(),
        io::ErrorKind::InvalidInput,
    );
}

#[test]
#[ignore = "requires a headless Sway instance and an independent Wayland fixture window"]
fn moves_focuses_and_restores_a_real_headless_sway_window() {
    let socket = std::env::var_os("WINDOWDOCK_SWAY_TEST_SOCKET")
        .expect("Set WINDOWDOCK_SWAY_TEST_SOCKET to the isolated headless Sway socket.");
    let mut backend = Sway::connect(socket.as_ref()).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let original = loop {
        if let Some(window) = backend
            .windows()
            .unwrap()
            .into_iter()
            .find(|window| window.title == "WindowDock isolated Sway fixture")
        {
            break window;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "The Sway fixture window did not appear."
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    let origin = backend.current(original.id).unwrap().workspace.bounds;
    let target = Rect {
        x: origin.x + 40,
        y: origin.y + 60,
        width: 320,
        height: 240,
    };
    backend.arrange(original.id, target).unwrap();
    let placed = backend.current(original.id).unwrap().window.bounds;
    assert_eq!((placed.x, placed.y), (target.x, target.y));
    assert_ne!(placed, original.bounds);
    backend.focus(original.id).unwrap();
    assert_eq!(backend.focused().unwrap(), Some(original.id));
    backend.restore(original.id).unwrap();
    assert_eq!(
        backend.current(original.id).unwrap().window.bounds,
        original.bounds
    );
}
