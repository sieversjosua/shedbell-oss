//! HTTP APIs: local (agents, via MCP) and tailnet (the phone). See docs/protocol.md.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{ConnectInfo, Path, Query, Request as HttpRequest, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use str0m::change::{SdpAnswer, SdpOffer};

use crate::protocol::{CreateRequest, Device, Finish, Request, Status, TargetChoice};
use crate::push::Push;
use crate::session::Sessions;
use crate::store::Store;
use crate::tailscale::Tailscale;

const MAX_WAIT: Duration = Duration::from_secs(600);

pub struct App {
    pub store: Store,
    pub sessions: Sessions,
    pub push: Push,
    pub awake: crate::power::StayAwake,
    pub tailscale: Tailscale,
}

type Shared = State<Arc<App>>;
type ApiResult<T> = Result<Json<T>, (StatusCode, String)>;

pub fn local(app: Arc<App>) -> Router {
    Router::new()
        .route("/v1/requests", post(create).get(list))
        .route("/v1/1password", post(request_approval))
        .route("/v1/requests/{id}/wait", get(wait))
        .route("/v1/requests/{id}/cancel", post(cancel))
        .route("/v1/status", get(status))
        .route("/v1/pairing", get(pairing))
        .route("/v1/debug/windows", get(debug_windows))
        .with_state(app)
}

pub fn tailnet(app: Arc<App>) -> Router {
    Router::new()
        .route("/v1/requests", get(list))
        .route("/v1/requests/{id}", get(fetch))
        .route("/v1/requests/{id}/1password", get(approval).post(approve))
        .route("/v1/requests/{id}/session", post(session))
        .route("/v1/requests/{id}/resolve", post(resolve))
        .route("/v1/requests/{id}/decline", post(decline))
        .route("/v1/requests/{id}/windows", get(windows))
        .route("/v1/requests/{id}/clipboard", get(clipboard))
        .route("/v1/requests/{id}/target", post(target))
        .route("/v1/requests/{id}/report", post(report))
        .route("/v1/devices", post(register))
        .route("/v1/time", get(time))
        .layer(middleware::from_fn_with_state(app.clone(), owner_only))
        .with_state(app)
}

/// Only the shed owner's own devices may see or control anything.
async fn owner_only(
    State(app): Shared,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: HttpRequest,
    next: Next,
) -> Response {
    match (app.tailscale.whois(peer.ip()).await, app.tailscale.owner()) {
        (Some(login), Some(owner)) if login == owner => next.run(request).await,
        other => {
            println!("[api] refused {} ({other:?})", peer.ip());
            StatusCode::FORBIDDEN.into_response()
        }
    }
}

async fn create(State(app): Shared, Json(input): Json<CreateRequest>) -> Json<Request> {
    let silent = input.silent;
    let request = app.store.create(input);
    app.awake.set(true);
    println!("[api] new request {}: {}{}", request.id, request.reason, if silent { " (silent)" } else { "" });
    if !silent {
        let notify = (app.clone(), request.clone());
        tokio::spawn(async move { notify.0.push.notify(&notify.1).await });
    }
    Json(request)
}

#[derive(Deserialize)]
struct WaitQuery {
    timeout_s: Option<u64>,
}

async fn wait(State(app): Shared, Path(id): Path<String>, Query(q): Query<WaitQuery>) -> ApiResult<Request> {
    let mut rx = app.store.subscribe(&id).ok_or(not_found())?;
    let timeout = Duration::from_secs(q.timeout_s.unwrap_or(300)).min(MAX_WAIT);
    let _ = tokio::time::timeout(timeout, rx.wait_for(|r| r.status != Status::Pending)).await;
    let current = rx.borrow().clone();
    Ok(Json(current))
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

async fn list(State(app): Shared, Query(q): Query<ListQuery>) -> impl IntoResponse {
    let revision = app.store.revision_after(q.since).await;
    ([("x-shedbell-revision", revision.to_string())], Json(app.store.list(q.all == Some(1))))
}

async fn fetch(State(app): Shared, Path(id): Path<String>) -> ApiResult<Request> {
    app.store.get(&id).map(Json).ok_or(not_found())
}

async fn session(
    State(app): Shared,
    Path(id): Path<String>,
    headers: axum::http::HeaderMap,
    Json(offer): Json<SdpOffer>,
) -> ApiResult<SdpAnswer> {
    // "Shedbell/202610270927 CFNetwork/… Darwin/…": which app build is connecting, for support.
    if let Some(agent) = headers.get(axum::http::header::USER_AGENT).and_then(|v| v.to_str().ok()) {
        println!("[session] app: {}", agent.split(' ').next().unwrap_or(agent));
    }
    let request = app.store.get(&id).ok_or(not_found())?;
    if request.approval.is_some() {
        return Err((StatusCode::CONFLICT, "This request only supports 1Password approval.".into()));
    }
    if request.status != Status::Pending {
        return Err((StatusCode::CONFLICT, format!("request is {:?}", request.status)));
    }
    if crate::power::screen_locked() {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            "The shed's screen is locked. Unlock it (Screen Sharing or in person); Shedbell can't type into the lock screen.".into(),
        ));
    }
    let host: IpAddr = app
        .tailscale
        .ip()
        .ok_or((StatusCode::SERVICE_UNAVAILABLE, "Tailscale is down on the shed".to_string()))?;
    app.sessions
        .start(&request, offer, host)
        .await
        .map(Json)
        .map_err(|e| (StatusCode::UNPROCESSABLE_ENTITY, e))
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
    if request.approval.is_some() || request.status != Status::Pending {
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

/// Diagnostics from the phone (benchmarks); one log line per report.
async fn report(Path(id): Path<String>, Json(body): Json<serde_json::Value>) -> StatusCode {
    println!("[view] {id} {body}");
    StatusCode::NO_CONTENT
}

fn close(app: &App, id: &str, status: Status, finish: Finish) -> ApiResult<Request> {
    let clean = |s: Option<String>| s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let request = app.store.close(id, status, clean(finish.note), clean(finish.answer)).ok_or(not_found())?;
    app.sessions.stop_for(id);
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
    tokio::spawn(async move { app.push.notify(&request).await });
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
