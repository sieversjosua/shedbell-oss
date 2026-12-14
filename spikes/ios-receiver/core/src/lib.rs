//! Receive side of the Shedbell spike, compiled into the iOS app as a static library.
//! str0m does ICE/DTLS/SRTP and H.264 depacketization; Swift gets complete Annex B access units.

use std::ffi::{CStr, CString, c_char, c_void};
use std::io::ErrorKind;
use std::net::{IpAddr, UdpSocket};
use std::sync::{Arc, Once};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::format::CodecExtra;
use str0m::media::{Direction, KeyframeRequestKind, MediaKind, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};

/// `rtp_ms` is the sender's capture clock (RTP time in ms, arbitrary origin); `received_ms` is the
/// local wall clock when the frame's first packet arrived.
pub type FrameCallback = extern "C" fn(
    ctx: *mut c_void,
    data: *const u8,
    len: usize,
    keyframe: bool,
    rtp_ms: f64,
    received_ms: f64,
);
pub type LogCallback = extern "C" fn(ctx: *mut c_void, msg: *const c_char);

struct Callbacks {
    ctx: *mut c_void,
    on_frame: FrameCallback,
    on_log: LogCallback,
}

// SAFETY: the Swift side guarantees `ctx` stays valid until `sb_client_free` and that the
// callbacks are safe to invoke from the receive thread.
unsafe impl Send for Callbacks {}

impl Callbacks {
    fn log(&self, msg: &str) {
        if let Ok(c) = CString::new(msg) {
            (self.on_log)(self.ctx, c.as_ptr());
        }
    }
}

const PLI_INTERVAL: Duration = Duration::from_millis(500);

pub struct SbClient {
    setup: Option<(Rtc, UdpSocket, SdpPendingOffer, Mid, Callbacks)>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// Creates a client that will receive video from `server_ip` and returns it with an SDP offer
/// (JSON) in `offer_out`. Free the offer with `sb_string_free` and the client with `sb_client_free`.
///
/// # Safety
/// `server_ip` must be a valid C string; `offer_out` must be writable; `ctx` must outlive the client.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sb_client_new(
    server_ip: *const c_char,
    ctx: *mut c_void,
    on_frame: FrameCallback,
    on_log: LogCallback,
    offer_out: *mut *mut c_char,
) -> *mut SbClient {
    static CRYPTO: Once = Once::new();
    CRYPTO.call_once(|| str0m::crypto::from_feature_flags().install_process_default());
    let callbacks = Callbacks { ctx, on_frame, on_log };
    let server = unsafe { CStr::from_ptr(server_ip) }.to_string_lossy().into_owned();
    match create(&server) {
        Ok((rtc, socket, offer_json, pending, mid)) => {
            let Ok(offer) = CString::new(offer_json) else { return std::ptr::null_mut() };
            unsafe { *offer_out = offer.into_raw() };
            Box::into_raw(Box::new(SbClient {
                setup: Some((rtc, socket, pending, mid, callbacks)),
                stop: Arc::new(AtomicBool::new(false)),
                thread: None,
            }))
        }
        Err(e) => {
            callbacks.log(&format!("create failed: {e}"));
            std::ptr::null_mut()
        }
    }
}

fn create(server: &str) -> Result<(Rtc, UdpSocket, String, SdpPendingOffer, Mid), String> {
    let server_ip: IpAddr = server.parse().map_err(|e| format!("server ip: {e}"))?;
    // Ask the routing table which local address reaches the server (the tailnet address over the VPN).
    let probe = UdpSocket::bind(("0.0.0.0", 0)).map_err(|e| e.to_string())?;
    probe.connect((server_ip, 9)).map_err(|e| e.to_string())?;
    let local_ip = probe.local_addr().map_err(|e| e.to_string())?.ip();
    let socket = UdpSocket::bind((local_ip, 0)).map_err(|e| e.to_string())?;
    let local = socket.local_addr().map_err(|e| e.to_string())?;

    let mut rtc = RtcConfig::new().clear_codecs().enable_h264(true).build(Instant::now());
    let candidate = Candidate::host(local, "udp").map_err(|e| e.to_string())?;
    rtc.add_local_candidate(candidate);
    let mut change = rtc.sdp_api();
    let mid = change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
    let (offer, pending) = change.apply().ok_or("empty offer")?;
    let json = serde_json::to_string(&offer).map_err(|e| e.to_string())?;
    Ok((rtc, socket, json, pending, mid))
}

/// Applies the server's SDP answer (JSON) and starts the receive thread. Returns false on failure.
///
/// # Safety
/// `client` must come from `sb_client_new`; `answer_json` must be a valid C string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sb_client_start(client: *mut SbClient, answer_json: *const c_char) -> bool {
    let client = unsafe { &mut *client };
    let Some((mut rtc, socket, pending, mid, callbacks)) = client.setup.take() else { return false };
    let answer = unsafe { CStr::from_ptr(answer_json) }.to_string_lossy();
    let answer: SdpAnswer = match serde_json::from_str(&answer) {
        Ok(a) => a,
        Err(e) => {
            callbacks.log(&format!("bad answer: {e}"));
            return false;
        }
    };
    if let Err(e) = rtc.sdp_api().accept_answer(pending, answer) {
        callbacks.log(&format!("accept_answer: {e}"));
        return false;
    }
    let stop = client.stop.clone();
    client.thread = Some(std::thread::spawn(move || {
        if let Err(e) = run(rtc, socket, mid, &callbacks, &stop) {
            callbacks.log(&format!("receive loop ended: {e}"));
        }
    }));
    true
}

fn run(
    mut rtc: Rtc,
    socket: UdpSocket,
    mid: Mid,
    cb: &Callbacks,
    stop: &AtomicBool,
) -> Result<(), String> {
    let local = socket.local_addr().map_err(|e| e.to_string())?;
    let epoch = std::time::SystemTime::now();
    let epoch_instant = Instant::now();
    let to_epoch_ms = |t: Instant| {
        let since = epoch.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        (since + t.saturating_duration_since(epoch_instant)).as_secs_f64() * 1000.0
    };
    let mut buf = vec![0u8; 2000];
    let mut awaiting_keyframe = true;
    let mut last_pli: Option<Instant> = None;

    while !stop.load(Ordering::Relaxed) {
        let timeout = match rtc.poll_output().map_err(|e| e.to_string())? {
            Output::Timeout(t) => t,
            Output::Transmit(t) => {
                let _ = socket.send_to(&t.contents, t.destination);
                continue;
            }
            Output::Event(event) => {
                match event {
                    Event::Connected => cb.log("connected"),
                    Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                        return Err("disconnected".into());
                    }
                    Event::MediaData(media) => {
                        let keyframe =
                            matches!(media.codec_extra, CodecExtra::H264(e) if e.is_keyframe);
                        if !media.contiguous {
                            awaiting_keyframe = true;
                        }
                        if awaiting_keyframe && !keyframe {
                            // One PLI per PLI_INTERVAL: the keyframe takes a while to arrive, and
                            // repeating the request per frame floods a struggling link.
                            if last_pli.is_none_or(|t| t.elapsed() >= PLI_INTERVAL) {
                                if let Some(mut writer) = rtc.writer(mid) {
                                    let _ = writer.request_keyframe(None, KeyframeRequestKind::Pli);
                                }
                                last_pli = Some(Instant::now());
                            }
                            continue;
                        }
                        awaiting_keyframe = false;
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

        // Cap the wait so `stop` is noticed promptly.
        let wait = timeout
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(50));
        if wait.is_zero() {
            rtc.handle_input(Input::Timeout(Instant::now())).map_err(|e| e.to_string())?;
            continue;
        }
        socket.set_read_timeout(Some(wait)).map_err(|e| e.to_string())?;
        let input = match socket.recv_from(&mut buf) {
            Ok((n, source)) => {
                let Ok(contents) = buf[..n].try_into() else { continue };
                Input::Receive(
                    Instant::now(),
                    Receive { proto: Protocol::Udp, source, destination: local, contents },
                )
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                Input::Timeout(Instant::now())
            }
            Err(e) => return Err(e.to_string()),
        };
        // One malformed or unexpected packet must not end the session.
        if let Err(e) = rtc.handle_input(input) {
            cb.log(&format!("input error: {e}"));
        }
    }
    Ok(())
}

/// Stops the receive thread and frees the client.
///
/// # Safety
/// `client` must come from `sb_client_new` and not be used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sb_client_free(client: *mut SbClient) {
    if client.is_null() {
        return;
    }
    let mut client = unsafe { Box::from_raw(client) };
    client.stop.store(true, Ordering::Relaxed);
    if let Some(t) = client.thread.take() {
        let _ = t.join();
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
