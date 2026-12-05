use std::{cell::RefCell, io, mem::size_of_val, path::Path, ptr::copy_nonoverlapping};

use windowdock_agent::{Provider, current_ticks};
use windowdock_hook_setup::HookSetup;
use windowdock_profile::new_id;
use windows_sys::Win32::{
    Foundation::{GlobalFree, HWND},
    System::{
        DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
    },
};

use crate::desktop::{
    agent_tray::TrayAction,
    agents::{HookTest, TestMode, TestState, identities, same_project},
    dialogs::DialogTemplate,
    ui::wide,
    view::{Desktop, dialog_widgets as widgets},
};

#[cfg(test)]
mod tests;

const DESTINATION: u16 = 21;
const COPY_COMMAND: u16 = 22;
const WAIT_EVENT: u16 = 23;
const STATUS: u16 = 24;
const RECEIVED: u16 = 25;

impl Desktop {
    pub(super) fn hook_test_dialog(
        &mut self,
        owner: HWND,
        setup: &HookSetup,
        project: &Path,
        provider: Provider,
        suggested_panel: Option<&str>,
    ) -> io::Result<()> {
        let locale = self.locale;
        let previous = self
            .agents
            .as_ref()
            .and_then(|agents| agents.hook_test.as_ref())
            .filter(|test| test.provider == provider && same_project(&test.project, project));
        let choices = self
            .session
            .profile
            .groups
            .panels
            .iter()
            .filter(|panel| self.session.live.contains_key(&panel.id))
            .map(|panel| {
                (
                    panel.id.clone(),
                    diagnostic_caption(&panel.alias, &panel.title).to_owned(),
                )
            })
            .collect::<Vec<_>>();
        let detected = |test: &HookTest| {
            if !test.received {
                return String::new();
            }
            test.target
                .as_ref()
                .and_then(|target| choices.iter().find(|(id, _)| id == &target.panel_id))
                .map_or_else(
                    || locale.get("HookTest.Received").to_owned(),
                    |(_, caption)| {
                        locale
                            .get("HookTest.ReceivedWithPanel")
                            .replace("{0}", caption)
                    },
                )
        };
        let expected =
            suggested_panel.or_else(|| previous.and_then(|test| test.expected_panel.as_deref()));
        let selected = expected
            .and_then(|id| choices.iter().position(|(candidate, _)| id == candidate))
            .map_or(0, |index| index + 1);
        let title = format!("{} · {}", locale.get("HookTest.Title"), provider.name());
        let mut template = DialogTemplate::new(&title, [466, 155]);
        widgets::label(
            &mut template,
            [10, 10, 444, 14],
            &project.display().to_string(),
        );
        widgets::label(
            &mut template,
            [10, 30, 124, 13],
            locale.get("SessionDialogs.SelectAPanel"),
        );
        widgets::combo(&mut template, DESTINATION, [136, 28, 320, 130]);
        widgets::label(
            &mut template,
            [10, 50, 444, 35],
            locale.get("HookTest.TerminalHelp"),
        );
        template.item(0x82, STATUS, [10, 94, 444, 14], 0, "");
        template.item(0x82, RECEIVED, [10, 110, 444, 14], 0, "");
        widgets::button(
            &mut template,
            COPY_COMMAND,
            [10, 128, 145, 17],
            locale.get("HookTest.CopyCommand"),
        );
        widgets::button(
            &mut template,
            WAIT_EVENT,
            [164, 128, 145, 17],
            locale.get("HookTest.ObserveAgent"),
        );
        widgets::button(
            &mut template,
            widgets::CANCEL,
            [370, 128, 86, 17],
            locale.get("BasicDialogs.Close"),
        );
        let attempt = RefCell::new(None);
        widgets::show(owner, template, &|dialog, event| match event {
            widgets::Event::Init => {
                dialog.options(
                    DESTINATION,
                    std::iter::once(locale.get("HookTest.DetectWindow"))
                        .chain(choices.iter().map(|(_, label)| label.as_str())),
                    selected,
                );
                if let Some(previous) = previous {
                    dialog.set_text(STATUS, locale.get(previous.state.label()));
                    dialog.set_text(RECEIVED, &detected(previous));
                }
            }
            widgets::Event::Command {
                id: id @ (COPY_COMMAND | WAIT_EVENT),
                ..
            } => {
                match setup.verification_command(provider) {
                    Ok(Some(_)) => {}
                    Ok(None) => {
                        dialog.set_text(
                            STATUS,
                            &locale
                                .get("HookTest.NoConfiguredHook")
                                .replace("{0}", provider.name()),
                        );
                        return;
                    }
                    Err(error) => {
                        dialog.set_text(STATUS, &error.to_string());
                        return;
                    }
                }
                let expected_panel = dialog
                    .choice(DESTINATION)
                    .and_then(|index| choices.get(index.checked_sub(1)?).map(|(id, _)| id.clone()));
                let mode = if id == COPY_COMMAND {
                    TestMode::Command
                } else {
                    TestMode::Live
                };
                let token = new_id();
                if mode == TestMode::Command {
                    let copied = setup
                        .verification_terminal_command(provider, &token)
                        .is_ok_and(|command| copy_command(dialog.hwnd(), &command));
                    if !copied {
                        dialog.set_text(STATUS, locale.get("HookTest.ClipboardUnavailable"));
                        return;
                    }
                }
                *attempt.borrow_mut() = Some(HookTest::new(
                    token,
                    provider,
                    project.to_path_buf(),
                    expected_panel,
                    mode,
                    current_ticks(),
                ));
                dialog.done();
            }
            _ => {}
        })?;
        if let Some(attempt) = attempt.into_inner()
            && let Some(agents) = &mut self.agents
        {
            agents.hook_test = Some(attempt);
            self.show_hook_test_status();
        }
        Ok(())
    }

    pub(in crate::desktop::view) fn refresh_hook_test(&mut self, previous: Option<TestState>) {
        let Some(test) = self
            .agents
            .as_ref()
            .and_then(|agents| agents.hook_test.as_ref())
        else {
            return;
        };
        if test.state == TestState::Matched {
            let Some(target) = &test.target else {
                return;
            };
            let panel = self
                .session
                .profile
                .groups
                .panels
                .iter()
                .find(|panel| panel.id == target.panel_id);
            let caption = panel.map_or("", |panel| diagnostic_caption(&panel.alias, &panel.title));
            let next = if let Some(tray) = &mut self.tray {
                let message = self
                    .locale
                    .get("HookTest.Notification")
                    .replace("{0}", caption);
                if tray.notify(TrayAction::HookTest(test.id.clone()), &message) {
                    TestState::NotificationSent
                } else {
                    TestState::NotificationRejected
                }
            } else {
                TestState::NotificationsOff
            };
            let id = test.id.clone();
            self.set_hook_test_state(&id, next);
        } else if previous != Some(test.state) {
            self.show_hook_test_status();
        }
    }

    pub(in crate::desktop::view) fn open_hook_test_notification(&mut self, id: &str) {
        let target = self
            .agents
            .as_ref()
            .and_then(|agents| agents.hook_test.as_ref())
            .filter(|test| test.id == id && test.state == TestState::NotificationSent)
            .and_then(|test| test.target.clone());
        let Some(target) = target else {
            return;
        };
        if !identities(&self.session)
            .iter()
            .any(|panel| panel.live && panel.id == target.panel_id && panel.window == target.window)
        {
            self.set_hook_test_state(id, TestState::TargetUnavailable);
            return;
        }
        self.focus_hook_test_panel(
            &target.panel_id,
            target.session_key.as_deref().unwrap_or(""),
            id,
        );
    }

    pub(in crate::desktop::view) fn set_hook_test_state(&mut self, id: &str, state: TestState) {
        if let Some(test) = self
            .agents
            .as_mut()
            .and_then(|agents| agents.hook_test.as_mut())
            .filter(|test| test.id == id)
        {
            test.state = state;
            self.show_hook_test_status();
        }
    }

    fn show_hook_test_status(&mut self) {
        if let Some(test) = self
            .agents
            .as_ref()
            .and_then(|agents| agents.hook_test.as_ref())
        {
            self.set_status(
                self.locale
                    .get("HookTest.Status")
                    .replace("{0}", test.provider.name())
                    .replace("{1}", self.locale.get(test.state.label())),
            );
        }
    }
}

fn diagnostic_caption<'a>(alias: &'a str, title: &'a str) -> &'a str {
    if alias.is_empty() { title } else { alias }
}

fn copy_command(owner: HWND, command: &str) -> bool {
    const CF_UNICODETEXT: u32 = 13;
    let text = wide(command);
    // SAFETY: The buffer is copied to a movable global memory block and contains a trailing
    // UTF-16 NUL. The modal HWND is owned by this thread. Ownership passes to the clipboard
    // only when SetClipboardData succeeds; all other paths free the allocation here.
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, size_of_val(text.as_slice()));
        if memory.is_null() {
            return false;
        }
        let units = GlobalLock(memory).cast::<u16>();
        if units.is_null() {
            GlobalFree(memory);
            return false;
        }
        copy_nonoverlapping(text.as_ptr(), units, text.len());
        GlobalUnlock(memory);
        let mut copied = false;
        if OpenClipboard(owner) != 0 {
            copied = EmptyClipboard() != 0 && !SetClipboardData(CF_UNICODETEXT, memory).is_null();
            CloseClipboard();
        }
        if !copied {
            GlobalFree(memory);
        }
        copied
    }
}
