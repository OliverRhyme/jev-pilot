//! The Chrome DevTools Protocol engine, checked as JSON messages.
//!
//! No browser runs here. Requests are compared as `serde_json` values, and the
//! engine is driven over a scripted wire that answers each method from a list
//! of recorded or hand-written replies.

#![cfg(feature = "browser")]

use jev_pilot::browser::cdp::{Cdp, Incoming};
use serde_json::json;

/// Every request carries a fresh id, so a reply can be matched to its call;
/// a page command names its session, and a browser command does not.
#[test]
fn requests_carry_increasing_ids_and_their_session() {
    let mut cdp = Cdp::new();

    let first = cdp.request("Target.getTargets", json!({}), None);
    let second = cdp.request(
        "Page.navigate",
        json!({"url": "https://example.test/"}),
        Some("S1"),
    );

    assert_eq!(first.id + 1, second.id);
    assert_eq!(
        first.message,
        json!({"id": first.id, "method": "Target.getTargets", "params": {}})
    );
    assert_eq!(
        second.message,
        json!({
            "id": second.id,
            "method": "Page.navigate",
            "params": {"url": "https://example.test/"},
            "sessionId": "S1"
        })
    );
}

#[test]
fn a_reply_parses_with_its_result() {
    let incoming = Cdp::parse(r#"{"id":7,"result":{"frameId":"F"}}"#).expect("parses");

    assert_eq!(
        incoming,
        Incoming::Reply {
            id: 7,
            outcome: Ok(json!({"frameId": "F"}))
        }
    );
}

#[test]
fn an_error_reply_parses_with_its_code_and_message() {
    let incoming =
        Cdp::parse(r#"{"id":8,"error":{"code":-32000,"message":"No node with given id found"}}"#)
            .expect("parses");

    let Incoming::Reply {
        id: 8,
        outcome: Err(error),
    } = incoming
    else {
        panic!("expected an error reply, got {incoming:?}");
    };
    assert_eq!(error.code, -32000);
    assert_eq!(&*error.message, "No node with given id found");
}

#[test]
fn an_event_parses_with_its_session() {
    let incoming = Cdp::parse(
        r#"{"method":"Page.javascriptDialogOpening","params":{"type":"alert","message":"Saved"},"sessionId":"S1"}"#,
    )
    .expect("parses");

    let Incoming::Event(event) = incoming else {
        panic!("expected an event, got {incoming:?}");
    };
    assert_eq!(&*event.method, "Page.javascriptDialogOpening");
    assert_eq!(event.session.as_deref(), Some("S1"));
    assert_eq!(event.params["message"], "Saved");
}

#[test]
fn a_message_that_is_neither_reply_nor_event_is_refused() {
    assert!(Cdp::parse(r#"{"hello":1}"#).is_err());
    assert!(Cdp::parse("not json").is_err());
}

mod scripted;

use jev_pilot::browser::transport::{Connection, TransportError};
use scripted::{Answer, Script};
use std::time::Duration;

const SECOND: Duration = Duration::from_secs(1);

/// The browser keeps talking while a call is in flight. An event that arrives
/// before the reply must be kept for later, not mistaken for the reply or lost.
#[test]
fn events_that_arrive_before_a_reply_are_queued() {
    let script = Script::new();
    script.answer(
        "Page.navigate",
        Answer::EventsThen(
            vec![json!({"method": "Page.frameStartedLoading", "params": {"frameId": "F"}, "sessionId": "S1"})],
            Box::new(Answer::Result(json!({"frameId": "F", "loaderId": "L2"}))),
        ),
    );
    let mut connection = Connection::new(script.clone());

    let reply = connection
        .call(
            "Page.navigate",
            json!({"url": "https://example.test/"}),
            Some("S1"),
            SECOND,
        )
        .expect("replied");

    assert_eq!(reply["loaderId"], "L2");
    let events = connection.take_events();
    assert_eq!(events.len(), 1);
    assert_eq!(&*events[0].method, "Page.frameStartedLoading");
}

#[test]
fn an_error_reply_is_an_error_naming_the_method() {
    let script = Script::new();
    script.answer(
        "DOM.getBoxModel",
        Answer::Error("No node with given id found"),
    );
    let mut connection = Connection::new(script);

    let error = connection
        .call(
            "DOM.getBoxModel",
            json!({"backendNodeId": 5}),
            Some("S1"),
            SECOND,
        )
        .expect_err("refused");

    assert!(
        matches!(&error, TransportError::Refused { method, .. } if &**method == "DOM.getBoxModel")
    );
    assert!(error.to_string().contains("DOM.getBoxModel"), "{error}");
}

#[test]
fn a_call_with_no_reply_times_out_naming_the_method() {
    let script = Script::new();
    script.answer("Accessibility.getFullAXTree", Answer::Silence);
    let mut connection = Connection::new(script);

    let error = connection
        .call("Accessibility.getFullAXTree", json!({}), Some("S1"), SECOND)
        .expect_err("no reply");

    assert!(
        matches!(&error, TransportError::Timeout { method } if &**method == "Accessibility.getFullAXTree")
    );
}

/// A reply to an earlier call that timed out must not be taken for the reply
/// to the call that came after it.
#[test]
fn a_late_reply_to_another_call_is_skipped() {
    let script = Script::new();
    script.answer("Page.getFrameTree", Answer::Silence);
    let mut connection = Connection::new(script.clone());
    let _ = connection.call("Page.getFrameTree", json!({}), Some("S1"), SECOND);
    script.event(&json!({"id": 1, "result": {"stale": true}}));
    script.on("Page.getLayoutMetrics", json!({"fresh": true}));

    let reply = connection
        .call("Page.getLayoutMetrics", json!({}), Some("S1"), SECOND)
        .expect("replied");

    assert_eq!(reply, json!({"fresh": true}));
}

// Recording the fixtures under tests/fixtures/cdp/
//
// The replies there are a real Chrome's, recorded once by hand. To record them
// again (the version that produced them is in each folder's version.json):
//
// 1. Get a Chrome for Testing or Chromium build; Google-branded Chrome ignores
//    remote debugging on its default profile, and the owner's profile is never
//    used. `npx @puppeteer/browsers install chrome@stable` prints its path.
// 2. `node tests/fixtures/cdp/record.mjs <chrome binary> <out dir>` with
//    `SCRATCH` set to a throwaway folder. The script serves the sign-up page it
//    holds on 127.0.0.1, starts the browser headless with
//    `--remote-debugging-port=0 --user-data-dir=<a new folder under SCRATCH>`,
//    scrolls the page down 120 pixels, saves the replies of the calls a read
//    makes, opens a confirm to see which calls it blocks, then closes the
//    browser and deletes the profile.
// 3. Copy the JSON files into a folder here and update the expectations below.
//
// What the recording of Chrome 153 showed:
//
// - `isClickable` is precise about the element itself: links, inputs, labels
//   that wrap an input, and a div with a click listener are marked; a native
//   select, a disabled button, and the children of a clickable element are not.
// - An open confirm blocks every call to the tab's session, `Page.getFrameTree`
//   included, not only `Accessibility.getFullAXTree` (dialog-notes.json). Calls
//   to the browser itself, such as `Target.getTargets`, still answer.

mod signup {
    use serde_json::Value;

    pub const MAIN_FRAME: &str = "933B271DD0EC81D3402A478AE60B40E5";
    pub const CHILD_FRAME: &str = "4634BC906F07018102C158CE6AEB76E4";
    pub const TARGET: &str = MAIN_FRAME;

    pub fn load(name: &str) -> Value {
        let path = format!(
            "{}/tests/fixtures/cdp/signup/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        serde_json::from_str(&text).expect("fixture is JSON")
    }
}

use jev_pilot::browser::read::{Loaders, OwnedTabs, RawRead, translate};
use jev_pilot::platform::page::{PageBox, PageNode, PageRead, PageTab, Viewport};
use jev_pilot::snapshot::TabKey;

fn signup_read() -> PageRead {
    let raw = RawRead {
        frame_tree: signup::load("frame-tree"),
        ax_trees: vec![
            (signup::MAIN_FRAME.into(), signup::load("ax-0")),
            (signup::CHILD_FRAME.into(), signup::load("ax-1")),
        ],
        snapshot: signup::load("snapshot"),
        layout_metrics: signup::load("layout-metrics"),
        targets: signup::load("targets"),
    };
    let mut owned = OwnedTabs::default();
    owned.start_on(signup::TARGET, true);
    translate(&raw, signup::TARGET, &owned, &mut Loaders::default()).expect("translates")
}

fn node<'a>(read: &'a PageRead, role: &str, name: &str) -> &'a PageNode {
    read.nodes
        .iter()
        .find(|n| &*n.role == role && n.name.trim() == name)
        .unwrap_or_else(|| panic!("no {role} named {name:?} in {:#?}", read.nodes))
}

fn position(read: &PageRead, role: &str, name: &str) -> usize {
    let wanted = node(read, role, name);
    read.nodes
        .iter()
        .position(|n| n == wanted)
        .expect("present")
}

#[test]
fn a_recorded_read_gives_the_page_address_title_and_viewport() {
    let read = signup_read();

    assert_eq!(&*read.url, "http://127.0.0.1:52578/signup");
    assert_eq!(&*read.title, "Sign up");
    assert_eq!(
        read.viewport,
        Viewport {
            width: 1280.0,
            height: 657.0
        }
    );
}

/// The layout reports boxes in document coordinates; the page was scrolled
/// down 120 pixels, so everything sits 120 pixels higher in the viewport.
#[test]
fn boxes_are_converted_to_viewport_pixels() {
    let read = signup_read();

    assert_eq!(
        node(&read, "textbox", "Email").bounds,
        Some(PageBox {
            x: 44.453_125,
            y: 8.875,
            width: 153.0,
            height: 21.0
        })
    );
    assert_eq!(
        node(&read, "link", "Terms of service").bounds,
        Some(PageBox {
            x: 0.0,
            y: 1121.6875,
            width: 116.468_75,
            height: 18.0
        }),
        "a row below the fold keeps a box past the bottom of the viewport"
    );
}

/// A node in a same-process iframe is placed by the iframe's content box: its
/// border (2 pixels here) and the iframe's own place in the viewport.
#[test]
fn frame_nodes_carry_their_frame_and_a_box_in_the_main_viewport() {
    let read = signup_read();

    let inside = node(&read, "button", "Inside frame");
    assert_eq!(&*inside.frame, signup::CHILD_FRAME);
    assert_eq!(
        inside.bounds,
        Some(PageBox {
            x: 10.0,
            y: 75.875,
            width: 89.359_375,
            height: 21.0
        })
    );
    assert_eq!(&*node(&read, "textbox", "Email").frame, signup::MAIN_FRAME);
}

/// The reader has no link from a frame to its iframe, so a frame's nodes
/// follow the iframe directly, before anything painted over it.
#[test]
fn frame_nodes_follow_their_iframe() {
    let read = signup_read();

    let iframe = position(&read, "Iframe", "");
    assert_eq!(position(&read, "button", "Inside frame"), iframe + 1);
    assert_eq!(position(&read, "StaticText", "Frame text"), iframe + 2);
}

/// The sticky header is drawn after the form even though it comes first in
/// the document, so its links come after the form's fields.
#[test]
fn nodes_are_in_paint_order() {
    let read = signup_read();

    assert!(position(&read, "textbox", "Email") < position(&read, "link", "Home"));
    assert!(position(&read, "button", "Create account") < position(&read, "link", "Help"));
}

#[test]
fn clickable_comes_from_the_layout() {
    let read = signup_read();

    let card = node(&read, "generic", "Pick the free plan");
    assert!(card.clickable, "a div with a click listener is clickable");
    assert!(node(&read, "textbox", "Email").clickable);
    assert!(!node(&read, "button", "Create account").clickable);
}

#[test]
fn states_values_and_options_come_from_the_accessibility_tree() {
    let read = signup_read();

    let submit = node(&read, "button", "Create account");
    assert!(submit.states.disabled);

    let email = node(&read, "textbox", "Email");
    assert!(email.states.editable && email.states.focusable);
    assert_eq!(email.value, None, "the field is empty");

    let country = node(&read, "combobox", "Country");
    assert_eq!(country.value.as_deref(), Some("Philippines"));
    assert_eq!(
        country.options,
        ["Japan", "Philippines", "Spain"].map(Box::<str>::from)
    );

    let news = node(&read, "checkbox", "Send me news");
    assert_eq!(
        news.states.checked,
        Some(jev_pilot::platform::page::Checked::Checked)
    );
}

#[test]
fn a_password_value_is_never_read() {
    let read = signup_read();

    let password = node(&read, "textbox", "Password");
    assert_eq!(password.value, None);
    assert!(password.protected);
    assert!(!node(&read, "textbox", "Email").protected);
    let json = serde_json::to_string(&read).expect("serialises");
    assert!(!json.contains("hunter2") && !json.contains('•'), "{json}");
}

/// Text already in a link's or a heading's name is not repeated as a node of
/// its own; a paragraph's text is kept, for the page's words.
#[test]
fn text_inside_a_named_node_is_not_repeated() {
    let read = signup_read();

    assert!(
        !read
            .nodes
            .iter()
            .any(|n| &*n.role == "StaticText" && &*n.name == "Home")
    );
    assert_eq!(
        &*node(&read, "StaticText", "Frame text").frame,
        signup::CHILD_FRAME
    );
}

#[test]
fn a_node_takes_the_nearest_heading_or_landmark_as_context() {
    let read = signup_read();

    assert_eq!(
        node(&read, "link", "Terms of service").context.as_deref(),
        Some("Further down")
    );
    assert_eq!(node(&read, "link", "Home").context.as_deref(), Some("Main"));
}

#[test]
fn only_run_owned_tabs_are_listed() {
    let read = signup_read();
    assert_eq!(read.current, Some(TabKey::new(signup::TARGET)));

    assert_eq!(
        read.tabs,
        [PageTab {
            key: TabKey::new(signup::TARGET),
            title: "Sign up".into(),
            url: "http://127.0.0.1:52578/signup".into(),
            opened_by_run: true,
        }]
    );
}

/// The key names the node and the document it was read from, so the engine
/// can tell at click time that the page has been replaced since.
#[test]
fn node_keys_name_the_node_and_its_document() {
    let read = signup_read();

    assert_eq!(node(&read, "textbox", "Email").key.as_str(), "2:1");
    assert_eq!(node(&read, "button", "Inside frame").key.as_str(), "27:2");
}

mod tasks {
    use serde_json::Value;

    pub const FRAME: &str = "E58C723967D97170299B599815933FF6";

    pub fn load(name: &str) -> Value {
        let path = format!(
            "{}/tests/fixtures/cdp/tasks/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        serde_json::from_str(&text).expect("fixture is JSON")
    }
}

/// A page that lists four tasks in a table, each row with a reason field and a
/// button, and a line of links with separators between them, as Chrome 143
/// read it (`tests/fixtures/cdp/tasks/record.mjs` serves the page).
fn tasks_snapshot() -> jev_pilot::snapshot::Snapshot {
    let raw = RawRead {
        frame_tree: tasks::load("frame-tree"),
        ax_trees: vec![(tasks::FRAME.into(), tasks::load("ax-0"))],
        snapshot: tasks::load("snapshot"),
        layout_metrics: tasks::load("layout-metrics"),
        targets: tasks::load("targets"),
    };
    let mut owned = OwnedTabs::default();
    owned.start_on(tasks::FRAME, true);
    let read = translate(&raw, tasks::FRAME, &owned, &mut Loaders::default()).expect("translates");
    jev_pilot::platform::browser::Browser::default().snapshot_from(&read)
}

/// Chrome names a table cell after the text inside it, and that name is not
/// said by anything else, so the cell's text is the page's words: a row's
/// cells as one line, left to right. A cell holding the row's form is named
/// after its controls ("Why Reassign"), and is not among them.
#[test]
fn the_screen_says_what_table_cells_hold() {
    let snapshot = tasks_snapshot();
    let said: Vec<String> = snapshot.notices().map(ToString::to_string).collect();

    for words in [
        "Task | Title",
        "T-002 | Check edge DNS",
        "T-003 | Rotate signing keys",
    ] {
        assert!(said.iter().any(|s| s == words), "{words:?} not in {said:?}");
    }
}

#[test]
fn separators_between_links_are_not_said() {
    let snapshot = tasks_snapshot();
    let said: Vec<String> = snapshot.notices().map(ToString::to_string).collect();

    assert!(
        said.iter().all(|s| s.chars().any(char::is_alphanumeric)),
        "{said:?}"
    );
}

/// One form per table row makes look-alike rows; the other cells of the row
/// they sit on are what tells them apart, however many rows the table has.
#[test]
fn a_row_in_a_table_row_takes_that_rows_cells_as_context() {
    let snapshot = tasks_snapshot();
    let details: Vec<(String, Option<String>)> = snapshot
        .refs()
        .filter(|(_, e)| matches!(&*e.label, "Why" | "Reassign"))
        .map(|(_, e)| {
            (
                e.label.to_string(),
                e.detail.as_ref().map(ToString::to_string),
            )
        })
        .collect();

    let detail = |label: &str, nth: usize| {
        details
            .iter()
            .filter(|(l, _)| l == label)
            .nth(nth)
            .and_then(|(_, d)| d.clone())
            .unwrap_or_default()
    };
    assert!(
        detail("Why", 0).ends_with("in T-002 Check edge DNS"),
        "{details:?}"
    );
    assert!(
        detail("Why", 1).ends_with("in T-003 Rotate signing keys"),
        "{details:?}"
    );
    assert_eq!(
        detail("Reassign", 0),
        "in T-002 Check edge DNS",
        "{details:?}"
    );
    assert_eq!(
        detail("Reassign", 1),
        "in T-003 Rotate signing keys",
        "{details:?}"
    );
}

mod dates {
    use serde_json::Value;

    pub const FRAME: &str = "026C2F5FECDFFA9E0AE0DF12A3DFDAA7";

    pub fn load(name: &str) -> Value {
        let path = format!(
            "{}/tests/fixtures/cdp/dates/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        serde_json::from_str(&text).expect("fixture is JSON")
    }
}

/// A form with a text field, then datetime-local, date, time, month and week
/// inputs, as Chrome 143 read it (`tests/fixtures/cdp/dates/record.mjs`).
fn dates_snapshot() -> jev_pilot::snapshot::Snapshot {
    let raw = RawRead {
        frame_tree: dates::load("frame-tree"),
        ax_trees: vec![(dates::FRAME.into(), dates::load("ax-0"))],
        snapshot: dates::load("snapshot"),
        layout_metrics: dates::load("layout-metrics"),
        targets: dates::load("targets"),
    };
    let mut owned = OwnedTabs::default();
    owned.start_on(dates::FRAME, true);
    let read = translate(&raw, dates::FRAME, &owned, &mut Loaders::default()).expect("translates");
    jev_pilot::platform::browser::Browser::default().snapshot_from(&read)
}

/// A date or time input is a field, typed into and never tapped, which says
/// what it holds; the segments Chrome draws inside it are not rows.
#[test]
fn date_and_time_inputs_are_fields() {
    let snapshot = dates_snapshot();
    let rows: Vec<(String, Option<String>, bool, bool)> = snapshot
        .refs()
        .map(|(handle, e)| {
            (
                e.label.to_string(),
                e.detail.as_ref().map(ToString::to_string),
                e.editable,
                snapshot.is_field_only(handle).unwrap_or(false),
            )
        })
        .collect();
    let row = |label: &str| {
        rows.iter()
            .find(|(l, ..)| l == label)
            .cloned()
            .unwrap_or_else(|| panic!("no row {label:?} in {rows:#?}"))
    };

    for label in ["Until (UTC)", "At", "Month", "Week"] {
        assert_eq!(
            row(label),
            (label.to_owned(), Some("empty".to_owned()), true, true),
            "{rows:#?}"
        );
    }
    assert_eq!(row("Day").1.as_deref(), Some("2030-01-02"), "{rows:#?}");
    assert!(
        !rows
            .iter()
            .any(|(l, ..)| l.contains("Month Month") || l.contains("Year Year")),
        "{rows:#?}"
    );
}

mod members {
    use serde_json::Value;

    pub const FRAME: &str = "B06DCD68CB5A96DBB67B1BABC0C959AE";

    pub fn load(name: &str) -> Value {
        let path = format!(
            "{}/tests/fixtures/cdp/members/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        serde_json::from_str(&text).expect("fixture is JSON")
    }
}

/// A form that picks people from a table, each row with a checkbox and a
/// drop-down that have no label of their own, as Chrome 143 read it
/// (`tests/fixtures/cdp/members/record.mjs`).
fn members_snapshot() -> jev_pilot::snapshot::Snapshot {
    let raw = RawRead {
        frame_tree: members::load("frame-tree"),
        ax_trees: vec![(members::FRAME.into(), members::load("ax-0"))],
        snapshot: members::load("snapshot"),
        layout_metrics: members::load("layout-metrics"),
        targets: members::load("targets"),
    };
    let mut owned = OwnedTabs::default();
    owned.start_on(members::FRAME, true);
    let read =
        translate(&raw, members::FRAME, &owned, &mut Loaders::default()).expect("translates");
    jev_pilot::platform::browser::Browser::default().snapshot_from(&read)
}

/// A control with no label of its own in a table is named by its column, and
/// told apart by the other cells of its row; a cell that only holds another
/// control's value says nothing about which item the row is.
#[test]
fn an_unlabelled_control_in_a_table_is_named_by_its_column_and_row() {
    let snapshot = members_snapshot();
    let rows: Vec<(String, Option<String>)> = snapshot
        .refs()
        .map(|(_, e)| {
            (
                e.label.to_string(),
                e.detail.as_ref().map(ToString::to_string),
            )
        })
        .collect();
    let has = |label: &str, detail: &str| {
        assert!(
            rows.iter()
                .any(|(l, d)| l == label && d.as_deref() == Some(detail)),
            "no {label:?} — {detail:?} in {rows:#?}"
        );
    };

    has("Joins", "not checked, in zed6");
    has("Joins", "checked, in amy3");
    has("Role", "responder (options: responder, observer), in zed6");
    has("Role", "observer (options: responder, observer), in amy3");
}

// The engine, over the scripted wire.

use jev_pilot::act::Direction;
use jev_pilot::browser::engine::{BrowserCommand, BrowserEngine, CdpEngine, DialogAnswer};
use jev_pilot::snapshot::{DialogKind, NodeKey, Point};

const SESSION: &str = "S1";

/// The replies attaching to the sign-up tab gets.
fn script_attach(script: &Script) {
    script
        .on("Target.getTargets", signup::load("targets"))
        .on("Target.setDiscoverTargets", json!({}))
        .on("Target.attachToTarget", json!({"sessionId": SESSION}))
        .on("Page.enable", json!({}));
}

/// The replies one read of the sign-up page gets.
fn script_read(script: &Script) {
    script
        .on("Page.getFrameTree", signup::load("frame-tree"))
        .on("Accessibility.getFullAXTree", signup::load("ax-0"))
        .on("Accessibility.getFullAXTree", signup::load("ax-1"))
        .on("DOMSnapshot.captureSnapshot", signup::load("snapshot"))
        .on("Page.getLayoutMetrics", signup::load("layout-metrics"))
        .on("Target.getTargets", signup::load("targets"))
        .on(
            "Page.createIsolatedWorld",
            json!({"executionContextId": 41}),
        )
        .on(
            "Runtime.callFunctionOn",
            json!({"result": {"type": "object", "value": {"quiet": 250, "mutations": 3}}}),
        );
}

/// The replies the settling after a command gets: no navigation starts, and
/// the page is quiet with the same number of changes as at the read.
fn script_settle(script: &Script, mutations: u64) {
    script.on(
        "Runtime.callFunctionOn",
        json!({"result": {"type": "object", "value": {"quiet": 120, "mutations": mutations}}}),
    );
}

/// An engine attached to the sign-up tab, which it has read once.
fn engine_after_read() -> (Script, CdpEngine<Script>) {
    let script = Script::new();
    script_attach(&script);
    script_read(&script);
    let mut engine =
        CdpEngine::attach(script.clone(), &TabKey::new(signup::TARGET), false).expect("attaches");
    engine.read().expect("reads");
    script.clear_sent();
    (script, engine)
}

/// What a command sent, leaving out the settling that follows every command.
fn command_traffic(script: &Script) -> Vec<Value> {
    script
        .sent()
        .into_iter()
        .filter(|m| {
            m["method"] != "Page.createIsolatedWorld"
                && !(m["method"] == "Runtime.callFunctionOn"
                    && [input::QUIET_NOW, input::QUIET_WITHIN].contains(
                        &m["params"]["functionDeclaration"]
                            .as_str()
                            .unwrap_or_default(),
                    ))
        })
        .collect()
}

fn without_ids(messages: Vec<Value>) -> Vec<Value> {
    messages
        .into_iter()
        .map(|mut m| {
            assert!(m["id"].is_u64(), "every request has an id: {m}");
            m.as_object_mut().expect("an object").remove("id");
            m
        })
        .collect()
}

fn click_at(x: f64, y: f64) -> Vec<Value> {
    ["mouseMoved", "mousePressed", "mouseReleased"]
        .into_iter()
        .map(|kind| {
            let mut params =
                json!({"type": kind, "x": x, "y": y, "button": "left", "clickCount": 1});
            if kind == "mouseMoved" {
                params = json!({"type": kind, "x": x, "y": y});
            }
            json!({"method": "Input.dispatchMouseEvent", "params": params, "sessionId": SESSION})
        })
        .collect()
}

fn email() -> NodeKey {
    NodeKey::new("2:1")
}

use serde_json::Value;

/// Attaching uses one flattened session, with Page enabled from the start so
/// that a dialog opening later is reported to it.
#[test]
fn attaching_discovers_tabs_and_enables_page_on_a_flat_session() {
    let script = Script::new();
    script_attach(&script);

    let _engine =
        CdpEngine::attach(script.clone(), &TabKey::new(signup::TARGET), false).expect("attaches");

    assert_eq!(
        without_ids(script.sent()),
        [
            json!({"method": "Target.getTargets", "params": {}}),
            json!({"method": "Target.setDiscoverTargets", "params": {"discover": true}}),
            json!({"method": "Target.attachToTarget", "params": {"targetId": signup::TARGET, "flatten": true}}),
            json!({"method": "Page.enable", "params": {}, "sessionId": SESSION}),
        ]
    );
}

#[test]
fn the_engine_reads_the_page_through_its_session() {
    let script = Script::new();
    script_attach(&script);
    script_read(&script);
    let mut engine =
        CdpEngine::attach(script.clone(), &TabKey::new(signup::TARGET), false).expect("attaches");

    let read = engine.read().expect("reads");

    assert_eq!(read, signup_read_as_attached());
    assert_eq!(engine.quiet_for_ms(), Some(250));
    assert_eq!(
        script.params_of("Accessibility.getFullAXTree"),
        [
            json!({"frameId": signup::MAIN_FRAME}),
            json!({"frameId": signup::CHILD_FRAME})
        ]
    );
    assert_eq!(
        script.params_of("DOMSnapshot.captureSnapshot"),
        [json!({"computedStyles": [], "includePaintOrder": true, "includeDOMRects": true})]
    );
}

fn signup_read_as_attached() -> PageRead {
    let mut read = signup_read();
    for tab in &mut read.tabs {
        tab.opened_by_run = false;
    }
    read
}

/// A press checks the document is the one that was read, hit-tests the point,
/// and clicks only when the node found there is the row's own. The hit test
/// passes over what has `pointer-events: none`, as a real click does: a
/// ripple layer laid over a row takes no click.
#[test]
fn a_press_that_hits_its_node_clicks() {
    let (script, mut engine) = engine_after_read();
    script.on("Page.getFrameTree", signup::load("frame-tree"));
    script.on(
        "DOM.getNodeForLocation",
        json!({"backendNodeId": 2, "frameId": signup::MAIN_FRAME}),
    );
    script_settle(&script, 4);

    engine
        .perform(&BrowserCommand::Press {
            at: Point { x: 120, y: 19 },
            node: email(),
        })
        .expect("performs");

    // The sign-up page was read scrolled 120px down, and the hit test takes
    // the point on the page; the click is made in the viewport.
    let mut expected = vec![
        json!({"method": "Page.getFrameTree", "params": {}, "sessionId": SESSION}),
        json!({"method": "DOM.getNodeForLocation", "params": {"x": 120, "y": 139, "includeUserAgentShadowDOM": false, "ignorePointerEventsNone": false}, "sessionId": SESSION}),
    ];
    expected.extend(click_at(120.0, 19.0));
    assert_eq!(without_ids(command_traffic(&script)), expected);
}

fn clicks(script: &Script) -> usize {
    script.params_of("Input.dispatchMouseEvent").len()
}

/// A tap on a link's text lands on the text node inside it, which is still the
/// link: a descendant counts as a hit.
#[test]
fn a_press_that_hits_a_descendant_clicks() {
    let (script, mut engine) = engine_after_read();
    script.on("Page.getFrameTree", signup::load("frame-tree"));
    script.on("DOM.getNodeForLocation", json!({"backendNodeId": 12}));
    script.on("DOM.resolveNode", json!({"object": {"objectId": "row"}}));
    script.on("DOM.resolveNode", json!({"object": {"objectId": "hit"}}));
    script.on(
        "Runtime.callFunctionOn",
        json!({"result": {"type": "object", "value": {"inside": true, "what": "a \u{201c}Home\u{201d}"}}}),
    );
    script_settle(&script, 4);

    engine
        .perform(&BrowserCommand::Press {
            at: Point { x: 20, y: 9 },
            node: NodeKey::new("11:1"),
        })
        .expect("performs");

    assert_eq!(
        script.params_of("DOM.resolveNode"),
        [json!({"backendNodeId": 11}), json!({"backendNodeId": 12})]
    );
    let check = &script.params_of("Runtime.callFunctionOn")[0];
    assert_eq!(check["objectId"], "row");
    assert_eq!(check["arguments"], json!([{"objectId": "hit"}]));
    assert_eq!(clicks(&script), 3);
}

/// Something drawn over the row (a cookie banner, a sticky header) would take
/// the click. No click is made, and the outcome says what is in the way.
#[test]
fn a_press_on_a_covered_row_refuses_and_names_what_covers_it() {
    let (script, mut engine) = engine_after_read();
    script.on("Page.getFrameTree", signup::load("frame-tree"));
    script.on("DOM.getNodeForLocation", json!({"backendNodeId": 90}));
    script.on("DOM.resolveNode", json!({"object": {"objectId": "row"}}));
    script.on("DOM.resolveNode", json!({"object": {"objectId": "hit"}}));
    script.on(
        "Runtime.callFunctionOn",
        json!({"result": {"type": "object", "value": {"inside": false, "what": "div \u{201c}Accept all\u{201d}"}}}),
    );
    script_settle(&script, 3);

    engine
        .perform(&BrowserCommand::Press {
            at: Point { x: 120, y: 19 },
            node: email(),
        })
        .expect("a refused click is not an error");

    assert_eq!(clicks(&script), 0);
    assert_eq!(
        engine.outcome(),
        Some("the tap was not made: div \u{201c}Accept all\u{201d} covers it")
    );
}

/// A tap refused at click time was never made, whatever the page did while
/// the run waited. A navigation seen in that time replaced the refusal in the
/// outcome, so the judge was told the tap navigated while the run treated it
/// as refused.
#[test]
fn a_refused_tap_stays_refused_whatever_the_page_did_meanwhile() {
    let (script, mut engine) = engine_after_read();
    script.on("Page.getFrameTree", signup::load("frame-tree"));
    script.on("DOM.getNodeForLocation", json!({"backendNodeId": 90}));
    script.on("DOM.resolveNode", json!({"object": {"objectId": "row"}}));
    script.on("DOM.resolveNode", json!({"object": {"objectId": "hit"}}));
    script.answer(
        "Runtime.callFunctionOn",
        Answer::ThenEvents(
            Box::new(Answer::Result(
                json!({"result": {"type": "object", "value": {"inside": false, "what": "div \u{201c}Accept all\u{201d}"}}}),
            )),
            vec![
                json!({"method": "Page.frameNavigated", "params": {"frame": {"id": signup::MAIN_FRAME, "loaderId": "L2", "url": "https://example.test/next"}}, "sessionId": SESSION}),
                json!({"method": "Page.loadEventFired", "params": {"timestamp": 1.0}, "sessionId": SESSION}),
            ],
        ),
    );
    script.on(
        "Page.createIsolatedWorld",
        json!({"executionContextId": 42}),
    );
    script_settle(&script, 3);

    engine
        .perform(&BrowserCommand::Press {
            at: Point { x: 120, y: 19 },
            node: email(),
        })
        .expect("a refused click is not an error");

    assert!(engine.refused());
    assert_eq!(
        engine.outcome(),
        Some("the tap was not made: div \u{201c}Accept all\u{201d} covers it")
    );
}

/// Chrome's replies when a row read from the page has been replaced by an
/// identical copy before it is clicked, as GitHub re-renders its star button
/// once a star lands. Recorded by `tests/fixtures/cdp/replaced/record.mjs`.
mod replaced {
    use serde_json::Value;

    pub fn load(name: &str) -> Value {
        let path = format!(
            "{}/tests/fixtures/cdp/replaced/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        serde_json::from_str(&text).expect("fixture is JSON")
    }

    /// The node drawn at the point now, and its accessibility ancestors, with
    /// the redrawn control (a button in the recording) given `role` and
    /// `name`, as many times as `copies` says, going up from it.
    pub fn ancestors_as(role: &str, name: &str, copies: usize) -> Value {
        let mut tree = load("ax-partial")["result"].clone();
        let nodes = tree["nodes"].as_array_mut().expect("nodes");
        for backend in [10, 9].into_iter().take(copies) {
            let node = nodes
                .iter_mut()
                .find(|n| n["backendDOMNodeId"] == backend)
                .expect("the recorded ancestor");
            node["role"]["value"] = role.into();
            node["name"] = serde_json::json!({"type": "computedString", "value": name});
            node["ignored"] = false.into();
        }
        tree
    }
}

/// Scripts a press on the email row whose node is gone by the time it is
/// clicked, with `ancestors` drawn at the point instead.
fn script_press_on_replaced_row(script: &Script, ancestors: Value) {
    let refused = replaced::load("resolve-replaced");
    assert_eq!(refused["error"]["message"], "No node with given id found");
    script.on("Page.getFrameTree", signup::load("frame-tree"));
    script.on(
        "DOM.getNodeForLocation",
        replaced::load("hit-after")["result"].clone(),
    );
    script.answer(
        "DOM.resolveNode",
        Answer::Error("No node with given id found"),
    );
    script.on("Accessibility.getPartialAXTree", ancestors);
    for _ in 0..3 {
        script.on("Input.dispatchMouseEvent", json!({}));
    }
    script_settle(script, 4);
}

/// A row redrawn as an identical copy between the read and the click is the
/// same control: the node read is gone, and exactly one node at the point,
/// the hit or one of its ancestors, has the role and name the row was read
/// with. Measured on GitHub, where the star button and the stars link were
/// re-rendered with the new count, and both were refused as covered.
#[test]
fn a_row_redrawn_as_an_identical_copy_is_clicked() {
    let (script, mut engine) = engine_after_read();
    script_press_on_replaced_row(&script, replaced::ancestors_as("textbox", "Email", 1));

    engine
        .perform(&BrowserCommand::Press {
            at: Point { x: 120, y: 19 },
            node: email(),
        })
        .expect("performs");

    assert_eq!(clicks(&script), 3);
    assert_eq!(engine.outcome(), None);
    assert!(!engine.refused());
    assert_eq!(
        script.params_of("Accessibility.getPartialAXTree"),
        [json!({"backendNodeId": 5, "fetchRelatives": true})]
    );
}

/// A row whose node is gone, with something else drawn where it was, was not
/// covered: it was replaced. Nothing is clicked, and the outcome says so.
#[test]
fn a_row_replaced_by_another_control_is_refused_as_replaced() {
    let (script, mut engine) = engine_after_read();
    script_press_on_replaced_row(&script, replaced::load("ax-partial")["result"].clone());

    engine
        .perform(&BrowserCommand::Press {
            at: Point { x: 120, y: 19 },
            node: email(),
        })
        .expect("a refused click is not an error");

    assert_eq!(clicks(&script), 0);
    assert_eq!(
        engine.outcome(),
        Some("the tap was not made: the row was replaced since the page was read")
    );
    assert!(engine.refused(), "a refused tap says so");
}

/// Two nodes at the point that both look like the row cannot say which one it
/// became, so nothing is clicked.
#[test]
fn a_replaced_row_with_two_look_alikes_at_the_point_is_refused() {
    let (script, mut engine) = engine_after_read();
    script_press_on_replaced_row(&script, replaced::ancestors_as("textbox", "Email", 2));

    engine
        .perform(&BrowserCommand::Press {
            at: Point { x: 120, y: 19 },
            node: email(),
        })
        .expect("a refused click is not an error");

    assert_eq!(clicks(&script), 0);
    assert_eq!(
        engine.outcome(),
        Some("the tap was not made: the row was replaced since the page was read")
    );
}

/// The read's node ids belong to the document it read. Once the frame has
/// loaded another, the same id may name something else, so nothing is
/// hit-tested or clicked.
#[test]
fn a_press_after_the_page_changed_refuses_without_hit_testing() {
    let (script, mut engine) = engine_after_read();
    let mut tree = signup::load("frame-tree");
    tree["frameTree"]["frame"]["loaderId"] = json!("ANOTHER-LOADER");
    script.on("Page.getFrameTree", tree);
    script_settle(&script, 3);

    engine
        .perform(&BrowserCommand::Press {
            at: Point { x: 120, y: 19 },
            node: email(),
        })
        .expect("a refused click is not an error");

    assert_eq!(
        script.params_of("DOM.getNodeForLocation"),
        Vec::<Value>::new()
    );
    assert_eq!(clicks(&script), 0);
    assert_eq!(
        engine.outcome(),
        Some("the tap was not made: the page has changed since it was read")
    );
}

/// A row below the fold is scrolled into view and measured again, and the
/// new centre, to the whole pixel Chrome's hit test asks for, is what is
/// hit-tested and clicked.
#[test]
fn a_press_on_an_off_screen_row_scrolls_measures_then_hit_tests() {
    let (script, mut engine) = engine_after_read();
    script.on("Page.getFrameTree", signup::load("frame-tree"));
    script.on("DOM.scrollIntoViewIfNeeded", json!({}));
    script.on(
        "DOM.getBoxModel",
        json!({"model": {"content": [0, 290.5, 116, 290.5, 116, 308, 0, 308], "width": 116, "height": 17.5}}),
    );
    script.on("DOM.getNodeForLocation", json!({"backendNodeId": 34}));
    script_settle(&script, 4);

    engine
        .perform(&BrowserCommand::Press {
            at: Point { x: 58, y: 1130 },
            node: NodeKey::new("34:1"),
        })
        .expect("performs");

    let mut expected = vec![
        json!({"method": "Page.getFrameTree", "params": {}, "sessionId": SESSION}),
        json!({"method": "DOM.scrollIntoViewIfNeeded", "params": {"backendNodeId": 34}, "sessionId": SESSION}),
        json!({"method": "DOM.getBoxModel", "params": {"backendNodeId": 34}, "sessionId": SESSION}),
        json!({"method": "Page.getLayoutMetrics", "params": {}, "sessionId": SESSION}),
        json!({"method": "DOM.getNodeForLocation", "params": {"x": 58, "y": 299, "includeUserAgentShadowDOM": false, "ignorePointerEventsNone": false}, "sessionId": SESSION}),
    ];
    expected.extend(click_at(58.0, 299.0));
    assert_eq!(without_ids(command_traffic(&script)), expected);
}

fn dialog_event(kind: &str, message: &str) -> Value {
    json!({
        "method": "Page.javascriptDialogOpening",
        "params": {"url": "http://127.0.0.1:52578/signup", "frameId": signup::MAIN_FRAME, "message": message, "type": kind, "hasBrowserHandler": true, "defaultPrompt": ""},
        "sessionId": SESSION,
    })
}

/// Script the click on the email field, with `last` as the answer to the
/// release, which is where a dialog the click opens arrives.
fn script_press_email(script: &Script, last: Answer) {
    script.on("Page.getFrameTree", signup::load("frame-tree"));
    script.on("DOM.getNodeForLocation", json!({"backendNodeId": 2}));
    script.on("Input.dispatchMouseEvent", json!({}));
    script.on("Input.dispatchMouseEvent", json!({}));
    script.answer("Input.dispatchMouseEvent", last);
}

/// An alert has one button, so it is accepted at once; its words are kept for
/// the next read, so the run still learns what it said.
#[test]
fn an_alert_is_accepted_and_its_text_kept_for_the_next_read() {
    let (script, mut engine) = engine_after_read();
    script_press_email(
        &script,
        Answer::EventsThen(
            vec![dialog_event("alert", "Saved")],
            Box::new(Answer::Result(json!({}))),
        ),
    );
    script_settle(&script, 4);

    engine
        .perform(&BrowserCommand::Press {
            at: Point { x: 120, y: 19 },
            node: email(),
        })
        .expect("performs");

    assert_eq!(
        script.params_of("Page.handleJavaScriptDialog"),
        [json!({"accept": true})]
    );
    assert_eq!(engine.outcome(), Some("a dialog opened: Saved"));

    script_read(&script);
    let read = engine.read().expect("reads");
    assert_eq!(read.accepted_alert.as_deref(), Some("Saved"));
    assert_eq!(read.dialog, None);
}

/// A confirm is a decision, so it is held for the run to answer. The page is
/// blocked under it and answers nothing, so the next read is the dialog alone,
/// made without asking the page.
#[test]
fn a_confirm_is_held_and_the_next_read_is_the_dialog_alone() {
    let (script, mut engine) = engine_after_read();
    script_press_email(
        &script,
        Answer::EventsThen(
            vec![dialog_event("confirm", "Really delete?")],
            Box::new(Answer::Silence),
        ),
    );

    engine
        .perform(&BrowserCommand::Press {
            at: Point { x: 120, y: 19 },
            node: email(),
        })
        .expect("performs");

    assert_eq!(
        script.params_of("Page.handleJavaScriptDialog"),
        Vec::<Value>::new()
    );
    assert_eq!(engine.outcome(), Some("a dialog opened: Really delete?"));

    script.clear_sent();
    script.on("Target.getTargets", signup::load("targets"));
    let read = engine.read().expect("reads");
    assert_eq!(script.methods(), ["Target.getTargets"]);
    let dialog = read.dialog.expect("the confirm is in the read");
    assert_eq!(dialog.kind, DialogKind::Confirm);
    assert_eq!(&*dialog.message, "Really delete?");
    assert_eq!(read.nodes, []);
    assert_eq!(&*read.url, "http://127.0.0.1:52578/signup");

    script.on("Page.handleJavaScriptDialog", json!({}));
    script_settle(&script, 4);
    engine
        .perform(&BrowserCommand::Dialog(DialogAnswer::Dismiss))
        .expect("answers");
    assert_eq!(
        script.params_of("Page.handleJavaScriptDialog"),
        [json!({"accept": false})]
    );
}

#[test]
fn accepting_a_prompt_carries_its_words() {
    let (script, mut engine) = engine_after_read();
    script.event(&dialog_event("prompt", "Your name?"));
    script.on("Target.getTargets", signup::load("targets"));
    let read = engine.read().expect("reads");
    assert_eq!(read.dialog.map(|d| d.kind), Some(DialogKind::Prompt));

    script.on("Page.handleJavaScriptDialog", json!({}));
    script_settle(&script, 4);
    engine
        .perform(&BrowserCommand::Dialog(DialogAnswer::Accept(Some(
            "Ada".into(),
        ))))
        .expect("answers");

    assert_eq!(
        script.params_of("Page.handleJavaScriptDialog"),
        [json!({"accept": true, "promptText": "Ada"})]
    );
}

/// A dialog open before the run attached is never reported, and the page
/// answers nothing under it; a read that gets no answer says so.
#[test]
fn a_read_that_times_out_says_a_dialog_may_be_open() {
    let script = Script::new();
    script_attach(&script);
    script.answer("Page.getFrameTree", Answer::Silence);
    let mut engine =
        CdpEngine::attach(script.clone(), &TabKey::new(signup::TARGET), false).expect("attaches");

    let error = engine.read().expect_err("no answer");

    assert!(
        error
            .to_string()
            .contains("a JavaScript dialog may be open in this tab"),
        "{error}"
    );
}

/// Typing selects what the field holds through the editing command, then
/// inserts the words, and reads back what the field now holds.
#[test]
fn typing_taps_selects_all_through_commands_then_inserts_the_words() {
    let (script, mut engine) = engine_after_read();
    script.on(
        "DOM.describeNode",
        json!({"node": {"nodeName": "INPUT", "backendNodeId": 2}}),
    );
    script_press_email(&script, Answer::Result(json!({})));
    script
        .on("Input.dispatchKeyEvent", json!({}))
        .on("Input.dispatchKeyEvent", json!({}));
    script.on("Input.insertText", json!({}));
    script.on("DOM.resolveNode", json!({"object": {"objectId": "field"}}));
    script.on(
        "Runtime.callFunctionOn",
        json!({"result": {"type": "object", "value": {"value": "ada@example.test", "password": false}}}),
    );
    script_settle(&script, 5);

    engine
        .perform(&BrowserCommand::Fill {
            at: Point { x: 120, y: 19 },
            node: email(),
            text: "ada@example.test".into(),
        })
        .expect("performs");

    assert_eq!(clicks(&script), 3, "the field is tapped first");
    let keys = script.params_of("Input.dispatchKeyEvent");
    assert_eq!(keys[0]["commands"], json!(["selectAll"]));
    assert!(
        keys.iter().all(|k| k.get("modifiers").is_none()),
        "no ⌘A or Ctrl+A chord: {keys:?}"
    );
    assert_eq!(
        script.params_of("Input.insertText"),
        [json!({"text": "ada@example.test"})]
    );
    assert_eq!(
        engine.outcome(),
        Some("the field now holds \u{201c}ada@example.test\u{201d}")
    );
}

#[test]
fn a_password_field_does_not_have_its_value_repeated() {
    let (script, mut engine) = engine_after_read();
    script.on("DOM.describeNode", json!({"node": {"nodeName": "INPUT"}}));
    script_press_email(&script, Answer::Result(json!({})));
    script.on("DOM.resolveNode", json!({"object": {"objectId": "field"}}));
    script.on(
        "Runtime.callFunctionOn",
        json!({"result": {"type": "object", "value": {"value": "", "password": true}}}),
    );
    script_settle(&script, 5);

    engine
        .perform(&BrowserCommand::Fill {
            at: Point { x: 120, y: 19 },
            node: email(),
            text: "hunter2".into(),
        })
        .expect("performs");

    assert_eq!(engine.outcome(), Some("the field now holds what was typed"));
}

/// A native drop-down opens a pop-up nothing can read, so it is never tapped:
/// its option is chosen by label in page script.
#[test]
fn a_select_is_set_by_its_label_without_a_tap() {
    let (script, mut engine) = engine_after_read();
    script.on("DOM.describeNode", json!({"node": {"nodeName": "SELECT"}}));
    script_select_checks(&script);
    script.on(
        "DOM.resolveNode",
        json!({"object": {"objectId": "country"}}),
    );
    script.on(
        "Runtime.callFunctionOn",
        json!({"result": {"type": "object", "value": {"set": true, "chosen": "Spain", "options": ["Japan", "Philippines", "Spain"]}}}),
    );
    script_settle(&script, 5);

    engine
        .perform(&BrowserCommand::Fill {
            at: Point { x: 538, y: 19 },
            node: NodeKey::new("4:1"),
            text: "spain".into(),
        })
        .expect("performs");

    assert_eq!(clicks(&script), 0);
    let call = &script.params_of("Runtime.callFunctionOn")[0];
    assert_eq!(call["objectId"], "country");
    assert_eq!(call["arguments"], json!([{"value": "spain"}]));
    let script_text = call["functionDeclaration"].as_str().expect("a function");
    assert!(
        script_text.contains("'input'") && script_text.contains("'change'"),
        "{script_text}"
    );
    assert_eq!(
        engine.outcome(),
        Some("the field now holds \u{201c}Spain\u{201d}")
    );
}

#[test]
fn a_select_with_no_single_matching_option_lists_the_options() {
    let (script, mut engine) = engine_after_read();
    script.on("DOM.describeNode", json!({"node": {"nodeName": "SELECT"}}));
    script_select_checks(&script);
    script.on(
        "DOM.resolveNode",
        json!({"object": {"objectId": "country"}}),
    );
    script.on(
        "Runtime.callFunctionOn",
        json!({"result": {"type": "object", "value": {"set": false, "options": ["Japan", "Philippines", "Spain"]}}}),
    );
    script_settle(&script, 3);

    engine
        .perform(&BrowserCommand::Fill {
            at: Point { x: 538, y: 19 },
            node: NodeKey::new("4:1"),
            text: "France".into(),
        })
        .expect("performs");

    assert_eq!(
        engine.outcome(),
        Some(
            "nothing was chosen: no single option matches \u{201c}France\u{201d}; the options are Japan, Philippines, Spain"
        )
    );
}

/// A date or time input is set whole, in its own format, without a tap: its
/// segments take keys one at a time, in an order that differs by locale.
#[test]
fn a_date_input_is_set_by_its_value_without_a_tap() {
    let (script, mut engine) = engine_after_read();
    script.on(
        "DOM.describeNode",
        json!({"node": {"nodeName": "INPUT", "attributes": ["type", "datetime-local", "name", "until"]}}),
    );
    script_select_checks(&script);
    script.on("DOM.resolveNode", json!({"object": {"objectId": "until"}}));
    script.on(
        "Runtime.callFunctionOn",
        json!({"result": {"type": "object", "value": {"set": true, "value": "2030-01-01T00:00", "type": "datetime-local"}}}),
    );
    script_settle(&script, 5);

    engine
        .perform(&BrowserCommand::Fill {
            at: Point { x: 538, y: 19 },
            node: NodeKey::new("4:1"),
            text: "2030-01-01T00:00".into(),
        })
        .expect("performs");

    assert_eq!(clicks(&script), 0);
    let call = &script.params_of("Runtime.callFunctionOn")[0];
    assert_eq!(call["objectId"], "until");
    assert_eq!(call["functionDeclaration"], input::SET_VALUE);
    assert_eq!(call["arguments"], json!([{"value": "2030-01-01T00:00"}]));
    assert_eq!(
        engine.outcome(),
        Some("the field now holds \u{201c}2030-01-01T00:00\u{201d}")
    );
}

/// A value the input cannot hold is refused by the input itself, which then
/// holds nothing; the run is told the form it takes.
#[test]
fn a_date_input_given_another_format_says_the_one_it_takes() {
    let (script, mut engine) = engine_after_read();
    script.on(
        "DOM.describeNode",
        json!({"node": {"nodeName": "INPUT", "attributes": ["type", "datetime-local"]}}),
    );
    script_select_checks(&script);
    script.on("DOM.resolveNode", json!({"object": {"objectId": "until"}}));
    script.on(
        "Runtime.callFunctionOn",
        json!({"result": {"type": "object", "value": {"set": false, "type": "datetime-local"}}}),
    );
    script_settle(&script, 3);

    engine
        .perform(&BrowserCommand::Fill {
            at: Point { x: 538, y: 19 },
            node: NodeKey::new("4:1"),
            text: "1 Jan 2030".into(),
        })
        .expect("performs");

    assert_eq!(
        engine.outcome(),
        Some(
            "nothing was set: \u{201c}1 Jan 2030\u{201d} is not a datetime-local value; it takes the form 2030-01-31T09:00"
        )
    );
}

#[test]
fn submit_presses_enter() {
    let (script, mut engine) = engine_after_read();
    script
        .on("Input.dispatchKeyEvent", json!({}))
        .on("Input.dispatchKeyEvent", json!({}));
    script_settle(&script, 3);

    engine.perform(&BrowserCommand::Submit).expect("performs");

    assert_eq!(
        without_ids(command_traffic(&script)),
        [
            json!({"method": "Input.dispatchKeyEvent", "params": {"type": "keyDown", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13, "text": "\r"}, "sessionId": SESSION}),
            json!({"method": "Input.dispatchKeyEvent", "params": {"type": "keyUp", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13}, "sessionId": SESSION}),
        ]
    );
}

/// While its tab is hidden (another tab in front, or its window minimised or
/// covered), Chrome holds a pointer move unanswered until the tab is shown,
/// though it answers a press and a release at once. A move with no answer
/// does not stop the click.
#[test]
fn a_press_whose_pointer_move_gets_no_answer_still_clicks() {
    let (script, mut engine) = engine_after_read();
    script.on("Page.getFrameTree", signup::load("frame-tree"));
    script.on("DOM.getNodeForLocation", json!({"backendNodeId": 2}));
    script.answer("Input.dispatchMouseEvent", Answer::Silence);
    script_settle(&script, 4);

    engine
        .perform(&BrowserCommand::Press {
            at: Point { x: 120, y: 19 },
            node: email(),
        })
        .expect("a move with no answer is not an error");

    let kinds: Vec<Value> = script
        .params_of("Input.dispatchMouseEvent")
        .iter()
        .map(|p| p["type"].clone())
        .collect();
    assert_eq!(kinds, ["mouseMoved", "mousePressed", "mouseReleased"]);
    assert!(!engine.refused());
}

/// A press Chrome does not answer in time ends the step with an outcome that
/// says so, never the run.
#[test]
fn a_press_chrome_does_not_answer_is_an_outcome() {
    let (script, mut engine) = engine_after_read();
    script.on("Page.getFrameTree", signup::load("frame-tree"));
    script.on("DOM.getNodeForLocation", json!({"backendNodeId": 2}));
    script.on("Input.dispatchMouseEvent", json!({}));
    script.answer("Input.dispatchMouseEvent", Answer::Silence);
    script_settle(&script, 4);

    engine
        .perform(&BrowserCommand::Press {
            at: Point { x: 120, y: 19 },
            node: email(),
        })
        .expect("a press with no answer is not an error");

    assert_eq!(
        engine.outcome(),
        Some("the tap was sent, but Chrome did not confirm it in time")
    );
    assert!(!engine.refused(), "the tap was sent, so it was not refused");
}

/// Chrome holds a mouse wheel for a hidden tab until the tab is shown, and
/// only then scrolls and answers. The step ends with that as its outcome,
/// and the run goes on.
#[test]
fn a_scroll_chrome_holds_is_an_outcome_not_an_error() {
    let (script, mut engine) = engine_after_read();
    script.answer("Input.dispatchMouseEvent", Answer::Silence);
    script_settle(&script, 3);

    engine
        .perform(&BrowserCommand::Scroll(Direction::Down))
        .expect("a scroll with no answer is not an error");

    assert_eq!(
        engine.outcome(),
        Some(
            "Chrome has not scrolled yet: it holds a scroll while the tab is hidden behind \
             another tab or window, and makes it once the tab is shown"
        )
    );
}

/// Keys Chrome does not answer in time are an outcome too.
#[test]
fn a_submit_chrome_does_not_answer_is_an_outcome() {
    let (script, mut engine) = engine_after_read();
    script.answer("Input.dispatchKeyEvent", Answer::Silence);
    script_settle(&script, 3);

    engine
        .perform(&BrowserCommand::Submit)
        .expect("keys with no answer are not an error");

    assert_eq!(
        engine.outcome(),
        Some("the keys were sent, but Chrome did not confirm them in time")
    );
}

/// A scroll is a wheel at the viewport's centre, of most of its height
/// (657 CSS pixels tall here).
#[test]
fn a_scroll_is_a_wheel_of_most_of_the_viewport() {
    let (script, mut engine) = engine_after_read();
    script.on("Input.dispatchMouseEvent", json!({}));
    script_settle(&script, 3);

    engine
        .perform(&BrowserCommand::Scroll(Direction::Down))
        .expect("performs");

    assert_eq!(
        without_ids(command_traffic(&script)),
        [
            json!({"method": "Input.dispatchMouseEvent", "params": {"type": "mouseWheel", "x": 640.0, "y": 329.0, "deltaX": 0, "deltaY": 526.0}, "sessionId": SESSION})
        ]
    );
}

#[test]
fn back_goes_to_the_previous_history_entry() {
    let (script, mut engine) = engine_after_read();
    script.on(
        "Page.getNavigationHistory",
        json!({"currentIndex": 1, "entries": [{"id": 5, "url": "https://example.test/"}, {"id": 6, "url": "http://127.0.0.1:52578/signup"}]}),
    );
    script.on("Page.navigateToHistoryEntry", json!({}));
    script_settle(&script, 0);

    engine.perform(&BrowserCommand::Back).expect("performs");

    assert_eq!(
        without_ids(command_traffic(&script)),
        [
            json!({"method": "Page.getNavigationHistory", "params": {}, "sessionId": SESSION}),
            json!({"method": "Page.navigateToHistoryEntry", "params": {"entryId": 5}, "sessionId": SESSION}),
        ]
    );
}

/// The navigation starts while the call is in flight; the settling waits for
/// its load, and the outcome names where the tab went.
#[test]
fn navigate_loads_the_address_and_reports_where_it_went() {
    let (script, mut engine) = engine_after_read();
    script.answer(
        "Page.navigate",
        Answer::EventsThen(
            vec![json!({"method": "Page.frameNavigated", "params": {"frame": {"id": signup::MAIN_FRAME, "loaderId": "L2", "url": "https://example.test/next?q=1"}}, "sessionId": SESSION})],
            Box::new(Answer::ThenEvents(
                Box::new(Answer::Result(json!({"frameId": signup::MAIN_FRAME, "loaderId": "L2"}))),
                vec![json!({"method": "Page.loadEventFired", "params": {"timestamp": 1.0}, "sessionId": SESSION})],
            )),
        ),
    );
    script.on(
        "Page.createIsolatedWorld",
        json!({"executionContextId": 42}),
    );
    script_settle(&script, 0);

    engine
        .perform(&BrowserCommand::Navigate(
            "https://example.test/next?q=1".into(),
        ))
        .expect("performs");

    assert_eq!(
        script.params_of("Page.navigate"),
        [json!({"url": "https://example.test/next?q=1"})]
    );
    assert_eq!(engine.outcome(), Some("navigated to https://example.test"));
    assert_eq!(
        script.params_of("Page.createIsolatedWorld").len(),
        1,
        "the new document needs a new world for its watch"
    );
    // Nothing more is asked of the page until its load has been seen: the
    // next request after the navigation comes after the load event.
    let order = script.order();
    let navigated = order
        .iter()
        .position(|e| e == "sent Page.navigate")
        .expect("navigated");
    let next_request = navigated
        + 1
        + order[navigated + 1..]
            .iter()
            .position(|e| e.starts_with("sent "))
            .expect("the page is asked something after navigating");
    let loaded = order
        .iter()
        .position(|e| e == "received Page.loadEventFired")
        .expect("the load is seen");
    assert!(
        loaded < next_request,
        "the page is asked nothing more until it has loaded: {order:?}"
    );
}

/// A tab opened for the run is made blank and then sent to its address the
/// way `navigate` sends one, so nothing is read until the page has loaded.
/// Created straight at its address, the tab was read before it had committed
/// its navigation: no address and no rows, on GitHub in attach mode.
#[test]
fn an_opened_tab_is_read_only_after_its_page_has_loaded() {
    let script = Script::new();
    script.on("Target.createTarget", json!({"targetId": signup::TARGET}));
    script_attach(&script);
    script.answer(
        "Page.navigate",
        Answer::EventsThen(
            vec![json!({"method": "Page.frameNavigated", "params": {"frame": {"id": signup::MAIN_FRAME, "loaderId": "L2", "url": "https://example.test/signup"}}, "sessionId": SESSION})],
            Box::new(Answer::ThenEvents(
                Box::new(Answer::Result(json!({"frameId": signup::MAIN_FRAME, "loaderId": "L2"}))),
                vec![json!({"method": "Page.loadEventFired", "params": {"timestamp": 1.0}, "sessionId": SESSION})],
            )),
        ),
    );
    script.on(
        "Page.createIsolatedWorld",
        json!({"executionContextId": 42}),
    );
    script_settle(&script, 0);
    script_read(&script);

    let mut engine = CdpEngine::open(script.clone(), "https://example.test/signup").expect("opens");
    engine.read().expect("reads");

    assert_eq!(
        script.params_of("Target.createTarget"),
        [json!({"url": "about:blank"})]
    );
    assert_eq!(
        script.params_of("Page.navigate"),
        [json!({"url": "https://example.test/signup"})]
    );
    let order = script.order();
    let loaded = order
        .iter()
        .position(|e| e == "received Page.loadEventFired")
        .expect("the load is seen");
    let first_read = order
        .iter()
        .position(|e| e == "sent Accessibility.getFullAXTree")
        .expect("the page is read");
    assert!(loaded < first_read, "read before its load: {order:?}");
}

/// A tab opened by an owned tab is owned too, and can then be switched to:
/// activated, attached with Page enabled, and driven from then on.
#[test]
fn a_tab_the_page_opens_is_reported_and_can_be_switched_to() {
    let (script, mut engine) = engine_after_read();
    script_press_email(
        &script,
        Answer::EventsThen(
            vec![
                json!({"method": "Target.targetCreated", "params": {"targetInfo": {"targetId": "T2", "type": "page", "title": "Results", "url": "https://example.test/results", "attached": false, "openerId": signup::TARGET, "canAccessOpener": false}}}),
            ],
            Box::new(Answer::Result(json!({}))),
        ),
    );
    script_settle(&script, 3);

    engine
        .perform(&BrowserCommand::Press {
            at: Point { x: 120, y: 19 },
            node: email(),
        })
        .expect("performs");
    assert_eq!(engine.outcome(), Some("opened a new tab: Results"));

    script.clear_sent();
    script.on("Target.activateTarget", json!({}));
    script.on("Target.attachToTarget", json!({"sessionId": "S2"}));
    script.on("Page.enable", json!({}));
    script.on("Page.createIsolatedWorld", json!({"executionContextId": 7}));
    script.on(
        "Runtime.callFunctionOn",
        json!({"result": {"type": "object", "value": {"quiet": 500, "mutations": 0}}}),
    );

    engine
        .perform(&BrowserCommand::SwitchTab(TabKey::new("T2")))
        .expect("switches");

    assert_eq!(
        without_ids(command_traffic(&script))[..4],
        [
            json!({"method": "Target.activateTarget", "params": {"targetId": "T2"}}),
            json!({"method": "Target.attachToTarget", "params": {"targetId": "T2", "flatten": true}}),
            json!({"method": "Page.enable", "params": {}, "sessionId": "S2"}),
            json!({"method": "Target.detachFromTarget", "params": {"sessionId": SESSION}}),
        ]
    );
    assert_eq!(engine.current_tab(), TabKey::new("T2"));
}

#[test]
fn switching_to_a_tab_the_run_does_not_own_is_refused() {
    let (_script, mut engine) = engine_after_read();

    let error = engine
        .perform(&BrowserCommand::SwitchTab(TabKey::new(
            "E8DD778F620BA08560C3270923315360",
        )))
        .expect_err("not owned");

    assert!(
        error.to_string().contains("not one this run owns"),
        "{error}"
    );
}

/// Settling waits for the DOM to go quiet in an isolated world, so the page's
/// scripts cannot see the watch; with no change at all, the outcome says so.
#[test]
fn settling_waits_for_quiet_in_an_isolated_world_and_reports_no_change() {
    let (script, mut engine) = engine_after_read();
    script_settle(&script, 3);

    engine.perform(&BrowserCommand::Settle).expect("settles");

    let watch = &script.params_of("Runtime.callFunctionOn")[0];
    assert_eq!(watch["executionContextId"], 41);
    assert_eq!(watch["awaitPromise"], true);
    assert!(
        watch["functionDeclaration"]
            .as_str()
            .is_some_and(|e| e.contains("MutationObserver"))
    );
    assert_eq!(engine.outcome(), Some("nothing changed"));
    assert_eq!(engine.quiet_for_ms(), Some(120));
}

#[test]
fn a_page_that_changed_in_place_reports_no_line() {
    let (script, mut engine) = engine_after_read();
    script_settle(&script, 9);

    engine.perform(&BrowserCommand::Settle).expect("settles");

    assert_eq!(engine.outcome(), None);
}

/// Dropping the engine leaves the tab as it was: it detaches and goes.
#[test]
fn dropping_the_engine_detaches_from_the_tab() {
    let (script, engine) = engine_after_read();

    drop(engine);

    assert_eq!(
        without_ids(script.sent()),
        [json!({"method": "Target.detachFromTarget", "params": {"sessionId": SESSION}})]
    );
}

/// A modal's rows are what the reader offers, and it finds them as the nodes
/// after the dialog. A control inside the dialog drawn on a layer of its own
/// must still come before page nodes painted between the two.
#[test]
fn a_dialogs_nodes_follow_it_even_when_painted_later() {
    // Document order: dialog (backend 3), its button (4), then a page link (5).
    // Paint order: dialog 2, page link 4, the dialog's button 6.
    let snapshot = json!({
        "strings": ["", "#document", "BODY", "DIV", "BUTTON", "A", "Modal page"],
        "documents": [{
            "title": 6, "frameId": 0, "scrollOffsetX": 0, "scrollOffsetY": 0,
            "nodes": {
                "parentIndex": [-1, 0, 1, 2, 1],
                "nodeName": [1, 2, 3, 4, 5],
                "backendNodeId": [1, 2, 3, 4, 5],
                "attributes": [[], [], [], [], []],
                "isClickable": {"index": [3, 4]},
                "contentDocumentIndex": {"index": [], "value": []}
            },
            "layout": {
                "nodeIndex": [0, 1, 2, 3, 4],
                "bounds": [[0, 0, 800, 600], [0, 0, 800, 600], [200, 100, 400, 300], [250, 300, 80, 30], [10, 10, 60, 20]],
                "paintOrders": [0, 1, 2, 6, 4],
                "clientRects": [[], [], [], [], []]
            }
        }]
    });
    let ax = json!({"nodes": [
        {"nodeId": "1", "ignored": false, "role": {"value": "RootWebArea"}, "name": {"value": "Modal page"}, "childIds": ["3", "5"], "backendDOMNodeId": 1},
        {"nodeId": "3", "ignored": false, "role": {"value": "dialog"}, "name": {"value": "Delete file"}, "parentId": "1", "childIds": ["4"], "backendDOMNodeId": 3,
         "properties": [{"name": "modal", "value": {"type": "boolean", "value": true}}]},
        {"nodeId": "4", "ignored": false, "role": {"value": "button"}, "name": {"value": "Delete"}, "parentId": "3", "childIds": [], "backendDOMNodeId": 4},
        {"nodeId": "5", "ignored": false, "role": {"value": "link"}, "name": {"value": "Behind"}, "parentId": "1", "childIds": [], "backendDOMNodeId": 5}
    ]});
    let raw = RawRead {
        frame_tree: json!({"frameTree": {"frame": {"id": "M", "loaderId": "L", "url": "https://example.test/"}}}),
        ax_trees: vec![("M".into(), ax)],
        snapshot,
        layout_metrics: json!({"cssVisualViewport": {"clientWidth": 800, "clientHeight": 600, "pageX": 0, "pageY": 0}}),
        targets: json!({"targetInfos": []}),
    };

    let read =
        translate(&raw, "M", &OwnedTabs::default(), &mut Loaders::default()).expect("translates");

    let names: Vec<&str> = read.nodes.iter().map(|n| &*n.name).collect();
    assert_eq!(names, ["Delete file", "Delete", "Behind"]);
    assert!(read.nodes[0].states.modal);
}

/// The owner's tabs are never the run's. A tab that was already open when the
/// run attached stays the owner's even when the protocol reports the start
/// tab as its opener, whether it is reported again as discovery starts or
/// later as it changes.
#[test]
fn a_tab_open_before_attaching_is_never_adopted() {
    const OWNERS: &str = "E8DD778F620BA08560C3270923315360";
    let owners_tab = |method: &str| {
        json!({
            "method": method,
            "params": {"targetInfo": {"targetId": OWNERS, "type": "page", "title": "Bank", "url": "https://bank.example.test/", "attached": false, "openerId": signup::TARGET, "canAccessOpener": false}},
        })
    };
    let script = Script::new();
    script.on("Target.getTargets", signup::load("targets"));
    script.answer(
        "Target.setDiscoverTargets",
        Answer::EventsThen(
            vec![owners_tab("Target.targetCreated")],
            Box::new(Answer::Result(json!({}))),
        ),
    );
    script.on("Target.attachToTarget", json!({"sessionId": SESSION}));
    script.on("Page.enable", json!({}));
    script_read(&script);
    let mut engine =
        CdpEngine::attach(script.clone(), &TabKey::new(signup::TARGET), false).expect("attaches");
    engine.read().expect("reads");

    script_press_email(
        &script,
        Answer::EventsThen(
            vec![owners_tab("Target.targetInfoChanged")],
            Box::new(Answer::Result(json!({}))),
        ),
    );
    script_settle(&script, 3);
    engine
        .perform(&BrowserCommand::Press {
            at: Point { x: 120, y: 19 },
            node: email(),
        })
        .expect("performs");

    assert_ne!(engine.outcome(), Some("opened a new tab: Bank"));
    script_read(&script);
    let read = engine.read().expect("reads");
    assert!(
        read.tabs.iter().all(|tab| tab.key.as_str() != OWNERS),
        "the owner's tab is not the run's: {:?}",
        read.tabs
    );
}

/// Discovery's report of a tab already open can come after its reply, with
/// nothing to tell it from a tab just created. That the tab was listed before
/// discovery started is what keeps it the owner's.
#[test]
fn a_tab_listed_before_discovery_stays_the_owners_when_reported_late() {
    const OWNERS: &str = "E8DD778F620BA08560C3270923315360";
    let script = Script::new();
    script.on("Target.getTargets", signup::load("targets"));
    script.answer(
        "Target.setDiscoverTargets",
        Answer::ThenEvents(
            Box::new(Answer::Result(json!({}))),
            vec![json!({
                "method": "Target.targetCreated",
                "params": {"targetInfo": {"targetId": OWNERS, "type": "page", "title": "Bank", "url": "https://bank.example.test/", "attached": false, "openerId": signup::TARGET, "canAccessOpener": false}},
            })],
        ),
    );
    script.on("Target.attachToTarget", json!({"sessionId": SESSION}));
    script.on("Page.enable", json!({}));
    script_read(&script);
    let mut engine =
        CdpEngine::attach(script.clone(), &TabKey::new(signup::TARGET), false).expect("attaches");
    let read = engine.read().expect("reads");

    assert!(
        script
            .order()
            .contains(&"received Target.targetCreated".to_owned()),
        "the late report was taken: {:?}",
        script.order()
    );
    assert!(
        read.tabs.iter().all(|tab| tab.key.as_str() != OWNERS),
        "the owner's tab is not the run's: {:?}",
        read.tabs
    );
    assert_ne!(engine.outcome(), Some("opened a new tab: Bank"));
}

/// A tab the run's own tab opens after attaching is the run's.
#[test]
fn a_tab_created_after_attaching_by_the_start_tab_is_adopted() {
    let (script, mut engine) = engine_after_read();
    script_press_email(
        &script,
        Answer::EventsThen(
            vec![
                json!({"method": "Target.targetCreated", "params": {"targetInfo": {"targetId": "T9", "type": "page", "title": "Receipt", "url": "https://example.test/receipt", "attached": false, "openerId": signup::TARGET}}}),
            ],
            Box::new(Answer::Result(json!({}))),
        ),
    );
    script_settle(&script, 3);

    engine
        .perform(&BrowserCommand::Press {
            at: Point { x: 120, y: 19 },
            node: email(),
        })
        .expect("performs");

    assert_eq!(engine.outcome(), Some("opened a new tab: Receipt"));
}

/// The click-time checks of the country drop-down: the same document as the
/// read, and the drop-down itself at the point.
fn script_select_checks(script: &Script) {
    script.on("Page.getFrameTree", signup::load("frame-tree"));
    script.on("DOM.getNodeForLocation", json!({"backendNodeId": 4}));
}

/// A drop-down is checked as a tap is before its option is chosen: on a page
/// that has been replaced, the same node id may be another control.
#[test]
fn a_select_on_a_page_that_changed_is_not_set() {
    let (script, mut engine) = engine_after_read();
    script.on("DOM.describeNode", json!({"node": {"nodeName": "SELECT"}}));
    let mut tree = signup::load("frame-tree");
    tree["frameTree"]["frame"]["loaderId"] = json!("ANOTHER-LOADER");
    script.on("Page.getFrameTree", tree);
    script_settle(&script, 3);

    engine
        .perform(&BrowserCommand::Fill {
            at: Point { x: 538, y: 19 },
            node: NodeKey::new("4:1"),
            text: "spain".into(),
        })
        .expect("a refusal is not an error");

    assert!(
        script
            .params_of("Runtime.callFunctionOn")
            .iter()
            .all(|call| call["functionDeclaration"] != input::SELECT_OPTION),
        "no option was chosen"
    );
    assert_eq!(
        script.params_of("DOM.getNodeForLocation"),
        Vec::<Value>::new()
    );
    assert_eq!(
        engine.outcome(),
        Some("nothing was chosen: the page has changed since it was read")
    );
}

#[test]
fn a_covered_select_is_not_set() {
    let (script, mut engine) = engine_after_read();
    script.on("DOM.describeNode", json!({"node": {"nodeName": "SELECT"}}));
    script.on("Page.getFrameTree", signup::load("frame-tree"));
    script.on("DOM.getNodeForLocation", json!({"backendNodeId": 90}));
    script.on("DOM.resolveNode", json!({"object": {"objectId": "row"}}));
    script.on("DOM.resolveNode", json!({"object": {"objectId": "hit"}}));
    script.on(
        "Runtime.callFunctionOn",
        json!({"result": {"type": "object", "value": {"inside": false, "what": "div \u{201c}Accept all\u{201d}"}}}),
    );
    script_settle(&script, 3);

    engine
        .perform(&BrowserCommand::Fill {
            at: Point { x: 538, y: 19 },
            node: NodeKey::new("4:1"),
            text: "spain".into(),
        })
        .expect("a refusal is not an error");

    let scripts: Vec<String> = script
        .params_of("Runtime.callFunctionOn")
        .iter()
        .map(|p| {
            p["functionDeclaration"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect();
    assert!(
        scripts.iter().all(|f| !f.contains("selectedIndex")),
        "the option is not chosen: {scripts:?}"
    );
    assert_eq!(
        engine.outcome(),
        Some("nothing was chosen: div \u{201c}Accept all\u{201d} covers it")
    );
}

/// Chrome does not report a dialog that was open before the run attached,
/// and the tab answers nothing under it, not even enabling Page. Attaching
/// then says what is likely, as a read does.
#[test]
fn attaching_to_a_tab_that_does_not_answer_says_a_dialog_may_be_open() {
    let script = Script::new();
    script
        .on("Target.getTargets", signup::load("targets"))
        .on("Target.setDiscoverTargets", json!({}))
        .on("Target.attachToTarget", json!({"sessionId": SESSION}));
    script.answer("Page.enable", Answer::Silence);

    let Err(error) = CdpEngine::attach(script, &TabKey::new(signup::TARGET), false) else {
        panic!("the tab does not answer");
    };

    assert!(
        error
            .to_string()
            .contains("a JavaScript dialog may be open in this tab"),
        "{error}"
    );
}

/// A frame from another site runs in another process, and its tree cannot be
/// read through this tab's session. The read says how many were left out, so
/// the page is not taken for all there is.
#[test]
fn a_frame_that_cannot_be_read_is_counted() {
    let script = Script::new();
    script_attach(&script);
    script
        .on("Page.getFrameTree", signup::load("frame-tree"))
        .on("Accessibility.getFullAXTree", signup::load("ax-0"));
    script.answer(
        "Accessibility.getFullAXTree",
        Answer::Error("Frame with the given frameId is not found."),
    );
    script
        .on("DOMSnapshot.captureSnapshot", signup::load("snapshot"))
        .on("Page.getLayoutMetrics", signup::load("layout-metrics"))
        .on("Target.getTargets", signup::load("targets"));
    let mut engine =
        CdpEngine::attach(script.clone(), &TabKey::new(signup::TARGET), false).expect("attaches");

    let read = engine.read().expect("reads the rest");

    assert_eq!(read.unreadable_frames, 1);
    assert!(read.nodes.iter().all(|n| &*n.frame != signup::CHILD_FRAME));
}

// --- a tab let go of ---

/// Chrome lets go of the driven tab: the owner pressed Cancel on its
/// debugging bar, the tab closed or went somewhere extensions may not drive,
/// or the extension let go of it for leaving the allowed sites. The run is
/// told which, and every call after fails at once, sending nothing.
#[test]
fn a_tab_let_go_of_ends_every_call_with_the_reason() {
    for (reason, said) in [
        (
            json!({"reason": "canceled_by_user"}),
            "you pressed Cancel on Chrome's 'started debugging' bar; jev-pilot let go of every tab",
        ),
        (
            json!({"reason": "target_closed"}),
            "the tab was closed, or went to a page extensions may not drive",
        ),
        (
            // Chrome's own event, in attach and fresh mode, gives no reason,
            // and there no extension stands between the run and the tab.
            json!({}),
            "the tab was closed",
        ),
        (
            json!({"reason": "left_allowed_sites", "url": "https://elsewhere.test/account?x=1"}),
            "the tab went to https://elsewhere.test, which is not on the allowed sites",
        ),
        (
            json!({"reason": "render_process_gone"}),
            "Chrome let go of the tab: render_process_gone",
        ),
    ] {
        let (script, mut engine) = engine_after_read();
        let mut params = reason.clone();
        params["sessionId"] = SESSION.into();
        params["targetId"] = signup::TARGET.into();
        script.event(&json!({"method": "Target.detachedFromTarget", "params": params}));

        let first = engine.read().expect_err("let go of");
        assert_eq!(first.to_string(), said, "{reason}");
        script.clear_sent();
        let again = engine
            .perform(&BrowserCommand::Submit)
            .expect_err("still let go of");
        assert_eq!(again.to_string(), said, "{reason}");
        assert!(
            script.sent().is_empty(),
            "nothing is sent after: {:?}",
            script.methods()
        );
    }
}

/// A call waiting for its reply when the tab is let go of ends then, rather
/// than when its wait runs out.
#[test]
fn a_call_in_flight_ends_when_its_tab_is_let_go_of() {
    let (script, mut engine) = engine_after_read();
    script.answer(
        "Page.getFrameTree",
        Answer::EventsThen(
            vec![json!({"method": "Target.detachedFromTarget", "params": {"sessionId": SESSION, "targetId": signup::TARGET, "reason": "target_closed"}})],
            Box::new(Answer::Silence),
        ),
    );
    let started = std::time::Instant::now();
    let error = engine.read().expect_err("let go of");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(
        error.to_string(),
        "the tab was closed, or went to a page extensions may not drive"
    );
}

/// Another tab's session being let go of leaves the driven tab as it was.
#[test]
fn another_session_let_go_of_leaves_the_tab_alone() {
    let (script, mut engine) = engine_after_read();
    script.event(&json!({"method": "Target.detachedFromTarget", "params": {"sessionId": "OTHER", "targetId": "T2", "reason": "target_closed"}}));
    script_read(&script);
    engine.read().expect("still reads");
}

// --- page scripts ---

use jev_pilot::browser::input;

/// The extension lets a page script through only when it is, byte for byte,
/// one of the engine's own, so no script is built with numbers in it: the
/// quiet watch after a command is a fixed declaration given its window and
/// cap as arguments, run in the isolated world.
#[test]
fn the_quiet_watch_is_a_fixed_script_given_its_numbers() {
    let (script, mut engine) = engine_after_read();
    script_settle(&script, 3);

    engine.perform(&BrowserCommand::Submit).expect("performs");

    let calls = script.params_of("Runtime.callFunctionOn");
    let watch = calls
        .iter()
        .find(|c| c["functionDeclaration"] == input::QUIET_WITHIN)
        .expect("the watch is called");
    assert_eq!(watch["arguments"], json!([{"value": 100}, {"value": 3000}]));
    assert_eq!(watch["executionContextId"], 41);
    assert_eq!(watch["awaitPromise"], true);
    assert_eq!(script.params_of("Runtime.evaluate"), Vec::<Value>::new());
}

/// A read samples how long the page has been quiet with a fixed script too.
#[test]
fn a_read_samples_the_quiet_with_a_fixed_script() {
    let (script, mut engine) = engine_after_read();
    script_read(&script);
    engine.read().expect("reads");
    let calls = script.params_of("Runtime.callFunctionOn");
    assert!(
        calls
            .iter()
            .any(|c| c["functionDeclaration"] == input::QUIET_NOW && c["arguments"] == json!([])),
        "{calls:?}"
    );
    assert_eq!(script.params_of("Runtime.evaluate"), Vec::<Value>::new());
}

/// Every script the engine sends a page is on the one list the extension's
/// allow list is checked against: those in a read and a submit, and those in
/// every recorded conversation through the extension.
#[test]
fn every_script_the_engine_sends_is_on_the_list() {
    let (script, mut engine) = engine_after_read();
    script_read(&script);
    engine.read().expect("reads");
    script_settle(&script, 3);
    engine.perform(&BrowserCommand::Submit).expect("performs");
    let mut sent: Vec<String> = script
        .params_of("Runtime.callFunctionOn")
        .iter()
        .filter_map(|c| c["functionDeclaration"].as_str().map(ToOwned::to_owned))
        .collect();

    let fixtures = format!("{}/tests/fixtures/extension", env!("CARGO_MANIFEST_DIR"));
    for entry in std::fs::read_dir(&fixtures).expect("the recordings") {
        let path = entry.expect("an entry").path();
        // The refusals recording sends a script that is not the engine's on
        // purpose, to be refused.
        if path.extension().and_then(|e| e.to_str()) != Some("json")
            || path.file_stem().and_then(|e| e.to_str()) == Some("refusals")
        {
            continue;
        }
        let frames: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read")).expect("JSON");
        for frame in frames.as_array().into_iter().flatten() {
            let request = &frame["frame"];
            if frame["from"] == "run"
                && request["method"] == "Runtime.callFunctionOn"
                && let Some(declaration) = request["params"]["functionDeclaration"].as_str()
            {
                sent.push(declaration.to_owned());
            }
        }
    }

    assert!(sent.len() > 2, "scripts were sent: {sent:?}");
    for declaration in &sent {
        assert!(
            input::PAGE_SCRIPTS.contains(&declaration.as_str()),
            "not on the list: {declaration}"
        );
    }
    let mut unique = input::PAGE_SCRIPTS.to_vec();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), input::PAGE_SCRIPTS.len(), "each script once");
}

// --- driving through the extension ---

/// The bridge as a run meets it, with the extension behind the host played
/// by a function from each request to the frames that answer it. Every frame
/// that crosses, either way, is logged as `{from, to, frame}`: the recorded
/// conversations in `tests/fixtures/extension/` are these logs.
mod through_the_extension {
    use jev_pilot::browser::bridge::{self, ByteOrder};
    use serde_json::{Value, json};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io::{self, Read, Write};
    use std::rc::Rc;

    pub type Log = Rc<RefCell<Vec<Value>>>;
    type Answer = Box<dyn FnMut(&Value) -> Vec<Value>>;

    pub struct Bridge {
        log: Log,
        hello: Value,
        answer: Answer,
        to_run: VecDeque<u8>,
        from_run: Vec<u8>,
    }

    pub const NONCE: &str = "6a65762d70696c6f742d6272696467652d6e6f6e63652d666f722d746573747";

    impl Bridge {
        /// A host whose extension says `hello`, and answers with `answer`.
        pub fn new(hello: Value, answer: impl FnMut(&Value) -> Vec<Value> + 'static) -> Self {
            let log: Log = Rc::default();
            let mut said = hello.clone();
            said["type"] = "hello".into();
            log.borrow_mut()
                .push(json!({"from": "extension", "to": "host", "frame": said}));
            let mut bridge = Self {
                log,
                hello,
                answer: Box::new(answer),
                to_run: VecDeque::new(),
                from_run: Vec::new(),
            };
            bridge.tell_run(&json!({"type": "nonce", "nonce": NONCE}), "host");
            bridge
        }

        pub fn log(&self) -> Log {
            Rc::clone(&self.log)
        }

        fn tell_run(&mut self, frame: &Value, from: &str) {
            self.log
                .borrow_mut()
                .push(json!({"from": from, "to": "run", "frame": frame}));
            self.to_run.extend(bridge::encode(
                frame.to_string().as_bytes(),
                ByteOrder::Little,
            ));
        }

        fn heard(&mut self, frame: &Value) {
            if frame["type"] == "echo" {
                self.log
                    .borrow_mut()
                    .push(json!({"from": "run", "to": "host", "frame": frame}));
                self.log.borrow_mut().push(json!({"from": "host", "to": "extension", "frame": {
                    "type": "run_started", "pid": 4242, "goal": frame["goal"], "sites": frame["sites"],
                }}));
                let mut ready = self.hello.clone();
                ready["type"] = "ready".into();
                ready["host_version"] = "0.2.0".into();
                self.tell_run(&ready, "host");
            } else {
                self.log
                    .borrow_mut()
                    .push(json!({"from": "run", "to": "extension", "frame": frame}));
                for answer in (self.answer)(frame) {
                    self.tell_run(&answer, "extension");
                }
            }
        }
    }

    impl Read for Bridge {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.to_run.is_empty() {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let n = buf.len().min(self.to_run.len());
            for (slot, byte) in buf.iter_mut().zip(self.to_run.drain(..n)) {
                *slot = byte;
            }
            Ok(n)
        }
    }

    impl Write for Bridge {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.from_run.extend_from_slice(buf);
            loop {
                let mut reader = &self.from_run[..];
                let Ok(Some(frame)) = bridge::decode(&mut reader, ByteOrder::Little) else {
                    break;
                };
                let used = self.from_run.len() - reader.len();
                self.from_run.drain(..used);
                self.heard(&serde_json::from_slice(&frame).expect("the run writes JSON"));
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// When the run's channel closes, the host tells the extension to let go
    /// of every tab the run held.
    impl Drop for Bridge {
        fn drop(&mut self) {
            self.log
                .borrow_mut()
                .push(json!({"from": "host", "to": "extension", "frame": {"type": "release"}}));
        }
    }

    /// The extension's hello, unpaused, with an empty site list.
    pub fn hello() -> Value {
        json!({
            "protocol": 1, "extension_version": "0.2.0", "product": "Chrome/158.0.7400.12",
            "paused": false, "policy": {"sites": [], "owner_tabs": "group"},
        })
    }

    /// The conversation `name` as recorded, compared with `log`. With
    /// `JEV_PILOT_RECORD` set, the log is written as the recording instead;
    /// without it, a recording that is missing fails, rather than being
    /// written and passing.
    pub fn matches_recording(name: &str, log: &Log) {
        let path = format!(
            "{}/tests/fixtures/extension/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let frames = Value::Array(log.borrow().clone());
        if std::env::var_os("JEV_PILOT_RECORD").is_some() {
            let text = serde_json::to_string_pretty(&frames).expect("JSON") + "\n";
            std::fs::write(&path, text).expect("the recording is written");
            return;
        }
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| {
            panic!("no recording at {path} ({e}): record it with JEV_PILOT_RECORD=1")
        });
        let recorded: Value = serde_json::from_str(&text).expect("JSON");
        assert_eq!(frames, recorded, "the conversation differs from {path}");
    }
}

use jev_pilot::browser::extension::ExtensionWire;
use jev_pilot::browser::transport::Wire as _;
use through_the_extension::{Bridge, hello, matches_recording};

/// The sign-up page's tabs, as the extension lists them: the page targets of
/// the recorded browser, numbered.
fn signup_tabs() -> Value {
    let targets = signup::load("targets");
    let tabs: Vec<Value> = targets["targetInfos"]
        .as_array()
        .expect("targets")
        .iter()
        .filter(|t| t["type"] == "page")
        .zip(1..)
        .map(|(t, tab)| json!({"tab": tab, "target": t["targetId"], "url": t["url"], "title": t["title"]}))
        .collect();
    json!({"tabs": tabs})
}

/// The tab the sign-up page is in.
fn signup_tab() -> i64 {
    signup_tabs()["tabs"]
        .as_array()
        .expect("tabs")
        .iter()
        .find(|t| t["target"] == signup::TARGET)
        .and_then(|t| t["tab"].as_i64())
        .expect("the sign-up tab")
}

/// The extension in front of the recorded sign-up page: each request
/// answered as the real Chrome answered it over its websocket.
fn signup_extension(request: &Value) -> Vec<Value> {
    let id = &request["id"];
    let result = match request["op"].as_str() {
        Some("tabs") => signup_tabs(),
        Some("send") => match request["method"].as_str().unwrap_or_default() {
            "Page.getFrameTree" => signup::load("frame-tree"),
            "Accessibility.getFullAXTree" if request["params"]["frameId"] == signup::MAIN_FRAME => {
                signup::load("ax-0")
            }
            "Accessibility.getFullAXTree" => signup::load("ax-1"),
            "DOMSnapshot.captureSnapshot" => signup::load("snapshot"),
            "Page.getLayoutMetrics" => signup::load("layout-metrics"),
            "Page.createIsolatedWorld" => json!({"executionContextId": 41}),
            "Runtime.callFunctionOn" => {
                json!({"result": {"type": "object", "value": {"quiet": 250, "mutations": 3}}})
            }
            _ => json!({}),
        },
        _ => json!({}),
    };
    vec![json!({"type": "reply", "id": id, "result": result})]
}

/// Through the extension, the engine attaches to the tab and reads the same
/// page it reads over Chrome's own websocket from the same replies; then it
/// presses a row, which opens a tab, and switches to that tab.
#[test]
fn attaching_and_reading_through_the_extension_reads_the_same_page() {
    let (script, mut direct) = engine_after_read();
    script_read(&script);
    let over_websocket = direct.read().expect("reads");

    let bridge = Bridge::new(hello(), |request| {
        let mut answers = signup_extension(request);
        if is_send(request, "DOM.getNodeForLocation") {
            answers =
                vec![json!({"type": "reply", "id": request["id"], "result": {"backendNodeId": 2}})];
        }
        if is_send(request, "Input.dispatchMouseEvent")
            && request["params"]["type"] == "mouseReleased"
        {
            answers.push(json!({"type": "tab_created", "tab": 50, "target": "T50", "opener": signup_tab(), "url": "https://example.test/terms", "title": "Terms"}));
        }
        answers
    });
    let log = bridge.log();
    let wire = ExtensionWire::connect(bridge, "Sign up", &[]).expect("connects");
    let mut engine =
        CdpEngine::attach(wire, &TabKey::new(signup::TARGET), false).expect("attaches");
    let through_extension = engine.read().expect("reads");
    assert_eq!(through_extension, over_websocket);

    engine
        .perform(&BrowserCommand::Press {
            at: Point { x: 120, y: 19 },
            node: email(),
        })
        .expect("presses");
    assert_eq!(engine.outcome(), Some("opened a new tab: Terms"));
    engine
        .perform(&BrowserCommand::SwitchTab(TabKey::new("T50")))
        .expect("switches");
    assert_eq!(engine.current_tab(), TabKey::new("T50"));

    drop(engine);
    matches_recording("attach-and-read", &log);
    let frames = log.borrow();
    assert!(
        frames.iter().any(|f| f["frame"]
            == json!({"type": "request", "id": 3, "op": "attach", "tab": signup_tab()})),
        "the tab was attached by its tab id"
    );
}

/// Connect to the bridge in front of `answer`, as a run with no sites.
fn through(
    answer: impl FnMut(&Value) -> Vec<Value> + 'static,
) -> (ExtensionWire<Bridge>, through_the_extension::Log) {
    let bridge = Bridge::new(hello(), answer);
    let log = bridge.log();
    let wire = ExtensionWire::connect(bridge, "Sign up for an account", &[]).expect("connects");
    (wire, log)
}

/// A page event from the sign-up tab, as the extension forwards it.
fn tab_event(method: &str, params: &Value) -> Value {
    json!({"type": "cdp", "tab": signup_tab(), "method": method, "params": params})
}

/// Whether a request is a send of `method`.
fn is_send(request: &Value, method: &str) -> bool {
    request["op"] == "send" && request["method"] == method
}

/// The nonce, the echo with the run's goal, the host's notice to the
/// extension, and ready.
#[test]
fn the_handshake_through_the_extension() {
    let (wire, log) = through(signup_extension);
    assert_eq!(wire.hello().product, "Chrome/158.0.7400.12");
    drop(wire);
    matches_recording("handshake", &log);
}

/// A tab the run opens is created blank in the extension's profile, held,
/// and then sent to its address, whose load is waited for.
#[test]
fn opening_and_navigating_through_the_extension() {
    let (wire, log) = through(|request| {
        let id = &request["id"];
        if request["op"] == "create" {
            return vec![
                json!({"type": "reply", "id": id, "result": {"tab": 100, "target": "T100"}}),
            ];
        }
        // The tab just opened is listed with the rest, as Chrome lists it.
        if request["op"] == "tabs" {
            let mut tabs = signup_tabs();
            tabs["tabs"]
                .as_array_mut()
                .expect("tabs")
                .push(json!({"tab": 100, "target": "T100", "url": "about:blank", "title": ""}));
            return vec![json!({"type": "reply", "id": id, "result": tabs})];
        }
        if is_send(request, "Page.navigate") {
            let event = |method: &str, params: Value| json!({"type": "cdp", "tab": 100, "method": method, "params": params});
            return vec![
                event(
                    "Page.frameNavigated",
                    json!({"frame": {"id": "T100", "loaderId": "L2", "url": "https://example.test/signup"}}),
                ),
                json!({"type": "reply", "id": id, "result": {"frameId": "T100", "loaderId": "L2"}}),
                event("Page.loadEventFired", json!({"timestamp": 1.0})),
            ];
        }
        signup_extension(request)
    });

    let engine = CdpEngine::open(wire, "https://example.test/signup").expect("opens");

    assert_eq!(engine.outcome(), Some("navigated to https://example.test"));
    assert_eq!(engine.current_tab(), TabKey::new("T100"));
    drop(engine);
    matches_recording("open-and-navigate", &log);
}

/// A link that opens a tab: the extension reports the new tab with the held
/// tab as its opener, and the engine takes it for the run's.
#[test]
fn a_link_opening_a_tab_through_the_extension() {
    let (wire, log) = through(|request| {
        let mut answers = signup_extension(request);
        if is_send(request, "Input.dispatchKeyEvent") && request["params"]["type"] == "keyUp" {
            answers.push(json!({"type": "tab_created", "tab": 50, "target": "T50", "opener": signup_tab(), "url": "https://example.test/receipt", "title": "Receipt"}));
        }
        answers
    });
    let mut engine =
        CdpEngine::attach(wire, &TabKey::new(signup::TARGET), false).expect("attaches");

    engine.perform(&BrowserCommand::Submit).expect("performs");

    assert_eq!(engine.outcome(), Some("opened a new tab: Receipt"));
    drop(engine);
    matches_recording("link-opens-tab", &log);
}

/// An alert is accepted at once, through the extension like any command.
#[test]
fn an_alert_through_the_extension() {
    let (wire, log) = through(|request| {
        let mut answers = signup_extension(request);
        if is_send(request, "Input.dispatchKeyEvent") && request["params"]["type"] == "keyUp" {
            answers.insert(
                0,
                tab_event(
                    "Page.javascriptDialogOpening",
                    &json!({"type": "alert", "message": "Saved", "url": "https://example.test/"}),
                ),
            );
        }
        answers
    });
    let mut engine =
        CdpEngine::attach(wire, &TabKey::new(signup::TARGET), false).expect("attaches");

    engine.perform(&BrowserCommand::Submit).expect("performs");

    assert_eq!(engine.outcome(), Some("a dialog opened: Saved"));
    drop(engine);
    let frames = log.borrow().clone();
    assert!(
        frames
            .iter()
            .any(|f| f["frame"]["method"] == "Page.handleJavaScriptDialog"
                && f["frame"]["params"] == json!({"accept": true})),
        "the alert was accepted"
    );
    matches_recording("alert", &log);
}

/// A confirm is held for the run to answer, and while it is open the read is
/// the dialog alone.
#[test]
fn a_confirm_through_the_extension() {
    let (wire, log) = through(|request| {
        let mut answers = signup_extension(request);
        if is_send(request, "Input.dispatchKeyEvent") && request["params"]["type"] == "keyUp" {
            answers.insert(
                0,
                tab_event(
                    "Page.javascriptDialogOpening",
                    &json!({"type": "confirm", "message": "Really delete?", "url": "https://example.test/"}),
                ),
            );
        }
        answers
    });
    let mut engine =
        CdpEngine::attach(wire, &TabKey::new(signup::TARGET), false).expect("attaches");

    engine.perform(&BrowserCommand::Submit).expect("performs");
    let read = engine.read().expect("reads the dialog");

    assert_eq!(engine.outcome(), Some("a dialog opened: Really delete?"));
    assert_eq!(
        read.dialog.map(|d| d.message),
        Some("Really delete?".into())
    );
    drop(engine);
    matches_recording("confirm", &log);
}

/// The recorded browser's other tab, which is the owner's and outside the
/// jev-pilot group.
const OWNERS_TAB: &str = "E8DD778F620BA08560C3270923315360";

/// Each refusal the extension can give, on the call it refused, with its
/// code, in the extension's own words: the policy's own refusals (an owner's
/// tab outside the jev-pilot group, a site off the list, a method or script
/// the engine does not use, a page extensions may not drive, a pause), and
/// Chrome's (no such tab, an attach Chrome refuses, a command that fails).
#[test]
fn each_refusal_through_the_extension() {
    let signup = "http://127.0.0.1:52578";
    let refusals = [
        (
            4,
            "refused_tab",
            "put that tab in the 'jev-pilot' tab group first, so the run may use it".to_owned(),
        ),
        (
            5,
            "refused_site",
            "https://elsewhere.test is not on jev-pilot's allowed sites (`jev-pilot extension policy sites add https://elsewhere.test`)".to_owned(),
        ),
        (
            6,
            "refused_method",
            "Runtime.evaluate is not one jev-pilot uses".to_owned(),
        ),
        (
            7,
            "refused_script",
            "that page script is not one of jev-pilot's own".to_owned(),
        ),
        (
            8,
            "refused_page",
            "Chrome does not let extensions drive chrome://settings".to_owned(),
        ),
        (
            9,
            "paused",
            "jev-pilot is paused in Chrome: resume it from the extension's toolbar button"
                .to_owned(),
        ),
        (10, "no_tab", "No tab with id: 1.".to_owned()),
        (
            11,
            "attach_failed",
            "Another debugger is already attached to the tab with id: 2.".to_owned(),
        ),
        (12, "chrome", "No node with given id found".to_owned()),
    ];
    let mut listed = hello();
    listed["policy"]["sites"] = json!([signup]);
    let status = |paused: bool| {
        let mut status = listed.clone();
        status["type"] = "status".into();
        status["paused"] = paused.into();
        status
    };
    let (pause, resume) = (status(true), status(false));
    let answers = refusals.clone();
    let bridge = Bridge::new(listed.clone(), move |request| {
        let id = request["id"].as_u64().unwrap_or_default();
        match answers.iter().find(|(at, ..)| *at == id) {
            Some((at, code, message)) => {
                let refused =
                    json!({"type": "reply", "id": at, "error": {"code": code, "message": message}});
                match *code {
                    "paused" => vec![pause.clone(), refused, resume.clone()],
                    _ => vec![refused],
                }
            }
            None => signup_extension(request),
        }
    });
    let log = bridge.log();
    let mut wire = ExtensionWire::connect(bridge, "Sign up for an account", &[signup.to_owned()])
        .expect("connects");

    let mut sent = |text: Value| {
        wire.send(&text.to_string()).expect("sends");
        let reply = wire
            .receive(Duration::from_millis(50))
            .expect("up")
            .expect("a reply");
        serde_json::from_str::<Value>(&reply).expect("JSON")
    };
    sent(json!({"id": 1, "method": "Target.getTargets", "params": {}}));
    let session = sent(json!({"id": 3, "method": "Target.attachToTarget", "params": {"targetId": signup::TARGET, "flatten": true}}))
        ["result"]["sessionId"]
        .clone();
    let calls = [
        json!({"id": 4, "method": "Target.attachToTarget", "params": {"targetId": OWNERS_TAB, "flatten": true}}),
        json!({"id": 5, "method": "Target.createTarget", "params": {"url": "https://elsewhere.test/"}}),
        json!({"id": 6, "method": "Runtime.evaluate", "params": {"expression": "1"}, "sessionId": session}),
        json!({"id": 7, "method": "Runtime.callFunctionOn", "params": {"functionDeclaration": "function () {}"}, "sessionId": session}),
        json!({"id": 8, "method": "Page.navigate", "params": {"url": "chrome://settings"}, "sessionId": session}),
        json!({"id": 9, "method": "DOM.getDocument", "params": {}, "sessionId": session}),
        json!({"id": 10, "method": "Target.activateTarget", "params": {"targetId": OWNERS_TAB}}),
        json!({"id": 11, "method": "Target.attachToTarget", "params": {"targetId": signup::TARGET, "flatten": true}}),
        json!({"id": 12, "method": "DOM.resolveNode", "params": {"backendNodeId": 999_999}, "sessionId": session}),
    ];
    for (call, (_, code, message)) in calls.into_iter().zip(refusals) {
        let reply = sent(call);
        assert_eq!(reply["error"]["data"], code, "{reply}");
        assert_eq!(reply["error"]["message"], message.as_str(), "{reply}");
    }
    drop(wire);
    matches_recording("refusals", &log);
}

/// A paused extension turns the run away before it does anything.
#[test]
fn a_paused_extension_turns_the_run_away() {
    let mut paused = hello();
    paused["paused"] = true.into();
    let bridge = Bridge::new(paused, signup_extension);
    let log = bridge.log();
    let refused = ExtensionWire::connect(bridge, "Sign up for an account", &[])
        .err()
        .expect("paused");
    assert_eq!(
        refused.to_string(),
        "jev-pilot is paused in Chrome: resume it from the extension's toolbar button"
    );
    matches_recording("pause", &log);
}

/// The owner presses Cancel on Chrome's debugging bar mid-run: the extension
/// reports the tab let go of, and the run ends saying so.
#[test]
fn cancel_on_the_bar_through_the_extension() {
    let (wire, log) = through(|request| {
        if is_send(request, "Input.dispatchKeyEvent") {
            return vec![
                json!({"type": "detached", "tab": signup_tab(), "reason": "canceled_by_user"}),
            ];
        }
        signup_extension(request)
    });
    let mut engine =
        CdpEngine::attach(wire, &TabKey::new(signup::TARGET), false).expect("attaches");

    let error = engine
        .perform(&BrowserCommand::Submit)
        .expect_err("let go of");

    assert_eq!(
        error.to_string(),
        "you pressed Cancel on Chrome's 'started debugging' bar; jev-pilot let go of every tab"
    );
    drop(engine);
    matches_recording("cancel", &log);
}

/// When the run goes, it lets go of its tab, and the host tells the
/// extension to let go of everything the run held.
#[test]
fn release_through_the_extension() {
    let (wire, log) = through(signup_extension);
    let engine = CdpEngine::attach(wire, &TabKey::new(signup::TARGET), false).expect("attaches");
    drop(engine);
    let frames = log.borrow().clone();
    let last: Vec<&Value> = frames.iter().rev().take(3).collect();
    assert_eq!(last[0]["frame"], json!({"type": "release"}));
    assert_eq!(last[0]["to"], "extension");
    assert_eq!(last[2]["frame"]["op"], "detach");
    matches_recording("release", &log);
}

/// The bridge, with its writes failing once `fail` holds an error kind: the
/// host gone, as a run sees it when it next writes.
struct Failing {
    bridge: Bridge,
    fail: std::rc::Rc<std::cell::Cell<Option<std::io::ErrorKind>>>,
}

impl std::io::Read for Failing {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.bridge.read(buf)
    }
}

impl std::io::Write for Failing {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self.fail.get() {
            Some(kind) => Err(kind.into()),
            None => self.bridge.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A host that has gone shows as Chrome having quit, however the OS words a
/// write to a closed channel.
#[test]
fn a_write_to_a_host_that_has_gone_says_chrome_may_have_quit() {
    use std::io::ErrorKind;
    for kind in [
        ErrorKind::BrokenPipe,
        ErrorKind::ConnectionReset,
        ErrorKind::ConnectionAborted,
        ErrorKind::UnexpectedEof,
    ] {
        let fail = std::rc::Rc::new(std::cell::Cell::new(None));
        let stream = Failing {
            bridge: Bridge::new(hello(), signup_extension),
            fail: std::rc::Rc::clone(&fail),
        };
        let mut wire = ExtensionWire::connect(stream, "Sign up", &[]).expect("connects");
        fail.set(Some(kind));
        let error = wire
            .send(&json!({"id": 1, "method": "Target.getTargets"}).to_string())
            .expect_err("the host is gone");
        assert_eq!(
            error.to_string(),
            "the connection to Chrome's jev-pilot extension dropped: Chrome may have quit",
            "{kind:?}"
        );
    }
}

/// A command over Chrome's 1 MiB limit ends the run in the failure table's
/// words, not as a misbehaving websocket.
#[test]
fn a_command_too_large_for_chrome_says_so() {
    let (mut wire, _) = through(signup_extension);
    let text = "x".repeat(1 << 20);
    let error = wire
        .send(
            &json!({"id": 1, "method": "Target.createTarget", "params": {"url": format!("https://example.test/{text}")}})
                .to_string(),
        )
        .expect_err("too large");
    assert_eq!(
        error.to_string(),
        "that command is too large to pass to Chrome (over 1 MiB)"
    );
}

/// A message the run cannot read, or does not know, is passed over: a newer
/// extension's event, or one missing a field, does not end the run.
#[test]
fn a_message_the_run_cannot_read_is_passed_over() {
    let (mut wire, _) = through(|request| {
        let mut answers = vec![
            json!({"type": "tab_created", "tab": 51, "url": "about:blank", "title": ""}),
            json!({"type": "something_new", "tab": 51}),
        ];
        answers.extend(signup_extension(request));
        answers
    });
    wire.send(&json!({"id": 1, "method": "Target.getTargets"}).to_string())
        .expect("sent");
    let reply: Value = serde_json::from_str(
        &wire
            .receive(std::time::Duration::from_secs(1))
            .expect("read")
            .expect("a reply"),
    )
    .expect("JSON");
    assert_eq!(reply["id"], 1, "{reply}");
}

/// One tab the extension cannot describe does not hide the others.
#[test]
fn a_tab_listed_without_a_target_leaves_the_others_listed() {
    let (mut wire, _) = through(|request| {
        vec![
            json!({"type": "reply", "id": request["id"], "result": {"tabs": [
                {"tab": 1, "url": "about:blank", "title": ""},
                {"tab": 2, "target": "T2", "url": "https://example.test/", "title": "Example"},
            ]}}),
        ]
    });
    wire.send(&json!({"id": 1, "method": "Target.getTargets"}).to_string())
        .expect("sent");
    let reply: Value = serde_json::from_str(
        &wire
            .receive(std::time::Duration::from_secs(1))
            .expect("read")
            .expect("a reply"),
    )
    .expect("JSON");
    let ids: Vec<&str> = reply["result"]["targetInfos"]
        .as_array()
        .expect("targets")
        .iter()
        .filter_map(|t| t["targetId"].as_str())
        .collect();
    assert_eq!(ids, ["T2"]);
}

/// A held tab closed before Chrome reports the debugger let go still ends
/// its session, so no call waits on a tab that is gone.
#[test]
fn a_held_tab_closed_ends_its_session() {
    let tab = signup_tab();
    let (mut wire, _) = through(move |request| {
        if request["op"] == "send" {
            return vec![json!({"type": "tab_removed", "tab": tab})];
        }
        signup_extension(request)
    });
    let ask = |wire: &mut ExtensionWire<Bridge>, call: Value| -> Vec<Value> {
        wire.send(&call.to_string()).expect("sent");
        let mut got = Vec::new();
        while let Some(text) = wire
            .receive(std::time::Duration::from_millis(50))
            .expect("read")
        {
            got.push(serde_json::from_str(&text).expect("JSON"));
        }
        got
    };
    ask(&mut wire, json!({"id": 1, "method": "Target.getTargets"}));
    let attached = ask(
        &mut wire,
        json!({"id": 2, "method": "Target.attachToTarget", "params": {"targetId": signup::TARGET, "flatten": true}}),
    );
    let session = attached
        .iter()
        .find(|m| m["id"] == 2)
        .and_then(|m| m["result"]["sessionId"].as_str())
        .expect("a session")
        .to_owned();
    let after = ask(
        &mut wire,
        json!({"id": 3, "method": "Page.enable", "sessionId": session}),
    );
    assert!(
        after
            .iter()
            .any(|m| m["method"] == "Target.detachedFromTarget"
                && m["params"]["sessionId"] == session.as_str()
                && m["params"]["reason"] == "target_closed"),
        "{after:?}"
    );
}

/// A host that answers the echo in a shape this run cannot read is a
/// version apart, not a squatter: the goal has gone, and the fix is the
/// install.
#[test]
fn a_garbled_answer_to_the_echo_says_to_install_again() {
    let mut skewed = hello();
    skewed.as_object_mut().expect("hello").remove("product");
    let error = ExtensionWire::connect(Bridge::new(skewed, signup_extension), "Sign up", &[])
        .err()
        .expect("refused");
    let said = error.to_string();
    assert!(said.contains("run the install again"), "{said}");
    assert!(!said.contains("nothing was sent"), "{said}");
}

/// A managed Chrome whose policy forbids debugging the page: the run ends
/// in the extension's words, which name the site.
#[test]
fn a_policy_that_forbids_debugging_ends_the_attach_saying_so() {
    let said = "this Chrome's policy does not let extensions debug https://bank.test";
    let (wire, _) = through(move |request| {
        if request["op"] == "attach" {
            return vec![
                json!({"type": "reply", "id": request["id"], "error": {"code": "attach_failed", "message": said}}),
            ];
        }
        signup_extension(request)
    });
    let error = CdpEngine::attach(wire, &TabKey::new(signup::TARGET), false)
        .err()
        .expect("refused");
    assert_eq!(error.to_string(), said);
}

/// A tab the extension opened without a target id cannot be named to the
/// engine, so the create fails rather than naming it "".
#[test]
fn a_tab_opened_without_a_target_id_is_an_error() {
    let (mut wire, _) = through(|request| {
        if request["op"] == "create" {
            return vec![json!({"type": "reply", "id": request["id"], "result": {"tab": 100}})];
        }
        signup_extension(request)
    });
    wire.send(
        &json!({"id": 1, "method": "Target.createTarget", "params": {"url": "about:blank"}})
            .to_string(),
    )
    .expect("sent");
    let reply: Value = serde_json::from_str(
        &wire
            .receive(std::time::Duration::from_secs(1))
            .expect("read")
            .expect("a reply"),
    )
    .expect("JSON");
    assert_eq!(reply["id"], 1, "{reply}");
    assert!(reply["error"]["message"].is_string(), "{reply}");
    assert!(reply.get("result").is_none(), "{reply}");
}

/// A field the page requires is marked so: a submit that does nothing while
/// one is empty was blocked by the browser's own check, and the run can say so.
#[test]
fn a_required_field_is_read_as_required() {
    let snapshot = json!({
        "strings": ["", "#document", "BODY", "INPUT", "Form"],
        "documents": [{
            "title": 4, "frameId": 0, "scrollOffsetX": 0, "scrollOffsetY": 0,
            "nodes": {
                "parentIndex": [-1, 0, 1],
                "nodeName": [1, 2, 3],
                "backendNodeId": [1, 2, 3],
                "attributes": [[], [], []],
                "isClickable": {"index": []},
                "contentDocumentIndex": {"index": [], "value": []}
            },
            "layout": {
                "nodeIndex": [0, 1, 2],
                "bounds": [[0, 0, 800, 600], [0, 0, 800, 600], [10, 10, 200, 30]],
                "paintOrders": [0, 1, 2],
                "clientRects": [[], [], []]
            }
        }]
    });
    let ax = json!({"nodes": [
        {"nodeId": "1", "ignored": false, "role": {"value": "RootWebArea"}, "name": {"value": "Form"}, "childIds": ["3"], "backendDOMNodeId": 1},
        {"nodeId": "3", "ignored": false, "role": {"value": "textbox"}, "name": {"value": "Why"}, "parentId": "1", "childIds": [], "backendDOMNodeId": 3,
         "properties": [{"name": "editable", "value": {"type": "token", "value": "plaintext"}}, {"name": "required", "value": {"type": "boolean", "value": true}}]}
    ]});
    let raw = RawRead {
        frame_tree: json!({"frameTree": {"frame": {"id": "M", "loaderId": "L", "url": "https://example.test/"}}}),
        ax_trees: vec![("M".into(), ax)],
        snapshot,
        layout_metrics: json!({"cssVisualViewport": {"clientWidth": 800, "clientHeight": 600, "pageX": 0, "pageY": 0}}),
        targets: json!({"targetInfos": []}),
    };

    let read =
        translate(&raw, "M", &OwnedTabs::default(), &mut Loaders::default()).expect("translates");

    let why = read
        .nodes
        .iter()
        .find(|n| &*n.name == "Why")
        .expect("the field");
    assert!(why.states.required);
}

/// Chrome's hit test takes a point on the page, not in the viewport, so on a
/// scrolled page the scroll is added. Measured on a page loaded at an anchor
/// (scrollY 176): every tap on a field in the lower part of the viewport was
/// refused as covered by the paragraph drawn 176px above it.
#[test]
fn a_press_on_a_scrolled_page_hit_tests_the_point_on_the_page() {
    let script = Script::new();
    script_attach(&script);
    let mut metrics = signup::load("layout-metrics");
    metrics["cssVisualViewport"]["pageY"] = json!(176);
    script
        .on("Page.getFrameTree", signup::load("frame-tree"))
        .on("Accessibility.getFullAXTree", signup::load("ax-0"))
        .on("Accessibility.getFullAXTree", signup::load("ax-1"))
        .on("DOMSnapshot.captureSnapshot", signup::load("snapshot"))
        .on("Page.getLayoutMetrics", metrics)
        .on("Target.getTargets", signup::load("targets"))
        .on(
            "Page.createIsolatedWorld",
            json!({"executionContextId": 41}),
        )
        .on(
            "Runtime.callFunctionOn",
            json!({"result": {"type": "object", "value": {"quiet": 250, "mutations": 3}}}),
        );
    let mut engine =
        CdpEngine::attach(script.clone(), &TabKey::new(signup::TARGET), false).expect("attaches");
    engine.read().expect("reads");
    script.clear_sent();
    script_press_email(&script, Answer::Result(json!({})));
    script_settle(&script, 3);

    engine
        .perform(&BrowserCommand::Press {
            at: Point { x: 120, y: 19 },
            node: email(),
        })
        .expect("performs");

    assert_eq!(
        script.params_of("DOM.getNodeForLocation"),
        [
            json!({"x": 120, "y": 195, "includeUserAgentShadowDOM": false, "ignorePointerEventsNone": false})
        ]
    );
    assert!(!engine.refused(), "{:?}", engine.outcome());
}

/// With an authenticator asked for, the run's own session on the tab enables
/// WebAuthn and adds a virtual authenticator that answers every passkey
/// prompt by itself. A caller's own authenticator does not survive a run's
/// session letting go of the tab, so the run holds one of its own.
#[test]
fn an_engine_holding_an_authenticator_adds_one_to_its_tab() {
    let (script, mut engine) = engine_after_read();
    script.on("WebAuthn.enable", json!({}));
    script.on(
        "WebAuthn.addVirtualAuthenticator",
        json!({"authenticatorId": "A1"}),
    );

    engine.hold_authenticator().expect("adds it");

    assert_eq!(
        without_ids(script.sent()),
        [
            json!({"method": "WebAuthn.enable", "params": {"enableUI": false}, "sessionId": SESSION}),
            json!({"method": "WebAuthn.addVirtualAuthenticator", "params": {"options": {
                "protocol": "ctap2",
                "ctap2Version": "ctap2_1",
                "transport": "internal",
                "hasResidentKey": true,
                "hasUserVerification": true,
                "isUserVerified": true,
                "automaticPresenceSimulation": true,
            }}, "sessionId": SESSION}),
        ]
    );
}

/// A tab the run moves to gets an authenticator too: the one on the tab it
/// left went with that tab's session.
#[test]
fn an_authenticator_follows_the_run_to_another_tab() {
    let (script, mut engine) = engine_after_read();
    script.on("WebAuthn.enable", json!({}));
    script.on(
        "WebAuthn.addVirtualAuthenticator",
        json!({"authenticatorId": "A1"}),
    );
    engine.hold_authenticator().expect("adds it");
    script_press_email(
        &script,
        Answer::EventsThen(
            vec![
                json!({"method": "Target.targetCreated", "params": {"targetInfo": {"targetId": "T2", "type": "page", "title": "Results", "url": "https://example.test/results", "attached": false, "openerId": signup::TARGET, "canAccessOpener": false}}}),
            ],
            Box::new(Answer::Result(json!({}))),
        ),
    );
    script_settle(&script, 3);
    engine
        .perform(&BrowserCommand::Press {
            at: Point { x: 120, y: 19 },
            node: email(),
        })
        .expect("performs");
    script.clear_sent();
    script.on("Target.activateTarget", json!({}));
    script.on("Target.attachToTarget", json!({"sessionId": "S2"}));
    script.on("Page.enable", json!({}));
    script.on("WebAuthn.enable", json!({}));
    script.on(
        "WebAuthn.addVirtualAuthenticator",
        json!({"authenticatorId": "A2"}),
    );

    engine
        .perform(&BrowserCommand::SwitchTab(TabKey::new("T2")))
        .expect("switches");

    let on_new_tab: Vec<Value> = script
        .sent()
        .into_iter()
        .filter(|m| m["sessionId"] == "S2")
        .map(|m| m["method"].clone())
        .collect();
    assert!(
        on_new_tab.contains(&json!("WebAuthn.enable"))
            && on_new_tab.contains(&json!("WebAuthn.addVirtualAuthenticator")),
        "{on_new_tab:?}"
    );
}
