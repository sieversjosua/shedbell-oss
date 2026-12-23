//! Sends small packets again a moment later, before anyone notices that one got lost. SCTP repeats a
//! lone lost message only after a whole second, and a lost video packet costs a round trip and more:
//! on a phone connection that is every hundredth click. The other end drops what it already has.
//!
//! Also part of the daemon (`#[path]` in its main.rs).

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::time::{Duration, Instant};

pub struct Echo {
    after: &'static [Duration],
    waiting: VecDeque<(Instant, SocketAddr, Vec<u8>)>,
}

impl Echo {
    /// Repeats each packet at these times after the first. Losses come in bursts, so not at once.
    pub fn new(after: &'static [Duration]) -> Self {
        Self { after, waiting: VecDeque::new() }
    }

    pub fn add(&mut self, now: Instant, to: SocketAddr, packet: &[u8]) {
        for after in self.after {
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
}
