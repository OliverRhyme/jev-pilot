//! The loop: observe, judge, act, repeat.

use jev_pilot::act::{Direction, Indecision, Outcome};
use jev_pilot::device::{Command, Device, Performed};
use jev_pilot::judgment::Confidence;
use jev_pilot::pilot::{Ending, Judge, Pilot};
use jev_pilot::platform::Android;
use jev_pilot::platform::Platform;
use jev_pilot::snapshot::Snapshot;
use jev_pilot::step::{StepAnswers, StepQuestions};
use std::convert::Infallible;

const SETTINGS: &str = include_str!("fixtures/settings.xml");

/// A device that always shows the same screen and records what it was told.
#[derive(Default)]
struct Fake {
    performed: Vec<Command>,
    /// Whether acting on this device changes what is on it.
    ///
    /// A device that never moves is the interesting case for one test and the
    /// wrong case for every other: the loop now notices when its actions
    /// achieve nothing, so a fake that never changes ends runs early.
    inert: bool,
}

impl Device for Fake {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        let mut screen = Android.parse_hierarchy(SETTINGS).expect("fixture parses");
        if !self.inert {
            // Something about it differs after each action, as a real screen
            // does; the keyboard is the cheapest thing to vary.
            screen = screen.with_keyboard_open(self.performed.len() % 2 == 1);
        }
        Ok(screen)
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        self.performed.push(command.clone());
        Ok(Performed::Done)
    }
}

/// A phone with no Back button, as iOS has none.
struct Backless(Fake);

/// The operations of a phone that has no Back button.
struct NoBack;

impl Platform for NoBack {
    fn name(&self) -> &'static str {
        "No back"
    }
    fn operations(&self) -> &'static [jev_pilot::act::Operation] {
        use jev_pilot::act::Operation;
        &[
            Operation::Tap,
            Operation::Wait,
            Operation::Done,
            Operation::Blocked,
        ]
    }
}

impl Device for Backless {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &NoBack
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        self.0.observe()
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        self.0.perform(command)
    }
}

/// What a run offers comes from the device it drives: a device without Back
/// is never offered it, with no platform named beside it.
#[test]
fn a_run_offers_only_what_its_device_says() {
    struct Asked(std::rc::Rc<std::cell::RefCell<Vec<serde_json::Value>>>);
    impl Judge for Asked {
        type Error = Infallible;
        fn evaluate(
            &self,
            state: serde_json::Value,
            questions: &StepQuestions<'_>,
        ) -> Result<StepAnswers, Infallible> {
            self.0.borrow_mut().push(serde_json::json!({
                "state": state,
                "operation": serde_json::to_value(&questions.operation).expect("serializes"),
            }));
            Ok(serde_json::from_value(answer("done", None, 0.99, 0.97)).expect("parses"))
        }
    }
    let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut pilot = Pilot::new(Backless(Fake::default()), Asked(std::rc::Rc::clone(&asked)));

    pilot.pursue("Turn on Wi-Fi").expect("the run completes");

    let first = &asked.borrow()[0];
    let offered = first["operation"].to_string();
    assert!(offered.contains("\"wait\""), "{offered}");
    assert!(!offered.contains("\"back\""), "{offered}");
    assert_eq!(first["state"]["platform"], "No back");
}

/// A judge that replies from a script, so the loop is tested without a model.
struct Scripted(std::cell::RefCell<Vec<serde_json::Value>>);

impl Scripted {
    fn new(turns: Vec<serde_json::Value>) -> Self {
        Self(std::cell::RefCell::new(turns))
    }
}

impl Judge for Scripted {
    type Error = Infallible;
    fn evaluate(
        &self,
        _state: serde_json::Value,
        _questions: &StepQuestions<'_>,
    ) -> Result<StepAnswers, Infallible> {
        let next = self.0.borrow_mut().remove(0);
        Ok(serde_json::from_value(next).expect("scripted answer parses"))
    }
}

/// One scripted turn: an operation, optionally aimed at a row.
fn answer(
    operation: &str,
    target: Option<&str>,
    confidence: f64,
    goal_met: f64,
) -> serde_json::Value {
    let mut turn = serde_json::json!({
        "operation": { "type": "choice", "choice": operation, "confidence": confidence },
        "goal_met": { "type": "score", "score": goal_met, "confidence": 0.9 },
        "is_error_screen": { "type": "noul", "noul": 0.01 },
    });
    if let Some(row) = target {
        turn["tap_target"] =
            serde_json::json!({ "type": "choice", "choice": row, "confidence": confidence });
    }
    turn
}

/// A tap is carried out, then the next turn declares the goal reached.
#[test]
fn the_loop_acts_then_stops_when_the_goal_is_reached() {
    let mut pilot = Pilot::new(
        Fake::default(),
        Scripted::new(vec![
            answer("tap", Some("A3"), 0.99, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    );

    let ending = pilot.pursue("Turn on Wi-Fi").expect("the run completes");

    assert_eq!(ending, Ending::Finished(Outcome::Achieved));
    assert!(
        matches!(pilot.device().performed.as_slice(), [Command::Tap(_)]),
        "exactly one tap should have been carried out"
    );
}

/// A flat distribution must stop the run rather than pick the nominal winner.
#[test]
fn the_loop_stops_rather_than_acting_on_an_uncertain_answer() {
    let mut pilot = Pilot::new(
        Fake::default(),
        Scripted::new(vec![answer("tap", Some("A8"), 0.51, 0.02)]),
    )
    .requiring(Confidence::new(0.6).expect("valid floor"));

    let ending = pilot
        .pursue("Silence notifications")
        .expect("the run completes");

    assert!(matches!(ending, Ending::Uncertain { .. }), "got {ending:?}");
    assert!(
        pilot.device().performed.is_empty(),
        "nothing may be touched when the answer was not clear enough"
    );
}

/// A goal that is never reached must end, not spin.
///
/// Answered with `scroll_down` rather than `back`: the fake raises and lowers
/// its keyboard between steps, and with one up the way back is offered as
/// closing it instead, so a script naming `back` would be testing the
/// catalog rather than the step limit.
#[test]
fn the_loop_gives_up_after_its_step_limit() {
    // One more than the limit: the last pass looks, and finds the goal unmet.
    let turns = vec![answer("scroll_down", None, 0.99, 0.02); 4];
    let mut pilot = Pilot::new(Fake::default(), Scripted::new(turns)).limited_to(3);

    let ending = pilot
        .pursue("Something unreachable")
        .expect("the run completes");

    assert_eq!(ending, Ending::OutOfSteps { limit: 3 });
    assert_eq!(pilot.device().performed.len(), 3);
    assert!(matches!(
        pilot.device().performed[0],
        Command::Scroll(Direction::Down)
    ));
}

/// Confidence says nothing about effect. A run can choose the right-looking
/// row at 0.99 and achieve nothing, then choose it again, because the screen
/// it is judging is the one it already acted on — which on a real form meant
/// twelve identical taps, each a live request to a banking API.
///
/// A device that never moves is exactly that case, and the run stops asking
/// rather than spending its whole budget on it.
#[test]
fn a_run_stops_repeating_an_action_that_changes_nothing() {
    let turns = vec![answer("back", None, 0.99, 0.02); 12];
    let mut pilot = Pilot::new(
        Fake {
            inert: true,
            ..Fake::default()
        },
        Scripted::new(turns),
    )
    .limited_to(12);

    let ending = pilot
        .pursue("Something that cannot be reached by going back")
        .expect("the run completes");

    assert!(
        matches!(
            ending,
            Ending::Uncertain {
                because: Indecision::NoProgress { .. }
            }
        ),
        "got {ending:?}"
    );
    assert!(
        pilot.device().performed.len() < 12,
        "it must stop short of the budget, did {} of 12",
        pilot.device().performed.len()
    );
}

/// A step is shown what the previous one did. Without it the model judging
/// "is the goal met?" cannot tell a screen it just arrived at from one it has
/// been stuck on, and cannot tell whether its last action had any effect.
#[test]
fn each_step_is_told_what_the_previous_step_did() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![
            answer("tap", Some("A3"), 0.99, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    };

    let mut pilot = Pilot::new(Fake::default(), judge);
    pilot.pursue("Turn on Wi-Fi").expect("the run completes");

    let states = seen.borrow();
    assert_eq!(states[0]["previous_action"], serde_json::Value::Null);
    let second = states[1]["previous_action"].to_string();
    assert!(second.contains("Tap"), "got {second}");
    assert!(second.contains("Network and Internet"), "got {second}");
}

/// A judge that records the state it was shown.
struct Recording {
    seen: std::rc::Rc<std::cell::RefCell<Vec<serde_json::Value>>>,
    turns: std::cell::RefCell<Vec<serde_json::Value>>,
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

/// `wait` is offered with the rubric "wait for the screen to finish loading",
/// so it must actually cost time. If it resolves to nothing, a loop facing a
/// spinner re-observes the same unchanged screen immediately, picks wait again,
/// and burns its whole step budget — and that many paid judgments — in under a
/// second.
#[test]
fn waiting_reaches_the_device_instead_of_spinning_the_loop() {
    let mut pilot = Pilot::new(
        Fake::default(),
        Scripted::new(vec![
            answer("wait", None, 0.99, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    );

    pilot
        .pursue("Let the screen load")
        .expect("the run completes");

    assert_eq!(
        pilot.device().performed.as_slice(),
        &[Command::Settle],
        "waiting must be carried out, not skipped"
    );
}

/// The step log exists so an uncertain run is diagnosable. Reporting "nothing
/// was chosen" for a step whose escalation then drove the device makes the log
/// contradict what actually happened.
#[test]
fn a_step_resolved_by_escalation_is_reported_with_the_act_it_performed() {
    let reports = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = std::rc::Rc::clone(&reports);

    let mut pilot = Pilot::new(
        Fake::default(),
        Scripted::new(vec![
            answer("tap", Some("A3"), 0.10, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    )
    .requiring(jev_pilot::judgment::Confidence::new(0.6).expect("valid floor"))
    .escalating_to(|_: &jev_pilot::pilot::Impasse<'_>| {
        Ok::<_, Infallible>(jev_pilot::pilot::Resolution::Choose {
            operation: jev_pilot::act::Operation::Tap,
            target: Some(0),
        })
    })
    .watching(move |step| seen.borrow_mut().push(step.chosen.cloned()));

    pilot
        .pursue("Something ambiguous")
        .expect("the run completes");

    let first = reports.borrow()[0].clone();
    assert!(
        matches!(first, Some(jev_pilot::act::Act::Tap(_))),
        "the escalated act should appear in the log, got {first:?}"
    );
}

/// Choosing to stop must stop, on its own. The goal-met guard can also end a
/// run, and when both fire together it hides a missing check: a verdict that
/// resolves to a command the device cannot carry out becomes a no-op, and the
/// loop keeps driving a screen it has already declared finished.
#[test]
fn a_verdict_ends_the_run_even_when_the_guard_does_not_agree() {
    let mut pilot = Pilot::new(
        Fake::default(),
        // goal_met stays low: only the chosen operation says to stop.
        Scripted::new(vec![answer("done", None, 0.99, 0.05)]),
    );

    let ending = pilot
        .pursue("Something already satisfied")
        .expect("completes");

    assert_eq!(ending, Ending::Finished(Outcome::Achieved));
    assert!(
        pilot.device().performed.is_empty(),
        "a verdict touches nothing"
    );
}

/// The same for giving up.
#[test]
fn declaring_the_goal_unreachable_ends_the_run() {
    let mut pilot = Pilot::new(
        Fake::default(),
        Scripted::new(vec![answer("blocked", None, 0.99, 0.05)]),
    );

    assert_eq!(
        pilot.pursue("Something impossible").expect("completes"),
        Ending::Finished(Outcome::Blocked)
    );
}

const LAUNCHER: &str = include_str!("fixtures/helper-home.xml");

/// A device that starts in Settings and is in the launcher from then on, as a
/// run that pressed Home is.
#[derive(Default)]
struct Wandered {
    performed: Vec<Command>,
}

impl Device for Wandered {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        let raw = if self.performed.is_empty() {
            SETTINGS
        } else {
            LAUNCHER
        };
        Ok(Android.parse_hierarchy(raw).expect("fixture parses"))
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        self.performed.push(command.clone());
        Ok(Performed::Done)
    }
}

/// Pressing Home, following a notification or being bounced into a browser all
/// leave the run somewhere its goal does not apply. The state has to say so:
/// without it the launcher is just another list of rows, and every icon on it
/// reads as plausible as the right one.
#[test]
fn a_run_that_has_left_its_app_is_told_so_and_offered_the_way_back() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![
            answer("home", None, 0.99, 0.02),
            answer("return_to_app", None, 0.99, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    };
    let mut pilot = Pilot::new(Wandered::default(), judge);

    pilot
        .pursue("open wifi settings")
        .expect("the run completes");

    let seen = seen.borrow();
    let first = &seen[0];
    assert_eq!(first["app"], "com.android.settings");
    assert!(
        first.get("started_in").is_none(),
        "a run that has not left has nothing to say about where it started: {first}",
    );

    let second = &seen[1];
    assert_eq!(second["started_in"], "com.android.settings");
    assert_eq!(second["app"], "com.google.android.apps.nexuslauncher");

    assert_eq!(
        pilot.device().performed.last(),
        Some(&Command::Launch("com.android.settings".into())),
    );
}

/// A run launched from the home screen is not "in" the launcher — the launcher
/// is how you reach an app, never the app a goal is about. Pinning it would
/// make entering the right app read as leaving, and offer going back out to
/// the icons as a way to make progress.
#[test]
fn the_home_launcher_is_never_the_app_a_goal_is_about() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![
            answer("tap", Some("A3"), 0.99, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    };
    // Starts on the launcher, and is in Settings from the first tap onward.
    let mut pilot = Pilot::new(Arrived::default(), judge);

    pilot
        .pursue("open wifi settings")
        .expect("the run completes");

    let seen = seen.borrow();
    assert_eq!(seen[1]["app"], "com.android.settings");
    assert!(
        seen[1].get("started_in").is_none(),
        "reaching the app is not leaving it: {}",
        seen[1],
    );
}

/// A device on the launcher until something is tapped, and in Settings after.
#[derive(Default)]
struct Arrived {
    performed: Vec<Command>,
}

impl Device for Arrived {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        let raw = if self.performed.is_empty() {
            LAUNCHER
        } else {
            SETTINGS
        };
        Ok(Android.parse_hierarchy(raw).expect("fixture parses"))
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        self.performed.push(command.clone());
        Ok(Performed::Done)
    }
    fn home_screen_app(&mut self) -> Option<Box<str>> {
        Some("com.google.android.apps.nexuslauncher".into())
    }
}

/// Naming the app puts the run in it before the first judgement, rather than
/// hoping a launcher offers a way in. Measured: the icon was in neither the
/// visible page nor the folder that looked right, and the run spent two
/// judgements discovering that a screen cannot be reasoned into containing
/// something it does not contain.
#[test]
fn naming_the_app_brings_it_to_the_front_before_anything_is_judged() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![answer("done", None, 0.99, 0.97)]),
    };
    let mut pilot =
        Pilot::new(Arrived::default(), judge).about(Some("com.android.settings".into()));

    pilot.pursue("turn wifi on").expect("the run completes");

    assert_eq!(
        pilot.device().performed.first(),
        Some(&Command::Launch("com.android.settings".into())),
        "the named app is brought to the front first",
    );
    // Nothing else is done to the device on the way in. An app takes seconds
    // to start, and it is waited for by looking rather than by a fixed pause
    // — see `a_launched_app_is_waited_for_until_it_has_drawn_something`.
    assert_eq!(
        pilot.device().performed.len(),
        1,
        "launching is the only thing done before the first judgement: {:?}",
        pilot.device().performed,
    );
    // Having been launched, the run is in it — not "away from" the launcher it
    // never belonged to.
    let seen = seen.borrow();
    assert!(seen[0].get("started_in").is_none(), "{}", seen[0]);
}

/// A soft keyboard covers the bottom of the screen, and what it covers is
/// usually the button that commits the form being typed into. The rows simply
/// are not there, so nothing in the catalog hints that closing it would reveal
/// one — and a run pressing submit at a form whose Continue is behind the
/// keyboard repeats itself until its own guard stops it. Measured on a
/// transfer form: keyboard up gave five rows and no commit; keyboard down gave
/// the same five and `Continue`.
#[test]
fn the_state_says_when_the_keyboard_is_covering_the_screen() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![
            answer("tap", Some("A3"), 0.99, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    };
    // `Fake` raises the keyboard on every other observation.
    let mut pilot = Pilot::new(Fake::default(), judge);

    pilot.pursue("fill the form in").expect("the run completes");

    let seen = seen.borrow();
    assert_eq!(seen[0]["keyboard_open"], false);
    assert_eq!(seen[1]["keyboard_open"], true);
}

/// The words on a screen are most of what "is the goal met?" is a question
/// about, and none of them are rows. Without them the judge sees a set of
/// buttons and no account of the state they act on.
#[test]
fn the_state_carries_what_the_screen_says() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![answer("done", None, 0.99, 0.97)]),
    };
    let mut pilot = Pilot::new(PinPad, judge);

    pilot.pursue("enter the PIN").expect("the run completes");

    let seen = seen.borrow();
    let said = seen[0]["screen_says"].to_string();
    assert!(said.contains("4 of 6 digits entered"), "got {said}");
    assert!(said.contains("Step 3 of 3"), "got {said}");
}

/// A screen of keys, and words that say how far through it is.
struct PinPad;

impl Device for PinPad {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        Ok(Android
            .parse_hierarchy(include_str!("fixtures/pin-pad.xml"))
            .expect("fixture parses"))
    }
    fn perform(&mut self, _command: &Command) -> Result<Performed, Infallible> {
        Ok(Performed::Done)
    }
}

/// A screen that has begun to change has not finished changing. A view being
/// built reports the rows it has so far, and acting on that half-built screen
/// is acting on a screen that will not exist a moment later.
///
/// Measured on a transfer flow: tapping the one live row landed on the next
/// step while only its Back button had rendered, so the only thing left to
/// choose was Back — which returned to the screen just left. The run
/// oscillated between the two until its budget ran out.
///
/// Settling therefore waits for two readings that agree, not for the first
/// reading that differs. That catches a screen still arriving; a screen that
/// holds a half-built state for longer than the settle will wait is caught
/// instead by noticing the run has been on it before — see
/// `a_screen_the_run_has_already_been_on_is_named_as_one`.
#[test]
fn a_screen_is_settled_when_it_stops_changing_not_when_it_starts() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![
            answer("tap", Some("A2"), 0.99, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    };
    let mut pilot = Pilot::new(HalfBuilt::default(), judge);

    pilot
        .pursue("get to the next screen")
        .expect("it completes");

    let seen = seen.borrow();
    // The second judgement must be about the finished screen, never the one
    // rendering into it.
    assert_eq!(
        seen[1]["rows"]["A2"], "Continue",
        "judged a half-built screen: {}",
        seen[1],
    );
}

/// Two screens can take turns forever without either one repeating an action
/// against an unchanged screen, so the guard against standing still never
/// fires. Measured: tapping the one live row reached a half-rendered screen
/// whose only row was Back, going back returned to the screen just left, and
/// the pair alternated until the budget ran out.
///
/// A run cannot tell "still loading" from "dead end" by looking. It can tell
/// that it has been here before, which is the fact that makes waiting the
/// obvious move rather than tapping again.
#[test]
fn a_screen_the_run_has_already_been_on_is_named_as_one() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![
            answer("tap", Some("A2"), 0.99, 0.02),
            answer("back", None, 0.99, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    };
    let mut pilot = Pilot::new(Oscillating::default(), judge);

    pilot.pursue("get somewhere").expect("it completes");

    let seen = seen.borrow();
    assert!(seen[0].get("seen_before").is_none(), "{}", seen[0]);
    assert!(seen[1].get("seen_before").is_none(), "{}", seen[1]);
    assert_eq!(
        seen[2]["seen_before"], 2,
        "the third screen is the first one again: {}",
        seen[2],
    );
}

/// A device that alternates between two screens, whatever is done to it.
#[derive(Default)]
struct Oscillating {
    acts: u32,
}

impl Device for Oscillating {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        Ok(if self.acts.is_multiple_of(2) {
            screen_of(&["Go Back", "Select a method"])
        } else {
            screen_of(&["Go Back"])
        })
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        // Waiting is not one of the two screens taking turns, and the loop
        // waits of its own accord.
        if !matches!(command, Command::Settle) {
            self.acts += 1;
        }
        Ok(Performed::Done)
    }
}

/// A device whose next screen arrives in two parts, as a real one does.
#[derive(Default)]
struct HalfBuilt {
    reads_after_acting: std::cell::Cell<u32>,
    acted: bool,
}

impl Device for HalfBuilt {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        if !self.acted {
            return Ok(screen_of(&["Go Back", "Select a method"]));
        }
        let read = self.reads_after_acting.get();
        self.reads_after_acting.set(read + 1);
        // The new screen has only its Back button for the first readings; the
        // rest of it arrives after that, as a view being built does.
        Ok(if read < 2 {
            screen_of(&["Go Back"])
        } else {
            screen_of(&["Go Back", "Continue"])
        })
    }
    fn perform(&mut self, _command: &Command) -> Result<Performed, Infallible> {
        self.acted = true;
        Ok(Performed::Done)
    }
}

fn screen_of(labels: &[&str]) -> Snapshot {
    use jev_pilot::snapshot::{Bounds, Element};

    Snapshot::new(
        labels
            .iter()
            .enumerate()
            .map(|(row, label)| Element {
                label: (*label).into(),
                detail: None,
                editable: false,
                bounds: Bounds::from_origin_size(0, 100 * i32::try_from(row).unwrap_or(0), 500, 80),
            })
            .collect(),
    )
    .expect("a screen")
}

/// A form that is still validating swallows the tap on its commit button, and
/// the screen changes anyway — the amount is reformatted, the payee name comes
/// back from the server — so the guard against standing still never fires and
/// the run taps the button again, and again.
///
/// Measured on a transfer form: `Continue` tapped on three consecutive steps,
/// all of them saying "Step 1 of 3", the first two swallowed while the payee
/// resolved. On a rail that honoured them instead, that is three submissions
/// of the same money.
///
/// A run is told when it is about to repeat itself, so it can choose to wait.
#[test]
fn a_run_is_told_when_it_keeps_doing_the_same_thing() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![
            answer("tap", Some("A3"), 0.99, 0.02),
            answer("tap", Some("A3"), 0.99, 0.02),
            answer("tap", Some("A3"), 0.99, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    };
    let mut pilot = Pilot::new(Validating::default(), judge);

    pilot
        .pursue("continue past the form")
        .expect("it completes");

    let seen = seen.borrow();
    // Doing a thing once, then twice, is not yet a pattern.
    assert!(seen[0].get("repeating").is_none(), "{}", seen[0]);
    assert!(seen[1].get("repeating").is_none(), "{}", seen[1]);
    assert_eq!(
        seen[2]["repeating"], 2,
        "the same tap has already been made twice: {}",
        seen[2],
    );
}

/// A device whose screen changes after every action without the action having
/// taken effect, as a form reformatting its own fields does.
#[derive(Default)]
struct Validating {
    acts: usize,
}

impl Device for Validating {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        // The amount is rewritten each time, so no two readings are alike and
        // nothing looks like standing still.
        let amount = format!("{}.0{}", 50, self.acts);
        Ok(screen_of(&["Go Back", &amount, "Continue"]))
    }
    fn perform(&mut self, _command: &Command) -> Result<Performed, Infallible> {
        self.acts += 1;
        Ok(Performed::Done)
    }
}

/// A form whose commit button is greyed out shows a screen with no way on.
/// The button is absent from the rows rather than offered and refused, so
/// without being told, the judge sees a dead end and starts looking for a way
/// out of it — which is how a run walks off a form it had nearly finished.
#[test]
fn the_state_names_the_controls_the_screen_will_not_let_it_use() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![answer("done", None, 0.99, 0.97)]),
    };
    let mut pilot = Pilot::new(HalfFilled, judge);

    pilot.pursue("finish the form").expect("the run completes");

    let seen = seen.borrow();
    assert_eq!(
        seen[0]["unavailable"],
        serde_json::json!(["Continue"]),
        "{}",
        seen[0],
    );
}

/// A transfer form with its Continue greyed out until a source account is
/// chosen.
struct HalfFilled;

impl Device for HalfFilled {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        Ok(Android
            .parse_hierarchy(include_str!("fixtures/disabled-continue.xml"))
            .expect("fixture parses"))
    }
    fn perform(&mut self, _command: &Command) -> Result<Performed, Infallible> {
        Ok(Performed::Done)
    }
}

/// A PIN is entered one key at a time from a pad of identical-looking rows,
/// and knowing which key comes next means knowing how many have gone in. With
/// one step of memory that position has to be re-derived from scratch every
/// step, and the derivation gets longer as the sequence goes on.
///
/// Measured entering a six-digit PIN: the operation stayed at 0.92-0.98 — it
/// always knew to tap — while the row fell 0.95, 0.75, 0.70, 0.55, 0.31,
/// 0.14, until the run stopped to ask which key. It was never unsure whether
/// to tap; it was unsure which digit it was on.
#[test]
fn a_step_is_told_the_run_of_recent_actions_not_only_the_last() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![
            answer("tap", Some("A1"), 0.99, 0.02),
            answer("tap", Some("A2"), 0.99, 0.02),
            answer("tap", Some("A3"), 0.99, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    };
    let mut pilot = Pilot::new(Keypad::default(), judge);

    pilot.pursue("enter the code").expect("the run completes");

    let seen = seen.borrow();
    assert!(seen[0].get("recent_actions").is_none(), "{}", seen[0]);
    assert_eq!(
        seen[3]["recent_actions"],
        serde_json::json!(["Tapped one", "Tapped two", "Tapped three"]),
        "oldest first, so the sequence reads as one: {}",
        seen[3],
    );
}

/// Three keys whose labels never change, and a counter that does — as a PIN
/// pad reporting how many digits are in.
#[derive(Default)]
struct Keypad {
    pressed: usize,
}

impl Device for Keypad {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        let counted = format!("{} of 3 entered", self.pressed);
        Ok(screen_of(&["one", "two", "three", &counted]))
    }
    fn perform(&mut self, _command: &Command) -> Result<Performed, Infallible> {
        self.pressed += 1;
        Ok(Performed::Done)
    }
}

/// A screen that changes and changes back has not changed. Settling reported
/// movement as soon as any reading differed from the screen acted on, so a
/// transition that bounced — the next screen appearing and the app returning
/// to the form behind it — reset the guard against standing still, and the
/// button was pressed again on a screen identical to the one it was pressed
/// on.
///
/// Measured on a transfer form: two consecutive steps with the same rows and
/// the same words, both tapping Continue, with the summary appearing and
/// withdrawing in between.
#[test]
fn a_screen_that_changes_and_changes_back_has_not_moved() {
    let judge = Scripted::new(vec![answer("tap", Some("A2"), 0.99, 0.02); 30]);
    let mut pilot = Pilot::new(Bouncing::default(), judge);

    let ending = pilot
        .pursue("get past the form")
        .expect("the run completes");

    // Caught as a round trip rather than as a screen that will not move:
    // each screen does change, into the other one, so only the count of
    // times the run has been on each of them gives it away.
    assert_eq!(
        ending,
        Ending::Uncertain {
            because: Indecision::NoProgress {
                repeated: Pilot::<Bouncing, Scripted>::VISITS_ALLOWED
            }
        },
        "two screens taking turns is going in circles",
    );
}

/// A device that flashes a second screen after each action and returns to the
/// first, as a form does when it rejects what it was given.
///
/// Counted from the last action rather than from the start, so that how often
/// the settle happens to poll cannot change what it sees.
#[derive(Default)]
struct Bouncing {
    since_acting: u32,
}

impl Device for Bouncing {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        self.since_acting += 1;
        // The first reading after acting catches the screen it moved to.
        // Every reading after that is the one it came back to.
        Ok(if self.since_acting == 1 {
            screen_of(&["Go Back", "Summary"])
        } else {
            screen_of(&["Go Back", "Continue"])
        })
    }
    fn perform(&mut self, _command: &Command) -> Result<Performed, Infallible> {
        self.since_acting = 0;
        Ok(Performed::Done)
    }
}

/// An app that has been launched is not on screen yet, and the fixed pause
/// after launching either ends too early or wastes what it does not need.
/// Measured: the first step of a run read an empty screen for 983ms, then
/// spent a whole judgement — a paid one — deciding to wait.
///
/// Waiting for the app to draw something is not a judgement. It is waiting.
#[test]
fn a_launched_app_is_waited_for_until_it_has_drawn_something() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![answer("done", None, 0.99, 0.97); 4]),
    };
    let mut pilot =
        Pilot::new(SlowToDraw::default(), judge).about(Some("com.example.wallet".into()));

    pilot.pursue("do the thing").expect("the run completes");

    let seen = seen.borrow();
    assert_eq!(seen.len(), 1, "no judgement is spent on an empty screen");
    assert_eq!(
        seen[0]["app"], "com.example.wallet",
        "the first judgement is about the app, not the launcher it came from: {}",
        seen[0],
    );
    assert!(
        !seen[0]["rows"].as_object().expect("rows").is_empty(),
        "and it has something on it: {}",
        seen[0],
    );
}

/// The launcher, then nothing, then the app — as a cold start looks from
/// outside: the screen it was launched from stays up, goes blank, and is
/// replaced.
#[derive(Default)]
struct SlowToDraw {
    reads: u32,
}

impl Device for SlowToDraw {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        self.reads += 1;
        Ok(match self.reads {
            // Still on the launcher, which is full of rows and none of them
            // are the app's.
            1..=2 => screen_of(&["Phone", "Camera", "Wallet"])
                .in_app(Some("com.example.launcher".into())),
            3..=4 => Snapshot::new(Vec::new())
                .expect("an empty screen")
                .in_app(Some("com.example.wallet".into())),
            _ => screen_of(&["Go Back", "Continue"]).in_app(Some("com.example.wallet".into())),
        })
    }
    fn perform(&mut self, _command: &Command) -> Result<Performed, Infallible> {
        Ok(Performed::Done)
    }
    fn home_screen_app(&mut self) -> Option<Box<str>> {
        Some("com.example.launcher".into())
    }
}

/// When the device can say how long the screen has been quiet, that is the
/// answer — not a guess assembled from watching the tree. A screen still
/// being drawn emits accessibility events; one that has finished does not.
///
/// Settling waits for the quiet to reach the threshold and then stops, so a
/// screen that went still immediately costs one reading rather than two
/// agreeing ones.
#[test]
fn a_device_that_can_say_it_is_quiet_is_believed() {
    let judge = Scripted::new(vec![
        answer("tap", Some("A2"), 0.99, 0.02),
        answer("done", None, 0.99, 0.97),
    ]);
    let mut pilot = Pilot::new(Quietening::default(), judge);

    pilot.pursue("tap the thing").expect("the run completes");

    // One reading to act on, one to see the screen is quiet, one for the
    // next step. A tree-watching settle needs two agreeing readings instead
    // of the one, and so takes four.
    assert!(
        pilot.device().reads <= 3,
        "a screen that says it is quiet is not polled at: {} reads",
        pilot.device().reads,
    );
}

/// A device that reports the screen has been still for a good while.
#[derive(Default)]
struct Quietening {
    reads: u32,
    acted: bool,
}

impl Device for Quietening {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        self.reads += 1;
        let rows: &[&str] = if self.acted {
            &["Go Back", "Done"]
        } else {
            &["Go Back", "Continue"]
        };
        Ok(screen_of(rows).quiet_for(Some(400)))
    }
    fn perform(&mut self, _command: &Command) -> Result<Performed, Infallible> {
        self.acted = true;
        Ok(Performed::Done)
    }
}

/// The repetition count is kept by comparing what was just done with what was
/// done before. What was done before is also the sentence shown to the judge,
/// and that sentence gets a note appended to it when the screen did not move
/// — so the comparison stopped matching and the count silently reset.
///
/// Measured on a transfer form: five consecutive taps on the same Continue,
/// counted as `None, None, None, 2, None`.
#[test]
fn repeating_is_counted_even_when_the_screen_never_moves() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![answer("tap", Some("A2"), 0.99, 0.02); 6]),
    };
    // Inert: every action leaves the screen exactly as it was, so every step
    // after the first has the note appended to what it did.
    let mut pilot = Pilot::new(
        Fake {
            inert: true,
            ..Fake::default()
        },
        judge,
    );

    let _ = pilot.pursue("tap the same thing");

    let seen = seen.borrow();
    assert_eq!(
        seen[2]["repeating"], 2,
        "the third step has done the same thing twice: {}",
        seen[2],
    );
}

/// An action that has achieved nothing yet is not the same as one that has
/// achieved nothing. A button backed by a network call shows no change and
/// emits no events while the call is in flight, so both the watching settle
/// and the device's own account of the silence agree — correctly — that the
/// screen has not moved.
///
/// Measured on a transfer form: Continue tapped five times, the run stopped
/// for want of progress, and the summary appeared afterwards. The app was
/// not ignoring the taps; it was slower than the run's patience.
///
/// So patience grows with each action that changes nothing, and costs
/// nothing at all when actions work.
#[test]
fn an_action_that_changes_nothing_is_given_longer_the_next_time() {
    // Different rows each time, so this is about the budget growing rather
    // than about repeating one action — that is
    // `an_action_that_changed_nothing_is_waited_out_rather_than_repeated`.
    let mut pilot = Pilot::new(
        Fake {
            inert: true,
            ..Fake::default()
        },
        Scripted::new(vec![
            answer("tap", Some("A2"), 0.99, 0.02),
            answer("tap", Some("A3"), 0.99, 0.02),
            answer("tap", Some("A4"), 0.99, 0.02),
            answer("tap", Some("A5"), 0.99, 0.02),
        ]),
    );

    let began = std::time::Instant::now();
    let ending = pilot
        .pursue("tap the same thing")
        .expect("the run completes");
    let spent = began.elapsed();

    assert!(
        matches!(ending, Ending::Uncertain { .. }),
        "it still gives up: {ending:?}",
    );
    // Three attempts at a flat budget come to three times it. Waiting
    // longer each time comes to six, so five is a threshold only a backoff
    // can clear.
    let flat = 5 * u128::from(Pilot::<Fake, Scripted>::CHANGE_BUDGET_MS);
    assert!(
        spent.as_millis() > flat,
        "later attempts must wait longer: {}ms is no more than {flat}ms",
        spent.as_millis(),
    );
}

/// Closing a keyboard that has already closed is going back. The catalog
/// offers it from the screen as it was when the step began, and a keyboard
/// dismissed by the step before may be gone by the time this one acts — so
/// the gesture lands as navigation and the run leaves the form it was
/// filling.
///
/// Measured on a transfer form: two `close_keyboard` steps in a row, the
/// second of which returned the run to the dashboard.
#[test]
fn closing_a_keyboard_that_has_already_closed_does_nothing() {
    let judge = Scripted::new(vec![
        answer("close_keyboard", None, 0.99, 0.02),
        answer("done", None, 0.99, 0.97),
    ]);
    let mut pilot = Pilot::new(Closing::default(), judge);

    pilot
        .pursue("put the keyboard away")
        .expect("the run completes");

    assert!(
        pilot.device().performed.is_empty(),
        "the keyboard was already down, so there was nothing to do: {:?}",
        pilot.device().performed,
    );
}

/// A device whose keyboard is up when the step is judged and down by the time
/// it acts, as one is when the step before dismissed it.
#[derive(Default)]
struct Closing {
    reads: u32,
    performed: Vec<Command>,
}

impl Device for Closing {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        self.reads += 1;
        Ok(screen_of(&["Go Back", "Continue"]).with_keyboard_open(self.reads == 1))
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        self.performed.push(command.clone());
        Ok(Performed::Done)
    }
}

/// An action that changed nothing, chosen again, is the one move that cannot
/// help. The screen is the same, so the judgement is the same, so the action
/// is the same — and on a commit button backed by a network call, each repeat
/// may restart the work it is waiting for.
///
/// Measured on a transfer form: Continue tapped five times while the app
/// validated, the run stopped for want of progress, and the summary arrived
/// moments later. Waiting is what was wanted, and waiting is never harmful.
#[test]
fn an_action_that_changed_nothing_is_waited_out_rather_than_repeated() {
    let mut pilot = Pilot::new(
        Fake {
            inert: true,
            ..Fake::default()
        },
        Scripted::new(vec![answer("tap", Some("A2"), 0.99, 0.02); 6]),
    );

    let _ = pilot.pursue("tap the same thing");

    let taps = pilot
        .device()
        .performed
        .iter()
        .filter(|command| matches!(command, Command::Tap(_)))
        .count();
    assert_eq!(
        taps,
        1,
        "the tap that changed nothing is not sent again: {:?}",
        pilot.device().performed,
    );
    assert!(
        pilot
            .device()
            .performed
            .iter()
            .any(|command| matches!(command, Command::Settle)),
        "it waits instead: {:?}",
        pilot.device().performed,
    );
}

/// A sheet whose scrim renders before its contents offers exactly one row,
/// and that row is the way out of it. Acting then taps the only thing there
/// — dismissing the sheet that was just opened, which must then be opened
/// again.
///
/// Measured on a transfer form: tap the source-account picker, read a screen
/// of one row called `Dismiss`, tap it, and reopen the picker. The same shape
/// as a step whose only rendered control was its Back button.
///
/// One row is looked at twice before it is believed. A screen that genuinely
/// offers one thing costs a moment; a screen still arriving stops costing a
/// wasted action.
#[test]
fn a_screen_offering_a_single_row_is_looked_at_again_before_acting() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![
            answer("tap", Some("A2"), 0.99, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    };
    let mut pilot = Pilot::new(Unfurling::default(), judge);

    pilot
        .pursue("choose an account")
        .expect("the run completes");

    let seen = seen.borrow();
    assert_eq!(
        seen[0]["rows"].as_object().expect("rows").len(),
        3,
        "the sheet is judged once it has unfurled, not while it is a scrim: {}",
        seen[0],
    );
}

/// A sheet that shows its scrim first and its contents a moment later.
#[derive(Default)]
struct Unfurling {
    reads: u32,
    performed: Vec<Command>,
}

impl Device for Unfurling {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        self.reads += 1;
        Ok(if self.reads == 1 {
            screen_of(&["Dismiss"])
        } else {
            screen_of(&["Dismiss", "Current account", "Savings account"])
        })
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        self.performed.push(command.clone());
        Ok(Performed::Done)
    }
}

/// Waiting is not an action that achieved nothing. A keypad whose counter
/// lags a tap looks unchanged for a reading or two, so the run waits — and
/// counting each wait towards "this is getting nowhere" ends a run that is
/// getting somewhere slowly.
///
/// Measured entering a PIN: tap, wait, tap, and the run stopped for want of
/// progress while the digits were going in.
#[test]
fn waiting_does_not_count_towards_getting_nowhere() {
    let judge = Scripted::new(vec![answer("tap", Some("A2"), 0.99, 0.02); 30]);
    let mut pilot = Pilot::new(
        Fake {
            inert: true,
            ..Fake::default()
        },
        judge,
    );

    let ending = pilot.pursue("press the key").expect("the run completes");

    // A screen that never moves still ends the run — as going in circles,
    // which is what it is, rather than as three failed actions when only one
    // action was ever taken.
    assert_eq!(
        ending,
        Ending::Uncertain {
            because: Indecision::NoProgress {
                repeated: Pilot::<Fake, Scripted>::VISITS_ALLOWED
            }
        },
        "got {ending:?}",
    );
}

/// A run that finds its goal already met on the first screen has done nothing,
/// and whoever started it should be able to tell. Measured: a search-and-open
/// run started on the article the run before it had left open, declared the
/// goal achieved, and had searched for nothing.
#[test]
fn a_run_can_say_how_many_actions_it_took() {
    let mut idle = Pilot::new(
        Fake::default(),
        Scripted::new(vec![answer("done", None, 0.99, 0.97)]),
    );
    let ending = idle.pursue("Open the article").expect("the run completes");
    assert!(
        matches!(ending, Ending::Finished(Outcome::Achieved)),
        "{ending:?}"
    );
    assert_eq!(idle.actions_taken(), 0);

    let mut busy = Pilot::new(
        Fake::default(),
        Scripted::new(vec![
            answer("tap", Some("A3"), 0.99, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    );
    busy.pursue("Open the article").expect("the run completes");
    assert_eq!(busy.actions_taken(), 1);
}

/// A screen that has been still since before the action was sent says nothing
/// about the action. Measured on a Flutter transfer form: `Continue` started a
/// quote that took about a second, the helper still reported the screen quiet
/// from before the tap, the run called the tap ineffective within 300ms, and
/// tapped Continue three times. Putting the keyboard away was misjudged the
/// same way.
#[test]
fn quiet_from_before_the_action_is_not_taken_as_its_result() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![
            answer("tap", Some("A2"), 0.99, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    };
    let mut pilot = Pilot::new(Slow::default(), judge);

    pilot.pursue("continue").expect("the run completes");

    let told = seen.borrow()[1]["previous_action"].to_string();
    assert!(
        !told.contains("did not change"),
        "the tap did change the screen: {told}"
    );
}

/// A device whose screen changes a few readings after an action, and which
/// reports it quiet all the while, since nothing has been drawn yet.
#[derive(Default)]
struct Slow {
    since_action: Option<u32>,
}

impl Device for Slow {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        let arrived = self.since_action.is_some_and(|reads| reads >= 4);
        if let Some(reads) = self.since_action.as_mut() {
            *reads += 1;
        }
        Ok(if arrived {
            screen_of(&["Go Back", "Confirm Transfer"]).quiet_for(Some(200))
        } else {
            screen_of(&["Go Back", "Continue"]).quiet_for(Some(5_000))
        })
    }
    fn perform(&mut self, _command: &Command) -> Result<Performed, Infallible> {
        self.since_action = Some(0);
        Ok(Performed::Done)
    }
}

/// A plan given to the pilot reaches the questions every step is asked.
#[test]
fn a_run_given_steps_asks_each_step_about_them() {
    struct Asked(std::rc::Rc<std::cell::RefCell<Vec<serde_json::Value>>>);
    impl Judge for Asked {
        type Error = Infallible;
        fn evaluate(
            &self,
            _state: serde_json::Value,
            questions: &StepQuestions<'_>,
        ) -> Result<StepAnswers, Infallible> {
            self.0
                .borrow_mut()
                .push(serde_json::to_value(questions).expect("serializes"));
            Ok(serde_json::from_value(answer("done", None, 0.99, 0.97)).expect("parses"))
        }
    }
    let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut pilot = Pilot::new(Fake::default(), Asked(std::rc::Rc::clone(&asked)))
        .following(["Open Network and Internet", "Turn on Wi-Fi"]);

    pilot.pursue("Turn on Wi-Fi").expect("the run completes");

    assert_eq!(
        asked.borrow()[0]["operation"]["instructions"]["goal"],
        serde_json::json!(["Open Network and Internet", "Turn on Wi-Fi"])
    );
}

/// A keypad that shows only how many digits are in, as a PIN pad does.
#[derive(Default)]
struct DigitPad {
    entered: usize,
}

impl Device for DigitPad {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        let count = format!("{} digits entered", self.entered);
        Ok(screen_of(&[
            "Go Back", "1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "DEL", &count,
        ]))
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        if matches!(command, Command::Tap(_)) {
            self.entered += 1;
        }
        Ok(Performed::Done)
    }
}

/// Which digit comes next is counting, and counting belongs in code. Told
/// only "tap 2, 4, 6, 8, 1, 0 in that order" and a pad that says how many are
/// in, Jev tapped 1, 2, 2, 2. Told the next key by name, it put 0.98 to 1.00
/// on the right one.
#[test]
fn a_run_entering_keys_is_told_which_key_comes_next() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![
            answer("tap", Some("A3"), 0.99, 0.02),
            answer("tap", Some("A5"), 0.99, 0.02),
            answer("tap", Some("A7"), 0.99, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    };
    let mut pilot = Pilot::new(DigitPad::default(), judge).entering_keys("246");

    pilot.pursue("enter the PIN").expect("the run completes");

    let seen = seen.borrow();
    assert_eq!(seen[0]["sequence"]["next_key"], "2", "{}", seen[0]);
    assert_eq!(seen[0]["sequence"]["entered_so_far"], 0);
    assert_eq!(seen[1]["sequence"]["next_key"], "4", "{}", seen[1]);
    assert_eq!(seen[2]["sequence"]["next_key"], "6", "{}", seen[2]);
}

/// The keys are named only where they can be pressed.
#[test]
fn a_screen_without_the_keys_is_told_nothing_about_them() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![answer("done", None, 0.99, 0.97)]),
    };
    let mut pilot = Pilot::new(Fake::default(), judge).entering_keys("246");

    pilot.pursue("open settings").expect("the run completes");

    assert!(
        seen.borrow()[0].get("sequence").is_none(),
        "{}",
        seen.borrow()[0]
    );
}

/// The questions say to look at it, as well as the state carrying it: with a
/// list of steps as the goal, the state alone left the operation at 0.62.
#[test]
fn a_run_entering_keys_points_its_questions_at_the_next_key() {
    struct Asked(std::rc::Rc<std::cell::RefCell<Vec<serde_json::Value>>>);
    impl Judge for Asked {
        type Error = Infallible;
        fn evaluate(
            &self,
            _state: serde_json::Value,
            questions: &StepQuestions<'_>,
        ) -> Result<StepAnswers, Infallible> {
            self.0
                .borrow_mut()
                .push(serde_json::to_value(questions).expect("serializes"));
            Ok(serde_json::from_value(answer("done", None, 0.99, 0.97)).expect("parses"))
        }
    }
    let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let mut pilot =
        Pilot::new(DigitPad::default(), Asked(std::rc::Rc::clone(&asked))).entering_keys("246");

    pilot.pursue("enter the PIN").expect("the run completes");

    let asked = asked.borrow();
    for head in ["operation", "tap_target"] {
        assert!(
            asked[0][head]["instructions"]["note"]
                .to_string()
                .contains("sequence.next_key"),
            "{head}: {}",
            asked[0][head]
        );
    }
}

/// A form that reformats what was typed into it, and does nothing else, while
/// the quote its Continue asked for is on its way.
#[derive(Default)]
struct Reformatting {
    taps: usize,
    reads: usize,
}

impl Device for Reformatting {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        use jev_pilot::snapshot::{Bounds, Element};
        self.reads += 1;
        let amount = if self.taps == 0 { "50" } else { "50.00" };
        Ok(Snapshot::new(vec![
            Element {
                label: amount.into(),
                detail: None,
                editable: true,
                bounds: Bounds::from_origin_size(0, 0, 400, 80),
            },
            Element {
                label: "Continue".into(),
                detail: None,
                editable: false,
                bounds: Bounds::from_origin_size(0, 200, 400, 80),
            },
        ])
        .expect("a screen"))
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        if matches!(command, Command::Tap(_)) {
            self.taps += 1;
        }
        Ok(Performed::Done)
    }
}

/// A form is the same place whatever its fields hold. Measured on a transfer
/// form: Continue's first tap turned "50" into "50.00" while its quote was on
/// the way, the reformatted form looked like somewhere new, and Continue was
/// tapped three times — here a quote each time, on a commit button a payment.
#[test]
fn a_button_is_not_pressed_again_because_a_field_reformatted_itself() {
    let mut pilot = Pilot::new(
        Reformatting::default(),
        Scripted::new(vec![
            answer("tap", Some("A2"), 0.99, 0.02),
            answer("tap", Some("A2"), 0.99, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    );

    pilot
        .pursue("continue past the form")
        .expect("the run completes");

    assert_eq!(pilot.device().taps, 1, "the second tap was waited out");
}

/// Each request can be kept as it was sent, so a step that went wrong can be
/// replayed against the model with its wording changed, rather than guessed at
/// from a reconstruction that asks something slightly different.
#[test]
fn a_recorded_judge_keeps_each_request_as_it_was_sent() {
    let dir = std::env::temp_dir().join("jev-pilot-test-recorded-requests");
    let _ = std::fs::remove_dir_all(&dir);
    let judge = jev_pilot::pilot::Recorded::new(
        Scripted::new(vec![
            answer("tap", Some("A3"), 0.99, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
        dir.clone(),
    );
    let mut pilot = Pilot::new(Fake::default(), judge);

    pilot.pursue("Turn on Wi-Fi").expect("the run completes");

    let first: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("step-001.json")).expect("the first request was kept"),
    )
    .expect("it is JSON");
    assert!(first["state"]["rows"].is_object(), "{first}");
    assert_eq!(first["questions"]["operation"]["type"], "choice");
    assert_eq!(first["model"], jev_pilot::client::DEFAULT_MODEL);
    assert!(dir.join("step-002.json").exists());
}

/// Told only that a keyboard is up, Jev put 0.42 on putting it away with the
/// form's Continue hidden behind it; told what a keyboard covers, 0.92.
#[test]
fn the_state_says_what_an_open_keyboard_covers() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![
            answer("tap", Some("A3"), 0.99, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    };
    let mut pilot = Pilot::new(Fake::default(), judge);

    pilot.pursue("fill the form in").expect("the run completes");

    let seen = seen.borrow();
    assert!(seen[0].get("keyboard_covers").is_none(), "{}", seen[0]);
    assert!(seen[1]["keyboard_covers"].is_string(), "{}", seen[1]);
}

/// A screen moving from one thing to the next is read as it passes: Confirm
/// Transfer gone from the summary and the PIN pad not yet drawn. Asked what to
/// do there, Jev was unsure and nothing it could be told raised waiting above
/// 0.14. Having just seen the screen move, the run looks again once before
/// asking anyone.
#[test]
fn an_uncertain_step_right_after_the_screen_moved_looks_again_before_asking() {
    let asked = std::cell::Cell::new(0_u32);
    let mut pilot = Pilot::new(
        Fake::default(),
        Scripted::new(vec![
            answer("tap", Some("A3"), 0.99, 0.02),
            answer("tap", Some("A3"), 0.10, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    )
    .requiring(Confidence::new(0.6).expect("valid"))
    .escalating_to(|_: &jev_pilot::pilot::Impasse<'_>| {
        asked.set(asked.get() + 1);
        Ok::<_, Infallible>(jev_pilot::pilot::Resolution::Stop)
    });

    pilot.pursue("go on").expect("the run completes");

    assert_eq!(asked.get(), 0, "it looked again rather than asking");
    assert!(
        pilot.device().performed.contains(&Command::Settle),
        "{:?}",
        pilot.device().performed
    );
}

/// A login form that has reset itself: one field, empty, and its button off.
#[derive(Default)]
struct ResetLogin {
    typed: Vec<String>,
}

impl Device for ResetLogin {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        use jev_pilot::snapshot::{Bounds, Element};
        let filled = !self.typed.is_empty();
        Ok(Snapshot::new(vec![
            Element {
                label: "Password".into(),
                detail: (!filled).then(|| "empty".into()),
                editable: true,
                bounds: Bounds::from_origin_size(0, 0, 400, 80),
            },
            Element {
                label: "Forgot your password?".into(),
                detail: None,
                editable: false,
                bounds: Bounds::from_origin_size(0, 200, 400, 80),
            },
        ])
        .expect("a screen"))
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        if let Command::TypeText { text, .. } = command {
            self.typed.push(text.to_string());
        }
        Ok(Performed::Done)
    }
}

/// The state names the fields that are empty and those the run has words for.
/// On a reset login form, with the history saying the password had been typed
/// and submitted, retyping it read 0.00; told both, 0.47 to 0.54.
#[test]
fn the_state_names_empty_fields_and_those_there_are_words_for() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![answer("done", None, 0.99, 0.97)]),
    };
    let mut pilot = Pilot::new(ResetLogin::default(), judge).supplying(["password"]);

    pilot.pursue("log in").expect("the run completes");

    let seen = seen.borrow();
    assert_eq!(
        seen[0]["empty_fields"],
        serde_json::json!(["Password"]),
        "{}",
        seen[0]
    );
    assert_eq!(
        seen[0]["words_ready_for"],
        serde_json::json!(["Password"]),
        "{}",
        seen[0]
    );
}

/// Unsure, on a screen with exactly one empty field it has the words for, the
/// run fills it in rather than asking: that is harmless, and it is what the
/// words were given for.
#[test]
fn an_unsure_step_fills_the_one_empty_field_it_has_words_for() {
    use jev_pilot::pilot::{Resolution, Writing};
    let asked = std::cell::Cell::new(false);
    let mut pilot = Pilot::new(
        ResetLogin::default(),
        Scripted::new(vec![
            answer("tap", Some("A2"), 0.20, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    )
    .requiring(Confidence::new(0.6).expect("valid"))
    .supplying(["password"])
    .escalating_to(|_: &jev_pilot::pilot::Impasse<'_>| {
        asked.set(true);
        Ok::<_, Infallible>(Resolution::Stop)
    })
    .writing_with(|_: &Writing<'_>| Ok::<_, Infallible>(Box::<str>::from("Password123!")));

    pilot.pursue("log in").expect("the run completes");

    assert!(!asked.get(), "nobody was asked");
    assert_eq!(pilot.device().typed, ["Password123!"]);
}

/// The reset login form, with its password field marked as one.
#[derive(Default)]
struct ProtectedLogin(ResetLogin);

impl Device for ProtectedLogin {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        Ok(self.0.observe()?.with_protected(vec![true, false]))
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        self.0.perform(command)
    }
}

/// What was typed into a password field is never repeated to the model: the
/// next step is told only that the supplied text was typed.
#[test]
fn what_was_typed_into_a_protected_field_is_not_repeated() {
    use jev_pilot::pilot::{Resolution, Writing};
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![
            answer("tap", Some("A2"), 0.20, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    };
    let mut pilot = Pilot::new(ProtectedLogin::default(), judge)
        .requiring(Confidence::new(0.6).expect("valid"))
        .supplying(["password"])
        .escalating_to(|_: &jev_pilot::pilot::Impasse<'_>| Ok::<_, Infallible>(Resolution::Stop))
        .writing_with(|_: &Writing<'_>| Ok::<_, Infallible>(Box::<str>::from("Password123!")));

    pilot.pursue("log in").expect("the run completes");

    assert_eq!(pilot.device().0.typed, ["Password123!"], "it was typed");
    let told: String = seen.borrow().iter().map(ToString::to_string).collect();
    assert!(!told.contains("Password123!"), "{told}");
    assert!(
        told.contains("Typed the supplied text into Password"),
        "{told}"
    );
}

/// A login button reading "Logging in..." is the app still at work.
struct LoggingIn;

impl Device for LoggingIn {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        Ok(screen_of(&["Forgot your password?"])
            .offering_but_refusing(vec!["Logging in...".into()]))
    }
    fn perform(&mut self, _command: &Command) -> Result<Performed, Infallible> {
        Ok(Performed::Done)
    }
}

/// A control or a message ending in an ellipsis is the app saying it is still
/// working, and the state says so in as many words. Measured: with "Logging
/// in..." only among the unavailable controls, Jev pressed submit again at
/// 0.72, the second login reset the form, and the password had to be typed
/// again; told the app was still working, it waited at 0.85 to 0.90.
#[test]
fn the_state_says_when_the_app_is_still_working() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![answer("done", None, 0.99, 0.97)]),
    };
    let mut pilot = Pilot::new(LoggingIn, judge);
    pilot.pursue("log in").expect("the run completes");
    let said = seen.borrow()[0]["in_progress"].to_string();
    assert!(said.contains("Logging in..."), "{said}");

    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![answer("done", None, 0.99, 0.97)]),
    };
    let mut pilot = Pilot::new(Fake::default(), judge);
    pilot.pursue("open settings").expect("the run completes");
    assert!(seen.borrow()[0].get("in_progress").is_none());
}

/// A budget spent doing the job is not a budget run out. A one-step run told
/// to tap Continue tapped it at 1.00 and reported `OutOfSteps { limit: 1 }`,
/// indistinguishable from a run that got nowhere. With the budget spent, the
/// screen it left is looked at once more — judged, not acted on.
#[test]
fn a_run_whose_last_step_reached_the_goal_ends_achieved() {
    let mut pilot = Pilot::new(
        Fake::default(),
        Scripted::new(vec![
            answer("tap", Some("A3"), 0.99, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    )
    .limited_to(1);

    let ending = pilot.pursue("Tap Continue").expect("the run completes");

    assert_eq!(ending, Ending::Finished(Outcome::Achieved));
    assert_eq!(
        pilot.device().performed.len(),
        1,
        "the last look acts on nothing"
    );
}

/// And a budget that did not reach the goal still runs out.
#[test]
fn a_run_whose_last_step_did_not_reach_the_goal_runs_out() {
    let mut pilot = Pilot::new(
        Fake::default(),
        Scripted::new(vec![
            answer("tap", Some("A3"), 0.99, 0.02),
            answer("tap", Some("A3"), 0.99, 0.02),
        ]),
    )
    .limited_to(1);

    let ending = pilot.pursue("Tap Continue").expect("the run completes");

    assert_eq!(ending, Ending::OutOfSteps { limit: 1 });
    assert_eq!(pilot.device().performed.len(), 1);
}

// ── Driving a browser ───────────────────────────────────────────────────────

mod browser {
    use super::{Recording, Scripted, answer};
    use jev_pilot::act::{DialogReply, Operation, Outcome};
    use jev_pilot::device::{Command, Device, Performed};
    use jev_pilot::pilot::{Ending, Pilot, Writing};
    use jev_pilot::platform::Platform;
    use jev_pilot::snapshot::{
        Bounds, Dialog, DialogKind, Element, NodeKey, Snapshot, Tab, TabKey,
    };
    use std::cell::RefCell;
    use std::convert::Infallible;
    use std::rc::Rc;

    /// The browser's operations, standing in for the real platform.
    struct Web;

    impl Platform for Web {
        fn name(&self) -> &'static str {
            "Web"
        }
        fn operations(&self) -> &'static [Operation] {
            &[
                Operation::Tap,
                Operation::TypeText,
                Operation::Submit,
                Operation::ScrollDown,
                Operation::Back,
                Operation::Navigate,
                Operation::SwitchTab,
                Operation::AcceptDialog,
                Operation::DismissDialog,
                Operation::Wait,
                Operation::Done,
                Operation::Blocked,
            ]
        }
    }

    fn row(label: &str, top: i32) -> Element {
        Element {
            label: label.into(),
            detail: None,
            editable: false,
            bounds: Bounds::from_origin_size(0, top, 100, 20),
        }
    }

    /// A browser whose screen depends on how many commands it has carried out.
    struct Browser {
        performed: Vec<Command>,
        screens: Vec<Snapshot>,
        outcomes: Vec<Option<&'static str>>,
    }

    impl Browser {
        fn new(
            screens: impl IntoIterator<Item = Snapshot>,
            outcomes: Vec<Option<&'static str>>,
        ) -> Self {
            Self {
                performed: Vec::new(),
                screens: screens.into_iter().collect(),
                outcomes,
            }
        }
    }

    impl Device for Browser {
        type Error = Infallible;
        fn platform(&self) -> &dyn Platform {
            &Web
        }
        fn observe(&mut self) -> Result<Snapshot, Infallible> {
            // The same screen read again is a fresh snapshot of it.
            let index = self.performed.len().min(self.screens.len() - 1);
            let shown = &self.screens[index];
            let mut again = Snapshot::new(shown.refs().map(|(_, e)| e.clone()).collect())
                .expect("fits")
                .at_url(shown.url().map(Box::from))
                .with_tabs(shown.tabs().map(|(_, tab)| tab.clone()).collect())
                .with_dialog(shown.dialog().cloned());
            again = again.with_node_keys(
                shown
                    .refs()
                    .map(|(handle, _)| shown.node_key(handle).ok().flatten().cloned())
                    .collect(),
            );
            Ok(again)
        }
        fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
            let said = self.outcomes.get(self.performed.len()).copied().flatten();
            self.performed.push(command.clone());
            Ok(said.map_or(Performed::Done, |words| Performed::Said(words.into())))
        }
    }

    fn page(url: &str, rows: &[&str], tabs: Vec<Tab>) -> Snapshot {
        Snapshot::new(
            rows.iter()
                .enumerate()
                .map(|(n, label)| row(label, i32::try_from(n).expect("small") * 40))
                .collect(),
        )
        .expect("fits")
        .at_url(Some(url.into()))
        .with_tabs(tabs)
    }

    fn results_tab() -> Tab {
        Tab {
            key: TabKey::new("tab-2"),
            title: "Results".into(),
            url: "https://example.test/results".into(),
        }
    }

    /// A link opened a tab. The run follows it, and then goes to an address it
    /// was given — by number, never by typing one.
    #[test]
    fn a_run_switches_to_a_newly_opened_tab_and_then_navigates_to_a_supplied_address() {
        let screens = [
            page(
                "https://example.test/",
                &["Open", "Close"],
                vec![results_tab()],
            ),
            page(
                "https://example.test/results",
                &["Next", "Prev"],
                Vec::new(),
            ),
            page(
                "https://example.test/other",
                &["Done", "Back to start"],
                Vec::new(),
            ),
        ];
        let mut pilot = Pilot::new(
            Browser::new(screens, vec![None, None]),
            Scripted::new(vec![
                answer("switch_tab", None, 0.99, 0.1),
                answer("navigate", None, 0.99, 0.5),
                answer("done", None, 0.99, 0.97),
            ]),
        )
        .navigating_to(["https://example.test/other"]);

        let ending = pilot
            .pursue("Reach the other page")
            .expect("the run completes");

        assert_eq!(ending, Ending::Finished(Outcome::Achieved));
        assert_eq!(
            pilot.device().performed,
            [
                Command::SwitchTab(TabKey::new("tab-2")),
                Command::Navigate("https://example.test/other".into()),
            ],
        );
    }

    /// Under a confirm the run answers it; nothing that touches the page is
    /// even a choice.
    #[test]
    fn under_a_confirm_the_run_answers_it_and_is_offered_nothing_else() {
        let confirm = Dialog {
            kind: DialogKind::Confirm,
            message: "Delete this draft?".into(),
            default_prompt: None,
        };
        let under = page("https://example.test/", &["Delete", "Keep"], Vec::new())
            .with_dialog(Some(confirm));
        let after = page("https://example.test/", &["Delete", "Keep"], Vec::new());
        let seen = Rc::new(RefCell::new(Vec::new()));
        let judge = Recording {
            seen: Rc::clone(&seen),
            turns: RefCell::new(vec![
                answer("dismiss_dialog", None, 0.99, 0.1),
                answer("done", None, 0.99, 0.97),
            ]),
        };
        let mut pilot = Pilot::new(Browser::new([under, after], vec![None]), judge);

        let ending = pilot.pursue("Keep the draft").expect("the run completes");

        assert_eq!(ending, Ending::Finished(Outcome::Achieved));
        assert_eq!(
            pilot.device().performed,
            [Command::Dialog(DialogReply::Dismiss)]
        );
        // The first state is the one judged under the dialog, and the judge
        // is told the dialog is there and what it says.
        let first = &seen.borrow()[0];
        assert_eq!(first["dialog"]["message"], "Delete this draft?");
        assert_eq!(first["dialog"]["kind"], "confirm");
    }

    /// Accepting a prompt takes its words from the composer, as an unsupplied
    /// field does: the model chooses to accept and never writes the words.
    #[test]
    fn accepting_a_prompt_asks_for_its_words() {
        let prompt = Dialog {
            kind: DialogKind::Prompt,
            message: "Name this draft".into(),
            default_prompt: Some("Untitled".into()),
        };
        let under = page("https://example.test/", &["Save", "Cancel"], Vec::new())
            .with_dialog(Some(prompt));
        let after = page("https://example.test/", &["Save", "Share"], Vec::new());
        let asked = Rc::new(RefCell::new(Vec::new()));
        let log = Rc::clone(&asked);
        let mut pilot = Pilot::new(
            Browser::new([under, after], vec![None]),
            Scripted::new(vec![
                answer("accept_dialog", None, 0.99, 0.1),
                answer("done", None, 0.99, 0.97),
            ]),
        )
        .writing_with(
            move |request: &Writing<'_>| -> Result<Box<str>, Infallible> {
                log.borrow_mut().push(request.field.describe());
                Ok("Quarterly plan".into())
            },
        );

        let ending = pilot.pursue("Name the draft").expect("the run completes");

        assert_eq!(ending, Ending::Finished(Outcome::Achieved));
        assert_eq!(asked.borrow().as_slice(), ["Name this draft"]);
        assert_eq!(
            pilot.device().performed,
            [Command::Dialog(DialogReply::Accept {
                words: Some("Quarterly plan".into())
            })],
        );
    }

    /// What the device says the last command did reaches the next step's
    /// previous action, and the step report that becomes the transcript.
    #[test]
    fn the_outcome_reaches_the_next_step_and_the_report() {
        let screens = [
            page("https://example.test/", &["Accept all", "Open"], Vec::new()),
            page(
                "https://example.test/",
                &["Accept all", "Open", "Menu"],
                Vec::new(),
            ),
        ];
        let seen = Rc::new(RefCell::new(Vec::new()));
        let judge = Recording {
            seen: Rc::clone(&seen),
            turns: RefCell::new(vec![
                answer("tap", Some("A2"), 0.99, 0.1),
                answer("done", None, 0.99, 0.97),
            ]),
        };
        let reports = Rc::new(RefCell::new(Vec::new()));
        let log = Rc::clone(&reports);
        let mut pilot = Pilot::new(
            Browser::new(
                screens,
                vec![Some("the tap was not made: a cookie banner covers it")],
            ),
            judge,
        )
        .watching(move |step| log.borrow_mut().push(step.outcome.clone()));

        pilot.pursue("Open it").expect("the run completes");

        let second = seen.borrow()[1]["previous_action"].to_string();
        assert!(second.contains("Open"), "got {second}");
        assert!(
            second.contains("the tap was not made: a cookie banner covers it"),
            "got {second}"
        );
        assert_eq!(
            reports.borrow().first().cloned().flatten().as_deref(),
            Some("the tap was not made: a cookie banner covers it"),
        );
    }

    /// The transcript says which page each step was on, which an origin alone
    /// cannot: two steps on one site are often two different forms.
    #[test]
    fn each_report_carries_the_address_of_its_page() {
        /// Turns the page only on a tap, so the pilot's own settling and
        /// re-reading see the page the step was judged on.
        struct Pages {
            taps: usize,
            screens: Vec<Snapshot>,
        }
        impl Device for Pages {
            type Error = Infallible;
            fn platform(&self) -> &dyn Platform {
                &Web
            }
            fn observe(&mut self) -> Result<Snapshot, Infallible> {
                let shown = &self.screens[self.taps.min(self.screens.len() - 1)];
                Ok(
                    Snapshot::new(shown.refs().map(|(_, e)| e.clone()).collect())
                        .expect("fits")
                        .at_url(shown.url().map(Box::from)),
                )
            }
            fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
                if matches!(command, Command::Tap(_)) {
                    self.taps += 1;
                }
                Ok(Performed::Done)
            }
        }
        let screens = [
            page("https://example.test/cart", &["Check out"], Vec::new()),
            page("https://example.test/checkout?step=2", &["Pay"], Vec::new()),
        ];
        let judge = Recording {
            seen: Rc::new(RefCell::new(Vec::new())),
            turns: RefCell::new(vec![
                answer("tap", Some("A1"), 0.99, 0.1),
                answer("done", None, 0.99, 0.97),
            ]),
        };
        let urls = Rc::new(RefCell::new(Vec::new()));
        let log = Rc::clone(&urls);
        let pages = Pages {
            taps: 0,
            screens: screens.into(),
        };
        let mut pilot = Pilot::new(pages, judge)
            .watching(move |step| log.borrow_mut().push(step.url.map(str::to_owned)));

        pilot.pursue("Check out").expect("the run completes");

        assert_eq!(
            *urls.borrow(),
            [
                Some("https://example.test/cart".to_owned()),
                Some("https://example.test/checkout?step=2".to_owned()),
            ]
        );
    }

    /// Keys on rows are how a browser presses them, and the run never sees one.
    #[test]
    fn a_tap_on_a_keyed_row_is_pressed_by_its_key() {
        let keyed = page("https://example.test/", &["Open", "Close"], Vec::new())
            .with_node_keys(vec![Some(NodeKey::new("9:1")), Some(NodeKey::new("9:2"))]);
        let after = page(
            "https://example.test/",
            &["Open", "Close", "Menu"],
            Vec::new(),
        );
        let mut pilot = Pilot::new(
            Browser::new([keyed, after], vec![None]),
            Scripted::new(vec![
                answer("tap", Some("A1"), 0.99, 0.1),
                answer("done", None, 0.99, 0.97),
            ]),
        );

        pilot.pursue("Open it").expect("the run completes");

        assert!(
            matches!(
                pilot.device().performed.as_slice(),
                [Command::Press { node, .. }] if *node == NodeKey::new("9:1")
            ),
            "got {:?}",
            pilot.device().performed
        );
    }
}

/// A page whose link starts a network call: the old page stays up, quiet from
/// a moment after the tap (a progress bar was drawn), until the new one
/// arrives a second and a half later.
#[derive(Default)]
struct Fetching {
    tapped: Option<std::time::Instant>,
}

impl Device for Fetching {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        let since = self
            .tapped
            .map(|at| u32::try_from(at.elapsed().as_millis()).unwrap_or(u32::MAX));
        Ok(match since {
            Some(ms) if ms >= 1_500 => screen_of(&["Issue one", "Issue two"]).quiet_for(Some(400)),
            Some(ms) => screen_of(&["Code", "Issues"]).quiet_for(Some(ms.saturating_sub(30))),
            None => screen_of(&["Code", "Issues"]).quiet_for(Some(5_000)),
        })
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        if matches!(command, Command::Tap(_)) && self.tapped.is_none() {
            self.tapped = Some(std::time::Instant::now());
        }
        Ok(Performed::Done)
    }
}

/// An action whose screen is still on its way when it is judged gets one more
/// look before anyone is asked. Measured on GitHub: the Issues tab was tapped,
/// the old page sat quiet while the new one was fetched, the next judgement
/// was made about the old page and fell under the floor, and the question it
/// asked waited five minutes on a page that had long since changed.
#[test]
fn an_unsure_step_after_an_action_that_seemed_to_do_nothing_looks_again_before_asking() {
    use jev_pilot::pilot::{Impasse, Resolution};
    let asked = std::rc::Rc::new(std::cell::Cell::new(false));
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![
            answer("tap", Some("A2"), 0.9, 0.1),
            answer("tap", Some("A1"), 0.45, 0.3),
            answer("done", None, 0.99, 0.97),
        ]),
    };
    let asking = std::rc::Rc::clone(&asked);
    let mut pilot = Pilot::new(Fetching::default(), judge)
        .requiring(Confidence::new(0.6).expect("valid"))
        .escalating_to(move |_: &Impasse<'_>| {
            asking.set(true);
            Ok::<_, Infallible>(Resolution::Stop)
        });

    let ending = pilot
        .pursue("Open the Issues tab")
        .expect("the run completes");

    assert!(!asked.get(), "nobody was asked");
    assert_eq!(ending, Ending::Finished(Outcome::Achieved));
    let last = seen
        .borrow()
        .last()
        .map_or_else(String::new, ToString::to_string);
    assert!(last.contains("Issue one"), "{last}");
}

/// A page whose first tap is refused at click time, as a browser refuses a
/// tap on a row it finds replaced or covered, and whose screen never changes.
#[derive(Default)]
struct RefusesFirstTap {
    taps: u32,
}

impl Device for RefusesFirstTap {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        Ok(screen_of(&["Unstar", "1 star"]))
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        if matches!(command, Command::Tap(_)) {
            self.taps += 1;
            if self.taps == 1 {
                return Ok(Performed::Refused("the tap was not made: covered".into()));
            }
        }
        Ok(Performed::Done)
    }
}

/// A tap that was refused was never made, so choosing it again is not a
/// repeat to be waited out. Measured on GitHub: Unstar was refused once,
/// and the guard against repeating then turned the next two tries into
/// waits, so it was never pressed.
#[test]
fn a_refused_action_chosen_again_is_tried_again() {
    let mut pilot = Pilot::new(
        RefusesFirstTap::default(),
        Scripted::new(vec![
            answer("tap", Some("A1"), 0.9, 0.2),
            answer("tap", Some("A1"), 0.9, 0.2),
            answer("done", None, 0.99, 0.97),
        ]),
    );

    let ending = pilot
        .pursue("Unstar the repository")
        .expect("the run completes");

    assert_eq!(ending, Ending::Finished(Outcome::Achieved));
    assert_eq!(pilot.device().taps, 2, "the refused tap was tried again");
    assert_eq!(
        pilot.actions_taken(),
        1,
        "a refused tap is not an action taken"
    );
}

/// A refused tap was never made, so its step is recorded as not having acted.
/// It was recorded as acted, and a transcript could tell only from the
/// outcome's wording.
#[test]
fn a_refused_step_is_recorded_as_not_acted() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let log = std::rc::Rc::clone(&seen);
    let mut pilot = Pilot::new(
        RefusesFirstTap::default(),
        Scripted::new(vec![
            answer("tap", Some("A1"), 0.9, 0.2),
            answer("tap", Some("A1"), 0.9, 0.2),
            answer("done", None, 0.99, 0.97),
        ]),
    )
    .watching(move |step| log.borrow_mut().push(step.acted));

    pilot
        .pursue("Unstar the repository")
        .expect("the run completes");

    assert_eq!(
        seen.borrow()[..2],
        [false, true],
        "the refused tap did not act; the second did"
    );
}

/// A form of three empty fields with a button under them, where each field
/// fills in once something is typed into it.
#[derive(Default)]
struct Decision {
    typed: Vec<(i32, String)>,
}

impl Device for Decision {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        use jev_pilot::snapshot::{Bounds, Element};
        let field = |label: &str, y: i32| Element {
            label: label.into(),
            detail: (!self.typed.iter().any(|(at, _)| *at == y + 40)).then(|| "empty".into()),
            editable: true,
            bounds: Bounds::from_origin_size(0, y, 400, 80),
        };
        Ok(Snapshot::new(vec![
            field("Decision", 0),
            field("Why", 100),
            field("Also considered", 200),
            Element {
                label: "Record it".into(),
                detail: None,
                editable: false,
                bounds: Bounds::from_origin_size(0, 300, 400, 80),
            },
        ])
        .expect("a screen"))
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        if let Command::TypeText { at, text } = command {
            self.typed.push((at.y, text.to_string()));
        }
        Ok(Performed::Done)
    }
}

/// A tap on an empty field the run has words for is how the model says "this
/// one", and the words are typed there. A tap alone focuses the field and
/// changes nothing to see, so the model tapped it again and again. Measured on
/// a three-field form with words for every field: three taps on the first
/// field, then a question, for each field in turn.
#[test]
fn a_tap_on_an_empty_field_with_words_types_them() {
    use jev_pilot::pilot::Writing;
    let mut pilot = Pilot::new(
        Decision::default(),
        Scripted::new(vec![
            answer("tap", Some("A2"), 0.93, 0.1),
            answer("tap", Some("A1"), 0.93, 0.1),
            answer("done", None, 0.99, 0.97),
        ]),
    )
    .requiring(Confidence::new(0.4).expect("valid"))
    .supplying(["Decision", "Why", "Also considered"])
    .writing_with(|writing: &Writing<'_>| {
        Ok::<_, Infallible>(Box::<str>::from(format!(
            "words for {}",
            writing.field.label
        )))
    });

    pilot
        .pursue("record the decision")
        .expect("the run completes");

    let typed: Vec<&str> = pilot
        .device()
        .typed
        .iter()
        .map(|(_, t)| t.as_str())
        .collect();
    assert_eq!(typed, ["words for Why", "words for Decision"]);
}

/// A drop-down that already shows the wrong choice.
#[derive(Default)]
struct Ticket {
    typed: Vec<String>,
}

impl Device for Ticket {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        use jev_pilot::snapshot::{Bounds, Element};
        let current = self.typed.last().map_or("p1", String::as_str);
        Ok(Snapshot::new(vec![
            Element {
                label: "Priority".into(),
                detail: Some(format!("{current} (options: p1, p2, p3, p4)").into()),
                editable: true,
                bounds: Bounds::from_origin_size(0, 0, 400, 80),
            },
            Element {
                label: "Save".into(),
                detail: None,
                editable: false,
                bounds: Bounds::from_origin_size(0, 200, 400, 80),
            },
        ])
        .expect("a screen")
        .with_field_only(vec![true, false]))
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        if let Command::TypeText { text, .. } = command {
            self.typed.push(text.to_string());
        }
        Ok(Performed::Done)
    }
}

/// A drop-down always shows a choice, so it is never empty, and one the run has
/// words for was never set: the form went with its default. Measured: "Choose
/// p3 in Priority" skipped on every step, and the ticket saved with p1.
#[test]
fn an_unsure_step_sets_a_drop_down_it_has_words_for_once() {
    use jev_pilot::pilot::{Resolution, Writing};
    let mut pilot = Pilot::new(
        Ticket::default(),
        Scripted::new(vec![
            answer("tap", Some("A2"), 0.20, 0.02),
            answer("tap", Some("A2"), 0.20, 0.02),
            answer("done", None, 0.99, 0.97),
        ]),
    )
    .requiring(Confidence::new(0.6).expect("valid"))
    .supplying(["priority"])
    .escalating_to(|_: &jev_pilot::pilot::Impasse<'_>| Ok::<_, Infallible>(Resolution::Stop))
    .writing_with(|_: &Writing<'_>| Ok::<_, Infallible>(Box::<str>::from("p3")));

    pilot
        .pursue("save a ticket with priority p3")
        .expect("the run completes");

    assert_eq!(pilot.device().typed, ["p3"], "set once, and not again");
}

/// A form whose one field the page requires, which nothing fills in.
struct Required;

impl Device for Required {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        use jev_pilot::snapshot::{Bounds, Element};
        Ok(Snapshot::new(vec![
            Element {
                label: "Why".into(),
                detail: Some("empty, required".into()),
                editable: true,
                bounds: Bounds::from_origin_size(0, 0, 400, 80),
            },
            Element {
                label: "Reassign".into(),
                detail: None,
                editable: false,
                bounds: Bounds::from_origin_size(0, 200, 400, 80),
            },
        ])
        .expect("a screen"))
    }
    fn perform(&mut self, _command: &Command) -> Result<Performed, Infallible> {
        Ok(Performed::Done)
    }
}

/// A submit that changes nothing while a required field is empty was blocked
/// by the browser's own check, and the next step is told which field it was.
/// Measured: Reassign pressed four times with the Why beside it empty, each
/// counted only as a step that left the screen as it was.
#[test]
fn a_press_that_changes_nothing_names_the_required_field_left_empty() {
    let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let judge = Recording {
        seen: std::rc::Rc::clone(&seen),
        turns: std::cell::RefCell::new(vec![
            answer("tap", Some("A2"), 0.95, 0.1),
            answer("done", None, 0.99, 0.97),
        ]),
    };
    let mut pilot = Pilot::new(Required, judge);

    pilot.pursue("reassign it").expect("the run completes");

    let seen = seen.borrow();
    let previous = seen[1]["previous_action"].as_str().unwrap_or_default();
    assert!(
        previous.contains("Why is required and still empty"),
        "{previous}"
    );
    assert_eq!(
        seen[1]["empty_fields"],
        serde_json::json!(["Why"]),
        "{}",
        seen[1]
    );
}

/// A list with an "Add a task" form above it: sending the form brings the
/// page back with the new task listed and the form empty again.
#[derive(Default)]
struct AddTask {
    title: Option<String>,
    typed: Vec<String>,
    sent: usize,
}

impl Device for AddTask {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        use jev_pilot::snapshot::{Bounds, Element};
        let mut rows = vec![
            Element {
                label: "Title".into(),
                detail: Some(self.title.clone().unwrap_or_else(|| "empty".into()).into()),
                editable: true,
                bounds: Bounds::from_origin_size(0, 0, 400, 80),
            },
            Element {
                label: "Add the task".into(),
                detail: None,
                editable: false,
                bounds: Bounds::from_origin_size(0, 100, 400, 80),
            },
        ];
        for task in 0..self.sent {
            rows.push(Element {
                label: format!("Check logs {task}").into(),
                detail: None,
                editable: false,
                bounds: Bounds::from_origin_size(
                    0,
                    200 + 100 * i32::try_from(task).unwrap_or(0),
                    400,
                    80,
                ),
            });
        }
        Ok(Snapshot::new(rows).expect("a screen"))
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        match command {
            Command::TypeText { text, .. } => {
                self.typed.push(text.to_string());
                self.title = Some(text.to_string());
            }
            Command::Tap(point) if point.y == 140 => {
                self.sent += 1;
                self.title = None;
            }
            _ => {}
        }
        Ok(Performed::Done)
    }
}

/// A plan is steps to do once. Once it has been carried out and the page has
/// come back with the form empty, typing the same words into the same field
/// again is starting it over, and is asked about. Measured: a task added, and
/// then typed and sent a second time on the form the page showed again.
#[test]
fn a_planned_run_asks_before_typing_the_same_words_into_a_field_again() {
    use jev_pilot::pilot::{Resolution, Writing};
    let asked = std::cell::RefCell::new(Vec::new());
    let mut pilot = Pilot::new(
        AddTask::default(),
        Scripted::new(vec![
            answer("tap", Some("A1"), 0.95, 0.1),
            answer("tap", Some("A2"), 0.95, 0.1),
            answer("tap", Some("A1"), 0.95, 0.1),
            answer("done", None, 0.99, 0.97),
        ]),
    )
    .following(["Type the title into Title", "Press Add the task"])
    .supplying(["Title"])
    .escalating_to(|impasse: &jev_pilot::pilot::Impasse<'_>| {
        asked.borrow_mut().push(impasse.because.to_string());
        Ok::<_, Infallible>(Resolution::Stop)
    })
    .writing_with(|_: &Writing<'_>| Ok::<_, Infallible>(Box::<str>::from("Check logs")));

    let ending = pilot
        .pursue("Add a task titled Check logs")
        .expect("the run completes");

    assert_eq!(
        pilot.device().typed,
        ["Check logs"],
        "typed once: {ending:?}"
    );
    assert_eq!(pilot.device().sent, 1);
    assert_eq!(asked.borrow().len(), 1, "{:?}", asked.borrow());
    assert!(asked.borrow()[0].contains("again"), "{:?}", asked.borrow());
}
