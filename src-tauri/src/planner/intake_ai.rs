//! 계획 세우기 with the AI 도우미 (PHASE3-PLAN §2.3 and B15, SERVER-SPEC §3.6,
//! §7.10, §7.11): the commands' side of the core's `_ai` intake use-cases and
//! of `ohmydate_app::decomposition`.
//!
//! A session starts as an AI one when the AI 도우미 can be used then
//! (`Assistant::connect`), else manual as in phase 2; starting sends nothing
//! (detection is deterministic, DECISIONS D32). Answering the last questions,
//! confirming a similar template and resuming an interrupted decomposition
//! register the session with the AI 도우미's runs, prepare the call in one
//! write transaction, send it outside the store lock and finish it in a
//! second write transaction; the command waits for the draft (about 250 s at
//! most). Meanwhile the session reads as waiting for the AI (`ai_waiting`)
//! and every other command works. 직접 쓰기 (`:manual`) and 취소 (`:cancel`)
//! stop the call and wait up to five seconds for it to record that. A call
//! that fails or is stopped by the AI 도우미 or the planner going off, or by
//! its settings changing, leaves the manual draft; a backup, restore, update
//! or exit leaves `ai_interrupted`, which 다시 시도 (`:resume`) runs again. A
//! session whose call no command holds any more is marked `ai_interrupted`
//! when it is read, and the startup sweep (`Store::open`) does the same for
//! every call a previous process left.
//!
//! On a device logged in to a Rhythm 계정 the call goes to the account's
//! server (PHASE8-PLAN §2.5, B36): the step prepares it under a run named
//! after an AI job and queues the job in the same transaction
//! (`assistant::jobs::hand_over`), and answers at once with the session
//! waiting for the AI as for another device's call; the screen reads it
//! until the server's draft arrives. The server's core takes the run over
//! ([`run_job`]). 직접 쓰기 and 취소 stop the job with the session, and a
//! job nobody finished leaves the session interrupted when it is read, so
//! 다시 시도 hands it over again.
use std::sync::{Arc, Mutex, MutexGuard};

use ohmydate_app::ai_runs;
use ohmydate_app::decomposition::{self, DecompositionAbort};
use ohmydate_app::intake::{self, IntakeProgress};
use ohmydate_domain::{DomainError, Id, Version};
use ohmydate_llm::{run_structured, LlmError, StructuredRequest};

use super::commands::{self, StepAi};
use super::error::PlannerError;
use super::model::{
    answers_to_domain, expected_version, session_id, PlannerIntakeAnswer, PlannerIntakeSession,
    PlannerIntakeStart, PlannerTypeConfirmation,
};
use crate::assistant::runs::{CancelOutcome, RunOutcome, RunTicket, CANCEL_SETTLE_WAIT};
use crate::assistant::{jobs, AbortCause, Assistant, Connected, Route, Runs};
use crate::extensions;
use crate::storage::ai_jobs::{AiJob, Ending, JobError};
use crate::storage::Store;

type Shared = Arc<Mutex<Store>>;

fn locked(store: &Shared) -> Result<MutexGuard<'_, Store>, PlannerError> {
    store
        .lock()
        .map_err(|_| PlannerError::internal("로컬 저장소에 접근할 수 없습니다."))
}

/// Every planner write is refused while the `planner` extension is off;
/// checked first, as the other commands do, and again under the write's lock.
fn writable(store: &Shared) -> Result<(), PlannerError> {
    if locked(store)?
        .enabled(extensions::PLANNER)
        .map_err(PlannerError::storage)?
    {
        Ok(())
    } else {
        Err(PlannerError::disabled())
    }
}

/// The registry key of a session's calls: the session id itself (말로 적기's
/// keys carry a prefix).
fn run_key(id: &Id) -> String {
    id.to_string()
}

/// Who makes the call a step may prepare, by where the AI is.
fn step_ai(route: &Route) -> StepAi<'_> {
    match route {
        Route::Here(connected) => StepAi::Here(&connected.provider),
        Route::Job(away) => StepAi::Job(&away.provider, away.executor),
        Route::Manual(_) => StepAi::Manual,
    }
}

/// How a stopped call ends for the session: the person's 직접 쓰기 or 취소
/// leaves it to that command, a backup, restore, update or exit interrupts
/// it, and the AI 도우미 or the planner going off, or its settings changing,
/// is a failed call (the manual draft).
fn abort_of(cause: Option<AbortCause>) -> Option<DecompositionAbort> {
    match cause {
        Some(AbortCause::UserCancelled) => Some(DecompositionAbort::UserCancelled),
        Some(AbortCause::Shutdown) => Some(DecompositionAbort::Shutdown),
        Some(AbortCause::ExtensionOff | AbortCause::SettingsChanged) | None => None,
    }
}

/// `createIntakeSession`: an AI session when the AI 도우미 can be used now,
/// else a manual one recording `llm_unavailable`. Nothing is sent.
pub(crate) fn start(
    assistant: &Assistant,
    store: &Shared,
    request: &PlannerIntakeStart,
) -> Result<PlannerIntakeSession, PlannerError> {
    // Reads the settings in its own short lock and the key outside it; a
    // Rhythm 계정's server is not asked (nothing is sent at the start).
    let provider = assistant.session_provider(store);
    commands::start_intake_ai(&*locked(store)?, request, provider.as_deref())
}

/// `getIntakeSession`. A session that waits for an AI call while no call of
/// it is in flight here lost it (its command stopped before the finish
/// committed): it is marked `ai_interrupted` first, so 다시 시도 can run it
/// again (the reference's check, SERVER-SPEC §7.11). That write is made even
/// while the planner extension is off: it corrects what the session says.
pub(crate) fn read(
    runs: &Runs,
    store: &Store,
    id: &str,
) -> Result<PlannerIntakeSession, PlannerError> {
    let session = commands::get_intake(store, id)?;
    let id = session_id(id)?;
    // Under the store lock no finish commits meanwhile, and a call registers
    // before the transaction that prepares it commits.
    if !session.ai_waiting || runs.in_flight(&run_key(&id)) {
        return Ok(session);
    }
    Ok(store.planner_write(|unit| {
        let device = commands::this_device(unit)?;
        // A call handed to the account's server that nobody will finish
        // any more is lost as well.
        jobs::lost_for_session(unit, &id)?;
        ai_runs::interrupt_orphaned(unit, &id, &device)?;
        Ok(PlannerIntakeSession::from(&intake::get_session(unit, &id)?))
    })?)
}

/// One step that may bring the session to `decomposition`, then the AI call
/// it prepared, if any, and that call's finish. `step` runs in one write
/// with the provider (none without the AI 도우미) and whether another call of
/// the session was in flight before this one registered.
async fn advance(
    assistant: &Assistant,
    store: &Shared,
    id: &Id,
    step: impl FnOnce(&Store, StepAi<'_>, bool) -> Result<IntakeProgress, PlannerError>,
) -> Result<PlannerIntakeSession, PlannerError> {
    let key = run_key(id);
    let runs = assistant.runs();
    let in_flight = runs.in_flight(&key);
    // Registered before the preparation commits, so no read finds the
    // session orphaned while its call starts.
    let ticket = runs.register(&key);
    let route = assistant.route(store).await;
    let progress = step(&*locked(store)?, step_ai(&route), in_flight)?;
    if matches!(route, Route::Job(_)) {
        // Another place drafts it: device sync pushes the job now.
        if let Some(reach) = assistant.reach() {
            reach.wake();
        }
    }
    let Some(prepared) = progress.decomposition else {
        ticket.finish(RunOutcome::Completed);
        return Ok(PlannerIntakeSession::from(&progress.view));
    };
    let connected = route.here();
    finish_call(assistant, store, ticket, &connected, prepared).await
}

/// Makes a prepared decomposition's call with `connected` and finishes it,
/// the call registered as `ticket`.
async fn finish_call(
    assistant: &Assistant,
    store: &Shared,
    ticket: RunTicket,
    connected: &Result<Connected, crate::assistant::Manual>,
    prepared: decomposition::PreparedDecomposition,
) -> Result<PlannerIntakeSession, PlannerError> {
    let outcome = match connected {
        Ok(connected) => {
            let request = StructuredRequest {
                // The owner whose consent and budget the gate was built for.
                owner_id: Some(&connected.owner_id),
                ..prepared.request()
            };
            run_structured(
                &connected.port,
                request,
                assistant.run_options(&ticket, prepared.total_timeout_ms(None)),
            )
            .await
        }
        // The core prepares a call only for a provider; were it otherwise,
        // the call fails and the session gets the manual draft.
        Err(_) => Err(LlmError::unavailable(
            "no provider for a prepared call",
            false,
        )),
    };
    // The call ended because it was stopped (`:manual` reads this from the
    // ticket to tell whether it stopped the call).
    let cancelled = outcome.is_err() && ticket.signal().is_aborted();
    let abort = abort_of(ticket.abort_cause());
    // A storage failure here leaves the run pending and the session waiting:
    // the next read marks it interrupted (this call is gone by then) and the
    // next start's sweep cancels the run.
    let finished = locked(store).and_then(|store| {
        store
            .planner_write(|unit| decomposition::finish(unit, &prepared, outcome, abort))
            .map_err(PlannerError::from)
    });
    ticket.finish(if cancelled {
        RunOutcome::Cancelled
    } else {
        RunOutcome::Completed
    });
    match finished? {
        Ok(view) => Ok(PlannerIntakeSession::from(&view)),
        Err(error) => Err(PlannerError::intake_budget(&error)),
    }
}

/// `answerIntakeQuestions` with the AI 도우미 when the answers end the
/// interview of an AI session.
pub(crate) async fn answer(
    assistant: &Assistant,
    store: &Shared,
    id: &str,
    answers: &[PlannerIntakeAnswer],
    expected: u32,
) -> Result<PlannerIntakeSession, PlannerError> {
    writable(store)?;
    let (id, answers, expected) = (
        session_id(id)?,
        answers_to_domain(answers)?,
        expected_version(expected)?,
    );
    advance(assistant, store, &id, |store, ai, _| {
        commands::answer_intake_ai(store, &id, &answers, expected, ai)
    })
    .await
}

/// `confirmIntakeType`: `similar` with a template, or not similar; with
/// every required field known the AI 도우미 writes the draft, the template
/// sent along.
pub(crate) async fn confirm(
    assistant: &Assistant,
    store: &Shared,
    id: &str,
    confirmation: &PlannerTypeConfirmation,
    expected: u32,
) -> Result<PlannerIntakeSession, PlannerError> {
    writable(store)?;
    let (id, confirmation, expected) = (
        session_id(id)?,
        confirmation.to_domain()?,
        expected_version(expected)?,
    );
    advance(assistant, store, &id, |store, ai, _| {
        commands::confirm_intake_type(store, &id, &confirmation, expected, ai)
    })
    .await
}

/// `resumeIntakeSession`: a paused interview continues; an interrupted AI
/// decomposition runs again (one new charge) unless a call of it is still
/// in flight.
pub(crate) async fn resume(
    assistant: &Assistant,
    store: &Shared,
    id: &str,
    expected: u32,
) -> Result<PlannerIntakeSession, PlannerError> {
    writable(store)?;
    let (id, expected) = (session_id(id)?, expected_version(expected)?);
    advance(assistant, store, &id, |store, ai, in_flight| {
        commands::resume_intake(store, &id, expected, in_flight, ai)
    })
    .await
}

/// Checks `expected` against the session before a command stops its call
/// (the reference's order): a stale screen stops nothing.
fn current(store: &Shared, id: &str, expected: u32) -> Result<Id, PlannerError> {
    writable(store)?;
    let (id, expected) = (session_id(id)?, expected_version(expected)?);
    let actual =
        locked(store)?.planner_read(|unit| Ok(intake::get_session(unit, &id)?.session.version))?;
    if actual == expected {
        Ok(id)
    } else {
        Err(DomainError::VersionConflict {
            expected,
            actual: Some(actual),
        }
        .into())
    }
}

/// The version a write after a stop names: the session as the stopped call
/// left it, or `expected` when nothing was stopped. Read under the write's
/// lock.
fn version_after(
    store: &Store,
    id: &Id,
    stopped: CancelOutcome,
    expected: u32,
) -> Result<u32, PlannerError> {
    if stopped == CancelOutcome::None {
        return Ok(expected);
    }
    let version: Version =
        store.planner_read(|unit| Ok(intake::get_session(unit, id)?.session.version))?;
    Ok(version.get())
}

/// `enterManualIntakeMode` (직접 쓰기): stops the session's call, waits up to
/// five seconds for it to record how it ended, and continues without AI:
/// `ai_cancelled` when the call ended because of it, a type still to
/// confirm becomes `new`, a decomposition without a draft gets the manual
/// draft.
pub(crate) async fn manual(
    runs: &Runs,
    store: &Shared,
    id: &str,
    expected: u32,
) -> Result<PlannerIntakeSession, PlannerError> {
    let session = current(store, id, expected)?;
    let stopped = runs.cancel(&run_key(&session), CANCEL_SETTLE_WAIT).await;
    let store = locked(store)?;
    let expected = version_after(&store, &session, stopped, expected)?;
    commands::manual_intake(&store, id, expected, stopped == CancelOutcome::Cancelled)
}

/// `cancelIntakeSession`: stops the session's call as [`manual`] does, then
/// cancels the session.
pub(crate) async fn cancel(
    runs: &Runs,
    store: &Shared,
    id: &str,
    expected: u32,
) -> Result<PlannerIntakeSession, PlannerError> {
    let session = current(store, id, expected)?;
    let stopped = runs.cancel(&run_key(&session), CANCEL_SETTLE_WAIT).await;
    let store = locked(store)?;
    let expected = version_after(&store, &session, stopped, expected)?;
    commands::cancel_intake(&store, id, expected)
}

/// A server's core drafts the interview a device handed over as `job`
/// (PHASE8-PLAN §2.5, B36), as the device `me` with `connected`, the
/// operator's AI. In one write transaction the run the device handed over
/// is ended, the interview, still waiting for it, is interrupted, and
/// resumed under this core's own run (the whole of it is invisible to the
/// account's devices); then the call is made and finished as on a device.
/// After a restart of the core the interview is interrupted already and is
/// resumed again. An interview that went on without it (직접 쓰기, 취소, a
/// draft) leaves the job cancelled. Without the AI (`connected` refused:
/// consent withdrawn, the AI 도우미 off) the interview gets its manual
/// draft, as on a device. Returns how the job ends and the run.
pub(crate) async fn run_job(
    assistant: &Assistant,
    store: &Shared,
    ticket: RunTicket,
    connected: Result<Connected, crate::assistant::Manual>,
    job: &AiJob,
    me: &str,
) -> Result<(Ending, Option<String>), PlannerError> {
    let Some(session) = job
        .request
        .get("session_id")
        .and_then(serde_json::Value::as_str)
        .and_then(Id::parse)
    else {
        return Ok((
            Ending::Failed(JobError {
                code: "validation_failed".into(),
                message: "기기가 보낸 계획 세우기를 읽지 못했습니다.".into(),
            }),
            None,
        ));
    };
    writable(store)?;
    let provider = connected.as_ref().map_or_else(
        |_| jobs::SERVER_PROVIDER.to_owned(),
        |connected| connected.provider.clone(),
    );
    let calls = connected.is_ok();
    let prepared = locked(store)?.planner_write(|unit| {
        if ohmydate_store::intake::get_session(unit.connection, &session)?.is_none() {
            return Ok(None);
        }
        if let Some(run) = jobs::handed_run(job) {
            jobs::drop_handed_run(unit, &run, &provider)?;
        }
        ai_runs::interrupt_orphaned(unit, &session, me)?;
        let view = intake::get_session(unit, &session)?;
        let has_draft = ohmydate_store::agents::latest_draft(unit.connection, &session)?.is_some();
        if !view.session.is_interrupted_decomposition(has_draft) {
            return Ok(None);
        }
        let caller = calls.then_some(ohmydate_app::ai_runs::Caller {
            provider: &provider,
            device: me,
        });
        let progress =
            intake::resume_session_ai(unit, &session, view.session.version, false, caller)?;
        // Without the AI the interview got its manual draft here.
        Ok(Some(progress.decomposition))
    })?;
    let Some(prepared) = prepared else {
        return Ok((Ending::Cancelled, None));
    };
    let Some(prepared) = prepared else {
        return Ok((Ending::Done(None), None));
    };
    let run = prepared.run_id().to_string();
    match finish_call(assistant, store, ticket, &connected, prepared).await {
        Ok(_) => Ok((Ending::Done(None), Some(run))),
        Err(error) => Ok((Ending::Failed(error.to_job()), Some(run))),
    }
}
