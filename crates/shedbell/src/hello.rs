//! The shed's side of the express opening (docs/protocol.md): a phone asks for a session with one UDP
//! packet, and the picture is on its way before it could have sent a second.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};
use str0m::channel::SctpInitData;
use tokio::net::UdpSocket;

use crate::api::{self, App};
use crate::express::{self, SECRET_LEN};
use crate::session::{Express, Opening};

/// While a session is made ready, the phone hears this often that it is.
const STILL_AT_IT: Duration = Duration::from_millis(300);
/// The answers the phone counts on go out again: they are single packets.
const AGAIN: [u64; 2] = [30, 120];
/// The phone repeats its question for a second. Later ones with the same key are somebody's copy.
const REMEMBERED: Duration = Duration::from_secs(600);
/// Far more than a phone asks for in that time.
const MAX_REMEMBERED: usize = 1000;
const SALT_LEN: usize = 16;

#[derive(Deserialize)]
struct Hello {
    req: String,
    key: String,
    init: String,
    w: Option<f64>,
    h: Option<f64>,
    density: Option<f64>,
    app: Option<String>,
}

/// When something was said, and the packet.
type Said = (Instant, Vec<u8>);

/// What phones asked with a packet, and were told.
#[derive(Default)]
pub struct Desk {
    /// Somebody listens.
    pub open: AtomicBool,
    /// What the phone was told last, by the key it asked with. Empty until something was said.
    answers: Mutex<HashMap<Vec<u8>, Said>>,
}

impl Desk {
    /// The phone that asked with `key` (hex) gave up and comes the usual way. A packet of its question that
    /// is still under way must not take the stream from the session it gets there.
    pub fn void(&self, key: &str) {
        if let Some(key) = express::from_hex(key).filter(|key| key.len() == SECRET_LEN) {
            self.is_new(&key);
        }
    }

    /// Takes the key. False if it was known, or if nobody can remember so many.
    fn is_new(&self, key: &[u8]) -> bool {
        let mut answers = lock(&self.answers);
        if answers.contains_key(key) {
            return false;
        }
        answers.retain(|_, (at, _)| at.elapsed() < REMEMBERED);
        if answers.len() >= MAX_REMEMBERED {
            return false;
        }
        answers.insert(key.to_vec(), (Instant::now(), Vec::new()));
        true
    }
}

pub async fn serve(app: Arc<App>, socket: UdpSocket) {
    let socket = Arc::new(socket);
    let mut buf = [0; express::MAX_PACKET];
    loop {
        let (n, phone) = match socket.recv_from(&mut buf).await {
            Ok(received) => received,
            // macOS reports here that an earlier answer found nobody.
            Err(e) => {
                println!("[express] {e}");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let Some(hello) = express::unpack(&buf[..n]).and_then(parse) else { continue };
        let (app, socket) = (app.clone(), socket.clone());
        // Checking the sender can take a moment.
        tokio::spawn(async move {
            if app.owner_calls(phone.ip()).await {
                answer(&app, &Line { socket, phone, key: hello.1, desk: &app.express }, hello.0).await;
            }
        });
    }
}

fn parse(json: &str) -> Option<(Hello, Vec<u8>)> {
    if serde_json::from_str::<Value>(json).ok()?["t"] != "hello" {
        return None;
    }
    let hello: Hello = serde_json::from_str(json).ok()?;
    let key = express::from_hex(&hello.key).filter(|key| key.len() == SECRET_LEN)?;
    Some((hello, key))
}

/// The way back to the phone that asked with `key`.
struct Line<'a> {
    socket: Arc<UdpSocket>,
    phone: SocketAddr,
    key: Vec<u8>,
    desk: &'a Desk,
}

impl Line<'_> {
    async fn say(&self, answer: &Value) {
        let Some(packet) = express::pack(&answer.to_string()) else { return };
        lock(&self.desk.answers).insert(self.key.clone(), (Instant::now(), packet.clone()));
        let _ = self.socket.send_to(&packet, self.phone).await;
        let (socket, phone) = (self.socket.clone(), self.phone);
        tokio::spawn(async move {
            let said = tokio::time::Instant::now();
            for after in AGAIN {
                tokio::time::sleep_until(said + Duration::from_millis(after)).await;
                let _ = socket.send_to(&packet, phone).await;
            }
        });
    }

    /// Whether the phone asked with this key before; then it gets what it was told.
    async fn asked_before(&self) -> bool {
        if self.desk.is_new(&self.key) {
            return false;
        }
        let said = lock(&self.desk.answers).get(&self.key).map(|(_, said)| said.clone()).unwrap_or_default();
        if !said.is_empty() {
            let _ = self.socket.send_to(&said, self.phone).await;
        }
        true
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

async fn answer(app: &App, line: &Line<'_>, hello: Hello) {
    if line.asked_before().await {
        return;
    }
    if let Err((status, text)) = open(app, line, &hello).await {
        // Cut so that it fits into the packet.
        let text: String = text.chars().take(300).collect();
        line.say(&json!({ "t": "refused", "status": status.as_u16(), "text": text })).await;
    }
}

async fn open(app: &App, line: &Line<'_>, hello: &Hello) -> Result<(), (axum::http::StatusCode, String)> {
    let request = api::openable(app, &hello.req, hello.app.as_deref())?;
    let failed = |e: String| (axum::http::StatusCode::UNPROCESSABLE_ENTITY, e);
    let host = line.socket.local_addr().map_err(|e| failed(e.to_string()))?.ip();
    let socket = UdpSocket::bind((host, 0)).await.map_err(|e| failed(e.to_string()))?;
    let port = socket.local_addr().map_err(|e| failed(e.to_string()))?.port();
    let mut salt = [0; SALT_LEN];
    getrandom::fill(&mut salt).map_err(|e| failed(e.to_string()))?;
    let mut init = SctpInitData::new();
    let own = init.local_init_chunk().map_err(|e| failed(e.to_string()))?;
    init.set_remote_init_chunk(express::from_hex(&hello.init).ok_or_else(|| failed("no SCTP INIT".into()))?);

    let welcome = json!({ "t": "welcome", "port": port, "salt": express::to_hex(&salt), "init": express::to_hex(&own) });
    line.say(&welcome).await;
    if let (Some(width), Some(height)) = (hello.w, hello.h) {
        crate::window::prefer_viewport(width, height, hello.density);
    }
    let secret = express::session_secret(&line.key, &salt);
    let opening = Opening::Express(Express { secret, socket, phone: line.phone, init });
    let starting = api::start(app, &request, opening);
    tokio::pin!(starting);
    let mut reminder = tokio::time::interval(STILL_AT_IT);
    reminder.reset();
    loop {
        tokio::select! {
            started = &mut starting => return started.map(|_| ()),
            _ = reminder.tick() => line.say(&welcome).await,
        }
    }
}

/// The UDP socket next to the tailnet API. Without it phones use the usual way.
pub async fn bind(host: IpAddr, port: u16) -> Option<UdpSocket> {
    UdpSocket::bind((host, port)).await.inspect_err(|e| println!("[setup] no express opening: {e}")).ok()
}
