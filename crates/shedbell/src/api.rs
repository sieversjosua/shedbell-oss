//! HTTP APIs: local (agents, via MCP) and the phone's, served on the tailnet (Tailscale identity)
//! and on the local network (pinned TLS + device token). See docs/protocol.md.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{ConnectInfo, Path, Query, Request as HttpRequest, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use str0m::change::{SdpAnswer, SdpOffer};

use crate::lan::{Conn, Lan, LanEnrollment, LanInfo, Via};
use crate::protocol::{CreateRequest, Device, Finish, Kind, RemoteStart, Request, Status, TargetChoice, now_ms};
use crate::push::{Push, Wanted};
use crate::session::{Opening, Sessions};
use crate::status::PhoneContact;
use crate::store::{self, Store};
use crate::tailscale::Tailscale;

const MAX_WAIT: Duration = Duration::from_secs(600);
/// A remote session with no phone connected for this long is cancelled.
const REMOTE_IDLE_MS: u64 = 2 * 60 * 1000;
const REMOTE_SWEEP: Duration = Duration::from_secs(15);
const EXPIRY_SWEEP: Duration = Duration::from_secs(20);
/// Closed requests an inbox gets: as many as the apps show (`historyLimit` in InboxModel.swift).
const PHONE_HISTORY: usize = 20;

pub struct App {
    pub store: Store,
    pub sessions: Sessions,
    pub push: Push,
    pub awake: crate::power::StayAwake,
    pub tailscale: Tailscale,
    pub lan: Arc<Lan>,
    pub phone: Mutex<PhoneContact>,
    /// The express opening (see hello.rs).
    pub express: crate::hello::Desk,
}

impl App {
    /// Whether the tailnet device at `peer` is the shed owner's. If so, the phone was in contact.
    pub async fn owner_calls(&self, peer: IpAddr) -> bool {
        let (login, owner) = (self.tailscale.whois(peer).await, self.tailscale.owner());
        let own = login.is_some() && login == owner;
        if own {
            self.contact(Via::Tailnet);
        } else {
            println!("[api] refused {peer} ({:?})", (login, owner));
        }
        own
    }

    /// A phone made an authenticated request.
    fn contact(&self, via: Via) {
        let mut phone = self.phone.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        phone.last_contact_at = Some(now_ms());
        phone.via = Some(via);
    }

    pub fn phone_contact(&self) -> PhoneContact {
        self.phone.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
}

type Shared = State<Arc<App>>;
type ApiResult<T> = Result<Json<T>, (StatusCode, String)>;

pub fn local(app: Arc<App>) -> Router {
    let router = Router::new()
        .route("/v1/requests", post(create).get(list))
        .route("/v1/1password", post(request_approval))
        .route("/v1/sudo", post(sudo_command))
        .route("/v1/sudo/setup", post(sudo_setup))
        .route("/v1/requests/{id}/wait", get(wait))
        .route("/v1/requests/{id}/cancel", post(cancel))
        .route("/v1/status", get(status))
        .route("/v1/pairing", get(pairing))
        .route("/v1/lan/reset", post(lan_reset))
        .route("/v1/debug/windows", get(debug_windows));
    #[cfg(target_os = "linux")]
    let router = router.route("/v1/doctor", get(doctor));
    router.with_state(app)
}

/// Run in the daemon, whose environment is the desktop session's; a shell over SSH sees none of it.
#[cfg(target_os = "linux")]
async fn doctor() -> Json<Vec<crate::doctor::Check>> {
    Json(tokio::task::spawn_blocking(crate::doctor::checks).await.unwrap_or_default())
}

/// The tailnet API: the phone's routes for the shed owner's devices (Tailscale identity).
pub fn tailnet(app: Arc<App>) -> Router {
    phone_routes()
        .route("/v1/requests/{id}/1password", get(approval).post(approve))
        .route("/v1/lan/enroll", post(enroll))
        .layer(middleware::from_fn_with_state(app.clone(), lan_header))
        .layer(middleware::from_fn_with_state(app.clone(), express_header))
        .layer(middleware::from_fn_with_state(app.clone(), owner_only))
        .with_state(app)
}

/// The local network API: the same routes for enrolled devices (bearer token). Enrolling itself
/// takes a pairing code instead, so it sits outside the token check.
pub fn lan(app: Arc<App>) -> Router {
    phone_routes()
        .layer(middleware::from_fn_with_state(app.clone(), lan_header))
        .layer(middleware::from_fn_with_state(app.clone(), lan_token))
        .route("/v1/lan/enroll", post(enroll).layer(middleware::from_fn_with_state(app.clone(), lan_header)))
        .with_state(app)
}

/// Every route the phone uses, whichever way it came in.
fn phone_routes() -> Router<Arc<App>> {
    Router::new()
        .route("/v1/requests", get(phone_list))
        .route("/v1/changes", get(changes))
        .route("/v1/remote", post(remote))
        .route("/v1/requests/{id}", get(fetch))
        .route("/v1/requests/{id}/session", post(session))
        .route("/v1/requests/{id}/resolve", post(resolve))
        .route("/v1/requests/{id}/decline", post(decline))
        .route("/v1/requests/{id}/windows", get(windows))
        .route("/v1/requests/{id}/clipboard", get(clipboard))
        .route("/v1/requests/{id}/target", post(target))
        .route("/v1/requests/{id}/report", post(report))
        .route("/v1/requests/{id}/sudo", get(sudo_payload).post(sudo_answer))
        .route("/v1/devices", post(register))
        .route("/v1/time", get(time))
        .route("/v1/lan", get(lan_info))
}

/// Only the shed owner's own devices may see or control anything.
async fn owner_only(State(app): Shared, ConnectInfo(conn): ConnectInfo<Conn>, request: HttpRequest, next: Next) -> Response {
    if app.owner_calls(conn.peer.ip()).await { next.run(request).await } else { StatusCode::FORBIDDEN.into_response() }
}

/// `Shedbell-Express: 1`: phones may open sessions with a single packet (see hello.rs).
async fn express_header(State(app): Shared, request: HttpRequest, next: Next) -> Response {
    let mut response = next.run(request).await;
    if app.express.open.load(Relaxed) && response.status().is_success() {
        response.headers_mut().insert("shedbell-express", HeaderValue::from_static("1"));
    }
    response
}

/// Enrolled devices only, by bearer token; repeated failures from one address get 429.
async fn lan_token(State(app): Shared, ConnectInfo(conn): ConnectInfo<Conn>, request: HttpRequest, next: Next) -> Response {
    let peer = conn.peer.ip();
    // `lan=0` also ends connections opened before it.
    if !app.lan.enabled() {
        return lan_off().into_response();
    }
    if app.lan.limited(peer) {
        return too_many().into_response();
    }
    let token = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty());
    let Some(token) = token else {
        app.lan.failed(peer);
        return (StatusCode::UNAUTHORIZED, "missing device token: enroll this phone first").into_response();
    };
    if app.lan.authenticate(token).is_none() {
        app.lan.failed(peer);
        println!("[lan] {peer}: unknown device token");
        return (StatusCode::UNAUTHORIZED, "unknown device token: enroll this phone again").into_response();
    }
    app.contact(Via::Lan);
    next.run(request).await
}

/// `Shedbell-LAN: <sid>;<addresses>` on the phone API's answers, so the phone's cache stays current.
/// Inside the caller checks, and only on success: enrolling checks its pairing code in the handler,
/// and a refused caller must not learn the shed's private addresses.
async fn lan_header(State(app): Shared, request: HttpRequest, next: Next) -> Response {
    let mut response = next.run(request).await;
    if !response.status().is_success() {
        return response;
    }
    if let Some(value) = app.lan.header().and_then(|h| HeaderValue::from_str(&h).ok()) {
        response.headers_mut().insert("shedbell-lan", value);
    }
    response
}

fn lan_off() -> (StatusCode, String) {
    (StatusCode::SERVICE_UNAVAILABLE, "the local network path is off on this shed (lan=0)".into())
}

fn too_many() -> (StatusCode, String) {
    (StatusCode::TOO_MANY_REQUESTS, "too many failed attempts from this address; try again in 10 minutes".into())
}

#[derive(Deserialize)]
struct Enroll {
    device_id: String,
    name: String,
    code: Option<String>,
}

/// Issues a LAN token: over the tailnet `owner_only` already checked the caller; on the LAN the
/// pairing QR's code stands in for that.
async fn enroll(State(app): Shared, ConnectInfo(conn): ConnectInfo<Conn>, Json(body): Json<Enroll>) -> ApiResult<LanEnrollment> {
    let peer = conn.peer.ip();
    if conn.via == Via::Lan && app.lan.limited(peer) {
        return Err(too_many());
    }
    let device_id = body.device_id.trim();
    let name = body.name.trim();
    if device_id.is_empty() || device_id.len() > 128 || name.len() > 128 {
        return Err((StatusCode::UNPROCESSABLE_ENTITY, "send device_id (≤ 128 characters) and name".into()));
    }
    if !app.lan.enabled() {
        return Err(lan_off());
    }
    // Last, so a malformed request can't use up a code: the first phone to enroll with it owns it.
    if conn.via == Via::Lan && !body.code.as_deref().is_some_and(|c| app.lan.redeem_code(c, device_id)) {
        app.lan.failed(peer);
        println!("[lan] {peer}: enrollment with a missing, expired or used pairing code");
        return Err((StatusCode::UNAUTHORIZED, "pairing code missing, expired or used by another phone: show the QR code on the shed again".into()));
    }
    let info = app.lan.info().ok_or_else(lan_unavailable)?;
    let name = if name.is_empty() { "iPhone" } else { name };
    let token = app.lan.enroll(device_id, name).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let how = match conn.via {
        Via::Tailnet => "over the tailnet",
        Via::Lan => "with a pairing code",
    };
    println!("[lan] enrolled {name} {how}");
    app.contact(conn.via);
    Ok(Json(LanEnrollment { info, token }))
}

async fn lan_info(State(app): Shared) -> ApiResult<LanInfo> {
    app.lan.info().map(Json).ok_or_else(lan_unavailable)
}

fn lan_unavailable() -> (StatusCode, String) {
    (StatusCode::SERVICE_UNAVAILABLE, "the shed has no certificate for the local network".into())
}

/// `shedbell lan reset`.
async fn lan_reset(State(app): Shared) -> ApiResult<serde_json::Value> {
    let sid = app.lan.reset().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(serde_json::json!({ "sid": sid })))
}

async fn create(State(app): Shared, Json(input): Json<CreateRequest>) -> Json<Request> {
    let silent = input.silent;
    let request = app.store.create(input, Kind::Agent);
    app.awake.set(true);
    #[cfg(target_os = "macos")]
    crate::capture::prepare_encoder();
    println!("[api] new request {}: {}{}", request.id, request.reason, if silent { " (silent)" } else { "" });
    if !silent {
        tokio::spawn(ring(app.clone(), request.clone()));
    }
    Json(request)
}

/// Rings every phone for this request. A push that was not sent is tried again: a machine that just
/// woke up or changes networks is offline for a few seconds.
async fn ring(app: Arc<App>, request: Request) {
    let (outcome, missed) = app.push.notify(&request).await;
    if let Err(e) = &outcome {
        println!("[push] {}: nobody notified: {e}", request.id);
    }
    app.store.update(&request.id, |r| store::mark_pushed(r, &outcome, now_ms()));
    for phone in missed {
        tokio::spawn(ring_late(app.clone(), request.clone(), phone));
    }
}

/// Until the push is sent, the attempts are used up, or nobody has to be called any more.
async fn ring_late(app: Arc<App>, request: Request, phone: Device) {
    let Some(mut current) = app.store.subscribe(&request.id) else { return };
    let wanted: Wanted = {
        let (app, id) = (app.clone(), request.id.clone());
        Arc::new(move || app.store.may_ring_late(&id, now_ms()))
    };
    for pause in app.push.retry_after {
        if tokio::time::timeout(pause, current.wait_for(store::settled)).await.is_ok() {
            return;
        }
        if !wanted() {
            continue;
        }
        let (outcome, missed) = app.push.again(&request, phone.clone(), &wanted).await;
        if outcome.is_err() && !wanted() {
            continue; // broken off
        }
        app.store.update(&request.id, |r| match &outcome {
            // Another phone rang, or nothing new.
            Err(e) if r.pushed_at.is_some() || r.push_error.as_ref() == Some(e) => store::Change::None,
            _ => store::mark_pushed(r, &outcome, now_ms()),
        });
        if !missed {
            return;
        }
    }
}

#[derive(Deserialize)]
struct WaitQuery {
    timeout_s: Option<u64>,
}

async fn wait(State(app): Shared, Path(id): Path<String>, Query(q): Query<WaitQuery>) -> ApiResult<Request> {
    let mut rx = app.store.subscribe(&id).ok_or(not_found())?;
    app.store.update(&id, |r| store::mark_waited(r, now_ms()));
    let timeout = Duration::from_secs(q.timeout_s.unwrap_or(300)).min(MAX_WAIT);
    let _ = tokio::time::timeout(timeout, rx.wait_for(|r| r.status != Status::Pending)).await;
    let current = rx.borrow().clone();
    Ok(Json(with_screen(current)))
}

/// Says whether the lock screen is in the way right now. An approval has its own screen on the
/// phone and works all the same.
fn with_screen(mut request: Request) -> Request {
    request.screen_locked =
        request.status == Status::Pending && !request.dedicated() && crate::power::screen_locked();
    request
}

async fn cancel(State(app): Shared, Path(id): Path<String>) -> ApiResult<Request> {
    close(&app, &id, Status::Cancelled, Finish::default())
}

async fn status(State(app): Shared) -> Json<crate::status::Status> {
    Json(crate::status::status(&app))
}

async fn pairing(State(app): Shared) -> ApiResult<crate::status::Pairing> {
    crate::status::pairing(&app).map(Json).map_err(|e| (StatusCode::SERVICE_UNAVAILABLE, e))
}

async fn debug_windows() -> Result<Json<Vec<serde_json::Value>>, (StatusCode, String)> {
    tokio::task::spawn_blocking(crate::window::list)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map(Json)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))
}

#[derive(Deserialize)]
struct ListQuery {
    all: Option<u8>,
    since: Option<u64>,
}

/// Agent requests only. Remote sessions are reached through `/v1/remote`, so phones and Mac apps
/// that predate them never show one as an agent waiting.
async fn list(State(app): Shared, Query(q): Query<ListQuery>) -> Json<Vec<Request>> {
    Json(app.store.list(q.all == Some(1)).into_iter().filter(|r| r.kind == Kind::Agent).collect())
}

/// The owner connects without an agent asking: a silent request for the whole screen (or the
/// window in `app` / `title`), which the phone then opens like any other. One remote session per
/// shed, like the stream itself, so an earlier one ends.
async fn remote(State(app): Shared, body: Option<Json<RemoteStart>>) -> Json<Request> {
    let start = body.map(|b| b.0).unwrap_or_default();
    for earlier in app.store.list(false).into_iter().filter(|r| r.kind == Kind::Remote) {
        // Its viewer hears it was replaced, not merely closed: it says so instead of an end.
        app.sessions.stop_for(&earlier.id, crate::session::EndReason::Replaced);
        let note = Some("Replaced by a newer remote session".to_string());
        let _ = close(&app, &earlier.id, Status::Cancelled, Finish { note, answer: None });
    }
    let input = CreateRequest {
        reason: "Remote session".into(),
        login: false,
        app: Some(start.app.filter(|s| !s.is_empty()).unwrap_or_else(|| "Screen".into())),
        title: start.title,
        agent: start.device,
        ask: None,
        expires_in_s: None,
        silent: true,
    };
    let request = app.store.create(input, Kind::Remote);
    app.awake.set(true);
    println!("[api] remote session {} from {}", request.id, request.agent.as_deref().unwrap_or("a phone"));
    Json(request)
}

/// Remote sessions have no agent to close them. One without a connected phone for
/// `REMOTE_IDLE_MS` (app killed, phone gone) is cancelled, so the display may sleep again.
pub async fn sweep_remote(app: Arc<App>) {
    let mut idle_since: HashMap<String, u64> = HashMap::new();
    let mut tick = tokio::time::interval(REMOTE_SWEEP);
    loop {
        tick.tick().await;
        let now = now_ms();
        let remote: Vec<Request> =
            app.store.list(false).into_iter().filter(|r| r.kind == Kind::Remote).collect();
        idle_since.retain(|id, _| remote.iter().any(|r| &r.id == id));
        for request in remote {
            if app.sessions.is_live_for(&request.id) {
                idle_since.remove(&request.id);
                continue;
            }
            let since = *idle_since.entry(request.id.clone()).or_insert(now);
            if now.saturating_sub(since) >= REMOTE_IDLE_MS {
                let note = Some("No phone connected for 2 minutes".to_string());
                let _ = close(&app, &request.id, Status::Cancelled, Finish { note, answer: None });
            }
        }
    }
}

/// Agents finish, crash or solve it another way without withdrawing their request. Left alone those
/// pile up on the phone and keep the display awake, so each ends by itself (`Request::expires_at`).
pub async fn sweep_expired(app: Arc<App>) {
    let mut tick = tokio::time::interval(EXPIRY_SWEEP);
    loop {
        tick.tick().await;
        let expired = app.store.expire_overdue(now_ms(), |id| app.sessions.is_live_for(id));
        for request in &expired {
            println!("[api] {} expired", request.id);
        }
        if !expired.is_empty() {
            app.awake.set(!app.store.list(false).is_empty());
        }
    }
}

/// Requests that close together (an agent done with several) make one push.
const TAKE_BACK_DELAY: Duration = Duration::from_millis(500);

/// Once a request is closed, by whichever device or the agent, its notification leaves every phone.
pub async fn take_back_notifications(app: Arc<App>) {
    let mut changes = app.store.watch_changes();
    loop {
        let closed = app.store.take_back(now_ms());
        if !closed.is_empty() {
            if let Err(e) = app.push.take_back(&closed).await {
                println!("[push] notifications of closed requests may stay: {e}");
            }
        }
        if changes.changed().await.is_err() {
            return;
        }
        tokio::time::sleep(TAKE_BACK_DELAY).await;
    }
}

#[derive(Deserialize)]
struct ChangesQuery {
    after: Option<u64>,
}

/// How long `/v1/changes` holds a request open when nothing changes.
const CHANGES_WAIT: Duration = Duration::from_secs(25);

/// Long poll for inboxes: answers once a request was created or closed since version `after`, or
/// after `CHANGES_WAIT` without one. Without `after` it answers at once. Body: `{"version": n}`.
async fn changes(State(app): Shared, Query(q): Query<ChangesQuery>) -> Json<serde_json::Value> {
    let mut changes = app.store.watch_changes();
    if let Some(after) = q.after {
        let _ = tokio::time::timeout(CHANGES_WAIT, changes.wait_for(|version| *version != after)).await;
    }
    let version = *changes.borrow();
    Json(serde_json::json!({ "version": version }))
}

/// The phone's list: like the local one (agent requests only), plus the long poll. Listing a request
/// doesn't mark it seen: Mac apps poll this around the clock with nobody looking.
async fn phone_list(State(app): Shared, Query(q): Query<ListQuery>) -> impl IntoResponse {
    let revision = app.store.revision_after(q.since).await;
    let Json(mut requests) = list(State(app), Query(q)).await;
    drop_old_closed(&mut requests);
    ([("x-shedbell-revision", revision.to_string())], Json(requests))
}

/// Keeps every pending request and the `PHONE_HISTORY` closed most recently, in the order given.
/// Of those closed at the same moment the first ones stay, as in the apps.
fn drop_old_closed(requests: &mut Vec<Request>) {
    let mut closed: Vec<&Request> = requests.iter().filter(|r| r.status != Status::Pending).collect();
    closed.sort_by_key(|r| std::cmp::Reverse(r.updated_at));
    let old: HashSet<String> = closed.into_iter().skip(PHONE_HISTORY).map(|r| r.id.clone()).collect();
    requests.retain(|r| !old.contains(&r.id));
}

/// The apps fetch a single request only once the human opened it, so this marks it seen.
async fn fetch(State(app): Shared, Path(id): Path<String>) -> ApiResult<Request> {
    app.store.update(&id, |r| store::mark_opened(r, now_ms())).map(with_screen).map(Json).ok_or(not_found())
}

#[derive(Deserialize)]
struct Viewport {
    w: Option<f64>,
    h: Option<f64>,
    /// Pixels of the viewer's display per point of `w` and `h`.
    density: Option<f64>,
    /// The key of an express opening that got no answer.
    instead: Option<String>,
}

async fn session(
    State(app): Shared,
    ConnectInfo(conn): ConnectInfo<Conn>,
    Path(id): Path<String>,
    Query(viewport): Query<Viewport>,
    headers: axum::http::HeaderMap,
    Json(offer): Json<SdpOffer>,
) -> ApiResult<SdpAnswer> {
    // "Shedbell/202610270927 CFNetwork/… Darwin/…"
    let agent = headers.get(axum::http::header::USER_AGENT).and_then(|v| v.to_str().ok());
    if let (Some(width), Some(height)) = (viewport.w, viewport.h) {
        crate::window::prefer_viewport(width, height, viewport.density);
    }
    if let Some(key) = &viewport.instead {
        println!("[express] no answer reached the phone");
        app.express.void(key);
    }
    let request = openable(&app, &id, agent.map(|agent| agent.split(' ').next().unwrap_or(agent)))?;
    let (host, ports) = match conn.via {
        Via::Tailnet => {
            let ip = app.tailscale.ip().ok_or((StatusCode::SERVICE_UNAVAILABLE, "Tailscale is down on the shed".to_string()))?;
            (ip, None)
        }
        // The address the phone reached us on is one it can send video to.
        Via::Lan => (lan_host(&app, conn.local.ip())?, Some(crate::net::lan_udp_ports())),
    };
    let answer = start(&app, &request, Opening::Offer { offer, host, ports }).await?;
    answer.map(Json).ok_or((StatusCode::INTERNAL_SERVER_ERROR, "no answer".into()))
}

/// The request with this id, if a session can be opened for it. `agent` is the app build that is
/// connecting, for support.
pub fn openable(app: &App, id: &str, agent: Option<&str>) -> Result<Request, (StatusCode, String)> {
    if let Some(agent) = agent {
        println!("[session] app: {}", agent.escape_debug());
    }
    let request = app.store.get(id).ok_or(not_found())?;
    if request.dedicated() {
        let what = if request.sudo.is_some() { "sudo approval" } else { "1Password approval" };
        return Err((StatusCode::CONFLICT, format!("This request only supports {what}. Update Shedbell on this iPhone.")));
    }
    if request.status != Status::Pending {
        return Err((StatusCode::CONFLICT, format!("request is {:?}", request.status)));
    }
    if crate::power::screen_locked() {
        refused(&request, "locked");
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            "The shed's screen is locked. Unlock it (Screen Sharing or in person); Shedbell can't type into the lock screen.".into(),
        ));
    }
    Ok(request)
}

/// Opens the session of an `openable` request.
pub async fn start(app: &App, request: &Request, opening: Opening) -> Result<Option<SdpAnswer>, (StatusCode, String)> {
    let answer = app.sessions.start(request, opening).await.map_err(|e| {
        refused(request, e.why);
        (StatusCode::UNPROCESSABLE_ENTITY, e.text)
    })?;
    app.store.update(&request.id, |r| store::mark_session(r, now_ms()));
    Ok(answer)
}

/// Only the kind of reason: the text can name windows.
fn refused(request: &Request, why: &str) {
    println!("[session] {} not opened: {why}", request.id);
}

/// The receive core is IPv4-only: a phone that came in over IPv6 gets the shed's best IPv4 address.
fn lan_host(app: &App, local: IpAddr) -> Result<IpAddr, (StatusCode, String)> {
    match local.to_canonical() {
        IpAddr::V4(v4) => Ok(IpAddr::V4(v4)),
        IpAddr::V6(_) => app
            .lan
            .addresses()
            .first()
            .map(|a| IpAddr::V4(*a))
            .ok_or((StatusCode::SERVICE_UNAVAILABLE, "the shed has no IPv4 address on the local network".into())),
    }
}

async fn resolve(State(app): Shared, Path(id): Path<String>, body: Option<Json<Finish>>) -> ApiResult<Request> {
    close(&app, &id, Status::Resolved, body.map(|b| b.0).unwrap_or_default())
}

async fn decline(State(app): Shared, Path(id): Path<String>, body: Option<Json<Finish>>) -> ApiResult<Request> {
    close(&app, &id, Status::Declined, body.map(|b| b.0).unwrap_or_default())
}

/// Windows the phone can switch the running session to.
async fn windows(State(app): Shared, Path(id): Path<String>) -> ApiResult<Vec<crate::window::WindowInfo>> {
    app.store.get(&id).ok_or(not_found())?;
    tokio::task::spawn_blocking(crate::window::list_real)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map(Json)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))
}

async fn target(
    State(app): Shared,
    Path(id): Path<String>,
    Json(choice): Json<TargetChoice>,
) -> Result<StatusCode, (StatusCode, String)> {
    app.sessions
        .switch(&id, choice)
        .await
        .map(|()| StatusCode::NO_CONTENT)
        .map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e))
}

async fn register(State(app): Shared, Json(device): Json<Device>) -> Result<StatusCode, (StatusCode, String)> {
    if app.push.register(device) {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err((StatusCode::UNPROCESSABLE_ENTITY, "send push_handle or apns_token".into()))
    }
}

/// The shed's clipboard as plain text, for the phone's answer field. Never logged.
async fn clipboard(State(app): Shared, Path(id): Path<String>) -> Result<Response, (StatusCode, String)> {
    let request = app.store.get(&id).ok_or(not_found())?;
    if request.dedicated() || request.status != Status::Pending {
        return Err((StatusCode::NOT_FOUND, "request is not pending".into()));
    }
    let copied = tokio::task::spawn_blocking(crate::clipboard::read)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    match copied {
        crate::clipboard::Copied::Text(text) => {
            println!("[clipboard] {id}: phone took {} chars", text.chars().count());
            let headers = [(axum::http::header::CACHE_CONTROL, "no-store")];
            Ok((headers, Json(serde_json::json!({ "text": text }))).into_response())
        }
        crate::clipboard::Copied::Nothing => Err((StatusCode::NOT_FOUND, "nothing copied".into())),
        crate::clipboard::Copied::TooLong => Err((
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("the copied text is longer than {} KB", crate::clipboard::MAX_BYTES / 1024),
        )),
    }
}

async fn time() -> String {
    format!("{:.3}", crate::protocol::now_ms() as f64)
}

/// Diagnostics from the phone (benchmarks, and how hard it was to reach the shed); one log line per
/// report.
async fn report(State(app): Shared, Path(id): Path<String>, Json(body): Json<serde_json::Value>) -> StatusCode {
    if body["t"] == "reach" {
        // Only the documented values: this ends up in the log and in `/v1/status`.
        let pick = |key: &str, allowed: &[&'static str]| body[key].as_str().and_then(|v| allowed.iter().find(|a| **a == v).copied());
        let via = pick("via", &["tailnet", "lan"]);
        let tailnet = pick("tailnet", &["working", "slow", "stuck", "off"]);
        let waited = body["waited_ms"].as_u64();
        println!(
            "[reach] {id} after {} ms via {} (Tailscale on the phone: {})",
            waited.map_or("?".into(), |ms| ms.to_string()),
            via.unwrap_or("?"),
            tailnet.unwrap_or("?")
        );
        let trouble = serde_json::json!({"request_id": id, "at": now_ms(), "waited_ms": waited, "via": via, "tailnet": tailnet});
        app.phone.lock().unwrap_or_else(std::sync::PoisonError::into_inner).last_trouble = Some(trouble);
    } else {
        println!("[view] {id} {body}");
    }
    StatusCode::NO_CONTENT
}

fn close(app: &App, id: &str, status: Status, finish: Finish) -> ApiResult<Request> {
    let clean = |s: Option<String>| s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let request = app.store.close(id, status, clean(finish.note), clean(finish.answer)).ok_or(not_found())?;
    app.sessions.stop_for(id, crate::session::EndReason::Closed);
    app.awake.set(!app.store.list(false).is_empty());
    println!("[api] {id} → {:?}", request.status);
    Ok(Json(request))
}

fn not_found() -> (StatusCode, String) {
    (StatusCode::NOT_FOUND, "no such request".into())
}

// Dropping the loopback connection also retires the prompt. A phone response alone is
// never a grant: the trusted caller must check the same request with 1Password.
struct PendingApproval(Arc<App>, String);

impl Drop for PendingApproval {
    fn drop(&mut self) {
        if self.0.store.get(&self.1).is_some_and(|r| r.status == Status::Pending) {
            let _ = close(&self.0, &self.1, Status::Cancelled, Finish::default());
        }
    }
}

async fn request_approval(
    State(app): Shared,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    use axum::http::header::{AUTHORIZATION, ORIGIN};
    let Ok(key) = std::env::var("SHEDBELL_BROKER_KEY") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if key.len() < 32 || headers.contains_key(ORIGIN)
        || headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")) != Some(&key)
    {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Ok(input) = serde_json::from_slice::<crate::approval::Approval>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if !input.valid() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let request = app.store.create_approval(input);
    let _guard = PendingApproval(app.clone(), request.id.clone());
    let Some(mut rx) = app.store.subscribe(&request.id) else {
        return StatusCode::GONE.into_response();
    };
    app.awake.set(true);
    tokio::spawn(ring(app, request));
    let outcome = tokio::time::timeout(
        Duration::from_secs(180),
        rx.wait_for(|r| r.status != Status::Pending),
    ).await;
    let status = match outcome {
        Ok(Ok(result)) => result.status,
        _ => Status::Cancelled,
    };
    Json(serde_json::json!({"status":status})).into_response()
}

async fn approval(State(app): Shared, Path(id): Path<String>) -> Response {
    let Some(payload) = app.store.get(&id).and_then(|r| r.approval) else {
        return StatusCode::GONE.into_response();
    };
    app.store.update(&id, |r| store::mark_opened(r, now_ms()));
    ([("cache-control", "no-store")], Json(payload.as_ref())).into_response()
}

#[derive(Deserialize)]
struct Decision {
    #[serde(rename = "accessRequestId")]
    access_request_id: String,
}

async fn approve(State(app): Shared, Path(id): Path<String>, Json(body): Json<Decision>) -> StatusCode {
    if app.store.approve(&id, &body.access_request_id).is_none() {
        return StatusCode::GONE;
    }
    app.awake.set(!app.store.list(false).is_empty());
    StatusCode::NO_CONTENT
}

/// Sudo with Face ID (docs/protocol.md): the plugin's connection, held until the iPhone answers.
#[derive(Deserialize)]
struct SudoInput {
    statement: String,
    #[serde(default)]
    credentials: Vec<String>,
}

async fn sudo_command(State(app): Shared, headers: axum::http::HeaderMap, Json(input): Json<SudoInput>) -> Response {
    // Only the plugin calls this; a page in a browser must not ring the phone.
    if headers.contains_key(axum::http::header::ORIGIN) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let Some(ask) = crate::sudo::Ask::command(input.statement, input.credentials) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let request = app.store.create_sudo(ask);
    let Some(ask) = &request.sudo else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
    println!("[sudo] {}: pending", request.id);
    let _guard = PendingApproval(app.clone(), request.id.clone());
    let Some(mut rx) = app.store.subscribe(&request.id) else {
        return StatusCode::GONE.into_response();
    };
    app.awake.set(true);
    tokio::spawn(ring(app.clone(), request.clone()));
    let outcome = tokio::time::timeout(Duration::from_secs(290), rx.wait_for(|r| r.status != Status::Pending)).await;
    let status = match outcome {
        Ok(Ok(result)) => result.status,
        _ => return (StatusCode::REQUEST_TIMEOUT, Json(serde_json::json!({ "status": "unanswered" }))).into_response(),
    };
    println!("[sudo] {} → {status:?}", request.id);
    match (status, ask.signed()) {
        (Status::Resolved, Some(signed)) => Json(signed).into_response(),
        _ => (StatusCode::FORBIDDEN, Json(serde_json::json!({ "status": status }))).into_response(),
    }
}

/// `shedbell sudo setup`: asks the iPhone to save a key for sudo on this machine.
async fn sudo_setup(State(app): Shared, headers: axum::http::HeaderMap) -> ApiResult<Request> {
    if headers.contains_key(axum::http::header::ORIGIN) {
        return Err((StatusCode::FORBIDDEN, "not from a browser".into()));
    }
    let (Some(user), Some(host)) = (crate::sudo::user(), shedbell_sudo::hostname()) else {
        return Err((StatusCode::INTERNAL_SERVER_ERROR, "can't read the user or host name".into()));
    };
    let request = app.store.create_sudo(crate::sudo::Ask::setup(user, host));
    println!("[sudo] {}: setup", request.id);
    app.awake.set(true);
    tokio::spawn(ring(app.clone(), request.clone()));
    Ok(Json(request))
}

async fn sudo_payload(State(app): Shared, Path(id): Path<String>) -> Response {
    let Some(ask) = app.store.get(&id).and_then(|r| r.sudo) else {
        return StatusCode::GONE.into_response();
    };
    app.store.update(&id, |r| store::mark_opened(r, now_ms()));
    ([("cache-control", "no-store")], Json(ask.payload())).into_response()
}

async fn sudo_answer(
    State(app): Shared,
    Path(id): Path<String>,
    Json(answer): Json<crate::protocol::PasskeyAnswer>,
) -> Result<StatusCode, (StatusCode, String)> {
    let gone = || (StatusCode::GONE, "request is closed".to_string());
    let ask = app.store.get(&id).and_then(|r| r.sudo).ok_or_else(gone)?;
    if answer.signature.is_none() {
        let _ = close(&app, &id, Status::Declined, Finish::default())?;
        return Ok(StatusCode::NO_CONTENT);
    }
    let line = ask.take(&answer).map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e.to_string()))?;
    app.store.answer_sudo(&id, line).ok_or_else(gone)?;
    app.awake.set(!app.store.list(false).is_empty());
    println!("[sudo] {id}: answered");
    Ok(StatusCode::NO_CONTENT)
}

/// The local network API end to end: a real TLS listener on loopback, a client that pins the
/// certificate like the phone does.
#[cfg(test)]
mod lan_tests {
    use super::*;
    use crate::protocol::CreateRequest;
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
    use rustls::{DigitallySignedStruct, SignatureScheme};

    /// Accepts exactly the certificate with this fingerprint, as the app does.
    #[derive(Debug)]
    struct Pinned {
        fingerprint: String,
        provider: Arc<rustls::crypto::CryptoProvider>,
    }

    impl ServerCertVerifier for Pinned {
        fn verify_server_cert(
            &self,
            end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &ServerName<'_>,
            _ocsp: &[u8],
            _now: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            if crate::lan::fingerprints(end_entity.as_ref()).1 == self.fingerprint {
                Ok(ServerCertVerified::assertion())
            } else {
                Err(rustls::Error::General("certificate fingerprint mismatch".into()))
            }
        }

        fn verify_tls12_signature(
            &self,
            _message: &[u8],
            _cert: &CertificateDer<'_>,
            _dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            Err(rustls::Error::General("TLS 1.2 is not offered".into()))
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
        }

        fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
            self.provider.signature_verification_algorithms.supported_schemes()
        }
    }

    fn pinned_client(fingerprint: &str) -> reqwest::Client {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut config = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned { fingerprint: fingerprint.to_string(), provider }))
            .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        reqwest::Client::builder().tls_backend_preconfigured(config).build().unwrap()
    }

    fn test_app(store: Store, lan: Arc<Lan>, home: &std::path::Path) -> Arc<App> {
        Arc::new(App {
            store,
            sessions: Sessions::new(crate::window::WindowWatcher::idle()),
            push: Push::load_from(home),
            awake: crate::power::StayAwake::default(),
            tailscale: Tailscale::new(),
            lan,
            phone: Mutex::default(),
            express: Default::default(),
        })
    }

    /// The Mac app polls every machine's list around the clock.
    #[tokio::test]
    async fn an_open_inbox_neither_sees_requests_nor_fills_the_journal() {
        let home = std::env::temp_dir().join(format!("shedbell-inbox-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&home).unwrap();
        let journal = home.join("requests.jsonl");
        let lines = || std::fs::read_to_string(&journal).unwrap().lines().count();
        let app = test_app(Store::with_history(journal.clone()), Arc::new(Lan::load(home.join("lan"), 0)), &home);
        let input = serde_json::from_value::<CreateRequest>(serde_json::json!({"reason": "GitHub sign-in"})).unwrap();
        let id = app.store.create(input, Kind::Agent).id;
        assert_eq!(lines(), 1, "its creation");

        // Ten fetches, a minute apart: `seen_at`, if set, is moved back instead of waiting.
        for _ in 0..10 {
            let _ = phone_list(State(app.clone()), Query(ListQuery { all: Some(1), since: None })).await;
            app.store.update(&id, |r| {
                r.seen_at = r.seen_at.map(|t| t - 60_000);
                store::Change::Quiet
            });
        }
        assert_eq!((lines(), app.store.get(&id).unwrap().seen_at), (1, None));

        let Json(opened) = fetch(State(app.clone()), Path(id)).await.unwrap();
        assert!(opened.seen_at.is_some());
        assert_eq!(lines(), 2, "opening it is journaled");
        let _ = std::fs::remove_dir_all(home);
    }

    #[tokio::test]
    async fn the_inbox_gets_every_pending_request_and_the_closed_ones_it_shows() {
        let home = std::env::temp_dir().join(format!("shedbell-inbox-size-{}-{}", std::process::id(), now_ms()));
        let app = test_app(Store::default(), Arc::new(Lan::load(home.join("lan"), 0)), &home);
        let start = now_ms() - 10_000_000;
        // `closed_at`: minutes after `start`, pending if none.
        let add = |kind: Kind, created: u64, closed_at: Option<u64>| {
            let input = serde_json::from_value::<CreateRequest>(serde_json::json!({
                "reason": "Sign in to the example.com dashboard so the deploy can go on",
                "app": "Google Chrome", "title": "Sign in to Example", "agent": "Claude Code in example-project",
            }));
            let id = app.store.create(input.unwrap(), kind).id;
            app.store.update(&id, |r| {
                r.created_at = start + created;
                r.updated_at = start + closed_at.map_or(created, |m| m * 60_000);
                r.pushed_at = Some(r.created_at);
                if closed_at.is_some() {
                    r.status = Status::Resolved;
                    r.note = Some("Signed in, the dashboard is open".into());
                }
                store::Change::Quiet
            });
            id
        };
        // Older than every closed one, as a request nobody got to is.
        let forgotten = add(Kind::Agent, 0, None);
        // 100 closed in another order than created, up to three at the same moment, as when they
        // expire. Of the three that compete for the 20th place, number 94 was created last.
        let closed_at = |n: u64| n * 37 % 100 / 3;
        let closed: Vec<String> = (0..100).map(|n| add(Kind::Agent, 1 + n, Some(closed_at(n)))).collect();
        let waiting = [add(Kind::Agent, 200, None), add(Kind::Agent, 201, None)];
        // Remote sessions aren't listed, so they don't take a place either.
        for n in 0..5 {
            add(Kind::Remote, 300 + n, Some(100 + n));
        }

        let query = |all| Query(ListQuery { all, since: None });
        let fetched = phone_list(State(app.clone()), query(Some(1))).await.into_response();
        let body = axum::body::to_bytes(fetched.into_body(), usize::MAX).await.unwrap();
        let ids = |list: &[Request]| list.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
        let recent = (0..100).rev().filter(|n| closed_at(*n) > 26 || *n == 94).map(|n| closed[n as usize].clone());
        let expected: Vec<String> =
            [waiting[1].clone(), waiting[0].clone()].into_iter().chain(recent).chain([forgotten.clone()]).collect();
        assert_eq!(expected.len(), 23);

        // The agents' CLI still gets everything, and so does whoever asks for one by id.
        let Json(complete) = list(State(app.clone()), query(Some(1))).await;
        assert_eq!(complete.len(), 103);
        assert!(closed.iter().all(|id| app.store.get(id).is_some()));
        let before = serde_json::to_vec(&complete).unwrap().len();

        assert_eq!(ids(&serde_json::from_slice::<Vec<Request>>(&body).unwrap()), expected, "newest first");
        assert!(body.len() * 4 < before, "{} of {before} bytes", body.len());

        let pending = phone_list(State(app.clone()), query(None)).await.into_response();
        let pending = axum::body::to_bytes(pending.into_body(), usize::MAX).await.unwrap();
        let pending: Vec<Request> = serde_json::from_slice(&pending).unwrap();
        assert_eq!(ids(&pending), [waiting[1].clone(), waiting[0].clone(), forgotten]);
        let _ = std::fs::remove_dir_all(home);
    }

    #[tokio::test]
    async fn enroll_with_a_pairing_code_then_use_the_token() {
        let home = std::env::temp_dir().join(format!("shedbell-lan-api-{}-{}", std::process::id(), now_ms()));
        let lan = Arc::new(Lan::load(home.join("lan"), 0));
        lan.set_listening(true, None);
        let app = test_app(Store::default(), lan.clone(), &home);
        let pending = app
            .store
            .create(serde_json::from_value::<CreateRequest>(serde_json::json!({"reason": "GitHub sign-in"})).unwrap(), Kind::Agent);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("https://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let mut tasks = tokio::task::JoinSet::new();
        let incoming = crate::lan::accept(lan.clone(), vec![listener], &mut tasks);
        let service = super::lan(app.clone()).into_make_service_with_connect_info::<Conn>();
        tasks.spawn(async move {
            let _ = axum::serve(incoming, service).await;
        });

        let identity = lan.identity().unwrap();
        let client = pinned_client(&identity.fingerprint);

        let refused = client.get(format!("{base}/v1/requests")).send().await.unwrap();
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
        assert!(refused.headers().get("shedbell-lan").is_none(), "refused callers don't learn the addresses");
        assert!(refused.text().await.unwrap().contains("enroll"));
        let wrong = client.get(format!("{base}/v1/requests")).bearer_auth("not-a-token").send().await.unwrap();
        assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);

        let enroll = |code: &str| {
            client
                .post(format!("{base}/v1/lan/enroll"))
                .json(&serde_json::json!({"device_id": "6F1C-test", "name": "Test iPhone", "code": code}))
                .send()
        };
        let guessed = enroll("guessed").await.unwrap();
        assert_eq!(guessed.status(), StatusCode::UNAUTHORIZED);
        assert!(guessed.headers().get("shedbell-lan").is_none());
        let code = lan.pairing_code().unwrap();
        let enrolled = enroll(&code).await.unwrap();
        assert_eq!(enrolled.status(), StatusCode::OK);
        let header = enrolled.headers().get("shedbell-lan").and_then(|v| v.to_str().ok()).unwrap_or_default().to_string();
        assert!(header.starts_with(&format!("{};", identity.sid)), "Shedbell-LAN: {header}");
        let enrollment: serde_json::Value = enrolled.json().await.unwrap();
        assert_eq!(enrollment["sid"], identity.sid.as_str());
        assert_eq!(enrollment["fingerprint"], identity.fingerprint.as_str());
        assert_eq!(enrollment["enabled"], true);
        let token = enrollment["token"].as_str().unwrap().to_string();

        // LAN enrollment grants session access, but cannot authorize a 1Password request.
        let approval = format!("{base}/v1/requests/{}/1password", pending.id);
        for request in [client.get(&approval), client.post(&approval)] {
            let response = request.bearer_auth(&token).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
        let listed = client.get(format!("{base}/v1/requests")).bearer_auth(&token).send().await.unwrap();
        assert_eq!(listed.status(), StatusCode::OK);
        assert!(listed.headers().get("shedbell-lan").is_some(), "enrolled phones get the addresses");
        let revision = listed.headers()["x-shedbell-revision"].to_str().unwrap().parse::<u64>().unwrap();
        let changes: serde_json::Value =
            client.get(format!("{base}/v1/changes")).bearer_auth(&token).send().await.unwrap().json().await.unwrap();
        assert_eq!(changes["version"], revision);
        let requests: Vec<Request> = listed.json().await.unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].id, pending.id);
        assert_eq!(requests[0].seen_at, None, "an inbox polling the list is nobody looking at it");
        let opened = client.get(format!("{base}/v1/requests/{}", pending.id)).bearer_auth(&token).send().await.unwrap();
        assert!(opened.json::<Request>().await.unwrap().seen_at.is_some(), "opening the request marks it seen");
        let info: serde_json::Value =
            client.get(format!("{base}/v1/lan")).bearer_auth(&token).send().await.unwrap().json().await.unwrap();
        assert_eq!(info["sid"], identity.sid.as_str());

        let contact = app.phone_contact();
        assert_eq!(contact.via, Some(Via::Lan));
        assert!(lan.status().last_contact_at.is_some());
        assert_eq!(lan.status().devices, 1);

        tasks.abort_all();
        let _ = std::fs::remove_dir_all(home);
    }
}

/// Ringing against fake relays, with pauses of milliseconds.
#[cfg(test)]
mod ring_tests {
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

    use tokio::sync::{Semaphore, mpsc};

    use super::*;

    /// Only a hang takes this long, also on a slow machine.
    const HANGS: Duration = Duration::from_secs(60);

    /// The pushes that arrived, as "request phone".
    type Seen = Arc<Mutex<Vec<String>>>;

    fn app(name: &str, relay: &str, phones: &[&str], pauses_ms: [u64; 5]) -> Arc<App> {
        let home = std::env::temp_dir().join(format!("shedbell-ring-{name}-{}-{}", std::process::id(), now_ms()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("push.json"), serde_json::json!({ "relay": relay }).to_string()).unwrap();
        let mut push = Push::load_from(&home);
        push.retry_after = pauses_ms.map(Duration::from_millis);
        push.trust_any_certificate();
        for name in phones {
            push.register(phone(name));
        }
        Arc::new(App {
            store: Store::default(),
            sessions: Sessions::new(crate::window::WindowWatcher::idle()),
            push,
            awake: crate::power::StayAwake::default(),
            tailscale: Tailscale::new(),
            lan: Arc::new(Lan::load(home.join("lan"), 0)),
            phone: Mutex::default(),
            express: Default::default(),
        })
    }

    fn phone(name: &str) -> Device {
        serde_json::from_value(serde_json::json!({"push_handle": name, "environment": "production", "name": name})).unwrap()
    }

    fn request(app: &App) -> Request {
        app.store.create(serde_json::from_value(serde_json::json!({"reason": "Sign in"})).unwrap(), Kind::Agent)
    }

    async fn until(app: &App, id: &str, is: impl FnMut(&Request) -> bool) -> Request {
        let mut current = app.store.subscribe(id).unwrap();
        let reached = tokio::time::timeout(HANGS, current.wait_for(is)).await;
        reached.expect("in time").unwrap().clone()
    }

    /// All pushes, sorted, once there were `n` and then nothing more for longer than the tests' pauses.
    async fn pushes(seen: &Seen, n: usize) -> Vec<String> {
        let arrived = async {
            while seen.lock().unwrap().len() < n {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(HANGS, arrived).await.expect("in time");
        tokio::time::sleep(Duration::from_millis(300)).await;
        let mut all = seen.lock().unwrap().clone();
        all.sort();
        all
    }

    /// The lock screen as it is at that moment, for the phone and the agent, and nothing of it kept.
    #[tokio::test]
    async fn a_locked_screen_shows_in_answers_only() {
        use crate::power::LOCKED;
        let app = app("locked", "", &[], [1; 5]);
        let id = request(&app).id;
        let fetched = async |id: &str| fetch(State(app.clone()), Path(id.to_string())).await.unwrap().0.screen_locked;
        let waited = async |id: &str| {
            let query = Query(WaitQuery { timeout_s: Some(0) });
            wait(State(app.clone()), Path(id.to_string()), query).await.unwrap().0.screen_locked
        };

        LOCKED.set(Some(true));
        assert!(fetched(&id).await && waited(&id).await);
        assert!(!app.store.get(&id).unwrap().screen_locked, "never stored");
        // Approvals are answered on the phone itself.
        let onepassword = serde_json::json!({
            "site": "example.com", "reason": "Sign in", "accessRequestId": "request-1", "entryId": "entry-1",
            "accessRequestReference": "opaque",
        });
        let onepassword = app.store.create_approval(serde_json::from_value(onepassword).unwrap());
        let sudo = app.store.create_sudo(crate::sudo::Ask::setup("alex".into(), "shed".into()));
        for approval in [onepassword.id, sudo.id] {
            assert!(!fetched(&approval).await && !waited(&approval).await);
        }

        LOCKED.set(Some(false));
        assert!(!fetched(&id).await && !waited(&id).await);

        LOCKED.set(Some(true));
        let _ = close(&app, &id, Status::Resolved, Finish::default());
        assert!(!fetched(&id).await && !waited(&id).await, "nobody has to open it any more");
    }

    #[tokio::test]
    async fn a_relay_that_comes_back_still_rings_each_phone_once() {
        let relay = Relay::new("http/1.1").await;
        relay.network.down.store(true, Relaxed);
        let app = app("back", &relay.url, &["a", "b"], [50, 50, 100, 200, 3000]);
        let request = request(&app);
        tokio::spawn(ring(app.clone(), request.clone()));

        let failed = until(&app, &request.id, |r| r.push_error.is_some()).await;
        assert_eq!(failed.pushed_at, None, "agents hear at once that nobody was notified");
        relay.network.down.store(false, Relaxed);
        let rang = until(&app, &request.id, |r| r.pushed_at.is_some()).await;
        assert_eq!(rang.push_error, None);
        assert_eq!(pushes(&relay.seen, 2).await, [format!("{} a", request.id), format!("{} b", request.id)]);
    }

    #[tokio::test]
    async fn an_outage_leaves_the_phones_budget_to_new_requests() {
        let relay = Relay::new("http/1.1").await;
        relay.network.down.store(true, Relaxed);
        let app = app("budget", &relay.url, &["a"], [100, 100, 200, 400, 3000]);
        let missed: Vec<Request> = (0..25).map(|_| request(&app)).collect();
        for request in &missed {
            ring(app.clone(), request.clone()).await;
        }
        relay.network.down.store(false, Relaxed);
        let late: Vec<String> = missed[22..].iter().map(|r| format!("{} a", r.id)).collect();
        assert_eq!(pushes(&relay.seen, 3).await, late, "the newest three, once each");
    }

    #[tokio::test]
    async fn a_relay_that_never_comes_back_is_left_alone_in_the_end() {
        let mut relay = Relay::new("http/1.1").await;
        relay.network.down.store(true, Relaxed);
        let app = app("never", &relay.url, &["a"], [10; 5]);
        let request = request(&app);
        ring(app.clone(), request.clone()).await;
        for attempt in 1..=6 {
            let made = tokio::time::timeout(HANGS, relay.attempts.recv()).await;
            assert!(made.is_ok(), "attempt {attempt}");
        }
        assert!(tokio::time::timeout(Duration::from_millis(300), relay.attempts.recv()).await.is_err(), "no seventh");
        let failed = app.store.get(&request.id).unwrap();
        assert_eq!((failed.pushed_at, failed.push_error.is_some()), (None, true));
    }

    /// A TLS relay, and what the test does to the network before it.
    struct Relay {
        url: String,
        seen: Seen,
        /// One for each connection that was tried.
        attempts: mpsc::UnboundedReceiver<()>,
        network: Arc<Network>,
    }

    struct Network {
        /// Hangs up before the handshake.
        down: AtomicBool,
        /// Each handshake waits for one, as on a network that is just coming back.
        handshakes: Semaphore,
    }

    impl Relay {
        async fn new(protocol: &str) -> Self {
            let key = rcgen::KeyPair::generate().unwrap();
            let cert = rcgen::CertificateParams::new(vec!["localhost".into()]).unwrap().self_signed(&key).unwrap();
            let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
            let key = rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der());
            let mut config = rustls::ServerConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![cert.der().clone()], key.into())
                .unwrap();
            config.alpn_protocols = vec![protocol.into()];
            let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("https://{}", tcp.local_addr().unwrap());
            let (tried, attempts) = mpsc::unbounded_channel();
            let network = Arc::new(Network { down: AtomicBool::new(false), handshakes: Semaphore::new(Semaphore::MAX_PERMITS) });
            let listener = Listener { tcp, tls: Arc::new(config).into(), tried, network: network.clone() };
            let seen = Seen::default();
            let log = seen.clone();
            let answer = move |Json(body): Json<serde_json::Value>| {
                log.lock().unwrap().push(format!("{} {}", body["request_id"].as_str().unwrap(), body["push_handle"].as_str().unwrap()));
                async { StatusCode::NO_CONTENT }
            };
            tokio::spawn(async move { axum::serve(listener, Router::new().route("/v1/push", post(answer))).await.unwrap() });
            Self { url, seen, attempts, network }
        }
    }

    struct Listener {
        tcp: tokio::net::TcpListener,
        tls: tokio_rustls::TlsAcceptor,
        tried: mpsc::UnboundedSender<()>,
        network: Arc<Network>,
    }

    impl axum::serve::Listener for Listener {
        type Io = tokio_rustls::server::TlsStream<tokio::net::TcpStream>;
        type Addr = SocketAddr;

        async fn accept(&mut self) -> (Self::Io, Self::Addr) {
            loop {
                let (tcp, peer) = self.tcp.accept().await.unwrap();
                let _ = self.tried.send(());
                if self.network.down.load(Relaxed) {
                    continue;
                }
                self.network.handshakes.acquire().await.unwrap().forget();
                return (self.tls.accept(tcp).await.expect("the connection itself comes about"), peer);
            }
        }

        fn local_addr(&self) -> std::io::Result<Self::Addr> {
            self.tcp.local_addr()
        }
    }

    /// The request is settled while the late ring is connecting: later than any check beforehand.
    #[tokio::test]
    async fn a_late_ring_stops_at_the_last_moment() {
        for protocol in ["http/1.1", "h2"] {
            stops_at_the_last_moment(protocol).await;
        }
    }

    async fn stops_at_the_last_moment(protocol: &str) {
        type Settling = std::pin::Pin<Box<dyn Future<Output = ()> + Send>>;
        type Way = (&'static str, fn(&Arc<App>, &str) -> Settling);
        let mut relay = Relay::new(protocol).await;
        relay.network.handshakes.forget_permits(Semaphore::MAX_PERMITS);
        let ways: [Way; 13] = [
            ("nothing happened", |_, _| Box::pin(async {})),
            ("done on another device", |app, id| {
                let (app, id) = (app.clone(), id.to_string());
                Box::pin(async move { drop(resolve(State(app), Path(id), None).await.unwrap()) })
            }),
            ("declined on another device", |app, id| {
                let (app, id) = (app.clone(), id.to_string());
                Box::pin(async move { drop(decline(State(app), Path(id), None).await.unwrap()) })
            }),
            ("withdrawn by the agent", |app, id| {
                let (app, id) = (app.clone(), id.to_string());
                Box::pin(async move { drop(cancel(State(app), Path(id)).await.unwrap()) })
            }),
            ("opened in an app", |app, id| {
                let (app, id) = (app.clone(), id.to_string());
                Box::pin(async move { drop(fetch(State(app), Path(id)).await.unwrap()) })
            }),
            ("live on a phone", |app, id| {
                app.store.update(id, |r| store::mark_session(r, now_ms()));
                Box::pin(async {})
            }),
            ("ran out", |app, id| {
                let due = app.store.get(id).unwrap().expires_at();
                assert_eq!(app.store.expire_overdue(due, |_| false).len(), 1);
                Box::pin(async {})
            }),
            ("ran out during sleep, not swept yet", |app, id| {
                app.store.update(id, |r| {
                    r.expires_in_s = Some(0);
                    store::Change::Quiet
                });
                Box::pin(async {})
            }),
            ("three newer ones wait", |app, _| {
                (0..3).for_each(|_| drop(request(app)));
                Box::pin(async {})
            }),
            ("1Password prompt opened", |app, id| {
                let (app, id) = (app.clone(), id.to_string());
                Box::pin(async move { assert_eq!(approval(State(app), Path(id)).await.status(), StatusCode::OK) })
            }),
            ("1Password approved", |app, id| {
                let (app, id) = (app.clone(), id.to_string());
                let body = Json(Decision { access_request_id: "request-1".into() });
                Box::pin(async move { assert_eq!(approve(State(app), Path(id), body).await, StatusCode::NO_CONTENT) })
            }),
            ("1Password caller gone", |app, id| {
                drop(PendingApproval(app.clone(), id.to_string()));
                Box::pin(async {})
            }),
            ("sudo screen opened", |app, id| {
                let (app, id) = (app.clone(), id.to_string());
                Box::pin(async move { assert_eq!(sudo_payload(State(app), Path(id)).await.status(), StatusCode::OK) })
            }),
        ];
        for (way, settle) in ways {
            let app = app("last", &relay.url, &[], [1; 5]);
            let request = if way.starts_with("1Password") {
                app.store.create_approval(serde_json::from_value(serde_json::json!({
                    "site": "example.com", "reason": "Sign in", "accessRequestId": "request-1",
                    "entryId": "entry-1", "accessRequestReference": "opaque",
                })).unwrap())
            } else if way.starts_with("sudo") {
                app.store.create_sudo(crate::sudo::Ask::setup("alex".into(), "shed".into()))
            } else {
                request(&app)
            };
            let ringing = tokio::spawn(ring_late(app.clone(), request.clone(), phone("a")));
            tokio::time::timeout(HANGS, relay.attempts.recv()).await.expect(way);
            settle(&app, &request.id).await;
            relay.network.handshakes.add_permits(1);
            tokio::time::timeout(HANGS, ringing).await.expect(way).unwrap();
            let expected = if way == "nothing happened" { vec![format!("{} a", request.id)] } else { vec![] };
            assert_eq!(std::mem::take(&mut *relay.seen.lock().unwrap()), expected, "{way}");
            assert!(relay.attempts.try_recv().is_err(), "{way}: and no further attempt");
            let left = app.store.get(&request.id).unwrap();
            assert_eq!((left.pushed_at.is_some(), left.push_error), (way == "nothing happened", None), "{way}");
        }
    }
}
