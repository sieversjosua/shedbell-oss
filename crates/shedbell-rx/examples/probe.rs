//! Drives the receive core from a Mac, like the iOS app does, to test sessions and input end to end.
//! Usage: cargo run -p shedbell-rx --example probe -- <shed-host> <request-id>
//! Env: PROBE_DELAY_MS (wait before input), PROBE_INPUT=0 (send no input, e.g. against your own
//! Mac), PROBE_HOLD_MS (keep the session open, e.g. to watch for `clipboard` messages).

use std::ffi::{CStr, CString, c_char, c_void};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicI32, AtomicUsize, Ordering};
use std::time::Duration;

use shedbell_rx::{sb_client_free, sb_client_new, sb_client_send_input, sb_client_start, sb_string_free};

static STATE: AtomicI32 = AtomicI32::new(0);
static FRAMES: AtomicUsize = AtomicUsize::new(0);

extern "C" fn on_frame(_: *mut c_void, _: *const u8, _: usize, _: bool, _: f64, _: f64) {
    FRAMES.fetch_add(1, Ordering::Relaxed);
}

extern "C" fn on_state(_: *mut c_void, state: i32, detail: *const c_char) {
    let detail = unsafe { CStr::from_ptr(detail) }.to_string_lossy();
    println!("state {state} {detail}");
    STATE.store(state, Ordering::Relaxed);
}

fn post(host: &str, path: &str, body: &str) -> String {
    let mut s = TcpStream::connect((host, 8640)).expect("connect");
    write!(s, "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out.split("\r\n\r\n").nth(1).unwrap_or_default().to_string()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (host, id) = (&args[1], &args[2]);
    let c_host = CString::new(host.as_str()).unwrap();
    let mut offer: *mut c_char = std::ptr::null_mut();
    let client = unsafe { sb_client_new(c_host.as_ptr(), std::ptr::null_mut(), on_frame, on_state, &mut offer) };
    assert!(!client.is_null(), "client");
    let offer_json = unsafe { CStr::from_ptr(offer) }.to_string_lossy().into_owned();
    unsafe { sb_string_free(offer) };
    let answer = post(host, &format!("/v1/requests/{id}/session"), &offer_json);
    println!("answer: {}", &answer[..answer.len().min(160)]);
    let answer = CString::new(answer).unwrap();
    assert!(unsafe { sb_client_start(client, answer.as_ptr()) }, "start");
    for _ in 0..100 {
        if STATE.load(Ordering::Relaxed) == 2 { break; }
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("frames so far {}", FRAMES.load(Ordering::Relaxed));
    // PROBE_DELAY_MS: wait before sending input (e.g. to change focus on the shed first).
    let delay = std::env::var("PROBE_DELAY_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
    std::thread::sleep(Duration::from_millis(delay));
    let send_input = std::env::var("PROBE_INPUT").map_or(true, |v| v != "0");
    let input: &[&str] = if send_input {
        &[
            r#"{"t":"pointer","phase":"down","x":0.5,"y":0.2}"#,
            r#"{"t":"pointer","phase":"up","x":0.5,"y":0.2}"#,
            r#"{"t":"text","s":"probe"}"#,
        ]
    } else {
        &[]
    };
    for &msg in input {
        let m = CString::new(msg).unwrap();
        println!("send {msg} -> {}", unsafe { sb_client_send_input(client, m.as_ptr()) });
        std::thread::sleep(Duration::from_millis(200));
    }
    let hold = std::env::var("PROBE_HOLD_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(2000);
    std::thread::sleep(Duration::from_millis(hold));
    println!("frames total {}", FRAMES.load(Ordering::Relaxed));
    unsafe { sb_client_free(client) };
}
