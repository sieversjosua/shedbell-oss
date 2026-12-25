//! Puts video packets back together into frames. str0m can do that too, but with one fixed time for
//! two different waits: a short one drops keyframes that take longer than that to arrive on a slow
//! link, a long one leaves the picture frozen for that long after every outage. Here nothing that
//! may still arrive is given up, and a complete keyframe shows at once, whatever is missing before it.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use str0m::format::CodecExtra;
use str0m::unversioned::{Depacketizer, H264Depacketizer};

/// str0m asks again only for what is missing among the last 100 packets.
const REPAIRABLE: i64 = 100;
/// Repairs take a round trip, another 33 ms for each request that gets lost on the way, and on a full
/// link the wait in its queue. A keyframe asked for too early only makes that queue longer.
const REPAIR_TIME: Duration = Duration::from_secs(1);
/// What the shed happens to repeat while it measures a new connection arrives within this.
const REPEAT_TIME: Duration = Duration::from_millis(40);
/// The last packets of a frame arrive well within this after the ones before them.
const LAST_WORD: Duration = Duration::from_millis(500);
/// A keyframe that began to arrive less than this ago is worth waiting for: on a slow link another one
/// would only queue up behind it.
const KEYFRAME_TIME: Duration = Duration::from_secs(2);
const MAX_WAITING: usize = 4096;

/// A packet as sent, whether it arrived as such or as a repair.
pub struct Packet {
    pub seq: u16,
    /// RTP time (90 kHz).
    pub time: u32,
    /// The last one of its frame.
    pub last: bool,
    pub payload: Vec<u8>,
    pub arrived: Instant,
}

pub struct Frame {
    pub data: Vec<u8>,
    pub keyframe: bool,
    pub rtp_ms: f64,
    /// When its first packet arrived.
    pub received: Instant,
}

#[derive(Default)]
pub struct Frames {
    waiting: BTreeMap<i64, Packet>,
    /// Number and time of the newest packet so far, counted on where RTP's own start over.
    newest: Option<(i64, i64)>,
    /// The packet the next frame starts with; None until a keyframe begins.
    next: Option<i64>,
    /// Since when a missing packet holds up the picture.
    held_since: Option<Instant>,
    /// RTP time of the last frame shown, and when the last packet arrived.
    shown: Option<u32>,
    arrived: Option<Instant>,
}

impl Frames {
    pub fn push(&mut self, packet: Packet) {
        let (last_seq, last_time) = self.newest.unwrap_or((packet.seq.into(), packet.time.into()));
        let seq = last_seq + i64::from(packet.seq.wrapping_sub(last_seq as u16) as i16);
        if seq >= last_seq {
            let time = last_time + i64::from(packet.time.wrapping_sub(last_time as u32) as i32);
            self.newest = Some((seq, time));
        }
        if self.next.is_some_and(|next| seq < next) {
            return;
        }
        self.arrived = Some(packet.arrived);
        if self.waiting.len() == MAX_WAITING {
            self.waiting.clear();
            self.next = None;
        }
        if self.next.is_none() && begins_keyframe(&packet) {
            self.skip_to(seq);
        }
        self.waiting.insert(seq, packet);
    }

    /// The next frame that can be shown: the one after the last, or a keyframe further on.
    pub fn take(&mut self) -> Option<Frame> {
        let next = self.next?;
        let (start, end) = self.end_of(next).map(|end| (next, end)).or_else(|| {
            let mut starts = self.waiting.iter().rev().filter(|(_, packet)| begins_keyframe(packet));
            starts.find_map(|(start, _)| Some((*start, self.end_of(*start)?)))
        })?;
        let frame = self.assemble(start, end);
        let time = self.waiting.get(&end).map(|packet| packet.time);
        self.skip_to(end + 1);
        if frame.is_some() {
            self.shown = time;
        } else {
            self.next = None;
        }
        frame
    }

    /// Whether only a new keyframe brings the picture back.
    pub fn stuck(&mut self, now: Instant) -> bool {
        let Some((last, _)) = self.waiting.last_key_value() else { return false };
        let Some(next) = self.next else {
            // Without the start of a keyframe nothing can be shown, and str0m neither asks for it again
            // nor takes it late: for all it knows, the first packet it got was the first one sent.
            let since = *self.held_since.get_or_insert(now);
            return now.saturating_duration_since(since) >= REPEAT_TIME;
        };
        let missing_from = |start: i64| last + 1 - start - self.waiting.range(start..).count() as i64;
        let missing = missing_from(next);
        let keyframe = self.waiting.iter().rfind(|(_, packet)| begins_keyframe(packet));
        let coming = keyframe.is_some_and(|(start, packet)| {
            missing_from(*start) <= REPAIRABLE && now.saturating_duration_since(packet.arrived) < KEYFRAME_TIME
        });
        if missing == 0 {
            self.held_since = None;
            return false;
        }
        let since = *self.held_since.get_or_insert(now);
        !coming && (missing > REPAIRABLE || now.saturating_duration_since(since) >= REPAIR_TIME)
    }

    /// Whether `newest`, the RTP time of the last frame the shed sent, got lost completely. On a page
    /// that is still again no later packet gives that away.
    pub fn missed(&self, newest: u32, now: Instant) -> bool {
        self.shown.is_none_or(|shown| newest.wrapping_sub(shown) as i32 > 0)
            && self.arrived.is_none_or(|at| now.saturating_duration_since(at) >= LAST_WORD)
    }

    fn skip_to(&mut self, seq: i64) {
        self.waiting = self.waiting.split_off(&seq);
        self.next = Some(seq);
        self.held_since = None;
    }

    /// The last packet of the frame starting at `start`, if all of it is here.
    fn end_of(&self, start: i64) -> Option<i64> {
        let mut run = self.waiting.range(start..).zip(start..).take_while(|((seq, _), expected)| *seq == expected);
        run.find(|((_, packet), _)| packet.last).map(|(_, seq)| seq)
    }

    fn assemble(&self, start: i64, end: i64) -> Option<Frame> {
        let (mut data, mut extra) = (Vec::new(), CodecExtra::None);
        let mut depacketizer = H264Depacketizer::default();
        // Empty packets are padding.
        for packet in self.waiting.range(start..=end).map(|(_, packet)| packet).filter(|p| !p.payload.is_empty()) {
            depacketizer.depacketize(&packet.payload, &mut data, &mut extra).ok()?;
        }
        let ((_, time), last) = (self.newest?, self.waiting.get(&end)?);
        Some(Frame {
            data,
            keyframe: matches!(extra, CodecExtra::H264(e) if e.is_keyframe),
            rtp_ms: (time + i64::from(last.time.wrapping_sub(time as u32) as i32)) as f64 / 90.0,
            received: self.waiting.range(start..=end).map(|(_, packet)| packet.arrived).min()?,
        })
    }
}

/// Keyframes start with their parameter sets, alone (type 7) or bundled (24).
fn begins_keyframe(packet: &Packet) -> bool {
    let kind = |at: usize| packet.payload.get(at).map(|byte| byte & 0x1f);
    kind(0) == Some(7) || kind(0) == Some(24) && kind(3) == Some(7)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &[u8] = &[24, 0, 1, 0x67, 0, 1, 0x68];
    const IDR: &[u8] = &[0x65, 1];
    const DELTA: &[u8] = &[0x41, 1];
    const NONE: [u64; 0] = [];

    struct Line {
        frames: Frames,
        start: Instant,
    }

    impl Line {
        fn at(&self, ms: u64) -> Instant {
            self.start + Duration::from_millis(ms)
        }

        /// A packet of the frame `time` arrives; returns the times of the frames that show.
        fn arrive(&mut self, ms: u64, seq: u16, time: u32, payload: &[u8], last: bool) -> Vec<u64> {
            let arrived = self.at(ms);
            self.frames.push(Packet { seq, time: time.wrapping_mul(90), last, payload: payload.into(), arrived });
            std::iter::from_fn(|| self.frames.take()).map(|frame| frame.rtp_ms.round() as u64).collect()
        }

        fn stuck(&mut self, ms: u64) -> bool {
            self.frames.stuck(self.at(ms))
        }
    }

    /// A keyframe (packets 1 and 2) has shown.
    fn line() -> Line {
        let mut line = Line { frames: Frames::default(), start: Instant::now() };
        assert_eq!(line.arrive(0, 1, 0, KEY, false), NONE);
        assert_eq!(line.arrive(0, 2, 0, IDR, true), [0]);
        line
    }

    #[test]
    fn waits_for_a_repair_and_keeps_the_order() {
        let mut line = line();
        assert_eq!(line.arrive(20, 4, 20, DELTA, true), NONE);
        assert_eq!(line.arrive(40, 5, 40, DELTA, true), NONE);
        assert!(!line.stuck(40) && !line.stuck(400), "the repair is on its way");
        assert_eq!(line.arrive(410, 3, 10, DELTA, true), [10, 20, 40]);
        assert_eq!(line.arrive(415, 3, 10, DELTA, true), NONE, "a duplicate");
        assert!(!line.stuck(2000));
        line.arrive(2000, 7, 60, DELTA, true);
        assert!(!line.stuck(2000) && !line.stuck(2900) && line.stuck(3100), "this one won't come any more");
    }

    #[test]
    fn a_keyframe_ends_an_outage_at_once() {
        let mut line = line();
        assert_eq!(line.arrive(1000, 300, 1000, DELTA, true), NONE);
        assert!(line.stuck(1000), "too much is missing to be repaired");
        assert!(line.stuck(1020), "and stays so until a keyframe comes");
        // Half a frame, repaired: it used to hold up everything after it for two seconds.
        line.arrive(1030, 250, 900, DELTA, true);
        line.arrive(1040, 301, 1040, KEY, false);
        assert!(!line.stuck(2900) && line.stuck(3100), "the keyframe is coming");
        assert_eq!(line.arrive(3200, 302, 1040, IDR, true), [1040]);
        assert_eq!(line.arrive(3210, 303, 1050, DELTA, true), [1050]);
        assert!(!line.stuck(5000));
    }

    #[test]
    fn a_keyframe_may_take_its_time() {
        let mut line = Line { frames: Frames::default(), start: Instant::now() };
        assert_eq!(line.arrive(0, 9, 0, DELTA, true), NONE, "nothing to build on");
        line.arrive(1, 10, 5, KEY, false);
        for n in 1..500 {
            assert_eq!(line.arrive(u64::from(n) * 10, 10 + n, 5, IDR, false), NONE);
            assert!(!line.stuck(u64::from(n) * 10));
        }
        assert_eq!(line.arrive(5000, 510, 5, IDR, true), [5]);
    }

    #[test]
    fn asks_soon_without_the_start_of_a_keyframe() {
        let mut line = Line { frames: Frames::default(), start: Instant::now() };
        assert!(!line.stuck(0), "nothing sent yet");
        line.arrive(0, 2, 0, IDR, false);
        assert!(!line.stuck(0) && !line.stuck(30), "it may come again by itself");
        line.arrive(30, 1, 0, KEY, false);
        assert!(!line.stuck(100), "and here it is");
        assert_eq!(line.arrive(100, 3, 0, IDR, true), [0]);

        let mut line = Line { frames: Frames::default(), start: Instant::now() };
        line.arrive(0, 2, 0, IDR, true);
        assert!(!line.stuck(0) && line.stuck(50), "lost, and nobody asks for it again");
        line.arrive(90, 3, 90, KEY, false);
        assert!(!line.stuck(200), "the next one is coming");
        assert_eq!(line.arrive(200, 4, 90, IDR, true), [90]);
    }

    #[test]
    fn starts_over_after_a_broken_frame() {
        let mut line = line();
        // The end of a fragment type that nobody sends.
        assert_eq!(line.arrive(20, 3, 20, &[29, 0], true), NONE);
        assert!(line.frames.missed(20 * 90, line.at(600)), "it never showed");
        assert_eq!(line.arrive(30, 4, 30, DELTA, true), NONE, "nothing to build on");
        assert!(!line.stuck(30) && line.stuck(80));
        assert_eq!(line.arrive(100, 5, 100, KEY, true), [100]);
    }

    #[test]
    fn counts_on_when_numbers_start_over() {
        let mut line = Line { frames: Frames::default(), start: Instant::now() };
        let mut arrive = |seq: u16, time: u32, payload: &[u8]| {
            line.frames.push(Packet { seq, time, last: true, payload: payload.into(), arrived: line.start });
            line.frames.take().map(|frame| frame.rtp_ms.round() as u64)
        };
        assert_eq!(arrive(65_535, u32::MAX - 89, &[0x67]), Some(47_721_858));
        assert_eq!(arrive(0, 0, DELTA), Some(47_721_859));
        assert_eq!(arrive(1, 90, DELTA), Some(47_721_860));
    }

    #[test]
    fn notices_a_lost_last_change() {
        let line = line();
        assert!(!line.frames.missed(0, line.at(5000)));
        assert!(!line.frames.missed(u32::MAX, line.at(5000)), "a late tick, from before that frame");
        assert!(!line.frames.missed(900, line.at(100)), "may still be arriving");
        assert!(line.frames.missed(900, line.at(600)));
    }
}
