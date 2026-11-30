use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::SystemTime;
use tempfile::tempdir;
use toolsentinel_lib::adapters::deepseek_harness::scan_deepseek_harness;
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
fn t08_dsh_five_types_against_fixtures_readonly_and_secret_free() {
    let dsh_fixtures = workspace_root().join("fixtures").join("deepseek_harness");
    let before = snapshot_tree(&dsh_fixtures);

    // 1. Skills: both `<dir>/SKILL.md` AND flat `<name>.md`
    let skills_root = dsh_fixtures.join("skills-positive");
    let skills_reader =
        RestrictedReader::new(&skills_root, Arc::new(AtomicBool::new(false))).unwrap();
    let out_skills = scan_deepseek_harness(
        &skills_reader,
        &AdapterContext::new("root-skills", AdapterScope::Project),
    );
    let skill_keys: Vec<_> = out_skills
        .records
        .iter()
        .filter(|r| r.kind == ExtensionKind::Skill)
        .map(|r| r.native_key.as_str())
        .collect();
    assert_eq!(skill_keys, vec!["ctf-forensics", "quick-lint"]);

    // 2. MCP: client + manager `config.servers`, zero secret leak, legacy `settings.yaml` clue only!
    let mcp_root = dsh_fixtures.join("mcp-positive");
    let mcp_reader = RestrictedReader::new(&mcp_root, Arc::new(AtomicBool::new(false))).unwrap();
    let out_mcp = scan_deepseek_harness(
        &mcp_reader,
        &AdapterContext::new("root-mcp", AdapterScope::Global),
    );
    let mcp_json = serde_json::to_string(&out_mcp).unwrap();
    assert!(
        !mcp_json.contains("SYNTHETIC_DSH_SECRET_DO_NOT_LEAK"),
        "synthetic DSH secret MUST NEVER leak"
    );
    assert!(
        out_mcp
            .diagnostics
            .iter()
            .any(|d| d.code == "LEGACY_SETTINGS_YAML_CLUE")
    );
    let mcp_keys: Vec<_> = out_mcp
        .records
        .iter()
        .filter(|r| r.kind == ExtensionKind::Mcp)
        .map(|r| r.native_key.as_str())
        .collect();
    assert!(mcp_keys.contains(&"mcp-client-docs"));
    assert!(mcp_keys.contains(&"sql-helper"));

    // 3. Plugins: declared bundle found (`Files`), plain npm dependency `lodash` excluded!
    let plug_root = dsh_fixtures.join("plugins-positive");
    let plug_reader = RestrictedReader::new(&plug_root, Arc::new(AtomicBool::new(false))).unwrap();
    let out_plug = scan_deepseek_harness(
        &plug_reader,
        &AdapterContext::new("root-plug", AdapterScope::Global),
    );
    let plug_recs: Vec<_> = out_plug
        .records
        .iter()
        .filter(|r| r.kind == ExtensionKind::Plugin)
        .collect();
    assert_eq!(plug_recs.len(), 1);
    assert_eq!(plug_recs[0].native_key, "@synthetic/dsh-demo-bundle");
    assert_eq!(plug_recs[0].presence, Presence::Files);
    assert!(!serde_json::to_string(&out_plug).unwrap().contains("lodash"));

    // 4. Agents: `@deepseek-ai/dsh-agent-preset` -> `forensics-preset`
    let agent_root = dsh_fixtures.join("agents-positive");
    let agent_reader =
        RestrictedReader::new(&agent_root, Arc::new(AtomicBool::new(false))).unwrap();
    let out_agent = scan_deepseek_harness(
        &agent_reader,
        &AdapterContext::new("root-agent", AdapterScope::Global),
    );
    let agent_recs: Vec<_> = out_agent
        .records
        .iter()
        .filter(|r| r.kind == ExtensionKind::Agent)
        .collect();
    assert_eq!(agent_recs.len(), 1);
    assert_eq!(agent_recs[0].native_key, "forensics-preset");
    assert_eq!(agent_recs[0].tool, ToolId::DeepseekHarness);

    // 5. Commands: `@deepseek-ai/dsh-command-compact` -> `/compact` with dual evidence;
    //    `@synthetic/runtime-only-plugin` MUST NOT be guessed as a slash command!
    let cmd_root = dsh_fixtures.join("commands-positive");
    let cmd_reader = RestrictedReader::new(&cmd_root, Arc::new(AtomicBool::new(false))).unwrap();
    let mut ctx_cmd = AdapterContext::new("root-cmd", AdapterScope::Global);
    ctx_cmd.host_version_hint = Some("dsh-0.1.0-4b399c3".to_string());
    let out_cmd = scan_deepseek_harness(&cmd_reader, &ctx_cmd);

    let cmd_recs: Vec<_> = out_cmd
        .records
        .iter()
        .filter(|r| r.kind == ExtensionKind::Command)
        .collect();
    assert_eq!(
        cmd_recs.len(),
        1,
        "must not guess command for runtime-only plugin"
    );
    assert_eq!(cmd_recs[0].native_key, "/compact");
    assert_eq!(cmd_recs[0].evidence.len(), 2);
    assert_eq!(cmd_recs[0].actions.len(), 1);
    assert_eq!(cmd_recs[0].actions[0].kind, ActionKind::HostInput);
    assert_eq!(cmd_recs[0].actions[0].text, "/compact");
    assert!(
        out_cmd
            .diagnostics
            .iter()
            .any(|d| d.code == "RUNTIME_COMMANDS_NON_ENUMERABLE")
    );

    // Read-only invariance across all fixtures including legacy `settings.yaml`.
    let after = snapshot_tree(&dsh_fixtures);
    assert_eq!(
        before, after,
        "fixtures/deepseek_harness must remain read-only"
    );
}

#[test]
fn t08_dsh_multilayer_override_profiles_dynamic_expr_and_corrupt_patch() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    // Create two profiles (`alpha`, `beta`) + a local bundle with its own patch + home patch.
    let bundle_dir = root.join("bundles/base-bundle");
    let prof_alpha = root.join("profiles/alpha");
    let prof_beta = root.join("profiles/beta");
    fs::create_dir_all(&bundle_dir).unwrap();
    fs::create_dir_all(&prof_alpha).unwrap();
    fs::create_dir_all(&prof_beta).unwrap();

    fs::write(
        bundle_dir.join("package.json"),
        r#"{"name":"@synthetic/base-bundle","version":"0.2.0","dsh":{"bundle":{"patch":"./cordis.patch.yml"}}}"#,
    )
    .unwrap();
    fs::write(
        bundle_dir.join("cordis.patch.yml"),
        "plugins:\n  - id: shared-mcp\n    name: \"@deepseek-ai/dsh-mcp-client\"\n    config:\n      transport: stdio\n      enabled: false\n",
    )
    .unwrap();

    // Profile `alpha` declares `base-bundle` and overrides `shared-mcp` to `http` + `enabled: true`
    fs::write(
        prof_alpha.join("package.json"),
        r#"{"name":"p-alpha","dependencies":{"@synthetic/base-bundle":"file:../../bundles/base-bundle"},"dsh":{"profile":{"bundles":["@synthetic/base-bundle"]}}}"#,
    )
    .unwrap();
    fs::write(
        prof_alpha.join("cordis.patch.yml"),
        "plugins:\n  - id: shared-mcp\n    name: \"@deepseek-ai/dsh-mcp-client\"\n    config:\n      transport: http\n      enabled: true\n",
    )
    .unwrap();

    // Profile `beta` has a corrupt YAML patch + a dynamic expression in home? Test corrupt separately below.
    fs::write(
        prof_beta.join("package.json"),
        r#"{"name":"p-beta","dsh":{"profile":{"bundles":[]}}}"#,
    )
    .unwrap();
    fs::write(
        prof_beta.join("cordis.patch.yml"),
        "plugins:\n  - id: shared-mcp\n    name: \"@deepseek-ai/dsh-mcp-client\"\n    config:\n      transport: sse\n      enabled: false\n",
    )
    .unwrap();

    let reader = RestrictedReader::new(root, Arc::new(AtomicBool::new(false))).unwrap();

    let mut ctx_alpha = AdapterContext::new("dsh-root", AdapterScope::Global);
    ctx_alpha.profile = "alpha".to_string();
    let out_alpha = scan_deepseek_harness(&reader, &ctx_alpha);

    let mcp_alpha = out_alpha
        .records
        .iter()
        .find(|r| r.kind == ExtensionKind::Mcp && r.native_key == "shared-mcp")
        .unwrap();
    assert_eq!(mcp_alpha.scope_detail.as_deref(), Some("profile:alpha"));
    assert_eq!(mcp_alpha.transport.as_deref(), Some("http"));
    assert_eq!(mcp_alpha.enabled, EnabledState::Yes);
    assert!(
        mcp_alpha
            .evidence
            .iter()
            .any(|e| e.origin == "dsh_layer_override" && e.reference.contains("profile:alpha")),
        "must record exact layer override evidence"
    );

    // Distinct profile `beta` resolves its own separate config for the same `shared-mcp` ID.
    let mut ctx_beta = AdapterContext::new("dsh-root", AdapterScope::Global);
    ctx_beta.profile = "beta".to_string();
    let out_beta = scan_deepseek_harness(&reader, &ctx_beta);
    let mcp_beta = out_beta
        .records
        .iter()
        .find(|r| r.kind == ExtensionKind::Mcp && r.native_key == "shared-mcp")
        .unwrap();
    assert_eq!(mcp_beta.scope_detail.as_deref(), Some("profile:beta"));
    assert_eq!(mcp_beta.transport.as_deref(), Some("sse"));
    assert_eq!(mcp_beta.enabled, EnabledState::No);

    // Corrupt patch + dynamic expression test in separate isolated temp dir.
    let bad_tmp = tempdir().unwrap();
    let bad_prof = bad_tmp.path().join("profiles/broken");
    fs::create_dir_all(&bad_prof).unwrap();
    fs::write(
        bad_prof.join("cordis.patch.yml"),
        "plugins:\n  - id: bad\n    config: ${{ env.SECRET }}\n    invalid: [unclosed\n",
    )
    .unwrap();
    let bad_reader =
        RestrictedReader::new(bad_tmp.path(), Arc::new(AtomicBool::new(false))).unwrap();
    let mut ctx_bad = AdapterContext::new("bad-root", AdapterScope::Global);
    ctx_bad.profile = "broken".to_string();
    let out_bad = scan_deepseek_harness(&bad_reader, &ctx_bad);

    assert!(
        out_bad
            .diagnostics
            .iter()
            .any(|d| d.code == "DYNAMIC_EXPRESSION_NOT_EVALUATED")
    );
    assert!(
        out_bad
            .diagnostics
            .iter()
            .any(|d| d.code == "FORMAT_UNKNOWN")
    );
    let bad_mcp_cov = out_bad
        .coverage
        .iter()
        .find(|c| c.kind == ExtensionKind::Mcp)
        .unwrap();
    assert_eq!(bad_mcp_cov.coverage, CoverageStatus::Failed);
    assert_eq!(
        bad_mcp_cov.found_count, None,
        "failed patch must never report Some(0)"
    );
}
