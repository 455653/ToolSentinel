use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use tempfile::tempdir;
use toolsentinel_lib::authorize_command_for_window;
use toolsentinel_lib::experiments::skill_scanner::{
    discover_skills_in_authorized_root, sha256_file,
};

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("src-tauri has workspace parent")
        .to_path_buf()
}

#[test]
fn experiment1_discovers_single_skill_and_preserves_file_hash_and_mtime() {
    let fixture_root = workspace_root()
        .join("fixtures")
        .join("codex")
        .join("skills-positive");
    let skill_md = fixture_root
        .join(".agents")
        .join("skills")
        .join("ctf-forensics")
        .join("SKILL.md");

    let hash_before = sha256_file(&skill_md).expect("hash before scan");
    let mtime_before = fs::metadata(&skill_md)
        .expect("metadata before")
        .modified()
        .expect("mtime before");

    let result = discover_skills_in_authorized_root(
        &fixture_root,
        ".agents/skills",
        "codex",
        "project",
        true,
    )
    .expect("read-only skill scan should succeed");

    let hash_after = sha256_file(&skill_md).expect("hash after scan");
    let mtime_after = fs::metadata(&skill_md)
        .expect("metadata after")
        .modified()
        .expect("mtime after");

    assert_eq!(hash_before, hash_after, "SKILL.md SHA-256 must not change");
    assert_eq!(mtime_before, mtime_after, "SKILL.md mtime must not change");
    assert_eq!(result.skipped_out_of_bounds, 0);
    assert_eq!(
        result.records.len(),
        1,
        "must discover exactly one expected SKILL.md record"
    );

    let rec = &result.records[0];
    assert_eq!(rec.tool, "codex");
    assert_eq!(rec.scope, "project");
    assert_eq!(rec.name, "ctf-forensics");
    assert_eq!(rec.dir_name, "ctf-forensics");
    assert_eq!(rec.relative_path, "ctf-forensics");
    assert_eq!(rec.locator, ".agents/skills/ctf-forensics/SKILL.md");
    assert_eq!(rec.skill_md_sha256, hash_before);
    assert!(
        rec.description
            .as_deref()
            .unwrap_or_default()
            .contains("时间线"),
        "description should be extracted from frontmatter"
    );
}

#[test]
fn experiment1_decoupling_keeps_per_tool_records_and_skips_nested_and_internal_dirs() {
    let tmp = tempdir().expect("create tempdir");
    let root = tmp.path();

    let valid_skill = root.join(".agents/skills/ctf-forensics");
    fs::create_dir_all(&valid_skill).unwrap();
    fs::write(
        valid_skill.join("SKILL.md"),
        "\u{feff}---\r\nname: ctf-forensics\r\ndescription: Timeline helper\r\n---\r\n# Body\r\n",
    )
    .unwrap();

    // Nested skill inside a valid skill must NOT be reported separately (upstream leaf-stop behavior).
    let nested_inside_skill = valid_skill.join("nested-subskill");
    fs::create_dir_all(&nested_inside_skill).unwrap();
    fs::write(
        nested_inside_skill.join("SKILL.md"),
        "---\nname: nested\n---\n",
    )
    .unwrap();

    // Internal directories must be skipped.
    let git_bogus = root.join(".agents/skills/.git/bogus");
    fs::create_dir_all(&git_bogus).unwrap();
    fs::write(git_bogus.join("SKILL.md"), "---\nname: bogus\n---\n").unwrap();

    let nm_bogus = root.join(".agents/skills/node_modules/pkg");
    fs::create_dir_all(&nm_bogus).unwrap();
    fs::write(nm_bogus.join("SKILL.md"), "---\nname: pkg\n---\n").unwrap();

    let codex =
        discover_skills_in_authorized_root(root, ".agents/skills", "codex", "project", true)
            .expect("codex scan");
    let dsh = discover_skills_in_authorized_root(
        root,
        ".agents/skills",
        "deepseek_harness",
        "project",
        true,
    )
    .expect("dsh scan");

    assert_eq!(codex.records.len(), 1);
    assert_eq!(dsh.records.len(), 1);
    assert_eq!(codex.records[0].tool, "codex");
    assert_eq!(dsh.records[0].tool, "deepseek_harness");
    assert_eq!(
        codex.records[0].skill_md_sha256,
        dsh.records[0].skill_md_sha256
    );
}

#[test]
fn window_permission_structure_allows_panel_and_rejects_other_windows() {
    // 1. Verify Rust-side defense-in-depth authorization guard.
    assert!(authorize_command_for_window("panel_only_probe", "panel").is_ok());
    for denied in ["pet", "detail", "settings", "unknown"] {
        let err = authorize_command_for_window("panel_only_probe", denied)
            .expect_err("non-panel window must be denied");
        assert_eq!(err.code, "ACCESS_DENIED");
    }

    // 2. Verify Tauri capability JSON files match the four-window least-privilege policy.
    let cap_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("capabilities");
    for (file, expected_window, should_allow_probe) in [
        ("pet.json", "pet", false),
        ("panel.json", "panel", true),
        ("detail.json", "detail", false),
        ("settings.json", "settings", false),
    ] {
        let raw = fs::read_to_string(cap_dir.join(file))
            .unwrap_or_else(|e| panic!("missing capability file {file}: {e}"));
        let parsed: Value = serde_json::from_str(&raw).expect("valid capability JSON");
        let windows = parsed["windows"]
            .as_array()
            .expect("windows array")
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>();
        assert_eq!(windows, vec![expected_window]);

        let perms = parsed["permissions"]
            .as_array()
            .expect("permissions array")
            .iter()
            .filter_map(|v| v.as_str())
            .collect::<Vec<_>>();
        let has_probe = perms.contains(&"allow-panel-only-probe");
        assert_eq!(
            has_probe, should_allow_probe,
            "capability {file} mismatch for allow-panel-only-probe"
        );
    }
}
