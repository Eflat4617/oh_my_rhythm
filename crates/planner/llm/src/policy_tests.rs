//! The consent and budget gate and the ledger: the reference's
//! `spend-ledger.test.ts`, the `PolicyLlm` cases of
//! `openai-compatible-llm.test.ts` and `dispatch-hook.test.ts`, and the cases
//! of `budget.test.ts` that have a counterpart in the owner's gate (the
//! process-wide `BudgetGuard` is not ported, PHASE3-PLAN §2.2; see
//! `docs/planner/README.md`, "LLM layer").

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::json;

use crate::chat::{Pricing, REFERENCE_DEEPSEEK_PRICING};
use crate::contract::append_validation_errors;
use crate::error::{BudgetBlockReason, BudgetLimitKind, LlmError, LlmErrorCode, LlmErrorKind};
use crate::fake::{FakeLlm, FakeResponse};
use crate::messages::{MAX_REDACT_INPUT, STRICT_JSON_INSTRUCTION, structured_messages};
use crate::policy::{OwnerAccess, PolicyLlm, SavedBudget};
use crate::port::{LlmPort, LlmRequest, LlmResponse, LlmUsage};
use crate::spend::{
    InMemorySpendLedger, LedgerError, ReserveInput, SettleInput, SettleReason, SpendLedger,
    SpendRow, SpendState, SpendTotals, input_tokens_upper_bound, reservation_micro_usd,
};
use crate::structured::{RunOptions, run_structured};
use crate::test_support::{
    DAY, HOUR, OWNER, Owners, PROVIDER, ScriptPort, SlowPort, WINDOW, answer, consent, consented,
    gate, input, invalid, lock, micros, one_owner, options, owned_request, saved, task_request,
    usage, valid,
};
use crate::testing::{VirtualTimer, check_spend_ledger, join_all};
use crate::validate::validate_output;

fn complete<P: LlmPort>(
    timer: &VirtualTimer,
    policy: &PolicyLlm<P>,
    request: LlmRequest<'_>,
) -> Result<LlmResponse, LlmError> {
    timer.run(policy.complete(request)).unwrap()
}

fn budget_reason(error: &LlmError) -> Option<(BudgetLimitKind, BudgetBlockReason)> {
    match error.kind {
        LlmErrorKind::BudgetExceeded { kind, reason, .. } => Some((kind, reason)),
        _ => None,
    }
}

fn not_retryable_unavailable(error: &LlmError) -> bool {
    error
        .unavailable_kind()
        .is_some_and(|unavailable| !unavailable.retryable())
}

fn seed(ledger: &InMemorySpendLedger, owner_id: &str, created_at_ms: i64, micro_usd: i64) {
    ledger.push_row(SpendRow {
        id: format!("seed-{created_at_ms}"),
        owner_id: owner_id.into(),
        purpose: "task_parse@v1".into(),
        state: SpendState::Settled,
        reserved_micro_usd: micro_usd,
        actual_micro_usd: Some(micro_usd),
        input_tokens: 0,
        output_tokens: 0,
        cached_tokens: 0,
        created_at_ms,
        settled_at_ms: Some(created_at_ms),
        settle_reason: Some(SettleReason::Actual),
        agent_run_id: None,
    });
}

fn stub() -> LlmResponse {
    answer(valid(), usage(10, 5, Some(0.001)))
}

// --- spend-ledger.test.ts ---------------------------------------------------

#[test]
fn the_input_bound_is_utf8_bytes_plus_a_fixed_overhead() {
    for sample in [
        "plain ascii title",
        "한국어 제목과 설명입니다",
        "🙂🚀👨‍👩‍👧‍👦",
        "mixed 한글 🙂 ascii 🚀",
    ] {
        let bound = input_tokens_upper_bound(sample, sample);
        let expected = sample.len() as u64 * 2 + STRICT_JSON_INSTRUCTION.len() as u64 + 16 * 2 + 64;
        assert_eq!(bound, expected, "{sample}");
        // Never below the characters (an average estimate would be).
        let units = sample.encode_utf16().count() as u64 * 2 + STRICT_JSON_INSTRUCTION.len() as u64;
        assert!(bound > units, "{sample}");
    }
    assert_eq!(
        input_tokens_upper_bound("", ""),
        STRICT_JSON_INSTRUCTION.len() as u64 + 96
    );
}

#[test]
fn the_ledger_contract_holds_for_the_in_memory_ledger() {
    assert_eq!(check_spend_ledger(InMemorySpendLedger::new), Ok(()));
}

/// A ledger that never recovers abandoned reservations.
#[derive(Debug, Default)]
struct NeverRecovers(InMemorySpendLedger);

impl SpendLedger for NeverRecovers {
    fn reserve(&self, input: &ReserveInput<'_>) -> Result<String, LedgerError> {
        self.0.reserve(&ReserveInput {
            stale_after_ms: u64::MAX,
            ..*input
        })
    }

    fn settle(&self, input: &SettleInput<'_>) -> Result<SpendTotals, LedgerError> {
        self.0.settle(input)
    }
}

/// A ledger that counts every owner's rows together.
#[derive(Debug, Default)]
struct IgnoresOwners(InMemorySpendLedger);

impl SpendLedger for IgnoresOwners {
    fn reserve(&self, input: &ReserveInput<'_>) -> Result<String, LedgerError> {
        self.0.reserve(&ReserveInput {
            owner_id: "everyone",
            ..*input
        })
    }

    fn settle(&self, input: &SettleInput<'_>) -> Result<SpendTotals, LedgerError> {
        self.0.settle(input)
    }
}

#[test]
fn the_contract_catches_a_broken_ledger() {
    let error = check_spend_ledger(NeverRecovers::default).unwrap_err();
    assert!(
        error.contains("a recovered row keeps its reservation"),
        "{error}"
    );
    let error = check_spend_ledger(IgnoresOwners::default).unwrap_err();
    assert!(error.contains("owners are separate"), "{error}");
}

#[test]
fn twenty_concurrent_korean_calls_cannot_pass_the_owners_cap() {
    let text = |ch: char, n: usize| ch.to_string().repeat(n);
    let korean = json!({
        "title": text('가', 200),
        "description": text('나', 4_000),
        "deliverable": text('다', 2_000),
        "prerequisites": text('라', 2_000),
    });
    let simulated = (8_200.0 * 0.15 + 2_000.0 * 0.6) / 1_000_000.0;
    let timer = VirtualTimer::new();
    let slow = SlowPort::new(
        &timer,
        1,
        answer(valid(), usage(8_200, 2_000, Some(simulated))),
    );
    let ledger = Arc::new(InMemorySpendLedger::new());
    let cap = 0.035;
    let policy = gate(
        &slow,
        options(),
        one_owner(consented(saved(cap, 5.0))),
        ledger.clone(),
        &timer,
    );

    let calls = (0..20)
        .map(|_| policy.complete(owned_request(&korean)))
        .collect();
    let results = timer.run(join_all(calls)).unwrap();

    let dispatched = slow.calls();
    assert!(dispatched > 0 && dispatched < 20, "{dispatched}");
    let refused: Vec<&LlmError> = results
        .iter()
        .filter_map(|result| result.as_ref().err())
        .collect();
    assert_eq!(refused.len(), 20 - dispatched);
    for error in refused {
        assert_eq!(
            budget_reason(error),
            Some((BudgetLimitKind::Daily, BudgetBlockReason::ProjectedLimit))
        );
    }
    // The dispatched calls' worst case is their reservations, which never
    // pass the cap; their actual cost is lower still.
    let rows = ledger.rows();
    let reserved: i64 = rows.iter().map(|row| row.reserved_micro_usd).sum();
    assert!(reserved <= micros(cap), "{reserved}");
    assert!(dispatched as f64 * simulated <= cap);
    for row in &rows {
        assert!(row.reserved_micro_usd >= row.actual_micro_usd.unwrap_or(0));
    }
    let [system, user] =
        structured_messages("task_parse", "v1", "llm.task_parse.v1", &korean).unwrap();
    let bound = input_tokens_upper_bound(&system.content, &user.content);
    assert!(bound > 8_200);
    let each = reservation_micro_usd(bound, 2_000, &REFERENCE_DEEPSEEK_PRICING).unwrap();
    assert_eq!(dispatched as i64, micros(cap) / each);
}

/// Fails the first `failures` settlements; counts them.
#[derive(Debug)]
struct FlakySettlement {
    inner: Arc<InMemorySpendLedger>,
    failures: usize,
    settles: AtomicUsize,
}

impl FlakySettlement {
    fn new(inner: &Arc<InMemorySpendLedger>, failures: usize) -> Self {
        Self {
            inner: Arc::clone(inner),
            failures,
            settles: AtomicUsize::new(0),
        }
    }
}

impl SpendLedger for FlakySettlement {
    fn reserve(&self, input: &ReserveInput<'_>) -> Result<String, LedgerError> {
        self.inner.reserve(input)
    }

    fn settle(&self, input: &SettleInput<'_>) -> Result<SpendTotals, LedgerError> {
        let attempt = self.settles.fetch_add(1, Ordering::SeqCst) + 1;
        if attempt <= self.failures {
            return Err(LedgerError::Unavailable);
        }
        self.inner.settle(input)
    }
}

#[test]
fn a_crashed_reservation_is_recovered_at_its_amount_by_the_next_one() {
    let ledger = Arc::new(InMemorySpendLedger::new());
    let crashed = ledger
        .reserve(&ReserveInput {
            owner_id: OWNER,
            purpose: "task_parse@v1",
            agent_run_id: None,
            estimate_micro_usd: 100_000,
            daily_limit_micro_usd: 1_000_000,
            monthly_limit_micro_usd: 5_000_000,
            window: WINDOW,
            stale_after_ms: 1_000,
        })
        .unwrap();
    assert_eq!(ledger.rows()[0].state, SpendState::Reserved);

    let timer = VirtualTimer::new();
    let later = OwnerAccess {
        window: crate::spend::SpendWindow {
            now_ms: WINDOW.now_ms + 2_000,
            ..WINDOW
        },
        ..consented(saved(1.0, 5.0))
    };
    let mut configured = options();
    configured.stale_after_ms = 1_000;
    let port = ScriptPort::new([Ok(stub())]);
    let policy = gate(&port, configured, one_owner(later), ledger.clone(), &timer);
    let input = input();
    complete(&timer, &policy, owned_request(&input)).unwrap();

    let row = &ledger.rows()[0];
    assert_eq!(row.id, crashed);
    assert_eq!(row.state, SpendState::Settled);
    assert_eq!(row.actual_micro_usd, Some(100_000));
    assert_eq!(row.settle_reason, Some(SettleReason::Recovered));
    assert_eq!((row.input_tokens, row.output_tokens), (0, 0));
    assert_eq!(row.settled_at_ms, Some(WINDOW.now_ms + 2_000));
}

#[test]
fn an_abort_mid_call_settles_at_the_reservation_retrying_the_write() {
    let memory = Arc::new(InMemorySpendLedger::new());
    let flaky = Arc::new(FlakySettlement::new(&memory, 2));
    let timer = VirtualTimer::new();
    let mut configured = options();
    configured.settlement_retries = 2;
    configured.settlement_backoff_ms = 5;
    let port = ScriptPort::new([Err(LlmError::aborted())]);
    let policy = gate(
        &port,
        configured,
        one_owner(consented(saved(1.0, 5.0))),
        flaky.clone(),
        &timer,
    );
    let input = input();
    let error = complete(&timer, &policy, owned_request(&input)).unwrap_err();

    assert_eq!(error, LlmError::aborted().with_usage(error.usage.unwrap()));
    assert_eq!(flaky.settles.load(Ordering::SeqCst), 3);
    assert_eq!(timer.now(), 15, "backoff 5 ms, then 10 ms");
    let row = &memory.rows()[0];
    assert_eq!(row.state, SpendState::Settled);
    assert_eq!(row.settle_reason, Some(SettleReason::ReservedFallback));
    assert_eq!(row.actual_micro_usd, Some(row.reserved_micro_usd));
    assert_eq!(
        error.usage.and_then(|usage| usage.cost_usd),
        Some(row.reserved_micro_usd as f64 / 1_000_000.0)
    );
}

#[test]
fn a_settlement_that_keeps_failing_leaves_the_row_for_recovery() {
    let memory = Arc::new(InMemorySpendLedger::new());
    let flaky = Arc::new(FlakySettlement::new(&memory, usize::MAX));
    let timer = VirtualTimer::new();
    let mut configured = options();
    configured.settlement_retries = 1;
    configured.settlement_backoff_ms = 1;
    let port = ScriptPort::new([Err(LlmError::unavailable("transport failed", false))]);
    let policy = gate(
        &port,
        configured,
        one_owner(consented(saved(1.0, 5.0))),
        flaky.clone(),
        &timer,
    );
    let input = input();
    let error = complete(&timer, &policy, owned_request(&input)).unwrap_err();
    assert_eq!(error.to_string(), "transport failed");
    assert_eq!(flaky.settles.load(Ordering::SeqCst), 2);
    assert_eq!(memory.rows()[0].state, SpendState::Reserved);
    assert_eq!(memory.rows()[0].settle_reason, None);

    // A later reservation recovers it although settling still fails.
    memory
        .reserve(&ReserveInput {
            owner_id: OWNER,
            purpose: "task_parse@v1",
            agent_run_id: None,
            estimate_micro_usd: 1_000,
            daily_limit_micro_usd: 1_000_000,
            monthly_limit_micro_usd: 5_000_000,
            window: crate::spend::SpendWindow {
                now_ms: WINDOW.now_ms + HOUR,
                ..WINDOW
            },
            stale_after_ms: 1_000,
        })
        .unwrap();
    let row = &memory.rows()[0];
    assert_eq!(row.settle_reason, Some(SettleReason::Recovered));
    assert_eq!(row.actual_micro_usd, Some(row.reserved_micro_usd));
}

#[test]
fn an_intact_settlement_records_the_actual_cost() {
    let ledger = Arc::new(InMemorySpendLedger::new());
    let timer = VirtualTimer::new();
    let port = ScriptPort::new([Ok(stub())]);
    let policy = gate(
        &port,
        options(),
        one_owner(consented(saved(1.0, 5.0))),
        ledger.clone(),
        &timer,
    );
    let input = input();
    let response = complete(&timer, &policy, owned_request(&input)).unwrap();
    let row = &ledger.rows()[0];
    assert_eq!(row.state, SpendState::Settled);
    assert_eq!(row.settle_reason, Some(SettleReason::Actual));
    assert_eq!(row.actual_micro_usd, Some(1_000));
    assert_eq!((row.input_tokens, row.output_tokens), (10, 5));
    assert_eq!(row.purpose, "task_parse@v1");
    assert_eq!(row.created_at_ms, WINDOW.now_ms);
    assert_eq!(
        row.settled_at_ms,
        Some(WINDOW.now_ms),
        "settled at the reservation's time"
    );
    assert_eq!(response.provider.as_deref(), Some(PROVIDER));
}

// --- openai-compatible-llm.test.ts: PolicyLlm -------------------------------

fn policy_for(
    port: &ScriptPort,
    owners: Arc<Owners>,
) -> (
    PolicyLlm<&ScriptPort>,
    Arc<InMemorySpendLedger>,
    VirtualTimer,
) {
    let ledger = Arc::new(InMemorySpendLedger::new());
    let timer = VirtualTimer::new();
    (
        gate(port, options(), owners, ledger.clone(), &timer),
        ledger,
        timer,
    )
}

#[test]
fn without_consent_nothing_is_called_or_reserved() {
    let cases = [
        None,
        consent(PROVIDER, false),
        consent("api.other.example", true),
    ];
    for record in cases {
        let port = ScriptPort::new([Ok(stub())]);
        let access = OwnerAccess {
            consent: record.clone(),
            ..consented(SavedBudget::NotSaved)
        };
        let (policy, ledger, timer) = policy_for(&port, one_owner(access));
        let input = input();
        let error = complete(&timer, &policy, owned_request(&input)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "LLM consent is missing or revoked; using manual mode",
            "{record:?}"
        );
        assert!(not_retryable_unavailable(&error));
        assert_eq!(port.calls(), 0);
        assert!(ledger.rows().is_empty());
    }
}

#[test]
fn granted_consent_calls_the_provider_settles_and_names_the_provider() {
    let port = ScriptPort::new([Ok(stub())]);
    let (policy, ledger, timer) = policy_for(&port, one_owner(consented(SavedBudget::NotSaved)));
    let input = input();
    let response = complete(&timer, &policy, owned_request(&input)).unwrap();
    assert_eq!(response.provider.as_deref(), Some(PROVIDER));
    assert_eq!(response.usage.cost_usd, Some(0.001));
    assert_eq!(port.calls(), 1);
    assert_eq!(
        ledger.rows().len(),
        1,
        "defaults apply when no budget was saved"
    );
}

#[test]
fn a_saved_zero_budget_turns_calls_off() {
    for (budget, kind) in [
        (saved(0.0, 5.0), BudgetLimitKind::Daily),
        (saved(1.0, 0.0), BudgetLimitKind::Monthly),
    ] {
        let port = ScriptPort::new([Ok(stub())]);
        let (policy, ledger, timer) = policy_for(&port, one_owner(consented(budget)));
        let input = input();
        let error = complete(&timer, &policy, owned_request(&input)).unwrap_err();
        assert_eq!(
            budget_reason(&error),
            Some((kind, BudgetBlockReason::LimitReached))
        );
        assert!(ledger.rows().is_empty());
        assert_eq!(port.calls(), 0);
    }
}

#[test]
fn an_unreadable_saved_budget_fails_closed() {
    let port = ScriptPort::new([Ok(stub())]);
    let (policy, ledger, timer) = policy_for(&port, one_owner(consented(SavedBudget::Invalid)));
    let input = input();
    let error = complete(&timer, &policy, owned_request(&input)).unwrap_err();
    assert_eq!(error.code(), LlmErrorCode::BudgetExceeded);
    assert_eq!(
        budget_reason(&error).map(|(_, reason)| reason),
        Some(BudgetBlockReason::InvalidLimit)
    );
    assert!(ledger.rows().is_empty());
    assert_eq!(port.calls(), 0);
}

#[test]
fn spend_over_the_cap_is_kept_reported_and_blocks_the_next_call() {
    let port = ScriptPort::new([Ok(answer(valid(), usage(10, 5, Some(1.0)))), Ok(stub())]);
    let (policy, ledger, timer) = policy_for(&port, one_owner(consented(saved(0.5, 5.0))));
    let input = input();
    let error = complete(&timer, &policy, owned_request(&input)).unwrap_err();
    assert_eq!(
        budget_reason(&error),
        Some((BudgetLimitKind::Daily, BudgetBlockReason::LimitReached))
    );
    assert_eq!(
        error.to_string(),
        "daily LLM budget reached: spent \x241.0000 of \x240.5000"
    );
    assert_eq!(error.usage.and_then(|usage| usage.cost_usd), Some(1.0));
    assert_eq!(ledger.rows()[0].actual_micro_usd, Some(1_000_000));
    let next = complete(&timer, &policy, owned_request(&input)).unwrap_err();
    assert_eq!(next.code(), LlmErrorCode::BudgetExceeded);
    assert_eq!(port.calls(), 1);
}

#[test]
fn concurrent_reservations_against_one_cap_allow_exactly_one_paid_call() {
    let timer = VirtualTimer::new();
    let slow = SlowPort::new(&timer, 20, answer(valid(), usage(1, 1, Some(0.01))));
    let ledger = Arc::new(InMemorySpendLedger::new());
    let mut configured = options();
    configured.pricing = Pricing::new(0.0, 1_000.0, 0.0).unwrap();
    configured.max_output_tokens = 100;
    let policy = gate(
        &slow,
        configured,
        one_owner(consented(saved(0.15, 5.0))),
        ledger.clone(),
        &timer,
    );
    let input = input();
    let calls = vec![
        policy.complete(owned_request(&input)),
        policy.complete(owned_request(&input)),
    ];
    let results = timer.run(join_all(calls)).unwrap();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    let refused = results
        .iter()
        .find_map(|result| result.as_ref().err())
        .unwrap();
    assert_eq!(refused.code(), LlmErrorCode::BudgetExceeded);
    assert_eq!(slow.calls(), 1);
    assert_eq!(
        ledger
            .rows()
            .iter()
            .filter(|row| row.state == SpendState::Settled)
            .count(),
        1
    );
}

#[test]
fn missing_usage_settles_at_the_reservation_and_fails_closed() {
    let port = ScriptPort::new([Ok(answer(valid(), usage(1, 1, None)))]);
    let (policy, ledger, timer) = policy_for(&port, one_owner(consented(SavedBudget::NotSaved)));
    let input = input();
    let error = complete(&timer, &policy, owned_request(&input)).unwrap_err();
    assert_eq!(
        budget_reason(&error),
        Some((BudgetLimitKind::Daily, BudgetBlockReason::UnpricedUsage))
    );
    let row = &ledger.rows()[0];
    assert_eq!(row.state, SpendState::Settled);
    assert_eq!(row.settle_reason, Some(SettleReason::ReservedFallback));
    assert_eq!(row.actual_micro_usd, Some(row.reserved_micro_usd));
    assert_eq!((row.input_tokens, row.output_tokens), (1, 1));
    for bad in [f64::NAN, f64::INFINITY, -1.0] {
        let port = ScriptPort::new([Ok(answer(valid(), usage(1, 1, Some(bad))))]);
        let (policy, _, timer) = policy_for(&port, one_owner(consented(SavedBudget::NotSaved)));
        let error = complete(&timer, &policy, owned_request(&input)).unwrap_err();
        assert_eq!(
            budget_reason(&error).map(|(_, reason)| reason),
            Some(BudgetBlockReason::UnpricedUsage),
            "{bad}"
        );
    }
}

#[test]
fn a_timeout_settles_at_the_reservation_and_keeps_the_charge() {
    let port = ScriptPort::new([Err(LlmError::timeout(30_000))]);
    let (policy, ledger, timer) = policy_for(&port, one_owner(consented(SavedBudget::NotSaved)));
    let input = input();
    let error = complete(&timer, &policy, owned_request(&input)).unwrap_err();
    assert_eq!(error.to_string(), "llm request timed out after 30000ms");
    let row = &ledger.rows()[0];
    assert_eq!(row.state, SpendState::Settled);
    assert_eq!(row.actual_micro_usd, Some(row.reserved_micro_usd));
    assert_eq!(
        error.usage,
        Some(LlmUsage {
            cost_usd: Some(row.reserved_micro_usd as f64 / 1_000_000.0),
            ..LlmUsage::default()
        })
    );
}

#[test]
fn owners_are_separate_for_consent_and_spend() {
    let port = ScriptPort::new([
        Ok(answer(valid(), usage(1, 1, Some(0.1)))),
        Ok(answer(valid(), usage(1, 1, Some(0.1)))),
        Ok(stub()),
    ]);
    let owners = Owners::default()
        .with(OWNER, consented(saved(0.15, 5.0)))
        .with("owner-2", consented(saved(1.0, 5.0)))
        .with(
            "owner-3",
            OwnerAccess {
                consent: None,
                ..consented(SavedBudget::NotSaved)
            },
        );
    let (policy, ledger, timer) = policy_for(&port, Arc::new(owners));
    let input = input();
    let as_owner = |owner: &'static str| {
        let mut request = owned_request(&input);
        request.owner_id = Some(owner);
        complete(&timer, &policy, request)
    };
    as_owner(OWNER).unwrap();
    as_owner("owner-2").unwrap();
    assert_eq!(
        as_owner("owner-3").unwrap_err().code(),
        LlmErrorCode::LlmUnavailable
    );
    assert_eq!(
        as_owner("unknown").unwrap_err().code(),
        LlmErrorCode::LlmUnavailable
    );
    let owners: Vec<String> = ledger.rows().into_iter().map(|row| row.owner_id).collect();
    assert_eq!(owners, [OWNER, "owner-2"]);
}

#[test]
fn a_missing_owner_is_refused_before_anything_is_read() {
    let port = ScriptPort::new([Ok(stub())]);
    let owners = Arc::new(Owners::default().with(OWNER, consented(SavedBudget::NotSaved)));
    let (policy, ledger, timer) = policy_for(&port, Arc::clone(&owners));
    let input = input();
    for owner in [None, Some("")] {
        let mut request = owned_request(&input);
        request.owner_id = owner;
        let error = complete(&timer, &policy, request).unwrap_err();
        assert_eq!(
            error.to_string(),
            "llm owner is required for consent and budget"
        );
        assert!(not_retryable_unavailable(&error));
    }
    assert_eq!(owners.reads(), 0);
    assert_eq!(port.calls(), 0);
    assert!(ledger.rows().is_empty());
}

#[test]
fn a_repair_charges_both_attempts_and_sums_the_runs_usage() {
    let input = input();
    let errors = validate_output("llm.task_parse.v1", &invalid())
        .unwrap()
        .errors();
    let repaired = append_validation_errors(&input, &errors, Some("llm.task_parse.v1"));
    for (second, valid_second) in [(valid(), true), (invalid(), false)] {
        let fake = FakeLlm::new()
            .with_fixture(
                "task_parse",
                &input,
                FakeResponse::output(invalid()).with_usage(100, 10, Some(0.1)),
            )
            .with_fixture(
                "task_parse",
                &repaired,
                FakeResponse::output(second).with_usage(120, 20, Some(0.1)),
            );
        let ledger = Arc::new(InMemorySpendLedger::new());
        let timer = VirtualTimer::new();
        let policy = gate(
            &fake,
            options(),
            one_owner(consented(saved(5.0, 50.0))),
            ledger.clone(),
            &timer,
        );
        let mut request = task_request(&input);
        request.owner_id = Some(OWNER);
        let outcome = timer
            .run(run_structured(&policy, request, RunOptions::new(&timer)))
            .unwrap();
        let total = match outcome {
            Ok(result) => {
                assert!(valid_second);
                assert_eq!(result.provider.as_deref(), Some(PROVIDER));
                result.usage
            }
            Err(error) => {
                assert!(!valid_second);
                assert_eq!(error.code(), LlmErrorCode::SchemaViolation);
                error.usage.unwrap()
            }
        };
        assert_eq!((total.input_tokens, total.output_tokens), (220, 30));
        assert!((total.cost_usd.unwrap() - 0.2).abs() < 1e-12);
        let rows = ledger.rows();
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter().all(
                |row| row.state == SpendState::Settled && row.actual_micro_usd == Some(100_000)
            )
        );
    }
}

/// prompt-limits.test.ts: the gate reserves with the per-call bound and the
/// full system message.
#[test]
fn the_reservation_uses_the_per_call_bound_and_the_whole_system_message() {
    let example = |schema: &str| {
        Ok(answer(
            crate::contract::example_for_schema(schema).unwrap(),
            usage(1, 1, Some(0.0)),
        ))
    };
    let port = ScriptPort::new([
        example("llm.decomposition.v1"),
        example("llm.task_parse.v1"),
    ]);
    let ledger = Arc::new(InMemorySpendLedger::new());
    let timer = VirtualTimer::new();
    let policy = gate(
        &port,
        options(),
        one_owner(consented(saved(5.0, 50.0))),
        ledger.clone(),
        &timer,
    );
    let input = json!({ "task": { "estimatedScope": "medium" } });
    let calls = [
        ("decomposition", "v3", "llm.decomposition.v1", 8_000),
        ("task_parse", "v1", "llm.task_parse.v1", 2_000),
    ];
    for (prompt, version, schema, _) in calls {
        let mut request =
            crate::structured::StructuredRequest::new(prompt, version, schema, &input);
        request.owner_id = Some(OWNER);
        timer
            .run(run_structured(&policy, request, RunOptions::new(&timer)))
            .unwrap()
            .unwrap();
    }
    let rows = ledger.rows();
    for (row, (prompt, version, schema, bound)) in rows.iter().zip(calls) {
        let [system, user] = structured_messages(prompt, version, schema, &input).unwrap();
        assert_eq!(
            Some(row.reserved_micro_usd),
            reservation_micro_usd(
                input_tokens_upper_bound(&system.content, &user.content),
                bound,
                &REFERENCE_DEEPSEEK_PRICING
            ),
            "{prompt}"
        );
    }
    assert!(rows[0].reserved_micro_usd > rows[1].reserved_micro_usd);
}

// --- dispatch-hook.test.ts ---------------------------------------------------

#[test]
fn a_call_the_gate_refuses_never_dispatches() {
    let fake = FakeLlm::new().with_prompt_fallback(
        "task_parse",
        FakeResponse::output(valid()).with_usage(1, 1, Some(0.0)),
    );
    let fired = AtomicUsize::new(0);
    let hook = || {
        fired.fetch_add(1, Ordering::SeqCst);
    };
    let input = input();
    let mut request = owned_request(&input);
    request.on_dispatch = Some(&hook);
    let timer = VirtualTimer::new();
    let refused = OwnerAccess {
        consent: consent(PROVIDER, false),
        ..consented(SavedBudget::NotSaved)
    };
    let ledger: Arc<dyn SpendLedger> = Arc::new(InMemorySpendLedger::new());
    let policy = gate(
        &fake,
        options(),
        one_owner(refused),
        Arc::clone(&ledger),
        &timer,
    );
    assert_eq!(
        complete(&timer, &policy, request).unwrap_err().code(),
        LlmErrorCode::LlmUnavailable
    );
    assert_eq!(fired.load(Ordering::SeqCst), 0);
    assert_eq!(fake.call_count(), 0);

    let policy = gate(
        &fake,
        options(),
        one_owner(consented(SavedBudget::NotSaved)),
        ledger,
        &timer,
    );
    complete(&timer, &policy, request).unwrap();
    assert_eq!(fired.load(Ordering::SeqCst), 1);
}

#[test]
fn an_oversized_message_is_refused_before_any_reservation() {
    let big = json!({ "text": "x".repeat(MAX_REDACT_INPUT + 1) });
    let fired = AtomicUsize::new(0);
    let hook = || {
        fired.fetch_add(1, Ordering::SeqCst);
    };
    let mut request = owned_request(&big);
    request.on_dispatch = Some(&hook);
    let port = ScriptPort::new([Ok(stub())]);
    let (policy, ledger, timer) = policy_for(&port, one_owner(consented(SavedBudget::NotSaved)));
    let error = complete(&timer, &policy, request).unwrap_err();
    assert!(
        error.to_string().contains("exceeds MAX_REDACT_INPUT"),
        "{error}"
    );
    assert!(not_retryable_unavailable(&error));
    assert_eq!(fired.load(Ordering::SeqCst), 0);
    assert_eq!(port.calls(), 0);
    assert!(ledger.rows().is_empty());
}

// --- the gate's own cases ----------------------------------------------------

#[test]
fn charges_are_reported_as_reservation_then_settled_amount_in_whole_micro_dollars() {
    let charges = Mutex::new(Vec::new());
    let record = |usage: &LlmUsage| lock(&charges).push(*usage);
    // 0.0000021 USD rounds up to 3 micro-dollars.
    let port = ScriptPort::new([Ok(answer(valid(), usage(10, 1, Some(0.000_002_1))))]);
    let (policy, ledger, timer) = policy_for(&port, one_owner(consented(SavedBudget::NotSaved)));
    let input = input();
    let mut request = owned_request(&input);
    request.on_charge = Some(&record);
    let response = complete(&timer, &policy, request).unwrap();
    let row = &ledger.rows()[0];
    assert_eq!(row.actual_micro_usd, Some(3));
    assert_eq!(response.usage.cost_usd, Some(0.000_003));
    let charges = lock(&charges).clone();
    assert_eq!(charges.len(), 2);
    assert_eq!(
        charges[0],
        usage(0, 0, Some(row.reserved_micro_usd as f64 / 1_000_000.0))
    );
    assert_eq!(charges[1], usage(10, 1, Some(0.000_003)));
}

#[test]
fn unknown_prompts_and_unreadable_ledgers_stop_before_the_provider() {
    let port = ScriptPort::new([Ok(stub())]);
    let (policy, ledger, timer) = policy_for(&port, one_owner(consented(SavedBudget::NotSaved)));
    let input = input();
    let mut request = owned_request(&input);
    request.prompt_id = "missing";
    assert_eq!(
        complete(&timer, &policy, request).unwrap_err().code(),
        LlmErrorCode::PromptNotFound
    );
    assert!(ledger.rows().is_empty());

    #[derive(Debug)]
    struct Down;
    impl SpendLedger for Down {
        fn reserve(&self, _: &ReserveInput<'_>) -> Result<String, LedgerError> {
            Err(LedgerError::Unavailable)
        }
        fn settle(&self, _: &SettleInput<'_>) -> Result<SpendTotals, LedgerError> {
            Err(LedgerError::Unavailable)
        }
    }
    let policy = gate(
        &port,
        options(),
        one_owner(consented(SavedBudget::NotSaved)),
        Arc::new(Down),
        &timer,
    );
    let error = complete(&timer, &policy, owned_request(&input)).unwrap_err();
    assert_eq!(error.to_string(), "llm spend ledger unavailable");
    assert!(not_retryable_unavailable(&error));
    assert_eq!(port.calls(), 0);
}

#[test]
fn a_reservation_the_ledger_cannot_hold_is_an_invalid_estimate() {
    let port = ScriptPort::new([Ok(stub())]);
    let ledger = Arc::new(InMemorySpendLedger::new());
    let timer = VirtualTimer::new();
    let mut configured = options();
    configured.pricing = Pricing::new(1e15, 1e15, 0.0).unwrap();
    let policy = gate(
        &port,
        configured,
        one_owner(consented(SavedBudget::NotSaved)),
        ledger.clone(),
        &timer,
    );
    let input = input();
    let error = complete(&timer, &policy, owned_request(&input)).unwrap_err();
    assert_eq!(
        budget_reason(&error),
        Some((BudgetLimitKind::Daily, BudgetBlockReason::InvalidEstimate))
    );
    assert!(ledger.rows().is_empty());
    assert_eq!(port.calls(), 0);
}

// --- budget.test.ts, against the owner's gate --------------------------------

fn call_with_history(
    budget: SavedBudget,
    history: &[(i64, f64)],
) -> (Result<LlmResponse, LlmError>, usize) {
    let port = ScriptPort::new([Ok(stub())]);
    let ledger = Arc::new(InMemorySpendLedger::new());
    for (created_at_ms, usd) in history {
        seed(&ledger, OWNER, *created_at_ms, micros(*usd));
    }
    let timer = VirtualTimer::new();
    let policy = gate(
        &port,
        options(),
        one_owner(consented(budget)),
        ledger,
        &timer,
    );
    let input = input();
    let result = complete(&timer, &policy, owned_request(&input));
    (result, port.calls())
}

#[test]
fn a_reached_daily_or_monthly_limit_blocks_the_call() {
    let today = WINDOW.now_ms - HOUR;
    let yesterday = WINDOW.day_start_ms - HOUR;
    let (result, calls) = call_with_history(saved(1.0, 10.0), &[(today, 1.0)]);
    assert_eq!(
        budget_reason(&result.unwrap_err()),
        Some((BudgetLimitKind::Daily, BudgetBlockReason::ProjectedLimit))
    );
    assert_eq!(calls, 0);
    let (result, _) = call_with_history(saved(1.0, 10.0), &[(today, 0.5), (yesterday, 9.5)]);
    let error = result.unwrap_err();
    assert_eq!(
        budget_reason(&error),
        Some((BudgetLimitKind::Monthly, BudgetBlockReason::ProjectedLimit))
    );
    assert_eq!(
        error.to_string(),
        "monthly LLM budget would be exceeded: spent \x2410.0000 of \x2410.0000"
    );
}

#[test]
fn an_estimate_that_would_cross_the_limit_blocks_the_call() {
    let (result, calls) = call_with_history(saved(1.0, 10.0), &[(WINDOW.now_ms - HOUR, 0.999)]);
    assert_eq!(
        budget_reason(&result.unwrap_err()),
        Some((BudgetLimitKind::Daily, BudgetBlockReason::ProjectedLimit))
    );
    assert_eq!(calls, 0);
}

#[test]
fn a_new_day_and_a_new_month_start_empty() {
    let yesterday = WINDOW.day_start_ms - HOUR;
    let last_month = WINDOW.month_start_ms - HOUR;
    let (result, calls) = call_with_history(saved(1.0, 10.0), &[(yesterday, 5.0)]);
    result.unwrap();
    assert_eq!(calls, 1);
    let (result, calls) = call_with_history(
        saved(1.0, 10.0),
        &[(last_month, 9.99), (last_month - DAY, 5.0)],
    );
    result.unwrap();
    assert_eq!(calls, 1);
}
