#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod claude;
mod attachments;
mod claude_code;
mod tabs;
mod cloud;
mod archive;
mod ctxmenu;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tauri::{AppHandle, LogicalPosition, LogicalSize, Manager, Url, WebviewBuilder, WebviewUrl, WindowEvent};

const OUTLOOK_URL: &str = "https://teams.microsoft.com/v2/";
const KEYRING_SERVICE: &str = "outlook-desk-claude";
const KEYRING_USER: &str = "anthropic-api-key";
const IDENTIFIER: &str = "com.jcodomo.outlook-desk";
const DEFAULT_GUIDE: &str = include_str!("../../TONE.md");
const INJECT_JS: &str = include_str!("../inject-teams.js");

#[derive(Serialize, Deserialize, Clone)]
struct Settings {
    model: String,
    tone: String,
    /// "claude_code" (your Claude plan via Claude Code, no key) or "api" (Anthropic API key).
    #[serde(default = "default_backend")]
    backend: String,
}

fn default_backend() -> String {
    "claude_code".into()
}

impl Default for Settings {
    fn default() -> Self {
        Self { model: claude::DEFAULT_MODEL.into(), tone: "C".into(), backend: default_backend() }
    }
}

fn config_dir(app: &AppHandle) -> PathBuf {
    let dir = app.path().app_config_dir().unwrap_or_else(|_| PathBuf::from("."));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn load_settings(app: &AppHandle) -> Settings {
    std::fs::read_to_string(config_dir(app).join("settings.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// A TONE.md in the config folder overrides the built-in guide.
fn load_guide(app: &AppHandle) -> String {
    std::fs::read_to_string(config_dir(app).join("TONE.md")).unwrap_or_else(|_| DEFAULT_GUIDE.to_string())
}

fn key_entry() -> Result<keyring::Entry, String> {
    keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER).map_err(|e| e.to_string())
}

#[derive(Serialize)]
struct UiState {
    has_key: bool,
    claude_code: bool,
    signed_in: bool,
    settings: Settings,
    tones: Vec<(String, String)>,
    models: Vec<String>,
}

#[tauri::command]
fn claude_state(app: AppHandle) -> UiState {
    UiState {
        has_key: key_entry().and_then(|e| e.get_password().map_err(|e| e.to_string())).is_ok(),
        claude_code: claude_code::available(&config_dir(&app)),
        signed_in: claude_code::signed_in(&config_dir(&app)),
        settings: load_settings(&app),
        tones: claude::TONES.iter().map(|t| (t.0.to_string(), t.1.to_string())).collect(),
        models: vec!["claude-opus-5-5".into(), "claude-sonnet-5-5".into(), "claude-haiku-5-5".into()],
    }
}

#[tauri::command]
fn claude_save_settings(app: AppHandle, model: String, tone: String, backend: String, api_key: Option<String>) -> Result<(), String> {
    if let Some(k) = api_key.map(|k| k.trim().to_string()).filter(|k| !k.is_empty()) {
        key_entry()?.set_password(&k).map_err(|e| format!("Could not save the key: {e}"))?;
    }
    let s = Settings { model, tone, backend };
    std::fs::write(config_dir(&app).join("settings.json"), serde_json::to_string_pretty(&s).unwrap())
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn claude_open_tone_folder(app: AppHandle) -> Result<String, String> {
    let dir = config_dir(&app);
    let file = dir.join("TONE.md");
    if !file.exists() {
        std::fs::write(&file, DEFAULT_GUIDE).map_err(|e| e.to_string())?;
    }
    let _ = std::process::Command::new("explorer").arg(&dir).spawn();
    Ok(file.display().to_string())
}

#[tauri::command]
async fn claude_run(app: AppHandle, webview: tauri::Webview, action: String, tone: String, text: String, instruction: String) -> Result<String, String> {
    if text.trim().is_empty() {
        return Err("There is no text to work with.".into());
    }
    let settings = load_settings(&app);
    // Keep requests a sensible size: long threads are trimmed to the newest part.
    let text: String = text.chars().take(60_000).collect();
    let system = claude::build_system(&action, &tone, &load_guide(&app));
    let user = claude::build_user(&action, &text, &instruction);
    if settings.backend == "api" {
        let key = key_entry()?
            .get_password()
            .map_err(|_| "Add your Anthropic API key in Settings, or switch the connection to your Claude plan.".to_string())?;
        claude::call(&key, &settings.model, &system, &user).await
    } else {
        let dir = config_dir(&app);
        // Stream the reply to the page that asked, so the text appears as Claude writes it.
        let (app2, label) = (app.clone(), webview.label().to_string());
        tauri::async_runtime::spawn_blocking(move || claude_code::call_streaming(&dir, &settings.model, &system, &user,
            |t| { use tauri::Emitter; let _ = app2.emit_to(label.as_str(), "claude-delta", t); }))
            .await
            .map_err(|e| e.to_string())?
    }
}

/// Mailbox chat: the page sends the whole conversation (including tool results) as one transcript.
#[tauri::command]
async fn claude_chat(app: AppHandle, transcript: String) -> Result<String, String> {
    let settings = load_settings(&app);
    let transcript: String = {
        // Keep the newest part if a long conversation grows past ~120k characters.
        let n = transcript.chars().count();
        transcript.chars().skip(n.saturating_sub(120_000)).collect()
    };
    let system = claude::chat_system(&load_guide(&app));
    if settings.backend == "api" {
        let key = key_entry()?
            .get_password()
            .map_err(|_| "Add your Anthropic API key in Settings, or switch the connection to your Claude plan.".to_string())?;
        claude::call(&key, &settings.model, &system, &transcript).await
    } else {
        let dir = config_dir(&app);
        tauri::async_runtime::spawn_blocking(move || claude_code::call(&dir, &settings.model, &system, &transcript))
            .await
            .map_err(|e| e.to_string())?
    }
}

#[tauri::command]
fn claude_connect(app: AppHandle, install: bool) -> Result<(), String> {
    claude_code::connect(&config_dir(&app), install)
}

// ---------- Tabs and instance mode (called from the tab bar) ----------

#[tauri::command]
fn tabs_get(app: AppHandle) -> tabs::TabsView {
    tabs::snapshot(&app)
}

#[tauri::command]
fn tab_select(app: AppHandle, label: String) {
    tabs::select(&app, &label);
}

#[tauri::command]
fn tab_close(app: AppHandle, label: String) {
    tabs::close(&app, &label, false);
}

/// Runs tab work on the main thread and waits for it. Creating a webview while a command holds
/// the main thread hangs on Windows, so tab commands are async and hand the work over.
async fn on_main<T: Send + 'static>(app: &AppHandle, f: impl FnOnce(&AppHandle) -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let a = app.clone();
    app.run_on_main_thread(move || { let _ = tx.send(f(&a)); }).map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || rx.recv().map_err(|e| e.to_string())?)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn tab_duplicate(app: AppHandle, label: String) -> Result<String, String> {
    on_main(&app, move |a| tabs::duplicate(a, &label, INJECT_JS)).await
}

/// Folders for the attachment dropdown: OneDrive and the folders inside it.
#[tauri::command]
fn onedrive_folders() -> serde_json::Value {
    // With NAF OneDrive online folders known, offer only those (not the old synced work folder).
    if let Some((_, folders)) = cloud::folders() {
        let mut list = vec![String::new()];
        list.extend(folders);
        return serde_json::json!({ "label": cloud::LABEL, "folders": list, "prefix": "cloud:" });
    }
    serde_json::json!({ "label": attachments::onedrive_label(), "folders": attachments::onedrive_folders(), "prefix": "onedrive:" })
}

/// OneDrive tab: next file waiting to be uploaded, if any.
#[tauri::command]
fn cloud_next(app: AppHandle) -> Option<cloud::NextItem> {
    cloud::next(&app)
}

/// OneDrive tab: the bytes of a queued file.
#[tauri::command]
fn cloud_file(app: AppHandle, id: u64) -> Result<tauri::ipc::Response, String> {
    cloud::file(&app, id).map(tauri::ipc::Response::new)
}

/// OneDrive tab: how one upload went.
#[tauri::command]
fn cloud_result(app: AppHandle, id: u64, ok: bool, name: String, err: String) {
    cloud::result(&app, id, ok, name, err)
}

/// OneDrive tab: the folders it can see in the work OneDrive.
#[tauri::command]
fn cloud_folders_set(root: String, folders: Vec<String>, shortcuts: Option<std::collections::HashMap<String, String>>) {
    cloud::set_folders(root, folders, shortcuts.unwrap_or_default())
}

/// The page calls this right before clicking Outlook's "Download all".
#[tauri::command]
fn attach_arm(app: AppHandle, webview: tauri::Webview, mode: String, dest: String) -> Result<String, String> {
    attachments::arm(&app, webview.label().to_string(), mode, dest)
}

/// Appends a line to debug.log in the config folder (pages report what they find or fail on).
pub fn log(line: &str) {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let f = base.join(IDENTIFIER).join("debug.log");
    if std::fs::metadata(&f).map(|m| m.len() > 2_000_000).unwrap_or(false) { let _ = std::fs::remove_file(&f); }
    if let Ok(mut h) = std::fs::OpenOptions::new().create(true).append(true).open(&f) {
        use std::io::Write;
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(h, "{t} {line}");
    }
}

#[tauri::command]
fn debug_log(webview: tauri::Webview, msg: String) {
    log(&format!("[{}] {}", webview.label(), msg.chars().take(4000).collect::<String>()));
}

/// Brings back the tab that closed for inactivity, in its old place. False if there is none.
#[tauri::command]
async fn tab_reopen(app: AppHandle) -> Result<bool, String> {
    let r = on_main(&app, |a| tabs::reopen(a, INJECT_JS)).await;
    log(&format!("tab_reopen -> {r:?}"));
    r
}

/// Opens a new tab: "outlook", "onedrive" or an https URL.
#[tauri::command]
async fn tab_new(app: AppHandle, what: String) -> Result<String, String> {
    let url = match what.as_str() {
        "outlook" => OUTLOOK_URL.to_string(),
        "onedrive" => tabs::onedrive_url(),
        u if u.starts_with("https://") => u.to_string(),
        _ => return Err("Only https links can open in a tab.".into()),
    };
    let url = url.parse::<Url>().map_err(|e| e.to_string())?;
    on_main(&app, move |a| tabs::open_at(a, url, INJECT_JS, None, true)).await
}

/// The instance setting lives outside settings.json so it can be read before the app starts.
fn multi_flag() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    base.join(IDENTIFIER).join("allow-multiple-instances")
}

#[tauri::command]
fn instance_mode_get() -> String {
    if multi_flag().exists() { "multiple".into() } else { "one".into() }
}

#[tauri::command]
fn instance_mode_set(mode: String) -> Result<(), String> {
    let f = multi_flag();
    if mode == "multiple" {
        if let Some(d) = f.parent() { std::fs::create_dir_all(d).map_err(|e| e.to_string())?; }
        std::fs::write(&f, "1").map_err(|e| e.to_string())
    } else {
        if f.exists() { std::fs::remove_file(&f).map_err(|e| e.to_string())?; }
        Ok(())
    }
}

// ---------- Theme (Light / Dark / OLED), chosen in the tab bar, applied in every tab ----------

#[tauri::command]
fn theme_get(app: AppHandle) -> String {
    std::fs::read_to_string(config_dir(&app).join("theme.txt")).map(|s| s.trim().to_string()).ok()
        .filter(|s| matches!(s.as_str(), "light" | "dark" | "oled")).unwrap_or_else(|| "dark".into())
}

#[tauri::command]
fn theme_set(app: AppHandle, mode: String) -> Result<(), String> {
    if !matches!(mode.as_str(), "light" | "dark" | "oled") { return Err("unknown theme".into()); }
    std::fs::write(config_dir(&app).join("theme.txt"), &mode).map_err(|e| e.to_string())?;
    use tauri::Emitter;
    app.emit("theme", mode).map_err(|e| e.to_string())
}

/// The tab bar's Claude button opens or closes the Claude panel in the active Outlook tab.
#[tauri::command]
fn claude_toggle(app: AppHandle) -> Result<(), String> {
    use tauri::Emitter;
    let active = tabs::snapshot(&app).active;
    app.emit_to(active.as_str(), "claude-toggle", ()).map_err(|e| e.to_string())
}
// ---------- Quick search over mailbox backups, and Ask Claude search ----------

#[tauri::command]
async fn archive_search(q: String) -> archive::SearchResult {
    tauri::async_runtime::spawn_blocking(move || archive::search(&q, 60)).await.unwrap_or_else(|_| archive::search("", 0))
}

#[tauri::command]
fn archive_get(id: usize) -> Option<archive::Full> {
    archive::get(id)
}

#[tauri::command]
fn archive_reload() {
    archive::reload();
}

/// Turn a plain-English request into an Outlook search plus keywords for the backup search.
#[tauri::command]
async fn claude_search(app: AppHandle, question: String) -> Result<String, String> {
    if question.trim().is_empty() {
        return Err("Type what you are looking for.".into());
    }
    let settings = load_settings(&app);
    let today = chrono_today();
    let system = format!("You turn a mortgage loan officer's plain-English request into email searches. Today is {today}. \
Reply with one JSON object and nothing else: {{\"outlook\": \"...\", \"archive\": \"...\", \"explain\": \"...\"}}. \
\"outlook\": an Outlook on the web search query. Use only these operators when they help: from:, to:, subject:, hasattachments:yes, attachmentnames:, received>=M/D/YYYY, received<=M/D/YYYY, and plain words or \\\"exact phrases\\\". Put a person's or borrower's name as plain words unless the request says who sent or received it. \
\"archive\": 1-4 plain keywords for a simple all-words search of old backups (names first, no operators, no dates). \
\"explain\": a few words describing the search. Never invent names, dates or details that are not in the request.");
    let user = format!("Request: {}", question.trim());
    if settings.backend == "api" {
        let key = key_entry()?
            .get_password()
            .map_err(|_| "Add your Anthropic API key in Settings, or switch the connection to your Claude plan.".to_string())?;
        claude::call(&key, &settings.model, &system, &user).await
    } else {
        let dir = config_dir(&app);
        tauri::async_runtime::spawn_blocking(move || claude_code::call(&dir, &settings.model, &system, &user))
            .await
            .map_err(|e| e.to_string())?
    }
}

fn chrono_today() -> String {
    // UTC date as M/D/YYYY (close enough for "since last month" style requests), no extra crates.
    let days = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() / 86_400).unwrap_or(0) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{m}/{d}/{y}")
}
fn main() {
    let mut builder = tauri::Builder::default();
    if !multi_flag().exists() {
        // Only one instance: a second launch brings the open window to the front instead.
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            if let Some(w) = app.get_window("main") {
                let _ = w.unminimize();
                let _ = w.show();
                let _ = w.set_focus();
            }
        }));
    }
    builder
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .manage(tabs::TabState::default())
        .manage(attachments::AttachMutex::default())
        .manage(cloud::CloudMutex::default())
        .invoke_handler(tauri::generate_handler![
            claude_state, claude_save_settings, claude_run, claude_chat, claude_connect, claude_open_tone_folder,
            tabs_get, tab_select, tab_close, tab_new, tab_reopen, tab_duplicate, debug_log, onedrive_folders, attach_arm, cloud_next, cloud_file, cloud_result, cloud_folders_set, instance_mode_get, instance_mode_set,
            archive_search, archive_get, archive_reload, claude_search, theme_get, theme_set, claude_toggle
        ])
        .setup(|app| {
            let window = tauri::window::WindowBuilder::new(app, "main")
                .title("Teams Desk")
                .inner_size(1280.0, 860.0)
                .min_inner_size(800.0, 500.0)
                .build()?;
            window.add_child(
                WebviewBuilder::new(tabs::TABBAR, WebviewUrl::App("tabs.html".into())).transparent(true),
                LogicalPosition::new(0.0, 0.0),
                LogicalSize::new(1280.0, tabs::BAR_HEIGHT),
            )?;
            // Outlook first and active; OneDrive second, loading in the background.
            tabs::open_at(app.handle(), OUTLOOK_URL.parse().unwrap(), INJECT_JS, None, true)?;
                    tabs::start_idle_sweeper(app.handle().clone());
            // Lay out again once the saved window size and position have been restored.
            let w3 = window.clone();
            std::thread::spawn(move || {
                for ms in [300, 1500] {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                    let w = w3.clone();
                    let _ = w3.run_on_main_thread(move || tabs::layout(&w));
                }
            });
            let w2 = window.clone();
            window.on_window_event(move |e| {
                if let WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } | WindowEvent::Focused(true) = e {
                    tabs::layout(&w2);
                }
            });
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Outlook");
}
