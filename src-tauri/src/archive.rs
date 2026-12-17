//! Quick search over the mailbox backups made by Export-MailArchive.ps1
//! (Documents\MailArchive-<mailbox>-<date>\emails.json). The newest backup of each
//! mailbox is loaded once into memory; borrower matches rank first.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

const BODY_KEEP: usize = 4000;

#[derive(Deserialize)]
struct RawFile {
    meta: RawMeta,
    messages: Vec<RawMsg>,
}
#[derive(Deserialize)]
struct RawMeta {
    mailbox: String,
}
#[derive(Deserialize)]
struct RawMsg {
    #[serde(default)] d: String,
    #[serde(default)] f: String,
    #[serde(default, rename = "fn")] from_name: String,
    #[serde(default)] fe: String,
    #[serde(default)] to: String,
    #[serde(default)] cc: String,
    #[serde(default)] s: String,
    #[serde(default)] b: String,
    #[serde(default)] br: serde_json::Value,
    #[serde(default)] a: serde_json::Value,
}

struct Msg {
    mailbox: u8,
    d: String,
    folder: String,
    from_name: String,
    from_email: String,
    to: String,
    subject: String,
    body: String,
    borrower: String,
    attachments: String,
    // lower-cased search fields
    l_br: String,
    l_people: String,
    l_subj: String,
    l_body: String,
}

struct Index {
    mailboxes: Vec<String>,
    msgs: Vec<Msg>,
    /// Word index: every word (lower-case, accents removed) -> the emails that contain it, sorted.
    /// A search term matches words that start with it, so "rizz" finds Rizzolo without scanning every email.
    words: std::collections::BTreeMap<String, Vec<u32>>,
}

/// Lower-case and drop accents (é -> e, ñ -> n) so names match however they were typed.
fn fold(s: &str) -> String {
    s.chars().flat_map(|c| c.to_lowercase()).map(|c| match c {
        'à'|'á'|'â'|'ã'|'ä'|'å' => 'a', 'ç' => 'c', 'è'|'é'|'ê'|'ë' => 'e', 'ì'|'í'|'î'|'ï' => 'i',
        'ñ' => 'n', 'ò'|'ó'|'ô'|'õ'|'ö' => 'o', 'ù'|'ú'|'û'|'ü' => 'u', 'ý'|'ÿ' => 'y', c => c }).collect()
}

fn tokens(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty())
}

static INDEX: OnceLock<Mutex<Option<Result<Index, String>>>> = OnceLock::new();

fn slot() -> &'static Mutex<Option<Result<Index, String>>> {
    INDEX.get_or_init(|| Mutex::new(None))
}

fn val_text(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(a) => a.iter().map(val_text).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", "),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// Newest emails.json per mailbox under Documents.
fn archive_files() -> Vec<PathBuf> {
    let docs = dirs_documents();
    let mut best: std::collections::BTreeMap<String, (String, PathBuf)> = Default::default();
    if let Ok(rd) = std::fs::read_dir(&docs) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let Some(rest) = name.strip_prefix("MailArchive-") else { continue };
            let file = e.path().join("emails.json");
            // A backup is finished once emails.html exists (written after emails.json).
            if !file.is_file() || !e.path().join("emails.html").is_file() { continue; }
            // rest = <mailbox>-<yyyymmdd>-<hhmm>
            let mut parts: Vec<&str> = rest.rsplitn(3, '-').collect();
            parts.reverse();
            if parts.len() != 3 { continue; }
            let (mb, stamp) = (parts[0].to_string(), format!("{}{}", parts[1], parts[2]));
            if best.get(&mb).map_or(true, |(s, _)| stamp > *s) {
                best.insert(mb, (stamp, file));
            }
        }
    }
    best.into_values().map(|(_, p)| p).collect()
}

fn dirs_documents() -> PathBuf {
    std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join("Documents")).unwrap_or_else(|| PathBuf::from("."))
}

fn build() -> Result<Index, String> {
    let files = archive_files();
    if files.is_empty() {
        return Err("No mailbox backups found in Documents (MailArchive-*).".into());
    }
    let mut idx = Index { mailboxes: vec![], msgs: vec![], words: Default::default() };
    for file in files {
        let raw: RawFile = match std::fs::File::open(&file).map_err(|e| e.to_string())
            .and_then(|f| serde_json::from_reader(std::io::BufReader::new(f)).map_err(|e| e.to_string())) {
            Ok(r) => r,
            Err(e) => { crate::log(&format!("archive skip {}: {e}", file.display())); continue; }
        };
        let mb = idx.mailboxes.len() as u8;
        idx.mailboxes.push(raw.meta.mailbox);
        for m in raw.messages {
            let body: String = m.b.chars().take(BODY_KEEP).collect();
            let borrower = val_text(&m.br);
            idx.msgs.push(Msg {
                mailbox: mb,
                l_br: fold(&borrower),
                l_people: fold(&format!("{} {} {} {}", m.from_name, m.fe, m.to, m.cc)),
                l_subj: fold(&m.s),
                l_body: fold(&body),
                d: m.d, folder: m.f, from_name: m.from_name, from_email: m.fe, to: m.to,
                subject: m.s, body, borrower, attachments: val_text(&m.a),
            });
        }
    }
    if idx.msgs.is_empty() { return Err("No finished mailbox backups could be read.".into()); }
    for (i, m) in idx.msgs.iter().enumerate() {
        let mut seen = std::collections::HashSet::new();
        for f in [&m.l_br, &m.l_people, &m.l_subj, &m.l_body] {
            for w in tokens(f) { if seen.insert(w) { idx.words.entry(w.to_string()).or_default().push(i as u32); } }
        }
    }
    crate::log(&format!("archive index: {} emails, {} words", idx.msgs.len(), idx.words.len()));
    Ok(idx)
}

/// Start loading in the background so the first search is quick.
pub fn warm_up() {
    std::thread::spawn(|| {
        let mut g = slot().lock().unwrap();
        if g.is_none() { *g = Some(build()); }
    });
}

/// Drop the loaded backups so the next search reads the newest files again.
pub fn reload() {
    *slot().lock().unwrap() = None;
    warm_up();
}

#[derive(Serialize)]
pub struct Hit {
    id: usize,
    mailbox: String,
    date: String,
    folder: String,
    from: String,
    subject: String,
    borrower: String,
    snippet: String,
    attachments: bool,
}

#[derive(Serialize)]
pub struct SearchResult {
    hits: Vec<Hit>,
    total: usize,
    mailboxes: Vec<String>,
    error: Option<String>,
}

fn snippet(body: &str, term: &str) -> String {
    let flat: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let low = flat.to_lowercase();
    let start = low.find(term).map(|i| i.saturating_sub(60)).unwrap_or(0);
    // stay on a char boundary
    let start = (0..=start).rev().find(|i| flat.is_char_boundary(*i)).unwrap_or(0);
    flat[start..].chars().take(180).collect()
}

pub fn search(q: &str, limit: usize) -> SearchResult {
    let Ok(g) = slot().try_lock() else {
        return SearchResult { hits: vec![], total: 0, mailboxes: vec![], error: Some("Loading backups…".into()) };
    };
    let idx = match g.as_ref() {
        None => return SearchResult { hits: vec![], total: 0, mailboxes: vec![], error: Some("Loading backups…".into()) },
        Some(Err(e)) => return SearchResult { hits: vec![], total: 0, mailboxes: vec![], error: Some(e.clone()) },
        Some(Ok(i)) => i,
    };
    let mut terms: Vec<String> = fold(q).split_whitespace().map(|t| t.trim_matches('"').to_string()).filter(|t| !t.is_empty()).collect();
    // "nmb" / "naf" as a word picks that mailbox only.
    let only: Option<&str> = if terms.iter().any(|t| t == "nmb") { Some("nmb") } else if terms.iter().any(|t| t == "naf") { Some("naf") } else { None };
    terms.retain(|t| t != "nmb" && t != "naf");
    let mb_ok: Vec<bool> = idx.mailboxes.iter().map(|m| only.map_or(true, |o| m.to_lowercase().contains(o))).collect();
    let naf: Vec<bool> = idx.mailboxes.iter().map(|m| m.to_lowercase().contains("naf")).collect();
    if terms.is_empty() {
        return SearchResult { hits: vec![], total: 0, mailboxes: idx.mailboxes.clone(), error: None };
    }
    let phrase = terms.join(" ");
    // Candidates from the word index: emails where every term starts some word (phrases fall back to a scan).
    let mut cand: Option<Vec<u32>> = None;
    for t in &terms {
        let parts: Vec<&str> = tokens(t).collect();
        if parts.len() != 1 { cand = None; break; }
        let mut ids: Vec<u32> = idx.words.range(parts[0].to_string()..).take_while(|(w, _)| w.starts_with(parts[0])).flat_map(|(_, v)| v.iter().copied()).collect();
        ids.sort_unstable(); ids.dedup();
        cand = Some(match cand { None => ids, Some(c) => { let set: std::collections::HashSet<u32> = ids.into_iter().collect(); c.into_iter().filter(|i| set.contains(i)).collect() } });
    }
    let list: Box<dyn Iterator<Item = usize>> = match cand { Some(c) => Box::new(c.into_iter().map(|i| i as usize)), None => Box::new(0..idx.msgs.len()) };
    let mut scored: Vec<(i64, &str, usize)> = Vec::new();
    for i in list {
        let m = &idx.msgs[i];
        if !mb_ok[m.mailbox as usize] { continue; }
        let mut score: i64 = 0;
        let mut all = true;
        for t in &terms {
            let s = if m.l_br.contains(t.as_str()) { 100 }
                else if m.l_people.contains(t.as_str()) { 30 }
                else if m.l_subj.contains(t.as_str()) { 20 }
                else if m.l_body.contains(t.as_str()) { 4 }
                else { 0 };
            if s == 0 { all = false; break; }
            score += s;
        }
        if !all { continue; }
        if terms.len() > 1 && m.l_br.contains(&phrase) { score += 150; }
        if terms.len() > 1 && m.l_subj.contains(&phrase) { score += 25; }
        scored.push((score, m.d.as_str(), i));
    }
    let total = scored.len();
    let is_naf = |i: usize| naf[idx.msgs[i].mailbox as usize];
    // Newest first (as asked); same day: NAF before NMB, then the better match.
    scored.sort_by(|a, b| b.1.get(..10).cmp(&a.1.get(..10)).then_with(|| is_naf(b.2).cmp(&is_naf(a.2))).then_with(|| b.0.cmp(&a.0)).then_with(|| b.1.cmp(a.1)));
    let first = terms[0].as_str();
    let hits = scored.into_iter().take(limit).map(|(_, _, i)| {
        let m = &idx.msgs[i];
        Hit {
            id: i,
            mailbox: idx.mailboxes[m.mailbox as usize].clone(),
            date: m.d.clone(),
            folder: m.folder.clone(),
            from: if m.from_name.is_empty() { m.from_email.clone() } else { m.from_name.clone() },
            subject: m.subject.clone(),
            borrower: m.borrower.clone(),
            snippet: snippet(&m.body, first),
            attachments: !m.attachments.is_empty(),
        }
    }).collect();
    SearchResult { hits, total, mailboxes: idx.mailboxes.clone(), error: None }
}

#[derive(Serialize)]
pub struct Full {
    mailbox: String,
    date: String,
    folder: String,
    from: String,
    to: String,
    subject: String,
    borrower: String,
    attachments: String,
    body: String,
}

pub fn get(id: usize) -> Option<Full> {
    let g = slot().try_lock().ok()?;
    let idx = g.as_ref()?.as_ref().ok()?;
    let m = idx.msgs.get(id)?;
    Some(Full {
        mailbox: idx.mailboxes[m.mailbox as usize].clone(),
        date: m.d.clone(), folder: m.folder.clone(),
        from: format!("{} <{}>", m.from_name, m.from_email), to: m.to.clone(),
        subject: m.subject.clone(), borrower: m.borrower.clone(), attachments: m.attachments.clone(), body: m.body.clone(),
    })
}
