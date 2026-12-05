use std::collections::{BTreeMap, HashSet};

use serde_json::{Value, json};
use windowdock_l10n::Locale;
use windows_sys::Win32::{
    Foundation::HWND,
    UI::Input::KeyboardAndMouse::{
        MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, UnregisterHotKey,
    },
};

pub(super) const ZOOM: i32 = 120;
pub(super) const ADD_WINDOWS: i32 = 121;
pub(super) const MINIMIZE: i32 = 122;
pub(super) const SHOW: i32 = 123;
pub(super) const FIND: i32 = 124;
pub(super) const UNDO: i32 = 125;
pub(super) const TOGGLE: i32 = 126;
pub(super) const PREVIOUS: i32 = 127;
pub(super) const NEXT_AGENT: i32 = 128;
pub(super) const CAPTURE: i32 = 129;

pub(super) const FIRST_WORKSPACE: i32 = 101;
pub(super) const LAST_WORKSPACE: i32 = 109;

pub(super) const COMMANDS: &[(i32, &str, &str)] = &[
    (101, "Models.Tab", "Ctrl+Alt+1"),
    (102, "Models.Tab", "Ctrl+Alt+2"),
    (103, "Models.Tab", "Ctrl+Alt+3"),
    (104, "Models.Tab", "Ctrl+Alt+4"),
    (105, "Models.Tab", "Ctrl+Alt+5"),
    (106, "Models.Tab", "Ctrl+Alt+6"),
    (107, "Models.Tab", "Ctrl+Alt+7"),
    (108, "Models.Tab", "Ctrl+Alt+8"),
    (109, "Models.Tab", "Ctrl+Alt+9"),
    (ZOOM, "MainWindowCommands.Zoom", "Ctrl+Alt+Enter"),
    (ADD_WINDOWS, "MainWindow.AddWindows", "Ctrl+Alt+A"),
    (MINIMIZE, "MainWindowCommands.MinimizeGroup", "Ctrl+Alt+D"),
    (SHOW, "Workflow.ShowDock", "Ctrl+Alt+G"),
    (FIND, "MainWindowCommands.FindWindow", "Ctrl+Alt+K"),
    (UNDO, "MainWindowCommands.UndoAction", "Ctrl+Alt+Z"),
    (TOGGLE, "Workflow.ToggleDock", "Ctrl+Alt+Space"),
    (PREVIOUS, "Workflow.PreviousWindow", "Ctrl+Alt+B"),
    (NEXT_AGENT, "Workflow.NextAgent", "Ctrl+Alt+J"),
    (CAPTURE, "ForegroundCapture.Title", "Ctrl+Alt+W"),
];

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) struct Chord {
    modifiers: u32,
    key: u32,
}

impl Chord {
    pub fn parse(text: &str) -> Option<Self> {
        let (modifiers, key) = text.rsplit_once('+')?;
        let mut flags = 0;
        for token in modifiers.split('+') {
            let flag = match token.trim().to_ascii_uppercase().as_str() {
                "CTRL" => MOD_CONTROL,
                "ALT" => MOD_ALT,
                "SHIFT" => MOD_SHIFT,
                "WIN" => MOD_WIN,
                _ => return None,
            };
            if flags & flag != 0 {
                return None;
            }
            flags |= flag;
        }
        let key = key.trim().to_ascii_uppercase();
        let key = match key.as_str() {
            "ENTER" => 0x0d,
            "SPACE" => 0x20,
            "TAB" => 0x09,
            "LEFT" => 0x25,
            "UP" => 0x26,
            "RIGHT" => 0x27,
            "DOWN" => 0x28,
            key if key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() => {
                u32::from(key.as_bytes()[0])
            }
            key => {
                key.strip_prefix('F')?
                    .parse::<u32>()
                    .ok()
                    .filter(|number| (1..=24).contains(number))?
                    + 0x6f
            }
        };
        Some(Self {
            modifiers: flags,
            key,
        })
    }

    fn message(self) -> u32 {
        self.modifiers | (self.key << 16)
    }
}

pub(super) fn overrides(value: Option<&Value>) -> BTreeMap<i32, String> {
    if let Some(fields) = value.and_then(Value::as_object) {
        return fields
            .iter()
            .filter_map(|(id, field)| Some((id.parse().ok()?, field.as_str()?.to_owned())))
            .collect();
    }
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            Some((
                i32::try_from(entry["Key"].as_i64()?).ok()?,
                entry["Value"].as_str()?.to_owned(),
            ))
        })
        .collect()
}

pub(super) fn serialized(bindings: &BTreeMap<i32, String>) -> Value {
    // DataContractJsonSerializer stores integer-keyed dictionaries as pairs.
    Value::Array(
        bindings
            .iter()
            .map(|(key, value)| json!({ "Key": key, "Value": value }))
            .collect(),
    )
}

pub(super) fn label(locale: Locale, id: i32, key: &str) -> String {
    if (FIRST_WORKSPACE..=LAST_WORKSPACE).contains(&id) {
        format!("{} {}", locale.get(key), id - FIRST_WORKSPACE + 1)
    } else {
        locale.get(key).to_owned()
    }
}

pub(super) struct Hotkeys {
    owner: HWND,
    registered: BTreeMap<i32, Chord>,
    unavailable: HashSet<i32>,
}

impl Hotkeys {
    pub fn new(owner: HWND, saved: Option<&Value>) -> Self {
        let mut hotkeys = Self {
            owner,
            registered: BTreeMap::new(),
            unavailable: HashSet::new(),
        };
        hotkeys.register(saved);
        hotkeys
    }

    pub fn register(&mut self, saved: Option<&Value>) {
        self.release();
        self.unavailable.clear();
        let saved = overrides(saved);
        let mut seen = HashSet::new();
        for &(id, _, default) in COMMANDS {
            let text = saved.get(&id).map_or(default, String::as_str);
            if text.trim().is_empty() {
                continue;
            }
            let Some(chord) = Chord::parse(text) else {
                self.unavailable.insert(id);
                continue;
            };
            let registered = seen.insert(chord)
                // SAFETY: the owner belongs to the calling UI thread, with a unique id.
                && unsafe { RegisterHotKey(self.owner, id, chord.modifiers | MOD_NOREPEAT, chord.key) } != 0;
            if registered {
                self.registered.insert(id, chord);
            } else {
                self.unavailable.insert(id);
            }
        }
    }

    pub fn receives(&self, id: i32, chord: u32) -> bool {
        self.registered
            .get(&id)
            .is_some_and(|registered| registered.message() == chord)
    }

    pub fn unavailable(&self, id: i32) -> bool {
        self.unavailable.contains(&id)
    }

    fn release(&mut self) {
        for (id, _) in std::mem::take(&mut self.registered) {
            // SAFETY: remove only a hotkey that this object registered on its owner thread.
            unsafe { UnregisterHotKey(self.owner, id) };
        }
    }
}

impl Drop for Hotkeys {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chord_grammar_and_global_payload_match_win32() {
        assert_eq!(
            Chord::parse(" ctrl + ALT + w ").unwrap().message(),
            0x0057_0003
        );
        assert_eq!(Chord::parse("Win+F24").unwrap().key, 0x87);
        assert!(Chord::parse("Alt+Alt+W").is_none());
        assert!(Chord::parse("Ctrl+F25").is_none());
        assert!(Chord::parse("A").is_none());
        assert!(Chord::parse("Ctrl+").is_none());
    }

    #[test]
    fn custom_shortcuts_remain_readable_by_the_released_profile() {
        let saved = json!([{ "Key": 129, "Value": "Ctrl+Shift+F11" }, { "Key": 124, "Value": "" }]);
        let bindings = overrides(Some(&saved));
        assert_eq!(bindings[&CAPTURE], "Ctrl+Shift+F11");
        assert!(bindings[&FIND].is_empty());
        assert_eq!(overrides(Some(&serialized(&bindings))), bindings);
        assert_eq!(
            overrides(Some(&json!({"129":"Ctrl+Shift+F11","124":""}))),
            bindings
        );
    }
}
