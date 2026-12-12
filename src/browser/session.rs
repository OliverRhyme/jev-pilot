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

use crate::browser::device::BrowserDevice;
use crate::browser::discover::{AttachError, TabChoice, choose_tab, is_chrome, page_tabs};
use crate::browser::engine::{BrowserCommand, BrowserEngine as _, CdpEngine, EngineError};
use crate::browser::launch::{Fresh, LaunchError};
use crate::browser::transport::{Connection, TransportError, Wire};
use crate::cli::{BrowserMode, BrowserTarget};
use crate::device::{Command, Device};
use crate::platform::browser::Browser;
use crate::platform::page::PageTab;
use crate::snapshot::Snapshot;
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

    /// Open or attach to the tab the target names, and drive it through
    /// `platform`.
    ///
    /// Which tab is the tab rule. `--open` on the owner's browser opens a
    /// new tab, so none of the owner's is touched. A browser this run started
    /// has one blank tab, which the run owns: with no `--tab` it is that tab,
    /// sent to the `--open` address if there is one. Otherwise it is the tab
    /// `--tab` names, or the only tab there is, and it is the run's own only
    /// when the run started the browser.
    ///
    /// # Errors
    /// Returns [`SessionError::Tab`] when no single tab is chosen, listing
    /// the tabs by site alone when the target asks, and
    /// [`SessionError::Engine`] when the browser will not open, attach to or
    /// navigate the tab. A started browser is reaped on the way out.
    pub fn drive(
        self,
        target: &BrowserTarget,
        platform: Browser,
    ) -> Result<Session<W, S>, SessionError> {
        let Self {
            wire,
            tabs,
            started,
        } = self;
        let unchosen = |choice| SessionError::Tab {
            choice,
            sites_only: sites_only(target),
        };
        let engine = match (&target.open, started.is_some()) {
            (Some(url), false) => CdpEngine::open(wire, url)?,
            (open, true) if target.tab.is_none() => {
                let tab = choose_tab(&tabs, None).map_err(unchosen)?;
                let mut engine = CdpEngine::attach(wire, &tab.key, true)?;
                if let Some(url) = open {
                    engine.perform(&BrowserCommand::Navigate(url.clone()))?;
                }
                engine
            }
            _ => {
                let tab = choose_tab(&tabs, target.tab.as_deref()).map_err(unchosen)?;
                CdpEngine::attach(wire, &tab.key, started.is_some())?
            }
        };
        Ok(Session {
            device: BrowserDevice::with_platform(engine, platform),
            started,
        })
    }
}

/// Whether the target asks for tabs to be listed by id and site alone.
fn sites_only(target: &BrowserTarget) -> bool {
    matches!(
        target.mode,
        BrowserMode::Attach {
            sites_only: true,
            ..
        } | BrowserMode::Extension { sites_only: true }
    )
}

/// A browser session: the device a run drives, and the browser this run
/// started, if it started one.
///
/// Dropping it asks a started browser to close through the engine, then
/// reaps it, and only after that does the engine let go of its tab: letting
/// go first would cost a round trip to a browser about to close, and the
/// engine's detach to a browser already gone is ignored. A session on the
/// owner's browser closes nothing; the engine only lets go.
pub struct Session<W: Wire, S = Fresh> {
    device: BrowserDevice<CdpEngine<W>>,
    started: Option<S>,
}

impl<W: Wire, S> Session<W, S> {
    /// The driven tab's title and address, for a run's header.
    pub fn describe_tab(&mut self) -> Option<String> {
        let engine = self.device.engine_mut();
        let current = engine.current_tab();
        let tabs = engine.tabs().ok()?;
        let tab = tabs.into_iter().find(|t| t.key == current)?;
        Some(format!("{} — {}", tab.title, tab.url))
    }
}

impl<W: Wire, S> Drop for Session<W, S> {
    fn drop(&mut self) {
        if let Some(started) = self.started.take() {
            let _ = self.device.engine_mut().close_browser();
            drop(started);
        }
    }
}

impl<W: Wire, S> Device for Session<W, S> {
    type Error = <BrowserDevice<CdpEngine<W>> as Device>::Error;

    fn observe(&mut self) -> Result<Snapshot, Self::Error> {
        self.device.observe()
    }

    fn perform(&mut self, command: &Command) -> Result<(), Self::Error> {
        self.device.perform(command)
    }

    fn outcome(&mut self) -> Option<Box<str>> {
        self.device.outcome()
    }

    fn refused(&mut self) -> bool {
        self.device.refused()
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
    /// No single tab is the one the target names.
    Tab {
        /// What was wrong, with the tabs it found.
        choice: TabChoice,
        /// Whether to list those tabs by id and site alone.
        sites_only: bool,
    },
    /// The browser would not open, attach to or navigate the tab.
    Engine(EngineError),
}

impl core::fmt::Display for SessionError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Attach(e) => e.fmt(f),
            Self::Launch(e) => e.fmt(f),
            Self::Transport(e) => e.fmt(f),
            Self::Tab { choice, sites_only } => f.write_str(&choice.listing(*sites_only)),
            Self::Engine(e) => e.fmt(f),
        }
    }
}

impl core::error::Error for SessionError {}

impl From<TransportError> for SessionError {
    fn from(e: TransportError) -> Self {
        Self::Transport(e)
    }
}

impl From<EngineError> for SessionError {
    fn from(e: EngineError) -> Self {
        Self::Engine(e)
    }
}
