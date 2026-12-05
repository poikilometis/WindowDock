use std::{io, path::PathBuf};

use windowdock_hook_setup::{HookAction, HookSetup, Provider};
use windows_sys::Win32::Foundation::HWND;

use super::{Desktop, terminal_ui::show_readonly_text};
use crate::{
    agent_cli::ensure_hook_manifest,
    desktop::{dialogs::pick_directory, ui::popup},
};

impl Desktop {
    pub(super) fn hook_setup_menu(&mut self, anchor: HWND) -> io::Result<bool> {
        let last = self
            .session
            .profile
            .settings
            .last_hook_project
            .as_ref()
            .map(PathBuf::from)
            .filter(|path| path.is_dir());
        let folder_label = self.locale.get("AgentIntegrations.SelectAProjectFolder");
        let project = if let Some(last) = last {
            match popup(
                self.window,
                anchor,
                [
                    (last.display().to_string(), true),
                    (folder_label.into(), true),
                ],
            ) {
                Some(0) => Some(last),
                Some(1) => pick_directory(self.window, folder_label)?,
                _ => None,
            }
        } else {
            pick_directory(self.window, folder_label)?
        };
        let Some(project) = project else {
            return Ok(false);
        };
        let choices = Provider::ALL
            .iter()
            .map(|provider| (provider.name().to_owned(), true));
        let Some(provider) = popup(self.window, anchor, choices)
            .and_then(|index| Provider::ALL.get(index))
            .copied()
        else {
            return Ok(false);
        };
        let exe = std::env::current_exe()?;
        let setup =
            HookSetup::new(&project, &exe, self.session.path()).map_err(io::Error::other)?;
        let actions = [
            "SessionDialogs.SetUp",
            "SessionDialogs.RemoveSetup",
            "SessionDialogs.Preview",
        ];
        let labels = actions.map(|key| {
            (
                format!("{} · {}", provider.name(), self.locale.get(key)),
                true,
            )
        });
        match popup(self.window, anchor, labels) {
            Some(action @ (0 | 1)) => {
                let intent = if action == 0 {
                    ensure_hook_manifest()?;
                    HookAction::Install
                } else {
                    HookAction::Remove
                };
                let changed = setup.apply(&[provider], intent).map_err(io::Error::other)?;
                let message = self
                    .locale
                    .get("SessionDialogs.FilesChanged")
                    .replace("{0}", "")
                    .replace("{1}", &changed.to_string());
                self.set_status(format!("{} · {message}", provider.name()));
            }
            Some(2) => {
                let preview = setup
                    .preview(&[provider], HookAction::Install)
                    .map_err(io::Error::other)?;
                let mut text = preview
                    .into_iter()
                    .map(|item| {
                        format!(
                            "{}\n\n{}",
                            item.path.display(),
                            item.contents.unwrap_or_default()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n");
                text.push_str("\n\n");
                text.push_str(&setup.callback_preview(provider));
                show_readonly_text(
                    self.window,
                    self.locale,
                    &format!(
                        "{} · {}",
                        provider.name(),
                        self.locale.get("SessionDialogs.Preview")
                    ),
                    &text,
                )?;
            }
            _ => return Ok(false),
        }
        self.session.profile.settings.last_hook_project =
            Some(project.to_string_lossy().into_owned());
        self.session.changed();
        Ok(false)
    }
}
