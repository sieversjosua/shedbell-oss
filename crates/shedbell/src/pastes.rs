//! Keeps the human's clipboard safe while Shedbell pastes through it. Shared by both platforms.

/// The human's clipboard across a run of pastes. A paste soon after another would otherwise save
/// the first one's text as "the human's" and leave it (often a code or password) on the clipboard.
pub struct Pastes<T> {
    /// Saved by the first paste of a run; put back after the last.
    saved: Option<T>,
    latest: u64,
}

impl<T> Pastes<T> {
    pub const fn new() -> Self {
        Self { saved: None, latest: 0 }
    }

    /// A paste begins: saves with `save` unless an earlier paste's restore is still due. Returns
    /// the paste's ticket.
    pub fn begin(&mut self, save: impl FnOnce() -> T) -> u64 {
        if self.saved.is_none() {
            self.saved = Some(save());
        }
        self.latest += 1;
        self.latest
    }

    /// The human copied something since the last paste: from now on that is theirs.
    #[cfg(target_os = "macos")]
    pub fn human_copied(&mut self) {
        self.saved = None;
    }

    /// What to put back once `ticket`'s delay is over: nothing while a later paste is pending.
    pub fn finish(&mut self, ticket: u64) -> Option<T> {
        if ticket == self.latest { self.saved.take() } else { None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_pastes_put_back_what_was_there_before_the_first() {
        let mut pastes = Pastes::new();
        let a = pastes.begin(|| "human's");
        let b = pastes.begin(|| "paste A");
        assert_eq!(pastes.finish(a), None, "paste B is still pending");
        assert_eq!(pastes.finish(b), Some("human's"));
        let c = pastes.begin(|| "human's again");
        assert_eq!(pastes.finish(c), Some("human's again"));
    }
}
