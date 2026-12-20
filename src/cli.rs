//! Reading the command line of the `jev-pilot` tool.
//!
//! Hand-rolled rather than delegated to an argument-parsing crate: a screen
//! reader that can drive someone's phone is a thing to keep the dependency
//! list of short, and what a crate would save here is small next to what it
//! would bring with it.
//!
//! Parsing is separated from doing so that what a command line means can be
//! tested without a device attached.
//!
//! The command line is also how another program, the MCP server, starts a
//! run, so it is written here as well as read: [`RunRequest::to_args`] and
//! [`Invocation::to_args`] write the line [`parse`] reads back as the same
//! value, and `checked` holds a value built elsewhere to that.

use crate::judgment::Confidence;

/// What the tool was asked to do.
///
/// Deliberately not `#[non_exhaustive]`: the binary is a separate crate, so
/// marking it would force a wildcard arm in the one place that dispatches on
/// it — and that arm is what lets a new subcommand compile while silently
/// doing nothing.
#[derive(Debug, Clone, PartialEq)]
pub enum Invocation {
    /// Pursue a goal on a device, or in a browser.
    Run(RunRequest),
    /// Serve the Model Context Protocol over stdin and stdout.
    ///
    /// A subcommand rather than a second program: each tool call runs this
    /// same executable, so there is one file to install and nothing beside it
    /// to find.
    Mcp,
    /// Report on the on-device helper, or install it.
    Helper {
        /// Which device, when more than one is attached.
        device: Option<String>,
        /// Whether to install and enable it, rather than only report.
        install: bool,
    },
    /// List the attached devices, or a browser's tabs.
    Devices {
        /// The browser whose tabs to list instead.
        browser: Option<BrowserTarget>,
    },
    /// Print what the next step would be offered, without acting.
    Observe {
        /// Which device, when more than one is attached.
        device: Option<String>,
        /// The browser to look at instead of a device.
        browser: Option<BrowserTarget>,
    },
    /// Explain the usage.
    Help,
    /// Say which version this is.
    Version,
    /// Bring this copy up to date with the latest release.
    Update,
    /// Set up, inspect or remove the bridge to Chrome's jev-pilot extension.
    Extension(ExtensionCommand),
    /// Serve as the bridge's host: Chrome started this program for the
    /// jev-pilot extension.
    Host,
    /// Keep, list or remove the secrets a run types by reference.
    Secret(SecretCommand),
}

impl Invocation {
    /// The command line that [`parse`] reads back as this, for the commands
    /// another program starts: a run, `observe`, `devices` and `helper`.
    /// `None` for the rest, which nothing but a person starts.
    #[must_use]
    pub fn to_args(&self) -> Option<Vec<String>> {
        let mut line = Line::default();
        match self {
            Self::Run(request) => return Some(request.to_args()),
            Self::Observe { device, browser } => {
                line.0.push("observe".to_owned());
                line.option("--device", device.as_deref());
                if let Some(browser) = browser {
                    line.browser(browser);
                }
            }
            Self::Devices { browser } => {
                line.0.push("devices".to_owned());
                if let Some(browser) = browser {
                    line.browser(browser);
                }
            }
            Self::Helper { device, install } => {
                line.0.push("helper".to_owned());
                line.option("--device", device.as_deref());
                line.switch("install", *install);
            }
            Self::Mcp
            | Self::Help
            | Self::Version
            | Self::Update
            | Self::Extension(_)
            | Self::Host
            | Self::Secret(_) => return None,
        }
        Some(line.0)
    }

    /// This, if the command line it writes reads back as itself, as
    /// [`RunRequest::checked`] does for a run. A command with no line has
    /// nothing to check.
    ///
    /// # Errors
    /// Returns the [`CliError`] the command line would give, or
    /// [`CliError::Unwritable`] for a value its line does not read back as.
    pub fn checked(self) -> Result<Self, CliError> {
        if let Self::Run(request) = self {
            return request.checked().map(Self::Run);
        }
        let Some(line) = self.to_args() else {
            return Ok(self);
        };
        if parse(line)? == self {
            Ok(self)
        } else {
            Err(CliError::Unwritable)
        }
    }
}

/// Everything a run is asked to do before it starts: the goal, what it
/// drives, and its options.
///
/// One value whoever describes the run, a person at a shell or the MCP
/// server, and whoever carries it out.
#[derive(Debug, Clone, PartialEq)]
pub struct RunRequest {
    /// What to achieve, in plain words.
    pub goal: Box<str>,
    /// Which device, when more than one is attached.
    pub device: Option<String>,
    /// The browser to drive instead of a device.
    pub browser: Option<BrowserTarget>,
    /// The application the goal is about, when the caller named one.
    pub app: Option<Box<str>>,
    /// Claims that must hold on screen before success is accepted.
    pub accept: Vec<String>,
    /// Text to type, by the field it belongs in.
    pub texts: Vec<(Box<str>, Box<str>)>,
    /// The goal's steps, in the order the app asks for them.
    pub plan: Vec<String>,
    /// Items to leave alone: a row naming one is asked about, never acted on.
    pub avoid: Vec<String>,
    /// Keys to press in order on a keypad, one character each.
    pub keys: Option<String>,
    /// How many steps before giving up.
    pub steps: u32,
    /// The one confidence the caller gave, below which the run asks rather
    /// than acts.
    ///
    /// Kept as given rather than as the [`Floors`](crate::act::Floors) it
    /// means, because those are three numbers derived from it and the request
    /// must be able to say what it was asked.
    pub floor: Confidence,
    /// Where questions are written for another decider to answer.
    pub desk: Option<std::path::PathBuf>,
}

impl RunRequest {
    /// A request for this goal with every default: [`DEFAULT_STEPS`] steps,
    /// a floor of [`DEFAULT_FLOOR`], the one attached device, and nothing
    /// else asked for.
    #[must_use]
    pub fn new(goal: impl Into<Box<str>>) -> Self {
        Self {
            goal: goal.into(),
            device: None,
            browser: None,
            app: None,
            accept: Vec::new(),
            texts: Vec::new(),
            plan: Vec::new(),
            avoid: Vec::new(),
            keys: None,
            steps: DEFAULT_STEPS,
            floor: default_floor(),
            desk: None,
        }
    }

    /// The confidence each kind of action needs, from the one floor given.
    #[must_use]
    pub fn floors(&self) -> crate::act::Floors {
        floors_from(self.floor)
    }

    /// The request, if the command line it writes reads back as itself.
    ///
    /// Checked by reading that line with [`parse`], so a request built by
    /// another program, such as the MCP server, is refused for whatever the
    /// command line would refuse, in the same words, and before anything is
    /// started.
    ///
    /// # Errors
    /// Returns the [`CliError`] the command line would give;
    /// [`CliError::EqualsInField`] for words whose field name holds an `=`;
    /// and [`CliError::Unwritable`] for a request its line does not read
    /// back as.
    pub fn checked(self) -> Result<Self, CliError> {
        if let Some((field, _)) = self.texts.iter().find(|(field, _)| field.contains('=')) {
            return Err(CliError::EqualsInField(field.to_string()));
        }
        match parse(self.to_args())? {
            Invocation::Run(read) if read == self => Ok(self),
            _ => Err(CliError::Unwritable),
        }
    }

    /// The command line that [`parse`] reads back as this request.
    ///
    /// Options left at their defaults are not written, and the goal comes
    /// last, after `--`: a one-word goal is still a goal there, and one that
    /// starts with a dash is not read as a flag.
    #[must_use]
    pub fn to_args(&self) -> Vec<String> {
        let mut line = Line::default();
        line.option("--device", self.device.as_deref());
        if let Some(browser) = &self.browser {
            line.browser(browser);
        }
        line.option("--app", self.app.as_deref());
        line.each("--accept", &self.accept);
        for (field, words) in &self.texts {
            line.option("--text", Some(&format!("{field}={words}")));
        }
        line.each("--then", &self.plan);
        line.each("--avoid", &self.avoid);
        line.option("--keys", self.keys.as_deref());
        if self.steps != DEFAULT_STEPS {
            line.option("--steps", Some(&self.steps.to_string()));
        }
        if self.floor != default_floor() {
            line.option("--floor", Some(&self.floor.get().to_string()));
        }
        line.option(
            "--desk",
            self.desk
                .as_ref()
                .map(|desk| desk.display().to_string())
                .as_deref(),
        );
        line.0.push("--".to_owned());
        line.0.push(self.goal.to_string());
        line.0
    }
}

/// A command line being written, flag by flag.
#[derive(Default)]
struct Line(Vec<String>);

impl Line {
    /// `flag` and its value, when there is one.
    fn option(&mut self, flag: &str, value: Option<&str>) {
        if let Some(value) = value {
            self.0.push(flag.to_owned());
            self.0.push(value.to_owned());
        }
    }

    /// `flag` once for each value, in order.
    fn each(&mut self, flag: &str, values: &[impl AsRef<str>]) {
        for value in values {
            self.option(flag, Some(value.as_ref()));
        }
    }

    /// A flag that takes no value, when it is set.
    fn switch(&mut self, flag: &str, set: bool) {
        if set {
            self.0.push(flag.to_owned());
        }
    }

    /// The flags that name a browser and its tab.
    fn browser(&mut self, target: &BrowserTarget) {
        let (mode, sites_only) = match &target.mode {
            BrowserMode::Attach { sites_only, .. } => ("attach", *sites_only),
            BrowserMode::Extension { sites_only } => ("extension", *sites_only),
            BrowserMode::Fresh { .. } => ("fresh", false),
        };
        self.option("--browser", Some(mode));
        self.switch("--sites-only", sites_only);
        self.option("--tab", target.tab.as_deref());
        self.option("--open", target.open.as_deref());
        match &target.mode {
            BrowserMode::Attach {
                channel,
                endpoint,
                allow_wait,
                ..
            } => {
                let channel = Some(&**channel).filter(|channel| *channel != DEFAULT_CHANNEL);
                self.option("--channel", channel);
                self.option("--endpoint", endpoint.as_deref());
                if *allow_wait != DEFAULT_ALLOW_WAIT {
                    self.option("--allow-wait", Some(&allow_wait.to_string()));
                }
            }
            BrowserMode::Fresh { chrome, headless } => {
                self.option(
                    "--chrome",
                    chrome.as_ref().map(|c| c.display().to_string()).as_deref(),
                );
                self.switch("--headless", *headless);
            }
            BrowserMode::Extension { .. } => {}
        }
        // The --open address is always one of the run's addresses, so it is
        // not written twice.
        let others: Vec<&str> = target
            .urls
            .iter()
            .map(|url| &**url)
            .filter(|url| target.open.as_deref() != Some(*url))
            .collect();
        self.each("--url", &others);
        self.each("--skip-row", &target.skip);
        self.switch("--webauthn", target.webauthn);
    }
}

/// [`DEFAULT_FLOOR`] as a confidence.
fn default_floor() -> Confidence {
    // Checked at construction, so the default is known good.
    Confidence::new(DEFAULT_FLOOR).unwrap_or(Confidence::ZERO)
}

/// What `jev-pilot secret` was asked to do.
///
/// Not `#[non_exhaustive]`, for the reason [`Invocation`] is not. No variant
/// carries a value: a value is read from stdin, or generated, and never an
/// argument, where it would sit in shell history and process listings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretCommand {
    /// File the value read from stdin under a name.
    Set {
        /// The secret.
        name: crate::secret::Name,
    },
    /// File a random value under a name, showing it to nobody.
    Generate {
        /// The secret.
        name: crate::secret::Name,
        /// What it looks like.
        shape: crate::secret::Shape,
        /// Whether to replace one already filed under the name.
        replace: bool,
    },
    /// Remove a secret.
    Remove {
        /// The secret.
        name: crate::secret::Name,
    },
    /// List the names, never the values, starting with a prefix.
    List {
        /// What the names start with; empty for all.
        prefix: String,
    },
    /// Register a command whose output is the secret, run when it is typed.
    ProviderSet {
        /// The secret.
        name: crate::secret::Name,
        /// The program and its arguments, run without a shell.
        command: Vec<String>,
    },
    /// Forget a provider.
    ProviderRemove {
        /// The secret.
        name: crate::secret::Name,
    },
    /// List the providers' names.
    ProviderList {
        /// What the names start with; empty for all.
        prefix: String,
    },
}

/// What `jev-pilot extension` was asked to do.
///
/// Not `#[non_exhaustive]`, for the reason [`Invocation`] is not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionCommand {
    /// Install the host and the extension in the owner's own folders.
    Install,
    /// Say what is installed and whether the bridge answers.
    Status,
    /// Remove what the install made.
    Uninstall,
    /// Show the audit log.
    Log,
    /// Add a site to the allowed sites, or remove one.
    Sites {
        /// Whether to add it, rather than remove it.
        add: bool,
        /// The site, as an origin.
        origin: Box<str>,
    },
    /// Say which of the owner's own tabs `--tab` may take.
    OwnerTabs(OwnerTabs),
    /// Say whether the tabs a run opened are closed when it ends.
    RunTabs(RunTabs),
}

/// What happens, in extension mode, to the tabs a run opened when it ends.
/// The owner's own tabs are never closed either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunTabs {
    /// Left open in the "jev-pilot" tab group, as before.
    Keep,
    /// Closed, so that runs one after another do not pile tabs up.
    Close,
}

/// Which of the owner's tabs, not opened by a run, a run may take with
/// `--tab` in extension mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OwnerTabs {
    /// Only tabs the owner put in the "jev-pilot" tab group.
    Group,
    /// None.
    Never,
}

/// What Ctrl-C says in a run on the owner's own Chrome, through the
/// extension or attached: it lets go of every tab and closes nothing.
pub const LET_GO: &str = "interrupted: let go of Chrome, and closed nothing";

/// How many steps a run takes before giving up, unless told otherwise.
pub const DEFAULT_STEPS: u32 = 15;

/// The confidence below which a run asks rather than acts, unless told
/// otherwise.
pub const DEFAULT_FLOOR: f64 = 0.6;

/// How long attach mode waits for the owner to click Allow, unless told
/// otherwise, in seconds.
pub const DEFAULT_ALLOW_WAIT: u64 = 120;

/// The release channels whose running Chrome can be attached to.
pub const CHANNELS: &[&str] = &["stable", "beta", "dev", "canary"];

/// The channel attach mode uses, unless told otherwise.
pub const DEFAULT_CHANNEL: &str = "stable";

/// The values `--browser` takes.
const BROWSER_MODES: &[&str] = &["attach", "fresh", "extension"];

/// Which browser, and how it is reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserMode {
    /// The owner's running Chrome, through its remote-debugging prompt.
    Attach {
        /// Which channel's Chrome: one of [`CHANNELS`].
        channel: Box<str>,
        /// A browser websocket to use instead of finding one.
        endpoint: Option<Box<str>>,
        /// How long to wait for the owner to click Allow, in seconds.
        allow_wait: u64,
        /// Name the owner's tabs by id and site alone, never by title or
        /// path, wherever they are listed: for a caller other than the
        /// owner, such as an agent over MCP.
        sites_only: bool,
    },
    /// The owner's running Chrome, through the jev-pilot extension: no
    /// prompt, and only what the extension's policy allows.
    Extension {
        /// Name the owner's tabs by id and site alone, as in attach mode.
        sites_only: bool,
    },
    /// A browser started for the run, on a throwaway profile.
    Fresh {
        /// The browser binary, when named.
        chrome: Option<std::path::PathBuf>,
        /// Whether it runs without a window.
        headless: bool,
    },
}

/// The browser a command drives, and which tab of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrowserTarget {
    /// Which browser.
    pub mode: BrowserMode,
    /// An existing tab, by id or a piece of its address.
    pub tab: Option<Box<str>>,
    /// An address to open in a new tab and drive.
    pub open: Option<Box<str>>,
    /// The addresses `navigate` may go to; the `--open` one first.
    pub urls: Vec<Box<str>>,
    /// Rows whose words contain any of these are never offered.
    ///
    /// For page furniture that outranks the content: a game's score bar
    /// that names the target looks like the best row on every page.
    pub skip: Vec<Box<str>>,
    /// Whether the run holds a WebAuthn virtual authenticator on its tab,
    /// which answers passkey prompts by itself. Over DevTools only.
    pub webauthn: bool,
}

impl BrowserTarget {
    /// Whether the owner's tabs are to be named by id and site alone,
    /// wherever they are listed.
    #[must_use]
    pub fn sites_only(&self) -> bool {
        matches!(
            self.mode,
            BrowserMode::Attach {
                sites_only: true,
                ..
            } | BrowserMode::Extension { sites_only: true }
        )
    }
}

/// A command line that could not be understood.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CliError {
    /// A flag that is not one of ours.
    ///
    /// Refused rather than taken as the goal: a mistyped `--device` would
    /// otherwise become the thing the run pursues, on whatever phone happened
    /// to be attached.
    UnknownFlag(String),
    /// A flag that needs a value did not get one.
    MissingValue(&'static str),
    /// A browser endpoint that is not a plain websocket on this machine.
    ///
    /// Apart from [`CliError::BadValue`] so the refusal can say what would be
    /// accepted: the rule is not one a caller guesses from the value alone.
    ForeignEndpoint(String),
    /// The id of a physical iPhone or iPad given as the device.
    ///
    /// Refused here rather than left to adb, whose "device not found" sends
    /// whoever reads it looking for a cable.
    IosDevice(String),
    /// An iOS Simulator given to `helper`, which is about an Android app.
    NoHelper(String),
    /// A value that is not what that flag accepts.
    BadValue {
        /// The flag.
        flag: &'static str,
        /// What followed it.
        got: String,
    },
    /// No goal was given.
    NoGoal,
    /// More than one goal was given.
    TooManyGoals,
    /// Two flags that cannot be used together.
    Conflict {
        /// The first.
        flag: &'static str,
        /// The one it conflicts with.
        with: &'static str,
        /// What to do instead.
        instead: &'static str,
    },
    /// A browser flag without `--browser`, or with the other mode.
    NeedsMode {
        /// The flag.
        flag: &'static str,
        /// The mode it belongs to.
        mode: &'static str,
    },
    /// A single word that is not a command.
    ///
    /// Refused rather than taken as the goal, as an unknown flag is: a
    /// mistyped `version` would otherwise be pursued on whatever phone
    /// happened to be attached. A goal is a sentence; a one-word goal meant
    /// as one goes after `--`.
    NotACommand(String),
    /// Started as a native messaging host by an extension other than
    /// jev-pilot's.
    ForeignOrigin(String),
    /// A secret's name, or a reference to one, that is not well formed.
    ///
    /// Carries no copy of what was given: a reference mistyped with the
    /// password in place of its name must not be printed back.
    BadSecret {
        /// Where it was.
        flag: &'static str,
    },
    /// Words for a field whose name holds an `=`.
    ///
    /// On the command line a field's name ends at the first `=`, so the
    /// words would be typed into another field. A shorter name serves, since
    /// a field is found by what its name contains.
    EqualsInField(String),
    /// A value whose command line does not read back as it, such as a path
    /// that is not valid Unicode, or a browser's addresses without the one it
    /// opens.
    Unwritable,
}

impl core::fmt::Display for CliError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::UnknownFlag(flag) => write!(f, "unknown option {flag}"),
            Self::MissingValue(flag) => write!(f, "{flag} needs a value"),
            Self::IosDevice(id) => write!(
                f,
                "{id}: a physical iPhone or iPad is not supported yet; on iOS, jev-pilot drives a \
                 Simulator"
            ),
            Self::NoHelper(id) => write!(
                f,
                "{id} is an iOS Simulator; the helper is an Android app, and a Simulator \
                 needs nothing installed first"
            ),
            Self::BadValue { flag, got } => write!(f, "{flag} cannot be {got:?}"),
            Self::ForeignEndpoint(got) => write!(
                f,
                "--endpoint must be a ws:// address on this machine (127.0.0.1, localhost or \
                 [::1]), not {got:?}"
            ),
            Self::NoGoal => f.write_str("no goal given: say what you want done, in quotes"),
            Self::Conflict {
                flag,
                with,
                instead,
            } => write!(f, "{flag} cannot be used with {with}: {instead}"),
            Self::NeedsMode { flag, mode } => write!(f, "{flag} needs --browser {mode}"),
            Self::NotACommand(word) => write!(
                f,
                "{word:?} is not a command. A goal is a sentence in quotes, like \
                 jev-pilot \"open settings\"; a one-word goal goes after --, like \
                 jev-pilot -- {word}. See jev-pilot --help for the commands"
            ),
            Self::TooManyGoals => {
                f.write_str("more than one goal given: put the whole goal in quotes")
            }
            Self::BadSecret { flag } => {
                write!(f, "{flag}: {}", crate::secret::NameError)
            }
            Self::EqualsInField(field) => write!(
                f,
                "a field name cannot contain '=': {field:?} would be read as another field"
            ),
            Self::Unwritable => {
                f.write_str("this cannot be written as a command line that reads back as itself")
            }
            Self::ForeignOrigin(origin) => {
                write!(f, "jev-pilot serves only its own extension, not {origin}")
            }
        }
    }
}

impl core::error::Error for CliError {}

/// Read a command line, without its program name.
///
/// # Errors
/// Returns [`CliError`] when the arguments are not a command this tool has.
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Invocation, CliError> {
    let mut args = args.into_iter().peekable();

    if let Some(command) = subcommand(&mut args) {
        return command;
    }

    let mut goal: Option<String> = None;
    // Whether the goal came after `--`, where a single word is meant as one.
    let mut goal_after_dashes = false;
    let mut device = None;
    let mut accept = Vec::new();
    let mut steps = DEFAULT_STEPS;
    let mut floor = default_floor();
    let mut desk = None;
    let mut app: Option<Box<str>> = None;
    let mut texts: Vec<(Box<str>, Box<str>)> = Vec::new();
    let mut plan = Vec::new();
    let mut avoid = Vec::new();
    let mut keys = None;
    let mut options_ended = false;
    let mut browser = BrowserFlags::default();

    while let Some(word) = args.next() {
        if !options_ended && browser.take(&word, &mut args)? {
            continue;
        }
        if options_ended || !word.starts_with('-') {
            goal_after_dashes = options_ended;
            if goal.replace(word).is_some() {
                return Err(CliError::TooManyGoals);
            }
            continue;
        }
        match word.as_str() {
            "--" => options_ended = true,
            "--device" | "-d" => device = Some(phone(&mut args)?),
            "--accept" | "-a" => accept.push(value(&mut args, "--accept")?),
            "--desk" => desk = Some(std::path::PathBuf::from(value(&mut args, "--desk")?)),
            "--steps" => {
                let got = value(&mut args, "--steps")?;
                steps = got
                    .parse()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or(CliError::BadValue {
                        flag: "--steps",
                        got,
                    })?;
            }
            "--app" => app = Some(value(&mut args, "--app")?.into_boxed_str()),
            "--then" => plan.push(value(&mut args, "--then")?),
            "--avoid" => avoid.push(value(&mut args, "--avoid")?),
            "--keys" => keys = Some(checked(value(&mut args, "--keys")?, "--keys")?),
            "--text" => {
                let (field, words) = field_text(value(&mut args, "--text")?)?;
                let words = checked(words.into(), "--text")?;
                texts.push((field, words.into_boxed_str()));
            }
            "--floor" => {
                let got = value(&mut args, "--floor")?;
                let parsed = got.parse::<f64>().ok().and_then(Confidence::new);
                floor = parsed.ok_or(CliError::BadValue {
                    flag: "--floor",
                    got,
                })?;
            }
            other => return Err(CliError::UnknownFlag(other.to_owned())),
        }
    }

    let browser = browser.finish(device.is_some(), app.is_some())?;
    let goal = goal.ok_or(CliError::NoGoal)?;
    if !goal_after_dashes && !goal.trim().contains(char::is_whitespace) {
        return Err(CliError::NotACommand(goal));
    }
    Ok(Invocation::Run(RunRequest {
        goal: goal.into_boxed_str(),
        device,
        browser,
        app,
        accept,
        texts,
        plan,
        avoid,
        keys,
        steps,
        floor,
        desk,
    }))
}

/// A command other than pursuing a goal, when the first word names one.
fn subcommand(
    args: &mut core::iter::Peekable<impl Iterator<Item = String>>,
) -> Option<Result<Invocation, CliError>> {
    // A command configured once and then forgotten, as `mcp` is in a client,
    // refuses a stray argument rather than ignoring it.
    fn alone(
        args: &mut impl Iterator<Item = String>,
        command: Invocation,
    ) -> Result<Invocation, CliError> {
        let _ = args.next();
        match args.next() {
            Some(other) => Err(CliError::UnknownFlag(other)),
            None => Ok(command),
        }
    }

    Some(match args.peek().map(String::as_str)? {
        // Chrome passes the caller's origin first, and on Windows a
        // `--parent-window` after it, which the host has no use for.
        origin if origin.starts_with("chrome-extension://") => {
            let origin = args.next().unwrap_or_default();
            host(&origin, args)
        }
        "extension" => {
            let _ = args.next();
            extension(args)
        }
        "--help" | "-h" | "help" => Ok(Invocation::Help),
        "--version" | "-V" | "version" => Ok(Invocation::Version),
        "devices" => {
            let _ = args.next();
            devices(args)
        }
        "update" => alone(args, Invocation::Update),
        "mcp" => alone(args, Invocation::Mcp),
        "observe" => {
            let _ = args.next();
            observe(args)
        }
        "helper" => {
            let _ = args.next();
            helper(args)
        }
        "secret" => {
            let _ = args.next();
            secret(args).map(Invocation::Secret)
        }
        _ => return None,
    })
}

/// Host mode, for the extension whose origin Chrome passed. On Windows
/// Chrome adds one `--parent-window=<handle>`; nothing else may follow.
fn host(origin: &str, rest: impl Iterator<Item = String>) -> Result<Invocation, CliError> {
    let mut parent_window = false;
    for word in rest {
        if word.starts_with("--parent-window=") && !parent_window {
            parent_window = true;
        } else {
            return Err(CliError::UnknownFlag(word));
        }
    }
    #[cfg(feature = "browser")]
    {
        let ours = format!(
            "chrome-extension://{}/",
            crate::browser::bridge::EXTENSION_ID
        );
        if origin != ours {
            return Err(CliError::ForeignOrigin(origin.to_owned()));
        }
    }
    // Without the browser, the binary cannot serve and says so when asked.
    let _ = origin;
    Ok(Invocation::Host)
}

/// Words to type, refused when they are a reference to a name that cannot be
/// one, so that a mistyped reference is caught before anything is driven
/// rather than typed as words.
fn checked(words: String, flag: &'static str) -> Result<String, CliError> {
    crate::secret::parse(&words).map_err(|_| CliError::BadSecret { flag })?;
    Ok(words)
}

/// What `secret generate` is to make, and whether it may replace what is filed.
fn generated(
    args: &mut impl Iterator<Item = String>,
) -> Result<(crate::secret::Shape, bool), CliError> {
    use crate::secret::{DEFAULT_LENGTH, Rules, Shape, Symbols};
    let mut shape = None;
    let mut replace = false;
    let mut rules = Rules::default();
    // The first flag that said anything about the rules.
    let mut asked = None;
    while let Some(word) = args.next() {
        let flag = match word.as_str() {
            "--digits" => "--digits",
            "--length" => "--length",
            "--min-upper" => "--min-upper",
            "--min-lower" => "--min-lower",
            "--min-digits" => "--min-digits",
            "--min-special" => "--min-special",
            "--special" => "--special",
            "--replace" => {
                replace = true;
                continue;
            }
            _ => return Err(CliError::UnknownFlag(word)),
        };
        if !matches!(flag, "--digits" | "--length") {
            let got = value(args, flag)?;
            asked = asked.or(Some(flag));
            if flag == "--special" {
                rules.symbols = Symbols::new(&got).ok_or(CliError::BadValue { flag, got })?;
                continue;
            }
            let least = got.parse().map_err(|_| CliError::BadValue { flag, got })?;
            match flag {
                "--min-upper" => rules.upper = least,
                "--min-lower" => rules.lower = least,
                "--min-digits" => rules.digits = least,
                _ => rules.special = least,
            }
            continue;
        }
        if shape.is_some() {
            return Err(CliError::Conflict {
                flag: "--digits",
                with: "--length",
                instead: "a secret is a PIN of digits or a password, not both",
            });
        }
        let got = value(args, flag)?;
        let size = got.parse().map_err(|_| CliError::BadValue { flag, got })?;
        shape = Some(if flag == "--digits" {
            Shape::Digits(size)
        } else {
            Shape::Length(size)
        });
    }
    let shape = match (shape, asked) {
        (Some(Shape::Digits(_)), Some(flag)) => {
            return Err(CliError::Conflict {
                flag: "--digits",
                with: flag,
                instead: "a PIN is digits alone, and the rules are a password's",
            });
        }
        (Some(Shape::Length(length)), Some(_)) => Shape::Ruled(Rules { length, ..rules }),
        (_, Some(_)) => Shape::Ruled(rules),
        (shape, None) => shape.unwrap_or(Shape::Length(DEFAULT_LENGTH)),
    };
    Ok((shape, replace))
}

/// The rest of `secret`.
fn secret(mut args: impl Iterator<Item = String>) -> Result<SecretCommand, CliError> {
    use crate::secret::Name;
    let name = |got: Option<String>, flag: &'static str| {
        let got = got.ok_or(CliError::MissingValue(flag))?;
        Name::new(&got).map_err(|_| CliError::BadSecret { flag })
    };
    let last = |rest: &mut dyn Iterator<Item = String>| match rest.next() {
        Some(other) => Err(CliError::UnknownFlag(other)),
        None => Ok(()),
    };
    let command = match args
        .next()
        .ok_or(CliError::MissingValue("secret"))?
        .as_str()
    {
        "set" => {
            let name = name(args.next(), "secret set")?;
            last(&mut args)?;
            SecretCommand::Set { name }
        }
        "generate" => {
            let name = name(args.next(), "secret generate")?;
            let (shape, replace) = generated(&mut args)?;
            SecretCommand::Generate {
                name,
                shape,
                replace,
            }
        }
        "rm" => {
            let name = name(args.next(), "secret rm")?;
            last(&mut args)?;
            SecretCommand::Remove { name }
        }
        "ls" => {
            let prefix = args.next().unwrap_or_default();
            last(&mut args)?;
            SecretCommand::List { prefix }
        }
        "provider" => match args
            .next()
            .ok_or(CliError::MissingValue("secret provider"))?
            .as_str()
        {
            "set" => {
                let name = name(args.next(), "secret provider set")?;
                // The command follows `--`, so its own flags are not ours.
                match args.next() {
                    Some(dashes) if dashes == "--" => {}
                    Some(other) => return Err(CliError::UnknownFlag(other)),
                    None => return Err(CliError::MissingValue("secret provider set --")),
                }
                let command: Vec<String> = args.by_ref().collect();
                if command.is_empty() {
                    return Err(CliError::MissingValue("secret provider set --"));
                }
                SecretCommand::ProviderSet { name, command }
            }
            "rm" => {
                let name = name(args.next(), "secret provider rm")?;
                last(&mut args)?;
                SecretCommand::ProviderRemove { name }
            }
            "ls" => {
                let prefix = args.next().unwrap_or_default();
                last(&mut args)?;
                SecretCommand::ProviderList { prefix }
            }
            other => return Err(CliError::NotACommand(format!("secret provider {other}"))),
        },
        other => return Err(CliError::NotACommand(format!("secret {other}"))),
    };
    Ok(command)
}

/// The rest of `extension`.
fn extension(mut args: impl Iterator<Item = String>) -> Result<Invocation, CliError> {
    let word = |got: Option<String>| got.ok_or(CliError::MissingValue("extension"));
    let command = match word(args.next())?.as_str() {
        "install" => match args.next() {
            None => ExtensionCommand::Install,
            Some(other) => return Err(CliError::UnknownFlag(other)),
        },
        "status" => ExtensionCommand::Status,
        "uninstall" => ExtensionCommand::Uninstall,
        "log" => ExtensionCommand::Log,
        "policy" => match word(args.next())?.as_str() {
            "sites" => {
                let add = match word(args.next())?.as_str() {
                    "add" => true,
                    "remove" => false,
                    other => return Err(CliError::NotACommand(other.to_owned())),
                };
                let got = value(&mut args, "sites")?;
                let origin = site_origin(&got).ok_or(CliError::BadValue { flag: "sites", got })?;
                ExtensionCommand::Sites {
                    add,
                    origin: origin.into(),
                }
            }
            "owner-tabs" => {
                let got = value(&mut args, "owner-tabs")?;
                ExtensionCommand::OwnerTabs(match got.as_str() {
                    "group" => OwnerTabs::Group,
                    "never" => OwnerTabs::Never,
                    _ => {
                        return Err(CliError::BadValue {
                            flag: "owner-tabs",
                            got,
                        });
                    }
                })
            }
            "run-tabs" => {
                let got = value(&mut args, "run-tabs")?;
                ExtensionCommand::RunTabs(match got.as_str() {
                    "keep" => RunTabs::Keep,
                    "close" => RunTabs::Close,
                    _ => {
                        return Err(CliError::BadValue {
                            flag: "run-tabs",
                            got,
                        });
                    }
                })
            }
            other => return Err(CliError::NotACommand(other.to_owned())),
        },
        other => return Err(CliError::NotACommand(other.to_owned())),
    };
    match args.next() {
        Some(other) => Err(CliError::UnknownFlag(other)),
        None => Ok(Invocation::Extension(command)),
    }
}

/// A site for the allowed list, as its origin in lower case: `http` or
/// `https`, a host, and perhaps a port. A `*.` before the host also allows
/// its subdomains. `None` for anything else.
#[must_use]
pub fn site_origin(site: &str) -> Option<String> {
    let site = site.to_ascii_lowercase();
    let (scheme, rest) = site.split_once("://")?;
    if !matches!(scheme, "http" | "https") {
        return None;
    }
    let (host, port) = match rest.rsplit_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (rest, None),
    };
    if port.is_some_and(|p| p.is_empty() || p.parse::<u16>().is_err()) {
        return None;
    }
    let name = host.strip_prefix("*.").unwrap_or(host);
    let label_ok = |label: &str| {
        !label.is_empty()
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if !name.split('.').all(label_ok) {
        return None;
    }
    Some(site)
}

/// The rest of `observe`: which device, or which browser.
fn observe(mut args: impl Iterator<Item = String>) -> Result<Invocation, CliError> {
    let mut device = None;
    let mut browser = BrowserFlags::default();
    while let Some(word) = args.next() {
        if browser.take(&word, &mut args)? {
            continue;
        }
        match word.as_str() {
            "--device" | "-d" => device = Some(phone(&mut args)?),
            other => return Err(CliError::UnknownFlag(other.to_owned())),
        }
    }
    let browser = browser.finish(device.is_some(), false)?;
    Ok(Invocation::Observe { device, browser })
}

/// The rest of `devices`: which browser's tabs, if any.
fn devices(mut args: impl Iterator<Item = String>) -> Result<Invocation, CliError> {
    let mut browser = BrowserFlags::default();
    while let Some(word) = args.next() {
        if !browser.take(&word, &mut args)? {
            return Err(CliError::UnknownFlag(word));
        }
    }
    Ok(Invocation::Devices {
        browser: browser.finish(false, false)?,
    })
}

/// Whether a browser endpoint is a plain websocket on this machine.
///
/// The DevTools endpoint carries the page and everything typed into it, with
/// no encryption, and a browser on another machine is not one a run should
/// reach; so only `ws://` to 127.0.0.1, `localhost` or `[::1]` is accepted.
#[must_use]
pub fn is_local_endpoint(endpoint: &str) -> bool {
    let Some(rest) = endpoint.strip_prefix("ws://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or_default();
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        bracketed.split(']').next().unwrap_or_default()
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// The browser flags as given, before they are checked against each other.
///
/// Public so that another program describing a browser, such as the MCP
/// server, fills in the same raw form the command line does and has it
/// checked by the same rules, rather than building a [`BrowserTarget`] past
/// them. Each field is the flag of that name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BrowserFlags {
    /// `--browser`: `attach`, `fresh` or `extension`.
    pub mode: Option<String>,
    /// `--channel`, attach only.
    pub channel: Option<String>,
    /// `--endpoint`, attach only.
    pub endpoint: Option<String>,
    /// `--allow-wait`, in seconds, attach only.
    pub allow_wait: Option<u64>,
    /// `--chrome`, fresh only.
    pub chrome: Option<String>,
    /// `--headless`, fresh only.
    pub headless: bool,
    /// `--sites-only`, extension and attach.
    pub sites_only: bool,
    /// `--tab`.
    pub tab: Option<String>,
    /// `--open`.
    pub open: Option<String>,
    /// Each `--url`.
    pub urls: Vec<String>,
    /// Each `--skip-row`.
    pub skip: Vec<String>,
    /// `--webauthn`, attach and fresh.
    pub webauthn: bool,
}

impl BrowserFlags {
    /// Take `word` and its value if it is a browser flag; `false` if it is not
    /// one.
    fn take(
        &mut self,
        word: &str,
        args: &mut impl Iterator<Item = String>,
    ) -> Result<bool, CliError> {
        match word {
            "--browser" => {
                let got = value(args, "--browser")?;
                if !BROWSER_MODES.contains(&got.as_str()) {
                    return Err(CliError::BadValue {
                        flag: "--browser",
                        got,
                    });
                }
                self.mode = Some(got);
            }
            "--channel" => {
                let got = value(args, "--channel")?;
                if !CHANNELS.contains(&got.as_str()) {
                    return Err(CliError::BadValue {
                        flag: "--channel",
                        got,
                    });
                }
                self.channel = Some(got);
            }
            "--endpoint" => {
                let got = value(args, "--endpoint")?;
                if !is_local_endpoint(&got) {
                    return Err(CliError::ForeignEndpoint(got));
                }
                self.endpoint = Some(got);
            }
            "--allow-wait" => {
                let got = value(args, "--allow-wait")?;
                self.allow_wait = Some(got.parse().ok().filter(|s| *s > 0).ok_or(
                    CliError::BadValue {
                        flag: "--allow-wait",
                        got,
                    },
                )?);
            }
            "--chrome" => self.chrome = Some(value(args, "--chrome")?),
            "--headless" => self.headless = true,
            "--sites-only" => self.sites_only = true,
            "--tab" => self.tab = Some(value(args, "--tab")?),
            "--open" => self.open = Some(value(args, "--open")?),
            "--url" => self.urls.push(value(args, "--url")?),
            "--skip-row" => self.skip.push(value(args, "--skip-row")?),
            "--webauthn" => self.webauthn = true,
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// The browser target these flags name, checked against each other;
    /// `None` when no browser was asked for.
    ///
    /// The values of single flags (a channel, an endpoint) are checked when
    /// the command line is read, so a target from here is whole only once
    /// its request has passed [`RunRequest::checked`] or
    /// [`Invocation::checked`].
    ///
    /// # Errors
    /// Returns [`CliError`] for an unknown mode, a flag of another mode, or
    /// a tab both chosen and opened.
    pub fn target(self) -> Result<Option<BrowserTarget>, CliError> {
        self.finish(false, false)
    }

    /// The browser target, checked against the rest of the command line.
    fn finish(self, device: bool, app: bool) -> Result<Option<BrowserTarget>, CliError> {
        let Some(mode) = self.mode.clone() else {
            let stray = [
                (self.channel.is_some(), "--channel", "attach"),
                (self.endpoint.is_some(), "--endpoint", "attach"),
                (self.allow_wait.is_some(), "--allow-wait", "attach"),
                (self.sites_only, "--sites-only", "extension|attach"),
                (self.chrome.is_some(), "--chrome", "fresh"),
                (self.headless, "--headless", "fresh"),
                (self.tab.is_some(), "--tab", "extension|attach|fresh"),
                (self.open.is_some(), "--open", "extension|attach|fresh"),
                (!self.urls.is_empty(), "--url", "extension|attach|fresh"),
                (
                    !self.skip.is_empty(),
                    "--skip-row",
                    "extension|attach|fresh",
                ),
                (self.webauthn, "--webauthn", "attach|fresh"),
            ];
            return match stray.into_iter().find(|(set, ..)| *set) {
                Some((_, flag, mode)) => Err(CliError::NeedsMode { flag, mode }),
                None => Ok(None),
            };
        };
        if device {
            return Err(CliError::Conflict {
                flag: "--device",
                with: "--browser",
                instead: "a browser run drives a tab; choose it with --tab or --open",
            });
        }
        if app {
            return Err(CliError::Conflict {
                flag: "--app",
                with: "--browser",
                instead: "say where the run may go with --open and --url",
            });
        }
        if self.tab.is_some() && self.open.is_some() {
            return Err(CliError::Conflict {
                flag: "--tab",
                with: "--open",
                instead: "drive an existing tab, or open a new one, not both",
            });
        }
        let mode = self.mode(&mode)?;
        let mut urls: Vec<Box<str>> = Vec::new();
        for url in self.open.iter().chain(&self.urls) {
            if !urls.iter().any(|u| **u == **url) {
                urls.push(url.as_str().into());
            }
        }
        Ok(Some(BrowserTarget {
            mode,
            tab: self.tab.map(Into::into),
            open: self.open.map(Into::into),
            urls,
            skip: self.skip.into_iter().map(Into::into).collect(),
            webauthn: self.webauthn,
        }))
    }

    /// The mode `--browser` named, refusing the flags of the other modes.
    fn mode(&self, mode: &str) -> Result<BrowserMode, CliError> {
        if !BROWSER_MODES.contains(&mode) {
            return Err(CliError::BadValue {
                flag: "--browser",
                got: mode.to_owned(),
            });
        }
        let attach_only = [
            (self.channel.is_some(), "--channel"),
            (self.endpoint.is_some(), "--endpoint"),
            (self.allow_wait.is_some(), "--allow-wait"),
        ];
        let fresh_only = [
            (self.chrome.is_some(), "--chrome"),
            (self.headless, "--headless"),
        ];
        Ok(if mode == "extension" {
            // The extension drives the owner's own Chrome, whose passkeys
            // are real; a run's authenticator would stand in for them.
            if self.webauthn {
                return Err(CliError::NeedsMode {
                    flag: "--webauthn",
                    mode: "attach|fresh",
                });
            }
            let stray = attach_only
                .into_iter()
                .map(|(set, flag)| (set, flag, "attach"))
                .chain(
                    fresh_only
                        .into_iter()
                        .map(|(set, flag)| (set, flag, "fresh")),
                );
            for (set, flag, mode) in stray {
                if set {
                    return Err(CliError::NeedsMode { flag, mode });
                }
            }
            BrowserMode::Extension {
                sites_only: self.sites_only,
            }
        } else if mode == "attach" {
            for (set, flag) in [
                (self.chrome.is_some(), "--chrome"),
                (self.headless, "--headless"),
            ] {
                if set {
                    return Err(CliError::NeedsMode {
                        flag,
                        mode: "fresh",
                    });
                }
            }
            BrowserMode::Attach {
                channel: self
                    .channel
                    .clone()
                    .unwrap_or_else(|| DEFAULT_CHANNEL.to_owned())
                    .into(),
                endpoint: self.endpoint.clone().map(Into::into),
                allow_wait: self.allow_wait.unwrap_or(DEFAULT_ALLOW_WAIT),
                sites_only: self.sites_only,
            }
        } else {
            for (set, flag) in [
                (self.channel.is_some(), "--channel"),
                (self.endpoint.is_some(), "--endpoint"),
                (self.allow_wait.is_some(), "--allow-wait"),
                (self.sites_only, "--sites-only"),
            ] {
                if set {
                    return Err(CliError::NeedsMode {
                        flag,
                        mode: "attach",
                    });
                }
            }
            BrowserMode::Fresh {
                chrome: self.chrome.clone().map(std::path::PathBuf::from),
                headless: self.headless,
            }
        })
    }
}

/// The rest of `helper`: whether to install, and on which device.
fn helper(mut args: impl Iterator<Item = String>) -> Result<Invocation, CliError> {
    let mut install = false;
    let mut device = None;
    while let Some(word) = args.next() {
        match word.as_str() {
            "install" => install = true,
            "--device" | "-d" => {
                let named = phone(&mut args)?;
                if is_simulator_id(&named) {
                    return Err(CliError::NoHelper(named));
                }
                device = Some(named);
            }
            other => return Err(CliError::UnknownFlag(other.to_owned())),
        }
    }
    Ok(Invocation::Helper { device, install })
}

/// A `--text` value: the field's name, then `=`, then the words.
///
/// Split once: a value may hold an `=`, and a field name that does is not
/// worth the ambiguity.
fn field_text(got: String) -> Result<(Box<str>, Box<str>), CliError> {
    match got.split_once('=') {
        Some((field, text)) => Ok((field.into(), text.into())),
        None => Err(CliError::BadValue {
            flag: "--text",
            got,
        }),
    }
}

/// What one number on the command line means for actions that cost differently.
///
/// `--floor` is reached for when a run keeps stopping to ask about ordinary
/// gestures, and lowering it is the right answer to that. It is never an answer
/// about the actions that end the run or leave the app: a run that gives up, or
/// walks out of the app it was asked about, on a 0.41 guess has not been made
/// cheaper, it has been made wrong. Those keep the default as their minimum.
///
/// Raising the floor raises all three. Asking for more care means more care
/// everywhere, never less of it somewhere.
fn floors_from(floor: Confidence) -> crate::act::Floors {
    use crate::act::{Consequence, Floors};

    let default = default_floor();
    let careful = if floor > default { floor } else { default };
    Floors::new(floor)
        .requiring_for(Consequence::Terminal, careful)
        .requiring_for(Consequence::Destructive, careful)
}

fn value(args: &mut impl Iterator<Item = String>, flag: &'static str) -> Result<String, CliError> {
    args.next().ok_or(CliError::MissingValue(flag))
}

/// The device named after `--device`.
fn phone(args: &mut impl Iterator<Item = String>) -> Result<String, CliError> {
    let named = value(args, "--device")?;
    if matches!(hex_groups(&named)[..], [8, 16] | [40]) {
        return Err(CliError::IosDevice(named));
    }
    Ok(named)
}

/// Whether this is an iOS Simulator's id, which is a UUID. adb has no serial
/// of that shape.
#[must_use]
pub fn is_simulator_id(id: &str) -> bool {
    hex_groups(id)[..] == [8, 4, 4, 4, 12]
}

/// How long each dash-separated group of an id in hex digits is; empty for an
/// id that has anything else in it.
///
/// Xcode's ids are told by this. A phone's since 2018 is eight and sixteen
/// digits, and an older phone's forty. adb has none of these shapes: its
/// serials are shorter, or addresses, or have letters past F.
fn hex_groups(id: &str) -> Vec<usize> {
    if id.chars().all(|c| c.is_ascii_hexdigit() || c == '-') {
        id.split('-').map(str::len).collect()
    } else {
        Vec::new()
    }
}

/// What to print for `--help`.
pub const USAGE: &str = "\
jev-pilot — drive an Android device, an iOS Simulator or a web browser toward a goal

USAGE
  jev-pilot [options] \"<goal>\"       pursue a goal
  jev-pilot devices                   list attached devices and running iOS
                                      Simulators (or, with --browser, a
                                      browser's tabs)
  jev-pilot observe                   print what the next step would be offered
  jev-pilot helper [install]          report on, or install, the on-device helper
  jev-pilot extension install         set up the bridge to Chrome's jev-pilot
                                      extension, in your own folders
  jev-pilot extension status          say what is set up, and whether Chrome answers
  jev-pilot extension uninstall       remove the bridge
  jev-pilot extension log             show the bridge's audit log
  jev-pilot extension policy sites add|remove <origin>
                                      allow a site, or stop allowing it; an empty
                                      list allows every site
  jev-pilot extension policy owner-tabs group|never
                                      whether --tab may take your own tabs in the
                                      'jev-pilot' tab group
  jev-pilot extension policy run-tabs keep|close
                                      whether the tabs a run opened are closed
                                      when it ends (your own tabs never are)
  jev-pilot secret set <name>         file a secret read from stdin (never an
                                      argument) in the macOS Keychain
  jev-pilot secret generate <name> [--digits <n> | --length <n>] [--replace]
                                      file a random PIN or password, shown to
                                      nobody (default: a 20-character password).
                                      For an app's password rules, add any of
                                      --min-upper, --min-lower, --min-digits and
                                      --min-special <n> (1 each unless given), and
                                      --special <symbols>, the only symbols to use
  jev-pilot secret rm <name>          remove a secret
  jev-pilot secret ls [<prefix>]      list secrets' names, never their values
  jev-pilot secret provider set <name> -- <command> [<arg>...]
                                      have a command's output be the secret,
                                      run when it is typed (one-time codes)
  jev-pilot secret provider rm|ls     remove, or list, providers
  jev-pilot mcp                       serve MCP over stdio, for an agent to drive runs
  jev-pilot update                    update to the latest release
  jev-pilot --version                 say which version this is

OPTIONS
  -d, --device <serial>   which device, when more than one is attached: an
                          Android serial, or an iOS Simulator's id
  -a, --accept <claim>    a claim that must hold on screen before success is
                          accepted; repeatable. Only write claims about text
                          the final screen actually shows.
      --steps <n>         how many steps before giving up (default 15)
      --app <package>     the app the goal is about, by its package name or
                          (iOS) bundle id; it is brought to the
                          front first, and the run knows when it has left it
      --text <field>=<words>
                          what to type into a field whose name contains
                          <field>; repeatable. Without it, a run stops and
                          asks for every field it means to fill
      --then <step>       one step of the goal, in the order the app asks for
                          it; repeatable. Each screen is then judged against
                          the next unfinished step rather than the whole goal
      --avoid <item>      an item to leave alone; repeatable. A row naming it
                          (ignoring case) is never acted on by the run's own
                          choice: the run asks instead
      --keys <keys>       keys to press in order on a keypad, such as a PIN;
                          the run keeps count and names the next one

  Anywhere words are typed (--text, --keys, an answer's text), secret:<name>
  types that secret, looked up when it is typed: the Keychain first, then a
  provider of that name. It goes only into a password, PIN or one-time-code
  field, and is shown everywhere as ‹secret:<name>›. Write secret::<words> to
  type secret:<words> as it is.
      --floor <0..1>      below this confidence the run asks you (default 0.6).
                          Lowering it applies to ordinary gestures only —
                          ending the run, and leaving the app, keep 0.6
      --desk <dir>        where questions are written, so another decider can
                          answer them by writing <dir>/answer.json; the run's
                          steps and its ending are kept there too
  -h, --help              this text

BROWSER (runs, observe and devices; needs a build with the `browser` feature)
      --browser extension drive your running Chrome through the jev-pilot
                          extension, with no prompt, within the sites and tabs
                          its policy allows. Set it up once with
                          `jev-pilot extension install`
      --browser attach    drive your running Chrome. Turn on remote debugging
                          at chrome://inspect/#remote-debugging, then click
                          Allow when Chrome asks (Enter chooses Cancel)
      --browser fresh     start a browser on a throwaway profile, removed at
                          the end
      --channel <name>    attach: stable (default), beta, dev or canary
      --endpoint <ws-url> attach: this browser websocket, instead of finding it
      --allow-wait <s>    attach: how long to wait for Allow (default 120)
      --sites-only        extension, attach: list tabs by id and site, with no
                          titles or paths
      --chrome <path>     fresh: the browser binary (else JEV_PILOT_CHROME,
                          else Chrome for Testing, Chromium or Chrome)
      --headless          fresh: run without a window
      --tab <id|text>     drive the tab with this id, or the one tab whose
                          address contains this text
      --open <url>        open a new tab at this address and drive it
      --url <url>         another address the run may navigate to; repeatable.
                          The --open address is always one of them
      --skip-row <text>   never offer a row whose words contain this text, such
                          as a page's score bar; repeatable
      --webauthn          attach, fresh: the run holds a virtual authenticator
                          on its tab, which answers passkey prompts by itself;
                          a passkey made there lasts until the run ends

ENVIRONMENT
  TYPESAFE_API_KEY        the key Jev is called with
  TYPESAFE_API_KEY_FILE   a file holding it instead
  JEV_PILOT_REQUESTS      a directory to keep every request in, as sent,
                          for replaying a step with its wording changed
  JEV_PILOT_DESK_ONLY     set: Jev is not asked about the screen; every step
                          goes to the desk, for a caller that decides itself
  JEV_PILOT_BAND          browser: how many viewports beyond the screen rows
                          are offered from (default 1)
  JEV_PILOT_LOAD_MS       browser: the longest a load is waited for (3000)
  JEV_PILOT_QUIET_CAP_MS  browser: the longest the quiet-page wait (3000)

The helper is strongly recommended: without it each screen read takes about
2.5s instead of about 60ms. `jev-pilot helper` says what a device needs.
";
