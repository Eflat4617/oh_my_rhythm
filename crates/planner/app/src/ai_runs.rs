//! The life of an AI run (SERVER-SPEC §7.11; the reference's `ai-runs.ts`,
//! `pg-agent-run-repository.ts` and the intake service's `#startRun`,
//! `#completeRun` and `sweepOrphanedAiRuns`).
//!
//! A run is written `pending` before its call ([`start`], in the use-case's
//! preparing transaction) and completed after it ([`complete`], in the
//! finishing one); its cost and tokens follow its ledger rows. The registry
//! of runs in flight and their cancellation are the app's (Rhythm's
//! `assistant/`), not the core's.
//!
//! One process of a device makes its calls, so whatever that device still
//! has in flight at start belongs to a process that ended: [`sweep`]
//! cancels the device's pending runs, recovers their open reservations and
//! marks the sessions that wait for one of its AI results `ai_interrupted`,
//! without the reference's 270 s wait (PHASE3-PLAN §2.2).
//! [`App::open`](crate::App::open) runs it; an app that embeds the planner
//! runs it once after [`crate::ensure_owner`].
//!
//! With opt-in sync one data file holds every paired device's runs
//! (PHASE5-PLAN §2.5): a run records the device that calls ([`Caller`],
//! `agent_run.device_id`) and a decomposition run its session, so the sweep
//! and [`interrupt_orphaned`] leave another device's pending runs, its
//! reservations and the sessions it is still drafting alone. A run from
//! before devices were told apart (schema 16) names no device: any device
//! cleans it up, as every process did before.

use std::collections::BTreeMap;

use ohmydate_domain::{
    DomainError, Id, IntakeErrorInfo, IntakeSession, IntakeState, MicroUsd, Version,
    code_point_len, ensure_no_nul, truncate_code_points,
};
use ohmydate_llm::{
    LlmError, LlmErrorCode, LlmErrorKind, LlmUsage, PromptLimitOverrides, RedactionReport,
    StructuredResult, Unavailable, limits::DEFAULT_STRUCTURED_TIMEOUT_MS, micro_usd_ceil,
    prompt_limits_for,
};
use ohmydate_store::agents::{self, AgentRun, AgentRunStatus};
use ohmydate_store::intake;

/// Longest name a device gives itself (as a focus session's `client_id`).
pub const MAX_DEVICE_LENGTH: usize = 200;

/// Who makes an AI call: the provider the owner's consent names and the
/// device whose process calls it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caller<'a> {
    /// The provider id consent names (the base URL's host): 1 to 200
    /// characters.
    pub provider: &'a str,
    /// The name the app gives this device, the one its focus sessions keep
    /// in `client_id`: 1 to [`MAX_DEVICE_LENGTH`] characters, no NUL.
    pub device: &'a str,
}

pub use ohmydate_store::agents::RunCompletion;

use crate::{AppError, Unit, spend};

/// The model of a run that has not answered yet, or failed.
pub const UNKNOWN_MODEL: &str = "unknown";

/// What a structured call may take beyond its attempt and its one repair.
pub const AI_CALL_SLACK_MS: u64 = 10_000;

/// The bound of one structured call of `prompt_id` (its `total_timeout_ms`):
/// one attempt, the one repair and [`AI_CALL_SLACK_MS`] (the reference's
/// `aiCallTotalTimeoutMs`). The attempt's timeout is the prompt's limit in
/// `limits` when given (a set replaces the defaults as a whole, as
/// `RunOptions::prompt_limits` does), else its default, else 30 s. A capture
/// with the defaults: 2 × 20 s + 10 s = 50 s.
#[must_use]
pub fn call_timeout_ms(prompt_id: &str, limits: Option<&PromptLimitOverrides>) -> u64 {
    let attempt = match limits {
        Some(set) => set.get(prompt_id),
        None => prompt_limits_for(prompt_id),
    }
    .map_or(DEFAULT_STRUCTURED_TIMEOUT_MS, |limits| limits.timeout_ms());
    attempt.saturating_mul(2).saturating_add(AI_CALL_SLACK_MS)
}

/// What redaction replaced in an input, as a run keeps it: counts by kind
/// (never the replaced text).
pub(crate) fn report_counts(report: &RedactionReport) -> BTreeMap<String, u64> {
    report
        .counts()
        .into_iter()
        .map(|entry| {
            (
                entry.kind.as_str().to_owned(),
                u64::try_from(entry.count).unwrap_or(u64::MAX),
            )
        })
        .collect()
}

fn tokens(count: u64) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// A usage's cost as the run keeps it (none or one the ledger cannot hold:
/// zero, as the reference's `costUsd ?? 0`); the run's ledger rows replace
/// it.
fn cost_of(usage: &LlmUsage) -> MicroUsd {
    let micros = usage.cost_usd.and_then(micro_usd_ceil).unwrap_or(0);
    MicroUsd::from_micros(micros)
        .or_else(|| MicroUsd::from_micros(0))
        .unwrap_or(MicroUsd::MAX)
}

/// How a call that answered ends its run: `succeeded` with the answer's
/// model, provider (else `provider`), tokens and latency.
pub(crate) fn answered(result: &StructuredResult, provider: &str) -> RunCompletion {
    RunCompletion {
        model: result.model.clone(),
        provider: result
            .provider
            .clone()
            .unwrap_or_else(|| provider.to_owned()),
        tokens_in: tokens(result.usage.input_tokens),
        tokens_out: tokens(result.usage.output_tokens),
        cost: cost_of(&result.usage),
        latency_ms: u32::try_from(result.latency_ms).unwrap_or(u32::MAX),
        status: AgentRunStatus::Succeeded,
    }
}

/// How a call that failed ends its run: `status`, model `unknown`, no
/// latency and the tokens billed before the failure (the reference's
/// `usageFromError`).
pub(crate) fn failed(error: &LlmError, provider: &str, status: AgentRunStatus) -> RunCompletion {
    let usage = error.usage.unwrap_or_default();
    RunCompletion {
        model: UNKNOWN_MODEL.to_owned(),
        provider: provider.to_owned(),
        tokens_in: tokens(usage.input_tokens),
        tokens_out: tokens(usage.output_tokens),
        cost: cost_of(&usage),
        latency_ms: 0,
        status,
    }
}

/// How a structured call that gave no answer failed ([`complete_failed`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum CallFailure {
    /// The caller's signal fired, or the call was aborted.
    Cancelled,
    /// The owner's AI budget refused it.
    BudgetExceeded,
    /// The provider did not answer in time.
    TimedOut,
    /// The provider failed or refused (consent included), or answered
    /// outside the schema twice.
    Failed,
}

/// Completes the run of a call that failed and says how it failed: the run
/// ends `cancelled` (the caller's signal fired, or the call was aborted
/// either way), `budget_exceeded` or `failed`, with what was billed
/// ([`failed`]). The read-only use-cases of a run (capture, a notice's
/// requirements) share this.
pub(crate) fn complete_failed(
    unit: &Unit<'_>,
    run_id: &Id,
    provider: &str,
    error: &LlmError,
    cancelled: bool,
) -> Result<CallFailure, AppError> {
    let aborted = matches!(error.kind, LlmErrorKind::Unavailable(Unavailable::Aborted));
    let failure = if cancelled || aborted {
        CallFailure::Cancelled
    } else if error.code() == LlmErrorCode::BudgetExceeded {
        CallFailure::BudgetExceeded
    } else if matches!(
        error.kind,
        LlmErrorKind::Unavailable(Unavailable::Timeout { .. })
    ) {
        CallFailure::TimedOut
    } else {
        CallFailure::Failed
    };
    let status = match failure {
        CallFailure::Cancelled => AgentRunStatus::Cancelled,
        CallFailure::BudgetExceeded => AgentRunStatus::BudgetExceeded,
        CallFailure::TimedOut | CallFailure::Failed => AgentRunStatus::Failed,
    };
    complete(unit, run_id, &failed(error, provider, status))?;
    Ok(failure)
}

const MAX_PURPOSE_LENGTH: usize = 100;
const MAX_LABEL_LENGTH: usize = 200;

/// A run about to call a provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunStart {
    /// What the run is for (`decomposition`, `task_parse`, …): 1 to 100
    /// characters.
    pub purpose: String,
    /// `<prompt>@<version>`: 1 to 100 characters.
    pub prompt_id_version: String,
    /// The provider id consent names (the base URL's host): 1 to 200
    /// characters.
    pub provider: String,
    /// What redaction replaced in the input, as counts by kind.
    pub redaction_report: BTreeMap<String, u64>,
    /// The device whose process makes the call ([`Caller::device`]).
    pub device: String,
    /// The interview a decomposition run drafts for.
    pub intake_session_id: Option<Id>,
}

fn check_text(path: &str, text: &str, max: usize) -> Result<(), DomainError> {
    let length = code_point_len(text);
    if length == 0 || length > max {
        return Err(DomainError::invalid(
            path,
            &format!("must be 1 to {max} characters"),
        ));
    }
    ensure_no_nul(path, text)
}

/// A provider's label as a run keeps it: `unknown` when empty or holding NUL,
/// else its first 200 characters.
fn label(text: &str) -> String {
    if text.is_empty() || text.contains('\0') {
        UNKNOWN_MODEL.to_owned()
    } else {
        truncate_code_points(text, MAX_LABEL_LENGTH).to_owned()
    }
}

/// Checks a device name: 1 to [`MAX_DEVICE_LENGTH`] characters without NUL
/// (`/device`).
fn check_device(device: &str) -> Result<(), DomainError> {
    check_text("/device", device, MAX_DEVICE_LENGTH)
}

/// Writes a pending run of `run.device`: model `unknown`, no usage yet.
///
/// # Errors
///
/// 422 `/purpose`, `/promptIdVersion`, `/provider` or `/device` for an
/// empty, too long or NUL-holding value; storage failures (an unknown
/// interview breaks its key).
pub fn start(unit: &Unit<'_>, run: &RunStart) -> Result<AgentRun, AppError> {
    check_text("/purpose", &run.purpose, MAX_PURPOSE_LENGTH)?;
    check_text(
        "/promptIdVersion",
        &run.prompt_id_version,
        MAX_PURPOSE_LENGTH,
    )?;
    check_text("/provider", &run.provider, MAX_LABEL_LENGTH)?;
    check_device(&run.device)?;
    let now = unit.clock.now();
    let pending = AgentRun {
        id: unit.ids.next_id(),
        purpose: run.purpose.clone(),
        prompt_id_version: run.prompt_id_version.clone(),
        model: UNKNOWN_MODEL.to_owned(),
        provider: run.provider.clone(),
        tokens_in: 0,
        tokens_out: 0,
        cost: MicroUsd::from_micros(0).unwrap_or(MicroUsd::MAX),
        latency_ms: 0,
        status: AgentRunStatus::Pending,
        redaction_report: run.redaction_report.clone(),
        device_id: Some(run.device.clone()),
        intake_session_id: run.intake_session_id.clone(),
        version: Version::INITIAL,
        created_at: now,
        updated_at: now,
    };
    agents::insert_run(unit.connection, &pending)?;
    Ok(pending)
}

/// Completes a pending run (the reference's `completeRun`): status, model,
/// provider, latency and the caller's usage, then the cost and tokens of its
/// ledger rows when it has any. A run that is no longer pending (the sweep
/// cancelled it, or it was completed) is left as it is: `false`. An empty or
/// NUL-holding model or provider is kept as `unknown`, a long one cut to
/// 200 characters.
///
/// # Errors
///
/// 422 `/status` for `pending`; storage failures.
pub fn complete(unit: &Unit<'_>, run_id: &Id, outcome: &RunCompletion) -> Result<bool, AppError> {
    if outcome.status == AgentRunStatus::Pending {
        return Err(DomainError::invalid("/status", "a completed run is not pending").into());
    }
    let completion = RunCompletion {
        model: label(&outcome.model),
        provider: label(&outcome.provider),
        ..outcome.clone()
    };
    let changed = agents::complete_run(unit.connection, run_id, &completion, unit.clock.now())?;
    if changed {
        spend::sync_run(unit, run_id)?;
    }
    Ok(changed)
}

/// What the startup sweep changed (on the device's own runs and those no
/// device claims).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SweepReport {
    /// Pending runs now `cancelled`.
    pub runs: usize,
    /// Open reservations settled at their reserved amount (`recovered`).
    pub spends: usize,
    /// Sessions now `ai_interrupted`.
    pub sessions: usize,
}

/// Marks a session that waits for an AI result `ai_interrupted` (a session
/// in type detection also becomes manual, a decomposition stays retryable).
fn interrupt(unit: &Unit<'_>, session: IntakeSession) -> Result<IntakeSession, AppError> {
    let manual = session.manual || session.state == IntakeState::TypeDetection;
    let next = IntakeSession {
        error: Some(IntakeErrorInfo::ai_interrupted()),
        manual,
        version: session.version.next(),
        updated_at: unit.clock.now(),
        ..session
    };
    intake::update_session(unit.connection, &next)?;
    Ok(next)
}

fn has_draft(unit: &Unit<'_>, session_id: &Id) -> Result<bool, AppError> {
    Ok(agents::latest_draft(unit.connection, session_id)?.is_some())
}

/// True when `device` may mark a session `ai_interrupted`: it waits for an
/// AI result and no other device has a pending run drafting it (that
/// device's call may still answer, or its own sweep ends it).
fn lost_here(unit: &Unit<'_>, session: &IntakeSession, device: &str) -> Result<bool, AppError> {
    Ok(session.looks_in_flight(has_draft(unit, &session.id)?)
        && !agents::drafting_elsewhere(unit.connection, &session.id, device)?)
}

/// Clears what a previous process of `device` left in flight: its pending
/// runs and their open reservations, and the sessions waiting for an AI
/// result that no other device is drafting. What no device claims (runs
/// from before schema 16, reservations of no run) is cleared too; another
/// device's pending runs and reservations are left alone. Run it once at
/// start, in one write transaction, before any AI call.
///
/// # Errors
///
/// 422 `/device` for an empty, too long or NUL-holding name; storage
/// failures.
pub fn sweep(unit: &Unit<'_>, device: &str) -> Result<SweepReport, AppError> {
    check_device(device)?;
    let now = unit.clock.now();
    let spends = spend::recover(unit, None, Some(device), now)?;
    let cancelled = agents::cancel_pending_runs(unit.connection, device, now)?;
    for run in &cancelled {
        spend::sync_run(unit, run)?;
    }
    let mut sessions = 0;
    for session in intake::waiting_for_ai(unit.connection)? {
        if lost_here(unit, &session, device)? {
            interrupt(unit, session)?;
            sessions += 1;
        }
    }
    Ok(SweepReport {
        runs: cancelled.len(),
        spends,
        sessions,
    })
}

/// Marks one session `ai_interrupted` when it waits for an AI result that
/// no other device is drafting (the reference's check in
/// `getIntakeSession`). Call it only when no run of the session is in flight
/// in this process of `device` (the app's registry knows); a run must be
/// registered before its preparing transaction commits, or this would
/// interrupt it. Returns whether the session changed.
///
/// # Errors
///
/// 422 `/device` (before the session is read); 404 `intake session`;
/// storage failures.
pub fn interrupt_orphaned(
    unit: &Unit<'_>,
    session_id: &Id,
    device: &str,
) -> Result<bool, AppError> {
    check_device(device)?;
    let session = intake::get_session(unit.connection, session_id)?
        .ok_or_else(|| DomainError::not_found("intake session", session_id))?;
    if !lost_here(unit, &session, device)? {
        return Ok(false);
    }
    interrupt(unit, session)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{IntakeInput, ProblemCode};
    use ohmydate_store::spend::{self as spend_rows, SpendState};

    use super::*;
    use crate::App;
    use crate::intake::{self as intake_cases, IntakeSessionCreate};
    use crate::spend::{Reservation, ReserveRequest, SettleReason, Settlement};
    use crate::testing::{TestApp, defaults};

    /// Another paired device, whose rows sync brings into this file.
    const PHONE: &str = "0193a8f2-6c1e-7b41-9a2e-0000000000ff";

    fn run<T>(
        test: &TestApp,
        work: impl FnOnce(&Unit<'_>) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        test.clock.advance_ms(1);
        test.app.store().write(|transaction| {
            work(&Unit {
                connection: transaction,
                clock: test.clock.as_ref(),
                ids: test.ids(),
            })
        })
    }

    fn starting() -> RunStart {
        RunStart {
            purpose: "decomposition".into(),
            prompt_id_version: "decomposition@v3".into(),
            provider: "api.deepseek.com".into(),
            redaction_report: BTreeMap::from([("email".to_owned(), 1)]),
            device: App::DEVICE.into(),
            intake_session_id: None,
        }
    }

    /// A pending run `device` makes, drafting `session` when given.
    fn start_on(test: &TestApp, device: &str, session: Option<&Id>) -> AgentRun {
        run(test, |unit| {
            start(
                unit,
                &RunStart {
                    device: device.into(),
                    intake_session_id: session.cloned(),
                    ..starting()
                },
            )
        })
        .unwrap()
    }

    /// A pending run from before devices were told apart (schema 16): it
    /// names no device.
    fn start_unclaimed(test: &TestApp) -> Id {
        run(test, |unit| {
            let pending = AgentRun {
                model: UNKNOWN_MODEL.into(),
                status: AgentRunStatus::Pending,
                ..AgentRun::manual_decomposition(unit.ids.next_id(), unit.clock.now())
            };
            agents::insert_run(unit.connection, &pending)?;
            Ok(pending.id)
        })
        .unwrap()
    }

    fn spend_state(test: &TestApp, id: &Id) -> SpendState {
        test.app
            .store()
            .read(|c| spend_rows::get(c, id))
            .unwrap()
            .unwrap()
            .state
    }

    fn stored(test: &TestApp, id: &Id) -> AgentRun {
        test.app
            .store()
            .read(|c| agents::get_run(c, id))
            .unwrap()
            .unwrap()
    }

    fn finished(status: AgentRunStatus, cost: i64) -> RunCompletion {
        RunCompletion {
            model: "deepseek-chat".into(),
            provider: "api.deepseek.com".into(),
            tokens_in: 11,
            tokens_out: 22,
            cost: MicroUsd::from_micros(cost).unwrap(),
            latency_ms: 1_500,
            status,
        }
    }

    fn reserve_for(test: &TestApp, run_id: &Id, estimate: i64) -> Id {
        let window = test.app.read(crate::spend::window).unwrap();
        match run(test, |unit| {
            crate::spend::reserve(
                unit,
                &ReserveRequest {
                    purpose: "decomposition@v3",
                    agent_run_id: Some(run_id),
                    estimate_micro_usd: estimate,
                    daily_limit_micro_usd: 1_000_000,
                    monthly_limit_micro_usd: 5_000_000,
                    window,
                    stale_after_ms: 780_000,
                },
            )
        })
        .unwrap()
        {
            Reservation::Reserved(id) => id,
            Reservation::Refused(refusal) => panic!("{refusal:?}"),
        }
    }

    fn session(test: &TestApp, title: &str) -> IntakeSession {
        run(test, |unit| {
            intake_cases::create_session(
                unit,
                &IntakeSessionCreate {
                    input: IntakeInput::titled(title),
                    ..IntakeSessionCreate::default()
                },
            )
        })
        .unwrap()
        .session
    }

    /// Rewrites a stored session as an AI path would have left it.
    fn rewrite(test: &TestApp, id: &Id, change: impl FnOnce(&mut IntakeSession)) -> IntakeSession {
        run(test, |unit| {
            let mut session = intake::get_session(unit.connection, id)?.unwrap();
            change(&mut session);
            intake::update_session(unit.connection, &session)?;
            Ok(session)
        })
        .unwrap()
    }

    fn read_session(test: &TestApp, id: &Id) -> IntakeSession {
        test.app
            .store()
            .read(|c| intake::get_session(c, id))
            .unwrap()
            .unwrap()
    }

    /// Decomposition with no draft and no error, not manual: an AI draft is
    /// on its way.
    fn decomposing_with_ai(session: &mut IntakeSession) {
        session.state = IntakeState::Decomposition;
        session.manual = false;
        session.error = None;
    }

    #[test]
    fn a_call_may_take_two_attempts_and_ten_seconds() {
        // The reference's aiCallTotalTimeoutMs: 2 × 120 s + 10 s for a
        // decomposition, 2 × 20 s + 10 s for a capture, 2 × 30 s + 10 s for a
        // prompt without limits.
        assert_eq!(call_timeout_ms("decomposition", None), 250_000);
        assert_eq!(call_timeout_ms("task_parse", None), 50_000);
        assert_eq!(call_timeout_ms("commitment_parse", None), 50_000);
        assert_eq!(call_timeout_ms("questions", None), 70_000);
        // A configured set replaces the defaults as a whole.
        let limits = PromptLimitOverrides::empty().with(
            "commitment_parse",
            ohmydate_llm::PromptLimits::new(500, 1_000).unwrap(),
        );
        assert_eq!(call_timeout_ms("commitment_parse", Some(&limits)), 12_000);
        assert_eq!(call_timeout_ms("decomposition", Some(&limits)), 70_000);
    }

    #[test]
    fn a_run_starts_pending_with_its_redaction_report() {
        let test = TestApp::new();
        let started = run(&test, |unit| start(unit, &starting())).unwrap();
        assert_eq!(started.status, AgentRunStatus::Pending);
        assert_eq!(started.model, "unknown");
        assert_eq!((started.tokens_in, started.cost.micros()), (0, 0));
        assert_eq!(
            started.redaction_report,
            BTreeMap::from([("email".to_owned(), 1)])
        );
        assert_eq!(
            (
                started.device_id.as_deref(),
                started.intake_session_id.as_ref()
            ),
            (Some(App::DEVICE), None)
        );
        assert_eq!(stored(&test, &started.id), started);
    }

    #[test]
    fn a_run_needs_a_purpose_a_prompt_a_provider_and_a_device() {
        let test = TestApp::new();
        for (change, path) in [
            (
                RunStart {
                    purpose: String::new(),
                    ..starting()
                },
                "/purpose",
            ),
            (
                RunStart {
                    prompt_id_version: "x".repeat(101),
                    ..starting()
                },
                "/promptIdVersion",
            ),
            (
                RunStart {
                    provider: "a\0b".into(),
                    ..starting()
                },
                "/provider",
            ),
            (
                RunStart {
                    device: String::new(),
                    ..starting()
                },
                "/device",
            ),
            (
                RunStart {
                    device: "기".repeat(201),
                    ..starting()
                },
                "/device",
            ),
            (
                RunStart {
                    device: "a\0b".into(),
                    ..starting()
                },
                "/device",
            ),
        ] {
            let error = run(&test, |unit| start(unit, &change)).unwrap_err();
            assert!(
                matches!(&error, AppError::Domain(DomainError::ValidationFailed(issues)) if issues[0].path == path),
                "{error:?}"
            );
        }
        let count: i64 = test
            .app
            .store()
            .read(|c| c.query_row("SELECT count(*) FROM agent_run", [], |row| row.get(0)))
            .unwrap();
        assert_eq!(count, 0);
    }

    #[test]
    fn a_run_completes_once_and_takes_its_cost_from_its_ledger_rows() {
        let test = TestApp::new();
        // Without ledger rows (a fake provider) the caller's usage stays.
        let fake = run(&test, |unit| start(unit, &starting())).unwrap();
        assert!(
            run(&test, |unit| complete(
                unit,
                &fake.id,
                &finished(AgentRunStatus::Succeeded, 999)
            ))
            .unwrap()
        );
        let done = stored(&test, &fake.id);
        assert_eq!(
            (
                done.status,
                done.model.as_str(),
                done.cost.micros(),
                done.latency_ms
            ),
            (AgentRunStatus::Succeeded, "deepseek-chat", 999, 1_500)
        );
        assert_eq!(done.version, Version::INITIAL.next());
        // Once only.
        assert!(
            !run(&test, |unit| complete(
                unit,
                &fake.id,
                &finished(AgentRunStatus::Failed, 1)
            ))
            .unwrap()
        );
        assert_eq!(stored(&test, &fake.id), done);

        // With rows, the ledger wins over the caller's numbers.
        let paid = run(&test, |unit| start(unit, &starting())).unwrap();
        let row = reserve_for(&test, &paid.id, 500);
        let window = test.app.read(crate::spend::window).unwrap();
        run(&test, |unit| {
            crate::spend::settle(
                unit,
                &Settlement {
                    id: &row,
                    actual_micro_usd: 120,
                    input_tokens: 300,
                    output_tokens: 40,
                    cached_tokens: 0,
                    reason: SettleReason::Actual,
                    window,
                },
            )
        })
        .unwrap();
        assert!(
            run(&test, |unit| complete(
                unit,
                &paid.id,
                &finished(AgentRunStatus::Succeeded, 999)
            ))
            .unwrap()
        );
        let synced = stored(&test, &paid.id);
        assert_eq!(
            (synced.cost.micros(), synced.tokens_in, synced.tokens_out),
            (120, 300, 40)
        );

        // Labels: empty or NUL is unknown, long is cut.
        for (model, expected) in [
            (String::new(), "unknown".to_owned()),
            ("a\0b".to_owned(), "unknown".to_owned()),
            ("m".repeat(250), "m".repeat(200)),
        ] {
            let pending = run(&test, |unit| start(unit, &starting())).unwrap();
            let outcome = RunCompletion {
                model,
                ..finished(AgentRunStatus::Failed, 0)
            };
            assert!(run(&test, |unit| complete(unit, &pending.id, &outcome)).unwrap());
            assert_eq!(stored(&test, &pending.id).model, expected);
        }
        let error = run(&test, |unit| {
            complete(unit, &fake.id, &finished(AgentRunStatus::Pending, 0))
        })
        .unwrap_err();
        assert!(matches!(
            error,
            AppError::Domain(DomainError::ValidationFailed(_))
        ));
        let unknown = test.ids().next_id();
        assert!(
            !run(&test, |unit| complete(
                unit,
                &unknown,
                &finished(AgentRunStatus::Succeeded, 0)
            ))
            .unwrap()
        );
    }

    #[test]
    fn the_sweep_clears_what_a_previous_process_left_in_flight() {
        let test = TestApp::new();
        let waiting = session(&test, "AI 분해 중");
        let waiting = rewrite(&test, &waiting.id, decomposing_with_ai);
        let detecting = session(&test, "유형 판별 중");
        rewrite(&test, &detecting.id, |session| {
            session.state = IntakeState::TypeDetection;
            session.detected_type = None;
            session.manual = false;
            session.error = None;
        });
        // Not waiting: manual, with a draft, with a detection result, with an
        // error, or in another state.
        let manual = session(&test, "수동");
        rewrite(&test, &manual.id, |session| {
            decomposing_with_ai(session);
            session.manual = true;
        });
        let detected = session(&test, "판별 끝");
        rewrite(&test, &detected.id, |session| {
            session.state = IntakeState::TypeDetection;
            session.manual = false;
            session.error = None;
        });
        let failed = session(&test, "오류");
        rewrite(&test, &failed.id, |session| {
            decomposing_with_ai(session);
            session.error = Some(IntakeErrorInfo::llm_unavailable());
        });
        let drafted = run(&test, |unit| {
            let created = intake_cases::create_session(
                unit,
                &IntakeSessionCreate {
                    input: IntakeInput {
                        deliverable: Some("초안".into()),
                        estimated_scope: Some(ohmydate_domain::EstimatedScope::Small),
                        current_progress: Some(ohmydate_domain::CurrentProgress::Fraction(0.0)),
                        availability_confirmed: Some(true),
                        ..IntakeInput::titled("초안 있음")
                    },
                    ..IntakeSessionCreate::default()
                },
            )?;
            intake_cases::answer_questions(
                unit,
                &created.session.id,
                &[ohmydate_domain::IntakeAnswer {
                    field: ohmydate_domain::IntakeField::DueAt,
                    action: ohmydate_domain::AnswerAction::Skip,
                    value: None,
                }],
                created.session.version,
            )
        })
        .unwrap();
        assert_eq!(drafted.session.state, IntakeState::Decomposition);
        rewrite(&test, &drafted.session.id, decomposing_with_ai);
        let clarifying = session(&test, "질문 중");
        rewrite(&test, &clarifying.id, |session| {
            session.manual = false;
            session.error = None;
        });

        let pending = run(&test, |unit| start(unit, &starting())).unwrap();
        let linked = reserve_for(&test, &pending.id, 4_321);
        let other = run(&test, |unit| start(unit, &starting())).unwrap();
        reserve_for(&test, &other.id, 10);
        run(&test, |unit| {
            complete(unit, &other.id, &finished(AgentRunStatus::Succeeded, 3))
        })
        .unwrap();

        let report = run(&test, |unit| sweep(unit, App::DEVICE)).unwrap();
        assert_eq!(
            report,
            SweepReport {
                runs: 1,
                spends: 2,
                sessions: 2
            }
        );
        let cancelled = stored(&test, &pending.id);
        assert_eq!(
            (cancelled.status, cancelled.cost.micros()),
            (AgentRunStatus::Cancelled, 4_321)
        );
        assert_eq!(stored(&test, &other.id).status, AgentRunStatus::Succeeded);
        assert_eq!(stored(&test, &other.id).cost.micros(), 10);
        let row = test
            .app
            .store()
            .read(|c| spend_rows::get(c, &linked))
            .unwrap()
            .unwrap();
        assert_eq!(
            (row.state, row.settle_reason),
            (SpendState::Settled, Some(SettleReason::Recovered))
        );

        let interrupted = read_session(&test, &waiting.id);
        assert_eq!(interrupted.error, Some(IntakeErrorInfo::ai_interrupted()));
        assert!(!interrupted.manual, "a decomposition stays retryable");
        assert_eq!(interrupted.version, waiting.version.next());
        let stopped = read_session(&test, &detecting.id);
        assert_eq!(stopped.error, Some(IntakeErrorInfo::ai_interrupted()));
        assert!(
            stopped.manual,
            "an interrupted detection continues manually"
        );
        for untouched in [&manual, &detected, &failed, &drafted.session, &clarifying] {
            let now = read_session(&test, &untouched.id);
            assert_ne!(
                now.error,
                Some(IntakeErrorInfo::ai_interrupted()),
                "{}",
                untouched.input.title
            );
        }
        // Nothing is left to sweep.
        assert_eq!(
            run(&test, |unit| sweep(unit, App::DEVICE)).unwrap(),
            SweepReport::default()
        );
    }

    #[test]
    fn opening_the_file_again_sweeps_it() {
        let test = TestApp::new();
        let pending = run(&test, |unit| start(unit, &starting())).unwrap();
        let waiting = session(&test, "재시작");
        rewrite(&test, &waiting.id, decomposing_with_ai);
        // Another device's call is not this restart's to end.
        let elsewhere = session(&test, "휴대폰");
        let elsewhere = rewrite(&test, &elsewhere.id, decomposing_with_ai);
        let their_run = start_on(&test, PHONE, Some(&elsewhere.id));
        let test = test.reopen(&defaults());
        assert_eq!(stored(&test, &pending.id).status, AgentRunStatus::Cancelled);
        assert_eq!(
            read_session(&test, &waiting.id).error,
            Some(IntakeErrorInfo::ai_interrupted())
        );
        assert_eq!(stored(&test, &their_run.id), their_run);
        assert_eq!(read_session(&test, &elsewhere.id), elsewhere);
    }

    #[test]
    fn the_sweep_leaves_what_another_device_has_in_flight() {
        let test = TestApp::new();
        // This device's call, lost with its process.
        let mine = session(&test, "이 기기");
        let mine = rewrite(&test, &mine.id, decomposing_with_ai);
        let my_run = start_on(&test, App::DEVICE, Some(&mine.id));
        let my_row = reserve_for(&test, &my_run.id, 100);
        // The phone's calls, which may still answer.
        let theirs = session(&test, "휴대폰");
        let theirs = rewrite(&test, &theirs.id, decomposing_with_ai);
        let their_run = start_on(&test, PHONE, Some(&theirs.id));
        let their_row = reserve_for(&test, &their_run.id, 200);
        let their_capture = start_on(&test, PHONE, None);
        // A run from before devices were told apart, and a session whose
        // call left no run at all: no device's, so any device ends them.
        let old_run = start_unclaimed(&test);
        let old_row = reserve_for(&test, &old_run, 300);
        let lost = session(&test, "실행 없음");
        let lost = rewrite(&test, &lost.id, decomposing_with_ai);
        let their_run = stored(&test, &their_run.id);

        let report = run(&test, |unit| sweep(unit, App::DEVICE)).unwrap();
        assert_eq!(
            report,
            SweepReport {
                runs: 2,
                spends: 2,
                sessions: 2
            }
        );
        assert_eq!(stored(&test, &my_run.id).status, AgentRunStatus::Cancelled);
        assert_eq!(stored(&test, &old_run).status, AgentRunStatus::Cancelled);
        assert_eq!(
            [
                spend_state(&test, &my_row),
                spend_state(&test, &old_row),
                spend_state(&test, &their_row)
            ],
            [
                SpendState::Settled,
                SpendState::Settled,
                SpendState::Reserved
            ]
        );
        for interrupted in [&mine, &lost] {
            assert_eq!(
                read_session(&test, &interrupted.id).error,
                Some(IntakeErrorInfo::ai_interrupted()),
                "{}",
                interrupted.input.title
            );
        }
        // The phone's runs, reservation and session are as they were.
        assert_eq!(stored(&test, &their_run.id), their_run);
        assert_eq!(stored(&test, &their_capture.id), their_capture);
        assert_eq!(read_session(&test, &theirs.id), theirs);
        assert_eq!(
            run(&test, |unit| sweep(unit, App::DEVICE)).unwrap(),
            SweepReport::default()
        );

        // The phone's own sweep, after its restart, ends them.
        let report = run(&test, |unit| sweep(unit, PHONE)).unwrap();
        assert_eq!(
            report,
            SweepReport {
                runs: 2,
                spends: 1,
                sessions: 1
            }
        );
        assert_eq!(spend_state(&test, &their_row), SpendState::Settled);
        assert_eq!(
            stored(&test, &their_capture.id).status,
            AgentRunStatus::Cancelled
        );
        assert_eq!(
            read_session(&test, &theirs.id).error,
            Some(IntakeErrorInfo::ai_interrupted())
        );
    }

    #[test]
    fn a_session_another_device_is_drafting_is_not_orphaned_here() {
        let test = TestApp::new();
        let drafting = session(&test, "휴대폰에서 분해 중");
        let before = rewrite(&test, &drafting.id, decomposing_with_ai);
        let their_run = start_on(&test, PHONE, Some(&drafting.id));
        // No call of it runs in this process, but the phone's may answer.
        assert!(
            !run(&test, |unit| interrupt_orphaned(
                unit,
                &drafting.id,
                App::DEVICE
            ))
            .unwrap()
        );
        assert_eq!(read_session(&test, &drafting.id), before);
        assert_eq!(stored(&test, &their_run.id).status, AgentRunStatus::Pending);
        // On the phone, whose registry no longer has that call, it is lost.
        assert!(run(&test, |unit| interrupt_orphaned(unit, &drafting.id, PHONE)).unwrap());
        assert_eq!(
            read_session(&test, &drafting.id).error,
            Some(IntakeErrorInfo::ai_interrupted())
        );

        // This device's own pending run that its registry does not have is
        // lost, as every lost run was before devices were told apart.
        let mine = session(&test, "이 기기");
        rewrite(&test, &mine.id, decomposing_with_ai);
        start_on(&test, App::DEVICE, Some(&mine.id));
        assert!(
            run(&test, |unit| interrupt_orphaned(
                unit,
                &mine.id,
                App::DEVICE
            ))
            .unwrap()
        );
    }

    #[test]
    fn a_device_name_is_checked_before_anything_is_read_or_written() {
        let test = TestApp::new();
        let lost = session(&test, "실행 없음");
        let before = rewrite(&test, &lost.id, decomposing_with_ai);
        let pending = run(&test, |unit| start(unit, &starting())).unwrap();
        let unknown = test.ids().next_id();
        for device in [String::new(), "a\0b".to_owned(), "기".repeat(201)] {
            let swept = run(&test, |unit| sweep(unit, &device)).unwrap_err();
            // Checked before the session is looked up: 422, not 404.
            let orphan =
                run(&test, |unit| interrupt_orphaned(unit, &unknown, &device)).unwrap_err();
            for error in [swept, orphan] {
                assert!(
                    matches!(&error, AppError::Domain(DomainError::ValidationFailed(issues)) if issues[0].path == "/device"),
                    "{error:?}"
                );
            }
        }
        assert_eq!(read_session(&test, &lost.id), before);
        assert_eq!(stored(&test, &pending.id).status, AgentRunStatus::Pending);
        // The longest name is a name, and another device's.
        let report = run(&test, |unit| sweep(unit, &"기".repeat(200))).unwrap();
        assert_eq!((report.runs, report.sessions), (0, 1));
        assert_eq!(stored(&test, &pending.id).status, AgentRunStatus::Pending);
    }

    #[test]
    fn an_orphaned_session_is_interrupted_once() {
        let test = TestApp::new();
        let orphan = session(&test, "고아");
        let before = rewrite(&test, &orphan.id, decomposing_with_ai);
        assert!(
            run(&test, |unit| interrupt_orphaned(
                unit,
                &orphan.id,
                App::DEVICE
            ))
            .unwrap()
        );
        let after = read_session(&test, &orphan.id);
        assert_eq!(after.error, Some(IntakeErrorInfo::ai_interrupted()));
        assert_eq!(after.version, before.version.next());
        assert!(
            !run(&test, |unit| interrupt_orphaned(
                unit,
                &orphan.id,
                App::DEVICE
            ))
            .unwrap()
        );
        assert_eq!(read_session(&test, &orphan.id), after);
        // A session that does not wait for AI is left alone.
        let clarifying = session(&test, "질문");
        assert!(
            !run(&test, |unit| interrupt_orphaned(
                unit,
                &clarifying.id,
                App::DEVICE
            ))
            .unwrap()
        );
        let unknown = test.ids().next_id();
        let error = run(&test, |unit| {
            interrupt_orphaned(unit, &unknown, App::DEVICE)
        })
        .unwrap_err();
        match error {
            AppError::Domain(domain) => assert_eq!(domain.code(), ProblemCode::NotFound),
            other => panic!("{other:?}"),
        }
    }
}
