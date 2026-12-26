//! Asks the daemon on loopback to ring the iPhone (`POST /v1/sudo`). Plain HTTP/1.1 over a socket: this
//! code runs inside sudo, as root, so it stays small.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use crate::Answer;

/// The daemon holds the request for 290 s at most.
const PATIENCE: Duration = Duration::from_secs(300);
const LONGEST_REPLY: u64 = 64 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Signed(Answer),
    /// Declined on the iPhone, or withdrawn.
    Declined,
    /// Nobody answered in time.
    Unanswered,
    /// No daemon, or it answered nonsense.
    Unreachable,
}

pub fn ask(port: u16, statement: &str, credentials: &[String]) -> Outcome {
    let body = serde_json::json!({ "statement": statement, "credentials": credentials }).to_string();
    let Ok(mut stream) = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(2)) else {
        return Outcome::Unreachable;
    };
    let _ = stream.set_read_timeout(Some(PATIENCE));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let request = format!(
        "POST /v1/sudo HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    if stream.write_all(request.as_bytes()).is_err() {
        return Outcome::Unreachable;
    }
    let mut reply = Vec::new();
    match stream.take(LONGEST_REPLY).read_to_end(&mut reply) {
        Ok(_) => read_reply(&reply),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => Outcome::Unanswered,
        Err(_) => Outcome::Unreachable,
    }
}

fn read_reply(reply: &[u8]) -> Outcome {
    let text = String::from_utf8_lossy(reply);
    let Some((head, body)) = text.split_once("\r\n\r\n") else { return Outcome::Unreachable };
    let status = head.split_whitespace().nth(1).and_then(|s| s.parse::<u16>().ok());
    match status {
        Some(200) => serde_json::from_str(body).map_or(Outcome::Unreachable, Outcome::Signed),
        Some(403) => Outcome::Declined,
        Some(408) => Outcome::Unanswered,
        _ => Outcome::Unreachable,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_mean_what_the_daemon_says() {
        let signed = b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 52\r\n\r\n{\"credential\":\"AQ==\",\"authData\":\"Ag==\",\"signature\":\"Aw==\"}";
        let Outcome::Signed(answer) = read_reply(signed) else { panic!() };
        assert_eq!((answer.credential.as_str(), answer.auth_data.as_str(), answer.signature.as_str()), ("AQ==", "Ag==", "Aw=="));
        assert_eq!(read_reply(b"HTTP/1.1 403 Forbidden\r\n\r\n{\"status\":\"declined\"}"), Outcome::Declined);
        assert_eq!(read_reply(b"HTTP/1.1 408 Request Timeout\r\n\r\n"), Outcome::Unanswered);
        assert_eq!(read_reply(b"HTTP/1.1 200 OK\r\n\r\nnot json"), Outcome::Unreachable);
        assert_eq!(read_reply(b"garbage"), Outcome::Unreachable);
    }

    #[test]
    fn no_daemon_is_unreachable() {
        // Port 9 (discard) is closed on any normal machine.
        assert_eq!(ask(9, "{}", &[]), Outcome::Unreachable);
    }
}
