//! The deterministic fake provider (SERVER-SPEC §7.17; `fake-llm.ts`).
//!
//! Fixtures are keyed by the prompt id and a hash of the input; a prompt can
//! also have a fallback answer for any input. Every call is recorded. Without
//! a fixture the fake is unavailable (retryable), so a caller with no fixture
//! falls back to manual mode, as the reference's default provider does.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde_json::Value;

use crate::error::LlmError;
use crate::json;
use crate::port::{LlmFuture, LlmPort, LlmRequest, LlmResponse, LlmUsage};

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// The model name the fake reports.
pub const FAKE_MODEL: &str = "fake-llm";

/// The 64-bit FNV-1a hash of the input's canonical JSON, as 16 lowercase hex
/// digits. Key order does not matter; the value is the reference's for the
/// same input.
#[must_use]
pub fn hash_input(input: &Value) -> String {
    let hash = json::canonical(input)
        .bytes()
        .fold(FNV_OFFSET, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(FNV_PRIME)
        });
    format!("{hash:016x}")
}

/// `<prompt_id>#<hash>`, the key of a fixture.
#[must_use]
pub fn fixture_key(prompt_id: &str, input: &Value) -> String {
    format!("{prompt_id}#{}", hash_input(input))
}

/// What the fake answers for a fixture.
#[derive(Clone, PartialEq)]
pub enum FakeResponse {
    /// An answer.
    Output {
        /// The raw output (not validated by the fake).
        output: Value,
        /// Prompt tokens reported.
        input_tokens: u64,
        /// Completion tokens reported.
        output_tokens: u64,
        /// The cost reported, if any (the fake may leave it out).
        cost_usd: Option<f64>,
        /// The model reported; [`FAKE_MODEL`] when absent.
        model: Option<String>,
        /// The latency reported.
        latency_ms: u64,
    },
    /// A failure.
    Error(LlmError),
}

impl FakeResponse {
    /// An answer with no usage or cost.
    #[must_use]
    pub const fn output(output: Value) -> Self {
        Self::Output {
            output,
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: None,
            model: None,
            latency_ms: 0,
        }
    }

    /// A failure.
    #[must_use]
    pub const fn error(error: LlmError) -> Self {
        Self::Error(error)
    }

    /// The same answer reporting this usage (a failure is unchanged).
    #[must_use]
    pub fn with_usage(mut self, input: u64, output: u64, cost: Option<f64>) -> Self {
        if let Self::Output {
            input_tokens,
            output_tokens,
            cost_usd,
            ..
        } = &mut self
        {
            *input_tokens = input;
            *output_tokens = output;
            *cost_usd = cost;
        }
        self
    }

    /// The same answer reporting this model.
    #[must_use]
    pub fn with_model(mut self, name: &str) -> Self {
        if let Self::Output { model, .. } = &mut self {
            *model = Some(name.to_owned());
        }
        self
    }

    /// The same answer reporting this latency.
    #[must_use]
    pub fn with_latency_ms(mut self, latency: u64) -> Self {
        if let Self::Output { latency_ms, .. } = &mut self {
            *latency_ms = latency;
        }
        self
    }
}

impl fmt::Debug for FakeResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Output {
                input_tokens,
                output_tokens,
                cost_usd,
                model,
                latency_ms,
                ..
            } => f
                .debug_struct("Output")
                .field("output", &"<omitted>")
                .field("input_tokens", input_tokens)
                .field("output_tokens", output_tokens)
                .field("cost_usd", cost_usd)
                .field("model", model)
                .field("latency_ms", latency_ms)
                .finish(),
            Self::Error(error) => f.debug_tuple("Error").field(error).finish(),
        }
    }
}

/// One recorded call.
#[derive(Clone, PartialEq)]
pub struct FakeCall {
    /// Its place among the calls, from 0.
    pub index: usize,
    /// The prompt id.
    pub prompt_id: String,
    /// The prompt version.
    pub version: String,
    /// The schema id.
    pub schema_id: String,
    /// [`hash_input`] of the input.
    pub input_hash: String,
    /// The input itself, only for a fake made with
    /// [`FakeLlm::recording_inputs`].
    pub input: Option<Value>,
}

impl fmt::Debug for FakeCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FakeCall")
            .field("index", &self.index)
            .field("prompt_id", &self.prompt_id)
            .field("version", &self.version)
            .field("schema_id", &self.schema_id)
            .field("input_hash", &self.input_hash)
            .field("input", &self.input.as_ref().map(|_| "<omitted>"))
            .finish()
    }
}

/// The fake provider.
#[derive(Default)]
pub struct FakeLlm {
    fixtures: BTreeMap<String, FakeResponse>,
    fallbacks: BTreeMap<String, FakeResponse>,
    record_inputs: bool,
    calls: Mutex<Vec<FakeCall>>,
}

impl FakeLlm {
    /// A fake with no fixtures that keeps no inputs.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A fake that keeps each call's input, for tests that look at what was
    /// sent. Off by default so a fake never retains prompt bodies.
    #[must_use]
    pub fn recording_inputs() -> Self {
        Self {
            record_inputs: true,
            ..Self::default()
        }
    }

    /// Answers `response` for exactly this prompt and input.
    pub fn add_fixture(&mut self, prompt_id: &str, input: &Value, response: FakeResponse) {
        self.fixtures
            .insert(fixture_key(prompt_id, input), response);
    }

    /// [`Self::add_fixture`], by value.
    #[must_use]
    pub fn with_fixture(mut self, prompt_id: &str, input: &Value, response: FakeResponse) -> Self {
        self.add_fixture(prompt_id, input, response);
        self
    }

    /// Answers `response` for any input of `prompt_id` without an exact
    /// fixture (for inputs that hold generated blocks).
    pub fn add_prompt_fallback(&mut self, prompt_id: &str, response: FakeResponse) {
        self.fallbacks.insert(prompt_id.to_owned(), response);
    }

    /// [`Self::add_prompt_fallback`], by value.
    #[must_use]
    pub fn with_prompt_fallback(mut self, prompt_id: &str, response: FakeResponse) -> Self {
        self.add_prompt_fallback(prompt_id, response);
        self
    }

    fn recorded(&self) -> MutexGuard<'_, Vec<FakeCall>> {
        // Pushing a call is the only write; a poisoned lock holds whole calls.
        self.calls.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Every call so far, in order.
    #[must_use]
    pub fn calls(&self) -> Vec<FakeCall> {
        self.recorded().clone()
    }

    /// How many calls were made.
    #[must_use]
    pub fn call_count(&self) -> usize {
        self.recorded().len()
    }

    /// The answer to one request, synchronously: records the call, calls
    /// `on_dispatch` (the fake "receives" the prompt), then looks up the
    /// fixture, else the prompt's fallback.
    ///
    /// # Errors
    ///
    /// The fixture's error, or a retryable [`LlmError`] `llm_unavailable`
    /// when there is no fixture.
    pub fn answer(&self, request: &LlmRequest<'_>) -> Result<LlmResponse, LlmError> {
        let input_hash = hash_input(request.input);
        {
            let mut calls = self.recorded();
            let index = calls.len();
            calls.push(FakeCall {
                index,
                prompt_id: request.prompt_id.to_owned(),
                version: request.version.to_owned(),
                schema_id: request.schema_id.to_owned(),
                input_hash: input_hash.clone(),
                input: self.record_inputs.then(|| request.input.clone()),
            });
        }
        request.dispatched();
        let response = self
            .fixtures
            .get(&format!("{}#{input_hash}", request.prompt_id))
            .or_else(|| self.fallbacks.get(request.prompt_id));
        match response {
            None => Err(LlmError::unavailable(
                format!(
                    "no fake fixture for {} (input {input_hash})",
                    request.prompt_id
                ),
                true,
            )),
            Some(FakeResponse::Error(error)) => Err(error.clone()),
            Some(FakeResponse::Output {
                output,
                input_tokens,
                output_tokens,
                cost_usd,
                model,
                latency_ms,
            }) => Ok(LlmResponse {
                output: output.clone(),
                usage: LlmUsage {
                    input_tokens: *input_tokens,
                    output_tokens: *output_tokens,
                    cached_input_tokens: None,
                    cost_usd: *cost_usd,
                },
                model: model.clone().unwrap_or_else(|| FAKE_MODEL.to_owned()),
                provider: None,
                latency_ms: *latency_ms,
            }),
        }
    }
}

impl LlmPort for FakeLlm {
    fn complete<'a>(&'a self, request: LlmRequest<'a>) -> LlmFuture<'a> {
        let result = self.answer(&request);
        Box::pin(std::future::ready(result))
    }
}

impl fmt::Debug for FakeLlm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FakeLlm")
            .field("fixtures", &self.fixtures.len())
            .field("fallbacks", &self.fallbacks.keys().collect::<Vec<_>>())
            .field("record_inputs", &self.record_inputs)
            .field("calls", &self.call_count())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;
    use std::pin::pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::{Context, Poll, Waker};

    use serde_json::json;

    use super::*;
    use crate::error::Unavailable;

    /// Runs a future that completes without waiting (the fake's do).
    fn now<F: Future>(future: F) -> F::Output {
        match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(output) => output,
            Poll::Pending => panic!("the fake never waits"),
        }
    }

    fn request<'a>(prompt: &'a str, input: &'a Value) -> LlmRequest<'a> {
        LlmRequest::new(prompt, "v1", "llm.questions.v1", input)
    }

    #[test]
    fn hashing_is_order_insensitive_and_deterministic() {
        assert_eq!(
            hash_input(&json!({ "a": 1, "b": 2 })),
            hash_input(&json!({ "b": 2, "a": 1 }))
        );
        assert_ne!(
            hash_input(&json!({ "a": 1 })),
            hash_input(&json!({ "a": 2 }))
        );
        assert_eq!(hash_input(&json!([1, 2, 3])), hash_input(&json!([1, 2, 3])));
        assert_eq!(
            fixture_key("questions", &json!({ "a": 1 })),
            format!("questions#{}", hash_input(&json!({ "a": 1 })))
        );
        // `String(-0)` is "0", and `1.0` is the number 1.
        assert_eq!(hash_input(&json!(-0.0)), hash_input(&json!(0)));
        assert_eq!(
            hash_input(&json!({ "n": 1.0 })),
            hash_input(&json!({ "n": 1 }))
        );
        assert_eq!(hash_input(&json!({})).len(), 16);
    }

    #[test]
    fn every_call_is_recorded_with_its_input_hash() {
        let input = json!({ "known": {} });
        let fake = FakeLlm::new().with_fixture(
            "questions",
            &input,
            FakeResponse::output(json!({ "questions": [] })),
        );
        let response = now(fake.complete(request("questions", &input))).unwrap();
        assert_eq!(response.output, json!({ "questions": [] }));
        assert_eq!(response.model, FAKE_MODEL);
        assert_eq!(response.usage, LlmUsage::default());
        assert_eq!(response.provider, None);
        assert_eq!(
            fake.calls(),
            [FakeCall {
                index: 0,
                prompt_id: "questions".into(),
                version: "v1".into(),
                schema_id: "llm.questions.v1".into(),
                input_hash: hash_input(&input),
                input: None,
            }]
        );
    }

    #[test]
    fn the_configured_error_is_returned() {
        let input = json!({ "known": {} });
        let fake = FakeLlm::new().with_fixture(
            "questions",
            &input,
            FakeResponse::error(LlmError::unavailable("fixture outage", true)),
        );
        let error = now(fake.complete(request("questions", &input))).unwrap_err();
        assert_eq!(error.to_string(), "fixture outage");
    }

    #[test]
    fn no_fixture_is_a_retryable_unavailability() {
        let fake = FakeLlm::new();
        let input = json!({});
        let error = now(fake.complete(request("questions", &input))).unwrap_err();
        assert_eq!(error.code().as_str(), "llm_unavailable");
        assert!(matches!(
            error.unavailable_kind(),
            Some(Unavailable::Provider {
                retryable: true,
                ..
            })
        ));
        assert_eq!(
            error.to_string(),
            format!(
                "no fake fixture for questions (input {})",
                hash_input(&input)
            )
        );
        assert_eq!(fake.call_count(), 1);
    }

    #[test]
    fn dispatch_fires_per_call_and_inputs_are_kept_only_when_asked() {
        let detection = json!({ "classification": "new", "confidence": 0.9, "reasons": ["r"] });
        let input = json!({ "title": "x" });
        let plain = FakeLlm::new()
            .with_prompt_fallback("type_detection", FakeResponse::output(detection.clone()));
        let fired = AtomicUsize::new(0);
        let hook = || {
            fired.fetch_add(1, Ordering::SeqCst);
        };
        let hooked = LlmRequest {
            on_dispatch: Some(&hook),
            ..request("type_detection", &input)
        };
        now(plain.complete(hooked)).unwrap();
        assert_eq!(fired.load(Ordering::SeqCst), 1);
        assert_eq!(plain.calls()[0].input, None);

        let recording = FakeLlm::recording_inputs()
            .with_prompt_fallback("type_detection", FakeResponse::output(detection));
        now(recording.complete(request("type_detection", &input))).unwrap();
        assert_eq!(recording.calls()[0].input, Some(input.clone()));
        assert_eq!(recording.calls()[0].input_hash, hash_input(&input));

        // A call without a fixture still dispatches: the fake received it.
        now(FakeLlm::new().complete(hooked)).unwrap_err();
        assert_eq!(fired.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn exact_fixtures_win_over_the_prompt_fallback() {
        let input = json!({ "title": "x" });
        let other = json!({ "other": 1 });
        let fake = FakeLlm::new()
            .with_fixture(
                "type_detection",
                &input,
                FakeResponse::output(json!({ "exact": true })),
            )
            .with_prompt_fallback(
                "type_detection",
                FakeResponse::output(json!({ "fallback": true })),
            );
        assert_eq!(
            now(fake.complete(request("type_detection", &input)))
                .unwrap()
                .output,
            json!({ "exact": true })
        );
        assert_eq!(
            now(fake.complete(request("type_detection", &other)))
                .unwrap()
                .output,
            json!({ "fallback": true })
        );
        assert!(now(fake.complete(request("decomposition", &input))).is_err());
    }

    #[test]
    fn usage_model_and_latency_come_from_the_fixture() {
        let input = json!({});
        let fake = FakeLlm::new().with_prompt_fallback(
            "task_parse",
            FakeResponse::output(json!({ "items": [], "leftover": "" }))
                .with_usage(10, 20, Some(0.001))
                .with_model("m")
                .with_latency_ms(7),
        );
        let response = now(fake.complete(request("task_parse", &input))).unwrap();
        assert_eq!(
            response.usage,
            LlmUsage {
                input_tokens: 10,
                output_tokens: 20,
                cached_input_tokens: None,
                cost_usd: Some(0.001),
            }
        );
        assert_eq!((response.model.as_str(), response.latency_ms), ("m", 7));
        // Builders leave a failure as it is.
        let error = FakeResponse::error(LlmError::aborted())
            .with_usage(1, 1, None)
            .with_model("m");
        assert_eq!(error, FakeResponse::error(LlmError::aborted()));
    }

    #[test]
    fn debug_output_leaves_inputs_and_outputs_out() {
        let input = json!({ "title": "secret plan" });
        let fake = FakeLlm::recording_inputs()
            .with_prompt_fallback("p", FakeResponse::output(json!({ "echo": "secret plan" })));
        now(fake.complete(request("p", &input))).unwrap();
        let text = format!(
            "{fake:?} {:?} {:?}",
            fake.calls(),
            FakeResponse::output(json!("secret"))
        );
        assert!(!text.contains("secret"), "{text}");
    }
}
