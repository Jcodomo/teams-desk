//! Extra items in the right-click menu of every tab (Edge's own menu stays, so copy/paste works in PDFs too):
//! search Google / DuckDuckGo for the selection, open the page or link in the default browser,
//! and for PDFs open them in Microsoft Edge or the default PDF app.

use tauri::{Manager, Webview};

/// Opens a web address with Windows' default handler (default browser).
fn open_default(url: &str) {
    let _ = std::process::Command::new("rundll32").args(["url.dll,FileProtocolHandler", url]).spawn();
}

fn open_edge(url: &str) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("cmd").args(["/D", "/C", "start", "", "microsoft-edge:"]).raw_arg(url).creation_flags(0x0800_0000).spawn();
}

fn enc(s: &str) -> String {
    s.bytes().map(|b| match b {
        b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
        b' ' => "+".into(),
        _ => format!("%{b:02X}"),
    }).collect()
}

fn is_pdf(u: &str) -> bool {
    let l = u.to_lowercase();
    let path = l.split(['?', '#']).next().unwrap_or("");
    path.ends_with(".pdf") || l.contains("application/pdf") || l.contains(".pdf&") || l.contains("format=pdf")
}

/// What a clicked item does: (label, action).
#[derive(Clone)]
enum Act { Open(String), Edge(String), PdfApp(String) }

pub fn attach(wv: &Webview) {
    let label = wv.label().to_string();
    let app = wv.app_handle().clone();
    let _ = wv.with_webview(move |pw| unsafe { install(pw, app, label) });
}

unsafe fn install(pw: tauri::webview::PlatformWebview, app: tauri::AppHandle, label: String) {
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::{ContextMenuRequestedEventHandler, CustomItemSelectedEventHandler};
    use windows::core::{Interface, HSTRING, PWSTR};

    let Ok(core) = pw.controller().CoreWebView2() else { return };
    let Ok(core11) = core.cast::<ICoreWebView2_11>() else { return };
    let Ok(env9) = pw.environment().cast::<ICoreWebView2Environment9>() else { return };
    let take = |p: PWSTR| -> String { webview2_com::take_pwstr(p) };

    let handler = ContextMenuRequestedEventHandler::create(Box::new(move |_s, args| {
        let Some(args) = args else { return Ok(()) };
        let target = args.ContextMenuTarget()?;
        let mut page = PWSTR::null(); target.PageUri(&mut page)?; let page = take(page);
        let mut has_sel = Default::default(); target.HasSelection(&mut has_sel)?;
        let sel = if has_sel.as_bool() { let mut p = PWSTR::null(); target.SelectionText(&mut p)?; take(p) } else { String::new() };
        let mut has_link = Default::default(); target.HasLinkUri(&mut has_link)?;
        let link = if has_link.as_bool() { let mut p = PWSTR::null(); target.LinkUri(&mut p)?; take(p) } else { String::new() };

        let outlook_page = page.contains("outlook.") || page.contains("office.com") || page.contains("cloud.microsoft");
        let mut acts: Vec<(String, Act)> = Vec::new();
        let sel_short: String = sel.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(30).collect();
        if !sel_short.is_empty() {
            let q = enc(sel.trim());
            acts.push((format!("Search Google for \u{201c}{sel_short}\u{201d}"), Act::Open(format!("https://www.google.com/search?q={q}"))));
            acts.push((format!("Search DuckDuckGo for \u{201c}{sel_short}\u{201d}"), Act::Open(format!("https://duckduckgo.com/?q={q}"))));
        }
        if !link.is_empty() && link.starts_with("http") {
            acts.push(("Open link in default browser".into(), Act::Open(link.clone())));
            if is_pdf(&link) { acts.push(("Open PDF in Microsoft Edge".into(), Act::Edge(link.clone()))); }
        }
        if is_pdf(&page) {
            acts.push(("Open PDF in Microsoft Edge".into(), Act::Edge(page.clone())));
            acts.push(("Open PDF in default PDF app".into(), Act::PdfApp(page.clone())));
        } else if !outlook_page && page.starts_with("http") {
            acts.push(("Open page in default browser".into(), Act::Open(page.clone())));
        }
        if acts.is_empty() { return Ok(()); }

        let items = args.MenuItems()?;
        let sep = env9.CreateContextMenuItem(&HSTRING::new(), None, COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_SEPARATOR)?;
        let mut at = 0u32;
        for (text, act) in acts {
            let item = env9.CreateContextMenuItem(&HSTRING::from(text), None, COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND)?;
            let (app, label) = (app.clone(), label.clone());
            let mut tok = Default::default();
            item.add_CustomItemSelected(&CustomItemSelectedEventHandler::create(Box::new(move |_s, _a| {
                match &act {
                    Act::Open(u) => open_default(u),
                    Act::Edge(u) => open_edge(u),
                    // Download it through the tab (keeps the sign-in); finished downloads open in the default app.
                    Act::PdfApp(u) => if let Some(w) = app.get_webview(&label) {
                        let js = format!("(()=>{{const a=document.createElement('a');a.href={};a.download='';document.body.appendChild(a);a.click();a.remove();}})()", serde_json::to_string(u).unwrap_or_default());
                        let _ = w.eval(js);
                    },
                }
                Ok(())
            })), &mut tok)?;
            items.InsertValueAtIndex(at, &item)?; at += 1;
        }
        items.InsertValueAtIndex(at, &sep)?;
        Ok(())
    }));
    let mut tok = Default::default();
    let _ = core11.add_ContextMenuRequested(&handler, &mut tok);
}
