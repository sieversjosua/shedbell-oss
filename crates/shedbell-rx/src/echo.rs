//! Sends small packets again a moment later, before anyone notices that one got lost. SCTP repeats a
//! lone lost message only after a whole second, and a lost video packet costs a round trip and more:
//! on a phone connection that is every hundredth click. The other end drops what it already has.
//!
//! Opening a connection takes a dozen packets one after the other, and a lost one is repeated only after
//! 1 s (DTLS) or 3 s (SCTP), often with a picture on screen that takes no input. So those go out again
//! too, see `add_opening`.
//!
//! Also part of the daemon (`#[path]` in its main.rs).

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

/// What opens the connection is sent again this long after the first time. The last one is for
/// moments when nothing gets through. A copy after 6 ms held up the handshakes of other sessions on a
/// slow link.
const OPENING_AGAIN: &[Duration] = &[Duration::from_millis(30), Duration::from_millis(120)];
/// From then on the protocols' own timers have to do: nobody may be listening.
const OPENING_LIMIT: Duration = Duration::from_secs(10);

pub struct Echo {
    after: &'static [Duration],
    /// Until then what opens the connection is repeated; None once it is open.
    opening_until: Option<Instant>,
    waiting: VecDeque<(Instant, SocketAddr, Vec<u8>)>,
}

impl Echo {
    /// Repeats each packet at these times after the first. Losses come in bursts, so not at once.
    pub fn new(after: &'static [Duration]) -> Self {
        Self { after, opening_until: Some(Instant::now() + OPENING_LIMIT), waiting: VecDeque::new() }
    }

    pub fn add(&mut self, now: Instant, to: SocketAddr, packet: &[u8]) {
        self.repeat(self.after, now, to, packet);
    }

    /// For every packet that leaves. Until `opened`, repeats those that open the connection (STUN
    /// requests, DTLS and the SCTP inside it), not the video that may already flow: a doubled keyframe
    /// would choke a weak link. The first byte tells them apart (RFC 7983). STUN answers (1) multiply by
    /// themselves, one for each repeated request.
    pub fn add_opening(&mut self, now: Instant, to: SocketAddr, packet: &[u8]) {
        let opens = packet.first().is_some_and(|kind| matches!(kind, 0 | 20..64));
        if opens && self.opening_until.is_some_and(|until| now < until) {
            self.repeat(OPENING_AGAIN, now, to, packet);
        }
    }

    /// The other end takes input. What already left still goes out again: the second channel may need it.
    pub fn opened(&mut self) {
        self.opening_until = None;
    }

    fn repeat(&mut self, after: &[Duration], now: Instant, to: SocketAddr, packet: &[u8]) {
        for after in after {
            let due = now + *after;
            let place = self.waiting.partition_point(|(at, ..)| *at <= due);
            self.waiting.insert(place, (due, to, packet.to_vec()));
        }
    }

    /// When the next one is due.
    pub fn next(&self) -> Option<Instant> {
        self.waiting.front().map(|(at, ..)| *at)
    }

    pub fn take(&mut self, now: Instant) -> Option<(SocketAddr, Vec<u8>)> {
        self.waiting.pop_front_if(|(at, ..)| *at <= now).map(|(_, to, packet)| (to, packet))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeats_in_order_of_time_and_then_stops() {
        const AFTER: &[Duration] = &[Duration::from_millis(5), Duration::from_millis(20)];
        let (mut echo, start) = (Echo::new(AFTER), Instant::now());
        let ms = |n| start + Duration::from_millis(n);
        let to = "127.0.0.1:9".parse().unwrap();
        echo.add(start, to, b"a");
        echo.add(ms(10), to, b"b");
        assert_eq!(echo.next(), Some(ms(5)));
        assert_eq!(echo.take(ms(4)), None);
        let sent: Vec<_> = std::iter::from_fn(|| echo.take(ms(60))).map(|(_, p)| p).collect();
        assert_eq!(sent, [b"a", b"b", b"a", b"b"]);
        assert_eq!(echo.next(), None);
    }

    #[test]
    fn repeats_what_opens_the_connection_but_no_video_and_not_forever() {
        let (mut echo, start) = (Echo::new(&[]), Instant::now());
        let to = "127.0.0.1:9".parse().unwrap();
        let (stun, answer, dtls, video) = ([0, 1], [1, 1], [22, 254], [0x80, 96]);
        for packet in [stun, answer, dtls, video] {
            echo.add_opening(start, to, &packet);
        }
        let late = start + Duration::from_secs(11);
        let sent: Vec<_> = std::iter::from_fn(|| echo.take(late)).map(|(_, p)| p).collect();
        assert_eq!(sent, [stun, dtls, stun, dtls]);
        echo.add_opening(late, to, &dtls);
        assert_eq!(echo.next(), None);
    }

    #[test]
    fn repeats_nothing_more_of_the_opening_once_it_is_open() {
        let (mut echo, start) = (Echo::new(&[]), Instant::now());
        let to = "127.0.0.1:9".parse().unwrap();
        echo.opened();
        echo.add_opening(start, to, &[23]);
        assert_eq!(echo.next(), None);
    }
}
