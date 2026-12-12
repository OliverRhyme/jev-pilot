//! A run's memory of its own progress, told what each step met and did.
//!
//! These need no device, judge or screen: a place is the number a screen's
//! `place()` would be, and an act is the account the run gives of it.

use jev_pilot::pilot::memory::{Arrival, Memory};

/// Arrive at each place in turn, and say what the last arrival was.
fn arrive_at(memory: &mut Memory, places: impl IntoIterator<Item = u64>) -> Arrival {
    let mut last = None;
    for place in places {
        last = Some(memory.arrive(place));
    }
    last.expect("at least one place")
}

#[test]
fn the_first_screen_of_a_run_is_news() {
    let arrival = Memory::new().arrive(1);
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
