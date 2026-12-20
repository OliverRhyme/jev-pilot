//! `jev-pilot`: drive an Android device, an iOS Simulator or a web browser toward
//! a goal.
//!
//! ```sh
//! jev-pilot "Turn Wi-Fi on"
//! ```
//!
//! # One loop, two ways to answer it
//!
//! There is a single loop and a single escalation seam. Jev decides while it
//! is confident; when it is not, the run asks — and the question goes to *both*
//! the terminal and a file at once. Whichever answers first resolves it.
//!
//! That is what makes System Two swappable without restarting. A person can
//! watch a run and type an answer; a reasoning model or another agent can
//! watch the same directory and write `answer.json`; either can take over from
//! the other mid-run, at any step, with the other still able to answer the
//! next one. Neither is configured in advance, because a run cannot know in
//! advance which of them will be at the keyboard.
//!
//! Either way the answer resolves through the same catalog Jev was offered, so
//! an outside decider inherits every constraint: it cannot name an operation
//! the platform lacks, a row that is not on screen, or a coordinate.

use jev_pilot::{
    act::Catalog,
    cli::{self, Invocation},
    client::http::SystemOne,
    credential::ApiKey,
    desk::{Closing, Desk},
    device::Device as _,
    device::adb::{Adb, AdbDevice},
    device::attached::{Attached, choose},
    device::helper::BUNDLED,
    device::simulator::{SimulatorDevice, ThisMac, booted},
    pilot::{Impasse, Pilot, Writing},
    platform::Platform,
    snapshot::Snapshot,
};
use std::path::PathBuf;
use std::rc::Rc;

fn main() -> std::process::ExitCode {
    // A copy moved aside by an update is removed once it is no longer running.
    // Best effort: on Windows it may still be held for a moment, and the next
    // start tries again.
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(jev_pilot::update::set_aside(&exe));
    }
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("jev-pilot: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// Bring this copy up to date with the latest release.
///
/// Asks GitHub which release is latest first, and does nothing when this is
/// it. The running program is moved aside before the installer runs, because
/// a running program cannot be overwritten on Windows and may not be on Linux,
/// and is put back if the installer fails.
fn update() -> Result<(), Box<dyn core::error::Error>> {
    use jev_pilot::update::{Plan, is_newer, plan, set_aside};

    let current = env!("CARGO_PKG_VERSION");
    match latest_release() {
        Some(tag) if !is_newer(current, &tag) => {
            println!("jev-pilot {current} is the latest release");
            return Ok(());
        }
        Some(tag) => println!("updating jev-pilot {current} to {tag}"),
        None => println!("could not tell which release is latest; running the installer anyway"),
    }

    let exe = std::env::current_exe()?;
    let windows = cfg!(windows);
    let home = std::env::var_os(if windows { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .ok_or("cannot tell where your home directory is")?;
    match plan(&exe, &home, windows) {
        Plan::FromSource { hint } => {
            println!("{hint}");
            Ok(())
        }
        Plan::Installer { program, args } => {
            let aside = set_aside(&exe);
            std::fs::rename(&exe, &aside)?;
            let installed = std::process::Command::new(&program).args(&args).status();
            match installed {
                Ok(status) if status.success() => {
                    let _ = std::fs::remove_file(&aside);
                    Ok(())
                }
                failed => {
                    // Nothing was put in its place, so the old copy goes back.
                    if !exe.exists() {
                        std::fs::rename(&aside, &exe)?;
                    }
                    match failed {
                        Ok(status) => Err(format!("the installer failed ({status})").into()),
                        Err(error) => Err(format!("could not run {program}: {error}").into()),
                    }
                }
            }
        }
        _ => Err("this copy cannot be updated in place".into()),
    }
}

/// The tag of the latest release, when GitHub can be asked.
#[cfg(feature = "http")]
fn latest_release() -> Option<String> {
    let body: serde_json::Value = ureq::get(jev_pilot::update::LATEST_API)
        .header(
            "User-Agent",
            concat!("jev-pilot/", env!("CARGO_PKG_VERSION")),
        )
        .header("Accept", "application/vnd.github+json")
        .call()
        .ok()?
        .body_mut()
        .read_json()
        .ok()?;
    body.get("tag_name")?.as_str().map(str::to_owned)
}

#[cfg(not(feature = "http"))]
fn latest_release() -> Option<String> {
    None
}

/// Serve MCP over stdin and stdout until the client goes away.
///
/// One thread. Nothing here is compute, and each run is a separate process
/// with a loop that waits on one thing at a time.
#[cfg(feature = "mcp")]
fn serve_mcp() -> Result<(), Box<dyn core::error::Error>> {
    use rmcp::ServiceExt as _;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let serving = jev_pilot::mcp::Pilot::new()
            .serve(rmcp::transport::stdio())
            .await?;
        serving.waiting().await?;
        Ok(())
    })
}

#[cfg(not(feature = "mcp"))]
fn serve_mcp() -> Result<(), Box<dyn core::error::Error>> {
    Err("this build has no MCP server; it is built with the `mcp` feature".into())
}

fn run() -> Result<(), Box<dyn core::error::Error>> {
    let invocation = cli::parse(std::env::args().skip(1))?;
    bridge::run_as_installed_copy(&invocation)?;
    match invocation {
        Invocation::Help => {
            print!("{}", cli::USAGE);
            Ok(())
        }
        Invocation::Devices { browser: None } => list_devices(),
        Invocation::Devices {
            browser: Some(browser),
        } => web::list_tabs(&browser),
        Invocation::Mcp => serve_mcp(),
        Invocation::Version => {
            println!("jev-pilot {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Invocation::Update => update(),
        Invocation::Extension(command) => bridge::command(command),
        Invocation::Host => bridge::host(),
        Invocation::Observe {
            device,
            browser: None,
        } => observe(device.as_deref()),
        Invocation::Observe {
            browser: Some(browser),
            ..
        } => web::observe(&browser),
        Invocation::Helper { device, install } => manage_helper(device.as_deref(), install),
        Invocation::Secret(command) => secrets::command(command),
        Invocation::Run(request) => match request.browser.clone() {
            Some(browser) => web::pursue(&browser, request),
            None => pursue(request),
        },
    }
}

/// The attached devices, as adb reports them.
fn attached() -> Result<Vec<Attached>, Box<dyn core::error::Error>> {
    let output = std::process::Command::new("adb")
        .args(Adb::devices_args())
        .output()
        .map_err(|error| format!("could not run adb: {error}"))?;
    Ok(Adb::parse_devices(&String::from_utf8_lossy(&output.stdout))
        .into_iter()
        .map(|serial| Attached::Android {
            serial: serial.into(),
        })
        .collect())
}

/// The iOS Simulators now running. None anywhere but on a Mac with Xcode.
fn simulators() -> Vec<Attached> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    booted(&ThisMac)
        .unwrap_or_default()
        .into_iter()
        .map(|simulator| Attached::Simulator {
            id: simulator.id,
            name: simulator.name,
        })
        .collect()
}

/// Everything a run could drive. A Mac used only for iOS has no adb, and is
/// told so only when there is no Simulator either.
fn drivable() -> Result<Vec<Attached>, Box<dyn core::error::Error>> {
    let simulators = simulators();
    let mut devices = match attached() {
        Err(_) if !simulators.is_empty() => Vec::new(),
        phones => phones?,
    };
    devices.extend(simulators);
    Ok(devices)
}

fn list_devices() -> Result<(), Box<dyn core::error::Error>> {
    let devices = drivable()?;
    if devices.is_empty() {
        println!("no devices attached and authorised, and no iOS Simulator running");
    }
    for device in devices {
        println!("{device}");
    }
    Ok(())
}

/// The device to drive.
fn choose_device(named: Option<&str>) -> Result<Attached, Box<dyn core::error::Error>> {
    Ok(match named {
        Some(id) if cli::is_simulator_id(id) => Attached::Simulator {
            id: id.into(),
            name: Box::default(),
        },
        Some(serial) => Attached::Android {
            serial: serial.into(),
        },
        None => choose(drivable()?)?,
    })
}

/// Reach a Simulator, saying so first: the runner takes a few seconds to
/// start, and longer the first time, when Xcode builds it.
fn simulator(id: &str) -> Result<SimulatorDevice, Box<dyn core::error::Error>> {
    if !cfg!(target_os = "macos") {
        return Err("an iOS Simulator is driven from the Mac it runs on".into());
    }
    eprintln!("reaching the iOS runner on {id} (the first time, Xcode builds it)");
    Ok(SimulatorDevice::open(id)?)
}

/// Print the catalog the next step would be offered, and act on nothing.
///
/// The first thing wanted when a run behaves oddly, and it costs no model
/// call: the alternative was provoking a stall or leaving for `uiautomator
/// dump`, the slow reader the helper exists to replace.
fn observe(named: Option<&str>) -> Result<(), Box<dyn core::error::Error>> {
    let serial = match choose_device(named)? {
        Attached::Simulator { id, .. } => {
            let mut device = simulator(&id)?;
            let started = std::time::Instant::now();
            let screen = device.observe()?;
            println!("read by : XCUITest runner");
            print_reading(&screen, started.elapsed(), device.platform());
            return Ok(());
        }
        Attached::Android { serial } => serial,
        other => return Err(format!("cannot drive {other}").into()),
    };
    let mut device = AdbDevice::new(serial).with_helper()?;
    let started = std::time::Instant::now();
    let screen = device.observe()?;
    let read_in = started.elapsed();

    match device.reader().why() {
        None => println!("read by : accessibility helper"),
        Some(why) => println!("read by : uiautomator CLI ({why})"),
    }
    print_reading(&screen, read_in, device.platform());
    Ok(())
}

/// A phone's screen, how long it took to read, and whose it is.
fn print_reading(screen: &Snapshot, read_in: std::time::Duration, platform: &dyn Platform) {
    println!("took    : {}ms", read_in.as_millis());
    println!(
        "keyboard: {}",
        if screen.keyboard_open() { "up" } else { "down" }
    );
    println!("app     : {}", screen.app().unwrap_or("unknown"));
    print_screen(screen, platform);
}

/// What a screen offers and refuses, and what it says, as `observe` prints it.
fn print_screen(screen: &Snapshot, platform: &dyn Platform) {
    match screen.quiet_for_ms() {
        Some(quiet) => println!("quiet   : {quiet}ms since the screen last changed"),
        None => println!("quiet   : this reader cannot say"),
    }

    let refused: Vec<&str> = screen.unavailable().collect();
    if !refused.is_empty() {
        println!("\non screen but not available:");
        for control in refused {
            println!("  {control}");
        }
    }

    let says: Vec<&str> = screen.notices().collect();
    if !says.is_empty() {
        println!("\nthe screen says:");
        for notice in says {
            println!("  {notice}");
        }
    }

    let tabs: Vec<String> = screen
        .tabs()
        .map(|(_, tab)| format!("{} — {}", tab.title, tab.url))
        .collect();
    if !tabs.is_empty() {
        println!("\nother tabs:");
        for tab in tabs {
            println!("  {tab}");
        }
    }

    let catalog = Catalog::for_screen(screen, platform);
    println!("\noperations offered:");
    let offered: Vec<&str> = catalog.operations().iter().map(|o| o.key()).collect();
    println!("  {}", offered.join(" "));

    println!("\n{} rows:", screen.refs().count());
    for (index, (handle, element)) in screen.refs().enumerate() {
        let where_it_taps = match screen.tap_point(handle) {
            Ok(point) => format!("taps {},{}", point.x, point.y),
            Err(error) => format!("UNREACHABLE: {error}"),
        };
        println!(
            "  [{index:2}] {:<52} {where_it_taps}{}",
            element.describe().chars().take(52).collect::<String>(),
            if element.editable { "  [editable]" } else { "" },
        );
    }
}

fn manage_helper(named: Option<&str>, install: bool) -> Result<(), Box<dyn core::error::Error>> {
    // A Simulator running beside the phone does not make it ambiguous: only a
    // phone has a helper.
    let chosen = match named {
        Some(_) => choose_device(named)?,
        None => match attached()? {
            none if none.is_empty() => {
                return Err(
                    "no Android device attached and authorised; check `adb devices`".into(),
                );
            }
            phones => choose(phones)?,
        },
    };
    let Attached::Android { serial } = chosen else {
        return Err("the helper is an Android app".into());
    };
    let device = AdbDevice::new(serial);
    let provision = device.helper_provision()?;
    println!("device : {}", device.serial());
    println!("bundled: {} v{}", BUNDLED.package, BUNDLED.version_name);
    println!("state  : {provision:?} — {}", provision.advice());

    if provision.is_ready() || !install {
        if !provision.is_ready() {
            println!("\n{HELPER_PITCH}");
            println!("To install it:  jev-pilot helper install");
        }
        return Ok(());
    }

    println!("\ninstalling...");
    device.install_helper()?;
    let after = device.helper_provision()?;
    println!("state  : {after:?} — {}", after.advice());
    Ok(())
}

const HELPER_PITCH: &str = "\
The helper is strongly recommended. Without it every screen read costs about
2.5s instead of about 60ms, every gesture spawns a process on the device, text
outside ASCII cannot be typed at all, and `uiautomator dump` reports boxes
whose bottom edge lies above their top for rows scrolled off screen.

It is an accessibility service: once enabled it can read every screen on that
device. It answers only on loopback, only to a caller holding a token this
host generates per run, and it sends nothing anywhere. The source is in
`helper/` and it is built from that source, not downloaded.";

fn pursue(request: cli::RunRequest) -> Result<(), Box<dyn core::error::Error>> {
    // Read before the device is touched, so a missing key costs nothing.
    let key = ApiKey::from_env()?;
    let serial = match choose_device(request.device.as_deref())? {
        Attached::Simulator { id, .. } => {
            let device = simulator(&id)?;
            println!("device : {id}");
            println!("screens: XCUITest runner");
            return drive(device, key, request, &[], |_| {});
        }
        Attached::Android { serial } => serial,
        other => return Err(format!("cannot drive {other}").into()),
    };
    let device = AdbDevice::new(serial).with_helper()?;
    println!("device : {}", device.serial());
    match device.reader().why() {
        None => println!("screens: accessibility helper"),
        Some(why) => println!("screens: uiautomator CLI ({why})"),
    }
    drive(device, key, request, &[], |device| {
        // Said at the end as well as the start: a run can lose the helper
        // part way through, and the reason is the only account of why it
        // went slow.
        let reader = device.reader();
        match (reader.uses_helper(), reader.borrowed(), reader.why()) {
            (true, 0, _) => println!("screens: accessibility helper throughout"),
            (true, borrowed, Some(why)) => println!(
                "screens: accessibility helper, and {borrowed} screen(s) it could not see\n\
                 reason : {why}"
            ),
            (_, _, Some(why)) => println!("screens: uiautomator CLI ({why})"),
            (_, _, None) => {}
        }
    })
}

/// Pursue a goal on any device, printing each step and keeping a transcript.
///
/// `urls` are the addresses `navigate` may go to, for a browser; `after` says
/// what only this kind of device can say once the run is over.
fn drive<D>(
    device: D,
    key: ApiKey,
    request: cli::RunRequest,
    urls: &[Box<str>],
    after: impl FnOnce(&D),
) -> Result<(), Box<dyn core::error::Error>>
where
    D: jev_pilot::device::Device,
    D::Error: 'static,
{
    let floors = request.floors();
    let cli::RunRequest {
        goal,
        accept,
        steps,
        app,
        texts,
        plan: steps_in_order,
        avoid,
        keys,
        desk: desk_dir,
        ..
    } = request;
    let goal = &*goal;
    let dir = desk_dir.unwrap_or_else(|| std::env::temp_dir().join("jev-pilot-desk"));
    let supplied: Vec<Box<str>> = texts.iter().map(|(field, _)| field.clone()).collect();
    let desk = Rc::new(Desk::new(dir.clone(), texts)?);

    println!("goal   : {goal}");
    println!(
        "asking : this terminal, or {}",
        dir.join("answer.json").display()
    );
    if !accept.is_empty() {
        println!("accept : {}", accept.join(" / "));
    }
    if !urls.is_empty() {
        let shown: Vec<&str> = urls.iter().map(AsRef::as_ref).collect();
        println!("urls   : {}", shown.join(" "));
    }
    println!();

    // Every request kept as sent, when asked for, so a step that went wrong
    // can be replayed against the model with its wording changed.
    let recorded = jev_pilot::pilot::Recorded::optionally(
        SystemOne::new(key),
        std::env::var_os("JEV_PILOT_REQUESTS").map(PathBuf::from),
    );
    // Desk-only: every step goes straight to the desk, and Jev is not asked
    // about the screen at all. For a caller that asks its own questions.
    let judge = if std::env::var_os("JEV_PILOT_DESK_ONLY").is_some() {
        jev_pilot::pilot::unsure::Asking::Nobody
    } else {
        jev_pilot::pilot::unsure::Asking::Judge(recorded)
    };
    let choosing = Rc::clone(&desk);
    let writing = Rc::clone(&desk);
    let recording = Rc::clone(&desk);

    let mut pilot = Pilot::new(device, judge)
        .with_floors(floors)
        .about(app)
        .confirming(accept)
        .following(steps_in_order.iter().map(String::as_str))
        .avoiding(&avoid)
        .entering_keys(keys.as_deref().unwrap_or_default())
        .resolving_secrets(secrets::resolver()?)
        .supplying(&supplied)
        .navigating_to(urls.iter().cloned())
        .limited_to(steps)
        .escalating_to(move |impasse: &Impasse<'_>| choosing.choose(impasse))
        .writing_with(move |request: &Writing<'_>| writing.compose(request))
        .watching(move |step: &jev_pilot::pilot::StepReport<'_>| {
            report(step);
            recording.record(step);
        });

    let ending = match pilot.pursue(goal) {
        Ok(ending) => ending,
        // Written down before the error goes up and the process exits, so
        // whatever is answering from outside hears why the run is over.
        Err(error) => {
            desk.close(&Closing::Failed(&error));
            return Err(error.into());
        }
    };
    let closing = Closing::Ended {
        ending: &ending,
        actions: pilot.actions_taken(),
        keys: pilot.keys_entered(),
        spent: Some(pilot.spent()),
    };
    // Printed as well as recorded: a person at the terminal reads the ending
    // here, and the desk keeps it for whatever is answering from outside.
    println!("\nending : {ending:?}");
    if let Some(keys) = pilot.keys_entered() {
        println!("keys   : {} of {} entered", keys.entered, keys.of);
    }
    let spent = pilot.spent();
    if !matches!(
        ending,
        jev_pilot::pilot::Ending::Finished(jev_pilot::act::Outcome::Achieved)
    ) {
        println!(
            "spent  : {} steps: {} waited, {} verdicts refused",
            spent.steps, spent.waits, spent.verdicts_refused
        );
        if !spent.unmet.is_empty() {
            println!("unmet  : {}", spent.unmet.join(" / "));
        }
    }
    if let Some(note) = closing.note() {
        println!("note   : {note}");
    }
    desk.close(&closing);
    after(pilot.device());
    Ok(())
}

fn report(step: &jev_pilot::pilot::StepReport<'_>) {
    println!(
        "step {}  {} rows  goal_met {}  error {:.2}  \
         {}ms (read {} judge {} settle {}{})",
        step.index,
        step.rows.len(),
        step.goal_met,
        step.is_error_screen,
        // The work, not the wall clock: a step that stopped to ask spent most
        // of its time on the person answering.
        step.step_ms.saturating_sub(step.waited_ms),
        step.read_ms,
        step.judged_ms,
        step.settled_ms,
        if step.waited_ms > 0 {
            format!(", asked {}ms", step.waited_ms)
        } else {
            String::new()
        },
    );
    let target = step
        .target_confidence
        .map_or_else(|| "-".to_owned(), |c| format!("{:.2}", c.get()));
    match step.chosen {
        Some(_) if let Some(secret) = &step.secret => println!(
            "   -> {secret}   op {:.2} / target {target}",
            step.operation_confidence.get()
        ),
        Some(act) => println!(
            "   -> {act:?}   op {:.2} / target {target}",
            step.operation_confidence.get()
        ),
        // A step that chose nothing because the goal was met did not refuse
        // anything; saying so kept a run that ended achieved from reading as
        // one that ended on a refusal.
        None if step.goal_met == jev_pilot::judgment::Progress::Achieved => println!(
            "   -> finished: the goal is met   op {:.2} / target {target}",
            step.operation_confidence.get()
        ),
        None => println!(
            "   -> refused   op {:.2} / target {target}",
            step.operation_confidence.get()
        ),
    }
}

/// Driving a web browser: finding or starting it, choosing the tab, and the
/// device a run drives it through.
#[cfg(feature = "browser")]
mod web {
    use super::{drive, print_screen};
    use jev_pilot::browser::discover::{
        ActivePort, AttachError, Channel, Endpoint, Os, read_active_port, tab_line, user_data_dir,
    };
    use jev_pilot::browser::launch::{Fresh, Interrupted, LaunchError, find_chrome};
    use jev_pilot::browser::session::{Opened, Proved};
    use jev_pilot::browser::transport::{Connection, Socket, Wire, WireError};
    use jev_pilot::cli::{BrowserMode, BrowserTarget, RunRequest};
    use jev_pilot::credential::ApiKey;
    use jev_pilot::device::Device;
    use jev_pilot::platform::browser::Browser;
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::{Mutex, MutexGuard, Once, PoisonError};
    use std::time::Duration;

    type Error = Box<dyn core::error::Error>;

    /// The connection a run drives: Chrome's websocket, or the bridge to
    /// its extension.
    pub enum AnyWire {
        /// A DevTools websocket.
        Socket(Socket),
        /// The extension, through the host.
        #[cfg(feature = "extension")]
        Extension(
            jev_pilot::browser::extension::ExtensionWire<
                jev_pilot::browser::host::channel::RunStream,
            >,
        ),
    }

    impl Wire for AnyWire {
        fn send(&mut self, text: &str) -> Result<(), WireError> {
            match self {
                Self::Socket(w) => w.send(text),
                #[cfg(feature = "extension")]
                Self::Extension(w) => w.send(text),
            }
        }

        fn receive(&mut self, timeout: Duration) -> Result<Option<String>, WireError> {
            match self {
                Self::Socket(w) => w.receive(timeout),
                #[cfg(feature = "extension")]
                Self::Extension(w) => w.receive(timeout),
            }
        }

        fn close(&mut self) {
            match self {
                Self::Socket(w) => w.close(),
                #[cfg(feature = "extension")]
                Self::Extension(w) => w.close(),
            }
        }
    }

    /// What Ctrl-C has to undo while a browser session is open.
    ///
    /// The run may be blocked on the browser or on the model when Ctrl-C
    /// comes, and would never reach its own clean-up, so the handler does it
    /// on its own thread. It holds this lock while it works, and a run ending
    /// normally holds it while it closes up, so the two never both clean up.
    static ON_INTERRUPT: Mutex<Option<Interrupted>> = Mutex::new(None);

    fn on_interrupt() -> MutexGuard<'static, Option<Interrupted>> {
        ON_INTERRUPT.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Note what Ctrl-C has to undo, handling Ctrl-C from now on.
    fn undo_on_interrupt(what: Interrupted) {
        static HANDLER: Once = Once::new();
        HANDLER.call_once(|| {
            let _ = ctrlc::set_handler(|| {
                let mut held = on_interrupt();
                match held.take() {
                    Some(what @ Interrupted::Fresh { .. }) => {
                        what.clean_up(|endpoint| {
                            if let Ok(socket) = Socket::connect(endpoint, Duration::from_secs(2)) {
                                let _ = Connection::new(AnyWire::Socket(socket)).send(
                                    "Browser.close",
                                    json!({}),
                                    None,
                                );
                            }
                        });
                        eprintln!(
                            "\ninterrupted: closed the fresh browser and removed its profile"
                        );
                    }
                    Some(Interrupted::Attached) => {
                        eprintln!("\n{}", jev_pilot::cli::LET_GO);
                    }
                    None => {}
                }
                std::process::exit(130);
            });
        });
        *on_interrupt() = Some(what);
    }

    /// The browser this run started.
    ///
    /// Dropping it clears what Ctrl-C would undo, then closes the browser and
    /// removes its profile, with Ctrl-C held off until that is done. That
    /// covers every way out of a run, an error before the run began included,
    /// so the handler is never left pointing at a browser already gone.
    struct Started(Option<Fresh>);

    impl Started {
        /// A browser just started, reached at `port`: Ctrl-C undoes it from
        /// now on.
        fn new(fresh: Fresh, port: &ActivePort) -> Self {
            undo_on_interrupt(fresh.interrupted(port));
            Self(Some(fresh))
        }
    }

    impl Drop for Started {
        fn drop(&mut self) {
            let mut held = on_interrupt();
            *held = None;
            drop(self.0.take());
        }
    }

    /// How long a fresh browser is given to open its debugging port.
    const FRESH_START: Duration = Duration::from_secs(20);

    /// How long connecting to a fresh browser's port may take.
    const CALL: Duration = Duration::from_secs(10);

    /// A browser session, with the browser this run started held so that
    /// Ctrl-C forgets it once it is gone.
    type Session = jev_pilot::browser::session::Session<AnyWire, Started>;

    /// Connect to the browser the target names, once, and prove it is Chrome.
    ///
    /// In attach mode the handshake raises Chrome's prompt, so it is made as
    /// soon as the run starts and never retried; a retry would stack a second
    /// prompt on the first.
    fn connect(
        target: &BrowserTarget,
        goal: Option<&str>,
    ) -> Result<Proved<AnyWire, Started>, Error> {
        let opened = match &target.mode {
            BrowserMode::Attach {
                channel,
                endpoint,
                allow_wait,
                ..
            } => {
                let endpoint = if let Some(endpoint) = endpoint {
                    Endpoint::Given(endpoint.to_string().into())
                } else {
                    let channel: Channel = channel.parse().unwrap_or_default();
                    let home = home_dir().ok_or("cannot tell where your home directory is")?;
                    let dir = user_data_dir(Os::current(), channel, &home, &|name| {
                        std::env::var(name).ok()
                    });
                    Endpoint::Announced(read_active_port(&dir)?.endpoint().into())
                };
                undo_on_interrupt(Interrupted::Attached);
                if endpoint.asks() {
                    eprintln!("Click Allow in Chrome (Enter chooses Cancel)");
                }
                let socket = Socket::connect(endpoint.url(), Duration::from_secs(*allow_wait))
                    .map_err(|error| endpoint.failed(error))?;
                Opened::attached(AnyWire::Socket(socket))
            }
            BrowserMode::Fresh { chrome, headless } => {
                let binary = find_chrome(
                    chrome.as_deref(),
                    std::env::var_os("JEV_PILOT_CHROME"),
                    Os::current(),
                    &|path| path.exists(),
                )
                .ok_or(LaunchError::NoBrowser)?;
                let (fresh, port) = Fresh::start(&binary, *headless, FRESH_START)?;
                let fresh = Started::new(fresh, &port);
                let socket = Socket::connect(&port.endpoint(), CALL).map_err(AttachError::from)?;
                Opened::started(AnyWire::Socket(socket), fresh, binary)
            }
            BrowserMode::Extension { .. } => {
                undo_on_interrupt(Interrupted::Attached);
                Opened::attached(super::bridge::connect(target, goal.unwrap_or_default())?)
            }
        };
        Ok(opened.prove()?)
    }

    fn home_dir() -> Option<PathBuf> {
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
    }

    /// Connect, and drive the tab the target names.
    fn session(target: &BrowserTarget, goal: Option<&str>) -> Result<Session, Error> {
        Ok(connect(target, goal)?.drive(target, platform_for(target))?)
    }

    /// The Browser platform a target asks for.
    fn platform_for(target: &BrowserTarget) -> Browser {
        // How many viewports beyond the screen rows are offered from.
        let band = std::env::var("JEV_PILOT_BAND")
            .ok()
            .and_then(|b| b.parse::<f64>().ok())
            .filter(|b| *b >= 0.0)
            .unwrap_or(jev_pilot::platform::browser::BAND_VIEWPORTS);
        Browser::with_band(band).skipping(&target.skip)
    }

    /// `devices --browser …`: the browser's tabs, with their ids.
    pub fn list_tabs(target: &BrowserTarget) -> Result<(), Error> {
        let proved = connect(target, None)?;
        if proved.tabs().is_empty() {
            println!("no tabs open");
        }
        for tab in proved.tabs() {
            println!("{}", tab_line(tab, target.sites_only()));
        }
        proved.close();
        Ok(())
    }

    /// `observe --browser …`: what the next step would be offered on the tab.
    pub fn observe(target: &BrowserTarget) -> Result<(), Error> {
        let mut session = session(target, None)?;
        let started = std::time::Instant::now();
        let screen = session.observe()?;
        println!("read by : DevTools Protocol");
        println!("took    : {}ms", started.elapsed().as_millis());
        println!("tab     : {}", screen.url().unwrap_or("unknown"));
        print_screen(&screen, session.platform());
        Ok(())
    }

    /// A run in a browser.
    pub fn pursue(target: &BrowserTarget, request: RunRequest) -> Result<(), Error> {
        // Read before Chrome is asked, so a missing key costs the owner no
        // click.
        let key = ApiKey::from_env()?;
        let mut session = session(target, Some(&request.goal))?;
        println!(
            "browser: {}",
            match &target.mode {
                BrowserMode::Attach { channel, .. } => format!("attached to Chrome ({channel})"),
                BrowserMode::Fresh { headless: true, .. } => "fresh, headless".to_owned(),
                BrowserMode::Fresh { .. } => "fresh".to_owned(),
                BrowserMode::Extension { .. } =>
                    "Chrome, through the jev-pilot extension".to_owned(),
            }
        );
        if let Some(tab) = session.describe_tab() {
            println!("tab    : {tab}");
        }
        drive(session, key, request, &target.urls, |_| {})
    }
}

/// Without the `browser` feature, every browser command says how to get one.
#[cfg(not(feature = "browser"))]
mod web {
    use jev_pilot::cli::{BrowserTarget, RunRequest};

    const REBUILD: &str =
        "this build cannot drive a browser; rebuild with `cargo install --features browser`";

    pub fn list_tabs(_: &BrowserTarget) -> Result<(), Box<dyn core::error::Error>> {
        Err(REBUILD.into())
    }

    pub fn observe(_: &BrowserTarget) -> Result<(), Box<dyn core::error::Error>> {
        Err(REBUILD.into())
    }

    pub fn pursue(_: &BrowserTarget, _: RunRequest) -> Result<(), Box<dyn core::error::Error>> {
        Err(REBUILD.into())
    }
}

/// The bridge to Chrome's jev-pilot extension: the host, the `extension`
/// commands, and a run's way onto the bridge.
#[cfg(feature = "extension")]
mod bridge {
    use jev_pilot::browser::discover::Os;
    use jev_pilot::browser::host::channel::{Place, connect_run, host_answers};
    use jev_pilot::browser::host::{Serve, serve};
    use jev_pilot::browser::install::{self, Found, Installer, Layout, NOT_SET_UP, Status};
    use jev_pilot::cli::{BrowserMode, BrowserTarget, ExtensionCommand, Invocation, RunRequest};
    use jev_pilot::peer::{Expected, Native};
    use std::path::{Path, PathBuf};

    type Error = Box<dyn core::error::Error>;

    fn env(name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    fn home() -> Result<PathBuf, Error> {
        std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(PathBuf::from)
            .ok_or_else(|| "cannot tell where your home directory is".into())
    }

    fn read(path: &Path) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    fn read_install(path: &Path) -> std::io::Result<String> {
        std::fs::read_to_string(path)
    }

    /// The installed copy, or why there is none.
    fn installed() -> Result<Found, Error> {
        install::find_installed(Os::current(), &home()?, &env, &read_install)?
            .ok_or_else(|| NOT_SET_UP.into())
    }

    /// Whether the invocation speaks to the host: drives Chrome through the
    /// extension, or asks whether the bridge answers. Only the installed
    /// copy passes the host's check, so these run as it.
    fn through_extension(invocation: &Invocation) -> bool {
        if matches!(invocation, Invocation::Extension(ExtensionCommand::Status)) {
            return true;
        }
        let browser = match invocation {
            Invocation::Run(RunRequest { browser, .. })
            | Invocation::Observe { browser, .. }
            | Invocation::Devices { browser } => browser.as_ref(),
            _ => None,
        };
        matches!(
            browser.map(|b| &b.mode),
            Some(BrowserMode::Extension { .. })
        )
    }

    /// A run through the extension that is not the installed copy runs the
    /// installed copy instead, first thing: only that copy passes the
    /// host's check.
    pub fn run_as_installed_copy(invocation: &Invocation) -> Result<(), Error> {
        if through_extension(invocation) {
            return run_the_installed_copy();
        }
        Ok(())
    }

    /// Carry on as the installed copy: exec it with the same arguments,
    /// unless this is it.
    fn run_the_installed_copy() -> Result<(), Error> {
        let found = installed()?;
        let this = std::env::current_exe()?;
        let installed = found.record.expected.path();
        if std::fs::canonicalize(&this).is_ok_and(|this| this == installed) {
            return Ok(());
        }
        if let Some(differs) =
            install::handing_over(env!("CARGO_PKG_VERSION"), &found.record.version)
        {
            eprintln!("{differs}");
        }
        let mut command = std::process::Command::new(installed);
        command.args(std::env::args_os().skip(1));
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            Err(format!("cannot run {}: {}", installed.display(), command.exec()).into())
        }
        #[cfg(not(unix))]
        {
            let status = command.status()?;
            std::process::exit(status.code().unwrap_or(1));
        }
    }

    /// Where the channel is on this system.
    fn place() -> Result<Place, Error> {
        #[cfg(windows)]
        {
            use jev_pilot::browser::host::channel::pipe_name;
            Ok(Place::Pipe(pipe_name(&jev_pilot::peer::own_sid()?)))
        }
        #[cfg(not(windows))]
        {
            use jev_pilot::browser::host::channel::{check_path, socket_dir, socket_path};
            let os = Os::current();
            let path = socket_path(&socket_dir(os, &home()?, &env));
            check_path(os, &path)?;
            Ok(Place::Socket(path))
        }
    }

    /// What the other end must be: the installed copy, in this session.
    #[cfg_attr(
        not(windows),
        allow(clippy::unnecessary_wraps, reason = "Windows can fail")
    )]
    fn expected(found: &Found) -> Result<Expected, Error> {
        let expected = found.record.expected.clone();
        #[cfg(windows)]
        let expected = expected.with_session(Some(jev_pilot::peer::own_session()?));
        Ok(expected)
    }

    /// A run's way onto the bridge: check the host, then take the bridge.
    pub fn connect(target: &BrowserTarget, goal: &str) -> Result<super::web::AnyWire, Error> {
        let found = installed()?;
        let sites: Vec<String> = target.urls.iter().map(ToString::to_string).collect();
        let wire = connect_run(
            &place()?,
            &expected(&found)?,
            &Native,
            goal,
            &sites,
            &jev_pilot::peer::parent(),
        )?;
        Ok(super::web::AnyWire::Extension(wire))
    }

    /// Host mode: Chrome started this program for the extension.
    ///
    /// The host is the genuine installed copy whoever starts it, so it first
    /// checks that the program that started it is Google Chrome, audits what
    /// it found, and serves nothing otherwise.
    pub fn host() -> Result<(), Error> {
        use jev_pilot::browser::host::{AUDIT_LIMIT, Audit, append_audit, utc};
        let found = installed()?;
        let parent = jev_pilot::peer::browser::browser_parent();
        let started = Audit::HostStarted {
            parent_pid: parent.pid,
            parent_exe: parent.exe.as_ref().map(|e| e.display().to_string()),
            refused: parent.verdict.clone().err(),
        };
        append_audit(
            &found.layout.audit_log,
            &started.line(&utc(std::time::SystemTime::now())),
            AUDIT_LIMIT,
        )?;
        if let Err(why) = parent.verdict {
            return Err(format!(
                "the host serves only Google Chrome, and what started it ({}) is not: {why}",
                parent
                    .exe
                    .map_or_else(|| "unknown".to_owned(), |e| e.display().to_string())
            )
            .into());
        }
        let place = place()?;
        #[cfg(unix)]
        if let Place::Socket(path) = &place {
            prepare_socket_dir(path.parent().unwrap_or(path))?;
        }
        let diagnostics = diagnostics_file(&place)
            .map(|file| jev_pilot::browser::host::Diagnostics::new(file, DIAGNOSTICS_LIMIT));
        let layout = found.layout.clone();
        let install_json = layout.install_json.clone();
        let config = Serve {
            place,
            expected: expected(&found)?,
            check: std::sync::Arc::new(Native),
            audit_dir: layout.audit_log.clone(),
            version: env!("CARGO_PKG_VERSION").into(),
            extension_on_disk: extension_version(&layout.extension),
            installed_version: Box::new(move || {
                let text = std::fs::read_to_string(&install_json).ok()?;
                let record: install::InstallRecord = serde_json::from_str(&text).ok()?;
                Some(record.version)
            }),
            diagnostics,
            echo_wait: jev_pilot::browser::host::ECHO_WAIT,
        };
        serve(config, std::io::stdin(), std::io::stdout().lock())?;
        Ok(())
    }

    /// How large the host's diagnostics may grow before they start again.
    const DIAGNOSTICS_LIMIT: u64 = 256 << 10;

    /// Where the host notes what went wrong: beside the socket, or on
    /// Windows, where the pipe has no folder, in the owner's local data.
    fn diagnostics_file(place: &Place) -> Option<PathBuf> {
        match place {
            Place::Socket(path) => Some(path.with_file_name("host.log")),
            Place::Pipe(_) => {
                let dir = PathBuf::from(env("LOCALAPPDATA")?).join("jev-pilot");
                std::fs::create_dir_all(&dir).ok()?;
                Some(dir.join("host.log"))
            }
        }
    }

    /// The socket's directory: made if missing, the owner's and closed to
    /// everyone else, or refused.
    #[cfg(unix)]
    fn prepare_socket_dir(dir: &Path) -> Result<(), Error> {
        use jev_pilot::browser::host::channel::{DirFacts, check_dir};
        use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
        if !dir.exists() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        let meta = std::fs::symlink_metadata(dir)?;
        let facts = DirFacts {
            is_dir: meta.is_dir(),
            owner: meta.uid(),
            mode: meta.mode(),
        };
        check_dir(dir, facts, rustix::process::getuid().as_raw())?;
        Ok(())
    }

    /// The version in the extension's manifest on disk.
    fn extension_version(folder: &Path) -> Option<String> {
        let text = std::fs::read_to_string(folder.join("manifest.json")).ok()?;
        let manifest: serde_json::Value = serde_json::from_str(&text).ok()?;
        manifest["version"].as_str().map(str::to_owned)
    }

    /// `jev-pilot extension …`.
    pub fn command(command: ExtensionCommand) -> Result<(), Error> {
        match command {
            ExtensionCommand::Install => install_bridge(),
            ExtensionCommand::Status => status(),
            ExtensionCommand::Uninstall => uninstall(),
            ExtensionCommand::Log => log(),
            ExtensionCommand::Sites { add, origin } => {
                edit_policy(|policy| install::with_site(policy, &origin, add))
            }
            ExtensionCommand::OwnerTabs(rule) => {
                edit_policy(|policy| install::with_owner_tabs(policy, rule))
            }
            ExtensionCommand::RunTabs(rule) => {
                edit_policy(|policy| install::with_run_tabs(policy, rule))
            }
        }
    }

    /// Who the install is for: the owner running it.
    #[cfg_attr(
        not(windows),
        allow(clippy::unnecessary_wraps, reason = "Windows can fail")
    )]
    fn installer() -> Result<Installer, Error> {
        #[cfg(unix)]
        return Ok(Installer::Uid(rustix::process::getuid().as_raw()));
        #[cfg(windows)]
        return Ok(Installer::Sid(jev_pilot::peer::own_sid()?));
    }

    fn install_bridge() -> Result<(), Error> {
        let os = Os::current();
        let home = home()?;
        let layout = Layout::new(os, &home, &env);
        // Registered for each Chrome channel the owner has.
        let chrome: Vec<PathBuf> = install::chrome_host_dirs(os, &home)
            .into_iter()
            .filter(|dir| dir.parent().is_some_and(Path::exists))
            .collect();
        let steps = install::plan(os, &layout, &std::env::current_exe()?, &chrome);
        for line in install::apply(&steps, &installer()?)? {
            println!("{line}");
        }
        println!(
            "installed jev-pilot {} at {}",
            env!("CARGO_PKG_VERSION"),
            layout.binary.display()
        );
        println!(
            "\nNext, in Chrome: open chrome://extensions, turn on Developer mode (Chrome \
             reminds you of it when it starts), choose \"Load unpacked\", and pick\n  {}\n\
             Then `jev-pilot extension status` says whether the bridge answers.",
            layout.extension.display()
        );
        Ok(())
    }

    fn status() -> Result<(), Error> {
        let found = install::find_installed(Os::current(), &home()?, &env, &read_install)?;
        let host_answers = match &found {
            Some(found) => host_answers(&place()?, &expected(found)?, &Native),
            None => false,
        };
        let policy = found
            .as_ref()
            .and_then(|f| read(&f.layout.extension.join("policy.json")))
            .and_then(|text| serde_json::from_str(&text).ok());
        let status = Status {
            found,
            this_version: env!("CARGO_PKG_VERSION").into(),
            host_answers,
            policy,
        };
        for line in install::status_lines(&status)? {
            println!("{line}");
        }
        Ok(())
    }

    fn uninstall() -> Result<(), Error> {
        let found = installed()?;
        let os = Os::current();
        let steps =
            install::uninstall_plan(os, &found.layout, &install::chrome_host_dirs(os, &home()?));
        for line in install::apply(&steps, &installer()?)? {
            println!("{line}");
        }
        println!(
            "removed jev-pilot's bridge; the audit log stays in {}",
            found.layout.audit_log.display()
        );
        Ok(())
    }

    fn log() -> Result<(), Error> {
        let found = installed()?;
        match std::fs::read_to_string(found.layout.audit_log.join("audit.log")) {
            Ok(text) => print!("{text}"),
            Err(_) => println!("the audit log is empty"),
        }
        Ok(())
    }

    fn edit_policy(change: impl Fn(&serde_json::Value) -> serde_json::Value) -> Result<(), Error> {
        let found = installed()?;
        let path = found.layout.extension.join("policy.json");
        let policy: serde_json::Value = serde_json::from_str(
            &read(&path).ok_or("the extension's policy.json is missing: run the install again")?,
        )?;
        let changed = change(&policy);
        std::fs::write(&path, serde_json::to_string_pretty(&changed)?)?;
        println!("{}", serde_json::to_string_pretty(&changed)?);
        Ok(())
    }
}

/// Without the `extension` feature, the bridge says how to get it.
#[cfg(not(feature = "extension"))]
mod bridge {
    use jev_pilot::cli::{ExtensionCommand, Invocation};

    type Error = Box<dyn core::error::Error>;

    const REBUILD: &str = "this build has no bridge to Chrome's extension; rebuild with \
                           `cargo install --features extension`";

    pub fn run_as_installed_copy(_: &Invocation) -> Result<(), Error> {
        Ok(())
    }

    pub fn command(_: ExtensionCommand) -> Result<(), Error> {
        Err(REBUILD.into())
    }

    pub fn host() -> Result<(), Error> {
        Err(REBUILD.into())
    }

    #[cfg(feature = "browser")]
    pub fn connect(
        _: &jev_pilot::cli::BrowserTarget,
        _: &str,
    ) -> Result<super::web::AnyWire, Error> {
        Err(REBUILD.into())
    }
}

/// `jev-pilot secret`: secrets and providers, by name. Nothing here prints a
/// value, takes one as an argument, or puts one in an error.
mod secrets {
    use jev_pilot::cli::SecretCommand;
    use jev_pilot::secret::{self, Keychain, Providers, Resolver, SecretValue, Store as _};
    use std::path::PathBuf;

    type Outcome = Result<(), Box<dyn core::error::Error>>;

    /// What a run looks secrets up in: the Keychain, then the providers.
    pub fn resolver() -> Result<Resolver<Keychain>, Box<dyn core::error::Error>> {
        let providers = match Providers::default_path() {
            Some(path) => Providers::load(&path)
                .map_err(|error| format!("cannot read {}: {error}", path.display()))?,
            None => Providers::default(),
        };
        Ok(Resolver::new(Keychain, providers))
    }

    pub fn command(command: SecretCommand) -> Outcome {
        match command {
            SecretCommand::Set { name } => {
                // Said before anything is typed: on a system with no store,
                // the value would be asked for and thrown away.
                let _ = Keychain.names()?;
                let value = read_value()?;
                Keychain.set(&name, &value)?;
                eprintln!("stored secret:{name}");
            }
            SecretCommand::Generate {
                name,
                shape,
                replace,
            } => {
                // Asked of the names, not by reading the value, which another
                // build of jev-pilot would be prompted for.
                if !replace && secret::listed(&Keychain, name.as_str())?.contains(&name) {
                    return Err(format!(
                        "secret:{name} is already filed; add --replace to file a new one in \
                         its place (the old value is then gone)"
                    )
                    .into());
                }
                let value = secret::generate(shape)?;
                Keychain.set(&name, &value)?;
                println!("{name}");
            }
            SecretCommand::Remove { name } => {
                if !Keychain.remove(&name)? {
                    return Err(format!("no secret named {name}").into());
                }
                eprintln!("removed secret:{name}");
            }
            SecretCommand::List { prefix } => {
                for name in secret::listed(&Keychain, &prefix)? {
                    println!("{name}");
                }
            }
            SecretCommand::ProviderSet { name, command } => {
                let path = providers_path()?;
                let mut providers = Providers::load(&path)?;
                providers.set(&name, command);
                providers.save(&path)?;
                eprintln!("provider set for secret:{name} in {}", path.display());
            }
            SecretCommand::ProviderRemove { name } => {
                let path = providers_path()?;
                let mut providers = Providers::load(&path)?;
                if !providers.remove(&name) {
                    return Err(format!("no provider named {name}").into());
                }
                providers.save(&path)?;
                eprintln!("removed the provider for secret:{name}");
            }
            SecretCommand::ProviderList { prefix } => {
                let providers = Providers::load(&providers_path()?)?;
                for name in providers.names(&prefix) {
                    println!("{name}");
                }
            }
        }
        Ok(())
    }

    fn providers_path() -> Result<PathBuf, Box<dyn core::error::Error>> {
        Providers::default_path().ok_or_else(|| "cannot tell where your home directory is".into())
    }

    /// The value, from stdin: typed at a terminal with echo off, or piped, in
    /// which case one trailing line ending is dropped and nothing else.
    fn read_value() -> Result<SecretValue, Box<dyn core::error::Error>> {
        use std::io::{IsTerminal as _, Read as _};
        let stdin = std::io::stdin();
        let mut raw = zeroize::Zeroizing::new(String::new());
        if stdin.is_terminal() {
            eprint!("value (not shown): ");
            let read = {
                // Echo comes back when this goes out of scope.
                let _quiet = EchoOff::new()?;
                stdin.read_line(&mut raw)
            };
            eprintln!();
            read?;
        } else {
            stdin.lock().read_to_string(&mut raw)?;
        }
        let kept = raw
            .strip_suffix("\r\n")
            .or_else(|| raw.strip_suffix('\n'))
            .unwrap_or(&raw)
            .len();
        raw.truncate(kept);
        if raw.is_empty() {
            return Err("an empty secret is not stored".into());
        }
        Ok(SecretValue::new(core::mem::take(&mut *raw)))
    }

    /// The terminal's echo, off until dropped.
    struct EchoOff {
        #[cfg(all(unix, feature = "keychain"))]
        restore: rustix::termios::Termios,
    }

    impl EchoOff {
        #[cfg(all(unix, feature = "keychain"))]
        fn new() -> Result<Self, Box<dyn core::error::Error>> {
            use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};
            let stdin = std::io::stdin();
            let restore = tcgetattr(&stdin)
                .map_err(|error| format!("cannot turn the terminal's echo off: {error}"))?;
            let mut quiet = restore.clone();
            quiet.local_modes.remove(LocalModes::ECHO);
            tcsetattr(&stdin, OptionalActions::Now, &quiet)
                .map_err(|error| format!("cannot turn the terminal's echo off: {error}"))?;
            Ok(Self { restore })
        }

        // Refused rather than read with the echo on.
        #[cfg(not(all(unix, feature = "keychain")))]
        fn new() -> Result<Self, Box<dyn core::error::Error>> {
            Err("this build cannot turn a terminal's echo off: pipe the value in instead".into())
        }
    }

    #[cfg(all(unix, feature = "keychain"))]
    impl Drop for EchoOff {
        fn drop(&mut self) {
            let _ = rustix::termios::tcsetattr(
                std::io::stdin(),
                rustix::termios::OptionalActions::Now,
                &self.restore,
            );
        }
    }
}
