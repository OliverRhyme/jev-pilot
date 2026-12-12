//! A browser session: from a wire just opened to the device a run drives.
//!
//! Opening the wire is left to the caller, because it is the part that
//! touches the owner's machine (a port file, Chrome's Allow prompt, a browser
//! started on a throwaway profile) and in attach mode it must happen exactly
//! once: every handshake raises the prompt again. Everything after it is here,
//! in three states a caller passes through in order:
//!
//! - [`Opened`]: a wire to something that has not yet said what it is. The
//!   only thing that may be sent on it is the version question.
//! - [`Proved`]: the other end has said it is Chrome, and its tabs are known.
//!   Listing tabs stops here.
//! - [`Session`]: a tab is driven, as a [`Device`].
//!
//! Each state is reached only from the one before it, so nothing can be typed
//! into a browser that has not said it is Chrome. A browser this run started
//! travels with the wire as `S`, whose `Drop` reaps it; it is closed through
//! the wire first, and it is never closed when the run attached to the owner's
//! browser.

use crate::browser::discover::{AttachError, is_chrome, page_tabs};
use crate::browser::launch::{Fresh, LaunchError};
use crate::browser::transport::{Connection, TransportError, Wire};
use crate::platform::page::PageTab;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::Duration;

/// How long each call made before the engine takes over may take.
const CALL: Duration = Duration::from_secs(10);

/// A wire just opened, and the browser this run started to get it, if any.
///
/// `S` is that started browser: whatever must be undone when the run is
/// over, done by its `Drop`. A caller that handles Ctrl-C itself wraps
/// [`Fresh`] in a type that also forgets what the handler would undo.
pub struct Opened<W, S = Fresh> {
    wire: W,
    started: Option<(S, PathBuf)>,
}

impl<W: Wire, S> Opened<W, S> {
    /// A wire to a browser this run did not start: the owner's, attached to
    /// or reached through the extension. It is only ever let go of.
    pub fn attached(wire: W) -> Self {
        Self {
            wire,
            started: None,
        }
    }

    /// A wire to a browser this run started from `binary`. It is closed and
    /// reaped when the run is over, however it ends.
    pub fn started(wire: W, started: S, binary: PathBuf) -> Self {
        Self {
            wire,
            started: Some((started, binary)),
        }
    }

    /// Ask what is at the other end, before anything else is sent, and list
    /// its tabs once it has said it is Chrome.
    ///
    /// # Errors
    /// Returns [`SessionError::Attach`] when what answered on an attached
    /// wire is not Chrome (a stale port file), [`SessionError::Launch`] when
    /// a browser this run started is not Chrome, naming its binary, and
    /// [`SessionError::Transport`] when a call fails. A started browser is
    /// reaped on the way out.
    pub fn prove(self) -> Result<Proved<W, S>, SessionError> {
        let Self { wire, started } = self;
        let mut connection = Connection::new(wire);
        let version = connection.call("Browser.getVersion", json!({}), None, CALL)?;
        if !is_chrome(&version) {
            let product: Box<str> = version
                .get("product")
                .and_then(Value::as_str)
                .unwrap_or("something unnamed")
                .into();
            return Err(match started {
                Some((_, binary)) => {
                    SessionError::Launch(LaunchError::NotChrome { binary, product })
                }
                None => SessionError::Attach(AttachError::NotChrome { product }),
            });
        }
        let targets = connection.call("Target.getTargets", json!({}), None, CALL)?;
        Ok(Proved {
            wire: connection.into_wire(),
            tabs: page_tabs(&targets),
            started: started.map(|(started, _)| started),
        })
    }
}

/// A wire whose other end has said it is Chrome, with its tabs.
pub struct Proved<W, S = Fresh> {
    wire: W,
    tabs: Vec<PageTab>,
    started: Option<S>,
}

impl<W: Wire, S> Proved<W, S> {
    /// The browser's tabs, as listed when it was proved.
    #[must_use]
    pub fn tabs(&self) -> &[PageTab] {
        &self.tabs
    }

    /// Done with the browser without driving it, as after listing its tabs:
    /// a browser this run started is closed and then reaped, and the owner's
    /// is only let go of.
    pub fn close(self) {
        let Self { wire, started, .. } = self;
        if let Some(started) = started {
            let _ = Connection::new(wire).send("Browser.close", json!({}), None);
            drop(started);
        }
    }
}

/// Why a browser session could not be opened.
#[derive(Debug)]
#[non_exhaustive]
pub enum SessionError {
    /// The browser attached to is not one a run may drive.
    Attach(AttachError),
    /// The browser this run started is not one a run may drive.
    Launch(LaunchError),
    /// A call before the engine took over failed.
    Transport(TransportError),
}

impl core::fmt::Display for SessionError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Attach(e) => e.fmt(f),
            Self::Launch(e) => e.fmt(f),
            Self::Transport(e) => e.fmt(f),
        }
    }
}

impl core::error::Error for SessionError {}

impl From<TransportError> for SessionError {
    fn from(e: TransportError) -> Self {
        Self::Transport(e)
    }
}
