//! T15: Legal skin registry, strict manifest/asset validation, broken-asset fallback,
//! and reduced-motion preference persistence.

use crate::catalog::db::CatalogDb;
use crate::model::IpcError;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

const PREF_SKIN_ID: &str = "ui.skin_id";
const PREF_REDUCED_MOTION: &str = "ui.reduced_motion";
pub const DEFAULT_SKIN_ID: &str = "sentinel-classic";
const MAX_SKIN_FILE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReducedMotionMode {
    System,
    Reduce,
    Normal,
}

impl ReducedMotionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Reduce => "reduce",
            Self::Normal => "normal",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkinDescriptor {
    pub id: String,
    pub name: String,
    pub author: String,
    pub license: String,
    pub is_builtin: bool,
    pub atlas_width: u32,
    pub atlas_height: u32,
    pub cell_size: u32,
    pub frames_per_row: u32,
    pub rows: u32,
    pub valid: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validation_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkinSettingsState {
    pub requested_skin_id: String,
    pub active_skin_id: String,
    pub fell_back: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
    pub reduced_motion: ReducedMotionMode,
    pub skins: Vec<SkinDescriptor>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalSkinManifest {
    pub id: String,
    pub name: String,
    pub author: String,
    pub license: String,
    pub spritesheet_file: String,
    pub atlas_width: u32,
    pub atlas_height: u32,
    pub cell_size: u32,
    pub frames_per_row: u32,
    pub rows: u32,
}

/// Built-in legal skins (all project-original SVG spritesheets under MIT License)
/// plus a broken-asset test descriptor to verify fallback UX without leaving app directory.
pub fn builtin_skins() -> Vec<SkinDescriptor> {
    vec![
        SkinDescriptor {
            id: "sentinel-classic".to_string(),
            name: "蓝盾哨兵（默认）".to_string(),
            author: "ToolSentinel Contributors".to_string(),
            license: "MIT (Project Original SVG)".to_string(),
            is_builtin: true,
            atlas_width: 512,
            atlas_height: 256,
            cell_size: 128,
            frames_per_row: 4,
            rows: 2,
            valid: true,
            validation_error: None,
        },
        SkinDescriptor {
            id: "sentinel-amber".to_string(),
            name: "琥珀机甲（内置）".to_string(),
            author: "ToolSentinel Contributors".to_string(),
            license: "MIT (Project Original SVG)".to_string(),
            is_builtin: true,
            atlas_width: 512,
            atlas_height: 256,
            cell_size: 128,
            frames_per_row: 4,
            rows: 2,
            valid: true,
            validation_error: None,
        },
        SkinDescriptor {
            id: "broken-missing-frames".to_string(),
            name: "坏资源验证样本（缺帧回退测试）".to_string(),
            author: "ToolSentinel Test Fixture".to_string(),
            license: "MIT (Test Fixture)".to_string(),
            is_builtin: true,
            atlas_width: 256,
            atlas_height: 128,
            cell_size: 128,
            frames_per_row: 4,
            rows: 2,
            valid: false,
            validation_error: Some(
                "精灵图尺寸不足（256x128 无法容纳 4x2 个 128px 动画帧），已自动回退到默认皮肤 sentinel-classic。"
                    .to_string(),
            ),
        },
    ]
}

/// Validate a skin manifest + local spritesheet file on disk (rejects remote URLs, path traversal,
/// missing license, missing/oversized/corrupt asset, or incomplete frame geometry).
pub fn validate_external_skin(skin_dir: &Path, manifest: &ExternalSkinManifest) -> SkinDescriptor {
    let mut errors: Vec<String> = Vec::new();

    if manifest.id.trim().is_empty() || manifest.name.trim().is_empty() {
        errors.push("皮肤清单缺少 id 或 name。".to_string());
    }
    if manifest.license.trim().is_empty() {
        errors.push("皮肤缺少明确的合法许可证声明（license）。".to_string());
    }
    let file_ref = manifest.spritesheet_file.trim();
    if file_ref.is_empty()
        || file_ref.contains("..")
        || file_ref.contains("://")
        || file_ref.starts_with('/')
        || file_ref.starts_with('\\')
    {
        errors.push("精灵图路径非法（禁止远程 URL、绝对路径或上级目录遍历）。".to_string());
    }

    if manifest.cell_size == 0 || manifest.frames_per_row == 0 || manifest.rows < 2 {
        errors.push(
            "精灵图帧参数无效（需要 cell_size > 0, frames_per_row >= 1, rows >= 2）。".to_string(),
        );
    } else {
        let min_w = manifest.cell_size.saturating_mul(manifest.frames_per_row);
        let min_h = manifest.cell_size.saturating_mul(manifest.rows);
        if manifest.atlas_width < min_w || manifest.atlas_height < min_h {
            errors.push(format!(
                "精灵图缺帧：图集尺寸 {}x{} 小于声明的 {}x{} 所需最小尺寸 {}x{}。",
                manifest.atlas_width,
                manifest.atlas_height,
                manifest.frames_per_row,
                manifest.rows,
                min_w,
                min_h
            ));
        }
    }

    if errors.is_empty() {
        let asset_path = skin_dir.join(file_ref);
        match fs::metadata(&asset_path) {
            Err(_) => errors.push(format!("精灵图文件不存在：{file_ref}")),
            Ok(meta) => {
                if !meta.is_file() || meta.len() == 0 {
                    errors.push(format!("精灵图文件为空或不是普通文件：{file_ref}"));
                } else if meta.len() > MAX_SKIN_FILE_BYTES {
                    errors.push(format!("精灵图文件超过 2 MiB 限制：{file_ref}"));
                } else if let Ok(bytes) = fs::read(&asset_path) {
                    let is_png =
                        bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
                    let as_text = String::from_utf8_lossy(&bytes);
                    let is_svg = as_text.contains("<svg")
                        && !as_text.to_ascii_lowercase().contains("<script");
                    if !is_png && !is_svg {
                        errors.push(
                            "精灵图格式损坏或包含不安全脚本（仅允许合法 PNG 或无脚本 SVG）。"
                                .to_string(),
                        );
                    }
                } else {
                    errors.push(format!("无法读取精灵图文件：{file_ref}"));
                }
            }
        }
    }

    let valid = errors.is_empty();
    SkinDescriptor {
        id: manifest.id.clone(),
        name: manifest.name.clone(),
        author: manifest.author.clone(),
        license: manifest.license.clone(),
        is_builtin: false,
        atlas_width: manifest.atlas_width,
        atlas_height: manifest.atlas_height,
        cell_size: manifest.cell_size,
        frames_per_row: manifest.frames_per_row,
        rows: manifest.rows,
        valid,
        validation_error: if valid { None } else { Some(errors.join(" ")) },
    }
}

pub fn load_skin_settings(catalog: &CatalogDb) -> Result<SkinSettingsState, IpcError> {
    let requested = catalog
        .get_preference(PREF_SKIN_ID)
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))?
        .and_then(|raw| serde_json::from_str::<String>(&raw).ok())
        .unwrap_or_else(|| DEFAULT_SKIN_ID.to_string());

    let reduced_motion = catalog
        .get_preference(PREF_REDUCED_MOTION)
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))?
        .and_then(|raw| serde_json::from_str::<ReducedMotionMode>(&raw).ok())
        .unwrap_or(ReducedMotionMode::System);

    let skins = builtin_skins();
    Ok(resolve_skin_state(&requested, reduced_motion, skins))
}

pub fn resolve_skin_state(
    requested_skin_id: &str,
    reduced_motion: ReducedMotionMode,
    skins: Vec<SkinDescriptor>,
) -> SkinSettingsState {
    if let Some(found) = skins.iter().find(|s| s.id == requested_skin_id) {
        if found.valid {
            return SkinSettingsState {
                requested_skin_id: requested_skin_id.to_string(),
                active_skin_id: found.id.clone(),
                fell_back: false,
                fallback_reason: None,
                reduced_motion,
                skins,
            };
        }
        return SkinSettingsState {
            requested_skin_id: requested_skin_id.to_string(),
            active_skin_id: DEFAULT_SKIN_ID.to_string(),
            fell_back: true,
            fallback_reason: found.validation_error.clone().or_else(|| {
                Some(format!(
                    "皮肤 '{requested_skin_id}' 资源校验失败，已回退至默认皮肤。"
                ))
            }),
            reduced_motion,
            skins,
        };
    }

    SkinSettingsState {
        requested_skin_id: requested_skin_id.to_string(),
        active_skin_id: DEFAULT_SKIN_ID.to_string(),
        fell_back: true,
        fallback_reason: Some(format!(
            "未找到皮肤 '{requested_skin_id}'，已自动回退至默认皮肤 {DEFAULT_SKIN_ID}。"
        )),
        reduced_motion,
        skins,
    }
}

pub fn save_skin_id(catalog: &CatalogDb, skin_id: &str) -> Result<SkinSettingsState, IpcError> {
    let skins = builtin_skins();
    let reduced_motion = load_skin_settings(catalog)?.reduced_motion;
    let resolved = resolve_skin_state(skin_id, reduced_motion, skins);
    // Persist the resolved active skin so restarts stay clean and valid.
    let json = serde_json::to_string(&resolved.active_skin_id)
        .map_err(|e| IpcError::new("SERIALIZE_ERROR", e.to_string(), false))?;
    catalog
        .set_preference(PREF_SKIN_ID, &json)
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))?;
    Ok(resolved)
}

pub fn save_reduced_motion(
    catalog: &CatalogDb,
    mode: ReducedMotionMode,
) -> Result<SkinSettingsState, IpcError> {
    let json = serde_json::to_string(&mode)
        .map_err(|e| IpcError::new("SERIALIZE_ERROR", e.to_string(), false))?;
    catalog
        .set_preference(PREF_REDUCED_MOTION, &json)
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))?;
    load_skin_settings(catalog)
}
