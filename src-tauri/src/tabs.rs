//! In-app tabs: one window, a small tab bar webview on top, and one webview per tab.
//! Links that Outlook opens in a new window (OneDrive, SharePoint, attachments, web links)
//! become new tabs here instead of separate windows. Microsoft sign-in popups stay popups,
//! because they need their opener.
//!
//! Tabs other than the first (Outlook) close themselves after a stretch of inactivity to save
//! memory. A closed tab is remembered with its place and address, and + brings it back there.

use serde::Serialize;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::webview::{DownloadEvent, NewWindowResponse, PageLoadEvent};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Url, Webview, WebviewBuilder, WebviewUrl, Window,
};

pub const BAR_HEIGHT: f64 = 36.0;
pub const TABBAR: &str = "tabbar";
/// A background tab that hasn't been looked at for this long is closed (and can be reopened).
pub const IDLE_CLOSE: Duration = Duration::from_secs(15 * 60);

#[derive(Clone, Serialize)]
pub struct Tab {
    pub label: String,
    pub title: String,
    pub url: String,
    #[serde(skip)]
    pub last_seen: Option<Instant>,
}

/// A tab closed for inactivity, kept so + can restore it in the same place.
#[derive(Clone, Serialize)]
pub struct Closed {
    pub index: usize,
    pub title: String,
    pub url: String,
}

#[derive(Default)]
pub struct Tabs {
    pub list: Vec<Tab>,
    pub active: String,
    pub next: u32,
    pub closed: Vec<Closed>,
}

pub type TabState = Mutex<Tabs>;

#[derive(Clone, Serialize)]
pub struct TabsView {
    pub tabs: Vec<Tab>,
    pub active: String,
    pub closed: Vec<Closed>,
}

/// Sign-in and auth popups must stay real popups so they can talk back to their opener.
pub fn is_auth_popup(url: &Url) -> bool {
    let host = url.host_str().unwrap_or("");
    host.starts_with("login.") || host.contains("login.microsoftonline") || host.contains("login.live")
        || host.starts_with("account.") || url.scheme() == "about"
}

/// Short title for a tab until the page reports its own.
pub fn guess_title(url: &Url) -> String {
    let host = url.host_str().unwrap_or("");
    if host.contains("onedrive") || host.contains("-my.sharepoint") { "OneDrive".into() }
    else if host.contains("sharepoint") { "SharePoint".into() }
    else if host.contains("outlook") { "Outlook".into() }
    else if host.contains("teams") { "Teams".into() }
    else { host.trim_start_matches("www.").to_string() }
}

pub fn snapshot(app: &AppHandle) -> TabsView {
    let st = app.state::<TabState>();
    let st = st.lock().unwrap();
    TabsView { tabs: st.list.clone(), active: st.active.clone(), closed: st.closed.clone() }
}

pub fn emit(app: &AppHandle) {
    let _ = app.emit_to(TABBAR, "tabs-changed", snapshot(app));
}

/// Places the tab bar and the active tab; parks the rest off-screen.
/// The lock is released before touching any webview: moving a webview can raise window
/// events that call back into this function.
pub fn layout(window: &Window) {
    let app = window.app_handle();
    let Ok(size) = window.inner_size() else { return };
    let scale = window.scale_factor().unwrap_or(1.0);
    let w = size.width as f64 / scale;
    let h = size.height as f64 / scale;
    if w < 50.0 || h < 50.0 { return; } // minimized
    let (labels, active) = {
        let st = app.state::<TabState>();
        let st = st.lock().unwrap();
        (st.list.iter().map(|t| t.label.clone()).collect::<Vec<_>>(), st.active.clone())
    };
    if let Some(bar) = app.get_webview(TABBAR) {
        let _ = bar.set_position(LogicalPosition::new(0.0, 0.0));
        let _ = bar.set_size(LogicalSize::new(w, BAR_HEIGHT));
    }
    let body = LogicalSize::new(w, (h - BAR_HEIGHT).max(100.0));
    for label in labels {
        if let Some(wv) = app.get_webview(&label) {
            // Inactive tabs stay alive off-screen: WebView2 can stay blank after hide/show.
            let x = if label == active { 0.0 } else { -20000.0 };
            let _ = wv.set_position(LogicalPosition::new(x, BAR_HEIGHT));
            if label == active {
                // WebView2 can keep a stale viewport for a webview that was parked off-screen or
                // moved between monitors with different scaling, so full-screen overlays inside
                // the page (OneDrive's file preview) come out cut short. A one-pixel nudge makes it
                // re-measure, and a resize event tells the page to lay itself out again.
                let _ = wv.set_size(LogicalSize::new(body.width, body.height - 1.0));
                let _ = wv.set_size(body);
                let _ = wv.eval("window.dispatchEvent(new Event('resize'))");
            } else {
                let _ = wv.set_size(body);
            }
        }
    }
}

/// Opens `url` in a new tab at `index` (end if None). Switches to it when `focus` is set.
pub fn open_at(app: &AppHandle, url: Url, inject: &'static str, index: Option<usize>, focus: bool) -> Result<String, String> {
    let window = app.get_window("main").ok_or("no main window")?;
    let label = {
        let st = app.state::<TabState>();
        let mut st = st.lock().unwrap();
        st.next += 1;
        let label = format!("tab-{}", st.next);
        let tab = Tab { label: label.clone(), title: guess_title(&url), url: url.to_string(), last_seen: Some(Instant::now()) };
        let i = index.unwrap_or(st.list.len()).min(st.list.len());
        st.list.insert(i, tab);
        if focus || st.active.is_empty() { st.active = label.clone(); }
        label
    };
    let app_nw = app.clone();
    let app_title = app.clone();
    let app_load = app.clone();
    let app_dl = app.clone();
    let builder = WebviewBuilder::new(&label, WebviewUrl::External(url))
        .initialization_script(inject)
        // Let pages handle dropped files themselves (Outlook attachments), like in a browser.
        .disable_drag_drop_handler()
        .on_new_window(move |u, _features| {
            if is_auth_popup(&u) {
                return NewWindowResponse::Allow;
            }
            let app = app_nw.clone();
            let _ = app_nw.run_on_main_thread(move || { let _ = open_at(&app, u, inject, None, true); });
            NewWindowResponse::Deny
        })
        .on_download(move |_wv, ev| match ev {
            DownloadEvent::Requested { destination, .. } => crate::attachments::on_requested(&app_dl, destination),
            DownloadEvent::Finished { path, success, .. } => {
                crate::attachments::on_finished(&app_dl, path, success);
                true
            }
            _ => true,
        })
        .on_document_title_changed(move |wv: Webview, title: String| {
            update(&app_title, wv.label(), Some(title), None);
        })
        .on_page_load(move |wv, p| {
            if p.event() == PageLoadEvent::Finished {
                update(&app_load, wv.label(), None, Some(p.url().to_string()));
            }
        });
    // Start off-screen; layout() moves it into place if it is the active tab.
    crate::log(&format!("open tab {label}"));
    let wv = window
        .add_child(builder, LogicalPosition::new(-20000.0, BAR_HEIGHT), LogicalSize::new(1200.0, 800.0))
        .map_err(|e| e.to_string())?;
    crate::ctxmenu::attach(&wv);
    layout(&window);
    emit(app);
    Ok(label)
}

fn update(app: &AppHandle, label: &str, title: Option<String>, url: Option<String>) {
    {
        let st = app.state::<TabState>();
        let mut st = st.lock().unwrap();
        if let Some(t) = st.list.iter_mut().find(|t| t.label == label) {
            if let Some(title) = title.filter(|s| !s.trim().is_empty()) { t.title = title; }
            if let Some(url) = url {
                remember_onedrive(&url);
                t.url = url;
            }
        }
    }
    emit(app);
}

pub fn select(app: &AppHandle, label: &str) {
    {
        let st = app.state::<TabState>();
        let mut st = st.lock().unwrap();
        if !st.list.iter().any(|t| t.label == label) { return; }
        let now = Instant::now();
        let prev = st.active.clone();
        for t in st.list.iter_mut() {
            if t.label == prev || t.label == label { t.last_seen = Some(now); }
        }
        st.active = label.to_string();
    }
    if let Some(w) = app.get_window("main") { layout(&w); }
    if let Some(wv) = app.get_webview(label) { let _ = wv.set_focus(); }
    emit(app);
}

/// Closes a tab. The first (Outlook) tab can't be closed. `remember` keeps it for +.
pub fn close(app: &AppHandle, label: &str, remember: bool) {
    let next_active = {
        let st = app.state::<TabState>();
        let mut st = st.lock().unwrap();
        let Some(i) = st.list.iter().position(|t| t.label == label) else { return };
        if i == 0 { return; }
        let t = st.list.remove(i);
        crate::log(&format!("close tab {label} remember={remember}"));
        if remember {
            st.closed.retain(|c| c.url != t.url);
            st.closed.push(Closed { index: i, title: t.title, url: t.url });
        }
        if st.active == label {
            let j = i.min(st.list.len() - 1);
            st.active = st.list[j].label.clone();
        }
        st.active.clone()
    };
    // Show the next tab first, then tear the old webview down off-screen so closing feels instant.
    let old = app.get_webview(label);
    if let Some(wv) = &old { let _ = wv.set_position(LogicalPosition::new(-20000.0, BAR_HEIGHT)); }
    select(app, &next_active);
    if let Some(wv) = old {
        let a = app.clone();
        let _ = a.run_on_main_thread(move || { let _ = wv.close(); });
    }
}

/// Brings back the most recently idle-closed tab in its old place. Returns false if none.
pub fn reopen(app: &AppHandle, inject: &'static str) -> Result<bool, String> {
    let c = {
        let st = app.state::<TabState>();
        let mut st = st.lock().unwrap();
        st.closed.pop()
    };
    let Some(c) = c else { return Ok(false) };
    let url = c.url.parse::<Url>().map_err(|e| e.to_string())?;
    open_at(app, url, inject, Some(c.index), true)?;
    Ok(true)
}

/// IDLE_CLOSE, or OUTLOOK_DESK_IDLE_SECS when set (for testing).
fn idle_close() -> Duration {
    std::env::var("OUTLOOK_DESK_IDLE_SECS").ok().and_then(|v| v.parse().ok()).map(Duration::from_secs).unwrap_or(IDLE_CLOSE)
}

/// Closes background tabs (never the first) that haven't been looked at for IDLE_CLOSE.
pub fn start_idle_sweeper(app: AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(if idle_close() < Duration::from_secs(120) { 5 } else { 30 }));
        let stale: Vec<String> = {
            let st = app.state::<TabState>();
            let st = st.lock().unwrap();
            st.list.iter().skip(1)
                .filter(|t| t.label != st.active && t.last_seen.map(|s| s.elapsed() >= idle_close()).unwrap_or(false))
                .map(|t| t.label.clone())
                .collect()
        };
        for label in stale {
            let a = app.clone();
            let _ = app.run_on_main_thread(move || close(&a, &label, true));
        }
    });
}

/// Opens a copy of a tab right after it.
pub fn duplicate(app: &AppHandle, label: &str, inject: &'static str) -> Result<String, String> {
    let (url, i) = {
        let st = app.state::<TabState>();
        let st = st.lock().unwrap();
        let i = st.list.iter().position(|t| t.label == label).ok_or("No such tab.")?;
        (st.list[i].url.clone(), i)
    };
    let url = match app.get_webview(label).and_then(|w| w.url().ok()) { Some(u) => u, None => url.parse::<Url>().map_err(|e| e.to_string())? };
    open_at(app, url, inject, Some(i + 1), true)
}

fn onedrive_file() -> std::path::PathBuf {
    let base = std::env::var_os("APPDATA").map(std::path::PathBuf::from).unwrap_or_else(|| ".".into());
    base.join("com.jcodomo.outlook-desk").join("onedrive-url.txt")
}

/// Remembers the work OneDrive address (https://<org>-my.sharepoint.com/...) the first time a
/// OneDrive page loads, so the OneDrive tab opens there directly from then on.
fn remember_onedrive(url: &str) {
    let Ok(u) = url.parse::<Url>() else { return };
    let host = u.host_str().unwrap_or("");
    if !host.ends_with("-my.sharepoint.com") { return; }
    let home = format!("https://{host}/");
    if std::fs::read_to_string(onedrive_file()).map(|s| s.trim() == home).unwrap_or(false) { return; }
    let _ = std::fs::write(onedrive_file(), &home);
    crate::log(&format!("remembered OneDrive {home}"));
}

/// The OneDrive address to open: the remembered work OneDrive, else Microsoft 365's launcher
/// for OneDrive (which signs in with the Outlook account and then is remembered).
pub fn onedrive_url() -> String {
    std::fs::read_to_string(onedrive_file()).ok().map(|s| s.trim().to_string())
        .filter(|s| s.starts_with("https://"))
        .unwrap_or_else(|| "https://www.office.com/launch/onedrive".to_string())
}
