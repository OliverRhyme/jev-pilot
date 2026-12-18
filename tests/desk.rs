//! The escalation seam: a question put to a terminal and a file at once.

use std::time::Duration;

use jev_pilot::act::Operation;
use jev_pilot::desk::Desk;
use jev_pilot::pilot::Resolution;

/// A desk whose file is only ever looked at on purpose.
///
/// The interval is long enough that nothing in these tests could reach the
/// file by waiting for the next look: anything that arrives in time arrived
/// because something woke the desk up.
fn desk(name: &str) -> (std::path::PathBuf, std::sync::mpsc::Sender<String>, Desk) {
    let dir = std::env::temp_dir().join(name);
    let _ = std::fs::remove_dir_all(&dir);
    let (sender, typed) = std::sync::mpsc::channel();
    let desk = Desk::at(dir.clone(), typed, Vec::new(), Duration::from_secs(30)).expect("a desk");
    (dir, sender, desk)
}

/// An answer written to the desk should not have to wait for the next look.
///
/// Whatever writes the file can say so on the same channel a person types on,
/// and an empty line means exactly that: look again, now. Without it the run
/// sits idle for up to a whole interval on every impasse, which is time added
/// to the slowest thing a run does.
#[test]
fn a_nudge_makes_the_desk_read_its_file_at_once() {
    let (dir, sender, desk) = desk("jev-pilot-test-desk-nudge");

    std::thread::spawn(move || {
        // Long enough that `ask` is certainly waiting by now.
        std::thread::sleep(Duration::from_millis(50));
        std::fs::write(dir.join("answer.json"), r#"{"operation":"back"}"#).expect("answered");
        sender.send(String::new()).expect("nudged");
    });

    let began = std::time::Instant::now();
    let reply = an_impasse_and_choose(&desk).expect("an answer");
    let took = began.elapsed();

    // An empty line taken for an answer would name nothing, and stop the run.
    assert_eq!(
        reply,
        Resolution::Choose {
            operation: Operation::Back,
            target: None
        }
    );
    assert!(
        took < Duration::from_secs(5),
        "it waited for the next look: {took:?}"
    );
}

/// A person typing an answer is still answering, and still does not wait for
/// the next look at the file.
#[test]
fn a_typed_answer_still_comes_straight_back() {
    let (_dir, sender, desk) = desk("jev-pilot-test-desk-typed");

    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        sender.send("tap 3".to_owned()).expect("typed");
    });

    let began = std::time::Instant::now();
    let reply = an_impasse_and_choose(&desk).expect("an answer");
    let took = began.elapsed();

    assert_eq!(
        reply,
        Resolution::Choose {
            operation: Operation::Tap,
            target: Some(3)
        }
    );
    assert!(
        took < Duration::from_secs(5),
        "it waited for the next look: {took:?}"
    );
}

/// A person reading the question in a terminal is told which rows are out of
/// reach, as the file is, so that neither answers with one.
#[test]
fn the_question_marks_the_rows_that_are_covered() {
    use jev_pilot::act::{Indecision, Operation};
    use jev_pilot::judgment::Confidence;
    use jev_pilot::pilot::Impasse;

    let rows = vec!["Result A".to_owned(), "Result B".to_owned()];
    let impasse = Impasse {
        goal: "Open result B",
        step: 1,
        because: &Indecision::Covered,
        leaning: Operation::Tap,
        operation_confidence: Confidence::new(0.9).expect("valid"),
        target_confidence: None,
        alternatives: &[],
        rows: &rows,
        covered: &[1],
        keyboard_open: false,
        unavailable: &[],
        fields: &[],
        tabs: &[],
        destinations: &[],
        says: &[],
        operations: &[Operation::Tap],
        previous: None,
        lately: &[],
    };

    let asked = jev_pilot::desk::describe(&impasse);

    let line = |label: &str| {
        asked
            .lines()
            .find(|line| line.contains(label))
            .unwrap_or_default()
            .to_owned()
    };
    assert!(line("Result B").contains("covered"), "{asked}");
    assert!(!line("Result A").contains("covered"), "{asked}");
}

/// An answer that says to type, and says what, has said everything. Measured
/// over MCP: `type_text` into the amount field with the words "50" was
/// answered, and the run then stopped a second time to ask what to type.
#[test]
fn words_given_with_an_answer_are_the_words_typed() {
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        use jev_pilot::device::{Command, Device, Performed};
        use jev_pilot::pilot::{Impasse, Judge, Pilot, Writing};
        use jev_pilot::platform::Android;
        use jev_pilot::platform::Platform;
        use jev_pilot::snapshot::{Bounds, Element, Snapshot};
        use jev_pilot::step::{StepAnswers, StepQuestions};
        use std::rc::Rc;

        struct Form(Vec<Command>);
        impl Device for Form {
            type Error = std::convert::Infallible;
            fn platform(&self) -> &dyn Platform {
                &Android
            }
            fn observe(&mut self) -> Result<Snapshot, Self::Error> {
                Ok(Snapshot::new(vec![Element {
                    label: "Amount".into(),
                    detail: Some(format!("{} typed", self.0.len()).into()),
                    editable: true,
                    bounds: Bounds {
                        left: 0,
                        top: 0,
                        right: 100,
                        bottom: 50,
                    },
                }])
                .expect("a screen"))
            }
            fn perform(&mut self, command: &Command) -> Result<Performed, Self::Error> {
                self.0.push(command.clone());
                Ok(Performed::Done)
            }
        }
        struct Unsure(std::cell::Cell<bool>);
        impl Judge for Unsure {
            type Error = std::convert::Infallible;
            fn evaluate(
                &self,
                _state: serde_json::Value,
                _questions: &StepQuestions<'_>,
            ) -> Result<StepAnswers, Self::Error> {
                let first = !self.0.replace(true);
                let (operation, confidence) = if first {
                    ("type_text", 0.3)
                } else {
                    ("done", 0.99)
                };
                Ok(serde_json::from_value(serde_json::json!({
                    "operation": { "type": "choice", "choice": operation, "confidence": confidence },
                    "type_field": { "type": "choice", "choice": "A1", "confidence": confidence },
                    "goal_met": { "type": "score", "score": if first { 0.2 } else { 1.9 }, "confidence": 0.9 },
                    "is_error_screen": { "type": "noul", "noul": 0.01 },
                }))
                .expect("parses"))
            }
        }

        let (dir, sender, desk) = desk("jev-pilot-test-desk-words");
        let nudge = sender.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            std::fs::write(
                dir.join("answer.json"),
                r#"{"operation":"type_text","target":0,"text":"50"}"#,
            )
            .expect("answered");
            nudge.send(String::new()).expect("nudged");
        });
        let desk = Rc::new(desk);
        let (choosing, writing) = (Rc::clone(&desk), Rc::clone(&desk));
        let mut pilot = Pilot::new(Form(Vec::new()), Unsure(std::cell::Cell::new(false)))
            .requiring(jev_pilot::judgment::Confidence::new(0.6).expect("valid"))
            .escalating_to(move |impasse: &Impasse<'_>| choosing.choose(impasse))
            .writing_with(move |request: &Writing<'_>| writing.compose(request));
        let _ = pilot.pursue("Send 50");
        let typed = pilot.device().0.iter().find_map(|command| match command {
            Command::TypeText { text, .. } => Some(text.to_string()),
            _ => None,
        });
        drop(sender);
        let _ = done.send(typed);
    });

    let typed = finished
        .recv_timeout(Duration::from_secs(10))
        .expect("the words were already given, so nothing was asked again");
    assert_eq!(typed.as_deref(), Some("50"));
}

/// What a browser run can switch to and go to is put to whoever answers, each
/// numbered on its own so that `switch_tab 1` and `navigate 1` mean the second
/// tab and the second address, whatever number the rows reach.
#[test]
fn the_question_numbers_tabs_and_addresses_on_their_own() {
    use jev_pilot::act::{Indecision, Operation};
    use jev_pilot::judgment::Confidence;
    use jev_pilot::pilot::{Impasse, Resolution};

    let rows = vec!["Open".to_owned(), "Close".to_owned(), "Menu".to_owned()];
    let tabs = vec![
        "Results — https://example.test/r".to_owned(),
        "Cart — https://example.test/c".to_owned(),
    ];
    let destinations = vec![
        "https://example.test/".to_owned(),
        "https://example.test/pricing".to_owned(),
    ];
    let impasse = Impasse {
        goal: "Find the price",
        step: 2,
        because: &Indecision::NoProgress { repeated: 3 },
        leaning: Operation::Tap,
        operation_confidence: Confidence::new(0.4).expect("valid"),
        target_confidence: None,
        alternatives: &[],
        rows: &rows,
        covered: &[],
        keyboard_open: false,
        unavailable: &[],
        fields: &[],
        tabs: &tabs,
        destinations: &destinations,
        says: &[],
        operations: &[Operation::Tap, Operation::SwitchTab, Operation::Navigate],
        previous: None,
        lately: &[],
    };

    let asked = jev_pilot::desk::describe(&impasse);
    assert!(
        asked.contains("switch_tab 1 -> Cart — https://example.test/c"),
        "{asked}"
    );
    assert!(
        asked.contains("navigate 0 -> https://example.test/"),
        "{asked}"
    );
    assert!(asked.contains("switch_tab <n>"), "{asked}");
    assert!(asked.contains("navigate <n>"), "{asked}");

    let (dir, sender, desk) = desk("jev-pilot-test-desk-tabs");
    let reader = std::thread::spawn({
        let ask = dir.join("ask.json");
        move || {
            for _ in 0..200 {
                if let Ok(raw) = std::fs::read_to_string(&ask) {
                    // The desk drains whatever was typed before it began
                    // waiting, so the answer has to come after it has.
                    std::thread::sleep(Duration::from_millis(50));
                    sender.send("navigate 1".to_owned()).expect("answered");
                    return serde_json::from_str::<serde_json::Value>(&raw).expect("json");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("nothing was asked");
        }
    });
    let resolution = desk.choose(&impasse).expect("answered");
    let written = reader.join().expect("the question was read");

    assert_eq!(
        resolution,
        Resolution::Choose {
            operation: Operation::Navigate,
            target: Some(1)
        }
    );
    assert_eq!(written["tabs"], serde_json::json!(tabs));
    assert_eq!(written["destinations"], serde_json::json!(destinations));
}

/// A phone's question is the one it has always been: nothing about tabs or
/// addresses, in the file or at the terminal.
#[test]
fn a_phones_question_says_nothing_of_tabs_or_addresses() {
    use jev_pilot::act::{Indecision, Operation};
    use jev_pilot::judgment::Confidence;
    use jev_pilot::pilot::Impasse;

    let rows = vec!["Result A".to_owned()];
    let impasse = Impasse {
        goal: "Open it",
        step: 1,
        because: &Indecision::Covered,
        leaning: Operation::Tap,
        operation_confidence: Confidence::new(0.9).expect("valid"),
        target_confidence: None,
        alternatives: &[],
        rows: &rows,
        covered: &[],
        keyboard_open: false,
        unavailable: &[],
        fields: &[],
        tabs: &[],
        destinations: &[],
        says: &[],
        operations: &[Operation::Tap],
        previous: None,
        lately: &[],
    };

    let asked = jev_pilot::desk::describe(&impasse);

    assert!(!asked.contains("switch_tab"), "{asked}");
    assert!(!asked.contains("navigate"), "{asked}");
    assert!(
        asked.contains("tap <n> | type <n> | back | scroll_down | done | stop: "),
        "{asked}"
    );
}

/// A prompt takes its words from the text supplied for a key that matches the
/// prompt's own question, by containment and ignoring case, as a field does.
/// Without a match it asks, as a field does.
#[test]
fn a_prompt_takes_its_words_from_the_text_supplied_for_a_matching_key() {
    use jev_pilot::act::{DialogReply, Operation};
    use jev_pilot::device::{Command, Device, Performed};
    use jev_pilot::pilot::{Pilot, Writing};
    use jev_pilot::platform::Platform;
    use jev_pilot::snapshot::{Bounds, Dialog, DialogKind, Element, Snapshot};
    use jev_pilot::step::{StepAnswers, StepQuestions};
    use std::rc::Rc;

    struct Web;
    impl Platform for Web {
        fn name(&self) -> &'static str {
            "Web"
        }
        fn operations(&self) -> &'static [Operation] {
            &[
                Operation::AcceptDialog,
                Operation::DismissDialog,
                Operation::Wait,
                Operation::Done,
                Operation::Blocked,
            ]
        }
    }
    struct Page(Vec<Command>);
    impl Device for Page {
        type Error = std::convert::Infallible;
        fn platform(&self) -> &dyn Platform {
            &Web
        }
        fn observe(&mut self) -> Result<Snapshot, Self::Error> {
            let rows = ["Save", "Cancel"]
                .iter()
                .enumerate()
                .map(|(n, label)| Element {
                    label: (*label).into(),
                    detail: None,
                    editable: false,
                    bounds: Bounds::from_origin_size(
                        0,
                        i32::try_from(n).expect("small") * 40,
                        50,
                        20,
                    ),
                })
                .collect();
            let snapshot = Snapshot::new(rows).expect("a page");
            Ok(if self.0.is_empty() {
                snapshot.with_dialog(Some(Dialog {
                    kind: DialogKind::Prompt,
                    message: "Name this draft".into(),
                    default_prompt: None,
                }))
            } else {
                snapshot.with_keyboard_open(true)
            })
        }
        fn perform(&mut self, command: &Command) -> Result<Performed, Self::Error> {
            self.0.push(command.clone());
            Ok(Performed::Done)
        }
    }
    struct Accepts(std::cell::Cell<bool>);
    impl jev_pilot::pilot::Judge for Accepts {
        type Error = std::convert::Infallible;
        fn evaluate(
            &self,
            _state: serde_json::Value,
            _questions: &StepQuestions<'_>,
        ) -> Result<StepAnswers, Self::Error> {
            let first = !self.0.replace(true);
            let operation = if first { "accept_dialog" } else { "done" };
            Ok(serde_json::from_value(serde_json::json!({
                "operation": { "type": "choice", "choice": operation, "confidence": 0.99 },
                "goal_met": { "type": "score", "score": if first { 0.1 } else { 1.9 }, "confidence": 0.9 },
                "is_error_screen": { "type": "noul", "noul": 0.01 },
            }))
            .expect("parses"))
        }
    }

    let dir = std::env::temp_dir().join("jev-pilot-test-desk-prompt");
    let _ = std::fs::remove_dir_all(&dir);
    let desk = Desk::at(
        dir,
        std::sync::mpsc::channel().1,
        vec![("NAME THIS".into(), "Quarterly plan".into())],
        Duration::from_millis(20),
    )
    .expect("a desk");
    let desk = Rc::new(desk);
    let writing = Rc::clone(&desk);
    let mut pilot = Pilot::new(Page(Vec::new()), Accepts(std::cell::Cell::new(false)))
        .writing_with(move |request: &Writing<'_>| writing.compose(request));

    pilot.pursue("Name the draft").expect("the run completes");

    assert_eq!(
        pilot.device().0.first(),
        Some(&Command::Dialog(DialogReply::Accept {
            words: Some("Quarterly plan".into())
        })),
    );
}

/// A key is matched against a field's own label before anything said about
/// where the field is: "Decision" is the Decision field's words, not those of
/// the Why field under a heading that says "Record a decision".
#[test]
fn a_key_names_the_field_it_is_the_label_of_not_one_whose_context_holds_it() {
    use jev_pilot::device::{Command, Device, Performed};
    use jev_pilot::pilot::{Judge, Pilot, Writing};
    use jev_pilot::platform::{Android, Platform};
    use jev_pilot::snapshot::{Bounds, Element, Snapshot};
    use jev_pilot::step::{StepAnswers, StepQuestions};
    use std::rc::Rc;

    struct Form(Vec<Command>);
    impl Device for Form {
        type Error = std::convert::Infallible;
        fn platform(&self) -> &dyn Platform {
            &Android
        }
        fn observe(&mut self) -> Result<Snapshot, Self::Error> {
            let fields = [
                "Decision",
                "Why",
                "Also considered",
                "Supersedes (a decision ID, if any)",
            ];
            Ok(Snapshot::new(
                fields
                    .iter()
                    .enumerate()
                    .map(|(n, label)| Element {
                        label: (*label).into(),
                        detail: Some("empty, in Record a decision".into()),
                        editable: true,
                        bounds: Bounds::from_origin_size(
                            0,
                            i32::try_from(n).expect("small") * 40,
                            100,
                            30,
                        ),
                    })
                    .collect(),
            )
            .expect("a screen"))
        }
        fn perform(&mut self, command: &Command) -> Result<Performed, Self::Error> {
            self.0.push(command.clone());
            Ok(Performed::Done)
        }
    }
    struct TypesIntoWhy(std::cell::Cell<bool>);
    impl Judge for TypesIntoWhy {
        type Error = std::convert::Infallible;
        fn evaluate(
            &self,
            _state: serde_json::Value,
            _questions: &StepQuestions<'_>,
        ) -> Result<StepAnswers, Self::Error> {
            let first = !self.0.replace(true);
            let operation = if first { "type_text" } else { "done" };
            Ok(serde_json::from_value(serde_json::json!({
                "operation": { "type": "choice", "choice": operation, "confidence": 0.99 },
                "type_field": { "type": "choice", "choice": "A2", "confidence": 0.99 },
                "goal_met": { "type": "score", "score": if first { 0.2 } else { 1.9 }, "confidence": 0.9 },
                "is_error_screen": { "type": "noul", "noul": 0.01 },
            }))
            .expect("parses"))
        }
    }

    let dir = std::env::temp_dir().join("jev-pilot-test-desk-key-by-label");
    let _ = std::fs::remove_dir_all(&dir);
    let desk = Desk::at(
        dir,
        std::sync::mpsc::channel().1,
        vec![
            ("Decision".into(), "Isolate web-1".into()),
            ("Why".into(), "stops spread".into()),
            ("Also considered".into(), "monitor only".into()),
        ],
        Duration::from_millis(20),
    )
    .expect("a desk");
    let desk = Rc::new(desk);
    let writing = Rc::clone(&desk);
    let mut pilot = Pilot::new(Form(Vec::new()), TypesIntoWhy(std::cell::Cell::new(false)))
        .writing_with(move |request: &Writing<'_>| writing.compose(request));

    pilot
        .pursue("Record the decision")
        .expect("the run completes");

    let typed: Vec<String> = pilot
        .device()
        .0
        .iter()
        .filter_map(|command| match command {
            Command::TypeText { text, .. } => Some(text.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(typed, ["stops spread"]);
}

/// A key that is exactly one field's label belongs to that field alone, even
/// where another field's label holds it; a field no key fits is asked about.
#[test]
fn a_key_that_is_one_fields_label_is_not_another_fields_words() {
    use jev_pilot::snapshot::{Bounds, Element};

    let field = |label: &str| Element {
        label: label.into(),
        detail: Some("empty, in Record a decision".into()),
        editable: true,
        bounds: Bounds::from_origin_size(0, 0, 100, 30),
    };
    let (decision, why, supersedes) = (
        field("Decision"),
        field("Why"),
        field("Supersedes (a decision ID, if any)"),
    );
    let fields = [&decision, &why, &supersedes];
    let dir = std::env::temp_dir().join("jev-pilot-test-desk-key-exact");
    let _ = std::fs::remove_dir_all(&dir);
    let desk = Desk::at(
        dir,
        std::sync::mpsc::channel().1,
        vec![
            ("decision".into(), "Isolate web-1".into()),
            ("Why".into(), "stops spread".into()),
        ],
        Duration::from_millis(20),
    )
    .expect("a desk");

    assert_eq!(desk.supplied(&decision, &fields), Some("Isolate web-1"));
    assert_eq!(desk.supplied(&why, &fields), Some("stops spread"));
    assert_eq!(desk.supplied(&supersedes, &fields), None);

    let account = field("RBGI Account Number");
    let desk = Desk::at(
        std::env::temp_dir().join("jev-pilot-test-desk-key-contained"),
        std::sync::mpsc::channel().1,
        vec![("account number".into(), "0012".into())],
        Duration::from_millis(20),
    )
    .expect("a desk");
    assert_eq!(
        desk.supplied(&account, &[&account]),
        Some("0012"),
        "containment still names a field"
    );
}

/// Two fields can read the same ("Why — empty"), so a question about what to
/// type names the field by its number among the fields, as `type_text <n>`
/// does, and lists them; words given back go into that one field.
#[test]
fn a_question_about_what_to_type_names_the_field_by_its_number() {
    use jev_pilot::device::{Command, Device, Performed};
    use jev_pilot::pilot::{Judge, Pilot, Writing};
    use jev_pilot::platform::{Android, Platform};
    use jev_pilot::snapshot::{Bounds, Element, Snapshot};
    use jev_pilot::step::{StepAnswers, StepQuestions};
    use std::rc::Rc;

    struct TwoWhys(Vec<Command>);
    impl Device for TwoWhys {
        type Error = std::convert::Infallible;
        fn platform(&self) -> &dyn Platform {
            &Android
        }
        fn observe(&mut self) -> Result<Snapshot, Self::Error> {
            Ok(Snapshot::new(
                (0..2)
                    .map(|n| Element {
                        label: "Why".into(),
                        detail: Some("empty".into()),
                        editable: true,
                        bounds: Bounds::from_origin_size(0, n * 60, 100, 30),
                    })
                    .collect(),
            )
            .expect("a screen"))
        }
        fn perform(&mut self, command: &Command) -> Result<Performed, Self::Error> {
            self.0.push(command.clone());
            Ok(Performed::Done)
        }
    }
    struct TypesIntoTheSecond(std::cell::Cell<bool>);
    impl Judge for TypesIntoTheSecond {
        type Error = std::convert::Infallible;
        fn evaluate(
            &self,
            _state: serde_json::Value,
            _questions: &StepQuestions<'_>,
        ) -> Result<StepAnswers, Self::Error> {
            let first = !self.0.replace(true);
            let operation = if first { "type_text" } else { "done" };
            Ok(serde_json::from_value(serde_json::json!({
                "operation": { "type": "choice", "choice": operation, "confidence": 0.99 },
                "type_field": { "type": "choice", "choice": "A2", "confidence": 0.99 },
                "goal_met": { "type": "score", "score": if first { 0.2 } else { 1.9 }, "confidence": 0.9 },
                "is_error_screen": { "type": "noul", "noul": 0.01 },
            }))
            .expect("parses"))
        }
    }

    let (dir, sender, desk) = desk("jev-pilot-test-desk-field-number");
    let reader = std::thread::spawn({
        let ask = dir.join("ask.json");
        let answer = dir.join("answer.json");
        move || {
            for _ in 0..500 {
                if let Ok(raw) = std::fs::read_to_string(&ask)
                    && let Ok(asked) = serde_json::from_str::<serde_json::Value>(&raw)
                {
                    std::fs::write(&answer, r#"{"text":"identity issue"}"#).expect("answered");
                    sender.send(String::new()).expect("nudged");
                    return asked;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("nothing was asked");
        }
    });
    let desk = Rc::new(desk);
    let writing = Rc::clone(&desk);
    let mut pilot = Pilot::new(
        TwoWhys(Vec::new()),
        TypesIntoTheSecond(std::cell::Cell::new(false)),
    )
    .writing_with(move |request: &Writing<'_>| writing.compose(request));

    pilot.pursue("Give the reason").expect("the run completes");
    let asked = reader.join().expect("the question was read");

    assert_eq!(asked["kind"], "what_to_type");
    assert_eq!(asked["field_number"], 1, "{asked}");
    assert_eq!(
        asked["fields"],
        serde_json::json!(["Why — empty", "Why — empty"]),
        "{asked}"
    );
    let typed: Vec<String> = pilot
        .device()
        .0
        .iter()
        .filter_map(|command| match command {
            Command::TypeText { text, .. } => Some(text.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(typed, ["identity issue"]);
}

/// A step as the loop reports it, with nothing on screen worth recording.
fn a_step(index: u32) -> jev_pilot::pilot::StepReport<'static> {
    use jev_pilot::judgment::{Confidence, Progress};
    jev_pilot::pilot::StepReport {
        index,
        rows: vec!["Settings".to_owned()],
        says: vec!["Welcome".to_owned()],
        unavailable: Vec::new(),
        repeating: None,
        app: Some("com.example"),
        url: None,
        chosen: None,
        secret: None,
        operation_confidence: Confidence::new(0.8).expect("valid"),
        target_confidence: None,
        goal_met: Progress::UnderWay,
        is_error_screen: 0.1,
        outcome: None,
        acted: false,
        read_ms: 5,
        step_ms: 9,
        waited_ms: 0,
        judged_ms: 3,
        settled_ms: 0,
    }
}

/// Each step a run takes is one JSON line in `steps.jsonl`, the transcript an
/// outside program reads to see where a run has got to.
#[test]
fn a_step_is_recorded_as_one_line_of_the_transcript() {
    let (dir, _sender, desk) = desk("jev-pilot-test-desk-record");

    desk.record(&a_step(1));
    desk.record(&a_step(2));

    let transcript = std::fs::read_to_string(dir.join("steps.jsonl")).expect("a transcript");
    let lines: Vec<serde_json::Value> = transcript
        .lines()
        .map(|line| serde_json::from_str(line).expect("one JSON value per line"))
        .collect();
    assert_eq!(lines.len(), 2, "{transcript}");
    assert_eq!(lines[1]["step"], 2);
    assert_eq!(lines[1]["app"], "com.example");
    assert_eq!(lines[1]["rows"], serde_json::json!(["Settings"]));
    assert_eq!(lines[1]["screen_says"], serde_json::json!(["Welcome"]));
    assert_eq!(lines[1]["goal_met"], "under way");
    assert_eq!(lines[1]["acted"], false);
}

/// A run that ends writes down how, once, in `ending.json`, and takes away any
/// question it left, which nobody is now there to answer.
#[test]
fn a_run_that_ends_leaves_its_ending_on_the_desk() {
    use jev_pilot::desk::Closing;
    use jev_pilot::pilot::Ending;

    let (dir, _sender, desk) = desk("jev-pilot-test-desk-close");
    std::fs::write(dir.join("ask.json"), r#"{"kind":"which_action"}"#).expect("asked");

    desk.close(&Closing::Ended {
        ending: &Ending::OutOfSteps { limit: 3 },
        actions: 2,
        keys: None,
        spent: None,
    });

    let ending: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("ending.json")).expect("an ending"))
            .expect("JSON");
    assert_eq!(ending["ending"], "OutOfSteps { limit: 3 }");
    assert_eq!(ending["actions"], 2);
    assert!(ending.get("note").is_none(), "{ending}");
    assert!(!dir.join("ask.json").exists(), "the question it left");
}

/// A run given keys to press says how many went in, for whatever started it
/// to check, in the record and to a reader alike.
#[test]
fn an_ending_says_how_many_keys_went_in() {
    use jev_pilot::desk::{Attendant, Closing, DeskState};
    use jev_pilot::pilot::{Ending, KeysEntered};

    let dir = std::env::temp_dir().join("jev-pilot-test-desk-close-keys");
    let attendant = Attendant::fresh(dir).expect("a desk");
    let (dir, _sender, desk) = desk("jev-pilot-test-desk-close-keys");

    desk.close(&Closing::Ended {
        ending: &Ending::OutOfSteps { limit: 3 },
        actions: 3,
        keys: Some(KeysEntered { entered: 3, of: 6 }),
        spent: None,
    });

    let ending: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("ending.json")).expect("an ending"))
            .expect("JSON");
    assert_eq!(ending["keys"], serde_json::json!({ "entered": 3, "of": 6 }));
    let DeskState::Over(said) = attendant.standing() else {
        panic!("the run is over");
    };
    assert!(said.contains("keys   : 3 of 6 entered"), "{said}");
}

/// A goal met before anything was done is often a stale screen left by an
/// earlier run, so the ending says so.
#[test]
fn an_ending_with_nothing_done_says_so() {
    use jev_pilot::act::Outcome;
    use jev_pilot::desk::Closing;
    use jev_pilot::pilot::Ending;

    let (dir, _sender, desk) = desk("jev-pilot-test-desk-close-idle");

    desk.close(&Closing::Ended {
        ending: &Ending::Finished(Outcome::Achieved),
        actions: 0,
        keys: None,
        spent: None,
    });

    let ending: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("ending.json")).expect("an ending"))
            .expect("JSON");
    assert_eq!(ending["ending"], "Finished(Achieved)");
    assert!(
        ending["note"]
            .as_str()
            .unwrap_or_default()
            .contains("nothing was done"),
        "{ending}"
    );
}

/// A run that starts on a desk an earlier run used starts it clean: a question,
/// an answer, steps or an ending left there belong to that run, and read as
/// this one's they would answer the wrong impasse or end a run before it began.
#[test]
fn a_run_that_starts_on_a_used_desk_finds_nothing_of_the_last_one() {
    let dir = std::env::temp_dir().join("jev-pilot-test-desk-used");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a desk");
    for (name, left) in [
        ("ask.json", r#"{"kind":"which_action","step":7}"#),
        ("answer.json", r#"{"operation":"tap"}"#),
        ("steps.jsonl", "{\"step\":7}\n"),
        ("ending.json", r#"{"ending":"ErrorScreen","actions":4}"#),
    ] {
        std::fs::write(dir.join(name), left).expect("left by the last run");
    }

    let (_sender, typed) = std::sync::mpsc::channel();
    let _desk = Desk::at(dir.clone(), typed, Vec::new(), Duration::from_secs(30)).expect("a desk");

    for name in ["ask.json", "answer.json", "steps.jsonl", "ending.json"] {
        assert!(!dir.join(name).exists(), "{name} from the last run");
    }
}

/// An impasse as a run on a phone would put it.
fn an_impasse_and_choose(desk: &Desk) -> std::io::Result<jev_pilot::pilot::Resolution> {
    use jev_pilot::act::{Indecision, Operation};
    use jev_pilot::judgment::Confidence;
    use jev_pilot::pilot::Impasse;

    let rows = vec!["Settings".to_owned(), "Wi-Fi".to_owned()];
    desk.choose(&Impasse {
        goal: "Open Wi-Fi",
        step: 2,
        because: &Indecision::Covered,
        leaning: Operation::Tap,
        operation_confidence: Confidence::new(0.5).expect("valid"),
        target_confidence: None,
        alternatives: &[],
        rows: &rows,
        covered: &[],
        keyboard_open: false,
        unavailable: &[],
        fields: &[],
        tabs: &[],
        destinations: &[],
        says: &[],
        operations: &[Operation::Tap, Operation::Back],
        previous: None,
        lately: &[],
    })
}

/// Wait, briefly, for the attendant to see the run asking.
fn asked(attendant: &jev_pilot::desk::Attendant) -> String {
    use jev_pilot::desk::DeskState;

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if let DeskState::Asking(question) = attendant.standing() {
            return question;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the run never asked");
}

/// Both ends of one desk: what the run asks is what the attendant sees, and
/// what the attendant answers is what the run gets, with no file written by
/// hand in between.
#[test]
fn a_question_asked_by_a_run_is_what_the_attendant_sees_and_its_answer_is_what_the_run_gets() {
    use jev_pilot::act::Operation;
    use jev_pilot::desk::Attendant;
    use jev_pilot::pilot::Resolution;

    let dir = std::env::temp_dir().join("jev-pilot-test-desk-both-ends");
    let _ = std::fs::remove_dir_all(&dir);
    let attendant = Attendant::fresh(dir.clone()).expect("a desk");
    let (sender, typed) = std::sync::mpsc::channel();
    let run = std::thread::spawn(move || {
        let desk = Desk::at(dir, typed, Vec::new(), Duration::from_secs(30)).expect("a desk");
        an_impasse_and_choose(&desk)
    });

    let question = asked(&attendant);
    let question: serde_json::Value = serde_json::from_str(&question).expect("JSON");
    assert_eq!(question["kind"], "which_action");
    assert_eq!(question["rows"], serde_json::json!(["Settings", "Wi-Fi"]));

    attendant
        .answer(&serde_json::json!({"operation": "back"}), || {
            sender.send(String::new()).expect("nudged");
        })
        .expect("answered");

    let resolution = run.join().expect("the run").expect("an answer");
    assert_eq!(
        resolution,
        Resolution::Choose {
            operation: Operation::Back,
            target: None
        }
    );
}

/// Answering must not come straight back with the question just answered.
/// The run takes the answer off its desk in its own time, so for a moment the
/// old question is still lying there, and a caller told to answer it again
/// would answer it for ever. The next question, though, is news.
#[test]
fn the_answered_question_is_not_handed_back_but_the_next_one_is() {
    use jev_pilot::desk::{Attendant, DeskState};

    let dir = std::env::temp_dir().join("jev-pilot-test-desk-answered");
    let attendant = Attendant::fresh(dir.clone()).expect("a desk");
    // Written as the run writes it, which is the desk's documented format.
    std::fs::write(dir.join("ask.json"), r#"{"kind":"which_action","step":3}"#).expect("asked");

    let answered = attendant
        .answer(&serde_json::json!({"operation": "tap", "target": 1}), || ())
        .expect("answered");

    assert_eq!(attendant.standing_after(&answered), DeskState::Working);
    std::fs::write(dir.join("ask.json"), r#"{"kind":"which_action","step":4}"#).expect("asked");
    let DeskState::Asking(question) = attendant.standing_after(&answered) else {
        panic!("the next question should come back");
    };
    assert!(question.contains("\"step\":4"), "{question}");
}

/// A question still being written is not a question yet. The run writes it in
/// place, and a look that lands before its words arrive must not hand back an
/// empty one.
#[test]
fn a_question_half_written_is_not_handed_out() {
    use jev_pilot::desk::{Attendant, DeskState};

    let dir = std::env::temp_dir().join("jev-pilot-test-desk-half-written");
    let attendant = Attendant::fresh(dir.clone()).expect("a desk");
    std::fs::write(dir.join("ask.json"), "").expect("begun");

    assert_eq!(attendant.standing(), DeskState::Working);
}

/// A run that has ended is over as its desk shows it, with how it went, and
/// its steps are still there to read.
/// Whoever watches the folder reads a file the moment it is there, so it has
/// to be there whole.
#[test]
fn a_file_on_the_desk_is_never_seen_half_written() {
    let dir = std::env::temp_dir().join(format!("jev-pilot-test-whole-{}", std::process::id()));
    let attendant = jev_pilot::desk::Attendant::fresh(dir.clone()).expect("a desk");
    let done = std::sync::atomic::AtomicBool::new(false);
    let answer = serde_json::json!({ "operation": "type_text", "text": "a".repeat(200_000) });

    let torn = std::thread::scope(|scope| {
        let watching = scope.spawn(|| {
            let mut torn = 0;
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                if let Ok(raw) = std::fs::read_to_string(dir.join("answer.json")) {
                    torn += usize::from(serde_json::from_str::<serde_json::Value>(&raw).is_err());
                }
            }
            torn
        });
        for _ in 0..200 {
            attendant.answer(&answer, || {}).expect("written");
        }
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        watching.join().expect("it watched")
    });

    assert_eq!(torn, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_ended_run_is_over_with_its_ending_and_its_steps() {
    use jev_pilot::desk::{Attendant, Closing, DeskState};
    use jev_pilot::pilot::Ending;

    let dir = std::env::temp_dir().join("jev-pilot-test-desk-over");
    let attendant = Attendant::fresh(dir.clone()).expect("a desk");
    let (_sender, typed) = std::sync::mpsc::channel();
    let desk = Desk::at(dir, typed, Vec::new(), Duration::from_secs(30)).expect("a desk");
    assert_eq!(attendant.steps(), None, "no steps yet");

    desk.record(&a_step(1));
    desk.close(&Closing::Ended {
        ending: &Ending::OutOfSteps { limit: 1 },
        actions: 1,
        keys: None,
        spent: None,
    });

    let DeskState::Over(how) = attendant.standing() else {
        panic!("it is over");
    };
    assert!(how.contains("ending : OutOfSteps { limit: 1 }"), "{how}");
    let steps = attendant.steps().expect("steps");
    assert!(steps.contains("\"step\":1"), "{steps}");
}

/// A run that ends without its goal says on the desk how its steps went and
/// which claims were last judged false, beside its ending.
#[test]
fn an_unfinished_run_says_how_its_steps_went_and_what_still_failed() {
    use jev_pilot::desk::{Attendant, Closing, DeskState};
    use jev_pilot::pilot::{Ending, Spent};

    let dir = std::env::temp_dir().join("jev-pilot-test-desk-spent");
    let attendant = Attendant::fresh(dir.clone()).expect("a desk");
    let (_sender, typed) = std::sync::mpsc::channel();
    let desk = Desk::at(dir.clone(), typed, Vec::new(), Duration::from_secs(30)).expect("a desk");

    desk.close(&Closing::Ended {
        ending: &Ending::OutOfSteps { limit: 5 },
        actions: 1,
        keys: None,
        spent: Some(&Spent {
            steps: 6,
            waits: 2,
            verdicts_refused: 3,
            unmet: vec!["The page shows \"Entities and how they relate\"".into()],
        }),
    });

    let DeskState::Over(how) = attendant.standing() else {
        panic!("it is over");
    };
    assert!(how.contains("ending : OutOfSteps { limit: 5 }"), "{how}");
    assert!(
        how.contains("spent  : 6 steps: 2 waited, 3 verdicts refused"),
        "{how}"
    );
    assert!(
        how.contains("unmet  : The page shows \"Entities and how they relate\""),
        "{how}"
    );
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("ending.json")).expect("written"))
            .expect("json");
    assert_eq!(
        record["spent"],
        serde_json::json!({"steps": 6, "waits": 2, "verdicts_refused": 3})
    );
    assert_eq!(
        record["unmet"],
        serde_json::json!(["The page shows \"Entities and how they relate\""])
    );
}

/// A question taken away because nobody will answer it (the run was stopped)
/// goes with any answer to it, so nothing reading the desk afterwards takes
/// them for a live impasse.
#[test]
fn a_withdrawn_question_is_gone_with_its_answer() {
    use jev_pilot::desk::{Attendant, DeskState};

    let dir = std::env::temp_dir().join("jev-pilot-test-desk-withdrawn");
    let attendant = Attendant::fresh(dir.clone()).expect("a desk");
    std::fs::write(dir.join("ask.json"), r#"{"kind":"which_action"}"#).expect("asked");
    attendant
        .answer(&serde_json::json!({"operation": "back"}), || ())
        .expect("answered");

    attendant.withdraw();

    assert_eq!(attendant.standing(), DeskState::Working);
    assert!(!dir.join("answer.json").exists(), "the answer to it");
}

/// A fresh desk is made when there is none, as a first run needs, and one an
/// earlier run left is emptied: its question, answer, steps and ending all
/// belong to that run.
#[test]
fn a_fresh_desk_holds_nothing_of_an_earlier_run() {
    use jev_pilot::desk::{Attendant, DeskState};

    let dir = std::env::temp_dir().join("jev-pilot-test-desk-fresh");
    let _ = std::fs::remove_dir_all(&dir);
    let attendant = Attendant::fresh(dir.clone()).expect("made");
    assert!(dir.is_dir());
    for (name, left) in [
        ("ask.json", r#"{"kind":"which_action","step":7}"#),
        ("answer.json", r#"{"operation":"tap"}"#),
        ("steps.jsonl", "{\"step\":7}\n"),
        ("ending.json", r#"{"ending":"ErrorScreen","actions":4}"#),
    ] {
        std::fs::write(dir.join(name), left).expect("left by the last run");
    }

    let again = Attendant::fresh(dir.clone()).expect("emptied");

    assert_eq!(again.standing(), DeskState::Working);
    assert_eq!(again.steps(), None);
    assert!(
        !dir.join("answer.json").exists(),
        "an answer meant for the last run"
    );
    assert_eq!(attendant.dir(), dir.as_path());
}

/// A run that fails (its device went away, the judge could not be reached,
/// nobody answered its question) writes down why, so whatever is answering
/// hears that it is over and why rather than waiting on a run that is gone.
#[test]
fn a_run_that_fails_leaves_an_ending_that_says_why() {
    use jev_pilot::desk::{Attendant, Closing, DeskState};

    let dir = std::env::temp_dir().join("jev-pilot-test-desk-failed");
    let attendant = Attendant::fresh(dir.clone()).expect("a desk");
    let (_sender, typed) = std::sync::mpsc::channel();
    let desk = Desk::at(dir.clone(), typed, Vec::new(), Duration::from_secs(30)).expect("a desk");
    std::fs::write(dir.join("ask.json"), r#"{"kind":"which_action"}"#).expect("asked");

    desk.close(&Closing::Failed(&"escalation: nobody answered within 300s"));

    let ending: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("ending.json")).expect("an ending"))
            .expect("JSON");
    assert_eq!(ending["failed"], "escalation: nobody answered within 300s");
    let DeskState::Over(how) = attendant.standing() else {
        panic!("a failed run is over");
    };
    assert!(
        how.contains("failed : escalation: nobody answered within 300s"),
        "{how}"
    );
}
