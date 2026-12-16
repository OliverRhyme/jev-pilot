//! One request to a program listening on this machine: the Android helper
//! through its tunnel, or the Simulator's runner.

use core::fmt;

/// The two methods a helper is spoken to with.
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

/// Make the request, and read the answer to its end, giving up after `limit`.
#[cfg(feature = "http")]
pub(super) fn ask(
    request: &Request<'_>,
    limit: Option<core::time::Duration>,
) -> Result<Reply, Unreachable> {
    use crate::device::helper::TOKEN_HEADER;

    let unreachable = |error: ureq::Error| Unreachable(error.to_string().into_boxed_str());
    let mut response = match (request.method, request.body) {
        (Method::Get, _) => {
            let mut get = ureq::get(request.url)
                .config()
                .http_status_as_error(false)
                .timeout_global(limit)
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
                .timeout_global(limit)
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

/// Without a transport nothing answers.
#[cfg(not(feature = "http"))]
pub(super) fn ask(
    _request: &Request<'_>,
    _limit: Option<core::time::Duration>,
) -> Result<Reply, Unreachable> {
    Err(Unreachable(
        "built without the http feature, so the helper cannot be reached".into(),
    ))
}
