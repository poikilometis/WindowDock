use std::{
    env,
    ffi::OsString,
    io::{self, Read},
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

use windowdock_agent::{
    AGENT_ID_VARIABLE, HookContext, HookInvocation, MAX_HOOK_BYTES, PROFILE_VARIABLE,
    current_ticks, deliver_hook, parse_hook_payload, parse_status_args,
};
use windowdock_profile::ProfileStore;

#[path = "agent_cli/hook_test.rs"]
mod hook_test;

pub(crate) use hook_test::test_hook;

pub(crate) fn install_dir(executable: &Path) -> io::Result<&Path> {
    executable
        .parent()
        .ok_or_else(|| io::Error::other("WindowDock executable path has no install directory"))
}

pub(crate) fn profile_store(explicit: Option<PathBuf>) -> io::Result<ProfileStore> {
    let path = explicit.or_else(|| {
        env::var_os(PROFILE_VARIABLE)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    });
    let path = match path {
        Some(path) => path,
        None => default_profile_path()?,
    };
    Ok(ProfileStore::new(std::path::absolute(path)?))
}

fn default_profile_path() -> io::Result<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(path) = env::var_os("XDG_DATA_HOME").map(PathBuf::from)
        && path.is_absolute()
    {
        return Ok(path.join("windowdock"));
    }

    let home = env::home_dir()
        .filter(|path| path.is_absolute())
        .ok_or_else(|| io::Error::other("The user profile directory is unavailable."))?;
    #[cfg(target_os = "linux")]
    let data = home.join(".local/share/windowdock");
    #[cfg(target_os = "macos")]
    let data = home.join("Library/Application Support/WindowDock");
    Ok(data)
}

fn unicode_args(args: &[OsString]) -> Option<Vec<&str>> {
    args.iter().map(|arg| arg.to_str()).collect()
}

pub(crate) fn send_status(args: &[OsString]) -> u8 {
    let Some(signal) = unicode_args(args).and_then(|args| {
        parse_status_args(&args, env::var(AGENT_ID_VARIABLE).ok(), current_ticks())
    }) else {
        return 2;
    };

    match (env::current_exe(), profile_store(None)) {
        (Ok(executable), Ok(profile)) => install_dir(&executable).map_or(3, |install| {
            windowdock_agent::send_status(install, profile.path(), &signal) as u8
        }),
        _ => 3,
    }
}

pub(crate) fn run_hook(args: &[OsString]) {
    let Some(invocation) =
        unicode_args(args).and_then(|args| HookInvocation::parse(&args, current_ticks()))
    else {
        return;
    };
    let Some(bytes) = read_hook_input() else {
        return;
    };
    let context = HookContext {
        agent_id: env::var(AGENT_ID_VARIABLE).ok(),
        process_chain: windowdock_agent::parent_chain(std::process::id()),
        event_utc_ticks: invocation.event_utc_ticks,
        ..HookContext::default()
    };
    if let Some(signal) = parse_hook_payload(
        invocation.provider,
        invocation.fallback_event.as_deref(),
        &bytes,
        context,
    ) && let (Ok(executable), Ok(profile)) = (env::current_exe(), profile_store(None))
        && let Ok(install) = install_dir(&executable)
    {
        if signal.test_id.is_some() {
            let _ = windowdock_agent::send_signal(install, profile.path(), &signal);
        } else {
            let _ = deliver_hook(install, profile.path(), &signal);
        }
    }
}

fn read_hook_input() -> Option<Vec<u8>> {
    let (send, receive) = mpsc::sync_channel(1);
    thread::Builder::new()
        .name("windowdock-hook-input".to_owned())
        .spawn(move || {
            let mut bytes = Vec::new();
            let result = io::stdin()
                .lock()
                .take((MAX_HOOK_BYTES + 1) as u64)
                .read_to_end(&mut bytes);
            let _ = send.send(
                result
                    .ok()
                    .filter(|&size| size <= MAX_HOOK_BYTES)
                    .map(|_| bytes),
            );
        })
        .ok()?;
    receive
        .recv_timeout(Duration::from_millis(1200))
        .ok()
        .flatten()
}
