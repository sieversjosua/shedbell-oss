use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use str0m::bwe::{Bitrate, BweKind};
use str0m::format::Codec;
use str0m::media::{MediaTime, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::{Event, IceConnectionState, Input, Output, Rtc};
use tokio::net::UdpSocket;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::Frame;
use crate::stats::Stats;

const MIN_BITRATE: u64 = 300_000;

pub struct NewPeer {
    pub rtc: Rtc,
    pub socket: UdpSocket,
}

struct Peer {
    rtc: Rtc,
    max_bitrate: u64,
    socket: Arc<UdpSocket>,
    video: Option<(Mid, Pt)>,
    connected: bool,
    /// After (re)connecting, drop frames until the first keyframe so the decoder can start cleanly.
    awaiting_keyframe: bool,
    epoch: Instant,
}

impl Peer {
    /// Drains str0m output until it asks to be woken at a deadline.
    async fn drain(&mut self, stats: &Stats) -> Result<Instant, String> {
        loop {
            match self.rtc.poll_output().map_err(|e| e.to_string())? {
                Output::Timeout(at) => return Ok(at),
                Output::Transmit(t) => {
                    if let Err(e) = self.socket.send_to(&t.contents, t.destination).await {
                        eprintln!("udp send: {e}");
                    }
                }
                Output::Event(event) => self.on_event(event, stats)?,
            }
        }
    }

    fn on_event(&mut self, event: Event, stats: &Stats) -> Result<(), String> {
        match event {
            Event::MediaAdded(added) => {
                let writer = self.rtc.writer(added.mid).ok_or("no writer for mid")?;
                let pt = writer
                    .payload_params()
                    .find(|p| {
                        let spec = p.spec();
                        spec.codec == Codec::H264 && spec.format.packetization_mode == Some(1)
                    })
                    .map(|p| p.pt())
                    .ok_or("viewer offered no H.264 packetization-mode=1")?;
                self.video = Some((added.mid, pt));
            }
            Event::Connected => {
                println!("[rtc] viewer connected");
                // Let the estimator probe up to the configured ceiling.
                self.rtc.bwe().set_desired_bitrate(Bitrate::bps(self.max_bitrate));
                self.connected = true;
                self.awaiting_keyframe = true;
                stats.force_keyframe.store(true, Relaxed);
            }
            Event::KeyframeRequest(_) => stats.force_keyframe.store(true, Relaxed),
            Event::EgressBitrateEstimate(BweKind::Twcc { estimate, .. }) => {
                // Leave headroom for RTX and RTCP; the floor keeps text readable.
                let target = (estimate.as_u64() as f64 * 0.85) as u64;
                stats.target_bitrate.store(target.clamp(MIN_BITRATE, self.max_bitrate), Relaxed);
            }
            Event::MediaEgressStats(s) => {
                stats.nacks.store(s.nacks, Relaxed);
                stats.plis.store(s.plis, Relaxed);
                stats.loss_permille.store(s.loss.map_or(0, |l| (l * 1000.0) as u64), Relaxed);
                stats.rtt_ms.store(s.rtt.map_or(0, |r| r.as_millis() as u64), Relaxed);
            }
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                return Err("viewer disconnected".into());
            }
            _ => {}
        }
        Ok(())
    }

    fn write(&mut self, frame: &Frame, stats: &Stats) -> Result<(), String> {
        let Some((mid, pt)) = self.video else { return Ok(()) };
        if !self.connected {
            return Ok(());
        }
        if self.awaiting_keyframe {
            if !frame.keyframe {
                stats.force_keyframe.store(true, Relaxed);
                return Ok(());
            }
            self.awaiting_keyframe = false;
        }
        let rtp_time = MediaTime::from_90khz(
            (frame.captured.saturating_duration_since(self.epoch).as_micros() * 9 / 100) as u64,
        );
        let writer = self.rtc.writer(mid).ok_or("writer vanished")?;
        writer
            .write(pt, frame.captured, rtp_time, frame.data.clone())
            .map_err(|e| e.to_string())?;
        stats.sent_frames.fetch_add(1, Relaxed);
        Ok(())
    }
}

/// Owns the single active viewer connection. A new offer replaces the current viewer.
pub async fn run(
    mut frames: UnboundedReceiver<Frame>,
    mut peers: UnboundedReceiver<NewPeer>,
    stats: Arc<Stats>,
    max_bitrate: i32,
) {
    let mut peer: Option<Peer> = None;
    let mut buf = vec![0u8; 2000];
    let idle = Duration::from_secs(3600);

    loop {
        let deadline = match peer.as_mut() {
            Some(p) => match p.drain(&stats).await {
                Ok(at) => at,
                Err(e) => {
                    println!("[rtc] dropping viewer: {e}");
                    peer = None;
                    continue;
                }
            },
            None => Instant::now() + idle,
        };
        let socket = peer.as_ref().map(|p| p.socket.clone());

        tokio::select! {
            Some(new) = peers.recv() => {
                stats.target_bitrate.store(0, Relaxed);
                peer = Some(Peer {
                    rtc: new.rtc,
                    max_bitrate: max_bitrate as u64,
                    socket: Arc::new(new.socket),
                    video: None,
                    connected: false,
                    awaiting_keyframe: true,
                    epoch: Instant::now(),
                });
            }
            Some(frame) = frames.recv() => {
                if let Some(p) = peer.as_mut() {
                    if let Err(e) = p.write(&frame, &stats) {
                        println!("[rtc] write failed: {e}");
                        peer = None;
                    }
                }
            }
            received = async {
                match &socket {
                    Some(s) => s.recv_from(&mut buf).await,
                    None => std::future::pending().await,
                }
            } => {
                let (Some(p), Ok((n, source))) = (peer.as_mut(), received) else { continue };
                let Ok(contents) = buf[..n].try_into() else { continue };
                let input = Input::Receive(
                    Instant::now(),
                    Receive {
                        proto: Protocol::Udp,
                        source,
                        destination: p.socket.local_addr().expect("bound socket"),
                        contents,
                    },
                );
                if let Err(e) = p.rtc.handle_input(input) {
                    println!("[rtc] input error: {e}");
                }
            }
            _ = tokio::time::sleep_until(deadline.into()) => {
                if let Some(p) = peer.as_mut() {
                    if let Err(e) = p.rtc.handle_input(Input::Timeout(Instant::now())) {
                        println!("[rtc] timeout error: {e}");
                    }
                }
            }
        }
    }
}
