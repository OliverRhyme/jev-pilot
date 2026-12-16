//! A run entering keys on a keypad, and what it may say of itself before every
//! key is in.

use jev_pilot::act::{Indecision, Operation, Outcome};
use jev_pilot::device::{Command, Device, Performed};
use jev_pilot::pilot::{Ending, Impasse, Judge, KeysEntered, Pilot, Resolution};
use jev_pilot::platform::{Android, Platform};
use jev_pilot::snapshot::{Bounds, Element, Snapshot};
use jev_pilot::step::{StepAnswers, StepQuestions};
use std::cell::RefCell;
use std::convert::Infallible;

/// What a phone shows after this many taps, read this many times since the
/// last one.
type Shown = fn(taps: usize, reads: usize) -> Vec<String>;

/// A phone with a PIN pad on it.
struct Phone {
    taps: usize,
    reads: usize,
    shown: Shown,
}

impl Phone {
    const fn showing(shown: Shown) -> Self {
        Self {
            taps: 0,
            reads: 0,
            shown,
        }
    }
}

impl Device for Phone {
    type Error = Infallible;
    fn platform(&self) -> &dyn Platform {
        &Android
    }
    fn observe(&mut self) -> Result<Snapshot, Infallible> {
        let labels = (self.shown)(self.taps, self.reads);
        self.reads += 1;
        let rows = labels.iter().zip(0..).map(|(label, row)| Element {
            label: label.as_str().into(),
            detail: None,
            editable: false,
            bounds: Bounds::from_origin_size(0, 100 * row, 500, 80),
        });
        Ok(Snapshot::new(rows.collect()).expect("a screen"))
    }
    fn perform(&mut self, command: &Command) -> Result<Performed, Infallible> {
        if matches!(command, Command::Tap(_)) {
            self.taps += 1;
            self.reads = 0;
        }
        Ok(Performed::Done)
    }
}

/// A PIN pad saying how many digits are in. Its rows are Go Back (A1), then
/// the digits 1 to 9 (A2 to A10), 0 and DEL.
fn pad(entered: usize) -> Vec<String> {
    let count = format!("{entered} digits entered");
    [
        "Go Back", "1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "DEL", &count,
    ]
    .map(str::to_owned)
    .to_vec()
}

/// The screen after the pad.
fn home() -> Vec<String> {
    ["Transfer", "Pay Bills"].map(str::to_owned).to_vec()
}

/// A pad that stays however many keys are pressed.
fn always_the_pad(taps: usize, _: usize) -> Vec<String> {
    pad(taps)
}

struct Scripted(RefCell<Vec<serde_json::Value>>);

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

fn judging(turns: impl Into<Vec<serde_json::Value>>) -> Scripted {
    Scripted(RefCell::new(turns.into()))
}

/// A turn that taps a row, with the goal scored and the one claim answered.
fn tap(row: &str, goal_met: f64, claim: f64) -> serde_json::Value {
    serde_json::json!({
        "operation": { "type": "choice", "choice": "tap", "confidence": 0.99 },
        "tap_target": { "type": "choice", "choice": row, "confidence": 0.99 },
        "goal_met": { "type": "score", "score": goal_met, "confidence": 0.9 },
        "is_error_screen": { "type": "noul", "noul": 0.01 },
        "check_0": { "type": "noul", "noul": claim },
    })
}

/// A turn that declares the goal done, with everything agreeing that it is.
fn done() -> serde_json::Value {
    serde_json::json!({
        "operation": { "type": "choice", "choice": "done", "confidence": 0.99 },
        "goal_met": { "type": "score", "score": 1.9, "confidence": 0.9 },
        "is_error_screen": { "type": "noul", "noul": 0.01 },
        "check_0": { "type": "noul", "noul": 0.97 },
    })
}

/// Measured on a six-digit PIN pad: with a claim that could be read as true
/// while the pad was open, a run ended as finished with one key in, and again
/// with three. The run counts the keys, so it knows better than the claim.
#[test]
fn a_claim_that_holds_does_not_finish_a_run_with_keys_still_due() {
    let judge = judging([
        tap("A3", 0.1, 0.97),
        tap("A5", 0.1, 0.97),
        tap("A7", 0.1, 0.97),
        done(),
    ]);
    let mut pilot = Pilot::new(Phone::showing(always_the_pad), judge)
        .confirming(["Never Finished"])
        .following(["Enter the PIN"])
        .entering_keys("246");

    let ending = pilot.pursue("Enter the PIN").expect("the run completes");

    assert_eq!(ending, Ending::Finished(Outcome::Achieved));
    assert_eq!(pilot.device().taps, 3, "every key is pressed first");
}

/// The same for the model's own score of the goal.
#[test]
fn a_goal_judged_met_does_not_finish_a_run_with_keys_still_due() {
    let judge = judging([
        tap("A3", 1.9, 0.0),
        tap("A5", 1.9, 0.0),
        tap("A7", 1.9, 0.0),
        done(),
    ]);
    let mut pilot = Pilot::new(Phone::showing(always_the_pad), judge).entering_keys("246");

    let ending = pilot.pursue("Enter the PIN").expect("the run completes");

    assert_eq!(ending, Ending::Finished(Outcome::Achieved));
    assert_eq!(pilot.device().taps, 3, "every key is pressed first");
}

/// A verdict is refused while keys are due, and refused again on a pad that
/// never changes it would use up the run. Coming back to the same screen is
/// an impasse, as it is for anything else.
#[test]
fn a_verdict_repeated_on_a_waiting_keypad_is_an_impasse() {
    let judge = judging(vec![done(); 10]);
    let mut pilot = Pilot::new(Phone::showing(always_the_pad), judge)
        .confirming(["Never Finished"])
        .entering_keys("246");

    let ending = pilot.pursue("Enter the PIN").expect("the run completes");

    assert!(
        matches!(
            ending,
            Ending::Uncertain {
                because: Indecision::NoProgress { .. }
            }
        ),
        "{ending:?}"
    );
}

/// The last look at the screen is held to the same count.
#[test]
fn a_run_out_of_steps_does_not_finish_on_a_waiting_keypad() {
    let judge = judging([tap("A3", 0.1, 0.0), done()]);
    let mut pilot = Pilot::new(Phone::showing(always_the_pad), judge)
        .confirming(["Never Finished"])
        .entering_keys("246")
        .limited_to(1);

    let ending = pilot.pursue("Enter the PIN").expect("the run completes");

    assert_eq!(ending, Ending::OutOfSteps { limit: 1 });
}

/// A pad that closes after its first key.
fn closes_after_one(taps: usize, _: usize) -> Vec<String> {
    if taps == 0 { pad(0) } else { home() }
}

/// A pad that goes away part way through took a PIN that is not the one it
/// was given, so whatever comes next is not the goal met.
#[test]
fn a_keypad_that_goes_away_early_ends_a_run_with_nobody_to_ask() {
    let judge = judging([tap("A3", 0.1, 0.0), done()]);
    let mut pilot = Pilot::new(Phone::showing(closes_after_one), judge)
        .confirming(["The transfer menu is on screen"])
        .entering_keys("246");

    let ending = pilot.pursue("Enter the PIN").expect("the run completes");

    let Ending::Uncertain { because } = ending else {
        panic!("{ending:?}");
    };
    assert_eq!(because, Indecision::KeysUnfinished { entered: 1, of: 3 });
    assert!(because.to_string().contains("1 of 3 keys"), "{because}");
}

/// Somebody who is there is asked once, and what they say is followed.
#[test]
fn a_keypad_that_goes_away_early_is_asked_about_once() {
    let asked = RefCell::new(Vec::new());
    let judge = judging([tap("A3", 0.1, 0.0), done(), done()]);
    let mut pilot = Pilot::new(Phone::showing(closes_after_one), judge)
        .confirming(["The transfer menu is on screen"])
        .entering_keys("246")
        .escalating_to(|impasse: &Impasse<'_>| -> Result<Resolution, Infallible> {
            asked.borrow_mut().push(impasse.because.clone());
            Ok(Resolution::Choose {
                operation: Operation::Wait,
                target: None,
            })
        });

    let ending = pilot.pursue("Enter the PIN").expect("the run completes");

    assert_eq!(ending, Ending::Finished(Outcome::Achieved));
    assert_eq!(
        *asked.borrow(),
        [Indecision::KeysUnfinished { entered: 1, of: 3 }]
    );
}

/// The last key often submits the pad, and then the run is done with it.
#[test]
fn a_keypad_that_goes_away_with_every_key_in_is_finished_with() {
    let judge = judging([
        tap("A3", 0.1, 0.0),
        tap("A5", 0.1, 0.0),
        tap("A7", 0.1, 0.0),
        done(),
    ]);
    let shown: Shown = |taps, _| if taps < 3 { pad(taps) } else { home() };
    let mut pilot = Pilot::new(Phone::showing(shown), judge).entering_keys("246");

    let ending = pilot.pursue("Enter the PIN").expect("the run completes");

    assert_eq!(ending, Ending::Finished(Outcome::Achieved));
}

/// A pad redrawn between keys can be read as another screen for a moment, so
/// it is looked at again before it is believed gone.
#[test]
fn a_keypad_out_of_sight_for_a_moment_has_not_gone_away() {
    let judge = judging([
        tap("A3", 0.1, 0.0),
        tap("A5", 0.1, 0.0),
        tap("A7", 0.1, 0.0),
        done(),
    ]);
    // Two readings settle the tap and the third begins the next step.
    let shown: Shown = |taps, reads| {
        if taps == 1 && reads < 3 {
            home()
        } else {
            pad(taps)
        }
    };
    let mut pilot = Pilot::new(Phone::showing(shown), judge).entering_keys("246");

    let ending = pilot.pursue("Enter the PIN").expect("the run completes");

    assert_eq!(ending, Ending::Finished(Outcome::Achieved));
    assert_eq!(pilot.device().taps, 3);
}

/// A blank screen says nothing about the pad, so the count is kept until
/// something is on screen again.
#[test]
fn a_blank_screen_does_not_lose_the_count() {
    let judge = judging([
        tap("A3", 0.1, 0.0),
        done(),
        tap("A5", 0.1, 0.0),
        tap("A7", 0.1, 0.0),
        done(),
    ]);
    // Blank for the look that begins the step and for the second look too.
    let shown: Shown = |taps, reads| {
        if taps == 1 && reads < 4 {
            Vec::new()
        } else {
            pad(taps)
        }
    };
    let mut pilot = Pilot::new(Phone::showing(shown), judge).entering_keys("246");

    let ending = pilot.pursue("Enter the PIN").expect("the run completes");

    assert_eq!(ending, Ending::Finished(Outcome::Achieved));
    assert_eq!(pilot.device().taps, 3);
}

/// A caller can check the count for itself: after every key, after a pad that
/// went away early, and when no pad was ever shown.
#[test]
fn a_run_says_how_many_of_its_keys_went_in() {
    let counted = |shown: Shown, turns: Vec<serde_json::Value>, keys: &str| {
        let mut pilot = Pilot::new(Phone::showing(shown), judging(turns)).entering_keys(keys);
        pilot.pursue("Enter the PIN").expect("the run completes");
        pilot.keys_entered()
    };
    let every_key = vec![
        tap("A3", 0.1, 0.0),
        tap("A5", 0.1, 0.0),
        tap("A7", 0.1, 0.0),
        done(),
    ];
    let submits: Shown = |taps, _| if taps < 3 { pad(taps) } else { home() };

    assert_eq!(
        counted(always_the_pad, every_key.clone(), "246"),
        Some(KeysEntered { entered: 3, of: 3 })
    );
    assert_eq!(
        counted(submits, every_key, "246"),
        Some(KeysEntered { entered: 3, of: 3 }),
        "the count outlives the pad"
    );
    assert_eq!(
        counted(closes_after_one, vec![tap("A3", 0.1, 0.0), done()], "246"),
        Some(KeysEntered { entered: 1, of: 3 })
    );
    assert_eq!(
        counted(|_, _| home(), vec![done()], "246"),
        Some(KeysEntered { entered: 0, of: 3 }),
        "no pad was shown"
    );
    assert_eq!(counted(|_, _| home(), vec![done()], ""), None, "no keys");
}
