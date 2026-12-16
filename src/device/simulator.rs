//! Driving an iOS Simulator.
//!
//! Apple lets only a UI test read another app's screen or touch it, so this
//! device has a small one of its own, whose source is in `ios/` and travels in
//! this binary. The Xcode on this Mac builds it on first use, because a test
//! is tied to the Xcode that runs it. It then stays up for a while, answering
//! on loopback, because starting it takes several seconds.
//!
//! XCTest writes what it types in plain words to the Simulator's log and to
//! files of its own. Both are shut before anything is typed, and a runner whose
//! logs cannot be shut is not used: a password is typed the same way as
//! anything else.

use super::helper::Token;
use super::loopback::{Method, Reply, Request, Unreachable};
use super::{Command, Device, Performed};
use crate::act::{Direction, Swipe, SystemAct};
use crate::platform::{HierarchyError, Ios, Platform};
use crate::snapshot::Snapshot;
use core::fmt;
use core::time::Duration;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// The runner's source: where each file goes, and what is in it.
const SOURCES: [(&str, &str); 4] = [
    (
        "JevPilotRunner/Runner.swift",
        include_str!("../../ios/JevPilotRunner/Runner.swift"),
    ),
    (
        "JevPilotRunner/Server.swift",
        include_str!("../../ios/JevPilotRunner/Server.swift"),
    ),
    (
        "JevPilotRunner.xcodeproj/project.pbxproj",
        include_str!("../../ios/JevPilotRunner.xcodeproj/project.pbxproj"),
    ),
    (
        "JevPilotRunner.xcodeproj/xcshareddata/xcschemes/JevPilotRunner.xcscheme",
        include_str!(
            "../../ios/JevPilotRunner.xcodeproj/xcshareddata/xcschemes/JevPilotRunner.xcscheme"
        ),
    ),
];

/// The app Xcode wraps the runner in.
const RUNNER_APP: &str = "dev.jevpilot.runner.xctrunner";

/// The app that draws the home screen.
const HOME_SCREEN: &str = "com.apple.springboard";

/// Runs the test, and removes its result bundle however it ends: the bundle
/// lists every step, with the words that were typed. Nothing it prints is kept
/// for the same reason; what it says when it cannot start goes to `$4`.
const RUN: &str = "xcodebuild test-without-building \
    -project \"$1/JevPilotRunner.xcodeproj\" -scheme JevPilotRunner \
    -destination \"id=$2\" -derivedDataPath \"$1/build\" -resultBundlePath \"$3/run.xcresult\" \
    >/dev/null 2>\"$4\"; rm -rf \"$3\"";

/// How long the runner is given to come up, in half seconds.
const START_TRIES: u32 = 240;

/// How long a screen is given to begin changing after a gesture. XCTest
/// itself waits for an app to be idle before it reads one.
const SETTLE: Duration = Duration::from_millis(300);

/// What the device needs from the Mac it runs on: programs, files, one
/// loopback request and a clock. Tests script one.
pub trait Mac {
    /// Held while a runner is being started, so that two runs do not start
    /// two.
    type Lock;

    /// Run a program to its end and return what it printed.
    ///
    /// # Errors
    /// Returns [`SimulatorError::Program`] when it cannot be run or fails.
    fn run(&self, program: &str, args: &[&str]) -> Result<String, SimulatorError>;

    /// Start the test with `sh -c`, and leave it running after this program
    /// has ended. `args` are the script's own.
    ///
    /// # Errors
    /// Returns [`SimulatorError::Program`] when it cannot be started.
    fn start(&self, args: &[&str], env: &[(&str, &str)]) -> Result<(), SimulatorError>;

    /// Make one loopback request. A status is an answer, not an error.
    ///
    /// # Errors
    /// Returns [`Unreachable`] when nothing answers.
    fn ask(&self, request: &Request<'_>) -> Result<Reply, Unreachable>;

    /// Wait.
    fn pause(&self, how_long: Duration);

    /// A loopback port nothing is listening on.
    ///
    /// # Errors
    /// Returns [`SimulatorError::Files`] when the system gives none.
    fn free_port(&self) -> Result<u16, SimulatorError>;

    /// Where the runner is built and what is known of it is kept.
    ///
    /// # Errors
    /// Returns [`SimulatorError::Files`] when there is no such place.
    fn folder(&self) -> Result<PathBuf, SimulatorError>;

    /// Wait for the lock at this path, and hold it.
    ///
    /// # Errors
    /// Returns [`SimulatorError::Files`] when it cannot be made.
    fn lock(&self, path: &Path) -> Result<Self::Lock, SimulatorError>;

    /// What a file holds, if it is there.
    fn read(&self, path: &Path) -> Option<String>;

    /// Write a file only its owner can read, and the folders it is in.
    ///
    /// # Errors
    /// Returns [`SimulatorError::Files`] when it cannot be written.
    fn write(&self, path: &Path, contents: &str) -> Result<(), SimulatorError>;

    /// Remove a file or a folder, if it is there.
    fn remove(&self, path: &Path);
}

/// The Mac this program is running on.
#[derive(Debug, Clone, Copy, Default)]
pub struct ThisMac;

fn files(error: impl fmt::Display) -> SimulatorError {
    SimulatorError::Files(error.to_string().into())
}

impl Mac for ThisMac {
    type Lock = std::fs::File;

    fn run(&self, program: &str, args: &[&str]) -> Result<String, SimulatorError> {
        let failed = |said: String| SimulatorError::Program {
            program: program.into(),
            said: said.into(),
        };
        let output = std::process::Command::new(program)
            .args(args)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|error| failed(error.to_string()))?;
        let printed = String::from_utf8_lossy(&output.stdout);
        if output.status.success() {
            return Ok(printed.into_owned());
        }
        // Both, because xcodebuild says what went wrong on the first.
        let said = format!("{printed}\n{}", String::from_utf8_lossy(&output.stderr));
        let errors: Vec<&str> = said
            .lines()
            .filter(|line| line.contains("error:"))
            .collect();
        Err(failed(if errors.is_empty() {
            said.trim().to_owned()
        } else {
            errors.join("\n")
        }))
    }

    fn start(&self, args: &[&str], env: &[(&str, &str)]) -> Result<(), SimulatorError> {
        use std::process::Stdio;

        let mut command = std::process::Command::new("sh");
        command
            .args(["-c", RUN, "jev-pilot-runner"])
            .args(args)
            .envs(env.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        // A group of its own, so that Ctrl-C ends the run and not the runner.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        command
            .spawn()
            .map(drop)
            .map_err(|error| SimulatorError::Program {
                program: "sh".into(),
                said: error.to_string().into(),
            })
    }

    fn ask(&self, request: &Request<'_>) -> Result<Reply, Unreachable> {
        super::loopback::ask(request)
    }

    fn pause(&self, how_long: Duration) {
        std::thread::sleep(how_long);
    }

    fn free_port(&self) -> Result<u16, SimulatorError> {
        std::net::TcpListener::bind(("127.0.0.1", 0))
            .and_then(|listener| listener.local_addr())
            .map(|address| address.port())
            .map_err(files)
    }

    fn folder(&self) -> Result<PathBuf, SimulatorError> {
        std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join("Library/Caches/jev-pilot/ios"))
            .ok_or_else(|| files("cannot tell where your home directory is"))
    }

    fn lock(&self, path: &Path) -> Result<std::fs::File, SimulatorError> {
        self.write(path, "")?;
        let file = std::fs::File::open(path).map_err(files)?;
        file.lock().map_err(files)?;
        Ok(file)
    }

    fn read(&self, path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    fn write(&self, path: &Path, contents: &str) -> Result<(), SimulatorError> {
        use std::io::Write as _;

        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(files)?;
        }
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        options
            .open(path)
            .and_then(|mut file| file.write_all(contents.as_bytes()))
            .map_err(files)
    }

    fn remove(&self, path: &Path) {
        let _ = std::fs::remove_dir_all(path);
        let _ = std::fs::remove_file(path);
    }
}

/// What can go wrong driving a Simulator.
#[derive(Debug)]
#[non_exhaustive]
pub enum SimulatorError {
    /// A program of Xcode's could not be run, or failed.
    Program {
        /// The program.
        program: Box<str>,
        /// What it said.
        said: Box<str>,
    },
    /// A file this device keeps could not be written.
    Files(Box<str>),
    /// The runner did not come up.
    NotStarted(Box<str>),
    /// XCTest's own log files were not where they are known to be, so what is
    /// typed would be left in them.
    Logged,
    /// The runner stopped answering.
    Gone(Unreachable),
    /// The runner answered that it could not.
    Runner(Box<str>),
    /// The screen it sent could not be read.
    Hierarchy(HierarchyError),
    /// The app to open is not on this Simulator.
    NotInstalled(Box<str>),
    /// A command a Simulator has no form of.
    Unsupported {
        /// The command.
        gesture: &'static str,
    },
}

impl fmt::Display for SimulatorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Program { program, said } => {
                write!(
                    f,
                    "{program} failed, and driving a Simulator needs Xcode: {said}"
                )
            }
            Self::Files(error) => write!(f, "could not prepare the iOS runner: {error}"),
            Self::NotStarted(said) => {
                write!(f, "the iOS runner did not start on the Simulator")?;
                if said.is_empty() {
                    Ok(())
                } else {
                    write!(f, ": {said}")
                }
            }
            Self::Logged => f.write_str(
                "this version of Xcode keeps its test logs somewhere jev-pilot does not know, \
                 and passwords typed would be left in them, so the Simulator is not driven",
            ),
            Self::Gone(error) => write!(f, "the iOS runner stopped answering: {error}"),
            Self::Runner(said) => write!(f, "the iOS runner could not do that: {said}"),
            Self::Hierarchy(error) => write!(f, "{error}"),
            Self::NotInstalled(app) => write!(f, "{app} is not installed on this Simulator"),
            Self::Unsupported { gesture } => write!(f, "a Simulator has no {gesture}"),
        }
    }
}

impl core::error::Error for SimulatorError {}

/// A Simulator that is running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Simulator {
    /// Its id, as `--device` takes it.
    pub id: Box<str>,
    /// What Xcode calls it.
    pub name: Box<str>,
}

/// The iPhone and iPad Simulators now running.
///
/// # Errors
/// Returns [`SimulatorError::Program`] where there is no Xcode to ask.
pub fn booted<M: Mac>(mac: &M) -> Result<Vec<Simulator>, SimulatorError> {
    let listed = mac.run("xcrun", &["simctl", "list", "devices", "booted", "-j"])?;
    let listed: Value = serde_json::from_str(&listed).unwrap_or_default();
    let text = |device: &Value, name: &str| device[name].as_str().map(Box::from);
    Ok(listed["devices"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(runtime, _)| runtime.contains(".iOS-"))
        .filter_map(|(_, devices)| devices.as_array())
        .flatten()
        .filter(|device| device["state"] == "Booted")
        .filter_map(|device| {
            Some(Simulator {
                id: text(device, "udid")?,
                name: text(device, "name")?,
            })
        })
        .collect())
}

/// What tells one version of the runner's source from another (FNV-1a).
fn source_key() -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in SOURCES
        .iter()
        .flat_map(|(name, source)| name.bytes().chain(source.bytes()))
    {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Where a runner answers, and what it wants to hear.
#[derive(Debug, Clone)]
struct Session {
    port: u16,
    token: Token,
}

impl Session {
    fn parse(raw: &str) -> Option<Self> {
        let kept: Value = serde_json::from_str(raw).ok()?;
        Some(Self {
            port: u16::try_from(kept["port"].as_u64()?).ok()?,
            token: Token::from(kept["token"].as_str()?.to_owned()),
        })
    }

    fn written(&self) -> String {
        json!({"port": self.port, "token": self.token.expose()}).to_string()
    }

    fn ask<M: Mac>(
        &self,
        mac: &M,
        method: Method,
        path: &str,
        body: Option<&str>,
    ) -> Result<Reply, Unreachable> {
        mac.ask(&Request {
            method,
            url: &format!("http://127.0.0.1:{}{path}", self.port),
            token: Some(self.token.expose()),
            body,
        })
    }

    /// Whether a runner built from this source is at the other end.
    fn is_up<M: Mac>(&self, mac: &M) -> bool {
        self.ask(mac, Method::Get, "/ping", None)
            .is_ok_and(|reply| {
                reply.status == 200
                    && serde_json::from_str::<Value>(&reply.body)
                        .is_ok_and(|said| said["key"] == *source_key())
            })
    }
}

/// A running Simulator, read and driven through the runner.
#[derive(Debug)]
pub struct SimulatorDevice<M: Mac = ThisMac> {
    mac: M,
    id: Box<str>,
    session: Session,
}

impl SimulatorDevice {
    /// Reach the Simulator with this id, starting the runner when it is not
    /// up, and building it when it never was.
    ///
    /// # Errors
    /// Returns [`SimulatorError`] when the Simulator is not running, or the
    /// runner cannot be built or started on it.
    pub fn open(id: &str) -> Result<Self, SimulatorError> {
        Self::on(ThisMac, id)
    }
}

impl<M: Mac> SimulatorDevice<M> {
    /// As [`SimulatorDevice::open`], on a given Mac.
    ///
    /// # Errors
    /// As [`SimulatorDevice::open`].
    pub fn on(mac: M, id: &str) -> Result<Self, SimulatorError> {
        let session = reach(&mac, id)?;
        let device = Self {
            mac,
            id: id.into(),
            session,
        };
        device.tell_apps()?;
        Ok(device)
    }

    /// The Simulator's id.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Say which apps are installed. The runner can ask whether a given app is
    /// in front, and not which one is.
    fn tell_apps(&self) -> Result<(), SimulatorError> {
        let listed = self.mac.run("xcrun", &["simctl", "listapps", &self.id])?;
        let apps: Vec<&str> = listed
            .lines()
            .filter_map(|line| line.trim().strip_prefix("CFBundleIdentifier = "))
            .map(|id| id.trim_end_matches(';').trim_matches('"'))
            .filter(|id| *id != RUNNER_APP)
            .collect();
        self.act(&json!({"cmd": "apps", "apps": apps})).map(drop)
    }

    /// Send one action. The reason it was not carried out, if it was not.
    fn act(&self, action: &Value) -> Result<Option<Box<str>>, SimulatorError> {
        let reply = self
            .session
            .ask(
                &self.mac,
                Method::Post,
                "/action",
                Some(&action.to_string()),
            )
            .map_err(SimulatorError::Gone)?;
        if reply.status != 200 {
            return Err(SimulatorError::Runner(reply.body.into()));
        }
        let said: Value = serde_json::from_str(&reply.body).unwrap_or_default();
        Ok((said["success"] != true).then(|| {
            said["reason"]
                .as_str()
                .unwrap_or("it did not say why")
                .into()
        }))
    }
}

/// The runner that is up on this Simulator, or a new one.
fn reach<M: Mac>(mac: &M, id: &str) -> Result<Session, SimulatorError> {
    let folder = mac.folder()?;
    let kept = folder.join(format!("{id}.json"));
    let standing = || {
        mac.read(&kept)
            .and_then(|raw| Session::parse(&raw))
            .filter(|session| session.is_up(mac))
    };
    if let Some(session) = standing() {
        return Ok(session);
    }
    let _starting = mac.lock(&folder.join(format!("{id}.lock")))?;
    // Another run may have started it while this one waited.
    if let Some(session) = standing() {
        return Ok(session);
    }
    // One from another version is asked to go, and one that does not answer
    // is ended.
    if let Some(old) = mac.read(&kept).and_then(|raw| Session::parse(&raw)) {
        let _ = old.ask(mac, Method::Post, "/quit", None);
    }
    end(mac, id);

    let built = build(mac, &folder, id)?;
    // Off for the life of the Simulator, for this one kind of message.
    mac.run(
        "xcrun",
        &[
            "simctl",
            "spawn",
            id,
            "log",
            "config",
            "--subsystem",
            "com.apple.dt.xctest",
            "--mode",
            "level:off,persist:off",
        ],
    )?;
    let session = start(mac, &folder, &built, id)?;
    mac.write(&kept, &session.written())?;
    Ok(session)
}

/// End whatever runner is on this Simulator, and the Xcode that started it,
/// which would otherwise go on waiting for it. There may be none.
fn end<M: Mac>(mac: &M, id: &str) {
    let _ = mac.run("xcrun", &["simctl", "terminate", id, RUNNER_APP]);
    let xcode = format!("test-without-building .*JevPilotRunner.* id={id}");
    let _ = mac.run("pkill", &["-f", &xcode]);
}

/// Build the runner with this Mac's Xcode, unless that has been done.
fn build<M: Mac>(mac: &M, folder: &Path, id: &str) -> Result<PathBuf, SimulatorError> {
    let xcode = mac.run("xcodebuild", &["-version"])?;
    let xcode = xcode
        .split_whitespace()
        .next_back()
        .unwrap_or("unknown")
        .to_owned();
    let project = folder.join(format!("runner-{}-{xcode}", source_key()));
    let marker = project.join("built");
    if mac.read(&marker).is_some() {
        return Ok(project);
    }
    let _building = mac.lock(&folder.join("build.lock"))?;
    if mac.read(&marker).is_some() {
        return Ok(project);
    }
    for (name, source) in SOURCES {
        mac.write(&project.join(name), source)?;
    }
    mac.run(
        "xcodebuild",
        &[
            "build-for-testing",
            "-quiet",
            "-project",
            &project.join("JevPilotRunner.xcodeproj").to_string_lossy(),
            "-scheme",
            "JevPilotRunner",
            "-destination",
            &format!("id={id}"),
            "-derivedDataPath",
            &project.join("build").to_string_lossy(),
        ],
    )?;
    mac.write(&marker, "")?;
    Ok(project)
}

/// Start the runner, and shut its log files before it has typed anything.
fn start<M: Mac>(
    mac: &M,
    folder: &Path,
    project: &Path,
    id: &str,
) -> Result<Session, SimulatorError> {
    let session = Session {
        port: mac.free_port()?,
        token: Token::random().map_err(files)?,
    };
    // One of its own each time: the last runner removes its own as it goes.
    let results = folder.join(format!("results-{id}-{}", session.port));
    let complaint = folder.join(format!("{id}.log"));
    mac.remove(&results);
    mac.start(
        &[
            &project.to_string_lossy(),
            id,
            &results.to_string_lossy(),
            &complaint.to_string_lossy(),
        ],
        &[
            ("TEST_RUNNER_JEV_PORT", &session.port.to_string()),
            ("TEST_RUNNER_JEV_TOKEN", session.token.expose()),
            ("TEST_RUNNER_JEV_KEY", &source_key()),
        ],
    )?;
    let up = (0..START_TRIES).any(|_| {
        session.is_up(mac) || {
            mac.pause(Duration::from_millis(500));
            false
        }
    });
    if !up {
        end(mac, id);
        let said = mac.read(&complaint).unwrap_or_default();
        return Err(SimulatorError::NotStarted(said.trim().into()));
    }
    // The files stay open, so XCTest goes on writing to them and nothing can
    // read them.
    let (mut printed, mut kept) = (false, false);
    for _ in 0..40 {
        let gone = mac.run(
            "find",
            &[
                &results.to_string_lossy(),
                "-type",
                "f",
                "(",
                "-name",
                "StandardOutput*",
                "-o",
                "-name",
                "Session-*",
                ")",
                "-print",
                "-delete",
            ],
        )?;
        printed |= gone.contains("StandardOutput");
        kept |= gone.contains("Session-");
        if printed && kept {
            return Ok(session);
        }
        mac.pause(Duration::from_millis(250));
    }
    let _ = session.ask(mac, Method::Post, "/quit", None);
    Err(SimulatorError::Logged)
}

/// A command in the shape the runner takes, or the name of one it has no
/// form of.
fn action_for(command: &Command) -> Result<Value, &'static str> {
    Ok(match command {
        Command::Tap(at) => json!({"cmd": "tap", "x": at.x, "y": at.y}),
        Command::DoubleTap(at) => json!({"cmd": "double_tap", "x": at.x, "y": at.y}),
        // A Simulator's screen has no pressure to feel, and what a firm press
        // previews, a long one does.
        Command::LongPress(at) | Command::Peek(at) => {
            json!({"cmd": "long_press", "x": at.x, "y": at.y})
        }
        Command::TypeText { at, text } => {
            json!({"cmd": "type", "x": at.x, "y": at.y, "text": &**text})
        }
        Command::Scroll(direction) => json!({"cmd": "scroll", "direction": match direction {
            Direction::Up => "up",
            Direction::Down => "down",
        }}),
        Command::SwipeFrom { from, direction } => {
            json!({"cmd": "swipe", "x": from.x, "y": from.y, "direction": match direction {
                Swipe::Left => "left",
                Swipe::Right => "right",
            }})
        }
        Command::System(SystemAct::Home) => json!({"cmd": "home"}),
        Command::System(SystemAct::AppSwitcher) => json!({"cmd": "app_switcher"}),
        Command::System(SystemAct::Submit) => json!({"cmd": "submit"}),
        Command::Launch(app) => json!({"cmd": "launch", "app": &**app}),
        Command::System(SystemAct::Back) => return Err("Back button"),
        Command::Settle => return Err("gesture for waiting"),
        Command::Press { .. } | Command::Fill { .. } => return Err("page elements"),
        Command::Navigate(_) => return Err("address bar"),
        Command::SwitchTab(_) => return Err("tabs"),
        Command::Dialog(_) => return Err("page dialogs"),
    })
}

impl<M: Mac> Device for SimulatorDevice<M> {
    type Error = SimulatorError;

    fn platform(&self) -> &dyn Platform {
        &Ios
    }

    fn observe(&mut self) -> Result<Snapshot, SimulatorError> {
        let mut read = self.session.ask(&self.mac, Method::Get, "/screen", None);
        if read.is_err() {
            // It goes after a while with nobody asking, and a question to a
            // person can take longer than that. Reading twice does no harm.
            self.session = reach(&self.mac, &self.id)?;
            self.tell_apps()?;
            read = self.session.ask(&self.mac, Method::Get, "/screen", None);
        }
        let reply = read.map_err(SimulatorError::Gone)?;
        if reply.status != 200 {
            return Err(SimulatorError::Runner(reply.body.into()));
        }
        Ios.parse_hierarchy(&reply.body)
            .map_err(SimulatorError::Hierarchy)
    }

    fn perform(&mut self, command: &Command) -> Result<Performed, SimulatorError> {
        if matches!(command, Command::Settle) {
            self.mac.pause(SETTLE * 2);
            return Ok(Performed::Done);
        }
        let action =
            action_for(command).map_err(|gesture| SimulatorError::Unsupported { gesture })?;
        if let Command::Launch(app) = command {
            // XCTest waits a minute for an app that is not there.
            self.mac
                .run("xcrun", &["simctl", "get_app_container", &self.id, app])
                .map_err(|_| SimulatorError::NotInstalled(app.clone()))?;
        }
        let refused = self.act(&action)?;
        self.mac.pause(SETTLE);
        Ok(match (refused, command) {
            (None, _) => Performed::Done,
            // XCTest's account may quote the words, and they may be a secret.
            (Some(_), Command::TypeText { .. }) => {
                Performed::Refused("the field did not take the text".into())
            }
            (Some(reason), _) => Performed::Refused(reason),
        })
    }

    fn home_screen_app(&mut self) -> Option<Box<str>> {
        Some(HOME_SCREEN.into())
    }
}
