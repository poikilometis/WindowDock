use std::io;

use windows_sys::Win32::Foundation::HWND;

use super::{Desktop, LAYOUTS, appearance_ui::STYLE_ACTIONS};
use crate::desktop::{
    hotkeys,
    ui::{MenuItem, popup_tree},
};

enum Action {
    SelectTab(String),
    RenameTab(String),
    RestoreAvailable,
    RestoreOnStartup,
    SaveGroups,
    PendingWindows,
    Snapshots,
    TerminalLayout,
    Notifications,
    CompletionNotifications,
    HoverScroll,
    Projects,
    Hooks,
    Sleep,
    Services,
    Selection,
    PreviousWindow,
    Minimize,
    Help,
    ResetProfile,
    ChooseLayout(&'static str),
    Layout(usize),
    Capture(usize),
    Display(usize),
    Style(usize),
}

impl Desktop {
    pub(super) fn workspace_menu(&mut self, anchor: HWND) -> io::Result<bool> {
        let Some(action) = popup_tree(self.window, anchor, self.workspace_menu_items()) else {
            return Ok(false);
        };
        use Action::*;
        match action {
            SelectTab(id) => Ok(self.select_tab(&id)),
            RenameTab(id) => self.rename_workspace(self.window, &id),
            RestoreAvailable => self.restore_available_windows(),
            RestoreOnStartup => {
                self.set_restore_on_startup(!self.session.profile.settings.restore_groups)
            }
            SaveGroups => self.session.save().map(|()| false),
            PendingWindows => self.pending_menu(anchor),
            Snapshots => self.profile_menu(anchor),
            TerminalLayout => self.open_terminal_layout_editor(),
            Notifications | CompletionNotifications => {
                let settings = &mut self.session.profile.settings;
                match action {
                    Notifications => settings.agent_notifications = !settings.agent_notifications,
                    _ => settings.notify_on_completion = !settings.notify_on_completion,
                }
                self.session.changed();
                self.configure_tray();
                Ok(false)
            }
            HoverScroll => self.set_hover_scroll(!self.session.profile.settings.hover_scroll),
            Projects => self.project_menu(anchor),
            Hooks => self.hook_setup_menu(anchor),
            Sleep => self.sleep_menu(anchor),
            Services => self.services_menu(anchor),
            Selection => self.selection_menu(anchor),
            PreviousWindow => self.run_shortcut(hotkeys::PREVIOUS),
            Minimize => self.run_shortcut(hotkeys::MINIMIZE),
            Help => self.show_help(),
            ResetProfile => self.reset_profile(),
            ChooseLayout(name) => self.choose_workspace_layout(name),
            Layout(index) => self.run_layout_action(anchor, index),
            Capture(index) => self.run_capture_action(index),
            Display(index) => self.run_display_action(index, anchor),
            Style(index) => self.style_action(index),
        }
    }

    fn workspace_menu_items(&self) -> Vec<MenuItem<Action>> {
        use Action::*;
        use MenuItem::{Branch, Command};
        let label = |key| self.locale.get(key).to_owned();
        let item = |key, action| Command(label(key), true, action);
        let toggle = |key, checked, enabled, action| {
            let prefix = if checked { "✓ " } else { "" };
            Command(format!("{prefix}{}", label(key)), enabled, action)
        };

        let settings = &self.session.profile.settings;
        let active = settings.current();
        let tabs = settings.workspaces.iter().map(|tab| {
            Command(
                tab.name.clone(),
                tab.id != active.id,
                SelectTab(tab.id.clone()),
            )
        });
        let pending = self
            .session
            .profile
            .groups
            .panels
            .iter()
            .filter(|role| !self.session.live.contains_key(&role.id))
            .count();
        let workspaces = vec![
            item("Snapshots.Menu", Snapshots),
            item("MainWindowCommands.SaveGroups", SaveGroups),
            item(
                "MainWindowCommands.RestoreAvailableWindows",
                RestoreAvailable,
            ),
            Command(
                label("MainWindowCommands.PendingWindows").replace("{0}", &pending.to_string()),
                true,
                PendingWindows,
            ),
            toggle(
                "MainWindowCommands.RestoreOnStartup",
                settings.restore_groups,
                true,
                RestoreOnStartup,
            ),
            item(
                "MainWindowCommands.RenameCurrentTab",
                RenameTab(active.id.clone()),
            ),
            Branch(label("Surface.AllTabs"), tabs.collect()),
        ];

        let mut displays = self
            .display_actions()
            .enumerate()
            .map(|(index, (label, enabled))| Command(label, enabled, Display(index)));
        let kinds = LAYOUTS.iter().map(|(key, name)| {
            toggle(
                key,
                active.layout == *name,
                *name != "custom" || active.custom_layout.is_some(),
                ChooseLayout(name),
            )
        });
        let options = self
            .layout_actions()
            .enumerate()
            .map(|(index, (label, enabled))| Command(label, enabled, Layout(index)));
        let layouts = kinds.chain(options).chain(displays.next()).collect();

        let colors = (2..STYLE_ACTIONS.len()).map(|index| {
            let caption = label(STYLE_ACTIONS[index]);
            let caption = if index == 5 {
                format!("{caption} · {}", active.name)
            } else {
                caption
            };
            Command(caption, true, Style(index))
        });
        let mut view = vec![
            item(STYLE_ACTIONS[0], Style(0)),
            Branch(label("Surface.Colors"), colors.collect()),
            item(STYLE_ACTIONS[1], Style(1)),
            toggle(
                "MainWindowCommands.ScrollOnHover",
                settings.hover_scroll,
                true,
                HoverScroll,
            ),
        ];
        view.extend(displays);
        let mut capture = self
            .capture_actions()
            .into_iter()
            .enumerate()
            .map(|(index, (label, enabled))| Command(label, enabled, Capture(index)));
        let mut items: Vec<_> = capture.by_ref().take(4).collect();
        view.extend(capture.next());
        view.extend([
            toggle(
                "Workflow.AgentNotifications",
                settings.agent_notifications,
                self.agents.is_some(),
                Notifications,
            ),
            toggle(
                "Workflow.NotifyOnCompletion",
                settings.notify_on_completion,
                settings.agent_notifications,
                CompletionNotifications,
            ),
        ]);
        let selected = self.selected_panels(None).len();
        items.extend([
            Command(
                label("Workflow.PreviousWindow"),
                self.previous_panel().is_some(),
                PreviousWindow,
            ),
            item("Recovery.TerminalLayout", TerminalLayout),
            Branch(label("MainWindowCommands.Layout"), layouts),
            Branch(label("MainWindowCommands.Workspaces"), workspaces),
            item("MainWindowCommands.Projects", Projects),
            item("MainWindowCommands.AgentIntegrations", Hooks),
            item("AgentServices.Title", Services),
            Command(
                label("MainWindowCommands.Selection").replace("{0}", &selected.to_string()),
                !self.panes.is_empty() || selected > 0,
                Selection,
            ),
            Branch(label("MainWindowCommands.View"), view),
            item("Power.PreventSleep", Sleep),
        ]);
        items.extend(capture);
        items.extend([
            item("ProfileReset.Title", ResetProfile),
            item("MainWindowCommands.MinimizeGroup", Minimize),
            item("MainWindowCommands.Help", Help),
        ]);
        items
    }

    fn choose_workspace_layout(&mut self, layout: &str) -> io::Result<bool> {
        let id = self.session.profile.settings.selected_workspace.clone();
        let frame = self
            .session
            .checkpoint(self.locale.get("WorkspaceSession.LayoutProportions"));
        let Some(tab) = self.session.profile.settings.workspace_mut(&id) else {
            return Ok(false);
        };
        tab.layout = layout.to_owned();
        self.session.zoomed = None;
        self.session.changed();
        self.session.record(frame);
        self.scroll = 0;
        Ok(true)
    }
}
