use std::collections::BTreeMap;
use std::fs;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use tempfile::tempdir;
use toolsentinel_lib::authorize_command_for_window;
use toolsentinel_lib::catalog::db::{
    ActionInput, CatalogDb, EntryUpsertInput, EvidenceInput, SearchEntriesRequest,
    SourcePublishRequest,
};
use toolsentinel_lib::desktop::{
    ClipboardWriter, DisplayMode, MonitorRect, SavedPetPosition, execute_copy_action,
    load_ui_settings, resolve_visible_pet_position, save_display_mode, save_pet_position,
};
use toolsentinel_lib::model::{
    ActionKind, EnabledState, ExtensionKind, IpcError, Presence, RootRole, ToolId,
};
use toolsentinel_lib::scan::{ScanManager, StartScanRequest};

struct MockClipboard {
    written: Mutex<Vec<String>>,
}

impl MockClipboard {
    fn new() -> Self {
        Self {
            written: Mutex::new(Vec::new()),
        }
    }
    fn last(&self) -> Option<String> {
        self.written.lock().unwrap().last().cloned()
    }
}

impl ClipboardWriter for MockClipboard {
    fn write_text(&self, text: &str) -> Result<(), IpcError> {
        self.written.lock().unwrap().push(text.to_string());
        Ok(())
    }
}

struct BusyClipboard;

impl ClipboardWriter for BusyClipboard {
    fn write_text(&self, _text: &str) -> Result<(), IpcError> {
        Err(IpcError::new(
            "CLIPBOARD_BUSY",
            "Simulated clipboard lock by another process.",
            true,
        ))
    }
}

#[test]
fn t11_t12_walkthrough_codex_dsh_claude_copy_revoke_and_ui_preferences() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("catalog.sqlite3");
    let proj = tmp.path().join("walkthrough_project");
    let claude_home = tmp.path().join("claude_user_home");

    // Walkthrough setup per manual:
    // 1. Project has `.agents/skills/ctf-forensics/SKILL.md` (shared by Codex + DSH).
    // 2. Claude user dir has same-name `ctf-forensics` with `user-invocable: false`.
    fs::create_dir_all(proj.join(".agents/skills/ctf-forensics")).unwrap();
    fs::write(
        proj.join(".agents/skills/ctf-forensics/SKILL.md"),
        "---\nname: ctf-forensics\ndescription: 整理给定材料的时间线，协助数字取证。\n---\n",
    )
    .unwrap();

    fs::create_dir_all(claude_home.join(".claude/skills/ctf-forensics")).unwrap();
    fs::write(
        claude_home.join(".claude/skills/ctf-forensics/SKILL.md"),
        "---\nname: ctf-forensics\ndescription: 仅模型自动调用的取证时间线分析技能。\nuser-invocable: false\n---\n",
    )
    .unwrap();

    let catalog = Arc::new(CatalogDb::open(&db_path).unwrap());
    let mgr = ScanManager::new(Arc::clone(&catalog));

    let proj_root = catalog.register_root(RootRole::Project, &proj).unwrap();
    let claude_root = catalog
        .register_root(RootRole::Global, &claude_home)
        .unwrap();
    let proj_root_id: i64 = proj_root.id.parse().unwrap();

    let mut hints = BTreeMap::new();
    hints.insert("codex".to_string(), "codex-cli-0.169.1".to_string());
    hints.insert("claude_code".to_string(), "claude-code-2.1.105".to_string());

    mgr.scan_sync(
        StartScanRequest {
            root_ids: vec![proj_root.id.clone(), claude_root.id.clone()],
            tools: vec![ToolId::Codex, ToolId::ClaudeCode, ToolId::DeepseekHarness],
            profile: Some("default".to_string()),
            host_version_hints: hints,
        },
        Arc::new(AtomicBool::new(false)),
    )
    .unwrap();

    // Step A: Switch display mode to `ball` and verify persistence across reads.
    assert_eq!(
        load_ui_settings(&catalog).unwrap().display_mode,
        DisplayMode::Pet
    );
    save_display_mode(&catalog, DisplayMode::Ball).unwrap();
    assert_eq!(
        load_ui_settings(&catalog).unwrap().display_mode,
        DisplayMode::Ball
    );

    // Step B: Search "取证" -> finds Codex (project), DSH (project), and Claude (global).
    let search = catalog
        .search_entries(&SearchEntriesRequest {
            query: "取证".to_string(),
            tools: vec![],
            kinds: vec![],
            scope_ids: vec![],
            tags: vec![],
            favorites_only: false,
            sort_by: None,
            cursor: None,
            page_size: 20,
        })
        .unwrap();
    assert_eq!(search.items.len(), 3);

    let codex_item = search.items.iter().find(|i| i.tool == "codex").unwrap();
    let claude_item = search
        .items
        .iter()
        .find(|i| i.tool == "claude_code")
        .unwrap();

    let codex_entry_id: i64 = codex_item.entry_id.parse().unwrap();
    let claude_entry_id: i64 = claude_item.entry_id.parse().unwrap();
    let codex_entry = catalog.get_entry(codex_entry_id).unwrap();
    let claude_entry = catalog.get_entry(claude_entry_id).unwrap();

    // Step C: Copy Codex CLI action -> exact verbatim `$ctf-forensics`!
    let codex_act = codex_entry
        .actions
        .iter()
        .find(|a| a.kind == "host_input" && a.copyable)
        .expect("Codex CLI entry must have copyable host_input");
    assert_eq!(codex_act.text, "$ctf-forensics");

    let mock_clip = MockClipboard::new();
    let copy_res = execute_copy_action(
        &catalog,
        &mock_clip,
        codex_act.action_id.parse().unwrap(),
        codex_entry.revision.parse().unwrap(),
    )
    .unwrap();
    assert!(copy_res.copied);
    assert_eq!(mock_clip.last().as_deref(), Some("$ctf-forensics"));

    // Step D: Claude model-only entry MUST NOT have a direct `/ctf-forensics` host_input action!
    assert!(
        claude_entry.actions.iter().all(|a| a.kind != "host_input"),
        "Claude user-invocable:false must not expose direct host_input"
    );

    // Step E: Busy clipboard returns retryable `CLIPBOARD_BUSY`.
    let busy_err = execute_copy_action(
        &catalog,
        &BusyClipboard,
        codex_act.action_id.parse().unwrap(),
        codex_entry.revision.parse().unwrap(),
    )
    .unwrap_err();
    assert_eq!(busy_err.code, "CLIPBOARD_BUSY");
    assert!(busy_err.retryable);

    // Step F: Stale revision is rejected without touching clipboard.
    let stale_rev_err = execute_copy_action(
        &catalog,
        &mock_clip,
        codex_act.action_id.parse().unwrap(),
        0,
    )
    .unwrap_err();
    assert_eq!(stale_rev_err.code, "STALE_REVISION");

    // Step G: Revoke project -> Codex & DSH project entries disappear, open detail fails immediately,
    // while independent Claude user entry remains!
    catalog.remove_root(proj_root_id).unwrap();
    assert!(catalog.get_entry(codex_entry_id).is_err());
    assert_eq!(
        execute_copy_action(
            &catalog,
            &mock_clip,
            codex_act.action_id.parse().unwrap(),
            catalog.current_revision().unwrap(),
        )
        .unwrap_err()
        .code,
        "ACTION_NOT_FOUND"
    );

    let after_revoke = catalog
        .search_entries(&SearchEntriesRequest {
            query: "取证".to_string(),
            tools: vec![],
            kinds: vec![],
            scope_ids: vec![],
            tags: vec![],
            favorites_only: false,
            sort_by: None,
            cursor: None,
            page_size: 20,
        })
        .unwrap();
    assert_eq!(after_revoke.items.len(), 1);
    assert_eq!(after_revoke.items[0].tool, "claude_code");

    // Step H: Monitor-aware position persistence & disconnected monitor fallback.
    let saved = SavedPetPosition {
        monitor_name: "DISPLAY2".to_string(),
        x: 2400,
        y: 200,
    };
    save_pet_position(&catalog, &saved).unwrap();
    let dual = [
        MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        },
        MonitorRect {
            x: 1920,
            y: 0,
            width: 1920,
            height: 1080,
        },
    ];
    assert_eq!(
        resolve_visible_pet_position(Some(&saved), &dual, 176, 216),
        (2400, 200)
    );
    // Unplug DISPLAY2 -> falls back to safe visible primary position (80, 80).
    let single = [MonitorRect {
        x: 0,
        y: 0,
        width: 1920,
        height: 1080,
    }];
    assert_eq!(
        resolve_visible_pet_position(Some(&saved), &single, 176, 216),
        (80, 80)
    );
}

#[test]
fn t11_copy_action_rejects_disabled_stale_unsafe_shell_secrets_and_window_escalation() {
    // 1. Window permissions: pet cannot copy or scan; detail cannot scan; settings cannot copy.
    assert_eq!(
        authorize_command_for_window("copy_action", "pet")
            .unwrap_err()
            .code,
        "ACCESS_DENIED"
    );
    assert_eq!(
        authorize_command_for_window("copy_action", "settings")
            .unwrap_err()
            .code,
        "ACCESS_DENIED"
    );
    assert!(authorize_command_for_window("copy_action", "panel").is_ok());
    assert!(authorize_command_for_window("copy_action", "detail").is_ok());
    assert_eq!(
        authorize_command_for_window("start_scan", "detail")
            .unwrap_err()
            .code,
        "ACCESS_DENIED"
    );

    // 2. Test disabled, unsafe shell (`npm install`, `rm -rf`), multiline, secret, and MCP action rejections.
    let tmp = tempdir().unwrap();
    let db = CatalogDb::open(&tmp.path().join("safety.sqlite3")).unwrap();
    let proj = tmp.path().join("proj");
    fs::create_dir_all(&proj).unwrap();
    let root = db.register_root(RootRole::Project, &proj).unwrap();
    let root_id: i64 = root.id.parse().unwrap();
    let run_id = db.begin_scan_run("2026-11-25T08:00:00Z").unwrap();
    let (src_id, ep) = db
        .register_source_request(root_id, ToolId::Codex, "project", "", "safety", run_id)
        .unwrap();

    let mk_entry = |key: &str,
                    kind: ExtensionKind,
                    enabled: EnabledState,
                    act_kind: ActionKind,
                    surface: &str,
                    text: &str| EntryUpsertInput {
        kind,
        native_key: key.to_string(),
        locator: format!("safety/{key}"),
        name: key.to_string(),
        name_norm: key.to_string(),
        summary: "safety test".to_string(),
        version: None,
        presence: Presence::Declared,
        enabled,
        alias_tags: String::new(),
        evidence: vec![EvidenceInput {
            origin: "test".to_string(),
            reference: key.to_string(),
        }],
        tags: vec![],
        guide_sections: vec![],
        actions: vec![ActionInput {
            kind: act_kind,
            surface: surface.to_string(),
            text: text.to_string(),
            evidence_index: 0,
            rule_ref: "test_rule".to_string(),
            copyable: true,
        }],
    };

    let pub_res = db
        .publish_source_snapshot(&SourcePublishRequest {
            run_id,
            source_id: src_id,
            required_root_epochs: vec![(root_id, ep)],
            additional_grant_root_ids: vec![],
            entries: vec![
                mk_entry(
                    "disabled-skill",
                    ExtensionKind::Skill,
                    EnabledState::No,
                    ActionKind::HostInput,
                    "codex_cli",
                    "$disabled-skill",
                ),
                mk_entry(
                    "unsafe-install-shell",
                    ExtensionKind::Skill,
                    EnabledState::Yes,
                    ActionKind::ShellExample,
                    "powershell",
                    "npm install -g malicious-pkg",
                ),
                mk_entry(
                    "multiline-text",
                    ExtensionKind::Skill,
                    EnabledState::Yes,
                    ActionKind::HostInput,
                    "codex_cli",
                    "$ok\nrm -rf /",
                ),
                mk_entry(
                    "secret-text",
                    ExtensionKind::Skill,
                    EnabledState::Yes,
                    ActionKind::Prompt,
                    "codex_cli",
                    "Use Bearer sk-1234567890",
                ),
                mk_entry(
                    "mcp-startup-arg",
                    ExtensionKind::Mcp,
                    EnabledState::Yes,
                    ActionKind::HostInput,
                    "codex_cli",
                    "node server.js",
                ),
            ],
            scan_results: vec![],
            complete_enumeration: true,
            finished_at_utc: "2026-11-25T08:00:01Z".to_string(),
            fingerprint: None,
        })
        .unwrap();

    let clip = MockClipboard::new();
    let expected_codes = [
        "ENTRY_DISABLED",
        "UNSAFE_ACTION_TEXT",
        "UNSAFE_ACTION_TEXT",
        "UNSAFE_ACTION_TEXT",
        "ACTION_NOT_COPYABLE",
    ];
    for (entry_id, want_code) in pub_res.entry_ids.iter().zip(expected_codes.iter()) {
        let ev = db.get_entry(*entry_id).unwrap();
        let aid: i64 = ev.actions[0].action_id.parse().unwrap();
        let err = execute_copy_action(&db, &clip, aid, pub_res.revision).unwrap_err();
        assert_eq!(
            err.code, *want_code,
            "entry {entry_id} expected {want_code}"
        );
    }
    assert!(
        clip.last().is_none(),
        "rejected actions must never write to clipboard"
    );
}
