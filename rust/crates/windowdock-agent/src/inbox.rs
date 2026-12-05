use std::cmp::Reverse;
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::disk::{absolute_path, atomic_json, normalize_directory, plain_directory, read_bounded};
use crate::signal::{
    MAX_DATE_TICKS, TICKS_PER_DAY, TICKS_PER_MINUTE, bounded, hash_hex, invariant_upper,
    simple_uuid,
};
use crate::{AgentSignal, Provider, Status, valid_event_ticks};

pub const MAX_INBOX_ENTRIES: usize = 250;
const INBOX_FILE: &str = "agent-inbox.json";
const MAX_INBOX_BYTES: u64 = 1024 * 1024;
const RETENTION: i64 = 30 * TICKS_PER_DAY;
const SNOOZE: i64 = 15 * TICKS_PER_MINUTE;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectoryHint {
    key: String,
    label: Option<String>,
}

impl DirectoryHint {
    pub fn key(&self) -> &str {
        &self.key
    }
    pub fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }

    pub fn from_path(value: &str) -> Option<Self> {
        let path = normalize_directory(value, true)?;
        let canonical = path.to_str()?.replace('\\', "/");
        let canonical = if cfg!(windows) {
            invariant_upper(&canonical)
        } else {
            canonical
        };
        Some(Self {
            key: format!("directory:{}", hash_hex(canonical.as_bytes())),
            label: path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(short_label),
        })
    }

    pub fn from_metadata(key: &str, label: Option<&str>) -> Option<Self> {
        let suffix = key.strip_prefix("directory:")?;
        (suffix.len() == 64
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte)))
        .then(|| Self {
            key: key.to_owned(),
            label: label.and_then(short_label),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct InboxEntry {
    pub id: String,
    pub key: String,
    pub panel_id: Option<String>,
    pub panel_label: Option<String>,
    pub provider: Option<Provider>,
    pub project_key: Option<String>,
    pub project_label: Option<String>,
    pub status: Status,
    #[serde(with = "dotnet_date")]
    pub received_utc: i64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub source_ticks: i64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub read: bool,
    #[serde(default, skip_serializing_if = "is_zero", with = "dotnet_date")]
    pub snoozed_until_utc: i64,
}

fn is_zero(value: &i64) -> bool {
    *value == 0
}
fn is_false(value: &bool) -> bool {
    !*value
}

impl InboxEntry {
    pub fn is_snoozed(&self, now: i64) -> bool {
        self.snoozed_until_utc > now
    }
    pub fn is_unread(&self, now: i64) -> bool {
        !self.read && !self.is_snoozed(now)
    }
    pub fn needs_attention(&self) -> bool {
        self.status.needs_attention()
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct InboxContext<'a> {
    pub panel_id: Option<&'a str>,
    pub panel_label: Option<&'a str>,
    pub panel_directory: Option<&'a str>,
    pub project_id: Option<&'a str>,
    pub project_label: Option<&'a str>,
    pub directory_hint: Option<&'a DirectoryHint>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboxMode {
    Live,
    Replay,
}

pub struct Inbox {
    profile: PathBuf,
    entries: Vec<InboxEntry>,
    dirty: bool,
}

impl Inbox {
    /// Loads the existing profile without replacing an unreadable inbox on disk.
    pub fn open(profile: &Path, now: i64) -> io::Result<Self> {
        let profile = absolute_path(profile)?;
        let path = profile.join(INBOX_FILE);
        if !plain_directory(&profile, false)? {
            return Ok(Self {
                profile,
                entries: Vec::new(),
                dirty: false,
            });
        }
        let Some(bytes) = read_bounded(&path, MAX_INBOX_BYTES)? else {
            return Ok(Self {
                profile,
                entries: Vec::new(),
                dirty: false,
            });
        };
        let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
        let stored: Vec<serde_json::Value> = serde_json::from_slice(bytes)?;
        let size = stored.len();
        let mut ids = HashSet::new();
        let earliest = now.saturating_sub(RETENTION);
        let latest = now.saturating_add(TICKS_PER_DAY);
        let mut dirty = false;
        let mut entries: Vec<_> = stored
            .into_iter()
            .filter_map(|value| {
                let mut item: InboxEntry = serde_json::from_value(value).ok()?;
                if simple_uuid(&item.id).is_none()
                    || !item.status.goes_in_inbox()
                    || !valid_key(&item.key)
                    || item.received_utc <= earliest
                    || item.received_utc > latest
                    || !ids.insert(item.id.clone())
                {
                    return None;
                }
                dirty |= sanitize_entry(&mut item);
                Some(item)
            })
            .collect();
        entries.sort_by_key(|item| Reverse(item.received_utc));
        entries.truncate(MAX_INBOX_ENTRIES);
        dirty |= entries.len() != size;
        Ok(Self {
            profile,
            entries,
            dirty,
        })
    }

    pub fn profile(&self) -> &Path {
        &self.profile
    }

    pub fn recent(&self, now: i64) -> impl Iterator<Item = &InboxEntry> {
        self.entries
            .iter()
            .filter(move |entry| entry.received_utc > now.saturating_sub(RETENTION))
    }

    pub fn unread(&self, now: i64) -> impl Iterator<Item = &InboxEntry> {
        self.recent(now).filter(move |entry| entry.is_unread(now))
    }

    pub fn next_refresh(&mut self, now: i64) -> Option<i64> {
        self.trim(now);
        self.entries
            .iter()
            .flat_map(|entry| {
                [
                    Some(entry.received_utc.saturating_add(RETENTION)),
                    entry.is_snoozed(now).then_some(entry.snoozed_until_utc),
                ]
            })
            .flatten()
            .min()
    }

    pub fn record(
        &mut self,
        key: &str,
        signal: &AgentSignal,
        context: InboxContext<'_>,
        now: i64,
        mode: InboxMode,
    ) -> Option<String> {
        if !valid_key(key)
            || !signal.status.goes_in_inbox()
            || !valid_event_ticks(signal.event_utc_ticks, now)
        {
            return None;
        }
        let source = signal.event_utc_ticks;
        if mode == InboxMode::Replay && source <= 0 {
            return None;
        }
        self.trim(now);
        if source > 0
            && self.entries.iter().any(|entry| {
                entry.key == key
                    && (entry.source_ticks == source
                        || mode == InboxMode::Live && entry.source_ticks > source)
            })
        {
            return None;
        }

        let directory = if context.directory_hint.is_none() {
            signal
                .directory
                .as_deref()
                .filter(|directory| !directory.trim().is_empty())
                .or(context.panel_directory)
                .and_then(DirectoryHint::from_path)
        } else {
            None
        };
        let hint = context.directory_hint.or(directory.as_ref());
        let id = Uuid::new_v4().simple().to_string();
        let item = InboxEntry {
            id: id.clone(),
            key: key.to_owned(),
            panel_id: context
                .panel_id
                .filter(|value| bounded(value, 128))
                .map(str::to_owned),
            panel_label: context.panel_label.and_then(short_label),
            provider: signal.provider,
            project_key: context
                .project_id
                .filter(|value| valid_key(value))
                .map(str::to_owned)
                .or_else(|| hint.map(|hint| hint.key.clone())),
            project_label: context
                .project_label
                .and_then(short_label)
                .or_else(|| hint.and_then(|hint| hint.label.clone())),
            status: signal.status,
            received_utc: if mode == InboxMode::Replay {
                source
            } else {
                now
            },
            source_ticks: source,
            read: false,
            snoozed_until_utc: 0,
        };
        if mode == InboxMode::Live {
            self.entries.insert(0, item);
        } else {
            self.entries.push(item);
            self.entries
                .sort_by_key(|entry| Reverse(entry.received_utc));
        }
        self.entries.truncate(MAX_INBOX_ENTRIES);
        self.dirty = true;
        Some(id)
    }

    pub fn mark_read(&mut self, id: &str, read: bool, now: i64) -> bool {
        self.update(id, now, |entry| {
            let changed = entry.read != read || entry.snoozed_until_utc != 0;
            entry.read = read;
            entry.snoozed_until_utc = 0;
            changed
        })
    }

    /// Unsuccessful notification navigation leaves the event unread.
    pub fn confirm_open(&mut self, id: &str, opened: bool, now: i64) -> bool {
        opened && self.mark_read(id, true, now)
    }

    pub fn toggle_snooze(&mut self, id: &str, now: i64) -> bool {
        self.update(id, now, |entry| {
            entry.read = false;
            entry.snoozed_until_utc = if entry.is_snoozed(now) {
                0
            } else {
                now.saturating_add(SNOOZE).min(MAX_DATE_TICKS)
            };
            true
        })
    }

    fn update(&mut self, id: &str, now: i64, edit: impl FnOnce(&mut InboxEntry) -> bool) -> bool {
        self.trim(now);
        let Some(entry) = self.entries.iter_mut().find(|item| item.id == id) else {
            return false;
        };
        let changed = edit(entry);
        self.dirty |= changed;
        changed
    }

    fn trim(&mut self, now: i64) {
        let before = self.entries.len();
        self.entries
            .retain(|entry| entry.received_utc > now.saturating_sub(RETENTION));
        self.dirty |= self.entries.len() != before;
    }

    pub fn flush(&mut self) -> io::Result<()> {
        if self.dirty {
            plain_directory(&self.profile, true)?;
            atomic_json(&self.profile.join(INBOX_FILE), &self.entries)?;
            self.dirty = false;
        }
        Ok(())
    }
}

fn valid_key(value: &str) -> bool {
    !value.is_empty() && bounded(value, 256)
}

fn sanitize_entry(entry: &mut InboxEntry) -> bool {
    let panel_label = entry.panel_label.as_deref().and_then(short_label);
    let project_label = entry.project_label.as_deref().and_then(short_label);
    let mut changed = panel_label != entry.panel_label || project_label != entry.project_label;
    entry.panel_label = panel_label;
    entry.project_label = project_label;
    if entry
        .panel_id
        .as_deref()
        .is_some_and(|id| !bounded(id, 128))
    {
        entry.panel_id = None;
        changed = true;
    }
    if entry
        .project_key
        .as_deref()
        .is_some_and(|id| !valid_key(id))
    {
        entry.project_key = None;
        changed = true;
    }
    changed
}

fn short_label(value: &str) -> Option<String> {
    if value.chars().any(char::is_control) {
        return None;
    }
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    let mut units = 0;
    let end = value
        .char_indices()
        .find_map(|(index, ch)| {
            units += ch.len_utf16();
            (units > 128).then_some(index)
        })
        .unwrap_or(value.len());
    Some(value[..end].to_owned())
}

mod dotnet_date {
    use serde::{Deserialize, Deserializer, Serializer, de::Error as _};

    use crate::signal::{MAX_DATE_TICKS, TICKS_PER_MILLISECOND, UNIX_EPOCH_TICKS};

    pub(super) fn serialize<S: Serializer>(value: &i64, serializer: S) -> Result<S::Ok, S::Error> {
        let milliseconds = value.saturating_sub(UNIX_EPOCH_TICKS) / TICKS_PER_MILLISECOND;
        serializer.serialize_str(&format!("/Date({milliseconds})/"))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
        let value = String::deserialize(deserializer)?;
        decode(&value).ok_or_else(|| D::Error::custom("Invalid WindowDock profile date"))
    }

    fn decode(value: &str) -> Option<i64> {
        let body = value.strip_prefix("/Date(")?.strip_suffix(")/")?;
        let suffix = body.find(|ch: char| ch != '-' && ch != '+' && !ch.is_ascii_digit());
        if suffix.is_some() {
            return None;
        }
        let offset = body
            .char_indices()
            .skip(1)
            .find(|(_, ch)| matches!(ch, '+' | '-'));
        let date = if let Some((index, _)) = offset {
            let (time, zone) = body.split_at(index);
            if zone.len() != 5 || !zone[1..].bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            time
        } else {
            body
        };
        let ticks = date
            .parse::<i64>()
            .ok()?
            .checked_mul(TICKS_PER_MILLISECOND)?
            .checked_add(UNIX_EPOCH_TICKS)?;
        (0..=MAX_DATE_TICKS).contains(&ticks).then_some(ticks)
    }
}
