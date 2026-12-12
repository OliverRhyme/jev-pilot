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
