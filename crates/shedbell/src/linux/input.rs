//! Hyprland's virtual keyboard and pointer protocols. No root process or uinput device needed.

use std::io::Write;
use std::process::{Command, Stdio};

use enigo::{Axis, Direction, Enigo, Mouse, Settings};

use crate::protocol::{Button, InputMessage, Key, Modifier, PointerPhase};
use crate::window::Rect;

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
            InputMessage::Text { s } | InputMessage::Paste { s } => type_text(&s)?,
            InputMessage::Fill { .. } | InputMessage::Login { .. } => return Err("Saved-login filling requires secure field detection, which is not available on Linux yet".into()),
            InputMessage::Key { k, mods } => {
                let mut command = Command::new(keyboard());
                for modifier in &mods {
                    command.args(["-M", match modifier {
                        Modifier::Cmd | Modifier::Ctrl => "ctrl",
                        Modifier::Shift => "shift", Modifier::Alt => "alt",
                    }]);
                }
                let key = match k {
                    Key::Enter => "Return", Key::Backspace => "BackSpace", Key::Tab => "Tab",
                    Key::Escape => "Escape", Key::Left => "Left", Key::Right => "Right",
                    Key::Up => "Up", Key::Down => "Down", Key::A => "a", Key::C => "c",
                };
                command.args(["-k", key]);
                for modifier in mods.iter().rev() {
                    command.args(["-m", match modifier {
                        Modifier::Cmd | Modifier::Ctrl => "ctrl",
                        Modifier::Shift => "shift", Modifier::Alt => "alt",
                    }]);
                }
                if !command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
                    .status().map_err(|e| format!("wtype: {e}"))?.success() {
                    return Err("Wayland keyboard input failed".into());
                }
            }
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

fn keyboard() -> std::path::PathBuf {
    let local = crate::push::config_dir().join("../.local/share/shedbell/deps/usr/bin/wtype");
    if local.is_file() {
        local
    } else {
        "wtype".into()
    }
}
