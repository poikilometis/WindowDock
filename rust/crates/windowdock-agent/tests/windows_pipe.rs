#![cfg(windows)]

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread;
use std::time::{Duration, Instant};

use tempfile::tempdir;
use windowdock_agent::{
    AgentSignal, ContextQuery, ContextServer, HookDelivery, Outbox, PipeServer, Provider, Status,
    current_ticks, deliver_hook, profile_pipe_name, send_signal, send_status, session_key,
};

fn raw_status(status: Status) -> AgentSignal {
    AgentSignal {
        handle: 671,
        message: Some("Агент ждёт ответа".to_owned()),
        status,
        ..AgentSignal::default()
    }
}

#[test]
fn rust_pipe_accepts_and_rejects_v1_statuses_after_idle_cancellation() {
    let data = tempdir().unwrap();
    let profile = data.path().join("data");
    let mut server = PipeServer::bind(data.path(), &profile).unwrap();
    assert!(PipeServer::bind(data.path(), &profile).is_err());
    assert!(server.receive(Duration::from_millis(30)).unwrap().is_none());
    let signal = raw_status(Status::Waiting);
    thread::scope(|scope| {
        scope.spawn(|| {
            for accepted in [true, false] {
                let mut request = server.receive(Duration::from_secs(3)).unwrap().unwrap();
                assert_eq!(request.take_signal(), signal);
                request.respond(accepted).unwrap();
            }
        });
        assert_eq!(send_status(data.path(), &profile, &signal), 0);
        assert_eq!(send_status(data.path(), &profile, &signal), 4);
        let invalid = AgentSignal::default();
        assert_eq!(send_status(data.path(), &profile, &invalid), 2);
    });
    drop(server);
    assert!(PipeServer::bind(data.path(), &profile).is_ok());
}

#[test]
fn four_readers_acknowledge_a_burst_of_twenty_clients() {
    let data = tempdir().unwrap();
    let installation = data.path();
    let profile = installation.join("data");
    let servers = PipeServer::bind_parallel(installation, &profile).unwrap();
    assert_eq!(servers.len(), 4);
    assert!(PipeServer::bind_parallel(installation, &profile).is_err());

    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let (ready, observed) = mpsc::channel();
        let releases = servers
            .into_iter()
            .map(|mut server| {
                let ready = ready.clone();
                let stop = &stop;
                let (release, wait) = mpsc::sync_channel(1);
                scope.spawn(move || {
                    let request = server.receive(Duration::from_secs(2)).unwrap().unwrap();
                    ready.send(request.signal().handle).unwrap();
                    wait.recv_timeout(Duration::from_secs(2)).unwrap();
                    request.respond(true).unwrap();
                    while !stop.load(Ordering::Acquire) {
                        if let Some(request) = server.receive(Duration::from_millis(100)).unwrap() {
                            request.respond(true).unwrap();
                        }
                    }
                });
                release
            })
            .collect::<Vec<_>>();
        let clients = (0..20)
            .map(|index| {
                let profile = &profile;
                scope.spawn(move || {
                    let signal = AgentSignal {
                        handle: 671 + index,
                        ..raw_status(Status::Waiting)
                    };
                    send_status(installation, profile, &signal)
                })
            })
            .collect::<Vec<_>>();

        let simultaneous = (0..4)
            .map(|_| observed.recv_timeout(Duration::from_secs(1)))
            .collect::<Result<std::collections::HashSet<_>, _>>();
        for release in releases {
            let _ = release.send(());
        }
        let outcomes = clients
            .into_iter()
            .map(|client| client.join().ok())
            .collect::<Vec<_>>();
        stop.store(true, Ordering::Release);

        assert_eq!(simultaneous.unwrap().len(), 4);
        assert_eq!(outcomes, vec![Some(0); 20]);
    });
    assert!(PipeServer::bind(installation, &profile).is_ok());
}

#[test]
fn offline_hook_stays_in_its_profile_and_correct_profile_can_still_send() {
    let data = tempdir().unwrap();
    let active = data.path().join("active");
    let offline = data.path().join("offline");
    let mut server = PipeServer::bind(data.path(), &active).unwrap();
    let id = "12345678-9abc-4def-9123-456789abcdef";
    let status = AgentSignal {
        provider: Some(Provider::Codex),
        session_key: Some(session_key(Provider::Codex, id)),
        conversation_id: Some(id.to_owned()),
        event_utc_ticks: current_ticks(),
        ..raw_status(Status::Waiting)
    };
    let before = Instant::now();
    assert_eq!(
        deliver_hook(data.path(), &offline, &status).unwrap(),
        HookDelivery::Queued
    );
    assert!(before.elapsed() < Duration::from_secs(4));
    assert!(server.receive(Duration::from_millis(30)).unwrap().is_none());
    assert!(
        Outbox::open(&active)
            .unwrap()
            .read(current_ticks())
            .unwrap()
            .is_empty()
    );
    let queued = Outbox::open(&offline)
        .unwrap()
        .read(current_ticks())
        .unwrap();
    assert_eq!(queued.len(), 1);
    assert!(queued[0].signal.conversation_id.is_none());
    thread::scope(|scope| {
        scope.spawn(|| {
            let request = server.receive(Duration::from_secs(3)).unwrap().unwrap();
            assert_eq!(request.signal(), &status);
            request.respond(true).unwrap();
        });
        assert_eq!(
            deliver_hook(data.path(), &active, &status).unwrap(),
            HookDelivery::Delivered
        );
    });
}

#[test]
fn acknowledgement_has_a_deadline_and_abandoning_a_request_closes_the_connection() {
    let data = tempdir().unwrap();
    let profile = data.path().join("data");
    let mut server = PipeServer::bind(data.path(), &profile).unwrap();
    let signal = raw_status(Status::Probe);
    thread::scope(|scope| {
        scope.spawn(|| {
            let request = server.receive(Duration::from_secs(3)).unwrap().unwrap();
            drop(request);
            let request = server.receive(Duration::from_secs(3)).unwrap().unwrap();
            thread::sleep(Duration::from_millis(1500));
            assert_eq!(
                request.respond(true).unwrap_err().kind(),
                io::ErrorKind::TimedOut
            );
        });
        assert_eq!(send_status(data.path(), &profile, &signal), 3);
        let before = Instant::now();
        assert_eq!(send_status(data.path(), &profile, &signal), 3);
        assert!(before.elapsed() < Duration::from_secs(4));
    });
}

#[test]
#[ignore = "requires an extracted .NET WindowDock.exe in WINDOWDOCK_TEST_LEGACY_EXE"]
fn published_dotnet_client_can_send_to_rust_listener() {
    let executable = PathBuf::from(std::env::var_os("WINDOWDOCK_TEST_LEGACY_EXE").unwrap());
    let executable = std::path::absolute(executable).unwrap();
    let installation = executable.parent().unwrap();
    let data = tempdir().unwrap();
    let mut server = PipeServer::bind(installation, data.path()).unwrap();
    let child = quiet(&executable)
        .args([
            "--agent-status",
            "waiting",
            "--hwnd",
            "671",
            "--message",
            "Агент ждёт ответа",
        ])
        .env("WINDOWDOCK_DATA_DIR", data.path())
        .spawn()
        .unwrap();
    let received = server.receive(Duration::from_secs(5));
    match received {
        Ok(Some(request)) => {
            assert_eq!(request.signal(), &raw_status(Status::Waiting));
            request.respond(true).unwrap();
        }
        other => {
            let output = wait(child);
            panic!(
                "No legacy message. Result: {:?}. Child: {:?}",
                other.err(),
                output
            );
        }
    }
    let output = wait(child);
    assert!(output.status.success(), "{output:?}");
}

#[test]
#[ignore = "requires an extracted .NET WindowDock.exe in WINDOWDOCK_TEST_LEGACY_EXE"]
fn published_dotnet_mcp_client_reads_the_rust_context_pipe() {
    let executable = PathBuf::from(std::env::var_os("WINDOWDOCK_TEST_LEGACY_EXE").unwrap());
    let executable = std::path::absolute(executable).unwrap();
    let data = tempdir().unwrap();
    let mut server = ContextServer::bind(executable.parent().unwrap(), data.path()).unwrap();
    let mut child = quiet(&executable)
        .args(["--mcp", "--data-dir"])
        .arg(data.path())
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        child.stdin.take().unwrap(),
        r#"{{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{{"name":"list_workspaces"}}}}"#
    )
    .unwrap();
    let snapshot = r#"[{"name":"Русский · 窗口","selected":true}]"#;
    server
        .serve_once(Duration::from_secs(5), |query| {
            assert_eq!(query, ContextQuery::Workspaces);
            Some(snapshot.as_bytes())
        })
        .unwrap();
    let output = wait(child);
    assert!(output.status.success(), "{output:?}");
    let response: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(response["result"]["isError"], false);
    assert_eq!(response["result"]["content"][0]["text"], snapshot);
}

#[test]
#[ignore = "requires PowerShell 7 and its .NET System.IO.Pipes runtime"]
fn rust_client_can_send_to_dotnet_current_user_only_listener() {
    let data = tempdir().unwrap();
    let pipe = profile_pipe_name(data.path(), data.path()).unwrap();
    let script = r#"
$ErrorActionPreference = 'Stop'
$options = [IO.Pipes.PipeOptions]::Asynchronous -bor [IO.Pipes.PipeOptions]::CurrentUserOnly
$pipe = [IO.Pipes.NamedPipeServerStream]::new($env:WINDOWDOCK_TEST_PIPE, [IO.Pipes.PipeDirection]::InOut, 4, [IO.Pipes.PipeTransmissionMode]::Byte, $options)
$timeout = [Threading.CancellationTokenSource]::new(5000)
try {
    $pipe.WaitForConnectionAsync($timeout.Token).GetAwaiter().GetResult()
    $header = [byte[]]::new(4)
    $pipe.ReadExactly($header, 0, $header.Length)
    $size = [BitConverter]::ToInt32($header, 0)
    if ($size -le 0 -or $size -gt 16384) { throw 'Unexpected frame length' }
    $payload = [byte[]]::new($size)
    $pipe.ReadExactly($payload, 0, $payload.Length)
    $event = [Text.Encoding]::UTF8.GetString($payload) | ConvertFrom-Json
    if ($event.Handle -ne 671 -or $event.Status -cne 'waiting') { throw 'Unexpected status' }
    $pipe.WriteByte(1)
} finally {
    $timeout.Dispose()
    $pipe.Dispose()
}
"#;
    let child = quiet(Path::new("pwsh.exe"))
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            script,
        ])
        .env("WINDOWDOCK_TEST_PIPE", pipe)
        .spawn()
        .unwrap();
    let result = send_signal(data.path(), data.path(), &raw_status(Status::Waiting));
    let output = wait(child);
    assert!(output.status.success(), "{output:?}");
    assert!(result.unwrap());
}

fn quiet(executable: &Path) -> Command {
    use std::os::windows::process::CommandExt as _;
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    let mut command = Command::new(executable);
    command
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn wait(mut child: Child) -> Output {
    let end = Instant::now() + Duration::from_secs(7);
    loop {
        if child.try_wait().unwrap().is_some() {
            return child.wait_with_output().unwrap();
        }
        if Instant::now() >= end {
            child.kill().unwrap();
            let output = child.wait_with_output().unwrap();
            panic!("Named-pipe test process exceeded its deadline. {output:?}");
        }
        thread::sleep(Duration::from_millis(10));
    }
}
