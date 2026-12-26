//! One virtual keyboard (`zwp_virtual_keyboard_v1`) for a whole session.
//!
//! It stays connected on purpose. Hyprland takes focus from the window and gives it back whenever a
//! keyboard comes or goes, and keys sent while it does that are lost: a tool started per key, like
//! wtype, dropped the Ctrl of a paste (typing a bare "v") and made every page see a blur per
//! character. So this connects once, waits for that to pass, and then only sends keys.

use std::fs::File;
use std::io::{Seek, Write};
use std::os::fd::{AsFd, FromRawFd};
use std::time::{Duration, Instant};

use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_keyboard, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, delegate_noop};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};

use crate::protocol::{Key, Modifier};

/// Until the window has its focus back after this keyboard joined.
const JOIN: Duration = Duration::from_millis(80);
/// Until apps use a new keymap.
const KEYMAP: Duration = Duration::from_millis(20);
/// Between a key's press and release, and before the next key.
const STEP: Duration = Duration::from_millis(2);

/// The US layout by evdev code, so a page sees the right physical key along with the character.
/// Chromium takes some codes (Backspace, Enter) for what they are whatever the keymap says.
const LAYOUT: [(u32, &str, &str); 6] = [
    (2, "1234567890-=", "!@#$%^&*()_+"),
    (16, "qwertyuiop[]", "QWERTYUIOP{}"),
    (30, "asdfghjkl;'`", "ASDFGHJKL:\"~"),
    (43, "\\zxcvbnm,./", "|ZXCVBNM<>?"),
    (57, " ", " "),
    // The key between left Shift and Z, on ISO keyboards.
    (86, "<", ">"),
];
/// Codes that carry characters the US layout lacks, a batch at a time.
const SPARE: [std::ops::RangeInclusive<u32>; 4] = [2..=13, 16..=27, 30..=40, 44..=53];

const SHIFT: u32 = 1;
const CONTROL: u32 = 4;
const ALT: u32 = 8;

struct State;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
delegate_noop!(State: ignore wl_seat::WlSeat);
delegate_noop!(State: ZwpVirtualKeyboardManagerV1);
delegate_noop!(State: ZwpVirtualKeyboardV1);

pub struct Keyboard {
    queue: EventQueue<State>,
    device: ZwpVirtualKeyboardV1,
    started: Instant,
    /// The characters the current keymap holds in place of the US layout; empty means US.
    extra: Vec<char>,
}

impl Keyboard {
    pub fn connect() -> Result<Self, String> {
        let connection = Connection::connect_to_env().map_err(|e| format!("Wayland keyboard: {e}"))?;
        let (globals, queue) = registry_queue_init::<State>(&connection).map_err(|e| format!("Wayland keyboard: {e}"))?;
        let handle = queue.handle();
        let seat: wl_seat::WlSeat = globals.bind(&handle, 1..=1, ()).map_err(|e| format!("Wayland seat: {e}"))?;
        let manager: ZwpVirtualKeyboardManagerV1 = globals.bind(&handle, 1..=1, ())
            .map_err(|e| format!("Wayland virtual keyboard: {e}"))?;
        let device = manager.create_virtual_keyboard(&seat, &handle, ());
        let mut keyboard = Self { queue, device, started: Instant::now(), extra: Vec::new() };
        keyboard.use_keymap(Vec::new())?;
        std::thread::sleep(JOIN);
        Ok(keyboard)
    }

    /// Whether the compositor is still there.
    pub fn alive(&mut self) -> bool {
        self.sync().is_ok()
    }

    pub fn type_text(&mut self, text: &str) -> Result<(), String> {
        for run in runs(text) {
            match run {
                Run::Layout(keys) => {
                    self.ensure_keymap(Vec::new())?;
                    for (code, shift) in keys {
                        self.stroke(code, if shift { SHIFT } else { 0 })?;
                    }
                }
                Run::Extra { keymap, codes } => {
                    self.ensure_keymap(keymap)?;
                    for code in codes {
                        self.stroke(code, 0)?;
                    }
                }
            }
        }
        Ok(())
    }

    pub fn press(&mut self, key: Key, mods: &[Modifier]) -> Result<(), String> {
        let (code, shift) = code_of(key).ok_or("key not on the keyboard")?;
        let mods = mods.iter().fold(if shift { SHIFT } else { 0 }, |mask, modifier| mask | match modifier {
            Modifier::Cmd | Modifier::Ctrl => CONTROL,
            Modifier::Shift => SHIFT,
            Modifier::Alt => ALT,
        });
        self.ensure_keymap(Vec::new())?;
        self.stroke(code, mods)
    }

    fn stroke(&mut self, code: u32, mods: u32) -> Result<(), String> {
        if mods != 0 {
            self.device.modifiers(mods, 0, 0, 0);
        }
        self.key(code, wl_keyboard::KeyState::Pressed)?;
        let released = self.key(code, wl_keyboard::KeyState::Released);
        if mods != 0 {
            self.device.modifiers(0, 0, 0, 0);
            self.sync()?;
        }
        released
    }

    fn key(&mut self, code: u32, state: wl_keyboard::KeyState) -> Result<(), String> {
        let time = u32::try_from(self.started.elapsed().as_millis() % u128::from(u32::MAX)).unwrap_or(0);
        self.device.key(time, code, state.into());
        self.sync()?;
        std::thread::sleep(STEP);
        Ok(())
    }

    fn ensure_keymap(&mut self, extra: Vec<char>) -> Result<(), String> {
        if self.extra == extra {
            return Ok(());
        }
        self.use_keymap(extra)?;
        std::thread::sleep(KEYMAP);
        Ok(())
    }

    fn use_keymap(&mut self, extra: Vec<char>) -> Result<(), String> {
        let mut text = keymap(&extra).into_bytes();
        text.push(0);
        let mut file = memory_file().map_err(|e| format!("keymap: {e}"))?;
        file.write_all(&text).and_then(|()| file.rewind()).map_err(|e| format!("keymap: {e}"))?;
        let size = u32::try_from(text.len()).map_err(|e| e.to_string())?;
        self.device.keymap(wl_keyboard::KeymapFormat::XkbV1.into(), file.as_fd(), size);
        self.sync()?;
        self.extra = extra;
        Ok(())
    }

    fn sync(&mut self) -> Result<(), String> {
        self.queue.roundtrip(&mut State).map(|_| ()).map_err(|e| format!("Wayland keyboard: {e}"))
    }
}

fn memory_file() -> std::io::Result<File> {
    // SAFETY: the name is a valid C string, and the descriptor is new and owned only here.
    unsafe {
        let fd = libc::memfd_create(c"shedbell-keymap".as_ptr(), libc::MFD_CLOEXEC);
        if fd < 0 { Err(std::io::Error::last_os_error()) } else { Ok(File::from_raw_fd(fd)) }
    }
}

/// Where the US layout has `character`: its code, and whether with Shift.
fn on_layout(character: char) -> Option<(u32, bool)> {
    LAYOUT.iter().find_map(|(first, plain, shifted)| {
        let at = |row: &str| row.chars().position(|c| c == character).and_then(|i| u32::try_from(i).ok());
        at(plain).map(|i| (first + i, false)).or_else(|| at(shifted).map(|i| (first + i, true)))
    })
}

#[derive(Debug, PartialEq, Eq)]
enum Run {
    Layout(Vec<(u32, bool)>),
    /// Characters on spare codes; `keymap` lists them in the order of those codes.
    Extra { keymap: Vec<char>, codes: Vec<u32> },
}

/// Splits text into stretches one keymap can type. A keymap only changes between keys.
fn runs(text: &str) -> Vec<Run> {
    let spare: Vec<u32> = SPARE.into_iter().flatten().collect();
    let mut runs = Vec::new();
    for character in text.chars() {
        let key = match character {
            '\n' => Some((28, false)),
            '\t' => Some((15, false)),
            '\u{1b}' => Some((1, false)),
            _ => on_layout(character),
        };
        if let Some(key) = key {
            match runs.last_mut() {
                Some(Run::Layout(keys)) => keys.push(key),
                _ => runs.push(Run::Layout(vec![key])),
            }
            continue;
        }
        if character.is_control() {
            continue;
        }
        if let Some(Run::Extra { keymap, codes }) = runs.last_mut() {
            if let Some(at) = keymap.iter().position(|c| *c == character) {
                codes.push(spare[at]);
                continue;
            }
            if keymap.len() < spare.len() {
                codes.push(spare[keymap.len()]);
                keymap.push(character);
                continue;
            }
        }
        runs.push(Run::Extra { keymap: vec![character], codes: vec![spare[0]] });
    }
    runs
}

/// The code of a named key, or of a character key as the US layout has it.
fn code_of(key: Key) -> Option<(u32, bool)> {
    let code = match key {
        Key::Escape => 1, Key::Backspace => 14, Key::Tab => 15, Key::Enter => 28, Key::Space => 57,
        Key::Home => 102, Key::Up => 103, Key::PageUp => 104, Key::Left => 105, Key::Right => 106,
        Key::End => 107, Key::Down => 108, Key::PageDown => 109, Key::Delete => 111,
        Key::F(n @ 1..=10) => 58 + u32::from(n),
        Key::F(n @ 11..=12) => 76 + u32::from(n),
        Key::F(_) => return None,
        Key::Char(c) => return on_layout(c),
    };
    Some((code, false))
}

/// An XKB keymap: the US layout, or `extra` on the spare codes.
fn keymap(extra: &[char]) -> String {
    let symbol = |c: char| format!("U{:04X}", c as u32);
    let mut keys: Vec<(u32, String)> = [
        (1, "Escape"), (14, "BackSpace"), (15, "Tab"), (28, "Return"), (102, "Home"), (103, "Up"),
        (104, "Page_Up"), (105, "Left"), (106, "Right"), (107, "End"), (108, "Down"),
        (109, "Page_Down"), (111, "Delete"),
    ].into_iter().map(|(code, name)| (code, name.to_string())).collect();
    keys.extend((1..=12u32).map(|n| (if n <= 10 { 58 + n } else { 76 + n }, format!("F{n}"))));
    if extra.is_empty() {
        for (first, plain, shifted) in LAYOUT {
            keys.extend((first..).zip(plain.chars().zip(shifted.chars())).map(|(code, (plain, shifted))| {
                (code, format!("{}, {}", symbol(plain), symbol(shifted)))
            }));
        }
    } else {
        keys.extend(SPARE.into_iter().flatten().zip(extra).map(|(code, c)| (code, symbol(*c))));
    }
    let codes: String = keys.iter().map(|(code, _)| format!("<K{code}> = {};\n", code + 8)).collect();
    let symbols: String = keys.iter().map(|(code, symbols)| format!("key <K{code}> {{ [ {symbols} ] }};\n")).collect();
    format!(
        "xkb_keymap {{\nxkb_keycodes \"shedbell\" {{\nminimum = 8;\nmaximum = 255;\n{codes}}};\n\
         xkb_types \"shedbell\" {{ include \"complete\" }};\n\
         xkb_compatibility \"shedbell\" {{ include \"complete\" }};\n\
         xkb_symbols \"shedbell\" {{\n{symbols}}};\n}};\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_layout_has_every_ascii_character_on_its_own_key() {
        for character in ' '..='~' {
            assert!(on_layout(character).is_some(), "{character:?}");
        }
        assert_eq!(on_layout('v'), Some((47, false)));
        assert_eq!(on_layout('V'), Some((47, true)));
        assert_eq!(on_layout('@'), Some((3, true)));
        assert_eq!(on_layout('/'), Some((53, false)));
        assert_eq!(on_layout('`'), Some((41, false)));
        assert_eq!(on_layout('ä'), None);
    }

    #[test]
    fn other_characters_get_a_keymap_of_their_own() {
        assert_eq!(runs("aä€äb"), [
            Run::Layout(vec![(30, false)]),
            Run::Extra { keymap: vec!['ä', '€'], codes: vec![2, 3, 2] },
            Run::Layout(vec![(48, false)]),
        ]);
        let many: String = ('\u{400}'..='\u{450}').collect();
        let typed: usize = runs(&many).iter().map(|run| match run {
            Run::Layout(keys) => keys.len(),
            Run::Extra { keymap, codes } => {
                assert_eq!(keymap.len(), codes.len());
                codes.len()
            }
        }).sum();
        assert_eq!(typed, many.chars().count());
        assert!(keymap(&['ä']).contains("key <K2> { [ U00E4 ] };"));
    }

    /// Types and pastes into whatever has focus, for the page to report what arrived. Needs a
    /// Hyprland desktop: `KEYS="text" cargo test live_keys -- --ignored`. `OTHER` runs before each
    /// round, e.g. a command that types with another keyboard.
    #[test]
    #[ignore = "types into the focused window"]
    fn live_keys() {
        let text = std::env::var("KEYS").unwrap();
        let mut keyboard = Keyboard::connect().unwrap();
        for round in 0..15 {
            if let Ok(other) = std::env::var("OTHER") {
                std::process::Command::new("sh").args(["-c", &other]).status().unwrap();
            }
            keyboard.type_text(&text).unwrap();
            crate::clipboard::paste(&format!("[{round}]"), Duration::from_millis(500), |_| {
                keyboard.press(Key::Char('v'), &[Modifier::Cmd])
            }).unwrap();
            std::thread::sleep(Duration::from_millis(60));
        }
        std::thread::sleep(Duration::from_millis(600));
    }

    /// One Tab in the same moment the window gets its focus back, as after another agent's
    /// window took it: the page must report exactly one per round. `AWAY` and `BACK` are the
    /// windows' addresses, `FROM` the ms to wait before the key, 0.05 more each round.
    #[test]
    #[ignore = "types into the focused window"]
    fn live_key_after_refocus() {
        let focus = |name: &str| {
            let window = format!("hl.dsp.focus({{window=\"address:{}\"}})", std::env::var(name).unwrap());
            crate::window::command(&["dispatch", &window]).unwrap();
        };
        let from: u64 = std::env::var("FROM").unwrap().parse().unwrap();
        let mut keyboard = Keyboard::connect().unwrap();
        for round in 0..100 {
            focus("AWAY");
            std::thread::sleep(Duration::from_millis(150));
            focus("BACK");
            std::thread::sleep(Duration::from_micros(from * 1000 + round * 50));
            keyboard.press(Key::Tab, &[]).unwrap();
            std::thread::sleep(Duration::from_millis(330));
        }
    }

    #[test]
    fn named_keys_have_their_evdev_codes() {
        assert_eq!(code_of(Key::F(1)), Some((59, false)));
        assert_eq!(code_of(Key::F(12)), Some((88, false)));
        assert_eq!(code_of(Key::Char(']')), Some((27, false)));
        assert_eq!(code_of(Key::Backspace), Some((14, false)));
    }
}
