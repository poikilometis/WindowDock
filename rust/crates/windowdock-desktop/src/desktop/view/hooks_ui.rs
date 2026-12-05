mod diagnostics;
mod sessions;

use std::{
    io,
    path::{Path, PathBuf},
};

use windowdock_hook_setup::{HookAction, HookSetup, Provider};
use windows_sys::Win32::Foundation::HWND;

use super::{Desktop, terminal_ui::show_readonly_text};
use crate::{
    agent_cli::ensure_hook_manifest,
    desktop::{agents::store_binding, dialogs::pick_directory, ui::popup},
};

impl Desktop {
    pub(super) fn hook_setup_menu(&mut self, anchor: HWND) -> io::Result<bool> {
        self.hook_setup_menu_in(self.window, anchor, None)
    }

    pub(super) fn hook_setup_menu_in(
        &mut self,
        owner: HWND,
        anchor: HWND,
        panel_id: Option<&str>,
    ) -> io::Result<bool> {
        let last = self
            .session
            .profile
            .settings
            .last_hook_project
            .as_ref()
            .map(PathBuf::from)
            .filter(|path| usable_project(path));
        let panel = panel_id.and_then(|id| {
            self.session
                .profile
                .groups
                .panels
                .iter()
                .find(|panel| panel.id == id)
        });
        let working = panel
            .and_then(|panel| panel.project_directory.as_deref())
            .map(PathBuf::from)
            .filter(|path| usable_project(path));
        let mut folders = working.into_iter().collect::<Vec<_>>();
        if let Some(last) = last
            && !folders
                .iter()
                .any(|folder| crate::desktop::agents::same_project(folder, &last))
        {
            folders.push(last);
        }
        let folder_label = self
            .locale
            .get("AgentIntegrations.SelectAProjectFolder")
            .to_owned();
        let folder_help = panel.map_or_else(
            || folder_label.clone(),
            |panel| {
                let caption = if panel.alias.is_empty() {
                    &panel.title
                } else {
                    &panel.alias
                };
                self.locale
                    .get("SessionDialogs.SetupForPanelSelectTheProjectFolder")
                    .replace("{0}", caption)
            },
        );
        let remember = self.session.profile.settings.remember_agent_sessions;
        let remember_label = self.locale.get("Recovery.RememberAgentSessions");
        let entries = [
            (
                format!("{}{remember_label}", if remember { "✓ " } else { "" }),
                true,
            ),
            (
                self.locale.get("SessionDialogs.Sessions").to_owned(),
                self.agents.is_some(),
            ),
        ]
        .into_iter()
        .chain(
            folders
                .iter()
                .map(|path| (path.display().to_string(), true)),
        )
        .chain([(folder_label, true)]);
        let project = match popup(owner, anchor, entries) {
            Some(0) => return self.remember_agent_conversations(!remember),
            Some(1) => return self.hook_sessions_menu(owner, anchor, panel_id),
            Some(index) if index - 2 < folders.len() => Some(folders[index - 2].clone()),
            Some(_) => pick_directory(owner, &folder_help)?,
            None => None,
        };
        let Some(project) = project else {
            return Ok(false);
        };
        let choices = Provider::ALL
            .iter()
            .map(|provider| (provider.name().to_owned(), true));
        let Some(provider) = popup(owner, anchor, choices)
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
            "HookTest.Title",
        ];
        let labels = actions.map(|key| {
            (
                format!("{} · {}", provider.name(), self.locale.get(key)),
                key != "HookTest.Title" || self.agents.is_some(),
            )
        });
        match popup(owner, anchor, labels) {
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
                    owner,
                    self.locale,
                    &format!(
                        "{} · {}",
                        provider.name(),
                        self.locale.get("SessionDialogs.Preview")
                    ),
                    &text,
                )?;
            }
            Some(3) => self.hook_test_dialog(owner, &setup, &project, provider, panel_id)?,
            _ => return Ok(false),
        }
        self.session.profile.settings.last_hook_project =
            Some(project.to_string_lossy().into_owned());
        self.session.changed();
        Ok(false)
    }

    fn remember_agent_conversations(&mut self, enabled: bool) -> io::Result<bool> {
        self.session.profile.settings.remember_agent_sessions = enabled;
        if enabled {
            let candidates: Vec<_> = self
                .agents
                .iter()
                .flat_map(|agents| {
                    agents.activity.signals().filter_map(|signal| {
                        signal.conversation_id.as_ref()?;
                        let key = signal.session_key.as_deref()?;
                        let panel = agents.activity.activity(key)?.panel_id.as_ref()?;
                        (self.session.live.contains_key(panel)
                            && !self.projects.checking_conversation(panel))
                        .then(|| (panel.clone(), signal.clone()))
                    })
                })
                .collect();
            for (panel, signal) in candidates {
                store_binding(&mut self.session, &panel, &signal, true);
            }
            self.session.changed();
        } else {
            self.session.forget_conversation_ids();
        }
        self.session.save()?;
        Ok(false)
    }
}

fn usable_project(path: &Path) -> bool {
    path.is_absolute() && path.is_dir()
}
