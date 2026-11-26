//! The ChatGPT transport (developers.openai.com/siwc/token-sharing-open-source,
//! "Models and inference" and "Preview limitations"): one structured request
//! is a `POST <api>/responses` with the access token as the bearer, the
//! system message as `instructions` (a `system` item is refused), the user
//! message as the one `input` item, `store: false` and `stream: true`, and
//! nothing the preview refuses (no `max_output_tokens`, `temperature`,
//! `metadata`, `user`, …). The reply is read as server-sent events through
//! `response.completed`; `response.failed`, `response.incomplete`, an
//! `error` event or a stream that ends early fail the attempt.
//!
//! The output is asked for in JSON mode (`text.format` `json_object`): the
//! guide does not say whether this flow takes a JSON schema or JSON mode,
//! so JSON mode it is, with one fallback without it (and with the
//! strict-JSON instruction) when the request is refused as an unsupported
//! capability. The schema check and its one repair stay the layer's.
//!
//! As the OpenAI-compatible transport (`super::super::transport`): every
//! attempt calls `on_dispatch` first and has its own timer over the token,
//! the request and the whole stream; a 5xx (and a usage check the server
//! could not make) is retried twice after a jittered wait; a usage limit
//! (429) is not: requests pause; nothing is followed or proxied; a stream
//! over 1 MiB fails; the caller's signal stops it at once. The cost is 0
//! (the person's ChatGPT plan pays): the spend ledger records the tokens.
//! Errors carry statuses and classes, never a body, a token or the output.
use std::sync::Arc;

use ohmydate_llm::chat::DEFAULT_MAX_OUTPUT_TOKENS;
use ohmydate_llm::{
    effective_timeout_ms, json, retry_delay_ms, with_strict_json_instruction, AbortSignal,
    ChatCall, ChatMessage, GatewayClassification, LlmError, LlmFuture, LlmPort, LlmRequest,
    LlmResponse, LlmUsage, Role, Timer,
};
use serde_json::{json, Value};

use super::super::transport::{aborted, jitter, TransportOptions};
use super::{AccessError, Chatgpt, PROVIDER};

/// The error code of a refused capability (`error.param` names it).
const UNSUPPORTED: &str = "subscription_sharing_unsupported_capability";

/// The ChatGPT port for one model.
pub(crate) struct ChatgptLlm {
    chatgpt: Arc<Chatgpt>,
    url: String,
    model: String,
    timer: Arc<dyn Timer>,
    options: TransportOptions,
}

impl std::fmt::Debug for ChatgptLlm {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ChatgptLlm")
            .field("url", &self.url)
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

/// What one attempt came to.
enum Reply {
    Completed {
        output: Value,
        usage: LlmUsage,
        model: String,
    },
    /// JSON mode was refused: send the fallback once.
    FormatRefused,
    Retry(LlmError),
    Failed(LlmError),
}

enum Chain {
    Completed(Value, LlmUsage, String),
    FormatRefused,
}

/// The request body: `json_mode` asks for `text.format` `json_object`.
pub(crate) fn body(model: &str, messages: &[ChatMessage], json_mode: bool) -> String {
    let instructions: Vec<&str> = messages
        .iter()
        .filter(|message| message.role == Role::System)
        .map(|message| message.content.as_str())
        .collect();
    let input: Vec<Value> = messages
        .iter()
        .filter(|message| message.role == Role::User)
        .map(|message| json!({ "role": "user", "content": message.content }))
        .collect();
    let mut body = json!({
        "model": model,
        "instructions": instructions.join("\n\n"),
        "input": input,
        "store": false,
        "stream": true,
    });
    if json_mode {
        body["text"] = json!({ "format": { "type": "json_object" } });
    }
    body.to_string()
}

/// The error object of a refused request or a failed response.
fn error_of(value: &Value) -> (Option<&str>, Option<&str>) {
    let error = value.get("error");
    let text = |name: &str| {
        error
            .and_then(|error| error.get(name))
            .and_then(Value::as_str)
    };
    (text("code"), text("param"))
}

fn refused_format(code: Option<&str>, param: Option<&str>) -> bool {
    code == Some(UNSUPPORTED) && param.is_none_or(|param| param.starts_with("text"))
}

/// A refusal before the stream opened.
fn refused(status: u16, body: &[u8], json_mode: bool) -> Reply {
    let parsed: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let (code, param) = error_of(&parsed);
    if json_mode && status == 400 && refused_format(code, param) {
        return Reply::FormatRefused;
    }
    match status {
        429 => Reply::Failed(LlmError::gateway(
            429,
            GatewayClassification::RateLimited,
            false,
        )),
        500.. => Reply::Retry(LlmError::gateway(
            status,
            GatewayClassification::Server,
            false,
        )),
        401 | 403 => Reply::Failed(LlmError::gateway(
            status,
            GatewayClassification::Auth,
            false,
        )),
        _ => Reply::Failed(LlmError::gateway(
            status,
            GatewayClassification::InvalidRequest,
            false,
        )),
    }
}

/// Reads the server-sent events of one response.
#[derive(Default)]
pub(crate) struct Events {
    line: Vec<u8>,
    data: String,
    text: String,
    end: Option<Value>,
}

impl Events {
    /// Takes the next bytes; true once a terminal event arrived.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> bool {
        for byte in bytes {
            if *byte != b'\n' {
                self.line.push(*byte);
                continue;
            }
            let line = std::mem::take(&mut self.line);
            let line = String::from_utf8_lossy(&line);
            let line = line.strip_suffix('\r').unwrap_or(&line);
            if line.is_empty() {
                self.dispatch();
            } else if let Some(data) = line.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(data.strip_prefix(' ').unwrap_or(data));
            }
            if self.end.is_some() {
                return true;
            }
        }
        false
    }

    /// The stream ended: a last event without its blank line still counts.
    pub(crate) fn finish(&mut self) {
        if self.end.is_none() {
            self.dispatch();
        }
    }

    fn dispatch(&mut self) {
        let data = std::mem::take(&mut self.data);
        if data.is_empty() || self.end.is_some() {
            return;
        }
        let Ok(event) = serde_json::from_str::<Value>(&data) else {
            return;
        };
        match event.get("type").and_then(Value::as_str) {
            Some("response.output_text.delta") => {
                if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                    self.text.push_str(delta);
                }
            }
            Some("response.completed" | "response.failed" | "response.incomplete" | "error") => {
                self.end = Some(event);
            }
            _ => {}
        }
    }

    /// How the response ended, once it did.
    fn reply(self, model: &str, json_mode: bool) -> Reply {
        let Some(end) = self.end else {
            return Reply::Failed(LlmError::unavailable(
                "llm provider stream ended without response.completed",
                false,
            ));
        };
        let response = end.get("response").cloned().unwrap_or(Value::Null);
        match end.get("type").and_then(Value::as_str) {
            Some("response.completed") => {
                let text = if self.text.is_empty() {
                    output_text(&response)
                } else {
                    self.text
                };
                let output = if text.is_empty() {
                    Value::String(String::new())
                } else {
                    json::parse(&text).unwrap_or(Value::String(text))
                };
                Reply::Completed {
                    output,
                    usage: usage_of(&response),
                    model: response
                        .get("model")
                        .and_then(Value::as_str)
                        .filter(|named| !named.is_empty())
                        .unwrap_or(model)
                        .to_owned(),
                }
            }
            Some("response.failed") => {
                let (code, param) = error_of(&response);
                match code {
                    Some("subscription_sharing_usage_limit_exceeded") => Reply::Failed(
                        LlmError::gateway(429, GatewayClassification::RateLimited, false),
                    ),
                    Some(
                        "subscription_sharing_usage_unavailable"
                        | "subscription_sharing_user_unavailable",
                    ) => Reply::Retry(LlmError::gateway(503, GatewayClassification::Server, false)),
                    _ if json_mode && refused_format(code, param) => Reply::FormatRefused,
                    _ => {
                        Reply::Failed(LlmError::unavailable("llm provider response failed", false))
                    }
                }
            }
            Some("response.incomplete") => Reply::Failed(LlmError::unavailable(
                "llm provider response incomplete",
                false,
            )),
            _ => Reply::Failed(LlmError::unavailable("llm provider stream error", false)),
        }
    }
}

/// The text of a completed response's message items, when no delta came.
fn output_text(response: &Value) -> String {
    let mut text = String::new();
    for item in response
        .get("output")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for part in item
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if part.get("type").and_then(Value::as_str) == Some("output_text") {
                if let Some(piece) = part.get("text").and_then(Value::as_str) {
                    text.push_str(piece);
                }
            }
        }
    }
    text
}

/// The response's tokens (0 when it names none) at no cost.
fn usage_of(response: &Value) -> LlmUsage {
    let usage = response.get("usage");
    let count = |value: Option<&Value>| value.and_then(Value::as_u64).unwrap_or(0);
    let input = count(usage.and_then(|usage| usage.get("input_tokens")));
    let cached = count(
        usage
            .and_then(|usage| usage.get("input_tokens_details"))
            .and_then(|details| details.get("cached_tokens")),
    )
    .min(input);
    LlmUsage {
        input_tokens: input,
        output_tokens: count(usage.and_then(|usage| usage.get("output_tokens"))),
        cached_input_tokens: (cached > 0).then_some(cached),
        cost_usd: Some(0.0),
    }
}

impl ChatgptLlm {
    pub(crate) fn new(
        chatgpt: Arc<Chatgpt>,
        model: &str,
        timer: Arc<dyn Timer>,
        options: TransportOptions,
    ) -> Self {
        let url = format!("{}/responses", chatgpt.endpoints().api);
        Self {
            chatgpt,
            url,
            model: model.to_owned(),
            timer,
            options,
        }
    }

    async fn call(&self, request: LlmRequest<'_>) -> Result<LlmResponse, LlmError> {
        let started = self.timer.now_ms();
        let call = ChatCall::new(&request, &self.model, DEFAULT_MAX_OUTPUT_TOKENS)?;
        let timeout_ms = effective_timeout_ms(request.timeout_ms, self.options.attempt_timeout_ms);
        let first = body(&self.model, call.messages(), true);
        let (output, usage, model) = match self.chain(&request, &first, true, timeout_ms).await? {
            Chain::Completed(output, usage, model) => (output, usage, model),
            // Exactly one fallback, never part of the outage retries.
            Chain::FormatRefused => {
                let fallback = body(
                    &self.model,
                    &with_strict_json_instruction(call.messages()),
                    false,
                );
                match self.chain(&request, &fallback, false, timeout_ms).await? {
                    Chain::Completed(output, usage, model) => (output, usage, model),
                    Chain::FormatRefused => return Err(LlmError::response_format_unsupported()),
                }
            }
        };
        Ok(LlmResponse {
            output,
            usage,
            model,
            provider: Some(PROVIDER.to_owned()),
            latency_ms: self.timer.now_ms().saturating_sub(started),
        })
    }

    async fn chain(
        &self,
        request: &LlmRequest<'_>,
        body: &str,
        json_mode: bool,
        timeout_ms: u64,
    ) -> Result<Chain, LlmError> {
        let mut retries = 0_u32;
        loop {
            if request.signal.is_some_and(AbortSignal::is_aborted) {
                return Err(LlmError::aborted());
            }
            request.dispatched();
            match self
                .attempt(request.signal, body, json_mode, timeout_ms)
                .await?
            {
                Reply::Completed {
                    output,
                    usage,
                    model,
                } => return Ok(Chain::Completed(output, usage, model)),
                Reply::FormatRefused => return Ok(Chain::FormatRefused),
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

    /// One POST and its whole stream, within the attempt's timer.
    async fn attempt(
        &self,
        signal: Option<&AbortSignal>,
        body: &str,
        json_mode: bool,
        timeout_ms: u64,
    ) -> Result<Reply, LlmError> {
        let exchange = async {
            let access = self.chatgpt.access().await.map_err(|error| match error {
                AccessError::NotConnected => {
                    LlmError::gateway(401, GatewayClassification::Auth, false)
                }
                AccessError::Unreachable | AccessError::Failed => {
                    LlmError::unavailable("chatgpt token refresh failed", false)
                }
            })?;
            let failed = || LlmError::unavailable("llm provider request failed", false);
            let mut response = self
                .chatgpt
                .client()
                .post(&self.url)
                .header("content-type", "application/json")
                .header("accept", "text/event-stream")
                .bearer_auth(access.as_str())
                .body(body.to_owned())
                .send()
                .await
                .map_err(|_| failed())?;
            drop(access);
            let status = response.status().as_u16();
            let limit = self.options.max_response_bytes;
            let too_large = || LlmError::unavailable("llm provider response too large", false);
            if !(200..300).contains(&status) {
                let mut reply = Vec::new();
                while let Some(chunk) = response.chunk().await.map_err(|_| failed())? {
                    if reply.len() + chunk.len() > limit {
                        return Err(too_large());
                    }
                    reply.extend_from_slice(&chunk);
                }
                return Ok(refused(status, &reply, json_mode));
            }
            let mut events = Events::default();
            let mut read = 0_usize;
            let mut ended = false;
            while let Some(chunk) = response.chunk().await.map_err(|_| failed())? {
                read += chunk.len();
                if read > limit {
                    return Err(too_large());
                }
                if events.feed(&chunk) {
                    ended = true;
                    break;
                }
            }
            if !ended {
                events.finish();
            }
            Ok(events.reply(&self.model, json_mode))
        };
        tokio::select! {
            biased;
            () = aborted(signal) => Err(LlmError::aborted()),
            () = self.timer.sleep(timeout_ms) => Err(LlmError::timeout(timeout_ms)),
            result = exchange => result,
        }
    }
}

impl LlmPort for ChatgptLlm {
    fn complete<'a>(&'a self, request: LlmRequest<'a>) -> LlmFuture<'a> {
        Box::pin(async move {
            let result = self.call(request).await;
            if let Err(error) = &result {
                // The status and class only: never a body, a token or the
                // output.
                eprintln!("Assistant: ChatGPT 요청 실패 {error}");
            }
            result
        })
    }
}
