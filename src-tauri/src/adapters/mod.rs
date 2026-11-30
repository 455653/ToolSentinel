//! Unified read-only host adapter contract (Ch.10 & Ch.12).

pub mod claude_code;
pub mod codex;
pub mod deepseek_harness;

use crate::model::{ActionKind, EnabledState, ExtensionKind, Presence, ToolId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum AdapterScope {
    Global,
    Project,
}

impl AdapterScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CoverageStatus {
    Scanned,
    PartiallyVisible,
    NoStaticEntry,
    PendingVerification,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AdapterEvidence {
    pub origin: String,
    pub reference: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AdapterAction {
    pub kind: ActionKind,
    pub surface: String,
    pub text: String,
    pub basis: String,
    pub rule_ref: String,
    pub copyable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AdapterRecord {
    pub tool: ToolId,
    pub scope: AdapterScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_detail: Option<String>,
    pub kind: ExtensionKind,
    pub native_key: String,
    pub locator: String,
    pub name: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub presence: Presence,
    pub enabled: EnabledState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    pub legacy_deprecated: bool,
    pub compatibility_entry: bool,
    pub effective_pending_verification: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_reference: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_grant_root_ids: Vec<String>,
    pub evidence: Vec<AdapterEvidence>,
    pub actions: Vec<AdapterAction>,
    pub contains: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CoverageCell {
    pub kind: ExtensionKind,
    pub scope: AdapterScope,
    pub coverage: CoverageStatus,
    /// `Some(0)` ONLY when the target was cleanly read and confirmed empty.
    /// Must be `None` when failed, unreadable, or statically undetermined.
    pub found_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostic_code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AdapterDiagnostic {
    pub kind: ExtensionKind,
    pub scope: AdapterScope,
    pub locator: String,
    pub code: String,
    pub message: String,
    pub retryable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AdapterOutput {
    pub tool: ToolId,
    pub adapter_version: String,
    pub host_version: String,
    pub records: Vec<AdapterRecord>,
    pub coverage: Vec<CoverageCell>,
    pub diagnostics: Vec<AdapterDiagnostic>,
}

#[derive(Debug, Clone)]
pub struct AdapterContext {
    pub root_id: String,
    pub scope: AdapterScope,
    pub profile: String,
    /// Optional known host version clue (never obtained by launching host binaries).
    pub host_version_hint: Option<String>,
    /// Optional relative path to Codex home inside the authorized root (defaults to ".codex").
    pub codex_home_rel: Option<String>,
    /// Optional relative path to shared `.agents` dir inside the authorized root (defaults to ".agents").
    pub shared_agents_rel: Option<String>,
    /// Optional working subdirectory inside an authorized project root for ancestor scanning.
    pub working_subdir_rel: Option<String>,
    /// Optional relative path to Claude config dir inside authorized root (defaults to ".claude").
    pub claude_config_dir_rel: Option<String>,
    /// Optional relative path to `.claude.json` inside authorized root (defaults to ".claude.json").
    pub claude_json_rel: Option<String>,
    /// Optional approved project key to project private `projects[key].mcpServers` from `.claude.json`.
    pub approved_project_key: Option<String>,
    /// Optional global root ID to bind extra authorization dependency on project-private MCP projections.
    pub global_grant_root_id: Option<String>,
}

impl AdapterContext {
    pub fn new(root_id: impl Into<String>, scope: AdapterScope) -> Self {
        Self {
            root_id: root_id.into(),
            scope,
            profile: String::new(),
            host_version_hint: None,
            codex_home_rel: None,
            shared_agents_rel: None,
            working_subdir_rel: None,
            claude_config_dir_rel: None,
            claude_json_rel: None,
            approved_project_key: None,
            global_grant_root_id: None,
        }
    }
}
