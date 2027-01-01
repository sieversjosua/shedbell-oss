//! Captures an output straight from Hyprland into GPU surfaces and encodes them, without another
//! program in between. The compositor hands over a frame only when something changed, right after
//! drawing it; from there to the finished H.264 frame it is a few milliseconds.

use std::collections::HashMap;
use std::os::fd::{AsFd, AsRawFd};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::SyncSender;
use std::time::{Duration, Instant};

use tokio::sync::mpsc::UnboundedSender;
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_image_capture_source_v1::ExtImageCaptureSourceV1,
    ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
    ext_image_copy_capture_manager_v1::{ExtImageCopyCaptureManagerV1, Options},
    ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1::{self, ZwpLinuxBufferParamsV1},
    zwp_linux_dmabuf_v1::{self, ZwpLinuxDmabufV1},
};

use crate::sharpness::{Sharpness, Verdict};
use crate::vaapi::{Crop, Encoder, Surface};
use crate::capture::{self, Frame, Job};
use crate::stats::Stats;

/// `DRM_FORMAT_XRGB8888` and `DRM_FORMAT_ARGB8888`: the same bytes, with or without a use for the fourth.
const XR24: u32 = 0x3432_5258;
const AR24: u32 = 0x3432_5241;
/// One being drawn into while the other is encoded.
const BUFFERS: usize = 2;
/// How often the thread looks for a keyframe request or the end of the session while nothing changes.
const LOOK: Duration = Duration::from_millis(8);
/// A picture that didn't change for this long gets sharpened, a step per interval.
const STILL: Duration = Duration::from_millis(9);
/// A still picture is sent again this often (a few dozen bytes): a frame lost at the end of a change
/// shows only when another one follows.
const HEARTBEAT: Duration = Duration::from_millis(100);
/// Before the first estimate of the link.
const ASSUMED_BITRATE: u64 = 12_000_000;
/// The next frame waits (and gives way to a newer one) until the link has at most this much left of
/// the ones before: a queue there would delay everything after it.
const BACKLOG: Duration = Duration::from_millis(8);

#[derive(Default)]
struct State {
    outputs: HashMap<u32, (wl_output::WlOutput, Option<String>)>,
    size: (u32, u32),
    /// The GPU Hyprland draws with, as a device number.
    device: u64,
    format: u32,
    modifiers: Vec<u64>,
    /// The session told everything about the buffers it wants.
    described: bool,
    stopped: bool,
    ready: bool,
    failed: bool,
    damage: Vec<[i32; 4]>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(state: &mut Self, registry: &wl_registry::WlRegistry, event: wl_registry::Event, (): &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_registry::Event::Global { name, interface, version } = event {
            if interface == wl_output::WlOutput::interface().name {
                let output = registry.bind(name, version.min(4), qh, name);
                state.outputs.insert(name, (output, None));
            }
        }
    }
}

impl Dispatch<wl_output::WlOutput, u32> for State {
    fn event(state: &mut Self, _: &wl_output::WlOutput, event: wl_output::Event, id: &u32, _: &Connection, _: &QueueHandle<Self>) {
        if let (wl_output::Event::Name { name }, Some(output)) = (event, state.outputs.get_mut(id)) {
            output.1 = Some(name);
        }
    }
}

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for State {
    fn event(state: &mut Self, _: &ExtImageCopyCaptureSessionV1, event: ext_image_copy_capture_session_v1::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {
        use ext_image_copy_capture_session_v1::Event;
        // The first event after a full description starts a new one.
        if state.described && !matches!(event, Event::Stopped) {
            state.described = false;
            state.modifiers.clear();
        }
        match event {
            Event::BufferSize { width, height } => state.size = (width, height),
            Event::DmabufFormat { format: format @ (XR24 | AR24), modifiers } => {
                state.format = format;
                state.modifiers = modifiers.chunks_exact(8).map(|m| u64::from_ne_bytes(m.try_into().expect("8 bytes"))).collect();
            }
            Event::DmabufDevice { device } => {
                state.device = device.try_into().map(u64::from_ne_bytes).unwrap_or_default();
            }
            Event::Done => state.described = true,
            Event::Stopped => state.stopped = true,
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for State {
    fn event(state: &mut Self, _: &ExtImageCopyCaptureFrameV1, event: ext_image_copy_capture_frame_v1::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {
        use ext_image_copy_capture_frame_v1::{Event, FailureReason};
        match event {
            Event::Damage { x, y, width, height } => state.damage.push([x, y, width, height]),
            Event::Ready => state.ready = true,
            Event::Failed { reason } => {
                state.failed = true;
                state.stopped |= matches!(reason, WEnum::Value(FailureReason::Stopped));
            }
            _ => {}
        }
    }
}

impl Dispatch<ZwpLinuxDmabufV1, ()> for State {
    fn event(_: &mut Self, _: &ZwpLinuxDmabufV1, _: zwp_linux_dmabuf_v1::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ZwpLinuxBufferParamsV1, ()> for State {
    fn event(_: &mut Self, _: &ZwpLinuxBufferParamsV1, _: zwp_linux_buffer_params_v1::Event, (): &(), _: &Connection, _: &QueueHandle<Self>) {}
}
delegate_noop!(State: ignore wl_buffer::WlBuffer);
delegate_noop!(State: ExtImageCaptureSourceV1);
delegate_noop!(State: ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(State: ExtImageCopyCaptureManagerV1);

/// The compositor's side: a stream of frames of one output.
struct Screen {
    queue: EventQueue<State>,
    qh: QueueHandle<State>,
    state: State,
    dmabuf: ZwpLinuxDmabufV1,
    session: ExtImageCopyCaptureSessionV1,
    buffers: Vec<(Surface, wl_buffer::WlBuffer)>,
    /// The frame asked for and the buffer it goes into.
    pending: Option<(ExtImageCopyCaptureFrameV1, usize)>,
}

impl Screen {
    fn open(output: &str) -> Result<Self, String> {
        let connection = Connection::connect_to_env().map_err(|e| e.to_string())?;
        let mut queue = connection.new_event_queue::<State>();
        let qh = queue.handle();
        let (globals, _) = wayland_client::globals::registry_queue_init::<Globals>(&connection).map_err(|e| e.to_string())?;
        let _registry = connection.display().get_registry(&qh, ());
        let sources: ExtOutputImageCaptureSourceManagerV1 = globals.bind(&qh, 1..=1, ()).map_err(|e| e.to_string())?;
        let captures: ExtImageCopyCaptureManagerV1 = globals.bind(&qh, 1..=1, ()).map_err(|e| e.to_string())?;
        let dmabuf: ZwpLinuxDmabufV1 = globals.bind(&qh, 3..=4, ()).map_err(|e| e.to_string())?;
        let mut state = State::default();
        for _ in 0..2 {
            queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
        }
        let shown = state.outputs.values().find(|(_, name)| name.as_deref() == Some(output)).ok_or("the monitor is gone")?;
        let source = sources.create_source(&shown.0, &qh, ());
        // The phone draws its own pointer; a captured one would lag behind it and show twice.
        // Hyprland still shows one it drew itself (see `show_pointer`).
        let session = captures.create_session(&source, Options::empty(), &qh, ());
        source.destroy();
        queue.roundtrip(&mut state).map_err(|e| e.to_string())?;
        Ok(Self { queue, qh, state, dmabuf, session, buffers: Vec::new(), pending: None })
    }

    /// Makes the buffers the session described last.
    fn make_buffers(&mut self, encoder: &mut Encoder) -> Result<(), String> {
        self.free_buffers(encoder);
        let (width, height) = self.state.size;
        if !self.state.described || self.state.modifiers.is_empty() {
            return Err("the compositor offers no GPU buffers".into());
        }
        for _ in 0..BUFFERS {
            let surface = encoder.surface(width, height, &self.state.modifiers)?;
            let params = self.dmabuf.create_params(&self.qh, ());
            params.add(surface.fd.as_fd(), 0, surface.offset, surface.pitch, (surface.modifier >> 32) as u32, surface.modifier as u32);
            let buffer = params.create_immed(width as i32, height as i32, self.state.format, zwp_linux_buffer_params_v1::Flags::empty(), &self.qh, ());
            params.destroy();
            self.buffers.push((surface, buffer));
        }
        Ok(())
    }

    fn free_buffers(&mut self, encoder: &mut Encoder) {
        if let Some((frame, _)) = self.pending.take() {
            frame.destroy();
        }
        for (surface, buffer) in self.buffers.drain(..) {
            buffer.destroy();
            encoder.free(surface);
        }
    }

    /// Asks for the next change, drawn into a buffer other than `held` (still to be encoded).
    fn ask(&mut self, held: Option<usize>) {
        let next = (0..self.buffers.len()).find(|i| Some(*i) != held).unwrap_or(0);
        let frame = self.session.create_frame(&self.qh, ());
        frame.attach_buffer(&self.buffers[next].1);
        let (width, height) = self.state.size;
        // The buffer holds an older picture: all of it is out of date.
        frame.damage_buffer(0, 0, width as i32, height as i32);
        frame.capture();
        (self.state.ready, self.state.failed) = (false, false);
        self.pending = Some((frame, next));
        let _ = self.queue.flush();
    }

    /// Handles the compositor's events for at most `wait`.
    fn pump(&mut self, wait: Duration) -> Result<(), String> {
        let gone = |e: &dyn std::fmt::Display| format!("Hyprland: {e}");
        if self.queue.dispatch_pending(&mut self.state).map_err(|e| gone(&e))? > 0 {
            return Ok(());
        }
        self.queue.flush().map_err(|e| gone(&e))?;
        let Some(guard) = self.queue.prepare_read() else { return Ok(()) };
        let mut poll = libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
        let wait = libc::timespec { tv_sec: 0, tv_nsec: wait.as_nanos() as libc::c_long };
        // SAFETY: one valid pollfd for the duration of the call.
        if unsafe { libc::ppoll(&raw mut poll, 1, &raw const wait, std::ptr::null()) } > 0 {
            guard.read().map_err(|e| gone(&e))?;
        }
        self.queue.dispatch_pending(&mut self.state).map_err(|e| gone(&e))?;
        Ok(())
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        if let Some((frame, _)) = self.pending.take() {
            frame.destroy();
        }
        self.session.destroy();
        // Returns once Hyprland has seen everything asked before.
        let _ = self.queue.roundtrip(&mut self.state);
    }
}

/// Only finds the globals; the objects live on the capture's own queue.
struct Globals;

impl Dispatch<wl_registry::WlRegistry, wayland_client::globals::GlobalListContents> for Globals {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &wayland_client::globals::GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

pub struct Shared {
    pub stop: AtomicBool,
    pub alive_ms: AtomicU64,
    /// How often the picture changed so far.
    pub changes: AtomicU64,
    pub epoch: Instant,
}

/// The captures running, with their monitors, and the monitors about to be removed.
#[derive(Default)]
struct Captures {
    running: Vec<(String, Arc<Shared>)>,
    leaving: Vec<String>,
}

static CAPTURES: Mutex<Option<Captures>> = Mutex::new(None);
static ENDED: Condvar = Condvar::new();
/// Longer than a capture takes to start and stop again.
const LET_GO: Duration = Duration::from_secs(2);

fn captures<T>(with: impl FnOnce(&mut Captures) -> T) -> T {
    with(CAPTURES.lock().unwrap_or_else(PoisonError::into_inner).get_or_insert_default())
}

/// A capture in `CAPTURES`, for as long as it may still ask Hyprland for frames.
struct Running(Arc<Shared>);

impl Running {
    fn new(output: &str, shared: &Arc<Shared>) -> Result<Self, String> {
        captures(|all| {
            if all.leaving.iter().any(|name| name == output) {
                return Err("the monitor is going away".to_string());
            }
            all.running.push((output.to_string(), shared.clone()));
            Ok(Self(shared.clone()))
        })
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        captures(|all| all.running.retain(|(_, shared)| !Arc::ptr_eq(shared, &self.0)));
        ENDED.notify_all();
    }
}

/// Runs `remove` once nothing captures the monitor `output` any more. Hyprland 0.56 crashes, and every app
/// with it, when asked for a frame of a monitor it just removed. False if a capture doesn't end.
pub fn without_captures(output: &str, remove: impl FnOnce()) -> bool {
    captures(|all| {
        all.leaving.push(output.to_string());
        all.running.iter().filter(|(on, _)| on == output).for_each(|(_, shared)| shared.stop.store(true, Relaxed));
    });
    let all = CAPTURES.lock().unwrap_or_else(PoisonError::into_inner);
    let busy = |all: &mut Option<Captures>| all.as_ref().is_some_and(|all| all.running.iter().any(|(on, _)| on == output));
    let (all, wait) = ENDED.wait_timeout_while(all, LET_GO, busy).unwrap_or_else(PoisonError::into_inner);
    drop(all);
    let free = !wait.timed_out();
    if free {
        remove();
    }
    captures(|all| {
        if let Some(at) = all.leaving.iter().position(|name| name == output) {
            all.leaving.swap_remove(at);
        }
    });
    free
}

/// Captures until told to stop. `ready` hears about the first frame, or why there is none.
pub fn run(job: &Job, stats: &Arc<Stats>, frames: &UnboundedSender<Frame>, shared: &Arc<Shared>, ready: SyncSender<Result<(), String>>) {
    let mut ready = Some(ready);
    let result = capture(job, stats, frames, shared, &mut ready);
    if let Err(e) = result {
        match ready.take() {
            Some(ready) => drop(ready.send(Err(e))),
            None => {
                eprintln!("[capture] {e}");
                // The watchdog replaces a capture that stopped showing signs of life.
                capture::note_hardware_failure(stats);
            }
        }
    }
}

/// The render node of the GPU with this device number, or the first one.
fn render_node(device: u64) -> Result<String, String> {
    use std::os::unix::fs::MetadataExt;
    let mut nodes: Vec<_> = std::fs::read_dir("/dev/dri")
        .map_err(|e| format!("/dev/dri: {e}"))?
        .flatten()
        .filter(|f| f.file_name().to_string_lossy().starts_with("renderD"))
        .collect();
    nodes.sort_by_key(|f| (f.metadata().map_or(true, |m| m.rdev() != device), f.file_name()));
    nodes.first().map(|f| f.path().to_string_lossy().into_owned()).ok_or("no GPU for video".into())
}

fn touches(damage: &[[i32; 4]], crop: Crop) -> bool {
    let (left, top) = (i32::from(crop.x), i32::from(crop.y));
    let (right, bottom) = (left + i32::from(crop.width), top + i32::from(crop.height));
    damage.is_empty() || damage.iter().any(|&[x, y, w, h]| x < right && y < bottom && x + w > left && y + h > top)
}

fn capture(
    job: &Job,
    stats: &Arc<Stats>,
    frames: &UnboundedSender<Frame>,
    shared: &Arc<Shared>,
    ready: &mut Option<SyncSender<Result<(), String>>>,
) -> Result<(), String> {
    // Declared first, so dropped last: by then Hyprland knows the capture is over.
    let _running = Running::new(&job.output, shared)?;
    let mut screen = Screen::open(&job.output)?;
    let node = render_node(screen.state.device)?;
    let mut encoder = Encoder::open(&node)?;
    encoder.configure(job.width, job.height, job.fps)?;
    screen.make_buffers(&mut encoder)?;
    screen.ask(None);
    if encoder.is_amd() {
        crate::awake::keep(&node, stats, shared);
    }
    let mut sharpness = Sharpness::default();
    let mut started = false;
    // The newest picture not encoded yet: its buffer and when it was drawn.
    let mut waiting: Option<(usize, Instant)> = None;
    let mut last_change = Instant::now();
    let mut last_sent = Instant::now();
    // When the link will have carried everything sent so far.
    let mut link_free = Instant::now();
    while !shared.stop.load(Relaxed) {
        shared.alive_ms.store(shared.epoch.elapsed().as_millis() as u64, Relaxed);
        let backlog = link_free.saturating_duration_since(Instant::now()).saturating_sub(BACKLOG);
        screen.pump(if waiting.is_some() { backlog.min(LOOK) } else { LOOK })?;
        if screen.state.stopped {
            return Err("the monitor went away".into());
        }
        if screen.state.failed {
            // The monitor changed its size or format, and says so right after.
            screen.pump(LOOK)?;
            waiting = None;
            screen.make_buffers(&mut encoder)?;
            screen.ask(None);
            continue;
        }
        let now = Instant::now();
        if screen.state.ready {
            let Some((frame, index)) = screen.pending.take() else { continue };
            frame.destroy();
            let damage = std::mem::take(&mut screen.state.damage);
            if !started || touches(&damage, job.crop) {
                waiting = Some((index, now));
                last_change = now;
                shared.changes.fetch_add(1, Relaxed);
            }
            screen.ask(waiting.map(|(held, _)| held));
        }
        if link_free > now + BACKLOG {
            continue;
        }
        let picture = waiting.take();
        let keyframe = if started { stats.force_keyframe.swap(false, Relaxed) } else { picture.is_some() };
        let qp = if picture.is_some() || keyframe {
            sharpness.changed()
        } else if started && link_free <= now && last_change.elapsed() >= STILL && last_sent.elapsed() >= STILL {
            match sharpness.still() {
                Some(qp) => qp,
                None if last_sent.elapsed() >= HEARTBEAT => sharpness.finest(),
                None => continue,
            }
        } else {
            continue;
        };
        let bitrate = Some(stats.target_bitrate.load(Relaxed)).filter(|b| *b > 0).unwrap_or(ASSUMED_BITRATE);
        let captured = picture.map_or(now, |(_, at)| at);
        let source = picture.map(|(i, _)| (&screen.buffers[i].0, job.crop));
        let encoding = Instant::now();
        let mut data = encoder.encode(source, qp, keyframe)?;
        if let Verdict::Again(qp) = sharpness.judge(data.len(), bitrate, keyframe, false) {
            encoder.undo();
            data = encoder.encode(None, qp, keyframe)?;
            sharpness.judge(data.len(), bitrate, keyframe, true);
        }
        stats.record_frame(data.len(), keyframe, encoding.elapsed().as_micros() as u64, 0);
        link_free = link_free.max(now) + Duration::from_secs_f64(data.len() as f64 * 8.0 / bitrate as f64);
        if shared.stop.load(Relaxed) || frames.send(Frame { data: data.into(), keyframe, captured }).is_err() {
            break;
        }
        last_sent = Instant::now();
        started = true;
        if let Some(ready) = ready.take() {
            let _ = ready.send(Ok(()));
        }
    }
    screen.free_buffers(&mut encoder);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_monitor_goes_only_after_its_captures() {
        let shared = || Arc::new(Shared { stop: false.into(), alive_ms: 0.into(), changes: 0.into(), epoch: Instant::now() });
        let (here, elsewhere) = (shared(), shared());
        let _other = Running::new("test-b", &elsewhere).unwrap();
        let running = Running::new("test-a", &here).unwrap();
        let ended = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn({
            let (here, ended) = (here.clone(), ended.clone());
            move || {
                while !here.stop.load(Relaxed) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert!(Running::new("test-a", &here).is_err(), "no new capture meanwhile");
                std::thread::sleep(Duration::from_millis(20));
                ended.store(true, Relaxed);
                drop(running);
            }
        });
        let mut removed = false;
        assert!(without_captures("test-a", || removed = ended.load(Relaxed)));
        assert!(removed, "after the capture ended");
        assert!(!elsewhere.stop.load(Relaxed), "other monitors keep theirs");
        thread.join().unwrap();
        assert!(Running::new("test-a", &here).is_ok(), "the next one of that name can be captured");
    }
}
