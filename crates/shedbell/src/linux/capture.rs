//! Captures a region of the Hyprland desktop as H.264: with Shedbell's own capture on the GPU
//! (screencopy.rs), else through wf-recorder with VAAPI, else through wf-recorder in software for
//! the rest of the session.

use std::error::Error;
use std::io::Read;
use std::os::fd::{AsRawFd, RawFd};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;

use crate::screencopy::Shared;
use crate::stats::Stats;
use crate::vaapi::Crop;
use crate::window::{Filter, Rect};

/// wf-recorder sends every frame, changed or not, and keeps up with this many.
const RECORDER_FPS: u32 = 60;
/// wf-recorder can't make a keyframe on demand and emits one a second. A viewer that needs one (just
/// connected, or lost a frame) gets the group since the last keyframe at once instead of waiting,
/// at most this often.
const REPLAY_EVERY: Duration = Duration::from_millis(500);
/// Replaying more than this at once would itself choke the link: the next keyframe is close enough.
const REPLAY_MAX_BYTES: usize = 400 * 1024;
/// Seconds between keyframes. Each one is a visible pulse in the sharpness of static text and costs
/// more than a second of static page, and viewers needing one get a replay.
const KEYFRAME_SECONDS: u32 = 2;
/// Bitrate that static pages never reach and scrolling makes good use of, as multiples of the
/// session's initial rate: `average`, `peak`. For wf-recorder, which can't adapt to the link.
const BITRATE_AVERAGE: f64 = 0.1;
const BITRATE_PEAK: f64 = 0.15;
/// A frame reaches the pipe in one go: this long without more means it is complete.
const FRAME_QUIET_MS: i32 = 1;
/// ffmpeg writes long frames in pieces of this many bytes or multiples: an exact multiple isn't an end.
const WRITE_BLOCK: usize = 4096;
/// Replayed frames get timestamps this far apart, ending now: distinct, and all before the next live one.
const REPLAY_SPACING: Duration = Duration::from_millis(1);

pub struct Frame {
    pub data: Arc<[u8]>,
    pub keyframe: bool,
    pub captured: Instant,
}

pub struct CaptureConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub initial_bitrate: i32,
    pub crop: Option<Rect>,
}

/// What screencopy.rs captures.
pub struct Job {
    pub output: String,
    /// The part of the output's picture to show, in its pixels.
    pub crop: Crop,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

pub fn recorder() -> Option<PathBuf> {
    let local = crate::push::home_dir().join(".local/share/shedbell/deps/usr/bin/wf-recorder");
    [PathBuf::from("/usr/bin/wf-recorder"), local]
        .into_iter()
        .find(|p| p.is_file())
}

pub enum Capture {
    Own(Arc<Shared>),
    Recorder(Recorder),
}

pub struct Recorder {
    child: Child,
    reader: Option<std::thread::JoinHandle<()>>,
    epoch: Instant,
    last_frame_ms: Arc<AtomicU64>,
}

impl Capture {
    pub fn encoder_hung(&self) -> Option<Duration> {
        let (epoch, alive_ms) = match self {
            Capture::Own(shared) => (shared.epoch, &shared.alive_ms),
            Capture::Recorder(r) => (r.epoch, &*r.last_frame_ms),
        };
        let elapsed = epoch.elapsed().saturating_sub(Duration::from_millis(alive_ms.load(Relaxed)));
        (elapsed > Duration::from_secs(3)).then_some(elapsed)
    }

    /// Hyprland capture always shows the desktop region, so nothing ever needs retargeting.
    pub fn retarget(&self) -> impl FnOnce(&Filter, Option<Rect>) -> Result<(), String> + Send + 'static {
        |_, _| Err("capture is recorded by region".to_string())
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        // The thread notices within a few ms. Not waited for: a hung driver would hang the session.
        if let Capture::Own(shared) = self {
            shared.stop.store(true, Relaxed);
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        // Only the recorder launched for this capture is stopped. Never pkill another recording.
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

pub fn start(
    filter: &Filter,
    config: &CaptureConfig,
    stats: Arc<Stats>,
    frames: UnboundedSender<Frame>,
) -> Result<Capture, Box<dyn Error + Send + Sync>> {
    match crate::window::wake_display(&filter.output) {
        Ok(true) => {
            println!("[capture] display was asleep; woke it");
            // The monitor needs a moment to come back before Hyprland renders frames again.
            std::thread::sleep(Duration::from_millis(500));
        }
        Ok(false) => {}
        Err(e) => eprintln!("[capture] cannot wake the display: {e}"),
    }
    if stats.hardware_failures.load(Relaxed) == 0 && crate::net::flag("own_capture", true) {
        match start_own(filter, config, stats.clone(), frames.clone()) {
            Ok(capture) => return Ok(capture),
            Err(e) => eprintln!("[capture] cannot capture directly ({e}); using wf-recorder"),
        }
    }
    if !stats.software_encoder.load(Relaxed) {
        match start_encoder(filter, config, stats.clone(), frames.clone(), false) {
            Ok(capture) => return Ok(capture),
            Err(e) => {
                eprintln!("[encode] VAAPI unavailable ({e}); falling back to software H.264");
                note_hardware_failure(&stats);
                let dir = crate::push::config_dir();
                let _ = std::fs::rename(
                    dir.join("capture.log"),
                    dir.join("capture-vaapi-failure.log"),
                );
            }
        }
    }
    start_encoder(filter, config, stats, frames, true)
}

fn start_own(
    filter: &Filter,
    config: &CaptureConfig,
    stats: Arc<Stats>,
    frames: UnboundedSender<Frame>,
) -> Result<Capture, String> {
    let shown = config.crop.unwrap_or(filter.frame);
    let pixels = |points: f64| (points * filter.scale).round() as i16;
    let mut crop = Crop {
        x: pixels(shown.x - filter.origin.0),
        y: pixels(shown.y - filter.origin.1),
        width: pixels(shown.width),
        height: pixels(shown.height),
    };
    let (width, height) = video_size(&mut crop, config.width.max(config.height));
    let job = Job { output: filter.output.clone(), crop, width, height, fps: config.fps };
    let shared = Arc::new(Shared { stop: false.into(), alive_ms: 0.into(), changes: 0.into(), epoch: Instant::now() });
    let capture = Capture::Own(shared.clone());
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || crate::screencopy::run(&job, &stats, &frames, &shared, ready_tx));
    ready_rx.recv_timeout(Duration::from_secs(3)).map_err(|_| "no picture from Hyprland")??;
    println!("[encode] GPU H.264 {width}x{height} at up to {} fps", config.fps);
    Ok(capture)
}

/// The video's size for what is shown: pixel for pixel, or smaller in the same shape if a side is
/// longer than `longest`. Video has even sides: an odd last row or column is left out, because
/// scaling to an even size would blur all the others.
fn video_size(crop: &mut Crop, longest: u32) -> (u32, u32) {
    crop.width &= !1;
    crop.height &= !1;
    let (width, height) = (f64::from(crop.width), f64::from(crop.height));
    let by = f64::from(longest) / width.max(height);
    // One pixel over is the row just dropped.
    if width.max(height) <= f64::from(longest) + 1.0 {
        return (crop.width as u32, crop.height as u32);
    }
    let even = |side: f64| ((side * by / 2.0).round() * 2.0).max(2.0) as u32;
    (even(width), even(height))
}

fn start_encoder(
    filter: &Filter,
    config: &CaptureConfig,
    stats: Arc<Stats>,
    frames: UnboundedSender<Frame>,
    software: bool,
) -> Result<Capture, Box<dyn Error + Send + Sync>> {
    let recorder = recorder().ok_or("Install wf-recorder to capture the Hyprland session")?;
    let fps = config.fps.min(RECORDER_FPS);
    let frame = config.crop.unwrap_or(filter.frame);
    let geometry = format!(
        "{},{} {}x{}",
        frame.x.round() as i32,
        frame.y.round() as i32,
        frame.width.round() as u32,
        frame.height.round() as u32
    );
    let dir = crate::push::config_dir();
    std::fs::create_dir_all(&dir)?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(dir.join("capture.log"))?;
    let mut command = Command::new(recorder);
    command.args([
        "-y",
        "-D",
        "-o",
        &filter.output,
        "-g",
        &geometry,
        "-r",
        &fps.to_string(),
        "-m",
        "h264",
        "-f",
        "pipe:1",
    ]);
    let width = config.width.max(2);
    let height = config.height.max(2);
    let keyint = fps * KEYFRAME_SECONDS;
    let [average, peak] = [BITRATE_AVERAGE, BITRATE_PEAK].map(|share| (f64::from(config.initial_bitrate) * share) as i32);
    if software {
        let params = format!(
            "aud=1:repeat-headers=1:keyint={}:min-keyint={}:scenecut=0:bframes=0:vbv-maxrate={}:vbv-bufsize={}",
            keyint,
            keyint,
            peak / 1000,
            peak / 1000
        );
        command.args([
            "-c",
            "libx264",
            "-x",
            "yuv420p",
            "-p",
            "preset=ultrafast",
            "-p",
            "tune=zerolatency",
            "-p",
            &format!("x264-params={params}"),
            "-F",
            &format!("scale={width}:{height}"),
        ]);
    } else {
        // wf-recorder selects the compositor's render device and imports its DMA-BUF surfaces.
        // NV12 conversion and scaling happen on the GPU; no B frames or extra async queue.
        // Its codec framerate is unset, so automatic level selection can advertise a 30-fps
        // level. Cover the actual macroblock rate, including taller/square window captures.
        let macroblocks = width.div_ceil(16) * height.div_ceil(16);
        let level = if macroblocks <= 8704 && macroblocks * fps <= 522_240 {
            "4.2"
        } else {
            "5.1"
        };
        command.args([
            "-c",
            "h264_vaapi",
            "-F",
            &format!("scale_vaapi=w={width}:h={height}:format=nv12"),
            "-p",
            "aud=1",
            "-p",
            "profile=constrained_baseline",
            "-p",
            &format!("level={level}"),
            "-p",
            "bf=0",
            "-p",
            "async_depth=1",
            "-p",
            &format!("g={keyint}"),
            "-p",
            "rc_mode=VBR",
            "-p",
            &format!("b={average}"),
            "-p",
            &format!("maxrate={peak}"),
            "-p",
            &format!("bufsize={peak}"),
        ]);
    }
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::from(log))
        .spawn()?;
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("wf-recorder did not open its output pipe".into());
    };
    stats.software_encoder.store(software, Relaxed);
    let epoch = Instant::now();
    let last_frame_ms = Arc::new(AtomicU64::new(0));
    let heartbeat = last_frame_ms.clone();
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
    let reader = std::thread::spawn(move || {
        let fd = stdout.as_raw_fd();
        let mut ready = Some(ready_tx);
        let mut parser = AccessUnits::default();
        let mut chunk = [0_u8; 32768];
        let mut group: Vec<Arc<[u8]>> = Vec::new();
        let mut last_replay: Option<Instant> = None;
        let mut deliver = |data: Vec<u8>| -> bool {
            let captured = Instant::now();
            let keyframe = nal_positions(&data).any(|(_, kind)| kind == 5);
            heartbeat.store(epoch.elapsed().as_millis() as u64, Relaxed);
            stats.record_frame(data.len(), keyframe, 0, 0);
            let data: Arc<[u8]> = data.into();
            if keyframe {
                group.clear();
            }
            group.push(data.clone());
            let replay = stats.force_keyframe.swap(false, Relaxed)
                && last_replay.is_none_or(|t| t.elapsed() >= REPLAY_EVERY)
                && group.iter().map(|f| f.len()).sum::<usize>() <= REPLAY_MAX_BYTES;
            let sent = if replay {
                last_replay = Some(Instant::now());
                replayed(&group, captured).all(|frame| frames.send(frame).is_ok())
            } else {
                frames.send(Frame { data, keyframe, captured }).is_ok()
            };
            if let Some(ready) = ready.take() {
                let _ = ready.send(());
            }
            sent
        };
        loop {
            // The next frame's delimiter would prove this one complete, 16 ms late at 60 fps.
            if parser.complete() && !readable(fd, FRAME_QUIET_MS) {
                if !deliver(std::mem::take(&mut parser.bytes)) {
                    return;
                }
                continue;
            }
            let n = match stdout.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    eprintln!("[capture] recorder pipe: {e}");
                    break;
                }
            };
            parser.bytes.extend_from_slice(&chunk[..n]);
            if parser.bytes.len() > 16 * 1024 * 1024 {
                eprintln!("[capture] recorder produced no access-unit boundaries");
                break;
            }
            while let Some(data) = parser.next() {
                if !deliver(data) {
                    return;
                }
            }
        }
    });
    let capture = Capture::Recorder(Recorder { child, reader: Some(reader), epoch, last_frame_ms });
    ready_rx
        .recv_timeout(Duration::from_secs(8))
        .map_err(|e| format!("No video from wf-recorder ({e}); see ~/.shedbell/capture.log"))?;
    println!(
        "[encode] {} H.264 {width}x{height} at {} fps",
        if software { "software" } else { "VAAPI" },
        fps
    );
    Ok(capture)
}

/// Whether `fd` has data within `timeout_ms`.
fn readable(fd: RawFd, timeout_ms: i32) -> bool {
    let mut pipe = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    // SAFETY: one valid pollfd for the duration of the call.
    unsafe { libc::poll(&raw mut pipe, 1, timeout_ms) != 0 }
}

/// `group` as frames ending at `now`; only its first is a keyframe.
fn replayed(group: &[Arc<[u8]>], now: Instant) -> impl Iterator<Item = Frame> + '_ {
    let last = group.len().saturating_sub(1);
    group.iter().enumerate().map(move |(i, data)| Frame {
        data: data.clone(),
        keyframe: i == 0,
        captured: now.checked_sub(REPLAY_SPACING * (last - i) as u32).unwrap_or(now),
    })
}

pub fn note_hardware_failure(stats: &Stats) -> bool {
    if !stats.software_encoder.swap(true, Relaxed) {
        stats.hardware_failures.fetch_add(1, Relaxed);
    }
    stats.encoder_restarts.fetch_add(1, Relaxed);
    true
}

#[derive(Default)]
struct AccessUnits {
    bytes: Vec<u8>,
}

impl AccessUnits {
    fn next(&mut self) -> Option<Vec<u8>> {
        let boundary = nal_positions(&self.bytes)
            .filter(|(_, kind)| *kind == 9)
            .nth(1)?
            .0;
        Some(self.bytes.drain(..boundary).collect())
    }

    /// Whether the buffer holds one delimited frame with a slice, and isn't cut at a write boundary.
    fn complete(&self) -> bool {
        self.bytes.len() % WRITE_BLOCK != 0
            && nal_positions(&self.bytes).next().is_some_and(|(at, kind)| at == 0 && kind == 9)
            && nal_positions(&self.bytes).any(|(_, kind)| matches!(kind, 1 | 5))
    }
}

/// Recognizes three- and four-byte Annex B start codes, including a code split across pipe reads.
fn nal_positions(bytes: &[u8]) -> impl Iterator<Item = (usize, u8)> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        while at + 3 < bytes.len() {
            let here = at;
            let prefix = if bytes[at..].starts_with(&[0, 0, 0, 1]) {
                4
            } else if bytes[at..].starts_with(&[0, 0, 1]) {
                3
            } else {
                at += 1;
                continue;
            };
            if at + prefix >= bytes.len() {
                return None;
            }
            at += prefix + 1;
            return Some((here, bytes[here + prefix] & 0x1f));
        }
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_is_complete_with_delimiter_and_slice() {
        let mut parser = AccessUnits::default();
        parser.bytes = vec![0, 0, 0, 1, 9, 0xf0, 0, 0, 1, 7, 42];
        assert!(!parser.complete());
        parser.bytes.extend_from_slice(&[0, 0, 1, 5, 99, 1]);
        assert!(parser.complete());
        parser.bytes = vec![0, 0, 1, 5, 99, 1];
        assert!(!parser.complete(), "the rest of a frame, without its delimiter");
        parser.bytes = [[0, 0, 0, 1, 9, 0xf0, 0, 0, 1, 5].as_slice(), &[7; 4086]].concat();
        assert!(!parser.complete(), "ends exactly on a write block");
    }

    #[test]
    fn video_keeps_the_shape_and_the_pixels() {
        let crop = |width, height| Crop { x: 0, y: 0, width, height };
        let mut odd = crop(1251, 2430);
        assert_eq!(video_size(&mut odd, 2430), (1250, 2430));
        assert_eq!((odd.width, odd.height), (1250, 2430), "cut, not scaled");
        // The window turned out wider than the session thought.
        assert_eq!(video_size(&mut crop(1500, 2340), 2340), (1500, 2340));
        assert_eq!(video_size(&mut crop(3840, 2160), 2880), (2880, 1620));
    }

    #[test]
    fn replay_starts_on_the_keyframe_with_rising_timestamps() {
        let group: Vec<Arc<[u8]>> = vec![Arc::from([1_u8]), Arc::from([2_u8]), Arc::from([3_u8])];
        let now = Instant::now();
        let frames: Vec<Frame> = replayed(&group, now).collect();
        assert_eq!(frames.iter().map(|f| f.keyframe).collect::<Vec<_>>(), [true, false, false]);
        assert_eq!(frames.iter().map(|f| f.data[0]).collect::<Vec<_>>(), [1, 2, 3]);
        assert!(frames[0].captured < frames[1].captured && frames[1].captured < frames[2].captured);
        assert_eq!(frames[2].captured, now);
    }

    #[test]
    fn pipe_boundaries_do_not_split_slices_or_drop_parameter_sets() {
        let first = [
            0, 0, 0, 1, 9, 0xf0, 0, 0, 0, 1, 7, 42, 0, 0, 1, 8, 17, 0, 0, 1, 5, 99, 0, 0, 1, 5, 100,
        ];
        let second = [0, 0, 0, 1, 9, 0xf0, 0, 0, 1, 1, 88];
        let mut parser = AccessUnits::default();
        parser.bytes.extend_from_slice(&first);
        parser.bytes.extend_from_slice(&second[..3]);
        assert!(parser.next().is_none());
        parser.bytes.extend_from_slice(&second[3..]);
        let frame = parser.next().unwrap();
        assert_eq!(frame, first);
        assert_eq!(
            nal_positions(&frame)
                .map(|(_, kind)| kind)
                .collect::<Vec<_>>(),
            [9, 7, 8, 5, 5]
        );
        assert_eq!(parser.bytes, second);
    }
}
