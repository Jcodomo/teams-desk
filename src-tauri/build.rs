fn main() {
    // Remote pages (Outlook web) may only call app commands that have explicit permissions.
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(
        tauri_build::AppManifest::new().commands(&[
            "claude_state",
            "claude_save_settings",
            "claude_run",
            "claude_chat",
            "claude_connect",
            "claude_open_tone_folder",
            "tabs_get",
            "tab_select",
            "tab_close",
            "tab_new",
            "tab_reopen",
            "tab_duplicate",
            "onedrive_folders",
            "attach_arm",
            "cloud_next",
            "cloud_file",
            "cloud_result",
            "cloud_folders_set",
            "debug_log",
            "instance_mode_get",
            "instance_mode_set",
            "archive_search",
            "archive_get",
            "archive_reload",
            "claude_search",
            "theme_get",
            "theme_set",
            "claude_toggle",
        ]),
    ))
    .expect("failed to run tauri-build");
}
