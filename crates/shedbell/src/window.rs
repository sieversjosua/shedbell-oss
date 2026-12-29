//! Finding the target window, bringing it to the front, and tracking where it is on screen.

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::{Arc, Mutex};

use accessibility_sys::{
    AXUIElementCopyAttributeValue, AXUIElementCreateApplication, AXUIElementPerformAction, AXUIElementRef,
    AXUIElementSetAttributeValue,
};
use core_foundation::array::CFArray;
use core_foundation::base::{CFRelease, CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::CFDictionary;
use core_foundation::string::CFString;
use core_graphics::display::CGDisplay;
use screencapturekit::prelude::*;
use screencapturekit::shareable_content::SCShareableContentOptions;

/// A window chosen for a session, with what we need to find it again.
#[derive(Clone, Debug)]
pub struct Target {
    pub window_id: u32,
    pub pid: i32,
    pub app: String,
    pub title: String,
    /// Global display coordinates in points, origin top-left.
    pub frame: Rect,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

const AX_TIMEOUT_SECONDS: f32 = 1.0;
const WATCH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(2);
const MIN_WINDOW_WIDTH: f64 = 400.0;
const MIN_WINDOW_HEIGHT: f64 = 300.0;

/// `app` value that streams the whole main display instead of one window (dialogs included).
pub const SCREEN: &str = "Screen";

/// What a session captures.
pub enum Source {
    Window(SCWindow),
    Display(SCDisplay),
}

impl Source {
    /// The capture filter, and for windows the crop (display-local points).
    ///
    /// With a `region` (global points), a window is captured as that part of its display: all
    /// windows of all apps, as they appear on screen. Menus, `<select>` popups, autofill lists,
    /// password prompts and system sign-in dialogs are separate windows, often of other processes,
    /// and would be missing from a single-window capture. It costs about one display frame (~8 ms
    /// measured), so sessions use it only while such a window is up. Falls back to the bare window
    /// if the region isn't on exactly one display.
    pub fn filter(&self, region: Option<Rect>) -> Result<(SCContentFilter, Option<CGRect>), String> {
        let built = match self {
            Source::Window(w) => match region.and_then(region_on_display) {
                Some((display, crop)) => {
                    SCContentFilter::create().with_display(&display).with_excluding_windows(&[]).build().map(|f| (f, Some(crop)))
                }
                None => SCContentFilter::create().with_window(w).build().map(|f| (f, None)),
            },
            Source::Display(d) => {
                SCContentFilter::create().with_display(d).with_excluding_windows(&[]).build().map(|f| (f, None))
            }
        };
        built.map_err(|e| e.to_string())
    }
}

/// The display that fully contains `region`, and the region relative to that display.
fn region_on_display(region: Rect) -> Option<(SCDisplay, CGRect)> {
    let content = shown_content().ok()?;
    let display = content.displays().into_iter().find(|d| {
        let f = d.frame();
        region.x >= f.origin.x
            && region.y >= f.origin.y
            && region.x + region.width <= f.origin.x + f.size.width
            && region.y + region.height <= f.origin.y + f.size.height
    })?;
    let f = display.frame();
    let crop = CGRect::new(region.x - f.origin.x, region.y - f.origin.y, region.width, region.height);
    Some((display, crop))
}

/// Resolves a request's target to a capture source. `app == "Screen"` means the whole main display.
/// What the session should show, as chosen by a request or by the phone.
pub enum Choice<'a> {
    /// Resolve from the request's hints, preferring windows that recently appeared or changed.
    Hints { app: Option<&'a str>, title: Option<&'a str>, recent: &'a [u32] },
    Window(u32),
    Screen,
}

/// Resolves a choice to a capture source. `app == "Screen"` in the hints means the whole display.
pub fn resolve_source(choice: Choice<'_>) -> Result<(Source, Target), String> {
    let screen = match &choice {
        Choice::Screen => true,
        Choice::Hints { app, .. } => app.is_some_and(|a| a.eq_ignore_ascii_case(SCREEN)),
        Choice::Window(_) => false,
    };
    if screen {
        let content = shown_content()?;
        let display = content.displays().into_iter().next().ok_or("no display")?;
        let f = display.frame();
        let target = Target {
            window_id: 0,
            pid: 0,
            app: SCREEN.into(),
            title: String::new(),
            frame: Rect { x: f.origin.x, y: f.origin.y, width: f.size.width, height: f.size.height },
        };
        return Ok((Source::Display(display), target));
    }
    let window = match choice {
        Choice::Window(id) => real_windows()?
            .into_iter()
            .find(|w| w.window_id() == id)
            .ok_or("that window is gone")?,
        Choice::Hints { app, title, recent } => {
            let mut windows = real_windows()?;
            if let (Some(app), Some(title)) = (app, title)
                && select_tab(app, title, &windows)
            {
                windows = real_windows()?;
            }
            resolve(windows, app, title, recent)?
        }
        Choice::Screen => unreachable!("handled above"),
    };
    let target = describe(&window);
    Ok((Source::Window(window), target))
}

/// Capturable, user-facing windows: on screen, normal layer, at least 400 × 300 pt. Browsers also
/// own small untitled windows (bubbles, popovers) that must never win. Titled first, then front to back.
fn real_windows() -> Result<Vec<SCWindow>, String> {
    let content = shown_content()?;
    let order = window_order();
    let mut windows: Vec<SCWindow> = content
        .windows()
        .into_iter()
        .filter(|w| {
            let f = w.frame().size;
            w.is_on_screen() && w.window_layer() == 0 && f.width >= MIN_WINDOW_WIDTH && f.height >= MIN_WINDOW_HEIGHT
        })
        .collect();
    windows.sort_by_key(|w| {
        let untitled = w.title().unwrap_or_default().is_empty();
        (untitled, order.iter().position(|id| *id == w.window_id()).unwrap_or(usize::MAX))
    });
    Ok(windows)
}

/// All displays, and the windows on screen without those of the desktop itself. Several times as fast
/// as `shareable_content`: most windows a Mac has are hidden, and all get described one by one.
fn shown_content() -> Result<SCShareableContent, String> {
    content(SCShareableContentOptions::default().with_exclude_desktop_windows(true).with_on_screen_windows_only(true))
}

/// Every window, also hidden, minimized or on another Space.
fn shareable_content() -> Result<SCShareableContent, String> {
    content(SCShareableContentOptions::default())
}

/// ScreenCaptureKit content, but only once Screen Recording is granted: without the grant every
/// `SCShareableContent::get` puts the system permission prompt up again (the watcher polls).
fn content(options: SCShareableContentOptions) -> Result<SCShareableContent, String> {
    if !crate::status::permissions().screen_recording {
        return Err("Shedbell on the Mac isn't allowed to record the screen yet. On the Mac: Shedbell menu → Finish Setup → Screen Recording.".into());
    }
    options.get().map_err(|e| format!("{}: {e}", crate::session::NO_CAPTURE))
}

/// All on-screen windows, for diagnosing which process shows a dialog (local debug API).
pub fn list() -> Result<Vec<serde_json::Value>, String> {
    let content = shareable_content()?;
    Ok(content
        .windows()
        .into_iter()
        .filter(SCWindow::is_on_screen)
        .map(|w| {
            let t = describe(&w);
            serde_json::json!({
                "id": t.window_id, "pid": t.pid, "app": t.app, "title": t.title,
                "layer": w.window_layer(),
                "frame": [t.frame.x, t.frame.y, t.frame.width, t.frame.height],
            })
        })
        .collect())
}

/// A window the phone can switch to.
#[derive(serde::Serialize)]
pub struct WindowInfo {
    pub id: u32,
    pub app: String,
    pub title: String,
}

pub fn list_real() -> Result<Vec<WindowInfo>, String> {
    Ok(real_windows()?
        .iter()
        .map(|w| {
            let t = describe(w);
            WindowInfo { id: t.window_id, app: t.app, title: t.title }
        })
        .collect())
}

/// Finds the target window. Agents rarely know exact window titles (a browser window is named
/// after its tab) and sometimes not even the app (a login opens in the default browser), so:
/// app + title match, then a window that appeared or changed around the request (`recent`,
/// newest first, preferring the hinted app), then the app's frontmost window, then the frontmost.
/// `candidates` as `real_windows` lists them.
fn resolve(mut candidates: Vec<SCWindow>, app: Option<&str>, title: Option<&str>, recent: &[u32]) -> Result<SCWindow, String> {
    let owner = |w: &SCWindow| w.owning_application().map(|a| a.application_name()).unwrap_or_default();
    let app_matches = |w: &SCWindow| app.is_none_or(|a| owner(w).eq_ignore_ascii_case(a));
    let title_matches = |w: &SCWindow| {
        title.is_some_and(|t| w.title().unwrap_or_default().to_lowercase().contains(&t.to_lowercase()))
    };
    if let Some(i) = candidates.iter().position(|w| app_matches(w) && title_matches(w)) {
        return Ok(candidates.swap_remove(i));
    }
    let recent_rank = |w: &SCWindow| recent.iter().position(|id| *id == w.window_id());
    let pick_recent = |candidates: &[SCWindow], only_app: bool| {
        candidates
            .iter()
            .enumerate()
            .filter(|(_, w)| recent_rank(w).is_some() && (!only_app || app_matches(w)))
            .min_by_key(|(_, w)| recent_rank(w))
            .map(|(i, _)| i)
    };
    if let Some(i) = pick_recent(&candidates, true).or_else(|| pick_recent(&candidates, false)) {
        let window = candidates.swap_remove(i);
        println!(
            "[window] using recently opened/changed window \"{}\" ({}) for app={app:?} title={title:?}",
            window.title().unwrap_or_default(),
            owner(&window)
        );
        return Ok(window);
    }
    if app.is_some() {
        if let Some(i) = candidates.iter().position(app_matches) {
            let window = candidates.swap_remove(i);
            println!(
                "[window] no title match for {title:?}; using {}'s frontmost window \"{}\"",
                owner(&window),
                window.title().unwrap_or_default()
            );
            return Ok(window);
        }
    }
    let window = candidates.into_iter().next().ok_or("no capturable window on screen")?;
    if app.is_some() || title.is_some() {
        println!(
            "[window] no match for app={app:?} title={title:?}; using frontmost window \"{}\" ({})",
            window.title().unwrap_or_default(),
            owner(&window)
        );
    }
    Ok(window)
}

/// Remembers when each window appeared or last changed its title, so a session can prefer the
/// window an agent just opened (e.g. a sign-in page in the default browser).
pub struct WindowWatcher {
    seen: Mutex<HashMap<u32, Seen>>,
}

struct Seen {
    title: String,
    /// Wall-clock ms of the last appearance or title change; 0 if it predates the watcher.
    changed: u64,
}

impl WindowWatcher {
    /// A watcher that never polls, for tests that don't look at windows.
    #[cfg(test)]
    pub fn idle() -> Arc<Self> {
        Arc::new(Self { seen: Mutex::new(HashMap::new()) })
    }

    pub fn spawn() -> Arc<Self> {
        let watcher = Arc::new(Self { seen: Mutex::new(HashMap::new()) });
        let polling = watcher.clone();
        std::thread::spawn(move || {
            let (mut first, mut granted) = (true, false);
            loop {
                // Without the grant there are no titles, and every window would seem renamed once it comes.
                // Asked only until then: the answer takes far longer than the look itself.
                granted = granted || crate::status::permissions().screen_recording;
                if granted {
                    polling.update(&watched(shown_windows()), first);
                    first = false;
                }
                std::thread::sleep(WATCH_INTERVAL);
            }
        });
        watcher
    }

    fn update(&self, windows: &[Shown], initial: bool) {
        let now = crate::protocol::now_ms();
        let mut seen = self.seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let live: HashSet<u32> = windows.iter().map(|w| w.id).collect();
        seen.retain(|id, _| live.contains(id));
        for w in windows {
            match seen.get_mut(&w.id) {
                Some(entry) if entry.title != w.title => {
                    entry.title = w.title.clone();
                    entry.changed = now;
                }
                Some(_) => {}
                None => {
                    seen.insert(w.id, Seen { title: w.title.clone(), changed: if initial { 0 } else { now } });
                }
            }
        }
    }

    /// Windows that appeared or changed title at or after `since_ms`, newest first.
    pub fn changed_since(&self, since_ms: u64) -> Vec<u32> {
        let seen = self.seen.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut recent: Vec<(u32, u64)> =
            seen.iter().filter(|(_, s)| s.changed >= since_ms && s.changed > 0).map(|(id, s)| (*id, s.changed)).collect();
        recent.sort_by(|a, b| b.1.cmp(&a.1));
        recent.into_iter().map(|(id, _)| id).collect()
    }
}

pub fn describe(window: &SCWindow) -> Target {
    let f = window.frame();
    let app = window.owning_application();
    Target {
        window_id: window.window_id(),
        pid: app.as_ref().map_or(0, |a| a.process_id()),
        app: app.map(|a| a.application_name()).unwrap_or_default(),
        title: window.title().unwrap_or_default(),
        frame: Rect { x: f.origin.x, y: f.origin.y, width: f.size.width, height: f.size.height },
    }
}

/// Current frame of a window by id, if it still exists.
pub fn current_frame(window_id: u32) -> Option<Rect> {
    let content = shareable_content().ok()?;
    let window = content.windows().into_iter().find(|w| w.window_id() == window_id)?;
    Some(describe(&window).frame)
}

/// Pixels per point of the main display (2.0 on Retina).
pub fn backing_scale() -> f64 {
    let display = CGDisplay::main();
    let points = display.bounds().size.width;
    if points <= 0.0 { 1.0 } else { display.pixels_wide() as f64 / points }
}

/// Makes the target's app frontmost and raises the window. Covered windows are throttled by
/// macOS, so a session must not stream a window that sits behind others.
pub fn raise(target: &Target) -> Result<(), String> {
    // SAFETY: AX calls on an application element we own and release; returned CF objects follow the
    // create rule and are wrapped accordingly.
    unsafe {
        let app = AXUIElementCreateApplication(target.pid);
        if app.is_null() {
            return Err("no accessibility element for app".into());
        }
        // A busy or hung app must not block us for the default ~6 s.
        accessibility_sys::AXUIElementSetMessagingTimeout(app, AX_TIMEOUT_SECONDS);
        let frontmost = CFString::new("AXFrontmost");
        AXUIElementSetAttributeValue(
            app,
            frontmost.as_concrete_TypeRef(),
            CFBoolean::true_value().as_CFTypeRef(),
        );
        let raised = find_ax_window(app, &target.title, target.frame).map(|window| {
            let raise = CFString::new("AXRaise");
            let status = AXUIElementPerformAction(window.as_CFTypeRef() as AXUIElementRef, raise.as_concrete_TypeRef());
            status == 0
        });
        CFRelease(app as CFTypeRef);
        match raised {
            Some(true) => Ok(()),
            Some(false) => Err("AXRaise failed (is Accessibility granted?)".into()),
            None => Err(format!("window \"{}\" not found via Accessibility", target.title)),
        }
    }
}

/// Browsers keep many pages as tabs of one window, and another agent may have brought its own tab to
/// the front since the request was made. Selects the tab of `app` whose title contains `title` (a tab
/// button press, like a click), so the window shows the page the request is about. Nothing happens
/// when a window already shows a matching page or no tab matches. Returns whether it asked the app:
/// that takes a while, so `windows` may be out of date by then.
fn select_tab(app: &str, title: &str, windows: &[SCWindow]) -> bool {
    let wanted = title.to_lowercase();
    let mut pids: Vec<i32> = Vec::new();
    for window in windows {
        let Some(owner) = window.owning_application().filter(|a| a.application_name().eq_ignore_ascii_case(app)) else { continue };
        if window.title().unwrap_or_default().to_lowercase().contains(&wanted) {
            return false;
        }
        if !pids.contains(&owner.process_id()) {
            pids.push(owner.process_id());
        }
    }
    for &pid in &pids {
        // SAFETY: AX calls on an application element we own; returned CF objects are +1 and wrapped.
        unsafe {
            let app_element = AXUIElementCreateApplication(pid);
            if app_element.is_null() {
                continue;
            }
            let app_element = CFType::wrap_under_create_rule(app_element as CFTypeRef);
            let app_ref = app_element.as_CFTypeRef() as AXUIElementRef;
            accessibility_sys::AXUIElementSetMessagingTimeout(app_ref, AX_TIMEOUT_SECONDS);
            let mut tabs = Vec::new();
            for window in ax_children(app_ref, "AXWindows") {
                collect_tabs(window, 0, &mut tabs);
            }
            // The page title first ("Amazon …" over "Sign in – Amazon"), then the newest (rightmost) tab.
            let pick = tabs
                .iter()
                .enumerate()
                .filter(|(_, (t, _))| t.contains(&wanted))
                .max_by_key(|(i, (t, _))| (t.starts_with(&wanted), *i))
                .map(|(_, (t, tab))| (t.clone(), tab.clone()));
            let Some((tab_title, tab)) = pick else { continue };
            let press = CFString::new("AXPress");
            if AXUIElementPerformAction(tab.as_CFTypeRef() as AXUIElementRef, press.as_concrete_TypeRef()) == 0 {
                println!("[window] selected tab \"{}\" for title {title:?}", tab_title.chars().take(60).collect::<String>());
                // The window takes on the tab's title a moment later.
                std::thread::sleep(std::time::Duration::from_millis(250));
                return true;
            }
        }
    }
    !pids.is_empty()
}

/// Tab buttons (title lowercased, element) under `element`, skipping web content.
unsafe fn collect_tabs(element: CFType, depth: usize, out: &mut Vec<(String, CFType)>) {
    const MAX_DEPTH: usize = 12;
    let raw = element.as_CFTypeRef() as AXUIElementRef;
    // SAFETY: `raw` is a live AX element owned by `element`.
    let role = unsafe { ax_string(raw, "AXRole") }.unwrap_or_default();
    match role.as_str() {
        "AXWebArea" => return,
        "AXRadioButton" if unsafe { ax_string(raw, "AXSubrole") }.as_deref() == Some("AXTabButton") => {
            let title = unsafe { ax_string(raw, "AXTitle") }.unwrap_or_default().to_lowercase();
            out.push((title, element));
            return;
        }
        _ => {}
    }
    if depth >= MAX_DEPTH {
        return;
    }
    for child in unsafe { ax_children(raw, "AXChildren") } {
        unsafe { collect_tabs(child, depth + 1, out) };
    }
}

/// An AX array attribute (`AXWindows`, `AXChildren`) as owned elements.
unsafe fn ax_children(element: AXUIElementRef, attribute: &str) -> Vec<CFType> {
    let attr = CFString::new(attribute);
    let mut value: CFTypeRef = std::ptr::null();
    // SAFETY: valid element; on success `value` is a +1 CFArray.
    if unsafe { AXUIElementCopyAttributeValue(element, attr.as_concrete_TypeRef(), &mut value) } != 0 || value.is_null() {
        return Vec::new();
    }
    let value = unsafe { CFType::wrap_under_create_rule(value) };
    if !value.instance_of::<CFArray<CFType>>() {
        return Vec::new();
    }
    let array: CFArray<CFType> = unsafe { CFArray::wrap_under_get_rule(value.as_CFTypeRef() as _) };
    array.iter().map(|item| item.clone()).collect()
}

/// The app's AX window for `target`: by title, else by frame (within 2 pt), else (untitled
/// target) the first window. Chrome profiles and tab titles make title-only matching unreliable.
unsafe fn find_ax_window(app: AXUIElementRef, title: &str, frame: Rect) -> Option<CFType> {
    let windows_attr = CFString::new("AXWindows");
    let mut value: CFTypeRef = std::ptr::null();
    // SAFETY: valid element and attribute; on success `value` is a +1 CFArray of AXUIElements.
    let status = unsafe { AXUIElementCopyAttributeValue(app, windows_attr.as_concrete_TypeRef(), &mut value) };
    if status != 0 || value.is_null() {
        return None;
    }
    let windows: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(value as _) };
    let mut first = None;
    let mut by_frame = None;
    for window in windows.iter() {
        let window: CFType = window.clone();
        let element = window.as_CFTypeRef() as AXUIElementRef;
        first.get_or_insert_with(|| window.clone());
        // SAFETY: valid AX element.
        if unsafe { ax_string(element, "AXTitle") }.is_some_and(|t| t == title) && !title.is_empty() {
            return Some(window);
        }
        // SAFETY: as above.
        if by_frame.is_none() && unsafe { ax_frame(element) }.is_some_and(|f| !crate::session::moved_rect(f, frame)) {
            by_frame = Some(window.clone());
        }
    }
    by_frame.or(if title.is_empty() { first } else { None })
}

unsafe fn ax_string(element: AXUIElementRef, attribute: &str) -> Option<String> {
    let attr = CFString::new(attribute);
    let mut value: CFTypeRef = std::ptr::null();
    // SAFETY: valid element; on success `value` is +1.
    let ok = unsafe { AXUIElementCopyAttributeValue(element, attr.as_concrete_TypeRef(), &mut value) };
    if ok != 0 || value.is_null() {
        return None;
    }
    let value = unsafe { CFType::wrap_under_create_rule(value) };
    value.downcast::<CFString>().map(|s| s.to_string())
}

/// AXPosition + AXSize of a window, in global points (top-left origin).
unsafe fn ax_frame(element: AXUIElementRef) -> Option<Rect> {
    use accessibility_sys::{AXValueGetValue, kAXValueTypeCGPoint, kAXValueTypeCGSize};
    let read = |attribute: &str, kind: u32, out: *mut c_void| -> bool {
        let attr = CFString::new(attribute);
        let mut value: CFTypeRef = std::ptr::null();
        // SAFETY: valid element; `value` is a +1 AXValue on success, released by the wrapper.
        unsafe {
            if AXUIElementCopyAttributeValue(element, attr.as_concrete_TypeRef(), &mut value) != 0 || value.is_null() {
                return false;
            }
            let wrapped = CFType::wrap_under_create_rule(value);
            AXValueGetValue(wrapped.as_CFTypeRef() as _, kind, out)
        }
    };
    let mut origin = core_graphics::geometry::CGPoint::new(0.0, 0.0);
    let mut size = core_graphics::geometry::CGSize::new(0.0, 0.0);
    let ok = read("AXPosition", kAXValueTypeCGPoint, (&raw mut origin).cast())
        && read("AXSize", kAXValueTypeCGSize, (&raw mut size).cast());
    ok.then_some(Rect { x: origin.x, y: origin.y, width: size.width, height: size.height })
}

/// One on-screen window, as the window server reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    id: u32,
    pid: i32,
    owner: String,
    /// Empty without the Screen Recording grant.
    title: String,
    layer: i64,
    alpha: f64,
    frame: Rect,
}

/// On-screen windows, front to back.
fn shown_windows() -> Vec<Shown> {
    use core_foundation::number::CFNumber;
    use core_graphics::window::{copy_window_info, kCGNullWindowID, kCGWindowListOptionOnScreenOnly};
    let Some(info) = copy_window_info(kCGWindowListOptionOnScreenOnly, kCGNullWindowID) else { return Vec::new() };
    let key = |k: &str| CFString::new(k);
    let number = |d: &CFDictionary<CFString, CFType>, k: &str| {
        d.find(&key(k)).and_then(|v| v.downcast::<CFNumber>()).and_then(|n| n.to_f64())
    };
    let text = |d: &CFDictionary<CFString, CFType>, k: &str| {
        d.find(&key(k)).and_then(|v| v.downcast::<CFString>()).map(|s| s.to_string()).unwrap_or_default()
    };
    info.get_all_values()
        .into_iter()
        .filter_map(|raw| {
            // SAFETY: CGWindowListCopyWindowInfo returns an array of CFDictionary.
            let dict: CFDictionary<CFString, CFType> =
                unsafe { CFDictionary::wrap_under_get_rule(raw as *const c_void as _) };
            let bounds = dict.find(&key("kCGWindowBounds")).and_then(|v| v.downcast::<CFDictionary>())?;
            // SAFETY: kCGWindowBounds is a CFDictionary of CFNumbers (X, Y, Width, Height).
            let bounds: CFDictionary<CFString, CFType> =
                unsafe { CFDictionary::wrap_under_get_rule(bounds.as_concrete_TypeRef()) };
            Some(Shown {
                id: number(&dict, "kCGWindowNumber")? as u32,
                pid: number(&dict, "kCGWindowOwnerPID")? as i32,
                owner: text(&dict, "kCGWindowOwnerName"),
                title: text(&dict, "kCGWindowName"),
                layer: number(&dict, "kCGWindowLayer").unwrap_or(0.0) as i64,
                alpha: number(&dict, "kCGWindowAlpha").unwrap_or(1.0),
                frame: Rect {
                    x: number(&bounds, "X")?,
                    y: number(&bounds, "Y")?,
                    width: number(&bounds, "Width")?,
                    height: number(&bounds, "Height")?,
                },
            })
        })
        .collect()
}

/// The windows `real_windows` offers for a session, from the window server's own list. The watcher
/// looks every two seconds for as long as the daemon runs, and `SCShareableContent` has other
/// processes describe every window, app and display each time.
fn watched(mut windows: Vec<Shown>) -> Vec<Shown> {
    windows.retain(|w| w.layer == 0 && w.frame.width >= MIN_WINDOW_WIDTH && w.frame.height >= MIN_WINDOW_HEIGHT);
    windows
}

/// Windows that float over everything all the time (menu bar, Dock, dictation and agent overlays).
/// Taken when a session starts: they must not count as popups for its whole life.
pub fn resident_overlays() -> HashSet<u32> {
    shown_windows().into_iter().filter(|w| w.layer != 0).map(|w| w.id).collect()
}

/// What is shown above `target` right now that the human needs to see: menus, autofill lists,
/// password prompts, system sign-in dialogs, of any process.
pub fn popups(target: &Target, overlays: &HashSet<u32>) -> Vec<Popup> {
    if target.window_id == 0 {
        return Vec::new();
    }
    popups_in(&shown_windows(), target, overlays, i32::try_from(std::process::id()).unwrap_or(0))
}

/// Whether another app shows a dialog over `target`, such as a password prompt. The human sees it and
/// types into it: raising `target` would take the keyboard away, and the rest of a password would go
/// to the page.
pub fn dialog_over(target: &Target, overlays: &HashSet<u32>) -> bool {
    dialog_in(shown_windows(), target, overlays, i32::try_from(std::process::id()).unwrap_or(0))
}

fn dialog_in(mut windows: Vec<Shown>, target: &Target, overlays: &HashSet<u32>, own_pid: i32) -> bool {
    /// `kCGCursorWindowLevel`: the mouse pointer is a window too, a new one with each shape.
    const POINTER: i64 = i32::MAX as i64 - 17;
    windows.retain(|w| w.id == target.window_id || (w.pid != target.pid && w.layer != POINTER));
    !popups_in(&windows, target, overlays, own_pid).is_empty()
}

/// A popup over the target, for the session's capture region and log.
#[derive(Clone, Debug, PartialEq)]
pub struct Popup {
    pub owner: String,
    pub frame: Rect,
}

fn popups_in(windows: &[Shown], target: &Target, overlays: &HashSet<u32>, own_pid: i32) -> Vec<Popup> {
    let t = target.frame;
    windows
        .iter()
        // Front to back: whatever follows the target is behind it.
        .take_while(|w| w.id != target.window_id)
        .filter(|w| {
            let f = w.frame;
            if overlays.contains(&w.id) || w.pid == own_pid || w.alpha < 0.01 {
                return false;
            }
            let overlaps = f.x < t.x + t.width && f.x + f.width > t.x && f.y < t.y + t.height && f.y + f.height > t.y;
            // The menu bar's extras come and go at the top edge of the screen.
            let menu_bar = w.layer > 0 && f.y <= 0.0 && f.height <= 40.0;
            // Above the normal layer anything counts; on it, browsers keep tiny helper windows.
            let big_enough = if w.layer > 0 { f.width >= 8.0 && f.height >= 8.0 } else { f.width >= 80.0 && f.height >= 30.0 };
            // Another normal window covering most of the target is another task, not a popup. A
            // sheet of the target's own app stays: it sits inside the target and blocks it.
            let inside = f.x >= t.x && f.y >= t.y && f.x + f.width <= t.x + t.width && f.y + f.height <= t.y + t.height;
            let sheet = w.pid == target.pid && inside;
            let covers = w.layer == 0 && !sheet && f.width * f.height >= 0.6 * t.width * t.height;
            overlaps && big_enough && !menu_bar && !covers
        })
        .map(|w| Popup { owner: w.owner.clone(), frame: w.frame })
        .collect()
}

/// The region showing `frame` and `popups` in full: autofill lists and dialogs can stick out of a
/// small window, and a popup that is cut off is no use.
pub fn region_around(frame: Rect, popups: &[Popup]) -> Rect {
    popups.iter().fold(frame, |r, p| {
        let (x, y) = (r.x.min(p.frame.x), r.y.min(p.frame.y));
        Rect {
            x,
            y,
            width: (r.x + r.width).max(p.frame.x + p.frame.width) - x,
            height: (r.y + r.height).max(p.frame.y + p.frame.height) - y,
        }
    })
}

/// Whether the window `window_id` of the app `pid` is the frontmost normal window on screen.
///
/// While a window is captured, a tiny helper of its own app (observed at 66 × 20 pt) lies above it on
/// layer zero. Only ignore such windows from the app itself. Another app or a second window of the
/// same one is really in front, and must also invalidate the phone's approval of a login.
pub fn is_front(pid: i32, window_id: u32) -> bool {
    in_front(&shown_windows(), pid, window_id)
}

fn in_front(windows: &[Shown], pid: i32, window_id: u32) -> bool {
    windows.iter()
        .filter(|w| w.layer == 0)
        .find(|w| !(w.pid == pid && w.frame.width < 80.0 && w.frame.height < 30.0))
        .is_some_and(|w| w.pid == pid && w.id == window_id)
}

/// Ids of normal-layer windows, front to back.
fn window_order() -> Vec<u32> {
    use core_foundation::number::CFNumber;
    use core_graphics::window::{
        copy_window_info, kCGNullWindowID, kCGWindowListExcludeDesktopElements,
        kCGWindowListOptionOnScreenOnly,
    };
    let Some(info) = copy_window_info(
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
        kCGNullWindowID,
    ) else {
        return Vec::new();
    };
    let mut ids = Vec::new();
    let layer_key = CFString::new("kCGWindowLayer");
    let number_key = CFString::new("kCGWindowNumber");
    for raw in info.get_all_values() {
        // SAFETY: CGWindowListCopyWindowInfo returns an array of CFDictionary.
        let dict: CFDictionary<CFString, CFType> =
            unsafe { CFDictionary::wrap_under_get_rule(raw as *const c_void as _) };
        let number = |key: &CFString| {
            dict.find(key)
                .and_then(|v| v.downcast::<CFNumber>())
                .and_then(|n| n.to_i64())
        };
        if number(&layer_key) == Some(0) {
            ids.extend(number(&number_key).map(|n| n as u32));
        }
    }
    ids
}

/// Held for a session's life. Only Linux changes windows for a session (linux/window.rs).
pub struct SessionLease;

impl SessionLease {
    pub fn new() -> Self {
        Self
    }
}

/// The phone's free screen area: only Linux can shape windows for it so far.
pub fn prefer_viewport(_width: f64, _height: f64, _density: Option<f64>) {}

/// Something the human should know when a session starts on `target`.
pub fn session_hint(_target: &Target) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const TARGET: Target = Target {
        window_id: 100,
        pid: 7,
        app: String::new(),
        title: String::new(),
        frame: Rect { x: 100.0, y: 100.0, width: 1000.0, height: 800.0 },
    };

    fn window(id: u32, pid: i32, layer: i64, frame: (f64, f64, f64, f64)) -> Shown {
        let (x, y, width, height) = frame;
        Shown { id, pid, owner: format!("app{pid}"), title: format!("window {id}"), layer, alpha: 1.0, frame: Rect { x, y, width, height } }
    }

    fn found(windows: &[Shown], overlays: &[u32]) -> Vec<u32> {
        let overlays = overlays.iter().copied().collect();
        popups_in(windows, &TARGET, &overlays, 1)
            .iter()
            .filter_map(|p| windows.iter().find(|w| w.frame == p.frame).map(|w| w.id))
            .collect()
    }

    #[test]
    fn only_a_tiny_helper_of_the_same_app_can_cover_the_front_window() {
        let target = window(100, 7, 0, (0.0, 39.0, 2056.0, 1223.0));
        let helper = window(1, 7, 0, (10.0, 50.0, 66.0, 20.0));
        let foreign = window(2, 8, 0, (10.0, 50.0, 66.0, 20.0));
        let other_tab_window = window(3, 7, 0, (0.0, 39.0, 2056.0, 1223.0));
        assert!(in_front(&[helper.clone(), target.clone()], 7, 100));
        assert!(!in_front(std::slice::from_ref(&helper), 7, 100));
        assert!(!in_front(&[foreign, target.clone()], 7, 100));
        assert!(!in_front(&[helper, other_tab_window, target], 7, 100));
    }

    #[test]
    fn the_watcher_reports_new_and_renamed_windows_newest_first() {
        let watcher = WindowWatcher::idle();
        let big = (0.0, 0.0, 800.0, 600.0);
        let (old, mut page) = (window(1, 7, 0, big), window(2, 7, 0, big));
        let small_or_floating = [window(3, 7, 0, (0.0, 0.0, 300.0, 200.0)), window(4, 7, 3, big)];
        let list = |shown: &[Shown]| watched([shown, &small_or_floating].concat());
        watcher.update(&list(&[old.clone(), page.clone()]), true);
        assert_eq!(watcher.changed_since(0), Vec::<u32>::new(), "there before the watcher");
        page.title = "Sign in".into();
        watcher.update(&list(&[old.clone(), page.clone()]), false);
        assert_eq!(watcher.changed_since(0), [2]);
        std::thread::sleep(std::time::Duration::from_millis(5));
        watcher.update(&list(&[old.clone(), page, window(5, 8, 0, big)]), false);
        assert_eq!(watcher.changed_since(0), [5, 2]);
        watcher.update(&list(&[old]), false);
        assert_eq!(watcher.changed_since(0), Vec::<u32>::new(), "closed windows are forgotten");
    }

    /// Needs the Screen Recording grant and windows that hold still: `cargo test -p shedbell -- --ignored window_server`.
    #[test]
    #[ignore = "looks at this Mac's real windows"]
    fn the_window_server_and_screencapturekit_list_the_same_windows() {
        let sorted = |mut v: Vec<(u32, String)>| { v.sort(); v };
        let ours = sorted(watched(shown_windows()).into_iter().map(|w| (w.id, w.title)).collect());
        let kit = real_windows().unwrap().iter().map(|w| (w.window_id(), w.title().unwrap_or_default())).collect();
        assert_eq!(ours, sorted(kit));
    }

    #[test]
    fn popups_of_other_processes_count() {
        let auth_dialog = window(1, 50, 1500, (400.0, 300.0, 300.0, 200.0));
        let autofill = window(2, 60, 3, (300.0, 400.0, 390.0, 207.0));
        let list = [auth_dialog, autofill, window(100, 7, 0, (100.0, 100.0, 1000.0, 800.0))];
        assert_eq!(found(&list, &[]), [1, 2]);
    }

    #[test]
    fn a_dialog_of_another_app_keeps_the_keyboard() {
        let dialog = |over: Shown, overlays: &[u32]| {
            let target = window(100, 7, 0, (100.0, 100.0, 1000.0, 800.0));
            dialog_in(vec![over, target], &TARGET, &overlays.iter().copied().collect(), 1)
        };
        let prompt = window(1, 50, 1500, (400.0, 300.0, 300.0, 200.0));
        assert!(dialog(prompt.clone(), &[]));
        assert!(!dialog(prompt, &[1]), "there all along, and not shown on the phone");
        assert!(!dialog(window(2, 7, 101, (400.0, 300.0, 300.0, 200.0)), &[]), "its own menu");
        assert!(!dialog(window(3, 60, 2_147_483_630, (400.0, 300.0, 28.0, 40.0)), &[]), "the mouse pointer");
        assert!(!dialog(window(4, 60, 1500, (1200.0, 300.0, 300.0, 200.0)), &[]), "beside the window");
    }

    #[test]
    fn windows_behind_the_target_and_big_windows_in_front_do_not() {
        let target = window(100, 7, 0, (100.0, 100.0, 1000.0, 800.0));
        let behind = window(3, 7, 0, (120.0, 120.0, 300.0, 300.0));
        assert_eq!(found(&[target.clone(), behind], &[]), Vec::<u32>::new());
        let other_task = window(4, 8, 0, (90.0, 90.0, 1100.0, 900.0));
        let same_app_window = window(5, 7, 0, (160.0, 39.0, 1100.0, 900.0));
        assert_eq!(found(&[other_task, same_app_window, target], &[]), Vec::<u32>::new());
    }

    #[test]
    fn resident_overlays_menu_bar_and_invisible_windows_do_not() {
        let target = window(100, 7, 0, (100.0, 100.0, 1000.0, 800.0));
        let dictation = window(6, 9, 1000, (500.0, 500.0, 512.0, 614.0));
        let extra = window(8, 9, 25, (500.0, 0.0, 38.0, 39.0));
        let mut hidden = window(9, 9, 3, (500.0, 500.0, 400.0, 159.0));
        hidden.alpha = 0.0;
        let own = window(10, 1, 3, (500.0, 500.0, 200.0, 100.0));
        assert_eq!(found(&[dictation, extra, hidden, own, target], &[6]), Vec::<u32>::new());
    }

    #[test]
    fn a_sheet_of_the_target_counts_even_when_large() {
        let sheet = window(11, 7, 0, (150.0, 110.0, 950.0, 780.0));
        assert_eq!(found(&[sheet, window(100, 7, 0, (100.0, 100.0, 1000.0, 800.0))], &[]), [11]);
    }

    #[test]
    fn the_region_grows_to_popups_that_stick_out() {
        let popup = Popup { owner: String::new(), frame: Rect { x: 900.0, y: 700.0, width: 400.0, height: 300.0 } };
        let region = region_around(TARGET.frame, std::slice::from_ref(&popup));
        assert_eq!(region, Rect { x: 100.0, y: 100.0, width: 1200.0, height: 900.0 });
        assert_eq!(region_around(TARGET.frame, &[]), TARGET.frame);
    }
}
