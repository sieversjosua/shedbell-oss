//! What has keyboard focus in the target app: a password field, a text field, or neither, and the
//! site of the page it is on. The phone uses it to offer the right saved login ("Password for
//! account.mirakl.net") and the shed uses it to never type a password into a visible field.

use accessibility_sys::{
    AXUIElementCopyAttributeValue, AXUIElementCreateApplication, AXUIElementCreateSystemWide, AXUIElementRef,
    AXUIElementSetAttributeValue,
};
use core_foundation::base::{CFType, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::string::CFString;
use core_foundation::url::CFURL;
use objc2_app_kit::NSRunningApplication;
use objc2_foundation::NSString;
use serde::{Deserialize, Serialize};

/// A busy page must not stall the session's poll for long.
const AX_TIMEOUT_SECONDS: f32 = 0.25;
/// Steps from the focused field up to its page; real forms sit well within this.
const MAX_DEPTH: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Field {
    /// A secure text field: what is typed shows as dots.
    Password,
    /// A visible text field (often the username or email of a login).
    Text,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Focus {
    pub field: Option<Field>,
    /// Host of the page the field is on (`account.mirakl.net`), for web pages only.
    pub site: Option<String>,
    /// The text field asks for a one-time code.
    pub code: bool,
    pub login_target: Option<AutofillTarget>,
    pub one_password: Option<AutofillTarget>,
}

/// Identifies the browser window and HTTPS host displayed on the phone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutofillTarget {
    pub site: String,
    pub window: u32,
}

impl AutofillTarget {
    fn from_page(window: u32, document: &str, focused_page: Option<&str>) -> Option<Self> {
        let url = reqwest::Url::parse(document).ok()?;
        if window == 0 || url.scheme() != "https" || url.port().is_some()
            || !url.username().is_empty() || url.password().is_some()
        {
            return None;
        }
        // A cross-origin frame must not inherit the top-level site's approval.
        if let Some(page) = focused_page
            && reqwest::Url::parse(page).ok()?.origin() != url.origin()
        {
            return None;
        }
        Some(Self { site: url.domain()?.to_owned(), window })
    }

    pub fn matches(&self, shown: Option<&Focus>, current: &Focus) -> bool {
        shown.and_then(|f| f.one_password.as_ref()) == Some(self) && current.one_password.as_ref() == Some(self)
    }
}

impl Focus {
    pub fn allows_login(&self, target: &AutofillTarget, field: Field) -> bool {
        self.login_target.as_ref() == Some(target) && self.field == Some(field)
    }
}

fn supported_browser(pid: i32) -> bool {
    objc2::rc::autoreleasepool(|_| {
        let Some(app) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid) else { return false };
        let Some(bundle) = app.bundleIdentifier() else { return false };
        matches!(bundle.to_string().as_str(), "com.google.Chrome" | "com.apple.Safari")
    })
}

fn one_password_running() -> bool {
    objc2::rc::autoreleasepool(|_| {
        !NSRunningApplication::runningApplicationsWithBundleIdentifier(
            &NSString::from_str("com.1password.1password"),
        ).is_empty()
    })
}

/// Reads the focused element of the app `pid`, or of whichever app is in front when `pid` is 0
/// (the session shows the whole screen). Needs Accessibility; empty without it.
pub fn read(pid: i32) -> Focus {
    read_window(pid, 0, false)
}

pub fn read_window(pid: i32, window: u32, login_requested: bool) -> Focus {
    // SAFETY: AX calls on an application element we create and release; every returned CF object is
    // +1 and wrapped under the create rule.
    unsafe {
        let scope = if pid == 0 { AXUIElementCreateSystemWide() } else { AXUIElementCreateApplication(pid) };
        if scope.is_null() {
            return Focus::default();
        }
        let scope = CFType::wrap_under_create_rule(scope as CFTypeRef);
        let app = if pid == 0 {
            let Some(front) = copy(scope.as_CFTypeRef() as AXUIElementRef, "AXFocusedApplication") else {
                return Focus::default();
            };
            front
        } else {
            scope
        };
        let app_ref = app.as_CFTypeRef() as AXUIElementRef;
        accessibility_sys::AXUIElementSetMessagingTimeout(app_ref, AX_TIMEOUT_SECONDS);
        // Chromium and Electron build their web accessibility tree only when asked; without it the
        // focused element is the whole web view. Cheap to repeat, a no-op for other apps.
        let manual = CFString::new("AXManualAccessibility");
        AXUIElementSetAttributeValue(app_ref, manual.as_concrete_TypeRef(), CFBoolean::true_value().as_CFTypeRef());

        let Some(focused) = copy(app_ref, "AXFocusedUIElement") else { return Focus::default() };
        let element = focused.as_CFTypeRef() as AXUIElementRef;
        let role = string(element, "AXRole");
        let subrole = string(element, "AXSubrole");
        let field = match (role.as_deref(), subrole.as_deref()) {
            (_, Some("AXSecureTextField")) | (Some("AXSecureTextField"), _) => Some(Field::Password),
            (Some("AXTextField" | "AXTextArea" | "AXComboBox"), _) => Some(Field::Text),
            _ => None,
        };
        let code = field == Some(Field::Text) && {
            let names = ["AXTitle", "AXDescription", "AXPlaceholderValue", "AXDOMIdentifier"].map(|name| string(element, name).unwrap_or_default());
            crate::code_field::asks_for_code(&names.each_ref().map(String::as_str), None)
        };
        let offer = window != 0 && (field.is_some() || login_requested) && supported_browser(pid);
        if !offer && field.is_none() {
            return Focus::default();
        }
        let page = page_url(focused);
        let document = if offer || page.is_none() { window_url(app_ref) } else { None };
        let site = field.and_then(|_| page.as_deref().or(document.as_deref()).and_then(crate::net::web_host));
        // The daemon has no AppKit run loop. Query live AX state instead of the cached
        // NSRunningApplication.isActive property, and distinguish windows of the same app.
        let login_target = document.as_deref()
            .filter(|_| offer && (field.is_none() || page.is_some()))
            .and_then(|url| AutofillTarget::from_page(window, url, page.as_deref()))
            .filter(|_| {
                frontmost(app_ref) == Some(true) && crate::window::is_front(pid, window)
            });
        // Do not fall back to an unbound fill when a browser's origin or window is uncertain.
        if offer && login_target.is_none() {
            return Focus::default();
        }
        let one_password = login_target.as_ref().filter(|_| one_password_running()).cloned();
        Focus { field, site, code, login_target, one_password }
    }
}

/// Fallback when the field's ancestors don't lead to its page: Chrome puts the active tab's URL on
/// the window as `AXDocument`.
unsafe fn window_url(app: AXUIElementRef) -> Option<String> {
    // SAFETY: valid app element; returned objects are +1 and wrapped.
    let window = unsafe { copy(app, "AXFocusedWindow") }?;
    unsafe { string(window.as_CFTypeRef() as AXUIElementRef, "AXDocument") }
}

/// URL of the web page around `element`: the nearest `AXWebArea` ancestor's `AXURL`.
unsafe fn page_url(mut element: CFType) -> Option<String> {
    for _ in 0..MAX_DEPTH {
        let raw = element.as_CFTypeRef() as AXUIElementRef;
        // SAFETY: `raw` is a live AX element owned by `element`.
        if unsafe { string(raw, "AXRole") }.as_deref() == Some("AXWebArea") {
            let url = unsafe { copy(raw, "AXURL") }?.downcast::<CFURL>()?;
            return Some(url.get_string().to_string());
        }
        element = unsafe { copy(raw, "AXParent") }?;
    }
    None
}

/// Whether the app `pid` is the active one, which gets the keyboard. One that doesn't answer in time
/// counts as active: it can't be told apart, and input must not wait for it.
pub fn is_active(pid: i32) -> bool {
    // SAFETY: AX calls on an application element we create and release.
    unsafe {
        let app = AXUIElementCreateApplication(pid);
        if app.is_null() {
            return true;
        }
        let app = CFType::wrap_under_create_rule(app as CFTypeRef);
        let app_ref = app.as_CFTypeRef() as AXUIElementRef;
        accessibility_sys::AXUIElementSetMessagingTimeout(app_ref, AX_TIMEOUT_SECONDS);
        frontmost(app_ref) != Some(false)
    }
}

/// What an app says about being the active one; `None` without an answer.
unsafe fn frontmost(app: AXUIElementRef) -> Option<bool> {
    // SAFETY: forwarded.
    unsafe { copy(app, "AXFrontmost") }?.downcast::<CFBoolean>().map(bool::from)
}

unsafe fn copy(element: AXUIElementRef, attribute: &str) -> Option<CFType> {
    let attr = CFString::new(attribute);
    let mut value: CFTypeRef = std::ptr::null();
    // SAFETY: valid element; on success `value` is +1.
    let status = unsafe { AXUIElementCopyAttributeValue(element, attr.as_concrete_TypeRef(), &mut value) };
    (status == 0 && !value.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(value) })
}

unsafe fn string(element: AXUIElementRef, attribute: &str) -> Option<String> {
    // SAFETY: forwarded.
    unsafe { copy(element, attribute) }?.downcast::<CFString>().map(|s| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::{AutofillTarget, Focus};

    #[test]
    fn an_app_that_does_not_answer_counts_as_active() {
        assert!(super::is_active(i32::MAX), "there is no such app");
    }

    #[test]
    fn universal_autofill_requires_a_matching_https_page() {
        let page = "https://login.example.com/start";
        let target = AutofillTarget::from_page(42, page, Some("https://login.example.com/next")).unwrap();
        assert_eq!(target.site, "login.example.com");
        for bad in ["http://login.example.com", "https://login.example.com:8443", "https://user@example.com", "file:///test"] {
            assert!(AutofillTarget::from_page(42, bad, None).is_none());
        }
        assert!(AutofillTarget::from_page(0, page, None).is_none());
        assert!(AutofillTarget::from_page(42, page, Some("https://other.example.com")).is_none());
    }

    #[test]
    fn approval_is_scoped_to_the_shown_and_current_window_and_site() {
        let focus = |window, url| Focus { one_password: AutofillTarget::from_page(window, url, None), ..Focus::default() };
        let shown = focus(42, "https://login.example.com");
        let message = r#"{"t":"onepassword","target":{"site":"login.example.com","window":42}}"#;
        let crate::protocol::InputMessage::OnePassword { target } = serde_json::from_str(message).unwrap() else { panic!() };
        assert!(target.matches(Some(&shown), &shown));
        assert!(!target.matches(None, &shown));
        for other in [focus(41, "https://login.example.com"), focus(42, "https://other.example.com"), Focus::default()] {
            assert!(!target.matches(Some(&shown), &other));
            assert!(!target.matches(Some(&other), &shown));
        }
    }

    #[test]
    fn phone_login_checks_the_field_and_target_without_a_mac_vault() {
        let target = AutofillTarget::from_page(42, "https://login.example.com", None).unwrap();
        let mut current = Focus {
            field: Some(super::Field::Text), login_target: Some(target.clone()), ..Focus::default()
        };
        assert!(current.allows_login(&target, super::Field::Text));
        assert!(!current.allows_login(&target, super::Field::Password));
        current.field = Some(super::Field::Password);
        assert!(current.allows_login(&target, super::Field::Password));
        for other in [AutofillTarget::from_page(41, "https://login.example.com", None),
                      AutofillTarget::from_page(42, "https://other.example.com", None), None] {
            current.login_target = other;
            assert!(!current.allows_login(&target, super::Field::Password));
        }
    }
}
