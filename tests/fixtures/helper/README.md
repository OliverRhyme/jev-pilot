# Helper conversations

Each `.json` file here is one run's conversation with a phone: every `adb`
invocation it made, every request to the on-device helper or the privileged
reader, and every wait, in order. `tests/link.rs` plays them back through a
scripted host (`tests/conversation/mod.rs`): each thing the run does must be
the next turn, and the run must use every turn.

A file is a JSON array of turns. A turn is one object, and the key that names
its kind comes first:

| Turn | Matches | Answers |
|---|---|---|
| `{"adb": "<args>"}` | one `adb` invocation; `<args>` is everything after `-s SERIAL`, joined by spaces | `"out"` (stdout), `"out_file"` (a file under `tests/fixtures/`), `"fail"` (stderr of a failed run), or `"error": "never-settled"` / `"no-active-window"` |
| `{"push": "<package>"}` | the token broadcast to that package | nothing, or `"fail"` |
| `{"hold": "<args>"}` | starting an invocation that does not return (`am instrument -w`) | a handle, or `"fail"` |
| `{"release": true}` | ending a held invocation | |
| `{"ask": "GET :<port>/<path>"}` | one loopback request; `"token"` names the package whose last pushed token it must carry (absent: no token); `"sent"` is the JSON body a POST must send | `"status"` (default 200) and `"body"` or `"body_file"`, or `"unreachable": "<why>"` |
| `{"pause": <ms>}` | a wait of exactly that long | |

`{"include": "<name>"}` stands for every turn of `<name>.json`, so the opening
every helper run shares (`attach.json`) is written once.

Any turn may carry a `"note"`, which is ignored. Tokens are never written
down: they are fresh every run, so a push is remembered by the player and a
request's token is checked against it. Bodies sent are compared as JSON values,
not as bytes.
