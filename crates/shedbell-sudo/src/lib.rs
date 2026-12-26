//! Sudo with Face ID (docs/protocol.md, "Sudo with Face ID"). sudo hands this plugin the command it is
//! about to run; the plugin writes it down as a statement, the owner's iPhone signs exactly that text after
//! Face ID, and the plugin lets the command run only if the signature checks out against a key that root
//! listed. The daemon in between only carries messages: it can't change what gets approved.

pub mod daemon;
mod plugin;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use p256::ecdsa::signature::Verifier;
use p256::ecdsa::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Where root lists the iPhones' keys, unless sudo.conf says `keys=`.
pub const KEYS: &str = "/etc/shedbell/sudo-keys";
/// User present and verified.
const FLAGS: u8 = 0x01 | 0x04;

/// What sudo is about to run, in the field order the iPhone sees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Statement {
    pub v: u32,
    pub host: String,
    pub user: String,
    pub runas: String,
    pub cwd: String,
    /// The path sudo resolved.
    pub command: String,
    pub argv: Vec<String>,
    /// The command's environment, except what sudo sets itself or what only affects display.
    pub env: Vec<String>,
    /// 32 random bytes, base64: an answer is good for this one run.
    pub nonce: String,
    pub at: u64,
}

impl Statement {
    /// The exact bytes the iPhone signs.
    pub fn text(&self) -> String {
        serde_json::to_string(self).expect("a statement always serializes")
    }
}

/// What sudo itself would put in a command's environment, so the statement can leave those values out.
#[derive(Debug, Clone, Default)]
pub struct Context {
    pub user: String,
    pub uid: u32,
    pub gid: Option<u32>,
    pub user_home: Option<String>,
    pub runas: String,
    pub runas_home: Option<String>,
    pub runas_shell: Option<String>,
    pub command: String,
    pub argv: Vec<String>,
}

impl Context {
    /// Whether `name=value` is what sudo sets on its own, or only shapes what a terminal shows. A caller
    /// can set any of these (`sudo HOME=… cmd`, `-E`), and then root's program reads its config from
    /// there: only the value sudo would have chosen stays out of the statement.
    fn quiet(&self, name: &str, value: &str) -> bool {
        let is = |expected: &Option<String>| expected.as_deref() == Some(value);
        let no_path = !value.contains('/');
        match name {
            "HOME" => is(&self.runas_home),
            "SHELL" => is(&self.runas_shell),
            "LOGNAME" | "USER" | "USERNAME" => value == self.runas || value == self.user,
            "MAIL" => ["/var/mail/", "/var/spool/mail/"].iter().any(|dir| value.strip_prefix(dir) == Some(self.runas.as_str())),
            "SUDO_USER" => value == self.user,
            "SUDO_UID" => value == self.uid.to_string(),
            "SUDO_GID" => self.gid.is_some_and(|gid| value == gid.to_string()),
            "SUDO_HOME" => is(&self.user_home),
            "SUDO_TTY" => value.starts_with("/dev/") && !value.contains(".."),
            "SUDO_COMMAND" => value == self.sudo_command(),
            "XAUTHORITY" => value.starts_with('/'),
            "TERM" | "COLORTERM" | "LANG" | "DISPLAY" | "WAYLAND_DISPLAY" | "LS_COLORS" | "COLORS" => no_path,
            _ => name.starts_with("LC_") && no_path,
        }
    }

    /// `SUDO_COMMAND` as sudoers writes it: the command, then the arguments, at most 4096 bytes of them.
    fn sudo_command(&self) -> String {
        let args = self.argv.get(1..).unwrap_or_default().join(" ");
        if args.is_empty() {
            return self.command.clone();
        }
        let mut end = args.len().min(4096);
        while !args.is_char_boundary(end) {
            end -= 1;
        }
        format!("{} {}", self.command, &args[..end])
    }

    /// The part of `envp` a statement names: everything but what [`Context::quiet`] leaves out.
    pub fn telling(&self, envp: &[String]) -> Vec<String> {
        envp.iter()
            .filter(|entry| match entry.split_once('=') {
                Some((name, value)) => !self.quiet(name, value),
                None => true,
            })
            .cloned()
            .collect()
    }
}

/// Setup and approval must identify this machine by the same name.
pub fn hostname() -> Option<String> {
    let mut buffer = [0u8; 256];
    // SAFETY: a valid buffer and its length.
    if unsafe { libc::gethostname(buffer.as_mut_ptr().cast(), buffer.len()) } != 0 {
        return None;
    }
    let end = buffer.iter().position(|&b| b == 0)?;
    String::from_utf8(buffer[..end].to_vec()).ok().filter(|h| !h.is_empty())
}

/// `sudo://<host>`: the relying party of the keys made for sudo.
pub fn site(host: &str) -> String {
    format!("sudo://{host}")
}

/// What the iPhone signs in front of the statement's hash: SHA-256 of the site, the flags, a zero counter.
pub fn auth_data(host: &str) -> Vec<u8> {
    let mut data = Sha256::digest(site(host).as_bytes()).to_vec();
    data.push(FLAGS);
    data.extend([0; 4]);
    data
}

/// One iPhone's key for one user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub user: String,
    pub credential: Vec<u8>,
    /// x ‖ y.
    pub public: Vec<u8>,
}

impl Key {
    fn verifying_key(&self) -> Option<VerifyingKey> {
        let mut point = vec![0x04];
        point.extend(&self.public);
        VerifyingKey::from_sec1_bytes(&point).ok()
    }

    /// The phone signs authenticator data and a 32-byte challenge, both at setup and per command.
    pub fn verifies(&self, mut data: Vec<u8>, challenge: &[u8], signature: &[u8]) -> bool {
        let (Some(public), Ok(signature)) = (self.verifying_key(), Signature::from_der(signature)) else {
            return false;
        };
        data.extend(challenge);
        challenge.len() == 32 && public.verify(&data, &signature).is_ok()
    }

    /// The line `shedbell sudo setup` prints for the key list.
    pub fn line(&self) -> String {
        format!("{} {} {}", self.user, BASE64_STANDARD.encode(&self.credential), BASE64_STANDARD.encode(&self.public))
    }
}

/// `<user> <credential id> <x‖y>` per line; `#` starts a comment. One broken line spoils the file: a
/// key list root can't read as written is not one to trust.
pub fn parse_keys(text: &str) -> Result<Vec<Key>, String> {
    let mut keys = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [user, credential, public] = fields[..] else { return Err(format!("line {}: expected three fields", n + 1)) };
        let decode = |s: &str| BASE64_STANDARD.decode(s).map_err(|_| format!("line {}: not base64", n + 1));
        let key = Key { user: user.into(), credential: decode(credential)?, public: decode(public)? };
        if key.credential.len() != 32 || key.verifying_key().is_none() {
            return Err(format!("line {}: expected a 32-byte credential and a P-256 public key", n + 1));
        }
        keys.push(key);
    }
    Ok(keys)
}

/// The iPhone's answer, base64 fields as on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Answer {
    pub credential: String,
    pub auth_data: String,
    pub signature: String,
}

/// Whether `answer` approves exactly `statement`, signed by one of `keys`.
pub fn verify(statement: &str, host: &str, answer: &Answer, keys: &[Key]) -> bool {
    let decode = |s: &str| BASE64_STANDARD.decode(s).ok();
    let (Some(credential), Some(data), Some(signature)) =
        (decode(&answer.credential), decode(&answer.auth_data), decode(&answer.signature))
    else {
        return false;
    };
    if data != auth_data(host) {
        return false;
    }
    let Some(key) = keys.iter().find(|k| k.credential == credential) else { return false };
    key.verifies(data, &Sha256::digest(statement.as_bytes()), &signature)
}

#[cfg(test)]
mod tests {
    use super::*;
    use p256::ecdsa::SigningKey;
    use p256::ecdsa::signature::Signer;

    fn statement() -> Statement {
        Statement {
            v: 1,
            host: "shed".into(),
            user: "alex".into(),
            runas: "root".into(),
            cwd: "/home/alex".into(),
            command: "/usr/bin/pacman".into(),
            argv: vec!["pacman".into(), "-Syu".into()],
            env: vec!["PATH=/usr/bin".into()],
            nonce: BASE64_STANDARD.encode([7; 32]),
            at: 1,
        }
    }

    /// What the iPhone does: sign authData ‖ SHA-256(statement).
    fn sign(key: &SigningKey, text: &str, host: &str) -> Answer {
        let data = auth_data(host);
        let mut signed = data.clone();
        signed.extend(Sha256::digest(text.as_bytes()));
        let signature: Signature = key.sign(&signed);
        Answer {
            credential: BASE64_STANDARD.encode([1; 32]),
            auth_data: BASE64_STANDARD.encode(data),
            signature: BASE64_STANDARD.encode(signature.to_der().as_bytes()),
        }
    }

    fn key_for(signing: &SigningKey) -> Key {
        let point = signing.verifying_key().to_encoded_point(false);
        Key { user: "alex".into(), credential: vec![1; 32], public: point.as_bytes()[1..].to_vec() }
    }

    #[test]
    fn the_statement_keeps_its_field_order() {
        let text = statement().text();
        assert!(text.starts_with(r#"{"v":1,"host":"shed","user":"alex","runas":"root","cwd":"/home/alex","command":"/usr/bin/pacman","argv":["pacman","-Syu"],"env":["PATH=/usr/bin"],"nonce":"#));
    }

    fn context() -> Context {
        Context {
            user: "alex".into(),
            uid: 1000,
            gid: Some(1000),
            user_home: Some("/home/alex".into()),
            runas: "root".into(),
            runas_home: Some("/root".into()),
            runas_shell: Some("/bin/bash".into()),
            command: "/usr/bin/pacman".into(),
            argv: vec!["pacman".into(), "-Syu".into()],
        }
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn the_environment_that_changes_what_runs_is_named() {
        let envp = strings(&[
            "HOME=/root", "SHELL=/bin/bash", "USER=root", "LOGNAME=root", "MAIL=/var/spool/mail/root",
            "SUDO_USER=alex", "SUDO_UID=1000", "SUDO_GID=1000", "SUDO_HOME=/home/alex", "SUDO_TTY=/dev/pts/3",
            "SUDO_COMMAND=/usr/bin/pacman -Syu", "TERM=xterm-256color", "LANG=en_US.UTF-8", "LC_ALL=C",
            "XAUTHORITY=/home/alex/.Xauthority", "PATH=/tmp/evil:/usr/bin", "PYTHONPATH=/tmp",
        ]);
        assert_eq!(context().telling(&envp), ["PATH=/tmp/evil:/usr/bin", "PYTHONPATH=/tmp"]);
    }

    #[test]
    fn a_quiet_name_the_caller_set_is_named() {
        // `sudo HOME=… curl …`: root's curl reads that folder's .curlrc.
        let envp = strings(&[
            "HOME=/home/alex/.cache/h", "SHELL=/home/alex/sh", "USER=mallory", "MAIL=/var/mail/alex",
            "SUDO_USER=root", "SUDO_UID=0", "SUDO_COMMAND=/usr/bin/true", "SUDO_TTY=/dev/../tmp/x",
            "TERM=../../tmp/t", "LC_ALL=/home/alex/locale", "NOEQUALS",
        ]);
        assert_eq!(context().telling(&envp), envp);
    }

    #[test]
    fn sudo_command_reads_as_sudoers_writes_it() {
        let mut context = context();
        assert_eq!(context.sudo_command(), "/usr/bin/pacman -Syu");
        context.argv.truncate(1);
        assert_eq!(context.sudo_command(), "/usr/bin/pacman");
        context.argv = vec!["x".into(), "é".repeat(3000)];
        assert_eq!(context.sudo_command().len(), "/usr/bin/pacman ".len() + 4096);
    }

    #[test]
    fn only_the_signed_command_is_approved() {
        let signing = SigningKey::from_slice(&[3; 32]).unwrap();
        let keys = [key_for(&signing)];
        let text = statement().text();
        let answer = sign(&signing, &text, "shed");
        assert!(verify(&text, "shed", &answer, &keys));

        let mut other = statement();
        other.argv[1] = "-Rns".into();
        assert!(!verify(&other.text(), "shed", &answer, &keys), "another command");
        let mut later = statement();
        later.nonce = BASE64_STANDARD.encode([8; 32]);
        assert!(!verify(&later.text(), "shed", &answer, &keys), "a replay");
        assert!(!verify(&text, "other", &answer, &keys), "another host");
        let stranger = SigningKey::from_slice(&[4; 32]).unwrap();
        assert!(!verify(&text, "shed", &sign(&stranger, &text, "shed"), &keys), "a key nobody listed");
        assert!(!verify(&text, "shed", &answer, &[]), "no keys");
    }

    #[test]
    fn auth_data_must_say_present_and_verified_for_this_site() {
        let signing = SigningKey::from_slice(&[3; 32]).unwrap();
        let keys = [key_for(&signing)];
        let text = statement().text();
        let mut data = auth_data("shed");
        data[32] = 0x01;
        let mut signed = data.clone();
        signed.extend(Sha256::digest(text.as_bytes()));
        let signature: Signature = signing.sign(&signed);
        let answer = Answer {
            credential: BASE64_STANDARD.encode([1; 32]),
            auth_data: BASE64_STANDARD.encode(data),
            signature: BASE64_STANDARD.encode(signature.to_der().as_bytes()),
        };
        assert!(!verify(&text, "shed", &answer, &keys));
    }

    #[test]
    fn key_lists_round_trip_and_refuse_anything_odd() {
        let key = key_for(&SigningKey::from_slice(&[3; 32]).unwrap());
        let text = format!("# Shedbell sudo keys\n{}  # the Duo\n\n", key.line());
        assert_eq!(parse_keys(&text).unwrap(), vec![key.clone()]);
        assert!(parse_keys("alex abc").is_err());
        assert!(parse_keys("alex !!! AAAA").is_err());
        assert!(parse_keys(&Key { credential: vec![1], ..key.clone() }.line()).is_err());
        assert!(parse_keys(&Key { public: vec![0; 64], ..key }.line()).is_err());
    }
}
