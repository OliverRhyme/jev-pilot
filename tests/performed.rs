//! What a device reports of a command it accepted.

use jev_pilot::device::Performed;

#[test]
fn a_command_done_was_made_and_has_nothing_to_add() {
    let done = Performed::Done;
    assert!(done.was_made());
    assert_eq!(done.said(), None);
}

#[test]
fn a_command_the_device_saw_through_was_made_and_says_what_it_did() {
    let said = Performed::Said("navigated to https://example.com".into());
    assert!(said.was_made());
    assert_eq!(said.said(), Some("navigated to https://example.com"));
}

#[test]
fn a_refused_command_was_never_made_and_says_why() {
    let refused = Performed::Refused("the tap was not made: covered".into());
    assert!(!refused.was_made());
    assert_eq!(refused.said(), Some("the tap was not made: covered"));
}
