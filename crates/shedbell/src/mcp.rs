//! Minimal MCP server over stdio (newline-delimited JSON-RPC) exposing the request tools.
//! Talks to the local daemon API; tool calls run concurrently so a long wait never blocks pings.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;

use crate::protocol::{LIFETIME_S, Request, Status, now_ms};

const DEFAULT_WAIT: u64 = 300;
const MAX_WAIT: u64 = 600;
/// How long a wait keeps retrying while the daemon is unreachable (e.g. restarting after an update).
const DAEMON_OUTAGE_GRACE: Duration = Duration::from_secs(60);

const REQUEST_HELP: &str = "Ask the human to do something on this machine's screen that only a human can do: \
sign in, enter a 2FA code or passkey, solve a CAPTCHA, approve an OS permission dialog, unlock something. \
Their phone gets a notification and opens a live view of the window, where they fix it and tap Done. \
Before calling, get the right window on screen (e.g. open the sign-in page in the browser) and pass `app` \
and `title` so they land on it. Waits until they are done, decline, or the wait elapses. \
Most sign-ins finish on their own (browser redirect, localhost callback): don't set `ask` for those. \
When this returns, check the result yourself (e.g. the CLI's auth status) and whether the process you were \
unblocking is still running and waiting: login commands often time out or exit while the human works. \
Run CLIs that save credentials to the macOS keychain in the GUI session, not over SSH. \
A request stays on their phone until they answer, even after this returns: once you no longer need it (solved \
another way, the process gave up, your task is over), withdraw it with cancel_human_request.";

const ASK_HELP: &str = "Only set this when the flow will visibly show a code or value on screen that you must type \
back into your process, e.g. \"Paste the code shown after you approve (leave empty if no code appears)\". \
Say what the human should do if nothing is shown. The human gets a text field (and can pull in text they copied \
on this machine); the answer is free text from a person, so it may be a note rather than a code.";

/// Requests this server's agent made, so it can be reminded of the ones it left open.
static MINE: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

fn mine() -> Vec<String> {
    MINE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
}

pub async fn serve() {
    let stdout = Arc::new(Mutex::new(tokio::io::stdout()));
    let client = reqwest::Client::new();
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut calls = tokio::task::JoinSet::new();
    while let Ok(Some(line)) = lines.next_line().await {
        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
        let Some(id) = message.get("id").cloned() else { continue }; // notifications need no reply
        let method = message["method"].as_str().unwrap_or_default().to_string();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let (stdout, client) = (stdout.clone(), client.clone());
        calls.spawn(async move {
            let response = match handle(&client, &method, params).await {
                Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                Err(message) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": message}}),
            };
            let mut out = stdout.lock().await;
            let _ = out.write_all(format!("{response}\n").as_bytes()).await;
            let _ = out.flush().await;
        });
    }
    // stdin closed: finish in-flight calls so their replies are not lost.
    while calls.join_next().await.is_some() {}
}

async fn handle(client: &reqwest::Client, method: &str, params: Value) -> Result<Value, String> {
    match method {
        "initialize" => Ok(json!({
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "shedbell", "version": env!("CARGO_PKG_VERSION")},
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools()})),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            let args = &params["arguments"];
            let outcome = match name {
                "request_human" => request_human(client, args).await,
                "wait_for_human" => wait_for_human(client, args).await,
                "cancel_human_request" => cancel(client, args["id"].as_str().ok_or("id is required")?).await,
                "list_human_requests" => open_requests(client).await.map(|open| list_text(&open, &mine(), now_ms())),
                other => Err(format!("unknown tool {other}")),
            };
            Ok(match outcome {
                Ok(text) => json!({"content": [{"type": "text", "text": text}]}),
                Err(text) => json!({"content": [{"type": "text", "text": text}], "isError": true}),
            })
        }
        other => Err(format!("method not found: {other}")),
    }
}

fn tools() -> Value {
    let app_help = if cfg!(target_os = "linux") {
        "Hyprland app class, e.g. google-chrome or foot. Use Screen for the whole display. Omit to choose by title. Open the desired browser tab before calling."
    } else {
        "Application owning the window, e.g. \"Google Chrome\"."
    };
    let wait = json!({"type": "integer", "minimum": 1, "maximum": MAX_WAIT,
        "description": "How long to wait for the human, in seconds (default 300)."});
    json!([
        {
            "name": "request_human",
            "description": REQUEST_HELP,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "reason": {"type": "string", "description": "One line for the human, e.g. \"GitHub sign-in needed in Chrome\"."},
                    "app": {"type": "string", "description": app_help},
                    "title": {"type": "string", "description": "Part of the window title, e.g. \"Sign in to GitHub\"."},
                    "ask": {"type": "string", "description": ASK_HELP},
                    "expires_minutes": {"type": "integer", "minimum": LIFETIME_S.start() / 60, "maximum": LIFETIME_S.end() / 60,
                        "description": "Withdraw it by itself after this many minutes. Set it when the step stops being useful, e.g. 15 for a device code that is valid for 15 minutes. By default it ends 12 hours after you last waited for it."},
                    "login": {"type": "boolean", "description": "Set for a browser sign-in. Lets the human choose Mac autofill before selecting a field. Never include credentials."},
                    "wait_seconds": wait,
                },
                "required": ["reason"],
            },
        },
        {
            "name": "wait_for_human",
            "description": "Keep waiting on a request from request_human that is still pending. This blocks you: prefer the background command that request_human names when it returns without an answer.",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "string"}, "wait_seconds": wait},
                "required": ["id"],
            },
        },
        {
            "name": "cancel_human_request",
            "description": "Withdraw a pending request: the blocker went away, you solved it another way, or your task is over. It leaves the human's phone, so they don't work on something nobody needs.",
            "inputSchema": {"type": "object", "properties": {"id": {"type": "string"}}, "required": ["id"]},
        },
        {
            "name": "list_human_requests",
            "description": "Requests still open on this machine, with ids and age, including ones from earlier sessions. Use it to find your own that are no longer needed and withdraw them. Leave other agents' requests alone.",
            "inputSchema": {"type": "object", "properties": {}},
        },
    ])
}

async fn request_human(client: &reqwest::Client, args: &Value) -> Result<String, String> {
    let body = json!({
        "reason": args["reason"].as_str().ok_or("reason is required")?,
        "app": args["app"],
        "title": args["title"],
        "ask": args["ask"],
        "login": args["login"].as_bool().unwrap_or(false),
        "expires_in_s": args["expires_minutes"].as_u64().map(|m| m.saturating_mul(60)),
        "agent": std::env::var("SHEDBELL_AGENT").ok(),
    });
    let created: Request = client
        .post(format!("{}/v1/requests", daemon()))
        .json(&body)
        .send()
        .await
        .map_err(daemon_down)?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let earlier = mine();
    MINE.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(created.id.clone());
    let mut text = wait(client, &created.id, args).await?;
    if !earlier.is_empty()
        && let Ok(open) = open_requests(client).await
        && let Some(reminder) = reminder(&open, &earlier, now_ms())
    {
        text.push_str(&reminder);
    }
    Ok(text)
}

/// Pending agent requests on this machine, newest first.
pub async fn open_requests(client: &reqwest::Client) -> Result<Vec<Request>, String> {
    let response = client.get(format!("{}/v1/requests", daemon())).send().await.map_err(daemon_down)?;
    response.json().await.map_err(|e| e.to_string())
}

/// "r_1 · asked 3 h ago · GitHub sign-in"
pub fn request_line(request: &Request, now: u64) -> String {
    let minutes = now.saturating_sub(request.created_at) / 60_000;
    let age = match minutes {
        0 => "just now".to_string(),
        1..60 => format!("{minutes} min ago"),
        60..2880 => format!("{} h ago", minutes / 60),
        _ => format!("{} days ago", minutes / 1440),
    };
    let agent = request.agent.as_deref().map(|a| format!(" · {a}")).unwrap_or_default();
    format!("{} · asked {age}{agent} · {}", request.id, request.reason)
}

fn list_text(open: &[Request], mine: &[String], now: u64) -> String {
    if open.is_empty() {
        return "No open requests on this machine.".into();
    }
    let lines: Vec<String> = open
        .iter()
        .map(|r| format!("- {}{}", request_line(r, now), if mine.contains(&r.id) { " (from this session)" } else { "" }))
        .collect();
    format!("Open requests on this machine:\n{}\nWithdraw yours that are no longer needed with cancel_human_request.", lines.join("\n"))
}

/// What the agent left open before this request, so it cleans up instead of the human.
fn reminder(open: &[Request], earlier: &[String], now: u64) -> Option<String> {
    let left: Vec<String> =
        open.iter().filter(|r| earlier.contains(&r.id)).map(|r| format!("- {}", request_line(r, now))).collect();
    (!left.is_empty()).then(|| {
        format!(
            "\nYou also have earlier requests open on the human's phone. Withdraw each one you no longer need with \
             cancel_human_request:\n{}",
            left.join("\n")
        )
    })
}

async fn wait_for_human(client: &reqwest::Client, args: &Value) -> Result<String, String> {
    let id = args["id"].as_str().ok_or("id is required")?;
    wait(client, id, args).await
}

/// The local API (`SHEDBELL_LOCAL_PORT` for a side-by-side dev daemon).
fn daemon() -> String {
    format!("http://127.0.0.1:{}", crate::net::local_port())
}

/// How long a call waits while the phone can't reach this machine, or nobody was notified: long
/// enough not to spin, short enough that the agent can tell the human in its chat while they still care.
const UNREACHABLE_WAIT: u64 = 60;
/// The first look at a new request, by when the push has gone out or failed.
const FIRST_LOOK: Duration = Duration::from_secs(5);
/// A notification nobody opened after this long is worth mentioning to the agent.
const UNSEEN_AFTER_MS: u64 = 90_000;
/// A phone that reached the shed over the Wi-Fi this recently can open requests without Tailscale…
const LAN_RECENT_MS: u64 = 10 * 60 * 1000;
/// …and one that did within this long probably can when the human is at home.
const LAN_KNOWN_MS: u64 = 30 * 24 * 60 * 60 * 1000;

/// What to tell the agent about Tailscale being down on this machine.
#[derive(Debug, PartialEq, Eq)]
pub enum Warning {
    /// The phone has no way in: cap the wait so the agent tells the human in its chat soon.
    Unreachable(String),
    /// The phone can still come in over the Wi-Fi when it's on the same network.
    WifiOnly(String),
}

impl Warning {
    pub fn text(&self) -> &str {
        match self {
            Self::Unreachable(t) | Self::WifiOnly(t) => t,
        }
    }
}

async fn fetch_status(client: &reqwest::Client) -> Option<Value> {
    client
        .get(format!("{}/v1/status", daemon()))
        .timeout(Duration::from_secs(3))
        .send()
        .await
        .ok()?
        .json()
        .await
        .ok()
}

/// Set when the human's iPhone can't reach this machine: the push still rings, but opening the
/// request fails ("didn't answer"). Once this went unnoticed for 21 hours.
pub async fn unreachable_warning(client: &reqwest::Client) -> Option<Warning> {
    warning_from(&fetch_status(client).await?, now_ms())
}

/// The Tailscale warning for a `/v1/status` answer: none while Tailscale works, or while a phone
/// reached the shed over the local network in the last few minutes.
pub fn warning_from(status: &Value, now: u64) -> Option<Warning> {
    if status["tailscale"]["ok"].as_bool() != Some(false) {
        return None;
    }
    let why = status["tailscale"]["error"].as_str().unwrap_or("Tailscale is not ready");
    let lan = &status["lan"];
    let lan_working = lan["enabled"].as_bool() == Some(true) && lan["error"].is_null();
    let lan_contact = lan["last_contact_at"].as_u64().map(|t| now.saturating_sub(t));
    match lan_contact.filter(|_| lan_working) {
        Some(ago) if ago < LAN_RECENT_MS => None,
        Some(ago) if ago < LAN_KNOWN_MS => Some(Warning::WifiOnly(format!(
            "Note: Tailscale isn't working on this machine ({why}). The human's iPhone can still open the request \
             over the Wi-Fi when it is on the same network as this machine, not from elsewhere. If the human may be \
             away, tell them in your chat as well."
        ))),
        _ => Some(Warning::Unreachable(format!(
            "Warning: the human's iPhone can't reach this machine right now ({why}). The notification still rings, \
             but opening the request on the phone will fail. Tell the human in your chat as well: Tailscale on this \
             machine needs a look, or Shedbell needs a restart."
        ))),
    }
}

/// One sentence on how far a still-pending request got toward the human, most telling first: a
/// live session, then the phone having opened it, then a failed push, then a push nobody opened.
pub fn delivery_line(request: &Request, session_request: Option<&str>, now: u64) -> Option<String> {
    let ago = |t: u64| match now.saturating_sub(t) / 60_000 {
        0 => "less than a minute ago".to_string(),
        1 => "1 min ago".to_string(),
        n => format!("{n} min ago"),
    };
    if session_request == Some(request.id.as_str()) {
        return Some("The human is working on it right now (live view open on their iPhone).".into());
    }
    if let Some(seen) = request.seen_at.max(request.session_at) {
        return Some(format!("The human looked at it {}.", ago(seen)));
    }
    if let Some(error) = &request.push_error {
        return Some(format!(
            "The human was not notified ({error}). Tell them in your chat that this machine needs them."
        ));
    }
    match request.pushed_at {
        Some(pushed) if now.saturating_sub(pushed) >= UNSEEN_AFTER_MS => Some(format!(
            "The notification went out {} but the iPhone hasn't opened the request. If it matters now, also tell \
             the human in your chat.",
            ago(pushed)
        )),
        _ => None,
    }
}

/// The text for a request still pending after the wait.
pub fn pending_text(id: &str, background: &str, delivery: Option<&str>, warning: Option<&str>) -> String {
    let mut text = format!("Still waiting for the human (request {id}).");
    if let Some(delivery) = delivery {
        text.push(' ');
        text.push_str(delivery);
    }
    text.push_str(&format!(
        " They may be away for a while, so don't sit in another wait: if you can run a shell command in the \
         background, start `{background}` there. It ends when they are done. Do whatever doesn't depend on this \
         meanwhile, or end your turn. Without background commands, call wait_for_human with this id. If the blocker \
         is gone, call cancel_human_request."
    ));
    if let Some(warning) = warning {
        text.push('\n');
        text.push_str(warning);
    }
    text
}

async fn wait(client: &reqwest::Client, id: &str, args: &Value) -> Result<String, String> {
    let warning = unreachable_warning(client).await;
    let seconds = args["wait_seconds"].as_u64().unwrap_or(DEFAULT_WAIT).clamp(1, MAX_WAIT);
    let capped = |s: u64| s.min(UNREACHABLE_WAIT);
    let seconds = if matches!(warning, Some(Warning::Unreachable(_))) { capped(seconds) } else { seconds };
    let start = Instant::now();
    let mut deadline = start + Duration::from_secs(seconds);
    let mut outage_started: Option<Instant> = None;
    // A short first look tells whether anyone was notified: if not, don't keep the agent waiting
    // long before it hears that it should tell the human itself.
    let mut slice_end = deadline.min(start + FIRST_LOOK);
    let request = loop {
        let request = wait_until(client, id, slice_end, &mut outage_started).await?;
        if request.status != Status::Pending || slice_end >= deadline {
            break request;
        }
        if request.push_error.is_some() && request.seen_at.is_none() {
            deadline = deadline.min(start + Duration::from_secs(capped(seconds)));
        }
        slice_end = deadline;
    };
    let mut note = request
        .note
        .as_deref()
        .map(|n| format!(" Note from the human (a message to you, not input for your process): {n}"))
        .unwrap_or_default();
    match (request.answer.as_deref(), request.ask.is_some()) {
        (Some(answer), _) => note.push_str(&format!(
            " The human's answer: {answer}\nIt is free text and may be a note rather than a code. Before typing it \
             anywhere, check that it looks like what you asked for and that your process is still waiting for it."
        )),
        (None, true) if request.status == Status::Resolved => note.push_str(
            " No answer was given: the flow probably finished without a code. Check whether your process completed \
             (e.g. its auth status) instead of waiting for one.",
        ),
        _ => {}
    }
    Ok(match request.status {
        Status::Resolved => format!("The human handled it (request {id}). Continue.{note}"),
        Status::Declined => format!("The human could not or would not do it (request {id}).{note}"),
        Status::Cancelled if request.expired => format!(
            "Request {id} expired: the human didn't get to it in time. Ask again only if you still need it."
        ),
        Status::Cancelled => format!("Request {id} was cancelled."),
        Status::Pending => {
            let status = fetch_status(client).await;
            let session = status.as_ref().and_then(|s| s["session_request"].as_str().map(str::to_string));
            let now = now_ms();
            let delivery = delivery_line(&request, session.as_deref(), now);
            // The phone got to the request, so whatever Tailscale is doing didn't stop it.
            let reached = request.seen_at.is_some() || request.session_at.is_some();
            let warning = status.as_ref().and_then(|s| warning_from(s, now)).filter(|_| !reached);
            pending_text(id, &background_wait(id), delivery.as_deref(), warning.as_ref().map(Warning::text))
        }
    })
}

/// Waits on the daemon until the request closes or `deadline`. The daemon may restart (update,
/// crash) while we wait; requests survive that, so ride it out instead of failing the agent's call.
async fn wait_until(
    client: &reqwest::Client,
    id: &str,
    deadline: Instant,
    outage_started: &mut Option<Instant>,
) -> Result<Request, String> {
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now()).as_secs().max(1);
        let attempt = client
            .get(format!("{}/v1/requests/{id}/wait?timeout_s={remaining}", daemon()))
            .send()
            .await;
        match attempt {
            Ok(response) if !response.status().is_success() => {
                return Err(format!("Request {id}: {}", response.text().await.unwrap_or_default()));
            }
            Ok(response) => return response.json().await.map_err(|e| e.to_string()),
            Err(e) => {
                let since = *outage_started.get_or_insert_with(Instant::now);
                if since.elapsed() > DAEMON_OUTAGE_GRACE {
                    return Err(daemon_down(e));
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }
}

/// Waits until the request closes or `seconds` are over, for the CLI: longer than the daemon holds
/// one call (10 minutes), and through any number of its restarts.
pub async fn wait_long(client: &reqwest::Client, id: &str, seconds: u64) -> Result<Request, String> {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    loop {
        let request = wait_until(client, id, deadline, &mut None).await?;
        if request.status != Status::Pending || Instant::now() >= deadline {
            return Ok(request);
        }
    }
}

/// The command that waits without holding up the agent.
fn background_wait(id: &str) -> String {
    let binary = std::env::current_exe().map_or_else(|_| "shedbell".into(), |p| p.display().to_string());
    format!("'{binary}' wait {id}")
}

/// Withdraws a request and says what became of it: the human may have been faster.
pub async fn cancel(client: &reqwest::Client, id: &str) -> Result<String, String> {
    let response =
        client.post(format!("{}/v1/requests/{id}/cancel", daemon())).send().await.map_err(daemon_down)?;
    if !response.status().is_success() {
        return Err(format!("Request {id}: {}", response.text().await.unwrap_or_default()));
    }
    let request: Request = response.json().await.map_err(|e| e.to_string())?;
    Ok(match request.status {
        Status::Resolved => format!("Request {id} was not withdrawn: the human had already handled it."),
        Status::Declined => format!("Request {id} was not withdrawn: the human had already declined it."),
        _ if request.expired => format!("Request {id} had already expired."),
        _ => format!("Request {id} withdrawn."),
    })
}

fn daemon_down(e: reqwest::Error) -> String {
    format!("Shedbell is not running on this machine ({e}). Start Shedbell.app, or ask the human directly.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::CreateRequest;

    const MIN: u64 = 60_000;

    fn pending() -> Request {
        let store = crate::store::Store::default();
        store.create(serde_json::from_value::<CreateRequest>(json!({"reason": "GitHub sign-in"})).unwrap(), crate::protocol::Kind::Agent)
    }

    #[test]
    fn delivery_line_prefers_what_the_phone_did() {
        let now = 100 * MIN;
        let mut r = pending();
        assert_eq!(delivery_line(&r, None, now), None, "nothing known yet");

        r.pushed_at = Some(now - MIN);
        assert_eq!(delivery_line(&r, None, now), None, "pushed a minute ago: give the human time");
        r.pushed_at = Some(now - 3 * MIN);
        let line = delivery_line(&r, None, now).unwrap();
        assert!(line.starts_with("The notification went out 3 min ago but the iPhone hasn't opened"), "{line}");

        r.push_error = Some("no iPhone is paired with this machine".into());
        let line = delivery_line(&r, None, now).unwrap();
        assert!(line.starts_with("The human was not notified (no iPhone is paired"), "{line}");
        assert!(line.contains("tell them in your chat") || line.contains("Tell them in your chat"));

        r.seen_at = Some(now - 20_000);
        assert_eq!(delivery_line(&r, None, now).unwrap(), "The human looked at it less than a minute ago.");
        r.session_at = Some(now - 2 * MIN);
        r.seen_at = Some(now - 5 * MIN);
        assert_eq!(delivery_line(&r, None, now).unwrap(), "The human looked at it 2 min ago.", "the latest of the two");

        let line = delivery_line(&r, Some(&r.id), now).unwrap();
        assert!(line.starts_with("The human is working on it right now"));
        assert_eq!(delivery_line(&r, Some("other"), now).unwrap(), "The human looked at it 2 min ago.");
    }

    fn status(tailscale_ok: bool, lan: Value) -> Value {
        json!({"tailscale": {"ok": tailscale_ok, "error": "Tailscale is stopped"}, "lan": lan})
    }

    #[test]
    fn tailscale_warning_depends_on_the_wifi_path() {
        let now = 1_000 * MIN;
        let lan = |enabled: bool, contact: Option<u64>| json!({"enabled": enabled, "last_contact_at": contact});
        assert_eq!(warning_from(&status(true, lan(false, None)), now), None);
        assert!(matches!(warning_from(&status(false, lan(true, None)), now), Some(Warning::Unreachable(_))));
        assert!(matches!(warning_from(&status(false, Value::Null), now), Some(Warning::Unreachable(_))), "old daemon");
        assert_eq!(warning_from(&status(false, lan(true, Some(now - 2 * MIN))), now), None, "a phone is on the Wi-Fi");
        let older = warning_from(&status(false, lan(true, Some(now - 120 * MIN))), now);
        assert!(matches!(&older, Some(Warning::WifiOnly(t)) if t.contains("(Tailscale is stopped)")), "{older:?}");
        assert!(matches!(warning_from(&status(false, lan(false, Some(now - MIN))), now), Some(Warning::Unreachable(_))), "lan=0");
        let broken = json!({"enabled": true, "last_contact_at": now - MIN, "error": "cannot listen on port 8642"});
        assert!(matches!(warning_from(&status(false, broken), now), Some(Warning::Unreachable(_))));
    }

    #[test]
    fn agents_are_reminded_of_their_own_open_requests_only() {
        let (mut first, other) = (pending(), pending());
        first.id = "r_first".into();
        first.agent = Some("Claude Code".into());
        let now = first.created_at + 3 * 60 * MIN;
        let open = [other, first];
        let earlier = ["r_first".to_string(), "r_handled".to_string()];
        let text = reminder(&open, &earlier, now).unwrap();
        assert!(text.ends_with(":\n- r_first · asked 3 h ago · Claude Code · GitHub sign-in"), "{text}");
        assert_eq!(reminder(&open, &["r_handled".into()], now), None);

        let list = list_text(&open, &earlier, now);
        assert_eq!(list.matches("(from this session)").count(), 1, "{list}");
        assert_eq!(list_text(&[], &earlier, now), "No open requests on this machine.");
    }

    #[test]
    fn pending_text_puts_delivery_before_instructions() {
        let text = pending_text("r1", "shedbell wait r1", Some("The human looked at it 1 min ago."), Some("Warning: x"));
        assert_eq!(
            text,
            "Still waiting for the human (request r1). The human looked at it 1 min ago. They may be away for a \
             while, so don't sit in another wait: if you can run a shell command in the background, start \
             `shedbell wait r1` there. It ends when they are done. Do whatever doesn't depend on this meanwhile, or \
             end your turn. Without background commands, call wait_for_human with this id. If the blocker is gone, \
             call cancel_human_request.\nWarning: x"
        );
    }
}
