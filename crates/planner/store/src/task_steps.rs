//! What an approval knows of the tasks it made (`task_step`): learning's
//! context (PHASE3-PLAN §2.6).

use ohmydate_domain::{Id, StepKind, TaskStep};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{StoreError, row};

const TABLE: &str = "task_step";
const COLUMNS: &str =
    "task_id, session_id, step_key, kind, template_id, version, created_at, updated_at";

pub fn insert(connection: &Connection, step: &TaskStep) -> Result<(), StoreError> {
    connection.execute(
        &format!("INSERT INTO task_step ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)"),
        params![
            step.task_id.as_str(),
            step.session_id.as_str(),
            &step.step_key,
            step.kind.as_str(),
            step.template_id.as_ref().map(Id::as_str),
            step.version.get(),
            step.created_at.epoch_ms(),
            step.updated_at.epoch_ms(),
        ],
    )?;
    Ok(())
}

struct Raw {
    task_id: String,
    session_id: String,
    step_key: String,
    kind: String,
    template_id: Option<String>,
    version: i64,
    created_at: i64,
    updated_at: i64,
}

fn raw(row: &Row<'_>) -> rusqlite::Result<Raw> {
    Ok(Raw {
        task_id: row.get(0)?,
        session_id: row.get(1)?,
        step_key: row.get(2)?,
        kind: row.get(3)?,
        template_id: row.get(4)?,
        version: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

fn step(raw: Raw) -> Result<TaskStep, StoreError> {
    Ok(TaskStep {
        task_id: row::id(TABLE, "task_id", &raw.task_id)?,
        session_id: row::id(TABLE, "session_id", &raw.session_id)?,
        step_key: raw.step_key,
        kind: StepKind::parse(&raw.kind).ok_or(StoreError::Corrupt {
            table: TABLE,
            column: "kind",
        })?,
        template_id: raw
            .template_id
            .map(|id| row::id(TABLE, "template_id", &id))
            .transpose()?,
        version: row::version(TABLE, raw.version)?,
        created_at: row::instant(TABLE, "created_at", raw.created_at)?,
        updated_at: row::instant(TABLE, "updated_at", raw.updated_at)?,
    })
}

/// The live step of a task.
pub fn get(connection: &Connection, task_id: &Id) -> Result<Option<TaskStep>, StoreError> {
    connection
        .query_row(
            &format!("SELECT {COLUMNS} FROM task_step WHERE task_id = ?1 AND deleted_at IS NULL"),
            [task_id.as_str()],
            raw,
        )
        .optional()?
        .map(step)
        .transpose()
}

/// The live steps of the tasks that have one, by task id.
pub fn of_tasks(connection: &Connection, task_ids: &[Id]) -> Result<Vec<TaskStep>, StoreError> {
    if task_ids.is_empty() {
        return Ok(Vec::new());
    }
    let quoted: Vec<String> = task_ids.iter().map(|id| format!("\"{id}\"")).collect();
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM task_step
          WHERE deleted_at IS NULL AND task_id IN (SELECT value FROM json_each(?1))
          ORDER BY task_id"
    ))?;
    let rows = statement.query_map([format!("[{}]", quoted.join(","))], raw)?;
    rows.map(|result| step(result?)).collect()
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{Instant, Project, ProjectKind, Task, TaskPriority, TaskStatus, Version};

    use super::*;
    use crate::{Store, projects, tasks};

    fn id(suffix: u8) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c{suffix:02x}")).unwrap()
    }

    fn at(epoch_ms: i64) -> Instant {
        Instant::from_epoch_ms(epoch_ms).unwrap()
    }

    fn store() -> Store {
        let store = Store::open_in_memory().unwrap();
        store
            .write(|transaction| -> Result<(), StoreError> {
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
                for task in [1, 2, 3] {
                    tasks::insert(
                        transaction,
                        &Task {
                            id: id(task),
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
                        },
                    )?;
                }
                transaction.execute_batch(
                    "INSERT INTO goal (id, title, status, created_at, updated_at) \
                     VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c40', 'g', 'active', 1, 1); \
                     INSERT INTO intake_session (id, goal_id, state, input, round, manual, \
                                                 created_at, updated_at) \
                     VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c41', \
                             '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c40', 'scheduled', '{}', 1, 1, 1, 1); \
                     INSERT INTO task_template (id, name, steps, stats, source, confidence, \
                                                created_at, updated_at) \
                     VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c42', 'r', '[]', '{}', 'user', 0.5, 1, 1);",
                )?;
                Ok(())
            })
            .unwrap();
        store
    }

    fn step(task: u8, key: &str, kind: StepKind, template: Option<u8>) -> TaskStep {
        TaskStep {
            task_id: id(task),
            session_id: id(0x41),
            step_key: key.into(),
            kind,
            template_id: template.map(id),
            version: Version::INITIAL,
            created_at: at(5),
            updated_at: at(5),
        }
    }

    #[test]
    fn steps_round_trip_and_are_read_for_a_set_of_tasks() {
        let store = store();
        let first = step(1, "s1", StepKind::Prep, Some(0x42));
        let second = step(2, "s12", StepKind::Review, None);
        for step in [&second, &first] {
            store.write(|t| insert(t, step)).unwrap();
        }
        assert_eq!(store.read(|c| get(c, &id(1))).unwrap(), Some(first.clone()));
        assert_eq!(store.read(|c| get(c, &id(3))).unwrap(), None);
        assert_eq!(
            store.read(|c| of_tasks(c, &[id(3), id(2), id(1)])).unwrap(),
            [first.clone(), second.clone()]
        );
        assert_eq!(store.read(|c| of_tasks(c, &[id(2)])).unwrap(), [second]);
        assert!(store.read(|c| of_tasks(c, &[])).unwrap().is_empty());
    }

    #[test]
    fn the_schema_refuses_a_second_step_or_unknown_references() {
        let store = store();
        store
            .write(|t| insert(t, &step(1, "s1", StepKind::Work, None)))
            .unwrap();
        for refused in [
            step(1, "s2", StepKind::Work, None),
            step(9, "s1", StepKind::Work, None),
            step(2, "s1", StepKind::Work, Some(0x49)),
            TaskStep {
                session_id: id(0x49),
                ..step(2, "s1", StepKind::Work, None)
            },
            step(2, "s", StepKind::Work, None),
        ] {
            assert!(store.write(|t| insert(t, &refused)).is_err(), "{refused:?}");
        }
        assert!(
            store
                .write(|t| -> Result<usize, StoreError> {
                    Ok(t.execute(
                        "UPDATE task_step SET kind = 'later' WHERE task_id = ?1",
                        [id(1).as_str()],
                    )?)
                })
                .is_err(),
            "an unknown kind"
        );
    }
}
