//! An executor's pass over the AI jobs of its account (PHASE8-PLAN §2.5,
//! DECISIONS D87; B36, B37): the server core's for the executor `server`
//! (`executor.rs`, with the operator's key), a device's with ChatGPT
//! connected for the executor `chatgpt` (`chatgpt::commands::serve`).
//!
//! A pass expires the jobs nobody can finish, deletes the ones finished an
//! hour ago, and runs the jobs its executor may claim, one at a time: it
//! claims one, runs a round so the claim reaches the server (a device's 취소
//! or another executor's claim that got there first wins), and runs it only
//! if the claim is still its own. The job's use-case runs on this store from
//! start to end (prepare, the call outside the store lock, finish;
//! DECISIONS D23); its rows (the run, the spend, the interview's draft) and
//! the job's end go back to the devices with the next round. While it runs,
//! a device's 취소 reaches it within a second of the round that brings it.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ohmydate_app::capture::CaptureKind;

use super::runs::AbortCause;
use super::{jobs, Connected, Manual};
use crate::planner::error::PlannerError;
use crate::storage::ai_jobs::{self, now_ms, AiJob, Ending, Executor, JobKind, JobState};
use crate::storage::Store;
use crate::Core;

type Shared = Arc<Mutex<Store>>;

/// The gated provider a job runs with, built when it starts.
pub(crate) type Connect<'a> = &'a (dyn Fn(&Shared) -> Result<Connected, Manual> + Sync);

/// How often a running job looks whether a device cancelled it.
const LOOK: Duration = Duration::from_secs(1);

/// Runs `work` on the locked store, in a write transaction.
fn write<T>(
    store: &Shared,
    work: impl FnOnce(&rusqlite::Connection) -> rusqlite::Result<T>,
) -> Result<T, String> {
    let store = store.lock().map_err(|_| "store".to_owned())?;
    store
        .planner_write(|unit| {
            work(unit.connection).map_err(|error| {
                ohmydate_app::AppError::from(ohmydate_store::StoreError::from(error))
            })
        })
        .map_err(|error| error.to_string())
}

/// This store's device id: what its claims name.
fn me(store: &Shared) -> Result<String, String> {
    let store = store.lock().map_err(|_| "store".to_owned())?;
    store
        .planner_read(|unit| {
            crate::device_sync::device_name(unit.connection).map_err(|error| {
                ohmydate_app::AppError::from(ohmydate_store::StoreError::from(error))
            })
        })
        .map_err(|error| error.to_string())
}

/// A round now, as 지금 동기화: pushes this store's writes and pulls the
/// others'. Off or waiting, nothing is sent.
async fn round(core: &Core) {
    let _ = crate::device_sync::commands::now(&core.device_sync).await;
}

/// Whether a job of `executor` waits to be claimed here now.
pub(crate) fn claimable(store: &Shared, executor: Executor) -> bool {
    let Ok(store) = store.lock() else {
        return false;
    };
    store
        .planner_read(|unit| {
            let found = crate::device_sync::device_name(unit.connection)
                .and_then(|me| ai_jobs::claimable(unit.connection, executor, &me, now_ms()));
            found.map_err(|error| {
                ohmydate_app::AppError::from(ohmydate_store::StoreError::from(error))
            })
        })
        .is_ok_and(|jobs| !jobs.is_empty())
}

/// One pass over the jobs of `executor`, each run with the provider
/// `connect` builds. Returns how many it ran.
pub(crate) async fn pass(
    core: &Core,
    executor: Executor,
    connect: Connect<'_>,
) -> Result<usize, String> {
    let store = &core.store;
    let me = me(store)?;
    let tidied = write(store, |connection| {
        let now = now_ms();
        Ok(ai_jobs::expire_stale(connection, now)?.len()
            + ai_jobs::sweep_finished(connection, now)?)
    })?;
    if tidied > 0 {
        round(core).await;
    }
    let mut ran = 0;
    let mut tried = std::collections::BTreeSet::new();
    loop {
        let next = write(store, |connection| {
            ai_jobs::claimable(connection, executor, &me, now_ms())
        })?
        .into_iter()
        .find(|job| !tried.contains(&job.id));
        let Some(job) = next else {
            return Ok(ran);
        };
        tried.insert(job.id.clone());
        if !write(store, |connection| {
            ai_jobs::claim(connection, &job.id, &me, now_ms())
        })? {
            continue;
        }
        // The claim goes to the server first: whoever got there first runs
        // it, and a device's 취소 that got there first stops it.
        round(core).await;
        let held = write(store, |connection| ai_jobs::get(connection, &job.id))?;
        let Some(job) = held.filter(|job| {
            job.state == JobState::Running && job.claimed_by.as_deref() == Some(me.as_str())
        }) else {
            continue;
        };
        let (ending, run) = run(core, connect, &job, &me).await;
        write(store, |connection| {
            ai_jobs::finish(connection, &job.id, &me, &ending, run.as_deref(), now_ms())
        })?;
        round(core).await;
        ran += 1;
    }
}

/// Whether the device that asked stopped the job `id` (or it is gone).
fn cancelled(store: &Shared, id: &str) -> bool {
    let Ok(store) = store.lock() else {
        return false;
    };
    store
        .planner_read(|unit| {
            ai_jobs::get(unit.connection, id).map_err(|error| {
                ohmydate_app::AppError::from(ohmydate_store::StoreError::from(error))
            })
        })
        .ok()
        .is_some_and(|job| job.is_none_or(|job| job.stop || job.state == JobState::Cancelled))
}

/// Runs one job held here: its use-case with the provider `connect`
/// builds, stopped when a device cancels it. Returns how it ends and its
/// run.
async fn run(core: &Core, connect: Connect<'_>, job: &AiJob, me: &str) -> (Ending, Option<String>) {
    let key = jobs::marker(&job.id);
    let runs = core.assistant.runs();
    let done = AtomicBool::new(false);
    let work = async {
        let ended = run_kind(core, connect, job, me, &key).await;
        done.store(true, Ordering::Release);
        ended
    };
    let watch = async {
        while !done.load(Ordering::Acquire) {
            tokio::time::sleep(LOOK).await;
            if !done.load(Ordering::Acquire) && cancelled(&core.store, &job.id) {
                runs.cancel_prefixed(&key, AbortCause::UserCancelled);
                return;
            }
        }
    };
    let (ended, ()) = tokio::join!(work, watch);
    ended
}

fn failed(error: &PlannerError) -> Ending {
    Ending::Failed(error.to_job())
}

async fn run_kind(
    core: &Core,
    connect: Connect<'_>,
    job: &AiJob,
    me: &str,
    key: &str,
) -> (Ending, Option<String>) {
    let assistant = &core.assistant;
    let store = &core.store;
    let ticket = assistant.runs().register(key);
    let connected = connect(store);
    match job.kind {
        JobKind::Decomposition => {
            match crate::planner::intake_ai::run_job(assistant, store, ticket, connected, job, me)
                .await
            {
                Ok(ended) => ended,
                Err(error) => (failed(&error), None),
            }
        }
        JobKind::TaskParse | JobKind::CommitmentParse => {
            let kind = if job.kind == JobKind::TaskParse {
                CaptureKind::Tasks
            } else {
                CaptureKind::Commitments
            };
            match crate::planner::capture::run_job(
                assistant,
                store,
                ticket,
                connected,
                kind,
                &job.request,
            )
            .await
            {
                Ok(value) => (Ending::Done(Some(value)), None),
                Err(error) => (failed(&error), None),
            }
        }
        JobKind::NoticeRead => {
            match crate::planner::notice::run_job(assistant, store, ticket, connected, &job.request)
                .await
                .and_then(|read| {
                    serde_json::to_value(read)
                        .map_err(|_| PlannerError::internal("공지 읽기 결과를 보내지 못했습니다."))
                }) {
                Ok(value) => (Ending::Done(Some(value)), None),
                Err(error) => (failed(&error), None),
            }
        }
    }
}
