//! Advertises the local network API as `_shedbell._tcp` (instance `sid`, TXT `v=1 sid=…`) through the
//! system's responder, so the phone finds the shed on the Wi-Fi without knowing its address.
//! Dropping the `Advert` withdraws it.

/// One registration of the service.
pub struct Advert {
    /// Held for its `Drop`, which withdraws the registration.
    #[cfg(target_os = "macos")]
    _service: macos::Service,
    #[cfg(target_os = "linux")]
    child: std::process::Child,
}

pub const SERVICE_TYPE: &str = "_shedbell._tcp";

#[cfg(target_os = "macos")]
impl Advert {
    pub fn register(sid: &str, port: u16) -> Result<Self, String> {
        Ok(Self { _service: macos::Service::register(sid, port)? })
    }

    /// mDNSResponder keeps the registration going across interface changes by itself.
    pub fn alive(&mut self) -> bool {
        true
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{CString, c_char, c_void};

    type DnsServiceRef = *mut c_void;

    // dns_sd.h, in libSystem.
    unsafe extern "C" {
        fn DNSServiceRegister(
            sd_ref: *mut DnsServiceRef,
            flags: u32,
            interface_index: u32,
            name: *const c_char,
            regtype: *const c_char,
            domain: *const c_char,
            host: *const c_char,
            port: u16,
            txt_len: u16,
            txt_record: *const c_void,
            callback: *const c_void,
            context: *mut c_void,
        ) -> i32;
        fn DNSServiceRefDeallocate(sd_ref: DnsServiceRef);
    }

    pub struct Service(DnsServiceRef);

    // SAFETY: the reference is only a handle to mDNSResponder's connection; we never use it from
    // two threads at once (it's created, held and deallocated by its owner).
    unsafe impl Send for Service {}
    unsafe impl Sync for Service {}

    impl Service {
        pub fn register(sid: &str, port: u16) -> Result<Self, String> {
            let name = CString::new(sid).map_err(|e| e.to_string())?;
            let regtype = CString::new(super::SERVICE_TYPE).map_err(|e| e.to_string())?;
            let txt = super::txt_record(sid);
            let txt_len = u16::try_from(txt.len()).map_err(|_| "TXT record too long".to_string())?;
            let mut service: DnsServiceRef = std::ptr::null_mut();
            // SAFETY: all pointers are valid for the call (the daemon copies what it needs); a null
            // callback is allowed and means we aren't told about renames or asynchronous errors.
            let error = unsafe {
                DNSServiceRegister(
                    &mut service,
                    0,
                    0,
                    name.as_ptr(),
                    regtype.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    port.to_be(),
                    txt_len,
                    txt.as_ptr().cast(),
                    std::ptr::null(),
                    std::ptr::null_mut(),
                )
            };
            if error != 0 || service.is_null() {
                return Err(format!("DNSServiceRegister failed ({error})"));
            }
            Ok(Self(service))
        }
    }

    impl Drop for Service {
        fn drop(&mut self) {
            // SAFETY: a reference DNSServiceRegister returned, deallocated once.
            unsafe { DNSServiceRefDeallocate(self.0) }
        }
    }
}

#[cfg(target_os = "linux")]
impl Advert {
    /// Avahi's `avahi-publish-service` holds the registration while it runs (the Avahi daemon
    /// follows interface changes). Without Avahi the phone uses its cached addresses.
    pub fn register(sid: &str, port: u16) -> Result<Self, String> {
        let mut command = std::process::Command::new("avahi-publish-service");
        command.args([sid, SERVICE_TYPE, &port.to_string(), "v=1", &format!("sid={sid}")]);
        Self::hold(&mut command).map_err(|e| format!("avahi-publish-service: {e} (install avahi-utils for discovery)"))
    }

    /// The program runs until the `Advert` is dropped or Shedbell ends. Should only the thread that
    /// started it end, `alive` says so and the supervisor registers again.
    fn hold(command: &mut std::process::Command) -> std::io::Result<Self> {
        use std::process::Stdio;
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        Ok(Self { child: crate::tool::ends_with_us(command).spawn()? })
    }

    /// False once `avahi-publish-service` exited (Avahi restarted, say); the supervisor registers again.
    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }
}

#[cfg(target_os = "linux")]
impl Drop for Advert {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// DNS-SD TXT record: length-prefixed `key=value` strings.
#[cfg_attr(target_os = "linux", allow(dead_code))]
fn txt_record(sid: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for entry in ["v=1".to_string(), format!("sid={sid}")] {
        let bytes = entry.as_bytes();
        out.push(u8::try_from(bytes.len()).unwrap_or(u8::MAX));
        out.extend_from_slice(&bytes[..bytes.len().min(255)]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn txt_record_is_length_prefixed() {
        assert_eq!(txt_record("3f9c0a7d5e21b864"), b"\x03v=1\x14sid=3f9c0a7d5e21b864".to_vec());
    }

    /// The Shedbell `a_killed_shedbell_announces_nothing` kills. Started by hand it does nothing.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore]
    fn holder() {
        if std::env::args().any(|arg| arg == "hold") {
            // In place of `avahi-publish-service`: tests announce nothing.
            let advert = Advert::hold(std::process::Command::new("sleep").arg("60")).unwrap();
            println!("\nholds {}", advert.child.id());
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_killed_shedbell_announces_nothing() {
        assert!(!crate::tool::outlives_shedbell("bonjour::tests::holder"));
    }

    /// Registers for real and browses with `dns-sd -B` (macOS; run with `--ignored`).
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore]
    fn registers_with_mdnsresponder() {
        let sid = format!("test{:012x}", crate::protocol::now_ms());
        let advert = Advert::register(&sid, 18642).unwrap();
        let mut browse = std::process::Command::new("dns-sd")
            .args(["-B", SERVICE_TYPE])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_secs(2));
        let _ = browse.kill();
        let output = browse.wait_with_output().unwrap();
        drop(advert);
        assert!(String::from_utf8_lossy(&output.stdout).contains(&sid));
    }
}
