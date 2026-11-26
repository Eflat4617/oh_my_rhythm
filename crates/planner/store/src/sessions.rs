//! Focus sessions and their reviews (`work_session`,
//! `task_completion_review`). Soft-deleted rows are never read.

use ohmydate_domain::{
    CompletionReview, Id, Instant, ReasonChip, ReviewOutcome, SessionState, WorkSession,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{StoreError, row};

const TABLE: &str = "work_session";
const REVIEW_TABLE: &str = "task_completion_review";
const COLUMNS: &str = "id, task_id, block_id, state, started_at, ended_at, focused_sec, \
                       paused_sec, client_id, version, created_at, updated_at";
const REVIEW_COLUMNS: &str =
    "id, session_id, outcome, reason_chips, note, version, created_at, updated_at";

fn corrupt(table: &'static str, column: &'static str) -> StoreError {
    StoreError::Corrupt { table, column }
}

type RawSession = (
    String,
    String,
    Option<String>,
    String,
    i64,
    Option<i64>,
    i64,
    i64,
    String,
    i64,
    i64,
    i64,
);

fn raw(row: &Row<'_>) -> rusqlite::Result<RawSession> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
        row.get(9)?,
        row.get(10)?,
        row.get(11)?,
    ))
}

fn session(raw: RawSession) -> Result<WorkSession, StoreError> {
    let (
        id,
        task_id,
        block_id,
        state,
        started_at,
        ended_at,
        focused_sec,
        paused_sec,
        client_id,
        version,
        created_at,
        updated_at,
    ) = raw;
    Ok(WorkSession {
        id: row::id(TABLE, "id", &id)?,
        task_id: row::id(TABLE, "task_id", &task_id)?,
        block_id: block_id
            .map(|block_id| row::id(TABLE, "block_id", &block_id))
            .transpose()?,
        state: SessionState::parse(&state).ok_or_else(|| corrupt(TABLE, "state"))?,
        started_at: row::instant(TABLE, "started_at", started_at)?,
        ended_at: row::optional_instant(TABLE, "ended_at", ended_at)?,
        focused_sec,
        paused_sec,
        client_id,
        version: row::version(TABLE, version)?,
        created_at: row::instant(TABLE, "created_at", created_at)?,
        updated_at: row::instant(TABLE, "updated_at", updated_at)?,
    })
}

/// Inserts a session. A second active one fails (the schema keeps one).
pub fn insert(connection: &Connection, session: &WorkSession) -> Result<(), StoreError> {
    connection.execute(
        &format!(
            "INSERT INTO work_session ({COLUMNS}) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)"
        ),
        params![
            session.id.as_str(),
            session.task_id.as_str(),
            session.block_id.as_ref().map(Id::as_str),
            session.state.as_str(),
            session.started_at.epoch_ms(),
            session.ended_at.map(Instant::epoch_ms),
            session.focused_sec,
            session.paused_sec,
            &session.client_id,
            session.version.get(),
            session.created_at.epoch_ms(),
            session.updated_at.epoch_ms(),
        ],
    )?;
    Ok(())
}

/// A live session by id.
pub fn get(connection: &Connection, id: &Id) -> Result<Option<WorkSession>, StoreError> {
    connection
        .query_row(
            &format!("SELECT {COLUMNS} FROM work_session WHERE id = ?1 AND deleted_at IS NULL"),
            [id.as_str()],
            raw,
        )
        .optional()?
        .map(session)
        .transpose()
}

/// Rewrites what an event changes of a session: `state`, `ended_at`, the
/// seconds, `version` and `updated_at`. Its task, block, start and client
/// never change. The caller has checked the version inside the same
/// transaction.
pub fn update(connection: &Connection, session: &WorkSession) -> Result<(), StoreError> {
    let changed = connection.execute(
        "UPDATE work_session
            SET state = ?2, ended_at = ?3, focused_sec = ?4, paused_sec = ?5, version = ?6,
                updated_at = ?7
          WHERE id = ?1 AND deleted_at IS NULL",
        params![
            session.id.as_str(),
            session.state.as_str(),
            session.ended_at.map(Instant::epoch_ms),
            session.focused_sec,
            session.paused_sec,
            session.version.get(),
            session.updated_at.epoch_ms(),
        ],
    )?;
    if changed != 1 {
        return Err(corrupt(TABLE, "id"));
    }
    Ok(())
}

/// The active session, if there is one.
pub fn active(connection: &Connection) -> Result<Option<WorkSession>, StoreError> {
    connection
        .query_row(
            &format!(
                "SELECT {COLUMNS} FROM work_session \
                  WHERE state = 'active' AND deleted_at IS NULL"
            ),
            [],
            raw,
        )
        .optional()?
        .map(session)
        .transpose()
}

/// The blocks the live sessions under way (active or paused) are on, by id,
/// each once.
pub fn open_block_ids(connection: &Connection) -> Result<Vec<Id>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT DISTINCT block_id FROM work_session
          WHERE state IN ('active', 'paused') AND block_id IS NOT NULL AND deleted_at IS NULL
          ORDER BY block_id",
    )?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    rows.map(|result| row::id(TABLE, "block_id", &result?))
        .collect()
}

/// Live sessions, newest id first, of one state or of any, with an id
/// strictly below `before`; at most `limit`.
pub fn list(
    connection: &Connection,
    state: Option<SessionState>,
    before: Option<&Id>,
    limit: u32,
) -> Result<Vec<WorkSession>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM work_session
          WHERE deleted_at IS NULL
            AND (?1 IS NULL OR state = ?1)
            AND (?2 IS NULL OR id < ?2)
          ORDER BY id DESC
          LIMIT ?3"
    ))?;
    let rows = statement.query_map(
        params![
            state.map(SessionState::as_str),
            before.map(Id::as_str),
            limit
        ],
        raw,
    )?;
    rows.map(|result| session(result?)).collect()
}

/// The focused seconds of every live completed session of the task.
pub fn completed_focus_sec(connection: &Connection, task_id: &Id) -> Result<i64, StoreError> {
    Ok(connection.query_row(
        "SELECT coalesce(sum(focused_sec), 0) FROM work_session
          WHERE task_id = ?1 AND state = 'completed' AND deleted_at IS NULL",
        [task_id.as_str()],
        |row| row.get(0),
    )?)
}

/// The reason chips as one compact JSON array of their names.
fn chips_to_text(chips: &[ReasonChip]) -> Result<String, StoreError> {
    serde_json::to_string(&chips.iter().map(|chip| chip.as_str()).collect::<Vec<_>>())
        .map_err(|_| corrupt(REVIEW_TABLE, "reason_chips"))
}

fn chips_from_text(text: &str) -> Result<Vec<ReasonChip>, StoreError> {
    let names: Vec<String> =
        serde_json::from_str(text).map_err(|_| corrupt(REVIEW_TABLE, "reason_chips"))?;
    names
        .iter()
        .map(|name| ReasonChip::parse(name).ok_or_else(|| corrupt(REVIEW_TABLE, "reason_chips")))
        .collect()
}

/// Inserts a review. A second live review of the same session fails (the
/// schema keeps one).
pub fn insert_review(connection: &Connection, review: &CompletionReview) -> Result<(), StoreError> {
    connection.execute(
        &format!(
            "INSERT INTO task_completion_review ({REVIEW_COLUMNS}) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"
        ),
        params![
            review.id.as_str(),
            review.session_id.as_str(),
            review.outcome.as_str(),
            chips_to_text(&review.reason_chips)?,
            review.note.as_deref(),
            review.version.get(),
            review.created_at.epoch_ms(),
            review.updated_at.epoch_ms(),
        ],
    )?;
    Ok(())
}

/// The live review of a session, if it has one.
pub fn review_of(
    connection: &Connection,
    session_id: &Id,
) -> Result<Option<CompletionReview>, StoreError> {
    let found = connection
        .query_row(
            &format!(
                "SELECT {REVIEW_COLUMNS} FROM task_completion_review \
                  WHERE session_id = ?1 AND deleted_at IS NULL"
            ),
            [session_id.as_str()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, i64>(7)?,
                ))
            },
        )
        .optional()?;
    let Some((id, session_id, outcome, chips, note, version, created_at, updated_at)) = found
    else {
        return Ok(None);
    };
    Ok(Some(CompletionReview {
        id: row::id(REVIEW_TABLE, "id", &id)?,
        session_id: row::id(REVIEW_TABLE, "session_id", &session_id)?,
        outcome: ReviewOutcome::parse(&outcome).ok_or_else(|| corrupt(REVIEW_TABLE, "outcome"))?,
        reason_chips: chips_from_text(&chips)?,
        note,
        version: row::version(REVIEW_TABLE, version)?,
        created_at: row::instant(REVIEW_TABLE, "created_at", created_at)?,
        updated_at: row::instant(REVIEW_TABLE, "updated_at", updated_at)?,
    }))
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{
        EstimationFeedback, FeedbackQuality, Project, ProjectKind, Task, TaskPriority, TaskStatus,
        Version,
    };

    use super::*;
    use crate::{Store, feedback, projects, tasks};

    fn id(suffix: u8) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c{suffix:02x}")).unwrap()
    }

    fn at(epoch_ms: i64) -> Instant {
        Instant::from_epoch_ms(epoch_ms).unwrap()
    }

    fn task(suffix: u8) -> Task {
        Task {
            id: id(suffix),
            project_id: id(0xf0),
            title: "t".into(),
            description: None,
            status: TaskStatus::Todo,
            due_at: None,
            due_all_day: false,
            reminder_minutes: None,
            origin: None,
            splittable: false,
            session: None,
            priority: TaskPriority::DEFAULT,
            depends_on: Vec::new(),
            goal: None,
            version: Version::INITIAL,
            created_at: at(1),
            updated_at: at(1),
            deleted_at: None,
        }
    }

    /// Tasks 1 and 2, and block 0x40 of task 1.
    fn store() -> Store {
        let store = Store::open_in_memory().unwrap();
        store
            .write(|transaction| {
                projects::insert(
                    transaction,
                    &Project {
                        id: id(0xf0),
                        title: "Inbox".into(),
                        kind: ProjectKind::Inbox,
                        archived: false,
                        version: Version::INITIAL,
                        created_at: at(1),
                        updated_at: at(1),
                    },
                )?;
                tasks::insert(transaction, &task(1))?;
                tasks::insert(transaction, &task(2))?;
                transaction.execute_batch(
                    "INSERT INTO plan (id, scope, status, availability_version, horizon_start, \
                                       horizon_end, time_zone, created_at, updated_at) \
                     VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c30', '{}', 'draft', 1, 0, \
                             86400000, 'UTC', 1, 1); \
                     INSERT INTO plan_version (id, plan_id, seq, created_by, availability_version, \
                                               created_at, updated_at) \
                     VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c31', \
                             '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c30', 1, 'user', 1, 1, 1); \
                     INSERT INTO schedule_block (id, plan_version_id, task_id, start_at, end_at, \
                                                 locked, status, created_at, updated_at) \
                     VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c40', \
                             '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c31', \
                             '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c01', 3600000, 7200000, 0, \
                             'planned', 1, 1);",
                )?;
                Ok::<_, StoreError>(())
            })
            .unwrap();
        store
    }

    fn sample(suffix: u8, state: SessionState) -> WorkSession {
        let ended = matches!(state, SessionState::Completed | SessionState::Abandoned);
        WorkSession {
            id: id(suffix),
            task_id: id(1),
            block_id: Some(id(0x40)),
            state,
            started_at: at(1_000),
            ended_at: ended.then(|| at(61_000)),
            focused_sec: if ended { 60 } else { 0 },
            paused_sec: 0,
            client_id: "device-1".into(),
            version: Version::INITIAL,
            created_at: at(1_000),
            updated_at: at(1_000),
        }
    }

    fn put(store: &Store, session: &WorkSession) -> Result<(), StoreError> {
        store.write(|transaction| insert(transaction, session))
    }

    #[test]
    fn a_session_round_trips_and_an_event_rewrites_only_what_it_changes() {
        let store = store();
        let started = WorkSession {
            block_id: None,
            ..sample(0x10, SessionState::Active)
        };
        put(&store, &started).unwrap();
        assert_eq!(
            store.read(|c| get(c, &started.id)).unwrap(),
            Some(started.clone())
        );
        assert_eq!(store.read(active).unwrap(), Some(started.clone()));
        assert_eq!(store.read(|c| get(c, &id(0x11))).unwrap(), None);

        let completed = WorkSession {
            state: SessionState::Completed,
            ended_at: Some(at(91_000)),
            focused_sec: 80,
            paused_sec: 10,
            version: Version::INITIAL.next(),
            updated_at: at(91_000),
            // Not written by an update.
            client_id: "other".into(),
            ..started.clone()
        };
        store
            .write(|transaction| update(transaction, &completed))
            .unwrap();
        let stored = store.read(|c| get(c, &started.id)).unwrap().unwrap();
        assert_eq!(
            stored,
            WorkSession {
                client_id: "device-1".into(),
                ..completed.clone()
            }
        );
        assert_eq!(store.read(active).unwrap(), None);
        // An unknown or deleted session is not rewritten.
        let unknown = WorkSession {
            id: id(0x11),
            ..completed
        };
        assert!(
            store
                .write(|transaction| update(transaction, &unknown))
                .is_err()
        );
    }

    #[test]
    fn the_schema_keeps_one_active_session_and_any_number_of_paused_ones() {
        let store = store();
        put(&store, &sample(0x10, SessionState::Active)).unwrap();
        assert!(put(&store, &sample(0x11, SessionState::Active)).is_err());
        put(&store, &sample(0x12, SessionState::Paused)).unwrap();
        put(&store, &sample(0x13, SessionState::Paused)).unwrap();
        put(&store, &sample(0x14, SessionState::Completed)).unwrap();
        // A deleted active session does not count.
        store
            .write(|transaction| -> Result<(), StoreError> {
                transaction.execute(
                    "UPDATE work_session SET deleted_at = 1 WHERE id = ?1",
                    [id(0x10).as_str()],
                )?;
                Ok(())
            })
            .unwrap();
        assert_eq!(store.read(active).unwrap(), None);
        assert_eq!(store.read(|c| get(c, &id(0x10))).unwrap(), None);
        put(&store, &sample(0x11, SessionState::Active)).unwrap();
    }

    // The blocks a focus is still on, for the day's view (DECISIONS D36):
    // active or paused, live, each block once.
    #[test]
    fn the_blocks_of_the_sessions_under_way_are_those_of_active_and_paused_ones() {
        let store = store();
        store
            .write(|transaction| -> Result<(), StoreError> {
                for suffix in ["41", "42", "43"] {
                    transaction.execute(
                        "INSERT INTO schedule_block (id, plan_version_id, task_id, start_at, \
                                                     end_at, locked, status, created_at, updated_at) \
                         VALUES (?1, '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c31', \
                                 '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c01', 3600000, 7200000, 0, \
                                 'planned', 1, 1)",
                        [format!("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c{suffix}")],
                    )?;
                }
                Ok(())
            })
            .unwrap();
        let on = |suffix: u8, state: SessionState, block: Option<u8>| WorkSession {
            block_id: block.map(id),
            ..sample(suffix, state)
        };
        assert_eq!(store.read(open_block_ids).unwrap(), Vec::<Id>::new());
        put(&store, &on(0x10, SessionState::Paused, Some(0x41))).unwrap();
        put(&store, &on(0x11, SessionState::Active, Some(0x40))).unwrap();
        put(&store, &on(0x12, SessionState::Paused, Some(0x40))).unwrap();
        put(&store, &on(0x13, SessionState::Paused, None)).unwrap();
        put(&store, &on(0x14, SessionState::Completed, Some(0x42))).unwrap();
        put(&store, &on(0x15, SessionState::Abandoned, Some(0x42))).unwrap();
        put(&store, &on(0x16, SessionState::Paused, Some(0x43))).unwrap();
        store
            .write(|transaction| -> Result<(), StoreError> {
                transaction.execute(
                    "UPDATE work_session SET deleted_at = 1 WHERE id = ?1",
                    [id(0x16).as_str()],
                )?;
                Ok(())
            })
            .unwrap();
        assert_eq!(store.read(open_block_ids).unwrap(), [id(0x40), id(0x41)]);
    }

    #[test]
    fn the_schema_refuses_impossible_sessions() {
        let store = store();
        let base = sample(0x10, SessionState::Paused);
        for refused in [
            // Ended but not completed, completed but not ended.
            WorkSession {
                ended_at: Some(at(2_000)),
                ..base.clone()
            },
            WorkSession {
                ended_at: None,
                ..sample(0x10, SessionState::Completed)
            },
            // Ended before it started.
            WorkSession {
                ended_at: Some(at(500)),
                ..sample(0x10, SessionState::Completed)
            },
            WorkSession {
                focused_sec: -1,
                ..base.clone()
            },
            WorkSession {
                paused_sec: -1,
                ..base.clone()
            },
            WorkSession {
                client_id: String::new(),
                ..base.clone()
            },
            WorkSession {
                client_id: "x".repeat(201),
                ..base.clone()
            },
            // An unknown task or block.
            WorkSession {
                task_id: id(9),
                ..base.clone()
            },
            WorkSession {
                block_id: Some(id(0x41)),
                ..base.clone()
            },
        ] {
            assert!(put(&store, &refused).is_err(), "{refused:?}");
        }
        put(&store, &base).unwrap();
    }

    #[test]
    fn sessions_list_newest_first_by_state_and_before_an_id() {
        let store = store();
        put(&store, &sample(0x10, SessionState::Completed)).unwrap();
        put(&store, &sample(0x11, SessionState::Paused)).unwrap();
        put(&store, &sample(0x12, SessionState::Completed)).unwrap();
        put(&store, &sample(0x13, SessionState::Active)).unwrap();
        let ids = |state: Option<SessionState>, before: Option<Id>, limit: u32| -> Vec<Id> {
            store
                .read(|c| list(c, state, before.as_ref(), limit))
                .unwrap()
                .into_iter()
                .map(|session| session.id)
                .collect()
        };
        assert_eq!(
            ids(None, None, 10),
            [id(0x13), id(0x12), id(0x11), id(0x10)]
        );
        assert_eq!(ids(None, None, 2), [id(0x13), id(0x12)]);
        assert_eq!(ids(None, Some(id(0x12)), 10), [id(0x11), id(0x10)]);
        assert_eq!(
            ids(Some(SessionState::Completed), None, 10),
            [id(0x12), id(0x10)]
        );
        assert_eq!(
            ids(Some(SessionState::Completed), Some(id(0x12)), 10),
            [id(0x10)]
        );
        assert!(ids(Some(SessionState::Abandoned), None, 10).is_empty());
    }

    #[test]
    fn completed_focus_adds_up_the_completed_sessions_of_one_task() {
        let store = store();
        assert_eq!(store.read(|c| completed_focus_sec(c, &id(1))).unwrap(), 0);
        put(&store, &sample(0x10, SessionState::Completed)).unwrap();
        put(
            &store,
            &WorkSession {
                focused_sec: 30,
                ..sample(0x11, SessionState::Completed)
            },
        )
        .unwrap();
        // Paused and active time does not count yet, nor another task's.
        put(
            &store,
            &WorkSession {
                focused_sec: 1_000,
                ..sample(0x12, SessionState::Paused)
            },
        )
        .unwrap();
        put(
            &store,
            &WorkSession {
                task_id: id(2),
                block_id: None,
                ..sample(0x13, SessionState::Completed)
            },
        )
        .unwrap();
        assert_eq!(store.read(|c| completed_focus_sec(c, &id(1))).unwrap(), 90);
        assert_eq!(store.read(|c| completed_focus_sec(c, &id(2))).unwrap(), 60);
    }

    fn review(suffix: u8, session: u8) -> CompletionReview {
        CompletionReview {
            id: id(suffix),
            session_id: id(session),
            outcome: ReviewOutcome::Blocked,
            reason_chips: vec![ReasonChip::TaskLarger, ReasonChip::FocusLost],
            note: Some("메모".into()),
            version: Version::INITIAL,
            created_at: at(70_000),
            updated_at: at(70_000),
        }
    }

    #[test]
    fn a_session_keeps_one_live_review_with_its_chips_in_order() {
        let store = store();
        put(&store, &sample(0x10, SessionState::Completed)).unwrap();
        assert_eq!(store.read(|c| review_of(c, &id(0x10))).unwrap(), None);
        let first = review(0x20, 0x10);
        store
            .write(|transaction| insert_review(transaction, &first))
            .unwrap();
        assert_eq!(
            store.read(|c| review_of(c, &id(0x10))).unwrap(),
            Some(first.clone())
        );
        let chips: String = store
            .read(|c| {
                c.query_row(
                    "SELECT reason_chips FROM task_completion_review",
                    [],
                    |row| row.get(0),
                )
            })
            .unwrap();
        assert_eq!(chips, r#"["task_larger","focus_lost"]"#);
        assert!(
            store
                .write(|transaction| insert_review(transaction, &review(0x21, 0x10)))
                .is_err(),
            "a second review"
        );
        // A review needs a session, a known outcome and a bounded note.
        for refused in [
            review(0x22, 0x11),
            CompletionReview {
                note: Some("x".repeat(2001)),
                ..review(0x22, 0x10)
            },
        ] {
            assert!(
                store
                    .write(|transaction| insert_review(transaction, &refused))
                    .is_err()
            );
        }
        let no_note = CompletionReview {
            note: None,
            reason_chips: Vec::new(),
            ..review(0x23, 0x12)
        };
        put(&store, &sample(0x12, SessionState::Completed)).unwrap();
        store
            .write(|transaction| insert_review(transaction, &no_note))
            .unwrap();
        assert_eq!(
            store.read(|c| review_of(c, &id(0x12))).unwrap(),
            Some(no_note)
        );
    }

    #[test]
    fn a_review_with_chips_this_build_does_not_know_is_corrupt() {
        let store = store();
        put(&store, &sample(0x10, SessionState::Completed)).unwrap();
        store
            .write(|transaction| insert_review(transaction, &review(0x20, 0x10)))
            .unwrap();
        for chips in [r#"["tired"]"#, r#"[1]"#] {
            store
                .write(|transaction| -> Result<(), StoreError> {
                    transaction.execute(
                        "UPDATE task_completion_review SET reason_chips = ?1",
                        [chips],
                    )?;
                    Ok(())
                })
                .unwrap();
            let error = store.read(|c| review_of(c, &id(0x10))).unwrap_err();
            assert!(
                matches!(
                    error,
                    StoreError::Corrupt {
                        table: "task_completion_review",
                        column: "reason_chips"
                    }
                ),
                "{error:?}"
            );
        }
    }

    #[test]
    fn feedback_round_trips_and_the_schema_refuses_impossible_samples() {
        let store = store();
        let sample = EstimationFeedback {
            id: id(0x50),
            task_id: id(1),
            estimated_p50: 60,
            actual_focus_min: 50,
            quality: FeedbackQuality::Ok,
            excluded: false,
            version: Version::INITIAL,
            created_at: at(70_000),
            updated_at: at(70_000),
        };
        store
            .write(|transaction| feedback::insert(transaction, &sample))
            .unwrap();
        assert_eq!(
            store.read(|c| feedback::get(c, &sample.id)).unwrap(),
            Some(sample.clone())
        );
        assert_eq!(store.read(|c| feedback::get(c, &id(0x51))).unwrap(), None);
        for refused in [
            EstimationFeedback {
                estimated_p50: -1,
                ..sample.clone()
            },
            EstimationFeedback {
                actual_focus_min: -1,
                ..sample.clone()
            },
            EstimationFeedback {
                task_id: id(9),
                ..sample.clone()
            },
        ] {
            let refused = EstimationFeedback {
                id: id(0x52),
                ..refused
            };
            assert!(
                store
                    .write(|transaction| feedback::insert(transaction, &refused))
                    .is_err(),
                "{refused:?}"
            );
        }
    }
}
