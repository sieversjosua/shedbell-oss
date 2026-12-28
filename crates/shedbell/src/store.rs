//! Help requests, in memory (waiters subscribe to a watch channel per request) and journaled to a
//! JSON-lines file on every change, so pending requests and the phone's Recent list survive restarts.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::watch;

use crate::protocol::{CreateRequest, Kind, LIFETIME_S, Request, Status, now_ms};

/// Closed requests reloaded at startup.
const HISTORY_LOAD: usize = 50;
/// A request doesn't run out this soon after a phone opened it: the human may be fetching a code
/// from another app.
const OPENED_GRACE_MS: u64 = 10 * 60 * 1000;

/// Opening a request, or waiting for it, is journaled the first time, then at most this often: apps
/// and agents repeat both, and every journal line stays on disk.
const SEEN_JOURNAL_MS: u64 = 60_000;

/// How far back, and how many, closed requests a take-back names. iOS drops some of these pushes, so
/// each one repeats the latest: the next one makes up for a lost one.
const TAKE_BACK_WITHIN_MS: u64 = 24 * 60 * 60 * 1000;
const TAKE_BACK_AT_ONCE: usize = 20;

/// How many open requests may ring late, after a push that was not sent. The relay takes 20 pushes per
/// phone in 10 minutes, and those are for new requests: one ring already brings the human to the inbox
/// with all of them.
const RING_LATE: usize = 3;

/// What `Store::update` changed: nothing, something minor (memory only), or something to journal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    None,
    Quiet,
    Journal,
}

/// A push attempt's result went out (`Ok`) or failed with this reason.
pub fn mark_pushed(request: &mut Request, outcome: &Result<(), String>, now: u64) -> Change {
    match outcome {
        Ok(()) => {
            request.pushed_at = Some(now);
            request.push_error = None;
            // A phone that rang after the take-back needs one of its own.
            request.taken_back = false;
        }
        Err(e) => request.push_error = Some(e.clone()),
    }
    Change::Journal
}

/// The human opened the request in an app, which then fetched it by id. Only pending requests count.
pub fn mark_seen(request: &mut Request, now: u64) -> Change {
    if request.status != Status::Pending {
        return Change::None;
    }
    let journal = request.seen_at.is_none_or(|t| now.saturating_sub(t) >= SEEN_JOURNAL_MS);
    request.seen_at = Some(now);
    if journal { Change::Journal } else { Change::Quiet }
}

/// An app fetched this one request: the human opened it.
pub fn mark_opened(request: &mut Request, now: u64) -> Change {
    request.opened = true;
    mark_seen(request, now)
}

/// Nobody has to be called for it any more: it is closed, or somebody is on it.
pub fn settled(request: &Request) -> bool {
    request.status != Status::Pending || request.opened || request.session_at.is_some()
}

/// A phone started a live session on the request.
pub fn mark_session(request: &mut Request, now: u64) -> Change {
    request.session_at = Some(now);
    request.seen_at = Some(now);
    Change::Journal
}

/// An agent started waiting for the outcome.
pub fn mark_waited(request: &mut Request, now: u64) -> Change {
    if request.status != Status::Pending {
        return Change::None;
    }
    let journal = request.waited_at.is_none_or(|t| now.saturating_sub(t) >= SEEN_JOURNAL_MS);
    request.waited_at = Some(now);
    if journal { Change::Journal } else { Change::Quiet }
}

/// Its time ran out and nobody is on it.
fn overdue(request: &Request, now: u64) -> bool {
    request.status == Status::Pending
        && now >= request.expires_at()
        && request.session_at.is_none_or(|t| now.saturating_sub(t) >= OPENED_GRACE_MS)
}

fn expire(request: &mut Request, at: u64) {
    request.approval = None;
    request.sudo = None;
    request.status = Status::Cancelled;
    request.expired = true;
    // Apps that don't know `expired` show this.
    request.note = Some("Expired: nobody got to it in time".into());
    request.updated_at = at;
}

/// What a request is besides an ordinary one.
enum Dedicated {
    No,
    Approval(std::sync::Arc<crate::approval::Approval>),
    Sudo(std::sync::Arc<crate::sudo::Ask>),
}

/// Who resolves a request.
#[derive(Clone, Copy)]
enum By<'a> {
    Anyone,
    Approval(&'a str),
    Sudo,
}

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
            // In older journals, two entries written at the same moment can share a line.
            for request in serde_json::Deserializer::from_str(line).into_iter::<Request>().map_while(Result::ok) {
                latest.insert(request.id.clone(), request);
            }
        }
        let now = now_ms();
        // What ran out while the daemon was down closes as of then, so Recent keeps its order.
        for request in latest.values_mut().filter(|r| overdue(r, now)) {
            let at = request.expires_at();
            expire(request, at);
            store.record(request);
        }
        let (pending, mut closed): (Vec<Request>, Vec<Request>) =
            latest.into_values().partition(|r| r.status == Status::Pending);
        closed.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        let mut requests = store.lock();
        for request in pending.into_iter().chain(closed.into_iter().take(HISTORY_LOAD)) {
            requests.insert(request.id.clone(), watch::channel(request).0);
        }
        drop(requests);
        store.revision.send_replace(now);
        store
    }

    pub fn create(&self, input: CreateRequest, kind: Kind) -> Request {
        self.insert(input, kind, Dedicated::No)
    }

    /// An `r_su` request: a sudo command, or setup, for the phone's sudo screen.
    pub fn create_sudo(&self, ask: crate::sudo::Ask) -> Request {
        let input = CreateRequest {
            reason: ask.reason().into(),
            login: false,
            app: Some("sudo".into()),
            agent: None,
            title: None,
            ask: None,
            expires_in_s: None,
            silent: false,
        };
        self.insert(input, Kind::Agent, Dedicated::Sudo(std::sync::Arc::new(ask)))
    }

    /// The iPhone answered a sudo request; `answer` is setup's key line.
    pub fn answer_sudo(&self, id: &str, answer: Option<String>) -> Option<Request> {
        self.finish(id, Status::Resolved, None, answer, By::Sudo)
    }

    pub fn create_approval(&self, approval: crate::approval::Approval) -> Request {
        let input = CreateRequest {
            reason: format!("Sign in to {}", approval.site),
            login: false,
            app: Some("1Password".into()),
            agent: None,
            title: None,
            ask: None,
            expires_in_s: None,
            silent: false,
        };
        self.insert(input, Kind::Agent, Dedicated::Approval(std::sync::Arc::new(approval)))
    }

    fn insert(&self, input: CreateRequest, kind: Kind, dedicated: Dedicated) -> Request {
        let now = now_ms();
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        // Pushes contain only this ID. The reserved non-hex prefixes let iOS skip WebRTC.
        let prefix = match dedicated {
            Dedicated::No => "r_",
            Dedicated::Approval(_) => "r_op",
            Dedicated::Sudo(_) => "r_su",
        };
        let (approval, sudo) = match dedicated {
            Dedicated::No => (None, None),
            Dedicated::Approval(a) => (Some(a), None),
            Dedicated::Sudo(s) => (None, Some(s)),
        };
        let request = Request {
            id: format!("{prefix}{now:x}{n:02x}"),
            approval,
            sudo,
            kind,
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
            pushed_at: None,
            push_error: None,
            seen_at: None,
            session_at: None,
            expires_in_s: input.expires_in_s.map(|s| s.clamp(*LIFETIME_S.start(), *LIFETIME_S.end())),
            waited_at: None,
            expired: false,
            opened: false,
            taken_back: false,
            screen_locked: false,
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
        let mut rx = self.watch_changes();
        if let Some(since) = since {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(15),
                rx.wait_for(|&revision| revision != since),
            ).await;
        }
        *rx.borrow()
    }

    /// Whether a push that was not sent may still ring for this request.
    pub fn may_ring_late(&self, id: &str, now: u64) -> bool {
        let Some(request) = self.get(id) else { return false };
        let newer = |r: &Request| r.status == Status::Pending && (r.created_at, &r.id) > (request.created_at, &request.id);
        // Its time may have run out while the machine slept, before `expire_overdue` got to it.
        !settled(&request)
            && now < request.expires_at()
            && self.lock().values().filter(|tx| newer(&tx.borrow())).count() < RING_LATE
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
        self.finish(id, status, note, answer, By::Anyone)
    }

    pub fn approve(&self, id: &str, access_request_id: &str) -> Option<Request> {
        self.finish(id, Status::Resolved, None, None, By::Approval(access_request_id))
    }

    fn finish(&self, id: &str, status: Status, note: Option<String>, answer: Option<String>, by: By) -> Option<Request> {
        let requests = self.lock();
        let tx = requests.get(id)?;
        // Dedicated requests are resolved only through their own routes.
        if status == Status::Resolved {
            let current = tx.borrow();
            let allowed = match (&current.approval, &current.sudo, by) {
                (Some(approval), None, By::Approval(id)) => approval.access_request_id == id,
                (None, Some(_), By::Sudo) => true,
                (None, None, By::Anyone) => true,
                _ => false,
            };
            if !allowed {
                return None;
            }
        }
        let changed = tx.send_if_modified(|r| {
            if r.status != Status::Pending {
                return false;
            }
            r.approval = None;
            r.sudo = None;
            r.status = status;
            r.note = note;
            r.answer = answer;
            r.updated_at = now_ms();
            true
        });
        let current = tx.borrow().clone();
        drop(requests);
        if changed {
            self.revision.send_modify(|n| *n += 1);
            self.record(&current);
        }
        Some(current)
    }

    /// Closes every agent request whose time ran out, except those `live` says a phone is on.
    pub fn expire_overdue(&self, now: u64, live: impl Fn(&str) -> bool) -> Vec<Request> {
        let mut expired = Vec::new();
        for tx in self.lock().values() {
            let due = |r: &Request| r.kind == Kind::Agent && overdue(r, now) && !live(&r.id);
            if tx.send_if_modified(|r| due(r).then(|| expire(r, now)).is_some()) {
                expired.push(tx.borrow().clone());
            }
        }
        for request in &expired {
            self.record(request);
        }
        if !expired.is_empty() {
            self.revision.send_modify(|n| *n += 1);
        }
        expired
    }

    /// Changes a request in place (delivery fields); `f` says whether that's worth a journal line.
    pub fn update(&self, id: &str, f: impl FnOnce(&mut Request) -> Change) -> Option<Request> {
        let requests = self.lock();
        let tx = requests.get(id)?;
        let mut change = Change::None;
        tx.send_if_modified(|r| {
            change = f(r);
            !matches!(change, Change::None)
        });
        let current = tx.borrow().clone();
        if matches!(change, Change::Journal) {
            self.record(&current);
            // Closed while its push was still on the way: that notification has to go as well.
            if current.status != Status::Pending {
                drop(requests);
                self.revision.send_modify(|n| *n += 1);
            }
        }
        Some(current)
    }

    /// The requests whose notifications the phones should remove, latest first: nothing unless one
    /// closed since the last call.
    pub fn take_back(&self, now: u64) -> Vec<String> {
        let requests = self.lock();
        let mut closed: Vec<_> = requests
            .values()
            .filter(|tx| {
                let r = tx.borrow();
                r.status != Status::Pending && r.pushed_at.is_some() && now.saturating_sub(r.updated_at) < TAKE_BACK_WITHIN_MS
            })
            .collect();
        let mut news = false;
        for tx in &closed {
            if tx.send_if_modified(|r| !std::mem::replace(&mut r.taken_back, true)) {
                news = true;
                self.record(&tx.borrow());
            }
        }
        if !news {
            return Vec::new();
        }
        closed.sort_by_key(|tx| std::cmp::Reverse(tx.borrow().updated_at));
        closed.into_iter().take(TAKE_BACK_AT_ONCE).map(|tx| tx.borrow().id.clone()).collect()
    }

    fn record(&self, request: &Request) {
        // The outstanding broker call and its approval must never survive a restart.
        if request.id.starts_with("r_op") || request.id.starts_with("r_su") {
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
            // Entry and line break in one write, so another thread's entry can't come between them.
            .and_then(|mut f| f.write_all(format!("{line}\n").as_bytes()));
        if let Err(e) = appended {
            println!("[store] could not write history: {e}");
        }
    }

    pub fn watch_changes(&self) -> watch::Receiver<u64> {
        self.revision.subscribe()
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

        let request = store.create(serde_json::from_str(r#"{"reason":"test"}"#).unwrap(), Kind::Agent);
        let created = timeout(Duration::from_secs(1), wait).await.unwrap();
        assert_ne!(created, initial);

        store.close(&request.id, Status::Cancelled, None, None);
        let closed = timeout(Duration::from_secs(1), store.revision_after(Some(created))).await.unwrap();
        assert_ne!(closed, created);
        store.close(&request.id, Status::Resolved, None, None);
        assert_eq!(store.revision_after(None).await, closed);
    }


    /// The iPhone app sends Done again when it didn't hear back.
    #[test]
    fn closing_again_changes_nothing() {
        let store = Store::default();
        let id = store.create(input(), Kind::Agent).id;
        let closed = store.close(&id, Status::Resolved, None, Some("123456".into())).unwrap();
        let revision = *store.watch_changes().borrow();

        for (status, answer) in [(Status::Resolved, Some("123456".into())), (Status::Resolved, None), (Status::Declined, None)] {
            let again = store.close(&id, status, None, answer).expect("still an answer, not a 404");
            assert_eq!(again.status, Status::Resolved);
            assert_eq!(again.answer.as_deref(), Some("123456"));
            assert_eq!(again.updated_at, closed.updated_at);
        }
        assert_eq!(*store.watch_changes().borrow(), revision, "no inbox wakes up for it");
    }

    #[test]
    fn seeing_a_request_is_not_an_inbox_change() {
        let store = Store::default();
        let request = store.create(input(), Kind::Agent);
        let changes = store.watch_changes();
        let created = *changes.borrow();
        store.update(&request.id, |r| mark_seen(r, now_ms()));
        assert_eq!(*changes.borrow(), created);
    }

    #[tokio::test]
    async fn closed_requests_take_their_notifications_back_once() {
        let store = Store::default();
        let pushed = |id: &str| store.update(id, |r| mark_pushed(r, &Ok(()), now_ms()));
        let (first, second) = (store.create(input(), Kind::Agent).id, store.create(input(), Kind::Agent).id);
        let silent = store.create(input(), Kind::Agent).id;
        pushed(&first);
        assert!(store.take_back(now_ms()).is_empty(), "still waiting");
        store.close(&silent, Status::Resolved, None, None);
        assert!(store.take_back(now_ms()).is_empty(), "never rang");
        store.close(&first, Status::Resolved, None, None);
        assert_eq!(store.take_back(now_ms()), [first.clone()]);
        assert!(store.take_back(now_ms()).is_empty(), "nothing new");

        // Closed before its push went out: the push wakes the watcher, and names the earlier one again.
        store.close(&second, Status::Cancelled, None, None);
        assert!(store.take_back(now_ms()).is_empty());
        let mut changes = store.watch_changes();
        pushed(&second);
        assert!(timeout(Duration::from_secs(1), changes.changed()).await.is_ok());
        let named = store.take_back(now_ms());
        assert_eq!(named.len(), 2);
        assert!(named.contains(&first) && named.contains(&second));
        assert!(store.take_back(now_ms() + TAKE_BACK_WITHIN_MS).is_empty());

        // Another phone's retry was under way when the first take-back went out.
        pushed(&second);
        assert_eq!(store.take_back(now_ms()).len(), 2);
    }

    #[test]
    fn only_the_newest_open_requests_ring_late() {
        let store = Store::default();
        let ids: Vec<String> = (0..25).map(|_| store.create(input(), Kind::Agent).id).collect();
        let late = || ids.iter().filter(|id| store.may_ring_late(id, now_ms())).cloned().collect::<Vec<_>>();
        assert_eq!(late(), ids[22..]);
        store.close(&ids[23], Status::Resolved, None, None);
        assert_eq!(late(), [ids[21].clone(), ids[22].clone(), ids[24].clone()], "closed ones make room");
    }

    fn input() -> CreateRequest {
        CreateRequest { login: false, reason: "GitHub sign-in".into(), app: None, title: None, agent: None, ask: None, expires_in_s: None, silent: false }
    }

    #[test]
    fn delivery_fields_update_and_persist() {
        let path = std::env::temp_dir().join(format!("shedbell-store-{}-{}.jsonl", std::process::id(), now_ms()));
        let store = Store::with_history(path.clone());
        let created = store.create(input(), Kind::Agent);
        assert_eq!((created.pushed_at, created.seen_at, created.session_at), (None, None, None));

        let failed = store.update(&created.id, |r| mark_pushed(r, &Err("relay unreachable".into()), 1_000)).unwrap();
        assert_eq!(failed.push_error.as_deref(), Some("relay unreachable"));
        assert_eq!(failed.pushed_at, None);
        let pushed = store.update(&created.id, |r| mark_pushed(r, &Ok(()), 2_000)).unwrap();
        assert_eq!((pushed.pushed_at, pushed.push_error.as_deref()), (Some(2_000), None), "success clears the error");

        // Seen: journaled the first time, then only memory until a minute passed.
        let mut r = pushed.clone();
        assert_eq!(mark_seen(&mut r, 10_000), Change::Journal);
        assert_eq!(mark_seen(&mut r, 20_000), Change::Quiet);
        assert_eq!(r.seen_at, Some(20_000));
        assert_eq!(mark_seen(&mut r, 80_000), Change::Journal);
        store.update(&created.id, |r| mark_seen(r, 10_000));
        store.update(&created.id, |r| mark_session(r, 30_000));

        // Closed requests are not "seen" any more.
        let closed = store.close(&created.id, Status::Resolved, None, None).unwrap();
        let mut c = closed.clone();
        assert_eq!(mark_seen(&mut c, 90_000), Change::None);

        // The journal keeps the fields across a restart.
        let reloaded = Store::with_history(path.clone()).get(&created.id).unwrap();
        assert_eq!(reloaded.pushed_at, Some(2_000));
        assert_eq!(reloaded.session_at, Some(30_000));
        assert_eq!(reloaded.seen_at, Some(30_000));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn journal_lines_without_kind_are_agent_requests() {
        let path = std::env::temp_dir().join(format!("shedbell-store-{}.jsonl", now_ms()));
        let line = format!(
            r#"{{"id":"r_old","status":"pending","reason":"Sign in","app":null,"title":null,"agent":null,"created_at":{0},"updated_at":{0},"note":null}}"#,
            now_ms()
        );
        std::fs::write(&path, format!("{line}\n")).unwrap();
        let store = Store::with_history(path.clone());
        assert_eq!(store.get("r_old").map(|r| r.kind), Some(Kind::Agent));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn entries_written_at_the_same_moment_get_their_own_lines() {
        let path = std::env::temp_dir().join(format!("shedbell-store-lines-{}-{}.jsonl", std::process::id(), now_ms()));
        let store = Store::with_history(path.clone());
        std::thread::scope(|threads| {
            for _ in 0..8 {
                threads.spawn(|| (0..100).for_each(|_| drop(store.create(input(), Kind::Agent))));
            }
        });
        let journal = std::fs::read_to_string(&path).unwrap();
        assert_eq!(journal.lines().filter(|l| serde_json::from_str::<Request>(l).is_ok()).count(), 800);
        assert_eq!(journal.lines().count(), 800);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn two_entries_on_one_line_both_count() {
        let path = std::env::temp_dir().join(format!("shedbell-store-shared-{}-{}.jsonl", std::process::id(), now_ms()));
        let line = |id: &str, status: &str| {
            format!(r#"{{"id":"{id}","status":"{status}","reason":"Sign in","app":null,"title":null,"agent":null,"created_at":{0},"updated_at":{0},"note":null}}"#, now_ms())
        };
        let journal = [line("r_a", "pending"), "\n".into(), line("r_b", "pending"), line("r_a", "resolved"), "\n\n".into(), line("r_c", "pending"), r#"{"id":"r_cut"#.into()];
        std::fs::write(&path, journal.concat()).unwrap();
        let store = Store::with_history(path.clone());
        assert_eq!(store.get("r_a").map(|r| r.status), Some(Status::Resolved), "not open again");
        assert_eq!(store.get("r_b").map(|r| r.status), Some(Status::Pending));
        assert_eq!(store.get("r_c").map(|r| r.status), Some(Status::Pending), "whatever is cut off behind it");
        let _ = std::fs::remove_file(path);
    }

    const HOUR: u64 = 60 * 60 * 1000;

    #[test]
    fn a_request_runs_out_half_a_day_after_the_agent_last_waited() {
        let store = Store::default();
        let request = store.create(input(), Kind::Agent);
        let asked = request.created_at;
        assert!(store.expire_overdue(asked + 12 * HOUR - 1, |_| false).is_empty());
        store.update(&request.id, |r| mark_waited(r, asked + 5 * HOUR));
        assert!(store.expire_overdue(asked + 16 * HOUR, |_| false).is_empty(), "the wait renewed it");

        let changes = *store.watch_changes().borrow();
        let expired = store.expire_overdue(asked + 17 * HOUR, |_| false);
        assert_eq!(expired.len(), 1);
        assert_eq!((expired[0].status, expired[0].expired), (Status::Cancelled, true));
        assert_eq!(*store.watch_changes().borrow(), changes + 1, "phones hear about it");
        assert!(store.list(false).is_empty());
        assert!(store.expire_overdue(asked + 18 * HOUR, |_| false).is_empty(), "only once");
    }

    #[test]
    fn a_time_the_agent_chose_is_not_renewed_by_waiting() {
        let store = Store::default();
        let request = store.create(CreateRequest { expires_in_s: Some(900), ..input() }, Kind::Agent);
        let asked = request.created_at;
        store.update(&request.id, |r| mark_waited(r, asked + 800_000));
        assert!(store.expire_overdue(asked + 899_999, |_| false).is_empty());
        assert_eq!(store.expire_overdue(asked + 900_000, |_| false).len(), 1);
        let long = store.create(CreateRequest { expires_in_s: Some(u64::MAX), ..input() }, Kind::Agent);
        assert_eq!(long.expires_at(), long.created_at + 72 * HOUR, "at most three days");
    }

    #[test]
    fn a_request_the_human_is_on_does_not_run_out() {
        let store = Store::default();
        let request = store.create(input(), Kind::Agent);
        let due = request.expires_at();
        assert!(store.expire_overdue(due, |id| id == request.id).is_empty(), "live on a phone");
        store.update(&request.id, |r| mark_session(r, due - 60_000));
        assert!(store.expire_overdue(due, |_| false).is_empty(), "opened a minute ago, maybe fetching a code");
        assert_eq!(store.expire_overdue(due + 10 * 60_000, |_| false).len(), 1);
        store.create(input(), Kind::Remote);
        assert!(store.expire_overdue(due + 100 * HOUR, |_| false).is_empty(), "remote sessions have their own end");
    }

    #[test]
    fn a_restart_keeps_open_requests_and_closes_the_ones_that_ran_out() {
        let path = std::env::temp_dir().join(format!("shedbell-store-age-{}.jsonl", now_ms()));
        let line = |id: &str, hours: u64| {
            let created = now_ms() - hours * HOUR;
            format!(r#"{{"id":"{id}","status":"pending","reason":"Sign in","app":null,"title":null,"agent":null,"created_at":{created},"updated_at":{created},"note":null}}"#)
        };
        std::fs::write(&path, format!("{}\n{}\n", line("r_evening", 11), line("r_stale", 73))).unwrap();
        let store = Store::with_history(path.clone());
        assert_eq!(store.get("r_evening").map(|r| r.status), Some(Status::Pending));
        let stale = store.get("r_stale").unwrap();
        assert_eq!((stale.status, stale.expired), (Status::Cancelled, true));
        assert_eq!(stale.updated_at, stale.created_at + 12 * HOUR, "closed when it ran out, not now");
        assert!(Store::with_history(path.clone()).get("r_stale").unwrap().expired, "and journaled as closed");
        let _ = std::fs::remove_file(path);
    }
}
