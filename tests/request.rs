//! A run request written as a command line reads back as the same request.
//! Pure: nothing here starts a process.
//!
//! Two programs describe a run, a person at a shell and the MCP server, and
//! one reads it: `cli::parse`. The writer sits beside the reader, and this
//! is the law that keeps them agreeing: an option parsed but not written, or
//! written but not parsed, fails here.

use jev_pilot::cli::{
    BrowserFlags, BrowserMode, BrowserTarget, CliError, Invocation, RunRequest, parse,
};
use jev_pilot::judgment::Confidence;

fn confidence(value: f64) -> Confidence {
    Confidence::new(value).expect("a probability")
}

fn target(mode: BrowserMode) -> BrowserTarget {
    BrowserTarget {
        mode,
        tab: None,
        open: None,
        urls: Vec::new(),
        skip: Vec::new(),
        webauthn: false,
    }
}

/// Every field of a run, each set in at least one request, and each browser
/// mode with each of its own options.
fn requests() -> Vec<RunRequest> {
    let everything = RunRequest {
        device: Some("abc123".to_owned()),
        app: Some("com.example.wallet".into()),
        accept: vec![
            "A receipt is on screen".to_owned(),
            "The amount is 50".to_owned(),
        ],
        texts: vec![
            ("amount".into(), "50".into()),
            ("note".into(), "a=b".into()),
            ("password".into(), "secret:bank/password".into()),
        ],
        plan: vec!["Log in".to_owned(), "--then is a step too".to_owned()],
        avoid: vec!["P-001".to_owned(), "--avoid looks like a flag".to_owned()],
        keys: Some("246810".to_owned()),
        steps: 40,
        floor: confidence(0.35),
        desk: Some("/tmp/a desk".into()),
        ..RunRequest::new("send fifty pesos")
    };
    let attach = RunRequest {
        browser: Some(BrowserTarget {
            tab: Some("github.com".into()),
            urls: vec!["https://github.com/signup".into()],
            skip: vec!["Score".into(), "Level".into()],
            webauthn: true,
            ..target(BrowserMode::Attach {
                channel: "beta".into(),
                endpoint: Some("ws://127.0.0.1:9222/devtools/browser/x".into()),
                allow_wait: 40,
                sites_only: true,
            })
        }),
        ..RunRequest::new("Sign up for an account")
    };
    let attach_plainly = RunRequest {
        browser: Some(target(BrowserMode::Attach {
            channel: "stable".into(),
            endpoint: None,
            allow_wait: 120,
            sites_only: false,
        })),
        ..RunRequest::new("Star the repository")
    };
    let fresh = RunRequest {
        browser: Some(BrowserTarget {
            open: Some("https://example.test/signup".into()),
            urls: vec![
                "https://example.test/signup".into(),
                "https://example.test/terms".into(),
            ],
            webauthn: true,
            ..target(BrowserMode::Fresh {
                chrome: Some("/opt/cft/chrome".into()),
                headless: true,
            })
        }),
        floor: confidence(0.9),
        ..RunRequest::new("Sign up for an account")
    };
    let extension = RunRequest {
        browser: Some(BrowserTarget {
            open: Some("https://github.com/x/y".into()),
            urls: vec!["https://github.com/x/y".into()],
            ..target(BrowserMode::Extension { sites_only: true })
        }),
        ..RunRequest::new("Star the repository")
    };
    vec![
        RunRequest::new("open settings"),
        RunRequest::new("logout"),
        RunRequest::new("-v is not a flag here"),
        RunRequest::new("observe"),
        everything,
        attach,
        attach_plainly,
        fresh,
        extension,
    ]
}

#[test]
fn every_run_request_reads_back_as_itself() {
    for request in requests() {
        let line = request.to_args();
        assert_eq!(
            parse(line.clone()),
            Ok(Invocation::Run(request.clone())),
            "{line:?}"
        );
    }
}

/// What the parser accepts, the check accepts unchanged.
#[test]
fn a_request_the_command_line_accepts_passes_its_check() {
    for request in requests() {
        assert_eq!(request.clone().checked(), Ok(request));
    }
}

/// The looks another program starts read back as themselves too.
#[test]
fn every_look_reads_back_as_itself() {
    let looks = [
        Invocation::Observe {
            device: None,
            browser: None,
        },
        Invocation::Observe {
            device: Some("abc123".to_owned()),
            browser: None,
        },
        Invocation::Observe {
            device: None,
            browser: Some(BrowserTarget {
                tab: Some("7".into()),
                ..target(BrowserMode::Extension { sites_only: true })
            }),
        },
        Invocation::Devices { browser: None },
        Invocation::Devices {
            browser: Some(target(BrowserMode::Fresh {
                chrome: None,
                headless: true,
            })),
        },
        Invocation::Helper {
            device: None,
            install: false,
        },
        Invocation::Helper {
            device: Some("abc123".to_owned()),
            install: true,
        },
    ];
    for look in looks {
        let line = look.to_args().expect("a look has a command line");
        assert_eq!(parse(line.clone()), Ok(look.clone()), "{line:?}");
        assert_eq!(look.clone().checked(), Ok(look));
    }
}

/// Only what another program starts is written; the rest has no line.
#[test]
fn a_command_nothing_else_starts_has_no_line() {
    for command in [Invocation::Mcp, Invocation::Help, Invocation::Host] {
        assert_eq!(command.to_args(), None, "{command:?}");
    }
}

/// Words for a field go over as `field=words`, split at the first `=`, so a
/// field name holding one would be typed into the wrong field with the wrong
/// words. It is refused instead.
#[test]
fn a_field_name_holding_an_equals_sign_is_refused_not_split() {
    let request = RunRequest {
        texts: vec![("a=b".into(), "c".into())],
        ..RunRequest::new("sign in")
    };

    let refused = request.checked().expect_err("refused");

    assert_eq!(refused, CliError::EqualsInField("a=b".to_owned()));
    assert!(refused.to_string().contains("a=b"), "{refused}");
}

/// A request built by another program is refused in the parser's own words,
/// for anything the command line would refuse.
#[test]
fn a_request_the_command_line_would_refuse_is_refused_in_its_words() {
    let no_steps = RunRequest {
        steps: 0,
        ..RunRequest::new("open settings")
    };
    assert_eq!(
        no_steps.checked(),
        Err(CliError::BadValue {
            flag: "--steps",
            got: "0".to_owned()
        })
    );

    let bad_reference = RunRequest {
        keys: Some("secret:".to_owned()),
        ..RunRequest::new("enter the PIN")
    };
    assert_eq!(
        bad_reference.checked(),
        Err(CliError::BadSecret { flag: "--keys" })
    );

    let both = RunRequest {
        device: Some("abc123".to_owned()),
        browser: Some(target(BrowserMode::Fresh {
            chrome: None,
            headless: false,
        })),
        ..RunRequest::new("open the page")
    };
    assert!(
        matches!(
            both.checked(),
            Err(CliError::Conflict {
                flag: "--device",
                with: "--browser",
                ..
            })
        ),
        "a run drives one thing"
    );

    let unknown_channel = RunRequest {
        browser: Some(target(BrowserMode::Attach {
            channel: "nightly".into(),
            endpoint: None,
            allow_wait: 120,
            sites_only: false,
        })),
        ..RunRequest::new("open the page")
    };
    assert_eq!(
        unknown_channel.checked(),
        Err(CliError::BadValue {
            flag: "--channel",
            got: "nightly".to_owned()
        })
    );

    let both_tabs = RunRequest {
        browser: Some(BrowserTarget {
            tab: Some("7".into()),
            open: Some("https://example.test".into()),
            urls: vec!["https://example.test".into()],
            ..target(BrowserMode::Extension { sites_only: false })
        }),
        ..RunRequest::new("open the page")
    };
    assert!(matches!(
        both_tabs.checked(),
        Err(CliError::Conflict {
            flag: "--tab",
            with: "--open",
            ..
        })
    ));
}

/// A value its own line does not read back as is refused rather than started
/// as some other request: here, a browser whose addresses leave out the one it
/// opens, which the command line always adds.
#[test]
fn a_request_that_does_not_read_back_as_itself_is_refused() {
    let request = RunRequest {
        browser: Some(BrowserTarget {
            open: Some("https://example.test".into()),
            ..target(BrowserMode::Fresh {
                chrome: None,
                headless: true,
            })
        }),
        ..RunRequest::new("open the page")
    };

    assert_eq!(request.checked(), Err(CliError::Unwritable));
}

/// The browser flags, filled in by another program, are checked against each
/// other as the command line checks them.
#[test]
fn browser_flags_given_as_values_are_checked_as_flags_are() {
    let fresh = |set: BrowserFlags| BrowserFlags {
        mode: Some("fresh".to_owned()),
        ..set
    };
    assert_eq!(
        fresh(BrowserFlags {
            channel: Some("beta".to_owned()),
            ..BrowserFlags::default()
        })
        .target(),
        Err(CliError::NeedsMode {
            flag: "--channel",
            mode: "attach"
        })
    );
    assert_eq!(
        BrowserFlags {
            mode: Some("sideways".to_owned()),
            ..BrowserFlags::default()
        }
        .target(),
        Err(CliError::BadValue {
            flag: "--browser",
            got: "sideways".to_owned()
        })
    );
    assert_eq!(BrowserFlags::default().target(), Ok(None));

    let attach = BrowserFlags {
        mode: Some("attach".to_owned()),
        open: Some("https://example.test".to_owned()),
        urls: vec![
            "https://example.test".to_owned(),
            "https://example.test/more".to_owned(),
        ],
        ..BrowserFlags::default()
    }
    .target()
    .expect("a browser")
    .expect("asked for");
    assert_eq!(
        attach.mode,
        BrowserMode::Attach {
            channel: "stable".into(),
            endpoint: None,
            allow_wait: 120,
            sites_only: false
        },
        "the defaults the command line has"
    );
    assert_eq!(
        attach.urls,
        [
            "https://example.test".into(),
            "https://example.test/more".into()
        ] as [Box<str>; 2]
    );
}
