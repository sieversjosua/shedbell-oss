//! Runs a small command-line tool that may never answer, and reads what it prints. And ends those that
//! would run on without Shedbell.

use std::io::{Error, ErrorKind, Read, Result};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

/// What `command` prints, all of it or an error: `TimedOut` if it isn't done after `within`. Stops
/// early once it has more than `limit` bytes, so callers can tell it was longer. Nothing the tool
/// started is left running.
pub fn output(command: &mut Command, limit: Option<u64>, within: Duration) -> Result<Vec<u8>> {
    let deadline = Instant::now() + within;
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).process_group(0).spawn()?;
    let bytes = child.stdout.take().ok_or_else(|| ErrorKind::BrokenPipe.into()).and_then(|out| read(out, limit, deadline));
    // The whole group: wl-paste leaves the copying to a `cat`, which would wait on by itself.
    // SAFETY: plain syscall; the child isn't reaped yet, so the id is still its own.
    unsafe { libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL) };
    let _ = child.wait();
    bytes
}

/// Lets the system end the program together with Shedbell, also when Shedbell is killed. It goes by the
/// thread that starts the program, so that has to be one that stays.
#[cfg(target_os = "linux")]
pub fn ends_with_us(command: &mut Command) -> &mut Command {
    let us = std::process::id();
    let arm = move || {
        // SAFETY: plain syscalls.
        let (armed, parent) = unsafe { (libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong), libc::getppid()) };
        match armed {
            // Shedbell was killed just before: nobody would end it any more.
            0 if parent as u32 != us => Err(ErrorKind::BrokenPipe.into()),
            0 => Ok(()),
            _ => Err(Error::last_os_error()),
        }
    };
    // SAFETY: `arm` runs in the new process before the program does, and only makes the syscalls above.
    unsafe { command.pre_exec(arm) }
}

fn read(mut from: ChildStdout, limit: Option<u64>, deadline: Instant) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut chunk = [0; 64 * 1024];
    while limit.is_none_or(|limit| bytes.len() as u64 <= limit) {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        let mut poll = libc::pollfd { fd: from.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // SAFETY: `poll` is one valid entry for the length of the call.
        match unsafe { libc::poll(&mut poll, 1, left.as_millis() as libc::c_int + 1) } {
            0 => continue,
            1 => {}
            _ => match Error::last_os_error() {
                e if e.kind() == ErrorKind::Interrupted => continue,
                e => return Err(e),
            },
        }
        // There is something to read, or the end: this doesn't wait.
        match from.read(&mut chunk)? {
            0 => break,
            n => bytes.extend_from_slice(&chunk[..n]),
        }
    }
    Ok(bytes)
}

/// Kills a Shedbell that holds a program, and says whether the program is still there afterwards.
/// `holder` is an ignored test: given the word "hold", it starts the program, prints "holds" and its
/// process id, and waits.
#[cfg(test)]
pub fn outlives_shedbell(holder: &str) -> bool {
    use std::io::{BufRead, BufReader};
    let mut shedbell = Command::new(std::env::current_exe().unwrap())
        .args([holder, "--exact", "--ignored", "--nocapture", "--", "hold"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(shedbell.stdout.take().unwrap()).lines().map_while(Result::ok);
    let held = lines.find_map(|line| line.strip_prefix("holds ")?.parse::<libc::pid_t>().ok());
    // SAFETY: plain syscall; signal 0 only asks whether the process exists.
    let runs = |pid| unsafe { libc::kill(pid, 0) } == 0;
    let ran = held.is_some_and(runs);
    // SIGKILL: Shedbell gets no chance to clean up.
    shedbell.kill().unwrap();
    shedbell.wait().unwrap();
    let held = held.expect("the holder started it");
    let deadline = Instant::now() + Duration::from_secs(10);
    while runs(held) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let left = runs(held);
    if left {
        // SAFETY: plain syscall, on the process the holder started.
        unsafe { libc::kill(held, libc::SIGKILL) };
    }
    assert!(ran, "it never ran");
    left
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(script: &str, limit: Option<u64>, within: Duration) -> Result<Vec<u8>> {
        output(Command::new("sh").args(["-c", script]), limit, within)
    }

    const PLENTY: Duration = Duration::from_secs(20);

    #[test]
    fn a_tool_that_hangs_is_given_up_with_everything_it_started() {
        let survived = std::env::temp_dir().join(format!("shedbell-tool-{}", std::process::id()));
        // Like wl-paste: a second process holds the pipe, and half of the answer has come.
        let script = format!("printf half; (sleep 1; touch '{}') & wait", survived.display());
        let started = Instant::now();
        let answer = sh(&script, None, Duration::from_millis(200));
        assert_eq!(answer.unwrap_err().kind(), ErrorKind::TimedOut, "half an answer is none");
        assert!(started.elapsed() < Duration::from_millis(900), "{:?}", started.elapsed());
        std::thread::sleep(Duration::from_millis(1500));
        assert!(!survived.exists());
    }

    #[test]
    fn an_endless_answer_ends_too() {
        assert_eq!(sh("while :; do echo more; done", None, Duration::from_millis(200)).unwrap_err().kind(), ErrorKind::TimedOut);
        assert!(sh("while :; do echo more; done", Some(1000), PLENTY).unwrap().len() > 1000);
    }

    #[test]
    fn large_and_slow_answers_arrive_whole() {
        assert_eq!(sh("head -c 50000000 /dev/zero", None, PLENTY).unwrap().len(), 50_000_000);
        assert_eq!(sh("printf a; sleep 0.3; printf b", None, PLENTY).unwrap(), b"ab");
        assert_eq!(sh("printf abc", Some(3), PLENTY).unwrap(), b"abc");
    }

    #[test]
    fn a_missing_tool_is_an_error_at_once() {
        assert_eq!(output(&mut Command::new("shedbell-no-such-tool"), None, PLENTY).unwrap_err().kind(), ErrorKind::NotFound);
    }
}
