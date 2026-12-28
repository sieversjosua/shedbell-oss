//! Keeping an unattended shed usable while a human is on the way.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(target_os = "macos")]
use core_foundation::base::TCFType;
#[cfg(target_os = "macos")]
use core_foundation::boolean::CFBoolean;
#[cfg(target_os = "macos")]
use core_foundation::dictionary::CFDictionary;
#[cfg(target_os = "macos")]
use core_foundation::string::CFString;

#[cfg(target_os = "macos")]
type IOPMAssertionID = u32;

#[cfg(target_os = "macos")]
#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(
        assertion_type: core_foundation::string::CFStringRef,
        level: u32,
        name: core_foundation::string::CFStringRef,
        id: *mut IOPMAssertionID,
    ) -> i32;
    fn IOPMAssertionRelease(id: IOPMAssertionID) -> i32;
}

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGSessionCopyCurrentDictionary() -> core_foundation::dictionary::CFDictionaryRef;
}

#[cfg(target_os = "macos")]
const ASSERTION_LEVEL_ON: u32 = 255;

/// Holds "don't let the display sleep" while any request is pending, and (opt-in) while agents are
/// working: a display that sleeps into the lock screen leaves the human a black picture they can't
/// unlock remotely.
#[derive(Default)]
pub struct StayAwake {
    #[cfg(target_os = "macos")]
    assertion: Mutex<Option<IOPMAssertionID>>,
    #[cfg(target_os = "linux")]
    inhibitor: Mutex<Option<std::process::Child>>,
    requests: AtomicBool,
    agents: AtomicBool,
}

impl StayAwake {
    /// A help request is (or no longer is) pending.
    pub fn set(&self, needed: bool) {
        self.requests.store(needed, Ordering::Relaxed);
        self.apply();
    }

    /// Agents are (or stopped) working and the owner wants the Mac reachable meanwhile.
    pub fn set_agents(&self, working: bool) {
        if self.agents.swap(working, Ordering::Relaxed) != working {
            println!("[power] {}", if working { "agents working: keeping the display awake" } else { "agents idle: the display may sleep again" });
        }
        self.apply();
    }

    fn apply(&self) {
        // Tests leave the machine they run on alone.
        if !cfg!(test) {
            self.hold(self.requests.load(Ordering::Relaxed) || self.agents.load(Ordering::Relaxed));
        }
    }

    #[cfg(target_os = "macos")]
    fn hold(&self, needed: bool) {
        let mut held = self.assertion.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match (needed, *held) {
            (true, None) => {
                let kind = CFString::new("PreventUserIdleDisplaySleep");
                let name = CFString::new("Shedbell: keeping this Mac reachable");
                let mut id: IOPMAssertionID = 0;
                // SAFETY: valid CFStrings and out pointer.
                let rc = unsafe {
                    IOPMAssertionCreateWithName(kind.as_concrete_TypeRef(), ASSERTION_LEVEL_ON, name.as_concrete_TypeRef(), &mut id)
                };
                if rc == 0 {
                    *held = Some(id);
                } else {
                    println!("[power] could not keep the display awake ({rc})");
                }
            }
            (false, Some(id)) => {
                // SAFETY: releasing an assertion we created.
                unsafe { IOPMAssertionRelease(id) };
                *held = None;
            }
            _ => {}
        }
    }

    #[cfg(target_os = "linux")]
    fn hold(&self, needed: bool) {
        let mut held = self.inhibitor.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if held.as_mut().is_some_and(|child| !matches!(child.try_wait(), Ok(None))) {
            *held = None;
        }
        if needed && held.is_none() {
            match while_we_run(&INHIBIT) {
                Ok(child) => *held = Some(child),
                Err(e) => eprintln!("[power] cannot inhibit idle: {e}"),
            }
        } else if !needed {
            if let Some(mut child) = held.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    pub fn agents_working(&self) -> bool {
        self.agents.load(Ordering::Relaxed)
    }
}

/// `systemd-inhibit` holds as long as the program it starts runs, and doesn't notice when Shedbell is
/// gone. `cat` does: it reads from Shedbell until the end.
#[cfg(any(target_os = "linux", test))]
const INHIBIT: [&str; 6] =
    ["systemd-inhibit", "--what=idle", "--who=Shedbell", "--why=Human help requested", "--mode=block", "cat"];

/// Starts a command that reads until the end of its input. The system closes the pipe to it however
/// this process ends, also when it is killed.
#[cfg(any(target_os = "linux", test))]
fn while_we_run(command: &[&str]) -> std::io::Result<std::process::Child> {
    std::process::Command::new(command[0]).args(&command[1..]).stdin(std::process::Stdio::piped()).spawn()
}

/// Whether Claude Code or Codex wrote to a session transcript in the last `window`. Both append to
/// their transcript while they work, in a terminal or inside T3 alike, so this needs no hooks.
pub fn agents_active(window: std::time::Duration) -> bool {
    let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else { return false };
    let since = std::time::SystemTime::now() - window;
    let recent = |path: &std::path::Path| {
        std::fs::metadata(path).and_then(|m| m.modified()).is_ok_and(|t| t >= since)
    };
    let jsonl_in = |dir: &std::path::Path| -> bool {
        std::fs::read_dir(dir).into_iter().flatten().flatten().any(|e| {
            let path = e.path();
            path.extension().is_some_and(|x| x == "jsonl") && recent(&path)
        })
    };
    // ~/.claude/projects/<project>/<session>.jsonl
    let claude = home.join(".claude/projects");
    let claude_busy = std::fs::read_dir(&claude).into_iter().flatten().flatten().any(|project| {
        let dir = project.path();
        recent(&dir) || jsonl_in(&dir)
    });
    if claude_busy {
        return true;
    }
    // ~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl: today's and yesterday's folders are enough.
    let now = std::time::SystemTime::now();
    [now, now - std::time::Duration::from_secs(86_400)].iter().any(|day| {
        let date = chrono_like_date(*day);
        jsonl_in(&home.join(".codex/sessions").join(date))
    })
}

/// `YYYY/MM/DD` in local time, without pulling in a date crate.
fn chrono_like_date(at: std::time::SystemTime) -> String {
    let secs = at.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    // SAFETY: `tm` is plain old data; all-zero is a valid value.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t: libc::time_t = secs;
    // SAFETY: valid pointers; localtime_r fills `tm`.
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!("{:04}/{:02}/{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday)
}

/// Whether the console session's screen is locked (or nobody is logged in at the console).
pub fn screen_locked() -> bool {
    #[cfg(test)]
    if let Some(locked) = LOCKED.get() {
        return locked;
    }
    lock_screen_shown()
}

#[cfg(test)]
thread_local! {
    /// What a test says instead of this machine.
    pub static LOCKED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

#[cfg(target_os = "macos")]
fn lock_screen_shown() -> bool {
    // SAFETY: returns a +1 CFDictionary or null.
    let raw = unsafe { CGSessionCopyCurrentDictionary() };
    if raw.is_null() {
        return true;
    }
    let dict: CFDictionary<CFString, CFBoolean> = unsafe { CFDictionary::wrap_under_create_rule(raw.cast()) };
    let flag = |key: &str| dict.find(CFString::new(key)).map(|v| bool::from(v.clone()));
    flag("CGSSessionScreenIsLocked").unwrap_or(false) || flag("kCGSSessionOnConsoleKey") == Some(false)
}

#[cfg(target_os = "linux")]
fn lock_screen_shown() -> bool {
    std::process::Command::new("pgrep").args(["-x", "hyprlock"])
        .status().is_ok_and(|s| s.success())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    /// The process `a_killed_shedbell_holds_nothing` kills. Started by hand it does nothing.
    #[test]
    #[ignore]
    fn holder() {
        if !std::env::args().any(|arg| arg == "hold") {
            return;
        }
        // What `systemd-inhibit` would start, without it: tests never hold the real thing.
        let started: Vec<_> = INHIBIT[1..].iter().copied().filter(|word| !word.starts_with("--")).collect();
        let child = while_we_run(&started).unwrap();
        println!("\nholds {}", child.id());
        std::thread::sleep(Duration::from_secs(60));
    }

    #[test]
    fn a_killed_shedbell_holds_nothing() {
        let mut shedbell = Command::new(std::env::current_exe().unwrap())
            .args(["power::tests::holder", "--exact", "--ignored", "--nocapture", "--", "hold"])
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
        let held = held.expect("the helper started it");
        let deadline = Instant::now() + Duration::from_secs(10);
        while runs(held) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let left = runs(held);
        if left {
            // SAFETY: plain syscall, on the process the helper started.
            unsafe { libc::kill(held, libc::SIGKILL) };
        }
        assert!(ran && !left, "ran before: {ran}, still there: {left}");
    }
}
