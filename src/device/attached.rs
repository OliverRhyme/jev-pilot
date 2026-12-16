//! The devices a command could drive, and which one it does.

use core::fmt;

/// A device attached to, or running on, this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Attached {
    /// An Android device adb can reach.
    Android {
        /// Its serial.
        serial: Box<str>,
    },
    /// An iOS Simulator that is running.
    Simulator {
        /// Its id.
        id: Box<str>,
        /// What Xcode calls it.
        name: Box<str>,
    },
}

/// The line `devices` prints: what `--device` takes, and then what it is.
impl fmt::Display for Attached {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Android { serial } => write!(f, "{serial}  Android"),
            Self::Simulator { id, name } => write!(f, "{id}  iOS Simulator ({name})"),
        }
    }
}

/// The device to drive when none was named.
///
/// One needs no naming. Two do: picking one silently would drive whichever
/// happened to be listed first, which is somebody's.
///
/// # Errors
/// Returns what to say when there is none, or more than one.
pub fn choose(mut attached: Vec<Attached>) -> Result<Attached, String> {
    match attached.len() {
        0 => Err(
            "no devices attached and authorised, and no iOS Simulator running; \
                  check `adb devices`, or start a Simulator"
                .to_owned(),
        ),
        1 => Ok(attached.remove(0)),
        many => Err(format!(
            "{many} devices attached; name one with --device (see `jev-pilot devices`)"
        )),
    }
}
