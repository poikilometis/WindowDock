use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::ops::Range;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::IgnoredAny;
use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, ReplaceFileW};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::native::ok;

const MAX_SETTINGS: usize = 8 * 1024 * 1024;
const SETTING: &str = "firstWindowPreference";
const RETAIN_LAYOUT: &str = "\"persistedWindowLayout\"";

pub fn terminal_settings_files() -> Vec<PathBuf> {
    let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) else {
        return Vec::new();
    };
    [
        "Packages/Microsoft.WindowsTerminal_8wekyb3d8bbwe/LocalState/settings.json",
        "Packages/Microsoft.WindowsTerminalPreview_8wekyb3d8bbwe/LocalState/settings.json",
        "Microsoft/Windows Terminal/settings.json",
    ]
    .into_iter()
    .map(|name| local.join(name))
    .filter(|candidate| candidate.is_file())
    .collect()
}

/// Enable Windows Terminal's layout persistence after an explicit user choice of settings file.
pub fn enable_terminal_layout(path: &Path) -> io::Result<()> {
    let files = terminal_settings_files();
    let chosen = files
        .iter()
        .find(|candidate| path_eq(path, candidate))
        .ok_or_else(unavailable)?;
    let before = read_settings(chosen)?;
    let original = std::str::from_utf8(&before).map_err(invalid_data)?;
    if let Some(after) = updated_layout(original)? {
        replace_settings(chosen, &before, after.as_bytes())?;
    }
    Ok(())
}

/// Start Windows Terminal normally so its configured startup layout is honored.
pub fn reopen_terminal_layout() -> io::Result<()> {
    let local = std::env::var_os("LOCALAPPDATA").ok_or_else(unavailable)?;
    let alias = PathBuf::from(local).join("Microsoft/WindowsApps/wt.exe");
    if !alias.is_file() {
        return Err(unavailable());
    }
    let file = wide_path(&alias);
    // SAFETY: supply a validated terminal alias and static verb. Windows resolves the
    // executable without a shell command string or arguments supplied by external windows.
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            windows_sys::w!("open"),
            file.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize <= 32 {
        return Err(io::Error::other(format!(
            "Windows could not start Terminal ({})",
            result as isize
        )));
    }
    Ok(())
}

fn path_eq(left: &Path, right: &Path) -> bool {
    left.as_os_str()
        .to_string_lossy()
        .replace('\\', "/")
        .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy().replace('\\', "/"))
}

fn read_settings(path: &Path) -> io::Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file()
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || metadata.len() > MAX_SETTINGS as u64
    {
        return Err(unavailable());
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_SETTINGS as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_SETTINGS {
        return Err(unavailable());
    }
    Ok(bytes)
}

fn replace_settings(path: &Path, before: &[u8], after: &[u8]) -> io::Result<()> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temporary = path.with_file_name(format!(
        ".windowdock-terminal-{}-{nonce}.tmp",
        std::process::id()
    ));
    let mut writer = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temporary)?;
    let result = (|| {
        writer.write_all(after)?;
        writer.sync_all()?;
        drop(writer);
        if read_settings(path)? != before {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "Windows Terminal settings changed before they were saved.",
            ));
        }
        let backup = path.with_file_name("settings.json.windowdock.bak");
        match OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&backup)
        {
            Ok(mut backup_writer) => {
                if let Err(error) = backup_writer
                    .write_all(before)
                    .and_then(|_| backup_writer.sync_all())
                {
                    drop(backup_writer);
                    let _ = fs::remove_file(backup);
                    return Err(error);
                }
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => (),
            Err(error) => return Err(error),
        }
        if read_settings(path)? != before {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "Windows Terminal settings changed during backup.",
            ));
        }
        let current = wide_path(path);
        let replacement = wide_path(&temporary);
        // SAFETY: paths refer to the checked settings file and an owned same-directory temp.
        // ReplaceFile preserves its Windows metadata and leaves the existing backup untouched.
        ok(unsafe {
            ReplaceFileW(
                current.as_ptr(),
                replacement.as_ptr(),
                null(),
                0,
                null(),
                null(),
            )
        })
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn updated_layout(original: &str) -> io::Result<Option<String>> {
    let clean = mask_jsonc(original)?;
    let mut cursor = 0;
    next_token(&clean, &mut cursor, b'{')?;
    let object_start = cursor;
    let mut names = HashSet::new();
    let mut setting = None;
    while peek(&clean, &mut cursor) != Some(b'}') {
        let mut key_stream =
            serde_json::Deserializer::from_slice(&clean[cursor..]).into_iter::<String>();
        let key = key_stream
            .next()
            .ok_or_else(bad_json)?
            .map_err(invalid_data)?;
        cursor += key_stream.byte_offset();
        if !names.insert(key.clone()) {
            return Err(invalid_data("Duplicate Windows Terminal settings key."));
        }
        next_token(&clean, &mut cursor, b':')?;
        let _ = peek(&clean, &mut cursor);
        let start = cursor;
        let mut values =
            serde_json::Deserializer::from_slice(&clean[cursor..]).into_iter::<IgnoredAny>();
        values.next().ok_or_else(bad_json)?.map_err(invalid_data)?;
        cursor += values.byte_offset();
        if key == SETTING {
            setting = Some(start..cursor);
        }
        if peek(&clean, &mut cursor) == Some(b'}') {
            break;
        }
        next_token(&clean, &mut cursor, b',')?;
        // The comma directly preceding the closing brace was masked, so a following
        // closing brace here would represent a second comma and invalid input.
        if peek(&clean, &mut cursor) == Some(b'}') {
            return Err(bad_json());
        }
    }
    next_token(&clean, &mut cursor, b'}')?;
    if peek(&clean, &mut cursor).is_some() {
        return Err(bad_json());
    }

    if let Some(span) = setting {
        return replace_value(original, span);
    }
    let newline = if original.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let separator = if names.is_empty() { newline } else { "," };
    let mut output = original.to_owned();
    output.insert_str(
        object_start,
        &format!("{newline}    \"{SETTING}\": {RETAIN_LAYOUT}{separator}"),
    );
    Ok(Some(output))
}

fn replace_value(original: &str, span: Range<usize>) -> io::Result<Option<String>> {
    let value = original.get(span.clone()).ok_or_else(bad_json)?;
    if serde_json::from_str::<String>(value).is_ok_and(|value| value == "persistedWindowLayout") {
        return Ok(None);
    }
    let mut output = original.to_owned();
    output.replace_range(span, RETAIN_LAYOUT);
    Ok(Some(output))
}

// Spaces preserve the original byte offsets while letting serde validate individual JSON values.
fn mask_jsonc(source: &str) -> io::Result<Vec<u8>> {
    let mut result = source.as_bytes().to_vec();
    let mut cursor = 0;
    if result.starts_with(&[0xEF, 0xBB, 0xBF]) {
        result[..3].fill(b' ');
        cursor = 3;
    }
    while cursor < result.len() {
        match result[cursor] {
            b'"' => cursor = string_end(&result, cursor)?,
            b'/' if result.get(cursor + 1) == Some(&b'/') => {
                while cursor < result.len() && !matches!(result[cursor], b'\r' | b'\n') {
                    result[cursor] = b' ';
                    cursor += 1;
                }
            }
            b'/' if result.get(cursor + 1) == Some(&b'*') => {
                let start = cursor;
                cursor += 2;
                while result.get(cursor..cursor.saturating_add(2)) != Some(b"*/") {
                    if cursor >= result.len() {
                        return Err(bad_json());
                    }
                    cursor += 1;
                }
                cursor += 2;
                for byte in &mut result[start..cursor] {
                    if !matches!(*byte, b'\r' | b'\n') {
                        *byte = b' ';
                    }
                }
            }
            _ => cursor += 1,
        }
    }
    cursor = 0;
    let mut previous = None;
    while cursor < result.len() {
        match result[cursor] {
            b'"' => {
                previous = Some(b'"');
                cursor = string_end(&result, cursor)?;
            }
            b',' => {
                let mut next = cursor + 1;
                if matches!(peek(&result, &mut next), Some(b'}' | b']'))
                    && matches!(
                        previous,
                        Some(b'"' | b'}' | b']' | b'0'..=b'9' | b'e' | b'l')
                    )
                {
                    result[cursor] = b' ';
                }
                previous = Some(b',');
                cursor += 1;
            }
            byte => {
                if !byte.is_ascii_whitespace() {
                    previous = Some(byte);
                }
                cursor += 1;
            }
        }
    }
    Ok(result)
}

fn string_end(bytes: &[u8], start: usize) -> io::Result<usize> {
    let mut cursor = start + 1;
    while let Some(&byte) = bytes.get(cursor) {
        match byte {
            b'\"' => return Ok(cursor + 1),
            b'\\' => cursor += 2,
            _ => cursor += 1,
        }
    }
    Err(bad_json())
}

fn peek(bytes: &[u8], cursor: &mut usize) -> Option<u8> {
    while let Some(&byte) = bytes.get(*cursor) {
        if !byte.is_ascii_whitespace() {
            return Some(byte);
        }
        *cursor += 1;
    }
    None
}

fn next_token(bytes: &[u8], cursor: &mut usize, expected: u8) -> io::Result<()> {
    if peek(bytes, cursor) != Some(expected) {
        return Err(bad_json());
    }
    *cursor += 1;
    Ok(())
}

fn bad_json() -> io::Error {
    invalid_data("Windows Terminal settings are not a valid JSONC object.")
}
fn invalid_data(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, error)
}
fn unavailable() -> io::Error {
    io::Error::new(
        ErrorKind::NotFound,
        "Windows Terminal settings are unavailable.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_only_the_root_layout_property_and_preserves_comments() {
        let existing = "\u{feff}{\r\n  // résumé 窗口\r\n  \"profiles\": {\"firstWindowPreference\": 0,},\r\n  \"firstWindowPreference\": \"defaultProfile\",\r\n}\r\n";
        let changed = updated_layout(existing).unwrap().unwrap();
        assert_eq!(
            changed,
            existing.replace("\"defaultProfile\"", RETAIN_LAYOUT)
        );
        assert_eq!(updated_layout(&changed).unwrap(), None);
        let insertion = "{/* comment */ }";
        assert_eq!(
            updated_layout(insertion).unwrap().unwrap(),
            "{\n    \"firstWindowPreference\": \"persistedWindowLayout\"\n/* comment */ }"
        );
        assert!(updated_layout("{\"a\":1,, }").is_err());
        assert!(updated_layout("{,}").is_err());
        assert!(updated_layout("{\"profiles\": {,}}").is_err());
        assert!(updated_layout("{\"a\":1,\"a\":2}").is_err());
        assert!(updated_layout("{\"a\": /* incomplete }").is_err());
    }

    #[test]
    fn replaces_fixture_settings_and_keeps_first_backup() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "windowdock-terminal-layout-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&directory).unwrap();
        let settings = directory.join("settings.json");
        let backup = directory.join("settings.json.windowdock.bak");
        let original = b"{\"defaultProfile\":\"A\"}\n";
        fs::write(&settings, original).unwrap();
        let updated = updated_layout(std::str::from_utf8(original).unwrap())
            .unwrap()
            .unwrap();
        replace_settings(&settings, original, updated.as_bytes()).unwrap();
        assert_eq!(fs::read(&settings).unwrap(), updated.as_bytes());
        assert_eq!(fs::read(&backup).unwrap(), original);
        assert_eq!(
            replace_settings(&settings, original, b"{}")
                .unwrap_err()
                .kind(),
            ErrorKind::WouldBlock
        );
        replace_settings(&settings, updated.as_bytes(), b"{}\n").unwrap();
        assert_eq!(fs::read(&backup).unwrap(), original);
        fs::remove_file(settings).unwrap();
        fs::remove_file(backup).unwrap();
        fs::remove_dir(directory).unwrap();
    }
}
