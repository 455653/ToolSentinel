use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;
use tempfile::tempdir;
use toolsentinel_lib::catalog::db::{
    CatalogDb, EntryUpsertInput, EvidenceInput, SearchEntriesRequest, SourcePublishRequest,
};
use toolsentinel_lib::model::{EnabledState, ExtensionKind, Presence, RootRole, ToolId};
use toolsentinel_lib::scan::{ScanManager, StartScanRequest};

/// p95 per manual Section 6: sort ascending, pick 1-based index `ceil(0.95 * N)` (0-based `ceil - 1`).
fn compute_p95(mut samples_ms: Vec<f64>) -> f64 {
    samples_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = samples_ms.len();
    let idx = ((0.95 * n as f64).ceil() as usize)
        .saturating_sub(1)
        .min(n - 1);
    samples_ms[idx]
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn a02_zero_secret_leak_in_sqlite_wal_fts_and_ipc() {
    let tmp = tempdir().unwrap();
    let root_dir = tmp.path().join("secret_audit_root");
    fs::create_dir_all(root_dir.join(".codex")).unwrap();
    fs::create_dir_all(root_dir.join("profiles/default")).unwrap();

    let secrets = [
        "SYNTHETIC_CODEX_SECRET_9911",
        "SYNTHETIC_CLAUDE_SECRET_8822",
        "SYNTHETIC_DSH_SECRET_7733",
    ];

    fs::write(
        root_dir.join(".codex/config.toml"),
        format!(
            "[mcp_servers.audit_codex]\nurl = \"https://example.invalid/mcp\"\n[mcp_servers.audit_codex.http_headers]\nAuthorization = \"Bearer {}\"\n",
            secrets[0]
        ),
    )
    .unwrap();
    fs::write(
        root_dir.join(".mcp.json"),
        format!(
            "{{\"mcpServers\":{{\"audit_claude\":{{\"command\":\"node\",\"args\":[\"srv.js\"],\"env\":{{\"TOKEN\":\"{}\"}}}}}}}}",
            secrets[1]
        ),
    )
    .unwrap();
    fs::write(
        root_dir.join("profiles/default/cordis.patch.yml"),
        format!(
            "plugins:\n  - id: audit_dsh\n    name: \"@deepseek-ai/dsh-mcp-client\"\n    config:\n      transport: stdio\n      env:\n        API_KEY: \"{}\"\n",
            secrets[2]
        ),
    )
    .unwrap();

    let db_path = tmp.path().join("audit.sqlite3");
    let catalog = Arc::new(CatalogDb::open(&db_path).unwrap());
    let mgr = ScanManager::new(Arc::clone(&catalog));
    let root = catalog.register_root(RootRole::Project, &root_dir).unwrap();

    let rep = mgr
        .scan_sync(
            StartScanRequest {
                root_ids: vec![root.id],
                tools: vec![ToolId::Codex, ToolId::ClaudeCode, ToolId::DeepseekHarness],
                profile: Some("default".to_string()),
                host_version_hints: BTreeMap::new(),
            },
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();

    let rep_json = serde_json::to_string(&rep).unwrap();
    let search_json = serde_json::to_string(
        &catalog
            .search_entries(&SearchEntriesRequest {
                query: String::new(),
                tools: vec![],
                kinds: vec![],
                scope_ids: vec![],
                tags: vec![],
                favorites_only: false,
                sort_by: None,
                cursor: None,
                page_size: 50,
            })
            .unwrap(),
    )
    .unwrap();

    // Inspect raw SQLite main DB file + WAL file bytes directly.
    let db_bytes = fs::read(&db_path).unwrap();
    let wal_path = db_path.with_extension("sqlite3-wal");
    let wal_bytes = if wal_path.exists() {
        fs::read(&wal_path).unwrap()
    } else {
        Vec::new()
    };

    for s in secrets {
        assert!(!rep_json.contains(s), "secret {s} leaked in scan report");
        assert!(!search_json.contains(s), "secret {s} leaked in search IPC");
        assert!(
            !contains_bytes(&db_bytes, s.as_bytes()),
            "secret {s} leaked in catalog.sqlite3"
        );
        assert!(
            !contains_bytes(&wal_bytes, s.as_bytes()),
            "secret {s} leaked in catalog.sqlite3-wal"
        );
    }
    println!(
        "A02_SECRET_LEAKS=0 DB_BYTES={} WAL_BYTES={}",
        db_bytes.len(),
        wal_bytes.len()
    );
}

#[test]
fn ch05_cold_scan_1000_entries_10_roots_5_runs_under_8s() {
    let tmp = tempdir().unwrap();
    let mut root_dirs = Vec::new();
    let mut total_input_bytes = 0usize;

    // 10 authorized roots x 100 skills = 1,000 extensions (total input << 50 MiB).
    for r in 0..10 {
        let rdir = tmp.path().join(format!("root_{r:02}"));
        for s in 0..100 {
            let sdir = rdir
                .join(".agents")
                .join("skills")
                .join(format!("skill-r{r:02}-s{s:03}"));
            fs::create_dir_all(&sdir).unwrap();
            let content = format!(
                "---\nname: skill-r{r:02}-s{s:03}\ndescription: Synthetic cold-scan benchmark skill #{s} for root {r} (取证/前端/测试).\n---\n# Skill {s}\n"
            );
            total_input_bytes += content.len();
            fs::write(sdir.join("SKILL.md"), content).unwrap();
        }
        root_dirs.push(rdir);
    }
    assert!(total_input_bytes < 50 * 1024 * 1024);

    let mut run_ms = Vec::new();
    for iter in 0..5 {
        let db_path = tmp.path().join(format!("cold_{iter}.sqlite3"));
        let catalog = Arc::new(CatalogDb::open(&db_path).unwrap());
        let mgr = ScanManager::new(Arc::clone(&catalog));
        let mut root_ids = Vec::new();
        for dir in &root_dirs {
            let root = catalog.register_root(RootRole::Project, dir).unwrap();
            root_ids.push(root.id);
        }

        let t0 = Instant::now();
        let rep = mgr
            .scan_sync(
                StartScanRequest {
                    root_ids,
                    tools: vec![ToolId::Codex],
                    profile: None,
                    host_version_hints: BTreeMap::new(),
                },
                Arc::new(AtomicBool::new(false)),
            )
            .unwrap();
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
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

        assert_eq!(rep.counts.get("codex").copied().unwrap_or(0), 1000);
        assert!(!search.items.is_empty());
        run_ms.push(elapsed_ms);
    }

    println!(
        "CH05_COLD_SCAN_1000_MS={:?} INPUT_BYTES={}",
        run_ms.iter().map(|v| format!("{v:.1}")).collect::<Vec<_>>(),
        total_input_bytes
    );
    for (idx, ms) in run_ms.iter().enumerate() {
        assert!(
            *ms <= 8000.0,
            "Cold scan run {} took {:.1} ms (> 8000 ms target)",
            idx + 1,
            ms
        );
    }
}

#[test]
fn ch05_hot_search_10000_entries_100_queries_p95_under_150ms() {
    let tmp = tempdir().unwrap();
    let db = CatalogDb::open(&tmp.path().join("hot10k.sqlite3")).unwrap();
    let dummy_root = tmp.path().join("r");
    fs::create_dir_all(&dummy_root).unwrap();
    let root = db.register_root(RootRole::Project, &dummy_root).unwrap();
    let root_id: i64 = root.id.parse().unwrap();
    let run_id = db.begin_scan_run("2026-11-25T09:00:00Z").unwrap();
    let (src_id, ep) = db
        .register_source_request(root_id, ToolId::Codex, "project", "", "bench10k", run_id)
        .unwrap();

    // Populate 10,000 entries in one atomic snapshot.
    let categories = [
        ("forensics", "数字取证 时间线 CTF"),
        ("frontend", "React TypeScript 前端组件"),
        ("backend", "FastAPI gRPC 后端服务"),
        ("database", "SQLite Postgres 数据库索引"),
        ("testing", "Vitest Pytest 单元测试"),
    ];
    let mut entries = Vec::with_capacity(10_000);
    for i in 0..10_000 {
        let (slug, desc) = categories[i % categories.len()];
        let name = format!("{slug}-ext-{i:05}");
        entries.push(EntryUpsertInput {
            kind: ExtensionKind::Skill,
            native_key: name.clone(),
            locator: format!("skills/{name}/SKILL.md"),
            name: name.clone(),
            name_norm: name.clone(),
            summary: format!("{desc} #{i}"),
            version: None,
            presence: Presence::Files,
            enabled: EnabledState::Unknown,
            alias_tags: desc.to_lowercase(),
            evidence: vec![EvidenceInput {
                origin: "bench".to_string(),
                reference: format!("{i}"),
            }],
            tags: vec![],
            guide_sections: vec![],
            actions: vec![],
        });
    }

    db.publish_source_snapshot(&SourcePublishRequest {
        run_id,
        source_id: src_id,
        required_root_epochs: vec![(root_id, ep)],
        additional_grant_root_ids: vec![],
        entries,
        scan_results: vec![],
        complete_enumeration: true,
        finished_at_utc: "2026-11-25T09:00:01Z".to_string(),
        fingerprint: None,
    })
    .unwrap();
    assert_eq!(db.get_info().unwrap().entry_count, 10_000);

    // 100 Chinese/English queries
    let query_pool = [
        "forensics-ext-00500",
        "取证",
        "前端",
        "React",
        "FastAPI",
        "SQLite",
        "Vitest",
        "数据库",
        "单元测试",
        "backend-ext-099",
    ];
    let mut latencies_ms = Vec::with_capacity(100);
    for i in 0..100 {
        let q = query_pool[i % query_pool.len()];
        let t0 = Instant::now();
        let res = db
            .search_entries(&SearchEntriesRequest {
                query: q.to_string(),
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
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert!(!res.items.is_empty());
        latencies_ms.push(ms);
    }

    let p95 = compute_p95(latencies_ms.clone());
    let max_ms = latencies_ms.iter().copied().fold(0.0_f64, f64::max);
    let min_ms = latencies_ms.iter().copied().fold(f64::INFINITY, f64::min);
    println!("CH05_HOT_SEARCH_10K_100Q min={min_ms:.2}ms p95={p95:.2}ms max={max_ms:.2}ms");
    assert!(
        p95 <= 150.0,
        "Hot search p95 {p95:.2}ms exceeded 150ms target"
    );
    let _ = Path::new("ok");
}

#[test]
fn dsh_global_root_auto_discovers_desktop_profile_and_skips_credentials() {
    let tmp = tempdir().unwrap();
    let base = tmp.path();
    let dsh_home = base.join(".dsh");
    fs::create_dir_all(dsh_home.join("skills").join("ui-styling")).unwrap();
    fs::create_dir_all(dsh_home.join("profiles").join("desktop")).unwrap();

    fs::write(
        dsh_home.join("skills").join("ui-styling").join("SKILL.md"),
        "---\nname: ui-styling\ndescription: 桌面界面样式与主题规范\n---\n# UI Styling\n",
    )
    .unwrap();

    fs::write(
        dsh_home
            .join("profiles")
            .join("desktop")
            .join("package.json"),
        r#"{
  "name": "dsh-profile-desktop",
  "private": true,
  "dsh": {
    "profile": {
      "bundles": ["@deepseek-ai/dsh-base", "dshmarket"]
    }
  }
}"#,
    )
    .unwrap();

    let cred_canary = "CANARY_DSH_CREDENTIALS_YAML_998877";
    fs::write(
        dsh_home.join(".credentials.yaml"),
        format!("api_key: {cred_canary}\n"),
    )
    .unwrap();

    let db_path = base.join("catalog.sqlite3");
    let db = Arc::new(CatalogDb::open(&db_path).unwrap());
    let root = db.register_root(RootRole::Global, &dsh_home).unwrap();
    let mgr = ScanManager::new(Arc::clone(&db));

    let report = mgr
        .scan_sync(
            StartScanRequest {
                root_ids: vec![root.id.clone()],
                tools: vec![ToolId::DeepseekHarness],
                profile: None,
                host_version_hints: BTreeMap::new(),
            },
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
    assert_eq!(report.status, "completed");

    let skills = db
        .search_entries(&SearchEntriesRequest {
            query: "ui-styling".to_string(),
            tools: vec!["deepseek_harness".to_string()],
            kinds: vec!["skill".to_string()],
            scope_ids: vec![],
            tags: vec![],
            favorites_only: false,
            sort_by: None,
            cursor: None,
            page_size: 20,
        })
        .unwrap();
    assert_eq!(skills.items.len(), 1);
    assert_eq!(skills.items[0].name, "ui-styling");

    let plugins = db
        .search_entries(&SearchEntriesRequest {
            query: "dshmarket".to_string(),
            tools: vec!["deepseek_harness".to_string()],
            kinds: vec!["plugin".to_string()],
            scope_ids: vec![],
            tags: vec![],
            favorites_only: false,
            sort_by: None,
            cursor: None,
            page_size: 20,
        })
        .unwrap();
    assert_eq!(plugins.items.len(), 1);
    assert_eq!(plugins.items[0].name, "dshmarket");

    // Verify `.credentials.yaml` was NEVER read into SQLite or WAL.
    let db_bytes = fs::read(&db_path).unwrap_or_default();
    let wal_bytes = fs::read(base.join("catalog.sqlite3-wal")).unwrap_or_default();
    assert!(
        !db_bytes
            .windows(cred_canary.len())
            .any(|w| w == cred_canary.as_bytes()),
        "Credential canary leaked into catalog.sqlite3!"
    );
    assert!(
        !wal_bytes
            .windows(cred_canary.len())
            .any(|w| w == cred_canary.as_bytes()),
        "Credential canary leaked into catalog.sqlite3-wal!"
    );
    println!("DSH_DESKTOP_PROFILE_AUTO_DISCOVERY_OK skills=1 plugins=2 cred_leaks=0");
}
