//! Opening a session takes a dozen packets one after the other. Losing any one of them must not hold
//! up input for the second or three that DTLS and SCTP wait before they repeat it.

#[allow(dead_code)]
#[path = "../src/echo.rs"]
mod echo;

use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char, c_void};
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use shedbell_rx::{sb_client_free, sb_client_new, sb_client_start, sb_string_free};
use str0m::media::{Direction, MediaKind};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc, RtcConfig};

const PHONE: usize = 0;
const SHED: usize = 1;

fn rtc(addr: SocketAddr, now: Instant) -> Rtc {
    let mut rtc = RtcConfig::new().clear_codecs().enable_h264(true).build(now);
    rtc.add_local_candidate(Candidate::host(addr, "udp").unwrap());
    rtc
}

fn receive(now: Instant, source: SocketAddr, destination: SocketAddr, packet: &[u8]) -> Input<'_> {
    let contents = packet.try_into().unwrap();
    Input::Receive(now, Receive { proto: Protocol::Udp, source, destination, contents })
}

/// Opens a connection in simulated time, so a slow machine changes nothing. `lost` is an end and which
/// of its packets doesn't arrive. Only that end repeats what opens the connection; the other one is
/// like those of before. Returns how long the phone waits until it can send input, and whether there
/// was such a packet to lose.
fn open(lost: Option<(usize, usize)>) -> (Duration, bool) {
    const ONE_WAY: Duration = Duration::from_millis(15);
    let start = Instant::now();
    let addr: [SocketAddr; 2] = ["10.0.0.1:1".parse().unwrap(), "10.0.0.2:1".parse().unwrap()];
    let mut ends = addr.map(|addr| rtc(addr, start));
    let mut change = ends[PHONE].sdp_api();
    change.add_media(MediaKind::Video, Direction::RecvOnly, None, None, None);
    let input = change.add_channel("input".into());
    let (offer, pending) = change.apply().unwrap();
    let answer = ends[SHED].sdp_api().accept_offer(offer).unwrap();
    ends[PHONE].sdp_api().accept_answer(pending, answer).unwrap();

    let mut echo = echo::Echo::new(&[]);
    let mut wire: VecDeque<(Instant, usize, Vec<u8>)> = VecDeque::new();
    let (mut now, mut sent) = (start, [0, 0]);
    let happened = |sent: [usize; 2]| lost.is_some_and(|(end, n)| sent[end] >= n);
    while now < start + Duration::from_secs(10) {
        let mut next = now + Duration::from_secs(1);
        for end in [PHONE, SHED] {
            loop {
                match ends[end].poll_output().unwrap() {
                    Output::Timeout(at) => break next = next.min(at),
                    Output::Transmit(t) => {
                        sent[end] += 1;
                        if lost != Some((end, sent[end])) {
                            wire.push_back((now + ONE_WAY, end, t.contents.to_vec()));
                        }
                        if lost.is_some_and(|(repeats, _)| repeats == end) {
                            echo.add_opening(now, t.destination, &t.contents);
                        }
                    }
                    Output::Event(Event::ChannelOpen(id, _)) if end == PHONE && id == input => {
                        return (now - start, happened(sent));
                    }
                    Output::Event(_) => {}
                }
            }
        }
        if let Some((end, _)) = lost {
            while let Some((_, packet)) = echo.take(now) {
                wire.push_back((now + ONE_WAY, end, packet));
            }
        }
        if let Some((_, from, packet)) = wire.pop_front_if(|(at, ..)| *at <= now) {
            let to = 1 - from;
            let _ = ends[to].handle_input(receive(now, addr[from], addr[to], &packet));
            continue;
        }
        let arrives = wire.front().map(|(at, ..)| *at);
        now = [arrives, echo.next()].into_iter().flatten().fold(next, Instant::min).max(now);
        for end in &mut ends {
            end.handle_input(Input::Timeout(now)).unwrap();
        }
    }
    (now - start, happened(sent))
}

/// Loses each packet from this end in turn, until the connection opens before there is one more.
fn any_lost_packet_costs_only_a_moment(end: usize) {
    // Must stay well below 750 ms: the shortest of those timers, so a lost packet costs at least that
    // if nothing repeats it. The last repeat leaves after 120 ms.
    let soon = open(None).0 + Duration::from_millis(300);
    let runs: Vec<_> = (1..100).map(|n| (n, open(Some((end, n))))).take_while(|(_, (_, lost))| *lost).collect();
    assert!(runs.len() >= 8, "only {} packets were lost", runs.len());
    let slow: Vec<_> = runs.into_iter().filter(|(_, (took, _))| *took > soon).collect();
    assert!(slow.is_empty(), "slower than {soon:?}: {slow:?}");
}

#[test]
fn any_lost_packet_from_the_phone_costs_only_a_moment() {
    any_lost_packet_costs_only_a_moment(PHONE);
}

#[test]
fn any_lost_packet_from_the_shed_costs_only_a_moment() {
    any_lost_packet_costs_only_a_moment(SHED);
}

extern "C" fn on_frame(_: *mut c_void, _: *const u8, _: usize, _: bool, _: f64, _: f64) {}
extern "C" fn on_state(_: *mut c_void, _: i32, _: *const c_char) {}

/// The app's real core. DTLS gives a packet a new number when it repeats one itself, so the same bytes
/// again can only come from `Echo`.
#[test]
fn the_app_repeats_what_opens_the_connection() {
    let host = CString::new("127.0.0.1").unwrap();
    let mut offer: *mut c_char = std::ptr::null_mut();
    let client = unsafe { sb_client_new(host.as_ptr(), std::ptr::null_mut(), on_frame, on_state, &mut offer) };
    let parsed = serde_json::from_slice(unsafe { CStr::from_ptr(offer) }.to_bytes()).unwrap();
    unsafe { sb_string_free(offer) };
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_read_timeout(Some(Duration::from_millis(5))).unwrap();
    let local = socket.local_addr().unwrap();
    let mut shed = rtc(local, Instant::now());
    let answer = shed.sdp_api().accept_offer(parsed).unwrap();
    let answer = CString::new(serde_json::to_string(&answer).unwrap()).unwrap();
    assert!(unsafe { sb_client_start(client, answer.as_ptr()) });

    let deadline = Instant::now() + Duration::from_secs(30);
    let (mut hello, mut copies, mut buf) = (None, 0, [0; 2000]);
    while copies < 2 && Instant::now() < deadline {
        match shed.poll_output().unwrap() {
            Output::Transmit(t) => {
                socket.send_to(&t.contents, t.destination).unwrap();
            }
            Output::Event(_) => {}
            Output::Timeout(_) => {
                let input = match socket.recv_from(&mut buf) {
                    Ok((n, source)) => {
                        // 22: the DTLS handshake.
                        if buf[0] == 22 && hello.get_or_insert_with(|| buf[..n].to_vec()) == &buf[..n] {
                            copies += 1;
                        }
                        receive(Instant::now(), source, local, &buf[..n])
                    }
                    Err(_) => Input::Timeout(Instant::now()),
                };
                let _ = shed.handle_input(input);
            }
        }
    }
    unsafe { sb_client_free(client) };
    assert!(copies >= 2, "the first DTLS packet came {copies} time(s)");
}
