pub mod adapters;
pub mod catalog;
pub mod classify;
pub mod desktop;
pub mod experiments;
pub mod guides;
pub mod hotkey;
pub mod model;
pub mod roots;
pub mod scan;
pub mod skins;
pub mod watcher;

use crate::catalog::db::{
    CatalogDb, EntryView, GuideView, SearchEntriesRequest, SearchEntriesResponse, UsageOverview,
};
use crate::desktop::{
    CopyActionResponse, DisplayMode, MonitorRect, SavedPetPosition, SystemClipboard, UiSettings,
    execute_copy_action, load_ui_settings, resolve_visible_pet_position, save_display_mode,
    save_pet_position,
};
use crate::experiments::skill_scanner::{
    SkillScanExperimentResult, discover_skills_in_authorized_root,
};
use crate::hotkey::{HotkeyManager, HotkeyState, WindowsHotkeyBackend};
use crate::model::{AuthorizedRoot, CatalogInfo, IpcError, RemoveRootResponse, RootRole};
use crate::scan::{
    CancelScanResponse, ScanManager, ScanReport, StartScanRequest, StartScanResponse,
};
use crate::skins::{
    ReducedMotionMode, SkinSettingsState, load_skin_settings, save_reduced_motion, save_skin_id,
};
use crate::watcher::{RootWatchStatus, WatchManager};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::{
    AppHandle, Emitter, Manager, PhysicalPosition, State, WebviewWindow, WindowEvent,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
};

pub struct AppState {
    pub catalog: Arc<CatalogDb>,
    pub scan_manager: Arc<ScanManager>,
    pub hotkey_manager: Arc<HotkeyManager>,
    pub watch_manager: Arc<WatchManager>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct WindowIdentity {
    pub label: String,
    pub allowed_commands: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RestrictedProbeResponse {
    pub status: String,
    pub caller_window: String,
    pub message: String,
}

/// Defense-in-depth Rust-side command authorization matrix matching `capabilities/*.json` (Ch.19).
pub fn authorize_command_for_window(command: &str, window_label: &str) -> Result<(), IpcError> {
    let allowed = match command {
        "get_window_identity" => matches!(window_label, "pet" | "panel" | "detail" | "settings"),
        "open_panel" => window_label == "pet",
        "open_detail" => window_label == "panel",
        "recover_pet_window" => matches!(window_label, "pet" | "settings"),
        "panel_only_probe" | "run_skill_scan_experiment" | "search_entries" => {
            window_label == "panel"
        }
        "get_entry" | "get_guide" | "copy_action" | "set_favorite" | "add_user_tag"
        | "remove_user_tag" => matches!(window_label, "panel" | "detail"),
        "start_scan"
        | "cancel_scan"
        | "get_scan_report"
        | "get_usage_overview"
        | "clear_usage_history" => matches!(window_label, "panel" | "settings"),
        "get_ui_settings" | "set_display_mode" => {
            matches!(window_label, "pet" | "panel" | "settings")
        }
        "get_skin_settings" => matches!(window_label, "pet" | "settings"),
        "list_roots"
        | "pick_root"
        | "remove_root"
        | "get_catalog_info"
        | "get_hotkey_state"
        | "set_hotkey"
        | "set_skin"
        | "set_reduced_motion"
        | "list_watch_statuses"
        | "set_root_watch" => window_label == "settings",
        _ => false,
    };

    if allowed {
        Ok(())
    } else {
        Err(IpcError::new(
            "ACCESS_DENIED",
            format!("Window '{window_label}' is not authorized to invoke command '{command}'."),
            false,
        ))
    }
}

pub fn allowed_commands_for_window(window_label: &str) -> Vec<String> {
    let all = [
        "get_window_identity",
        "open_panel",
        "open_detail",
        "recover_pet_window",
        "panel_only_probe",
        "run_skill_scan_experiment",
        "list_roots",
        "pick_root",
        "remove_root",
        "get_catalog_info",
        "start_scan",
        "cancel_scan",
        "get_scan_report",
        "search_entries",
        "get_entry",
        "get_guide",
        "copy_action",
        "get_ui_settings",
        "set_display_mode",
        "set_favorite",
        "add_user_tag",
        "remove_user_tag",
        "get_usage_overview",
        "clear_usage_history",
        "get_hotkey_state",
        "set_hotkey",
        "get_skin_settings",
        "set_skin",
        "set_reduced_motion",
        "list_watch_statuses",
        "set_root_watch",
    ];
    all.iter()
        .filter(|cmd| authorize_command_for_window(cmd, window_label).is_ok())
        .map(|cmd| (*cmd).to_string())
        .collect()
}

fn show_and_focus_window(app: &AppHandle, label: &str) -> Result<(), IpcError> {
    let win = app.get_webview_window(label).ok_or_else(|| {
        IpcError::new(
            "WINDOW_NOT_FOUND",
            format!("Window '{label}' does not exist."),
            false,
        )
    })?;
    let _ = win.unminimize();
    win.show()
        .map_err(|e| IpcError::new("WINDOW_SHOW_FAILED", e.to_string(), true))?;
    // Force Windows WebView2 compositor to commit a fresh frame for previously hidden windows.
    if let Ok(size) = win.inner_size()
        && size.width > 0
        && size.height > 0
    {
        let _ = win.set_size(tauri::PhysicalSize::new(
            size.width.saturating_add(1),
            size.height,
        ));
        let _ = win.set_size(size);
    }
    let _ = win.set_focus();
    Ok(())
}

fn available_monitor_rects(app: &AppHandle) -> Vec<MonitorRect> {
    let mut rects = Vec::new();
    if let Ok(monitors) = app.available_monitors() {
        for m in monitors {
            let pos = m.position();
            let size = m.size();
            rects.push(MonitorRect {
                x: pos.x,
                y: pos.y,
                width: size.width,
                height: size.height,
            });
        }
    }
    rects
}

fn recover_pet_window_internal(app: &AppHandle) -> Result<(), IpcError> {
    let pet = app
        .get_webview_window("pet")
        .ok_or_else(|| IpcError::new("WINDOW_NOT_FOUND", "Pet window does not exist.", false))?;
    let monitors = available_monitor_rects(app);
    let (safe_x, safe_y) = resolve_visible_pet_position(None, &monitors, 176, 216);
    let _ = pet.unminimize();
    let _ = pet.set_position(PhysicalPosition::new(safe_x, safe_y));
    pet.show()
        .map_err(|e| IpcError::new("WINDOW_SHOW_FAILED", e.to_string(), true))?;
    let _ = pet.set_focus();
    Ok(())
}

fn emit_catalog_changed(app: &AppHandle, revision: &str) {
    let payload = serde_json::json!({ "revision": revision });
    for label in ["panel", "detail", "settings"] {
        let _ = app.emit_to(label, "catalog_changed", payload.clone());
    }
}

#[tauri::command]
fn get_window_identity(window: WebviewWindow) -> Result<WindowIdentity, IpcError> {
    let label = window.label().to_string();
    authorize_command_for_window("get_window_identity", &label)?;
    Ok(WindowIdentity {
        allowed_commands: allowed_commands_for_window(&label),
        label,
    })
}

#[tauri::command]
fn open_panel(app: AppHandle, window: WebviewWindow) -> Result<(), IpcError> {
    authorize_command_for_window("open_panel", window.label())?;
    show_and_focus_window(&app, "panel")?;
    let _ = app.emit_to("panel", "panel_focus_search", ());
    Ok(())
}

#[tauri::command]
fn open_detail(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    entry_id: String,
) -> Result<(), IpcError> {
    authorize_command_for_window("open_detail", window.label())?;
    // Strictly validate entryId is a decimal integer (never accept arbitrary paths or URLs).
    let parsed_id: i64 = entry_id.parse().map_err(|_| {
        IpcError::new(
            "INVALID_ARGUMENT",
            "entryId must be a valid decimal integer string.",
            false,
        )
    })?;
    // Record in-app view usage event.
    let _ = state.catalog.record_usage_event(parsed_id, "view");
    show_and_focus_window(&app, "detail")?;
    let _ = app.emit_to(
        "detail",
        "detail_select_entry",
        serde_json::json!({ "entryId": entry_id }),
    );
    for label in ["panel", "settings"] {
        let _ = app.emit_to(label, "usage_changed", ());
    }
    Ok(())
}

#[tauri::command]
fn recover_pet_window(app: AppHandle, window: WebviewWindow) -> Result<(), IpcError> {
    authorize_command_for_window("recover_pet_window", window.label())?;
    recover_pet_window_internal(&app)
}

#[tauri::command]
fn panel_only_probe(window: WebviewWindow) -> Result<RestrictedProbeResponse, IpcError> {
    let label = window.label().to_string();
    authorize_command_for_window("panel_only_probe", &label)?;
    Ok(RestrictedProbeResponse {
        status: "allowed".to_string(),
        caller_window: label,
        message: "Restricted panel-only command succeeded.".to_string(),
    })
}

#[tauri::command]
fn run_skill_scan_experiment(window: WebviewWindow) -> Result<SkillScanExperimentResult, IpcError> {
    authorize_command_for_window("run_skill_scan_experiment", window.label())?;
    let fixture_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(|p| p.join("fixtures").join("codex").join("skills-positive"))
        .ok_or_else(|| {
            IpcError::new(
                "FIXTURE_PATH_ERROR",
                "Unable to locate workspace fixtures directory.",
                false,
            )
        })?;

    discover_skills_in_authorized_root(&fixture_root, ".agents/skills", "codex", "project", true)
        .map_err(|msg| IpcError::new("SCAN_EXPERIMENT_FAILED", msg, false))
}

#[tauri::command]
fn list_roots(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Vec<AuthorizedRoot>, IpcError> {
    authorize_command_for_window("list_roots", window.label())?;
    state
        .catalog
        .list_roots()
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))
}

#[tauri::command]
fn pick_root(
    window: WebviewWindow,
    state: State<'_, AppState>,
    role: Option<RootRole>,
) -> Result<Option<AuthorizedRoot>, IpcError> {
    authorize_command_for_window("pick_root", window.label())?;
    let chosen = rfd::FileDialog::new()
        .set_title("选择要授权只读扫描的目录")
        .pick_folder();
    let Some(folder) = chosen else {
        return Ok(None);
    };
    let root = state
        .catalog
        .register_root(role.unwrap_or(RootRole::Project), &folder)
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))?;
    Ok(Some(root))
}

#[tauri::command]
fn remove_root(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    root_id: String,
) -> Result<RemoveRootResponse, IpcError> {
    authorize_command_for_window("remove_root", window.label())?;
    let parsed_id: i64 = root_id.parse().map_err(|_| {
        IpcError::new(
            "INVALID_ARGUMENT",
            "rootId must be a valid decimal integer string.",
            false,
        )
    })?;
    // Phase 2: stop file watcher and clear pending debounce state BEFORE revoking in SQLite!
    state.watch_manager.stop_and_clear_root(parsed_id);
    let res = state
        .catalog
        .remove_root(parsed_id)
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))?;
    emit_catalog_changed(&app, &res.revision);
    Ok(res)
}

#[tauri::command]
fn get_catalog_info(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<CatalogInfo, IpcError> {
    authorize_command_for_window("get_catalog_info", window.label())?;
    state
        .catalog
        .get_info()
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))
}

#[tauri::command]
fn start_scan(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    request: StartScanRequest,
) -> Result<StartScanResponse, IpcError> {
    authorize_command_for_window("start_scan", window.label())?;
    let resp = state.scan_manager.start_scan(request)?;
    if let Ok(rev) = state.catalog.current_revision() {
        emit_catalog_changed(&app, &rev.to_string());
    }
    Ok(resp)
}

#[tauri::command]
fn cancel_scan(
    window: WebviewWindow,
    state: State<'_, AppState>,
    job_id: String,
) -> Result<CancelScanResponse, IpcError> {
    authorize_command_for_window("cancel_scan", window.label())?;
    state.scan_manager.cancel_scan(&job_id)
}

#[tauri::command]
fn get_scan_report(
    window: WebviewWindow,
    state: State<'_, AppState>,
    job_id: Option<String>,
) -> Result<ScanReport, IpcError> {
    authorize_command_for_window("get_scan_report", window.label())?;
    state.scan_manager.get_scan_report(job_id.as_deref())
}

#[tauri::command]
fn search_entries(
    window: WebviewWindow,
    state: State<'_, AppState>,
    request: SearchEntriesRequest,
) -> Result<SearchEntriesResponse, IpcError> {
    authorize_command_for_window("search_entries", window.label())?;
    state
        .catalog
        .search_entries(&request)
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))
}

#[tauri::command]
fn get_entry(
    window: WebviewWindow,
    state: State<'_, AppState>,
    entry_id: String,
) -> Result<EntryView, IpcError> {
    authorize_command_for_window("get_entry", window.label())?;
    let id: i64 = entry_id
        .parse()
        .map_err(|_| IpcError::new("INVALID_ARGUMENT", "entryId must be integer string.", false))?;
    state
        .catalog
        .get_entry(id)
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))
}

#[tauri::command]
fn get_guide(
    window: WebviewWindow,
    state: State<'_, AppState>,
    entry_id: String,
) -> Result<GuideView, IpcError> {
    authorize_command_for_window("get_guide", window.label())?;
    let id: i64 = entry_id
        .parse()
        .map_err(|_| IpcError::new("INVALID_ARGUMENT", "entryId must be integer string.", false))?;
    state
        .catalog
        .get_guide(id)
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))
}

#[tauri::command]
fn copy_action(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    action_id: String,
    expected_revision: String,
) -> Result<CopyActionResponse, IpcError> {
    authorize_command_for_window("copy_action", window.label())?;
    let aid: i64 = action_id.parse().map_err(|_| {
        IpcError::new(
            "INVALID_ARGUMENT",
            "actionId must be integer string.",
            false,
        )
    })?;
    let rev: i64 = expected_revision.parse().map_err(|_| {
        IpcError::new(
            "INVALID_ARGUMENT",
            "expectedRevision must be integer string.",
            false,
        )
    })?;
    let resp = execute_copy_action(&state.catalog, &SystemClipboard, aid, rev)?;
    for label in ["panel", "detail", "settings"] {
        let _ = app.emit_to(label, "usage_changed", ());
    }
    Ok(resp)
}

#[tauri::command]
fn get_ui_settings(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<UiSettings, IpcError> {
    authorize_command_for_window("get_ui_settings", window.label())?;
    load_ui_settings(&state.catalog)
}

#[tauri::command]
fn set_display_mode(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    mode: DisplayMode,
) -> Result<DisplayMode, IpcError> {
    authorize_command_for_window("set_display_mode", window.label())?;
    let saved = save_display_mode(&state.catalog, mode)?;
    for label in ["pet", "panel", "settings"] {
        let _ = app.emit_to(
            label,
            "ui_mode_changed",
            serde_json::json!({ "displayMode": saved.as_str() }),
        );
    }
    Ok(saved)
}

#[tauri::command]
fn set_favorite(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    entry_id: String,
    favorite: bool,
) -> Result<bool, IpcError> {
    authorize_command_for_window("set_favorite", window.label())?;
    let id: i64 = entry_id
        .parse()
        .map_err(|_| IpcError::new("INVALID_ARGUMENT", "entryId must be integer string.", false))?;
    let (saved, rev) = state
        .catalog
        .set_favorite(id, favorite)
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))?;
    emit_catalog_changed(&app, &rev);
    Ok(saved)
}

#[tauri::command]
fn add_user_tag(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    entry_id: String,
    tag: String,
) -> Result<Vec<String>, IpcError> {
    authorize_command_for_window("add_user_tag", window.label())?;
    let id: i64 = entry_id
        .parse()
        .map_err(|_| IpcError::new("INVALID_ARGUMENT", "entryId must be integer string.", false))?;
    let (tags, rev) = state
        .catalog
        .add_user_tag(id, &tag)
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))?;
    emit_catalog_changed(&app, &rev);
    Ok(tags)
}

#[tauri::command]
fn remove_user_tag(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    entry_id: String,
    tag: String,
) -> Result<Vec<String>, IpcError> {
    authorize_command_for_window("remove_user_tag", window.label())?;
    let id: i64 = entry_id
        .parse()
        .map_err(|_| IpcError::new("INVALID_ARGUMENT", "entryId must be integer string.", false))?;
    let (tags, rev) = state
        .catalog
        .remove_user_tag(id, &tag)
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))?;
    emit_catalog_changed(&app, &rev);
    Ok(tags)
}

#[tauri::command]
fn get_usage_overview(
    window: WebviewWindow,
    state: State<'_, AppState>,
    limit: Option<usize>,
) -> Result<UsageOverview, IpcError> {
    authorize_command_for_window("get_usage_overview", window.label())?;
    state
        .catalog
        .get_usage_overview(limit.unwrap_or(10))
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))
}

#[tauri::command]
fn clear_usage_history(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<String, IpcError> {
    authorize_command_for_window("clear_usage_history", window.label())?;
    let rev = state
        .catalog
        .clear_usage_history()
        .map_err(|e| IpcError::new(e.code, e.message, e.retryable))?;
    emit_catalog_changed(&app, &rev);
    for label in ["panel", "detail", "settings"] {
        let _ = app.emit_to(label, "usage_changed", ());
    }
    Ok(rev)
}

#[tauri::command]
fn get_hotkey_state(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<HotkeyState, IpcError> {
    authorize_command_for_window("get_hotkey_state", window.label())?;
    Ok(state.hotkey_manager.get_state())
}

#[tauri::command]
fn set_hotkey(
    window: WebviewWindow,
    state: State<'_, AppState>,
    enabled: bool,
    shortcut: String,
) -> Result<HotkeyState, IpcError> {
    authorize_command_for_window("set_hotkey", window.label())?;
    state.hotkey_manager.update_hotkey(enabled, shortcut)
}

#[tauri::command]
fn get_skin_settings(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<SkinSettingsState, IpcError> {
    authorize_command_for_window("get_skin_settings", window.label())?;
    load_skin_settings(&state.catalog)
}

#[tauri::command]
fn set_skin(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    skin_id: String,
) -> Result<SkinSettingsState, IpcError> {
    authorize_command_for_window("set_skin", window.label())?;
    let updated = save_skin_id(&state.catalog, &skin_id)?;
    for label in ["pet", "settings"] {
        let _ = app.emit_to(label, "ui_skin_changed", &updated);
    }
    Ok(updated)
}

#[tauri::command]
fn set_reduced_motion(
    app: AppHandle,
    window: WebviewWindow,
    state: State<'_, AppState>,
    mode: ReducedMotionMode,
) -> Result<SkinSettingsState, IpcError> {
    authorize_command_for_window("set_reduced_motion", window.label())?;
    let updated = save_reduced_motion(&state.catalog, mode)?;
    for label in ["pet", "settings"] {
        let _ = app.emit_to(label, "ui_skin_changed", &updated);
    }
    Ok(updated)
}

#[tauri::command]
fn list_watch_statuses(
    window: WebviewWindow,
    state: State<'_, AppState>,
) -> Result<Vec<RootWatchStatus>, IpcError> {
    authorize_command_for_window("list_watch_statuses", window.label())?;
    state.watch_manager.list_watch_statuses()
}

#[tauri::command]
fn set_root_watch(
    window: WebviewWindow,
    state: State<'_, AppState>,
    root_id: String,
    enabled: bool,
    debounce_ms: Option<u64>,
) -> Result<RootWatchStatus, IpcError> {
    authorize_command_for_window("set_root_watch", window.label())?;
    let id: i64 = root_id
        .parse()
        .map_err(|_| IpcError::new("INVALID_ARGUMENT", "rootId must be integer string.", false))?;
    state.watch_manager.set_root_watch(id, enabled, debounce_ms)
}

fn setup_tray(app: &tauri::App) -> tauri::Result<()> {
    let open_panel_item = MenuItem::with_id(app, "open_panel", "打开快捷面板", true, None::<&str>)?;
    let toggle_mode_item = MenuItem::with_id(
        app,
        "toggle_mode",
        "切换形态（桌宠 / 悬浮球）",
        true,
        None::<&str>,
    )?;
    let recover_pet_item = MenuItem::with_id(app, "recover_pet", "找回桌宠", true, None::<&str>)?;
    let open_settings_item = MenuItem::with_id(app, "open_settings", "设置", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "退出 ToolSentinel", true, None::<&str>)?;

    let menu = Menu::with_items(
        app,
        &[
            &open_panel_item,
            &toggle_mode_item,
            &recover_pet_item,
            &open_settings_item,
            &quit_item,
        ],
    )?;

    let mut builder = TrayIconBuilder::with_id("toolsentinel-tray")
        .menu(&menu)
        .tooltip("ToolSentinel（只读扩展目录）")
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open_panel" => {
                if show_and_focus_window(app, "panel").is_ok() {
                    let _ = app.emit_to("panel", "panel_focus_search", ());
                }
            }
            "toggle_mode" => {
                let state = app.state::<AppState>();
                let current = load_ui_settings(&state.catalog)
                    .map(|s| s.display_mode)
                    .unwrap_or(DisplayMode::Pet);
                let next = match current {
                    DisplayMode::Pet => DisplayMode::Ball,
                    DisplayMode::Ball => DisplayMode::Pet,
                };
                if save_display_mode(&state.catalog, next).is_ok() {
                    for label in ["pet", "panel", "settings"] {
                        let _ = app.emit_to(
                            label,
                            "ui_mode_changed",
                            serde_json::json!({ "displayMode": next.as_str() }),
                        );
                    }
                }
            }
            "recover_pet" => {
                let _ = recover_pet_window_internal(app);
            }
            "open_settings" => {
                let _ = show_and_focus_window(app, "settings");
            }
            "quit" => {
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let _ = recover_pet_window_internal(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    let _tray = builder.build(app)?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let data_dir = app.path().app_local_data_dir()?;
            let db_path = data_dir.join("catalog.sqlite3");
            let catalog = Arc::new(
                CatalogDb::open(&db_path)
                    .map_err(|e| std::io::Error::other(format!("catalog init failed: {e}")))?,
            );
            let scan_manager = Arc::new(ScanManager::new(Arc::clone(&catalog)));

            // Phase 2: Global hotkey manager (opens & focuses panel; tray stays available on conflict).
            let app_for_hotkey = app.handle().clone();
            let hotkey_manager = Arc::new(HotkeyManager::new(
                Arc::clone(&catalog),
                Arc::new(WindowsHotkeyBackend),
                Arc::new(move || {
                    if show_and_focus_window(&app_for_hotkey, "panel").is_ok() {
                        let _ = app_for_hotkey.emit_to("panel", "panel_focus_search", ());
                    }
                }),
            ));

            // Phase 2: Per-root debounced file watcher manager (restores enabled roots from DB).
            let app_for_watch = app.handle().clone();
            let watch_manager = Arc::new(WatchManager::new(
                Arc::clone(&catalog),
                Arc::clone(&scan_manager),
                Arc::new(move |rev| {
                    emit_catalog_changed(&app_for_watch, &rev);
                }),
            ));
            watch_manager.restore_from_db();

            // Restore pet position safely inside currently connected monitors.
            if let Some(pet) = app.get_webview_window("pet") {
                let saved_pos = load_ui_settings(&catalog).ok().and_then(|s| s.pet_position);
                let monitors = available_monitor_rects(app.handle());
                let (x, y) = resolve_visible_pet_position(saved_pos.as_ref(), &monitors, 176, 216);
                let _ = pet.set_position(PhysicalPosition::new(x, y));

                let catalog_for_move = Arc::clone(&catalog);
                let pet_clone = pet.clone();
                pet.on_window_event(move |event| {
                    if let WindowEvent::Moved(pos) = event {
                        let monitor_name = pet_clone
                            .current_monitor()
                            .ok()
                            .flatten()
                            .and_then(|m| m.name().cloned())
                            .unwrap_or_else(|| "primary".to_string());
                        let _ = save_pet_position(
                            &catalog_for_move,
                            &SavedPetPosition {
                                monitor_name,
                                x: pos.x,
                                y: pos.y,
                            },
                        );
                    }
                });
            }

            app.manage(AppState {
                catalog,
                scan_manager,
                hotkey_manager,
                watch_manager,
            });

            setup_tray(app)?;

            // Hide secondary windows on close instead of terminating the app so tray stays alive.
            for label in ["panel", "detail", "settings"] {
                if let Some(win) = app.get_webview_window(label) {
                    let win_clone = win.clone();
                    win.on_window_event(move |event| {
                        if let WindowEvent::CloseRequested { api, .. } = event {
                            api.prevent_close();
                            let _ = win_clone.hide();
                        }
                    });
                }
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_window_identity,
            open_panel,
            open_detail,
            recover_pet_window,
            panel_only_probe,
            run_skill_scan_experiment,
            list_roots,
            pick_root,
            remove_root,
            get_catalog_info,
            start_scan,
            cancel_scan,
            get_scan_report,
            search_entries,
            get_entry,
            get_guide,
            copy_action,
            get_ui_settings,
            set_display_mode,
            set_favorite,
            add_user_tag,
            remove_user_tag,
            get_usage_overview,
            clear_usage_history,
            get_hotkey_state,
            set_hotkey,
            get_skin_settings,
            set_skin,
            set_reduced_motion,
            list_watch_statuses,
            set_root_watch
        ])
        .run(tauri::generate_context!())
        .expect("error while running ToolSentinel application");
}
