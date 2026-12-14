use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

/// Sender-side counters, reset every report interval.
#[derive(Default)]
pub struct Stats {
    pub force_keyframe: AtomicBool,
    pub frames: AtomicU64,
    pub keyframes: AtomicU64,
    pub bytes: AtomicU64,
    pub encode_us_sum: AtomicU64,
    pub encode_us_max: AtomicU64,
    pub capture_us_sum: AtomicU64,
    pub capture_us_max: AtomicU64,
    pub sent_frames: AtomicU64,
    /// Encoder target from the congestion controller (bps); 0 until the first estimate.
    pub target_bitrate: AtomicU64,
    /// Latest values from str0m's egress stats.
    pub nacks: AtomicU64,
    pub plis: AtomicU64,
    pub loss_permille: AtomicU64,
    pub rtt_ms: AtomicU64,
}

impl Stats {
    pub fn record_frame(&self, bytes: usize, keyframe: bool, encode_us: u64, capture_us: u64) {
        self.frames.fetch_add(1, Relaxed);
        self.keyframes.fetch_add(u64::from(keyframe), Relaxed);
        self.bytes.fetch_add(bytes as u64, Relaxed);
        self.encode_us_sum.fetch_add(encode_us, Relaxed);
        self.encode_us_max.fetch_max(encode_us, Relaxed);
        self.capture_us_sum.fetch_add(capture_us, Relaxed);
        self.capture_us_max.fetch_max(capture_us, Relaxed);
    }
}

pub async fn report_loop(stats: Arc<Stats>) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    tick.tick().await;
    loop {
        tick.tick().await;
        let frames = stats.frames.swap(0, Relaxed);
        let keyframes = stats.keyframes.swap(0, Relaxed);
        let bytes = stats.bytes.swap(0, Relaxed);
        let enc_sum = stats.encode_us_sum.swap(0, Relaxed);
        let enc_max = stats.encode_us_max.swap(0, Relaxed);
        let cap_sum = stats.capture_us_sum.swap(0, Relaxed);
        let cap_max = stats.capture_us_max.swap(0, Relaxed);
        let sent = stats.sent_frames.swap(0, Relaxed);
        let target = stats.target_bitrate.load(Relaxed);
        let avg = |sum: u64| if frames == 0 { 0.0 } else { sum as f64 / frames as f64 / 1000.0 };
        println!(
            "[send] fps={frames} sent={sent} key={keyframes} kbps={} target_kbps={} nacks={} plis={} loss={:.1}% rtt_ms={} encode_ms avg={:.2} max={:.2} capture_ms avg={:.2} max={:.2}",
            bytes * 8 / 1000,
            target / 1000,
            stats.nacks.load(Relaxed),
            stats.plis.load(Relaxed),
            stats.loss_permille.load(Relaxed) as f64 / 10.0,
            stats.rtt_ms.load(Relaxed),
            avg(enc_sum),
            enc_max as f64 / 1000.0,
            avg(cap_sum),
            cap_max as f64 / 1000.0,
        );
    }
}
