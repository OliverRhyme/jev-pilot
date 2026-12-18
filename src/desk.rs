//! The desk: where a question goes, and where an answer may come from.
//!
//! A folder with two ends. [`Desk`] is the run's: it asks, records each step
//! and writes down how the run ended. [`Attendant`] is the end of whatever
//! answers from outside the run. The file names, and the order things happen
//! in between them, are kept here and nowhere else, because the folder is read
//! and written by two processes and every rule they share is a rule about it.
//!
//! One question, two channels, live at once. A person at the terminal types an
//! answer; anything else — a reasoning model, another agent, an MCP server —
//! writes `answer.json` beside it. Whichever answers first resolves the
//! impasse, and neither is configured in advance, because a run cannot know
//! which of them will be at the keyboard.
//!
//! Its own module because it is a seam, not a detail of the command line: it
//! is the only place a run hands a decision to something outside itself, and
//! the only place an outside decision comes back in. That is worth testing
//! directly.

use core::fmt::Write as _;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use crate::act::Operation;
use crate::judgment::Confidence;
use crate::pilot::{Ending, Impasse, KeysEntered, Resolution, Spent, StepReport, Writing};
use crate::snapshot::Element;

/// Where a question goes, and where an answer may come from.
///
/// Both channels are live for every question. The terminal is read on its own
/// thread, because a blocking read there would stop the file from being
/// noticed, and the whole point is that either may answer.
pub struct Desk {
    dir: PathBuf,
    typed: Receiver<String>,
    /// How long the file goes unlooked-at when nothing nudges the desk.
    look_again_after: Duration,
    /// Text the caller supplied up front, by the field it belongs in.
    ///
    /// Consulted before anyone is asked. A scripted run knows the words it
    /// means to type — they are in the goal it was given — and stopping to ask
    /// for each one is what keeps such a run from finishing unattended.
    texts: Vec<(Box<str>, Box<str>)>,
    /// Words that came with the last answer, for the field it chose.
    ///
    /// An answer that says to type, and what, has said everything; asking for
    /// the words again is a second round trip for nothing.
    given: std::cell::RefCell<Option<Box<str>>>,
}

impl Desk {
    /// A desk in `dir`, answered from this process's own terminal or from the
    /// file beside the question.
    ///
    /// # Errors
    /// Returns the error from making the directory the desk lives in.
    pub fn new(dir: PathBuf, texts: Vec<(Box<str>, Box<str>)>) -> std::io::Result<Self> {
        let (sender, typed) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for line in std::io::stdin().lines() {
                let Ok(line) = line else { return };
                if sender.send(line).is_err() {
                    return;
                }
            }
        });
        Self::at(dir, typed, texts, ASKED_AGAIN_AFTER)
    }

    /// A desk reading a channel somebody else supplies.
    ///
    /// Apart from [`Desk::new`] so that what answers is not fixed to this
    /// process's own terminal: a test supplies its own channel, and so could
    /// anything else that wants to answer without a keyboard.
    ///
    /// The desk is started clean. A folder is reused from run to run, and
    /// whatever an earlier run left in it (a question it was killed in the
    /// middle of, an answer to that question, its steps, its ending) would
    /// otherwise pass for this run's.
    ///
    /// # Errors
    /// Returns the error from making the directory the desk lives in.
    pub fn at(
        dir: PathBuf,
        typed: Receiver<String>,
        texts: Vec<(Box<str>, Box<str>)>,
        look_again_after: Duration,
    ) -> std::io::Result<Self> {
        start_clean(&dir)?;
        Ok(Self {
            dir,
            typed,
            look_again_after,
            texts,
            given: std::cell::RefCell::new(None),
        })
    }

    /// Text supplied for a field, matched by name among the fields on screen.
    ///
    /// [`key_for`] says which key names the field.
    #[must_use]
    pub fn supplied(&self, field: &Element, fields: &[&Element]) -> Option<&str> {
        let key = key_for(self.texts.iter().map(|(name, _)| &**name), field, fields)?;
        self.texts
            .iter()
            .find(|(name, _)| &**name == key)
            .map(|(_, text)| &**text)
    }

    /// Put a question to both channels and wait for the first answer.
    ///
    /// # Errors
    /// Returns `TimedOut` when nobody answered, and any error from writing the
    /// question to the desk or the prompt to the terminal.
    fn ask(&self, question: &serde_json::Value, prompt: &str) -> std::io::Result<Answer> {
        let ask = self.dir.join(ASK);
        let answer = self.dir.join(ANSWER);
        let _ = std::fs::remove_file(&answer);
        put(&ask, &serde_json::to_string_pretty(question)?)?;

        print!("{prompt}");
        std::io::stdout().flush()?;

        // Drain anything typed before the question existed: it answered
        // something else.
        while self.typed.try_recv().is_ok() {}

        // A question nobody is there to answer must not hold a run open for
        // ever. A person at the terminal has as long as they like; a run with
        // nothing attached to its desk gives up and says so.
        let deadline = std::time::Instant::now() + Duration::from_secs(WAIT_SECONDS);
        while std::time::Instant::now() < deadline {
            if let Ok(raw) = std::fs::read_to_string(&answer)
                && let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw)
            {
                let _ = std::fs::remove_file(&ask);
                let _ = std::fs::remove_file(&answer);
                println!("[answered from {}]", answer.display());
                return Ok(Answer::File(parsed));
            }
            // Blocking, rather than a look and a sleep: an answer that
            // arrives on this channel wakes the run in the time a pipe takes,
            // and the interval is only how long the file goes unlooked-at
            // when nothing says otherwise.
            match self.typed.recv_timeout(self.look_again_after) {
                // An empty line is not an answer — it is whatever wrote the
                // file saying it has. Look now rather than at the next
                // interval, which is the whole of the saving.
                Ok(line) if line.trim().is_empty() => (),
                Ok(line) => {
                    let _ = std::fs::remove_file(&ask);
                    return Ok(Answer::Typed(line));
                }
                // Nothing typed, or no terminal at all to type at: either way
                // the file is still a way to answer, so keep looking at it.
                Err(RecvTimeoutError::Timeout) => (),
                Err(RecvTimeoutError::Disconnected) => {
                    std::thread::sleep(self.look_again_after);
                }
            }
        }
        let _ = std::fs::remove_file(&ask);
        Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            format!("nobody answered within {WAIT_SECONDS}s"),
        ))
    }

    /// Put an impasse to whoever is there, and resolve their answer.
    ///
    /// # Errors
    /// Returns `TimedOut` when nobody answered, and any error from writing the
    /// question to the desk or the prompt to the terminal.
    pub fn choose(&self, impasse: &Impasse<'_>) -> Result<Resolution, std::io::Error> {
        let reply = self.ask(
            &serde_json::json!({
                "kind": "which_action",
                "step": impasse.step,
                "goal": impasse.goal,
                "why": impasse.because.to_string(),
                "leaning": impasse.leaning.key(),
                "operation_confidence": impasse.operation_confidence.get(),
                "row_confidence": impasse.target_confidence.map(Confidence::get),
                "torn_among": impasse.alternatives.iter().take(5)
                    .map(|(n, p)| serde_json::json!([n, p])).collect::<Vec<_>>(),
                "previous_action": impasse.previous,
                "recent_actions": impasse.lately,
                "operations": impasse.operations.iter().map(|o| o.key()).collect::<Vec<_>>(),
                "rows": impasse.rows,
                "covered": impasse.covered,
                "screen_says": impasse.says,
                "unavailable": impasse.unavailable,
                "keyboard_open": impasse.keyboard_open,
                "fields": impasse.fields,
                "tabs": impasse.tabs,
                "destinations": impasse.destinations,
            }),
            &describe(impasse),
        )?;
        let understood = match reply {
            Answer::Typed(line) => parse_typed(&line),
            Answer::File(value) => {
                // Only for a typing answer: words sent with any other would
                // otherwise wait here and land in the next field typed into.
                let typing = value.get("operation").and_then(serde_json::Value::as_str)
                    == Some(crate::act::Operation::TypeText.key());
                *self.given.borrow_mut() = value
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .filter(|_| typing)
                    .map(Box::from);
                resolve_json(&value)
            }
        };
        // Saying so, rather than stopping. The alternative discards a run
        // over a misspelling, and says nothing about why.
        Ok(understood.unwrap_or_else(|| {
            eprintln!(
                "jev-pilot: that answer named no action this screen offers; \
                 the run is stopping. Offered here: {}",
                impasse
                    .operations
                    .iter()
                    .map(|operation| operation.key())
                    .collect::<Vec<_>>()
                    .join(" "),
            );
            Resolution::Stop
        }))
    }

    /// Ask what belongs in a field.
    ///
    /// # Errors
    /// Returns `TimedOut` when nobody answered, and any error from writing the
    /// question to the desk or the prompt to the terminal.
    pub fn compose(&self, request: &Writing<'_>) -> Result<Box<str>, std::io::Error> {
        // Taken, not read: it answered the one question it came with.
        if let Some(text) = self.given.borrow_mut().take() {
            return Ok(text);
        }
        if let Some(text) = self.supplied(request.field, request.fields) {
            println!(
                "\n  \u{2500}\u{2500} step {}: typing the text given for {}",
                request.step,
                request.field.describe(),
            );
            return Ok(text.into());
        }
        let number = request.number.map_or_else(String::new, |n| {
            format!(" (field {n} of the fields offered)")
        });
        let prompt = format!(
            "\n  \u{2500}\u{2500} step {}: what should go in {}{number}?\n     goal: {}\n     text: ",
            request.step,
            request.field.describe(),
            request.goal,
        );
        let reply = self.ask(
            &serde_json::json!({
                "kind": "what_to_type",
                "step": request.step,
                "goal": request.goal,
                "field": request.field.describe(),
                // Two fields can read the same, so the field is also named by
                // where it comes among them; the words go into it alone.
                "field_number": request.number,
                "fields": request.offered,
                "previous_action": request.previous,
                "rows": request.rows,
            }),
            &prompt,
        )?;
        let text = match reply {
            Answer::Typed(line) => line.trim().to_owned(),
            Answer::File(value) => value
                .get("text")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        };
        Ok(Box::<str>::from(text))
    }
}

impl Desk {
    /// Append one step to the run's transcript, `steps.jsonl`.
    ///
    /// A run that ends early otherwise leaves only its ending: "blocked", with
    /// no way to ask blocked by what, because only an impasse ever prints a
    /// screen. One line per step, as JSON, so the answer is on disk when the
    /// question is asked afterwards rather than needing the run done again.
    ///
    /// A transcript that cannot be written does not end the run it describes:
    /// it is an account of the work, not the work, so errors are ignored.
    pub fn record(&self, step: &StepReport<'_>) {
        let line = serde_json::json!({
            "step": step.index,
            "app": step.app,
            "url": step.url,
            "rows": step.rows,
            "screen_says": step.says,
            "unavailable": step.unavailable,
            "repeating": step.repeating,
            "acted": step.acted,
            "outcome": step.outcome,
            "read_ms": step.read_ms,
            "step_ms": step.step_ms,
            "waited_ms": step.waited_ms,
            "judged_ms": step.judged_ms,
            "settled_ms": step.settled_ms,
            // A secret PIN's key is a row named by its digit, so such a step
            // is recorded by what it did instead.
            "chosen": step
                .secret
                .clone()
                .or_else(|| step.chosen.map(|act| format!("{act:?}"))),
            "operation_confidence": step.operation_confidence.get(),
            "target_confidence": step.target_confidence.map(Confidence::get),
            "goal_met": step.goal_met.to_string(),
            "is_error_screen": step.is_error_screen,
        });
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join(STEPS))
            && let Ok(line) = serde_json::to_string(&line)
        {
            let _ = writeln!(file, "{line}");
        }
    }

    /// Write down how the run ended, in `ending.json`, and take away any
    /// question it left.
    ///
    /// Written once, as the last thing a run does to its desk, so whatever is
    /// answering can tell a run that is over from one that is working by one
    /// small read. Before it existed the ending was a line of the run's output
    /// that the MCP server searched for, and a run that never printed one was
    /// waited on as if it were still going.
    ///
    /// The question goes first: nobody is left to read an answer to it.
    /// Errors are ignored, because a run that cannot write its ending has
    /// still ended, and says so on the terminal too.
    pub fn close(&self, how: &Closing<'_>) {
        let _ = std::fs::remove_file(self.dir.join(ASK));
        let record = match how {
            Closing::Ended {
                ending,
                actions,
                keys,
                spent,
            } => {
                let mut record = serde_json::json!({
                    "ending": format!("{ending:?}"),
                    "actions": actions,
                });
                if let Some(keys) = keys {
                    record["keys"] = serde_json::json!({ "entered": keys.entered, "of": keys.of });
                }
                // Only when the goal was not reached: that is when how the
                // steps went, and what still failed, is the question asked.
                if let Some(spent) = spent
                    && !matches!(ending, Ending::Finished(crate::act::Outcome::Achieved))
                {
                    record["spent"] = serde_json::json!({
                        "steps": spent.steps,
                        "waits": spent.waits,
                        "verdicts_refused": spent.verdicts_refused,
                    });
                    if !spent.unmet.is_empty() {
                        record["unmet"] = serde_json::json!(spent.unmet);
                    }
                }
                if let Some(note) = how.note() {
                    record["note"] = note.into();
                }
                record
            }
            Closing::Failed(why) => serde_json::json!({ "failed": why.to_string() }),
        };
        let _ = put(&self.dir.join(ENDING), &record.to_string());
    }
}

/// Put a file on a desk, whole from the moment it is there.
///
/// Both ends watch the folder and read a file as soon as they see it. One
/// written in place is there, and empty, before its words are.
fn put(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    let written = path.with_extension("json.part");
    std::fs::write(&written, contents)?;
    std::fs::rename(&written, path)
}

/// How a run left its desk.
#[derive(Clone, Copy)]
#[non_exhaustive]
pub enum Closing<'a> {
    /// The loop reached an ending.
    Ended {
        /// How it ended.
        ending: &'a Ending,
        /// How many actions the run carried out on the way.
        actions: u32,
        /// How many of the keys it was given went in, when it was given any.
        keys: Option<KeysEntered>,
        /// How its steps went, when the run kept count; written only for a
        /// run that did not reach its goal.
        spent: Option<&'a Spent>,
    },
    /// The run could not be carried on, for this reason.
    ///
    /// A failure is an ending too, as far as whatever is answering can tell:
    /// the run will ask nothing more, and the reason is what it needs to hear.
    Failed(&'a dyn core::fmt::Display),
}

impl core::fmt::Debug for Closing<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Ended {
                ending,
                actions,
                keys,
                spent,
            } => f
                .debug_struct("Ended")
                .field("ending", ending)
                .field("actions", actions)
                .field("keys", keys)
                .field("spent", spent)
                .finish(),
            Self::Failed(why) => f.debug_tuple("Failed").field(&why.to_string()).finish(),
        }
    }
}

impl Closing<'_> {
    /// A word on the ending, when it needs one.
    ///
    /// A goal met before anything was done is often a stale screen left by an
    /// earlier run rather than work this one did, and the bare ending reads
    /// as success either way.
    #[must_use]
    pub fn note(&self) -> Option<&'static str> {
        match self {
            Self::Ended {
                ending: Ending::Finished(crate::act::Outcome::Achieved),
                actions: 0,
                ..
            } => Some("nothing was done; the goal already held on the screen the run started on"),
            Self::Ended { .. } | Self::Failed(_) => None,
        }
    }
}

/// The answering end of a desk: whatever reads a run's questions from outside
/// it and writes the answers.
///
/// The MCP server is one; any program that writes `answer.json` is another.
/// The rules both ends depend on live here beside the run's own end, so they
/// are kept in one place: read the question before writing the answer, write
/// the answer before announcing it, and never hand back a question that has
/// just been answered.
///
/// Every call is one look or one write and returns at once. Waiting is the
/// caller's, because how long to wait, and on what, differs between them.
#[derive(Debug, Clone)]
pub struct Attendant {
    dir: PathBuf,
}

impl Attendant {
    /// An attendant at a desk made ready for a new run.
    ///
    /// A desk is reused from run to run, and one that was stopped was killed
    /// where it stood, often in the middle of a question. Left there, the new
    /// run's first wait came back with the old question, and an answer given
    /// to it was read by the new run as its own.
    ///
    /// # Errors
    /// Returns the error from making the directory.
    pub fn fresh(dir: PathBuf) -> std::io::Result<Self> {
        start_clean(&dir)?;
        Ok(Self { dir })
    }

    /// How the run stands, as its desk shows it now.
    ///
    /// A question is only one once it reads as JSON: the run writes it in
    /// place, and a look that lands between the file appearing and its words
    /// arriving would otherwise hand back an empty question.
    ///
    /// An ending outranks a question: a run that has written how it ended
    /// will read no answer.
    #[must_use]
    pub fn standing(&self) -> DeskState {
        if let Some(how) = self.ending() {
            return DeskState::Over(how);
        }
        match std::fs::read_to_string(self.dir.join(ASK)) {
            Ok(question) if serde_json::from_str::<serde_json::Value>(&question).is_ok() => {
                DeskState::Asking(question)
            }
            _ => DeskState::Working,
        }
    }

    /// Answer the question on the desk, then call `nudge` to say so.
    ///
    /// The nudge comes after the answer is written, so a run woken by it
    /// finds the answer already there. Woken first, it would look at a desk
    /// with nothing on it and go back to waiting.
    ///
    /// # Errors
    /// Returns the error from writing the answer; `nudge` is not called then.
    pub fn answer(
        &self,
        answer: &serde_json::Value,
        nudge: impl FnOnce(),
    ) -> std::io::Result<Answered> {
        // Read before the answer is written: this is the question being
        // answered, and must not be handed back as a new one.
        let question = std::fs::read_to_string(self.dir.join(ASK)).ok();
        put(&self.dir.join(ANSWER), &answer.to_string())?;
        nudge();
        Ok(Answered { question })
    }

    /// The ending record, written out for a reader, once it is all there.
    fn ending(&self) -> Option<String> {
        let raw = std::fs::read_to_string(self.dir.join(ENDING)).ok()?;
        let record: serde_json::Value = serde_json::from_str(&raw).ok()?;
        let mut said = String::new();
        for (key, label) in [
            ("ending", "ending : "),
            ("actions", "actions: "),
            ("keys", "keys   : "),
            ("spent", "spent  : "),
            ("unmet", "unmet  : "),
            ("note", "note   : "),
            ("failed", "failed : "),
        ] {
            match record.get(key) {
                Some(serde_json::Value::String(text)) => {
                    let _ = writeln!(said, "{label}{text}");
                }
                Some(serde_json::Value::Object(count)) if key == "spent" => {
                    let number = |name| {
                        count
                            .get(name)
                            .and_then(serde_json::Value::as_u64)
                            .unwrap_or_default()
                    };
                    let plural = |n: u64, one: &str, many: &str| {
                        format!("{n} {}", if n == 1 { one } else { many })
                    };
                    let _ = writeln!(
                        said,
                        "{label}{}: {} waited, {}",
                        plural(number("steps"), "step", "steps"),
                        number("waits"),
                        plural(
                            number("verdicts_refused"),
                            "verdict refused",
                            "verdicts refused"
                        ),
                    );
                }
                Some(serde_json::Value::Array(claims)) if key == "unmet" => {
                    let claims: Vec<&str> = claims
                        .iter()
                        .filter_map(serde_json::Value::as_str)
                        .collect();
                    let _ = writeln!(said, "{label}{}", claims.join(" / "));
                }
                Some(serde_json::Value::Object(count)) if key == "keys" => {
                    let number = |name| count.get(name).and_then(serde_json::Value::as_u64);
                    if let (Some(entered), Some(of)) = (number("entered"), number("of")) {
                        let _ = writeln!(said, "{label}{entered} of {of} entered");
                    }
                }
                Some(other) => {
                    let _ = writeln!(said, "{label}{other}");
                }
                None => (),
            }
        }
        Some(said.trim_end().to_owned())
    }

    /// The run's transcript so far, one JSON line per step, or `None` before
    /// its first step.
    #[must_use]
    pub fn steps(&self) -> Option<String> {
        std::fs::read_to_string(self.dir.join(STEPS))
            .ok()
            .filter(|steps| !steps.trim().is_empty())
    }

    /// Take the question, and any answer to it, off the desk.
    ///
    /// For a run that will never read them: one that was stopped is killed
    /// where it stands and cannot take its own question away. Errors are
    /// ignored, because a file that is not there is the state wanted.
    pub fn withdraw(&self) {
        let _ = std::fs::remove_file(self.dir.join(ASK));
        let _ = std::fs::remove_file(self.dir.join(ANSWER));
    }

    /// Where the desk is.
    ///
    /// For what lives beside the desk without being part of it, such as the
    /// output of a run the MCP server started.
    #[must_use]
    pub fn dir(&self) -> &std::path::Path {
        &self.dir
    }

    /// How the run stands, not counting the question just answered.
    #[must_use]
    pub fn standing_after(&self, answered: &Answered) -> DeskState {
        match self.standing() {
            DeskState::Asking(question) if answered.question.as_ref() == Some(&question) => {
                DeskState::Working
            }
            state => state,
        }
    }
}

/// How a run stands, as seen from its desk.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeskState {
    /// It stopped to ask, and this is the question, as the run wrote it.
    Asking(String),
    /// It is over, and this is how it went.
    Over(String),
    /// Neither asking nor over.
    Working,
}

/// A question that has just been answered.
///
/// The run takes its question away in its own time, so for a moment after an
/// answer is written the question it answers is still on the desk. Kept, so
/// that moment is not reported as a new question.
#[derive(Debug, Clone)]
pub struct Answered {
    question: Option<String>,
}

/// Make the folder, and take away anything an earlier run left in it.
///
/// Removal errors are ignored: a file that is not there is the state wanted.
fn start_clean(dir: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for name in [ASK, ANSWER, STEPS, ENDING] {
        let _ = std::fs::remove_file(dir.join(name));
    }
    Ok(())
}

/// The question a run is waiting on.
const ASK: &str = "ask.json";
/// The answer to it, written by whatever is answering.
const ANSWER: &str = "answer.json";
/// The run's transcript, one JSON line per step.
const STEPS: &str = "steps.jsonl";
/// How the run ended, written once.
const ENDING: &str = "ending.json";

/// An answer written as JSON, resolved through the same catalog a typed one is.
///
/// `None` is an answer that named nothing this crate knows. It is not a
/// refusal: a misspelled operation that quietly ends a run is a run thrown
/// away over a typo, and the name a caller reaches for is the one the catalog
/// just offered them.
#[must_use]
pub fn resolve_json(value: &serde_json::Value) -> Option<Resolution> {
    let name = value.get("operation").and_then(serde_json::Value::as_str)?;
    if name == "stop" {
        return Some(Resolution::Stop);
    }
    Some(Resolution::Choose {
        operation: Operation::from_key(name)?,
        target: value
            .get("target")
            .and_then(serde_json::Value::as_u64)
            .and_then(|n| usize::try_from(n).ok()),
    })
}

/// Which of the caller's keys names a field, among the fields on screen.
///
/// Contains rather than equals, ignoring case: a field is named by whatever
/// the screen calls it, which is a hint, a label or a caption, and rarely the
/// short name a caller would type ("account number" for "RBGI Account
/// Number").
///
/// The field's own label comes first, and what is said about where it is
/// (`in Record a decision`) only when no label on screen holds the key: a
/// key matched against the whole description typed "Decision"'s words into
/// the Why field under a heading that said "Record a decision". A key that is
/// exactly one field's label is that field's, and no other field's whose label
/// merely holds it, so "Decision" is not also "Supersedes (a decision ID)".
/// Of several keys that fit, the longest wins, being the most specific.
pub fn key_for<'k, I>(keys: I, field: &Element, fields: &[&Element]) -> Option<&'k str>
where
    I: IntoIterator<Item = &'k str>,
    I::IntoIter: Clone,
{
    let keys = keys.into_iter();
    let lower = |text: &str| text.trim().to_lowercase();
    let label = lower(&field.label);
    let labels: Vec<String> = fields.iter().map(|f| lower(&f.label)).collect();
    if let Some(key) = keys.clone().find(|key| lower(key) == label) {
        return Some(key);
    }
    let longest = |found: &mut dyn Iterator<Item = &'k str>| {
        found.max_by_key(|key| lower(key).chars().count())
    };
    let in_label = longest(&mut keys.clone().filter(|key| {
        let key = lower(key);
        !key.is_empty() && label.contains(&key) && !labels.contains(&key)
    }));
    if in_label.is_some() {
        return in_label;
    }
    let described = field.describe().to_lowercase();
    longest(&mut keys.filter(|key| {
        let key = lower(key);
        !key.is_empty() && described.contains(&key) && !labels.iter().any(|l| l.contains(&key))
    }))
}

/// How long a question waits for an answer before the run gives up.
pub const WAIT_SECONDS: u64 = 300;

/// How often the desk is looked at while a question is outstanding.
///
/// A stopped run is doing nothing until its answer arrives, so this interval
/// is dead time on every impasse — and an impasse is already the slowest thing
/// a run does, because something has to read the question and reply. Checking
/// this often costs a `read` of a small file that is usually not there, and
/// only while the run is blocked anyway.
pub const ASKED_AGAIN_AFTER: Duration = Duration::from_millis(20);

/// Which channel an answer came back on.
enum Answer {
    /// Typed at a terminal, in the shorthand a person uses.
    Typed(String),
    /// Written to the desk as JSON, by whatever else is answering.
    File(serde_json::Value),
}

/// Read `tap 3`, `back`, `done` and the like, as a person would type them.
#[must_use]
pub fn parse_typed(line: &str) -> Option<Resolution> {
    let mut words = line.split_whitespace();
    let name = words.next()?;
    if name == "stop" {
        return Some(Resolution::Stop);
    }
    let operation = Operation::from_key(name)?;
    Some(Resolution::Choose {
        operation,
        target: words.next().and_then(|n| n.parse().ok()),
    })
}
/// The impasse, written out for whoever is reading the terminal.
#[must_use]
pub fn describe(impasse: &Impasse<'_>) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "\n  ── step {}: {}", impasse.step, impasse.because);
    let _ = writeln!(out, "     goal      : {}", impasse.goal);
    if let Some(previous) = impasse.previous {
        let _ = writeln!(out, "     last did  : {previous}");
    }
    let _ = write!(
        out,
        "     leaning   : {} at {:.2}",
        impasse.leaning,
        impasse.operation_confidence.get()
    );
    match impasse.target_confidence {
        Some(target) => {
            let _ = writeln!(out, ", row at {:.2}", target.get());
        }
        None => {
            let _ = writeln!(out);
        }
    }
    for (index, row) in impasse.rows.iter().enumerate() {
        let reach = if impasse.covered.contains(&index) {
            "  (covered)"
        } else {
            ""
        };
        let _ = writeln!(out, "     [{index}] {row}{reach}");
    }
    // Numbered separately from the rows, because typing is: on a form of
    // three editable rows among five, answering `type` with a row's number
    // types into the wrong field, or into nothing.
    for (index, field) in impasse.fields.iter().enumerate() {
        let _ = writeln!(out, "     type {index} -> {field}");
    }
    // Numbered on their own for the same reason: `switch_tab 1` and
    // `navigate 1` mean the second tab and the second address.
    for (index, tab) in impasse.tabs.iter().enumerate() {
        let _ = writeln!(out, "     switch_tab {index} -> {tab}");
    }
    for (index, url) in impasse.destinations.iter().enumerate() {
        let _ = writeln!(out, "     navigate {index} -> {url}");
    }
    let _ = write!(out, "     tap <n> | type <n> | ");
    if !impasse.tabs.is_empty() {
        let _ = write!(out, "switch_tab <n> | ");
    }
    if !impasse.destinations.is_empty() {
        let _ = write!(out, "navigate <n> | ");
    }
    let _ = write!(out, "back | scroll_down | done | stop: ");
    out
}
