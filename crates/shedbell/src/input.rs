//! Turns `input` channel messages into macOS mouse and keyboard events (needs Accessibility).

use core_graphics::event::{
    CGEvent, CGEventFlags, CGEventTapLocation, CGEventType, CGMouseButton, EventField,
    ScrollEventUnit,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::CGPoint;

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use crate::protocol::{Button, InputMessage, Key, Modifier, PointerPhase, ScrollPhase};
use crate::window::Rect;

/// Pause between typed characters so pages with per-keystroke handlers keep up.
const TYPING_GAP: Duration = Duration::from_millis(4);
/// The shed's own clipboard is restored this long after a paste.
const CLIPBOARD_RESTORE_AFTER: Duration = Duration::from_millis(1500);
/// CGEventField numbers from CGEventTypes.h (not exposed by the core-graphics crate).
const SCROLL_PHASE_FIELD: u32 = 99; // kCGScrollWheelEventScrollPhase
const MOMENTUM_PHASE_FIELD: u32 = 123; // kCGScrollWheelEventMomentumPhase
/// macOS virtual key code for V.
const KEY_V: u16 = 9;
/// Character → virtual key code on the shed's keyboard layout, read once at startup by
/// [`init_keyboard_layout`]. A layout switch on the shed needs a daemon restart.
static LAYOUT_KEYCODES: OnceLock<HashMap<char, u16>> = OnceLock::new();
/// Presses closer than this in time and space count as a double (triple) click.
const MULTI_CLICK_INTERVAL: Duration = Duration::from_millis(400);
const MULTI_CLICK_DISTANCE: f64 = 6.0;

#[derive(Default)]
pub struct Injector {
    /// Button currently held, if any.
    held: Option<Button>,
    /// Sub-point scroll remainder (x, y) carried into the next step.
    scroll_carry: (f64, f64),
    /// Last press: when, where (points), button, and its click count.
    last_press: Option<(Instant, CGPoint, Button, i64)>,
}

impl Injector {
    /// `frame` is the target window's current frame; message coordinates are normalized to it.
    pub fn apply(&mut self, message: InputMessage, frame: Rect) -> Result<(), String> {
        let at = |x: f64, y: f64| CGPoint {
            x: frame.x + x.clamp(0.0, 1.0) * frame.width,
            y: frame.y + y.clamp(0.0, 1.0) * frame.height,
        };
        match message {
            InputMessage::Pointer { phase, x, y, button } => {
                let point = at(x, y);
                let kind = match (phase, button, self.held) {
                    (PointerPhase::Down, Button::Left, _) => CGEventType::LeftMouseDown,
                    (PointerPhase::Down, Button::Right, _) => CGEventType::RightMouseDown,
                    (PointerPhase::Up, Button::Left, _) => CGEventType::LeftMouseUp,
                    (PointerPhase::Up, Button::Right, _) => CGEventType::RightMouseUp,
                    (PointerPhase::Move, _, Some(Button::Left)) => CGEventType::LeftMouseDragged,
                    (PointerPhase::Move, _, Some(Button::Right)) => CGEventType::RightMouseDragged,
                    (PointerPhase::Move, _, None) => CGEventType::MouseMoved,
                };
                let mouse_button = match button {
                    Button::Left => CGMouseButton::Left,
                    Button::Right => CGMouseButton::Right,
                };
                let event = CGEvent::new_mouse_event(source()?, kind, point, mouse_button)
                    .map_err(|()| "mouse event")?;
                match phase {
                    PointerPhase::Down => {
                        let clicks = self.click_count(point, button);
                        self.held = Some(button);
                        event.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, clicks);
                    }
                    PointerPhase::Up => {
                        self.held = None;
                        let clicks = self.last_press.map_or(1, |(_, _, _, n)| n);
                        event.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, clicks);
                    }
                    PointerPhase::Move => {}
                }
                post_plain(&event);
            }
            InputMessage::Scroll { x, y, dx, dy, phase } => {
                let point = at(x, y);
                // Scroll goes to whatever is under the pointer: move it there at the start.
                if matches!(phase, None | Some(ScrollPhase::Began)) {
                    post_plain(
                        &CGEvent::new_mouse_event(source()?, CGEventType::MouseMoved, point, CGMouseButton::Left)
                            .map_err(|()| "mouse event")?,
                    );
                }
                if phase == Some(ScrollPhase::Began) {
                    self.scroll_carry = (0.0, 0.0);
                }
                // Positive dy in the protocol scrolls content down; CG wheel deltas are the opposite.
                // Deltas are frame-normalized; CG pixel units are points. Sub-point remainders carry
                // over, so slow scrolls are not rounded away.
                let want_y = -dy * frame.height + self.scroll_carry.1;
                let want_x = -dx * frame.width + self.scroll_carry.0;
                let (step_y, step_x) = (want_y.trunc(), want_x.trunc());
                self.scroll_carry = (want_x - step_x, want_y - step_y);
                let event = CGEvent::new_scroll_event(source()?, ScrollEventUnit::PIXEL, 2, step_y as i32, step_x as i32, 0)
                    .map_err(|()| "scroll event")?;
                // Trackpad-style: pixel-precise and continuous, with gesture and momentum phases so
                // apps rubber-band and treat it like a real two-finger scroll.
                event.set_integer_value_field(EventField::SCROLL_WHEEL_EVENT_IS_CONTINUOUS, 1);
                event.set_integer_value_field(EventField::SCROLL_WHEEL_EVENT_POINT_DELTA_AXIS_1, step_y as i64);
                event.set_integer_value_field(EventField::SCROLL_WHEEL_EVENT_POINT_DELTA_AXIS_2, step_x as i64);
                let (scroll_phase, momentum_phase) = match phase {
                    None => (0, 0),
                    Some(ScrollPhase::Began) => (1, 0),
                    Some(ScrollPhase::Changed) => (2, 0),
                    Some(ScrollPhase::Ended) => (4, 0),
                    Some(ScrollPhase::MomentumBegan) => (0, 1),
                    Some(ScrollPhase::Momentum) => (0, 2),
                    Some(ScrollPhase::MomentumEnded) => (0, 3),
                };
                event.set_integer_value_field(SCROLL_PHASE_FIELD, scroll_phase);
                event.set_integer_value_field(MOMENTUM_PHASE_FIELD, momentum_phase);
                event.set_location(point);
                post_plain(&event);
            }
            // The session checked the focused field before handing a fill over.
            InputMessage::Text { s } | InputMessage::Fill { s, .. } => type_text(&s)?,
            // The session types logins field by field (it checks each field first).
            InputMessage::Login { .. } | InputMessage::OnePassword { .. } => {
                return Err("login goes through the session".into());
            }
            InputMessage::Paste { s } => paste(&s)?,
            InputMessage::Key { k, mods } => {
                let flags = mods.iter().fold(CGEventFlags::empty(), |acc, m| {
                    acc | match m {
                        Modifier::Cmd => CGEventFlags::CGEventFlagCommand,
                        Modifier::Shift => CGEventFlags::CGEventFlagShift,
                        Modifier::Alt => CGEventFlags::CGEventFlagAlternate,
                        Modifier::Ctrl => CGEventFlags::CGEventFlagControl,
                    }
                });
                post_chord(keycode(k), flags)?;
            }
        }
        Ok(())
    }
}

impl Injector {
    /// macOS recognises double clicks by the click count on the events, not by timing.
    fn click_count(&mut self, point: CGPoint, button: Button) -> i64 {
        let now = Instant::now();
        let count = match self.last_press {
            Some((at, last, last_button, n))
                if last_button == button
                    && now.duration_since(at) < MULTI_CLICK_INTERVAL
                    && (point.x - last.x).hypot(point.y - last.y) < MULTI_CLICK_DISTANCE =>
            {
                (n % 3) + 1
            }
            _ => 1,
        };
        self.last_press = Some((now, point, button, count));
        count
    }
}

/// One key event per character, like a real keyboard: per-character inputs (split code fields,
/// inputs with key handlers) drop the rest of a multi-character event.
fn type_text(text: &str) -> Result<(), String> {
    let units: Vec<u16> = text.encode_utf16().collect();
    for (i, unit) in units.iter().enumerate() {
        for down in [true, false] {
            let event = CGEvent::new_keyboard_event(source()?, 0, down).map_err(|()| "keyboard event")?;
            event.set_string_from_utf16_unchecked(std::slice::from_ref(unit));
            post_plain(&event);
        }
        if i + 1 < units.len() {
            std::thread::sleep(TYPING_GAP);
        }
    }
    Ok(())
}

/// Pastes like a person would: clipboard + ⌘V. The shed's previous clipboard comes back afterwards.
fn paste(text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let previous = Command::new("/usr/bin/pbpaste").output().ok().map(|o| o.stdout);
    let set = |bytes: &[u8]| -> Result<(), String> {
        let mut child = Command::new("/usr/bin/pbcopy").stdin(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
        child.stdin.take().ok_or("pbcopy stdin")?.write_all(bytes).map_err(|e| e.to_string())?;
        child.wait().map_err(|e| e.to_string())?;
        Ok(())
    };
    // Our own writes must not show up on the phone as "copied on the shed".
    crate::clipboard::own_write(|| set(text.as_bytes()))?;
    post_chord(KEY_V, CGEventFlags::CGEventFlagCommand)?;
    if let Some(previous) = previous {
        std::thread::spawn(move || {
            std::thread::sleep(CLIPBOARD_RESTORE_AFTER);
            let _ = crate::clipboard::own_write(|| set(&previous));
        });
    }
    Ok(())
}

/// 1Password Universal Autofill, default Mac shortcut ⌘\ (kVK_ANSI_Backslash).
pub fn universal_autofill() -> Result<(), String> {
    if !held_flags().is_empty() {
        return Err("Release the Mac’s modifier keys and try again.".into());
    }
    post_chord(0x2a, CGEventFlags::CGEventFlagCommand)
}

/// Events from a HID-state source leave their flags in the system's modifier table, and later events
/// start from it: a ⌘V would turn the next typed letters into ⌘-shortcuts (⌘W closes the tab). So
/// a chord's key-up restores the flags that were held before it (Sill hit and fixed the same leak).
fn post_chord(key: u16, flags: CGEventFlags) -> Result<(), String> {
    let before = held_flags();
    let down = CGEvent::new_keyboard_event(source()?, key, true).map_err(|()| "keyboard event")?;
    down.set_flags(flags | before);
    down.post(CGEventTapLocation::HID);
    let up = CGEvent::new_keyboard_event(source()?, key, false).map_err(|()| "keyboard event")?;
    up.set_flags(before);
    up.post(CGEventTapLocation::HID);
    Ok(())
}

/// Posts text, pointer and scroll events with no modifiers, whatever the table holds.
fn post_plain(event: &CGEvent) {
    event.set_flags(CGEventFlags::empty());
    event.post(CGEventTapLocation::HID);
}

/// Modifier flags the HID system state currently holds.
fn held_flags() -> CGEventFlags {
    unsafe extern "C" {
        fn CGEventSourceFlagsState(state_id: i32) -> u64;
    }
    // SAFETY: plain query; 1 = kCGEventSourceStateHIDSystemState.
    let raw = unsafe { CGEventSourceFlagsState(1) };
    // Only the device-independent modifier bits; the rest are device or state details.
    CGEventFlags::from_bits_truncate(raw)
        & (CGEventFlags::CGEventFlagShift
            | CGEventFlags::CGEventFlagControl
            | CGEventFlags::CGEventFlagAlternate
            | CGEventFlags::CGEventFlagCommand)
}

fn source() -> Result<CGEventSource, String> {
    CGEventSource::new(CGEventSourceStateID::HIDSystemState).map_err(|()| "event source".into())
}

/// macOS virtual key code for a key. Character keys follow the shed's keyboard layout, so ⌘Z is
/// ⌘Z on a German QWERTZ shed too (whose ANSI "z" position types "y").
fn keycode(key: Key) -> u16 {
    if let Key::Char(c) = key
        && let Some(&code) = LAYOUT_KEYCODES.get().and_then(|map| map.get(&c))
    {
        return code;
    }
    ansi_keycode(key)
}

/// macOS virtual key codes on the ANSI (US) layout. Named and function keys are the same on every
/// layout; for character keys this is the fallback when the shed's layout has no key for them.
fn ansi_keycode(key: Key) -> u16 {
    match key {
        Key::Enter => 36,
        Key::Tab => 48,
        Key::Backspace => 51,
        Key::Escape => 53,
        Key::Left => 123,
        Key::Right => 124,
        Key::Down => 125,
        Key::Up => 126,
        Key::Space => 49,
        Key::Delete => 117,
        Key::Home => 115,
        Key::End => 119,
        Key::PageUp => 116,
        Key::PageDown => 121,
        Key::F(n) => match n {
            1 => 122,
            2 => 120,
            3 => 99,
            4 => 118,
            5 => 96,
            6 => 97,
            7 => 98,
            8 => 100,
            9 => 101,
            10 => 109,
            11 => 103,
            _ => 111, // 12: `Key::parse` accepts f1..f12 only.
        },
        Key::Char(c) => match c {
            'a' => 0,
            's' => 1,
            'd' => 2,
            'f' => 3,
            'h' => 4,
            'g' => 5,
            'z' => 6,
            'x' => 7,
            'c' => 8,
            'v' => 9,
            'b' => 11,
            'q' => 12,
            'w' => 13,
            'e' => 14,
            'r' => 15,
            'y' => 16,
            't' => 17,
            '1' => 18,
            '2' => 19,
            '3' => 20,
            '4' => 21,
            '6' => 22,
            '5' => 23,
            '=' => 24,
            '9' => 25,
            '7' => 26,
            '-' => 27,
            '8' => 28,
            '0' => 29,
            ']' => 30,
            'o' => 31,
            'u' => 32,
            '[' => 33,
            'i' => 34,
            'p' => 35,
            'l' => 37,
            'j' => 38,
            '\'' => 39,
            'k' => 40,
            ';' => 41,
            '\\' => 42,
            ',' => 43,
            '/' => 44,
            'n' => 45,
            'm' => 46,
            '.' => 47,
            '`' => 50,
            // `Key::parse` accepts nothing else.
            _ => 49,
        },
    }
}

/// Reads which key types which character on the shed's current keyboard layout (Text Input Sources
/// and `UCKeyTranslate`, no modifiers). Call once at startup on the main thread: on macOS 14+ the TIS
/// calls crash anywhere else. Without it (or for characters the layout has no plain key for),
/// character keys use the ANSI key codes. A layout switch takes effect after a daemon restart.
pub fn init_keyboard_layout() {
    // SAFETY: plain query of the calling thread.
    if unsafe { libc::pthread_main_np() } != 1 {
        eprintln!("[input] keyboard layout not read (not on the main thread); shortcuts use US key positions");
        return;
    }
    match read_layout_keycodes() {
        Some(map) => {
            let _ = LAYOUT_KEYCODES.set(map);
        }
        None => eprintln!("[input] keyboard layout unreadable; shortcuts use US key positions"),
    }
}

fn read_layout_keycodes() -> Option<HashMap<char, u16>> {
    use core_foundation::base::{CFRelease, CFTypeRef};
    use core_foundation::data::{CFDataGetBytePtr, CFDataRef};
    use core_foundation::string::CFStringRef;
    use std::ffi::c_void;

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        static kTISPropertyUnicodeKeyLayoutData: CFStringRef;
        fn TISCopyCurrentKeyboardLayoutInputSource() -> CFTypeRef;
        fn TISGetInputSourceProperty(source: CFTypeRef, key: CFStringRef) -> *const c_void;
        fn LMGetKbdType() -> u8;
        #[allow(clippy::too_many_arguments)]
        fn UCKeyTranslate(
            layout: *const c_void,
            key_code: u16,
            key_action: u16,
            modifier_key_state: u32,
            keyboard_type: u32,
            options: u32,
            dead_key_state: *mut u32,
            max_length: usize,
            actual_length: *mut usize,
            chars: *mut u16,
        ) -> i32;
    }
    const KEY_ACTION_DISPLAY: u16 = 3; // kUCKeyActionDisplay
    const NO_DEAD_KEYS: u32 = 1; // kUCKeyTranslateNoDeadKeysMask

    // SAFETY: main thread (checked by the caller). The source is released below; the layout data
    // is owned by it (get rule) and only read while the source is alive.
    unsafe {
        let source = TISCopyCurrentKeyboardLayoutInputSource();
        if source.is_null() {
            return None;
        }
        let data = TISGetInputSourceProperty(source, kTISPropertyUnicodeKeyLayoutData) as CFDataRef;
        let layout = if data.is_null() { std::ptr::null() } else { CFDataGetBytePtr(data) };
        let mut map = HashMap::new();
        if !layout.is_null() {
            let keyboard_type = u32::from(LMGetKbdType());
            // Lower codes first, so the main keys win over the keypad's digits and . / - =.
            for code in 0..128u16 {
                let (mut dead, mut len, mut chars) = (0u32, 0usize, [0u16; 4]);
                let status = UCKeyTranslate(
                    layout.cast(), code, KEY_ACTION_DISPLAY, 0, keyboard_type, NO_DEAD_KEYS,
                    &mut dead, chars.len(), &mut len, chars.as_mut_ptr(),
                );
                if status != 0 || len != 1 {
                    continue;
                }
                if let Some(c) = char::from_u32(u32::from(chars[0])).filter(char::is_ascii_graphic) {
                    map.entry(c.to_ascii_lowercase()).or_insert(code);
                }
            }
        }
        CFRelease(source);
        (!map.is_empty()).then_some(map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ansi_fallback_covers_every_accepted_key() {
        let chars = ('a'..='z').chain('0'..='9').chain(crate::protocol::PUNCTUATION_KEYS.chars());
        let mut seen = HashMap::new();
        for c in chars {
            let key = Key::parse(&c.to_string()).expect("accepted key");
            let code = ansi_keycode(key);
            assert_ne!(code, 49, "{c:?} fell through to the default");
            assert_eq!(seen.insert(code, c), None, "{c:?} shares key code {code}");
        }
        assert_eq!(seen.len(), 26 + 10 + 11);
    }

    #[test]
    fn ansi_keycodes() {
        assert_eq!(ansi_keycode(Key::Char('a')), 0);
        assert_eq!(ansi_keycode(Key::Char('c')), 8);
        assert_eq!(ansi_keycode(Key::Char('z')), 6);
        assert_eq!(ansi_keycode(Key::Char('y')), 16);
        assert_eq!(ansi_keycode(Key::Char('/')), 44);
        assert_eq!(ansi_keycode(Key::Char('`')), 50);
        assert_eq!(ansi_keycode(Key::Char('\\')), 42);
        assert_eq!(ansi_keycode(Key::F(1)), 122);
        assert_eq!(ansi_keycode(Key::F(5)), 96);
        assert_eq!(ansi_keycode(Key::F(12)), 111);
        assert_eq!(ansi_keycode(Key::Enter), 36);
    }
}
