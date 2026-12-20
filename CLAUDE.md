# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

A Rust crate plus two binaries that drive a mobile UI, or a tab of a web browser, with TypeSafe Jev
(a System One model) as the decision provider. **Code lists every action the current screen
allows, and the model only selects one by option id.** It never generates coordinates or actions.
`README.md` gives the reasoning; `FIELD-NOTES.md` records what broke on real hardware and is the
place to add new observations.

## Commands

CI (`.github/workflows/ci.yml`) runs these, and a change should pass all of them:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings   # also on Windows
cargo test --all-features
RUSTDOCFLAGS=-D warnings cargo doc --no-deps --all-features

# every feature must build on its own
cargo check --lib --no-default-features
cargo check --lib --no-default-features --features android   # likewise ios, http
cargo check --lib --no-default-features --features browser
cargo check --lib --no-default-features --features extension # on macOS, Linux and Windows

# the Chrome extension's tests (Node 24, no packages); the glob is needed, a folder is not
# taken as one
node --test 'extension/test/*.test.js'
```

- One test file: `cargo test --all-features --test pilot`. One test: add its name as a filter,
  e.g. `cargo test --all-features --test adb text_with_shell`.
- `tests/mcp.rs` is gated by `#![cfg(feature = "mcp")]`; `tests/cdp.rs`, `tests/browser.rs`,
  `tests/session.rs`, `tests/page.rs`, `tests/bridge.rs` and `tests/packaged.rs` by
  `#![cfg(feature = "browser")]`; and `tests/host.rs`, `tests/install.rs` and `tests/peer.rs` by
  `#![cfg(feature = "extension")]`. A plain `cargo test` skips them without saying so. Use
  `--all-features`.
- `.cargo/config.toml` sets `build.warnings = "deny"`: any warning fails the local build too.
  `missing_docs = "deny"` means every public item needs a doc comment. Clippy `pedantic` is on.
- The MSRV is 1.98 (edition 2024), and CI checks it. A change that raises it counts as a minor
  version change. Fresh browser profiles rely on `std::fs::File::try_lock` (stable since 1.89),
  and the code uses let-chains (1.88).
- The tests are pure and need no device, browser or API key. The loop runs against a scripted
  `Judge`, `adb` invocations are tested as argument vectors, and hierarchy parsing uses the XML
  dumps in `tests/fixtures/`. Whole Android runs (`tests/link.rs`) are played through a scripted
  `Host` against the conversations in `tests/fixtures/helper/` (its `README.md` gives the format):
  every adb call, request and wait must be the next turn, so a wait is checked and never spent. DevTools traffic is checked as JSON messages over a scripted wire
  (`tests/scripted/mod.rs`, shared by `tests/cdp.rs` and `tests/session.rs`);
  `tests/fixtures/cdp/` holds a real Chrome's replies (how to record them again is at the top of
  `tests/cdp.rs`), and `tests/fixtures/browser/` holds page reads for the Browser platform.
  `tests/fixtures/extension/` holds recorded bridge conversations (its `README.md` gives the
  format); `tests/cdp.rs` replays them from the run's side and `extension/test/` from the
  extension's, and `JEV_PILOT_RECORD=1` records them again.
- Running against hardware: `cargo run -- "<goal>"` (the `jev-pilot` binary; `--help` shows the
  flags), plus `cargo run -- observe`, `devices`, `helper [install]`. You need `TYPESAFE_API_KEY`
  or `TYPESAFE_API_KEY_FILE` (see `.env.example`) and an attached Android device or, on a Mac with
  Xcode, a running iOS Simulator.
- Running against a browser: `cargo run --features browser -- observe --browser fresh --headless
  --open <url>` needs no key and no sign-in (Chrome for Testing, Chromium or Chrome; `--chrome`
  names one). `--browser extension` and `--browser attach` drive the owner's own Chrome; leave
  both to them. Extension mode needs `jev-pilot extension install` (no administrator: it writes
  only in the owner's folders), and attach mode asks them to click
  Allow on every connection.
- MCP server: `cargo run --features mcp -- mcp` (the `mcp` subcommand of the one binary).

## Architecture

One step: `observe → Snapshot → Catalog → StepQuestions → Jev → StepAnswers → resolve → Act →
Command → device`. A browser is one more device: its page read becomes a `Snapshot` like any
screen, and the loop does not know which it is driving.

- **`snapshot`**: each `Snapshot` gets a fresh `Generation`, and every `ElementRef` carries that
  stamp, so a reference from an old screen will not resolve against the new one. Pixel geometry
  lives only here. `ElementRef` has no bounds field, so the model never sees a coordinate.
- **`act`**: `Operation` (what to do) and the target row (which one) are two separate heads of one
  request. They are not one flat product list. `Act` is a sum type, so an invalid action does not
  compile. `Catalog::resolve` applies the confidence `Floors` and refuses when the distribution is
  flat.
- **`step` / `judgment`**: `StepQuestions` and `StepAnswers` mirror each other field for field, and
  their field names are the wire keys. Every question in a step (operation, tap_target, goal_met,
  is_error, acceptance claims) goes in a single request, and the server evaluates them in
  parallel. To add a question, add it to both structs.
- **`client`**: builds the `/v1/systemone` request as a plain value. The blocking `ureq` transport
  sits behind the `http` feature. The wire types are written by hand because no Rust SDK exists.
- **`pilot`**: the synchronous loop. `Judge` is the seam that tests script. `Escalate` is where
  impasses go. An escalation answers with an index into the same catalog Jev saw and can never
  build an action of its own. Asking Jev again about an unchanged screen is pointless, because it
  gives the same distribution. `pilot::unsure::Unsure` is the desk-only judge
  (`JEV_PILOT_DESK_ONLY`): sure of nothing, so every step goes to the desk; `Asking` picks it or a
  real judge per run. What a run remembers of its own progress (where it has been, what
  it did, how many acts in a row changed nothing, how far a keypad has got, and the words the
  judge is told about the last step) is `pilot::memory::Memory`: `pursue` tells it `arrive` and
  `end(Ended)` once per step and asks it pure questions (`would_repeat`, `patience`,
  `may_scroll`, `look_again`), and `tests/memory.rs` tests it with no device or judge. The
  keys of a PIN stay in `Pilot`, zeroized; the memory holds only the count.
- **`platform`**: `Platform` is a kind of device's name and the operations it can carry out
  (`name`, `operations`), and nothing about reading screens. The readers are each device's own:
  `Android::parse_hierarchy` and `Ios::parse_hierarchy` are inherent methods, and the browser
  reads a `PageRead` with `Browser::snapshot_from` (a browser fixture is a `PageRead` in JSON,
  deserialised by the test). The Android reader is verified on a Pixel 8 Pro. The iOS reader is
  verified on an iPhone 16 Simulator, whose screens are in `tests/fixtures/ios/`. `platform::code`
  holds the words that name a one-time-code field, shared by both phones.
- **`device`**: `Device` turns an `Act` into a `Command`. It also answers for its platform:
  `Device::platform()` is required (not defaulted, so a wrapping adapter such as `Session` must
  pass it on), and `Pilot::new(device, judge)` takes the operations and the platform's name from
  it, so a device and another platform's gestures cannot be paired. `Catalog::for_screen` still
  takes a platform explicitly, so tests can pair a screen with any platform. The `Device::Command` enum is
  deliberately *not* `#[non_exhaustive]`, so a new gesture must be handled by every adapter. The
  browser-only commands `Press`/`Fill` (a point plus the engine's opaque node key), `Navigate`,
  `SwitchTab` and `Dialog` are answered with an `Unsupported` error by the phone adapters.
  `Device::perform` returns a `Performed`: `Done`, `Said(words)` (what the device saw the
  command do; the pilot puts it in the next step's previous action and in the transcript) or
  `Refused(reason)` (a browser refused it at click time, say: it was never made, so it is neither a
  repeat nor an action taken). A refusal is an outcome and the run goes on; an error ends it.
  `AdbDevice` always answers `Done`; a Simulator can refuse a gesture XCTest could not make. `BrowserDevice` builds the value from the engine's own
  `outcome()`/`refused()` straight after the command, and a refusal wins over a navigation.
  `adb.rs` builds `adb` invocations as pure argument vectors (remote shell quoting, the ASCII
  limit of `input text`), and `AdbDevice<H: Host = Machine>` runs them through `host::Host`: run
  adb, hold and release a long-running adb, make one loopback request (a status is an answer, so a
  refused token is a 401 read as a number), and pause. `Machine` is the real host; tests script
  one. `link::HelperLink` decides how a screen is read across three readers (the helper, about
  50ms; the privileged reader for a window withheld from it, about 200ms; `uiautomator dump`, about
  2.5s), holds the helper's tunnel and session token, pushes the token again once on a 401, and
  delivers helper gestures; `AdbDevice` keeps the shell gestures, display size, navigation mode
  and installing. `helper.rs` holds the helper's constants, provisioning, ping and gesture bodies.
  `loopback` makes the one loopback request for both phones. `attached` is what `devices` lists and
  which one a command drives when none is named.
  `simulator` (feature `ios`) drives an iOS Simulator through the UI test in `ios/`, over its own
  `Mac` seam (programs, files, a request, a clock), which `tests/simulator.rs` scripts. The runner is
  embedded with `include_str!`, built by the owner's Xcode on first use under
  `~/Library/Caches/jev-pilot/ios`, keyed by its source and the Xcode build, and left up between
  commands. XCTest records typed text in plain words, so `reach` shuts its log and deletes its files
  before anything is typed and refuses to go on when it cannot; keep that order.
  The Android reader is chosen once per run, because a `uiautomator dump` unbinds the helper's
  accessibility service; a withheld screen is borrowed for that screen alone. Opening the link
  never installs anything.
- **`desk`**: where an impasse question goes. The terminal (stdin) and `<desk>/answer.json` are
  both live, and whichever answers first wins. A blank stdin line means "check the desk now".
  The folder has two ends: `Desk` is the run's (it asks, `record`s each step to `steps.jsonl`,
  and `close`s with `ending.json`, an ending or a failure), and `Attendant` is the answering
  end (`fresh`, `standing`, `answer` with its nudge, `withdraw`). Both start a desk empty. The
  layout (`ask.json`, `answer.json`, `steps.jsonl`, `ending.json` and their JSON) is a public
  contract: files may be added, never renamed, reshaped or removed.
- **`platform::page`** (feature `browser`): the `PageRead`, the engine-neutral contract between a
  browser engine and the Browser platform. Nodes are in paint order, with boxes in viewport CSS
  pixels; a same-origin frame's nodes follow their iframe, and a dialog's follow the dialog. A
  password field is `protected` and never carries its value.
- **`platform::browser`**: the Browser platform, page read to `Snapshot`. It picks rows (actionable
  roles, `isClickable`, named focusables), collapses a label into the field it names, offers rows
  within one viewport of the screen marked "off screen", keeps only a modal's rows under a modal,
  and gives two or three look-alikes their context.
- **`browser`** (feature `browser`): the engine seam and its Chrome DevTools Protocol engine,
  written by hand over one blocking `tungstenite` websocket (no CDP crate, no async runtime).
  The feature also brings `ctrlc`: on Ctrl-C, `main.rs` hands what to undo
  (`launch::Interrupted`) to a handler thread, because the run may be blocked on the browser or
  the model. A fresh run's browser is closed and its profile removed; an attach or extension run
  only lets go.
  - `engine`: the `BrowserEngine` trait (read, perform a `BrowserCommand`, outcome, tabs) and
    `CdpEngine`. Clicks are checked when made: same document as the read (node keys carry a
    document number), scrolled into view if off screen, and hit-tested with
    `DOM.getNodeForLocation`; a refused click is an outcome, not an error. Alerts are accepted and
    kept for the next read; other dialogs are held, and while one is held a read is the dialog
    alone, because Chrome answers nothing on that tab's session under it. Settling waits for a
    navigation, its load, and a quiet DOM watched from an isolated world. With `--webauthn`
    (attach and fresh), `hold_authenticator` adds a WebAuthn virtual authenticator from the run's
    own session, and again on each tab switched to: one a caller adds from its own session is torn
    down whenever any session lets go of the tab.
  - `cdp` builds requests and parses replies as JSON values; `transport` is the `Wire` trait, the
    socket, and a `Connection` that matches replies by id and queues events; `read` turns raw
    replies into a `PageRead`; `input` holds the input events and the engine's fixed page scripts.
    All of it is pure but the socket.
  - `discover` finds a running Chrome through its `DevToolsActivePort` file and names each attach
    failure; `launch` starts a fresh browser on a throwaway profile that holds a file lock for as
    long as its run lives, so a profile whose lock is free belongs to a run that has gone;
    `device` is `BrowserDevice`, the `Device` over any engine.
  - `session` turns a wire the caller has opened into the device a run drives, in three states
    that come in order: `Opened::prove` asks `Browser.getVersion` before anything else and gives
    `Proved` (its tabs; `close` for a listing) only from Chrome, and `Proved::drive` applies the
    tab rule (`--open` on the owner's browser opens a new tab; a fresh browser's one blank tab is
    the run's; otherwise the `--tab` one) and gives `Session`, the `Device`. A browser the run
    started rides along as a type parameter whose `Drop` reaps it; a session closes it, reaps it,
    and only then lets the engine detach. `main.rs` keeps opening the wire per mode, `Started`
    and the Ctrl-C handler, because a process-wide signal handler is a program's business.
  - `bridge` is the protocol between a run, the host and the extension (message types, framing,
    size limits, the nonce handshake, the pinned extension ID and its manifest `key`);
    `extension` translates CDP to bridge frames and back, and `ExtensionWire` is a `Wire` over any
    byte stream, so `CdpEngine` drives a tab through the extension with no change to the reader,
    the hit test or the catalog. Both are pure. `packaged::FILES` is every file of `extension/`,
    embedded with `include_bytes!`.
- **Extension mode** (feature `extension`, `--browser extension`): the owner's Chrome through the
  jev-pilot extension, with no click per run.
  - `browser::host` is the native messaging host Chrome starts (`jev-pilot` enters host mode when
    its first argument is the extension's origin): a pure `Relay` state machine, the local channel
    (a Unix socket, or a named pipe on Windows, through `interprocess`), and the audit log.
    `browser::install` plans the install as steps (tested as values, like `adb.rs`), carries them
    out, and reads `install.json`; a `--browser extension` run execs the installed copy, because
    only that copy passes the host's check. The install is the owner's own, like any user-level
    native messaging host: it is kept from other users and machines, and a program running as
    the owner could pose as jev-pilot (the README says so).
  - `peer` gathers facts about the program at the other end of the channel from the OS (macOS
    audit token and code signature, Linux `SO_PEERCRED` and the executable's hash, Windows pipe
    pid, image path and hash or Authenticode signer), and a pure `decide` compares them with what
    the install pinned. `peer::browser` checks, with documented calls only, that the host was
    started by Google Chrome.
  - `jev-pilot-os` (a workspace member) is the only crate that may use `unsafe`, for the few
    Windows calls no safe crate offers (`QueryFullProcessImageNameW`, `WinVerifyTrust`,
    `CancelIoEx` and friends). Each such call sits in a function that allows `unsafe` for itself
    alone, every `unsafe` block carries a `// SAFETY:` comment (`undocumented_unsafe_blocks` is
    denied), and it exposes only safe functions. The main crate keeps `unsafe_code = "forbid"`.
    Its code is Windows-only, which is why CI also runs clippy on Windows.
- **`mcp`** (feature `mcp`, subcommand `jev-pilot mcp`, built on `rmcp`): every tool runs the
  `jev-pilot` binary instead of driving the loop in-process, so the MCP server and the CLI cannot
  drift apart. A run is keyed by its device serial, or `browser:extension`,
  `browser:attach:<channel>` (`browser:attach:<endpoint>` for a browser named by its endpoint) or `browser:fresh`, which allows one run per target. Extension mode
  maps to `--browser extension --sites-only`. Stopping a run kills its process, so the
  server then removes the fresh profile and browser it left (`launch::reap_run`). `start_run` and
  `answer_run` block for up to about 45s and return the run's question, its ending, or "still
  working". Each run's desk is an `Attendant`; a run is over when its `ending.json` says so, and
  one that exits without writing one is reported over with the end of its `run.log` (the
  child's output, which the server alone names).
  A finished run stays known to `run_status` until the next run on its target starts or it is
  stopped. `start_run` turns its arguments into a checked `RunRequest` (`StartArgs::request`), so
  what the run would refuse is refused before anything starts, and the server sets the desk and runs
  `request.to_args()`; the looks build their `Invocation` the same way. Forcing `--sites-only` and a
  look's 40s wait for Allow are MCP's own policy, set on the `BrowserFlags`. The server does not use sampling (see the README for why).
- **`secret`**: secret references. `secret:<name>` wherever words are typed (`--text`, `--keys`,
  an answer's text) is looked up when typed, through the `Resolve` seam: the `Store` (the macOS
  Keychain behind the `keychain` feature; `MemoryStore` in tests) first, then a provider command
  from `providers.json`. A value lives only in `SecretValue` (zeroized, redacted `Debug`), is put
  into a `Command` by `Pilot::perform_typing` at the last moment and wiped after, and is spoken of
  as `‹secret:<name>›`. A device error raised while typing one is dropped, not wrapped (`adb`
  repeats its arguments). The pilot types a secret only into a row `Snapshot::is_protected` marks
  (Android `password`, browser `read::secret_field`), and presses a secret PIN's keys itself so
  the model never sees them. The real-Keychain test is `#[ignore]`d: `cargo test --all-features
  --test secret -- --ignored`.
- **`cli`**: a hand-written argument parser (no clap). Parsing is kept separate from execution so
  it can be tested. A run is one `RunRequest` (`Invocation::Run(RunRequest)`), and it carries the one
  `floor` given, with `floors()` derived from it. The writer sits beside the parser:
  `RunRequest::to_args` and `Invocation::to_args` (a run, `observe`, `devices`, `helper`; `None` for the
  rest) obey `parse(r.to_args()) == Run(r)`, which `tests/request.rs` checks over every field, and
  `checked()` holds a value built elsewhere to it by parsing its own line. A new run option goes in
  `RunRequest`, `parse` and `to_args` together, and in that test's table. `BrowserFlags` is the
  browser flags' raw form, public so that another program fills it in and `target()` applies the
  mode rules. The browser flags parse into an optional `BrowserTarget` on `Run`, `Observe`
  and `Devices`; `main.rs` opens the wire once (attach mode raises Chrome's prompt on every
  handshake, so it never probes or retries), hands it to `browser::session`, which checks the
  endpoint is Chrome, and runs the same loop. The
  `extension` subcommand (`install`, `status`, `uninstall`, `log`, `policy sites
  add|remove <origin>`, `policy owner-tabs group|never`, `policy run-tabs keep|close`) and host mode parse into their own
  `Invocation`s.

## The Chrome extension (`extension/`)

An MV3 extension in plain ES modules, with no build step and no npm packages: `manifest.json`
(its `key` pins the ID in `browser::bridge`, and its `version` is the crate's), the service worker
(the `chrome.*` glue), the pure `policy.js`, `protocol.js`, `bridge.js` and `connection.js`, the
popup, the icons, and the default `policy.json`. `scripts.json` is the page-script allow list and
must equal `input::PAGE_SCRIPTS`. The binary embeds every file but `test/` through
`browser::packaged`, and the install writes them to a folder of the owner's.

`extension/test/` runs under `node --test` against a fake `chrome` object; it covers every policy
rule, the protocol module, and every recorded conversation in `tests/fixtures/extension/`.
`tests/packaged.rs` fails if a file under `extension/` (other than `test/`) is missing from
`packaged::FILES`, or if `scripts.json` differs from the engine's scripts. Adding a file to the
extension means adding it to `src/browser/packaged.rs`.

## The Android helper (`helper/`)

This is a Gradle project with `service`, `reader` and `shared` modules. The crate embeds
`helper/JevPilotHelper.apk`, `JevPilotReader.apk` and their `*_manifest.json` with
`include_bytes!`/`include_str!`. After changing the helper, run `helper/build.sh` (it needs the
Android SDK and JDK 21), then commit both APKs and both manifests together. Installing the helper
must never happen silently.

## The iOS runner (`ios/`)

An Xcode project with one UI test, `Runner.testServe`, which answers `/ping`, `/screen`, `/action`
and `/quit` on loopback until it has been idle for ten minutes. There is nothing to build or commit
but its source: a change to it changes the key, and the next use builds it again. CI builds
it and reads one screen with it; try a change to a gesture on a Mac, with a Simulator running. A new file there
also goes in `SOURCES` in `src/device/simulator.rs`.

## Conventions

- Public enums that are expected to grow (operations, endings, failure reasons) are
  `#[non_exhaustive]`. `Device::Command` and `cli::Invocation` deliberately are not.
- `ApiKey` has a redacting `Debug`, no `Display` and no `Serialize`. Read it with `.expose()` only
  at the point of use.
- Doc comments explain *why*, in prose. Product names (TypeSafe, UIAutomator, XCUITest) are not
  backticked, and `doc_markdown` is allowed for that reason.
- Acceptance claims should state one fact per criterion. Claims that bundle several facts score
  badly; the README has the numbers.
- `.python-reference/` holds the Python prototype this crate replaced. It is gitignored and not
  part of the project.
- `publish = false`: this is a personal project and is not published to crates.io.
