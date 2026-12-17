//! Direct upload to the work OneDrive (SharePoint) without the OneDrive sync app.
//!
//! The OneDrive tab is already signed in to the work account. Its page script asks for queued
//! files (`cloud_next`), reads each file's bytes (`cloud_file`), uploads it with SharePoint's REST
//! API using the page's own sign-in, and reports back (`cloud_result`). The same script sends the
//! folder list it can see (`cloud_folders_set`) so the attachment picker can offer those folders.

use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager};

pub struct Item {
    pub id: u64,
    pub path: PathBuf,
    pub name: String,
    pub folder: String,
    pub batch: u64,
}

pub struct Batch {
    pub tab: String,
    pub total: usize,
    pub done: usize,
    pub ok: usize,
    pub failed: Vec<String>,
    pub shown: String,
    pub note: String,
}

#[derive(Default)]
pub struct Cloud {
    pub queue: Vec<Item>,
    pub inflight: HashMap<u64, Item>,
    pub batches: HashMap<u64, Batch>,
    pub next: u64,
}

pub type CloudMutex = Mutex<Cloud>;

#[derive(Serialize)]
pub struct NextItem {
    pub id: u64,
    pub name: String,
    pub folder: String,
}

fn folders_file() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let d = base.join("com.jcodomo.outlook-desk");
    let _ = std::fs::create_dir_all(&d);
    d.join("cloud-folders.json")
}

/// Saved by the OneDrive tab: the library root (e.g. /personal/x/Documents) and folders under it.
pub fn set_folders(root: String, folders: Vec<String>, shortcuts: HashMap<String, String>) {
    let _ = std::fs::write(folders_file(), serde_json::json!({ "root": root, "folders": folders, "shortcuts": shortcuts }).to_string());
}

/// Server path for a picker folder: under your library, or inside a shared-folder shortcut.
fn server_path(root: &str, rel: &str) -> String {
    if rel.is_empty() { return root.to_string(); }
    let (first, rest) = rel.split_once('/').unwrap_or((rel, ""));
    let shortcut = std::fs::read_to_string(folders_file()).ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v["shortcuts"][first].as_str().map(String::from));
    match shortcut {
        Some(base) if rest.is_empty() => base,
        Some(base) => format!("{base}/{rest}"),
        None => format!("{root}/{rel}"),
    }
}

/// (root, folders relative to root) last reported by the OneDrive tab.
pub fn folders() -> Option<(String, Vec<String>)> {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(folders_file()).ok()?).ok()?;
    let root = v["root"].as_str()?.to_string();
    let list = v["folders"].as_array()?.iter().filter_map(|s| s.as_str().map(String::from)).collect();
    Some((root, list))
}

pub const LABEL: &str = "NAF OneDrive";

fn has_onedrive_tab(app: &AppHandle) -> bool {
    app.webviews().values().any(|w| w.url().ok().and_then(|u| u.host_str().map(|h| h.ends_with("-my.sharepoint.com"))).unwrap_or(false))
}

/// Queues files for upload into `rel` (a folder relative to the library root).
pub fn enqueue(app: &AppHandle, tab: &str, files: Vec<(PathBuf, String)>, rel: &str, note: String, inject: &'static str) -> Result<String, String> {
    let (root, _) = folders().ok_or("Open the OneDrive tab once so the app can see your NAF OneDrive folders.")?;
    let folder = server_path(&root, rel);
    let shown = if rel.is_empty() { LABEL.to_string() } else { format!("{LABEL} / {rel}") };
    let n = files.len();
    {
        let st = app.state::<CloudMutex>();
        let mut st = st.lock().unwrap();
        st.next += 1;
        let batch = st.next;
        st.batches.insert(batch, Batch { tab: tab.to_string(), total: n, done: 0, ok: 0, failed: vec![], shown: shown.clone(), note });
        for (path, name) in files {
            st.next += 1;
            let id = st.next;
            st.queue.push(Item { id, path, name, folder: folder.clone(), batch });
        }
    }
    if !has_onedrive_tab(app) {
        let a = app.clone();
        let _ = app.run_on_main_thread(move || {
            let _ = crate::tabs::open_at(&a, crate::tabs::onedrive_url().parse().unwrap(), inject, None, false);
        });
    }
    Ok(format!("Uploading {n} file{} to {shown}…", if n == 1 { "" } else { "s" }))
}

pub fn next(app: &AppHandle) -> Option<NextItem> {
    let st = app.state::<CloudMutex>();
    let mut st = st.lock().unwrap();
    if st.queue.is_empty() { return None; }
    let it = st.queue.remove(0);
    let out = NextItem { id: it.id, name: it.name.clone(), folder: it.folder.clone() };
    st.inflight.insert(it.id, it);
    Some(out)
}

pub fn file(app: &AppHandle, id: u64) -> Result<Vec<u8>, String> {
    let path = {
        let st = app.state::<CloudMutex>();
        let st = st.lock().unwrap();
        st.inflight.get(&id).map(|i| i.path.clone()).ok_or("Unknown upload.")?
    };
    std::fs::read(&path).map_err(|e| e.to_string())
}

pub fn result(app: &AppHandle, id: u64, ok: bool, name: String, err: String) {
    let st = app.state::<CloudMutex>();
    let mut st = st.lock().unwrap();
    let Some(it) = st.inflight.remove(&id) else { return };
    if ok { let _ = std::fs::remove_file(&it.path); }
    let finished = {
        let Some(b) = st.batches.get_mut(&it.batch) else { return };
        b.done += 1;
        if ok { b.ok += 1 } else { b.failed.push(format!("{name}: {err}")) }
        let _ = app.emit_to(b.tab.as_str(), "attach-status", (true, format!("Uploading to {}: {} of {}", b.shown, b.done, b.total)));
        b.done >= b.total
    };
    if finished {
        let b = st.batches.remove(&it.batch).unwrap();
        let mut msg = format!("Uploaded {} file{} to {}{}", b.ok, if b.ok == 1 { "" } else { "s" }, b.shown, b.note);
        if !b.failed.is_empty() {
            msg.push_str(&format!(". {} failed (kept in {}): {}", b.failed.len(),
                it.path.parent().map(|p| p.display().to_string()).unwrap_or_default(), b.failed.join("; ")));
        }
        let _ = app.emit_to(b.tab.as_str(), "attach-status", (b.failed.is_empty(), msg));
    }
}
