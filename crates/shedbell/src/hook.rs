//! `shedbell hook claude`: Claude Code hooks that ring the phone when a session waits on the human.
//!
//! Wire it in `~/.claude/settings.json` for `Notification` (rings) and `UserPromptSubmit`,
//! `PostToolUse`, `Stop`, `SessionEnd` (the session moved on: withdraw the request). The hook
//! reads the event from stdin, never prints, never fails the agent, and gives up after a few
//! seconds.
//!
//! Rings for permission prompts and questions to the user. Idle prompts ("waiting for your
//! input") only with `hook_idle=1` in `~/.shedbell/flags`. While someone is using the Mac
//! (input in the last two minutes) nothing rings, unless `hook_when_active=1`.

use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;

const TIMEOUT: Duration = Duration::from_secs(3);
/// Input more recent than this means a human is at the Mac and will see the terminal anyway.
const AT_THE_MAC: f64 = 120.0;

#[derive(Deserialize, Default)]
struct Event {
    #[serde(default)]
    hook_event_name: String,
    #[serde(default)]
    session_id: String,
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    message: String,
    #[serde(default)]
    notification_type: String,
}

enum Kind {
    Permission,
    Question,
    Idle,
    Other,
}

pub async fn run(args: &[String]) {
    if args.first().map(String::as_str) != Some("claude") {
        eprintln!("usage: shedbell hook claude   (reads a Claude Code hook event on stdin)");
        return;
    }
    let mut input = String::new();
    let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut input);
    let event: Event = serde_json::from_str(&input).unwrap_or_default();
    if event.session_id.is_empty() {
        return;
    }
    let _ = tokio::time::timeout(TIMEOUT, handle(event)).await;
}

async fn handle(event: Event) {
    let state = state_file(&event.session_id);
    if event.hook_event_name != "Notification" {
        // The session moved on; a request still on the phone is stale.
        withdraw(&state).await;
        return;
    }
    let ring = match kind(&event) {
        Kind::Permission | Kind::Question => true,
        Kind::Idle => crate::net::flag("hook_idle", false),
        Kind::Other => false,
    };
    if !ring || (seconds_since_input() < AT_THE_MAC && !crate::net::flag("hook_when_active", false)) {
        return;
    }
    let app = terminal_app();
    // T3 Code shows the session's prompts in its own app and phone UI; a second ring is noise.
    if app.as_deref().is_some_and(|a| a.starts_with("T3")) && !crate::net::flag("hook_in_t3", false) {
        return;
    }
    withdraw(&state).await;
    let project = std::path::Path::new(&event.cwd)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let reason = match project.as_str() {
        "" => event.message.clone(),
        p => format!("{} ({p})", event.message),
    };
    let body = json!({
        "reason": reason,
        "app": app,
        "title": (!project.is_empty()).then_some(project.clone()),
        "agent": if project.is_empty() { "Claude Code".to_string() } else { format!("Claude Code · {project}") },
    });
    let Ok(response) = reqwest::Client::new().post(requests_url()).json(&body).send().await else { return };
    let created: serde_json::Value = response.json().await.unwrap_or_default();
    if let Some(id) = created["id"].as_str() {
        if let Some(dir) = state.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&state, id);
    }
}

fn kind(event: &Event) -> Kind {
    match event.notification_type.as_str() {
        "permission_prompt" => return Kind::Permission,
        "elicitation_dialog" | "elicitation_url_dialog" | "agent_needs_input" => return Kind::Question,
        "idle_prompt" => return Kind::Idle,
        "" => {}
        _ => return Kind::Other,
    }
    // Older Claude Code versions send only the message.
    let message = event.message.to_lowercase();
    if message.contains("permission") {
        Kind::Permission
    } else if message.contains("waiting for your input") {
        Kind::Idle
    } else {
        Kind::Other
    }
}

async fn withdraw(state: &PathBuf) {
    let Ok(id) = std::fs::read_to_string(state) else { return };
    let _ = std::fs::remove_file(state);
    let _ = reqwest::Client::new().post(format!("{}/{}/cancel", requests_url(), id.trim())).send().await;
}

fn state_file(session: &str) -> PathBuf {
    let safe: String = session.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    crate::push::config_dir().join("hooks").join(safe)
}

/// The app hosting this agent (Terminal, iTerm2, Ghostty, …): the first ancestor process that
/// lives inside an `.app` bundle. Its window is what the phone should show.
fn terminal_app() -> Option<String> {
    // Start above ourselves: this binary lives in Shedbell.app.
    let mut pid = std::os::unix::process::parent_id();
    for _ in 0..12 {
        let out = std::process::Command::new("ps").args(["-o", "ppid=,comm=", "-p", &pid.to_string()]).output().ok()?;
        let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let (ppid, command) = line.split_once(' ')?;
        if let Some(app) = command.split('/').find_map(|part| part.strip_suffix(".app")) {
            return Some(app.to_string());
        }
        pid = ppid.trim().parse().ok().filter(|p| *p > 1)?;
    }
    None
}

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
}

/// Seconds since the last keyboard/mouse input on this Mac (HID system state, any event type).
#[cfg(target_os = "macos")]
fn seconds_since_input() -> f64 {
    // SAFETY: a plain query; 1 = kCGEventSourceStateHIDSystemState, !0 = kCGAnyInputEventType.
    unsafe { CGEventSourceSecondsSinceLastEventType(1, !0) }
}

#[cfg(target_os = "linux")]
fn seconds_since_input() -> f64 {
    // No compositor-wide idle query yet. Only explicit hook_when_active opts into auto-ringing.
    0.0
}

/// The local API's requests (`SHEDBELL_LOCAL_PORT` for a side-by-side dev daemon).
fn requests_url() -> String {
    format!("http://127.0.0.1:{}/v1/requests", crate::net::local_port())
}
