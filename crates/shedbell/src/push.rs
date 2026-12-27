//! Registered phones and push delivery (docs/protocol.md, "Push (APNs)" and "Push relay").
//!
//! Modes, decided at startup:
//! - **direct**: `~/.shedbell/apns.json` exists = `{"key_id": "...", "team_id": "...",
//!   "topic": "com.shedbell.app", "key_path": "/Users/me/.shedbell/AuthKey.p8"}`. The shed signs
//!   APNs requests itself (developer and self-hosting mode). An unusable apns.json means off.
//! - **relay** (default): `~/.shedbell/push.json` = `{"relay": "https://push.shedbell.com"}`, or no
//!   file at all. The shed only knows each phone's opaque push handle; the relay holds the APNs key.
//! - **off**: `{"relay": ""}`. The app's inbox polling still works without pushes.

use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime};

use futures_util::future::join_all;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::protocol::{ApnsEnvironment, Device, Request, now_ms};

/// APNs rejects provider tokens older than an hour; refresh well before.
const TOKEN_LIFETIME: Duration = Duration::from_secs(45 * 60);
pub const DEFAULT_RELAY: &str = "https://push.shedbell.com";
/// For the whole push, whose last part leaves open whether it went out.
const TIMEOUT: Duration = Duration::from_secs(10);
/// Shorter, so that a network that swallows everything shows while nothing has been sent yet.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// The clocks of a machine that stayed awake don't drift apart by this much between two pushes.
const SLEPT: Duration = Duration::from_secs(5);
/// The pauses before a push that was not sent is tried again.
const RETRY_AFTER: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
    Duration::from_secs(15),
];

#[derive(Deserialize)]
struct ApnsConfig {
    key_id: String,
    team_id: String,
    topic: String,
    key_path: PathBuf,
}

#[derive(Deserialize, Default)]
struct PushConfig {
    relay: Option<String>,
}

enum Mode {
    Direct { config: ApnsConfig, key: EncodingKey, token: Mutex<Option<(Instant, String)>> },
    Relay { url: String },
    Off,
}

pub struct Push {
    mode: Mode,
    connections: Connections,
    devices: Mutex<Vec<Device>>,
    devices_path: PathBuf,
    pub(crate) retry_after: [Duration; 5],
}

/// Whether a retried push should still ring. Asked at the last moment, from the connection's task.
pub type Wanted = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Serialize)]
struct Claims {
    iss: String,
    iat: u64,
}

/// What a phone's push attempt came to.
enum Delivery {
    Sent,
    /// The token is gone for good (APNs 410, or the relay's 410): forget the device.
    Gone,
    /// Why, in a few words an agent can repeat to the human.
    Failed(String),
    /// Why, as above. There was no connection, so neither the relay nor a phone knows of this push.
    NotSent(String),
}

/// What a push says. Neither carries request details (see protocol.md).
#[derive(Clone, Copy)]
enum Message<'a> {
    /// An agent needs the human for this request.
    Call(&'a str),
    /// The same, after a push that was not sent.
    CallAgain(&'a str, &'a Wanted),
    /// These requests are closed: their notifications go away.
    TakeBack(&'a [String]),
}

impl std::fmt::Display for Message<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Call(id) | Self::CallAgain(id, _) => write!(f, "{id}"),
            Self::TakeBack(ids) => write!(f, "take-back of {}", ids.join(", ")),
        }
    }
}

impl Push {
    pub fn load() -> Self {
        Self::load_from(&config_dir())
    }

    pub(crate) fn load_from(dir: &Path) -> Self {
        let mode = mode_from(dir);
        let connections = Connections::new(matches!(mode, Mode::Direct { .. }));
        match &mode {
            Mode::Direct { config, .. } => println!("[push] direct to APNs (key {})", config.key_id),
            Mode::Relay { url } => println!("[push] via relay {url}"),
            Mode::Off => println!("[push] off"),
        }
        let devices_path = dir.join("devices.json");
        let devices = std::fs::read_to_string(&devices_path)
            .ok()
            .and_then(|s| match serde_json::from_str(&s) {
                Ok(devices) => Some(devices),
                Err(e) => {
                    println!("[push] ignoring unreadable {}: {e}", devices_path.display());
                    None
                }
            })
            .unwrap_or_default();
        Self { mode, connections, devices: Mutex::new(devices), devices_path, retry_after: RETRY_AFTER }
    }

    /// `("relay" | "direct" | "off", registered devices)` for `/v1/status`.
    pub fn mode(&self) -> (&'static str, usize) {
        let mode = match self.mode {
            Mode::Direct { .. } => "direct",
            Mode::Relay { .. } => "relay",
            Mode::Off => "off",
        };
        (mode, self.lock().len())
    }

    /// Adds or replaces a phone (same name, token, or handle). False if it carries neither a
    /// push handle nor a token.
    pub fn register(&self, mut device: Device) -> bool {
        let clean = |s: Option<String>| s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        device.push_handle = clean(device.push_handle);
        device.apns_token = clean(device.apns_token);
        if device.push_handle.is_none() && device.apns_token.is_none() {
            return false;
        }
        let same = |a: &Option<String>, b: &Option<String>| a.is_some() && a == b;
        let mut devices = self.lock();
        // Never by name: iOS calls every phone "iPhone", and two of them would push each other out.
        // What a reinstalled app leaves behind goes with its first failed push.
        devices.retain(|d| {
            !same(&d.apns_token, &device.apns_token) && !same(&d.push_handle, &device.push_handle)
        });
        println!(
            "[push] registered {} ({:?}{}{})",
            device.name,
            device.environment,
            device.push_handle.as_deref().map_or(String::new(), |h| format!(", handle …{}", tail(h))),
            device.apns_token.as_deref().map_or(String::new(), |t| format!(", token …{}", tail(t))),
        );
        devices.push(device);
        self.save(&devices);
        true
    }

    /// Alerts every registered phone. The payload carries no request details (see protocol.md).
    /// `Ok` if at least one phone's push went out, else why none did (for `Request.push_error`),
    /// and the phones to try `again`: those whose push was not sent.
    pub async fn notify(&self, request: &Request) -> (Result<(), String>, Vec<Device>) {
        let mut missed = Vec::new();
        let devices = self.lock().clone();
        (self.send(devices, Message::Call(&request.id), &mut missed).await, missed)
    }

    /// Alerts a phone that `notify` missed, unless that isn't `wanted` any more by the time the
    /// connection stands. Also says whether it was missed again.
    pub async fn again(&self, request: &Request, phone: Device, wanted: &Wanted) -> (Result<(), String>, bool) {
        let mut missed = Vec::new();
        let outcome = self.send(vec![phone], Message::CallAgain(&request.id, wanted), &mut missed).await;
        (outcome, !missed.is_empty())
    }

    /// Has every phone remove its notifications for these requests, without a sound.
    pub async fn take_back(&self, requests: &[String]) -> Result<(), String> {
        let devices = self.lock().clone();
        self.send(devices, Message::TakeBack(requests), &mut Vec::new()).await
    }

    async fn send(&self, devices: Vec<Device>, message: Message<'_>, missed: &mut Vec<Device>) -> Result<(), String> {
        if matches!(self.mode, Mode::Off) {
            return Err("pushes are turned off on this machine".into());
        }
        if devices.is_empty() {
            return Err("no iPhone is paired with this machine".into());
        }
        let mut gone = Vec::new();
        let mut sent = false;
        let mut failure = None;
        // All at once: no phone waits for another one's round trip, or its timeout.
        let deliveries = join_all(devices.iter().map(|device| self.deliver(device, message))).await;
        for (device, delivery) in devices.into_iter().zip(deliveries) {
            match delivery {
                Delivery::Sent => sent = true,
                Delivery::Gone => {
                    failure = Some(format!("{} is no longer registered for notifications", device.name));
                    gone.push(device);
                }
                Delivery::Failed(why) => failure = Some(why),
                Delivery::NotSent(why) => {
                    failure = Some(why);
                    missed.push(device);
                }
            }
        }
        if !gone.is_empty() {
            let mut devices = self.lock();
            devices.retain(|d| {
                !gone.iter().any(|g| g.name == d.name && g.push_handle == d.push_handle && g.apns_token == d.apns_token)
            });
            for device in &gone {
                println!("[push] dropped {}: its token is no longer valid", device.name);
            }
            self.save(&devices);
        }
        if sent { Ok(()) } else { Err(failure.unwrap_or_else(|| "the push did not go out".into())) }
    }

    async fn deliver(&self, device: &Device, message: Message<'_>) -> Delivery {
        match &self.mode {
            Mode::Off => Delivery::Failed("pushes are turned off on this machine".into()),
            Mode::Relay { url } => match &device.push_handle {
                Some(handle) => self.via_relay(url, handle, message).await,
                None => {
                    println!("[push] {} has no push handle (update the app); skipped", device.name);
                    Delivery::Failed(format!("{} needs an app update to get notifications", device.name))
                }
            },
            Mode::Direct { .. } => match &device.apns_token {
                Some(token) => self.direct(token, device.environment, message).await,
                None => {
                    println!("[push] {} has no APNs token for direct mode; skipped", device.name);
                    Delivery::Failed(format!("{} has no APNs token for direct mode", device.name))
                }
            },
        }
    }

    async fn via_relay(&self, relay: &str, handle: &str, message: Message<'_>) -> Delivery {
        let (path, body) = match message {
            Message::Call(id) | Message::CallAgain(id, _) => ("push", json!({"push_handle": handle, "request_id": id})),
            Message::TakeBack(ids) => ("take-back", json!({"push_handle": handle, "request_ids": ids})),
        };
        let post = self.connections.client().post(format!("{}/v1/{path}", relay.trim_end_matches('/')));
        let sent = with_body(post, &body, message).send().await;
        match sent {
            Ok(r) if r.status().is_success() => {
                println!("[push] sent {message} via relay to …{}", tail(handle));
                Delivery::Sent
            }
            Ok(r) if r.status() == StatusCode::GONE => Delivery::Gone,
            Ok(r) if r.status() == StatusCode::TOO_MANY_REQUESTS => {
                let retry = r.headers().get("retry-after").and_then(|v| v.to_str().ok()).unwrap_or("?").to_string();
                println!("[push] relay rate limit for …{} (retry after {retry} s)", tail(handle));
                Delivery::Failed("the push relay's rate limit was hit".into())
            }
            Ok(r) => {
                let status = r.status();
                let body = r.text().await.unwrap_or_default();
                println!("[push] relay {status} for …{}: {}", tail(handle), body.chars().take(200).collect::<String>());
                Delivery::Failed(format!("the push relay answered {status}"))
            }
            Err(e) => {
                println!("[push] relay unreachable: {e}");
                Delivery::without_answer(&e, "the push relay is unreachable from this machine".into())
            }
        }
    }

    async fn direct(&self, device: &str, environment: ApnsEnvironment, message: Message<'_>) -> Delivery {
        let Mode::Direct { config, .. } = &self.mode else { return Delivery::Failed("not in direct mode".into()) };
        let Some(token) = self.provider_token() else { return Delivery::Failed("signing the APNs token failed".into()) };
        let (kind, priority, payload) = match message {
            Message::Call(id) | Message::CallAgain(id, _) => ("alert", "10", json!({
                "aps": {
                    "alert": {"title": "Shedbell", "body": "An agent needs you"},
                    "sound": "default",
                    "interruption-level": "time-sensitive",
                    "thread-id": "shedbell"
                },
                "request_id": id,
            })),
            Message::TakeBack(ids) => ("background", "5", json!({
                "aps": {"content-available": 1},
                "closed_request_ids": ids,
            })),
        };
        let host = match environment {
            ApnsEnvironment::Development => "api.sandbox.push.apple.com",
            ApnsEnvironment::Production => "api.push.apple.com",
        };
        let post = self
            .connections
            .client()
            .post(format!("https://{host}/3/device/{device}"))
            .bearer_auth(&token)
            .header("apns-topic", &config.topic)
            .header("apns-push-type", kind)
            .header("apns-priority", priority)
            .header("apns-expiration", (now_ms() / 1000 + 600).to_string());
        let sent = with_body(post, &payload, message).send().await;
        match sent {
            Ok(r) if r.status().is_success() => {
                println!("[push] sent {message} to …{}", tail(device));
                Delivery::Sent
            }
            Ok(r) => {
                let status = r.status();
                println!("[push] APNs {status} for …{}: {}", tail(device), r.text().await.unwrap_or_default());
                if status == StatusCode::GONE { Delivery::Gone } else { Delivery::Failed(format!("APNs answered {status}")) }
            }
            Err(e) => {
                println!("[push] send failed: {e}");
                Delivery::without_answer(&e, "APNs is unreachable from this machine".into())
            }
        }
    }

    fn provider_token(&self) -> Option<String> {
        let Mode::Direct { config, key, token } = &self.mode else { return None };
        let mut cached = token.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((at, token)) = cached.as_ref() {
            if at.elapsed() < TOKEN_LIFETIME {
                return Some(token.clone());
            }
        }
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(config.key_id.clone());
        let claims = Claims { iss: config.team_id.clone(), iat: now_ms() / 1000 };
        match jsonwebtoken::encode(&header, &claims, key) {
            Ok(token) => {
                *cached = Some((Instant::now(), token.clone()));
                Some(token)
            }
            Err(e) => {
                println!("[push] signing failed: {e}");
                None
            }
        }
    }

    fn save(&self, devices: &[Device]) {
        if let Some(dir) = self.devices_path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string_pretty(devices) {
            let _ = std::fs::write(&self.devices_path, json);
        }
    }

    /// For relays with a certificate made by the test, however slow the machine.
    #[cfg(test)]
    pub(crate) fn trust_any_certificate(&self) {
        let client = builder(false, 6 * TIMEOUT, 6 * TIMEOUT).tls_danger_accept_invalid_certs(true).build().unwrap();
        self.connections.latest.lock().unwrap().0 = client;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Device>> {
        self.devices.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The HTTP client, replaced after the machine slept. reqwest reuses connections for 90 s, but its
/// clock stands still during sleep: it would write a push into one that died hours ago, and lose it.
struct Connections {
    direct: bool,
    /// And when it was last used, on the clock that stops during sleep and on the one that doesn't.
    latest: Mutex<(reqwest::Client, Instant, SystemTime)>,
}

impl Connections {
    fn new(direct: bool) -> Self {
        let client = builder(direct, CONNECT_TIMEOUT, TIMEOUT).build().unwrap_or_default();
        Self { direct, latest: Mutex::new((client, Instant::now(), SystemTime::now())) }
    }

    fn client(&self) -> reqwest::Client {
        let mut latest = self.latest.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if latest.2.elapsed().unwrap_or_default() > latest.1.elapsed() + SLEPT {
            println!("[push] this machine slept: connecting anew");
            latest.0 = builder(self.direct, CONNECT_TIMEOUT, TIMEOUT).build().unwrap_or_default();
        }
        (latest.1, latest.2) = (Instant::now(), SystemTime::now());
        latest.0.clone()
    }
}

fn builder(direct: bool, connect: Duration, whole: Duration) -> reqwest::ClientBuilder {
    let builder = reqwest::Client::builder().connect_timeout(connect).timeout(whole);
    // APNs speaks HTTP/2 only.
    if direct { builder.http2_prior_knowledge() } else { builder }
}

impl Delivery {
    /// Without a connection (no network, DNS, TCP or TLS) the push was not sent. Later errors, a
    /// timeout above all, leave open whether it rang, and ringing twice is worse than not at all.
    fn without_answer(error: &reqwest::Error, why: String) -> Self {
        if error.is_connect() { Self::NotSent(why) } else { Self::Failed(why) }
    }
}

fn with_body(post: reqwest::RequestBuilder, body: &serde_json::Value, message: Message<'_>) -> reqwest::RequestBuilder {
    let Message::CallAgain(_, wanted) = message else { return post.json(body) };
    let body = LastMoment { body: Some(body.to_string().into()), wanted: wanted.clone() };
    post.header(reqwest::header::CONTENT_TYPE, "application/json").body(reqwest::Body::wrap(body))
}

/// A body that is handed over once the connection stands, and only if the push is still wanted.
/// Otherwise the request breaks off without it, and nobody can act on that.
struct LastMoment {
    body: Option<axum::body::Bytes>,
    wanted: Wanted,
}

#[derive(Debug)]
struct NotWanted;

impl std::fmt::Display for NotWanted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("nobody needs to come any more")
    }
}

impl std::error::Error for NotWanted {}

impl http_body::Body for LastMoment {
    type Data = axum::body::Bytes;
    type Error = NotWanted;

    fn poll_frame(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Result<http_body::Frame<Self::Data>, NotWanted>>> {
        let body = self.body.take();
        Poll::Ready(body.map(|body| if (self.wanted)() { Ok(http_body::Frame::data(body)) } else { Err(NotWanted) }))
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_none()
    }

    fn size_hint(&self) -> http_body::SizeHint {
        http_body::SizeHint::with_exact(self.body.as_ref().map_or(0, |b| b.len() as u64))
    }
}

fn mode_from(dir: &Path) -> Mode {
    let apns = dir.join("apns.json");
    if apns.exists() {
        let direct = std::fs::read_to_string(&apns)
            .map_err(|e| e.to_string())
            .and_then(|s| serde_json::from_str::<ApnsConfig>(&s).map_err(|e| e.to_string()))
            .and_then(|c| {
                let pem = std::fs::read(&c.key_path).map_err(|e| format!("{}: {e}", c.key_path.display()))?;
                let key = EncodingKey::from_ec_pem(&pem).map_err(|e| e.to_string())?;
                Ok((c, key))
            });
        return match direct {
            Ok((config, key)) => Mode::Direct { config, key, token: Mutex::new(None) },
            Err(e) => {
                println!("[push] apns.json unusable ({e}); pushes off. Remove it to use the relay.");
                Mode::Off
            }
        };
    }
    let config: PushConfig = match std::fs::read_to_string(dir.join("push.json")) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
            println!("[push] push.json unreadable ({e}); using the default relay");
            PushConfig::default()
        }),
        Err(_) => PushConfig::default(),
    };
    match config.relay.as_deref().map(str::trim) {
        None => Mode::Relay { url: DEFAULT_RELAY.into() },
        Some("") => Mode::Off,
        Some(url) => Mode::Relay { url: url.to_string() },
    }
}

/// `~/.shedbell`, or `$SHEDBELL_HOME` for a second (development) daemon beside the live one.
pub fn config_dir() -> PathBuf {
    match std::env::var_os("SHEDBELL_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => home_dir().join(".shedbell"),
    }
}

/// The user's home directory (not affected by `SHEDBELL_HOME`).
pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

/// The last characters of a token or handle: enough to tell phones apart in logs, useless to anyone else.
fn tail(token: &str) -> &str {
    let start = token.char_indices().rev().nth(5).map_or(0, |(i, _)| i);
    &token[start..]
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use axum::Json;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode as HttpStatus};
    use axum::routing::post;

    use super::*;
    use crate::protocol::Status;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("shedbell-push-{name}-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn device(name: &str, handle: Option<&str>, token: Option<&str>) -> Device {
        Device {
            push_handle: handle.map(Into::into),
            apns_token: token.map(Into::into),
            environment: ApnsEnvironment::Production,
            name: name.into(),
        }
    }

    fn request(id: &str) -> Request {
        Request {
            id: id.into(),
            approval: None,
            sudo: None,
            kind: crate::protocol::Kind::Agent,
            status: Status::Pending,
            reason: "test".into(),
            login: false,
            app: None,
            title: None,
            agent: None,
            created_at: now_ms(),
            updated_at: now_ms(),
            note: None,
            ask: None,
            answer: None,
            pushed_at: None,
            push_error: None,
            seen_at: None,
            session_at: None,
            expires_in_s: None,
            waited_at: None,
            expired: false,
            opened: false,
            taken_back: false,
            screen_locked: false,
        }
    }

    /// Serves `app` on an ephemeral localhost port.
    async fn serve(app: axum::Router) -> SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        addr
    }

    #[test]
    fn modes_follow_config_files() {
        let dir = temp_dir("modes");
        assert_eq!(Push::load_from(&dir).mode(), ("relay", 0));
        assert!(matches!(mode_from(&dir), Mode::Relay { url } if url == DEFAULT_RELAY));

        std::fs::write(dir.join("push.json"), r#"{"relay": "http://127.0.0.1:8787/"}"#).unwrap();
        assert!(matches!(mode_from(&dir), Mode::Relay { url } if url == "http://127.0.0.1:8787/"));

        std::fs::write(dir.join("push.json"), r#"{"relay": ""}"#).unwrap();
        assert_eq!(Push::load_from(&dir).mode().0, "off");

        // An apns.json wins over push.json; a broken one turns pushes off rather than silently
        // routing through the relay.
        std::fs::write(
            dir.join("apns.json"),
            r#"{"key_id": "K", "team_id": "T", "topic": "x", "key_path": "/nonexistent.p8"}"#,
        )
        .unwrap();
        assert_eq!(Push::load_from(&dir).mode().0, "off");
    }

    #[test]
    fn loads_devices_from_before_relay_mode() {
        let dir = temp_dir("compat");
        std::fs::write(
            dir.join("devices.json"),
            r#"[{"apns_token": "abc123def456", "environment": "development", "name": "Old iPhone"}]"#,
        )
        .unwrap();
        let push = Push::load_from(&dir);
        assert_eq!(push.mode(), ("relay", 1));
        let devices = push.lock().clone();
        assert_eq!(devices[0].apns_token.as_deref(), Some("abc123def456"));
        assert_eq!(devices[0].push_handle, None);
    }

    #[test]
    fn register_replaces_and_validates() {
        let dir = temp_dir("register");
        let push = Push::load_from(&dir);
        assert!(!push.register(device("Empty", None, Some("  "))));
        assert!(push.register(device("iPhone", Some("handle-1"), Some("token-1"))));
        // Renamed phone, same handle: replaced, not duplicated.
        assert!(push.register(device("Renamed", Some("handle-1"), None)));
        assert!(push.register(device("iPad", None, Some("token-2"))));
        assert_eq!(push.mode().1, 2);
        // Another phone with the same name is another phone.
        assert!(push.register(device("iPad", None, Some("token-3"))));
        assert_eq!(push.mode().1, 3);
        let saved: Vec<Device> =
            serde_json::from_str(&std::fs::read_to_string(dir.join("devices.json")).unwrap()).unwrap();
        assert_eq!(saved.len(), 3);
        assert_eq!(saved[0].name, "Renamed");
        // Absent fields stay absent on disk.
        assert!(!std::fs::read_to_string(dir.join("devices.json")).unwrap().contains("null"));
    }

    #[tokio::test]
    async fn notify_says_why_nobody_was_reached() {
        let dir = temp_dir("why");
        let push = Push::load_from(&dir);
        assert_eq!(push.notify(&request("r_1")).await.0, Err("no iPhone is paired with this machine".into()));
        std::fs::write(dir.join("push.json"), r#"{"relay": ""}"#).unwrap();
        let off = Push::load_from(&dir);
        assert!(off.notify(&request("r_1")).await.0.unwrap_err().contains("turned off"));
    }

    #[test]
    fn tails_are_short() {
        assert_eq!(tail("0123456789abcdef"), "abcdef");
        assert_eq!(tail("abc"), "abc");
        assert_eq!(tail("ééééééé"), "éééééé");
    }

    #[tokio::test]
    async fn relay_mode_pushes_handles_and_drops_gone_devices() {
        type Seen = Arc<Mutex<Vec<serde_json::Value>>>;
        async fn relay(State(seen): State<Seen>, Json(body): Json<serde_json::Value>) -> HttpStatus {
            let gone = body["push_handle"] == "gone-handle";
            seen.lock().unwrap().push(body);
            if gone { HttpStatus::GONE } else { HttpStatus::NO_CONTENT }
        }
        let seen: Seen = Arc::default();
        let addr = serve(axum::Router::new().route("/v1/push", post(relay)).with_state(seen.clone())).await;

        let dir = temp_dir("relay");
        std::fs::write(dir.join("push.json"), format!(r#"{{"relay": "http://{addr}/"}}"#)).unwrap();
        let push = Push::load_from(&dir);
        push.register(device("Kept", Some("good-handle"), Some("token-a")));
        push.register(device("Gone", Some("gone-handle"), Some("token-b")));
        push.register(device("Old app", None, Some("token-c")));

        assert_eq!(push.notify(&request("r_abc123")).await.0, Ok(()), "one phone got it");

        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 2, "devices without a handle are skipped in relay mode");
        assert!(seen.contains(&json!({"push_handle": "good-handle", "request_id": "r_abc123"})));
        let names: Vec<String> = push.lock().iter().map(|d| d.name.clone()).collect();
        assert_eq!(names, ["Kept", "Old app"]);
        let saved = std::fs::read_to_string(dir.join("devices.json")).unwrap();
        assert!(!saved.contains("gone-handle"));
    }

    #[tokio::test]
    async fn all_phones_are_pushed_at_once() {
        // The relay answers nobody until every phone's push has arrived and another phone has
        // registered. One push after another, the first would only time out and its phone stay.
        let everyone = Arc::new(tokio::sync::Barrier::new(4));
        let relay = everyone.clone();
        let app = axum::Router::new().route("/v1/push", post(move || async move {
            relay.wait().await; // all arrived
            relay.wait().await; // the new phone is registered
            HttpStatus::GONE
        }));
        let addr = serve(app).await;
        let dir = temp_dir("at-once");
        std::fs::write(dir.join("push.json"), format!(r#"{{"relay": "http://{addr}"}}"#)).unwrap();
        let push = Arc::new(Push::load_from(&dir));
        for name in ["First", "Second", "Third"] {
            push.register(device(name, Some(name), None));
        }
        let registering = push.clone();
        tokio::spawn(async move {
            everyone.wait().await;
            registering.register(device("New", Some("New"), None));
            everyone.wait().await;
        });

        let (outcome, _) = push.notify(&request("r_1")).await;

        assert_eq!(outcome, Err("Third is no longer registered for notifications".into()), "the last phone's failure");
        let names = |devices: &[Device]| devices.iter().map(|d| d.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&push.lock()), ["New"], "each phone got its answer, and the new one is kept");
        let saved = std::fs::read_to_string(dir.join("devices.json")).unwrap();
        assert_eq!(names(&serde_json::from_str::<Vec<Device>>(&saved).unwrap()), ["New"]);
    }

    #[tokio::test]
    async fn taking_back_never_uses_the_path_that_rings() {
        // A relay from before take-back only knows /v1/push, which always sends the alert.
        let rang = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ring = rang.clone();
        let app = axum::Router::new().route("/v1/push", post(move || async move {
            ring.store(true, std::sync::atomic::Ordering::Relaxed);
            HttpStatus::NO_CONTENT
        }));
        let addr = serve(app).await;
        let dir = temp_dir("take-back");
        std::fs::write(dir.join("push.json"), format!(r#"{{"relay": "http://{addr}"}}"#)).unwrap();
        let push = Push::load_from(&dir);
        push.register(device("iPhone", Some("handle"), None));
        assert!(push.take_back(&["r_1".into()]).await.is_err());
        assert!(!rang.load(std::sync::atomic::Ordering::Relaxed));
        assert_eq!(push.mode().1, 1, "the phone stays registered");
    }

    /// Whether the phone is to be tried again after this relay's answer.
    async fn missed(relay: axum::Router) -> bool {
        let addr = serve(relay).await;
        let dir = temp_dir("missed");
        std::fs::write(dir.join("push.json"), format!(r#"{{"relay": "http://{addr}"}}"#)).unwrap();
        let push = Push::load_from(&dir);
        push.connections.latest.lock().unwrap().0 =
            builder(false, TIMEOUT, Duration::from_millis(500)).build().unwrap();
        push.register(device("iPhone", Some("handle"), None));
        let (outcome, missed) = push.notify(&request("r_1")).await;
        assert!(outcome.is_err(), "the agent hears about it at once");
        !missed.is_empty()
    }

    /// The relay counts every push that reaches it, and says 502 also when Apple may have taken it.
    #[tokio::test]
    async fn a_push_that_reached_the_relay_is_never_repeated() {
        for status in [400, 403, 404, 410, 429, 500, 502, 503, 504] {
            let answer = HttpStatus::from_u16(status).unwrap();
            assert!(!missed(axum::Router::new().route("/v1/push", post(move || async move { answer }))).await, "{status}");
        }
        let silent = axum::Router::new().route("/v1/push", post(std::future::pending::<HttpStatus>));
        assert!(!missed(silent).await, "sent but unanswered: it may ring");
    }

    #[tokio::test]
    async fn a_silent_apns_does_not_hold_a_push_forever() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let client = builder(true, Duration::from_millis(200), Duration::from_millis(200)).build().unwrap();
        let outcome = tokio::time::timeout(6 * TIMEOUT, client.post(url).send()).await.expect("gives up by itself");
        assert!(outcome.unwrap_err().is_timeout());
    }

    #[tokio::test]
    async fn pushes_share_a_connection_until_the_machine_sleeps() {
        // Answers with the client's port, which tells connections apart.
        let ports: Arc<Mutex<Vec<u16>>> = Arc::default();
        let log = ports.clone();
        let app = axum::Router::new().route("/v1/push", post(move |axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<SocketAddr>| {
            log.lock().unwrap().push(peer.port());
            async { HttpStatus::NO_CONTENT }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await.unwrap() });
        let dir = temp_dir("sleep");
        std::fs::write(dir.join("push.json"), format!(r#"{{"relay": "http://{addr}"}}"#)).unwrap();
        let push = Push::load_from(&dir);
        push.register(device("iPhone", Some("handle"), None));

        for _ in 0..5 {
            push.notify(&request("r_1")).await.0.unwrap();
        }
        // An hour went by of which the clock behind `Instant` knows nothing.
        push.connections.latest.lock().unwrap().2 -= Duration::from_secs(3600);
        push.notify(&request("r_2")).await.0.unwrap();
        let ports = ports.lock().unwrap().clone();
        // Not each time: a push right after another can come before the connection is free again.
        assert!(ports[..5].windows(2).any(|p| p[0] == p[1]), "awake: no new handshake");
        assert!(!ports[..5].contains(&ports[5]), "after sleep: not into a connection that may be dead");
    }

    /// End to end against a running relay (`wrangler dev`) whose APNs endpoint points at a mock
    /// that this test serves. Run via `scripts/relay-e2e.sh`.
    #[tokio::test]
    #[ignore = "needs `wrangler dev` (scripts/relay-e2e.sh)"]
    async fn relay_end_to_end() {
        let relay = std::env::var("SHEDBELL_E2E_RELAY").expect("SHEDBELL_E2E_RELAY");
        let apns_port: u16 = std::env::var("SHEDBELL_E2E_APNS_PORT").expect("SHEDBELL_E2E_APNS_PORT").parse().unwrap();

        type Seen = Arc<Mutex<Vec<(String, HeaderMap, serde_json::Value)>>>;
        async fn apns(
            State(seen): State<Seen>,
            axum::extract::Path(token): axum::extract::Path<String>,
            headers: HeaderMap,
            Json(body): Json<serde_json::Value>,
        ) -> (HttpStatus, String) {
            let dead = token.starts_with("dead");
            seen.lock().unwrap().push((token, headers, body));
            if dead {
                (HttpStatus::GONE, r#"{"reason":"Unregistered"}"#.into())
            } else {
                (HttpStatus::OK, String::new())
            }
        }
        let seen: Seen = Arc::default();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", apns_port)).await.expect("bind mock APNs");
        let app = axum::Router::new().route("/3/device/{token}", post(apns)).with_state(seen.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        // The app's side: trade tokens for handles.
        let client = reqwest::Client::new();
        let handle = |token: String| {
            let client = client.clone();
            let url = format!("{relay}/v1/handles");
            async move {
                let response = client
                    .post(url)
                    .json(&json!({"apns_token": token, "environment": "development"}))
                    .send()
                    .await
                    .expect("relay reachable");
                assert_eq!(response.status(), 200);
                let body: serde_json::Value = response.json().await.unwrap();
                body["push_handle"].as_str().unwrap().to_string()
            }
        };
        let live_token = "ab".repeat(32);
        let dead_token = format!("dead{}", "cd".repeat(30));
        let (live, dead) = (handle(live_token.clone()).await, handle(dead_token.clone()).await);
        assert!(!live.contains(&live_token));

        // The shed's side: relay mode with those handles.
        let dir = temp_dir("e2e");
        std::fs::write(dir.join("push.json"), json!({"relay": relay}).to_string()).unwrap();
        let push = Push::load_from(&dir);
        assert_eq!(push.mode().0, "relay");
        push.register(device("Live", Some(&live), None));
        push.register(device("Dead", Some(&dead), None));
        assert_eq!(push.notify(&request("r_e2e1")).await.0, Ok(()), "the live phone was reached");
        assert_eq!(push.take_back(&["r_e2e1".into(), "r_e2e0".into()]).await, Ok(()));

        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 3);
        let (token, headers, body) = &seen[2];
        assert_eq!(token, &live_token);
        assert_eq!((&headers["apns-push-type"], &headers["apns-priority"]), (&"background".parse().unwrap(), &"5".parse().unwrap()));
        assert_eq!(body, &json!({"aps": {"content-available": 1}, "closed_request_ids": ["r_e2e1", "r_e2e0"]}));
        let (_, headers, body) = seen[..2].iter().find(|(token, ..)| token == &live_token).expect("the live phone's alert");
        assert_eq!(headers["apns-topic"], "com.shedbell.app");
        assert_eq!(headers["apns-push-type"], "alert");
        assert_eq!(headers["apns-priority"], "10");
        assert!(headers["authorization"].to_str().unwrap().starts_with("bearer ey"));
        assert_eq!(body["request_id"], "r_e2e1");
        assert_eq!(body["aps"]["alert"]["body"], "An agent needs you");
        let names: Vec<String> = push.lock().iter().map(|d| d.name.clone()).collect();
        assert_eq!(names, ["Live"], "the relay's 410 drops the device");
        println!("e2e ok: relay → mock APNs → 204, Unregistered → 410 → device dropped");
    }
}
