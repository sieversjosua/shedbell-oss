//! Hyprland window selection and layout coordinates, shared by capture and input.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::Deserialize;

/// How long a browser takes to put a newly selected tab's title on its window.
const TAB_SETTLE: Duration = Duration::from_millis(300);
/// Window classes that are terminals (`org.omarchy.*` are terminal apps on Omarchy).
const TERMINALS: [&str; 7] = ["foot", "kitty", "alacritty", "ghostty", "wezterm", "terminal", "org.omarchy."];

// Note for the dispatches below: `hl.dsp.window.float` takes enable/disable; anything else toggles.

/// The window's shape during a session when the phone doesn't say: what suits both a phone and a
/// foldable, and narrow enough for sites to use their mobile layout.
const DEFAULT_VIEWPORT: (f64, f64) = (640.0, 860.0);
/// Room left around a shaped window, as a share of the monitor.
const SHAPE_FIT: f64 = 0.94;
/// How long a browser gets to take on the new size before capture starts.
const SHAPE_SETTLE: Duration = Duration::from_millis(400);
/// Words in the window classes of browsers, which hide their tabs and toolbar when told they are
/// fullscreen: `google-chrome`, `chromium`, `org.mozilla.firefox`, `brave-browser`, `microsoft-edge`, `zen`.
const BROWSERS: [&str; 8] = ["chrome", "chromium", "firefox", "brave", "vivaldi", "edge", "librewolf", "zen"];
/// Hyprland's fullscreen mode that hides everything but the app's content.
const FULLSCREEN: u8 = 2;

pub const SCREEN: &str = "Screen";

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Debug)]
pub struct Target {
    pub window_id: u32,
    pub pid: i32,
    pub app: String,
    pub title: String,
    pub frame: Rect,
}

#[derive(Clone, Deserialize)]
struct Client {
    address: String,
    /// Never given to a second window, unlike the address.
    #[serde(rename = "stableId", default)]
    stable_id: String,
    pid: i32,
    class: String,
    title: String,
    at: [f64; 2],
    size: [f64; 2],
    mapped: bool,
    hidden: bool,
    monitor: i32,
    #[serde(default)]
    floating: bool,
    #[serde(default)]
    fullscreen: u8,
    /// Fullscreen as the app is told: it can differ from how Hyprland shows the window.
    #[serde(rename = "fullscreenClient", default)]
    fullscreen_client: u8,
    #[serde(default)]
    workspace: Workspace,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Workspace {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    name: String,
}

#[derive(Clone, Deserialize)]
pub struct Monitor {
    id: i32,
    pub name: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale: f64,
    transform: u32,
    focused: bool,
    #[serde(rename = "dpmsStatus", default = "awake")]
    dpms_status: bool,
}

fn awake() -> bool {
    true
}

impl Monitor {
    fn frame(&self) -> Rect {
        let (width, height) = if self.transform % 2 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        };
        Rect {
            x: self.x,
            y: self.y,
            width: width / self.scale,
            height: height / self.scale,
        }
    }
}

pub enum Source {
    Window(u32),
    Display(Monitor),
}

pub struct Filter {
    pub output: String,
    /// The monitor's place in the layout and its pixels per point.
    pub origin: (f64, f64),
    pub scale: f64,
    pub frame: Rect,
}

impl Source {
    pub fn filter(&self, _region: Option<Rect>) -> Result<(Filter, Option<Rect>), String> {
        let (monitor, frame) = match self {
            Source::Display(m) => (m.clone(), m.frame()),
            Source::Window(id) => {
                let c = clients()?
                    .into_iter()
                    .find(|c| window_id(&c.address) == Some(*id))
                    .ok_or("window is gone")?;
                let m = monitors()?
                    .into_iter()
                    .find(|m| m.id == c.monitor)
                    .ok_or("window has no active monitor")?;
                let frame = clipped_frame(&c, &m)?;
                (m, frame)
            }
        };
        // A cropped display includes transient menus and dialogs inside this rectangle.
        Ok((
            Filter {
                output: monitor.name,
                origin: (monitor.x, monitor.y),
                scale: monitor.scale,
                frame,
            },
            None,
        ))
    }
}

pub enum Choice<'a> {
    Hints {
        app: Option<&'a str>,
        title: Option<&'a str>,
        recent: &'a [u32],
    },
    Window(u32),
    Screen,
}

fn socket_path() -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    let instance = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    Some(PathBuf::from(runtime).join("hypr").join(instance).join(".socket.sock"))
}

/// A hyprctl command, over Hyprland's socket: this runs per pointer event, and starting hyprctl
/// costs 2.5 ms against 0.15 ms here. `["-j", "clients"]` asks for JSON.
pub fn command(args: &[&str]) -> Result<String, String> {
    let (flags, words) = match args {
        ["-j", rest @ ..] => ("j", rest),
        rest => ("", rest),
    };
    let path = socket_path().ok_or("not in a Hyprland session")?;
    let mut socket = UnixStream::connect(path).map_err(|e| format!("Hyprland socket: {e}"))?;
    socket.set_read_timeout(Some(Duration::from_secs(2))).map_err(|e| e.to_string())?;
    socket.write_all(format!("{flags}/{}", words.join(" ")).as_bytes()).map_err(|e| e.to_string())?;
    let mut reply = String::new();
    socket.read_to_string(&mut reply).map_err(|e| e.to_string())?;
    if reply.trim_start().starts_with("error:") {
        return Err(format!("Hyprland: {reply}"));
    }
    Ok(reply)
}

/// Turns sleeping displays back on; true if any slept. With DPMS off Hyprland renders nothing, so
/// wf-recorder never gets a first frame and the phone waits on "Connecting".
pub fn wake_displays() -> Result<bool, String> {
    if monitors()?.iter().all(|m| m.dpms_status) {
        return Ok(false);
    }
    command(&["dispatch", r#"hl.dsp.dpms({ action = "on" })"#])?;
    Ok(true)
}

fn monitors() -> Result<Vec<Monitor>, String> {
    serde_json::from_str(&command(&["-j", "monitors"])?).map_err(|e| e.to_string())
}

fn clients() -> Result<Vec<Client>, String> {
    let mut clients: Vec<Client> =
        serde_json::from_str(&command(&["-j", "clients"])?).map_err(|e| e.to_string())?;
    clients.retain(|c| c.mapped && !c.hidden && c.size[0] > 0.0 && c.size[1] > 0.0);
    // The phone protocol uses u32 window IDs, Hyprland uses pointer strings. Reject collisions
    // rather than risk switching to a different window when their low 32 bits match.
    let mut ids = HashSet::new();
    for c in &clients {
        let id = window_id(&c.address).ok_or("invalid Hyprland window address")?;
        if id == 0 || !ids.insert(id) {
            return Err(
                "Hyprland window addresses cannot be represented uniquely in this session".into(),
            );
        }
    }
    Ok(clients)
}

fn window_id(address: &str) -> Option<u32> {
    u64::from_str_radix(address.strip_prefix("0x")?, 16)
        .ok()
        .map(|id| (id & u64::from(u32::MAX)) as u32)
}

fn clipped_frame(c: &Client, m: &Monitor) -> Result<Rect, String> {
    let screen = m.frame();
    let x = c.at[0].max(screen.x);
    let y = c.at[1].max(screen.y);
    let right = (c.at[0] + c.size[0]).min(screen.x + screen.width);
    let bottom = (c.at[1] + c.size[1]).min(screen.y + screen.height);
    if right <= x || bottom <= y {
        return Err("window is outside its monitor".into());
    }
    Ok(Rect {
        x,
        y,
        width: right - x,
        height: bottom - y,
    })
}

fn target(c: &Client, monitors: &[Monitor]) -> Result<Target, String> {
    let monitor = monitors
        .iter()
        .find(|m| m.id == c.monitor)
        .ok_or("window has no active monitor")?;
    Ok(Target {
        window_id: window_id(&c.address).ok_or("invalid window address")?,
        pid: c.pid,
        app: c.class.clone(),
        title: c.title.clone(),
        frame: clipped_frame(c, monitor)?,
    })
}

pub fn resolve_source(choice: Choice<'_>) -> Result<(Source, Target), String> {
    if matches!(choice, Choice::Screen)
        || matches!(&choice, Choice::Hints { app: Some(app), .. } if app.eq_ignore_ascii_case(SCREEN))
    {
        let monitors = monitors()?;
        let m = monitors
            .iter()
            .find(|m| m.focused)
            .or_else(|| monitors.first())
            .ok_or("no active monitor")?
            .clone();
        let t = Target {
            window_id: 0,
            pid: 0,
            app: SCREEN.into(),
            title: m.name.clone(),
            frame: m.frame(),
        };
        return Ok((Source::Display(m), t));
    }
    let mut windows = clients()?;
    let address = match choice {
        Choice::Window(id) => windows
            .iter()
            .find(|c| window_id(&c.address) == Some(id))
            .ok_or("window is gone")?
            .address
            .clone(),
        Choice::Hints { app, title, recent } => {
            if let Some(title) = title {
                if select_matching_tab(&windows, app, title) {
                    std::thread::sleep(TAB_SETTLE);
                    windows = clients()?;
                }
            }
            let active = active_client();
            choose(&windows, active.as_ref().map(|c| c.address.as_str()), app, title, recent)
                .ok_or("no windows are open; choose Screen")?
                .address
                .clone()
        }
        Choice::Screen => unreachable!("handled above"),
    };
    let monitors = monitors()?;
    let by_address = |windows: Vec<Client>| windows.into_iter().find(|c| c.address == address).ok_or("window is gone");
    let mut selected = by_address(windows)?;
    if adopt_orphan(&selected, &monitors)? {
        selected = by_address(clients()?)?;
    }
    if crate::net::flag("phone_shape", true) {
        if let Err(e) = shape(&selected, &monitors) {
            println!("[window] could not shape the window: {e}");
        }
    }
    let target = target(&by_address(clients()?)?, &monitors)?;
    Ok((Source::Window(target.window_id), target))
}

/// When a display is unplugged, Hyprland keeps its workspaces but shows them on no monitor: their
/// windows report monitor -1 and can't be captured. Moves the window's workspace onto the focused
/// monitor (the session then focuses the window, which shows it). True if it moved.
fn adopt_orphan(c: &Client, monitors: &[Monitor]) -> Result<bool, String> {
    if monitors.iter().any(|m| m.id == c.monitor) {
        return Ok(false);
    }
    let monitor = monitors
        .iter()
        .find(|m| m.focused)
        .or_else(|| monitors.first())
        .ok_or("no active monitor")?;
    let workspace = if c.workspace.name.is_empty() { c.workspace.id.to_string() } else { c.workspace.name.clone() };
    dispatch(&format!(
        "hl.dsp.workspace.move({{workspace={},monitor={}}})",
        lua_string(&workspace),
        lua_string(&monitor.name)
    ))?;
    let started = Instant::now();
    while started.elapsed() < SHAPE_SETTLE {
        let now = clients()?.into_iter().find(|n| n.address == c.address).ok_or("window is gone")?;
        if now.monitor == monitor.id {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    println!("[window] moved workspace {workspace} onto {}: its display is gone", monitor.name);
    Ok(true)
}

/// A Lua string literal, for dispatch arguments.
fn lua_string(text: &str) -> String {
    let mut quoted = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' | '\\' => {
                quoted.push('\\');
                quoted.push(ch);
            }
            '\n' => quoted.push_str("\\n"),
            _ => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

struct Shaped {
    address: String,
    stable_id: String,
    floating: bool,
    fullscreen: u8,
    fullscreen_client: u8,
    /// Whether the app was told it is fullscreen, to hide a browser's bars.
    bars_hidden: bool,
    at: [f64; 2],
    size: [f64; 2],
}

/// The window currently in a phone's shape, and what it looked like before.
static SHAPED: Mutex<Option<Shaped>> = Mutex::new(None);
/// Live sessions (and sessions starting): a window goes back when the last one ends.
static SESSIONS: AtomicUsize = AtomicUsize::new(0);
static VIEWPORT: Mutex<Option<(f64, f64)>> = Mutex::new(None);

fn locked<T>(mutex: &'static Mutex<T>) -> MutexGuard<'static, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The viewer's free area for video in points (a phone's screen, a Mac's window), for the next session.
pub fn prefer_viewport(width: f64, height: f64) {
    *locked(&VIEWPORT) = (width >= 200.0 && height >= 200.0).then_some((width, height));
}

/// Held for a session's life, from before its window is chosen.
pub struct SessionLease;

impl SessionLease {
    pub fn new() -> Self {
        SESSIONS.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for SessionLease {
    fn drop(&mut self) {
        if SESSIONS.fetch_sub(1, Ordering::SeqCst) == 1 {
            restore_shape();
        }
    }
}

/// Fits the viewport's aspect into `area`, never upscaling it.
fn phone_size(viewport: (f64, f64), area: Rect) -> (f64, f64) {
    let fit = (area.width * SHAPE_FIT / viewport.0).min(area.height * SHAPE_FIT / viewport.1).min(1.0);
    ((viewport.0 * fit).round(), (viewport.1 * fit).round())
}

/// Tiled windows arrive as wide strips the phone shows tiny. During a session the window floats in
/// the viewer's shape (a phone, or a window on a Mac), so its page lays out for it and fills it: no
/// pinch and pan. A window already shaped is only resized when the viewer's shape changed.
///
/// A browser is also told it is fullscreen while Hyprland keeps it in that shape: it then hides its
/// tabs and toolbar, which otherwise take a sixth of a phone-sized window, and the page gets that room.
fn shape(c: &Client, monitors: &[Monitor]) -> Result<(), String> {
    let area = monitors.iter().find(|m| m.id == c.monitor).ok_or("window has no active monitor")?.frame();
    let viewport = locked(&VIEWPORT).unwrap_or(DEFAULT_VIEWPORT);
    let (width, height) = phone_size(viewport, area);
    let window = format!("window=\"address:{}\"", c.address);
    // A window opened after the shaped one closed often gets its address.
    locked(&SHAPED).take_if(|s| s.address == c.address && s.stable_id != c.stable_id);
    let shaped = locked(&SHAPED).as_ref().is_some_and(|s| s.address == c.address);
    if shaped {
        if (c.size[0] - width).abs() < 1.0 && (c.size[1] - height).abs() < 1.0 {
            return Ok(());
        }
    } else {
        restore_shape();
        // Recorded before the first change, so a dispatch failing halfway still gets put back.
        *locked(&SHAPED) = Some(Shaped {
            address: c.address.clone(),
            stable_id: c.stable_id.clone(),
            floating: c.floating,
            fullscreen: c.fullscreen,
            fullscreen_client: c.fullscreen_client,
            bars_hidden: false,
            at: c.at,
            size: c.size,
        });
        if c.fullscreen != 0 {
            dispatch(&format!("hl.dsp.window.fullscreen({{action=\"unset\",{window}}})"))?;
        }
        if !c.floating {
            dispatch(&format!("hl.dsp.window.float({{action=\"enable\",{window}}})"))?;
        }
        if is_browser(&c.class) && crate::net::flag("hide_browser_bars", true) {
            match fullscreen_client(&window, FULLSCREEN) {
                Ok(()) => {
                    if let Some(s) = locked(&SHAPED).as_mut() {
                        s.bars_hidden = true;
                    }
                }
                Err(e) => println!("[window] could not hide the browser's bars: {e}"),
            }
        }
    }
    dispatch(&format!("hl.dsp.window.resize({{x={width},y={height},{window}}})"))?;
    let x = (area.x + (area.width - width) / 2.0).round();
    let y = (area.y + (area.height - height) / 2.0).round();
    dispatch(&format!("hl.dsp.window.move({{x={x},y={y},{window}}})"))?;
    let started = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(25));
        let now = clients()?.into_iter().find(|n| n.address == c.address).ok_or("window is gone")?;
        if (now.size[0] - width).abs() < 1.0 && (now.size[1] - height).abs() < 1.0 {
            println!("[window] shaped to {width}x{height} for the viewer");
            return Ok(());
        }
        if started.elapsed() >= SHAPE_SETTLE {
            println!("[window] asked for {width}x{height}, it is {}x{}", now.size[0], now.size[1]);
            return Ok(());
        }
    }
}

/// Puts the shaped window back as it was, if one is shaped.
pub fn restore_shape() {
    let Some(shaped) = locked(&SHAPED).take() else { return };
    let same = |c: &Client| c.address == shaped.address && c.stable_id == shaped.stable_id;
    if clients().is_ok_and(|all| !all.iter().any(same)) {
        return; // Closed since.
    }
    let window = format!("window=\"address:{}\"", shaped.address);
    // On its own: the window's shape still goes back if Hyprland refuses this.
    if shaped.bars_hidden {
        if let Err(e) = fullscreen_client(&window, shaped.fullscreen_client) {
            println!("[window] could not show the browser's bars again: {e}");
        }
    }
    let result = (|| {
        if shaped.floating {
            let [width, height] = shaped.size;
            let [x, y] = shaped.at;
            dispatch(&format!("hl.dsp.window.resize({{x={width},y={height},{window}}})"))?;
            dispatch(&format!("hl.dsp.window.move({{x={x},y={y},{window}}})"))?;
        } else {
            dispatch(&format!("hl.dsp.window.float({{action=\"disable\",{window}}})"))?;
        }
        if shaped.fullscreen != 0 {
            dispatch(&format!("hl.dsp.window.fullscreen({{action=\"set\",{window}}})"))?;
        }
        Ok::<(), String>(())
    })();
    if let Err(e) = result {
        println!("[window] could not restore the window: {e}");
    }
}

/// Tells the app whether it is fullscreen, without changing how Hyprland shows the window.
fn fullscreen_client(window: &str, mode: u8) -> Result<(), String> {
    dispatch(&format!("hl.dsp.window.fullscreen_state({{internal=0,client={mode},{window}}})"))
}

fn is_browser(class: &str) -> bool {
    class.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|word| BROWSERS.contains(&word))
}

fn dispatch(call: &str) -> Result<(), String> {
    let reply = command(&["dispatch", call])?;
    if reply.trim() == "ok" { Ok(()) } else { Err(reply) }
}

/// Something the human should know when a session starts on `target`.
pub fn session_hint(target: &Target) -> Option<String> {
    (target.app.to_lowercase().contains("chrom") && !crate::atspi::readable(target.pid)).then(|| {
        "Saved logins can't be filled in this browser. Quit it and open it from its launcher on the shed once.".to_string()
    })
}

fn active_client() -> Option<Client> {
    serde_json::from_str(&command(&["-j", "activewindow"]).ok()?).ok()
}

/// Letters and digits only: agents say "Google Chrome", Hyprland says `google-chrome`.
fn normalized(name: &str) -> String {
    name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

fn app_matches(c: &Client, app: Option<&str>) -> bool {
    app.is_none_or(|a| normalized(&c.class).contains(&normalized(a)))
}

fn title_matches(c: &Client, title: Option<&str>) -> bool {
    title.is_none_or(|t| c.title.to_lowercase().contains(&t.to_lowercase()))
}

/// The page may be in a background tab, whose title no window shows: brings it forward.
fn select_matching_tab(windows: &[Client], app: Option<&str>, title: &str) -> bool {
    if windows.iter().any(|c| app_matches(c, app) && title_matches(c, Some(title))) {
        return false;
    }
    let pids: HashSet<i32> = windows.iter().filter(|c| app_matches(c, app)).map(|c| c.pid).collect();
    pids.into_iter().any(|pid| crate::atspi::select_tab(pid, title))
}

/// App + title, else the app's newest or frontmost window: a title hint is often stale. Else a window
/// that just appeared or changed (agents often guess the wrong app), else the frontmost window.
fn choose<'a>(
    windows: &'a [Client],
    active: Option<&str>,
    app: Option<&str>,
    title: Option<&str>,
    recent: &[u32],
) -> Option<&'a Client> {
    let rank = |c: &&Client| {
        (recent.iter().position(|id| Some(*id) == window_id(&c.address)).unwrap_or(usize::MAX),
         active != Some(c.address.as_str()))
    };
    windows.iter().filter(|c| app_matches(c, app) && title_matches(c, title)).min_by_key(rank)
        .or_else(|| windows.iter().filter(|c| app_matches(c, app)).min_by_key(rank))
        .or_else(|| windows.iter().min_by_key(rank))
}

#[derive(serde::Serialize)]
pub struct WindowInfo {
    pub id: u32,
    pub app: String,
    pub title: String,
}

pub fn list_real() -> Result<Vec<WindowInfo>, String> {
    clients()?
        .into_iter()
        .map(|c| {
            Ok(WindowInfo {
                id: window_id(&c.address).ok_or("invalid window address")?,
                app: c.class,
                title: c.title,
            })
        })
        .collect()
}

pub fn list() -> Result<Vec<serde_json::Value>, String> {
    let monitors = monitors()?;
    clients()?.iter().map(|c| {
        let t = target(c, &monitors)?;
        Ok(serde_json::json!({"id":t.window_id,"pid":t.pid,"app":t.app,"title":t.title,"layer":0,
            "frame":[t.frame.x,t.frame.y,t.frame.width,t.frame.height]}))
    }).collect()
}

pub fn current_frame(id: u32) -> Option<Rect> {
    let c = clients()
        .ok()?
        .into_iter()
        .find(|c| window_id(&c.address) == Some(id))?;
    target(&c, &monitors().ok()?).ok().map(|t| t.frame)
}

pub fn backing_scale() -> f64 {
    monitors()
        .ok()
        .and_then(|m| m.into_iter().find(|m| m.focused))
        .map_or(1.0, |m| m.scale)
}

pub fn raise(target: &Target) -> Result<(), String> {
    let c = clients()?
        .into_iter()
        .find(|c| window_id(&c.address) == Some(target.window_id))
        .ok_or("window is gone")?;
    command(&[
        "dispatch",
        &format!("hl.dsp.focus({{window=\"address:{}\"}})", c.address),
    ])
    .map(|_| ())
}

pub fn is_front(id: u32) -> bool {
    active_client().is_some_and(|c| window_id(&c.address) == Some(id))
}

/// The process and title of the window in front.
pub fn front() -> Option<(i32, String)> {
    active_client().map(|c| (c.pid, c.title))
}

/// The current title of window `id`: pages change it as they go.
pub fn title_of(id: u32) -> Option<String> {
    clients().ok()?.into_iter().find(|c| window_id(&c.address) == Some(id)).map(|c| c.title)
}

pub fn front_is_terminal() -> bool {
    active_client().is_some_and(|c| is_terminal(&c.class))
}

fn is_terminal(class: &str) -> bool {
    let class = class.to_lowercase();
    TERMINALS.iter().any(|t| class.contains(t))
}

/// Process ids of the open browser windows, by class.
pub fn browsers() -> Vec<(String, i32)> {
    let mut seen = HashSet::new();
    clients().unwrap_or_default().into_iter()
        .filter(|c| c.class.to_lowercase().contains("chrom") && seen.insert(c.pid))
        .map(|c| (c.class, c.pid))
        .collect()
}

pub struct Popup {
    pub owner: String,
    pub frame: Rect,
}

pub fn resident_overlays() -> HashSet<u32> {
    HashSet::new()
}

pub fn popups(_target: &Target, _overlays: &HashSet<u32>) -> Vec<Popup> {
    // Capture already includes the desktop region, so popups do not need a separate source.
    Vec::new()
}

pub fn region_around(frame: Rect, _popups: &[Popup]) -> Rect {
    frame
}

pub struct WindowWatcher {
    seen: Mutex<HashMap<u32, (String, u64)>>,
}

impl WindowWatcher {
    /// A watcher that never polls, for tests that don't look at windows.
    #[cfg(test)]
    pub fn idle() -> Arc<Self> {
        Arc::new(Self { seen: Mutex::new(HashMap::new()) })
    }

    pub fn spawn() -> Arc<Self> {
        let watcher = Arc::new(Self {
            seen: Mutex::new(HashMap::new()),
        });
        let polling = watcher.clone();
        std::thread::spawn(move || {
            let mut first = true;
            loop {
                if let Ok(windows) = list_real() {
                    let now = crate::protocol::now_ms();
                    let mut seen = polling
                        .seen
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    seen.retain(|id, _| windows.iter().any(|w| w.id == *id));
                    for w in windows {
                        match seen.get_mut(&w.id) {
                            Some((title, changed)) if *title != w.title => {
                                *title = w.title;
                                *changed = now;
                            }
                            Some(_) => {}
                            None => {
                                seen.insert(w.id, (w.title, if first { 0 } else { now }));
                            }
                        }
                    }
                    first = false;
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        });
        watcher
    }

    pub fn changed_since(&self, since_ms: u64) -> Vec<u32> {
        let seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut recent: Vec<_> = seen
            .iter()
            .filter(|(_, (_, at))| *at > 0 && *at >= since_ms)
            .map(|(id, (_, at))| (*id, *at))
            .collect();
        recent.sort_by(|a, b| b.1.cmp(&a.1));
        recent.into_iter().map(|(id, _)| id).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(address: &str, class: &str, title: &str) -> Client {
        Client {
            address: address.into(),
            stable_id: String::new(),
            pid: 42,
            class: class.into(),
            title: title.into(),
            at: [0.0, 0.0],
            size: [800.0, 600.0],
            mapped: true,
            hidden: false,
            monitor: 1,
            floating: false,
            fullscreen: 0,
            fullscreen_client: 0,
            workspace: Workspace::default(),
        }
    }

    #[test]
    fn phone_shape_fits_the_monitor_without_upscaling() {
        let wide = Rect { x: 0.0, y: 0.0, width: 2560.0, height: 1440.0 };
        assert_eq!(phone_size((430.0, 860.0), wide), (430.0, 860.0));
        let small = Rect { x: 0.0, y: 0.0, width: 1280.0, height: 720.0 };
        assert_eq!(phone_size((430.0, 860.0), small), (338.0, 677.0));
    }

    #[test]
    fn window_choice_falls_back_like_the_mac() {
        let windows = [
            client("0x1", "foot", "shell"),
            client("0x2", "google-chrome", "Cloud Console - Google Chrome"),
            client("0x3", "google-chrome", "Sign in - Cloudflare - Google Chrome"),
        ];
        let pick = |active, app, title, recent: &[u32]| {
            choose(&windows, active, app, title, recent).map(|c| c.address.as_str())
        };
        // Agents use the name people see, not the class.
        assert_eq!(pick(None, Some("Google Chrome"), Some("cloudflare"), &[]), Some("0x3"));
        // A stale title still lands on the app, on its frontmost window.
        assert_eq!(pick(Some("0x2"), Some("google-chrome"), Some("gone"), &[]), Some("0x2"));
        // An app that isn't running: the window that just changed.
        assert_eq!(pick(Some("0x1"), Some("Safari"), None, &[3]), Some("0x3"));
        assert_eq!(pick(Some("0x1"), Some("Safari"), None, &[]), Some("0x1"));
        assert_eq!(choose(&[], None, None, None, &[]).map(|c| c.pid), None);
    }

    #[test]
    fn dispatch_strings_are_quoted_for_lua() {
        assert_eq!(lua_string("3"), r#""3""#);
        assert_eq!(lua_string(r#"a"b\c"#), r#""a\"b\\c""#);
    }

    #[test]
    fn orphaned_windows_parse_with_their_workspace() {
        let json = r#"{"address":"0x5631c73d46b0","pid":1,"class":"google-chrome","title":"Amazon Sign In",
            "at":[12,38],"size":[2536,1390],"mapped":true,"hidden":false,"monitor":-1,
            "workspace":{"id":3,"name":"3"}}"#;
        let c: Client = serde_json::from_str(json).unwrap();
        assert_eq!((c.monitor, c.workspace.id, c.workspace.name.as_str()), (-1, 3, "3"));
    }

    #[test]
    fn browsers_are_recognised_by_class() {
        assert!(is_browser("google-chrome"));
        assert!(is_browser("chromium"));
        assert!(is_browser("org.mozilla.firefox"));
        assert!(is_browser("brave-browser"));
        assert!(is_browser("microsoft-edge"));
        assert!(is_browser("zen"));
        assert!(!is_browser("zenity"));
        assert!(!is_browser("com.t3tools.T3Code"));
        assert!(!is_browser("foot"));
    }

    #[test]
    fn terminals_are_recognised_by_class() {
        assert!(is_terminal("foot"));
        assert!(is_terminal("com.mitchellh.ghostty"));
        assert!(is_terminal("org.omarchy.agent"));
        assert!(!is_terminal("google-chrome"));
        assert!(!is_terminal("com.t3tools.T3Code"));
    }

    #[test]
    fn fractional_scale_and_window_crop_use_layout_coordinates() {
        let monitor = Monitor {
            id: 1,
            name: "DP-5".into(),
            x: 0.0,
            y: 0.0,
            width: 3840.0,
            height: 2160.0,
            scale: 1.5,
            transform: 0,
            focused: true,
            dpms_status: true,
        };
        assert_eq!(monitor.frame().width, 2560.0);
        let client = Client {
            address: "0x55c2e4a224c0".into(),
            stable_id: String::new(),
            pid: 42,
            class: "test".into(),
            title: "test".into(),
            at: [2500.0, 30.0],
            size: [200.0, 100.0],
            mapped: true,
            hidden: false,
            monitor: 1,
            floating: false,
            fullscreen: 0,
            fullscreen_client: 0,
            workspace: Workspace::default(),
        };
        assert_eq!(
            clipped_frame(&client, &monitor).unwrap(),
            Rect {
                x: 2500.0,
                y: 30.0,
                width: 60.0,
                height: 100.0
            }
        );
        assert_eq!(window_id(&client.address), Some(0xe4a224c0));
    }
}
