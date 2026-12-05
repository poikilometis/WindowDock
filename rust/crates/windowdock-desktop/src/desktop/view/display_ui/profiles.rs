use std::{
    cell::{Cell, RefCell},
    io,
};

use windowdock_l10n::Locale;
use windowdock_profile::DisplayLayoutProfile;
use windows_sys::Win32::{Foundation::HWND, UI::WindowsAndMessaging::LBN_SELCHANGE};

use crate::desktop::{
    dialogs::DialogTemplate,
    view::{
        Desktop,
        dialog_widgets::{self as widgets, Dialog, Event, OK},
    },
};

const LIST: u16 = 101;
const NAME: u16 = 102;
const STATUS: u16 = 103;

impl Desktop {
    pub(super) fn edit_display_profiles(&mut self) -> io::Result<bool> {
        let settings = &mut self.session.profile.settings;
        let edits = edit_profiles(
            self.window,
            self.locale,
            settings.read_display_layouts(),
            settings.active_display_layout.as_deref(),
        )?;
        if !edits.is_empty() {
            for (topology, name) in edits {
                settings.rename_display_layout(&topology, &name);
            }
            self.session.changed();
            self.session.save()?;
        }
        Ok(false)
    }
}

fn edit_profiles(
    owner: HWND,
    locale: Locale,
    items: Vec<DisplayLayoutProfile>,
    active: Option<&str>,
) -> io::Result<Vec<(String, String)>> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let mut template = DialogTemplate::new(locale.get("DisplayProfiles.Title"), [464, 196]);
    widgets::label(
        &mut template,
        [10, 9, 444, 29],
        locale.get("DisplayProfiles.Help"),
    );
    widgets::list(&mut template, LIST, [10, 40, 444, 77], false);
    widgets::label(
        &mut template,
        [10, 124, 444, 10],
        locale.get("EditorWindow.Name"),
    );
    widgets::input(&mut template, NAME, [10, 136, 444, 14]);
    template.item(0x82, STATUS, [10, 154, 444, 12], 0, "");
    widgets::footer(
        &mut template,
        locale,
        172,
        locale.get("BackgroundWindow.Save"),
    );

    let index = Cell::new(
        items
            .iter()
            .position(|item| Some(item.topology.as_str()) == active)
            .unwrap_or(0),
    );
    let saved = Cell::new(false);
    let names = RefCell::new(
        items
            .iter()
            .map(|item| item.name.clone())
            .collect::<Vec<_>>(),
    );
    let draw = |dialog: Dialog, names: &[String], selected: usize| {
        dialog.rows(
            LIST,
            items.iter().zip(names).map(|(item, name)| {
                let key = if Some(item.topology.as_str()) == active {
                    "DisplayProfiles.Active"
                } else {
                    "DisplayProfiles.Inactive"
                };
                format!(
                    "{name} · {}",
                    locale
                        .get(key)
                        .replace("{0}", &item.monitor_count.to_string())
                )
            }),
            false,
        );
        dialog.select(LIST, selected);
    };
    widgets::show(owner, template, &|dialog, event| {
        let Ok(mut names) = names.try_borrow_mut() else {
            return;
        };
        match event {
            Event::Init => {
                draw(dialog, &names, index.get());
                dialog.edit(NAME, &names[index.get()], 48);
                dialog.focus(LIST);
            }
            Event::Command { id: LIST, code } if code == LBN_SELCHANGE as u16 => {
                if let Some(selected) = dialog.selected(LIST, false).first().copied()
                    && selected < names.len()
                {
                    names[index.replace(selected)] = dialog.text(NAME, 48).trim().to_owned();
                    draw(dialog, &names, selected);
                    dialog.set_text(NAME, &names[selected]);
                }
            }
            Event::Command { id: OK, .. } => {
                names[index.get()] = dialog.text(NAME, 48).trim().to_owned();
                if let Some(invalid) = names.iter().position(String::is_empty) {
                    index.set(invalid);
                    draw(dialog, &names, invalid);
                    dialog.set_text(NAME, "");
                    dialog.set_text(STATUS, locale.get("DisplayProfiles.EmptyName"));
                    dialog.focus(NAME);
                } else {
                    saved.set(true);
                    dialog.done();
                }
            }
            _ => {}
        }
    })?;
    Ok(if saved.get() {
        items
            .into_iter()
            .zip(names.into_inner())
            .filter_map(|(item, name)| (name != item.name).then_some((item.topology, name)))
            .collect()
    } else {
        Vec::new()
    })
}
