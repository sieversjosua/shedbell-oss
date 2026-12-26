//! End to end against a running daemon, with a fake iPhone that signs in software: setup, an approved
//! command, a declined one and a swapped one. Everything but sudo itself and the Secure Enclave.
//!
//!   cargo run -p shedbell-sudo --example e2e -- <local port> <tailnet ip:port>
//!
//! With a real sudo that loads the plugin, the same fake iPhone in two steps: `setup` saves its key in <dir>
//! and prints the key line; `answer` waits for one sudo request, prints its statement and approves or
//! declines it.
//!
//!   e2e setup <local port> <tailnet ip:port> <dir>
//!   e2e answer <tailnet ip:port> <dir> approve|decline

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use base64::Engine;
use base64::prelude::BASE64_STANDARD as B64;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use shedbell_sudo::daemon::{self, Outcome};
use shedbell_sudo::{Statement, auth_data, parse_keys, verify};

fn http(address: &str, method: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
    let body = body.map(Value::to_string).unwrap_or_default();
    let mut stream = TcpStream::connect(address).expect("connect");
    stream.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    write!(stream, "{method} {path} HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    let (head, body) = reply.split_once("\r\n\r\n").unwrap_or((&reply, ""));
    let status = head.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    std::fs::File::open("/dev/urandom").unwrap().read_exact(&mut bytes).unwrap();
    bytes
}

/// The iPhone's side: the open sudo request, once it shows up.
fn pending_sudo(phone: &str) -> String {
    for _ in 0..100 {
        let (_, list) = http(phone, "GET", "/v1/requests", None);
        if let Some(id) = list.as_array().into_iter().flatten().filter_map(|r| r["id"].as_str()).find(|id| id.starts_with("r_su")) {
            return id.to_string();
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("no sudo request reached the phone");
}

fn sign(key: &SigningKey, data: &[u8], hash: &[u8]) -> String {
    let signature: Signature = key.sign(&[data, hash].concat());
    B64.encode(signature.to_der().as_bytes())
}

fn statement(host: &str, argv: &[&str]) -> String {
    Statement {
        v: 1,
        host: host.into(),
        user: std::env::var("USER").unwrap_or_default(),
        runas: "root".into(),
        cwd: "/tmp".into(),
        command: format!("/usr/bin/{}", argv[0]),
        argv: argv.iter().map(|a| a.to_string()).collect(),
        env: vec!["PATH=/usr/bin".into()],
        nonce: B64.encode(random::<32>()),
        at: 1,
    }
    .text()
}

/// Setup: the iPhone makes a key, the daemon turns it into a key line.
fn setup(local: &str, phone: &str) -> (String, SigningKey, [u8; 32], String) {
    let (status, created) = http(local, "POST", "/v1/sudo/setup", None);
    assert_eq!(status, 200, "setup: {created}");
    let id = created["id"].as_str().unwrap().to_string();
    assert!(id.starts_with("r_su"));
    let (status, payload) = http(phone, "GET", &format!("/v1/requests/{id}/sudo"), None);
    assert_eq!(status, 200, "payload: {payload}");
    let question = &payload["question"];
    assert_eq!(question["op"], "make");
    let site = question["site"].as_str().unwrap().to_string();
    let host = site.strip_prefix("sudo://").unwrap().to_string();
    let key = SigningKey::from_slice(&random::<32>()).unwrap();
    let credential = random::<32>();
    let point = key.verifying_key().to_encoded_point(false);
    let mut data = Sha256::digest(site.as_bytes()).to_vec();
    data.push(0x45);
    data.extend([0; 20]);
    data.extend(32u16.to_be_bytes());
    data.extend(credential);
    data.extend([0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
    data.extend(&point.as_bytes()[1..33]);
    data.extend([0x22, 0x58, 0x20]);
    data.extend(&point.as_bytes()[33..65]);
    let hash = B64.decode(question["hash"].as_str().unwrap()).unwrap();
    let answer = json!({ "t": "passkey", "id": question["id"], "credential": B64.encode(credential),
        "authData": B64.encode(&data), "signature": sign(&key, &data, &hash) });
    let (status, _) = http(phone, "POST", &format!("/v1/requests/{id}/sudo"), Some(&answer));
    assert_eq!(status, 204);
    let (_, done) = http(local, "GET", &format!("/v1/requests/{id}/wait?timeout_s=5"), None);
    assert_eq!(done["status"], "resolved");
    (host, key, credential, done["answer"].as_str().unwrap().to_string())
}

/// One sudo request from a real sudo: show its statement, then sign it or decline.
fn answer(phone: &str, dir: &str, approve: bool) {
    let read = |name: &str| std::fs::read_to_string(format!("{dir}/{name}")).unwrap().trim().to_string();
    let key = SigningKey::from_slice(&B64.decode(read("key")).unwrap()).unwrap();
    let (host, credential) = (read("host"), read("credential"));
    let id = pending_sudo(phone);
    let (_, payload) = http(phone, "GET", &format!("/v1/requests/{id}/sudo"), None);
    let shown = payload["statement"].as_str().unwrap();
    println!("{shown}");
    if !approve {
        assert_eq!(http(phone, "POST", &format!("/v1/requests/{id}/decline"), Some(&json!({}))).0, 200);
        return;
    }
    let data = auth_data(&host);
    let answer = json!({ "credential": credential, "authData": B64.encode(&data),
        "signature": sign(&key, &data, &Sha256::digest(shown.as_bytes())) });
    assert_eq!(http(phone, "POST", &format!("/v1/requests/{id}/sudo"), Some(&answer)).0, 204);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args[1].as_str() {
        "setup" => {
            let (host, key, credential, line) = setup(&format!("127.0.0.1:{}", args[2]), &args[3]);
            let dir = &args[4];
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(format!("{dir}/key"), B64.encode(key.to_bytes())).unwrap();
            std::fs::write(format!("{dir}/credential"), B64.encode(credential)).unwrap();
            std::fs::write(format!("{dir}/host"), host).unwrap();
            println!("{line}");
            return;
        }
        "answer" => return answer(&args[2], &args[3], args[4] == "approve"),
        _ => {}
    }
    let (port, phone) = (args[1].parse::<u16>().unwrap(), args[2].as_str());
    let local = format!("127.0.0.1:{port}");
    let (host, key, credential, line) = setup(&local, phone);
    let keys = parse_keys(&line).unwrap();
    assert_eq!(keys[0].credential, credential);
    println!("setup: ok ({})", line.split(' ').next().unwrap());
    let credentials = vec![B64.encode(credential)];

    // An approved command: the phone signs exactly the statement it was shown.
    let text = statement(&host, &["id", "-u"]);
    let waiting = {
        let (text, credentials) = (text.clone(), credentials.clone());
        std::thread::spawn(move || daemon::ask(port, &text, &credentials))
    };
    let id = pending_sudo(phone);
    let (_, payload) = http(phone, "GET", &format!("/v1/requests/{id}/sudo"), None);
    assert_eq!(payload["statement"].as_str(), Some(text.as_str()), "the phone sees the plugin's bytes");
    assert_eq!(payload["credentials"], json!(credentials));
    let data = auth_data(&host);
    let shown = payload["statement"].as_str().unwrap();
    let answer = json!({ "t": "passkey", "id": 0, "credential": credentials[0], "authData": B64.encode(&data),
        "signature": sign(&key, &data, &Sha256::digest(shown.as_bytes())) });
    assert_eq!(http(phone, "POST", &format!("/v1/requests/{id}/sudo"), Some(&answer)).0, 204);
    let Outcome::Signed(signed) = waiting.join().unwrap() else { panic!("not signed") };
    assert!(verify(&text, &host, &signed, &keys));
    println!("approve: ok");

    // Declined on the phone.
    let waiting = {
        let (text, credentials) = (statement(&host, &["rm", "-rf", "/"]), credentials.clone());
        std::thread::spawn(move || daemon::ask(port, &text, &credentials))
    };
    let id = pending_sudo(phone);
    assert_eq!(http(phone, "POST", &format!("/v1/requests/{id}/decline"), Some(&json!({}))).0, 200);
    assert_eq!(waiting.join().unwrap(), Outcome::Declined);
    println!("decline: ok");

    // A daemon (or anyone between) shows the phone another command: the plugin refuses the signature.
    let text = statement(&host, &["rm", "-rf", "/"]);
    let waiting = {
        let (text, credentials) = (text.clone(), credentials.clone());
        std::thread::spawn(move || daemon::ask(port, &text, &credentials))
    };
    let id = pending_sudo(phone);
    let swapped = statement(&host, &["id", "-u"]);
    let answer = json!({ "credential": credentials[0], "authData": B64.encode(&data),
        "signature": sign(&key, &data, &Sha256::digest(swapped.as_bytes())) });
    assert_eq!(http(phone, "POST", &format!("/v1/requests/{id}/sudo"), Some(&answer)).0, 204);
    let Outcome::Signed(signed) = waiting.join().unwrap() else { panic!("not signed") };
    assert!(!verify(&text, &host, &signed, &keys));
    println!("swapped command refused: ok");

    // The plugin gives up (sudo was interrupted): the request is withdrawn from the phone.
    let mut stream = TcpStream::connect(&local).unwrap();
    let body = json!({ "statement": statement(&host, &["true"]), "credentials": credentials }).to_string();
    write!(stream, "POST /v1/sudo HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    let id = pending_sudo(phone);
    drop(stream);
    let (_, closed) = http(&local, "GET", &format!("/v1/requests/{id}/wait?timeout_s=5"), None);
    assert_eq!(closed["status"], "cancelled");
    assert_eq!(http(phone, "GET", &format!("/v1/requests/{id}/sudo"), None).0, 410);
    println!("interrupted: ok");
}
