//! One live session at a time: the phone watches and controls the target window of a request,
//! and can switch it to another window (or the whole screen) without reconnecting.

use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr};
use std::ops::RangeInclusive;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use str0m::bwe::{Bitrate, BweKind};
use str0m::change::{SdpAnswer, SdpOffer};
use str0m::channel::{ChannelConfig, ChannelId, Reliability, SctpInitData};
use str0m::format::Codec;
use str0m::media::{MediaTime, Mid, Pt};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, IceConnectionState, Input, Output, Rtc, RtcConfig};
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot};

use crate::capture::{self, Capture, CaptureConfig, Frame};
use crate::echo::Echo;
use crate::express;
use crate::input::Injector;
use crate::protocol::{InputMessage, Request, TargetChoice};
use crate::stats::Stats;
use crate::window::{self, Choice, Rect, Source, Target, WindowWatcher};

/// At most: only what changes is captured, and a slower display sets its own pace.
const FPS: u32 = 120;
const MAX_BITRATE: u64 = 60_000_000;
/// The IP header's mark for interactive video (DSCP AF41).
const INTERACTIVE_VIDEO: u32 = 34 << 2;
const MIN_BITRATE: u64 = 500_000;
/// Where the bandwidth estimate starts. It also sets the pacer's speed, and it can't rise on a mostly
/// static page: at 1.5 Mbps a 16 KB repaint took 100 ms to leave, and the Mac's encoder dropped most
/// small changes and left pages blurry. What isn't there is found out within moments (see `Trust`).
const INITIAL_ESTIMATE: u64 = 30_000_000;

/// Longest side of the encoded video. Phones are up to 2868 px tall; more only costs bandwidth. The
/// Mac's encoder takes 12 ms for such a frame, too long for 120 a second, and 7 ms for this one.
const MAX_DIMENSION: f64 = if cfg!(target_os = "linux") { 2880.0 } else { 1920.0 };
/// Windows that appeared or changed this long before a request count as "the agent just opened it".
const RECENT_BEFORE_REQUEST_MS: u64 = 90_000;
/// Keep the phone's Wi-Fi radio awake: without downlink traffic it dozes and the next packet waits
/// up to ~300 ms (measured by Sill). A 1-byte message on the `tick` channel whenever no media went
/// out for this long keeps round trips flat on static pages.
const TICK_INTERVAL: Duration = Duration::from_millis(30);
/// A frame that keeps the link busy for less than this is sent again a moment later (see echo.rs).
/// That covers most answers to a click or a letter; bigger ones wait for the phone to ask.
const ECHO_COST: Duration = Duration::from_millis(2);
const FRAME_AGAIN: &[Duration] = &[Duration::from_millis(7)];
/// A keyframe asked for this recently is probably still on its way.
const KEYFRAME_TRAVEL: Duration = Duration::from_millis(300);
/// How long an unreachable phone may take to come back before the session ends.
const ICE_GRACE: Duration = Duration::from_secs(15);
/// How often to look for popups over the target window, and how long to keep showing them after.
const POPUP_POLL: Duration = Duration::from_millis(120);
const POPUP_LINGER: Duration = Duration::from_secs(2);
/// How often to check which field has focus on the shed (for the phone's password button).
const FOCUS_POLL: Duration = Duration::from_millis(300);
/// A field that loses focus is reported only after this long: clicking into a field and the
/// dropdowns that open on it (autofill lists, password-manager prompts) blur it for a moment.
const FOCUS_LOSS_AFTER: Duration = Duration::from_millis(1200);

pub struct Sessions {
    current: Mutex<Option<Active>>,
    /// How many sessions were asked for so far.
    asked: AtomicU64,
    watcher: Arc<WindowWatcher>,
}

struct Active {
    request_id: String,
    /// Its place in the order sessions were asked for.
    turn: u64,
    stop: oneshot::Sender<EndReason>,
    control: mpsc::UnboundedSender<Control>,
}

/// Why the shed ends a session on purpose. The viewer is told (`{"t":"ended","reason":…}`) so it
/// doesn't reconnect on its own: two devices doing that would take the one stream from each other
/// forever.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    /// Another device opened a session on this shed.
    Replaced,
    /// The request was resolved, declined or cancelled.
    Closed,
}

impl EndReason {
    fn message(self) -> String {
        let reason = match self {
            EndReason::Replaced => "replaced",
            EndReason::Closed => "closed",
        };
        serde_json::json!({ "t": "ended", "reason": reason }).to_string()
    }
}

enum Control {
    Switch(TargetChoice, oneshot::Sender<Result<(), String>>),
    /// The shed's clipboard changed to text of this many characters (`None`: too long to offer).
    Clipboard(Option<usize>),
    /// Something the human should know about their input (a refused fill), shown on the phone.
    Notice(String),
    /// A login was typed; whether its password went in too (else the phone keeps it ready).
    Filled { password: bool },
    /// A message for the phone about a passkey prompt.
    #[cfg(target_os = "linux")]
    Passkey(String),
    /// The popups found over this window.
    Popups(u32, Vec<window::Popup>),
    /// What has focus in this window; None while a popup hides it.
    Focus(u32, Option<crate::focus::Focus>),
}

/// How the error begins when macOS hands out no picture at all, rather than lacking the window.
pub const NO_CAPTURE: &str = "screen capture unavailable";

/// Why a session didn't start.
pub struct StartError {
    /// The kind of reason, for the log.
    pub why: &'static str,
    /// For the human. Can name windows, so it never goes into the log.
    pub text: String,
}

impl StartError {
    fn no_window(text: String) -> Self {
        let why = if !crate::status::permissions().screen_recording {
            "permission missing"
        } else if text.starts_with(NO_CAPTURE) {
            "capture failed"
        } else {
            "window not found"
        };
        Self { why, text }
    }
}

impl<T: Into<String>> From<T> for StartError {
    fn from(text: T) -> Self {
        Self { why: "connection setup failed", text: text.into() }
    }
}

/// How the phone asks for a session.
pub enum Opening {
    /// Over HTTP. Video goes out from `host`, on a port from `ports` (the LAN's fixed range, so a firewall
    /// can allow it) or any port.
    Offer { offer: SdpOffer, host: IpAddr, ports: Option<RangeInclusive<u16>> },
    /// With a single packet (see hello.rs).
    Express(Express),
}

pub struct Express {
    pub secret: express::Secret,
    /// The phone knows its port.
    pub socket: UdpSocket,
    pub phone: SocketAddr,
    pub init: SctpInitData,
}

/// The connection to the phone.
struct Connection {
    rtc: Rtc,
    socket: UdpSocket,
    /// Else they follow from what the phone offered.
    video: Option<(Mid, Pt)>,
    tick: Tick,
    shortcut: Option<express::Shortcut>,
    answer: Option<SdpAnswer>,
}

impl Connection {
    /// Ready for `opening`, on another thread: str0m tests its cryptography for each connection, which takes
    /// about 30 ms on a Mac.
    async fn new(opening: Opening) -> Result<Self, String> {
        let config = RtcConfig::new()
            .clear_codecs()
            .enable_h264(true)
            .enable_bwe(Some(Bitrate::bps(INITIAL_ESTIMATE)))
            .set_stats_interval(Some(Duration::from_secs(1)));
        match opening {
            Opening::Offer { offer, host, ports } => {
                let mut rtc = blocking(move || config.build(Instant::now())).await?;
                let socket = bind_udp(host, ports).await?;
                let local = socket.local_addr().map_err(|e| e.to_string())?;
                rtc.add_local_candidate(Candidate::host(local, "udp").map_err(|e| e.to_string())?);
                let answer = Some(rtc.sdp_api().accept_offer(offer).map_err(|e| e.to_string())?);
                Ok(Self { rtc, socket, video: None, tick: Tick::default(), shortcut: None, answer })
            }
            Opening::Express(Express { secret, socket, phone, init }) => {
                let local = socket.local_addr().map_err(|e| e.to_string())?;
                let open = move || express::open(config, express::Side::Shed, &secret, local, phone, init);
                let express::Opened { rtc, video, tick, shortcut, .. } = blocking(open).await??;
                let tick = Tick { channel: Some(tick), replaced: true };
                Ok(Self { rtc, socket, video: Some(video), tick, shortcut: Some(shortcut), answer: None })
            }
        }
    }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.map_err(|e| e.to_string())
}

impl Sessions {
    pub fn new(watcher: Arc<WindowWatcher>) -> Self {
        Self { current: Mutex::new(None), asked: AtomicU64::new(0), watcher }
    }

    /// Starts streaming the request's window to the phone behind `opening`, replacing any running
    /// session. Returns the answer to an offer.
    pub async fn start(&self, request: &Request, opening: Opening) -> Result<Option<SdpAnswer>, StartError> {
        let turn = self.asked.fetch_add(1, Relaxed);
        let (app, title) = (request.app.clone(), request.title.clone());
        let recent = self.watcher.changed_since(request.created_at.saturating_sub(RECENT_BEFORE_REQUEST_MS));
        // That needs nothing from the window, so it happens during the search.
        let building = tokio::spawn(Connection::new(opening));
        #[cfg(target_os = "linux")]
        crate::awake::early();
        let lease = window::SessionLease::new();
        // A task of its own holds the lease until the pick is done: if the phone gives up
        // meanwhile, the blocking work still finishes and may shape a window, which the lease
        // has to put back.
        let picking = tokio::spawn(async move {
            let picked = pick(move || {
                window::resolve_source(Choice::Hints { app: app.as_deref(), title: title.as_deref(), recent: &recent })
            });
            picked.await.map(|picked| (lease, picked))
        });
        let (lease, (source, target)) = picking.await.map_err(|e| e.to_string())?.map_err(StartError::no_window)?;

        let Connection { rtc, socket, video, tick, shortcut, answer } = building.await.map_err(|e| e.to_string())??;
        // Wi-Fi sends interactive video ahead of downloads, with shorter waits between bursts.
        if let Err(e) = socket2::SockRef::from(&socket).set_tos_v4(INTERACTIVE_VIDEO) {
            println!("[net] could not mark the video for Wi-Fi: {e}");
        }
        crate::net::mark_interactive_video(&socket);

        let stats = Arc::new(Stats::default());
        let (frame_tx, frame_rx) = mpsc::unbounded_channel();
        let source = Arc::new(source);
        let region = crate::net::flag("app_capture", false).then_some(target.frame);
        let capture = open_capture(source.clone(), &target, region, stats.clone(), frame_tx.clone())
            .await
            .map_err(|text| StartError { why: "capture failed", text })?;
        println!(
            "[session] {} → \"{}\" ({}) {}x{} pt",
            request.id, target.title, target.app, target.frame.width, target.frame.height
        );
        // Network diagnostics launch system tools and must not delay the SDP answer.
        tokio::task::spawn_blocking(|| println!("[net] {}", crate::net::describe_link()));

        let (stop_tx, stop_rx) = oneshot::channel();
        let (control_tx, control_rx) = mpsc::unbounded_channel();
        // "Use copied text" on the phone: a watcher thread, off the media loop, for the session's life.
        let (alive, announce) = (control_tx.clone(), control_tx.clone());
        crate::clipboard::watch(
            move || !alive.is_closed(),
            move |len| {
                let _ = announce.send(Control::Clipboard(len));
            },
        );
        let previous = {
            let mut current = self.lock();
            // A slow start must not take the stream from a session asked for after it.
            if current.as_ref().is_some_and(|a| a.turn > turn) {
                return Err("A newer session took over.".into());
            }
            current.replace(Active { request_id: request.id.clone(), turn, stop: stop_tx, control: control_tx })
        };
        if let Some(previous) = previous {
            let _ = previous.stop.send(EndReason::Replaced);
        }
        let notices = self.lock().as_ref().map(|a| a.control.clone()).ok_or("session vanished")?;
        let shown_focus = Arc::new(Mutex::new(None));
        let overlays = Arc::new(tokio::task::spawn_blocking(window::resident_overlays).await.unwrap_or_default());
        let peer = Peer {
            rtc,
            shortcut,
            socket: Arc::new(socket),
            video,
            input: None,
            connected: false,
            awaiting_keyframe: true,
            keyframe_asked: None,
            epoch: Instant::now(),
            frame: Arc::new(Mutex::new(target.frame)),
            input_tx: spawn_injector(notices.clone(), shown_focus.clone(), overlays.clone()),
            notices,
            stats,
            capture,
            frame_tx,
            target,
            tick,
            disconnected_at: None,
            source,
            region,
            overlays,
            popups: Vec::new(),
            last_popup: None,
            #[cfg(target_os = "macos")]
            login_requested: request.login,
            focus: shown_focus,
            focus_lost_at: None,
            seeking_popups: false,
            seeking_focus: false,
            #[cfg(target_os = "linux")]
            security_key: None,
            ticks: crate::net::flag("tick", true),
            trust: Trust::default(),
            last_media: Instant::now(),
            last_frame: None,
            echo: Echo::new(FRAME_AGAIN),
            small_leaving: false,
        };
        tokio::spawn(async move {
            peer.run(frame_rx, stop_rx, control_rx).await;
            println!("[session] ended");
            drop(lease);
        });
        Ok(answer)
    }

    /// Points the running session of `request_id` at another window or the whole screen.
    pub async fn switch(&self, request_id: &str, choice: TargetChoice) -> Result<(), String> {
        let control = self
            .lock()
            .as_ref()
            .filter(|a| a.request_id == request_id)
            .map(|a| a.control.clone())
            .ok_or("no live session for this request")?;
        let (reply, result) = oneshot::channel();
        control.send(Control::Switch(choice, reply)).map_err(|_| "session ended")?;
        result.await.map_err(|_| "session ended".to_string())?
    }

    /// Ends the session if it belongs to `request_id`, telling its viewer why.
    pub fn stop_for(&self, request_id: &str, reason: EndReason) {
        let mut current = self.lock();
        if current.as_ref().is_some_and(|a| a.request_id == request_id) {
            if let Some(active) = current.take() {
                let _ = active.stop.send(reason);
            }
        }
    }

    /// Whether a phone is connected to `request_id`'s session. A session whose phone left stays
    /// recorded until the next one replaces it, but its media loop has ended by then.
    pub fn is_live_for(&self, request_id: &str) -> bool {
        self.lock()
            .as_ref()
            .is_some_and(|a| a.request_id == request_id && !a.control.is_closed())
    }

    /// Whether a phone is streaming right now (for `/v1/status`).
    pub fn is_active(&self) -> bool {
        self.active_request().is_some()
    }

    /// The request a session is streaming right now, if any. A session that ended on its own (the
    /// phone went away) has dropped its control receiver.
    pub fn active_request(&self) -> Option<String> {
        self.lock().as_ref().filter(|a| !a.control.is_closed()).map(|a| a.request_id.clone())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Active>> {
        self.current.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The session's UDP socket: the first free port of `ports`, or any port.
async fn bind_udp(host: IpAddr, ports: Option<RangeInclusive<u16>>) -> Result<UdpSocket, String> {
    let Some(ports) = ports else {
        return UdpSocket::bind((host, 0)).await.map_err(|e| e.to_string());
    };
    let (first, last) = (*ports.start(), *ports.end());
    for port in ports {
        if let Ok(socket) = UdpSocket::bind((host, port)).await {
            return Ok(socket);
        }
    }
    Err(format!("UDP ports {first}–{last} on {host} are all in use"))
}

/// Resolves a capture source off the async runtime and raises the window: macOS throttles
/// covered windows, so a session must not stream one that sits behind others.
async fn pick(
    resolve: impl FnOnce() -> Result<(Source, Target), String> + Send + 'static,
) -> Result<(Source, Target), String> {
    tokio::task::spawn_blocking(move || {
        let (source, target) = resolve()?;
        if matches!(source, Source::Window(_)) {
            if let Err(e) = window::raise(&target) {
                println!("[session] could not raise window: {e}");
            }
        }
        Ok((source, target))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Starts capturing `source` at a resolution suited to phones; frames go to `frames`.
async fn open_capture(
    source: Arc<Source>,
    target: &Target,
    region: Option<Rect>,
    stats: Arc<Stats>,
    frames: mpsc::UnboundedSender<Frame>,
) -> Result<Capture, String> {
    let shown = region.unwrap_or(target.frame);
    let scale = window::backing_scale();
    let longest = shown.width.max(shown.height) * scale;
    let scale = if longest > MAX_DIMENSION { scale * MAX_DIMENSION / longest } else { scale };
    let (width, height) = (((shown.width * scale) as u32) & !1, ((shown.height * scale) as u32) & !1);
    tokio::task::spawn_blocking(move || {
        let (filter, crop) = source.filter(region)?;
        let config = CaptureConfig { width, height, fps: FPS, initial_bitrate: INITIAL_ESTIMATE as i32, crop };
        capture::start(&filter, &config, stats, frames).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Whether a window moved or resized by more than 2 pt.
#[cfg(target_os = "macos")]
pub fn moved_rect(a: Rect, b: Rect) -> bool {
    moved(a, b)
}

fn moved(a: Rect, b: Rect) -> bool {
    (a.x - b.x).abs() > 2.0 || (a.y - b.y).abs() > 2.0 || (a.width - b.width).abs() > 2.0 || (a.height - b.height).abs() > 2.0
}

/// A thread that applies input in order; it ends when the session drops its sender.
fn spawn_injector(
    notices: mpsc::UnboundedSender<Control>,
    shown_focus: Arc<Mutex<Option<crate::focus::Focus>>>,
    overlays: Arc<HashSet<u32>>,
) -> std::sync::mpsc::Sender<(InputMessage, Target)> {
    let (tx, rx) = std::sync::mpsc::channel::<(InputMessage, Target)>();
    std::thread::spawn(move || {
        let mut injector = Injector::default();
        #[cfg(target_os = "linux")]
        if let Err(e) = injector.prepare() {
            println!("[session] input isn't ready: {e}");
        }
        #[cfg(target_os = "linux")]
        crate::focus::session_started();
        let mut focus = FocusGuard::default();
        for (message, target) in rx {
            // Never raise a different window to satisfy an approval made against an earlier frame.
            #[cfg(target_os = "macos")]
            if let InputMessage::OnePassword { target: approved } = &message {
                let current = crate::focus::read_window(target.pid, target.window_id, true);
                if notices.is_closed() {
                    break;
                }
                if !approved.matches(lock(&shown_focus).as_ref(), &current) {
                    let _ = notices.send(Control::Notice(
                        "The active page or window changed, or 1Password is unavailable. Check the Mac and try again.".into(),
                    ));
                } else if let Err(e) = crate::input::universal_autofill() {
                    let _ = notices.send(Control::Notice(format!("Couldn’t start 1Password. {e}")));
                }
                continue;
            }
            if let InputMessage::Login { user, s, #[cfg(target_os = "macos")] target: approved } = &message {
                if notices.is_closed() { break; }
                #[cfg(target_os = "macos")]
                if approved.is_none() {
                    focus.ensure_front(&target, &overlays);
                }
                match type_login(
                    &mut injector, &target, &shown_focus, &overlays, user, s,
                    #[cfg(target_os = "macos")]
                    approved.as_ref(),
                ) {
                    Ok(password) => {
                        println!("[input] login filled (password {})", if password { "too" } else { "kept for the next step" });
                        let _ = notices.send(Control::Filled { password });
                    }
                    Err(e) => {
                        println!("[input] login refused: {e}");
                        let _ = notices.send(Control::Notice(
                            "Login not filled. Check the website and select the login field again.".into(),
                        ));
                    }
                }
                continue;
            }
            if matches!(
                message,
                InputMessage::Pointer { phase: crate::protocol::PointerPhase::Down, .. }
                    | InputMessage::Key { .. }
                    | InputMessage::Text { .. }
                    | InputMessage::Paste { .. }
                    | InputMessage::Fill { .. }
            ) {
                focus.ensure_front(&target, &overlays);
            }
            if let InputMessage::Fill { s, field } = &message {
                // Checked right before typing: the page may have moved on since the phone asked.
                let focused = focused_field(&target, &shown_focus, &overlays);
                if focused != Some(*field) {
                    println!("[input] fill refused: wanted {field:?}, focus is on {focused:?}");
                    let _ = notices.send(Control::Notice(refusal(*field)));
                    continue;
                }
                if let Err(e) = replace_field(&mut injector, s, &target) {
                    println!("[session] input failed: {e}");
                }
                continue;
            }
            if let Err(e) = injector.apply(message, target.frame) {
                println!("[session] input failed: {e}");
            }
        }
    });
    tx
}

/// The kind of field with focus right now. Chrome's own autofill list (and password-manager
/// prompts) take Accessibility focus while open, but typing still goes to the field under them:
/// then the field the phone was last shown counts.
fn focused_field(
    target: &Target,
    shown: &Mutex<Option<crate::focus::Focus>>,
    overlays: &HashSet<u32>,
) -> Option<crate::focus::Field> {
    let focused = target_focus(target).field;
    if focused.is_none() && !window::popups(target, overlays).is_empty() {
        return lock(shown).as_ref().and_then(|f| f.field);
    }
    focused
}

/// The focus in the session's window. On Linux a browser's windows share one process, so the field
/// another of its windows last focused must not count.
fn target_focus(target: &Target) -> crate::focus::Focus {
    #[cfg(target_os = "macos")]
    return crate::focus::read(target.pid);
    #[cfg(not(target_os = "macos"))]
    crate::focus::read_window(target.pid, target.window_id, false)
}

/// Types over what the focused field holds: after a wrong password the last try is still there.
fn replace_field(injector: &mut Injector, s: &str, target: &Target) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let several_lines = crate::focus::Entry::focused(target.pid).is_text_area();
    #[cfg(not(target_os = "macos"))]
    let several_lines = true;
    for (k, mods) in select_all(several_lines) {
        injector.apply(InputMessage::Key { k, mods }, target.frame)?;
    }
    injector.apply(InputMessage::Text { s: s.to_string() }, target.frame)
}

/// The keys that select everything in a field. On a Mac ⌘A is a menu command, and Chrome carries it
/// out while it already takes the letters typed after it: it then selects those too, and the next one
/// replaces them. ⌃A and ⌃⇧E (start of the line, select to its end) stay in order with the letters.
/// Unlike arrow keys they also leave an open list of suggestions alone.
fn select_all(several_lines: bool) -> Vec<(crate::protocol::Key, Vec<crate::protocol::Modifier>)> {
    use crate::protocol::{Key, Modifier};
    if several_lines {
        vec![(Key::Char('a'), vec![Modifier::Cmd])]
    } else {
        vec![(Key::Char('a'), vec![Modifier::Ctrl]), (Key::Char('e'), vec![Modifier::Ctrl, Modifier::Shift])]
    }
}

/// As `replace_field`, but fails if the field doesn't hold as many characters as were typed.
fn fill_field(injector: &mut Injector, s: &str, target: &Target) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let entry = crate::focus::Entry::focused(target.pid);
    replace_field(injector, s, target)?;
    #[cfg(target_os = "macos")]
    if !entry.took(s) {
        return Err("the field doesn't hold what was typed".into());
    }
    Ok(())
}

/// Types a saved login into the focused field: the password into a password field; into a username
/// field the username, then Tab and the password if Tab lands on a password field. Returns whether
/// the password went in.
fn type_login(
    injector: &mut Injector,
    target: &Target,
    shown: &Mutex<Option<crate::focus::Focus>>,
    overlays: &HashSet<u32>,
    user: &str,
    password: &str,
    #[cfg(target_os = "macos")] approved: Option<&crate::focus::AutofillTarget>,
) -> Result<bool, String> {
    use crate::focus::Field;
    const NEXT_FIELD_WAIT: Duration = Duration::from_millis(600);
    // A verified browser login may never use the last field underneath a popup.
    let live_field = || {
        #[cfg(target_os = "macos")]
        if let Some(approved) = approved {
            let current = crate::focus::read_window(target.pid, target.window_id, false);
            return current.field.filter(|&field| current.allows_login(approved, field));
        }
        target_focus(target).field
    };
    #[cfg(target_os = "macos")]
    let first = if let Some(approved) = approved {
        let expected = if user.is_empty() { Field::Password } else { Field::Text };
        if !lock(shown).as_ref().is_some_and(|f| f.allows_login(approved, expected)) {
            return Err("login target changed".into());
        }
        live_field().filter(|&field| field == expected)
    } else {
        focused_field(target, shown, overlays)
    };
    #[cfg(not(target_os = "macos"))]
    let first = focused_field(target, shown, overlays);
    match first {
        Some(Field::Password) => {
            fill_field(injector, password, target)?;
            Ok(true)
        }
        Some(Field::Text) => {
            fill_field(injector, user, target)?;
            let tab = InputMessage::Key { k: crate::protocol::Key::Tab, mods: Vec::new() };
            injector.apply(tab, target.frame)?;
            // A two-step login has no password field yet: the phone keeps the password for it.
            let started = Instant::now();
            while started.elapsed() < NEXT_FIELD_WAIT {
                std::thread::sleep(Duration::from_millis(60));
                if live_field() == Some(Field::Password) {
                    fill_field(injector, password, target)?;
                    return Ok(true);
                }
            }
            Ok(false)
        }
        None => Err("no field has focus".into()),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn refusal(field: crate::focus::Field) -> String {
    match field {
        crate::focus::Field::Password => {
            "Not typed: the field with focus on the shed isn't a password field. Tap the password field first."
        }
        crate::focus::Field::Text => "Not typed: no text field has focus on the shed. Tap the username field first.",
    }
    .into()
}

/// Agents keep working while the human fixes things, and another window may come to the front.
/// Before a click or keystroke, bring the target back and hold the input until it is up, so the
/// first click isn't eaten as "activate" or lands on the wrong window.
#[derive(Default)]
struct FocusGuard {
    last_check: Option<Instant>,
    last_raise: Option<Instant>,
    /// This window was on top after a raise, but its app never became active. Some dialogs and helper
    /// apps are like that, so it isn't worth waiting for again until something changes.
    stays_inactive: Option<u32>,
}

/// Where the session's window is, for input.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Standing {
    /// On top, and input can go out: its app is active, or another app's dialog over it may have the keyboard.
    Front,
    /// On top, but the keyboard belongs to another app that shows nothing over it.
    Inactive,
    Behind,
}

impl Standing {
    fn of(target: &Target, overlays: &HashSet<u32>) -> Self {
        if !window::is_front(target.pid, target.window_id) {
            Self::Behind
        } else if crate::focus::is_active(target.pid) || window::dialog_over(target, overlays) {
            Self::Front
        } else {
            Self::Inactive
        }
    }
}

impl FocusGuard {
    const CHECK_EVERY: Duration = Duration::from_millis(500);
    const RAISE_EVERY: Duration = Duration::from_secs(2);
    const HOLD_AT_MOST: Duration = Duration::from_millis(600);
    /// A key sent some 10 ms after a window got its focus back can lose its release on Linux, and
    /// the app then repeats it until the next one. Most likely the input method (fcitx) takes over
    /// the keyboard in that moment. Rare, so give it time to settle.
    const SETTLE: Duration = Duration::from_millis(if cfg!(target_os = "linux") { 100 } else { 0 });

    fn ensure_front(&mut self, target: &Target, overlays: &HashSet<u32>) {
        if target.window_id == 0 || self.last_check.is_some_and(|t| t.elapsed() < Self::CHECK_EVERY) {
            return;
        }
        self.last_check = Some(Instant::now());
        self.bring_back(target.window_id, || Standing::of(target, overlays), || window::raise(target));
    }

    fn bring_back(&mut self, window: u32, look: impl Fn() -> Standing, raise: impl FnOnce() -> Result<(), String>) {
        let mut standing = look();
        if standing != Standing::Inactive {
            self.stays_inactive = None;
        }
        if standing == Standing::Front
            || self.stays_inactive == Some(window)
            || self.last_raise.is_some_and(|t| t.elapsed() < Self::RAISE_EVERY)
        {
            return;
        }
        self.last_raise = Some(Instant::now());
        match raise() {
            Err(e) => println!("[session] could not bring the window back: {e}"),
            Ok(()) => {
                let started = Instant::now();
                standing = look();
                while standing != Standing::Front && started.elapsed() < Self::HOLD_AT_MOST {
                    std::thread::sleep(Duration::from_millis(40));
                    standing = look();
                }
                std::thread::sleep(Self::SETTLE);
            }
        }
        if standing == Standing::Inactive {
            self.stays_inactive = Some(window);
        }
    }
}

/// Keep-awake channel (see TICK_INTERVAL). The phone opens one without retransmits. The SCTP library
/// gives up such a tick as soon as it is sent, and when an acknowledgement arrives while the next tick
/// is under way, it tells the phone what it gave up. The phone acknowledges that at once, and so on:
/// from 30 ms of round trip on this went round for the whole session, up to hundreds of packets a
/// second. So the shed opens a channel of its own, where only a lost tick is given up.
#[derive(Default)]
struct Tick {
    channel: Option<ChannelId>,
    replaced: bool,
}

impl Tick {
    /// The phone sends on the `tick` channel that opened last. Something arriving on its own one shows
    /// that it is open there, so the one from here will be the last.
    fn heard(&mut self, rtc: &mut Rtc) {
        if !std::mem::replace(&mut self.replaced, true) {
            rtc.direct_api().create_data_channel(ChannelConfig {
                label: "tick".into(),
                ordered: false,
                // The library counts the first time too: one retransmit.
                reliability: Reliability::MaxRetransmits { retransmits: 2 },
                ..Default::default()
            });
        }
    }
}

/// How far the bandwidth estimate is to be believed. It sinks by itself: on a still page a little
/// Wi-Fi jitter reads as congestion, and with next to nothing sent it hardly recovers. Real sessions spent a fifth of their time below 1 Mbps without losing a
/// packet, and every frame then takes that much longer. So a low estimate counts only on a link that
/// shows it is full, by losing packets or by a queue that makes round trips longer; else the
/// estimate starts over. A link that was full is trusted with less for a while.
struct Trust {
    /// Below this the estimate has to be confirmed.
    floor: u64,
    best_rtt: Option<Duration>,
    full_at: Option<Instant>,
    raised_at: Option<Instant>,
}

impl Default for Trust {
    fn default() -> Self {
        Self { floor: Self::FLOOR, best_rtt: None, full_at: None, raised_at: None }
    }
}

impl Trust {
    const FLOOR: u64 = 20_000_000;
    const LOWEST: u64 = 2_000_000;
    /// More loss than Wi-Fi has by itself.
    const LOSS: f32 = 0.02;
    /// Round trips this much longer than the best one mean packets are queueing.
    const QUEUE: Duration = Duration::from_millis(60);
    const HOLD: Duration = Duration::from_secs(3);
    const RECOVER_EVERY: Duration = Duration::from_secs(8);

    fn observe(&mut self, loss: f32, rtt: Option<Duration>, now: Instant) {
        if let Some(rtt) = rtt {
            self.best_rtt = Some(self.best_rtt.map_or(rtt, |best| best.min(rtt)));
        }
        let queueing = rtt.zip(self.best_rtt).is_some_and(|(rtt, best)| rtt > best + Self::QUEUE);
        if loss >= Self::LOSS || queueing {
            self.full_at = Some(now);
        }
    }

    /// Takes a new estimate; returns where it should start over instead, if it isn't believed.
    fn judge(&mut self, estimate: u64, now: Instant) -> Option<u64> {
        let since = |t: Option<Instant>| t.map(|t| now.saturating_duration_since(t));
        if since(self.full_at).is_some_and(|t| t < Self::HOLD) {
            self.floor = self.floor.min(estimate).max(Self::LOWEST);
            self.raised_at = Some(now);
            return None;
        }
        if self.floor < Self::FLOOR && since(self.raised_at).is_none_or(|t| t >= Self::RECOVER_EVERY) {
            self.floor = (self.floor * 3 / 2).min(Self::FLOOR);
            self.raised_at = Some(now);
        }
        (estimate < self.floor).then_some(self.floor * 3 / 2)
    }
}

struct Peer {
    rtc: Rtc,
    shortcut: Option<express::Shortcut>,
    socket: Arc<UdpSocket>,
    video: Option<(Mid, Pt)>,
    input: Option<str0m::channel::ChannelId>,
    connected: bool,
    /// After (re)connecting or switching windows, drop frames until a keyframe so the decoder
    /// starts cleanly.
    awaiting_keyframe: bool,
    /// When the encoder was last asked for a keyframe.
    keyframe_asked: Option<Instant>,
    epoch: Instant,
    /// Where the window currently is; input coordinates map through this.
    frame: Arc<Mutex<Rect>>,
    /// Input is injected on its own thread: typing paces itself and must not stall media.
    input_tx: std::sync::mpsc::Sender<(InputMessage, Target)>,
    /// Back into the media loop, for findings of blocking work.
    notices: mpsc::UnboundedSender<Control>,
    stats: Arc<Stats>,
    /// The running capture; replacing it stops the old one.
    capture: Capture,
    frame_tx: mpsc::UnboundedSender<Frame>,
    target: Target,
    tick: Tick,
    ticks: bool,
    trust: Trust,
    last_media: Instant,
    /// RTP time of the last frame sent. The ticks repeat it: when the last change of a page gets
    /// lost, nothing else tells the phone that its picture is old.
    last_frame: Option<u32>,
    echo: Echo,
    /// The packets on their way out belong to a small frame.
    small_leaving: bool,
    disconnected_at: Option<Instant>,
    /// What the capture draws from; kept so a popup can widen it without looking for the window
    /// again, which would raise it and close the popup.
    source: Arc<Source>,
    /// Capturing this part of the screen (a popup is up) instead of the bare window.
    region: Option<Rect>,
    /// Floating windows that were there all along and are no popups (see `resident_overlays`).
    overlays: Arc<HashSet<u32>>,
    /// The popups last seen, kept through POPUP_LINGER.
    popups: Vec<window::Popup>,
    last_popup: Option<Instant>,
    /// What the phone was last told about the focused field; None until told. Shared with the
    /// input thread, which checks fills against it while a popup hides the field.
    focus: Arc<Mutex<Option<crate::focus::Focus>>>,
    #[cfg(target_os = "macos")]
    login_requested: bool,
    /// Since when no field has had focus (see FOCUS_LOSS_AFTER).
    focus_lost_at: Option<Instant>,
    /// Looking for popups or the focus right now. Apps take up to 60 ms to answer: waiting for that
    /// in the media loop would hold back every frame and touch meanwhile.
    seeking_popups: bool,
    seeking_focus: bool,
    /// The iPhone as a security key, for as long as this session lives.
    #[cfg(target_os = "linux")]
    security_key: Option<crate::security_key::Plugged>,
}

impl Peer {
    async fn run(
        mut self,
        mut frames: mpsc::UnboundedReceiver<Frame>,
        mut stop: oneshot::Receiver<EndReason>,
        mut control: mpsc::UnboundedReceiver<Control>,
    ) {
        let mut buf = vec![0u8; 2000];
        let mut report = tokio::time::interval(Duration::from_secs(1));
        let mut tick = tokio::time::interval(TICK_INTERVAL);
        let mut popups = tokio::time::interval(POPUP_POLL);
        let mut focus = tokio::time::interval(FOCUS_POLL);
        focus.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        popups.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let deadline = match self.drain().await {
                Ok(at) => at,
                Err(e) => {
                    println!("[session] {e}");
                    return;
                }
            };
            let socket = self.socket.clone();
            tokio::select! {
                ended = &mut stop => {
                    if let Ok(reason) = ended {
                        self.end(reason).await;
                    }
                    return;
                }
                Some(message) = control.recv() => match message {
                    Control::Switch(choice, reply) => {
                        let _ = reply.send(self.switch(choice, None).await);
                    }
                    Control::Clipboard(len) => self.announce_clipboard(len),
                    Control::Notice(text) => {
                        self.send_input(&serde_json::json!({ "t": "notice", "text": text }).to_string());
                    }
                    Control::Filled { password } => {
                        self.send_input(&serde_json::json!({ "t": "filled", "password": password }).to_string());
                    }
                    #[cfg(target_os = "linux")]
                    Control::Passkey(message) => {
                        self.send_input(&message);
                    }
                    Control::Popups(window, popups) => {
                        self.seeking_popups = false;
                        if window == self.target.window_id {
                            self.follow_popups(popups).await;
                        }
                    }
                    Control::Focus(window, focus) => {
                        self.seeking_focus = false;
                        if window == self.target.window_id {
                            self.follow_focus(focus);
                        }
                    }
                },
                Some(frame) = frames.recv() => {
                    if let Err(e) = self.write(&frame) {
                        println!("[session] write failed: {e}");
                        return;
                    }
                }
                received = socket.recv_from(&mut buf) => {
                    let Ok((n, source)) = received else { continue };
                    let Ok(contents) = buf[..n].try_into() else { continue };
                    let input = Input::Receive(
                        Instant::now(),
                        Receive { proto: Protocol::Udp, source, destination: self.local(), contents },
                    );
                    let _ = self.rtc.handle_input(input);
                }
                _ = tick.tick() => self.keep_awake(),
                _ = popups.tick() => self.seek_popups(),
                _ = focus.tick() => self.seek_focus(),
                _ = tokio::time::sleep_until(deadline.into()) => {
                    let _ = self.rtc.handle_input(Input::Timeout(Instant::now()));
                }
                _ = report.tick() => {
                    if self.disconnected_at.is_some_and(|t| t.elapsed() > ICE_GRACE) {
                        println!("[session] phone gone");
                        return;
                    }
                    if self.connected {
                        self.stats.report();
                    }
                    self.watch_encoder().await;
                    // Windows move; keep input mapping in sync without blocking the media loop.
                    let frame = self.frame.clone();
                    let id = self.target.window_id;
                    if id == 0 {
                        continue; // whole display: its frame doesn't move
                    }
                    // A moved or resized window invalidates the capture crop: restart on it.
                    let current = *frame.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if moved(current, self.target.frame) {
                        let choice = TargetChoice { window: Some(id), screen: false };
                        if let Err(e) = self.switch(choice, self.region.map(|_| current)).await {
                            println!("[session] could not follow the moved window: {e}");
                        }
                    }
                    tokio::task::spawn_blocking(move || {
                        if let Some(rect) = window::current_frame(id) {
                            *frame.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = rect;
                        }
                    });
                }
            }
        }
    }

    /// Looks for popups over the target; the answer comes as `Control::Popups`.
    fn seek_popups(&mut self) {
        if self.target.window_id == 0 || !self.connected || self.seeking_popups || crate::net::flag("app_capture", false) {
            return;
        }
        self.seeking_popups = true;
        let (target, overlays, notices) = (self.target.clone(), self.overlays.clone(), self.notices.clone());
        tokio::spawn(async move {
            let window = target.window_id;
            let popups = tokio::task::spawn_blocking(move || window::popups(&target, &overlays)).await.unwrap_or_default();
            let _ = notices.send(Control::Popups(window, popups));
        });
    }

    /// Captures the part of the screen around the target only while popups are up, so dropdowns,
    /// autofill lists and system dialogs of any process are visible without paying the screen
    /// capture's latency all the time.
    async fn follow_popups(&mut self, popups: Vec<window::Popup>) {
        if !popups.is_empty() {
            if self.region.is_none() {
                println!("[session] popup over target: {:?}", popups.iter().map(|p| (&p.owner, p.frame)).collect::<Vec<_>>());
            }
            self.popups = popups;
            self.last_popup = Some(Instant::now());
        }
        let frame = *lock(&self.frame);
        let lingering = self.last_popup.is_some_and(|t| t.elapsed() < POPUP_LINGER);
        let want = lingering.then(|| window::region_around(frame, &self.popups));
        if want != self.region {
            if let Err(e) = self.show_region(want).await {
                println!("[session] could not follow popup: {e}");
            }
        }
    }

    /// Widens the capture to `region` or back to the bare window, without touching any window: a
    /// raise would take focus from the popup and close it.
    async fn show_region(&mut self, region: Option<Rect>) -> Result<(), String> {
        let (source, frame) = (self.source.clone(), *lock(&self.frame));
        let same_size = |r: Option<Rect>| r.is_none_or(|r| !moved(r, frame));
        if same_size(region) && same_size(self.region) {
            // Only the content changes, so the running stream can carry on seamlessly.
            let retarget = self.capture.retarget();
            let done = tokio::task::spawn_blocking(move || {
                let (filter, crop) = source.filter(region)?;
                retarget(&filter, crop)
            })
            .await
            .map_err(|e| e.to_string())?;
            match done {
                Ok(()) => {
                    self.region = region;
                    return Ok(());
                }
                Err(e) => println!("[session] live retarget failed, restarting capture: {e}"),
            }
        }
        let capture =
            open_capture(self.source.clone(), &self.target, region, self.stats.clone(), self.frame_tx.clone()).await?;
        self.capture = capture;
        self.region = region;
        self.begin_video();
        Ok(())
    }

    /// Reads what has focus in the target; the answer comes as `Control::Focus`.
    fn seek_focus(&mut self) {
        if self.input.is_none() || !self.connected || self.seeking_focus {
            return;
        }
        self.seeking_focus = true;
        let (target, overlays, notices) = (self.target.clone(), self.overlays.clone(), self.notices.clone());
        #[cfg(target_os = "macos")]
        let login_requested = self.login_requested;
        tokio::spawn(async move {
            let window = target.window_id;
            let found = tokio::task::spawn_blocking(move || {
                #[cfg(target_os = "macos")]
                let now = crate::focus::read_window(target.pid, target.window_id, login_requested);
                #[cfg(not(target_os = "macos"))]
                let now = target_focus(&target);
                // An open dropdown (Chrome's autofill list, a <select>) takes Accessibility focus from
                // the field it belongs to; the field is still what the human is filling.
                (now.field.is_some() || window::popups(&target, &overlays).is_empty()).then_some(now)
            });
            let _ = notices.send(Control::Focus(window, found.await.unwrap_or_default()));
        });
    }

    /// Tells the phone which kind of field has focus and on which site:
    /// `{"t":"focus","field":"password","site":"account.mirakl.net","unreadable":false}`, only when
    /// it changes.
    fn follow_focus(&mut self, now: Option<crate::focus::Focus>) {
        let Some(mut now) = now else {
            self.focus_lost_at = None;
            return;
        };
        let shown = lock(&self.focus).clone();
        if now.field.is_none() {
            if shown.as_ref().is_some_and(|f| f.field.is_some()) {
                let since = *self.focus_lost_at.get_or_insert_with(Instant::now);
                if since.elapsed() < FOCUS_LOSS_AFTER {
                    return;
                }
            }
        } else {
            self.focus_lost_at = None;
            // The page can be briefly unreadable (a popup is up); it is still the same site.
            if now.site.is_none() {
                now.site = shown.and_then(|f| f.site);
            }
        }
        if lock(&self.focus).as_ref() == Some(&now) {
            return;
        }
        #[cfg(target_os = "macos")]
        let (login_target, one_password) = (now.login_target.as_ref(), now.one_password.as_ref());
        #[cfg(not(target_os = "macos"))]
        let (login_target, one_password) = ((), ());
        #[cfg(target_os = "linux")]
        let unreadable = now.unreadable;
        #[cfg(not(target_os = "linux"))]
        let unreadable = false;
        #[cfg(target_os = "linux")]
        let at = now.at;
        #[cfg(not(target_os = "linux"))]
        let at = ();
        let message = serde_json::json!({
            "t": "focus", "unreadable": unreadable, "field": now.field, "site": now.site, "code": now.code, "at": at, "loginTarget": login_target, "onePassword": one_password,
        });
        if self.send_input(&message.to_string()) {
            println!("[focus] {:?}{} on {}", now.field, if now.code { " for a code" } else { "" }, now.site.as_deref().unwrap_or("-"));
            *lock(&self.focus) = Some(now);
        }
    }

    /// Tells the viewer why the session ends, then closes the connection. The message goes out
    /// before the close, so the viewer sees it instead of a dropped connection.
    async fn end(&mut self, reason: EndReason) {
        if self.send_input(&reason.message()) {
            println!("[session] told the viewer: {reason:?}");
        }
        let _ = self.drain().await;
        let _ = self.rtc.close();
        let _ = self.drain().await;
    }

    /// Tells the phone that text was copied on the shed: `{"t":"clipboard","len":N}` on `input`.
    /// Only the length: the app fetches the text from `/clipboard`.
    fn announce_clipboard(&mut self, len: Option<usize>) {
        let message = match len {
            Some(len) => serde_json::json!({ "t": "clipboard", "len": len }),
            None => serde_json::json!({ "t": "clipboard", "len": 0, "tooLong": true }),
        };
        if self.send_input(&message.to_string()) {
            println!("[clipboard] text copied on the shed ({}), told the phone",
                len.map_or("too long to send".into(), |len| format!("{len} chars")));
        }
    }

    /// The phone can answer passkey prompts: from now on browsers find it as a security key.
    #[cfg(target_os = "linux")]
    fn plug_in_key(&mut self) {
        if self.security_key.is_some() {
            return;
        }
        let notices = self.notices.clone();
        let ask = move |message| {
            let _ = notices.send(Control::Passkey(message));
        };
        match crate::security_key::Plugged::new(self.target.clone(), ask) {
            Ok(key) => self.security_key = Some(key),
            Err(e) => println!("[passkeys] unavailable ({e}), see `shedbell doctor`"),
        }
    }

    /// A message to the phone on the `input` channel; false if it isn't open.
    fn send_input(&mut self, message: &str) -> bool {
        let Some(id) = self.input.filter(|_| self.connected) else { return false };
        self.rtc.channel(id).is_some_and(|mut channel| channel.write(false, message.as_bytes()).is_ok())
    }

    fn keep_awake(&mut self) {
        let Some(id) = self.tick.channel.filter(|_| self.connected && self.ticks) else { return };
        if self.last_media.elapsed() < TICK_INTERVAL {
            return;
        }
        if let Some(mut channel) = self.rtc.channel(id) {
            let _ = match self.last_frame {
                Some(time) => channel.write(true, &time.to_be_bytes()),
                None => channel.write(true, &[0]),
            };
        }
    }

    /// Encoder watchdog, once a second. capture.rs rebuilds an encoder that returns but produces
    /// nothing; an encode call that never returns can only be escaped by replacing the capture.
    /// Also refreshes the test hooks (`encode_stall=1` / `encode_hang=1` in ~/.shedbell/flags).
    async fn watch_encoder(&mut self) {
        self.stats.simulate_stall.store(crate::net::flag("encode_stall", false), Relaxed);
        self.stats.simulate_hang.store(crate::net::flag("encode_hang", false), Relaxed);
        let Some(busy) = self.capture.encoder_hung() else { return };
        let software = capture::note_hardware_failure(&self.stats);
        let id = self.target.window_id;
        let choice = TargetChoice { window: (id != 0).then_some(id), screen: id == 0 };
        match self.switch(choice, self.region).await {
            Ok(()) => println!(
                "[encode] restarted (encode call hung {:.1} s; new capture); {} encoder",
                busy.as_secs_f64(),
                if software { "software" } else { "hardware" }
            ),
            Err(e) => println!("[encode] restart after hung encode failed: {e}"),
        }
    }

    /// Swaps the capture to another window or the whole screen; the WebRTC session stays up and
    /// the phone's decoder picks up the new size from the next keyframe.
    async fn switch(&mut self, choice: TargetChoice, region: Option<Rect>) -> Result<(), String> {
        let (source, target) = pick(move || match (choice.screen, choice.window) {
            (true, _) => window::resolve_source(Choice::Screen),
            (false, Some(id)) => window::resolve_source(Choice::Window(id)),
            (false, None) => Err("choose a window or the screen".into()),
        })
        .await?;
        let source = Arc::new(source);
        let capture = open_capture(source.clone(), &target, region, self.stats.clone(), self.frame_tx.clone()).await?;
        println!(
            "[session] showing \"{}\" ({}){}",
            target.title,
            target.app,
            if region.is_some() { " with its popups" } else { "" }
        );
        self.capture = capture;
        self.source = source;
        self.region = region;
        *self.frame.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = target.frame;
        *lock(&self.focus) = None;
        self.target = target;
        #[cfg(target_os = "linux")]
        if let Some(key) = &self.security_key {
            key.show(self.target.clone());
        }
        self.begin_video();
        Ok(())
    }

    fn local(&self) -> std::net::SocketAddr {
        self.socket.local_addr().expect("bound socket")
    }

    /// Drains str0m output until it asks to be woken at a deadline.
    async fn drain(&mut self) -> Result<Instant, String> {
        while let Some((to, packet)) = self.echo.take(Instant::now()) {
            let _ = self.socket.send_to(&packet, to).await;
        }
        loop {
            match self.rtc.poll_output().map_err(|e| e.to_string())? {
                // The pacer asks for a turn after every packet. Going through tokio's timer for that,
                // which counts in whole milliseconds, spread a 20-packet frame over 13 ms.
                Output::Timeout(at) if at <= Instant::now() => {
                    self.rtc.handle_input(Input::Timeout(Instant::now())).map_err(|e| e.to_string())?;
                }
                Output::Timeout(at) => {
                    self.small_leaving = false;
                    return Ok(self.echo.next().map_or(at, |echo| echo.min(at)));
                }
                Output::Transmit(t) => {
                    if self.shortcut.as_ref().is_some_and(|shortcut| shortcut.take(&mut self.rtc, &t.contents)) {
                        continue;
                    }
                    let _ = self.socket.send_to(&t.contents, t.destination).await;
                    if self.small_leaving {
                        self.echo.add(Instant::now(), t.destination, &t.contents);
                    }
                    self.echo.add_opening(Instant::now(), t.destination, &t.contents);
                }
                Output::Event(event) => self.on_event(event)?,
            }
        }
    }

    /// The media description and the connection can arrive in either order. A replacement
    /// capture also needs its own first keyframe, even when the connection stays up.
    fn begin_video(&mut self) {
        if self.connected && self.video.is_some() {
            self.awaiting_keyframe = true;
            self.keyframe_asked = Some(Instant::now());
            self.stats.force_keyframe.store(true, Relaxed);
            #[cfg(target_os = "macos")]
            self.capture.begin_video();
        }
    }

    /// Asks for a keyframe unless one is on its way: another would only delay it. If that one gets
    /// lost, the phone asks again.
    fn ask_keyframe(&mut self) {
        if self.keyframe_asked.is_none_or(|t| t.elapsed() >= KEYFRAME_TRAVEL) {
            self.keyframe_asked = Some(Instant::now());
            self.stats.force_keyframe.store(true, Relaxed);
        }
    }

    fn on_event(&mut self, event: Event) -> Result<(), String> {
        // Only now is it certain that the channels are open on the phone's end too: it still waits for
        // a confirmation when they open here.
        if matches!(event, Event::ChannelData(_)) {
            self.echo.opened();
        }
        if let (Some(shortcut), Event::IceConnectionStateChange(state)) = (&mut self.shortcut, &event) {
            shortcut.follow(*state);
        }
        let stats = &self.stats;
        match event {
            // An express session has it from the start.
            Event::MediaAdded(added) if self.video.is_none() => {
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
                self.begin_video();
            }
            Event::Connected => {
                println!("[session] phone connected");
                self.rtc.bwe().set_desired_bitrate(Bitrate::bps(MAX_BITRATE));
                self.connected = true;
                self.begin_video();
            }
            Event::ChannelOpen(id, label) => {
                println!("[session] channel open: {label}");
                match label.as_str() {
                    "input" => {
                        self.input = Some(id);
                        *lock(&self.focus) = None;
                        // Asks the accessibility bus: blocking, so off the media loop.
                        let (target, notices) = (self.target.clone(), self.notices.clone());
                        tokio::task::spawn_blocking(move || {
                            if let Some(text) = window::session_hint(&target) {
                                let _ = notices.send(Control::Notice(text));
                            }
                        });
                    }
                    "tick" => self.tick.channel = Some(id),
                    _ => {}
                }
            }
            Event::ChannelData(data) if Some(data.id) == self.tick.channel => self.tick.heard(&mut self.rtc),
            Event::ChannelData(data) if Some(data.id) == self.input => {
                match serde_json::from_slice::<InputMessage>(&data.data) {
                    Ok(InputMessage::Bye) => return Err("the phone left".into()),
                    #[cfg(target_os = "linux")]
                    Ok(InputMessage::Passkeys) => self.plug_in_key(),
                    #[cfg(target_os = "linux")]
                    Ok(InputMessage::Passkey(answer)) => {
                        println!("[passkeys] the iPhone {}", if answer.signature.is_some() { "signed" } else { "has none" });
                        if let Some(key) = &self.security_key {
                            key.answer(answer);
                        }
                    }
                    #[cfg(not(target_os = "linux"))]
                    Ok(InputMessage::Passkeys | InputMessage::Passkey(_)) => {}
                    Ok(message) => {
                        stats.inputs.fetch_add(1, Relaxed);
                        // Never log typed or pasted content: it is often a password or code.
                        match &message {
                            InputMessage::Pointer { phase: crate::protocol::PointerPhase::Move, .. } => {}
                            InputMessage::Pointer { phase, button, .. } => println!("[input] {button:?} {phase:?}"),
                            InputMessage::Scroll { .. } => {}
                            InputMessage::Text { s } => println!("[input] typed {} chars", s.chars().count()),
                            InputMessage::Paste { s } => println!("[input] pasted {} chars", s.chars().count()),
                            InputMessage::Fill { field, .. } => println!("[input] fill {field:?}"),
                            InputMessage::Login { .. } => println!("[input] login"),
                            #[cfg(target_os = "macos")]
                            InputMessage::OnePassword { .. } => println!("[input] Universal Autofill requested"),
                            InputMessage::Key { k, .. } => println!("[input] key {k:?}"),
                            InputMessage::Bye | InputMessage::Passkeys | InputMessage::Passkey(_) => {}
                        }
                        // Coordinates are fractions of what the phone sees: a widened region or the window.
                        let mut target = self.target.clone();
                        target.frame = self.region.unwrap_or(*lock(&self.frame));
                        let _ = self.input_tx.send((message, target));
                    }
                    Err(e) => println!("[session] bad input message: {e}"),
                }
            }
            Event::ChannelData(data) => {
                println!("[session] data on unexpected channel {:?} (input={:?})", data.id, self.input);
            }
            Event::KeyframeRequest(_) => self.ask_keyframe(),
            Event::EgressBitrateEstimate(BweKind::Twcc { estimate, .. }) => {
                // Leave headroom for RTX and RTCP; the floor keeps text readable.
                let target = (estimate.as_u64() as f64 * 0.85) as u64;
                stats.target_bitrate.store(target.clamp(MIN_BITRATE, MAX_BITRATE), Relaxed);
                if let Some(restart) = self.trust.judge(estimate.as_u64(), Instant::now()) {
                    self.rtc.bwe().reset(Bitrate::bps(restart));
                }
            }
            Event::MediaEgressStats(s) => {
                stats.nacks.store(s.nacks, Relaxed);
                stats.plis.store(s.plis, Relaxed);
                stats.loss_permille.store(s.loss.map_or(0, |l| (l * 1000.0) as u64), Relaxed);
                stats.rtt_ms.store(s.rtt.map_or(0, |r| r.as_millis() as u64), Relaxed);
                self.trust.observe(s.loss.unwrap_or(0.0), s.rtt, Instant::now());
            }
            // A Wi-Fi ↔ 5G handover or a relay fallback disconnects briefly; ICE often recovers.
            Event::IceConnectionStateChange(IceConnectionState::Disconnected) => {
                println!("[session] phone unreachable, waiting up to {}s", ICE_GRACE.as_secs());
                self.disconnected_at.get_or_insert_with(Instant::now);
            }
            Event::IceConnectionStateChange(IceConnectionState::Connected | IceConnectionState::Completed) => {
                if self.disconnected_at.take().is_some() {
                    println!("[session] phone back");
                    self.stats.force_keyframe.store(true, Relaxed);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn write(&mut self, frame: &Frame) -> Result<(), String> {
        let Some((mid, pt)) = self.video else { return Ok(()) };
        if !self.connected {
            return Ok(());
        }
        if self.awaiting_keyframe {
            if !frame.keyframe {
                self.ask_keyframe();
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
        self.stats.sent_frames.fetch_add(1, Relaxed);
        self.last_media = Instant::now();
        self.last_frame = Some(rtp_time.numer() as u32);
        let affordable = self.stats.target_bitrate.load(Relaxed) as f64 / 8.0 * ECHO_COST.as_secs_f64();
        self.small_leaving = frame.data.len() as f64 <= affordable;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::EndReason;

    /// What the guard did for one input: whether it raised the window, and whether the input waited.
    fn guarded(
        guard: &mut super::FocusGuard, window: u32, looks: &[super::Standing], raised: Result<(), String>,
    ) -> (bool, bool) {
        // As if the last raise was long ago.
        guard.last_raise = None;
        let (next, did_raise, started) = (std::cell::Cell::new(0), std::cell::Cell::new(false), std::time::Instant::now());
        let look = || {
            let n = next.replace(next.get() + 1);
            looks[n.min(looks.len() - 1)]
        };
        guard.bring_back(window, look, || {
            did_raise.set(true);
            raised
        });
        (did_raise.get(), started.elapsed() >= super::FocusGuard::HOLD_AT_MOST)
    }

    #[test]
    fn a_window_in_front_gets_input_at_once_and_others_are_brought_back() {
        use super::Standing::{Behind, Front, Inactive};
        let guard = &mut super::FocusGuard::default();
        assert_eq!(guarded(guard, 1, &[Front], Ok(())), (false, false));
        assert_eq!(guarded(guard, 1, &[Behind, Front], Ok(())), (true, false));
        assert_eq!(guarded(guard, 1, &[Inactive, Front], Ok(())), (true, false), "the keyboard belongs to another app");
        assert_eq!(guarded(guard, 1, &[Behind], Ok(())), (true, true), "input is held, but not for ever");
    }

    #[test]
    fn an_app_that_never_becomes_active_is_waited_for_once() {
        use super::Standing::{Behind, Front, Inactive};
        let guard = &mut super::FocusGuard::default();
        assert_eq!(guarded(guard, 1, &[Inactive], Ok(())), (true, true));
        assert_eq!(guarded(guard, 1, &[Inactive], Ok(())), (false, false));
        // Until something changes: another window, being covered, or the app was active after all.
        assert_eq!(guarded(guard, 2, &[Inactive], Ok(())), (true, true));
        assert_eq!(guarded(guard, 2, &[Behind, Front], Ok(())), (true, false));
        assert_eq!(guarded(guard, 2, &[Inactive], Err("no such window".into())), (true, false));
        assert_eq!(guarded(guard, 2, &[Inactive], Ok(())), (false, false));
        assert_eq!(guarded(guard, 2, &[Front], Ok(())), (false, false));
        assert_eq!(guarded(guard, 2, &[Inactive, Front], Ok(())), (true, false));
    }

    #[test]
    fn a_low_estimate_counts_only_on_a_full_link() {
        use super::Trust;
        use std::time::{Duration, Instant};
        let (mut trust, start) = (Trust::default(), Instant::now());
        let ms = Duration::from_millis;
        trust.observe(0.0, Some(ms(12)), start);
        assert_eq!(trust.judge(40_000_000, start), None);
        assert_eq!(trust.judge(1_000_000, start), Some(30_000_000), "jitter on a still page");
        // Round trips grow: the link is full, and stays trusted with less afterwards.
        let full = start + ms(5000);
        trust.observe(0.0, Some(ms(140)), full);
        assert_eq!(trust.judge(6_000_000, full), None);
        let later = full + ms(4000);
        trust.observe(0.0, Some(ms(15)), later);
        assert_eq!(trust.judge(5_000_000, later), Some(9_000_000));
        let much_later = later + ms(60_000);
        assert!(trust.judge(5_000_000, much_later).is_some_and(|b| b > 9_000_000 && b < 30_000_000));
    }

    /// A still page between the real receive core and a shed 40 ms of round trip away.
    #[test]
    fn ticks_stay_few_with_a_long_round_trip() {
        use super::{TICK_INTERVAL, Tick};
        use shedbell_rx::{sb_client_free, sb_client_new, sb_client_start, sb_string_free};
        use std::collections::VecDeque;
        use std::ffi::{CStr, CString, c_char, c_void};
        use std::time::{Duration, Instant};
        use str0m::net::{Protocol, Receive};
        use str0m::{Candidate, Event, Input, Output, RtcConfig};

        extern "C" fn on_frame(_: *mut c_void, _: *const u8, _: usize, _: bool, _: f64, _: f64) {}
        extern "C" fn on_state(_: *mut c_void, _: i32, _: *const c_char) {}
        const ONE_WAY: Duration = Duration::from_millis(20);
        const WATCHED: Duration = Duration::from_secs(2);

        let (host, mut offer) = (CString::new("127.0.0.1").unwrap(), std::ptr::null_mut());
        let phone = unsafe { sb_client_new(host.as_ptr(), std::ptr::null_mut(), on_frame, on_state, &mut offer) };
        let offer_json = unsafe { CStr::from_ptr(offer) }.to_string_lossy().into_owned();
        unsafe { sb_string_free(offer) };
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let local = socket.local_addr().unwrap();
        socket.set_read_timeout(Some(Duration::from_millis(1))).unwrap();
        let mut rtc = RtcConfig::new().clear_codecs().enable_h264(true).build(Instant::now());
        rtc.add_local_candidate(Candidate::host(local, "udp").unwrap());
        let answer = rtc.sdp_api().accept_offer(serde_json::from_str(&offer_json).unwrap()).unwrap();
        let answer = CString::new(serde_json::to_string(&answer).unwrap()).unwrap();
        assert!(unsafe { sb_client_start(phone, answer.as_ptr()) });

        let (mut tick, start, mut ticked) = (Tick::default(), Instant::now(), Instant::now());
        let (mut to_phone, mut to_shed) = (VecDeque::new(), VecDeque::new());
        // When the packets of the data channels (DTLS) went out, each way.
        let (mut sent, mut answered, mut heard) = (Vec::new(), Vec::new(), None);
        let mut buf = [0; 2000];
        while start.elapsed() < Duration::from_secs(2) + WATCHED {
            let now = Instant::now();
            if let Some(id) = tick.channel.filter(|_| ticked.elapsed() >= TICK_INTERVAL) {
                ticked = now;
                rtc.channel(id).unwrap().write(true, &[0]).unwrap();
            }
            while let Some((_, to, packet)) = to_phone.pop_front_if(|(at, ..): &mut (Instant, _, Vec<u8>)| *at <= now) {
                socket.send_to(&packet, to).unwrap();
            }
            while let Some((_, source, packet)) = to_shed.pop_front_if(|(at, ..): &mut (Instant, _, Vec<u8>)| *at <= now) {
                let receive = Receive { proto: Protocol::Udp, source, destination: local, contents: packet[..].try_into().unwrap() };
                let _ = rtc.handle_input(Input::Receive(now, receive));
            }
            let _ = rtc.handle_input(Input::Timeout(now));
            loop {
                match rtc.poll_output().unwrap() {
                    Output::Timeout(_) => break,
                    Output::Transmit(packet) => {
                        if (20..64).contains(&packet.contents[0]) {
                            sent.push(now);
                        }
                        to_phone.push_back((now + ONE_WAY, packet.destination, packet.contents.to_vec()));
                    }
                    Output::Event(Event::ChannelOpen(id, label)) if label == "tick" => tick.channel = Some(id),
                    Output::Event(Event::ChannelData(data)) if Some(data.id) == tick.channel => {
                        tick.heard(&mut rtc);
                        heard = Some(now);
                    }
                    Output::Event(_) => {}
                }
            }
            if let Ok((len, source)) = socket.recv_from(&mut buf) {
                if (20..64).contains(&buf[0]) {
                    answered.push(Instant::now());
                }
                to_shed.push_back((Instant::now() + ONE_WAY, source, buf[..len].to_vec()));
            }
        }
        unsafe { sb_client_free(phone) };
        assert!(heard.is_some_and(|at| at.elapsed() < Duration::from_secs(1)), "the phone uses the same channel");
        let a_second = |times: &[Instant]| times.iter().filter(|at| at.elapsed() < WATCHED).count() as f32 / WATCHED.as_secs_f32();
        let (sent, answered) = (a_second(&sent), a_second(&answered));
        println!("packets a second: {sent} to the phone, {answered} back");
        assert!(sent > 10.0, "ticks keep coming");
        assert!(sent < 60.0 && answered < 60.0, "{sent} packets a second to the phone, {answered} back");
    }

    #[test]
    fn end_messages_name_the_reason() {
        let parse = |r: EndReason| serde_json::from_str::<serde_json::Value>(&r.message()).unwrap();
        assert_eq!(parse(EndReason::Replaced), serde_json::json!({ "t": "ended", "reason": "replaced" }));
        assert_eq!(parse(EndReason::Closed), serde_json::json!({ "t": "ended", "reason": "closed" }));
    }
}
