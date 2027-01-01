//! Thin wrapper over the Tailscale CLI: our tailnet address, our owner, and who is calling.
//!
//! Tailscale may be down or logged out when the daemon starts (first run, after a reboot); the
//! daemon keeps running and `refresh` picks the node up when it appears.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::Value;
use tokio::process::Command;

const CANDIDATES: [&str; 4] = [
    "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
    "/usr/local/bin/tailscale",
    "/opt/homebrew/bin/tailscale",
    "/usr/bin/tailscale",
];
const WHOIS_TTL: Duration = Duration::from_secs(300);
/// Wait after the first lookup that named nobody. It grows with every further one, up to
/// `REFRESH_DOWN`: a hiccup doesn't lock the owner out, and a retrying phone can't start a process
/// per request. "Peer not found" counts too: Tailscale says it about everyone until it has its map.
const WHOIS_RETRY: Duration = Duration::from_secs(1);
/// Polling cadence of the background refresh while the node is up / down.
pub const REFRESH_UP: Duration = Duration::from_secs(15);
pub const REFRESH_DOWN: Duration = Duration::from_secs(3);
/// Failed probes in a row (without a verdict) before a known-up node counts as gone.
const BLIPS_TOLERATED: u32 = 3;

/// Why a probe failed: Tailscale said it's down, or the CLI gave no usable answer.
enum Probe {
    Down(String),
    Unclear(String),
}

/// This machine as seen by Tailscale.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub ip: IpAddr,
    /// MagicDNS name without the trailing dot, e.g. `shed.tail1234.ts.net`.
    pub host: String,
    pub owner_login: String,
}

/// `tailscale` part of `/v1/status` (docs/protocol.md).
#[derive(Clone, Debug, Serialize)]
pub struct TailscaleStatus {
    pub ok: bool,
    pub ip: Option<IpAddr>,
    pub host: Option<String>,
    pub owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub struct Tailscale {
    /// Finds the CLI; tests put another one in its place.
    cli: fn() -> Option<&'static str>,
    node: RwLock<Option<Node>>,
    error: Mutex<Option<String>>,
    /// Consecutive failed probes that didn't prove Tailscale down (CLI timeout, empty output).
    blips: std::sync::atomic::AtomicU32,
    whois_cache: Mutex<HashMap<IpAddr, Arc<WhoisSlot>>>,
}

/// The last answer for one address: its login, or how many lookups in a row named nobody. Locked
/// while a lookup runs, so parallel callers share it.
type WhoisSlot = tokio::sync::Mutex<Option<(Instant, Result<String, u32>)>>;

impl Tailscale {
    /// Never fails: call `refresh` to learn the node.
    pub fn new() -> Self {
        Self {
            cli,
            node: RwLock::new(None),
            error: Mutex::new(Some("Tailscale status unknown".into())),
            blips: std::sync::atomic::AtomicU32::new(0),
            whois_cache: Mutex::new(HashMap::new()),
        }
    }

    /// Re-reads `tailscale status`; returns whether the node changed (appeared, moved, vanished).
    /// A probe that fails without saying Tailscale is down (the CLI hangs or prints nothing, seen
    /// under load) keeps the last known node for up to `BLIPS_TOLERATED` tries in a row.
    pub async fn refresh(&self) -> bool {
        use std::sync::atomic::Ordering;
        let found = self.probe().await;
        let (node, error) = match found {
            Ok(node) => {
                self.blips.store(0, Ordering::Relaxed);
                (Some(node), None)
            }
            Err(Probe::Down(e)) => {
                self.blips.store(0, Ordering::Relaxed);
                (None, Some(e))
            }
            Err(Probe::Unclear(e)) => {
                let blips = self.blips.fetch_add(1, Ordering::Relaxed) + 1;
                match self.node() {
                    Some(_) if blips <= BLIPS_TOLERATED => return false,
                    _ => (None, Some(e)),
                }
            }
        };
        let changed = {
            let mut current = self
                .node
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let changed = *current != node;
            *current = node;
            changed
        };
        *self
            .error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = error;
        changed
    }

    async fn probe(&self) -> Result<Node, Probe> {
        let cli = (self.cli)().ok_or_else(|| Probe::Down("Tailscale is not installed".into()))?;
        probe_at(cli).await
    }
}

/// Reads this machine's node from `cli status --json`.
async fn probe_at(cli: &str) -> Result<Node, Probe> {
    let output = run(cli, &["status", "--json"]).await.map_err(Probe::Unclear)?;
    let status: Value = serde_json::from_str(&output).map_err(|e| {
        // Say what Tailscale printed instead: a JSON error alone hid the GUI-mode failure.
        let said = output.lines().map(str::trim).find(|l| !l.is_empty());
        Probe::Unclear(match said {
            Some(line) => format!("tailscale status gave no status: {}", line.chars().take(160).collect::<String>()),
            None => format!("tailscale status gave no status: {e}"),
        })
    })?;
    match status["BackendState"].as_str().unwrap_or_default() {
        "Running" => {}
        "NeedsLogin" => return Err(Probe::Down("Tailscale is not logged in".into())),
        "Stopped" | "NoState" => return Err(Probe::Down("Tailscale is not connected".into())),
        other => {
            return Err(Probe::Down(format!(
                "Tailscale is {}",
                if other.is_empty() {
                    "unavailable"
                } else {
                    other
                }
            )));
        }
    }
    let ip = status["Self"]["TailscaleIPs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|s| s.parse::<IpAddr>().ok())
        .find(IpAddr::is_ipv4)
        .ok_or_else(|| Probe::Down("Tailscale has no IPv4 address yet".into()))?;
    let host = status["Self"]["DNSName"]
        .as_str()
        .unwrap_or_default()
        .trim_end_matches('.')
        .to_string();
    let user_id = status["Self"]["UserID"].to_string();
    let owner_login = status["User"][&user_id]["LoginName"]
        .as_str()
        .ok_or_else(|| Probe::Unclear("tailscale status: no owner login".into()))?
        .to_string();
    Ok(Node {
        ip,
        host,
        owner_login,
    })
}

impl Tailscale {

    pub fn node(&self) -> Option<Node> {
        self.node
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn ip(&self) -> Option<IpAddr> {
        self.node().map(|n| n.ip)
    }

    pub fn owner(&self) -> Option<String> {
        self.node().map(|n| n.owner_login)
    }

    pub fn status(&self) -> TailscaleStatus {
        match self.node() {
            Some(n) => TailscaleStatus {
                ok: true,
                ip: Some(n.ip),
                host: Some(n.host),
                owner: Some(n.owner_login),
                error: None,
            },
            None => TailscaleStatus {
                ok: false,
                ip: None,
                host: None,
                owner: None,
                error: self
                    .error
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone(),
            },
        }
    }

    /// Login name of the user owning the tailnet node at `ip`, if any.
    pub async fn whois(&self, ip: IpAddr) -> Option<String> {
        let cli = (self.cli)()?;
        self.whois_cached(ip, whois_at(cli, ip)).await
    }

    /// The remembered answer for `ip`, else the one `lookup` gives. One lookup per address at a time.
    async fn whois_cached(&self, ip: IpAddr, lookup: impl Future<Output = Option<String>> + Send + 'static) -> Option<String> {
        let mut answer = self.whois_slot(ip).lock_owned().await;
        let misses = match &*answer {
            Some((at, Ok(login))) if at.elapsed() < WHOIS_TTL => return Some(login.clone()),
            Some((at, Err(misses))) if at.elapsed() < (WHOIS_RETRY * *misses).min(REFRESH_DOWN) => return None,
            Some((_, Err(misses))) => *misses,
            _ => 0,
        };
        // Its own task: a caller that hangs up doesn't make the others start over.
        tokio::spawn(async move {
            let login = lookup.await;
            *answer = Some((Instant::now(), login.clone().ok_or(misses + 1)));
            login
        })
        .await
        .ok()
        .flatten()
    }

    fn whois_slot(&self, ip: IpAddr) -> Arc<WhoisSlot> {
        self.whois_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(ip)
            .or_default()
            .clone()
    }
}

/// The login `cli whois` gives for `ip`. None if it names nobody or gives no usable answer.
async fn whois_at(cli: &str, ip: IpAddr) -> Option<String> {
    let out = run(cli, &["whois", "--json", &ip.to_string()]).await.ok()?;
    let whois: Value = serde_json::from_str(&out).ok()?;
    whois["UserProfile"]["LoginName"].as_str().map(str::to_string)
}

/// Looked up on every use: on a first run Tailscale often gets installed while the daemon is up.
fn cli() -> Option<&'static str> {
    CANDIDATES.into_iter().find(|p| std::path::Path::new(p).exists())
}

/// The CLI can block forever, e.g. right after login while Tailscale's network extension starts;
/// a hung call once kept the daemon from ever serving. The child is killed when the timeout drops it.
const CLI_TIMEOUT: Duration = Duration::from_secs(5);

async fn run(cli: &str, args: &[&str]) -> Result<String, String> {
    // The macOS app binary acts as the CLI only when it sees a terminal-ish environment (`TERM`,
    // `SHLVL`) or this override. The daemon runs under the Mac app with neither, and since
    // Tailscale 1.104.5 the binary then tries to start its GUI, prints "The Tailscale GUI failed
    // to start" and exits 0: the daemon never learned its tailnet address and the phone couldn't
    // reach it, while pushes still went out. Harmless for the Linux CLI.
    let output = Command::new(cli)
        .args(args)
        .env("TAILSCALE_BE_CLI", "1")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(CLI_TIMEOUT, output)
        .await
        .map_err(|_| format!("`tailscale {}` didn't answer within {}s", args.join(" "), CLI_TIMEOUT.as_secs()))?
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU32, Ordering};
    use tokio::sync::Semaphore;

    /// Mimics the macOS app binary since Tailscale 1.104.5: without a terminal-ish environment or
    /// `TAILSCALE_BE_CLI` it tries to start the GUI and exits 0 with no status. The daemon runs
    /// under the Mac app, which has no `TERM`/`SHLVL`, so the fake looks only at the override.
    fn fake_tailscale(dir: &std::path::Path) -> String {
        let path = dir.join("tailscale");
        let status = r#"{"BackendState":"Running","Self":{"TailscaleIPs":["100.101.102.103","fd7a::1"],"DNSName":"mac.tail.ts.net.","UserID":7},"User":{"7":{"LoginName":"owner@github"}}}"#;
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh\nif [ \"$TAILSCALE_BE_CLI\" != 1 ]; then echo 'The Tailscale GUI failed to start: (Tailscale.CLIError error 3.)'; exit 0; fi\ncat <<'JSON'\n{status}\nJSON\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_string_lossy().into_owned()
    }

    #[tokio::test]
    async fn probe_forces_cli_mode_of_the_mac_app_binary() {
        let dir = std::env::temp_dir().join(format!("shedbell-ts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cli = fake_tailscale(&dir);
        let node = probe_at(&cli).await.map_err(|e| match e {
            Probe::Down(e) | Probe::Unclear(e) => e,
        });
        std::fs::remove_dir_all(&dir).ok();
        let node = node.expect("probe should read the node");
        assert_eq!(node.ip, "100.101.102.103".parse::<IpAddr>().unwrap());
        assert_eq!(node.host, "mac.tail.ts.net");
        assert_eq!(node.owner_login, "owner@github");
    }

    const PHONE: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(100, 64, 0, 1));
    const OTHER: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(100, 64, 0, 2));
    const OWNER: &str = "owner@github";

    /// Makes the remembered answer for `ip` older.
    async fn age(ts: &Tailscale, ip: IpAddr, by: Duration) {
        let slot = ts.whois_slot(ip);
        let mut answer = slot.lock().await;
        let (at, _) = answer.as_mut().unwrap();
        *at = at.checked_sub(by).unwrap();
    }

    /// Asks with a lookup that answers `login`; returns the answer and whether the lookup ran.
    async fn ask(ts: &Tailscale, ip: IpAddr, login: Option<&'static str>) -> (Option<String>, bool) {
        let ran = Arc::new(AtomicU32::new(0));
        let lookup = {
            let ran = ran.clone();
            async move {
                ran.fetch_add(1, Ordering::Relaxed);
                login.map(str::to_string)
            }
        };
        let answer = ts.whois_cached(ip, lookup).await;
        (answer, ran.load(Ordering::Relaxed) == 1)
    }

    fn named(login: &str, asked: bool) -> (Option<String>, bool) {
        (Some(login.to_string()), asked)
    }

    async fn soon<T>(f: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(5), f).await.expect("whois still waits")
    }

    #[tokio::test]
    async fn a_lookup_that_names_nobody_is_refused_and_soon_repeated() {
        let ts = Tailscale::new();
        // Waits 1, 2, 3, 3, ... seconds after each miss; until then nobody asks Tailscale.
        for wait in [1, 2, 3, 3, 3] {
            assert_eq!(ask(&ts, PHONE, None).await, (None, true));
            age(&ts, PHONE, Duration::from_millis(wait * 1000 - 500)).await;
            assert_eq!(ask(&ts, PHONE, Some(OWNER)).await, (None, false));
            age(&ts, PHONE, Duration::from_millis(500)).await;
        }
        assert_eq!(ask(&ts, PHONE, Some(OWNER)).await, named(OWNER, true));
        // The next hiccup starts at one second again.
        age(&ts, PHONE, WHOIS_TTL).await;
        assert_eq!(ask(&ts, PHONE, None).await, (None, true));
        age(&ts, PHONE, WHOIS_RETRY).await;
        assert_eq!(ask(&ts, PHONE, Some(OWNER)).await, named(OWNER, true));
    }

    #[tokio::test]
    async fn a_login_counts_for_five_minutes_and_never_after_a_failed_lookup() {
        let ts = Tailscale::new();
        assert_eq!(ask(&ts, PHONE, Some(OWNER)).await, named(OWNER, true));
        age(&ts, PHONE, Duration::from_secs(290)).await;
        assert_eq!(ask(&ts, PHONE, Some("guest")).await, named(OWNER, false));
        age(&ts, PHONE, Duration::from_secs(10)).await;
        assert_eq!(ask(&ts, PHONE, None).await, (None, true));
        assert_eq!(ask(&ts, PHONE, Some(OWNER)).await, (None, false));
        // The address went to someone else in the meantime.
        age(&ts, PHONE, WHOIS_RETRY).await;
        assert_eq!(ask(&ts, PHONE, Some("guest")).await, named("guest", true));
    }

    #[tokio::test]
    async fn an_answer_is_only_for_the_address_it_was_asked_for() {
        let ts = Tailscale::new();
        assert_eq!(ask(&ts, PHONE, Some(OWNER)).await, named(OWNER, true));
        assert_eq!(ask(&ts, OTHER, Some("guest")).await, named("guest", true));
        assert_eq!(ask(&ts, PHONE, None).await, named(OWNER, false));
    }

    #[tokio::test]
    async fn parallel_callers_share_one_lookup_even_if_the_first_hangs_up() {
        for login in [Some(OWNER), Some("guest"), None] {
            let (ts, runs, gate) = (Arc::new(Tailscale::new()), Arc::new(AtomicU32::new(0)), Arc::new(Semaphore::new(0)));
            let mut callers: Vec<_> = (0..10)
                .map(|_| {
                    let (ts, runs, gate) = (ts.clone(), runs.clone(), gate.clone());
                    let lookup = async move {
                        runs.fetch_add(1, Ordering::Relaxed);
                        gate.acquire().await.unwrap().forget();
                        login.map(str::to_string)
                    };
                    tokio::spawn(async move { ts.whois_cached(PHONE, lookup).await })
                })
                .collect();
            soon(async {
                while runs.load(Ordering::Relaxed) == 0 {
                    tokio::task::yield_now().await;
                }
            })
            .await;
            let first = callers.remove(0);
            first.abort();
            assert!(first.await.unwrap_err().is_cancelled());
            // The hanging lookup holds up nobody else.
            assert_eq!(soon(ask(&ts, OTHER, Some("other"))).await, named("other", true));
            gate.add_permits(10);
            for caller in callers {
                assert_eq!(soon(caller).await.unwrap().as_deref(), login);
            }
            assert_eq!(runs.load(Ordering::Relaxed), 1);
        }
    }

    #[tokio::test]
    async fn a_lookup_that_panics_lets_nobody_in_and_blocks_nobody() {
        let ts = Tailscale::new();
        assert_eq!(ask(&ts, PHONE, Some(OWNER)).await, named(OWNER, true));
        age(&ts, PHONE, WHOIS_TTL).await;
        assert_eq!(soon(ts.whois_cached(PHONE, async { panic!("on purpose") })).await, None);
        assert_eq!(soon(ask(&ts, PHONE, Some("guest"))).await, named("guest", true));
    }

    #[tokio::test]
    async fn only_a_clean_answer_from_the_cli_names_a_login() {
        let dir = std::env::temp_dir().join(format!("shedbell-whois-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cli = dir.join("tailscale");
        let script = r#"#!/bin/sh
login='{"UserProfile":{"LoginName":"owner@github"}}'
case "$*" in
  "whois --json 100.64.0.1") echo "$login";;
  "whois --json 100.64.0.2") echo "$login"; exit 1;;
  "whois --json 100.64.0.3") echo "peer not found" >&2; exit 1;;
  "whois --json 100.64.0.4") echo "The Tailscale GUI failed to start: $login";;
  "whois --json 100.64.0.5") echo '{"UserProfile":{"DisplayName":"owner@github"}}';;
esac
"#;
        std::fs::write(&cli, script).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        // On Linux a file can't run while a process another test is starting still has it open for writing.
        for _ in 0..200 {
            if Command::new(&cli).output().await.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let mut logins = Vec::new();
        for last in 1..=6 {
            logins.push(whois_at(cli.to_str().unwrap(), IpAddr::from([100, 64, 0, last])).await);
        }
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(logins, [Some(OWNER.to_string()), None, None, None, None, None]);
    }

    /// Through the real tailnet API, with a CLI that can't answer: only what is remembered counts.
    #[tokio::test]
    async fn the_tailnet_api_lets_in_only_the_owners_login() {
        let home = std::env::temp_dir().join(format!("shedbell-owner-{}", std::process::id()));
        let app = Arc::new(crate::api::App {
            store: Default::default(),
            sessions: crate::session::Sessions::new(crate::window::WindowWatcher::idle()),
            push: crate::push::Push::load_from(&home),
            awake: Default::default(),
            tailscale: Tailscale { cli: || Some("/nonexistent/tailscale"), ..Tailscale::new() },
            lan: Arc::new(crate::lan::Lan::load(home.join("lan"), 0)),
            phone: Default::default(),
            express: Default::default(),
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let service = crate::api::tailnet(app.clone()).into_make_service_with_connect_info::<crate::lan::Conn>();
        let server = tokio::spawn(async move { axum::serve(listener, service).await });
        let shed_of = |owner: Option<&str>| {
            *app.tailscale.node.write().unwrap() =
                owner.map(|o| Node { ip: PHONE, host: String::new(), owner_login: o.to_string() });
        };
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let status = |age: Duration, answer: Result<&str, u32>| {
            let (slot, answer) = (app.tailscale.whois_slot(addr.ip()), answer.map(str::to_string));
            let request = http.get(format!("http://{addr}/v1/requests"));
            async move {
                *slot.lock().await = Some((Instant::now().checked_sub(age).unwrap(), answer));
                request.send().await.unwrap().status().as_u16()
            }
        };
        let now = Duration::ZERO;

        shed_of(Some(OWNER));
        assert_eq!(status(now, Ok(OWNER)).await, 200);
        assert_eq!(status(now, Ok("guest")).await, 403);
        assert_eq!(status(now, Err(1)).await, 403);
        assert_eq!(status(WHOIS_TTL, Ok(OWNER)).await, 403, "an expired login");
        // The shed is signed in as someone else now: the owner of this moment counts.
        shed_of(Some("someone-else"));
        assert_eq!(status(now, Ok(OWNER)).await, 403);
        shed_of(None);
        assert_eq!(status(now, Ok(OWNER)).await, 403);
        assert_eq!(status(now, Err(1)).await, 403, "nobody is not the owner of nothing");

        // The same people ask with a packet (see hello.rs).
        let desk = crate::hello::bind(addr.ip(), 0).await.unwrap();
        let phone = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        phone.connect(desk.local_addr().unwrap()).await.unwrap();
        let express = tokio::spawn(crate::hello::serve(app.clone(), desk));
        let ask = |key: u8, login: &'static str| {
            let (slot, phone) = (app.tailscale.whois_slot(addr.ip()), &phone);
            async move {
                *slot.lock().await = Some((Instant::now(), Ok(login.to_string())));
                let hello = serde_json::json!({"t": "hello", "req": "r_gone", "key": format!("{key:02x}").repeat(32), "init": "00"});
                phone.send(&crate::express::pack(&hello.to_string()).unwrap()).await.unwrap();
                let mut buf = [0; 1500];
                let n = tokio::time::timeout(Duration::from_millis(400), phone.recv(&mut buf)).await.ok()?.unwrap();
                let answer: serde_json::Value = serde_json::from_str(crate::express::unpack(&buf[..n])?).unwrap();
                answer["status"].as_u64()
            }
        };
        shed_of(Some(OWNER));
        assert_eq!(ask(1, "guest").await, None, "strangers don't learn that anybody listens");
        app.express.void(&"02".repeat(32));
        assert_eq!(ask(2, OWNER).await, None, "the phone went another way");
        assert_eq!(ask(3, OWNER).await, Some(404), "no such request");
        assert_eq!(ask(3, OWNER).await, Some(404), "told again");

        express.abort();

        server.abort();
        std::fs::remove_dir_all(home).ok();
    }
}
