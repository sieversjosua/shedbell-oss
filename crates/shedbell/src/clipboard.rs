//! The shed's clipboard (NSPasteboard) for "Use copied text" on the phone: long codes live on the
//! shed's screen, so the human copies them there and the app fetches them into its answer field.
//!
//! Content is never logged. Password-manager entries (marked concealed or transient by the
//! nspasteboard.org convention) are never offered.
//!
//! `NSPasteboard` can't be used from several threads at once: that crashes the process. And reading may
//! wait for the app that owns the content for as long as it hangs. So the daemon itself only asks for the
//! change count; content is read and written by a helper, `shedbell clipboard …`, that ends right after.

use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError, mpsc};
use std::time::Duration;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{NSPasteboard, NSPasteboardContentsOptions, NSPasteboardItem, NSPasteboardWriting};
use objc2_foundation::{NSArray, NSData, NSString};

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

/// Plain text (`NSPasteboardTypeString`).
const TEXT: &str = "public.utf8-plain-text";
/// Of a clipboard with more than this, a paste brings back only the text.
const SAVE_AT_MOST: usize = 64 * 1024 * 1024;
/// The same if reading takes this long: apps may produce their data only when asked for it.
/// The tests run on slow machines and don't measure it.
const SAVE_WITHIN: Duration = if cfg!(test) { Duration::from_secs(20) } else { Duration::from_millis(300) };

/// What the clipboard holds, as far as the phone is concerned.
#[derive(Debug, PartialEq, Eq)]
pub enum Copied {
    Text(String),
    /// Empty, not text, or private.
    Nothing,
    TooLong,
}

/// Reads the clipboard. Blocking (a helper process); call off the async runtime.
pub fn read() -> Copied {
    CLIPBOARD.read()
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

/// `shedbell clipboard read|save|write NAME [AT_MOST]`: what the daemon's helper does. NAME is empty
/// for the human's clipboard.
pub fn helper(args: &[String]) -> io::Result<()> {
    let output = &mut io::stdout().lock();
    let usage = || io::Error::new(io::ErrorKind::InvalidInput, "clipboard read|save|write NAME [AT_MOST]");
    let [what, name, rest @ ..] = args else { return Err(usage()) };
    autoreleasepool(|_| {
        let board = if name.is_empty() {
            NSPasteboard::generalPasteboard()
        } else {
            NSPasteboard::pasteboardWithName(&NSString::from_str(name))
        };
        match what.as_str() {
            "read" => match read_text(&board) {
                Copied::Text(text) => send(output, &[vec![(TEXT.into(), text.into_bytes())]]),
                Copied::Nothing => send(output, &[]),
                Copied::TooLong => send(output, &[vec![]]),
            },
            "save" => {
                let at_most = rest.first().and_then(|n| n.parse().ok()).ok_or_else(usage)?;
                let items = board.pasteboardItems().map(|items| items.to_vec()).unwrap_or_default();
                send(output, &items.iter().map(|item| text_only(item)).collect::<Vec<_>>())?;
                all(&items, at_most).map_or(Ok(()), |all| send(output, &all))
            }
            "write" => {
                let count = write(&board, &receive(&mut io::stdin().lock())?).ok_or_else(|| io::Error::other("not taken"))?;
                output.write_all(&(count as u64).to_le_bytes())
            }
            _ => Err(usage()),
        }
    })
}

/// Pastes like a person would: puts `text` on the clipboard, lets `press` send the shortcut, and
/// brings the previous content back shortly after the last paste, unless the human copied something
/// meanwhile.
pub fn paste(text: &str, restore_after: Duration, press: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    CLIPBOARD.paste(text, restore_after, press)
}

/// Watches the clipboard on its own thread while `alive` says so, and calls `changed` with the
/// character count whenever it changes to offerable text (`None`: too long to offer). Never touches the media path: one
/// cheap `changeCount` query per 300 ms, and the text is only read when the count moved.
pub fn watch(alive: impl Fn() -> bool + Send + 'static, changed: impl Fn(Option<usize>) + Send + 'static) {
    CLIPBOARD.watch(alive, changed);
}

static CLIPBOARD: Clipboard = Clipboard::new(None);

struct Clipboard {
    /// A pasteboard only the tests use; None for the human's.
    name: Option<String>,
    /// Set while Shedbell itself writes (a paste from the phone, or restoring the previous content
    /// afterwards), so watchers don't announce our own writes.
    writing: AtomicBool,
    /// The change count right after Shedbell's last own write.
    own_count: AtomicIsize,
    pastes: Mutex<Pastes<Vec<Item>>>,
}

/// One item of a clipboard: its types, richest first, with their data. Several copied files are
/// several items.
type Item = Vec<(String, Vec<u8>)>;

fn is_private(kind: &str) -> bool {
    PRIVATE_TYPES.contains(&kind)
}

impl Clipboard {
    const fn new(name: Option<String>) -> Self {
        Self {
            name,
            writing: AtomicBool::new(false),
            own_count: AtomicIsize::new(-1),
            pastes: Mutex::new(Pastes::new()),
        }
    }

    /// The only thing the daemon asks the clipboard itself, one thread at a time.
    fn change_count(&self) -> isize {
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _one = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        autoreleasepool(|_| match &self.name {
            None => NSPasteboard::generalPasteboard().changeCount(),
            Some(name) => NSPasteboard::pasteboardWithName(&NSString::from_str(name)).changeCount(),
        })
    }

    fn helper(&self, what: &str, at_most: usize) -> io::Result<Child> {
        let mut command = Command::new(std::env::current_exe()?);
        #[cfg(test)]
        command.args(["clipboard::tests::helper", "--exact", "--ignored", "--nocapture", "--"]);
        #[cfg(not(test))]
        command.arg("clipboard");
        command.args([what, self.name.as_deref().unwrap_or_default(), &at_most.to_string()]);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()
    }

    fn read(&self) -> Copied {
        let items = self.helper("read", 0).and_then(|mut helper| {
            let items = helper.stdout.take().map_or(Ok(Vec::new()), |mut out| receive(start(&mut out)?));
            helper.wait().and(items)
        });
        match items.unwrap_or_default().into_iter().next() {
            None => Copied::Nothing,
            Some(mut item) => item.pop().map_or(Copied::TooLong, |(_, text)| clean(&String::from_utf8_lossy(&text))),
        }
    }

    /// Everything on the clipboard, or only its text if that is more than `at_most` bytes or takes
    /// too long: the app that owns the content may have to produce it first, or hang. Only the text is
    /// waited for however long it takes.
    fn save(&self, at_most: usize) -> Vec<Item> {
        let Ok(mut helper) = self.helper("save", at_most) else { return Vec::new() };
        let Some(mut out) = helper.stdout.take() else { return Vec::new() };
        let (found, saved) = mpsc::channel();
        std::thread::spawn(move || {
            let Ok(out) = start(&mut out) else { return };
            while receive(out).is_ok_and(|items| found.send(items).is_ok()) {}
        });
        let text = saved.recv().unwrap_or_default();
        let saved = saved.recv_timeout(SAVE_WITHIN).unwrap_or(text);
        let _ = helper.kill();
        let _ = helper.wait();
        saved
    }

    /// Replaces the content; watchers don't announce it.
    fn write(&self, items: &[Item]) -> Result<(), String> {
        self.writing.store(true, Ordering::SeqCst);
        let count = self.helper("write", 0).and_then(|mut helper| {
            let sent = helper.stdin.take().map_or(Ok(()), |mut to| send(&mut to, items));
            let mut count = [0; 8];
            let written = helper.stdout.take().map_or(Ok(()), |mut out| start(&mut out)?.read_exact(&mut count));
            helper.wait().and(sent).and(written).map(|()| u64::from_le_bytes(count) as isize)
        });
        if let Ok(count) = count {
            self.own_count.store(count, Ordering::SeqCst);
        }
        self.writing.store(false, Ordering::SeqCst);
        count.map(|_| ()).map_err(|_| "the clipboard didn't take the text".into())
    }

    fn pastes(&self) -> MutexGuard<'_, Pastes<Vec<Item>>> {
        self.pastes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn paste(
        &'static self,
        text: &str,
        restore_after: Duration,
        press: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        // Often a code or a password: clipboard histories leave out what is marked like this.
        let mut item = vec![(TEXT.to_string(), text.as_bytes().to_vec())];
        item.extend(PRIVATE_TYPES.map(|kind| (kind.to_string(), Vec::new())));
        // Held until our text is there, so another paste doesn't take it for the human's.
        let mut pastes = self.pastes();
        if self.change_count() != self.own_count.load(Ordering::SeqCst) {
            pastes.human_copied();
        }
        let ticket = pastes.begin(|| self.save(SAVE_AT_MOST));
        let written = self.write(&[item]);
        drop(pastes);
        let pressed = written.and_then(|()| press());
        std::thread::spawn(move || {
            std::thread::sleep(restore_after);
            // Held while restoring, so a paste starting now saves the human's content, not ours.
            let mut pastes = self.pastes();
            let ours = self.change_count() == self.own_count.load(Ordering::SeqCst);
            if let Some(previous) = pastes.finish(ticket).filter(|_| ours) {
                let _ = self.write(&previous);
            }
        });
        pressed
    }

    fn watch(&'static self, alive: impl Fn() -> bool + Send + 'static, changed: impl Fn(Option<usize>) + Send + 'static) {
        let spawned = std::thread::Builder::new()
            .name("clipboard-watch".into())
            .spawn(move || {
                let mut seen = self.change_count();
                while alive() {
                    std::thread::sleep(POLL);
                    if self.writing.load(Ordering::SeqCst) {
                        continue; // look again once the write has finished and been recorded
                    }
                    let count = self.change_count();
                    if count == seen || self.writing.load(Ordering::SeqCst) {
                        continue;
                    }
                    seen = count;
                    if count == self.own_count.load(Ordering::SeqCst) {
                        continue;
                    }
                    match self.read() {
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
}

fn read_text(board: &NSPasteboard) -> Copied {
    loop {
        let count = board.changeCount();
        let text = board.stringForType(&NSString::from_str(TEXT));
        // After the text: while something is being copied, there are no types yet, and the text may
        // come a moment later.
        let private = board.types().is_none_or(|types| types.to_vec().iter().any(|t| is_private(&t.to_string())));
        if board.changeCount() != count {
            continue;
        }
        return match text {
            Some(_) if private => Copied::Nothing,
            Some(text) if text.length() > MAX_RAW_UNITS => Copied::TooLong,
            Some(text) => clean(&text.to_string()),
            None => Copied::Nothing,
        };
    }
}

/// Replaces the content and returns the change count of that. Private content isn't offered to the
/// human's other devices.
fn write(board: &NSPasteboard, items: &[Item]) -> Option<isize> {
    let private = items.iter().flatten().any(|(kind, _)| is_private(kind));
    // Not the count afterwards: that may be a copy the human made in this very moment.
    let count = board.prepareForNewContentsWithOptions(if private {
        NSPasteboardContentsOptions::CurrentHostOnly
    } else {
        NSPasteboardContentsOptions::empty()
    });
    let items: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = items
        .iter()
        .filter(|item| !item.is_empty())
        .map(|types| {
            let item = NSPasteboardItem::new();
            for (kind, data) in types {
                item.setData_forType(&NSData::with_bytes(data), &NSString::from_str(kind));
            }
            ProtocolObject::from_retained(item)
        })
        .collect();
    let written = items.is_empty() || board.writeObjects(&NSArray::from_retained_slice(&items));
    // Next to formatted text, the system promises more types than were written, and the helper is
    // gone when another app asks for one. Reading them here hands them over. Unless something new was
    // copied: that isn't ours to read.
    if board.changeCount() == count {
        for item in board.pasteboardItems().map(|items| items.to_vec()).unwrap_or_default() {
            for kind in item.types().to_vec() {
                let _ = item.dataForType(&kind);
            }
        }
    }
    written.then_some(count)
}

/// Where the helper's answer starts. The tests' helper is a test itself, and the test runner prints first.
fn start<R: Read>(from: &mut R) -> io::Result<&mut R> {
    #[cfg(test)]
    {
        let (mut last, mut byte) = (Vec::new(), [0]);
        while !last.ends_with(tests::START) {
            from.read_exact(&mut byte)?;
            last.push(byte[0]);
        }
    }
    Ok(from)
}

/// Between daemon and helper: the number of items, for each the number of its types, for each type
/// its name and its data, both after their length.
fn send(to: &mut impl Write, items: &[Item]) -> io::Result<()> {
    let number = |n: usize| (n as u64).to_le_bytes();
    let mut to = io::BufWriter::new(to);
    to.write_all(&number(items.len()))?;
    for item in items {
        to.write_all(&number(item.len()))?;
        for (kind, data) in item {
            for part in [kind.as_bytes(), data] {
                to.write_all(&number(part.len()))?;
                to.write_all(part)?;
            }
        }
    }
    to.flush()
}

fn receive(from: &mut impl Read) -> io::Result<Vec<Item>> {
    fn number(from: &mut impl Read) -> io::Result<u64> {
        let mut n = [0; 8];
        from.read_exact(&mut n)?;
        Ok(u64::from_le_bytes(n))
    }
    fn part(from: &mut impl Read) -> io::Result<Vec<u8>> {
        let length = number(from)?;
        let mut part = Vec::new();
        if from.take(length).read_to_end(&mut part)? as u64 != length {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(part)
    }
    (0..number(from)?)
        .map(|_| {
            (0..number(from)?)
                .map(|_| Ok((String::from_utf8_lossy(&part(from)?).into_owned(), part(from)?)))
                .collect()
        })
        .collect()
}

/// None if it is more than `at_most` bytes.
fn all(items: &[Retained<NSPasteboardItem>], at_most: usize) -> Option<Vec<Item>> {
    let mut bytes = 0;
    let mut saved = Vec::new();
    for item in items {
        let mut types = Item::new();
        for kind in item.types().to_vec() {
            let Some(data) = item.dataForType(&kind) else { continue };
            bytes += data.len();
            if bytes > at_most {
                return None;
            }
            types.push((kind.to_string(), data.to_vec()));
        }
        saved.push(types);
    }
    Some(saved)
}

/// The text of an item, still private if the item was.
fn text_only(item: &NSPasteboardItem) -> Item {
    let text = item.stringForType(&NSString::from_str(TEXT));
    let text = text.map(|text| (TEXT.to_string(), text.to_string().into_bytes()));
    let marks = item.types().to_vec().into_iter().map(|kind| kind.to_string()).filter(|kind| is_private(kind));
    text.into_iter().chain(marks.map(|kind| (kind, Vec::new()))).collect()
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

    pub const START: &[u8] = b"\0helper\0";

    /// Not a test: what `Clipboard::helper` starts here, since tests can't start the real program.
    #[test]
    #[ignore]
    fn helper() {
        let args: Vec<_> = std::env::args().skip_while(|arg| arg != "--").skip(1).collect();
        // Started by hand it has no arguments, and never touches the human's clipboard.
        if args.get(1).is_some_and(|name| !name.is_empty()) {
            io::stdout().write_all(START).unwrap();
            super::helper(&args).unwrap();
            io::stdout().flush().unwrap();
            std::process::exit(0);
        }
    }

    /// A pasteboard only this test knows; the human's clipboard is never touched.
    struct Own(&'static Clipboard);

    impl Own {
        fn new() -> Self {
            let name = autoreleasepool(|_| NSPasteboard::pasteboardWithUniqueName().name().to_string());
            Self(Box::leak(Box::new(Clipboard::new(Some(name)))))
        }

        /// Something is copied, by the human or an app.
        fn copy(&self, items: &[Item]) {
            Clipboard::new(self.0.name.clone()).write(items).unwrap();
        }

        fn content(&self) -> Vec<Item> {
            self.0.save(usize::MAX)
        }

        /// Pastes like the phone does; what an app finds at the ⌘V, and what is there afterwards.
        fn paste(&self, text: &str) -> (Vec<Item>, Vec<Item>) {
            let mut found = (Vec::new(), 0);
            self.0.paste(text, SHORT, || {
                found = (self.content(), self.0.change_count());
                Ok(())
            }).unwrap();
            while self.0.change_count() == found.1 || self.0.writing.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            (found.0, self.content())
        }
    }

    impl Drop for Own {
        fn drop(&mut self) {
            // SAFETY: takes no arguments and returns nothing; the bindings leave it out.
            autoreleasepool(|_| unsafe {
                let name = NSString::from_str(self.0.name.as_ref().unwrap());
                objc2::msg_send![&NSPasteboard::pasteboardWithName(&name), releaseGlobally]
            })
        }
    }

    const SHORT: Duration = Duration::from_millis(50);

    fn item(types: &[(&str, &[u8])]) -> Item {
        types.iter().map(|(kind, data)| (kind.to_string(), data.to_vec())).collect()
    }

    fn pasted(text: &str) -> Vec<Item> {
        vec![item(&[(TEXT, text.as_bytes()), (PRIVATE_TYPES[0], b""), (PRIVATE_TYPES[1], b"")])]
    }

    #[test]
    fn a_paste_brings_everything_back() {
        let own = Own::new();
        let formatted = item(&[("public.rtf", br"{\rtf1 {\b bold}}"), ("public.html", b"<b>bold</b>"), (TEXT, b"bold")]);
        let image = item(&[("public.png", &[7; 300_000]), ("public.tiff", &[9; 2_000_000])]);
        let files = [item(&[("public.file-url", b"file:///tmp/a"), (TEXT, b"a")]), item(&[("public.file-url", b"file:///tmp/b"), (TEXT, b"b")])];
        for before in [vec![formatted], vec![image], files.to_vec(), vec![]] {
            own.copy(&before);
            let there = own.content();
            for (item, before) in there.iter().zip(&before) {
                assert!(before.iter().all(|kind| item.contains(kind)), "the system may only add to it");
            }
            assert_eq!(there.len(), before.len());
            assert_eq!(own.paste("3DBC-83A8"), (pasted("3DBC-83A8"), there));
        }
    }

    #[test]
    fn a_private_entry_stays_private() {
        let own = Own::new();
        let entry = vec![item(&[(TEXT, b"made up"), (PRIVATE_TYPES[0], b"")])];
        own.copy(&entry);
        assert_eq!(own.0.read(), Copied::Nothing);
        assert_eq!(own.paste("3DBC-83A8").1, entry);
        assert_eq!(own.0.read(), Copied::Nothing);
    }

    #[test]
    fn of_too_much_only_the_text_comes_back() {
        let own = Own::new();
        let big = ("public.tiff", &[9; 2000][..]);
        own.copy(&[item(&[big, (TEXT, b"text"), (PRIVATE_TYPES[0], b"")]), item(&[big])]);
        assert_eq!(own.0.save(1000), [item(&[(TEXT, b"text"), (PRIVATE_TYPES[0], b"")]), vec![]]);
        own.copy(&[item(&[big])]);
        own.copy(&own.0.save(1000));
        assert_eq!(own.content(), Vec::<Item>::new());
    }

    #[test]
    fn what_the_human_copies_meanwhile_stays() {
        let own = Own::new();
        own.copy(&[item(&[(TEXT, b"before")])]);
        let new = vec![item(&[(TEXT, b"new")])];
        own.0.paste("3DBC-83A8", SHORT, || {
            own.copy(&new);
            Ok(())
        }).unwrap();
        std::thread::sleep(SHORT * 4);
        assert_eq!(own.content(), new);
    }

    #[test]
    fn two_quick_pastes_bring_back_what_was_there_before() {
        let own = Own::new();
        let before = vec![item(&[("public.html", b"<b>bold</b>"), (TEXT, b"bold")])];
        own.copy(&before);
        own.0.paste("first", SHORT, || Ok(())).unwrap();
        assert_eq!(own.paste("second"), (pasted("second"), before));
    }

    #[test]
    fn what_the_human_copies_between_two_pastes_comes_back() {
        let own = Own::new();
        own.copy(&[item(&[(TEXT, b"before")])]);
        own.0.paste("first", SHORT * 20, || Ok(())).unwrap();
        let new = vec![item(&[(TEXT, b"new")])];
        own.copy(&new);
        assert_eq!(own.paste("second"), (pasted("second"), new));
    }

    /// Whatever is only promised to other apps, the daemon can't deliver: they would hang.
    #[test]
    fn other_apps_can_read_all_of_it() {
        let own = Own::new();
        own.copy(&[item(&[("public.rtf", br"{\rtf1 {\b bold}}"), (TEXT, b"bold")]), item(&[(TEXT, b"second")])]);
        let script = "function run([name]) { ObjC.import('AppKit');
            return $.NSPasteboard.pasteboardWithName(name).pasteboardItems.js.map(item => item.types.js.map(type =>
                type.js + '=' + item.dataForType(type).length)).join(); }";
        let read = std::process::Command::new("/usr/bin/osascript")
            .args(["-l", "JavaScript", "-e", script, own.0.name.as_ref().unwrap()])
            .output()
            .unwrap();
        let read = String::from_utf8_lossy(&read.stdout).into_owned() + &String::from_utf8_lossy(&read.stderr);
        let here: Vec<_> = own.content().iter().flatten().map(|(kind, data)| format!("{kind}={}", data.len())).collect();
        assert_eq!(read.trim(), here.join(","));
        assert!(here.len() >= 3);
    }

    #[test]
    fn watcher_announces_copies_but_not_own_writes() {
        use std::sync::Arc;
        let own = Own::new();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let alive = Arc::new(AtomicBool::new(true));
        own.0.watch(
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
        own.0.paste("pasted from the phone", Duration::from_millis(500), || Ok(())).unwrap();
        pause();
        pause();
        own.copy(&[item(&[(TEXT, b"  ABCD-1234  \n")])]);
        pause();
        own.copy(&[item(&[(TEXT, b"made up"), (PRIVATE_TYPES[1], b"")])]);
        pause();
        alive.store(false, Ordering::SeqCst);
        assert_eq!(*seen.lock().unwrap(), [Some(9)]);
    }
}
