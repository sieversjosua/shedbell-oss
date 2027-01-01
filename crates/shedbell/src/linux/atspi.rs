//! AT-SPI, Linux's accessibility bus: which field has focus in an app, and an app's browser tabs.
//!
//! Focus comes from `state-changed:focused` events, so pages of any size cost the same; a cached
//! element is checked live before it counts. Chromium joins the bus by itself, but shows only its
//! bare windows there; its pages come only with `--force-renderer-accessibility=form-controls`, and
//! nothing on the bus can turn them on later (set by scripts/install-linux.sh for the launchers).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Structure, Value};

use crate::focus::{Field, Focus};

const ROOT: &str = "/org/a11y/atspi/accessible/root";
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const FOCUS_EVENT: &str = "object:state-changed:focused";
/// Replies must not stall a session's poll for long: a busy page answers late.
const CALL_TIMEOUT: Duration = Duration::from_millis(250);
/// Steps from a field up to its page, and elements visited when searching a whole app.
const MAX_DEPTH: usize = 64;
const MAX_NODES: usize = 3000;

// AtspiRole and AtspiStateType values.
const ROLE_COMBO_BOX: u32 = 11;
const ROLE_DIALOG: u32 = 16;
const ROLE_PAGE_TAB: u32 = 37;
const ROLE_PASSWORD_TEXT: u32 = 40;
const ROLE_TEXT: u32 = 61;
const ROLE_ENTRY: u32 = 79;
const ROLE_DOCUMENT_WEB: u32 = 95;
const STATE_ACTIVE: u32 = 1;
const STATE_EDITABLE: u32 = 7;
const STATE_FOCUSED: u32 = 12;
const STATE_SHOWING: u32 = 25;
/// A field alone on a page is a login step if its label says so.
const LOGIN_LABELS: [&str; 8] = ["mail", "user", "login", "account", "phone", "benutzer", "anmeld", "konto"];

type Node = (String, OwnedObjectPath);

struct Bus {
    connection: Connection,
    alive: Arc<AtomicBool>,
    /// The element that last gained focus, per app (bus name). None: searched, nothing focused.
    focused: Arc<Mutex<HashMap<String, Option<OwnedObjectPath>>>>,
    /// The app of each process, so a poll doesn't walk the registry.
    apps: Mutex<HashMap<i32, String>>,
    /// The site of the element last asked about: the walk up to its page is many calls.
    site: Mutex<Option<(OwnedObjectPath, Option<String>)>>,
    /// The window of the element last asked about, for the same reason.
    frame: Mutex<Option<(OwnedObjectPath, Option<OwnedObjectPath>)>>,
    /// Its page and what shows it, likewise.
    page: Mutex<Option<(OwnedObjectPath, Option<(OwnedObjectPath, OwnedObjectPath)>)>>,
    /// Processes found to show their pages. A process doesn't stop, so this is asked only once.
    readable: Mutex<HashSet<i32>>,
}

static BUS: Mutex<Option<Arc<Bus>>> = Mutex::new(None);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Connects now, so focus changes are known before the first session starts.
pub fn start() {
    std::thread::spawn(|| {
        if let Err(e) = bus() {
            println!("[atspi] unavailable: {e}");
        }
    });
}

fn bus() -> zbus::Result<Arc<Bus>> {
    let mut current = lock(&BUS);
    if let Some(bus) = current.as_ref().filter(|b| b.alive.load(Ordering::Relaxed)) {
        return Ok(bus.clone());
    }
    let bus = Arc::new(Bus::connect()?);
    *current = Some(bus.clone());
    Ok(bus)
}

impl Bus {
    fn connect() -> zbus::Result<Self> {
        let session = Connection::session()?;
        let launcher = (Some("org.a11y.Bus"), "/org/a11y/bus");
        let enabled = ("org.a11y.Status", "IsEnabled", Value::from(true));
        session.call_method(launcher.0, launcher.1, Some("org.freedesktop.DBus.Properties"), "Set", &enabled)?;
        let reply = session.call_method(launcher.0, launcher.1, Some("org.a11y.Bus"), "GetAddress", &())?;
        let address: String = reply.body().deserialize()?;
        let connection = zbus::blocking::connection::Builder::address(address.as_str())?
            .method_timeout(CALL_TIMEOUT)
            .build()?;

        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("org.a11y.atspi.Event.Object")?
            .member("StateChanged")?
            .build();
        let events = MessageIterator::for_match_rule(rule, &connection, Some(256))?;
        let registry = Some("org.a11y.atspi.Registry");
        let listen = (FOCUS_EVENT, Vec::<String>::new(), "");
        connection.call_method(registry, "/org/a11y/atspi/registry", Some("org.a11y.atspi.Registry"), "RegisterEvent", &listen)?;

        let alive = Arc::new(AtomicBool::new(true));
        let focused = Arc::new(Mutex::new(HashMap::new()));
        let (still_alive, seen) = (alive.clone(), focused.clone());
        std::thread::Builder::new()
            .name("atspi-focus".into())
            .spawn(move || {
                for message in events {
                    match message {
                        Ok(message) => note_focus(&message, &seen),
                        Err(_) => break,
                    }
                }
                still_alive.store(false, Ordering::Relaxed);
            })
            .map_err(|e| zbus::Error::Failure(e.to_string()))?;
        println!("[atspi] connected");
        Ok(Self { connection, alive, focused, apps: Mutex::default(), site: Mutex::default(), frame: Mutex::default(), page: Mutex::default(), readable: Mutex::default() })
    }

    fn call<B, R>(&self, app: &str, path: &str, interface: &str, method: &str, body: &B) -> Option<R>
    where
        B: Serialize + DynamicType,
        R: DeserializeOwned + zbus::zvariant::Type,
    {
        let reply = self.connection.call_method(Some(app), path, Some(interface), method, body).ok()?;
        reply.body().deserialize().ok()
    }

    fn role(&self, app: &str, path: &str) -> Option<u32> {
        self.call(app, path, ACCESSIBLE, "GetRole", &())
    }

    fn has_state(&self, app: &str, path: &str, state: u32) -> Option<bool> {
        let words: Vec<u32> = self.call(app, path, ACCESSIBLE, "GetState", &())?;
        Some(words.get((state / 32) as usize).is_some_and(|w| w & (1 << (state % 32)) != 0))
    }

    fn children(&self, app: &str, path: &str) -> Vec<Node> {
        self.call(app, path, ACCESSIBLE, "GetChildren", &()).unwrap_or_default()
    }

    fn property(&self, app: &str, path: &str, name: &str) -> Option<OwnedValue> {
        self.call(app, path, "org.freedesktop.DBus.Properties", "Get", &(ACCESSIBLE, name))
    }

    fn parent(&self, app: &str, path: &str) -> Option<OwnedObjectPath> {
        let parent = self.property(app, path, "Parent")?;
        let parent = Structure::try_from(parent.try_clone().ok()?).ok()?;
        match parent.fields().get(1)? {
            Value::ObjectPath(path) => Some(OwnedObjectPath::from(path.clone())),
            _ => None,
        }
    }

    fn name(&self, app: &str, path: &str) -> Option<String> {
        String::try_from(self.property(app, path, "Name")?).ok()
    }

    /// Left, top, width and height of `path` in its window.
    fn extents(&self, app: &str, path: &str) -> Option<(i32, i32, i32, i32)> {
        // 1: relative to the window. Wayland has no other coordinates.
        self.call::<_, ((i32, i32, i32, i32),)>(app, path, "org.a11y.atspi.Component", "GetExtents", &1_u32).map(|(extents,)| extents)
    }

    /// The middle of `path` in thousandths of its window.
    fn place(&self, app: &str, path: &OwnedObjectPath) -> Option<(u16, u16)> {
        let extents = |path: &str| self.extents(app, path);
        let window = self.window_of(app, path)?;
        let mut field = extents(path)?;
        if let Some((page, view)) = self.page_of(app, path) {
            field = in_view(field, extents(&page)?, extents(&view)?)?;
        }
        middle(field, extents(&window)?)
    }

    fn asks_for_code(&self, app: &str, path: &str) -> bool {
        let known: HashMap<String, String> = self.call(app, path, ACCESSIBLE, "GetAttributes", &()).unwrap_or_default();
        let name = self.name(app, path).unwrap_or_default();
        let mut names = vec![name.as_str()];
        names.extend(["placeholder", "placeholder-text", "id", "html-input-name"].iter().filter_map(|key| known.get(*key)).map(String::as_str));
        crate::code_field::asks_for_code(&names, known.get("maxlength").and_then(|max| max.parse().ok()))
    }

    /// The app of `pid` on the bus, if it joined.
    fn app_of(&self, pid: i32) -> Option<String> {
        let owner = |name: &str| -> Option<i32> {
            let pid: u32 = self.call("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "GetConnectionUnixProcessID", &name)?;
            i32::try_from(pid).ok()
        };
        let known = lock(&self.apps).get(&pid).cloned();
        if let Some(name) = known.filter(|n| owner(n) == Some(pid)) {
            return Some(name);
        }
        let name = self.children("org.a11y.atspi.Registry", ROOT).into_iter()
            .map(|(name, _)| name)
            .find(|name| owner(name) == Some(pid))?;
        lock(&self.apps).insert(pid, name.clone());
        Some(name)
    }

    /// The focused element of `app`. Only searches when the app never reported focus to us: a field
    /// may have had it before we started listening.
    fn focused_in(&self, app: &str) -> Option<OwnedObjectPath> {
        let known = lock(&self.focused).get(app).cloned();
        match known {
            Some(path) => path.filter(|p| self.has_state(app, p, STATE_FOCUSED) == Some(true)),
            None => {
                let found = self.search_focused(app);
                lock(&self.focused).entry(app.to_string()).or_insert_with(|| found.clone());
                found
            }
        }
    }

    fn search_focused(&self, app: &str) -> Option<OwnedObjectPath> {
        let mut stack = vec![(OwnedObjectPath::try_from(ROOT).ok()?, 0)];
        let mut visited = 0;
        while let Some((path, depth)) = stack.pop() {
            visited += 1;
            if visited > MAX_NODES {
                return None;
            }
            if self.has_state(app, &path, STATE_FOCUSED) == Some(true) {
                return Some(path);
            }
            if depth < MAX_DEPTH {
                stack.extend(self.children(app, &path).into_iter().map(|(_, child)| (child, depth + 1)));
            }
        }
        None
    }

    /// Whether a web page is anywhere in `app`.
    fn has_page(&self, app: &str) -> bool {
        let Ok(root) = OwnedObjectPath::try_from(ROOT) else { return false };
        let mut stack = vec![(root, 0)];
        let mut visited = 0;
        while let Some((path, depth)) = stack.pop() {
            visited += 1;
            if visited > MAX_NODES {
                return false;
            }
            if self.role(app, &path) == Some(ROLE_DOCUMENT_WEB) {
                return true;
            }
            if depth < MAX_DEPTH {
                stack.extend(self.children(app, &path).into_iter().map(|(_, child)| (child, depth + 1)));
            }
        }
        false
    }

    /// The windows of `app` that show `title`. Browsers run all their windows in one process, and
    /// the bus names each one after its title, sometimes with the profile appended. Empty when
    /// none matches (apps that name their windows differently): then nothing is ruled out.
    /// Several can share a title (two agents at the same sign-in): then the active one, which is
    /// also where the keys go.
    fn windows_titled(&self, app: &str, title: &str) -> Vec<OwnedObjectPath> {
        let mut windows: Vec<OwnedObjectPath> = self
            .children(app, ROOT)
            .into_iter()
            .map(|(_, window)| window)
            .filter(|window| self.name(app, window).is_some_and(|name| shows_title(&name, title)))
            .collect();
        if windows.len() > 1
            && let Some(active) = windows.iter().find(|w| self.has_state(app, w, STATE_ACTIVE) == Some(true)).cloned()
        {
            windows = vec![active];
        }
        windows
    }

    /// The window that holds `path`: its ancestor right below the app.
    fn window_of(&self, app: &str, path: &OwnedObjectPath) -> Option<OwnedObjectPath> {
        if let Some((_, window)) = lock(&self.frame).as_ref().filter(|(known, _)| known == path) {
            return window.clone();
        }
        let mut node = path.clone();
        let mut window = None;
        for _ in 0..MAX_DEPTH {
            let Some(parent) = self.parent(app, &node) else { break };
            if parent.as_str() == ROOT {
                window = Some(node);
                break;
            }
            node = parent;
        }
        *lock(&self.frame) = Some((path.clone(), window.clone()));
        window
    }

    /// The page around `path`, the outermost document, and the part of the window that shows it.
    fn page_of(&self, app: &str, path: &OwnedObjectPath) -> Option<(OwnedObjectPath, OwnedObjectPath)> {
        if let Some((_, page)) = lock(&self.page).as_ref().filter(|(known, _)| known == path) {
            return page.clone();
        }
        let mut node = path.clone();
        let mut page = None;
        for _ in 0..MAX_DEPTH {
            let Some(parent) = self.parent(app, &node).filter(|p| p.as_str() != ROOT) else { break };
            if self.role(app, &node) == Some(ROLE_DOCUMENT_WEB) {
                page = Some((node, parent.clone()));
            }
            node = parent;
        }
        *lock(&self.page) = Some((path.clone(), page.clone()));
        page
    }

    /// Host of the page around `path`: the nearest web document's URI.
    fn site(&self, app: &str, path: &OwnedObjectPath) -> Option<String> {
        if let Some((_, site)) = lock(&self.site).as_ref().filter(|(known, _)| known == path) {
            return site.clone();
        }
        let mut node = path.clone();
        let mut site = None;
        for _ in 0..MAX_DEPTH {
            if self.role(app, &node) == Some(ROLE_DOCUMENT_WEB) {
                site = self.host(app, &node);
                break;
            }
            let Some(parent) = self.parent(app, &node) else { break };
            node = parent;
        }
        *lock(&self.site) = Some((path.clone(), site.clone()));
        site
    }

    fn host(&self, app: &str, document: &str) -> Option<String> {
        let uri: String = self.call(app, document, "org.a11y.atspi.Document", "GetAttributeValue", &"URI")?;
        crate::net::web_host(&uri)
    }

    /// Whether `is` holds for `path` or anything in it. Doesn't look into web pages.
    fn any_in(&self, app: &str, path: OwnedObjectPath, is: impl Fn(&str, bool) -> bool) -> bool {
        let mut stack = vec![path];
        for _ in 0..MAX_NODES {
            let Some(path) = stack.pop() else { break };
            let page = self.role(app, &path) == Some(ROLE_DOCUMENT_WEB);
            if is(&path, page) {
                return true;
            }
            if !page {
                stack.extend(self.children(app, &path).into_iter().map(|(_, child)| child));
            }
        }
        false
    }
}

type Extents = (i32, i32, i32, i32);

/// `field` in the window's own units. Chrome counts what is on a page in pixels and everything
/// around it in points, so on a scaled screen a field seems to lie further down than it does.
fn in_view(field: Extents, page: Extents, view: Extents) -> Option<Extents> {
    let along = |at: i32, page_start: i32, page_size: i32, view_start: i32, view_size: i32| {
        (page_size > 0).then(|| (f64::from(at - page_start) * f64::from(view_size) / f64::from(page_size)).round() as i32 + view_start)
    };
    let (left, top) = (along(field.0, page.0, page.2, view.0, view.2)?, along(field.1, page.1, page.3, view.1, view.3)?);
    let (right, bottom) = (
        along(field.0 + field.2, page.0, page.2, view.0, view.2)?,
        along(field.1 + field.3, page.1, page.3, view.1, view.3)?,
    );
    Some((left, top, right - left, bottom - top))
}

fn middle((x, y, width, height): (i32, i32, i32, i32), (left, top, across, down): (i32, i32, i32, i32)) -> Option<(u16, u16)> {
    let part = |at: i32, of: i32| {
        (of > 0 && (0..=of).contains(&at)).then(|| u16::try_from(i64::from(at) * 1000 / i64::from(of)).ok())?
    };
    Some((part(x - left + width / 2, across)?, part(y - top + height / 2, down)?))
}

/// Keeps the element a `focused` event names. Losing focus needs no bookkeeping: the live state
/// check in `focused_in` covers it.
fn note_focus(message: &zbus::Message, focused: &Mutex<HashMap<String, Option<OwnedObjectPath>>>) {
    let header = message.header();
    let (Some(app), Some(path)) = (header.sender(), header.path()) else { return };
    let body = message.body();
    let Ok(event) = body.deserialize::<Structure<'_>>() else { return };
    let fields = event.fields();
    if !matches!(fields.first(), Some(Value::Str(kind)) if kind.as_str() == "focused")
        || !matches!(fields.get(1), Some(Value::I32(1)))
    {
        return;
    }
    lock(focused).insert(app.to_string(), Some(OwnedObjectPath::from(path.clone())));
}

/// Password text is a password field whatever its other states; anything else must be editable.
fn field_of(role: u32, editable: bool) -> Option<Field> {
    match role {
        ROLE_PASSWORD_TEXT => Some(Field::Password),
        ROLE_ENTRY | ROLE_TEXT | ROLE_COMBO_BOX if editable => Some(Field::Text),
        _ => None,
    }
}

/// A window on the bus shows `title` when its name is the title, or the title and then the
/// browser profile ("Amazon Sign-In - Google Chrome - Alex").
fn shows_title(name: &str, title: &str) -> bool {
    !title.is_empty() && name.strip_prefix(title).is_some_and(|rest| rest.is_empty() || rest.starts_with(" - "))
}

/// The field with keyboard focus in the app `pid`, and its page, if it is in the window titled
/// `title`: a field another window of the same browser last focused is not the one the human sees.
/// Empty if the app isn't on the bus.
pub fn focus(pid: i32, title: Option<&str>) -> Focus {
    let read = || -> Option<Focus> {
        let bus = bus().ok()?;
        let app = bus.app_of(pid)?;
        let path = bus.focused_in(&app)?;
        if let Some(title) = title {
            let windows = bus.windows_titled(&app, title);
            if !windows.is_empty() && !bus.window_of(&app, &path).is_some_and(|w| windows.contains(&w)) {
                return None;
            }
        }
        let role = bus.role(&app, &path)?;
        let editable = bus.has_state(&app, &path, STATE_EDITABLE)?;
        let field = field_of(role, editable)?;
        let code = field == Field::Text && bus.asks_for_code(&app, &path);
        Some(Focus { field: Some(field), site: bus.site(&app, &path), code, at: bus.place(&app, &path), unreadable: false })
    };
    read().unwrap_or_default()
}

/// Of a page's visible fields in order: the username before a password field, else the password
/// field, else the first field labelled like a login or a one-time code. None on other pages.
fn login_field(fields: &[(u32, String)]) -> Option<usize> {
    let password = fields.iter().position(|(role, _)| *role == ROLE_PASSWORD_TEXT);
    match password {
        Some(0) => Some(0),
        Some(at) => Some(at - 1),
        None => fields.iter().position(|(_, name)| {
            let lower = name.to_lowercase();
            LOGIN_LABELS.iter().any(|label| lower.contains(label)) || crate::code_field::asks_for_code(&[name], None)
        }),
    }
}

/// What an app says about a window of its own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OwnSize {
    /// The size the app itself has it in. The desktop may be ahead.
    Is(i32, i32),
    /// The app is too busy to answer.
    Busy,
    /// Not on the bus, or no window with that title.
    Unknown,
}

pub fn own_size(pid: i32, title: &str) -> OwnSize {
    let Ok(bus) = bus() else { return OwnSize::Unknown };
    let app = bus.app_of(pid).or_else(|| lock(&bus.apps).get(&pid).cloned());
    let Some(app) = app else { return OwnSize::Unknown };
    let Some(windows) = bus.call::<_, Vec<Node>>(&app, ROOT, ACCESSIBLE, "GetChildren", &()) else { return OwnSize::Busy };
    for (_, window) in windows {
        let Some(name) = bus.name(&app, &window) else { return OwnSize::Busy };
        if shows_title(&name, title) {
            return bus.extents(&app, &window).map_or(OwnSize::Busy, |(_, _, width, height)| OwnSize::Is(width, height));
        }
    }
    OwnSize::Unknown
}

/// Whether the window titled `title` asks for a passkey of `site`: its dialog names the site ("…your
/// passkey for github.com", in any language), or without a dialog, its page belongs to it. None if the window
/// or its pages can't be read.
pub fn asks_for(pid: i32, title: &str, site: &str) -> Option<bool> {
    let bus = bus().ok()?;
    let app = bus.app_of(pid)?;
    let windows = bus.windows_titled(&app, title);
    let names_it = |path: &str, _| bus.name(&app, path).is_some_and(|name| names_site(&name, site));
    let mut dialogs: Vec<OwnedObjectPath> =
        windows.iter().flat_map(|window| bus.children(&app, window)).map(|(_, child)| child).collect();
    dialogs.retain(|child| bus.role(&app, child) == Some(ROLE_DIALOG));
    if !dialogs.is_empty() {
        // The browser hides the page behind an open dialog.
        return Some(dialogs.into_iter().any(|dialog| bus.any_in(&app, dialog, names_it)));
    }
    let hosts = Mutex::new(Vec::new());
    for window in windows {
        bus.any_in(&app, window, |path, page| {
            if page { lock(&hosts).extend(bus.host(&app, path)); }
            false
        });
    }
    let hosts = hosts.into_inner().unwrap_or_else(PoisonError::into_inner);
    (!hosts.is_empty()).then(|| hosts.iter().any(|host| belongs_to(host, site)))
}

/// Whether `host` is `site` or below it: "gist.github.com" may use passkeys of "github.com".
fn belongs_to(host: &str, site: &str) -> bool {
    !site.is_empty() && host.strip_suffix(site).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// Whether `text` has `site` as a whole name in it, not as part of another one.
fn names_site(text: &str, site: &str) -> bool {
    text.split(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '-')))
        .any(|word| !site.is_empty() && word.trim_end_matches('.') == site)
}

/// Puts focus on the login field of the page in front in the window titled `title`, so the phone
/// can offer the saved login without a tap on the shed first. Returns whether it did.
pub fn focus_login_field(pid: i32, title: Option<&str>) -> bool {
    let run = || -> Option<()> {
        let bus = bus().ok()?;
        let app = bus.app_of(pid)?;
        // Never another window's login: grabbing focus there would also raise it.
        let windows = title.map(|title| bus.windows_titled(&app, title)).unwrap_or_default();
        let mut stack: Vec<(OwnedObjectPath, bool, usize)> = if windows.is_empty() {
            vec![(OwnedObjectPath::try_from(ROOT).ok()?, false, 0)]
        } else {
            windows.into_iter().map(|window| (window, false, 1)).collect()
        };
        let mut visited = 0;
        let mut found: Vec<(OwnedObjectPath, u32, String)> = Vec::new();
        while let Some((path, in_page, depth)) = stack.pop() {
            visited += 1;
            if visited > MAX_NODES {
                break;
            }
            let role = bus.role(&app, &path)?;
            let page = role == ROLE_DOCUMENT_WEB;
            if page && bus.has_state(&app, &path, STATE_SHOWING) != Some(true) {
                continue; // a background tab
            }
            if in_page && matches!(role, ROLE_ENTRY | ROLE_PASSWORD_TEXT) {
                if bus.has_state(&app, &path, STATE_SHOWING) == Some(true) {
                    let name = bus.name(&app, &path).unwrap_or_default();
                    found.push((path, role, name));
                }
                continue;
            }
            if depth < MAX_DEPTH {
                let children = bus.children(&app, &path);
                stack.extend(children.into_iter().rev().map(|(_, child)| (child, in_page || page, depth + 1)));
            }
        }
        let kinds: Vec<(u32, String)> = found.iter().map(|(_, role, name)| (*role, name.clone())).collect();
        let (path, _, _) = found.get(login_field(&kinds)?)?;
        let done: bool = bus.call(&app, path, "org.a11y.atspi.Component", "GrabFocus", &())?;
        done.then_some(())
    };
    run().is_some()
}

/// Whether the browser `pid` shows its pages on the accessibility bus (Chromium does only with its
/// flag). Being on the bus isn't enough: without the flag it is there with nothing but its windows.
pub fn readable(pid: i32) -> bool {
    let Ok(bus) = bus() else { return false };
    if lock(&bus.readable).contains(&pid) {
        return true;
    }
    let found = bus.app_of(pid).is_some_and(|app| bus.has_page(&app));
    if found {
        lock(&bus.readable).insert(pid);
    }
    found
}

pub fn connected() -> bool {
    bus().is_ok()
}

/// Selects the tab of app `pid` whose title contains `title` (the newest, if several do). Browsers
/// keep many pages in one window and only the active one's title is on the window.
pub fn select_tab(pid: i32, title: &str) -> bool {
    let select = || -> Option<String> {
        let bus = bus().ok()?;
        let app = bus.app_of(pid)?;
        let wanted = title.to_lowercase();
        let mut stack = vec![(OwnedObjectPath::try_from(ROOT).ok()?, 0)];
        let mut visited = 0;
        let mut pick = None;
        while let Some((path, depth)) = stack.pop() {
            visited += 1;
            if visited > MAX_NODES {
                break;
            }
            match bus.role(&app, &path) {
                // Page content is large and holds no browser tabs.
                Some(ROLE_DOCUMENT_WEB) | None => continue,
                Some(ROLE_PAGE_TAB) => {
                    if let Some(name) = bus.name(&app, &path).filter(|n| n.to_lowercase().contains(&wanted)) {
                        // Children are pushed in order, so the stack yields the rightmost tab first.
                        pick.get_or_insert((path, name));
                    }
                    continue;
                }
                Some(_) => {}
            }
            if depth < MAX_DEPTH {
                stack.extend(bus.children(&app, &path).into_iter().map(|(_, child)| (child, depth + 1)));
            }
        }
        let (path, name) = pick?;
        let done: bool = bus.call(&app, &path, "org.a11y.atspi.Action", "DoAction", &0_i32)?;
        done.then_some(name)
    };
    match select() {
        Some(name) => {
            println!("[window] selected tab \"{}\" for title {title:?}", name.chars().take(60).collect::<String>());
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_fields_are_the_username_then_the_password() {
        let entry = |name: &str| (ROLE_ENTRY, name.to_string());
        let password = (ROLE_PASSWORD_TEXT, "Password".to_string());
        assert_eq!(login_field(&[entry("Search"), entry("Email"), password.clone()]), Some(1));
        assert_eq!(login_field(&[password.clone(), entry("Code")]), Some(0));
        assert_eq!(login_field(&[entry("Search"), entry("E-Mail-Adresse")]), Some(1));
        assert_eq!(login_field(&[entry("Search"), entry("Verification code")]), Some(1));
        assert_eq!(login_field(&[entry("Search")]), None);
    }

    #[test]
    fn places_are_thousandths_of_the_window() {
        assert_eq!(middle((100, 40, 200, 20), (0, 0, 400, 1000)), Some((500, 50)));
        assert_eq!(middle((0, 1200, 200, 20), (0, 0, 400, 1000)), None, "scrolled out of view");
        assert_eq!(middle((0, 0, 0, 0), (0, 0, 0, 0)), None);
    }

    #[test]
    fn a_field_on_a_scaled_page_keeps_its_place() {
        // As Chrome reports them at twice the size: the page in pixels, the window in points.
        let (window, field) = ((0, 0, 1200, 640), (865, 1135, 640, 82));
        let shown = in_view(field, (0, 0, 2400, 1280), window).unwrap();
        assert_eq!(shown, (433, 568, 320, 41));
        assert_eq!(middle(shown, window), Some((494, 918)));
        // Below a tab strip, and on a screen that isn't scaled.
        assert_eq!(in_view((200, 260, 200, 40), (0, 160, 2400, 1120), (0, 80, 1200, 560)), Some((100, 130, 100, 20)));
        assert_eq!(in_view((10, 90, 100, 20), (0, 80, 1200, 560), (0, 80, 1200, 560)), Some((10, 90, 100, 20)));
        assert_eq!(in_view(field, (0, 0, 0, 0), window), None);
    }

    #[test]
    fn a_dialog_names_its_site_whole() {
        assert!(names_site("Scan this QR code with the camera on the device that has your passkey for github.com", "github.com"));
        assert!(names_site("Verwende „github.com“.", "github.com"));
        for other in ["Your passkey for notgithub.com", "Your passkey for github.com.evil.example", "Your passkey for gist.github.com", ""] {
            assert!(!names_site(other, "github.com"), "{other}");
        }
    }

    #[test]
    fn a_page_belongs_to_its_sites_passkeys() {
        assert!(belongs_to("github.com", "github.com") && belongs_to("gist.github.com", "github.com"));
        assert!(!belongs_to("notgithub.com", "github.com") && !belongs_to("github.com", "gist.github.com") && !belongs_to("github.com", ""));
    }

    #[test]
    fn windows_are_told_apart_by_title() {
        let title = "Amazon Sign-In - Google Chrome";
        assert!(shows_title("Amazon Sign-In - Google Chrome", title));
        assert!(shows_title("Amazon Sign-In - Google Chrome - Alex (work)", title));
        assert!(!shows_title("Authorize App - Google Chrome - Alex", title));
        assert!(!shows_title("Amazon Sign-In - Google Chrome2", title));
        assert!(!shows_title("Basecamp Log In", ""));
    }

    #[test]
    fn only_editable_elements_are_text_fields() {
        assert_eq!(field_of(ROLE_PASSWORD_TEXT, false), Some(Field::Password));
        assert_eq!(field_of(ROLE_ENTRY, true), Some(Field::Text));
        assert_eq!(field_of(ROLE_COMBO_BOX, true), Some(Field::Text));
        // A <select> is a combo box too, and a focused paragraph is text: neither takes a login.
        assert_eq!(field_of(ROLE_COMBO_BOX, false), None);
        assert_eq!(field_of(ROLE_TEXT, false), None);
        assert_eq!(field_of(ROLE_DOCUMENT_WEB, true), None);
    }
}
