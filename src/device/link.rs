//! How an Android screen is read, across three readers, and the run's link to
//! the on-device helper: its tunnel, its session, and the rules for losing and
//! regaining it.
//!
//! The readers differ by roughly fifty times, and agree on what they see.
//! `uiautomator dump` spawns a JVM and then waits a hardcoded second for the
//! accessibility event stream to fall quiet, costing about 2.5s per
//! observation with no flag to relax it. The accessibility helper already
//! holds that session open and answers in about 50ms with the same document,
//! so the parser is shared. The privileged reader, an instrumentation in a
//! package of its own, reads through `UiAutomation` in about 200ms and is
//! refused no window; it is started the first time a screen needs it.
//!
//! Checked rather than assumed: on a scrolled search-results list the helper
//! and the CLI matched 23 of 23 labelled elements in both directions, with no
//! negative or off-screen bounds on either side. Their *total* node counts
//! differ — the helper prunes unlabelled structural wrappers — which looks
//! alarming and is not, because only labelled elements are ever acted on.
//! Worth re-checking on a busy screen after either side changes: a reader that
//! silently drops a row is worse than a slow one, because the loop reads the
//! absence as the screen genuinely not offering it.
//!
//! Everything here reaches the device through a
//! [`Host`](crate::device::host::Host), so the whole
//! sequence — which reader answers, when a token is pushed again, how long a
//! rebinding service is given, the order the privileged reader is stopped
//! in — can be played against a recorded conversation.

use crate::device::Command;
use crate::device::adb::{Adb, AdbError};
use crate::device::helper::{
    ACTION_PATH, Action, BUNDLED, DEEP_PORT, DEVICE_PORT, DUMP_PATH, HelperInfo, PROTOCOL_VERSION,
    Provision, READER_PACKAGE, Token,
};
use crate::device::host::{Host, Method, Request};
use crate::snapshot::Snapshot;
use core::time::Duration;

/// How many times a dump is retried before giving up.
const DUMP_ATTEMPTS: u32 = 5;

/// How many times a screen with nothing on it is read again.
const EMPTY_ATTEMPTS: u32 = 4;

/// The first backoff between those reads; it grows with each attempt.
const EMPTY_BACKOFF_MS: u64 = 150;

/// How many times the privileged reader is polled while it starts.
const DEEP_ATTEMPTS: u32 = 20;

/// How long between those polls.
const DEEP_POLL_MS: u64 = 250;

/// How long an accessibility service takes to rebind after a dump released
/// the `UiAutomation` connection that suppressed it.
const REBIND_MS: u64 = 1_500;

/// How long the instrumentation is given to let go of its `UiAutomation`
/// before the package is stopped outright.
const UNREGISTER_MS: u64 = 400;

/// Where a run reads screens from, and why.
///
/// The helper is an optimisation. Everything works without it — slower, and
/// with `uiautomator`'s occasional malformed boxes — so nothing here ever
/// fails a run for its absence.
///
/// Falling back is **one way**. `uiautomator dump` opens a `UiAutomation`
/// connection, and Android unbinds every accessibility service while one is
/// alive: the first CLI read silences the helper for about 1.5s. A reader that
/// tried to return would fail, fall back, and pay both costs on every
/// observation for the rest of the run. So the first failure settles it, and
/// the reason kept is the first one — what explains the run, rather than what
/// it led to.
///
/// Read-only outside this module: the link is the only thing that moves it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reader {
    uses_helper: bool,
    why: Option<Box<str>>,
    borrowed: u32,
    rebinding: bool,
}

impl Reader {
    /// Reading through the helper.
    const fn helper() -> Self {
        Self {
            uses_helper: true,
            why: None,
            borrowed: 0,
            rebinding: false,
        }
    }

    /// Reading through `uiautomator dump`, for the stated reason.
    fn cli(why: impl Into<Box<str>>) -> Self {
        Self {
            uses_helper: false,
            why: Some(why.into()),
            borrowed: 0,
            rebinding: false,
        }
    }

    /// Whether screens are coming from the helper.
    #[must_use]
    pub const fn uses_helper(&self) -> bool {
        self.uses_helper
    }

    /// Why the CLI is being used, when it is, or why a screen was borrowed.
    #[must_use]
    pub fn why(&self) -> Option<&str> {
        self.why.as_deref()
    }

    /// How many screens were read through the CLI without giving the helper up.
    #[must_use]
    pub const fn borrowed(&self) -> u32 {
        self.borrowed
    }

    /// Whether a CLI reading saw a screen the helper could not.
    ///
    /// An empty screen from the helper is not proof of an empty screen. Some
    /// windows are simply not served to an accessibility service: measured on
    /// a Pixel, Settings' Internet panel gave the helper one window and four
    /// nodes while `uiautomator dump` gave 111, and the platform's own window
    /// list showed the application window present, focused and active the
    /// whole time. `UiAutomation` is a privileged connection; an accessibility
    /// service asking for that window's content is given nothing.
    ///
    /// A screen that neither can read is genuinely empty — mid-transition, or
    /// a video filling the display — and is no reason to borrow anything.
    const fn cli_saw_more(helper_rows: usize, cli_rows: usize) -> bool {
        helper_rows == 0 && cli_rows > 0
    }

    /// The reason to record when the helper could not see a screen something
    /// privileged could, naming which reader saw it.
    fn blind_to_this_screen(rows: usize, reader: &str) -> String {
        format!(
            "the helper read no rows from a screen {reader} read {rows} from, \
             so that window is not served to an accessibility service"
        )
    }

    /// Read this one screen through the CLI, and keep the helper for the next.
    ///
    /// A screen the helper cannot see is a property of that screen, not of the
    /// helper: Settings' Wi-Fi panel is withheld from accessibility services
    /// while the rest of Settings is not. Giving the helper up for the whole
    /// run would pay 2.5s on every later read to solve a problem that ended
    /// with that screen.
    ///
    /// The dump this implies silences the helper for about 1.5s, so the next
    /// failure is forgiven once — see [`Self::forgives_a_failure`].
    fn borrow_cli(&mut self, why: impl Into<Box<str>>) {
        self.borrowed = self.borrowed.saturating_add(1);
        self.rebinding = true;
        self.why = Some(why.into());
    }

    /// Whether a dump we did is still expected to be suppressing the helper.
    ///
    /// An answer with no application window in it means one of two things: the
    /// screen is withheld from accessibility services, or the helper has not
    /// finished rebinding after a dump. The first will never improve and the
    /// second improves in about 1.5s, so only the second is worth waiting for.
    const fn rebinding(&self) -> bool {
        self.rebinding
    }

    /// Note that the helper has answered with a screen, so it is back.
    const fn settled(&mut self) {
        self.rebinding = false;
    }

    /// Whether the next helper failure means "still rebinding" rather than
    /// "gone", and should be waited out instead of ending its use.
    ///
    /// True exactly once after a borrow: `uiautomator dump` opens a
    /// `UiAutomation` connection and Android unbinds every accessibility
    /// service while one is alive, so the read straight after a dump finds the
    /// helper mid-rebind. A failure with no dump behind it is a real loss, and
    /// waiting on it would slow every remaining step.
    const fn forgives_a_failure(&mut self) -> bool {
        let forgiven = self.rebinding;
        self.rebinding = false;
        forgiven
    }

    /// Give up on the helper for the rest of this run.
    ///
    /// The first reason is kept: it is what explains the run.
    fn degrade(&mut self, why: impl Into<Box<str>>) {
        if self.uses_helper {
            self.uses_helper = false;
            self.why = Some(why.into());
        }
    }
}

/// Where the helper answers, and the token this run holds it with.
///
/// The helper holds one token and the last push wins, so another tool looking
/// at the same device takes this run's session away. Pushing again is the
/// whole recovery, which is why the token is kept.
#[derive(Debug)]
struct Tunnel {
    /// `http://127.0.0.1:<host port>`.
    base: Box<str>,
    session: Token,
}

/// The privileged reader, while it is running.
///
/// Holds the `adb` invocation so the instrumentation stays up: the command
/// does not return, and ending it on this side would not stop it on the
/// device anyway, so stopping is asked of the device on the way out.
#[derive(Debug)]
struct DeepReader<Held> {
    base: Box<str>,
    token: Token,
    held: Held,
}

/// What became of a gesture offered to the helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Delivered {
    /// The helper carried it out.
    Done,
    /// The app refused it: the helper answered `success: false`. Says nothing
    /// about the helper, which goes on reading; the gesture goes to the shell.
    Refused,
    /// Not the helper's to carry out: the run is not on the helper, the
    /// gesture has no helper form, or the helper would not act and has been
    /// given up. The gesture goes to the shell.
    NotTheHelpers,
}

/// The run's way of reading an Android screen: the helper while it answers,
/// the privileged reader for a screen withheld from it, `uiautomator dump`
/// when neither is there.
#[derive(Debug)]
pub struct HelperLink<H: Host> {
    /// Present while screens are read through the helper.
    tunnel: Option<Tunnel>,
    reader: Reader,
    /// Whether the last helper reading showed an application window.
    saw_an_application: bool,
    /// The privileged reader, once a screen has needed one.
    deep: Option<DeepReader<H::Held>>,
}

impl<H: Host> HelperLink<H> {
    /// Read through `uiautomator dump` for the whole run, for this reason.
    #[must_use]
    pub fn cli_only(why: impl Into<Box<str>>) -> Self {
        Self {
            tunnel: None,
            reader: Reader::cli(why),
            saw_an_application: true,
            deep: None,
        }
    }

    /// Open the link: read through the helper when this device has a usable
    /// one, and through the CLI when it does not.
    ///
    /// Opens the tunnel, checks that what answers is our own helper speaking a
    /// protocol this crate understands, gives it a fresh session token, and
    /// confirms the token took. The reader is chosen here and held: falling
    /// back to the CLI for a single observation would unbind the helper —
    /// Android suppresses every accessibility service while a `UiAutomation`
    /// connection is alive — and the next observation would fall back too,
    /// paying both costs for the rest of the run.
    ///
    /// Never fails for the helper's absence: the helper is an optimisation,
    /// and a run without one is slower rather than broken. [`Self::standing`]
    /// afterwards says which reader was chosen, and why. Never installs
    /// anything either: a device that lacks the helper is told so, and
    /// installing it is a separate step a person asks for.
    ///
    /// # Errors
    /// Returns [`AdbError`] only when the device itself cannot be questioned.
    pub fn open(host: &H, adb: &Adb) -> Result<Self, AdbError> {
        let provision = provision(host, adb)?;
        if !provision.is_ready() {
            return Ok(Self::cli_only(provision.advice()));
        }
        // A helper the device reports as ready and which does not answer has
        // been left unbound by a killed process. Rebinding it is cheaper than
        // a whole run at 2.5s a screen.
        if let Ok(link) = Self::attach(host, adb) {
            return Ok(link);
        }
        match revive(host, adb).and_then(|()| Self::attach(host, adb)) {
            Ok(link) => Ok(link),
            Err(error) => Ok(Self::cli_only(format!("helper did not answer: {error}"))),
        }
    }

    /// Reach the helper, check it, and give it this run's token.
    fn attach(host: &H, adb: &Adb) -> Result<Self, AdbError> {
        let base = tunnel_to(host, adb, DEVICE_PORT)?;
        let ping = answered(
            host,
            &Request {
                method: Method::Get,
                url: &format!("{base}/ping"),
                token: None,
                body: None,
            },
        )
        .map_err(|failure| AdbError::Failed {
            args: "helper".into(),
            stderr: failure.to_string().into_boxed_str(),
        })?;
        let info = HelperInfo::parse(&ping).ok_or_else(|| AdbError::Failed {
            args: "helper ping".into(),
            stderr: "the loopback port answered with something that is not a helper ping".into(),
        })?;
        if !info.usable() {
            return Err(AdbError::Failed {
                args: "helper ping".into(),
                stderr: format!(
                    "refusing to read screens from what answered on port {DEVICE_PORT}: \
                     it reports protocol {} where this crate speaks {PROTOCOL_VERSION}",
                    info.protocol_version(),
                )
                .into_boxed_str(),
            });
        }

        let session = Token::random().map_err(AdbError::Spawn)?;
        host.adb(&adb.push_token_args(&session))?;
        Ok(Self {
            tunnel: Some(Tunnel { base, session }),
            reader: Reader::helper(),
            saw_an_application: true,
            deep: None,
        })
    }

    /// Where this run is reading screens from, and why.
    #[must_use]
    pub const fn standing(&self) -> &Reader {
        &self.reader
    }

    /// Offer a gesture to the helper.
    ///
    /// A gesture through the helper is dispatched in-process; through the
    /// shell it spawns a process on the device, which measures at about
    /// 220ms. Text goes to the field directly rather than through the IME's
    /// key-character map, which silently drops everything outside ASCII.
    ///
    /// `size` is the display, for the gestures that carry a direction rather
    /// than geometry. A helper that would not act is given up, like one that
    /// would not read: the rest of the run belongs on the shell path.
    pub fn act(&mut self, host: &H, adb: &Adb, command: &Command, size: (i32, i32)) -> Delivered {
        let Some(tunnel) = &self.tunnel else {
            return Delivered::NotTheHelpers;
        };
        let Some(action) = Action::for_command(command, size) else {
            return Delivered::NotTheHelpers;
        };
        let url = format!("{}{ACTION_PATH}", tunnel.base);
        // Another tool on the same device takes the session by pushing its
        // own token; pushing ours again wins it back, as reads do.
        let outcome = with_session_reclaimed(
            || {
                answered(
                    host,
                    &Request {
                        method: Method::Post,
                        url: &url,
                        token: Some(tunnel.session.expose()),
                        body: Some(action.body()),
                    },
                )
                .map(|answer| Action::was_performed(&answer))
            },
            || host.adb(&adb.push_token_args(&tunnel.session)).map(|_| ()),
        );
        match outcome {
            Ok(true) => Delivered::Done,
            // Refused by the app, not by the helper. Flutter refuses
            // `ACTION_SET_TEXT` this way and the field stays empty, while the
            // same text typed through the shell into the same focused field
            // lands. The reader is left alone: it is reading this screen
            // perfectly well.
            Ok(false) => Delivered::Refused,
            Err(why) => {
                self.lose(format!("helper would not act: {why}"));
                Delivered::NotTheHelpers
            }
        }
    }

    /// Give the helper up for the rest of the run.
    fn lose(&mut self, why: impl Into<Box<str>>) {
        self.reader.degrade(why);
        self.tunnel = None;
    }

    /// Read the screen.
    ///
    /// A screen caught between two others parses to nothing, and handing
    /// that to a model asks it to choose among no rows — which it answers by
    /// waiting, spending a step to recover from a read that should have looked
    /// again. Reading faster made this visible rather than causing it: through
    /// the 2.5s CLI a transition was usually over before the dump returned,
    /// where the helper reads straight into it. A screen that is genuinely
    /// empty is returned as it is, once the attempts are spent.
    ///
    /// # Errors
    /// Returns [`AdbError`] when no reader can read the screen.
    pub fn observe(&mut self, host: &H, adb: &Adb) -> Result<Snapshot, AdbError> {
        let mut blank = self.read_screen(host, adb)?;
        for attempt in 1..EMPTY_ATTEMPTS {
            if blank.worth_acting_on() {
                return Ok(blank);
            }
            // The helper answered with no application window at all, only the
            // system's own. That is a screen withheld from accessibility
            // services, and no amount of asking again will change it: waiting
            // would only cost a second before the dump that was always going
            // to be needed.
            //
            // Unless a dump of ours is still suppressing the helper, in which
            // case the very same answer means it has not finished rebinding,
            // and patience is exactly what it needs.
            if !self.saw_an_application && !self.reader.rebinding() {
                break;
            }
            host.pause(Duration::from_millis(EMPTY_BACKOFF_MS * u64::from(attempt)));
            blank = self.read_screen(host, adb)?;
        }
        if blank.worth_acting_on() {
            return Ok(blank);
        }

        // Still nothing. An empty screen from the helper is not proof of an
        // empty screen: some windows are simply not served to an accessibility
        // service, and the CLI's privileged connection reads them anyway. One
        // dump settles which of the two this is.
        if self.reader.uses_helper() {
            // `UiAutomation` is refused no window, and answers in about 200ms
            // where `uiautomator dump` takes 2.5s. It costs a process to hold
            // open, so it is started the first time a screen turns out to need
            // it rather than for every run.
            let (via_cli, reader) = match self.read_deeply(host, adb) {
                Some(snapshot) => (snapshot?, "the privileged reader"),
                None => (read_via_cli(host, adb)?, "the uiautomator CLI"),
            };
            let seen = via_cli.refs().count();
            if Reader::cli_saw_more(0, seen) {
                // Borrowed for this screen, not given up for the run. Which
                // screens are withheld is a property of the screens: Settings'
                // Wi-Fi panel is, and the rest of Settings is not.
                self.reader
                    .borrow_cli(Reader::blind_to_this_screen(seen, reader));
            }
            // Whatever it saw is a better answer than the helper's nothing;
            // when the CLI saw nothing either the screen really is empty, which
            // is no fault of the helper's.
            return Ok(via_cli);
        }
        Ok(blank)
    }

    /// Stop what this link started on the device: the privileged reader.
    pub fn close(&mut self, host: &H, adb: &Adb) {
        if let Some(deep) = self.deep.take() {
            stop(host, adb, deep.held);
        }
    }

    /// One reading of the screen, from whichever reader is in use.
    fn read_screen(&mut self, host: &H, adb: &Adb) -> Result<Snapshot, AdbError> {
        // A helper that stops answering - killed by the ROM, switched off, or
        // cut off by a replug - must not end a run the CLI could finish. The
        // switch is permanent: see `Reader` for why going back is worse than
        // staying.
        let Some(tunnel) = &self.tunnel else {
            return read_via_cli(host, adb);
        };
        // Another tool took the session: push ours again rather than give
        // up a helper that is working perfectly well.
        let lost = match read_helper(host, adb, tunnel) {
            Ok(raw) => return self.helper_read(&raw),
            // A dump we ourselves just did silences the helper for about
            // 1.5s, so the read right after one finds it mid-rebind. That
            // failure means "not yet", and waiting it out is cheaper than
            // giving up the helper for every remaining step. A refused
            // token is not that, and waiting would not change it.
            Err(HelperFailure::Lost(_)) if self.reader.forgives_a_failure() => {
                host.pause(Duration::from_millis(REBIND_MS));
                // The wait is long enough for another driver to take the
                // session, and the read after it wins it back like any
                // other.
                match read_helper(host, adb, tunnel) {
                    Ok(raw) => return self.helper_read(&raw),
                    Err(error) => format!("helper did not come back: {error}"),
                }
            }
            Err(error) => format!("helper stopped answering: {error}"),
        };
        self.lose(lost);
        read_via_cli(host, adb)
    }

    /// A document the helper answered with.
    fn helper_read(&mut self, raw: &str) -> Result<Snapshot, AdbError> {
        self.saw_an_application = Adb::shows_an_application(raw);
        if self.saw_an_application {
            self.reader.settled();
        }
        parse(raw)
    }

    /// Read through the privileged reader, starting it if this is the first
    /// screen to need it.
    ///
    /// `None` when there is none to be had, so the caller falls back to the
    /// CLI. The two cannot both work: only one `UiAutomation` exists at a
    /// time, and `uiautomator dump` answers `Killed` while this runs.
    fn read_deeply(&mut self, host: &H, adb: &Adb) -> Option<Result<Snapshot, AdbError>> {
        if self.deep.is_none() {
            match start_deep_reader(host, adb) {
                Ok(reader) => self.deep = Some(reader),
                Err(error) => {
                    // Not fatal: the CLI still reads these screens, slower.
                    eprintln!("jev-pilot: could not start the privileged reader: {error}");
                    return None;
                }
            }
        }
        let reader = self.deep.as_ref()?;
        let read = answered(
            host,
            &Request {
                method: Method::Get,
                url: &format!("{}{DUMP_PATH}", reader.base),
                token: Some(reader.token.expose()),
                body: None,
            },
        );
        match read {
            Ok(raw) => Some(parse(&raw)),
            // Not fatal, for the same reason failing to start it is not: the
            // CLI reads these screens too, slower. The instrumentation is a
            // child process that the ROM may stop at any time, and a run that
            // ends because its fastest reader died has thrown away the two
            // slower ones that were still working.
            Err(error) => {
                eprintln!("jev-pilot: the privileged reader stopped answering: {error}");
                self.close(host, adb);
                None
            }
        }
    }
}

/// Why the helper did not do what it was asked.
///
/// Told apart by what the helper answered, not by the words of an error: a
/// refused token is a 401, and a failure whose prose happens to contain the
/// number (a port, say) is not one.
#[derive(Debug, Clone, PartialEq, Eq)]
enum HelperFailure {
    /// The helper answered 401: it holds another driver's token, or none.
    ///
    /// The helper keeps one token and the last push wins, so a second tool
    /// looking at the same device takes the first one's session away. That is
    /// recoverable by pushing again, and is not the helper being gone —
    /// treating it as a loss drops a run onto the 2.5s path for nothing.
    RefusedToken,
    /// The token was refused, and pushing it again did not win the session
    /// back. Says why, and what to do about it.
    SessionLost(Box<str>),
    /// The helper did not answer, or answered with a failure of its own.
    Lost(Box<str>),
}

impl core::fmt::Display for HelperFailure {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::RefusedToken => f.write_str("the helper refused this run's token (http 401)"),
            Self::SessionLost(why) | Self::Lost(why) => f.write_str(why),
        }
    }
}

/// Do something the helper must authorise, pushing this run's token again
/// once if the helper has stopped accepting it.
///
/// The helper keeps one token and the last push wins, so another run or
/// server using the same device takes this run's session away, and the next
/// request is refused with a 401. Pushing again wins it back. Reads have done
/// this all along; gestures did not, and a single refused gesture put the rest
/// of the run on the shell path.
///
/// Once, not in a loop: a token refused straight after it was pushed means
/// something else is pushing its own just as eagerly, and two programs
/// trading the session back and forth would both crawl. The reason returned
/// then says what is going on and how to end it.
///
/// Fails with [`HelperFailure::Lost`] as it came when the request failed for
/// anything but a refused token, and with [`HelperFailure::SessionLost`] when
/// no token could be pushed or the token was refused again after pushing.
fn with_session_reclaimed<T, E: core::fmt::Display>(
    mut attempt: impl FnMut() -> Result<T, HelperFailure>,
    mut push: impl FnMut() -> Result<(), E>,
) -> Result<T, HelperFailure> {
    match attempt() {
        Err(HelperFailure::RefusedToken) => {}
        done => return done,
    }
    if let Err(error) = push() {
        return Err(HelperFailure::SessionLost(
            format!(
                "the helper refused this run's token (http 401), and a fresh one could not \
                 be pushed: {error}"
            )
            .into_boxed_str(),
        ));
    }
    match attempt() {
        Err(HelperFailure::RefusedToken) => Err(HelperFailure::SessionLost(
            "the helper refused this run's token again straight after it was pushed \
             (http 401): another jev-pilot run or MCP server is driving this device and \
             pushing its own; stop the other one, then start this run again"
                .into(),
        )),
        done => done,
    }
}

/// Fetch a screen from the helper, pushing the token again once if another
/// driver has taken the session.
fn read_helper<H: Host>(host: &H, adb: &Adb, tunnel: &Tunnel) -> Result<String, HelperFailure> {
    let url = format!("{}{DUMP_PATH}", tunnel.base);
    with_session_reclaimed(
        || {
            answered(
                host,
                &Request {
                    method: Method::Get,
                    url: &url,
                    token: Some(tunnel.session.expose()),
                    body: None,
                },
            )
        },
        || host.adb(&adb.push_token_args(&tunnel.session)).map(|_| ()),
    )
}

/// The body of a successful answer, or what went wrong.
///
/// A 401 is read from the status, so a refused token is told apart from a
/// helper that is gone by what the helper said rather than by searching an
/// error's words for the number.
fn answered<H: Host>(host: &H, request: &Request<'_>) -> Result<String, HelperFailure> {
    let reply = host
        .ask(request)
        .map_err(|unreachable| HelperFailure::Lost(unreachable.0))?;
    match reply.status {
        200..300 => Ok(reply.body),
        401 => Err(HelperFailure::RefusedToken),
        status => Err(HelperFailure::Lost(
            format!("http status: {status}").into_boxed_str(),
        )),
    }
}

/// A tunnel to `device_port` on this device, as the address to send to.
///
/// A tunnel already reaching `device_port` on this device is reused. adb
/// allocates a fresh host port for every `tcp:0` and reclaims none, so
/// opening one per run leaks a port per run; reusing caps it at one.
fn tunnel_to<H: Host>(host: &H, adb: &Adb, device_port: u16) -> Result<Box<str>, AdbError> {
    let existing = host
        .adb(&adb.forward_list_args())
        .ok()
        .and_then(|listing| adb.parse_forward_reuse(&listing, device_port));
    let local = if let Some(port) = existing {
        port
    } else {
        let raw = host.adb(&adb.forward_args(device_port))?;
        Adb::parse_forward_port(&raw).ok_or_else(|| AdbError::Failed {
            args: "forward tcp:0".into(),
            stderr: format!("adb did not report a host port, said {raw:?}").into_boxed_str(),
        })?
    };
    Ok(format!("http://127.0.0.1:{local}").into_boxed_str())
}

/// What this device needs before the helper can serve it.
pub(crate) fn provision<H: Host>(host: &H, adb: &Adb) -> Result<Provision, AdbError> {
    let installed = Adb::parse_version_code(&host.adb(&adb.package_info_args(BUNDLED.package))?);
    let enabled = host.adb(&adb.enabled_services_args())?;
    Ok(Provision::assess(installed, &enabled))
}

/// Make the system bind a service that is enabled but not answering.
///
/// A killed process leaves the service listed as enabled and not bound,
/// and Android does not bind it again on its own. Every other service is kept
/// throughout, and the setting ends as it began.
fn revive<H: Host>(host: &H, adb: &Adb) -> Result<(), AdbError> {
    let settle = Duration::from_millis(crate::device::adb::AdbDevice::<H>::ENABLE_SETTLE_MS);
    let current = host.adb(&adb.enabled_services_args())?;
    let (without, with) = Provision::revival_of(&current);
    host.adb(&adb.set_enabled_services_args(&without))?;
    host.pause(settle);
    host.adb(&adb.set_enabled_services_args(&with))?;
    host.adb(&adb.enable_accessibility_args())?;
    host.pause(settle);
    Ok(())
}

/// Start the instrumentation and wait for it to answer.
///
/// One that was started and did not come up is stopped before the error is
/// returned: it may yet come up, and while its UiAutomation is alive
/// `uiautomator dump`, which the caller turns to next, answers `Killed`.
fn start_deep_reader<H: Host>(host: &H, adb: &Adb) -> Result<DeepReader<H::Held>, AdbError> {
    let held = host.hold(&adb.instrument_args())?;
    match come_up(host, adb) {
        Ok((base, token)) => Ok(DeepReader { base, token, held }),
        Err(error) => {
            stop(host, adb, held);
            Err(error)
        }
    }
}

/// Wait for a started privileged reader to answer, check it is ours, and
/// give it a token.
fn come_up<H: Host>(host: &H, adb: &Adb) -> Result<(Box<str>, Token), AdbError> {
    let base = tunnel_to(host, adb, DEEP_PORT)?;

    // It has a runtime to start before it can answer.
    let ping = format!("{base}/ping");
    let mut info = None;
    for _ in 0..DEEP_ATTEMPTS {
        host.pause(Duration::from_millis(DEEP_POLL_MS));
        let asked = answered(
            host,
            &Request {
                method: Method::Get,
                url: &ping,
                token: None,
                body: None,
            },
        );
        if let Ok(ping) = asked
            && let Some(parsed) = HelperInfo::parse(&ping)
        {
            info = Some(parsed);
            break;
        }
    }
    let info = info.ok_or(AdbError::Failed {
        args: "am instrument".into(),
        stderr: "the privileged reader never answered".into(),
    })?;
    if !info.usable() || !info.is_privileged() {
        return Err(AdbError::Failed {
            args: "am instrument".into(),
            stderr: "what answered was not this crate's privileged reader".into(),
        });
    }

    let token = Token::random().map_err(AdbError::Spawn)?;
    host.adb(&adb.push_token_to(READER_PACKAGE, &token))?;
    Ok((base, token))
}

/// Stop the privileged reader: stopping it is asked of the device.
///
/// `am instrument -w` does not return while the reader runs, so the child is
/// held rather than waited on — but killing that child leaves the
/// instrumentation running on the device, measured, and a `UiAutomation` left
/// alive keeps `uiautomator dump` answering `Killed` for every later run.
///
/// Stopping it kills its process, which is why it has a package of its own:
/// the accessibility service is not in it, and goes on answering.
fn stop<H: Host>(host: &H, adb: &Adb, held: H::Held) {
    // The `am instrument -w` client is ended first, and force-stopping
    // the package is the fallback rather than the first move.
    //
    // Order matters more than it looks. The instrumentation holds a
    // `UiAutomation`, and that registration lives in the system, not in
    // the process: force-stopping the process leaves it behind, and a
    // registered `UiAutomation` unbinds every accessibility service on
    // the device and refuses every new registration. The device then has
    // no working accessibility at all — not this helper, not
    // `uiautomator dump`, not anything else — until the framework is
    // restarted.
    //
    // Observed exactly that: `Bound services:{}` with three services
    // enabled, and `uiautomator dump` answering
    // "UiAutomationService ... already registered!".
    //
    // Ending the client lets ActivityManager tear the instrumentation
    // down, which unregisters properly.
    host.release(held);
    host.pause(Duration::from_millis(UNREGISTER_MS));
    let _ = host.adb(&adb.stop_instrument_args());
}

/// One reading through `uiautomator dump`, retrying while it is still
/// animating.
///
/// `uiautomator` waits for a one-second quiet gap in the accessibility event
/// stream within a ten-second budget, and offers no flag to relax either. A
/// screen with a spinner, a video, or a blinking cursor can miss that window
/// repeatedly, so the only remedy is to ask again.
fn read_via_cli<H: Host>(host: &H, adb: &Adb) -> Result<Snapshot, AdbError> {
    let args = adb.dump_args();
    let mut last_settled_failure = None;
    for attempt in 1..=DUMP_ATTEMPTS {
        match host.adb(&args) {
            Ok(raw) => return parse(&raw),
            Err(AdbError::NeverSettled { .. }) => {
                last_settled_failure = Some(attempt);
                host.pause(Duration::from_millis(300 * u64::from(attempt)));
            }
            Err(other) => return Err(other),
        }
    }
    Err(AdbError::NeverSettled {
        attempts: last_settled_failure.unwrap_or(DUMP_ATTEMPTS),
    })
}

/// Parse a hierarchy document as Android describes screens.
fn parse(raw: &str) -> Result<Snapshot, AdbError> {
    use crate::platform::Platform as _;
    let document = Adb::extract_hierarchy(raw).ok_or(AdbError::NoActiveWindow)?;
    crate::platform::Android
        .parse_hierarchy(document)
        .map_err(AdbError::Hierarchy)
}
