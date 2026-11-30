use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::SystemTime;
use tempfile::tempdir;
use toolsentinel_lib::adapters::codex::scan_codex;
use toolsentinel_lib::adapters::{AdapterContext, AdapterScope, CoverageStatus};
use toolsentinel_lib::experiments::skill_scanner::sha256_file;
use toolsentinel_lib::model::{ActionKind, EnabledState, ExtensionKind, Presence, ToolId};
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
fn t06_codex_five_types_against_fixtures_readonly_and_secret_free() {
    let codex_fixtures = workspace_root().join("fixtures").join("codex");
    let before = snapshot_tree(&codex_fixtures);

    // 1. Skills positive: with confirmed Codex CLI version vs unknown host version.
    let skills_root = codex_fixtures.join("skills-positive");
    let skills_reader =
        RestrictedReader::new(&skills_root, Arc::new(AtomicBool::new(false))).unwrap();

    let mut ctx_known = AdapterContext::new("root-skills", AdapterScope::Project);
    ctx_known.host_version_hint = Some("codex-cli-0.169.1".to_string());
    let out_skills_1 = scan_codex(&skills_reader, &ctx_known);
    let out_skills_2 = scan_codex(&skills_reader, &ctx_known);
    assert_eq!(
        out_skills_1, out_skills_2,
        "repeat scan must be deterministic"
    );

    let skill_recs: Vec<_> = out_skills_1
        .records
        .iter()
        .filter(|r| r.kind == ExtensionKind::Skill)
        .collect();
    assert_eq!(skill_recs.len(), 1);
    assert_eq!(skill_recs[0].tool, ToolId::Codex);
    assert_eq!(skill_recs[0].native_key, "ctf-forensics");
    assert_eq!(
        skill_recs[0].locator,
        ".agents/skills/ctf-forensics/skill.md"
    );
    assert_eq!(skill_recs[0].actions.len(), 1);
    assert_eq!(skill_recs[0].actions[0].kind, ActionKind::HostInput);
    assert_eq!(skill_recs[0].actions[0].surface, "codex_cli");
    assert_eq!(skill_recs[0].actions[0].text, "$ctf-forensics");
    assert!(skill_recs[0].actions[0].copyable);

    // Unknown host version hides direct `$ctf-forensics` host_input action.
    let ctx_unknown = AdapterContext::new("root-skills", AdapterScope::Project);
    let out_skills_unknown = scan_codex(&skills_reader, &ctx_unknown);
    let unk_rec = out_skills_unknown
        .records
        .iter()
        .find(|r| r.kind == ExtensionKind::Skill)
        .unwrap();
    assert!(
        unk_rec
            .actions
            .iter()
            .all(|a| a.kind != ActionKind::HostInput),
        "unknown host version must not emit direct copyable host_input"
    );

    // 2. MCP positive: safe metadata only, zero secret/arg leakage.
    let mcp_root = codex_fixtures.join("mcp-positive");
    let mcp_reader = RestrictedReader::new(&mcp_root, Arc::new(AtomicBool::new(false))).unwrap();
    let out_mcp = scan_codex(
        &mcp_reader,
        &AdapterContext::new("root-mcp", AdapterScope::Project),
    );
    let mcp_json = serde_json::to_string(&out_mcp).unwrap();
    assert!(
        !mcp_json.contains("SYNTHETIC_DUMMY_SECRET_DO_NOT_LEAK"),
        "synthetic secret MUST NEVER appear in adapter output"
    );
    assert!(
        !mcp_json.contains("docs-server.js"),
        "MCP startup args MUST NEVER appear in adapter output"
    );
    let mcp_recs: Vec<_> = out_mcp
        .records
        .iter()
        .filter(|r| r.kind == ExtensionKind::Mcp)
        .collect();
    assert_eq!(mcp_recs.len(), 2);
    let docs = mcp_recs
        .iter()
        .find(|r| r.native_key == "docs_search")
        .unwrap();
    assert_eq!(docs.transport.as_deref(), Some("stdio"));
    assert_eq!(docs.enabled, EnabledState::Yes);
    assert!(docs.effective_pending_verification);
    assert!(docs.actions.is_empty());

    let remote = mcp_recs
        .iter()
        .find(|r| r.native_key == "remote_api")
        .unwrap();
    assert_eq!(remote.transport.as_deref(), Some("http"));
    assert_eq!(remote.enabled, EnabledState::No);
    assert!(remote.actions.is_empty());

    // 3. Plugins positive: marketplace + orphan cache NOT marked enabled.
    let plugins_root = codex_fixtures.join("plugins-positive");
    let plugins_reader =
        RestrictedReader::new(&plugins_root, Arc::new(AtomicBool::new(false))).unwrap();
    let out_plugins = scan_codex(
        &plugins_reader,
        &AdapterContext::new("root-plugins", AdapterScope::Global),
    );
    let plug_recs: Vec<_> = out_plugins
        .records
        .iter()
        .filter(|r| r.kind == ExtensionKind::Plugin)
        .collect();
    assert_eq!(plug_recs.len(), 2);
    let cached = plug_recs
        .iter()
        .find(|r| r.native_key == "local-market/demo-plugin@1.0.0")
        .unwrap();
    assert_eq!(cached.enabled, EnabledState::Unknown);
    assert!(cached.effective_pending_verification);
    assert!(
        cached
            .evidence
            .iter()
            .any(|e| e.origin == "stale_or_orphan_cache")
    );

    // 4. Agents positive: triage-helper found, AGENTS.md excluded.
    let agents_root = codex_fixtures.join("agents-positive");
    let agents_reader =
        RestrictedReader::new(&agents_root, Arc::new(AtomicBool::new(false))).unwrap();
    let out_agents = scan_codex(
        &agents_reader,
        &AdapterContext::new("root-agents", AdapterScope::Project),
    );
    let agent_recs: Vec<_> = out_agents
        .records
        .iter()
        .filter(|r| r.kind == ExtensionKind::Agent)
        .collect();
    assert_eq!(agent_recs.len(), 1);
    assert_eq!(agent_recs[0].native_key, "triage-helper");
    assert!(
        !serde_json::to_string(&out_agents)
            .unwrap()
            .contains("AGENTS.md")
    );

    // 5. Commands legacy: marked deprecated, NO direct copyable action.
    let cmd_root = codex_fixtures.join("commands-legacy");
    let cmd_reader = RestrictedReader::new(&cmd_root, Arc::new(AtomicBool::new(false))).unwrap();
    let out_cmd = scan_codex(
        &cmd_reader,
        &AdapterContext::new("root-cmd", AdapterScope::Global),
    );
    let cmd_recs: Vec<_> = out_cmd
        .records
        .iter()
        .filter(|r| r.kind == ExtensionKind::Command)
        .collect();
    assert_eq!(cmd_recs.len(), 1);
    assert_eq!(cmd_recs[0].native_key, "prompts:daily-review");
    assert!(cmd_recs[0].legacy_deprecated);
    assert!(cmd_recs[0].effective_pending_verification);
    assert!(
        cmd_recs[0].actions.is_empty(),
        "deprecated prompts must not expose direct copyable command"
    );

    // Project scope must NOT guess prompts commands.
    let out_cmd_proj = scan_codex(
        &cmd_reader,
        &AdapterContext::new("root-cmd", AdapterScope::Project),
    );
    let proj_cmd_cov = out_cmd_proj
        .coverage
        .iter()
        .find(|c| c.kind == ExtensionKind::Command)
        .unwrap();
    assert_eq!(proj_cmd_cov.coverage, CoverageStatus::NoStaticEntry);
    assert_eq!(proj_cmd_cov.found_count, None);

    // Verify 100% read-only: every file hash and mtime under fixtures/codex is unchanged.
    let after = snapshot_tree(&codex_fixtures);
    assert_eq!(
        before, after,
        "fixtures/codex must remain strictly read-only"
    );
}

#[test]
fn t06_codex_edge_cases_empty_missing_corrupt_duplicates_and_plugin_children() {
    // A. Empty valid declarations report Scanned + Some(0); missing entries report NoStaticEntry + None.
    let empty_tmp = tempdir().unwrap();
    fs::create_dir_all(empty_tmp.path().join(".agents/skills")).unwrap();
    fs::create_dir_all(empty_tmp.path().join(".codex")).unwrap();
    fs::write(
        empty_tmp.path().join(".codex/config.toml"),
        "[mcp_servers]\n",
    )
    .unwrap();
    let empty_reader =
        RestrictedReader::new(empty_tmp.path(), Arc::new(AtomicBool::new(false))).unwrap();
    let out_empty = scan_codex(
        &empty_reader,
        &AdapterContext::new("empty", AdapterScope::Project),
    );
    let skill_cov = out_empty
        .coverage
        .iter()
        .find(|c| c.kind == ExtensionKind::Skill)
        .unwrap();
    assert_eq!(skill_cov.coverage, CoverageStatus::Scanned);
    assert_eq!(skill_cov.found_count, Some(0));

    let mcp_cov = out_empty
        .coverage
        .iter()
        .find(|c| c.kind == ExtensionKind::Mcp)
        .unwrap();
    assert_eq!(mcp_cov.coverage, CoverageStatus::Scanned);
    assert_eq!(mcp_cov.found_count, Some(0));

    let agent_cov = out_empty
        .coverage
        .iter()
        .find(|c| c.kind == ExtensionKind::Agent)
        .unwrap();
    assert_eq!(agent_cov.coverage, CoverageStatus::NoStaticEntry);
    assert_eq!(agent_cov.found_count, None);

    // B. Corrupt TOML config & invalid agent MUST report Failed + found_count = None (NEVER Some(0)).
    let corrupt_tmp = tempdir().unwrap();
    fs::create_dir_all(corrupt_tmp.path().join(".codex/agents")).unwrap();
    fs::write(
        corrupt_tmp.path().join(".codex/config.toml"),
        "[mcp_servers\nBROKEN_TOML ===\n",
    )
    .unwrap();
    fs::write(
        corrupt_tmp.path().join(".codex/agents/incomplete.toml"),
        "name = \"missing-desc\"\n",
    )
    .unwrap();
    let corrupt_reader =
        RestrictedReader::new(corrupt_tmp.path(), Arc::new(AtomicBool::new(false))).unwrap();
    let out_corrupt = scan_codex(
        &corrupt_reader,
        &AdapterContext::new("corrupt", AdapterScope::Project),
    );
    let bad_mcp = out_corrupt
        .coverage
        .iter()
        .find(|c| c.kind == ExtensionKind::Mcp)
        .unwrap();
    assert_eq!(bad_mcp.coverage, CoverageStatus::Failed);
    assert_eq!(bad_mcp.found_count, None);

    let bad_agent = out_corrupt
        .coverage
        .iter()
        .find(|c| c.kind == ExtensionKind::Agent)
        .unwrap();
    assert_eq!(bad_agent.coverage, CoverageStatus::Failed);
    assert_eq!(bad_agent.found_count, None);
    assert!(
        out_corrupt
            .diagnostics
            .iter()
            .any(|d| d.code == "INVALID_AGENT_DEFINITION")
    );

    // C. Duplicate names across primary vs compat dir, active plugin + stale version + child skill.
    let complex_tmp = tempdir().unwrap();
    let root = complex_tmp.path();
    fs::create_dir_all(root.join(".agents/skills/dup-skill")).unwrap();
    fs::write(
        root.join(".agents/skills/dup-skill/SKILL.md"),
        "---\nname: dup-skill\ndescription: Primary skill\n---\n",
    )
    .unwrap();
    fs::create_dir_all(root.join(".codex/skills/dup-skill")).unwrap();
    fs::write(
        root.join(".codex/skills/dup-skill/SKILL.md"),
        "---\nname: dup-skill\ndescription: Legacy compat skill\n---\n",
    )
    .unwrap();

    // Active plugin v2.0.0 with child skill + stale cache v1.0.0 + enablement-only plugin.
    fs::write(
        root.join(".codex/config.toml"),
        "[plugins.\"mkt/kit\"]\nenabled = true\nversion = \"2.0.0\"\n\n[plugins.\"mkt/declared-only\"]\nenabled = true\n",
    )
    .unwrap();
    let v1 = root.join(".codex/plugins/cache/mkt/kit/1.0.0/.codex-plugin");
    fs::create_dir_all(&v1).unwrap();
    fs::write(
        v1.join("plugin.json"),
        r#"{"name":"kit","version":"1.0.0","description":"Old cached version"}"#,
    )
    .unwrap();

    let v2 = root.join(".codex/plugins/cache/mkt/kit/2.0.0");
    fs::create_dir_all(v2.join("skills/bundled-helper")).unwrap();
    fs::write(
        v2.join("plugin.json"),
        r#"{"name":"kit","version":"2.0.0","description":"Active installed version"}"#,
    )
    .unwrap();
    fs::write(
        v2.join("skills/bundled-helper/SKILL.md"),
        "---\nname: bundled-helper\ndescription: Bundled skill\n---\n",
    )
    .unwrap();

    let complex_reader = RestrictedReader::new(root, Arc::new(AtomicBool::new(false))).unwrap();
    let mut ctx = AdapterContext::new("complex", AdapterScope::Global);
    ctx.host_version_hint = Some("codex-cli-0.169.1".to_string());
    let out = scan_codex(&complex_reader, &ctx);

    let dup_skills: Vec<_> = out
        .records
        .iter()
        .filter(|r| r.kind == ExtensionKind::Skill && r.native_key == "dup-skill")
        .collect();
    assert_eq!(
        dup_skills.len(),
        2,
        "same-name skills across primary and compat dirs must be kept separate"
    );
    assert_eq!(
        dup_skills.iter().filter(|r| r.compatibility_entry).count(),
        1
    );

    let active_plug = out
        .records
        .iter()
        .find(|r| r.kind == ExtensionKind::Plugin && r.native_key == "mkt/kit@2.0.0")
        .unwrap();
    assert_eq!(active_plug.presence, Presence::Installed);
    assert_eq!(active_plug.enabled, EnabledState::Yes);
    assert!(
        active_plug
            .contains
            .contains(&"skill:bundled-helper".to_string())
    );

    let stale_plug = out
        .records
        .iter()
        .find(|r| r.kind == ExtensionKind::Plugin && r.native_key == "mkt/kit@1.0.0")
        .unwrap();
    assert_eq!(stale_plug.presence, Presence::Files);
    assert_eq!(stale_plug.enabled, EnabledState::Unknown);
    assert!(stale_plug.compatibility_entry);

    let decl_only = out
        .records
        .iter()
        .find(|r| r.kind == ExtensionKind::Plugin && r.native_key == "mkt/declared-only")
        .unwrap();
    assert_eq!(decl_only.presence, Presence::Declared);
    assert_eq!(decl_only.enabled, EnabledState::Yes);
}
