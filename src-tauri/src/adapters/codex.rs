//! T06: Codex five-type read-only adapter (Skills, MCP, Plugins, Agents, Commands).
//!
//! Strictly reads via `RestrictedReader`, never launches Codex, never extracts secrets/env/args,
//! never reports `found_count = Some(0)` on failure or unreadable inputs.

use crate::adapters::{
    AdapterAction, AdapterContext, AdapterDiagnostic, AdapterEvidence, AdapterOutput,
    AdapterRecord, AdapterScope, CoverageCell, CoverageStatus,
};
use crate::model::{ActionKind, EnabledState, ExtensionKind, Presence, ToolId};
use crate::roots::{FileReadClass, RestrictedReader, is_key_within_root, path_to_canonical_key};
use serde_json::Value as JsonValue;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const CODEX_ADAPTER_VERSION: &str = "codex-adapter-1b-v1";

/// Scan all five Codex extension types strictly inside `reader`'s authorized root.
pub fn scan_codex(reader: &RestrictedReader, ctx: &AdapterContext) -> AdapterOutput {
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

    // 2. MCP
    let mcp_cov = scan_mcp(reader, ctx, &mut records, &mut diagnostics);
    coverage.push(mcp_cov);

    // 3. Plugins (may also emit static child Skill / MCP records & contains relations)
    let plugins_cov = scan_plugins(reader, ctx, &host_version, &mut records, &mut diagnostics);
    coverage.push(plugins_cov);

    // 4. Agents
    let agents_cov = scan_agents(reader, ctx, &mut records, &mut diagnostics);
    coverage.push(agents_cov);

    // 5. Commands (legacy prompts)
    let commands_cov = scan_commands(reader, ctx, &mut records, &mut diagnostics);
    coverage.push(commands_cov);

    records.sort_by(|a, b| {
        (a.kind.as_str(), &a.locator, &a.native_key).cmp(&(
            b.kind.as_str(),
            &b.locator,
            &b.native_key,
        ))
    });

    AdapterOutput {
        tool: ToolId::Codex,
        adapter_version: CODEX_ADAPTER_VERSION.to_string(),
        host_version,
        records,
        coverage,
        diagnostics,
    }
}

fn codex_home_rel(ctx: &AdapterContext) -> &str {
    ctx.codex_home_rel.as_deref().unwrap_or(".codex")
}

fn shared_agents_rel(ctx: &AdapterContext) -> &str {
    ctx.shared_agents_rel.as_deref().unwrap_or(".agents")
}

/// Build the ancestor relative directory chain from authorized root down to `working_subdir_rel`.
/// Never escapes above authorized root; rejects `..` components.
fn project_ancestor_chain(ctx: &AdapterContext) -> Vec<PathBuf> {
    let mut chain = vec![PathBuf::new()];
    let Some(sub) = ctx.working_subdir_rel.as_deref() else {
        return chain;
    };
    let mut acc = PathBuf::new();
    for comp in Path::new(sub).components() {
        if let Component::Normal(part) = comp {
            acc.push(part);
            chain.push(acc.clone());
        }
    }
    chain
}

fn is_safe_codex_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn host_version_confirms_codex_cli_dollar(host_version: &str) -> bool {
    host_version.to_ascii_lowercase().contains("codex-cli")
}

#[derive(Default)]
struct ParsedFrontmatter {
    name: Option<String>,
    description: Option<String>,
}

fn parse_markdown_frontmatter(text: &str) -> ParsedFrontmatter {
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
                _ => {}
            }
        }
    }
    out
}

fn first_heading_or_line(text: &str) -> String {
    let body = if text.trim_start().starts_with("---") {
        let mut iter = text.lines();
        let _ = iter.next();
        let mut after = Vec::new();
        let mut closed = false;
        for l in iter {
            if !closed {
                if l.trim() == "---" || l.trim() == "..." {
                    closed = true;
                }
            } else {
                after.push(l);
            }
        }
        after.join("\n")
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

fn build_skill_record(
    reader: &RestrictedReader,
    skill_md_rel: &Path,
    scope: AdapterScope,
    host_version: &str,
    compatibility_entry: bool,
    extra_evidence: Option<AdapterEvidence>,
) -> Result<AdapterRecord, String> {
    let (text, out) = reader
        .read_file_text(skill_md_rel, FileReadClass::PlainDocument)
        .map_err(|e| format!("{}: {}", e.code, e.message))?;

    let fm = parse_markdown_frontmatter(&text);
    let dir_name = skill_md_rel
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    let name = fm
        .name
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| dir_name.clone());
    let summary = fm
        .description
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| first_heading_or_line(&text));

    let mut evidence = vec![AdapterEvidence {
        origin: if compatibility_entry {
            "codex_compat_skill_file".to_string()
        } else {
            "local_skill_file".to_string()
        },
        reference: out.relative_locator.clone(),
    }];
    if let Some(ev) = extra_evidence {
        evidence.push(ev);
    }

    let mut actions = Vec::new();
    let can_copy_dollar = !compatibility_entry
        && is_safe_codex_skill_name(&name)
        && host_version_confirms_codex_cli_dollar(host_version);

    if can_copy_dollar {
        evidence.push(AdapterEvidence {
            origin: "host_invocation_rule".to_string(),
            reference: format!("codex_cli_skill_v1:{host_version}"),
        });
        actions.push(AdapterAction {
            kind: ActionKind::HostInput,
            surface: "codex_cli".to_string(),
            text: format!("${name}"),
            basis: format!("本地 Skill 名称与已确认的 Codex CLI ({host_version}) 调用规则"),
            rule_ref: "codex_cli_skill_v1".to_string(),
            copyable: true,
        });
    } else {
        actions.push(AdapterAction {
            kind: ActionKind::Prompt,
            surface: "codex_cli".to_string(),
            text: format!("请使用本地技能 {name} 协助处理当前任务。"),
            basis: if compatibility_entry {
                "兼容入口技能，宿主采纳状态待验证，隐藏直接调用写法".to_string()
            } else {
                "宿主版本未核验，仅提供安全提示词示例".to_string()
            },
            rule_ref: "codex_skill_prompt_fallback_v1".to_string(),
            copyable: true,
        });
    }

    Ok(AdapterRecord {
        tool: ToolId::Codex,
        scope,
        scope_detail: Some(scope.as_str().to_string()),
        kind: ExtensionKind::Skill,
        native_key: name.clone(),
        locator: out.relative_locator,
        name,
        summary,
        version: None,
        presence: Presence::Files,
        enabled: EnabledState::Unknown,
        transport: None,
        legacy_deprecated: false,
        compatibility_entry,
        effective_pending_verification: compatibility_entry
            || !host_version_confirms_codex_cli_dollar(host_version),
        external_reference: None,
        extra_grant_root_ids: Vec::new(),
        evidence,
        actions,
        contains: Vec::new(),
    })
}

fn collect_skills_under_dir(
    reader: &RestrictedReader,
    skills_dir_rel: &Path,
    scope: AdapterScope,
    host_version: &str,
    compatibility_entry: bool,
    records: &mut Vec<AdapterRecord>,
    diagnostics: &mut Vec<AdapterDiagnostic>,
) -> (bool, usize, bool) {
    let abs_dir = reader.root().canonical_path.join(skills_dir_rel);
    if !abs_dir.exists() {
        return (false, 0, false);
    }
    if !abs_dir.is_dir() {
        diagnostics.push(AdapterDiagnostic {
            kind: ExtensionKind::Skill,
            scope,
            locator: skills_dir_rel.to_string_lossy().replace('\\', "/"),
            code: "INVALID_ENTRY_TYPE".to_string(),
            message: "Expected skills directory but found non-directory.".to_string(),
            retryable: false,
        });
        return (true, 0, true);
    }

    let walk = match reader.walk_files(Some(skills_dir_rel)) {
        Ok(w) => w,
        Err(e) => {
            diagnostics.push(AdapterDiagnostic {
                kind: ExtensionKind::Skill,
                scope,
                locator: skills_dir_rel.to_string_lossy().replace('\\', "/"),
                code: e.code.to_string(),
                message: e.message,
                retryable: e.retryable,
            });
            return (true, 0, true);
        }
    };

    let mut found = 0usize;
    let mut had_error = walk.skipped_out_of_bounds > 0;
    if walk.skipped_out_of_bounds > 0 {
        diagnostics.push(AdapterDiagnostic {
            kind: ExtensionKind::Skill,
            scope,
            locator: skills_dir_rel.to_string_lossy().replace('\\', "/"),
            code: "ACCESS_DENIED".to_string(),
            message: format!(
                "Skipped {} out-of-bounds target(s) under skills directory.",
                walk.skipped_out_of_bounds
            ),
            retryable: false,
        });
    }

    // Track skill dirs so nested SKILL.md inside a skill dir is not double-counted.
    let mut skill_dirs: Vec<PathBuf> = walk
        .visited_files
        .iter()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("SKILL.md"))
        })
        .filter_map(|p| p.parent().map(|d| d.to_path_buf()))
        .collect();
    skill_dirs.sort_by_key(|p| p.components().count());
    skill_dirs.dedup();

    let mut accepted_dirs: Vec<PathBuf> = Vec::new();
    for dir in skill_dirs {
        if accepted_dirs.iter().any(|parent| dir.starts_with(parent)) {
            continue;
        }
        accepted_dirs.push(dir.clone());
        let skill_md_abs = dir.join("SKILL.md");
        let rel = skill_md_abs
            .strip_prefix(reader.root().display_path.as_str())
            .unwrap_or(&skill_md_abs);
        match build_skill_record(reader, rel, scope, host_version, compatibility_entry, None) {
            Ok(rec) => {
                records.push(rec);
                found += 1;
            }
            Err(msg) => {
                had_error = true;
                diagnostics.push(AdapterDiagnostic {
                    kind: ExtensionKind::Skill,
                    scope,
                    locator: rel.to_string_lossy().replace('\\', "/"),
                    code: "READ_FAILED".to_string(),
                    message: msg,
                    retryable: true,
                });
            }
        }
    }

    (true, found, had_error)
}

fn scan_skills(
    reader: &RestrictedReader,
    ctx: &AdapterContext,
    host_version: &str,
    records: &mut Vec<AdapterRecord>,
    diagnostics: &mut Vec<AdapterDiagnostic>,
) -> CoverageCell {
    let mut any_entry_present = false;
    let mut total_found = 0usize;
    let mut any_error = false;

    match ctx.scope {
        AdapterScope::Global => {
            let primary = PathBuf::from(shared_agents_rel(ctx)).join("skills");
            let (p1, f1, e1) = collect_skills_under_dir(
                reader,
                &primary,
                AdapterScope::Global,
                host_version,
                false,
                records,
                diagnostics,
            );
            any_entry_present |= p1;
            total_found += f1;
            any_error |= e1;

            let compat = PathBuf::from(codex_home_rel(ctx)).join("skills");
            let (p2, f2, e2) = collect_skills_under_dir(
                reader,
                &compat,
                AdapterScope::Global,
                host_version,
                true,
                records,
                diagnostics,
            );
            any_entry_present |= p2;
            total_found += f2;
            any_error |= e2;
        }
        AdapterScope::Project => {
            // Walk from working subdir up to authorized project root (stopping strictly at boundary).
            for ancestor in project_ancestor_chain(ctx) {
                let candidate = ancestor.join(".agents").join("skills");
                let (p, f, e) = collect_skills_under_dir(
                    reader,
                    &candidate,
                    AdapterScope::Project,
                    host_version,
                    false,
                    records,
                    diagnostics,
                );
                any_entry_present |= p;
                total_found += f;
                any_error |= e;
            }
        }
    }

    if any_error {
        CoverageCell {
            kind: ExtensionKind::Skill,
            scope: ctx.scope,
            coverage: if total_found > 0 {
                CoverageStatus::PartiallyVisible
            } else {
                CoverageStatus::Failed
            },
            found_count: None,
            diagnostic_code: Some("SKILL_SCAN_INCOMPLETE".to_string()),
            note: Some("部分或全部 Skill 入口读取失败，未将未知计为 0。".to_string()),
        }
    } else if !any_entry_present {
        CoverageCell {
            kind: ExtensionKind::Skill,
            scope: ctx.scope,
            coverage: CoverageStatus::NoStaticEntry,
            found_count: None,
            diagnostic_code: None,
            note: Some("未发现 Codex Skills 静态入口目录。".to_string()),
        }
    } else {
        CoverageCell {
            kind: ExtensionKind::Skill,
            scope: ctx.scope,
            coverage: CoverageStatus::Scanned,
            found_count: Some(total_found),
            diagnostic_code: None,
            note: None,
        }
    }
}

fn infer_codex_mcp_transport(tbl: &toml::value::Table) -> String {
    if let Some(explicit) = tbl.get("type").and_then(|v| v.as_str()) {
        return explicit.to_ascii_lowercase();
    }
    if tbl.contains_key("url") {
        "http".to_string()
    } else if tbl.contains_key("command") {
        "stdio".to_string()
    } else {
        "unknown".to_string()
    }
}

fn infer_codex_mcp_enabled(tbl: &toml::value::Table) -> EnabledState {
    match tbl.get("enabled").and_then(|v| v.as_bool()) {
        Some(true) => EnabledState::Yes,
        Some(false) => EnabledState::No,
        None => EnabledState::Unknown,
    }
}

fn scan_mcp(
    reader: &RestrictedReader,
    ctx: &AdapterContext,
    records: &mut Vec<AdapterRecord>,
    diagnostics: &mut Vec<AdapterDiagnostic>,
) -> CoverageCell {
    let config_paths: Vec<PathBuf> = match ctx.scope {
        AdapterScope::Global => vec![PathBuf::from(codex_home_rel(ctx)).join("config.toml")],
        AdapterScope::Project => project_ancestor_chain(ctx)
            .into_iter()
            .map(|anc| anc.join(".codex").join("config.toml"))
            .collect(),
    };

    let mut any_config_present = false;
    let mut any_error = false;
    let mut found_count = 0usize;

    for rel_cfg in config_paths {
        let abs_cfg = reader.root().canonical_path.join(&rel_cfg);
        if !abs_cfg.exists() {
            continue;
        }
        any_config_present = true;

        let (text, out) = match reader.read_file_text(&rel_cfg, FileReadClass::StructuredConfig) {
            Ok(v) => v,
            Err(e) => {
                any_error = true;
                diagnostics.push(AdapterDiagnostic {
                    kind: ExtensionKind::Mcp,
                    scope: ctx.scope,
                    locator: rel_cfg.to_string_lossy().replace('\\', "/"),
                    code: e.code.to_string(),
                    message: e.message,
                    retryable: e.retryable,
                });
                continue;
            }
        };

        let parsed: toml::Table = match toml::from_str(&text) {
            Ok(t) => t,
            Err(_) => {
                any_error = true;
                diagnostics.push(AdapterDiagnostic {
                    kind: ExtensionKind::Mcp,
                    scope: ctx.scope,
                    locator: out.relative_locator,
                    code: "FORMAT_UNKNOWN".to_string(),
                    message: "Codex config.toml is not valid TOML (config body redacted)."
                        .to_string(),
                    retryable: false,
                });
                continue;
            }
        };

        let Some(servers_val) = parsed.get("mcp_servers") else {
            continue;
        };
        let Some(servers_tbl) = servers_val.as_table() else {
            any_error = true;
            diagnostics.push(AdapterDiagnostic {
                kind: ExtensionKind::Mcp,
                scope: ctx.scope,
                locator: format!("{}#mcp_servers", out.relative_locator),
                code: "FORMAT_UNKNOWN".to_string(),
                message: "[mcp_servers] must be a TOML table.".to_string(),
                retryable: false,
            });
            continue;
        };

        for (server_id, val) in servers_tbl {
            let Some(entry_tbl) = val.as_table() else {
                continue;
            };
            // Strictly project ONLY safe metadata (never command/args/env/http_headers/headers/url).
            let transport = infer_codex_mcp_transport(entry_tbl);
            let enabled = infer_codex_mcp_enabled(entry_tbl);
            let locator = format!("{}#mcp_servers.{server_id}", out.relative_locator);
            let project_pending = ctx.scope == AdapterScope::Project;

            let summary = if project_pending {
                format!(
                    "项目层声明的 Codex MCP 服务器（传输：{transport}），生效状态受项目信任层影响。"
                )
            } else {
                format!("用户级声明的 Codex MCP 服务器（传输：{transport}）。")
            };

            records.push(AdapterRecord {
                tool: ToolId::Codex,
                scope: ctx.scope,
                scope_detail: Some(ctx.scope.as_str().to_string()),
                kind: ExtensionKind::Mcp,
                native_key: server_id.clone(),
                locator: locator.clone(),
                name: server_id.clone(),
                summary,
                version: None,
                presence: Presence::Declared,
                enabled,
                transport: Some(transport),
                legacy_deprecated: false,
                compatibility_entry: false,
                effective_pending_verification: project_pending || enabled == EnabledState::Unknown,
                external_reference: None,
                extra_grant_root_ids: Vec::new(),
                evidence: vec![AdapterEvidence {
                    origin: "codex_config_toml".to_string(),
                    reference: locator,
                }],
                // MCP servers NEVER expose startup args or host_input copyable commands.
                actions: Vec::new(),
                contains: Vec::new(),
            });
            found_count += 1;
        }
    }

    if any_error {
        CoverageCell {
            kind: ExtensionKind::Mcp,
            scope: ctx.scope,
            coverage: if found_count > 0 {
                CoverageStatus::PartiallyVisible
            } else {
                CoverageStatus::Failed
            },
            found_count: None,
            diagnostic_code: Some("FORMAT_UNKNOWN".to_string()),
            note: Some("config.toml 解析或读取失败，不可填 0。".to_string()),
        }
    } else if !any_config_present {
        CoverageCell {
            kind: ExtensionKind::Mcp,
            scope: ctx.scope,
            coverage: CoverageStatus::NoStaticEntry,
            found_count: None,
            diagnostic_code: None,
            note: Some("未发现 Codex config.toml。".to_string()),
        }
    } else {
        CoverageCell {
            kind: ExtensionKind::Mcp,
            scope: ctx.scope,
            coverage: CoverageStatus::Scanned,
            found_count: Some(found_count),
            diagnostic_code: None,
            note: None,
        }
    }
}

fn scan_plugins(
    reader: &RestrictedReader,
    ctx: &AdapterContext,
    host_version: &str,
    records: &mut Vec<AdapterRecord>,
    diagnostics: &mut Vec<AdapterDiagnostic>,
) -> CoverageCell {
    let mut any_entry_present = false;
    let mut any_error = false;
    let mut plugin_count = 0usize;

    // 1. Read config.toml [plugins] enablement intent map (plugin_id -> (enabled, optional version)).
    let mut enablement_map: BTreeMap<String, (EnabledState, Option<String>, String)> =
        BTreeMap::new();
    let cfg_rel = match ctx.scope {
        AdapterScope::Global => PathBuf::from(codex_home_rel(ctx)).join("config.toml"),
        AdapterScope::Project => PathBuf::from(".codex").join("config.toml"),
    };
    if reader.root().canonical_path.join(&cfg_rel).exists()
        && let Ok((text, out)) = reader.read_file_text(&cfg_rel, FileReadClass::StructuredConfig)
        && let Ok(parsed) = toml::from_str::<toml::Table>(&text)
        && let Some(plugins_tbl) = parsed.get("plugins").and_then(|v| v.as_table())
    {
        any_entry_present = true;
        for (key, val) in plugins_tbl {
            let (enabled, ver) = match val {
                toml::Value::Boolean(b) => (
                    if *b {
                        EnabledState::Yes
                    } else {
                        EnabledState::No
                    },
                    None,
                ),
                toml::Value::Table(t) => {
                    let en = match t.get("enabled").and_then(|v| v.as_bool()) {
                        Some(true) => EnabledState::Yes,
                        Some(false) => EnabledState::No,
                        None => EnabledState::Unknown,
                    };
                    let v = t
                        .get("version")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    (en, v)
                }
                _ => (EnabledState::Unknown, None),
            };
            enablement_map.insert(
                key.clone(),
                (
                    enabled,
                    ver,
                    format!("{}#plugins.{key}", out.relative_locator),
                ),
            );
        }
    }

    // 2. Read marketplace.json (.agents/plugins/marketplace.json)
    let mut seen_keys: BTreeSet<String> = BTreeSet::new();
    let market_rel = PathBuf::from(shared_agents_rel(ctx))
        .join("plugins")
        .join("marketplace.json");
    if reader.root().canonical_path.join(&market_rel).exists() {
        any_entry_present = true;
        match reader.read_file_text(&market_rel, FileReadClass::StructuredConfig) {
            Ok((text, out)) => match serde_json::from_str::<JsonValue>(&text) {
                Ok(json) => {
                    let market_name = json
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("local-market");
                    if let Some(arr) = json.get("plugins").and_then(|v| v.as_array()) {
                        for item in arr {
                            let Some(pname) = item.get("name").and_then(|v| v.as_str()) else {
                                continue;
                            };
                            let version = item
                                .get("version")
                                .and_then(|v| v.as_str())
                                .map(|s| s.to_string());
                            let desc = item
                                .get("description")
                                .and_then(|v| v.as_str())
                                .unwrap_or("市场可发现插件条目。")
                                .to_string();
                            let full_key = format!("{market_name}/{pname}");
                            let (enabled, _, en_ev) = enablement_map
                                .get(&full_key)
                                .cloned()
                                .unwrap_or((EnabledState::Unknown, None, String::new()));
                            let mut evidence = vec![AdapterEvidence {
                                origin: "codex_marketplace".to_string(),
                                reference: format!("{}#plugins[{pname}]", out.relative_locator),
                            }];
                            if !en_ev.is_empty() {
                                evidence.push(AdapterEvidence {
                                    origin: "codex_config_enablement".to_string(),
                                    reference: en_ev,
                                });
                            }
                            records.push(AdapterRecord {
                                tool: ToolId::Codex,
                                scope: ctx.scope,
                                scope_detail: Some("marketplace".to_string()),
                                kind: ExtensionKind::Plugin,
                                native_key: format!("market:{full_key}"),
                                locator: out.relative_locator.clone(),
                                name: pname.to_string(),
                                summary: format!("可发现市场条目：{desc}"),
                                version,
                                presence: Presence::Declared,
                                enabled,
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
                            seen_keys.insert(full_key);
                            plugin_count += 1;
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
                        message: "marketplace.json is not valid JSON.".to_string(),
                        retryable: false,
                    });
                }
            },
            Err(e) => {
                any_error = true;
                diagnostics.push(AdapterDiagnostic {
                    kind: ExtensionKind::Plugin,
                    scope: ctx.scope,
                    locator: market_rel.to_string_lossy().replace('\\', "/"),
                    code: e.code.to_string(),
                    message: e.message,
                    retryable: e.retryable,
                });
            }
        }
    }

    // 3. Scan installed plugin cache: <codex_home>/plugins/cache/<market>/<plugin>/<version>/
    let cache_rel = PathBuf::from(codex_home_rel(ctx))
        .join("plugins")
        .join("cache");
    let cache_abs = reader.root().canonical_path.join(&cache_rel);
    if cache_abs.is_dir() {
        any_entry_present = true;
        // Group discovered versions per <market>/<plugin> to identify stale/orphan caches.
        let mut grouped_versions: BTreeMap<String, Vec<(String, PathBuf)>> = BTreeMap::new();
        if let Ok(markets) = fs::read_dir(&cache_abs) {
            for market_entry in markets.flatten() {
                let m_path = market_entry.path();
                if !m_path.is_dir() {
                    continue;
                }
                let m_name = market_entry.file_name().to_string_lossy().to_string();
                let Ok(plugins) = fs::read_dir(&m_path) else {
                    continue;
                };
                for plugin_entry in plugins.flatten() {
                    let p_path = plugin_entry.path();
                    if !p_path.is_dir() {
                        continue;
                    }
                    let p_name = plugin_entry.file_name().to_string_lossy().to_string();
                    let Ok(versions) = fs::read_dir(&p_path) else {
                        continue;
                    };
                    for ver_entry in versions.flatten() {
                        let v_path = ver_entry.path();
                        if !v_path.is_dir() {
                            continue;
                        }
                        if let Ok(canon) = fs::canonicalize(&v_path) {
                            let key = path_to_canonical_key(&canon);
                            if !is_key_within_root(&key, &reader.root().canonical_key) {
                                any_error = true;
                                diagnostics.push(AdapterDiagnostic {
                                    kind: ExtensionKind::Plugin,
                                    scope: ctx.scope,
                                    locator: cache_rel.to_string_lossy().replace('\\', "/"),
                                    code: "ACCESS_DENIED".to_string(),
                                    message: "Plugin cache entry escapes authorized root."
                                        .to_string(),
                                    retryable: false,
                                });
                                continue;
                            }
                        }
                        let v_name = ver_entry.file_name().to_string_lossy().to_string();
                        let rel_ver = cache_rel.join(&m_name).join(&p_name).join(&v_name);
                        grouped_versions
                            .entry(format!("{m_name}/{p_name}"))
                            .or_default()
                            .push((v_name, rel_ver));
                    }
                }
            }
        }

        for (full_key, mut versions) in grouped_versions {
            versions.sort_by(|a, b| a.0.cmp(&b.0));
            let enablement = enablement_map.get(&full_key).cloned();

            for (ver_str, rel_ver) in &versions {
                // Portable root `plugin.json` takes priority over compat `.codex-plugin/plugin.json`.
                let root_manifest = rel_ver.join("plugin.json");
                let compat_manifest = rel_ver.join(".codex-plugin").join("plugin.json");
                let (manifest_rel, is_compat_manifest) =
                    if reader.root().canonical_path.join(&root_manifest).is_file() {
                        (root_manifest, false)
                    } else if reader
                        .root()
                        .canonical_path
                        .join(&compat_manifest)
                        .is_file()
                    {
                        (compat_manifest, true)
                    } else {
                        continue;
                    };

                let (text, out) =
                    match reader.read_file_text(&manifest_rel, FileReadClass::StructuredConfig) {
                        Ok(v) => v,
                        Err(e) => {
                            any_error = true;
                            diagnostics.push(AdapterDiagnostic {
                                kind: ExtensionKind::Plugin,
                                scope: ctx.scope,
                                locator: manifest_rel.to_string_lossy().replace('\\', "/"),
                                code: e.code.to_string(),
                                message: e.message,
                                retryable: e.retryable,
                            });
                            continue;
                        }
                    };

                let json: JsonValue = match serde_json::from_str(&text) {
                    Ok(j) => j,
                    Err(_) => {
                        any_error = true;
                        diagnostics.push(AdapterDiagnostic {
                            kind: ExtensionKind::Plugin,
                            scope: ctx.scope,
                            locator: out.relative_locator,
                            code: "FORMAT_UNKNOWN".to_string(),
                            message: "Plugin manifest is not valid JSON.".to_string(),
                            retryable: false,
                        });
                        continue;
                    }
                };

                let name = json
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or(full_key.split('/').next_back().unwrap_or(&full_key))
                    .to_string();
                let manifest_ver = json
                    .get("version")
                    .and_then(|v| v.as_str())
                    .unwrap_or(ver_str)
                    .to_string();
                let desc = json
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Codex 本地缓存插件副本。")
                    .to_string();

                // Determine whether this cached version is actively enabled or stale/orphan.
                let (enabled, is_stale_or_orphan, mut evidence) = match &enablement {
                    Some((en_state, Some(target_ver), en_ref)) if target_ver == &manifest_ver => (
                        *en_state,
                        false,
                        vec![
                            AdapterEvidence {
                                origin: if is_compat_manifest {
                                    "codex_plugin_compat_manifest".to_string()
                                } else {
                                    "codex_plugin_manifest".to_string()
                                },
                                reference: out.relative_locator.clone(),
                            },
                            AdapterEvidence {
                                origin: "codex_config_enablement".to_string(),
                                reference: en_ref.clone(),
                            },
                        ],
                    ),
                    Some((en_state, None, en_ref)) if versions.len() == 1 => (
                        *en_state,
                        false,
                        vec![
                            AdapterEvidence {
                                origin: if is_compat_manifest {
                                    "codex_plugin_compat_manifest".to_string()
                                } else {
                                    "codex_plugin_manifest".to_string()
                                },
                                reference: out.relative_locator.clone(),
                            },
                            AdapterEvidence {
                                origin: "codex_config_enablement".to_string(),
                                reference: en_ref.clone(),
                            },
                        ],
                    ),
                    _ => (
                        EnabledState::Unknown,
                        true,
                        vec![
                            AdapterEvidence {
                                origin: if is_compat_manifest {
                                    "codex_plugin_compat_manifest".to_string()
                                } else {
                                    "codex_plugin_manifest".to_string()
                                },
                                reference: out.relative_locator.clone(),
                            },
                            AdapterEvidence {
                                origin: "stale_or_orphan_cache".to_string(),
                                reference: format!("{full_key}@{manifest_ver}"),
                            },
                        ],
                    ),
                };

                // Discover static child skills inside `<plugin_ver>/skills/<name>/SKILL.md`.
                let mut contains = Vec::new();
                let plugin_skills_rel = rel_ver.join("skills");
                if reader
                    .root()
                    .canonical_path
                    .join(&plugin_skills_rel)
                    .is_dir()
                    && let Ok(walk) = reader.walk_files(Some(&plugin_skills_rel))
                {
                    for file in walk.visited_files {
                        if file
                            .file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|n| n.eq_ignore_ascii_case("SKILL.md"))
                        {
                            let rel_skill = file
                                .strip_prefix(reader.root().display_path.as_str())
                                .unwrap_or(&file);
                            if let Ok(child) = build_skill_record(
                                reader,
                                rel_skill,
                                ctx.scope,
                                host_version,
                                is_stale_or_orphan,
                                Some(AdapterEvidence {
                                    origin: "parent_plugin".to_string(),
                                    reference: format!("{full_key}@{manifest_ver}"),
                                }),
                            ) {
                                contains.push(format!("skill:{}", child.native_key));
                                records.push(child);
                            }
                        }
                    }
                }

                if is_stale_or_orphan {
                    evidence.push(AdapterEvidence {
                        origin: "cache_notice".to_string(),
                        reference: "无匹配启用记录或为旧版缓存，不推定为当前已启用".to_string(),
                    });
                }

                records.push(AdapterRecord {
                    tool: ToolId::Codex,
                    scope: ctx.scope,
                    scope_detail: Some(ctx.scope.as_str().to_string()),
                    kind: ExtensionKind::Plugin,
                    native_key: format!("{full_key}@{manifest_ver}"),
                    locator: out.relative_locator,
                    name,
                    summary: if is_stale_or_orphan {
                        format!("失效/孤立缓存副本（未确认启用）：{desc}")
                    } else {
                        desc
                    },
                    version: Some(manifest_ver),
                    presence: if is_stale_or_orphan {
                        Presence::Files
                    } else {
                        Presence::Installed
                    },
                    enabled,
                    transport: None,
                    legacy_deprecated: false,
                    compatibility_entry: is_compat_manifest,
                    effective_pending_verification: is_stale_or_orphan
                        || enabled != EnabledState::Yes,
                    external_reference: None,
                    extra_grant_root_ids: Vec::new(),
                    evidence,
                    actions: Vec::new(),
                    contains,
                });
                seen_keys.insert(full_key.clone());
                plugin_count += 1;
            }
        }
    }

    // 4. Enablement-only declarations without marketplace/cache presence.
    for (key, (enabled, ver, en_ref)) in enablement_map {
        if !seen_keys.contains(&key) {
            records.push(AdapterRecord {
                tool: ToolId::Codex,
                scope: ctx.scope,
                scope_detail: Some(ctx.scope.as_str().to_string()),
                kind: ExtensionKind::Plugin,
                native_key: key.clone(),
                locator: en_ref.clone(),
                name: key,
                summary: "仅在配置中声明启用意图，本地安装副本待确认。".to_string(),
                version: ver,
                presence: Presence::Declared,
                enabled,
                transport: None,
                legacy_deprecated: false,
                compatibility_entry: false,
                effective_pending_verification: true,
                external_reference: None,
                extra_grant_root_ids: Vec::new(),
                evidence: vec![AdapterEvidence {
                    origin: "codex_config_enablement".to_string(),
                    reference: en_ref,
                }],
                actions: Vec::new(),
                contains: Vec::new(),
            });
            plugin_count += 1;
        }
    }

    if any_error {
        CoverageCell {
            kind: ExtensionKind::Plugin,
            scope: ctx.scope,
            coverage: if plugin_count > 0 {
                CoverageStatus::PartiallyVisible
            } else {
                CoverageStatus::Failed
            },
            found_count: None,
            diagnostic_code: Some("PLUGIN_SCAN_INCOMPLETE".to_string()),
            note: Some("部分插件清单读取或解析失败，未将未知计为 0。".to_string()),
        }
    } else if !any_entry_present {
        CoverageCell {
            kind: ExtensionKind::Plugin,
            scope: ctx.scope,
            coverage: CoverageStatus::NoStaticEntry,
            found_count: None,
            diagnostic_code: None,
            note: Some("未发现 Codex 插件市场、配置或缓存入口。".to_string()),
        }
    } else {
        CoverageCell {
            kind: ExtensionKind::Plugin,
            scope: ctx.scope,
            coverage: CoverageStatus::Scanned,
            found_count: Some(plugin_count),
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
    let agents_dir_rel = match ctx.scope {
        AdapterScope::Global => PathBuf::from(codex_home_rel(ctx)).join("agents"),
        AdapterScope::Project => PathBuf::from(".codex").join("agents"),
    };
    let abs_dir = reader.root().canonical_path.join(&agents_dir_rel);
    if !abs_dir.exists() {
        return CoverageCell {
            kind: ExtensionKind::Agent,
            scope: ctx.scope,
            coverage: CoverageStatus::NoStaticEntry,
            found_count: None,
            diagnostic_code: None,
            note: Some("未发现 .codex/agents 目录（AGENTS.md 不计为 Agent）。".to_string()),
        };
    }

    let walk = match reader.walk_files(Some(&agents_dir_rel)) {
        Ok(w) => w,
        Err(e) => {
            diagnostics.push(AdapterDiagnostic {
                kind: ExtensionKind::Agent,
                scope: ctx.scope,
                locator: agents_dir_rel.to_string_lossy().replace('\\', "/"),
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
        if file
            .extension()
            .and_then(|e| e.to_str())
            .is_none_or(|e| !e.eq_ignore_ascii_case("toml"))
        {
            // Explicitly ignore AGENTS.md or non-TOML files.
            continue;
        }
        let rel = file
            .strip_prefix(reader.root().display_path.as_str())
            .unwrap_or(&file);
        let (text, out) = match reader.read_file_text(rel, FileReadClass::StructuredConfig) {
            Ok(v) => v,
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
                continue;
            }
        };

        let parsed: toml::Table = match toml::from_str(&text) {
            Ok(t) => t,
            Err(_) => {
                any_error = true;
                diagnostics.push(AdapterDiagnostic {
                    kind: ExtensionKind::Agent,
                    scope: ctx.scope,
                    locator: out.relative_locator,
                    code: "FORMAT_UNKNOWN".to_string(),
                    message: "Agent definition TOML is malformed.".to_string(),
                    retryable: false,
                });
                continue;
            }
        };

        let name = parsed
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let description = parsed
            .get("description")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let (Some(name), Some(description)) = (name, description) else {
            any_error = true;
            diagnostics.push(AdapterDiagnostic {
                kind: ExtensionKind::Agent,
                scope: ctx.scope,
                locator: out.relative_locator,
                code: "INVALID_AGENT_DEFINITION".to_string(),
                message: "Codex agent TOML requires non-empty `name` and `description`."
                    .to_string(),
                retryable: false,
            });
            continue;
        };

        records.push(AdapterRecord {
            tool: ToolId::Codex,
            scope: ctx.scope,
            scope_detail: Some(ctx.scope.as_str().to_string()),
            kind: ExtensionKind::Agent,
            native_key: name.to_string(),
            locator: out.relative_locator.clone(),
            name: name.to_string(),
            summary: description.to_string(),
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
                origin: "codex_agent_toml".to_string(),
                reference: out.relative_locator,
            }],
            actions: vec![AdapterAction {
                kind: ActionKind::Prompt,
                surface: "codex_cli".to_string(),
                text: format!("请委派自定义子代理 {name} 处理此任务。"),
                basis: "Codex 自定义子代理 TOML 定义，仅提供自然语言委派提示词".to_string(),
                rule_ref: "codex_agent_prompt_v1".to_string(),
                copyable: true,
            }],
            contains: Vec::new(),
        });
        found += 1;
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
            note: Some("存在损坏或缺字段的 Agent TOML，未将未知计为 0。".to_string()),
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

fn scan_commands(
    reader: &RestrictedReader,
    ctx: &AdapterContext,
    records: &mut Vec<AdapterRecord>,
    diagnostics: &mut Vec<AdapterDiagnostic>,
) -> CoverageCell {
    // Per Ch.10: Legacy prompts live ONLY in top-level `~/.codex/prompts/*.md` (global scope).
    if ctx.scope != AdapterScope::Global {
        return CoverageCell {
            kind: ExtensionKind::Command,
            scope: ctx.scope,
            coverage: CoverageStatus::NoStaticEntry,
            found_count: None,
            diagnostic_code: None,
            note: Some("项目目录不自行推定 Codex 旧版 prompts 命令入口。".to_string()),
        };
    }

    let prompts_rel = PathBuf::from(codex_home_rel(ctx)).join("prompts");
    let abs_dir = reader.root().canonical_path.join(&prompts_rel);
    if !abs_dir.exists() {
        return CoverageCell {
            kind: ExtensionKind::Command,
            scope: ctx.scope,
            coverage: CoverageStatus::NoStaticEntry,
            found_count: None,
            diagnostic_code: None,
            note: Some("未发现旧版 .codex/prompts 目录。".to_string()),
        };
    }

    let entries = match fs::read_dir(&abs_dir) {
        Ok(e) => e,
        Err(e) => {
            diagnostics.push(AdapterDiagnostic {
                kind: ExtensionKind::Command,
                scope: ctx.scope,
                locator: prompts_rel.to_string_lossy().replace('\\', "/"),
                code: "ROOT_UNAVAILABLE".to_string(),
                message: format!("Failed to read prompts directory: {e}"),
                retryable: true,
            });
            return CoverageCell {
                kind: ExtensionKind::Command,
                scope: ctx.scope,
                coverage: CoverageStatus::Failed,
                found_count: None,
                diagnostic_code: Some("ROOT_UNAVAILABLE".to_string()),
                note: None,
            };
        }
    };

    let mut found = 0usize;
    let mut any_error = false;

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        if path
            .extension()
            .and_then(|e| e.to_str())
            .is_none_or(|e| !e.eq_ignore_ascii_case("md"))
        {
            continue;
        }

        let file_stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "unknown".to_string());
        let rel = prompts_rel.join(entry.file_name());

        let (text, out) = match reader.read_file_text(&rel, FileReadClass::PlainDocument) {
            Ok(v) => v,
            Err(e) => {
                any_error = true;
                diagnostics.push(AdapterDiagnostic {
                    kind: ExtensionKind::Command,
                    scope: ctx.scope,
                    locator: rel.to_string_lossy().replace('\\', "/"),
                    code: e.code.to_string(),
                    message: e.message,
                    retryable: e.retryable,
                });
                continue;
            }
        };

        let summary = first_heading_or_line(&text);
        records.push(AdapterRecord {
            tool: ToolId::Codex,
            scope: ctx.scope,
            scope_detail: Some(ctx.scope.as_str().to_string()),
            kind: ExtensionKind::Command,
            native_key: format!("prompts:{file_stem}"),
            locator: out.relative_locator.clone(),
            name: file_stem,
            summary: if summary.is_empty() {
                "旧版 Codex 自定义提示词（已弃用，目标版本支持状态待验证）。".to_string()
            } else {
                format!("旧版自定义命令（已弃用）：{summary}")
            },
            version: None,
            presence: Presence::Files,
            enabled: EnabledState::Unknown,
            transport: None,
            legacy_deprecated: true,
            compatibility_entry: true,
            effective_pending_verification: true,
            external_reference: None,
            extra_grant_root_ids: Vec::new(),
            evidence: vec![
                AdapterEvidence {
                    origin: "codex_legacy_prompt_md".to_string(),
                    reference: out.relative_locator,
                },
                AdapterEvidence {
                    origin: "deprecation_notice".to_string(),
                    reference: "旧语法 /prompts:<文件名> 已标记弃用，未经版本核对隐藏直接复制动作"
                        .to_string(),
                },
            ],
            // Legacy deprecated prompts MUST hide direct copyable `/prompts:<name>` until version verified.
            actions: Vec::new(),
            contains: Vec::new(),
        });
        found += 1;
    }

    if any_error {
        CoverageCell {
            kind: ExtensionKind::Command,
            scope: ctx.scope,
            coverage: CoverageStatus::Failed,
            found_count: None,
            diagnostic_code: Some("READ_FAILED".to_string()),
            note: Some("读取旧版 prompts 失败，不可填 0。".to_string()),
        }
    } else {
        CoverageCell {
            kind: ExtensionKind::Command,
            scope: ctx.scope,
            coverage: CoverageStatus::PartiallyVisible,
            found_count: Some(found),
            diagnostic_code: None,
            note: Some(
                "仅扫描旧版顶层 prompts Markdown（已弃用），内置斜杠命令不计入。".to_string(),
            ),
        }
    }
}
