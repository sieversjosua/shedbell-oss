//! Hyprland window selection and layout coordinates, shared by capture and input.

use std::collections::{HashMap, HashSet};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;

pub const SCREEN: &str = "Screen";

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Clone, Debug)]
pub struct Target {
    pub window_id: u32,
    pub pid: i32,
    pub app: String,
    pub title: String,
    pub frame: Rect,
}

#[derive(Clone, Deserialize)]
struct Client {
    address: String,
    pid: i32,
    class: String,
    title: String,
    at: [f64; 2],
    size: [f64; 2],
    mapped: bool,
    hidden: bool,
    monitor: i32,
}

#[derive(Clone, Deserialize)]
pub struct Monitor {
    id: i32,
    pub name: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale: f64,
    transform: u32,
    focused: bool,
}

impl Monitor {
    fn frame(&self) -> Rect {
        let (width, height) = if self.transform % 2 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        };
        Rect {
            x: self.x,
            y: self.y,
            width: width / self.scale,
            height: height / self.scale,
        }
    }
}

pub enum Source {
    Window(u32),
    Display(Monitor),
}

pub struct Filter {
    pub output: String,
    pub frame: Rect,
}

impl Source {
    pub fn filter(&self, _region: Option<Rect>) -> Result<(Filter, Option<Rect>), String> {
        let (monitor, frame) = match self {
            Source::Display(m) => (m.clone(), m.frame()),
            Source::Window(id) => {
                let c = clients()?
                    .into_iter()
                    .find(|c| window_id(&c.address) == Some(*id))
                    .ok_or("window is gone")?;
                let m = monitors()?
                    .into_iter()
                    .find(|m| m.id == c.monitor)
                    .ok_or("window has no active monitor")?;
                let frame = clipped_frame(&c, &m)?;
                (m, frame)
            }
        };
        // A cropped display includes transient menus and dialogs inside this rectangle.
        Ok((
            Filter {
                output: monitor.name,
                frame,
            },
            None,
        ))
    }
}

pub enum Choice<'a> {
    Hints {
        app: Option<&'a str>,
        title: Option<&'a str>,
        recent: &'a [u32],
    },
    Window(u32),
    Screen,
}

pub fn command(args: &[&str]) -> Result<String, String> {
    let output = Command::new("hyprctl")
        .args(args)
        .output()
        .map_err(|e| format!("hyprctl: {e}"))?;
    if !output.status.success()
        || String::from_utf8_lossy(&output.stdout)
            .trim_start()
            .starts_with("error:")
    {
        return Err(format!(
            "hyprctl failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn monitors() -> Result<Vec<Monitor>, String> {
    serde_json::from_str(&command(&["-j", "monitors"])?).map_err(|e| e.to_string())
}

fn clients() -> Result<Vec<Client>, String> {
    let mut clients: Vec<Client> =
        serde_json::from_str(&command(&["-j", "clients"])?).map_err(|e| e.to_string())?;
    clients.retain(|c| c.mapped && !c.hidden && c.size[0] > 0.0 && c.size[1] > 0.0);
    // The phone protocol uses u32 window IDs, Hyprland uses pointer strings. Reject collisions
    // rather than risk switching to a different window when their low 32 bits match.
    let mut ids = HashSet::new();
    for c in &clients {
        let id = window_id(&c.address).ok_or("invalid Hyprland window address")?;
        if id == 0 || !ids.insert(id) {
            return Err(
                "Hyprland window addresses cannot be represented uniquely in this session".into(),
            );
        }
    }
    Ok(clients)
}

fn window_id(address: &str) -> Option<u32> {
    u64::from_str_radix(address.strip_prefix("0x")?, 16)
        .ok()
        .map(|id| (id & u64::from(u32::MAX)) as u32)
}

fn clipped_frame(c: &Client, m: &Monitor) -> Result<Rect, String> {
    let screen = m.frame();
    let x = c.at[0].max(screen.x);
    let y = c.at[1].max(screen.y);
    let right = (c.at[0] + c.size[0]).min(screen.x + screen.width);
    let bottom = (c.at[1] + c.size[1]).min(screen.y + screen.height);
    if right <= x || bottom <= y {
        return Err("window is outside its monitor".into());
    }
    Ok(Rect {
        x,
        y,
        width: right - x,
        height: bottom - y,
    })
}

fn target(c: &Client, monitors: &[Monitor]) -> Result<Target, String> {
    let monitor = monitors
        .iter()
        .find(|m| m.id == c.monitor)
        .ok_or("window has no active monitor")?;
    Ok(Target {
        window_id: window_id(&c.address).ok_or("invalid window address")?,
        pid: c.pid,
        app: c.class.clone(),
        title: c.title.clone(),
        frame: clipped_frame(c, monitor)?,
    })
}

pub fn resolve_source(choice: Choice<'_>) -> Result<(Source, Target), String> {
    if matches!(choice, Choice::Screen)
        || matches!(&choice, Choice::Hints { app: Some(app), .. } if app.eq_ignore_ascii_case(SCREEN))
    {
        let monitors = monitors()?;
        let m = monitors
            .iter()
            .find(|m| m.focused)
            .or_else(|| monitors.first())
            .ok_or("no active monitor")?
            .clone();
        let t = Target {
            window_id: 0,
            pid: 0,
            app: SCREEN.into(),
            title: m.name.clone(),
            frame: m.frame(),
        };
        return Ok((Source::Display(m), t));
    }
    let windows = clients()?;
    let active = command(&["-j", "activewindow"])
        .ok()
        .and_then(|s| serde_json::from_str::<Client>(&s).ok());
    let selected = match choice {
        Choice::Window(id) => windows
            .iter()
            .find(|c| window_id(&c.address) == Some(id))
            .ok_or("window is gone")?,
        Choice::Hints { app, title, recent } => {
            let matches = |c: &&Client| {
                app.is_none_or(|a| c.class.to_lowercase().contains(&a.to_lowercase()))
                    && title.is_none_or(|t| c.title.to_lowercase().contains(&t.to_lowercase()))
            };
            windows.iter().filter(matches).min_by_key(|c| {
                (recent.iter().position(|id| Some(*id) == window_id(&c.address)).unwrap_or(usize::MAX),
                 active.as_ref().is_none_or(|a| a.address != c.address))
            }).ok_or("no window matches the requested app/title; use its Hyprland class or choose Screen")?
        }
        Choice::Screen => unreachable!("handled above"),
    };
    let target = target(selected, &monitors()?)?;
    Ok((Source::Window(target.window_id), target))
}

#[derive(serde::Serialize)]
pub struct WindowInfo {
    pub id: u32,
    pub app: String,
    pub title: String,
}

pub fn list_real() -> Result<Vec<WindowInfo>, String> {
    clients()?
        .into_iter()
        .map(|c| {
            Ok(WindowInfo {
                id: window_id(&c.address).ok_or("invalid window address")?,
                app: c.class,
                title: c.title,
            })
        })
        .collect()
}

pub fn list() -> Result<Vec<serde_json::Value>, String> {
    let monitors = monitors()?;
    clients()?.iter().map(|c| {
        let t = target(c, &monitors)?;
        Ok(serde_json::json!({"id":t.window_id,"pid":t.pid,"app":t.app,"title":t.title,"layer":0,
            "frame":[t.frame.x,t.frame.y,t.frame.width,t.frame.height]}))
    }).collect()
}

pub fn current_frame(id: u32) -> Option<Rect> {
    let c = clients()
        .ok()?
        .into_iter()
        .find(|c| window_id(&c.address) == Some(id))?;
    target(&c, &monitors().ok()?).ok().map(|t| t.frame)
}

pub fn backing_scale() -> f64 {
    monitors()
        .ok()
        .and_then(|m| m.into_iter().find(|m| m.focused))
        .map_or(1.0, |m| m.scale)
}

pub fn raise(target: &Target) -> Result<(), String> {
    let c = clients()?
        .into_iter()
        .find(|c| window_id(&c.address) == Some(target.window_id))
        .ok_or("window is gone")?;
    command(&[
        "dispatch",
        &format!("hl.dsp.focus({{window=\"address:{}\"}})", c.address),
    ])
    .map(|_| ())
}

pub fn is_front(id: u32) -> bool {
    command(&["-j", "activewindow"])
        .ok()
        .and_then(|s| serde_json::from_str::<Client>(&s).ok())
        .is_some_and(|c| window_id(&c.address) == Some(id))
}

pub struct Popup {
    pub owner: String,
    pub frame: Rect,
}

pub fn resident_overlays() -> HashSet<u32> {
    HashSet::new()
}

pub fn popups(_target: &Target, _overlays: &HashSet<u32>) -> Vec<Popup> {
    // Capture already includes the desktop region, so popups do not need a separate source.
    Vec::new()
}

pub fn region_around(frame: Rect, _popups: &[Popup]) -> Rect {
    frame
}

pub struct WindowWatcher {
    seen: Mutex<HashMap<u32, (String, u64)>>,
}

impl WindowWatcher {
    pub fn spawn() -> Arc<Self> {
        let watcher = Arc::new(Self {
            seen: Mutex::new(HashMap::new()),
        });
        let polling = watcher.clone();
        std::thread::spawn(move || {
            let mut first = true;
            loop {
                if let Ok(windows) = list_real() {
                    let now = crate::protocol::now_ms();
                    let mut seen = polling
                        .seen
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    seen.retain(|id, _| windows.iter().any(|w| w.id == *id));
                    for w in windows {
                        match seen.get_mut(&w.id) {
                            Some((title, changed)) if *title != w.title => {
                                *title = w.title;
                                *changed = now;
                            }
                            Some(_) => {}
                            None => {
                                seen.insert(w.id, (w.title, if first { 0 } else { now }));
                            }
                        }
                    }
                    first = false;
                }
                std::thread::sleep(Duration::from_secs(2));
            }
        });
        watcher
    }

    pub fn changed_since(&self, since_ms: u64) -> Vec<u32> {
        let seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut recent: Vec<_> = seen
            .iter()
            .filter(|(_, (_, at))| *at > 0 && *at >= since_ms)
            .map(|(id, (_, at))| (*id, *at))
            .collect();
        recent.sort_by(|a, b| b.1.cmp(&a.1));
        recent.into_iter().map(|(id, _)| id).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fractional_scale_and_window_crop_use_layout_coordinates() {
        let monitor = Monitor {
            id: 1,
            name: "DP-5".into(),
            x: 0.0,
            y: 0.0,
            width: 3840.0,
            height: 2160.0,
            scale: 1.5,
            transform: 0,
            focused: true,
        };
        assert_eq!(monitor.frame().width, 2560.0);
        let client = Client {
            address: "0x55c2e4a224c0".into(),
            pid: 42,
            class: "test".into(),
            title: "test".into(),
            at: [2500.0, 30.0],
            size: [200.0, 100.0],
            mapped: true,
            hidden: false,
            monitor: 1,
        };
        assert_eq!(
            clipped_frame(&client, &monitor).unwrap(),
            Rect {
                x: 2500.0,
                y: 30.0,
                width: 60.0,
                height: 100.0
            }
        );
        assert_eq!(window_id(&client.address), Some(0xe4a224c0));
    }
}
