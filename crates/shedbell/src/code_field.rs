//! Whether a text field asks for a one-time code, from what the page calls it. The phone then offers
//! the code from Messages or Mail instead of a saved login. Only decides what is offered: a wrong
//! guess costs a tap, nothing is typed because of it.

/// Words that only one-time codes go by, wherever they are in a name ("smsVerificationCode").
const CODES: [&str; 17] = [
    "one-time", "one time", "onetime", "one_time", "verification", "verifizierung", "authenticat", "authentifizierung",
    "passcode", "security code", "securitycode", "login code", "einmal", "bestätigungscode", "sicherheitscode",
    "sms code", "2-step",
];
/// The same, but as words of their own: they are part of too many others.
const SHORT: [&str; 6] = ["otp", "totp", "2fa", "mfa", "tan", "pin"];
/// Other things called a code.
const OTHERS: [&str; 23] = [
    "zip", "post", "plz", "promo", "coupon", "gift", "voucher", "discount", "gutschein", "rabatt", "country", "area",
    "vorwahl", "invit", "einladung", "referral", "product", "sort", "bar", "card", "cvc", "cvv", "source",
];

/// `names`: the field's label, placeholder, id and name. `max_length`: the most it takes, if limited.
pub fn asks_for_code(names: &[&str], max_length: Option<u32>) -> bool {
    // One box per digit.
    if max_length == Some(1) {
        return true;
    }
    names.iter().any(|name| {
        // "otpCode" and "otp_code" are both "otp code".
        let mut spaced = String::with_capacity(name.len() + 4);
        let mut lower = false;
        for c in name.chars() {
            if c.is_uppercase() && lower {
                spaced.push(' ');
            }
            lower = c.is_lowercase();
            spaced.extend(c.to_lowercase());
        }
        let words = || spaced.split(|c: char| !c.is_alphanumeric());
        if OTHERS.iter().any(|other| words().any(|word| word.starts_with(other))) {
            return false;
        }
        CODES.iter().any(|code| spaced.contains(code)) || words().any(|word| SHORT.contains(&word) || word == "code")
    })
}

#[cfg(test)]
mod tests {
    use super::asks_for_code;

    #[test]
    fn code_fields_are_recognised_by_their_names() {
        for name in [
            "Verification code", "Enter OTP:", "otpCode", "auth-mfa-otpcode code", "Authentication code", "Bestätigungscode",
            "6-digit code", "app_totp", "one-time-code", "TAN", "Sicherheitscode eingeben", "Enter your 2-step code",
        ] {
            assert!(asks_for_code(&["", name], None), "{name}");
        }
        assert!(asks_for_code(&["Digit 1"], Some(1)));
    }

    #[test]
    fn other_fields_are_not() {
        for name in [
            "Email", "Postcode", "ZIP code", "Promo code", "Gutscheincode", "country-code", "Barcode", "Card security code",
            "Standort", "Pinterest", "Search", "Optional", "Source code",
        ] {
            assert!(!asks_for_code(&[name], None), "{name}");
        }
        assert!(!asks_for_code(&["Username"], Some(40)));
    }
}
