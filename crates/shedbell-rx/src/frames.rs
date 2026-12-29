//! Puts video packets back together into frames. str0m can do that too, but with one fixed time for
//! two different waits: a short one drops keyframes that take longer than that to arrive on a slow
//! link, a long one leaves the picture frozen for that long after every outage. Here nothing that
//! may still arrive is given up, and a complete keyframe shows at once, whatever is missing before it.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use crate::h264::{self, Unpacked};

/// str0m asks again only for what is missing among the last 100 packets, and only every 33 ms.
const REPAIRABLE: i64 = 100;
/// Repairs take a round trip, another 33 ms for each request that gets lost on the way, and on a full
/// link the wait in its queue. A keyframe asked for too early only makes that queue longer.
const REPAIR_TIME: Duration = Duration::from_secs(1);
/// What the shed happens to repeat while it measures a new connection arrives within this.
const REPEAT_TIME: Duration = Duration::from_millis(40);
/// A frame the shed sent is lost, not late, once no video arrived for this long after a dropout.
const VIDEO_PAUSE: Duration = Duration::from_millis(500);
/// The same without a dropout. The next change usually gets a single lost packet repaired, while a
/// keyframe is many packets that all have to make it through the same bad link.
const LONG_VIDEO_PAUSE: Duration = Duration::from_secs(2);
/// Hearing nothing for this long is a dropout: the shed sends something every 30 ms.
const DROPOUT: Duration = Duration::from_millis(200);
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
    /// Missing packets that str0m hasn't asked for yet, but still can.
    unasked: BTreeSet<i64>,
    /// The newest packet that it can't ask for any more and never did. Others may still be on their way,
    /// also long after they left its reach.
    lost: Option<i64>,
    /// The packet the next frame starts with; None until a keyframe begins.
    next: Option<i64>,
    /// RTP time of the last frame shown, and when the last packet arrived.
    shown: Option<u32>,
    arrived: Option<Instant>,
    /// When anything last arrived, and whether the network dropped out since the last frame shown.
    heard: Option<Instant>,
    dropped_out: bool,
}

impl Frames {
    /// Anything arrived from the shed, video or not.
    pub fn heard(&mut self, now: Instant) {
        self.dropped_out |= self.heard.is_some_and(|at| now.saturating_duration_since(at) >= DROPOUT);
        self.heard = Some(now);
    }

    pub fn push(&mut self, packet: Packet) {
        let (last_seq, last_time) = self.newest.unwrap_or((packet.seq.into(), packet.time.into()));
        let seq = last_seq + i64::from(packet.seq.wrapping_sub(last_seq as u16) as i16);
        if seq >= last_seq {
            let time = last_time + i64::from(packet.time.wrapping_sub(last_time as u32) as i32);
            self.newest = Some((seq, time));
            let reach = seq - REPAIRABLE;
            self.unasked.extend((last_seq + 1).max(reach)..seq);
            let beyond = self.unasked.range(..reach).next_back().copied();
            self.lost = self.lost.max(beyond).max((last_seq + 1 < reach).then_some(reach - 1));
            self.unasked = self.unasked.split_off(&reach);
        }
        self.unasked.remove(&seq);
        // A repeat brings nothing new and must not look like it: the shed also sends those to measure the link.
        if self.next.is_some_and(|next| seq < next) || self.waiting.contains_key(&seq) {
            return;
        }
        self.arrived = Some(packet.arrived);
        if self.waiting.len() == MAX_WAITING {
            self.waiting.clear();
            self.next = None;
        }
        let begins = self.begins_keyframe(seq, &packet);
        self.waiting.insert(seq, packet);
        if self.next.is_none() && begins {
            self.skip_to(seq);
        }
    }

    /// str0m asked the shed to send this packet again.
    pub fn asked(&mut self, seq: u16) {
        if let Some((newest, _)) = self.newest {
            self.unasked.remove(&(newest + i64::from(seq.wrapping_sub(newest as u16) as i16)));
        }
    }

    /// The next frame that can be shown: the one after the last, or a keyframe further on.
    pub fn take(&mut self) -> Option<Frame> {
        let (start, end) =
            self.next.and_then(|next| Some((next, self.end_of(next)?))).or_else(|| self.keyframe())?;
        let frame = self.assemble(start, end);
        let time = self.waiting.get(&end).map(|packet| packet.time);
        self.skip_to(end + 1);
        if frame.is_some() {
            self.shown = time;
            self.dropped_out = false;
        } else {
            self.next = None;
        }
        frame
    }

    /// Whether only a new keyframe brings the picture back.
    pub fn stuck(&mut self, now: Instant) -> bool {
        let (Some((_, first)), Some((last, _))) = (self.waiting.first_key_value(), self.waiting.last_key_value())
        else {
            return false;
        };
        let older = |packet: &Packet, than| now.saturating_duration_since(packet.arrived) >= than;
        let hopeless = if let Some(next) = self.next {
            // Many, although all were asked for: the link is full and drops the repairs too.
            let missing = last + 1 - next - self.waiting.len() as i64;
            // The packet after the gap: the gap shows since it is here.
            let after = self.waiting.iter().zip(next..).find(|((seq, _), expected)| *seq != expected);
            missing > REPAIRABLE
                || self.lost.is_some_and(|lost| lost >= next)
                || after.is_some_and(|((_, packet), _)| older(packet, REPAIR_TIME))
        } else {
            // Without the start of a keyframe nothing can be shown, and str0m neither asks for it again
            // nor takes it late: for all it knows, the first packet it got was the first one sent.
            older(first, REPEAT_TIME)
        };
        if !hopeless {
            return false;
        }
        // A newer keyframe may be on its way. On a slow link another one would only queue up behind it.
        let keyframe = self.waiting.iter().rfind(|(seq, packet)| self.begins_keyframe(**seq, packet));
        let Some(start) = keyframe.map(|(start, _)| *start).filter(|start| self.next != Some(*start)) else {
            return true;
        };
        self.skip_to(start);
        self.stuck(now)
    }

    /// Whether `newest`, the RTP time of the last frame the shed sent, got lost completely. On a page
    /// that is still again no later packet gives that away.
    pub fn missed(&self, newest: u32, now: Instant) -> bool {
        let pause = if self.dropped_out || self.shown.is_none() { VIDEO_PAUSE } else { LONG_VIDEO_PAUSE };
        self.shown.is_none_or(|shown| newest.wrapping_sub(shown) as i32 > 0)
            && self.arrived.is_none_or(|at| now.saturating_duration_since(at) >= pause)
    }

    fn skip_to(&mut self, seq: i64) {
        self.waiting = self.waiting.split_off(&seq);
        self.next = Some(seq);
    }

    /// The last packet of the frame starting at `start`, if all of it is here.
    fn end_of(&self, start: i64) -> Option<i64> {
        let mut run = self.waiting.range(start..).zip(start..).take_while(|((seq, _), expected)| *seq == expected);
        run.find(|((_, packet), _)| packet.last).map(|(_, seq)| seq)
    }

    /// The newest keyframe that is here completely.
    fn keyframe(&self) -> Option<(i64, i64)> {
        let (mut found, mut start, mut expected) = (None, None, None);
        for (&seq, packet) in &self.waiting {
            if expected != Some(seq) {
                start = None;
            }
            if start.is_none() && self.begins_keyframe(seq, packet) {
                start = Some(seq);
            }
            if packet.last {
                found = start.take().map(|start| (start, seq)).or(found);
            }
            expected = Some(seq + 1);
        }
        found
    }

    /// Keyframes start with their parameter sets. An encoder that sends those only once starts with the
    /// picture itself, but then the end of the frame before must be here: otherwise they got lost.
    fn begins_keyframe(&self, seq: i64, packet: &Packet) -> bool {
        h264::begins_parameters(&packet.payload)
            || h264::begins_picture(&packet.payload) && self.waiting.get(&(seq - 1)).is_some_and(|before| before.last)
    }

    fn assemble(&self, start: i64, end: i64) -> Option<Frame> {
        let mut unpacked = Unpacked::default();
        // Empty packets are padding.
        for packet in self.waiting.range(start..=end).map(|(_, packet)| packet).filter(|p| !p.payload.is_empty()) {
            unpacked.add(&packet.payload)?;
        }
        let ((_, time), last) = (self.newest?, self.waiting.get(&end)?);
        Some(Frame {
            data: unpacked.data,
            keyframe: unpacked.keyframe,
            rtp_ms: (time + i64::from(last.time.wrapping_sub(time as u32) as i32)) as f64 / 90.0,
            received: self.waiting.range(start..=end).map(|(_, packet)| packet.arrived).min()?,
        })
    }
}

#[cfg(test)]
#[path = "frames_network_test.rs"]
mod network_test;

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
        assert!(!line.stuck(1040) && !line.stuck(5000), "the keyframe is coming");
        line.arrive(5000, 303, 1040, IDR, true);
        assert!(!line.stuck(5000) && !line.stuck(5900), "its middle is being repaired");
        assert!(line.stuck(6100), "or not");
        assert_eq!(line.arrive(6200, 302, 1040, IDR, false), [1040]);
        assert_eq!(line.arrive(6210, 304, 1050, DELTA, true), [1050]);
        assert!(!line.stuck(9000));
    }

    #[test]
    fn a_keyframe_without_parameter_sets_counts_if_none_got_lost() {
        let mut line = line();
        // Packet 3 is lost for good.
        line.arrive(20, 4, 20, DELTA, true);
        assert_eq!(line.arrive(40, 5, 40, IDR, true), [40], "right after the end of another frame");
        line.arrive(60, 7, 60, DELTA, true);
        assert_eq!(line.arrive(80, 9, 80, IDR, true), NONE, "8 may have been the parameter sets");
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
        assert!(line.frames.missed(20 * 90, line.at(2100)), "it never showed");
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
        let mut line = line();
        assert!(!line.frames.missed(0, line.at(5000)));
        assert!(!line.frames.missed(u32::MAX, line.at(5000)), "a late tick, from before that frame");
        assert!(!line.frames.missed(900, line.at(100)), "may still be arriving");
        assert!(!line.frames.missed(900, line.at(1900)), "the next change may get it repaired");
        assert!(line.frames.missed(900, line.at(2100)));
        line.frames.heard(line.at(100));
        line.frames.heard(line.at(299));
        assert!(!line.frames.missed(900, line.at(1900)), "a gap this short is no dropout");
        line.frames.heard(line.at(550));
        assert!(!line.frames.missed(900, line.at(450)) && line.frames.missed(900, line.at(600)), "the network was gone");
        assert_eq!(line.arrive(610, 3, 10, DELTA, true), [10]);
        assert!(!line.frames.missed(20 * 90, line.at(1200)), "and is back");
    }

    /// The shed measures the link by sending packets again: one that waits comes every 30 ms. Returns
    /// when `noticed` first holds.
    fn repeated(line: &mut Line, packet: (u16, u32, &[u8], bool), noticed: fn(&mut Line, u64) -> bool) -> Option<u64> {
        let (seq, time, payload, last) = packet;
        (10..10_000).step_by(30).find(|&ms| {
            line.arrive(ms, seq, time, payload, last);
            noticed(line, ms)
        })
    }

    #[test]
    fn repeats_do_not_hide_a_lost_end() {
        let missed = repeated(&mut line(), (3, 10, DELTA, false), |line, ms| line.frames.missed(900, line.at(ms)));
        assert!(missed.is_some_and(|ms| (2010..2100).contains(&ms)), "{missed:?}");
    }

    #[test]
    fn repeats_do_not_hide_a_gap() {
        let stuck = repeated(&mut line(), (4, 20, DELTA, true), Line::stuck);
        assert!(stuck.is_some_and(|ms| (1010..1100).contains(&ms)), "{stuck:?}");
    }

    #[test]
    fn repeats_do_not_hide_a_lost_start() {
        let mut line = Line { frames: Frames::default(), start: Instant::now() };
        let stuck = repeated(&mut line, (2, 0, IDR, false), Line::stuck);
        assert!(stuck.is_some_and(|ms| (50..100).contains(&ms)), "{stuck:?}");
    }
}
