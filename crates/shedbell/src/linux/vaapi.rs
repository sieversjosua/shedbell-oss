//! Safe wrapper around `vaapi.c`: H.264 from GPU surfaces, one frame at a time.

use std::ffi::{CStr, CString, c_char, c_int};
use std::os::fd::{FromRawFd, OwnedFd};

#[repr(C)]
struct Raw {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Default)]
struct RawBuffer {
    fd: c_int,
    offset: u32,
    pitch: u32,
    modifier: u64,
    planes: u32,
}

unsafe extern "C" {
    fn sb_va_open(node: *const c_char) -> *mut Raw;
    fn sb_va_close(e: *mut Raw);
    fn sb_va_error(e: *mut Raw) -> *const c_char;
    fn sb_va_vendor(e: *mut Raw) -> *const c_char;
    fn sb_va_surface(e: *mut Raw, w: c_int, h: c_int, mods: *const u64, n: u32, id: *mut u32, out: *mut RawBuffer) -> c_int;
    fn sb_va_free_surface(e: *mut Raw, id: u32);
    fn sb_va_configure(e: *mut Raw, w: c_int, h: c_int, fps: c_int) -> c_int;
    fn sb_va_encode(e: *mut Raw, surface: u32, crop: *const i16, qp: c_int, idr: c_int, data: *mut *const u8, len: *mut usize) -> c_int;
    fn sb_va_undo(e: *mut Raw);
}

/// `VA_INVALID_ID`: encode the last picture again.
const SAME_PICTURE: u32 = u32::MAX;

pub struct Encoder(*mut Raw);

// SAFETY: the encoder has no thread affinity; `&mut self` keeps calls from overlapping.
unsafe impl Send for Encoder {}

/// A GPU surface the compositor can draw into.
pub struct Surface {
    id: u32,
    pub fd: OwnedFd,
    pub offset: u32,
    pub pitch: u32,
    pub modifier: u64,
}

/// Part of a surface, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crop {
    pub x: i16,
    pub y: i16,
    pub width: i16,
    pub height: i16,
}

impl Encoder {
    pub fn open(node: &str) -> Result<Self, String> {
        let node = CString::new(node).map_err(|e| e.to_string())?;
        // SAFETY: a valid C string; the result is checked.
        let raw = unsafe { sb_va_open(node.as_ptr()) };
        if raw.is_null() {
            return Err("out of memory".into());
        }
        let encoder = Self(raw);
        match encoder.error() {
            e if e.is_empty() => Ok(encoder),
            e => Err(e),
        }
    }

    fn error(&self) -> String {
        // SAFETY: a NUL-terminated buffer owned by the encoder.
        unsafe { CStr::from_ptr(sb_va_error(self.0)) }.to_string_lossy().into_owned()
    }

    /// Whether the GPU is one of AMD's.
    pub fn is_amd(&self) -> bool {
        // SAFETY: a NUL-terminated string that lives as long as the encoder.
        unsafe { CStr::from_ptr(sb_va_vendor(self.0)) }.to_string_lossy().contains("AMD")
    }

    fn check(&self, result: c_int) -> Result<(), String> {
        if result == 0 { Ok(()) } else { Err(self.error()) }
    }

    pub fn surface(&mut self, width: u32, height: u32, modifiers: &[u64]) -> Result<Surface, String> {
        let (mut id, mut raw) = (0, RawBuffer::default());
        // SAFETY: the pointers are valid for the call.
        let result = unsafe {
            sb_va_surface(self.0, width as c_int, height as c_int, modifiers.as_ptr(), modifiers.len() as u32, &raw mut id, &raw mut raw)
        };
        self.check(result)?;
        // SAFETY: a fresh file descriptor handed over by the export.
        let fd = unsafe { OwnedFd::from_raw_fd(raw.fd) };
        let surface = Surface { id, fd, offset: raw.offset, pitch: raw.pitch, modifier: raw.modifier };
        if raw.planes != 1 {
            self.free(surface);
            return Err(format!("capture buffer has {} planes", raw.planes));
        }
        Ok(surface)
    }

    pub fn free(&mut self, surface: Surface) {
        // SAFETY: made by this encoder and consumed here.
        unsafe { sb_va_free_surface(self.0, surface.id) }
    }

    /// Sets the size of the video. The next frame has to be a keyframe.
    pub fn configure(&mut self, width: u32, height: u32, fps: u32) -> Result<(), String> {
        // SAFETY: plain values.
        let result = unsafe { sb_va_configure(self.0, width as c_int, height as c_int, fps as c_int) };
        self.check(result)
    }

    /// Encodes `crop` of `surface`, scaled to the configured size, or the last picture again (which
    /// sharpens it when `qp` is lower).
    pub fn encode(&mut self, picture: Option<(&Surface, Crop)>, qp: i32, keyframe: bool) -> Result<&[u8], String> {
        let (id, crop) = picture.map_or((SAME_PICTURE, [0; 4]), |(s, c)| (s.id, [c.x, c.y, c.width, c.height]));
        let (mut data, mut len) = (std::ptr::null(), 0);
        // SAFETY: the surface belongs to this encoder; the outputs are valid for the call.
        let result =
            unsafe { sb_va_encode(self.0, id, crop.as_ptr(), qp, c_int::from(keyframe), &raw mut data, &raw mut len) };
        self.check(result)?;
        // SAFETY: valid until the next call, which `&mut self` prevents while the slice lives.
        Ok(unsafe { std::slice::from_raw_parts(data, len) })
    }

    /// Forgets the frame just encoded, so it can be made again with another quantizer.
    pub fn undo(&mut self) {
        // SAFETY: only moves counters back.
        unsafe { sb_va_undo(self.0) }
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        // SAFETY: made by sb_va_open and closed once.
        unsafe { sb_va_close(self.0) }
    }
}
