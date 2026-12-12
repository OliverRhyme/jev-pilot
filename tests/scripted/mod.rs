//! A wire that answers each method from a script, and remembers what was sent.
//!
//! Each method has a queue of answers, used in order. A method with nothing
//! left in its queue gets an empty result; one scripted with
//! [`Answer::Silence`] gets no answer at all, which a caller sees as a timeout.
//! Events scripted before an answer arrive ahead of it, as the browser sends
//! them while a call is still in flight.
//!
//! Shared by the test files that drive something over a wire. Not every file
//! uses every helper, so dead code is allowed here.

#![allow(
    dead_code,
    reason = "each test file that includes this uses only part of it"
)]

use jev_pilot::browser::transport::{Wire, WireError};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::time::Duration;

pub enum Answer {
    Result(Value),
    Error(&'static str),
    EventsThen(Vec<Value>, Box<Answer>),
    ThenEvents(Box<Answer>, Vec<Value>),
    Silence,
}

#[derive(Clone, Default)]
pub struct Script {
    answers: Rc<RefCell<HashMap<String, VecDeque<Answer>>>>,
    sent: Rc<RefCell<Vec<Value>>>,
    inbox: Rc<RefCell<VecDeque<String>>>,
    /// What crossed the wire, in order: `sent <method>` for a request and
    /// `received <method>` for an event the engine took.
    order: Rc<RefCell<Vec<String>>>,
}

impl Script {
    pub fn new() -> Self {
        Self::default()
    }

    /// Answer the next call of `method` with this result.
    pub fn on(&self, method: &str, result: Value) -> &Self {
        self.answer(method, Answer::Result(result))
    }

    pub fn answer(&self, method: &str, answer: Answer) -> &Self {
        self.answers
            .borrow_mut()
            .entry(method.to_owned())
            .or_default()
            .push_back(answer);
        self
    }

    /// Deliver an event now, before whatever is sent next is answered.
    pub fn event(&self, event: &Value) -> &Self {
        self.inbox.borrow_mut().push_back(event.to_string());
        self
    }

    /// Note something that happened off the wire in the order, so a test
    /// can see where it fell among the messages.
    pub fn note(&self, what: &str) {
        self.order.borrow_mut().push(what.to_owned());
    }

    /// Forget the order so far.
    pub fn clear_order(&self) {
        self.order.borrow_mut().clear();
    }

    /// Forget what was sent so far.
    pub fn clear_sent(&self) {
        self.sent.borrow_mut().clear();
    }

    /// Requests sent and events taken, in the order they crossed.
    pub fn order(&self) -> Vec<String> {
        self.order.borrow().clone()
    }

    /// Everything sent so far.
    pub fn sent(&self) -> Vec<Value> {
        self.sent.borrow().clone()
    }

    /// The methods sent so far, in order.
    pub fn methods(&self) -> Vec<String> {
        self.sent()
            .iter()
            .map(|m| m["method"].as_str().unwrap_or_default().to_owned())
            .collect()
    }

    /// The params of every call of `method`, in order.
    pub fn params_of(&self, method: &str) -> Vec<Value> {
        self.sent()
            .into_iter()
            .filter(|m| m["method"] == method)
            .map(|m| m["params"].clone())
            .collect()
    }

    fn deliver(&self, id: &Value, answer: Answer) {
        match answer {
            Answer::Result(result) => self
                .inbox
                .borrow_mut()
                .push_back(json!({"id": id, "result": result}).to_string()),
            Answer::Error(message) => self.inbox.borrow_mut().push_back(
                json!({"id": id, "error": {"code": -32000, "message": message}}).to_string(),
            ),
            Answer::EventsThen(events, then) => {
                for event in events {
                    self.inbox.borrow_mut().push_back(event.to_string());
                }
                self.deliver(id, *then);
            }
            Answer::ThenEvents(first, events) => {
                self.deliver(id, *first);
                for event in events {
                    self.inbox.borrow_mut().push_back(event.to_string());
                }
            }
            Answer::Silence => {}
        }
    }
}

impl Wire for Script {
    fn send(&mut self, text: &str) -> Result<(), WireError> {
        let message: Value = serde_json::from_str(text).expect("the engine sends JSON");
        let method = message["method"].as_str().unwrap_or_default().to_owned();
        let id = message["id"].clone();
        self.order.borrow_mut().push(format!("sent {method}"));
        self.sent.borrow_mut().push(message);
        let answer = self
            .answers
            .borrow_mut()
            .get_mut(&method)
            .and_then(VecDeque::pop_front)
            .unwrap_or(Answer::Result(json!({})));
        self.deliver(&id, answer);
        Ok(())
    }

    fn receive(&mut self, _timeout: Duration) -> Result<Option<String>, WireError> {
        let next = self.inbox.borrow_mut().pop_front();
        if let Some(text) = &next {
            let message: Value = serde_json::from_str(text).unwrap_or_default();
            if let Some(method) = message["method"].as_str() {
                self.order.borrow_mut().push(format!("received {method}"));
            }
        }
        Ok(next)
    }
}
