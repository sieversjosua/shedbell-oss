//! Picks how finely each frame is encoded. A change has to be on the phone at once, so its first
//! frame is held to what leaves in one burst; while the picture then stands still, the following
//! frames sharpen it until nothing is left to see.

use std::time::Duration;

/// Finer than this shows no difference on text.
const FINEST: i32 = 16;
const COARSEST: i32 = 44;
/// The first try for a change. Most (typing, a menu, a button) fit the budget like this.
const FIRST: i32 = 22;
/// The first frame of a change may take this long to leave at the estimated bandwidth…
const TRAVEL: Duration = Duration::from_millis(22);
/// …and is at most this big: the pacer sends 63 KB in one go and spreads what is over it.
const BURST: usize = 58_000;
/// Any link carries this much without a noticeable wait; less would leave text unreadable.
const LEAST: usize = 14_000;
/// A keyframe holds the whole picture and may take longer.
const KEYFRAME: usize = 3;
/// Bits halve for every this many steps of the quantizer (six in theory, more like eight on text).
const HALVING: f64 = 8.0;
/// How much finer each frame of a still picture gets.
const SHARPEN: i32 = 5;
/// …and for at most this many frames: a page that never fits finely isn't sent over and over.
const STEPS: u32 = 16;

/// What to do with a frame that was just encoded.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Send,
    /// Far too big: encode it again with this quantizer.
    Again(i32),
}

pub struct Sharpness {
    qp: i32,
    /// Whether the last frame was one of a run of changes (scrolling, video) that didn't fit finely.
    moving: bool,
    /// Sharpening frames since the last change.
    steps: u32,
}

impl Default for Sharpness {
    fn default() -> Self {
        Self { qp: FIRST, moving: false, steps: 0 }
    }
}

fn budget(bitrate: u64, keyframe: bool) -> usize {
    let bytes = (bitrate as f64 / 8.0 * TRAVEL.as_secs_f64()) as usize;
    bytes.clamp(LEAST, BURST) * if keyframe { KEYFRAME } else { 1 }
}

impl Sharpness {
    /// The quantizer for a picture that changed.
    pub fn changed(&mut self) -> i32 {
        self.steps = 0;
        // While everything moves the last quantizer that fit is the best guess: no second try.
        self.qp = if self.moving { (self.qp - 1).max(FIRST) } else { FIRST };
        self.qp
    }

    /// The quantizer that sharpens a picture standing still, if it can still get finer.
    pub fn still(&mut self) -> Option<i32> {
        self.moving = false;
        if self.qp <= FINEST || self.steps == STEPS {
            return None;
        }
        self.steps += 1;
        self.qp = (self.qp - SHARPEN).max(FINEST);
        Some(self.qp)
    }

    /// The quantizer that repeats a picture without changing it.
    pub fn finest(&self) -> i32 {
        FINEST
    }

    /// Judges a frame of `bytes` made with the last quantizer.
    pub fn judge(&mut self, bytes: usize, bitrate: u64, keyframe: bool, retried: bool) -> Verdict {
        let budget = budget(bitrate, keyframe);
        if bytes <= budget {
            self.moving = self.qp > FIRST;
            return Verdict::Send;
        }
        self.moving = true;
        let over = (bytes as f64 / budget as f64).log2();
        let qp = (self.qp + (over * HALVING).ceil() as i32).min(COARSEST);
        // A second try costs the encoder's few ms: only worth it when it saves more on the way.
        let worth = bytes * 4 > budget * 5 && qp > self.qp;
        if worth {
            self.qp = qp;
        }
        if worth && !retried { Verdict::Again(qp) } else { Verdict::Send }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAST: u64 = 40_000_000;

    #[test]
    fn a_small_change_goes_out_sharp_and_ends_finest() {
        let mut s = Sharpness::default();
        assert_eq!(s.changed(), FIRST);
        assert_eq!(s.judge(3_000, FAST, false, false), Verdict::Send);
        let mut last = FIRST;
        while let Some(qp) = s.still() {
            assert!(qp < last);
            last = qp;
        }
        assert_eq!(last, FINEST);
    }

    #[test]
    fn a_big_change_is_made_to_fit_once() {
        let mut s = Sharpness::default();
        s.changed();
        let Verdict::Again(qp) = s.judge(400_000, FAST, false, false) else { panic!("400 KB sent") };
        assert!(qp > FIRST + 10 && qp <= COARSEST);
        assert_eq!(s.judge(80_000, FAST, false, true), Verdict::Send, "never a third try");
    }

    #[test]
    fn scrolling_keeps_the_quantizer_that_fits() {
        let mut s = Sharpness::default();
        s.changed();
        s.judge(400_000, FAST, false, false);
        s.judge(50_000, FAST, false, true);
        let next = s.changed();
        assert!(next > FIRST + 10, "{next}");
        s.still();
        assert_eq!(s.changed(), FIRST, "a pause starts over");
    }

    #[test]
    fn a_slow_link_gets_smaller_frames() {
        assert_eq!(budget(1_000_000, false), LEAST);
        assert_eq!(budget(FAST, false), BURST);
        assert_eq!(budget(FAST, true), BURST * KEYFRAME);
    }
}
