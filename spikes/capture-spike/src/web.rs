use std::net::IpAddr;
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Html;
use axum::routing::{get, post};
use axum::{Json, Router};
use str0m::change::{SdpAnswer, SdpOffer};
use str0m::bwe::Bitrate;
use str0m::{Candidate, RtcConfig};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::mpsc::UnboundedSender;

use crate::rtc::NewPeer;

#[derive(Clone)]
struct AppState {
    peers: UnboundedSender<NewPeer>,
    host: IpAddr,
    initial_bitrate: i32,
}

pub async fn serve(
    listener: TcpListener,
    peers: UnboundedSender<NewPeer>,
    host: IpAddr,
    initial_bitrate: i32,
) {
    let app = Router::new()
        .route("/", get(|| async { Html(include_str!("../web/viewer.html")) }))
        .route("/source", get(|| async { Html(include_str!("../web/source.html")) }))
        .route("/offer", post(offer))
        .route("/report", post(report))
        .route("/time", get(time))
        .with_state(AppState { peers, host, initial_bitrate });
    axum::serve(listener, app).await.expect("http server");
}

async fn offer(
    State(state): State<AppState>,
    Json(offer): Json<SdpOffer>,
) -> Result<Json<SdpAnswer>, (StatusCode, String)> {
    let fail = |e: String| (StatusCode::BAD_REQUEST, e);
    let mut rtc = RtcConfig::new()
        .clear_codecs()
        .enable_h264(true)
        // Transport-wide congestion control drives the encoder bitrate (see rtc.rs).
        .enable_bwe(Some(Bitrate::bps(state.initial_bitrate as u64)))
        .set_stats_interval(Some(Duration::from_secs(1)))
        .build(Instant::now());
    let socket = UdpSocket::bind((state.host, 0)).await.map_err(|e| fail(e.to_string()))?;
    let local = socket.local_addr().map_err(|e| fail(e.to_string()))?;
    let candidate = Candidate::host(local, "udp").map_err(|e| fail(e.to_string()))?;
    rtc.add_local_candidate(candidate);
    let answer = rtc.sdp_api().accept_offer(offer).map_err(|e| fail(e.to_string()))?;
    state
        .peers
        .send(NewPeer { rtc, socket })
        .map_err(|e| fail(e.to_string()))?;
    Ok(Json(answer))
}

/// Wall-clock epoch milliseconds, used by remote viewers to estimate their clock offset.
async fn time() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!("{:.3}", now.as_secs_f64() * 1000.0)
}

async fn report(Json(report): Json<serde_json::Value>) -> StatusCode {
    println!("[view] {report}");
    StatusCode::NO_CONTENT
}
