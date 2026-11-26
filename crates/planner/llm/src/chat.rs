//! The Chat Completions wire format of the OpenAI-compatible provider
//! (SERVER-SPEC §7.3; `openai-compatible-llm.ts`): the request body and how a
//! reply is read.
//!
//! The transport is the app's (PHASE3-PLAN §2.2): it POSTs [`ChatCall::body`]
//! to [`completions_url`] with [`REQUEST_HEADERS`] and the key's
//! `authorization: Bearer` header, calls the request's `on_dispatch` before
//! every network attempt, hands each reply to [`interpret_reply`] and follows
//! the [`Reply`]: retry a [`Reply::Retry`] after [`retry_delay_ms`] while it
//! has retries left (two, then the reply's error), and answer a
//! [`Reply::ResponseFormatUnsupported`] with exactly one
//! [`ChatCall::fallback_body`] request (whose chain has its own retries).
//! Nothing here holds the key, and no error carries the provider's body.

use std::fmt;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::{GatewayClassification, LlmError};
use crate::json;
use crate::limits::effective_max_output_tokens;
use crate::messages::{
    ChatMessage, check_message_sizes, structured_messages, with_strict_json_instruction,
};
use crate::port::{LlmRequest, LlmResponse, LlmUsage};

/// The path the transport appends to the base URL.
pub const COMPLETIONS_PATH: &str = "/chat/completions";
/// The output bound of a request that names none (`LLM_MAX_OUTPUT_TOKENS`).
pub const DEFAULT_MAX_OUTPUT_TOKENS: u32 = 2_000;
/// The adapter's retries after the first attempt, for 429 and 5xx only.
pub const DEFAULT_ADAPTER_RETRIES: u32 = 2;
/// The adapter's first retry waits about this long (jittered).
pub const DEFAULT_RETRY_BASE_MS: u64 = 250;
/// The headers every request carries besides `authorization: Bearer <key>`,
/// which only the transport adds (the key is never in the body or an error).
pub const REQUEST_HEADERS: [(&str, &str); 2] = [
    ("content-type", "application/json"),
    ("accept", "application/json"),
];

/// The OpenCode gateway's session header (the reference's
/// `x-opencode-session`, SERVER-SPEC §7.3). OpenCode Go refuses a chat request
/// without it: HTTP 400 `MissingSessionID` (seen on the real gateway, U29).
pub const OPENCODE_SESSION_HEADER: &str = "x-opencode-session";

/// Whether `host` is OpenCode's (`opencode.ai` or a subdomain), the only
/// host the session header goes to, as in the reference's `isOpencodeHost`.
#[must_use]
pub fn is_opencode_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == "opencode.ai" || host.ends_with(".opencode.ai")
}

/// The reference's session id: the first 32 hex digits of
/// HMAC-SHA256(`secret`, `"<owner>:<session key>"`), so the header is stable
/// for one conversation and names neither the owner, the session nor the key.
/// `None` without an owner or a session key (then no header is sent).
#[must_use]
pub fn opencode_session_id(
    secret: &[u8],
    owner_id: Option<&str>,
    session_key: Option<&str>,
) -> Option<String> {
    let (owner_id, session_key) = (owner_id?, session_key?);
    let mac = hmac_sha256(secret, format!("{owner_id}:{session_key}").as_bytes());
    Some(mac[..16].iter().map(|byte| format!("{byte:02x}")).collect())
}

/// HMAC-SHA256 (RFC 2104) over the `sha2` the crate already uses.
fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut block = [0_u8; BLOCK];
    if key.len() > BLOCK {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(block.map(|byte| byte ^ 0x36));
    inner.update(message);
    let mut outer = Sha256::new();
    outer.update(block.map(|byte| byte ^ 0x5c));
    outer.update(inner.finalize());
    outer.finalize().into()
}

/// How hard a reasoning model thinks before it answers: the top-level
/// `reasoning_effort` string of the OpenAI-compatible request, as the
/// reference's adapter sends it when `LLM_REASONING_EFFORT` is set
/// (`openai-compatible-llm.ts`). A call without one sends no such field, so
/// its body is the reference's byte for byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReasoningEffort {
    Low,
    Medium,
    High,
}

impl ReasoningEffort {
    /// Every value, in the order a settings screen offers them.
    pub const ALL: [Self; 3] = [Self::Low, Self::Medium, Self::High];

    /// The value as the request carries it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    /// The effort a request names, or `None` for anything else.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|effort| effort.as_str() == text)
    }
}

/// Prices in USD per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pricing {
    input_usd: f64,
    output_usd: f64,
    cached_input_usd: f64,
}

/// The reference's metadata defaults (ADR-022: input $0.15, output $0.60,
/// cache read $0.003 per million).
pub const REFERENCE_DEEPSEEK_PRICING: Pricing = Pricing {
    input_usd: 0.15,
    output_usd: 0.6,
    cached_input_usd: 0.003,
};

impl Pricing {
    /// Prices that are finite and not negative, or `None`.
    #[must_use]
    pub fn new(input_usd: f64, output_usd: f64, cached_input_usd: f64) -> Option<Self> {
        let valid = |price: f64| price.is_finite() && price >= 0.0;
        (valid(input_usd) && valid(output_usd) && valid(cached_input_usd)).then_some(Self {
            input_usd,
            output_usd,
            cached_input_usd,
        })
    }

    /// Input tokens.
    #[must_use]
    pub const fn input_usd(&self) -> f64 {
        self.input_usd
    }

    /// Output tokens.
    #[must_use]
    pub const fn output_usd(&self) -> f64 {
        self.output_usd
    }

    /// Input tokens served from the provider's cache.
    #[must_use]
    pub const fn cached_input_usd(&self) -> f64 {
        self.cached_input_usd
    }

    /// The cost of one reply: input not from the cache at the input price,
    /// cached input at the cache price, output at the output price. The
    /// provider's own cost report is never used.
    #[must_use]
    pub fn cost_usd(&self, input_tokens: u64, cached_input_tokens: u64, output_tokens: u64) -> f64 {
        let billed_input = input_tokens.saturating_sub(cached_input_tokens);
        (billed_input as f64 * self.input_usd
            + cached_input_tokens as f64 * self.cached_input_usd
            + output_tokens as f64 * self.output_usd)
            / 1_000_000.0
    }
}

/// `<base>/chat/completions`, trailing slashes of the base dropped.
#[must_use]
pub fn completions_url(base_url: &str) -> String {
    format!("{}{COMPLETIONS_PATH}", base_url.trim_end_matches('/'))
}

/// The attempt timeout: the request's own when it is positive, otherwise the
/// adapter's configured one.
#[must_use]
pub fn effective_timeout_ms(requested: Option<u64>, fallback: u64) -> u64 {
    requested.filter(|ms| *ms > 0).unwrap_or(fallback)
}

/// The messages and bounds of one structured request, built by the same
/// builder the budget gate reserves with. Its `Debug` output gives sizes only.
#[derive(Clone, PartialEq, Eq)]
pub struct ChatCall {
    model: String,
    messages: [ChatMessage; 2],
    reasoning_effort: Option<ReasoningEffort>,
    max_tokens: u32,
}

impl ChatCall {
    /// The call for `request` with `model`. The output bound is the request's
    /// own when it is in 1..=32,768, otherwise `default_max_output_tokens` (at
    /// least 1).
    ///
    /// # Errors
    ///
    /// `prompt_not_found` or `unknown_schema`, and an `llm_unavailable` that
    /// is not retried when a message is longer than
    /// [`crate::messages::MAX_REDACT_INPUT`]: nothing is sent.
    pub fn new(
        request: &LlmRequest<'_>,
        model: &str,
        default_max_output_tokens: u32,
    ) -> Result<Self, LlmError> {
        let messages = structured_messages(
            request.prompt_id,
            request.version,
            request.schema_id,
            request.input,
        )?;
        check_message_sizes(&messages)?;
        Ok(Self {
            model: model.to_owned(),
            messages,
            reasoning_effort: None,
            max_tokens: effective_max_output_tokens(
                request.max_output_tokens,
                default_max_output_tokens.max(1),
            ),
        })
    }

    /// The call with `reasoning_effort` on every request it makes (the JSON
    /// mode body and the fallback alike), or none.
    #[must_use]
    pub const fn with_reasoning_effort(mut self, effort: Option<ReasoningEffort>) -> Self {
        self.reasoning_effort = effort;
        self
    }

    /// The reasoning effort every request of the call carries, if any.
    #[must_use]
    pub const fn reasoning_effort(&self) -> Option<ReasoningEffort> {
        self.reasoning_effort
    }

    /// The system and user messages.
    #[must_use]
    pub const fn messages(&self) -> &[ChatMessage; 2] {
        &self.messages
    }

    /// The `max_tokens` every request of the call carries.
    #[must_use]
    pub const fn max_tokens(&self) -> u32 {
        self.max_tokens
    }

    /// The JSON-mode request body: `model`, `messages`, `reasoning_effort`
    /// (only when the call has one), `response_format` `json_object` and
    /// `max_tokens`, in the reference's order.
    #[must_use]
    pub fn body(&self) -> String {
        self.write_body(&self.messages, true)
    }

    /// The single fallback body after the provider refused JSON mode: no
    /// `response_format`, and the strict-JSON instruction at the end of the
    /// system message.
    #[must_use]
    pub fn fallback_body(&self) -> String {
        self.write_body(&with_strict_json_instruction(&self.messages), false)
    }

    fn write_body(&self, messages: &[ChatMessage], json_mode: bool) -> String {
        let mut out = String::from("{\"model\":");
        json::write_string(&self.model, &mut out);
        out.push_str(",\"messages\":[");
        for (index, message) in messages.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            out.push_str("{\"role\":");
            json::write_string(message.role.as_str(), &mut out);
            out.push_str(",\"content\":");
            json::write_string(&message.content, &mut out);
            out.push('}');
        }
        out.push(']');
        if let Some(effort) = self.reasoning_effort {
            out.push_str(",\"reasoning_effort\":");
            json::write_string(effort.as_str(), &mut out);
        }
        if json_mode {
            out.push_str(",\"response_format\":{\"type\":\"json_object\"}");
        }
        out.push_str(",\"max_tokens\":");
        out.push_str(&self.max_tokens.to_string());
        out.push('}');
        out
    }
}

impl fmt::Debug for ChatCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChatCall")
            .field("model", &self.model)
            .field("messages", &self.messages)
            .field("reasoning_effort", &self.reasoning_effort)
            .field("max_tokens", &self.max_tokens)
            .finish()
    }
}

/// A usable reply. Its `Debug` output leaves the output out.
#[derive(Clone, PartialEq)]
pub struct Completion {
    /// `choices[0].message.content` parsed as JSON, the text itself when it
    /// is not JSON (the schema check and its one repair own that failure), or
    /// `""` when there is no text.
    pub output: Value,
    /// Tokens and the cost by [`Pricing::cost_usd`].
    pub usage: LlmUsage,
    /// The model the provider names, else the configured one.
    pub model: String,
}

impl Completion {
    /// The port's answer.
    #[must_use]
    pub fn into_response(self, provider: Option<String>, latency_ms: u64) -> LlmResponse {
        LlmResponse {
            output: self.output,
            usage: self.usage,
            model: self.model,
            provider,
            latency_ms,
        }
    }
}

impl fmt::Debug for Completion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Completion")
            .field("output", &"<omitted>")
            .field("usage", &self.usage)
            .field("model", &self.model)
            .finish()
    }
}

/// What to do with one HTTP reply.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    /// A 2xx with a body and valid usage.
    Completed(Completion),
    /// A 429 or 5xx: retry while the chain has retries left, then fail with
    /// this error (already not retryable, so the structured call does not
    /// start a second retry loop).
    Retry(LlmError),
    /// A 400 or 422 refusing `response_format`: send the fallback body once.
    ResponseFormatUnsupported,
    /// Any other failure: a 4xx, a body that is not JSON, missing or invalid
    /// usage. Not retried.
    Failed(LlmError),
}

/// Reads one reply: its HTTP status and its body (decoded as UTF-8 with
/// replacement, a leading byte-order mark dropped, as `Response.text()`
/// does).
#[must_use]
pub fn interpret_reply(
    status: u16,
    body: &[u8],
    pricing: &Pricing,
    configured_model: &str,
) -> Reply {
    let text = String::from_utf8_lossy(body);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    if !(200..=299).contains(&status) {
        if is_response_format_rejection(status, text) {
            return Reply::ResponseFormatUnsupported;
        }
        let error = LlmError::gateway(status, classify_gateway_error(status, text), false);
        return if status == 429 || status >= 500 {
            Reply::Retry(error)
        } else {
            Reply::Failed(error)
        };
    }
    let Ok(parsed) = serde_json::from_str::<Value>(text) else {
        return Reply::Failed(LlmError::unavailable(
            "llm provider returned a non-JSON response",
            false,
        ));
    };
    let usage = match usage_of(&parsed, pricing) {
        Ok(usage) => usage,
        Err(error) => return Reply::Failed(error),
    };
    let output = match first_content(&parsed) {
        Some(Value::String(content)) => {
            json::parse(content).unwrap_or_else(|_| Value::String(content.clone()))
        }
        _ => Value::String(String::new()),
    };
    let model = match parsed.get("model") {
        Some(Value::String(model)) if !model.is_empty() => model.clone(),
        _ => configured_model.to_owned(),
    };
    Reply::Completed(Completion {
        output,
        usage,
        model,
    })
}

/// The adapter's wait before retry `retry` (1-based; 0 counts as 1):
/// `base × 2^(retry − 1)` times `0.5 + jitter`, rounded; `jitter` is a random
/// number in [0, 1).
#[must_use]
pub fn retry_delay_ms(retry: u32, base_ms: u64, jitter: f64) -> u64 {
    let exponent = i32::try_from(retry.saturating_sub(1)).unwrap_or(i32::MAX);
    let ceiling = base_ms as f64 * 2_f64.powi(exponent);
    // `as` saturates: an infinite wait becomes `u64::MAX`.
    (ceiling * (0.5 + jitter)).round() as u64
}

/// `choices[0].message.content`, as JavaScript's optional chaining reads it
/// (an object with a `"0"` key also answers `[0]`).
fn first_content(body: &Value) -> Option<&Value> {
    let choice = match body.get("choices")? {
        Value::Array(choices) => choices.first(),
        Value::Object(choices) => choices.get("0"),
        _ => None,
    }?;
    choice.get("message")?.get("content")
}

/// A token count: a JSON number that is a whole number, not negative (and
/// below 2^64).
fn token_count(value: &Value) -> Option<u64> {
    let number = value.as_number()?;
    if let Some(count) = number.as_u64() {
        return Some(count);
    }
    let float = number.as_f64()?;
    // `as` is exact here: a whole number in range.
    (float >= 0.0 && float.fract() == 0.0 && float < 18_446_744_073_709_551_616.0)
        .then_some(float as u64)
}

fn usage_of(body: &Value, pricing: &Pricing) -> Result<LlmUsage, LlmError> {
    let usage = body.get("usage");
    let input = usage
        .and_then(|usage| usage.get("prompt_tokens"))
        .and_then(token_count);
    let output = usage
        .and_then(|usage| usage.get("completion_tokens"))
        .and_then(token_count);
    let cached = match usage
        .and_then(|usage| usage.get("prompt_tokens_details"))
        .and_then(|details| details.get("cached_tokens"))
    {
        None | Some(Value::Null) => Some(0),
        Some(value) => token_count(value),
    };
    let (Some(input), Some(output), Some(cached)) = (input, output, cached) else {
        return Err(LlmError::unavailable(
            "llm provider response missing or invalid usage",
            false,
        ));
    };
    if cached > input {
        return Err(LlmError::unavailable(
            "llm provider response cached tokens exceed prompt tokens",
            false,
        ));
    }
    Ok(LlmUsage {
        input_tokens: input,
        output_tokens: output,
        cached_input_tokens: (cached > 0).then_some(cached),
        cost_usd: Some(pricing.cost_usd(input, cached, output)),
    })
}

/// The internal class of a failed status. The provider's `error.type` is
/// read only to recognize the session-header refusal and never kept.
fn classify_gateway_error(status: u16, body: &str) -> GatewayClassification {
    match status {
        429 => return GatewayClassification::RateLimited,
        500.. => return GatewayClassification::Server,
        401 | 403 => return GatewayClassification::Auth,
        404 => return GatewayClassification::InvalidRequest,
        _ => {}
    }
    let error_type = serde_json::from_str::<Value>(body).ok().and_then(|parsed| {
        parsed
            .get("error")
            .and_then(|error| error.get("type"))
            .and_then(Value::as_str)
            .map(|kind| kind == "MissingSessionID")
    });
    if error_type == Some(true) {
        GatewayClassification::MissingSession
    } else if status >= 400 {
        GatewayClassification::InvalidRequest
    } else {
        GatewayClassification::Unknown
    }
}

/// The reference's `/response_format|json_object|json mode/iu` on a 400 or
/// 422. Unicode case folding maps only U+017F (long s) and U+212A (Kelvin)
/// to ASCII letters besides ASCII itself.
fn is_response_format_rejection(status: u16, body: &str) -> bool {
    const NEEDLES: [&str; 3] = ["response_format", "json_object", "json mode"];
    if status != 400 && status != 422 {
        return false;
    }
    let folded: String = body
        .chars()
        .map(|ch| match ch {
            '\u{17f}' => 's',
            '\u{212a}' => 'k',
            other => other.to_ascii_lowercase(),
        })
        .collect();
    NEEDLES.iter().any(|needle| folded.contains(needle))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn completed(reply: Reply) -> Completion {
        match reply {
            Reply::Completed(completion) => completion,
            other => panic!("not completed: {other:?}"),
        }
    }

    #[test]
    fn prices_must_be_finite_and_not_negative() {
        assert!(Pricing::new(0.0, 0.0, 0.0).is_some());
        assert_eq!(
            Pricing::new(0.15, 0.6, 0.003),
            Some(REFERENCE_DEEPSEEK_PRICING)
        );
        for bad in [f64::NAN, f64::INFINITY, -0.1] {
            assert_eq!(Pricing::new(bad, 1.0, 1.0), None, "{bad}");
            assert_eq!(Pricing::new(1.0, bad, 1.0), None, "{bad}");
            assert_eq!(Pricing::new(1.0, 1.0, bad), None, "{bad}");
        }
        // billed input 1000×0.15 + cached 1000×0.003 + output 500×0.6, per 1M
        let cost = REFERENCE_DEEPSEEK_PRICING.cost_usd(2_000, 1_000, 500);
        assert!((cost - 453.0 / 1_000_000.0).abs() < 1e-15);
    }

    #[test]
    fn url_and_timeout_helpers() {
        assert_eq!(
            completions_url("https://api.deepseek.com//"),
            "https://api.deepseek.com/chat/completions"
        );
        assert_eq!(
            completions_url("https://x.test/v1"),
            "https://x.test/v1/chat/completions"
        );
        assert_eq!(effective_timeout_ms(Some(120_000), 30_000), 120_000);
        assert_eq!(effective_timeout_ms(Some(0), 30_000), 30_000);
        assert_eq!(effective_timeout_ms(None, 30_000), 30_000);
    }

    #[test]
    fn the_key_and_the_provider_body_never_reach_an_error() {
        let marker = "sk-test-synthetic-marker-never-log";
        let body =
            format!(r#"{{"error":{{"type":"{marker}","message":"provider-echo-{marker}"}}}}"#);
        for status in [400, 401, 403, 404, 409, 429, 500] {
            let error =
                match interpret_reply(status, body.as_bytes(), &REFERENCE_DEEPSEEK_PRICING, "m") {
                    Reply::Retry(error) | Reply::Failed(error) => error,
                    other => panic!("{status}: {other:?}"),
                };
            assert!(!error.to_string().contains(marker), "{status}");
            assert!(!format!("{error:?}").contains(marker), "{status}");
        }
        let error = match interpret_reply(
            200,
            format!("not-json-{marker}").as_bytes(),
            &REFERENCE_DEEPSEEK_PRICING,
            "m",
        ) {
            Reply::Failed(error) => error,
            other => panic!("{other:?}"),
        };
        assert!(!format!("{error:?}").contains(marker));
    }

    #[test]
    fn invalid_utf8_is_replaced_not_refused() {
        let mut body = br#"{"model":"m","choices":[{"message":{"content":"\"a"#.to_vec();
        body.push(0xff);
        body.extend_from_slice(br#"\""}}],"usage":{"prompt_tokens":1,"completion_tokens":1}}"#);
        let completion = completed(interpret_reply(
            200,
            &body,
            &REFERENCE_DEEPSEEK_PRICING,
            "m",
        ));
        assert_eq!(completion.output, json!("a\u{fffd}"));
    }

    #[test]
    fn numbers_in_the_output_read_as_javascript_reads_them() {
        let body = json!({
            "choices": [{ "message": { "content": "{\"p50Minutes\": 60.0, \"n\": -0.0, \"r\": 0.5, \"big\": 1e3}" } }],
            "usage": { "prompt_tokens": 1, "completion_tokens": 1 }
        })
        .to_string();
        let completion = completed(interpret_reply(
            200,
            body.as_bytes(),
            &REFERENCE_DEEPSEEK_PRICING,
            "m",
        ));
        assert_eq!(completion.output["p50Minutes"].as_u64(), Some(60));
        assert_eq!(completion.output["n"].as_u64(), Some(0));
        assert_eq!(completion.output["r"].as_f64(), Some(0.5));
        assert_eq!(completion.output["big"].as_u64(), Some(1_000));
        assert_eq!(completion.model, "m");
    }

    #[test]
    fn huge_token_counts_fail_closed() {
        let body = json!({
            "model": "m",
            "choices": [],
            "usage": { "prompt_tokens": 1e300, "completion_tokens": 1 }
        })
        .to_string();
        assert!(matches!(
            interpret_reply(200, body.as_bytes(), &REFERENCE_DEEPSEEK_PRICING, "m"),
            Reply::Failed(_)
        ));
    }

    #[test]
    fn a_chat_call_debug_gives_sizes_only() {
        let input = json!({ "text": "비밀 메모" });
        let request = LlmRequest::new("task_parse", "v1", "llm.task_parse.v1", &input);
        let call = ChatCall::new(&request, "model-x", 0).unwrap();
        assert_eq!(call.max_tokens(), 1, "a zero default becomes 1");
        let debug = format!("{call:?}");
        assert!(!debug.contains("비밀"), "{debug}");
        assert!(debug.contains("content_bytes"), "{debug}");
        let completion = Completion {
            output: json!({ "secret": "비밀" }),
            usage: LlmUsage::default(),
            model: "m".into(),
        };
        assert!(!format!("{completion:?}").contains("비밀"));
    }

    #[test]
    fn a_reasoning_effort_goes_where_the_reference_puts_it_and_nowhere_without_one() {
        let input = json!({ "text": "금요일까지 보고서" });
        let request = LlmRequest::new("task_parse", "v1", "llm.task_parse.v1", &input);
        let plain = ChatCall::new(&request, "deepseek-v4.1-flash", 2_000).unwrap();
        assert_eq!(plain.reasoning_effort(), None);
        let with = plain
            .clone()
            .with_reasoning_effort(Some(ReasoningEffort::Medium));
        // The reference's `#body`: model, messages, reasoning_effort,
        // response_format, max_tokens (`openai-compatible-llm.ts`).
        for (body, tail) in [
            (
                with.body(),
                r#"],"reasoning_effort":"medium","response_format":{"type":"json_object"},"max_tokens":2000}"#,
            ),
            (
                with.fallback_body(),
                r#"],"reasoning_effort":"medium","max_tokens":2000}"#,
            ),
        ] {
            assert!(
                body.starts_with(r#"{"model":"deepseek-v4.1-flash","messages":[{"role":"system","#),
                "{body}"
            );
            assert!(body.ends_with(tail), "{body}");
            assert_eq!(body.matches("reasoning_effort").count(), 1);
        }
        // Without one, the bodies are the ones a call never given an effort
        // makes, byte for byte.
        let none = plain.clone().with_reasoning_effort(None);
        assert_eq!(none.body(), plain.body());
        assert_eq!(none.fallback_body(), plain.fallback_body());
        assert!(!plain.body().contains("reasoning_effort"));
        assert!(!plain.fallback_body().contains("reasoning_effort"));
        // Removing the effort from the body leaves the plain body.
        assert_eq!(
            with.body().replace(r#","reasoning_effort":"medium""#, ""),
            plain.body()
        );
        assert!(format!("{with:?}").contains("Medium"));
    }

    #[test]
    fn hmac_sha256_matches_rfc_4231() {
        let hex = |bytes: [u8; 32]| -> String {
            bytes.iter().map(|byte| format!("{byte:02x}")).collect()
        };
        // Test cases 1, 2 and 6 (a key longer than the block).
        assert_eq!(
            hex(hmac_sha256(&[0x0b; 20], b"Hi There")),
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
        );
        assert_eq!(
            hex(hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert_eq!(
            hex(hmac_sha256(
                &[0xaa; 131],
                b"Test Using Larger Than Block-Size Key - Hash Key First"
            )),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    #[test]
    fn the_opencode_session_id_is_the_references() {
        // Node's createHmac('sha256', secret).update('<owner>:<session>')
        // .digest('hex').slice(0, 32), as openai-compatible-llm.ts makes it.
        let secret: Vec<u8> = (0..32).collect();
        let owner = "0192f1d2-7c4e-7a3b-9c1d-2e3f4a5b6c7d";
        let session = "0192f1d2-7c4e-7a3b-9c1d-000000000001";
        let id = opencode_session_id(&secret, Some(owner), Some(session)).unwrap();
        assert_eq!(id, "9e2fed49bc8ad6327c516708e4889c8d");
        assert!(!id.contains(owner) && !id.contains(session));
        assert_eq!(opencode_session_id(&secret, None, Some(session)), None);
        assert_eq!(opencode_session_id(&secret, Some(owner), None), None);
        assert_ne!(
            opencode_session_id(&secret, Some(owner), Some("another")).unwrap(),
            id
        );
        for host in ["opencode.ai", "OpenCode.AI", "api.opencode.ai"] {
            assert!(is_opencode_host(host), "{host}");
        }
        for host in [
            "api.deepseek.com",
            "opencode.ai.example",
            "notopencode.ai",
            "127.0.0.1",
        ] {
            assert!(!is_opencode_host(host), "{host}");
        }
    }

    #[test]
    fn reasoning_efforts_read_only_their_own_names() {
        for effort in ReasoningEffort::ALL {
            assert_eq!(ReasoningEffort::parse(effort.as_str()), Some(effort));
        }
        assert_eq!(
            ReasoningEffort::ALL.map(ReasoningEffort::as_str),
            ["low", "medium", "high"]
        );
        for other in ["", "Medium", " medium", "minimal", "max", "none", "xhigh"] {
            assert_eq!(ReasoningEffort::parse(other), None, "{other:?}");
        }
    }

    #[test]
    fn delays_saturate() {
        assert_eq!(retry_delay_ms(1, 250, 0.0), 125);
        assert_eq!(retry_delay_ms(2, 100, 0.25), 150);
        assert_eq!(retry_delay_ms(200, u64::MAX, 0.9), u64::MAX);
        // Retries count from 1; a 0 counts as the first.
        assert_eq!(retry_delay_ms(0, 100, 0.5), 100);
    }
}
