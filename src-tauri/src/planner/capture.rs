//! 말로 적기 (PHASE3-PLAN §2.4 and B14, SERVER-SPEC §3.17 and §7.14): the
//! commands' side of `ohmydate_app::capture`. A read is registered with the
//! AI 도우미's runs under the screen's request id, so 취소 reaches it from its
//! start; it is prepared in one write transaction, sent outside the store
//! lock through the gated provider (`Assistant::connect`), and finished in a
//! second write transaction that always commits how the run ended. Nothing
//! but the `agent_run` row and the spend ledger's rows is written: the drafts
//! go back to the screen, which adds the ones the person keeps with the
//! ordinary create commands.
//!
//! Without the AI 도우미 (the extension off, no address, model, key or
//! consent, a zero budget) the read sends nothing, starts no run and is 503
//! `llm_unavailable` with the reason in Korean; the note is checked first
//! (422 `/text`, `/time_zone`), as the core does.
//!
//! On a device logged in to a Rhythm 계정 the commands' reads
//! ([`parse_tasks_routed`], [`parse_commitments_routed`]) go to the account's
//! server instead (PHASE8-PLAN §2.5, B36): the note, checked here first, is
//! handed over as an AI job (`assistant::jobs`), and the server's core runs
//! [`read_with`] with the operator's key; its answer comes back as it is.
use std::sync::{Arc, Mutex, MutexGuard};

use ohmydate_app::capture::Drafts;
use ohmydate_app::capture::{self, CaptureError, CaptureFailure, CaptureKind, CaptureRequest};
use ohmydate_llm::run_structured;
use serde::Serialize;
use serde_json::{json, Value};

use super::error::PlannerError;
use super::model::{
    capture_request_id, PlannerCaptureInput, PlannerCommitmentCapture, PlannerTaskCapture,
};
use crate::assistant::jobs::{self, Waited};
use crate::assistant::runs::{CancelOutcome, RunOutcome, RunTicket, CANCEL_SETTLE_WAIT};
use crate::assistant::{Assistant, Connected, Manual, Route};
use crate::extensions;
use crate::storage::ai_jobs::JobKind;
use crate::storage::Store;

pub(super) type Shared = Arc<Mutex<Store>>;

/// The registry key of a read; the prefix keeps it apart from intake
/// sessions' keys.
fn run_key(request_id: &str) -> Result<String, PlannerError> {
    Ok(format!("capture:{}", capture_request_id(request_id)?))
}

pub(super) fn locked(store: &Shared) -> Result<MutexGuard<'_, Store>, PlannerError> {
    store
        .lock()
        .map_err(|_| PlannerError::internal("로컬 저장소에 접근할 수 없습니다."))
}

/// A read writes a run, so it is refused while the `planner` extension is
/// off, as every planner write is.
pub(super) fn writable(store: &Store) -> Result<(), PlannerError> {
    if store
        .enabled(extensions::PLANNER)
        .map_err(PlannerError::storage)?
    {
        Ok(())
    } else {
        Err(PlannerError::disabled())
    }
}

/// A read's answer: made here, or the account's server's as it sent it
/// (the same JSON).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub(crate) enum Answer<T> {
    Here(T),
    Server(Value),
}

/// The AI job that reads a note into drafts of `kind`.
pub(crate) const fn job_kind(kind: CaptureKind) -> JobKind {
    match kind {
        CaptureKind::Tasks => JobKind::TaskParse,
        CaptureKind::Commitments => JobKind::CommitmentParse,
    }
}

/// Reads a note into drafts of `kind` (SERVER-SPEC §7.14) with this
/// device's own AI 도우미 (the tests' path; the commands' is routed).
#[cfg(test)]
async fn read(
    assistant: &Assistant,
    store: &Shared,
    kind: CaptureKind,
    input: &PlannerCaptureInput,
    request_id: &str,
) -> Result<Drafts, PlannerError> {
    let key = run_key(request_id)?;
    let ticket = assistant.runs().register(&key);
    let connected = assistant.connect(store);
    read_with(assistant, store, kind, input, ticket, connected).await
}

/// Reads a note into drafts of `kind` where its AI is: this device's own
/// AI 도우미 outside a Rhythm 계정, the account's server inside one.
async fn read_routed(
    assistant: &Assistant,
    store: &Shared,
    kind: CaptureKind,
    input: &PlannerCaptureInput,
    request_id: &str,
) -> Result<Answer<Drafts>, PlannerError> {
    let key = run_key(request_id)?;
    let ticket = assistant.runs().register(&key);
    match assistant.route(store).await {
        Route::Job(away) => {
            // The note is checked here, as for a read made here.
            check(store, kind, input)?;
            let request = json!({ "text": input.text, "time_zone": input.time_zone });
            let waited = jobs::ask(
                assistant,
                store,
                job_kind(kind),
                away.executor,
                &request,
                &ticket,
            )
            .await;
            ticket.finish(match &waited {
                Ok(Waited::Stopped(_) | Waited::TimedOut) => RunOutcome::Cancelled,
                _ => RunOutcome::Completed,
            });
            let waited =
                waited.map_err(|_| PlannerError::internal("로컬 저장소에 접근할 수 없습니다."))?;
            PlannerError::server_read(super::error::by_hand(kind), away.executor, waited)
                .map(Answer::Server)
        }
        route => read_with(assistant, store, kind, input, ticket, route.here())
            .await
            .map(Answer::Here),
    }
}

/// Checks a note as the core does before it would start a read, writing
/// nothing.
fn check(
    store: &Shared,
    kind: CaptureKind,
    input: &PlannerCaptureInput,
) -> Result<(), PlannerError> {
    let request = CaptureRequest {
        text: &input.text,
        time_zone: input.time_zone.as_deref(),
    };
    let store = locked(store)?;
    writable(&store)?;
    let prepared = store.planner_write(|unit| {
        let device = super::commands::this_device(unit)?;
        Ok(capture::prepare(
            unit,
            kind,
            &request,
            super::commands::caller(None, &device),
        ))
    })?;
    match prepared {
        Err(CaptureError::Unavailable {
            failure: CaptureFailure::NoProvider,
            ..
        }) => Ok(()),
        Err(error) => Err(PlannerError::capture(kind, error, None)),
        // `prepare` never starts a run without a provider.
        Ok(_) => Err(PlannerError::internal("읽기를 시작하지 못했습니다.")),
    }
}

/// Reads a note with `connected` (or, without it, checks the note and
/// refuses why): the run registered as `ticket` is prepared in one write
/// transaction, sent outside the store lock and finished in a second. A
/// server's core runs an AI job of a note this way, with the operator's key.
pub(crate) async fn read_with(
    assistant: &Assistant,
    store: &Shared,
    kind: CaptureKind,
    input: &PlannerCaptureInput,
    ticket: RunTicket,
    connected: Result<Connected, Manual>,
) -> Result<Drafts, PlannerError> {
    let request = CaptureRequest {
        text: &input.text,
        time_zone: input.time_zone.as_deref(),
    };
    let prepared = {
        let store = locked(store)?;
        writable(&store)?;
        // No provider: the core checks the note, then refuses without a run.
        let provider = connected
            .as_ref()
            .ok()
            .map(|connected| connected.provider.as_str());
        // A refused read wrote nothing, so committing it is harmless.
        store.planner_write(|unit| {
            let device = super::commands::this_device(unit)?;
            Ok(capture::prepare(
                unit,
                kind,
                &request,
                super::commands::caller(provider, &device),
            ))
        })?
    };
    let (connected, prepared) = match (connected, prepared) {
        (Ok(connected), Ok(prepared)) => (connected, prepared),
        (
            Err(manual),
            Err(CaptureError::Unavailable {
                failure: CaptureFailure::NoProvider,
                ..
            }),
        ) => return Err(PlannerError::capture_manual(kind, manual)),
        (_, Err(error)) => return Err(PlannerError::capture(kind, error, None)),
        // `prepare` never starts a run without a provider.
        (Err(manual), Ok(_)) => return Err(PlannerError::capture_manual(kind, manual)),
    };
    let outcome = run_structured(
        &connected.port,
        prepared.request(),
        assistant.run_options(&ticket, prepared.total_timeout_ms(None)),
    )
    .await;
    let aborted = ticket.signal().is_aborted();
    let cause = ticket.abort_cause();
    // A storage failure here leaves the run pending; the next start's sweep
    // cancels it.
    let finished = locked(store).and_then(|store| {
        store
            .planner_write(|unit| capture::finish(unit, &prepared, outcome, aborted))
            .map_err(PlannerError::from)
    });
    match finished {
        Ok(Ok(drafts)) => {
            ticket.finish(RunOutcome::Completed);
            Ok(drafts)
        }
        Ok(Err(error)) => {
            let cancelled = matches!(
                error,
                CaptureError::Unavailable {
                    failure: CaptureFailure::Cancelled,
                    ..
                }
            );
            ticket.finish(if cancelled {
                RunOutcome::Cancelled
            } else {
                RunOutcome::Completed
            });
            Err(PlannerError::capture(kind, error, cause))
        }
        Err(error) => {
            ticket.finish(if aborted {
                RunOutcome::Cancelled
            } else {
                RunOutcome::Completed
            });
            Err(error)
        }
    }
}

/// `parseTasks`: the note read into task drafts.
#[cfg(test)]
pub(crate) async fn parse_tasks(
    assistant: &Assistant,
    store: &Shared,
    input: &PlannerCaptureInput,
    request_id: &str,
) -> Result<PlannerTaskCapture, PlannerError> {
    match read(assistant, store, CaptureKind::Tasks, input, request_id).await? {
        Drafts::Tasks(capture) => Ok(PlannerTaskCapture::from(&capture)),
        Drafts::Commitments(_) => Err(PlannerError::internal(
            "읽은 결과의 종류가 맞지 않습니다. 다시 시도해 주세요.",
        )),
    }
}

/// `parseTasks` where the AI is (the command's): this device's own AI
/// 도우미, or the account's server, whose answer comes as it sent it.
pub(crate) async fn parse_tasks_routed(
    assistant: &Assistant,
    store: &Shared,
    input: &PlannerCaptureInput,
    request_id: &str,
) -> Result<Answer<PlannerTaskCapture>, PlannerError> {
    match read_routed(assistant, store, CaptureKind::Tasks, input, request_id).await? {
        Answer::Here(Drafts::Tasks(capture)) => {
            Ok(Answer::Here(PlannerTaskCapture::from(&capture)))
        }
        Answer::Server(value) => Ok(Answer::Server(value)),
        Answer::Here(Drafts::Commitments(_)) => Err(PlannerError::internal(
            "읽은 결과의 종류가 맞지 않습니다. 다시 시도해 주세요.",
        )),
    }
}

/// `parseCommitments` where the AI is, as [`parse_tasks_routed`].
pub(crate) async fn parse_commitments_routed(
    assistant: &Assistant,
    store: &Shared,
    input: &PlannerCaptureInput,
    request_id: &str,
) -> Result<Answer<PlannerCommitmentCapture>, PlannerError> {
    match read_routed(
        assistant,
        store,
        CaptureKind::Commitments,
        input,
        request_id,
    )
    .await?
    {
        Answer::Here(Drafts::Commitments(capture)) => {
            Ok(Answer::Here(PlannerCommitmentCapture::from(&capture)))
        }
        Answer::Server(value) => Ok(Answer::Server(value)),
        Answer::Here(Drafts::Tasks(_)) => Err(PlannerError::internal(
            "읽은 결과의 종류가 맞지 않습니다. 다시 시도해 주세요.",
        )),
    }
}

/// A server's core reads a note a device handed over (B36): `request` is
/// what [`parse_tasks_routed`] or [`parse_commitments_routed`] sent,
/// `connected` the operator's AI. Its answer is the command's.
pub(crate) async fn run_job(
    assistant: &Assistant,
    store: &Shared,
    ticket: RunTicket,
    connected: Result<Connected, Manual>,
    kind: CaptureKind,
    request: &Value,
) -> Result<Value, PlannerError> {
    let input: PlannerCaptureInput = serde_json::from_value(request.clone())
        .map_err(|_| PlannerError::internal("기기가 보낸 메모를 읽지 못했습니다."))?;
    let drafts = read_with(assistant, store, kind, &input, ticket, connected).await?;
    let value = match drafts {
        Drafts::Tasks(capture) => serde_json::to_value(PlannerTaskCapture::from(&capture)),
        Drafts::Commitments(capture) => {
            serde_json::to_value(PlannerCommitmentCapture::from(&capture))
        }
    };
    value.map_err(|_| PlannerError::internal("읽은 결과를 보내지 못했습니다."))
}

/// `parseCommitments`: the note read into appointment drafts.
#[cfg(test)]
pub(crate) async fn parse_commitments(
    assistant: &Assistant,
    store: &Shared,
    input: &PlannerCaptureInput,
    request_id: &str,
) -> Result<PlannerCommitmentCapture, PlannerError> {
    match read(
        assistant,
        store,
        CaptureKind::Commitments,
        input,
        request_id,
    )
    .await?
    {
        Drafts::Commitments(capture) => Ok(PlannerCommitmentCapture::from(&capture)),
        Drafts::Tasks(_) => Err(PlannerError::internal(
            "읽은 결과의 종류가 맞지 않습니다. 다시 시도해 주세요.",
        )),
    }
}

/// Stops the read the screen named `request_id`, a note's (말로 적기) or a
/// notice's (공지 요건 읽기, `super::notice`), and waits up to five seconds
/// for it to record that it was cancelled; the read itself then fails with
/// 503 `llm_unavailable` ("읽기를 취소했습니다."). A read that already
/// answered is `Completed`; no read of the id is `None`.
pub(crate) async fn cancel(
    assistant: &Assistant,
    request_id: &str,
) -> Result<CancelOutcome, PlannerError> {
    for key in [run_key(request_id)?, super::notice::run_key(request_id)?] {
        let outcome = assistant.runs().cancel(&key, CANCEL_SETTLE_WAIT).await;
        if outcome != CancelOutcome::None {
            return Ok(outcome);
        }
    }
    Ok(CancelOutcome::None)
}
