//! Secret references: a run types a password, a PIN or a one-time code that
//! nobody driving it ever sees.

use jev_pilot::act::Indecision;
use jev_pilot::device::{Command, Device, Performed};
use jev_pilot::pilot::{Ending, Impasse, Judge, Pilot, Resolution, StepReport, Writing};
use jev_pilot::platform::Android;
use jev_pilot::platform::Platform;
use jev_pilot::secret::{
    self, GenerateError, MemoryStore, Name, Providers, Resolve, Resolver, Rules, SecretValue,
    Shape, Store, Symbols, Typed,
};
use jev_pilot::snapshot::{Bounds, Element, Snapshot};
use jev_pilot::step::{StepAnswers, StepQuestions};
use std::cell::RefCell;
use std::convert::Infallible;
use std::rc::Rc;
use std::time::Duration;

/// A value no output may ever contain.
const VALUE: &str = "hunter2-Zq9!";

fn name(raw: &str) -> Name {
    Name::new(raw).expect("a valid name")
}

fn store_with(raw: &str, value: &str) -> MemoryStore {
    let store = MemoryStore::default();
    store
        .set(&name(raw), &SecretValue::new(value.to_owned()))
        .expect("stored");
    store
}

// ---------------------------------------------------------------- references

#[test]
fn a_reference_names_a_secret() {
    match secret::parse("secret:dbp/ana-cruz/bank-password").expect("parses") {
        Typed::Secret(found) => assert_eq!(found.as_str(), "dbp/ana-cruz/bank-password"),
        other @ Typed::Literal(_) => panic!("expected a reference, got {other:?}"),
    }
}

#[test]
fn ordinary_words_are_typed_as_they_are() {
    assert_eq!(
        secret::parse("fifty pesos").expect("parses"),
        Typed::Literal("fifty pesos".into())
    );
}

/// "secret::" is how words that really start with "secret:" are written.
#[test]
fn a_doubled_colon_types_the_prefix_itself() {
    assert_eq!(
        secret::parse("secret::not-a-reference").expect("parses"),
        Typed::Literal("secret:not-a-reference".into())
    );
}

#[test]
fn a_reference_to_a_badly_formed_name_is_refused_without_repeating_it() {
    for bad in [
        "secret:",
        "secret:Upper",
        "secret:has space",
        "secret:/leading",
        "secret:a/../b",
        "secret:trailing/",
        "secret:a//b",
    ] {
        let error = secret::parse(bad).expect_err(bad);
        let said = error.to_string();
        let raw = bad.trim_start_matches("secret:");
        assert!(
            raw.is_empty() || !said.contains(raw),
            "{bad}: the error repeats what was given: {said}"
        );
    }
    assert!(Name::new(&"a".repeat(129)).is_err());
    assert!(Name::new("dbp/console/presenter-password").is_ok());
    assert!(Name::new("a.b_c-d/e1").is_ok());
}

#[test]
fn a_reference_is_shown_by_its_name_alone() {
    assert_eq!(name("pin").shown(), "\u{2039}secret:pin\u{203a}");
}

#[test]
fn a_value_never_prints() {
    let value = SecretValue::new(VALUE.to_owned());
    let debugged = format!("{value:?}");
    assert!(!debugged.contains(VALUE), "{debugged}");
    assert_eq!(value.expose(), VALUE);
}

#[test]
fn redacting_replaces_every_occurrence_with_the_reference() {
    let value = SecretValue::new(VALUE.to_owned());
    let said = secret::redact(
        &format!("the field now holds \u{201c}{VALUE}\u{201d} ({VALUE})"),
        &value,
        &name("pw"),
    );
    assert!(!said.contains(VALUE), "{said}");
    assert!(said.contains("\u{2039}secret:pw\u{203a}"), "{said}");
}

// ---------------------------------------------------------------- the store

#[test]
fn the_memory_store_keeps_lists_and_forgets() {
    let store = store_with("dbp/a/bank-password", "one");
    store
        .set(
            &name("dbp/b/bank-password"),
            &SecretValue::new("two".into()),
        )
        .expect("stored");
    store
        .set(
            &name("dbp/a/bank-password"),
            &SecretValue::new("three".into()),
        )
        .expect("replaced");

    let got = store.get(&name("dbp/a/bank-password")).expect("read");
    assert_eq!(got.map(|v| v.expose().to_owned()).as_deref(), Some("three"));
    let names: Vec<String> = secret::listed(&store, "dbp/")
        .expect("listed")
        .iter()
        .map(|n| n.as_str().to_owned())
        .collect();
    assert_eq!(names, ["dbp/a/bank-password", "dbp/b/bank-password"]);
    assert_eq!(
        secret::listed(&store, "other/").expect("listed"),
        Vec::<Name>::new()
    );

    assert!(store.remove(&name("dbp/a/bank-password")).expect("removed"));
    assert!(!store.remove(&name("dbp/a/bank-password")).expect("absent"));
    assert!(
        store
            .get(&name("dbp/a/bank-password"))
            .expect("read")
            .is_none()
    );
}

// ---------------------------------------------------------------- providers

fn sh(script: &str) -> Vec<String> {
    vec!["/bin/sh".into(), "-c".into(), script.into()]
}

fn resolver_with(store: MemoryStore, providers: &[(&str, Vec<String>)]) -> Resolver<MemoryStore> {
    let mut configured = Providers::default();
    for (raw, command) in providers {
        configured.set(&name(raw), command.clone());
    }
    Resolver::new(store, configured).timing_out_after(Duration::from_millis(500))
}

#[test]
#[cfg_attr(not(unix), ignore = "the test providers run through sh")]
fn the_store_is_asked_first_then_a_provider_of_the_same_name() {
    let resolver = resolver_with(
        store_with("both", "from-the-store"),
        &[
            ("both", sh("printf from-the-provider")),
            ("code", sh("printf '  123456 \\n'")),
        ],
    );
    assert_eq!(
        resolver.resolve(&name("both")).expect("found").expose(),
        "from-the-store"
    );
    assert_eq!(
        resolver.resolve(&name("code")).expect("ran").expose(),
        "123456"
    );
}

#[test]
fn a_secret_nobody_has_names_the_reference() {
    let resolver = resolver_with(MemoryStore::default(), &[]);
    let said = resolver
        .resolve(&name("dbp/x/sms-code"))
        .expect_err("missing")
        .to_string();
    assert!(said.contains("secret:dbp/x/sms-code"), "{said}");
}

#[test]
#[cfg_attr(not(unix), ignore = "the test providers run through sh")]
fn a_failing_provider_names_the_reference_and_never_what_it_printed() {
    let resolver = resolver_with(
        MemoryStore::default(),
        &[
            (
                "fails",
                sh(&format!("printf '{VALUE}'; echo '{VALUE}' >&2; exit 3")),
            ),
            ("empty", sh("printf '   '")),
            ("reads-stdin", sh("cat")),
            ("slow", sh("sleep 5; printf late")),
            ("missing", vec!["/nonexistent/jev-pilot-provider".into()]),
        ],
    );
    for raw in ["fails", "empty", "reads-stdin", "slow", "missing"] {
        let said = resolver.resolve(&name(raw)).expect_err(raw).to_string();
        assert!(said.contains(&format!("secret:{raw}")), "{raw}: {said}");
        assert!(!said.contains(VALUE), "{raw}: {said}");
    }
    let slow = resolver
        .resolve(&name("slow"))
        .expect_err("slow")
        .to_string();
    assert!(slow.contains("timed out"), "{slow}");
}

#[test]
fn providers_survive_being_written_and_read_back() {
    let dir = std::env::temp_dir().join(format!("jev-pilot-providers-{}", std::process::id()));
    let path = dir.join("providers.json");
    let mut providers = Providers::default();
    providers.set(
        &name("dbp/a/sms-code"),
        vec!["/usr/bin/node".into(), "/x.js".into(), "sms".into()],
    );
    providers.set(&name("dbp/a/email-code"), vec!["/usr/bin/true".into()]);
    providers.save(&path).expect("saved");

    let mut back = Providers::load(&path).expect("loaded");
    assert_eq!(
        back.command(&name("dbp/a/sms-code")),
        Some(
            &[
                "/usr/bin/node".to_owned(),
                "/x.js".to_owned(),
                "sms".to_owned()
            ][..]
        )
    );
    assert_eq!(back.names("dbp/a/").len(), 2);
    assert!(back.remove(&name("dbp/a/email-code")));
    assert!(!back.remove(&name("dbp/a/email-code")));
    assert_eq!(
        Providers::load(&dir.join("absent.json"))
            .expect("empty")
            .names(""),
        Vec::<Name>::new()
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// Needs a logged-in macOS session, and adds then removes one item.
#[test]
#[ignore = "touches the real login Keychain"]
#[cfg(target_os = "macos")]
fn the_keychain_keeps_lists_and_forgets() {
    let store = secret::Keychain;
    let test = name("jev-pilot-test/keychain-roundtrip");
    store
        .set(&test, &SecretValue::new(VALUE.to_owned()))
        .expect("stored");
    assert_eq!(
        store.get(&test).expect("read").expect("there").expose(),
        VALUE
    );
    assert!(
        secret::listed(&store, "jev-pilot-test/")
            .expect("listed")
            .contains(&test),
        "listed"
    );
    assert!(store.remove(&test).expect("removed"));
    assert!(store.get(&test).expect("read").is_none());
}

// ---------------------------------------------------------------- the run

/// A login form: a username field, a password field, and a button.
struct Login {
    typed: Vec<String>,
    /// Which rows are marked as password fields.
    protected: Vec<bool>,
    /// What the device says the last command did.
    /// Whether typing fails, with an error that repeats the text.
    breaks: bool,
}

impl Login {
    fn new(protected: Vec<bool>) -> Self {
        Self {
            typed: Vec::new(),
            protected,
            breaks: false,
        }
    }
}

#[derive(Debug)]
struct Broke(String);

impl core::fmt::Display for Broke {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "adb shell input text {} failed", self.0)
    }
}

impl core::error::Error for Broke {}

impl Device for Login {
    type Error = Broke;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Broke> {
        let field = |label: &str, top| Element {
            label: label.into(),
            detail: Some("empty".into()),
            editable: true,
            bounds: Bounds::from_origin_size(0, top, 400, 80),
        };
        Ok(Snapshot::new(vec![
            field("Username", 0),
            field("Password", 100),
            Element {
                label: format!("Log in ({} typed)", self.typed.len()).into(),
                detail: None,
                editable: false,
                bounds: Bounds::from_origin_size(0, 300, 400, 80),
            },
        ])
        .expect("a screen")
        .with_protected(self.protected.clone()))
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Broke> {
        if let Command::TypeText { text, .. } = command {
            if self.breaks {
                return Err(Broke(text.to_string()));
            }
            self.typed.push(text.to_string());
            return Ok(Performed::Said(
                format!("the field now holds \u{201c}{text}\u{201d}").into(),
            ));
        }
        Ok(Performed::Done)
    }
}

/// Replies from a script and keeps every state it was shown.
struct Recording {
    seen: Rc<RefCell<Vec<serde_json::Value>>>,
    turns: RefCell<Vec<serde_json::Value>>,
}

impl Judge for Recording {
    type Error = Infallible;
    fn evaluate(
        &self,
        state: serde_json::Value,
        _questions: &StepQuestions<'_>,
    ) -> Result<StepAnswers, Infallible> {
        self.seen.borrow_mut().push(state);
        let next = self.turns.borrow_mut().remove(0);
        Ok(serde_json::from_value(next).expect("scripted answer parses"))
    }
}

fn answer(
    operation: &str,
    target: Option<&str>,
    field: Option<&str>,
    goal_met: f64,
) -> serde_json::Value {
    let mut turn = serde_json::json!({
        "operation": { "type": "choice", "choice": operation, "confidence": 0.99 },
        "goal_met": { "type": "score", "score": goal_met, "confidence": 0.9 },
        "is_error_screen": { "type": "noul", "noul": 0.01 },
    });
    if let Some(row) = target {
        turn["tap_target"] =
            serde_json::json!({ "type": "choice", "choice": row, "confidence": 0.99 });
    }
    if let Some(row) = field {
        turn["type_field"] =
            serde_json::json!({ "type": "choice", "choice": row, "confidence": 0.99 });
    }
    turn
}

fn scripted(turns: Vec<serde_json::Value>) -> (Recording, Rc<RefCell<Vec<serde_json::Value>>>) {
    let seen = Rc::new(RefCell::new(Vec::new()));
    (
        Recording {
            seen: Rc::clone(&seen),
            turns: RefCell::new(turns),
        },
        seen,
    )
}

/// Everything a run said about itself, as text: each step report, whatever
/// the judge was shown, and the ending.
fn everything_said(reports: &[String], seen: &[serde_json::Value], ending: &str) -> String {
    let mut all = reports.join("\n");
    for state in seen {
        all.push_str(&state.to_string());
    }
    all.push_str(ending);
    all
}

fn report_text(step: &StepReport<'_>) -> String {
    format!("{step:?} {:?}", step.secret)
}

/// The password goes into the field the screen marks as one, and nothing
/// the run says about itself carries it.
#[test]
fn a_secret_is_typed_into_a_password_field_and_said_only_by_its_name() {
    let (judge, seen) = scripted(vec![
        answer("type_text", None, Some("A2"), 0.02),
        answer("done", None, None, 0.97),
    ]);
    let reports = Rc::new(RefCell::new(Vec::new()));
    let kept = Rc::clone(&reports);
    let mut pilot = Pilot::new(Login::new(vec![false, true, false]), judge)
        .resolving_secrets(resolver_with(store_with("pw", VALUE), &[]))
        .watching(move |step: &StepReport<'_>| kept.borrow_mut().push(report_text(step)))
        .writing_with(|_: &Writing<'_>| Ok::<_, Infallible>(Box::<str>::from("secret:pw")));

    let ending = pilot.pursue("log in").expect("the run completes");

    assert_eq!(pilot.device().typed, [VALUE], "the value itself was typed");
    let said = everything_said(&reports.borrow(), &seen.borrow(), &format!("{ending:?}"));
    assert!(!said.contains(VALUE), "{said}");
    assert!(said.contains("\u{2039}secret:pw\u{203a}"), "{said}");
}

/// A password once landed in "First name". A secret goes only where the
/// screen says a password goes; anywhere else the run stops to ask.
#[test]
fn a_secret_is_never_typed_into_a_field_not_marked_as_a_password() {
    let asked = Rc::new(RefCell::new(Vec::new()));
    let heard = Rc::clone(&asked);
    let (judge, _) = scripted(vec![answer("type_text", None, Some("A1"), 0.02)]);
    let mut pilot = Pilot::new(Login::new(vec![false, true, false]), judge)
        .resolving_secrets(resolver_with(store_with("pw", VALUE), &[]))
        .escalating_to(move |impasse: &Impasse<'_>| {
            heard.borrow_mut().push(impasse.because.to_string());
            Ok::<_, Infallible>(Resolution::Stop)
        })
        .writing_with(|_: &Writing<'_>| Ok::<_, Infallible>(Box::<str>::from("secret:pw")));

    let ending = pilot.pursue("log in").expect("the run completes");

    assert!(
        pilot.device().typed.is_empty(),
        "{:?}",
        pilot.device().typed
    );
    assert!(
        matches!(
            ending,
            Ending::Uncertain {
                because: Indecision::NotASecretField { .. }
            }
        ),
        "{ending:?}"
    );
    let asked = asked.borrow();
    assert_eq!(asked.len(), 1, "it asked: {asked:?}");
    assert!(
        asked[0].contains("\u{2039}secret:pw\u{203a}"),
        "{}",
        asked[0]
    );
    assert!(!format!("{ending:?}").contains(VALUE));
}

/// Words that start with the prefix are typed as written once unescaped,
/// and like any words they may go into any field.
#[test]
fn an_escaped_literal_is_typed_without_its_extra_colon() {
    let (judge, _) = scripted(vec![
        answer("type_text", None, Some("A1"), 0.02),
        answer("done", None, None, 0.97),
    ]);
    let mut pilot = Pilot::new(Login::new(vec![false, true, false]), judge)
        .writing_with(|_: &Writing<'_>| Ok::<_, Infallible>(Box::<str>::from("secret::agent")));

    pilot.pursue("log in").expect("the run completes");

    assert_eq!(pilot.device().typed, ["secret:agent"]);
}

#[test]
fn a_missing_secret_stops_the_run_naming_the_reference() {
    let (judge, _) = scripted(vec![answer("type_text", None, Some("A2"), 0.02)]);
    let mut pilot = Pilot::new(Login::new(vec![false, true, false]), judge)
        .resolving_secrets(resolver_with(MemoryStore::default(), &[]))
        .writing_with(|_: &Writing<'_>| Ok::<_, Infallible>(Box::<str>::from("secret:dbp/x/pw")));

    let error = pilot.pursue("log in").expect_err("the run stops");

    assert!(error.to_string().contains("secret:dbp/x/pw"), "{error}");
    assert_eq!(pilot.device().typed, [] as [String; 0]);
}

#[test]
fn a_run_with_no_secret_store_says_so_rather_than_typing_the_reference() {
    let (judge, _) = scripted(vec![answer("type_text", None, Some("A2"), 0.02)]);
    let mut pilot = Pilot::new(Login::new(vec![false, true, false]), judge)
        .writing_with(|_: &Writing<'_>| Ok::<_, Infallible>(Box::<str>::from("secret:pw")));

    let error = pilot.pursue("log in").expect_err("the run stops");

    assert!(error.to_string().contains("secret:pw"), "{error}");
    assert!(
        pilot.device().typed.is_empty(),
        "the reference itself was not typed"
    );
}

/// adb puts the text it was given in its own error; that error must not
/// reach the run's.
#[test]
fn a_device_failing_to_type_a_secret_does_not_repeat_it() {
    let (judge, _) = scripted(vec![answer("type_text", None, Some("A2"), 0.02)]);
    let mut device = Login::new(vec![false, true, false]);
    device.breaks = true;
    let mut pilot = Pilot::new(device, judge)
        .resolving_secrets(resolver_with(store_with("pw", VALUE), &[]))
        .writing_with(|_: &Writing<'_>| Ok::<_, Infallible>(Box::<str>::from("secret:pw")));

    let error = pilot.pursue("log in").expect_err("the run stops");

    let said = format!("{error} {error:?}");
    assert!(!said.contains(VALUE), "{said}");
    assert!(said.contains("secret:pw"), "{said}");
}

/// A field that shows what is in it as dots says how many characters it
/// holds: more than were typed means typing added to what was there.
struct Dotted {
    typed: usize,
    shows: usize,
}

impl Device for Dotted {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        Ok(Snapshot::new(vec![
            Element {
                label: if self.typed == 0 {
                    "Password".into()
                } else {
                    "\u{2022}".repeat(self.shows).into()
                },
                detail: None,
                editable: true,
                bounds: Bounds::from_origin_size(0, 100, 400, 80),
            },
            Element {
                label: format!("Log in ({})", self.typed).into(),
                detail: None,
                editable: false,
                bounds: Bounds::from_origin_size(0, 300, 400, 80),
            },
        ])
        .expect("a screen")
        .with_protected(vec![true, false]))
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        if matches!(command, Command::TypeText { .. }) {
            self.typed += 1;
        }
        Ok(Performed::Done)
    }
}

#[test]
fn a_field_left_holding_more_than_the_secret_stops_the_run() {
    let (judge, _) = scripted(vec![
        answer("type_text", None, Some("A1"), 0.02),
        answer("done", None, None, 0.97),
    ]);
    let mut pilot = Pilot::new(
        Dotted {
            typed: 0,
            shows: VALUE.chars().count() + 3,
        },
        judge,
    )
    .resolving_secrets(resolver_with(store_with("pw", VALUE), &[]))
    .writing_with(|_: &Writing<'_>| Ok::<_, Infallible>(Box::<str>::from("secret:pw")));

    let error = pilot.pursue("log in").expect_err("the run stops");
    assert!(error.to_string().contains("secret:pw"), "{error}");

    let (judge, _) = scripted(vec![
        answer("type_text", None, Some("A1"), 0.02),
        answer("done", None, None, 0.97),
    ]);
    let mut pilot = Pilot::new(
        Dotted {
            typed: 0,
            shows: VALUE.chars().count(),
        },
        judge,
    )
    .resolving_secrets(resolver_with(store_with("pw", VALUE), &[]))
    .writing_with(|_: &Writing<'_>| Ok::<_, Infallible>(Box::<str>::from("secret:pw")));
    assert_eq!(
        pilot.pursue("log in").expect("the run completes"),
        Ending::Finished(jev_pilot::act::Outcome::Achieved)
    );
}

// ---------------------------------------------------------------- a secret PIN

/// A PIN pad that keeps what was pressed.
#[derive(Default)]
struct Pad {
    pressed: Vec<String>,
}

const PAD: [&str; 12] = [
    "1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "DEL", "Go Back",
];

impl Device for Pad {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        let mut rows: Vec<Element> = PAD
            .iter()
            .enumerate()
            .map(|(at, label)| Element {
                label: (*label).into(),
                detail: None,
                editable: false,
                bounds: Bounds::from_origin_size(
                    0,
                    i32::try_from(at).expect("small") * 100,
                    100,
                    80,
                ),
            })
            .collect();
        rows.push(Element {
            label: format!("{} digits entered", self.pressed.len()).into(),
            detail: None,
            editable: false,
            bounds: Bounds::from_origin_size(0, 1300, 100, 80),
        });
        Ok(Snapshot::new(rows).expect("a screen"))
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        if let Command::Tap(at) = command {
            let row = usize::try_from(at.y / 100).expect("on the pad");
            self.pressed.push(PAD[row].to_owned());
        }
        Ok(Performed::Done)
    }
}

/// The model judges that a key is to be pressed now; code alone knows which,
/// so the digits never reach the model, the report or the transcript.
#[test]
fn a_secret_pin_is_pressed_by_code_and_never_shown() {
    let pin = "8402";
    // Whatever key the model aims at, the run presses the right one.
    let (judge, seen) = scripted(vec![
        answer("tap", Some("A1"), None, 0.02),
        answer("tap", Some("A1"), None, 0.02),
        answer("tap", Some("A5"), None, 0.02),
        answer("tap", Some("A7"), None, 0.02),
        answer("done", None, None, 0.97),
    ]);
    let reports = Rc::new(RefCell::new(Vec::new()));
    let kept = Rc::clone(&reports);
    let mut pilot = Pilot::new(Pad::default(), judge)
        .entering_keys("secret:dbp/pin")
        .resolving_secrets(resolver_with(store_with("dbp/pin", pin), &[]))
        .watching(move |step: &StepReport<'_>| kept.borrow_mut().push(report_text(step)));

    pilot.pursue("enter the PIN").expect("the run completes");

    assert_eq!(pilot.device().pressed, ["8", "4", "0", "2"]);
    let seen = seen.borrow();
    for state in seen.iter() {
        let told = state.to_string();
        assert!(!told.contains("next_key"), "{told}");
        assert!(!told.contains("keys_to_enter"), "{told}");
    }
    assert_eq!(seen[1]["sequence"]["entered_so_far"], 1, "{}", seen[1]);
    for report in reports.borrow().iter().take(4) {
        assert!(
            report.contains("\u{2039}secret:dbp/pin\u{203a}"),
            "{report}"
        );
        assert!(
            !report.contains("Tap("),
            "the row pressed names the digit: {report}"
        );
    }
}

#[test]
fn a_secret_pin_that_cannot_be_found_stops_the_run_on_the_pad() {
    let (judge, _) = scripted(vec![answer("tap", Some("A1"), None, 0.02)]);
    let mut pilot = Pilot::new(Pad::default(), judge)
        .entering_keys("secret:dbp/pin")
        .resolving_secrets(resolver_with(MemoryStore::default(), &[]));

    let error = pilot.pursue("enter the PIN").expect_err("the run stops");

    assert!(error.to_string().contains("secret:dbp/pin"), "{error}");
    assert_eq!(pilot.device().pressed, [] as [String; 0]);
}

// ---------------------------------------------------------------- generating

/// A PIN chosen for an account nobody is to know the PIN of.
#[test]
fn a_generated_pin_is_that_many_digits() {
    let pin = secret::generate(Shape::Digits(6)).expect("generated");
    assert_eq!(pin.expose().len(), 6);
    assert!(pin.expose().chars().all(|c| c.is_ascii_digit()), "{pin:?}");
    let many: std::collections::BTreeSet<String> = (0..20)
        .map(|_| {
            secret::generate(Shape::Digits(6))
                .expect("generated")
                .expose()
                .to_owned()
        })
        .collect();
    assert!(many.len() > 15, "hardly random: {}", many.len());
}

/// Password rules usually ask for each kind of character, so every kind is in.
#[test]
fn a_generated_password_has_every_kind_of_character() {
    for _ in 0..50 {
        let password = secret::generate(Shape::Length(12)).expect("generated");
        let value = password.expose();
        assert_eq!(value.chars().count(), 12);
        assert!(value.chars().any(|c| c.is_ascii_uppercase()));
        assert!(value.chars().any(|c| c.is_ascii_lowercase()));
        assert!(value.chars().any(|c| c.is_ascii_digit()));
        assert!(value.chars().any(|c| !c.is_ascii_alphanumeric()));
        assert!(
            value.chars().all(|c| c.is_ascii_graphic()),
            "typable by adb"
        );
    }
}

/// An app's rules may ask for two of each kind, from symbols of its own.
#[test]
fn a_generated_password_meets_the_rules_it_is_given() {
    let rules = Rules {
        length: 12,
        upper: 2,
        lower: 2,
        digits: 2,
        special: 2,
        symbols: Symbols::new("-#$%&*+_@!?").expect("symbols"),
    };
    for _ in 0..200 {
        let password = secret::generate(Shape::Ruled(rules)).expect("generated");
        let value = password.expose();
        let count = |kind: fn(char) -> bool| value.chars().filter(|c| kind(*c)).count();
        assert_eq!(value.chars().count(), 12);
        assert!(count(|c| c.is_ascii_uppercase()) >= 2);
        assert!(count(|c| c.is_ascii_lowercase()) >= 2);
        assert!(count(|c| c.is_ascii_digit()) >= 2);
        assert!(count(|c| "-#$%&*+_@!?".contains(c)) >= 2);
        assert!(
            value
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-#$%&*+_@!?".contains(c)),
            "a symbol the app does not take"
        );
    }
}

#[test]
fn a_generated_value_too_short_or_too_long_is_refused() {
    assert!(secret::generate(Shape::Digits(3)).is_err());
    assert!(secret::generate(Shape::Digits(13)).is_err());
    assert!(secret::generate(Shape::Length(7)).is_err());
    assert!(secret::generate(Shape::Length(129)).is_err());
}

/// Rules nothing can meet are refused, saying why, before anything is filed.
#[test]
fn rules_no_password_can_meet_are_refused() {
    let crowded = Rules {
        length: 8,
        upper: 3,
        lower: 3,
        digits: 2,
        special: 1,
        ..Rules::default()
    };
    let error = secret::generate(Shape::Ruled(crowded)).expect_err("9 do not fit in 8");
    assert_eq!(
        error,
        GenerateError::Crowded {
            required: 9,
            length: 8
        }
    );
    assert!(error.to_string().contains('9'), "{error}");

    let endless = Rules {
        upper: usize::MAX,
        lower: usize::MAX,
        ..Rules::default()
    };
    assert!(secret::generate(Shape::Ruled(endless)).is_err());

    let short = Rules {
        length: 7,
        ..Rules::default()
    };
    assert!(secret::generate(Shape::Ruled(short)).is_err());

    let none_to_pick = Rules {
        special: 1,
        symbols: Symbols::new("").expect("no symbols"),
        ..Rules::default()
    };
    assert_eq!(
        secret::generate(Shape::Ruled(none_to_pick)).expect_err("no symbols to pick"),
        GenerateError::NoSymbols
    );
}

/// Some apps take no symbols at all.
#[test]
fn a_password_may_be_told_to_have_no_symbols() {
    let rules = Rules {
        special: 0,
        symbols: Symbols::new("").expect("no symbols"),
        ..Rules::default()
    };
    for _ in 0..50 {
        let password = secret::generate(Shape::Ruled(rules)).expect("generated");
        assert!(
            password.expose().chars().all(|c| c.is_ascii_alphanumeric()),
            "a symbol"
        );
    }
}

/// A letter given as a symbol would be counted as one, and a space or a
/// character outside ASCII cannot be relied on to be typed.
#[test]
fn only_typable_symbols_are_symbols() {
    for bad in ["a", "#7", "# !", "£", "\t"] {
        assert!(Symbols::new(bad).is_none(), "{bad:?}");
    }
    assert_eq!(Symbols::new("#!#"), Symbols::new("!#"), "each counts once");
}

// ---------------------------------------------------------------- Android one-time codes

/// One editable field of an Android form, as a helper dump spells it.
fn android_field(text: &str, resource_id: &str, hint: &str, top: i32) -> String {
    let hint = if hint.is_empty() {
        String::new()
    } else {
        format!(" hint=\"{hint}\"")
    };
    format!(
        "<node index=\"0\" text=\"{text}\" resource-id=\"{resource_id}\" \
         class=\"android.widget.EditText\" package=\"ph.example.bank\" content-desc=\"\" \
         checkable=\"false\" checked=\"false\" clickable=\"true\" enabled=\"true\" \
         focusable=\"true\" focused=\"false\" scrollable=\"false\" long-clickable=\"false\" \
         password=\"false\" selected=\"false\" visible-to-user=\"true\" \
         bounds=\"[0,{top}][1000,{}]\" drawing-order=\"0\" editable=\"true\"{hint} />",
        top + 100
    )
}

/// A sign-up form with a box for the code sent by SMS, and fields that are
/// not for a code.
fn code_form(code_holds: &str) -> String {
    let fields = [
        android_field("", "", "Enter the code we sent", 0),
        android_field("", "", "First name", 200),
        android_field("", "", "Mobile number", 400),
        android_field("", "", "Promo code", 600),
        android_field("", "ph.example.bank:id/address_line", "Address", 800),
        android_field(code_holds, "ph.example.bank:id/otp_input", "", 1000),
    ]
    .concat();
    format!(
        "<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation=\"0\">\
         <node index=\"0\" text=\"\" resource-id=\"\" class=\"android.widget.FrameLayout\" \
         package=\"ph.example.bank\" content-desc=\"\" checkable=\"false\" checked=\"false\" \
         clickable=\"false\" enabled=\"true\" focusable=\"false\" focused=\"false\" \
         scrollable=\"false\" long-clickable=\"false\" password=\"false\" selected=\"false\" \
         visible-to-user=\"true\" bounds=\"[0,0][1000,2000]\" drawing-order=\"0\">{fields}</node>\
         </hierarchy>"
    )
}

/// The box for a code sent by SMS is a plain text field, and a code is what
/// it is for; a name, a mobile number, a promo code and an address are not.
#[test]
fn an_android_field_for_a_one_time_code_takes_a_secret_and_others_do_not() {
    let screen = Android
        .parse_hierarchy(&code_form("482913"))
        .expect("parses");
    let marks: Vec<(String, bool)> = screen
        .refs()
        .map(|(handle, element)| {
            (
                element.describe(),
                screen.is_protected(handle).expect("live"),
            )
        })
        .collect();
    let protected: Vec<bool> = marks.iter().map(|(_, marked)| *marked).collect();
    assert_eq!(
        protected,
        [true, false, false, false, false, true],
        "{marks:?}"
    );
    // A code typed into one is not read back into the run's account of the
    // screen.
    assert!(!format!("{marks:?}").contains("482913"), "{marks:?}");
}

/// A field that holds more than a code could is not one, whatever it is called.
#[test]
fn an_android_field_holding_more_than_a_code_is_not_a_code_field() {
    let screen = Android
        .parse_hierarchy(&code_form("12 Rizal Avenue, Quezon City"))
        .expect("parses");
    let last = screen.refs().last().expect("a field").0;
    assert!(!screen.is_protected(last).expect("live"));
}

/// The code form, as a device.
struct CodeForm {
    typed: Vec<String>,
}

impl Device for CodeForm {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        let holds = if self.typed.is_empty() { "" } else { "482913" };
        let mut xml = code_form(holds);
        // The screen moves a little after each action, as a real one does.
        xml = xml.replace(
            "bounds=\"[0,0][1000,2000]\"",
            &format!("bounds=\"[0,0][1000,{}]\"", 2000 + self.typed.len()),
        );
        Ok(Android.parse_hierarchy(&xml).expect("parses"))
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        if let Command::TypeText { text, .. } = command {
            self.typed.push(text.to_string());
        }
        Ok(Performed::Done)
    }
}

#[test]
#[cfg_attr(not(unix), ignore = "the test providers run through sh")]
fn a_one_time_code_from_a_provider_is_typed_into_the_box_for_it() {
    let (judge, seen) = scripted(vec![
        answer("type_text", None, Some("A1"), 0.02),
        answer("done", None, None, 0.97),
    ]);
    let reports = Rc::new(RefCell::new(Vec::new()));
    let kept = Rc::clone(&reports);
    let mut pilot = Pilot::new(CodeForm { typed: Vec::new() }, judge)
        .resolving_secrets(resolver_with(
            MemoryStore::default(),
            &[("dbp/ana/sms-code", sh("printf 482913"))],
        ))
        .watching(move |step: &StepReport<'_>| kept.borrow_mut().push(report_text(step)))
        .writing_with(|_: &Writing<'_>| {
            Ok::<_, Infallible>(Box::<str>::from("secret:dbp/ana/sms-code"))
        });

    pilot
        .pursue("verify the number")
        .expect("the run completes");

    assert_eq!(pilot.device().typed, ["482913"]);
    let said = everything_said(&reports.borrow(), &seen.borrow(), "");
    assert!(!said.contains("482913"), "{said}");
}

#[test]
fn a_one_time_code_is_refused_for_a_name_or_a_mobile_number() {
    for field in ["A2", "A3", "A4", "A5"] {
        let (judge, _) = scripted(vec![answer("type_text", None, Some(field), 0.02)]);
        let mut pilot = Pilot::new(CodeForm { typed: Vec::new() }, judge)
            .resolving_secrets(resolver_with(
                MemoryStore::default(),
                &[("dbp/ana/sms-code", sh("printf 482913"))],
            ))
            .writing_with(|_: &Writing<'_>| {
                Ok::<_, Infallible>(Box::<str>::from("secret:dbp/ana/sms-code"))
            });

        let ending = pilot
            .pursue("verify the number")
            .expect("the run completes");

        assert!(
            matches!(
                ending,
                Ending::Uncertain {
                    because: Indecision::NotASecretField { .. }
                }
            ),
            "{field}: {ending:?}"
        );
        assert_eq!(pilot.device().typed, [] as [String; 0], "{field}");
    }
}

/// On the real app the box names nothing: the words "Enter the code we sent"
/// are a sibling on the screen. The one unnamed box on such a screen is the
/// code box; on a screen that says nothing of a code it is not.
#[test]
fn an_unnamed_box_on_a_screen_asking_for_a_code_takes_a_secret() {
    let box_and = |words: &str| {
        format!(
            "<?xml version='1.0' encoding='UTF-8' standalone='yes' ?><hierarchy rotation=\"0\">\
             <node index=\"0\" text=\"\" resource-id=\"\" class=\"android.widget.FrameLayout\" \
             package=\"ph.example.bank\" content-desc=\"\" checkable=\"false\" checked=\"false\" \
             clickable=\"false\" enabled=\"true\" focusable=\"false\" focused=\"false\" \
             scrollable=\"false\" long-clickable=\"false\" password=\"false\" selected=\"false\" \
             visible-to-user=\"true\" bounds=\"[0,0][1000,2000]\" drawing-order=\"0\">\
             <node index=\"0\" text=\"{words}\" resource-id=\"\" class=\"android.view.View\" \
             package=\"ph.example.bank\" content-desc=\"\" checkable=\"false\" checked=\"false\" \
             clickable=\"false\" enabled=\"true\" focusable=\"false\" focused=\"false\" \
             scrollable=\"false\" long-clickable=\"false\" password=\"false\" selected=\"false\" \
             visible-to-user=\"true\" bounds=\"[0,0][1000,100]\" drawing-order=\"0\" />{}</node></hierarchy>",
            android_field("", "", "", 300)
        )
    };
    let on_code_screen = Android
        .parse_hierarchy(&box_and("Enter the code we sent"))
        .expect("parses");
    let (code_box, _) = on_code_screen
        .refs()
        .find(|(_, e)| e.editable)
        .expect("a box");
    assert!(on_code_screen.is_protected(code_box).expect("live"));

    let elsewhere = Android
        .parse_hierarchy(&box_and("Tell us who you are"))
        .expect("parses");
    let (other_box, _) = elsewhere.refs().find(|(_, e)| e.editable).expect("a box");
    assert!(!elsewhere.is_protected(other_box).expect("live"));
}
