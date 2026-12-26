//! A security key as browsers see it: CTAPHID framing and the few CTAP2 commands a passkey needs. It
//! holds no keys. Every question goes to the iPhone, whose Secure Enclave signs (docs/protocol.md,
//! "Passkeys"). No I/O here: `linux/security_key.rs` moves the reports.

use std::collections::HashMap;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use ciborium::Value;

use crate::protocol::PasskeyAnswer;

pub const REPORT: usize = 64;
pub type Report = [u8; REPORT];

/// 64-byte reports in and out on the FIDO usage page.
pub const DESCRIPTOR: [u8; 34] = [
    0x06, 0xd0, 0xf1, 0x09, 0x01, 0xa1, 0x01, 0x09, 0x20, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x40, 0x81,
    0x02, 0x09, 0x21, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x40, 0x91, 0x02, 0xc0,
];

const BROADCAST: u32 = 0xffff_ffff;
/// CTAPHID commands.
const PING: u8 = 0x01;
const INIT: u8 = 0x06;
const CBOR: u8 = 0x10;
const CANCEL: u8 = 0x11;
const KEEPALIVE: u8 = 0x3b;
const ERROR: u8 = 0x3f;
/// CTAPHID errors.
const INVALID_COMMAND: u8 = 0x01;
const INVALID_LENGTH: u8 = 0x03;
const INVALID_SEQUENCE: u8 = 0x04;
const CHANNEL_BUSY: u8 = 0x06;
/// CBOR, and no U2F messages.
const CAPABILITIES: u8 = 0x04 | 0x08;
/// "Waiting for the person."
const PRESENCE_NEEDED: u8 = 0x02;
const LONGEST_MESSAGE: usize = 7609;
const MOST_CHANNELS: usize = 64;

/// CTAP2 commands and statuses.
const MAKE_CREDENTIAL: u8 = 0x01;
const GET_ASSERTION: u8 = 0x02;
const GET_INFO: u8 = 0x04;
const OK: u8 = 0x00;
const UNKNOWN_COMMAND: u8 = 0x01;
const INVALID_CBOR: u8 = 0x12;
const MISSING_PARAMETER: u8 = 0x14;
const CREDENTIAL_EXCLUDED: u8 = 0x19;
const UNSUPPORTED_ALGORITHM: u8 = 0x26;
const KEEPALIVE_CANCEL: u8 = 0x2d;
const NO_CREDENTIALS: u8 = 0x2e;

const ES256: i64 = -7;
/// The length of the iPhone's credential ids. Browsers leave out longer ones, which can't be ours.
const CREDENTIAL_ID: i64 = 32;
/// Chrome asks for a passkey on these to make a key blink that has nothing else to offer.
const NOT_SITES: [&str; 2] = ["make.me.blink", ".dummy"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Get,
    Make,
    /// Whether a credential is here, without the person noticing.
    Check,
}

struct Question {
    id: u64,
    channel: u32,
    op: Op,
    site: String,
    message: serde_json::Value,
    /// The site named the credentials it accepts.
    named: bool,
    asked: bool,
}

struct Incoming {
    command: u8,
    length: usize,
    data: Vec<u8>,
    next: u8,
}

#[derive(Default)]
pub struct SecurityKey {
    channels: u32,
    incoming: HashMap<u32, Incoming>,
    questions: Vec<Question>,
    asked: u64,
    gone: Vec<u64>,
}

impl SecurityKey {
    /// Takes a report from a browser; returns what to answer right away.
    pub fn receive(&mut self, report: &[u8]) -> Vec<Report> {
        let Some((channel, rest)) = report.split_first_chunk::<4>() else { return Vec::new() };
        let channel = u32::from_be_bytes(*channel);
        let Some((&kind, rest)) = rest.split_first() else { return Vec::new() };
        if kind & 0x80 != 0 {
            let Some((length, data)) = rest.split_first_chunk::<2>() else { return Vec::new() };
            let length = usize::from(u16::from_be_bytes(*length));
            if length > LONGEST_MESSAGE {
                return packets(channel, ERROR, &[INVALID_LENGTH]);
            }
            if self.incoming.len() >= MOST_CHANNELS {
                self.incoming.clear();
            }
            self.incoming.insert(channel, Incoming { command: kind & 0x7f, length, data: data.to_vec(), next: 0 });
        } else {
            // A stray continuation is ignored, as the standard asks.
            let Some(message) = self.incoming.get_mut(&channel) else { return Vec::new() };
            if message.next != kind {
                self.incoming.remove(&channel);
                return packets(channel, ERROR, &[INVALID_SEQUENCE]);
            }
            message.next += 1;
            message.data.extend_from_slice(rest);
        }
        if self.incoming.get(&channel).is_none_or(|m| m.data.len() < m.length) {
            return Vec::new();
        }
        let Some(mut message) = self.incoming.remove(&channel) else { return Vec::new() };
        message.data.truncate(message.length);
        self.command(channel, message.command, &message.data)
    }

    fn command(&mut self, channel: u32, command: u8, data: &[u8]) -> Vec<Report> {
        match command {
            INIT => {
                self.drop_question(channel);
                let given = if channel == BROADCAST {
                    self.channels += 1;
                    self.channels
                } else {
                    channel
                };
                let mut reply = data.to_vec();
                reply.extend(given.to_be_bytes());
                // CTAPHID version 2, device version 1.0.0.
                reply.extend([2, 1, 0, 0, CAPABILITIES]);
                packets(channel, INIT, &reply)
            }
            PING => packets(channel, PING, data),
            CANCEL if self.drop_question(channel) => packets(channel, CBOR, &[KEEPALIVE_CANCEL]),
            CANCEL => Vec::new(),
            CBOR if self.questions.iter().any(|q| q.channel == channel) => packets(channel, ERROR, &[CHANNEL_BUSY]),
            CBOR => match self.ctap(channel, data) {
                Some(reply) => packets(channel, CBOR, &reply),
                None => Vec::new(),
            },
            _ => packets(channel, ERROR, &[INVALID_COMMAND]),
        }
    }

    /// The reply to a CTAP2 command, or none when it takes the iPhone.
    fn ctap(&mut self, channel: u32, data: &[u8]) -> Option<Vec<u8>> {
        let (&command, body) = data.split_first()?;
        if command == GET_INFO {
            return Some(info());
        }
        if command != MAKE_CREDENTIAL && command != GET_ASSERTION {
            return Some(vec![UNKNOWN_COMMAND]);
        }
        let Ok(request) = ciborium::from_reader::<Value, _>(body) else { return Some(vec![INVALID_CBOR]) };
        let Some(mut question) = question(command, &request) else { return Some(vec![MISSING_PARAMETER]) };
        if command == MAKE_CREDENTIAL && !takes_es256(&request) {
            return Some(vec![UNSUPPORTED_ALGORITHM]);
        }
        self.asked += 1;
        question.id = self.asked;
        question.channel = channel;
        question.message["id"] = question.id.into();
        self.questions.push(question);
        None
    }

    /// Questions the iPhone hasn't been asked, with their sites. Whether they are about what it shows
    /// is for the caller to find out.
    pub fn unasked(&self) -> Vec<(u64, String)> {
        self.questions.iter()
            .filter(|q| !q.asked && !NOT_SITES.contains(&q.site.as_str()))
            .map(|q| (q.id, q.site.clone()))
            .collect()
    }

    /// The question for the iPhone, now asked; none if the browser gave up on it.
    pub fn ask(&mut self, id: u64) -> Option<String> {
        let question = self.questions.iter_mut().find(|q| q.id == id && !q.asked)?;
        question.asked = true;
        Some(question.message.to_string())
    }

    /// Another window is shown: takes back what the iPhone was asked. The browser keeps waiting, and the
    /// question can be asked again when its window comes back.
    pub fn withdraw(&mut self) {
        for question in self.questions.iter_mut().filter(|q| q.asked) {
            question.asked = false;
            self.gone.push(question.id);
        }
    }

    /// Passes the iPhone's answer on. Without a passkey the browser's prompt stays as it is, so the
    /// person can still pick another way there.
    pub fn answer(&mut self, answer: &PasskeyAnswer) -> Vec<Report> {
        let Some(at) = self.questions.iter().position(|q| q.id == answer.id && q.asked) else { return Vec::new() };
        let question = &self.questions[at];
        let reply = match question.op {
            Op::Make if answer.excluded => Some(vec![CREDENTIAL_EXCLUDED]),
            Op::Make => attestation(answer),
            Op::Get => assertion(answer, question.named),
            Op::Check => Some(checked(answer).unwrap_or_else(|| vec![NO_CREDENTIALS])),
        };
        let Some(reply) = reply else { return Vec::new() };
        let question = self.questions.remove(at);
        packets(question.channel, CBOR, &reply)
    }

    /// To be sent every 100 ms: browsers take a silent key for a broken one.
    pub fn still_waiting(&self) -> Vec<Report> {
        self.questions.iter().flat_map(|q| packets(q.channel, KEEPALIVE, &[PRESENCE_NEEDED])).collect()
    }

    /// Questions the iPhone was asked and the browser no longer waits for, as messages.
    pub fn take_gone(&mut self) -> Vec<String> {
        self.gone.drain(..).map(|id| serde_json::json!({ "t": "passkey", "id": id, "op": "gone" }).to_string()).collect()
    }

    fn drop_question(&mut self, channel: u32) -> bool {
        let Some(at) = self.questions.iter().position(|q| q.channel == channel) else { return false };
        let question = self.questions.remove(at);
        if question.asked {
            self.gone.push(question.id);
        }
        true
    }
}

fn packets(channel: u32, command: u8, data: &[u8]) -> Vec<Report> {
    let mut first = [0; REPORT];
    first[..4].copy_from_slice(&channel.to_be_bytes());
    first[4] = command | 0x80;
    first[5..7].copy_from_slice(&(data.len() as u16).to_be_bytes());
    let (head, rest) = data.split_at(data.len().min(REPORT - 7));
    first[7..7 + head.len()].copy_from_slice(head);
    let mut reports = vec![first];
    for (sequence, chunk) in rest.chunks(REPORT - 5).enumerate() {
        let mut next = [0; REPORT];
        next[..4].copy_from_slice(&channel.to_be_bytes());
        next[4] = sequence as u8;
        next[5..5 + chunk.len()].copy_from_slice(chunk);
        reports.push(next);
    }
    reports
}

fn info() -> Vec<u8> {
    let options = [("rk", true), ("up", true), ("uv", true), ("plat", false)];
    reply(vec![
        (1, Value::Array(vec!["FIDO_2_0".into()])),
        (3, Value::Bytes(vec![0; 16])),
        (4, Value::Map(options.map(|(name, on)| (name.into(), on.into())).to_vec())),
        (5, 2048.into()),
        (7, 16.into()),
        (8, CREDENTIAL_ID.into()),
    ])
}

/// A make or get request as a question for the iPhone, still without its id and channel.
fn question(command: u8, request: &Value) -> Option<Question> {
    let make = command == MAKE_CREDENTIAL;
    let (site, hash) = if make {
        (named(numbered(request, 2)?, "id")?, numbered(request, 1)?)
    } else {
        (numbered(request, 1)?, numbered(request, 2)?)
    };
    let (site, hash) = (site.as_text()?.to_string(), hash.as_bytes()?);
    let credentials: Vec<String> = numbered(request, if make { 5 } else { 3 })
        .and_then(Value::as_array).into_iter().flatten()
        .filter_map(|c| named(c, "id")?.as_bytes().map(|id| BASE64_STANDARD.encode(id)))
        .collect();
    let silent = !make && numbered(request, 5).and_then(|o| named(o, "up")?.as_bool()) == Some(false);
    let op = if make { Op::Make } else if silent { Op::Check } else { Op::Get };
    let mut message = serde_json::json!({
        "t": "passkey",
        "op": match op { Op::Get => "get", Op::Make => "make", Op::Check => "check" },
        "site": site, "hash": BASE64_STANDARD.encode(hash), "credentials": credentials,
    });
    if make {
        let user = numbered(request, 3)?;
        let text = |key| named(user, key).and_then(Value::as_text).unwrap_or_default();
        message["user"] = serde_json::json!({
            "id": BASE64_STANDARD.encode(named(user, "id")?.as_bytes()?),
            "name": text("name"), "displayName": text("displayName"),
        });
    }
    Some(Question { id: 0, channel: 0, op, site, message, named: !credentials.is_empty(), asked: false })
}

fn takes_es256(request: &Value) -> bool {
    numbered(request, 4).and_then(Value::as_array).into_iter().flatten()
        .any(|kind| named(kind, "alg").and_then(Value::as_integer) == Some(ES256.into()))
}

fn attestation(answer: &PasskeyAnswer) -> Option<Vec<u8>> {
    let statement = Value::Map(vec![("alg".into(), ES256.into()), ("sig".into(), bytes(&answer.signature)?)]);
    Some(reply(vec![(1, "packed".into()), (2, bytes(&answer.auth_data)?), (3, statement)]))
}

fn assertion(answer: &PasskeyAnswer, named: bool) -> Option<Vec<u8>> {
    let mut entries = vec![
        (1, credential(answer)?),
        (2, bytes(&answer.auth_data)?),
        (3, bytes(&answer.signature)?),
        (4, Value::Map(vec![("id".into(), bytes(&answer.user)?)])),
    ];
    if !named {
        // The person picked the account on the iPhone: without this Chrome asks them once more.
        entries.push((6, true.into()));
    }
    Some(reply(entries))
}

/// Nobody was asked, so there is nothing to sign: browsers only look at the credential here.
fn checked(answer: &PasskeyAnswer) -> Option<Vec<u8>> {
    Some(reply(vec![(1, credential(answer)?), (2, Value::Bytes(vec![0; 37])), (3, Value::Bytes(vec![0; 70]))]))
}

fn credential(answer: &PasskeyAnswer) -> Option<Value> {
    Some(Value::Map(vec![("id".into(), bytes(&answer.credential)?), ("type".into(), "public-key".into())]))
}

fn bytes(field: &Option<String>) -> Option<Value> {
    BASE64_STANDARD.decode(field.as_ref()?).ok().map(Value::Bytes)
}

fn reply(entries: Vec<(i64, Value)>) -> Vec<u8> {
    let map = Value::Map(entries.into_iter().map(|(key, value)| (key.into(), value)).collect());
    let mut out = vec![OK];
    ciborium::into_writer(&map, &mut out).expect("writing to memory");
    out
}

fn numbered(map: &Value, key: i64) -> Option<&Value> {
    map.as_map()?.iter().find(|(k, _)| k.as_integer() == Some(key.into())).map(|(_, value)| value)
}

fn named<'a>(map: &'a Value, key: &str) -> Option<&'a Value> {
    map.as_map()?.iter().find(|(k, _)| k.as_text() == Some(key)).map(|(_, value)| value)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHANNEL: u32 = 9;

    fn cbor(command: u8, entries: Vec<(i64, Value)>) -> Vec<u8> {
        let mut data = reply(entries);
        data[0] = command;
        data
    }

    fn message(reports: &[Report]) -> (u8, Vec<u8>) {
        let length = usize::from(u16::from_be_bytes([reports[0][5], reports[0][6]]));
        let mut data = reports[0][7..].to_vec();
        reports[1..].iter().for_each(|r| data.extend(&r[5..]));
        data.truncate(length);
        (reports[0][4] & 0x7f, data)
    }

    fn send(key: &mut SecurityKey, command: u8, data: &[u8]) -> Option<(u8, Vec<u8>)> {
        let replies: Vec<Report> = packets(CHANNEL, command, data).iter().flat_map(|r| key.receive(r)).collect();
        (!replies.is_empty()).then(|| message(&replies))
    }

    fn descriptor(id: &[u8]) -> Value {
        Value::Map(vec![("id".into(), Value::Bytes(id.to_vec())), ("type".into(), "public-key".into())])
    }

    fn get(site: &str, credentials: Vec<Value>, up: bool) -> Vec<u8> {
        cbor(GET_ASSERTION, vec![
            (1, site.into()), (2, Value::Bytes(vec![7; 32])), (3, Value::Array(credentials)),
            (5, Value::Map(vec![("up".into(), up.into())])),
        ])
    }

    fn make(alg: i64) -> Vec<u8> {
        let kind = Value::Map(vec![("alg".into(), alg.into()), ("type".into(), "public-key".into())]);
        cbor(MAKE_CREDENTIAL, vec![
            (1, Value::Bytes(vec![7; 32])),
            (2, Value::Map(vec![("id".into(), "github.com".into())])),
            (3, Value::Map(vec![("id".into(), Value::Bytes(vec![1, 2])), ("name".into(), "octocat".into())])),
            (4, Value::Array(vec![kind])),
            (5, Value::Array(vec![descriptor(&[3])])),
        ])
    }

    fn answer(id: u64) -> PasskeyAnswer {
        let some = |bytes: &[u8]| Some(BASE64_STANDARD.encode(bytes));
        PasskeyAnswer { id, credential: some(&[4; 32]), auth_data: some(&[5; 164]), signature: some(&[6; 71]), user: some(&[1, 2]), excluded: false }
    }

    fn body(data: &[u8]) -> Value {
        assert_eq!(data[0], OK);
        ciborium::from_reader(&data[1..]).unwrap()
    }

    #[test]
    fn a_browser_gets_a_channel_and_the_abilities() {
        let mut key = SecurityKey::default();
        let nonce = [1, 2, 3, 4, 5, 6, 7, 8];
        let (command, data) = message(&key.receive(&packets(BROADCAST, INIT, &nonce)[0]));
        assert_eq!((command, data.len(), &data[..8]), (INIT, 17, &nonce[..]));
        assert_ne!(data[8..12], message(&key.receive(&packets(BROADCAST, INIT, &nonce)[0])).1[8..12], "one channel each");
        let (_, info) = send(&mut key, CBOR, &[GET_INFO]).unwrap();
        assert_eq!(named(numbered(&body(&info), 4).unwrap(), "uv").unwrap().as_bool(), Some(true));
    }

    #[test]
    fn signing_in_asks_the_iphone_and_passes_its_signature_on() {
        let mut key = SecurityKey::default();
        assert!(send(&mut key, CBOR, &get("github.com", vec![], true)).is_none(), "waits for the person");
        assert_eq!(key.unasked(), [(1, "github.com".to_string())]);
        assert!(key.answer(&answer(1)).is_empty(), "nobody was asked yet");
        let asked: serde_json::Value = serde_json::from_str(&key.ask(1).unwrap()).unwrap();
        assert_eq!((&asked["op"], &asked["site"]), (&"get".into(), &"github.com".into()));
        assert_eq!(message(&key.still_waiting()), (KEEPALIVE, vec![PRESENCE_NEEDED]));
        let (_, data) = message(&key.answer(&answer(1)));
        let signed = body(&data);
        assert_eq!(numbered(&signed, 3).unwrap().as_bytes().unwrap(), &vec![6; 71]);
        assert_eq!(numbered(&signed, 6).unwrap().as_bool(), Some(true), "Chrome need not ask which account");
        assert!(key.still_waiting().is_empty());
    }

    #[test]
    fn no_passkey_leaves_the_browsers_prompt_alone() {
        let mut key = SecurityKey::default();
        send(&mut key, CBOR, &get("github.com", vec![descriptor(&[3])], true));
        key.ask(1);
        let none = PasskeyAnswer { id: 1, ..Default::default() };
        assert!(key.answer(&none).is_empty());
        assert_eq!(key.still_waiting().len(), 1);
        // The site named its credentials: then the choice of account isn't ours to report.
        let (_, data) = message(&key.answer(&answer(1)));
        assert!(numbered(&body(&data), 6).is_none());
    }

    #[test]
    fn a_silent_check_is_answered_either_way() {
        for (reply, status) in [(PasskeyAnswer { id: 1, ..Default::default() }, NO_CREDENTIALS), (answer(1), OK)] {
            let mut key = SecurityKey::default();
            send(&mut key, CBOR, &get("github.com", vec![descriptor(&[3])], false));
            assert!(key.ask(1).unwrap().contains(r#""op":"check""#));
            assert_eq!(message(&key.answer(&reply)).1[0], status);
        }
    }

    #[test]
    fn saving_a_passkey() {
        let mut key = SecurityKey::default();
        assert_eq!(send(&mut key, CBOR, &make(-257)), Some((CBOR, vec![UNSUPPORTED_ALGORITHM])));
        assert!(send(&mut key, CBOR, &make(ES256)).is_none());
        let asked: serde_json::Value = serde_json::from_str(&key.ask(1).unwrap()).unwrap();
        assert_eq!(asked["user"], serde_json::json!({ "id": "AQI=", "name": "octocat", "displayName": "" }));
        assert_eq!(asked["credentials"], serde_json::json!(["Aw=="]));
        let (_, data) = message(&key.answer(&answer(1)));
        assert_eq!(numbered(&body(&data), 2).unwrap().as_bytes().unwrap().len(), 164);
        send(&mut key, CBOR, &make(ES256));
        key.ask(2);
        let known = PasskeyAnswer { id: 2, excluded: true, ..Default::default() };
        assert_eq!(message(&key.answer(&known)).1, [CREDENTIAL_EXCLUDED]);
    }

    #[test]
    fn a_closed_prompt_leaves_the_iphone_too() {
        let mut key = SecurityKey::default();
        send(&mut key, CBOR, &get("github.com", vec![], true));
        assert_eq!(send(&mut key, CBOR, &get("github.com", vec![], true)), Some((ERROR, vec![CHANNEL_BUSY])));
        key.ask(1);
        assert_eq!(send(&mut key, CANCEL, &[]), Some((CBOR, vec![KEEPALIVE_CANCEL])));
        assert_eq!(key.take_gone(), [r#"{"id":1,"op":"gone","t":"passkey"}"#]);
        assert!(key.answer(&answer(1)).is_empty());
    }

    #[test]
    fn requests_that_only_make_a_key_blink_never_reach_the_iphone() {
        let mut key = SecurityKey::default();
        send(&mut key, CBOR, &get("make.me.blink", vec![], true));
        assert!(key.unasked().is_empty());
        assert_eq!(key.still_waiting().len(), 1);
    }

    #[test]
    fn broken_messages_are_refused() {
        let mut key = SecurityKey::default();
        assert_eq!(send(&mut key, CBOR, &[GET_ASSERTION, 0xff]), Some((CBOR, vec![INVALID_CBOR])));
        assert_eq!(send(&mut key, CBOR, &cbor(GET_ASSERTION, vec![(1, "github.com".into())])), Some((CBOR, vec![MISSING_PARAMETER])));
        assert_eq!(send(&mut key, 0x40, &[]), Some((ERROR, vec![INVALID_COMMAND])));
        let long = packets(CHANNEL, CBOR, &[0; 200]);
        key.receive(&long[0]);
        assert_eq!(message(&key.receive(&long[2])), (ERROR, vec![INVALID_SEQUENCE]));
        assert!(key.receive(&[1, 2]).is_empty());
    }

    #[test]
    fn switching_windows_takes_the_question_back() {
        let mut key = SecurityKey::default();
        assert!(send(&mut key, CBOR, &get("github.com", vec![], true)).is_none());
        key.ask(1).unwrap();
        key.withdraw();
        assert_eq!(key.take_gone().len(), 1);
        assert!(key.answer(&answer(1)).is_empty(), "too late");
        assert_eq!(key.unasked().len(), 1, "can be asked again");
        assert!(key.ask(1).is_some());
        assert!(!key.answer(&answer(1)).is_empty());
    }
}
