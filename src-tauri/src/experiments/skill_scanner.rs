//! Phase 0 Experiment 1: Read-only Skill discovery extracted from
//! `xingkongliang/skills-manager@8bce085df8c209923a1dd79dc5777d5ca8a1cf5d`
//! (`src-tauri/src/core/scanner.rs` and `src-tauri/src/core/project_scanner.rs`, MIT License,
//! Copyright (c) 2026 Tianliang Zhang).
//!
//! Deliberate decoupling from upstream:
//! - Removed `central_repo::skills_dir()` and symlink-to-central checks.
//! - Removed `tool_adapters`, `managed_paths`, `scan_projects_in_dir`, and `-disabled` probing.
//! - Removed cross-tool path deduplication so each `(tool, scope)` retains its own record.
//! - Added explicit `authorized_root` boundary enforcement via canonical path prefix check.
//! - Replaced `skill_metadata` / `content_hash` with minimal read-only frontmatter & SHA-256 helpers.

use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Directories always skipped during recursive traversal (matches upstream `RECURSIVE_SCAN_SKIP_DIRS`).
const SKIP_DIRS: &[&str] = &[".hub", ".git", "node_modules"];

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredSkill {
    pub tool: String,
    pub scope: String,
    pub name: String,
    pub dir_name: String,
    pub description: Option<String>,
    pub relative_path: String,
    pub locator: String,
    pub skill_md_sha256: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkillScanExperimentResult {
    pub authorized_root: String,
    pub relative_skills_dir: String,
    pub records: Vec<DiscoveredSkill>,
    pub skipped_out_of_bounds: usize,
}

#[derive(Debug, Default)]
struct ParsedFrontmatter {
    name: Option<String>,
    description: Option<String>,
}

/// Compute lowercase hex SHA-256 of a file using strictly read-only access.
pub fn sha256_file(path: &Path) -> Result<String, String> {
    let bytes = fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    hasher.update(&bytes);
    let digest = hasher.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

/// Check whether `dir` is a valid skill directory (contains a regular `SKILL.md` file).
pub fn is_valid_skill_dir(dir: &Path) -> bool {
    dir.join("SKILL.md").is_file()
}

/// Minimal read-only YAML frontmatter parser for `SKILL.md` (handles UTF-8 BOM and CRLF).
fn parse_skill_md_frontmatter(skill_md_path: &Path) -> ParsedFrontmatter {
    let Ok(raw) = fs::read_to_string(skill_md_path) else {
        return ParsedFrontmatter::default();
    };
    let text = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    let mut lines = text.lines();
    let Some(first) = lines.next() else {
        return ParsedFrontmatter::default();
    };
    if first.trim() != "---" {
        return ParsedFrontmatter::default();
    }

    let mut out = ParsedFrontmatter::default();
    for line in lines {
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "..." {
            break;
        }
        if let Some((key, val)) = trimmed.split_once(':') {
            let k = key.trim();
            let v = val.trim().trim_matches('"').trim_matches('\'').trim();
            if v.is_empty() {
                continue;
            }
            match k {
                "name" if out.name.is_none() => out.name = Some(v.to_string()),
                "description" if out.description.is_none() => out.description = Some(v.to_string()),
                _ => {}
            }
        }
    }
    out
}

fn should_skip_dir(skills_root: &Path, dir: &Path) -> bool {
    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if name.starts_with('.') || SKIP_DIRS.contains(&name) {
        return true;
    }
    // Upstream `project_scanner.rs` rule: skip nested container directories introducing another `skills/` subtree.
    dir != skills_root && dir.join("skills").is_dir()
}

/// Read-only discovery of `SKILL.md` directories strictly within `authorized_root`.
pub fn discover_skills_in_authorized_root(
    authorized_root: &Path,
    relative_skills_dir: &str,
    tool: &str,
    scope: &str,
    recursive: bool,
) -> Result<SkillScanExperimentResult, String> {
    let auth_canon = fs::canonicalize(authorized_root).map_err(|e| {
        format!(
            "authorized_root {} cannot be canonicalized: {e}",
            authorized_root.display()
        )
    })?;

    let skills_root = if relative_skills_dir.is_empty() {
        auth_canon.clone()
    } else {
        authorized_root.join(relative_skills_dir)
    };

    let mut records = Vec::new();
    let mut skipped_out_of_bounds = 0usize;

    if !skills_root.is_dir() {
        return Ok(SkillScanExperimentResult {
            authorized_root: auth_canon.to_string_lossy().to_string(),
            relative_skills_dir: relative_skills_dir.to_string(),
            records,
            skipped_out_of_bounds,
        });
    }

    let skills_root_canon = fs::canonicalize(&skills_root).map_err(|e| {
        format!(
            "skills_root {} cannot be canonicalized: {e}",
            skills_root.display()
        )
    })?;

    if !skills_root_canon.starts_with(&auth_canon) {
        return Err("ACCESS_DENIED: skills_root resolves outside authorized_root".to_string());
    }

    let mut visited = HashSet::new();
    visited.insert(skills_root_canon.clone());

    walk_skills_dir(
        &auth_canon,
        &skills_root_canon,
        &skills_root_canon,
        tool,
        scope,
        recursive,
        &mut visited,
        &mut records,
        &mut skipped_out_of_bounds,
    );

    records.sort_by(|a, b| a.locator.cmp(&b.locator));

    Ok(SkillScanExperimentResult {
        authorized_root: auth_canon.to_string_lossy().to_string(),
        relative_skills_dir: relative_skills_dir.to_string(),
        records,
        skipped_out_of_bounds,
    })
}

#[allow(clippy::too_many_arguments)]
fn walk_skills_dir(
    auth_canon: &Path,
    skills_root_canon: &Path,
    current: &Path,
    tool: &str,
    scope: &str,
    recursive: bool,
    visited: &mut HashSet<PathBuf>,
    records: &mut Vec<DiscoveredSkill>,
    skipped_out_of_bounds: &mut usize,
) {
    let Ok(entries) = fs::read_dir(current) else {
        return;
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }

        let Ok(canon) = fs::canonicalize(&path) else {
            continue;
        };

        // Strict authorized-root boundary check (replaces upstream `is_symlink_to_central`).
        if !canon.starts_with(auth_canon) {
            *skipped_out_of_bounds += 1;
            continue;
        }

        if is_valid_skill_dir(&canon) {
            let skill_md = canon.join("SKILL.md");
            let Ok(skill_md_canon) = fs::canonicalize(&skill_md) else {
                continue;
            };
            if !skill_md_canon.starts_with(auth_canon) {
                *skipped_out_of_bounds += 1;
                continue;
            }

            let dir_name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "unknown".to_string());
            let relative_path = canon
                .strip_prefix(skills_root_canon)
                .unwrap_or(&canon)
                .to_string_lossy()
                .replace('\\', "/");
            let locator = skill_md_canon
                .strip_prefix(auth_canon)
                .unwrap_or(&skill_md_canon)
                .to_string_lossy()
                .replace('\\', "/");

            let meta = parse_skill_md_frontmatter(&skill_md_canon);
            let name = meta
                .name
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| dir_name.clone());
            let Ok(hash) = sha256_file(&skill_md_canon) else {
                continue;
            };

            records.push(DiscoveredSkill {
                tool: tool.to_string(),
                scope: scope.to_string(),
                name,
                dir_name,
                description: meta.description,
                relative_path,
                locator,
                skill_md_sha256: hash,
            });
            // Leaf stop: do not descend into a valid skill dir (matches upstream).
            continue;
        }

        if !recursive || should_skip_dir(skills_root_canon, &canon) {
            continue;
        }

        if !visited.insert(canon.clone()) {
            continue;
        }

        walk_skills_dir(
            auth_canon,
            skills_root_canon,
            &canon,
            tool,
            scope,
            recursive,
            visited,
            records,
            skipped_out_of_bounds,
        );
    }
}
