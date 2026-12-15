//! Hyprland's virtual keyboard and pointer protocols. No root process or uinput device needed.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

use enigo::{Axis, Direction, Enigo, Mouse, Settings};

use crate::protocol::{Button, InputMessage, Key, Modifier, PointerPhase};
use crate::window::Rect;

/// The shed's own clipboard is restored this long after a paste.
const CLIPBOARD_RESTORE_AFTER: Duration = Duration::from_millis(1500);

#[derive(Default)]
pub struct Injector {
    connection: Option<Enigo>,
    held: Option<Button>,
    scroll: (f64, f64),
}

impl Injector {
    pub fn apply(&mut self, message: InputMessage, frame: Rect) -> Result<(), String> {
        if self.connection.is_none() {
            self.connection = Some(Enigo::new(&Settings::default()).map_err(|e| e.to_string())?);
        }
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
            InputMessage::Text { s } | InputMessage::Fill { s, .. } => type_text(&s)?,
            // The session types logins field by field (it checks each field first).
            InputMessage::Login { .. } => return Err("login goes through the session".into()),
            InputMessage::Paste { s } => {
                crate::clipboard::paste(&s, CLIPBOARD_RESTORE_AFTER, || press("v", &[Modifier::Cmd]))?;
            }
            InputMessage::Key { k, mods } => press(&keysym(k), &mods)?,
        }
        Ok(())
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

/// Presses a key chord. The phone's ⌘ is Ctrl here, except that a terminal copies and pastes with
/// Ctrl+Shift: a plain Ctrl+C from "copy" would interrupt whatever runs in it.
fn press(key: &str, mods: &[Modifier]) -> Result<(), String> {
    let clipboard_chord = matches!(key, "c" | "v") && mods.iter().any(|m| matches!(m, Modifier::Cmd));
    let terminal = clipboard_chord && crate::window::front_is_terminal();
    let held = chord_modifiers(mods, terminal);
    let mut command = Command::new(keyboard());
    for modifier in &held {
        command.args(["-M", modifier]);
    }
    command.args(["-k", key]);
    for modifier in held.iter().rev() {
        command.args(["-m", modifier]);
    }
    if !command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .status().map_err(|e| format!("wtype: {e}"))?.success() {
        return Err("Wayland keyboard input failed".into());
    }
    Ok(())
}

fn chord_modifiers(mods: &[Modifier], terminal: bool) -> Vec<&'static str> {
    let mut held: Vec<&str> = mods.iter().map(|modifier| match modifier {
        Modifier::Cmd | Modifier::Ctrl => "ctrl",
        Modifier::Shift => "shift",
        Modifier::Alt => "alt",
    }).collect();
    if terminal && !held.contains(&"shift") {
        held.push("shift");
    }
    held
}

/// XKB keysym name for wtype's `-k`.
fn keysym(key: Key) -> String {
    let name = match key {
        Key::Enter => "Return", Key::Backspace => "BackSpace", Key::Tab => "Tab",
        Key::Escape => "Escape", Key::Left => "Left", Key::Right => "Right",
        Key::Up => "Up", Key::Down => "Down", Key::Space => "space", Key::Delete => "Delete",
        Key::Home => "Home", Key::End => "End", Key::PageUp => "Page_Up",
        Key::PageDown => "Page_Down",
        Key::F(n) => return format!("F{n}"),
        Key::Char('`') => "grave", Key::Char('-') => "minus", Key::Char('=') => "equal",
        Key::Char('[') => "bracketleft", Key::Char(']') => "bracketright",
        Key::Char('\\') => "backslash", Key::Char(';') => "semicolon",
        Key::Char('\'') => "apostrophe", Key::Char(',') => "comma", Key::Char('.') => "period",
        Key::Char('/') => "slash",
        // Letters and digits are their own keysym names.
        Key::Char(c) => return c.to_string(),
    };
    name.into()
}

fn type_text(text: &str) -> Result<(), String> {
    // wtype installs the whole Unicode keymap before typing. Enigo's changing keymap can lose
    // characters in Chromium on Hyprland. stdin keeps passwords/codes out of process arguments.
    let mut child = Command::new(keyboard())
        .args(["-d", "4", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("wtype: {e}"))?;
    let written = child
        .stdin
        .take()
        .ok_or("wtype input pipe unavailable")
        .and_then(|mut stdin| {
            stdin
                .write_all(text.as_bytes())
                .map_err(|_| "wtype input pipe failed")
        });
    if let Err(e) = written {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e.into());
    }
    if !child.wait().map_err(|e| e.to_string())?.success() {
        return Err("Wayland text input failed".into());
    }
    Ok(())
}

pub fn keyboard() -> std::path::PathBuf {
    let local = crate::push::home_dir().join(".local/share/shedbell/deps/usr/bin/wtype");
    if local.is_file() {
        local
    } else {
        "wtype".into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminals_copy_and_paste_with_shift() {
        assert_eq!(chord_modifiers(&[Modifier::Cmd], false), ["ctrl"]);
        assert_eq!(chord_modifiers(&[Modifier::Cmd], true), ["ctrl", "shift"]);
        assert_eq!(chord_modifiers(&[Modifier::Cmd, Modifier::Shift], true), ["ctrl", "shift"]);
    }
}
