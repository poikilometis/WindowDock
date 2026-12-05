use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[cfg(windows)]
use serde_json::Value;
use serde_json::json;
use windowdock_agent::{Provider, session_key};
use windowdock_profile::{Profile, SavedPanel, new_id};
#[cfg(windows)]
use windowdock_projects::LaunchMatch;
use windowdock_projects::{
    LaunchContext, ProcessIdentity, ProjectCommand, ProjectProfile, ProjectState, RecoveryShortcut,
    ResumeChoice, ShortcutState, WindowObservation, find_shortcut, match_running_roles,
    match_running_roles_with_shortcuts, plan_project, plan_project_with_shortcuts, prepare_launch,
    read_projects, read_shortcuts, shortcut_allows_reattach, shortcut_plan, start_launch,
    write_projects, write_shortcuts,
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let directory = std::env::temp_dir().join(format!("windowdock-projects-{}", new_id()));
        std::fs::create_dir(&directory).unwrap();
        Self(directory)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Ok(files) = std::fs::read_dir(&self.0) {
            for entry in files.flatten() {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        let _ = std::fs::remove_dir(&self.0);
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn unix_launcher_preserves_argv_and_tracks_a_live_process() {
    use windowdock_projects::EnvironmentEntry;

    let scratch = Scratch::new();
    let script = scratch.join("fixture with spaces.sh");
    let output = scratch.join("argv");
    std::fs::write(
        &script,
        r#"printf '%s\n' "$PWD" "$WINDOWDOCK_DATA_DIR" "$WINDOWDOCK_AGENT_ID" "${WINDOWDOCK_STATUS_SCRIPT-unset}" "$@" > argv.tmp
/bin/mv argv.tmp argv
/bin/sleep 1
"#,
    )
    .unwrap();
    let profile = scratch.join("profile");
    let root = scratch.0.to_str().unwrap();
    let project = ProjectProfile::new("workspace");
    let mut command = ProjectCommand {
        id: "portable".to_owned(),
        executable: "/bin/sh".to_owned(),
        arguments: format!(
            "\"{}\" 'one two' \"\" literal\\ value '$HOME;#' 日本語",
            script.display()
        ),
        directory: root.to_owned(),
        environment: vec![EnvironmentEntry {
            key: "WINDOWDOCK_STATUS_SCRIPT".to_owned(),
            value: "obsolete PowerShell path".to_owned(),
            ..EnvironmentEntry::default()
        }],
        ..ProjectCommand::default()
    };
    let context = LaunchContext::new(scratch.join("windowdock"), &profile).unwrap();
    let prepared =
        prepare_launch(&project, &command, &context, None, ResumeChoice::Normal).unwrap();
    let launched = start_launch(prepared).unwrap();
    assert!(launched.process.unwrap().still_running());

    let deadline = Instant::now() + Duration::from_secs(3);
    let record = loop {
        match std::fs::read_to_string(&output) {
            Ok(record) => break record,
            Err(error) if error.kind() == io::ErrorKind::NotFound && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("missing launched arguments: {error}"),
        }
    };
    let lines: Vec<_> = record.lines().collect();
    assert_eq!(
        Path::new(lines[0]).canonicalize().unwrap(),
        scratch.0.canonicalize().unwrap()
    );
    assert_eq!(lines[1], profile.to_str().unwrap());
    assert_eq!(lines[2], launched.token);
    assert_eq!(
        &lines[3..],
        ["unset", "one two", "", "literal value", "$HOME;#", "日本語"]
    );
    while !launched.can_retry() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(launched.can_retry());

    command.arguments = "'unclosed".into();
    let error =
        prepare_launch(&project, &command, &context, None, ResumeChoice::Normal).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn v4_project_fields_and_shortcuts_round_trip_without_starting_commands() {
    let fixture = Scratch::new();
    let path = fixture.join("terminal.lnk");
    let mut profile = Profile::default();
    profile.settings.projects.push(json!({
        "Id": "project-old", "Name":"Existing project", "WorkspaceId":"tab-original",
        "RestoreOnStartup": true,
        "Commands": [{
            "Id":"terminal-old", "Name":"Terminal", "Executable":"powershell.exe",
            "Arguments":"-NoExit -File \"a b.ps1\"", "Directory":null,
            "Environment":[{"Key": "LANG", "Value":null, "FutureVariable":true}],
            "FutureLauncher": [12, false]
        }],
        "FutureProfile":"keep"
    }));
    profile.settings.recovery_shortcuts.push(json!({
        "Id":"link", "ProcessName":"Terminal", "ClassName":"Class", "Path":path,
        "ReopenOnStartup":true, "LaunchTitle":"Agent in private session", "Extra":1
    }));
    let projects = read_projects(&profile).unwrap();
    let shortcuts = read_shortcuts(&profile).unwrap();
    assert_eq!(
        projects[0].commands[0].arguments,
        "-NoExit -File \"a b.ps1\""
    );
    assert_eq!(projects[0].commands[0].environment[0].value, "");
    let role = SavedPanel {
        id: "role".into(),
        recovery_shortcut_id: Some("link".into()),
        ..SavedPanel::default()
    };
    assert_eq!(
        find_shortcut(&role, &shortcuts)
            .unwrap()
            .launch_title
            .as_deref(),
        Some("Agent in private session")
    );
    write_projects(&mut profile, &projects).unwrap();
    write_shortcuts(&mut profile, &shortcuts).unwrap();
    assert_eq!(profile.settings.projects[0]["FutureProfile"], "keep");
    assert_eq!(
        profile.settings.projects[0]["Commands"][0]["FutureLauncher"],
        json!([12, false])
    );
    assert_eq!(
        profile.settings.projects[0]["Commands"][0]["Environment"][0]["FutureVariable"],
        true
    );
    assert_eq!(profile.settings.recovery_shortcuts[0]["Extra"], 1);
}

#[test]
fn running_and_project_recovery_never_reuse_contested_windows() {
    let old = ProcessIdentity {
        pid: 120,
        start_ticks: 1000,
    };
    let alive = WindowObservation {
        handle: 800,
        process: old,
        process_name: "TERMINAL".into(),
        class_name: "CASCADIA".into(),
        title: "Term Project".into(),
        ..WindowObservation::default()
    };
    let mut roles = vec![
        SavedPanel {
            id: "original".into(),
            process_id: old.pid,
            process_start_ticks: old.start_ticks,
            handle: alive.handle,
            process_name: "terminal".into(),
            class_name: "CASCADIA".into(),
            title: "Term Project".into(),
            ..SavedPanel::default()
        },
        SavedPanel {
            id: "similar".into(),
            process_name: "terminal".into(),
            class_name: "CASCADIA".into(),
            title: "Term Project".into(),
            ..SavedPanel::default()
        },
    ];
    let existing = match_running_roles(&roles, std::slice::from_ref(&alive));
    assert_eq!(existing[0].handle, Some(800));
    assert_eq!(existing[1].handle, None);
    roles[0].process_start_ticks = 990;
    assert!(
        match_running_roles(&roles, std::slice::from_ref(&alive))
            .iter()
            .all(|role| role.handle.is_none())
    );

    let first = ProjectCommand {
        reuse_process: "terminal.exe".into(),
        reuse_title: "Term*".into(),
        ..ProjectCommand::new()
    };
    let mut duplicate = first.clone();
    duplicate.id = "duplicate".into();
    let project = ProjectProfile {
        commands: vec![first, duplicate],
        ..ProjectProfile::new("tab")
    };
    let planned = plan_project(&project, &[], &HashSet::new(), &[alive], &HashSet::new());
    assert_eq!(planned.len(), 2);
    assert!(
        planned
            .iter()
            .all(|role| role.state == ProjectState::Ambiguous && role.handle.is_none())
    );
}

#[test]
fn private_shortcut_recovery_requires_the_original_identity_or_a_configured_title() {
    let fixture = Scratch::new();
    let command = ProjectCommand {
        reuse_process: "terminal".into(),
        reuse_title: "*terminal".into(),
        ..ProjectCommand::new()
    };
    let project = ProjectProfile {
        commands: vec![command.clone()],
        ..ProjectProfile::new("tab")
    };
    let mut shortcut = RecoveryShortcut {
        id: "private".into(),
        process_name: "terminal".into(),
        class_name: "CASCADIA".into(),
        path: fixture.join("private.lnk").to_string_lossy().into(),
        ..RecoveryShortcut::default()
    };
    let role = SavedPanel {
        id: "role".into(),
        title: "Regular terminal".into(),
        process_name: "terminal".into(),
        class_name: "CASCADIA".into(),
        handle: 800,
        process_id: 200,
        process_start_ticks: 1000,
        project_id: Some(project.id.clone()),
        command_id: Some(command.id),
        recovery_shortcut_id: Some(shortcut.id.clone()),
        ..SavedPanel::default()
    };
    let mut window = WindowObservation {
        title: role.title.clone(),
        process_name: role.process_name.clone(),
        class_name: role.class_name.clone(),
        process: ProcessIdentity {
            pid: 200,
            start_ticks: 1100,
        },
        handle: 800,
        ..WindowObservation::default()
    };
    assert!(!shortcut_allows_reattach(&role, &shortcut, &window));
    let restored = plan_project_with_shortcuts(
        &project,
        std::slice::from_ref(&role),
        &HashSet::new(),
        std::slice::from_ref(&window),
        &HashSet::new(),
        std::slice::from_ref(&shortcut),
    );
    assert_eq!(restored[0].state, ProjectState::Missing);
    let another_shortcut = RecoveryShortcut {
        id: "other".into(),
        launch_title: Some(window.title.clone()),
        ..shortcut.clone()
    };
    let other_shortcuts = [another_shortcut];
    assert!(find_shortcut(&role, &other_shortcuts).is_none());
    let plan = |candidate: &WindowObservation| {
        plan_project_with_shortcuts(
            &project,
            std::slice::from_ref(&role),
            &HashSet::new(),
            std::slice::from_ref(candidate),
            &HashSet::new(),
            &other_shortcuts,
        )
    };
    assert_eq!(plan(&window)[0].state, ProjectState::Missing);
    let mut legacy_role = role.clone();
    legacy_role.recovery_shortcut_id = Some(String::new());
    assert!(find_shortcut(&legacy_role, &other_shortcuts).is_some());
    window.process.start_ticks = 1000;
    assert_eq!(plan(&window)[0].state, ProjectState::Connect);
    assert!(shortcut_allows_reattach(&role, &shortcut, &window));
    shortcut.launch_title = Some("Private terminal".into());
    window.title = "Private terminal".into();
    window.handle = 801;
    window.class_name = "DifferentTerminalHost".into();
    window.process_name = "alternate-terminal".into();
    window.terminal = true;
    assert!(shortcut_allows_reattach(&role, &shortcut, &window));
    let panel_roles = std::slice::from_ref(&role);
    let selected_shortcuts = std::slice::from_ref(&shortcut);
    let terminal_windows = std::slice::from_ref(&window);
    let recovered =
        match_running_roles_with_shortcuts(panel_roles, terminal_windows, selected_shortcuts);
    assert_eq!(recovered[0].handle, Some(801));
    let project_plan = plan_project_with_shortcuts(
        &project,
        panel_roles,
        &HashSet::new(),
        terminal_windows,
        &HashSet::new(),
        selected_shortcuts,
    );
    assert_eq!(project_plan[0].state, ProjectState::Connect);
    assert_eq!(project_plan[0].handle, Some(801));

    let ambiguous = [
        window.clone(),
        WindowObservation {
            handle: 802,
            ..window.clone()
        },
    ];
    let recovered = match_running_roles_with_shortcuts(panel_roles, &ambiguous, selected_shortcuts);
    assert_eq!(recovered[0].handle, None);
    assert_eq!(recovered[0].candidate_count, 2);

    window.title = "Regular terminal".into();
    assert!(!shortcut_allows_reattach(&role, &shortcut, &window));
}

#[test]
fn resume_templates_require_the_expected_provider_and_project_directory() {
    let fixture = Scratch::new();
    let context =
        LaunchContext::new(std::env::current_exe().unwrap(), fixture.join("data-rust")).unwrap();
    let project = ProjectProfile::new("tab");
    let session_id = "0bfe4a63-e152-4709-8fc4-a04d68b12111";
    let key = session_key(Provider::Codex, session_id);
    let command = ProjectCommand {
        executable: context.windowdock_exe.to_string_lossy().into(),
        directory: fixture.0.to_string_lossy().into(),
        integration_id: "codex".into(),
        resume_arguments: "resume \"{sessionId}\" --id {agentId}".into(),
        arguments: "--fresh".into(),
        ..ProjectCommand::new()
    };
    let mut role = SavedPanel {
        id: "role".into(),
        agent_sessions: vec![json!({
            "Provider": "codex", "Id": session_id, "Key": key, "Directory": fixture.0
        })],
        ..SavedPanel::default()
    };
    let launch = prepare_launch(
        &project,
        &command,
        &context,
        Some(&role),
        ResumeChoice::Configured,
    )
    .unwrap();
    assert_eq!(
        launch.arguments(),
        format!("resume \"{session_id}\" --id {}", launch.token())
    );
    assert_eq!(launch.hook_setup(), Some(Provider::Codex));
    assert_eq!(
        start_launch(launch).unwrap_err().kind(),
        io::ErrorKind::Unsupported
    );
    role.agent_sessions[0]["Directory"] = json!(fixture.join("wrong"));
    assert!(
        prepare_launch(
            &project,
            &command,
            &context,
            Some(&role),
            ResumeChoice::Configured
        )
        .is_err()
    );
    let fresh = prepare_launch(
        &project,
        &command,
        &context,
        Some(&role),
        ResumeChoice::Fresh,
    )
    .unwrap();
    assert_eq!(fresh.arguments(), "--fresh");
}

#[test]
fn shortcuts_use_explicit_startup_permission_and_block_live_duplicates() {
    let fixture = Scratch::new();
    let fake_shortcut = fixture.join("launcher.lnk");
    std::fs::write(&fake_shortcut, []).unwrap();
    let mut shortcut = RecoveryShortcut {
        id: "known-link".into(),
        process_name: "PrivateTerminal".into(),
        class_name: "PrivateClass".into(),
        path: fake_shortcut.to_string_lossy().into(),
        launch_title: Some("Expected precise title".into()),
        ..RecoveryShortcut::default()
    };
    assert_eq!(
        shortcut_plan(&shortcut, &[], true, None),
        ShortcutState::Manual
    );
    shortcut.reopen_on_startup = true;
    let other_host = WindowObservation {
        handle: 419,
        terminal: true,
        process_name: "normal".into(),
        title: "Expected precise title".into(),
        ..WindowObservation::default()
    };
    assert_eq!(
        shortcut_plan(&shortcut, &[other_host], true, None),
        ShortcutState::Ambiguous(1)
    );
    assert_eq!(
        shortcut_plan(&shortcut, &[], true, None),
        ShortcutState::Ready
    );
}

#[cfg(windows)]
fn powershell() -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap())
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
}

#[cfg(windows)]
fn read_report(path: &Path) -> Value {
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        if let Ok(bytes) = std::fs::read(path)
            && let Ok(value) = serde_json::from_slice(&bytes)
        {
            return value;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("Launcher did not write the fixture report.");
}

#[cfg(windows)]
fn assert_working_directory(reported: &Value, expected: &Path) {
    let actual = Path::new(
        reported
            .as_str()
            .expect("launcher reported a working directory"),
    );
    // PowerShell can expand a short Windows path when reporting Get-Location.
    assert_eq!(
        actual.canonicalize().unwrap(),
        expected.canonicalize().unwrap()
    );
}

#[cfg(windows)]
#[test]
fn windows_process_receives_exact_quoted_argv_and_scoped_environment() {
    use windowdock_projects::EnvironmentEntry;

    let fixture = Scratch::new();
    let report = fixture.join("report.json");
    let script = fixture.join("capture arguments.ps1");
    // Include a BOM so Windows PowerShell treats the fixture script as UTF-8.
    std::fs::write(&script, concat!(
        "\u{feff}param([string]$Label, [string]$Empty, [string]$Tail)\n",
        "$result = [ordered]@{ Label=$Label; Empty=$Empty; Tail=$Tail; Folder=(Get-Location).Path; Token=$env:WINDOWDOCK_AGENT_ID; Profile=$env:WINDOWDOCK_DATA_DIR }\n",
        "[IO.File]::WriteAllText($env:WD_PROJECT_FIXTURE_REPORT, ($result | ConvertTo-Json -Compress))\n"
    )).unwrap();
    let context =
        LaunchContext::new(std::env::current_exe().unwrap(), fixture.join("profile")).unwrap();
    let title = "Independent {agentId}".to_owned();
    let command = ProjectCommand {
        executable: powershell().into_os_string().into_string().unwrap(),
        arguments: format!(
            "-NoProfile -NonInteractive -File \"{}\" \"複数 🧪 & ()\" \"\" \"tail space\\\\\"",
            script.display()
        ),
        directory: fixture.0.to_string_lossy().into(),
        title_pattern: title,
        environment: vec![
            EnvironmentEntry {
                key: "WD_PROJECT_FIXTURE_REPORT".into(),
                value: report.to_string_lossy().into(),
                ..EnvironmentEntry::default()
            },
            EnvironmentEntry {
                key: "WINDOWDOCK_DATA_DIR".into(),
                value: "invalid override".into(),
                ..EnvironmentEntry::default()
            },
        ],
        ..ProjectCommand::new()
    };
    let project = ProjectProfile::new("tab");
    let prepared =
        prepare_launch(&project, &command, &context, None, ResumeChoice::Normal).unwrap();
    let started = start_launch(prepared).unwrap();
    let observed = read_report(&report);
    assert_eq!(observed["Label"], "複数 🧪 & ()");
    assert_eq!(observed["Empty"], "");
    assert_eq!(observed["Tail"], r"tail space\");
    assert_working_directory(&observed["Folder"], &fixture.0);
    assert_eq!(
        observed["Profile"],
        context.profile_dir.to_string_lossy().as_ref()
    );
    assert_eq!(observed["Token"], started.token);
    assert!(started.process.unwrap().verified());
    let actual = WindowObservation {
        handle: 123,
        process: started.process.unwrap(),
        title: started.title_pattern.clone(),
        ..WindowObservation::default()
    };
    assert_eq!(
        started.observe(&[actual], &[], Instant::now()),
        LaunchMatch::Matched(123)
    );
}

#[cfg(windows)]
#[test]
fn shortcut_launch_preserves_its_arguments_and_original_start_in_folder() {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windowdock_projects::ShortcutRecovery;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize, IPersistFile,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWMINNOACTIVE;
    use windows::core::{Interface, PCWSTR};

    struct Com;
    impl Drop for Com {
        fn drop(&mut self) {
            // SAFETY: this test guard is constructed after initializing this thread.
            unsafe { CoUninitialize() };
        }
    }

    let fixture = Scratch::new();
    let worktree = Scratch::new();
    let report = fixture.join("report.json");
    let script = fixture.join("capture arguments.ps1");
    let shortcut = fixture.join("Terminal Private.lnk");
    std::fs::write(
        &script,
        concat!(
            "\u{feff}param([string]$Report, [string]$Label)\n",
            "$result = [ordered]@{ Label=$Label; Folder=(Get-Location).Path }\n",
            "[IO.File]::WriteAllText($Report, ($result | ConvertTo-Json -Compress))\n"
        ),
    )
    .unwrap();
    {
        // SAFETY: the fixture initializes COM and only writes the link it owns.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .unwrap();
        let _com = Com;
        // SAFETY: COM is initialized on this thread, and each argument is a
        // NUL-terminated UTF-16 value retained for the duration of its call.
        unsafe {
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            let file = link.cast::<IPersistFile>().unwrap();
            let wide = |text: &OsStr| text.encode_wide().chain([0]).collect::<Vec<_>>();
            let args = format!(
                "-NoProfile -NonInteractive -WindowStyle Hidden -File \"{}\" \"{}\" \"Unicode ☘ & ()\"",
                script.display(),
                report.display()
            );
            link.SetPath(PCWSTR(wide(powershell().as_os_str()).as_ptr()))
                .unwrap();
            link.SetArguments(PCWSTR(wide(OsStr::new(&args)).as_ptr()))
                .unwrap();
            link.SetWorkingDirectory(PCWSTR(wide(fixture.0.as_os_str()).as_ptr()))
                .unwrap();
            link.SetShowCmd(SW_SHOWMINNOACTIVE).unwrap();
            file.Save(PCWSTR(wide(shortcut.as_os_str()).as_ptr()), false)
                .unwrap();
        }
    }
    let before = std::fs::read(&shortcut).unwrap();
    let context =
        LaunchContext::new(std::env::current_exe().unwrap(), fixture.join("profile")).unwrap();
    let command = ProjectCommand {
        executable: shortcut.to_string_lossy().into(),
        directory: worktree.0.to_string_lossy().into(),
        arguments: String::new(),
        ..ProjectCommand::new()
    };
    let project = ProjectProfile::new("tab");
    let prepared =
        prepare_launch(&project, &command, &context, None, ResumeChoice::Normal).unwrap();
    start_launch(prepared).unwrap();
    let result = read_report(&report);
    assert_working_directory(&result["Folder"], &worktree.0);
    assert_eq!(result["Label"], "Unicode ☘ & ()");
    assert_eq!(std::fs::read(&shortcut).unwrap(), before);
    std::fs::remove_file(&report).unwrap();

    let saved = RecoveryShortcut {
        id: "original-link".into(),
        process_name: "Term".into(),
        class_name: "Console".into(),
        path: shortcut.to_string_lossy().into(),
        reopen_on_startup: true,
        ..RecoveryShortcut::default()
    };
    let recovery = ShortcutRecovery::start("role", &saved, &[], true, None).unwrap();
    assert_eq!(recovery.role_id, "role");
    let result = read_report(&report);
    assert_working_directory(&result["Folder"], &fixture.0);
    assert_eq!(result["Label"], "Unicode ☘ & ()");
    assert_eq!(std::fs::read(&shortcut).unwrap(), before);
}
