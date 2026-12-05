use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashSet},
    io,
};

use serde_json::Value;
use windowdock_l10n::Locale;
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::LBN_SELCHANGE};

use super::widgets::{self, Dialog, Event, OK};
use crate::desktop::{
    dialogs::DialogTemplate,
    hotkeys::{COMMANDS, Chord, Hotkeys, label, overrides, serialized},
};

const LIST: u16 = 380;
const INPUT: u16 = 381;
const RESET: u16 = 382;
const ERROR: u16 = 383;

pub(super) fn shortcuts(
    owner: HWND,
    locale: Locale,
    saved: Option<&Value>,
    hotkeys: &Hotkeys,
) -> io::Result<Option<Value>> {
    let mut template = DialogTemplate::new(locale.get("Workflow.Shortcuts"), [464, 291]);
    widgets::label(
        &mut template,
        [10, 9, 444, 28],
        locale.get("Workflow.ShortcutHelp"),
    );
    widgets::list(&mut template, LIST, [10, 42, 444, 155], false);
    widgets::label(
        &mut template,
        [10, 206, 126, 14],
        locale.get("Workflow.Shortcut"),
    );
    widgets::input(&mut template, INPUT, [140, 202, 220, 16]);
    widgets::button(
        &mut template,
        RESET,
        [374, 202, 80, 16],
        locale.get("Workflow.ResetShortcut"),
    );
    template.item(0x82, ERROR, [10, 229, 444, 28], 0, "");
    widgets::footer(
        &mut template,
        locale,
        266,
        locale.get("BackgroundWindow.Save"),
    );
    let editing = Cell::new(0);
    let bindings = RefCell::new(overrides(saved));
    let answer = RefCell::new(None);
    let binding = |index: usize| {
        let (id, _, default) = COMMANDS[index];
        bindings
            .borrow()
            .get(&id)
            .cloned()
            .unwrap_or_else(|| default.to_owned())
    };
    let refresh = |dialog: Dialog, index: usize| {
        let labels = COMMANDS
            .iter()
            .enumerate()
            .map(|(index, &(id, key, _))| {
                let status = if hotkeys.unavailable(id) {
                    format!(" · {}", locale.get("Workflow.ShortcutUnavailable"))
                } else {
                    String::new()
                };
                format!("{} · {}{status}", label(locale, id, key), binding(index))
            })
            .collect::<Vec<_>>();
        dialog.rows(LIST, labels, false);
        dialog.select(LIST, index);
        dialog.edit(INPUT, &binding(index), 80);
    };
    let commit_binding = |dialog: Dialog, bindings: &mut BTreeMap<i32, String>| {
        let (id, _, default) = COMMANDS[editing.get()];
        let text = dialog.text(INPUT, 80).trim().to_owned();
        if text == default {
            bindings.remove(&id);
        } else {
            bindings.insert(id, text);
        }
    };
    widgets::show(owner, template, &|dialog, event| match event {
        Event::Init => {
            refresh(dialog, 0);
            dialog.focus(LIST);
        }
        Event::Command { id: LIST, code } if u32::from(code) == LBN_SELCHANGE => {
            if let Some(&next) = dialog.selected(LIST, false).first()
                && next < COMMANDS.len()
            {
                commit_binding(dialog, &mut bindings.borrow_mut());
                editing.set(next);
                refresh(dialog, next);
            }
        }
        Event::Command { id: RESET, .. } => {
            dialog.edit(INPUT, COMMANDS[editing.get()].2, 80);
            dialog.focus(INPUT);
        }
        Event::Command { id: OK, .. } => {
            commit_binding(dialog, &mut bindings.borrow_mut());
            let mut seen = HashSet::new();
            for (index, &(id, key, _)) in COMMANDS.iter().enumerate() {
                let text = binding(index);
                if !text.is_empty() && !Chord::parse(&text).is_some_and(|chord| seen.insert(chord))
                {
                    dialog.set_text(
                        ERROR,
                        &locale
                            .get("Workflow.InvalidShortcut")
                            .replace("{0}", &label(locale, id, key)),
                    );
                    return;
                }
            }
            answer.replace(Some(serialized(&bindings.borrow())));
            dialog.done();
        }
        _ => {}
    })?;
    Ok(answer.into_inner())
}
