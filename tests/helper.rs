//! Talking to the on-device accessibility helper. Pure: nothing here touches a
//! device.

use jev_pilot::device::helper::{HelperInfo, Token};

/// What `GET /ping` answers before any token has been pushed.
const PING: &str = r#"{"success":true,"service":"PilotAccessibilityService",
    "version_code":1,"version_name":"0.1.0","protocol_version":2,"port":18877,
    "auth_required":true,"token_set":false,"authenticated":false}"#;

#[test]
fn the_ping_answer_describes_the_helper() {
    let info = HelperInfo::parse(PING).expect("a helper ping");

    assert_eq!(info.version_name(), "0.1.0");
    assert_eq!(info.protocol_version(), 2);
    assert!(!info.token_set(), "no token has been pushed yet");
    assert!(info.usable());
}

/// The loopback port is reachable by every app on the phone, so anything at
/// all can be listening on it. Reading a screen from whatever answers would
/// hand the run's decisions to an unknown program.
#[test]
fn a_reply_from_some_other_service_is_refused() {
    let impostor = r#"{"success":true,"service":"SomethingElse",
        "protocol_version":2,"version_name":"9.9.9","token_set":true}"#;

    let info = HelperInfo::parse(impostor).expect("well-formed json");
    assert!(!info.usable(), "only our own service may be read from");
}

/// A helper from a newer build can describe the screen in a shape this crate
/// does not understand. Failing the check sends the run down the CLI path,
/// which is slow and correct, rather than into a misparse.
#[test]
fn a_helper_speaking_another_protocol_is_refused() {
    let newer = PING.replace("\"protocol_version\":2", "\"protocol_version\":3");

    let info = HelperInfo::parse(&newer).expect("well-formed json");
    assert_eq!(info.protocol_version(), 3);
    assert!(!info.usable());
}

#[test]
fn a_reply_that_is_not_the_ping_shape_is_refused() {
    assert!(HelperInfo::parse("").is_none());
    assert!(HelperInfo::parse("<html>404</html>").is_none());
    assert!(HelperInfo::parse("{}").is_none());
}

/// The token is a secret that authorises reading every screen on the device.
/// It must not reach a log through the formatting that debugging adds.
#[test]
fn a_token_does_not_print_itself() {
    let token = Token::from("c0ffee".to_owned());

    assert!(!format!("{token:?}").contains("c0ffee"), "{token:?}");
}

/// Two runs on one device must not share a token: the earlier one would keep
/// working after it should have stopped.
#[test]
fn each_token_is_fresh() {
    let (first, second) = (
        Token::random().expect("urandom"),
        Token::random().expect("urandom"),
    );

    assert_eq!(first.expose().len(), 32, "128 bits, hex encoded");
    assert!(first.expose().chars().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(first.expose(), second.expose());
}

// ---------------------------------------------------------------- //
// Getting the helper onto a device
// ---------------------------------------------------------------- //

use jev_pilot::device::adb::Adb;
use jev_pilot::device::helper::{BUNDLED, Provision};

fn adb() -> Adb {
    Adb::new("SERIAL123")
}

/// The crate ships the APK it was built against, so it can say precisely
/// whether the device holds that build, an older one, or none. The constants
/// are read out of the manifest at compile time by a hand-written parser, so
/// what it produced is checked against the file it read.
#[test]
fn the_bundled_helper_matches_its_manifest() {
    const MANIFEST: &str = include_str!("../helper/service_manifest.json");

    assert_eq!(BUNDLED.package, "dev.jevpilot.helper");
    assert_eq!(BUNDLED.sha256.len(), 64, "a sha256 is 64 hex digits");
    assert!(
        MANIFEST.contains(&format!("\"version_code\": {}", BUNDLED.version_code)),
        "parsed {} out of {MANIFEST}",
        BUNDLED.version_code
    );
    assert!(
        MANIFEST.contains(BUNDLED.sha256),
        "sha256 not found in {MANIFEST}"
    );
    assert!(MANIFEST.contains(BUNDLED.version_name));
}

#[test]
fn the_installed_version_is_read_from_dumpsys() {
    let dump = "    versionCode=7 minSdk=24 targetSdk=36\n    versionName=0.2.0\n";

    assert_eq!(Adb::parse_version_code(dump), Some(7));
    assert_eq!(Adb::parse_version_code("Unable to find package"), None);
}

/// Each state needs a different action, and telling them apart wrongly either
/// reinstalls on every run or leaves an old build serving a shape this crate
/// cannot read.
#[test]
fn what_the_device_needs_is_decided_from_what_it_has() {
    let enabled =
        "com.other/.Service:dev.jevpilot.helper/dev.jevpilot.helper.PilotAccessibilityService";

    assert_eq!(Provision::assess(None, ""), Provision::NotInstalled);
    assert_eq!(
        Provision::assess(Some(BUNDLED.version_code - 1), enabled),
        Provision::Outdated {
            installed: BUNDLED.version_code - 1
        }
    );
    assert_eq!(
        Provision::assess(Some(BUNDLED.version_code), "com.other/.Service"),
        Provision::NotEnabled
    );
    assert_eq!(
        Provision::assess(Some(BUNDLED.version_code), enabled),
        Provision::Ready
    );
}

/// A device already running someone's screen reader or switch-access service
/// must keep it. Writing only our own service into the secure setting turns
/// those off, which for a person who depends on one is doing real harm.
#[test]
fn enabling_the_helper_keeps_every_other_accessibility_service() {
    let existing = "com.cyb3rko.flashdim/.service.VolumeButtonService";

    let merged = Provision::enabled_services_with_helper(existing);

    assert!(merged.starts_with(existing), "{merged}");
    assert!(merged.contains(Provision::SERVICE_COMPONENT), "{merged}");
    assert_eq!(
        merged.matches(':').count(),
        1,
        "one separator, one addition"
    );
}

/// Enabling twice must not add the component twice: the setting is a plain
/// string and the framework does not deduplicate it.
#[test]
fn enabling_an_already_enabled_helper_changes_nothing() {
    let already = Provision::enabled_services_with_helper("com.other/.S");

    assert_eq!(Provision::enabled_services_with_helper(&already), already);
}

/// An empty setting must not gain a leading separator, which the framework
/// reads as an empty component name.
#[test]
fn enabling_on_a_device_with_no_services_yields_just_the_helper() {
    assert_eq!(
        Provision::enabled_services_with_helper(""),
        Provision::SERVICE_COMPONENT
    );
    assert_eq!(
        Provision::enabled_services_with_helper("null"),
        Provision::SERVICE_COMPONENT,
        "`settings get` prints `null` for an unset key"
    );
}

/// The token is delivered by a broadcast only a sender holding
/// WRITE_SECURE_SETTINGS can make, and it is shell-quoted like any other
/// argument that crosses into the device's shell.
///
/// The two packages are handed tokens separately, each under its own action,
/// so a broadcast meant for one cannot give the other's away.
#[test]
fn each_package_is_handed_its_own_token_by_a_targeted_broadcast() {
    let token = Token::from("abc123".to_owned());
    let to_service = adb().push_token_args(&token);
    let to_reader = adb().push_token_to(jev_pilot::device::helper::READER_PACKAGE, &token);

    for (args, package) in [
        (&to_service, "dev.jevpilot.helper"),
        (&to_reader, "dev.jevpilot.reader"),
    ] {
        let parts: Vec<&str> = args.iter().map(String::as_str).collect();
        assert_eq!(&parts[2..5], &["shell", "am", "broadcast"]);
        assert!(
            parts.contains(&format!("{package}/dev.jevpilot.helper.TokenReceiver").as_str()),
            "the receiver is named, so no other app can be handed the token: {parts:?}"
        );
        assert!(
            parts.contains(&format!("{package}.SET_TOKEN").as_str()),
            "each package answers to its own action: {parts:?}"
        );
        assert!(parts.iter().any(|p| p.contains("'abc123'")), "{parts:?}");
    }
    assert_ne!(to_service, to_reader);
}

// ---------------------------------------------------------------- //
// Acting through the helper
// ---------------------------------------------------------------- //

use jev_pilot::act::{Direction, Swipe, SystemAct};
use jev_pilot::device::Command;
use jev_pilot::device::helper::Action;
use jev_pilot::snapshot::Point;

fn body_of(command: &Command) -> String {
    Action::for_command(command, (1080, 2400))
        .expect("the helper serves this command")
        .body()
        .to_owned()
}

/// Every gesture the loop can issue must have a helper form, or the device
/// would silently do nothing for the ones it does not.
#[test]
fn every_gesture_has_a_helper_form() {
    let at = Point { x: 540, y: 1200 };
    for command in [
        Command::Tap(at),
        Command::DoubleTap(at),
        Command::LongPress(at),
        Command::TypeText {
            at,
            text: "hello".into(),
        },
        Command::Scroll(Direction::Down),
        Command::SwipeFrom {
            from: at,
            direction: Swipe::Left,
        },
        Command::System(SystemAct::Back),
    ] {
        assert!(
            Action::for_command(&command, (1080, 2400)).is_some(),
            "no helper form for {command:?}"
        );
    }
}

/// What the helper serves must not differ from what the shell serves, or the
/// same command would do different things on two devices that differ only in
/// whether a helper happens to be installed. Waiting is not a gesture; Android
/// has no force-touch preview and the shell path refuses `Peek`, so the helper
/// refuses it too even though it could dispatch a long press.
#[test]
fn the_helper_serves_no_command_the_shell_refuses() {
    let at = Point { x: 540, y: 1200 };

    assert!(Action::for_command(&Command::Settle, (1080, 2400)).is_none());
    assert!(Action::for_command(&Command::Peek(at), (1080, 2400)).is_none());
    assert!(
        Action::for_command(&Command::System(SystemAct::Submit), (1080, 2400)).is_none(),
        "there is no global action for the keyboard's enter key"
    );
}

/// The accessibility service has no page either: the browser's commands are
/// left to the shell path, which refuses them.
#[test]
fn the_helper_serves_none_of_the_browser_commands() {
    use jev_pilot::act::DialogReply;
    use jev_pilot::snapshot::{NodeKey, TabKey};

    let at = Point { x: 540, y: 1200 };
    for command in [
        Command::Press {
            at,
            node: NodeKey::new("1:1"),
        },
        Command::Fill {
            at,
            node: NodeKey::new("1:1"),
            text: "hello".into(),
        },
        Command::Navigate("https://example.test/".into()),
        Command::SwitchTab(TabKey::new("tab")),
        Command::Dialog(DialogReply::Dismiss),
    ] {
        assert!(
            Action::for_command(&command, (1080, 2400)).is_none(),
            "{command:?}"
        );
    }
}

#[test]
fn a_tap_carries_the_point_it_was_given() {
    let body = body_of(&Command::Tap(Point { x: 540, y: 1200 }));

    assert!(body.contains("\"cmd\":\"tap\""), "{body}");
    assert!(body.contains("\"x\":540"), "{body}");
    assert!(body.contains("\"y\":1200"), "{body}");
}

/// The shell path refuses non-ASCII: `input text` goes through the IME's
/// key-character map, which silently produces nothing for emoji and CJK. The
/// helper sets the field's text directly, so there is nothing to refuse.
#[test]
fn text_the_shell_could_not_type_goes_through_unchanged() {
    let body = body_of(&Command::TypeText {
        at: Point { x: 1, y: 1 },
        text: "こんにちは 🎉".into(),
    });

    assert!(body.contains("\"cmd\":\"type\""), "{body}");
    assert!(body.contains("こんにちは 🎉"), "{body}");
}

/// A quote or a backslash in a label must not end the JSON string early.
#[test]
fn text_with_json_punctuation_is_escaped() {
    let body = body_of(&Command::TypeText {
        at: Point { x: 1, y: 1 },
        text: r#"say "hi" \ bye"#.into(),
    });

    assert!(body.contains(r#"\"hi\""#), "{body}");
    assert!(
        serde_json::from_str::<serde_json::Value>(&body).is_ok(),
        "{body}"
    );
}

/// A scroll is a swipe the device computes from its own size, and it must stay
/// off the edges, where the system reads a drag as a navigation gesture.
#[test]
fn scrolling_stays_off_the_screen_edges() {
    let (width, height) = (1080, 2400);
    let body = body_of(&Command::Scroll(Direction::Down));
    let json: serde_json::Value = serde_json::from_str(&body).expect("json");

    assert_eq!(json["cmd"], "swipe");
    for key in ["y1", "y2"] {
        let edge = json[key].as_i64().expect(key);
        assert!(edge > 0 && edge < i64::from(height), "{key} = {edge}");
    }
    assert!(
        json["y1"].as_i64() > json["y2"].as_i64(),
        "scrolling down drags the content upward: {body}"
    );
    assert!(json["x1"].as_i64().expect("x1") < i64::from(width));
}

/// The system gestures map to the helper's own global actions rather than to
/// key events, which is what lets them work under gesture navigation where
/// KEYCODE_APP_SWITCH is not bound to anything.
#[test]
fn system_gestures_use_the_helpers_global_actions() {
    for (act, expected) in [
        (SystemAct::Back, "back"),
        (SystemAct::Home, "home"),
        (SystemAct::AppSwitcher, "recents"),
    ] {
        let body = body_of(&Command::System(act));
        assert!(body.contains("\"cmd\":\"global\""), "{body}");
        assert!(
            body.contains(expected),
            "{act:?} should map to {expected}: {body}"
        );
    }
}

// ---------------------------------------------------------------- //
// The privileged reader
// ---------------------------------------------------------------- //

use jev_pilot::device::helper::{DEEP_PORT, DEEP_READER, READER_PACKAGE};

/// `UiAutomation` is refused no window, where an accessibility service is
/// refused several. It costs a process to hold open, so it is started only
/// when a screen turns out to need it.
#[test]
fn the_privileged_reader_is_told_apart_from_the_service() {
    let deep = r#"{"success":true,"service":"PilotInstrumentation","protocol_version":2,
        "version_name":"0.1.0","token_set":true}"#;
    let service = r#"{"success":true,"service":"PilotAccessibilityService","protocol_version":2,
        "version_name":"0.1.0","token_set":true}"#;

    assert!(HelperInfo::parse(deep).expect("json").is_privileged());
    assert!(!HelperInfo::parse(service).expect("json").is_privileged());
    assert!(
        HelperInfo::parse(deep).expect("json").usable(),
        "still ours, still our protocol"
    );
}

/// `am instrument` must be given `-w`. Without it the platform never builds
/// the UiAutomation connection and `getUiAutomation` hands back null, which
/// was learned by watching it do exactly that.
#[test]
fn the_privileged_reader_is_started_with_the_flag_that_makes_it_work() {
    let args = adb().instrument_args();
    let parts: Vec<&str> = args.iter().map(String::as_str).collect();

    assert_eq!(&parts[2..5], &["shell", "am", "instrument"]);
    assert!(
        parts.contains(&"-w"),
        "without -w there is no UiAutomation: {parts:?}"
    );
    assert!(parts.contains(&DEEP_READER), "{parts:?}");
}

/// Killing the adb child on this side leaves the instrumentation running on
/// the device — measured — so stopping it has to be asked of the device.
///
/// By package, not by class: an app process is named after its package, so
/// matching on `PilotInstrumentation` found nothing and left the reader
/// running after every run. Stopping the whole package is safe precisely
/// because the reader has one of its own, with no accessibility service in it.
#[test]
fn the_privileged_reader_is_stopped_by_its_own_package() {
    let args = adb().stop_instrument_args();
    let parts: Vec<&str> = args.iter().map(String::as_str).collect();

    assert_eq!(&parts[2..5], &["shell", "am", "force-stop"]);
    assert_eq!(parts.last(), Some(&READER_PACKAGE));
    assert_ne!(
        parts.last(),
        Some(&jev_pilot::device::helper::PACKAGE),
        "stopping the reader must never stop the service"
    );
}

#[test]
fn the_two_readers_listen_on_different_ports() {
    assert_ne!(DEEP_PORT, jev_pilot::device::helper::DEVICE_PORT);
}

/// A service that is enabled but not bound is the state a killed process
/// leaves behind, and Android does not rebind it on its own. Removing the
/// component from the setting and putting it back is what makes the system
/// bind it again; the setting ends up exactly as it started, so this is a
/// repair rather than a change.
#[test]
fn reviving_the_service_leaves_the_setting_as_it_found_it() {
    let before = "com.other/.S:dev.jevpilot.helper/dev.jevpilot.helper.PilotAccessibilityService";

    let (without, with) = Provision::revival_of(before);

    assert_eq!(without, "com.other/.S", "ours removed, everyone else kept");
    assert_eq!(with, before, "and put back exactly as it was");
}

/// On a device where ours is the only one, the setting has to pass through a
/// value the framework reads as empty rather than a stray separator.
#[test]
fn reviving_the_only_service_does_not_leave_a_stray_separator() {
    let (without, with) = Provision::revival_of(Provision::SERVICE_COMPONENT);

    assert_eq!(without, "null");
    assert_eq!(with, Provision::SERVICE_COMPONENT);
}

/// The helper answers 200 with `success: false` for a gesture the app refused,
/// which is a different thing from the helper being gone and wants different
/// handling: the reader is fine, this one action is not supported here.
///
/// Measured on a Flutter form: `ACTION_SET_TEXT` returns false and the field
/// stays empty, while typing into the same focused field through the shell
/// fills it. Reading that refusal as a lost helper abandoned a working reader
/// for the rest of the run, and reading it as success left a form the run
/// believed it had filled.
#[test]
fn a_refused_gesture_is_told_apart_from_a_performed_one() {
    assert!(Action::was_performed(r#"{"success":true}"#));
    assert!(!Action::was_performed(r#"{"success":false}"#));
    assert!(
        !Action::was_performed(r#"{"success":false,"error":"Invalid coordinates"}"#),
        "a reason does not make it a success"
    );
    assert!(
        !Action::was_performed("not json at all"),
        "an answer that cannot be read is not a performed gesture"
    );
}

/// Android writes a component whose class shares its package in the short
/// form, `package/.Class`, and a device enabled through Settings holds it that
/// way. Measured on a Pixel 8 Pro: the helper enabled as
/// `dev.jevpilot.helper/.PilotAccessibilityService`, and every run reporting
/// it switched off and reading screens through `uiautomator dump` instead, at
/// about 3s a read.
#[test]
fn a_helper_enabled_under_its_short_name_is_enabled() {
    use jev_pilot::device::helper::{BUNDLED, Provision};

    let short = "dev.jevpilot.helper/.PilotAccessibilityService:com.cyb3rko.flashdim/.service.VolumeButtonService";

    assert_eq!(
        Provision::assess(Some(BUNDLED.version_code), short),
        Provision::Ready
    );
    assert_eq!(
        Provision::enabled_services_with_helper(short),
        short,
        "already there, so nothing is added"
    );
    let (without, _) = Provision::revival_of(short);
    assert_eq!(without, "com.cyb3rko.flashdim/.service.VolumeButtonService");
}

use jev_pilot::device::helper::{HelperFailure, with_session_reclaimed};

/// Another tool pushing its own token makes the helper refuse ours, and the
/// next gesture hears it as a 401. Reads already pushed the token again and
/// carried on; gestures gave the helper up for the rest of the run, so every
/// action after that went through the shell. Seen on a Pixel 8 Pro with a
/// command-line run and an MCP server's runs on the same device.
#[test]
fn a_refused_token_is_pushed_again_and_the_gesture_retried() {
    let mut answers = vec![Ok(true), Err(HelperFailure::RefusedToken)];
    let mut pushed = 0;

    let done = with_session_reclaimed(
        || answers.pop().expect("asked at most twice"),
        || {
            pushed += 1;
            Ok::<(), String>(())
        },
    );

    assert_eq!(done, Ok(true));
    assert_eq!(pushed, 1);
}

/// A helper that is unwell is not one that forgot us: pushing a token does
/// nothing for it, and the failure is passed on as it came.
#[test]
fn a_failure_that_is_not_a_refused_token_pushes_nothing() {
    let mut pushed = 0;
    let gone = HelperFailure::Lost("io: Peer disconnected".into());

    let done = with_session_reclaimed(
        || Err::<bool, _>(gone.clone()),
        || {
            pushed += 1;
            Ok::<(), String>(())
        },
    );

    assert_eq!(done, Err(gone));
    assert_eq!(pushed, 0);
}

/// Retried once, not for ever: when the token is refused again straight after
/// it was pushed, something else is pushing its own as fast as this run does.
/// The reason says so, and says what to do about it.
#[test]
fn a_token_refused_twice_says_how_to_recover() {
    let mut pushed = 0;

    let Err(HelperFailure::SessionLost(why)) = with_session_reclaimed(
        || Err::<bool, _>(HelperFailure::RefusedToken),
        || {
            pushed += 1;
            Ok::<(), String>(())
        },
    ) else {
        panic!("a token refused twice is a lost session");
    };

    assert_eq!(pushed, 1, "pushed once, not in a loop");
    assert!(why.contains("401"), "{why}");
    assert!(why.contains("another jev-pilot run"), "{why}");
    assert!(why.contains("stop"), "{why}");
}

/// A token that could not be pushed at all is a different failure, and the
/// reason names it rather than the 401 that led to it.
#[test]
fn a_token_that_cannot_be_pushed_says_so() {
    let Err(HelperFailure::SessionLost(why)) = with_session_reclaimed(
        || Err::<bool, _>(HelperFailure::RefusedToken),
        || Err("adb: device offline".to_owned()),
    ) else {
        panic!("no token, no gesture");
    };

    assert!(why.contains("device offline"), "{why}");
}
