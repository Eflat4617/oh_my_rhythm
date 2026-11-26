//! The school's transport for a server's core (PHASE8-PLAN §2.1, K3): the
//! app's own eClass client (`client::Reqwest`: the exact HTTPS origin and
//! routes, pinned public DNS, the Sogang chain, no proxy, no redirect), with
//! one more rule before each request. The core asks its supervisor for a
//! turn ([`Turns`]) and sends only once it has one: the supervisor grants
//! turns to all its cores one at a time, `SCHOOL_GAP` apart, so the accounts
//! of one server together keep the pace one device keeps. The session's own
//! gap (`client.rs`) still holds as on a device.
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use url::Url;

use crate::archive::cybercampus::client::{self, Http, Method, Response, CANCELLED};

/// A turn's future: `Err` with a reason when no turn can come (the link
/// to the supervisor closed).
pub type TurnFuture<'a> = Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

/// Where a core asks for the school's turns: its supervisor, over the link.
pub trait Turns: Send + Sync {
    /// Resolves when the core's next request to the school may go.
    fn turn(&self) -> TurnFuture<'_>;
}

/// Why a request did not wait for its turn.
const NO_TURN: &str =
    "서버가 사이버캠퍼스 요청 차례를 주지 않아 멈췄습니다. 잠시 후 다시 시도해 주세요.";

enum Transport {
    /// eClass itself.
    Sogang,
    /// A scripted eClass on this machine's loopback, for the end-to-end
    /// test of the real processes (`test-eclass`, never a release build):
    /// the same routes, over plain HTTP to `127.0.0.1:<port>`.
    #[cfg(feature = "test-eclass")]
    Loopback(u16),
    /// The connector's scripted fake, in this process.
    #[cfg(test)]
    Scripted(Arc<crate::archive::cybercampus::tests::Fake>),
}

/// The school as a server's core reaches it.
pub struct School {
    transport: Transport,
    turns: Arc<dyn Turns>,
}

impl std::fmt::Debug for School {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("School").finish_non_exhaustive()
    }
}

impl School {
    /// eClass, each request after a turn from `turns`.
    #[must_use]
    pub fn sogang(turns: Arc<dyn Turns>) -> Self {
        Self {
            transport: Transport::Sogang,
            turns,
        }
    }

    /// A scripted eClass on loopback port `port`, for the end-to-end test.
    #[cfg(feature = "test-eclass")]
    #[must_use]
    pub fn loopback(port: u16, turns: Arc<dyn Turns>) -> Self {
        Self {
            transport: Transport::Loopback(port),
            turns,
        }
    }

    #[cfg(test)]
    pub(crate) fn scripted(
        fake: Arc<crate::archive::cybercampus::tests::Fake>,
        turns: Arc<dyn Turns>,
    ) -> Self {
        Self {
            transport: Transport::Scripted(fake),
            turns,
        }
    }
}

impl Http for School {
    async fn send(
        &self,
        url: &Url,
        method: &Method,
        cookie: Option<String>,
        limit: usize,
        cancel: &AtomicBool,
    ) -> Result<Response, String> {
        // The same routes as anywhere, before the turn is spent.
        client::validate(url)?;
        tokio::select! {
            turn = self.turns.turn() => turn.map_err(|_| NO_TURN.to_owned())?,
            () = client::wait_cancelled(cancel) => return Err(CANCELLED.into()),
        }
        match &self.transport {
            Transport::Sogang => {
                client::Reqwest
                    .send(url, method, cookie, limit, cancel)
                    .await
            }
            #[cfg(feature = "test-eclass")]
            Transport::Loopback(port) => loopback::send(*port, url, method, cookie, limit).await,
            #[cfg(test)]
            Transport::Scripted(fake) => fake.send(url, method, cookie, limit, cancel).await,
        }
    }
}

/// Turns granted at once, counted: a core in a test with no supervisor.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct FreeTurns(pub(crate) std::sync::atomic::AtomicUsize);

#[cfg(test)]
impl Turns for FreeTurns {
    fn turn(&self) -> TurnFuture<'_> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async { Ok(()) })
    }
}

#[cfg(feature = "test-eclass")]
mod loopback {
    use std::time::Duration;

    use url::Url;

    use crate::archive::cybercampus::client::{Method, Response};

    /// One exchange with the scripted eClass on `127.0.0.1:<port>`: the
    /// validated route's path and query, the cookies and the form, no
    /// redirect followed (the session follows them, as with eClass).
    pub(super) async fn send(
        port: u16,
        url: &Url,
        method: &Method,
        cookie: Option<String>,
        limit: usize,
    ) -> Result<Response, String> {
        let target = format!(
            "http://127.0.0.1:{port}{}{}",
            url.path(),
            url.query()
                .map(|query| format!("?{query}"))
                .unwrap_or_default()
        );
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| "the loopback client did not build".to_owned())?;
        let request = match method {
            Method::Get => client.get(target),
            Method::Post(form) => client.post(target).form(form),
        };
        let request = match cookie {
            Some(cookie) => request.header(reqwest::header::COOKIE, cookie),
            None => request,
        };
        let response = request
            .send()
            .await
            .map_err(|_| "the loopback eClass did not answer".to_owned())?;
        let headers = response.headers();
        let text = |name: reqwest::header::HeaderName| {
            headers
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned)
        };
        let location = text(reqwest::header::LOCATION);
        let mime = text(reqwest::header::CONTENT_TYPE)
            .map(|value| value.split(';').next().unwrap_or("").trim().to_owned());
        let cookies = headers
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .filter_map(|value| {
                let (name, value) = value.split(';').next()?.split_once('=')?;
                Some((name.trim().to_owned(), value.trim().to_owned()))
            })
            .collect();
        let status = response.status().as_u16();
        let bytes = response
            .bytes()
            .await
            .map_err(|_| "the loopback eClass broke off".to_owned())?;
        if bytes.len() > limit {
            return Err("파일이 다운로드 크기 제한을 초과했습니다.".into());
        }
        Ok(Response {
            status,
            location,
            cookies,
            mime,
            bytes: bytes.to_vec(),
        })
    }
}
