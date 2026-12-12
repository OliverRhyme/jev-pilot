//! Drive a mobile UI with [TypeSafe Jev] as the decision provider.
//!
//! The loop inverts the usual arrangement. Rather than asking a model what to
//! do and parsing an action out of prose, this crate **enumerates every action
//! the current screen allows** and asks the model to pick one. The model's
//! whole vocabulary is a list of option ids, so it cannot invent a coordinate,
//! name an element that is not on screen, or reference a screen that has since
//! been replaced.
//!
//! # Shape of a step
//!
//! ```text
//! observe -> Snapshot -> Catalog -> StepQuestions -> [Jev] -> StepAnswers
//!                           |                                      |
//!                           +---------- decide ---------------------+
//!                                          |
//!                                     Act -> Command -> device
//! ```
//!
//! # Platforms
//!
//! [`platform::Platform`] is what differs between one kind of device and
//! another at the decision: its name, and which system gestures exist. How a
//! screen is read belongs to each device's own reader. Everything else —
//! snapshots, catalogs, judgments — is shared.
//!
//! [TypeSafe Jev]: https://typesafe.ai/

#![forbid(unsafe_code)]
// docs.rs builds with this set, so items behind a feature say so in the docs.
#![cfg_attr(docsrs, feature(doc_cfg))]

pub mod act;
#[cfg(feature = "browser")]
#[cfg_attr(docsrs, doc(cfg(feature = "browser")))]
pub mod browser;
pub mod cli;
pub mod client;
pub mod credential;
pub mod desk;
pub mod device;
pub mod judgment;
#[cfg(feature = "mcp")]
#[cfg_attr(docsrs, doc(cfg(feature = "mcp")))]
pub mod mcp;
#[cfg(feature = "extension")]
#[cfg_attr(docsrs, doc(cfg(feature = "extension")))]
pub mod peer;
pub mod pilot;
pub mod platform;
pub mod secret;
pub mod snapshot;
pub mod step;
pub mod update;

// The handful of names almost every call site touches. The modules remain the
// canonical path; these save an import list per example without hiding where
// anything lives.
pub use act::{Act, Catalog, Operation};
pub use device::Device;
pub use judgment::Confidence;
pub use pilot::{Ending, Escalate, Judge, Pilot};
pub use platform::Platform;
pub use snapshot::Snapshot;
