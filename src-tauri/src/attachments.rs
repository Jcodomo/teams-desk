//! Attachment actions. The page triggers Outlook's own "Download all" (one zip of every
//! attachment) after telling us what to do with it; the download handler then catches that zip:
//!
//! - `zip`      save the zip straight to Downloads, no save dialog
//! - `save`     unzip into the chosen folder (a OneDrive folder or Downloads)
//! - `rename`   unzip, let Claude read each document, rename the ones it is sure about with the
//!              Doc Organizer rules, and save them into the chosen folder
//!
//! OneDrive folders are the local synced OneDrive folder, so files saved there upload by
//! themselves through the OneDrive app.

use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

#[derive(Clone)]
pub struct Pending {
    pub mode: String,
    pub dest: PathBuf,
    pub tab: String,
    pub at: Instant,
    pub file: Option<PathBuf>,
    /// Upload into this NAF OneDrive folder (relative to the library root) instead of saving locally.
    pub cloud: Option<String>,
}

#[derive(Default)]
pub struct AttachState {
    pub pending: Option<Pending>,
}

pub type AttachMutex = Mutex<AttachState>;

/// Doc Organizer's document types.
pub const DOC_TYPES: &[&str] = &[
    "W-2", "1099", "Pay Stub", "Bank Statement", "Tax Return", "Driver's License", "Photo ID", "Award Letter",
    "Social Security", "Pension Statement", "Mortgage Statement", "Homeowners Insurance", "Purchase Contract",
    "Gift Letter", "VOE", "LOE", "Appraisal", "Credit Report", "AUS Findings", "Closing Disclosure",
    "Business Tax Return", "Profit & Loss", "K-1", "Retirement Statement", "Investment Statement",
    "Gift Donor Proof", "Earnest Money", "VOD", "Passport", "Green Card", "Visa", "SSN Card", "VA COE", "DD-214",
    "Flood Insurance", "Property Tax Bill", "HOA Statement", "Title Commitment", "Loan Estimate",
    "Divorce Decree", "Child Support",
];

/// The work (Business) OneDrive first, the personal one only when no work one is synced.
/// The env var is often empty, so also look for the "OneDrive - <Company>" folder.
pub fn onedrive_root() -> Option<PathBuf> {
    if let Some(home) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        if let Ok(rd) = std::fs::read_dir(&home) {
            let mut work: Vec<PathBuf> = rd.flatten().map(|e| e.path())
                .filter(|p| p.is_dir() && p.file_name().and_then(|n| n.to_str()).map(|n| n.starts_with("OneDrive - ")).unwrap_or(false))
                .collect();
            // New American Funding first, then any other work OneDrive.
            work.sort_by_key(|p| {
                let n = p.to_string_lossy().to_lowercase();
                (!(n.contains("new american funding") || n.contains(" naf")), n)
            });
            if let Some(p) = work.into_iter().next() { return Some(p); }
        }
    }
    ["OneDrive", "OneDriveConsumer"].iter()
        .filter_map(|k| std::env::var_os(k).map(PathBuf::from))
        .find(|p| p.is_dir())
}

/// Short name shown in the folder picker, e.g. "Nationwide Mortgage Bankers".
pub fn onedrive_label() -> String {
    onedrive_root().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .map(|n| n.strip_prefix("OneDrive - ").map(|s| format!("OneDrive ({s})")).unwrap_or(n))
        .unwrap_or_else(|| "OneDrive".into())
}

pub fn downloads_dir() -> PathBuf {
    std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("Downloads")).unwrap_or_else(std::env::temp_dir)
}

/// Folders offered in the dropdown: OneDrive itself and two levels below it.
pub fn onedrive_folders() -> Vec<String> {
    let Some(root) = onedrive_root() else { return vec![] };
    let mut out = vec![String::new()];
    fn walk(root: &Path, dir: &Path, depth: u32, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path())
            .filter(|p| p.is_dir() && !p.file_name().and_then(|n| n.to_str()).map(|n| n.starts_with('.')).unwrap_or(true))
            .collect();
        dirs.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
        for d in dirs {
            if let Ok(rel) = d.strip_prefix(root) { out.push(rel.to_string_lossy().replace('\\', "/")); }
            if depth < 4 { walk(root, &d, depth + 1, out); }
            if out.len() > 5000 { return; }
        }
    }
    walk(&root, &root, 1, &mut out);
    out
}

/// Resolves the dropdown value: "downloads" or a folder relative to OneDrive.
pub fn resolve_dest(choice: &str) -> Result<PathBuf, String> {
    if choice.is_empty() || choice == "downloads" { return Ok(downloads_dir()); }
    let root = onedrive_root().ok_or("OneDrive isn't set up on this PC.")?;
    let rel = choice.strip_prefix("onedrive:").unwrap_or(choice);
    if rel.split(['/', '\\']).any(|p| p == "..") { return Err("Bad folder.".into()); }
    let p = if rel.is_empty() { root } else { root.join(rel) };
    if !p.is_dir() { return Err(format!("Folder not found: {}", p.display())); }
    Ok(p)
}

fn work_root() -> PathBuf {
    let d = std::env::temp_dir().join("outlook-desk-attachments");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Called by the page just before it clicks Outlook's "Download all".
pub fn arm(app: &AppHandle, tab: String, mode: String, dest: String) -> Result<String, String> {
    if !["zip", "save", "rename"].contains(&mode.as_str()) { return Err("Unknown action.".into()); }
    let cloud = if mode == "zip" { None } else { dest.strip_prefix("cloud:").map(String::from) };
    if let Some(rel) = &cloud {
        if rel.split('/').any(|p| p == "..") { return Err("Bad folder.".into()); }
        crate::cloud::folders().ok_or("Open the OneDrive tab once so the app can see your NAF OneDrive folders.")?;
    }
    let (dest, shown) = match &cloud {
        Some(rel) => {
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
            let d = work_root().join(format!("upload-{stamp}"));
            std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
            (d, if rel.is_empty() { crate::cloud::LABEL.to_string() } else { format!("{} / {rel}", crate::cloud::LABEL) })
        }
        None => {
            let d = if mode == "zip" { downloads_dir() } else { resolve_dest(&dest)? };
            let s = d.display().to_string();
            (d, s)
        }
    };
    app.state::<AttachMutex>().lock().unwrap().pending = Some(Pending { mode, dest, tab, at: Instant::now(), file: None, cloud });
    Ok(shown)
}

/// Download "Requested": redirect an armed download into the work folder. Returns true to allow.
pub fn on_requested(app: &AppHandle, destination: &mut PathBuf) -> bool {
    let st = app.state::<AttachMutex>();
    let mut st = st.lock().unwrap();
    if let Some(p) = st.pending.as_mut() {
        if p.file.is_none() && p.at.elapsed() < Duration::from_secs(90) {
            let name = destination.file_name().map(|n| n.to_owned()).unwrap_or_else(|| "attachments.zip".into());
            let dir = work_root().join(format!("{}", p.at.elapsed().as_nanos() ^ std::process::id() as u128));
            let _ = std::fs::create_dir_all(&dir);
            *destination = dir.join(name);
            p.file = Some(destination.clone());
        }
    }
    true
}

/// Download "Finished": process the armed download in the background.
pub fn on_finished(app: &AppHandle, path: Option<PathBuf>, success: bool) {
    let job = {
        let st = app.state::<AttachMutex>();
        let mut st = st.lock().unwrap();
        match &st.pending {
            Some(p) if p.file.is_some() && (path.is_none() || path == p.file) => st.pending.take(),
            _ => None,
        }
    };
    let Some(job) = job else {
        // An ordinary download (not one of our Save actions): open PDFs and documents right away.
        if success {
            if let Some(p) = path.filter(|p| p.is_file()) {
                let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
                if matches!(ext.as_str(), "pdf" | "docx" | "doc" | "xlsx" | "xls" | "jpg" | "jpeg" | "png" | "txt" | "csv") {
                    let _ = std::process::Command::new("explorer").arg(&p).spawn();
                }
            }
        }
        return;
    };
    let app = app.clone();
    std::thread::spawn(move || {
        let tab = job.tab.clone();
        let msg = if !success { Err("The download didn't finish.".to_string()) } else { process(&app, &job) };
        let _ = app.emit_to(tab.as_str(), "attach-status", match msg { Ok(m) => (true, m), Err(e) => (false, e) });
    });
}

fn status(app: &AppHandle, tab: &str, msg: &str) {
    let _ = app.emit_to(tab, "attach-status", (true, msg.to_string()));
}

fn process(app: &AppHandle, job: &Pending) -> Result<String, String> {
    let file = job.file.clone().ok_or("No file.")?;
    let is_zip = file.extension().map(|e| e.eq_ignore_ascii_case("zip")).unwrap_or(false);
    if job.mode == "zip" {
        let to = unique(&job.dest, &file.file_name().unwrap().to_string_lossy());
        move_file(&file, &to)?;
        return Ok(format!("Saved {}", to.display()));
    }
    let files = if is_zip { unzip(&file)? } else { vec![file.clone()] };
    if files.is_empty() { return Err("The download had no files in it.".into()); }
    let mut saved = 0;
    let mut renamed = 0;
    let mut kept: Vec<String> = vec![];
    let mut used: Vec<String> = vec![];
    let mut staged: Vec<(PathBuf, String)> = vec![];
    for (i, f) in files.iter().enumerate() {
        let orig = f.file_name().unwrap().to_string_lossy().to_string();
        let mut name = orig.clone();
        if job.mode == "rename" {
            status(app, &job.tab, &format!("Reading {} of {}: {orig}", i + 1, files.len()));
            match classify(app, f) {
                Some(n) => { name = n; renamed += 1; }
                None => kept.push(orig.clone()),
            }
        }
        // Same names within one batch get " (2)", " (3)" like Doc Organizer.
        let mut candidate = name.clone();
        let mut n = 1;
        while used.iter().any(|u| u.eq_ignore_ascii_case(&candidate)) {
            n += 1;
            candidate = with_suffix(&name, n);
        }
        used.push(candidate.clone());
        let to = unique(&job.dest, &candidate);
        move_file(f, &to)?;
        staged.push((to, candidate.clone()));
        saved += 1;
    }
    if let Some(rel) = &job.cloud {
        let mut note = String::new();
        if job.mode == "rename" {
            note = format!(". Renamed {renamed}");
            if !kept.is_empty() { note.push_str(&format!("; kept the original name on {} (not sure enough)", kept.len())); }
        }
        return crate::cloud::enqueue(app, &job.tab, staged, rel, note, crate::INJECT_JS);
    }
    let mut msg = format!("Saved {saved} file{} to {}", if saved == 1 { "" } else { "s" }, job.dest.display());
    if job.mode == "rename" {
        msg.push_str(&format!(". Renamed {renamed}"));
        if !kept.is_empty() { msg.push_str(&format!("; kept the original name on {} (not sure enough)", kept.len())); }
    }
    Ok(msg)
}

fn with_suffix(name: &str, n: u32) -> String {
    match name.rfind('.') {
        Some(i) if i > 0 => format!("{} ({n}){}", &name[..i], &name[i..]),
        _ => format!("{name} ({n})"),
    }
}

/// A free path in `dir` for `name`, adding " (2)" etc. if a file already exists.
fn unique(dir: &Path, name: &str) -> PathBuf {
    let mut p = dir.join(name);
    let mut n = 1;
    while p.exists() { n += 1; p = dir.join(with_suffix(name, n)); }
    p
}

fn move_file(from: &Path, to: &Path) -> Result<(), String> {
    if std::fs::rename(from, to).is_ok() { return Ok(()); }
    std::fs::copy(from, to).map_err(|e| format!("Couldn't save {}: {e}", to.display()))?;
    let _ = std::fs::remove_file(from);
    Ok(())
}

fn unzip(zip_path: &Path) -> Result<Vec<PathBuf>, String> {
    let dir = zip_path.with_extension("files");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let f = std::fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| format!("Couldn't open the zip: {e}"))?;
    let mut out = vec![];
    for i in 0..z.len() {
        let mut e = z.by_index(i).map_err(|e| e.to_string())?;
        if e.is_dir() { continue; }
        // Flatten: keep the file name only, never a path from inside the zip.
        let Some(name) = e.enclosed_name().and_then(|p| p.file_name().map(|n| n.to_owned())) else { continue };
        let target = unique(&dir, &name.to_string_lossy());
        let mut w = std::fs::File::create(&target).map_err(|e| e.to_string())?;
        std::io::copy(&mut e, &mut w).map_err(|e| e.to_string())?;
        out.push(target);
    }
    Ok(out)
}

#[derive(Deserialize, Default)]
struct Detected {
    #[serde(default)] full_name: String,
    #[serde(default)] doc_type: String,
    #[serde(default)] year: String,
    #[serde(default)] pay_date: String,
    #[serde(default)] bank_name: String,
    #[serde(default)] statement_range: String,
    #[serde(default)] confidence: String,
}

const CLASSIFY_SYSTEM: &str = "You read one mortgage document and identify it. Use the Read tool on the file path you are given. \
Reply with ONLY a JSON object, no other text: \
{\"full_name\": borrower's full name as printed, \"doc_type\": one of DOC_TYPES or \"Other\", \"year\": the document's year (YYYY), \
\"pay_date\": for a Pay Stub the pay date as YYYY-MM-DD else \"\", \"bank_name\": for a Bank Statement the bank's short name else \"\", \
\"statement_range\": for a Bank Statement the period as \"MM.DD - MM.DD\" else \"\", \"confidence\": \"high\", \"medium\" or \"low\"}. \
Say \"low\" whenever you are unsure of the type, the name or the date. Never guess a name.";

/// Returns the Doc Organizer name, or None when Claude isn't sure or a part is missing.
fn classify(app: &AppHandle, file: &Path) -> Option<String> {
    let cfg = crate::config_dir(app);
    let model = crate::load_settings(app).model;
    let system = CLASSIFY_SYSTEM.replace("DOC_TYPES", &DOC_TYPES.join(", "));
    let user = format!("File: {}", file.display());
    let out = crate::claude_code::call_reading(&cfg, &model, &system, &user, file.parent()?).ok()?;
    let start = out.find('{')?;
    let end = out.rfind('}')?;
    let d: Detected = serde_json::from_str(&out[start..=end]).ok()?;
    if d.confidence.to_lowercase() != "high" { return None; }
    let doc_type = DOC_TYPES.iter().find(|t| t.eq_ignore_ascii_case(d.doc_type.trim()))?;
    let ext = file.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let year = if *doc_type == "Pay Stub" && !d.pay_date.trim().is_empty() { d.pay_date.clone() } else { d.year.clone() };
    let parts: Vec<String> = if *doc_type == "Bank Statement" {
        vec!["Bank Statement".into(), d.full_name, d.bank_name, year, d.statement_range]
    } else {
        vec![d.full_name, doc_type.to_string(), year]
    };
    let parts: Vec<String> = parts.iter().map(|p| clean(p)).collect();
    if parts.iter().any(|p| p.is_empty()) { return None; } // only rename when every part is known
    Some(parts.join(" - ") + &ext)
}

/// Doc Organizer's clean(): drop characters Windows forbids, collapse spaces.
fn clean(s: &str) -> String {
    let s: String = s.chars().filter(|c| !"\\/:*?\"<>|".contains(*c)).collect();
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn suffix_and_clean() {
        assert_eq!(with_suffix("a.pdf", 2), "a (2).pdf");
        assert_eq!(with_suffix("noext", 3), "noext (3)");
        assert_eq!(clean(" Jane  Doe: W/2 "), "Jane Doe W2");
    }
}
