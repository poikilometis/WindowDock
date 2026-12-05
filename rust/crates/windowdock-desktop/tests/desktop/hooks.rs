use std::{
    fs,
    os::windows::process::CommandExt as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use serde_json::Value;
use windowdock_agent::{HOOK_MANIFEST, PROFILE_VARIABLE, PipeServer, Provider, Status, TestStep};
use windowdock_hook_setup::{HookAction, HookSetup, provider_config_path};
use windowdock_profile::new_id;
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

#[test]
fn copied_hook_test_executes_the_installed_callback_through_the_real_pipe() {
    let scratch = tempfile::tempdir().unwrap();
    let project = scratch.path().join("Проект с тестом ‘hook’");
    let profile = scratch.path().join("Test profile");
    let install = scratch.path().join("WindowDock test");
    fs::create_dir(&project).unwrap();
    fs::create_dir(&profile).unwrap();
    fs::create_dir(&install).unwrap();
    let exe = copy_fixture_executable(&install);
    fs::write(
        install.join(HOOK_MANIFEST),
        r#"{"product":"WindowDock","hookProtocol":1}"#,
    )
    .unwrap();
    let provider = Provider::Codex;
    let setup = HookSetup::new(&project, &exe, &profile).unwrap();
    assert_eq!(setup.apply(&[provider], HookAction::Install).unwrap(), 1);
    let original = fs::read(project.join(provider_config_path(provider))).unwrap();
    let test_id = new_id();
    let command = setup
        .verification_terminal_command(provider, &test_id)
        .unwrap();
    let mut pipe = PipeServer::bind(&install, &profile).unwrap();
    let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let child = Command::new(windows.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
        .arg(&command)
        .current_dir(&project)
        .creation_flags(CREATE_NO_WINDOW)
        .env(PROFILE_VARIABLE, scratch.path().join("unrelated profile"))
        .env("WINDOWDOCK_AGENT_ID", "WindowDock hook diagnostic fixture")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    for step in [TestStep::Started, TestStep::Callback, TestStep::Finished] {
        let received = pipe
            .receive(Duration::from_secs(8))
            .unwrap()
            .expect("next hook test stage");
        let signal = received.signal();
        assert_eq!(signal.test_id.as_ref(), Some(&test_id));
        assert_eq!(signal.provider, Some(provider));
        assert_eq!(
            signal.directory.as_deref().map(Path::new),
            Some(project.as_path())
        );
        assert_eq!(signal.status, Status::Probe);
        assert_eq!(signal.test_step, Some(step));
        assert!(signal.session_key.is_none());
        assert!(signal.conversation_id.is_none());
        if step == TestStep::Callback {
            assert_eq!(
                signal.agent_id.as_deref(),
                Some("WindowDock hook diagnostic fixture")
            );
        }
        received.respond(true).unwrap();
    }
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        fs::read(project.join(provider_config_path(provider))).unwrap(),
        original
    );

    let mut edited = serde_json::from_slice::<Value>(&original).unwrap();
    let handler = &mut edited["hooks"]["SessionStart"][0]["hooks"][0];
    handler["commandWindows"] = Value::String("different command".to_owned());
    fs::write(
        project.join(provider_config_path(provider)),
        serde_json::to_vec(&edited).unwrap(),
    )
    .unwrap();
    assert_eq!(setup.verification_command(provider).unwrap(), None);
}

fn copy_fixture_executable(install: &Path) -> PathBuf {
    let exe = install.join("WindowDock fixture’s.exe");
    fs::copy(super::test_executable(), &exe).unwrap();
    exe
}
