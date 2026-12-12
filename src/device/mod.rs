//! The boundary between a decision and a device.
//!
//! An [`Act`] names an element; a [`Command`] names a point. Translating one
//! into the other is the only place geometry leaves a [`Snapshot`], and it
//! cannot be done without the snapshot that issued the reference — which is
//! what makes acting on a stale screen a handled error rather than a misfire.

/// Driving an Android device through `adb`.
#[cfg(feature = "android")]
#[cfg_attr(docsrs, doc(cfg(feature = "android")))]
pub mod adb;
pub mod helper;
/// What the Android adapter needs from the machine it runs on.
#[cfg(feature = "android")]
#[cfg_attr(docsrs, doc(cfg(feature = "android")))]
pub mod host;
/// How an Android screen is read, and the run's link to the on-device helper.
#[cfg(feature = "android")]
#[cfg_attr(docsrs, doc(cfg(feature = "android")))]
pub mod link;

use crate::act::{Act, DialogReply, Direction, Swipe, SystemAct};
use crate::snapshot::{NodeKey, Point, Snapshot, TabKey, TapError};

/// A concrete instruction a device adapter can carry out.
///
/// Deliberately **not** `#[non_exhaustive]`, unlike the other growable enums
/// here. Every [`Device`] implementation matches this exhaustively, and that is
/// the point: adding a gesture should fail to compile in every adapter until
/// each one says what it does about it. A wildcard arm would let a new gesture
/// be silently ignored by an adapter that never learned it, which reads to a
/// running loop as an action that worked. Adding a variant is a major release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Tap at a point.
    Tap(Point),
    /// Focus the field at this point, and type text into it.
    ///
    /// Carries the point because text goes to whatever holds focus, and a
    /// field that has not been tapped holds none. Measured on a Flutter form:
    /// setting the text with nothing focused left the field empty, while
    /// tapping it first and then setting the text filled it.
    TypeText {
        /// Where the field is, for focusing it.
        at: Point,
        /// What to put in it.
        text: Box<str>,
    },
    /// Perform a system gesture.
    System(SystemAct),
    /// Scroll the screen one view in this direction.
    ///
    /// Carries no geometry: how far a view is, and where it is safe to start
    /// the gesture, is a property of the device rather than of the decision.
    Scroll(Direction),
    /// Tap twice in quick succession at a point.
    DoubleTap(Point),
    /// Press and hold at a point.
    LongPress(Point),
    /// Drag sideways from a point.
    SwipeFrom {
        /// Where the drag starts.
        from: Point,
        /// Which way it goes.
        direction: Swipe,
    },
    /// Press firmly at a point to preview.
    Peek(Point),
    /// Bring an application to the foreground by its platform identifier.
    ///
    /// Not a gesture: there is no sequence of taps that reliably returns to a
    /// named app from an arbitrary screen, and hunting one across a launcher
    /// is how a run ends up in the wrong app entirely.
    Launch(Box<str>),
    /// Press the element at this point, which the reader gave a key for.
    ///
    /// What a browser does for [`Command::Tap`]. The key lets the engine check
    /// the element is still the one the pointer would land on before it clicks.
    Press {
        /// Where to press, for an engine that has to move a pointer there.
        at: Point,
        /// The reader's own handle for the element.
        node: NodeKey,
    },
    /// Focus the field the reader gave a key for, and put text in it.
    ///
    /// What a browser does for [`Command::TypeText`].
    Fill {
        /// Where the field is, for focusing it.
        at: Point,
        /// The reader's own handle for the field.
        node: NodeKey,
        /// What to put in it.
        text: Box<str>,
    },
    /// Go to this address.
    Navigate(Box<str>),
    /// Make this tab the one being driven.
    SwitchTab(TabKey),
    /// Answer the open dialog.
    Dialog(DialogReply),
    /// Let the screen finish whatever it is doing, then look again.
    ///
    /// Carries no duration: how long a screen needs is a property of the
    /// device, not of the decision to wait. A device that can watch for
    /// quiescence should do that instead of sleeping.
    Settle,
}

/// Resolve an action against the screen it was chosen from.
///
/// Returns `None` only for a verdict, which ends the run rather than touching
/// the device.
///
/// # Errors
/// Returns [`TapError`] when the action names an element from another
/// observation, meaning the screen has since been replaced, or one that is
/// entirely covered by whatever is drawn over it.
pub fn command_for(act: &Act, snapshot: &Snapshot) -> Result<Option<Command>, TapError> {
    Ok(match act {
        Act::Tap(handle) => {
            let at = snapshot.tap_point(*handle)?;
            Some(match keyed(snapshot, *handle) {
                Some(node) => Command::Press { at, node },
                None => Command::Tap(at),
            })
        }
        Act::DoubleTap(handle) => Some(Command::DoubleTap(snapshot.tap_point(*handle)?)),
        Act::LongPress(handle) => Some(Command::LongPress(snapshot.tap_point(*handle)?)),
        Act::SwipeElement { target, direction } => Some(Command::SwipeFrom {
            from: snapshot.tap_point(*target)?,
            direction: *direction,
        }),
        Act::Peek(handle) => Some(Command::Peek(snapshot.tap_point(*handle)?)),
        Act::TypeText { into, text } => {
            let at = snapshot.tap_point(*into)?;
            let text = text.clone();
            Some(match keyed(snapshot, *into) {
                Some(node) => Command::Fill { at, node, text },
                None => Command::TypeText { at, text },
            })
        }
        Act::System(gesture) => Some(Command::System(*gesture)),
        // Back dismisses an IME on Android, and closing the keyboard is
        // offered only where one is up, so it cannot navigate instead.
        Act::CloseKeyboard => Some(Command::System(SystemAct::Back)),
        Act::Return(app) => Some(Command::Launch(app.clone())),
        Act::Scroll(direction) => Some(Command::Scroll(*direction)),
        Act::Navigate(url) => Some(Command::Navigate(url.clone())),
        Act::SwitchTab(tab) => Some(Command::SwitchTab(
            snapshot
                .resolve_tab(*tab)
                .map_err(TapError::Stale)?
                .key
                .clone(),
        )),
        Act::Dialog(reply) => Some(Command::Dialog(reply.clone())),
        Act::Wait => Some(Command::Settle),
        Act::Finish(_) => None,
    })
}

/// The reader's own handle for a row, when it gave one.
///
/// The reference was just resolved for its tap point, so it cannot be stale.
fn keyed(snapshot: &Snapshot, handle: crate::snapshot::ElementRef) -> Option<NodeKey> {
    snapshot.node_key(handle).ok().flatten().cloned()
}

/// What came of a command the device accepted.
///
/// One value rather than separate questions asked after the command, because
/// "refused" and "done, and here is what it did" are alternatives: a tap a
/// browser refused at click time, on a page that then navigated anyway, was
/// still never made, and the run has to hear the same story it acts on. A
/// value returned by [`Device::perform`] also cannot be lost by an adapter that
/// wraps another, as a separate method left to its default can.
///
/// An error is a different thing again: it ends the run, where a refusal is an
/// outcome the run goes on from.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Performed {
    /// Carried out, with nothing to add to what the next reading shows.
    Done,
    /// Carried out, and the device saw what it did: a link that opened a new
    /// tab, a dialog that appeared. The screen alone does not always say.
    Said(Box<str>),
    /// Never made: the device refused it when it came to making it, as a
    /// browser refuses a tap on a row it finds covered or replaced, and why.
    Refused(Box<str>),
}

impl Performed {
    /// Whether the command was made at all.
    ///
    /// A refused command was never made, so choosing it again is not a
    /// repeat, and it is not an action the run has taken.
    #[must_use]
    pub fn was_made(&self) -> bool {
        !matches!(self, Self::Refused(_))
    }

    /// What the device said about the command, if anything: what it saw it
    /// do, or why it refused. The pilot tells the judge, and records it in the
    /// transcript.
    #[must_use]
    pub fn said(&self) -> Option<&str> {
        match self {
            Self::Done => None,
            Self::Said(words) | Self::Refused(words) => Some(words),
        }
    }
}

/// A device the worker can observe and drive.
///
/// Implemented by an adapter over `adb`, XCUITest, or a fake used in tests.
pub trait Device {
    /// What can go wrong talking to this device.
    type Error: core::error::Error;

    /// Read the current screen.
    ///
    /// # Errors
    /// Returns [`Self::Error`] when the device cannot be reached or its UI
    /// hierarchy cannot be read.
    fn observe(&mut self) -> Result<Snapshot, Self::Error>;

    /// Carry out one command, and say what came of it.
    ///
    /// # Errors
    /// Returns [`Self::Error`] when the device rejects or fails the command.
    /// A command the device refused at the moment of making it is not an
    /// error but [`Performed::Refused`]: the run goes on from it.
    fn perform(&mut self, command: &Command) -> Result<Performed, Self::Error>;

    /// Which application draws the home screen, when the device can say.
    ///
    /// The launcher is how an app is reached and never the app a goal is
    /// about, so a run that starts there has not yet arrived anywhere. Without
    /// this, entering the right app reads as leaving the one it started in.
    ///
    /// Defaulted to `None` because it is a convenience, not a requirement: an
    /// adapter that cannot answer costs a run one confusing comparison on the
    /// launcher, not its correctness. Failures are swallowed rather than
    /// returned for the same reason.
    fn home_screen_app(&mut self) -> Option<Box<str>> {
        None
    }

    /// What the last command did, as the device saw it.
    ///
    /// A tap that was refused, a link that opened a new tab and a click that
    /// changed nothing look alike from the screen alone, and a run that cannot
    /// tell them apart repeats what did not work. The pilot tells the judge, and
    /// records it in the transcript.
    ///
    /// Defaulted to `None`: a phone has nothing to add to what its next
    /// reading shows.
    fn outcome(&mut self) -> Option<Box<str>> {
        None
    }

    /// Whether the last command was refused rather than carried out, as a
    /// browser refuses a tap on a row it finds covered or replaced at click
    /// time.
    ///
    /// A refused command was never made, so choosing it again is not a
    /// repeat, and it is not an action the run has taken.
    ///
    /// Defaulted to `false`: a phone carries out every command it accepts.
    fn refused(&mut self) -> bool {
        false
    }
}
