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
    /// A browser that doesn't show its pages' fields: no tap can make `field` appear.
    pub unreadable: bool,
}

/// Reads the focused element of the app `pid`, or of the app in front when `pid` is 0 (the session
/// shows the whole screen).
pub fn read(pid: i32) -> Focus {
    let pid = if pid == 0 { crate::window::front_pid() } else { Some(pid) };
    let Some(pid) = pid else { return Focus::default() };
    let focus = crate::atspi::focus(pid);
    if focus.field.is_some() {
        return focus;
    }
    if should_look_for_login() && crate::atspi::focus_login_field(pid) {
        return crate::atspi::focus(pid);
    }
    let browser = crate::window::browsers().iter().any(|(_, browser)| *browser == pid);
    Focus { unreadable: browser && !crate::atspi::readable(pid), ..focus }
}

/// A few times per page and never again after: a human who clicked away from a field meant it.
fn should_look_for_login() -> bool {
    let Some(title) = crate::window::front_title() else { return false };
    let mut looked = LOOKED.lock().unwrap_or_else(PoisonError::into_inner);
    match looked.as_mut() {
        Some((seen, tries)) if *seen == title => {
            *tries += 1;
            *tries <= LOGIN_FIELD_TRIES
        }
        _ => {
            *looked = Some((title, 1));
            true
        }
    }
}
