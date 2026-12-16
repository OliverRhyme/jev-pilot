//! Telling a one-time-code field by its name, on the phones that do not mark
//! one.

/// Names that make a field a box for a one-time code.
const ONE_TIME_CODE: [&str; 11] = [
    "otp",
    "one-time",
    "one time",
    "verification",
    "code we sent",
    "enter the code",
    "sms code",
    "confirmation code",
    "security code",
    "digit code",
    "code sent",
];

/// Names that say a field is for some other kind of code.
const NOT_A_ONE_TIME_CODE: [&str; 9] = [
    "promo", "referral", "voucher", "coupon", "discount", "postal", "zip", "country", "area",
];

/// Whether words on a screen ask for a one-time code.
pub(super) fn asks_for_a_code(said: &str) -> bool {
    let said = said.to_ascii_lowercase();
    ONE_TIME_CODE.iter().any(|word| said.contains(word))
}

/// Whether a field's name says it is for some other kind of code.
#[cfg(feature = "ios")]
pub(super) fn names_another_code(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    NOT_A_ONE_TIME_CODE.iter().any(|word| name.contains(word))
}

/// Whether a field called this is a box for a one-time code, and not for a
/// promo or a postal one.
pub(super) fn names_a_code(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    !NOT_A_ONE_TIME_CODE.iter().any(|word| name.contains(word)) && asks_for_a_code(&name)
}
