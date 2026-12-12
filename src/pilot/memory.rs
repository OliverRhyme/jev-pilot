//! What a run remembers of its own progress from one step to the next.
//!
//! Never about the device, the goal or what a screen says: only where the run
//! has been, what it did there, and whether that changed anything. Every guard
//! against getting nowhere reads from here, and each one was set by something
//! that went wrong on real hardware, so the reasons are kept beside the state
//! they explain.

/// A run's memory of its own progress.
#[derive(Debug, Default)]
pub struct Memory {
    /// What the judge is told the last step did, with any notes about how it
    /// went.
    pub(super) previous: Option<String>,
    /// What the run has done lately, oldest first. One step of memory is
    /// enough to tell an action that worked from one that did not; it is not
    /// enough to place yourself in a sequence. Entering a PIN on a pad of
    /// identical keys, the position has to be re-derived every step from the
    /// count the screen reports, and the derivation gets longer as the
    /// sequence goes on — measured, the row confidence fell from 0.95 to 0.14
    /// across six digits while the operation stayed above 0.92 throughout.
    pub(super) lately: Vec<String>,
    /// How many actions in a row have left the screen exactly as it was.
    pub(super) ineffective: u32,
    /// Whether the screen has already been looked at again, before asking,
    /// since the last action that seemed to change nothing.
    pub(super) looked_again: bool,
    /// How many keys of a sequence have been pressed on the keypad now
    /// showing.
    pub(super) entered: usize,
    /// Whether the last action was seen to move the screen, so this step may
    /// be reading it on its way somewhere.
    pub(super) just_moved: bool,
    /// Set when actions keep changing nothing: the next step is then an
    /// impasse, put to a second opinion before the run gives up.
    pub(super) stalled: Option<u32>,
    /// The screens this run has judged, newest last. Two screens can take
    /// turns for ever without either one repeating an action against an
    /// unchanged screen, so the guard against standing still never fires:
    /// tap, half-rendered screen, back, the screen just left, tap again.
    /// Knowing it has been here before is what makes waiting the obvious move
    /// rather than tapping again.
    pub(super) visited: Vec<u64>,
    /// How many times in a row the same thing has been done. Counted by what
    /// the action was, not by whether the screen moved: a form still
    /// validating swallows the tap on its commit button and changes anyway —
    /// reformatting the amount, filling in the payee it has just looked up —
    /// so the guard against standing still never fires while the button is
    /// pressed over and over.
    pub(super) repeating: u32,
    /// The last action on its own, apart from `previous`. They start the
    /// same, but `previous` is prose for the judge and gets a note appended
    /// when the screen did not move — comparing against that makes an action
    /// look new the moment it stops working, which is exactly when the
    /// repetition matters.
    pub(super) last_did: Option<String>,
    /// What was last done, and the screen it was done from. Both, because the
    /// same action from the same place is the repeat worth catching — a form
    /// that reformats what it was given changes enough to look like movement
    /// while being the same place, which is where a commit button gets
    /// pressed three times over.
    ///
    /// What was done rather than the command carrying it out: a command holds
    /// a point, so a button that shifts by a pixel between readings makes two
    /// taps on the same button look like two different acts.
    pub(super) last_sent: Option<(u64, String)>,
    /// The place the run arrived at this step.
    pub(super) here: u64,
}

/// What the memory says about a screen the run has just read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Arrival {
    /// How many screens ago the run was last at this place, if it has been
    /// here within [`Memory::MEMORY`] screens.
    pub seen_before: Option<u32>,
    /// How many times in a row the same thing has now been done, said from
    /// the second time on.
    pub repeating: Option<u32>,
    /// Set when the run is getting nowhere — its acts keep changing nothing,
    /// or it keeps arriving back here — so this step is an impasse. The
    /// number is how many times it happened.
    pub stuck: Option<u32>,
}

impl Memory {
    /// How many times a run may be on one screen before it is going in
    /// circles.
    ///
    /// Four rather than three: a menu returned to twice on the way through a
    /// flow is ordinary, and a loop shows itself quickly enough at four.
    pub const VISITS_ALLOWED: u32 = 4;

    /// How many screens back a run remembers having been on.
    ///
    /// Long enough to span a lap of a flow: a transfer re-entered from its
    /// menu takes around a dozen steps, and a window that short evicts the
    /// screen before the run comes back to it — which is how three laps of
    /// one flow went unrecognised.
    pub const MEMORY: usize = 32;

    /// Arrive at a screen just read, at `place` (its [`Snapshot::place`]).
    ///
    /// Once per step, before anything about the step is judged.
    ///
    /// [`Snapshot::place`]: crate::snapshot::Snapshot::place
    pub fn arrive(&mut self, place: u64) -> Arrival {
        self.here = place;
        let seen_before = self
            .visited
            .iter()
            .rev()
            .position(|been| *been == place)
            .map(|ago| u32::try_from(ago + 1).unwrap_or(u32::MAX));
        self.visited.push(place);
        if self.visited.len() > Self::MEMORY {
            self.visited.remove(0);
        }
        // Two screens can take turns for ever, each changing into the other,
        // so nothing looks like standing still: the guard against a screen
        // that does not move never fires, and the guard against a repeated
        // action sees a different screen each time.
        //
        // Being on one screen this many times is the shape of that, and of
        // any longer round trip through a flow. Measured on a transfer form
        // whose summary appeared and withdrew, and on a form re-entered from
        // its own menu three times over.
        let going_in_circles = self.visited.iter().filter(|been| **been == place).count()
            >= Self::VISITS_ALLOWED as usize;
        Arrival {
            seen_before,
            // Said once it has actually happened twice: doing a thing once is
            // not repeating oneself, and a warning on every step is noise.
            repeating: (self.repeating >= 2).then_some(self.repeating),
            stuck: self
                .stalled
                .take()
                .or_else(|| going_in_circles.then_some(Self::VISITS_ALLOWED)),
        }
    }

    /// A memory of nothing, for a run that has not yet taken a step.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}
