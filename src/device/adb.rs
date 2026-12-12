//! Driving an Android device through `adb`.
//!
//! Building an invocation is separated from running one: the argument vectors
//! are pure functions, so the escaping rules that actually bite — remote shell
//! quoting, the ASCII limit of `input text` — are testable without a phone.

use crate::act::{Direction, Swipe, SystemAct};
use crate::device::host::{Host, Machine};
use crate::device::link::{self, HelperLink, Reader};
use crate::snapshot::Point;
use core::fmt;
use core::time::Duration;

/// A device reachable over `adb`.
#[derive(Debug, Clone)]
pub struct Adb {
    serial: Box<str>,
}

/// Text that `input text` cannot deliver.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TextError {
    /// The string contains characters outside ASCII.
    NotAscii {
        /// The first character that cannot be typed.
        offender: char,
    },
}

impl fmt::Display for TextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAscii { offender } => write!(
                f,
                "`input text` cannot type {offender:?}: it maps keys through the \
                 active IME's key-character map, which covers ASCII only"
            ),
        }
    }
}

impl core::error::Error for TextError {}

impl Adb {
    /// Target a specific device by serial.
    #[must_use]
    pub fn new(serial: impl Into<Box<str>>) -> Self {
        Self {
            serial: serial.into(),
        }
    }

    /// The serial every invocation is pinned to.
    #[must_use]
    pub fn serial(&self) -> &str {
        &self.serial
    }

    /// Always name the device explicitly.
    ///
    /// Without `-s`, `adb` picks the only attached device and fails once a
    /// second appears — including a long-running run that a colleague plugs
    /// into halfway through.
    fn targeted(&self, rest: &[&str]) -> Vec<String> {
        let mut args = vec!["-s".to_owned(), self.serial.to_string()];
        args.extend(rest.iter().map(|part| (*part).to_owned()));
        args
    }

    /// Read the UI hierarchy, streamed straight to stdout.
    ///
    /// `exec-out` avoids writing to `/sdcard` and pulling the file back, which
    /// halves the round trips per observation.
    #[must_use]
    pub fn dump_args(&self) -> Vec<String> {
        self.targeted(&[
            "exec-out",
            "uiautomator",
            "dump",
            "--compressed",
            "/dev/tty",
        ])
    }

    /// Tap a point.
    #[must_use]
    pub fn tap_args(&self, point: Point) -> Vec<String> {
        self.targeted(&[
            "shell",
            "input",
            "tap",
            &point.x.to_string(),
            &point.y.to_string(),
        ])
    }

    /// Press and hold at a point.
    ///
    /// A swipe that goes nowhere: `input` has no long-press verb for touches,
    /// and a zero-distance swipe with a long duration is how the gesture is
    /// expressed. The hold must outlast Android's threshold of roughly half a
    /// second, or it lands as an ordinary tap.
    #[must_use]
    pub fn long_press_args(&self, at: Point) -> Vec<String> {
        const HOLD_MS: u32 = 700;
        let (x, y) = (at.x.to_string(), at.y.to_string());
        self.targeted(&[
            "shell",
            "input",
            "swipe",
            &x,
            &y,
            &x,
            &y,
            &HOLD_MS.to_string(),
        ])
    }

    /// Tap twice in quick succession at a point.
    ///
    /// Both taps travel in a single invocation. Each `adb shell` spawns a
    /// process on the device, and two separate calls routinely exceed the
    /// double-tap window, arriving as two unrelated single taps.
    #[must_use]
    pub fn double_tap_args(&self, at: Point) -> Vec<String> {
        let tap = format!("input tap {} {}", at.x, at.y);
        self.targeted(&["shell", &format!("{tap}; {tap}")])
    }

    /// Drag sideways from a point, as for swipe-to-delete.
    #[must_use]
    pub fn swipe_from_args(&self, from: Point, direction: Swipe, width: i32) -> Vec<String> {
        const DURATION_MS: u32 = 250;
        // Far enough to pass the gesture threshold, short of the screen edge
        // where the system claims the touch for back navigation.
        let travel = width / 3;
        let to = match direction {
            Swipe::Left => (from.x - travel).max(1),
            Swipe::Right => (from.x + travel).min(width - 1),
        };
        self.targeted(&[
            "shell",
            "input",
            "swipe",
            &from.x.to_string(),
            &from.y.to_string(),
            &to.to_string(),
            &from.y.to_string(),
            &DURATION_MS.to_string(),
        ])
    }

    /// Type into whatever currently has focus.
    ///
    /// # Errors
    /// Returns [`TextError::NotAscii`] for text the IME cannot deliver.
    pub fn type_text_args(&self, text: &str) -> Result<Vec<String>, TextError> {
        if let Some(offender) = text.chars().find(|c| !c.is_ascii()) {
            return Err(TextError::NotAscii { offender });
        }
        Ok(self.targeted(&["shell", "input", "text", &shell_quote(text)]))
    }

    /// How many characters [`Adb::clear_field_args`] deletes.
    pub const CLEARED_CHARS: usize = 64;

    /// Empty the focused field: move to its end, then delete back over what
    /// it holds.
    ///
    /// `input text` adds to whatever a field holds, where the helper's
    /// `ACTION_SET_TEXT` replaces it; clearing first makes the two paths agree,
    /// and keeps a retyped password from landing after the one already there.
    /// A password field does not say how much it holds, so a fixed run of
    /// deletes is sent, in one invocation; on an empty field they do nothing.
    #[must_use]
    pub fn clear_field_args(&self) -> Vec<String> {
        let mut keys = vec!["shell", "input", "keyevent", "KEYCODE_MOVE_END"];
        keys.extend(std::iter::repeat_n("KEYCODE_DEL", Self::CLEARED_CHARS));
        self.targeted(&keys)
    }

    /// Perform a system gesture.
    ///
    /// `AppSwitcher` is expressed as a key event here, which is correct on
    /// button navigation and unreliable under gesture navigation; see
    /// [`Navigation`].
    #[must_use]
    pub fn system_args(&self, gesture: SystemAct) -> Vec<String> {
        let keycode = match gesture {
            SystemAct::Back => "KEYCODE_BACK",
            SystemAct::Home => "KEYCODE_HOME",
            SystemAct::AppSwitcher => "KEYCODE_APP_SWITCH",
            SystemAct::Submit => "KEYCODE_ENTER",
        };
        self.targeted(&["shell", "input", "keyevent", keycode])
    }

    /// Ask the device which application draws the home screen.
    ///
    /// Resolved rather than recognised: a list of known launcher packages is
    /// wrong on the first device with a vendor launcher, and wrong again on
    /// any device where someone has installed their own.
    #[must_use]
    pub fn home_screen_args(&self) -> Vec<String> {
        self.targeted(&[
            "shell",
            "cmd",
            "package",
            "resolve-activity",
            "--brief",
            "-c",
            "android.intent.category.HOME",
            "-a",
            "android.intent.action.MAIN",
        ])
    }

    /// The package of the component `resolve-activity --brief` settled on.
    ///
    /// The component is the last non-empty line; everything above it is the
    /// resolution's own reporting. A device with no home activity at all, or
    /// one answering something that is not a component, gives `None`.
    #[must_use]
    pub fn parse_home_screen(raw: &str) -> Option<Box<str>> {
        raw.lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())?
            .split_once('/')
            .map(|(package, _)| package.into())
    }

    /// Bring an installed package to the foreground.
    ///
    /// Through `monkey` rather than `am start`: it resolves the launchable
    /// activity itself, and the activity name is something a run driving an
    /// arbitrary app has no way to know.
    #[must_use]
    pub fn launch_args(&self, package: &str) -> Vec<String> {
        self.targeted(&[
            "shell",
            "monkey",
            "-p",
            package,
            "-c",
            "android.intent.category.LAUNCHER",
            "1",
        ])
    }

    /// Read the display size.
    #[must_use]
    pub fn size_args(&self) -> Vec<String> {
        self.targeted(&["shell", "wm", "size"])
    }

    /// Swipe up from the bottom edge and dwell, opening the app switcher.
    ///
    /// The gesture-navigation equivalent of the recents key. The dwell matters:
    /// the same swipe without it goes to the home screen.
    #[must_use]
    pub fn app_switcher_swipe_args(&self, width: i32, height: i32) -> Vec<String> {
        const DWELL_MS: u32 = 400;
        let x = (width / 2).to_string();
        let bottom = (height - 1).to_string();
        let midway = (height / 2).to_string();
        self.targeted(&[
            "shell",
            "input",
            "swipe",
            &x,
            &bottom,
            &x,
            &midway,
            &DWELL_MS.to_string(),
        ])
    }

    /// The hierarchy document, without what `uiautomator` prints around it.
    ///
    /// The tool writes its own status line to the same stream as the document
    /// ("UI hierchary dumped to: ...", misspelling included). XML permits
    /// nothing after the root element, so leaving it attached fails the parse
    /// of an otherwise perfectly good screen.
    #[must_use]
    pub fn extract_hierarchy(raw: &str) -> Option<&str> {
        const CLOSE: &str = "</hierarchy>";
        let start = raw.find("<hierarchy")?;
        // Searched from the opening tag onward, not from the whole string: a
        // truncated or interleaved stream can carry a closing tag *before* the
        // opening one, and an unchecked range there is inverted rather than
        // empty, which panics on the slice.
        let tail = raw.get(start..)?;
        let end = start + tail.rfind(CLOSE)? + CLOSE.len();
        raw.get(start..end)
    }

    /// Swipe to scroll one view in `direction`.
    ///
    /// The gesture stays within the middle band of the screen. Starting at the
    /// very edge would be read as system navigation — a bottom-edge swipe is
    /// home, a side-edge swipe is back — rather than as scrolling content.
    #[must_use]
    pub fn scroll_args(&self, direction: Direction, width: i32, height: i32) -> Vec<String> {
        const DURATION_MS: u32 = 300;
        let x = (width / 2).to_string();
        let near = (height * 3 / 4).to_string();
        let far = (height / 4).to_string();
        // Dragging the content up reveals what is below it.
        let (from, to) = match direction {
            Direction::Down => (&near, &far),
            Direction::Up => (&far, &near),
        };
        self.targeted(&[
            "shell",
            "input",
            "swipe",
            &x,
            from,
            &x,
            to,
            &DURATION_MS.to_string(),
        ])
    }

    /// The display size `wm size` reports, in pixels.
    ///
    /// An `Override size` line wins when present: that is what is actually
    /// rendered, and so what the hierarchy's bounds are expressed in.
    #[must_use]
    pub fn parse_size(raw: &str) -> Option<(i32, i32)> {
        let read = |label: &str| {
            let line = raw
                .lines()
                .find(|line| line.trim_start().starts_with(label))?;
            let (width, height) = line.rsplit_once(':')?.1.trim().split_once('x')?;
            Some((width.trim().parse().ok()?, height.trim().parse().ok()?))
        };
        read("Override size").or_else(|| read("Physical size"))
    }

    /// What `uiautomator` said went wrong, if anything.
    ///
    /// Read before the exit status, not after: the tool reports these on stderr
    /// and, depending on the build, may also exit non-zero for them. Judging
    /// the status first turns a retryable condition into a fatal one and loses
    /// the actionable "unlock the device" message.
    #[must_use]
    pub fn classify_stderr(stderr: &str) -> Option<DumpFailure> {
        if stderr.contains("null root node") {
            return Some(DumpFailure::NoActiveWindow);
        }
        if stderr.contains("could not get idle state") {
            return Some(DumpFailure::NeverSettled);
        }
        None
    }

    /// Open a tunnel from a host port to a port on the device.
    ///
    /// `tcp:0` asks adb to allocate the host port and print it. A fixed number
    /// would collide the moment a second process attached to the same phone.
    #[must_use]
    pub fn forward_args(&self, device_port: u16) -> Vec<String> {
        self.targeted(&["forward", "tcp:0", &format!("tcp:{device_port}")])
    }

    /// The host port adb allocated, as it prints it.
    #[must_use]
    pub fn parse_forward_port(raw: &str) -> Option<u16> {
        raw.trim().lines().next()?.trim().parse().ok()
    }

    /// Every forward adb currently holds, for every device.
    ///
    /// `--list` ignores `-s` and prints the whole table, so the serial is
    /// matched in [`Self::parse_forward_reuse`] rather than by adb.
    #[must_use]
    pub fn forward_list_args(&self) -> Vec<String> {
        self.targeted(&["forward", "--list"])
    }

    /// Close a tunnel by the host port it occupies.
    #[must_use]
    pub fn forward_remove_args(&self, local_port: u16) -> Vec<String> {
        self.targeted(&["forward", "--remove", &format!("tcp:{local_port}")])
    }

    /// The host port of a tunnel already reaching `device_port` on this device.
    ///
    /// adb allocates a fresh host port for every `tcp:0` and never reclaims
    /// one, so opening a tunnel per run leaks a port per run. Reusing the
    /// existing tunnel caps it at one per device port. Lines read
    /// `<serial> tcp:<local> tcp:<remote>`, and a row for another device
    /// reaches another phone's screen, so the serial must match.
    #[must_use]
    pub fn parse_forward_reuse(&self, raw: &str, device_port: u16) -> Option<u16> {
        let remote = format!("tcp:{device_port}");
        raw.lines()
            .filter_map(|line| {
                let mut fields = line.split_whitespace();
                Some((fields.next()?, fields.next()?, fields.next()?))
            })
            .find(|&(serial, _, found)| serial == &*self.serial && found == remote)
            .and_then(|(_, local, _)| local.strip_prefix("tcp:")?.parse().ok())
    }

    /// What `dumpsys package` says about the helper, to read its version from.
    #[must_use]
    pub fn package_info_args(&self, package: &str) -> Vec<String> {
        self.targeted(&["shell", "dumpsys", "package", package])
    }

    /// The `versionCode` in a `dumpsys package` report.
    ///
    /// The word appears in several unrelated lines, so the number is taken
    /// from the first `versionCode=` and nothing else.
    #[must_use]
    pub fn parse_version_code(raw: &str) -> Option<u32> {
        raw.split("versionCode=")
            .nth(1)?
            .split(|c: char| !c.is_ascii_digit())
            .next()?
            .parse()
            .ok()
    }

    /// Read the accessibility services the device has switched on.
    #[must_use]
    pub fn enabled_services_args(&self) -> Vec<String> {
        self.targeted(&[
            "shell",
            "settings",
            "get",
            "secure",
            "enabled_accessibility_services",
        ])
    }

    /// Write the accessibility services the device should have switched on.
    ///
    /// The value must already include everything that was there: see
    /// [`Provision::enabled_services_with_helper`].
    ///
    /// [`Provision::enabled_services_with_helper`]: crate::device::helper::Provision::enabled_services_with_helper
    #[must_use]
    pub fn set_enabled_services_args(&self, services: &str) -> Vec<String> {
        self.targeted(&[
            "shell",
            "settings",
            "put",
            "secure",
            "enabled_accessibility_services",
            &shell_quote(services),
        ])
    }

    /// Switch the accessibility subsystem on, which `put` alone does not do.
    #[must_use]
    pub fn enable_accessibility_args(&self) -> Vec<String> {
        self.targeted(&[
            "shell",
            "settings",
            "put",
            "secure",
            "accessibility_enabled",
            "1",
        ])
    }

    /// Install an APK, replacing any older build of the same package.
    #[must_use]
    pub fn install_args(&self, apk_path: &str) -> Vec<String> {
        self.targeted(&["install", "-r", apk_path])
    }

    /// Hand the helper the session token for this run.
    ///
    /// The receiver is named explicitly rather than left to the action alone,
    /// so the broadcast cannot be picked up by another app that registered the
    /// same action. On the device side the receiver is guarded by
    /// `WRITE_SECURE_SETTINGS`, which only the adb shell user and the system
    /// hold.
    #[must_use]
    pub fn push_token_args(&self, token: &crate::device::helper::Token) -> Vec<String> {
        self.push_token_to(crate::device::helper::PACKAGE, token)
    }

    /// Hand one of the two packages its session token.
    ///
    /// The action is the receiving package's own, so neither can be given the
    /// other's token by a broadcast meant for it.
    #[must_use]
    pub fn push_token_to(
        &self,
        package: &str,
        token: &crate::device::helper::Token,
    ) -> Vec<String> {
        self.targeted(&[
            "shell",
            "am",
            "broadcast",
            "-n",
            &format!("{package}/dev.jevpilot.helper.TokenReceiver"),
            "-a",
            &format!("{package}.SET_TOKEN"),
            "--es",
            "token",
            &shell_quote(token.expose()),
        ])
    }

    /// Start the privileged reader on the device.
    ///
    /// `-w` is not optional: without it the platform never builds the
    /// `UiAutomation` connection, and the instrumentation finds
    /// `getUiAutomation` handing back null. The command does not return while
    /// the reader runs, so a caller keeps the child rather than waiting on it.
    #[must_use]
    pub fn instrument_args(&self) -> Vec<String> {
        self.targeted(&[
            "shell",
            "am",
            "instrument",
            "-w",
            crate::device::helper::DEEP_READER,
        ])
    }

    /// Stop the privileged reader.
    ///
    /// Asked of the device, because killing the adb child on this side leaves
    /// the instrumentation running there. By package, not by class: an app
    /// process is named after its package, so matching on the class name found
    /// nothing and left the reader running after every run.
    ///
    /// Stopping the whole package is safe only because the reader has one of
    /// its own; the accessibility service is not in it.
    #[must_use]
    pub fn stop_instrument_args(&self) -> Vec<String> {
        self.targeted(&[
            "shell",
            "am",
            "force-stop",
            crate::device::helper::READER_PACKAGE,
        ])
    }

    /// Whether a hierarchy shows an application, rather than only the
    /// system's own windows.
    ///
    /// Used to tell a screen that is withheld from accessibility services from
    /// one caught mid-transition. Both parse to no actionable rows and they
    /// want opposite treatment: the first will never improve and needs the
    /// 2.5s dump now, the second improves in 150ms and needs only patience.
    ///
    /// Only the helper's documents carry `window-type`; `uiautomator`'s do
    /// not, and a document without the attribute at all is not withholding
    /// anything.
    #[must_use]
    pub fn shows_an_application(raw: &str) -> bool {
        !raw.contains("window-type=") || raw.contains(r#"window-type="application""#)
    }

    /// Ask adb which devices are attached.
    #[must_use]
    pub fn devices_args() -> Vec<String> {
        vec!["devices".to_owned()]
    }

    /// The serials `adb devices` reports as ready to be driven.
    ///
    /// A device that is `unauthorized` or `offline` is listed by adb but
    /// cannot be driven, and offering one as a choice only moves the failure
    /// somewhere less clear.
    #[must_use]
    pub fn parse_devices(raw: &str) -> Vec<String> {
        raw.lines()
            .skip_while(|line| line.starts_with("List of devices"))
            .filter_map(|line| {
                let (serial, state) = line.split_once('\t')?;
                (state.trim() == "device").then(|| serial.trim().to_owned())
            })
            .collect()
    }

    /// Read the device's navigation mode.
    #[must_use]
    pub fn navigation_args(&self) -> Vec<String> {
        self.targeted(&["shell", "settings", "get", "secure", "navigation_mode"])
    }
}

/// A dump failure `uiautomator` reports in prose rather than in its status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DumpFailure {
    /// The screen never stopped animating long enough to be read.
    NeverSettled,
    /// There was no readable window, which usually means a locked screen.
    NoActiveWindow,
}

/// How the device is navigated, which decides how the app switcher is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Navigation {
    /// Three-button or two-button navigation.
    Buttons,
    /// Gesture navigation, where there is no recents key binding.
    Gesture,
}

impl Navigation {
    /// Read the value `settings get secure navigation_mode` reports.
    ///
    /// `2` is gesture navigation; `0` and `1` are button and pill navigation.
    /// An unreadable value is treated as gesture, because assuming the key
    /// event works when it does not leaves a step silently doing nothing.
    #[must_use]
    pub fn from_setting(raw: &str) -> Self {
        match raw.trim() {
            "0" | "1" => Self::Buttons,
            _ => Self::Gesture,
        }
    }

    /// Whether `KEYCODE_APP_SWITCH` actually opens the recents view.
    ///
    /// Under gesture navigation there is no recents key binding at all, so the
    /// key event is accepted and does nothing.
    #[must_use]
    pub const fn app_switcher_responds_to_keyevent(self) -> bool {
        matches!(self, Self::Buttons)
    }
}

/// Quote a string so the device's shell sees it as one literal argument.
///
/// `adb shell` joins its arguments into a command string that the *device*
/// parses, so a metacharacter surviving the local exec is still interpreted
/// there: an unquoted `&` truncates the command and types half the text.
/// Single quotes suppress every expansion; an embedded single quote is closed,
/// escaped, and reopened.
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// A live Android device driven through the `adb` binary.
///
/// The machine it runs on is a [`Host`], [`Machine`] unless a caller says
/// otherwise, so the whole sequence of reads and gestures can be played
/// against a scripted host with no phone attached.
#[derive(Debug)]
pub struct AdbDevice<H: Host = Machine> {
    host: H,
    /// How screens are read and, while the helper answers, where gestures go.
    link: HelperLink<H>,
    adb: Adb,
    navigation: Option<Navigation>,
    size: Option<(i32, i32)>,
    /// Which package draws the home screen, asked for at most once.
    ///
    /// A cell rather than a plain field so that "asked, and the device would
    /// not say" is remembered: the answer cannot change under a running loop,
    /// and an unremembered negative costs an `adb` round trip every step.
    home_screen: std::cell::OnceCell<Option<Box<str>>>,
}

/// Something went wrong talking to the device.
#[derive(Debug)]
#[non_exhaustive]
pub enum AdbError {
    /// The `adb` binary could not be run at all.
    Spawn(std::io::Error),
    /// An invocation failed.
    Failed {
        /// What was run.
        args: Box<str>,
        /// What it said.
        stderr: Box<str>,
    },
    /// The screen never stopped animating long enough to be read.
    NeverSettled {
        /// How many times the dump was attempted.
        attempts: u32,
    },
    /// There was no readable window, which usually means a locked screen.
    NoActiveWindow,
    /// The hierarchy came back but could not be understood.
    Hierarchy(crate::platform::HierarchyError),
    /// The text could not be typed.
    Text(TextError),
    /// The gesture has no Android equivalent.
    Unsupported {
        /// What was asked for.
        gesture: &'static str,
    },
}

impl fmt::Display for AdbError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(error) => write!(f, "could not run adb: {error}"),
            Self::Failed { args, stderr } => write!(f, "adb {args} failed: {stderr}"),
            Self::NeverSettled { attempts } => write!(
                f,
                "the screen was still animating after {attempts} attempts; \
                 uiautomator needs a 1s quiet gap within 10s and has no flag to relax it"
            ),
            Self::NoActiveWindow => write!(
                f,
                "no readable window; the device is usually locked — unlock it and retry"
            ),
            Self::Hierarchy(inner) => write!(f, "{inner}"),
            Self::Text(inner) => write!(f, "{inner}"),
            Self::Unsupported { gesture } => {
                write!(f, "{gesture} has no Android equivalent")
            }
        }
    }
}

impl core::error::Error for AdbError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Spawn(inner) => Some(inner),
            Self::Hierarchy(inner) => Some(inner),
            Self::Text(inner) => Some(inner),
            _ => None,
        }
    }
}

impl AdbDevice {
    /// Drive the device with this serial.
    #[must_use]
    pub fn new(serial: impl Into<Box<str>>) -> Self {
        Self::with_host(Machine, serial)
    }
}

impl<H: Host> AdbDevice<H> {
    /// How long a deliberate wait lasts.
    pub const SETTLE_MS: u64 = 600;

    /// How long a tapped field is given to take focus before text is sent.
    pub const FOCUS_MS: u64 = 400;

    /// How many times enabling the helper is attempted before giving up.
    pub const ENABLE_ATTEMPTS: u32 = 4;

    /// How long to wait before believing the accessibility setting stuck.
    pub const ENABLE_SETTLE_MS: u64 = 500;

    /// Drive the device with this serial, on this host.
    #[must_use]
    pub fn with_host(host: H, serial: impl Into<Box<str>>) -> Self {
        Self {
            host,
            link: HelperLink::cli_only("the helper was not asked for"),
            adb: Adb::new(serial),
            navigation: None,
            size: None,
            home_screen: std::cell::OnceCell::new(),
        }
    }

    /// The serial this device is pinned to.
    #[must_use]
    pub fn serial(&self) -> &str {
        self.adb.serial()
    }

    /// What this device needs before the helper can serve it.
    ///
    /// # Errors
    /// Returns [`AdbError`] when the device cannot be questioned.
    pub fn helper_provision(&self) -> Result<crate::device::helper::Provision, AdbError> {
        use crate::device::helper::{BUNDLED, Provision};
        let installed = Adb::parse_version_code(
            &self
                .host
                .adb(&self.adb.package_info_args(BUNDLED.package))?,
        );
        let enabled = self.host.adb(&self.adb.enabled_services_args())?;
        Ok(Provision::assess(installed, &enabled))
    }

    /// Put the bundled helper on the device and switch it on.
    ///
    /// This installs a service that can read every screen on someone's phone,
    /// so it is never called as a side effect of anything else: a caller asks
    /// for it, having told the person what it is.
    ///
    /// Every accessibility service already enabled stays enabled — a device
    /// may be running a screen reader that someone depends on.
    ///
    /// # Errors
    /// Returns [`AdbError`] when the APK cannot be staged, installed, or
    /// enabled.
    pub fn install_helper(&self) -> Result<(), AdbError> {
        use crate::device::helper::{
            BUNDLED, BUNDLED_APK, BUNDLED_READER, BUNDLED_READER_APK, Provision,
        };

        self.install(BUNDLED.package, BUNDLED.version_code, BUNDLED_APK)?;
        // The reader goes on alongside, and is started only when a screen
        // turns out to need it.
        self.install(
            BUNDLED_READER.package,
            BUNDLED_READER.version_code,
            BUNDLED_READER_APK,
        )?;

        // Right after `pm install` the accessibility subsystem has not yet
        // resolved the new component, and it prunes what it cannot resolve
        // back out of the setting. The write returns success either way, and
        // an immediate read sees a value that is gone a moment later, so each
        // attempt waits and re-reads before believing it.
        for _ in 0..Self::ENABLE_ATTEMPTS {
            let current = self.host.adb(&self.adb.enabled_services_args())?;
            let merged = Provision::enabled_services_with_helper(&current);
            self.host
                .adb(&self.adb.set_enabled_services_args(&merged))?;
            self.host.adb(&self.adb.enable_accessibility_args())?;
            self.host
                .pause(Duration::from_millis(Self::ENABLE_SETTLE_MS));
            if Provision::helper_enabled(&self.host.adb(&self.adb.enabled_services_args())?) {
                return Ok(());
            }
        }
        Err(AdbError::Failed {
            args: "settings put secure enabled_accessibility_services".into(),
            stderr: format!(
                "the helper would not stay enabled after {} attempts; \
                 enable it by hand in Settings > Accessibility",
                Self::ENABLE_ATTEMPTS,
            )
            .into_boxed_str(),
        })
    }

    /// Make the system bind a service that is enabled but not answering.
    ///
    /// A killed process leaves the service listed as enabled and not bound,
    /// and Android does not bind it again on its own. Stopping the privileged
    /// reader does exactly that, since it shares this package.
    ///
    /// # Errors
    /// Returns [`AdbError`] when the settings cannot be written.
    pub fn revive_helper(&self) -> Result<(), AdbError> {
        use crate::device::helper::Provision;

        let current = self.host.adb(&self.adb.enabled_services_args())?;
        let (without, with) = Provision::revival_of(&current);
        self.host
            .adb(&self.adb.set_enabled_services_args(&without))?;
        self.host
            .pause(Duration::from_millis(Self::ENABLE_SETTLE_MS));
        self.host.adb(&self.adb.set_enabled_services_args(&with))?;
        self.host.adb(&self.adb.enable_accessibility_args())?;
        self.host
            .pause(Duration::from_millis(Self::ENABLE_SETTLE_MS));
        Ok(())
    }

    /// Write one bundled APK somewhere adb can read it, and install it.
    fn install(&self, package: &str, version: u32, apk: &[u8]) -> Result<(), AdbError> {
        let staged = std::env::temp_dir().join(format!("{package}-{version}.apk"));
        std::fs::write(&staged, apk).map_err(AdbError::Spawn)?;
        let outcome = self
            .host
            .adb(&self.adb.install_args(&staged.to_string_lossy()));
        let _ = std::fs::remove_file(&staged);
        outcome.map(|_| ())
    }

    /// Read screens through the helper for the rest of this run.
    ///
    /// Opens the tunnel, checks that what answers is our own helper speaking a
    /// protocol this crate understands, gives it a fresh session token, and
    /// confirms the token took.
    ///
    /// The reader is chosen here and held. Falling back to the CLI for a
    /// single observation would unbind the helper — Android suppresses every
    /// accessibility service while a `UiAutomation` connection is alive — and
    /// the next observation would fall back too, paying both costs for the
    /// rest of the run.
    ///
    /// # Errors
    /// Returns [`AdbError`] when the helper is absent, is something else, or
    /// speaks another protocol.
    #[cfg(feature = "http")]
    pub fn through_jev_helper(mut self) -> Result<Self, AdbError> {
        self.attach_jev_helper()?;
        Ok(self)
    }

    /// Attach this device to its helper: see [`Self::through_jev_helper`].
    #[cfg(feature = "http")]
    fn attach_jev_helper(&mut self) -> Result<(), AdbError> {
        use crate::device::helper::{DEVICE_PORT, HelperInfo, Token};
        use crate::device::host::{Method, Request};

        let base = link::tunnel_to(&self.host, &self.adb, DEVICE_PORT)?;
        let ping = link::answered(
            &self.host,
            &Request {
                method: Method::Get,
                url: &format!("{base}/ping"),
                token: None,
                body: None,
            },
        )
        .map_err(|failure| Self::helper_failed(&failure))?;
        let info = HelperInfo::parse(&ping).ok_or_else(|| AdbError::Failed {
            args: "helper ping".into(),
            stderr: "the loopback port answered with something that is not a helper ping".into(),
        })?;
        if !info.usable() {
            return Err(AdbError::Failed {
                args: "helper ping".into(),
                stderr: format!(
                    "refusing to read screens from what answered on port {DEVICE_PORT}: \
                     it reports protocol {} where this crate speaks {}",
                    info.protocol_version(),
                    crate::device::helper::PROTOCOL_VERSION,
                )
                .into_boxed_str(),
            });
        }

        let token = Token::random().map_err(AdbError::Spawn)?;
        self.host.adb(&self.adb.push_token_args(&token))?;
        self.link = HelperLink::through(base, token);
        Ok(())
    }

    /// Read through the helper when this device has a usable one, and through
    /// the CLI when it does not.
    ///
    /// Never fails for the helper's absence: the helper is an optimisation,
    /// and a run without one is slower rather than broken. [`Self::reader`]
    /// afterwards says which was chosen, and why.
    ///
    /// # Errors
    /// Returns [`AdbError`] only when the device itself cannot be reached.
    #[cfg(feature = "http")]
    pub fn with_helper(mut self) -> Result<Self, AdbError> {
        let provision = self.helper_provision()?;
        if !provision.is_ready() {
            self.link = HelperLink::cli_only(provision.advice());
            return Ok(self);
        }
        // A helper the device reports as ready and which does not answer has
        // been left unbound by a killed process. Rebinding it is cheaper than
        // a whole run at 2.5s a screen.
        if self.attach_jev_helper().is_ok() {
            return Ok(self);
        }
        let revived = self.revive_helper().and_then(|()| self.attach_jev_helper());
        if let Err(error) = revived {
            self.link = HelperLink::cli_only(format!("helper did not answer: {error}"));
        }
        Ok(self)
    }

    /// Where this device is reading screens from, and why.
    #[must_use]
    pub const fn reader(&self) -> &Reader {
        self.link.standing()
    }

    /// Send a gesture to the helper over the tunnel.
    ///
    /// `Ok(true)` when it happened, `Ok(false)` when the app refused it, and an
    /// error only when the helper itself could not be reached. Those are three
    /// different things: a refusal says this gesture is unsupported on this
    /// screen and says nothing about the reader.
    fn post_action(
        &self,
        url: &str,
        token: &str,
        body: &str,
    ) -> Result<bool, crate::device::helper::HelperFailure> {
        use crate::device::host::{Method, Request};
        let answered = link::answered(
            &self.host,
            &Request {
                method: Method::Post,
                url,
                token: Some(token),
                body: Some(body),
            },
        )?;
        Ok(crate::device::helper::Action::was_performed(&answered))
    }

    /// A helper failure where the device's own error is wanted.
    #[cfg(feature = "http")]
    fn helper_failed(failure: &crate::device::helper::HelperFailure) -> AdbError {
        AdbError::Failed {
            args: "helper".into(),
            stderr: failure.to_string().into_boxed_str(),
        }
    }

    /// Read the navigation mode once and remember it.
    fn navigation(&mut self) -> Result<Navigation, AdbError> {
        if let Some(known) = self.navigation {
            return Ok(known);
        }
        let raw = self.host.adb(&self.adb.navigation_args())?;
        let mode = Navigation::from_setting(&raw);
        self.navigation = Some(mode);
        Ok(mode)
    }

    /// Read the display size once and remember it.
    fn size(&mut self) -> Result<(i32, i32), AdbError> {
        if let Some(known) = self.size {
            return Ok(known);
        }
        let raw = self.host.adb(&self.adb.size_args())?;
        // Not defaulted. Every gesture is computed from this, so guessing a
        // size sends swipes to coordinates that belong to a different display —
        // off-screen, or into the system edge-back zone — while `perform` still
        // reports success, which a loop reads as an action that worked.
        let size = Adb::parse_size(&raw).ok_or_else(|| AdbError::Failed {
            args: "shell wm size".into(),
            stderr: format!("could not read a display size from {raw:?}").into_boxed_str(),
        })?;
        self.size = Some(size);
        Ok(size)
    }
}

/// The privileged reader is stopped on the way out, through the host, so the
/// order it is stopped in is part of what a scripted run can check.
impl<H: Host> Drop for AdbDevice<H> {
    fn drop(&mut self) {
        self.link.close(&self.host, &self.adb);
    }
}

impl<H: Host> super::Device for AdbDevice<H> {
    type Error = AdbError;

    /// Read the screen through whichever reader the link is on: see
    /// [`HelperLink::observe`].
    fn observe(&mut self) -> Result<crate::snapshot::Snapshot, Self::Error> {
        self.link.observe(&self.host, &self.adb)
    }

    fn home_screen_app(&mut self) -> Option<Box<str>> {
        // Asked once. A device that will not say is not asked again: the
        // answer cannot change under a running loop, and the question costs an
        // `adb` round trip on every step if the negative is not remembered.
        self.home_screen
            .get_or_init(|| {
                self.host
                    .adb(&self.adb.home_screen_args())
                    .ok()
                    .and_then(|raw| Adb::parse_home_screen(&raw))
            })
            .clone()
    }

    fn perform(&mut self, command: &super::Command) -> Result<(), Self::Error> {
        // Text goes to whatever holds focus, and a field that has not been
        // tapped holds none. Measured on a Flutter form: setting the text with
        // nothing focused left the field empty; tapping it first and then
        // setting the text filled it. The pause is for the field to take focus
        // and the keyboard to come up, which is a transition like any other.
        if let super::Command::TypeText { at, .. } = command {
            self.perform(&super::Command::Tap(*at))?;
            self.host.pause(Duration::from_millis(Self::FOCUS_MS));
        }

        // A gesture through the helper is dispatched in-process; through the
        // shell it spawns a process on the device, which measures at about
        // 220ms. Text goes to the field directly rather than through the IME's
        // key-character map, which silently drops everything outside ASCII.
        //
        // A failure here degrades the reader, like a failed read: the helper
        // is gone, and the rest of the run belongs on the shell path.
        if self.link.gestures_go_to().is_some() {
            let size = self.size()?;
            if let Some(action) = crate::device::helper::Action::for_command(command, size)
                && let Some((base, token)) = self.link.gestures_go_to()
            {
                let url = format!("{base}{}", crate::device::helper::ACTION_PATH);
                // Another tool on the same device takes the session by pushing
                // its own token; pushing ours again wins it back, as reads do.
                let outcome = crate::device::helper::with_session_reclaimed(
                    || self.post_action(&url, token.expose(), action.body()),
                    || self.host.adb(&self.adb.push_token_args(token)).map(|_| ()),
                );
                match outcome {
                    Ok(true) => return Ok(()),
                    // Refused by the app, not by the helper. Flutter refuses
                    // `ACTION_SET_TEXT` this way and the field stays empty,
                    // while the same text typed through the shell into the
                    // same focused field lands. The reader is left alone: it
                    // is reading this screen perfectly well.
                    Ok(false) => {}
                    Err(why) => self.link.lose(format!("helper would not act: {why}")),
                }
            }
        }

        let args = match command {
            super::Command::Tap(point) => self.adb.tap_args(*point),
            super::Command::TypeText { text, .. } => {
                let typing = self.adb.type_text_args(text).map_err(AdbError::Text)?;
                self.host.adb(&self.adb.clear_field_args())?;
                typing
            }
            // Gesture navigation has no recents key binding, so the key event
            // is accepted and does nothing. Swipe instead.
            super::Command::System(SystemAct::AppSwitcher)
                if !self.navigation()?.app_switcher_responds_to_keyevent() =>
            {
                let (width, height) = self.size()?;
                self.adb.app_switcher_swipe_args(width, height)
            }
            super::Command::System(gesture) => self.adb.system_args(*gesture),
            super::Command::Launch(package) => self.adb.launch_args(package),
            super::Command::Scroll(direction) => {
                let (width, height) = self.size()?;
                self.adb.scroll_args(*direction, width, height)
            }
            super::Command::DoubleTap(at) => self.adb.double_tap_args(*at),
            super::Command::LongPress(at) => self.adb.long_press_args(*at),
            super::Command::SwipeFrom { from, direction } => {
                let (width, _) = self.size()?;
                self.adb.swipe_from_args(*from, *direction, width)
            }
            // Sleeping rather than watching for quiescence: the dump already
            // retries around uiautomator's own idle wait, so this only has to
            // outlast a transition the model judged worth waiting out.
            super::Command::Settle => {
                self.host.pause(Duration::from_millis(Self::SETTLE_MS));
                return Ok(());
            }
            // Android offers no force-touch preview, and the platform does not
            // list Peek among its operations, so this cannot be reached by a
            // decision — only by a caller building the command by hand.
            super::Command::Peek(_) => {
                return Err(AdbError::Unsupported { gesture: "peek" });
            }
            // A phone has no page, so these are only reachable by a caller
            // building the command by hand.
            super::Command::Press { .. } => {
                return Err(AdbError::Unsupported { gesture: "press" });
            }
            super::Command::Fill { .. } => {
                return Err(AdbError::Unsupported { gesture: "fill" });
            }
            super::Command::Navigate(_) => {
                return Err(AdbError::Unsupported {
                    gesture: "navigate",
                });
            }
            super::Command::SwitchTab(_) => {
                return Err(AdbError::Unsupported {
                    gesture: "switch tab",
                });
            }
            super::Command::Dialog(_) => {
                return Err(AdbError::Unsupported { gesture: "dialog" });
            }
        };
        self.host.adb(&args).map(|_| ())
    }
}
