//! T07: Claude Code five-type read-only adapter (Skills, MCP, Plugins, Agents, Commands).
//!
//! Strictly reads via `RestrictedReader`, never launches Claude Code, never leaks secrets,
//! filters unapproved project keys out of `.claude.json`, distinguishes plugin installation vs
//! enablement vs external `installPath` references, and enforces `user-invocable: false`.

use crate::adapters::{
    AdapterAction, AdapterContext, AdapterDiagnostic, AdapterEvidence, AdapterOutput,
    AdapterRecord, AdapterScope, CoverageCell, CoverageStatus,
};
use crate::model::{ActionKind, EnabledState, ExtensionKind, Presence, ToolId};
use crate::roots::{FileReadClass, RestrictedReader, is_key_within_root, path_to_canonical_key};
use serde_json::Value as JsonValue;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const CLAUDE_CODE_ADAPTER_VERSION: &str = "claude-code-adapter-1c-v1";

/// Scan all five Claude Code extension types strictly inside `reader`'s authorized root.
pub fn scan_claude_code(reader: &RestrictedReader, ctx: &AdapterContext) -> AdapterOutput {
    let mut records = Vec::new();
    let mut coverage = Vec::new();
    let mut diagnostics = Vec::new();

    let host_version = ctx
        .host_version_hint
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "unknown".to_string());

    // 1. Skills
    let skills_cov = scan_skills(reader, ctx, &host_version, &mut records, &mut diagnostics);
    coverage.push(skills_cov);

    // 2. MCP (user global `.claude.json`, approved project private key, and project shared `.mcp.json`)
    let mcp_cov = scan_mcp(reader, ctx, &mut records, &mut diagnostics);
    coverage.push(mcp_cov);

    // 3. Plugins (installed_plugins.json + settings enabledPlugins + authorized bundle / external ref / orphan cache)
    let plugins_cov = scan_plugins(reader, ctx, &host_version, &mut records, &mut diagnostics);
    coverage.push(plugins_cov);

    // 4. Agents
    let agents_cov = scan_agents(reader, ctx, &mut records, &mut diagnostics);
    coverage.push(agents_cov);

    // 5. Commands (supports nested subdirectories; preserves relationship with Skills without double-counting)
    let commands_cov = scan_commands(reader, ctx, &host_version, &mut records, &mut diagnostics);
    coverage.push(commands_cov);

    // Annotate same-name Skill/Command coexistence without duplicating physical files.
    annotate_skill_command_overlap(&mut records);

    records.sort_by(|a, b| {
        (a.kind.as_str(), &a.locator, &a.native_key).cmp(&(
            b.kind.as_str(),
            &b.locator,
            &b.native_key,
        ))
    });

    AdapterOutput {
        tool: ToolId::ClaudeCode,
        adapter_version: CLAUDE_CODE_ADAPTER_VERSION.to_string(),
        host_version,
        records,
        coverage,
        diagnostics,
    }
}

fn claude_dir_rel(ctx: &AdapterContext) -> &str {
    ctx.claude_config_dir_rel.as_deref().unwrap_or(".claude")
}

fn claude_json_rel(ctx: &AdapterContext) -> &str {
    ctx.claude_json_rel.as_deref().unwrap_or(".claude.json")
}

fn host_version_confirms_claude_slash(host_version: &str) -> bool {
    host_version.to_ascii_lowercase().contains("claude-code")
}

fn is_safe_slash_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 160
        && key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ':' | '.'))
}

#[derive(Default)]
struct ClaudeFrontmatter {
    name: Option<String>,
    description: Option<String>,
    user_invocable: Option<bool>,
}

fn parse_frontmatter(text: &str) -> ClaudeFrontmatter {
    let mut lines = text.lines();
    let Some(first) = lines.next() else {
        return ClaudeFrontmatter::default();
    };
    if first.trim() != "---" {
        return ClaudeFrontmatter::default();
    }
    let mut out = ClaudeFrontmatter::default();
    for line in lines {
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "..." {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim();
            let val = v.trim().trim_matches('"').trim_matches('\'').trim();
            if val.is_empty() {
                continue;
            }
            match key {
                "name" if out.name.is_none() => out.name = Some(val.to_string()),
                "description" if out.description.is_none() => {
                    out.description = Some(val.to_string())
                }
                "user-invocable" | "user_invocable" if out.user_invocable.is_none() => {
                    if val.eq_ignore_ascii_case("false") {
                        out.user_invocable = Some(false);
                    } else if val.eq_ignore_ascii_case("true") {
                        out.user_invocable = Some(true);
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn first_body_line(text: &str) -> String {
    let body = if text.trim_start().starts_with("---") {
        let mut iter = text.lines();
        let _ = iter.next();
        let mut lines = Vec::new();
        let mut closed = false;
        for l in iter {
            if !closed {
                if l.trim() == "---" || l.trim() == "..." {
                    closed = true;
                }
            } else {
                lines.push(l);
            }
        }
        lines.join("\n")
    } else {
        text.to_string()
    };
    for line in body.lines() {
        let t = line.trim().trim_start_matches('#').trim();
        if !t.is_empty() {
            return t.chars().take(160).collect();
        }
    }
    String::new()
}

fn build_claude_skill_record(
    reader: &RestrictedReader,
    skill_md_rel: &Path,
    scope: AdapterScope,
    host_version: &str,
    plugin_namespace: Option<&str>,
    parent_enabled: EnabledState,
) -> Result<AdapterRecord, String> {
    let (text, out) = reader
        .read_file_text(skill_md_rel, FileReadClass::PlainDocument)
        .map_err(|e| format!("{}: {}", e.code, e.message))?;

    let fm = parse_frontmatter(&text);
    let dir_name = skill_md_rel
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    let base_name = fm
        .name
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| dir_name.clone());
    let native_key = match plugin_namespace {
        Some(ns) => format!("{ns}:{base_name}"),
        None => base_name.clone(),
    };
    let summary = fm
        .description
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| first_body_line(&text));

    let user_invocable = fm.user_invocable.unwrap_or(true);
    let mut evidence = vec![AdapterEvidence {
        origin: "claude_skill_md".to_string(),
        reference: out.relative_locator.clone(),
    }];
    if let Some(ns) = plugin_namespace {
        evidence.push(AdapterEvidence {
            origin: "parent_plugin".to_string(),
            reference: ns.to_string(),
        });
    }
    if !user_invocable {
        evidence.push(AdapterEvidence {
            origin: "frontmatter_restriction".to_string(),
            reference: "user-invocable: false（仅模型自动选用，禁止直接斜杠调用）".to_string(),
        });
    }

    let mut actions = Vec::new();
    let allow_direct_slash = user_invocable
        && parent_enabled != EnabledState::No
        && is_safe_slash_key(&native_key)
        && host_version_confirms_claude_slash(host_version);

    if allow_direct_slash {
        evidence.push(AdapterEvidence {
            origin: "host_invocation_rule".to_string(),
            reference: format!("claude_code_skill_v1:{host_version}"),
        });
        actions.push(AdapterAction {
            kind: ActionKind::HostInput,
            surface: "claude_code_session".to_string(),
            text: format!("/{native_key}"),
            basis: format!("Claude Code ({host_version}) 可由用户直接调用的 Skill"),
            rule_ref: "claude_code_skill_v1".to_string(),
            copyable: true,
        });
    } else if !user_invocable {
        actions.push(AdapterAction {
            kind: ActionKind::Prompt,
            surface: "claude_code_session".to_string(),
            text: format!("请在合适步骤中参考本地技能 {native_key} 处理当前任务。"),
            basis: "user-invocable: false，仅提供自然语言提示词示例，隐藏直接斜杠命令".to_string(),
            rule_ref: "claude_code_model_only_prompt_v1".to_string(),
            copyable: true,
        });
    }

    Ok(AdapterRecord {
        tool: ToolId::ClaudeCode,
        scope,
        scope_detail: Some(scope.as_str().to_string()),
        kind: ExtensionKind::Skill,
        native_key,
        locator: out.relative_locator,
        name: base_name,
        summary,
        version: None,
        presence: Presence::Files,
        enabled: parent_enabled,
        transport: None,
        legacy_deprecated: false,
        compatibility_entry: false,
        effective_pending_verification: !host_version_confirms_claude_slash(host_version),
        external_reference: None,
        extra_grant_root_ids: Vec::new(),
        evidence,
        actions,
        contains: Vec::new(),
    })
}

fn scan_skills(
    reader: &RestrictedReader,
    ctx: &AdapterContext,
    host_version: &str,
    records: &mut Vec<AdapterRecord>,
    diagnostics: &mut Vec<AdapterDiagnostic>,
) -> CoverageCell {
    let skills_rel = PathBuf::from(claude_dir_rel(ctx)).join("skills");
    let abs = reader.root().canonical_path.join(&skills_rel);
    if !abs.exists() {
        return CoverageCell {
            kind: ExtensionKind::Skill,
            scope: ctx.scope,
            coverage: CoverageStatus::NoStaticEntry,
            found_count: None,
            diagnostic_code: None,
            note: Some("未发现 .claude/skills 目录。".to_string()),
        };
    }

    let walk = match reader.walk_files(Some(&skills_rel)) {
        Ok(w) => w,
        Err(e) => {
            diagnostics.push(AdapterDiagnostic {
                kind: ExtensionKind::Skill,
                scope: ctx.scope,
                locator: skills_rel.to_string_lossy().replace('\\', "/"),
                code: e.code.to_string(),
                message: e.message,
                retryable: e.retryable,
            });
            return CoverageCell {
                kind: ExtensionKind::Skill,
                scope: ctx.scope,
                coverage: CoverageStatus::Failed,
                found_count: None,
                diagnostic_code: Some(e.code.to_string()),
                note: None,
            };
        }
    };

    let mut found = 0usize;
    let mut any_error = walk.skipped_out_of_bounds > 0;
    for file in walk.visited_files {
        if !file
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("SKILL.md"))
        {
            continue;
        }
        let rel = file
            .strip_prefix(reader.root().display_path.as_str())
            .unwrap_or(&file);
        match build_claude_skill_record(
            reader,
            rel,
            ctx.scope,
            host_version,
            None,
            EnabledState::Unknown,
        ) {
            Ok(rec) => {
                records.push(rec);
                found += 1;
            }
            Err(msg) => {
                any_error = true;
                diagnostics.push(AdapterDiagnostic {
                    kind: ExtensionKind::Skill,
                    scope: ctx.scope,
                    locator: rel.to_string_lossy().replace('\\', "/"),
                    code: "READ_FAILED".to_string(),
                    message: msg,
                    retryable: true,
                });
            }
        }
    }

    if any_error {
        CoverageCell {
            kind: ExtensionKind::Skill,
            scope: ctx.scope,
            coverage: if found > 0 {
                CoverageStatus::PartiallyVisible
            } else {
                CoverageStatus::Failed
            },
            found_count: None,
            diagnostic_code: Some("SKILL_SCAN_INCOMPLETE".to_string()),
            note: None,
        }
    } else {
        CoverageCell {
            kind: ExtensionKind::Skill,
            scope: ctx.scope,
            coverage: CoverageStatus::Scanned,
            found_count: Some(found),
            diagnostic_code: None,
            note: None,
        }
    }
}

fn infer_json_mcp_transport(obj: &serde_json::Map<String, JsonValue>) -> String {
    if let Some(explicit) = obj.get("type").and_then(|v| v.as_str()) {
        return explicit.to_ascii_lowercase();
    }
    if obj.contains_key("url") {
        "http".to_string()
    } else if obj.contains_key("command") {
        "stdio".to_string()
    } else {
        "unknown".to_string()
    }
}

fn infer_json_mcp_enabled(obj: &serde_json::Map<String, JsonValue>) -> EnabledState {
    if let Some(disabled) = obj.get("disabled").and_then(|v| v.as_bool()) {
        return if disabled {
            EnabledState::No
        } else {
            EnabledState::Yes
        };
    }
    match obj.get("enabled").and_then(|v| v.as_bool()) {
        Some(true) => EnabledState::Yes,
        Some(false) => EnabledState::No,
        None => EnabledState::Unknown,
    }
}

fn project_mcp_servers_map(
    servers: &serde_json::Map<String, JsonValue>,
    scope: AdapterScope,
    scope_detail: &str,
    locator_prefix: &str,
    extra_grant_root_ids: &[String],
    records: &mut Vec<AdapterRecord>,
) -> usize {
    let mut count = 0usize;
    for (id, val) in servers {
        let Some(obj) = val.as_object() else {
            continue;
        };
        // Strictly project safe metadata only: NEVER command, args, env, headers, or url secrets.
        let transport = infer_json_mcp_transport(obj);
        let enabled = infer_json_mcp_enabled(obj);
        let locator = format!("{locator_prefix}.{id}");
        records.push(AdapterRecord {
            tool: ToolId::ClaudeCode,
            scope,
            scope_detail: Some(scope_detail.to_string()),
            kind: ExtensionKind::Mcp,
            native_key: id.clone(),
            locator: locator.clone(),
            name: id.clone(),
            summary: format!("Claude Code MCP 服务器（范围：{scope_detail}，传输：{transport}）。"),
            version: None,
            presence: Presence::Declared,
            enabled,
            transport: Some(transport),
            legacy_deprecated: false,
            compatibility_entry: false,
            effective_pending_verification: enabled == EnabledState::Unknown,
            external_reference: None,
            extra_grant_root_ids: extra_grant_root_ids.to_vec(),
            evidence: vec![AdapterEvidence {
                origin: "claude_mcp_json".to_string(),
                reference: locator,
            }],
            actions: Vec::new(),
            contains: Vec::new(),
        });
        count += 1;
    }
    count
}

fn scan_mcp(
    reader: &RestrictedReader,
    ctx: &AdapterContext,
    records: &mut Vec<AdapterRecord>,
    diagnostics: &mut Vec<AdapterDiagnostic>,
) -> CoverageCell {
    let mut any_entry_present = false;
    let mut any_error = false;
    let mut found = 0usize;

    // A. User `.claude.json` (global `mcpServers` and/or approved project private `projects[key].mcpServers`)
    let claude_json = PathBuf::from(claude_json_rel(ctx));
    if reader.root().canonical_path.join(&claude_json).exists() {
        any_entry_present = true;
        match reader.read_file_text(&claude_json, FileReadClass::StructuredConfig) {
            Ok((text, out)) => match serde_json::from_str::<JsonValue>(&text) {
                Ok(json) => {
                    if ctx.scope == AdapterScope::Global
                        && let Some(map) = json.get("mcpServers").and_then(|v| v.as_object())
                    {
                        found += project_mcp_servers_map(
                            map,
                            AdapterScope::Global,
                            "global",
                            &format!("{}#mcpServers", out.relative_locator),
                            &[],
                            records,
                        );
                    }

                    // Project-private projection: ONLY read the single approved project key!
                    // Other project keys in `.claude.json` are NEVER projected or leaked.
                    if let Some(approved_key) = ctx.approved_project_key.as_deref()
                        && let Some(projects) = json.get("projects").and_then(|v| v.as_object())
                        && let Some(proj_obj) =
                            projects.get(approved_key).and_then(|v| v.as_object())
                        && let Some(priv_map) =
                            proj_obj.get("mcpServers").and_then(|v| v.as_object())
                    {
                        let mut extra_grants = Vec::new();
                        if let Some(gid) = ctx.global_grant_root_id.as_deref() {
                            extra_grants.push(gid.to_string());
                        }
                        found += project_mcp_servers_map(
                            priv_map,
                            AdapterScope::Project,
                            "project_private",
                            &format!(
                                "{}#projects[{approved_key}].mcpServers",
                                out.relative_locator
                            ),
                            &extra_grants,
                            records,
                        );
                    }
                }
                Err(_) => {
                    any_error = true;
                    diagnostics.push(AdapterDiagnostic {
                        kind: ExtensionKind::Mcp,
                        scope: ctx.scope,
                        locator: out.relative_locator,
                        code: "FORMAT_UNKNOWN".to_string(),
                        message: ".claude.json is not valid JSON (body redacted).".to_string(),
                        retryable: false,
                    });
                }
            },
            Err(e) => {
                any_error = true;
                diagnostics.push(AdapterDiagnostic {
                    kind: ExtensionKind::Mcp,
                    scope: ctx.scope,
                    locator: claude_json.to_string_lossy().replace('\\', "/"),
                    code: e.code.to_string(),
                    message: e.message,
                    retryable: e.retryable,
                });
            }
        }
    }

    // B. Project-shared `.mcp.json`
    if ctx.scope == AdapterScope::Project {
        let shared_mcp = PathBuf::from(".mcp.json");
        if reader.root().canonical_path.join(&shared_mcp).exists() {
            any_entry_present = true;
            match reader.read_file_text(&shared_mcp, FileReadClass::StructuredConfig) {
                Ok((text, out)) => match serde_json::from_str::<JsonValue>(&text) {
                    Ok(json) => {
                        if let Some(map) = json.get("mcpServers").and_then(|v| v.as_object()) {
                            found += project_mcp_servers_map(
                                map,
                                AdapterScope::Project,
                                "project_shared",
                                &format!("{}#mcpServers", out.relative_locator),
                                &[],
                                records,
                            );
                        }
                    }
                    Err(_) => {
                        any_error = true;
                        diagnostics.push(AdapterDiagnostic {
                            kind: ExtensionKind::Mcp,
                            scope: ctx.scope,
                            locator: out.relative_locator,
                            code: "FORMAT_UNKNOWN".to_string(),
                            message: ".mcp.json is not valid JSON (body redacted).".to_string(),
                            retryable: false,
                        });
                    }
                },
                Err(e) => {
                    any_error = true;
                    diagnostics.push(AdapterDiagnostic {
                        kind: ExtensionKind::Mcp,
                        scope: ctx.scope,
                        locator: ".mcp.json".to_string(),
                        code: e.code.to_string(),
                        message: e.message,
                        retryable: e.retryable,
                    });
                }
            }
        }
    }

    if any_error {
        CoverageCell {
            kind: ExtensionKind::Mcp,
            scope: ctx.scope,
            coverage: if found > 0 {
                CoverageStatus::PartiallyVisible
            } else {
                CoverageStatus::Failed
            },
            found_count: None,
            diagnostic_code: Some("FORMAT_UNKNOWN".to_string()),
            note: Some("Claude MCP 配置读取或解析失败，不可填 0。".to_string()),
        }
    } else if !any_entry_present {
        CoverageCell {
            kind: ExtensionKind::Mcp,
            scope: ctx.scope,
            coverage: CoverageStatus::NoStaticEntry,
            found_count: None,
            diagnostic_code: None,
            note: Some("未发现 .claude.json 或 .mcp.json。".to_string()),
        }
    } else {
        CoverageCell {
            kind: ExtensionKind::Mcp,
            scope: ctx.scope,
            coverage: CoverageStatus::Scanned,
            found_count: Some(found),
            diagnostic_code: None,
            note: None,
        }
    }
}

fn read_enabled_plugins_map(
    reader: &RestrictedReader,
    rel_path: &Path,
    target: &mut BTreeMap<String, (EnabledState, String)>,
) -> bool {
    if !reader.root().canonical_path.join(rel_path).exists() {
        return false;
    }
    if let Ok((text, out)) = reader.read_file_text(rel_path, FileReadClass::StructuredConfig)
        && let Ok(json) = serde_json::from_str::<JsonValue>(&text)
        && let Some(map) = json.get("enabledPlugins").and_then(|v| v.as_object())
    {
        for (k, v) in map {
            if let Some(b) = v.as_bool() {
                target.insert(
                    k.clone(),
                    (
                        if b {
                            EnabledState::Yes
                        } else {
                            EnabledState::No
                        },
                        format!("{}#enabledPlugins.{k}", out.relative_locator),
                    ),
                );
            }
        }
        return true;
    }
    true
}

fn scan_plugins(
    reader: &RestrictedReader,
    ctx: &AdapterContext,
    host_version: &str,
    records: &mut Vec<AdapterRecord>,
    diagnostics: &mut Vec<AdapterDiagnostic>,
) -> CoverageCell {
    let claude_dir = PathBuf::from(claude_dir_rel(ctx));
    let mut any_entry_present = false;
    let mut any_error = false;
    let mut found = 0usize;

    // 1. Collect `enabledPlugins` layers: settings.json overridden by settings.local.json.
    let mut enabled_map: BTreeMap<String, (EnabledState, String)> = BTreeMap::new();
    any_entry_present |=
        read_enabled_plugins_map(reader, &claude_dir.join("settings.json"), &mut enabled_map);
    any_entry_present |= read_enabled_plugins_map(
        reader,
        &claude_dir.join("settings.local.json"),
        &mut enabled_map,
    );

    // 2. Read `installed_plugins.json`
    let installed_rel = claude_dir.join("plugins").join("installed_plugins.json");
    let mut seen_plugins: BTreeSet<String> = BTreeSet::new();
    let mut referenced_cache_dirs: BTreeSet<String> = BTreeSet::new();

    if reader.root().canonical_path.join(&installed_rel).exists() {
        any_entry_present = true;
        match reader.read_file_text(&installed_rel, FileReadClass::StructuredConfig) {
            Ok((text, out)) => match serde_json::from_str::<JsonValue>(&text) {
                Ok(json) => {
                    if let Some(plugins_obj) = json.get("plugins").and_then(|v| v.as_object()) {
                        for (plugin_key, installs_val) in plugins_obj {
                            let Some(installs) = installs_val.as_array() else {
                                continue;
                            };
                            seen_plugins.insert(plugin_key.clone());
                            let (enabled_state, en_ref) = enabled_map
                                .get(plugin_key)
                                .cloned()
                                .unwrap_or((EnabledState::Unknown, String::new()));

                            for install in installs {
                                let install_path_raw = install
                                    .get("installPath")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("");
                                let version = install
                                    .get("version")
                                    .and_then(|v| v.as_str())
                                    .map(|s| s.to_string());
                                let install_scope = install
                                    .get("scope")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("user");

                                let candidate_abs = if Path::new(install_path_raw).is_absolute() {
                                    PathBuf::from(install_path_raw)
                                } else {
                                    reader.root().canonical_path.join(install_path_raw)
                                };

                                let short_ns = plugin_key.split('@').next().unwrap_or(plugin_key);

                                let mut evidence = vec![AdapterEvidence {
                                    origin: "claude_installed_plugins_json".to_string(),
                                    reference: format!(
                                        "{}#plugins.{plugin_key}",
                                        out.relative_locator
                                    ),
                                }];
                                if !en_ref.is_empty() {
                                    evidence.push(AdapterEvidence {
                                        origin: "claude_enabled_plugins".to_string(),
                                        reference: en_ref.clone(),
                                    });
                                }

                                if !candidate_abs.exists() {
                                    diagnostics.push(AdapterDiagnostic {
                                        kind: ExtensionKind::Plugin,
                                        scope: ctx.scope,
                                        locator: format!(
                                            "{}#plugins.{plugin_key}",
                                            out.relative_locator
                                        ),
                                        code: "INSTALL_PATH_MISSING".to_string(),
                                        message:
                                            "Plugin install record exists but directory is missing."
                                                .to_string(),
                                        retryable: false,
                                    });
                                    records.push(AdapterRecord {
                                        tool: ToolId::ClaudeCode,
                                        scope: ctx.scope,
                                        scope_detail: Some(install_scope.to_string()),
                                        kind: ExtensionKind::Plugin,
                                        native_key: plugin_key.clone(),
                                        locator: format!(
                                            "{}#plugins.{plugin_key}",
                                            out.relative_locator
                                        ),
                                        name: short_ns.to_string(),
                                        summary: "存在安装记录，但本地安装目录缺失。".to_string(),
                                        version,
                                        presence: Presence::Declared,
                                        enabled: enabled_state,
                                        transport: None,
                                        legacy_deprecated: false,
                                        compatibility_entry: false,
                                        effective_pending_verification: true,
                                        external_reference: None,
                                        extra_grant_root_ids: Vec::new(),
                                        evidence,
                                        actions: Vec::new(),
                                        contains: Vec::new(),
                                    });
                                    found += 1;
                                    continue;
                                }

                                let Ok(canon) = fs::canonicalize(&candidate_abs) else {
                                    continue;
                                };
                                let canon_key = path_to_canonical_key(&canon);
                                if !is_key_within_root(&canon_key, &reader.root().canonical_key) {
                                    // External directory: DO NOT read; display reference only!
                                    diagnostics.push(AdapterDiagnostic {
                                        kind: ExtensionKind::Plugin,
                                        scope: ctx.scope,
                                        locator: format!(
                                            "{}#plugins.{plugin_key}",
                                            out.relative_locator
                                        ),
                                        code: "EXTERNAL_INSTALL_PATH_NOT_AUTHORIZED".to_string(),
                                        message: "Plugin installPath points outside authorized root; shown as external reference only."
                                            .to_string(),
                                        retryable: false,
                                    });
                                    records.push(AdapterRecord {
                                        tool: ToolId::ClaudeCode,
                                        scope: ctx.scope,
                                        scope_detail: Some(install_scope.to_string()),
                                        kind: ExtensionKind::Plugin,
                                        native_key: plugin_key.clone(),
                                        locator: format!(
                                            "{}#plugins.{plugin_key}",
                                            out.relative_locator
                                        ),
                                        name: short_ns.to_string(),
                                        summary: "插件安装路径位于当前授权范围外，仅显示外部引用，需通过原生选择器另行授权。"
                                            .to_string(),
                                        version,
                                        presence: Presence::Installed,
                                        enabled: enabled_state,
                                        transport: None,
                                        legacy_deprecated: false,
                                        compatibility_entry: false,
                                        effective_pending_verification: true,
                                        external_reference: Some(install_path_raw.to_string()),
                                        extra_grant_root_ids: Vec::new(),
                                        evidence,
                                        actions: Vec::new(),
                                        contains: Vec::new(),
                                    });
                                    found += 1;
                                    continue;
                                }

                                // Authorized in-bounds plugin bundle!
                                referenced_cache_dirs.insert(canon_key.clone());
                                let rel_bundle = canon_key
                                    .strip_prefix(&reader.root().canonical_key)
                                    .unwrap_or("")
                                    .trim_start_matches('/')
                                    .to_string();
                                let rel_bundle_path = PathBuf::from(&rel_bundle);

                                // Optional `.claude-plugin/plugin.json`
                                let manifest_rel =
                                    rel_bundle_path.join(".claude-plugin").join("plugin.json");
                                let mut desc = "已安装的 Claude Code 插件包。".to_string();
                                let mut display_name = short_ns.to_string();
                                if reader.root().canonical_path.join(&manifest_rel).is_file()
                                    && let Ok((m_text, m_out)) = reader.read_file_text(
                                        &manifest_rel,
                                        FileReadClass::StructuredConfig,
                                    )
                                    && let Ok(m_json) = serde_json::from_str::<JsonValue>(&m_text)
                                {
                                    if let Some(n) = m_json.get("name").and_then(|v| v.as_str()) {
                                        display_name = n.to_string();
                                    }
                                    if let Some(d) =
                                        m_json.get("description").and_then(|v| v.as_str())
                                    {
                                        desc = d.to_string();
                                    }
                                    evidence.push(AdapterEvidence {
                                        origin: "claude_plugin_manifest".to_string(),
                                        reference: m_out.relative_locator,
                                    });
                                }

                                // Discover standard-layout child Skills & Commands inside authorized bundle.
                                let mut contains = Vec::new();
                                let p_skills = rel_bundle_path.join("skills");
                                if reader.root().canonical_path.join(&p_skills).is_dir()
                                    && let Ok(walk) = reader.walk_files(Some(&p_skills))
                                {
                                    for f in walk.visited_files {
                                        if f.file_name()
                                            .and_then(|n| n.to_str())
                                            .is_some_and(|n| n.eq_ignore_ascii_case("SKILL.md"))
                                        {
                                            let rel_s = f
                                                .strip_prefix(reader.root().display_path.as_str())
                                                .unwrap_or(&f);
                                            if let Ok(child) = build_claude_skill_record(
                                                reader,
                                                rel_s,
                                                ctx.scope,
                                                host_version,
                                                Some(&display_name),
                                                enabled_state,
                                            ) {
                                                contains
                                                    .push(format!("skill:{}", child.native_key));
                                                records.push(child);
                                            }
                                        }
                                    }
                                }

                                let p_cmds = rel_bundle_path.join("commands");
                                if reader.root().canonical_path.join(&p_cmds).is_dir()
                                    && let Ok(walk) = reader.walk_files(Some(&p_cmds))
                                {
                                    for f in walk.visited_files {
                                        if f.extension()
                                            .and_then(|e| e.to_str())
                                            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
                                        {
                                            let rel_c = f
                                                .strip_prefix(reader.root().display_path.as_str())
                                                .unwrap_or(&f);
                                            if let Ok(child) = build_claude_command_record(
                                                reader,
                                                &p_cmds,
                                                rel_c,
                                                ctx.scope,
                                                host_version,
                                                Some(&display_name),
                                                enabled_state,
                                            ) {
                                                contains
                                                    .push(format!("command:{}", child.native_key));
                                                records.push(child);
                                            }
                                        }
                                    }
                                }

                                records.push(AdapterRecord {
                                    tool: ToolId::ClaudeCode,
                                    scope: ctx.scope,
                                    scope_detail: Some(install_scope.to_string()),
                                    kind: ExtensionKind::Plugin,
                                    native_key: plugin_key.clone(),
                                    locator: rel_bundle,
                                    name: display_name,
                                    summary: desc,
                                    version,
                                    presence: Presence::Installed,
                                    enabled: enabled_state,
                                    transport: None,
                                    legacy_deprecated: false,
                                    compatibility_entry: false,
                                    effective_pending_verification: enabled_state
                                        != EnabledState::Yes,
                                    external_reference: None,
                                    extra_grant_root_ids: Vec::new(),
                                    evidence,
                                    actions: Vec::new(),
                                    contains,
                                });
                                found += 1;
                            }
                        }
                    }
                }
                Err(_) => {
                    any_error = true;
                    diagnostics.push(AdapterDiagnostic {
                        kind: ExtensionKind::Plugin,
                        scope: ctx.scope,
                        locator: out.relative_locator,
                        code: "FORMAT_UNKNOWN".to_string(),
                        message: "installed_plugins.json is not valid JSON.".to_string(),
                        retryable: false,
                    });
                }
            },
            Err(e) => {
                any_error = true;
                diagnostics.push(AdapterDiagnostic {
                    kind: ExtensionKind::Plugin,
                    scope: ctx.scope,
                    locator: installed_rel.to_string_lossy().replace('\\', "/"),
                    code: e.code.to_string(),
                    message: e.message,
                    retryable: e.retryable,
                });
            }
        }
    }

    // 3. Enabled/disabled switch-only declarations without an install record.
    for (plugin_key, (en_state, en_ref)) in enabled_map {
        if !seen_plugins.contains(&plugin_key) {
            diagnostics.push(AdapterDiagnostic {
                kind: ExtensionKind::Plugin,
                scope: ctx.scope,
                locator: en_ref.clone(),
                code: "INSTALL_RECORD_MISSING".to_string(),
                message:
                    "Plugin appears in enabledPlugins without an installed_plugins.json entry."
                        .to_string(),
                retryable: false,
            });
            records.push(AdapterRecord {
                tool: ToolId::ClaudeCode,
                scope: ctx.scope,
                scope_detail: Some(ctx.scope.as_str().to_string()),
                kind: ExtensionKind::Plugin,
                native_key: plugin_key.clone(),
                locator: en_ref.clone(),
                name: plugin_key
                    .split('@')
                    .next()
                    .unwrap_or(&plugin_key)
                    .to_string(),
                summary: if en_state == EnabledState::Yes {
                    "声明启用，但本地安装记录待确认。".to_string()
                } else {
                    "已声明停用，且未找到本地安装记录。".to_string()
                },
                version: None,
                presence: Presence::Declared,
                enabled: en_state,
                transport: None,
                legacy_deprecated: false,
                compatibility_entry: false,
                effective_pending_verification: true,
                external_reference: None,
                extra_grant_root_ids: Vec::new(),
                evidence: vec![AdapterEvidence {
                    origin: "claude_enabled_plugins".to_string(),
                    reference: en_ref,
                }],
                actions: Vec::new(),
                contains: Vec::new(),
            });
            found += 1;
        }
    }

    // 4. Detect orphan cache directories under `.claude/plugins/cache/` not referenced by installed_plugins.json.
    let cache_rel = claude_dir.join("plugins").join("cache");
    let cache_abs = reader.root().canonical_path.join(&cache_rel);
    if cache_abs.is_dir() {
        any_entry_present = true;
        if let Ok(entries) = fs::read_dir(&cache_abs) {
            for entry in entries.flatten() {
                let p = entry.path();
                if !p.is_dir() {
                    continue;
                }
                if let Ok(canon) = fs::canonicalize(&p) {
                    let key = path_to_canonical_key(&canon);
                    if is_key_within_root(&key, &reader.root().canonical_key)
                        && !referenced_cache_dirs.contains(&key)
                    {
                        let dir_name = entry.file_name().to_string_lossy().to_string();
                        let rel_loc = key
                            .strip_prefix(&reader.root().canonical_key)
                            .unwrap_or("")
                            .trim_start_matches('/')
                            .to_string();
                        records.push(AdapterRecord {
                            tool: ToolId::ClaudeCode,
                            scope: ctx.scope,
                            scope_detail: Some("orphan_cache".to_string()),
                            kind: ExtensionKind::Plugin,
                            native_key: format!("orphan-cache:{dir_name}"),
                            locator: rel_loc.clone(),
                            name: dir_name,
                            summary: "孤立插件缓存目录（不在 installed_plugins.json 中，不推定为已启用）。"
                                .to_string(),
                            version: None,
                            presence: Presence::Files,
                            enabled: EnabledState::Unknown,
                            transport: None,
                            legacy_deprecated: false,
                            compatibility_entry: false,
                            effective_pending_verification: true,
                            external_reference: None,
                            extra_grant_root_ids: Vec::new(),
                            evidence: vec![AdapterEvidence {
                                origin: "orphan_plugin_cache".to_string(),
                                reference: rel_loc,
                            }],
                            actions: Vec::new(),
                            contains: Vec::new(),
                        });
                        found += 1;
                    }
                }
            }
        }
    }

    if any_error {
        CoverageCell {
            kind: ExtensionKind::Plugin,
            scope: ctx.scope,
            coverage: if found > 0 {
                CoverageStatus::PartiallyVisible
            } else {
                CoverageStatus::Failed
            },
            found_count: None,
            diagnostic_code: Some("PLUGIN_SCAN_INCOMPLETE".to_string()),
            note: None,
        }
    } else if !any_entry_present {
        CoverageCell {
            kind: ExtensionKind::Plugin,
            scope: ctx.scope,
            coverage: CoverageStatus::NoStaticEntry,
            found_count: None,
            diagnostic_code: None,
            note: Some("未发现 Claude Code 插件安装记录或启用设置。".to_string()),
        }
    } else {
        CoverageCell {
            kind: ExtensionKind::Plugin,
            scope: ctx.scope,
            coverage: CoverageStatus::Scanned,
            found_count: Some(found),
            diagnostic_code: None,
            note: None,
        }
    }
}

fn scan_agents(
    reader: &RestrictedReader,
    ctx: &AdapterContext,
    records: &mut Vec<AdapterRecord>,
    diagnostics: &mut Vec<AdapterDiagnostic>,
) -> CoverageCell {
    let agents_rel = PathBuf::from(claude_dir_rel(ctx)).join("agents");
    let abs = reader.root().canonical_path.join(&agents_rel);
    if !abs.exists() {
        return CoverageCell {
            kind: ExtensionKind::Agent,
            scope: ctx.scope,
            coverage: CoverageStatus::NoStaticEntry,
            found_count: None,
            diagnostic_code: None,
            note: Some("未发现 .claude/agents 目录。".to_string()),
        };
    }

    let walk = match reader.walk_files(Some(&agents_rel)) {
        Ok(w) => w,
        Err(e) => {
            diagnostics.push(AdapterDiagnostic {
                kind: ExtensionKind::Agent,
                scope: ctx.scope,
                locator: agents_rel.to_string_lossy().replace('\\', "/"),
                code: e.code.to_string(),
                message: e.message,
                retryable: e.retryable,
            });
            return CoverageCell {
                kind: ExtensionKind::Agent,
                scope: ctx.scope,
                coverage: CoverageStatus::Failed,
                found_count: None,
                diagnostic_code: Some(e.code.to_string()),
                note: None,
            };
        }
    };

    let mut found = 0usize;
    let mut any_error = false;
    for file in walk.visited_files {
        if !file
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        {
            continue;
        }
        let rel = file
            .strip_prefix(reader.root().display_path.as_str())
            .unwrap_or(&file);
        match reader.read_file_text(rel, FileReadClass::PlainDocument) {
            Ok((text, out)) => {
                let fm = parse_frontmatter(&text);
                let stem = file
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| "unknown".to_string());
                let name = fm.name.unwrap_or(stem);
                let summary = fm.description.unwrap_or_else(|| first_body_line(&text));

                records.push(AdapterRecord {
                    tool: ToolId::ClaudeCode,
                    scope: ctx.scope,
                    scope_detail: Some(ctx.scope.as_str().to_string()),
                    kind: ExtensionKind::Agent,
                    native_key: name.clone(),
                    locator: out.relative_locator.clone(),
                    name: name.clone(),
                    summary,
                    version: None,
                    presence: Presence::Files,
                    enabled: EnabledState::Unknown,
                    transport: None,
                    legacy_deprecated: false,
                    compatibility_entry: false,
                    effective_pending_verification: false,
                    external_reference: None,
                    extra_grant_root_ids: Vec::new(),
                    evidence: vec![AdapterEvidence {
                        origin: "claude_agent_md".to_string(),
                        reference: out.relative_locator,
                    }],
                    actions: vec![AdapterAction {
                        kind: ActionKind::Prompt,
                        surface: "claude_code_session".to_string(),
                        text: format!("请使用子代理 {name} 执行当前检查任务。"),
                        basis: "Claude Code 自定义子代理 Markdown 定义".to_string(),
                        rule_ref: "claude_code_agent_prompt_v1".to_string(),
                        copyable: true,
                    }],
                    contains: Vec::new(),
                });
                found += 1;
            }
            Err(e) => {
                any_error = true;
                diagnostics.push(AdapterDiagnostic {
                    kind: ExtensionKind::Agent,
                    scope: ctx.scope,
                    locator: rel.to_string_lossy().replace('\\', "/"),
                    code: e.code.to_string(),
                    message: e.message,
                    retryable: e.retryable,
                });
            }
        }
    }

    if any_error {
        CoverageCell {
            kind: ExtensionKind::Agent,
            scope: ctx.scope,
            coverage: if found > 0 {
                CoverageStatus::PartiallyVisible
            } else {
                CoverageStatus::Failed
            },
            found_count: None,
            diagnostic_code: Some("AGENT_SCAN_INCOMPLETE".to_string()),
            note: None,
        }
    } else {
        CoverageCell {
            kind: ExtensionKind::Agent,
            scope: ctx.scope,
            coverage: CoverageStatus::Scanned,
            found_count: Some(found),
            diagnostic_code: None,
            note: None,
        }
    }
}

fn build_claude_command_record(
    reader: &RestrictedReader,
    commands_root_rel: &Path,
    cmd_file_rel: &Path,
    scope: AdapterScope,
    host_version: &str,
    plugin_namespace: Option<&str>,
    parent_enabled: EnabledState,
) -> Result<AdapterRecord, String> {
    let (text, out) = reader
        .read_file_text(cmd_file_rel, FileReadClass::PlainDocument)
        .map_err(|e| format!("{}: {}", e.code, e.message))?;

    let fm = parse_frontmatter(&text);
    // Compute nested command namespace relative to `commands/` root (e.g., `ops/deploy.md` -> `ops:deploy`).
    let commands_prefix = commands_root_rel
        .to_string_lossy()
        .replace('\\', "/")
        .to_lowercase();
    let sub_rel = out
        .relative_locator
        .strip_prefix(&commands_prefix)
        .unwrap_or(&out.relative_locator)
        .trim_start_matches('/');
    let without_ext = sub_rel
        .strip_suffix(".md")
        .or_else(|| sub_rel.strip_suffix(".MD"))
        .unwrap_or(sub_rel);
    let nested_key = without_ext.replace('/', ":");

    let native_key = match plugin_namespace {
        Some(ns) => format!("{ns}:{nested_key}"),
        None => nested_key.clone(),
    };
    let name = fm.name.unwrap_or_else(|| native_key.clone());
    let summary = fm.description.unwrap_or_else(|| first_body_line(&text));

    let mut evidence = vec![
        AdapterEvidence {
            origin: "claude_command_md".to_string(),
            reference: out.relative_locator.clone(),
        },
        AdapterEvidence {
            origin: "commands_skills_relation".to_string(),
            reference:
                "Claude Code 已合并旧式 commands 与 Skills 调用机制，单独归类避免同文件重复计数"
                    .to_string(),
        },
    ];
    if let Some(ns) = plugin_namespace {
        evidence.push(AdapterEvidence {
            origin: "parent_plugin".to_string(),
            reference: ns.to_string(),
        });
    }

    let mut actions = Vec::new();
    if parent_enabled != EnabledState::No
        && is_safe_slash_key(&native_key)
        && host_version_confirms_claude_slash(host_version)
    {
        evidence.push(AdapterEvidence {
            origin: "host_invocation_rule".to_string(),
            reference: format!("claude_code_command_v1:{host_version}"),
        });
        actions.push(AdapterAction {
            kind: ActionKind::HostInput,
            surface: "claude_code_session".to_string(),
            text: format!("/{native_key}"),
            basis: format!("Claude Code ({host_version}) 命令入口"),
            rule_ref: "claude_code_command_v1".to_string(),
            copyable: true,
        });
    }

    Ok(AdapterRecord {
        tool: ToolId::ClaudeCode,
        scope,
        scope_detail: Some(scope.as_str().to_string()),
        kind: ExtensionKind::Command,
        native_key,
        locator: out.relative_locator,
        name,
        summary,
        version: None,
        presence: Presence::Files,
        enabled: parent_enabled,
        transport: None,
        legacy_deprecated: false,
        compatibility_entry: false,
        effective_pending_verification: !host_version_confirms_claude_slash(host_version),
        external_reference: None,
        extra_grant_root_ids: Vec::new(),
        evidence,
        actions,
        contains: Vec::new(),
    })
}

fn scan_commands(
    reader: &RestrictedReader,
    ctx: &AdapterContext,
    host_version: &str,
    records: &mut Vec<AdapterRecord>,
    diagnostics: &mut Vec<AdapterDiagnostic>,
) -> CoverageCell {
    let cmds_rel = PathBuf::from(claude_dir_rel(ctx)).join("commands");
    let abs = reader.root().canonical_path.join(&cmds_rel);
    if !abs.exists() {
        return CoverageCell {
            kind: ExtensionKind::Command,
            scope: ctx.scope,
            coverage: CoverageStatus::NoStaticEntry,
            found_count: None,
            diagnostic_code: None,
            note: Some("未发现 .claude/commands 目录。".to_string()),
        };
    }

    let walk = match reader.walk_files(Some(&cmds_rel)) {
        Ok(w) => w,
        Err(e) => {
            diagnostics.push(AdapterDiagnostic {
                kind: ExtensionKind::Command,
                scope: ctx.scope,
                locator: cmds_rel.to_string_lossy().replace('\\', "/"),
                code: e.code.to_string(),
                message: e.message,
                retryable: e.retryable,
            });
            return CoverageCell {
                kind: ExtensionKind::Command,
                scope: ctx.scope,
                coverage: CoverageStatus::Failed,
                found_count: None,
                diagnostic_code: Some(e.code.to_string()),
                note: None,
            };
        }
    };

    let mut found = 0usize;
    let mut any_error = false;
    for file in walk.visited_files {
        if !file
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        {
            continue;
        }
        let rel = file
            .strip_prefix(reader.root().display_path.as_str())
            .unwrap_or(&file);
        match build_claude_command_record(
            reader,
            &cmds_rel,
            rel,
            ctx.scope,
            host_version,
            None,
            EnabledState::Unknown,
        ) {
            Ok(rec) => {
                records.push(rec);
                found += 1;
            }
            Err(msg) => {
                any_error = true;
                diagnostics.push(AdapterDiagnostic {
                    kind: ExtensionKind::Command,
                    scope: ctx.scope,
                    locator: rel.to_string_lossy().replace('\\', "/"),
                    code: "READ_FAILED".to_string(),
                    message: msg,
                    retryable: true,
                });
            }
        }
    }

    if any_error {
        CoverageCell {
            kind: ExtensionKind::Command,
            scope: ctx.scope,
            coverage: if found > 0 {
                CoverageStatus::PartiallyVisible
            } else {
                CoverageStatus::Failed
            },
            found_count: None,
            diagnostic_code: Some("COMMAND_SCAN_INCOMPLETE".to_string()),
            note: None,
        }
    } else {
        CoverageCell {
            kind: ExtensionKind::Command,
            scope: ctx.scope,
            coverage: CoverageStatus::Scanned,
            found_count: Some(found),
            diagnostic_code: None,
            note: None,
        }
    }
}

fn annotate_skill_command_overlap(records: &mut [AdapterRecord]) {
    let skill_keys: BTreeSet<(AdapterScope, String)> = records
        .iter()
        .filter(|r| r.kind == ExtensionKind::Skill)
        .map(|r| (r.scope, r.native_key.to_lowercase()))
        .collect();

    for rec in records.iter_mut() {
        if rec.kind == ExtensionKind::Command
            && skill_keys.contains(&(rec.scope, rec.native_key.to_lowercase()))
        {
            rec.evidence.push(AdapterEvidence {
                origin: "skill_command_override".to_string(),
                reference: format!(
                    "同作用域存在同名 Skill '{}'，Claude Code 调用优先级需注意覆盖关系",
                    rec.native_key
                ),
            });
        }
    }
}
