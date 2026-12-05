use std::{
    env, fs, io,
    os::windows::fs::MetadataExt as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, SystemTime},
};

use windowdock_profile::new_id;
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;

use crate::{
    WorktreeChange,
    git::{find_program, working_path},
    worktree_baseline, worktree_diff,
};

const PREFIX: &str = "WindowDock-task-review-";
const REPARSE: u32 = 0x400;

pub fn open_diff_in_editor(
    directory: &Path,
    change: &WorktreeChange,
    baseline: Option<&str>,
) -> io::Result<()> {
    let working = working_path(directory, &change.path)?;
    if change.untracked && !working.exists() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "The selected file is no longer available.",
        ));
    }

    let temp = env::temp_dir();
    remove_old_comparisons(&temp);
    let comparison = temp.join(format!("{PREFIX}{}", new_id()));
    fs::create_dir(&comparison)?;
    let result = open_comparison(&comparison, directory, &working, change, baseline);
    if result.is_err() {
        remove_comparison(&comparison);
    }
    result
}

fn open_comparison(
    comparison: &Path,
    directory: &Path,
    working: &Path,
    change: &WorktreeChange,
    reference: Option<&str>,
) -> io::Result<()> {
    if let Some(editor) = find_code()
        && (change.deleted || is_safe_file(working))
        && let Ok(Some(previous)) = worktree_baseline(directory, change, reference)
    {
        let extension = working
            .extension()
            .and_then(|value| value.to_str())
            .filter(|value| {
                value.len() <= 19 && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
            .map(|value| format!(".{value}"))
            .unwrap_or_default();
        let before = comparison.join(format!("before{extension}"));
        fs::write(&before, previous)?;
        let empty = comparison.join(format!("after{extension}"));
        let after = if change.deleted || !working.is_file() {
            fs::write(&empty, [])?;
            &empty
        } else {
            working
        };
        if is_safe_file(after) && launch(&editor, &[Path::new("--diff"), &before, after]).is_ok() {
            return Ok(());
        }
    }

    let preview = worktree_diff(directory, change, reference, true)?;
    let patch = comparison.join("review.patch");
    fs::write(&patch, preview.text)?;
    let notepad = system_directory()?.join("notepad.exe");
    launch(&notepad, &[&patch])
}

fn launch(executable: &Path, args: &[&Path]) -> io::Result<()> {
    let mut command = Command::new(executable);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for key in [
        "WINDOWDOCK_LINEAR_API_KEY",
        "WINDOWDOCK_GITHUB_AGENT_TOKEN",
        "ANTHROPIC_API_KEY",
        "GH_TOKEN",
        "GITHUB_TOKEN",
    ] {
        command.env_remove(key);
    }
    command.spawn().map(drop)
}

fn find_code() -> Option<PathBuf> {
    if let Some(executable) = find_program("Code") {
        return Some(executable);
    }
    if let Some(path) = env::var_os("PATH")
        && let Some(editor) = env::split_paths(&path)
            .filter(|path| path.is_absolute())
            .filter(|path| path.join("code.cmd").is_file())
            .filter_map(|path| path.parent().map(|directory| directory.join("Code.exe")))
            .find(|path| path.is_file())
    {
        return Some(editor);
    }
    let appdata = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|path| path.join("Programs"));
    let system = env::var_os("ProgramFiles").map(PathBuf::from);
    let x86 = env::var_os("ProgramFiles(x86)").map(PathBuf::from);
    [appdata, system, x86]
        .into_iter()
        .flatten()
        .filter(|path| path.is_absolute())
        .map(|path| path.join("Microsoft VS Code").join("Code.exe"))
        .find(|path| path.is_file())
}

fn system_directory() -> io::Result<PathBuf> {
    let mut buffer = vec![0_u16; 32_768];
    // SAFETY: the OS writes at most the length of this owned UTF-16 buffer.
    let length = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
    if length == 0 || length >= buffer.len() {
        return Err(io::Error::last_os_error());
    }
    use std::os::windows::ffi::OsStringExt as _;
    Ok(PathBuf::from(std::ffi::OsString::from_wide(
        &buffer[..length],
    )))
}

fn is_safe_file(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.file_attributes() & REPARSE == 0)
}

fn remove_old_comparisons(temp: &Path) {
    if let Ok(entries) = temp.read_dir() {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name
                .to_str()
                .and_then(|name| name.strip_prefix(PREFIX))
                .is_some_and(|id| id.len() == 32 && id.bytes().all(|unit| unit.is_ascii_hexdigit()))
                && entry
                    .metadata()
                    .and_then(|metadata| metadata.modified())
                    .is_ok_and(|modified| {
                        SystemTime::now()
                            .duration_since(modified)
                            .is_ok_and(|age| age > Duration::from_secs(86_400))
                    })
            {
                remove_comparison(&entry.path());
            }
        }
    }
}

fn remove_comparison(path: &Path) {
    if !path
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_dir() && metadata.file_attributes() & REPARSE == 0)
    {
        return;
    }
    if let Ok(entries) = path.read_dir() {
        for entry in entries.flatten() {
            let file = entry.path();
            let review_file = matches!(
                file.file_stem().and_then(|value| value.to_str()),
                Some("before" | "after")
            ) || file.file_name().and_then(|value| value.to_str())
                == Some("review.patch");
            if review_file && is_safe_file(&file) {
                let _ = fs::remove_file(file);
            }
        }
    }
    let _ = fs::remove_dir(path);
}
