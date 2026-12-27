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

/// Who opened a request: an agent that needs a human, or the human connecting on their own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Agent,
    /// `POST /v1/remote`: the owner's phone wants the screen. No agent waits for it.
    Remote,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub id: String,
    // Served only on the owner-only approval endpoint. Never in the journal, list, wait or push.
    #[serde(skip)]
    pub approval: Option<std::sync::Arc<crate::approval::Approval>>,
    // Sudo with Face ID: served only on `/v1/requests/{id}/sudo`, never journaled.
    #[serde(skip)]
    pub sudo: Option<std::sync::Arc<crate::sudo::Ask>>,
    /// Journals from before remote sessions have no kind: those are agent requests.
    #[serde(default)]
    pub kind: Kind,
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
    /// Delivery, so agents learn whether the human was reached (docs/protocol.md, "Phone contact
    /// and delivery"): last successful push (ms)…
    #[serde(default)]
    pub pushed_at: Option<u64>,
    /// …why the last push failed (cleared by a successful one)…
    #[serde(default)]
    pub push_error: Option<String>,
    /// …when a phone last fetched it while pending…
    #[serde(default)]
    pub seen_at: Option<u64>,
    /// …and when a phone last started a live session on it.
    #[serde(default)]
    pub session_at: Option<u64>,
    /// How long after `created_at` the step stays useful, if the agent said so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in_s: Option<u64>,
    /// When an agent last started waiting for the outcome.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waited_at: Option<u64>,
    /// Closed (`cancelled`) because its time ran out, not because the agent withdrew it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub expired: bool,
    /// An app fetched it by itself, which they do once the human opened it. (`seen_at` also counts
    /// lists, which apps poll with nobody looking.)
    #[serde(skip)]
    pub opened: bool,
    /// The phones were told to take its notification away.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub taken_back: bool,
    /// The screen is locked right now, so no window can be opened for it from the phone. Only in
    /// answers (`api::with_screen`), never in the journal: it may have changed a moment later.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub screen_locked: bool,
}

/// An agent that hasn't asked for this long has moved on. Half a day: a request from the evening is
/// still there in the morning.
pub const DEFAULT_LIFETIME_S: u64 = 12 * 60 * 60;
/// What an agent may choose itself.
pub const LIFETIME_S: std::ops::RangeInclusive<u64> = 60..=3 * 24 * 60 * 60;

impl Request {
    /// A 1Password approval or a sudo command: its own screen on the phone, never a window.
    pub fn dedicated(&self) -> bool {
        self.approval.is_some() || self.sudo.is_some()
    }

    /// When it ends by itself. Every wait renews the default; a time the agent chose stands, since
    /// waiting doesn't keep a sign-in code valid.
    pub fn expires_at(&self) -> u64 {
        match self.expires_in_s {
            Some(seconds) => self.created_at + seconds * 1000,
            None => self.waited_at.unwrap_or(0).max(self.created_at) + DEFAULT_LIFETIME_S * 1000,
        }
    }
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
    /// Withdraw it by itself after this many seconds, e.g. as long as a sign-in code is valid.
    #[serde(default)]
    pub expires_in_s: Option<u64>,
    /// Skip the push (self-tests, scripted checks). Local API only.
    #[serde(default)]
    pub silent: bool,
}

/// Body of `POST /v1/remote`. Without `app` the session shows the whole screen.
#[derive(Debug, Default, Deserialize)]
pub struct RemoteStart {
    pub app: Option<String>,
    pub title: Option<String>,
    /// The phone's name, shown where agents' names go.
    pub device: Option<String>,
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
    /// This app can answer passkey prompts as a security key (docs/protocol.md, "Passkeys").
    Passkeys,
    Passkey(#[cfg_attr(not(target_os = "linux"), allow(dead_code))] PasskeyAnswer),
    /// The human left: end the session now rather than wait for the phone to come back.
    Bye,
}

/// The iPhone's answer to a passkey question; binary fields are base64. Only the `id`: no passkey.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PasskeyAnswer {
    pub id: u64,
    pub credential: Option<String>,
    pub auth_data: Option<String>,
    pub signature: Option<String>,
    pub user: Option<String>,
    /// The account already has a passkey on this iPhone.
    pub excluded: bool,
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

/// A key for `{"t": "key"}`: a named key, `f1`..`f12`, or one character key for shortcuts
/// (`{"k": "c", "mods": ["cmd"]}` copies on the shed). Anything else fails to deserialize.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Enter,
    Backspace,
    Tab,
    Escape,
    Left,
    Right,
    Up,
    Down,
    Space,
    /// Forward delete (⌦).
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    /// Function key 1..=12.
    F(u8),
    /// A letter (always lowercase), digit, or one of [`PUNCTUATION_KEYS`].
    Char(char),
}

/// Punctuation accepted as a single-character key: the unshifted punctuation of a US keyboard.
pub const PUNCTUATION_KEYS: &str = "`-=[]\\;',./";

impl Key {
    /// Wire name to key. Names and `f`-keys are lowercase; a single letter may be either case.
    pub fn parse(name: &str) -> Option<Key> {
        let named = match name {
            "enter" => Key::Enter,
            "backspace" => Key::Backspace,
            "tab" => Key::Tab,
            "escape" => Key::Escape,
            "left" => Key::Left,
            "right" => Key::Right,
            "up" => Key::Up,
            "down" => Key::Down,
            "space" => Key::Space,
            "delete" => Key::Delete,
            "home" => Key::Home,
            "end" => Key::End,
            "pageup" => Key::PageUp,
            "pagedown" => Key::PageDown,
            _ => {
                if let Some(n) = name.strip_prefix('f').filter(|n| !n.starts_with('0'))
                    && let Ok(n) = n.parse::<u8>()
                    && (1..=12).contains(&n)
                {
                    return Some(Key::F(n));
                }
                let mut chars = name.chars();
                return match (chars.next(), chars.next()) {
                    (Some(c), None) if c.is_ascii_alphanumeric() || PUNCTUATION_KEYS.contains(c) => {
                        Some(Key::Char(c.to_ascii_lowercase()))
                    }
                    _ => None,
                };
            }
        };
        Some(named)
    }
}

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Key::parse(&name).ok_or_else(|| {
            serde::de::Error::invalid_value(
                serde::de::Unexpected::Str(&name),
                &"a key name, f1..f12, or a letter, digit or punctuation character",
            )
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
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

#[cfg(test)]
mod tests {
    use super::*;

    fn key(k: &str) -> Result<Key, serde_json::Error> {
        serde_json::from_value(serde_json::Value::String(k.into()))
    }

    #[test]
    fn named_keys_parse() {
        let named = [
            ("enter", Key::Enter), ("backspace", Key::Backspace), ("tab", Key::Tab),
            ("escape", Key::Escape), ("left", Key::Left), ("right", Key::Right), ("up", Key::Up),
            ("down", Key::Down), ("space", Key::Space), ("delete", Key::Delete), ("home", Key::Home),
            ("end", Key::End), ("pageup", Key::PageUp), ("pagedown", Key::PageDown),
        ];
        for (name, want) in named {
            assert_eq!(key(name).unwrap(), want, "{name}");
        }
    }

    #[test]
    fn single_characters_parse() {
        assert_eq!(key("a").unwrap(), Key::Char('a'));
        assert_eq!(key("c").unwrap(), Key::Char('c'));
        assert_eq!(key("Z").unwrap(), Key::Char('z'));
        assert_eq!(key("7").unwrap(), Key::Char('7'));
        for c in PUNCTUATION_KEYS.chars() {
            assert_eq!(key(&c.to_string()).unwrap(), Key::Char(c));
        }
    }

    #[test]
    fn function_keys_parse() {
        assert_eq!(key("f1").unwrap(), Key::F(1));
        assert_eq!(key("f12").unwrap(), Key::F(12));
        // A single "f" is the letter.
        assert_eq!(key("f").unwrap(), Key::Char('f'));
    }

    #[test]
    fn unknown_keys_are_errors() {
        for bad in ["", "f0", "f13", "f01", "F1", "Enter", "ab", "!", "ä", " ", "€", "insert"] {
            assert!(key(bad).is_err(), "{bad:?} should not parse");
        }
    }

    #[test]
    fn key_message_parses() {
        let message: InputMessage = serde_json::from_str(r#"{"t":"key","k":"Z","mods":["cmd","shift"]}"#).unwrap();
        match message {
            InputMessage::Key { k, mods } => {
                assert_eq!(k, Key::Char('z'));
                assert_eq!(mods.len(), 2);
            }
            _ => panic!("not a key message"),
        }
    }
}
