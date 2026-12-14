//! Shed status and pairing for the Mac app (`GET /v1/status`, `GET /v1/pairing`; docs/protocol.md).

use std::sync::OnceLock;

use serde::Serialize;

use crate::api::App;
use crate::tailscale::TailscaleStatus;

#[derive(Serialize)]
pub struct Status {
    pub version: &'static str,
    pub tailscale: TailscaleStatus,
    pub permissions: Permissions,
    pub push: PushStatus,
    pub pending: usize,
    pub session_active: bool,
    /// "Stay reachable while agents work": whether it's on, and whether it's holding the display now.
    pub stay_awake: StayAwakeStatus,
}

#[derive(Serialize)]
pub struct StayAwakeStatus {
    pub while_agents: bool,
    pub agents_working: bool,
}

#[derive(Serialize)]
pub struct Permissions {
    pub screen_recording: bool,
    pub accessibility: bool,
}

#[derive(Serialize)]
pub struct PushStatus {
    pub mode: &'static str,
    pub devices: usize,
}

#[derive(Serialize)]
pub struct Pairing {
    pub url: String,
}

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
}

pub fn status(app: &App) -> Status {
    Status {
        version: env!("CARGO_PKG_VERSION"),
        tailscale: app.tailscale.status(),
        permissions: permissions(),
        push: {
            let (mode, devices) = app.push.mode();
            PushStatus { mode, devices }
        },
        pending: app.store.list(false).len(),
        session_active: app.sessions.is_active(),
        stay_awake: StayAwakeStatus {
            while_agents: crate::net::flag("stay_awake_while_agents", false),
            agents_working: app.awake.agents_working(),
        },
    }
}

/// What macOS currently grants this process (and, via the responsible process, Shedbell.app).
/// Neither call prompts.
#[cfg(target_os = "macos")]
pub fn permissions() -> Permissions {
    // SAFETY: both are plain queries without arguments.
    unsafe {
        Permissions {
            screen_recording: CGPreflightScreenCaptureAccess(),
            accessibility: accessibility_sys::AXIsProcessTrusted(),
        }
    }
}

#[cfg(target_os = "linux")]
pub fn permissions() -> Permissions {
    let session = std::env::var_os("XDG_RUNTIME_DIR").zip(std::env::var_os("WAYLAND_DISPLAY"))
        .is_some_and(|(dir, display)| std::path::PathBuf::from(dir).join(display).exists());
    Permissions {
        accessibility: session,
        screen_recording: session && crate::capture::recorder().is_some(),
    }
}

/// The pairing URL from docs/protocol.md, or why there is none yet.
pub fn pairing(app: &App) -> Result<Pairing, String> {
    let node = app.tailscale.node().ok_or_else(|| {
        app.tailscale
            .status()
            .error
            .unwrap_or_else(|| "Tailscale is down".into())
    })?;
    let url = format!(
        "shedbell://pair?v=1&host={}&ip={}&name={}&owner={}",
        encode(&node.host),
        node.ip,
        encode(display_name()),
        encode(&node.owner_login)
    );
    Ok(Pairing { url })
}

/// The Mac's name from Sharing settings (cached: it needs a subprocess).
fn display_name() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        #[cfg(target_os = "macos")]
        let output = std::process::Command::new("/usr/sbin/scutil").args(["--get", "ComputerName"]).output();
        #[cfg(target_os = "linux")]
        let output = std::process::Command::new("hostname").output();
        output
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Shed".into())
    })
}

/// Percent-encodes everything outside the URL-unreserved set.
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::encode;

    #[test]
    fn encodes_reserved_characters() {
        assert_eq!(encode("Alex's Mac mini"), "Alex%27s%20Mac%20mini");
        assert_eq!(encode("me@github"), "me%40github");
        assert_eq!(encode("shed.tail1234.ts.net"), "shed.tail1234.ts.net");
    }
}
