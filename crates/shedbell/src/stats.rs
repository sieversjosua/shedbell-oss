use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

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
    /// Captured frames replaced in the encoder's one-slot mailbox before being encoded.
    pub mailbox_drops: AtomicU64,
    /// Captured frames not encoded because the viewer already has exactly this picture.
    pub same_pictures: AtomicU64,
    /// Gaps between captured frames longer than 1.6 frame intervals: the source (or capture)
    /// skipped, so the phone can't be smoother than this.
    pub capture_gaps: AtomicU64,
    /// Encoder target from the congestion controller (bps); 0 until the first estimate.
    pub target_bitrate: AtomicU64,
    /// Messages of input from the phone so far, never reset.
    pub inputs: AtomicU64,
    /// Latest values from str0m's egress stats.
    pub nacks: AtomicU64,
    pub plis: AtomicU64,
    pub loss_permille: AtomicU64,
    pub rtt_ms: AtomicU64,
    /// Encoder watchdog (capture.rs), per session, never reset: hardware encoder failures so far,
    /// whether the session fell back to software, and how many times the encoder was rebuilt.
    pub hardware_failures: AtomicU64,
    pub software_encoder: AtomicBool,
    pub encoder_restarts: AtomicU64,
    /// Test hooks, refreshed from the `encode_stall` / `encode_hang` flags once a second: the
    /// hardware encoder produces nothing / never returns.
    pub simulate_stall: AtomicBool,
    pub simulate_hang: AtomicBool,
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

impl Stats {
    /// Prints and resets the per-second counters.
    pub fn report(&self) {
        let stats = self;
        let frames = stats.frames.swap(0, Relaxed);
        let keyframes = stats.keyframes.swap(0, Relaxed);
        let bytes = stats.bytes.swap(0, Relaxed);
        let enc_sum = stats.encode_us_sum.swap(0, Relaxed);
        let enc_max = stats.encode_us_max.swap(0, Relaxed);
        let cap_sum = stats.capture_us_sum.swap(0, Relaxed);
        let cap_max = stats.capture_us_max.swap(0, Relaxed);
        let sent = stats.sent_frames.swap(0, Relaxed);
        let mailbox_drops = stats.mailbox_drops.swap(0, Relaxed);
        let same = stats.same_pictures.swap(0, Relaxed);
        let capture_gaps = stats.capture_gaps.swap(0, Relaxed);
        let target = stats.target_bitrate.load(Relaxed);
        let avg = |sum: u64| if frames == 0 { 0.0 } else { sum as f64 / frames as f64 / 1000.0 };
        println!(
            "[send] fps={frames} sent={sent} key={keyframes} mbox_drop={mailbox_drops} same={same} cap_gaps={capture_gaps} kbps={} target_kbps={} nacks={} plis={} loss={:.1}% rtt_ms={} encode_ms avg={:.2} max={:.2} capture_ms avg={:.2} max={:.2}",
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
