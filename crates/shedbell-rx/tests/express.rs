//! The app's real core opens a session with one packet, from a shed that a bad network lies before.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::net::{SocketAddr, UdpSocket};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use shedbell_rx::express::{self, Opened, Side};
use shedbell_rx::{
    SB_STATE_ANSWERED, SB_STATE_INPUT_READY, SbClient, sb_client_express, sb_client_free, sb_client_send_input,
};
use str0m::channel::SctpInitData;
use str0m::net::{Protocol, Receive};
use str0m::{Event, Input, Output, RtcConfig};

const SALT: [u8; 16] = [7; 16];

extern "C" fn on_frame(_: *mut c_void, _: *const u8, _: usize, _: bool, _: f64, _: f64) {}
extern "C" fn on_state(states: *mut c_void, state: i32, detail: *const c_char) {
    let states = unsafe { &*states.cast::<Sender<(i32, String)>>() };
    let _ = states.send((state, unsafe { CStr::from_ptr(detail) }.to_string_lossy().into_owned()));
}

struct Phone {
    client: *mut SbClient,
    states: Receiver<(i32, String)>,
    sender: *mut Sender<(i32, String)>,
}

impl Phone {
    fn asks(shed: &UdpSocket) -> Self {
        let (sender, states) = channel();
        let sender = Box::into_raw(Box::new(sender));
        let host = CString::new("127.0.0.1").unwrap();
        let request = CString::new(r#"{"req":"r_1","w":402,"h":700}"#).unwrap();
        let port = shed.local_addr().unwrap().port();
        let client =
            unsafe { sb_client_express(host.as_ptr(), port, request.as_ptr(), sender.cast(), on_frame, on_state) };
        assert!(!client.is_null());
        Phone { client, states, sender }
    }

    /// The next of this kind.
    fn state(&self, wanted: i32) -> String {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let (state, detail) = self.states.recv_timeout(left).expect("the phone reports it");
            if state == wanted {
                return detail;
            }
        }
    }

    fn answer(&self) -> Value {
        serde_json::from_str(&self.state(SB_STATE_ANSWERED)).unwrap()
    }
}

impl Drop for Phone {
    fn drop(&mut self) {
        unsafe {
            sb_client_free(self.client);
            drop(Box::from_raw(self.sender));
        }
    }
}

fn socket() -> UdpSocket {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    socket
}

fn hello(shed: &UdpSocket) -> (Value, SocketAddr) {
    let mut buf = [0; 2000];
    let (n, phone) = shed.recv_from(&mut buf).expect("the phone asks");
    (serde_json::from_str(express::unpack(&buf[..n]).unwrap()).unwrap(), phone)
}

fn say(shed: &UdpSocket, phone: SocketAddr, answer: &Value) {
    shed.send_to(&express::pack(&answer.to_string()).unwrap(), phone).unwrap();
}

/// What the shed does with a question it gets: its end of the connection, and the welcome.
fn take(hello: &Value, phone: SocketAddr, session: &UdpSocket) -> (Opened, Value) {
    let bytes = |name: &str| express::from_hex(hello[name].as_str().unwrap()).unwrap();
    let mut init = SctpInitData::new();
    let own = init.local_init_chunk().unwrap();
    init.set_remote_init_chunk(bytes("init"));
    let local = session.local_addr().unwrap();
    let secret = express::session_secret(&bytes("key"), &SALT);
    let opened = express::open(RtcConfig::new(), Side::Shed, &secret, local, phone, init).unwrap();
    let welcome =
        json!({"t": "welcome", "port": local.port(), "salt": express::to_hex(&SALT), "init": express::to_hex(&own)});
    (opened, welcome)
}

#[test]
fn opens_although_the_first_question_is_lost_and_the_session_overtakes_the_answer() {
    let (shed, session) = (socket(), socket());
    session.set_read_timeout(Some(Duration::from_millis(5))).unwrap();
    let phone = Phone::asks(&shed);
    let sent = unsafe { sb_client_send_input(phone.client, c"{\"t\":\"text\",\"s\":\"typed early\"}".as_ptr()) };
    assert!(sent);
    let (first, _) = hello(&shed);
    let (again, source) = hello(&shed);
    assert_eq!(first, again, "the same question, so that the shed opens one session");
    assert_eq!(first["w"], 402);

    let (Opened { mut rtc, mut shortcut, .. }, welcome) = take(&again, source, &session);
    let local = session.local_addr().unwrap();
    let (mut buf, mut typed, mut welcomed) = ([0; 2000], None, false);
    let (began, mut names) = (Instant::now(), HashMap::new());
    while typed.is_none() && began.elapsed() < Duration::from_secs(10) {
        match rtc.poll_output().unwrap() {
            Output::Transmit(t) => {
                if !shortcut.take(&mut rtc, &t.contents) {
                    session.send_to(&t.contents, t.destination).unwrap();
                    if !welcomed {
                        std::thread::sleep(Duration::from_millis(20));
                        say(&shed, source, &welcome);
                        welcomed = true;
                    }
                }
            }
            Output::Event(Event::IceConnectionStateChange(state)) => shortcut.follow(state),
            Output::Event(Event::ChannelOpen(id, name)) => {
                names.insert(id, name);
            }
            Output::Event(Event::ChannelData(data)) if names.get(&data.id).is_none_or(|name| name != "tick") => {
                typed = Some(String::from_utf8(data.data.to_vec()).unwrap());
            }
            Output::Event(_) => {}
            Output::Timeout(_) => {
                let input = match session.recv_from(&mut buf) {
                    Ok((n, source)) => Input::Receive(
                        Instant::now(),
                        Receive {
                            proto: Protocol::Udp,
                            source,
                            destination: local,
                            contents: buf[..n].try_into().unwrap(),
                        },
                    ),
                    Err(_) => Input::Timeout(Instant::now()),
                };
                rtc.handle_input(input).unwrap();
            }
        }
    }
    assert!(welcomed);
    assert_eq!(phone.answer()["status"], 200);
    phone.state(SB_STATE_INPUT_READY);
    assert_eq!(typed.as_deref(), Some(r#"{"t":"text","s":"typed early"}"#));
}

#[test]
fn a_refusal_reaches_the_app_in_the_sheds_words() {
    let shed = socket();
    let phone = Phone::asks(&shed);
    let (_, source) = hello(&shed);
    // Nobody else can refuse for the shed.
    say(&socket(), source, &json!({"t": "refused", "status": 404, "text": "forged"}));
    say(&shed, source, &json!({"t": "refused", "status": 422, "text": "The shed's screen is locked."}));
    assert_eq!(phone.answer(), json!({"status": 422, "text": "The shed's screen is locked."}));
}

#[test]
fn silence_sends_the_app_the_usual_way_with_the_key_that_is_void() {
    let shed = socket();
    let phone = Phone::asks(&shed);
    let (question, _) = hello(&shed);
    let began = Instant::now();
    assert_eq!(phone.answer(), json!({"status": 0, "text": question["key"]}));
    assert!(began.elapsed() < Duration::from_secs(3));
}

#[test]
fn leaving_does_not_wait_for_an_answer() {
    let shed = socket();
    let phone = Phone::asks(&shed);
    hello(&shed);
    let began = Instant::now();
    drop(phone);
    assert!(began.elapsed() < Duration::from_millis(500), "{:?}", began.elapsed());
}
