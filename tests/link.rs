//! Reading screens and delivering gestures on an Android device, played
//! against recorded conversations with adb and the on-device helper. Pure:
//! nothing here touches a device, and no wait is spent.

#![cfg(feature = "android")]

mod conversation;

use conversation::{Conversation, SERIAL};
use jev_pilot::device::Command;
use jev_pilot::device::Device as _;
use jev_pilot::device::adb::AdbDevice;
use jev_pilot::snapshot::Point;

const AT: Point = Point { x: 540, y: 1200 };

fn attached(conversation: &Conversation) -> AdbDevice<Conversation> {
    AdbDevice::with_host(conversation.clone(), SERIAL)
        .with_helper()
        .expect("the device answers")
}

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

/// The helper is an optimisation, never a requirement. A device without one
/// reads screens through the CLI and every other part of a run is unchanged.
#[test]
fn a_device_without_a_helper_still_reads_screens() {
    let conversation = Conversation::load("not-installed");
    let mut phone = AdbDevice::with_host(conversation.clone(), SERIAL)
        .with_helper()
        .expect("the device answers");

    assert!(phone.observe().expect("a screen").worth_acting_on());
    assert!(!phone.reader().uses_helper());
    assert!(
        phone
            .reader()
            .why()
            .is_some_and(|why| why.contains("no helper")),
        "{:?}",
        phone.reader().why()
    );
    drop(phone);
    conversation.finished();
}

/// A helper can stop answering mid-run: the service is killed by the ROM, the
/// phone is unplugged and replugged, someone turns it off in settings. None of
/// those should end a run that the CLI could finish.
#[test]
fn losing_the_helper_mid_run_falls_back_rather_than_failing() {
    let conversation = Conversation::load("lost-mid-run");
    let mut phone = AdbDevice::with_host(conversation.clone(), SERIAL)
        .with_helper()
        .expect("the device answers");
    assert!(phone.reader().uses_helper());

    assert!(phone.observe().expect("the CLI reads it").worth_acting_on());

    assert!(!phone.reader().uses_helper());
    assert_eq!(
        phone.reader().why(),
        Some("helper stopped answering: Connection refused")
    );
    drop(phone);
    conversation.finished();
}

/// A helper that fails without a dump having just silenced it is actually
/// gone, and waiting on it would slow every remaining step: the conversation
/// goes straight from the failure to the CLI, with no pause between.
#[test]
fn a_failure_out_of_nowhere_is_not_forgiven() {
    let conversation = Conversation::load("lost-mid-run");
    let mut phone = AdbDevice::with_host(conversation.clone(), SERIAL)
        .with_helper()
        .expect("the device answers");

    phone.observe().expect("the CLI reads it");

    drop(phone);
    conversation.finished();
}

/// Falling back is a one-way door, and deliberately so. `uiautomator dump`
/// opens a UiAutomation connection, and Android unbinds every accessibility
/// service while one is alive, so the first CLI read silences the helper.
/// Going back to it would fail, degrade, and pay both costs on every
/// observation for the rest of the run.
#[test]
fn falling_back_never_reverses() {
    let conversation = Conversation::load("lost-and-stays-lost");
    let mut phone = AdbDevice::with_host(conversation.clone(), SERIAL)
        .with_helper()
        .expect("the device answers");

    phone.observe().expect("the CLI reads it");
    phone.observe().expect("and the next one");

    assert!(!phone.reader().uses_helper());
    assert_eq!(
        phone.reader().why(),
        Some("helper stopped answering: Connection refused"),
        "the first cause is what explains the run, not what it led to"
    );
    drop(phone);
    conversation.finished();
}

/// Some screens are readable through UiAutomation and not through the helper
/// at all. Measured on a Pixel, on Settings' Internet panel: the helper
/// reported one window and four nodes, while `uiautomator dump` reported 111,
/// and the platform's own window list showed the application window present,
/// focused and active.
///
/// Such a screen is read by the privileged reader, which is started the first
/// time one is needed, and borrowed for that screen alone: which screens are
/// withheld is a property of the screens, so the helper is kept for the next.
/// The reason names how many rows the other reader saw, and which reader it
/// was, because it is the only account of why that step went slow.
#[test]
fn borrowing_the_cli_for_one_screen_keeps_the_helper() {
    let conversation = Conversation::load("privileged-reader");
    let mut phone = AdbDevice::with_host(conversation.clone(), SERIAL)
        .with_helper()
        .expect("the device answers");

    let screen = phone.observe().expect("the privileged reader reads it");

    let rows = screen.refs().count();
    assert!(rows > 0);
    assert!(
        phone.reader().uses_helper(),
        "still the helper for the next screen"
    );
    assert_eq!(phone.reader().borrowed(), 1);
    let why = phone.reader().why().expect("a reason");
    assert!(why.contains(&format!("read {rows} from")), "{why}");
    assert!(
        why.contains("privileged reader"),
        "it must say which one saw them: {why}"
    );
    drop(phone);
    conversation.finished();
}

/// Ending the privileged reader is ordered: the `am instrument -w` client is
/// ended first, given time to unregister its UiAutomation, and only then is the
/// package stopped. Force-stopping first leaves the registration behind, and
/// the device then has no working accessibility at all until the framework
/// restarts. The conversation's last three turns are that order.
#[test]
fn the_privileged_reader_is_ended_before_its_package_is_stopped() {
    let conversation = Conversation::load("privileged-reader");
    let mut phone = AdbDevice::with_host(conversation.clone(), SERIAL)
        .with_helper()
        .expect("the device answers");
    phone.observe().expect("the privileged reader reads it");

    drop(phone);

    conversation.finished();
}

/// A screen that neither reader can see is genuinely empty — mid-transition,
/// or a video filling the display — and is no fault of the helper's: nothing
/// is borrowed, and the helper is kept.
#[test]
fn a_screen_neither_reader_can_see_is_not_the_helpers_fault() {
    let conversation = Conversation::load("neither-sees");
    let mut phone = AdbDevice::with_host(conversation.clone(), SERIAL)
        .with_helper()
        .expect("the device answers");

    let screen = phone.observe().expect("an empty screen is still a screen");

    assert!(!screen.worth_acting_on());
    assert!(phone.reader().uses_helper());
    assert_eq!(phone.reader().borrowed(), 0);
    drop(phone);
    conversation.finished();
}

/// Reading through the CLI opens a UiAutomation connection, and Android
/// unbinds every accessibility service while one is alive. So the read right
/// after a borrow finds the helper still rebinding, and that one failure means
/// "not yet", not "gone" — but only once.
#[test]
fn the_read_after_a_borrow_forgives_one_helper_failure() {
    let conversation = Conversation::load("read-after-borrow-forgiven");
    let mut phone = AdbDevice::with_host(conversation.clone(), SERIAL)
        .with_helper()
        .expect("the device answers");
    phone.observe().expect("the borrowed screen");

    phone.observe().expect("the helper, after waiting it out");
    assert!(phone.reader().uses_helper(), "{:?}", phone.reader().why());

    phone.observe().expect("the CLI, without waiting");
    assert!(!phone.reader().uses_helper());
    drop(phone);
    conversation.finished();
}

/// One withheld screen read through the CLI, as the turns a run makes for it.
///
/// After a borrow the helper is expected to be rebinding, so the same answer
/// with no application window is read again with a growing backoff before the
/// CLI is asked; without one, it is the CLI straight away.
fn withheld_screen(after_a_borrow: bool) -> String {
    let read = r#"{"ask": "GET :40001/dump_xml", "token": "dev.jevpilot.helper", "body_file": "helper/withheld.xml"}"#;
    let mut turns = vec![read.to_owned()];
    if after_a_borrow {
        for backoff in [150, 300, 450] {
            turns.push(format!(r#"{{"pause": {backoff}}}"#));
            turns.push(read.to_owned());
        }
    }
    turns.push(
        r#"{"hold": "shell am instrument -w dev.jevpilot.reader/dev.jevpilot.reader.PilotInstrumentation", "fail": "not installed"}"#
            .to_owned(),
    );
    turns.push(
        r#"{"adb": "exec-out uiautomator dump --compressed /dev/tty", "out_file": "settings.xml"}"#
            .to_owned(),
    );
    turns.join(",\n")
}

fn withheld_screens(count: usize) -> Conversation {
    let screens: Vec<String> = (0..count).map(|n| withheld_screen(n > 0)).collect();
    Conversation::parse(
        "withheld screens",
        &format!(r#"[{{"include": "attach"}}, {}]"#, screens.join(",\n")),
    )
}

/// "No application window" means two things that want opposite treatment: a
/// screen withheld from accessibility services, which will never improve, and
/// a helper still rebinding after a dump we ourselves did, which improves in
/// about 1.5s. Only the second deserves patience: the first withheld screen
/// goes to the CLI at once, the one after a borrow is waited on first.
#[test]
fn the_helper_is_given_time_after_a_borrow_and_not_otherwise() {
    let conversation = withheld_screens(2);
    let mut phone = AdbDevice::with_host(conversation.clone(), SERIAL)
        .with_helper()
        .expect("the device answers");

    phone.observe().expect("the first withheld screen");
    phone.observe().expect("the second");

    drop(phone);
    conversation.finished();
}

/// Borrowing repeatedly is still not giving up: a run that visits the same
/// withheld screen ten times pays for those ten screens and no others.
#[test]
fn many_borrows_still_do_not_end_the_helpers_use() {
    let conversation = withheld_screens(10);
    let mut phone = AdbDevice::with_host(conversation.clone(), SERIAL)
        .with_helper()
        .expect("the device answers");

    for _ in 0..10 {
        phone.observe().expect("a withheld screen");
    }

    assert!(phone.reader().uses_helper());
    assert_eq!(phone.reader().borrowed(), 10);
    drop(phone);
    conversation.finished();
}

/// A privileged reader that was started and never answered may still come up
/// later, and while its UiAutomation is alive `uiautomator dump` answers
/// `Killed`. So it is ended — client first, then a pause, then the package —
/// before the CLI is asked to read the screen it could not.
#[test]
fn a_privileged_reader_that_never_answers_is_stopped_before_the_cli_reads() {
    let polls: Vec<String> = (0..20)
        .map(|_| {
            r#"{"pause": 250}, {"ask": "GET :40002/ping", "unreachable": "Connection refused"}"#
                .to_owned()
        })
        .collect();
    let conversation = Conversation::parse(
        "a privileged reader that never answers",
        &format!(
            r#"[
              {{"include": "attach"}},
              {{"ask": "GET :40001/dump_xml", "token": "dev.jevpilot.helper", "body_file": "helper/withheld.xml"}},
              {{"hold": "shell am instrument -w dev.jevpilot.reader/dev.jevpilot.reader.PilotInstrumentation"}},
              {{"adb": "forward --list", "out": "SERIAL tcp:40001 tcp:18877\nSERIAL tcp:40002 tcp:18878\n"}},
              {},
              {{"release": true}},
              {{"pause": 400}},
              {{"adb": "shell am force-stop dev.jevpilot.reader"}},
              {{"adb": "exec-out uiautomator dump --compressed /dev/tty", "out_file": "settings.xml"}}
            ]"#,
            polls.join(",\n")
        ),
    );
    let mut phone = AdbDevice::with_host(conversation.clone(), SERIAL)
        .with_helper()
        .expect("the device answers");

    let screen = phone.observe().expect("the CLI reads it");

    assert!(screen.worth_acting_on());
    assert_eq!(phone.reader().borrowed(), 1);
    drop(phone);
    conversation.finished();
}

/// Another tool pushing its own token makes the helper refuse ours, and the
/// next gesture hears it as a 401. Reads already pushed the token again and
/// carried on; gestures gave the helper up for the rest of the run, so every
/// action after that went through the shell. Seen on a Pixel 8 Pro with a
/// command-line run and an MCP server's runs on the same device.
#[test]
fn a_refused_token_is_pushed_again_and_the_gesture_retried() {
    let conversation = Conversation::load("gesture-session-won-back");
    let mut phone = attached(&conversation);

    phone.perform(&Command::Tap(AT)).expect("the tap lands");

    assert!(phone.reader().uses_helper());
    drop(phone);
    conversation.finished();
}

/// The same session taken twice, once before a read and once before a
/// gesture, is won back for each with exactly one push.
#[test]
fn a_token_taken_between_a_read_and_a_gesture_is_won_back_for_both() {
    let conversation = Conversation::load("read-and-gesture-session-taken");
    let mut phone = attached(&conversation);

    phone.observe().expect("the helper reads the screen");
    phone.perform(&Command::Tap(AT)).expect("the tap lands");

    assert!(phone.reader().uses_helper(), "{:?}", phone.reader().why());
    drop(phone);
    conversation.finished();
}

/// A helper that is unwell is not one that forgot us: pushing a token does
/// nothing for it. The helper is given up and the gesture goes through the
/// shell.
#[test]
fn a_failure_that_is_not_a_refused_token_pushes_nothing() {
    let conversation = Conversation::load("gesture-helper-gone");
    let mut phone = attached(&conversation);

    phone.perform(&Command::Tap(AT)).expect("the shell taps");

    assert!(!phone.reader().uses_helper());
    assert!(
        phone
            .reader()
            .why()
            .is_some_and(|why| why.contains("Peer disconnected")),
        "{:?}",
        phone.reader().why()
    );
    drop(phone);
    conversation.finished();
}

/// Retried once, not for ever: when the token is refused again straight after
/// it was pushed, something else is pushing its own as fast as this run does.
/// The reason says so, and says what to do about it.
#[test]
fn a_token_refused_twice_says_how_to_recover() {
    let conversation = Conversation::load("gesture-session-contested");
    let mut phone = attached(&conversation);

    phone.perform(&Command::Tap(AT)).expect("the shell taps");

    let why = phone.reader().why().expect("a reason");
    assert!(why.contains("401"), "{why}");
    assert!(why.contains("another jev-pilot run"), "{why}");
    assert!(why.contains("stop"), "{why}");
    drop(phone);
    conversation.finished();
}

/// A token that could not be pushed at all is a different failure, and the
/// reason names it rather than the 401 that led to it.
#[test]
fn a_token_that_cannot_be_pushed_says_so() {
    let conversation = Conversation::load("gesture-token-not-pushed");
    let mut phone = attached(&conversation);

    phone.perform(&Command::Tap(AT)).expect("the shell taps");

    let why = phone.reader().why().expect("a reason");
    assert!(why.contains("device offline"), "{why}");
    drop(phone);
    conversation.finished();
}

/// The helper answers 200 with `success: false` for a gesture the app refused,
/// which says nothing about the helper. Measured on a Flutter form:
/// `ACTION_SET_TEXT` returns false and the field stays empty, while typing
/// into the same focused field through the shell fills it. So the field is
/// focused, the helper is asked, and on its refusal the field is cleared and
/// the text typed through the shell — and the helper is kept for reading.
#[test]
fn text_the_app_refuses_from_the_helper_is_typed_through_the_shell() {
    let conversation = Conversation::load("text-refused-by-the-app");
    let mut phone = attached(&conversation);

    phone
        .perform(&Command::TypeText {
            at: AT,
            text: "hello".into(),
        })
        .expect("the shell types it");

    assert!(phone.reader().uses_helper());
    drop(phone);
    conversation.finished();
}

/// The field is cleared once, before the first piece, and never between them.
#[test]
fn text_holding_percent_s_reaches_the_field_in_pieces() {
    let conversation = Conversation::load("text-with-percent-s");
    let mut phone = attached(&conversation);

    phone
        .perform(&Command::TypeText {
            at: AT,
            text: "ab%scd".into(),
        })
        .expect("the shell types it");

    drop(phone);
    conversation.finished();
}

/// A helper the device reports as ready that does not answer has been left
/// unbound by a killed process, and Android does not bind it again on its
/// own. Rebinding it once is cheaper than a whole run at 2.5s a screen; a
/// helper that still does not answer costs that one revival, and the run
/// reads through the CLI.
#[test]
fn a_helper_that_never_answers_costs_one_revival_and_then_reads_through_the_cli() {
    let conversation = Conversation::load("never-answers");
    let mut phone = attached(&conversation);

    assert!(!phone.reader().uses_helper());
    assert!(
        phone
            .reader()
            .why()
            .is_some_and(|why| why.starts_with("helper did not answer")),
        "{:?}",
        phone.reader().why()
    );
    phone.observe().expect("the CLI reads it");
    drop(phone);
    conversation.finished();
}

/// Installing the helper puts a service that can read every screen onto
/// someone's phone, so it never happens as a side effect of opening the link:
/// whatever the device lacks, the run says so and reads through the CLI. Each
/// conversation would fail on an `adb install` it does not have.
#[test]
fn opening_the_link_never_installs_anything() {
    for (name, advice) in [
        ("not-installed", "no helper"),
        ("outdated", "older helper"),
        ("not-enabled", "switched off"),
    ] {
        let conversation = Conversation::load(name);
        let mut phone = attached(&conversation);

        assert!(!phone.reader().uses_helper(), "{name}");
        assert!(
            phone.reader().why().is_some_and(|why| why.contains(advice)),
            "{name}: {:?}",
            phone.reader().why()
        );
        if name == "not-installed" {
            phone.observe().expect("the CLI reads it");
        }
        drop(phone);
        conversation.finished();
    }
}
