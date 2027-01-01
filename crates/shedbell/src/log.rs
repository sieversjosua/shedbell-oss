//! Keeps `println!` from waiting for whoever keeps the log. systemd's journal stops reading for seconds
//! while the disk is busy, and every session, with its picture and input, stood still for as long.

use std::fs::File;
use std::io::{self, PipeWriter, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};

/// Some 10,000 lines, as much as Linux allows without asking.
#[cfg(target_os = "linux")]
const ROOM: libc::c_int = 1 << 20;

/// From now on stdout goes through a buffer.
pub fn buffer() -> io::Result<()> {
    let input = buffered(io::stdout().as_fd().try_clone_to_owned()?)?;
    // SAFETY: both are open; the one replaced lives on in the thread of `buffered`.
    if unsafe { libc::dup2(input.as_raw_fd(), libc::STDOUT_FILENO) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// What is written here reaches `log` when that has time for it.
fn buffered(log: OwnedFd) -> io::Result<PipeWriter> {
    let (mut output, input) = io::pipe()?;
    // SAFETY: an open pipe. If it stays smaller, it holds less.
    #[cfg(target_os = "linux")]
    unsafe {
        libc::fcntl(input.as_raw_fd(), libc::F_SETPIPE_SZ, ROOM);
    }
    let mut log = File::from(log);
    std::thread::Builder::new().name("shedbell-log".into()).spawn(move || {
        let mut buf = [0; 16384];
        // A log that is gone must not stop the daemon: what comes then is dropped.
        while let Ok(n @ 1..) = io::Read::read(&mut output, &mut buf) {
            let _ = log.write_all(&buf[..n]);
        }
    })?;
    Ok(input)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::time::Duration;

    #[test]
    fn writing_does_not_wait_for_a_log_that_hangs() {
        let (mut log, input) = io::pipe().unwrap();
        let mut stdout = buffered(input.into()).unwrap();
        let (done, written) = std::sync::mpsc::channel();
        // More than a pipe holds by itself.
        let text = b"a line of the log\n".repeat(5500);
        let same = text.clone();
        std::thread::spawn(move || {
            stdout.write_all(&text).unwrap();
            done.send(()).unwrap();
        });
        written.recv_timeout(Duration::from_secs(5)).expect("still waits for the log");
        let mut read = Vec::new();
        log.read_to_end(&mut read).unwrap();
        assert_eq!(read, same, "nothing gets lost");
    }
}
