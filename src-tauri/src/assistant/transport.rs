//! The OpenAI-compatible transport (SERVER-SPEC §7.3; the network half of
//! the reference's `openai-compatible-llm.ts`, whose wire format is
//! `ohmydate_llm::chat`). One structured request is a POST of
//! `ChatCall::body` (with the saved reasoning effort, when one is picked) to
//! `<base>/chat/completions` with the key in the `authorization` header only:
//!
//! - every attempt calls `on_dispatch` first and has its own timer (the
//!   request's `timeout_ms`, else 30 s) over the request and the whole body;
//! - a 429 or 5xx is retried twice after a jittered 250 ms × 2ⁿ⁻¹ wait;
//!   nothing else is (another 4xx, a network failure, a body that is not
//!   JSON, a redirect);
//! - a refused `response_format` gets exactly one fallback request with the
//!   strict-JSON instruction, whose chain has its own retries;
//! - an `opencode.ai` address also gets the reference's `x-opencode-session`
//!   on every attempt (OpenCode Go refuses a request without it), an HMAC of
//!   the owner and the conversation under a per-process secret that names
//!   neither;
//! - no proxy and no redirect is followed, so the key and the prompt reach
//!   only the address the user entered; a reply over 1 MiB is dropped;
//! - the caller's signal stops it at once.
//!
//! Errors carry statuses and classes, never the provider's body or headers;
//! a failed call logs only that (`Assistant: AI 요청 실패 …` on stderr). It is always wrapped in the consent and budget gate
//! (`PolicyLlm`), which reserves before any attempt.
use std::sync::Arc;
use std::time::Duration;

use ohmydate_llm::chat::{
    DEFAULT_ADAPTER_RETRIES, DEFAULT_MAX_OUTPUT_TOKENS, DEFAULT_RETRY_BASE_MS, REQUEST_HEADERS,
};
use ohmydate_llm::spend::DEFAULT_LLM_REQUEST_TIMEOUT_MS;
use ohmydate_llm::{
    effective_timeout_ms, interpret_reply, opencode_session_id, retry_delay_ms, AbortSignal,
    ChatCall, Completion, LlmError, LlmFuture, LlmPort, LlmRequest, LlmResponse, Pricing,
    ReasoningEffort, Reply, Timer, OPENCODE_SESSION_HEADER,
};

use super::keys::ApiKey;
use super::Endpoint;

/// The largest reply body read; a longer one fails the attempt.
pub(crate) const MAX_RESPONSE_BYTES: usize = 1 << 20;

/// How a transport times and retries. Production uses the defaults; tests
/// shorten the waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TransportOptions {
    /// An attempt's timer when the request names none.
    pub attempt_timeout_ms: u64,
    /// Retries of a 429 or 5xx after the first attempt, per chain.
    pub retries: u32,
    /// The first retry's wait before jitter.
    pub retry_base_ms: u64,
    /// The largest reply body.
    pub max_response_bytes: usize,
}

impl Default for TransportOptions {
    fn default() -> Self {
        Self {
            attempt_timeout_ms: DEFAULT_LLM_REQUEST_TIMEOUT_MS,
            retries: DEFAULT_ADAPTER_RETRIES,
            retry_base_ms: DEFAULT_RETRY_BASE_MS,
            max_response_bytes: MAX_RESPONSE_BYTES,
        }
    }
}

/// The HTTP client of every AI request: Rustls with the WebPKI roots, HTTPS
/// only, no proxy (not even one the environment names), no redirect, no
/// cookies.
pub(crate) fn client() -> Result<reqwest::Client, String> {
    builder()
        .https_only(true)
        .build()
        .map_err(|error| error.to_string())
}

fn builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .connect_timeout(Duration::from_secs(30))
}

/// A client for a plain-HTTP test server on this machine.
#[cfg(test)]
pub(crate) fn local_client() -> reqwest::Client {
    builder().build().unwrap()
}

/// The client a server's core sends the operator's AI requests with: HTTPS
/// only, but for a debug build's loopback test provider
/// (`Endpoint::parse_server`).
#[cfg(feature = "headless")]
pub(crate) fn server_client(endpoint: &super::Endpoint) -> Result<reqwest::Client, String> {
    builder()
        .https_only(!(cfg!(debug_assertions) && endpoint.is_plain_loopback()))
        .build()
        .map_err(|error| error.to_string())
}

/// The provider port over HTTP for one address, model and key.
pub(crate) struct HttpLlm {
    client: reqwest::Client,
    url: String,
    provider: String,
    model: String,
    reasoning_effort: Option<ReasoningEffort>,
    pricing: Pricing,
    key: ApiKey,
    /// The secret of the OpenCode session header, only for an
    /// `opencode.ai` address.
    session_secret: Option<Arc<[u8; 32]>>,
    timer: Arc<dyn Timer>,
    options: TransportOptions,
}

impl std::fmt::Debug for HttpLlm {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HttpLlm")
            .field("url", &self.url)
            .field("provider", &self.provider)
            .field("model", &self.model)
            .field("reasoning_effort", &self.reasoning_effort)
            .field("key", &self.key)
            .field("session_header", &self.session_secret.is_some())
            .finish_non_exhaustive()
    }
}

/// What one chain of attempts came to.
enum Chain {
    Completed(Completion),
    /// The provider refused `response_format`: send the fallback once.
    FormatRefused,
}

/// A number in [0, 1) from the OS, for the retry jitter.
pub(crate) fn jitter() -> f64 {
    let mut bytes = [0_u8; 8];
    if getrandom::fill(&mut bytes).is_err() {
        return 0.5;
    }
    (u64::from_le_bytes(bytes) >> 11) as f64 / (1_u64 << 53) as f64
}

pub(crate) async fn aborted(signal: Option<&AbortSignal>) {
    match signal {
        Some(signal) => signal.aborted().await,
        None => std::future::pending().await,
    }
}

impl HttpLlm {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        client: reqwest::Client,
        endpoint: &Endpoint,
        model: &str,
        reasoning_effort: Option<ReasoningEffort>,
        pricing: Pricing,
        key: ApiKey,
        session_secret: Option<Arc<[u8; 32]>>,
        timer: Arc<dyn Timer>,
        options: TransportOptions,
    ) -> Self {
        Self {
            client,
            url: endpoint.completions_url(),
            provider: endpoint.host().to_owned(),
            model: model.to_owned(),
            reasoning_effort,
            pricing,
            key,
            session_secret,
            timer,
            options,
        }
    }

    async fn call(&self, request: LlmRequest<'_>) -> Result<LlmResponse, LlmError> {
        let started = self.timer.now_ms();
        let call = ChatCall::new(&request, &self.model, DEFAULT_MAX_OUTPUT_TOKENS)?
            .with_reasoning_effort(self.reasoning_effort);
        let timeout_ms = effective_timeout_ms(request.timeout_ms, self.options.attempt_timeout_ms);
        let session = self
            .session_secret
            .as_deref()
            .and_then(|secret| opencode_session_id(secret, request.owner_id, request.session_key));
        let session = session.as_deref();
        let completion = match self
            .chain(&request, call.body(), session, timeout_ms)
            .await?
        {
            Chain::Completed(completion) => completion,
            // Exactly one fallback, never part of the outage retries.
            Chain::FormatRefused => match self
                .chain(&request, call.fallback_body(), session, timeout_ms)
                .await?
            {
                Chain::Completed(completion) => completion,
                Chain::FormatRefused => return Err(LlmError::response_format_unsupported()),
            },
        };
        let latency_ms = self.timer.now_ms().saturating_sub(started);
        Ok(completion.into_response(Some(self.provider.clone()), latency_ms))
    }

    async fn chain(
        &self,
        request: &LlmRequest<'_>,
        body: String,
        session: Option<&str>,
        timeout_ms: u64,
    ) -> Result<Chain, LlmError> {
        let mut retries = 0_u32;
        loop {
            if request.signal.is_some_and(AbortSignal::is_aborted) {
                return Err(LlmError::aborted());
            }
            // Every network attempt carries the prompt off the machine.
            request.dispatched();
            let (status, reply) = self
                .attempt(request.signal, &body, session, timeout_ms)
                .await?;
            match interpret_reply(status, &reply, &self.pricing, &self.model) {
                Reply::Completed(completion) => return Ok(Chain::Completed(completion)),
                Reply::ResponseFormatUnsupported => return Ok(Chain::FormatRefused),
                Reply::Failed(error) => return Err(error),
                Reply::Retry(error) => {
                    if retries >= self.options.retries {
                        return Err(error);
                    }
                    retries += 1;
                    let wait = retry_delay_ms(retries, self.options.retry_base_ms, jitter());
                    tokio::select! {
                        biased;
                        () = aborted(request.signal) => return Err(LlmError::aborted()),
                        () = self.timer.sleep(wait) => {}
                    }
                }
            }
        }
    }

    /// One POST and its whole reply, within the attempt's timer.
    async fn attempt(
        &self,
        signal: Option<&AbortSignal>,
        body: &str,
        session: Option<&str>,
        timeout_ms: u64,
    ) -> Result<(u16, Vec<u8>), LlmError> {
        let exchange = async {
            let mut post = self.client.post(&self.url);
            for (name, value) in REQUEST_HEADERS {
                post = post.header(name, value);
            }
            if let Some(session) = session {
                post = post.header(OPENCODE_SESSION_HEADER, session);
            }
            let mut response = post
                .bearer_auth(self.key.expose())
                .body(body.to_owned())
                .send()
                .await
                .map_err(|_| LlmError::unavailable("llm provider request failed", false))?;
            let status = response.status().as_u16();
            let limit = self.options.max_response_bytes;
            let too_large = || LlmError::unavailable("llm provider response too large", false);
            if response
                .content_length()
                .is_some_and(|length| length > limit as u64)
            {
                return Err(too_large());
            }
            let mut reply = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| LlmError::unavailable("llm provider request failed", false))?
            {
                if reply.len() + chunk.len() > limit {
                    return Err(too_large());
                }
                reply.extend_from_slice(&chunk);
            }
            Ok((status, reply))
        };
        tokio::select! {
            biased;
            () = aborted(signal) => Err(LlmError::aborted()),
            () = self.timer.sleep(timeout_ms) => Err(LlmError::timeout(timeout_ms)),
            result = exchange => result,
        }
    }
}

impl LlmPort for HttpLlm {
    fn complete<'a>(&'a self, request: LlmRequest<'a>) -> LlmFuture<'a> {
        Box::pin(async move {
            let result = self.call(request).await;
            if let Err(error) = &result {
                // A real gateway's failures show nowhere else (the screens
                // fall back to manual): the status and class only, as
                // `LlmError`'s Display never holds a body or the key.
                eprintln!("Assistant: AI 요청 실패 {error}");
            }
            result
        })
    }
}

/// The port a use-case calls: the OpenAI-compatible transport of an address
/// and key, or ChatGPT's (`chatgpt::responses`).
pub(crate) enum Transport {
    Http(HttpLlm),
    Chatgpt(super::chatgpt::responses::ChatgptLlm),
}

impl std::fmt::Debug for Transport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http(port) => port.fmt(formatter),
            Self::Chatgpt(port) => port.fmt(formatter),
        }
    }
}

impl LlmPort for Transport {
    fn complete<'a>(&'a self, request: LlmRequest<'a>) -> LlmFuture<'a> {
        match self {
            Self::Http(port) => port.complete(request),
            Self::Chatgpt(port) => port.complete(request),
        }
    }
}
