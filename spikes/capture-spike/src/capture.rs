use std::error::Error;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use screencapturekit::cm::SCFrameStatus;
use screencapturekit::prelude::*;
use screencapturekit::stream::configuration::pixel_format::PixelFormat;
use tokio::sync::mpsc::UnboundedSender;
use videotoolbox::compression::{
    CompressionSession, FrameProperties, HardwareAcceleration, ProfileLevel,
};
use videotoolbox::session::Codec;

use crate::stats::Stats;
use crate::{Frame, Settings};

const START_CODE: [u8; 4] = [0, 0, 0, 1];
const KEYFRAME_MIN_GAP: Duration = Duration::from_millis(300);
const LOW_BITRATE: i32 = 1_200_000;
const HALF_RATE_INTERVAL: Duration = Duration::from_millis(30);

struct EncoderState {
    session: CompressionSession,
    /// Bitrate currently configured on the encoder (bps).
    bitrate: i32,
    last_keyframe: Option<Instant>,
    last_encoded: Option<Instant>,
}

impl EncoderState {
    /// Applies the congestion controller's target when it moved by more than 10%.
    fn follow_target(&mut self, target: u64) {
        let Ok(target) = i32::try_from(target) else { return };
        if target == 0 || (f64::from(target) / f64::from(self.bitrate) - 1.0).abs() < 0.1 {
            return;
        }
        // SAFETY: reading an immutable framework-provided CFString constant.
        let key = unsafe { videotoolbox::ffi::kVTCompressionPropertyKey_AverageBitRate };
        let value = apple_cf::cf::CFNumber::from_i64(i64::from(target));
        match single_property(key, value.as_ptr()).map(|dict| self.session.set_properties(&dict)) {
            Some(Ok(())) => self.bitrate = target,
            _ => eprintln!("encoder rejected bitrate {target}"),
        }
    }
}
const NAL_IDR: u8 = 5;

pub fn start(
    settings: &Settings,
    stats: Arc<Stats>,
    frames: UnboundedSender<Frame>,
) -> Result<SCStream, Box<dyn Error + Send + Sync>> {
    // Without this, CoreGraphics asserts (CGS_REQUIRE_INIT) in a process that has no NSApplication.
    unsafe extern "C" {
        fn sc_initialize_core_graphics();
    }
    // SAFETY: provided by screencapturekit's bridge; idempotent, no arguments.
    unsafe { sc_initialize_core_graphics() };

    let window = wait_for_window(&settings.window_title)?;
    let frame = window.frame();
    // Encoders want even dimensions.
    let width = ((frame.size.width * settings.scale) as u32) & !1;
    let height = ((frame.size.height * settings.scale) as u32) & !1;
    println!(
        "capturing window {} \"{}\" at {width}x{height} @ {} fps, start {} kbps, max {} kbps",
        window.window_id(),
        window.title().unwrap_or_default(),
        settings.fps,
        settings.initial_bitrate / 1000,
        settings.bitrate / 1000
    );

    let filter = SCContentFilter::create().with_window(&window).build()?;
    let config = SCStreamConfiguration::new()
        .with_width(width)
        .with_height(height)
        .with_pixel_format(PixelFormat::YCbCr_420v)
        .with_fps(settings.fps)
        .with_queue_depth(5)
        .with_shows_cursor(false);

    let profile = ProfileLevel::from_name("H264HighAutoLevel").ok_or("missing H.264 High profile")?;
    let encoder = CompressionSession::builder(width as i32, height as i32, Codec::H264)
        .with_hardware_acceleration(HardwareAcceleration::Required)
        .with_low_latency_rate_control(true)
        .with_real_time(true)
        .with_allow_frame_reordering(false)
        .with_average_bit_rate(settings.initial_bitrate)
        .with_expected_frame_rate(f64::from(settings.fps))
        // Keyframes on demand (new viewer / PLI); a long interval keeps bitrate smooth.
        .with_max_keyframe_interval(settings.fps as i32 * 60)
        .with_profile_level(profile)
        .build()?;
    if settings.speed {
        for (name, key, value) in speed_properties() {
            // SAFETY: CoreFoundation boolean singletons are immortal.
            let value = unsafe {
                if value { videotoolbox::ffi::kCFBooleanTrue } else { videotoolbox::ffi::kCFBooleanFalse }
            };
            let applied = single_property(key, value.cast_mut().cast()).map(|dict| encoder.set_properties(&dict));
            if !matches!(applied, Some(Ok(()))) {
                eprintln!("encoder rejected {name}");
            }
        }
    }
    let encoder = Mutex::new(EncoderState {
        session: encoder,
        bitrate: settings.initial_bitrate,
        last_keyframe: None,
        last_encoded: None,
    });
    let timebase = mach_timebase();

    let mut stream = SCStream::new(&filter, &config)?;
    stream.add_output_handler(
        move |sample: CMSampleBuffer, kind: SCStreamOutputType| {
            if !matches!(kind, SCStreamOutputType::Screen)
                || sample.frame_status() != Some(SCFrameStatus::Complete)
            {
                return;
            }
            let captured = Instant::now();
            let capture_us = sample
                .display_time()
                .map_or(0, |displayed| timebase.elapsed_us(displayed));
            let Some(surface) = sample.pixel_buffer().and_then(|pb| pb.io_surface()) else {
                return;
            };
            let mut state = encoder.lock().expect("encoder lock");
            state.follow_target(stats.target_bitrate.load(Ordering::Relaxed));
            // Below ~1.2 Mbps, halve the frame rate so each frame keeps enough bits to stay legible.
            if state.bitrate < LOW_BITRATE
                && state.last_encoded.is_some_and(|t| captured.duration_since(t) < HALF_RATE_INTERVAL)
            {
                return;
            }
            // Honour keyframe requests (new viewer, PLI), but never more often than KEYFRAME_MIN_GAP:
            // on a lossy link, back-to-back keyframes are the fastest way to make things worse.
            let keyframe_allowed = state
                .last_keyframe
                .is_none_or(|t| captured.duration_since(t) >= KEYFRAME_MIN_GAP);
            let force = keyframe_allowed && stats.force_keyframe.swap(false, Ordering::Relaxed);
            let props = FrameProperties::new().with_force_key_frame(force);
            let encoded =
                state.session.encode_with_properties(&surface, sample.presentation_timestamp(), props);
            state.last_encoded = Some(captured);
            let encode_us = captured.elapsed().as_micros() as u64;
            let encoded = match encoded {
                Ok(e) if !e.data.is_empty() => e,
                Ok(_) => return, // encoder dropped the frame
                Err(e) => {
                    eprintln!("encode error: {e:?}");
                    return;
                }
            };
            let params = encoded
                .cm_sample_buffer()
                .and_then(|sb| sb.format_description())
                .and_then(|fd| fd.video_parameter_sets().ok());
            let Some(params) = params else {
                eprintln!("encoded frame without parameter sets");
                return;
            };
            let (data, keyframe) = avcc_to_annexb(
                &encoded.data,
                params.nal_unit_header_length as usize,
                &params.parameter_sets,
            );
            if keyframe {
                state.last_keyframe = Some(captured);
            }
            drop(state);
            stats.record_frame(data.len(), keyframe, encode_us, capture_us);
            let _ = frames.send(Frame { data: data.into(), keyframe, captured });
        },
        SCStreamOutputType::Screen,
    )?;
    stream.start_capture()?;
    Ok(stream)
}

fn wait_for_window(title: &str) -> Result<SCWindow, Box<dyn Error + Send + Sync>> {
    let mut announced = false;
    loop {
        let content = SCShareableContent::get()?;
        let found = content.windows().into_iter().find(|w| {
            w.is_on_screen() && w.title().is_some_and(|t| t.contains(title))
        });
        if let Some(window) = found {
            return Ok(window);
        }
        if !announced {
            println!("waiting for a window titled \"{title}\"...");
            announced = true;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

type PropertyKey = videotoolbox::ffi::CFStringRef;

/// Encoder properties that trade compression efficiency for lower per-frame encode time.
fn speed_properties() -> [(&'static str, PropertyKey, bool); 2] {
    use videotoolbox::ffi;
    // SAFETY: reading immutable framework-provided CFString constants.
    unsafe {
        [
            ("PrioritizeEncodingSpeedOverQuality", ffi::kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality, true),
            ("MaximizePowerEfficiency", ffi::kVTCompressionPropertyKey_MaximizePowerEfficiency, false),
        ]
    }
}

/// A one-entry property dictionary; the dictionary retains `value`.
fn single_property(
    key: PropertyKey,
    value: *mut std::ffi::c_void,
) -> Option<apple_cf::cf::CFDictionary> {
    use videotoolbox::ffi;
    // SAFETY: standard CoreFoundation calls; the dictionary uses CFType callbacks, so it retains
    // the key and value, and ownership of the new dictionary moves into `CFDictionary`.
    unsafe {
        let dict = ffi::CFDictionaryCreateMutable(
            ffi::kCFAllocatorDefault,
            0,
            (&raw const ffi::kCFTypeDictionaryKeyCallBacks).cast(),
            (&raw const ffi::kCFTypeDictionaryValueCallBacks).cast(),
        );
        if dict.is_null() {
            return None;
        }
        ffi::CFDictionarySetValue(dict, key.cast(), value.cast_const());
        apple_cf::cf::CFDictionary::from_raw(dict.cast())
    }
}

/// Converts length-prefixed (AVCC) NAL units to Annex B. Keyframes get SPS/PPS prepended so a
/// viewer can start decoding from any keyframe.
fn avcc_to_annexb(avcc: &[u8], len_size: usize, parameter_sets: &[Vec<u8>]) -> (Vec<u8>, bool) {
    let mut nals = Vec::new();
    let mut pos = 0;
    while pos + len_size <= avcc.len() {
        let len = avcc[pos..pos + len_size]
            .iter()
            .fold(0usize, |acc, b| (acc << 8) | usize::from(*b));
        pos += len_size;
        let Some(nal) = avcc.get(pos..pos + len) else { break };
        nals.push(nal);
        pos += len;
    }
    let keyframe = nals.iter().any(|n| n.first().is_some_and(|h| h & 0x1f == NAL_IDR));

    let mut out = Vec::with_capacity(avcc.len() + 64);
    if keyframe {
        for ps in parameter_sets {
            out.extend_from_slice(&START_CODE);
            out.extend_from_slice(ps);
        }
    }
    for nal in nals {
        out.extend_from_slice(&START_CODE);
        out.extend_from_slice(nal);
    }
    (out, keyframe)
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MachTimebase {
    numer: u32,
    denom: u32,
}

impl MachTimebase {
    /// Microseconds from a mach-absolute timestamp until now.
    fn elapsed_us(self, then: u64) -> u64 {
        // SAFETY: mach_absolute_time has no preconditions.
        let now = unsafe { mach_absolute_time() };
        let ticks = now.saturating_sub(then);
        ticks * u64::from(self.numer) / u64::from(self.denom) / 1000
    }
}

unsafe extern "C" {
    fn mach_absolute_time() -> u64;
    fn mach_timebase_info(info: *mut MachTimebase) -> i32;
}

fn mach_timebase() -> MachTimebase {
    let mut info = MachTimebase::default();
    // SAFETY: `info` is a valid, writable mach_timebase_info_data_t.
    unsafe { mach_timebase_info(&raw mut info) };
    info
}
