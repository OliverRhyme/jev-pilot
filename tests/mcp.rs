//! Speaking MCP. Pure: nothing here touches a device.
#![cfg(feature = "mcp")]
use jev_pilot::desk::{Attendant, Closing, Desk};
use jev_pilot::mcp::Sessions;

/// The command line a look (`observe`, `devices`, `helper`) runs, or what
/// it is refused with.
fn invocation(tool: &str, arguments: &serde_json::Value) -> Result<Vec<String>, String> {
    use jev_pilot::mcp::{DevicesArgs, HelperArgs, ObserveArgs};
    let arguments = arguments.clone();
    let call = match tool {
        "observe" => serde_json::from_value::<ObserveArgs>(arguments)
            .expect("arguments the schema accepts")
            .invocation(),
        "devices" => serde_json::from_value::<DevicesArgs>(arguments)
            .expect("arguments the schema accepts")
            .invocation(),
        "helper" => serde_json::from_value::<HelperArgs>(arguments)
            .expect("arguments the schema accepts")
            .invocation(),
        other => panic!("{other} is not a look"),
    };
    call.map(|call| call.to_args().expect("a look has a command line"))
        .map_err(|error| error.to_string())
}

/// What a `start_run` call asks for, as the request the run is started with.
fn start(
    arguments: serde_json::Value,
) -> Result<jev_pilot::cli::RunRequest, jev_pilot::cli::CliError> {
    serde_json::from_value::<jev_pilot::mcp::StartArgs>(arguments)
        .expect("arguments the schema accepts")
        .request()
}

/// Every tool runs the command line rather than driving the loop in this
/// process, so a server cannot drift from the thing it is a face for. What is
/// worth testing without a device is that it builds the right invocation.
#[test]
fn observing_runs_the_command_line_that_observes() {
    assert_eq!(
        invocation("observe", &serde_json::json!({})),
        Ok(vec!["observe".to_owned()]),
    );
    assert_eq!(
        invocation("observe", &serde_json::json!({"device": "abc123"})),
        Ok(vec![
            "observe".to_owned(),
            "--device".to_owned(),
            "abc123".to_owned(),
        ]),
    );
}

/// A subcommand is only recognised as the first word, so the line the server
/// builds for a device must still read as that subcommand.
#[test]
fn observing_a_named_device_parses_as_the_observe_command() {
    let line = invocation("observe", &serde_json::json!({"device": "abc123"}))
        .expect("observe builds a line");
    let parsed = jev_pilot::cli::parse(line);
    assert!(
        matches!(parsed, Ok(jev_pilot::cli::Invocation::Observe { .. })),
        "got {parsed:?}"
    );
}

/// The desk a run reports to goes in among the options, so the goal after `--`
/// is still the only goal and the run does not exit at once.
#[test]
fn a_run_line_with_its_desk_parses_as_one_goal() {
    let mut request = start(serde_json::json!({
        "device": "abc123", "goal": "Show the next slide", "steps": 3
    }))
    .expect("startable");
    request.desk = Some("/tmp/desk".into());
    match jev_pilot::cli::parse(request.to_args()) {
        Ok(jev_pilot::cli::Invocation::Run(jev_pilot::cli::RunRequest {
            goal,
            desk,
            device,
            ..
        })) => {
            assert_eq!(&*goal, "Show the next slide");
            assert_eq!(desk.as_deref(), Some(std::path::Path::new("/tmp/desk")));
            assert_eq!(device.as_deref(), Some("abc123"));
        }
        other => panic!("expected one run, got {other:?}"),
    }
}

/// The helper is reported on by default and installed only when asked, because
/// installing puts an app on somebody's phone.
#[test]
fn the_helper_is_only_installed_when_asked() {
    assert_eq!(
        invocation("helper", &serde_json::json!({})),
        Ok(vec!["helper".to_owned()]),
    );
    assert_eq!(
        invocation("helper", &serde_json::json!({"install": true})),
        Ok(vec!["helper".to_owned(), "install".to_owned()]),
    );
}

/// A goal, the app it is about, what must hold at the end, and the words to
/// type — each becoming the field of the request the command line has for it.
#[test]
fn a_run_is_started_with_the_flags_the_command_line_already_has() {
    let request = start(serde_json::json!({
        "goal": "send fifty pesos",
        "app": "com.example.wallet",
        "accept": ["A receipt is on screen"],
        "text": { "amount": "50" },
        "steps": 40,
        "floor": 0.35,
    }))
    .expect("a run is startable");

    assert_eq!(&*request.goal, "send fifty pesos");
    assert_eq!(request.app.as_deref(), Some("com.example.wallet"));
    assert_eq!(request.accept, ["A receipt is on screen"]);
    assert_eq!(request.texts, [("amount".into(), "50".into())]);
    assert_eq!(request.steps, 40);
    assert!((request.floor.get() - 0.35).abs() < f64::EPSILON);
}

/// A run with no goal is not a run: the arguments are not even read.
#[test]
fn a_run_without_a_goal_is_refused() {
    assert!(serde_json::from_value::<jev_pilot::mcp::StartArgs>(serde_json::json!({})).is_err());
}

/// An answer becomes the file the desk already reads, because that is the seam
/// a run has always escalated through: a person at a terminal and a model over
/// MCP write the same thing.
#[test]
fn an_answer_becomes_what_the_desk_already_reads() {
    let wrote =
        |arguments: serde_json::Value| jev_pilot::mcp::answer_from(&arguments).expect("an answer");

    assert_eq!(
        wrote(serde_json::json!({"operation": "tap", "target": 3})),
        serde_json::json!({"operation": "tap", "target": 3}),
    );
    assert_eq!(
        wrote(serde_json::json!({"operation": "stop"})),
        serde_json::json!({"operation": "stop"}),
    );
    // Words, when what it asked for was words rather than an action.
    assert_eq!(
        wrote(serde_json::json!({"text": "0150002954"})),
        serde_json::json!({"text": "0150002954"}),
    );
}

/// An answer that says nothing is not an answer, and writing it would let a
/// run act on an empty file.
#[test]
fn an_empty_answer_is_refused() {
    assert_eq!(jev_pilot::mcp::answer_from(&serde_json::json!({})), None);
}

/// A run is named by the device it drives, because that is what it is. Two
/// runs on one phone are two processes taking turns at the same screen, and an
/// identifier of their own would make that look like an ordinary thing to ask
/// for.
#[test]
fn a_run_is_named_by_the_device_it_drives() {
    use jev_pilot::mcp::which_run;

    // One run in flight, and nothing to say about which: there is only one.
    assert_eq!(which_run(None, &["abc123"]), Ok("abc123".to_owned()));
    assert_eq!(
        which_run(Some("abc123"), &["abc123"]),
        Ok("abc123".to_owned())
    );

    // Two devices, two runs. Now it matters which.
    let torn = which_run(None, &["abc123", "def456"]).expect_err("ambiguous");
    assert!(
        torn.contains("abc123") && torn.contains("def456"),
        "got {torn}"
    );

    // Nothing running at all.
    assert!(which_run(None, &[]).is_err());
    assert!(which_run(Some("abc123"), &["def456"]).is_err());
}

/// A run that has finished is not still driving anything, so the device is
/// free. Otherwise one completed run would block that phone for the rest of
/// the conversation.
#[test]
fn a_finished_run_leaves_the_device_free() {
    let mut sessions = finished_with("abc123");

    assert_eq!(sessions.still_running(), Vec::<String>::new());
}

/// A conversation that ends takes its runs with it. Left going, a run carries
/// on tapping at somebody's phone with nothing watching it and nothing able to
/// answer it.
#[test]
fn ending_the_conversation_ends_the_runs_it_started() {
    let child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .expect("a child that keeps going");
    let id = child.id();
    {
        let mut sessions = Sessions::default();
        sessions.remember("abc123".to_owned(), scratch_desk("conversation"), child);
        assert_eq!(sessions.still_running(), ["abc123"]);
    }

    // Reaped by the drop, so the pid is no longer a live `sleep`.
    let alive = std::process::Command::new("ps")
        .args(["-p", &id.to_string(), "-o", "comm="])
        .output()
        .expect("ps runs");
    let named = String::from_utf8_lossy(&alive.stdout);
    assert!(!named.contains("sleep"), "left running: {named}");
}

/// A session holding one run that has ended, as a conversation has afterwards.
fn finished_with(device: &str) -> Sessions {
    let mut sessions = Sessions::default();
    let mut child = std::process::Command::new("true")
        .spawn()
        .expect("a child that exits at once");
    // Waited for here, so the test is about a run that has definitely ended
    // rather than about how quickly `true` gets round to it.
    child.wait().expect("it exits");
    sessions.remember(device.to_owned(), scratch_desk(device), child);
    sessions
}

/// A desk of a test's own, made fresh: ending a run clears its desk, and the
/// system's temporary directory is shared with everything else on the machine.
fn scratch_desk(name: &str) -> Attendant {
    Attendant::fresh(std::env::temp_dir().join(format!("jev-pilot-test-desk-{name}")))
        .expect("a desk")
}

/// The run's own end of a desk, as the run would hold it.
fn the_run_at(desk: &Attendant) -> Desk {
    let (_sender, typed) = std::sync::mpsc::channel();
    Desk::at(
        desk.dir().to_path_buf(),
        typed,
        Vec::new(),
        std::time::Duration::from_secs(30),
    )
    .expect("a desk")
}

/// Stopping a run takes its question and any answer to it off the desk, so
/// nothing reading the desk afterwards mistakes them for a live impasse.
#[test]
fn stopping_a_run_clears_its_desk() {
    let desk = scratch_desk("stopped");
    std::fs::write(desk.dir().join("ask.json"), r#"{"kind":"which_action"}"#).expect("asked");
    desk.answer(&json!({"operation": "tap"}), || ())
        .expect("answered");
    let child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .expect("a child that keeps going");
    let mut sessions = Sessions::default();
    sessions.remember("abc123".to_owned(), desk.clone(), child);

    assert!(sessions.forget("abc123"));

    assert!(
        !desk.dir().join("ask.json").exists(),
        "the stopped run's question"
    );
    assert!(!desk.dir().join("answer.json").exists(), "the answer to it");
}

/// A run that stops to ask should hand the question back as the answer to the
/// call, rather than leaving the caller to go looking for it. There is no way
/// for a server to call into a client's model — sampling did that and is
/// deprecated — so the next best thing is not to return until there is
/// something to say.
#[tokio::test]
async fn a_call_waits_until_the_run_wants_something() {
    use jev_pilot::mcp::{Waited, until_it_wants_something};

    let desk = scratch_desk("waiting");

    // Nothing yet, so it comes back having waited rather than hanging for ever.
    assert!(matches!(
        until_it_wants_something(&desk, std::time::Duration::from_millis(120), None, || None).await,
        Waited::StillGoing,
    ));

    // The run asks, and the question is the answer to the call.
    std::fs::write(desk.dir().join("ask.json"), r#"{"kind":"which_action"}"#).expect("asked");
    let Waited::Asking(question) =
        until_it_wants_something(&desk, std::time::Duration::from_secs(2), None, || None).await
    else {
        panic!("it should come back with the question");
    };
    assert!(question.contains("which_action"), "got {question}");
}

/// A run that has finished says so, rather than being waited on until the call
/// gives up.
#[tokio::test]
async fn a_call_stops_waiting_once_the_run_is_over() {
    use jev_pilot::act::Outcome;
    use jev_pilot::mcp::{Waited, until_it_wants_something};
    use jev_pilot::pilot::Ending;

    let desk = scratch_desk("over");
    the_run_at(&desk).close(&Closing::Ended {
        ending: &Ending::Finished(Outcome::Achieved),
        actions: 3,
        keys: None,
        spent: None,
    });

    let Waited::Ended(how) =
        until_it_wants_something(&desk, std::time::Duration::from_secs(2), None, || None).await
    else {
        panic!("it should come back saying it is over");
    };
    assert!(how.contains("Finished(Achieved)"), "got {how}");
}

/// Asking after a run that is over should say how it went. The steps alone
/// cannot say it: the last one looks exactly like the last one of a run that
/// is still going.
#[test]
fn a_status_says_how_a_finished_run_went() {
    use jev_pilot::pilot::Ending;

    let desk = scratch_desk("status-over");
    the_run_at(&desk).close(&Closing::Ended {
        ending: &Ending::OutOfSteps { limit: 1 },
        actions: 1,
        keys: None,
        spent: None,
    });
    std::fs::write(desk.dir().join("steps.jsonl"), "{\"step\":1}\n").expect("a step");

    let said = jev_pilot::mcp::status_of(&desk, None);
    assert!(said.contains("OutOfSteps"), "got {said}");
    assert!(
        said.contains("{\"step\":1}"),
        "the steps are still there: {said}"
    );
}

/// Answering must not come straight back with the question that was just
/// answered. The run takes the answer off its desk in its own time, so for a
/// moment after the answer is written the old question is still lying there —
/// and a caller told to answer it again would answer it for ever.
#[tokio::test]
async fn answering_does_not_come_back_with_the_question_it_answered() {
    use jev_pilot::mcp::{Waited, until_it_wants_something};

    let desk = scratch_desk("answered");
    std::fs::write(
        desk.dir().join("ask.json"),
        r#"{"kind":"which_action","step":3}"#,
    )
    .expect("asked");
    let answered = desk
        .answer(&json!({"operation": "tap", "target": 1}), || ())
        .expect("answered");

    // The run has not picked the answer up yet, so the stale question is still
    // there. Waiting on it should not report it.
    assert!(matches!(
        until_it_wants_something(
            &desk,
            std::time::Duration::from_millis(120),
            Some(&answered),
            || None
        )
        .await,
        Waited::StillGoing,
    ));

    // A different question is a real one.
    std::fs::write(
        desk.dir().join("ask.json"),
        r#"{"kind":"which_action","step":4}"#,
    )
    .expect("asked");
    let Waited::Asking(question) = until_it_wants_something(
        &desk,
        std::time::Duration::from_secs(2),
        Some(&answered),
        || None,
    )
    .await
    else {
        panic!("the next question should come back");
    };
    assert!(question.contains("\"step\":4"), "got {question}");
}

/// Writing the answer is only half of it: the run is asleep on its desk until
/// something tells it to look. The server keeps the run's input open for
/// exactly that, so an answer costs a pipe write rather than a wait.
#[test]
fn answering_wakes_the_run_rather_than_leaving_it_to_look() {
    use std::io::{BufRead as _, BufReader};

    let mut child = std::process::Command::new("cat")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("a stand-in for a run");
    let said = child.stdout.take().expect("its output");

    let mut sessions = jev_pilot::mcp::Sessions::default();
    sessions.remember("a-device".to_owned(), scratch_desk("nudge"), child);

    assert!(
        sessions.nudge("a-device"),
        "it should have an input to write to"
    );
    let mut heard = String::new();
    BufReader::new(said)
        .read_line(&mut heard)
        .expect("it woke up");
    assert_eq!(heard, "\n", "a nudge is an empty line, never an answer");

    assert!(!sessions.nudge("no-such-device"));
}

/// A plan and keypad keys reach the request as its own fields, in order.
#[test]
fn a_run_can_be_given_its_steps_and_keys() {
    let request = start(serde_json::json!({
        "goal": "send fifty pesos",
        "plan": ["Log in", "Open Transfer"],
        "keys": "246810",
    }))
    .expect("a run is startable");

    assert_eq!(request.plan, ["Log in", "Open Transfer"]);
    assert_eq!(request.keys.as_deref(), Some("246810"));
}

/// The goal goes after `--`, so a one-word goal is still a goal and a goal
/// that starts with a dash is not read as a flag.
#[test]
fn a_run_s_goal_is_passed_after_the_end_of_options() {
    let args = start(serde_json::json!({ "goal": "logout" }))
        .expect("a run is startable")
        .to_args();

    assert_eq!(&args[args.len() - 2..], ["--", "logout"]);
}

// --- the browser ---

use jev_pilot::mcp::{busy_with, run_key};
use serde_json::json;

fn line(tool: &str, arguments: &serde_json::Value) -> Vec<String> {
    invocation(tool, arguments).expect("a call worth running")
}

/// Every field of the `browser` argument becomes the part of the target the
/// command line has for it.
#[test]
fn every_browser_field_becomes_its_flag() {
    use jev_pilot::cli::{BrowserMode, BrowserTarget};

    let attach = start(json!({
        "goal": "Sign up for an account",
        "browser": {
            "mode": "attach",
            "tab": "github.com",
            "channel": "beta",
            "endpoint": "ws://127.0.0.1:9222/devtools/browser/x",
        },
        "urls": ["https://github.com/signup", "https://github.com/login"],
    }))
    .expect("startable");
    assert_eq!(
        attach.browser,
        Some(BrowserTarget {
            mode: BrowserMode::Attach {
                channel: "beta".into(),
                endpoint: Some("ws://127.0.0.1:9222/devtools/browser/x".into()),
                allow_wait: jev_pilot::cli::DEFAULT_ALLOW_WAIT,
                sites_only: true,
            },
            tab: Some("github.com".into()),
            open: None,
            urls: vec![
                "https://github.com/signup".into(),
                "https://github.com/login".into()
            ],
            skip: Vec::new(),
            webauthn: false,
        }),
        "a run waits for Allow as long as the command line does"
    );

    let fresh = start(json!({
        "goal": "Sign up for an account",
        "browser": {
            "mode": "fresh",
            "open": "https://example.test/signup",
            "chrome": "/opt/cft/chrome",
            "headless": true,
            "webauthn": true,
        },
    }))
    .expect("startable");
    assert_eq!(
        fresh.browser,
        Some(BrowserTarget {
            mode: BrowserMode::Fresh {
                chrome: Some("/opt/cft/chrome".into()),
                headless: true,
            },
            tab: None,
            open: Some("https://example.test/signup".into()),
            urls: vec!["https://example.test/signup".into()],
            skip: Vec::new(),
            webauthn: true,
        })
    );
}

/// A look at an attached browser is a tool call the owner must click Allow
/// for; a client times out long before two minutes, so it waits forty seconds.
#[test]
fn looking_at_an_attached_browser_waits_forty_seconds_for_allow() {
    assert_eq!(
        line(
            "observe",
            &json!({"browser": {"mode": "attach", "tab": "github.com"}})
        ),
        [
            "observe",
            "--browser",
            "attach",
            "--sites-only",
            "--tab",
            "github.com",
            "--allow-wait",
            "40"
        ]
    );
    assert_eq!(
        line("devices", &json!({"browser": {"mode": "attach"}})),
        [
            "devices",
            "--browser",
            "attach",
            "--sites-only",
            "--allow-wait",
            "40"
        ]
    );
    assert_eq!(
        line(
            "devices",
            &json!({"browser": {"mode": "fresh", "headless": true}})
        ),
        ["devices", "--browser", "fresh", "--headless"],
        "a fresh browser asks nobody"
    );
    assert_eq!(line("devices", &json!({})), ["devices"]);
}

#[test]
fn a_call_naming_both_a_device_and_a_browser_is_refused() {
    let both = json!({"goal": "Open the page", "device": "abc123", "browser": {"mode": "fresh"}});
    let refused = invocation("observe", &both).expect_err("refused");
    assert!(
        refused.contains("device") && refused.contains("browser"),
        "{refused}"
    );
    let refused = start(both).expect_err("refused").to_string();
    assert!(
        refused.contains("device") && refused.contains("browser"),
        "{refused}"
    );
}

/// The new operations reach the desk with their index, numbered on their own
/// as the desk numbers tabs and addresses.
#[test]
fn browser_answers_reach_the_desk_with_their_index() {
    for operation in ["switch_tab", "navigate", "accept_dialog", "dismiss_dialog"] {
        assert_eq!(
            jev_pilot::mcp::answer_from(&json!({"operation": operation, "target": 1})),
            Some(json!({"operation": operation, "target": 1})),
        );
    }
}

/// A browser run is named by the browser it drives, beside device serials:
/// one attached Chrome per channel, and one fresh browser.
#[test]
fn a_browser_run_is_named_by_its_browser() {
    let key = |arguments: serde_json::Value| {
        let mut arguments = arguments;
        arguments["goal"] = json!("open the page");
        run_key(&start(arguments).expect("startable"))
    };
    assert_eq!(key(json!({"device": "abc123"})), "abc123");
    assert_eq!(key(json!({})), "the attached device");
    assert_eq!(
        key(json!({"browser": {"mode": "attach"}})),
        "browser:attach:stable"
    );
    assert_eq!(
        key(json!({"browser": {"mode": "attach", "channel": "canary"}})),
        "browser:attach:canary"
    );
    assert_eq!(
        key(json!({"browser": {"mode": "fresh", "headless": true}})),
        "browser:fresh"
    );
    assert_eq!(
        key(json!({"browser": {"mode": "extension"}})),
        "browser:extension"
    );
    // A browser named by its endpoint is that browser, whatever the channel.
    assert_eq!(
        key(
            json!({"browser": {"mode": "attach", "endpoint": "ws://127.0.0.1:9269/devtools/browser/a"}})
        ),
        "browser:attach:ws://127.0.0.1:9269/devtools/browser/a"
    );
}

/// Each server keeps its runs' desks apart from every other server's, and two
/// browsers attached by endpoint get a desk each. Kept under one folder named
/// by the target alone, a second conversation's run wiped the first one's
/// desk, and each server then read the other's questions and endings.
#[test]
fn each_server_and_each_browser_has_a_desk_of_its_own() {
    use jev_pilot::mcp::desk_dir;
    let temp = std::path::Path::new("/tmp/x");
    let a = "browser:attach:ws://127.0.0.1:9269/devtools/browser/a";
    let b = "browser:attach:ws://127.0.0.1:9270/devtools/browser/b";

    assert_ne!(desk_dir(temp, 100, a), desk_dir(temp, 200, a));
    assert_ne!(desk_dir(temp, 100, a), desk_dir(temp, 100, b));
    assert_eq!(desk_dir(temp, 100, a), desk_dir(temp, 100, a));
    assert!(desk_dir(temp, 100, a).starts_with(temp));
}

/// One run per target: a second run on the same browser is refused, and a
/// browser run and a phone run do not get in each other's way.
#[test]
fn browser_runs_keep_one_run_per_target() {
    assert_eq!(
        busy_with("browser:fresh", &["browser:fresh"]),
        Some("browser:fresh".to_owned())
    );
    assert_eq!(busy_with("browser:fresh", &["abc123"]), None);
    assert_eq!(
        busy_with("browser:attach:stable", &["browser:attach:beta"]),
        None
    );
    assert_eq!(busy_with("the attached device", &["browser:fresh"]), None);
    assert_eq!(
        busy_with("the attached device", &["abc123"]),
        Some("abc123".to_owned()),
        "an unnamed phone could be any phone being driven"
    );
    assert_eq!(busy_with("abc123", &["abc123"]), Some("abc123".to_owned()));
    assert_eq!(busy_with("def456", &["abc123"]), None);

    assert_eq!(
        jev_pilot::mcp::which_run(Some("browser:fresh"), &["abc123", "browser:fresh"]),
        Ok("browser:fresh".to_owned())
    );
}

/// Stopping a run ends its process outright, so a fresh run's browser and
/// profile outlive it unless the server clears them. Only the stopped run's
/// profiles are touched: the folder name carries the run's process id, and a
/// profile whose lock is still held belongs to a run that is alive. The lock
/// is a file beside the folder, and goes with it.
#[cfg(feature = "browser")]
#[test]
fn stopping_a_run_clears_the_fresh_profile_it_left() {
    use jev_pilot::browser::launch::{PROFILE_PREFIX, reap_run};
    use std::fs::File;

    let temp = std::env::temp_dir().join(format!("jev-pilot-reap-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp);
    let profile = |name: &str| {
        let dir = temp.join(format!("{PROFILE_PREFIX}{name}"));
        std::fs::create_dir_all(dir.join("Default")).expect("a profile folder");
        let lock =
            File::create(temp.join(format!("{PROFILE_PREFIX}{name}.lock"))).expect("a lock file");
        (dir, lock)
    };
    let (left, _) = profile("4242-0000aaaa");
    let (alive, held) = profile("4242-0000bbbb");
    held.try_lock().expect("this profile's run is alive");
    let (other, _) = profile("999-0000cccc");
    let (prefix_only, _) = profile("42420-0000dddd");

    let cleared = reap_run(&temp, 4242);

    assert_eq!(cleared, 1);
    assert!(!left.exists(), "the stopped run's profile is removed");
    assert!(
        !temp
            .join(format!("{PROFILE_PREFIX}4242-0000aaaa.lock"))
            .exists(),
        "and its lock with it"
    );
    assert!(
        alive.exists(),
        "a profile still locked belongs to a live run"
    );
    assert!(other.exists(), "another run's profile is not this run's");
    assert!(prefix_only.exists(), "process 42420 is not process 4242");
    drop(held);
    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
fn a_browser_endpoint_must_be_local() {
    let refused = invocation(
        "observe",
        &json!({"browser": {"mode": "attach", "endpoint": "ws://10.0.0.5:9222/devtools/browser/x"}}),
    )
    .expect_err("refused");
    assert!(refused.contains("endpoint"), "{refused}");
    // Says what would be accepted, not only what was not.
    assert!(refused.contains("127.0.0.1"), "{refused}");
    assert!(refused.contains("localhost"), "{refused}");
    assert!(
        invocation(
            "observe",
            &json!({"browser": {"mode": "attach", "endpoint": "ws://127.0.0.1:9222/devtools/browser/x"}}),
        )
        .is_ok()
    );
}

/// Over MCP the owner's tabs reach another agent, so every attach call asks
/// the command line to name them by site alone. A fresh browser's tabs are the
/// run's own.
#[test]
fn an_attached_browser_lists_its_tabs_by_site_over_mcp() {
    for tool in ["devices", "observe"] {
        let args = line(tool, &json!({"browser": {"mode": "attach"}}));
        assert!(
            args.contains(&"--sites-only".to_owned()),
            "{tool}: {args:?}"
        );
        let args = line(tool, &json!({"browser": {"mode": "fresh"}}));
        assert!(
            !args.contains(&"--sites-only".to_owned()),
            "{tool}: {args:?}"
        );
    }
    let run = start(
        json!({"goal": "Star the repository", "browser": {"mode": "attach", "tab": "github"}}),
    )
    .expect("startable");
    assert!(
        matches!(
            run.browser.map(|b| b.mode),
            Some(jev_pilot::cli::BrowserMode::Attach {
                sites_only: true,
                ..
            })
        ),
        "a run's tabs are named by site"
    );
}

/// The README and the server's guidance say the same thing about tab
/// listings, word for word.
#[test]
fn the_readme_and_the_guidance_agree_on_tab_listings() {
    let readme = include_str!("../README.md")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        readme.contains(jev_pilot::mcp::TABS_OVER_MCP),
        "README lacks: {}",
        jev_pilot::mcp::TABS_OVER_MCP
    );
}

/// The extension drives the owner's own Chrome with no click per call, so a
/// look waits for nobody; its tabs reach another agent, so they are named by
/// site alone.
#[test]
fn the_extension_is_driven_by_site_with_no_wait() {
    assert_eq!(
        line(
            "observe",
            &json!({"browser": {"mode": "extension", "tab": "7"}})
        ),
        [
            "observe",
            "--browser",
            "extension",
            "--sites-only",
            "--tab",
            "7"
        ]
    );
    assert_eq!(
        line("devices", &json!({"browser": {"mode": "extension"}})),
        ["devices", "--browser", "extension", "--sites-only"]
    );
    let run = start(json!({
        "goal": "Star the repository",
        "browser": {"mode": "extension", "open": "https://github.com/OliverRhyme/jev-pilot"},
    }))
    .expect("startable")
    .to_args();
    assert_eq!(
        &run[..6],
        [
            "--browser",
            "extension",
            "--sites-only",
            "--open",
            "https://github.com/OliverRhyme/jev-pilot",
            "--"
        ]
    );
    assert!(!run.contains(&"--allow-wait".to_owned()), "{run:?}");
}

/// The extension serves one run at a time, whichever channel's Chrome it is
/// in.
#[test]
fn an_extension_run_is_named_browser_extension() {
    assert_eq!(
        busy_with("browser:extension", &["browser:extension"]),
        Some("browser:extension".to_owned())
    );
    assert_eq!(
        busy_with("browser:extension", &["browser:attach:stable"]),
        None
    );
}

/// The instructions put the extension first, and tell the client what to say
/// to the owner for each way it can stop a run; attach mode follows as the
/// fallback, with its click on Allow.
#[test]
fn the_guidance_leads_with_the_extension() {
    use rmcp::ServerHandler as _;
    let guidance = jev_pilot::mcp::Pilot::new()
        .get_info()
        .instructions
        .expect("instructions")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let at = |said: &str| {
        guidance
            .find(said)
            .unwrap_or_else(|| panic!("the guidance lacks {said:?}"))
    };
    assert!(at("`mode` 'extension'") < at("`mode` 'attach'"));
    for said in [
        "one-time",
        "no click",
        "`jev-pilot extension install`",
        "resume it from the extension's toolbar button",
        "`jev-pilot extension policy sites add",
        "put that tab in the 'jev-pilot' tab group first",
        "browser:extension",
        "click Allow",
    ] {
        at(said);
    }
    assert!(
        !guidance.contains("sudo"),
        "the install needs no administrator"
    );
    assert!(!guidance.contains("JEV_PILOT_ALLOW_DEV_BRIDGE"));
    let identity = &guidance[at("something other than the installed jev-pilot")..];
    assert!(
        identity
            .chars()
            .take(300)
            .collect::<String>()
            .contains("never retry"),
        "a refused identity check is never retried: {identity}"
    );
}

/// A secret is passed on as its reference: the server never sees a value,
/// so none can come back in what it returns.
#[test]
fn secret_references_are_passed_on_as_references() {
    let request = start(serde_json::json!({
        "goal": "log in to the bank",
        "text": { "password": "secret:dbp/ana/bank-password" },
        "keys": "secret:dbp/ana/pin",
    }))
    .expect("a run is startable");

    assert_eq!(
        request.texts,
        [("password".into(), "secret:dbp/ana/bank-password".into())]
    );
    assert_eq!(request.keys.as_deref(), Some("secret:dbp/ana/pin"));
}

/// A Simulator's id reads the same in either case, so either names its run.
#[test]
fn a_simulators_run_has_one_name() {
    use jev_pilot::mcp::{run_key, which_run};
    let id = "88D6B6ED-EBA6-4BE7-8492-281C193F3045";
    let request = |device: &str| jev_pilot::cli::RunRequest {
        device: Some(device.to_owned()),
        ..jev_pilot::cli::RunRequest::new("Sign in")
    };

    assert_eq!(run_key(&request(&id.to_lowercase())), id);
    assert_eq!(
        which_run(Some(&id.to_lowercase()), &[id]),
        Ok(id.to_owned())
    );
    assert_eq!(run_key(&request("a1b2c3d4")), "a1b2c3d4");
}

/// A client told iPhones work will hand one over, so it is told which iOS
/// devices are driven and which are not.
#[test]
fn the_guidance_claims_no_platform_that_is_not_driven() {
    let guidance = jev_pilot::mcp::GUIDANCE;
    assert!(
        guidance
            .starts_with("Drives an Android device, an iOS Simulator or a tab of a web browser"),
        "{guidance}"
    );
    assert!(
        guidance.contains("A physical iPhone is not supported yet"),
        "{guidance}"
    );
}

/// The guidance tells an agent how to have a secret typed, and that it will
/// never be shown one.
#[test]
fn the_guidance_explains_secret_references() {
    let guidance = jev_pilot::mcp::GUIDANCE;
    assert!(guidance.contains("secret:<name>"), "{guidance}");
    assert!(guidance.contains("never"), "{guidance}");
    assert!(guidance.contains("jev-pilot secret set"), "{guidance}");
}

/// A run that dies without an ending, because the command line refused it or
/// the device or browser could not be reached, is over. Waiting on it as if it
/// were working left the caller waiting 45 seconds to hear "still working"
/// about a process that was gone. The reason is in what it said, so the
/// caller is shown that.
#[tokio::test]
async fn a_run_that_dies_without_an_ending_is_reported_over() {
    use jev_pilot::mcp::{Waited, until_it_wants_something};

    let desk = scratch_desk("died");
    std::fs::write(
        desk.dir().join("run.log"),
        "jev-pilot: no device is attached\n",
    )
    .expect("a log");
    let status = std::process::Command::new("false")
        .status()
        .expect("false runs");

    let started = std::time::Instant::now();
    let Waited::Ended(how) =
        until_it_wants_something(&desk, std::time::Duration::from_secs(5), None, || {
            Some(status)
        })
        .await
    else {
        panic!("a dead run is over");
    };

    assert!(how.contains("no device is attached"), "{how}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "it waited"
    );
}

/// A question left by a run that has died is not a question: nobody is there
/// to read the answer.
#[tokio::test]
async fn a_dead_run_s_question_is_not_handed_out() {
    use jev_pilot::mcp::{Waited, until_it_wants_something};

    let desk = scratch_desk("died-asking");
    std::fs::write(desk.dir().join("run.log"), "jev-pilot: killed\n").expect("a log");
    std::fs::write(desk.dir().join("ask.json"), r#"{"kind":"which_action"}"#).expect("asked");
    let status = std::process::Command::new("false")
        .status()
        .expect("false runs");

    let waited = until_it_wants_something(&desk, std::time::Duration::from_secs(1), None, || {
        Some(status)
    })
    .await;

    assert!(matches!(waited, Waited::Ended(_)), "{waited:?}");
}

/// A run that has ended no longer holds its device, but it can still be asked
/// how it went until the next run there starts. Forgotten the moment it
/// exited, a run_status afterwards said no run was in flight, and the ending
/// reached only a call that happened to be waiting at that moment.
#[test]
fn a_finished_run_can_still_say_how_it_went() {
    let mut sessions = finished_with("abc123");

    assert_eq!(sessions.still_running(), Vec::<String>::new());
    assert_eq!(sessions.known(), ["abc123"]);
    assert!(sessions.desk_of("abc123").is_some());
    assert!(sessions.exited("abc123").is_some());
}

/// A status of a run that died with no ending says it is over, and why.
#[test]
fn a_status_says_a_dead_run_is_over() {
    let desk = scratch_desk("died-status");
    std::fs::write(desk.dir().join("run.log"), "jev-pilot: the judge failed\n").expect("a log");
    let status = std::process::Command::new("false")
        .status()
        .expect("false runs");

    let said = jev_pilot::mcp::status_of(&desk, Some(status));

    assert!(said.contains("it is over"), "{said}");
    assert!(said.contains("the judge failed"), "{said}");
}

/// A run the command line would refuse is refused before it starts, in the
/// command line's own words. Started anyway, it exited at once with no
/// ending, and the caller heard nothing useful.
#[test]
fn a_run_the_command_line_would_refuse_is_refused_before_it_starts() {
    let said = start(json!({"goal": "open settings", "steps": 0}))
        .expect_err("no steps is no run")
        .to_string();
    assert!(said.contains("--steps"), "{said}");

    let said = start(json!({"goal": "open settings", "floor": 1.5}))
        .expect_err("a floor above one")
        .to_string();
    assert!(said.contains("--floor"), "{said}");

    let said = start(json!({"goal": "open settings", "keys": "secret:"}))
        .expect_err("a reference to no name")
        .to_string();
    assert!(said.contains("--keys"), "{said}");

    let said = start(json!({
        "goal": "open the page",
        "browser": {"mode": "fresh", "channel": "beta"},
    }))
    .expect_err("a channel is attach's")
    .to_string();
    assert!(said.contains("--channel"), "{said}");

    let said = start(json!({
        "goal": "open the page",
        "browser": {"mode": "extension", "tab": "7", "open": "https://example.test"},
    }))
    .expect_err("a tab is chosen or opened")
    .to_string();
    assert!(said.contains("--tab") && said.contains("--open"), "{said}");
}

/// Words for a field go over as `field=words`, split at the first `=`, so a
/// field name holding one would be typed into the wrong field with the wrong
/// words. It is refused instead.
#[test]
fn a_field_name_holding_an_equals_sign_is_refused_not_split() {
    let said = start(json!({"goal": "sign in", "text": {"a=b": "c"}}))
        .expect_err("refused")
        .to_string();

    assert!(said.contains("a=b"), "{said}");
}

/// A run that failed and said why on its desk is reported with that reason,
/// not with whatever its log happens to end on.
#[tokio::test]
async fn a_failed_run_is_reported_with_the_reason_it_left() {
    use jev_pilot::mcp::{Waited, until_it_wants_something};

    let desk = scratch_desk("failed");
    std::fs::write(desk.dir().join("run.log"), "step 4  9 rows\n").expect("a log");
    the_run_at(&desk).close(&Closing::Failed(&"device: the phone went away"));
    let status = std::process::Command::new("false")
        .status()
        .expect("false runs");

    let Waited::Ended(how) =
        until_it_wants_something(&desk, std::time::Duration::from_secs(1), None, || {
            Some(status)
        })
        .await
    else {
        panic!("a failed run is over");
    };

    assert!(how.contains("the phone went away"), "{how}");
}
