//! What has keyboard focus in the target app, read through AT-SPI (see `atspi`). The kind of a field
//! is only ever what the app itself reports: never guess it from a window title.

use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};

/// Reads per page that look for its login field. Pages add their fields a moment after the title.
const LOGIN_FIELD_TRIES: u32 = 6;
/// The page last looked at, by window title, and how often.
static LOOKED: Mutex<Option<(String, u32)>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Field {
    Password,
    Text,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Focus {
    pub field: Option<Field>,
    pub site: Option<String>,
    /// The text field asks for a one-time code.
    pub code: bool,
    /// The middle of the field, in thousandths of its window: the phone keeps it in view.
    pub at: Option<(u16, u16)>,
    /// A browser that doesn't show its pages' fields: no tap can make `field` appear.
    pub unreadable: bool,
}

/// Reads the focused field of the app `pid` in `window`: browsers run all their windows in one
/// process, and the field another one last focused must never name its site here. When `window` is
/// 0 (the session shows the whole screen), the window in front. `_login_requested` matches the
/// macOS signature.
pub fn read_window(pid: i32, window: u32, _login_requested: bool) -> Focus {
    let (pid, title) = if window == 0 {
        match crate::window::front() {
            Some((front, title)) if pid == 0 || pid == front => (front, Some(title)),
            _ if pid != 0 => (pid, None),
            _ => return Focus::default(),
        }
    } else {
        (pid, crate::window::title_of(window))
    };
    let title = title.as_deref();
    let focus = crate::atspi::focus(pid, title);
    if focus.field.is_some() {
        return focus;
    }
    if title.is_some_and(should_look_for_login) && crate::atspi::focus_login_field(pid, title) {
        return crate::atspi::focus(pid, title);
    }
    let browser = crate::window::browsers().iter().any(|(_, browser)| *browser == pid);
    Focus { unreadable: browser && !crate::atspi::readable(pid), ..focus }
}

/// Whether the window shown asks for a passkey of `site`: its dialog names it, or its page belongs to
/// it. True if the window can't be read, since the phone names the site too.
pub fn window_asks_for(target: &crate::window::Target, site: &str) -> bool {
    let (pid, title) = match target.window_id {
        0 => match crate::window::front() {
            Some((pid, title)) => (pid, Some(title)),
            None => return false,
        },
        window => (target.pid, crate::window::title_of(window)),
    };
    // A page still loading, or a busy browser, can't be read for a moment. That is no yes: another
    // window's prompt would come up here. The next look decides.
    title.and_then(|title| crate::atspi::asks_for(pid, &title, site)).unwrap_or(false)
}

/// Only macOS tells an active app and the window on top apart.
pub fn is_active(_pid: i32) -> bool {
    true
}

/// A new session looks for its page's login field anew.
pub fn session_started() {
    *LOOKED.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

/// A few times per page and never again after: a human who clicked away from a field meant it.
fn should_look_for_login(title: &str) -> bool {
    let mut looked = LOOKED.lock().unwrap_or_else(PoisonError::into_inner);
    match looked.as_mut() {
        Some((seen, tries)) if seen == title => {
            *tries += 1;
            *tries <= LOGIN_FIELD_TRIES
        }
        _ => {
            *looked = Some((title.to_string(), 1));
            true
        }
    }
}
