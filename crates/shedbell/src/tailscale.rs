//! Thin wrapper over the Tailscale CLI: our tailnet address, our owner, and who is calling.
//!
//! Tailscale may be down or logged out when the daemon starts (first run, after a reboot); the
//! daemon keeps running and `refresh` picks the node up when it appears.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Mutex, RwLock};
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
    node: RwLock<Option<Node>>,
    error: Mutex<Option<String>>,
    /// Consecutive failed probes that didn't prove Tailscale down (CLI timeout, empty output).
    blips: std::sync::atomic::AtomicU32,
    whois_cache: Mutex<HashMap<IpAddr, (Instant, Option<String>)>>,
}

impl Tailscale {
    /// Never fails: call `refresh` to learn the node.
    pub fn new() -> Self {
        Self {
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
        let cli = cli().ok_or_else(|| Probe::Down("Tailscale is not installed".into()))?;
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
        let cli = cli()?;
        if let Some((at, login)) = self.cache().get(&ip) {
            if at.elapsed() < WHOIS_TTL {
                return login.clone();
            }
        }
        let login = run(cli, &["whois", "--json", &ip.to_string()])
            .await
            .ok()
            .and_then(|out| serde_json::from_str::<Value>(&out).ok())
            .and_then(|v| v["UserProfile"]["LoginName"].as_str().map(str::to_string));
        self.cache().insert(ip, (Instant::now(), login.clone()));
        login
    }

    fn cache(&self) -> std::sync::MutexGuard<'_, HashMap<IpAddr, (Instant, Option<String>)>> {
        self.whois_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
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
}
