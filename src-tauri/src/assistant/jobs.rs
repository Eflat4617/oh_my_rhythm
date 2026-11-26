//! AI 작업의 자리, a device's side (PHASE8-PLAN §2.5, DECISIONS D87, U43;
//! task B36). On a device logged in to a Rhythm 계정 whose server holds the
//! operator's shared key, the AI tasks a person presses go to the account's
//! server core: each becomes one `ai_job` row (`storage::ai_jobs`), device
//! sync carries it there, the core runs the use-case on its own store
//! (`super::executor`) and the result comes back as ordinary rows.
//!
//! - 말로 적기 and 공지 요건 읽기 ([`ask`]): the command queues the job, has
//!   device sync push it at once and run its rounds every few seconds
//!   (`device_sync::runner`), and waits for the job's answer, which it
//!   deletes once read. 취소 cancels the job.
//! - 단계 나누기: the interview's step prepares the call as for this device's
//!   own provider, but under a run whose device is the job ([`marker`]), and
//!   queues the job in the same transaction ([`hand_over`]). The interview
//!   then waits for an AI result another device drafts, as the sweep and the
//!   orphan check already treat it; the core takes the run over and writes
//!   the draft. 직접 쓰기 and 취소 stop the job with the interview
//!   ([`stop_for_session`]); a job nobody finished leaves the interview
//!   interrupted, so 다시 시도 can hand it over again ([`lost_for_session`]).
//!
//! A device that cannot reach its server makes no job (the manual path
//! stays). Nothing here holds the store lock across a wait.
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ohmydate_app::ai_runs::{self, RunCompletion, UNKNOWN_MODEL};
use ohmydate_app::intake::IntakeProgress;
use ohmydate_app::{AppError, Unit};
use ohmydate_domain::{Id, MicroUsd};
use ohmydate_store::agents::AgentRunStatus;
use serde_json::{json, Value};

use super::runs::{AbortCause, RunTicket};
use super::Assistant;
use crate::storage::ai_jobs::{self, AiJob, Executor, JobError, JobKind, JobState, NewJob};
use crate::storage::Store;

type Shared = Arc<Mutex<Store>>;

/// What an AI run handed to a job names as its device: `job:<id>`. Every
/// device leaves such a run to whoever runs the job (`ai_runs`' "another
/// device's run"), and the executor finds it by this name.
pub(crate) const MARKER_PREFIX: &str = "job:";
/// The provider an interview names when it starts as an AI one before this
/// device has heard from its server (nothing is sent at the start).
pub(crate) const SERVER_PROVIDER: &str = "server";
/// How long a command waits for a read the server runs: its call's bound
/// (under a minute) and the rounds there and back, with room to spare.
pub(crate) const WAIT_LIMIT: Duration = Duration::from_secs(3 * 60);
/// How often a waiting command looks at its job.
const LOOK: Duration = Duration::from_millis(250);

/// The run name of the job `id`.
pub(crate) fn marker(id: &str) -> String {
    format!("{MARKER_PREFIX}{id}")
}

/// What a device knows of its account's server AI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Known {
    /// No round has asked the server since the app opened.
    NotAsked,
    /// The server holds no AI key, or runs no cores.
    Absent,
    /// The host and model the server's AI uses.
    Present(rhythm_device_sync::wire::ServerAi),
}

/// A device's Rhythm 계정, as AI needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Account {
    /// Device sync is on: a job can travel.
    pub sync_on: bool,
    pub ai: Known,
    /// Whether the last round got through; none before the first.
    pub reachable: Option<bool>,
}

/// How a device reaches its account's server: device sync (its runner).
pub(crate) trait Reach: Send + Sync {
    /// The account this device is logged in to; none for a device paired
    /// with a code or not syncing at all, whose AI stays its own.
    fn account(&self) -> Option<Account>;
    /// One round now (it asks the server's status first): pushes a job,
    /// pulls an answer, and learns whether the server answers and holds an
    /// AI key.
    fn round(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
    /// Wakes the sync loop: a round soon.
    fn wake(&self);
}

/// How a job a command waited on ended.
#[derive(Debug, PartialEq)]
pub(crate) enum Waited {
    /// The executor's answer.
    Done(Value),
    /// The executor's error, as it would have been here.
    Failed(JobError),
    /// Nobody took it in time.
    Expired,
    /// Stopped: by the person (취소, or the AI 도우미 turned off, or its
    /// settings changed: the cause) or by maintenance or exit, which leave
    /// the job to end by itself.
    Stopped(Option<AbortCause>),
    /// No answer within [`WAIT_LIMIT`]: the job is cancelled.
    TimedOut,
}

fn store_error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// A job's clock: the wall clock (`ai_jobs::now_ms`), whatever the
/// transaction's planner clock says.
fn now_ms(_unit: &Unit<'_>) -> i64 {
    ai_jobs::now_ms()
}

/// Queues a job of `kind` for `executor` with `request`, asked by this
/// device. Returns its id.
fn queue(
    store: &Shared,
    kind: JobKind,
    executor: Executor,
    request: &Value,
) -> Result<String, String> {
    let store = store.lock().map_err(|_| "store".to_owned())?;
    store
        .planner_write(|unit| {
            let id = unit.ids.next_id().to_string();
            let me = this_device(unit)?;
            ai_jobs::insert(
                unit.connection,
                &NewJob {
                    id: &id,
                    kind,
                    executor,
                    request,
                    requested_by: &me,
                },
                now_ms(unit),
            )
            .map_err(app_error)?;
            Ok(id)
        })
        .map_err(store_error)
}

fn app_error(error: rusqlite::Error) -> AppError {
    AppError::from(ohmydate_store::StoreError::from(error))
}

/// This device's sync id (`device_sync::device_name`).
fn this_device(unit: &Unit<'_>) -> Result<String, AppError> {
    crate::device_sync::device_name(unit.connection).map_err(app_error)
}

/// Runs `work` on the job `id` in one write transaction.
fn with_job<T>(
    store: &Shared,
    id: &str,
    work: impl FnOnce(&Unit<'_>, Option<AiJob>) -> rusqlite::Result<T>,
) -> Result<T, String> {
    let store = store.lock().map_err(|_| "store".to_owned())?;
    store
        .planner_write(|unit| {
            let job = ai_jobs::get(unit.connection, id).map_err(app_error)?;
            work(unit, job).map_err(app_error)
        })
        .map_err(store_error)
}

/// Asks `executor` (the account's server, or a device of the account with
/// ChatGPT connected) to run a read of `kind` with `request`, and waits for
/// its answer: the job is queued, device sync pushes it and runs
/// its rounds often until the answer is back (`device_sync::runner`), and
/// the answer is deleted once read. `ticket` is the command's run: 취소
/// (`planner_cancel_parse`) or the AI 도우미 turned off cancels the job;
/// maintenance or exit only stop the wait.
pub(crate) async fn ask(
    assistant: &Assistant,
    store: &Shared,
    kind: JobKind,
    executor: Executor,
    request: &Value,
    ticket: &RunTicket,
) -> Result<Waited, String> {
    ask_within(
        assistant, store, kind, executor, request, ticket, WAIT_LIMIT,
    )
    .await
}

pub(crate) async fn ask_within(
    assistant: &Assistant,
    store: &Shared,
    kind: JobKind,
    executor: Executor,
    request: &Value,
    ticket: &RunTicket,
    limit: Duration,
) -> Result<Waited, String> {
    let id = queue(store, kind, executor, request)?;
    let wake = || {
        if let Some(reach) = assistant.reach() {
            reach.wake();
        }
    };
    wake();
    let deadline = tokio::time::Instant::now() + limit;
    loop {
        if ticket.signal().is_aborted() {
            let cause = ticket.abort_cause();
            if cause == Some(AbortCause::Shutdown) {
                return Ok(Waited::Stopped(cause));
            }
            let _ = with_job(store, &id, |unit, _| {
                ai_jobs::cancel(unit.connection, &id, now_ms(unit))
            });
            wake();
            return Ok(Waited::Stopped(cause));
        }
        let ended = with_job(store, &id, |unit, job| {
            let Some(job) = job else {
                return Ok(Some(Waited::Expired));
            };
            let now = now_ms(unit);
            let waited = match job.state {
                JobState::Done => Waited::Done(job.result.clone().unwrap_or_else(|| json!({}))),
                JobState::Failed => Waited::Failed(job.error.clone().unwrap_or(JobError {
                    code: "llm_unavailable".into(),
                    message: String::new(),
                })),
                JobState::Expired => Waited::Expired,
                JobState::Cancelled => Waited::Stopped(Some(AbortCause::UserCancelled)),
                JobState::Queued | JobState::Running if job.is_stale(now) => Waited::Expired,
                JobState::Queued | JobState::Running => return Ok(None),
            };
            // Read: its text and answer leave the account's records.
            ai_jobs::delete(unit.connection, &id)?;
            Ok(Some(waited))
        })?;
        if let Some(waited) = ended {
            wake();
            return Ok(waited);
        }
        if tokio::time::Instant::now() >= deadline {
            let _ = with_job(store, &id, |unit, _| {
                ai_jobs::cancel(unit.connection, &id, now_ms(unit))
            });
            wake();
            return Ok(Waited::TimedOut);
        }
        tokio::select! {
            () = ticket.signal().aborted() => {}
            () = tokio::time::sleep(LOOK) => {}
        }
    }
}

/// In an interview's step: when the step prepared a decomposition call,
/// hands it to `executor` as the job `job` (queued in the step's own
/// transaction), and the step answers without a call to make. The run the
/// step wrote names the job ([`marker`]): the interview waits for it as for
/// another device's call.
pub(crate) fn hand_over(
    unit: &Unit<'_>,
    job: &str,
    executor: Executor,
    mut progress: IntakeProgress,
) -> Result<IntakeProgress, AppError> {
    let Some(prepared) = progress.decomposition.take() else {
        return Ok(progress);
    };
    let me = this_device(unit)?;
    let request = json!({
        "session_id": prepared.session_id().to_string(),
        "run_id": prepared.run_id().to_string(),
    });
    ai_jobs::insert(
        unit.connection,
        &NewJob {
            id: job,
            kind: JobKind::Decomposition,
            executor,
            request: &request,
            requested_by: &me,
        },
        now_ms(unit),
    )
    .map_err(app_error)?;
    Ok(progress)
}

/// The run a decomposition job was handed over under, from its request.
pub(crate) fn handed_run(job: &AiJob) -> Option<Id> {
    job.request
        .get("run_id")
        .and_then(Value::as_str)
        .and_then(Id::parse)
}

/// Ends the handed-over run `run` as cancelled, nothing spent, if it is
/// still pending (nobody took it over).
pub(crate) fn drop_handed_run(unit: &Unit<'_>, run: &Id, provider: &str) -> Result<bool, AppError> {
    ai_runs::complete(
        unit,
        run,
        &RunCompletion {
            model: UNKNOWN_MODEL.to_owned(),
            provider: provider.to_owned(),
            tokens_in: 0,
            tokens_out: 0,
            cost: MicroUsd::from_micros(0).unwrap_or(MicroUsd::MAX),
            latency_ms: 0,
            status: AgentRunStatus::Cancelled,
        },
    )
}

/// The provider a handed-over run names (its consent's host).
fn run_provider(unit: &Unit<'_>, run: &Id) -> Result<String, AppError> {
    Ok(ohmydate_store::agents::get_run(unit.connection, run)?
        .map(|run| run.provider)
        .unwrap_or_else(|| SERVER_PROVIDER.to_owned()))
}

/// 직접 쓰기 or 취소 of the interview `session`: stops its open job and the
/// run it was handed over under, in the caller's transaction. Returns
/// whether a job was open.
pub(crate) fn stop_for_session(unit: &Unit<'_>, session: &Id) -> Result<bool, AppError> {
    let Some(job) = ai_jobs::of_session(unit.connection, session.as_str()).map_err(app_error)?
    else {
        return Ok(false);
    };
    if !job.state.is_open() {
        return Ok(false);
    }
    ai_jobs::cancel(unit.connection, &job.id, now_ms(unit)).map_err(app_error)?;
    if let Some(run) = handed_run(&job) {
        let provider = run_provider(unit, &run)?;
        drop_handed_run(unit, &run, &provider)?;
    }
    Ok(true)
}

/// Whether the interview `session` waits for a job nobody will finish any
/// more (it ended without taking the run over, or it is stale): the handed
/// run is ended, the job expired when it was still open, and the caller
/// then marks the interview interrupted as a lost call. In the caller's
/// write transaction.
pub(crate) fn lost_for_session(unit: &Unit<'_>, session: &Id) -> Result<bool, AppError> {
    let Some(job) = ai_jobs::of_session(unit.connection, session.as_str()).map_err(app_error)?
    else {
        return Ok(false);
    };
    let Some(run) = handed_run(&job) else {
        return Ok(false);
    };
    let pending = ohmydate_store::agents::get_run(unit.connection, &run)?
        .is_some_and(|run| run.status == AgentRunStatus::Pending);
    if !pending {
        return Ok(false);
    }
    let now = now_ms(unit);
    if job.state.is_open() && !job.is_stale(now) {
        return Ok(false);
    }
    if job.state.is_open() {
        ai_jobs::expire_stale(unit.connection, now).map_err(app_error)?;
    }
    let provider = run_provider(unit, &run)?;
    drop_handed_run(unit, &run, &provider)
}
