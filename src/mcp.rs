//! An MCP server, so another agent can drive a device or a web browser — and
//! be the second opinion a run escalates to.
//!
//! The interesting part is not the transport. This crate already has the seam
//! an MCP client wants to sit in: a run that cannot decide stops and asks, and
//! anything able to write an answer can answer it. That is the desk, and here
//! the party holding the conversation becomes what answers.
//!
//! The answering is client-driven, and deliberately. MCP has a way for a
//! server to call back into the client's model — `sampling/createMessage` —
//! and SEP-2577 deprecates it, tells new implementations not to adopt it, and
//! names it the most security-sensitive feature of the three it removes,
//! because it lets a server put text of its choosing in front of somebody
//! else's model.
//!
//! That warning is pointed here rather than general. The text this server
//! would be forwarding is whatever an app has drawn on the screen, and the
//! answer coming back moves money. A screen is not a trustworthy author.
//!
//! So the client asks, on its own turn: `run_status` says whether a run is
//! waiting and what it wants, and `answer_run` answers it. The model doing
//! the asking is the second opinion, and it reads the question itself rather
//! than having it pushed at it.
//!
//! Every tool is carried out by running the `jev-pilot` binary rather than by
//! driving the loop in this process. One behaviour, described once: a server
//! that reimplemented the run would drift from the command line it is
//! supposed to be a face for. It also keeps the loop synchronous, which is
//! what it wants to be — a step is observe, judge, act, settle, and each waits
//! on the one before, so there is nothing for a runtime to overlap.

// `#[tool_handler]` writes an async trait method that never awaits, and the
// lint is about code this module does not write.
#![allow(clippy::unused_async_trait_impl)]

use std::sync::{Arc, Mutex};

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{ErrorData, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::cli::{BrowserFlags, BrowserMode, CliError, Invocation, RunRequest};
use crate::desk::{Answered, Attendant, DeskState};
use crate::judgment::Confidence;

/// Which run a call is about, when more than one is going.
#[derive(Debug, Deserialize, serde::Serialize, JsonSchema)]
pub struct Which {
    /// Which run: a device serial, or `browser:extension`, `browser:fresh`
    /// or `browser:attach:<channel>` (`browser:attach:<endpoint>` for a
    /// browser named by its endpoint) for a browser run. Needed only when
    /// more than one run is going.
    pub device: Option<String>,
}

/// A web browser to drive instead of a device.
#[derive(Debug, Deserialize, serde::Serialize, JsonSchema)]
pub struct BrowserArgs {
    /// `extension` drives the owner's running Chrome through the jev-pilot
    /// extension, with no click, within the sites and tabs its policy allows;
    /// `attach` drives it without the extension, and Chrome asks the owner to
    /// click Allow for every tool call; `fresh` starts a browser on a
    /// throwaway profile and asks nobody.
    pub mode: String,
    /// An existing tab to drive: its id, or a piece of its address that only
    /// one tab has.
    pub tab: Option<String>,
    /// An address to open in a new tab and drive. Not with `tab`.
    pub open: Option<String>,
    /// attach: which Chrome — `stable` (the default), `beta`, `dev` or
    /// `canary`.
    pub channel: Option<String>,
    /// attach: a browser websocket (`ws://127.0.0.1:<port>/devtools/browser/<id>`)
    /// to use instead of finding Chrome's.
    pub endpoint: Option<String>,
    /// fresh: the browser binary, when it is not in a usual place.
    pub chrome: Option<String>,
    /// fresh: run without a window.
    pub headless: Option<bool>,
    /// attach, fresh, `start_run` only: the run holds a virtual
    /// authenticator on its tab, which answers passkey prompts by itself. A
    /// passkey made during the run lasts until it ends. Use it rather than
    /// adding an authenticator of your own over DevTools, which Chrome
    /// removes whenever any session lets go of the tab.
    pub webauthn: Option<bool>,
}

/// What looking at a screen takes.
#[derive(Debug, Deserialize, serde::Serialize, JsonSchema)]
pub struct ObserveArgs {
    /// Which device, when more than one is attached: an Android serial, or an
    /// iOS Simulator's id.
    pub device: Option<String>,
    /// A browser tab to look at instead of a device.
    pub browser: Option<BrowserArgs>,
}

/// What listing devices takes.
#[derive(Debug, Deserialize, serde::Serialize, JsonSchema)]
pub struct DevicesArgs {
    /// List this browser's tabs instead of the attached devices.
    pub browser: Option<BrowserArgs>,
}

/// What the helper tool takes.
#[derive(Debug, Deserialize, serde::Serialize, JsonSchema)]
pub struct HelperArgs {
    /// Which Android device, when more than one is attached.
    pub device: Option<String>,
    /// Install and enable it, rather than only reporting.
    pub install: Option<bool>,
}

/// What starting a run takes.
#[derive(Debug, Deserialize, serde::Serialize, JsonSchema)]
pub struct StartArgs {
    /// What to achieve, in plain words. Say what to achieve rather than how to
    /// find the app — pass `app` for that. Put the steps in `plan` rather than
    /// in this sentence, and a PIN in `keys`.
    pub goal: String,
    /// Which device, when more than one is attached: an Android serial, or an
    /// iOS Simulator's id.
    pub device: Option<String>,
    /// A web browser to drive instead of a device.
    pub browser: Option<BrowserArgs>,
    /// For a browser run, further addresses the run may navigate to. The
    /// `open` address is always one of them. This is what `app` is to a phone.
    pub urls: Option<Vec<String>>,
    /// The app package the goal is about. It is brought to the front first,
    /// and the run knows when it has left it.
    pub app: Option<String>,
    /// Claims that must hold before success is believed. Write them about text
    /// that is visible when the run finishes: a claim about something further
    /// down the page can never be confirmed, and the run will walk off a
    /// finished screen still looking for it.
    pub accept: Option<Vec<String>>,
    /// Words to type, keyed by the field they belong in. The key is matched
    /// against whatever the screen calls the field — its hint, its label, its
    /// caption — by containment and ignoring case, so "password" finds
    /// "Password" and "account number" finds "RBGI Account Number". A key that
    /// is exactly one field's label is that field's alone, and the section a
    /// field sits in is looked at only when no field's label holds the key. A
    /// field with nothing supplied stops the run to ask for the words. A password
    /// or one-time code is given as `secret:<name>`, never as itself: the run
    /// looks it up when it types, and it is never shown back.
    pub text: Option<std::collections::BTreeMap<String, String>>,
    /// The goal broken into its steps, in the order the app asks for them.
    /// Each screen is then judged against the next unfinished step instead of
    /// the whole goal, which is far easier to get right: on a transfer form it
    /// raised the right tap from 0.16 to 0.91. Name the screens' own words —
    /// "Tap Confirm to look up the account", "Select the source account".
    pub plan: Option<Vec<String>>,
    /// Items the goal says to leave alone, as they are named on screen
    /// ("P-001"). A row naming one, ignoring case, is never acted on by the
    /// run's own choice: it asks you instead. Say "leave P-001 alone" here,
    /// not only in the goal, where code cannot see it.
    pub avoid: Option<Vec<String>>,
    /// Keys to press in order on a keypad, such as a PIN ("246810"). The run
    /// keeps count of what it has pressed and names the next key, rather than
    /// leaving the model to count. A PIN kept in the Keychain is given as
    /// `secret:<name>`, and its keys are then never named to anyone. The
    /// run does not finish while the keypad waits for more of them, and its
    /// ending says how many went in.
    pub keys: Option<String>,
    /// How many steps before giving up.
    pub steps: Option<u32>,
    /// Below this confidence the run asks rather than acts. Lowering it
    /// loosens ordinary gestures only: ending the run, and leaving the app,
    /// keep their own floor whatever is passed here. Around 0.35 to 0.4 keeps
    /// most runs moving; the default of 0.6 asks often.
    pub floor: Option<f64>,
}

impl BrowserArgs {
    /// The command line's browser flags for this argument.
    ///
    /// The owner's tabs reach another agent here, not the owner, so attach
    /// and extension mode always name them by site alone.
    fn flags(self) -> BrowserFlags {
        let sites_only = matches!(self.mode.as_str(), "attach" | "extension");
        BrowserFlags {
            mode: Some(self.mode),
            channel: self.channel,
            endpoint: self.endpoint,
            chrome: self.chrome,
            headless: self.headless == Some(true),
            webauthn: self.webauthn == Some(true),
            sites_only,
            tab: self.tab,
            open: self.open,
            ..BrowserFlags::default()
        }
    }
}

/// The browser flags for a look at `browser`, if any.
///
/// Each look is a new connection, so in attach mode the owner clicks Allow
/// again; a client gives up long before the command line's two minutes.
fn look_at(browser: Option<BrowserArgs>) -> BrowserFlags {
    let Some(browser) = browser else {
        return BrowserFlags::default();
    };
    let attach = browser.mode == "attach";
    // A look lets go as soon as it has looked, so an authenticator would be
    // gone before any prompt.
    BrowserFlags {
        allow_wait: attach.then_some(ALLOW_WAIT_FOR_A_LOOK),
        webauthn: false,
        ..browser.flags()
    }
}

impl ObserveArgs {
    /// The `observe` this call asks for, checked as the command line would
    /// check it.
    ///
    /// # Errors
    /// Returns what the command line would say about it, such as a device
    /// and a browser both named.
    pub fn invocation(self) -> Result<Invocation, CliError> {
        Invocation::Observe {
            device: self.device,
            browser: look_at(self.browser).target()?,
        }
        .checked()
    }
}

impl DevicesArgs {
    /// The `devices` this call asks for, checked as the command line would
    /// check it.
    ///
    /// # Errors
    /// Returns what the command line would say about its browser.
    pub fn invocation(self) -> Result<Invocation, CliError> {
        Invocation::Devices {
            browser: look_at(self.browser).target()?,
        }
        .checked()
    }
}

impl HelperArgs {
    /// The `helper` this call asks for: a report, or an install only when
    /// asked, because installing puts an app on somebody's phone.
    ///
    /// # Errors
    /// Returns what the command line would say about it.
    pub fn invocation(self) -> Result<Invocation, CliError> {
        Invocation::Helper {
            device: self.device,
            install: self.install == Some(true),
        }
        .checked()
    }
}

impl StartArgs {
    /// The run this call asks for, checked as the command line would check
    /// it, so that a run it would refuse is refused before anything starts.
    ///
    /// # Errors
    /// Returns what the command line would say about the run: a value that
    /// flag does not take, a browser flag of another mode, a device and a
    /// browser both named, a malformed secret reference, a field name
    /// holding `=`.
    pub fn request(self) -> Result<RunRequest, CliError> {
        let Self {
            goal,
            device,
            browser,
            urls,
            app,
            accept,
            text,
            plan,
            avoid,
            keys,
            steps,
            floor,
        } = self;
        let flags = match browser {
            Some(browser) => browser.flags(),
            None => BrowserFlags::default(),
        };
        let browser = BrowserFlags {
            urls: urls.unwrap_or_default(),
            ..flags
        }
        .target()?;
        let mut request = RunRequest {
            device,
            browser,
            app: app.map(Into::into),
            accept: accept.unwrap_or_default(),
            texts: text
                .unwrap_or_default()
                .into_iter()
                .map(|(field, words)| (field.into(), words.into()))
                .collect(),
            plan: plan.unwrap_or_default(),
            avoid: avoid.unwrap_or_default(),
            keys,
            ..RunRequest::new(goal)
        };
        if let Some(steps) = steps {
            request.steps = steps;
        }
        if let Some(floor) = floor {
            request.floor = Confidence::new(floor).ok_or_else(|| CliError::BadValue {
                flag: "--floor",
                got: floor.to_string(),
            })?;
        }
        request.checked()
    }
}

/// What answering a run takes.
#[derive(Debug, Deserialize, serde::Serialize, JsonSchema)]
pub struct AnswerArgs {
    /// Which run, when more than one is going: a device serial, or
    /// `browser:extension`, `browser:fresh` or `browser:attach:<channel>`
    /// (`browser:attach:<endpoint>` for a browser named by its endpoint).
    pub device: Option<String>,
    /// One of the operations the run listed, or `stop` to end it.
    pub operation: Option<String>,
    /// Which row, or which field when typing, counting from zero. For
    /// `switch_tab` and `navigate`, which tab or address, numbered on their
    /// own as the question lists them.
    pub target: Option<u32>,
    /// The words, when it asked for some.
    pub text: Option<String>,
}

/// The server.
#[derive(Clone)]
pub struct Pilot {
    tool_router: ToolRouter<Self>,
    sessions: Arc<Mutex<Sessions>>,
}

impl Default for Pilot {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Pilot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pilot").finish_non_exhaustive()
    }
}

impl Pilot {
    /// A server with no runs going.
    #[must_use]
    pub fn new() -> Self {
        Self {
            tool_router: Self::tool_router(),
            sessions: Arc::new(Mutex::new(Sessions::default())),
        }
    }

    /// A way to ask, while waiting, whether a run's process has ended.
    ///
    /// The lock is taken for each look and given back at once, never held
    /// across the wait.
    fn watch(&self, run: &str) -> impl FnMut() -> Option<std::process::ExitStatus> + use<> {
        let sessions = Arc::clone(&self.sessions);
        let run = run.to_owned();
        move || sessions.lock().ok()?.exited(&run)
    }

    /// Which run a call is about, given what it said and what is known.
    fn resolve(&self, device: Option<&str>) -> Result<String, String> {
        let sessions = self.sessions.lock().map_err(|_| poisoned())?;
        let running = sessions.known();
        which_run(
            device,
            &running.iter().map(String::as_str).collect::<Vec<_>>(),
        )
    }
}

fn poisoned() -> String {
    "the run book is in an unknown state; start this server again".to_owned()
}

/// Run the command line and say what it said.
fn ran(args: &[String]) -> CallToolResult {
    match run_pilot(args) {
        Ok(said) => CallToolResult::success(vec![ContentBlock::text(said)]),
        Err(error) => refused(&format!("could not run jev-pilot: {error}")),
    }
}

/// Run a look's command line, or say why the command line would refuse it.
fn look(call: Result<Invocation, CliError>) -> CallToolResult {
    match call.map(|call| call.to_args()) {
        Ok(Some(line)) => ran(&line),
        Ok(None) => refused("this call has no command line"),
        Err(error) => refused(&format!("jev-pilot would refuse this: {error}")),
    }
}

/// A call that was understood and could not be carried out.
///
/// Inside the result rather than as a transport fault: the asking model can
/// read this and do something else, which is the whole point of telling it.
fn refused(said: &str) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(said.to_owned())])
}

#[tool_router(router = tool_router)]
impl Pilot {
    /// Read what is on the device's screen right now.
    #[tool(
        description = "Read what is on the device's screen, or a browser tab, right now: the \
                       rows that can be acted on, what the screen says, which controls it shows \
                       but will not let anything use, and which app or site is in front. \
                       Changes nothing. This is the cheapest way to find out where a run would \
                       start.",
        annotations(title = "Look at the screen", read_only_hint = true)
    )]
    pub async fn observe(&self, Parameters(args): Parameters<ObserveArgs>) -> CallToolResult {
        look(args.invocation())
    }

    /// List the devices attached to this machine.
    #[tool(
        description = "List the Android devices attached to this machine and the iOS Simulators running \
                       on it, each with its platform, or with `browser` a \
                       browser's tabs, so a later call can name one. Changes nothing.",
        annotations(title = "List devices", read_only_hint = true)
    )]
    pub async fn devices(&self, Parameters(args): Parameters<DevicesArgs>) -> CallToolResult {
        look(args.invocation())
    }

    /// Report on the on-device helper, and install it when asked.
    #[tool(
        description = "Report on the on-device helper that reads screens quickly, and install \
                       it when asked to. Without it every screen read takes about two seconds \
                       instead of about fifty milliseconds.",
        annotations(title = "The screen-reading helper", read_only_hint = false)
    )]
    pub async fn helper(&self, Parameters(args): Parameters<HelperArgs>) -> CallToolResult {
        look(args.invocation())
    }

    /// Drive the device towards a goal.
    #[tool(
        description = "Drive the device towards a goal, written in plain words. THIS ACTS ON \
                       A REAL DEVICE: it taps, types and navigates, and on an app that moves \
                       money or sends messages it will do those things. Waits for the run to want \
                       something and returns its question, or says it is still working. One run per \
                       device — a device already being driven is refused rather than driven \
                       twice. Call observe first: a goal written for a screen nobody looked \
                       at is where most bad runs begin.",
        annotations(
            title = "Drive the device towards a goal",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn start_run(
        &self,
        Parameters(args): Parameters<StartArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let request = match args.request() {
            Ok(request) => request,
            Err(error) => return Ok(refused(&format!("jev-pilot would refuse this: {error}"))),
        };

        let (name, desk) = match self.launch(request) {
            Ok(run) => run,
            Err(said) => return Ok(said),
        };
        let exited = self.watch(&name);
        Ok(waited(
            &name,
            until_it_wants_something(&desk, patience(), None, exited).await,
        ))
    }

    /// Start a run and remember it, or say why not.
    ///
    /// Apart from the tool it serves so that the lock on the sessions is taken
    /// and given back here, with no waiting in between: a guard held across a
    /// wait would keep every other call out for as long as this one waits.
    fn launch(&self, mut request: RunRequest) -> Result<(String, Attendant), CallToolResult> {
        let name = run_key(&request);
        let Ok(mut sessions) = self.sessions.lock() else {
            return Err(refused(&poisoned()));
        };
        let busy = sessions.still_running();
        if let Some(already) =
            busy_with(&name, &busy.iter().map(String::as_str).collect::<Vec<_>>())
        {
            return Err(refused(&format!(
                "{already} is already being driven. Watch it with run_status, answer it with \
                 answer_run, or end it with stop_run."
            )));
        }

        let desk =
            match Attendant::fresh(desk_dir(&std::env::temp_dir(), std::process::id(), &name)) {
                Ok(desk) => desk,
                Err(error) => {
                    return Err(refused(&format!(
                        "could not make a desk for {name}: {error}"
                    )));
                }
            };
        request.desk = Some(desk.dir().to_path_buf());

        // Kept, because it is where the run says what it is doing, and the
        // only account of a run that died before it could write its ending.
        let log = std::fs::File::create(desk.dir().join(RUN_LOG))
            .and_then(|log| log.try_clone().map(|complaints| (log, complaints)));
        let Ok((log, complaints)) = log else {
            return Err(refused(&format!("could not keep a log for {name}")));
        };

        match std::process::Command::new(binary())
            .args(request.to_args())
            // Kept open, not because a run reads anything from it, but
            // because it is how an answer written to the desk is announced.
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::from(log))
            .stderr(std::process::Stdio::from(complaints))
            .spawn()
        {
            Ok(child) => {
                sessions.remember(name.clone(), desk.clone(), child);
                Ok((name, desk))
            }
            Err(error) => Err(refused(&format!("could not start jev-pilot: {error}"))),
        }
    }

    /// How a run is getting on.
    #[tool(
        description = "How a run is getting on: every step it has taken, whether it is waiting \
                       for an answer and what it is asking, and how it ended if it has. \
                       Changes nothing. Name a device only when more than one is being driven.",
        annotations(title = "How a run is getting on", read_only_hint = true)
    )]
    pub async fn run_status(
        &self,
        Parameters(which): Parameters<Which>,
    ) -> Result<CallToolResult, ErrorData> {
        let run = match self.resolve(which.device.as_deref()) {
            Ok(run) => run,
            Err(said) => return Ok(refused(&said)),
        };
        let Ok(mut sessions) = self.sessions.lock() else {
            return Ok(refused(&poisoned()));
        };
        let exited = sessions.exited(&run);
        match sessions.desk_of(&run) {
            Some(desk) => Ok(CallToolResult::success(vec![ContentBlock::text(
                status_of(desk, exited),
            )])),
            None => Ok(refused(&format!("no run on {run}"))),
        }
    }

    /// Answer a run that stopped to ask.
    #[tool(
        description = "Answer a run that stopped to ask. Name an operation it was offered, the \
                       row or field it applies to, or the words to type. This is how the \
                       caller becomes the second opinion a run escalates to, so it acts on \
                       the device. Waits for the next question the way start_run does.",
        annotations(
            title = "Answer a run",
            read_only_hint = false,
            destructive_hint = true,
            open_world_hint = true
        )
    )]
    pub async fn answer_run(
        &self,
        Parameters(args): Parameters<AnswerArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let run = match self.resolve(args.device.as_deref()) {
            Ok(run) => run,
            Err(said) => return Ok(refused(&said)),
        };
        let Some(answer) = answer_from(&to_value(&args)) else {
            return Ok(refused(
                "an answer needs an operation, a target or some text; this one said nothing",
            ));
        };
        // The question being replaced is kept, so it cannot be handed back as
        // a new one.
        let (desk, answered) = match self.accept(&run, &answer) {
            Ok(both) => both,
            Err(said) => return Ok(said),
        };
        // Waited on for the same reason as starting one: the next question
        // arrives as the result of the answer that led to it.
        let exited = self.watch(&run);
        Ok(waited(
            &run,
            until_it_wants_something(&desk, patience(), Some(&answered), exited).await,
        ))
    }

    /// Put an answer on a run's desk, and say which desk it went to.
    ///
    /// Separate from the tool for the same reason as `launch`: the lock is
    /// given back before anything waits.
    fn accept(
        &self,
        run: &str,
        answer: &serde_json::Value,
    ) -> Result<(Attendant, Answered), CallToolResult> {
        let Ok(mut sessions) = self.sessions.lock() else {
            return Err(refused(&poisoned()));
        };
        let Some(desk) = sessions.desk_of(run).cloned() else {
            return Err(refused(&format!("no run on {run}")));
        };
        // An answer to a run that has gone would sit on its desk until the
        // next run there read it as its own.
        if let Some(status) = sessions.exited(run) {
            return Err(refused(&format!(
                "the run on {run} is over, so there is nothing to answer.\n\n{}",
                how_it_ended(&desk, Some(status)).unwrap_or_default()
            )));
        }
        match desk.answer(answer, || {
            sessions.nudge(run);
        }) {
            Ok(answered) => Ok((desk, answered)),
            Err(error) => Err(refused(&format!("could not answer {run}: {error}"))),
        }
    }

    /// End a run that is still going.
    #[tool(
        description = "End a run that is still going, leaving the device or tab wherever it \
                       got to. Nothing further is done to it. A fresh browser the run started \
                       is closed and its profile removed.",
        annotations(title = "Stop a run", read_only_hint = false)
    )]
    pub async fn stop_run(
        &self,
        Parameters(which): Parameters<Which>,
    ) -> Result<CallToolResult, ErrorData> {
        let run = match self.resolve(which.device.as_deref()) {
            Ok(run) => run,
            Err(said) => return Ok(refused(&said)),
        };
        let Ok(mut sessions) = self.sessions.lock() else {
            return Ok(refused(&poisoned()));
        };
        if sessions.forget(&run) {
            Ok(CallToolResult::success(vec![ContentBlock::text(format!(
                "the run on {run} is stopped; what it drove is left where it got to"
            ))]))
        } else {
            Ok(refused(&format!("no run on {run}")))
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Pilot {
    fn get_info(&self) -> ServerConfig {
        let mut me = Implementation::default();
        "jev-pilot".clone_into(&mut me.name);
        env!("CARGO_PKG_VERSION").clone_into(&mut me.version);

        let mut info = ServerConfig::default();
        info.capabilities = ServerCapabilities::builder().enable_tools().build();
        info.server_info = me;
        info.instructions = Some(GUIDANCE.to_owned());
        info
    }
}

/// How the owner's tabs are listed over MCP, as one literal so that the
/// guidance can be built with it.
macro_rules! tabs_over_mcp {
    () => {
        "Over MCP, `devices` in extension and attach mode and the error for a tab \
         that could not be chosen name each tab by its id and its site alone \
         (github.com), with no title and no path; the command line, run by hand in \
         a terminal, lists them in full."
    };
}

/// How the owner's tabs are listed over MCP, word for word as the guidance
/// and the README say it.
pub const TABS_OVER_MCP: &str = tabs_over_mcp!();

/// What a client is told before it calls anything.
///
/// Worth spending words on. The tools are easy to call and easy to call
/// badly, and every rule below is one that has actually cost a run: a goal
/// that sent it hunting through a launcher, a claim about text that was below
/// the fold, a floor lowered in the belief it only made things quicker.
pub const GUIDANCE: &str = concat!(
    "\
Drives an Android device, an iOS Simulator or a tab of a web browser towards a goal. A physical \
iPhone is not supported yet. \
Code enumerates what the screen allows and a model picks one of those, so \
nothing here can invent a coordinate or name a row that is not on screen.

LOOK FIRST. `observe` is free and changes nothing, and it tells you the rows, \
what the screen says, the controls it shows but will not let anything use, \
which app is in front, and how long the screen has been still. Most bad runs \
start with a goal written for a screen nobody looked at.

WRITING A GOAL. Say what to achieve, not how to find the app: pass `app` with \
the package instead, which brings it to the front and lets the run notice when \
it has wandered off. Then give `plan`: the steps in the order the app asks \
for them, one per entry, in the screens' own words — every screen is judged \
against the next unfinished step, which is far easier than finding its place \
in one long sentence. Look at each screen the first time through: a lookup \
button or a source-account picker the goal never mentions is where a run \
stops. Put what to type in `text`, and a PIN in `keys` ('246810'): the run \
counts the keys itself and names the next one. Name whatever the goal says to \
leave alone in `avoid` ('P-001'): a row naming it is asked about, never \
touched. Once every step of the plan looks done, the run asks you before it \
acts any further.

WRITING `accept`. These are what must hold before success is believed, and \
they are checked against the screen as read. Write them about text that is \
actually visible when the run finishes — a claim about something further down \
the page can never be confirmed, and the run will walk off a finished screen \
looking for it. 'A transfer receipt is on screen' is checkable. 'A receipt \
showing a reference number' is not, if the reference is below the fold.

WRITING `text`. Keys are matched against whatever the screen calls the field — \
its hint, its label, its caption — by containment, ignoring case. So \
'password' finds 'Password', and 'account number' finds 'RBGI Account \
Number'. A key that is exactly one field's label is that field's alone, so \
'Decision' does not also fill 'Supersedes (a decision ID)', and the section a \
field sits in counts only when no field's label holds the key. A field with \
nothing supplied stops the run to ask you for the words.

SECRETS. Never put a password, PIN or one-time code in `text`, `keys` or an \
answer. Write `secret:<name>` instead — `text: {\"password\": \
\"secret:dbp/ana/bank-password\"}`, `keys: \"secret:dbp/ana/pin\"` — and \
the run looks the value up itself at the moment it types: the macOS Keychain \
first, then a provider of that name (a command that fetches a one-time code). \
The value never comes back to you: not in a result, a question, the run's \
log or `observe`; everywhere it reads ‹secret:<name>›. A secret is typed only \
into a field the screen marks as a password, PIN or one-time-code field; \
aimed anywhere else, the run stops and asks you instead. The keys of a secret \
PIN are never named to the model: it taps any key of the pad when one is \
due, and the run presses the right one. A name nobody has filed stops the run \
naming the reference. The owner files secrets with `jev-pilot secret set \
<name>` (or `jev-pilot secret generate <name> --digits 6` for one nobody \
is to know); `jev-pilot secret ls` lists names only. To type words that \
really start with secret:, write secret::.

THE FLOOR. Below it the run asks instead of acting. Lowering it loosens \
ordinary gestures only: ending the run, and leaving the app, keep their own \
floor whatever you pass, because a run that gives up on a guess has answered \
wrongly rather than cheaply. Around 0.35 to 0.4 keeps most runs moving; the \
default of 0.6 asks often.

WHEN IT ASKS. A run that cannot decide stops and waits, and the question comes \
back as the result of the call that caused it: `start_run` and `answer_run` \
both hold on until the run wants something, is over, or has been working \
quietly for a while. So a question is not something to go and look for — it is \
handed to you, and you answer it with `answer_run`, naming an operation it \
listed and a row it showed you. An operation it did not offer, or a row it \
does not have, is refused and you are asked again. You are the second opinion \
here, so read what it is asking rather than guessing; it stopped precisely \
because the obvious answer was not obvious. A `what_to_type` question names \
its field by `field_number` among `fields`, since two fields can read the \
same; answer it with `text` alone and the words go into that field. To put \
them in another field, answer `type_text` with that field's number.

If a call comes back saying the run is still working, it has only handed your \
time back — the run is untouched. Call `run_status` to see where it has got \
to, or `answer_run` when it next asks. A run left unanswered waits five \
minutes and then gives up, so a run nobody comes back to is a run that dies \
of it.

ONE RUN PER DEVICE. A second run on the same phone would take turns at the \
same screen with the first. Stop or finish the one that is there.

A BROWSER. Pass `browser` instead of `device` to `observe`, `devices` and \
`start_run`; naming both is refused. Prefer the first of three modes.

`mode` 'extension' drives the owner's own Chrome through the jev-pilot \
extension. Setting it up is a one-time install by the owner, needing no \
administrator; after that there is no click per call, and nothing waits for \
anyone. Its policy, which only the \
owner can change, decides which sites a run may visit and which of the owner's \
tabs it may take. When it stops a call, the message names the fix: pass it to \
the owner, and do not work round it.
- Not set up: the owner runs `jev-pilot extension install` once and loads \
the extension in chrome://extensions.
- Chrome is not running with the extension: ask the owner to open Chrome, or \
to turn the extension on.
- Paused: 'jev-pilot is paused in Chrome: resume it from the extension's \
toolbar button'. Only the owner can resume it.
- A site is refused: the owner may allow it with `jev-pilot extension \
policy sites add <origin>`. Do not try another address to get past it.
- `tab` names a tab the run did not open: the owner must 'put that tab in the \
'jev-pilot' tab group first, so the run may use it', or pass `open` instead.
- 'something other than the installed jev-pilot answered on the bridge', or \
'the bridge only serves the installed jev-pilot': an identity check failed, \
which is what it is there for. Tell the owner, and never retry it.
The owner sees every run: a notification as it starts, Chrome's 'started \
debugging' bar, and the run's tabs in a 'jev-pilot' tab group.

`mode` 'fresh' starts a browser on a throwaway profile and asks nobody.

`mode` 'attach' is the fallback for a Chrome without the extension. It drives \
the owner's own Chrome, which must have remote debugging turned on at \
chrome://inspect/#remote-debugging, and then:
- Every tool call is a new connection, and Chrome asks the owner to click \
Allow for each one. Its dialog has Cancel focused, so Enter refuses. A look \
waits forty seconds for the click.
- If the attach is refused (Cancel was chosen, or Chrome had no window open), \
say so to the owner and stop. Never retry: each retry raises another dialog.

Passkeys: pass `webauthn: true` in `browser` (attach or fresh) and the run \
holds a virtual authenticator on its tab that answers every passkey prompt by \
itself; a passkey made during the run lasts until it ends. Prefer it to an \
authenticator of your own over DevTools, which Chrome tears down whenever any \
session lets go of the tab, and every look and every run lets go when it ends. \
If yours must outlive a run, add it after your last look and just before \
start_run, and again for the next run.

In extension and attach mode, page text from the owner's signed-in sessions \
goes to the model, as screen text does on a phone. Only tabs the run opened or \
started on are described. ",
    tabs_over_mcp!(),
    "
Choose the tab with `tab` (its id or part of its address, as `devices` lists \
them) or open one with `open`. For a browser, `urls` replaces `app`: it lists \
the addresses the run may go to, and `open` is always one of them. A browser \
run is named `browser:extension`, `browser:fresh` or \
`browser:attach:<channel>` (`browser:attach:<endpoint>` for a browser named by its endpoint); pass that as `device` to `run_status`, \
`answer_run` and `stop_run` when more than one run is going. A run may ask you to `switch_tab` or `navigate` by index, or to \
`accept_dialog` or `dismiss_dialog` a JavaScript dialog."
);

/// Say what came of waiting, in a way the caller can act on.
fn waited(run: &str, how: Waited) -> CallToolResult {
    let said = match how {
        Waited::Asking(question) => format!(
            "the run on {run} cannot decide, and is waiting for you.\n\n{question}\n\n\
             You are the second opinion. Answer with answer_run, naming an operation it \
             listed and a row it showed you — an operation it did not offer, or a row it \
             does not have, is refused and you are asked again. It waits five minutes."
        ),
        Waited::Ended(how) => format!("the run on {run} is over.\n\n{how}"),
        Waited::StillGoing => format!(
            "the run on {run} is working and has not asked for anything. Call run_status \
             to see where it has got to, or answer_run when it wants something."
        ),
    };
    CallToolResult::success(vec![ContentBlock::text(said)])
}

/// How long a call will wait before handing the caller its time back.
///
/// Shorter than a client's own timeout, and shorter than the five minutes a
/// run waits at an impasse, so a caller that keeps waiting is never the reason
/// a run gives up.
fn patience() -> std::time::Duration {
    std::time::Duration::from_secs(45)
}

/// What came of waiting on a run.
#[derive(Debug)]
pub enum Waited {
    /// It stopped to ask, and this is what it wants.
    Asking(String),
    /// It is over, and this is how it went.
    Ended(String),
    /// Neither yet. The caller was given its time back rather than held.
    StillGoing,
}

/// Wait until a run wants something, is over, or has had long enough.
///
/// There is no way for a server to call into a client's model — sampling did
/// that and is deprecated — so the next best thing is not to answer the call
/// until there is something worth saying. A question then arrives as the
/// result of the call that caused it, and the model that asked reads it in
/// the ordinary way.
///
/// Bounded, because a client is waiting on this: a run that is simply working
/// gets a "still going" and the caller decides whether to wait again. Holding
/// the call open until the run finished would trip a client's own timeout and
/// lose the run behind it.
///
/// `answered` is what the caller has just replied to, when it has: the desk
/// does not hand that question back as a new one.
pub async fn until_it_wants_something(
    desk: &Attendant,
    patience: std::time::Duration,
    answered: Option<&Answered>,
    mut exited: impl FnMut() -> Option<std::process::ExitStatus>,
) -> Waited {
    let deadline = std::time::Instant::now() + patience;
    loop {
        // First, because a run that has gone says nothing more: a question it
        // left has nobody to read the answer, and one that died without an
        // ending would otherwise be waited on as if it were working.
        if let Some(status) = exited() {
            return Waited::Ended(how_it_ended(desk, Some(status)).unwrap_or_default());
        }
        match answered.map_or_else(|| desk.standing(), |answered| desk.standing_after(answered)) {
            DeskState::Asking(question) => return Waited::Asking(question),
            DeskState::Over(how) => return Waited::Ended(how),
            DeskState::Working => (),
        }
        if std::time::Instant::now() >= deadline {
            return Waited::StillGoing;
        }
        tokio::time::sleep(std::time::Duration::from_millis(LOOKED_AT_EVERY_MS)).await;
    }
}

/// How a run ended, if it has: the ending it left on its desk, or, for a
/// process that is gone without leaving one, its exit and the last of what it
/// said.
///
/// A run refused by the command line, one whose device or browser could not
/// be reached, and one that was killed all exit before they can write an
/// ending, and the reason is in their last words.
fn how_it_ended(desk: &Attendant, exited: Option<std::process::ExitStatus>) -> Option<String> {
    if let DeskState::Over(how) = desk.standing() {
        return Some(how);
    }
    exited.map(|status| {
        let said = std::fs::read_to_string(desk.dir().join(RUN_LOG)).unwrap_or_default();
        let lines: Vec<&str> = said.lines().collect();
        let tail = lines[lines.len().saturating_sub(LAST_WORDS)..].join("\n");
        let tail = if tail.trim().is_empty() {
            "(it said nothing)".to_owned()
        } else {
            tail
        };
        format!("it stopped without finishing ({status}). The last of what it said:\n{tail}")
    })
}

/// How many lines of a dead run's log are shown.
const LAST_WORDS: usize = 20;

/// What a run the server started said, beside its desk.
///
/// The run's own output rather than part of the desk: only a run started here
/// has one, and it is read only when a run is gone without an ending.
const RUN_LOG: &str = "run.log";

/// How often a waited-on run is looked at.
///
/// Short, because this sits on the critical path of an impasse: a run that has
/// stopped is doing nothing at all until the question reaches somebody, and
/// every interval here is dead time added to a round trip that already costs a
/// model call. Two stats on small files this often is nothing next to that, and
/// it only happens while a call is waiting.
const LOOKED_AT_EVERY_MS: u64 = 20;

/// Turn a typed argument struct back into the JSON [`answer_from`] reads.
///
/// An answer becomes the JSON file the desk reads, so it is built and tested
/// as JSON, without any of this.
fn to_value<T: serde::Serialize>(args: &T) -> serde_json::Value {
    serde_json::to_value(args).unwrap_or(serde_json::Value::Null)
}
/// Which run a call is about.
///
/// A run is named by the device it drives, because that is what it is. Naming
/// them separately would make two runs on one phone look like an ordinary
/// thing to ask for, and it is not: they would take turns at the same screen,
/// each undoing what the other had just done.
///
/// # Errors
/// Returns what to say to the caller when there is no such run, or when there
/// is more than one and the call did not say which.
pub fn which_run(asked: Option<&str>, running: &[&str]) -> Result<String, String> {
    let asked = asked.map(one_name);
    match (asked, running) {
        (Some(device), _) if running.contains(&&*device) => Ok(device),
        (Some(device), []) => Err(format!("nothing is being driven, so no run on {device}")),
        (Some(device), _) => Err(format!(
            "no run on {device}; these are being driven: {}",
            running.join(", ")
        )),
        (None, [only]) => Ok((*only).to_owned()),
        (None, []) => Err("no run is in flight; start_run begins one".to_owned()),
        (None, _) => Err(format!(
            "more than one run is in flight; name a device: {}",
            running.join(", ")
        )),
    }
}

/// How long a look at an attached browser waits for the owner to click Allow,
/// in seconds.
const ALLOW_WAIT_FOR_A_LOOK: u64 = 40;

/// What a run is called: the device serial it drives, or for a browser
/// `browser:extension`, `browser:attach:<channel>` (`browser:attach:<endpoint>`
/// for a browser named by its endpoint) or `browser:fresh`.
///
/// One attached Chrome per channel or endpoint, one fresh browser and one run through
/// the extension at a time, because that is what each names: two runs
/// attached to one Chrome would take turns at its tabs, and the extension's
/// host serves one run and tells any other it is busy.
#[must_use]
pub fn run_key(request: &RunRequest) -> String {
    match request.browser.as_ref().map(|browser| &browser.mode) {
        // A browser named by its endpoint is that browser, whatever the
        // channel: two conversations attached to two browsers on the default
        // channel were one run to this, and shared one desk.
        Some(BrowserMode::Attach {
            endpoint: Some(endpoint),
            ..
        }) => format!("browser:attach:{endpoint}"),
        Some(BrowserMode::Attach { channel, .. }) => format!("browser:attach:{channel}"),
        Some(BrowserMode::Extension { .. }) => "browser:extension".to_owned(),
        Some(BrowserMode::Fresh { .. }) => "browser:fresh".to_owned(),
        None => request
            .device
            .as_deref()
            .map_or_else(|| UNNAMED_DEVICE.to_owned(), one_name),
    }
}

/// A device's id as its run is known by: a Simulator's reads the same in
/// either case, and Xcode gives it in capitals.
fn one_name(device: &str) -> String {
    if crate::cli::is_simulator_id(device) {
        device.to_ascii_uppercase()
    } else {
        device.to_owned()
    }
}

/// Where a run called `key` keeps its desk, for the server whose process id
/// is `server`.
///
/// Under a folder of the server's own: every MCP server on a machine shares
/// one temporary folder, and a desk named by the target alone was another
/// conversation's too. Starting a run clears its desk, so the second
/// conversation's run wiped the first one's question, and each server then
/// read the other's steps, questions and endings.
#[must_use]
pub fn desk_dir(temp: &std::path::Path, server: u32, key: &str) -> std::path::PathBuf {
    temp.join(format!("jev-pilot-mcp-{server}"))
        .join(key.replace(|c: char| !c.is_ascii_alphanumeric(), "-"))
}

/// What a phone run that named no device is called.
const UNNAMED_DEVICE: &str = "the attached device";

/// The run already going that a new run called `key` would collide with.
///
/// The same name collides. So does a phone run that named no device with any
/// other phone run, since it could be on any of them; browser runs are never
/// on a phone.
#[must_use]
pub fn busy_with(key: &str, running: &[&str]) -> Option<String> {
    let phone = |name: &str| !name.starts_with("browser:");
    running
        .iter()
        .find(|name| {
            **name == key
                || (phone(key)
                    && phone(name)
                    && (key == UNNAMED_DEVICE || **name == UNNAMED_DEVICE))
        })
        .map(|name| (*name).to_owned())
}

/// What an answer to an impasse writes to the desk.
///
/// `None` when it says nothing: an empty answer would let a run act on an
/// empty file, and the desk reads whatever is there.
///
/// The shape is the desk's own, because that is the seam a run has always
/// escalated through — a person at a terminal and a model over MCP write the
/// same thing, and neither is privileged over the other.
#[must_use]
pub fn answer_from(arguments: &serde_json::Value) -> Option<serde_json::Value> {
    let mut answer = serde_json::Map::new();
    if let Some(operation) = arguments
        .get("operation")
        .and_then(serde_json::Value::as_str)
    {
        answer.insert("operation".to_owned(), operation.into());
    }
    if let Some(target) = arguments.get("target").and_then(serde_json::Value::as_u64) {
        answer.insert("target".to_owned(), target.into());
    }
    if let Some(text) = arguments.get("text").and_then(serde_json::Value::as_str) {
        answer.insert("text".to_owned(), text.into());
    }
    (!answer.is_empty()).then_some(serde_json::Value::Object(answer))
}

/// The program to run for each tool call: this one.
///
/// The server is a subcommand of the command line, so the command line it
/// runs is the executable already running. There is no second file to find,
/// to keep beside it, or to let fall out of step with it.
fn binary() -> std::path::PathBuf {
    std::env::current_exe().unwrap_or_else(|_| "jev-pilot".into())
}

/// Run the command line and hand back everything it said.
fn run_pilot(args: &[String]) -> std::io::Result<String> {
    let done = std::process::Command::new(binary()).args(args).output()?;
    let mut said = String::from_utf8_lossy(&done.stdout).into_owned();
    let complained = String::from_utf8_lossy(&done.stderr);
    if !complained.trim().is_empty() {
        said.push_str(&complained);
    }
    Ok(said)
}

/// How a run is getting on, as far as its desk can say.
#[must_use]
pub fn status_of(desk: &Attendant, exited: Option<std::process::ExitStatus>) -> String {
    let mut said = String::new();
    match desk.steps() {
        Some(steps) => {
            said.push_str("steps so far:\n");
            said.push_str(&steps);
        }
        None => said.push_str("no steps yet\n"),
    }
    // A question left by a process that has gone has nobody to answer it.
    if let (None, DeskState::Asking(asking)) = (exited, desk.standing()) {
        said.push_str("\nit is waiting for an answer:\n");
        said.push_str(&asking);
    } else if let Some(how) = how_it_ended(desk, exited) {
        said.push_str("\nit is over:\n");
        said.push_str(&how);
        said.push('\n');
    } else {
        said.push_str("\nit is working, and not waiting for anything\n");
    }
    said
}

/// The runs this server has started, by the name it gave them.
///
/// Named here rather than by the caller, so one conversation cannot reach into
/// another's run by guessing a name it was never given.
#[derive(Debug, Default)]
pub struct Sessions {
    runs: std::collections::BTreeMap<String, Run>,
}

impl Sessions {
    /// The devices with a run still going on them.
    ///
    /// Asked rather than remembered, because a run ends on its own: the child
    /// is reaped here, so a finished run stops holding its device.
    pub fn still_running(&mut self) -> Vec<String> {
        self.runs
            .iter_mut()
            .filter_map(|(name, run)| (!run.finished()).then(|| name.clone()))
            .collect()
    }

    /// Every run this server knows of, going or not.
    ///
    /// A run that has ended is kept until the next run on its device starts
    /// or it is stopped, so it can still be asked how it went. Forgotten the
    /// moment it exited, its ending reached only a call that happened to be
    /// waiting on it at that moment.
    #[must_use]
    pub fn known(&self) -> Vec<String> {
        self.runs.keys().cloned().collect()
    }

    /// How a run's process ended, or `None` while it is going or when there
    /// is no such run.
    pub fn exited(&mut self, run: &str) -> Option<std::process::ExitStatus> {
        self.runs.get_mut(run)?.child.try_wait().ok().flatten()
    }

    /// The desk of a run this server started.
    #[must_use]
    pub fn desk_of(&self, run: &str) -> Option<&Attendant> {
        self.runs.get(run).map(|run| &run.desk)
    }

    /// Remember a run this server started.
    pub fn remember(&mut self, name: String, desk: Attendant, child: std::process::Child) {
        self.runs.insert(name, Run { desk, child });
    }

    /// Tell a run to look at its desk now.
    ///
    /// An empty line on the run's own input, which is the channel a person
    /// types answers on. The run treats a blank one as "look again", so the
    /// answer just written is picked up in the time a pipe takes rather than
    /// at the run's next look. Without it every impasse costs that interval,
    /// on the one path where a run is doing nothing at all.
    ///
    /// `false` when there is no such run, or its input has been closed.
    pub fn nudge(&mut self, run: &str) -> bool {
        use std::io::Write as _;

        let Some(run) = self.runs.get_mut(run) else {
            return false;
        };
        let Some(input) = run.child.stdin.as_mut() else {
            return false;
        };
        input.write_all(b"\n").and_then(|()| input.flush()).is_ok()
    }

    /// Forget a run, ending it if it is still going.
    pub fn forget(&mut self, run: &str) -> bool {
        match self.runs.remove(run) {
            Some(mut run) => {
                run.end();
                true
            }
            None => false,
        }
    }
}

impl Drop for Sessions {
    /// A conversation that ends takes its runs with it.
    ///
    /// Left going, a run carries on tapping at somebody's phone with nothing
    /// watching it and nothing able to answer it when it asks.
    fn drop(&mut self) {
        for (_, mut run) in std::mem::take(&mut self.runs) {
            run.end();
        }
    }
}

/// One run, and where it keeps its desk.
#[derive(Debug)]
struct Run {
    desk: Attendant,
    child: std::process::Child,
}

impl Run {
    /// End the run outright, and clear what it leaves behind.
    ///
    /// Ended without warning, a run cannot close a browser it started, so the
    /// fresh profile it was using, and the browser if it is still running, are
    /// removed here. Nothing of the kind exists for a phone run, and nothing
    /// is found.
    ///
    /// Nor can it take its question off the desk, so that is done here too:
    /// it is no longer anyone's to answer.
    fn end(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.desk.withdraw();
        #[cfg(feature = "browser")]
        let _ = crate::browser::launch::reap_run(&std::env::temp_dir(), self.child.id());
    }

    /// Whether this run has ended on its own.
    fn finished(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)) | Err(_))
    }
}
