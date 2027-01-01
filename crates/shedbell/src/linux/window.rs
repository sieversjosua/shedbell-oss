//! Hyprland window selection and layout coordinates, shared by capture and input.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::Deserialize;

/// How long a browser may take to put a newly selected tab's title on its window.
const TAB_SETTLE: Duration = Duration::from_millis(300);
/// Window classes that are terminals (`org.omarchy.*` are terminal apps on Omarchy).
const TERMINALS: [&str; 7] = ["foot", "kitty", "alacritty", "ghostty", "wezterm", "terminal", "org.omarchy."];

// Note for the dispatches below: `hl.dsp.window.float` takes enable/disable; anything else toggles.

/// The window's shape during a session when the phone doesn't say: what suits both a phone and a
/// foldable, and narrow enough for sites to use their mobile layout.
const DEFAULT_VIEWPORT: Viewport = Viewport { width: 640.0, height: 860.0, density: None };
/// The screen Shedbell makes for a session: the shaped window alone, as sharp as the phone's display
/// and refreshed fast, whatever monitors the shed has (or hasn't). They stay as they are.
const STAGE: &str = "SHEDBELL";
/// The stage's own workspace. Left to itself a new monitor shows some existing one, windows and all.
const STAGE_WORKSPACE: &str = "shedbell";
/// Hyprland drops its stand-in monitor (`FALLBACK`, on a shed without a display) for any other one,
/// and would squeeze all windows onto the stage. This one takes its place meanwhile.
const DESK: &str = "SHEDBELL-DESK";
const FALLBACK: &str = "FALLBACK";
/// The faster the screen, the sooner an app draws what a tap changed and the sooner it is captured.
const STAGE_HZ: u32 = 120;
/// Points around the window on the stage: status bars and docks appear on every monitor.
const STAGE_MARGIN: f64 = 80.0;
/// Pixels a second screen's worth of video may have; above it the stage is less dense.
const STAGE_MAX_PIXELS: f64 = 4_600_000.0;
/// Browsers get no narrower than this: a phone's shape is scaled up to it instead of squeezed.
const BROWSER_MIN_WIDTH: f64 = 500.0;
/// Room left around a shaped window without a stage, as a share of the monitor.
const SHAPE_FIT: f64 = 0.94;
/// How long a browser gets to take on the new size before capture starts.
const SHAPE_SETTLE: Duration = Duration::from_millis(400);
const REDRAW: Duration = Duration::from_secs(4);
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
    /// Only in the list of workspaces.
    #[serde(default)]
    monitor: String,
}

impl Workspace {
    fn selector(&self) -> String {
        if self.name.is_empty() { self.id.to_string() } else { self.name.clone() }
    }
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

/// Turns sleeping displays back on if `output` is one; true if it was. With DPMS off Hyprland renders
/// nothing, so capture never gets a first frame and the phone waits on "Connecting".
pub fn wake_display(output: &str) -> Result<bool, String> {
    if monitors()?.iter().all(|m| m.dpms_status || m.name != output) {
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
    let _shaping = locked(&SHAPING);
    if matches!(choice, Choice::Screen)
        || matches!(&choice, Choice::Hints { app: Some(app), .. } if app.eq_ignore_ascii_case(SCREEN))
    {
        restore_shape();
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
                    let started = Instant::now();
                    loop {
                        std::thread::sleep(Duration::from_millis(10));
                        windows = clients()?;
                        let shown = windows.iter().any(|c| app_matches(c, app) && title_matches(c, Some(title)));
                        if shown || started.elapsed() >= TAB_SETTLE {
                            break;
                        }
                    }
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
    let selected = || clients()?.into_iter().find(|c| c.address == address).ok_or_else(|| "window is gone".to_string());
    let shown = || target(&selected()?, &monitors()?);
    let shaping = crate::net::flag("phone_shape", true);
    if shaping && crate::net::flag("own_screen", true) {
        // Not only shaped but also there to be seen, else it goes back to its own monitor.
        match shape(&selected()?, None).and_then(|()| shown()) {
            Ok(target) => return Ok((Source::Window(target.window_id), target)),
            Err(e) => println!("[window] no screen of its own for the window: {e}"),
        }
    }
    restore_shape();
    adopt_orphan(&selected()?, &monitors()?)?;
    if shaping {
        if let Err(e) = shape(&selected()?, Some(&monitors()?)) {
            println!("[window] could not shape the window: {e}");
        }
    }
    let target = shown()?;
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
    let workspace = c.workspace.selector();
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

#[derive(serde::Serialize, Deserialize, Clone, Debug, PartialEq)]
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
    /// The workspace it came from, if it moved to the stage.
    home: Option<String>,
}

impl Shaped {
    /// Whether this window is already shaped where it is wanted: a window shaped on its own monitor
    /// still has to move to the stage, and the other way round.
    fn keeps_shape(&self, c: &Client, on_stage: bool) -> bool {
        self.address == c.address && self.home.is_some() == on_stage
    }
}

/// The window currently in a phone's shape, and what it looked like before.
static SHAPED: Mutex<Option<Shaped>> = Mutex::new(None);
/// The same on disk, for a daemon that starts after one that crashed.
const SHAPED_FILE: &str = "shaped-window.json";
/// Live sessions (and sessions starting): a window goes back when the last one ends.
static SESSIONS: AtomicUsize = AtomicUsize::new(0);
static VIEWPORT: Mutex<Option<Viewport>> = Mutex::new(None);
/// Held while a window goes to a viewer's shape or back. A phone that turns while it connects opens
/// two sessions at once: one would remove the stage the other just made.
static SHAPING: Mutex<()> = Mutex::new(());

/// The viewer's free area for video.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Viewport {
    width: f64,
    height: f64,
    /// Its display's pixels per point, if it said.
    density: Option<f64>,
}

fn locked<T>(mutex: &'static Mutex<T>) -> MutexGuard<'static, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Changes which window is shaped, on disk too, and returns the one before.
fn set_shaped(shaped: Option<Shaped>) -> Option<Shaped> {
    let mut current = locked(&SHAPED);
    let file = crate::push::config_dir().join(SHAPED_FILE);
    let saved = match &shaped {
        Some(shaped) => serde_json::to_vec(&(desktop(), shaped, HELD_BACK.load(Ordering::Relaxed))).map_err(Into::into).and_then(|json| std::fs::write(&file, json)),
        None if current.is_some() => std::fs::remove_file(&file),
        None => Ok(()),
    };
    if let Err(e) = saved {
        println!("[window] could not note the shaped window: {e}");
    }
    std::mem::replace(&mut *current, shaped)
}

/// Which run of Hyprland this is: another one gives the same addresses to other windows.
fn desktop() -> String {
    std::env::var("HYPRLAND_INSTANCE_SIGNATURE").unwrap_or_default()
}

/// At start: puts back what a daemon that crashed during a session left in a phone's shape.
pub fn restore_after_crash() {
    let left = std::fs::read(crate::push::config_dir().join(SHAPED_FILE)).ok()
        .and_then(|json| left_over(&json, &desktop()));
    if let Some((left, held_back)) = left {
        println!("[window] putting back a window the last run left shaped");
        HELD_BACK.store(held_back, Ordering::Relaxed);
        set_shaped(Some(left));
    }
    restore_shape();
}

fn left_over(json: &[u8], desktop: &str) -> Option<(Shaped, bool)> {
    serde_json::from_slice::<(String, Shaped, bool)>(json).ok()
        .filter(|(on, ..)| on == desktop).map(|(_, shaped, held_back)| (shaped, held_back))
}

/// The viewer's free area for video (a phone's screen, a Mac's window), for the next session.
pub fn prefer_viewport(width: f64, height: f64, density: Option<f64>) {
    let density = density.filter(|d| (0.5..=4.0).contains(d));
    *locked(&VIEWPORT) = (width >= 200.0 && height >= 200.0).then_some(Viewport { width, height, density });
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
            let _shaping = locked(&SHAPING);
            // Unless the next session began meanwhile: it may have shaped the window already.
            if SESSIONS.load(Ordering::SeqCst) == 0 {
                restore_shape();
            }
        }
    }
}

impl Viewport {
    /// The same picture on a window of at least `min_width` points: larger, and less dense to match.
    fn widened(self, min_width: f64) -> Self {
        let by = (min_width / self.width).max(1.0);
        Self { width: self.width * by, height: self.height * by, density: Some(self.density() / by) }
    }

    /// Pixels per point that make the video as sharp as the viewer's display. A viewer that doesn't
    /// say has 3 if it is a phone, else 2.
    fn density(self) -> f64 {
        self.density.unwrap_or(if self.width.min(self.height) < 500.0 { 3.0 } else { 2.0 })
    }

    /// The window's size and the stage's scale: Hyprland only takes scales that divide the screen
    /// evenly, which quarter steps do for sizes in fours. Never fewer pixels than the viewer shows,
    /// unless that is more than the encoder manages at full speed.
    fn on_stage(self) -> (f64, f64, f64) {
        let fours = |points: f64| (points / 4.0).round() * 4.0;
        let (width, height) = (fours(self.width), fours(self.height));
        let most = (STAGE_MAX_PIXELS / (width * height)).sqrt();
        let wanted = (self.density() * 4.0 - 0.1).ceil() / 4.0;
        (width, height, wanted.min((most * 4.0).floor() / 4.0).clamp(1.0, 3.0))
    }

    /// Fits this aspect into `area`, never upscaling it.
    fn within(self, area: Rect) -> (f64, f64) {
        let fit = (area.width * SHAPE_FIT / self.width).min(area.height * SHAPE_FIT / self.height).min(1.0);
        ((self.width * fit).round(), (self.height * fit).round())
    }
}

/// Opens the stage for a window of this size, or changes it to fit.
fn open_stage(width: f64, height: f64, scale: f64) -> Result<Monitor, String> {
    let pixels = |points: f64| ((points + 2.0 * STAGE_MARGIN) * scale) as u32;
    let mode = format!("{}x{}@{STAGE_HZ}", pixels(width), pixels(height));
    let monitors = monitors()?;
    let open = monitors.iter().any(|m| m.name == STAGE);
    let before = if open { Vec::new() } else { workspaces()? };
    if let Some(stand_in) = monitors.iter().find(|m| m.name == FALLBACK) {
        create_output(DESK, &format!("{}x{}@60", stand_in.width, stand_in.height), "0x0", stand_in.scale)?;
    }
    if open {
        describe_output(STAGE, &mode, "auto-right", scale)?;
    } else {
        let rule = format!("hl.workspace_rule({{workspace=\"name:{STAGE_WORKSPACE}\",monitor=\"{STAGE}\",default=true}})");
        done(command(&["eval", &rule])?)?;
        create_output(STAGE, &mode, "auto-right", scale)?;
        show_pointer(&monitors, false);
        hold_back_dialogs(true);
    }
    let (width, height) = (f64::from(pixels(width)), f64::from(pixels(height)));
    let started = Instant::now();
    loop {
        let stage = self::monitors()?.into_iter().find(|m| m.name == STAGE);
        match stage {
            Some(stage) if stage.width == width && stage.height == height && stage.scale == scale => {
                if !open {
                    clear_stage(|w| before.iter().find(|b| b.name == w.name).map(|b| b.monitor.clone()));
                }
                return Ok(stage);
            }
            _ if started.elapsed() >= SHAPE_SETTLE => return Err(format!("Hyprland made no {mode} screen")),
            _ => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

/// Hyprland draws the pointer into the picture of a monitor that is none, and the phone shows its own.
/// It only goes away for all monitors at once, so not where someone may sit at a real one.
fn show_pointer(monitors: &[Monitor], shown: bool) {
    let made_up = |name: &str| name.starts_with("HEADLESS-") || [FALLBACK, STAGE, DESK].contains(&name);
    if monitors.iter().all(|m| made_up(&m.name)) {
        let _ = command(&["eval", &format!("hl.config({{cursor={{invisible={}}}}})", !shown)]);
    }
}

/// Whether `hold_back_dialogs` turned them off.
static HELD_BACK: AtomicBool = AtomicBool::new(false);

/// Hyprland asks whether to terminate an app that is slow to answer, whichever it is, and puts that over
/// the window in the session. A tap there could end the whole browser. Off meanwhile, unless it was anyway.
fn hold_back_dialogs(hold: bool) {
    let on = || {
        let option: serde_json::Value = serde_json::from_str(&command(&["-j", "getoption", "misc:enable_anr_dialog"]).ok()?).ok()?;
        option["bool"].as_bool()
    };
    let change = if hold { on() == Some(true) } else { HELD_BACK.load(Ordering::Relaxed) };
    if change && command(&["eval", &format!("hl.config({{misc={{enable_anr_dialog={}}}}})", !hold)]).is_ok() {
        HELD_BACK.store(hold, Ordering::Relaxed);
    }
}

fn workspaces() -> Result<Vec<Workspace>, String> {
    serde_json::from_str(&command(&["-j", "workspaces"])?).map_err(|e| format!("Hyprland workspaces: {e}"))
}

/// Moves other workspaces off the stage, each to the monitor `home` names if that is still there.
/// Hyprland puts what was last on a monitor back on it when one of that name returns.
fn clear_stage(home: impl Fn(&Workspace) -> Option<String>) {
    let (Ok(all), Ok(monitors)) = (workspaces(), monitors()) else { return };
    let strangers: Vec<_> = all.iter().filter(|w| w.monitor == STAGE && w.name != STAGE_WORKSPACE).collect();
    if strangers.is_empty() {
        return;
    }
    // First out of view: a workspace moved while it shows would show on its new monitor too.
    let own = lua_string(&workspace_selector(STAGE_WORKSPACE));
    if let Err(e) = dispatch(&format!("hl.dsp.focus({{workspace={own}}})")) {
        println!("[window] could not show the session's own workspace: {e}");
    }
    for w in strangers {
        let others = || monitors.iter().filter(|m| m.name != STAGE);
        let home = home(w);
        let Some(to) = others().find(|m| Some(&m.name) == home.as_ref()).or_else(|| others().next()) else { return };
        let workspace = lua_string(&workspace_selector(&w.selector()));
        if let Err(e) = dispatch(&format!("hl.dsp.workspace.move({{workspace={workspace},monitor={}}})", lua_string(&to.name))) {
            println!("[window] could not clear the session's screen: {e}");
        }
    }
}

fn describe_output(name: &str, mode: &str, position: &str, scale: f64) -> Result<(), String> {
    let spec = format!("hl.monitor({{output=\"{name}\",mode=\"{mode}\",position=\"{position}\",scale={scale}}})");
    done(command(&["eval", &spec])?)
}

fn create_output(name: &str, mode: &str, position: &str, scale: f64) -> Result<(), String> {
    describe_output(name, mode, position, scale)?;
    done(command(&["output", "create", "headless", name])?)
}

/// Removes the stage. Windows that opened on it during the session go to `home`.
fn close_stage(home: Option<&str>) {
    let Ok(monitors) = monitors() else { return };
    if monitors.iter().any(|m| m.name == STAGE) {
        if let Some(home) = home {
            for c in clients().unwrap_or_default().iter().filter(|c| c.workspace.name == STAGE_WORKSPACE) {
                let _ = send_home(&format!("window=\"address:{}\"", c.address), home);
            }
        }
        show_pointer(&monitors, true);
        hold_back_dialogs(false);
        clear_stage(|_| None);
        remove_output(STAGE);
    }
    if monitors.iter().any(|m| m.name == DESK) {
        remove_output(DESK);
    }
}

fn remove_output(name: &str) {
    let mut removed = Ok(String::new());
    if !crate::screencopy::without_captures(name, || removed = command(&["output", "remove", name])) {
        removed = Err("its capture doesn't end".into());
    }
    if let Err(e) = removed {
        println!("[window] could not remove the screen {name}: {e}");
    }
}

/// Moves a window to the workspace named `home` without showing it.
fn send_home(window: &str, home: &str) -> Result<(), String> {
    dispatch(&format!("hl.dsp.window.move({{workspace={},follow=false,{window}}})", lua_string(&workspace_selector(home))))
}

fn workspace_selector(name: &str) -> String {
    if name.parse::<i64>().is_ok() || name.starts_with("special") { name.to_string() } else { format!("name:{name}") }
}

/// Tiled windows arrive as wide strips the phone shows tiny. During a session the window floats in
/// the viewer's shape (a phone, or a window on a Mac), so its page lays out for it and fills it: no
/// pinch and pan. A window already shaped is only resized when the viewer's shape changed.
/// It does so on the stage, or on its own monitor if `monitors` are given.
///
/// A browser is also told it is fullscreen while Hyprland keeps it in that shape: it then hides its
/// tabs and toolbar, which otherwise take a sixth of a phone-sized window, and the page gets that room.
fn shape(c: &Client, monitors: Option<&[Monitor]>) -> Result<(), String> {
    let viewport = locked(&VIEWPORT).unwrap_or(DEFAULT_VIEWPORT);
    let browser = is_browser(&c.class);
    let viewport = viewport.widened(if browser { BROWSER_MIN_WIDTH } else { 0.0 });
    let window = format!("window=\"address:{}\"", c.address);
    // A window opened after the shaped one closed often gets its address.
    if locked(&SHAPED).as_ref().is_some_and(|s| s.address == c.address && s.stable_id != c.stable_id) {
        set_shaped(None);
    }
    let on_stage = monitors.is_none();
    let shaped = locked(&SHAPED).as_ref().is_some_and(|s| s.keeps_shape(c, on_stage));
    let fresh;
    let c = if shaped {
        c
    } else {
        put_back();
        // As it was before, if this is the window that just went back.
        fresh = clients()?.into_iter().find(|n| n.address == c.address).ok_or("window is gone")?;
        &fresh
    };
    let (area, width, height) = match monitors {
        None => {
            let (width, height, scale) = viewport.on_stage();
            (open_stage(width, height, scale)?.frame(), width, height)
        }
        Some(monitors) => {
            let area = monitors.iter().find(|m| m.id == c.monitor).ok_or("window has no active monitor")?.frame();
            let (width, height) = viewport.within(area);
            (area, width, height)
        }
    };
    let x = (area.x + (area.width - width) / 2.0).round();
    let y = (area.y + (area.height - height) / 2.0).round();
    let fits = |c: &Client| (c.size[0] - width).abs() < 1.0 && (c.size[1] - height).abs() < 1.0;
    if shaped {
        if fits(c) && (c.at[0] - x).abs() < 1.0 && (c.at[1] - y).abs() < 1.0 {
            return Ok(());
        }
    } else {
        // Recorded before the first change, so a dispatch failing halfway still gets put back.
        set_shaped(Some(Shaped {
            address: c.address.clone(),
            stable_id: c.stable_id.clone(),
            floating: c.floating,
            fullscreen: c.fullscreen,
            fullscreen_client: c.fullscreen_client,
            bars_hidden: false,
            at: c.at,
            size: c.size,
            home: monitors.is_none().then(|| c.workspace.selector()),
        }));
        if c.fullscreen != 0 {
            dispatch(&format!("hl.dsp.window.fullscreen({{action=\"unset\",{window}}})"))?;
        }
        if !c.floating {
            dispatch(&format!("hl.dsp.window.float({{action=\"enable\",{window}}})"))?;
        }
        if monitors.is_none() {
            dispatch(&format!("hl.dsp.window.move({{monitor=\"{STAGE}\",{window}}})"))?;
        }
        if browser && crate::net::flag("hide_browser_bars", true) {
            match fullscreen_client(&window, FULLSCREEN) {
                Ok(()) => {
                    let shaped = locked(&SHAPED).clone();
                    set_shaped(shaped.map(|s| Shaped { bars_hidden: true, ..s }));
                }
                Err(e) => println!("[window] could not hide the browser's bars: {e}"),
            }
        }
    }
    dispatch(&format!("hl.dsp.window.resize({{x={width},y={height},{window}}})"))?;
    dispatch(&format!("hl.dsp.window.move({{x={x},y={y},{window}}})"))?;
    let started = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(10));
        let now = clients()?.into_iter().find(|n| n.address == c.address).ok_or("window is gone")?;
        if fits(&now) {
            println!("[window] shaped to {width}x{height} for the viewer");
            if browser {
                wait_for_redraw(&now, width, height);
            }
            return Ok(());
        }
        if started.elapsed() >= SHAPE_SETTLE {
            let [w, h] = now.size;
            println!("[window] asked for {width}x{height}, it is {w}x{h}");
            if monitors.is_none() && (w > width || h > height) {
                // An app with a minimum size: make the stage big enough to show all of it.
                let (stage_width, stage_height, scale) = Viewport { width: w, height: h, density: None }.on_stage();
                let area = open_stage(stage_width, stage_height, scale)?.frame();
                let (x, y) = ((area.x + (area.width - w) / 2.0).round(), (area.y + (area.height - h) / 2.0).round());
                dispatch(&format!("hl.dsp.window.move({{x={x},y={y},{window}}})"))?;
            }
            return Ok(());
        }
    }
}

/// Hyprland stretches what a window last showed until the app has drawn the new size, and a busy browser can
/// take seconds. The viewer waits for the real picture that long instead of seeing a squeezed one.
fn wait_for_redraw(c: &Client, width: f64, height: f64) {
    use crate::atspi::OwnSize;
    let started = Instant::now();
    let mut answered: Option<Instant> = None;
    loop {
        match crate::atspi::own_size(c.pid, &c.title) {
            OwnSize::Unknown => return,
            OwnSize::Is(w, h) if (f64::from(w) - width).abs() <= 1.0 && (f64::from(h) - height).abs() <= 1.0 => break,
            // It counts its size differently, or keeps its own.
            OwnSize::Is(..) if answered.get_or_insert_with(Instant::now).elapsed() >= SHAPE_SETTLE => return,
            OwnSize::Is(..) => {}
            OwnSize::Busy => answered = None,
        }
        if started.elapsed() >= REDRAW {
            println!("[window] the browser is busy and hasn't drawn the new size yet");
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    println!("[window] drawn after {} ms", started.elapsed().as_millis());
}

/// Puts the shaped window back as it was, if one is shaped, and removes the stage.
pub fn restore_shape() {
    let home = put_back();
    close_stage(home.as_deref());
}

/// Puts the shaped window back as it was and returns the workspace it came from.
fn put_back() -> Option<String> {
    let shaped = set_shaped(None)?;
    let same = |c: &Client| c.address == shaped.address && c.stable_id == shaped.stable_id;
    if clients().is_ok_and(|all| !all.iter().any(same)) {
        return shaped.home; // Closed since.
    }
    let window = format!("window=\"address:{}\"", shaped.address);
    // On its own: the window's shape still goes back if Hyprland refuses this.
    if shaped.bars_hidden {
        if let Err(e) = fullscreen_client(&window, shaped.fullscreen_client) {
            println!("[window] could not show the browser's bars again: {e}");
        }
    }
    if let Some(home) = &shaped.home {
        if let Err(e) = send_home(&window, home) {
            println!("[window] could not move the window back to workspace {home}: {e}");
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
    shaped.home
}

/// Tells the app whether it is fullscreen, without changing how Hyprland shows the window.
fn fullscreen_client(window: &str, mode: u8) -> Result<(), String> {
    dispatch(&format!("hl.dsp.window.fullscreen_state({{internal=0,client={mode},{window}}})"))
}

fn is_browser(class: &str) -> bool {
    class.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|word| BROWSERS.contains(&word))
}

fn dispatch(call: &str) -> Result<(), String> {
    done(command(&["dispatch", call])?)
}

fn done(reply: String) -> Result<(), String> {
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

/// Pixels per point of the monitor a session shows: the stage, or the one with focus.
pub fn backing_scale() -> f64 {
    monitors()
        .ok()
        .and_then(|m| m.into_iter().min_by_key(|m| (m.name != STAGE, !m.focused)))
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

pub fn is_front(_pid: i32, id: u32) -> bool {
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

/// Only macOS asks: here the window with the keyboard is the one in front.
pub fn dialog_over(_target: &Target, _overlays: &HashSet<u32>) -> bool {
    false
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
    fn a_window_left_shaped_is_only_known_again_on_the_same_desktop() {
        let shaped = Shaped {
            address: "0x1".into(), stable_id: "7".into(), floating: false, fullscreen: 0, fullscreen_client: 0,
            bars_hidden: true, at: [0.0, 26.0], size: [933.0, 1038.0], home: Some("2".into()),
        };
        let json = serde_json::to_vec(&("run-1", &shaped, true)).unwrap();
        assert_eq!(left_over(&json, "run-1"), Some((shaped, true)));
        assert_eq!(left_over(&json, "run-2"), None);
        assert_eq!(left_over(b"{", "run-1"), None);
    }

    #[test]
    fn a_window_shaped_on_its_own_monitor_still_has_to_move_to_the_stage() {
        let window = client("0x1", "google-chrome", "Sign in");
        let shaped = |home: Option<&str>| Shaped {
            address: "0x1".into(), stable_id: String::new(), floating: false, fullscreen: 0, fullscreen_client: 0,
            bars_hidden: true, at: [0.0, 26.0], size: [933.0, 1038.0], home: home.map(Into::into),
        };
        assert!(shaped(Some("2")).keeps_shape(&window, true));
        assert!(!shaped(None).keeps_shape(&window, true));
        assert!(shaped(None).keeps_shape(&window, false));
        assert!(!shaped(Some("2")).keeps_shape(&client("0x2", "google-chrome", "Sign in"), true));
    }

    fn viewport(width: f64, height: f64) -> Viewport {
        Viewport { width, height, density: None }
    }

    #[test]
    fn phone_shape_fits_the_monitor_without_upscaling() {
        let wide = Rect { x: 0.0, y: 0.0, width: 2560.0, height: 1440.0 };
        assert_eq!(viewport(430.0, 860.0).within(wide), (430.0, 860.0));
        let small = Rect { x: 0.0, y: 0.0, width: 1280.0, height: 720.0 };
        assert_eq!(viewport(430.0, 860.0).within(small), (338.0, 677.0));
    }

    #[test]
    fn the_stage_is_as_dense_as_the_phone() {
        assert_eq!(viewport(400.0, 780.0).on_stage(), (400.0, 780.0, 3.0));
        assert_eq!(viewport(780.0, 400.0).on_stage(), (780.0, 400.0, 3.0));
        assert_eq!(viewport(700.0, 900.0).on_stage(), (700.0, 900.0, 2.0));
        assert_eq!(viewport(1600.0, 1000.0).on_stage(), (1600.0, 1000.0, 1.5), "a window on a Mac");
        let foldable = Viewport { density: Some(2.354), ..viewport(594.0, 640.0) };
        assert_eq!(foldable.on_stage(), (596.0, 640.0, 2.5));
    }

    #[test]
    fn a_browser_keeps_the_phones_shape_at_its_least_width() {
        let phone = viewport(402.0, 780.0);
        let (width, height, scale) = phone.widened(BROWSER_MIN_WIDTH).on_stage();
        assert_eq!((width, height, scale), (500.0, 972.0, 2.5));
        assert!(width * scale >= 402.0 * 3.0, "no fewer pixels than the phone shows");
        assert_eq!(viewport(640.0, 860.0).widened(BROWSER_MIN_WIDTH).on_stage(), viewport(640.0, 860.0).on_stage());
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
