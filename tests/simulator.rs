//! Reading and driving an iOS Simulator, played against a scripted Mac. Pure:
//! nothing here runs a program, and no wait is spent.

#![cfg(feature = "ios")]

use jev_pilot::act::{Direction, Swipe, SystemAct};
use jev_pilot::device::loopback::{Method, Reply, Request, Unreachable};
use jev_pilot::device::simulator::{self, Mac, Simulator, SimulatorDevice, SimulatorError};
use jev_pilot::device::{Command, Device as _, Performed};
use jev_pilot::snapshot::Point;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

const ID: &str = "88D6B6ED-EBA6-4BE7-8492-281C193F3045";

const BOOTED: &str = r#"{"devices": {
  "com.apple.CoreSimulator.SimRuntime.iOS-18-6": [
    {"udid": "88D6B6ED-EBA6-4BE7-8492-281C193F3045", "state": "Booted", "name": "iPhone 16"},
    {"udid": "00000000-EBA6-4BE7-8492-281C193F3045", "state": "Shutdown", "name": "iPhone 15"}
  ],
  "com.apple.CoreSimulator.SimRuntime.watchOS-11-5": [
    {"udid": "11111111-EBA6-4BE7-8492-281C193F3045", "state": "Booted", "name": "Apple Watch"}
  ]
}}"#;

const APPS: &str = r#"{
    "com.apple.Preferences" =     {
        CFBundleIdentifier = "com.apple.Preferences";
    };
    "dev.jevpilot.signin" =     {
        CFBundleIdentifier = "dev.jevpilot.signin";
    };
}"#;

/// A Mac with Xcode and one Simulator, that remembers what it was asked.
#[derive(Debug, Default)]
struct Script {
    did: RefCell<Vec<String>>,
    files: RefCell<BTreeMap<PathBuf, String>>,
    /// The key the runner that is up was started with.
    up: RefCell<Option<(String, String)>>,
    /// A program whose line contains this fails.
    fails: RefCell<Option<&'static str>>,
    no_log_files: Cell<bool>,
    deleted: Cell<bool>,
    /// How many times looking for the log files fails before it works.
    stumbles: Cell<u32>,
    /// Xcode ends at once instead of starting the runner.
    stillborn: Cell<bool>,
    /// Something that is not the runner has its port.
    stranger: Cell<bool>,
    screen: RefCell<String>,
    answer: RefCell<String>,
}

#[derive(Debug, Clone)]
struct Scripted(Rc<Script>);

impl Scripted {
    fn new() -> Self {
        let script = Script::default();
        *script.screen.borrow_mut() = std::fs::read_to_string("tests/fixtures/ios/sign-in.xml")
            .expect("the fixture is there");
        r#"{"success":true,"reason":""}"#.clone_into(&mut script.answer.borrow_mut());
        Self(Rc::new(script))
    }

    fn open(&self) -> Result<SimulatorDevice<Self>, SimulatorError> {
        SimulatorDevice::on(self.clone(), ID)
    }

    /// What was done since the last time this was asked.
    fn did(&self) -> Vec<String> {
        self.0.did.take()
    }
}

impl Mac for Scripted {
    type Lock = ();

    fn run(&self, program: &str, args: &[&str]) -> Result<String, SimulatorError> {
        let line = format!("{program} {}", args.join(" "));
        self.0.did.borrow_mut().push(line.clone());
        if self
            .0
            .fails
            .borrow()
            .is_some_and(|part| line.contains(part))
        {
            return Err(SimulatorError::Program {
                program: program.into(),
                said: "it did not work".into(),
            });
        }
        if line.contains("-delete") && self.0.stumbles.get() > 0 {
            self.0.stumbles.set(self.0.stumbles.get() - 1);
            // Files went from under find, which fails for that alone.
            assert!(
                line.ends_with("; true") || line.contains("; true "),
                "{line}"
            );
            return Ok(String::new());
        }
        Ok(match () {
            () if line.contains("list devices") => BOOTED.to_owned(),
            () if line.contains("listapps") => APPS.to_owned(),
            () if line.contains("-version") => "Xcode 27.3\nBuild version 27C47\n".to_owned(),
            // What is deleted is printed once, so it must not be lost.
            () if line.contains("-delete")
                && !self.0.no_log_files.get()
                && !self.0.deleted.replace(true) =>
            {
                "/r/StandardOutputAndStandardError.txt\n/r/Session-JevPilotRunner.log\n".to_owned()
            }
            () => String::new(),
        })
    }

    fn start(&self, args: &[&str], env: &[(&str, &str)]) -> Result<(), SimulatorError> {
        self.0.did.borrow_mut().push(format!("start {}", args[0]));
        self.0.deleted.set(false);
        if self.0.stillborn.get() {
            self.0.files.borrow_mut().insert(
                PathBuf::from(args[3]),
                "it is not booted\njev-pilot: ended\n".to_owned(),
            );
            return Ok(());
        }
        let of = |name: &str| {
            env.iter()
                .find(|(known, _)| *known == name)
                .map(|(_, value)| (*value).to_owned())
                .expect("the runner is told")
        };
        assert_eq!(of("TEST_RUNNER_JEV_PORT"), "47311");
        *self.0.up.borrow_mut() = Some((of("TEST_RUNNER_JEV_TOKEN"), of("TEST_RUNNER_JEV_KEY")));
        Ok(())
    }

    fn ask(&self, request: &Request<'_>) -> Result<Reply, Unreachable> {
        let path = request
            .url
            .strip_prefix("http://127.0.0.1:47311")
            .expect("loopback, on the port it was given");
        if path != "/ping" {
            let method = if request.method == Method::Get {
                "GET"
            } else {
                "POST"
            };
            self.0.did.borrow_mut().push(format!(
                "{method} {path} {}",
                request.body.unwrap_or_default()
            ));
        }
        if self.0.stranger.get() {
            assert_eq!(path, "/ping", "a stranger is asked nothing else");
            assert_eq!(request.token, None, "nor handed the token");
            return Ok(Reply {
                status: 200,
                body: "hello".to_owned(),
            });
        }
        let up = self.0.up.borrow().clone();
        let Some((token, key)) = up else {
            return Err(Unreachable("connection refused".into()));
        };
        if path != "/ping" && request.token != Some(&token) {
            return Ok(Reply {
                status: 401,
                body: "unauthorized".into(),
            });
        }
        let body = match path {
            "/ping" => {
                assert_eq!(request.token, None, "a ping shows nobody the token");
                format!(r#"{{"runner":"dev.jevpilot.runner","key":"{key}","simulator":"{ID}"}}"#)
            }
            "/screen" => self.0.screen.borrow().clone(),
            "/quit" => {
                *self.0.up.borrow_mut() = None;
                String::new()
            }
            _ => self.0.answer.borrow().clone(),
        };
        Ok(Reply { status: 200, body })
    }

    fn pause(&self, _: Duration) {}

    fn free_port(&self) -> Result<u16, SimulatorError> {
        Ok(47311)
    }

    fn folder(&self) -> Result<PathBuf, SimulatorError> {
        Ok(PathBuf::from("/cache"))
    }

    fn lock(&self, _: &Path) -> Result<(), SimulatorError> {
        Ok(())
    }

    fn read(&self, path: &Path) -> Option<String> {
        self.0.files.borrow().get(path).cloned()
    }

    fn write(&self, path: &Path, contents: &str) -> Result<(), SimulatorError> {
        self.0
            .files
            .borrow_mut()
            .insert(path.to_owned(), contents.to_owned());
        Ok(())
    }

    fn remove(&self, path: &Path) {
        self.0
            .files
            .borrow_mut()
            .retain(|file, _| !file.starts_with(path));
    }
}

fn position(did: &[String], part: &str) -> usize {
    did.iter()
        .position(|line| line.contains(part))
        .unwrap_or_else(|| panic!("{part} is not in {did:#?}"))
}

#[test]
fn only_booted_ios_simulators_are_listed() {
    assert_eq!(
        simulator::booted(&Scripted::new()).expect("simctl answers"),
        [Simulator {
            id: ID.into(),
            name: "iPhone 16".into()
        }]
    );
}

/// Typed text reaches two logs of XCTest's own in plain words, so both are
/// shut before the runner has been asked to do anything.
#[test]
fn the_first_use_builds_the_runner_and_keeps_typed_text_out_of_the_logs() {
    let mac = Scripted::new();

    mac.open().expect("it starts");

    let did = mac.did();
    let order = [
        "build-for-testing",
        "log config --subsystem com.apple.dt.xctest --mode level:off,persist:off",
        "start",
        "-delete",
        "POST /action",
    ]
    .map(|part| position(&did, part));
    assert!(order.is_sorted(), "{did:#?}");
    assert!(did[order[4]].contains("dev.jevpilot.signin"), "{did:#?}");
}

#[test]
fn a_runner_that_is_up_is_used_again() {
    let mac = Scripted::new();
    mac.open().expect("it starts");
    mac.did();

    mac.open().expect("it is up");

    let did = mac.did();
    assert!(
        !did.iter().any(|line| line.contains("xcodebuild")),
        "{did:#?}"
    );
    assert!(
        !did.iter().any(|line| line.starts_with("start")),
        "{did:#?}"
    );
}

#[test]
fn a_runner_built_once_is_not_built_again() {
    let mac = Scripted::new();
    mac.open().expect("it starts");
    *mac.0.up.borrow_mut() = None;
    mac.did();

    mac.open().expect("it starts again");

    let did = mac.did();
    assert!(
        !did.iter().any(|line| line.contains("build-for-testing")),
        "{did:#?}"
    );
    position(&did, "start");
}

/// Xcode goes on waiting for a runner that is ended under it, so it is ended
/// as well, and only the one for this Simulator.
#[test]
fn a_runner_that_does_not_answer_is_ended_with_its_xcodebuild() {
    let mac = Scripted::new();

    mac.open().expect("it starts");

    let did = mac.did();
    let ended = position(&did, "pkill");
    assert!(did[ended].contains("jev-pilot-runner"), "{did:#?}");
    assert!(did[ended].contains(ID), "{did:#?}");
    let ended = position(&did, "test-without-building");
    assert!(did[ended].contains(&format!("id={ID}")), "{did:#?}");
    assert!(ended < position(&did, "start"), "{did:#?}");
}

#[test]
fn nothing_is_started_when_the_typed_text_would_be_logged() {
    let mac = Scripted::new();
    *mac.0.fails.borrow_mut() = Some("log config");

    mac.open().expect_err("it would be logged");

    assert!(!mac.did().iter().any(|line| line.starts_with("start")));
}

#[test]
fn a_runner_whose_log_files_are_not_found_is_sent_away() {
    let mac = Scripted::new();
    mac.0.no_log_files.set(true);

    let error = mac.open().expect_err("typed text would be kept");

    assert!(matches!(error, SimulatorError::Logged), "{error:?}");
    assert!(mac.0.up.borrow().is_none());
}

#[test]
fn a_screen_is_read_and_its_fields_are_marked() {
    let mut device = Scripted::new().open().expect("it starts");

    let screen = device.observe().expect("it reads");

    assert_eq!(screen.app(), Some("dev.jevpilot.signin"));
    let (password, _) = screen.refs().nth(1).expect("the password");
    assert!(screen.is_protected(password).expect("fresh"));
    assert_eq!(device.platform().name(), "iOS");
    assert_eq!(
        device.home_screen_app().as_deref(),
        Some("com.apple.springboard")
    );
}

/// A question can wait longer for its answer than the runner stays up.
#[test]
fn a_runner_that_has_gone_is_started_again_to_read_a_screen() {
    let mac = Scripted::new();
    let mut device = mac.open().expect("it starts");
    *mac.0.up.borrow_mut() = None;

    device.observe().expect("it comes back");
}

#[test]
fn gestures_are_sent_to_the_runner() {
    let at = Point { x: 10, y: 20 };
    for (command, sent) in [
        (Command::Tap(at), r#"{"cmd":"tap","x":10,"y":20}"#),
        (
            Command::DoubleTap(at),
            r#"{"cmd":"double_tap","x":10,"y":20}"#,
        ),
        (
            Command::LongPress(at),
            r#"{"cmd":"long_press","x":10,"y":20}"#,
        ),
        (Command::Peek(at), r#"{"cmd":"long_press","x":10,"y":20}"#),
        (
            Command::TypeText {
                at,
                text: "a \"b\" %s".into(),
            },
            r#"{"cmd":"type","text":"a \"b\" %s","x":10,"y":20}"#,
        ),
        (
            Command::Scroll(Direction::Down),
            r#"{"cmd":"scroll","direction":"down"}"#,
        ),
        (
            Command::SwipeFrom {
                from: at,
                direction: Swipe::Left,
            },
            r#"{"cmd":"swipe","direction":"left","x":10,"y":20}"#,
        ),
        (Command::System(SystemAct::Home), r#"{"cmd":"home"}"#),
        (
            Command::System(SystemAct::AppSwitcher),
            r#"{"cmd":"app_switcher"}"#,
        ),
        (Command::System(SystemAct::Submit), r#"{"cmd":"submit"}"#),
        (
            Command::Launch("dev.jevpilot.signin".into()),
            r#"{"app":"dev.jevpilot.signin","cmd":"launch"}"#,
        ),
    ] {
        let mac = Scripted::new();
        let mut device = mac.open().expect("it starts");
        mac.did();

        assert_eq!(
            device.perform(&command).expect("it is carried out"),
            Performed::Done
        );

        let did = mac.did();
        let body = did
            .last()
            .and_then(|line| line.strip_prefix("POST /action "))
            .expect("sent");
        let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).expect("JSON");
        assert_eq!(json(body), json(sent));
    }
}

#[test]
fn what_a_simulator_cannot_do_is_refused_by_name() {
    let mut device = Scripted::new().open().expect("it starts");

    for command in [
        Command::System(SystemAct::Back),
        Command::Navigate("https://example.com".into()),
    ] {
        let error = device
            .perform(&command)
            .expect_err("there is no such thing");
        assert!(
            matches!(error, SimulatorError::Unsupported { .. }),
            "{error:?}"
        );
    }
}

/// An app that is not there would hold XCTest up for a minute.
#[test]
fn an_app_that_is_not_installed_is_not_waited_for() {
    let mac = Scripted::new();
    let mut device = mac.open().expect("it starts");
    *mac.0.fails.borrow_mut() = Some("get_app_container");
    mac.did();

    let error = device
        .perform(&Command::Launch("no.such.app".into()))
        .expect_err("not there");

    assert!(error.to_string().contains("no.such.app"), "{error}");
    assert!(!mac.did().iter().any(|line| line.contains("POST")));
}

/// XCTest's account of a failure may quote what was typed.
#[test]
fn typing_that_fails_never_repeats_the_words() {
    let mac = Scripted::new();
    let mut device = mac.open().expect("it starts");
    r#"{"success":false,"reason":"could not type hunter2"}"#
        .clone_into(&mut mac.0.answer.borrow_mut());
    let at = Point { x: 1, y: 2 };

    let typed = device
        .perform(&Command::TypeText {
            at,
            text: "hunter2".into(),
        })
        .expect("an outcome");
    let tapped = device.perform(&Command::Tap(at)).expect("an outcome");

    assert!(!typed.was_made());
    assert!(!format!("{typed:?}").contains("hunter2"));
    assert_eq!(tapped.said(), Some("could not type hunter2"));
}

/// The answer to a question can take longer than the runner stays up, and the
/// gesture is the first thing asked of it then.
#[test]
fn a_runner_that_has_gone_is_started_again_to_make_a_gesture() {
    let mac = Scripted::new();
    let mut device = mac.open().expect("it starts");
    *mac.0.up.borrow_mut() = None;

    let tapped = device
        .perform(&Command::Tap(Point { x: 1, y: 2 }))
        .expect("it comes back");

    assert_eq!(tapped, Performed::Done);
}

/// Another command may have started a new one, with a token of its own.
#[test]
fn a_runner_started_by_another_command_is_found() {
    let mac = Scripted::new();
    let mut first = mac.open().expect("it starts");
    *mac.0.up.borrow_mut() = None;
    mac.open().expect("it starts again");

    first.observe().expect("the new one answers");
    first
        .perform(&Command::Tap(Point { x: 1, y: 2 }))
        .expect("and is driven");
}

/// Xcode moves files about while the runner comes up.
#[test]
fn looking_for_the_log_files_is_tried_again() {
    let mac = Scripted::new();
    mac.0.stumbles.set(3);

    mac.open().expect("it gets there");
}

/// Left up, it would go on writing what is typed to files nobody deletes.
#[test]
fn a_start_that_fails_leaves_nothing_behind() {
    let mac = Scripted::new();
    mac.0.stumbles.set(u32::MAX);

    mac.open().expect_err("the files are never found");

    let did = mac.did();
    let ended = did.iter().rposition(|line| line.contains("pkill"));
    let started = position(&did, "start ");
    assert!(ended.is_some_and(|ended| ended > started), "{did:#?}");
    let swept = did.iter().rposition(|line| line.contains("rm -rf"));
    assert!(swept > ended, "{did:#?}");
}

#[test]
fn an_xcode_that_gives_up_is_not_waited_for() {
    let mac = Scripted::new();
    mac.0.stillborn.set(true);

    let error = mac.open().expect_err("there is no runner");

    assert!(error.to_string().contains("it is not booted"), "{error}");
    assert!(!error.to_string().contains("ended"), "{error}");
}

/// A port is used again by whatever asks for one next.
#[test]
fn a_stranger_on_the_old_port_is_shown_no_token_and_told_nothing() {
    let mac = Scripted::new();
    mac.open().expect("it starts");
    mac.0.stranger.set(true);

    mac.open().expect_err("the runner never answers");
}

#[test]
fn an_id_in_lower_case_is_the_same_simulator() {
    let device = SimulatorDevice::on(Scripted::new(), &ID.to_lowercase()).expect("it starts");

    assert_eq!(device.id(), ID);
}

/// The run would go on with whatever screen was there.
#[test]
fn an_app_that_will_not_open_is_an_error() {
    let mac = Scripted::new();
    let mut device = mac.open().expect("it starts");
    r#"{"success":false,"reason":"it crashed"}"#.clone_into(&mut mac.0.answer.borrow_mut());

    let error = device
        .perform(&Command::Launch("dev.jevpilot.signin".into()))
        .expect_err("it did not open");

    assert!(error.to_string().contains("it crashed"), "{error}");
}
