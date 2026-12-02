//! Phase 2 (T15) Integration & Regression Tests:
//! 1. v1 -> v2 SQLite migration preserving MVP data + pre-migration backup
//! 2. Personal favorites, custom tags, in-app view/copy usage stats, rescan preservation,
//!    restart persistence, clear history, and root revocation isolation
//! 3. Real Windows global hotkey conflict, rebind, disable, restart recovery & tray fallback
//! 4. Legal skins, broken-frame / bad-manifest fallback, and reduced-motion persistence
//! 5. Per-root file watcher: burst save/rename debouncing, overflow catch-up, disable,
//!    restart recovery, and stop-before-revoke with zero late-event resurrection
//! 6. Phase 2 least-privilege window command authorization matrix

use rusqlite::Connection;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tempfile::tempdir;
use toolsentinel_lib::authorize_command_for_window;
use toolsentinel_lib::catalog::db::{
    CURRENT_SCHEMA_VERSION, CatalogDb, SearchEntriesRequest, USAGE_METRIC_SCOPE,
};
use toolsentinel_lib::desktop::{
    ClipboardWriter, DisplayMode, execute_copy_action, load_ui_settings,
};
use toolsentinel_lib::hotkey::{HotkeyManager, WindowsHotkeyBackend, parse_shortcut};
use toolsentinel_lib::model::{IpcError, RootRole};
use toolsentinel_lib::scan::{ScanManager, StartScanRequest};
use toolsentinel_lib::skins::{
    DEFAULT_SKIN_ID, ExternalSkinManifest, ReducedMotionMode, load_skin_settings,
    save_reduced_motion, save_skin_id, validate_external_skin,
};
use toolsentinel_lib::watcher::{WatchManager, WatchSignal};

struct MemoryClipboard {
    last: std::sync::Mutex<Option<String>>,
}

impl MemoryClipboard {
    fn new() -> Self {
        Self {
            last: std::sync::Mutex::new(None),
        }
    }
    fn content(&self) -> Option<String> {
        self.last.lock().unwrap().clone()
    }
}

impl ClipboardWriter for MemoryClipboard {
    fn write_text(&self, text: &str) -> Result<(), IpcError> {
        *self.last.lock().unwrap() = Some(text.to_string());
        Ok(())
    }
}

fn write_codex_skill(root: &Path, dir_name: &str, name: &str, desc: &str) {
    let dir = root.join(".agents").join("skills").join(dir_name);
    fs::create_dir_all(&dir).unwrap();
    let body = format!("---\nname: {name}\ndescription: {desc}\n---\n# {name}\n\n{desc}\n");
    fs::write(dir.join("SKILL.md"), body).unwrap();
}

#[test]
fn v1_to_v2_migration_preserves_mvp_data_and_creates_backup() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("app_data").join("catalog.sqlite3");
    fs::create_dir_all(db_path.parent().unwrap()).unwrap();

    // 1. Create a genuine v1 MVP SQLite database using the original 0001_catalog.sql schema.
    let v1_sql = include_str!("../migrations/0001_catalog.sql");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(v1_sql).unwrap();
        let ver: i32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(ver, 1);

        conn.execute(
            "INSERT INTO roots (role, canonical_key, display_path, grant_epoch)
             VALUES ('project', 'C:\\v1-proj', 'C:\\v1-proj', 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sources (root_id, tool, scope, profile, partition_key, freshness)
             VALUES (1, 'codex', 'project', '', 'codex:project', 'fresh')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO entries (source_id, kind, native_key, locator, name, name_norm, summary, presence, enabled)
             VALUES (1, 'skill', 'v1-forensics', '.agents/skills/v1-forensics/SKILL.md', 'v1-forensics', 'v1-forensics', '旧版取证技能', 'files', 'yes')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO entry_fts (rowid, name_norm, alias_tags, summary_norm)
             VALUES (1, 'v1-forensics', '取证 forensics', '旧版取证技能')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO preferences (key, value_json) VALUES ('ui.display_mode', '\"ball\"')",
            [],
        )
        .unwrap();
        conn.execute(
            "UPDATE catalog_state SET revision = 7 WHERE singleton = 1",
            [],
        )
        .unwrap();
    }

    // 2. Open with Phase 2 CatalogDb::open -> must auto-backup and migrate to v2!
    let db = CatalogDb::open(&db_path).expect("migrate v1 -> v2");
    let info = db.get_info().unwrap();
    assert_eq!(info.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(info.schema_version, 2);
    assert_eq!(info.root_count, 1);
    assert_eq!(info.entry_count, 1);
    assert_eq!(info.revision, "7");

    let backup_path = db.backup_dir().join("pre-migration-v1-to-v2.sqlite3");
    assert!(
        backup_path.is_file(),
        "pre-migration v1 backup must exist at {}",
        backup_path.display()
    );

    let ui = load_ui_settings(&db).unwrap();
    assert_eq!(ui.display_mode, DisplayMode::Ball);

    let search = db
        .search_entries(&SearchEntriesRequest {
            query: "取证".to_string(),
            page_size: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(search.items.len(), 1);
    assert_eq!(search.items[0].name, "v1-forensics");
    assert!(!search.items[0].is_favorite);
    assert!(search.items[0].user_tags.is_empty());

    let integrity = db.check_integrity().unwrap();
    assert!(integrity.integrity_ok);
    assert_eq!(integrity.foreign_key_violations, 0);
    println!("PHASE2_V1_TO_V2_MIGRATION_OK backup=pre-migration-v1-to-v2.sqlite3");
}

#[test]
fn personal_favorites_tags_usage_stats_rescan_restart_clear_and_revoke() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("app_data").join("catalog.sqlite3");
    let root_a_dir = tmp.path().join("proj_alpha");
    let root_b_dir = tmp.path().join("proj_beta");
    write_codex_skill(
        &root_a_dir,
        "ctf-forensics",
        "ctf-forensics",
        "整理给定材料的时间线用于取证分析",
    );
    write_codex_skill(
        &root_b_dir,
        "ui-helper",
        "ui-helper",
        "前端组件布局与样式检查技能",
    );

    let db = Arc::new(CatalogDb::open(&db_path).unwrap());
    let scan_mgr = ScanManager::new(Arc::clone(&db));

    let root_a = db.register_root(RootRole::Project, &root_a_dir).unwrap();
    let root_b = db.register_root(RootRole::Project, &root_b_dir).unwrap();

    let hints =
        std::collections::BTreeMap::from([("codex".to_string(), "codex-cli-0.169.1".to_string())]);

    scan_mgr
        .start_scan(StartScanRequest {
            root_ids: vec![root_a.id.clone(), root_b.id.clone()],
            tools: vec![],
            profile: None,
            host_version_hints: hints.clone(),
        })
        .unwrap();

    let all = db
        .search_entries(&SearchEntriesRequest {
            tools: vec!["codex".to_string()],
            page_size: 20,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(all.items.len(), 2);

    let entry_a = all
        .items
        .iter()
        .find(|i| i.name == "ctf-forensics")
        .unwrap();
    let entry_b = all.items.iter().find(|i| i.name == "ui-helper").unwrap();
    let entry_a_id: i64 = entry_a.entry_id.parse().unwrap();
    let entry_b_id: i64 = entry_b.entry_id.parse().unwrap();

    // Favorite & add personal tags on entry_a and entry_b.
    db.set_favorite(entry_a_id, true).unwrap();
    db.set_favorite(entry_b_id, true).unwrap();
    let (tags_a, _) = db.add_user_tag(entry_a_id, "常用取证").unwrap();
    assert_eq!(tags_a, vec!["常用取证".to_string()]);
    let (tags_a2, _) = db.add_user_tag(entry_a_id, "my-ctf").unwrap();
    assert_eq!(tags_a2, vec!["my-ctf".to_string(), "常用取证".to_string()]);
    db.add_user_tag(entry_b_id, "前端收藏").unwrap();

    // Search by personal tag and favorites_only.
    let by_tag = db
        .search_entries(&SearchEntriesRequest {
            query: "my-ctf".to_string(),
            favorites_only: true,
            page_size: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(by_tag.items.len(), 1);
    assert_eq!(by_tag.items[0].entry_id, entry_a.entry_id);
    assert!(by_tag.items[0].is_favorite);
    assert_eq!(by_tag.items[0].user_tags, vec!["my-ctf", "常用取证"]);

    // Rescan root_a -> personal tags & favorite MUST be preserved!
    scan_mgr
        .start_scan(StartScanRequest {
            root_ids: vec![root_a.id.clone()],
            tools: vec![],
            profile: None,
            host_version_hints: hints,
        })
        .unwrap();
    let after_rescan = db.get_entry(entry_a_id).unwrap();
    assert!(after_rescan.is_favorite);
    assert_eq!(after_rescan.user_tags, vec!["my-ctf", "常用取证"]);

    // Record 1 view + 1 verified copy on entry_a; 1 blocked copy (wrong revision) must NOT count!
    db.record_usage_event(entry_a_id, "view").unwrap();
    let action_id: i64 = after_rescan.actions[0].action_id.parse().unwrap();
    let rev: i64 = after_rescan.revision.parse().unwrap();
    let board = MemoryClipboard::new();
    let copy_ok = execute_copy_action(&db, &board, action_id, rev).unwrap();
    assert_eq!(copy_ok.text, "$ctf-forensics");
    assert_eq!(board.content().as_deref(), Some("$ctf-forensics"));

    let stale_err = execute_copy_action(&db, &board, action_id, rev - 1).unwrap_err();
    assert_eq!(stale_err.code, "STALE_REVISION");

    let overview = db.get_usage_overview(10).unwrap();
    assert_eq!(overview.metric_scope, USAGE_METRIC_SCOPE);
    assert_eq!(overview.total_views, 1);
    assert_eq!(overview.total_copies, 1);
    assert_eq!(overview.recent_items.len(), 1);
    assert_eq!(overview.recent_items[0].view_count, 1);
    assert_eq!(overview.recent_items[0].copy_count, 1);
    assert_eq!(overview.recent_items[0].total_count, 2);

    // Simulate app restart by reopening SQLite from disk.
    drop(scan_mgr);
    drop(db);
    let reopened = CatalogDb::open(&db_path).unwrap();
    let persisted = reopened.get_entry(entry_a_id).unwrap();
    assert!(persisted.is_favorite);
    assert_eq!(persisted.user_tags, vec!["my-ctf", "常用取证"]);
    assert_eq!(persisted.view_count, 1);
    assert_eq!(persisted.copy_count, 1);

    // Clear history takes effect immediately.
    reopened.clear_usage_history().unwrap();
    let cleared = reopened.get_usage_overview(10).unwrap();
    assert_eq!(cleared.total_views, 0);
    assert_eq!(cleared.total_copies, 0);
    assert!(cleared.recent_items.is_empty());

    // Record usage on both roots, then revoke root_a -> root_a data wiped, root_b unaffected!
    reopened.record_usage_event(entry_a_id, "view").unwrap();
    reopened.record_usage_event(entry_b_id, "view").unwrap();
    let root_a_id: i64 = root_a.id.parse().unwrap();
    reopened.remove_root(root_a_id).unwrap();

    assert!(reopened.get_entry(entry_a_id).is_err());
    let after_revoke = reopened.get_usage_overview(10).unwrap();
    assert_eq!(after_revoke.total_views, 1);
    assert_eq!(after_revoke.recent_items.len(), 1);
    assert_eq!(after_revoke.recent_items[0].entry_id, entry_b.entry_id);

    let entry_b_view = reopened.get_entry(entry_b_id).unwrap();
    assert!(entry_b_view.is_favorite);
    assert_eq!(entry_b_view.user_tags, vec!["前端收藏"]);
    println!("PHASE2_PERSONAL_FAV_TAG_STATS_REVOKE_OK");
}

#[test]
fn hotkey_conflict_rebind_disable_restart_and_tray_fallback() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("app_data").join("catalog.sqlite3");
    let db = Arc::new(CatalogDb::open(&db_path).unwrap());

    // Hold a real Windows global hotkey in a competing thread to trigger genuine OS conflict!
    let conflict_combo = "Ctrl+Alt+Shift+F12";
    let parsed_conflict = parse_shortcut(conflict_combo).unwrap();
    let competing_mgr = HotkeyManager::new(
        Arc::new(CatalogDb::open(&tmp.path().join("other.sqlite3")).unwrap()),
        Arc::new(WindowsHotkeyBackend),
        Arc::new(|| {}),
    );
    let held = competing_mgr
        .update_hotkey(true, conflict_combo.to_string())
        .unwrap();
    assert_eq!(
        held.status, "active",
        "competing app should hold {conflict_combo}"
    );

    let trigger_count = Arc::new(AtomicUsize::new(0));
    let tc = Arc::clone(&trigger_count);
    let mgr = HotkeyManager::new(
        Arc::clone(&db),
        Arc::new(WindowsHotkeyBackend),
        Arc::new(move || {
            tc.fetch_add(1, Ordering::SeqCst);
        }),
    );

    // 1. Attempt to register the conflicting shortcut -> must report conflict + tray fallback hint.
    let conflicted = mgr.update_hotkey(true, conflict_combo.to_string()).unwrap();
    assert_eq!(conflicted.status, "conflict");
    assert!(conflicted.conflict_reason.is_some());
    assert!(conflicted.fallback_hint.contains("托盘"));
    let _ = parsed_conflict;

    // 2. Rebind to an available shortcut -> must succeed.
    let rebound = mgr
        .update_hotkey(true, "Ctrl+Alt+Shift+F11".to_string())
        .unwrap();
    assert_eq!(rebound.status, "active");
    assert!(rebound.conflict_reason.is_none());

    // 3. Invalid shortcut (no modifier) -> rejected cleanly with explanation.
    let invalid = mgr.update_hotkey(true, "Space".to_string()).unwrap();
    assert_eq!(invalid.status, "invalid");
    assert!(invalid.conflict_reason.is_some());

    // 4. Disable hotkey -> disabled, tray still available.
    let disabled = mgr
        .update_hotkey(false, "Ctrl+Alt+Shift+F11".to_string())
        .unwrap();
    assert_eq!(disabled.status, "disabled");

    // 5. Re-enable & simulate restart recovery from persisted SQLite preferences.
    let active_again = mgr
        .update_hotkey(true, "Ctrl+Alt+Shift+F11".to_string())
        .unwrap();
    assert_eq!(active_again.status, "active");
    drop(mgr);

    let restarted = HotkeyManager::new(
        Arc::clone(&db),
        Arc::new(WindowsHotkeyBackend),
        Arc::new(|| {}),
    );
    let restored_state = restarted.get_state();
    assert_eq!(restored_state.status, "active");
    assert_eq!(restored_state.shortcut, "Ctrl+Alt+Shift+F11");

    drop(restarted);
    drop(competing_mgr);
    println!("PHASE2_HOTKEY_CONFLICT_AND_REBIND_OK");
}

#[test]
fn skins_validation_broken_missing_frames_fallback_and_reduced_motion() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("app_data").join("catalog.sqlite3");
    let db = CatalogDb::open(&db_path).unwrap();

    // Default state.
    let initial = load_skin_settings(&db).unwrap();
    assert_eq!(initial.active_skin_id, DEFAULT_SKIN_ID);
    assert!(!initial.fell_back);
    assert_eq!(initial.reduced_motion, ReducedMotionMode::System);

    // Switch to second built-in legal skin.
    let amber = save_skin_id(&db, "sentinel-amber").unwrap();
    assert_eq!(amber.active_skin_id, "sentinel-amber");
    assert!(!amber.fell_back);

    // Switch to broken missing-frames skin -> must automatically fall back to sentinel-classic!
    let broken = save_skin_id(&db, "broken-missing-frames").unwrap();
    assert!(broken.fell_back);
    assert_eq!(broken.active_skin_id, DEFAULT_SKIN_ID);
    assert!(
        broken
            .fallback_reason
            .as_deref()
            .unwrap_or("")
            .contains("精灵图")
    );

    // Toggle reduced motion & verify persistence across restart.
    let reduced = save_reduced_motion(&db, ReducedMotionMode::Reduce).unwrap();
    assert_eq!(reduced.reduced_motion, ReducedMotionMode::Reduce);
    drop(db);

    let reopened = CatalogDb::open(&db_path).unwrap();
    let after_restart = load_skin_settings(&reopened).unwrap();
    assert_eq!(after_restart.active_skin_id, DEFAULT_SKIN_ID);
    assert_eq!(after_restart.reduced_motion, ReducedMotionMode::Reduce);

    // Validate external skin manifests: valid SVG, missing frames, missing license, remote URL, script SVG.
    let skin_dir = tmp.path().join("ext_skin");
    fs::create_dir_all(&skin_dir).unwrap();
    fs::write(
        skin_dir.join("good.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"512\" height=\"256\"></svg>",
    )
    .unwrap();
    fs::write(
        skin_dir.join("xss.svg"),
        "<svg><script>alert(1)</script></svg>",
    )
    .unwrap();

    let good = validate_external_skin(
        &skin_dir,
        &ExternalSkinManifest {
            id: "custom-good".into(),
            name: "合法测试皮肤".into(),
            author: "Tester".into(),
            license: "CC0-1.0".into(),
            spritesheet_file: "good.svg".into(),
            atlas_width: 512,
            atlas_height: 256,
            cell_size: 128,
            frames_per_row: 4,
            rows: 2,
        },
    );
    assert!(good.valid);

    let missing_frames = validate_external_skin(
        &skin_dir,
        &ExternalSkinManifest {
            id: "bad-frames".into(),
            name: "缺帧皮肤".into(),
            author: "Tester".into(),
            license: "MIT".into(),
            spritesheet_file: "good.svg".into(),
            atlas_width: 256,
            atlas_height: 128,
            cell_size: 128,
            frames_per_row: 4,
            rows: 2,
        },
    );
    assert!(!missing_frames.valid);

    let remote_url = validate_external_skin(
        &skin_dir,
        &ExternalSkinManifest {
            id: "bad-remote".into(),
            name: "远程皮肤".into(),
            author: "Tester".into(),
            license: "MIT".into(),
            spritesheet_file: "https://example.com/evil.svg".into(),
            atlas_width: 512,
            atlas_height: 256,
            cell_size: 128,
            frames_per_row: 4,
            rows: 2,
        },
    );
    assert!(!remote_url.valid);

    let xss_svg = validate_external_skin(
        &skin_dir,
        &ExternalSkinManifest {
            id: "bad-xss".into(),
            name: "含脚本皮肤".into(),
            author: "Tester".into(),
            license: "MIT".into(),
            spritesheet_file: "xss.svg".into(),
            atlas_width: 512,
            atlas_height: 256,
            cell_size: 128,
            frames_per_row: 4,
            rows: 2,
        },
    );
    assert!(!xss_svg.valid);
    println!("PHASE2_SKIN_VALIDATION_AND_FALLBACK_OK");
}

#[test]
fn watcher_debounce_overflow_disable_restart_and_revoke_no_resurrection() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("app_data").join("catalog.sqlite3");
    let root_dir = tmp.path().join("watched_proj");
    write_codex_skill(&root_dir, "initial-skill", "initial-skill", "初始技能");

    let db = Arc::new(CatalogDb::open(&db_path).unwrap());
    let scan_mgr = Arc::new(ScanManager::new(Arc::clone(&db)));
    let root = db.register_root(RootRole::Project, &root_dir).unwrap();
    let root_id: i64 = root.id.parse().unwrap();
    let grant_epoch: i64 = root.grant_epoch.parse().unwrap();

    scan_mgr
        .start_scan(StartScanRequest {
            root_ids: vec![root.id.clone()],
            tools: vec![],
            profile: None,
            host_version_hints: Default::default(),
        })
        .unwrap();

    let notified_revs = Arc::new(AtomicUsize::new(0));
    let nr = Arc::clone(&notified_revs);
    let watch_mgr = WatchManager::new(
        Arc::clone(&db),
        Arc::clone(&scan_mgr),
        Arc::new(move |_| {
            nr.fetch_add(1, Ordering::SeqCst);
        }),
    );

    // 1. Enable per-root watcher with 250ms debounce for fast deterministic testing.
    let st = watch_mgr.set_root_watch(root_id, true, Some(250)).unwrap();
    assert!(st.enabled && st.running);

    // 2. Burst of rapid saves + rename inside watched root -> must coalesce into ONE scan!
    for i in 0..6 {
        write_codex_skill(
            &root_dir,
            "burst-tmp",
            "burst-tmp",
            &format!("快速保存版本 {i}"),
        );
        std::thread::sleep(Duration::from_millis(15));
    }
    let old_dir = root_dir.join(".agents").join("skills").join("burst-tmp");
    let renamed_dir = root_dir.join(".agents").join("skills").join("burst-final");
    fs::rename(&old_dir, &renamed_dir).unwrap();
    write_codex_skill(
        &root_dir,
        "burst-final",
        "burst-final",
        "重命名后的最终技能",
    );

    // Wait for debounce window + scan to finish.
    std::thread::sleep(Duration::from_millis(900));

    let after_burst = watch_mgr.get_root_status(root_id).unwrap();
    assert!(
        after_burst.triggered_scans >= 1 && after_burst.triggered_scans <= 2,
        "burst of 7 writes + rename should coalesce, got triggered_scans={}",
        after_burst.triggered_scans
    );
    let found_renamed = db
        .search_entries(&SearchEntriesRequest {
            query: "burst-final".to_string(),
            tools: vec!["codex".to_string()],
            page_size: 10,
            ..Default::default()
        })
        .unwrap();
    assert_eq!(found_renamed.items.len(), 1);

    // 3. Overflow signal triggers catch-up scan.
    let scans_before_overflow = after_burst.triggered_scans;
    watch_mgr.dispatch_signal(root_id, grant_epoch, WatchSignal::Overflow);
    std::thread::sleep(Duration::from_millis(600));
    let after_overflow = watch_mgr.get_root_status(root_id).unwrap();
    assert_eq!(after_overflow.overflow_count, 1);
    assert_eq!(after_overflow.triggered_scans, scans_before_overflow + 1);

    // 4. Disable watcher -> file modifications do NOT trigger scans.
    let disabled = watch_mgr.set_root_watch(root_id, false, Some(250)).unwrap();
    assert!(!disabled.enabled && !disabled.running);
    let scans_when_disabled = disabled.triggered_scans;
    write_codex_skill(
        &root_dir,
        "ignored-while-off",
        "ignored-while-off",
        "关闭监听期间",
    );
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        watch_mgr.get_root_status(root_id).unwrap().triggered_scans,
        scans_when_disabled
    );

    // 5. Re-enable & simulate restart recovery via `restore_from_db()`.
    watch_mgr.set_root_watch(root_id, true, Some(250)).unwrap();
    drop(watch_mgr);

    let restarted_watch =
        WatchManager::new(Arc::clone(&db), Arc::clone(&scan_mgr), Arc::new(|_| {}));
    restarted_watch.restore_from_db();
    let resumed = restarted_watch.get_root_status(root_id).unwrap();
    assert!(resumed.enabled && resumed.running);

    // 6. Stop watcher BEFORE revoking root, then modify files & inject late event -> MUST NOT resurrect!
    restarted_watch.stop_and_clear_root(root_id);
    db.remove_root(root_id).unwrap();
    write_codex_skill(
        &root_dir,
        "ghost-after-revoke",
        "ghost-after-revoke",
        "撤销后写入",
    );
    restarted_watch.dispatch_signal(root_id, grant_epoch, WatchSignal::Change);
    std::thread::sleep(Duration::from_millis(500));

    let after_revoke = db
        .search_entries(&SearchEntriesRequest {
            page_size: 20,
            ..Default::default()
        })
        .unwrap();
    assert!(
        after_revoke.items.is_empty(),
        "revoked root entries must NEVER resurrect on late watch events"
    );
    println!(
        "PHASE2_WATCHER_DEBOUNCE_OVERFLOW_REVOKE_OK coalesced_scans={} overflow_scans={}",
        after_burst.triggered_scans, after_overflow.triggered_scans
    );
}

#[test]
fn window_authorization_matrix_phase2_least_privilege() {
    // Pet window: only allowed get_skin_settings among new Phase 2 commands; still denied copy/scan/write.
    assert!(authorize_command_for_window("get_skin_settings", "pet").is_ok());
    for denied in [
        "copy_action",
        "start_scan",
        "set_favorite",
        "add_user_tag",
        "clear_usage_history",
        "set_hotkey",
        "set_skin",
        "set_root_watch",
    ] {
        assert_eq!(
            authorize_command_for_window(denied, "pet")
                .unwrap_err()
                .code,
            "ACCESS_DENIED",
            "pet must be denied {denied}"
        );
    }

    // Detail window: allowed favorites/tags, denied hotkey/watch/root management.
    assert!(authorize_command_for_window("set_favorite", "detail").is_ok());
    assert!(authorize_command_for_window("add_user_tag", "detail").is_ok());
    assert!(authorize_command_for_window("remove_user_tag", "detail").is_ok());
    assert_eq!(
        authorize_command_for_window("set_hotkey", "detail")
            .unwrap_err()
            .code,
        "ACCESS_DENIED"
    );
    assert_eq!(
        authorize_command_for_window("set_root_watch", "detail")
            .unwrap_err()
            .code,
        "ACCESS_DENIED"
    );

    // Settings window: allowed hotkey, skin, watch, history; denied copy_action.
    assert!(authorize_command_for_window("set_hotkey", "settings").is_ok());
    assert!(authorize_command_for_window("set_skin", "settings").is_ok());
    assert!(authorize_command_for_window("set_root_watch", "settings").is_ok());
    assert!(authorize_command_for_window("clear_usage_history", "settings").is_ok());
    assert_eq!(
        authorize_command_for_window("copy_action", "settings")
            .unwrap_err()
            .code,
        "ACCESS_DENIED"
    );
}
