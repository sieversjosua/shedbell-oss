//! The shed's clipboard (NSPasteboard) for "Use copied text" on the phone: long codes live on the
//! shed's screen, so the human copies them there and the app fetches them into its answer field.
//!
//! Content is never logged. Password-manager entries (marked concealed or transient by the
//! nspasteboard.org convention) are never offered.

use std::ffi::{CStr, CString, c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::pastes::Pastes;

/// Longest text the phone may fetch, in UTF-8 bytes after trimming.
pub const MAX_BYTES: usize = 256 * 1024;
/// How often a session checks whether the clipboard changed. One `changeCount` call per tick.
const POLL: Duration = Duration::from_millis(300);
/// Strings longer than this (UTF-16 units) are not even copied out of the pasteboard.
const MAX_RAW_UNITS: usize = 4 * MAX_BYTES;
/// Pasteboard types that mean "don't show or store this" (http://nspasteboard.org).
const PRIVATE_TYPES: [&str; 2] = [
    "org.nspasteboard.ConcealedType",
    "org.nspasteboard.TransientType",
];

/// What the clipboard holds, as far as the phone is concerned.
#[derive(Debug, PartialEq, Eq)]
pub enum Copied {
    Text(String),
    /// Empty, not text, or private.
    Nothing,
    TooLong,
}

/// Reads the clipboard. Blocking (an IPC to the pasteboard server); call off the async runtime.
pub fn read() -> Copied {
    match pasteboard::text(MAX_RAW_UNITS, &PRIVATE_TYPES) {
        pasteboard::Text::Some(raw) => clean(&raw),
        pasteboard::Text::TooLong => Copied::TooLong,
        pasteboard::Text::None => Copied::Nothing,
    }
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

/// Set while Shedbell itself writes the clipboard (a paste from the phone, or restoring the
/// previous content afterwards), so watchers don't announce our own writes.
static OWN_WRITE: AtomicBool = AtomicBool::new(false);
/// The change count right after Shedbell's last own write.
static OWN_COUNT: AtomicIsize = AtomicIsize::new(-1);

/// Brackets a clipboard write by Shedbell: `f` runs with watchers paused, and the resulting change
/// is remembered as ours.
fn own_write<T>(f: impl FnOnce() -> T) -> T {
    OWN_WRITE.store(true, Ordering::SeqCst);
    let result = f();
    OWN_COUNT.store(pasteboard::change_count(), Ordering::SeqCst);
    OWN_WRITE.store(false, Ordering::SeqCst);
    result
}

static PASTES: Mutex<Pastes<Option<Vec<u8>>>> = Mutex::new(Pastes::new());

fn pastes() -> MutexGuard<'static, Pastes<Option<Vec<u8>>>> {
    PASTES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Pastes like a person would: puts `text` on the clipboard, lets `press` send the shortcut, and
/// brings the previous text back shortly after the last paste, unless the human copied something
/// meanwhile.
pub fn paste(text: &str, restore_after: Duration, press: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let set = |bytes: &[u8]| -> Result<(), String> {
        let mut child = Command::new("/usr/bin/pbcopy").stdin(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
        child.stdin.take().ok_or("pbcopy stdin")?.write_all(bytes).map_err(|e| e.to_string())?;
        child.wait().map_err(|e| e.to_string())?;
        Ok(())
    };
    let ticket = pastes().begin(|| Command::new("/usr/bin/pbpaste").output().ok().map(|o| o.stdout));
    let pressed = own_write(|| set(text.as_bytes())).and_then(|()| press());
    std::thread::spawn(move || {
        std::thread::sleep(restore_after);
        // Held while restoring, so a paste starting now saves the human's content, not ours.
        let mut pastes = pastes();
        let ours = pasteboard::change_count() == OWN_COUNT.load(Ordering::SeqCst);
        if let Some(previous) = pastes.finish(ticket).flatten().filter(|_| ours) {
            let _ = own_write(|| set(&previous));
        }
    });
    pressed
}

/// Watches the clipboard on its own thread while `alive` says so, and calls `changed` with the
/// character count whenever it changes to offerable text (`None`: too long to offer). Never touches the media path: one
/// cheap `changeCount` query per 300 ms, and the text is only read when the count moved.
pub fn watch(alive: impl Fn() -> bool + Send + 'static, changed: impl Fn(Option<usize>) + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("clipboard-watch".into())
        .spawn(move || {
            let mut seen = pasteboard::change_count();
            while alive() {
                std::thread::sleep(POLL);
                if OWN_WRITE.load(Ordering::SeqCst) {
                    continue; // look again once the write has finished and been recorded
                }
                let count = pasteboard::change_count();
                if count == seen || OWN_WRITE.load(Ordering::SeqCst) {
                    continue;
                }
                seen = count;
                if count == OWN_COUNT.load(Ordering::SeqCst) {
                    continue;
                }
                match read() {
                    Copied::Text(text) => changed(Some(text.chars().count())),
                    Copied::TooLong => changed(None),
                    Copied::Nothing => {}
                }
            }
        });
    if let Err(e) = spawned {
        println!("[clipboard] could not start watcher: {e}");
    }
}

/// Minimal NSPasteboard access through the Objective-C runtime (no extra crates).
mod pasteboard {
    use super::*;

    #[link(name = "AppKit", kind = "framework")]
    unsafe extern "C" {
        static NSPasteboardTypeString: *mut c_void;
    }

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
        fn objc_autoreleasePoolPush() -> *mut c_void;
        fn objc_autoreleasePoolPop(pool: *mut c_void);
    }

    type Id = *mut c_void;

    pub enum Text {
        Some(String),
        None,
        TooLong,
    }

    fn sel(name: &CStr) -> Id {
        // SAFETY: registering a selector name is always valid.
        unsafe { sel_registerName(name.as_ptr()) }
    }

    /// `[receiver selector]` returning an object or integer-sized value.
    unsafe fn send0<R>(receiver: Id, selector: &CStr) -> R {
        // SAFETY: caller passes a selector that takes no arguments and returns `R`.
        let f: unsafe extern "C" fn(Id, Id) -> R =
            unsafe { std::mem::transmute(objc_msgSend as unsafe extern "C" fn()) };
        unsafe { f(receiver, sel(selector)) }
    }

    /// `[receiver selector:arg]`.
    unsafe fn send1<A, R>(receiver: Id, selector: &CStr, arg: A) -> R {
        // SAFETY: caller passes a selector that takes one `A` argument and returns `R`.
        let f: unsafe extern "C" fn(Id, Id, A) -> R =
            unsafe { std::mem::transmute(objc_msgSend as unsafe extern "C" fn()) };
        unsafe { f(receiver, sel(selector), arg) }
    }

    /// Runs `f` with the general pasteboard inside an autorelease pool.
    fn with_pasteboard<T>(f: impl FnOnce(Id) -> T) -> T {
        // SAFETY: plain runtime calls; the pool is popped on the same thread.
        unsafe {
            let pool = objc_autoreleasePoolPush();
            let class = objc_getClass(c"NSPasteboard".as_ptr());
            let board: Id = send0(class, c"generalPasteboard");
            let result = f(board);
            objc_autoreleasePoolPop(pool);
            result
        }
    }

    pub fn change_count() -> isize {
        // SAFETY: `changeCount` takes no arguments and returns NSInteger.
        with_pasteboard(|board| unsafe { send0::<isize>(board, c"changeCount") })
    }

    pub fn text(max_units: usize, private_types: &[&str]) -> Text {
        with_pasteboard(|board| unsafe {
            // SAFETY (whole block): every message matches its AppKit/Foundation signature, objects
            // are autoreleased into the surrounding pool, and C strings are copied before it pops.
            let types: Id = send0(board, c"types");
            if types.is_null() {
                return Text::None;
            }
            let nsstring = objc_getClass(c"NSString".as_ptr());
            for private in private_types {
                let Ok(name) = CString::new(*private) else {
                    continue;
                };
                let name: Id = send1(nsstring, c"stringWithUTF8String:", name.as_ptr());
                // BOOL: one byte on every Apple ABI.
                if send1::<Id, i8>(types, c"containsObject:", name) != 0 {
                    return Text::None;
                }
            }
            let string: Id = send1(board, c"stringForType:", NSPasteboardTypeString);
            if string.is_null() {
                return Text::None;
            }
            if send0::<usize>(string, c"length") > max_units {
                return Text::TooLong;
            }
            let utf8: *const c_char = send0(string, c"UTF8String");
            if utf8.is_null() {
                return Text::None;
            }
            Text::Some(CStr::from_ptr(utf8).to_string_lossy().into_owned())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_and_limits() {
        assert_eq!(clean("  3DBC-83A8\n"), Copied::Text("3DBC-83A8".into()));
        assert_eq!(clean(" \n\t "), Copied::Nothing);
        assert_eq!(
            clean(&"a".repeat(MAX_BYTES)),
            Copied::Text("a".repeat(MAX_BYTES))
        );
        assert_eq!(clean(&"a".repeat(MAX_BYTES + 1)), Copied::TooLong);
        // The limit is in bytes, not characters.
        assert_eq!(clean(&"€".repeat(MAX_BYTES / 2)), Copied::TooLong);
    }

    /// Uses the real clipboard and restores it afterwards. Run on purpose:
    /// `cargo test -p shedbell -- --ignored watcher`.
    #[test]
    #[ignore]
    fn watcher_announces_copies_but_not_own_writes() {
        use std::io::Write;
        use std::process::{Command, Stdio};
        use std::sync::{Arc, Mutex};
        let copy = |bytes: &[u8]| {
            let mut child = Command::new("/usr/bin/pbcopy")
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(bytes).unwrap();
            child.wait().unwrap();
        };
        let backup = Command::new("/usr/bin/pbpaste").output().unwrap().stdout;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let alive = Arc::new(AtomicBool::new(true));
        watch(
            {
                let alive = alive.clone();
                move || alive.load(Ordering::SeqCst)
            },
            {
                let seen = seen.clone();
                move |len| seen.lock().unwrap().push(len)
            },
        );
        let pause = || std::thread::sleep(Duration::from_millis(800));
        pause();
        own_write(|| copy(b"pasted from the phone"));
        pause();
        copy(b"  ABCD-1234  \n");
        pause();
        alive.store(false, Ordering::SeqCst);
        let announced = seen.lock().unwrap().clone();
        copy(&backup);
        assert_eq!(announced, vec![Some(9)]);
    }

    #[test]
    fn change_count_is_readable() {
        // Reads only; never touches the clipboard's content during tests.
        let a = pasteboard::change_count();
        let b = pasteboard::change_count();
        assert!(b >= a);
    }
}
