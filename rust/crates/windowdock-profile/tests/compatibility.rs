use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use windowdock_profile::{
    ProfileError, ProfileStore, ResetOptions, SavedPanel, SnapshotChange, UNASSIGNED_SLOT,
    WorkspaceSnapshot, WorkspaceTemplate, new_id, now_utc_ticks,
};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let directory = std::env::temp_dir().join(format!("windowdock-profile-{}", new_id()));
        fs::create_dir(&directory).unwrap();
        Self(directory)
    }

    fn store(&self) -> ProfileStore {
        ProfileStore::new(&self.0)
    }

    fn write(&self, name: &str, value: &Value) {
        fs::write(self.0.join(name), serde_json::to_vec(value).unwrap()).unwrap();
    }

    fn read(&self, name: &str) -> Value {
        serde_json::from_slice(&fs::read(self.0.join(name)).unwrap()).unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        remove_scratch(&self.0);
    }
}

fn remove_scratch(path: &Path) {
    if let Ok(files) = fs::read_dir(path) {
        for file in files.flatten() {
            if file
                .file_type()
                .is_ok_and(|kind| kind.is_dir() && !kind.is_symlink())
            {
                remove_scratch(&file.path());
            } else {
                let _ = fs::remove_file(file.path());
            }
        }
    }
    let _ = fs::remove_dir(path);
}

#[test]
fn the_initial_workspace_name_follows_the_locale_and_saved_names_survive() {
    let fixture = Scratch::new();
    let localized = fixture.store().with_default_workspace("Агенты");
    let mut profile = localized.load().unwrap().profile;
    assert_eq!(profile.settings.current().name, "Агенты");

    profile.settings.workspaces[0].name = "My agents".into();
    localized.save(&profile).unwrap();
    let japanese = fixture.store().with_default_workspace("エージェント");
    assert_eq!(
        japanese.load().unwrap().profile.settings.current().name,
        "My agents"
    );

    japanese
        .queue_reset(ResetOptions::ALL, &HashSet::new())
        .unwrap();
    assert_eq!(japanese.apply_pending_reset().unwrap(), ResetOptions::ALL);
    assert_eq!(
        japanese.load().unwrap().profile.settings.current().name,
        "エージェント"
    );

    fixture.write("settings.json", &json!({"Version": 4, "Workspaces": []}));
    assert_eq!(
        japanese.load().unwrap().profile.settings.current().name,
        "エージェント"
    );
}

#[test]
fn v4_profile_preserves_roles_slots_appearance_and_unrecognized_data() {
    let fixture = Scratch::new();
    let now = now_utc_ticks();
    let name = "Агенты / 日本語 / 😀";
    let mut splits = json!({
        "SideBySide": true,
        "Ratio": 0.67,
        "First": {"PanelId": "terminal", "SideBySide": false, "Ratio": 0.5, "FutureLeaf": ["keep"]},
        "Second": {"SideBySide": false, "Ratio": 0.5}
    });
    let appearance =
        json!({"Fill": "flow", "StartColor": 4290014661u32, "Opacity": 82, "FutureStyle": true});
    fixture.write(
        "settings.json",
        &json!({
            "Version": 4,
            "HoverScroll": false,
            "ThemeId": "beams",
            "SelectedWorkspace": "stable-id",
            "Workspaces": [null, {
                "Id": "stable-id",
                "Name": name,
                "Capacity": 15,
                "Layout": "custom",
                "LayoutSlotCount": 13,
                "ActivePanelId": "terminal",
                "ColumnWeights": [1.0, 3.0],
                "CustomLayout": splits,
                "TabStyle": appearance,
                "FutureTab": {"A": 1}
            }],
            "Shortcuts": [{"Key": 3, "Value": "Ctrl+Alt+W"}],
            "Projects": [{"Id": "project", "Commands": [{"Id": "start"}]}],
            "FutureSettings": [1, null]
        }),
    );
    fixture.write(
        "groups.json",
        &json!({
            "Version": 1,
            "Panels": [null, {
                "Id": "terminal",
                "WorkspaceId": "stable-id",
                "ProcessName": "WindowsTerminal",
                "Title": "Fixture",
                "Alias": null,
                "Order": 8,
                "HookSessions": ["codex:fixture"],
                "LastSeenUtc": now,
                "CommandId": "start",
                "AgentSessions": [{"Provider": "codex", "FutureSession": 1}],
                "FuturePanel": [true, false]
            }],
            "Suppressed": ["100:200:300"],
            "FutureGroups": {"Extra": null}
        }),
    );

    let store = fixture.store();
    let loaded = store.load().unwrap();
    assert!(loaded.warnings.is_empty());
    let mut profile = loaded.profile;
    let tab = profile.settings.current();
    assert_eq!(tab.name, name);
    assert_eq!(tab.layout_slot_count, 13);
    assert!(tab.split_area().is_some());
    assert_eq!(tab.tab_style.as_ref().unwrap().opacity_percent(20), 82);
    assert!(!profile.settings.hover_scroll);
    let role = profile.restorable_panels(now).next().unwrap();
    assert_eq!((role.id.as_str(), role.order), ("terminal", 8));
    assert_eq!(role.hook_sessions, ["codex:fixture"]);
    assert_eq!(profile.groups.suppressed, ["100:200:300"]);

    let tab = profile.settings.workspace_mut("stable-id").unwrap();
    tab.name = "Edited tab".into();
    let mut area = tab.split_area().unwrap();
    area.ratio = 0.73;
    tab.set_split_area(Some(&area)).unwrap();
    splits["Ratio"] = Value::from(0.73);
    store.save(&profile).unwrap();

    let groups = fixture.read("groups.json");
    let saved = &groups["Panels"][0];
    assert_eq!(saved["Id"], "terminal");
    assert_eq!(saved["Order"], 8);
    assert_eq!(saved["FuturePanel"], json!([true, false]));
    assert_eq!(saved["AgentSessions"][0]["FutureSession"], 1);
    assert_eq!(groups["FutureGroups"], json!({"Extra": null}));

    let settings = fixture.read("settings.json");
    let tab = &settings["Workspaces"][0];
    assert_eq!(tab["Name"], "Edited tab");
    assert_eq!(tab["CustomLayout"], splits);
    assert_eq!(tab["TabStyle"], appearance);
    assert_eq!(tab["FutureTab"], json!({"A": 1}));
    assert_eq!(settings["Shortcuts"][0]["Key"], 3);
    assert_eq!(settings["FutureSettings"], json!([1, null]));
    assert_eq!(
        fixture.read("settings.json.bak")["Workspaces"][1]["Name"],
        name
    );
}

#[test]
fn older_profile_migrates_in_memory_before_explicit_save() {
    let fixture = Scratch::new();
    let old = json!({
        "Version": 2,
        "Workspaces": [
            {"Id": "existing", "Name": "   Project   ", "Capacity": 60, "Columns": -4},
            {"Id": "existing", "Name": null, "Capacity": -8}
        ],
        "Projects": null,
        "SelectedWorkspace": "missing"
    });
    fixture.write("settings.json", &old);
    let store = fixture.store();
    let profile = store.load().unwrap().profile;
    assert_eq!(fixture.read("settings.json"), old);
    assert_eq!(profile.settings.version, 4);
    assert!(profile.settings.restore_groups);
    assert!(profile.settings.automatic_rules);
    assert!(profile.settings.hover_scroll);
    assert_eq!(profile.settings.theme_id, "frost");
    assert_eq!(profile.settings.selected_workspace, "existing");
    assert_eq!(profile.settings.current().name, "Project");
    assert_eq!(profile.settings.current().capacity, 25);
    assert_eq!(profile.settings.current().columns, 0);
    assert_eq!(profile.settings.workspaces[1].capacity, 1);
    assert_ne!(profile.settings.workspaces[1].id, "existing");
    store.save(&profile).unwrap();
    assert_eq!(fixture.read("settings.json")["Version"], 4);
    assert_eq!(fixture.read("settings.json.bak"), old);
}

#[test]
fn backup_survives_corruption_repair_and_repeated_atomic_save() {
    let fixture = Scratch::new();
    let store = fixture.store();
    let mut profile = store.load().unwrap().profile;
    profile.groups.panels.push(SavedPanel {
        id: "first".into(),
        ..SavedPanel::default()
    });
    store.save(&profile).unwrap();
    assert!(!fixture.0.join("groups.json.bak").exists());
    profile.groups.panels[0].id = "second".into();
    store.save(&profile).unwrap();
    profile.groups.panels[0].id = "third".into();
    store.save(&profile).unwrap();
    assert_eq!(fixture.read("groups.json.bak")["Panels"][0]["Id"], "second");
    assert!(!fixture.0.join("settings.json.bak").exists());

    fs::write(fixture.0.join("groups.json"), b"[broken").unwrap();
    let loaded = store.load().unwrap();
    assert_eq!(loaded.warnings.len(), 1);
    assert_eq!(
        loaded.warnings[0].recovered_from,
        fixture.0.join("groups.json.bak")
    );
    assert_eq!(loaded.profile.groups.panels[0].id, "second");
    store.save(&loaded.profile).unwrap();
    assert_eq!(fixture.read("groups.json")["Panels"][0]["Id"], "second");
    assert_eq!(fixture.read("groups.json.bak")["Panels"][0]["Id"], "second");
    let quarantined = fs::read_dir(&fixture.0)
        .unwrap()
        .flatten()
        .find(|file| {
            file.file_name()
                .to_string_lossy()
                .starts_with("groups.json.invalid-")
        })
        .unwrap();
    assert_eq!(fs::read(quarantined.path()).unwrap(), b"[broken");
}

#[test]
fn unknown_versions_and_unreadable_profiles_are_never_replaced() {
    let fixture = Scratch::new();
    let store = fixture.store();
    let mut profile = store.load().unwrap().profile;
    store.save(&profile).unwrap();
    let persisted = fixture.read("settings.json");
    profile.settings.theme_id = "light".into();

    let newer = json!({"Version": 19, "Panels": "Future representation"});
    fixture.write("groups.json.bak", &json!({"Version": 1, "Panels": []}));
    fixture.write("groups.json", &newer);
    assert!(matches!(
        store.load(),
        Err(ProfileError::NewerVersion { version: 19, .. })
    ));
    assert!(matches!(
        store.save(&profile),
        Err(ProfileError::NewerVersion { version: 19, .. })
    ));
    assert_eq!(fixture.read("groups.json"), newer);
    assert_eq!(fixture.read("settings.json"), persisted);
    assert!(
        !fs::read_dir(&fixture.0)
            .unwrap()
            .flatten()
            .any(|file| file.file_name().to_string_lossy().contains(".tmp-"))
    );

    fs::write(fixture.0.join("groups.json"), b"broken").unwrap();
    fs::write(fixture.0.join("groups.json.bak"), b"also broken").unwrap();
    assert!(matches!(store.load(), Err(ProfileError::Recovery { .. })));
    assert!(matches!(
        store.save(&profile),
        Err(ProfileError::Recovery { .. })
    ));
    assert_eq!(fs::read(fixture.0.join("groups.json")).unwrap(), b"broken");
    assert_eq!(
        fs::read(fixture.0.join("groups.json.bak")).unwrap(),
        b"also broken"
    );
}

#[test]
fn save_respects_writer_lock_and_default_preview_data_path() {
    let fixture = Scratch::new();
    let store = fixture.store();
    let profile = store.load().unwrap().profile;
    let guard = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(fixture.0.join(".windowdock-profile.lock"))
        .unwrap();
    guard.try_lock().unwrap();
    assert!(matches!(store.save(&profile), Err(ProfileError::Io { .. })));
    assert!(!fixture.0.join("settings.json").exists());
    drop(guard);
    store.save(&profile).unwrap();
    assert!(fixture.0.join("settings.json").exists());

    let default = ProfileStore::preview_default().unwrap();
    assert_eq!(default.path().file_name().unwrap(), "data-rust");
    assert_ne!(
        default.path().file_name().unwrap(),
        Path::new("data").as_os_str()
    );
}

#[cfg(windows)]
#[test]
fn interrupted_profile_save_finishes_both_files_after_releasing_the_groups_lock() {
    use std::os::windows::fs::OpenOptionsExt as _;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};

    let fixture = Scratch::new();
    let store = fixture.store();
    let mut profile = store.load().unwrap().profile;
    let old_tab = profile.settings.current().id.clone();
    profile.groups.panels.push(SavedPanel {
        id: "window".into(),
        workspace_id: old_tab.clone(),
        ..SavedPanel::default()
    });
    store.save(&profile).unwrap();
    let guard = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(fixture.0.join("groups.json"))
        .unwrap();

    let new_tab = profile.settings.new_workspace("Destination").id.clone();
    profile.settings.workspaces.retain(|tab| tab.id == new_tab);
    profile.settings.selected_workspace.clone_from(&new_tab);
    profile.groups.panels[0].workspace_id.clone_from(&new_tab);
    assert!(matches!(store.save(&profile), Err(ProfileError::Io { .. })));
    assert!(fixture.0.join(".windowdock-profile-save.json").is_file());
    assert_eq!(fixture.read("settings.json")["SelectedWorkspace"], new_tab);
    assert_eq!(
        fixture.read("groups.json")["Panels"][0]["WorkspaceId"],
        old_tab
    );
    assert!(store.load().is_err());

    drop(guard);
    let recovered = fixture.store().load().unwrap().profile;
    assert_eq!(recovered.settings.selected_workspace, new_tab);
    assert_eq!(recovered.groups.panels[0].workspace_id, new_tab);
    assert_eq!(
        fixture.read("settings.json.bak")["SelectedWorkspace"],
        old_tab
    );
    assert_eq!(
        fixture.read("groups.json.bak")["Panels"][0]["WorkspaceId"],
        old_tab
    );
    assert!(fs::read_dir(&fixture.0).unwrap().all(|entry| {
        let name = entry.unwrap().file_name();
        !name.to_string_lossy().contains(".tmp-") && name != ".windowdock-profile-save.json"
    }));
}

#[test]
fn lost_save_stage_restores_only_the_verified_previous_pair() {
    let fixture = Scratch::new();
    let store = fixture.store();
    let mut profile = store.load().unwrap().profile;
    let old_tab = profile.settings.current().id.clone();
    profile.groups.panels.push(SavedPanel {
        id: "window".into(),
        workspace_id: old_tab.clone(),
        ..SavedPanel::default()
    });
    store.save(&profile).unwrap();
    let old_settings = fs::read(fixture.0.join("settings.json")).unwrap();
    let old_groups = fs::read(fixture.0.join("groups.json")).unwrap();
    let new_tab = profile.settings.new_workspace("Destination").id.clone();
    profile.settings.workspaces.retain(|tab| tab.id == new_tab);
    profile.settings.selected_workspace.clone_from(&new_tab);
    profile.groups.panels[0].workspace_id.clone_from(&new_tab);
    let new_settings = serde_json::to_vec(&profile.settings).unwrap();
    let new_groups = serde_json::to_vec(&profile.groups).unwrap();

    let journal = ".windowdock-profile-save.json";
    let settings_stage = format!("settings.json.tmp-{}", new_id());
    let groups_stage = format!("groups.json.tmp-{}", new_id());
    fixture.write(journal, &json!({
        "Version": 2,
        "Settings": save_entry(&settings_stage, &new_settings, &old_settings, "settings.json.bak"),
        "Groups": save_entry(&groups_stage, &new_groups, &old_groups, "groups.json.bak")
    }));
    // The settings replacement succeeded. The groups stage was later truncated.
    fs::write(fixture.0.join("settings.json"), &new_settings).unwrap();
    fs::write(fixture.0.join(&groups_stage), b"corrupt").unwrap();
    fs::write(fixture.0.join("settings.json.bak"), b"{}").unwrap();

    let error = store.load().unwrap_err().to_string();
    assert!(error.contains("previous profile pair cannot be verified"));
    assert!(error.contains("--data-dir"));
    assert_eq!(
        fs::read(fixture.0.join("settings.json")).unwrap(),
        new_settings
    );
    assert_eq!(fs::read(fixture.0.join("groups.json")).unwrap(), old_groups);
    assert!(fixture.0.join(journal).is_file());

    fs::write(fixture.0.join("settings.json.bak"), &old_settings).unwrap();
    let recovered = store.load().unwrap().profile;
    assert_eq!(recovered.settings.selected_workspace, old_tab);
    assert_eq!(recovered.groups.panels[0].workspace_id, old_tab);
    assert_eq!(
        fs::read(fixture.0.join("settings.json.bak")).unwrap(),
        old_settings
    );
    assert_eq!(fs::read(fixture.0.join(&groups_stage)).unwrap(), b"corrupt");
    assert!(!fixture.0.join(journal).exists());
    assert!(fs::read_dir(&fixture.0).unwrap().flatten().any(|entry| {
        entry
            .file_name()
            .to_string_lossy()
            .starts_with("settings.json.invalid-")
            && fs::read(entry.path()).unwrap() == new_settings
    }));
}

#[test]
fn interrupted_rollback_stays_on_the_previous_pair_even_if_staging_reappears() {
    let fixture = Scratch::new();
    let store = fixture.store();
    let mut profile = store.load().unwrap().profile;
    store.save(&profile).unwrap();
    let old_name = profile.settings.current().name.clone();
    let old_settings = fs::read(fixture.0.join("settings.json")).unwrap();
    profile.settings.workspaces[0].name = "New workspace".into();
    profile.groups.panels.push(SavedPanel {
        id: "pending".into(),
        ..SavedPanel::default()
    });
    let new_settings = serde_json::to_vec(&profile.settings).unwrap();
    let new_groups = serde_json::to_vec(&profile.groups).unwrap();
    let settings_stage = format!("settings.json.tmp-{}", new_id());
    let groups_stage = format!("groups.json.tmp-{}", new_id());
    let journal = ".windowdock-profile-save.json";
    fixture.write(journal, &json!({
        "Version": 2, "Rollback": true,
        "Settings": save_entry(&settings_stage, &new_settings, &old_settings, "settings.json.bak"),
        "Groups": {"Staged": groups_stage, "Retention": null, "Digest": digest(&new_groups), "Previous": "Absent"}
    }));
    // The first rollback step already restored settings. The groups file was
    // absent before the save, but now holds the new data and must be retained.
    fs::write(fixture.0.join(&settings_stage), &new_settings).unwrap();
    fs::write(fixture.0.join("groups.json"), &new_groups).unwrap();

    let recovered = store.load().unwrap().profile;
    assert_eq!(recovered.settings.current().name, old_name);
    assert!(recovered.groups.panels.is_empty());
    assert!(!fixture.0.join("groups.json").exists());
    assert!(!fixture.0.join(journal).exists());
    assert!(fs::read_dir(&fixture.0).unwrap().flatten().any(|entry| {
        entry
            .file_name()
            .to_string_lossy()
            .starts_with("groups.json.invalid-")
            && fs::read(entry.path()).unwrap() == new_groups
    }));
}

#[test]
fn completed_prototype_journal_ignores_damaged_duplicate_staging_files() {
    let fixture = Scratch::new();
    let store = fixture.store();
    let profile = store.load().unwrap().profile;
    store.save(&profile).unwrap();
    let settings = fs::read(fixture.0.join("settings.json")).unwrap();
    let groups = fs::read(fixture.0.join("groups.json")).unwrap();
    let settings_stage = format!("settings.json.tmp-{}", new_id());
    let groups_stage = format!("groups.json.tmp-{}", new_id());
    let journal = ".windowdock-profile-save.json";
    fixture.write(
        journal,
        &json!({
            "Version": 1,
            "Settings": {"Staged": settings_stage, "Retention": null, "Digest": digest(&settings)},
            "Groups": {"Staged": groups_stage, "Retention": null, "Digest": digest(&groups)}
        }),
    );
    fs::write(fixture.0.join(&settings_stage), b"damaged copy").unwrap();

    let loaded = store.load().unwrap().profile;
    assert_eq!(loaded.settings.current().id, profile.settings.current().id);
    assert_eq!(
        fs::read(fixture.0.join(settings_stage)).unwrap(),
        b"damaged copy"
    );
    assert!(!fixture.0.join(journal).exists());
}

fn save_entry(stage: &str, updated: &[u8], previous: &[u8], backup: &str) -> Value {
    json!({
        "Staged": stage, "Retention": backup, "Digest": digest(updated),
        "Previous": {"Verified": digest(previous)}
    })
}

fn digest(bytes: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).into()
}

#[test]
fn full_reset_recovers_when_an_interrupted_save_cannot_be_read() {
    let fixture = Scratch::new();
    let store = fixture.store().with_default_workspace("Проекты");
    let mut profile = store.load().unwrap().profile;
    profile.settings.theme_id = "frost".into();
    profile.groups.panels.push(SavedPanel {
        id: "old".into(),
        ..SavedPanel::default()
    });
    store.save(&profile).unwrap();
    fs::write(fixture.0.join(".windowdock-profile-save.json"), b"corrupt").unwrap();
    assert!(matches!(store.load(), Err(ProfileError::Invalid { .. })));
    store
        .queue_reset(ResetOptions::ALL, &HashSet::new())
        .unwrap();
    assert_eq!(store.apply_pending_reset().unwrap(), ResetOptions::ALL);
    let reset = store.load().unwrap().profile;
    assert_eq!(reset.settings.current().name, "Проекты");
    assert!(reset.groups.panels.is_empty());
    assert!(!fixture.0.join(".windowdock-profile-save.json").exists());
}

#[test]
fn selected_reset_preserves_live_roles_and_removes_only_selected_data() {
    let fixture = Scratch::new();
    let store = fixture.store();
    let mut profile = store.load().unwrap().profile;
    let tab_id = profile.settings.current().id.clone();
    let tab = profile.settings.workspace_mut(&tab_id).unwrap();
    tab.active_panel_id = Some("live".into());
    tab.pinned_panel_id = Some("pending".into());
    tab.layout_slot_count = 11;
    tab.custom_layout = Some(json!({
        "First": {"PanelId": "live"},
        "Second": {"PanelId": "pending", "FutureLeaf": ["keep"]}
    }));
    profile.settings.theme_id = "beams".into();
    profile.settings.reopen_terminal = true;
    profile.settings.projects.push(json!({
        "Id": "project", "RestoreOnStartup": true,
        "Commands": [{"Program": "cmd", "ResumeSessionKey": "session"}]
    }));
    profile.settings.display_layout_profiles.push(json!({
        "Tabs": [{
            "TabId": &tab_id, "PinnedPanelId": "pending",
            "PanelSlots": [{"Key": "pending", "Value": 4}, {"Key": "live", "Value": 6}]
        }]
    }));
    profile.groups.panels = vec![
        SavedPanel {
            id: "live".into(),
            workspace_id: tab_id.clone(),
            process_name: "agent".into(),
            order: 6,
            keep_terminal_history: true,
            ..SavedPanel::default()
        },
        SavedPanel {
            id: "pending".into(),
            workspace_id: tab_id,
            process_name: "terminal".into(),
            process_id: 104,
            process_start_ticks: 209,
            handle: 415,
            order: UNASSIGNED_SLOT,
            ..SavedPanel::default()
        },
    ];
    store.save(&profile).unwrap();
    assert_eq!(fixture.read("groups.json")["Panels"][1]["Order"], -1);
    assert_eq!(
        store.load().unwrap().profile.groups.panels[1].order,
        UNASSIGNED_SLOT
    );
    fs::copy(
        fixture.0.join("settings.json"),
        fixture.0.join("settings.json.bak"),
    )
    .unwrap();
    fs::copy(
        fixture.0.join("groups.json"),
        fixture.0.join("groups.json.bak"),
    )
    .unwrap();
    let history = fixture.0.join("terminal-history");
    fs::create_dir(&history).unwrap();
    let owned_text = history.join(format!("{}.txt", new_id()));
    let other_text = history.join("notes.txt");
    let inbox = fixture.0.join("agent-inbox.json");
    for path in [&owned_text, &other_text, &inbox] {
        fs::write(path, "fixture").unwrap();
    }

    let options =
        ResetOptions::PENDING_WINDOWS | ResetOptions::STARTUP | ResetOptions::TERMINAL_HISTORY;
    store
        .queue_reset(options, &HashSet::from(["pending".into()]))
        .unwrap();
    let request = fixture.read("profile-reset.json");
    assert_eq!(request["Options"], options.bits());
    assert_eq!(request["PendingIds"], json!(["pending"]));
    assert!(owned_text.exists());
    assert!(store.save(&profile).is_err());
    assert_eq!(store.apply_pending_reset().unwrap(), options);
    assert_eq!(store.apply_pending_reset().unwrap(), ResetOptions::NONE);
    let state = store.load().unwrap().profile;
    assert_eq!(state.settings.theme_id, "beams");
    assert!(!state.settings.reopen_terminal);
    assert_eq!(state.settings.projects[0]["RestoreOnStartup"], false);
    assert_eq!(
        state.settings.projects[0]["Commands"][0]["ResumeSessionKey"],
        "session"
    );
    assert_eq!(state.groups.panels.len(), 1);
    assert_eq!(state.groups.panels[0].id, "live");
    assert_eq!(state.groups.panels[0].order, 6);
    assert!(!state.groups.panels[0].keep_terminal_history);
    assert_eq!(state.groups.suppressed, ["104:209:415"]);
    assert_eq!(
        state.settings.current().active_panel_id.as_deref(),
        Some("live")
    );
    assert!(state.settings.current().pinned_panel_id.is_none());
    assert_eq!(
        state.settings.current().custom_layout.as_ref().unwrap()["Second"],
        json!({"FutureLeaf": ["keep"]})
    );
    assert_eq!(
        state.settings.display_layout_profiles[0]["Tabs"][0]["PanelSlots"],
        json!([{"Key": "live", "Value": 6}])
    );
    assert!(!owned_text.exists());
    assert!(other_text.exists() && inbox.exists());
    assert!(!fixture.0.join("settings.json.bak").exists());
    assert!(!fixture.0.join("groups.json.bak").exists());
}

#[test]
fn reset_preflight_keeps_request_for_retry_and_protects_unmanaged_files() {
    let fixture = Scratch::new();
    let store = fixture.store();
    let snapshots = fixture.0.join("workspace-snapshots");
    fs::create_dir(&snapshots).unwrap();
    let conflict = snapshots.join(format!("{}.json", new_id()));
    fs::create_dir(&conflict).unwrap();
    let snapshot = snapshots.join(format!("{}.json", new_id()));
    let manual_template = snapshots.join("my-template.json");
    let log = fixture.0.join("WindowDock.log");
    let old_invalid = fixture.0.join("settings.json.invalid-20261104-091000");
    let rust_invalid = fixture.0.join(format!("groups.json.invalid-{}", new_id()));
    let journal = fixture.0.join(format!("session-900-{}.json", new_id()));
    let inbox = fixture.0.join("agent-inbox.json");
    let manual_copy = fixture.0.join("settings.json.invalid-20269999-999999");
    for path in [
        &snapshot,
        &manual_template,
        &manual_copy,
        &log,
        &old_invalid,
        &rust_invalid,
        &journal,
        &inbox,
    ] {
        fs::write(path, "fixture").unwrap();
    }

    let no_ids = HashSet::new();
    let options = ResetOptions::SNAPSHOTS | ResetOptions::DIAGNOSTICS;
    store.queue_reset(options, &no_ids).unwrap();
    assert!(store.apply_pending_reset().is_err());
    assert!(fixture.0.join("profile-reset.json").exists());
    assert!(snapshot.exists() && log.exists());
    fs::remove_dir(&conflict).unwrap();
    assert_eq!(store.apply_pending_reset().unwrap(), options);
    assert!(!snapshot.exists() && !log.exists() && !old_invalid.exists() && !rust_invalid.exists());
    assert!(manual_template.exists() && manual_copy.exists() && inbox.exists() && journal.exists());

    fs::write(fixture.0.join("settings.json"), "[broken").unwrap();
    store.queue_reset(ResetOptions::ALL, &no_ids).unwrap();
    assert!(store.cancel_reset().unwrap());
    assert!(inbox.exists());
    store.queue_reset(ResetOptions::ALL, &no_ids).unwrap();
    assert_eq!(store.apply_pending_reset().unwrap(), ResetOptions::ALL);
    let fresh = store.load().unwrap().profile;
    assert_eq!(fresh.settings.current().name, "Agents");
    assert!(fresh.groups.panels.is_empty());
    assert!(!inbox.exists());
    assert!(manual_template.exists() && journal.exists());
}

#[test]
fn snapshots_report_layout_diffs_and_restore_exact_window_identity() {
    let fixture = Scratch::new();
    let store = fixture.store();
    let mut profile = store.load().unwrap().profile;
    let first = profile.settings.current().id.clone();
    let other = profile.settings.new_workspace("Other").id.clone();
    let tab = profile.settings.workspace_mut(&first).unwrap();
    tab.presentation_display = Some("old-display".into());
    tab.pinned_panel_id = Some("old-role".into());
    tab.custom_layout = Some(json!({"PanelId": "old-role"}));
    profile.settings.rules = vec![
        json!({"Id": "before", "WorkspaceId": &first, "Enabled": true}),
        json!({"Id": "unaltered", "WorkspaceId": &other, "Enabled": true}),
    ];
    let mut terminal = SavedPanel {
        id: "old-role".into(),
        alias: "Saved alias".into(),
        workspace_id: first.clone(),
        process_id: 104,
        process_start_ticks: 209,
        handle: 415,
        order: 4,
        ..SavedPanel::default()
    };
    profile.groups.panels = vec![
        terminal.clone(),
        SavedPanel {
            id: "offline".into(),
            workspace_id: first.clone(),
            order: 7,
            ..SavedPanel::default()
        },
        SavedPanel {
            id: "unrelated".into(),
            workspace_id: other.clone(),
            ..SavedPanel::default()
        },
    ];
    let snapshot = WorkspaceSnapshot::capture(&profile, "Before work");
    store.save_snapshot(&snapshot).unwrap();
    let invalid = fixture
        .0
        .join("workspace-snapshots")
        .join(format!("{}.json", new_id()));
    fs::write(invalid, b"invalid").unwrap();
    let mut library = store.list_snapshots().unwrap();
    assert_eq!(library.warnings.len(), 1);
    let snapshot = library.snapshots.pop().unwrap();
    assert_eq!(snapshot.name, "Before work");
    assert!(
        snapshot
            .compare(&profile)
            .iter()
            .all(|tab| tab.change == SnapshotChange::Same)
    );

    terminal.id = "new-role".into();
    terminal.hook_sessions.push("codex:current".into());
    terminal.alias = "Live alias".into();
    terminal.workspace_id = other.clone();
    profile.groups.panels[0] = terminal;
    profile.groups.panels.push(SavedPanel {
        id: "extra".into(),
        workspace_id: first.clone(),
        order: 3,
        ..SavedPanel::default()
    });
    profile.settings.rules = vec![
        json!({"Id": "new-rule", "WorkspaceId": &first, "Enabled": true}),
        json!({"Id": "exclusion", "WorkspaceId": &first, "Exclude": true}),
        json!({"Id": "unaltered", "WorkspaceId": &other, "Enabled": true}),
    ];
    assert_eq!(
        snapshot.compare(&profile)[0].change,
        SnapshotChange::Modified
    );
    let plan = snapshot
        .plan_restore(
            &profile,
            Some(&first),
            &HashSet::from(["new-role".into(), "extra".into(), "unrelated".into()]),
            &HashSet::new(),
        )
        .unwrap();
    assert_eq!(plan.release_roles, ["extra"]);
    assert_eq!(plan.profile.settings.current().id, first);
    assert_eq!(
        plan.profile.settings.current().pinned_panel_id.as_deref(),
        Some("new-role")
    );
    assert!(
        plan.profile
            .settings
            .current()
            .presentation_display
            .is_none()
    );
    assert_eq!(
        plan.profile
            .settings
            .current()
            .custom_layout
            .as_ref()
            .unwrap()["PanelId"],
        "new-role"
    );
    let rule_ids = plan
        .profile
        .settings
        .rules
        .iter()
        .map(|rule| rule["Id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(rule_ids, ["exclusion", "before", "unaltered"]);
    let kept = plan
        .profile
        .groups
        .panels
        .iter()
        .find(|role| role.id == "new-role")
        .unwrap();
    assert_eq!(kept.workspace_id, first);
    assert_eq!(kept.order, 4);
    assert_eq!(kept.alias, "Saved alias");
    assert_eq!(kept.hook_sessions, ["codex:current"]);
    assert!(
        plan.profile
            .groups
            .panels
            .iter()
            .any(|role| role.id == "offline" && role.last_seen_utc > 0)
    );
    assert!(
        plan.profile
            .groups
            .panels
            .iter()
            .any(|role| role.id == "unrelated" && role.workspace_id == other)
    );
}

#[test]
fn templates_export_only_portable_data_and_require_mapped_rule_constraints() {
    let fixture = Scratch::new();
    let mut profile = fixture.store().load().unwrap().profile;
    let old_id = profile.settings.current().id.clone();
    let tab = profile.settings.workspace_mut(&old_id).unwrap();
    tab.presentation_display = Some("private-display-id".into());
    tab.virtual_desktop = Some("private-virtual-desktop".into());
    tab.background_mode = "image".into();
    tab.background_path = r"C:\private\wallpaper.png".into();
    tab.pinned_panel_id = Some("private-panel-id".into());
    tab.custom_layout = Some(json!({
        "PanelId": "private-panel-id", "FuturePrivateState": r"C:\private\future.txt"
    }));
    tab.extra
        .insert("UnknownSecret".into(), json!("local-secret"));
    profile.settings.rules.push(json!({
        "Id": "private-rule-id", "Name": "Terminals", "WorkspaceId": &old_id,
        "ProcessPattern": "terminal", "ExecutablePattern": r"C:\private\pwsh.exe",
        "DirectoryPattern": r"C:\private\work\*", "Enabled": true, "UnknownSecret": "local-secret"
    }));

    let path = fixture.0.join("workspaces.json");
    let template = WorkspaceTemplate::capture(&profile).unwrap();
    template.save(&path).unwrap();
    for denied in ["private", "local-secret", &old_id] {
        assert!(!fs::read_to_string(&path).unwrap().contains(denied));
    }
    let template = WorkspaceTemplate::read(&path).unwrap();
    let incomplete = template
        .map(&HashMap::new(), &HashSet::new(), true)
        .unwrap();
    assert_eq!(incomplete.skipped_rules, 1);
    assert_eq!(incomplete.tabs[0].background_mode, "solid");
    assert!(incomplete.tabs[0].pinned_panel_id.is_none());
    let map = template
        .bindings()
        .into_iter()
        .map(|binding| {
            let value = match binding.kind.label() {
                "Directory" => r"D:\new\*",
                "Executable" => r"D:\new\pwsh.exe",
                "Image" => r"D:\new\wallpaper.png",
                "Display" => "local-display",
                kind => panic!("unexpected binding {kind}"),
            };
            (binding.id, value.to_owned())
        })
        .collect();
    let mapped = template
        .map(&map, &HashSet::from(["local-display".into()]), false)
        .unwrap();
    assert_eq!(mapped.skipped_rules, 0);
    assert_ne!(mapped.tabs[0].id, old_id);
    assert_eq!(mapped.rules[0]["Enabled"], false);
    assert_eq!(mapped.rules[0]["WorkspaceId"], mapped.tabs[0].id);
    assert_eq!(mapped.rules[0]["ExecutablePattern"], r"D:\new\pwsh.exe");
    assert!(profile.apply_template(mapped));
    assert_eq!(
        profile.settings.current().presentation_display.as_deref(),
        Some("local-display")
    );
    assert_eq!(
        profile.settings.current().background_path,
        r"D:\new\wallpaper.png"
    );
    assert_eq!(profile.settings.workspaces.len(), 2);
}
