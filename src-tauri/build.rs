fn main() {
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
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
        ]),
    ))
    .expect("failed to run tauri-build");
}
