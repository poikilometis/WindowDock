use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tempfile::tempdir;
use windowdock_hook_setup::{HookAction, HookSetup, Provider, provider_config_path};

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn setup(root: &Path) -> HookSetup {
    HookSetup::new(
        root,
        &root
            .join("Owner's program @@profile@@")
            .join("WindowDock.exe"),
        &root.join("custom profile"),
    )
    .unwrap()
}

#[test]
fn preview_and_idempotent_setup_restore_original_bytes_for_all_providers() {
    for provider in Provider::ALL {
        let project = tempdir().unwrap();
        let root = project.path();
        let settings = root.join(provider_config_path(provider));
        let original =
            b"\xef\xbb\xbf{\r\n  // User's comment\r\n  \"large\": 9223372036854775807,\r\n}\r\n";
        if provider != Provider::OpenCode {
            write(&settings, original);
        }
        let installer = setup(root);
        let preview = installer
            .preview(&[provider, provider], HookAction::Install)
            .unwrap();
        assert_eq!(preview.len(), 1);
        assert_eq!(preview[0].path, settings);
        assert!(preview[0].changed);
        assert!(!root.join(".windowdock").exists());
        let contents = preview[0].contents.as_ref().unwrap();
        if provider == Provider::OpenCode {
            assert!(contents.starts_with("// WindowDock managed OpenCode v2 bridge"));
            assert!(
                contents.contains("ctx.event.subscribe")
                    && contents.contains("session.execution.succeeded")
            );
            assert!(
                contents.contains("WindowDock.integration.json")
                    && contents.contains("@@profile@@")
            );
        } else {
            assert!(
                contents.contains("// User's comment\r\n")
                    && contents.contains("9223372036854775807")
            );
            assert!(contents.contains(provider.events()[0]));
            let script = installer.callback_preview(provider);
            let quoted = if cfg!(windows) {
                "Owner''s program @@profile@@"
            } else {
                "Owner'\"'\"'s program @@profile@@"
            };
            assert!(script.contains(quoted));
            assert!(script.contains("WindowDock.integration.json"));
            assert!(script.contains("WINDOWDOCK_DATA_DIR"));
        }
        assert_eq!(
            installer.apply(&[provider], HookAction::Install).unwrap(),
            1
        );
        let installed = fs::read(&settings).unwrap();
        if provider != Provider::OpenCode {
            assert_eq!(
                installed.strip_prefix(b"\xef\xbb\xbf").unwrap(),
                contents.as_bytes()
            );
        } else {
            assert_eq!(installed, contents.as_bytes());
        }
        assert!(!installer.preview(&[provider], HookAction::Install).unwrap()[0].changed);
        assert_eq!(
            installer.apply(&[provider], HookAction::Install).unwrap(),
            0
        );
        assert_eq!(fs::read(&settings).unwrap(), installed);
        let ignore = fs::read_to_string(root.join(".windowdock/.gitignore")).unwrap();
        assert!(
            ignore.lines().any(|line| line == "backups/")
                && ignore.lines().any(|line| line == "integrations/")
        );
        assert_eq!(installer.apply(&[provider], HookAction::Remove).unwrap(), 1);
        if provider == Provider::OpenCode {
            assert!(!settings.exists());
        } else {
            assert_eq!(fs::read(&settings).unwrap(), original);
        }
    }
}

#[test]
fn edited_file_keeps_foreign_handlers_and_jsonc_comments_after_removal() {
    let project = tempdir().unwrap();
    let root = project.path();
    let provider = Provider::Codex;
    let settings = root.join(provider_config_path(provider));
    write(
        &settings,
        r#"{
  "hooks": {
    // Keep the user's event description.
    "Stop": [
      { "matcher": "local", "hooks": [ /* keep handler */ {"type":"command","command":"user.ps1"} ] },
    ],
    "CustomEvent": [{"hooks":[{"type":"command","command":"foreign.ps1"}]}]
  },
  "large": 9999999999999999999999999999999
}
"#,
    );
    let installer = setup(root);
    installer.apply(&[provider], HookAction::Install).unwrap();
    let generated = fs::read_to_string(&settings).unwrap();
    write(
        &settings,
        generated.replace("user.ps1", "user-edited-after-setup.ps1"),
    );
    installer.apply(&[provider], HookAction::Remove).unwrap();
    let restored = fs::read_to_string(&settings).unwrap();
    for text in [
        "user-edited-after-setup.ps1",
        "/* keep handler */",
        "// Keep the user's event description.",
        "foreign.ps1",
        "9999999999999999999999999999999",
    ] {
        assert!(restored.contains(text), "missing {text:?}");
    }
    assert!(!restored.contains("-EncodedCommand"));
    assert!(!restored.contains("WindowDock managed hook"));
    assert!(!installer.preview(&[provider], HookAction::Remove).unwrap()[0].changed);
}

#[test]
fn copilot_removal_preserves_mixed_shell_handlers() {
    let project = tempdir().unwrap();
    let root = project.path();
    let provider = Provider::Copilot;
    let settings = root.join(provider_config_path(provider));
    let installer = setup(root);
    assert_eq!(
        installer.apply(&[provider], HookAction::Install).unwrap(),
        1
    );
    let mut installed: Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
    let user_shell = if cfg!(windows) { "bash" } else { "powershell" };
    installed["hooks"]["agentStop"][0][user_shell] = json!("user-custom");
    let mixed = installed["hooks"]["agentStop"][0].clone();
    write(&settings, serde_json::to_vec_pretty(&installed).unwrap());
    installer.apply(&[provider], HookAction::Remove).unwrap();
    let after: Value = serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
    assert_eq!(after["version"], 1);
    assert_eq!(after["hooks"]["agentStop"], json!([mixed]));
    assert!(
        after["hooks"]["sessionStart"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn posix_callback_preserves_literal_paths_and_stdin() {
    use std::{
        io::Write as _,
        os::unix::fs::PermissionsExt as _,
        process::{Command, Stdio},
    };

    let project = tempdir().unwrap();
    let root = project.path();
    let executable = root.join("Owner's windowdock $(literal)");
    let profile = root.join("Owner's data");
    write(
        &executable,
        b"#!/bin/sh\nprintf '%s\\n' \"$WINDOWDOCK_DATA_DIR\" \"$@\" > argv\n/bin/cat > payload\n",
    );
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    write(
        &root.join("WindowDock.integration.json"),
        r#"{"product":"WindowDock","hookProtocol":1}"#,
    );
    let installer = HookSetup::new(root, &executable, &profile).unwrap();
    for provider in [Provider::Claude, Provider::Copilot] {
        installer.apply(&[provider], HookAction::Install).unwrap();
        let callback = installer.verification_command(provider).unwrap().unwrap();
        let mut child = Command::new("/bin/sh")
            .args(["-c", &callback])
            .current_dir(root)
            .env_remove("WINDOWDOCK_DATA_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let payload = br#"{"session_id":"fixture"}"#;
        child.stdin.take().unwrap().write_all(payload).unwrap();
        let result = child.wait_with_output().unwrap();
        assert!(result.status.success());
        assert_eq!(result.stdout, b"{}");
        assert_eq!(fs::read(root.join("payload")).unwrap(), payload);
        let argv = fs::read_to_string(root.join("argv")).unwrap();
        assert_eq!(
            argv.lines().collect::<Vec<_>>(),
            [
                profile.to_str().unwrap(),
                "--agent-hook",
                provider.as_str(),
                "--event",
                provider.events()[0],
                "--protocol",
                "1",
            ]
        );
    }
}

#[cfg(unix)]
#[test]
fn configured_hook_uses_the_native_package_manifest() {
    let project = tempdir().unwrap();
    let prefix = project.path();
    #[cfg(target_os = "linux")]
    let (binary, manifest) = (
        "bin/windowdock",
        "share/windowdock/WindowDock.integration.json",
    );
    #[cfg(target_os = "macos")]
    let (binary, manifest) = (
        "WindowDock.app/Contents/MacOS/windowdock",
        "WindowDock.app/Contents/Resources/WindowDock.integration.json",
    );
    let manifest = prefix.join(manifest);
    write(
        &manifest,
        include_bytes!("../../../../WindowDock.integration.json"),
    );
    let setup = HookSetup::new(prefix, &prefix.join(binary), &prefix.join("profile")).unwrap();
    let command = setup.callback_preview(Provider::Claude);
    assert!(command.contains(manifest.to_str().unwrap()));
    let plugin = setup
        .preview(&[Provider::OpenCode], HookAction::Install)
        .unwrap();
    assert!(
        plugin[0]
            .contents
            .as_ref()
            .unwrap()
            .contains(manifest.to_str().unwrap())
    );
}

#[cfg(unix)]
#[test]
fn setup_preserves_provider_modes_and_creates_private_journal_files() {
    use std::os::unix::fs::PermissionsExt as _;

    let project = tempdir().unwrap();
    let root = project.path();
    let provider = Provider::Claude;
    let settings = root.join(provider_config_path(provider));
    write(&settings, r#"{"userSetting":1}"#);
    fs::set_permissions(&settings, fs::Permissions::from_mode(0o640)).unwrap();
    let installer = setup(root);
    installer.apply(&[provider], HookAction::Install).unwrap();

    let file_mode =
        |path: &std::path::Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let journal = root.join(".windowdock/integrations/claude.json");
    let record: Value = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
    let backup = std::path::Path::new(record["BackupPath"].as_str().unwrap());
    assert_eq!(file_mode(&settings), 0o640);
    assert_eq!(file_mode(&journal), 0o600);
    assert_eq!(file_mode(backup), 0o600);

    installer.apply(&[provider], HookAction::Remove).unwrap();
    assert_eq!(file_mode(&settings), 0o640);
}

#[test]
fn modified_plugin_invalid_config_and_forged_backup_leave_provider_files_intact() {
    let project = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let root = project.path();
    let installer = setup(root);
    let opencode = root.join(provider_config_path(Provider::OpenCode));
    let claude = root.join(provider_config_path(Provider::Claude));
    write(&claude, "{\"userSetting\":1}");
    write(&opencode, "// Foreign OpenCode plugin");
    assert!(
        installer
            .apply(&[Provider::Claude, Provider::OpenCode], HookAction::Install)
            .is_err()
    );
    assert_eq!(
        fs::read_to_string(&opencode).unwrap(),
        "// Foreign OpenCode plugin"
    );
    assert_eq!(fs::read_to_string(&claude).unwrap(), "{\"userSetting\":1}");
    assert_eq!(
        installer
            .apply(&[Provider::OpenCode], HookAction::Remove)
            .unwrap(),
        0
    );
    let malformed = r#"{"hooks":{},"hooks":{"Stop":[]}}"#;
    write(&claude, malformed);
    assert!(
        installer
            .apply(&[Provider::Claude], HookAction::Install)
            .is_err()
    );
    assert_eq!(fs::read_to_string(&claude).unwrap(), malformed);
    write(&claude, "{\"userSetting\":1}");
    installer
        .apply(&[Provider::Claude], HookAction::Install)
        .unwrap();
    let installed = fs::read(&claude).unwrap();
    let journal = root.join(".windowdock/integrations/claude.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
    let backup = PathBuf::from(record["BackupPath"].as_str().unwrap());
    let unrelated = outside.path().join(backup.file_name().unwrap());
    fs::copy(&backup, &unrelated).unwrap();
    record["BackupPath"] = json!(unrelated);
    write(&journal, serde_json::to_vec(&record).unwrap());
    assert!(
        installer
            .apply(&[Provider::Claude], HookAction::Remove)
            .is_err()
    );
    assert_eq!(fs::read(&claude).unwrap(), installed);
    assert_eq!(
        fs::read_to_string(unrelated).unwrap(),
        "{\"userSetting\":1}"
    );
    record["BackupPath"] = json!(backup);
    write(&journal, serde_json::to_vec(&record).unwrap());
    write(&backup, "modified backup");
    assert!(
        installer
            .apply(&[Provider::Claude], HookAction::Remove)
            .is_err()
    );
    assert_eq!(fs::read(&claude).unwrap(), installed);
}

#[test]
fn utf16_config_and_reinstalled_user_edits_are_the_new_uninstall_baseline() {
    let project = tempdir().unwrap();
    let root = project.path();
    let settings = root.join(provider_config_path(Provider::Gemini));
    let encode = |text: &str| {
        [0xff, 0xfe]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect::<Vec<_>>()
    };
    let decode = |bytes: &[u8]| {
        let (units, extra) = bytes.strip_prefix(&[0xff, 0xfe]).unwrap().as_chunks::<2>();
        assert!(extra.is_empty());
        String::from_utf16(
            &units
                .iter()
                .copied()
                .map(u16::from_le_bytes)
                .collect::<Vec<_>>(),
        )
        .unwrap()
    };
    write(&settings, encode("{\r\n\"name\": \"日本語\"\r\n}\r\n"));
    let installer = setup(root);
    installer
        .apply(&[Provider::Gemini], HookAction::Install)
        .unwrap();
    let installed = decode(&fs::read(&settings).unwrap());
    write(&settings, encode(&installed.replace("日本語", "ไทย")));
    installer
        .apply(&[Provider::Gemini], HookAction::Install)
        .unwrap();
    installer
        .apply(&[Provider::Gemini], HookAction::Remove)
        .unwrap();
    let after = decode(&fs::read(&settings).unwrap());
    assert!(after.contains("ไทย") && after.contains("\r\n") && !after.contains("-EncodedCommand"));
}

#[cfg(windows)]
#[test]
fn rollback_restores_previous_provider_when_a_later_settings_file_is_busy() {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

    let project = tempdir().unwrap();
    let root = project.path();
    let claude = root.join(provider_config_path(Provider::Claude));
    let codex = root.join(provider_config_path(Provider::Codex));
    let original = b"{\"userSetting\":true}";
    write(&claude, original);
    write(&codex, original);
    let lock = fs::File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&codex)
        .unwrap();
    let installer = setup(root);
    assert!(
        installer
            .apply(&[Provider::Claude, Provider::Codex], HookAction::Install)
            .is_err()
    );
    assert_eq!(fs::read(&claude).unwrap(), original);
    assert_eq!(fs::read(&codex).unwrap(), original);
    assert!(!root.join(".windowdock/integrations/claude.json").exists());
    assert!(!root.join(".windowdock/integrations/codex.json").exists());
    drop(lock);
    assert_eq!(
        installer
            .apply(&[Provider::Claude, Provider::Codex], HookAction::Install)
            .unwrap(),
        2
    );
}

#[cfg(windows)]
#[test]
fn windows_replacement_accepts_long_project_paths() {
    let fixture = tempdir().unwrap();
    let project = fixture
        .path()
        .join("project".repeat(18))
        .join("subproject".repeat(18));
    let config = project.join(provider_config_path(Provider::Codex));
    let original = b"{\"userSetting\":true}";
    write(&config, original);
    let installer = setup(&project);
    assert_eq!(
        installer
            .apply(&[Provider::Codex], HookAction::Install)
            .unwrap(),
        1
    );
    assert_eq!(
        installer
            .apply(&[Provider::Codex], HookAction::Remove)
            .unwrap(),
        1
    );
    assert_eq!(fs::read(config).unwrap(), original);
}
