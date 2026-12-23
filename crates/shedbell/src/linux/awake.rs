//! Keeps AMD's graphics chips from slowing down in the pauses of a session. They lower their clocks
//! when there is little to do, so the one frame that answers a click took 5 to 7 ms to encode
//! instead of 2.5, and the browser drew it more slowly too.

use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use crate::screencopy::Shared;
use crate::stats::Stats;
use crate::vaapi::{Crop, Encoder};

/// Tiny frames this often keep an encoder at full speed, for 5% of one core. A third fewer don't.
const EVERY: Duration = Duration::from_micros(500);
/// The bigger chips have two encoders, and either may get the next frame.
const ENCODERS: usize = 2;
const SIZE: u16 = 256;
const QP: i32 = 30;
/// The encoders may rest when nothing changed and nobody did anything for this long.
const ENCODE_FOR: Duration = Duration::from_secs(60);
/// The part that draws takes tens of watts awake, so only from one input to the next. The phone
/// announces a tap when the finger lands, which is early enough.
const DRAW_FOR: Duration = Duration::from_secs(2);
const LOOK: Duration = Duration::from_millis(4);

/// Until the capture stops.
pub fn keep(node: &str, stats: &Arc<Stats>, shared: &Arc<Shared>) {
    for _ in 0..ENCODERS {
        let (node, stats, shared) = (node.to_owned(), stats.clone(), shared.clone());
        std::thread::spawn(move || {
            if let Err(e) = tick_over(&node, &stats, &shared) {
                eprintln!("[capture] the GPU may slow down in pauses: {e}");
            }
        });
    }
}

fn tick_over(node: &str, stats: &Stats, shared: &Shared) -> Result<(), String> {
    let mut encoder = Encoder::open(node)?;
    encoder.configure(SIZE.into(), SIZE.into(), 120)?;
    let surface = encoder.surface(SIZE.into(), SIZE.into(), &[])?;
    let whole = Crop { x: 0, y: 0, width: SIZE as i16, height: SIZE as i16 };
    let mut keyframe = true;
    let (mut inputs, mut changes) = (stats.inputs.load(Relaxed), shared.changes.load(Relaxed));
    let (mut input_at, mut busy_at) = (Instant::now(), Instant::now());
    while !shared.stop.load(Relaxed) {
        let now = Instant::now();
        let (inputs_now, changes_now) = (stats.inputs.load(Relaxed), shared.changes.load(Relaxed));
        if inputs_now != inputs {
            (input_at, busy_at) = (now, now);
        } else if changes_now != changes {
            busy_at = now;
        }
        (inputs, changes) = (inputs_now, changes_now);
        if now - busy_at > ENCODE_FOR {
            std::thread::sleep(LOOK);
            continue;
        }
        // Converting the picture first is what involves the part that draws.
        let picture = (now - input_at < DRAW_FOR).then_some((&surface, whole));
        encoder.encode(picture, QP, keyframe)?;
        keyframe = false;
        std::thread::sleep(EVERY);
    }
    encoder.free(surface);
    Ok(())
}
