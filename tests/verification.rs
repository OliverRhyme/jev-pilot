//! Checking that what was reached is what was asked for.

use jev_pilot::act::Outcome;
use jev_pilot::device::{Command, Device, Performed};
use jev_pilot::judgment::Criterion;
use jev_pilot::pilot::{Ending, Judge, Pilot};
use jev_pilot::platform::Android;
use jev_pilot::platform::Platform;
use jev_pilot::snapshot::Snapshot;
use jev_pilot::step::{StepAnswers, StepQuestions};
use std::cell::RefCell;
use std::convert::Infallible;

const SETTINGS: &str = include_str!("fixtures/settings.xml");

#[derive(Default)]
struct Fake {
    performed: Vec<Command>,
}

impl Device for Fake {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        Ok(Android.parse_hierarchy(SETTINGS).expect("fixture parses"))
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        self.performed.push(command.clone());
        Ok(Performed::Done)
    }
}

/// Records the questions it was asked, so the checks can be seen on the wire.
struct Scripted {
    turns: RefCell<Vec<serde_json::Value>>,
    asked: RefCell<Vec<serde_json::Value>>,
}

impl Scripted {
    fn new(turns: Vec<serde_json::Value>) -> Self {
        Self {
            turns: RefCell::new(turns),
            asked: RefCell::new(Vec::new()),
        }
    }
}

impl Judge for Scripted {
    type Error = Infallible;
    fn evaluate(
        &self,
        _state: serde_json::Value,
        questions: &StepQuestions<'_>,
    ) -> Result<StepAnswers, Infallible> {
        self.asked
            .borrow_mut()
            .push(serde_json::to_value(questions).expect("serializes"));
        let next = self.turns.borrow_mut().remove(0);
        Ok(serde_json::from_value(next).expect("scripted answer parses"))
    }
}

/// `done` plus a satisfied `goal_met`, with one acceptance check failing.
fn verdict(check: f64) -> serde_json::Value {
    serde_json::json!({
        "operation": { "type": "choice", "choice": "done", "confidence": 0.99 },
        "goal_met": { "type": "score", "score": 1.9, "confidence": 0.9 },
        "is_error_screen": { "type": "noul", "noul": 0.01 },
        "check_0": { "type": "noul", "noul": check },
    })
}

fn keep_going() -> serde_json::Value {
    serde_json::json!({
        "operation": { "type": "choice", "choice": "back", "confidence": 0.99 },
        "goal_met": { "type": "score", "score": 0.2, "confidence": 0.9 },
        "is_error_screen": { "type": "noul", "noul": 0.01 },
        "check_0": { "type": "noul", "noul": 0.02 },
    })
}

/// Each acceptance check becomes its own judgment in the same request, so it
/// costs no extra round trip. They are the difference between "something that
/// looks like the goal" and the goal.
#[test]
fn acceptance_checks_are_asked_alongside_everything_else() {
    let judge = Scripted::new(vec![verdict(0.97)]);
    let mut pilot = Pilot::new(Fake::default(), judge)
        .confirming(["The thing playing is a full video, not a Short"]);

    pilot.pursue("Play a video").expect("completes");

    let asked = &pilot.judge().asked.borrow()[0];
    assert_eq!(asked["check_0"]["type"], "noul", "{asked}");
    let rendered = asked["check_0"]["instructions"].to_string();
    assert!(rendered.contains("not a Short"), "{rendered}");
}

/// The case this exists for. A run reached something that satisfied a general
/// "is the goal met?" and failed the specific thing the goal asked for. Taking
/// the verdict at face value reports success for the wrong outcome.
#[test]
fn a_verdict_is_refused_when_an_acceptance_check_fails() {
    let judge = Scripted::new(vec![verdict(0.03), keep_going(), keep_going()]);
    let mut pilot = Pilot::new(Fake::default(), judge)
        .confirming(["The thing playing is a full video, not a Short"])
        .limited_to(2);

    let ending = pilot.pursue("Play a video about Jev").expect("completes");

    assert_eq!(
        ending,
        Ending::OutOfSteps { limit: 2 },
        "the run must carry on rather than declare success"
    );
}

/// With every check satisfied, the verdict stands.
#[test]
fn a_verdict_stands_when_the_checks_agree() {
    let judge = Scripted::new(vec![verdict(0.97)]);
    let mut pilot = Pilot::new(Fake::default(), judge)
        .confirming(["The thing playing is a full video, not a Short"]);

    assert_eq!(
        pilot.pursue("Play a video").expect("completes"),
        Ending::Finished(Outcome::Achieved)
    );
}

/// The next step is told which check failed, so it can do something about it
/// rather than choosing the same wrong thing again.
#[test]
fn the_failed_check_is_carried_into_the_next_step() {
    let judge = Scripted::new(vec![verdict(0.03), keep_going(), keep_going()]);
    let mut pilot = Pilot::new(Fake::default(), judge)
        .confirming(["The thing playing is a full video, not a Short"])
        .limited_to(2);

    pilot.pursue("Play a video").expect("completes");

    let second = &pilot.judge().asked.borrow()[1];
    let goal_met = second["goal_met"]["instructions"].to_string();
    assert!(
        goal_met.contains("not a Short") || goal_met.contains("rejected"),
        "the second step should know the first was refused: {goal_met}"
    );
}

fn wait() -> serde_json::Value {
    serde_json::json!({
        "operation": { "type": "choice", "choice": "wait", "confidence": 0.99 },
        "goal_met": { "type": "score", "score": 0.2, "confidence": 0.9 },
        "is_error_screen": { "type": "noul", "noul": 0.01 },
        "check_0": { "type": "noul", "noul": 0.02 },
    })
}

/// A run out of steps says where they went and which claims were last judged
/// false, so "out of steps" after one action is not a mystery: here a verdict
/// refused for its claim, a wait, and one action, with the claim still false.
#[test]
fn a_run_out_of_steps_says_how_its_steps_went_and_what_still_failed() {
    let judge = Scripted::new(vec![verdict(0.03), wait(), keep_going(), keep_going()]);
    let mut pilot = Pilot::new(Fake::default(), judge)
        .confirming(["The thing playing is a full video, not a Short"])
        .limited_to(3);

    let ending = pilot.pursue("Play a video about Jev").expect("completes");

    assert_eq!(ending, Ending::OutOfSteps { limit: 3 });
    let spent = pilot.spent();
    assert_eq!(spent.steps, 4, "three steps and the last look");
    assert_eq!(spent.waits, 1);
    assert_eq!(spent.verdicts_refused, 1);
    assert_eq!(
        spent.unmet,
        ["The thing playing is a full video, not a Short"].map(Box::<str>::from)
    );
}

/// Once every step of a plan is done, the run has nothing left to act for:
/// an action that goes on is a question for whoever is there, not a step.
/// Measured: told to accept one item and reject another and leave a third
/// alone, a run did both and then pressed Accept on the third.
#[test]
fn a_run_whose_plan_is_done_does_not_go_on_acting() {
    let mut pilot = Pilot::new(
        Fake::default(),
        Scripted::new(vec![serde_json::json!({
            "operation": { "type": "choice", "choice": "tap", "confidence": 0.95 },
            "tap_target": { "type": "choice", "choice": "A3", "confidence": 0.95 },
            "goal_met": { "type": "score", "score": 0.6, "confidence": 0.9 },
            "is_error_screen": { "type": "noul", "noul": 0.01 },
            "plan_done": { "type": "noul", "noul": 0.95 },
        })]),
    )
    .following(["Accept P-002", "Reject P-003"]);

    let ending = pilot
        .pursue("Accept P-002 and reject P-003")
        .expect("completes");

    assert_eq!(
        ending,
        Ending::Uncertain {
            because: jev_pilot::act::Indecision::PlanDone
        }
    );
    assert!(
        pilot.device().performed.is_empty(),
        "{:?}",
        pilot.device().performed
    );
    assert_eq!(pilot.judge().asked.borrow()[0]["plan_done"]["type"], "noul");
}

/// Without a plan there is no list of steps to be done with, so the question
/// is not asked.
#[test]
fn a_run_with_no_plan_is_not_asked_whether_its_plan_is_done() {
    let judge = Scripted::new(vec![verdict(0.97)]);
    let mut pilot = Pilot::new(Fake::default(), judge).confirming(["Settings is open"]);

    pilot.pursue("Open settings").expect("completes");

    assert!(pilot.judge().asked.borrow()[0].get("plan_done").is_none());
}

/// An item the caller said to leave alone is never acted on by the run's own
/// choice: a row naming it goes to whoever is there as a question, however
/// sure the model is.
#[test]
fn a_row_naming_an_item_to_leave_alone_is_asked_about_not_acted_on() {
    let mut pilot = Pilot::new(
        Fake::default(),
        Scripted::new(vec![serde_json::json!({
            "operation": { "type": "choice", "choice": "tap", "confidence": 0.95 },
            "tap_target": { "type": "choice", "choice": "A3", "confidence": 0.95 },
            "goal_met": { "type": "score", "score": 0.2, "confidence": 0.9 },
            "is_error_screen": { "type": "noul", "noul": 0.01 },
        })]),
    )
    .avoiding(["network and internet"]);

    let ending = pilot.pursue("Open Connected devices").expect("completes");

    assert_eq!(
        ending,
        Ending::Uncertain {
            because: jev_pilot::act::Indecision::Avoided {
                row: "Network and Internet — Mobile, Wi\u{2011}Fi, hotspot".into(),
                item: "network and internet".into(),
            }
        }
    );
    assert!(
        pilot.device().performed.is_empty(),
        "{:?}",
        pilot.device().performed
    );
}

/// Words the run typed into a field are not the page showing them. Measured
/// on a form that adds a task: `The page shows "QA-136 net"` was judged true
/// as soon as the title field held it, and the run ended achieved with
/// nothing submitted.
#[test]
fn a_claim_is_not_confirmed_by_words_only_a_field_holds() {
    use jev_pilot::snapshot::{Bounds, Element};

    struct Form;
    impl Device for Form {
        type Error = Infallible;
        fn platform(&self) -> &dyn Platform {
            &Android
        }
        fn observe(&mut self) -> Result<Snapshot, Infallible> {
            Ok(Snapshot::new(vec![
                Element {
                    label: "Title".into(),
                    detail: Some("QA-136 net".into()),
                    editable: true,
                    bounds: Bounds::from_origin_size(0, 0, 200, 40),
                },
                Element {
                    label: "Add a task".into(),
                    detail: None,
                    editable: false,
                    bounds: Bounds::from_origin_size(0, 60, 200, 40),
                },
            ])
            .expect("a screen"))
        }
        fn perform(&mut self, _command: &Command) -> Result<Performed, Infallible> {
            Ok(Performed::Done)
        }
    }

    let sure = || {
        serde_json::json!({
            "operation": { "type": "choice", "choice": "done", "confidence": 0.99 },
            "goal_met": { "type": "score", "score": 1.9, "confidence": 0.9 },
            "is_error_screen": { "type": "noul", "noul": 0.01 },
            "check_0": { "type": "noul", "noul": 0.99 },
        })
    };
    let mut pilot = Pilot::new(Form, Scripted::new(vec![sure(), sure()]))
        .confirming(["The page shows \"QA-136 net\""])
        .limited_to(1);

    assert_eq!(
        pilot.pursue("Add the task QA-136 net").expect("completes"),
        Ending::OutOfSteps { limit: 1 },
    );
}

/// The same words shown by the page as well as held by a field confirm the
/// claim as usual: only words nothing but a field holds are taken back.
#[test]
fn a_claim_is_confirmed_by_words_the_page_shows_beside_a_field() {
    use jev_pilot::snapshot::{Bounds, Element};

    struct Added;
    impl Device for Added {
        type Error = Infallible;
        fn platform(&self) -> &dyn Platform {
            &Android
        }
        fn observe(&mut self) -> Result<Snapshot, Infallible> {
            Ok(Snapshot::new(vec![
                Element {
                    label: "Title".into(),
                    detail: Some("QA-136 net".into()),
                    editable: true,
                    bounds: Bounds::from_origin_size(0, 0, 200, 40),
                },
                Element {
                    label: "QA-136 net".into(),
                    detail: Some("added just now".into()),
                    editable: false,
                    bounds: Bounds::from_origin_size(0, 60, 200, 40),
                },
            ])
            .expect("a screen"))
        }
        fn perform(&mut self, _command: &Command) -> Result<Performed, Infallible> {
            Ok(Performed::Done)
        }
    }

    let sure = serde_json::json!({
        "operation": { "type": "choice", "choice": "done", "confidence": 0.99 },
        "goal_met": { "type": "score", "score": 1.9, "confidence": 0.9 },
        "is_error_screen": { "type": "noul", "noul": 0.01 },
        "check_0": { "type": "noul", "noul": 0.99 },
    });
    let mut pilot = Pilot::new(Added, Scripted::new(vec![sure]))
        .confirming(["The page shows \u{201c}QA-136 net\u{201d}"]);

    assert_eq!(
        pilot.pursue("Add the task QA-136 net").expect("completes"),
        Ending::Finished(Outcome::Achieved),
    );
}

/// A screen with nothing on it is not evidence that anything was achieved.
///
/// Mid-transition the hierarchy can come back empty. The state then carries no
/// rows, every question is answered from nothing, and a confident yes to "is
/// the goal met?" is a judgement about an empty room. Observed live: a run
/// declared success on a blank frame while the device was in fact on an
/// entirely different screen.
#[test]
fn a_verdict_on_an_empty_screen_is_not_accepted() {
    struct Blank;
    impl Device for Blank {
        type Error = Infallible;
        fn platform(&self) -> &dyn Platform {
            &Android
        }
        fn observe(&mut self) -> Result<Snapshot, Infallible> {
            Ok(Snapshot::new(Vec::new()).expect("an empty screen"))
        }
        fn perform(&mut self, _command: &Command) -> Result<Performed, Infallible> {
            Ok(Performed::Done)
        }
    }

    let confident = || {
        serde_json::json!({
            "operation": { "type": "choice", "choice": "done", "confidence": 0.99 },
            "goal_met": { "type": "score", "score": 1.9, "confidence": 0.9 },
            "is_error_screen": { "type": "noul", "noul": 0.01 },
            "check_0": { "type": "noul", "noul": 0.99 },
        })
    };

    let mut pilot = Pilot::new(
        Blank,
        Scripted::new(vec![confident(), confident(), confident()]),
    )
    .confirming(["The Storage screen is open"])
    .limited_to(2);

    assert_eq!(
        pilot.pursue("Open Storage").expect("completes"),
        Ending::OutOfSteps { limit: 2 },
        "nothing on screen cannot confirm anything"
    );
}

/// A criterion may say what a yes and a no look like for it specifically.
///
/// The generic pair ("the screen plainly shows this to be so" / "it is not so,
/// or cannot be told") is a fallback, not a good answer: the guidance is to put
/// the boundary cases in the criteria, and only the caller knows where the
/// boundary of their own claim lies.
#[test]
fn a_criterion_may_carry_its_own_boundary_cases() {
    let judge = Scripted::new(vec![verdict(0.97)]);
    let mut pilot = Pilot::new(Fake::default(), judge).confirming([Criterion::that(
        "The thing playing is a full-length video",
    )
    .where_true("A player is open on an item lasting minutes, with a scrubber")
    .where_false("A Short, a preview, a thumbnail, or a still results list")]);

    pilot.pursue("Play a video").expect("completes");

    let asked = &pilot.judge().asked.borrow()[0];
    let poles = &asked["check_0"]["criteria"];
    assert!(
        poles["true"].as_str().unwrap_or("").contains("scrubber"),
        "{poles}"
    );
    assert!(
        poles["false"].as_str().unwrap_or("").contains("Short"),
        "{poles}"
    );
}

/// A bare string still works, and gets the generic pair.
#[test]
fn a_plain_string_is_still_a_criterion() {
    let judge = Scripted::new(vec![verdict(0.97)]);
    let mut pilot = Pilot::new(Fake::default(), judge).confirming(["A video is playing"]);

    pilot.pursue("Play a video").expect("completes");

    let asked = &pilot.judge().asked.borrow()[0];
    assert_eq!(
        asked["check_0"]["instructions"]["criterion"],
        "A video is playing"
    );
    assert!(asked["check_0"]["criteria"]["true"].is_string());
}

/// An acceptance criterion is the caller's own definition of done, and a
/// `goal_met` score is the model's guess at it. The criteria could only ever
/// veto a success, never declare one — so a run standing on a finished screen
/// the model under-rated kept going, off the screen and back through the flow
/// it had just completed.
///
/// Measured driving a bank transfer: step 24 was the receipt, `goal_met` said
/// "under way", and the run pressed Back and began a second transfer of real
/// money. Nothing in the loop looked at the criteria that were being answered
/// on that very step.
#[test]
fn criteria_that_all_hold_end_the_run_whatever_the_progress_score_says() {
    let mut pilot = Pilot::new(
        Fake::default(),
        // Says "keep going, press back", while confirming the criterion.
        Scripted::new(vec![
            serde_json::json!({
                "operation": { "type": "choice", "choice": "back", "confidence": 0.99 },
                "goal_met": { "type": "score", "score": 0.2, "confidence": 0.9 },
                "is_error_screen": { "type": "noul", "noul": 0.01 },
                "check_0": { "type": "noul", "noul": 0.97 },
            });
            20
        ]),
    )
    .confirming(["A transfer receipt is showing"]);

    let ending = pilot.pursue("transfer fifty pesos").expect("it completes");

    assert_eq!(ending, Ending::Finished(Outcome::Achieved));
    assert!(
        pilot.device().performed.is_empty(),
        "nothing should have been done to a screen that already satisfies the goal: {:?}",
        pilot.device().performed,
    );
}

/// A plan says there is work to do, so criteria that hold before the run has
/// done anything are not that work done. Measured on GitHub: "the star button
/// reads Star" held on the unstarred repository, and a run told to star it and
/// then unstar it ended achieved without touching it. Acting is not enough to
/// change that: claims that have held all along were true before the work and
/// say nothing about it. Measured on a page that was already "People on
/// INC-0011": one action, and the run ended achieved having done nothing.
#[test]
fn a_planned_run_is_not_finished_by_criteria_that_have_held_all_along() {
    let mut pilot = Pilot::new(
        Fake::default(),
        Scripted::new(vec![
            serde_json::json!({
                "operation": { "type": "choice", "choice": "tap", "confidence": 0.95 }, "tap_target": { "type": "choice", "choice": "A3", "confidence": 0.95 },
                "goal_met": { "type": "score", "score": 0.2, "confidence": 0.9 },
                "is_error_screen": { "type": "noul", "noul": 0.01 },
                "check_0": { "type": "noul", "noul": 0.97 },
            }),
            serde_json::json!({
                "operation": { "type": "choice", "choice": "back", "confidence": 0.95 },
                "goal_met": { "type": "score", "score": 0.2, "confidence": 0.9 },
                "is_error_screen": { "type": "noul", "noul": 0.01 },
                "check_0": { "type": "noul", "noul": 0.97 },
            }),
            serde_json::json!({
                "operation": { "type": "choice", "choice": "back", "confidence": 0.95 },
                "goal_met": { "type": "score", "score": 0.2, "confidence": 0.9 },
                "is_error_screen": { "type": "noul", "noul": 0.01 },
                "check_0": { "type": "noul", "noul": 0.97 },
            }),
        ]),
    )
    .following(["Turn Wi-Fi on", "Turn Wi-Fi off again"])
    .confirming(["Wi-Fi is off"])
    .limited_to(2);

    let ending = pilot
        .pursue("turn Wi-Fi on and off again")
        .expect("it completes");

    assert_eq!(ending, Ending::OutOfSteps { limit: 2 });
    assert!(
        pilot
            .device()
            .performed
            .iter()
            .any(|c| matches!(c, Command::Tap(_))),
        "the planned work was started: {:?}",
        pilot.device().performed,
    );
}

/// Criteria that held at the start, stopped holding as the work went on, and
/// hold again have been brought about by it, and end the run as they would
/// any other.
#[test]
fn a_planned_run_is_finished_by_criteria_that_came_back_after_the_work() {
    let mut pilot = Pilot::new(
        Fake::default(),
        Scripted::new(vec![
            serde_json::json!({
                "operation": { "type": "choice", "choice": "tap", "confidence": 0.95 }, "tap_target": { "type": "choice", "choice": "A3", "confidence": 0.95 },
                "goal_met": { "type": "score", "score": 0.2, "confidence": 0.9 },
                "is_error_screen": { "type": "noul", "noul": 0.01 },
                "check_0": { "type": "noul", "noul": 0.97 },
            }),
            serde_json::json!({
                "operation": { "type": "choice", "choice": "tap", "confidence": 0.95 }, "tap_target": { "type": "choice", "choice": "A3", "confidence": 0.95 },
                "goal_met": { "type": "score", "score": 0.2, "confidence": 0.9 },
                "is_error_screen": { "type": "noul", "noul": 0.01 },
                "check_0": { "type": "noul", "noul": 0.03 },
            }),
            serde_json::json!({
                "operation": { "type": "choice", "choice": "back", "confidence": 0.95 },
                "goal_met": { "type": "score", "score": 0.2, "confidence": 0.9 },
                "is_error_screen": { "type": "noul", "noul": 0.01 },
                "check_0": { "type": "noul", "noul": 0.97 },
            }),
        ]),
    )
    .following(["Turn Wi-Fi on", "Turn Wi-Fi off again"])
    .confirming(["Wi-Fi is off"]);

    let ending = pilot
        .pursue("turn Wi-Fi on and off again")
        .expect("it completes");

    assert_eq!(ending, Ending::Finished(Outcome::Achieved));
}

/// One criterion holding is not all of them holding. A run asked for two
/// things and shown one of them is not finished, and must go on until the
/// other holds too.
#[test]
fn a_run_is_not_finished_while_any_criterion_is_unconfirmed() {
    let half = serde_json::json!({
        "operation": { "type": "choice", "choice": "back", "confidence": 0.99 },
        "goal_met": { "type": "score", "score": 0.2, "confidence": 0.9 },
        "is_error_screen": { "type": "noul", "noul": 0.01 },
        "check_0": { "type": "noul", "noul": 0.97 },
        "check_1": { "type": "noul", "noul": 0.10 },
    });
    let both = serde_json::json!({
        "operation": { "type": "choice", "choice": "back", "confidence": 0.99 },
        "goal_met": { "type": "score", "score": 0.2, "confidence": 0.9 },
        "is_error_screen": { "type": "noul", "noul": 0.01 },
        "check_0": { "type": "noul", "noul": 0.97 },
        "check_1": { "type": "noul", "noul": 0.97 },
    });
    let mut pilot = Pilot::new(Fake::default(), Scripted::new(vec![half, both])).confirming([
        "A transfer receipt is showing",
        "It carries a reference number",
    ]);

    let ending = pilot.pursue("transfer fifty pesos").expect("it completes");

    assert_eq!(ending, Ending::Finished(Outcome::Achieved));
    assert_eq!(
        pilot.judge().asked.borrow().len(),
        2,
        "the first step had a criterion unconfirmed and had to go on",
    );
}

/// Every step is in the record, including one whose verdict was refused. The
/// step that judged the goal met and was turned down by a check wrote nothing,
/// so the transcript skipped its number, and the reason the run carried on
/// was nowhere in it.
#[test]
fn a_refused_verdict_is_still_a_step_in_the_record() {
    let seen = std::rc::Rc::new(RefCell::new(Vec::new()));
    let log = std::rc::Rc::clone(&seen);
    let judge = Scripted::new(vec![verdict(0.03), verdict(0.97)]);
    let mut pilot = Pilot::new(Fake::default(), judge)
        .confirming(["The thing playing is a full video, not a Short"])
        .watching(move |step| log.borrow_mut().push((step.index, step.acted)));

    let ending = pilot.pursue("Play a video").expect("completes");

    assert_eq!(ending, Ending::Finished(Outcome::Achieved));
    assert_eq!(seen.borrow().as_slice(), [(1, false), (2, false)]);
}

/// A screen that reads fine and offers nothing to press: an order
/// confirmation, an OAuth client's "you can close this tab".
struct Confirmation;

impl Device for Confirmation {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        Ok(Snapshot::new(Vec::new())
            .expect("a screen")
            .saying(vec!["Receipt".into(), "Your order is confirmed.".into()]))
    }
    fn perform(&mut self, _command: &Command) -> Result<Performed, Infallible> {
        Ok(Performed::Done)
    }
}

/// A screen with words on it and no rows is not an empty one. Measured on an
/// order confirmation: the goal met and the claim true at 1.00, Finish chosen
/// four times, each refused as "the screen was empty", and the run ran out of
/// steps.
#[test]
fn a_screen_with_words_and_nothing_to_press_can_end_achieved() {
    let mut pilot = Pilot::new(Confirmation, Scripted::new(vec![verdict(0.97); 5]))
        .confirming(["The page says Your order is confirmed."])
        .limited_to(4);

    assert_eq!(
        pilot
            .pursue("Check the order is confirmed")
            .expect("completes"),
        Ending::Finished(Outcome::Achieved)
    );
}

/// An error page the caller asked to read, and whose claims hold, is the
/// goal. Measured: "Report what the page says about the client" on an OAuth
/// error page, the goal met and the claim true, and the run ended
/// ErrorScreen.
#[test]
fn an_error_screen_that_is_the_goal_ends_achieved() {
    let mut answer = verdict(0.97);
    answer["is_error_screen"] = serde_json::json!({ "type": "noul", "noul": 0.99 });
    let mut pilot = Pilot::new(Fake::default(), Scripted::new(vec![answer]))
        .confirming(["The page says the requested client does not exist"]);

    assert_eq!(
        pilot
            .pursue("Report what the page says about the client")
            .expect("completes"),
        Ending::Finished(Outcome::Achieved)
    );
}

/// An error page that offers what the plan says to do next is a screen to act
/// on. Measured on an app that answers a refused form with the form again and
/// a "Send it again" button: the run ended ErrorScreen with nothing done.
#[test]
fn an_error_screen_offering_the_planned_step_is_acted_on() {
    let on_error = |op: serde_json::Value| {
        let mut answer = op;
        answer["is_error_screen"] = serde_json::json!({ "type": "noul", "noul": 0.99 });
        answer
    };
    let mut pilot = Pilot::new(
        Fake::default(),
        Scripted::new(vec![
            on_error(serde_json::json!({
                "operation": { "type": "choice", "choice": "tap", "confidence": 0.95 },
                "tap_target": { "type": "choice", "choice": "A3", "confidence": 0.95 },
                "goal_met": { "type": "score", "score": 0.2, "confidence": 0.9 },
                "check_0": { "type": "noul", "noul": 0.02 },
            })),
            on_error(serde_json::json!({
                "operation": { "type": "choice", "choice": "back", "confidence": 0.95 },
                "goal_met": { "type": "score", "score": 0.2, "confidence": 0.9 },
                "check_0": { "type": "noul", "noul": 0.02 },
            })),
        ]),
    )
    .following(["Press Send it again"])
    .confirming(["The page says Saved"])
    .limited_to(1);

    let ending = pilot.pursue("send the form again").expect("completes");

    assert!(
        pilot
            .device()
            .performed
            .iter()
            .any(|c| matches!(c, Command::Tap(_))),
        "the planned step was taken: {ending:?}, {:?}",
        pilot.device().performed,
    );
}

/// An error page with nothing the run means to do still ends it.
#[test]
fn an_error_screen_with_nothing_to_do_ends_the_run() {
    let mut answer = keep_going();
    answer["is_error_screen"] = serde_json::json!({ "type": "noul", "noul": 0.99 });
    let mut pilot = Pilot::new(Fake::default(), Scripted::new(vec![answer]))
        .confirming(["The page says Saved"]);

    assert_eq!(
        pilot.pursue("save it").expect("completes"),
        Ending::ErrorScreen
    );
    assert!(
        pilot.device().performed.is_empty(),
        "nothing was done: {:?}",
        pilot.device().performed
    );
}
