//! Shedbell: when an agent on this machine needs a human, ring their phone and hand them the window.
//!
//! `shedbell` (or `shedbell daemon`) runs the daemon; it must run from the signed Shedbell.app so
//! macOS ties Screen Recording and Accessibility grants to a stable identity.
//! `shedbell mcp` is the MCP server agents start. `shedbell request "<reason>" [--app A] [--title T]`
//! creates a request from the shell and waits for the outcome.

mod api;
mod approval;
#[cfg(target_os = "linux")]
#[path = "linux/atspi.rs"]
mod atspi;
#[cfg(target_os = "linux")]
#[path = "linux/awake.rs"]
mod awake;
mod bonjour;
#[cfg_attr(target_os = "linux", path = "linux/capture.rs")]
mod capture;
#[cfg_attr(target_os = "linux", path = "linux/clipboard.rs")]
mod clipboard;
mod code_field;
#[cfg_attr(target_os = "linux", path = "linux/focus.rs")]
mod focus;
#[cfg(target_os = "linux")]
#[path = "linux/doctor.rs"]
mod doctor;
#[path = "../../shedbell-rx/src/echo.rs"]
mod echo;
#[path = "../../shedbell-rx/src/express.rs"]
mod express;
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod fido;
mod hello;
mod hook;
#[cfg_attr(target_os = "linux", path = "linux/input.rs")]
mod input;
#[cfg(target_os = "linux")]
#[path = "linux/keyboard.rs"]
mod keyboard;
mod lan;
mod log;
mod mcp;
mod net;
mod pastes;
#[cfg(target_os = "linux")]
#[path = "linux/pointer.rs"]
mod pointer;
mod power;
mod protocol;
mod push;
#[cfg(target_os = "linux")]
#[path = "linux/screencopy.rs"]
mod screencopy;
#[cfg(target_os = "linux")]
#[path = "linux/security_key.rs"]
mod security_key;
mod session;
#[cfg(target_os = "linux")]
#[path = "linux/sharpness.rs"]
mod sharpness;
mod stats;
mod status;
mod store;
mod sudo;
mod tailscale;
#[cfg(any(target_os = "linux", test))]
mod tool;
#[cfg(target_os = "linux")]
#[path = "linux/vaapi.rs"]
mod vaapi;
#[cfg_attr(target_os = "linux", path = "linux/window.rs")]
mod window;

use std::net::SocketAddr;
use std::sync::Arc;

use serde_json::json;

const USAGE: &str = "shedbell: ring the owner's iPhone when an agent needs a human

  shedbell request \"<reason>\" [--app APP] [--title TITLE] [--login] [--wait SECONDS] [--expires MINUTES]
      Ask the human to act on a window (sign-in, 2FA, consent, dialog).
      Prints the final request as JSON: status resolved | declined | cancelled, note, answer.
      Still pending after --wait? It stays on the phone: withdraw it when you no longer need it.
      It ends by itself after --expires, or 12 hours after the last wait.
  shedbell list         requests still open on this machine
  shedbell cancel ID…   withdraw requests nobody needs any more
  shedbell mcp          MCP server (stdio) with request_human / wait_for_human /
                        cancel_human_request / list_human_requests
  shedbell hook claude  Claude Code hook (reads the event on stdin)
  shedbell permissions  Screen Recording / Accessibility as seen by a fresh process
  shedbell doctor       Linux only: what works on this shed, and how to fix what doesn't
  shedbell tailscale    this machine's tailnet address as the daemon sees it (exit 1 if none)
  shedbell lan reset    new certificate for the local network path; every iPhone enrolls again
  shedbell sudo setup   save an iPhone key for sudo with Face ID or Touch ID and print the
                        remaining setup steps for the Linux host (apps/linux/README.md)
  shedbell daemon       the background service (started by Shedbell.app)

Development: SHEDBELL_HOME (instead of ~/.shedbell), SHEDBELL_LOCAL_PORT (8641),
SHEDBELL_TAILNET_PORT (8640), SHEDBELL_LAN_PORT (8642; session UDP uses the next 10 ports)
run a second daemon beside the installed one.";

/// A stop mid-session (systemd, a deploy) would leave the window in the phone's shape and a browser
/// without its bars: put it back first. What a crash leaves behind is put back on start.
#[cfg(target_os = "linux")]
async fn restore_on_stop() {
    let _ = tokio::task::spawn_blocking(window::restore_after_crash).await;
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut term), Ok(mut int)) = (signal(SignalKind::terminate()), signal(SignalKind::interrupt())) else {
        return;
    };
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
    let _ = tokio::task::spawn_blocking(window::restore_shape).await;
    std::process::exit(0);
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("daemon") => daemon().await,
        Some("mcp") => mcp::serve().await,
        Some("request") => request(&args[1..]).await,
        Some("list") => list_requests().await,
        Some("cancel") => cancel_requests(&args[1..]).await,
        Some("hook") => hook::run(&args[1..]).await,
        #[cfg(target_os = "macos")]
        Some("clipboard") => {
            if let Err(e) = clipboard::helper(&args[1..]) {
                eprintln!("clipboard: {e}");
                std::process::exit(1);
            }
        }
        Some("lan") => lan_command(&args[1..]).await,
        Some("sudo") => sudo_command(&args[1..]).await,
        // A fresh process sees permission changes; a running one keeps what it had at launch.
        Some("permissions") => println!("{}", serde_json::to_string(&status::permissions()).unwrap_or_default()),
        #[cfg(target_os = "linux")]
        Some("doctor") => doctor::run(net::local_port()).await,
        // The same probe the daemon runs. Release checks call it with the Mac app's bare
        // environment: from a terminal Tailscale's CLI behaves differently (see tailscale::run).
        Some("tailscale") => {
            let tailscale = tailscale::Tailscale::new();
            tailscale.refresh().await;
            let status = tailscale.status();
            println!("{}", serde_json::to_string(&status).unwrap_or_default());
            std::process::exit(if status.ok { 0 } else { 1 });
        }
        Some("--help" | "-h" | "help") => println!("{USAGE}"),
        Some(other) => {
            eprintln!("unknown command {other}\n\n{USAGE}");
            std::process::exit(2);
        }
    }
}

async fn daemon() {
    if let Err(e) = log::buffer() {
        eprintln!("[setup] the log is not buffered: {e}");
    }
    str0m::crypto::from_feature_flags().install_process_default();
    #[cfg(target_os = "macos")]
    {
        capture::init_core_graphics();
        // Still on the main thread here (nothing awaited yet), which the TIS calls require.
        input::init_keyboard_layout();
    }
    #[cfg(target_os = "linux")]
    atspi::start();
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
    let local_port = net::local_port();
    let local = match tokio::net::TcpListener::bind(("127.0.0.1", local_port)).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("cannot bind 127.0.0.1:{local_port} ({e}); is another Shedbell running?");
            std::process::exit(3);
        }
    };
    let tailscale = tailscale::Tailscale::new();
    tailscale.refresh().await;
    let tailnet_port = net::tailnet_port();
    match tailscale.node() {
        Some(node) => println!("[setup] owner {} · tailnet {}:{tailnet_port} · local 127.0.0.1:{local_port}", node.owner_login, node.ip),
        None => println!("[setup] {} · local 127.0.0.1:{local_port} · waiting for the tailnet", tailscale.status().error.unwrap_or_default()),
    }
    let app = Arc::new(api::App {
        store: store::Store::with_history(push::config_dir().join("history.jsonl")),
        sessions: session::Sessions::new(window::WindowWatcher::spawn()),
        push: push::Push::load(),
        awake: power::StayAwake::default(),
        tailscale,
        lan: Arc::new(lan::Lan::load(push::config_dir().join("lan"), net::lan_port())),
        phone: Default::default(),
        express: Default::default(),
    });
    write_pid_file();
    tokio::spawn(watch_agents(app.clone()));
    tokio::spawn(serve_lan(app.clone()));
    tokio::spawn(api::sweep_remote(app.clone()));
    tokio::spawn(api::sweep_expired(app.clone()));
    tokio::spawn(api::take_back_notifications(app.clone()));
    #[cfg(target_os = "linux")]
    tokio::spawn(restore_on_stop());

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
            let addr = SocketAddr::new(node.ip, net::tailnet_port());
            match tokio::net::TcpListener::bind(addr).await {
                Ok(listener) => {
                    println!("[setup] tailnet API listening on {addr} (owner {})", node.owner_login);
                    servers.abort_all();
                    bound = Some(node.ip);
                    let hello = hello::bind(node.ip, net::tailnet_port()).await;
                    app.express.open.store(hello.is_some(), std::sync::atomic::Ordering::Relaxed);
                    if let Some(socket) = hello {
                        servers.spawn(hello::serve(app.clone(), socket));
                    }
                    let service = api::tailnet(app.clone()).into_make_service_with_connect_info::<lan::Conn>();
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

/// The local network API (docs/protocol.md): listens and advertises while `lan` isn't turned off
/// in `~/.shedbell/flags`, and keeps the advertised addresses current as networks come and go.
async fn serve_lan(app: Arc<api::App>) {
    const CHECK: std::time::Duration = std::time::Duration::from_secs(5);
    struct Running {
        /// The acceptors and the HTTP server; dropping the set stops them.
        _tasks: tokio::task::JoinSet<()>,
        advert: Option<bonjour::Advert>,
        advertised: Option<String>,
    }
    let port = app.lan.port();
    let mut running: Option<Running> = None;
    let mut last_error: Option<String> = None;
    // What the log last said was advertised: re-registrations after Avahi restarts stay quiet.
    let mut announced: Option<String> = None;
    loop {
        let wanted = net::flag("lan", true);
        let addresses_changed = app.lan.refresh_addresses();
        if !wanted && running.take().is_some() {
            println!("[lan] turned off (lan=0): not listening, not advertising");
            announced = None;
        }
        if !wanted {
            app.lan.set_listening(false, None);
        } else if running.is_none() {
            match lan::bind(port) {
                Ok(listeners) => {
                    let mut tasks = tokio::task::JoinSet::new();
                    let listener = lan::accept(app.lan.clone(), listeners, &mut tasks);
                    let service = api::lan(app.clone()).into_make_service_with_connect_info::<lan::Conn>();
                    tasks.spawn(async move {
                        if let Err(e) = axum::serve(listener, service).await {
                            eprintln!("lan server error: {e}");
                        }
                    });
                    let addresses: Vec<String> = app.lan.addresses().iter().map(ToString::to_string).collect();
                    println!("[lan] listening on port {port} (TLS) · {}", if addresses.is_empty() { "no Wi-Fi or Ethernet address yet".into() } else { addresses.join(", ") });
                    app.lan.set_listening(true, None);
                    running = Some(Running { _tasks: tasks, advert: None, advertised: None });
                    last_error = None;
                }
                Err(e) => {
                    if last_error.as_ref() != Some(&e) {
                        println!("[lan] {e}; retrying");
                    }
                    // Not listening: the header and the pairing QR must not offer this path.
                    app.lan.set_listening(false, Some(e.clone()));
                    last_error = Some(e);
                }
            }
        }
        if let Some(running) = running.as_mut() {
            let sid = app.lan.identity().map(|i| i.sid.clone());
            let alive = running.advert.as_mut().is_some_and(bonjour::Advert::alive);
            if addresses_changed || sid != running.advertised || !alive {
                // Drop the old registration first: the new one has the same name.
                running.advert = None;
                running.advertised = None;
                if let Some(sid) = sid {
                    match bonjour::Advert::register(&sid, port) {
                        Ok(advert) => {
                            if addresses_changed || announced.as_ref() != Some(&sid) {
                                println!("[lan] advertising {sid} as {}", bonjour::SERVICE_TYPE);
                                announced = Some(sid.clone());
                            }
                            running.advert = Some(advert);
                            running.advertised = Some(sid);
                        }
                        Err(e) => {
                            if last_error.as_ref() != Some(&e) {
                                println!("[lan] not advertised on the local network: {e}");
                            }
                            last_error = Some(e);
                        }
                    }
                }
            }
        }
        tokio::time::sleep(CHECK).await;
    }
}

/// `shedbell lan reset`: through the running daemon, else on disk.
async fn lan_command(args: &[String]) {
    if args.first().map(String::as_str) != Some("reset") {
        eprintln!("usage: shedbell lan reset");
        std::process::exit(2);
    }
    let url = format!("http://127.0.0.1:{}/v1/lan/reset", net::local_port());
    match reqwest::Client::new().post(&url).send().await {
        Ok(response) if response.status().is_success() => {
            let body: serde_json::Value = response.json().await.unwrap_or_default();
            println!("New local network certificate (sid {}). Every iPhone enrolls again: open Shedbell on it while it can reach this machine over Tailscale, or scan the pairing QR code.", body["sid"].as_str().unwrap_or("?"));
        }
        Ok(response) => {
            eprintln!("the daemon refused: {}", response.text().await.unwrap_or_default());
            std::process::exit(1);
        }
        Err(_) => {
            lan::reset_files(&push::config_dir().join("lan"));
            println!("Shedbell isn't running; removed the local network certificate and device tokens. A new certificate is made when it starts.");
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

/// `shedbell list`
async fn list_requests() {
    match mcp::open_requests(&reqwest::Client::new()).await {
        Ok(open) if open.is_empty() => println!("No open requests."),
        Ok(open) => open.iter().for_each(|r| println!("{}", mcp::request_line(r, protocol::now_ms()))),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}

/// `shedbell cancel ID…`
async fn cancel_requests(ids: &[String]) {
    if ids.is_empty() || ids.iter().any(|id| id.starts_with('-')) {
        eprintln!("usage: shedbell cancel ID…   (see `shedbell list`)");
        std::process::exit(2);
    }
    let client = reqwest::Client::new();
    let mut failed = false;
    for id in ids {
        match mcp::cancel(&client, id).await {
            Ok(text) => println!("{text}"),
            Err(e) => {
                eprintln!("{e}");
                failed = true;
            }
        }
    }
    if failed {
        std::process::exit(1);
    }
}

/// `shedbell sudo setup`: the iPhone saves a key for sudo here; the human then runs the printed root steps.
async fn sudo_command(args: &[String]) {
    if args.first().map(String::as_str) != Some("setup") {
        eprintln!("usage: shedbell sudo setup");
        std::process::exit(2);
    }
    let client = reqwest::Client::builder().no_proxy().build().expect("local client");
    let port = net::local_port();
    let base = format!("http://127.0.0.1:{port}/v1");
    let created: serde_json::Value = match client.post(format!("{base}/sudo/setup")).send().await {
        Ok(r) if r.status().is_success() => r.json().await.unwrap_or_default(),
        Ok(r) => {
            eprintln!("the daemon refused: {}", r.text().await.unwrap_or_default());
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("daemon not reachable: {e}");
            std::process::exit(1);
        }
    };
    let id = created["id"].as_str().unwrap_or_default();
    println!("Open Shedbell on your iPhone and save the key with Face ID or Touch ID…");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(600);
    let done: serde_json::Value = loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now()).as_secs();
        if remaining == 0 {
            let _ = client.post(format!("{base}/requests/{id}/cancel")).send().await;
            eprintln!("No answer from the iPhone in 10 minutes.");
            std::process::exit(1);
        }
        match client.get(format!("{base}/requests/{id}/wait?timeout_s={remaining}")).send().await {
            Ok(response) => {
                let request: serde_json::Value = response.json().await.unwrap_or_default();
                if request["status"] != "pending" {
                    break request;
                }
            }
            Err(e) => {
                eprintln!("daemon not reachable: {e}");
                std::process::exit(1);
            }
        }
    };
    match (done["status"].as_str(), done["answer"].as_str(), sudo::user()) {
        (Some("resolved"), Some(line), Some(user)) => match sudo::instructions(line, &user, port) {
            Some(text) => println!("{text}"),
            None => {
                eprintln!("Not set up: the daemon's key line isn't one key for {user}.");
                std::process::exit(1);
            }
        },
        (status, ..) => {
            eprintln!("Not set up: the request was {}.", status.unwrap_or("lost"));
            std::process::exit(1);
        }
    }
}

/// `shedbell request "<reason>" [--app A] [--title T] [--login] [--wait SECONDS] [--expires MINUTES]`
async fn request(args: &[String]) {
    // `--help` must not become a request (an agent once rang the phone with reason "--help").
    let Some(reason) = args.first().filter(|r| !r.starts_with('-')) else {
        eprintln!("usage: shedbell request \"<reason>\" [--app A] [--title T] [--login] [--wait SECONDS] [--expires MINUTES]");
        std::process::exit(2);
    };
    let flag = |name: &str| {
        args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
    };
    let expires_in_s = flag("--expires").map(|m| match m.parse::<u64>() {
        Ok(minutes) => minutes.saturating_mul(60),
        Err(_) => {
            eprintln!("--expires takes minutes, e.g. --expires 15");
            std::process::exit(2);
        }
    });
    let client = reqwest::Client::new();
    let base = format!("http://127.0.0.1:{}/v1/requests", net::local_port());
    let created: serde_json::Value = match client
        .post(&base)
        .json(&json!({
            "reason": reason, "app": flag("--app"), "title": flag("--title"), "agent": "shell",
            "expires_in_s": expires_in_s,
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
    if let Some(warning) = mcp::unreachable_warning(&client).await {
        eprintln!("{}", warning.text());
    }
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
    if done["status"] == "pending" {
        eprintln!("Still open on the human's phone. No longer needed? Withdraw it: shedbell cancel {id}");
    }
}
