//! The engine seam: the one trait a browser engine implements, and its first
//! implementation, over the Chrome DevTools Protocol.
//!
//! An engine reads the driven tab into a [`PageRead`] and carries out
//! [`BrowserCommand`]s, which name rows by the opaque [`NodeKey`]s it issued
//! and tabs by its [`TabKey`]s. A second engine (WebDriver BiDi, say) is a new
//! implementation producing the same page read.
//!
//! [`CdpEngine`] makes every decision from replies it has parsed, so it is
//! driven in tests over a scripted [`Wire`]; only [`Socket`](super::transport::Socket)
//! touches a browser.

use crate::act::Direction;
use crate::browser::cdp::Event;
use crate::browser::input;
use crate::browser::read::{self, KeyParts, Loaders, OwnedTabs, RawRead, ReadError};
use crate::browser::transport::{Connection, TransportError, Waited, Wire};
use crate::platform::page::{PageRead, PageTab, Viewport};
use crate::snapshot::{Dialog, DialogKind, NodeKey, Point, TabKey};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// How a JavaScript dialog is answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogAnswer {
    /// Accept it; a prompt takes these words.
    Accept(Option<Box<str>>),
    /// Dismiss it.
    Dismiss,
}

/// One thing an engine can do to the driven tab.
///
/// The engine's own vocabulary: translating the crate's `Command` into it is
/// the browser device's job, so engines know nothing of the loop.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BrowserCommand {
    /// Click the row's node, at this point if it is still the node there.
    Press {
        /// Where the snapshot chose to click, in viewport CSS pixels.
        at: Point,
        /// The row's node.
        node: NodeKey,
    },
    /// Focus the field and replace its contents with these words, or choose
    /// the option they name in a native drop-down.
    Fill {
        /// Where the snapshot chose to click, in viewport CSS pixels.
        at: Point,
        /// The field's node.
        node: NodeKey,
        /// What it should hold.
        text: Box<str>,
    },
    /// Press Enter in the focused field.
    Submit,
    /// Scroll most of a view in this direction.
    Scroll(Direction),
    /// Go back one page in the tab's history.
    Back,
    /// Load this address in the tab.
    Navigate(Box<str>),
    /// Drive another tab the run owns.
    SwitchTab(TabKey),
    /// Answer the dialog that is open.
    Dialog(DialogAnswer),
    /// Let the page finish what it is doing.
    Settle,
}

/// A browser engine: what a browser device drives.
///
/// Implementations release the browser (detach, close the connection) when
/// dropped.
pub trait BrowserEngine {
    /// What can go wrong talking to the browser.
    type Error: core::error::Error;

    /// Read the driven tab.
    ///
    /// # Errors
    /// Returns [`Self::Error`] when the tab cannot be read.
    fn read(&mut self) -> Result<PageRead, Self::Error>;

    /// Carry out one command, and let the page settle after it.
    ///
    /// A click the engine decided not to make is not an error: it is reported
    /// by [`outcome`](Self::outcome), and the run goes on.
    ///
    /// # Errors
    /// Returns [`Self::Error`] when the browser cannot be reached or fails
    /// the command.
    fn perform(&mut self, command: &BrowserCommand) -> Result<(), Self::Error>;

    /// What the last command did, as the engine saw it.
    fn outcome(&self) -> Option<&str>;

    /// Whether the last command was refused at click time and never made.
    fn refused(&self) -> bool {
        false
    }

    /// How long the page had gone without a DOM change at the last read.
    fn quiet_for_ms(&self) -> Option<u64> {
        None
    }

    /// The browser's tabs, whether the run owns them or not.
    ///
    /// # Errors
    /// Returns [`Self::Error`] when the browser cannot be reached.
    fn tabs(&mut self) -> Result<Vec<PageTab>, Self::Error>;

    /// Drive this tab from now on.
    ///
    /// # Errors
    /// Returns [`Self::Error`] when the tab cannot be attached to.
    fn select_tab(&mut self, tab: &TabKey) -> Result<(), Self::Error>;
}

/// A wait set in milliseconds by an environment variable, for pages whose
/// loads never report themselves done (a single-page app's own navigation).
fn env_ms(name: &str) -> Option<Duration> {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_millis)
}

/// How long each kind of wait lasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timeouts {
    /// One ordinary call.
    pub call: Duration,
    /// How long a pointer move or a wheel is given to be answered. Chrome
    /// holds both unanswered while the tab is hidden (another tab in front,
    /// or its window minimised or covered), and makes them once it is shown.
    pub held_input: Duration,
    /// How long a command waits for a navigation to start.
    pub navigation_start: Duration,
    /// How long a started navigation is given to load.
    pub load: Duration,
    /// The DOM-quiet window.
    pub quiet_window: Duration,
    /// The longest the DOM-quiet wait lasts.
    pub quiet_cap: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            call: Duration::from_secs(10),
            held_input: Duration::from_secs(2),
            navigation_start: Duration::from_millis(100),
            load: env_ms("JEV_PILOT_LOAD_MS").unwrap_or(Duration::from_secs(3)),
            quiet_window: Duration::from_millis(100),
            quiet_cap: env_ms("JEV_PILOT_QUIET_CAP_MS").unwrap_or(Duration::from_secs(3)),
        }
    }
}

/// What can go wrong driving a browser over the DevTools Protocol.
#[derive(Debug)]
#[non_exhaustive]
pub enum EngineError {
    /// A call failed.
    Transport(TransportError),
    /// A read got no answer. The usual cause is a JavaScript dialog that was
    /// open before the run attached: Chrome does not report it again, and the
    /// page answers nothing until it is closed.
    ReadTimedOut,
    /// The replies of a read could not be understood.
    Read(ReadError),
    /// The tab is not one the run owns.
    NotOwned(TabKey),
    /// The tab is not in the browser.
    NoSuchTab(TabKey),
    /// The browser would not attach to the tab, in its own words: through
    /// the extension these name the cause and its fix, as a managed
    /// Chrome's policy forbidding the site.
    AttachRefused(Box<str>),
    /// Chrome let go of the driven tab, and nothing more can be done in it.
    Detached {
        /// Why: `canceled_by_user`, `target_closed`, `left_allowed_sites`,
        /// Chrome's own word, or `closed` when Chrome's event gave none.
        reason: Box<str>,
        /// Where the tab went, when it left the allowed sites.
        url: Option<Box<str>>,
    },
}

impl core::fmt::Display for EngineError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Transport(e) => e.fmt(f),
            Self::ReadTimedOut => f.write_str(
                "the page did not answer: a JavaScript dialog may be open in this tab; answer it in Chrome",
            ),
            Self::Read(e) => e.fmt(f),
            Self::NotOwned(tab) => write!(f, "tab {} is not one this run owns", tab.as_str()),
            Self::NoSuchTab(tab) => write!(f, "there is no tab {}", tab.as_str()),
            Self::AttachRefused(said) => f.write_str(said),
            Self::Detached { reason, url } => match &**reason {
                "canceled_by_user" => f.write_str(
                    "you pressed Cancel on Chrome's 'started debugging' bar; jev-pilot let go \
                     of every tab",
                ),
                "target_closed" => f.write_str(
                    "the tab was closed, or went to a page extensions may not drive",
                ),
                "closed" => f.write_str("the tab was closed"),
                "left_allowed_sites" => write!(
                    f,
                    "the tab went to {}, which is not on the allowed sites",
                    url.as_deref().map_or("another site", origin)
                ),
                other => write!(f, "Chrome let go of the tab: {other}"),
            },
        }
    }
}

impl core::error::Error for EngineError {}

impl From<TransportError> for EngineError {
    fn from(e: TransportError) -> Self {
        Self::Transport(e)
    }
}

/// Why a call through the driven session did not return a reply.
enum Stop {
    /// A dialog opened, and the page will answer nothing until it is closed.
    Dialog,
    Failed(EngineError),
}

impl From<TransportError> for Stop {
    fn from(e: TransportError) -> Self {
        Self::Failed(e.into())
    }
}

impl From<EngineError> for Stop {
    fn from(e: EngineError) -> Self {
        Self::Failed(e)
    }
}

/// What happened while a command ran, for its outcome line.
#[derive(Debug, Default)]
struct Seen {
    navigated: Option<Box<str>>,
    navigation_started: bool,
    loaded: bool,
    new_tab: Option<Box<str>>,
    dialog: Option<Box<str>>,
}

/// The CDP engine: one flattened session on the driven tab, over one wire.
#[derive(Debug)]
pub struct CdpEngine<W: Wire> {
    connection: Connection<W>,
    timeouts: Timeouts,
    target: Box<str>,
    session: Box<str>,
    owned: OwnedTabs,
    loaders: Loaders,
    viewport: Option<Viewport>,
    /// How far the page was scrolled at the last read, in CSS pixels: Chrome's
    /// hit test takes a point on the page, and a read's boxes are in the
    /// viewport.
    scroll: (f64, f64),
    dialog: Option<Dialog>,
    accepted_alert: Option<Box<str>>,
    outcome: Option<Box<str>>,
    quiet_for_ms: Option<u64>,
    mutations: Option<u64>,
    world: Option<i64>,
    seen: Seen,
    /// Each row of the last read, by node key: its role and its name.
    rows: HashMap<Box<str>, (Box<str>, String)>,
    /// Whether the last command was refused at click time.
    refused: bool,
    /// Why Chrome let go of the driven tab, and where it went, once it has.
    let_go: Option<(Box<str>, Option<Box<str>>)>,
    /// Whether the run holds a WebAuthn virtual authenticator on each tab
    /// it drives.
    authenticator: bool,
}

impl<W: Wire> CdpEngine<W> {
    /// Attach to an existing tab and drive it.
    ///
    /// `opened_by_run` says whether the run created the tab, as against
    /// starting on one the owner had open.
    ///
    /// # Errors
    /// Returns [`EngineError`] when the browser refuses the session.
    pub fn attach(wire: W, tab: &TabKey, opened_by_run: bool) -> Result<Self, EngineError> {
        Self::attach_with(wire, tab, opened_by_run, Timeouts::default())
    }

    /// [`attach`](Self::attach), with other waits.
    ///
    /// # Errors
    /// Returns [`EngineError`] when the browser refuses the session.
    pub fn attach_with(
        wire: W,
        tab: &TabKey,
        opened_by_run: bool,
        timeouts: Timeouts,
    ) -> Result<Self, EngineError> {
        let mut engine = Self {
            connection: Connection::new(wire),
            timeouts,
            target: tab.as_str().into(),
            session: "".into(),
            owned: OwnedTabs::default(),
            loaders: Loaders::default(),
            viewport: None,
            scroll: (0.0, 0.0),
            dialog: None,
            accepted_alert: None,
            outcome: None,
            quiet_for_ms: None,
            mutations: None,
            world: None,
            seen: Seen::default(),
            rows: HashMap::new(),
            refused: false,
            let_go: None,
            authenticator: false,
        };
        // Listed before discovery starts, because discovery reports every tab
        // already open as if it had just been created, opener and all.
        let open_already = engine.browser_call("Target.getTargets", json!({}))?;
        for info in open_already
            .get("targetInfos")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(id) = info.get("targetId").and_then(Value::as_str)
                && id != tab.as_str()
            {
                engine.owned.existed(id);
            }
        }
        engine.browser_call("Target.setDiscoverTargets", json!({"discover": true}))?;
        engine.owned.start_on(tab.as_str(), opened_by_run);
        engine.attach_session(tab.as_str())?;
        Ok(engine)
    }

    /// Hold a WebAuthn virtual authenticator on the driven tab, and on each
    /// tab the run moves to, so a passkey prompt is answered by itself: user
    /// presence and verification succeed, and a passkey made lasts until the
    /// run lets go of the tab.
    ///
    /// One a caller adds from its own DevTools session cannot serve a run:
    /// Chromium disables a tab's virtual environment as any session on it
    /// goes away, and every look and every run lets go when it ends. One held
    /// by the run's own session lives exactly as long as the run.
    ///
    /// # Errors
    /// Returns [`EngineError`] when the browser refuses either call.
    pub fn hold_authenticator(&mut self) -> Result<(), EngineError> {
        self.authenticator = true;
        self.add_authenticator()
    }

    /// Enable WebAuthn on the session and add the authenticator.
    fn add_authenticator(&mut self) -> Result<(), EngineError> {
        let failed = |stop| match stop {
            Stop::Dialog => EngineError::ReadTimedOut,
            Stop::Failed(e) => e,
        };
        self.call("WebAuthn.enable", json!({"enableUI": false}))
            .map_err(failed)?;
        self.call(
            "WebAuthn.addVirtualAuthenticator",
            json!({"options": {
                "protocol": "ctap2",
                "ctap2Version": "ctap2_1",
                "transport": "internal",
                "hasResidentKey": true,
                "hasUserVerification": true,
                "isUserVerified": true,
                "automaticPresenceSimulation": true,
            }}),
        )
        .map_err(failed)?;
        Ok(())
    }

    /// Open a new tab on `url` and drive it.
    ///
    /// # Errors
    /// Returns [`EngineError`] when the browser refuses the tab or the
    /// session.
    pub fn open(wire: W, url: &str) -> Result<Self, EngineError> {
        let mut connection = Connection::new(wire);
        // Made blank and then sent to its address, so its load is waited for
        // as any navigation's is. Created straight at the address, the tab
        // was read before it had committed its navigation: no address, and
        // no rows.
        let created = connection.call(
            "Target.createTarget",
            json!({"url": "about:blank"}),
            None,
            Timeouts::default().call,
        )?;
        let target = created
            .get("targetId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let wire = connection.into_wire();
        let mut engine = Self::attach(wire, &TabKey::new(target), true)?;
        engine.perform(&BrowserCommand::Navigate(url.into()))?;
        Ok(engine)
    }

    /// The wire underneath.
    pub fn wire(&self) -> &W {
        self.connection.wire()
    }

    /// The tab being driven.
    #[must_use]
    pub fn current_tab(&self) -> TabKey {
        TabKey::new(&*self.target)
    }

    /// Close the whole browser, as a run that launched it does at its end.
    ///
    /// # Errors
    /// Returns [`EngineError`] when the browser cannot be reached.
    pub fn close_browser(&mut self) -> Result<(), EngineError> {
        self.connection.send("Browser.close", json!({}), None)?;
        Ok(())
    }

    fn attach_session(&mut self, target: &str) -> Result<(), EngineError> {
        let attached = self
            .browser_call(
                "Target.attachToTarget",
                json!({"targetId": target, "flatten": true}),
            )
            .map_err(|e| match e {
                EngineError::Transport(TransportError::Refused { error, .. }) => {
                    EngineError::AttachRefused(error.message)
                }
                other => other,
            })?;
        let session = attached
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        self.session = session.into();
        self.target = target.into();
        self.world = None;
        self.dialog = None;
        self.viewport = None;
        self.scroll = (0.0, 0.0);
        // A tab under a dialog that opened before the run attached answers
        // nothing, Page.enable included, and Chrome never reports the dialog.
        self.call("Page.enable", json!({}))
            .map_err(|stop| match stop {
                Stop::Dialog
                | Stop::Failed(EngineError::Transport(TransportError::Timeout { .. })) => {
                    EngineError::ReadTimedOut
                }
                Stop::Failed(e) => e,
            })?;
        Ok(())
    }

    /// A call to the browser itself, outside any tab's session.
    fn browser_call(&mut self, method: &str, params: Value) -> Result<Value, EngineError> {
        if let Some(error) = self.let_go_error() {
            return Err(error);
        }
        let value = self
            .connection
            .call(method, params, None, self.timeouts.call)?;
        self.pump();
        Ok(value)
    }

    /// A call to the driven tab, given up as soon as a dialog opens that
    /// needs an answer. An alert is answered on the spot and the wait goes on.
    fn call(&mut self, method: &str, params: Value) -> Result<Value, Stop> {
        self.call_within(method, params, self.timeouts.call)
    }

    fn call_within(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, Stop> {
        if let Some(error) = self.let_go_error() {
            return Err(Stop::Failed(error));
        }
        let id = self.connection.send(method, params, Some(&self.session))?;
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let waited = self.connection.wait(id, method, left, &|event: &Event| {
                matches!(
                    &*event.method,
                    "Page.javascriptDialogOpening" | "Target.detachedFromTarget"
                )
            });
            match waited {
                Ok(Waited::Reply(value)) => {
                    self.pump();
                    return Ok(value);
                }
                Ok(Waited::Interrupted) => {
                    self.pump();
                    if let Some(error) = self.let_go_error() {
                        return Err(Stop::Failed(error));
                    }
                    if self.dialog.is_some() {
                        return Err(Stop::Dialog);
                    }
                }
                Err(e) => {
                    self.pump();
                    return Err(e.into());
                }
            }
        }
    }

    /// Handle every queued event.
    fn pump(&mut self) {
        for event in self.connection.take_events() {
            self.handle(&event);
        }
    }

    /// The error every call ends with once Chrome has let go of the tab.
    fn let_go_error(&self) -> Option<EngineError> {
        self.let_go
            .as_ref()
            .map(|(reason, url)| EngineError::Detached {
                reason: reason.clone(),
                url: url.clone(),
            })
    }

    fn ours(&self, event: &Event) -> bool {
        event.session.as_deref() == Some(&*self.session)
    }

    fn handle(&mut self, event: &Event) {
        let p = &event.params;
        let str_of = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or_default();
        match &*event.method {
            "Page.javascriptDialogOpening" if self.ours(event) => {
                let message: Box<str> = str_of("message").into();
                self.seen.dialog = Some(message.clone());
                let kind = match str_of("type") {
                    "alert" => None,
                    "prompt" => Some(DialogKind::Prompt),
                    "beforeunload" => Some(DialogKind::BeforeUnload),
                    _ => Some(DialogKind::Confirm),
                };
                match kind {
                    // An alert has one button; answering it is all a person
                    // could do. Sent without waiting: this may run while
                    // another call's reply is awaited.
                    None => {
                        let _ = self.connection.send(
                            "Page.handleJavaScriptDialog",
                            json!({"accept": true}),
                            Some(&self.session),
                        );
                        self.accepted_alert = Some(message);
                    }
                    Some(kind) => {
                        let default_prompt = (kind == DialogKind::Prompt)
                            .then(|| str_of("defaultPrompt"))
                            .filter(|d| !d.is_empty())
                            .map(Into::into);
                        self.dialog = Some(Dialog {
                            kind,
                            message,
                            default_prompt,
                        });
                    }
                }
            }
            "Page.javascriptDialogClosed" if self.ours(event) => self.dialog = None,
            "Page.frameStartedLoading"
                if self.ours(event) && str_of("frameId") == &*self.target =>
            {
                self.seen.navigation_started = true;
            }
            "Page.frameNavigated" if self.ours(event) => {
                let frame = p.get("frame").cloned().unwrap_or_default();
                if frame.get("parentId").is_none() {
                    self.seen.navigation_started = true;
                    let url = frame.get("url").and_then(Value::as_str).unwrap_or_default();
                    self.seen.navigated = Some(origin(url).into());
                    self.world = None;
                }
            }
            "Page.loadEventFired" if self.ours(event) => self.seen.loaded = true,
            // Chrome's own event gives no reason; a tab let go of without
            // one, with no extension between, was closed.
            "Target.detachedFromTarget" if str_of("sessionId") == &*self.session => {
                let reason = Some(str_of("reason"))
                    .filter(|r| !r.is_empty())
                    .unwrap_or("closed");
                let url = Some(str_of("url"))
                    .filter(|u| !u.is_empty())
                    .map(Into::into);
                self.let_go = Some((reason.into(), url));
            }
            // Only a tab created while the run watches can be the run's; a
            // change to a tab says nothing about who it belongs to.
            "Target.targetCreated" => {
                let info = p.get("targetInfo").cloned().unwrap_or_default();
                let id = info
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if info.get("type").and_then(Value::as_str) != Some("page") || id.is_empty() {
                    return;
                }
                let known = self.owned.owns(id);
                let opener = info.get("openerId").and_then(Value::as_str);
                if self.owned.adopt(id, opener) && !known {
                    let title = info
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let url = info.get("url").and_then(Value::as_str).unwrap_or_default();
                    let shown = if title.is_empty() { url } else { title };
                    self.seen.new_tab = Some(shown.into());
                }
            }
            "Target.targetDestroyed" => self.owned.forget(str_of("targetId")),
            _ => {}
        }
    }

    /// A read made of the dialog alone, when the page is blocked under one
    /// and would answer nothing.
    fn dialog_read(&mut self) -> Result<PageRead, EngineError> {
        let targets = self.browser_call("Target.getTargets", json!({}))?;
        let info = targets
            .get("targetInfos")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|t| t.get("targetId").and_then(Value::as_str) == Some(&*self.target));
        let field = |k: &str| {
            info.and_then(|t| t.get(k))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into()
        };
        let tabs = read::owned_tabs(&targets, &self.owned);
        Ok(PageRead {
            url: field("url"),
            title: field("title"),
            viewport: self.viewport.unwrap_or(Viewport {
                width: 0.0,
                height: 0.0,
            }),
            dialog: self.dialog.clone(),
            accepted_alert: self.accepted_alert.take(),
            tabs,
            current: Some(TabKey::new(&*self.target)),
            unreadable_frames: 0,
            nodes: Vec::new(),
        })
    }

    fn full_read(&mut self) -> Result<PageRead, Stop> {
        let frame_tree = self.read_call("Page.getFrameTree", json!({}))?;
        let mut ax_trees = vec![(
            self.target.clone(),
            self.read_call(
                "Accessibility.getFullAXTree",
                json!({"frameId": &*self.target}),
            )?,
        )];
        let mut unreadable_frames = 0;
        for frame in read::child_frames(&frame_tree) {
            // A frame in another process has its own target; its tree is not
            // reachable from this session, and it is left out and counted.
            match self.call("Accessibility.getFullAXTree", json!({"frameId": frame})) {
                Ok(tree) => ax_trees.push((frame.into(), tree)),
                Err(Stop::Dialog) => return Err(Stop::Dialog),
                Err(Stop::Failed(_)) => unreadable_frames += 1,
            }
        }
        let snapshot = self.read_call(
            "DOMSnapshot.captureSnapshot",
            json!({"computedStyles": [], "includePaintOrder": true, "includeDOMRects": true}),
        )?;
        let layout_metrics = self.read_call("Page.getLayoutMetrics", json!({}))?;
        self.scroll = page_offset(&layout_metrics).unwrap_or((0.0, 0.0));
        let targets = self.browser_call("Target.getTargets", json!({}))?;
        let raw = RawRead {
            frame_tree,
            ax_trees,
            snapshot,
            layout_metrics,
            targets,
        };
        let mut read = read::translate(&raw, &self.target, &self.owned, &mut self.loaders)
            .map_err(EngineError::Read)?;
        if let Some((quiet, mutations)) = self.watch(input::QUIET_NOW, &[], false) {
            self.quiet_for_ms = Some(quiet);
            self.mutations = Some(mutations);
        }
        read.unreadable_frames = unreadable_frames;
        read.accepted_alert = self.accepted_alert.take();
        read.dialog.clone_from(&self.dialog);
        self.viewport = Some(read.viewport);
        self.rows = read
            .nodes
            .iter()
            .map(|n| (n.key.as_str().into(), (n.role.clone(), squash(&n.name))))
            .collect();
        Ok(read)
    }

    /// A call made while reading, where no answer means a blocked page.
    fn read_call(&mut self, method: &str, params: Value) -> Result<Value, Stop> {
        self.call(method, params).map_err(|stop| match stop {
            Stop::Failed(EngineError::Transport(TransportError::Timeout { .. })) => {
                Stop::Failed(EngineError::ReadTimedOut)
            }
            other => other,
        })
    }

    /// Call one of the watch's fixed scripts, with `numbers` as its
    /// arguments, in the isolated world, making the world first if this
    /// document has none. `None` when the page would
    /// not answer; the watch is a help, never a requirement.
    fn watch(&mut self, script: &str, numbers: &[u64], wait: bool) -> Option<(u64, u64)> {
        for _ in 0..2 {
            let context = if let Some(context) = self.world {
                context
            } else {
                let made = self
                    .call(
                        "Page.createIsolatedWorld",
                        json!({"frameId": &*self.target, "worldName": "jev-pilot", "grantUniveralAccess": false}),
                    )
                    .ok()?;
                let context = made.get("executionContextId").and_then(Value::as_i64)?;
                self.world = Some(context);
                context
            };
            let arguments: Vec<Value> = numbers.iter().map(|n| json!({"value": n})).collect();
            let mut params = json!({
                "functionDeclaration": script,
                "executionContextId": context,
                "arguments": arguments,
                "returnByValue": true,
            });
            let timeout = if wait {
                params["awaitPromise"] = true.into();
                self.timeouts.quiet_cap + self.timeouts.call
            } else {
                self.timeouts.call
            };
            match self.call_within("Runtime.callFunctionOn", params, timeout) {
                Ok(answer) => {
                    let value = answer.pointer("/result/value")?;
                    return Some((
                        value.get("quiet").and_then(Value::as_u64)?,
                        value.get("mutations").and_then(Value::as_u64)?,
                    ));
                }
                // The document went away with its world; make a new one.
                Err(Stop::Failed(EngineError::Transport(TransportError::Refused { .. }))) => {
                    self.world = None;
                }
                Err(_) => return None,
            }
        }
        None
    }

    /// Wait for a navigation to start, then for it to load, then for the DOM
    /// to go quiet.
    fn settle(&mut self) {
        let start = Instant::now() + self.timeouts.navigation_start;
        while !self.seen.navigation_started && self.dialog.is_none() {
            let left = start.saturating_duration_since(Instant::now());
            match self.connection.next_event(left) {
                Ok(Some(event)) => self.handle(&event),
                _ => break,
            }
        }
        if self.seen.navigation_started {
            let load = Instant::now() + self.timeouts.load;
            while !self.seen.loaded && self.dialog.is_none() {
                let left = load.saturating_duration_since(Instant::now());
                match self.connection.next_event(left) {
                    Ok(Some(event)) => self.handle(&event),
                    _ => break,
                }
            }
        }
        if self.dialog.is_some() {
            return;
        }
        let window = u64::try_from(self.timeouts.quiet_window.as_millis()).unwrap_or(u64::MAX);
        let cap = u64::try_from(self.timeouts.quiet_cap.as_millis()).unwrap_or(u64::MAX);
        let before = self.mutations;
        if let Some((quiet, mutations)) = self.watch(input::QUIET_WITHIN, &[window, cap], true) {
            self.quiet_for_ms = Some(quiet);
            self.mutations = Some(mutations);
            if before == Some(mutations) && self.seen.navigated.is_none() {
                self.outcome.get_or_insert_with(|| "nothing changed".into());
            }
        }
    }

    /// Check a row is still the node at the point to click, scrolling it into
    /// view first if it was off screen, and click it if so. `Err` carries why
    /// the click was not made.
    fn press(&mut self, at: Point, node: &NodeKey) -> Result<Result<(), Box<str>>, Stop> {
        let (x, y) = match self.aim(at, node)? {
            Ok(point) => point,
            Err(reason) => return Ok(Err(reason)),
        };
        let [moved, pressed, released] = input::click(x, y);
        // A move Chrome holds does not stop the click: it answers the press
        // and the release at once, hidden tab or not.
        let held = self.timeouts.held_input;
        self.input("Input.dispatchMouseEvent", moved, held)?;
        let call = self.timeouts.call;
        let pressed = self.input("Input.dispatchMouseEvent", pressed, call)?;
        let released = self.input("Input.dispatchMouseEvent", released, call)?;
        if !(pressed && released) {
            self.outcome = Some("the tap was sent, but Chrome did not confirm it in time".into());
        }
        Ok(Ok(()))
    }

    /// Send one input event; `false` when Chrome did not answer it within
    /// `timeout`. That is an outcome of the command, never the end of the
    /// run: the event was sent, and Chrome may still make it.
    fn input(&mut self, method: &str, event: Value, timeout: Duration) -> Result<bool, Stop> {
        match self.call_within(method, event, timeout) {
            Ok(_) => Ok(true),
            Err(Stop::Failed(EngineError::Transport(TransportError::Timeout { .. }))) => Ok(false),
            Err(stop) => Err(stop),
        }
    }

    /// Send key events, saying so in the outcome if Chrome did not answer
    /// one of them in time.
    fn keys(
        &mut self,
        events: impl IntoIterator<Item = (&'static str, Value)>,
    ) -> Result<(), Stop> {
        let mut answered = true;
        for (method, event) in events {
            answered &= self.input(method, event, self.timeouts.call)?;
        }
        if !answered {
            self.outcome =
                Some("the keys were sent, but Chrome did not confirm them in time".into());
        }
        Ok(())
    }

    /// The point at which the row is the node drawn, after checking the page
    /// is the document that was read and scrolling an off-screen row into
    /// view. `Err` carries why nothing should be done to it.
    fn aim(&mut self, at: Point, node: &NodeKey) -> Result<Result<(f64, f64), Box<str>>, Stop> {
        let Some(parts) = KeyParts::parse(node) else {
            return Ok(Err("the row is not one this browser read".into()));
        };
        let Some((frame, loader)) = self
            .loaders
            .get(parts.document)
            .map(|(f, l)| (f.to_owned(), l.to_owned()))
        else {
            return Ok(Err("the row is not one this browser read".into()));
        };
        let tree = self.call("Page.getFrameTree", json!({}))?;
        let current = read::frame_loaders(&tree)
            .into_iter()
            .find(|(f, _)| *f == frame)
            .map(|(_, l)| l);
        if current.as_deref() != Some(loader.as_str()) {
            return Ok(Err("the page has changed since it was read".into()));
        }

        let off = self.viewport.is_none_or(|v| input::off_screen(at, v));
        let mut scroll = self.scroll;
        let (x, y) = if off {
            let target = json!({"backendNodeId": parts.backend});
            if gone(self.call("DOM.scrollIntoViewIfNeeded", target.clone()))?.is_none() {
                return Ok(Err("the row is no longer on the page".into()));
            }
            let measured = gone(self.call("DOM.getBoxModel", target))?;
            let Some(point) = measured.as_ref().and_then(input::centre) else {
                return Ok(Err("the row is no longer on the page".into()));
            };
            // Scrolling it into view moved the page.
            scroll = self.scrolled()?.unwrap_or((0.0, 0.0));
            point
        } else {
            (f64::from(at.x), f64::from(at.y))
        };
        // Chrome's hit test takes whole pixels, and refuses a fraction.
        let (x, y) = (x.round(), y.round());

        // Chrome's hit test takes the point from the top of the page, not of
        // the viewport, so the scroll is added. Looked for at the viewport
        // point, a small scroll found whatever was drawn that far above the
        // row and called it covering the row (a paragraph 176px up, on a page
        // loaded at an anchor); a large one found nothing (books.toscrape.com's
        // "next", 2514px down). The viewport point is still tried when the
        // page point finds nothing, for a build that reads it the other way.
        let (left, top) = scroll;
        let mut hit = self.node_at(x + left, y + top)?;
        if hit.is_none() && (left, top) != (0.0, 0.0) {
            hit = self.node_at(x, y)?;
        }
        let Some(hit) = hit else {
            return Ok(Err("nothing is drawn where it is".into()));
        };
        if hit != parts.backend {
            match self.object(parts.backend)? {
                // The node read is gone: the page redrew the row after it was
                // read, as GitHub does to its star button when the count
                // changes. What is drawn there now is the same control when
                // exactly one node at the point looks like the row did.
                None if self.redrawn_at(hit, node)? => {}
                None => return Ok(Err("the row was replaced since the page was read".into())),
                Some(row) => {
                    if let Some(what) = self.covering(&row, hit)? {
                        return Ok(Err(format!("{what} covers it").into()));
                    }
                }
            }
        }
        Ok(Ok((x, y)))
    }

    /// The node drawn at a point, by Chrome's hit test; `None` when it finds
    /// none there.
    fn node_at(&mut self, x: f64, y: f64) -> Result<Option<i64>, Stop> {
        // What has `pointer-events: none` is passed over, as a real click
        // passes through it: YouTube lays such a ripple layer over every
        // result.
        let hit = self.call(
            "DOM.getNodeForLocation",
            json!({"x": pixel(x), "y": pixel(y), "includeUserAgentShadowDOM": false, "ignorePointerEventsNone": false}),
        );
        match hit {
            Ok(hit) => Ok(hit.get("backendNodeId").and_then(Value::as_i64)),
            Err(Stop::Dialog) => Err(Stop::Dialog),
            Err(Stop::Failed(_)) => Ok(None),
        }
    }

    /// How far the page is scrolled, in CSS pixels; `None` when Chrome does
    /// not say.
    fn scrolled(&mut self) -> Result<Option<(f64, f64)>, Stop> {
        let metrics = gone(self.call("Page.getLayoutMetrics", json!({})))?;
        Ok(metrics.as_ref().and_then(page_offset))
    }

    /// Whether exactly one node at the point, the hit or one of its
    /// accessibility ancestors, has the role and name `node` was read with.
    fn redrawn_at(&mut self, hit: i64, node: &NodeKey) -> Result<bool, Stop> {
        let Some((role, name)) = self.rows.get(node.as_str()).cloned() else {
            return Ok(false);
        };
        let tree = gone(self.call(
            "Accessibility.getPartialAXTree",
            json!({"backendNodeId": hit, "fetchRelatives": true}),
        ))?;
        Ok(tree.is_some_and(|tree| look_alikes(&tree, hit, &role, &name) == 1))
    }

    /// `None` when the hit node is inside the row's, else what it is.
    fn covering(&mut self, row_object: &str, hit: i64) -> Result<Option<Box<str>>, Stop> {
        let Some(hit_object) = self.object(hit)? else {
            return Ok(Some("something else".into()));
        };
        let answer = self.call(
            "Runtime.callFunctionOn",
            json!({
                "objectId": row_object,
                "functionDeclaration": input::CONTAINS,
                "arguments": [{"objectId": hit_object}],
                "returnByValue": true,
            }),
        );
        let answer = match answer {
            Ok(answer) => answer,
            Err(Stop::Dialog) => return Err(Stop::Dialog),
            // The two nodes are in different frames, so one cannot be inside
            // the other.
            Err(Stop::Failed(_)) => return Ok(Some("something in another frame".into())),
        };
        let value = answer.pointer("/result/value").cloned().unwrap_or_default();
        if value.get("inside").and_then(Value::as_bool) == Some(true) {
            return Ok(None);
        }
        let what = value
            .get("what")
            .and_then(Value::as_str)
            .unwrap_or("something else");
        Ok(Some(what.into()))
    }

    /// A handle on a node for page script, or `None` if it is gone.
    fn object(&mut self, backend: i64) -> Result<Option<String>, Stop> {
        match self.call("DOM.resolveNode", json!({"backendNodeId": backend})) {
            Ok(resolved) => Ok(resolved
                .pointer("/object/objectId")
                .and_then(Value::as_str)
                .map(str::to_owned)),
            Err(Stop::Dialog) => Err(Stop::Dialog),
            Err(Stop::Failed(EngineError::Transport(TransportError::Refused { .. }))) => Ok(None),
            Err(Stop::Failed(e)) => Err(Stop::Failed(e)),
        }
    }

    fn fill(&mut self, at: Point, node: &NodeKey, text: &str) -> Result<(), Stop> {
        let Some(parts) = KeyParts::parse(node) else {
            self.outcome =
                Some("the tap was not made: the row is not one this browser read".into());
            self.refused = true;
            return Ok(());
        };
        let described = self.call("DOM.describeNode", json!({"backendNodeId": parts.backend}));
        let set_whole = match &described {
            Ok(d) => input::set_whole(d),
            Err(Stop::Dialog) => return Err(Stop::Dialog),
            Err(Stop::Failed(_)) => None,
        };
        if let Some(kind) = set_whole {
            let nothing = match kind {
                input::SetWhole::Select => "nothing was chosen",
                input::SetWhole::Date => "nothing was set",
            };
            // Checked as a tap is, though nothing is clicked: on a page that
            // has been replaced the node id may name another control, and one
            // that is covered is not one a person could change.
            if let Err(reason) = self.aim(at, node)? {
                self.outcome = Some(format!("{nothing}: {reason}").into());
                self.refused = true;
                return Ok(());
            }
            let Some(object) = self.object(parts.backend)? else {
                self.outcome =
                    Some("the tap was not made: the row is no longer on the page".into());
                self.refused = true;
                return Ok(());
            };
            let answer = self.call(
                "Runtime.callFunctionOn",
                json!({
                    "objectId": object,
                    "functionDeclaration": match kind {
                        input::SetWhole::Select => input::SELECT_OPTION,
                        input::SetWhole::Date => input::SET_VALUE,
                    },
                    "arguments": [{"value": text}],
                    "returnByValue": true,
                }),
            )?;
            let value = answer.pointer("/result/value").cloned().unwrap_or_default();
            self.outcome = Some(match kind {
                input::SetWhole::Select => input::select_outcome(&value, text),
                input::SetWhole::Date => input::set_outcome(&value, text),
            });
            return Ok(());
        }
        if let Err(reason) = self.press(at, node)? {
            self.outcome = Some(format!("the tap was not made: {reason}").into());
            self.refused = true;
            return Ok(());
        }
        let typed = input::select_all()
            .map(|event| ("Input.dispatchKeyEvent", event))
            .into_iter()
            .chain([("Input.insertText", json!({"text": text}))]);
        self.keys(typed)?;
        if let Some(object) = self.object(parts.backend)? {
            let answer = self.call(
                "Runtime.callFunctionOn",
                json!({"objectId": object, "functionDeclaration": input::READ_VALUE, "returnByValue": true}),
            )?;
            let value = answer.pointer("/result/value").cloned().unwrap_or_default();
            let line = if value.get("password").and_then(Value::as_bool) == Some(true) {
                "the field now holds what was typed".to_owned()
            } else {
                let held = value
                    .get("value")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                format!("the field now holds \u{201c}{held}\u{201d}")
            };
            self.outcome = Some(line.into());
        }
        Ok(())
    }

    fn run(&mut self, command: &BrowserCommand) -> Result<(), Stop> {
        match command {
            BrowserCommand::Press { at, node } => {
                if let Err(reason) = self.press(*at, node)? {
                    self.outcome = Some(format!("the tap was not made: {reason}").into());
                    self.refused = true;
                }
            }
            BrowserCommand::Fill { at, node, text } => self.fill(*at, node, text)?,
            BrowserCommand::Submit => {
                self.keys(input::enter().map(|event| ("Input.dispatchKeyEvent", event)))?;
            }
            BrowserCommand::Scroll(direction) => {
                let viewport = if let Some(v) = self.viewport {
                    v
                } else {
                    let metrics = self.call("Page.getLayoutMetrics", json!({}))?;
                    let v = metrics
                        .get("cssVisualViewport")
                        .cloned()
                        .unwrap_or_default();
                    Viewport {
                        width: v.get("clientWidth").and_then(Value::as_f64).unwrap_or(0.0),
                        height: v.get("clientHeight").and_then(Value::as_f64).unwrap_or(0.0),
                    }
                };
                let wheel = input::wheel(viewport, *direction);
                let held = self.timeouts.held_input;
                if !self.input("Input.dispatchMouseEvent", wheel, held)? {
                    self.outcome = Some(
                        "Chrome has not scrolled yet: it holds a scroll while the tab is hidden \
                         behind another tab or window, and makes it once the tab is shown"
                            .into(),
                    );
                }
            }
            BrowserCommand::Back => {
                let history = self.call("Page.getNavigationHistory", json!({}))?;
                let current = history
                    .get("currentIndex")
                    .and_then(Value::as_u64)
                    .and_then(|i| usize::try_from(i).ok())
                    .unwrap_or(0);
                let previous = current.checked_sub(1).and_then(|i| {
                    history
                        .get("entries")
                        .and_then(Value::as_array)
                        .and_then(|e| e.get(i))
                        .and_then(|e| e.get("id"))
                        .cloned()
                });
                match previous {
                    Some(entry) => {
                        self.call("Page.navigateToHistoryEntry", json!({"entryId": entry}))?;
                    }
                    None => {
                        self.outcome =
                            Some("nothing changed: there is no earlier page in this tab".into());
                    }
                }
            }
            BrowserCommand::Navigate(url) => {
                let answer = self.call("Page.navigate", json!({"url": &**url}))?;
                if let Some(error) = answer
                    .get("errorText")
                    .and_then(Value::as_str)
                    .filter(|e| !e.is_empty())
                {
                    self.outcome = Some(format!("the page did not load: {error}").into());
                }
            }
            BrowserCommand::SwitchTab(tab) => {
                if !self.owned.owns(tab.as_str()) {
                    return Err(Stop::Failed(EngineError::NotOwned(tab.clone())));
                }
                self.switch_to(tab)?;
            }
            BrowserCommand::Dialog(answer) => {
                if self.dialog.is_none() {
                    self.outcome = Some("nothing changed: no dialog is open".into());
                    return Ok(());
                }
                let params = match answer {
                    DialogAnswer::Accept(Some(words)) => {
                        json!({"accept": true, "promptText": &**words})
                    }
                    DialogAnswer::Accept(None) => json!({"accept": true}),
                    DialogAnswer::Dismiss => json!({"accept": false}),
                };
                self.dialog = None;
                self.call("Page.handleJavaScriptDialog", params)?;
            }
            BrowserCommand::Settle => {}
        }
        Ok(())
    }

    fn switch_to(&mut self, tab: &TabKey) -> Result<(), EngineError> {
        self.browser_call("Target.activateTarget", json!({"targetId": tab.as_str()}))?;
        let old = self.session.clone();
        self.attach_session(tab.as_str())?;
        // The authenticator on the tab left went with that tab's session.
        if self.authenticator {
            self.add_authenticator()?;
        }
        let _ = self
            .connection
            .send("Target.detachFromTarget", json!({"sessionId": &*old}), None);
        Ok(())
    }

    /// The final outcome line, from what was seen while the command ran.
    ///
    /// A refusal stands whatever the page did meanwhile: the tap was never
    /// made, so a navigation seen while settling was not its doing, and
    /// telling the judge it navigated would have it believe the tap worked.
    fn conclude(&mut self) {
        let seen = std::mem::take(&mut self.seen);
        let line = if self.refused {
            self.outcome.take()
        } else if let Some(message) = seen.dialog {
            Some(format!("a dialog opened: {message}").into())
        } else if let Some(title) = seen.new_tab {
            Some(format!("opened a new tab: {title}").into())
        } else if let Some(origin) = seen.navigated {
            Some(format!("navigated to {origin}").into())
        } else {
            self.outcome.take()
        };
        self.outcome = line;
    }
}

/// How far a page is scrolled, in CSS pixels, from `Page.getLayoutMetrics`.
fn page_offset(metrics: &Value) -> Option<(f64, f64)> {
    let at = metrics.get("cssVisualViewport")?;
    Some((at.get("pageX")?.as_f64()?, at.get("pageY")?.as_f64()?))
}

/// A viewport coordinate already rounded, as the whole number Chrome's hit
/// test takes.
#[allow(clippy::cast_possible_truncation)]
fn pixel(rounded: f64) -> i64 {
    // A viewport is far smaller than i64, so nothing is truncated.
    rounded as i64
}

/// A call's reply, or `None` when it failed because its node is gone.
fn gone(result: Result<Value, Stop>) -> Result<Option<Value>, Stop> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(Stop::Failed(EngineError::Transport(TransportError::Refused { .. }))) => Ok(None),
        Err(stop) => Err(stop),
    }
}

/// How many nodes on the way up from `hit` through its accessibility
/// ancestors, in a `getPartialAXTree` reply, have this role and name. Its
/// siblings and children, which the reply also holds, are not counted.
fn look_alikes(tree: &Value, hit: i64, role: &str, name: &str) -> usize {
    let nodes: Vec<&Value> = tree
        .get("nodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .collect();
    let by_id = |id: &Value| nodes.iter().copied().find(|n| n.get("nodeId") == Some(id));
    let mut at = nodes
        .iter()
        .copied()
        .find(|n| n.get("backendDOMNodeId").and_then(Value::as_i64) == Some(hit));
    let mut count = 0;
    let mut steps = 0;
    while let Some(node) = at {
        let ignored = node.get("ignored").and_then(Value::as_bool) == Some(true);
        let text = |field: &str| {
            node.pointer(&format!("/{field}/value"))
                .and_then(Value::as_str)
                .unwrap_or_default()
        };
        if !ignored && text("role") == role && squash(text("name")) == name {
            count += 1;
        }
        // A malformed reply whose parents loop is walked no further than the
        // reply is long.
        steps += 1;
        if steps > nodes.len() {
            break;
        }
        at = node.get("parentId").and_then(by_id);
    }
    count
}

/// Whitespace collapsed to single spaces.
fn squash(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The scheme, host and port of an address.
fn origin(url: &str) -> &str {
    let Some(scheme_end) = url.find("://") else {
        return url;
    };
    let rest = &url[scheme_end + 3..];
    let end = rest
        .find(['/', '?', '#'])
        .map_or(url.len(), |i| scheme_end + 3 + i);
    &url[..end]
}

impl<W: Wire> BrowserEngine for CdpEngine<W> {
    type Error = EngineError;

    fn read(&mut self) -> Result<PageRead, EngineError> {
        self.pump();
        if let Some(error) = self.let_go_error() {
            return Err(error);
        }
        if self.dialog.is_some() {
            return self.dialog_read();
        }
        match self.full_read() {
            Ok(read) => Ok(read),
            Err(Stop::Dialog) => self.dialog_read(),
            Err(Stop::Failed(e)) => Err(e),
        }
    }

    fn perform(&mut self, command: &BrowserCommand) -> Result<(), EngineError> {
        self.pump();
        if let Some(error) = self.let_go_error() {
            return Err(error);
        }
        self.outcome = None;
        self.refused = false;
        self.seen = Seen::default();
        match self.run(command) {
            Ok(()) => {
                if self.dialog.is_none() {
                    self.settle();
                }
            }
            Err(Stop::Dialog) => {}
            Err(Stop::Failed(e)) => {
                self.seen = Seen::default();
                return Err(e);
            }
        }
        self.conclude();
        Ok(())
    }

    fn outcome(&self) -> Option<&str> {
        self.outcome.as_deref()
    }

    fn refused(&self) -> bool {
        self.refused
    }

    fn quiet_for_ms(&self) -> Option<u64> {
        self.quiet_for_ms
    }

    fn tabs(&mut self) -> Result<Vec<PageTab>, EngineError> {
        let targets = self.browser_call("Target.getTargets", json!({}))?;
        Ok(targets
            .get("targetInfos")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|t| t.get("type").and_then(Value::as_str) == Some("page"))
            .map(|t| {
                let s = |k: &str| t.get(k).and_then(Value::as_str).unwrap_or_default();
                PageTab {
                    key: TabKey::new(s("targetId")),
                    title: s("title").into(),
                    url: s("url").into(),
                    opened_by_run: self.owned.opened_by_run(s("targetId")),
                }
            })
            .collect())
    }

    fn select_tab(&mut self, tab: &TabKey) -> Result<(), EngineError> {
        if !self.tabs()?.iter().any(|t| t.key == *tab) {
            return Err(EngineError::NoSuchTab(tab.clone()));
        }
        self.owned.start_on(tab.as_str(), false);
        self.switch_to(tab)
    }
}

/// Letting go of a tab also tears down its WebAuthn virtual authenticator,
/// whoever added it: Chromium's handler disables the tab's virtual
/// environment as any DevTools session goes away. A socket closed without
/// detaching does the same, so it cannot be avoided here; FIELD-NOTES.md says
/// what a caller holding one does instead.
impl<W: Wire> Drop for CdpEngine<W> {
    fn drop(&mut self) {
        let _ = self.connection.send(
            "Target.detachFromTarget",
            json!({"sessionId": &*self.session}),
            None,
        );
        self.connection.close();
    }
}
