//! Minimal MCP server over stdio (newline-delimited JSON-RPC) exposing the request tools.
//! Talks to the local daemon API; tool calls run concurrently so a long wait never blocks pings.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;

use crate::protocol::{Request, Status};

const DAEMON: &str = "http://127.0.0.1:8641";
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
Run CLIs that save credentials to the macOS keychain in the GUI session, not over SSH.";

const ASK_HELP: &str = "Only set this when the flow will visibly show a code or value on screen that you must type \
back into your process, e.g. \"Paste the code shown after you approve (leave empty if no code appears)\". \
Say what the human should do if nothing is shown. The human gets a text field (and can pull in text they copied \
on this machine); the answer is free text from a person, so it may be a note rather than a code.";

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
                "cancel_human_request" => cancel(client, args).await,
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
                    "login": {"type": "boolean", "description": "Set for a browser sign-in. Lets the human choose Mac autofill before selecting a field. Never include credentials."},
                    "wait_seconds": wait,
                },
                "required": ["reason"],
            },
        },
        {
            "name": "wait_for_human",
            "description": "Keep waiting on a request from request_human that is still pending.",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "string"}, "wait_seconds": wait},
                "required": ["id"],
            },
        },
        {
            "name": "cancel_human_request",
            "description": "Withdraw a pending request, e.g. because the blocker went away.",
            "inputSchema": {"type": "object", "properties": {"id": {"type": "string"}}, "required": ["id"]},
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
        "agent": std::env::var("SHEDBELL_AGENT").ok(),
    });
    let created: Request = client
        .post(format!("{DAEMON}/v1/requests"))
        .json(&body)
        .send()
        .await
        .map_err(daemon_down)?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    wait(client, &created.id, args).await
}

async fn wait_for_human(client: &reqwest::Client, args: &Value) -> Result<String, String> {
    let id = args["id"].as_str().ok_or("id is required")?;
    wait(client, id, args).await
}

async fn wait(client: &reqwest::Client, id: &str, args: &Value) -> Result<String, String> {
    let seconds = args["wait_seconds"].as_u64().unwrap_or(DEFAULT_WAIT).clamp(1, MAX_WAIT);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut outage_started: Option<Instant> = None;
    // The daemon may restart (update, crash) while we wait; requests survive that, so ride it out
    // instead of failing the agent's call.
    let request: Request = loop {
        let remaining = deadline.saturating_duration_since(Instant::now()).as_secs().max(1);
        let attempt = client
            .get(format!("{DAEMON}/v1/requests/{id}/wait?timeout_s={remaining}"))
            .send()
            .await;
        match attempt {
            Ok(response) => break response.json().await.map_err(|e| e.to_string())?,
            Err(e) => {
                let since = *outage_started.get_or_insert_with(Instant::now);
                if since.elapsed() > DAEMON_OUTAGE_GRACE {
                    return Err(daemon_down(e));
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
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
        Status::Cancelled => format!("Request {id} was cancelled."),
        Status::Pending => format!(
            "Still waiting for the human (request {id}). Call wait_for_human with this id to keep waiting, \
             or cancel_human_request if the blocker is gone."
        ),
    })
}

async fn cancel(client: &reqwest::Client, args: &Value) -> Result<String, String> {
    let id = args["id"].as_str().ok_or("id is required")?;
    client
        .post(format!("{DAEMON}/v1/requests/{id}/cancel"))
        .send()
        .await
        .map_err(daemon_down)?;
    Ok(format!("Request {id} cancelled."))
}

fn daemon_down(e: reqwest::Error) -> String {
    format!("Shedbell is not running on this machine ({e}). Start Shedbell.app, or ask the human directly.")
}
