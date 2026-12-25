//! Opening a session takes a dozen packets one after the other. Losing any one of them must not hold
//! up input for the second or three that DTLS and SCTP wait before they repeat it.

#[allow(dead_code)]
#[path = "../src/echo.rs"]
mod echo;

use std::ffi::{CStr, CString, c_char, c_void};
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use shedbell_rx::{SB_STATE_INPUT_READY, sb_client_free, sb_client_new, sb_client_start, sb_string_free};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc, RtcConfig};

/// Undisturbed it takes some 20 ms here, and the shortest of those timers fires after 750.
const SOON: Duration = Duration::from_millis(700);

extern "C" fn on_frame(_: *mut c_void, _: *const u8, _: usize, _: bool, _: f64, _: f64) {}

extern "C" fn on_state(ready: *mut c_void, state: i32, _: *const c_char) {
    if state == SB_STATE_INPUT_READY {
        // SAFETY: `open` keeps the flag until the client is freed.
        unsafe { &*ready.cast::<AtomicBool>() }.store(true, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug)]
enum Lost {
    /// The nth packet from the phone. The shed repeats nothing, like those of before.
    FromPhone(usize),
    /// The nth packet from the shed, which repeats what opens the connection as session.rs does.
    FromShed(usize),
}

/// How long the phone takes until it can send input, and whether there was such a packet to lose.
fn open(lost: Lost) -> (Duration, bool) {
    let ready = AtomicBool::new(false);
    let ctx = (&raw const ready).cast_mut().cast();
    let host = CString::new("127.0.0.1").unwrap();
    let mut offer: *mut c_char = std::ptr::null_mut();
    let client = unsafe { sb_client_new(host.as_ptr(), ctx, on_frame, on_state, &mut offer) };
    let parsed = serde_json::from_slice(unsafe { CStr::from_ptr(offer) }.to_bytes()).unwrap();
    unsafe { sb_string_free(offer) };

    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let local = socket.local_addr().unwrap();
    let mut rtc: Rtc = RtcConfig::new().clear_codecs().enable_h264(true).build(Instant::now());
    rtc.add_local_candidate(Candidate::host(local, "udp").unwrap());
    let answer = rtc.sdp_api().accept_offer(parsed).unwrap();
    let answer = CString::new(serde_json::to_string(&answer).unwrap()).unwrap();
    let start = Instant::now();
    assert!(unsafe { sb_client_start(client, answer.as_ptr()) });

    let mut echo = echo::Echo::new(&[]);
    let (mut sent, mut received) = (0, 0);
    let mut buf = [0; 2000];
    while !ready.load(Ordering::Relaxed) && start.elapsed() < Duration::from_secs(10) {
        while let Some((to, packet)) = echo.take(Instant::now()) {
            socket.send_to(&packet, to).unwrap();
        }
        let timeout = match rtc.poll_output().unwrap() {
            Output::Timeout(at) => at,
            Output::Transmit(t) => {
                sent += 1;
                if !matches!(lost, Lost::FromShed(n) if n == sent) {
                    socket.send_to(&t.contents, t.destination).unwrap();
                }
                if matches!(lost, Lost::FromShed(_)) {
                    echo.add_opening(Instant::now(), t.destination, &t.contents);
                }
                continue;
            }
            Output::Event(event) => {
                if matches!(event, Event::ChannelData(_)) {
                    echo.opened();
                }
                continue;
            }
        };
        let wait = echo.next().map_or(timeout, |at| at.min(timeout)).saturating_duration_since(Instant::now());
        socket.set_read_timeout(Some(wait.clamp(Duration::from_millis(1), Duration::from_millis(5)))).unwrap();
        let input = match socket.recv_from(&mut buf) {
            Ok((n, source)) => {
                received += 1;
                if matches!(lost, Lost::FromPhone(n) if n == received) {
                    continue;
                }
                let contents = buf[..n].try_into().unwrap();
                Input::Receive(Instant::now(), Receive { proto: Protocol::Udp, source, destination: local, contents })
            }
            Err(_) => Input::Timeout(Instant::now()),
        };
        let _ = rtc.handle_input(input);
    }
    let took = start.elapsed();
    unsafe { sb_client_free(client) };
    let happened = match lost {
        Lost::FromPhone(n) => received >= n,
        Lost::FromShed(n) => sent >= n,
    };
    (took, happened)
}

/// Loses each packet in turn, until the connection opens before there is one more.
fn slow_ones(lost: fn(usize) -> Lost) -> Vec<(Lost, Duration)> {
    let runs = (1..100).map(|n| (lost(n), open(lost(n)))).take_while(|(_, (_, happened))| *happened);
    let runs: Vec<_> = runs.map(|(lost, (took, _))| (lost, took)).collect();
    assert!(runs.len() >= 8, "only {} packets were lost", runs.len());
    // A busy machine can hold up any opening; those timers do it every time.
    runs.into_iter().filter(|(lost, took)| *took > SOON && (0..9).all(|_| open(*lost).0 > SOON)).collect()
}

#[test]
fn any_lost_packet_from_the_phone_costs_only_a_moment() {
    let slow = slow_ones(Lost::FromPhone);
    assert!(slow.is_empty(), "{slow:?}");
}

#[test]
fn any_lost_packet_from_the_shed_costs_only_a_moment() {
    let slow = slow_ones(Lost::FromShed);
    assert!(slow.is_empty(), "{slow:?}");
}
