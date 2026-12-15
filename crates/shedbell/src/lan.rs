//! Local network API (docs/protocol.md, "Local network API"): the phone's routes over pinned TLS on
//! the LAN, for when Tailscale on the iPhone is slow to wake, stuck, or off.
//!
//! - Identity: a self-signed ECDSA P-256 certificate made once (`lan/cert.pem` + `key.pem`). The
//!   phone pins its fingerprint; `sid` (the Bonjour name) is derived from it, so it changes with it.
//! - Devices: bearer tokens, of which only SHA-256 hashes are stored (`lan/devices.json`).
//! - Enrollment: over the tailnet (Tailscale identity), or on the LAN with a pairing code from the QR.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use axum::extract::connect_info::Connected;
use axum::serve::{IncomingStream, Listener};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::net::{TcpListener, TcpStream};
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio_rustls::server::TlsStream;

use crate::protocol::now_ms;

/// Enrolled phones kept; the one unused longest goes first.
const MAX_DEVICES: usize = 16;
/// A pairing code works this long after `/v1/pairing` made it…
const CODE_LIFETIME_MS: u64 = 15 * 60 * 1000;
/// …and `/v1/pairing` (polled every second while the window is open) hands out the same code until
/// it is this old, so the QR code stays put and a scanned code has at least 10 minutes left.
const CODE_REUSE_MS: u64 = 5 * 60 * 1000;
const CODES_KEPT: usize = 3;
/// Failed authentications (bad token or code) one address may make per window before getting 429.
const MAX_FAILURES: u32 = 20;
const FAILURE_WINDOW: Duration = Duration::from_secs(600);
/// `last_seen_at` changes on every request; write it to disk at most this often.
const SEEN_SAVE_MS: u64 = 60_000;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Open LAN connections at once; more are closed right away. A phone needs a handful.
const MAX_CONNECTIONS: usize = 32;
/// A LAN connection with no traffic this long is closed (axum sets no keep-alive timeout).
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// Addresses the failure limiter remembers.
const MAX_LIMITED: usize = 4096;
/// TLS handshakes in flight; more connections are closed until some finish.
const MAX_HANDSHAKES: usize = 64;

/// How a phone's request reached the shed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    Tailnet,
    Lan,
}

/// Per-connection facts for the phone APIs: who called, over which API, and the local address the
/// connection arrived on (a session requested over the LAN binds its UDP socket there).
#[derive(Clone, Copy, Debug)]
pub struct Conn {
    pub local: SocketAddr,
    pub peer: SocketAddr,
    pub via: Via,
}

impl Connected<IncomingStream<'_, TcpListener>> for Conn {
    fn connect_info(stream: IncomingStream<'_, TcpListener>) -> Self {
        let peer = *stream.remote_addr();
        let local = stream.io().local_addr().unwrap_or(SocketAddr::from(([0, 0, 0, 0], 0)));
        Conn { local, peer, via: Via::Tailnet }
    }
}

impl Connected<IncomingStream<'_, LanListener>> for Conn {
    fn connect_info(stream: IncomingStream<'_, LanListener>) -> Self {
        *stream.remote_addr()
    }
}

/// The certificate the phone pins, and what's derived from it.
pub struct Identity {
    pub sid: String,
    pub fingerprint: String,
    tls: Arc<rustls::ServerConfig>,
}

/// One enrolled phone (`lan/devices.json`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LanDevice {
    pub device_id: String,
    pub name: String,
    pub token_sha256: String,
    pub created_at: u64,
    #[serde(default)]
    pub last_seen_at: Option<u64>,
}

/// `GET /v1/lan` (docs/protocol.md).
#[derive(Clone, Debug, Serialize)]
pub struct LanInfo {
    pub sid: String,
    pub fingerprint: String,
    pub port: u16,
    pub addresses: Vec<Ipv4Addr>,
    pub enabled: bool,
}

/// `POST /v1/lan/enroll`: `LanInfo` + the device's token, shown once.
#[derive(Clone, Debug, Serialize)]
pub struct LanEnrollment {
    #[serde(flatten)]
    pub info: LanInfo,
    pub token: String,
}

/// The `lan` part of `/v1/status`.
#[derive(Clone, Debug, Serialize)]
pub struct LanStatus {
    pub enabled: bool,
    pub port: u16,
    pub addresses: Vec<Ipv4Addr>,
    pub devices: usize,
    /// Newest `last_seen_at` of any enrolled phone: when a phone last reached the shed over the LAN.
    pub last_contact_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Default)]
struct Listening {
    enabled: bool,
    error: Option<String>,
}

pub struct Lan {
    dir: PathBuf,
    port: u16,
    identity: RwLock<Option<Arc<Identity>>>,
    identity_error: Mutex<Option<String>>,
    devices: Mutex<Devices>,
    codes: Mutex<Codes>,
    limiter: Mutex<FailureLimiter>,
    addresses: RwLock<Vec<Ipv4Addr>>,
    listening: Mutex<Listening>,
}

impl Lan {
    /// Loads (or makes, the first time) the identity and enrolled devices from `dir` (`~/.shedbell/lan`).
    pub fn load(dir: PathBuf, port: u16) -> Self {
        let lan = Self {
            devices: Mutex::new(Devices::load(&dir.join("devices.json"))),
            dir,
            port,
            identity: RwLock::new(None),
            identity_error: Mutex::new(None),
            codes: Mutex::default(),
            limiter: Mutex::default(),
            addresses: RwLock::new(Vec::new()),
            listening: Mutex::default(),
        };
        lan.set_identity(load_or_create_identity(&lan.dir));
        lan
    }

    fn set_identity(&self, identity: Result<Identity, String>) {
        let (identity, error) = match identity {
            Ok(i) => (Some(Arc::new(i)), None),
            Err(e) => {
                println!("[lan] no certificate: {e}");
                (None, Some(format!("no certificate: {e}")))
            }
        };
        *write(&self.identity) = identity;
        *lock(&self.identity_error) = error;
    }

    pub fn identity(&self) -> Option<Arc<Identity>> {
        read(&self.identity).clone()
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// New certificate and `sid`, every device token forgotten, outstanding pairing codes void.
    pub fn reset(&self) -> Result<String, String> {
        remove_identity_files(&self.dir);
        lock(&self.devices).clear(&self.dir.join("devices.json"));
        *lock(&self.codes) = Codes::default();
        self.set_identity(load_or_create_identity(&self.dir));
        let sid = self.identity().map(|i| i.sid.clone()).ok_or_else(|| lock(&self.identity_error).clone().unwrap_or_default())?;
        println!("[lan] reset: new certificate, sid {sid}; every phone has to enroll again");
        Ok(sid)
    }

    /// The supervisor's view: whether the listener is up, and why it isn't if it failed.
    pub fn set_listening(&self, enabled: bool, error: Option<String>) {
        let mut state = lock(&self.listening);
        state.enabled = enabled;
        state.error = error;
    }

    pub fn enabled(&self) -> bool {
        lock(&self.listening).enabled
    }

    /// Re-reads this machine's private IPv4 addresses; true if they changed.
    pub fn refresh_addresses(&self) -> bool {
        let found = rank_addresses(&interfaces(), primary_address());
        let mut current = write(&self.addresses);
        let changed = *current != found;
        *current = found;
        changed
    }

    pub fn addresses(&self) -> Vec<Ipv4Addr> {
        read(&self.addresses).clone()
    }

    pub fn info(&self) -> Option<LanInfo> {
        let identity = self.identity()?;
        Some(LanInfo {
            sid: identity.sid.clone(),
            fingerprint: identity.fingerprint.clone(),
            port: self.port,
            addresses: self.addresses(),
            enabled: self.enabled(),
        })
    }

    pub fn status(&self) -> LanStatus {
        let (enabled, error) = {
            let state = lock(&self.listening);
            (state.enabled, state.error.clone())
        };
        let devices = lock(&self.devices);
        LanStatus {
            enabled,
            port: self.port,
            addresses: self.addresses(),
            devices: devices.list.len(),
            last_contact_at: devices.list.iter().filter_map(|d| d.last_seen_at).max(),
            error: error.or_else(|| if enabled { lock(&self.identity_error).clone() } else { None }),
        }
    }

    /// `Shedbell-LAN: <sid>;<addresses>` for every phone-API response, while the LAN path is on.
    pub fn header(&self) -> Option<String> {
        if !self.enabled() {
            return None;
        }
        let sid = self.identity()?.sid.clone();
        let addresses: Vec<String> = self.addresses().iter().map(Ipv4Addr::to_string).collect();
        Some(format!("{sid};{}", addresses.join(",")))
    }

    /// Issues a token for `device_id` (replacing its previous one).
    pub fn enroll(&self, device_id: &str, name: &str) -> Result<String, String> {
        let token = random_token()?;
        let path = self.dir.join("devices.json");
        let mut devices = lock(&self.devices);
        devices.enroll(device_id, name, &sha256_hex(&token), now_ms());
        devices.save(&path)?;
        Ok(token)
    }

    /// The enrolled device holding `token`, if any (and notes that it was seen).
    pub fn authenticate(&self, token: &str) -> Option<String> {
        let now = now_ms();
        let mut devices = lock(&self.devices);
        let (name, first_use) = devices.find(&sha256_hex(token), now)?;
        if first_use || now.saturating_sub(devices.saved_at) >= SEEN_SAVE_MS {
            let _ = devices.save(&self.dir.join("devices.json"));
        }
        Some(name)
    }

    /// The pairing code for the QR, made now or reused (see `CODE_REUSE_MS`).
    pub fn pairing_code(&self) -> Result<String, String> {
        let fresh = random_code()?;
        Ok(lock(&self.codes).current(now_ms(), || fresh))
    }

    /// Whether `device` may enroll with `code`: valid, and not used by another phone.
    pub fn redeem_code(&self, code: &str, device: &str) -> bool {
        lock(&self.codes).redeem(code, device, now_ms())
    }

    pub fn limited(&self, ip: IpAddr) -> bool {
        lock(&self.limiter).blocked(ip, Instant::now())
    }

    pub fn failed(&self, ip: IpAddr) {
        lock(&self.limiter).fail(ip, Instant::now());
    }
}

/// Removes the certificate and device tokens without a running daemon (`shedbell lan reset`).
pub fn reset_files(dir: &Path) {
    remove_identity_files(dir);
    let _ = std::fs::remove_file(dir.join("devices.json"));
}

fn remove_identity_files(dir: &Path) {
    for name in ["cert.pem", "key.pem"] {
        let _ = std::fs::remove_file(dir.join(name));
    }
}

// ---------------------------------------------------------------------------------------------
// Identity

fn load_or_create_identity(dir: &Path) -> Result<Identity, String> {
    let (cert, key) = (dir.join("cert.pem"), dir.join("key.pem"));
    if cert.exists() && key.exists() {
        match identity_from_files(&cert, &key) {
            Ok(identity) => return Ok(identity),
            Err(e) => println!("[lan] {} unusable ({e}); making a new certificate, phones re-enroll", cert.display()),
        }
    }
    create_identity(dir)?;
    let identity = identity_from_files(&cert, &key)?;
    println!("[lan] made a certificate for the local network: sid {}", identity.sid);
    Ok(identity)
}

fn create_identity(dir: &Path) -> Result<(), String> {
    create_private_dir(dir)?;
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).map_err(|e| e.to_string())?;
    let mut params = rcgen::CertificateParams::new(vec!["shedbell.local".to_string()]).map_err(|e| e.to_string())?;
    params.distinguished_name.push(rcgen::DnType::CommonName, "Shedbell");
    let cert = params.self_signed(&key).map_err(|e| e.to_string())?;
    write_private(&dir.join("key.pem"), key.serialize_pem().as_bytes())?;
    write_private(&dir.join("cert.pem"), cert.pem().as_bytes())
}

fn identity_from_files(cert_path: &Path, key_path: &Path) -> Result<Identity, String> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let cert = CertificateDer::from_pem_file(cert_path).map_err(|e| e.to_string())?;
    let key = PrivateKeyDer::from_pem_file(key_path).map_err(|e| e.to_string())?;
    let (sid, fingerprint) = fingerprints(cert.as_ref());
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(vec![cert], key)
        .map_err(|e| e.to_string())?;
    // axum serves HTTP/1.1 only.
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Identity { sid, fingerprint, tls: Arc::new(tls) })
}

/// `(sid, fingerprint)` of a certificate: base64url(SHA-256(DER)) without padding, and the first
/// 16 hex characters of that hash.
pub fn fingerprints(der: &[u8]) -> (String, String) {
    let digest = Sha256::digest(der);
    let sid = digest[..8].iter().map(|b| format!("{b:02x}")).collect();
    (sid, URL_SAFE_NO_PAD.encode(digest))
}

fn create_private_dir(dir: &Path) -> Result<(), String> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(|e| format!("{}: {e}", dir.display()))
}

/// Writes a temporary file beside `path` and renames it over: a crash midway leaves the old
/// content (every device token) in place rather than none.
fn write_private(path: &Path, contents: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut temp = path.as_os_str().to_owned();
    temp.push(".tmp");
    let temp = PathBuf::from(temp);
    let _ = std::fs::remove_file(&temp);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)
        .and_then(|mut f| f.write_all(contents).and_then(|()| f.sync_all()))
        .and_then(|()| std::fs::rename(&temp, path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&temp);
            format!("{}: {e}", path.display())
        })
}

/// Device tokens: 256 bits.
fn random_token() -> Result<String, String> {
    random_base64::<32>()
}

/// Pairing codes: 128 bits, short enough for a QR code that still scans easily.
fn random_code() -> Result<String, String> {
    random_base64::<16>()
}

fn random_base64<const N: usize>() -> Result<String, String> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|e| format!("no randomness: {e}"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// Comparison whose time doesn't depend on where the inputs differ.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

// ---------------------------------------------------------------------------------------------
// Devices, codes, failures (pure state, unit-tested)

#[derive(Default)]
struct Devices {
    list: Vec<LanDevice>,
    saved_at: u64,
}

impl Devices {
    fn load(path: &Path) -> Self {
        let list = match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                println!("[lan] ignoring unreadable {}: {e}", path.display());
                Vec::new()
            }),
            Err(_) => Vec::new(),
        };
        Self { list, saved_at: now_ms() }
    }

    fn enroll(&mut self, device_id: &str, name: &str, token_sha256: &str, now: u64) {
        self.list.retain(|d| d.device_id != device_id);
        while self.list.len() >= MAX_DEVICES {
            let Some(oldest) = self
                .list
                .iter()
                .enumerate()
                .min_by_key(|(_, d)| d.last_seen_at.unwrap_or(d.created_at))
                .map(|(i, _)| i)
            else {
                break;
            };
            let dropped = self.list.remove(oldest);
            println!("[lan] forgot {} (unused longest; {MAX_DEVICES} phones at most)", dropped.name);
        }
        self.list.push(LanDevice {
            device_id: device_id.to_string(),
            name: name.to_string(),
            token_sha256: token_sha256.to_string(),
            created_at: now,
            last_seen_at: None,
        });
    }

    /// The name of the device with this token hash, marking it seen; and whether that's its first use.
    fn find(&mut self, token_sha256: &str, now: u64) -> Option<(String, bool)> {
        let device = self.list.iter_mut().find(|d| same(&d.token_sha256, token_sha256))?;
        let first_use = device.last_seen_at.replace(now).is_none();
        Some((device.name.clone(), first_use))
    }

    fn save(&mut self, path: &Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            create_private_dir(dir)?;
        }
        let json = serde_json::to_string_pretty(&self.list).map_err(|e| e.to_string())?;
        write_private(path, json.as_bytes())?;
        self.saved_at = now_ms();
        Ok(())
    }

    fn clear(&mut self, path: &Path) {
        self.list.clear();
        let _ = std::fs::remove_file(path);
    }
}

#[derive(Default)]
struct Codes {
    /// Oldest first.
    recent: VecDeque<Code>,
}

struct Code {
    code: String,
    /// When `/v1/pairing` made it (ms).
    at: u64,
    /// The phone that enrolled with it. It may enroll again with the code (the phone races its LAN
    /// addresses, and an answer can get lost); no other phone can.
    claimed_by: Option<String>,
}

impl Codes {
    fn current(&mut self, now: u64, mint: impl FnOnce() -> String) -> String {
        if let Some(last) = self.recent.back()
            && last.claimed_by.is_none()
            && now.saturating_sub(last.at) < CODE_REUSE_MS
        {
            return last.code.clone();
        }
        let code = mint();
        self.recent.push_back(Code { code: code.clone(), at: now, claimed_by: None });
        while self.recent.len() > CODES_KEPT {
            self.recent.pop_front();
        }
        code
    }

    /// Whether `device` may enroll with `code`; the first device to do so claims it.
    fn redeem(&mut self, code: &str, device: &str, now: u64) -> bool {
        if code.is_empty() {
            return false;
        }
        let Some(entry) = self
            .recent
            .iter_mut()
            .find(|c| same(&c.code, code) && now.saturating_sub(c.at) < CODE_LIFETIME_MS)
        else {
            return false;
        };
        match &entry.claimed_by {
            None => {
                entry.claimed_by = Some(device.to_owned());
                true
            }
            Some(owner) => owner == device,
        }
    }
}

/// Failed authentications per address in fixed windows: after `MAX_FAILURES`, 429 until the
/// window ends.
#[derive(Default)]
pub struct FailureLimiter {
    by_ip: HashMap<IpAddr, (Instant, u32)>,
}

impl FailureLimiter {
    pub fn blocked(&self, ip: IpAddr, now: Instant) -> bool {
        self.by_ip
            .get(&ip)
            .is_some_and(|(start, n)| now.duration_since(*start) < FAILURE_WINDOW && *n >= MAX_FAILURES)
    }

    pub fn fail(&mut self, ip: IpAddr, now: Instant) {
        if self.by_ip.len() > 1024 {
            self.by_ip.retain(|_, (start, _)| now.duration_since(*start) < FAILURE_WINDOW);
        }
        // Rotating addresses (IPv6 link-local) could still grow it: drop the oldest window.
        while self.by_ip.len() >= MAX_LIMITED {
            let Some(oldest) = self.by_ip.iter().min_by_key(|(_, (start, _))| *start).map(|(ip, _)| *ip) else { break };
            self.by_ip.remove(&oldest);
        }
        let entry = self.by_ip.entry(ip).or_insert((now, 0));
        if now.duration_since(entry.0) >= FAILURE_WINDOW {
            *entry = (now, 0);
        }
        entry.1 += 1;
        if entry.1 == MAX_FAILURES {
            println!("[lan] {ip}: {MAX_FAILURES} failed attempts; refusing it for up to 10 minutes");
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Addresses

/// Who may connect at all: private and link-local ranges, CGNAT (Tailscale), loopback (tests).
pub fn is_private_peer(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_private() || v4.is_link_local() || v4.is_loopback() || (a == 100 && (64..128).contains(&b))
        }
        IpAddr::V6(v6) => {
            let first = v6.segments()[0];
            v6.is_loopback() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80
        }
    }
}

/// Interfaces whose addresses a phone on the Wi-Fi can't reach: VPN tunnels, VM and container
/// bridges, Apple's peer-to-peer links.
fn virtual_interface(name: &str) -> bool {
    const PREFIXES: [&str; 13] =
        ["lo", "utun", "tun", "tap", "bridge", "vmnet", "vboxnet", "docker", "br-", "veth", "virbr", "awdl", "llw"];
    PREFIXES.iter().any(|p| name.starts_with(p)) || name.starts_with("tailscale")
}

/// The addresses to advertise: RFC 1918 IPv4 on real interfaces (no tailnet, loopback, link-local,
/// VPN or VM bridges), the default route's first, then wired/Wi-Fi interfaces, then the rest.
pub fn rank_addresses(found: &[(String, Ipv4Addr)], primary: Option<Ipv4Addr>) -> Vec<Ipv4Addr> {
    let mut usable: Vec<(u8, Ipv4Addr)> = found
        .iter()
        .filter(|(name, ip)| ip.is_private() && !virtual_interface(name))
        .map(|(name, ip)| {
            let rank = if Some(*ip) == primary {
                0
            } else if ["en", "eth", "wl"].iter().any(|p| name.starts_with(p)) {
                1
            } else {
                2
            };
            (rank, *ip)
        })
        .collect();
    usable.sort_by_key(|(rank, _)| *rank);
    let mut out = Vec::new();
    for (_, ip) in usable {
        if !out.contains(&ip) {
            out.push(ip);
        }
    }
    out
}

/// The source address of the default route: a connected UDP socket sends nothing.
fn primary_address() -> Option<Ipv4Addr> {
    let socket = std::net::UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    socket.connect(("1.1.1.1", 53)).ok()?;
    match socket.local_addr().ok()?.ip() {
        IpAddr::V4(ip) => Some(ip),
        IpAddr::V6(_) => None,
    }
}

/// IPv4 addresses of interfaces that are up, by interface name.
fn interfaces() -> Vec<(String, Ipv4Addr)> {
    let mut out = Vec::new();
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills `list` with a linked list we free below; we only read entries.
    unsafe {
        if libc::getifaddrs(&mut list) != 0 {
            return out;
        }
        let mut cursor = list;
        while let Some(entry) = cursor.as_ref() {
            cursor = entry.ifa_next;
            let up = entry.ifa_flags & (libc::IFF_UP as libc::c_uint) != 0;
            if !up || entry.ifa_addr.is_null() || i32::from((*entry.ifa_addr).sa_family) != libc::AF_INET {
                continue;
            }
            let addr = &*(entry.ifa_addr as *const libc::sockaddr_in);
            let ip = Ipv4Addr::from(u32::from_be(addr.sin_addr.s_addr));
            let name = std::ffi::CStr::from_ptr(entry.ifa_name).to_string_lossy().into_owned();
            out.push((name, ip));
        }
        libc::freeifaddrs(list);
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Listener

/// Binds the LAN port on all IPv4 interfaces, and IPv6 too where available.
pub fn bind(port: u16) -> Result<Vec<TcpListener>, String> {
    let v4 = listen(SocketAddr::from(([0, 0, 0, 0], port))).map_err(|e| format!("cannot listen on port {port}: {e}"))?;
    let mut listeners = vec![v4];
    match listen(SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, port))) {
        Ok(v6) => listeners.push(v6),
        Err(e) => println!("[lan] IPv6 listener unavailable ({e}); IPv4 only"),
    }
    Ok(listeners)
}

fn listen(addr: SocketAddr) -> std::io::Result<TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    if addr.is_ipv6() {
        // Separate from the IPv4 listener (Linux would otherwise make this one dual-stack).
        socket.set_only_v6(true)?;
    }
    socket.set_reuse_address(true)?;
    socket.set_nonblocking(true)?;
    socket.bind(&addr.into())?;
    socket.listen(128)?;
    TcpListener::from_std(socket.into())
}

/// Finished TLS connections, handed to axum. Handshakes run on their own tasks so a slow or silent
/// peer doesn't hold up the others.
pub struct LanListener {
    connections: mpsc::Receiver<(LanStream, Conn)>,
    local: SocketAddr,
}

impl Listener for LanListener {
    type Io = LanStream;
    type Addr = Conn;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.connections.recv().await {
            Some(connection) => connection,
            // Every acceptor is gone (the LAN path was switched off): nothing will come.
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(Conn { local: self.local, peer: self.local, via: Via::Lan })
    }
}

/// Accepts on `listeners` (private peers only), runs TLS with the current identity, and returns the
/// listener to serve the LAN router on. The acceptor tasks go into `tasks`.
pub fn accept(lan: Arc<Lan>, listeners: Vec<TcpListener>, tasks: &mut tokio::task::JoinSet<()>) -> LanListener {
    let (tx, rx) = mpsc::channel(64);
    let local = listeners
        .first()
        .and_then(|l| l.local_addr().ok())
        .unwrap_or(SocketAddr::from(([0, 0, 0, 0], 0)));
    let handshakes = Arc::new(Semaphore::new(MAX_HANDSHAKES));
    let connections = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let logged = Arc::new(Mutex::new(None));
    for listener in listeners {
        tasks.spawn(accept_loop(lan.clone(), listener, tx.clone(), handshakes.clone(), connections.clone(), logged.clone()));
    }
    LanListener { connections: rx, local }
}

async fn accept_loop(
    lan: Arc<Lan>,
    listener: TcpListener,
    tx: mpsc::Sender<(LanStream, Conn)>,
    handshakes: Arc<Semaphore>,
    connections: Arc<Semaphore>,
    // When a failed handshake was last logged: one line per 10 s, so a scanner can't flood the log.
    logged: Arc<Mutex<Option<Instant>>>,
) {
    loop {
        let (tcp, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(_) => {
                // Out of file descriptors and the like: back off instead of spinning.
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let peer = SocketAddr::new(peer.ip().to_canonical(), peer.port());
        if !is_private_peer(peer.ip()) {
            continue; // closed without a response
        }
        let (Ok(permit), Ok(slot), Some(identity)) =
            (handshakes.clone().try_acquire_owned(), connections.clone().try_acquire_owned(), lan.identity())
        else {
            continue;
        };
        let local = tcp.local_addr().map_or(SocketAddr::from(([0, 0, 0, 0], 0)), |a| SocketAddr::new(a.ip().to_canonical(), a.port()));
        let _ = tcp.set_nodelay(true);
        let (tx, logged) = (tx.clone(), logged.clone());
        tokio::spawn(async move {
            let _permit = permit;
            let acceptor = tokio_rustls::TlsAcceptor::from(identity.tls.clone());
            match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(tcp)).await {
                Ok(Ok(tls)) => {
                    drop(_permit);
                    let _ = tx.send((LanStream::new(tls, slot), Conn { local, peer, via: Via::Lan })).await;
                }
                // A phone with an old pin (after `shedbell lan reset`) or a port scanner.
                Ok(Err(e)) => {
                    let mut last = lock(&logged);
                    if last.is_none_or(|t| t.elapsed() >= Duration::from_secs(10)) {
                        *last = Some(Instant::now());
                        println!("[lan] TLS handshake with {} failed: {e}", peer.ip());
                    }
                }
                Err(_) => {}
            }
        });
    }
}

/// A LAN connection: holds one of the `MAX_CONNECTIONS` slots and fails with `TimedOut` after
/// `IDLE_TIMEOUT` without reading or writing anything, so idle connections can't pile up.
pub struct LanStream {
    inner: TlsStream<TcpStream>,
    idle: Pin<Box<tokio::time::Sleep>>,
    _slot: OwnedSemaphorePermit,
}

impl LanStream {
    fn new(inner: TlsStream<TcpStream>, slot: OwnedSemaphorePermit) -> Self {
        Self { inner, idle: Box::pin(tokio::time::sleep(IDLE_TIMEOUT)), _slot: slot }
    }

    fn touch(&mut self) {
        self.idle.as_mut().reset(tokio::time::Instant::now() + IDLE_TIMEOUT);
    }

    fn idle_expired(&mut self, cx: &mut Context<'_>) -> bool {
        self.idle.as_mut().poll(cx).is_ready()
    }
}

fn idle_error() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::TimedOut, "idle LAN connection")
}

impl AsyncRead for LanStream {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        match Pin::new(&mut self.inner).poll_read(cx, buf) {
            Poll::Ready(result) => {
                if buf.filled().len() > before {
                    self.touch();
                }
                Poll::Ready(result)
            }
            Poll::Pending if self.idle_expired(cx) => Poll::Ready(Err(idle_error())),
            Poll::Pending => Poll::Pending,
        }
    }
}

impl AsyncWrite for LanStream {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<std::io::Result<usize>> {
        match Pin::new(&mut self.inner).poll_write(cx, buf) {
            Poll::Ready(Ok(n)) => {
                if n > 0 {
                    self.touch();
                }
                Poll::Ready(Ok(n))
            }
            Poll::Pending if self.idle_expired(cx) => Poll::Ready(Err(idle_error())),
            other => other,
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn read<T>(l: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn write<T>(l: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_files_are_replaced_whole_and_stay_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("shedbell-write-private-{}-{}", std::process::id(), now_ms()));
        create_private_dir(&dir).unwrap();
        let path = dir.join("devices.json");
        write_private(&path, b"old").unwrap();
        write_private(&path, b"new").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary file left behind");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn private_peers_only() {
        for ok in ["10.1.2.3", "172.16.0.1", "172.31.255.1", "192.168.178.20", "169.254.3.4", "100.101.102.103", "127.0.0.1", "::1", "fd7a:115c:a1e0::1", "fe80::1", "::ffff:192.168.1.2"] {
            assert!(is_private_peer(ok.parse().unwrap()), "{ok} should be allowed");
        }
        for no in ["8.8.8.8", "172.32.0.1", "100.128.0.1", "100.63.255.255", "2001:db8::1", "2a00:1450::1", "::ffff:8.8.8.8", "193.168.1.1"] {
            assert!(!is_private_peer(no.parse().unwrap()), "{no} should be refused");
        }
    }

    #[test]
    fn addresses_put_the_default_route_first_and_skip_tunnels() {
        let found = [
            ("lo0", "127.0.0.1"),
            ("utun4", "100.101.102.103"),
            ("bridge100", "192.168.64.1"),
            ("en7", "10.0.0.5"),
            ("utun2", "10.8.0.2"),
            ("en0", "192.168.178.20"),
            ("en0", "169.254.10.10"),
            ("anpi0", "172.20.10.2"),
            ("en1", "192.168.178.20"),
        ]
        .map(|(n, ip)| (n.to_string(), ip.parse().unwrap()));
        let primary = Some("192.168.178.20".parse().unwrap());
        let ranked: Vec<String> = rank_addresses(&found, primary).iter().map(Ipv4Addr::to_string).collect();
        assert_eq!(ranked, ["192.168.178.20", "10.0.0.5", "172.20.10.2"]);
        // A default route through a tunnel (exit node) leaves the physical order.
        let tunnel = Some("100.101.102.103".parse().unwrap());
        let ranked: Vec<String> = rank_addresses(&found, tunnel).iter().map(Ipv4Addr::to_string).collect();
        assert_eq!(ranked, ["10.0.0.5", "192.168.178.20", "172.20.10.2"]);
    }

    #[test]
    fn codes_are_reused_for_five_minutes_valid_for_fifteen_and_three_kept() {
        let mut codes = Codes::default();
        let mut n = 0;
        let mut mint = || {
            n += 1;
            format!("code{n}")
        };
        let minute = 60_000;
        assert_eq!(codes.current(0, &mut mint), "code1");
        assert_eq!(codes.current(4 * minute, &mut mint), "code1", "the QR code stays put while the window is open");
        assert_eq!(codes.current(5 * minute, &mut mint), "code2");
        assert!(!codes.redeem("code1", "phone", 15 * minute), "15 minutes from when it was made");
        assert!(codes.redeem("code1", "phone", 14 * minute));
        assert!(!codes.redeem("", "phone", 0));
        assert!(!codes.redeem("nope", "phone", minute));
        codes.current(10 * minute, &mut mint);
        codes.current(15 * minute, &mut mint);
        assert_eq!(codes.recent.len(), 3);
        assert!(!codes.redeem("code1", "phone", 15 * minute - 1), "only the last three are kept");
        assert!(codes.redeem("code2", "phone", 15 * minute));
        assert!(codes.redeem("code4", "phone", 29 * minute));
    }

    #[test]
    fn a_code_belongs_to_the_first_phone_that_enrolls_with_it() {
        let mut codes = Codes::default();
        let code = codes.current(0, || "code1".into());
        assert!(codes.redeem(&code, "phone-a", 1000));
        assert!(codes.redeem(&code, "phone-a", 2000), "the same phone may retry (racing addresses, lost answers)");
        assert!(!codes.redeem(&code, "phone-b", 3000), "a photo of the QR code is no use afterwards");
        assert_eq!(codes.current(4000, || "code2".into()), "code2", "the window shows a fresh code once one is used");
        assert!(codes.redeem("code2", "phone-b", 5000));
    }

    #[test]
    fn the_failure_limiter_forgets_the_oldest_addresses_first() {
        let mut limiter = FailureLimiter::default();
        let start = Instant::now();
        for i in 0..(MAX_LIMITED as u32 + 10) {
            let ip = IpAddr::from(std::net::Ipv6Addr::from(0xfe80_u128 << 112 | u128::from(i)));
            limiter.fail(ip, start + Duration::from_millis(u64::from(i)));
        }
        assert_eq!(limiter.by_ip.len(), MAX_LIMITED);
    }

    #[test]
    fn rate_limit_blocks_after_twenty_failures_for_the_window() {
        let mut limiter = FailureLimiter::default();
        let (a, b): (IpAddr, IpAddr) = ("192.168.1.9".parse().unwrap(), "192.168.1.10".parse().unwrap());
        let start = Instant::now();
        for i in 0..MAX_FAILURES {
            assert!(!limiter.blocked(a, start), "attempt {i} still allowed");
            limiter.fail(a, start + Duration::from_secs(u64::from(i)));
        }
        assert!(limiter.blocked(a, start + Duration::from_secs(60)));
        assert!(!limiter.blocked(b, start + Duration::from_secs(60)), "per address");
        assert!(limiter.blocked(a, start + FAILURE_WINDOW - Duration::from_secs(1)));
        assert!(!limiter.blocked(a, start + FAILURE_WINDOW), "the window ends");
        limiter.fail(a, start + FAILURE_WINDOW);
        assert!(!limiter.blocked(a, start + FAILURE_WINDOW), "a new window starts counting from one");
    }

    #[test]
    fn devices_replace_by_id_and_drop_the_longest_unused() {
        let mut devices = Devices::default();
        devices.enroll("phone", "iPhone", "h1", 1);
        devices.enroll("phone", "iPhone", "h2", 2);
        assert_eq!(devices.list.len(), 1, "re-enrolling replaces the token");
        assert_eq!(devices.find("h1", 3), None);
        assert_eq!(devices.find("h2", 3), Some(("iPhone".to_string(), true)));
        assert_eq!(devices.find("h2", 4), Some(("iPhone".to_string(), false)));
        for i in 0..MAX_DEVICES {
            devices.enroll(&format!("d{i}"), &format!("Phone {i}"), &format!("t{i}"), 10 + i as u64);
        }
        assert_eq!(devices.list.len(), MAX_DEVICES);
        // "phone" was seen at 4, "d0" created at 10 and never used: the phone goes first.
        assert!(devices.list.iter().all(|d| d.device_id != "phone"));
        assert!(devices.list.iter().any(|d| d.device_id == "d0"));
    }

    #[test]
    fn identity_is_made_once_and_reset_replaces_it() {
        let dir = std::env::temp_dir().join(format!("shedbell-lan-id-{}-{}", std::process::id(), now_ms()));
        let lan = Lan::load(dir.clone(), 8642);
        let first = lan.identity().unwrap();
        assert_eq!(first.sid.len(), 16);
        assert_eq!(first.fingerprint.len(), 43, "base64url of 32 bytes, no padding");
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join("key.pem")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let again = Lan::load(dir.clone(), 8642).identity().unwrap();
        assert_eq!((again.sid.clone(), again.fingerprint.clone()), (first.sid.clone(), first.fingerprint.clone()));

        let token = lan.enroll("phone-1", "iPhone").unwrap();
        assert_eq!(lan.authenticate(&token).as_deref(), Some("iPhone"));
        let stored = std::fs::read_to_string(dir.join("devices.json")).unwrap();
        assert!(!stored.contains(&token), "only the hash is stored");
        assert!(stored.contains(&sha256_hex(&token)));

        let sid = lan.reset().unwrap();
        assert_ne!(sid, first.sid);
        assert_ne!(lan.identity().unwrap().fingerprint, first.fingerprint);
        assert_eq!(lan.authenticate(&token), None, "reset forgets every token");
        let _ = std::fs::remove_dir_all(dir);
    }
}
