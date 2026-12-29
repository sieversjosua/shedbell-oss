//! Frames through a simulated bad network, many times over, and packets that make no sense.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::{Duration, Instant};

use str0m::format::CodecExtra;
use str0m::unversioned::{Depacketizer, H264Depacketizer, H264Packetizer, Packetizer};

use super::{Frames, MAX_WAITING, Packet};
use crate::h264::Unpacked;

const SEEDS: u64 = 40;

struct Dice(u64);

impl Dice {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    /// 0 to `below` - 1.
    fn roll(&mut self, below: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) % below
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.roll(from.len() as u64) as usize]
    }
}

struct Sent {
    /// What str0m's own depacketizer makes of all packets.
    data: Vec<u8>,
    keyframe: bool,
    ms: u64,
}

enum Event {
    Arrives { seq: u64 },
    RepairWanted(Vec<u64>),
    KeyframeWanted,
    Tick(u32),
}

/// A shed that streams, and a phone that asks for repairs like str0m does. Times are in ms.
struct Net {
    dice: Dice,
    frames: Frames,
    start: Instant,
    now: u64,
    order: u64,
    events: BTreeMap<(u64, u64), Event>,
    trip: u64,
    loss: u64,
    late: u64,
    twice: u64,
    dark: bool,
    clean: bool,
    // The shed.
    packets: Vec<(u32, bool, Vec<u8>)>,
    first_seq: u16,
    first_time: u32,
    sent: Vec<Sent>,
    by_time: HashMap<u32, usize>,
    last_keyframe: Option<u64>,
    keyframe: bool,
    /// How large every changed picture is; random without it.
    size: Option<u64>,
    /// This packet gets lost the first time.
    lost: Option<u64>,
    // The phone.
    first_got: Option<u64>,
    newest: u64,
    got: HashSet<u64>,
    missing: BTreeMap<u64, u8>,
    asked: Option<u64>,
    /// How often it asked for a keyframe.
    asks: usize,
    zero: Option<i64>,
    /// When each frame showed, and which.
    shown: Vec<(u64, usize)>,
}

impl Net {
    fn new(seed: u64) -> Self {
        let mut dice = Dice::new(seed);
        let (trip, loss, late) = (dice.pick(&[2, 20, 100, 300]), dice.pick(&[0, 1, 5, 10, 30]), dice.pick(&[0, 0, 5, 30]));
        Self {
            frames: Frames::default(), start: Instant::now(), now: 0, order: 0, events: BTreeMap::new(), trip, loss, late,
            twice: dice.pick(&[0, 3]), dark: false, clean: false, packets: vec![],
            // Often about to start over.
            first_seq: dice.pick(&[0, 65_000, 65_530, 32_700]), first_time: dice.pick(&[0, u32::MAX - 90_000, u32::MAX - 5]),
            sent: vec![], by_time: HashMap::new(), last_keyframe: None, keyframe: true, size: None, lost: None, first_got: None, newest: 0,
            got: HashSet::new(), missing: BTreeMap::new(), asked: None, asks: 0, zero: None, shown: vec![], dice,
        }
    }

    /// A fine network with a page that moves already.
    fn moving(trip: u64, size: u64) -> Self {
        let mut net = Self { trip, loss: 0, late: 0, twice: 0, size: Some(size), ..Self::new(1) };
        net.stream(300, 17);
        assert_eq!(net.asks, 0);
        net
    }

    /// How long after `since` a picture showed that was sent then or later.
    fn back(&self, since: u64) -> Option<u64> {
        self.shown.iter().find(|(_, at)| self.sent[*at].ms + 17 >= since).map(|(ms, _)| ms.saturating_sub(since))
    }

    fn at(&self, ms: u64) -> Instant {
        self.start + Duration::from_millis(ms)
    }

    fn chance(&mut self, percent: u64) -> bool {
        !self.clean && self.dice.roll(100) < percent
    }

    fn later(&mut self, ms: u64, event: Event) {
        self.order += 1;
        self.events.insert((self.now + ms, self.order), event);
    }

    fn send(&mut self, seq: u64) {
        for _ in 0..1 + u8::from(self.chance(self.twice)) {
            if self.dark || self.lost.take_if(|lost| *lost == seq).is_some() || self.chance(self.loss) {
                continue;
            }
            let late = if self.chance(self.late) { 1 + self.dice.roll(30) } else { 0 };
            self.later(self.trip / 2 + late, Event::Arrives { seq });
        }
    }

    fn change(&mut self) {
        let keyframe = self.keyframe && self.last_keyframe.is_none_or(|at| self.now - at >= 300);
        let unit = |dice: &mut Dice, kind: u8, size: u64| {
            let mut unit = vec![0, 0, 0, 1, kind];
            unit.extend((0..size).map(|_| 1 + dice.roll(255) as u8));
            unit
        };
        let mut encoded = vec![];
        if keyframe {
            (self.keyframe, self.last_keyframe) = (false, Some(self.now));
            encoded.extend(unit(&mut self.dice, 0x67, 12));
            encoded.extend(unit(&mut self.dice, 0x68, 4));
        }
        // Up to four slices; from one packet to about 300.
        for _ in 0..if self.size.is_some() { 1 } else { self.dice.pick(&[1, 1, 1, 4]) } {
            let most = if keyframe { self.dice.pick(&[500, 60_000, 340_000]) } else { self.dice.pick(&[300, 5000, 5000, 40_000]) };
            let size = self.size.filter(|_| !keyframe).unwrap_or(1 + self.dice.roll(most));
            encoded.extend(unit(&mut self.dice, if keyframe { 0x65 } else { 0x41 }, size));
        }
        let mut payloads = H264Packetizer::default().packetize(1150, &encoded).unwrap();
        if self.dice.roll(20) == 0 {
            // Padding, as other senders put it between frames.
            payloads.insert(0, vec![]);
        }
        let (mut data, mut extra, mut theirs) = (vec![], CodecExtra::None, H264Depacketizer::default());
        for payload in payloads.iter().filter(|payload| !payload.is_empty()) {
            theirs.depacketize(payload, &mut data, &mut extra).unwrap();
        }
        let time = self.first_time.wrapping_add(self.now as u32 * 90);
        self.by_time.insert(time, self.sent.len());
        self.sent.push(Sent { data, keyframe, ms: self.now });
        let last = payloads.len() - 1;
        for (at, payload) in payloads.into_iter().enumerate() {
            self.packets.push((time, at == last, payload));
            self.send(self.packets.len() as u64 - 1);
        }
    }

    fn run_until(&mut self, until: u64) {
        while self.now < until {
            while let Some(entry) = self.events.first_entry().filter(|entry| entry.key().0 <= self.now) {
                match entry.remove() {
                    Event::Arrives { seq } => self.arrives(seq),
                    Event::RepairWanted(all) => all.into_iter().for_each(|seq| self.send(seq)),
                    Event::KeyframeWanted => self.keyframe = true,
                    Event::Tick(newest) => {
                        self.frames.heard(self.at(self.now));
                        if self.frames.missed(newest, self.at(self.now)) {
                            self.ask();
                        }
                    }
                }
            }
            if self.frames.stuck(self.at(self.now)) {
                self.ask();
            }
            if self.now.is_multiple_of(33) {
                self.ask_for_repairs();
            }
            self.now += 1;
        }
    }

    fn arrives(&mut self, seq: u64) {
        self.frames.heard(self.at(self.now));
        // str0m drops what is older than the first packet it saw, and what it already has.
        let first = *self.first_got.get_or_insert(seq);
        if seq < first || !self.got.insert(seq) {
            return;
        }
        self.missing.remove(&seq);
        if seq > self.newest {
            self.missing.extend((self.newest.max(first) + 1..seq).map(|lost| (lost, 0)));
            self.newest = seq;
        }
        let (time, last, payload) = self.packets[seq as usize].clone();
        let seq = self.first_seq.wrapping_add(seq as u16);
        self.frames.push(Packet { seq, time, last, payload, arrived: self.at(self.now) });
        while let Some(frame) = self.frames.take() {
            let time = (frame.rtp_ms * 90.0).round() as i64;
            let at = self.by_time[&(time as u32)];
            let sent = &self.sent[at];
            assert!(frame.data == sent.data, "frame {at} differs from what was sent");
            assert_eq!(frame.keyframe, sent.keyframe);
            let zero = time - sent.ms as i64 * 90;
            assert_eq!(*self.zero.get_or_insert(zero), zero, "the time has to count on where RTP's starts over");
            assert!(frame.received <= self.at(self.now));
            match self.shown.last() {
                Some((_, before)) => assert!(at > *before && (at == before + 1 || sent.keyframe), "{at} after {before}"),
                None => assert!(sent.keyframe),
            }
            self.shown.push((self.now, at));
        }
    }

    /// Like str0m: only among the last 100 packets, five times at most.
    fn ask_for_repairs(&mut self) {
        let from = self.newest.saturating_sub(100);
        self.missing.retain(|seq, asked| *seq >= from && *asked < 5);
        let wanted: Vec<u64> = self.missing.keys().copied().collect();
        self.missing.values_mut().for_each(|asked| *asked += 1);
        wanted.iter().for_each(|seq| self.frames.asked(self.first_seq.wrapping_add(*seq as u16)));
        if !wanted.is_empty() && !self.dark && !self.chance(self.loss) {
            self.later(self.trip / 2, Event::RepairWanted(wanted));
        }
    }

    fn ask(&mut self) {
        if self.asked.is_none_or(|at| self.now - at >= 500) {
            self.asked = Some(self.now);
            self.asks += 1;
            if !self.dark && !self.chance(self.loss) {
                self.later(self.trip / 2, Event::KeyframeWanted);
            }
        }
    }

    /// A page that moves or changes now and then, with ticks in between.
    fn stream(&mut self, until: u64, every: u64) {
        let mut next = self.now;
        while self.now < until {
            let idle = self.sent.last().is_none_or(|sent| self.now - sent.ms >= 100);
            if self.now >= next || self.keyframe && idle {
                self.change();
                next = self.now + every;
            } else if !self.dark {
                let newest = self.sent.last().unwrap().ms as u32 * 90;
                self.later(self.trip / 2, Event::Tick(self.first_time.wrapping_add(newest)));
            }
            self.run_until(self.now + 17);
        }
    }
}

/// Every frame that shows is the one that was sent, in order, starting from keyframes. And once the
/// network is fine again, so is the picture.
#[test]
fn whatever_the_network_does_the_picture_is_right_and_comes_back() {
    let (mut shown, mut skipped, mut slowest) = (0, 0, 0);
    for seed in 1..=SEEDS {
        let mut net = Net::new(seed);
        for _ in 0..3 {
            let (time, every) = (net.dice.roll(1200), net.dice.pick(&[17, 17, 400]));
            net.stream(net.now + time, every);
            net.dark = net.dice.roll(2) == 0;
            let time = net.dice.pick(&[20, 200, 600, 2000]);
            net.stream(net.now + time, every);
            net.dark = false;
        }
        net.clean = true;
        let (clean, before) = (net.now, net.sent.len());
        let every = net.dice.pick(&[17, 5000]);
        net.stream(clean + 4500, every);
        net.run_until(net.now + net.trip);
        let back = net.shown.iter().find(|(_, at)| *at + 1 >= before).map(|(ms, _)| ms.saturating_sub(clean));
        let back = back.unwrap_or_else(|| panic!("seed {seed}: the picture never came back"));
        // Up to 2 s until it asks, if nothing but the last change got lost.
        assert!(back <= 3200 + 2 * net.trip, "seed {seed}: back only after {back} ms");
        assert_eq!(net.shown.last().unwrap().1, net.sent.len() - 1, "seed {seed}: not the current picture");
        slowest = slowest.max(back);
        shown += net.shown.len();
        skipped += net.sent.len() - net.shown.len();
    }
    println!("{SEEDS} networks: {shown} frames right, {skipped} never shown, slowest return {slowest} ms");
}

/// However many packets a dropout takes: either all get repaired, or a keyframe is asked for at once.
#[test]
fn no_length_of_a_dropout_freezes_the_picture_for_long() {
    let mut slow = vec![];
    for size in [4000, 20_000, 40_000] {
        for trip in [30, 300] {
            for dark in (20..=500).step_by(10) {
                let mut net = Net::moving(trip, size);
                net.dark = true;
                net.stream(net.now + dark, 17);
                net.dark = false;
                let (since, before) = (net.now, net.asks);
                net.stream(since + 2 * trip + 200, 17);
                let back = net.back(since).unwrap_or(u64::MAX);
                // The way here, the wait for the next request of either kind, and the way there and back.
                if back > trip / 2 + 17 + 33 + trip + 60 {
                    slow.push(format!("{size} bytes, {trip} ms round trip, {dark} ms dropout: {back} ms"));
                }
                assert!(net.asks <= before + 1, "one keyframe is enough");
            }
        }
    }
    assert!(slow.is_empty(), "{} are slow:\n{}", slow.len(), slow.join("\n"));
}

/// The repair comes long after 100 newer packets, but it comes.
#[test]
fn a_lost_packet_that_was_asked_for_needs_no_keyframe() {
    for size in [4000, 20_000, 40_000] {
        for trip in [100, 300] {
            for skip in (0..60).step_by(3) {
                let mut net = Net::moving(trip, size);
                let since = net.now;
                net.lost = Some(net.packets.len() as u64 + skip);
                net.stream(since + 2 * trip + 200, 17);
                net.run_until(net.now + trip);
                assert!(net.lost.is_none());
                assert_eq!(net.asks, 0, "{size} bytes, {trip} ms round trip, packet {skip}");
                assert_eq!(net.shown.len(), net.sent.len(), "every picture showed");
            }
        }
    }
}

/// Packets come only from the shed, but a bug there must not take the app down.
#[test]
fn nonsense_neither_crashes_nor_piles_up() {
    for seed in 1..=40 {
        let mut dice = Dice::new(seed);
        let (mut frames, start) = (Frames::default(), Instant::now());
        let (mut seq, mut time) = (dice.roll(65_536) as u16, 0u32);
        let jumps = dice.pick(&[0, 1, 50]);
        for n in 0..6000 {
            if dice.roll(100) < jumps {
                (seq, time) = (dice.roll(65_536) as u16, dice.roll(1 << 32) as u32);
            }
            seq = seq.wrapping_add(dice.pick(&[1, 1, 1, 2]));
            let arrived = start + Duration::from_millis(n);
            frames.push(Packet { seq, time, last: dice.roll(9) == 0 && seed % 4 != 0, payload: nonsense(&mut dice), arrived });
            while frames.take().is_some() {}
            frames.stuck(arrived);
            frames.missed(time, arrived);
            assert!(frames.waiting.len() <= MAX_WAITING);
        }
    }
}

/// Ours makes of any packets what str0m's makes of them.
#[test]
fn unpacks_like_str0m() {
    let mut dice = Dice::new(7);
    for _ in 0..50_000 {
        let (mut data, mut extra, mut theirs) = (vec![], CodecExtra::None, H264Depacketizer::default());
        let mut ours = Unpacked::default();
        for _ in 0..1 + dice.roll(5) {
            let packet = nonsense(&mut dice);
            let fine = theirs.depacketize(&packet, &mut data, &mut extra).is_ok();
            assert_eq!(ours.add(&packet).is_some(), fine, "{packet:?}");
            if !fine {
                break;
            }
        }
        assert_eq!(ours.data, data);
        assert_eq!(ours.keyframe, matches!(extra, CodecExtra::H264(extra) if extra.is_keyframe));
    }
}

/// Mostly almost right. Without zeros: str0m gives an empty unit in a bundle a start code of its own.
fn nonsense(dice: &mut Dice) -> Vec<u8> {
    let kind = dice.pick(&[0x65, 0x67, 0x68, 0x41, 24, 24, 24, 28, 28, 28, 28, 29, 0]);
    let mut packet = vec![kind | dice.pick(&[0, 0x60])];
    let random = |dice: &mut Dice, most: u64| (0..dice.roll(most)).map(|_| 1 + dice.roll(255) as u8).collect::<Vec<_>>();
    match kind {
        24 => {
            for _ in 0..dice.roll(4) {
                let unit = [vec![dice.pick(&[0x67, 0x68, 0x65])], random(dice, 20)].concat();
                let wrong = if dice.roll(10) == 0 { dice.roll(600) as u16 } else { 0 };
                packet.extend((unit.len() as u16 + wrong).to_be_bytes());
                packet.extend(unit);
            }
        }
        28 => packet.push(dice.pick(&[0x85, 0x05, 0x05, 0x45, 0x41, 0x01])),
        _ => {}
    }
    packet.extend(random(dice, 40));
    packet.truncate(dice.pick(&[0, 1, 2, 3, 1000, 1000, 1000, 1000, 1000, 1000]));
    packet
}
