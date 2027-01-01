//! The phone's side of the express opening (docs/protocol.md): asks with one packet, and has an open
//! connection as soon as the shed's first picture is on its way.

use std::io::ErrorKind;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use str0m::RtcConfig;
use str0m::channel::SctpInitData;

use crate::Shared;
use crate::express::{self, Opened, SECRET_LEN, Side};

/// The question goes out again this long after the first time, until something answers.
const AGAIN: [u64; 6] = [30, 90, 200, 400, 700, 1000];
/// Then the shed can't be reached this way.
const NO_ANSWER: Duration = Duration::from_millis(1500);
/// The shed says every 300 ms that it is still at it.
const SILENCE_LIMIT: Duration = Duration::from_secs(5);
/// Packets that overtook the shed's answer. A large picture has some 200.
const EARLY_LIMIT: usize = 1000;

pub(crate) enum Answer {
    Open(Box<Opened>, Early),
    Refused { status: u64, text: String },
    /// With the key, for `/session?instead=`.
    Nothing { key: String },
    /// The app closed the session meanwhile.
    Stopped,
}

/// The session's packets that came before the connection was there.
pub(crate) type Early = std::collections::VecDeque<(Vec<u8>, SocketAddr)>;

fn random<const N: usize>() -> Result<[u8; N], String> {
    let mut bytes = [0; N];
    // SAFETY: writes `N` bytes into the array.
    let failed = unsafe { libc::getentropy(bytes.as_mut_ptr().cast(), N) } != 0;
    if failed { Err("no random numbers".into()) } else { Ok(bytes) }
}

/// Opens a session with the shed listening at `shed`. `request` holds what the app wants: `req`, and
/// optionally `w`, `h`, `density` and `app`.
pub(crate) fn ask(
    config: RtcConfig,
    socket: &UdpSocket,
    shed: SocketAddr,
    request: &Value,
    shared: &Shared,
) -> Result<Answer, String> {
    let local = socket.local_addr().map_err(|e| e.to_string())?;
    let key: [u8; SECRET_LEN] = random()?;
    let mut init = SctpInitData::new();
    let mut hello = request.clone();
    hello["t"] = json!("hello");
    hello["key"] = json!(express::to_hex(&key));
    hello["init"] = json!(express::to_hex(&init.local_init_chunk().map_err(|e| e.to_string())?));
    let hello = express::pack(&hello.to_string()).ok_or("the question is too long")?;

    let started = Instant::now();
    let mut again = AGAIN.iter().map(|ms| started + Duration::from_millis(*ms)).peekable();
    let _ = socket.send_to(&hello, shed);
    let mut heard = None;
    let mut welcome: Option<(SocketAddr, [Vec<u8>; 2])> = None;
    let mut early = Early::new();
    let mut buf = [0; 2000];
    while !shared.stop.load(Ordering::Relaxed) {
        // The shed's port comes with its welcome, which can be the later packet.
        if let Some((from, [salt, theirs])) = &welcome
            && early.iter().any(|(_, source)| source == from)
        {
            early.retain(|(_, source)| source == from);
            init.set_remote_init_chunk(theirs.clone());
            let secret = express::session_secret(&key, salt);
            let opened = express::open(config, Side::Phone, &secret, local, *from, init)?;
            return Ok(Answer::Open(Box::new(opened), early));
        }
        let now = Instant::now();
        let over = heard.map_or(started + NO_ANSWER, |at| at + SILENCE_LIMIT);
        if now >= over {
            return if heard.is_some() { Err("silent".into()) } else { Ok(Answer::Nothing { key: express::to_hex(&key) }) };
        }
        if heard.is_none() && again.next_if(|at| *at <= now).is_some() {
            let _ = socket.send_to(&hello, shed);
        }
        let next = again.peek().filter(|_| heard.is_none()).map_or(over, |at| over.min(*at));
        let wait = next.saturating_duration_since(now).max(Duration::from_millis(1));
        socket.set_read_timeout(Some(wait)).map_err(|e| e.to_string())?;
        let (packet, source) = match socket.recv_from(&mut buf) {
            Ok((n, source)) if source.ip() == shed.ip() => (&buf[..n], source),
            // `Shared::wake`, or a stranger.
            Ok(_) => continue,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => continue,
            // A port that is closed on the shed can show up here.
            Err(e) if e.kind() == ErrorKind::ConnectionRefused => continue,
            Err(e) => return Err(e.to_string()),
        };
        let Some(answer) = express::unpack(packet) else {
            if source != shed && early.len() < EARLY_LIMIT {
                early.push_back((packet.to_vec(), source));
            }
            continue;
        };
        let Some(answer) = serde_json::from_str::<Value>(answer).ok().filter(|_| source == shed) else { continue };
        let bytes = |name: &str| answer[name].as_str().and_then(express::from_hex);
        match answer["t"].as_str() {
            Some("welcome") => {
                let port = answer["port"].as_u64().and_then(|port| u16::try_from(port).ok());
                if let (Some(port), Some(salt), Some(init)) = (port, bytes("salt"), bytes("init")) {
                    heard = Some(Instant::now());
                    welcome.get_or_insert((SocketAddr::new(shed.ip(), port), [salt, init]));
                }
            }
            Some("refused") => {
                return Ok(Answer::Refused {
                    status: answer["status"].as_u64().unwrap_or(500),
                    text: answer["text"].as_str().unwrap_or_default().into(),
                });
            }
            _ => {}
        }
    }
    Ok(Answer::Stopped)
}
