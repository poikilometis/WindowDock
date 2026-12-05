use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap},
    env, io,
    time::Duration,
};

use eframe::egui;
use windowdock_agent::AgentServer;
use windowdock_l10n::Locale;
use windowdock_platform::{Backend, Capabilities, Hotkey, Permission, Rect, WindowId};

use crate::{LaunchOptions, unix_cli};

mod accessibility;
mod agents;
mod context;
mod fonts;
mod projects;
mod workspace;

use agents::Agents;
use context::ContextWorker;
use projects::Projects;
use workspace::Session;

pub(super) fn connect() -> io::Result<Box<dyn Backend>> {
    #[cfg(target_os = "linux")]
    {
        windowdock_linux::connect()
    }
    #[cfg(target_os = "macos")]
    {
        windowdock_macos::connect()
    }
}

pub(super) fn run(options: LaunchOptions) -> io::Result<()> {
    let language = options
        .language
        .or_else(|| env::var("WINDOWDOCK_LANGUAGE").ok());
    let locale = language
        .as_deref()
        .map_or_else(os_locale, Locale::from_name);
    let store = unix_cli::profile_store(options.profile)?
        .with_default_workspace(locale.get("Models.Agents"));
    let executable = env::current_exe()?;
    let install = unix_cli::install_dir(&executable)?.to_owned();
    let agent_servers = AgentServer::bind_parallel(&install, store.path())?;
    store.apply_pending_reset().map_err(io::Error::other)?;
    let loaded = store.load().map_err(io::Error::other)?;
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("io.github.poikilometis.WindowDock")
            .with_inner_size([850.0, 550.0])
            .with_min_inner_size([480.0, 300.0]),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "WindowDock",
        native,
        Box::new(move |creation| {
            fonts::configure(&creation.egui_ctx, locale);
            let (backend, connection_error) = match connect() {
                Ok(backend) => (Some(backend), None),
                Err(error) => (None, Some(error.to_string())),
            };
            let agents = Agents::start(agent_servers, store.path(), creation.egui_ctx.clone())?;
            let mut session = Session::new(store, loaded.profile, backend);
            let mut status =
                connection_error.or_else(|| session.refresh().err().map(|error| error.to_string()));
            let mcp = if session.profile.settings.workspace_mcp_enabled {
                match ContextWorker::start(&install, session.store.path()) {
                    Ok(worker) => Some(worker),
                    Err(error) => {
                        status = Some(error.to_string());
                        None
                    }
                }
            } else {
                None
            };
            Ok(Box::new(Desktop {
                area: session.area(),
                session,
                agents,
                projects: Projects::new(executable),
                install,
                mcp,
                locale,
                status,
                filter: String::new(),
                selection: BTreeSet::new(),
                tab_name: String::new(),
                relink: None,
                active: Page::Workspace,
                hotkey: false,
            }))
        }),
    )
    .map_err(|error| io::Error::other(error.to_string()))
}

pub(super) fn os_locale() -> Locale {
    let name = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .into_iter()
        .find_map(|key| {
            env::var(key)
                .ok()
                .filter(|value| !value.is_empty() && value != "C" && value != "C.UTF-8")
        });
    #[cfg(target_os = "macos")]
    let name = name.or_else(windowdock_macos::display_locale);
    name.as_deref().map_or_else(Locale::default, |value| {
        Locale::from_name(value.split(['.', '@']).next().unwrap_or(value))
    })
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
enum Page {
    Workspace,
    Projects,
    Agents,
    Diagnostics,
}

struct Desktop {
    session: Session,
    agents: Agents,
    projects: Projects,
    install: std::path::PathBuf,
    mcp: Option<ContextWorker>,
    locale: Locale,
    status: Option<String>,
    filter: String,
    selection: BTreeSet<WindowId>,
    tab_name: String,
    relink: Option<String>,
    area: Rect,
    active: Page,
    hotkey: bool,
}

impl Desktop {
    fn outcome(&mut self, result: io::Result<()>) {
        self.status = result.err().map(|error| error.to_string());
    }

    fn capabilities(&self) -> Capabilities {
        self.session
            .backend
            .as_ref()
            .map_or_else(Capabilities::default, |backend| backend.capabilities())
    }

    fn refresh(&mut self) {
        if self.session.backend.is_none() {
            match connect() {
                Ok(backend) => self.session.backend = Some(backend),
                Err(error) => {
                    self.status = Some(error.to_string());
                    return;
                }
            }
        }
        let outcome = self.session.refresh();
        self.outcome(outcome);
    }

    fn select_tab(&mut self, id: &str) {
        if self.session.profile.settings.selected_workspace == id {
            return;
        }
        let outcome = self.session.restore_all().and_then(|()| {
            self.session.profile.settings.select_workspace(id);
            self.area = self.session.area();
            self.session.save()
        });
        self.outcome(outcome);
    }

    fn navigation(&mut self, ui: &mut egui::Ui) {
        let locale = self.locale;
        ui.horizontal_wrapped(|ui| {
            ui.strong("WindowDock");
            ui.separator();
            for (page, key) in [
                (Page::Workspace, "MainWindowCommands.Workspaces"),
                (Page::Projects, "MainWindowCommands.Projects"),
                (Page::Agents, "Workflow.AgentActivity"),
                (Page::Diagnostics, "ProfileReset.Diagnostics"),
            ] {
                if ui
                    .selectable_label(self.active == page, locale.get(key))
                    .clicked()
                {
                    self.active = page;
                }
            }
            if let Some(backend) = self.session.backend.as_mut()
                && backend.permission() == Permission::Required
                && ui
                    .button(locale.get("Platform.RequestAccessibility"))
                    .clicked()
            {
                let result = backend.request_permission();
                self.outcome(result);
            }
        });
        ui.separator();
    }

    fn workspace(&mut self, ui: &mut egui::Ui) {
        self.tabs(ui);
        self.layout_controls(ui);
        ui.separator();
        ui.columns(2, |columns| {
            self.window_picker(&mut columns[0]);
            self.panels(&mut columns[1]);
        });
    }

    fn tabs(&mut self, ui: &mut egui::Ui) {
        let locale = self.locale;
        let selected = self.session.profile.settings.selected_workspace.clone();
        let tabs: Vec<_> = self
            .session
            .profile
            .settings
            .workspaces
            .iter()
            .map(|workspace| (workspace.id.clone(), workspace.name.clone()))
            .collect();
        ui.horizontal_wrapped(|ui| {
            for (id, name) in &tabs {
                let tab = ui
                    .push_id(id, |ui| ui.selectable_label(*id == selected, name))
                    .inner;
                if tab.clicked() {
                    self.select_tab(id);
                    self.tab_name.clear();
                    self.relink = None;
                }
            }
            let new_tab = ui
                .button("+")
                .on_hover_text(locale.get("WorkspaceSession.NewTab"));
            accessibility::name(&new_tab, locale.get("WorkspaceSession.NewTab"));
            if new_tab.clicked() {
                let name = format!("{} {}", locale.get("Models.Tab"), tabs.len() + 1);
                let id = self.session.profile.settings.new_workspace(name).id.clone();
                self.select_tab(&id);
            }
        });
        ui.horizontal_wrapped(|ui| {
            let rename_label = locale.get("MainWindowCommands.RenameTab");
            accessibility::prompt(ui, &mut self.tab_name, rename_label, 140.0);
            if ui
                .add_enabled(
                    !self.tab_name.trim().is_empty(),
                    egui::Button::new(locale.get("MainWindowCommands.RenameTab")),
                )
                .clicked()
            {
                if let Some(tab) = self.session.profile.settings.workspace_mut(&selected) {
                    tab.name = std::mem::take(&mut self.tab_name);
                    tab.normalize();
                }
                let outcome = self.session.save();
                self.outcome(outcome);
            }
            if tabs.len() > 1
                && self.session.members(&selected).next().is_none()
                && ui
                    .button(locale.get("MainWindowCommands.CloseTab"))
                    .clicked()
            {
                self.session
                    .profile
                    .settings
                    .workspaces
                    .retain(|tab| tab.id != selected);
                if let Some(next) = self.session.profile.settings.workspaces.first() {
                    let id = next.id.clone();
                    self.select_tab(&id);
                }
            }
        });
    }

    fn layout_controls(&mut self, ui: &mut egui::Ui) {
        let locale = self.locale;
        let capabilities = self.capabilities();
        let current = self.session.profile.settings.current().clone();
        let mut mode = current.layout.clone();
        ui.horizontal_wrapped(|ui| {
            let layout = egui::ComboBox::from_id_salt("layout")
                .selected_text(locale.get(layout_label(&mode)))
                .show_ui(ui, |ui| {
                    for variant in ["grid", "master", "dual", "adaptive", "stack", "custom"] {
                        if variant != "custom" || current.custom_layout.is_some() {
                            ui.selectable_value(
                                &mut mode,
                                variant.into(),
                                locale.get(layout_label(variant)),
                            );
                        }
                    }
                });
            accessibility::name(&layout.response, locale.get("MainWindowCommands.Layout"));
            if mode != current.layout {
                if let Some(tab) = self.session.profile.settings.workspace_mut(&current.id) {
                    tab.layout = mode;
                }
                let outcome = self.session.save();
                self.outcome(outcome);
            }
            if ui
                .add_enabled(
                    capabilities.arrange,
                    egui::Button::new(locale.get("Platform.Arrange")),
                )
                .clicked()
            {
                let outcome = self.session.apply(self.area, false, None);
                self.outcome(outcome);
            }
            if capabilities.dock && ui.button(locale.get("Platform.DockBoard")).clicked() {
                let outcome = self.session.apply(self.area, true, None);
                self.outcome(outcome);
            }
            if ui
                .button(locale.get("PanelCard.ReturnWindowToDesktop"))
                .clicked()
            {
                let outcome = self.session.restore_all();
                self.outcome(outcome);
            }
        });
        ui.collapsing(locale.get("Platform.LayoutArea"), |ui| {
            ui.horizontal_wrapped(|ui| {
                let x = ui.add(
                    egui::DragValue::new(&mut self.area.x)
                        .prefix("X ")
                        .range(-32_768..=32_768),
                );
                let y = ui.add(
                    egui::DragValue::new(&mut self.area.y)
                        .prefix("Y ")
                        .range(-32_768..=32_768),
                );
                let width = ui.add(
                    egui::DragValue::new(&mut self.area.width)
                        .prefix("↔ ")
                        .range(200..=16_384),
                );
                let height = ui.add(
                    egui::DragValue::new(&mut self.area.height)
                        .prefix("↕ ")
                        .range(180..=16_384),
                );
                for (response, key) in [
                    (&x, "Platform.LayoutX"),
                    (&y, "Platform.LayoutY"),
                    (&width, "Platform.LayoutWidth"),
                    (&height, "Platform.LayoutHeight"),
                ] {
                    accessibility::name(response, locale.get(key));
                }
            });
        });
    }

    fn window_picker(&mut self, ui: &mut egui::Ui) {
        let locale = self.locale;
        ui.horizontal_wrapped(|ui| {
            ui.strong(locale.get("MainWindow.AddWindows"));
            if ui.button(locale.get("AgentServices.Refresh")).clicked() {
                self.refresh();
            }
        });
        let find_label = locale.get("MainWindowCommands.FindWindow");
        accessibility::prompt(ui, &mut self.filter, find_label, f32::INFINITY);
        let query = self.filter.to_lowercase();
        let rows: Vec<_> = self
            .session
            .available
            .iter()
            .filter(|window| {
                !self.session.is_linked(window.id) && window.title.to_lowercase().contains(&query)
            })
            .map(|window| (window.id, window.title.clone(), window.visible))
            .collect();
        ui.horizontal_wrapped(|ui| {
            if ui.button(locale.get("Platform.AllVisible")).clicked() {
                self.selection
                    .extend(rows.iter().filter(|row| row.2).map(|row| row.0));
            }
            if ui
                .button(locale.get("MainWindowCommands.ClearSelection"))
                .clicked()
            {
                self.selection.clear();
            }
        });
        for (id, title, _) in rows {
            let chosen = self.selection.contains(&id);
            let window = ui
                .push_id(id, |ui| ui.selectable_label(chosen, title))
                .inner;
            if window.clicked() {
                if chosen {
                    self.selection.remove(&id);
                } else {
                    self.selection.insert(id);
                }
            }
        }
        let button = if self.relink.is_some() {
            "SessionDialogs.Link"
        } else {
            "MainWindow.AddWindowsToThisTab"
        };
        let enabled = if self.relink.is_some() {
            self.selection.len() == 1
        } else {
            !self.selection.is_empty()
        };
        if ui
            .add_enabled(enabled, egui::Button::new(locale.get(button)))
            .clicked()
        {
            let outcome = if let Some(panel) = &self.relink {
                self.session
                    .attach_pending(panel, *self.selection.first().expect("one selected window"))
            } else {
                self.session.add_selected(&self.selection)
            };
            if outcome.is_ok() {
                self.selection.clear();
                self.relink = None;
            }
            self.outcome(outcome);
        }
    }

    fn panels(&mut self, ui: &mut egui::Ui) {
        fn panel_title(panel: &windowdock_profile::SavedPanel) -> &str {
            if panel.alias.is_empty() {
                &panel.title
            } else {
                &panel.alias
            }
        }
        let locale = self.locale;
        let workspace = self.session.profile.settings.current().clone();
        let mut panels: Vec<_> = self.session.members(&workspace.id).cloned().collect();
        panels.sort_by_key(|panel| panel.order);
        let mut title_counts = HashMap::new();
        for panel in &panels {
            *title_counts.entry(panel_title(panel)).or_insert(0_usize) += 1;
        }
        let targets: Vec<_> = self
            .session
            .profile
            .settings
            .workspaces
            .iter()
            .filter(|tab| tab.id != workspace.id)
            .map(|tab| (tab.id.clone(), tab.name.clone()))
            .collect();
        ui.strong(&workspace.name);
        let capabilities = self.capabilities();
        for (index, panel) in panels.iter().enumerate() {
            ui.push_id(&panel.id, |ui| {
                let live = self.session.linked.contains_key(&panel.id);
                let title = panel_title(panel);
                let target = if title_counts[title] > 1 {
                    Cow::Owned(format!("{title} ({})", index + 1))
                } else {
                    Cow::Borrowed(title)
                };
                ui.label(egui::RichText::new(title).strong());
                if let Some(activity) = self.agents.activity.panel(&panel.id) {
                    ui.small(agents::status_text(locale, activity.status));
                }
                ui.horizontal_wrapped(|ui| {
                    if live {
                        let label = locale.get("Workflow.Open");
                        let open = ui.add_enabled(capabilities.focus, egui::Button::new(label));
                        accessibility::action_name(&open, label, &target);
                        if open.clicked() {
                            let outcome = self.session.focus(&panel.id);
                            self.outcome(outcome);
                        }
                        if capabilities.arrange
                            && accessibility::action(
                                ui,
                                locale.get("MainWindowCommands.Zoom"),
                                &target,
                            )
                            .clicked()
                        {
                            let outcome = self.session.apply(self.area, false, Some(&panel.id));
                            self.outcome(outcome);
                        }
                    } else {
                        ui.small(locale.get("SessionDialogs.PendingWindows"));
                        if accessibility::action(ui, locale.get("SessionDialogs.Link"), &target)
                            .clicked()
                        {
                            self.relink = Some(panel.id.clone());
                            self.selection.clear();
                        }
                    }
                    if !targets.is_empty() {
                        let label = locale.get("MainWindowCommands.MoveToTab");
                        let menu = ui.menu_button(label, |ui| {
                            for (id, name) in &targets {
                                if ui.button(name).clicked() {
                                    let outcome = self.session.move_panel(&panel.id, id);
                                    self.outcome(outcome);
                                    ui.close();
                                }
                            }
                        });
                        accessibility::action_name(&menu.response, label, &target);
                    }
                    if live && capabilities.transparency {
                        let label = locale.get("Platform.Opacity");
                        let menu = ui.menu_button(label, |ui| {
                            for percent in [100, 85, 65, 45] {
                                if ui.button(format!("{percent}%")).clicked() {
                                    let outcome = self.session.opacity(&panel.id, percent);
                                    self.outcome(outcome);
                                    ui.close();
                                }
                            }
                        });
                        accessibility::action_name(&menu.response, label, &target);
                    }
                    if accessibility::action(ui, locale.get("ProjectDialogs.Remove"), &target)
                        .clicked()
                    {
                        let outcome = self.session.remove(&panel.id);
                        self.outcome(outcome);
                    }
                });
                ui.separator();
            });
        }
    }

    fn diagnostics(&mut self, ui: &mut egui::Ui) {
        let locale = self.locale;
        let caps = self.capabilities();
        let backend = self.session.backend.as_ref();
        if let Some(backend) = backend {
            ui.heading(backend.name());
        } else {
            ui.weak(locale.get("RecoveryReport.Unavailable"));
        }
        if ui.button(locale.get("AgentServices.Refresh")).clicked() {
            self.refresh();
        }
        if caps.hotkeys {
            let mut enabled = self.hotkey;
            if ui
                .checkbox(&mut enabled, locale.get("MainWindow.AddWindowsCtrlAltA"))
                .changed()
                && let Some(backend) = self.session.backend.as_mut()
            {
                let result = if enabled {
                    backend.register_hotkey(Hotkey {
                        id: 1,
                        key: 'a',
                        control: true,
                        alt: true,
                        shift: false,
                        super_key: false,
                    })
                } else {
                    backend.unregister_hotkey(1)
                };
                if result.is_ok() {
                    self.hotkey = enabled;
                }
                self.outcome(result);
            }
        }
        egui::Grid::new("capabilities")
            .striped(true)
            .show(ui, |ui| {
                for (key, supported) in [
                    ("MainWindow.AddWindows", caps.discover),
                    ("Platform.DockBoard", caps.dock),
                    ("Platform.Arrange", caps.arrange),
                    ("Workflow.Open", caps.focus),
                    ("MainWindowCommands.ScrollOnHover", caps.scroll),
                    ("Platform.Clip", caps.clip),
                    ("Platform.Opacity", caps.transparency),
                    ("Workflow.Shortcut", caps.hotkeys),
                    ("SessionDialogs.Restore", caps.restore),
                ] {
                    ui.label(locale.get(key));
                    ui.label(locale.get(if supported {
                        "Platform.Supported"
                    } else {
                        "Platform.Unavailable"
                    }));
                    ui.end_row();
                }
            });
        if ui.button(locale.get("Platform.CopyDiagnostics")).clicked() {
            ui.ctx().copy_text(
                serde_json::json!({
                    "version": env!("CARGO_PKG_VERSION"),
                    "os": env::consts::OS,
                    "architecture": env::consts::ARCH,
                    "backend": self.session.backend.as_ref().map(|backend| backend.name()),
                    "permission": self.session.backend.as_ref().map(|backend| backend.permission()),
                    "capabilities": caps,
                })
                .to_string(),
            );
        }
        ui.separator();
        let mut enabled = self.mcp.is_some();
        ui.horizontal_wrapped(|ui| {
            if ui
                .checkbox(&mut enabled, locale.get("AgentServices.McpEnable"))
                .changed()
            {
                let result = if enabled {
                    ContextWorker::start(&self.install, self.session.store.path()).map(Some)
                } else {
                    Ok(None)
                };
                let outcome = result.and_then(|worker| {
                    let previous = self.session.profile.settings.workspace_mcp_enabled;
                    self.session.profile.settings.workspace_mcp_enabled = enabled;
                    match self.session.save() {
                        Ok(()) => {
                            self.mcp = worker;
                            Ok(())
                        }
                        Err(error) => {
                            self.session.profile.settings.workspace_mcp_enabled = previous;
                            Err(error)
                        }
                    }
                });
                self.outcome(outcome);
            }
            if self.mcp.is_some() && ui.button(locale.get("AgentServices.McpConfig")).clicked() {
                let outcome = env::current_exe().and_then(|executable| {
                    windowdock_services::mcp::vscode_configuration(
                        &executable,
                        self.session.store.path(),
                    )
                });
                match outcome {
                    Ok(config) => ui.ctx().copy_text(config),
                    Err(error) => self.status = Some(error.to_string()),
                }
            }
        });
    }
}

fn layout_label(mode: &str) -> &'static str {
    match mode {
        "master" => "MainWindowCommands.MainWindowOnTheLeft",
        "dual" => "MainWindowCommands.TwoMainWindowsOnTop",
        "adaptive" => "Workflow.Adaptive",
        "stack" => "Workflow.Stack",
        "custom" => "Platform.CustomLayout",
        _ => "MainWindowCommands.Grid",
    }
}

impl eframe::App for Desktop {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        if ui.ctx().input(|input| input.viewport().close_requested())
            && let Err(error) = self.session.restore_all()
        {
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.status = Some(error.to_string());
        }
        if let Some(backend) = self.session.backend.as_mut()
            && (self.hotkey || backend.dock_host_open())
            && let Err(error) = backend.poll_events()
        {
            self.status = Some(error.to_string());
        }
        if self.hotkey
            && let Some(backend) = self.session.backend.as_mut()
        {
            match backend.poll_hotkeys() {
                Ok(keys) if keys.contains(&1) => {
                    let result = self.session.capture_active();
                    self.outcome(result);
                }
                Err(error) => self.status = Some(error.to_string()),
                _ => {}
            }
        }
        match self.agents.poll(&self.session) {
            Ok(true) => ui.ctx().request_repaint(),
            Ok(false) => {}
            Err(error) => self.status = Some(error.to_string()),
        }
        if let Some(worker) = &mut self.mcp {
            worker.update(&self.session, &self.agents.activity, self.agents.generation);
        }
        self.navigation(ui);
        if let Some(message) = &self.status {
            ui.colored_label(ui.visuals().error_fg_color, message);
        }
        egui::ScrollArea::vertical()
            .id_salt(self.active)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                match self.active {
                    Page::Workspace => self.workspace(ui),
                    Page::Projects => {
                        if let Err(error) = self.projects.show(ui, self.locale, &mut self.session) {
                            self.status = Some(error.to_string());
                        }
                    }
                    Page::Agents => {
                        if let Err(error) = self.agents.show(ui, self.locale, &mut self.session) {
                            self.status = Some(error.to_string());
                        }
                    }
                    Page::Diagnostics => self.diagnostics(ui),
                }
                accessibility::reveal_focus(ui);
            });
        if self.hotkey
            || self
                .session
                .backend
                .as_ref()
                .is_some_and(|backend| backend.dock_host_open())
        {
            ui.ctx().request_repaint_after(Duration::from_millis(250));
        }
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        let _ = self.session.restore_all();
    }
}
