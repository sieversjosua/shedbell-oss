//! `shedbell doctor`: the Linux counterpart of the Mac app's setup window. What works on this shed,
//! and for anything that doesn't, the one thing to do about it.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// `~/.config/<name>` files the Chrome and Chromium launchers read their flags from.
const FLAG_FILES: [&str; 2] = ["chrome-flags.conf", "chromium-flags.conf"];
const ACCESSIBILITY_FLAG: &str = "--force-renderer-accessibility";

#[derive(Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub ok: bool,
    /// How to fix it, when it isn't ok.
    pub fix: String,
}

fn check(name: impl Into<String>, ok: bool, fix: &str) -> Check {
    Check { name: name.into(), ok, fix: if ok { String::new() } else { fix.to_string() } }
}

fn on_path(tool: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(tool).is_file()))
}

fn render_device() -> bool {
    std::fs::read_dir("/dev/dri").into_iter().flatten().flatten()
        .any(|e| e.file_name().to_string_lossy().starts_with("renderD"))
}

fn flag_is_set() -> bool {
    let Some(home) = crate::push::config_dir().parent().map(Path::to_path_buf) else { return false };
    FLAG_FILES.iter().any(|file| {
        std::fs::read_to_string(home.join(".config").join(file)).is_ok_and(|text| text.contains(ACCESSIBILITY_FLAG))
    })
}

pub fn checks() -> Vec<Check> {
    let granted = crate::status::permissions();
    let mut checks = vec![
        check("Hyprland session", granted.accessibility && crate::window::command(&["version"]).is_ok(),
            "Start Shedbell inside the Hyprland session: systemctl --user import-environment WAYLAND_DISPLAY HYPRLAND_INSTANCE_SIGNATURE XDG_RUNTIME_DIR, then restart shedbell.service"),
        check("Screen capture (wf-recorder)", crate::capture::recorder().is_some(), "Install wf-recorder"),
        check("Hardware video encoding", render_device(), "No GPU render device: streams fall back to software H.264"),
        check("Typing (virtual keyboard)", crate::keyboard::Keyboard::connect().is_ok(), "The compositor must support zwp_virtual_keyboard_v1"),
        check("Clipboard (wl-clipboard)", on_path("wl-copy") && on_path("wl-paste"), "Install wl-clipboard"),
        check("Accessibility bus (AT-SPI)", crate::atspi::connected(), "Install at-spi2-core"),
        check("Passkeys from the iPhone", crate::security_key::available(),
            "Run scripts/install-linux.sh: it prints the one command that needs root"),
        check("Saved logins in Chrome", flag_is_set(), "Run scripts/install-linux.sh, then restart Chrome"),
    ];
    for (class, pid) in crate::window::browsers() {
        checks.push(check(format!("{class} readable (process {pid})"), crate::atspi::readable(pid),
            "Quit this browser and open it from its launcher: it runs without the accessibility flag, so fills are refused. A browser started by a script needs --force-renderer-accessibility=form-controls itself"));
    }
    checks
}

/// Prints the daemon's checks; exits 1 if something needs attention.
pub async fn run(port: u16) {
    let url = format!("http://127.0.0.1:{port}");
    let get = |path: &str| reqwest::get(format!("{url}{path}"));
    let checks: Vec<Check> = match get("/v1/doctor").await {
        Ok(response) => response.json().await.unwrap_or_default(),
        Err(e) => {
            println!("✗ Shedbell service: not reachable ({e})\n  systemctl --user restart shedbell.service");
            std::process::exit(1);
        }
    };
    let status: serde_json::Value = match get("/v1/status").await {
        Ok(response) => response.json().await.unwrap_or_default(),
        Err(_) => serde_json::Value::Null,
    };
    let tailscale = status["tailscale"]["ok"].as_bool().unwrap_or(false);
    let devices = status["push"]["devices"].as_u64().unwrap_or(0);
    let extra = [
        check("Tailscale", tailscale, "Sign in to Tailscale with the same account as your iPhone"),
        check("iPhone paired", devices > 0, "On the iPhone: Settings → Add by Address"),
    ];
    let mut healthy = true;
    for c in checks.iter().chain(&extra) {
        println!("{} {}", if c.ok { "✓" } else { "✗" }, c.name);
        if !c.ok {
            healthy = false;
            println!("  {}", c.fix);
        }
    }
    if !healthy {
        std::process::exit(1);
    }
}
