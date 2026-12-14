//! Wire types from docs/protocol.md.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pending,
    Resolved,
    Declined,
    Cancelled,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub id: String,
    // Served only on the owner-only approval endpoint. Never in the journal, list, wait or push.
    #[serde(skip)]
    pub approval: Option<std::sync::Arc<crate::approval::Approval>>,
    pub status: Status,
    pub reason: String,
    /// Offer browser sign-in even before the user selects a field. Never authorizes a fill.
    #[serde(default)]
    pub login: bool,
    pub app: Option<String>,
    pub title: Option<String>,
    pub agent: Option<String>,
    pub created_at: u64,
    pub updated_at: u64,
    pub note: Option<String>,
    /// If set, the agent asked for a short answer (e.g. "the one-time code shown on the page").
    #[serde(default)]
    pub ask: Option<String>,
    /// The human's answer to `ask`.
    #[serde(default)]
    pub answer: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct CreateRequest {
    pub reason: String,
    /// Offer browser sign-in even before the user selects a field. Never authorizes a fill.
    #[serde(default)]
    pub login: bool,
    pub app: Option<String>,
    pub title: Option<String>,
    pub agent: Option<String>,
    #[serde(default)]
    pub ask: Option<String>,
    /// Skip the push (self-tests, scripted checks). Local API only.
    #[serde(default)]
    pub silent: bool,
}

/// Body of resolve / decline.
#[derive(Debug, Default, Deserialize)]
pub struct Finish {
    pub note: Option<String>,
    pub answer: Option<String>,
}

/// Body of `/target`: which window (or the whole screen) a running session should show.
#[derive(Debug, Deserialize)]
pub struct TargetChoice {
    pub window: Option<u32>,
    #[serde(default)]
    pub screen: bool,
}

/// A phone registered for pushes (`POST /v1/devices`). The app sends both identifiers; relay mode
/// uses the handle, direct mode the raw token. Entries saved before relay mode have only a token.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Device {
    /// Opaque handle from the push relay; only the relay can turn it into a token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_handle: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apns_token: Option<String>,
    pub environment: ApnsEnvironment,
    pub name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ApnsEnvironment {
    Development,
    Production,
}

/// Messages on the `input` data channel.
#[derive(Debug, Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
pub enum InputMessage {
    Pointer {
        phase: PointerPhase,
        x: f64,
        y: f64,
        #[serde(default)]
        button: Button,
    },
    Scroll {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
        /// Trackpad gesture phase; absent = a plain continuous scroll step.
        #[serde(default)]
        phase: Option<ScrollPhase>,
    },
    Text { s: String },
    Paste { s: String },
    /// A saved login from the phone: typed only if the focused field on the shed is of `field`'s
    /// kind, so a password never lands in a visible field.
    Fill { s: String, field: crate::focus::Field },
    /// A whole saved login: into a password field goes `s`; into a username field goes `user`,
    /// then Tab, then `s` if the next field is a password field. Answered with `filled`.
    Login {
        user: String,
        s: String,
        #[cfg(target_os = "macos")]
        target: Option<crate::focus::AutofillTarget>,
    },
    #[cfg(target_os = "macos")]
    OnePassword { target: crate::focus::AutofillTarget },
    Key { k: Key, #[serde(default)] mods: Vec<Modifier> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PointerPhase {
    Down,
    Move,
    Up,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScrollPhase {
    Began,
    Changed,
    Ended,
    MomentumBegan,
    Momentum,
    MomentumEnded,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Button {
    #[default]
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Key {
    Enter,
    Backspace,
    Tab,
    Escape,
    Left,
    Right,
    Up,
    Down,
    /// Letter keys for shortcuts (`{"k": "c", "mods": ["cmd"]}` copies on the shed).
    A,
    C,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Modifier {
    Cmd,
    Shift,
    Alt,
    Ctrl,
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
