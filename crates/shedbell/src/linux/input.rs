//! Hyprland's virtual keyboard and pointer protocols. No root process or uinput device needed.

use std::time::Duration;

use crate::clipboard::Enter;
use crate::keyboard::Keyboard;
use crate::pointer::Pointer;
use crate::protocol::{Button, InputMessage, Key, Modifier, PointerPhase, ScrollPhase};
use crate::window::Rect;

/// The shed's own clipboard is restored this long after a paste.
const CLIPBOARD_RESTORE_AFTER: Duration = Duration::from_millis(1500);

/// Points Chromium scrolls per axis unit. Everyone else takes a trackpad's units as points.
const CHROMIUM_SCROLL: f64 = 8.0;

#[derive(Default)]
pub struct Injector {
    pointer: Option<Pointer>,
    keyboard: Option<Keyboard>,
    held: Option<Button>,
    /// Where the last scroll step put the pointer.
    scrolling_at: Option<(i32, i32)>,
    /// Whether that is a Chromium window.
    scrolling_chromium: bool,
    /// Parts of points not sent yet.
    scroll_rest: (f64, f64),
}

impl Injector {
    /// Connects ahead of the first input. The window loses its focus for a moment as the keyboard
    /// joins: a key sent right then is lost.
    pub fn prepare(&mut self) -> Result<(), String> {
        if self.pointer.is_none() {
            self.pointer = Some(Pointer::connect()?);
            self.keyboard()?;
        }
        Ok(())
    }

    pub fn apply(&mut self, message: InputMessage, frame: Rect) -> Result<(), String> {
        self.prepare()?;
        let result = self.send(message, frame);
        if result.is_err() {
            self.pointer = None; // Hyprland may have restarted: the next input connects anew.
        }
        result
    }

    fn send(&mut self, message: InputMessage, frame: Rect) -> Result<(), String> {
        let pointer = self.pointer.as_mut().ok_or("Wayland input unavailable")?;
        let at = |x: f64, y: f64| {
            (
                (frame.x + x.clamp(0.0, 1.0) * (frame.width - 1.0)) as i32,
                (frame.y + y.clamp(0.0, 1.0) * (frame.height - 1.0)) as i32,
            )
        };
        match message {
            InputMessage::Pointer { phase, x, y, button } => {
                let (x, y) = at(x, y);
                self.scrolling_at = None;
                // A click right behind a movement waits for the frame the browser starts for that,
                // 8 ms. The phone sends the movement when the finger lands, well before.
                if !is_at(x, y) {
                    move_to(x, y)?;
                }
                match phase {
                    PointerPhase::Down => {
                        pointer.button(button, true)?;
                        self.held = Some(button);
                    }
                    PointerPhase::Up => {
                        pointer.button(button, false)?;
                        self.held = None;
                    }
                    PointerPhase::Move => {}
                }
            }
            InputMessage::Scroll { x, y, dx, dy, phase } => {
                let place = at(x, y);
                if self.scrolling_at != Some(place) || phase == Some(ScrollPhase::Began) {
                    move_to(place.0, place.1)?;
                    self.scrolling_at = Some(place);
                    self.scroll_rest = (0.0, 0.0);
                    self.scrolling_chromium = crate::window::front().is_some_and(|(pid, _)| is_chromium(pid));
                }
                // Chromium drops fractions of a point, which adds up to content lagging behind the finger.
                let dx = whole(&mut self.scroll_rest.0, dx * frame.width);
                let dy = whole(&mut self.scroll_rest.1, dy * frame.height);
                if dx != 0.0 || dy != 0.0 {
                    let units = if self.scrolling_chromium { CHROMIUM_SCROLL } else { 1.0 };
                    pointer.scroll(dx / units, dy / units)?;
                }
            }
            // The session checked the focused field before handing a fill over.
            InputMessage::Text { s } | InputMessage::Fill { s, .. } => self.keyboard()?.type_text(&s)?,
            // The session types logins field by field (it checks each field first).
            InputMessage::Login { .. } | InputMessage::Bye | InputMessage::Passkeys | InputMessage::Passkey(_) => return Err("goes through the session".into()),
            InputMessage::Paste { s } => {
                crate::clipboard::paste(&s, CLIPBOARD_RESTORE_AFTER, |enter| match enter {
                    Enter::Shortcut => {
                        let mods = chord(Key::Char('v'), &[Modifier::Cmd]);
                        self.keyboard()?.press(Key::Char('v'), &mods)
                    }
                    Enter::Typed => self.keyboard()?.type_text(&s),
                })?;
            }
            InputMessage::Key { k, mods } => self.keyboard()?.press(k, &chord(k, &mods))?,
        }
        Ok(())
    }

    /// The session's keyboard; a new one if the compositor went away meanwhile.
    fn keyboard(&mut self) -> Result<&mut Keyboard, String> {
        if self.keyboard.as_mut().is_some_and(|keyboard| !keyboard.alive()) {
            self.keyboard = None;
        }
        match &mut self.keyboard {
            Some(keyboard) => Ok(keyboard),
            missing => Ok(missing.insert(Keyboard::connect()?)),
        }
    }
}

impl Drop for Injector {
    fn drop(&mut self) {
        if let (Some(pointer), Some(button)) = (self.pointer.as_mut(), self.held.take()) {
            let _ = pointer.button(button, false);
        }
    }
}

/// Adds `points` to `rest` and takes the whole ones out.
fn whole(rest: &mut f64, points: f64) -> f64 {
    *rest += points;
    let whole = rest.trunc();
    *rest -= whole;
    whole
}

/// Whether the process is a Chromium browser or an Electron app: both ship this file.
fn is_chromium(pid: i32) -> bool {
    std::fs::read_link(format!("/proc/{pid}/exe")).ok().is_some_and(|exe| {
        // Through the process' own root: a Flatpak sees other paths.
        let exe = std::path::Path::new(&format!("/proc/{pid}/root")).join(exe.strip_prefix("/").unwrap_or(&exe));
        exe.with_file_name("chrome_100_percent.pak").exists()
    })
}

fn is_at(x: i32, y: i32) -> bool {
    crate::window::command(&["cursorpos"]).is_ok_and(|now| now.trim() == format!("{x}, {y}"))
}

fn move_to(x: i32, y: i32) -> Result<(), String> {
    crate::window::command(&["dispatch", &format!("hl.dsp.cursor.move({{x={x},y={y}}})")]).map(|_| ())
}

/// The phone's ⌘ is Ctrl here, except that a terminal copies and pastes with Ctrl+Shift: a plain
/// Ctrl+C from "copy" would interrupt whatever runs in it.
fn chord(key: Key, mods: &[Modifier]) -> Vec<Modifier> {
    let clipboard = matches!(key, Key::Char('c' | 'v')) && mods.iter().any(|m| matches!(m, Modifier::Cmd));
    chord_modifiers(mods, clipboard && crate::window::front_is_terminal())
}

fn chord_modifiers(mods: &[Modifier], terminal: bool) -> Vec<Modifier> {
    let mut held = mods.to_vec();
    if terminal && !held.contains(&Modifier::Shift) {
        held.push(Modifier::Shift);
    }
    held
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_scrolling_loses_nothing() {
        let mut rest = 0.0;
        let steps: Vec<f64> = (0..8).map(|_| whole(&mut rest, 0.75)).collect();
        assert_eq!(steps, [0.0, 1.0, 1.0, 1.0, 0.0, 1.0, 1.0, 1.0]);
        assert_eq!(whole(&mut rest, -2.5), -2.0);
    }

    #[test]
    fn terminals_copy_and_paste_with_shift() {
        use Modifier::{Cmd, Shift};
        assert_eq!(chord_modifiers(&[Cmd], false), [Cmd]);
        assert_eq!(chord_modifiers(&[Cmd], true), [Cmd, Shift]);
        assert_eq!(chord_modifiers(&[Cmd, Shift], true), [Cmd, Shift]);
    }
}
