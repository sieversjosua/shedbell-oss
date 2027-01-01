//! Plugs the iPhone in as a USB security key: `fido` behind a virtual HID device on `/dev/uhid`.

use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::fido::{DESCRIPTOR, REPORT, Report, SecurityKey};
use crate::protocol::PasskeyAnswer;
use crate::window::Target;

const DEVICE: &str = "/dev/uhid";
const NAME: &[u8] = b"Shedbell on iPhone";
/// pid.codes' test id, for devices without one of their own.
const VENDOR: u32 = 0x1209;
const PRODUCT: u32 = 0x0001;

/// `struct uhid_event` and the types used here (linux/uhid.h).
const EVENT: usize = 4380;
const DESTROY: u32 = 1;
const OUTPUT: u32 = 6;
const CREATE2: u32 = 11;
const INPUT2: u32 = 12;
const BUS_USB: u16 = 3;

const WAKE: Duration = Duration::from_millis(50);
const STILL_WAITING: Duration = Duration::from_millis(100);
/// How often to look whether a prompt has come into view.
const LOOK: Duration = Duration::from_millis(300);

/// The plugged-in key. Dropping it pulls it out.
pub struct Plugged {
    answers: Sender<PasskeyAnswer>,
    shown: Arc<Mutex<Target>>,
}

impl Plugged {
    /// `ask` gets the messages for the iPhone.
    pub fn new(shown: Target, ask: impl Fn(String) + Send + 'static) -> Result<Self, String> {
        let mut device = open()?;
        device.write_all(&create()).map_err(|e| e.to_string())?;
        let (answers, answered) = channel();
        let shown = Arc::new(Mutex::new(shown));
        let looking_at = shown.clone();
        std::thread::spawn(move || {
            if let Err(e) = serve(&mut device, &answered, &looking_at, ask) {
                println!("[passkeys] the key stopped: {e}");
            }
            let _ = device.write_all(&event(DESTROY, &[]));
        });
        Ok(Self { answers, shown })
    }

    pub fn answer(&self, answer: PasskeyAnswer) {
        let _ = self.answers.send(answer);
    }

    /// The session shows another window now.
    pub fn show(&self, target: Target) {
        *self.shown.lock().unwrap_or_else(PoisonError::into_inner) = target;
    }
}

/// Whether this user may plug a key in.
pub fn available() -> bool {
    open().is_ok()
}

fn open() -> Result<std::fs::File, String> {
    std::fs::File::options().read(true).write(true).open(DEVICE).map_err(|e| format!("{DEVICE}: {e}"))
}

fn serve(
    device: &mut std::fs::File,
    answered: &Receiver<PasskeyAnswer>,
    shown: &Mutex<Target>,
    ask: impl Fn(String),
) -> std::io::Result<()> {
    let mut key = SecurityKey::default();
    let mut buffer = [0; EVENT];
    let mut told = Instant::now();
    let mut looked: Option<Instant> = None;
    let (found, seen) = channel::<(u32, Vec<u64>)>();
    let mut window = None;
    let mut looking = false;
    loop {
        if readable(device)? {
            let length = device.read(&mut buffer)?;
            if let Some(report) = output(&buffer[..length]) {
                write(device, key.receive(report))?;
                // A new question is looked into at once.
                looked = None;
            }
        }
        loop {
            match answered.try_recv() {
                Ok(answer) => write(device, key.answer(&answer))?,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Ok(()),
            }
        }
        let target = shown.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if window.replace(target.window_id).is_some_and(|before| before != target.window_id) {
            key.withdraw();
            looked = None;
        }
        for (looked_at, ids) in seen.try_iter().inspect(|_| looking = false) {
            for id in ids.into_iter().filter(|_| looked_at == target.window_id) {
                if let Some(question) = key.ask(id) {
                    println!("[passkeys] asked the iPhone");
                    ask(question);
                }
            }
        }
        key.take_gone().into_iter().for_each(&ask);
        let unasked = key.unasked();
        if !unasked.is_empty() && !looking && looked.is_none_or(|t| t.elapsed() >= LOOK) {
            (looking, looked) = (true, Some(Instant::now()));
            let found = found.clone();
            // Apps can be slow to answer, and the browser must keep hearing from the key meanwhile.
            std::thread::spawn(move || {
                let about = |site: &str| crate::focus::window_asks_for(&target, site);
                let ids = unasked.into_iter().filter(|(_, site)| about(site)).map(|(id, _)| id).collect();
                let _ = found.send((target.window_id, ids));
            });
        }
        if told.elapsed() >= STILL_WAITING {
            told = Instant::now();
            write(device, key.still_waiting())?;
        }
    }
}

fn readable(device: &std::fs::File) -> std::io::Result<bool> {
    let mut poll = libc::pollfd { fd: device.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: one valid pollfd that outlives the call.
    match unsafe { libc::poll(&mut poll, 1, WAKE.as_millis() as i32) } {
        -1 => {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted { Ok(false) } else { Err(error) }
        }
        n => Ok(n > 0),
    }
}

fn write(device: &mut std::fs::File, reports: Vec<Report>) -> std::io::Result<()> {
    for report in reports {
        let mut body = (REPORT as u16).to_ne_bytes().to_vec();
        body.extend(report);
        device.write_all(&event(INPUT2, &body))?;
    }
    Ok(())
}

fn event(kind: u32, body: &[u8]) -> Vec<u8> {
    let mut event = kind.to_ne_bytes().to_vec();
    event.extend(body);
    event.resize(EVENT, 0);
    event
}

/// `struct uhid_create2_req`: name, phys, uniq, descriptor size, bus, vendor, product, version,
/// country, descriptor.
fn create() -> Vec<u8> {
    let mut body = NAME.to_vec();
    body.resize(128 + 64 + 64, 0);
    body.extend((DESCRIPTOR.len() as u16).to_ne_bytes());
    body.extend(BUS_USB.to_ne_bytes());
    for number in [VENDOR, PRODUCT, 1, 0] {
        body.extend(number.to_ne_bytes());
    }
    body.extend(DESCRIPTOR);
    event(CREATE2, &body)
}

/// The report of an `UHID_OUTPUT` event. hidraw puts the report number, 0, in front of it.
fn output(event: &[u8]) -> Option<&[u8]> {
    let (kind, body) = event.split_first_chunk::<4>()?;
    (u32::from_ne_bytes(*kind) == OUTPUT).then_some(())?;
    body.get(1..1 + REPORT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_have_the_kernels_layout() {
        let create = create();
        assert_eq!(create.len(), EVENT);
        // The descriptor's size sits behind the type and the three names, the descriptor itself 20 later.
        assert_eq!(create[260..262], 34_u16.to_ne_bytes());
        assert_eq!(create[280..280 + 34], DESCRIPTOR);
        let mut sent = event(OUTPUT, &[0]);
        sent[5] = 42;
        assert_eq!(output(&sent).unwrap()[0], 42);
        assert!(output(&event(4, &[])).is_none());
    }
}
