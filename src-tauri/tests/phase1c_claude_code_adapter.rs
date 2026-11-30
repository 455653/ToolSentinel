use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::SystemTime;
use tempfile::tempdir;
use toolsentinel_lib::adapters::claude_code::scan_claude_code;
use toolsentinel_lib::adapters::{AdapterContext, AdapterScope, CoverageStatus};
use toolsentinel_lib::catalog::db::{
    CatalogDb, EntryUpsertInput, EvidenceInput, SourcePublishRequest,
};
use toolsentinel_lib::experiments::skill_scanner::sha256_file;
use toolsentinel_lib::model::{
    ActionKind, EnabledState, ExtensionKind, Presence, RootRole, ToolId,
};
use toolsentinel_lib::roots::RestrictedReader;

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn snapshot_tree(root: &Path) -> BTreeMap<PathBuf, (String, SystemTime)> {
    let mut map = BTreeMap::new();
    fn visit(dir: &Path, out: &mut BTreeMap<PathBuf, (String, SystemTime)>) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let p = entry.path();
            if p.is_dir() {
                visit(&p, out);
            } else if p.is_file() {
                let hash = sha256_file(&p).unwrap();
                let mtime = fs::metadata(&p).unwrap().modified().unwrap();
                out.insert(p, (hash, mtime));
            }
        }
    }
    visit(root, &mut map);
    map
}

#[test]
fn t07_claude_five_types_against_fixtures_readonly_and_isolated() {
    let claude_fixtures = workspace_root().join("fixtures").join("claude_code");
    let before = snapshot_tree(&claude_fixtures);

    // 1. Skills: `api-docs` (user-invocable: true) gets `/api-docs`; `ctf-forensics` (user-invocable: false) MUST NOT.
    let skills_root = claude_fixtures.join("skills-positive");
    let skills_reader =
        RestrictedReader::new(&skills_root, Arc::new(AtomicBool::new(false))).unwrap();
    let mut ctx_known = AdapterContext::new("root-skills", AdapterScope::Project);
    ctx_known.host_version_hint = Some("claude-code-2.1.105".to_string());
    let out_skills = scan_claude_code(&skills_reader, &ctx_known);

    let api_docs = out_skills
        .records
        .iter()
        .find(|r| r.kind == ExtensionKind::Skill && r.native_key == "api-docs")
        .unwrap();
    assert_eq!(api_docs.actions.len(), 1);
    assert_eq!(api_docs.actions[0].kind, ActionKind::HostInput);
    assert_eq!(api_docs.actions[0].text, "/api-docs");
    assert!(api_docs.actions[0].copyable);

    let model_only = out_skills
        .records
        .iter()
        .find(|r| r.kind == ExtensionKind::Skill && r.native_key == "ctf-forensics")
        .unwrap();
    assert!(
        model_only
            .actions
            .iter()
            .all(|a| a.kind != ActionKind::HostInput),
        "user-invocable: false MUST NOT generate direct /ctf-forensics host_input"
    );

    // Unknown host version hides direct slash command even for user-invocable skill.
    let out_skills_unk = scan_claude_code(
        &skills_reader,
        &AdapterContext::new("root-skills", AdapterScope::Project),
    );
    let api_unk = out_skills_unk
        .records
        .iter()
        .find(|r| r.native_key == "api-docs")
        .unwrap();
    assert!(api_unk.actions.is_empty());

    // 2. MCP: user global + project-a private + project-a shared; project-b & secret MUST NOT leak!
    let mcp_home = claude_fixtures.join("mcp-positive").join("user_home");
    let mcp_home_reader =
        RestrictedReader::new(&mcp_home, Arc::new(AtomicBool::new(false))).unwrap();
    let mut ctx_home = AdapterContext::new("global-root", AdapterScope::Global);
    ctx_home.approved_project_key = Some("D:/synthetic/project-a".to_string());
    ctx_home.global_grant_root_id = Some("global-root".to_string());
    let out_mcp_home = scan_claude_code(&mcp_home_reader, &ctx_home);
    let mcp_home_json = serde_json::to_string(&out_mcp_home).unwrap();
    assert!(
        !mcp_home_json.contains("proj-b-must-not-leak"),
        "unapproved project-b MCP MUST NOT appear"
    );
    assert!(
        !mcp_home_json.contains("SYNTHETIC_CLAUDE_SECRET_DO_NOT_LEAK"),
        "synthetic secret MUST NOT appear"
    );

    let global_mcp = out_mcp_home
        .records
        .iter()
        .find(|r| r.native_key == "global-db-docs")
        .unwrap();
    assert_eq!(global_mcp.scope_detail.as_deref(), Some("global"));

    let priv_mcp = out_mcp_home
        .records
        .iter()
        .find(|r| r.native_key == "proj-a-private")
        .unwrap();
    assert_eq!(priv_mcp.scope_detail.as_deref(), Some("project_private"));
    assert_eq!(
        priv_mcp.extra_grant_root_ids,
        vec!["global-root".to_string()]
    );

    let proj_a_dir = claude_fixtures.join("mcp-positive").join("project-a");
    let proj_a_reader =
        RestrictedReader::new(&proj_a_dir, Arc::new(AtomicBool::new(false))).unwrap();
    let out_mcp_shared = scan_claude_code(
        &proj_a_reader,
        &AdapterContext::new("proj-a-root", AdapterScope::Project),
    );
    let shared_mcp = out_mcp_shared
        .records
        .iter()
        .find(|r| r.native_key == "proj-a-shared")
        .unwrap();
    assert_eq!(shared_mcp.scope_detail.as_deref(), Some("project_shared"));

    // 3. Plugins: installed + enabled vs declared-only (`INSTALL_RECORD_MISSING`).
    let plug_root = claude_fixtures.join("plugins-positive");
    let plug_reader = RestrictedReader::new(&plug_root, Arc::new(AtomicBool::new(false))).unwrap();
    let out_plug = scan_claude_code(
        &plug_reader,
        &AdapterContext::new("root-plug", AdapterScope::Global),
    );
    let installed_plug = out_plug
        .records
        .iter()
        .find(|r| r.native_key == "security-kit@demo-market")
        .unwrap();
    assert_eq!(installed_plug.presence, Presence::Installed);
    assert_eq!(installed_plug.enabled, EnabledState::Yes);

    let declared_only = out_plug
        .records
        .iter()
        .find(|r| r.native_key == "declared-only@demo-market")
        .unwrap();
    assert_eq!(declared_only.presence, Presence::Declared);
    assert_eq!(declared_only.enabled, EnabledState::Yes);
    assert!(
        out_plug
            .diagnostics
            .iter()
            .any(|d| d.code == "INSTALL_RECORD_MISSING")
    );

    // 4. Agents positive
    let agent_root = claude_fixtures.join("agents-positive");
    let agent_reader =
        RestrictedReader::new(&agent_root, Arc::new(AtomicBool::new(false))).unwrap();
    let out_agent = scan_claude_code(
        &agent_reader,
        &AdapterContext::new("root-agent", AdapterScope::Project),
    );
    assert_eq!(
        out_agent
            .records
            .iter()
            .filter(|r| r.kind == ExtensionKind::Agent && r.native_key == "code-reviewer")
            .count(),
        1
    );

    // 5. Commands positive
    let cmd_root = claude_fixtures.join("commands-positive");
    let cmd_reader = RestrictedReader::new(&cmd_root, Arc::new(AtomicBool::new(false))).unwrap();
    let mut ctx_cmd = AdapterContext::new("root-cmd", AdapterScope::Project);
    ctx_cmd.host_version_hint = Some("claude-code-2.1.105".to_string());
    let out_cmd = scan_claude_code(&cmd_reader, &ctx_cmd);
    let rel_notes = out_cmd
        .records
        .iter()
        .find(|r| r.kind == ExtensionKind::Command && r.native_key == "release-notes")
        .unwrap();
    assert_eq!(rel_notes.actions[0].text, "/release-notes");

    // Read-only guarantee across all Claude fixtures.
    let after = snapshot_tree(&claude_fixtures);
    assert_eq!(before, after, "fixtures/claude_code must remain read-only");
}

#[test]
fn t07_claude_plugins_states_nested_commands_same_name_and_project_revocation() {
    let tmp = tempdir().unwrap();
    let global_home = tmp.path().join("home");
    let external_plugin_dir = tmp.path().join("outside_plugin_bundle");
    let proj_a = tmp.path().join("project_a");
    let proj_b = tmp.path().join("project_b");
    fs::create_dir_all(global_home.join(".claude/skills/ctf-forensics")).unwrap();
    fs::create_dir_all(global_home.join(".claude/commands/ops")).unwrap();
    fs::create_dir_all(global_home.join(".claude/plugins/cache/orphan-leftover")).unwrap();
    fs::create_dir_all(global_home.join(".claude/plugins/local-kit/skills/audit")).unwrap();
    fs::create_dir_all(global_home.join(".claude/plugins/local-kit/commands")).unwrap();
    fs::create_dir_all(&external_plugin_dir).unwrap();
    fs::create_dir_all(proj_a.join(".claude/skills/ctf-forensics")).unwrap();
    fs::create_dir_all(proj_b.join(".claude/skills/ctf-forensics")).unwrap();

    // Outside plugin file that MUST NEVER be read when installPath points outside authorized root.
    fs::write(
        external_plugin_dir.join("secret.txt"),
        "OUTSIDE_SECRET_DO_NOT_READ",
    )
    .unwrap();

    // Same-name skill across global, project A, and project B.
    fs::write(
        global_home.join(".claude/skills/ctf-forensics/SKILL.md"),
        "---\nname: ctf-forensics\ndescription: Global skill\nuser-invocable: false\n---\n",
    )
    .unwrap();
    fs::write(
        proj_a.join(".claude/skills/ctf-forensics/SKILL.md"),
        "---\nname: ctf-forensics\ndescription: Project A skill\n---\n",
    )
    .unwrap();
    fs::write(
        proj_b.join(".claude/skills/ctf-forensics/SKILL.md"),
        "---\nname: ctf-forensics\ndescription: Project B skill\n---\n",
    )
    .unwrap();

    // Nested command `ops/deploy.md` -> `ops:deploy`
    fs::write(
        global_home.join(".claude/commands/ops/deploy.md"),
        "---\ndescription: Nested deploy command\n---\n",
    )
    .unwrap();

    // In-bounds authorized plugin with child skill + command; disabled plugin; external-path plugin; missing-path plugin.
    fs::write(
        global_home.join(".claude/plugins/local-kit/skills/audit/SKILL.md"),
        "---\nname: audit\ndescription: Plugin audit skill\n---\n",
    )
    .unwrap();
    fs::write(
        global_home.join(".claude/plugins/local-kit/commands/check.md"),
        "---\ndescription: Plugin check command\n---\n",
    )
    .unwrap();

    let installed_json = serde_json::json!({
        "version": 2,
        "plugins": {
            "local-kit@mkt": [{
                "scope": "user",
                "installPath": ".claude/plugins/local-kit",
                "version": "1.0.0"
            }],
            "external-kit@mkt": [{
                "scope": "user",
                "installPath": external_plugin_dir.to_string_lossy(),
                "version": "2.0.0"
            }],
            "missing-kit@mkt": [{
                "scope": "user",
                "installPath": ".claude/plugins/does-not-exist",
                "version": "0.1.0"
            }]
        }
    });
    fs::write(
        global_home.join(".claude/plugins/installed_plugins.json"),
        serde_json::to_string_pretty(&installed_json).unwrap(),
    )
    .unwrap();

    fs::write(
        global_home.join(".claude/settings.json"),
        r#"{"enabledPlugins":{"local-kit@mkt":true,"disabled-only@mkt":false}}"#,
    )
    .unwrap();

    let proj_a_key = proj_a.to_string_lossy().replace('\\', "/");
    let proj_b_key = proj_b.to_string_lossy().replace('\\', "/");
    let claude_json = serde_json::json!({
        "mcpServers": {
            "user-global-mcp": { "command": "node", "args": ["u.js"] }
        },
        "projects": {
            proj_a_key.clone(): {
                "mcpServers": {
                    "proj-a-priv-mcp": { "type": "http", "url": "https://example.invalid/a" }
                }
            },
            proj_b_key: {
                "mcpServers": {
                    "proj-b-priv-mcp": { "command": "python", "args": ["b.py"] }
                }
            }
        }
    });
    fs::write(
        global_home.join(".claude.json"),
        serde_json::to_string_pretty(&claude_json).unwrap(),
    )
    .unwrap();

    let home_reader =
        RestrictedReader::new(&global_home, Arc::new(AtomicBool::new(false))).unwrap();
    let mut ctx = AdapterContext::new("home-root", AdapterScope::Global);
    ctx.host_version_hint = Some("claude-code-2.1.105".to_string());
    ctx.approved_project_key = Some(proj_a_key);
    ctx.global_grant_root_id = Some("home-root".to_string());
    let out = scan_claude_code(&home_reader, &ctx);

    let out_json = serde_json::to_string(&out).unwrap();
    assert!(!out_json.contains("proj-b-priv-mcp"));
    assert!(!out_json.contains("OUTSIDE_SECRET_DO_NOT_READ"));

    // Verify nested command `ops:deploy`
    let ops_deploy = out
        .records
        .iter()
        .find(|r| r.kind == ExtensionKind::Command && r.native_key == "ops:deploy")
        .unwrap();
    assert_eq!(ops_deploy.actions[0].text, "/ops:deploy");

    // Verify plugin states: installed in-bounds with namespaced children, disabled-only, external ref, missing path, orphan cache.
    let local_kit = out
        .records
        .iter()
        .find(|r| r.native_key == "local-kit@mkt")
        .unwrap();
    assert_eq!(local_kit.presence, Presence::Installed);
    assert_eq!(local_kit.enabled, EnabledState::Yes);
    assert!(
        local_kit
            .contains
            .contains(&"skill:local-kit:audit".to_string())
    );
    assert!(
        local_kit
            .contains
            .contains(&"command:local-kit:check".to_string())
    );

    let disabled_only = out
        .records
        .iter()
        .find(|r| r.native_key == "disabled-only@mkt")
        .unwrap();
    assert_eq!(disabled_only.presence, Presence::Declared);
    assert_eq!(disabled_only.enabled, EnabledState::No);

    let ext_kit = out
        .records
        .iter()
        .find(|r| r.native_key == "external-kit@mkt")
        .unwrap();
    assert!(ext_kit.external_reference.is_some());
    assert!(
        out.diagnostics
            .iter()
            .any(|d| d.code == "EXTERNAL_INSTALL_PATH_NOT_AUTHORIZED")
    );

    let missing_kit = out
        .records
        .iter()
        .find(|r| r.native_key == "missing-kit@mkt")
        .unwrap();
    assert_eq!(missing_kit.presence, Presence::Declared);
    assert!(
        out.diagnostics
            .iter()
            .any(|d| d.code == "INSTALL_PATH_MISSING")
    );

    let orphan = out
        .records
        .iter()
        .find(|r| r.native_key == "orphan-cache:orphan-leftover")
        .unwrap();
    assert_eq!(orphan.presence, Presence::Files);
    assert_eq!(orphan.enabled, EnabledState::Unknown);

    // Verify real CatalogDb revocation of project A:
    // project-a private MCP disappears while independent global user MCP stays searchable!
    let db = CatalogDb::open(&tmp.path().join("catalog.sqlite3")).unwrap();
    let r_global = db.register_root(RootRole::Global, &global_home).unwrap();
    let r_proj_a = db.register_root(RootRole::Project, &proj_a).unwrap();
    let g_id: i64 = r_global.id.parse().unwrap();
    let a_id: i64 = r_proj_a.id.parse().unwrap();

    let run_id = db.begin_scan_run("2026-11-25T06:00:00Z").unwrap();
    let (src_global, ep_g) = db
        .register_source_request(g_id, ToolId::ClaudeCode, "global", "", "mcp", run_id)
        .unwrap();
    let (src_priv_a, ep_a) = db
        .register_source_request(
            a_id,
            ToolId::ClaudeCode,
            "project_private",
            "",
            "mcp",
            run_id,
        )
        .unwrap();

    let to_upsert = |key: &str, loc: &str| EntryUpsertInput {
        kind: ExtensionKind::Mcp,
        native_key: key.to_string(),
        locator: loc.to_string(),
        name: key.to_string(),
        name_norm: key.to_lowercase(),
        summary: format!("Claude MCP {key}"),
        version: None,
        presence: Presence::Declared,
        enabled: EnabledState::Unknown,
        alias_tags: "mcp claude".to_string(),
        evidence: vec![EvidenceInput {
            origin: "claude_mcp_json".to_string(),
            reference: loc.to_string(),
        }],
        tags: vec![],
        guide_sections: vec![],
        actions: vec![],
    };

    db.publish_source_snapshot(&SourcePublishRequest {
        run_id,
        source_id: src_global,
        required_root_epochs: vec![(g_id, ep_g)],
        additional_grant_root_ids: vec![],
        entries: vec![to_upsert(
            "user-global-mcp",
            ".claude.json#mcpServers.user-global-mcp",
        )],
        scan_results: vec![],
        complete_enumeration: true,
        finished_at_utc: "2026-11-25T06:00:01Z".to_string(),
        fingerprint: None,
    })
    .unwrap();

    db.publish_source_snapshot(&SourcePublishRequest {
        run_id,
        source_id: src_priv_a,
        required_root_epochs: vec![(a_id, ep_a), (g_id, ep_g)],
        additional_grant_root_ids: vec![g_id],
        entries: vec![to_upsert(
            "proj-a-priv-mcp",
            ".claude.json#projects[a].mcpServers.proj-a-priv-mcp",
        )],
        scan_results: vec![],
        complete_enumeration: true,
        finished_at_utc: "2026-11-25T06:00:02Z".to_string(),
        fingerprint: None,
    })
    .unwrap();

    assert_eq!(db.search_entries_basic("mcp").unwrap().len(), 2);

    // Revoke project A -> proj-a-priv-mcp vanishes, user-global-mcp remains!
    db.remove_root(a_id).unwrap();
    let after_revoke = db.search_entries_basic("mcp").unwrap();
    assert_eq!(after_revoke.len(), 1);
    assert_eq!(after_revoke[0].name, "user-global-mcp");

    // Coverage check: verify non-empty coverage cells exist for all 5 kinds.
    assert_eq!(out.coverage.len(), 5);
    assert!(
        out.coverage
            .iter()
            .any(|c| c.kind == ExtensionKind::Plugin && c.coverage == CoverageStatus::Scanned)
    );
}
