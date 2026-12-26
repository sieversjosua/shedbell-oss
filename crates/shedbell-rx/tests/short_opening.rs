//! The app offers to skip SCTP's own handshake (`a=sctp-init` in the SDP). Input must work with a shed
//! that takes the offer, and with one that has never heard of it.

use std::ffi::{CStr, CString, c_char, c_void};
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use shedbell_rx::{SB_STATE_INPUT_READY, sb_client_free, sb_client_new, sb_client_start, sb_string_free};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Input, Output, Rtc, RtcConfig};

extern "C" fn on_frame(_: *mut c_void, _: *const u8, _: usize, _: bool, _: f64, _: f64) {}

extern "C" fn on_state(ready: *mut c_void, state: i32, _: *const c_char) {
    if state == SB_STATE_INPUT_READY {
        // SAFETY: `open` keeps the flag until the client is freed.
        unsafe { &*ready.cast::<AtomicBool>() }.store(true, Ordering::Relaxed);
    }
}

/// Opens a session, with a shed that may not know such an offer. Returns whether input works, and
/// whether the shed took the offer.
fn open(known: bool) -> (bool, bool) {
    let ready = AtomicBool::new(false);
    let ctx = (&raw const ready).cast_mut().cast();
    let host = CString::new("127.0.0.1").unwrap();
    let mut offer: *mut c_char = std::ptr::null_mut();
    let client = unsafe { sb_client_new(host.as_ptr(), ctx, on_frame, on_state, &mut offer) };
    let mut parsed: serde_json::Value =
        serde_json::from_slice(unsafe { CStr::from_ptr(offer) }.to_bytes()).unwrap();
    unsafe { sb_string_free(offer) };
    let sdp = parsed["sdp"].as_str().unwrap();
    assert!(sdp.contains("a=sctp-init:"), "{sdp}");
    let lines = sdp.split("\r\n").filter(|l| known || !l.starts_with("a=sctp-init:"));
    parsed["sdp"] = lines.collect::<Vec<_>>().join("\r\n").into();

    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let local = socket.local_addr().unwrap();
    let mut rtc: Rtc = RtcConfig::new().clear_codecs().enable_h264(true).build(Instant::now());
    rtc.add_local_candidate(Candidate::host(local, "udp").unwrap());
    let answer = rtc.sdp_api().accept_offer(serde_json::from_value(parsed).unwrap()).unwrap();
    let answer = serde_json::to_string(&answer).unwrap();
    let taken = answer.contains("a=sctp-init:");
    let answer = CString::new(answer).unwrap();
    let start = Instant::now();
    assert!(unsafe { sb_client_start(client, answer.as_ptr()) });

    let mut buf = [0; 2000];
    while !ready.load(Ordering::Relaxed) && start.elapsed() < Duration::from_secs(10) {
        let timeout = match rtc.poll_output().unwrap() {
            Output::Timeout(at) => at,
            Output::Transmit(t) => {
                socket.send_to(&t.contents, t.destination).unwrap();
                continue;
            }
            Output::Event(_) => continue,
        };
        let wait = timeout.saturating_duration_since(Instant::now());
        socket.set_read_timeout(Some(wait.clamp(Duration::from_millis(1), Duration::from_millis(5)))).unwrap();
        let input = match socket.recv_from(&mut buf) {
            Ok((n, source)) => {
                let contents = buf[..n].try_into().unwrap();
                Input::Receive(Instant::now(), Receive { proto: Protocol::Udp, source, destination: local, contents })
            }
            Err(_) => Input::Timeout(Instant::now()),
        };
        let _ = rtc.handle_input(input);
    }
    unsafe { sb_client_free(client) };
    (ready.into_inner(), taken)
}

#[test]
fn input_works_without_the_sctp_handshake() {
    // A shed needs no setting for it, so those of before take it too.
    assert_eq!(open(true), (true, true));
}

#[test]
fn input_works_with_a_shed_that_does_not_know_the_offer() {
    assert_eq!(open(false), (true, false));
}
