//! The loop: observe, judge, act, repeat.
//!
//! The judging is behind [`Judge`] rather than wired straight to the HTTP
//! client, so the loop's control flow — the guards, the confidence floor, the
//! step limit — is tested against scripted answers instead of against a model.

use crate::act::{
    Act, Catalog, Consequence, Decision, DialogReply, Direction, Floors, Indecision, Operation,
    Outcome, SystemAct,
};
use crate::device::{Command, Device, Performed, command_for};
use crate::judgment::{Confidence, Criterion, Progress};
use crate::platform::Platform;
use crate::secret::{Name, NameError, Resolve, SecretValue, Typed, TypingError};
use crate::snapshot::{Bounds, Dialog, Element, ElementRef, Snapshot, TapError};
use crate::step::{StepAnswers, StepQuestions};
use core::fmt;
use memory::{Ended, Key, Memory};
use zeroize::{Zeroize as _, Zeroizing};

pub mod memory;
pub mod unsure;

/// Something that can answer a step's questions.
pub trait Judge {
    /// What can go wrong asking.
    type Error;

    /// Evaluate one step's questions against one state.
    ///
    /// # Errors
    /// Returns [`Self::Error`] when the judgment cannot be obtained.
    fn evaluate(
        &self,
        state: serde_json::Value,
        questions: &StepQuestions<'_>,
    ) -> Result<StepAnswers, Self::Error>;
}

/// A judge that keeps every request it is asked, then passes it on.
///
/// Written as `step-001.json`, `step-002.json`, … in one directory, each the
/// whole request as the API would receive it. A step that went wrong can then
/// be replayed with its wording changed, rather than guessed at from a
/// reconstruction — measured, a reconstructed login step read 0.75 where the
/// request actually sent had read 0.36.
///
/// A request that cannot be written is not a reason to stop a run: the
/// recording is an account of the work, not the work.
#[derive(Debug)]
pub struct Recorded<J> {
    inner: J,
    dir: Option<std::path::PathBuf>,
    count: std::cell::Cell<u32>,
}

impl<J> Recorded<J> {
    /// Keep `inner`'s requests in `dir`, which is made if it is missing.
    pub fn new(inner: J, dir: std::path::PathBuf) -> Self {
        Self::optionally(inner, Some(dir))
    }

    /// Keep `inner`'s requests in `dir` when there is one, and otherwise
    /// only pass them on.
    pub fn optionally(inner: J, dir: Option<std::path::PathBuf>) -> Self {
        if let Some(dir) = &dir {
            let _ = std::fs::create_dir_all(dir);
        }
        Self {
            inner,
            dir,
            count: std::cell::Cell::new(0),
        }
    }
}

impl<J: Judge> Judge for Recorded<J> {
    type Error = J::Error;

    fn evaluate(
        &self,
        state: serde_json::Value,
        questions: &StepQuestions<'_>,
    ) -> Result<StepAnswers, Self::Error> {
        if let Some(dir) = &self.dir {
            let count = self.count.get() + 1;
            self.count.set(count);
            let request = crate::client::Request::new(&state, questions);
            if let Ok(body) = serde_json::to_string_pretty(&request) {
                let _ = std::fs::write(dir.join(format!("step-{count:03}.json")), body);
            }
        }
        self.inner.evaluate(state, questions)
    }
}

#[cfg(feature = "http")]
impl Judge for crate::client::http::SystemOne {
    type Error = crate::client::http::ApiError;

    fn evaluate(
        &self,
        state: serde_json::Value,
        questions: &StepQuestions<'_>,
    ) -> Result<StepAnswers, Self::Error> {
        self.evaluate(&crate::client::Request::new(state, questions))
            .map(|evaluation: crate::client::Evaluation<StepAnswers>| evaluation.answers)
    }
}

/// Everything a second opinion is told about an impasse.
///
/// It is shown what Jev was shown, so it is judging the same situation rather
/// than a summary of it.
#[derive(Debug)]
pub struct Impasse<'i> {
    /// What the run is trying to achieve.
    pub goal: &'i str,
    /// Which step this is.
    pub step: u32,
    /// Why the answer could not be acted on.
    pub because: &'i Indecision,
    /// The operation Jev leaned toward, even though it was not sure enough.
    pub leaning: Operation,
    /// How sure it was about the operation.
    pub operation_confidence: Confidence,
    /// How sure it was about the row, when it named one.
    pub target_confidence: Option<Confidence>,
    /// What the operation was nearly beaten by, highest first.
    pub alternatives: &'i [(Box<str>, f64)],
    /// The rows on screen, in the order they were offered.
    pub rows: &'i [String],
    /// Which of those rows are covered by something drawn over them, by
    /// number.
    ///
    /// A covered row is refused however right it is, and a page read whole
    /// offers every row on it, most of them out of reach. Whoever answers
    /// needs to know which, or the answer is often a scroll away from working.
    pub covered: &'i [usize],
    /// Whether a soft keyboard is covering part of the screen.
    ///
    /// The rows it covers are absent rather than refused, so a screen with no
    /// apparent way on often has one behind the keyboard.
    pub keyboard_open: bool,
    /// Controls the screen shows and will not let anything act on.
    ///
    /// A greyed-out commit button is absent from the rows rather than offered
    /// and refused, so a screen waiting on one input looks like a dead end.
    pub unavailable: &'i [&'i str],
    /// The fields that can be typed into, in the order they are numbered.
    ///
    /// Separate from the rows because typing is numbered separately: a form
    /// of three editable rows among five offers fields 0, 1 and 2, and
    /// answering with a row's number types into the wrong one, or into
    /// nothing.
    pub fields: &'i [String],
    /// The other tabs the run could switch to, in the order they are numbered.
    ///
    /// Numbered on their own, as fields are: `switch_tab 1` means the second
    /// tab, whatever number the rows reach. Empty on a phone.
    pub tabs: &'i [String],
    /// The addresses the run could go to, in the order they are numbered.
    ///
    /// Only the ones the caller supplied, and numbered on their own like the
    /// tabs. Empty on a phone.
    pub destinations: &'i [String],
    /// What the screen says, beyond what it offers to act on.
    ///
    /// A person deciding an impasse should not be shown less than the model
    /// that could not decide it. On a form whose commit button is switched off
    /// until a picker is used, these words are the only account of why nothing
    /// on the screen looks like a way forward.
    pub says: &'i [&'i str],
    /// The operations this platform offers here.
    pub operations: &'i [Operation],
    /// What the previous step did, if there was one.
    pub previous: Option<&'i str>,
    /// What the run has done lately, oldest first.
    ///
    /// A person asked which key comes next needs the run of keys already
    /// pressed, not just the last of them.
    pub lately: &'i [&'i str],
}

/// What a second opinion decided.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Resolution {
    /// Carry out this operation, on this row by position.
    ///
    /// Deliberately an index rather than an action: a second opinion is bound
    /// by the same catalog Jev was, so it cannot name an operation the platform
    /// lacks, a row that is not on screen, or a coordinate at all.
    Choose {
        /// What to do.
        operation: Operation,
        /// Which row, for an operation that needs one.
        target: Option<usize>,
    },
    /// Decline, ending the run as if nothing had been consulted.
    Stop,
}

/// Consulted when Jev was not sure enough to act.
///
/// This is where a System Two model, or a person, belongs. Re-asking Jev the
/// same question would be wasted: it returns a calibrated distribution over the
/// state it was given, so an unchanged state yields the same answer and the
/// same refusal. Only a different judge, or a changed screen, makes progress.
pub trait Escalate {
    /// What can go wrong asking.
    type Error;

    /// Decide what to do about an impasse.
    ///
    /// # Errors
    /// Returns [`Self::Error`] when the second opinion cannot be obtained.
    fn consult(&mut self, impasse: &Impasse<'_>) -> Result<Resolution, Self::Error>;
}

/// What a field is waiting to be given.
#[derive(Debug)]
#[non_exhaustive]
pub struct Writing<'w> {
    /// What the run is trying to achieve.
    pub goal: &'w str,
    /// Which step this is.
    pub step: u32,
    /// The field the words will be typed into.
    pub field: &'w Element,
    /// Every field on screen, the one above among them, so that words given
    /// by name are matched to the field the name belongs to.
    pub fields: &'w [&'w Element],
    /// The rows on screen, as the model was shown them.
    pub rows: &'w [String],
    /// What the previous step did, if there was one.
    pub previous: Option<&'w str>,
    /// Where the field comes among `offered`, counting from 0, when it is a
    /// field of the screen rather than a prompt's question.
    pub number: Option<usize>,
    /// The fields the screen offers to type into, in the order `number`
    /// counts.
    pub offered: &'w [String],
}

/// Writes the text a System One model cannot.
///
/// Jev decides *whether* to type and *where*; it selects among options and does
/// not generate, so the words themselves must come from somewhere else. This is
/// the same handover as [`Escalate`] and for the same reason — a slower, more
/// general judge, which may be a reasoning model or a person.
pub trait Compose {
    /// What can go wrong writing.
    type Error;

    /// Write what should be typed into this field.
    ///
    /// # Errors
    /// Returns [`Self::Error`] when the text cannot be obtained.
    fn compose(&mut self, request: &Writing<'_>) -> Result<Box<str>, Self::Error>;
}

/// The default: nothing can write, so typing is never offered.
#[derive(Debug, Clone, Copy, Default)]
pub struct Mute;

impl Compose for Mute {
    type Error = core::convert::Infallible;

    fn compose(&mut self, _request: &Writing<'_>) -> Result<Box<str>, Self::Error> {
        // Unreachable: `Mute` means typing is not offered, so nothing resolves
        // to a request for words.
        Ok(Box::from(""))
    }
}

impl<F, E> Compose for F
where
    F: FnMut(&Writing<'_>) -> Result<Box<str>, E>,
{
    type Error = E;

    fn compose(&mut self, request: &Writing<'_>) -> Result<Box<str>, Self::Error> {
        self(request)
    }
}

/// The default policy: stop, and let the caller decide what to do about it.
///
/// Acting on a flat distribution is how a loop wanders into unrelated state,
/// and escalating without being asked would be a policy decision the caller
/// never made.
#[derive(Debug, Clone, Copy, Default)]
pub struct Halt;

impl Escalate for Halt {
    type Error = core::convert::Infallible;

    fn consult(&mut self, _impasse: &Impasse<'_>) -> Result<Resolution, Self::Error> {
        Ok(Resolution::Stop)
    }
}

impl<F, E> Escalate for F
where
    F: FnMut(&Impasse<'_>) -> Result<Resolution, E>,
{
    type Error = E;

    fn consult(&mut self, impasse: &Impasse<'_>) -> Result<Resolution, Self::Error> {
        self(impasse)
    }
}

/// How a run ended.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Ending {
    /// The model declared the run over.
    Finished(Outcome),
    /// The screen was judged to be an error state.
    ErrorScreen,
    /// No option stood out clearly enough to act on.
    Uncertain {
        /// Why the choice was refused.
        because: Indecision,
    },
    /// The step limit was reached without a verdict.
    OutOfSteps {
        /// The limit that was hit.
        limit: u32,
    },
}

/// How a run's steps went, beside how it ended.
///
/// An ending of "out of steps" after one action said nothing of where the
/// rest went: waits, or verdicts of success that were tried and refused, and
/// which claims those were refused for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Spent {
    /// Steps judged, the last look included.
    pub steps: u32,
    /// Steps that waited for the screen instead of acting on it.
    pub waits: u32,
    /// Verdicts of success that were refused: for a claim that did not hold,
    /// an empty screen, or keys still due.
    pub verdicts_refused: u32,
    /// The acceptance claims the last step judged were not so.
    pub unmet: Vec<Box<str>>,
}

/// How far a run got with the keys it was given to press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeysEntered {
    /// How many are in, on the keypad last seen.
    pub entered: usize,
    /// How many there are.
    pub of: usize,
}

impl fmt::Display for KeysEntered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} of {} keys entered", self.entered, self.of)
    }
}

/// A run could not be carried out.
#[derive(Debug)]
#[non_exhaustive]
pub enum RunError<D, J, X, C> {
    /// The device could not be observed or driven.
    Device(D),
    /// The judgment could not be obtained.
    Judge(J),
    /// The second opinion could not be obtained.
    Escalation(X),
    /// The text to type could not be written.
    Composition(C),
    /// An action could not be turned into a point on the screen.
    Unreachable(TapError),
    /// A secret could not be typed. Names the reference, never the value.
    Secret(TypingError),
}

impl<D: fmt::Display, J: fmt::Display, X: fmt::Display, C: fmt::Display> fmt::Display
    for RunError<D, J, X, C>
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Device(inner) => write!(f, "device: {inner}"),
            Self::Judge(inner) => write!(f, "judge: {inner}"),
            Self::Escalation(inner) => write!(f, "escalation: {inner}"),
            Self::Composition(inner) => write!(f, "composing text: {inner}"),
            Self::Unreachable(inner) => write!(f, "{inner}"),
            Self::Secret(inner) => write!(f, "{inner}"),
        }
    }
}

impl<D, J, X, C> core::error::Error for RunError<D, J, X, C>
where
    D: core::error::Error + 'static,
    J: core::error::Error + 'static,
    X: core::error::Error + 'static,
    C: core::error::Error + 'static,
{
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Device(inner) => Some(inner),
            Self::Judge(inner) => Some(inner),
            Self::Escalation(inner) => Some(inner),
            Self::Composition(inner) => Some(inner),
            Self::Unreachable(inner) => Some(inner),
            Self::Secret(inner) => Some(inner),
        }
    }
}

impl fmt::Debug for StepReport<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let chosen: &dyn fmt::Debug = match (&self.secret, &self.chosen) {
            (Some(said), _) => said,
            (None, chosen) => chosen,
        };
        f.debug_struct("StepReport")
            .field("index", &self.index)
            .field("rows", &self.rows)
            .field("says", &self.says)
            .field("unavailable", &self.unavailable)
            .field("repeating", &self.repeating)
            .field("app", &self.app)
            .field("url", &self.url)
            .field("chosen", chosen)
            .field("operation_confidence", &self.operation_confidence)
            .field("target_confidence", &self.target_confidence)
            .field("goal_met", &self.goal_met)
            .field("is_error_screen", &self.is_error_screen)
            .field("outcome", &self.outcome)
            .field("acted", &self.acted)
            .field("read_ms", &self.read_ms)
            .field("step_ms", &self.step_ms)
            .field("waited_ms", &self.waited_ms)
            .field("judged_ms", &self.judged_ms)
            .field("settled_ms", &self.settled_ms)
            .finish()
    }
}

/// What one iteration saw and decided.
///
/// A run that ends uncertain or out of steps is only diagnosable if the screens
/// it saw are visible, so the loop reports each step rather than only its
/// verdict.
///
/// `Debug` is written out so that a step which pressed a key of a secret PIN
/// shows what [`StepReport::secret`] says rather than the row it chose, which
/// is named by its digit.
pub struct StepReport<'s> {
    /// Which step this is, counting from one.
    pub index: u32,
    /// The rows the screen offered, as the model was shown them.
    pub rows: Vec<String>,
    /// What the screen said, beyond what it offered to act on.
    pub says: Vec<String>,
    /// Controls the screen showed and would not let anything act on.
    pub unavailable: Vec<String>,
    /// How many times in a row the same action had already been taken.
    ///
    /// Recorded so the transcript says what the judge was told, rather than
    /// leaving it to be inferred from the run of identical actions above it.
    pub repeating: Option<u32>,
    /// Which application the screen belonged to, when the reader could say.
    ///
    /// Carried so a run can be explained afterwards. An ending of "blocked"
    /// means something quite different in the app the goal was about than on a
    /// launcher the run wandered onto.
    pub app: Option<&'s str>,
    /// The address of the page, when the screen is one.
    ///
    /// Beside the origin in `app`, because two steps on one site are often two
    /// different pages, and a transcript that says only the site cannot tell
    /// a form that reset from the next one.
    pub url: Option<&'s str>,
    /// What the model chose, if it was certain enough to act.
    pub chosen: Option<&'s Act>,
    /// What the step did, when it typed a secret or pressed one of its keys:
    /// say this rather than `chosen`, whose row is a secret PIN's digit.
    pub secret: Option<String>,
    /// How sure the model was about *what* to do.
    pub operation_confidence: Confidence,
    /// How sure it was about *which row*, when it named one.
    pub target_confidence: Option<Confidence>,
    /// How far along the goal was judged to be.
    pub goal_met: Progress,
    /// How likely the screen was an error state.
    pub is_error_screen: f64,
    /// What the device said the action did, when it said anything.
    ///
    /// Recorded so a transcript can tell a tap that did nothing from one that
    /// was never made, which the screen alone cannot.
    pub outcome: Option<String>,
    /// Whether the step carried its action out, or waited instead.
    ///
    /// Recorded because the two look identical otherwise: a step that chose
    /// to tap and a step that chose to tap and waited instead both report the
    /// same choice, and a record that cannot tell them apart says a run
    /// repeated itself when it did not.
    pub acted: bool,
    /// How long reading the screen took, in milliseconds.
    ///
    /// Apart from the step's own total because they are spent very
    /// differently: a screen read through an accessibility helper costs tens
    /// of milliseconds and one read through the shell costs thousands, and a
    /// run that has quietly fallen back to the shell looks exactly like a run
    /// that is waiting on a slow judgement.
    pub read_ms: u64,
    /// How long the whole step took, in milliseconds.
    pub step_ms: u64,
    /// How much of that was spent waiting for somebody to answer.
    ///
    /// A step that stops to ask spends most of its wall time on the person
    /// typing, and counting that as the step's cost makes the timings useless
    /// for the one purpose they have. The work is `step_ms` less this.
    pub waited_ms: u64,
    /// How long the judgement took, in milliseconds.
    ///
    /// Usually a network round trip, and usually most of a step. Worth its
    /// own number because nothing can be done about it locally, so a run that
    /// is slow for any other reason is the only kind worth optimising.
    pub judged_ms: u64,
    /// How long acting and waiting for the screen to settle took.
    ///
    /// Zero for a step that touched nothing — a verdict, a refusal, a screen
    /// that could not be reached.
    pub settled_ms: u64,
}

/// A failure from one of a run's four parts.
pub type Failure<D, J, X, C> = RunError<
    <D as Device>::Error,
    <J as Judge>::Error,
    <X as Escalate>::Error,
    <C as Compose>::Error,
>;

/// What a run produces: an ending, or a failure from one of its four parts.
pub type RunResult<D, J, X, C> = Result<Ending, Failure<D, J, X, C>>;

/// Something told about each step as it happens.
type Observer<'p> = Box<dyn FnMut(&StepReport<'_>) + 'p>;

/// What came of turning a decision into something the device can do.
enum Reached {
    /// Carry this out.
    Command(Command),
    /// There is nothing to carry out; the act does not touch the device.
    Nothing,
    /// The row is covered and no alternative was offered.
    Unreachable,
}

/// Gather one step's context for whatever has to decide about it.
const fn taken_at<'s>(
    goal: &'s str,
    step: u32,
    snapshot: &'s Snapshot,
    catalog: &'s Catalog,
    answers: &'s StepAnswers,
    previous: Option<&'s str>,
    lately: &'s [&'s str],
) -> Taken<'s> {
    Taken {
        goal,
        step,
        snapshot,
        catalog,
        answers,
        previous,
        lately,
    }
}

/// One step, as everything that decides about it needs to see it.
struct Taken<'s> {
    goal: &'s str,
    step: u32,
    snapshot: &'s Snapshot,
    catalog: &'s Catalog,
    answers: &'s StepAnswers,
    previous: Option<&'s str>,
    lately: &'s [&'s str],
}

/// Drives one device towards a goal.
///
/// `Debug` is written out rather than derived: the step observer is a boxed
/// closure, which has no `Debug` of its own, so its presence is reported
/// instead of its contents.
pub struct Pilot<'p, D, J, X = Halt, C = Mute> {
    device: D,
    judge: J,
    escalation: X,
    composer: C,
    floors: Floors,
    limit: u32,
    certainty: f64,
    criteria: Vec<Criterion>,
    types: bool,
    /// The application the goal is about, when the caller named one.
    app: Option<Box<str>>,
    observer: Option<Observer<'p>>,
    /// What the last run sent to the device from its steps.
    acted: u32,
    /// How many keys are in on the keypad the last run last saw.
    keys_in: usize,
    /// How the last run's steps went.
    spent: Spent,
    /// The goal's steps in order, when the caller gave them.
    plan: Vec<Box<str>>,
    /// Keys to press in order on a keypad, one per label.
    ///
    /// Zeroed when dropped or replaced: for a secret PIN these are its digits.
    keys: Zeroizing<Vec<String>>,
    /// Names of the fields the caller supplied words for, lowercased.
    supplied: Vec<Box<str>>,
    /// The addresses the caller allows a browser to be sent to.
    destinations: Vec<Box<str>>,
    /// Items the caller said to leave alone, lowercased.
    avoid: Vec<Box<str>>,
    /// What the device said the last action did, for the step report.
    outcome: Option<Box<str>>,
    /// Where secret references are looked up when they are typed.
    secrets: Option<Box<dyn Resolve + 'p>>,
    /// The secret the keys are, when the caller named one rather than giving
    /// them; looked up once its pad is on screen.
    secret_keys: Option<Result<Name, NameError>>,
    /// How this step's act is to be described, when it typed a secret or
    /// pressed one of its keys: the act itself names the row, and a key's
    /// row is its digit.
    secret_shown: Option<String>,
}

impl<'p, D: Device, J: Judge, X: Escalate, C: Compose> Pilot<'p, D, J, X, C> {
    /// How many steps a run takes before giving up.
    pub const STEP_LIMIT: u32 = 25;

    /// Above this probability, a guard question is treated as decided.
    pub const CERTAINTY: f64 = 0.8;

    /// Send impasses to a second opinion instead of stopping at them.
    #[must_use]
    pub fn escalating_to<Y: Escalate>(self, escalation: Y) -> Pilot<'p, D, J, Y, C> {
        Pilot {
            device: self.device,
            judge: self.judge,
            escalation,
            composer: self.composer,
            floors: self.floors,
            limit: self.limit,
            certainty: self.certainty,
            criteria: self.criteria,
            types: self.types,
            app: self.app,
            observer: self.observer,
            acted: self.acted,
            keys_in: self.keys_in,
            spent: self.spent,
            plan: self.plan,
            keys: self.keys,
            supplied: self.supplied,
            destinations: self.destinations,
            avoid: self.avoid,
            outcome: self.outcome,
            secrets: self.secrets,
            secret_keys: self.secret_keys,
            secret_shown: self.secret_shown,
        }
    }

    /// Offer typing, with this to write the words.
    ///
    /// Typing is not offered until something can supply the text, because an
    /// operation the model can choose and nothing can carry out is worse than
    /// one it was never offered.
    #[must_use]
    pub fn writing_with<W: Compose>(self, composer: W) -> Pilot<'p, D, J, X, W> {
        Pilot {
            device: self.device,
            judge: self.judge,
            escalation: self.escalation,
            composer,
            floors: self.floors,
            limit: self.limit,
            certainty: self.certainty,
            criteria: self.criteria,
            types: true,
            app: self.app,
            observer: self.observer,
            acted: self.acted,
            keys_in: self.keys_in,
            spent: self.spent,
            plan: self.plan,
            keys: self.keys,
            supplied: self.supplied,
            destinations: self.destinations,
            avoid: self.avoid,
            outcome: self.outcome,
            secrets: self.secrets,
            secret_keys: self.secret_keys,
            secret_shown: self.secret_shown,
        }
    }
}

impl<D: Device, J: Judge> Pilot<'_, D, J, Halt, Mute> {
    /// Pair a device with something that can judge what to do next.
    ///
    /// What the run may offer comes from the device's own platform, so the
    /// two cannot be mismatched here.
    pub fn new(device: D, judge: J) -> Self {
        Self {
            device,
            judge,
            escalation: Halt,
            composer: Mute,
            floors: Floors::new(Confidence::ZERO),
            limit: Self::STEP_LIMIT,
            certainty: Self::CERTAINTY,
            criteria: Vec::new(),
            types: false,
            app: None,
            observer: None,
            acted: 0,
            keys_in: 0,
            spent: Spent::default(),
            plan: Vec::new(),
            keys: Zeroizing::new(Vec::new()),
            supplied: Vec::new(),
            destinations: Vec::new(),
            avoid: Vec::new(),
            outcome: None,
            secrets: None,
            secret_keys: None,
            secret_shown: None,
        }
    }
}

impl<D: Device + fmt::Debug, J: fmt::Debug, X: fmt::Debug, C: fmt::Debug> fmt::Debug
    for Pilot<'_, D, J, X, C>
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Pilot")
            .field("device", &self.device)
            .field("judge", &self.judge)
            .field("escalation", &self.escalation)
            .field("composer", &self.composer)
            .field("platform", &self.device.platform().name())
            .field("floors", &self.floors)
            .field("limit", &self.limit)
            .field("certainty", &self.certainty)
            .field("observed", &self.observer.is_some())
            .finish()
    }
}

impl<'p, D: Device, J: Judge, X: Escalate, C: Compose> Pilot<'p, D, J, X, C> {
    /// Require these to be true before a verdict of success is accepted.
    ///
    /// A general "is the goal met?" is judged against whatever the goal seems
    /// to mean, and something that merely resembles the goal can satisfy it —
    /// a short clip about the right subject passes "play a video about X" on a
    /// loose reading. Each criterion is asked as its own judgment in the same
    /// parallel request, so confirming costs nothing, and a verdict that fails
    /// any of them is refused rather than reported as success.
    ///
    /// # Write one claim per criterion
    ///
    /// This matters more than it looks, and getting it wrong looks like the
    /// model being wrong. Measured against a real player screen:
    ///
    /// | criterion | answer |
    /// |---|---|
    /// | `"A full-length video is playing, not a Short and not a search results page"` | 0.31 |
    /// | `"A video is currently playing"` | 0.86 |
    /// | `"The thing playing is a full-length video rather than a Short"` | 0.86 |
    /// | `"This screen is a list of search results"` | 0.18 |
    ///
    /// The three narrow questions each answer correctly; the one that bundles
    /// them answers 0.31 and rejects a verdict that was right. A judgment asked
    /// about three things at once has no coherent yes. Splitting costs nothing,
    /// because they are evaluated in the same parallel pass.
    #[must_use]
    pub fn confirming<K: Into<Criterion>>(mut self, criteria: impl IntoIterator<Item = K>) -> Self {
        self.criteria = criteria.into_iter().map(Into::into).collect();
        self
    }

    /// The thing answering the questions.
    pub const fn judge(&self) -> &J {
        &self.judge
    }

    /// Report every step as it happens.
    #[must_use]
    pub fn watching(mut self, observer: impl FnMut(&StepReport<'_>) + 'p) -> Self {
        self.observer = Some(Box::new(observer));
        self
    }

    /// Refuse to act on an answer less certain than this.
    ///
    /// Applies to every action. To gate a verdict or a destructive gesture more
    /// strictly than an ordinary tap, follow it with [`Self::requiring_for`].
    #[must_use]
    pub const fn requiring(mut self, floor: Confidence) -> Self {
        self.floors = Floors::new(floor);
        self
    }

    /// Name the application this goal is about.
    ///
    /// Brought to the front before the first judgement, and treated as the app
    /// the run belongs to from then on. A launcher is not a reliable way to
    /// reach an app — the icon may be in a folder, in the drawer, or on a page
    /// that is not showing — and no amount of judgement fixes a screen that
    /// does not contain the thing being looked for.
    #[must_use]
    pub fn about(mut self, app: Option<Box<str>>) -> Self {
        self.app = app;
        self
    }

    /// Use these floors, already scaled per consequence by the caller.
    #[must_use]
    pub const fn with_floors(mut self, floors: Floors) -> Self {
        self.floors = floors;
        self
    }

    /// Require more certainty for actions of a given consequence.
    ///
    /// A wrong tap on a list row is undone by going back; a wrong verdict ends
    /// the run with the wrong answer. Gating both at one number means either
    /// acting on guesses or refusing sound decisions.
    #[must_use]
    pub const fn requiring_for(mut self, consequence: Consequence, floor: Confidence) -> Self {
        self.floors = self.floors.requiring_for(consequence, floor);
        self
    }

    /// Give up after this many steps.
    #[must_use]
    pub const fn limited_to(mut self, limit: u32) -> Self {
        self.limit = limit;
        self
    }

    /// Work through these steps, in this order, on the way to the goal.
    ///
    /// Each step is then asked about the next unfinished one rather than the
    /// goal as a whole, which is the difference between finding one's place in
    /// a list and working out from a sentence which part of it a screen is
    /// for. The goal is still what success is judged against.
    #[must_use]
    pub fn following<S: Into<Box<str>>>(mut self, steps: impl IntoIterator<Item = S>) -> Self {
        self.plan = steps.into_iter().map(Into::into).collect();
        self
    }

    /// Press these keys in order on a keypad, one character per key.
    ///
    /// Which key comes next is counting, and a PIN pad shows only how many
    /// digits are in. Told "tap 2, 4, 6, 8, 1, 0 in that order", Jev tapped 1,
    /// 2, 2, 2. So code keeps the count — the keys the run has pressed, less
    /// any it deleted, starting over whenever the pad leaves the screen — and
    /// names the next key, and Jev is left to find it and to judge that this
    /// is the moment to press it.
    ///
    /// `secret:<name>` names a secret PIN instead (see [`crate::secret`]). It
    /// is looked up when a pad of all ten digits is first on screen, and its
    /// keys are never named to the model: the model judges that a key is due,
    /// by tapping any key of the pad, and code presses the right one.
    #[must_use]
    pub fn entering_keys(mut self, keys: &str) -> Self {
        let (keys, secret) = match crate::secret::parse(keys) {
            Ok(Typed::Literal(words)) => (words.chars().map(String::from).collect(), None),
            Ok(Typed::Secret(name)) => (Vec::new(), Some(Ok(name))),
            Err(bad) => (Vec::new(), Some(Err(bad))),
        };
        self.keys = Zeroizing::new(keys);
        self.secret_keys = secret;
        self
    }

    /// Look secret references up here, at the moment they are typed.
    ///
    /// Without it a run that meets a reference stops and says so, rather than
    /// typing the reference itself.
    #[must_use]
    pub fn resolving_secrets(mut self, secrets: impl Resolve + 'p) -> Self {
        self.secrets = Some(Box::new(secrets));
        self
    }

    /// The fields there are words for, named as the caller named them.
    ///
    /// Matched against what a screen calls a field as the words themselves
    /// are, by [`crate::desk::key_for`]. Knowing which fields have
    /// words lets a step say so, and lets a step that cannot decide fill in
    /// the one empty field it has words for instead of asking.
    #[must_use]
    pub fn supplying<S: AsRef<str>>(mut self, fields: impl IntoIterator<Item = S>) -> Self {
        self.supplied = fields
            .into_iter()
            .map(|field| field.as_ref().to_lowercase().into_boxed_str())
            .collect();
        self
    }

    /// Items to leave alone: a row that names one of them, ignoring case, is
    /// never acted on by the run's own choice, and goes to the second opinion
    /// as a question instead.
    ///
    /// Given as a list rather than read out of the goal: "leave P-001 alone"
    /// is plain to a person and nothing code can parse reliably, and a run
    /// that had finished its work went on and pressed Accept on P-001.
    #[must_use]
    pub fn avoiding<S: AsRef<str>>(mut self, items: impl IntoIterator<Item = S>) -> Self {
        self.avoid = items
            .into_iter()
            .map(|item| item.as_ref().trim().to_lowercase().into_boxed_str())
            .filter(|item| !item.is_empty())
            .collect();
        self
    }

    /// The addresses a browser may be sent to.
    ///
    /// Only these are ever offered to `navigate`, and the model chooses among
    /// them by position: an address of its own is not something it can write.
    #[must_use]
    pub fn navigating_to<S: Into<Box<str>>>(mut self, urls: impl IntoIterator<Item = S>) -> Self {
        self.destinations = urls.into_iter().map(Into::into).collect();
        self
    }

    /// How many actions the last run carried out on the device.
    ///
    /// Bringing the named app to the front is not counted, and neither is a
    /// step that waited instead of repeating itself. A run that ends achieved
    /// with none found its goal met on the screen it started on, which is
    /// right for "make sure Wi-Fi is on" and a stale start for anything that
    /// asked for work to be done.
    #[must_use]
    pub const fn actions_taken(&self) -> u32 {
        self.acted
    }

    /// How the last run's steps went: how many there were, how many waited,
    /// how many verdicts were refused, and which claims the last step judged
    /// were not so.
    #[must_use]
    pub const fn spent(&self) -> &Spent {
        &self.spent
    }

    /// The row a decision acts on and the item to leave alone it names, if it
    /// names one.
    fn avoided(&self, decision: &Decision, snapshot: &Snapshot) -> Option<(Box<str>, Box<str>)> {
        if self.avoid.is_empty() {
            return None;
        }
        let row = match decision {
            Decision::Ready(act) => target_of(act)?,
            Decision::NeedsText { into } => *into,
            _ => return None,
        };
        let described = snapshot.resolve(row).ok()?.describe();
        let lowered = described.to_lowercase();
        self.avoid
            .iter()
            .find(|item| lowered.contains(&***item))
            .map(|item| (described.into_boxed_str(), item.clone()))
    }

    /// How many of the keys it was given the last run got in, on the keypad it
    /// saw last.
    ///
    /// `None` when there were none to press, and when they were a secret that
    /// was never looked up because no pad of digits was shown. A pad that
    /// comes back counts from nothing, as a PIN asked for twice does.
    #[must_use]
    pub fn keys_entered(&self) -> Option<KeysEntered> {
        (!self.keys.is_empty()).then(|| KeysEntered {
            entered: self.keys_in,
            of: self.keys.len(),
        })
    }

    /// The device being driven.
    pub const fn device(&self) -> &D {
        &self.device
    }

    /// How long to keep looking for the screen to change after acting.
    ///
    /// Long enough for a dialog to swap its contents or a keyboard to come and
    /// go, which are slower than an ordinary screen transition, and short
    /// enough that an action which genuinely changed nothing is noticed rather
    /// than waited on.
    ///
    /// The whole budget is only ever spent when nothing changes, and that is
    /// what sets it: measured, three scrolls at the end of a list cost this
    /// each before the run gave up on them. A screen that is going to move
    /// does so in a fraction of it.
    pub const CHANGE_BUDGET_MS: u64 = 1_200;

    /// How often to look while waiting.
    ///
    /// A read through the helper is about 60ms, so looking this often costs
    /// little and returns as soon as the screen moves rather than at the end
    /// of a fixed delay.
    pub const CHANGE_POLL_MS: u64 = 80;

    /// How many actions in a row may leave the screen untouched before a run
    /// stops repeating itself and asks: [`Memory::INEFFECTIVE_LIMIT`].
    pub const INEFFECTIVE_LIMIT: u32 = Memory::INEFFECTIVE_LIMIT;

    /// Above this, a screen is taken to commit, or to warn.
    ///
    /// Lower than [`Self::CERTAINTY`] on purpose: wrong one way costs a
    /// question, and the other way a transfer nobody meant. Measured, screens
    /// that were neither read under 0.11, and those that were 0.73 and above.
    pub const SCREENED: f64 = 0.5;

    /// How long a screen must have gone without an accessibility event
    /// before the device's own account of it is taken as settled.
    ///
    /// Short, because it is a real measurement rather than a guess: the
    /// device is reporting silence, not a caller hoping for it.
    pub const QUIET_ENOUGH_MS: u64 = 120;

    /// How many answers an impasse will hear before giving up on it.
    ///
    /// More than one, because an answer naming something the screen does not
    /// offer is a misunderstanding rather than a decision; bounded, because
    /// an answerer that keeps naming nothing is not going to start.
    pub const ANSWERS_HEARD: u32 = 3;

    /// How many times a run may be on one screen before it is going in
    /// circles: [`Memory::VISITS_ALLOWED`].
    pub const VISITS_ALLOWED: u32 = Memory::VISITS_ALLOWED;

    /// How many screens back a run remembers having been on:
    /// [`Memory::MEMORY`].
    pub const MEMORY: usize = Memory::MEMORY;

    /// How long a named app is given to put something on screen.
    ///
    /// Longer than a transition's budget: this is a cold start, which loads a
    /// process before it draws anything.
    pub const LAUNCH_BUDGET_MS: u64 = 8_000;

    /// Wait for the screen to become something other than `before`.
    ///
    /// Returns whether it did. The reads are cheap through the helper — about
    /// 60ms — so this costs a fraction of the fixed delay it replaces, and
    /// unlike a fixed delay it is right for both a quick transition and a slow
    /// one.
    /// Wait until `app` is in front with something drawn, or the budget runs
    /// out.
    ///
    /// Not a judgement: nothing about an app that has not come up yet is
    /// worth asking a model about, and the only answer available is to wait.
    ///
    /// Both conditions, because either alone stops too early. A screen with
    /// rows on it is the launcher for the first moment after a launch, and
    /// the app is in front before it has drawn anything.
    fn waited_for_it_to_draw(&mut self, app: &str) -> Result<(), Failure<D, J, X, C>> {
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_millis(Self::LAUNCH_BUDGET_MS);
        while std::time::Instant::now() < deadline {
            let screen = self.device.observe().map_err(RunError::Device)?;
            // A reader that cannot name the app can still say the screen has
            // something on it, which is the best that can be done there.
            let arrived = screen.app().is_none_or(|seen| seen == app);
            if arrived && screen.worth_acting_on() {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(Self::CHANGE_POLL_MS));
        }
        // Out of time. A screen that is still empty is the run's problem to
        // judge, not a reason to refuse to start.
        Ok(())
    }

    fn settled_on_a_new_screen(
        &mut self,
        before: u64,
        attempt: u32,
    ) -> Result<bool, Failure<D, J, X, C>> {
        let budget = Self::CHANGE_BUDGET_MS.saturating_mul(u64::from(attempt));
        let acted = std::time::Instant::now();
        let deadline = acted + std::time::Duration::from_millis(budget);
        let mut last = before;
        while std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(Self::CHANGE_POLL_MS));
            let screen = self.device.observe().map_err(RunError::Device)?;
            // When the device can say how long the screen has been quiet,
            // that is the answer rather than one assembled from watching.
            // A screen still being drawn emits accessibility events and a
            // settled one does not, so one reading settles it where watching
            // needs two that agree — and watching cannot tell a screen that
            // has finished from one that is between two others and happens
            // to be still for a moment.
            //
            // Except that a screen still since before the action says nothing
            // about the action. A button that starts a network call draws
            // nothing until the call returns, so the quiet on the first reading
            // is the quiet from before the tap — measured on a transfer form
            // whose Continue was judged dead within 300ms, and tapped three
            // times while its quote came back. Unchanged counts as an answer
            // only once the quiet began after the action.
            let now = screen.fingerprint();
            if let Some(quiet) = screen
                .quiet_for_ms()
                .map(u64::from)
                .filter(|quiet| *quiet >= Self::QUIET_ENOUGH_MS)
            {
                if now != before {
                    return Ok(true);
                }
                if quiet < elapsed_ms(acted) {
                    return Ok(false);
                }
                last = now;
                continue;
            }
            // A screen that has begun to change has not finished changing. A
            // view being built reports the rows it has so far, and acting on
            // that is acting on a screen that will not exist a moment later —
            // measured on a transfer flow, where only the new screen's Back
            // button had rendered, so going back was the only thing to choose
            // and the run oscillated between two screens.
            //
            // Two readings that agree, then, rather than the first that
            // differs. The screen still has to have moved: unchanged twice
            // over is exactly the action that did nothing.
            //
            // Measured against `before` each time, not against "did it ever
            // differ". A screen that changes and changes back has not
            // changed: a form rejecting what it was given shows the next
            // screen and withdraws it, and treating that as movement resets
            // the guard against standing still — so the button is pressed
            // again on a screen identical to the one it was pressed on.
            if now != before && now == last {
                return Ok(true);
            }
            last = now;
        }
        // Out of time. Whether it moved is whether it ended up somewhere
        // else, not whether it passed through somewhere else.
        Ok(last != before)
    }

    /// Tell the observer, if there is one, what this step saw and did.
    ///
    /// `acted` is whether the chosen act was carried out, rather than waited
    /// out, refused by the device, or never reached.
    fn report(&mut self, told: &Told<'_>, timing: &Timing, chosen: Option<&Act>, acted: bool) {
        let Some(observer) = self.observer.as_mut() else {
            return;
        };
        let Told {
            index,
            snapshot,
            answers,
            repeating,
        } = *told;
        observer(&StepReport {
            index,
            rows: snapshot
                .refs()
                .map(|(_, element)| element.describe())
                .collect(),
            says: snapshot.notices().map(ToOwned::to_owned).collect(),
            unavailable: snapshot.unavailable().map(ToOwned::to_owned).collect(),
            repeating,
            app: snapshot.app(),
            url: snapshot.url(),
            chosen,
            secret: self.secret_shown.clone(),
            operation_confidence: answers.operation.confidence,
            target_confidence: answers.tap_target.as_ref().map(|chosen| chosen.confidence),
            goal_met: answers.goal_met.progress(),
            is_error_screen: answers.is_error_screen.noul,
            outcome: self.outcome.as_deref().map(ToOwned::to_owned),
            acted,
            read_ms: timing.read_ms,
            step_ms: elapsed_ms(timing.began),
            waited_ms: timing.waited_ms,
            judged_ms: timing.judged_ms,
            settled_ms: timing.settled_ms,
        });
    }

    /// Turn an act into something the device can do, recovering from a covered row.
    ///
    /// A row that turns out to be hidden behind what is drawn over it is a
    /// reason to choose something else, not to abandon the run: the screen is
    /// fine, this one row is simply not reachable. `None` means even the second
    /// opinion had nothing to offer.
    ///
    /// Returns the act as well as the command, because the act carried out is
    /// not always the one chosen: an answer about a covered row replaces it,
    /// and everything the run remembers doing has to follow the replacement.
    ///
    /// A covered row that lies past every row within reach is below or above
    /// the fold, and is scrolled towards instead of asked about — for as long
    /// as scrolling moves the screen. `may_scroll` is false once an action has
    /// changed nothing, which is how a row pinned under a dialog, where no
    /// scroll can help, still reaches a second opinion.
    fn reach(
        &mut self,
        act: Act,
        at: &Taken<'_>,
        may_scroll: bool,
    ) -> Result<(Reached, Act), Failure<D, J, X, C>> {
        fn settle(command: Option<Command>) -> Reached {
            command.map_or(Reached::Nothing, Reached::Command)
        }
        match command_for(&act, at.snapshot) {
            Ok(command) => Ok((settle(command), act)),
            Err(TapError::Obscured(_))
                if let Some(direction) = target_of(&act)
                    .filter(|_| may_scroll)
                    .and_then(|row| past_the_fold(at.snapshot, row)) =>
            {
                Ok((
                    Reached::Command(Command::Scroll(direction)),
                    Act::Scroll(direction),
                ))
            }
            Err(TapError::Obscured(_)) => match self.consult(at, &Indecision::Covered)? {
                Some(Decision::Ready(instead)) => command_for(&instead, at.snapshot)
                    .map(|command| (settle(command), instead))
                    .map_err(RunError::Unreachable),
                _ => Ok((Reached::Unreachable, act)),
            },
            Err(stale) => Err(RunError::Unreachable(stale)),
        }
    }

    /// Why a verdict of success should not be taken at face value, if it should not.
    ///
    /// Two ways it can be wrong. The screen may have been empty, in which case
    /// every judgment about it was made from nothing. Or an acceptance
    /// criterion may not hold, in which case something that resembles the goal
    /// was reached rather than the goal. Either way the reason is handed to the
    /// next step, so the same wrong thing is not chosen again.
    fn refuse_verdict(
        &self,
        outcome: Outcome,
        blind: bool,
        keys_due: Option<KeysEntered>,
        answers: &StepAnswers,
    ) -> Option<String> {
        if outcome != Outcome::Achieved {
            return None;
        }
        if blind {
            return Some(
                "Declared the goal done, but the screen was empty, so there was nothing \
                 to have judged it against"
                    .to_owned(),
            );
        }
        if let Some(so_far) = keys_due {
            return Some(format!(
                "Declared the goal done, but that was rejected: {so_far}, and the keypad \
                 is waiting for the rest"
            ));
        }
        answers.unmet(&self.criteria, self.certainty).map(|unmet| {
            format!("Declared the goal done, but that was rejected: {unmet:?} was not true")
        })
    }

    /// Ask a second opinion what to do about an impasse.
    ///
    /// `None` means the run should end: either the opinion declined, or what it
    /// named could not be resolved through this screen's catalog. A second
    /// opinion is bound by exactly the constraints Jev was, so it can widen who
    /// decides without widening what may happen.
    /// The value of a secret, from whatever this run looks secrets up in.
    fn look_up(&self, name: &Name) -> Result<SecretValue, Failure<D, J, X, C>> {
        let secrets = self
            .secrets
            .as_ref()
            .ok_or_else(|| RunError::Secret(TypingError::NoStore { name: name.clone() }))?;
        secrets
            .resolve(name)
            .map_err(|failure| RunError::Secret(TypingError::Unresolved(failure)))
    }

    /// Carry a command out, putting a secret's value in place of its
    /// reference at the last moment, and the words of an escaped literal in
    /// place of the escape.
    ///
    /// Returns what the device made of the command, and the secret typed, if
    /// one was, so what the device says about it can be redacted and checked. The command holding the value is wiped as
    /// soon as the device has it, and the device's own error is not kept:
    /// `adb` puts the text it was given in its errors.
    fn perform_typing(
        &mut self,
        command: &Command,
    ) -> Result<(Performed, TypedSecret), Failure<D, J, X, C>> {
        let words = match command {
            Command::TypeText { text, .. } | Command::Fill { text, .. } => Some(&**text),
            Command::Dialog(DialogReply::Accept { words: Some(words) }) => Some(&**words),
            _ => None,
        };
        let parsed = words.map(crate::secret::parse);
        match parsed {
            None => Ok((
                self.device.perform(command).map_err(RunError::Device)?,
                None,
            )),
            Some(Ok(Typed::Literal(literal))) => {
                let performed = if words == Some(&*literal) {
                    self.device.perform(command)
                } else {
                    self.device
                        .perform(&with_text(command, literal.as_ref().into()))
                }
                .map_err(RunError::Device)?;
                Ok((performed, None))
            }
            Some(Ok(Typed::Secret(name))) => {
                if matches!(command, Command::Dialog(_)) {
                    return Err(RunError::Secret(TypingError::NotASecretField { name }));
                }
                let value = self.look_up(&name)?;
                let filled = with_text(command, value.expose().into());
                let done = self.device.perform(&filled);
                wipe(filled);
                let Ok(performed) = done else {
                    return Err(RunError::Secret(TypingError::Device { name }));
                };
                Ok((performed, Some((name, value))))
            }
            Some(Err(bad)) => Err(RunError::Secret(TypingError::BadReference(bad))),
        }
    }

    /// Check a field a secret was typed into holds that many characters, where
    /// the screen shows it as dots, so typing that added to what was there is
    /// caught rather than submitted. A field that shows nothing to count —
    /// the helper never reads a password field — is taken as it is.
    fn verify_typed(
        &mut self,
        before: &Snapshot,
        act: &Act,
        name: &Name,
        value: &SecretValue,
    ) -> Result<(), Failure<D, J, X, C>> {
        let Act::TypeText { into, .. } = act else {
            return Ok(());
        };
        let Ok(field) = before.resolve(*into) else {
            return Ok(());
        };
        let now = self.device.observe().map_err(RunError::Device)?;
        let shown = now
            .refs()
            .find(|(_, element)| element.bounds == field.bounds)
            .and_then(|(_, element)| {
                [Some(&*element.label), element.detail.as_deref()]
                    .into_iter()
                    .flatten()
                    .find_map(dots)
            });
        match shown {
            Some(shown) if shown != value.chars() => Err(RunError::Secret(TypingError::Mismatch {
                name: name.clone(),
                typed: value.chars(),
                shown,
            })),
            _ => Ok(()),
        }
    }

    fn consult(
        &mut self,
        at: &Taken<'_>,
        because: &Indecision,
    ) -> Result<Option<Decision>, Failure<D, J, X, C>> {
        self.consult_once(at, because, 0)
    }

    fn consult_once(
        &mut self,
        at: &Taken<'_>,
        because: &Indecision,
        asked: u32,
    ) -> Result<Option<Decision>, Failure<D, J, X, C>> {
        let (goal, step, snapshot, catalog, answers, previous) = (
            at.goal,
            at.step,
            at.snapshot,
            at.catalog,
            at.answers,
            at.previous,
        );
        let lately = at.lately;
        let rows: Vec<String> = snapshot
            .refs()
            .map(|(_, element)| element.describe())
            .collect();
        let covered: Vec<usize> = snapshot
            .refs()
            .enumerate()
            .filter(|(_, (handle, _))| snapshot.tap_point(*handle).is_err())
            .map(|(number, _)| number)
            .collect();
        let says: Vec<&str> = snapshot.notices().collect();
        let unavailable: Vec<&str> = snapshot.unavailable().collect();
        let fields: Vec<String> = catalog
            .fields_offered()
            .map(|(_, at)| at.to_owned())
            .collect();
        let tabs: Vec<String> = catalog
            .tabs_offered()
            .map(|(_, text)| text.to_owned())
            .collect();
        let destinations: Vec<String> = catalog
            .destinations_offered()
            .map(|(_, url)| url.to_owned())
            .collect();

        // Sorted so the thing it was nearly beaten by comes first: that is the
        // decision actually being asked about.
        let mut alternatives: Vec<(Box<str>, f64)> = answers
            .operation
            .probabilities
            .iter()
            .map(|(name, probability)| (name.clone(), *probability))
            .collect();
        alternatives.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(core::cmp::Ordering::Equal));

        let resolution = self
            .escalation
            .consult(&Impasse {
                goal,
                step,
                because,
                leaning: answers.operation.choice,
                operation_confidence: answers.operation.confidence,
                target_confidence: answers.tap_target.as_ref().map(|chosen| chosen.confidence),
                alternatives: &alternatives,
                rows: &rows,
                covered: &covered,
                keyboard_open: snapshot.keyboard_open(),
                fields: &fields,
                tabs: &tabs,
                destinations: &destinations,
                says: &says,
                unavailable: &unavailable,
                operations: catalog.operations(),
                previous,
                lately,
            })
            .map_err(RunError::Escalation)?;

        Ok(match resolution {
            Resolution::Stop => None,
            Resolution::Choose { operation, target } => {
                match catalog.act_from(operation, target) {
                    Ok(decision) => Some(decision),
                    // Named something this screen does not offer. That is a
                    // misunderstanding about what is on screen, not a
                    // decision to stop — and whoever guessed is still there,
                    // able to guess again now that the answer has been
                    // refused. Measured: a login screen answered with "type
                    // into the password field" at the moment the app had
                    // swapped that field for "Logging in…", which ended a run
                    // one step in.
                    // Asked again with the refusal as the reason, so whoever
                    // answers is told what was wrong with the last one rather
                    // than the question they already answered.
                    Err(refused) if asked < Self::ANSWERS_HEARD => {
                        return self.consult_once(at, &refused, asked + 1);
                    }
                    Err(_) => None,
                }
            }
        })
    }

    /// Work towards `goal` until the run ends.
    ///
    /// # Errors
    /// Returns [`RunError`] when the device or the judge fails. A run that
    /// merely does not succeed — uncertain, blocked, out of steps — is an
    /// [`Ending`], not an error.
    // The loop reads as one sequence — observe, judge, guard, decide, act —
    // and splitting it further scatters an order that has to be followed.
    #[allow(clippy::too_many_lines)]
    pub fn pursue(&mut self, goal: &str) -> RunResult<D, J, X, C> {
        self.acted = 0;
        self.keys_in = 0;
        self.spent = Spent::default();
        match &self.secret_keys {
            Some(Err(bad)) => return Err(RunError::Secret(TypingError::BadReference(bad.clone()))),
            // Looked up afresh each run: a provider's value may have changed.
            Some(Ok(_)) => self.keys = Zeroizing::new(Vec::new()),
            None => {}
        }
        let mut memory = Memory::new();
        // The app the goal is about: whichever one was in front when the run
        // was given it. A run can only tell it has wandered off by comparing
        // against somewhere, and nothing else in a run names an app.
        let mut origin: Option<Box<str>> = self.app.clone();
        // Named rather than discovered: put the run where it was told to be,
        // before anything is judged about where it is.
        if let Some(app) = self.app.clone() {
            self.device
                .perform(&Command::Launch(app.clone()))
                .map_err(RunError::Device)?;
            // An app takes seconds to start, and for most of them it has
            // nothing on screen. Reading straight after the launch returns
            // the screen it was launched from; reading a moment later returns
            // an empty one. Either way the run spends its first judgement —
            // a paid one — deciding to wait, which is not a judgement.
            //
            // Measured: 983ms of empty readings followed by a whole step
            // whose only outcome was `wait`.
            self.waited_for_it_to_draw(app.as_ref())?;
        }
        let launcher = self.device.home_screen_app();
        // Whether every criterion has held on every step so far. Claims true
        // before the work began, and never false since, say nothing about it.
        let mut held_all_along = true;
        // The drop-downs this run has set. One always shows a choice, so it
        // is never empty, and what was set is told apart from a default only
        // by having set it.
        let mut chosen: Vec<Box<str>> = Vec::new();
        // What this run has typed, as it tells it: words into a field.
        let mut typed_before: Vec<String> = Vec::new();
        // One more than the budget: the last pass only looks. A run whose
        // final step did the job would otherwise report running out, which
        // reads the same as getting nowhere.
        for index in 1..=self.limit.saturating_add(1) {
            let last_look = index > self.limit;
            let mut timing = Timing::starting();
            self.outcome = None;
            self.secret_shown = None;
            let mut snapshot = self.device.observe().map_err(RunError::Device)?;
            // A sheet whose scrim renders before its contents offers exactly
            // one row, and that row is the way out of it. Acting then taps
            // the only thing there — dismissing what was just opened, which
            // must then be opened again. Measured on a source-account
            // picker, and again on a step whose only rendered control was
            // its Back button.
            //
            // So one row is looked at twice before it is believed. A screen
            // that genuinely offers one thing costs a moment; a screen still
            // arriving stops costing a wasted action.
            if snapshot.rows() == 1 {
                self.device
                    .perform(&Command::Settle)
                    .map_err(RunError::Device)?;
                snapshot = self.device.observe().map_err(RunError::Device)?;
            }
            // A keypad part way through its keys that is not on screen may be
            // between two drawings of itself, so it is looked for twice
            // before it is believed gone.
            let part_way = (1..self.keys.len()).contains(&memory.entered());
            if part_way && !shows_every_key(&snapshot, &self.keys) {
                self.device
                    .perform(&Command::Settle)
                    .map_err(RunError::Device)?;
                snapshot = self.device.observe().map_err(RunError::Device)?;
            }
            timing.read_ms = elapsed_ms(timing.began);
            if origin.is_none()
                && let Some(app) = snapshot.app()
                && launcher.as_deref() != Some(app)
            {
                origin = Some(app.into());
            }
            let mut catalog = Catalog::for_screen(&snapshot, self.device.platform())
                .returning_to(origin.as_deref())
                .navigating_to(&self.destinations);
            if self.types {
                catalog = catalog.accepting_text();
            }
            // A secret PIN is looked up once its pad is on screen and not
            // before: a provider's code may only exist by then.
            if self.keys.is_empty()
                && let Some(Ok(name)) = &self.secret_keys
                && ('0'..='9').all(|digit| {
                    catalog
                        .rows()
                        .any(|(_, text)| text.trim().chars().eq(core::iter::once(digit)))
                })
            {
                let value = self.look_up(name)?;
                self.keys = Zeroizing::new(value.expose().chars().map(String::from).collect());
            }
            let hidden = matches!(self.secret_keys, Some(Ok(_)));
            let keypad_here = !self.keys.is_empty()
                && self
                    .keys
                    .iter()
                    .all(|key| catalog.rows().any(|(_, text)| text.trim() == &**key));
            let on_pad = KeysEntered {
                entered: memory.entered(),
                of: self.keys.len(),
            };
            // A blank screen says nothing about where the keypad is, so a
            // sequence part way through keeps its count across one.
            let keypad_hidden = part_way && snapshot.is_empty();
            let left_early = part_way && !keypad_here && !keypad_hidden;
            let arrival = memory.arrive(snapshot.place(), keypad_here || keypad_hidden);
            if keypad_here {
                self.keys_in = on_pad.entered;
            }
            // While the keypad waits for more keys the goal is not met,
            // whatever is judged of the screen. Measured on a six-digit PIN
            // pad, with a claim that could be read as true while the pad was
            // open: one run ended achieved with one key in, another with
            // three. Code counts the keys, so it knows this for certain.
            let keys_due = (keypad_here && on_pad.entered < on_pad.of).then_some(on_pad);
            let keys_unfinished = left_early || keys_due.is_some();
            // Copied rather than borrowed: this step's own action joins the
            // history below, and what was shown to the judge is what the
            // escalation and the report must show too.
            let so_far = memory.lately().to_vec();
            let recent: Vec<&str> = so_far.iter().map(String::as_str).collect();
            let previous = memory.previous().map(ToOwned::to_owned);
            let sequence = sequence_on(&self.keys, memory.entered(), &catalog).map(|named| {
                if hidden {
                    // Counted, never named: the keys of a secret PIN are not
                    // the model's to know.
                    serde_json::json!({
                        "entering": "a PIN that is kept secret, so its keys are not named. \
                                     When the next key is due, tap any key of the pad: \
                                     the run presses the right one itself",
                        "entered_so_far": memory.entered(),
                        "keys_left": self.keys.len().saturating_sub(memory.entered()),
                    })
                } else {
                    named
                }
            });
            let fields: Vec<(ElementRef, &Element)> = snapshot
                .refs()
                .filter(|(_, element)| element.editable)
                .collect();
            let is_empty = |element: &Element| {
                matches!(element.detail.as_deref(), Some("empty" | REQUIRED_EMPTY))
            };
            let field_elements: Vec<&Element> =
                fields.iter().map(|(_, element)| *element).collect();
            let has_words = |element: &Element| {
                crate::desk::key_for(
                    self.supplied.iter().map(|name| &**name),
                    element,
                    &field_elements,
                )
                .is_some()
            };
            let empty_fields: Vec<&str> = fields
                .iter()
                .filter(|(_, element)| is_empty(element))
                .map(|(_, element)| &*element.label)
                .collect();
            let words_ready_for: Vec<&str> = fields
                .iter()
                .filter(|(_, element)| has_words(element))
                .map(|(_, element)| &*element.label)
                .collect();
            // The fields waiting for the words the run has for them: empty
            // ones, and drop-downs the run has not yet set. A drop-down always
            // shows a choice, so "empty" never described one, and a form went
            // with its default although its words were given. With exactly
            // one, an unsure step fills it in rather than asking about it.
            let unset = |handle: ElementRef, element: &Element| {
                snapshot.is_field_only(handle).unwrap_or(false) && !chosen.contains(&element.label)
            };
            let fillable: Vec<ElementRef> = fields
                .iter()
                .filter(|(handle, element)| {
                    (is_empty(element) || unset(*handle, element)) && has_words(element)
                })
                .map(|(handle, _)| *handle)
                .collect();
            let fill_in = (self.types && fillable.len() == 1).then(|| fillable[0]);
            let mut questions = StepQuestions::planned(goal, &self.plan, &catalog, &self.criteria);
            if sequence.is_some() && !hidden {
                questions = questions.pointing_at_next_key();
            }

            let judging = std::time::Instant::now();
            let answers = self
                .judge
                .evaluate(
                    describe(
                        &catalog,
                        self.device.platform(),
                        &Standing {
                            previous: previous.as_deref(),
                            app: snapshot.app(),
                            origin: origin.as_deref(),
                            keyboard_open: snapshot.keyboard_open(),
                            says: &snapshot.notices().collect::<Vec<_>>(),
                            unavailable: &snapshot.unavailable().collect::<Vec<_>>(),
                            seen_before: arrival.seen_before,
                            repeating: arrival.repeating,
                            lately: &recent,
                            sequence: sequence.as_ref(),
                            empty_fields: &empty_fields,
                            words_ready_for: &words_ready_for,
                            url: snapshot.url(),
                            dialog: snapshot.dialog(),
                        },
                    ),
                    &questions,
                )
                .map_err(RunError::Judge);
            timing.judged_ms = elapsed_ms(judging);
            let mut answers = answers?;
            discount_typed(&mut answers, &self.criteria, &snapshot);
            if answers.unmet(&self.criteria, self.certainty).is_some() {
                held_all_along = false;
            }
            self.spent.steps = index;
            self.spent.unmet = answers
                .failing(&self.criteria, self.certainty)
                .into_iter()
                .map(Box::from)
                .collect();
            let told = Told {
                index,
                snapshot: &snapshot,
                answers: &answers,
                repeating: arrival.repeating,
            };

            // What acting here would cost is judged of the screen, not of the
            // gesture: tapping Confirm Transfer is an ordinary tap that sends
            // the money, and tapping Proceed on "you've made a similar
            // transaction" overrides a warning meant for a person.
            let screened = |answer: Option<crate::judgment::Likelihood>| {
                answer.is_some_and(|likely| likely.noul > Self::SCREENED)
            };
            let floors = if screened(answers.commits) {
                self.floors.committing()
            } else {
                self.floors
            };
            let mut decided = catalog.resolve(&answers, &floors);
            if screened(answers.warns) && decided.as_ref().is_ok_and(goes_on) {
                decided = Err(Indecision::Warned);
            }
            // A plan whose every step is done leaves nothing to act for, so
            // acting on is asked about. Measured: told to accept one item,
            // reject another and leave a third alone, a run did the two and
            // then pressed Accept on the third.
            if answers
                .plan_done
                .is_some_and(|done| done.noul > self.certainty)
                && decided.as_ref().is_ok_and(goes_on)
            {
                decided = Err(Indecision::PlanDone);
            }
            // A tap on a field waiting for words the run has is how the model
            // says "this one": a tap alone focuses it and changes nothing to
            // see, so it was tapped again and again. Measured on a form with
            // words for each of its three fields: three taps on the first,
            // then a question, for every field in turn.
            if self.types
                && let Ok(Decision::Ready(Act::Tap(row))) = decided
                && fillable.contains(&row)
            {
                decided = Ok(Decision::NeedsText { into: row });
            }
            if let Ok(decision) = &decided
                && let Some((row, item)) = self.avoided(decision, &snapshot)
            {
                decided = Err(Indecision::Avoided { row, item });
            }
            // Getting nowhere is an impasse like any other: asked about when
            // there is someone to ask, and the end of the run when there is
            // not. Measured: a run chose a line of Google's AI Overview that
            // is not a link at 0.93, again and again, and ended for going in
            // circles when a second opinion could have picked a real result.
            //
            // A confident verdict still stands, unless it is one that will be
            // refused for the keys still due; anything else from a run that
            // is getting nowhere goes to the second opinion.
            if let Some(repeated) = arrival.stuck
                && !matches!(decided, Ok(Decision::Ready(Act::Finish(outcome)))
                    if outcome != Outcome::Achieved || keys_due.is_none())
            {
                decided = Err(Indecision::NoProgress { repeated });
            }
            // A keypad gone before its last key took fewer keys than it was
            // to be given, or was left or closed. Which of those it was, and
            // what it means for the goal, the next screen cannot say.
            if left_early {
                decided = Err(Indecision::KeysUnfinished {
                    entered: on_pad.entered,
                    of: on_pad.of,
                });
            }

            // A screen with nothing on it is not evidence. Mid-transition the
            // hierarchy comes back empty, every question is then answered from
            // nothing, and a confident yes is a judgement about an empty room.
            // A screen that says something is not empty, though it offers
            // nothing to press: an order confirmation, or a "you can close
            // this tab" page, is where many runs end. Measured: on such a
            // page Finish was chosen at 1.00 four times, each refused as an
            // empty screen, and the run ran out of steps.
            let blind = snapshot.is_empty() && snapshot.notices().next().is_none();

            let reached = answers.goal_met.progress();

            if !blind
                && !keys_unfinished
                && reached == Progress::Achieved
                && answers.unmet(&self.criteria, self.certainty).is_none()
            {
                self.report(&told, &timing, None, false);
                return Ok(Ending::Finished(Outcome::Achieved));
            }
            // An acceptance criterion is the caller's own definition of done,
            // and a progress score is the model's guess at it. Until this, the
            // criteria could only veto a success, never declare one — so a run
            // standing on a finished screen the model under-rated carried on,
            // off that screen and back through the flow it had just completed.
            //
            // Measured driving a bank transfer: the receipt was on screen,
            // `goal_met` said "under way", and the run pressed Back and began
            // a second transfer. The criteria were answered on that very step
            // and nothing looked at them.
            //
            // Every criterion, or none of it counts: a run asked for two
            // things and shown one of them is not finished. With no criteria
            // given there is nothing to be satisfied by, and the progress
            // score above remains the only word on it.
            //
            // A plan says there is work to do, so with one, criteria that hold
            // before the run has done anything are not that work done, and
            // nor are criteria that have held on every step since: they were
            // true before the work began. Measured on a page that was already
            // "People on INC-0011": one action, and the run ended achieved
            // having done nothing.
            // Measured on GitHub: "the star button reads Star" held on the
            // unstarred repository, and a run told to star it and then unstar
            // it ended achieved without touching it. Without a plan, a screen
            // that already satisfies the criteria is where the run should
            // stop, as for "make sure Wi-Fi is on".
            if !blind
                && !keys_unfinished
                && !self.criteria.is_empty()
                && (self.plan.is_empty() || (self.acted > 0 && !held_all_along))
                && answers.unmet(&self.criteria, self.certainty).is_none()
            {
                self.report(&told, &timing, None, false);
                return Ok(Ending::Finished(Outcome::Achieved));
            }

            // An error screen ends the run, unless it is what the run was
            // sent for, which the checks above have already said, or it
            // offers what the plan says to do next. Measured: a run told to
            // report what an OAuth error page said ended ErrorScreen with the
            // goal met and its claim true, and an app that answers a refused
            // form with the form again and "Send it again" could not be
            // driven at all.
            if answers.is_error_screen.noul > self.certainty
                && (self.plan.is_empty() || !decided.as_ref().is_ok_and(goes_on))
            {
                self.report(&told, &timing, None, false);
                return Ok(Ending::ErrorScreen);
            }
            if !blind
                && !keys_unfinished
                && reached == Progress::Achieved
                && let Some(unmet) = answers.unmet(&self.criteria, self.certainty)
            {
                // Reached something that passes for the goal without being it.
                memory.end(Ended::Unmet(&format!("{unmet:?}")));
                self.spent.verdicts_refused += 1;
                // Reported like any other step, so the transcript has every
                // step's number and shows why the run carried on.
                self.report(&told, &timing, None, false);
                continue;
            }
            // The budget is spent: judge the screen the last step left, and
            // act on nothing. Declaring the goal met is held to the same floor
            // and the same checks as on any other step.
            if last_look {
                let achieved =
                    matches!(decided, Ok(Decision::Ready(Act::Finish(Outcome::Achieved))))
                        && self
                            .refuse_verdict(Outcome::Achieved, blind, keys_due, &answers)
                            .is_none();
                self.report(&told, &timing, None, false);
                return Ok(if achieved {
                    Ending::Finished(Outcome::Achieved)
                } else {
                    Ending::OutOfSteps { limit: self.limit }
                });
            }

            // Before asking about what may be the old screen, after an act that
            // seemed to change nothing, look again once, as patiently as a
            // second try of the act would.
            let arrived_late = matches!(decided, Err(Indecision::TooUncertain { .. }))
                && memory.look_again()
                && self.settled_on_a_new_screen(snapshot.fingerprint(), memory.patience())?;
            if arrived_late {
                memory.end(Ended::ArrivedLate);
                self.spent.waits += 1;
                self.report(&told, &timing, Some(&Act::Wait), false);
                continue;
            }
            let decision = match decided {
                Ok(decision) => decision,
                // A screen on its way from one thing to the next is read as it
                // passes — Confirm Transfer gone from the summary and the PIN
                // pad not yet drawn — and nothing about it can be judged. Having
                // just seen the screen move, look again once before asking.
                Err(Indecision::TooUncertain { .. }) if arrival.had_just_moved => {
                    self.device
                        .perform(&Command::Settle)
                        .map_err(RunError::Device)?;
                    memory.end(Ended::LookedAgain);
                    self.spent.waits += 1;
                    self.report(&told, &timing, Some(&Act::Wait), false);
                    continue;
                }
                // Unsure, with exactly one empty field it has the words for:
                // filling it in is harmless and is what the words were given
                // for, where asking costs a person's time.
                Err(Indecision::TooUncertain { .. }) if let Some(into) = fill_in => {
                    Decision::NeedsText { into }
                }
                Err(because) => {
                    let taken = Taken {
                        goal,
                        step: index,
                        snapshot: &snapshot,
                        catalog: &catalog,
                        answers: &answers,
                        previous: previous.as_deref(),
                        lately: &recent,
                    };
                    let asking = std::time::Instant::now();
                    let answered = self.consult(&taken, &because);
                    timing.waited_since(asking);
                    if let Some(decision) = answered? {
                        decision
                    } else {
                        self.report(&told, &timing, None, false);
                        return Ok(Ending::Uncertain { because });
                    }
                }
            };

            // Jev chose whether and where to type; it cannot choose what, so
            // the words are asked for here, once a field is settled on.
            let act = match decision {
                Decision::Ready(act) => act,
                Decision::NeedsText { into } => {
                    let rows: Vec<String> = snapshot
                        .refs()
                        .map(|(_, element)| element.describe())
                        .collect();
                    let field = snapshot
                        .resolve(into)
                        .map_err(|stale| RunError::Unreachable(TapError::Stale(stale)))?;
                    let offered: Vec<String> = catalog
                        .fields_offered()
                        .map(|(_, text)| text.to_owned())
                        .collect();
                    let asking = std::time::Instant::now();
                    let text = self
                        .composer
                        .compose(&Writing {
                            goal,
                            step: index,
                            field,
                            fields: &field_elements,
                            rows: &rows,
                            previous: previous.as_deref(),
                            number: catalog.field_number(into),
                            offered: &offered,
                        })
                        .map_err(RunError::Composition);
                    timing.waited_since(asking);
                    let text = text?;
                    // A password once landed in a "First name" field. A
                    // secret goes only where the screen says a password, a
                    // PIN or a one-time code goes; anywhere else is a
                    // question for whoever is there, and the end of the run
                    // when nobody chooses something else.
                    match crate::secret::reference(&text) {
                        Some(name) if !snapshot.is_protected(into).unwrap_or(false) => {
                            let because = Indecision::NotASecretField {
                                reference: name.shown().into(),
                                field: field.describe().into(),
                            };
                            let taken = Taken {
                                goal,
                                step: index,
                                snapshot: &snapshot,
                                catalog: &catalog,
                                answers: &answers,
                                previous: previous.as_deref(),
                                lately: &recent,
                            };
                            let asking = std::time::Instant::now();
                            let answered = self.consult(&taken, &because);
                            timing.waited_since(asking);
                            if let Some(Decision::Ready(act)) = answered? {
                                act
                            } else {
                                self.report(&told, &timing, None, false);
                                return Ok(Ending::Uncertain { because });
                            }
                        }
                        _ => Act::TypeText { into, text },
                    }
                }
                // The same handover as a field, with the prompt's own question
                // standing where a field's name would: whoever writes the
                // words, or looks them up by key, sees what is being asked.
                Decision::NeedsPromptText => {
                    let rows: Vec<String> = snapshot
                        .refs()
                        .map(|(_, element)| element.describe())
                        .collect();
                    let question = snapshot.dialog().map_or("", |open| &*open.message);
                    let asked = Element {
                        label: question.into(),
                        detail: None,
                        editable: true,
                        bounds: Bounds::from_origin_size(0, 0, 0, 0),
                    };
                    let asking = std::time::Instant::now();
                    let words = self
                        .composer
                        .compose(&Writing {
                            goal,
                            step: index,
                            field: &asked,
                            fields: &[],
                            rows: &rows,
                            previous: previous.as_deref(),
                            number: None,
                            offered: &[],
                        })
                        .map_err(RunError::Composition);
                    timing.waited_since(asking);
                    let words = words?;
                    // A page's prompt is never a password field.
                    if let Some(name) = crate::secret::reference(&words) {
                        self.report(&told, &timing, None, false);
                        return Ok(Ending::Uncertain {
                            because: Indecision::NotASecretField {
                                reference: name.shown().into(),
                                field: "the page's prompt".into(),
                            },
                        });
                    }
                    Act::Dialog(DialogReply::Accept { words: Some(words) })
                }
            };

            // A plan is steps to do once. The same words typed into the same
            // field a second time is the plan started over on the page its
            // last step led to, with its submit next. Measured: a task added,
            // then typed and sent again on the empty form the page showed.
            let act = if !self.plan.is_empty()
                && matches!(act, Act::TypeText { .. })
                && typed_before.contains(&recount(&act, &snapshot))
            {
                let because = Indecision::Again {
                    did: recount(&act, &snapshot).into(),
                };
                let taken = Taken {
                    goal,
                    step: index,
                    snapshot: &snapshot,
                    catalog: &catalog,
                    answers: &answers,
                    previous: previous.as_deref(),
                    lately: &recent,
                };
                let asking = std::time::Instant::now();
                let answered = self.consult(&taken, &because);
                timing.waited_since(asking);
                if let Some(Decision::Ready(instead)) = answered? {
                    instead
                } else {
                    self.report(&told, &timing, None, false);
                    return Ok(Ending::Uncertain { because });
                }
            } else {
                act
            };

            // A verdict ends the run. It resolves to no command, so without
            // this the loop carries on driving a screen it has just declared
            // finished — and the goal-met guard hides that whenever the two
            // happen to agree.
            if let Act::Finish(outcome) = act {
                // Reported here rather than with the acting steps below: a
                // verdict touches nothing, so there is no settle to wait for
                // and nothing to be learned by reporting it later.
                self.report(&told, &timing, Some(&act), true);
                match self.refuse_verdict(outcome, blind, keys_due, &answers) {
                    Some(reason) => {
                        memory.end(Ended::VerdictRefused(&reason));
                        self.spent.verdicts_refused += 1;
                        continue;
                    }
                    None => return Ok(Ending::Finished(outcome)),
                }
            }

            // On the pad of a secret PIN the model says when a key is due,
            // by tapping any key of it, and code says which: the right key
            // is pressed, and spoken of only as the next one of the secret.
            let act = match (act, &self.secret_keys) {
                (Act::Tap(row), Some(Ok(name))) if keypad_here => {
                    let on_pad = snapshot
                        .resolve(row)
                        .is_ok_and(|pressed| is_digit_key(&pressed.label));
                    let target =
                        self.keys
                            .get(memory.entered())
                            .filter(|_| on_pad)
                            .and_then(|next| {
                                snapshot
                                    .refs()
                                    .find(|(handle, element)| {
                                        element.label.trim() == next.as_str()
                                            && snapshot.tap_point(*handle).is_ok()
                                    })
                                    .map(|(handle, _)| handle)
                            });
                    match target {
                        Some(key) => {
                            self.secret_shown = Some(format!(
                                "Pressed key {} of {} of {}",
                                memory.entered() + 1,
                                self.keys.len(),
                                name.shown()
                            ));
                            Act::Tap(key)
                        }
                        None => Act::Tap(row),
                    }
                }
                (act, _) => act,
            };

            // Reached before anything is remembered: a covered row sends the
            // step to a second opinion, which is shown the history as it stood
            // and may answer with a different act. What the run remembers
            // doing is what it did, not what it first chose.
            let (resolved, act) = self.reach(
                act,
                &taken_at(
                    goal,
                    index,
                    &snapshot,
                    &catalog,
                    &answers,
                    previous.as_deref(),
                    &recent,
                ),
                memory.may_scroll(),
            )?;
            let did = self
                .secret_shown
                .clone()
                .unwrap_or_else(|| recount(&act, &snapshot));
            if matches!(&act, Act::TypeText { text, .. } if crate::secret::reference(text).is_some())
            {
                self.secret_shown = Some(did.clone());
            }
            let refused = match resolved {
                Reached::Command(command) => {
                    let acting = std::time::Instant::now();
                    // The same act from the same screen is waited out rather
                    // than sent again.
                    if memory.would_repeat(&did) {
                        self.device
                            .perform(&Command::Settle)
                            .map_err(RunError::Device)?;
                        timing.settled_ms = elapsed_ms(acting);
                        memory.end(Ended::WaitedInstead { did: &did });
                        self.spent.waits += 1;
                        self.report(&told, &timing, Some(&act), false);
                        continue;
                    }
                    // Closing a keyboard that has already closed is going
                    // back. The catalog offered it from the screen as it was
                    // when this step began, and a keyboard dismissed by the
                    // step before may be gone by now — so the gesture would
                    // land as navigation and take the run off the form it is
                    // filling. Measured: two such steps in a row returned a
                    // transfer to the dashboard.
                    if matches!(act, Act::CloseKeyboard)
                        && !self
                            .device
                            .observe()
                            .map_err(RunError::Device)?
                            .keyboard_open()
                    {
                        memory.end(Ended::KeyboardAway { did: &did });
                        self.report(&told, &timing, Some(&act), false);
                        continue;
                    }
                    let (performed, typed) = self.perform_typing(&command)?;
                    if matches!(act, Act::Wait) {
                        self.spent.waits += 1;
                    }
                    // A command the device refused was never made, so it is
                    // not an action taken.
                    let refused = !performed.was_made();
                    if !refused {
                        self.acted = self.acted.saturating_add(1);
                    }
                    let key = match &act {
                        Act::Tap(row) => snapshot.resolve(*row).map_or(Key::Other, |pressed| {
                            if self
                                .keys
                                .get(memory.entered())
                                .is_some_and(|key| pressed.label.trim() == &**key)
                            {
                                Key::Next
                            } else if deletes(&pressed.label) {
                                Key::Delete
                            } else {
                                Key::Other
                            }
                        }),
                        _ => Key::Other,
                    };
                    // An action and its effect are not the same instant. Read
                    // straight after acting and the screen is still the one
                    // acted on, so the next judgement is made about the past —
                    // and the same action gets chosen again against what looks
                    // like an unchanged screen. Wait for it to move instead of
                    // for a fixed time, so a quick transition costs a moment
                    // and a slow one is still waited out.
                    // Patience grows with each act that changed nothing.
                    let moved =
                        self.settled_on_a_new_screen(snapshot.fingerprint(), memory.patience())?;
                    timing.settled_ms = elapsed_ms(acting);
                    // What the device saw the command do, which the screen
                    // alone cannot say: a tap refused because a banner sat
                    // over its target leaves the page as it was, exactly as a
                    // tap that worked on nothing does.
                    self.outcome = performed.said().map(Box::from);
                    if let Some((name, value)) = &typed {
                        // A field that is not a password field reads back what
                        // it holds, and the device repeats it.
                        self.outcome = self
                            .outcome
                            .take()
                            .map(|said| crate::secret::redact(&said, value, name).into());
                        self.verify_typed(&snapshot, &act, name, value)?;
                    }
                    drop(typed);
                    // A press that changed nothing while a field the page
                    // requires is empty was most likely blocked by the
                    // browser's own check, which shows nothing a read can
                    // see. Measured: Reassign pressed four times with the Why
                    // beside it empty.
                    if !moved && !refused && self.outcome.is_none() && matches!(act, Act::Tap(_)) {
                        let left: Vec<&str> = snapshot
                            .refs()
                            .filter(|(_, element)| {
                                element.editable
                                    && element.detail.as_deref() == Some(REQUIRED_EMPTY)
                            })
                            .map(|(_, element)| &*element.label)
                            .collect();
                        if !left.is_empty() {
                            let verb = if left.len() == 1 { "is" } else { "are" };
                            self.outcome = Some(
                                format!("{} {verb} required and still empty", left.join(", "))
                                    .into(),
                            );
                        }
                    }
                    if !refused && matches!(act, Act::TypeText { .. }) {
                        typed_before.push(did.clone());
                    }
                    if !refused
                        && let Act::TypeText { into, .. } = &act
                        && snapshot.is_field_only(*into).unwrap_or(false)
                        && let Ok(field) = snapshot.resolve(*into)
                    {
                        chosen.push(field.label.clone());
                    }
                    memory.end(Ended::Acted {
                        did: &did,
                        refused,
                        moved,
                        said: self.outcome.as_deref(),
                        key,
                    });
                    if keypad_here {
                        self.keys_in = memory.entered();
                    }
                    refused
                }
                Reached::Nothing => {
                    memory.end(Ended::NoCommand { did: &did });
                    false
                }
                Reached::Unreachable => {
                    self.report(&told, &timing, None, false);
                    return Ok(Ending::Uncertain {
                        because: Indecision::Covered,
                    });
                }
            };

            // Reported once the act has been carried out and the screen has
            // settled, so the step's own cost includes both. A step resolved
            // by an escalation is logged with what was actually sent to the
            // device rather than with the refusal that preceded it.
            self.report(&told, &timing, Some(&act), !refused);
        }
        Ok(Ending::OutOfSteps { limit: self.limit })
    }
}

/// How a field the page requires reads while it is empty.
const REQUIRED_EMPTY: &str = "empty, required";

/// Take back a yes to any claim whose quoted words are on screen only as
/// what a field holds.
///
/// Words in a field are what was typed there, by the run as often as not,
/// and not the page showing them. Measured on a form that adds a task: the
/// claim `The page shows "QA-136 net"` was judged true as soon as the title
/// field held those words, and the run ended achieved with nothing
/// submitted. Only quoted words can be checked by code; the rest is the
/// judge's.
fn discount_typed(answers: &mut StepAnswers, criteria: &[Criterion], snapshot: &Snapshot) {
    let held: Vec<String> = snapshot
        .refs()
        .filter(|(_, element)| element.editable)
        .filter_map(|(_, element)| element.detail.as_deref())
        .map(str::to_lowercase)
        .collect();
    if held.is_empty() {
        return;
    }
    let shown: Vec<String> = snapshot
        .refs()
        .map(|(_, element)| {
            if element.editable {
                element.label.to_lowercase()
            } else {
                element.describe().to_lowercase()
            }
        })
        .chain(snapshot.notices().map(str::to_lowercase))
        .chain(snapshot.unavailable().map(str::to_lowercase))
        .collect();
    for (index, criterion) in criteria.iter().enumerate() {
        let typed_only = quoted(criterion.claim()).iter().any(|words| {
            let words = words.to_lowercase();
            held.iter().any(|value| value.contains(&words))
                && !shown.iter().any(|text| text.contains(&words))
        });
        if typed_only
            && let Some(answer) = answers.checks.get_mut(format!("check_{index}").as_str())
        {
            answer.noul = 0.0;
        }
    }
}

/// The words a claim quotes, in straight or curly double quotes.
fn quoted(claim: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = claim;
    while let Some(open) = rest.find(['"', '\u{201c}']) {
        let after = &rest[open..];
        let quote = after.chars().next().unwrap_or('"');
        let close = if quote == '"' { '"' } else { '\u{201d}' };
        let inner = &after[quote.len_utf8()..];
        let Some(end) = inner.find(close) else { break };
        let words = inner[..end].trim();
        if !words.is_empty() {
            found.push(words);
        }
        rest = &inner[end + close.len_utf8()..];
    }
    found
}

/// The state a step is judged against.
///
/// Only semantics: the rows as a person would read them, which platform this
/// is, and what the previous step did. No coordinates, because a model that
/// cannot see one cannot invent one.
///
/// The previous action matters more than it looks. Without it, the judgment
/// "is the goal met?" is made by something with no memory: it cannot tell a
/// screen it has just reached from one it has been stuck on for five turns,
/// nor whether its last action changed anything at all.
struct Standing<'s> {
    /// What the previous step did, if there was one.
    previous: Option<&'s str>,
    /// Which application this screen belongs to.
    app: Option<&'s str>,
    /// The application the goal is about, when it is a different one.
    origin: Option<&'s str>,
    /// Whether the soft keyboard is covering part of the screen.
    keyboard_open: bool,
    /// What the screen says, beyond what it offers to act on.
    says: &'s [&'s str],
    /// Controls the screen shows and will not let anything act on.
    unavailable: &'s [&'s str],
    /// How many steps ago this screen was last judged, if it was.
    seen_before: Option<u32>,
    /// How many times in a row the same action has already been taken.
    repeating: Option<u32>,
    /// What the run has done lately, oldest first.
    lately: &'s [&'s str],
    /// The keys still to press, when this screen is the keypad for them.
    sequence: Option<&'s serde_json::Value>,
    /// Fields that hold nothing, by name.
    empty_fields: &'s [&'s str],
    /// Fields the caller supplied words for, by name.
    words_ready_for: &'s [&'s str],
    /// Where a browser is, when the screen is a page.
    url: Option<&'s str>,
    /// The dialog open over the page, if there is one.
    dialog: Option<&'s Dialog>,
}

fn describe(
    catalog: &Catalog,
    platform: &dyn Platform,
    where_it_stands: &Standing<'_>,
) -> serde_json::Value {
    let &Standing {
        previous,
        app,
        origin,
        keyboard_open,
        says,
        unavailable,
        seen_before,
        repeating,
        lately,
        sequence,
        empty_fields,
        words_ready_for,
        url,
        dialog,
    } = where_it_stands;
    // Rows are keyed the way the Choice offers them, so its options can be
    // bare keys and the text travels once rather than twice.
    let keyed = |pairs: &mut dyn Iterator<Item = (crate::judgment::OptionId, &str)>| {
        pairs
            .map(|(id, text)| (id.to_string(), serde_json::Value::from(text)))
            .collect::<serde_json::Map<_, _>>()
    };
    let mut state = serde_json::json!({
        "platform": platform.name(),
        "previous_action": previous,
        // The keyboard covers the bottom of the screen, and what it covers is
        // usually the button that commits the form being typed into. Those
        // rows are absent from the catalog rather than marked unavailable, so
        // without this the screen looks like one that simply has no way on.
        "keyboard_open": keyboard_open,
        "rows": keyed(&mut catalog.rows()),
    });
    if keyboard_open {
        // Said, not left to be inferred: told only that a keyboard was up,
        // Jev put 0.42 on putting it away with the form's Continue behind it,
        // and 0.92 once told what a keyboard covers.
        state["keyboard_covers"] =
            "the bottom half of the screen, where a form's Continue button usually is".into();
    }
    if let Some(app) = app {
        state["app"] = app.into();
        // Said only when it differs. On the app the goal is about, repeating
        // the name twice invites the model to reason about a discrepancy that
        // is not there; the absence is the signal that nothing is wrong.
        if origin.is_some_and(|origin| origin != app) {
            state["started_in"] = origin.into();
        }
    }
    if !lately.is_empty() {
        // Oldest first, so the run of them reads as a sequence rather than
        // needing to be reversed to be understood.
        state["recent_actions"] = lately.into();
    }
    if let Some(times) = repeating {
        // Said before the action is chosen, so the choice can be a different
        // one. A button pressed while a form is still validating is ignored,
        // and a button pressed once the form is ready is not — so doing it
        // again is sometimes right and is never right without noticing.
        state["repeating"] = times.into();
    }
    if let Some(ago) = seen_before {
        // How many steps back, rather than a bare flag: a screen returned to
        // after two steps is a loop, and one returned to after ten is a form
        // that was worked through and come back to.
        state["seen_before"] = ago.into();
    }
    if !unavailable.is_empty() {
        // Named apart from the rows and from the words. A greyed-out commit
        // button is not something the screen says, it is the way on waiting
        // for something — and a screen that appears to have no way on is one
        // a run starts trying to leave.
        state["unavailable"] = unavailable.into();
    }
    // An ellipsis is how an app says it is still at work — "Logging in...",
    // "Processing…" — and left among the other words it is read past: with
    // "Logging in..." only among the unavailable controls, Jev submitted the
    // login again at 0.72. Said as the app still working, it waited at 0.85.
    if let Some(busy) = says
        .iter()
        .chain(unavailable)
        .find(|text| text.trim_end().ends_with("...") || text.trim_end().ends_with('…'))
    {
        state["in_progress"] =
            format!("The app is still working on the previous action: {busy}").into();
    }
    // Said only of a page, so a phone's state is the one it always was.
    if let Some(url) = url {
        state["url"] = url.into();
    }
    if let Some(open) = dialog {
        // Under a dialog the page cannot be touched, and what is being asked
        // is the whole decision: said as its own fact, not left among the
        // words the page happens to show.
        state["dialog"] = serde_json::json!({
            "kind": open.kind,
            "message": open.message,
            "default_text": open.default_prompt,
        });
    }
    if !says.is_empty() {
        // Apart from the rows, and unkeyed: none of it can be chosen, and a
        // key is an invitation to try. It is here to be read, not picked.
        state["screen_says"] = says.into();
    }
    let fields = keyed(&mut catalog.fields_offered());
    if !fields.is_empty() {
        state["fields"] = serde_json::Value::Object(fields);
    }
    if let Some(sequence) = sequence {
        state["sequence"] = sequence.clone();
    }
    // Named apart from the rows: a password field reads the same empty or
    // full, and a history saying it was typed is believed over a screen that
    // does not say otherwise. On a login form that had reset itself, retyping
    // read 0.00; told these two, 0.47 to 0.54.
    if !empty_fields.is_empty() {
        state["empty_fields"] = empty_fields.into();
    }
    if !words_ready_for.is_empty() {
        state["words_ready_for"] = words_ready_for.into();
    }
    state
}

/// The keys still to press, when every one of them is a row on this screen.
///
/// Named by the key's label, the way the pad shows it, and only where they can
/// be pressed: a screen without the keys has nothing to press them on.
fn sequence_on(keys: &[String], entered: usize, catalog: &Catalog) -> Option<serde_json::Value> {
    let next = keys.get(entered)?;
    let on_screen = |key: &str| catalog.rows().any(|(_, text)| text.trim() == key);
    keys.iter().all(|key| on_screen(key)).then(|| {
        serde_json::json!({
            "keys_to_enter": keys,
            "entered_so_far": entered,
            "next_key": next,
        })
    })
}

/// Whether a screen has a row for every key of a sequence.
fn shows_every_key(snapshot: &Snapshot, keys: &[String]) -> bool {
    keys.iter().all(|key| {
        snapshot
            .refs()
            .any(|(_, element)| element.describe().trim() == key)
    })
}

/// Whether a row is a keypad's delete key.
fn deletes(label: &str) -> bool {
    matches!(
        label.trim().to_lowercase().as_str(),
        "del" | "delete" | "backspace" | "⌫" | "clear"
    )
}

/// What a step's report says of the step itself: which one it was, the
/// screen it read, what was judged of that screen, and how many times in a
/// row the same thing had already been done.
#[derive(Clone, Copy)]
struct Told<'s> {
    index: u32,
    snapshot: &'s Snapshot,
    answers: &'s StepAnswers,
    repeating: Option<u32>,
}

/// Where a step's time is going, kept as the step goes.
///
/// The `_ms` on every field is the unit and is kept: these are handed
/// straight to [`StepReport`], whose fields are public and where a bare
/// `read` would not say what it counts.
#[allow(clippy::struct_field_names)]
struct Timing {
    /// When the step began, which the step's own cost is measured from.
    began: std::time::Instant,
    read_ms: u64,
    judged_ms: u64,
    /// Time this step spent on somebody else, accumulated as it is asked for.
    waited_ms: u64,
    /// Zero until the act, since a step that touches nothing settles nothing.
    settled_ms: u64,
}

impl Timing {
    fn starting() -> Self {
        Self {
            began: std::time::Instant::now(),
            read_ms: 0,
            judged_ms: 0,
            waited_ms: 0,
            settled_ms: 0,
        }
    }

    /// Count the time since `asking` as spent waiting on somebody else.
    fn waited_since(&mut self, asking: std::time::Instant) {
        self.waited_ms = self.waited_ms.saturating_add(elapsed_ms(asking));
    }
}

/// Milliseconds since an instant, saturated rather than wrapped.
fn elapsed_ms(since: std::time::Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Describe an action the way the next step should hear about it.
/// Whether a decision goes on past the screen rather than backing away from
/// it or waiting on it.
fn goes_on(decision: &Decision) -> bool {
    match decision {
        Decision::Ready(act) => !matches!(
            act,
            Act::System(SystemAct::Back)
                | Act::CloseKeyboard
                | Act::Wait
                | Act::Scroll(_)
                | Act::Finish(_)
        ),
        _ => true,
    }
}

/// The row an act is aimed at, for an act aimed at one.
const fn target_of(act: &Act) -> Option<ElementRef> {
    match act {
        Act::Tap(row)
        | Act::DoubleTap(row)
        | Act::LongPress(row)
        | Act::Peek(row)
        | Act::SwipeElement { target: row, .. }
        | Act::TypeText { into: row, .. } => Some(*row),
        _ => None,
    }
}

/// Which way to scroll to bring a covered row into reach, if scrolling can.
///
/// Only when the row lies wholly past every row that can be reached, leaving
/// out whatever shares its band. A row among reachable ones, under something drawn on
/// top of them, is under a dialog or a sheet, and no scroll uncovers it.
fn past_the_fold(snapshot: &Snapshot, row: ElementRef) -> Option<Direction> {
    let target = snapshot.resolve(row).ok()?.bounds;
    let reachable: Vec<_> = snapshot
        .refs()
        // Whatever shares the row's band is either beside it or on top of it,
        // and says nothing about which way the rest of the page lies.
        .filter(|(_, element)| {
            element.bounds.bottom <= target.top || element.bounds.top >= target.bottom
        })
        .filter(|(other, _)| snapshot.tap_point(*other).is_ok())
        .map(|(_, element)| element.bounds)
        .collect();
    let lowest = reachable.iter().map(|bounds| bounds.bottom).max()?;
    let highest = reachable.iter().map(|bounds| bounds.top).min()?;
    if target.top >= lowest {
        Some(Direction::Down)
    } else if target.bottom <= highest {
        Some(Direction::Up)
    } else {
        None
    }
}

/// A secret just typed, with its value, for what is said about it after.
type TypedSecret = Option<(Name, SecretValue)>;

/// Whether a row is one key of a digit pad.
fn is_digit_key(label: &str) -> bool {
    let mut chars = label.trim().chars();
    chars.next().is_some_and(|c| c.is_ascii_digit()) && chars.next().is_none()
}

/// How many characters a field shows, when it shows them only as dots.
fn dots(text: &str) -> Option<usize> {
    let text = text.trim();
    (!text.is_empty()
        && text
            .chars()
            .all(|c| matches!(c, '\u{2022}' | '\u{25cf}' | '\u{2219}' | '\u{00b7}' | '*')))
    .then(|| text.chars().count())
}

/// The same command with other words in it.
fn with_text(command: &Command, text: Box<str>) -> Command {
    match command {
        Command::TypeText { at, .. } => Command::TypeText { at: *at, text },
        Command::Fill { at, node, .. } => Command::Fill {
            at: *at,
            node: node.clone(),
            text,
        },
        Command::Dialog(DialogReply::Accept { .. }) => {
            Command::Dialog(DialogReply::Accept { words: Some(text) })
        }
        other => other.clone(),
    }
}

/// Zero the words of a command that carried a secret's value.
fn wipe(command: Command) {
    if let Command::TypeText { text, .. } | Command::Fill { text, .. } = command {
        String::from(text).zeroize();
    }
}

fn recount(act: &Act, snapshot: &Snapshot) -> String {
    let named = |handle| {
        snapshot
            .resolve(handle)
            .map_or_else(|_| "a row that is gone".to_owned(), Element::describe)
    };
    match act {
        Act::Tap(handle) => format!("Tapped {}", named(*handle)),
        Act::DoubleTap(handle) => format!("Double-tapped {}", named(*handle)),
        Act::LongPress(handle) => format!("Long-pressed {}", named(*handle)),
        Act::Peek(handle) => format!("Peeked at {}", named(*handle)),
        Act::SwipeElement { target, direction } => {
            format!("Swiped {} {direction:?}", named(*target))
        }
        // A secret is spoken of by its name alone.
        Act::TypeText { into, text } if let Some(name) = crate::secret::reference(text) => {
            format!("Typed {} into {}", name.shown(), named(*into))
        }
        // A password's words are not repeated even here: this account goes to
        // the model with the next step.
        Act::TypeText { into, .. } if snapshot.is_protected(*into).unwrap_or(false) => {
            format!("Typed the supplied text into {}", named(*into))
        }
        Act::TypeText { into, text } => format!("Typed {text:?} into {}", named(*into)),
        Act::Scroll(direction) => format!("Scrolled {direction:?}"),
        Act::System(gesture) => format!("Pressed {gesture:?}"),
        Act::CloseKeyboard => "Put the keyboard away".to_owned(),
        Act::Return(app) => format!("Returned to {app}"),
        Act::Navigate(url) => format!("Went to {url}"),
        Act::SwitchTab(tab) => snapshot.resolve_tab(*tab).map_or_else(
            |_| "Switched to a tab that is gone".to_owned(),
            |tab| format!("Switched to the tab {:?} at {}", tab.title, tab.url),
        ),
        Act::Dialog(DialogReply::Accept { words: Some(words) }) => {
            format!("Accepted the dialog, answering {words:?}")
        }
        Act::Dialog(DialogReply::Accept { words: None }) => "Accepted the dialog".to_owned(),
        Act::Dialog(DialogReply::Dismiss) => "Dismissed the dialog".to_owned(),
        Act::Wait => "Waited for the screen to settle".to_owned(),
        Act::Finish(outcome) => format!("Declared {outcome:?}"),
    }
}

/// A command is cloned into the device call, so it must be cloneable.
const _: fn() = || {
    fn assert_clone<T: Clone>() {}
    assert_clone::<Command>();
};
