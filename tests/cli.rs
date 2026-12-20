//! Reading a command line. Pure: nothing here touches a device.

use jev_pilot::act::Operation;
use jev_pilot::cli::{
    BrowserMode, BrowserTarget, CliError, ExtensionCommand, Invocation, OwnerTabs, RunRequest,
    RunTabs, parse,
};

fn parsed(words: &[&str]) -> Invocation {
    parse(words.iter().map(|w| (*w).to_owned())).expect("a valid command line")
}

/// The common case is one argument: what you want done.
#[test]
fn a_goal_is_the_whole_command_line() {
    let Invocation::Run(RunRequest {
        goal,
        device,
        accept,
        ..
    }) = parsed(&["Open the Wi-Fi settings"])
    else {
        panic!("expected a run");
    };

    assert_eq!(&*goal, "Open the Wi-Fi settings");
    assert!(device.is_none(), "one attached device needs no naming");
    assert_eq!(accept, [] as [String; 0]);
}

/// A sentence alone is a run with every default: fifteen steps, a floor of
/// 0.6, and nothing else asked for.
#[test]
fn a_goal_alone_is_a_run_with_every_default() {
    assert_eq!(
        parsed(&["Open the Wi-Fi settings"]),
        Invocation::Run(RunRequest::new("Open the Wi-Fi settings")),
    );
    let request = RunRequest::new("Open the Wi-Fi settings");
    assert_eq!(request.steps, 15);
    assert!((request.floor.get() - 0.6).abs() < f64::EPSILON);
}

/// A goal is not optional: without one there is nothing to pursue, and
/// defaulting to something would drive a stranger's phone somewhere.
#[test]
fn a_run_without_a_goal_is_refused() {
    assert!(parse(Vec::new()).is_err());
    assert!(parse(["--device".to_owned(), "abc123".to_owned()]).is_err());
}

#[test]
fn a_device_and_acceptance_criteria_can_be_named() {
    let Invocation::Run(RunRequest {
        goal,
        device,
        accept,
        steps,
        floor,
        ..
    }) = parsed(&[
        "--device",
        "abc123",
        "--accept",
        "Wi-Fi is on",
        "--accept",
        "The network list is showing",
        "--steps",
        "20",
        "--floor",
        "0.75",
        "Turn Wi-Fi on",
    ])
    else {
        panic!("expected a run");
    };

    assert_eq!(&*goal, "Turn Wi-Fi on");
    assert_eq!(device.as_deref(), Some("abc123"));
    assert_eq!(accept, ["Wi-Fi is on", "The network list is showing"]);
    assert_eq!(steps, 20);
    assert!((floor.get() - 0.75).abs() < f64::EPSILON);
}

/// A floor outside 0..=1 is not a probability, and a step limit of zero would
/// end every run before it began.
#[test]
fn nonsense_limits_are_refused_rather_than_clamped() {
    assert!(parse(["--floor".to_owned(), "1.5".to_owned(), "go".to_owned()]).is_err());
    assert!(parse(["--floor".to_owned(), "high".to_owned(), "go".to_owned()]).is_err());
    assert!(parse(["--steps".to_owned(), "0".to_owned(), "go".to_owned()]).is_err());
}

/// A mistyped flag must not be swallowed as the goal: the run would then
/// pursue "--devce abc123" on whatever phone happened to be attached.
#[test]
fn an_unknown_flag_is_refused() {
    let error = parse(["--devce".to_owned(), "abc".to_owned(), "go".to_owned()]).unwrap_err();

    assert!(format!("{error}").contains("--devce"), "{error}");
}

#[test]
fn the_helper_is_managed_by_its_own_subcommand() {
    assert!(matches!(
        parsed(&["helper"]),
        Invocation::Helper { install: false, .. }
    ));
    assert!(matches!(
        parsed(&["helper", "install"]),
        Invocation::Helper { install: true, .. }
    ));
    assert!(matches!(
        parsed(&["helper", "install", "--device", "abc"]),
        Invocation::Helper {
            install: true,
            device: Some(_)
        }
    ));
}

#[test]
fn devices_and_help_are_their_own_subcommands() {
    assert!(matches!(
        parsed(&["devices"]),
        Invocation::Devices { browser: None }
    ));
    assert!(matches!(parsed(&["--help"]), Invocation::Help));
    assert!(matches!(parsed(&["-h"]), Invocation::Help));
}

/// A goal that looks like a flag is still a goal once `--` has ended the
/// options, which is the only way to pursue one starting with a dash.
#[test]
fn a_goal_can_follow_the_end_of_options() {
    let Invocation::Run(RunRequest { goal, .. }) = parsed(&["--", "--not-a-flag"]) else {
        panic!("expected a run");
    };
    assert_eq!(&*goal, "--not-a-flag");
}

/// Seeing what the loop believes is on screen had no route but provoking a
/// stall or leaving the tool for `uiautomator dump` — the slow reader the
/// helper exists to replace. It is the first thing wanted when a run behaves
/// oddly, and it costs no model call.
#[test]
fn the_catalog_can_be_looked_at_without_running_anything() {
    assert!(matches!(
        parsed(&["observe"]),
        Invocation::Observe {
            device: None,
            browser: None
        }
    ));
    assert!(matches!(
        parsed(&["observe", "--device", "abc123"]),
        Invocation::Observe {
            device: Some(_),
            browser: None
        }
    ));
}

/// Looking is not driving: it takes no goal and refuses one, so a mistyped
/// command cannot quietly start acting on a phone.
#[test]
fn looking_at_a_screen_takes_no_goal() {
    assert!(parse(["observe".to_owned(), "Turn Wi-Fi on".to_owned()]).is_err());
}

/// `--floor` lowers what an ordinary gesture needs, because a run driving a
/// busy screen is asked about every second tap otherwise. It must not lower
/// what it takes to *end* the run: a verdict of "this cannot be done" is
/// final, and a run that gives up on a 0.41 guess has answered the question
/// wrongly rather than cheaply. Observed on a launcher, at step one.
#[test]
fn a_lowered_floor_does_not_let_a_run_quit_on_a_guess() {
    let Invocation::Run(request) = parse([
        "--floor".to_owned(),
        "0.2".to_owned(),
        "transfer some money".to_owned(),
    ])
    .expect("parses") else {
        panic!("a goal is a run");
    };
    let floors = request.floors();

    assert!((floors.for_operation(Operation::Tap).get() - 0.2).abs() < f64::EPSILON);
    assert!(
        floors.for_operation(Operation::Blocked).get() >= 0.6,
        "ending the run keeps its own floor",
    );
    assert!(
        floors.for_operation(Operation::Home).get() >= 0.6,
        "leaving the app keeps its own floor",
    );
}

/// Raising the floor raises all of them: asking for more care means more care
/// everywhere, never less of it somewhere.
#[test]
fn a_raised_floor_raises_the_costly_actions_too() {
    let Invocation::Run(request) = parse([
        "--floor".to_owned(),
        "0.9".to_owned(),
        "transfer some money".to_owned(),
    ])
    .expect("parses") else {
        panic!("a goal is a run");
    };
    let floors = request.floors();

    assert!((floors.for_operation(Operation::Blocked).get() - 0.9).abs() < f64::EPSILON);
    assert!((floors.for_operation(Operation::Tap).get() - 0.9).abs() < f64::EPSILON);
}

/// Naming the app a goal is about. A launcher is not a reliable way to reach
/// one — the icon may be in a folder, in the drawer, or on a page that is not
/// showing — and no amount of judgement fixes a screen that does not contain
/// the thing being looked for.
#[test]
fn the_app_a_goal_is_about_can_be_named_on_the_command_line() {
    let Invocation::Run(RunRequest { app, .. }) =
        parsed(&["--app", "com.example.wallet", "Transfer fifty pesos"])
    else {
        panic!("a goal is a run");
    };

    assert_eq!(app.as_deref(), Some("com.example.wallet"));
}

/// Omitting it is the ordinary case: a run started on the app it is about
/// takes the app from the screen in front of it.
#[test]
fn naming_the_app_is_optional() {
    let Invocation::Run(RunRequest { app, .. }) = parsed(&["Transfer fifty pesos"]) else {
        panic!("a goal is a run");
    };

    assert_eq!(app, None);
}

/// Text to be typed, supplied up front. A System One model selects and does
/// not write, so the words for a field come from outside the loop — and when
/// that is a person at a terminal, a scripted run cannot finish unattended.
#[test]
fn text_for_a_field_can_be_supplied_on_the_command_line() {
    let Invocation::Run(RunRequest { texts, .. }) = parsed(&[
        "--text",
        "Password=hunter2",
        "--text",
        "Account Number=0150002954",
        "Transfer fifty pesos",
    ]) else {
        panic!("a goal is a run");
    };

    assert_eq!(
        texts,
        [
            ("Password".into(), "hunter2".into()),
            ("Account Number".into(), "0150002954".into()),
        ],
    );
}

/// The value may hold an `=`, so only the first one separates.
#[test]
fn only_the_first_equals_separates_a_field_from_its_text() {
    let Invocation::Run(RunRequest { texts, .. }) =
        parsed(&["--text", "Formula=a=b", "fill it in"])
    else {
        panic!("a goal is a run");
    };

    assert_eq!(texts, [("Formula".into(), "a=b".into())]);
}

/// Without one, there is no field to attach the text to.
#[test]
fn text_without_a_field_is_rejected() {
    assert!(parse(["--text".to_owned(), "hunter2".to_owned(), "go".to_owned()]).is_err());
}

/// The goal's steps, in order, each its own flag, and the keys to press on a
/// keypad as one string.
#[test]
fn steps_and_keys_can_be_given_on_the_command_line() {
    let Invocation::Run(RunRequest { plan, keys, .. }) = parsed(&[
        "--then",
        "Log in",
        "--then",
        "Open Transfer",
        "--keys",
        "246810",
        "Transfer fifty pesos",
    ]) else {
        panic!("a goal is a run");
    };

    assert_eq!(plan, ["Log in", "Open Transfer"]);
    assert_eq!(keys.as_deref(), Some("246810"));
}

/// The MCP server is a subcommand of the one program rather than a second
/// program beside it, so there is one file to install and nothing to find.
#[test]
fn the_mcp_server_is_a_subcommand() {
    assert_eq!(parsed(&["mcp"]), Invocation::Mcp);
    assert!(parse(["mcp".to_owned(), "--device".to_owned(), "x".to_owned()]).is_err());
}

/// Which version is installed is the first thing asked before updating.
#[test]
fn the_version_can_be_asked_for() {
    for words in [&["--version"][..], &["-V"], &["version"]] {
        assert_eq!(parsed(words), Invocation::Version, "{words:?}");
    }
}

/// Updating is a command of its own.
#[test]
fn updating_is_a_subcommand() {
    assert_eq!(parsed(&["update"]), Invocation::Update);
    assert!(parse(["update".to_owned(), "now".to_owned()]).is_err());
}

/// A goal is a sentence. A single word that is not a command is a typo for
/// one, and taking it as a goal drives whatever phone is attached: `jev-pilot
/// versoin` would start tapping. A one-word goal meant as one goes after `--`.
#[test]
fn a_single_word_that_is_not_a_command_is_refused_not_pursued() {
    assert!(matches!(
        parse(["versoin".to_owned()]),
        Err(jev_pilot::cli::CliError::NotACommand(word)) if word == "versoin"
    ));

    let Invocation::Run(RunRequest { goal, .. }) = parsed(&["--", "logout"]) else {
        panic!("a goal after -- is a goal");
    };
    assert_eq!(&*goal, "logout");

    let Invocation::Run(RunRequest { goal, .. }) = parsed(&["open settings"]) else {
        panic!("a sentence is a goal");
    };
    assert_eq!(&*goal, "open settings");
}

// --- the browser ---

fn browser_of(invocation: Invocation) -> Option<BrowserTarget> {
    match invocation {
        Invocation::Run(RunRequest { browser, .. })
        | Invocation::Observe { browser, .. }
        | Invocation::Devices { browser } => browser,
        other => panic!("no browser on {other:?}"),
    }
}

fn refused(words: &[&str]) -> CliError {
    parse(words.iter().map(|w| (*w).to_owned())).expect_err("refused")
}

#[test]
fn a_run_without_browser_flags_drives_a_phone_as_before() {
    assert_eq!(browser_of(parsed(&["Turn Wi-Fi on"])), None);
}

/// Attach mode defaults to the stable channel and a two-minute wait for the
/// owner to click Allow.
#[test]
fn attach_mode_takes_its_channel_endpoint_and_wait() {
    assert_eq!(
        browser_of(parsed(&[
            "--browser",
            "attach",
            "--tab",
            "github.com",
            "Star the repository"
        ])),
        Some(BrowserTarget {
            skip: Vec::new(),
            webauthn: false,
            mode: BrowserMode::Attach {
                channel: "stable".into(),
                endpoint: None,
                allow_wait: 120,
                sites_only: false,
            },
            tab: Some("github.com".into()),
            open: None,
            urls: Vec::new(),
        })
    );
    assert_eq!(
        browser_of(parsed(&[
            "--browser",
            "attach",
            "--channel",
            "canary",
            "--endpoint",
            "ws://127.0.0.1:9222/devtools/browser/x",
            "--allow-wait",
            "40",
            "Star the repository",
        ])),
        Some(BrowserTarget {
            skip: Vec::new(),
            webauthn: false,
            mode: BrowserMode::Attach {
                channel: "canary".into(),
                endpoint: Some("ws://127.0.0.1:9222/devtools/browser/x".into()),
                allow_wait: 40,
                sites_only: false,
            },
            tab: None,
            open: None,
            urls: Vec::new(),
        })
    );
}

/// The `--open` address is always one `navigate` may go to.
#[test]
fn fresh_mode_takes_its_binary_headless_and_addresses() {
    assert_eq!(
        browser_of(parsed(&[
            "--browser",
            "fresh",
            "--chrome",
            "/opt/cft/chrome",
            "--headless",
            "--open",
            "https://example.test/signup",
            "--url",
            "https://example.test/terms",
            "Sign up for an account",
        ])),
        Some(BrowserTarget {
            skip: Vec::new(),
            webauthn: false,
            mode: BrowserMode::Fresh {
                chrome: Some("/opt/cft/chrome".into()),
                headless: true,
            },
            tab: None,
            open: Some("https://example.test/signup".into()),
            urls: vec![
                "https://example.test/signup".into(),
                "https://example.test/terms".into()
            ],
        })
    );
}

#[test]
fn observe_and_devices_take_the_browser_flags_too() {
    let fresh = Some(BrowserTarget {
        skip: Vec::new(),
        webauthn: false,
        mode: BrowserMode::Fresh {
            chrome: None,
            headless: true,
        },
        tab: None,
        open: Some("https://example.test/".into()),
        urls: vec!["https://example.test/".into()],
    });
    assert_eq!(
        browser_of(parsed(&[
            "observe",
            "--browser",
            "fresh",
            "--headless",
            "--open",
            "https://example.test/"
        ])),
        fresh
    );
    assert!(matches!(
        browser_of(parsed(&["devices", "--browser", "attach"])),
        Some(BrowserTarget {
            mode: BrowserMode::Attach { .. },
            ..
        })
    ));
}

#[test]
fn conflicting_browser_flags_are_refused() {
    for words in [
        &["--browser", "fresh", "--device", "abc123", "Open the page"][..],
        &[
            "--browser",
            "fresh",
            "--app",
            "com.example",
            "Open the page",
        ],
        &[
            "--browser",
            "attach",
            "--tab",
            "x",
            "--open",
            "https://example.test/",
            "Open the page",
        ],
        &["observe", "--browser", "fresh", "--device", "abc123"],
        &["--browser", "fresh", "--channel", "beta", "Open the page"],
        &[
            "--browser",
            "fresh",
            "--endpoint",
            "ws://127.0.0.1:1/devtools/browser/x",
            "Open the page",
        ],
        &["--browser", "fresh", "--allow-wait", "40", "Open the page"],
        &[
            "--browser",
            "attach",
            "--chrome",
            "/opt/chrome",
            "Open the page",
        ],
        &["--browser", "attach", "--headless", "Open the page"],
    ] {
        let error = parse(words.iter().map(|w| (*w).to_owned()));
        assert!(error.is_err(), "{words:?} is refused");
    }
    let message = refused(&[
        "--browser",
        "fresh",
        "--app",
        "com.example",
        "Open the page",
    ])
    .to_string();
    assert!(
        message.contains("--url") || message.contains("--open"),
        "says what to use instead: {message}"
    );
}

/// A browser flag without `--browser` is a mistake, not a phone run.
#[test]
fn browser_flags_need_a_browser() {
    for words in [
        &["--tab", "x", "Open the page"][..],
        &["--open", "https://example.test/", "Open the page"],
        &["--url", "https://example.test/", "Open the page"],
        &["--headless", "Open the page"],
        &["observe", "--channel", "beta"],
    ] {
        assert!(
            parse(words.iter().map(|w| (*w).to_owned())).is_err(),
            "{words:?} is refused"
        );
    }
}

#[test]
fn bad_browser_values_are_refused() {
    for words in [
        &["--browser", "chrome", "Open the page"][..],
        &[
            "--browser",
            "attach",
            "--channel",
            "nightly",
            "Open the page",
        ],
        &[
            "--browser",
            "attach",
            "--allow-wait",
            "soon",
            "Open the page",
        ],
        &[
            "--browser",
            "attach",
            "--endpoint",
            "http://127.0.0.1:9222",
            "Open the page",
        ],
    ] {
        assert!(
            matches!(
                parse(words.iter().map(|w| (*w).to_owned())),
                Err(CliError::BadValue { .. } | CliError::ForeignEndpoint(_))
            ),
            "{words:?} is refused"
        );
    }
}

/// The endpoint is a browser on this machine. One anywhere else would carry
/// the page, and whatever is typed into it, across a network unencrypted.
#[test]
fn an_endpoint_must_be_a_local_websocket() {
    for endpoint in [
        "ws://127.0.0.1:9222/devtools/browser/x",
        "ws://localhost:9222/devtools/browser/x",
        "ws://[::1]:9222/devtools/browser/x",
    ] {
        assert!(
            parse(
                [
                    "--browser",
                    "attach",
                    "--endpoint",
                    endpoint,
                    "Open the page"
                ]
                .map(str::to_owned)
            )
            .is_ok(),
            "{endpoint} is local"
        );
    }
    for endpoint in [
        "ws://192.168.1.20:9222/devtools/browser/x",
        "ws://example.test:9222/devtools/browser/x",
        "ws://127.0.0.1.example.test:9222/devtools/browser/x",
        "wss://127.0.0.1:9222/devtools/browser/x",
    ] {
        assert!(
            matches!(
                parse(
                    [
                        "--browser",
                        "attach",
                        "--endpoint",
                        endpoint,
                        "Open the page"
                    ]
                    .map(str::to_owned)
                ),
                Err(CliError::ForeignEndpoint(_))
            ),
            "{endpoint} is refused"
        );
    }
}

/// `--sites-only` asks for the owner's tabs by site alone, for a caller that
/// is not the owner. It means something only for the owner's own Chrome.
#[test]
fn sites_only_belongs_to_attach_mode() {
    assert!(matches!(
        browser_of(parsed(&["devices", "--browser", "attach", "--sites-only"])),
        Some(BrowserTarget {
            mode: BrowserMode::Attach {
                sites_only: true,
                ..
            },
            ..
        })
    ));
    assert!(matches!(
        browser_of(parsed(&["devices", "--browser", "attach"])),
        Some(BrowserTarget {
            mode: BrowserMode::Attach {
                sites_only: false,
                ..
            },
            ..
        })
    ));
    let refused = |words: &[&str]| parse(words.iter().map(|w| (*w).to_owned())).is_err();
    assert!(refused(&["devices", "--browser", "fresh", "--sites-only"]));
    assert!(refused(&["devices", "--sites-only"]));
}

// --- the extension ---

#[test]
fn extension_mode_drives_the_owners_chrome_through_the_extension() {
    let target = browser_of(parsed(&[
        "--browser",
        "extension",
        "--open",
        "https://example.test/",
        "Open the page",
    ]))
    .expect("a browser target");
    assert_eq!(target.mode, BrowserMode::Extension { sites_only: false });
    assert_eq!(target.open.as_deref(), Some("https://example.test/"));
    assert_eq!(
        browser_of(parsed(&["observe", "--browser", "extension", "--tab", "7"]))
            .map(|t| (t.mode, t.tab)),
        Some((
            BrowserMode::Extension { sites_only: false },
            Some("7".into())
        ))
    );
    assert_eq!(
        browser_of(parsed(&[
            "devices",
            "--browser",
            "extension",
            "--sites-only"
        ]))
        .map(|t| t.mode),
        Some(BrowserMode::Extension { sites_only: true })
    );
}

/// The attach and fresh flags are refused in extension mode, naming the mode
/// they belong to.
#[test]
fn attach_and_fresh_flags_are_refused_in_extension_mode() {
    for (flag, value, mode) in [
        ("--channel", Some("beta"), "attach"),
        (
            "--endpoint",
            Some("ws://127.0.0.1:1/devtools/browser/x"),
            "attach",
        ),
        ("--allow-wait", Some("40"), "attach"),
        ("--chrome", Some("/opt/chrome"), "fresh"),
        ("--headless", None, "fresh"),
    ] {
        let mut words = vec!["--browser", "extension", flag];
        words.extend(value);
        words.push("Open the page");
        let error = refused(&words);
        assert_eq!(error, CliError::NeedsMode { flag, mode }, "{words:?}");
        assert_eq!(error.to_string(), format!("{flag} needs --browser {mode}"));
    }
}

fn extension(words: &[&str]) -> ExtensionCommand {
    let mut all = vec!["extension"];
    all.extend_from_slice(words);
    match parsed(&all) {
        Invocation::Extension(command) => command,
        other => panic!("not an extension command: {other:?}"),
    }
}

#[test]
fn the_extension_subcommand_installs_reports_and_removes() {
    assert_eq!(extension(&["install"]), ExtensionCommand::Install);
    // There is one install, the owner's own.
    assert!(
        parse(["extension", "install", "--dev"].map(str::to_owned)).is_err(),
        "no --dev"
    );
    assert_eq!(extension(&["status"]), ExtensionCommand::Status);
    assert_eq!(extension(&["uninstall"]), ExtensionCommand::Uninstall);
    assert_eq!(extension(&["log"]), ExtensionCommand::Log);
}

#[test]
fn the_extension_policy_is_edited_from_the_command_line() {
    assert_eq!(
        extension(&["policy", "sites", "add", "https://example.test"]),
        ExtensionCommand::Sites {
            add: true,
            origin: "https://example.test".into()
        }
    );
    assert_eq!(
        extension(&["policy", "sites", "remove", "https://*.example.test"]),
        ExtensionCommand::Sites {
            add: false,
            origin: "https://*.example.test".into()
        }
    );
    assert_eq!(
        extension(&["policy", "sites", "add", "HTTP://LocalHost:8080"]),
        ExtensionCommand::Sites {
            add: true,
            origin: "http://localhost:8080".into()
        }
    );
    assert_eq!(
        extension(&["policy", "owner-tabs", "group"]),
        ExtensionCommand::OwnerTabs(OwnerTabs::Group)
    );
    assert_eq!(
        extension(&["policy", "owner-tabs", "never"]),
        ExtensionCommand::OwnerTabs(OwnerTabs::Never)
    );
    assert_eq!(
        extension(&["policy", "run-tabs", "keep"]),
        ExtensionCommand::RunTabs(RunTabs::Keep)
    );
    assert_eq!(
        extension(&["policy", "run-tabs", "close"]),
        ExtensionCommand::RunTabs(RunTabs::Close)
    );
}

#[test]
fn a_bad_extension_command_is_refused() {
    for words in [
        &["extension"][..],
        &["extension", "launch"],
        &["extension", "install", "--now"],
        &["extension", "status", "extra"],
        &["extension", "policy"],
        &["extension", "policy", "sites", "add"],
        &[
            "extension",
            "policy",
            "sites",
            "toggle",
            "https://example.test",
        ],
        &["extension", "policy", "owner-tabs", "always"],
        &["extension", "policy", "run-tabs", "all"],
    ] {
        assert!(
            parse(words.iter().map(|w| (*w).to_owned())).is_err(),
            "{words:?} is refused"
        );
    }
}

/// A site is an origin: a scheme of http or https, a host, and perhaps a
/// port. A `*.` before the host takes its subdomains too. Anything else, a
/// path or a pattern elsewhere, is refused rather than guessed at.
#[test]
fn a_site_must_be_an_origin() {
    for origin in [
        "example.test",
        "ftp://example.test",
        "https://example.test/path",
        "https://",
        "https://exa*mple.test",
        "https://*.",
        "https://example.test:port",
        "chrome://settings",
        "https://user@example.test",
    ] {
        assert!(
            matches!(
                parse(["extension", "policy", "sites", "add", origin].map(str::to_owned)),
                Err(CliError::BadValue { flag: "sites", .. })
            ),
            "{origin} is refused"
        );
    }
}

/// Chrome starts the host with the extension's origin as its first argument
/// (and, on Windows, a `--parent-window` after it).
#[cfg(feature = "browser")]
#[test]
fn chrome_starts_the_host_with_the_extensions_origin() {
    let origin = format!(
        "chrome-extension://{}/",
        jev_pilot::browser::bridge::EXTENSION_ID
    );
    assert_eq!(parsed(&[&origin]), Invocation::Host);
    assert_eq!(parsed(&[&origin, "--parent-window=0"]), Invocation::Host);
    for extra in [
        &[&origin[..], "--parent-window=0", "--parent-window=1"][..],
        &[&origin[..], "--something"],
        &[&origin[..], "Open the page"],
    ] {
        assert!(
            parse(extra.iter().map(|w| (*w).to_owned())).is_err(),
            "{extra:?}"
        );
    }
    let other = "chrome-extension://abcdefghijklmnopabcdefghijklmnop/";
    assert_eq!(refused(&[other]), CliError::ForeignOrigin(other.to_owned()));
    assert_eq!(
        refused(&[other]).to_string(),
        format!("jev-pilot serves only its own extension, not {other}")
    );
}

/// Ctrl-C in a run on the owner's Chrome lets go of it and closes nothing,
/// and says so.
#[test]
fn ctrl_c_on_the_owners_chrome_says_it_let_go() {
    assert_eq!(
        jev_pilot::cli::LET_GO,
        "interrupted: let go of Chrome, and closed nothing"
    );
}

/// `--skip-row` is a browser flag: kept in order, and refused without one.
#[test]
fn skip_row_is_a_browser_flag() {
    let target = browser_of(parsed(&[
        "--browser",
        "fresh",
        "--skip-row",
        "The Wiki Game",
        "--skip-row",
        "Log in",
        "Reach the target",
    ]))
    .expect("a browser target");
    assert_eq!(
        target.skip,
        vec!["The Wiki Game".into(), "Log in".into()] as Vec<Box<str>>
    );
    assert!(
        jev_pilot::cli::parse([
            "--skip-row".to_owned(),
            "x".to_owned(),
            "Do the thing".to_owned()
        ])
        .is_err()
    );
}

/// `--webauthn` gives a run's tab a virtual authenticator of its own, so a
/// passkey prompt is answered. Only over DevTools (attach and fresh): through
/// the extension the tab is the owner's own Chrome, whose passkeys are real.
#[test]
fn webauthn_is_a_browser_flag_for_attach_and_fresh() {
    let fresh = browser_of(parsed(&[
        "--browser",
        "fresh",
        "--headless",
        "--webauthn",
        "Sign up with a passkey",
    ]))
    .expect("a browser target");
    assert!(fresh.webauthn);
    let attach = browser_of(parsed(&[
        "--browser",
        "attach",
        "--webauthn",
        "Sign in with a passkey",
    ]))
    .expect("a browser target");
    assert!(attach.webauthn);
    let plain = browser_of(parsed(&["--browser", "attach", "Sign in"])).expect("a browser target");
    assert!(!plain.webauthn);

    let refused = |words: &[&str]| parse(words.iter().map(|w| (*w).to_owned())).is_err();
    assert!(refused(&["--webauthn", "Sign in"]), "needs a browser");
    assert!(
        refused(&["--browser", "extension", "--webauthn", "Sign in"]),
        "not through the extension"
    );
}

// ---------------------------------------------------------------- secrets

use jev_pilot::cli::SecretCommand;
use jev_pilot::secret::Name;

fn named(raw: &str) -> Name {
    Name::new(raw).expect("a valid name")
}

/// A value is never an argument: it would sit in the shell's history and in
/// every process listing.
#[test]
fn a_secret_is_set_by_name_alone() {
    assert_eq!(
        parsed(&["secret", "set", "dbp/ana/bank-password"]),
        Invocation::Secret(SecretCommand::Set {
            name: named("dbp/ana/bank-password")
        })
    );
    assert!(parse(["secret", "set", "dbp/a/pw", "hunter2"].map(str::to_owned)).is_err());
    assert!(parse(["secret", "set"].map(str::to_owned)).is_err());
    assert!(parse(["secret", "set", "Not Valid"].map(str::to_owned)).is_err());
}

#[test]
fn secrets_are_removed_and_listed_by_name() {
    assert_eq!(
        parsed(&["secret", "rm", "dbp/a/pw"]),
        Invocation::Secret(SecretCommand::Remove {
            name: named("dbp/a/pw")
        })
    );
    assert_eq!(
        parsed(&["secret", "ls"]),
        Invocation::Secret(SecretCommand::List {
            prefix: String::new()
        })
    );
    assert_eq!(
        parsed(&["secret", "ls", "dbp/"]),
        Invocation::Secret(SecretCommand::List {
            prefix: "dbp/".into()
        })
    );
}

#[test]
fn a_provider_is_a_command_after_two_dashes() {
    assert_eq!(
        parsed(&[
            "secret",
            "provider",
            "set",
            "dbp/a/sms-code",
            "--",
            "/usr/bin/node",
            "/x.js",
            "--sms"
        ]),
        Invocation::Secret(SecretCommand::ProviderSet {
            name: named("dbp/a/sms-code"),
            command: vec!["/usr/bin/node".into(), "/x.js".into(), "--sms".into()],
        })
    );
    assert!(
        parse(
            [
                "secret",
                "provider",
                "set",
                "dbp/a/sms-code",
                "/usr/bin/node"
            ]
            .map(str::to_owned)
        )
        .is_err()
    );
    assert!(
        parse(["secret", "provider", "set", "dbp/a/sms-code", "--"].map(str::to_owned)).is_err()
    );
    assert_eq!(
        parsed(&["secret", "provider", "rm", "dbp/a/sms-code"]),
        Invocation::Secret(SecretCommand::ProviderRemove {
            name: named("dbp/a/sms-code")
        })
    );
    assert_eq!(
        parsed(&["secret", "provider", "ls", "dbp/"]),
        Invocation::Secret(SecretCommand::ProviderList {
            prefix: "dbp/".into()
        })
    );
}

/// A reference to a name that cannot exist is caught before a device is
/// touched, rather than typed as words.
#[test]
fn a_badly_formed_reference_is_refused_on_the_command_line() {
    assert!(
        parse(["--text", "password=secret:Bad Name", "log in now"].map(str::to_owned)).is_err()
    );
    assert!(parse(["--keys", "secret:", "enter the pin"].map(str::to_owned)).is_err());
    assert!(parse(["--text", "password=secret:dbp/a/pw", "log in now"].map(str::to_owned)).is_ok());
    assert!(parse(["--text", "note=secret::plain", "log in now"].map(str::to_owned)).is_ok());
}

/// Another tool finds out whether this copy has secrets by reading --help,
/// because an older copy would take `secret ls` for a goal.
#[test]
fn the_usage_names_the_secret_commands() {
    assert!(jev_pilot::cli::USAGE.contains("jev-pilot secret set"));
    assert!(jev_pilot::cli::USAGE.contains("secret:"));
}

/// A value chosen by the tool goes straight into the store; nobody sees it.
#[test]
fn a_secret_can_be_generated_as_digits_or_a_password() {
    use jev_pilot::secret::Shape;
    assert_eq!(
        parsed(&["secret", "generate", "dbp/a/pin", "--digits", "6"]),
        Invocation::Secret(SecretCommand::Generate {
            name: named("dbp/a/pin"),
            shape: Shape::Digits(6),
            replace: false,
        })
    );
    assert_eq!(
        parsed(&[
            "secret",
            "generate",
            "dbp/a/app-password",
            "--length",
            "20",
            "--replace"
        ]),
        Invocation::Secret(SecretCommand::Generate {
            name: named("dbp/a/app-password"),
            shape: Shape::Length(20),
            replace: true,
        })
    );
    assert_eq!(
        parsed(&["secret", "generate", "dbp/a/app-password"]),
        Invocation::Secret(SecretCommand::Generate {
            name: named("dbp/a/app-password"),
            shape: Shape::Length(jev_pilot::secret::DEFAULT_LENGTH),
            replace: false,
        })
    );
    for bad in [
        &[
            "secret",
            "generate",
            "dbp/a/pin",
            "--digits",
            "6",
            "--length",
            "9",
        ][..],
        &["secret", "generate", "dbp/a/pin", "--digits", "six"],
        &["secret", "generate", "dbp/a/pin", "--digits"],
        &["secret", "generate"],
    ] {
        assert!(
            parse(bad.iter().map(|w| (*w).to_owned())).is_err(),
            "{bad:?}"
        );
    }
    assert!(jev_pilot::cli::USAGE.contains("jev-pilot secret generate"));
}

/// The classes an app's rules ask for are said on the same line, so the value
/// never passes through anything else.
#[test]
fn a_generated_password_can_be_given_an_apps_rules() {
    use jev_pilot::secret::{Rules, Shape, Symbols};
    assert_eq!(
        parsed(&[
            "secret",
            "generate",
            "dbp/a/app-password",
            "--min-upper",
            "2",
            "--min-lower",
            "3",
            "--length",
            "12",
            "--min-digits",
            "4",
            "--min-special",
            "1",
            "--special",
            "-#$%&*+_@!?",
        ]),
        Invocation::Secret(SecretCommand::Generate {
            name: named("dbp/a/app-password"),
            shape: Shape::Ruled(Rules {
                length: 12,
                upper: 2,
                lower: 3,
                digits: 4,
                special: 1,
                symbols: Symbols::new("-#$%&*+_@!?").expect("symbols"),
            }),
            replace: false,
        })
    );
    assert_eq!(
        parsed(&[
            "secret",
            "generate",
            "dbp/a/app-password",
            "--min-digits",
            "2"
        ]),
        Invocation::Secret(SecretCommand::Generate {
            name: named("dbp/a/app-password"),
            shape: Shape::Ruled(Rules {
                digits: 2,
                ..Rules::default()
            }),
            replace: false,
        }),
        "what is not said is as it is without rules"
    );
    for bad in [
        &["--digits", "6", "--min-upper", "2"][..],
        &["--min-upper", "2", "--digits", "6"],
        &["--digits", "6", "--special", "#"],
        &["--min-upper", "two"],
        &["--min-upper"],
        &["--special", "abc"],
        &["--special"],
        &["--length", "12", "--length", "14"],
    ] {
        let line = ["secret", "generate", "dbp/a/pin"].iter().chain(bad);
        assert!(parse(line.map(|w| (*w).to_owned())).is_err(), "{bad:?}");
    }
    for flag in [
        "--min-upper",
        "--min-lower",
        "--min-digits",
        "--min-special",
        "--special",
    ] {
        assert!(jev_pilot::cli::USAGE.contains(flag), "{flag}");
    }
}

const SIMULATOR: &str = "B6FC2060-014A-44B3-BC4F-F119F7539526";

/// An iPhone handed to adb fails with words about adb, which send whoever
/// reads them looking for a cable. Its id has a shape no Android serial has, so
/// the answer can be the plain one.
#[test]
fn a_physical_iphone_is_told_it_is_not_supported_yet() {
    for id in [
        "00008140-001A2B3C4D5E601C",
        "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678",
    ] {
        for line in [
            &["--device", id, "Open the Storage screen"][..],
            &["observe", "--device", id],
            &["helper", "--device", id],
        ] {
            let error = parse(line.iter().map(|w| (*w).to_owned())).expect_err(id);
            let said = error.to_string();
            assert!(
                said.contains("a physical iPhone or iPad is not supported yet"),
                "{line:?}: {said}"
            );
            assert!(said.contains(id), "{said}");
        }
    }
}

#[test]
fn a_simulator_is_a_device() {
    for id in [SIMULATOR, &SIMULATOR.to_lowercase()] {
        assert!(jev_pilot::cli::is_simulator_id(id));
        assert!(parse(["observe", "--device", id].map(ToOwned::to_owned)).is_ok());
        assert!(parse(["--device", id, "Sign in"].map(ToOwned::to_owned)).is_ok());
    }
    assert!(!jev_pilot::cli::is_simulator_id("emulator-5554"));
}

/// The helper is an Android app. A Simulator needs nothing installed first.
#[test]
fn a_simulator_has_no_helper_to_install() {
    let error = parse(["helper", "install", "--device", SIMULATOR].map(ToOwned::to_owned))
        .expect_err("there is none");

    assert!(error.to_string().contains("Android"), "{error}");
}

/// What adb calls its devices stays a device: a USB serial, an emulator, an
/// address, and a phone paired over Wi-Fi.
#[test]
fn an_android_serial_is_never_taken_for_an_ios_id() {
    for serial in [
        "39021FDJH0026X",
        "emulator-5554",
        "192.168.1.20:5555",
        "adb-39021FDJH0026X-aBcDeF._adb-tls-connect._tcp",
        "0123456789ABCDEF",
        "a1b2c3d4",
    ] {
        assert!(
            parse(["observe", "--device", serial].map(ToOwned::to_owned)).is_ok(),
            "{serial}"
        );
    }
}
