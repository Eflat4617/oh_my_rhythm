//! Goal rows, and the tasks an approved intake placed in them.

use ohmydate_domain::{CalendarDate, Goal, GoalStatus, Id, Instant};
use rusqlite::{Connection, OptionalExtension, Row};

use crate::{StoreError, row};

const COLUMNS: &str = "id, title, target_date, status, exam_commitment_id, version, created_at, updated_at, deleted_at";

fn corrupt(column: &'static str) -> StoreError {
    StoreError::Corrupt {
        table: "goal",
        column,
    }
}

type RawGoal = (
    String,
    String,
    Option<String>,
    String,
    Option<String>,
    i64,
    i64,
    i64,
    Option<i64>,
);

fn raw(row: &Row<'_>) -> rusqlite::Result<RawGoal> {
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
    ))
}

fn goal(raw: RawGoal) -> Result<Goal, StoreError> {
    let (id, title, target_date, status, exam, version, created_at, updated_at, deleted_at) = raw;
    Ok(Goal {
        id: row::id("goal", "id", &id)?,
        title,
        target_date: target_date
            .map(|text| CalendarDate::parse(&text).ok_or_else(|| corrupt("target_date")))
            .transpose()?,
        status: GoalStatus::parse(&status).ok_or_else(|| corrupt("status"))?,
        exam_commitment_id: exam
            .map(|text| row::id("goal", "exam_commitment_id", &text))
            .transpose()?,
        version: row::version("goal", version)?,
        created_at: row::instant("goal", "created_at", created_at)?,
        updated_at: row::instant("goal", "updated_at", updated_at)?,
        deleted_at: row::optional_instant("goal", "deleted_at", deleted_at)?,
    })
}

pub fn insert(connection: &Connection, goal: &Goal) -> Result<(), StoreError> {
    connection.execute(
        &format!("INSERT INTO goal ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"),
        (
            goal.id.as_str(),
            &goal.title,
            goal.target_date.map(|date| date.to_string()),
            goal.status.as_str(),
            goal.exam_commitment_id.as_ref().map(Id::as_str),
            goal.version.get(),
            goal.created_at.epoch_ms(),
            goal.updated_at.epoch_ms(),
            goal.deleted_at.map(Instant::epoch_ms),
        ),
    )?;
    Ok(())
}

/// A goal by id, including soft-deleted ones (`deleted_at` is set on those).
pub fn get(connection: &Connection, id: &Id) -> Result<Option<Goal>, StoreError> {
    connection
        .query_row(
            &format!("SELECT {COLUMNS} FROM goal WHERE id = ?1"),
            [id.as_str()],
            raw,
        )
        .optional()?
        .map(goal)
        .transpose()
}

/// The live active goal that prepares for the exam `exam_id` (the newest
/// when there are several). Completed and archived goals do not count.
pub fn active_for_exam(connection: &Connection, exam_id: &Id) -> Result<Option<Goal>, StoreError> {
    connection
        .query_row(
            &format!(
                "SELECT {COLUMNS} FROM goal
                  WHERE exam_commitment_id = ?1 AND deleted_at IS NULL AND status = 'active'
                  ORDER BY created_at DESC, id DESC
                  LIMIT 1"
            ),
            [exam_id.as_str()],
            raw,
        )
        .optional()?
        .map(goal)
        .transpose()
}

/// Live goals, newest first (`created_at`, then `id`, descending), starting
/// strictly before `before` (a `(created_at, id)` position).
pub fn list_newest(
    connection: &Connection,
    before: Option<(Instant, &Id)>,
    limit: u32,
) -> Result<Vec<Goal>, StoreError> {
    let (before_ms, before_id) = match before {
        Some((created_at, id)) => (Some(created_at.epoch_ms()), id.as_str()),
        None => (None, ""),
    };
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM goal
          WHERE deleted_at IS NULL
            AND (?1 IS NULL OR (created_at, id) < (?1, ?2))
          ORDER BY created_at DESC, id DESC
          LIMIT ?3"
    ))?;
    let rows = statement.query_map((before_ms, before_id, limit), raw)?;
    rows.map(|result| goal(result?)).collect()
}

/// For each goal of `goal_ids` (in that order), the ids of the tasks placed
/// in it, in position order. Deleted tasks are included: a goal keeps naming
/// the tasks its approval made.
pub fn task_ids(
    connection: &Connection,
    goal_ids: &[Id],
) -> Result<Vec<(Id, Vec<Id>)>, StoreError> {
    let wanted = serde_json::to_string(&goal_ids.iter().map(Id::as_str).collect::<Vec<_>>())
        .map_err(|_| corrupt("id"))?;
    let mut statement = connection.prepare_cached(
        "SELECT goal_id, id FROM task
          WHERE goal_id IN (SELECT value FROM json_each(?1))
          ORDER BY goal_id, goal_position",
    )?;
    let rows = statement.query_map([wanted], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut found: Vec<(Id, Id)> = Vec::new();
    for result in rows {
        let (goal_id, task_id) = result?;
        found.push((
            row::id("task", "goal_id", &goal_id)?,
            row::id("task", "id", &task_id)?,
        ));
    }
    Ok(goal_ids
        .iter()
        .map(|goal_id| {
            let tasks = found
                .iter()
                .filter(|(owner, _)| owner == goal_id)
                .map(|(_, task_id)| task_id.clone())
                .collect();
            (goal_id.clone(), tasks)
        })
        .collect())
}

/// The position after the goal's last task: 0 for a goal without tasks.
pub fn next_task_position(connection: &Connection, goal_id: &Id) -> Result<u32, StoreError> {
    let last: Option<i64> = connection.query_row(
        "SELECT max(goal_position) FROM task WHERE goal_id = ?1",
        [goal_id.as_str()],
        |row| row.get(0),
    )?;
    match last {
        None => Ok(0),
        Some(last) => u32::try_from(last)
            .ok()
            .and_then(|last| last.checked_add(1))
            .ok_or(StoreError::Corrupt {
                table: "task",
                column: "goal_position",
            }),
    }
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{
        Project, ProjectKind, Task, TaskGoal, TaskPriority, TaskStatus, Version,
    };

    use super::*;
    use crate::{Store, projects, tasks};

    fn id(suffix: u8) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c{suffix:02x}")).unwrap()
    }

    fn at(epoch_ms: i64) -> Instant {
        Instant::from_epoch_ms(epoch_ms).unwrap()
    }

    fn sample(suffix: u8, created_ms: i64) -> Goal {
        Goal {
            id: id(suffix),
            title: format!("goal {suffix}"),
            target_date: None,
            status: GoalStatus::Active,
            exam_commitment_id: None,
            version: Version::INITIAL,
            created_at: at(created_ms),
            updated_at: at(created_ms),
            deleted_at: None,
        }
    }

    fn task_in(suffix: u8, goal: Option<(u8, u32)>) -> Task {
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
            goal: goal.map(|(goal, position)| TaskGoal {
                goal_id: id(goal),
                position,
            }),
            version: Version::INITIAL,
            created_at: at(10),
            updated_at: at(10),
            deleted_at: None,
        }
    }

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
                )
            })
            .unwrap();
        store
    }

    #[test]
    fn a_goal_round_trips_and_lists_newest_first_without_deleted_ones() {
        let store = store();
        let dated = Goal {
            target_date: CalendarDate::parse("2026-12-01"),
            status: GoalStatus::Completed,
            ..sample(1, 100)
        };
        let deleted = Goal {
            deleted_at: Some(at(400)),
            ..sample(4, 400)
        };
        store
            .write(|transaction| {
                insert(transaction, &dated)?;
                insert(transaction, &sample(2, 200))?;
                insert(transaction, &sample(3, 200))?;
                insert(transaction, &deleted)
            })
            .unwrap();
        assert_eq!(
            store.read(|c| get(c, &dated.id)).unwrap(),
            Some(dated.clone())
        );
        assert_eq!(store.read(|c| get(c, &deleted.id)).unwrap(), Some(deleted));
        assert_eq!(store.read(|c| get(c, &id(9))).unwrap(), None);

        let ids = |goals: Vec<Goal>| goals.into_iter().map(|goal| goal.id).collect::<Vec<_>>();
        let all = store.read(|c| list_newest(c, None, 10)).unwrap();
        // Same instant: the larger id first.
        assert_eq!(ids(all), [id(3), id(2), id(1)]);
        let after_three = store
            .read(|c| list_newest(c, Some((at(200), &id(3))), 10))
            .unwrap();
        assert_eq!(ids(after_three), [id(2), id(1)]);
        let one = store.read(|c| list_newest(c, None, 1)).unwrap();
        assert_eq!(ids(one), [id(3)]);
    }

    #[test]
    fn a_goal_lists_its_tasks_by_position_deleted_ones_included() {
        let store = store();
        store
            .write(|transaction| {
                insert(transaction, &sample(1, 100))?;
                insert(transaction, &sample(2, 100))?;
                tasks::insert(transaction, &task_in(0x12, Some((1, 2))))?;
                tasks::insert(transaction, &task_in(0x10, Some((1, 0))))?;
                tasks::insert(
                    transaction,
                    &Task {
                        deleted_at: Some(at(20)),
                        ..task_in(0x11, Some((1, 1)))
                    },
                )?;
                tasks::insert(transaction, &task_in(0x13, None))
            })
            .unwrap();
        let listed = store.read(|c| task_ids(c, &[id(2), id(1)])).unwrap();
        assert_eq!(
            listed,
            [(id(2), vec![]), (id(1), vec![id(0x10), id(0x11), id(0x12)])]
        );
        assert_eq!(store.read(|c| next_task_position(c, &id(1))).unwrap(), 3);
        assert_eq!(store.read(|c| next_task_position(c, &id(2))).unwrap(), 0);
        assert_eq!(
            store
                .read(|c| tasks::get(c, &id(0x12)))
                .unwrap()
                .unwrap()
                .goal,
            Some(TaskGoal {
                goal_id: id(1),
                position: 2
            })
        );
    }

    fn exam(suffix: u8) -> ohmydate_domain::Commitment {
        ohmydate_domain::Commitment {
            id: id(suffix),
            title: "자료구조".into(),
            start_at: at(1_000_000),
            end_at: at(1_000_000 + 3_600_000),
            time_zone: "Asia/Seoul".into(),
            rrule: None,
            source: ohmydate_domain::CommitmentSource::Manual,
            external: None,
            kind: ohmydate_domain::CommitmentKind::Exam,
            term_id: None,
            course_key: None,
            location: None,
            version: Version::INITIAL,
            created_at: at(1),
            updated_at: at(1),
        }
    }

    #[test]
    fn a_goal_names_its_exam_and_only_a_live_active_one_prepares_for_it() {
        let store = store();
        let prepared = |status, created_ms, deleted: Option<i64>, suffix| Goal {
            status,
            exam_commitment_id: Some(id(0x50)),
            deleted_at: deleted.map(at),
            ..sample(suffix, created_ms)
        };
        store
            .write(|transaction| {
                crate::commitments::insert(transaction, &exam(0x50))?;
                crate::commitments::insert(transaction, &exam(0x51))?;
                insert(transaction, &prepared(GoalStatus::Completed, 300, None, 1))?;
                insert(transaction, &prepared(GoalStatus::Archived, 300, None, 2))?;
                insert(
                    transaction,
                    &prepared(GoalStatus::Active, 400, Some(500), 3),
                )?;
                insert(transaction, &sample(4, 600))
            })
            .unwrap();
        assert_eq!(
            store
                .read(|c| get(c, &id(1)))
                .unwrap()
                .unwrap()
                .exam_commitment_id,
            Some(id(0x50))
        );
        assert_eq!(
            store
                .read(|c| get(c, &id(4)))
                .unwrap()
                .unwrap()
                .exam_commitment_id,
            None
        );
        // Completed, archived and deleted goals do not count.
        assert_eq!(store.read(|c| active_for_exam(c, &id(0x50))).unwrap(), None);

        let older = prepared(GoalStatus::Active, 200, None, 5);
        let newer = prepared(GoalStatus::Active, 250, None, 6);
        store
            .write(|transaction| {
                insert(transaction, &older)?;
                insert(transaction, &newer)
            })
            .unwrap();
        assert_eq!(
            store.read(|c| active_for_exam(c, &id(0x50))).unwrap(),
            Some(newer)
        );
        assert_eq!(store.read(|c| active_for_exam(c, &id(0x51))).unwrap(), None);
        assert_eq!(store.read(|c| active_for_exam(c, &id(0x52))).unwrap(), None);

        // The exam must exist (foreign key).
        let dangling = Goal {
            exam_commitment_id: Some(id(0x59)),
            ..sample(7, 700)
        };
        assert!(
            store
                .write(|transaction| insert(transaction, &dangling))
                .is_err()
        );
    }

    #[test]
    fn the_schema_refuses_a_bad_goal_or_task_link() {
        let store = store();
        store
            .write(|transaction| insert(transaction, &sample(1, 100)))
            .unwrap();
        // A second task at a taken position, a link to no goal, half a link.
        for sql in [
            "INSERT INTO goal (id, title, status, created_at, updated_at) \
             VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c20', '', 'active', 1, 1)",
            "INSERT INTO goal (id, title, status, created_at, updated_at) \
             VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c21', 'g', 'paused', 1, 1)",
            "INSERT INTO task (id, project_id, title, goal_id, goal_position, created_at, updated_at) \
             VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c30', '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3cf0', \
                     't', '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c99', 0, 1, 1)",
            "INSERT INTO task (id, project_id, title, goal_id, created_at, updated_at) \
             VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c31', '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3cf0', \
                     't', '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c01', 1, 1)",
            "INSERT INTO task (id, project_id, title, goal_position, created_at, updated_at) \
             VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c32', '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3cf0', \
                     't', 0, 1, 1)",
        ] {
            let result: Result<usize, StoreError> =
                store.write(|transaction| Ok(transaction.execute(sql, [])?));
            assert!(result.is_err(), "{sql}");
        }
        store
            .write(|transaction| tasks::insert(transaction, &task_in(0x10, Some((1, 0)))))
            .unwrap();
        let taken =
            store.write(|transaction| tasks::insert(transaction, &task_in(0x11, Some((1, 0)))));
        assert!(taken.is_err(), "positions are unique within a goal");
    }
}
