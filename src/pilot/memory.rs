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
    previous: Option<String>,
    /// What the run has done lately, oldest first. One step of memory is
    /// enough to tell an action that worked from one that did not; it is not
    /// enough to place yourself in a sequence. Entering a PIN on a pad of
    /// identical keys, the position has to be re-derived every step from the
    /// count the screen reports, and the derivation gets longer as the
    /// sequence goes on — measured, the row confidence fell from 0.95 to 0.14
    /// across six digits while the operation stayed above 0.92 throughout.
    lately: Vec<String>,
    /// How many actions in a row have left the screen exactly as it was.
    ineffective: u32,
    /// Whether the screen has already been looked at again, before asking,
    /// since the last action that seemed to change nothing.
    looked_again: bool,
    /// How many keys of a sequence have been pressed on the keypad now
    /// showing.
    entered: usize,
    /// Whether the last action was seen to move the screen, so this step may
    /// be reading it on its way somewhere.
    just_moved: bool,
    /// Set when actions keep changing nothing: the next step is then an
    /// impasse, put to a second opinion before the run gives up.
    stalled: Option<u32>,
    /// The screens this run has judged, newest last. Two screens can take
    /// turns for ever without either one repeating an action against an
    /// unchanged screen, so the guard against standing still never fires:
    /// tap, half-rendered screen, back, the screen just left, tap again.
    /// Knowing it has been here before is what makes waiting the obvious move
    /// rather than tapping again.
    visited: Vec<u64>,
    /// How many times in a row the same thing has been done. Counted by what
    /// the action was, not by whether the screen moved: a form still
    /// validating swallows the tap on its commit button and changes anyway —
    /// reformatting the amount, filling in the payee it has just looked up —
    /// so the guard against standing still never fires while the button is
    /// pressed over and over.
    repeating: u32,
    /// The last action on its own, apart from `previous`. They start the
    /// same, but `previous` is prose for the judge and gets a note appended
    /// when the screen did not move — comparing against that makes an action
    /// look new the moment it stops working, which is exactly when the
    /// repetition matters.
    last_did: Option<String>,
    /// What was last done, and the screen it was done from. Both, because the
    /// same action from the same place is the repeat worth catching — a form
    /// that reformats what it was given changes enough to look like movement
    /// while being the same place, which is where a commit button gets
    /// pressed three times over.
    ///
    /// What was done rather than the command carrying it out: a command holds
    /// a point, so a button that shifts by a pixel between readings makes two
    /// taps on the same button look like two different acts.
    last_sent: Option<(u64, String)>,
    /// The place the run arrived at this step.
    here: u64,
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
    /// Whether the last act was seen to move the screen, so this one may be
    /// read on its way somewhere.
    pub had_just_moved: bool,
}

/// What a tap did to a keypad's sequence of keys.
///
/// Told rather than worked out here, because working it out needs the keys,
/// and the keys of a secret PIN stay where they are zeroized.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Key {
    /// The next key of the sequence.
    Next,
    /// The pad's delete key.
    Delete,
    /// Anything else, including an act that was not a tap.
    Other,
}

/// How a step ended, as far as the run's memory goes.
///
/// One per step that carries on; a step that ends the run needs no memory.
/// `did` is the account the run gives of what it did, which the next step is
/// told and the history keeps.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum Ended<'a> {
    /// The goal was judged met, but the acceptance criterion given here did
    /// not hold. Nothing was decided, so a screen that had just moved still
    /// had.
    Unmet(&'a str),
    /// A verdict was refused, for the reason given, which is what the next
    /// step is told.
    VerdictRefused(&'a str),
    /// The screen had only just moved and nothing about it could be judged,
    /// so the step waited and looked again rather than asking.
    LookedAgain,
    /// Looking again at a screen an act seemed to leave untouched found it had
    /// moved after all: the act was slow, not dead.
    ArrivedLate,
    /// The same act from the same place was chosen again, and the step waited
    /// instead of doing it.
    WaitedInstead {
        /// The act that was not repeated.
        did: &'a str,
    },
    /// Putting the keyboard away was chosen, and it was already away.
    KeyboardAway {
        /// The act that was not needed.
        did: &'a str,
    },
    /// The act needed no command on the device.
    NoCommand {
        /// The act.
        did: &'a str,
    },
    /// The act was sent to the device.
    Acted {
        /// The act.
        did: &'a str,
        /// The device refused the command at the moment it was made, so it
        /// was never made: choosing it again is not a repeat.
        refused: bool,
        /// The screen settled somewhere other than where it started.
        moved: bool,
        /// What the device saw the command do, when it can say.
        said: Option<&'a str>,
        /// What the act did to a keypad's sequence, if anything.
        key: Key,
    },
}

impl Memory {
    /// How many times a run may be on one screen before it is going in
    /// circles.
    ///
    /// Four rather than three: a menu returned to twice on the way through a
    /// flow is ordinary, and a loop shows itself quickly enough at four.
    pub const VISITS_ALLOWED: u32 = 4;

    /// How many actions in a row may leave the screen untouched before a run
    /// stops repeating itself and asks.
    pub const INEFFECTIVE_LIMIT: u32 = 3;

    /// How many screens back a run remembers having been on.
    ///
    /// Long enough to span a lap of a flow: a transfer re-entered from its
    /// menu takes around a dozen steps, and a window that short evicts the
    /// screen before the run comes back to it — which is how three laps of
    /// one flow went unrecognised.
    pub const MEMORY: usize = 32;

    /// Arrive at a screen just read, at `place` (its [`Snapshot::place`]),
    /// with or without the keypad of a sequence of keys being entered.
    ///
    /// Once per step, before anything about the step is judged. A pad that
    /// has left the screen has been submitted, or cleared by whatever
    /// replaced it, so the next one starts from nothing.
    ///
    /// [`Snapshot::place`]: crate::snapshot::Snapshot::place
    pub fn arrive(&mut self, place: u64, keypad_here: bool) -> Arrival {
        if !keypad_here {
            self.entered = 0;
        }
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
            had_just_moved: self.just_moved,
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

    /// Remember how this step ended. Once per step, after [`Self::arrive`].
    pub fn end(&mut self, step: Ended<'_>) {
        // Only a step that decided nothing leaves a moved screen as it was.
        if !matches!(step, Ended::Unmet(_)) {
            self.just_moved = false;
        }
        match step {
            Ended::Unmet(claim) => {
                // Reached something that passes for the goal without being
                // it. Saying so in the next state stops the same wrong thing
                // being chosen again.
                self.previous = Some(format!(
                    "Judged the goal met, but that was rejected: {claim} was not true"
                ));
            }
            Ended::VerdictRefused(why) => self.previous = Some(why.to_owned()),
            Ended::LookedAgain => {
                self.previous = Some(
                    "Waited: the screen had only just changed, and was looked at again".to_owned(),
                );
            }
            Ended::ArrivedLate => {
                self.moved();
                self.previous = Some(format!(
                    "{} — the screen changed after a wait",
                    self.last_did.as_deref().unwrap_or("Acted")
                ));
            }
            Ended::WaitedInstead { did } => {
                // Waiting is not an action that achieved nothing, so it does
                // not count towards getting nowhere. A keypad whose counter
                // lags a tap looks unchanged for a reading or two, and
                // counting each wait would end a run that is getting
                // somewhere slowly — measured entering a PIN, where tap,
                // wait, tap ended the run while the digits were going in.
                //
                // What bounds the waiting is arriving back at the same screen
                // too many times, which is the honest description of a screen
                // that never moves.
                self.did(did);
                self.note("still nothing, so this step waited instead of doing it again");
            }
            Ended::KeyboardAway { did } => {
                self.did(did);
                self.last_sent = Some((self.here, did.to_owned()));
                self.previous = Some("The keyboard was already away".to_owned());
            }
            Ended::NoCommand { did } => self.did(did),
            Ended::Acted {
                did,
                refused,
                moved,
                said,
                key,
            } => {
                // A key the device refused to press was never pressed, so the
                // pad is still waiting for it.
                match key {
                    _ if refused => {}
                    Key::Next => self.entered += 1,
                    Key::Delete => self.entered = self.entered.saturating_sub(1),
                    Key::Other => {}
                }
                self.did(did);
                // Both the caller and the model read what was done lately as
                // what happened, so an act that was never made says so there
                // as well as in what the next step is told.
                // The device's own words say why ("the tap was not made: …").
                if refused && let Some(listed) = self.lately.last_mut() {
                    listed.push_str(" — ");
                    listed.push_str(said.unwrap_or("not made"));
                }
                // A command the device refused was never made: choosing it
                // again is not a repeat. Measured on GitHub: Unstar was
                // refused once, and the guard against repeating turned the
                // next two tries into waits, so it was never pressed.
                self.last_sent = (!refused).then(|| (self.here, did.to_owned()));
                if let Some(said) = said {
                    self.note(said);
                }
                if moved {
                    self.moved();
                } else {
                    // It never moved. That is worth saying: a run that does
                    // not know its action achieved nothing will cheerfully do
                    // it again.
                    self.ineffective += 1;
                    self.note("the screen did not change");
                    if self.ineffective >= Self::INEFFECTIVE_LIMIT {
                        self.stalled = Some(self.ineffective);
                    }
                }
            }
        }
    }

    /// What the judge is told the last step did, with any notes on how it
    /// went.
    #[must_use]
    pub fn previous(&self) -> Option<&str> {
        self.previous.as_deref()
    }

    /// How many keys of a sequence have been pressed on the keypad now
    /// showing.
    #[must_use]
    pub fn entered(&self) -> usize {
        self.entered
    }

    /// What the run has done lately, oldest first, without notes.
    #[must_use]
    pub fn lately(&self) -> &[String] {
        &self.lately
    }

    /// Whether doing `did` now would be the same act from the same place as
    /// the last one sent.
    ///
    /// The one move that cannot help: the screen is the same, so the
    /// judgement is the same, so the act is the same. On a commit button
    /// backed by a network call each repeat may restart the work being
    /// waited for — and waiting is never harmful. Measured on a transfer
    /// form: Continue tapped five times while the app validated, the run
    /// stopped for want of progress, and the summary arrived moments later.
    ///
    /// A command the device refused was never sent, so it is not repeated by
    /// choosing it again.
    #[must_use]
    pub fn would_repeat(&self, did: &str) -> bool {
        self.last_sent
            .as_ref()
            .is_some_and(|(place, sent)| *place == self.here && sent == did)
    }

    /// How many settle budgets the next act is given to move the screen.
    ///
    /// One more with each act that changed nothing. A button backed by a
    /// network call shows no change and emits no events while the call is in
    /// flight, so every signal available agrees — correctly — that the screen
    /// has not moved, and the only thing separating "not yet" from "never" is
    /// how long the run is willing to wait. Measured: Continue tapped five
    /// times on a transfer form, the run stopped for want of progress, and
    /// the summary appeared afterwards. Costs nothing when acts work, because
    /// then this is always one.
    #[must_use]
    pub fn patience(&self) -> u32 {
        self.ineffective + 1
    }

    /// Whether a covered row past the fold may be scrolled towards rather
    /// than asked about.
    ///
    /// Only for as long as acts move the screen: a row pinned under a dialog,
    /// where no scroll can help, then still reaches a second opinion.
    #[must_use]
    pub fn may_scroll(&self) -> bool {
        self.ineffective == 0
    }

    /// Whether to look at the screen again, once, before asking about it.
    ///
    /// An act that seemed to change nothing may only be slow. A link that
    /// starts a network call leaves the old page up, quiet from just after
    /// the click, until the new one arrives, so the watch after acting can
    /// call it dead while it is on its way. Measured on GitHub: the Issues
    /// tab was tapped, judged to have done nothing in 627ms, and the question
    /// asked about the old page waited five minutes for an answer.
    ///
    /// True once after an act that changed nothing, whatever the look finds,
    /// and not again until the screen has moved.
    pub fn look_again(&mut self) -> bool {
        self.ineffective > 0 && !core::mem::replace(&mut self.looked_again, true)
    }

    /// Remember an act as done, whatever came of it.
    fn did(&mut self, did: &str) {
        self.repeating = if self.last_did.as_deref() == Some(did) {
            self.repeating.saturating_add(1)
        } else {
            1
        };
        self.last_did = Some(did.to_owned());
        self.lately.push(did.to_owned());
        if self.lately.len() > Self::MEMORY {
            self.lately.remove(0);
        }
        self.previous = Some(did.to_owned());
    }

    /// Add a note to what the next step is told about this one.
    fn note(&mut self, note: &str) {
        self.previous = Some(format!(
            "{} — {note}",
            self.previous.as_deref().unwrap_or("Acted")
        ));
    }

    /// The screen moved, so whatever seemed to be doing nothing was not.
    fn moved(&mut self) {
        self.ineffective = 0;
        self.looked_again = false;
        self.just_moved = true;
    }
}
