#![cfg(windows)]

use std::fs;
use std::io::Write as _;
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::tempdir;
use windowdock_agent::{PipeServer, Status};
use windowdock_hook_setup::{HookAction, HookSetup, Provider, provider_config_path};

const CONVERSATION: &str = "12345678-9abc-4def-9123-456789abcdef";

#[test]
#[ignore = "requires an extracted .NET WindowDock.exe in WINDOWDOCK_TEST_LEGACY_EXE"]
fn generated_adapter_invokes_published_v1_executable_and_routes_to_custom_profile() {
    let exe = legacy_exe();
    let fixture = tempdir().unwrap();
    let project = fixture.path();
    let profile = project.join("custom profile");
    let provider = Provider::Codex;
    let setup = HookSetup::new(project, &exe, &profile).unwrap();
    assert_eq!(setup.apply(&[provider], HookAction::Install).unwrap(), 1);
    let path = project.join(provider_config_path(provider));
    let config: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let wrapped = config["hooks"]["SessionStart"][0]["hooks"][0]["commandWindows"]
        .as_str()
        .unwrap();
    let script = wrapped
        .strip_prefix("powershell.exe -NoLogo -NoProfile -NonInteractive -EncodedCommand ")
        .unwrap();
    let mut pipe = PipeServer::bind(exe.parent().unwrap(), &profile).unwrap();
    let shell = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let mut child = quiet(&shell)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            script,
        ])
        .env_remove("WINDOWDOCK_DATA_DIR")
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let payload = json!({"hook_event_name":"SessionStart","session_id":CONVERSATION,"cwd":project});
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let request = match pipe.receive(Duration::from_secs(5)) {
        Ok(Some(request)) => request,
        other => panic!(
            "No generated hook callback. Pipe result {:?}, subprocess {:?}",
            other.err(),
            wait(child)
        ),
    };
    assert_eq!(request.signal().provider, Some(provider));
    assert_eq!(request.signal().status, Status::Clear);
    assert_eq!(
        request.signal().directory.as_deref().map(Path::new),
        Some(project)
    );
    assert_eq!(
        request.signal().conversation_id.as_deref(),
        Some(CONVERSATION)
    );
    request.respond(true).unwrap();
    let output = wait(child);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "{}");
}

#[test]
#[ignore = "requires PowerShell 7 and an extracted .NET WindowDock in WINDOWDOCK_TEST_LEGACY_EXE"]
fn old_and_new_installers_restore_each_others_settings_and_journals() {
    let exe = legacy_exe();
    let fixture = tempdir().unwrap();
    let root = fixture.path();
    let profile = root.join("profile");
    let setup = HookSetup::new(root, &exe, &profile).unwrap();
    let provider = Provider::Claude;
    let path = root.join(provider_config_path(provider));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let original = b"\xef\xbb\xbf{\r\n  // Retain original JSONC data\r\n  \"number\": 9223372036854775807,\r\n}\r\n";
    fs::write(&path, original).unwrap();
    run_old_installer(&exe, root, &profile, "Install");
    assert!(setup.verification_command(provider).unwrap().is_some());
    assert_eq!(setup.apply(&[provider], HookAction::Remove).unwrap(), 1);
    assert_eq!(fs::read(&path).unwrap(), original);

    assert_eq!(setup.apply(&[provider], HookAction::Install).unwrap(), 1);
    assert!(setup.verification_command(provider).unwrap().is_some());
    run_old_installer(&exe, root, &profile, "Uninstall");
    assert_eq!(fs::read(&path).unwrap(), original);
}

fn run_old_installer(exe: &Path, project: &Path, profile: &Path, operation: &str) {
    let script = r#"
$ErrorActionPreference = 'Stop'
$assembly = [Reflection.Assembly]::LoadFrom($env:WINDOWDOCK_FIXTURE_CORE)
$store = $assembly.GetType('WindowDock.Store', $true)
$store.GetField('DirectoryPath').SetValue($null, $env:WINDOWDOCK_FIXTURE_PROFILE)
$providerType = $assembly.GetType('WindowDock.HookProvider', $true)
$provider = $providerType.GetMethod('Find').Invoke($null, @('claude'))
$providers = [Array]::CreateInstance($providerType, 1)
$providers.SetValue($provider, 0)
$installer = $assembly.GetType('WindowDock.HookInstaller', $true)
$count = $installer.GetMethod($env:WINDOWDOCK_FIXTURE_OPERATION).Invoke($null, @($env:WINDOWDOCK_FIXTURE_PROJECT, $providers, $env:WINDOWDOCK_FIXTURE_EXE))
if ($count -ne 1) { throw 'Expected the original installer to change one provider file' }
"#;
    let child = quiet(Path::new("pwsh.exe"))
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            script,
        ])
        .env(
            "WINDOWDOCK_FIXTURE_CORE",
            exe.with_file_name("WindowDock.Core.dll"),
        )
        .env("WINDOWDOCK_FIXTURE_EXE", exe)
        .env("WINDOWDOCK_FIXTURE_PROJECT", project)
        .env("WINDOWDOCK_FIXTURE_PROFILE", profile)
        .env("WINDOWDOCK_FIXTURE_OPERATION", operation)
        .spawn()
        .unwrap();
    let output = wait(child);
    assert!(output.status.success(), "{output:?}");
}

fn legacy_exe() -> PathBuf {
    std::path::absolute(PathBuf::from(
        std::env::var_os("WINDOWDOCK_TEST_LEGACY_EXE").unwrap(),
    ))
    .unwrap()
}

fn quiet(executable: &Path) -> Command {
    let mut command = Command::new(executable);
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn wait(mut child: Child) -> Output {
    let end = Instant::now() + Duration::from_secs(8);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= end {
            child.kill().unwrap();
            let output = child.wait_with_output().unwrap();
            panic!("Integration fixture exceeded its deadline. {output:?}");
        }
        thread::sleep(Duration::from_millis(10));
    }
    child.wait_with_output().unwrap()
}
