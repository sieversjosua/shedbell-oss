//! Sudo with Face ID, the daemon's part (docs/protocol.md, "Sudo with Face ID"): carry the plugin's
//! statement to the iPhone and its signature back, and make the key at setup. Nothing here decides
//! whether a command runs; the plugin checks the signature against root's key list itself.

use std::sync::Mutex;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use ciborium::Value;
use serde_json::json;
use sha2::{Digest, Sha256};
use shedbell_sudo::{Answer, Key, Statement};

use crate::protocol::PasskeyAnswer;

/// The longest statement accepted: argv can be long, not endless.
pub const LONGEST_STATEMENT: usize = 64 * 1024;
/// The setup question's id.
const SETUP: u64 = 1;

/// What one `r_su` request asks the iPhone. Served only on its own route, never journaled.
pub struct Ask {
    kind: AskKind,
    /// The iPhone's signature, for the plugin waiting on `POST /v1/sudo`.
    signed: Mutex<Option<Answer>>,
}

enum AskKind {
    /// The plugin's statement, byte for byte, and the credentials root listed for this user.
    Command { statement: String, credentials: Vec<String> },
    /// Save a key for this user and host.
    Setup { user: String, host: String, question: serde_json::Value },
}

impl std::fmt::Debug for Ask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Ask([sudo])")
    }
}

impl Ask {
    /// Keep argv and the environment exclusively on the dedicated phone route.
    pub fn command(statement: String, credentials: Vec<String>) -> Option<Self> {
        if statement.len() > LONGEST_STATEMENT || credentials.len() > 16 || credentials.iter().any(|c| c.len() > 256) {
            return None;
        }
        let parsed: Statement = serde_json::from_str(&statement).ok()?;
        if parsed.v != 1 || parsed.argv.is_empty() {
            return None;
        }
        Some(Self { kind: AskKind::Command { statement, credentials }, signed: Mutex::new(None) })
    }

    /// Setup for `user` on `host`: a `make` question for `sudo://<host>` (docs/protocol.md, "Passkeys").
    pub fn setup(user: String, host: String) -> Self {
        let random = |n: usize| {
            let mut bytes = vec![0; n];
            getrandom::fill(&mut bytes).expect("the system's random source");
            BASE64_STANDARD.encode(bytes)
        };
        let question = json!({
            "t": "passkey", "id": SETUP, "op": "make", "site": shedbell_sudo::site(&host),
            "hash": random(32), "credentials": [],
            // Random each time: a key from another setup, or another shed of the same name, stays.
            "user": { "id": random(16), "name": user, "displayName": format!("{user} on {host}") },
        });
        Self { kind: AskKind::Setup { user, host, question }, signed: Mutex::new(None) }
    }

    pub fn reason(&self) -> &'static str {
        match self.kind {
            AskKind::Command { .. } => "Review a sudo command",
            AskKind::Setup { .. } => "Set up sudo on this iPhone",
        }
    }

    /// `GET /v1/requests/{id}/sudo`.
    pub fn payload(&self) -> serde_json::Value {
        match &self.kind {
            AskKind::Command { statement, credentials } => json!({ "statement": statement, "credentials": credentials }),
            AskKind::Setup { question, .. } => json!({ "question": question }),
        }
    }

    /// Takes the iPhone's answer. `Ok(Some(line))`: setup made this key line. `Ok(None)`: the signature is
    /// kept for the plugin. `Err`: the answer doesn't fit the question.
    pub fn take(&self, answer: &PasskeyAnswer) -> Result<Option<String>, &'static str> {
        match &self.kind {
            AskKind::Command { .. } => {
                let (Some(credential), Some(auth_data), Some(signature)) =
                    (answer.credential.clone(), answer.auth_data.clone(), answer.signature.clone())
                else {
                    return Err("credential, authData and signature are required");
                };
                *self.signed.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                    Some(Answer { credential, auth_data, signature });
                Ok(None)
            }
            AskKind::Setup { user, host, question } if answer.id == SETUP => {
                let challenge = BASE64_STANDARD.decode(question["hash"].as_str().unwrap_or_default()).unwrap_or_default();
                key_line(user, host, &challenge, answer).map(Some).ok_or("not a new key for this host and request")
            }
            AskKind::Setup { .. } => Err("another question"),
        }
    }

    pub fn signed(&self) -> Option<Answer> {
        self.signed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
}

/// The key list line for a new key, read from the `make` answer's authData: SHA-256 of the site, flags
/// with "attested credential data", the counter, a model id, the credential and its COSE key.
fn key_line(user: &str, host: &str, challenge: &[u8], answer: &PasskeyAnswer) -> Option<String> {
    let data = BASE64_STANDARD.decode(answer.auth_data.as_ref()?).ok()?;
    let credential = BASE64_STANDARD.decode(answer.credential.as_ref()?).ok()?;
    if data.get(..32)? != &Sha256::digest(shedbell_sudo::site(host).as_bytes())[..] || data.get(32)? & 0x45 != 0x45 {
        return None;
    }
    let length = usize::from(u16::from_be_bytes([*data.get(53)?, *data.get(54)?]));
    if length != 32 || data.get(55..55 + length)? != credential.as_slice() {
        return None;
    }
    let cose: Value = ciborium::from_reader(data.get(55 + length..)?).ok()?;
    let field = |key: i64| {
        cose.as_map()?.iter().find(|(k, _)| k.as_integer() == Some(key.into())).map(|(_, v)| v.clone())
    };
    // EC2, ES256, P-256.
    if field(1)?.as_integer()? != 2.into() || field(3)?.as_integer()? != (-7).into() || field(-1)?.as_integer()? != 1.into() {
        return None;
    }
    let (x, y) = (field(-2)?.into_bytes().ok()?, field(-3)?.into_bytes().ok()?);
    if x.len() != 32 || y.len() != 32 {
        return None;
    }
    let key = Key { user: user.into(), credential, public: [x, y].concat() };
    let signature = BASE64_STANDARD.decode(answer.signature.as_ref()?).ok()?;
    key.verifies(data, challenge, &signature).then(|| key.line())
}

/// The owner's login name.
pub fn user() -> Option<String> {
    // SAFETY: getpwuid returns a pointer into static storage or null; read at once.
    unsafe {
        let entry = libc::getpwuid(libc::getuid());
        if entry.is_null() {
            return None;
        }
        std::ffi::CStr::from_ptr((*entry).pw_name).to_str().ok().map(String::from)
    }
}

/// Keep the entire setup visible. No user-controlled data on a root command's stdin.
pub fn instructions(line: &str, user: &str, port: u16) -> Option<String> {
    let keys = shedbell_sudo::parse_keys(line).ok()?;
    let [key] = keys.as_slice() else { return None };
    // Keep the account literal in both the root shell and sudoers. Uppercase aliases include ALL.
    if key.user != user || key.line() != line || port == 0
        || !user.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        || !user.bytes().any(|c| c.is_ascii_lowercase())
        || !user.bytes().all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
    {
        return None;
    }
    let fingerprint = format!("{:x}", Sha256::digest(&key.public));
    Some(format!(
        "Compare this key fingerprint with the one on your iPhone for {user}.
  {fingerprint}

Stop here if they differ. Stop all agents running as {user}. From a trusted checkout, build as a regular user.
  cargo build --locked --release -p shedbell-sudo

Open an independent root shell in that trusted checkout. Keep it open for recovery.
  /usr/bin/bash scripts/sudo-setup.sh enable '{line}' {port} </dev/null

Approve /usr/bin/id -u on the new iPhone to test the key before enabling Defaults:{user} !authenticate.
Once enabled, try sudo id -u </dev/null as {user}.

To restore password authentication, run this in the independent root shell.
  /usr/bin/bash scripts/sudo-setup.sh disable {user}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use p256::ecdsa::{Signature, SigningKey, signature::Signer};

    fn test_key() -> Key {
        let signing = SigningKey::from_slice(&[4; 32]).unwrap();
        let point = signing.verifying_key().to_encoded_point(false);
        Key { user: "alex".into(), credential: vec![9; 32], public: point.as_bytes()[1..].to_vec() }
    }

    fn statement(argv: &[&str]) -> String {
        Statement {
            v: 1,
            host: "shed".into(),
            user: "alex".into(),
            runas: "root".into(),
            cwd: "/home/alex".into(),
            command: "/usr/bin/x".into(),
            argv: argv.iter().map(|a| a.to_string()).collect(),
            env: Vec::new(),
            nonce: "AA==".into(),
            at: 1,
        }
        .text()
    }

    #[test]
    fn only_the_sudo_route_carries_the_command() {
        let text = statement(&["pacman", "-Syu"]);
        let ask = Ask::command(text.clone(), vec!["AQ==".into()]).unwrap();
        assert_eq!(ask.payload(), json!({ "statement": text, "credentials": ["AQ=="] }));
        let request = crate::store::Store::default().create_sudo(ask);
        assert!(!serde_json::to_string(&request).unwrap().contains("pacman"));
        assert!(!format!("{request:?}").contains("pacman"));
        assert!(Ask::command("{}".into(), Vec::new()).is_none());
        assert!(Ask::command(statement(&[]), Vec::new()).is_none());
    }

    #[test]
    fn a_signature_waits_for_the_plugin() {
        let ask = Ask::command(statement(&["id"]), Vec::new()).unwrap();
        assert!(ask.take(&PasskeyAnswer { id: 0, ..Default::default() }).is_err());
        let answer = PasskeyAnswer {
            credential: Some("AQ==".into()), auth_data: Some("Ag==".into()), signature: Some("Aw==".into()),
            ..Default::default()
        };
        assert_eq!(ask.take(&answer), Ok(None));
        assert_eq!(ask.signed().unwrap().signature, "Aw==");
    }

    /// authData as the iPhone builds it for a new key (apps/ios, `AuthenticatorData.new`).
    fn new_key_data(site: &str, credential: &[u8], x: &[u8], y: &[u8]) -> Vec<u8> {
        let mut data = Sha256::digest(site.as_bytes()).to_vec();
        data.push(0x45);
        data.extend([0; 4]);
        data.extend([0; 16]);
        data.extend((credential.len() as u16).to_be_bytes());
        data.extend(credential);
        data.extend([0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
        data.extend(x);
        data.extend([0x22, 0x58, 0x20]);
        data.extend(y);
        data
    }

    #[test]
    fn setup_turns_the_new_key_into_a_key_line() {
        let ask = Ask::setup("alex".into(), "shed".into());
        let question = ask.payload()["question"].clone();
        assert_eq!(question["site"], "sudo://shed");
        assert_eq!(question["op"], "make");
        assert_eq!(question["credentials"], json!([]));
        assert_ne!(Ask::setup("alex".into(), "shed".into()).payload()["question"]["user"]["id"], question["user"]["id"]);

        let key = test_key();
        let challenge = BASE64_STANDARD.decode(question["hash"].as_str().unwrap()).unwrap();
        let answer = |site: &str| {
            let data = new_key_data(site, &key.credential, &key.public[..32], &key.public[32..]);
            let signing = SigningKey::from_slice(&[4; 32]).unwrap();
            let signature: Signature = signing.sign(&[&data[..], &challenge].concat());
            PasskeyAnswer {
                id: SETUP,
                credential: Some(BASE64_STANDARD.encode(&key.credential)),
                auth_data: Some(BASE64_STANDARD.encode(data)),
                signature: Some(BASE64_STANDARD.encode(signature.to_der().as_bytes())),
                ..Default::default()
            }
        };
        let line = ask.take(&answer("sudo://shed")).unwrap().unwrap();
        assert_eq!(line, key.line());
        let next = Ask::setup("alex".into(), "shed".into());
        assert!(next.take(&answer("sudo://shed")).is_err(), "another setup challenge");
        assert!(ask.take(&PasskeyAnswer { signature: Some("AA==".into()), ..answer("sudo://shed") }).is_err());
        assert!(ask.take(&answer("github.com")).is_err(), "a key for another site");
        assert!(ask.take(&PasskeyAnswer { id: 7, ..answer("sudo://shed") }).is_err(), "another question");
    }

    #[test]
    fn instructions_name_the_key_and_the_user() {
        let key = test_key();
        let line = key.line();
        let text = instructions(&line, "alex", 9641).unwrap();
        assert!(text.contains(&format!("scripts/sudo-setup.sh enable '{line}' 9641 </dev/null")));
        assert!(text.contains(&format!("{:x}", Sha256::digest(&key.public))));
        assert!(text.contains("Defaults:alex !authenticate"));
        assert!(text.contains("scripts/sudo-setup.sh disable alex"));
        assert_eq!(instructions(&line, "sam", 8641), None, "a key for someone else");
        assert_eq!(instructions("alex AQ== Ag==", "alex", 8641), None, "not a key");
        assert_eq!(instructions(&format!("{line}\n{line}"), "alex", 8641), None, "two keys");
        assert_eq!(instructions(&format!("{line} # extra"), "alex", 8641), None);
        for name in ["al'ex", "ALL", "_ROOT", "0alex", "-alex"] {
            let invalid = Key { user: name.into(), ..key.clone() };
            assert_eq!(instructions(&invalid.line(), name, 8641), None);
        }
    }
}
