//! Hyprland's virtual keyboard and pointer protocols. No root process or uinput device needed.

use std::time::Duration;

use enigo::{Axis, Direction, Enigo, Mouse, Settings};

use crate::keyboard::Keyboard;
use crate::protocol::{Button, InputMessage, Key, Modifier, PointerPhase};
use crate::window::Rect;

/// The shed's own clipboard is restored this long after a paste.
const CLIPBOARD_RESTORE_AFTER: Duration = Duration::from_millis(1500);

#[derive(Default)]
pub struct Injector {
    connection: Option<Enigo>,
    keyboard: Option<Keyboard>,
    held: Option<Button>,
    scroll: (f64, f64),
}

impl Injector {
    /// Connects ahead of the first input. Both devices bring a keyboard, and the window loses its
    /// focus for a moment as each joins: a key sent right then is lost.
    pub fn prepare(&mut self) -> Result<(), String> {
        if self.connection.is_none() {
            self.connection = Some(Enigo::new(&Settings::default()).map_err(|e| e.to_string())?);
            self.keyboard()?;
        }
        Ok(())
    }

    pub fn apply(&mut self, message: InputMessage, frame: Rect) -> Result<(), String> {
        self.prepare()?;
        let enigo = self
            .connection
            .as_mut()
            .ok_or("Wayland input unavailable")?;
        let at = |x: f64, y: f64| {
            (
                (frame.x + x.clamp(0.0, 1.0) * (frame.width - 1.0)) as i32,
                (frame.y + y.clamp(0.0, 1.0) * (frame.height - 1.0)) as i32,
            )
        };
        match message {
            InputMessage::Pointer { phase, x, y, button } => {
                let (x, y) = at(x, y);
                // hyprctl uses compositor layout coordinates, including fractional display scale.
                // enigo's absolute movement uses physical output pixels, so warp through Hyprland.
                crate::window::command(&["dispatch", &format!("hl.dsp.cursor.move({{x={x},y={y}}})")])?;
                let button_key = match button { Button::Left => enigo::Button::Left, Button::Right => enigo::Button::Right };
                match phase {
                    PointerPhase::Down => {
                        enigo.button(button_key, Direction::Press).map_err(|e| e.to_string())?;
                        self.held = Some(button);
                    }
                    PointerPhase::Up => {
                        enigo.button(button_key, Direction::Release).map_err(|e| e.to_string())?;
                        self.held = None;
                    }
                    PointerPhase::Move => {}
                }
            }
            InputMessage::Scroll { x, y, dx, dy, .. } => {
                let (x, y) = at(x, y);
                crate::window::command(&["dispatch", &format!("hl.dsp.cursor.move({{x={x},y={y}}})")])?;
                self.scroll.0 += dx * frame.width / 40.0;
                self.scroll.1 += dy * frame.height / 40.0;
                for (carry, axis) in [(&mut self.scroll.0, Axis::Horizontal), (&mut self.scroll.1, Axis::Vertical)] {
                    let lines = carry.trunc() as i32;
                    if lines != 0 {
                        enigo.scroll(lines, axis).map_err(|e| e.to_string())?;
                        *carry -= f64::from(lines);
                    }
                }
            }
            // The session checked the focused field before handing a fill over.
            InputMessage::Text { s } | InputMessage::Fill { s, .. } => self.keyboard()?.type_text(&s)?,
            // The session types logins field by field (it checks each field first).
            InputMessage::Login { .. } | InputMessage::Bye => return Err("goes through the session".into()),
            InputMessage::Paste { s } => {
                crate::clipboard::paste(&s, CLIPBOARD_RESTORE_AFTER, || {
                    let mods = chord(Key::Char('v'), &[Modifier::Cmd]);
                    self.keyboard()?.press(Key::Char('v'), &mods)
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
        if let (Some(enigo), Some(button)) = (self.connection.as_mut(), self.held.take()) {
            let button = match button {
                Button::Left => enigo::Button::Left,
                Button::Right => enigo::Button::Right,
            };
            let _ = enigo.button(button, Direction::Release);
        }
    }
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
    fn terminals_copy_and_paste_with_shift() {
        use Modifier::{Cmd, Shift};
        assert_eq!(chord_modifiers(&[Cmd], false), [Cmd]);
        assert_eq!(chord_modifiers(&[Cmd], true), [Cmd, Shift]);
        assert_eq!(chord_modifiers(&[Cmd, Shift], true), [Cmd, Shift]);
    }
}
