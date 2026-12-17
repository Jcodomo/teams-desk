//! Runs Claude through the Claude Code CLI (`claude -p`), which uses the user's own
//! Claude plan sign-in, so no API key is needed. Each PC needs Claude Code installed
//! and signed in once (`claude` then `/login`).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[cfg(windows)]
use std::os::windows::process::CommandExt;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Claude Code takes model aliases.
fn alias(model: &str) -> &'static str {
    if model.contains("haiku") { "haiku" } else if model.contains("sonnet") { "sonnet" } else { "opus" }
}

/// Finds Claude Code without relying on PATH (an app started from the Start menu often lacks
/// the npm folder). Order: `claude-path.txt` in the app's config folder or OUTLOOK_CLAUDE_PATH,
/// the native installer's claude.exe, then the npm shim claude.cmd.
pub fn find(work_dir: &Path) -> Option<PathBuf> {
    let custom = std::fs::read_to_string(work_dir.join("claude-path.txt")).ok()
        .map(|s| s.trim().trim_matches('"').to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("OUTLOOK_CLAUDE_PATH").ok());
    if let Some(p) = custom.map(PathBuf::from).filter(|p| p.exists()) { return Some(p); }
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
    let candidates = [
        home.as_ref().map(|h| h.join(".local").join("bin").join("claude.exe")),
        appdata.as_ref().map(|a| a.join("npm").join("node_modules").join("@anthropic-ai").join("claude-code").join("bin").join("claude.exe")),
        appdata.as_ref().map(|a| a.join("npm").join("claude.cmd")),
        home.as_ref().map(|h| h.join("AppData").join("Roaming").join("npm").join("claude.cmd")),
    ];
    let found = candidates.into_iter().flatten().find(|p| p.exists()).or_else(|| {
        // Last resort: ask Windows where `claude` is, using the user's saved PATH.
        let out = Command::new("where.exe").arg("claude").creation_flags(CREATE_NO_WINDOW).output().ok()?;
        String::from_utf8_lossy(&out.stdout).lines().map(|l| PathBuf::from(l.trim()))
            .find(|p| p.exists() && p.extension().map(|e| e.eq_ignore_ascii_case("exe") || e.eq_ignore_ascii_case("cmd")).unwrap_or(false))
    });
    let _ = std::fs::write(work_dir.join("claude-found.txt"), format!("{:?}", found));
    found
}

fn command(work_dir: &Path) -> Command {
    #[cfg(windows)]
    if let Some(exe) = find(work_dir) {
        let is_cmd = exe.extension().map(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat")).unwrap_or(false);
        let mut c = if is_cmd {
            let mut c = Command::new("cmd");
            c.arg("/D").arg("/C").arg(&exe);
            c
        } else {
            Command::new(&exe)
        };
        c.creation_flags(CREATE_NO_WINDOW).current_dir(work_dir);
        return c;
    }
    // On Windows the npm install is `claude.cmd`, which has to run through cmd.
    #[cfg(windows)]
    let mut c = {
        let mut c = Command::new("cmd");
        c.args(["/D", "/C", "claude"]).creation_flags(CREATE_NO_WINDOW);
        c
    };
    #[cfg(not(windows))]
    let mut c = Command::new("claude");
    c.current_dir(work_dir);
    c
}

pub fn available(work_dir: &Path) -> bool {
    command(work_dir).arg("--version").stdout(Stdio::null()).stderr(Stdio::null())
        .status().map(|s| s.success()).unwrap_or(false)
}

/// True when Claude Code reports a signed-in account.
pub fn signed_in(work_dir: &Path) -> bool {
    command(work_dir).args(["auth", "status"]).stderr(Stdio::null()).output().ok()
        .and_then(|o| serde_json::from_slice::<serde_json::Value>(&o.stdout).ok())
        .and_then(|v| v.get("loggedIn").and_then(|b| b.as_bool()))
        .unwrap_or(false)
}

/// Opens a visible PowerShell window that installs Claude Code if needed, then signs in (browser).
pub fn connect(work_dir: &Path, install: bool) -> Result<(), String> {
    let mut script = String::from("$host.UI.RawUI.WindowTitle = 'Connect Claude'; Write-Host 'Connecting Claude to Outlook...' -ForegroundColor Cyan; ");
    if install {
        script.push_str("irm https://claude.ai/install.ps1 | iex; ");
    }
    let known = if install { None } else { find(work_dir) };
    let found = known.map(|p| p.display().to_string().replace('\'', "''")).unwrap_or_default();
    script.push_str(&format!("$c = '{found}'; if (-not $c -or -not (Test-Path $c)) {{ $c = Join-Path $env:USERPROFILE '.local\\bin\\claude.exe' }}; if (-not (Test-Path $c)) {{ $c = Join-Path $env:APPDATA 'npm\\claude.cmd' }}; if (-not (Test-Path $c)) {{ $c = 'claude' }}; & $c auth login; "));
    script.push_str("Write-Host ''; Write-Host 'Done. Go back to Outlook and click Check again. You can close this window.' -ForegroundColor Green; Read-Host 'Press Enter to close'");
    Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &script])
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn call(work_dir: &Path, model: &str, system: &str, user: &str) -> Result<String, String> {
    call_inner(work_dir, model, system, user, None)
}

/// Like `call`, but Claude may use the Read tool on files inside `read_dir` (documents to classify).
pub fn call_reading(work_dir: &Path, model: &str, system: &str, user: &str, read_dir: &Path) -> Result<String, String> {
    call_inner(work_dir, model, system, user, Some(read_dir))
}

fn call_inner(work_dir: &Path, model: &str, system: &str, user: &str, read_dir: Option<&Path>) -> Result<String, String> {
    let prompt_file = work_dir.join(if read_dir.is_some() { "system-prompt-read.txt" } else { "system-prompt.txt" });
    std::fs::write(&prompt_file, system).map_err(|e| e.to_string())?;
    let mut cmd = command(work_dir);
    cmd.args(["-p", "--output-format", "json", "--no-session-persistence", "--strict-mcp-config", "--setting-sources", ""]);
    match read_dir {
        Some(d) => { cmd.args(["--tools", "Read", "--allowedTools", "Read", "--add-dir"]).arg(d); }
        None => { cmd.args(["--tools", ""]); }
    }
    let mut child = cmd
        .args(["--model", alias(model), "--system-prompt-file"])
        .arg(&prompt_file)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "Claude Code isn't installed on this PC. Install it, run `claude` once to sign in, then try again.".to_string())?;
    child.stdin.take().unwrap().write_all(user.as_bytes()).map_err(|e| e.to_string())?;
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).map_err(|_| {
        let err = String::from_utf8_lossy(&out.stderr);
        if err.contains("is not recognized") || find(work_dir).is_none() {
            "Claude Code not installed on this PC. Click the \u{2726} button and choose Install and sign in.".to_string()
        } else if err.to_lowercase().contains("login") || stdout.to_lowercase().contains("login") {
            "Claude Code isn't signed in on this PC. Open a terminal, run `claude`, and sign in.".to_string()
        } else {
            format!("Claude Code failed: {}", err.trim().chars().take(300).collect::<String>())
        }
    })?;
    let result = v["result"].as_str().unwrap_or("").trim().to_string();
    if v["is_error"] == true || result.is_empty() {
        return Err(if result.is_empty() { "Claude returned an empty result.".into() } else { result });
    }
    Ok(result)
}

/// Like `call`, but streams the reply: `on_text` gets each new piece of text as Claude writes it.
pub fn call_streaming(work_dir: &Path, model: &str, system: &str, user: &str, mut on_text: impl FnMut(&str)) -> Result<String, String> {
    use std::io::BufRead;
    let prompt_file = work_dir.join("system-prompt.txt");
    std::fs::write(&prompt_file, system).map_err(|e| e.to_string())?;
    let mut child = command(work_dir)
        .args(["-p", "--output-format", "stream-json", "--verbose", "--include-partial-messages", "--no-session-persistence", "--strict-mcp-config", "--setting-sources", "", "--tools", ""])
        .args(["--model", alias(model), "--system-prompt-file"]).arg(&prompt_file)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "Claude Code isn't installed on this PC. Install it, run `claude` once to sign in, then try again.".to_string())?;
    child.stdin.take().unwrap().write_all(user.as_bytes()).map_err(|e| e.to_string())?;
    let mut streamed = String::new();
    let mut result: Option<(String, bool)> = None;
    for line in std::io::BufReader::new(child.stdout.take().unwrap()).lines().map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
        match v["type"].as_str() {
            Some("stream_event") => if let Some(t) = v["event"]["delta"]["text"].as_str() {
                if v["event"]["delta"]["type"] == "text_delta" { streamed.push_str(t); on_text(t); }
            },
            Some("result") => result = Some((v["result"].as_str().unwrap_or("").trim().to_string(), v["is_error"] == true)),
            _ => {}
        }
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    match result {
        Some((r, false)) if !r.is_empty() => Ok(r),
        Some((r, _)) if !r.is_empty() => Err(r),
        _ if !streamed.trim().is_empty() => Ok(streamed.trim().to_string()),
        _ => {
            let err = String::from_utf8_lossy(&out.stderr);
            Err(if err.to_lowercase().contains("login") { "Claude Code isn't signed in on this PC. Open a terminal, run `claude`, and sign in.".into() }
                else { format!("Claude Code failed: {}", err.trim().chars().take(300).collect::<String>()) })
        }
    }
}