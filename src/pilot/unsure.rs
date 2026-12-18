//! The judge of a desk-only run, which asks the model nothing.
//!
//! A caller that asks its own questions about the screen, such as an agent
//! driving a run over MCP, wants every step put to it, and the model's answer
//! would only be in the way. [`Unsure`] answers every step with no confidence
//! at all, so each one is an impasse and goes to whatever the run escalates
//! to; the escalation still answers with an index into the same catalog, so a
//! desk-only run can do nothing an ordinary one could not.

use super::Judge;
use crate::act::Operation;
use crate::judgment::{Confidence, Graded, Likelihood};
use crate::step::{ChosenOperation, StepAnswers, StepQuestions};
use core::convert::Infallible;

/// A judge sure of nothing, so every step goes to the desk.
#[derive(Debug, Clone, Copy, Default)]
pub struct Unsure;

impl Judge for Unsure {
    type Error = Infallible;

    fn evaluate(
        &self,
        _state: serde_json::Value,
        _questions: &StepQuestions<'_>,
    ) -> Result<StepAnswers, Infallible> {
        Ok(StepAnswers {
            // Waiting, with no confidence: below any floor, and harmless
            // should a floor of zero ever let it through.
            operation: ChosenOperation {
                choice: Operation::Wait,
                confidence: Confidence::ZERO,
                probabilities: [("wait".into(), 0.0)].into(),
            },
            tap_target: None,
            type_field: None,
            tab: None,
            destination: None,
            // Under way, not met: an unsure judge never ends a run by saying
            // the goal is done.
            goal_met: Graded {
                score: 1.0,
                confidence: Confidence::new(1.0).unwrap_or(Confidence::ZERO),
            },
            is_error_screen: Likelihood { noul: 0.0 },
            commits: None,
            warns: None,
            plan_done: None,
            checks: std::collections::BTreeMap::new(),
        })
    }
}

/// A judge, or nobody: the choice a run makes once, when it starts.
#[derive(Debug)]
pub enum Asking<J> {
    /// Ask this judge every step.
    Judge(J),
    /// Ask nobody, as [`Unsure`] does: every step goes to the desk.
    Nobody,
}

impl<J: Judge> Judge for Asking<J> {
    type Error = J::Error;

    fn evaluate(
        &self,
        state: serde_json::Value,
        questions: &StepQuestions<'_>,
    ) -> Result<StepAnswers, Self::Error> {
        match self {
            Self::Judge(judge) => judge.evaluate(state, questions),
            Self::Nobody => {
                let Ok(answers) = Unsure.evaluate(state, questions);
                Ok(answers)
            }
        }
    }
}
