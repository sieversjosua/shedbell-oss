//! The sudo approval plugin ABI (sudo_plugin.h, `struct approval_plugin`, API 1.17+). sudo.conf:
//! `Plugin shedbell_approval /usr/local/lib/shedbell/shedbell_sudo.so users=<name>[,<name>…] [port=8641]
//! [keys=/etc/shedbell/sudo-keys]`. Every refusal is final: no daemon, no answer, a key list root doesn't
//! own or a signature that doesn't match all mean the command doesn't run. A user named in `users=` who has
//! no key is refused too: their sudoers entry skips the password, so no key must not mean no check.

use std::ffi::{CStr, c_char, c_int, c_uint};
use std::os::fd::AsFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;

use crate::daemon::{self, Outcome};
use crate::{KEYS, Statement};

const APPROVAL_PLUGIN: c_uint = 4;
/// API 1.17, the first with approval plugins.
const API_VERSION: c_uint = (1 << 16) | 17;
const CONV_INFO_MSG: c_int = 0x0004;
/// stderr: stdout may be piped into something.
const CONV_ERROR_MSG: c_int = 0x0003;
const DEFAULT_PORT: u16 = 8641;

type Printf = Option<unsafe extern "C" fn(c_int, *const c_char, ...) -> c_int>;
type Strings = *const *const c_char;

#[repr(C)]
pub struct ApprovalPlugin {
    kind: c_uint,
    version: c_uint,
    open: Option<
        unsafe extern "C" fn(
            c_uint, *const std::ffi::c_void, Printf, Strings, Strings, c_int, Strings, Strings, Strings,
            *mut *const c_char,
        ) -> c_int,
    >,
    close: Option<unsafe extern "C" fn()>,
    check: Option<unsafe extern "C" fn(Strings, Strings, Strings, *mut *const c_char) -> c_int>,
    show_version: Option<unsafe extern "C" fn(c_int) -> c_int>,
}

/// The symbol sudo.conf names.
#[unsafe(no_mangle)]
pub static shedbell_approval: ApprovalPlugin = ApprovalPlugin {
    kind: APPROVAL_PLUGIN,
    version: API_VERSION,
    open: Some(open),
    close: Some(close),
    check: Some(check),
    show_version: Some(show_version),
};

/// What `open` learned, for `check`.
struct Run {
    printf: Printf,
    user: String,
    uid: u32,
    gid: Option<u32>,
    cwd: String,
    port: u16,
    keys: String,
    /// Users who always need an iPhone's approval.
    users: Vec<String>,
}

static RUN: Mutex<Option<Run>> = Mutex::new(None);

/// Why a command doesn't run, as sudo prints it after "sudo: ".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Refusal {
    Declined,
    Unanswered,
    Unreachable,
    Mismatch,
    KeyList,
    NoKey,
    UnsafeProgram,
    UnsafeScript,
    Input,
    NotShown,
    NotText,
    Broken,
}

impl Refusal {
    fn message(self) -> &'static CStr {
        match self {
            Self::Declined => c"declined on the iPhone",
            Self::Unanswered => c"no answer from the iPhone in time",
            Self::Unreachable => c"Shedbell isn't running, so nobody can approve this",
            Self::Mismatch => c"the iPhone's answer doesn't match this command",
            Self::KeyList => c"the Shedbell key list must exist, belong to root and be writable only by root",
            Self::NoKey => c"no iPhone key for you in the Shedbell key list, so nobody can approve this",
            Self::UnsafeProgram => c"Shedbell requires a program and path controlled only by root",
            Self::UnsafeScript => c"Shedbell needs an absolute, root-controlled script path or a single inline command",
            Self::Input => c"Shedbell cannot approve standard input. Run the command with </dev/null",
            Self::NotShown => c"the iPhone can't show this kind of sudo (sudoedit, -g, chroot, SELinux or AppArmor options); use run0",
            Self::NotText => c"the command isn't plain text (UTF-8), so the iPhone can't show it faithfully",
            Self::Broken => c"Shedbell's sudo plugin couldn't read what sudo asked",
        }
    }
}

/// The strings of a NULL-terminated array; none if one isn't UTF-8. Replacing bad bytes would let two
/// different commands read the same, so the one shown might not be the one that runs.
///
/// # Safety
/// `list` is null or a NULL-terminated array of C strings, as sudo passes them.
unsafe fn entries(list: Strings) -> Option<Vec<String>> {
    let mut out = Vec::new();
    if list.is_null() {
        return Some(out);
    }
    let mut at = list;
    // SAFETY: sudo's arrays end with NULL and hold valid C strings.
    unsafe {
        while !(*at).is_null() {
            out.push(CStr::from_ptr(*at).to_str().ok()?.to_string());
            at = at.add(1);
        }
    }
    Some(out)
}

fn value<'a>(entries: &'a [String], name: &str) -> Option<&'a str> {
    entries.iter().find_map(|e| e.strip_prefix(name)?.strip_prefix('='))
}

unsafe extern "C" fn open(
    _version: c_uint,
    _conversation: *const std::ffi::c_void,
    printf: Printf,
    _settings: Strings,
    user_info: Strings,
    _submit_optind: c_int,
    _submit_argv: Strings,
    _submit_envp: Strings,
    options: Strings,
    errstr: *mut *const c_char,
) -> c_int {
    // SAFETY: sudo's arrays.
    let (Some(info), Some(options)) = (unsafe { entries(user_info) }, unsafe { entries(options) }) else {
        refuse(errstr, Refusal::Broken);
        return -1;
    };
    let run = Run {
        printf,
        user: value(&info, "user").unwrap_or_default().to_string(),
        uid: value(&info, "uid").and_then(|u| u.parse().ok()).unwrap_or(u32::MAX),
        gid: value(&info, "gid").and_then(|g| g.parse().ok()),
        cwd: value(&info, "cwd").unwrap_or_default().to_string(),
        port: value(&options, "port").and_then(|p| p.parse().ok()).unwrap_or(DEFAULT_PORT),
        keys: value(&options, "keys").unwrap_or(KEYS).to_string(),
        users: value(&options, "users").unwrap_or_default().split(',').filter(|u| !u.is_empty()).map(String::from).collect(),
    };
    if run.user.is_empty() || run.uid == u32::MAX {
        refuse(errstr, Refusal::Broken);
        return -1;
    }
    *RUN.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(run);
    1
}

unsafe extern "C" fn close() {
    RUN.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
}

unsafe extern "C" fn show_version(_verbose: c_int) -> c_int {
    let run = RUN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(printf) = run.as_ref().and_then(|r| r.printf) {
        let line = std::ffi::CString::new(format!("Shedbell sudo approval plugin {}\n", env!("CARGO_PKG_VERSION")))
            .unwrap_or_default();
        // SAFETY: sudo's printf with a literal format and one C string.
        unsafe { printf(CONV_INFO_MSG, c"%s".as_ptr(), line.as_ptr()) };
    }
    1
}

unsafe extern "C" fn check(command_info: Strings, run_argv: Strings, run_envp: Strings, errstr: *mut *const c_char) -> c_int {
    // Never unwind into sudo: a panic refuses the command.
    // SAFETY: sudo's arrays, alive for this call.
    let decided = std::panic::catch_unwind(|| unsafe { decide(command_info, run_argv, run_envp) });
    let (refusal, code) = match decided {
        Ok(Ok(())) => return 1,
        Ok(Err(refusal)) => (refusal, 0),
        Err(_) => (Refusal::Broken, -1),
    };
    refuse(errstr, refusal);
    // sudo hands errstr only to audit plugins: say it on the terminal too.
    let printf = RUN.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().and_then(|r| r.printf);
    if let Some(printf) = printf {
        // SAFETY: sudo's printf with a literal format and one static C string.
        unsafe { printf(CONV_ERROR_MSG, c"sudo: %s\n".as_ptr(), refusal.message().as_ptr()) };
    }
    code
}

fn refuse(errstr: *mut *const c_char, refusal: Refusal) {
    if !errstr.is_null() {
        // SAFETY: sudo passes a valid pointer for the message; ours are static.
        unsafe { *errstr = refusal.message().as_ptr() };
    }
}

/// `command_info` keys that change how the command runs in ways the statement doesn't carry, so the
/// iPhone couldn't show them. sudoedit runs an "editor" as the user and copies its file back as root.
const UNSHOWN: [&str; 7] =
    ["sudoedit", "runas_group", "chroot", "selinux_role", "selinux_type", "apparmor_profile", "runas_privs"];

/// The keys that may approve this user's command, or none if the command needs no approval: sudoers asked
/// for the password as usual. A user named in `users=` skips the password, so with no key they're refused.
fn gate(run: &Run, keys: Vec<crate::Key>) -> Result<Option<Vec<crate::Key>>, Refusal> {
    let mine: Vec<_> = keys.into_iter().filter(|k| k.user == run.user).collect();
    match (mine.is_empty(), run.users.contains(&run.user)) {
        (false, _) => Ok(Some(mine)),
        (true, true) => Err(Refusal::NoKey),
        (true, false) => Ok(None),
    }
}

fn unshown(info: &[String]) -> bool {
    info.iter().any(|entry| UNSHOWN.contains(&entry.split('=').next().unwrap_or_default()))
}

// The signed path must stay meaningful while the phone rings. Check each directory before
// following a link in it. Canonicalizing first would hide a replaceable link in a writable folder.
fn trusted_file(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut path = path.to_owned();
    'resolve: for _ in 0..=40 {
        let mut prefix = PathBuf::new();
        let mut parts = path.components();
        while let Some(part) = parts.next() {
            prefix.push(part);
            let meta = std::fs::symlink_metadata(&prefix).ok()?;
            if meta.uid() != 0 {
                return None;
            }
            if meta.is_symlink() {
                let target = std::fs::read_link(&prefix).ok()?;
                prefix.pop();
                prefix.push(target);
                if !parts.as_path().as_os_str().is_empty() {
                    prefix.push(parts.as_path());
                }
                path = prefix;
                continue 'resolve;
            }
            if meta.mode() & 0o022 != 0 {
                return None;
            }
            if parts.as_path().as_os_str().is_empty() {
                return meta.is_file().then_some(prefix);
            }
        }
        return None;
    }
    None
}

// A script passed to a common interpreter is itself a program. Only support the simple
// forms here. Never try to infer what an inline command or a nested program will do.
fn check_program(command: &Path, argv: &[String]) -> Result<(), Refusal> {
    let path = trusted_file(command).ok_or(Refusal::UnsafeProgram)?;
    let name = path.file_name().and_then(|n| n.to_str()).ok_or(Refusal::UnsafeProgram)?;
    let inline = match name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.') {
        "sh" | "bash" | "dash" | "ksh" | "zsh" | "fish" | "python" | "pypy" => "-c",
        "perl" | "ruby" | "node" | "nodejs" | "lua" => "-e",
        _ => return Ok(()),
    };
    match argv {
        [_, flag, _] if flag == inline => Ok(()),
        [_, flag] if matches!(flag.as_str(), "--version" | "--help") => Ok(()),
        [_, script, ..] if trusted_file(Path::new(script)).is_some() => Ok(()),
        _ => Err(Refusal::UnsafeScript),
    }
}

// A terminal (including a pseudo-terminal), an empty pipe and a file at EOF can all
// supply more data after approval. Only accept the null device, without reading a byte.
fn null_input() -> bool {
    let Ok(input) = std::io::stdin().as_fd().try_clone_to_owned() else { return false };
    let Ok(input) = std::fs::File::from(input).metadata() else { return false };
    input.file_type().is_char_device()
        && std::fs::metadata("/dev/null").is_ok_and(|null| input.rdev() == null.rdev())
}

/// # Safety
/// The arrays are null or NULL-terminated arrays of C strings, as sudo passes them.
unsafe fn decide(command_info: Strings, run_argv: Strings, run_envp: Strings) -> Result<(), Refusal> {
    let guard = RUN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let run = guard.as_ref().ok_or(Refusal::Broken)?;
    // Root asking for root needs nobody's approval.
    if run.uid == 0 {
        return Ok(());
    }
    let Some(mine) = gate(run, read_keys(&run.keys)?)? else { return Ok(()) };
    // Only now, for a command that needs the iPhone: anything not UTF-8 couldn't be shown faithfully.
    // SAFETY: sudo's arrays.
    let arrays = unsafe { (entries(command_info), entries(run_argv), entries(run_envp)) };
    let (Some(info), Some(argv), Some(envp)) = arrays else { return Err(Refusal::NotText) };
    if unshown(&info) {
        return Err(Refusal::NotShown);
    }
    let host = crate::hostname().ok_or(Refusal::Broken)?;
    let runas = value(&info, "runas_user").ok_or(Refusal::Broken)?.to_string();
    let command = value(&info, "command").ok_or(Refusal::Broken)?.to_string();
    check_program(Path::new(&command), &argv)?;
    if !null_input() {
        return Err(Refusal::Input);
    }
    let (runas_home, runas_shell) = passwd(&runas).unzip();
    let context = crate::Context {
        user: run.user.clone(),
        uid: run.uid,
        gid: run.gid,
        user_home: passwd(&run.user).map(|(home, _)| home),
        runas: runas.clone(),
        runas_home,
        runas_shell,
        command: command.clone(),
        argv: argv.clone(),
    };
    let statement = Statement {
        v: 1,
        host: host.clone(),
        user: run.user.clone(),
        runas,
        cwd: value(&info, "cwd").unwrap_or(&run.cwd).to_string(),
        command,
        env: context.telling(&envp),
        argv,
        nonce: BASE64_STANDARD.encode(nonce().ok_or(Refusal::Broken)?),
        at: SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64),
    };
    let text = statement.text();
    if let Some(printf) = run.printf {
        // SAFETY: sudo's printf with a literal format.
        unsafe { printf(CONV_ERROR_MSG, c"Approve on your iPhone (Shedbell)...\n".as_ptr()) };
    }
    let credentials: Vec<String> = mine.iter().map(|k| BASE64_STANDARD.encode(&k.credential)).collect();
    match daemon::ask(run.port, &text, &credentials) {
        Outcome::Signed(answer) if crate::verify(&text, &host, &answer, &mine) => Ok(()),
        Outcome::Signed(_) => Err(Refusal::Mismatch),
        Outcome::Declined => Err(Refusal::Declined),
        Outcome::Unanswered => Err(Refusal::Unanswered),
        Outcome::Unreachable => Err(Refusal::Unreachable),
    }
}

/// A user's home and shell from the password database.
fn passwd(name: &str) -> Option<(String, String)> {
    let name = std::ffi::CString::new(name).ok()?;
    // SAFETY: a plain C struct; all zeroes is a valid value for getpwnam_r to fill.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buffer = vec![0 as c_char; 16 * 1024];
    let mut found: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: valid name, entry and buffer; the strings point into `buffer`, read before it drops.
    unsafe {
        if libc::getpwnam_r(name.as_ptr(), &mut entry, buffer.as_mut_ptr(), buffer.len(), &mut found) != 0 || found.is_null() {
            return None;
        }
        let text = |p: *const c_char| CStr::from_ptr(p).to_str().ok().map(String::from);
        Some((text(entry.pw_dir)?, text(entry.pw_shell)?))
    }
}

/// The same trust rules apply to the program and the key list.
fn read_keys(path: &str) -> Result<Vec<crate::Key>, Refusal> {
    let file = trusted_file(Path::new(path)).ok_or(Refusal::KeyList)?;
    let text = std::fs::read_to_string(file).map_err(|_| Refusal::KeyList)?;
    crate::parse_keys(&text).map_err(|_| Refusal::KeyList)
}

fn nonce() -> Option<[u8; 32]> {
    use std::io::Read;
    let mut bytes = [0; 32];
    std::fs::File::open("/dev/urandom").ok()?.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    /// `open` and `close` share one global: tests that call them take turns.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn array(items: &[&str]) -> (Vec<CString>, Vec<*const c_char>) {
        let owned: Vec<CString> = items.iter().map(|s| CString::new(*s).unwrap()).collect();
        let mut pointers: Vec<*const c_char> = owned.iter().map(|s| s.as_ptr()).collect();
        pointers.push(std::ptr::null());
        (owned, pointers)
    }

    #[test]
    fn the_symbol_has_sudos_layout() {
        assert_eq!(shedbell_approval.kind, 4);
        assert_eq!(shedbell_approval.version >> 16, 1);
        assert!(shedbell_approval.version & 0xffff >= 17);
        // type, version, then four function pointers.
        assert_eq!(std::mem::size_of::<ApprovalPlugin>(), 8 + 4 * std::mem::size_of::<usize>());
    }

    #[test]
    fn a_key_list_anyone_could_write_refuses_everything() {
        let dir = std::env::temp_dir().join(format!("shedbell-sudo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let keys = dir.join("sudo-keys");
        std::fs::write(&keys, "").unwrap();
        // Tests don't run as root, so the file belongs to someone else: refused.
        assert_eq!(read_keys(keys.to_str().unwrap()), Err(Refusal::KeyList));
        assert_eq!(read_keys("/nonexistent/sudo-keys"), Err(Refusal::KeyList));
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn run(user: &str, users: &[&str]) -> Run {
        Run {
            printf: None,
            user: user.into(),
            uid: 1000,
            gid: Some(1000),
            cwd: "/".into(),
            port: 9,
            keys: KEYS.into(),
            users: users.iter().map(|u| u.to_string()).collect(),
        }
    }

    #[test]
    fn a_user_whose_password_shedbell_replaced_needs_a_key() {
        let key = crate::Key { user: "alex".into(), credential: vec![1], public: vec![2; 64] };
        assert_eq!(gate(&run("alex", &["alex"]), vec![key.clone()]), Ok(Some(vec![key.clone()])));
        assert_eq!(gate(&run("alex", &[]), vec![key.clone()]), Ok(Some(vec![key.clone()])));
        // The last key removed while sudoers still says !authenticate: refused, not passwordless root.
        assert_eq!(gate(&run("alex", &["alex"]), vec![]), Err(Refusal::NoKey));
        // Someone sudoers still asks for a password: Shedbell stays out of it.
        assert_eq!(gate(&run("sam", &["alex"]), vec![key]), Ok(None));
    }

    #[test]
    fn options_the_iphone_cant_show_are_refused() {
        let info = |extra: &str| vec!["command=/usr/bin/id".to_string(), "runas_user=root".into(), extra.to_string()];
        assert!(!unshown(&info("cwd=/tmp")));
        assert!(!unshown(&info("exec_background=true")));
        for extra in ["sudoedit=true", "runas_group=disk", "chroot=/srv", "selinux_role=x", "apparmor_profile=y"] {
            assert!(unshown(&info(extra)), "{extra}");
        }
    }

    #[test]
    fn open_reads_the_users_who_need_a_key() {
        let _turn = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (_a, info) = array(&["user=alex", "uid=1000", "gid=1000", "cwd=/home/alex"]);
        let (_b, options) = array(&["users=alex,sam", "port=9"]);
        let (_c, empty) = array(&[]);
        let mut message: *const c_char = std::ptr::null();
        // SAFETY: arrays built above, alive for the call.
        let opened = unsafe {
            open(API_VERSION, std::ptr::null(), None, empty.as_ptr(), info.as_ptr(), 0, empty.as_ptr(),
                empty.as_ptr(), options.as_ptr(), &mut message)
        };
        assert_eq!(opened, 1);
        {
            let guard = RUN.lock().unwrap();
            let run = guard.as_ref().unwrap();
            assert_eq!(run.users, ["alex", "sam"]);
            assert_eq!(run.gid, Some(1000));
        }
        // SAFETY: matches the open above.
        unsafe { close() };
    }

    #[test]
    fn open_then_check_refuses_without_a_safe_key_list() {
        let _turn = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (_a, info) = array(&["user=alex", "uid=1000", "cwd=/home/alex"]);
        let (_b, options) = array(&["keys=/nonexistent/sudo-keys", "port=9"]);
        let (_c, empty) = array(&[]);
        let mut message: *const c_char = std::ptr::null();
        // SAFETY: arrays built above, alive for the calls.
        unsafe {
            let opened = open(API_VERSION, std::ptr::null(), None, empty.as_ptr(), info.as_ptr(), 0,
                empty.as_ptr(), empty.as_ptr(), options.as_ptr(), &mut message);
            assert_eq!(opened, 1);
            let (_d, command) = array(&["command=/usr/bin/id", "runas_user=root"]);
            let (_e, argv) = array(&["id", "-u"]);
            assert_eq!(check(command.as_ptr(), argv.as_ptr(), empty.as_ptr(), &mut message), 0);
            assert_eq!(CStr::from_ptr(message), Refusal::KeyList.message());
            close();
        }
    }
}
