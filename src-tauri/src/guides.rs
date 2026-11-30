//! T10b: Two-level guide generator & text sanitizer (Ch.15 & Ch.22).
//!
//! Distinguishes original excerpts (`原文摘录`), local rules (`本地规则`), and Chinese templates (`中文模板`).
//! Filters control characters, bidirectional overrides, and suspected token/secret patterns.

use crate::adapters::AdapterRecord;
use crate::catalog::db::{ActionInput, EvidenceInput, GuideSectionInput};
use crate::model::{ActionKind, EnabledState, ExtensionKind, ToolId};

pub const GUIDE_RULES_VERSION: &str = "guides-v1";

/// Remove control chars, bidi overrides, and redact suspected inline secret tokens.
pub fn sanitize_display_text(input: &str) -> String {
    let cleaned: String = input
        .chars()
        .filter(|&c| {
            let is_ctrl = c.is_control() && !matches!(c, '\n' | '\t');
            let is_bidi = matches!(
                c,
                '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}'
            );
            !is_ctrl && !is_bidi
        })
        .collect();

    // Redact common bearer/API key prefixes if ever encountered in summaries or excerpts.
    let mut out = cleaned;
    for prefix in ["sk-", "ghp_", "Bearer ", "xoxb-"] {
        if out.contains(prefix) {
            out = out.replace(prefix, "[REDACTED]-");
        }
    }
    out.trim().to_string()
}

fn tool_display_name(tool: ToolId) -> &'static str {
    match tool {
        ToolId::Codex => "Codex",
        ToolId::ClaudeCode => "Claude Code",
        ToolId::DeepseekHarness => "DeepSeek Harness",
    }
}

fn kind_display_name(kind: ExtensionKind) -> &'static str {
    match kind {
        ExtensionKind::Skill => "Skill 技能",
        ExtensionKind::Mcp => "MCP 服务器",
        ExtensionKind::Plugin => "Plugin 插件",
        ExtensionKind::Agent => "Agent 子代理",
        ExtensionKind::Command => "Command 命令",
    }
}

pub struct GeneratedGuide {
    pub summary: String,
    pub evidence: Vec<EvidenceInput>,
    pub sections: Vec<GuideSectionInput>,
    pub actions: Vec<ActionInput>,
}

/// Build sanitized summary, two-level guide sections, evidence list, and safe actions.
pub fn generate_guide(record: &AdapterRecord) -> GeneratedGuide {
    let tool_name = tool_display_name(record.tool);
    let kind_name = kind_display_name(record.kind);
    let scope_label = record
        .scope_detail
        .as_deref()
        .unwrap_or(record.scope.as_str());

    let raw_summary = sanitize_display_text(&record.summary);
    let summary = if raw_summary.is_empty() {
        format!(
            "这是在 {tool_name}（{scope_label}）中发现的 {kind_name}，具体用途待查看本地来源文档。"
        )
    } else {
        raw_summary.clone()
    };

    let mut evidence: Vec<EvidenceInput> = record
        .evidence
        .iter()
        .map(|e| EvidenceInput {
            origin: e.origin.clone(),
            reference: sanitize_display_text(&e.reference),
        })
        .collect();

    if evidence.is_empty() {
        evidence.push(EvidenceInput {
            origin: "local_source".to_string(),
            reference: sanitize_display_text(&record.locator),
        });
    }

    let template_ev_idx = evidence.len();
    evidence.push(EvidenceInput {
        origin: "中文模板".to_string(),
        reference: format!("{GUIDE_RULES_VERSION}:{kind_name}"),
    });

    let mut sections = Vec::new();

    // Section 0: Overview (Quick Panel + Detail)
    sections.push(GuideSectionInput {
        position: 0,
        title: "用途与来源（中文模板）".to_string(),
        body: format!(
            "宿主：{tool_name}｜类型：{kind_name}｜范围：{scope_label}\n来源位置：{}\n摘要：{summary}",
            sanitize_display_text(&record.locator)
        ),
        evidence_index: 0,
    });

    // Section 1: Conditions, limitations & placeholders
    let mut conditions = Vec::new();
    if record.enabled == EnabledState::No {
        conditions.push("当前配置显式停用（enabled = no），已隐藏直接调用动作。".to_string());
    }
    if record.legacy_deprecated {
        conditions.push("属于旧版已弃用入口，目标宿主版本支持状态待验证。".to_string());
    }
    if record.compatibility_entry {
        conditions.push("来自兼容入口，当前宿主是否采纳待验证。".to_string());
    }
    if record.effective_pending_verification {
        conditions.push("生效状态或宿主版本尚未完全核验，请以宿主内实际可见结果为准。".to_string());
    }
    if let Some(ext) = &record.external_reference {
        conditions.push(format!(
            "外部引用路径（未在当前授权根内读取）：{}",
            sanitize_display_text(ext)
        ));
    }
    if conditions.is_empty() {
        conditions
            .push("可在离线状态下查看说明，具体调用请在对应宿主界面手工粘贴确认。".to_string());
    }

    sections.push(GuideSectionInput {
        position: 1,
        title: "前置条件与限制（本地规则）".to_string(),
        body: conditions.join("\n"),
        evidence_index: template_ev_idx,
    });

    // Section 2: Invocation steps or safe prompt fallback
    let mut actions: Vec<ActionInput> = record
        .actions
        .iter()
        .map(|a| {
            let safe_text = sanitize_display_text(&a.text);
            let is_single_line = !safe_text.contains('\n') && !safe_text.contains('\r');
            let allow_copy = a.copyable
                && is_single_line
                && record.enabled != EnabledState::No
                && !record.legacy_deprecated;
            ActionInput {
                kind: a.kind,
                surface: a.surface.clone(),
                text: safe_text,
                evidence_index: 0,
                rule_ref: a.rule_ref.clone(),
                copyable: allow_copy,
            }
        })
        .collect();

    if actions.is_empty() {
        // Provide a safe, clearly labeled example prompt when no direct syntax exists (e.g., MCP/Plugin).
        let fallback_prompt = match record.kind {
            ExtensionKind::Mcp => format!(
                "示例提示词：请确认当前 {tool_name} 会话已连接 MCP 服务器「{}」，并用它协助处理本任务。",
                record.name
            ),
            ExtensionKind::Plugin => format!(
                "示例提示词：请在 {tool_name} 中检查插件「{}」是否已启用，并列出其可用能力。",
                record.name
            ),
            _ => format!(
                "示例提示词：请在 {tool_name} 中使用扩展「{}」协助完成当前任务。",
                record.name
            ),
        };
        actions.push(ActionInput {
            kind: ActionKind::Prompt,
            surface: format!("{}_session", record.tool.as_str()),
            text: fallback_prompt,
            evidence_index: template_ev_idx,
            rule_ref: "guide_prompt_fallback_v1".to_string(),
            copyable: true,
        });
    }

    let step_body = if let Some(first_act) = actions.first() {
        let label = match first_act.kind {
            ActionKind::HostInput => "可直接复制的宿主输入写法",
            ActionKind::Prompt => "示例自然语言提示词（不保证自动触发）",
            ActionKind::ShellExample => "终端示例（仅核对后手工执行）",
        };
        format!(
            "目标界面：{}\n{label}：\n{}\n参数占位符：若含 <参数>，粘贴前请手工替换。",
            first_act.surface, first_act.text
        )
    } else {
        "暂无可靠直接调用写法，请参考原文说明在宿主内确认用法。".to_string()
    };

    sections.push(GuideSectionInput {
        position: 2,
        title: "使用步骤与调用说明（本地规则）".to_string(),
        body: step_body,
        evidence_index: 0,
    });

    if !raw_summary.is_empty() {
        sections.push(GuideSectionInput {
            position: 3,
            title: "原文摘录（已清理）".to_string(),
            body: raw_summary,
            evidence_index: 0,
        });
    }

    GeneratedGuide {
        summary,
        evidence,
        sections,
        actions,
    }
}
