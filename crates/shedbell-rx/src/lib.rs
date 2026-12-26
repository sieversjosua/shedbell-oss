//! Receive side of a Shedbell session, linked into the iOS app as a static library.
//!
//! str0m handles ICE/DTLS/SRTP, H.264 depacketization and the `input` data channel. Swift receives
//! complete Annex B access units and sends input as JSON. See `include/shedbell_rx.h` and
//! `docs/protocol.md`.

mod echo;

use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char, c_void};
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::channel::ChannelId;
use str0m::format::CodecExtra;
use str0m::media::{Direction, KeyframeRequestKind, MediaKind, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};

use echo::Echo;

const PLI_INTERVAL: Duration = Duration::from_millis(500);
/// A frame the shed sent is lost, not late, once no video arrived for this long after a dropout.
const VIDEO_PAUSE: Duration = Duration::from_millis(500);
/// The same without a dropout. The next change usually gets a single lost packet repaired, while a
/// keyframe is many packets that all have to make it through the same bad link.
const LONG_VIDEO_PAUSE: Duration = Duration::from_secs(2);
/// Hearing nothing for this long is a dropout: the shed sends something every 30 ms.
const DROPOUT: Duration = Duration::from_millis(200);
/// Uplink keep-alive on the `tick` channel; the shed sends its own every 30 ms when no video flows.
/// Together they stop both Wi-Fi radios from dozing between frames on static pages.
const PING_INTERVAL: Duration = Duration::from_millis(250);
/// How long the shed may stay unreachable before the session is reported as over.
const ICE_GRACE: Duration = Duration::from_secs(15);
/// Video or a keep-alive arrives every 30 ms, so silence is news long before ICE notices (which
/// takes some 20 s): after QUIET_AFTER the app stops claiming to be live, after SILENCE_LIMIT the
/// session is over and the app connects anew.
const QUIET_AFTER: Duration = Duration::from_millis(1200);
const SILENCE_LIMIT: Duration = Duration::from_secs(5);
/// How long setup may take before the first connect. Without it a path that never opens (UDP
/// blocked, the shed's stream never started) leaves the phone on "Connecting" forever.
const CONNECT_DEADLINE: Duration = Duration::from_secs(15);
/// `SO_NET_SERVICE_TYPE` = interactive video (<sys/socket.h>), the BSD form of `.interactiveVideo`.
const SO_NET_SERVICE_TYPE: libc::c_int = 0x1116;
const NET_SERVICE_TYPE_VI: libc::c_int = 3;
/// Clicks and letters are sent again this long after the first time (see echo.rs).
const INPUT_AGAIN: &[Duration] = &[Duration::from_millis(6), Duration::from_millis(30)];
const MAX_WAIT: Duration = Duration::from_millis(100);
/// Messages from the shed on `input` longer than this are dropped (they are tiny JSON notes).
const MAX_MESSAGE: usize = 4096;

pub const SB_STATE_CONNECTED: i32 = 1;
pub const SB_STATE_INPUT_READY: i32 = 2;
pub const SB_STATE_DISCONNECTED: i32 = 3;
/// A JSON message from the shed on the `input` channel (e.g. `{"t":"clipboard","len":46}`);
/// `detail` is the JSON text.
pub const SB_STATE_MESSAGE: i32 = 4;
/// Nothing has arrived from the shed for a moment; what the app shows is old.
pub const SB_STATE_QUIET: i32 = 5;
/// The shed is back after `SB_STATE_QUIET`.
pub const SB_STATE_HEARD: i32 = 6;

/// `rtp_ms`: sender capture clock in ms (arbitrary origin). `received_ms`: local wall clock when the
/// frame's first packet arrived.
pub type FrameCallback = extern "C" fn(
    ctx: *mut c_void,
    data: *const u8,
    len: usize,
    keyframe: bool,
    rtp_ms: f64,
    received_ms: f64,
);
pub type StateCallback = extern "C" fn(ctx: *mut c_void, state: i32, detail: *const c_char);

struct Callbacks {
    ctx: *mut c_void,
    on_frame: FrameCallback,
    on_state: StateCallback,
}

// SAFETY: the caller guarantees `ctx` stays valid until `sb_client_free` returns and that the
// callbacks may run on the receive thread.
unsafe impl Send for Callbacks {}

impl Callbacks {
    fn state(&self, state: i32, detail: &str) {
        let detail = CString::new(detail).unwrap_or_default();
        (self.on_state)(self.ctx, state, detail.as_ptr());
    }
}

/// State shared between the FFI caller and the receive thread.
struct Shared {
    outbox: Mutex<VecDeque<String>>,
    stop: AtomicBool,
    /// Sends one byte to the media socket to wake the receive thread (new input or stop).
    waker: UdpSocket,
    wake_target: SocketAddr,
}

impl Shared {
    fn wake(&self) {
        let _ = self.waker.send_to(&[0], self.wake_target);
    }
}

struct Setup {
    rtc: Rtc,
    socket: UdpSocket,
    pending: SdpPendingOffer,
    mid: Mid,
    channel: ChannelId,
    callbacks: Callbacks,
}

pub struct SbClient {
    setup: Option<Setup>,
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

/// Creates a client for the shed at `server_host` (tailnet IP or MagicDNS name) and writes the SDP
/// offer JSON to `offer_out` (free with `sb_string_free`). Returns null on failure.
///
/// # Safety
/// `server_host` must be a valid C string, `offer_out` writable, and `ctx` valid until
/// `sb_client_free` returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sb_client_new(
    server_host: *const c_char,
    ctx: *mut c_void,
    on_frame: FrameCallback,
    on_state: StateCallback,
    offer_out: *mut *mut c_char,
) -> *mut SbClient {
    static CRYPTO: Once = Once::new();
    CRYPTO.call_once(|| str0m::crypto::from_feature_flags().install_process_default());

    let callbacks = Callbacks { ctx, on_frame, on_state };
    let host = unsafe { CStr::from_ptr(server_host) }.to_string_lossy().into_owned();
    match create(&host, callbacks) {
        Ok((setup, shared, offer)) => {
            // serde_json escapes NUL, so the offer is always a valid C string.
            unsafe { *offer_out = CString::new(offer).unwrap_or_default().into_raw() };
            Box::into_raw(Box::new(SbClient { setup: Some(setup), shared, thread: None }))
        }
        Err((callbacks, e)) => {
            callbacks.state(SB_STATE_DISCONNECTED, &format!("setup failed: {e}"));
            std::ptr::null_mut()
        }
    }
}

type Created = (Setup, Arc<Shared>, String);

fn create(host: &str, callbacks: Callbacks) -> Result<Created, (Callbacks, String)> {
    match try_create(host) {
        Ok((rtc, socket, pending, mid, channel, shared, offer)) => {
            Ok((Setup { rtc, socket, pending, mid, channel, callbacks }, shared, offer))
        }
        Err(e) => Err((callbacks, e)),
    }
}

#[allow(clippy::type_complexity)]
fn try_create(
    host: &str,
) -> Result<(Rtc, UdpSocket, SdpPendingOffer, Mid, ChannelId, Arc<Shared>, String), String> {
    let server_ip: IpAddr = (host, 9)
        .to_socket_addrs()
        .map_err(|e| format!("resolve {host}: {e}"))?
        .map(|a| a.ip())
        .find(IpAddr::is_ipv4)
        .ok_or_else(|| format!("no IPv4 address for {host}"))?;
    // Ask the routing table which local address reaches the shed (the tailnet address via the VPN).
    let probe = UdpSocket::bind(("0.0.0.0", 0)).map_err(|e| e.to_string())?;
    probe.connect((server_ip, 9)).map_err(|e| e.to_string())?;
    let local_ip = probe.local_addr().map_err(|e| e.to_string())?.ip();
    let socket = UdpSocket::bind((local_ip, 0)).map_err(|e| e.to_string())?;
    mark_interactive_video(&socket);
    let local = socket.local_addr().map_err(|e| e.to_string())?;
    let waker = UdpSocket::bind((local_ip, 0)).map_err(|e| e.to_string())?;

    // SNAP skips SCTP's own handshake, so input works two round trips sooner. Sheds answer it by
    // themselves; one that doesn't gets the usual handshake.
    let mut rtc = RtcConfig::new().clear_codecs().enable_h264(true).set_snap_enabled(true).build(Instant::now());
    rtc.add_local_candidate(Candidate::host(local, "udp").map_err(|e| e.to_string())?);
    let mut change = rtc.sdp_api();
    let mid = change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
    let channel = change.add_channel("input".into());
    // Unordered, no retransmits: a late keep-alive is worthless.
    change.add_channel_with_config(str0m::channel::ChannelConfig {
        label: "tick".into(),
        ordered: false,
        reliability: str0m::channel::Reliability::MaxRetransmits { retransmits: 0 },
        ..Default::default()
    });
    let (offer, pending) = change.apply().ok_or("empty offer")?;
    let offer = serde_json::to_string(&offer).map_err(|e| e.to_string())?;

    let shared = Arc::new(Shared {
        outbox: Mutex::new(VecDeque::new()),
        stop: AtomicBool::new(false),
        waker,
        wake_target: local,
    });
    Ok((rtc, socket, pending, mid, channel, shared, offer))
}

/// Applies the shed's SDP answer and starts the receive thread. Returns false on failure.
///
/// # Safety
/// `client` must come from `sb_client_new`; `answer_json` must be a valid C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sb_client_start(client: *mut SbClient, answer_json: *const c_char) -> bool {
    let client = unsafe { &mut *client };
    let Some(Setup { mut rtc, socket, pending, mid, channel, callbacks }) = client.setup.take() else {
        return false;
    };
    let answer = unsafe { CStr::from_ptr(answer_json) }.to_string_lossy();
    let answer: SdpAnswer = match serde_json::from_str(&answer) {
        Ok(a) => a,
        Err(e) => {
            callbacks.state(SB_STATE_DISCONNECTED, &format!("bad answer: {e}"));
            return false;
        }
    };
    if let Err(e) = rtc.sdp_api().accept_answer(pending, answer) {
        callbacks.state(SB_STATE_DISCONNECTED, &format!("answer rejected: {e}"));
        return false;
    }
    let shared = client.shared.clone();
    client.thread = Some(std::thread::spawn(move || {
        let detail = match run(rtc, socket, mid, channel, &callbacks, &shared) {
            Ok(()) => "closed".to_string(),
            Err(e) => e,
        };
        callbacks.state(SB_STATE_DISCONNECTED, &detail);
    }));
    true
}

/// Queues one input message (JSON text, see protocol.md) for the `input` data channel.
/// Messages queued before the channel opens are sent once it does.
///
/// # Safety
/// `client` must come from `sb_client_new`; `json` must be a valid C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sb_client_send_input(client: *mut SbClient, json: *const c_char) -> bool {
    let client = unsafe { &*client };
    let message = unsafe { CStr::from_ptr(json) }.to_string_lossy().into_owned();
    let Ok(mut outbox) = client.shared.outbox.lock() else { return false };
    outbox.push_back(message);
    drop(outbox);
    client.shared.wake();
    true
}

fn run(
    mut rtc: Rtc,
    socket: UdpSocket,
    mid: Mid,
    channel: ChannelId,
    cb: &Callbacks,
    shared: &Shared,
) -> Result<(), String> {
    let local = socket.local_addr().map_err(|e| e.to_string())?;
    let waker_addr = shared.waker.local_addr().map_err(|e| e.to_string())?;
    let wall_origin = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let mono_origin = Instant::now();
    let to_epoch_ms =
        |t: Instant| (wall_origin + t.saturating_duration_since(mono_origin)).as_secs_f64() * 1000.0;
    let mut buf = vec![0u8; 2000];
    let mut awaiting_keyframe = true;
    let mut last_pli: Option<Instant> = None;
    // Requests since the last frame shown that brought no picture.
    let mut in_vain = 0;
    // RTP time of the last frame shown, and when the last video packet arrived.
    let (mut shown, mut video_arrived) = (None::<u32>, None::<Instant>);
    // Whether the network dropped out since the last frame shown.
    let mut dropped_out = false;
    let video_types: Vec<u8> = rtc.codec_config().params().iter().map(|format| *format.pt()).collect();
    let mut channel_open = false;
    let mut tick_channel: Option<ChannelId> = None;
    let mut last_ping = Instant::now();
    let mut disconnected_at: Option<Instant> = None;
    let started = Instant::now();
    let mut connected = false;
    let mut last_heard = Instant::now();
    let mut quiet = false;
    let mut echo = Echo::new(INPUT_AGAIN);
    // The packets on their way out carry input.
    let mut input_leaving = false;

    while !shared.stop.load(Ordering::Relaxed) {
        if !connected && started.elapsed() > CONNECT_DEADLINE {
            return Err("connect timeout".into());
        }
        if disconnected_at.is_some_and(|t| t.elapsed() > ICE_GRACE) {
            return Err("disconnected".into());
        }
        while let Some((to, packet)) = echo.take(Instant::now()) {
            let _ = socket.send_to(&packet, to);
        }
        if channel_open && flush_outbox(&mut rtc, channel, shared) {
            input_leaving = true;
        }
        if let Some(id) = tick_channel.filter(|_| last_ping.elapsed() >= PING_INTERVAL) {
            if let Some(mut ch) = rtc.channel(id) {
                let _ = ch.write(true, &[0]);
            }
            last_ping = Instant::now();
        }
        let timeout = match rtc.poll_output().map_err(|e| e.to_string())? {
            Output::Timeout(t) => t,
            Output::Transmit(t) => {
                let _ = socket.send_to(&t.contents, t.destination);
                if input_leaving {
                    echo.add(Instant::now(), t.destination, &t.contents);
                }
                continue;
            }
            Output::Event(event) => {
                match event {
                    Event::Connected => {
                        connected = true;
                        // The shed starts with a keyframe by itself and ignores requests for a moment. One
                        // sent now would be wasted, and hold up the next.
                        last_pli = Some(Instant::now());
                        cb.state(SB_STATE_CONNECTED, "");
                    }
                    Event::ChannelOpen(id, _) if id == channel => {
                        channel_open = true;
                        cb.state(SB_STATE_INPUT_READY, "");
                    }
                    Event::ChannelOpen(id, label) if label == "tick" => tick_channel = Some(id),
                    // The shed's keep-alives say which frame it sent last (older sheds just send a 0).
                    Event::ChannelData(data) if Some(data.id) == tick_channel => {
                        let Ok(newest) = <[u8; 4]>::try_from(data.data.as_slice()) else { continue };
                        let newest = u32::from_be_bytes(newest);
                        let behind = shown.is_none_or(|shown| newest.wrapping_sub(shown) as i32 > 0);
                        let pause = if dropped_out || shown.is_none() { VIDEO_PAUSE } else { LONG_VIDEO_PAUSE };
                        if behind
                            && video_arrived.is_none_or(|at| at.elapsed() >= pause)
                            && ask_keyframe(&mut rtc, mid, &mut last_pli, patience(in_vain))
                        {
                            in_vain += 1;
                        }
                    }
                    // Rare notes from the shed.
                    Event::ChannelData(data) if data.id == channel && data.data.len() <= MAX_MESSAGE => {
                        if let Ok(text) = std::str::from_utf8(&data.data) {
                            cb.state(SB_STATE_MESSAGE, text);
                        }
                    }
                    // Network handovers disconnect briefly; give ICE a chance to recover.
                    Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                        disconnected_at.get_or_insert_with(Instant::now);
                    }
                    Event::IceConnectionStateChange(
                        IceConnectionState::Connected | IceConnectionState::Completed,
                    ) => {
                        if disconnected_at.take().is_some() {
                            awaiting_keyframe = true;
                        }
                    }
                    Event::MediaData(media) => {
                        let keyframe =
                            matches!(media.codec_extra, CodecExtra::H264(e) if e.is_keyframe);
                        if !media.contiguous {
                            awaiting_keyframe = true;
                        }
                        if awaiting_keyframe && !keyframe {
                            ask_keyframe(&mut rtc, mid, &mut last_pli, PLI_INTERVAL);
                            continue;
                        }
                        // str0m takes the first packet that arrives for the first one sent. If that one got
                        // lost, so did the parameter sets, and nothing can be decoded.
                        if shown.is_none() && !has_parameter_sets(&media.data) {
                            if ask_keyframe(&mut rtc, mid, &mut last_pli, patience(in_vain)) {
                                in_vain += 1;
                            }
                            continue;
                        }
                        awaiting_keyframe = false;
                        shown = Some(media.time.numer() as u32);
                        in_vain = 0;
                        dropped_out = false;
                        (cb.on_frame)(
                            cb.ctx,
                            media.data.as_ptr(),
                            media.data.len(),
                            keyframe,
                            media.time.as_seconds() * 1000.0,
                            to_epoch_ms(media.network_time),
                        );
                    }
                    _ => {}
                }
                continue;
            }
        };

        let now = Instant::now();
        let wait = timeout.saturating_duration_since(now).min(MAX_WAIT);
        if wait.is_zero() {
            rtc.handle_input(Input::Timeout(Instant::now())).map_err(|e| e.to_string())?;
            continue;
        }
        input_leaving = false;
        // Not zero, which would mean forever.
        let wait = echo.next().map_or(wait, |at| at.saturating_duration_since(now).max(Duration::from_micros(100)).min(wait));
        socket.set_read_timeout(Some(wait)).map_err(|e| e.to_string())?;
        let input = match socket.recv_from(&mut buf) {
            Ok((_, source)) if source == waker_addr => continue,
            Ok((n, source)) => {
                dropped_out |= last_heard.elapsed() >= DROPOUT;
                last_heard = Instant::now();
                if quiet {
                    quiet = false;
                    awaiting_keyframe = true;
                    cb.state(SB_STATE_HEARD, "");
                }
                // Video sent for the first time (RTP without padding). Repairs and padding don't count: the
                // shed also sends those to measure the link, for as long as it likes.
                if n > 12 && buf[0] >> 5 == 0b100 && video_types.contains(&(buf[1] & 0x7f)) {
                    video_arrived = Some(last_heard);
                }
                let Ok(contents) = buf[..n].try_into() else { continue };
                Input::Receive(
                    Instant::now(),
                    Receive { proto: Protocol::Udp, source, destination: local, contents },
                )
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                // Only judged when the socket is empty: after a suspension the packets are waiting.
                if connected && tick_channel.is_some() {
                    let silence = last_heard.elapsed();
                    if silence > SILENCE_LIMIT {
                        return Err("silent".into());
                    }
                    if silence > QUIET_AFTER && !quiet {
                        quiet = true;
                        cb.state(SB_STATE_QUIET, "");
                    }
                }
                Input::Timeout(Instant::now())
            }
            Err(e) => return Err(e.to_string()),
        };
        // One malformed or unexpected packet must not end the session.
        let _ = rtc.handle_input(input);
    }
    // The app's last words, such as `bye`: nobody is left to send them again if they get lost.
    if channel_open {
        let _ = flush_outbox(&mut rtc, channel, shared);
        loop {
            match rtc.poll_output() {
                Ok(Output::Transmit(t)) => {
                    let _ = socket.send_to(&t.contents, t.destination);
                }
                Ok(Output::Event(_)) => {}
                Ok(Output::Timeout(_)) | Err(_) => break,
            }
        }
    }
    Ok(())
}

/// Asks for a keyframe unless that happened less than `interval` ago: it takes a while to arrive, and
/// more requests flood a struggling link. Returns whether it asked.
fn ask_keyframe(rtc: &mut Rtc, mid: Mid, last: &mut Option<Instant>, interval: Duration) -> bool {
    if last.is_some_and(|at| at.elapsed() < interval) {
        return false;
    }
    if let Some(mut writer) = rtc.writer(mid) {
        let _ = writer.request_keyframe(None, KeyframeRequestKind::Pli);
        // Otherwise str0m keeps it until the next packet or timer.
        let _ = rtc.handle_input(Input::Timeout(Instant::now()));
    }
    *last = Some(Instant::now());
    true
}

/// How long to wait before the next request after this many that brought no picture: up to 4 s.
fn patience(in_vain: u32) -> Duration {
    PLI_INTERVAL * (1 << in_vain.min(3))
}

/// Whether an Annex B keyframe names its format (has an SPS).
fn has_parameter_sets(data: &[u8]) -> bool {
    data.windows(5).any(|unit| unit[..4] == [0, 0, 0, 1] && unit[4] & 0x1f == 7)
}

fn mark_interactive_video(socket: &UdpSocket) {
    use std::os::fd::AsRawFd;
    let value = NET_SERVICE_TYPE_VI;
    // SAFETY: valid fd; the option value is a c_int of the stated size. Failure only costs QoS.
    unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            SO_NET_SERVICE_TYPE,
            (&raw const value).cast(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        );
    }
}

/// Hands the waiting input over. Returns whether there was any.
fn flush_outbox(rtc: &mut Rtc, channel: ChannelId, shared: &Shared) -> bool {
    let Ok(mut outbox) = shared.outbox.lock() else { return false };
    let mut any = false;
    while let Some(message) = outbox.pop_front() {
        let Some(mut ch) = rtc.channel(channel) else {
            outbox.push_front(message);
            break;
        };
        if ch.write(false, message.as_bytes()).is_err() {
            break;
        }
        any = true;
    }
    any
}

/// Sends what is still queued, stops the receive thread and frees the client. Must not be called from inside a callback.
///
/// # Safety
/// `client` must come from `sb_client_new` and must not be used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sb_client_free(client: *mut SbClient) {
    if client.is_null() {
        return;
    }
    let mut client = unsafe { Box::from_raw(client) };
    client.shared.stop.store(true, Ordering::Relaxed);
    client.shared.wake();
    if let Some(thread) = client.thread.take() {
        let _ = thread.join();
    }
}

/// # Safety
/// `s` must come from this library (e.g. the offer from `sb_client_new`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sb_string_free(s: *mut c_char) {
    if !s.is_null() {
        drop(unsafe { CString::from_raw(s) });
    }
}
