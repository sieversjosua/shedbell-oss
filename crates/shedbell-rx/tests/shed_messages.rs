//! Messages the shed sends on the `input` channel reach the app as `SB_STATE_MESSAGE`.
//! A minimal str0m "shed" on loopback answers the core's offer, sends a clipboard note and then
//! falls silent, which the app must hear about soon.

use std::ffi::{CStr, CString, c_char, c_void};
use std::net::UdpSocket;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use shedbell_rx::{
    SB_STATE_DISCONNECTED, SB_STATE_MESSAGE, SB_STATE_QUIET, SbClient, sb_client_free, sb_client_new,
    sb_client_send_input, sb_client_start, sb_string_free,
};
use str0m::change::SdpOffer;
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc, RtcConfig};

const NOTE: &str = r#"{"t":"clipboard","len":46}"#;
const BYE: &str = r#"{"t":"bye"}"#;

static MESSAGES: Mutex<Vec<String>> = Mutex::new(Vec::new());
static SILENCE: Mutex<Vec<(i32, Instant)>> = Mutex::new(Vec::new());

extern "C" fn on_frame(_: *mut c_void, _: *const u8, _: usize, _: bool, _: f64, _: f64) {}

extern "C" fn on_state(_: *mut c_void, state: i32, detail: *const c_char) {
    if state == SB_STATE_MESSAGE {
        let text = unsafe { CStr::from_ptr(detail) }.to_string_lossy().into_owned();
        MESSAGES.lock().unwrap().push(text);
    } else if state == SB_STATE_QUIET || state == SB_STATE_DISCONNECTED {
        SILENCE.lock().unwrap().push((state, Instant::now()));
    }
}

extern "C" fn ignore_state(_: *mut c_void, _: i32, _: *const c_char) {}

/// The shed's end of a session, on loopback.
struct Shed {
    rtc: Rtc,
    socket: UdpSocket,
}

impl Shed {
    fn answer(client: *mut SbClient, offer: SdpOffer) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut rtc = RtcConfig::new().clear_codecs().enable_h264(true).build(Instant::now());
        rtc.add_local_candidate(Candidate::host(socket.local_addr().unwrap(), "udp").unwrap());
        let answer = rtc.sdp_api().accept_offer(offer).unwrap();
        let answer = CString::new(serde_json::to_string(&answer).unwrap()).unwrap();
        assert!(unsafe { sb_client_start(client, answer.as_ptr()) });
        Self { rtc, socket }
    }

    /// Sends or receives one thing; returns what happened, if anything did.
    fn step(&mut self) -> Option<Event> {
        let timeout = match self.rtc.poll_output().unwrap() {
            Output::Timeout(t) => t,
            Output::Transmit(t) => {
                self.socket.send_to(&t.contents, t.destination).unwrap();
                return None;
            }
            Output::Event(event) => return Some(event),
        };
        let wait = timeout
            .saturating_duration_since(Instant::now())
            .clamp(Duration::from_millis(1), Duration::from_millis(50));
        self.socket.set_read_timeout(Some(wait)).unwrap();
        let mut buf = vec![0u8; 2000];
        let input = match self.socket.recv_from(&mut buf) {
            Ok((n, source)) => Input::Receive(
                Instant::now(),
                Receive {
                    proto: Protocol::Udp,
                    source,
                    destination: self.socket.local_addr().unwrap(),
                    contents: buf[..n].try_into().unwrap(),
                },
            ),
            Err(_) => Input::Timeout(Instant::now()),
        };
        let _ = self.rtc.handle_input(input);
        None
    }

    fn settle(&mut self) {
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            self.step();
        }
    }
}

#[test]
fn clipboard_note_and_silence_reach_the_app() {
    let host = CString::new("127.0.0.1").unwrap();
    let mut offer_ptr: *mut c_char = std::ptr::null_mut();
    let client = unsafe {
        sb_client_new(host.as_ptr(), std::ptr::null_mut(), on_frame, on_state, &mut offer_ptr)
    };
    assert!(!client.is_null());
    let offer = unsafe { CStr::from_ptr(offer_ptr) }.to_string_lossy().into_owned();
    unsafe { sb_string_free(offer_ptr) };
    let offer: SdpOffer = serde_json::from_str(&offer).unwrap();

    let mut shed = Shed::answer(client, offer);
    let deadline = Instant::now() + Duration::from_secs(10);
    // Goes on a little after the note, until the `tick` channel is open too.
    let mut noted = None;
    while Instant::now() < deadline && noted.is_none_or(|at: Instant| at.elapsed() < Duration::from_millis(500)) {
        if noted.is_none() && !MESSAGES.lock().unwrap().is_empty() {
            noted = Some(Instant::now());
        }
        if let Some(Event::ChannelOpen(id, label)) = shed.step() {
            if label == "input" {
                shed.rtc.channel(id).unwrap().write(false, NOTE.as_bytes()).unwrap();
            }
        }
    }

    // The shed is gone from here on.
    let gone = Instant::now();
    while gone.elapsed() < Duration::from_secs(8) && SILENCE.lock().unwrap().len() < 2 {
        std::thread::sleep(Duration::from_millis(50));
    }
    unsafe { sb_client_free(client) };
    let silence = SILENCE.lock().unwrap();
    assert_eq!(silence.iter().map(|(state, _)| *state).collect::<Vec<_>>(), [SB_STATE_QUIET, SB_STATE_DISCONNECTED]);
    assert!(silence[0].1 - gone < Duration::from_secs(2));
    assert_eq!(MESSAGES.lock().unwrap().as_slice(), [NOTE.to_string()]);
}

/// Leaving frees the client at once; what was queued right before must still reach the shed.
#[test]
fn last_words_reach_the_shed() {
    let host = CString::new("127.0.0.1").unwrap();
    let mut offer_ptr: *mut c_char = std::ptr::null_mut();
    let client = unsafe {
        sb_client_new(host.as_ptr(), std::ptr::null_mut(), on_frame, ignore_state, &mut offer_ptr)
    };
    let offer = unsafe { CStr::from_ptr(offer_ptr) }.to_string_lossy().into_owned();
    unsafe { sb_string_free(offer_ptr) };
    let mut shed = Shed::answer(client, serde_json::from_str(&offer).unwrap());
    let mut client = Some(client);
    let (mut input, mut heard) = (None, None);
    let deadline = Instant::now() + Duration::from_secs(10);
    while heard.is_none() && Instant::now() < deadline {
        match shed.step() {
            Some(Event::ChannelOpen(id, label)) if label == "input" => {
                input = Some(id);
                // The phone's end opens with this message.
                shed.rtc.channel(id).unwrap().write(false, NOTE.as_bytes()).unwrap();
                shed.settle();
                let client = client.take().unwrap();
                let bye = CString::new(BYE).unwrap();
                assert!(unsafe { sb_client_send_input(client, bye.as_ptr()) });
                unsafe { sb_client_free(client) };
            }
            // The phone's keep-alives come on a channel of their own, at any time.
            Some(Event::ChannelData(data)) if Some(data.id) == input => heard = Some(String::from_utf8(data.data).unwrap()),
            _ => {}
        }
    }
    assert_eq!(heard.as_deref(), Some(BYE));
}
