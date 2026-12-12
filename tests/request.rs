//! A run described by the MCP server reads back, through the command line,
//! as the run it described. Pure: nothing here starts a process.
#![cfg(feature = "mcp")]

use jev_pilot::cli::{BrowserMode, Invocation, RunRequest, parse};
use serde_json::{Value, json};

/// Every field a `start_run` call can carry, each in at least one request,
/// and each browser mode.
fn requests() -> Vec<Value> {
    vec![
        json!({"goal": "open settings"}),
        json!({"goal": "logout"}),
        json!({"goal": "-v is not a flag here"}),
        json!({
            "goal": "send fifty pesos",
            "device": "abc123",
            "app": "com.example.wallet",
            "accept": ["A receipt is on screen", "The amount is 50"],
            "text": {"amount": "50", "note": "a=b", "password": "secret:bank/password"},
            "plan": ["Log in", "Open Transfer"],
            "keys": "246810",
            "steps": 40,
            "floor": 0.35,
        }),
        json!({
            "goal": "Sign up for an account",
            "browser": {"mode": "attach", "tab": "github.com", "channel": "beta",
                "endpoint": "ws://127.0.0.1:9222/devtools/browser/x"},
            "urls": ["https://github.com/signup", "https://github.com/login"],
        }),
        json!({
            "goal": "Sign up for an account",
            "browser": {"mode": "fresh", "open": "https://example.test/signup",
                "chrome": "/opt/cft/chrome", "headless": true},
            "urls": ["https://example.test/signup", "https://example.test/terms"],
        }),
        json!({
            "goal": "Star the repository",
            "browser": {"mode": "extension", "open": "https://github.com/x/y"},
        }),
    ]
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

#[test]
fn every_run_request_reads_back_as_itself() {
    for request in requests() {
        let line = jev_pilot::mcp::invocation("start_run", &request).expect("startable");
        let Ok(Invocation::Run(RunRequest {
            goal,
            device,
            accept,
            steps,
            app,
            texts,
            plan,
            keys,
            browser,
            ..
        })) = parse(line.clone())
        else {
            panic!("{line:?} is not a run");
        };
        let said = |key: &str| request.get(key).and_then(Value::as_str).map(str::to_owned);

        assert_eq!(Some(goal.to_string()), said("goal"), "{line:?}");
        assert_eq!(device, said("device"), "{line:?}");
        assert_eq!(app.map(String::from), said("app"), "{line:?}");
        assert_eq!(keys, said("keys"), "{line:?}");
        assert_eq!(accept, strings(&request["accept"]), "{line:?}");
        assert_eq!(plan, strings(&request["plan"]), "{line:?}");
        assert_eq!(
            u64::from(steps),
            request["steps"].as_u64().unwrap_or(15),
            "{line:?}"
        );
        let wanted: Vec<(String, String)> = request["text"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(field, words)| (field.clone(), words.as_str().unwrap_or_default().to_owned()))
            .collect();
        let got: Vec<(String, String)> = texts
            .into_iter()
            .map(|(field, words)| (field.into(), words.into()))
            .collect();
        assert_eq!(got, wanted, "{line:?}");

        let Some(asked) = request.get("browser") else {
            assert!(browser.is_none(), "{line:?}");
            continue;
        };
        let browser = browser.expect("a browser run");
        let field = |key: &str| asked.get(key).and_then(Value::as_str).map(str::to_owned);
        assert_eq!(browser.tab.map(String::from), field("tab"), "{line:?}");
        assert_eq!(browser.open.map(String::from), field("open"), "{line:?}");
        let mut urls: Vec<String> = field("open").into_iter().collect();
        for url in strings(&request["urls"]) {
            if !urls.contains(&url) {
                urls.push(url);
            }
        }
        let got: Vec<String> = browser.urls.into_iter().map(String::from).collect();
        assert_eq!(got, urls, "{line:?}");
        match (field("mode").as_deref(), browser.mode) {
            (
                Some("attach"),
                BrowserMode::Attach {
                    channel, endpoint, ..
                },
            ) => {
                assert_eq!(Some(channel.to_string()), field("channel"), "{line:?}");
                assert_eq!(endpoint.map(String::from), field("endpoint"), "{line:?}");
            }
            (Some("fresh"), BrowserMode::Fresh { chrome, headless }) => {
                assert_eq!(
                    chrome.map(|c| c.display().to_string()),
                    field("chrome"),
                    "{line:?}"
                );
                assert_eq!(
                    headless,
                    asked["headless"].as_bool().unwrap_or(false),
                    "{line:?}"
                );
            }
            (Some("extension"), BrowserMode::Extension { .. }) => {}
            (mode, got) => panic!("asked for {mode:?}, got {got:?}"),
        }
    }
}
