//! Opens a session with a single packet instead of six round trips (docs/protocol.md, "Express
//! opening"). The phone's first packet carries a fresh secret, which is as safe there as the DTLS
//! fingerprint is in the HTTP offer: Tailscale encrypts both and vouches for who sent them. Everything
//! that is normally negotiated follows from that secret, so the shed can send the picture right away:
//!
//! - ICE: both ends already know that the path works, because the first packet came through. So each
//!   answers its own first checks itself (`Shortcut`). Later checks go out as usual.
//! - DTLS: its place is taken by `Sealed`, which starts out connected, with keys from the secret.
//! - SCTP: both ends' INIT travel in the first packet and its answer, the channels have fixed numbers.
//! - SDP: codec, header extensions, media id and SSRCs are fixed below.
//!
//! Also part of the daemon (`#[path]` in its main.rs).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use str0m::channel::{ChannelConfig, ChannelId, Reliability, SctpInitData};
use str0m::crypto::dtls::{
    DtlsCert, DtlsImplError, DtlsInstance, DtlsOutput, DtlsProvider, DtlsVersion, KeyingMaterial, ProtocolVersion,
    SrtpProfile,
};
use str0m::crypto::{AeadAes128Gcm, AeadAes128GcmCipher, CryptoError, CryptoProvider, Fingerprint};
use str0m::ice::{IceCreds, StunMessage, TransId};
use str0m::media::{MediaKind, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::rtp::{Extension, ExtensionMap, Ssrc};
use str0m::{Candidate, IceConnectionState, Input, Rtc, RtcConfig};

/// Starts every packet of the opening. Its first byte is none that STUN, DTLS or RTP use (RFC 7983).
pub const MAGIC: &[u8; 4] = b"SBX1";
/// The opening's packets are never larger: Tailscale's MTU is 1280.
pub const MAX_PACKET: usize = 1200;
pub const SECRET_LEN: usize = 32;
pub type Secret = [u8; SECRET_LEN];

// What an SDP would say. Part of the protocol: changing one of these needs another MAGIC.
const H264: u8 = 108;
const H264_RTX: u8 = 109;
/// Constrained baseline, as in str0m's own list. The phone decodes whatever the stream says.
const H264_PROFILE: u32 = 0x42e01f;
const VIDEO_SSRC: u32 = 0x5b00_0001;
const VIDEO_RTX_SSRC: u32 = 0x5b00_0002;
const INPUT_STREAM: u16 = 0;
const TICK_STREAM: u16 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Phone,
    Shed,
}

impl Side {
    fn other(self) -> Self {
        match self {
            Side::Phone => Side::Shed,
            Side::Shed => Side::Phone,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Side::Phone => "phone",
            Side::Shed => "shed",
        }
    }
}

/// A packet of the opening: `MAGIC` and JSON. None if it would be too large.
pub fn pack(json: &str) -> Option<Vec<u8>> {
    let packet = [MAGIC, json.as_bytes()].concat();
    (packet.len() <= MAX_PACKET).then_some(packet)
}

/// The JSON of a packet of the opening; None for any other packet.
pub fn unpack(packet: &[u8]) -> Option<&str> {
    std::str::from_utf8(packet.strip_prefix(MAGIC)?).ok()
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.is_ascii() || !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

fn crypto() -> &'static CryptoProvider {
    CryptoProvider::get_default().expect("a crypto provider is installed at startup")
}

/// Independent bytes for each `label`.
fn derive(secret: &[u8], label: &str) -> [u8; 32] {
    crypto().sha256_provider.sha256(&[b"shedbell express 1\0", label.as_bytes(), b"\0", secret].concat())
}

/// The session's secret: the phone's, and the salt of the shed's answer. Without the salt, a first packet
/// taken twice would use the same keys for two sessions.
pub fn session_secret(phone: &[u8], salt: &[u8]) -> Secret {
    derive(&[phone, salt].concat(), "session")
}

fn ice_creds(secret: &Secret, side: Side) -> IceCreds {
    let part = |what: &str, len: usize| to_hex(&derive(secret, &format!("ice {what} {}", side.name()))[..len]);
    IceCreds { ufrag: part("ufrag", 8), pass: part("pass", 16) }
}

/// What stands in for the certificate: public, and different for each side.
fn identity(secret: &Secret, side: Side) -> Vec<u8> {
    derive(secret, &format!("identity {}", side.name())).to_vec()
}

/// One end of a session, connected as soon as its `Shortcut` is done.
pub struct Opened {
    pub rtc: Rtc,
    /// The video's media id and payload type.
    pub video: (Mid, Pt),
    /// The shed waits for it to open instead.
    #[allow(dead_code)]
    pub input: ChannelId,
    pub tick: ChannelId,
    pub shortcut: Shortcut,
}

/// Builds `side`'s end. `init` holds the SCTP INIT of both ends. `config` has everything but codecs,
/// extensions and credentials.
pub fn open(
    config: RtcConfig,
    side: Side,
    secret: &Secret,
    local: SocketAddr,
    remote: SocketAddr,
    init: SctpInitData,
) -> Result<Opened, String> {
    let text = |e: &dyn std::fmt::Display| e.to_string();
    let now = Instant::now();
    let mut extensions = ExtensionMap::empty();
    extensions.set(2, Extension::AbsoluteSendTime);
    extensions.set(3, Extension::TransportSequenceNumber);
    extensions.set(4, Extension::RtpMid);
    let mut config = config
        .clear_codecs()
        .set_extension_map(extensions)
        .set_crypto_provider(Arc::new(CryptoProvider { dtls_provider: &SEALING, ..crypto().clone() }))
        .set_dtls_cert(DtlsCert { certificate: identity(secret, side), private_key: secret.to_vec() })
        .set_local_ice_credentials(ice_creds(secret, side));
    config.codec_config().add_h264(H264.into(), Some(H264_RTX.into()), true, H264_PROFILE);
    let mut rtc = config.build(now);
    rtc.add_local_candidate(Candidate::host(local, "udp").map_err(|e| text(&e))?);
    rtc.add_remote_candidate(Candidate::host(remote, "udp").map_err(|e| text(&e))?);

    let mid = Mid::from("v");
    let mut api = rtc.direct_api();
    api.set_ice_controlling(side == Side::Phone);
    api.set_remote_ice_credentials(ice_creds(secret, side.other()));
    api.set_remote_fingerprint(Fingerprint {
        hash_func: "sha-256".into(),
        bytes: crypto().sha256_provider.sha256(&identity(secret, side.other())).to_vec(),
    });
    api.declare_media(mid, MediaKind::Video);
    let (ssrc, rtx) = (Ssrc::from(VIDEO_SSRC), Some(Ssrc::from(VIDEO_RTX_SSRC)));
    match side {
        Side::Shed => drop(api.declare_stream_tx(ssrc, rtx, mid, None)),
        Side::Phone => {
            api.expect_stream_rx(ssrc, rtx, mid, None);
            api.enable_twcc_feedback();
        }
    }
    api.start_dtls(side == Side::Phone).map_err(|e| text(&e))?;
    api.start_sctp_with_snap(side == Side::Phone, init).map_err(|e| text(&e))?;
    let input = api.create_data_channel(ChannelConfig {
        label: "input".into(),
        negotiated: Some(INPUT_STREAM),
        ..Default::default()
    });
    let tick = api.create_data_channel(ChannelConfig {
        label: "tick".into(),
        ordered: false,
        // The phone's keep-alives are worthless when late. One of the shed's may be repeated once, and the
        // library counts the first time too (see `Tick` in the daemon).
        reliability: Reliability::MaxRetransmits { retransmits: if side == Side::Shed { 2 } else { 0 } },
        negotiated: Some(TICK_STREAM),
        ..Default::default()
    });
    let creds = [ice_creds(secret, side), ice_creds(secret, side.other())];
    let shortcut = Shortcut { side, creds, local, remote, done: false };
    if side == Side::Shed {
        // The phone's check that settles the path.
        let request = shortcut.request();
        rtc.handle_input(receive(remote, local, &request)?).map_err(|e| text(&e))?;
    }
    Ok(Opened { rtc, video: (mid, H264.into()), input, tick, shortcut })
}

fn receive(source: SocketAddr, destination: SocketAddr, packet: &[u8]) -> Result<Input<'_>, String> {
    let contents = packet.try_into().map_err(|e| format!("{e}"))?;
    Ok(Input::Receive(Instant::now(), Receive { proto: Protocol::Udp, source, destination, contents }))
}

/// Answers this end's ICE checks in the other end's name until ICE is done. That skips two
/// round trips which would only prove that packets get through: the opening's packets already did.
pub struct Shortcut {
    side: Side,
    /// This end's and the other's.
    creds: [IceCreds; 2],
    local: SocketAddr,
    remote: SocketAddr,
    done: bool,
}

impl Shortcut {
    /// For every ICE state. From `Completed` on, checks go out as usual.
    pub fn follow(&mut self, state: IceConnectionState) {
        self.done |= state == IceConnectionState::Completed;
    }

    /// For every packet on its way out. Takes this end's checks and hands `rtc` the answer. Returns
    /// whether it did; then the packet needn't be sent.
    pub fn take(&self, rtc: &mut Rtc, packet: &[u8]) -> bool {
        if self.done {
            return false;
        }
        if packet.first().is_none_or(|kind| *kind > 1) {
            return false;
        }
        let Ok(message) = StunMessage::parse(packet) else { return false };
        if message.is_binding_request() {
            let reply = StunMessage::binding_reply(message.trans_id(), self.local);
            let reply = self.signed(reply, &self.creds[1]);
            if let Ok(input) = receive(self.remote, self.local, &reply) {
                let _ = rtc.handle_input(input);
            }
        }
        true
    }

    /// The other end's check of this one, which also settles the path.
    fn request(&self) -> Vec<u8> {
        const PRIORITY: u32 = 1_853_817_087;
        let [own, other] = &self.creds;
        let name = format!("{}:{}", own.ufrag, other.ufrag);
        let controlling = self.side == Side::Shed;
        self.signed(StunMessage::binding_request(&name, TransId::new(), controlling, 1, PRIORITY, controlling), own)
    }

    fn signed(&self, message: StunMessage<'_>, creds: &IceCreds) -> Vec<u8> {
        let mut buf = vec![0; 256];
        let sha1 = |key: &[u8], parts: &[&[u8]]| crypto().sha1_hmac_provider.sha1_hmac(key, parts);
        let len = message.to_bytes(Some(creds.pass.as_bytes()), &mut buf, sha1).unwrap_or_default();
        buf.truncate(len);
        buf
    }
}

static SEALING: Sealing = Sealing;

/// Makes `Sealed` in place of DTLS. The secret comes in the certificate's private key.
#[derive(Debug)]
struct Sealing;

impl DtlsProvider for Sealing {
    fn generate_certificate(&self) -> Option<DtlsCert> {
        None
    }

    fn new_dtls(
        &self,
        cert: &DtlsCert,
        now: Instant,
        _: DtlsVersion,
        _: Option<usize>,
    ) -> Result<Box<dyn DtlsInstance>, CryptoError> {
        let secret = cert.private_key.as_slice().try_into().map_err(|_| CryptoError::Other("no secret".into()))?;
        Ok(Box::new(Sealed { secret, now, link: None }))
    }
}

/// Protects the data channels with AES-128-GCM, one key per direction. A packet is a header with its
/// number, and the sealed SCTP packet; the number is the nonce. Like DTLS's own packets they may be
/// repeated (see echo.rs): SCTP drops what it has.
struct Sealed {
    secret: Secret,
    now: Instant,
    link: Option<Link>,
}

struct Link {
    side: Side,
    sent: u64,
    seal: Box<dyn AeadAes128GcmCipher>,
    unseal: Box<dyn AeadAes128GcmCipher>,
    /// What str0m hears next.
    steps: std::collections::VecDeque<Step>,
    closed: bool,
}

enum Step {
    Connected,
    Peer(Vec<u8>),
    Keys(Vec<u8>),
    Send(Vec<u8>),
    Received(Vec<u8>),
}

/// The first byte of DTLS's application data, so str0m takes the packets for DTLS.
const DATA: u8 = 23;
/// `DATA`, three zeros, the number. Apple's AES-GCM wants at least 12 bytes next to the data.
const HEADER_LEN: usize = 12;
const NUMBER_AT: usize = 4;

impl std::fmt::Debug for Sealed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sealed")
    }
}

fn nonce(number: u64) -> [u8; AeadAes128Gcm::IV_LEN] {
    let mut nonce = [0; AeadAes128Gcm::IV_LEN];
    nonce[4..].copy_from_slice(&number.to_be_bytes());
    nonce
}

impl DtlsInstance for Sealed {
    fn set_active(&mut self, active: bool) {
        let side = if active { Side::Phone } else { Side::Shed };
        let cipher = |from: Side, encrypt: bool| {
            let key = derive(&self.secret, &format!("data {}", from.name()));
            let key = key[..AeadAes128Gcm::KEY_LEN].try_into().expect("16 of 32 bytes");
            crypto().srtp_provider.aead_aes_128_gcm().create_cipher(key, encrypt)
        };
        // Two keys, then two salts, the phone's first (RFC 5764).
        let keys = [derive(&self.secret, "srtp keys"), derive(&self.secret, "srtp salts")].concat();
        let len = 2 * (AeadAes128Gcm::KEY_LEN + AeadAes128Gcm::SALT_LEN);
        let peer = identity(&self.secret, side.other());
        self.link = Some(Link {
            side,
            sent: 0,
            seal: cipher(side, true),
            unseal: cipher(side.other(), false),
            steps: [Step::Peer(peer), Step::Keys(keys[..len].to_vec()), Step::Connected].into(),
            closed: false,
        });
    }

    fn handle_packet(&mut self, packet: &[u8]) -> Result<(), DtlsImplError> {
        // Also called with an empty packet, for a handshake to begin.
        let (Some(link), [DATA, ..]) = (&mut self.link, packet) else { return Ok(()) };
        let Some((header, sealed)) = packet.split_at_checked(HEADER_LEN) else { return Ok(()) };
        let Some(len) = sealed.len().checked_sub(AeadAes128Gcm::TAG_LEN) else { return Ok(()) };
        let number = u64::from_be_bytes(header[NUMBER_AT..].try_into().expect("8 bytes"));
        // Some providers want room for the tag too.
        let mut data = vec![0; sealed.len()];
        // Not from the other end, or damaged: nothing to answer.
        if link.unseal.decrypt(&nonce(number), &[header], sealed, &mut data).is_ok() {
            data.truncate(len);
            link.steps.push_back(Step::Received(data));
        }
        Ok(())
    }

    fn poll_output<'a>(&mut self, buf: &'a mut [u8]) -> DtlsOutput<'a> {
        let idle = self.now + Duration::from_secs(3600);
        let Some(step) = self.link.as_mut().and_then(|l| l.steps.pop_front()) else { return DtlsOutput::Timeout(idle) };
        let mut lend = |data: &[u8]| {
            buf[..data.len()].copy_from_slice(data);
            data.len()
        };
        match step {
            Step::Connected => DtlsOutput::Connected,
            Step::Keys(keys) => DtlsOutput::KeyingMaterial(KeyingMaterial::new(&keys), SrtpProfile::AEAD_AES_128_GCM),
            Step::Peer(data) => {
                let len = lend(&data);
                DtlsOutput::PeerCert(&buf[..len])
            }
            Step::Send(data) => {
                let len = lend(&data);
                DtlsOutput::Packet(&buf[..len])
            }
            Step::Received(data) => {
                let len = lend(&data);
                DtlsOutput::ApplicationData(&buf[..len])
            }
        }
    }

    fn handle_timeout(&mut self, now: Instant) -> Result<(), DtlsImplError> {
        self.now = now;
        Ok(())
    }

    fn send_application_data(&mut self, data: &[u8]) -> Result<(), DtlsImplError> {
        let link = self.link.as_mut().ok_or(DtlsImplError::HandshakePending)?;
        let number = link.sent;
        link.sent += 1;
        let mut packet = vec![0; HEADER_LEN + data.len() + AeadAes128Gcm::TAG_LEN];
        packet[0] = DATA;
        packet[NUMBER_AT..HEADER_LEN].copy_from_slice(&number.to_be_bytes());
        let (header, sealed) = packet.split_at_mut(HEADER_LEN);
        link.seal
            .encrypt(&nonce(number), header, data, sealed)
            .map_err(|_| DtlsImplError::ConnectionClosed)?;
        link.steps.push_back(Step::Send(packet));
        Ok(())
    }

    fn is_active(&self) -> bool {
        self.link.as_ref().is_some_and(|l| l.side == Side::Phone)
    }

    fn protocol_version(&self) -> Option<ProtocolVersion> {
        None
    }

    fn is_closing(&self) -> bool {
        self.link.as_ref().is_some_and(|l| l.closed)
    }

    fn is_closed(&self) -> bool {
        self.link.as_ref().is_some_and(|l| l.closed && l.steps.is_empty())
    }

    /// The other end hears about it on the `input` channel (`ended`, `bye`).
    fn close(&mut self) -> Result<(), DtlsImplError> {
        if let Some(link) = &mut self.link {
            link.closed = true;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use str0m::media::MediaTime;
    use str0m::{Event, Output};

    const PHONE: &str = "127.0.0.1:5001";
    const SHED: &str = "127.0.0.1:5002";

    struct End {
        opened: Opened,
        events: Vec<String>,
        data: Vec<Vec<u8>>,
        packets: usize,
    }

    impl End {
        fn new(side: Side, secret: &Secret, init: SctpInitData) -> Self {
            let (local, remote) = if side == Side::Phone { (PHONE, SHED) } else { (SHED, PHONE) };
            let config = RtcConfig::new().set_rtp_mode(side == Side::Phone);
            let opened = open(config, side, secret, local.parse().unwrap(), remote.parse().unwrap(), init).unwrap();
            Self { opened, events: vec![], data: vec![], packets: 0 }
        }

        /// What this end sends until it has nothing more to do for now.
        fn drain(&mut self) -> Vec<Vec<u8>> {
            let mut sent = vec![];
            loop {
                match self.opened.rtc.poll_output().unwrap() {
                    Output::Timeout(at) if at <= Instant::now() => {
                        self.opened.rtc.handle_input(Input::Timeout(Instant::now())).unwrap();
                    }
                    // The pacer's pauses within a picture.
                    Output::Timeout(at) if at - Instant::now() < Duration::from_millis(3) => {
                        self.opened.rtc.handle_input(Input::Timeout(at)).unwrap();
                    }
                    Output::Timeout(_) => return sent,
                    Output::Transmit(t) => {
                        if !self.opened.shortcut.take(&mut self.opened.rtc, &t.contents) {
                            sent.push(t.contents.to_vec());
                        }
                    }
                    Output::Event(Event::Connected) => self.events.push("connected".into()),
                    Output::Event(Event::IceConnectionStateChange(state)) => self.opened.shortcut.follow(state),
                    Output::Event(Event::ChannelOpen(_, label)) => self.events.push(label),
                    Output::Event(Event::ChannelData(data)) => self.data.push(data.data),
                    Output::Event(Event::RtpPacket(_)) => self.packets += 1,
                    Output::Event(_) => {}
                }
            }
        }

        fn hear(&mut self, packets: &[Vec<u8>], from: &str, at: &str) {
            for packet in packets {
                self.opened.rtc.handle_input(receive(from.parse().unwrap(), at.parse().unwrap(), packet).unwrap()).unwrap();
                self.drain();
            }
        }
    }

    fn inits() -> [SctpInitData; 2] {
        str0m::crypto::from_feature_flags().install_process_default();
        let (mut phone, mut shed) = (SctpInitData::new(), SctpInitData::new());
        phone.set_remote_init_chunk(shed.local_init_chunk().unwrap());
        shed.set_remote_init_chunk(phone.local_init_chunk().unwrap());
        [phone, shed]
    }

    #[test]
    fn each_end_is_connected_before_it_hears_from_the_other() {
        let [for_phone, for_shed] = inits();
        let secret = session_secret(&[7; 32], &[1; 16]);
        let (mut phone, mut shed) =
            (End::new(Side::Phone, &secret, for_phone), End::new(Side::Shed, &secret, for_shed));
        for end in [&mut shed, &mut phone] {
            // RTCP, which only leaves once the path is settled.
            assert!(end.drain().iter().any(|packet| packet[0] >= 128));
            assert_eq!(end.events, ["connected", "input", "tick"]);
        }

        // The shed's first packets are the picture, and the phone can read them.
        let ((mid, pt), now) = (shed.opened.video, Instant::now());
        let writer = shed.opened.rtc.writer(mid).unwrap();
        let picture = [[0, 0, 0, 1, 0x65].as_slice(), &[9; 3000]].concat();
        writer.write(pt, now, MediaTime::from_90khz(1), picture).unwrap();
        shed.opened.rtc.handle_input(Input::Timeout(now)).unwrap();
        let video = shed.drain();
        phone.hear(&video, SHED, PHONE);
        // The phone's first packets carry input.
        let id = phone.opened.input;
        phone.opened.rtc.channel(id).unwrap().write(false, b"click").unwrap().then_some(()).expect("room");
        let input = phone.drain();
        assert_eq!(phone.packets, 3);
        shed.hear(&input, PHONE, SHED);
        // Repeated, as echo.rs does.
        shed.hear(&input, PHONE, SHED);
        assert_eq!(shed.data, [b"click"]);
        // And the other way round.
        let id = shed.opened.input;
        shed.opened.rtc.channel(id).unwrap().write(false, b"focus").unwrap();
        let note = shed.drain();
        assert!(!note.iter().any(|p| p.windows(5).any(|w| w == b"focus")), "sealed");
        phone.hear(&note, SHED, PHONE);
        assert_eq!(phone.data, [b"focus"]);
    }

    #[test]
    fn another_secret_opens_nothing() {
        let [for_phone, for_shed] = inits();
        let mut phone = End::new(Side::Phone, &session_secret(&[7; 32], &[1; 16]), for_phone);
        let mut shed = End::new(Side::Shed, &session_secret(&[7; 32], &[2; 16]), for_shed);
        phone.drain();
        shed.drain();
        let id = phone.opened.input;
        phone.opened.rtc.channel(id).unwrap().write(false, b"click").unwrap().then_some(()).expect("room");
        let input = phone.drain();
        assert!(!input.is_empty());
        shed.hear(&input, PHONE, SHED);
        assert!(shed.data.is_empty());
    }

    #[test]
    fn packets_of_the_opening_are_told_apart() {
        let packet = pack(r#"{"v":1}"#).unwrap();
        assert_eq!(unpack(&packet), Some(r#"{"v":1}"#));
        for other in [[0, 1].as_slice(), &[23, 254], &[0x80, 96], b"SBX", b""] {
            assert_eq!(unpack(other), None);
        }
        assert_eq!(pack(&"x".repeat(MAX_PACKET)), None);
        assert_eq!(from_hex(&to_hex(&[0, 255, 16])), Some(vec![0, 255, 16]));
        for bad in ["0", "zz", "é"] {
            assert_eq!(from_hex(bad), None);
        }
    }
}
