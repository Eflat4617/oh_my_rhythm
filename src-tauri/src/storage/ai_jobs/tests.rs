//! Migration 057 and the life of an AI job (B36).
use rusqlite::Connection;
use serde_json::json;

use super::*;
use crate::storage::{
    temp_store, Store, SCHEMA_VERSION, UNDO_AI_JOBS, UNDO_PROVIDER, UNDO_SERVER_FEED,
};

const JOB: &str = "0190d5c3-7a3b-7cde-8f00-00000000a1b0";
const PHONE: &str = "0190d5c3-7a3b-7cde-8f00-0000000000d1";
const CORE: &str = "0190d5c3-7a3b-7cde-8f00-0000000000c0";
const OTHER: &str = "0190d5c3-7a3b-7cde-8f00-0000000000c1";
const T0: i64 = 1_794_571_200_000;

fn on<T>(store: &Store, work: impl FnOnce(&Connection) -> T) -> T {
    work(&store.connection)
}

fn queued(connection: &Connection, at: i64) {
    insert(
        connection,
        &NewJob {
            id: JOB,
            kind: JobKind::TaskParse,
            executor: Executor::Server,
            request: &json!({ "text": "보고서 내기", "time_zone": "Asia/Seoul" }),
            requested_by: PHONE,
        },
        at,
    )
    .unwrap();
}

fn job(connection: &Connection) -> AiJob {
    get(connection, JOB).unwrap().unwrap()
}

#[test]
fn a_schema_fifty_seven_profile_upgrades_to_an_empty_job_table() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("rhythm.sqlite3");
    let store = Store::open(&path).unwrap();
    let mut settings = store.settings().unwrap();
    settings.theme = "dark".into();
    store.save(&settings).unwrap();
    store
        .connection
        .execute_batch(&format!(
            "{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}PRAGMA user_version=57;"
        ))
        .unwrap();
    drop(store);
    let store = Store::open(&path).unwrap();
    assert_eq!(store.info().unwrap().schema_version, SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION, 60);
    assert_eq!(store.settings().unwrap().theme, "dark");
    let count: i64 = on(&store, |connection| {
        connection
            .query_row("SELECT count(*) FROM ai_job", [], |row| row.get(0))
            .unwrap()
    });
    assert_eq!(count, 0);
}

#[test]
fn a_job_is_claimed_once_and_ends_with_its_answer() {
    let (_directory, store) = temp_store();
    on(&store, |connection| {
        queued(connection, T0);
        let asked = job(connection);
        assert_eq!(
            (asked.state, asked.version, asked.stop),
            (JobState::Queued, 1, false)
        );
        assert!(waiting_on(connection, PHONE).unwrap());
        assert_eq!(
            claimable(connection, Executor::Server, CORE, T0 + 1)
                .unwrap()
                .len(),
            1
        );
        assert!(claim(connection, JOB, CORE, T0 + 1).unwrap());
        // Another executor does not take a claim that holds.
        assert!(claimable(connection, Executor::Server, OTHER, T0 + 2)
            .unwrap()
            .is_empty());
        assert!(!claim(connection, JOB, OTHER, T0 + 2).unwrap());
        let held = job(connection);
        assert_eq!(held.state, JobState::Running);
        assert_eq!(held.claimed_by.as_deref(), Some(CORE));
        assert_eq!(held.claimed_until, Some(T0 + 1 + CLAIM_MS));
        let answer = json!({ "drafts": [], "leftover": "" });
        assert!(!finish(connection, JOB, OTHER, &Ending::Done(None), None, T0 + 3).unwrap());
        assert!(finish(
            connection,
            JOB,
            CORE,
            &Ending::Done(Some(answer.clone())),
            Some("0190d5c3-7a3b-7cde-8f00-0000000000ee"),
            T0 + 3
        )
        .unwrap());
        let done = job(connection);
        assert_eq!(
            (done.state, done.result, done.version),
            (JobState::Done, Some(answer), 3)
        );
        assert!(!waiting_on(connection, PHONE).unwrap());
        // A finished job is not cancelled.
        assert!(!cancel(connection, JOB, T0 + 4).unwrap());
        // Its sweep waits an hour.
        assert_eq!(sweep_finished(connection, T0 + 4).unwrap(), 0);
        assert_eq!(
            sweep_finished(connection, T0 + 4 + KEEP_FINISHED_MS).unwrap(),
            1
        );
        assert!(get(connection, JOB).unwrap().is_none());
    });
}

#[test]
fn a_lapsed_claim_or_a_restart_claims_again_and_old_jobs_expire() {
    let (_directory, store) = temp_store();
    on(&store, |connection| {
        queued(connection, T0);
        assert!(claim(connection, JOB, CORE, T0).unwrap());
        // The executor that started again finds its own running job.
        assert_eq!(
            claimable(connection, Executor::Server, CORE, T0 + 1)
                .unwrap()
                .len(),
            1
        );
        // Once the claim lapsed, another executor may take it.
        let lapsed = T0 + CLAIM_MS + 1;
        assert!(claim(connection, JOB, OTHER, lapsed).unwrap());
        assert_eq!(job(connection).claimed_by.as_deref(), Some(OTHER));
        // Nobody finished it in time: it expires, and nobody claims it.
        let late = T0 + EXPIRE_MS + CLAIM_MS + 2;
        assert!(claimable(connection, Executor::Server, CORE, late)
            .unwrap()
            .is_empty());
        assert!(!claim(connection, JOB, CORE, late).unwrap());
        assert_eq!(expire_stale(connection, late).unwrap(), [JOB.to_owned()]);
        assert_eq!(job(connection).state, JobState::Expired);
        assert!(expire_stale(connection, late).unwrap().is_empty());
    });
    let (_directory, store) = temp_store();
    on(&store, |connection| {
        queued(connection, T0);
        // A queued job nobody took in ten minutes expires too.
        assert!(expire_stale(connection, T0 + EXPIRE_MS).unwrap().is_empty());
        assert_eq!(
            expire_stale(connection, T0 + EXPIRE_MS + 1).unwrap().len(),
            1
        );
    });
}

#[test]
fn a_stop_ends_a_queued_job_at_once_and_a_running_one_when_its_executor_finishes() {
    let (_directory, store) = temp_store();
    on(&store, |connection| {
        queued(connection, T0);
        assert!(cancel(connection, JOB, T0 + 1).unwrap());
        let stopped = job(connection);
        assert_eq!((stopped.state, stopped.stop), (JobState::Cancelled, true));
        assert!(!claim(connection, JOB, CORE, T0 + 2).unwrap());
        assert!(!waiting_on(connection, PHONE).unwrap());
    });
    let (_directory, store) = temp_store();
    on(&store, |connection| {
        queued(connection, T0);
        assert!(claim(connection, JOB, CORE, T0 + 1).unwrap());
        // The device stops it while the executor holds it (or a merge kept
        // the device's stop beside the executor's claim).
        assert!(cancel(connection, JOB, T0 + 2).unwrap());
        let stopped = job(connection);
        assert_eq!((stopped.state, stopped.stop), (JobState::Running, true));
        assert!(!cancel(connection, JOB, T0 + 3).unwrap(), "once");
        assert!(claimable(connection, Executor::Server, CORE, T0 + 3)
            .unwrap()
            .is_empty());
        assert!(!waiting_on(connection, PHONE).unwrap());
        // Whatever the executor's call came to, the job ends cancelled.
        assert!(finish(
            connection,
            JOB,
            CORE,
            &Ending::Done(Some(json!({ "drafts": [] }))),
            None,
            T0 + 4
        )
        .unwrap());
        let ended = job(connection);
        assert_eq!((ended.state, ended.result), (JobState::Cancelled, None));
    });
}

#[test]
fn the_schema_refuses_a_state_without_the_fields_it_needs() {
    let (_directory, store) = temp_store();
    on(&store, |connection| {
        queued(connection, T0);
        for update in [
            "UPDATE ai_job SET state='running'",
            "UPDATE ai_job SET state='failed'",
            "UPDATE ai_job SET claimed_by='x'",
            "UPDATE ai_job SET kind='chat'",
            "UPDATE ai_job SET request='[]'",
            "UPDATE ai_job SET stop=2",
        ] {
            assert!(connection.execute(update, []).is_err(), "{update}");
        }
        assert!(claim(connection, JOB, CORE, T0).unwrap());
        assert!(connection
            .execute("UPDATE ai_job SET state='done',error='{}'", [])
            .is_err());
        assert!(connection
            .execute("UPDATE ai_job SET state='queued'", [])
            .is_err());
        let failed = JobError {
            code: "llm_unavailable".into(),
            message: "AI가 메모를 읽지 못했습니다.".into(),
        };
        assert!(finish(
            connection,
            JOB,
            CORE,
            &Ending::Failed(failed.clone()),
            None,
            T0 + 1
        )
        .unwrap());
        assert_eq!(job(connection).error, Some(failed));
    });
}

#[test]
fn a_job_its_executor_finds_moved_on_ends_cancelled() {
    let (_directory, store) = temp_store();
    on(&store, |connection| {
        queued(connection, T0);
        assert!(claim(connection, JOB, CORE, T0 + 1).unwrap());
        assert!(finish(connection, JOB, CORE, &Ending::Cancelled, None, T0 + 2).unwrap());
        let ended = job(connection);
        assert_eq!((ended.state, ended.stop), (JobState::Cancelled, false));
        // Once ended, the executor holds it no more.
        assert!(!finish(connection, JOB, CORE, &Ending::Done(None), None, T0 + 3).unwrap());
    });
}
