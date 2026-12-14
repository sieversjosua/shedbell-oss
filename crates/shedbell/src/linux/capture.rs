//! wf-recorder captures a Hyprland desktop region directly into VAAPI surfaces and H.264.
//! Software encoding takes over for the rest of a session if hardware startup or capture fails.

use std::error::Error;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;

use crate::stats::Stats;
use crate::window::{Filter, Rect};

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

pub fn recorder() -> Option<PathBuf> {
    let local = crate::push::config_dir()
        .parent()?
        .join(".local/share/shedbell/deps/usr/bin/wf-recorder");
    [PathBuf::from("/usr/bin/wf-recorder"), local]
        .into_iter()
        .find(|p| p.is_file())
}

pub struct Capture {
    child: Child,
    reader: Option<std::thread::JoinHandle<()>>,
    epoch: Instant,
    last_frame_ms: Arc<AtomicU64>,
}

impl Capture {
    pub fn encoder_hung(&self) -> Option<Duration> {
        let elapsed = self
            .epoch
            .elapsed()
            .saturating_sub(Duration::from_millis(self.last_frame_ms.load(Relaxed)));
        (elapsed > Duration::from_secs(3)).then_some(elapsed)
    }

    /// Hyprland capture always shows the desktop region, so nothing ever needs retargeting.
    pub fn retarget(&self) -> impl FnOnce(&Filter, Option<Rect>) -> Result<(), String> + Send + 'static {
        |_, _| Err("capture is recorded by region".to_string())
    }
}

impl Drop for Capture {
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

fn start_encoder(
    filter: &Filter,
    config: &CaptureConfig,
    stats: Arc<Stats>,
    frames: UnboundedSender<Frame>,
    software: bool,
) -> Result<Capture, Box<dyn Error + Send + Sync>> {
    let recorder = recorder().ok_or("Install wf-recorder to capture the Hyprland session")?;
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
        &config.fps.to_string(),
        "-m",
        "h264",
        "-f",
        "pipe:1",
    ]);
    let width = config.width.max(2);
    let height = config.height.max(2);
    if software {
        let params = format!(
            "aud=1:repeat-headers=1:keyint={}:min-keyint={}:scenecut=0:bframes=0:vbv-maxrate={}:vbv-bufsize={}",
            config.fps,
            config.fps,
            config.initial_bitrate / 1000,
            config.initial_bitrate / 1000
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
        let level = if macroblocks <= 8704 && macroblocks * config.fps <= 522_240 {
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
            &format!("g={}", config.fps),
            "-p",
            "rc_mode=VBR",
            "-p",
            &format!("b={}", config.initial_bitrate),
            "-p",
            &format!("maxrate={}", config.initial_bitrate),
            "-p",
            &format!("bufsize={}", config.initial_bitrate),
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
        let mut ready = Some(ready_tx);
        let mut parser = AccessUnits::default();
        let mut chunk = [0_u8; 32768];
        loop {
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
                let captured = Instant::now();
                let keyframe = nal_positions(&data).any(|(_, kind)| kind == 5);
                heartbeat.store(epoch.elapsed().as_millis() as u64, Relaxed);
                stats.record_frame(data.len(), keyframe, 0, 0);
                if frames
                    .send(Frame {
                        data: data.into(),
                        keyframe,
                        captured,
                    })
                    .is_err()
                {
                    return;
                }
                if let Some(ready) = ready.take() {
                    let _ = ready.send(());
                }
            }
        }
    });
    let capture = Capture {
        child,
        reader: Some(reader),
        epoch,
        last_frame_ms,
    };
    ready_rx
        .recv_timeout(Duration::from_secs(8))
        .map_err(|e| format!("No video from wf-recorder ({e}); see ~/.shedbell/capture.log"))?;
    println!(
        "[encode] {} H.264 {width}x{height} at {} fps",
        if software { "software" } else { "VAAPI" },
        config.fps
    );
    Ok(capture)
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
