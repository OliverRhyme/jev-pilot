//! Starting a browser session: finding Chrome, launching it, choosing a tab,
//! and the device a run drives it through. Pure: nothing here starts a browser
//! or opens a socket.

#![cfg(feature = "browser")]

use jev_pilot::browser::discover::{
    ActivePort, AttachError, Channel, Endpoint, Os, TabChoice, choose_tab, is_chrome, page_tabs,
    user_data_dir,
};
use jev_pilot::browser::transport::ConnectError;
use jev_pilot::platform::page::PageTab;
use jev_pilot::snapshot::TabKey;
use serde_json::json;
use std::path::{Path, PathBuf};

// --- DevToolsActivePort ---

/// Chrome writes the port, a newline, then the browser websocket path, with no
/// trailing newline.
#[test]
fn an_active_port_file_gives_the_browser_endpoint() {
    let port = ActivePort::parse("61545\n/devtools/browser/0b9a7c4e-1f2d-4c3b-9a8e-5d6f7a8b9c0d")
        .expect("parses");

    assert_eq!(port.port, 61545);
    assert_eq!(
        port.endpoint(),
        "ws://127.0.0.1:61545/devtools/browser/0b9a7c4e-1f2d-4c3b-9a8e-5d6f7a8b9c0d"
    );
}

#[test]
fn a_trailing_newline_is_tolerated() {
    let port = ActivePort::parse("9222\n/devtools/browser/abc\n").expect("parses");
    assert_eq!(port.endpoint(), "ws://127.0.0.1:9222/devtools/browser/abc");
}

/// Read while Chrome was still writing it, or by hand afterwards.
#[test]
fn a_truncated_active_port_file_is_refused() {
    for text in [
        "",
        "9222",
        "9222\n",
        "9222\n/json/version",
        "port\n/devtools/browser/x",
    ] {
        assert!(
            matches!(ActivePort::parse(text), Err(AttachError::Truncated { .. })),
            "{text:?} is not a usable file"
        );
    }
}

/// A file left by a Chrome that has exited still parses; it is the connection
/// that shows it is stale, and that has its own message.
#[test]
fn a_stale_file_shows_as_a_refused_connection() {
    let port = ActivePort::parse("9222\n/devtools/browser/old").expect("parses");
    assert_eq!(port.port, 9222);

    let error = AttachError::from(ConnectError::Refused);
    assert!(matches!(error, AttachError::Stale));
    assert!(error.to_string().contains("stale"), "{error}");
}

/// An endpoint the caller named belongs to a browser started with
/// `--remote-debugging-port`, which never asks anyone to allow a connection,
/// so nobody is told to click Allow. One found through DevToolsActivePort may
/// belong to a Chrome that asks.
#[test]
fn only_an_endpoint_chrome_announced_may_ask_to_be_allowed() {
    let given = Endpoint::Given("ws://127.0.0.1:9269/devtools/browser/x".into());
    let announced = Endpoint::Announced("ws://127.0.0.1:9222/devtools/browser/y".into());

    assert!(!given.asks());
    assert!(announced.asks());
    assert_eq!(given.url(), "ws://127.0.0.1:9269/devtools/browser/x");
}

/// Nothing answering at a named endpoint says so, and does not speak of a
/// DevToolsActivePort file that was never read.
#[test]
fn nothing_answering_at_a_named_endpoint_names_the_endpoint() {
    let given = Endpoint::Given("ws://127.0.0.1:9269/devtools/browser/x".into());

    let error = given.failed(ConnectError::Refused).to_string();

    assert!(
        error.contains("ws://127.0.0.1:9269/devtools/browser/x"),
        "{error}"
    );
    assert!(!error.contains("DevToolsActivePort"), "{error}");

    let announced = Endpoint::Announced("ws://127.0.0.1:9222/devtools/browser/y".into());
    assert!(matches!(
        announced.failed(ConnectError::Refused),
        AttachError::Stale
    ));
}

// --- where Chrome keeps its profile ---

fn no_env(_: &str) -> Option<String> {
    None
}

#[test]
fn the_user_data_directory_on_macos_for_each_channel() {
    let home = Path::new("/Users/ada");
    let support = "/Users/ada/Library/Application Support/Google";
    for (channel, folder) in [
        (Channel::Stable, "Chrome"),
        (Channel::Beta, "Chrome Beta"),
        (Channel::Dev, "Chrome Dev"),
        (Channel::Canary, "Chrome Canary"),
    ] {
        assert_eq!(
            user_data_dir(Os::MacOs, channel, home, &no_env),
            PathBuf::from(format!("{support}/{folder}"))
        );
    }
}

#[test]
fn the_user_data_directory_on_linux_for_each_channel() {
    let home = Path::new("/home/ada");
    for (channel, folder) in [
        (Channel::Stable, "google-chrome"),
        (Channel::Beta, "google-chrome-beta"),
        (Channel::Dev, "google-chrome-unstable"),
        (Channel::Canary, "google-chrome-canary"),
    ] {
        assert_eq!(
            user_data_dir(Os::Linux, channel, home, &no_env),
            PathBuf::from(format!("/home/ada/.config/{folder}"))
        );
    }
}

/// `CHROME_CONFIG_HOME` wins over `XDG_CONFIG_HOME`, which wins over
/// `~/.config`.
#[test]
fn linux_config_homes_are_honoured_in_order() {
    let home = Path::new("/home/ada");
    let xdg = |name: &str| (name == "XDG_CONFIG_HOME").then(|| "/xdg".to_owned());
    assert_eq!(
        user_data_dir(Os::Linux, Channel::Stable, home, &xdg),
        PathBuf::from("/xdg/google-chrome")
    );
    let both = |name: &str| match name {
        "CHROME_CONFIG_HOME" => Some("/chrome-home".to_owned()),
        "XDG_CONFIG_HOME" => Some("/xdg".to_owned()),
        _ => None,
    };
    assert_eq!(
        user_data_dir(Os::Linux, Channel::Stable, home, &both),
        PathBuf::from("/chrome-home/google-chrome")
    );
}

#[test]
fn the_user_data_directory_on_windows_for_each_channel() {
    let home = Path::new(r"C:\Users\ada");
    let local =
        |name: &str| (name == "LOCALAPPDATA").then(|| r"C:\Users\ada\AppData\Local".to_owned());
    for (channel, folder) in [
        (Channel::Stable, "Chrome"),
        (Channel::Beta, "Chrome Beta"),
        (Channel::Dev, "Chrome Dev"),
        (Channel::Canary, "Chrome SxS"),
    ] {
        assert_eq!(
            user_data_dir(Os::Windows, channel, home, &local),
            Path::new(r"C:\Users\ada\AppData\Local")
                .join("Google")
                .join(folder)
                .join("User Data")
        );
    }
}

#[test]
fn channels_parse_by_name() {
    assert_eq!("stable".parse::<Channel>(), Ok(Channel::Stable));
    assert_eq!("canary".parse::<Channel>(), Ok(Channel::Canary));
    assert!("nightly".parse::<Channel>().is_err());
}

// --- attach errors ---

/// Each way attaching fails has its own advice, because each has its own fix.
#[test]
fn each_attach_error_says_what_to_do() {
    let dir = PathBuf::from("/Users/ada/Library/Application Support/Google/Chrome");
    let cases: Vec<(AttachError, &str)> = vec![
        (
            AttachError::NoFile { dir: dir.clone() },
            "remote debugging is off",
        ),
        (
            AttachError::Unreadable { dir: dir.clone() },
            "Files & Folders",
        ),
        (AttachError::from(ConnectError::Refused), "stale"),
        (
            AttachError::from(ConnectError::Rejected { status: 403 }),
            "Cancel",
        ),
        (
            AttachError::from(ConnectError::TimedOut),
            "Allow was not clicked",
        ),
        (
            AttachError::NotChrome {
                product: "Firefox/141".into(),
            },
            "not Chrome",
        ),
    ];
    for (error, advice) in cases {
        let message = error.to_string();
        assert!(
            message.contains(advice),
            "{message:?} should mention {advice:?}"
        );
    }
    assert!(
        AttachError::from(ConnectError::Rejected { status: 403 })
            .to_string()
            .contains("no open window"),
        "a 403 is also what Chrome with no window answers"
    );
}

/// Reading the file is where macOS privacy controls bite.
#[test]
fn reading_the_active_port_file_tells_missing_from_forbidden() {
    let dir = PathBuf::from("/x");
    let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
    let forbidden = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
    assert!(matches!(
        AttachError::reading(&dir, &missing),
        AttachError::NoFile { .. }
    ));
    assert!(matches!(
        AttachError::reading(&dir, &forbidden),
        AttachError::Unreadable { .. }
    ));
}

#[test]
fn only_chrome_or_chromium_counts_as_chrome() {
    assert!(is_chrome(&json!({"product": "Chrome/153.0.8010.12"})));
    assert!(is_chrome(&json!({"product": "HeadlessChrome/153.0.0.0"})));
    assert!(is_chrome(&json!({"product": "Chromium/140.0.1"})));
    assert!(
        is_chrome(&json!({"product": "Edg/142.0.3595.53"})),
        "Edge is Chromium"
    );
    assert!(is_chrome(&json!({"product": "HeadlessEdg/142.0.3595.53"})));
    assert!(!is_chrome(&json!({"product": "Firefox/141.0"})));
    assert!(!is_chrome(&json!({})));
}

/// A browser this run started is not a stale endpoint, so its refusal says
/// which binary to change rather than blaming a port file.
#[test]
fn a_fresh_browser_that_is_not_chrome_names_the_binary() {
    use jev_pilot::browser::launch::LaunchError;

    let message = LaunchError::NotChrome {
        binary: PathBuf::from("/opt/odd/browser"),
        product: "Firefox/141.0".into(),
    }
    .to_string();

    assert!(
        message.contains("/opt/odd/browser") && message.contains("Firefox/141.0"),
        "{message}"
    );
    assert!(message.contains("--chrome"), "{message}");
    assert!(!message.contains("DevToolsActivePort"), "{message}");
}

// --- choosing a tab ---

fn tab(id: &str, title: &str, url: &str) -> PageTab {
    PageTab {
        key: TabKey::new(id),
        title: title.into(),
        url: url.into(),
        opened_by_run: false,
    }
}

fn tabs() -> Vec<PageTab> {
    vec![
        tab("A1", "Inbox", "https://mail.example.test/inbox"),
        tab("B2", "Pull requests", "https://github.com/pulls"),
        tab("C3", "Issues", "https://github.com/issues"),
    ]
}

#[test]
fn a_tab_is_chosen_by_id_or_by_a_unique_piece_of_its_address() {
    let tabs = tabs();
    assert_eq!(
        choose_tab(&tabs, Some("B2")).map(|t| t.key.clone()),
        Ok(TabKey::new("B2"))
    );
    assert_eq!(
        choose_tab(&tabs, Some("mail.example")).map(|t| t.key.clone()),
        Ok(TabKey::new("A1"))
    );
}

#[test]
fn an_ambiguous_match_is_refused_with_the_candidates() {
    let tabs = tabs();
    let Err(TabChoice::Ambiguous(candidates)) = choose_tab(&tabs, Some("github.com")) else {
        panic!("two tabs match");
    };
    assert_eq!(candidates.len(), 2);
    let message = TabChoice::Ambiguous(candidates).to_string();
    assert!(
        message.contains("B2") && message.contains("C3") && !message.contains("A1"),
        "{message}"
    );
}

#[test]
fn no_match_is_refused_with_every_tab_listed() {
    let tabs = tabs();
    let Err(none) = choose_tab(&tabs, Some("gitlab")) else {
        panic!("nothing matches");
    };
    assert!(matches!(none, TabChoice::None(_)));
    let message = none.to_string();
    assert!(
        message.contains("A1") && message.contains("B2") && message.contains("C3"),
        "{message}"
    );
}

/// With no `--tab`, a browser with one tab drives it, and one with more asks.
#[test]
fn without_a_match_string_only_a_single_tab_is_chosen() {
    let one = vec![tab("A1", "Inbox", "https://mail.example.test/inbox")];
    assert_eq!(
        choose_tab(&one, None).map(|t| t.key.clone()),
        Ok(TabKey::new("A1"))
    );
    assert!(matches!(
        choose_tab(&tabs(), None),
        Err(TabChoice::Ambiguous(_))
    ));
}

/// Chrome lists service workers and its own UI among its targets; only pages
/// are tabs a run may drive, and none of them is the run's own until a run
/// says so. Read from a real Chrome's reply.
#[test]
fn only_pages_are_listed_as_tabs_from_a_real_target_list() {
    let targets: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/cdp/signup/targets.json")).expect("JSON");

    let tabs = page_tabs(&targets);

    assert_eq!(
        tabs,
        vec![
            PageTab {
                key: TabKey::new("E8DD778F620BA08560C3270923315360"),
                title: "about:blank".into(),
                url: "about:blank".into(),
                opened_by_run: false,
            },
            PageTab {
                key: TabKey::new("933B271DD0EC81D3402A478AE60B40E5"),
                title: "Sign up".into(),
                url: "http://127.0.0.1:52578/signup".into(),
                opened_by_run: false,
            },
        ]
    );
}

/// A reply with no target list is no tabs, not a failure.
#[test]
fn a_reply_without_targets_lists_no_tabs() {
    assert_eq!(page_tabs(&json!({})), Vec::<PageTab>::new());
}

// --- launching a fresh browser ---

use jev_pilot::browser::launch::{chrome_candidates, find_chrome, launch_args};

/// A fresh browser starts on a throwaway profile with nothing that would stop
/// at a first-run screen, ask for a keychain, or sync.
#[test]
fn the_launch_arguments_are_the_fresh_profile_flags() {
    let profile = Path::new("/tmp/jev-pilot-fresh-1234");

    assert_eq!(
        launch_args(profile, false),
        [
            "--remote-debugging-port=0",
            "--user-data-dir=/tmp/jev-pilot-fresh-1234",
            "--no-first-run",
            "--no-default-browser-check",
            "--enable-automation",
            "--disable-search-engine-choice-screen",
            "--password-store=basic",
            "--use-mock-keychain",
            "--disable-sync",
            "about:blank",
        ]
    );
    let headless = launch_args(profile, true);
    assert!(headless.contains(&"--headless".to_owned()));
    assert_eq!(headless.last().map(String::as_str), Some("about:blank"));
}

/// Headless Chrome opens an 800 by 600 window, and sites serve that their
/// narrow layout: GitHub folds its search into a menu. A headless browser is
/// given a laptop's window instead; a visible one keeps the size Chrome
/// chooses for the screen.
#[test]
fn a_headless_browser_opens_at_a_laptops_size() {
    let profile = Path::new("/tmp/jev-pilot-fresh-1234");
    assert!(launch_args(profile, true).contains(&"--window-size=1280,800".to_owned()));
    assert!(
        !launch_args(profile, false)
            .iter()
            .any(|arg| arg.starts_with("--window-size"))
    );
}

/// `--chrome` wins, then `JEV_PILOT_CHROME`, then the usual places.
#[test]
fn the_browser_binary_is_chosen_in_order() {
    let everywhere = |_: &Path| true;
    assert_eq!(
        find_chrome(
            Some(Path::new("/opt/cft/chrome")),
            Some("/env/chrome".into()),
            Os::Linux,
            &everywhere
        ),
        Some(PathBuf::from("/opt/cft/chrome"))
    );
    assert_eq!(
        find_chrome(None, Some("/env/chrome".into()), Os::Linux, &everywhere),
        Some(PathBuf::from("/env/chrome"))
    );
    assert_eq!(
        find_chrome(None, None, Os::Linux, &everywhere),
        chrome_candidates(Os::Linux).first().cloned()
    );
    assert_eq!(find_chrome(None, None, Os::Linux, &|_: &Path| false), None);
}

/// Chrome for Testing and Chromium come before Google Chrome, whose stable
/// build ignores remote debugging on its default profile from version 136.
#[test]
fn the_usual_places_prefer_chrome_for_testing_and_chromium() {
    let mac = chrome_candidates(Os::MacOs);
    let position = |needle: &str| {
        mac.iter()
            .position(|p| p.to_string_lossy().contains(needle))
            .unwrap_or_else(|| panic!("{needle} is a candidate: {mac:?}"))
    };
    assert!(position("Google Chrome for Testing") < position("Google Chrome.app"));
    assert!(position("Chromium") < position("Google Chrome.app"));
    assert!(
        chrome_candidates(Os::Linux)
            .iter()
            .any(|p| p == Path::new("/opt/google/chrome/chrome"))
    );
}

// --- the browser device ---

use jev_pilot::act::{DialogReply, Direction, SystemAct};
use jev_pilot::browser::device::{BrowserDevice, browser_command};
use jev_pilot::browser::engine::{BrowserCommand, BrowserEngine, DialogAnswer};
use jev_pilot::device::{Command, Device, Performed};
use jev_pilot::platform::page::{PageBox, PageNode, PageRead, Viewport};
use jev_pilot::snapshot::{NodeKey, Point};

#[test]
fn the_pilots_commands_become_the_engines() {
    let at = Point { x: 10, y: 20 };
    let node = NodeKey::new("7:1");
    let cases = [
        (
            Command::Press {
                at,
                node: node.clone(),
            },
            BrowserCommand::Press {
                at,
                node: node.clone(),
            },
        ),
        (
            Command::Fill {
                at,
                node: node.clone(),
                text: "Ada".into(),
            },
            BrowserCommand::Fill {
                at,
                node: node.clone(),
                text: "Ada".into(),
            },
        ),
        (Command::System(SystemAct::Submit), BrowserCommand::Submit),
        (Command::System(SystemAct::Back), BrowserCommand::Back),
        (
            Command::Scroll(Direction::Down),
            BrowserCommand::Scroll(Direction::Down),
        ),
        (
            Command::Navigate("https://example.test/".into()),
            BrowserCommand::Navigate("https://example.test/".into()),
        ),
        (
            Command::SwitchTab(TabKey::new("T2")),
            BrowserCommand::SwitchTab(TabKey::new("T2")),
        ),
        (
            Command::Dialog(DialogReply::Accept {
                words: Some("Ada".into()),
            }),
            BrowserCommand::Dialog(DialogAnswer::Accept(Some("Ada".into()))),
        ),
        (
            Command::Dialog(DialogReply::Dismiss),
            BrowserCommand::Dialog(DialogAnswer::Dismiss),
        ),
        (Command::Settle, BrowserCommand::Settle),
    ];
    for (command, expected) in cases {
        assert_eq!(browser_command(&command), Some(expected), "{command:?}");
    }
}

/// A gesture a browser has no equivalent for is refused, never approximated.
#[test]
fn phone_only_commands_have_no_browser_equivalent() {
    let at = Point { x: 10, y: 20 };
    for command in [
        Command::Tap(at),
        Command::TypeText {
            at,
            text: "x".into(),
        },
        Command::DoubleTap(at),
        Command::LongPress(at),
        Command::SwipeFrom {
            from: at,
            direction: jev_pilot::act::Swipe::Left,
        },
        Command::Peek(at),
        Command::Launch("com.example".into()),
        Command::System(SystemAct::Home),
        Command::System(SystemAct::AppSwitcher),
    ] {
        assert_eq!(browser_command(&command), None, "{command:?}");
    }
}

/// An engine that hands out one page read and remembers what it was told.
#[derive(Default)]
struct FakeEngine {
    read: Option<PageRead>,
    performed: Vec<BrowserCommand>,
    outcome: Option<&'static str>,
    refused: bool,
}

#[derive(Debug)]
struct FakeError;

impl core::fmt::Display for FakeError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("fake")
    }
}

impl core::error::Error for FakeError {}

impl BrowserEngine for FakeEngine {
    type Error = FakeError;

    fn read(&mut self) -> Result<PageRead, FakeError> {
        self.read.clone().ok_or(FakeError)
    }

    fn perform(&mut self, command: &BrowserCommand) -> Result<(), FakeError> {
        self.performed.push(command.clone());
        Ok(())
    }

    fn outcome(&self) -> Option<&str> {
        self.outcome
    }

    fn refused(&self) -> bool {
        self.refused
    }

    fn quiet_for_ms(&self) -> Option<u64> {
        Some(420)
    }

    fn tabs(&mut self) -> Result<Vec<PageTab>, FakeError> {
        Ok(Vec::new())
    }

    fn select_tab(&mut self, _: &TabKey) -> Result<(), FakeError> {
        Ok(())
    }
}

fn button_page() -> PageRead {
    PageRead {
        url: "https://shop.example.test/cart".into(),
        title: "Cart".into(),
        viewport: Viewport {
            width: 800.0,
            height: 600.0,
        },
        dialog: None,
        accepted_alert: None,
        tabs: Vec::new(),
        current: None,
        unreadable_frames: 0,
        nodes: vec![PageNode {
            frame: "main".into(),
            role: "button".into(),
            name: "Check out".into(),
            value: None,
            protected: false,
            description: None,
            states: jev_pilot::platform::page::NodeStates::default(),
            clickable: true,
            options: Vec::new(),
            context: None,
            bounds: Some(PageBox {
                x: 100.0,
                y: 100.0,
                width: 120.0,
                height: 40.0,
            }),
            key: NodeKey::new("12:1"),
        }],
    }
}

/// Observing reads the page through the Browser platform, so the pilot sees
/// the same snapshot as any other screen, with the engine's quiet time.
#[test]
fn observing_reads_the_page_into_a_snapshot() {
    let mut device = BrowserDevice::new(FakeEngine {
        read: Some(button_page()),
        ..FakeEngine::default()
    });

    let screen = device.observe().expect("reads");

    let (handle, row) = screen.refs().next().expect("one row");
    assert_eq!(&*row.label, "Check out");
    assert_eq!(screen.node_key(handle), Ok(Some(&NodeKey::new("12:1"))));
    assert_eq!(screen.app(), Some("https://shop.example.test"));
    assert_eq!(screen.url(), Some("https://shop.example.test/cart"));
    assert_eq!(screen.quiet_for_ms(), Some(420));
}

#[test]
fn performing_hands_the_engine_its_command_and_passes_its_outcome_on() {
    let mut device = BrowserDevice::new(FakeEngine {
        outcome: Some("navigated to https://shop.example.test"),
        ..FakeEngine::default()
    });

    let performed = device
        .perform(&Command::Navigate("https://shop.example.test/".into()))
        .expect("performs");

    assert_eq!(
        device.engine().performed,
        [BrowserCommand::Navigate(
            "https://shop.example.test/".into()
        )]
    );
    assert_eq!(
        performed,
        Performed::Said("navigated to https://shop.example.test".into())
    );
}

/// The pilot acts on a refusal by trying again, so the judge hears the
/// refusal too, whatever the page went on to do while it settled.
#[test]
fn a_refused_tap_is_reported_as_refused_whatever_else_the_page_did() {
    let mut device = BrowserDevice::new(FakeEngine {
        outcome: Some("the tap was not made: the row is covered"),
        refused: true,
        ..FakeEngine::default()
    });

    let performed = device
        .perform(&Command::Navigate("https://shop.example.test/".into()))
        .expect("a refusal is not an error");

    assert_eq!(
        performed,
        Performed::Refused("the tap was not made: the row is covered".into())
    );
}

/// A browser says itself what it can be told to do, so a run in one is never
/// offered a phone's gestures.
#[test]
fn a_browser_device_offers_no_phone_gesture() {
    use jev_pilot::act::Operation;

    let device = BrowserDevice::new(FakeEngine::default());
    let offered = device.platform().operations();

    assert_eq!(device.platform().name(), "Browser");
    for phone_only in [
        Operation::Home,
        Operation::AppSwitcher,
        Operation::LongPress,
        Operation::CloseKeyboard,
    ] {
        assert!(!offered.contains(&phone_only), "{phone_only:?} is offered");
    }
}

#[test]
fn a_command_the_engine_has_nothing_to_say_about_is_done() {
    let mut device = BrowserDevice::new(FakeEngine::default());

    let performed = device
        .perform(&Command::Navigate("https://shop.example.test/".into()))
        .expect("performs");

    assert_eq!(performed, Performed::Done);
}

#[test]
fn a_phone_only_command_is_an_error_and_reaches_no_engine() {
    let mut device = BrowserDevice::new(FakeEngine::default());

    let error = device
        .perform(&Command::LongPress(Point { x: 1, y: 2 }))
        .expect_err("unsupported");

    assert!(error.to_string().contains("browser"), "{error}");
    assert_eq!(device.engine().performed, []);
}

/// A profile's lock is a file beside its folder, made and locked before the
/// folder exists, so a sweep running at the same moment can never take the
/// folder for a dead run's. Nothing is renamed: Windows will not rename a
/// folder holding an open file.
#[test]
fn a_fresh_profile_is_locked_before_it_appears() {
    use jev_pilot::browser::launch::{PROFILE_PREFIX, make_profile};

    let temp = std::env::temp_dir().join(format!("jev-pilot-profile-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp);
    std::fs::create_dir_all(&temp).expect("a folder to work in");

    let (dir, lock) = make_profile(&temp).expect("a profile");

    let name = dir
        .file_name()
        .expect("a name")
        .to_string_lossy()
        .into_owned();
    assert!(
        name.starts_with(&format!("{PROFILE_PREFIX}{}-", std::process::id())),
        "{name}"
    );
    assert!(dir.is_dir(), "the profile folder is there");
    let mut entries: Vec<String> = std::fs::read_dir(&temp)
        .expect("readable")
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(
        entries,
        [name.clone(), format!("{name}.lock")],
        "the folder and its lock, and nothing under another name"
    );
    let other =
        std::fs::File::open(temp.join(format!("{name}.lock"))).expect("the lock file is there");
    assert!(other.try_lock().is_err(), "the profile is locked");

    drop((other, lock));
    let _ = std::fs::remove_dir_all(&temp);
}

/// A refused or unanswered prompt is the owner's call. Read by an agent over
/// MCP, "run again" is an instruction to retry, and each retry raises another
/// prompt, so these say that nothing is retried and leave the next attempt to
/// the owner.
#[test]
fn a_refused_attach_does_not_invite_a_retry() {
    for error in [
        AttachError::from(ConnectError::Rejected { status: 403 }),
        AttachError::from(ConnectError::TimedOut),
    ] {
        let message = error.to_string();
        assert!(!message.to_lowercase().contains("run again"), "{message}");
        assert!(message.contains("not retried"), "{message}");
        assert!(message.contains("owner"), "{message}");
    }
}

/// Ctrl-C in a fresh run asks the browser to close, ends it if it lingers,
/// and removes its profile; the run is blocked elsewhere and never gets to
/// drop its browser itself.
#[cfg(unix)]
#[test]
fn an_interrupted_fresh_run_closes_its_browser_and_removes_its_profile() {
    use jev_pilot::browser::launch::{Interrupted, make_profile};

    let temp =
        std::env::temp_dir().join(format!("jev-pilot-interrupt-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp);
    std::fs::create_dir_all(&temp).expect("a folder to work in");
    let (dir, _lock) = make_profile(&temp).expect("a profile");
    // A stand-in for the browser that ignores Browser.close, started on the
    // profile the way a fresh browser is.
    let mut browser = std::process::Command::new("sh")
        .args(["-c", "sleep 20; true"])
        .arg(format!("--user-data-dir={}", dir.display()))
        .spawn()
        .expect("a stand-in browser");

    let interrupted = Interrupted::Fresh {
        endpoint: "ws://127.0.0.1:9/devtools/browser/x".into(),
        pid: browser.id(),
        dir: dir.clone(),
    };
    let mut closed = Vec::new();
    interrupted.clean_up(|endpoint| closed.push(endpoint.to_owned()));

    assert_eq!(closed, ["ws://127.0.0.1:9/devtools/browser/x"]);
    let status = browser.wait().expect("it ended");
    assert!(
        !status.success(),
        "it was ended, not left to finish: {status}"
    );
    assert!(!dir.exists(), "the profile is gone");
    let mut lock = dir.into_os_string();
    lock.push(".lock");
    assert!(
        !std::path::Path::new(&lock).exists(),
        "and its lock with it"
    );
    let _ = std::fs::remove_dir_all(&temp);
}

/// Ctrl-C in an attach run only lets go: the owner's Chrome is never closed,
/// and its profile is never touched.
#[test]
fn an_interrupted_attach_run_only_detaches() {
    use jev_pilot::browser::launch::Interrupted;

    let mut closed = Vec::new();
    Interrupted::Attached.clean_up(|endpoint| closed.push(endpoint.to_owned()));
    assert!(closed.is_empty(), "{closed:?}");
}

/// Reduced to its site, an address keeps its host and port and loses its
/// path, query, fragment and any sign-in, and an address with no host keeps
/// only its scheme, since a `data:` address is its own contents.
#[test]
fn an_address_reduced_to_its_site_keeps_only_the_host() {
    use jev_pilot::browser::discover::site_of;
    for (url, site) in [
        ("https://github.com/owner/private-repo?tab=x", "github.com"),
        (
            "https://user:secret@mail.example.test:8443/inbox#m1",
            "mail.example.test:8443",
        ),
        ("http://127.0.0.1:5173/", "127.0.0.1:5173"),
        ("https://example.test", "example.test"),
        ("file:///Users/someone/notes.html", "file:"),
        ("data:text/html,<p>secret</p>", "data:"),
        ("about:blank", "about:"),
        ("chrome://settings/passwords", "settings"),
        ("", ""),
    ] {
        assert_eq!(site_of(url), site, "{url}");
    }
}

/// Listed by site, the tabs show their ids and sites, and none of their
/// titles or paths; listed in full, they read as before.
#[test]
fn a_tab_listing_by_site_shows_no_titles_or_paths() {
    use jev_pilot::browser::discover::tab_line;

    let choice = TabChoice::None(tabs());
    assert_eq!(
        choice.listing(true),
        "no tab matches --tab; the tabs are:\n  A1  mail.example.test\n  B2  github.com\n  C3  github.com"
    );
    assert_eq!(choice.listing(false), choice.to_string());
    assert!(choice.listing(false).contains("Pull requests"));

    let inbox = tab("A1", "Inbox", "https://mail.example.test/inbox");
    assert_eq!(tab_line(&inbox, true), "A1  mail.example.test");
    assert_eq!(
        tab_line(&inbox, false),
        "A1  Inbox  https://mail.example.test/inbox"
    );
}

// --- opening a session: Opened, Proved, Session ---

mod scripted;

use jev_pilot::browser::session::{Opened, SessionError};
use scripted::Script;

fn recorded(name: &str) -> serde_json::Value {
    let text = std::fs::read_to_string(format!(
        "{}/tests/fixtures/cdp/signup/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("a recorded reply");
    serde_json::from_str(&text).expect("JSON")
}

/// A wire to the owner's browser, which this run did not start.
fn attached(script: &Script) -> Opened<Script, Reaped> {
    Opened::attached(script.clone())
}

/// A browser this run started, whose reaping is noted in the script's order.
struct Reaped(Script);

impl Drop for Reaped {
    fn drop(&mut self) {
        self.0.note("reaped");
    }
}

/// What a stale port file can lead to: something that answers, and is not
/// Chrome.
fn not_chrome(script: &Script) {
    script.on("Browser.getVersion", json!({"product": "Firefox/140.0"}));
}

/// A stale port file can name a port another program now holds, so the first
/// thing sent on any wire is the version question, and when the answer is not
/// Chrome nothing else is sent at all.
#[test]
fn nothing_is_sent_before_the_browser_has_said_it_is_chrome() {
    let script = Script::new();
    not_chrome(&script);

    let Err(error) = attached(&script).prove() else {
        panic!("something that is not Chrome was taken for it");
    };

    assert_eq!(script.methods(), ["Browser.getVersion"]);
    assert!(
        matches!(error, SessionError::Attach(AttachError::NotChrome { .. })),
        "{error:?}"
    );
    assert!(error.to_string().contains("nothing was typed"), "{error}");
}

/// A browser this run started is not a stale endpoint: the refusal names the
/// binary that was started, and the browser is reaped.
#[test]
fn a_started_browser_that_is_not_chrome_names_its_binary_and_is_reaped() {
    let script = Script::new();
    not_chrome(&script);

    let Err(error) = Opened::started(
        script.clone(),
        Reaped(script.clone()),
        PathBuf::from("/opt/other/browser"),
    )
    .prove() else {
        panic!("something that is not Chrome was taken for it");
    };

    assert!(error.to_string().contains("/opt/other/browser"), "{error}");
    assert_eq!(script.order(), ["sent Browser.getVersion", "reaped"]);
}

/// Once the browser has said it is Chrome, its tabs are listed.
#[test]
fn a_proved_browser_lists_its_tabs() {
    let script = Script::new();
    script
        .on("Browser.getVersion", recorded("version"))
        .on("Target.getTargets", recorded("targets"));

    let proved = attached(&script).prove().expect("Chrome");

    assert_eq!(
        script.methods(),
        ["Browser.getVersion", "Target.getTargets"]
    );
    assert_eq!(proved.tabs(), page_tabs(&recorded("targets")));
}

/// Done after listing, a browser this run started is closed before it is
/// reaped.
#[test]
fn closing_a_proved_started_browser_closes_it_before_it_is_reaped() {
    let script = Script::new();
    script.on("Browser.getVersion", recorded("version"));
    let proved = Opened::started(
        script.clone(),
        Reaped(script.clone()),
        PathBuf::from("/opt/chrome"),
    )
    .prove()
    .expect("Chrome");
    script.clear_order();

    proved.close();

    assert_eq!(script.order(), ["sent Browser.close", "reaped"]);
}

/// The owner's browser is only let go of: nothing is closed.
#[test]
fn closing_a_proved_attached_browser_closes_nothing() {
    let script = Script::new();
    script.on("Browser.getVersion", recorded("version"));
    let proved = attached(&script).prove().expect("Chrome");
    script.clear_order();

    proved.close();

    assert_eq!(script.order(), Vec::<String>::new());
}

// --- driving a tab: the tab rule, and what a session closes ---

use jev_pilot::browser::discover::site_of;
use jev_pilot::cli::{BrowserMode, BrowserTarget};
use jev_pilot::platform::browser::Browser;
use scripted::Answer;

fn attach_mode(sites_only: bool) -> BrowserTarget {
    BrowserTarget {
        mode: BrowserMode::Attach {
            channel: "stable".into(),
            endpoint: None,
            allow_wait: 30,
            sites_only,
        },
        tab: None,
        open: None,
        urls: Vec::new(),
        skip: Vec::new(),
        webauthn: false,
    }
}

fn fresh_mode() -> BrowserTarget {
    BrowserTarget {
        mode: BrowserMode::Fresh {
            chrome: None,
            headless: true,
        },
        ..attach_mode(false)
    }
}

/// Chrome, with the recorded tabs, which attaches to whatever it is asked to.
fn chrome(script: &Script) {
    script
        .on("Browser.getVersion", recorded("version"))
        .on("Target.getTargets", recorded("targets"))
        .on("Target.attachToTarget", json!({"sessionId": "S1"}));
}

/// A fresh browser: Chrome, on its one blank tab.
fn fresh_chrome(script: &Script) {
    script
        .on("Browser.getVersion", recorded("version"))
        .on(
            "Target.getTargets",
            json!({"targetInfos": [
                {"targetId": "BLANK", "type": "page", "title": "about:blank", "url": "about:blank"},
            ]}),
        )
        .on("Target.attachToTarget", json!({"sessionId": "S1"}));
}

/// The replies a navigation to `url` gets: it commits, loads, and the page
/// is quiet.
fn navigation(script: &Script, url: &str) {
    script.answer(
        "Page.navigate",
        Answer::EventsThen(
            vec![json!({"method": "Page.frameNavigated", "params": {"frame": {"id": "F", "loaderId": "L2", "url": url}}, "sessionId": "S1"})],
            Box::new(Answer::ThenEvents(
                Box::new(Answer::Result(json!({"frameId": "F", "loaderId": "L2"}))),
                vec![json!({"method": "Page.loadEventFired", "params": {"timestamp": 1.0}, "sessionId": "S1"})],
            )),
        ),
    );
    script
        .on(
            "Page.createIsolatedWorld",
            json!({"executionContextId": 42}),
        )
        .on(
            "Runtime.callFunctionOn",
            json!({"result": {"type": "object", "value": {"quiet": 120, "mutations": 0}}}),
        );
}

fn started(script: &Script) -> Opened<Script, Reaped> {
    Opened::started(
        script.clone(),
        Reaped(script.clone()),
        PathBuf::from("/opt/chrome"),
    )
}

/// `--open` on the owner's browser opens a tab of the run's own and drives
/// that: none of the owner's tabs is attached to.
#[test]
fn open_on_an_attached_browser_makes_a_new_tab_and_touches_none_of_the_owners() {
    let script = Script::new();
    chrome(&script);
    script.on("Target.createTarget", json!({"targetId": "NEW"}));
    navigation(&script, "https://example.test/");
    let target = BrowserTarget {
        open: Some("https://example.test/".into()),
        ..attach_mode(false)
    };

    let session = attached(&script)
        .prove()
        .expect("Chrome")
        .drive(&target, Browser::default())
        .expect("drives");

    assert_eq!(
        script
            .methods()
            .iter()
            .filter(|m| *m == "Target.createTarget")
            .count(),
        1
    );
    assert_eq!(
        script.params_of("Target.attachToTarget"),
        [json!({"targetId": "NEW", "flatten": true})]
    );
    assert_eq!(
        script.params_of("Page.navigate"),
        [json!({"url": "https://example.test/"})]
    );
    drop(session);
}

/// A fresh browser starts on one blank tab the run owns: `--open` sends that
/// tab to its address instead of opening another.
#[test]
fn a_fresh_browser_drives_its_one_blank_tab_and_sends_it_to_the_open_address() {
    let script = Script::new();
    fresh_chrome(&script);
    navigation(&script, "https://example.test/");
    let target = BrowserTarget {
        open: Some("https://example.test/".into()),
        ..fresh_mode()
    };

    let session = started(&script)
        .prove()
        .expect("Chrome")
        .drive(&target, Browser::default())
        .expect("drives");

    assert!(!script.methods().contains(&"Target.createTarget".to_owned()));
    assert_eq!(
        script.params_of("Target.attachToTarget"),
        [json!({"targetId": "BLANK", "flatten": true})]
    );
    assert_eq!(
        script.params_of("Page.navigate"),
        [json!({"url": "https://example.test/"})]
    );
    drop(session);
}

/// Without `--open`, the tab `--tab` names is attached to, and nothing is
/// opened or navigated.
#[test]
fn an_attached_browser_drives_the_tab_it_is_told_to() {
    let script = Script::new();
    chrome(&script);
    let target = BrowserTarget {
        tab: Some("signup".into()),
        ..attach_mode(false)
    };

    let session = attached(&script)
        .prove()
        .expect("Chrome")
        .drive(&target, Browser::default())
        .expect("drives");

    assert_eq!(
        script.params_of("Target.attachToTarget"),
        [json!({"targetId": "933B271DD0EC81D3402A478AE60B40E5", "flatten": true})]
    );
    assert_eq!(
        script.params_of("Page.navigate"),
        Vec::<serde_json::Value>::new()
    );
    assert_eq!(
        script.params_of("Target.createTarget"),
        Vec::<serde_json::Value>::new()
    );
    drop(session);
}

/// For a caller other than the owner, a tab that cannot be chosen is refused
/// with the tabs listed by site alone: no title or path of the owner's.
#[test]
fn a_tab_that_cannot_be_chosen_is_listed_by_site_alone_when_the_target_asks() {
    let script = Script::new();
    chrome(&script);
    let target = BrowserTarget {
        tab: Some("nowhere".into()),
        ..attach_mode(true)
    };

    let Err(error) = attached(&script)
        .prove()
        .expect("Chrome")
        .drive(&target, Browser::default())
    else {
        panic!("a tab that matches nothing was chosen");
    };

    let said = error.to_string();
    assert!(
        said.contains(site_of("http://127.0.0.1:52578/signup")),
        "{said}"
    );
    assert!(!said.contains("Sign up"), "{said}");
    assert!(!said.contains("/signup"), "{said}");
    assert_eq!(
        script.params_of("Target.attachToTarget"),
        Vec::<serde_json::Value>::new()
    );
}

/// The owner reading their own terminal is shown the titles and addresses.
#[test]
fn a_tab_that_cannot_be_chosen_is_listed_in_full_otherwise() {
    let script = Script::new();
    chrome(&script);
    let target = BrowserTarget {
        tab: Some("nowhere".into()),
        ..attach_mode(false)
    };

    let Err(error) = attached(&script)
        .prove()
        .expect("Chrome")
        .drive(&target, Browser::default())
    else {
        panic!("a tab that matches nothing was chosen");
    };

    assert!(error.to_string().contains("Sign up"), "{error}");
}

/// A browser this run started is reaped even when the run never got as far as
/// a tab.
#[test]
fn a_session_that_fails_to_attach_still_reaps_the_browser_it_started() {
    let script = Script::new();
    script
        .on("Browser.getVersion", recorded("version"))
        .on("Target.getTargets", recorded("targets"))
        .answer(
            "Target.attachToTarget",
            Answer::Error("No target with given id found"),
        );
    let target = BrowserTarget {
        tab: Some("signup".into()),
        ..fresh_mode()
    };

    let Err(error) = started(&script)
        .prove()
        .expect("Chrome")
        .drive(&target, Browser::default())
    else {
        panic!("a refused attach made a session");
    };

    assert!(
        error.to_string().contains("No target with given id found"),
        "{error}"
    );
    assert_eq!(script.order().last().map(String::as_str), Some("reaped"));
}

/// At its end, a fresh run asks its browser to close, then reaps it, and only
/// after that does the engine let go of its tab. Detaching first would cost a
/// round trip to a browser about to close.
#[test]
fn a_fresh_session_closes_its_browser_before_it_is_reaped() {
    let script = Script::new();
    fresh_chrome(&script);
    let session = started(&script)
        .prove()
        .expect("Chrome")
        .drive(&fresh_mode(), Browser::default())
        .expect("drives");
    script.clear_order();

    drop(session);

    assert_eq!(
        script.order(),
        [
            "sent Browser.close",
            "reaped",
            "sent Target.detachFromTarget"
        ]
    );
}

/// The owner's browser is only let go of.
#[test]
fn an_attached_session_closes_nothing() {
    let script = Script::new();
    chrome(&script);
    let target = BrowserTarget {
        tab: Some("signup".into()),
        ..attach_mode(false)
    };
    let session = attached(&script)
        .prove()
        .expect("Chrome")
        .drive(&target, Browser::default())
        .expect("drives");
    script.clear_order();

    drop(session);

    assert_eq!(script.order(), ["sent Target.detachFromTarget"]);
}

/// What the browser said about a command, and whether it refused it, reach
/// the pilot through the session.
#[test]
fn a_session_passes_on_what_a_command_did_and_that_it_was_refused() {
    let script = Script::new();
    chrome(&script);
    let target = BrowserTarget {
        tab: Some("signup".into()),
        ..attach_mode(false)
    };
    let mut session = attached(&script)
        .prove()
        .expect("Chrome")
        .drive(&target, Browser::default())
        .expect("drives");

    let performed = session
        .perform(&Command::Fill {
            at: Point { x: 1, y: 1 },
            node: NodeKey::new("not a key this browser gave"),
            text: "words".into(),
        })
        .expect("a refusal is not an error");

    assert_eq!(
        performed,
        Performed::Refused("the tap was not made: the row is not one this browser read".into())
    );
}

/// A session wraps a browser device, and answers for it.
#[test]
fn a_session_is_a_browser() {
    let script = Script::new();
    chrome(&script);
    let target = BrowserTarget {
        tab: Some("signup".into()),
        ..attach_mode(false)
    };
    let session = attached(&script)
        .prove()
        .expect("Chrome")
        .drive(&target, Browser::default())
        .expect("drives");

    assert_eq!(session.platform().name(), "Browser");
}

/// The run's header names the tab it drives.
#[test]
fn a_session_describes_the_tab_it_drives() {
    let script = Script::new();
    chrome(&script);
    // Asked again by the engine as it attaches, and once more for the header.
    script
        .on("Target.getTargets", recorded("targets"))
        .on("Target.getTargets", recorded("targets"));
    let target = BrowserTarget {
        tab: Some("signup".into()),
        ..attach_mode(false)
    };
    let mut session = attached(&script)
        .prove()
        .expect("Chrome")
        .drive(&target, Browser::default())
        .expect("drives");

    assert_eq!(
        session.describe_tab().as_deref(),
        Some("Sign up — http://127.0.0.1:52578/signup")
    );
}

/// With `--webauthn`, the tab driven gets the run's authenticator before
/// anything is read; without it, WebAuthn is never touched.
#[test]
fn a_run_holding_an_authenticator_adds_it_to_the_tab_it_drives() {
    let with = Script::new();
    chrome(&with);
    with.on("WebAuthn.enable", json!({}));
    with.on(
        "WebAuthn.addVirtualAuthenticator",
        json!({"authenticatorId": "A1"}),
    );
    let target = BrowserTarget {
        tab: Some("signup".into()),
        webauthn: true,
        ..attach_mode(false)
    };
    let session = attached(&with)
        .prove()
        .expect("Chrome")
        .drive(&target, Browser::default())
        .expect("drives");
    assert_eq!(with.params_of("WebAuthn.addVirtualAuthenticator").len(), 1);
    drop(session);

    let without = Script::new();
    chrome(&without);
    let target = BrowserTarget {
        tab: Some("signup".into()),
        ..attach_mode(false)
    };
    let session = attached(&without)
        .prove()
        .expect("Chrome")
        .drive(&target, Browser::default())
        .expect("drives");
    assert!(
        !without.methods().iter().any(|m| m.starts_with("WebAuthn.")),
        "{:?}",
        without.methods()
    );
    drop(session);
}
