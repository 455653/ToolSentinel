//! T08: DeepSeek Harness (DSH) five-type read-only adapter.
//!
//! Grounded in upstream snapshot `deepseek-ai/deepseek-harness@4b399c39a6d1479cd84ca591b4d7c88e24d38a96`.
//! Strictly reads via `RestrictedReader`, never evaluates Cordis expressions or JS/YAML scripts,
//! never migrates legacy `settings.yaml`, never guesses slash commands from package names, and
//! explicitly distinguishes static visibility vs runtime-only registration.

use crate::adapters::{
    AdapterAction, AdapterContext, AdapterDiagnostic, AdapterEvidence, AdapterOutput,
    AdapterRecord, AdapterScope, CoverageCell, CoverageStatus,
};
use crate::model::{ActionKind, EnabledState, ExtensionKind, Presence, ToolId};
use crate::roots::{FileReadClass, RestrictedReader, is_key_within_root, path_to_canonical_key};
use serde::Deserialize;
use serde_json::Value as JsonValue;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const DSH_ADAPTER_VERSION: &str = "dsh-adapter-1d-v1";
pub const DSH_UPSTREAM_SNAPSHOT: &str = "4b399c39a6d1479cd84ca591b4d7c88e24d38a96";
const DSH_COMMANDS_MAP_JSON: &str = include_str!("../../resources/dsh_commands_4b399c3.json");

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StaticCommandMapFile {
    rule_ref: String,
    commands: Vec<StaticCommandDef>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StaticCommandDef {
    package_name: String,
    command: String,
    summary: String,
    source_evidence: String,
}

#[derive(Debug, Clone)]
struct ComposedPluginRow {
    id: String,
    name: String,
    config: JsonValue,
    source_layer: String,
    locator: String,
    overridden_layers: Vec<String>,
}

#[derive(Debug, Default)]
struct ProfileComposition {
    profile: String,
    declared_bundles: Vec<String>,
    bundle_versions: BTreeMap<String, Option<String>>,
    bundle_present_files: BTreeSet<String>,
    bundle_external_refs: BTreeMap<String, String>,
    rows: BTreeMap<String, ComposedPluginRow>,
    any_profile_or_patch_present: bool,
    any_patch_error: bool,
    has_dynamic_expression: bool,
}

/// Scan all five DeepSeek Harness extension types strictly inside `reader`'s authorized root.
pub fn scan_deepseek_harness(reader: &RestrictedReader, ctx: &AdapterContext) -> AdapterOutput {
    let mut records = Vec::new();
    let mut coverage = Vec::new();
    let mut diagnostics = Vec::new();

    let profile = if ctx.profile.trim().is_empty() {
        "default".to_string()
    } else {
        ctx.profile.trim().to_string()
    };
    let host_version = ctx
        .host_version_hint
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "unknown (snapshot:4b399c3)".to_string());

    // Check legacy `settings.yaml` strictly as a read-only clue (NEVER migrate or execute).
    check_legacy_settings_yaml(reader, ctx, &mut diagnostics);

    // 1. Skills (`.dsh/skills`, `.agents/skills`, `skills` — supports `<name>/SKILL.md` AND flat `<name>.md`)
    let skills_cov = scan_skills(reader, ctx, &profile, &mut records, &mut diagnostics);
    coverage.push(skills_cov);

    // 2. Compose ordered Cordis layers for the selected profile:
    //    bundle patches -> profile/cordis.patch.yml -> home/cordis.patch.yml
    let comp = compose_profile_layers(reader, ctx, &profile, &mut diagnostics);

    // 3. MCP (static `@deepseek-ai/dsh-mcp-client` & `dsh-mcp-manager` `config.servers`)
    let mcp_cov = emit_mcp_records(&comp, ctx, &mut records);
    coverage.push(mcp_cov);

    // 4. Plugins (declared `dsh.profile.bundles` + static Cordis rows; excludes plain npm dependencies)
    let plugins_cov = emit_plugin_records(&comp, ctx, &mut records);
    coverage.push(plugins_cov);

    // 5. Agents (static `@deepseek-ai/dsh-agent-preset` `config.id`; never guesses `agents/` dir)
    let agents_cov = emit_agent_preset_records(&comp, ctx, &mut records);
    coverage.push(agents_cov);

    // 6. Commands (versioned static command table + runtime non-enumerable notice)
    let commands_cov =
        emit_command_records(&comp, ctx, &host_version, &mut records, &mut diagnostics);
    coverage.push(commands_cov);

    records.sort_by(|a, b| {
        (a.kind.as_str(), &a.locator, &a.native_key).cmp(&(
            b.kind.as_str(),
            &b.locator,
            &b.native_key,
        ))
    });

    AdapterOutput {
        tool: ToolId::DeepseekHarness,
        adapter_version: DSH_ADAPTER_VERSION.to_string(),
        host_version,
        records,
        coverage,
        diagnostics,
    }
}

fn check_legacy_settings_yaml(
    reader: &RestrictedReader,
    ctx: &AdapterContext,
    diagnostics: &mut Vec<AdapterDiagnostic>,
) {
    for rel in ["settings.yaml", ".dsh/settings.yaml"] {
        if reader.root().canonical_path.join(rel).is_file() {
            diagnostics.push(AdapterDiagnostic {
                kind: ExtensionKind::Mcp,
                scope: ctx.scope,
                locator: rel.to_string(),
                code: "LEGACY_SETTINGS_YAML_CLUE".to_string(),
                message: "检测到旧版 settings.yaml，仅作只读布局线索保留，严禁触发迁移或执行。"
                    .to_string(),
                retryable: false,
            });
        }
    }
}

#[derive(Default)]
struct DshFrontmatter {
    name: Option<String>,
    description: Option<String>,
    user_invocable: Option<bool>,
    disable_model_invocation: Option<bool>,
}

fn parse_frontmatter(text: &str) -> DshFrontmatter {
    let mut lines = text.lines();
    let Some(first) = lines.next() else {
        return DshFrontmatter::default();
    };
    if first.trim() != "---" {
        return DshFrontmatter::default();
    }
    let mut out = DshFrontmatter::default();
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
                "disable-model-invocation" | "disable_model_invocation"
                    if out.disable_model_invocation.is_none() =>
                {
                    if val.eq_ignore_ascii_case("true") {
                        out.disable_model_invocation = Some(true);
                    } else if val.eq_ignore_ascii_case("false") {
                        out.disable_model_invocation = Some(false);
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

fn scan_skills(
    reader: &RestrictedReader,
    ctx: &AdapterContext,
    profile: &str,
    records: &mut Vec<AdapterRecord>,
    diagnostics: &mut Vec<AdapterDiagnostic>,
) -> CoverageCell {
    let candidate_dirs: Vec<PathBuf> = match ctx.scope {
        AdapterScope::Global => vec![
            PathBuf::from(".dsh").join("skills"),
            PathBuf::from("skills"),
            PathBuf::from(ctx.shared_agents_rel.as_deref().unwrap_or(".agents")).join("skills"),
        ],
        AdapterScope::Project => vec![
            PathBuf::from(".dsh").join("skills"),
            PathBuf::from(".agents").join("skills"),
        ],
    };

    let mut any_entry_present = false;
    let mut any_error = false;
    let mut found = 0usize;
    let mut seen_locators: BTreeSet<String> = BTreeSet::new();

    for dir_rel in candidate_dirs {
        let abs = reader.root().canonical_path.join(&dir_rel);
        if !abs.is_dir() {
            continue;
        }
        any_entry_present = true;

        // Per DSH `docs/subsystems/skills.md`: one-level `<name>/SKILL.md` OR flat `<name>.md`.
        let Ok(entries) = fs::read_dir(&abs) else {
            any_error = true;
            continue;
        };

        for entry in entries.flatten() {
            let p = entry.path();
            let skill_file_rel = if p.is_dir() && p.join("SKILL.md").is_file() {
                dir_rel.join(entry.file_name()).join("SKILL.md")
            } else if p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("md"))
            {
                dir_rel.join(entry.file_name())
            } else {
                continue;
            };

            match reader.read_file_text(&skill_file_rel, FileReadClass::PlainDocument) {
                Ok((text, out)) => {
                    if !seen_locators.insert(out.relative_locator.clone()) {
                        continue;
                    }
                    let fm = parse_frontmatter(&text);
                    let fallback_name = if skill_file_rel
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.eq_ignore_ascii_case("SKILL.md"))
                    {
                        skill_file_rel
                            .parent()
                            .and_then(|d| d.file_name())
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| "unknown".to_string())
                    } else {
                        skill_file_rel
                            .file_stem()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| "unknown".to_string())
                    };

                    let name = fm.name.unwrap_or(fallback_name);
                    let summary = fm.description.unwrap_or_else(|| first_body_line(&text));
                    let user_invocable = fm.user_invocable.unwrap_or(true);
                    let disable_model = fm.disable_model_invocation.unwrap_or(false);

                    let mut evidence = vec![AdapterEvidence {
                        origin: "dsh_skill_md".to_string(),
                        reference: out.relative_locator.clone(),
                    }];
                    if !user_invocable {
                        evidence.push(AdapterEvidence {
                            origin: "invocation_restriction".to_string(),
                            reference: "user-invocable: false".to_string(),
                        });
                    }
                    if disable_model {
                        evidence.push(AdapterEvidence {
                            origin: "invocation_restriction".to_string(),
                            reference: "disable-model-invocation: true".to_string(),
                        });
                    }

                    // Until Windows DSH release surface syntax is verified, provide safe guidance prompt only.
                    let actions = vec![AdapterAction {
                        kind: ActionKind::Prompt,
                        surface: "deepseek_harness".to_string(),
                        text: format!("请在当前 DeepSeek Harness 会话中使用技能 {name} 协助处理任务。"),
                        basis: "基于 DSH 4b399c3 静态 Skill 证据；快捷语法待 Windows 发行版核验，仅提供引导提示词"
                            .to_string(),
                        rule_ref: "dsh_skill_prompt_v1".to_string(),
                        copyable: true,
                    }];

                    records.push(AdapterRecord {
                        tool: ToolId::DeepseekHarness,
                        scope: ctx.scope,
                        scope_detail: Some(format!("profile:{profile}")),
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
                        compatibility_entry: false,
                        effective_pending_verification: true,
                        external_reference: None,
                        extra_grant_root_ids: Vec::new(),
                        evidence,
                        actions,
                        contains: Vec::new(),
                    });
                    found += 1;
                }
                Err(e) => {
                    any_error = true;
                    diagnostics.push(AdapterDiagnostic {
                        kind: ExtensionKind::Skill,
                        scope: ctx.scope,
                        locator: skill_file_rel.to_string_lossy().replace('\\', "/"),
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
    } else if !any_entry_present {
        CoverageCell {
            kind: ExtensionKind::Skill,
            scope: ctx.scope,
            coverage: CoverageStatus::NoStaticEntry,
            found_count: None,
            diagnostic_code: None,
            note: Some("未发现 .dsh/skills 或 .agents/skills 目录。".to_string()),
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

/// Detect dynamic Cordis/YAML expressions that must NEVER be evaluated statically.
fn contains_dynamic_expression(raw_yaml: &str) -> bool {
    raw_yaml.contains("${{")
        || raw_yaml
            .lines()
            .any(|l| l.contains("!expr") || l.contains("!js") || l.contains("!eval"))
}

fn apply_cordis_patch_layer(
    reader: &RestrictedReader,
    ctx: &AdapterContext,
    rel_path: &Path,
    layer_name: &str,
    comp: &mut ProfileComposition,
    diagnostics: &mut Vec<AdapterDiagnostic>,
) {
    if !reader.root().canonical_path.join(rel_path).is_file() {
        return;
    }
    comp.any_profile_or_patch_present = true;

    let (text, out) = match reader.read_file_text(rel_path, FileReadClass::StructuredConfig) {
        Ok(v) => v,
        Err(e) => {
            comp.any_patch_error = true;
            diagnostics.push(AdapterDiagnostic {
                kind: ExtensionKind::Plugin,
                scope: ctx.scope,
                locator: rel_path.to_string_lossy().replace('\\', "/"),
                code: e.code.to_string(),
                message: e.message,
                retryable: e.retryable,
            });
            return;
        }
    };

    if contains_dynamic_expression(&text) {
        comp.has_dynamic_expression = true;
        diagnostics.push(AdapterDiagnostic {
            kind: ExtensionKind::Plugin,
            scope: ctx.scope,
            locator: out.relative_locator.clone(),
            code: "DYNAMIC_EXPRESSION_NOT_EVALUATED".to_string(),
            message: format!("层 {layer_name} 含动态表达式或自定义 YAML 标签，静态解析不求值。"),
            retryable: false,
        });
    }

    let yaml_val: JsonValue = match serde_yaml_ng::from_str(&text) {
        Ok(v) => v,
        Err(_) => {
            comp.any_patch_error = true;
            diagnostics.push(AdapterDiagnostic {
                kind: ExtensionKind::Plugin,
                scope: ctx.scope,
                locator: out.relative_locator,
                code: "FORMAT_UNKNOWN".to_string(),
                message: format!("Cordis patch ({layer_name}) YAML 格式损坏（正文已脱敏）。"),
                retryable: false,
            });
            return;
        }
    };

    let Some(plugins) = yaml_val.get("plugins").and_then(|v| v.as_array()) else {
        return;
    };

    for row in plugins {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let Some(row_id) = obj.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let plugin_name = obj
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let config = obj
            .get("config")
            .cloned()
            .unwrap_or_else(|| JsonValue::Object(serde_json::Map::new()));
        let locator = format!("{}#plugins[id={row_id}]", out.relative_locator);

        // Upstream Cordis rule: same row `id` in a later layer replaces `config` wholesale!
        if let Some(existing) = comp.rows.get_mut(row_id) {
            let prev_layer = existing.source_layer.clone();
            existing.overridden_layers.push(prev_layer);
            if !plugin_name.is_empty() {
                existing.name = plugin_name;
            }
            existing.config = config;
            existing.source_layer = layer_name.to_string();
            existing.locator = locator;
        } else {
            comp.rows.insert(
                row_id.to_string(),
                ComposedPluginRow {
                    id: row_id.to_string(),
                    name: plugin_name,
                    config,
                    source_layer: layer_name.to_string(),
                    locator,
                    overridden_layers: Vec::new(),
                },
            );
        }
    }
}

fn compose_profile_layers(
    reader: &RestrictedReader,
    ctx: &AdapterContext,
    profile: &str,
    diagnostics: &mut Vec<AdapterDiagnostic>,
) -> ProfileComposition {
    let mut comp = ProfileComposition {
        profile: profile.to_string(),
        ..Default::default()
    };

    // Locate profile dir (`profiles/<profile>` or `.dsh/profiles/<profile>`).
    let profile_dir_rel = if reader
        .root()
        .canonical_path
        .join("profiles")
        .join(profile)
        .is_dir()
    {
        PathBuf::from("profiles").join(profile)
    } else {
        PathBuf::from(".dsh").join("profiles").join(profile)
    };

    let pkg_rel = profile_dir_rel.join("package.json");
    if reader.root().canonical_path.join(&pkg_rel).is_file() {
        comp.any_profile_or_patch_present = true;
        match reader.read_file_text(&pkg_rel, FileReadClass::StructuredConfig) {
            Ok((text, out)) => match serde_json::from_str::<JsonValue>(&text) {
                Ok(json) => {
                    let deps = json.get("dependencies").and_then(|v| v.as_object());
                    if let Some(bundles) = json
                        .get("dsh")
                        .and_then(|d| d.get("profile"))
                        .and_then(|p| p.get("bundles"))
                        .and_then(|b| b.as_array())
                    {
                        for b in bundles {
                            let Some(bundle_name) = b.as_str() else {
                                continue;
                            };
                            comp.declared_bundles.push(bundle_name.to_string());

                            // Only follow explicitly declared bundle `file:...` paths strictly inside authorized root.
                            if let Some(spec) = deps
                                .and_then(|d| d.get(bundle_name))
                                .and_then(|v| v.as_str())
                                && let Some(rel_spec) = spec.strip_prefix("file:")
                            {
                                let candidate_abs = reader
                                    .root()
                                    .canonical_path
                                    .join(&profile_dir_rel)
                                    .join(rel_spec);
                                if let Ok(canon) = fs::canonicalize(&candidate_abs) {
                                    let key = path_to_canonical_key(&canon);
                                    if is_key_within_root(&key, &reader.root().canonical_key) {
                                        let bundle_rel = PathBuf::from(
                                            key.strip_prefix(&reader.root().canonical_key)
                                                .unwrap_or("")
                                                .trim_start_matches('/'),
                                        );
                                        comp.bundle_present_files.insert(bundle_name.to_string());
                                        let b_pkg_rel = bundle_rel.join("package.json");
                                        if let Ok((b_text, _)) = reader.read_file_text(
                                            &b_pkg_rel,
                                            FileReadClass::StructuredConfig,
                                        ) && let Ok(b_json) =
                                            serde_json::from_str::<JsonValue>(&b_text)
                                        {
                                            let b_ver = b_json
                                                .get("version")
                                                .and_then(|v| v.as_str())
                                                .map(|s| s.to_string());
                                            comp.bundle_versions
                                                .insert(bundle_name.to_string(), b_ver);

                                            if let Some(patch_str) = b_json
                                                .get("dsh")
                                                .and_then(|d| d.get("bundle"))
                                                .and_then(|b| b.get("patch"))
                                                .and_then(|p| p.as_str())
                                            {
                                                let patch_rel = bundle_rel.join(patch_str);
                                                apply_cordis_patch_layer(
                                                    reader,
                                                    ctx,
                                                    &patch_rel,
                                                    &format!("bundle:{bundle_name}"),
                                                    &mut comp,
                                                    diagnostics,
                                                );
                                            }
                                        }
                                    } else {
                                        comp.bundle_external_refs
                                            .insert(bundle_name.to_string(), rel_spec.to_string());
                                        diagnostics.push(AdapterDiagnostic {
                                            kind: ExtensionKind::Plugin,
                                            scope: ctx.scope,
                                            locator: out.relative_locator.clone(),
                                            code: "EXTERNAL_BUNDLE_NOT_AUTHORIZED".to_string(),
                                            message: format!(
                                                "Bundle '{bundle_name}' 指向授权范围外，不予读取。"
                                            ),
                                            retryable: false,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
                Err(_) => {
                    comp.any_patch_error = true;
                    diagnostics.push(AdapterDiagnostic {
                        kind: ExtensionKind::Plugin,
                        scope: ctx.scope,
                        locator: out.relative_locator,
                        code: "FORMAT_UNKNOWN".to_string(),
                        message: "profile package.json is not valid JSON.".to_string(),
                        retryable: false,
                    });
                }
            },
            Err(e) => {
                comp.any_patch_error = true;
                diagnostics.push(AdapterDiagnostic {
                    kind: ExtensionKind::Plugin,
                    scope: ctx.scope,
                    locator: pkg_rel.to_string_lossy().replace('\\', "/"),
                    code: e.code.to_string(),
                    message: e.message,
                    retryable: e.retryable,
                });
            }
        }
    }

    // Layer 2: profile `cordis.patch.yml`
    apply_cordis_patch_layer(
        reader,
        ctx,
        &profile_dir_rel.join("cordis.patch.yml"),
        &format!("profile:{profile}"),
        &mut comp,
        diagnostics,
    );

    // Layer 3: home `cordis.patch.yml` (either `<root>/cordis.patch.yml` or `<root>/.dsh/cordis.patch.yml`)
    apply_cordis_patch_layer(
        reader,
        ctx,
        Path::new("cordis.patch.yml"),
        "home",
        &mut comp,
        diagnostics,
    );
    apply_cordis_patch_layer(
        reader,
        ctx,
        &PathBuf::from(".dsh").join("cordis.patch.yml"),
        "home",
        &mut comp,
        diagnostics,
    );

    comp
}

fn build_layer_evidence(row: &ComposedPluginRow) -> Vec<AdapterEvidence> {
    let mut ev = vec![AdapterEvidence {
        origin: "dsh_cordis_patch".to_string(),
        reference: format!("{} (layer={})", row.locator, row.source_layer),
    }];
    if !row.overridden_layers.is_empty() {
        ev.push(AdapterEvidence {
            origin: "dsh_layer_override".to_string(),
            reference: format!(
                "config 由层 {} 覆盖自 [{}]",
                row.source_layer,
                row.overridden_layers.join(" -> ")
            ),
        });
    }
    ev
}

fn infer_dsh_mcp_transport(obj: &serde_json::Map<String, JsonValue>) -> String {
    if let Some(t) = obj.get("transport").and_then(|v| v.as_str()) {
        return t.to_ascii_lowercase();
    }
    if let Some(t) = obj.get("type").and_then(|v| v.as_str()) {
        return t.to_ascii_lowercase();
    }
    if obj.contains_key("url") {
        "http".to_string()
    } else if obj.contains_key("command") {
        "stdio".to_string()
    } else {
        "unknown".to_string()
    }
}

fn infer_dsh_enabled(obj: &serde_json::Map<String, JsonValue>) -> EnabledState {
    match obj.get("enabled").and_then(|v| v.as_bool()) {
        Some(true) => EnabledState::Yes,
        Some(false) => EnabledState::No,
        None => EnabledState::Unknown,
    }
}

fn emit_mcp_records(
    comp: &ProfileComposition,
    ctx: &AdapterContext,
    records: &mut Vec<AdapterRecord>,
) -> CoverageCell {
    let mut found = 0usize;

    for row in comp.rows.values() {
        if row.name == "@deepseek-ai/dsh-mcp-client" {
            let Some(cfg) = row.config.as_object() else {
                continue;
            };
            let transport = infer_dsh_mcp_transport(cfg);
            let enabled = infer_dsh_enabled(cfg);
            records.push(AdapterRecord {
                tool: ToolId::DeepseekHarness,
                scope: ctx.scope,
                scope_detail: Some(format!("profile:{}", comp.profile)),
                kind: ExtensionKind::Mcp,
                native_key: row.id.clone(),
                locator: row.locator.clone(),
                name: row.id.clone(),
                summary: format!(
                    "DSH 静态 MCP 客户端声明（profile：{}，传输：{transport}）。",
                    comp.profile
                ),
                version: None,
                presence: Presence::Declared,
                enabled,
                transport: Some(transport),
                legacy_deprecated: false,
                compatibility_entry: false,
                effective_pending_verification: true,
                external_reference: None,
                extra_grant_root_ids: Vec::new(),
                evidence: build_layer_evidence(row),
                actions: Vec::new(),
                contains: Vec::new(),
            });
            found += 1;
        } else if row.name == "@deepseek-ai/dsh-mcp-manager"
            && let Some(servers) = row
                .config
                .as_object()
                .and_then(|c| c.get("servers"))
                .and_then(|s| s.as_object())
        {
            for (srv_key, srv_val) in servers {
                let Some(srv_obj) = srv_val.as_object() else {
                    continue;
                };
                let transport = infer_dsh_mcp_transport(srv_obj);
                let enabled = infer_dsh_enabled(srv_obj);
                records.push(AdapterRecord {
                    tool: ToolId::DeepseekHarness,
                    scope: ctx.scope,
                    scope_detail: Some(format!("profile:{}", comp.profile)),
                    kind: ExtensionKind::Mcp,
                    native_key: srv_key.clone(),
                    locator: format!("{}.config.servers.{srv_key}", row.locator),
                    name: srv_key.clone(),
                    summary: format!(
                        "DSH MCP Manager 静态服务器（profile：{}，传输：{transport}）。",
                        comp.profile
                    ),
                    version: None,
                    presence: Presence::Declared,
                    enabled,
                    transport: Some(transport),
                    legacy_deprecated: false,
                    compatibility_entry: false,
                    effective_pending_verification: true,
                    external_reference: None,
                    extra_grant_root_ids: Vec::new(),
                    evidence: build_layer_evidence(row),
                    actions: Vec::new(),
                    contains: Vec::new(),
                });
                found += 1;
            }
        }
    }

    if comp.any_patch_error {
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
            note: Some("存在损坏的 Cordis patch，无法确认完整 MCP 列表（不可填 0）。".to_string()),
        }
    } else if !comp.any_profile_or_patch_present {
        CoverageCell {
            kind: ExtensionKind::Mcp,
            scope: ctx.scope,
            coverage: CoverageStatus::NoStaticEntry,
            found_count: None,
            diagnostic_code: None,
            note: Some("未发现所选 profile 的 Cordis patch。".to_string()),
        }
    } else {
        CoverageCell {
            kind: ExtensionKind::Mcp,
            scope: ctx.scope,
            coverage: CoverageStatus::PartiallyVisible,
            found_count: Some(found),
            diagnostic_code: None,
            note: Some(
                "仅可见静态 Cordis MCP 声明；其他插件运行时注册的服务器静态不可见。".to_string(),
            ),
        }
    }
}

fn emit_plugin_records(
    comp: &ProfileComposition,
    ctx: &AdapterContext,
    records: &mut Vec<AdapterRecord>,
) -> CoverageCell {
    let mut found = 0usize;

    for bundle_name in &comp.declared_bundles {
        let has_files = comp.bundle_present_files.contains(bundle_name);
        let ext_ref = comp.bundle_external_refs.get(bundle_name).cloned();
        let version = comp.bundle_versions.get(bundle_name).cloned().flatten();

        records.push(AdapterRecord {
            tool: ToolId::DeepseekHarness,
            scope: ctx.scope,
            scope_detail: Some(format!("profile:{}", comp.profile)),
            kind: ExtensionKind::Plugin,
            native_key: bundle_name.clone(),
            locator: format!("profiles/{}/package.json#dsh.profile.bundles", comp.profile),
            name: bundle_name.clone(),
            summary: if has_files {
                format!(
                    "profile {} 已声明且在授权内存在实物的 DSH Bundle。",
                    comp.profile
                )
            } else if ext_ref.is_some() {
                "profile 已声明该 Bundle，但路径指向授权范围外（外部引用）。".to_string()
            } else {
                format!(
                    "profile {} 中声明的 DSH Bundle（实物包待确认）。",
                    comp.profile
                )
            },
            version,
            presence: if has_files {
                Presence::Files
            } else {
                Presence::Declared
            },
            enabled: EnabledState::Yes,
            transport: None,
            legacy_deprecated: false,
            compatibility_entry: false,
            effective_pending_verification: !has_files || comp.has_dynamic_expression,
            external_reference: ext_ref,
            extra_grant_root_ids: Vec::new(),
            evidence: vec![AdapterEvidence {
                origin: "dsh_profile_bundles".to_string(),
                reference: format!(
                    "profiles/{}/package.json#dsh.profile.bundles[{bundle_name}]",
                    comp.profile
                ),
            }],
            actions: Vec::new(),
            contains: Vec::new(),
        });
        found += 1;
    }

    if comp.any_patch_error {
        CoverageCell {
            kind: ExtensionKind::Plugin,
            scope: ctx.scope,
            coverage: if found > 0 {
                CoverageStatus::PartiallyVisible
            } else {
                CoverageStatus::Failed
            },
            found_count: None,
            diagnostic_code: Some("FORMAT_UNKNOWN".to_string()),
            note: Some("部分 profile/patch 损坏，不将未知计为 0。".to_string()),
        }
    } else if !comp.any_profile_or_patch_present {
        CoverageCell {
            kind: ExtensionKind::Plugin,
            scope: ctx.scope,
            coverage: CoverageStatus::NoStaticEntry,
            found_count: None,
            diagnostic_code: None,
            note: None,
        }
    } else {
        CoverageCell {
            kind: ExtensionKind::Plugin,
            scope: ctx.scope,
            coverage: CoverageStatus::PartiallyVisible,
            found_count: Some(found),
            diagnostic_code: None,
            note: Some(
                "启动时临时 --patch 参数与动态表达式静态不可见；普通 npm 依赖不计入插件。"
                    .to_string(),
            ),
        }
    }
}

fn emit_agent_preset_records(
    comp: &ProfileComposition,
    ctx: &AdapterContext,
    records: &mut Vec<AdapterRecord>,
) -> CoverageCell {
    let mut found = 0usize;

    for row in comp.rows.values() {
        if row.name != "@deepseek-ai/dsh-agent-preset" {
            continue;
        }
        let Some(cfg) = row.config.as_object() else {
            continue;
        };
        let Some(preset_id) = cfg
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let desc = cfg
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("DeepSeek Harness 静态 Agent 预设。")
            .to_string();

        records.push(AdapterRecord {
            tool: ToolId::DeepseekHarness,
            scope: ctx.scope,
            scope_detail: Some(format!("profile:{}", comp.profile)),
            kind: ExtensionKind::Agent,
            native_key: preset_id.to_string(),
            locator: row.locator.clone(),
            name: preset_id.to_string(),
            summary: desc,
            version: None,
            presence: Presence::Declared,
            enabled: EnabledState::Unknown,
            transport: None,
            legacy_deprecated: false,
            compatibility_entry: false,
            effective_pending_verification: true,
            external_reference: None,
            extra_grant_root_ids: Vec::new(),
            evidence: build_layer_evidence(row),
            actions: vec![AdapterAction {
                kind: ActionKind::Prompt,
                surface: "deepseek_harness".to_string(),
                text: format!("请在 DeepSeek Harness 中切换到预设 {preset_id} 执行当前任务。"),
                basis: "基于 @deepseek-ai/dsh-agent-preset 静态声明".to_string(),
                rule_ref: "dsh_agent_preset_prompt_v1".to_string(),
                copyable: true,
            }],
            contains: Vec::new(),
        });
        found += 1;
    }

    if comp.any_patch_error {
        CoverageCell {
            kind: ExtensionKind::Agent,
            scope: ctx.scope,
            coverage: if found > 0 {
                CoverageStatus::PartiallyVisible
            } else {
                CoverageStatus::Failed
            },
            found_count: None,
            diagnostic_code: Some("FORMAT_UNKNOWN".to_string()),
            note: None,
        }
    } else if !comp.any_profile_or_patch_present {
        CoverageCell {
            kind: ExtensionKind::Agent,
            scope: ctx.scope,
            coverage: CoverageStatus::NoStaticEntry,
            found_count: None,
            diagnostic_code: None,
            note: None,
        }
    } else {
        CoverageCell {
            kind: ExtensionKind::Agent,
            scope: ctx.scope,
            coverage: CoverageStatus::PartiallyVisible,
            found_count: Some(found),
            diagnostic_code: None,
            note: Some(
                "仅索引静态 @deepseek-ai/dsh-agent-preset 声明；会话实例与运行时代理不计入。"
                    .to_string(),
            ),
        }
    }
}

fn emit_command_records(
    comp: &ProfileComposition,
    ctx: &AdapterContext,
    host_version: &str,
    records: &mut Vec<AdapterRecord>,
    diagnostics: &mut Vec<AdapterDiagnostic>,
) -> CoverageCell {
    let map_file: StaticCommandMapFile = serde_json::from_str(DSH_COMMANDS_MAP_JSON)
        .expect("embedded dsh_commands_4b399c3.json must be valid");
    let mut pkg_to_cmd: BTreeMap<&str, &StaticCommandDef> = BTreeMap::new();
    for def in &map_file.commands {
        pkg_to_cmd.insert(def.package_name.as_str(), def);
    }

    let mut candidate_packages: BTreeSet<String> = BTreeSet::new();
    for b in &comp.declared_bundles {
        candidate_packages.insert(b.clone());
    }
    for row in comp.rows.values() {
        if !row.name.is_empty() {
            candidate_packages.insert(row.name.clone());
        }
    }

    let mut found = 0usize;
    let mut runtime_only_plugins = Vec::new();
    let host_verified = host_version.to_ascii_lowercase().contains("dsh-");

    for pkg in candidate_packages {
        if let Some(def) = pkg_to_cmd.get(pkg.as_str()) {
            let mut actions = Vec::new();
            if host_verified {
                actions.push(AdapterAction {
                    kind: ActionKind::HostInput,
                    surface: "deepseek_harness".to_string(),
                    text: def.command.clone(),
                    basis: format!(
                        "随插件 {} 提供（{}）",
                        def.package_name, def.source_evidence
                    ),
                    rule_ref: map_file.rule_ref.clone(),
                    copyable: true,
                });
            }

            records.push(AdapterRecord {
                tool: ToolId::DeepseekHarness,
                scope: ctx.scope,
                scope_detail: Some(format!("profile:{}", comp.profile)),
                kind: ExtensionKind::Command,
                native_key: def.command.clone(),
                locator: format!(
                    "profiles/{}/package.json#dsh.profile.bundles[{}]",
                    comp.profile, def.package_name
                ),
                name: def.command.clone(),
                summary: def.summary.clone(),
                version: None,
                presence: Presence::Declared,
                enabled: EnabledState::Unknown,
                transport: None,
                legacy_deprecated: false,
                compatibility_entry: false,
                effective_pending_verification: !host_verified,
                external_reference: None,
                extra_grant_root_ids: Vec::new(),
                evidence: vec![
                    AdapterEvidence {
                        origin: "dsh_profile_declaration".to_string(),
                        reference: format!("profile:{} 声明 {}", comp.profile, def.package_name),
                    },
                    AdapterEvidence {
                        origin: "dsh_static_command_registry_map".to_string(),
                        reference: def.source_evidence.clone(),
                    },
                ],
                actions,
                contains: Vec::new(),
            });
            found += 1;
        } else if !pkg.starts_with("@deepseek-ai/dsh-mcp-")
            && pkg != "@deepseek-ai/dsh-agent-preset"
        {
            // Never infer slash command from package name! Record runtime-only non-enumerable notice.
            runtime_only_plugins.push(pkg);
        }
    }

    if !runtime_only_plugins.is_empty() {
        diagnostics.push(AdapterDiagnostic {
            kind: ExtensionKind::Command,
            scope: ctx.scope,
            locator: format!("profiles/{}/package.json", comp.profile),
            code: "RUNTIME_COMMANDS_NON_ENUMERABLE".to_string(),
            message: format!(
                "插件 [{}] 的命令若仅在运行时注册则静态不可枚举，严禁凭包名拼接斜杠命令。",
                runtime_only_plugins.join(", ")
            ),
            retryable: false,
        });
    }

    if comp.any_patch_error {
        CoverageCell {
            kind: ExtensionKind::Command,
            scope: ctx.scope,
            coverage: if found > 0 {
                CoverageStatus::PartiallyVisible
            } else {
                CoverageStatus::Failed
            },
            found_count: None,
            diagnostic_code: Some("FORMAT_UNKNOWN".to_string()),
            note: None,
        }
    } else if !comp.any_profile_or_patch_present {
        CoverageCell {
            kind: ExtensionKind::Command,
            scope: ctx.scope,
            coverage: CoverageStatus::NoStaticEntry,
            found_count: None,
            diagnostic_code: None,
            note: None,
        }
    } else {
        CoverageCell {
            kind: ExtensionKind::Command,
            scope: ctx.scope,
            coverage: CoverageStatus::PartiallyVisible,
            found_count: Some(found),
            diagnostic_code: None,
            note: Some(
                "基于 4b399c3 静态命令对应表；纯运行时第三方命令标为静态不可枚举。".to_string(),
            ),
        }
    }
}
