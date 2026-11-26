//! What a round reaches the server through (PHASE8-PLAN §2.1): HTTPS to the
//! paired origin in the app ([`Link::Https`], as before), or, in a server's
//! core, the link to the account's supervisor ([`Link::Relay`], `headless`
//! only). The supervisor answers protocol v1's requests on the account's
//! space as it answers a device's HTTPS ones, so the round reads the
//! answers alike either way.
use super::http::{Clients, HttpTransport};
use super::origin::Origin;
use super::runner::Connect;
use super::transport::{Request, Response, Transport, TransportError};

/// Where device sync's requests go.
pub(crate) enum Link {
    /// The app: HTTPS to the paired origin.
    Https(Clients),
    /// A server's core: its supervisor, whatever the stored origin.
    #[cfg(feature = "headless")]
    Relay(std::sync::Arc<dyn relay::Relay>),
}

/// One exchange over a [`Link`].
pub(crate) enum LinkTransport {
    Https(HttpTransport),
    #[cfg(feature = "headless")]
    Relay(std::sync::Arc<dyn relay::Relay>),
}

impl Connect for Link {
    type Transport = LinkTransport;

    fn connect(&self, origin: &Origin) -> LinkTransport {
        match self {
            Self::Https(clients) => LinkTransport::Https(clients.to(origin)),
            #[cfg(feature = "headless")]
            Self::Relay(relay) => LinkTransport::Relay(relay.clone()),
        }
    }
}

impl Transport for LinkTransport {
    async fn send<'a>(&'a self, request: Request<'a>) -> Result<Response, TransportError> {
        match self {
            Self::Https(transport) => transport.send(request).await,
            #[cfg(feature = "headless")]
            Self::Relay(relay) => relay::send(relay.as_ref(), request).await,
        }
    }

    async fn send_held<'a>(&'a self, request: Request<'a>) -> Result<Response, TransportError> {
        match self {
            Self::Https(transport) => transport.send_held(request).await,
            // A server's core keeps no request open (it has no login).
            #[cfg(feature = "headless")]
            Self::Relay(relay) => relay::send(relay.as_ref(), request).await,
        }
    }
}

/// The link of a server's core (`crate::headless`): the core host
/// carries each request to the supervisor and its answer back.
#[cfg(feature = "headless")]
pub mod relay {
    use std::future::Future;
    use std::pin::Pin;

    use rhythm_device_sync::wire::core_link::{EmbedAnswer, EmbedRequest, LinkToken, Method};
    use rhythm_device_sync::wire::{PushNotice, PushOutcome};

    use super::super::transport::{self, Request, Response, TransportError};

    /// A request of protocol v1 as the core's device.
    #[derive(Debug)]
    pub struct RelayRequest {
        pub method: Method,
        /// The path and query under the server, such as `/v1/status`.
        pub path: String,
        pub token: LinkToken,
        /// The JSON body of a POST; empty for a GET.
        pub body: Vec<u8>,
    }

    /// The supervisor's answer: its status and whole body.
    #[derive(Debug)]
    pub struct RelayResponse {
        pub status: u16,
        pub body: Vec<u8>,
    }

    /// Why a request got no answer.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum RelayError {
        /// The request never left: the link is closed.
        Unreachable,
        /// It left and no answer came: the supervisor may have acted on it.
        Interrupted,
    }

    /// The answer to one request, as a future the core's runtime awaits.
    pub type Exchange = Pin<Box<dyn Future<Output = Result<RelayResponse, RelayError>> + Send>>;

    /// The shared embedding's answer to one batch, as a future the core's
    /// runtime awaits.
    pub type EmbedExchange = Pin<Box<dyn Future<Output = Result<EmbedAnswer, RelayError>> + Send>>;

    /// How the supervisor took a notification for the account's phones.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub enum Notified {
        /// Queued for each phone that takes it (or not, by its category,
        /// sensitivity or dedupe key), as the outcome counts.
        Queued(PushOutcome),
        /// Refused for good, with the answer's status: a notice that does
        /// not read, or an account turned off. Asking again changes nothing.
        Refused(u16),
    }

    /// The supervisor's answer to one notification, as a future the core's
    /// runtime awaits.
    pub type NotifyExchange = Pin<Box<dyn Future<Output = Result<Notified, RelayError>> + Send>>;

    /// Carries the core's requests to its supervisor.
    pub trait Relay: Send + Sync + 'static {
        fn exchange(&self, request: RelayRequest) -> Exchange;

        /// Asks the supervisor's shared embedding (PHASE8-PLAN §2.7) to
        /// embed and classify a batch of notices. A relay without the link's
        /// embedding message never reaches it.
        fn embed(&self, request: EmbedRequest) -> EmbedExchange {
            drop(request);
            Box::pin(async { Err(RelayError::Unreachable) })
        }

        /// Asks the supervisor to send the account's registered phones a
        /// notification (PHASE8-PLAN §2.6): it keeps their quiet hours, the
        /// rate limit and the dedupe key. A relay without the link's notify
        /// message never reaches it.
        fn notify(&self, notice: PushNotice) -> NotifyExchange {
            drop(notice);
            Box::pin(async { Err(RelayError::Unreachable) })
        }
    }

    pub(super) async fn send(
        relay: &dyn Relay,
        request: Request<'_>,
    ) -> Result<Response, TransportError> {
        let request = RelayRequest {
            method: match request.method {
                transport::Method::Get => Method::Get,
                transport::Method::Post => Method::Post,
            },
            path: request.path,
            token: LinkToken::new(request.token.unwrap_or_default().to_owned()),
            body: request.body.unwrap_or_default(),
        };
        match relay.exchange(request).await {
            Ok(answer) => Ok(Response {
                status: answer.status,
                body: answer.body,
            }),
            Err(RelayError::Unreachable) => Err(TransportError::Unreachable),
            Err(RelayError::Interrupted) => Err(TransportError::Interrupted),
        }
    }
}
