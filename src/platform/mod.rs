//! What actually differs between one kind of device and another.
//!
//! [`Platform`] is what a kind of device is called and which operations it can
//! be told to carry out. How its screens are read is not part of it: each
//! reader belongs to the device that has such a description to read (a phone's
//! hierarchy through `Android::parse_hierarchy`,
//! a browser's page read through `Browser::snapshot_from`), and nothing reads
//! a screen without knowing which kind of device described it. Adding a
//! platform means its operations here, plus a [`Device`](crate::Device) that
//! reads and acts.
//!
//! The capability half matters more than it looks. Android has a system Back
//! button and iOS does not, so a catalog built for iOS must never offer one:
//! a model cannot be blamed for choosing an action it was told was available.

use crate::act::Operation;
use crate::snapshot::TooManyElements;
use core::fmt;

#[cfg(feature = "android")]
mod android;
#[cfg(feature = "browser")]
#[cfg_attr(docsrs, doc(cfg(feature = "browser")))]
pub mod browser;
#[cfg(any(feature = "android", feature = "ios"))]
mod code;
#[cfg(feature = "ios")]
mod ios;
#[cfg(feature = "browser")]
#[cfg_attr(docsrs, doc(cfg(feature = "browser")))]
pub mod page;

#[cfg(feature = "android")]
#[cfg_attr(docsrs, doc(cfg(feature = "android")))]
pub use android::Android;
#[cfg(feature = "ios")]
#[cfg_attr(docsrs, doc(cfg(feature = "ios")))]
pub use ios::Ios;

/// A UI hierarchy could not be read.
///
/// Deliberately free of any parser type: which XML library reads a hierarchy is
/// an implementation detail, and leaking it would pin the public API to it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HierarchyError {
    /// The hierarchy was not well-formed.
    Malformed {
        /// What the reader objected to.
        detail: Box<str>,
    },
    /// The screen held more actionable elements than can be addressed.
    TooMany(TooManyElements),
}

impl fmt::Display for HierarchyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed { detail } => write!(f, "malformed UI hierarchy: {detail}"),
            Self::TooMany(inner) => write!(f, "{inner}"),
        }
    }
}

impl core::error::Error for HierarchyError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Malformed { .. } => None,
            Self::TooMany(inner) => Some(inner),
        }
    }
}

impl From<TooManyElements> for HierarchyError {
    fn from(inner: TooManyElements) -> Self {
        Self::TooMany(inner)
    }
}

/// What a kind of device is called, and what it can be told to do.
///
/// Object-safe on purpose: a tool that handles whichever device is plugged in
/// holds a `&dyn Platform` chosen at runtime.
pub trait Platform: Send + Sync {
    /// How this platform is named in logs and prompts.
    fn name(&self) -> &'static str;

    /// The operations this platform supports.
    ///
    /// A catalog offers exactly these, so a platform that lacks an operation
    /// never presents it as a choice. iOS has no system back gesture, for
    /// instance, and offering one would invite a decision the device cannot
    /// carry out.
    fn operations(&self) -> &'static [Operation];
}
