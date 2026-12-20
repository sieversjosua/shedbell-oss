//! The Wayland clipboard, through wl-clipboard: "Use copied text" on the phone, and real pastes.
//!
//! Content is never logged. Entries a password manager marks as secret are never offered.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::protocol::now_ms;

pub const MAX_BYTES: usize = 4096;
/// More than this isn't read out of the clipboard at all.
const MAX_RAW_BYTES: u64 = 4 * MAX_BYTES as u64;
/// Whether a session is still alive is checked this often.
const POLL: Duration = Duration::from_millis(300);
/// Changes this soon after one of our writes, or after the watcher started, are not the human's.
const QUIET_MS: u64 = 600;
/// Selection types that mean "don't show or store this" (KDE's hint, used by KeePassXC and others,
/// and the nspasteboard.org convention on Wayland).
const PRIVATE_TYPES: [&str; 2] = ["x-kde-passwordManagerHint", "x-nspasteboard-concealed-type"];
const TEXT_TYPES: [&str; 2] = ["text/plain;charset=utf-8", "text/plain"];

#[derive(Debug, PartialEq, Eq)]
pub enum Copied {
    Text(String),
    Nothing,
    TooLong,
}

fn clean(raw: &str) -> Copied {
    let text = raw.trim();
    if text.is_empty() {
        Copied::Nothing
    } else if text.len() > MAX_BYTES {
        Copied::TooLong
    } else {
        Copied::Text(text.to_string())
    }
}

fn types() -> Vec<String> {
    let Ok(output) = Command::new("wl-paste").arg("--list-types").stderr(Stdio::null()).output() else {
        return Vec::new();
    };
    String::from_utf8_lossy(&output.stdout).lines().map(str::to_string).collect()
}

fn is_private(types: &[String]) -> bool {
    types.iter().any(|t| PRIVATE_TYPES.contains(&t.as_str()))
}

fn text_type(types: &[String]) -> Option<&'static str> {
    TEXT_TYPES.into_iter().find(|wanted| types.iter().any(|t| t == wanted))
}

/// The selection of type `mime`, at most `limit` bytes plus one, so callers can tell it was longer.
fn contents(mime: &str, limit: Option<u64>) -> Option<Vec<u8>> {
    let mut child = Command::new("wl-paste").args(["--no-newline", "--type", mime])
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let stdout = child.stdout.take()?;
    let mut bytes = Vec::new();
    let read = match limit {
        Some(limit) => stdout.take(limit + 1).read_to_end(&mut bytes),
        None => { let mut stdout = stdout; stdout.read_to_end(&mut bytes) }
    };
    let _ = child.kill();
    let _ = child.wait();
    read.ok().map(|_| bytes)
}

/// Reads the clipboard. Blocking (subprocesses); call off the async runtime.
pub fn read() -> Copied {
    let types = types();
    if is_private(&types) {
        return Copied::Nothing;
    }
    let Some(bytes) = text_type(&types).and_then(|mime| contents(mime, Some(MAX_RAW_BYTES))) else {
        return Copied::Nothing;
    };
    if bytes.len() as u64 > MAX_RAW_BYTES {
        return Copied::TooLong;
    }
    clean(&String::from_utf8_lossy(&bytes))
}

/// Until when clipboard changes are Shedbell's own (epoch ms).
static QUIET_UNTIL: AtomicU64 = AtomicU64::new(0);

/// Brackets a clipboard write by Shedbell, so watchers don't announce it. The selection event
/// arrives after the write returns, hence a little time rather than a count.
fn own_write<T>(f: impl FnOnce() -> T) -> T {
    let result = f();
    QUIET_UNTIL.store(now_ms() + QUIET_MS, Ordering::SeqCst);
    result
}

/// What the human had on the clipboard before a paste.
struct Saved {
    mime: String,
    bytes: Vec<u8>,
    private: bool,
}

fn save() -> Option<Saved> {
    let types = types();
    let mime = text_type(&types).map(str::to_string)
        // Browsers offer internal types first; a real one goes back.
        .or_else(|| types.iter().find(|t| t.contains('/') && !t.starts_with("chromium/")).cloned())?;
    let bytes = contents(&mime, None)?;
    Some(Saved { private: is_private(&types), mime, bytes })
}

fn copy(mime: &str, bytes: &[u8], private: bool) -> Result<(), String> {
    let mut command = Command::new("wl-copy");
    command.args(["--type", mime]);
    if private {
        command.arg("--sensitive");
    }
    let mut child = command.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null())
        .spawn().map_err(|e| format!("wl-copy: {e}"))?;
    child.stdin.take().ok_or("wl-copy stdin")?.write_all(bytes).map_err(|e| e.to_string())?;
    // wl-copy forks to serve the selection; this is only its first process.
    if child.wait().map_err(|e| e.to_string())?.success() { Ok(()) } else { Err("wl-copy failed".into()) }
}

fn restore(saved: Option<Saved>) {
    let _ = own_write(|| match saved {
        Some(saved) => copy(&saved.mime, &saved.bytes, saved.private),
        None => Command::new("wl-copy").arg("--clear").status().map(|_| ()).map_err(|e| e.to_string()),
    });
}

/// The human's clipboard across a run of pastes. A paste soon after another would otherwise save
/// the first one's text as "the human's" and leave it (often a code or password) on the clipboard.
struct Pastes<T> {
    /// Saved by the first paste of a run; put back after the last.
    saved: Option<T>,
    latest: u64,
}

impl<T> Pastes<T> {
    /// A paste begins: saves with `save` unless an earlier paste's restore is still due. Returns
    /// the paste's ticket.
    fn begin(&mut self, save: impl FnOnce() -> T) -> u64 {
        if self.saved.is_none() {
            self.saved = Some(save());
        }
        self.latest += 1;
        self.latest
    }

    /// What to put back once `ticket`'s delay is over: nothing while a later paste is pending.
    fn finish(&mut self, ticket: u64) -> Option<T> {
        if ticket == self.latest { self.saved.take() } else { None }
    }
}

static PASTES: Mutex<Pastes<Option<Saved>>> = Mutex::new(Pastes { saved: None, latest: 0 });

fn pastes() -> MutexGuard<'static, Pastes<Option<Saved>>> {
    PASTES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Pastes like a person would: puts `text` on the clipboard, hidden from clipboard managers, lets
/// `press` send the shortcut, and brings the previous content back shortly after the last paste.
pub fn paste(text: &str, restore_after: Duration, press: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    let ticket = pastes().begin(save);
    let pressed = own_write(|| copy("text/plain;charset=utf-8", text.as_bytes(), true)).and_then(|()| press());
    std::thread::spawn(move || {
        std::thread::sleep(restore_after);
        // Held while restoring, so a paste starting now saves the human's content, not ours.
        let mut pastes = pastes();
        if let Some(saved) = pastes.finish(ticket) {
            restore(saved);
        }
    });
    pressed
}

/// Watches the clipboard while `alive` says so, and calls `changed` with the character count when
/// it changes to offerable text. `wl-paste --watch` waits on the compositor, so nothing polls the
/// selection. Its command only drains the selection: the text never reaches this process here.
pub fn watch(alive: impl Fn() -> bool + Send + 'static, changed: impl Fn(usize) + Send + 'static) {
    let spawned = std::thread::Builder::new().name("clipboard-watch".into()).spawn(move || {
        let child = Command::new("wl-paste")
            .args(["--watch", "sh", "-c", "cat >/dev/null; echo"])
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(e) => return println!("[clipboard] could not start watcher: {e}"),
        };
        let Some(stdout) = child.stdout.take() else { return };
        // It reports the current selection first.
        QUIET_UNTIL.fetch_max(now_ms() + QUIET_MS, Ordering::SeqCst);
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if line.is_err() {
                    break;
                }
                if now_ms() < QUIET_UNTIL.load(Ordering::SeqCst) {
                    continue;
                }
                if let Copied::Text(text) = read() {
                    changed(text.chars().count());
                }
            }
        });
        while alive() {
            std::thread::sleep(POLL);
        }
        let _ = child.kill();
        let _ = child.wait();
    });
    if let Err(e) = spawned {
        println!("[clipboard] could not start watcher: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types_of(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_string()).collect()
    }

    #[test]
    fn trims_and_limits_text() {
        assert_eq!(clean("  3DBC-83A8\n"), Copied::Text("3DBC-83A8".into()));
        assert_eq!(clean(" \n"), Copied::Nothing);
        assert_eq!(clean(&"x".repeat(MAX_BYTES + 1)), Copied::TooLong);
    }

    #[test]
    fn quick_pastes_put_back_what_was_there_before_the_first() {
        let mut pastes = Pastes { saved: None, latest: 0 };
        let a = pastes.begin(|| "human's");
        let b = pastes.begin(|| "paste A");
        assert_eq!(pastes.finish(a), None, "paste B is still pending");
        assert_eq!(pastes.finish(b), Some("human's"));
        let c = pastes.begin(|| "human's again");
        assert_eq!(pastes.finish(c), Some("human's again"));
    }

    #[test]
    fn secrets_are_recognised_and_text_type_is_exact() {
        assert!(is_private(&types_of(&["text/plain", "x-kde-passwordManagerHint"])));
        assert!(!is_private(&types_of(&["text/plain", "UTF8_STRING"])));
        assert_eq!(text_type(&types_of(&["image/png", "text/plain"])), Some("text/plain"));
        assert_eq!(text_type(&types_of(&["text/plain", "text/plain;charset=utf-8"])), Some("text/plain;charset=utf-8"));
        assert_eq!(text_type(&types_of(&["image/png"])), None);
    }
}
