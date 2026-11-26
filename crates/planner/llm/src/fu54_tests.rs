//! FU-54 and FU-76: the reference's `fu54-abort-usage.test.ts`. A timeout or
//! an abort that beats an attempt carries the attempt's charge (the run's cost
//! equals the ledger), an abort before dispatch costs nothing, the bound and
//! the adapter share one message builder, recovery waits out the JSON-mode
//! fallback, and the total deadline bounds the whole chain. The reference's
//! `decomposition@v1` is `decomposition@v3` here (same schema).

use std::sync::Arc;

use serde_json::{Value, json};

use crate::chat::ChatCall;
use crate::error::{LlmError, LlmErrorKind, Unavailable, UnavailableReason};
use crate::messages::{STRICT_JSON_INSTRUCTION, structured_content_bytes, structured_messages};
use crate::policy::{PolicyLlm, SavedBudget};
use crate::port::{AbortSignal, LlmFuture, LlmPort, LlmRequest};
use crate::spend::{
    InMemorySpendLedger, LedgerError, ReserveInput, SettleInput, SettleReason, SpendLedger,
    SpendRow, SpendState, SpendTotals, input_tokens_upper_bound,
    stale_reservation_threshold_with_fallback_ms,
};
use crate::structured::{RunOptions, StructuredRequest, StructuredResult, run_structured};
use crate::test_support::{
    DeafPort, HangingPort, OWNER, ScriptPort, WINDOW, answer, consented, gate, one_owner, options,
    usage,
};
use crate::testing::{VirtualTimer, join2};
use crate::timer::Timer;

fn decomposition_input() -> Value {
    json!({
        "documents": ["<untrusted_document>보고서</untrusted_document>"],
        "task": { "estimatedScope": "medium" },
    })
}

fn decomposition(input: &Value) -> StructuredRequest<'_> {
    let mut request = StructuredRequest::new("decomposition", "v3", "llm.decomposition.v1", input);
    request.owner_id = Some(OWNER);
    request
}

fn policy<P: LlmPort>(
    inner: P,
    ledger: Arc<dyn SpendLedger>,
    timer: &VirtualTimer,
) -> PolicyLlm<P> {
    gate(
        inner,
        options(),
        one_owner(consented(SavedBudget::NotSaved)),
        ledger,
        timer,
    )
}

fn charged_then_hanging() -> HangingPort {
    HangingPort::answering_first(answer(
        json!({ "steps": "not-an-array" }),
        usage(1_000, 200, Some(0.000_27)),
    ))
}

fn cost(error: &LlmError) -> f64 {
    error.usage.and_then(|usage| usage.cost_usd).unwrap_or(0.0)
}

fn ledger_usd(ledger: &InMemorySpendLedger) -> f64 {
    ledger.total_micro_usd() as f64 / 1_000_000.0
}

fn reason(error: &LlmError) -> Option<UnavailableReason> {
    error.unavailable_kind().map(Unavailable::reason)
}

fn run_with<'a, P: crate::structured::GatedPort>(
    timer: &'a VirtualTimer,
    port: &P,
    request: StructuredRequest<'_>,
    configure: impl FnOnce(&mut RunOptions<'a>),
) -> Result<StructuredResult, LlmError> {
    let mut options = RunOptions::new(timer);
    configure(&mut options);
    timer.run(run_structured(port, request, options)).unwrap()
}

fn abort_after(
    timer: &VirtualTimer,
    port: &impl crate::structured::GatedPort,
    input: &Value,
    after_ms: u64,
    grace_ms: Option<u64>,
) -> LlmError {
    let signal = AbortSignal::new();
    let mut options = RunOptions::new(timer);
    options.signal = Some(&signal);
    if let Some(grace) = grace_ms {
        options.abort_settle_grace_ms = grace;
    }
    let call = run_structured(port, decomposition(input), options);
    let abort = async {
        timer.sleep(after_ms).await;
        signal.abort();
    };
    timer.run(join2(call, abort)).unwrap().0.unwrap_err()
}

#[test]
fn a_caller_abort_mid_call_carries_the_ledgers_charge() {
    let ledger = Arc::new(InMemorySpendLedger::new());
    let timer = VirtualTimer::new();
    let gated = policy(HangingPort::new(), ledger.clone(), &timer);
    let error = abort_after(&timer, &gated, &decomposition_input(), 20, None);
    assert_eq!(reason(&error), Some(UnavailableReason::Aborted));
    let rows = ledger.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, SpendState::Settled);
    assert_eq!(rows[0].settle_reason, Some(SettleReason::ReservedFallback));
    assert!(cost(&error) > 0.0);
    assert!((cost(&error) - ledger_usd(&ledger)).abs() < 1e-12);
    assert_eq!(
        timer.now(),
        20,
        "the attempt settled at once, within the grace"
    );
}

#[test]
fn a_timeout_mid_call_carries_the_ledgers_charge() {
    let ledger = Arc::new(InMemorySpendLedger::new());
    let timer = VirtualTimer::new();
    let gated = policy(HangingPort::new(), ledger.clone(), &timer);
    let input = decomposition_input();
    let error = run_with(&timer, &gated, decomposition(&input), |options| {
        options.timeout_ms = Some(40);
    })
    .unwrap_err();
    assert_eq!(
        error.unavailable_kind(),
        Some(&Unavailable::Timeout { timeout_ms: 40 })
    );
    assert!(cost(&error) > 0.0);
    assert!((cost(&error) - ledger_usd(&ledger)).abs() < 1e-12);
}

#[test]
fn a_timed_out_repair_after_a_charged_attempt_carries_both_rows() {
    let ledger = Arc::new(InMemorySpendLedger::new());
    let timer = VirtualTimer::new();
    let gated = policy(charged_then_hanging(), ledger.clone(), &timer);
    let input = decomposition_input();
    let error = run_with(&timer, &gated, decomposition(&input), |options| {
        options.timeout_ms = Some(40);
    })
    .unwrap_err();
    assert_eq!(
        error.unavailable_kind(),
        Some(&Unavailable::Timeout { timeout_ms: 40 })
    );
    let reasons: Vec<Option<SettleReason>> =
        ledger.rows().iter().map(|row| row.settle_reason).collect();
    assert_eq!(
        reasons,
        [
            Some(SettleReason::Actual),
            Some(SettleReason::ReservedFallback)
        ]
    );
    assert!((cost(&error) - ledger_usd(&ledger)).abs() < 1e-12);
    assert_eq!(error.usage.map(|usage| usage.input_tokens), Some(1_000));
}

#[test]
fn a_transport_that_ignores_the_abort_is_waited_for_at_most_the_grace() {
    let ledger = Arc::new(InMemorySpendLedger::new());
    let timer = VirtualTimer::new();
    let gated = policy(DeafPort, ledger.clone(), &timer);
    let error = abort_after(&timer, &gated, &decomposition_input(), 10, Some(30));
    assert_eq!(reason(&error), Some(UnavailableReason::Aborted));
    assert_eq!(timer.now(), 40, "10 ms to the abort, then the 30 ms grace");
    let row = &ledger.rows()[0];
    // The row stays open (recovery settles it at the reservation), which is
    // exactly the charge on the error.
    assert_eq!(row.state, SpendState::Reserved);
    assert!((cost(&error) - row.reserved_micro_usd as f64 / 1_000_000.0).abs() < 1e-12);
}

#[test]
fn an_already_aborted_caller_never_reserves_dispatches_or_pays() {
    let ledger = Arc::new(InMemorySpendLedger::new());
    let timer = VirtualTimer::new();
    let inner = HangingPort::new();
    let gated = policy(&inner, ledger.clone(), &timer);
    let signal = AbortSignal::new();
    signal.abort();
    let input = decomposition_input();
    let error = run_with(&timer, &gated, decomposition(&input), |options| {
        options.signal = Some(&signal);
    })
    .unwrap_err();
    assert_eq!(reason(&error), Some(UnavailableReason::Aborted));
    assert_eq!(inner.calls(), 0);
    assert!(ledger.rows().is_empty());
    assert_eq!(cost(&error), 0.0);
}

/// Aborts the caller's signal while it writes the reservation.
struct AbortingLedger {
    memory: Arc<InMemorySpendLedger>,
    signal: AbortSignal,
}

impl SpendLedger for AbortingLedger {
    fn reserve(&self, input: &ReserveInput<'_>) -> Result<String, LedgerError> {
        let id = self.memory.reserve(input);
        self.signal.abort();
        id
    }

    fn settle(&self, input: &SettleInput<'_>) -> Result<SpendTotals, LedgerError> {
        self.memory.settle(input)
    }
}

#[test]
fn an_abort_while_the_reservation_is_written_settles_at_zero_and_never_dispatches() {
    let memory = Arc::new(InMemorySpendLedger::new());
    let signal = AbortSignal::new();
    let ledger = Arc::new(AbortingLedger {
        memory: Arc::clone(&memory),
        signal: signal.clone(),
    });
    let timer = VirtualTimer::new();
    let inner = HangingPort::new();
    let gated = policy(&inner, ledger, &timer);
    let input = decomposition_input();
    let error = run_with(&timer, &gated, decomposition(&input), |options| {
        options.signal = Some(&signal);
    })
    .unwrap_err();
    assert_eq!(reason(&error), Some(UnavailableReason::Aborted));
    assert_eq!(inner.calls(), 0);
    let rows = memory.rows();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, SpendState::Settled);
    assert_eq!(rows[0].actual_micro_usd, Some(0));
    assert_eq!(rows[0].settle_reason, Some(SettleReason::Actual));
    assert_eq!(cost(&error), ledger_usd(&memory));
}

#[test]
fn every_attempts_reservation_links_to_the_run() {
    let ledger = Arc::new(InMemorySpendLedger::new());
    let timer = VirtualTimer::new();
    let gated = policy(charged_then_hanging(), ledger.clone(), &timer);
    let input = decomposition_input();
    let mut request = decomposition(&input);
    request.agent_run_id = Some("run-1");
    let error = run_with(&timer, &gated, request, |options| {
        options.timeout_ms = Some(40);
    })
    .unwrap_err();
    assert!(matches!(
        error.kind,
        LlmErrorKind::Unavailable(Unavailable::Timeout { .. })
    ));
    let runs: Vec<Option<String>> = ledger
        .rows()
        .into_iter()
        .map(|row| row.agent_run_id)
        .collect();
    assert_eq!(runs, [Some("run-1".to_owned()), Some("run-1".to_owned())]);
    assert_eq!(
        ledger.run_cost_micro_usd("run-1"),
        Some(ledger.total_micro_usd())
    );
    assert_eq!(ledger.run_cost_micro_usd("other-run"), None);
}

#[test]
fn the_repair_gets_only_the_time_left_and_the_chain_stops_at_the_bound() {
    let ledger = Arc::new(InMemorySpendLedger::new());
    let timer = VirtualTimer::new();
    let gated = policy(charged_then_hanging(), ledger.clone(), &timer);
    let input = decomposition_input();
    let error = run_with(&timer, &gated, decomposition(&input), |options| {
        options.timeout_ms = Some(5_000);
        options.total_timeout_ms = Some(80);
    })
    .unwrap_err();
    assert_eq!(
        error.unavailable_kind(),
        Some(&Unavailable::Timeout { timeout_ms: 80 })
    );
    assert_eq!(timer.now(), 80);
    assert_eq!(ledger.rows().len(), 2);
    assert!((cost(&error) - ledger_usd(&ledger)).abs() < 1e-12);
}

/// Each call takes 100 ms of the clock and answers an invalid output.
struct SlowInvalid {
    timer: VirtualTimer,
}

impl LlmPort for SlowInvalid {
    fn complete<'a>(&'a self, request: LlmRequest<'a>) -> LlmFuture<'a> {
        request.dispatched();
        self.timer.advance(100);
        Box::pin(std::future::ready(Ok(answer(
            json!({ "steps": "invalid" }),
            usage(10, 10, Some(0.000_01)),
        ))))
    }
}

#[test]
fn an_exhausted_deadline_never_starts_or_reserves_another_attempt() {
    let ledger = Arc::new(InMemorySpendLedger::new());
    let timer = VirtualTimer::new();
    let gated = policy(
        SlowInvalid {
            timer: timer.clone(),
        },
        ledger.clone(),
        &timer,
    );
    let input = decomposition_input();
    let error = run_with(&timer, &gated, decomposition(&input), |options| {
        options.total_timeout_ms = Some(100);
    })
    .unwrap_err();
    assert_eq!(
        error.unavailable_kind(),
        Some(&Unavailable::Timeout { timeout_ms: 100 })
    );
    assert_eq!(ledger.rows().len(), 1);
    assert!((cost(&error) - 0.000_01).abs() < 1e-12);
}

#[test]
fn both_bodies_stay_within_the_reserved_input_bound() {
    let input = decomposition_input();
    let mut request = LlmRequest::new("decomposition", "v3", "llm.decomposition.v1", &input);
    request.max_output_tokens = Some(8_000);
    let call = ChatCall::new(&request, "deepseek-v4.1-flash", 2_000).unwrap();
    let [system, user] =
        structured_messages("decomposition", "v3", "llm.decomposition.v1", &input).unwrap();
    let bound = input_tokens_upper_bound(&system.content, &user.content);
    for body in [call.body(), call.fallback_body()] {
        let parsed: Value = serde_json::from_str(&body).unwrap();
        let messages: Vec<crate::messages::ChatMessage> = parsed["messages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|message| crate::messages::ChatMessage {
                role: if message["role"] == "system" {
                    crate::messages::Role::System
                } else {
                    crate::messages::Role::User
                },
                content: message["content"].as_str().unwrap().to_owned(),
            })
            .collect();
        assert!(structured_content_bytes(&messages) as u64 <= bound);
        assert_eq!(messages[1].content, user.content);
        assert_eq!(parsed["max_tokens"], 8_000);
    }
    let fallback: Value = serde_json::from_str(&call.fallback_body()).unwrap();
    assert_eq!(
        fallback["messages"][0]["content"].as_str().unwrap(),
        format!("{}{STRICT_JSON_INSTRUCTION}", system.content)
    );
    let json_mode: Value = serde_json::from_str(&call.body()).unwrap();
    assert_eq!(
        json_mode["messages"][0]["content"].as_str().unwrap(),
        system.content
    );
}

fn open_row(id: &str, age_ms: i64) -> SpendRow {
    SpendRow {
        id: id.into(),
        owner_id: OWNER.into(),
        purpose: "decomposition@v3".into(),
        state: SpendState::Reserved,
        reserved_micro_usd: 1_000,
        actual_micro_usd: None,
        input_tokens: 0,
        output_tokens: 0,
        cached_tokens: 0,
        created_at_ms: WINDOW.now_ms - age_ms,
        settled_at_ms: None,
        settle_reason: None,
        agent_run_id: None,
    }
}

#[test]
fn recovery_waits_out_the_slowest_chain_with_the_fallback() {
    assert_eq!(
        stale_reservation_threshold_with_fallback_ms(30_000, 2, 60_000),
        240_000
    );
    // The reference's default (30 s attempts): keep a 200 s old reservation,
    // recover one older than 240 s. The fork's default is the server's
    // setting (the 120 s decomposition attempt): 780 s.
    for (stale_after_ms, young_s, old_s) in [(Some(240_000), 200, 241), (None, 700, 781)] {
        let ledger = Arc::new(InMemorySpendLedger::new());
        ledger.push_row(open_row("young", young_s * 1_000));
        ledger.push_row(open_row("old", old_s * 1_000));
        let timer = VirtualTimer::new();
        let mut configured = options();
        if let Some(stale) = stale_after_ms {
            configured.stale_after_ms = stale;
        }
        let port = ScriptPort::new([Ok(answer(json!({}), usage(1, 1, Some(0.0))))]);
        let gated = gate(
            &port,
            configured,
            one_owner(consented(SavedBudget::NotSaved)),
            ledger.clone(),
            &timer,
        );
        let input = decomposition_input();
        let mut request = LlmRequest::new("decomposition", "v3", "llm.decomposition.v1", &input);
        request.owner_id = Some(OWNER);
        timer.run(gated.complete(request)).unwrap().unwrap();
        let rows = ledger.rows();
        assert_eq!(rows[0].state, SpendState::Reserved, "{stale_after_ms:?}");
        assert_eq!(
            rows[1].settle_reason,
            Some(SettleReason::Recovered),
            "{stale_after_ms:?}"
        );
    }
}
