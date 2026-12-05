use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use crate::HookProcess;

const MAX_ANCESTORS: usize = 24;

#[derive(Clone, Copy)]
struct Process {
    parent: u32,
    birth_order: u64,
    start_ticks: i64,
}

/// A point-in-time view of visible processes owned by this user.
#[derive(Default)]
pub struct ProcessTree(HashMap<u32, Process>);

impl ProcessTree {
    pub fn snapshot() -> Self {
        Self(
            os::process_ids()
                .into_iter()
                .filter_map(|pid| Some((pid, os::query(pid)?)))
                .collect(),
        )
    }

    pub fn identity(&self, pid: u32) -> Option<HookProcess> {
        identity(pid, self.0.get(&pid)?.start_ticks)
    }

    pub fn parents_of(&self, pid: u32) -> Vec<HookProcess> {
        parents_with(pid, |pid| self.0.get(&pid).copied())
    }
}

pub fn process_identity(pid: u32) -> Option<HookProcess> {
    identity(pid, os::query(pid)?.start_ticks)
}

/// Looks up only the live ancestors of one process, for short-lived hook invocations.
pub fn parent_chain(pid: u32) -> Vec<HookProcess> {
    parents_with(pid, os::query)
}

pub fn process_executable(pid: u32) -> Option<PathBuf> {
    stable_path(pid, os::executable)
}

pub fn process_directory(pid: u32) -> Option<PathBuf> {
    stable_path(pid, os::directory)
}

fn stable_path(pid: u32, read: impl FnOnce(u32) -> Option<PathBuf>) -> Option<PathBuf> {
    let before = process_identity(pid)?;
    let path = read(pid)?;
    (process_identity(pid) == Some(before)).then_some(path)
}

fn identity(pid: u32, start_ticks: i64) -> Option<HookProcess> {
    let id = i32::try_from(pid).ok()?;
    (id > 0 && start_ticks > 0).then_some(HookProcess { id, start_ticks })
}

fn parents_with(pid: u32, lookup: impl Fn(u32) -> Option<Process>) -> Vec<HookProcess> {
    let Some(mut child) = lookup(pid) else {
        return Vec::new();
    };
    let mut seen: HashSet<_> = [pid].into_iter().collect();
    let mut ancestors = Vec::new();
    for _ in 0..MAX_ANCESTORS {
        let parent = child.parent;
        if parent == 0 || !seen.insert(parent) {
            break;
        }
        let Some(record) = lookup(parent) else {
            break;
        };
        // A later process can have the same PID as the original parent.
        if record.birth_order > child.birth_order {
            break;
        }
        let Some(process) = identity(parent, record.start_ticks) else {
            break;
        };
        ancestors.push(process);
        child = record;
    }
    ancestors
}

#[cfg(target_os = "linux")]
mod os {
    use std::{fs, os::unix::fs::MetadataExt as _, path::PathBuf, sync::OnceLock};

    use super::Process;

    static BOOT: OnceLock<Option<u64>> = OnceLock::new();

    fn boot() -> Option<u64> {
        let value = fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
        let (left, right) = uuid::Uuid::parse_str(value.trim()).ok()?.as_u64_pair();
        Some(left ^ right)
    }

    fn start_token(boot: u64, birth: u64) -> i64 {
        // The legacy wire field requires a positive value below UTC ticks. Combining the
        // boot ID and monotonic start tick keeps identities stable across wall-clock changes.
        ((boot.wrapping_add(birth) & ((1 << 59) - 1)) + 1) as i64
    }

    pub(super) fn query(pid: u32) -> Option<Process> {
        let dir = format!("/proc/{pid}");
        if pid == 0 || fs::metadata(&dir).ok()?.uid() != rustix::process::geteuid().as_raw() {
            return None;
        }
        let record = fs::read(format!("{dir}/stat")).ok()?;
        let (parent, birth) = parse_stat(&record)?;
        Some(Process {
            parent,
            birth_order: birth,
            start_ticks: start_token((*BOOT.get_or_init(boot))?, birth),
        })
    }

    fn parse_stat(record: &[u8]) -> Option<(u32, u64)> {
        // The command name can contain spaces, closing parentheses and non-UTF-8
        // bytes. All fields after the final parenthesis are ASCII.
        let end = record.iter().rposition(|&byte| byte == b')')?;
        let tail = std::str::from_utf8(record.get(end + 1..)?).ok()?;
        let mut fields = tail.split_ascii_whitespace();
        if matches!(fields.next()?, "Z" | "X" | "x") {
            return None;
        }
        let parent = fields.next()?.parse().ok()?;
        let birth = fields.nth(17)?.parse().ok()?;
        Some((parent, birth))
    }

    #[test]
    fn stat_accepts_arbitrary_command_bytes_and_ignores_zombies() {
        let stat =
            b"11 (a \xFF ) command)) S 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 1234 20";
        assert_eq!(parse_stat(stat), Some((2, 1234)));
        let zombie = b"11 (command) Z 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 1234";
        assert_eq!(parse_stat(zombie), None);
    }

    #[test]
    fn birth_token_distinguishes_process_starts_and_boots() {
        assert_ne!(start_token(100, 14), start_token(100, 15));
        assert_ne!(start_token(100, 14), start_token(500, 14));
        assert!((1..=crate::current_ticks()).contains(&start_token(u64::MAX, 0)));
    }

    pub(super) fn process_ids() -> Vec<u32> {
        fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
            .collect()
    }

    pub(super) fn executable(pid: u32) -> Option<PathBuf> {
        fs::read_link(format!("/proc/{pid}/exe")).ok()
    }

    pub(super) fn directory(pid: u32) -> Option<PathBuf> {
        fs::read_link(format!("/proc/{pid}/cwd")).ok()
    }
}

#[cfg(target_os = "macos")]
mod os {
    use std::{ffi::OsString, mem::MaybeUninit, os::unix::ffi::OsStringExt as _, path::PathBuf};

    use super::Process;

    const UNIX_EPOCH_TICKS: u64 = 621_355_968_000_000_000;

    pub(super) fn query(pid: u32) -> Option<Process> {
        let mut record = MaybeUninit::<libc::proc_bsdinfo>::uninit();
        let length = size_of::<libc::proc_bsdinfo>() as i32;
        // SAFETY: libproc receives writable storage of the size and ABI indicated by the flavor.
        let written = unsafe {
            libc::proc_pidinfo(
                i32::try_from(pid).ok()?,
                libc::PROC_PIDTBSDINFO,
                0,
                record.as_mut_ptr().cast(),
                length,
            )
        };
        if written != length {
            return None;
        }
        // SAFETY: libproc reported writing the complete proc_bsdinfo.
        let record = unsafe { record.assume_init() };
        if record.pbi_pid != pid
            || record.pbi_uid != rustix::process::geteuid().as_raw()
            || record.pbi_status == libc::SZOMB
        {
            return None;
        }
        let birth = record
            .pbi_start_tvsec
            .checked_mul(10_000_000)?
            .checked_add(record.pbi_start_tvusec.checked_mul(10)?)?;
        Some(Process {
            parent: record.pbi_ppid,
            birth_order: birth,
            start_ticks: i64::try_from(UNIX_EPOCH_TICKS.checked_add(birth)?).ok()?,
        })
    }

    pub(super) fn process_ids() -> Vec<u32> {
        // SAFETY: libproc documents a null, zero-capacity query for the required count.
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        if count <= 0 {
            return Vec::new();
        }
        let mut ids = vec![0i32; (count as usize + 64).min(1 << 20)];
        // SAFETY: the initialized vector can hold the supplied number of bytes.
        let written = unsafe {
            libc::proc_listallpids(ids.as_mut_ptr().cast(), size_of_val(ids.as_slice()) as i32)
        };
        ids.truncate(written.max(0) as usize);
        ids.into_iter()
            .filter_map(|pid| u32::try_from(pid).ok().filter(|&pid| pid != 0))
            .collect()
    }

    pub(super) fn executable(pid: u32) -> Option<PathBuf> {
        let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: the allocated buffer is writable for exactly the length passed to libproc.
        let length = unsafe {
            libc::proc_pidpath(
                i32::try_from(pid).ok()?,
                path.as_mut_ptr().cast(),
                path.len() as u32,
            )
        };
        (length > 0).then_some(())?;
        path_from_bytes(path)
    }

    pub(super) fn directory(pid: u32) -> Option<PathBuf> {
        let mut record = MaybeUninit::<libc::proc_vnodepathinfo>::uninit();
        let length = size_of::<libc::proc_vnodepathinfo>() as i32;
        // SAFETY: libproc receives a PID and the writable buffer required by the chosen flavor.
        let written = unsafe {
            libc::proc_pidinfo(
                i32::try_from(pid).ok()?,
                libc::PROC_PIDVNODEPATHINFO,
                0,
                record.as_mut_ptr().cast(),
                length,
            )
        };
        if written != length {
            return None;
        }
        // SAFETY: libproc reported writing the entire proc_vnodepathinfo record.
        let record = unsafe { record.assume_init() };
        path_from_bytes(
            record
                .pvi_cdir
                .vip_path
                .into_iter()
                .flatten()
                .map(|byte| byte as u8),
        )
    }

    fn path_from_bytes(bytes: impl IntoIterator<Item = u8>) -> Option<PathBuf> {
        let path: PathBuf =
            OsString::from_vec(bytes.into_iter().take_while(|&byte| byte != 0).collect()).into();
        path.is_absolute().then_some(path)
    }
}
