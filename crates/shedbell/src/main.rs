//! Shedbell: when an agent on this machine needs a human, ring their phone and hand them the window.
//!
//! `shedbell` (or `shedbell daemon`) runs the daemon; it must run from the signed Shedbell.app so
//! macOS ties Screen Recording and Accessibility grants to a stable identity.
//! `shedbell mcp` is the MCP server agents start. `shedbell request "<reason>" [--app A] [--title T]`
//! creates a request from the shell and waits for the outcome.

mod api;
mod approval;
#[cfg_attr(target_os = "linux", path = "linux/capture.rs")]
mod capture;
#[cfg_attr(target_os = "linux", path = "linux/clipboard.rs")]
mod clipboard;
#[cfg_attr(target_os = "linux", path = "linux/focus.rs")]
mod focus;
mod hook;
#[cfg_attr(target_os = "linux", path = "linux/input.rs")]
mod input;
mod mcp;
mod net;
mod power;
mod protocol;
mod push;
mod session;
mod stats;
mod status;
mod store;
mod tailscale;
#[cfg_attr(target_os = "linux", path = "linux/window.rs")]
mod window;

use std::net::SocketAddr;
use std::sync::Arc;

use serde_json::json;

const LOCAL_PORT: u16 = 8641;
const USAGE: &str = "shedbell: ring the owner's iPhone when an agent needs a human

  shedbell request \"<reason>\" [--app APP] [--title TITLE] [--login] [--wait SECONDS]
      Ask the human to act on a window (sign-in, 2FA, consent, dialog).
      Prints the final request as JSON: status resolved | declined | cancelled, note, answer.
  shedbell mcp          MCP server (stdio) with request_human / wait_for_human / cancel_human_request
  shedbell hook claude  Claude Code hook (reads the event on stdin)
  shedbell permissions  Screen Recording / Accessibility as seen by a fresh process
  shedbell daemon       the background service (started by Shedbell.app)";
const TAILNET_PORT: u16 = 8640;

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("daemon") => daemon().await,
        Some("mcp") => mcp::serve().await,
        Some("request") => request(&args[1..]).await,
        Some("hook") => hook::run(&args[1..]).await,
        // A fresh process sees permission changes; a running one keeps what it had at launch.
        Some("permissions") => println!("{}", serde_json::to_string(&status::permissions()).unwrap_or_default()),
        Some("--help" | "-h" | "help") => println!("{USAGE}"),
        Some(other) => {
            eprintln!("unknown command {other}\n\n{USAGE}");
            std::process::exit(2);
        }
    }
}

async fn daemon() {
    str0m::crypto::from_feature_flags().install_process_default();
    #[cfg(target_os = "macos")]
    capture::init_core_graphics();
    // Permission prompts belong to the Mac app's onboarding; the daemon only reports.
    let granted = status::permissions();
    if !granted.accessibility {
        #[cfg(target_os = "macos")]
        println!("[setup] Accessibility not granted yet: allow Shedbell in System Settings → Privacy & Security → Accessibility");
        #[cfg(target_os = "linux")]
        println!("[setup] Wayland session unavailable: start Shedbell in your Hyprland user session");
    }
    if !granted.screen_recording {
        #[cfg(target_os = "macos")]
        println!("[setup] Screen Recording not granted yet: allow Shedbell in System Settings → Privacy & Security → Screen & System Audio Recording");
        #[cfg(target_os = "linux")]
        println!("[setup] Screen capture unavailable: check the Wayland session and wf-recorder installation");
    }
    // The local API must come up even without Tailscale so the Mac app can show what's missing.
    let local = match tokio::net::TcpListener::bind(("127.0.0.1", LOCAL_PORT)).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("cannot bind 127.0.0.1:{LOCAL_PORT} ({e}); is another Shedbell running?");
            std::process::exit(3);
        }
    };
    let tailscale = tailscale::Tailscale::new();
    tailscale.refresh().await;
    match tailscale.node() {
        Some(node) => println!("[setup] owner {} · tailnet {}:{TAILNET_PORT} · local 127.0.0.1:{LOCAL_PORT}", node.owner_login, node.ip),
        None => println!("[setup] {} · local 127.0.0.1:{LOCAL_PORT} · waiting for the tailnet", tailscale.status().error.unwrap_or_default()),
    }
    let app = Arc::new(api::App {
        store: store::Store::with_history(push::config_dir().join("history.jsonl")),
        sessions: session::Sessions::new(window::WindowWatcher::spawn()),
        push: push::Push::load(),
        awake: power::StayAwake::default(),
        tailscale,
    });
    write_pid_file();
    tokio::spawn(watch_agents(app.clone()));

    let local_server = axum::serve(local, api::local(app.clone()));
    let (served, watched) = tokio::join!(local_server, serve_tailnet(app));
    if let Err(e) = served {
        eprintln!("server error: {e}");
    }
    watched
}

/// Serves the tailnet API on our tailnet address once Tailscale is up, and keeps the node
/// information fresh so status and pairing reflect Tailscale going away or coming back.
async fn serve_tailnet(app: Arc<api::App>) {
    let mut bound: Option<std::net::IpAddr> = None;
    let mut servers = tokio::task::JoinSet::new();
    loop {
        let node = app.tailscale.node();
        if let Some(node) = node.filter(|n| bound != Some(n.ip)) {
            let addr = SocketAddr::new(node.ip, TAILNET_PORT);
            match tokio::net::TcpListener::bind(addr).await {
                Ok(listener) => {
                    println!("[setup] tailnet API listening on {addr} (owner {})", node.owner_login);
                    servers.abort_all();
                    bound = Some(node.ip);
                    let service = api::tailnet(app.clone()).into_make_service_with_connect_info::<SocketAddr>();
                    servers.spawn(async move {
                        if let Err(e) = axum::serve(listener, service).await {
                            eprintln!("tailnet server error: {e}");
                        }
                    });
                }
                Err(e) => println!("[setup] cannot bind {addr} yet: {e}"),
            }
        }
        let up = app.tailscale.node().is_some();
        tokio::time::sleep(if up { tailscale::REFRESH_UP } else { tailscale::REFRESH_DOWN }).await;
        if app.tailscale.refresh().await {
            match app.tailscale.node() {
                Some(n) => println!("[tailscale] up: {} as {}", n.ip, n.owner_login),
                None => {
                    println!("[tailscale] down: {}", app.tailscale.status().error.unwrap_or_default());
                    // Rebind when it returns: a listener on a vanished address is not trustworthy.
                    servers.abort_all();
                    bound = None;
                }
            }
        }
    }
}

/// Opt-in (`stay_awake_while_agents=1` in `~/.shedbell/flags`, the Mac app's "Stay reachable while
/// agents work"): keep the display awake while Claude Code or Codex worked in the last 10 minutes,
/// so the Mac doesn't lock itself before an agent needs the human.
async fn watch_agents(app: Arc<api::App>) {
    const WINDOW: std::time::Duration = std::time::Duration::from_secs(600);
    let mut last_seen: Option<std::time::Instant> = None;
    loop {
        let enabled = net::flag("stay_awake_while_agents", false);
        // Look back only a minute each time and remember the last sighting: one scan that misses a
        // write (busy disk, a file rotating) must not let the display sleep.
        if enabled && tokio::task::spawn_blocking(|| power::agents_active(std::time::Duration::from_secs(90))).await.unwrap_or(false) {
            last_seen = Some(std::time::Instant::now());
        }
        let wanted = enabled && last_seen.is_some_and(|t| t.elapsed() < WINDOW);
        app.awake.set_agents(wanted);
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
    }
}

/// `~/.shedbell/daemon.pid`, so the Mac app can stop a daemon left behind by an older install.
fn write_pid_file() {
    let dir = push::config_dir();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join("daemon.pid"), std::process::id().to_string());
}

/// `shedbell request "<reason>" [--app A] [--title T] [--login] [--wait SECONDS]`
async fn request(args: &[String]) {
    // `--help` must not become a request (an agent once rang the phone with reason "--help").
    let Some(reason) = args.first().filter(|r| !r.starts_with('-')) else {
        eprintln!("usage: shedbell request \"<reason>\" [--app A] [--title T] [--login] [--wait SECONDS]");
        std::process::exit(2);
    };
    let flag = |name: &str| {
        args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
    };
    let client = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{LOCAL_PORT}/v1/requests");
    let created: serde_json::Value = match client
        .post(&base)
        .json(&json!({
            "reason": reason, "app": flag("--app"), "title": flag("--title"), "agent": "shell",
            "login": args[1..].iter().any(|a| a == "--login"),
        }))
        .send()
        .await
    {
        Ok(r) => r.json().await.unwrap_or_default(),
        Err(e) => {
            eprintln!("daemon not reachable: {e}");
            std::process::exit(1);
        }
    };
    let id = created["id"].as_str().unwrap_or_default();
    println!("created {id}, waiting…");
    let wait: u64 = flag("--wait").and_then(|w| w.parse().ok()).unwrap_or(300);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(wait);
    let mut outage_started: Option<std::time::Instant> = None;
    // The daemon may restart (an update) while we wait; requests survive that, so ride it out.
    let done: serde_json::Value = loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now()).as_secs().max(1);
        match client.get(format!("{base}/{id}/wait?timeout_s={remaining}")).send().await {
            Ok(response) => break response.json().await.unwrap_or_default(),
            Err(e) => {
                let since = *outage_started.get_or_insert_with(std::time::Instant::now);
                if since.elapsed() > std::time::Duration::from_secs(60) {
                    eprintln!("daemon not reachable: {e}");
                    std::process::exit(1);
                }
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            }
        }
    };
    println!("{done}");
}
