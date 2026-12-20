//! A run's memory of its own progress, told what each step met and did.
//!
//! These need no device, judge or screen: a place is the number a screen's
//! `place()` would be, and an act is the account the run gives of it.

use jev_pilot::pilot::memory::{Arrival, Ended, Key, Memory};

/// Arrive at each place in turn, and say what the last arrival was.
fn arrive_at(memory: &mut Memory, places: impl IntoIterator<Item = u64>) -> Arrival {
    let mut last = None;
    for place in places {
        last = Some(memory.arrive(place, false));
    }
    last.expect("at least one place")
}

#[test]
fn the_first_screen_of_a_run_is_news() {
    let arrival = Memory::new().arrive(1, false);
    assert_eq!(arrival.seen_before, None);
    assert_eq!(arrival.repeating, None);
    assert_eq!(arrival.stuck, None);
}

#[test]
fn a_place_is_seen_before_by_how_many_screens_ago_it_was() {
    let arrival = arrive_at(&mut Memory::new(), [1, 2, 3, 1]);
    assert_eq!(arrival.seen_before, Some(3));
}

#[test]
fn a_place_arrived_at_four_times_within_the_window_is_going_in_circles() {
    let mut memory = Memory::new();
    let third = arrive_at(&mut memory, [1, 2, 1, 2, 1]);
    assert_eq!(
        third.stuck, None,
        "three visits are an ordinary way through"
    );
    let fourth = arrive_at(&mut memory, [2, 1]);
    assert_eq!(fourth.stuck, Some(Memory::VISITS_ALLOWED));
}

#[test]
fn a_place_last_seen_more_than_thirty_two_screens_ago_is_not_remembered() {
    let mut memory = Memory::new();
    let just_within = arrive_at(&mut memory, core::iter::once(7).chain(100..131).chain([7]));
    assert_eq!(just_within.seen_before, Some(32));

    let mut memory = Memory::new();
    let too_long_ago = arrive_at(&mut memory, core::iter::once(7).chain(100..132).chain([7]));
    assert_eq!(too_long_ago.seen_before, None);
}

/// The account of an act that moved the screen and said nothing.
fn moved(did: &str) -> Ended<'_> {
    Ended::Acted {
        did,
        refused: false,
        moved: true,
        said: None,
        key: Key::Other,
    }
}

/// The account of an act after which the screen stayed as it was.
fn unmoved(did: &str) -> Ended<'_> {
    Ended::Acted {
        did,
        refused: false,
        moved: false,
        said: None,
        key: Key::Other,
    }
}

#[test]
fn what_a_step_did_is_what_the_next_step_is_told() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    memory.end(moved("Tapped Continue"));
    assert_eq!(memory.previous(), Some("Tapped Continue"));
    assert_eq!(memory.lately(), ["Tapped Continue"]);
}

#[test]
fn an_act_that_changed_nothing_is_told_as_such() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    memory.end(unmoved("Tapped Continue"));
    let previous = memory.previous().unwrap();
    assert!(previous.starts_with("Tapped Continue"), "{previous}");
    assert!(previous.contains("the screen did not change"), "{previous}");
    assert_eq!(
        memory.lately(),
        ["Tapped Continue"],
        "the history keeps no notes"
    );
}

#[test]
fn what_the_device_said_of_an_act_joins_its_account() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    memory.end(Ended::Acted {
        did: "Tapped Star",
        refused: false,
        moved: true,
        said: Some("a banner covered it"),
        key: Key::Other,
    });
    assert!(memory.previous().unwrap().contains("a banner covered it"));
}

#[test]
fn three_acts_that_moved_nothing_stall_the_run_and_a_wait_between_them_does_not_count() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    memory.end(unmoved("Tapped Continue"));
    memory.arrive(2, false);
    memory.end(unmoved("Tapped Pay"));
    assert_eq!(
        memory.arrive(3, false).stuck,
        None,
        "two are not yet a stall"
    );
    memory.end(Ended::WaitedInstead { did: "Tapped Pay" });
    assert_eq!(
        memory.arrive(4, false).stuck,
        None,
        "a wait is not an act that failed"
    );
    memory.end(unmoved("Tapped Next"));
    assert_eq!(
        memory.arrive(5, false).stuck,
        Some(Memory::INEFFECTIVE_LIMIT)
    );
    memory.end(unmoved("Tapped Next"));
    assert_eq!(
        memory.arrive(6, false).stuck,
        Some(4),
        "said again after each further one"
    );
    memory.end(moved("Tapped Back"));
    assert_eq!(
        memory.arrive(7, false).stuck,
        None,
        "an act that moved the screen starts afresh"
    );
}

#[test]
fn the_same_act_is_repeating_from_the_second_time_whether_or_not_the_screen_moved() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    memory.end(moved("Tapped Continue"));
    assert_eq!(
        memory.arrive(2, false).repeating,
        None,
        "once is not repeating oneself"
    );
    memory.end(moved("Tapped Continue"));
    assert_eq!(memory.arrive(3, false).repeating, Some(2));
    memory.end(moved("Tapped Back"));
    assert_eq!(memory.arrive(4, false).repeating, None);
}

#[test]
fn a_note_about_the_screen_not_changing_does_not_make_the_act_look_new() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    memory.end(unmoved("Tapped Pay"));
    memory.arrive(1, false);
    memory.end(unmoved("Tapped Pay"));
    assert_eq!(memory.arrive(1, false).repeating, Some(2));
}

#[test]
fn waiting_instead_of_repeating_still_counts_as_doing_it_again() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    memory.end(unmoved("Tapped Pay"));
    memory.arrive(1, false);
    memory.end(Ended::WaitedInstead { did: "Tapped Pay" });
    assert_eq!(memory.arrive(1, false).repeating, Some(2));
    let previous = memory.previous().unwrap();
    assert!(previous.starts_with("Tapped Pay"), "{previous}");
    assert!(previous.contains("waited instead"), "{previous}");
}

#[test]
fn a_rejected_goal_is_told_with_the_claim_that_failed() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    memory.end(Ended::Unmet("a receipt is on screen"));
    let previous = memory.previous().unwrap();
    assert!(previous.contains("rejected"), "{previous}");
    assert!(previous.contains("a receipt is on screen"), "{previous}");
    assert!(memory.lately().is_empty(), "nothing was done");
}

#[test]
fn a_refused_verdict_is_told_in_the_words_it_was_refused_with() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    memory.end(Ended::VerdictRefused("The screen was empty"));
    assert_eq!(memory.previous(), Some("The screen was empty"));
}

#[test]
fn a_moved_screen_is_remembered_until_a_step_does_something_about_it() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    memory.end(moved("Tapped Continue"));
    assert!(memory.arrive(2, false).had_just_moved);
    // A goal judged met and rejected decided nothing, so the screen is
    // still the one that had just moved.
    memory.end(Ended::Unmet("a receipt is on screen"));
    assert!(memory.arrive(2, false).had_just_moved);
    memory.end(Ended::LookedAgain);
    assert!(!memory.arrive(2, false).had_just_moved);
    assert!(memory.previous().unwrap().starts_with("Waited"));
}

#[test]
fn a_screen_that_arrived_late_clears_the_acts_that_seemed_to_do_nothing() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    memory.end(unmoved("Tapped Issues"));
    memory.arrive(1, false);
    memory.end(unmoved("Tapped Issues"));
    memory.arrive(1, false);
    memory.end(Ended::ArrivedLate);
    let arrival = memory.arrive(2, false);
    assert!(arrival.had_just_moved);
    assert_eq!(
        memory.previous(),
        Some("Tapped Issues — the screen changed after a wait")
    );
    memory.end(unmoved("Tapped Open"));
    assert_eq!(memory.arrive(2, false).stuck, None, "the count began again");
}

#[test]
fn the_keyboard_already_away_is_told_and_counts_as_sent() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    memory.end(Ended::KeyboardAway {
        did: "Put the keyboard away",
    });
    assert_eq!(memory.previous(), Some("The keyboard was already away"));
    assert_eq!(memory.lately(), ["Put the keyboard away"]);
}

#[test]
fn an_act_with_no_command_is_remembered_as_done() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    memory.end(Ended::NoCommand {
        did: "Waited for the screen to settle",
    });
    assert_eq!(memory.previous(), Some("Waited for the screen to settle"));
}

#[test]
fn the_history_keeps_the_last_thirty_two_acts() {
    let mut memory = Memory::new();
    for step in 0..40 {
        memory.arrive(step, false);
        memory.end(moved(&format!("Act {step}")));
    }
    let lately = memory.lately();
    assert_eq!(lately.len(), Memory::MEMORY);
    assert_eq!(lately[0], "Act 8");
    assert_eq!(lately[31], "Act 39");
}

#[test]
fn the_same_act_from_the_same_place_would_repeat() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    memory.end(moved("Tapped Pay"));
    memory.arrive(1, false);
    assert!(memory.would_repeat("Tapped Pay"));
    assert!(
        !memory.would_repeat("Tapped Back"),
        "another act is not a repeat"
    );
}

#[test]
fn the_same_act_from_another_place_would_not_repeat() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    memory.end(moved("Tapped Pay"));
    memory.arrive(2, false);
    assert!(!memory.would_repeat("Tapped Pay"));
}

#[test]
fn the_same_act_from_the_same_place_would_not_repeat_after_it_was_refused() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    memory.end(Ended::Acted {
        did: "Tapped Unstar",
        refused: true,
        moved: false,
        said: None,
        key: Key::Other,
    });
    memory.arrive(1, false);
    assert!(!memory.would_repeat("Tapped Unstar"));
}

#[test]
fn a_repeat_waited_out_would_still_be_one() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    memory.end(unmoved("Tapped Pay"));
    memory.arrive(1, false);
    memory.end(Ended::WaitedInstead { did: "Tapped Pay" });
    memory.arrive(1, false);
    assert!(memory.would_repeat("Tapped Pay"));
}

#[test]
fn putting_away_a_keyboard_that_was_already_away_counts_as_sent() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    memory.end(Ended::KeyboardAway {
        did: "Put the keyboard away",
    });
    memory.arrive(1, false);
    assert!(memory.would_repeat("Put the keyboard away"));
}

#[test]
fn patience_grows_with_each_act_that_changed_nothing_and_resets_when_the_screen_moves() {
    let mut memory = Memory::new();
    assert_eq!(memory.patience(), 1);
    memory.arrive(1, false);
    memory.end(unmoved("Tapped Continue"));
    assert_eq!(memory.patience(), 2);
    memory.arrive(1, false);
    memory.end(unmoved("Tapped Continue"));
    assert_eq!(memory.patience(), 3);
    memory.arrive(1, false);
    memory.end(moved("Tapped Continue"));
    assert_eq!(memory.patience(), 1);
}

#[test]
fn the_run_may_scroll_towards_a_covered_row_until_an_act_changes_nothing() {
    let mut memory = Memory::new();
    assert!(memory.may_scroll());
    memory.arrive(1, false);
    memory.end(unmoved("Scrolled Down"));
    assert!(!memory.may_scroll());
    memory.arrive(1, false);
    memory.end(moved("Tapped Back"));
    assert!(memory.may_scroll());
}

#[test]
fn a_screen_is_looked_at_again_once_after_an_act_that_seemed_to_do_nothing() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    assert!(!memory.look_again(), "nothing has seemed to do nothing yet");
    memory.end(moved("Tapped Issues"));
    memory.arrive(2, false);
    memory.end(unmoved("Tapped Issues"));
    memory.arrive(2, false);
    assert!(memory.look_again());
    assert!(!memory.look_again(), "once");
    memory.end(unmoved("Tapped Pull requests"));
    memory.arrive(2, false);
    assert!(!memory.look_again(), "not again until the screen has moved");
    memory.end(moved("Tapped Back"));
    memory.arrive(3, false);
    memory.end(unmoved("Tapped Issues"));
    memory.arrive(3, false);
    assert!(memory.look_again());
}

/// The account of a press of one key of a pad, which moved the screen.
fn pressed(key: Key) -> Ended<'static> {
    Ended::Acted {
        did: "Tapped a key",
        refused: false,
        moved: true,
        said: None,
        key,
    }
}

#[test]
fn a_key_of_the_sequence_counts_and_a_delete_takes_one_back() {
    let mut memory = Memory::new();
    memory.arrive(1, true);
    memory.end(pressed(Key::Next));
    memory.arrive(1, true);
    memory.end(pressed(Key::Next));
    memory.arrive(1, true);
    assert_eq!(memory.entered(), 2);
    memory.end(pressed(Key::Delete));
    memory.arrive(1, true);
    assert_eq!(memory.entered(), 1);
    memory.end(pressed(Key::Other));
    memory.arrive(1, true);
    assert_eq!(memory.entered(), 1, "a key out of sequence is not counted");
}

#[test]
fn a_delete_on_an_empty_pad_leaves_it_empty() {
    let mut memory = Memory::new();
    memory.arrive(1, true);
    memory.end(pressed(Key::Delete));
    memory.arrive(1, true);
    assert_eq!(memory.entered(), 0);
}

#[test]
fn a_keypad_that_left_the_screen_starts_from_nothing() {
    let mut memory = Memory::new();
    memory.arrive(1, true);
    memory.end(pressed(Key::Next));
    memory.arrive(1, true);
    memory.end(pressed(Key::Next));
    memory.arrive(2, false);
    assert_eq!(memory.entered(), 0);
}

#[test]
fn a_key_waited_out_is_not_counted() {
    let mut memory = Memory::new();
    memory.arrive(1, true);
    memory.end(pressed(Key::Next));
    memory.arrive(1, true);
    memory.end(Ended::WaitedInstead {
        did: "Tapped a key",
    });
    memory.arrive(1, true);
    assert_eq!(memory.entered(), 1);
}

/// A key the device refused to press was never pressed, so it does not count
/// towards the sequence. Counted, the run would name the next key as the one
/// to press while the pad still waited for this one, and the PIN would go in
/// one digit short.
#[test]
fn a_refused_key_press_does_not_count() {
    let mut memory = Memory::new();
    memory.arrive(1, true);
    memory.end(Ended::Acted {
        did: "Tapped a key",
        refused: true,
        moved: false,
        said: None,
        key: Key::Next,
    });

    assert_eq!(memory.entered(), 0);

    memory.arrive(1, true);
    memory.end(pressed(Key::Next));
    memory.arrive(1, true);
    memory.end(Ended::Acted {
        did: "Tapped delete",
        refused: true,
        moved: false,
        said: None,
        key: Key::Delete,
    });

    assert_eq!(memory.entered(), 1, "a refused delete takes nothing back");
}

/// What the run did lately is read by the caller and by the model as what
/// happened, so an act the device refused says so wherever it is listed, not
/// only in the previous action. Measured: "Typed \"Hello\" into Title" read
/// as done while the field stayed empty, and the model pressed Add it next.
#[test]
fn a_refused_act_is_listed_lately_as_not_made() {
    let mut memory = Memory::new();
    memory.arrive(1, false);
    memory.end(Ended::Acted {
        did: "Typed \"Hello\" into Title",
        refused: true,
        moved: false,
        said: Some("the tap was not made: p covers it"),
        key: Key::Other,
    });
    memory.arrive(1, false);
    memory.end(moved("Tapped Add it"));

    assert_eq!(
        memory.lately(),
        [
            "Typed \"Hello\" into Title — the tap was not made: p covers it",
            "Tapped Add it",
        ]
    );
}
