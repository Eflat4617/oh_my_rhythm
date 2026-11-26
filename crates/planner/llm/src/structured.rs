//! The structured call (SERVER-SPEC §7.4; `run-structured.ts`): the single
//! entry point of every product caller. It validates the output against the
//! schema, repairs once, bounds each attempt and the whole call in time, and
//! carries the usage of every charged attempt to the caller.
//!
//! Every attempt goes through a [`GatedPort`]: in the app the consent and
//! budget gate ([`crate::policy::PolicyLlm`]); in tests a port wrapped in
//! [`Ungated`]. That replaces the reference's process-wide `BudgetGuard`
//! (PHASE3-PLAN §2.2): a call without a gate does not compile, where the
//! reference throws `BudgetExceeded('not_configured')`.

use std::fmt;
use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Poll;

use serde_json::Value;

use crate::contract::append_validation_errors;
use crate::error::LlmError;
use crate::limits::{
    DEFAULT_STRUCTURED_TIMEOUT_MS, PromptLimitOverrides, PromptLimits, prompt_limits_for,
};
use crate::port::{
    AbortSignal, DispatchHook, LlmFuture, LlmPort, LlmRequest, LlmResponse, LlmUsage,
};
use crate::timer::Timer;
use crate::validate::validate_output;

/// Retries after an `llm_unavailable` that may be retried (05 §8).
pub const DEFAULT_MAX_UNAVAILABLE_RETRIES: u32 = 2;
/// The first retry waits this long, each further one twice as long (no
/// jitter).
pub const DEFAULT_BACKOFF_BASE_MS: u64 = 250;
/// After a timeout or an abort beat an attempt whose gate already reported a
/// charge, wait at most this long for the attempt to settle (FU-54).
pub const DEFAULT_ABORT_SETTLE_GRACE_MS: u64 = 1_000;

/// A port whose every attempt passes the owner's consent and budget gate, or
/// one that a test explicitly lets through ([`Ungated`]). Only these reach
/// [`run_structured`].
pub trait GatedPort: LlmPort {}

impl<P: GatedPort + ?Sized> GatedPort for &P {}
impl<P: GatedPort + ?Sized> GatedPort for Box<P> {}
impl<P: GatedPort + ?Sized> GatedPort for Arc<P> {}

/// A port that skips the consent and budget gate: for tests and fakes only
/// (the reference's `allowUnbudgeted`). Never wrap a provider that spends
/// money in it.
#[derive(Debug, Clone, Copy, Default)]
pub struct Ungated<P>(pub P);

impl<P: LlmPort> LlmPort for Ungated<P> {
    fn complete<'a>(&'a self, request: LlmRequest<'a>) -> LlmFuture<'a> {
        self.0.complete(request)
    }
}

impl<P: LlmPort> GatedPort for Ungated<P> {}

/// What a caller asks of [`run_structured`] (the reference's
/// `StructuredLlmRequest`). Its `Debug` output leaves the input out.
#[derive(Clone, Copy)]
pub struct StructuredRequest<'a> {
    /// The prompt id, such as `decomposition`.
    pub prompt_id: &'a str,
    /// The prompt version, such as `v4`.
    pub version: &'a str,
    /// The schema the output must match.
    pub schema_id: &'a str,
    /// The structured input.
    pub input: &'a Value,
    /// The owner whose consent and budget apply.
    pub owner_id: Option<&'a str>,
    /// The logical conversation (an intake session id or a run id).
    pub session_key: Option<&'a str>,
    /// The pending agent run; the ledger rows of every attempt link to it.
    pub agent_run_id: Option<&'a str>,
    /// The per-call output bound; absent, the prompt's limit (if any).
    pub max_output_tokens: Option<u32>,
    /// Forwarded to every attempt (see [`LlmRequest::on_dispatch`]).
    pub on_dispatch: Option<DispatchHook<'a>>,
}

impl<'a> StructuredRequest<'a> {
    /// A request with no owner, session, run, bound or hook.
    #[must_use]
    pub const fn new(
        prompt_id: &'a str,
        version: &'a str,
        schema_id: &'a str,
        input: &'a Value,
    ) -> Self {
        Self {
            prompt_id,
            version,
            schema_id,
            input,
            owner_id: None,
            session_key: None,
            agent_run_id: None,
            max_output_tokens: None,
            on_dispatch: None,
        }
    }
}

impl fmt::Debug for StructuredRequest<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StructuredRequest")
            .field("prompt_id", &self.prompt_id)
            .field("version", &self.version)
            .field("schema_id", &self.schema_id)
            .field("input", &"<omitted>")
            .field("owner_id", &self.owner_id)
            .field("session_key", &self.session_key)
            .field("agent_run_id", &self.agent_run_id)
            .field("max_output_tokens", &self.max_output_tokens)
            .field("on_dispatch", &self.on_dispatch.is_some())
            .finish()
    }
}

/// How [`run_structured`] runs (the reference's `RunStructuredOptions`).
#[derive(Clone, Copy)]
pub struct RunOptions<'a> {
    /// Attempt timers, backoff and the total deadline's clock.
    pub timer: &'a dyn Timer,
    /// The caller's abort switch.
    pub signal: Option<&'a AbortSignal>,
    /// The per-attempt timeout; absent, the prompt's limit, else 30 s.
    pub timeout_ms: Option<u64>,
    /// The bound of the whole call: every attempt, the backoff and the one
    /// repair. Each attempt's timer is the smaller of its timeout and the
    /// time left; with nothing left the call fails as a timeout before
    /// another attempt is reserved. Absent or zero: no bound.
    pub total_timeout_ms: Option<u64>,
    /// Per-prompt limits; a set given here replaces the defaults as a whole.
    pub prompt_limits: Option<&'a PromptLimitOverrides>,
    /// Retries after a retryable `llm_unavailable`.
    pub max_unavailable_retries: u32,
    /// The first retry's wait.
    pub backoff_base_ms: u64,
    /// How long an aborted, already-charged attempt may take to settle.
    pub abort_settle_grace_ms: u64,
}

impl<'a> RunOptions<'a> {
    /// The defaults: no signal, the prompt's limits, no total bound, two
    /// retries from 250 ms, a 1 s settle grace.
    #[must_use]
    pub const fn new(timer: &'a dyn Timer) -> Self {
        Self {
            timer,
            signal: None,
            timeout_ms: None,
            total_timeout_ms: None,
            prompt_limits: None,
            max_unavailable_retries: DEFAULT_MAX_UNAVAILABLE_RETRIES,
            backoff_base_ms: DEFAULT_BACKOFF_BASE_MS,
            abort_settle_grace_ms: DEFAULT_ABORT_SETTLE_GRACE_MS,
        }
    }
}

impl fmt::Debug for RunOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunOptions")
            .field("signal", &self.signal)
            .field("timeout_ms", &self.timeout_ms)
            .field("total_timeout_ms", &self.total_timeout_ms)
            .field("prompt_limits", &self.prompt_limits)
            .field("max_unavailable_retries", &self.max_unavailable_retries)
            .field("backoff_base_ms", &self.backoff_base_ms)
            .field("abort_settle_grace_ms", &self.abort_settle_grace_ms)
            .finish_non_exhaustive()
    }
}

/// A validated answer (the reference's `RunStructuredResult`). Its `Debug`
/// output leaves the output out.
#[derive(Clone, PartialEq)]
pub struct StructuredResult {
    /// The output; it matches the schema.
    pub output: Value,
    /// The usage of every attempt, summed.
    pub usage: LlmUsage,
    /// The model of the last attempt.
    pub model: String,
    /// The provider of the last attempt.
    pub provider: Option<String>,
    /// The latency of the last attempt.
    pub latency_ms: u64,
    /// Attempts made, the repair included.
    pub attempts: u32,
    /// Repairs made (0 or 1).
    pub repairs: u32,
    /// The schema the output matches.
    pub schema_id: String,
}

impl fmt::Debug for StructuredResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StructuredResult")
            .field("output", &"<omitted>")
            .field("usage", &self.usage)
            .field("model", &self.model)
            .field("provider", &self.provider)
            .field("latency_ms", &self.latency_ms)
            .field("attempts", &self.attempts)
            .field("repairs", &self.repairs)
            .field("schema_id", &self.schema_id)
            .finish()
    }
}

/// The usage of several attempts. The cost starts at zero, as the
/// reference's total does, so a call whose attempts reported no cost still
/// reports `Some(0.0)`.
#[derive(Debug, Default)]
struct UsageTotal {
    input_tokens: u64,
    output_tokens: u64,
    cached_input_tokens: Option<u64>,
    cost_usd: f64,
}

impl UsageTotal {
    fn add(&mut self, usage: &LlmUsage) {
        self.input_tokens = self.input_tokens.saturating_add(usage.input_tokens);
        self.output_tokens = self.output_tokens.saturating_add(usage.output_tokens);
        if let Some(cached) = usage.cached_input_tokens {
            self.cached_input_tokens =
                Some(self.cached_input_tokens.unwrap_or(0).saturating_add(cached));
        }
        if let Some(cost) = usage.cost_usd {
            self.cost_usd += cost;
        }
    }

    const fn usage(&self) -> LlmUsage {
        LlmUsage {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cached_input_tokens: self.cached_input_tokens,
            cost_usd: Some(self.cost_usd),
        }
    }
}

fn is_aborted(signal: Option<&AbortSignal>) -> bool {
    signal.is_some_and(AbortSignal::is_aborted)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Every write replaces the whole value, so a poisoned lock holds a
    // consistent one.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// `base × 2^(retry − 1)`, saturating.
fn backoff_ms(base_ms: u64, retry: u32) -> u64 {
    base_ms.saturating_mul(2_u64.saturating_pow(retry.saturating_sub(1)))
}

/// Runs one structured call: attempts the port, validates the output, repairs
/// once with the validation errors and the output contract appended to the
/// input, and retries a retryable `llm_unavailable` at most
/// [`RunOptions::max_unavailable_retries`] times. Aborts and timeouts are
/// never retried.
///
/// Only a [`GatedPort`] is accepted. A port that skips the gate does not
/// compile:
///
/// ```compile_fail,E0277
/// # use ohmydate_llm::{FakeLlm, RunOptions, StructuredRequest, Timer, run_structured};
/// # fn timer() -> &'static dyn Timer { unimplemented!() }
/// let fake = FakeLlm::new();
/// let input = serde_json::json!({});
/// let request = StructuredRequest::new("task_parse", "v1", "llm.task_parse.v1", &input);
/// let port = &fake;
/// let _call = run_structured(&port, request, RunOptions::new(timer()));
/// ```
///
/// A test lets a fake through explicitly:
///
/// ```no_run
/// # use ohmydate_llm::{FakeLlm, RunOptions, StructuredRequest, Timer, Ungated, run_structured};
/// # fn timer() -> &'static dyn Timer { unimplemented!() }
/// let fake = FakeLlm::new();
/// let input = serde_json::json!({});
/// let request = StructuredRequest::new("task_parse", "v1", "llm.task_parse.v1", &input);
/// let port = Ungated(&fake);
/// let _call = run_structured(&port, request, RunOptions::new(timer()));
/// ```
///
/// # Errors
///
/// The last attempt's [`LlmError`], or `schema_violation` after the repair.
/// Every error carries the summed usage of all charged attempts, so the
/// caller records the full billable total.
pub async fn run_structured<P: GatedPort + ?Sized>(
    port: &P,
    request: StructuredRequest<'_>,
    options: RunOptions<'_>,
) -> Result<StructuredResult, LlmError> {
    let limits = match options.prompt_limits {
        Some(set) => set.get(request.prompt_id),
        None => prompt_limits_for(request.prompt_id),
    };
    let timeout_ms = options
        .timeout_ms
        .or_else(|| limits.map(PromptLimits::timeout_ms))
        .unwrap_or(DEFAULT_STRUCTURED_TIMEOUT_MS);
    let total_timeout_ms = options.total_timeout_ms.filter(|ms| *ms > 0);
    let deadline = total_timeout_ms.map(|ms| options.timer.now_ms().saturating_add(ms));
    let max_output_tokens = request
        .max_output_tokens
        .or_else(|| limits.map(PromptLimits::max_output_tokens));
    // The adapter's own timer gets the attempt's timeout only when it is not
    // the historical default, so it never undercuts a longer call budget.
    let forward_timeout = options.timeout_ms.is_some() || limits.is_some();

    let mut total = UsageTotal::default();
    let mut attempts = 0_u32;
    let mut repairs = 0_u32;
    let mut unavailable_retries = 0_u32;
    let mut repaired_input: Option<Value> = None;

    let outcome = loop {
        if is_aborted(options.signal) {
            break Err(LlmError::aborted());
        }
        // FU-76: never start (or reserve) an attempt the total bound cannot
        // cover.
        let remaining_ms = match deadline {
            None => timeout_ms,
            Some(deadline) => deadline.saturating_sub(options.timer.now_ms()),
        };
        if remaining_ms == 0 {
            break Err(LlmError::timeout(total_timeout_ms.unwrap_or(timeout_ms)));
        }
        let attempt_timeout_ms = timeout_ms.min(remaining_ms);
        attempts += 1;

        let attempt = LlmRequest {
            prompt_id: request.prompt_id,
            version: request.version,
            schema_id: request.schema_id,
            input: repaired_input.as_ref().unwrap_or(request.input),
            owner_id: request.owner_id,
            session_key: request.session_key,
            agent_run_id: request.agent_run_id,
            max_output_tokens,
            timeout_ms: (forward_timeout || attempt_timeout_ms < timeout_ms)
                .then_some(attempt_timeout_ms),
            signal: None,
            on_dispatch: request.on_dispatch,
            on_charge: None,
        };
        let response = match call_with_timeout(port, attempt, attempt_timeout_ms, &options).await {
            Ok(response) => response,
            Err(error) => {
                // A failed attempt can still be billed (the gate settles its
                // reservation); keep that usage before deciding anything.
                if let Some(usage) = &error.usage {
                    total.add(usage);
                }
                // Aborts and timeouts are never retried, and neither is an
                // error the adapter already retried or that no retry helps.
                let retryable = error
                    .unavailable_kind()
                    .is_some_and(|unavailable| unavailable.retryable());
                if !retryable {
                    break Err(error);
                }
                if is_aborted(options.signal) {
                    break Err(LlmError::aborted());
                }
                if unavailable_retries < options.max_unavailable_retries {
                    unavailable_retries += 1;
                    options
                        .timer
                        .sleep(backoff_ms(options.backoff_base_ms, unavailable_retries))
                        .await;
                    continue;
                }
                break Err(error);
            }
        };

        total.add(&response.usage);
        let validation = match validate_output(request.schema_id, &response.output) {
            Ok(validation) => validation,
            Err(error) => break Err(error),
        };
        if validation.is_valid() {
            break Ok(StructuredResult {
                output: response.output,
                usage: total.usage(),
                model: response.model,
                provider: response.provider,
                latency_ms: response.latency_ms,
                attempts,
                repairs,
                schema_id: request.schema_id.to_owned(),
            });
        }
        let errors = validation.errors();
        if repairs == 0 {
            repairs += 1;
            repaired_input = Some(append_validation_errors(
                request.input,
                &errors,
                Some(request.schema_id),
            ));
            continue;
        }
        break Err(LlmError::schema_violation(request.schema_id, errors));
    };
    // Every terminal error reports the usage of all charged attempts.
    outcome.map_err(|error| error.with_usage(total.usage()))
}

/// One attempt raced against its timer and the caller's signal. The port sees
/// a signal of its own that fires when the race is lost.
async fn call_with_timeout<P: LlmPort + ?Sized>(
    port: &P,
    request: LlmRequest<'_>,
    timeout_ms: u64,
    options: &RunOptions<'_>,
) -> Result<LlmResponse, LlmError> {
    // A pre-aborted call never dispatches (no reservation, no charge).
    if is_aborted(options.signal) {
        return Err(LlmError::aborted());
    }
    // A child of the caller's signal: the caller's abort reaches the attempt
    // at once (the gate checks it right after reserving), while the attempt's
    // own abort (its timer) leaves the caller's signal alone.
    let attempt_signal = options
        .signal
        .map_or_else(AbortSignal::new, AbortSignal::child);
    // FU-54: the latest charge the gate reported for this attempt (its
    // reservation as soon as it is made, then the settled amount).
    let charge: Mutex<Option<LlmUsage>> = Mutex::new(None);
    let upstream = request.on_charge;
    let record_charge = |usage: &LlmUsage| {
        *lock(&charge) = Some(*usage);
        if let Some(hook) = upstream {
            hook(usage);
        }
    };
    let request = LlmRequest {
        signal: Some(&attempt_signal),
        on_charge: Some(&record_charge),
        ..request
    };
    let mut call = port.complete(request);
    let mut timer = options.timer.sleep(timeout_ms);
    let mut caller_abort = options.signal.map(AbortSignal::aborted);
    let raced = poll_fn(|cx| {
        if let Poll::Ready(result) = call.as_mut().poll(cx) {
            return Poll::Ready(Ok(result));
        }
        if let Some(abort) = caller_abort.as_mut()
            && Pin::new(abort).poll(cx).is_ready()
        {
            return Poll::Ready(Err(LlmError::aborted()));
        }
        if timer.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(LlmError::timeout(timeout_ms)));
        }
        Poll::Pending
    })
    .await;
    let mut race_error = match raced {
        Ok(result) => return result,
        Err(error) => error,
    };
    attempt_signal.abort();
    // FU-54: the attempt's own error (with what its gate settled) is never
    // seen here. When the gate reported a charge, give the aborted attempt a
    // bounded moment to settle and carry its final charge, so the run's cost
    // matches the ledger. An attempt without a charge is not waited for.
    let charged = lock(&charge).is_some();
    if charged {
        settled_within(call.as_mut(), options.timer, options.abort_settle_grace_ms).await;
        let usage = *lock(&charge);
        if let Some(usage) = usage {
            race_error = race_error.with_usage(usage);
        }
    }
    Err(race_error)
}

/// Completes when `call` does or after `grace_ms`, whichever is first. A call
/// still running afterwards is dropped by the caller; its gate then leaves the
/// reservation open for recovery.
async fn settled_within<F: Future + ?Sized>(
    mut call: Pin<&mut F>,
    timer: &dyn Timer,
    grace_ms: u64,
) {
    if grace_ms == 0 {
        return;
    }
    let mut grace = timer.sleep(grace_ms);
    poll_fn(|cx| {
        if call.as_mut().poll(cx).is_ready() || grace.as_mut().poll(cx).is_ready() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_and_saturates() {
        assert_eq!(backoff_ms(100, 1), 100);
        assert_eq!(backoff_ms(100, 2), 200);
        assert_eq!(backoff_ms(250, 3), 1_000);
        assert_eq!(backoff_ms(u64::MAX, 2), u64::MAX);
        assert_eq!(backoff_ms(1, 200), u64::MAX);
    }

    #[test]
    fn usage_totals_keep_the_cached_count_only_when_reported() {
        let mut total = UsageTotal::default();
        assert_eq!(
            total.usage(),
            LlmUsage {
                input_tokens: 0,
                output_tokens: 0,
                cached_input_tokens: None,
                cost_usd: Some(0.0)
            }
        );
        total.add(&LlmUsage {
            input_tokens: 3,
            output_tokens: 4,
            cached_input_tokens: None,
            cost_usd: None,
        });
        total.add(&LlmUsage {
            input_tokens: 1,
            output_tokens: 1,
            cached_input_tokens: Some(2),
            cost_usd: Some(0.5),
        });
        assert_eq!(
            total.usage(),
            LlmUsage {
                input_tokens: 4,
                output_tokens: 5,
                cached_input_tokens: Some(2),
                cost_usd: Some(0.5)
            }
        );
    }
}
