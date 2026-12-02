use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tempfile::tempdir;
use toolsentinel_lib::authorize_command_for_window;
use toolsentinel_lib::catalog::db::{
    CatalogDb, EntryUpsertInput, EvidenceInput, SearchEntriesRequest, SourcePublishRequest,
};
use toolsentinel_lib::classify::{CLASSIFY_DICT_VERSION, classify_entry, dictionary_version};
use toolsentinel_lib::model::{EnabledState, ExtensionKind, Presence, RootRole, ToolId};
use toolsentinel_lib::scan::{ScanManager, StartScanRequest};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BenchmarkFile {
    seed: String,
    dictionary_version: String,
    entries: Vec<BenchEntry>,
    answered_queries: Vec<BenchQuery>,
    zero_result_queries: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BenchEntry {
    id: String,
    tool: ToolId,
    kind: ExtensionKind,
    name: String,
    summary: String,
    expected_primary: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BenchQuery {
    query: String,
    expected_names: Vec<String>,
}

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

#[test]
fn t10_frozen_benchmark_50_entries_30_answered_queries_and_zero_leak() {
    let raw = fs::read_to_string(
        workspace_root()
            .join("fixtures")
            .join("benchmark")
            .join("phase1e_benchmark.json"),
    )
    .expect("read frozen benchmark json");
    let bench: BenchmarkFile = serde_json::from_str(&raw).expect("parse frozen benchmark");
    assert_eq!(bench.dictionary_version, CLASSIFY_DICT_VERSION);
    assert_eq!(dictionary_version(), CLASSIFY_DICT_VERSION);
    assert_eq!(bench.entries.len(), 50);
    assert_eq!(bench.answered_queries.len(), 30);

    let tmp = tempdir().unwrap();
    let db = CatalogDb::open(&tmp.path().join("bench.sqlite3")).unwrap();
    let proj_a = tmp.path().join("proj_a");
    let proj_b = tmp.path().join("proj_b");
    fs::create_dir_all(&proj_a).unwrap();
    fs::create_dir_all(&proj_b).unwrap();

    let root_a = db.register_root(RootRole::Project, &proj_a).unwrap();
    let root_b = db.register_root(RootRole::Project, &proj_b).unwrap();
    let root_a_id: i64 = root_a.id.parse().unwrap();
    let root_b_id: i64 = root_b.id.parse().unwrap();

    let run_id = db.begin_scan_run("2026-11-25T07:00:00Z").unwrap();

    // Group entries by tool under root_a, and evaluate primary-category accuracy against frozen labels.
    let mut by_tool: BTreeMap<&'static str, Vec<EntryUpsertInput>> = BTreeMap::new();
    let mut classify_correct = 0usize;
    let mut classify_misses = Vec::new();

    for e in &bench.entries {
        let outcome = classify_entry(&e.name, &e.summary, &[]);
        if outcome.primary_tag == e.expected_primary {
            classify_correct += 1;
        } else {
            classify_misses.push(format!(
                "{} ({}): expected={}, got={}",
                e.id, e.name, e.expected_primary, outcome.primary_tag
            ));
        }

        by_tool
            .entry(e.tool.as_str())
            .or_default()
            .push(EntryUpsertInput {
                kind: e.kind,
                native_key: format!("{}:{}", e.id, e.name),
                locator: format!("bench/{}/{}.md", e.tool.as_str(), e.id),
                name: e.name.clone(),
                name_norm: e.name.to_lowercase(),
                summary: e.summary.clone(),
                version: None,
                presence: Presence::Files,
                enabled: EnabledState::Unknown,
                alias_tags: outcome.alias_tags_text,
                evidence: vec![EvidenceInput {
                    origin: "benchmark_fixture".to_string(),
                    reference: e.id.clone(),
                }],
                tags: outcome.tags,
                guide_sections: vec![],
                actions: vec![],
            });
    }

    for tool in [ToolId::Codex, ToolId::ClaudeCode, ToolId::DeepseekHarness] {
        let entries = by_tool.remove(tool.as_str()).unwrap_or_default();
        let (src_id, ep) = db
            .register_source_request(root_a_id, tool, "project", "", "bench", run_id)
            .unwrap();
        db.publish_source_snapshot(&SourcePublishRequest {
            run_id,
            source_id: src_id,
            required_root_epochs: vec![(root_a_id, ep)],
            additional_grant_root_ids: vec![],
            entries,
            scan_results: vec![],
            complete_enumeration: true,
            finished_at_utc: "2026-11-25T07:00:01Z".to_string(),
            fingerprint: None,
        })
        .unwrap();
    }

    // Add one isolated entry in root_b to verify 0 scope leakage when filtering by root_a.
    let (src_b, ep_b) = db
        .register_source_request(root_b_id, ToolId::Codex, "project", "", "bench", run_id)
        .unwrap();
    db.publish_source_snapshot(&SourcePublishRequest {
        run_id,
        source_id: src_b,
        required_root_epochs: vec![(root_b_id, ep_b)],
        additional_grant_root_ids: vec![],
        entries: vec![EntryUpsertInput {
            kind: ExtensionKind::Skill,
            native_key: "isolated-root-b".to_string(),
            locator: "bench/b.md".to_string(),
            name: "ctf-forensics-root-b".to_string(),
            name_norm: "ctf-forensics-root-b".to_string(),
            summary: "仅属于项目 B 的取证条目".to_string(),
            version: None,
            presence: Presence::Files,
            enabled: EnabledState::Unknown,
            alias_tags: "ctf 数字取证 取证".to_string(),
            evidence: vec![],
            tags: vec![],
            guide_sections: vec![],
            actions: vec![],
        }],
        scan_results: vec![],
        complete_enumeration: true,
        finished_at_utc: "2026-11-25T07:00:02Z".to_string(),
        fingerprint: None,
    })
    .unwrap();

    println!(
        "BENCHMARK_SEED={} CLASSIFY_SCORE={}/50 MISSES={:?}",
        bench.seed, classify_correct, classify_misses
    );
    assert!(
        classify_correct >= 43,
        "Primary category accuracy must be >= 43/50 (85%), got {classify_correct}/50: {classify_misses:?}"
    );

    // Evaluate 30 answered queries (scoped to root_a -> verify Top-3 hit rate >= 27/30 and 0 scope leaks).
    let mut top3_hits = 0usize;
    let mut query_misses = Vec::new();
    let mut scope_leaks = 0usize;

    for q in &bench.answered_queries {
        let resp = db
            .search_entries(&SearchEntriesRequest {
                query: q.query.clone(),
                tools: vec![],
                kinds: vec![],
                scope_ids: vec![root_a.id.clone()],
                tags: vec![],
                favorites_only: false,
                sort_by: None,
                cursor: None,
                page_size: 10,
            })
            .unwrap();

        if resp.items.iter().any(|item| item.root_id != root_a.id) {
            scope_leaks += 1;
        }

        let hit = resp
            .items
            .iter()
            .take(3)
            .any(|item| q.expected_names.iter().any(|exp| exp == &item.name));
        if hit {
            top3_hits += 1;
        } else {
            let got: Vec<_> = resp.items.iter().take(3).map(|i| i.name.clone()).collect();
            query_misses.push(format!("q='{}': got={got:?}", q.query));
        }
    }

    println!(
        "SEARCH_TOP3_SCORE={}/30 SCOPE_LEAKS={} MISSES={:?}",
        top3_hits, scope_leaks, query_misses
    );
    assert_eq!(scope_leaks, 0, "Scope leak count must be 0");
    assert!(
        top3_hits >= 27,
        "Top-3 hit rate must be >= 27/30, got {top3_hits}/30: {query_misses:?}"
    );

    // Zero-result queries MUST return 0 items.
    for zq in &bench.zero_result_queries {
        let resp = db
            .search_entries(&SearchEntriesRequest {
                query: zq.clone(),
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
        assert_eq!(
            resp.items.len(),
            0,
            "zero-result query '{zq}' returned items"
        );
    }

    // Revision-change pagination reset check.
    let page1 = db
        .search_entries(&SearchEntriesRequest {
            query: String::new(),
            tools: vec![],
            kinds: vec![],
            scope_ids: vec![root_a.id.clone()],
            tags: vec![],
            favorites_only: false,
            sort_by: None,
            cursor: None,
            page_size: 5,
        })
        .unwrap();
    assert_eq!(page1.items.len(), 5);
    assert!(page1.next_cursor.is_some());
    assert!(!page1.revision_reset);

    // Mutate catalog revision (remove root_b), then fetch with old cursor -> must reset to page 1!
    db.remove_root(root_b_id).unwrap();
    let page_after_change = db
        .search_entries(&SearchEntriesRequest {
            query: String::new(),
            tools: vec![],
            kinds: vec![],
            scope_ids: vec![root_a.id.clone()],
            tags: vec![],
            favorites_only: false,
            sort_by: None,
            cursor: page1.next_cursor.clone(),
            page_size: 5,
        })
        .unwrap();
    assert!(
        page_after_change.revision_reset,
        "cursor with stale revision must reset to page 1"
    );
    assert_eq!(page_after_change.items[0].entry_id, page1.items[0].entry_id);
}

#[test]
fn t09_scan_scheduler_three_scans_race_corrupt_stale_revoke_multi_tool_and_ipc() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("catalog.sqlite3");
    let proj = tmp.path().join("shared_project");
    fs::create_dir_all(proj.join(".agents/skills/ctf-forensics")).unwrap();
    fs::create_dir_all(proj.join(".codex")).unwrap();

    fs::write(
        proj.join(".agents/skills/ctf-forensics/SKILL.md"),
        "---\nname: ctf-forensics\ndescription: 整理数字取证材料的时间线。\n---\n",
    )
    .unwrap();
    fs::write(
        proj.join(".codex/config.toml"),
        "[mcp_servers.docs]\ncommand = \"node\"\nenabled = true\n",
    )
    .unwrap();

    let catalog = Arc::new(CatalogDb::open(&db_path).unwrap());
    let mgr = ScanManager::new(Arc::clone(&catalog));

    // IPC error validation: empty selection & invalid root.
    let empty_err = mgr
        .start_scan(StartScanRequest {
            root_ids: vec![],
            tools: vec![],
            profile: None,
            host_version_hints: BTreeMap::new(),
        })
        .unwrap_err();
    assert_eq!(empty_err.code, "EMPTY_SELECTION");

    let missing_err = mgr
        .start_scan(StartScanRequest {
            root_ids: vec!["99999".to_string()],
            tools: vec![],
            profile: None,
            host_version_hints: BTreeMap::new(),
        })
        .unwrap_err();
    assert_eq!(missing_err.code, "ROOT_NOT_FOUND");

    // Window capability checks for 1E IPCs.
    for cmd in ["start_scan", "cancel_scan", "get_scan_report"] {
        assert!(authorize_command_for_window(cmd, "panel").is_ok());
        assert!(authorize_command_for_window(cmd, "settings").is_ok());
        assert_eq!(
            authorize_command_for_window(cmd, "pet").unwrap_err().code,
            "ACCESS_DENIED"
        );
    }
    assert!(authorize_command_for_window("search_entries", "panel").is_ok());
    assert_eq!(
        authorize_command_for_window("search_entries", "pet")
            .unwrap_err()
            .code,
        "ACCESS_DENIED"
    );
    assert!(authorize_command_for_window("get_guide", "detail").is_ok());
    assert_eq!(
        authorize_command_for_window("get_guide", "pet")
            .unwrap_err()
            .code,
        "ACCESS_DENIED"
    );

    let root = catalog.register_root(RootRole::Project, &proj).unwrap();
    let root_id_num: i64 = root.id.parse().unwrap();

    // 1. Run 3 consecutive scans across Codex + DeepSeek Harness -> same file projected to BOTH tools, stable IDs!
    let mut hints = BTreeMap::new();
    hints.insert("codex".to_string(), "codex-cli-0.169.1".to_string());
    let req = StartScanRequest {
        root_ids: vec![root.id.clone()],
        tools: vec![ToolId::Codex, ToolId::DeepseekHarness],
        profile: Some("default".to_string()),
        host_version_hints: hints,
    };

    let rep1 = mgr
        .scan_sync(req.clone(), Arc::new(AtomicBool::new(false)))
        .unwrap();
    let hits1 = catalog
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
    assert_eq!(
        hits1.items.len(),
        2,
        "shared .agents/skills/ctf-forensics must produce 2 independent records (Codex + DSH)"
    );
    let ids1: Vec<_> = hits1.items.iter().map(|i| i.entry_id.clone()).collect();

    let rep2 = mgr
        .scan_sync(req.clone(), Arc::new(AtomicBool::new(false)))
        .unwrap();
    let rep3 = mgr
        .scan_sync(req.clone(), Arc::new(AtomicBool::new(false)))
        .unwrap();
    assert_eq!(rep1.counts, rep2.counts);
    assert_eq!(rep2.counts, rep3.counts);

    let hits3 = catalog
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
    let ids3: Vec<_> = hits3.items.iter().map(|i| i.entry_id.clone()).collect();
    assert_eq!(ids1, ids3, "3 consecutive scans must keep entry IDs stable");

    // Verify get_entry & get_guide on Codex ctf-forensics entry.
    let codex_hit = hits3.items.iter().find(|i| i.tool == "codex").unwrap();
    let codex_id: i64 = codex_hit.entry_id.parse().unwrap();
    let entry_view = catalog.get_entry(codex_id).unwrap();
    let guide_view = catalog.get_guide(codex_id).unwrap();
    assert!(guide_view.sections.len() >= 3);
    assert!(
        entry_view
            .actions
            .iter()
            .any(|a| a.text == "$ctf-forensics" && a.copyable)
    );

    // 2. In-flight job deduplication (`reused: true`) & cancellation (`cancel_scan`).
    let (sim_job_id, sim_flag) = mgr.register_simulated_in_flight(
        vec![root_id_num],
        vec![ToolId::Codex, ToolId::DeepseekHarness],
    );
    let reused_resp = mgr.start_scan(req.clone()).unwrap();
    assert_eq!(reused_resp.job_id, sim_job_id);
    assert!(reused_resp.reused);
    let cancel_resp = mgr.cancel_scan(&sim_job_id).unwrap();
    assert_eq!(cancel_resp.status, "cancelling");
    assert!(sim_flag.load(Ordering::Relaxed));

    // 3. Corrupt Codex config.toml -> previous snapshot preserved & marked `stale`!
    fs::write(proj.join(".codex/config.toml"), "[mcp_servers\nBROKEN ===").unwrap();
    let _ = mgr
        .scan_sync(
            StartScanRequest {
                root_ids: vec![root.id.clone()],
                tools: vec![ToolId::Codex],
                profile: None,
                host_version_hints: BTreeMap::new(),
            },
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
    let after_corrupt = catalog
        .search_entries(&SearchEntriesRequest {
            query: "取证".to_string(),
            tools: vec!["codex".to_string()],
            kinds: vec![],
            scope_ids: vec![],
            tags: vec![],
            favorites_only: false,
            sort_by: None,
            cursor: None,
            page_size: 10,
        })
        .unwrap();
    assert_eq!(after_corrupt.items.len(), 1);
    assert_eq!(
        after_corrupt.items[0].freshness, "stale",
        "corrupted source must preserve previous snapshot with freshness='stale'"
    );

    // 4. Revoke root -> all entries vanish cleanly & reopening DB preserves empty revoked state!
    catalog.remove_root(root_id_num).unwrap();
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
            page_size: 10,
        })
        .unwrap();
    assert!(after_revoke.items.is_empty());
    assert!(catalog.get_entry(codex_id).is_err());

    drop(mgr);
    drop(catalog);
    let reopened = CatalogDb::open(&db_path).unwrap();
    assert_eq!(reopened.get_info().unwrap().entry_count, 0);
}
