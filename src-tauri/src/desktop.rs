//! T11: Verified plain-text clipboard writer, display-mode preferences, and monitor-aware window bounds (Ch.16 & Ch.17).

use crate::catalog::db::{ActionCopyLookup, CatalogDb};
use crate::model::IpcError;
use serde::{Deserialize, Serialize};

const PREF_DISPLAY_MODE: &str = "ui.display_mode";
const PREF_PET_POSITION: &str = "ui.pet_position";

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DisplayMode {
    Pet,
    Ball,
}

impl DisplayMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pet => "pet",
            Self::Ball => "ball",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SavedPetPosition {
    pub monitor_name: String,
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UiSettings {
    pub display_mode: DisplayMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pet_position: Option<SavedPetPosition>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CopyActionResponse {
    pub copied: bool,
    pub action_id: String,
    pub revision: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Abstract clipboard writer so real OS clipboard and simulated `CLIPBOARD_BUSY` are both testable.
pub trait ClipboardWriter: Send + Sync {
    fn write_text(&self, text: &str) -> Result<(), IpcError>;
}

pub struct SystemClipboard;

impl ClipboardWriter for SystemClipboard {
    fn write_text(&self, text: &str) -> Result<(), IpcError> {
        let mut board = arboard::Clipboard::new().map_err(|e| {
            IpcError::new(
                "CLIPBOARD_BUSY",
                format!("系统剪贴板暂时不可用，请重试：{e}"),
                true,
            )
        })?;
        board.set_text(text.to_string()).map_err(|e| {
            IpcError::new(
                "CLIPBOARD_BUSY",
                format!("写入系统剪贴板失败（可能正被其他应用占用），请重试：{e}"),
                true,
            )
        })
    }
}

/// Blocked shell patterns (install/uninstall/config-write/service-start/chaining) per Ch.17.
const FORBIDDEN_SHELL_FRAGMENTS: &[&str] = &[
    "npm install",
    "npm uninstall",
    "pip install",
    "pip uninstall",
    "cargo install",
    "rm -rf",
    "del /",
    "remove-item",
    "git config",
    "systemctl",
    "sc start",
    "sc stop",
    "chmod ",
    "sudo ",
    "&&",
    "||",
    ";",
    "|",
    ">",
    "`",
    "$(",
];

const SECRET_MARKERS: &[&str] = &[
    "sk-",
    "ghp_",
    "Bearer ",
    "xoxb-",
    "SYNTHETIC_DUMMY_SECRET",
    "SYNTHETIC_CLAUDE_SECRET",
    "SYNTHETIC_DSH_SECRET",
];

fn validate_action_copy_safety(
    lookup: &ActionCopyLookup,
    expected_revision: i64,
) -> Result<(), IpcError> {
    if lookup.current_revision != expected_revision {
        return Err(IpcError::new(
            "STALE_REVISION",
            format!(
                "索引已更新（当前修订 {}，预览修订 {}），请刷新预览后再复制。",
                lookup.current_revision, expected_revision
            ),
            false,
        ));
    }

    if lookup.source_freshness != "fresh" {
        return Err(IpcError::new(
            "STALE_SOURCE",
            "该条目的来源快照已过期，已暂停直接复制，请重新扫描后再试。",
            false,
        ));
    }

    if lookup.entry_enabled == "no" {
        return Err(IpcError::new(
            "ENTRY_DISABLED",
            "该条目在宿主配置中已明确停用，禁止直接复制调用文本。",
            false,
        ));
    }

    if !lookup.copyable {
        return Err(IpcError::new(
            "ACTION_NOT_COPYABLE",
            "该动作未满足可复制条件（仅作阅读说明）。",
            false,
        ));
    }

    // MCP startup args / direct host_input commands are never copyable.
    if lookup.entry_kind == "mcp" && lookup.action_kind != "prompt" {
        return Err(IpcError::new(
            "ACTION_NOT_COPYABLE",
            "MCP 服务器不提供直接命令或启动参数复制，仅允许示例提示词。",
            false,
        ));
    }

    let text = lookup.text.as_str();
    if text.trim().is_empty() {
        return Err(IpcError::new(
            "ACTION_NOT_COPYABLE",
            "复制文本为空。",
            false,
        ));
    }

    // Reject newlines, control chars, and bidirectional text overrides.
    if text.contains('\n')
        || text.contains('\r')
        || text.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}'
                )
        })
    {
        return Err(IpcError::new(
            "UNSAFE_ACTION_TEXT",
            "复制文本包含换行、控制字符或双向文本控制符，已阻止写入剪贴板。",
            false,
        ));
    }

    for marker in SECRET_MARKERS {
        if text.contains(marker) {
            return Err(IpcError::new(
                "UNSAFE_ACTION_TEXT",
                "复制文本包含疑似密钥或敏感凭据，已阻止写入剪贴板。",
                false,
            ));
        }
    }

    // Strict allowlist check for `shell_example`.
    if lookup.action_kind == "shell_example" {
        let lower = text.to_ascii_lowercase();
        let has_shell_surface = matches!(
            lookup.surface.as_str(),
            "powershell" | "cmd" | "bash" | "sh"
        );
        if !has_shell_surface {
            return Err(IpcError::new(
                "UNSAFE_ACTION_TEXT",
                "终端示例未注明受支持的目标 Shell，已阻止直接复制。",
                false,
            ));
        }
        if FORBIDDEN_SHELL_FRAGMENTS
            .iter()
            .any(|frag| lower.contains(frag))
        {
            return Err(IpcError::new(
                "UNSAFE_ACTION_TEXT",
                "安装、卸载、改配置、启动服务或复合管道命令仅供阅读，禁止直接复制。",
                false,
            ));
        }
    }

    Ok(())
}

/// Core `copy_action` verifier & writer: receives only `action_id` and `expected_revision`,
/// re-reads authoritative text from SQLite, verifies all safety gates, and writes verbatim to clipboard.
pub fn execute_copy_action(
    catalog: &CatalogDb,
    clipboard: &dyn ClipboardWriter,
    action_id: i64,
    expected_revision: i64,
) -> Result<CopyActionResponse, IpcError> {
    let lookup = catalog
        .get_action_for_copy(action_id)
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))?;

    validate_action_copy_safety(&lookup, expected_revision)?;

    clipboard.write_text(&lookup.text)?;

    // Record in-app copy usage ONLY after verified clipboard write succeeds.
    let _ = catalog.record_usage_event(lookup.entry_id, "copy");

    Ok(CopyActionResponse {
        copied: true,
        action_id: lookup.action_id.to_string(),
        revision: lookup.current_revision.to_string(),
        text: lookup.text,
    })
}

pub fn load_ui_settings(catalog: &CatalogDb) -> Result<UiSettings, IpcError> {
    let mode = catalog
        .get_preference(PREF_DISPLAY_MODE)
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))?
        .and_then(|raw| serde_json::from_str::<DisplayMode>(&raw).ok())
        .unwrap_or(DisplayMode::Pet);

    let pet_position = catalog
        .get_preference(PREF_PET_POSITION)
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))?
        .and_then(|raw| serde_json::from_str::<SavedPetPosition>(&raw).ok());

    Ok(UiSettings {
        display_mode: mode,
        pet_position,
    })
}

pub fn save_display_mode(catalog: &CatalogDb, mode: DisplayMode) -> Result<DisplayMode, IpcError> {
    let json = serde_json::to_string(&mode).unwrap_or_else(|_| "\"pet\"".to_string());
    catalog
        .set_preference(PREF_DISPLAY_MODE, &json)
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))?;
    Ok(mode)
}

pub fn save_pet_position(catalog: &CatalogDb, pos: &SavedPetPosition) -> Result<(), IpcError> {
    let json = serde_json::to_string(pos)
        .map_err(|e| IpcError::new("SERIALIZE_ERROR", e.to_string(), false))?;
    catalog
        .set_preference(PREF_PET_POSITION, &json)
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))
}

/// Resolve a safe visible `(x, y)` for the pet window given available monitor work areas.
/// If saved position falls outside all active monitors (e.g., monitor unplugged), falls back to `(80, 80)` on primary.
pub fn resolve_visible_pet_position(
    saved: Option<&SavedPetPosition>,
    monitors: &[MonitorRect],
    win_width: i32,
    win_height: i32,
) -> (i32, i32) {
    if let Some(pos) = saved {
        for m in monitors {
            let right = m.x + m.width as i32;
            let bottom = m.y + m.height as i32;
            if pos.x >= m.x
                && pos.y >= m.y
                && pos.x + win_width <= right
                && pos.y + win_height <= bottom
            {
                return (pos.x, pos.y);
            }
        }
    }

    if let Some(primary) = monitors.first() {
        (primary.x + 80, primary.y + 80)
    } else {
        (80, 80)
    }
}
