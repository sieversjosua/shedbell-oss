//! Network tweaks and diagnostics for the media path.

use std::os::fd::AsRawFd;
use std::process::Command;

/// `SO_NET_SERVICE_TYPE` / `NET_SERVICE_TYPE_VI` from <sys/socket.h>: interactive video, the
/// socket-level equivalent of Network.framework's `.interactiveVideo` (WMM video access class).
#[cfg(target_os = "macos")]
const SO_NET_SERVICE_TYPE: libc::c_int = 0x1116;
#[cfg(target_os = "macos")]
const NET_SERVICE_TYPE_VI: libc::c_int = 3;

pub fn mark_interactive_video(socket: &impl AsRawFd) {
    #[cfg(target_os = "macos")]
    let (level, option, value) = (libc::SOL_SOCKET, SO_NET_SERVICE_TYPE, NET_SERVICE_TYPE_VI);
    // DSCP AF41: interactive video on Linux (the tailnet carries IPv4).
    #[cfg(target_os = "linux")]
    let (level, option, value) = (libc::IPPROTO_IP, libc::IP_TOS, 34_i32 << 2);
    // SAFETY: valid fd, option value is a c_int of the stated size.
    let rc = unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            level,
            option,
            (&raw const value).cast(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if rc != 0 {
        println!("[net] could not mark socket as interactive video: {}", std::io::Error::last_os_error());
    }
}

/// One line about the shed's link, logged per session: Wi-Fi vs wired and whether AWDL
/// (AirDrop, Handoff, Universal Control, Sidecar) is active. AWDL pulls the Mac's single Wi-Fi radio
/// off the network channel on a ~0.5 s schedule, which shows up as periodic stalls.
#[cfg(target_os = "macos")]
pub fn describe_link() -> String {
    let run = |cmd: &str, args: &[&str]| {
        Command::new(cmd).args(args).output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
    };
    let interface = run("/sbin/route", &["-n", "get", "default"])
        .lines()
        .find_map(|l| l.trim().strip_prefix("interface: ").map(str::to_string))
        .unwrap_or_else(|| "?".into());
    let ports = run("/usr/sbin/networksetup", &["-listallhardwareports"]);
    let kind = ports
        .split("\n\n")
        .find(|block| block.contains(&format!("Device: {interface}")))
        .and_then(|block| block.lines().find_map(|l| l.strip_prefix("Hardware Port: ")))
        .unwrap_or("?")
        .to_string();
    let awdl = run("/sbin/ifconfig", &["awdl0"]).contains("status: active");
    format!("default route via {interface} ({kind}); AWDL {}", if awdl { "active" } else { "off" })
}

#[cfg(target_os = "linux")]
pub fn describe_link() -> String {
    Command::new("ip").args(["route", "show", "default"]).output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
}

/// `https://user@account.example.com:443/login?x` → `account.example.com`. Web pages only.
pub fn web_host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?.split(':').next()?.trim_end_matches('.');
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// Runtime switches in `~/.shedbell/flags` (`name=0|1` per line), read on every call so A/B
/// tests need no restart. Missing names use `default`.
pub fn flag(name: &str, default: bool) -> bool {
    let path = crate::push::config_dir().join("flags");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| {
            text.lines().find_map(|l| {
                let (k, v) = l.split_once('=')?;
                (k.trim() == name).then(|| v.trim() == "1" || v.trim() == "true")
            })
        })
        .unwrap_or(default)
}

/// Ports, each overridable so a development daemon can run beside the live one
/// (`SHEDBELL_LOCAL_PORT`, `SHEDBELL_TAILNET_PORT`, `SHEDBELL_LAN_PORT`; see docs/protocol.md).
fn port(var: &str, default: u16) -> u16 {
    std::env::var(var).ok().and_then(|v| v.trim().parse().ok()).filter(|p| *p != 0).unwrap_or(default)
}

/// The local API (MCP, CLI, Mac app): 127.0.0.1:8641.
pub fn local_port() -> u16 {
    port("SHEDBELL_LOCAL_PORT", 8641)
}

/// The tailnet API: `<tailnet IP>:8640`.
pub fn tailnet_port() -> u16 {
    port("SHEDBELL_TAILNET_PORT", 8640)
}

/// The local network API: TCP 8642.
pub fn lan_port() -> u16 {
    port("SHEDBELL_LAN_PORT", 8642)
}

/// UDP ports for sessions requested over the LAN: the ten after the LAN port (8643–8652), fixed
/// so a firewall can allow them.
pub fn lan_udp_ports() -> std::ops::RangeInclusive<u16> {
    let base = lan_port();
    base.saturating_add(1)..=base.saturating_add(10)
}

#[cfg(test)]
mod tests {
    use super::web_host;

    #[test]
    fn hosts_of_web_pages_only() {
        assert_eq!(web_host("https://account.example.com/login?x=1").as_deref(), Some("account.example.com"));
        assert_eq!(web_host("https://user@LOGIN.example.org:443/").as_deref(), Some("login.example.org"));
        assert_eq!(web_host("http://localhost:3000").as_deref(), Some("localhost"));
        assert_eq!(web_host("https://example.com").as_deref(), Some("example.com"));
        assert_eq!(web_host("chrome://settings"), None);
        assert_eq!(web_host("file:///Users/x/a.html"), None);
    }
}
