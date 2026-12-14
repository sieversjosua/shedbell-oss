//! Help requests, in memory (waiters subscribe to a watch channel per request) and journaled to a
//! JSON-lines file on every change, so pending requests and the phone's Recent list survive restarts.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::watch;

use crate::protocol::{CreateRequest, Request, Status, now_ms};

/// Closed requests reloaded at startup.
const HISTORY_LOAD: usize = 50;
/// Pending requests older than this are not resurrected after a restart.
const PENDING_MAX_AGE_MS: u64 = 24 * 60 * 60 * 1000;

#[derive(Default)]
pub struct Store {
    requests: Mutex<HashMap<String, watch::Sender<Request>>>,
    revision: watch::Sender<u64>,
    counter: AtomicU64,
    history: Option<PathBuf>,
}

impl Store {
    /// A store that records closed requests in `path` (JSON lines) and reloads the latest ones.
    pub fn with_history(path: PathBuf) -> Self {
        let store = Self { history: Some(path.clone()), ..Self::default() };
        // The journal appends every change; the last line per id is the current state.
        let mut latest: HashMap<String, Request> = HashMap::new();
        for line in std::fs::read_to_string(&path).unwrap_or_default().lines() {
            if let Ok(request) = serde_json::from_str::<Request>(line) {
                latest.insert(request.id.clone(), request);
            }
        }
        let now = now_ms();
        let (pending, mut closed): (Vec<Request>, Vec<Request>) =
            latest.into_values().partition(|r| r.status == Status::Pending);
        closed.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        let mut requests = store.lock();
        let keep = pending
            .into_iter()
            .filter(|r| now.saturating_sub(r.created_at) < PENDING_MAX_AGE_MS)
            .chain(closed.into_iter().take(HISTORY_LOAD));
        for request in keep {
            requests.insert(request.id.clone(), watch::channel(request).0);
        }
        drop(requests);
        store.revision.send_replace(now);
        store
    }

    pub fn create(&self, input: CreateRequest) -> Request {
        self.insert(input, None)
    }

    pub fn create_approval(&self, approval: crate::approval::Approval) -> Request {
        let input = CreateRequest {
            reason: format!("Sign in to {}", approval.site),
            login: false,
            app: Some("1Password".into()),
            agent: None,
            title: None,
            ask: None,
            silent: false,
        };
        self.insert(input, Some(std::sync::Arc::new(approval)))
    }

    fn insert(&self, input: CreateRequest, approval: Option<std::sync::Arc<crate::approval::Approval>>) -> Request {
        let now = now_ms();
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        let request = Request {
            // Pushes contain only this ID. The reserved non-hex prefix lets iOS skip WebRTC.
            id: if approval.is_some() { format!("r_op{now:x}{n:02x}") } else { format!("r_{now:x}{n:02x}") },
            approval,
            status: Status::Pending,
            reason: input.reason,
            login: input.login,
            app: input.app.filter(|s| !s.is_empty()),
            title: input.title.filter(|s| !s.is_empty()),
            agent: input.agent.filter(|s| !s.is_empty()),
            created_at: now,
            updated_at: now,
            note: None,
            ask: input.ask.filter(|s| !s.is_empty()),
            answer: None,
        };
        let (tx, _) = watch::channel(request.clone());
        self.lock().insert(request.id.clone(), tx);
        self.revision.send_modify(|n| *n += 1);
        self.record(&request);
        request
    }

    pub fn get(&self, id: &str) -> Option<Request> {
        self.lock().get(id).map(|tx| tx.borrow().clone())
    }

    /// Subscribe before reading the list. A concurrent change can cause an extra refresh,
    /// but can never be missed between the snapshot and the next wait.
    pub async fn revision_after(&self, since: Option<u64>) -> u64 {
        let mut rx = self.revision.subscribe();
        if let Some(since) = since {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(15),
                rx.wait_for(|&revision| revision != since),
            ).await;
        }
        *rx.borrow()
    }

    /// Newest first.
    pub fn list(&self, include_closed: bool) -> Vec<Request> {
        let mut all: Vec<Request> = self
            .lock()
            .values()
            .map(|tx| tx.borrow().clone())
            .filter(|r| include_closed || r.status == Status::Pending)
            .collect();
        all.sort_by(|a, b| b.created_at.cmp(&a.created_at));
        all
    }

    /// Moves a pending request to a final status. Closed requests are left unchanged.
    pub fn close(&self, id: &str, status: Status, note: Option<String>, answer: Option<String>) -> Option<Request> {
        self.finish(id, status, note, answer, None)
    }

    pub fn approve(&self, id: &str, access_request_id: &str) -> Option<Request> {
        self.finish(id, Status::Resolved, None, None, Some(access_request_id))
    }

    fn finish(&self, id: &str, status: Status, note: Option<String>, answer: Option<String>, approval_id: Option<&str>) -> Option<Request> {
        let requests = self.lock();
        let tx = requests.get(id)?;
        if status == Status::Resolved {
            let current = tx.borrow();
            if current.approval.as_ref().map(|a| a.access_request_id.as_str()) != approval_id {
                return None;
            }
        }
        let changed = tx.send_if_modified(|r| {
            if r.status != Status::Pending {
                return false;
            }
            r.approval = None;
            r.status = status;
            r.note = note;
            r.answer = answer;
            r.updated_at = now_ms();
            true
        });
        let current = tx.borrow().clone();
        if changed {
            self.revision.send_modify(|n| *n += 1);
            self.record(&current);
        }
        Some(current)
    }

    fn record(&self, request: &Request) {
        // The outstanding broker call and its approval must never survive a restart.
        if request.id.starts_with("r_op") {
            return;
        }
        let Some(path) = &self.history else { return };
        let line = match serde_json::to_string(request) {
            Ok(l) => l,
            Err(_) => return,
        };
        let appended = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .and_then(|mut f| writeln!(f, "{line}"));
        if let Err(e) = appended {
            println!("[store] could not write history: {e}");
        }
    }

    pub fn subscribe(&self, id: &str) -> Option<watch::Receiver<Request>> {
        self.lock().get(id).map(watch::Sender::subscribe)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, watch::Sender<Request>>> {
        self.requests.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::time::timeout;

    #[tokio::test]
    async fn inbox_wakes_for_new_requests_and_catches_closures_between_polls() {
        let store = Store::default();
        let initial = store.revision_after(None).await;
        let wait = store.revision_after(Some(initial));
        tokio::pin!(wait);
        assert!(timeout(Duration::from_millis(10), &mut wait).await.is_err());

        let request = store.create(serde_json::from_str(r#"{"reason":"test"}"#).unwrap());
        let created = timeout(Duration::from_secs(1), wait).await.unwrap();
        assert_ne!(created, initial);

        store.close(&request.id, Status::Cancelled, None, None);
        let closed = timeout(Duration::from_secs(1), store.revision_after(Some(created))).await.unwrap();
        assert_ne!(closed, created);
        store.close(&request.id, Status::Resolved, None, None);
        assert_eq!(store.revision_after(None).await, closed);
    }
}
