use std::{
    ffi::{OsStr, OsString},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use serde_json::json;
#[cfg(windows)]
use std::os::windows::{ffi::OsStringExt as _, process::CommandExt as _};
use windowdock_agent::{
    AgentSignal, PROFILE_VARIABLE, Provider, Status, TestStep, current_ticks, send_signal,
};
use windowdock_hook_setup::HookSetup;
#[cfg(windows)]
use windows_sys::Win32::System::{
    SystemInformation::GetSystemDirectoryW, Threading::CREATE_NO_WINDOW,
};

use super::{install_dir, profile_store};

pub(crate) fn test_hook(args: &[OsString]) -> u8 {
    let [provider, directory, id, flag, profile] = args else {
        return 2;
    };
    let Some(provider) = provider.to_str().and_then(Provider::parse) else {
        return 2;
    };
    let Some(directory) = directory.to_str() else {
        return 2;
    };
    let Some(id) = id.to_str().filter(|id| {
        id.len() == 32
            && id
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
            && id.bytes().any(|byte| byte != b'0')
    }) else {
        return 2;
    };
    if flag != OsStr::new("--data-dir")
        || !Path::new(profile).is_absolute()
        || !Path::new(directory).is_absolute()
    {
        return 2;
    }

    #[cfg(windows)]
    let locale = crate::desktop::launch_locale(None);
    #[cfg(not(windows))]
    let locale = crate::portable_desktop::os_locale();
    #[cfg(windows)]
    let install = install_dir();
    #[cfg(not(windows))]
    let install =
        std::env::current_exe().and_then(|executable| install_dir(&executable).map(Path::to_owned));
    let (Ok(install), Ok(profile)) = (install, profile_store(Some(PathBuf::from(profile)))) else {
        return 3;
    };
    let stage = |step| {
        send_signal(
            &install,
            profile.path(),
            &AgentSignal {
                status: Status::Probe,
                provider: Some(provider),
                directory: Some(directory.to_owned()),
                test_id: Some(id.to_owned()),
                test_step: Some(step),
                event_utc_ticks: current_ticks(),
                ..AgentSignal::default()
            },
        )
        .unwrap_or(false)
    };
    let print = |key| {
        let _ = writeln!(io::stdout(), "{}", locale.get(key));
    };
    if !stage(TestStep::Started) {
        print("HookTest.CannotConnect");
        return 3;
    }

    let attempt = || -> io::Result<()> {
        let setup = HookSetup::new(
            Path::new(directory),
            &std::env::current_exe()?,
            profile.path(),
        )
        .map_err(io::Error::other)?;
        let encoded = setup
            .verification_command(provider)
            .map_err(io::Error::other)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Missing configured hook"))?;
        let payload = serde_json::to_vec(&json!({
            "hook_event_name": provider.events()[0],
            "session_id": format!("windowdock-test-{id}"),
            "cwd": directory,
            "windowdock_test_id": id,
        }))?;
        run_adapter(&encoded, profile.path(), payload)
    };
    if attempt().is_err() {
        stage(TestStep::Failed);
        print("HookTest.ExecutionFailed");
        return 4;
    }
    let received = stage(TestStep::Finished);
    if cfg!(windows) {
        print("HookTest.ReadResult");
    } else if received {
        print("HookTest.Received");
    } else {
        print("HookTest.CallbackMissing");
        return 4;
    }
    0
}

fn run_adapter(encoded: &str, profile: &Path, payload: Vec<u8>) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(7);
    let mut child = adapter_command(encoded)?
        .env(PROFILE_VARIABLE, profile)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let result = (|| {
        let mut input = child.stdin.take().ok_or_else(process_stream_error)?;
        let output = child.stdout.take().ok_or_else(process_stream_error)?;
        let (wrote, written) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("windowdock-hook-test-input".into())
            .spawn(move || {
                let result = input.write_all(&payload);
                drop(input);
                let _ = wrote.send(result);
            })?;
        let (read, received) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("windowdock-hook-test-output".into())
            .spawn(move || {
                let mut bytes = Vec::new();
                let result = output.take(4097).read_to_end(&mut bytes).map(|_| bytes);
                let _ = read.send(result);
            })?;
        let exit = loop {
            if let Some(exit) = child.try_wait()? {
                break exit;
            }
            if Instant::now() >= deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Hook test adapter timed out",
                ));
            }
            thread::sleep(Duration::from_millis(15));
        };
        let wait = || deadline.saturating_duration_since(Instant::now());
        written.recv_timeout(wait()).map_err(io::Error::other)??;
        let bytes = received.recv_timeout(wait()).map_err(io::Error::other)??;
        if exit.success() && std::str::from_utf8(&bytes).is_ok_and(|text| text.trim() == "{}") {
            return Ok(());
        }
        Err(io::Error::other(
            "Hook test adapter did not complete successfully",
        ))
    })();
    if result.is_err() && child.try_wait()?.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn process_stream_error() -> io::Error {
    io::Error::other("Could not open the hook test adapter streams")
}

#[cfg(windows)]
fn adapter_command(encoded: &str) -> io::Result<Command> {
    let mut command = Command::new(system_powershell()?);
    command
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            encoded,
        ])
        .creation_flags(CREATE_NO_WINDOW);
    Ok(command)
}

#[cfg(not(windows))]
fn adapter_command(configured: &str) -> io::Result<Command> {
    // The setup library has matched the installed callback against our exact generated command.
    let mut command = Command::new("/bin/sh");
    command.args(["-c", configured]);
    Ok(command)
}

#[cfg(windows)]
fn system_powershell() -> io::Result<PathBuf> {
    let mut buffer = vec![0_u16; 32_768];
    // SAFETY: the owned UTF-16 buffer is writable for exactly the supplied size.
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    if length == 0 || length >= buffer.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(OsString::from_wide(&buffer[..length]))
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe"))
}
