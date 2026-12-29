//! The Wayland clipboard, through wl-clipboard: "Use copied text" on the phone, and real pastes.
//!
//! Content is never logged. Entries a password manager marks as secret are never offered.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, BufRead, BufReader, ErrorKind, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::pastes::Pastes;
use crate::protocol::now_ms;
use crate::tool;

/// Longest text the phone may fetch, in UTF-8 bytes after trimming.
pub const MAX_BYTES: usize = 256 * 1024;
/// More than this isn't read out of the clipboard at all.
const MAX_RAW_BYTES: u64 = 4 * MAX_BYTES as u64;
/// The app that owns the clipboard hands its content over, and may hang. The phone's further input
/// waits behind a paste, so it isn't waited for any longer than this.
const ANSWER_WITHIN: Duration = Duration::from_secs(2);
/// Before a paste that can't be typed instead: giving up then costs the human's clipboard.
const ANSWER_AT_LAST: Duration = Duration::from_secs(10);
/// A longer text isn't typed, at some 5 ms per character.
const MAX_TYPED: usize = 200;
/// Whether a session is still alive is checked this often.
const POLL: Duration = Duration::from_millis(300);
/// Our own write, and the selection the watcher finds when it starts, are announced this soon.
const QUIET_MS: u64 = 600;
/// Selection types that mean "don't show or store this" (KDE's hint, used by KeePassXC and others,
/// and the nspasteboard.org convention on Wayland).
const PRIVATE_TYPES: [&str; 2] = ["x-kde-passwordManagerHint", "x-nspasteboard-concealed-type"];
const TEXT_TYPES: [&str; 2] = ["text/plain;charset=utf-8", "text/plain"];

#[derive(Debug, PartialEq, Eq, Hash)]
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

fn types(within: Duration) -> io::Result<Vec<String>> {
    let listed = tool::output(Command::new("wl-paste").arg("--list-types"), None, within)?;
    Ok(String::from_utf8_lossy(&listed).lines().map(str::to_string).collect())
}

fn is_private(types: &[String]) -> bool {
    types.iter().any(|t| PRIVATE_TYPES.contains(&t.as_str()))
}

fn text_type(types: &[String]) -> Option<&'static str> {
    TEXT_TYPES.into_iter().find(|wanted| types.iter().any(|t| t == wanted))
}

/// The selection of type `mime`; not much more than `limit` bytes, so callers can tell it was longer.
fn contents(mime: &str, limit: Option<u64>, within: Duration) -> io::Result<Vec<u8>> {
    tool::output(Command::new("wl-paste").args(["--no-newline", "--type", mime]), limit, within)
}

/// Reads the clipboard. Blocking (subprocesses); call off the async runtime.
pub fn read() -> Copied {
    let types = types(ANSWER_WITHIN).unwrap_or_default();
    if is_private(&types) {
        return Copied::Nothing;
    }
    let Some(bytes) = text_type(&types).and_then(|mime| contents(mime, Some(MAX_RAW_BYTES), ANSWER_WITHIN).ok()) else {
        return Copied::Nothing;
    };
    if bytes.len() as u64 > MAX_RAW_BYTES {
        return Copied::TooLong;
    }
    clean(&String::from_utf8_lossy(&bytes))
}

/// Until when a change to `OWN` is Shedbell's own (epoch ms).
static QUIET_UNTIL: AtomicU64 = AtomicU64::new(0);
/// Fingerprint of what Shedbell last wrote, or what was there before the watcher started. Anything
/// else is the human's, however soon it comes.
static OWN: AtomicU64 = AtomicU64::new(0);

fn fingerprint(copied: &Copied) -> u64 {
    let mut hasher = DefaultHasher::new();
    copied.hash(&mut hasher);
    hasher.finish()
}

fn expect_own(content: &Copied) {
    OWN.store(fingerprint(content), Ordering::SeqCst);
    QUIET_UNTIL.store(now_ms() + QUIET_MS, Ordering::SeqCst);
}

/// Brackets a clipboard write by Shedbell, so watchers don't announce it. The selection event
/// arrives after the write returns, hence a little time rather than a count.
fn own_write<T>(content: &Copied, f: impl FnOnce() -> T) -> T {
    expect_own(content);
    let result = f();
    expect_own(content);
    result
}

/// What the human had on the clipboard before a paste.
struct Saved {
    mime: String,
    bytes: Vec<u8>,
    private: bool,
}

/// `Ok(None)` if there was nothing to save; an error if its app (or the desktop) didn't hand it over.
fn save(within: Duration) -> io::Result<Option<Saved>> {
    let types = types(within)?;
    let mime = text_type(&types).map(str::to_string)
        // Browsers offer internal types first; a real one goes back.
        .or_else(|| types.iter().find(|t| t.contains('/') && !t.starts_with("chromium/")).cloned());
    let Some(mime) = mime else { return Ok(None) };
    let bytes = contents(&mime, None, within)?;
    Ok(Some(Saved { private: is_private(&types), mime, bytes }))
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
    let content = match &saved {
        Some(saved) if !saved.private && TEXT_TYPES.contains(&saved.mime.as_str()) => {
            clean(&String::from_utf8_lossy(&saved.bytes))
        }
        _ => Copied::Nothing,
    };
    let _ = own_write(&content, || match saved {
        Some(saved) => copy(&saved.mime, &saved.bytes, saved.private),
        None => Command::new("wl-copy").arg("--clear").status().map(|_| ()).map_err(|e| e.to_string()),
    });
}

/// Whether the clipboard still holds what a paste put there. False once the human copied something
/// else, which must then stay.
fn still_holds(text: &str) -> bool {
    let types = types(ANSWER_WITHIN).unwrap_or_default();
    if types.is_empty() {
        return true;
    }
    text_type(&types).is_some_and(|mime| is_paste(text, contents(mime, Some(text.len() as u64), ANSWER_WITHIN), &types))
}

/// Whether `held`, offered as `types`, is the pasted `text`. An app that doesn't answer is the
/// human's, unless it is marked secret as pastes are: then rather lose it than leave a password.
fn is_paste(text: &str, held: io::Result<Vec<u8>>, types: &[String]) -> bool {
    match held {
        Ok(bytes) => bytes == text.as_bytes(),
        Err(e) => e.kind() != ErrorKind::TimedOut || is_private(types),
    }
}

static PASTES: Mutex<Pastes<Option<Saved>>> = Mutex::new(Pastes::new());

fn pastes() -> MutexGuard<'static, Pastes<Option<Saved>>> {
    PASTES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How a paste gets into the focused field.
#[derive(Debug, PartialEq, Eq)]
pub enum Enter {
    /// The text is on the clipboard: press the shortcut.
    Shortcut,
    Typed,
}

/// Whether typing `text` does the same as pasting it. A typed line break would send a form.
fn typable(text: &str) -> bool {
    text.chars().count() <= MAX_TYPED && !text.chars().any(char::is_control)
}

/// Saves what the human has on the clipboard before `text` takes its place. `None`: its app doesn't
/// answer, so leave the clipboard alone and type `text`.
fn begin(
    pastes: &mut Pastes<Option<Saved>>,
    text: &str,
    save: impl FnOnce(Duration) -> io::Result<Option<Saved>>,
) -> Option<u64> {
    let typable = typable(text);
    let mut silent = false;
    let ticket = pastes.begin(|| save(if typable { ANSWER_WITHIN } else { ANSWER_AT_LAST }).unwrap_or_else(|e| {
        // Without wl-paste there is no telling: `copy` then says what is missing.
        silent = e.kind() == ErrorKind::TimedOut;
        println!("[clipboard] could not be saved before a paste: {e}");
        None
    }));
    if silent && typable {
        pastes.finish(ticket);
        return None;
    }
    Some(ticket)
}

/// Pastes like a person would: puts `text` on the clipboard, hidden from clipboard managers, lets
/// `enter` send the shortcut, and brings the previous content back shortly after the last paste,
/// unless the human copied something meanwhile.
///
/// If the app that owns the clipboard doesn't answer, taking it over would lose what the human has
/// there: `enter` then types the text. One that can't be typed is pasted all the same, and leaves
/// the clipboard empty, as the pasted text (often a code or password) must not stay.
pub fn paste(text: &str, restore_after: Duration, enter: impl FnOnce(Enter) -> Result<(), String>) -> Result<(), String> {
    let Some(ticket) = begin(&mut pastes(), text, save) else {
        return enter(Enter::Typed);
    };
    let pressed = own_write(&clean(text), || copy("text/plain;charset=utf-8", text.as_bytes(), true))
        .and_then(|()| enter(Enter::Shortcut));
    let text = text.to_string();
    std::thread::spawn(move || {
        std::thread::sleep(restore_after);
        // Held while restoring, so a paste starting now saves the human's content, not ours.
        let mut pastes = pastes();
        if let Some(saved) = pastes.finish(ticket).filter(|_| still_holds(&text)) {
            restore(saved);
        }
    });
    pressed
}

/// Watches the clipboard while `alive` says so, and calls `changed` with the character count when
/// it changes to offerable text (`None`: too long to offer). `wl-paste --watch` waits on the compositor, so nothing polls the
/// selection. Its command only drains the selection: the text never reaches this process here.
/// An app that hangs must not keep it from the next change.
pub fn watch(alive: impl Fn() -> bool + Send + 'static, changed: impl Fn(Option<usize>) + Send + 'static) {
    let spawned = std::thread::Builder::new().name("clipboard-watch".into()).spawn(move || {
        // It reports the current selection first.
        expect_own(&read());
        let mut command = Command::new("wl-paste");
        command.args(["--watch", "sh", "-c", "timeout 2 cat >/dev/null; echo"])
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        // It only listens to the desktop, and would not notice that Shedbell is gone.
        let child = tool::ends_with_us(&mut command).spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(e) => return println!("[clipboard] could not start watcher: {e}"),
        };
        let Some(stdout) = child.stdout.take() else { return };
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if line.is_err() {
                    break;
                }
                let quiet = now_ms() < QUIET_UNTIL.load(Ordering::SeqCst);
                let copied = read();
                if quiet && fingerprint(&copied) == OWN.load(Ordering::SeqCst) {
                    continue;
                }
                match copied {
                    Copied::Text(text) => changed(Some(text.chars().count())),
                    Copied::TooLong => changed(None),
                    Copied::Nothing => {}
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
    fn secrets_are_recognised_and_text_type_is_exact() {
        assert!(is_private(&types_of(&["text/plain", "x-kde-passwordManagerHint"])));
        assert!(!is_private(&types_of(&["text/plain", "UTF8_STRING"])));
        assert_eq!(text_type(&types_of(&["image/png", "text/plain"])), Some("text/plain"));
        assert_eq!(text_type(&types_of(&["text/plain", "text/plain;charset=utf-8"])), Some("text/plain;charset=utf-8"));
        assert_eq!(text_type(&types_of(&["image/png"])), None);
    }

    #[test]
    fn a_silent_owner_keeps_the_clipboard_unless_it_may_be_the_paste() {
        let (plain, secret) = (types_of(&["text/plain"]), types_of(&["text/plain", "x-kde-passwordManagerHint"]));
        let silent = || Err(ErrorKind::TimedOut.into());
        assert!(is_paste("code", Ok(b"code".to_vec()), &secret));
        assert!(!is_paste("code", Ok(b"code2".to_vec()), &plain));
        assert!(!is_paste("code", silent(), &plain));
        assert!(is_paste("code", silent(), &secret));
    }

    #[test]
    fn a_silent_owner_costs_the_clipboard_only_if_the_text_cannot_be_typed() {
        fn silent(_: Duration) -> io::Result<Option<Saved>> {
            Err(ErrorKind::TimedOut.into())
        }
        fn human(_: Duration) -> io::Result<Option<Saved>> {
            Ok(Some(Saved { mime: "text/plain".into(), bytes: b"human's".to_vec(), private: false }))
        }
        let mut pastes = Pastes::new();
        assert_eq!(begin(&mut pastes, "code", silent), None);
        // Nothing is left of it: the next paste saves and puts back as usual.
        let ticket = begin(&mut pastes, "code", human).unwrap();
        assert_eq!(pastes.finish(ticket).flatten().map(|saved| saved.bytes), Some(b"human's".to_vec()));
        // Pasted all the same, and emptied afterwards.
        let ticket = begin(&mut pastes, "two\nlines", |within| { assert_eq!(within, ANSWER_AT_LAST); silent(within) }).unwrap();
        assert!(matches!(pastes.finish(ticket), Some(None)));
        // No wl-paste at all isn't silence.
        assert!(begin(&mut pastes, "code", |_| Err(ErrorKind::NotFound.into())).is_some());
    }

    #[test]
    fn only_short_single_lines_are_typed_instead_of_pasted() {
        assert!(typable("3DBC-83A8 ä€"));
        assert!(!typable("two\nlines"));
        assert!(!typable("a\tb"));
        assert!(!typable(&"x".repeat(MAX_TYPED + 1)));
    }
}
