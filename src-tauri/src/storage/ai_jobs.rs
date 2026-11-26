//! AI 작업 (migration 058, PHASE8-PLAN §2.5, DECISIONS D87, U43; task B36):
//! the rows of `ai_job`, an AI task a person pressed on one device that
//! another place runs. Device sync carries them (record `ai_job`); these
//! functions take the connection of the caller's transaction, so a job is
//! written in the same transaction as what it belongs to (an interview's
//! step, a run's finish), and every change moves `version` and
//! `updated_at`.
//!
//! The life of a job: `queued` → `running` (an executor claimed it for
//! [`CLAIM_MS`], pushed the claim and found it still its own) → `done`,
//! `failed`, `cancelled` (the person stopped it, or what it was for moved
//! on) or `expired` (nobody took it within [`EXPIRE_MS`] of when it was
//! asked, or a claim lapsed that late). A running job whose claim lapsed
//! may be claimed again, by its executor after a restart or by another of
//! its kind. A finished job is deleted: by the device that asked once it
//! read the answer, or by the server core's sweep after [`KEEP_FINISHED_MS`].
//!
//! The device that asked stops a job with `stop` ([`cancel`]), a field only
//! it writes: a 취소 crossing an executor's claim in two rounds is kept by
//! the merge with the claim, and the executor stops and ends the job
//! cancelled. A queued job it stops is cancelled at once.
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// How long a claim holds: a call's bound (about four minutes at most, a
/// decomposition's) and the round that brings it back fit in it.
pub(crate) const CLAIM_MS: i64 = 5 * 60 * 1000;
/// A job nobody finished this long after it was asked is expired: its
/// device stopped waiting long before.
pub(crate) const EXPIRE_MS: i64 = 10 * 60 * 1000;
/// How long a finished job stays before the server core's sweep deletes it.
pub(crate) const KEEP_FINISHED_MS: i64 = 60 * 60 * 1000;

/// Now, by this machine's clock, in UTC milliseconds: a job's times are
/// compared across the account's machines, so they are the wall clock's,
/// never a planner clock a test pins.
pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

/// What a job runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum JobKind {
    /// 계획 세우기's 단계 나누기 of an interview.
    Decomposition,
    /// 말로 적기 into to-dos.
    TaskParse,
    /// 말로 적기 into appointments (the timetable text too).
    CommitmentParse,
    /// 공지 요건 읽기 of a public notice.
    NoticeRead,
}

impl JobKind {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Decomposition => "decomposition",
            Self::TaskParse => "task_parse",
            Self::CommitmentParse => "commitment_parse",
            Self::NoticeRead => "notice_read",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        [
            Self::Decomposition,
            Self::TaskParse,
            Self::CommitmentParse,
            Self::NoticeRead,
        ]
        .into_iter()
        .find(|kind| kind.as_str() == text)
    }
}

/// Who runs a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Executor {
    /// The account's server core, with the operator's shared key (U43).
    Server,
    /// A device of the account with ChatGPT connected (B37).
    Chatgpt,
}

impl Executor {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Chatgpt => "chatgpt",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        [Self::Server, Self::Chatgpt]
            .into_iter()
            .find(|executor| executor.as_str() == text)
    }
}

/// Where a job stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum JobState {
    Queued,
    Running,
    Done,
    Failed,
    Expired,
    Cancelled,
}

impl JobState {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        [
            Self::Queued,
            Self::Running,
            Self::Done,
            Self::Failed,
            Self::Expired,
            Self::Cancelled,
        ]
        .into_iter()
        .find(|state| state.as_str() == text)
    }

    /// Still to run or running.
    pub(crate) const fn is_open(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }
}

/// How a job failed: a code the requesting device maps to its answer and
/// the sentence for the person (Korean). Never a key or a prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct JobError {
    pub code: String,
    pub message: String,
}

/// One row of `ai_job`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AiJob {
    pub id: String,
    pub kind: JobKind,
    pub executor: Executor,
    pub request: Value,
    pub requested_by: String,
    pub state: JobState,
    pub claimed_by: Option<String>,
    pub claimed_until: Option<i64>,
    pub result: Option<Value>,
    pub error: Option<JobError>,
    pub run_id: Option<String>,
    /// The device that asked stopped it.
    pub stop: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub version: i64,
}

impl AiJob {
    /// Nobody finished it within [`EXPIRE_MS`] of when it was asked, and
    /// nobody holds a claim on it now.
    pub(crate) fn is_stale(&self, now_ms: i64) -> bool {
        let old = now_ms.saturating_sub(self.created_at) > EXPIRE_MS;
        match self.state {
            JobState::Queued => old,
            JobState::Running => old && self.claimed_until.is_none_or(|until| until < now_ms),
            _ => false,
        }
    }
}

const COLUMNS: &str = "id,kind,executor,request,requested_by,state,claimed_by,claimed_until,\
     result,error,run_id,created_at,updated_at,version,stop";

fn invalid(what: &str) -> rusqlite::Error {
    rusqlite::Error::InvalidColumnType(0, what.to_owned(), rusqlite::types::Type::Text)
}

fn json(text: &str, what: &str) -> rusqlite::Result<Value> {
    serde_json::from_str(text).map_err(|_| invalid(what))
}

fn job(row: &Row<'_>) -> rusqlite::Result<AiJob> {
    let kind: String = row.get(1)?;
    let executor: String = row.get(2)?;
    let request: String = row.get(3)?;
    let state: String = row.get(5)?;
    let result: Option<String> = row.get(8)?;
    let error: Option<String> = row.get(9)?;
    Ok(AiJob {
        id: row.get(0)?,
        kind: JobKind::parse(&kind).ok_or_else(|| invalid("kind"))?,
        executor: Executor::parse(&executor).ok_or_else(|| invalid("executor"))?,
        request: json(&request, "request")?,
        requested_by: row.get(4)?,
        state: JobState::parse(&state).ok_or_else(|| invalid("state"))?,
        claimed_by: row.get(6)?,
        claimed_until: row.get(7)?,
        result: result
            .as_deref()
            .map(|text| json(text, "result"))
            .transpose()?,
        error: error
            .as_deref()
            .map(|text| serde_json::from_str(text).map_err(|_| invalid("error")))
            .transpose()?,
        run_id: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
        version: row.get(13)?,
        stop: row.get(14)?,
    })
}

/// A new job, queued.
pub(crate) struct NewJob<'a> {
    pub id: &'a str,
    pub kind: JobKind,
    pub executor: Executor,
    pub request: &'a Value,
    pub requested_by: &'a str,
}

/// Queues `job` at `now_ms`.
pub(crate) fn insert(
    connection: &Connection,
    job: &NewJob<'_>,
    now_ms: i64,
) -> rusqlite::Result<()> {
    connection.execute(
        "INSERT INTO ai_job(id,kind,executor,request,requested_by,state,created_at,updated_at)
         VALUES(?1,?2,?3,?4,?5,'queued',?6,?6)",
        params![
            job.id,
            job.kind.as_str(),
            job.executor.as_str(),
            job.request.to_string(),
            job.requested_by,
            now_ms
        ],
    )?;
    Ok(())
}

/// The job `id`, if this profile holds it.
pub(crate) fn get(connection: &Connection, id: &str) -> rusqlite::Result<Option<AiJob>> {
    connection
        .query_row(
            &format!("SELECT {COLUMNS} FROM ai_job WHERE id=?1"),
            [id],
            job,
        )
        .optional()
}

/// The jobs of `executor` that `me` may claim at `now_ms`, oldest first:
/// queued ones, running ones whose claim lapsed, and running ones `me`
/// claimed (after a restart they run again). Stale ones are left for
/// [`expire_stale`].
pub(crate) fn claimable(
    connection: &Connection,
    executor: Executor,
    me: &str,
    now_ms: i64,
) -> rusqlite::Result<Vec<AiJob>> {
    let mut statement = connection.prepare(&format!(
        "SELECT {COLUMNS} FROM ai_job
         WHERE executor=?1 AND stop=0 AND (state='queued'
           OR (state='running' AND (claimed_by=?2 OR claimed_until<?3)))
         ORDER BY created_at,id"
    ))?;
    let jobs = statement
        .query_map(params![executor.as_str(), me, now_ms], job)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(jobs
        .into_iter()
        .filter(|job| !job.is_stale(now_ms))
        .collect())
}

/// Claims the job `id` for `me` until `now_ms` + [`CLAIM_MS`], when it is
/// still claimable. Returns whether it was.
pub(crate) fn claim(
    connection: &Connection,
    id: &str,
    me: &str,
    now_ms: i64,
) -> rusqlite::Result<bool> {
    let claimed = connection.execute(
        "UPDATE ai_job SET state='running',claimed_by=?2,claimed_until=?3,result=NULL,error=NULL,
           run_id=NULL,version=version+1,updated_at=MAX(updated_at,?4)
         WHERE id=?1 AND stop=0 AND (state='queued' OR (state='running' AND (claimed_by=?2 OR claimed_until<?4)))
           AND created_at>=?4-?5",
        params![id, me, now_ms.saturating_add(CLAIM_MS), now_ms, EXPIRE_MS],
    )?;
    Ok(claimed == 1)
}

/// How an executor ends a job it holds.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Ending {
    /// Answered: `result` for a read (none for a decomposition, whose
    /// answer is the interview's draft).
    Done(Option<Value>),
    Failed(JobError),
    /// What it was for moved on (an interview no longer waiting for it).
    Cancelled,
}

/// Ends the job `id` that `me` holds, cancelled whatever `ending` says when
/// its device stopped it. Returns whether it still held it (a device may
/// have cancelled it meanwhile).
pub(crate) fn finish(
    connection: &Connection,
    id: &str,
    me: &str,
    ending: &Ending,
    run_id: Option<&str>,
    now_ms: i64,
) -> rusqlite::Result<bool> {
    let (state, result, error) = match ending {
        Ending::Done(result) => (
            JobState::Done,
            result.as_ref().map(ToString::to_string),
            None,
        ),
        Ending::Failed(error) => (
            JobState::Failed,
            None,
            Some(serde_json::to_string(error).map_err(|_| invalid("error"))?),
        ),
        Ending::Cancelled => (JobState::Cancelled, None, None),
    };
    let ended = connection.execute(
        "UPDATE ai_job SET state=CASE stop WHEN 1 THEN 'cancelled' ELSE ?3 END,
           result=CASE stop WHEN 1 THEN NULL ELSE ?4 END,
           error=CASE stop WHEN 1 THEN NULL ELSE ?5 END,
           run_id=?6,version=version+1,updated_at=MAX(updated_at,?7)
         WHERE id=?1 AND state='running' AND claimed_by=?2",
        params![id, me, state.as_str(), result, error, run_id, now_ms],
    )?;
    Ok(ended == 1)
}

/// The person stopped the job `id`, while it was open: `stop`, and a queued
/// one is cancelled at once (a running one ends cancelled when its executor
/// sees `stop`). Returns whether it was open.
pub(crate) fn cancel(connection: &Connection, id: &str, now_ms: i64) -> rusqlite::Result<bool> {
    let cancelled = connection.execute(
        "UPDATE ai_job SET stop=1,
           state=CASE state WHEN 'queued' THEN 'cancelled' ELSE state END,
           version=version+1,updated_at=MAX(updated_at,?2)
         WHERE id=?1 AND state IN ('queued','running') AND stop=0",
        params![id, now_ms],
    )?;
    Ok(cancelled == 1)
}

/// Expires the open jobs nobody can finish any more ([`AiJob::is_stale`]).
/// Returns their ids.
pub(crate) fn expire_stale(connection: &Connection, now_ms: i64) -> rusqlite::Result<Vec<String>> {
    let mut statement = connection.prepare(&format!(
        "SELECT {COLUMNS} FROM ai_job WHERE state IN ('queued','running')"
    ))?;
    let stale: Vec<String> = statement
        .query_map([], job)?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter(|job| job.is_stale(now_ms))
        .map(|job| job.id)
        .collect();
    for id in &stale {
        connection.execute(
            "UPDATE ai_job SET state='expired',version=version+1,updated_at=MAX(updated_at,?2)
             WHERE id=?1",
            params![id, now_ms],
        )?;
    }
    Ok(stale)
}

/// Deletes the job `id` (its record goes as a tombstone).
pub(crate) fn delete(connection: &Connection, id: &str) -> rusqlite::Result<()> {
    connection.execute("DELETE FROM ai_job WHERE id=?1", [id])?;
    Ok(())
}

/// Deletes the jobs that finished more than [`KEEP_FINISHED_MS`] before
/// `now_ms`. Returns how many.
pub(crate) fn sweep_finished(connection: &Connection, now_ms: i64) -> rusqlite::Result<usize> {
    connection.execute(
        "DELETE FROM ai_job WHERE state NOT IN ('queued','running') AND updated_at<?1",
        [now_ms.saturating_sub(KEEP_FINISHED_MS)],
    )
}

/// Whether `device` asked for a job that is still open: its sync runs its
/// rounds often until the answer is back.
pub(crate) fn waiting_on(connection: &Connection, device: &str) -> rusqlite::Result<bool> {
    connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM ai_job
           WHERE requested_by=?1 AND state IN ('queued','running') AND stop=0)",
        [device],
        |row| row.get(0),
    )
}

/// The newest decomposition job of the interview `session`, if any.
pub(crate) fn of_session(
    connection: &Connection,
    session: &str,
) -> rusqlite::Result<Option<AiJob>> {
    connection
        .query_row(
            &format!(
                "SELECT {COLUMNS} FROM ai_job
                 WHERE kind='decomposition' AND json_extract(request,'$.session_id')=?1
                 ORDER BY created_at DESC,id DESC LIMIT 1"
            ),
            [session],
            job,
        )
        .optional()
}

#[cfg(test)]
mod tests;
