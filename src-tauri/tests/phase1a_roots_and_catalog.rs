use rusqlite::Connection;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tempfile::tempdir;
use toolsentinel_lib::authorize_command_for_window;
use toolsentinel_lib::catalog::db::{
    ActionInput, CatalogDb, EntryUpsertInput, EvidenceInput, GuideSectionInput, ScanResultRowInput,
    SourcePublishRequest, TagInput,
};
use toolsentinel_lib::model::{
    ActionKind, EnabledState, ExtensionKind, Presence, RootRole, ToolId,
};
use toolsentinel_lib::roots::{
    FileReadClass, MAX_PLAIN_DOC_BYTES, MAX_STRUCTURED_CONFIG_BYTES, RestrictedReader,
    normalize_authorized_root, validate_path_safety,
};

#[cfg(windows)]
fn create_ntfs_junction(link: &Path, target: &Path) -> Result<(), String> {
    let output = Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            &link.to_string_lossy(),
            &target.to_string_lossy(),
        ])
        .output()
        .map_err(|e| format!("failed to invoke cmd mklink /J: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "mklink /J failed (code {:?}): {}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr)
        ))
    }
}

fn sample_entry(
    native_key: &str,
    locator: &str,
    name: &str,
    summary: &str,
    alias_tags: &str,
) -> EntryUpsertInput {
    EntryUpsertInput {
        kind: ExtensionKind::Skill,
        native_key: native_key.to_string(),
        locator: locator.to_string(),
        name: name.to_string(),
        name_norm: name.to_lowercase(),
        summary: summary.to_string(),
        version: Some("1.0.0".to_string()),
        presence: Presence::Files,
        enabled: EnabledState::Unknown,
        alias_tags: alias_tags.to_string(),
        evidence: vec![EvidenceInput {
            origin: "local_file".to_string(),
            reference: locator.to_string(),
        }],
        tags: vec![TagInput {
            tag: "数字取证".to_string(),
            rule_id: "rule_forensics_v1".to_string(),
            reason: "名称含 forensics".to_string(),
        }],
        guide_sections: vec![GuideSectionInput {
            position: 0,
            title: "用途".to_string(),
            body: summary.to_string(),
            evidence_index: 0,
        }],
        actions: vec![ActionInput {
            kind: ActionKind::HostInput,
            surface: "codex_cli".to_string(),
            text: format!("${native_key}"),
            evidence_index: 0,
            rule_ref: "codex_cli_skill_v1".to_string(),
            copyable: true,
        }],
    }
}

#[test]
fn t05_restricted_reader_chinese_spaces_limits_cancel_and_path_safety() {
    let tmp = tempdir().unwrap();
    let project_root = tmp.path().join("中文 项目 Root");
    let skill_dir = project_root.join(".agents").join("带空格 技能");
    fs::create_dir_all(&skill_dir).unwrap();

    let bom_doc = skill_dir.join("SKILL.md");
    fs::write(&bom_doc, "\u{feff}---\r\nname: 取证工具\r\n---\r\n").unwrap();

    // 1. Chinese + spaces + UTF-8 BOM read succeeds.
    let cancel = Arc::new(AtomicBool::new(false));
    let reader = RestrictedReader::new(&project_root, Arc::clone(&cancel)).unwrap();
    let (text, out) = reader
        .read_file_text(
            Path::new(".agents/带空格 技能/SKILL.md"),
            FileReadClass::PlainDocument,
        )
        .unwrap();
    assert!(text.starts_with("---"));
    assert!(out.relative_locator.ends_with("skill.md"));

    // 2. Unreadable / missing root fails with ROOT_UNAVAILABLE.
    let missing_err = normalize_authorized_root(&tmp.path().join("does-not-exist")).unwrap_err();
    assert_eq!(missing_err.code, "ROOT_UNAVAILABLE");

    // 3. Device paths & UNC paths are rejected.
    assert_eq!(
        validate_path_safety(Path::new(r"\\.\PhysicalDrive0"))
            .unwrap_err()
            .code,
        "ACCESS_DENIED"
    );
    assert_eq!(
        validate_path_safety(Path::new(r"C:\temp\CON.txt"))
            .unwrap_err()
            .code,
        "ACCESS_DENIED"
    );
    assert_eq!(
        validate_path_safety(Path::new(r"\\server\share\skills"))
            .unwrap_err()
            .code,
        "UNSUPPORTED_PATH"
    );

    // 4. Plain document (> 1 MiB) and structured config (> 4 MiB) size limits.
    let big_doc = project_root.join("big.md");
    fs::write(&big_doc, vec![b'a'; (MAX_PLAIN_DOC_BYTES + 1) as usize]).unwrap();
    let err = reader
        .read_file_bytes(&big_doc, FileReadClass::PlainDocument)
        .unwrap_err();
    assert_eq!(err.code, "SIZE_LIMIT_EXCEEDED");
    // Same 1 MiB + 1 file is still allowed under StructuredConfig (<= 4 MiB).
    assert!(
        reader
            .read_file_bytes(&big_doc, FileReadClass::StructuredConfig)
            .is_ok()
    );

    let big_cfg = project_root.join("big.json");
    fs::write(
        &big_cfg,
        vec![b' '; (MAX_STRUCTURED_CONFIG_BYTES + 1) as usize],
    )
    .unwrap();
    let err_cfg = reader
        .read_file_bytes(&big_cfg, FileReadClass::StructuredConfig)
        .unwrap_err();
    assert_eq!(err_cfg.code, "SIZE_LIMIT_EXCEEDED");

    // 5. Depth limit & candidate limit enforcement.
    let depth_limited = RestrictedReader::new(&project_root, Arc::clone(&cancel))
        .unwrap()
        .with_limits(100, 1);
    let depth_summary = depth_limited.walk_files(None).unwrap();
    assert!(
        depth_summary.skipped_depth_limit >= 1,
        "depth limit must skip deeper directories"
    );

    let cand_limited = RestrictedReader::new(&project_root, Arc::clone(&cancel))
        .unwrap()
        .with_limits(1, 64);
    let cand_err = cand_limited.walk_files(None).unwrap_err();
    assert_eq!(cand_err.code, "CANDIDATE_LIMIT_EXCEEDED");

    // 6. Cancellation token stops reads immediately.
    cancel.store(true, Ordering::Relaxed);
    let cancel_err = reader
        .read_file_bytes(&bom_doc, FileReadClass::PlainDocument)
        .unwrap_err();
    assert_eq!(cancel_err.code, "CANCELLED");
}

#[cfg(windows)]
#[test]
fn t05_windows_junction_in_bounds_out_of_bounds_and_cycle_detection() {
    let tmp = tempdir().unwrap();
    let authorized = tmp.path().join("authorized_project");
    let outside_sibling = tmp.path().join("unauthorized_sibling");
    let internal_target = authorized.join("real_skills");
    fs::create_dir_all(&internal_target).unwrap();
    fs::create_dir_all(&outside_sibling).unwrap();

    fs::write(internal_target.join("ok.md"), "inside-ok").unwrap();
    fs::write(outside_sibling.join("secret.md"), "outside-secret").unwrap();

    // Create 3 NTFS junctions: (1) valid intra-root, (2) out-of-bounds escape, (3) cycle back to parent.
    let intra_junction = authorized.join("link_inside");
    let escape_junction = authorized.join("link_escape");
    let cycle_junction = internal_target.join("link_cycle");

    create_ntfs_junction(&intra_junction, &internal_target)
        .expect("Windows standard user should be able to create NTFS junction via mklink /J");
    create_ntfs_junction(&escape_junction, &outside_sibling).expect("create escape NTFS junction");
    create_ntfs_junction(&cycle_junction, &authorized).expect("create cycle NTFS junction");

    let reader = RestrictedReader::new(&authorized, Arc::new(AtomicBool::new(false))).unwrap();

    // 1. Valid intra-root junction read succeeds.
    let (ok_text, _) = reader
        .read_file_text(Path::new("link_inside/ok.md"), FileReadClass::PlainDocument)
        .expect("intra-root junction must be allowed");
    assert_eq!(ok_text, "inside-ok");

    // 2. Out-of-bounds junction is rejected on the open file handle with ACCESS_DENIED.
    let escape_err = reader
        .read_file_text(
            Path::new("link_escape/secret.md"),
            FileReadClass::PlainDocument,
        )
        .expect_err("out-of-bounds junction must be rejected");
    assert_eq!(escape_err.code, "ACCESS_DENIED");

    // 3. Walking the authorized tree survives the cycle, skips the escape junction, and never sees outside_sibling.
    let summary = reader
        .walk_files(None)
        .expect("walk must survive junction cycle");
    assert!(summary.skipped_out_of_bounds >= 1);
    assert!(summary.skipped_cycles >= 1);
    assert!(summary.visited_files.iter().any(|p| p.ends_with("ok.md")));
    assert!(
        !summary
            .visited_files
            .iter()
            .any(|p| p.ends_with("secret.md"))
    );
}

#[test]
fn t04_real_sqlite_migration_fts5_stable_id_race_guard_revoke_rebuild_and_restore() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("app_data").join("catalog.sqlite3");
    let proj_a = tmp.path().join("project_a");
    let global_cfg = tmp.path().join("global_cfg");
    fs::create_dir_all(&proj_a).unwrap();
    fs::create_dir_all(&global_cfg).unwrap();

    let db = CatalogDb::open(&db_path).expect("open & migrate v1");
    let info = db.get_info().unwrap();
    println!("BUNDLED_SQLITE_VERSION={}", info.sqlite_version);
    assert_eq!(
        info.schema_version,
        toolsentinel_lib::catalog::db::CURRENT_SCHEMA_VERSION
    );
    assert_eq!(info.revision, "0");
    assert!(!info.sqlite_version.is_empty());

    // Register two roots: project_a + global_cfg (extra source_grant dependency).
    let root_a = db.register_root(RootRole::Project, &proj_a).unwrap();
    let root_g = db.register_root(RootRole::Global, &global_cfg).unwrap();
    let root_a_id: i64 = root_a.id.parse().unwrap();
    let root_g_id: i64 = root_g.id.parse().unwrap();

    // Same physical file indexed under TWO different tools (codex + deepseek_harness) produces 2 independent records.
    let run1 = db.begin_scan_run("2026-11-25T05:00:00Z").unwrap();
    let (src_codex, epoch_a) = db
        .register_source_request(root_a_id, ToolId::Codex, "project", "", "skills", run1)
        .unwrap();
    let (src_dsh, _) = db
        .register_source_request(
            root_a_id,
            ToolId::DeepseekHarness,
            "project",
            "default",
            "skills",
            run1,
        )
        .unwrap();

    let pub_codex = db
        .publish_source_snapshot(&SourcePublishRequest {
            run_id: run1,
            source_id: src_codex,
            required_root_epochs: vec![(root_a_id, epoch_a), (root_g_id, 1)],
            additional_grant_root_ids: vec![root_g_id],
            entries: vec![sample_entry(
                "ctf-forensics",
                ".agents/skills/ctf-forensics/SKILL.md",
                "ctf-forensics",
                "整理题目提供的文件和时间线。",
                "CTF 数字取证 forensics",
            )],
            scan_results: vec![ScanResultRowInput {
                kind: ExtensionKind::Skill,
                coverage: "scanned".to_string(),
                found_count: Some(1),
                diagnostic_code: None,
            }],
            complete_enumeration: true,
            finished_at_utc: "2026-11-25T05:00:01Z".to_string(),
            fingerprint: Some("fp-1".to_string()),
        })
        .unwrap();

    let pub_dsh = db
        .publish_source_snapshot(&SourcePublishRequest {
            run_id: run1,
            source_id: src_dsh,
            required_root_epochs: vec![(root_a_id, epoch_a)],
            additional_grant_root_ids: vec![],
            entries: vec![sample_entry(
                "ctf-forensics",
                ".agents/skills/ctf-forensics/SKILL.md",
                "ctf-forensics",
                "DSH 取证时间线分析。",
                "CTF 数字取证 forensics",
            )],
            scan_results: vec![ScanResultRowInput {
                kind: ExtensionKind::Skill,
                coverage: "scanned".to_string(),
                found_count: Some(1),
                diagnostic_code: None,
            }],
            complete_enumeration: true,
            finished_at_utc: "2026-11-25T05:00:02Z".to_string(),
            fingerprint: Some("fp-1".to_string()),
        })
        .unwrap();

    let stable_codex_id = pub_codex.entry_ids[0];
    assert_ne!(stable_codex_id, pub_dsh.entry_ids[0]);

    // Real FTS5 trigram query (>= 3 chars) AND 2-char Chinese fallback ("取证").
    let trigram_hits = db.search_entries_basic("forensics").unwrap();
    assert_eq!(trigram_hits.len(), 2);
    let zh2_hits = db.search_entries_basic("取证").unwrap();
    assert_eq!(zh2_hits.len(), 2);

    // Rescan upsert preserves the exact same `entries.id` within the same source.
    let run2 = db.begin_scan_run("2026-11-25T05:01:00Z").unwrap();
    let (_, _) = db
        .register_source_request(root_a_id, ToolId::Codex, "project", "", "skills", run2)
        .unwrap();
    let pub_codex_2 = db
        .publish_source_snapshot(&SourcePublishRequest {
            run_id: run2,
            source_id: src_codex,
            required_root_epochs: vec![(root_a_id, epoch_a), (root_g_id, 1)],
            additional_grant_root_ids: vec![root_g_id],
            entries: vec![sample_entry(
                "ctf-forensics",
                ".agents/skills/ctf-forensics/SKILL.md",
                "ctf-forensics",
                "更新后的时间线说明。",
                "CTF 数字取证 forensics",
            )],
            scan_results: vec![],
            complete_enumeration: true,
            finished_at_utc: "2026-11-25T05:01:01Z".to_string(),
            fingerprint: Some("fp-2".to_string()),
        })
        .unwrap();
    assert_eq!(
        pub_codex_2.entry_ids[0], stable_codex_id,
        "entry ID must remain stable across rescans"
    );

    // Stale late scan (run1 arriving after run2) MUST be rejected!
    let stale_err = db
        .publish_source_snapshot(&SourcePublishRequest {
            run_id: run1,
            source_id: src_codex,
            required_root_epochs: vec![(root_a_id, epoch_a)],
            additional_grant_root_ids: vec![],
            entries: vec![],
            scan_results: vec![],
            complete_enumeration: true,
            finished_at_utc: "2026-11-25T05:01:02Z".to_string(),
            fingerprint: None,
        })
        .unwrap_err();
    assert_eq!(stale_err.code, "STALE_SCAN_RUN");

    // Explicit transaction rollback leaves revision and entries untouched.
    let rev_before_rb = db.current_revision().unwrap();
    let rb_err = db.run_write_transaction::<(), _>(|tx| {
        tx.execute("DELETE FROM entries", [])?;
        Err(toolsentinel_lib::catalog::db::CatalogError::new(
            "SIMULATED_FAILURE",
            "force rollback",
            false,
        ))
    });
    assert!(rb_err.is_err());
    assert_eq!(db.current_revision().unwrap(), rev_before_rb);
    assert_eq!(db.search_entries_basic("取证").unwrap().len(), 2);

    // Create a consistent SQLite backup BEFORE revoking root_g (simulating an old backup).
    let external_backup = tmp.path().join("old_backup.sqlite3");
    db.create_consistent_backup(&external_backup).unwrap();
    let managed_backup = db.backup_dir().join("pre_migration.sqlite3");
    db.create_consistent_backup(&managed_backup).unwrap();
    assert!(managed_backup.exists());

    // Revoke global_cfg (`root_g`):
    // - src_codex depended on root_g via `source_grants`, so src_codex & its entry/FTS MUST be deleted!
    // - src_dsh only depended on root_a, so it MUST remain!
    // - managed_backup containing root_g MUST be purged!
    let remove_res = db.remove_root(root_g_id).unwrap();
    assert_eq!(remove_res.purged_backups, 1);
    assert!(!managed_backup.exists());
    let remaining_hits = db.search_entries_basic("取证").unwrap();
    assert_eq!(remaining_hits.len(), 1);
    assert_eq!(remaining_hits[0].tool, "deepseek_harness");

    // Late scan referencing revoked root_g cannot write back.
    let late_revoked = db
        .publish_source_snapshot(&SourcePublishRequest {
            run_id: run2,
            source_id: src_codex,
            required_root_epochs: vec![(root_a_id, epoch_a), (root_g_id, 1)],
            additional_grant_root_ids: vec![root_g_id],
            entries: vec![],
            scan_results: vec![],
            complete_enumeration: true,
            finished_at_utc: "2026-11-25T05:02:00Z".to_string(),
            fingerprint: None,
        })
        .unwrap_err();
    assert_eq!(late_revoked.code, "ROOT_REVOKED_OR_CHANGED");

    // Independent rebuild_index clears derived entries/sources while preserving authorized root_a.
    db.rebuild_index().unwrap();
    assert_eq!(db.list_roots().unwrap().len(), 1);
    assert_eq!(db.get_info().unwrap().entry_count, 0);

    // Restoring from `external_backup` (which had both root_a & revoked root_g) MUST ONLY restore
    // root_a's independent DSH entry and MUST NOT resurrect root_g or src_codex!
    let restored = db
        .restore_from_backup_respecting_grants(&external_backup)
        .unwrap();
    assert_eq!(restored, 1);
    assert_eq!(db.list_roots().unwrap().len(), 1);
    let after_restore = db.search_entries_basic("取证").unwrap();
    assert_eq!(after_restore.len(), 1);
    assert_eq!(after_restore[0].tool, "deepseek_harness");

    // Check foreign_key_check & integrity_check, then drop and reopen real file.
    let report = db.check_integrity().unwrap();
    assert_eq!(report.foreign_key_violations, 0);
    assert!(report.integrity_ok);
    drop(db);

    let reopened = CatalogDb::open(&db_path).expect("reopen real sqlite file");
    assert_eq!(reopened.search_entries_basic("取证").unwrap().len(), 1);
    assert_eq!(
        reopened.check_integrity().unwrap().foreign_key_violations,
        0
    );
    drop(reopened);

    // Verify incompatible newer schema version is rejected without overwriting DB.
    {
        let raw_conn = Connection::open(&db_path).unwrap();
        raw_conn.pragma_update(None, "user_version", 99).unwrap();
    }
    let incompat = CatalogDb::open(&db_path)
        .err()
        .expect("must reject newer schema");
    assert_eq!(incompat.code, "SCHEMA_VERSION_INCOMPATIBLE");
}

#[test]
fn t05_settings_only_root_ipc_authorization() {
    for cmd in ["list_roots", "pick_root", "remove_root", "get_catalog_info"] {
        assert!(authorize_command_for_window(cmd, "settings").is_ok());
        for denied in ["pet", "panel", "detail"] {
            assert_eq!(
                authorize_command_for_window(cmd, denied).unwrap_err().code,
                "ACCESS_DENIED"
            );
        }
    }
}
