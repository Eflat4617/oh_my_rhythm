//! Task rows and their dependency edges.

use ohmydate_domain::{
    DependencyEdge, Id, Instant, ReminderMinutes, SessionWindow, Task, TaskGoal, TaskOrigin,
    TaskOriginKind, TaskPriority, TaskStatus,
};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{PageAfter, StoreError, row};

const COLUMNS: &str = "id, project_id, title, description, status, due_at, due_all_day, \
                       reminder_minutes, origin_kind, origin_ref, splittable, \
                       min_session_min, max_session_min, priority, goal_id, goal_position, \
                       version, created_at, updated_at, deleted_at";

/// A row as SQLite returns it, before its values become domain types.
struct RawTask {
    id: String,
    project_id: String,
    title: String,
    description: Option<String>,
    status: String,
    due_at: Option<i64>,
    due_all_day: bool,
    reminder_minutes: Option<i64>,
    origin_kind: Option<String>,
    origin_ref: Option<String>,
    splittable: bool,
    min_session_min: Option<u16>,
    max_session_min: Option<u16>,
    priority: i64,
    goal_id: Option<String>,
    goal_position: Option<i64>,
    version: i64,
    created_at: i64,
    updated_at: i64,
    deleted_at: Option<i64>,
}

fn raw(row: &Row<'_>) -> rusqlite::Result<RawTask> {
    Ok(RawTask {
        id: row.get(0)?,
        project_id: row.get(1)?,
        title: row.get(2)?,
        description: row.get(3)?,
        status: row.get(4)?,
        due_at: row.get(5)?,
        due_all_day: row.get(6)?,
        reminder_minutes: row.get(7)?,
        origin_kind: row.get(8)?,
        origin_ref: row.get(9)?,
        splittable: row.get(10)?,
        min_session_min: row.get(11)?,
        max_session_min: row.get(12)?,
        priority: row.get(13)?,
        goal_id: row.get(14)?,
        goal_position: row.get(15)?,
        version: row.get(16)?,
        created_at: row.get(17)?,
        updated_at: row.get(18)?,
        deleted_at: row.get(19)?,
    })
}

fn corrupt(column: &'static str) -> StoreError {
    StoreError::Corrupt {
        table: "task",
        column,
    }
}

fn origin(
    kind: Option<String>,
    reference: Option<String>,
) -> Result<Option<TaskOrigin>, StoreError> {
    match (kind, reference) {
        (None, None) => Ok(None),
        (Some(kind), Some(reference)) => Ok(Some(TaskOrigin {
            kind: TaskOriginKind::parse(&kind).ok_or_else(|| corrupt("origin_kind"))?,
            reference: serde_json::from_str(&reference).map_err(|_| corrupt("origin_ref"))?,
        })),
        _ => Err(corrupt("origin_ref")),
    }
}

fn goal(goal_id: Option<String>, position: Option<i64>) -> Result<Option<TaskGoal>, StoreError> {
    match (goal_id, position) {
        (None, None) => Ok(None),
        (Some(goal_id), Some(position)) => Ok(Some(TaskGoal {
            goal_id: row::id("task", "goal_id", &goal_id)?,
            position: u32::try_from(position).map_err(|_| corrupt("goal_position"))?,
        })),
        _ => Err(corrupt("goal_position")),
    }
}

/// The stored form of a reference: a compact JSON array of strings. Every
/// write goes through here, so equal references are equal text and a lookup
/// compares them with `=`.
fn origin_ref(origin: &TaskOrigin) -> Result<String, StoreError> {
    serde_json::to_string(&origin.reference).map_err(|_| corrupt("origin_ref"))
}

fn task(connection: &Connection, raw: RawTask) -> Result<Task, StoreError> {
    let id = row::id("task", "id", &raw.id)?;
    let session = match (raw.min_session_min, raw.max_session_min) {
        (Some(min_minutes), Some(max_minutes)) => Some(SessionWindow {
            min_minutes,
            max_minutes,
        }),
        (None, None) => None,
        _ => return Err(corrupt("min_session_min")),
    };
    let reminder_minutes = raw
        .reminder_minutes
        .map(|value| ReminderMinutes::new(value).ok_or_else(|| corrupt("reminder_minutes")))
        .transpose()?;
    Ok(Task {
        depends_on: depends_on(connection, &id)?,
        id,
        project_id: row::id("task", "project_id", &raw.project_id)?,
        title: raw.title,
        description: raw.description,
        status: TaskStatus::parse(&raw.status).ok_or_else(|| corrupt("status"))?,
        due_at: row::optional_instant("task", "due_at", raw.due_at)?,
        due_all_day: raw.due_all_day,
        reminder_minutes,
        origin: origin(raw.origin_kind, raw.origin_ref)?,
        splittable: raw.splittable,
        session,
        priority: TaskPriority::new(raw.priority).ok_or_else(|| corrupt("priority"))?,
        goal: goal(raw.goal_id, raw.goal_position)?,
        version: row::version("task", raw.version)?,
        created_at: row::instant("task", "created_at", raw.created_at)?,
        updated_at: row::instant("task", "updated_at", raw.updated_at)?,
        deleted_at: row::optional_instant("task", "deleted_at", raw.deleted_at)?,
    })
}

fn tasks(
    connection: &Connection,
    sql: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<Task>, StoreError> {
    let mut statement = connection.prepare_cached(sql)?;
    let rows = statement.query_map(params, raw)?;
    rows.map(|result| task(connection, result?)).collect()
}

fn depends_on(connection: &Connection, task_id: &Id) -> Result<Vec<Id>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT depends_on_task_id FROM task_dependency WHERE task_id = ?1 ORDER BY position",
    )?;
    let rows = statement.query_map([task_id.as_str()], |row| row.get::<_, String>(0))?;
    rows.map(|text| row::id("task_dependency", "depends_on_task_id", &text?))
        .collect()
}

fn write_dependencies(connection: &Connection, task: &Task) -> Result<(), StoreError> {
    connection.execute(
        "DELETE FROM task_dependency WHERE task_id = ?1",
        [task.id.as_str()],
    )?;
    let mut statement = connection.prepare_cached(
        "INSERT INTO task_dependency (task_id, depends_on_task_id, position) VALUES (?1, ?2, ?3)",
    )?;
    for (position, dependency) in task.depends_on.iter().enumerate() {
        let position = i64::try_from(position).map_err(|_| StoreError::Corrupt {
            table: "task_dependency",
            column: "position",
        })?;
        statement.execute((task.id.as_str(), dependency.as_str(), position))?;
    }
    Ok(())
}

/// Inserts a task with its dependency edges.
pub fn insert(connection: &Connection, task: &Task) -> Result<(), StoreError> {
    let origin_ref = task.origin.as_ref().map(origin_ref).transpose()?;
    connection.execute(
        &format!(
            "INSERT INTO task ({COLUMNS}) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, \
                     ?17, ?18, ?19, ?20)"
        ),
        params![
            task.id.as_str(),
            task.project_id.as_str(),
            &task.title,
            task.description.as_deref(),
            task.status.as_str(),
            task.due_at.map(Instant::epoch_ms),
            task.due_all_day,
            task.reminder_minutes.map(ReminderMinutes::get),
            task.origin.as_ref().map(|origin| origin.kind.as_str()),
            origin_ref,
            task.splittable,
            task.session.map(|session| session.min_minutes),
            task.session.map(|session| session.max_minutes),
            task.priority.get(),
            task.goal.as_ref().map(|goal| goal.goal_id.as_str()),
            task.goal.as_ref().map(|goal| goal.position),
            task.version.get(),
            task.created_at.epoch_ms(),
            task.updated_at.epoch_ms(),
            task.deleted_at.map(Instant::epoch_ms),
        ],
    )?;
    write_dependencies(connection, task)
}

/// Rewrites every mutable column and the dependency list of an existing task.
/// The caller has already checked the version inside the same transaction.
pub fn update(connection: &Connection, task: &Task) -> Result<(), StoreError> {
    let origin_ref = task.origin.as_ref().map(origin_ref).transpose()?;
    let changed = connection.execute(
        "UPDATE task
            SET project_id = ?2, title = ?3, description = ?4, status = ?5, due_at = ?6,
                due_all_day = ?7, reminder_minutes = ?8, origin_kind = ?9, origin_ref = ?10,
                splittable = ?11, min_session_min = ?12, max_session_min = ?13, priority = ?14,
                goal_id = ?15, goal_position = ?16, version = ?17, updated_at = ?18,
                deleted_at = ?19
          WHERE id = ?1",
        params![
            task.id.as_str(),
            task.project_id.as_str(),
            &task.title,
            task.description.as_deref(),
            task.status.as_str(),
            task.due_at.map(Instant::epoch_ms),
            task.due_all_day,
            task.reminder_minutes.map(ReminderMinutes::get),
            task.origin.as_ref().map(|origin| origin.kind.as_str()),
            origin_ref,
            task.splittable,
            task.session.map(|session| session.min_minutes),
            task.session.map(|session| session.max_minutes),
            task.priority.get(),
            task.goal.as_ref().map(|goal| goal.goal_id.as_str()),
            task.goal.as_ref().map(|goal| goal.position),
            task.version.get(),
            task.updated_at.epoch_ms(),
            task.deleted_at.map(Instant::epoch_ms),
        ],
    )?;
    if changed != 1 {
        return Err(corrupt("id"));
    }
    write_dependencies(connection, task)
}

/// A task by id, including soft-deleted ones (`deleted_at` is set on those).
pub fn get(connection: &Connection, id: &Id) -> Result<Option<Task>, StoreError> {
    connection
        .query_row(
            &format!("SELECT {COLUMNS} FROM task WHERE id = ?1"),
            [id.as_str()],
            raw,
        )
        .optional()?
        .map(|raw| task(connection, raw))
        .transpose()
}

/// Which live tasks a listing returns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaskFilter {
    pub project_id: Option<Id>,
    pub status: Option<TaskStatus>,
}

/// Live tasks in `(created_at, id)` order, starting after `after`.
pub fn list(
    connection: &Connection,
    filter: &TaskFilter,
    after: Option<&PageAfter>,
    limit: u32,
) -> Result<Vec<Task>, StoreError> {
    let (after_ms, after_id) = match after {
        Some(after) => (after.created_at.epoch_ms(), after.id.as_str()),
        None => (-1, ""),
    };
    tasks(
        connection,
        &format!(
            "SELECT {COLUMNS} FROM task
              WHERE deleted_at IS NULL
                AND (?1 IS NULL OR project_id = ?1)
                AND (?2 IS NULL OR status = ?2)
                AND (created_at, id) > (?3, ?4)
              ORDER BY created_at, id
              LIMIT ?5"
        ),
        (
            filter.project_id.as_ref().map(Id::as_str),
            filter.status.map(TaskStatus::as_str),
            after_ms,
            after_id,
            limit,
        ),
    )
}

/// Live tasks whose due falls in `[start, end)`, in `(due_at, created_at, id)`
/// order. A timed due falls at its instant; an all-day due at the last
/// moment of its day, just before its `due_at` (the start of the next day).
/// So with day boundaries as `start` and `end`, a task is listed for the
/// local day its due is on.
pub fn due_within(
    connection: &Connection,
    start: Instant,
    end: Instant,
) -> Result<Vec<Task>, StoreError> {
    tasks(
        connection,
        &format!(
            "SELECT {COLUMNS} FROM task
              WHERE deleted_at IS NULL
                AND due_at >= ?1 AND due_at <= ?2
                AND ((due_all_day = 0 AND due_at < ?2) OR (due_all_day = 1 AND due_at > ?1))
              ORDER BY due_at, created_at, id"
        ),
        (start.epoch_ms(), end.epoch_ms()),
    )
}

/// Live tasks that are not done, in `(created_at, id)` order. With
/// `due_before`, only those whose due falls before it, a due placed as
/// [`due_within`] places it; tasks without a due are then left out.
pub fn open(connection: &Connection, due_before: Option<Instant>) -> Result<Vec<Task>, StoreError> {
    tasks(
        connection,
        &format!(
            "SELECT {COLUMNS} FROM task
              WHERE deleted_at IS NULL AND status <> 'done'
                AND (?1 IS NULL
                     OR due_at < ?1
                     OR (due_all_day = 1 AND due_at = ?1))
              ORDER BY created_at, id"
        ),
        [due_before.map(Instant::epoch_ms)],
    )
}

/// Live tasks made from `origin`, in `(created_at, id)` order.
pub fn with_origin(connection: &Connection, origin: &TaskOrigin) -> Result<Vec<Task>, StoreError> {
    tasks(
        connection,
        &format!(
            "SELECT {COLUMNS} FROM task
              WHERE deleted_at IS NULL AND origin_kind = ?1 AND origin_ref = ?2
              ORDER BY created_at, id"
        ),
        (origin.kind.as_str(), origin_ref(origin)?),
    )
}

/// Every dependency edge whose dependent task is live, in a stable order
/// (dependent task by creation, then list position). Input of the cycle check.
pub fn live_edges(connection: &Connection) -> Result<Vec<DependencyEdge>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT d.task_id, d.depends_on_task_id
           FROM task_dependency AS d
           JOIN task AS t ON t.id = d.task_id
          WHERE t.deleted_at IS NULL
          ORDER BY t.created_at, t.id, d.position",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    rows.map(|result| {
        let (task_id, depends_on_task_id) = result?;
        Ok(DependencyEdge {
            task_id: row::id("task_dependency", "task_id", &task_id)?,
            depends_on_task_id: row::id(
                "task_dependency",
                "depends_on_task_id",
                &depends_on_task_id,
            )?,
        })
    })
    .collect()
}

/// Ids of the live tasks that list `id` as a dependency, oldest first.
pub fn dependents_of(connection: &Connection, id: &Id) -> Result<Vec<Id>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT d.task_id
           FROM task_dependency AS d
           JOIN task AS t ON t.id = d.task_id
          WHERE d.depends_on_task_id = ?1 AND t.deleted_at IS NULL
          ORDER BY t.created_at, t.id",
    )?;
    let rows = statement.query_map([id.as_str()], |row| row.get::<_, String>(0))?;
    rows.map(|text| row::id("task_dependency", "task_id", &text?))
        .collect()
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{Instant, Project, ProjectKind, Version};

    use super::*;
    use crate::{Store, projects};

    fn id(suffix: u8) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c{suffix:02x}")).unwrap()
    }

    fn at(epoch_ms: i64) -> Instant {
        Instant::from_epoch_ms(epoch_ms).unwrap()
    }

    fn sample(suffix: u8, created_ms: i64) -> Task {
        Task {
            id: id(suffix),
            project_id: id(0xf0),
            title: format!("task {suffix}"),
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
            created_at: at(created_ms),
            updated_at: at(created_ms),
            deleted_at: None,
        }
    }

    fn store_with_project() -> Store {
        let store = Store::open_in_memory().unwrap();
        for (suffix, kind) in [(0xf0, ProjectKind::Inbox), (0xf1, ProjectKind::Normal)] {
            let project = Project {
                id: id(suffix),
                title: "p".into(),
                kind,
                archived: false,
                version: Version::INITIAL,
                created_at: at(1),
                updated_at: at(1),
            };
            store
                .write(|transaction| projects::insert(transaction, &project))
                .unwrap();
        }
        store
    }

    #[test]
    fn a_task_with_every_field_round_trips() {
        let store = store_with_project();
        let first = sample(1, 10);
        let full = Task {
            description: Some("본문".into()),
            status: TaskStatus::InProgress,
            due_at: Some(at(1_800_000_000_000)),
            splittable: true,
            session: Some(SessionWindow {
                min_minutes: 30,
                max_minutes: 90,
            }),
            priority: TaskPriority::new(4).unwrap(),
            depends_on: vec![first.id.clone()],
            ..sample(2, 20)
        };
        store
            .write(|transaction| {
                insert(transaction, &first)?;
                insert(transaction, &full)
            })
            .unwrap();
        assert_eq!(store.read(|c| get(c, &full.id)).unwrap(), Some(full));
        assert_eq!(store.read(|c| get(c, &id(9))).unwrap(), None);
    }

    fn notice(parts: [&str; 2]) -> TaskOrigin {
        TaskOrigin {
            kind: TaskOriginKind::Notice,
            reference: parts.iter().map(|&part| part.to_owned()).collect(),
        }
    }

    fn reminder(minutes: i64) -> Option<ReminderMinutes> {
        ReminderMinutes::new(minutes)
    }

    fn insert_all(store: &Store, rows: &[Task]) {
        store
            .write(|transaction| rows.iter().try_for_each(|t| insert(transaction, t)))
            .unwrap();
    }

    fn titles(tasks: Vec<Task>) -> Vec<String> {
        tasks.into_iter().map(|task| task.title).collect()
    }

    #[test]
    fn the_calendar_fields_round_trip_and_update() {
        let store = store_with_project();
        let all_day = Task {
            due_at: Some(at(1_800_000_000_000)),
            due_all_day: true,
            reminder_minutes: reminder(1440),
            origin: Some(TaskOrigin {
                kind: TaskOriginKind::Cybercampus,
                reference: vec!["2026-2-CSE1001-01".into(), "과제".into(), "77".into()],
            }),
            ..sample(1, 10)
        };
        let timed = Task {
            due_at: Some(at(1_800_000_000_000)),
            reminder_minutes: reminder(10),
            origin: Some(notice(["board \"quoted\"", "ext/1"])),
            ..sample(2, 20)
        };
        insert_all(&store, &[all_day.clone(), timed.clone()]);
        assert_eq!(
            store.read(|c| get(c, &all_day.id)).unwrap(),
            Some(all_day.clone())
        );
        assert_eq!(store.read(|c| get(c, &timed.id)).unwrap(), Some(timed));

        let cleared = Task {
            due_all_day: false,
            reminder_minutes: None,
            origin: None,
            version: all_day.version.next(),
            ..all_day
        };
        store
            .write(|transaction| update(transaction, &cleared))
            .unwrap();
        assert_eq!(store.read(|c| get(c, &cleared.id)).unwrap(), Some(cleared));
    }

    #[test]
    fn the_schema_refuses_calendar_fields_that_break_their_rules() {
        let store = store_with_project();
        let due = Some(at(1_800_000_000_000));
        for (label, broken) in [
            (
                "all-day without a due",
                Task {
                    due_all_day: true,
                    ..sample(1, 10)
                },
            ),
            (
                "reminder without a due",
                Task {
                    reminder_minutes: reminder(10),
                    ..sample(2, 10)
                },
            ),
            (
                "all-day reminder 10 minutes before",
                Task {
                    due_at: due,
                    due_all_day: true,
                    reminder_minutes: reminder(10),
                    ..sample(3, 10)
                },
            ),
        ] {
            assert!(
                store
                    .write(|transaction| insert(transaction, &broken))
                    .is_err(),
                "{label}"
            );
            assert_eq!(store.read(|c| get(c, &broken.id)).unwrap(), None, "{label}");
        }

        insert_all(&store, &[sample(4, 10)]);
        for (label, sql) in [
            (
                "unknown reminder",
                "UPDATE task SET due_at = 1, reminder_minutes = 15",
            ),
            (
                "kind without a reference",
                "UPDATE task SET origin_kind = 'notice'",
            ),
            (
                "reference without a kind",
                "UPDATE task SET origin_ref = '[\"a\",\"b\"]'",
            ),
            (
                "unknown kind",
                "UPDATE task SET origin_kind = 'document', origin_ref = '[\"a\",\"b\"]'",
            ),
            (
                "reference that is not an array",
                "UPDATE task SET origin_kind = 'notice', origin_ref = '{\"a\":1}'",
            ),
            (
                "reference that is not JSON",
                "UPDATE task SET origin_kind = 'notice', origin_ref = 'a,b'",
            ),
            (
                "all-day flag out of range",
                "UPDATE task SET due_at = 1, due_all_day = 2",
            ),
        ] {
            let result =
                store.write(|transaction| transaction.execute(sql, []).map_err(StoreError::from));
            assert!(result.is_err(), "{label}");
        }
        let untouched = store.read(|c| get(c, &id(4))).unwrap().unwrap();
        assert_eq!(untouched, sample(4, 10));
    }

    #[test]
    fn stored_calendar_values_that_do_not_convert_are_reported_as_corrupt() {
        let store = store_with_project();
        insert_all(&store, &[sample(1, 10)]);
        // An array the schema accepts but that is not a list of strings.
        store
            .write(|transaction| {
                transaction
                    .execute(
                        "UPDATE task SET origin_kind = 'notice', origin_ref = '[1, 2]'",
                        [],
                    )
                    .map_err(StoreError::from)
            })
            .unwrap();
        assert!(matches!(
            store.read(|c| get(c, &id(1))),
            Err(StoreError::Corrupt {
                table: "task",
                column: "origin_ref"
            })
        ));
    }

    #[test]
    fn a_due_is_listed_on_the_day_it_falls_on() {
        let store = store_with_project();
        // The day under test is [1000, 2000).
        let (start, end) = (at(1_000), at(2_000));
        let timed = |suffix: u8, due_ms: i64| Task {
            due_at: Some(at(due_ms)),
            title: format!("timed {due_ms}"),
            ..sample(suffix, i64::from(suffix))
        };
        let all_day = |suffix: u8, due_ms: i64| Task {
            due_at: Some(at(due_ms)),
            due_all_day: true,
            title: format!("all-day {due_ms}"),
            ..sample(suffix, i64::from(suffix))
        };
        insert_all(
            &store,
            &[
                timed(1, 999),
                timed(2, 1_000),
                timed(3, 1_999),
                timed(4, 2_000),
                // An all-day due at the start of the day is the day before's.
                all_day(5, 1_000),
                all_day(6, 1_500),
                // The start of the next day: an all-day due of this day.
                all_day(7, 2_000),
                all_day(8, 2_001),
                Task {
                    deleted_at: Some(at(5)),
                    ..timed(9, 1_500)
                },
                sample(10, 10),
            ],
        );
        let listed = store.read(|c| due_within(c, start, end)).unwrap();
        assert_eq!(
            titles(listed),
            ["timed 1000", "all-day 1500", "timed 1999", "all-day 2000"]
        );
        assert!(store.read(|c| due_within(c, end, end)).unwrap().is_empty());
    }

    #[test]
    fn open_tasks_leave_out_done_and_deleted_ones_and_can_stop_at_a_moment() {
        let store = store_with_project();
        insert_all(
            &store,
            &[
                Task {
                    title: "undated".into(),
                    ..sample(1, 10)
                },
                Task {
                    title: "timed early".into(),
                    due_at: Some(at(1_999)),
                    status: TaskStatus::InProgress,
                    ..sample(2, 20)
                },
                Task {
                    title: "timed at the bound".into(),
                    due_at: Some(at(2_000)),
                    ..sample(3, 30)
                },
                Task {
                    title: "all-day ending at the bound".into(),
                    due_at: Some(at(2_000)),
                    due_all_day: true,
                    ..sample(4, 40)
                },
                Task {
                    title: "done".into(),
                    due_at: Some(at(1_000)),
                    status: TaskStatus::Done,
                    ..sample(5, 50)
                },
                Task {
                    title: "deleted".into(),
                    due_at: Some(at(1_000)),
                    deleted_at: Some(at(60)),
                    ..sample(6, 60)
                },
            ],
        );
        assert_eq!(
            titles(store.read(|c| open(c, None)).unwrap()),
            [
                "undated",
                "timed early",
                "timed at the bound",
                "all-day ending at the bound"
            ]
        );
        assert_eq!(
            titles(store.read(|c| open(c, Some(at(2_000)))).unwrap()),
            ["timed early", "all-day ending at the bound"]
        );
        assert!(store.read(|c| open(c, Some(at(0)))).unwrap().is_empty());
    }

    #[test]
    fn tasks_are_found_by_the_exact_origin_they_were_made_from() {
        let store = store_with_project();
        let origin = notice(["sogang", "100"]);
        insert_all(
            &store,
            &[
                Task {
                    origin: Some(origin.clone()),
                    ..sample(1, 10)
                },
                Task {
                    origin: Some(notice(["sogang", "1000"])),
                    ..sample(2, 20)
                },
                Task {
                    origin: Some(origin.clone()),
                    deleted_at: Some(at(40)),
                    ..sample(3, 30)
                },
                Task {
                    origin: Some(TaskOrigin {
                        kind: TaskOriginKind::Cybercampus,
                        reference: vec!["sogang".into(), "100".into(), "x".into()],
                    }),
                    ..sample(4, 40)
                },
                Task {
                    origin: Some(origin.clone()),
                    ..sample(5, 50)
                },
            ],
        );
        let found = store.read(|c| with_origin(c, &origin)).unwrap();
        assert_eq!(
            found.iter().map(|task| task.id.clone()).collect::<Vec<_>>(),
            [id(1), id(5)]
        );
        assert!(
            store
                .read(|c| with_origin(c, &notice(["sogang", "999"])))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn rows_that_break_the_schema_rules_are_refused() {
        let store = store_with_project();
        let unknown_project = Task {
            project_id: id(0xee),
            ..sample(1, 10)
        };
        assert!(
            store
                .write(|transaction| insert(transaction, &unknown_project))
                .is_err()
        );

        let unknown_dependency = Task {
            depends_on: vec![id(0x77)],
            ..sample(2, 10)
        };
        assert!(
            store
                .write(|transaction| insert(transaction, &unknown_dependency))
                .is_err()
        );
        assert_eq!(
            store.read(|c| get(c, &id(2))).unwrap(),
            None,
            "the insert must roll back"
        );

        let self_dependency = Task {
            depends_on: vec![id(3)],
            ..sample(3, 10)
        };
        assert!(
            store
                .write(|transaction| insert(transaction, &self_dependency))
                .is_err()
        );

        let missing = sample(4, 10);
        assert!(matches!(
            store.write(|transaction| update(transaction, &missing)),
            Err(StoreError::Corrupt {
                table: "task",
                column: "id"
            })
        ));
    }

    #[test]
    fn update_rewrites_columns_and_keeps_dependency_order() {
        let store = store_with_project();
        let (a, b, c) = (sample(1, 10), sample(2, 20), sample(3, 30));
        store
            .write(|transaction| {
                [&a, &b, &c]
                    .into_iter()
                    .try_for_each(|t| insert(transaction, t))
            })
            .unwrap();
        let changed = Task {
            title: "renamed".into(),
            project_id: id(0xf1),
            depends_on: vec![b.id.clone(), a.id.clone()],
            version: c.version.next(),
            updated_at: at(40),
            ..c
        };
        store
            .write(|transaction| update(transaction, &changed))
            .unwrap();
        let stored = store
            .read(|connection| get(connection, &changed.id))
            .unwrap()
            .unwrap();
        assert_eq!(stored, changed);
        assert_eq!(stored.depends_on, vec![b.id.clone(), a.id.clone()]);
        assert_eq!(
            store
                .read(|connection| dependents_of(connection, &a.id))
                .unwrap(),
            vec![id(3)]
        );
    }

    #[test]
    fn listing_filters_pages_and_hides_deleted_tasks() {
        let store = store_with_project();
        let done = Task {
            status: TaskStatus::Done,
            ..sample(2, 20)
        };
        let other_project = Task {
            project_id: id(0xf1),
            ..sample(3, 30)
        };
        let deleted = Task {
            deleted_at: Some(at(50)),
            ..sample(4, 40)
        };
        let rows = [sample(1, 10), done, other_project, deleted];
        store
            .write(|transaction| rows.iter().try_for_each(|t| insert(transaction, t)))
            .unwrap();

        let titles = |filter: &TaskFilter, after: Option<&PageAfter>, limit| -> Vec<String> {
            store
                .read(|connection| list(connection, filter, after, limit))
                .unwrap()
                .into_iter()
                .map(|task| task.title)
                .collect()
        };
        let all = TaskFilter::default();
        assert_eq!(titles(&all, None, 10), ["task 1", "task 2", "task 3"]);
        assert_eq!(titles(&all, None, 2), ["task 1", "task 2"]);
        let after = PageAfter {
            created_at: at(20),
            id: id(2),
        };
        assert_eq!(titles(&all, Some(&after), 10), ["task 3"]);
        let done_only = TaskFilter {
            status: Some(TaskStatus::Done),
            ..TaskFilter::default()
        };
        assert_eq!(titles(&done_only, None, 10), ["task 2"]);
        let in_project = TaskFilter {
            project_id: Some(id(0xf1)),
            ..TaskFilter::default()
        };
        assert_eq!(titles(&in_project, None, 10), ["task 3"]);
        let nothing = TaskFilter {
            project_id: Some(id(0xee)),
            ..TaskFilter::default()
        };
        assert!(titles(&nothing, None, 10).is_empty());
    }

    #[test]
    fn live_edges_skip_dependents_that_are_deleted() {
        let store = store_with_project();
        let a = sample(1, 10);
        let b = Task {
            depends_on: vec![a.id.clone()],
            ..sample(2, 20)
        };
        let gone = Task {
            depends_on: vec![a.id.clone()],
            deleted_at: Some(at(40)),
            ..sample(3, 30)
        };
        store
            .write(|transaction| {
                [&a, &b, &gone]
                    .into_iter()
                    .try_for_each(|t| insert(transaction, t))
            })
            .unwrap();
        let edges = store.read(live_edges).unwrap();
        assert_eq!(
            edges,
            vec![DependencyEdge {
                task_id: id(2),
                depends_on_task_id: id(1)
            }]
        );
        assert_eq!(
            store
                .read(|connection| dependents_of(connection, &a.id))
                .unwrap(),
            vec![id(2)]
        );
    }
}
