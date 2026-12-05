use std::{
    collections::{HashMap, HashSet},
    env,
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    mem::size_of,
    path::PathBuf,
    sync::mpsc,
    thread,
    time::Duration,
};

use windowdock_agent::{
    AGENT_ID_VARIABLE, HookContext, HookInvocation, HookProcess, MAX_HOOK_BYTES, PROFILE_VARIABLE,
    current_ticks, deliver_hook, parse_hook_payload, parse_status_args,
};
use windowdock_profile::ProfileStore;
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE},
    System::{
        Console::{AttachConsole, FreeConsole, GetConsoleWindow, SetConsoleCtrlHandler},
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
            TH32CS_SNAPPROCESS,
        },
        Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
    },
};

pub(crate) fn profile_store(explicit: Option<PathBuf>) -> io::Result<ProfileStore> {
    let path = explicit.or_else(|| {
        env::var_os(PROFILE_VARIABLE)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    });
    if let Some(path) = path {
        return Ok(ProfileStore::new(path));
    }
    if windowdock_updates::is_portable(&env::current_exe()?) {
        return Ok(ProfileStore::new(install_dir()?.join("data")));
    }
    ProfileStore::preview_default()
}

pub(crate) fn install_dir() -> io::Result<PathBuf> {
    env::current_exe()?
        .parent()
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| io::Error::other("WindowDock executable path has no install directory"))
}

pub(crate) fn ensure_hook_manifest() -> io::Result<()> {
    let path = install_dir()?.join(windowdock_agent::HOOK_MANIFEST);
    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut file) => {
            let outcome = file
                .write_all(include_bytes!("../../../../WindowDock.integration.json"))
                .and_then(|()| file.sync_all());
            if outcome.is_err() {
                drop(file);
                let _ = fs::remove_file(&path);
            }
            outcome
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let mut payload = Vec::new();
            fs::File::open(&path)?
                .take(4097)
                .read_to_end(&mut payload)?;
            let value: serde_json::Value =
                serde_json::from_slice(&payload).map_err(io::Error::other)?;
            if payload.len() <= 4096
                && value["product"].as_str() == Some("WindowDock")
                && value["hookProtocol"].as_u64()
                    == Some(u64::from(windowdock_agent::HOOK_PROTOCOL))
            {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "The installed hook manifest uses a different protocol.",
                ))
            }
        }
        Err(error) => Err(error),
    }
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
    match (install_dir(), profile_store(None)) {
        (Ok(install), Ok(profile)) => {
            windowdock_agent::send_status(&install, profile.path(), &signal) as u8
        }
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
    let process_chain = parent_chain();
    let console_handle = console_for(&process_chain);
    let context = HookContext {
        agent_id: env::var(AGENT_ID_VARIABLE).ok(),
        process_chain,
        console_handle,
        event_utc_ticks: invocation.event_utc_ticks,
    };
    if let Some(signal) = parse_hook_payload(
        invocation.provider,
        invocation.fallback_event.as_deref(),
        &bytes,
        context,
    ) && let (Ok(install), Ok(profile)) = (install_dir(), profile_store(None))
    {
        if signal.test_id.is_some() {
            let _ = windowdock_agent::send_signal(&install, profile.path(), &signal);
        } else {
            let _ = deliver_hook(&install, profile.path(), &signal);
        }
    }
}

// Provider subprocesses may leave stdin open. This worker exists only in the short-lived hook CLI.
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

struct KernelHandle(HANDLE);

impl Drop for KernelHandle {
    fn drop(&mut self) {
        // SAFETY: Each successful Win32 open returned a new handle owned by this wrapper.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

pub(crate) fn parent_chain() -> Vec<HookProcess> {
    ProcessTree::snapshot().parents_of(std::process::id())
}

pub(crate) struct ProcessTree(HashMap<u32, u32>);

impl ProcessTree {
    pub(crate) fn snapshot() -> Self {
        let mut parents = HashMap::new();
        // SAFETY: A process-only snapshot requires no caller-supplied output pointers.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Self(parents);
        }
        let snapshot = KernelHandle(snapshot);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..PROCESSENTRY32W::default()
        };
        // SAFETY: The initialized entry has the required size, and the snapshot remains alive.
        unsafe {
            if Process32FirstW(snapshot.0, &mut entry) != 0 {
                loop {
                    parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
                    if Process32NextW(snapshot.0, &mut entry) == 0 {
                        break;
                    }
                }
            }
        }
        Self(parents)
    }

    pub(crate) fn parents_of(&self, pid: u32) -> Vec<HookProcess> {
        let mut chain = Vec::new();
        let mut child = pid;
        let mut child_start = process_start(child);
        let mut seen: HashSet<_> = [child].into_iter().collect();
        while chain.len() < 24 {
            let Some(&pid) = self.0.get(&child).filter(|&&id| id > 0) else {
                break;
            };
            let Ok(id) = i32::try_from(pid) else {
                break;
            };
            if !seen.insert(pid) {
                break;
            }
            let start = process_start(pid);
            if start != 0 && child_start != 0 && start > child_start {
                break;
            }
            chain.push(HookProcess {
                id,
                start_ticks: start,
            });
            child = pid;
            child_start = start;
        }
        chain
    }
}

fn process_start(pid: u32) -> i64 {
    // SAFETY: Query-only access to the named process; the non-null handle is closed by KernelHandle.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return 0;
    }
    let process = KernelHandle(process);
    let [mut start, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: Four initialized output FILETIMEs remain writable for the duration of the call.
    if unsafe { GetProcessTimes(process.0, &mut start, &mut exit, &mut kernel, &mut user) } == 0 {
        return 0;
    }
    let file_time = (i64::from(start.dwHighDateTime) << 32) | i64::from(start.dwLowDateTime);
    file_time.saturating_add(504_911_232_000_000_000)
}

fn console_for(chain: &[HookProcess]) -> i64 {
    // SAFETY: This CLI process only reads console identity. Each temporary association
    // is undone before returning, without changing the console's input or output modes.
    unsafe {
        let active = GetConsoleWindow();
        if !active.is_null() {
            return active as i64;
        }
        for parent in chain.iter().take(8).filter(|parent| parent.start_ticks > 0) {
            let pid = parent.id as u32;
            if process_start(pid) != parent.start_ticks || AttachConsole(pid) == 0 {
                continue;
            }
            SetConsoleCtrlHandler(None, 1);
            let console = GetConsoleWindow();
            FreeConsole();
            if !console.is_null() {
                return console as i64;
            }
        }
    }
    0
}
mod hook_test;

pub(crate) use hook_test::test_hook;
