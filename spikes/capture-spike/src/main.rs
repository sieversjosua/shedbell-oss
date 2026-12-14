//! M0 spike: capture one macOS window with ScreenCaptureKit, hardware-encode it with VideoToolbox,
//! and stream it over WebRTC (str0m). A source page renders a timestamp barcode; the viewer page
//! decodes it per presented frame to measure glass-to-glass latency.

mod capture;
mod rtc;
mod stats;
mod web;

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::mpsc;

/// One encoded access unit in Annex B format, ready for RTP packetization.
pub struct Frame {
    pub data: Arc<[u8]>,
    pub keyframe: bool,
    pub captured: Instant,
}

pub struct Settings {
    pub host: IpAddr,
    pub port: u16,
    pub window_title: String,
    pub fps: u32,
    /// Upper bound for the congestion controller (bps).
    pub bitrate: i32,
    /// Encoder bitrate before the first bandwidth estimate (bps).
    pub initial_bitrate: i32,
    pub scale: f64,
    /// Ask VideoToolbox to favour encode speed over quality.
    pub speed: bool,
}

fn parse_args() -> Result<Settings, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut map = HashMap::new();
    for pair in args.chunks(2) {
        let [key, value] = pair else {
            return Err(format!("missing value for {}", pair[0]));
        };
        let key = key.strip_prefix("--").ok_or(format!("expected --flag, got {key}"))?;
        map.insert(key.to_string(), value.clone());
    }
    let get = |k: &str, default: &str| map.get(k).cloned().unwrap_or_else(|| default.to_string());
    Ok(Settings {
        host: get("host", "127.0.0.1").parse().map_err(|e| format!("--host: {e}"))?,
        port: get("port", "8640").parse().map_err(|e| format!("--port: {e}"))?,
        window_title: get("window", "Shedbell latency source"),
        fps: get("fps", "60").parse().map_err(|e| format!("--fps: {e}"))?,
        bitrate: get("bitrate", "12000000").parse().map_err(|e| format!("--bitrate: {e}"))?,
        initial_bitrate: get("initial-bitrate", "1500000")
            .parse()
            .map_err(|e| format!("--initial-bitrate: {e}"))?,
        scale: get("scale", "2").parse().map_err(|e| format!("--scale: {e}"))?,
        speed: get("speed", "0") == "1",
    })
}

#[tokio::main]
async fn main() {
    let settings = match parse_args() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(2);
        }
    };
    str0m::crypto::from_feature_flags().install_process_default();

    let stats = Arc::new(stats::Stats::default());
    let (frame_tx, frame_rx) = mpsc::unbounded_channel();
    let (peer_tx, peer_rx) = mpsc::unbounded_channel();

    let addr = (settings.host, settings.port);
    let listener = tokio::net::TcpListener::bind(addr).await.expect("bind http");
    println!("viewer: http://{}:{}/", settings.host, settings.port);
    println!("source: http://{}:{}/source", settings.host, settings.port);
    tokio::spawn(web::serve(listener, peer_tx, settings.host, settings.initial_bitrate));
    tokio::spawn(stats::report_loop(stats.clone()));

    let max_bitrate = settings.bitrate;
    // ScreenCaptureKit delivers on its own dispatch queue; keep the stream alive for the whole run.
    let capture_stats = stats.clone();
    let _stream = tokio::task::spawn_blocking(move || capture::start(&settings, capture_stats, frame_tx))
        .await
        .expect("capture thread")
        .unwrap_or_else(|e| {
            eprintln!("capture failed: {e}");
            std::process::exit(1);
        });

    rtc::run(frame_rx, peer_rx, stats, max_bitrate).await;
}
