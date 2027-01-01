//! Drives the receive core from a Mac, like the iOS app does, to test sessions and input end to end.
//! Usage: cargo run -p shedbell-rx --example probe -- <shed-host> <request-id>
//! Env: PROBE_PORT (default 8640), PROBE_DELAY_MS (wait before input), PROBE_INPUT=0 (send no input, e.g. against your own
//! Mac), PROBE_HOLD_MS (keep the session open, e.g. to watch for `clipboard` messages),
//! PROBE_MESSAGES (input to send instead of the default, one JSON message per line),
//! PROBE_EXPRESS=1 (the express opening instead of the HTTP one),
//! PROBE_GAP_MS (pause after each message, default 200),
//! PROBE_VIEW (`402x780`: the viewer's free area in points),
//! PROBE_LATENCY (`<count>:<message>`: times message → visible change on a page that repaints fully
//! on input; prints p50/p95. Covers injection, app, capture, encode and transport, not the phone's
//! display), PROBE_DUMP (file that gets the received H.264 stream), PROBE_LATENCY_AFTER (message that ends each round, e.g. the button's release).

use std::ffi::{CStr, CString, c_char, c_void};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use shedbell_rx::{sb_client_express, sb_client_free, sb_client_new, sb_client_send_input, sb_client_start, sb_string_free};

static READY: AtomicBool = AtomicBool::new(false);
static FRAMES: AtomicUsize = AtomicUsize::new(0);
static DUMP: OnceLock<Option<std::fs::File>> = OnceLock::new();
static STARTED: OnceLock<Instant> = OnceLock::new();
/// Largest non-key frame since the last reset, and when one first beat `CHANGED_OVER`.
static LARGEST: AtomicUsize = AtomicUsize::new(0);
static CHANGED_OVER: AtomicUsize = AtomicUsize::new(usize::MAX);
static CHANGED: AtomicBool = AtomicBool::new(false);
/// A repaint of latency-linux.sh's page is at least this big (frames after a keyframe reach 1.5 KB,
/// the repaint itself ~16 KB), and this many times the frames before it.
const REPAINT_MIN_BYTES: usize = 6000;
const REPAINT_FACTOR: usize = 2;
/// Time for the encoder's refinement of the last repaint to end, then to learn the quiet frame size.
const SETTLE: Duration = Duration::from_millis(900);
const QUIET: Duration = Duration::from_millis(250);

extern "C" fn on_frame(_: *mut c_void, data: *const u8, len: usize, keyframe: bool, _: f64, _: f64) {
    if let Some(dump) = DUMP.get_or_init(|| std::env::var_os("PROBE_DUMP").and_then(|p| std::fs::File::create(p).ok())) {
        // SAFETY: the receive core hands over `len` readable bytes for the length of the call.
        let _ = (&mut &*dump).write_all(unsafe { std::slice::from_raw_parts(data, len) });
    }
    if FRAMES.fetch_add(1, Ordering::Relaxed) == 0 {
        println!("first frame after {} ms", STARTED.get().map_or(0, |t| t.elapsed().as_millis()));
    }
    if std::env::var_os("PROBE_TRACE").is_some() && len > 150 {
        println!("frame {} ms {len} bytes{}", STARTED.get().map_or(0, |t| t.elapsed().as_millis()), if keyframe { " key" } else { "" });
    }
    if keyframe {
        return;
    }
    LARGEST.fetch_max(len, Ordering::Relaxed);
    if len > CHANGED_OVER.load(Ordering::Relaxed) {
        CHANGED.store(true, Ordering::Relaxed);
    }
}

/// Times `count` rounds of `message` → repaint, sending `after` when each round is done.
unsafe fn measure_latency(client: *mut shedbell_rx::SbClient, count: usize, message: &str, after: Option<&str>) {
    let message = CString::new(message).unwrap();
    let after = after.map(|m| CString::new(m).unwrap());
    let mut times = Vec::new();
    for _ in 0..count {
        CHANGED_OVER.store(usize::MAX, Ordering::Relaxed);
        std::thread::sleep(SETTLE);
        LARGEST.store(0, Ordering::Relaxed);
        std::thread::sleep(QUIET);
        let quiet = LARGEST.load(Ordering::Relaxed);
        CHANGED.store(false, Ordering::Relaxed);
        CHANGED_OVER.store((quiet * REPAINT_FACTOR).max(REPAINT_MIN_BYTES), Ordering::Relaxed);
        let sent = Instant::now();
        if std::env::var_os("PROBE_TRACE").is_some() {
            println!("send at {} ms, over {}", STARTED.get().map_or(0, |t| t.elapsed().as_millis()), CHANGED_OVER.load(Ordering::Relaxed));
        }
        unsafe { sb_client_send_input(client, message.as_ptr()) };
        while !CHANGED.load(Ordering::Relaxed) && sent.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_micros(200));
        }
        if CHANGED.load(Ordering::Relaxed) {
            times.push(sent.elapsed().as_secs_f64() * 1000.0);
        }
        if std::env::var_os("PROBE_ROUNDS").is_some() {
            println!("round {:.1}", times.last().copied().unwrap_or(f64::NAN));
        }
        if let Some(after) = &after {
            unsafe { sb_client_send_input(client, after.as_ptr()) };
        }
    }
    times.sort_by(f64::total_cmp);
    let at = |q: f64| times.get(((times.len() as f64 - 1.0) * q) as usize).copied().unwrap_or(f64::NAN);
    println!("latency n={}/{count} p50={:.1} ms p95={:.1} ms min={:.1} ms max={:.1} ms", times.len(), at(0.5), at(0.95), at(0.0), at(1.0));
}

extern "C" fn on_state(_: *mut c_void, state: i32, detail: *const c_char) {
    let detail = unsafe { CStr::from_ptr(detail) }.to_string_lossy();
    println!("state {state} {detail}");
    if state == 2 {
        READY.store(true, Ordering::Relaxed);
        println!("ready after {} ms", STARTED.get().map_or(0, |t| t.elapsed().as_millis()));
    }
}

fn post(host: &str, path: &str, body: &str) -> String {
    let mut s = TcpStream::connect((host, port())).expect("connect");
    write!(s, "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out.split("\r\n\r\n").nth(1).unwrap_or_default().to_string()
}

fn main() {
    str0m::crypto::from_feature_flags().install_process_default();
    let args: Vec<String> = std::env::args().collect();
    let (host, id) = (&args[1], &args[2]);
    let c_host = CString::new(host.as_str()).unwrap();
    STARTED.get_or_init(Instant::now);
    let view = std::env::var("PROBE_VIEW").ok().and_then(|v| v.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?))));
    let client = if std::env::var_os("PROBE_EXPRESS").is_some() { open_express(&c_host, id, view) } else { open(&c_host, id, view) };
    for _ in 0..100 {
        if READY.load(Ordering::Relaxed) { break; }
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("frames so far {}", FRAMES.load(Ordering::Relaxed));
    // PROBE_DELAY_MS: wait before sending input (e.g. to change focus on the shed first).
    let delay = std::env::var("PROBE_DELAY_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    std::thread::sleep(Duration::from_millis(delay));
    let send_input = std::env::var("PROBE_INPUT").map_or(true, |v| v != "0");
    let gap = std::env::var("PROBE_GAP_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(200);
    let custom = std::env::var("PROBE_MESSAGES").unwrap_or_default();
    let input: Vec<&str> = if !custom.is_empty() {
        custom.lines().collect()
    } else if send_input {
        vec![
            r#"{"t":"pointer","phase":"down","x":0.5,"y":0.2}"#,
            r#"{"t":"pointer","phase":"up","x":0.5,"y":0.2}"#,
            r#"{"t":"text","s":"probe"}"#,
        ]
    } else {
        Vec::new()
    };
    for msg in input {
        let m = CString::new(msg).unwrap();
        println!("send {msg} -> {}", unsafe { sb_client_send_input(client, m.as_ptr()) });
        std::thread::sleep(Duration::from_millis(gap));
    }
    if let Some((count, message)) = std::env::var("PROBE_LATENCY").ok().as_deref().and_then(|v| v.split_once(':')) {
        let after = std::env::var("PROBE_LATENCY_AFTER").ok();
        unsafe { measure_latency(client, count.parse().unwrap(), message, after.as_deref()) };
    }
    let hold = std::env::var("PROBE_HOLD_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(2000);
    std::thread::sleep(Duration::from_millis(hold));
    println!("frames total {}", FRAMES.load(Ordering::Relaxed));
    unsafe { sb_client_free(client) };
}

fn port() -> u16 {
    std::env::var("PROBE_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(8640)
}

fn open_express(host: &CStr, id: &str, view: Option<(u32, u32)>) -> *mut shedbell_rx::SbClient {
    let mut request = serde_json::json!({ "req": id, "app": "probe" });
    if let Some((w, h)) = view {
        request["w"] = w.into();
        request["h"] = h.into();
    }
    let request = CString::new(request.to_string()).unwrap();
    let client = unsafe { sb_client_express(host.as_ptr(), port(), request.as_ptr(), std::ptr::null_mut(), on_frame, on_state) };
    assert!(!client.is_null(), "client");
    client
}

fn open(c_host: &CStr, id: &str, view: Option<(u32, u32)>) -> *mut shedbell_rx::SbClient {
    let host = c_host.to_str().unwrap();
    let mut offer: *mut c_char = std::ptr::null_mut();
    let client = unsafe { sb_client_new(c_host.as_ptr(), std::ptr::null_mut(), on_frame, on_state, &mut offer) };
    assert!(!client.is_null(), "client");
    let offer_json = unsafe { CStr::from_ptr(offer) }.to_string_lossy().into_owned();
    unsafe { sb_string_free(offer) };
    let answer = post(host, &format!("/v1/requests/{id}/session{}", view.map(|(w, h)| format!("?w={w}&h={h}")).unwrap_or_default()), &offer_json);
    println!("answer: {}", &answer[..answer.len().min(160)]);
    let answer = CString::new(answer).unwrap();
    assert!(unsafe { sb_client_start(client, answer.as_ptr()) }, "start");
    client
}
