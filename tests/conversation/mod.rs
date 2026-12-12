//! A scripted [`Host`]: a run against a recorded helper conversation.
//!
//! A conversation is a JSON array of turns, read from
//! `tests/fixtures/helper/<name>.json` (`README.md` there gives the format).
//! Every call the run makes must be the next turn, or the test fails naming
//! both; every pause is checked and none is spent.

use jev_pilot::device::adb::AdbError;
use jev_pilot::device::host::{Host, Method, Reply, Request, Unreachable};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

/// The serial every conversation is recorded against.
pub const SERIAL: &str = "SERIAL";

#[derive(Debug)]
struct State {
    name: String,
    turns: Vec<Value>,
    next: usize,
    /// The last token pushed to each package, so a turn can say whose token
    /// a request must carry without a real token ever being written down.
    tokens: HashMap<String, String>,
    held: u32,
}

/// One conversation, shared between the test and the device it drives.
#[derive(Debug, Clone)]
pub struct Conversation(Rc<RefCell<State>>);

impl Conversation {
    /// The conversation in `tests/fixtures/helper/<name>.json`.
    pub fn load(name: &str) -> Self {
        let path = format!(
            "{}/tests/fixtures/helper/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let raw = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        Self::parse(name, &raw)
    }

    /// A conversation written in the test itself.
    pub fn parse(name: &str, raw: &str) -> Self {
        let turns = expand(name, raw);
        Self(Rc::new(RefCell::new(State {
            name: name.to_owned(),
            turns,
            next: 0,
            tokens: HashMap::new(),
            held: 0,
        })))
    }

    /// Fails unless every turn was played.
    pub fn finished(&self) {
        let state = self.0.borrow();
        assert_eq!(
            state.next,
            state.turns.len(),
            "{}: the run stopped before turn {}: {}",
            state.name,
            state.next,
            state
                .turns
                .get(state.next)
                .map_or(String::new(), Value::to_string)
        );
    }

    /// The next turn, which must be of `kind`; `did` says what the run did.
    fn take(&self, kind: &str, did: &str) -> Value {
        let mut state = self.0.borrow_mut();
        let index = state.next;
        let Some(turn) = state.turns.get(index).cloned() else {
            drop(state);
            fail(&format!("the conversation is over, but the run did: {did}"));
        };
        if turn.get(kind).is_none() {
            let name = state.name.clone();
            drop(state);
            fail(&format!(
                "{name}: turn {index} is {turn}, but the run did: {did}"
            ));
        }
        state.next += 1;
        turn
    }

    fn mismatch(&self, turn: &Value, did: &str) -> ! {
        let name = self.0.borrow().name.clone();
        fail(&format!(
            "{name}: the run did {did}, where the conversation has {turn}"
        ))
    }

    /// The arguments after `-s SERIAL`, joined as one line.
    fn line(args: &[String]) -> String {
        assert_eq!(
            &args[..2],
            ["-s", SERIAL],
            "every invocation names the device: {args:?}"
        );
        args[2..].join(" ")
    }
}

/// A failure while a test is already failing is swallowed: the device's
/// `Drop` plays its last turns during an unwind, and a second panic there
/// would abort the run and hide the first.
fn fail(message: &str) -> ! {
    if std::thread::panicking() {
        std::process::abort()
    }
    panic!("{message}")
}

/// The turns of a conversation, with each `{"include": "<name>"}` replaced by
/// the turns of that conversation: attaching to the helper is the same dozen
/// turns at the start of many runs.
fn expand(name: &str, raw: &str) -> Vec<Value> {
    let turns: Vec<Value> =
        serde_json::from_str(raw).unwrap_or_else(|e| panic!("{name} is not a list of turns: {e}"));
    turns
        .into_iter()
        .flat_map(|turn| match turn.get("include").and_then(Value::as_str) {
            Some(other) => expand(other, &fixture(&format!("helper/{other}.json"))),
            None => vec![turn],
        })
        .collect()
}

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn failure(turn: &Value, line: &str) -> Option<AdbError> {
    if let Some(stderr) = turn.get("fail").and_then(Value::as_str) {
        return Some(AdbError::Failed {
            args: line.into(),
            stderr: stderr.into(),
        });
    }
    match turn.get("error").and_then(Value::as_str) {
        Some("never-settled") => Some(AdbError::NeverSettled { attempts: 1 }),
        Some("no-active-window") => Some(AdbError::NoActiveWindow),
        Some(other) => panic!("unknown error {other:?}"),
        None => None,
    }
}

impl Host for Conversation {
    type Held = u32;

    fn adb(&self, args: &[String]) -> Result<String, AdbError> {
        let line = Self::line(args);
        // A token push is its own kind of turn: the token is fresh every run,
        // so it is remembered here rather than written in the conversation.
        if line.starts_with("shell am broadcast") {
            let did = format!(
                "a token push: {}",
                line.split(" --es ").next().unwrap_or_default()
            );
            let turn = self.take("push", &did);
            let package = turn["push"].as_str().expect("a package");
            let action = format!("{package}.SET_TOKEN");
            let at = args.iter().position(|a| a == "token").map(|i| i + 1);
            match at.and_then(|i| args.get(i)) {
                Some(token) if args.contains(&action) => {
                    let token = token.trim_matches('\'').to_owned();
                    if let Some(error) = failure(&turn, &line) {
                        return Err(error);
                    }
                    self.0.borrow_mut().tokens.insert(package.to_owned(), token);
                    return Ok(String::new());
                }
                _ => self.mismatch(&turn, &did),
            }
        }
        let turn = self.take("adb", &format!("adb {line}"));
        if turn["adb"].as_str() != Some(line.as_str()) {
            self.mismatch(&turn, &format!("adb {line}"));
        }
        if let Some(error) = failure(&turn, &line) {
            return Err(error);
        }
        if let Some(file) = turn.get("out_file").and_then(Value::as_str) {
            return Ok(fixture(file));
        }
        Ok(turn
            .get("out")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned())
    }

    fn hold(&self, args: &[String]) -> Result<u32, AdbError> {
        let line = Self::line(args);
        let turn = self.take("hold", &format!("hold adb {line}"));
        if turn["hold"].as_str() != Some(line.as_str()) {
            self.mismatch(&turn, &format!("hold adb {line}"));
        }
        if let Some(error) = failure(&turn, &line) {
            return Err(error);
        }
        let mut state = self.0.borrow_mut();
        state.held += 1;
        Ok(state.held)
    }

    fn release(&self, held: u32) {
        let _ = self.take("release", &format!("release held invocation {held}"));
    }

    fn ask(&self, request: &Request<'_>) -> Result<Reply, Unreachable> {
        let method = match request.method {
            Method::Get => "GET",
            Method::Post => "POST",
        };
        let address = request
            .url
            .strip_prefix("http://127.0.0.1")
            .unwrap_or(request.url);
        let did = format!("{method} {address}");
        let turn = self.take("ask", &did);
        if turn["ask"].as_str() != Some(did.as_str()) {
            self.mismatch(&turn, &did);
        }
        let expected = turn.get("token").and_then(Value::as_str).map(|package| {
            self.0
                .borrow()
                .tokens
                .get(package)
                .cloned()
                .unwrap_or_default()
        });
        if request.token.map(str::to_owned) != expected {
            self.mismatch(
                &turn,
                &format!("{did} with a token that is not the one expected"),
            );
        }
        if let Some(sent) = turn.get("sent") {
            let body: Value = request
                .body
                .and_then(|b| serde_json::from_str(b).ok())
                .unwrap_or(Value::Null);
            if &body != sent {
                self.mismatch(&turn, &format!("{did} sending {body}"));
            }
        }
        if let Some(why) = turn.get("unreachable").and_then(Value::as_str) {
            return Err(Unreachable(why.into()));
        }
        let body = match (
            turn.get("body"),
            turn.get("body_file").and_then(Value::as_str),
        ) {
            (_, Some(file)) => fixture(file),
            (Some(Value::String(text)), None) => text.clone(),
            (Some(json), None) => json.to_string(),
            (None, None) => String::new(),
        };
        let status = turn.get("status").and_then(Value::as_u64).unwrap_or(200);
        Ok(Reply {
            status: u16::try_from(status).expect("a status"),
            body,
        })
    }

    fn pause(&self, how_long: Duration) {
        let ms = how_long.as_millis();
        let turn = self.take("pause", &format!("pause {ms}ms"));
        if turn["pause"].as_u64().map(u128::from) != Some(ms) {
            self.mismatch(&turn, &format!("pause {ms}ms"));
        }
    }
}
