use std::error::Error;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use screencapturekit::cm::{IOSurface, SCFrameStatus};
use screencapturekit::prelude::*;
use screencapturekit::stream::configuration::pixel_format::PixelFormat;
use tokio::sync::{mpsc::UnboundedSender, oneshot};
use videotoolbox::VTError;
use videotoolbox::compression::{CompressionSession, FrameProperties, HardwareAcceleration, ProfileLevel};
use videotoolbox::session::Codec;

use crate::stats::Stats;

/// One encoded access unit in Annex B format, ready for RTP packetization.
pub struct Frame {
    pub data: std::sync::Arc<[u8]>,
    pub keyframe: bool,
    pub captured: Instant,
}

#[derive(Clone, Copy)]
pub struct CaptureConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub initial_bitrate: i32,
    /// Part of the source to capture (display-local points), e.g. one window of an app capture.
    pub crop: Option<CGRect>,
}

/// Without this, CoreGraphics asserts (CGS_REQUIRE_INIT) in a process that has no NSApplication.
pub fn init_core_graphics() {
    unsafe extern "C" {
        fn sc_initialize_core_graphics();
    }
    // SAFETY: provided by screencapturekit's bridge; idempotent, no arguments.
    unsafe { sc_initialize_core_graphics() };
}

const START_CODE: [u8; 4] = [0, 0, 0, 1];
const KEYFRAME_MIN_GAP: Duration = Duration::from_millis(300);
const MAX_KEYFRAME_RETRIES: u32 = 3;

/// Encoder watchdog: VideoToolbox sometimes stops producing output (another app grabbed the
/// hardware encoder, a GPU reset) and never recovers on its own. These failures all show up on the
/// encoder thread, so the checks cost a few comparisons per frame and no extra work.
/// No encoded output for this long while frames keep arriving (and at least STALL_MIN_FAILURES
/// failed encodes, so one dropped frame after a long static stretch doesn't count): rebuild.
const STALL_AFTER: Duration = Duration::from_secs(2);
const STALL_MIN_FAILURES: u32 = 5;
/// This many encode errors in a row: rebuild at once.
const MAX_ENCODE_ERRORS: u32 = 10;
/// Hardware failures (stalls or hangs) in one session before falling back to the software encoder.
const HW_FAILURES_BEFORE_SOFTWARE: u64 = 2;
/// An encode call that hasn't returned for this long is hung; the session replaces the capture.
const HANG_AFTER: Duration = Duration::from_secs(2);

#[derive(Clone, Copy)]
struct Shape {
    width: u32,
    height: u32,
    fps: u32,
}

struct EncoderState {
    session: CompressionSession,
    shape: Shape,
    /// The session was built without hardware acceleration (fallback after repeated failures).
    software: bool,
    /// First failed encode since the last good output, and how many failed since.
    failing_since: Option<Instant>,
    failures: u32,
    /// Consecutive encode errors (as opposed to frames VideoToolbox silently dropped).
    errors: u32,
    /// Bitrate currently configured on the encoder (bps).
    bitrate: i32,
    last_keyframe: Option<Instant>,
    last_encoded: Option<Instant>,
    keyframe_retries: u32,
    /// Most recent capture, kept to answer keyframe requests on a static window.
    last_surface: Option<(IOSurface, CMTime, Instant)>,
    /// Nothing came out for `last_surface`: on a slow connection the encoder drops pictures it has
    /// no bits for. If the page then stands still, no other picture would bring that change.
    unsent: bool,
    sent: SentPicture,
}

impl EncoderState {
    /// Applies the congestion controller's target when it moved by more than 10%.
    fn follow_target(&mut self, target: u64) {
        let Ok(target) = i32::try_from(target) else { return };
        if target == 0 || (f64::from(target) / f64::from(self.bitrate) - 1.0).abs() < 0.1 {
            return;
        }
        // SAFETY: reading an immutable framework-provided CFString constant.
        let key = unsafe { videotoolbox::ffi::kVTCompressionPropertyKey_AverageBitRate };
        let value = apple_cf::cf::CFNumber::from_i64(i64::from(target));
        match single_property(key, value.as_ptr()).map(|dict| self.session.set_properties(&dict)) {
            Some(Ok(())) => self.bitrate = target,
            _ => eprintln!("encoder rejected bitrate {target}"),
        }
    }
}
const NAL_IDR: u8 = 5;

/// The encoder sharpens an unchanged picture over many frames, with pauses in between. It is done
/// once the frames say "nothing changed" and stay exactly the same size: this many in a row the
/// first time, then only a few at that known size (after a caret blinked, for example).
const SETTLED_FRAMES: u32 = 15;
const SETTLED_AGAIN_FRAMES: u32 = 3;
/// An unchanged picture is still sent this often (about a hundred bytes): a phone whose app doesn't
/// read the last frame's time from the ticks yet only notices a missed change when another frame follows.
const REPEAT_EVERY: Duration = Duration::from_millis(100);
/// Frames that change nothing are smaller than this. Pictures are only copied and compared after
/// such a frame, so scrolling and video cost nothing extra.
const SMALL_FRAME: usize = 1000;

/// What the viewer was sent. ScreenCaptureKit keeps delivering "complete" frames while an app
/// redraws the same content, and encoding them again takes as long as a real change.
#[derive(Default)]
struct SentPicture {
    /// The visible bytes of the last encoded picture (a copy: ScreenCaptureKit reuses its surfaces);
    /// empty if it isn't known.
    copy: Vec<u8>,
    /// Size of the last encoded frame, and how many frames in a row had it.
    size: usize,
    repeats: u32,
    /// Size of a frame that changes nothing, once the encoder has settled.
    settled_size: Option<usize>,
}

impl SentPicture {
    fn shows(&self, surface: &IOSurface) -> bool {
        !self.copy.is_empty()
            && with_visible_rows(surface, |rows| {
                let mut sent = self.copy.as_slice();
                for row in rows {
                    match sent.strip_prefix(row) {
                        Some(rest) => sent = rest,
                        None => return false,
                    }
                }
                sent.is_empty()
            })
            .unwrap_or(false)
    }

    fn is_settled(&self) -> bool {
        self.repeats >= SETTLED_FRAMES
            || (self.repeats >= SETTLED_AGAIN_FRAMES && self.settled_size == Some(self.size))
    }

    /// Notes an encode of `surface` that produced `size` bytes (0: dropped or failed).
    fn encoded(&mut self, surface: &IOSurface, same: bool, size: usize) {
        self.repeats = match size {
            0 => 0,
            _ if same && size == self.size => self.repeats + 1,
            _ => 1,
        };
        self.size = size;
        if !same {
            self.copy.clear();
        }
        if self.copy.is_empty() && (1..SMALL_FRAME).contains(&size) {
            let copy = &mut self.copy;
            let _ = with_visible_rows(surface, |rows| rows.for_each(|row| copy.extend_from_slice(row)));
        }
        if self.repeats >= SETTLED_FRAMES {
            self.settled_size = Some(size);
        }
    }
}

/// Reads a surface's visible bytes row by row, plane by plane, without the padding between rows.
fn with_visible_rows<R>(surface: &IOSurface, read: impl FnOnce(&mut dyn Iterator<Item = &[u8]>) -> R) -> Option<R> {
    let guard = surface.lock_read_only().ok()?;
    let mut planes = Vec::new();
    for plane in 0..surface.plane_count() {
        let stride = surface.bytes_per_row_of_plane(plane);
        // 420v: one byte per pixel of brightness, and two per pixel pair of colour.
        let row = surface.width_of_plane(plane) * (plane + 1);
        let height = surface.height_of_plane(plane);
        let base = guard.base_address_of_plane(plane)?;
        if row == 0 || row > stride || height == 0 {
            return None;
        }
        // SAFETY: the plane has `height` rows of `stride` bytes, and stays mapped and locked for
        // reading while `guard` lives, which is longer than the slices handed to `read`.
        let bytes = unsafe { std::slice::from_raw_parts(base, stride * height) };
        planes.push(bytes.chunks_exact(stride).map(move |line| &line[..row]));
    }
    Some(read(&mut planes.into_iter().flatten()))
}

/// A running capture. Dropping it stops capture and the encoder thread.
pub struct Capture {
    stream: Arc<SCStream>,
    config: CaptureConfig,
    pipeline: Arc<Pipeline>,
    begin: Option<oneshot::Sender<()>>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.pipeline.stop.store(true, Ordering::Relaxed);
    }
}

impl Capture {
    /// Keep only the latest surface until WebRTC can send the first keyframe.
    pub fn begin_video(&mut self) {
        if let Some(begin) = self.begin.take() {
            let _ = begin.send(());
        }
    }

    /// How long the current encode call has been running, if that's longer than HANG_AFTER.
    /// A hung VideoToolbox call can't be interrupted from the encoder thread itself; the session
    /// polls this and replaces the whole capture.
    pub fn encoder_hung(&self) -> Option<Duration> {
        self.pipeline.encoder_hung()
    }

    /// Points the running stream at another filter and crop of the same output size: no gap in the
    /// video, no new encoder, no keyframe. Blocks; call off the media loop.
    ///
    /// The crop and the filter change one after the other, and the picture in between is wrong: the
    /// page shifted, or on the way back the whole screen. So the encoder waits (see `Hold`).
    pub fn retarget(&self) -> impl FnOnce(&SCContentFilter, Option<CGRect>) -> Result<(), String> + Send + 'static {
        let (stream, config, pipeline) = (self.stream.clone(), self.config, self.pipeline.clone());
        move |filter, crop| {
            let configuration = stream_configuration(&CaptureConfig { crop, ..config });
            pipeline
                .switch(|| stream.update_configuration(&configuration).and_then(|()| stream.update_content_filter(filter)))
                .map_err(|e| e.to_string())
        }
    }
}

/// Keeps pictures from the encoder while the stream is pointed elsewhere. They still go into the
/// slot, so the newest one is never lost: on a still page none may follow it.
#[derive(Clone, Copy, Default)]
enum Hold {
    #[default]
    Off,
    /// The stream is changing: what arrives may be wrong.
    Switching,
    /// It has changed: the next picture shown from then on is right. If none comes within
    /// `NEXT_PICTURE`, the last one was.
    Since(Instant),
}

impl Hold {
    /// The next picture came at most 19 ms after the change.
    const NEXT_PICTURE: Duration = Duration::from_millis(30);

    /// `shown`: when the picture was on the screen. One from before the change can arrive after it.
    fn picture_arrived(&mut self, shown: Instant) {
        if matches!(self, Self::Since(change) if shown >= *change) {
            *self = Self::Off;
        }
    }

    /// How long the encoder still has to leave the slot alone, unless something changes before.
    fn left(self, now: Instant) -> Option<Duration> {
        match self {
            Self::Off => None,
            Self::Switching => Some(REFRESH_POLL),
            Self::Since(change) => {
                Some((change + Self::NEXT_PICTURE).saturating_duration_since(now)).filter(|left| !left.is_zero())
            }
        }
    }
}

#[derive(Default)]
struct Slot {
    /// Newest captured frame not yet encoded.
    next: Option<Pending>,
    hold: Hold,
}

/// Encoder state plus the one-slot mailbox between the capture callback and the encoder thread.
struct Pipeline {
    state: Mutex<EncoderState>,
    stats: Arc<Stats>,
    frames: UnboundedSender<Frame>,
    slot: Mutex<Slot>,
    ready: std::sync::Condvar,
    stop: AtomicBool,
    /// When the running encode call started (ms since `epoch`, plus one); 0 while idle.
    busy_since: AtomicU64,
    epoch: Instant,
}

/// An encode slower than this means something else is using the encoder.
const SLOW_ENCODE: Duration = Duration::from_millis(250);
/// How often the encoder thread checks for an unanswered keyframe request when idle.
const REFRESH_POLL: Duration = Duration::from_millis(40);
/// A keyframe request older than this, with no new capture, is answered by re-encoding the last frame.
const REFRESH_AFTER: Duration = Duration::from_millis(80);

/// Captures what `filter` selects and hardware-encodes it; frames go to `frames`.
///
/// ScreenCaptureKit only delivers frames when the window changes. A viewer that connects to a
/// static window would otherwise wait forever for its first keyframe, so the encoder thread re-encodes
/// the last captured surface whenever a keyframe is requested and nothing new arrives.
pub fn start(
    filter: &SCContentFilter,
    config: &CaptureConfig,
    stats: Arc<Stats>,
    frames: UnboundedSender<Frame>,
) -> Result<Capture, Box<dyn Error + Send + Sync>> {
    let CaptureConfig { width, height, fps, initial_bitrate, .. } = *config;
    let stream_config = stream_configuration(config);

    let pipeline = Arc::new(Pipeline::new(Shape { width, height, fps }, initial_bitrate, stats, frames)?);
    let timebase = mach_timebase();
    let gap_threshold = Duration::from_secs_f64(1.6 / f64::from(fps));
    let last_capture = Mutex::new(None::<Instant>);

    let mut stream = SCStream::new(filter, &stream_config)?;
    let handler = pipeline.clone();
    stream.add_output_handler(
        move |sample: CMSampleBuffer, kind: SCStreamOutputType| {
            if !matches!(kind, SCStreamOutputType::Screen) || sample.frame_status() != Some(SCFrameStatus::Complete) {
                return;
            }
            let captured = Instant::now();
            {
                let mut last = last_capture.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if last.is_some_and(|t| captured.duration_since(t) > gap_threshold) {
                    handler.stats.capture_gaps.fetch_add(1, Ordering::Relaxed);
                }
                *last = Some(captured);
            }
            let capture_us = sample.display_time().map_or(0, |displayed| timebase.elapsed_us(displayed));
            let Some(surface) = sample.pixel_buffer().and_then(|pb| pb.io_surface()) else {
                return;
            };
            // Hand the frame to the encoder thread and return at once: a busy encoder must never
            // stall capture. One slot, newest wins: drop before encoding rather than queue
            // (stale frames only add latency; Sill measured the same rule).
            handler.deliver(Pending { surface, pts: sample.presentation_timestamp(), captured, capture_us });
        },
        SCStreamOutputType::Screen,
    )?;
    stream.start_capture()?;

    let (begin, ready) = oneshot::channel();
    let encoder = pipeline.clone();
    std::thread::Builder::new()
        .name("shedbell-encoder".into())
        .spawn(move || encoder.run_encoder(ready))
        .map_err(|e| e.to_string())?;
    Ok(Capture { stream: Arc::new(stream), config: *config, pipeline, begin: Some(begin) })
}

fn stream_configuration(config: &CaptureConfig) -> SCStreamConfiguration {
    let stream_config = SCStreamConfiguration::new()
        .with_width(config.width)
        .with_height(config.height)
        .with_pixel_format(PixelFormat::YCbCr_420v)
        .with_fps(config.fps)
        .with_queue_depth(6)
        // The phone draws its own cursor; a captured one would lag behind it and show twice.
        .with_shows_cursor(false);
    match config.crop {
        Some(rect) => stream_config.with_source_rect(rect),
        None => stream_config,
    }
}

/// A low-latency H.264 session. Hardware is preferred, not required: if another app holds the
/// hardware encoder, a software session beats no picture. `software` forces the software encoder,
/// which doesn't support low-latency rate control (session creation fails with -12902).
fn build_session(shape: Shape, bitrate: i32, software: bool) -> Result<CompressionSession, VTError> {
    let profile = ProfileLevel::from_name("H264HighAutoLevel")
        .ok_or_else(|| VTError::ApiFailed { api: "ProfileLevel::from_name", status: 0 })?;
    let acceleration = if software { HardwareAcceleration::Disabled } else { HardwareAcceleration::Preferred };
    CompressionSession::builder(shape.width as i32, shape.height as i32, Codec::H264)
        .with_hardware_acceleration(acceleration)
        .with_low_latency_rate_control(!software)
        .with_real_time(true)
        .with_allow_frame_reordering(false)
        .with_average_bit_rate(bitrate)
        .with_expected_frame_rate(f64::from(shape.fps))
        // Keyframes on demand (new viewer / PLI); a long interval keeps bitrate smooth.
        .with_max_keyframe_interval(shape.fps as i32 * 60)
        .with_profile_level(profile)
        .build()
}

/// Builds and drops one encoder on a thread of its own, the first time it is called. A process's first
/// encoder takes about 0.2 s and later ones a few milliseconds, so the first phone need not wait for it.
/// Nothing depends on it: if it fails, the session builds its encoder as always.
pub fn prepare_encoder() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("shedbell-prepare".into())
            .spawn(|| drop(build_session(Shape { width: 1280, height: 720, fps: 60 }, 1_000_000, false)));
    });
}

/// Presentation times must keep increasing: advances `pts` by the wall time since `at`.
fn moved_to_now(pts: CMTime, at: Instant) -> (CMTime, Instant) {
    let now = Instant::now();
    (pts.add(CMTime::from_seconds(now.duration_since(at).as_secs_f64(), 1_000_000_000)), now)
}

/// A captured frame waiting for the encoder.
struct Pending {
    surface: IOSurface,
    pts: CMTime,
    captured: Instant,
    capture_us: u64,
}

impl Pending {
    /// When this was on the screen. `capture_us` is the time since then.
    fn shown(&self) -> Instant {
        self.captured.checked_sub(Duration::from_micros(self.capture_us)).unwrap_or(self.captured)
    }
}

impl Pipeline {
    fn new(shape: Shape, bitrate: i32, stats: Arc<Stats>, frames: UnboundedSender<Frame>) -> Result<Self, VTError> {
        // A session that already fell back to software keeps it when the window changes.
        let mut software = stats.software_encoder.load(Ordering::Relaxed);
        let session = match build_session(shape, bitrate, software) {
            // Low-latency rate control needs the hardware encoder, so VideoToolbox won't fall back
            // to software by itself when the hardware is unavailable.
            Err(e) if !software => {
                println!("[encode] hardware session failed ({e:?}); trying software");
                stats.software_encoder.store(true, Ordering::Relaxed);
                software = true;
                build_session(shape, bitrate, true)?
            }
            built => built?,
        };
        if software {
            println!("[encode] software encoder (hardware failed earlier in this session)");
        }
        Ok(Self {
            state: Mutex::new(EncoderState {
                session,
                shape,
                software,
                failing_since: None,
                failures: 0,
                errors: 0,
                bitrate,
                last_keyframe: None,
                last_encoded: None,
                keyframe_retries: 0,
                last_surface: None,
                unsent: false,
                sent: SentPicture::default(),
            }),
            stats,
            frames,
            slot: Mutex::default(),
            ready: std::sync::Condvar::new(),
            stop: AtomicBool::new(false),
            busy_since: AtomicU64::new(0),
            epoch: Instant::now(),
        })
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn deliver(&self, picture: Pending) {
        let mut slot = self.slot();
        slot.hold.picture_arrived(picture.shown());
        if slot.next.replace(picture).is_some() {
            self.stats.mailbox_drops.fetch_add(1, Ordering::Relaxed);
        }
        drop(slot);
        self.ready.notify_one();
    }

    /// Runs `change`, which points the stream elsewhere, and keeps wrong pictures from the encoder.
    fn switch<E>(&self, change: impl FnOnce() -> Result<(), E>) -> Result<(), E> {
        self.slot().hold = Hold::Switching;
        let done = change();
        self.slot().hold = if done.is_ok() { Hold::Since(Instant::now()) } else { Hold::Off };
        self.ready.notify_one();
        done
    }

    fn encoder_hung(&self) -> Option<Duration> {
        let since = self.busy_since.load(Ordering::Relaxed);
        if since == 0 {
            return None;
        }
        let busy = self.epoch.elapsed().saturating_sub(Duration::from_millis(since - 1));
        (busy >= HANG_AFTER).then_some(busy)
    }

    /// Encodes the newest captured frame, one at a time. Between frames it answers keyframe
    /// requests on a static window by re-encoding the last surface.
    fn run_encoder(&self, ready: oneshot::Receiver<()>) {
        // Encoding before the handshake would spend the 300 ms keyframe budget on a frame
        // nobody can receive. Dropping the capture cancels the wait, even on a static screen.
        if ready.blocking_recv().is_err() {
            return;
        }
        let started = Instant::now();
        while !self.stop.load(Ordering::Relaxed) {
            let next = {
                let mut slot = self.slot();
                let held = slot.hold.left(Instant::now());
                if slot.next.is_none() || held.is_some() {
                    slot = self
                        .ready
                        .wait_timeout(slot, held.unwrap_or(REFRESH_POLL))
                        .map(|(guard, _)| guard)
                        .unwrap_or_else(|poisoned| poisoned.into_inner().0);
                }
                if slot.hold.left(Instant::now()).is_some() { None } else { slot.next.take() }
            };
            let mut state = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            match next {
                Some(Pending { surface, pts, captured, capture_us }) => {
                    // A held frame starts the video timeline now. Handshake time must not
                    // count toward the encoder watchdog or keyframe spacing.
                    let mut captured = captured.max(started);
                    let mut pts = pts;
                    // A keyframe answered during a hold is later than the picture that was held.
                    if state.last_encoded.is_some_and(|t| t > captured) {
                        (pts, captured) = moved_to_now(pts, captured);
                    }
                    state.follow_target(self.stats.target_bitrate.load(Ordering::Relaxed));
                    let same = state.sent.shows(&surface);
                    let repeat = state.last_encoded.is_none_or(|t| captured.duration_since(t) >= REPEAT_EVERY);
                    let wanted = repeat || self.stats.force_keyframe.load(Ordering::Relaxed);
                    if same && state.sent.is_settled() && !wanted {
                        self.stats.same_pictures.fetch_add(1, Ordering::Relaxed);
                    } else {
                        let started = Instant::now();
                        let size = self.encode(&mut state, &surface, pts, captured, capture_us);
                        state.sent.encoded(&surface, same, size);
                        if started.elapsed() > SLOW_ENCODE {
                            println!("[capture] encoder stalled {:?} (another app may be using it)", started.elapsed());
                        }
                    }
                    state.last_surface = Some((surface, pts, captured));
                }
                None => {
                    let refresh = self.stats.force_keyframe.load(Ordering::Relaxed)
                        && state.last_encoded.is_none_or(|t| t.elapsed() >= REFRESH_AFTER);
                    if !refresh && !state.unsent {
                        continue;
                    }
                    let Some((surface, pts, at)) = state.last_surface.take() else { continue };
                    let (pts, now) = moved_to_now(pts, at);
                    let same = state.sent.shows(&surface);
                    let size = self.encode(&mut state, &surface, pts, now, 0);
                    state.sent.encoded(&surface, same, size);
                    state.last_surface = Some((surface, pts, now));
                }
            }
        }
    }

    /// Encodes one surface and forwards it. Honours keyframe requests, but never more often than
    /// KEYFRAME_MIN_GAP: on a lossy link, back-to-back keyframes are the fastest way to make
    /// things worse. Returns the size of the frame, or 0 if there is none.
    fn encode(
        &self,
        state: &mut EncoderState,
        surface: &IOSurface,
        pts: CMTime,
        captured: Instant,
        capture_us: u64,
    ) -> usize {
        let keyframe_allowed = state.last_keyframe.is_none_or(|t| captured.duration_since(t) >= KEYFRAME_MIN_GAP);
        let force = keyframe_allowed && self.stats.force_keyframe.swap(false, Ordering::Relaxed);
        let props = FrameProperties::new().with_force_key_frame(force);
        let busy_since = captured.saturating_duration_since(self.epoch).as_millis() as u64 + 1;
        self.busy_since.store(busy_since, Ordering::Relaxed);
        let encoded = state.session.encode_with_properties(surface, pts, props);
        // Test hook (`encode_hang` flag): a hardware encode that never returns.
        while !state.software && self.stats.simulate_hang.load(Ordering::Relaxed) && !self.stop.load(Ordering::Relaxed)
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        self.busy_since.store(0, Ordering::Relaxed);
        if self.stop.load(Ordering::Relaxed) {
            // Replaced (possibly after hanging): a late frame from this encoder would confuse the decoder.
            return 0;
        }
        state.last_encoded = Some(captured);
        let encode_us = captured.elapsed().as_micros() as u64;
        // In real-time mode VideoToolbox may drop a frame. If it was the forced keyframe, ask again
        // (bounded): on a static window nothing else would, and the viewer would stay black.
        let retry_keyframe = |state: &mut EncoderState| {
            if force && state.keyframe_retries < MAX_KEYFRAME_RETRIES {
                state.keyframe_retries += 1;
                self.stats.force_keyframe.store(true, Ordering::Relaxed);
            }
        };
        let encoded = match encoded {
            // Test hook (`encode_stall` flag): a hardware encoder that silently stops producing output.
            Ok(_) if !state.software && self.stats.simulate_stall.load(Ordering::Relaxed) => {
                retry_keyframe(state);
                self.encode_failed(state, captured, false);
                return 0;
            }
            Ok(e) if !e.data.is_empty() => e,
            Ok(_) => {
                retry_keyframe(state);
                self.encode_failed(state, captured, false);
                return 0;
            }
            Err(e) => {
                eprintln!("encode error: {e:?}");
                retry_keyframe(state);
                self.encode_failed(state, captured, true);
                return 0;
            }
        };
        let Some(params) = encoded
            .cm_sample_buffer()
            .and_then(|sb| sb.format_description())
            .and_then(|fd| fd.video_parameter_sets().ok())
        else {
            eprintln!("encoded frame without parameter sets");
            self.encode_failed(state, captured, true);
            return 0;
        };
        state.failing_since = None;
        state.failures = 0;
        state.errors = 0;
        state.unsent = false;
        let (data, keyframe) =
            avcc_to_annexb(&encoded.data, params.nal_unit_header_length as usize, &params.parameter_sets);
        if keyframe {
            state.last_keyframe = Some(captured);
            state.keyframe_retries = 0;
        } else if force {
            retry_keyframe(state);
        }
        self.stats.record_frame(data.len(), keyframe, encode_us, capture_us);
        let size = data.len();
        let _ = self.frames.send(Frame { data: data.into(), keyframe, captured });
        size
    }

    /// Watchdog bookkeeping for an encode that produced nothing usable.
    fn encode_failed(&self, state: &mut EncoderState, captured: Instant, error: bool) {
        state.unsent = true;
        let since = *state.failing_since.get_or_insert(captured);
        state.failures += 1;
        state.errors = if error { state.errors + 1 } else { 0 };
        let silent_for = captured.saturating_duration_since(since);
        let reason = if state.errors >= MAX_ENCODE_ERRORS {
            format!("{} encode errors in a row", state.errors)
        } else if silent_for >= STALL_AFTER && state.failures >= STALL_MIN_FAILURES {
            format!("no output for {:.1} s, {} frames", silent_for.as_secs_f64(), state.failures)
        } else {
            return;
        };
        self.restart(state, &reason);
    }

    /// Replaces the compression session: hardware again first, software once hardware keeps
    /// failing. The new session's first frame is a keyframe, so the viewer recovers by itself.
    fn restart(&self, state: &mut EncoderState, reason: &str) {
        let software = state.software || note_hardware_failure(&self.stats);
        match build_session(state.shape, state.bitrate, software) {
            Ok(session) => {
                state.session = session;
                state.software = software;
                state.failing_since = None;
                state.failures = 0;
                state.errors = 0;
                state.last_keyframe = None;
                state.keyframe_retries = 0;
                self.stats.force_keyframe.store(true, Ordering::Relaxed);
                self.stats.encoder_restarts.fetch_add(1, Ordering::Relaxed);
                println!(
                    "[encode] restarted ({reason}); {}",
                    if software { "software encoder" } else { "hardware preferred" }
                );
            }
            Err(e) => {
                // Try again after another stall period rather than on every frame.
                state.failing_since = Some(Instant::now());
                state.failures = 0;
                state.errors = 0;
                println!("[encode] restart failed ({reason}): {e:?}");
            }
        }
    }
}

/// Counts a hardware encoder failure in this session; true once the session should use software.
pub fn note_hardware_failure(stats: &Stats) -> bool {
    let failures = stats.hardware_failures.fetch_add(1, Ordering::Relaxed) + 1;
    if failures >= HW_FAILURES_BEFORE_SOFTWARE {
        stats.software_encoder.store(true, Ordering::Relaxed);
    }
    stats.software_encoder.load(Ordering::Relaxed)
}

type PropertyKey = videotoolbox::ffi::CFStringRef;

/// A one-entry property dictionary; the dictionary retains `value`.
fn single_property(key: PropertyKey, value: *mut std::ffi::c_void) -> Option<apple_cf::cf::CFDictionary> {
    use videotoolbox::ffi;
    // SAFETY: standard CoreFoundation calls; the dictionary uses CFType callbacks, so it retains
    // the key and value, and ownership of the new dictionary moves into `CFDictionary`.
    unsafe {
        let dict = ffi::CFDictionaryCreateMutable(
            ffi::kCFAllocatorDefault,
            0,
            (&raw const ffi::kCFTypeDictionaryKeyCallBacks).cast(),
            (&raw const ffi::kCFTypeDictionaryValueCallBacks).cast(),
        );
        if dict.is_null() {
            return None;
        }
        ffi::CFDictionarySetValue(dict, key.cast(), value.cast_const());
        apple_cf::cf::CFDictionary::from_raw(dict.cast())
    }
}

/// Converts length-prefixed (AVCC) NAL units to Annex B. Keyframes get SPS/PPS prepended so a
/// viewer can start decoding from any keyframe.
fn avcc_to_annexb(avcc: &[u8], len_size: usize, parameter_sets: &[Vec<u8>]) -> (Vec<u8>, bool) {
    let mut nals = Vec::new();
    let mut pos = 0;
    while pos + len_size <= avcc.len() {
        let len = avcc[pos..pos + len_size].iter().fold(0usize, |acc, b| (acc << 8) | usize::from(*b));
        pos += len_size;
        let Some(nal) = avcc.get(pos..pos + len) else { break };
        nals.push(nal);
        pos += len;
    }
    let keyframe = nals.iter().any(|n| n.first().is_some_and(|h| h & 0x1f == NAL_IDR));

    let mut out = Vec::with_capacity(avcc.len() + 64);
    if keyframe {
        for ps in parameter_sets {
            out.extend_from_slice(&START_CODE);
            out.extend_from_slice(ps);
        }
    }
    for nal in nals {
        out.extend_from_slice(&START_CODE);
        out.extend_from_slice(nal);
    }
    (out, keyframe)
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MachTimebase {
    numer: u32,
    denom: u32,
}

impl MachTimebase {
    /// Microseconds from a mach-absolute timestamp until now.
    fn elapsed_us(self, then: u64) -> u64 {
        // SAFETY: mach_absolute_time has no preconditions.
        let now = unsafe { mach_absolute_time() };
        let ticks = now.saturating_sub(then);
        ticks * u64::from(self.numer) / u64::from(self.denom) / 1000
    }
}

unsafe extern "C" {
    fn mach_absolute_time() -> u64;
    fn mach_timebase_info(info: *mut MachTimebase) -> i32;
}

fn mach_timebase() -> MachTimebase {
    let mut info = MachTimebase::default();
    // SAFETY: `info` is a valid, writable mach_timebase_info_data_t.
    unsafe { mach_timebase_info(&raw mut info) };
    info
}

#[cfg(test)]
mod tests {
    use std::ffi::{CStr, CString, c_char, c_void};
    use std::net::UdpSocket;

    use str0m::channel::ChannelId;
    use str0m::media::{MediaTime, Mid};
    use str0m::net::{Protocol, Receive};
    use str0m::{Candidate, Event, Input, Output, Rtc, RtcConfig};
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    use super::*;

    const BGRA: u32 = 0x4247_5241;
    const SHAPE: Shape = Shape { width: 640, height: 360, fps: 60 };

    struct Harness {
        pipeline: Arc<Pipeline>,
        stats: Arc<Stats>,
        frames: UnboundedReceiver<Frame>,
        encoder: std::thread::JoinHandle<()>,
        next_pts: i64,
    }

    impl Harness {
        fn start() -> Self {
            let (harness, begin) = Self::waiting();
            begin.send(()).unwrap();
            harness
        }

        fn waiting() -> (Self, oneshot::Sender<()>) {
            let (begin, ready) = oneshot::channel();
            let stats = Arc::new(Stats::default());
            let (tx, frames) = unbounded_channel();
            let pipeline = Arc::new(Pipeline::new(SHAPE, 1_500_000, stats.clone(), tx).expect("encoder"));
            let encoder = {
                let pipeline = pipeline.clone();
                std::thread::spawn(move || pipeline.run_encoder(ready))
            };
            (Self { pipeline, stats, frames, encoder, next_pts: 0 }, begin)
        }

        /// Feeds 60 fps of synthetic frames through the mailbox for `duration`; returns
        /// (encoded frames, keyframes) that came out.
        fn run_for(&mut self, duration: Duration) -> (usize, usize) {
            let started = Instant::now();
            let (mut frames, mut keyframes) = (0, 0);
            while started.elapsed() < duration {
                let surface = IOSurface::create(SHAPE.width as usize, SHAPE.height as usize, BGRA, 4).expect("surface");
                let pending =
                    Pending { surface, pts: CMTime::new(self.next_pts, 60), captured: Instant::now(), capture_us: 0 };
                self.next_pts += 1;
                self.pipeline.deliver(pending);
                std::thread::sleep(Duration::from_millis(16));
                while let Ok(frame) = self.frames.try_recv() {
                    frames += 1;
                    keyframes += usize::from(frame.keyframe);
                }
            }
            (frames, keyframes)
        }

        fn restarts(&self) -> u64 {
            self.stats.encoder_restarts.load(Ordering::Relaxed)
        }

        fn stop(self) {
            self.pipeline.stop.store(true, Ordering::Relaxed);
            self.encoder.join().unwrap();
        }
    }

    #[tokio::test]
    async fn static_window_saves_its_only_frame_for_the_connected_viewer() {
        let (mut h, begin) = Harness::waiting();
        let surface = IOSurface::create(SHAPE.width as usize, SHAPE.height as usize, BGRA, 4).unwrap();
        h.pipeline.deliver(Pending { surface, pts: CMTime::new(0, 60), captured: Instant::now(), capture_us: 0 });
        let early = tokio::time::timeout(Duration::from_millis(80), h.frames.recv()).await;
        assert!(early.is_err(), "frame sent before the connection was ready");

        let connected = Instant::now();
        h.stats.force_keyframe.store(true, Ordering::Relaxed);
        begin.send(()).unwrap();
        let frame = tokio::time::timeout(Duration::from_secs(2), h.frames.recv()).await.unwrap().unwrap();
        h.stop();
        assert!(frame.keyframe && !frame.data.is_empty());
        assert!(frame.captured >= connected, "handshake time leaked into the video timeline");
    }

    #[tokio::test]
    async fn cancelling_before_connection_releases_the_encoder() {
        let (h, begin) = Harness::waiting();
        let Harness { pipeline, mut frames, encoder, .. } = h;
        drop(pipeline);
        drop(begin);
        // The channel closes when the encoder thread releases the last pipeline reference.
        assert!(tokio::time::timeout(Duration::from_secs(2), frames.recv()).await.unwrap().is_none());
        encoder.join().unwrap();
    }

    #[test]
    fn a_hold_ends_with_the_next_picture_or_after_a_moment() {
        let change = Instant::now() + Duration::from_secs(1);
        let (earlier, end) = (change - Duration::from_millis(1), change + Hold::NEXT_PICTURE);
        let mut hold = Hold::Switching;
        hold.picture_arrived(change);
        assert!(hold.left(change).is_some(), "a picture during the switch may be wrong");
        hold = Hold::Since(change);
        hold.picture_arrived(earlier);
        assert_eq!(hold.left(change), Some(Hold::NEXT_PICTURE), "a late picture from before the change may be wrong");
        assert!(hold.left(end).is_none(), "nothing followed: the last picture was right");
        hold.picture_arrived(change);
        assert!(hold.left(change).is_none(), "the next picture is right");
    }

    #[test]
    fn the_last_picture_during_a_switch_is_not_lost() {
        let mut h = Harness::start();
        h.run_for(Duration::from_millis(400));
        for change in [Ok(()), Err(())] {
            let surface = IOSurface::create(SHAPE.width as usize, SHAPE.height as usize, BGRA, 4).unwrap();
            let captured = Instant::now();
            // Taken before the keyframe that is answered below.
            let pts = CMTime::new(h.next_pts, 60);
            h.next_pts += 120;
            while h.frames.try_recv().is_ok() {}
            let done = h.pipeline.switch(|| {
                h.pipeline.deliver(Pending { surface, pts, captured, capture_us: 0 });
                h.stats.force_keyframe.store(true, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(400));
                let sent: Vec<_> = std::iter::from_fn(|| h.frames.try_recv().ok()).collect();
                assert!(sent.iter().any(|f| f.keyframe), "no keyframe while the picture was held");
                assert_eq!(h.pipeline.slot().next.as_ref().map(|p| p.captured), Some(captured), "not held");
                change
            });
            assert_eq!(done, change);
            let after = next_frame(&mut h);
            assert!(after.captured > captured, "a time before the keyframe");
            assert!(h.pipeline.slot().next.is_none());
        }
        h.stop();
    }

    /// The next frame, however long the encoder takes: a virtual Mac's needs a while for its first.
    fn next_frame(h: &mut Harness) -> Frame {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Ok(frame) = h.frames.try_recv() {
                return frame;
            }
            assert!(Instant::now() < deadline, "no frame");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Several frames' worth of time without a new picture; what came out meanwhile.
    fn come_out(h: &mut Harness) -> Vec<Frame> {
        std::thread::sleep(Duration::from_millis(300));
        std::iter::from_fn(|| h.frames.try_recv().ok()).collect()
    }

    fn show(h: &mut Harness) -> Instant {
        let surface = IOSurface::create(SHAPE.width as usize, SHAPE.height as usize, BGRA, 4).unwrap();
        let captured = Instant::now();
        h.pipeline.deliver(Pending { surface, pts: CMTime::new(h.next_pts, 60), captured, capture_us: 0 });
        h.next_pts += 1;
        captured
    }

    /// The encoder drops a picture and the page stands still: the picture still comes, once.
    #[test]
    fn a_dropped_last_picture_is_sent_later() {
        let mut h = Harness::start();
        show(&mut h);
        next_frame(&mut h);
        assert!(come_out(&mut h).is_empty(), "a sent picture isn't repeated");

        h.stats.simulate_stall.store(true, Ordering::Relaxed);
        show(&mut h);
        assert!(come_out(&mut h).is_empty(), "dropped");
        h.stats.simulate_stall.store(false, Ordering::Relaxed);
        next_frame(&mut h); // Nothing else would have shown the change.
        assert!(come_out(&mut h).is_empty(), "only once");
        h.stop();
    }

    /// The encoder drops a picture and a newer one follows: only that one is sent.
    #[test]
    fn a_newer_picture_replaces_a_dropped_one() {
        let mut h = Harness::start();
        show(&mut h);
        next_frame(&mut h);

        h.stats.simulate_stall.store(true, Ordering::Relaxed);
        show(&mut h);
        std::thread::sleep(Duration::from_millis(20));
        h.stats.simulate_stall.store(false, Ordering::Relaxed);
        let newer = show(&mut h);
        // The older one may still come first, never after it.
        while next_frame(&mut h).captured < newer {}
        assert!(come_out(&mut h).is_empty(), "the newest picture stays, and is sent once");
        h.stop();
    }

    /// `encode_stall`: the hardware encoder goes silent. Expect a hardware restart after 2 s, then a
    /// software fallback after the second stall, and frames (starting with a keyframe) again.
    #[test]
    fn stalled_hardware_encoder_restarts_then_falls_back_to_software() {
        let mut h = Harness::start();
        let (frames, keyframes) = h.run_for(Duration::from_millis(500));
        assert!(frames > 10 && keyframes >= 1, "healthy encoder: {frames} frames, {keyframes} keyframes");

        h.stats.simulate_stall.store(true, Ordering::Relaxed);
        let (frames, _) = h.run_for(Duration::from_millis(3000));
        assert!(frames < 3, "stalled encoder still produced {frames} frames");
        assert_eq!(h.restarts(), 1, "one hardware restart after 2 s");
        assert!(!h.stats.software_encoder.load(Ordering::Relaxed));

        let (_, early_keyframes) = h.run_for(Duration::from_millis(2000));
        assert_eq!(h.restarts(), 2, "second stall → software");
        assert!(h.stats.software_encoder.load(Ordering::Relaxed));

        // The software session starts with a keyframe (possibly already in the previous slice).
        let (frames, keyframes) = h.run_for(Duration::from_millis(1000));
        assert!(frames > 10, "software encoder: {frames} frames");
        assert!(early_keyframes + keyframes >= 1, "no keyframe after the fallback");
        h.stop();
    }

    /// `encode_hang`: an encode call that never returns is reported, and stopping the capture
    /// releases the thread without sending the late frame.
    #[test]
    fn hung_encode_is_reported() {
        let mut h = Harness::start();
        h.run_for(Duration::from_millis(300));
        assert!(h.pipeline.encoder_hung().is_none());
        h.stats.simulate_hang.store(true, Ordering::Relaxed);
        h.run_for(Duration::from_millis(2300));
        let hung = h.pipeline.encoder_hung().expect("hang detected");
        println!("[test] encode call hung for {hung:?}");
        assert!(hung >= HANG_AFTER);
        h.stop();
    }

    const NV12: u32 = 0x3432_3076;

    /// A page of text-like marks in the format ScreenCaptureKit delivers, with or without a caret.
    fn page(shape: Shape, seed: u32, caret: bool) -> IOSurface {
        use apple_cf::iosurface::PlaneProperties;
        let (width, height) = (shape.width as usize, shape.height as usize);
        let stride = width.next_multiple_of(64);
        let plane = |n: usize, offset: usize| PlaneProperties {
            width: width / n,
            height: height / n,
            bytes_per_row: stride,
            bytes_per_element: n,
            offset,
            size: stride * height / n,
        };
        let planes = [plane(1, 0), plane(2, stride * height)];
        let bytes = stride * height * 3 / 2;
        let surface = IOSurface::create_with_properties(width, height, NV12, 1, stride, bytes, Some(&planes)).unwrap();
        let mut guard = surface.lock_read_write().unwrap();
        let (luma, chroma) = (guard.base_address_of_plane_mut(0).unwrap(), guard.base_address_of_plane_mut(1).unwrap());
        // SAFETY: both planes have the sizes given above and are locked for writing.
        let (luma, chroma) = unsafe {
            (
                std::slice::from_raw_parts_mut(luma, stride * height),
                std::slice::from_raw_parts_mut(chroma, stride * height / 2),
            )
        };
        luma.fill(235);
        chroma.fill(128);
        for (y, row) in luma.chunks_exact_mut(stride).enumerate().filter(|(y, _)| y % 24 < 14) {
            let mut x = seed ^ (y as u32 / 24 + 1).wrapping_mul(2_654_435_761);
            for dot in row[40..width - 40].chunks_exact_mut(3) {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                if (x ^ (y as u32 % 24).wrapping_mul(0x9e37)) & 3 == 0 {
                    dot[0] = 30;
                    dot[1] = 90;
                }
            }
            if caret && (72..86).contains(&y) {
                row[20..22].fill(16);
            }
        }
        drop(guard);
        surface
    }

    impl Harness {
        /// Delivers `picture` in fresh surfaces at 60 fps, as ScreenCaptureKit does while an app
        /// redraws the same content; returns the frames that came out.
        fn deliver(&mut self, picture: impl Fn() -> IOSurface, times: usize) -> Vec<Frame> {
            // Two take turns, so that no picture is recognised by its surface.
            let surfaces = [picture(), picture()];
            for i in 0..times {
                self.pipeline.deliver(Pending {
                    surface: surfaces[i % 2].clone(),
                    pts: CMTime::new(self.next_pts, 60),
                    captured: Instant::now(),
                    capture_us: 0,
                });
                self.next_pts += 1;
                std::thread::sleep(Duration::from_millis(16));
            }
            std::thread::sleep(Duration::from_millis(30));
            std::iter::from_fn(|| self.frames.try_recv().ok()).collect()
        }
    }

    #[test]
    fn an_unchanged_picture_is_sharpened_and_then_rarely_encoded_again() {
        let mut h = Harness::start();
        let still = || page(SHAPE, 7, false);
        assert!(h.deliver(still, 150).len() > SETTLED_FRAMES as usize, "stopped before the picture was sharp");
        assert!((3..8).contains(&h.deliver(still, 30).len()), "not about every 100 ms");

        // The smallest change goes out with the first frame that has it, and settles much sooner.
        let caret = h.deliver(|| page(SHAPE, 7, true), 30).len();
        assert!((4..20).contains(&caret), "{caret} frames for a caret");
        assert!(h.deliver(|| page(SHAPE, 7, true), 10).len() < 4);
        assert!(h.deliver(|| page(SHAPE, 8, true), 8).len() > 5, "a new page was not sent at once");
        h.stop();
    }

    #[test]
    fn a_keyframe_request_is_answered_and_sharpened_while_the_picture_stays_the_same() {
        let mut h = Harness::start();
        let still = || page(SHAPE, 7, false);
        h.deliver(still, 150);
        assert!(h.deliver(still, 10).len() < 4);
        h.stats.force_keyframe.store(true, Ordering::Relaxed);
        let frames = h.deliver(still, 150);
        assert!(frames[0].keyframe, "no keyframe although the viewer asked");
        assert!(frames.len() > 20, "the keyframe was never sharpened");
        assert!(h.deliver(still, 10).len() < 4);

        // Nothing arrives from ScreenCaptureKit either: the encoder thread answers by itself.
        h.stats.force_keyframe.store(true, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(400));
        assert!(h.frames.try_recv().is_ok_and(|f| f.keyframe));
        assert!(h.deliver(still, 60).len() > 12, "the keyframe was never sharpened");
        h.stop();
    }

    /// A phone on loopback, with the receive core the app uses, that shows what the encoder sends.
    struct Phone {
        rtc: Rtc,
        socket: UdpSocket,
        client: *mut shedbell_rx::SbClient,
        /// RTP times of the frames the app was given, and of those sent (with whether each is a keyframe).
        shown: Box<Mutex<Vec<u32>>>,
        sent: Vec<(u32, bool)>,
        video: Option<Mid>,
        tick: Option<ChannelId>,
        connected: bool,
        started: Instant,
        last_packet: Instant,
        offline: bool,
    }

    impl Phone {
        fn connect() -> Self {
            extern "C" fn on_frame(ctx: *mut c_void, _: *const u8, _: usize, _: bool, rtp_ms: f64, _: f64) {
                // SAFETY: `ctx` is the `shown` list, which outlives the client.
                unsafe { &*ctx.cast::<Mutex<Vec<u32>>>() }.lock().unwrap().push((rtp_ms * 90.0).round() as u32);
            }
            extern "C" fn on_state(_: *mut c_void, _: i32, _: *const c_char) {}
            let shown = Box::new(Mutex::new(Vec::new()));
            let (host, mut offer) = (CString::new("127.0.0.1").unwrap(), std::ptr::null_mut());
            let ctx = (&raw const *shown).cast_mut().cast();
            // SAFETY: valid strings and callbacks; the offer is copied and then freed as documented.
            let (client, offer) = unsafe {
                let client = shedbell_rx::sb_client_new(host.as_ptr(), ctx, on_frame, on_state, &mut offer);
                let text = CStr::from_ptr(offer).to_string_lossy().into_owned();
                shedbell_rx::sb_string_free(offer);
                (client, text)
            };
            let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
            let mut rtc = RtcConfig::new().clear_codecs().enable_h264(true).build(Instant::now());
            rtc.add_local_candidate(Candidate::host(socket.local_addr().unwrap(), "udp").unwrap());
            let answer = rtc.sdp_api().accept_offer(serde_json::from_str(&offer).unwrap()).unwrap();
            let answer = CString::new(serde_json::to_string(&answer).unwrap()).unwrap();
            // SAFETY: `client` was just made and `answer` is a valid string.
            assert!(unsafe { shedbell_rx::sb_client_start(client, answer.as_ptr()) });
            let now = Instant::now();
            Self {
                rtc,
                socket,
                client,
                shown,
                sent: Vec::new(),
                video: None,
                tick: None,
                connected: false,
                started: now,
                last_packet: now,
                offline: false,
            }
        }

        /// Moves packets for `time`, like the session loop: frames, keyframe requests and ticks.
        fn run(&mut self, h: &mut Harness, time: Duration) {
            let until = Instant::now() + time;
            while Instant::now() < until {
                while let Some(mid) = self.video.filter(|_| self.connected) {
                    let Ok(frame) = h.frames.try_recv() else { break };
                    let at = MediaTime::from_90khz(self.started.elapsed().as_micros() as u64 * 9 / 100);
                    let writer = self.rtc.writer(mid).unwrap();
                    let mut formats = writer.payload_params();
                    let pt = formats.find(|p| p.spec().format.packetization_mode == Some(1)).unwrap().pt();
                    drop(formats);
                    writer.write(pt, Instant::now(), at, frame.data).unwrap();
                    self.sent.push((at.numer() as u32, frame.keyframe));
                    self.last_packet = Instant::now();
                }
                if self.last_packet.elapsed() >= Duration::from_millis(30) {
                    self.last_packet = Instant::now();
                    if let Some(mut tick) = self.tick.and_then(|id| self.rtc.channel(id)) {
                        let _ = tick.write(true, &[0]);
                    }
                }
                let wake = match self.rtc.poll_output().unwrap() {
                    Output::Timeout(at) => at,
                    Output::Transmit(packet) => {
                        if !self.offline {
                            self.socket.send_to(&packet.contents, packet.destination).unwrap();
                        }
                        continue;
                    }
                    Output::Event(event) => {
                        match event {
                            Event::MediaAdded(media) => self.video = Some(media.mid),
                            Event::Connected => self.connected = true,
                            Event::ChannelOpen(id, label) if label == "tick" => self.tick = Some(id),
                            Event::KeyframeRequest(_) => h.stats.force_keyframe.store(true, Ordering::Relaxed),
                            _ => {}
                        }
                        continue;
                    }
                };
                let wait = wake.saturating_duration_since(Instant::now());
                let wait = wait.clamp(Duration::from_micros(100), Duration::from_millis(1));
                self.socket.set_read_timeout(Some(wait)).unwrap();
                let mut buf = [0; 2000];
                let input = match self.socket.recv_from(&mut buf) {
                    Ok(_) if self.offline => continue,
                    Ok((n, source)) => Input::Receive(Instant::now(), Receive {
                        proto: Protocol::Udp,
                        source,
                        destination: self.socket.local_addr().unwrap(),
                        contents: buf[..n].try_into().unwrap(),
                    }),
                    Err(_) => Input::Timeout(Instant::now()),
                };
                let _ = self.rtc.handle_input(input);
            }
        }

        /// The app has the frame sent at position `n` or a newer one, and every frame that one builds on.
        fn has(&self, n: usize) -> bool {
            let shown = self.shown.lock().unwrap();
            let Some(last) = shown.last().and_then(|last| self.sent.iter().rposition(|(at, _)| at == last)) else {
                return false;
            };
            let Some(key) = self.sent[..=last].iter().rposition(|(_, keyframe)| *keyframe) else { return false };
            last >= n && self.sent[key..=last].iter().all(|(at, _)| shown.contains(at))
        }
    }

    impl Drop for Phone {
        fn drop(&mut self) {
            // SAFETY: made by `sb_client_new` and freed once.
            unsafe { shedbell_rx::sb_client_free(self.client) };
        }
    }

    impl Harness {
        /// The app redraws `picture` at 60 fps for `time`, while `phone` watches.
        fn redraw(&mut self, phone: &mut Phone, picture: &[IOSurface; 2], time: Duration) {
            let until = Instant::now() + time;
            while Instant::now() < until {
                self.pipeline.deliver(Pending {
                    surface: picture[self.next_pts as usize % 2].clone(),
                    pts: CMTime::new(self.next_pts, 60),
                    captured: Instant::now(),
                    capture_us: 0,
                });
                self.next_pts += 1;
                phone.run(self, Duration::from_millis(16));
            }
        }
    }

    /// The last change gets lost, and the page stands still by the time the network is back. Phones
    /// with an older app, for which the ticks here say nothing, notice only because the unchanged
    /// picture still comes now and then.
    #[test]
    fn a_change_lost_in_an_outage_shows_although_the_picture_stays_the_same() {
        let ms = Duration::from_millis;
        let mut h = Harness::start();
        let mut phone = Phone::connect();
        h.stats.force_keyframe.store(true, Ordering::Relaxed);
        let [before, after] = [false, true].map(|caret| [(); 2].map(|()| page(SHAPE, 7, caret)));
        h.redraw(&mut phone, &before, ms(2500));
        assert!(phone.has(0), "no first picture");

        phone.offline = true;
        h.redraw(&mut phone, &before, ms(50));
        let change = phone.sent.len();
        h.redraw(&mut phone, &after, ms(950));
        assert!(phone.sent.len() - change < 30, "the picture was not settled when the network came back");
        phone.offline = false;
        let back = Instant::now();
        while !phone.has(change) {
            assert!(back.elapsed() < ms(1000), "the phone still shows the old picture");
            h.redraw(&mut phone, &after, ms(16));
        }
        println!("[test] lost change shown {:?} after the outage", back.elapsed());
        h.stop();
    }
}
