//! A brokered login is a short-lived phone prompt, never a remote desktop session.
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Approval {
    pub site: String,
    pub reason: String,
    pub access_request_id: String,
    pub entry_id: String,
    pub access_request_reference: String,
}

impl std::fmt::Debug for Approval {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Approval([redacted])")
    }
}

impl Approval {
    pub fn valid(&self) -> bool {
        let id = |s: &str| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
        };
        let host = &self.site;
        host.len() <= 253
            && host.contains('.')
            && host.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            })
            && !self.reason.trim().is_empty()
            && self.reason.len() <= 512
            && !self.reason.contains(char::is_control)
            && id(&self.access_request_id)
            && id(&self.entry_id)
            && !self.access_request_reference.is_empty()
            && self.access_request_reference.len() <= 65536
            && self
                .access_request_reference
                .bytes()
                .all(|b| b.is_ascii_graphic())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::Status;
    use crate::store::Store;

    fn sample() -> Approval {
        Approval {
            site: "accounts.example.com".into(),
            reason: "View order history".into(),
            access_request_id: "request-1".into(),
            entry_id: "entry-1".into(),
            access_request_reference: "opaque-example".into(),
        }
    }

    #[test]
    fn only_a_matching_phone_confirmation_can_resolve_a_live_prompt() {
        let path =
            std::env::temp_dir().join(format!("shedbell-prompt-{}.jsonl", std::process::id()));
        let store = Store::with_history(path.clone());
        let request = store.create_approval(sample());
        assert!(request.id.starts_with("r_op"));
        let inbox = serde_json::to_string(&store.list(false)).unwrap();
        for private in [
            "opaque-example",
            "View order history",
            "entry-1",
            "request-1",
        ] {
            assert!(!inbox.contains(private));
            assert!(!format!("{request:?}").contains(private));
        }
        let id = &request.id;
        assert!(store.close(id, Status::Resolved, None, None).is_none());
        assert!(store.approve(id, "other").is_none());
        let rx = store.subscribe(id).unwrap();
        assert_eq!(rx.borrow().status, Status::Pending);
        assert!(store.approve(id, "request-1").is_some());
        assert_eq!(rx.borrow().status, Status::Resolved);
        assert!(rx.borrow().approval.is_none());
        assert!(store.approve(id, "request-1").is_none());
        assert!(!path.exists());
    }

    #[test]
    fn closing_or_cancelling_never_allows_a_late_approval() {
        let store = Store::default();
        for status in [Status::Cancelled, Status::Declined] {
            let id = store.create_approval(sample()).id;
            store.close(&id, status, None, None);
            assert!(store.get(&id).unwrap().approval.is_none());
            assert!(store.approve(&id, "request-1").is_none());
        }
        let ordinary =
            store.create(serde_json::from_str(r#"{"reason":"help","approval":{}}"#).unwrap(), crate::protocol::Kind::Agent);
        assert!(store.approve(&ordinary.id, "request-1").is_none());
        assert!(
            store
                .close(&ordinary.id, Status::Resolved, None, None)
                .is_some()
        );
    }

    #[test]
    fn rejects_spoofed_display_hosts_and_blank_references() {
        let mut approval = sample();
        assert!(approval.valid());
        for site in [
            "localhost",
            "trusted.org@other.org",
            "site.org/path",
            "example..org",
            "a.\u{202e}org",
        ] {
            approval.site = site.into();
            assert!(!approval.valid());
        }
        assert!(
            !Approval {
                access_request_reference: " ".into(),
                ..sample()
            }
            .valid()
        );
    }
}
