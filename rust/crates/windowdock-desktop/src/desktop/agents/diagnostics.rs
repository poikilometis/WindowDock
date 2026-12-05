use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use windowdock_agent::{AgentSignal, PanelIdentity, Provider, Status, TestStep, WindowIdentity};
use windows_sys::Win32::Globalization::{CSTR_EQUAL, CompareStringOrdinal};

const START_DEADLINE: Duration = Duration::from_secs(120);
const CALLBACK_DEADLINE: Duration = Duration::from_secs(12);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::desktop) enum TestMode {
    Command,
    Live,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::desktop) enum TestState {
    WaitingForCommand,
    WaitingForAgent,
    CommandStarted,
    CallbackMissing,
    NoEvent,
    ExecutionFailed,
    NoPanel,
    WrongPanel,
    Matched,
    NotificationsOff,
    NotificationRejected,
    NotificationSent,
    TargetUnavailable,
    TargetOpened,
    TerminalTargetUnavailable,
}

impl TestState {
    pub fn label(self) -> &'static str {
        match self {
            Self::WaitingForCommand => "HookTest.WaitingForCommand",
            Self::WaitingForAgent => "HookTest.WaitingForAgent",
            Self::CommandStarted => "HookTest.CommandStarted",
            Self::CallbackMissing => "HookTest.CallbackMissing",
            Self::NoEvent => "HookTest.NoEvent",
            Self::ExecutionFailed => "HookTest.ExecutionFailed",
            Self::NoPanel => "HookTest.NoPanel",
            Self::WrongPanel => "HookTest.WrongPanel",
            Self::Matched => "HookTest.Received",
            Self::NotificationsOff => "HookTest.NotificationsOff",
            Self::NotificationRejected => "HookTest.NotificationRejected",
            Self::NotificationSent => "HookTest.NotificationSent",
            Self::TargetUnavailable => "HookTest.TargetUnavailable",
            Self::TargetOpened => "HookTest.TargetOpened",
            Self::TerminalTargetUnavailable => "HookTest.TerminalTargetUnavailable",
        }
    }
}

#[derive(Clone)]
pub(in crate::desktop) struct TestTarget {
    pub panel_id: String,
    pub window: WindowIdentity,
    pub session_key: Option<String>,
}

pub(in crate::desktop) struct HookTest {
    pub id: String,
    pub provider: Provider,
    pub project: PathBuf,
    pub expected_panel: Option<String>,
    pub target: Option<TestTarget>,
    pub state: TestState,
    pub received: bool,
    mode: TestMode,
    started: i64,
    until: Instant,
}

impl HookTest {
    pub fn new(
        id: String,
        provider: Provider,
        project: PathBuf,
        expected_panel: Option<String>,
        mode: TestMode,
        started: i64,
    ) -> Self {
        Self {
            id,
            provider,
            project,
            expected_panel,
            target: None,
            state: if mode == TestMode::Command {
                TestState::WaitingForCommand
            } else {
                TestState::WaitingForAgent
            },
            received: false,
            mode,
            started,
            until: Instant::now() + START_DEADLINE,
        }
    }

    fn matches(&self, signal: &AgentSignal) -> bool {
        signal.provider == Some(self.provider)
            && signal.event_utc_ticks >= self.started
            && Instant::now() <= self.until
            && signal
                .directory
                .as_deref()
                .is_some_and(|path| is_within(&self.project, Path::new(path)))
    }

    pub(super) fn receive_probe(
        &mut self,
        signal: &AgentSignal,
        resolve: impl FnOnce() -> Option<TestTarget>,
    ) -> bool {
        if self.mode != TestMode::Command
            || signal.status != Status::Probe
            || signal.test_id.as_ref() != Some(&self.id)
            || !self.matches(signal)
        {
            return false;
        }
        match (self.state, signal.test_step) {
            (TestState::WaitingForCommand, Some(TestStep::Started)) => {
                self.until = Instant::now() + CALLBACK_DEADLINE;
                self.state = TestState::CommandStarted;
            }
            (TestState::CommandStarted, Some(TestStep::Callback)) => self.receive(resolve()),
            (TestState::CommandStarted, Some(TestStep::Finished)) => {
                self.state = TestState::CallbackMissing;
            }
            (TestState::CommandStarted, Some(TestStep::Failed)) => {
                self.state = TestState::ExecutionFailed;
            }
            (_, Some(TestStep::Finished | TestStep::Failed)) if self.received => {}
            _ => return false,
        }
        true
    }

    pub(super) fn receive_live(&mut self, signal: &AgentSignal, panel: Option<&PanelIdentity<'_>>) {
        if self.state != TestState::WaitingForAgent
            || signal.status == Status::Probe
            || !self.matches(signal)
            || panel.is_some_and(|panel| {
                self.expected_panel
                    .as_deref()
                    .is_some_and(|expected| expected != panel.id)
            })
        {
            return;
        }
        self.receive(panel.map(|panel| target(panel, signal)));
    }

    fn receive(&mut self, matched: Option<TestTarget>) {
        self.received = true;
        self.state = match &matched {
            None => TestState::NoPanel,
            Some(target)
                if self
                    .expected_panel
                    .as_ref()
                    .is_some_and(|expected| expected != &target.panel_id) =>
            {
                TestState::WrongPanel
            }
            Some(_) => TestState::Matched,
        };
        self.target = matched;
    }

    pub(super) fn poll_timeout(&mut self) {
        if Instant::now() < self.until {
            return;
        }
        self.state = match self.state {
            TestState::WaitingForAgent | TestState::WaitingForCommand => TestState::NoEvent,
            TestState::CommandStarted => TestState::CallbackMissing,
            state => state,
        };
    }
}

pub(super) fn target(panel: &PanelIdentity<'_>, signal: &AgentSignal) -> TestTarget {
    TestTarget {
        panel_id: panel.id.to_owned(),
        window: panel.window,
        session_key: signal.session_key.clone(),
    }
}

pub(in crate::desktop) fn same_project(first: &Path, second: &Path) -> bool {
    is_within(first, second) && is_within(second, first)
}

fn is_within(parent: &Path, candidate: &Path) -> bool {
    use std::{
        os::windows::ffi::OsStrExt as _,
        path::{Component, Prefix},
    };

    fn components(path: &Path) -> Option<Vec<Vec<u16>>> {
        if !path.is_absolute() {
            return None;
        }
        let path = std::path::absolute(path).ok()?;
        let mut units = Vec::new();
        for component in path.components() {
            match component {
                Component::Prefix(prefix) => match prefix.kind() {
                    Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                        units.push(vec![u16::from(letter), u16::from(b':')]);
                    }
                    Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                        let slash = u16::from(b'\\');
                        units.push(
                            [slash, slash]
                                .into_iter()
                                .chain(server.encode_wide())
                                .chain([slash])
                                .chain(share.encode_wide())
                                .collect(),
                        );
                    }
                    _ => return None,
                },
                Component::ParentDir => {
                    if units.len() > 2 {
                        units.pop();
                    }
                }
                Component::CurDir => {}
                _ => units.push(component.as_os_str().encode_wide().collect()),
            }
        }
        Some(units)
    }

    let (Some(parent), Some(candidate)) = (components(parent), components(candidate)) else {
        return false;
    };
    parent.len() <= candidate.len()
        && parent.iter().zip(&candidate).all(|(left, right)| {
            // SAFETY: Both slices own valid, bounded UTF-16 buffers for the synchronous comparison.
            unsafe {
                CompareStringOrdinal(
                    left.as_ptr(),
                    left.len() as i32,
                    right.as_ptr(),
                    right.len() as i32,
                    1,
                ) == CSTR_EQUAL
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extended_drive_and_unc_spellings_preserve_directory_scope() {
        assert!(same_project(
            Path::new(r"\\?\B:\Fixture\Project"),
            Path::new(r"b:\fixture\project"),
        ));
        assert!(is_within(
            Path::new(r"\\server\Shared\Project"),
            Path::new(r"\\?\UNC\SERVER\SHARED\project\subfolder"),
        ));
        assert!(!is_within(
            Path::new(r"\\server\Shared\Project"),
            Path::new(r"\\?\UNC\SERVER\SHARED\project\..\other"),
        ));
    }

    #[test]
    fn probes_require_this_run_provider_directory_and_order() {
        let id = windowdock_profile::new_id();
        let project = PathBuf::from(r"B:\Temporary fixture\Project");
        let mut test = HookTest::new(
            id.clone(),
            Provider::Codex,
            project,
            None,
            TestMode::Command,
            25,
        );
        let mut event = AgentSignal {
            test_id: Some(id),
            status: Status::Probe,
            provider: Some(Provider::Codex),
            directory: Some(r"b:\temporary fixture\project\subdirectory".to_owned()),
            event_utc_ticks: 27,
            test_step: Some(TestStep::Callback),
            ..AgentSignal::default()
        };
        assert!(!test.receive_probe(&event, || unreachable!()));
        event.test_step = Some(TestStep::Started);
        event.provider = Some(Provider::Claude);
        assert!(!test.receive_probe(&event, || unreachable!()));
        event.provider = Some(Provider::Codex);
        let directory = event
            .directory
            .replace(r"B:\Temporary fixture\Project-old".to_owned());
        assert!(!test.receive_probe(&event, || unreachable!()));
        event.directory = directory;
        assert!(test.receive_probe(&event, || unreachable!()));
        event.test_step = Some(TestStep::Callback);
        assert!(test.receive_probe(&event, || None));
        assert!(test.received && test.state == TestState::NoPanel);
        event.test_step = Some(TestStep::Finished);
        assert!(test.receive_probe(&event, || unreachable!()));
    }

    #[test]
    fn wait_ignores_an_old_event_and_other_known_panels() {
        let mut test = HookTest::new(
            windowdock_profile::new_id(),
            Provider::Claude,
            PathBuf::from(r"B:\Fixture"),
            Some("target".into()),
            TestMode::Live,
            25,
        );
        let mut event = AgentSignal {
            provider: Some(Provider::Claude),
            directory: Some(r"b:\fixture\subfolder".to_owned()),
            event_utc_ticks: 24,
            ..AgentSignal::default()
        };
        let mut panel = PanelIdentity {
            id: "other",
            live: true,
            window: WindowIdentity::default(),
            agent_id: None,
            hook_sessions: &[],
            inbox: Default::default(),
        };
        test.receive_live(&event, None);
        assert!(!test.received);
        event.event_utc_ticks = 26;
        test.receive_live(&event, Some(&panel));
        assert!(!test.received);
        panel.id = "target";
        test.receive_live(&event, Some(&panel));
        assert!(test.received && test.state == TestState::Matched);
    }
}
