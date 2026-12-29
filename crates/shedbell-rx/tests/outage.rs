//! The picture after the network was gone for a moment. A minimal str0m "shed" on loopback streams a
//! page, then neither sends nor hears anything for a while.

use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char, c_void};
use std::net::{SocketAddr, UdpSocket};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use shedbell_rx::{SbClient, sb_client_free, sb_client_new, sb_client_start, sb_string_free};
use str0m::channel::ChannelId;
use str0m::media::{MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc, RtcConfig};

/// 60 frames a second, four packets each.
const FRAME_EVERY: Duration = Duration::from_micros(16_667);
const FRAME_BYTES: usize = 4000;
const TICK_EVERY: Duration = Duration::from_millis(30);
const KEYFRAME_TRAVEL: Duration = Duration::from_millis(300);

/// RTP times of the frames the app got.
type Shown = Mutex<Vec<u32>>;

extern "C" fn on_frame(ctx: *mut c_void, data: *const u8, len: usize, _: bool, rtp_ms: f64, _: f64) {
    let mut shown = unsafe { &*ctx.cast::<Shown>() }.lock().unwrap();
    // A decoder can't start without the parameter sets.
    if !shown.is_empty() || unsafe { std::slice::from_raw_parts(data, len) }.starts_with(&[0, 0, 0, 1, 0x67]) {
        shown.push((rtp_ms * 90.0).round() as u32);
    }
}

extern "C" fn on_state(_: *mut c_void, _: i32, _: *const c_char) {}

struct Shed {
    rtc: Rtc,
    socket: UdpSocket,
    client: *mut SbClient,
    shown: Box<Shown>,
    mid: Option<Mid>,
    tick: Option<ChannelId>,
    connected: Option<Instant>,
    keyframe: bool,
    keyframes_asked: usize,
    /// When the last frame and the last tick went out, and that frame's RTP time.
    sent: Instant,
    ticked: Instant,
    newest: u32,
    offline: bool,
    lose_next_video: bool,
    /// How long packets take to the phone, and those on their way.
    travel: Duration,
    travelling: VecDeque<(Instant, Vec<u8>, SocketAddr)>,
    changes: usize,
    /// When the first frame went out.
    begun: Option<Instant>,
    /// Ignores requests for a keyframe.
    deaf: bool,
    /// Ticks like a shed from before the ticks named the last frame.
    old: bool,
}

impl Shed {
    /// Connects a phone and shows it a first picture.
    fn start() -> Self {
        let mut shed = Self::connect();
        shed.change();
        shed.until_current(Duration::from_secs(5)).expect("a first picture");
        shed
    }

    fn connect() -> Self {
        let shown = Box::new(Shown::default());
        let (host, mut offer) = (CString::new("127.0.0.1").unwrap(), std::ptr::null_mut());
        let ctx = (&raw const *shown).cast_mut().cast();
        let client = unsafe { sb_client_new(host.as_ptr(), ctx, on_frame, on_state, &mut offer) };
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut rtc = RtcConfig::new().clear_codecs().enable_h264(true).build(Instant::now());
        rtc.add_local_candidate(Candidate::host(socket.local_addr().unwrap(), "udp").unwrap());
        let offer_json = unsafe { CStr::from_ptr(offer) }.to_string_lossy().into_owned();
        unsafe { sb_string_free(offer) };
        let answer = rtc.sdp_api().accept_offer(serde_json::from_str(&offer_json).unwrap()).unwrap();
        let answer = CString::new(serde_json::to_string(&answer).unwrap()).unwrap();
        assert!(unsafe { sb_client_start(client, answer.as_ptr()) });
        let now = Instant::now();
        let mut shed = Self {
            rtc, socket, client, shown, mid: None, tick: None, connected: None, keyframe: true,
            keyframes_asked: 0, sent: now, ticked: now, newest: 0, offline: false,
            lose_next_video: false, travel: Duration::ZERO, travelling: VecDeque::new(), changes: 0,
            begun: None, deaf: false, old: false,
        };
        while shed.connected.is_none() || shed.mid.is_none() || shed.tick.is_none() {
            assert!(now.elapsed() < Duration::from_secs(10), "never connected");
            shed.step();
        }
        shed
    }

    /// The page changes.
    fn change(&mut self) {
        let mut frame = Vec::new();
        if std::mem::take(&mut self.keyframe) {
            frame.extend([0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x1f, 0xaa, 0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80, 0, 0, 0, 1, 0x65]);
        } else {
            frame.extend([0, 0, 0, 1, 0x41]);
        }
        frame.resize(FRAME_BYTES, 7);
        let time = self.connected.unwrap().elapsed().as_micros() as u64 * 9 / 100;
        let writer = self.rtc.writer(self.mid.unwrap()).unwrap();
        let mut formats = writer.payload_params();
        let pt = formats.find(|p| p.spec().format.packetization_mode == Some(1)).unwrap().pt();
        drop(formats);
        writer.write(pt, Instant::now(), MediaTime::from_90khz(time), frame).unwrap();
        (self.sent, self.newest) = (Instant::now(), time as u32);
        self.changes += 1;
        self.begun.get_or_insert(self.sent);
    }

    /// Like the daemon: ticks while no video flows, and a keyframe of the still page when asked.
    fn step(&mut self) {
        if self.sent.elapsed() >= TICK_EVERY && self.ticked.elapsed() >= TICK_EVERY {
            self.ticked = Instant::now();
            if let Some(mut tick) = self.tick.and_then(|id| self.rtc.channel(id)) {
                let _ = if self.old { tick.write(true, &[0]) } else { tick.write(true, &self.newest.to_be_bytes()) };
            }
        }
        if self.keyframe && self.newest > 0 && self.sent.elapsed() >= Duration::from_millis(80) {
            self.change();
        }
        while let Some((_, packet, to)) = self.travelling.pop_front_if(|(at, ..)| *at <= Instant::now()) {
            self.socket.send_to(&packet, to).unwrap();
        }
        let timeout = match self.rtc.poll_output().unwrap() {
            Output::Timeout(at) => at,
            Output::Transmit(packet) => {
                // RTP, not RTCP (types 200 to 207).
                let video = packet.contents[0] >> 6 == 2 && !(200..208).contains(&packet.contents[1]);
                let lost = video && std::mem::take(&mut self.lose_next_video);
                if !self.offline && !lost {
                    self.travelling.push_back((Instant::now() + self.travel, packet.contents.to_vec(), packet.destination));
                }
                return;
            }
            Output::Event(event) => {
                match event {
                    Event::MediaAdded(media) => self.mid = Some(media.mid),
                    Event::Connected => self.connected = Some(Instant::now()),
                    Event::ChannelOpen(id, label) if label == "tick" => self.tick = Some(id),
                    Event::KeyframeRequest(_) => {
                        // The daemon takes the first keyframe for still on its way that long.
                        self.keyframe = !self.deaf && self.begun.is_none_or(|at| at.elapsed() >= KEYFRAME_TRAVEL);
                        self.keyframes_asked += 1;
                    }
                    _ => {}
                }
                return;
            }
        };
        let wait = timeout.saturating_duration_since(Instant::now());
        self.socket.set_read_timeout(Some(wait.clamp(Duration::from_micros(100), Duration::from_millis(2)))).unwrap();
        let mut buf = [0; 2000];
        let input = match self.socket.recv_from(&mut buf) {
            Ok(_) if self.offline => return,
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
    }

    fn still(&mut self, time: Duration) {
        let start = Instant::now();
        while start.elapsed() < time {
            self.step();
        }
    }

    /// Returns how many frames it sent: a slow machine manages fewer.
    fn moving(&mut self, time: Duration) -> usize {
        let (start, mut frames) = (Instant::now(), 0);
        while start.elapsed() < time {
            if self.sent.elapsed() >= FRAME_EVERY {
                self.change();
                frames += 1;
            }
            self.step();
        }
        frames
    }

    /// Runs until the phone shows what the shed last sent, and says how long that took.
    fn until_current(&mut self, limit: Duration) -> Option<Duration> {
        let start = Instant::now();
        while start.elapsed() < limit {
            if self.shown.lock().unwrap().last().is_some_and(|shown| *shown >= self.newest) {
                return Some(start.elapsed());
            }
            self.step();
        }
        None
    }
}

impl Drop for Shed {
    fn drop(&mut self) {
        unsafe { sb_client_free(self.client) };
    }
}

/// More gets lost than can be repaired: the phone needs a keyframe, and must not sit on it.
#[test]
fn a_moving_page_is_back_soon_after_an_outage() {
    let mut shed = Shed::start();
    shed.moving(Duration::from_millis(500));
    shed.offline = true;
    shed.moving(Duration::from_secs(1));
    shed.offline = false;
    let (back, before) = (Instant::now(), shed.newest);
    while shed.shown.lock().unwrap().last().is_none_or(|shown| *shown <= before) {
        assert!(back.elapsed() < Duration::from_secs(5), "the picture never came back");
        shed.moving(Duration::from_millis(5));
    }
    let took = back.elapsed();
    println!("moving page: picture back {took:?} after the outage");
    assert!(took < Duration::from_secs(1), "picture back only after {took:?}");
    assert_eq!(shed.keyframes_asked, 1);
}

/// Just under 100 packets get lost. That could be repaired, but the first ones are out of str0m's reach
/// before it asks for anything.
#[test]
fn a_moving_page_is_back_soon_after_a_dropout_too_long_for_repairs() {
    let mut shed = Shed::start();
    shed.moving(Duration::from_millis(500));
    shed.offline = true;
    for _ in 0..24 {
        shed.change();
        shed.still(Duration::from_millis(5));
    }
    shed.offline = false;
    let (back, before) = (Instant::now(), shed.newest);
    (0..3).for_each(|_| shed.change());
    while shed.shown.lock().unwrap().last().is_none_or(|shown| *shown <= before) {
        assert!(back.elapsed() < Duration::from_secs(5), "the picture never came back");
        shed.moving(Duration::from_millis(5));
    }
    let took = back.elapsed();
    println!("moving page: picture back {took:?} after the dropout");
    assert!(took < Duration::from_millis(500), "picture back only after {took:?}");
}

/// Nothing follows the lost change, so no gap gives it away.
#[test]
fn a_change_lost_in_an_outage_shows_on_a_still_page() {
    let mut shed = Shed::start();
    shed.still(Duration::from_millis(500));
    shed.offline = true;
    shed.change();
    shed.still(Duration::from_millis(600));
    shed.offline = false;
    let took = shed.until_current(Duration::from_secs(5)).expect("the lost change never showed");
    println!("still page: lost change shows {took:?} after the outage");
    assert!(took < Duration::from_secs(1), "lost change showed only after {took:?}");
    // And then all is quiet.
    let asked = shed.keyframes_asked;
    shed.still(Duration::from_millis(700));
    assert_eq!(shed.keyframes_asked, asked);
}

/// On a lossy link the next change usually gets the lost one repaired. A keyframe is many more packets,
/// so the phone only asks for one when the page stays still. A machine that stalls for a moment makes a
/// real dropout of the short gap, and the phone rightly asks sooner. That doesn't happen every time.
#[test]
fn a_change_lost_without_a_dropout_waits_for_the_next() {
    let waited = (0..5).any(|_| {
        let mut shed = Shed::start();
        shed.still(Duration::from_millis(500));
        shed.offline = true;
        shed.change();
        shed.still(Duration::from_millis(60));
        shed.offline = false;
        shed.still(Duration::from_millis(1200));
        let too_soon = shed.keyframes_asked;
        shed.until_current(Duration::from_secs(3)).expect("the lost change never showed");
        assert_eq!(shed.keyframes_asked, 1);
        too_soon == 0
    });
    assert!(waited, "asked for a keyframe although the next change may repair the lost one");
}

/// Little enough gets lost to be repaired, without a keyframe.
#[test]
fn a_short_gap_is_repaired() {
    let mut shed = Shed::start();
    let before = shed.moving(Duration::from_millis(300));
    shed.offline = true;
    let lost = shed.moving(Duration::from_millis(60));
    shed.offline = false;
    let after = shed.moving(Duration::from_millis(200));
    shed.until_current(Duration::from_millis(500)).expect("the repaired picture");
    assert_eq!(shed.keyframes_asked, 0);
    assert!(lost > 0);
    // And the first picture.
    assert_eq!(shed.shown.lock().unwrap().len(), 1 + before + lost + after, "every single frame");
}

/// The very first packet names the picture's format. str0m doesn't ask for it again: for all it knows,
/// the first packet that arrived was the first one sent.
#[test]
fn a_lost_first_packet_hardly_delays_the_first_picture() {
    let mut shed = Shed::connect();
    shed.lose_next_video = true;
    shed.change();
    let took = shed.until_current(Duration::from_secs(5)).expect("a first picture");
    println!("first packet lost: first picture after {took:?}");
    assert!(took < Duration::from_secs(1), "first picture only after {took:?}");
    assert_eq!(shed.keyframes_asked, 1);
}

/// Requests that bring nothing must not add up on a link that is bad already.
#[test]
fn asks_less_and_less_often_in_vain() {
    let mut shed = Shed::start();
    shed.still(Duration::from_millis(500));
    shed.deaf = true;
    shed.offline = true;
    shed.change();
    shed.still(Duration::from_millis(300));
    shed.offline = false;
    // At once, then after 1 and 2 more seconds.
    shed.still(Duration::from_millis(3700));
    assert_eq!(shed.keyframes_asked, 3);
    shed.deaf = false;
    // The next one, plus str0m's 2 s for a gap that is too old to be repaired.
    shed.until_current(Duration::from_secs(8)).expect("the lost change");
}

/// Older sheds send ticks that say nothing.
#[test]
fn an_older_shed_is_not_asked_for_anything() {
    let mut shed = Shed::start();
    shed.old = true;
    for _ in 0..3 {
        shed.still(Duration::from_millis(600));
        shed.change();
        shed.until_current(Duration::from_millis(500)).expect("the change");
    }
    assert_eq!(shed.keyframes_asked, 0);
}

/// On a slow round trip more than 100 newer packets arrive before the repairs do. str0m only hands those
/// out raw, so this also tells when an update of it changes that.
#[test]
fn late_repairs_still_count() {
    let mut shed = Shed::start();
    shed.travel = Duration::from_millis(300);
    shed.moving(Duration::from_millis(500));
    shed.offline = true;
    shed.moving(Duration::from_millis(250));
    shed.offline = false;
    shed.moving(Duration::from_millis(700));
    shed.until_current(Duration::from_secs(1)).expect("the repaired picture");
    assert_eq!(shed.keyframes_asked, 0);
    assert_eq!(shed.shown.lock().unwrap().len(), shed.changes, "every single frame");
}
