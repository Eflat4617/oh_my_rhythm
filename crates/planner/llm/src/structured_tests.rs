//! `run_structured`: the reference's `run-structured.test.ts` and the
//! structured-call cases of `dispatch-hook.test.ts`, with `task_parse@v1` in
//! place of the reference's `type_detection@v1` (not ported, DECISIONS D32).
//! The budget-guard cases of `run-structured.test.ts` are the gate's in the
//! fork (`policy_tests`); a call without a gate does not compile (the
//! `compile_fail` example on `run_structured`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::contract::append_validation_errors;
use crate::error::{LlmError, LlmErrorCode, LlmErrorKind, Unavailable, UnavailableReason};
use crate::fake::{FakeLlm, FakeResponse};
use crate::limits::PromptLimitOverrides;
use crate::port::{AbortSignal, LlmUsage};
use crate::structured::{RunOptions, StructuredResult, Ungated, run_structured};
use crate::test_support::{
    HangingPort, ScriptPort, answer, input, invalid, lock, task_request, usage, valid,
};
use crate::testing::{VirtualTimer, join2};
use crate::timer::{Sleep, Timer};
use crate::validate::validate_output;

const SCHEMA: &str = "llm.task_parse.v1";

fn errors_of(output: &Value) -> Vec<String> {
    validate_output(SCHEMA, output).unwrap().errors()
}

fn repaired(input: &Value, output: &Value) -> Value {
    append_validation_errors(input, &errors_of(output), Some(SCHEMA))
}

fn run<'a, P: crate::structured::GatedPort>(
    timer: &'a VirtualTimer,
    port: &P,
    input: &Value,
    configure: impl FnOnce(&mut RunOptions<'a>),
) -> Result<StructuredResult, LlmError> {
    let mut options = RunOptions::new(timer);
    configure(&mut options);
    timer
        .run(run_structured(port, task_request(input), options))
        .unwrap()
}

fn reason(error: &LlmError) -> Option<UnavailableReason> {
    error.unavailable_kind().map(Unavailable::reason)
}

/// Records every sleep the structured call asks for.
#[derive(Debug, Default)]
struct RecordingTimer {
    inner: VirtualTimer,
    sleeps: Mutex<Vec<u64>>,
}

impl Timer for RecordingTimer {
    fn now_ms(&self) -> u64 {
        self.inner.now()
    }

    fn sleep(&self, ms: u64) -> Sleep<'_> {
        lock(&self.sleeps).push(ms);
        self.inner.sleep(ms)
    }
}

#[test]
fn returns_validated_output_and_usage_from_the_fake() {
    let input = input();
    let fake = FakeLlm::new().with_fixture(
        "task_parse",
        &input,
        FakeResponse::output(valid())
            .with_usage(10, 5, Some(0.001))
            .with_model("fixture-model")
            .with_latency_ms(12),
    );
    let result = run(&VirtualTimer::new(), &Ungated(&fake), &input, |_| {}).unwrap();
    assert_eq!(result.output, valid());
    assert_eq!(result.usage, usage(10, 5, Some(0.001)));
    assert_eq!(result.model, "fixture-model");
    assert_eq!(result.provider, None);
    assert_eq!(result.latency_ms, 12);
    assert_eq!((result.attempts, result.repairs), (1, 0));
    assert_eq!(result.schema_id, SCHEMA);
    assert_eq!(fake.call_count(), 1);
    assert!(
        !format!("{result:?}").contains("leftover"),
        "Debug leaves the output out"
    );
}

#[test]
fn one_invalid_output_is_repaired_once_with_the_errors_and_the_contract() {
    let input = input();
    let fake = FakeLlm::new()
        .with_fixture("task_parse", &input, FakeResponse::output(invalid()))
        .with_fixture(
            "task_parse",
            &repaired(&input, &invalid()),
            FakeResponse::output(valid()),
        );
    let result = run(&VirtualTimer::new(), &Ungated(&fake), &input, |_| {}).unwrap();
    assert_eq!(result.output, valid());
    assert_eq!((result.attempts, result.repairs), (2, 1));
    assert_eq!(fake.call_count(), 2);
    let repair = repaired(&input, &invalid());
    assert!(
        repair["outputContract"]
            .as_str()
            .unwrap()
            .contains("llm.task_parse.v1")
    );
    assert_eq!(repair["text"], input["text"]);
}

#[test]
fn two_invalid_outputs_are_a_schema_violation_after_the_single_repair() {
    let input = input();
    let fake = FakeLlm::new()
        .with_fixture("task_parse", &input, FakeResponse::output(invalid()))
        .with_fixture(
            "task_parse",
            &repaired(&input, &invalid()),
            FakeResponse::output(invalid()),
        );
    let error = run(&VirtualTimer::new(), &Ungated(&fake), &input, |_| {}).unwrap_err();
    assert_eq!(error.code(), LlmErrorCode::SchemaViolation);
    assert_eq!(
        error.kind,
        LlmErrorKind::SchemaViolation {
            schema_id: SCHEMA.into(),
            errors: errors_of(&invalid()),
        }
    );
    assert_eq!(fake.call_count(), 2);
}

#[test]
fn unavailable_is_retried_at_most_twice_with_exponential_backoff() {
    let outage = || Err(LlmError::unavailable("503 from provider", true));
    let port = ScriptPort::new([outage(), outage(), Ok(answer(valid(), usage(1, 1, None)))]);
    let timer = RecordingTimer::default();
    let mut options = RunOptions::new(&timer);
    options.backoff_base_ms = 100;
    let result = timer
        .inner
        .run(run_structured(
            &Ungated(&port),
            task_request(&input()),
            options,
        ))
        .unwrap()
        .unwrap();
    assert_eq!(result.attempts, 3);
    assert_eq!(port.calls(), 3);
    // Each attempt also arms its 20 s timer (the task_parse limit).
    let backoff: Vec<u64> = lock(&timer.sleeps)
        .iter()
        .copied()
        .filter(|ms| *ms != 20_000)
        .collect();
    assert_eq!(backoff, [100, 200]);
    assert_eq!(timer.inner.now(), 300);
}

#[test]
fn unavailable_after_two_retries_is_rethrown() {
    let port =
        ScriptPort::new((0..10).map(|_| Err(LlmError::unavailable("503 from provider", true))));
    let error = run(&VirtualTimer::new(), &Ungated(&port), &input(), |_| {}).unwrap_err();
    assert_eq!(error.to_string(), "503 from provider");
    assert_eq!(port.calls(), 3);
}

#[test]
fn an_error_that_may_not_be_retried_is_not() {
    let port = ScriptPort::new([Err(LlmError::unavailable("auth", false))]);
    let error = run(&VirtualTimer::new(), &Ungated(&port), &input(), |_| {}).unwrap_err();
    assert_eq!(error.to_string(), "auth");
    assert_eq!(port.calls(), 1);
    let budget = ScriptPort::new([Err(LlmError::budget_exceeded(
        crate::error::BudgetLimitKind::Daily,
        1.0,
        1.0,
        crate::error::BudgetBlockReason::LimitReached,
    ))]);
    let error = run(&VirtualTimer::new(), &Ungated(&budget), &input(), |_| {}).unwrap_err();
    assert_eq!(error.code(), LlmErrorCode::BudgetExceeded);
    assert_eq!(budget.calls(), 1);
}

/// Hangs until aborted and keeps every signal it was given.
#[derive(Debug, Default)]
struct WatchingPort {
    inner: HangingPort,
    signals: Mutex<Vec<AbortSignal>>,
}

impl crate::port::LlmPort for WatchingPort {
    fn complete<'a>(&'a self, request: crate::port::LlmRequest<'a>) -> crate::port::LlmFuture<'a> {
        if let Some(signal) = request.signal {
            lock(&self.signals).push(signal.clone());
        }
        self.inner.complete(request)
    }
}

#[test]
fn a_timeout_aborts_the_call_and_is_not_retried() {
    let port = WatchingPort::default();
    let timer = VirtualTimer::new();
    let error = run(&timer, &Ungated(&port), &input(), |options| {
        options.timeout_ms = Some(25);
    })
    .unwrap_err();
    assert_eq!(
        error.unavailable_kind(),
        Some(&Unavailable::Timeout { timeout_ms: 25 })
    );
    assert_eq!(port.inner.calls(), 1);
    assert_eq!(timer.now(), 25);
    let signals = lock(&port.signals);
    assert_eq!(signals.len(), 1);
    assert!(signals[0].is_aborted(), "the attempt's signal fired");
    // No attempt was charged: the error carries a zero total.
    assert_eq!(error.usage, Some(usage(0, 0, Some(0.0))));
}

#[test]
fn a_pre_aborted_signal_never_invokes_the_port() {
    let input = input();
    let fake = FakeLlm::new().with_fixture("task_parse", &input, FakeResponse::output(valid()));
    let signal = AbortSignal::new();
    signal.abort();
    let error = run(&VirtualTimer::new(), &Ungated(&fake), &input, |options| {
        options.signal = Some(&signal);
    })
    .unwrap_err();
    assert_eq!(error.code(), LlmErrorCode::LlmUnavailable);
    assert_eq!(reason(&error), Some(UnavailableReason::Aborted));
    assert_eq!(fake.call_count(), 0);
}

#[test]
fn a_mid_flight_abort_is_not_retried() {
    let port = HangingPort::new();
    let timer = VirtualTimer::new();
    let signal = AbortSignal::new();
    let input = input();
    let mut options = RunOptions::new(&timer);
    options.signal = Some(&signal);
    let gated = Ungated(&port);
    let call = run_structured(&gated, task_request(&input), options);
    let abort_later = async {
        timer.sleep(5).await;
        signal.abort();
    };
    let (result, ()) = timer.run(join2(call, abort_later)).unwrap();
    let error = result.unwrap_err();
    assert_eq!(reason(&error), Some(UnavailableReason::Aborted));
    assert_eq!(port.calls(), 1);
    assert_eq!(timer.now(), 5);
}

fn charged_then(failure: LlmError) -> ScriptPort {
    ScriptPort::new([
        Ok(answer(invalid(), usage(100, 10, Some(0.1)))),
        Err(failure),
    ])
}

#[test]
fn a_rejected_repair_carries_the_first_attempts_usage() {
    for message in ["repair rejected", "connection reset"] {
        let port = charged_then(LlmError::unavailable(message, false));
        let error = run(&VirtualTimer::new(), &Ungated(&port), &input(), |_| {}).unwrap_err();
        assert_eq!(error.to_string(), message);
        assert_eq!(error.usage, Some(usage(100, 10, Some(0.1))));
        assert_eq!(port.calls(), 2);
    }
}

#[test]
fn a_timeout_after_a_charged_first_attempt_carries_that_usage() {
    let port = HangingPort::answering_first(answer(invalid(), usage(100, 10, Some(0.1))));
    let error = run(&VirtualTimer::new(), &Ungated(&port), &input(), |options| {
        options.timeout_ms = Some(10);
    })
    .unwrap_err();
    assert_eq!(
        error.unavailable_kind(),
        Some(&Unavailable::Timeout { timeout_ms: 10 })
    );
    assert_eq!(error.usage, Some(usage(100, 10, Some(0.1))));
}

#[test]
fn usage_a_failed_attempt_carries_is_added_not_overwritten() {
    let failure = LlmError::unavailable("gateway budget rejected the call", false)
        .with_usage(usage(50, 5, Some(0.05)));
    let port = charged_then(failure);
    let error = run(&VirtualTimer::new(), &Ungated(&port), &input(), |_| {}).unwrap_err();
    let total = error.usage.unwrap();
    assert_eq!((total.input_tokens, total.output_tokens), (150, 15));
    assert!((total.cost_usd.unwrap() - 0.15).abs() < 1e-12);
}

#[test]
fn cached_tokens_add_up_across_attempts() {
    let mut first = usage(100, 10, Some(0.1));
    first.cached_input_tokens = Some(40);
    let mut second = usage(120, 20, Some(0.1));
    second.cached_input_tokens = Some(60);
    let port = ScriptPort::new([Ok(answer(invalid(), first)), Ok(answer(valid(), second))]);
    let result = run(&VirtualTimer::new(), &Ungated(&port), &input(), |_| {}).unwrap();
    assert_eq!(result.usage.cached_input_tokens, Some(100));
    assert_eq!(
        (result.usage.input_tokens, result.usage.output_tokens),
        (220, 30)
    );
}

#[test]
fn an_unknown_schema_fails_after_the_charged_attempt() {
    let port = ScriptPort::new([Ok(answer(valid(), usage(3, 4, Some(0.5))))]);
    let input = input();
    let timer = VirtualTimer::new();
    let mut request = task_request(&input);
    request.schema_id = "llm.missing.v1";
    let error = timer
        .run(run_structured(
            &Ungated(&port),
            request,
            RunOptions::new(&timer),
        ))
        .unwrap()
        .unwrap_err();
    assert_eq!(error.code(), LlmErrorCode::UnknownSchema);
    assert_eq!(error.usage, Some(usage(3, 4, Some(0.5))));
}

#[test]
fn on_dispatch_reaches_every_attempt_including_the_repair() {
    let fake = FakeLlm::new().with_prompt_fallback(
        "task_parse",
        FakeResponse::output(json!({ "items": "bogus" })),
    );
    let fired = AtomicUsize::new(0);
    let hook = || {
        fired.fetch_add(1, Ordering::SeqCst);
    };
    let input = input();
    let mut request = task_request(&input);
    request.on_dispatch = Some(&hook);
    let timer = VirtualTimer::new();
    let error = timer
        .run(run_structured(
            &Ungated(&fake),
            request,
            RunOptions::new(&timer),
        ))
        .unwrap()
        .unwrap_err();
    assert_eq!(error.code(), LlmErrorCode::SchemaViolation);
    assert_eq!(fired.load(Ordering::SeqCst), 2);
}

#[test]
fn limits_reach_the_port_only_when_set() {
    let ok = || Ok(answer(valid(), usage(1, 1, None)));
    let input = input();
    let timer = VirtualTimer::new();

    // The prompt's default limits (task_parse: 2,000 tokens, 20 s).
    let port = ScriptPort::new([ok()]);
    run(&timer, &Ungated(&port), &input, |_| {}).unwrap();
    let seen = port.seen();
    assert_eq!(seen[0].timeout_ms, Some(20_000));
    assert_eq!(seen[0].max_output_tokens, Some(2_000));
    assert!(seen[0].had_signal, "every attempt has a signal of its own");

    // A prompt without a limit: no timeout forwarded, unless the total bound
    // trims the attempt.
    let empty = PromptLimitOverrides::empty();
    let port = ScriptPort::new([ok(), ok()]);
    run(&timer, &Ungated(&port), &input, |options| {
        options.prompt_limits = Some(&empty);
    })
    .unwrap();
    run(&timer, &Ungated(&port), &input, |options| {
        options.prompt_limits = Some(&empty);
        options.total_timeout_ms = Some(10);
    })
    .unwrap();
    let seen = port.seen();
    assert_eq!(
        (seen[0].timeout_ms, seen[0].max_output_tokens),
        (None, None)
    );
    assert_eq!(seen[1].timeout_ms, Some(10));

    // An explicit per-call bound wins over the prompt's.
    let port = ScriptPort::new([ok()]);
    let mut request = task_request(&input);
    request.max_output_tokens = Some(123);
    timer
        .run(run_structured(
            &Ungated(&port),
            request,
            RunOptions::new(&timer),
        ))
        .unwrap()
        .unwrap();
    assert_eq!(port.seen()[0].max_output_tokens, Some(123));
}

/// prompt-limits.test.ts: the decomposition limits reach the port, configured
/// limits replace the defaults, explicit values win.
#[test]
fn prompt_limits_reach_the_port() {
    let example = |schema: &str| {
        Ok(answer(
            crate::contract::example_for_schema(schema).unwrap(),
            usage(1, 1, Some(0.0)),
        ))
    };
    let schema = "llm.decomposition.v1";
    let port = ScriptPort::new([
        example(schema),
        example(schema),
        example(schema),
        example(SCHEMA),
    ]);
    let gated = Ungated(&port);
    let timer = VirtualTimer::new();
    let input = json!({ "task": { "estimatedScope": "medium" } });
    let decomposition =
        crate::structured::StructuredRequest::new("decomposition", "v3", schema, &input);
    let configured = PromptLimitOverrides::empty().with(
        "decomposition",
        crate::limits::PromptLimits::new(6_000, 90_000).unwrap(),
    );
    let empty = PromptLimitOverrides::empty();
    let calls: [(crate::structured::StructuredRequest<'_>, RunOptions<'_>); 4] = [
        (decomposition, RunOptions::new(&timer)),
        (
            decomposition,
            RunOptions {
                prompt_limits: Some(&configured),
                ..RunOptions::new(&timer)
            },
        ),
        (
            crate::structured::StructuredRequest {
                max_output_tokens: Some(7_000),
                ..decomposition
            },
            RunOptions {
                timeout_ms: Some(50_000),
                ..RunOptions::new(&timer)
            },
        ),
        (
            task_request(&input),
            RunOptions {
                prompt_limits: Some(&empty),
                ..RunOptions::new(&timer)
            },
        ),
    ];
    for (request, options) in calls {
        timer
            .run(run_structured(&gated, request, options))
            .unwrap()
            .unwrap();
    }
    let seen: Vec<(Option<u32>, Option<u64>)> = port
        .seen()
        .iter()
        .map(|seen| (seen.max_output_tokens, seen.timeout_ms))
        .collect();
    assert_eq!(
        seen,
        [
            (Some(8_000), Some(120_000)),
            (Some(6_000), Some(90_000)),
            (Some(7_000), Some(50_000)),
            (None, None),
        ]
    );
}

/// prompt-limits.test.ts: decomposition times out at 120 s, a prompt without
/// an override at 30 s.
#[test]
fn decomposition_times_out_at_120_s_and_a_prompt_without_limits_at_30_s() {
    let port = HangingPort::new();
    let gated = Ungated(&port);
    let input = json!({ "task": {} });
    let timer = VirtualTimer::new();
    let decomposition = crate::structured::StructuredRequest::new(
        "decomposition",
        "v3",
        "llm.decomposition.v1",
        &input,
    );
    let error = timer
        .run(run_structured(
            &gated,
            decomposition,
            RunOptions::new(&timer),
        ))
        .unwrap()
        .unwrap_err();
    assert_eq!(error.code(), LlmErrorCode::LlmUnavailable);
    assert_eq!(
        error.unavailable_kind(),
        Some(&Unavailable::Timeout {
            timeout_ms: 120_000
        })
    );
    assert_eq!(timer.now(), 120_000);

    let empty = PromptLimitOverrides::empty();
    let timer = VirtualTimer::new();
    let options = RunOptions {
        prompt_limits: Some(&empty),
        ..RunOptions::new(&timer)
    };
    let error = timer
        .run(run_structured(&gated, task_request(&input), options))
        .unwrap()
        .unwrap_err();
    assert_eq!(
        error.unavailable_kind(),
        Some(&Unavailable::Timeout { timeout_ms: 30_000 })
    );
    assert_eq!(timer.now(), 30_000);
}

#[test]
fn the_call_is_a_send_future() {
    fn assert_send<T: Send>(_: &T) {}
    let fake = Arc::new(FakeLlm::new());
    let timer = VirtualTimer::new();
    let input = input();
    let gated = Ungated(Arc::clone(&fake));
    let call = run_structured(&gated, task_request(&input), RunOptions::new(&timer));
    assert_send(&call);
    let usage: LlmUsage = timer.run(call).unwrap().unwrap_err().usage.unwrap();
    assert_eq!(usage.cost_usd, Some(0.0));
}
