//! The app's transport to the paired server (PHASE5-PLAN §2.6, §2.9;
//! docs/SYNC.md "Protocol v1"): one HTTP exchange per [`Request`] over
//! reqwest, to the one origin the device paired with.
//!
//! - HTTPS only, with Rustls and the WebPKI roots; plain HTTP only to a
//!   loopback address in a development build ([`Origin`]);
//! - no redirect is followed (a 3xx comes back as it is and reads as not a
//!   sync server), no proxy, not even one the environment names, no
//!   cookies;
//! - the token travels only in the `authorization` header;
//! - a connection is given 15 seconds, a request or answer that stalls for
//!   60 seconds is cut, and an answer over [`MAX_ANSWER_BYTES`] is dropped;
//!   `GET /v1/events`, whose answer the server holds for up to a minute,
//!   goes through clients of the same kind that wait [`HELD_STALL_TIMEOUT`].
//!
//! A failure before the request left reads as unreachable (오프라인); one
//! after it may have reached the server reads as interrupted, so a push is
//! sent again with its `batch_id` (I9). Nothing here logs.
use std::time::Duration;

use super::origin::Origin;
use super::transport::{Method, Request, Response, Transport, TransportError};

/// The largest answer read, in bytes: a first pull of a whole space is the
/// largest (PHASE5-PLAN R2).
pub(crate) const MAX_ANSWER_BYTES: usize = 256 << 20;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const STALL_TIMEOUT: Duration = Duration::from_secs(60);
/// How long a held answer (`GET /v1/events`) may stall: the server's
/// minute and a margin for the proxy in front of it.
pub(crate) const HELD_STALL_TIMEOUT: Duration = Duration::from_secs(90);

/// The clients of every sync request: one for HTTPS origins, and in a
/// development build one for loopback HTTP; each with its twin for held
/// answers.
#[derive(Clone)]
pub(crate) struct Clients {
    https: Pair,
    plain: Option<Pair>,
}

/// A client and its twin for held answers.
#[derive(Clone)]
struct Pair {
    client: reqwest::Client,
    held: reqwest::Client,
}

impl Pair {
    fn new(https_only: bool) -> Result<Self, String> {
        let build = |stall| {
            builder(stall)
                .https_only(https_only)
                .build()
                .map_err(|error| error.to_string())
        };
        Ok(Self {
            client: build(STALL_TIMEOUT)?,
            held: build(HELD_STALL_TIMEOUT)?,
        })
    }
}

fn builder(stall: Duration) -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(stall)
}

impl Clients {
    pub(crate) fn new() -> Result<Self, String> {
        let https = Pair::new(true)?;
        let plain = if cfg!(debug_assertions) {
            Some(Pair::new(false)?)
        } else {
            None
        };
        Ok(Self { https, plain })
    }

    /// The transport to `origin`.
    pub(crate) fn to(&self, origin: &Origin) -> HttpTransport {
        let pair = if origin.is_plain_http() {
            // Origin::parse takes plain HTTP only where this client exists;
            // without it the HTTPS client refuses the request unsent.
            self.plain.as_ref().unwrap_or(&self.https)
        } else {
            &self.https
        };
        HttpTransport {
            client: pair.client.clone(),
            held: pair.held.clone(),
            origin: origin.as_str().to_owned(),
            limit: MAX_ANSWER_BYTES,
        }
    }

    /// The HTTPS client against `origin` whatever its scheme, for the test
    /// that it refuses plain HTTP.
    #[cfg(test)]
    pub(crate) fn https_to(&self, origin: &Origin) -> HttpTransport {
        HttpTransport {
            client: self.https.client.clone(),
            held: self.https.held.clone(),
            origin: origin.as_str().to_owned(),
            limit: MAX_ANSWER_BYTES,
        }
    }
}

/// One paired origin over HTTP.
pub(crate) struct HttpTransport {
    client: reqwest::Client,
    /// The same, for held answers.
    held: reqwest::Client,
    origin: String,
    limit: usize,
}

impl HttpTransport {
    #[cfg(test)]
    pub(crate) fn with_limit(mut self, limit: usize) -> Self {
        self.limit = limit;
        self
    }
}

/// How a reqwest failure reads: before the request left, or after.
fn failure(error: &reqwest::Error) -> TransportError {
    if error.is_connect() || error.is_builder() {
        TransportError::Unreachable
    } else {
        TransportError::Interrupted
    }
}

impl Transport for HttpTransport {
    async fn send<'a>(&'a self, request: Request<'a>) -> Result<Response, TransportError> {
        self.exchange(&self.client, request).await
    }

    async fn send_held<'a>(&'a self, request: Request<'a>) -> Result<Response, TransportError> {
        self.exchange(&self.held, request).await
    }
}

impl HttpTransport {
    async fn exchange(
        &self,
        client: &reqwest::Client,
        request: Request<'_>,
    ) -> Result<Response, TransportError> {
        let url = format!("{}{}", self.origin, request.path);
        let mut builder = match request.method {
            Method::Get => client.get(url),
            Method::Post => client.post(url),
        };
        if let Some(token) = request.token {
            builder = builder.bearer_auth(token);
        }
        if let Some(body) = request.body {
            builder = builder
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body);
        }
        let mut response = builder.send().await.map_err(|error| failure(&error))?;
        let status = response.status().as_u16();
        if response
            .content_length()
            .is_some_and(|length| length > self.limit as u64)
        {
            return Err(TransportError::Interrupted);
        }
        let mut body = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| TransportError::Interrupted)?
        {
            if body.len() + chunk.len() > self.limit {
                return Err(TransportError::Interrupted);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Response { status, body })
    }
}

#[cfg(test)]
mod tests;
