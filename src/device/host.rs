//! What the Android adapter needs from the machine it runs on.
//!
//! Everything that has broken on real hardware sits above this seam: which
//! reader answers, when a session is pushed again, how long a rebinding
//! service is given, the order the privileged reader is stopped in. Below it
//! there is only a process spawn, a loopback socket and a clock, so a test can
//! stand in for all three and play a whole run back as a conversation, with
//! every wait asked for and none of them spent.

use crate::device::adb::{Adb, AdbError, DumpFailure};
use core::fmt;
use core::time::Duration;

/// The machine a run executes on, as the Android adapter sees it: it can run
/// `adb`, speak to a loopback tunnel, and wait.
///
/// Every method takes `&self`: the adapter's own public methods that only
/// question the device (`helper_provision`, `install_helper`) read it
/// through a shared reference, and a host that keeps state keeps it behind a
/// cell of its own.
pub trait Host {
    /// A long-running invocation, kept for as long as it should keep running.
    type Held: fmt::Debug;

    /// Run one `adb` invocation to its end and return its stdout.
    ///
    /// # Errors
    /// Returns [`AdbError`] when adb cannot be run, fails, or reports a dump
    /// failure in prose (see [`Adb::classify_stderr`]).
    fn adb(&self, args: &[String]) -> Result<String, AdbError>;

    /// Start an invocation that does not return, and keep it.
    ///
    /// # Errors
    /// Returns [`AdbError`] when adb cannot be started.
    fn hold(&self, args: &[String]) -> Result<Self::Held, AdbError>;

    /// End a held invocation, and wait for it to be gone.
    fn release(&self, held: Self::Held);

    /// One request to a loopback address.
    ///
    /// A status is an answer, not an error: a refused token is a 401 the
    /// caller reads as a number, not prose it has to search.
    ///
    /// # Errors
    /// Returns [`Unreachable`] when nothing answered at all.
    fn ask(&self, request: &Request<'_>) -> Result<Reply, Unreachable>;

    /// Wait.
    fn pause(&self, how_long: Duration);
}

/// The two methods the helper is spoken to with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// Reading something: the ping, a screen.
    Get,
    /// Carrying out a gesture.
    Post,
}

/// One request to a loopback address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request<'a> {
    /// GET or POST.
    pub method: Method,
    /// The whole address, e.g. `http://127.0.0.1:40123/dump_xml`.
    pub url: &'a str,
    /// The session token, sent as [`TOKEN_HEADER`] when there is one.
    ///
    /// [`TOKEN_HEADER`]: crate::device::helper::TOKEN_HEADER
    pub token: Option<&'a str>,
    /// A JSON body, for a POST.
    pub body: Option<&'a str>,
}

/// What came back from a request: its status and its body, whatever the
/// status was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    /// The HTTP status.
    pub status: u16,
    /// The body, read to its end.
    pub body: String,
}

/// Nothing answered: no tunnel, a closed port, a dropped connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unreachable(pub Box<str>);

impl fmt::Display for Unreachable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl core::error::Error for Unreachable {}

/// The real machine: `adb` by name from the `PATH`, ureq over loopback, and
/// the thread's own sleep.
#[derive(Debug, Clone, Copy, Default)]
pub struct Machine;

impl Host for Machine {
    type Held = std::process::Child;

    fn adb(&self, args: &[String]) -> Result<String, AdbError> {
        let output = std::process::Command::new("adb")
            .args(args)
            .output()
            .map_err(AdbError::Spawn)?;
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        // Classified first: the status alone does not say whether a dump is
        // usable, and for these two the prose is the more reliable signal.
        match Adb::classify_stderr(&stderr) {
            Some(DumpFailure::NoActiveWindow) => return Err(AdbError::NoActiveWindow),
            Some(DumpFailure::NeverSettled) => {
                return Err(AdbError::NeverSettled { attempts: 1 });
            }
            None => {}
        }
        if !output.status.success() {
            return Err(AdbError::Failed {
                args: args.join(" ").into_boxed_str(),
                stderr: stderr.into_boxed_str(),
            });
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn hold(&self, args: &[String]) -> Result<Self::Held, AdbError> {
        std::process::Command::new("adb")
            .args(args)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(AdbError::Spawn)
    }

    fn release(&self, mut held: Self::Held) {
        let _ = held.kill();
        let _ = held.wait();
    }

    #[cfg(feature = "http")]
    fn ask(&self, request: &Request<'_>) -> Result<Reply, Unreachable> {
        use crate::device::helper::TOKEN_HEADER;

        let unreachable = |error: ureq::Error| Unreachable(error.to_string().into_boxed_str());
        let mut response = match (request.method, request.body) {
            (Method::Get, _) => {
                let mut get = ureq::get(request.url)
                    .config()
                    .http_status_as_error(false)
                    .build();
                if let Some(token) = request.token {
                    get = get.header(TOKEN_HEADER, token);
                }
                get.call()
            }
            (Method::Post, body) => {
                let mut post = ureq::post(request.url)
                    .config()
                    .http_status_as_error(false)
                    .build()
                    .header("Content-Type", "application/json");
                if let Some(token) = request.token {
                    post = post.header(TOKEN_HEADER, token);
                }
                post.send(body.unwrap_or_default())
            }
        }
        .map_err(unreachable)?;
        let status = response.status().as_u16();
        let body = response.body_mut().read_to_string().map_err(unreachable)?;
        Ok(Reply { status, body })
    }

    /// Without a transport nothing answers, so a run reads through the CLI.
    #[cfg(not(feature = "http"))]
    fn ask(&self, _request: &Request<'_>) -> Result<Reply, Unreachable> {
        Err(Unreachable(
            "built without the http feature, so the helper cannot be reached".into(),
        ))
    }

    fn pause(&self, how_long: Duration) {
        std::thread::sleep(how_long);
    }
}
