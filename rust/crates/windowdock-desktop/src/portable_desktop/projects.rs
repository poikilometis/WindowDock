use std::{
    io,
    path::{Path, PathBuf},
};

use eframe::egui;
use windowdock_hook_setup::{HookAction, HookSetup, Provider};
use windowdock_l10n::Locale;
use windowdock_projects::{
    LaunchContext, ProjectCommand, ProjectProfile, ResumeChoice, prepare_launch, read_projects,
    start_launch_with_setup, write_projects,
};

use super::{accessibility, workspace::Session};

pub(super) struct Projects {
    executable: PathBuf,
    draft: Option<ProjectProfile>,
    provider: Provider,
    hook_folder: String,
    preview: Option<String>,
}

impl Projects {
    pub fn new(executable: PathBuf) -> Self {
        Self {
            executable,
            draft: None,
            provider: Provider::Claude,
            hook_folder: String::new(),
            preview: None,
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        locale: Locale,
        session: &mut Session,
    ) -> io::Result<()> {
        let mut projects = read_projects(&session.profile)?;
        let mut outcome = Ok(());
        ui.vertical(|ui| {
            if ui.button(locale.get("Platform.NewProject")).clicked() {
                let mut project =
                    ProjectProfile::new(session.profile.settings.selected_workspace.clone());
                project.name = locale.get("Platform.NewProject").into();
                project.commands.push(ProjectCommand::new());
                self.draft = Some(project);
            }
            for project in &projects {
                ui.push_id(&project.id, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(&project.name);
                        if accessibility::action(
                            ui,
                            locale.get("ProjectDialogs.Edit"),
                            &project.name,
                        )
                        .clicked()
                        {
                            self.draft = Some(project.clone());
                        }
                        for command in &project.commands {
                            let label = locale
                                .get("MainWindowCommands.Launch")
                                .replace("{0}", &command.name);
                            if accessibility::action(ui, &label, &project.name).clicked() {
                                outcome =
                                    self.launch(session, project, command, ResumeChoice::Normal);
                            }
                            if !command.resume_arguments.is_empty() {
                                let restore = locale.get("SessionDialogs.Restore");
                                let response = ui.button(restore);
                                accessibility::action_name(
                                    &response,
                                    restore,
                                    format_args!("{}, {}", command.name, project.name),
                                );
                                if response.clicked() {
                                    outcome = self.launch(
                                        session,
                                        project,
                                        command,
                                        ResumeChoice::Configured,
                                    );
                                }
                            }
                        }
                    })
                });
            }
            if let Some(mut draft) = self.draft.take() {
                let (save, cancel) = project_editor(ui, locale, &mut draft);
                if save {
                    projects.retain(|project| project.id != draft.id);
                    projects.push(draft);
                    outcome = write_projects(&mut session.profile, &projects)
                        .map_err(io::Error::other)
                        .and_then(|()| session.save());
                } else if !cancel {
                    self.draft = Some(draft);
                }
            }
            ui.separator();
            if let Err(error) = self.hooks(ui, locale, session.store.path()) {
                outcome = Err(error);
            }
        });
        outcome
    }

    fn launch(
        &self,
        session: &Session,
        project: &ProjectProfile,
        command: &ProjectCommand,
        choice: ResumeChoice,
    ) -> io::Result<()> {
        let mut context = LaunchContext::new(&self.executable, session.store.path())?;
        context.previous_windows = session
            .available
            .iter()
            .filter_map(|window| i64::try_from(window.id.0).ok())
            .collect();
        let saved = session.profile.groups.panels.iter().find(|panel| {
            panel.project_id.as_deref() == Some(&project.id)
                && panel.command_id.as_deref() == Some(&command.id)
        });
        let prepared = prepare_launch(project, command, &context, saved, choice)?;
        start_launch_with_setup(prepared, |provider, directory| {
            self.hook_setup(directory, session.store.path())?
                .apply(&[provider], HookAction::Install)
                .map(|_| ())
                .map_err(io::Error::other)
        })?;
        Ok(())
    }

    fn hook_setup(&self, directory: &Path, profile: &Path) -> io::Result<HookSetup> {
        HookSetup::new(directory, &self.executable, profile).map_err(io::Error::other)
    }

    fn hooks(&mut self, ui: &mut egui::Ui, locale: Locale, profile: &Path) -> io::Result<()> {
        let mut result = Ok(());
        ui.collapsing(locale.get("SessionDialogs.AgentIntegrations"), |ui| {
            let folder_label = locale.get("ProjectDialogs.WorkingFolder");
            accessibility::prompt(ui, &mut self.hook_folder, folder_label, f32::INFINITY);
            let provider = egui::ComboBox::from_id_salt("provider")
                .selected_text(self.provider.as_str())
                .show_ui(ui, |ui| {
                    for provider in Provider::ALL {
                        ui.selectable_value(&mut self.provider, provider, provider.as_str());
                    }
                });
            accessibility::name(&provider.response, locale.get("SessionDialogs.Agent"));
            ui.horizontal_wrapped(|ui| {
                for (key, action) in [
                    ("SessionDialogs.Preview", None),
                    ("SessionDialogs.SetUp", Some(HookAction::Install)),
                    ("SessionDialogs.RemoveSetup", Some(HookAction::Remove)),
                ] {
                    if ui
                        .add_enabled(
                            !self.hook_folder.trim().is_empty(),
                            egui::Button::new(locale.get(key)),
                        )
                        .clicked()
                    {
                        result = self
                            .hook_setup(Path::new(self.hook_folder.trim()), profile)
                            .and_then(|setup| {
                                if let Some(action) = action {
                                    setup
                                        .apply(&[self.provider], action)
                                        .map_err(io::Error::other)?;
                                } else {
                                    self.preview = Some(setup.callback_preview(self.provider));
                                }
                                Ok(())
                            });
                    }
                }
            });
            if let Some(preview) = &self.preview {
                let preview_field = ui.add(
                    egui::TextEdit::multiline(&mut preview.as_str())
                        .desired_rows(5)
                        .desired_width(f32::INFINITY)
                        .font(egui::TextStyle::Monospace),
                );
                accessibility::name(&preview_field, locale.get("SessionDialogs.Preview"));
                if ui.button(locale.get("Platform.Copy")).clicked() {
                    ui.ctx().copy_text(preview.clone());
                }
            }
        });
        result
    }
}

fn project_editor(ui: &mut egui::Ui, locale: Locale, project: &mut ProjectProfile) -> (bool, bool) {
    ui.group(|ui| {
        ui.heading(locale.get("ProjectDialogs.EditProject"));
        let project_name = ui.label(locale.get("ProjectModels.Project"));
        ui.text_edit_singleline(&mut project.name)
            .labelled_by(project_name.id);
        let mut remove = None;
        for (index, command) in project.commands.iter_mut().enumerate() {
            let id = command.id.clone();
            ui.push_id(id, |ui| {
                let command_name = ui.label(locale.get("ProjectDialogs.ProjectCommand"));
                ui.text_edit_singleline(&mut command.name)
                    .labelled_by(command_name.id);
                for (key, field) in [
                    ("ProjectDialogs.Program", &mut command.executable),
                    ("ProjectDialogs.Arguments", &mut command.arguments),
                    ("ProjectDialogs.WorkingFolder", &mut command.directory),
                    ("ProjectDialogs.TitlePattern", &mut command.title_pattern),
                    ("Workflow.ResumeArguments", &mut command.resume_arguments),
                ] {
                    let label = ui.label(locale.get(key));
                    ui.add(egui::TextEdit::singleline(field).desired_width(f32::INFINITY))
                        .labelled_by(label.id);
                }
                let hook = egui::ComboBox::from_id_salt("hook")
                    .selected_text(Provider::parse(&command.integration_id).map_or(
                        locale.get("ProjectDialogs.DoNotConfigure"),
                        Provider::as_str,
                    ))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut command.integration_id,
                            String::new(),
                            locale.get("ProjectDialogs.DoNotConfigure"),
                        );
                        for provider in Provider::ALL {
                            ui.selectable_value(
                                &mut command.integration_id,
                                provider.as_str().to_owned(),
                                provider.as_str(),
                            );
                        }
                    });
                accessibility::name(
                    &hook.response,
                    locale.get("ProjectDialogs.AutomaticHookSetup"),
                );
                if ui.button(locale.get("ProjectDialogs.Remove")).clicked() {
                    remove = Some(index);
                }
                ui.separator();
            });
        }
        if let Some(index) = remove {
            project.commands.remove(index);
        }
        if project.commands.len() < 64
            && ui.button(locale.get("ProjectDialogs.AddCommand")).clicked()
        {
            project.commands.push(ProjectCommand::new());
        }
        ui.horizontal_wrapped(|ui| {
            let save = ui.button(locale.get("Platform.Save")).clicked();
            let cancel = ui.button(locale.get("Platform.Cancel")).clicked();
            (save, cancel)
        })
        .inner
    })
    .inner
}
