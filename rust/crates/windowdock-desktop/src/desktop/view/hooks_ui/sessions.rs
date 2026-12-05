use std::io;

use windows_sys::Win32::Foundation::HWND;

use crate::desktop::{agents::status_key, ui::popup, view::Desktop};

struct Row {
    key: String,
    panel: Option<String>,
    caption: String,
}

impl Desktop {
    pub(super) fn hook_sessions_menu(
        &mut self,
        owner: HWND,
        anchor: HWND,
        preferred: Option<&str>,
    ) -> io::Result<bool> {
        let Some(agents) = &self.agents else {
            return Ok(false);
        };
        let roles = self.session.live_panels().collect::<Vec<_>>();
        let mut rows = agents
            .activity
            .signals()
            .filter_map(|signal| {
                let key = signal.session_key.as_deref()?;
                let provider = signal.provider?;
                let active = agents.activity.activity(key)?;
                let panel = active
                    .panel_id
                    .as_deref()
                    .and_then(|id| roles.iter().find(|role| role.id == id));
                let caption = panel.map_or_else(
                    || self.locale.get("SessionDialogs.NoPanelAssigned"),
                    |role| role_caption(&role.alias, &role.title),
                );
                let status = self.locale.get(status_key(signal.status));
                let short = key.rsplit(':').next().unwrap_or(key);
                Some(Row {
                    key: key.to_owned(),
                    panel: panel.map(|role| role.id.clone()),
                    caption: [
                        provider.name(),
                        caption,
                        status,
                        short.get(..12).unwrap_or(short),
                    ]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · "),
                })
            })
            .collect::<Vec<_>>();
        rows.sort_by(|first, second| {
            first
                .caption
                .cmp(&second.caption)
                .then(first.key.cmp(&second.key))
        });
        if rows.is_empty() {
            self.set_status(self.locale.get("Workflow.NoAgentActivity").to_owned());
            return Ok(false);
        }
        let Some(index) = popup(
            owner,
            anchor,
            rows.iter().map(|row| (row.caption.clone(), true)),
        ) else {
            return Ok(false);
        };
        let row = &rows[index];
        let tab_target = row.panel.as_deref().is_some_and(|id| {
            roles
                .iter()
                .any(|role| role.id == id && role.class_name == "CASCADIA_HOSTING_WINDOW_CLASS")
        });
        let actions = [
            (
                self.locale.get("SessionDialogs.AssignToPanel").to_owned(),
                !roles.is_empty(),
            ),
            (
                self.locale.get("Recovery.TerminalTarget").to_owned(),
                tab_target,
            ),
        ];
        match popup(owner, anchor, actions) {
            Some(0) => {
                let candidates = roles.iter().map(|role| {
                    let caption = role_caption(&role.alias, &role.title);
                    let marker = if Some(role.id.as_str()) == preferred.or(row.panel.as_deref()) {
                        "✓ "
                    } else {
                        ""
                    };
                    (format!("{marker}{caption}"), true)
                });
                if let Some(index) = popup(owner, anchor, candidates) {
                    let id = roles[index].id.clone();
                    if let Some(agents) = &mut self.agents
                        && agents.bind(&mut self.session, &row.key, &id)
                    {
                        self.session.save()?;
                        return Ok(true);
                    }
                }
            }
            Some(1) => {
                if let Some(id) = &row.panel {
                    self.edit_terminal_pane(id, &row.key)?;
                }
            }
            _ => {}
        }
        Ok(false)
    }
}

fn role_caption<'a>(alias: &'a str, title: &'a str) -> &'a str {
    if alias.is_empty() { title } else { alias }
}
