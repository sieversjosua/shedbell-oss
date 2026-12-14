//! Clipboard export is intentionally disabled in the initial Linux host: Wayland selections need
//! their own handling of password-manager secrecy hints before offering clipboard text remotely.

pub const MAX_BYTES: usize = 4096;

pub enum Copied {
    Text(String),
    Nothing,
    TooLong,
}

pub fn read() -> Copied {
    Copied::Nothing
}

pub fn watch(
    _alive: impl Fn() -> bool + Send + 'static,
    _changed: impl Fn(usize) + Send + 'static,
) {
}
