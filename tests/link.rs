//! Reading screens and delivering gestures on an Android device, played
//! against recorded conversations with adb and the on-device helper. Pure:
//! nothing here touches a device, and no wait is spent.

#![cfg(feature = "android")]

mod conversation;

use conversation::{Conversation, SERIAL};
use jev_pilot::device::Device as _;
use jev_pilot::device::adb::AdbDevice;

/// A device with no helper asked for reads through `uiautomator dump`, and
/// asks adb for nothing else.
#[test]
fn a_device_read_through_the_cli_asks_only_for_the_dump() {
    let conversation = Conversation::load("cli-only");
    let mut phone = AdbDevice::with_host(conversation.clone(), SERIAL);

    let screen = phone.observe().expect("a screen");

    assert!(screen.worth_acting_on());
    assert!(!phone.reader().uses_helper());
    drop(phone);
    conversation.finished();
}

/// A refused token is told by the status the helper answered, never by the
/// words of a failure. A helper that stopped answering is gone, whatever its
/// reason says: here the reason names a port that happens to contain 401, and
/// pushing a token at a helper that is not there would only delay the CLI.
#[test]
fn a_helper_that_stops_answering_is_lost_whatever_its_reason_says() {
    let conversation = Conversation::load("gone-on-a-401xx-port");
    let mut phone = AdbDevice::with_host(conversation.clone(), SERIAL)
        .with_helper()
        .expect("the device answers");

    let screen = phone.observe().expect("the CLI reads the screen");

    assert!(screen.worth_acting_on());
    assert!(!phone.reader().uses_helper());
    assert!(
        phone
            .reader()
            .why()
            .is_some_and(|why| why.contains("refused")),
        "{:?}",
        phone.reader().why()
    );
    drop(phone);
    conversation.finished();
}

/// The read after a borrowed screen finds the helper still rebinding, and
/// that one failure is waited out. When the read after the wait is refused
/// for its token, another driver has pushed its own meanwhile: pushing ours
/// again wins the session back, as on every other read, rather than giving
/// the helper up for the rest of the run.
#[test]
fn a_refused_token_on_the_read_after_a_borrow_does_not_end_the_helpers_use() {
    let conversation = Conversation::load("read-after-borrow-refused");
    let mut phone = AdbDevice::with_host(conversation.clone(), SERIAL)
        .with_helper()
        .expect("the device answers");

    let withheld = phone.observe().expect("the CLI reads the withheld screen");
    assert!(withheld.worth_acting_on());
    assert_eq!(phone.reader().borrowed(), 1);
    let next = phone.observe().expect("the helper reads the next screen");

    assert!(next.worth_acting_on());
    assert!(
        phone.reader().uses_helper(),
        "a refused token is won back, not a lost helper: {:?}",
        phone.reader().why()
    );
    drop(phone);
    conversation.finished();
}
