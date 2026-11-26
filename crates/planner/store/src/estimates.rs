//! Task duration estimates. At most one per task is current.

use ohmydate_domain::{Estimate, EstimateMethod, Id, Instant};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{StoreError, row};

/// Inserts an estimate. A second current estimate for the same task fails
/// (the schema keeps one).
pub fn insert(connection: &Connection, estimate: &Estimate) -> Result<(), StoreError> {
    connection.execute(
        "INSERT INTO estimate (id, task_id, p50_min, p90_min, method, confidence, is_current, \
                               is_base, version, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            estimate.id.as_str(),
            estimate.task_id.as_str(),
            estimate.p50_minutes,
            estimate.p90_minutes,
            estimate.method.as_str(),
            estimate.confidence,
            estimate.is_current,
            estimate.is_base,
            estimate.version.get(),
            estimate.created_at.epoch_ms(),
            estimate.updated_at.epoch_ms(),
        ],
    )?;
    Ok(())
}

const TABLE: &str = "estimate";
const COLUMNS: &str = "id, task_id, p50_min, p90_min, method, confidence, is_current, is_base, \
                       version, created_at, updated_at";

struct Raw {
    id: String,
    task_id: String,
    p50_minutes: u32,
    p90_minutes: u32,
    method: String,
    confidence: f64,
    is_current: bool,
    is_base: bool,
    version: i64,
    created_at: i64,
    updated_at: i64,
}

fn raw_at(row: &Row<'_>, offset: usize) -> rusqlite::Result<Raw> {
    Ok(Raw {
        id: row.get(offset)?,
        task_id: row.get(offset + 1)?,
        p50_minutes: row.get(offset + 2)?,
        p90_minutes: row.get(offset + 3)?,
        method: row.get(offset + 4)?,
        confidence: row.get(offset + 5)?,
        is_current: row.get(offset + 6)?,
        is_base: row.get(offset + 7)?,
        version: row.get(offset + 8)?,
        created_at: row.get(offset + 9)?,
        updated_at: row.get(offset + 10)?,
    })
}

fn estimate(raw: Raw) -> Result<Estimate, StoreError> {
    Ok(Estimate {
        id: row::id(TABLE, "id", &raw.id)?,
        task_id: row::id(TABLE, "task_id", &raw.task_id)?,
        p50_minutes: raw.p50_minutes,
        p90_minutes: raw.p90_minutes,
        method: EstimateMethod::parse(&raw.method).ok_or(StoreError::Corrupt {
            table: TABLE,
            column: "method",
        })?,
        confidence: raw.confidence,
        is_current: raw.is_current,
        is_base: raw.is_base,
        version: row::version(TABLE, raw.version)?,
        created_at: row::instant(TABLE, "created_at", raw.created_at)?,
        updated_at: row::instant(TABLE, "updated_at", raw.updated_at)?,
    })
}

/// The first estimate of the task that `filter` (a condition over the
/// `estimate` columns) and `order` choose, among its live ones.
fn one(
    connection: &Connection,
    task_id: &Id,
    filter: &str,
    order: &str,
) -> Result<Option<Estimate>, StoreError> {
    connection
        .query_row(
            &format!(
                "SELECT {COLUMNS}
                   FROM estimate
                  WHERE task_id = ?1 AND deleted_at IS NULL AND ({filter})
                  ORDER BY {order}
                  LIMIT 1"
            ),
            [task_id.as_str()],
            |row| raw_at(row, 0),
        )
        .optional()?
        .map(estimate)
        .transpose()
}

/// The task's current live estimate.
pub fn current(connection: &Connection, task_id: &Id) -> Result<Option<Estimate>, StoreError> {
    one(connection, task_id, "is_current = 1", "id")
}

/// The task's first live estimate, current or not, by creation and then id
/// (the reference's `baseP50`, where it is the only base).
pub fn earliest(connection: &Connection, task_id: &Id) -> Result<Option<Estimate>, StoreError> {
    one(connection, task_id, "1", "created_at, id")
}

/// The task's latest live base estimate, by creation and then id: what a
/// review measures actual focus against and learning corrects, so a
/// personal correction never compounds (PHASE3-PLAN §2.6). Without a user's
/// own estimate it is the approval's, the reference's `baseP50`.
pub fn base(connection: &Connection, task_id: &Id) -> Result<Option<Estimate>, StoreError> {
    one(
        connection,
        task_id,
        "is_base = 1",
        "created_at DESC, id DESC",
    )
}

/// The current estimate and the base of every open task: a live task not
/// done, with a current estimate (learning's "열린 작업"), by task id. A task
/// whose rows have no base takes its current estimate as the base.
pub fn open_with_bases(connection: &Connection) -> Result<Vec<(Estimate, Estimate)>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {current}, {base}
           FROM estimate c
           JOIN task t ON t.id = c.task_id
           LEFT JOIN estimate b ON b.id = (
                SELECT id FROM estimate
                 WHERE task_id = c.task_id AND is_base = 1 AND deleted_at IS NULL
                 ORDER BY created_at DESC, id DESC
                 LIMIT 1)
          WHERE c.is_current = 1 AND c.deleted_at IS NULL
            AND t.deleted_at IS NULL AND t.status <> 'done'
          ORDER BY c.task_id",
        current = prefixed("c"),
        base = prefixed("b"),
    ))?;
    let rows = statement.query_map([], |row| {
        let current = raw_at(row, 0)?;
        let base = match row.get::<_, Option<String>>(11)? {
            Some(_) => Some(raw_at(row, 11)?),
            None => None,
        };
        Ok((current, base))
    })?;
    rows.map(|result| {
        let (current, base) = result?;
        let current = estimate(current)?;
        let base = match base {
            Some(base) => estimate(base)?,
            None => current.clone(),
        };
        Ok((current, base))
    })
    .collect()
}

fn prefixed(alias: &str) -> String {
    COLUMNS
        .split(',')
        .map(|column| format!("{alias}.{}", column.trim()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Ends a current estimate: it stays as history, at its next version.
/// Returns whether a live current row changed.
pub fn retire(connection: &Connection, id: &Id, now: Instant) -> Result<bool, StoreError> {
    Ok(connection.execute(
        "UPDATE estimate SET is_current = 0, version = version + 1, updated_at = ?2
          WHERE id = ?1 AND is_current = 1 AND deleted_at IS NULL",
        params![id.as_str(), now.epoch_ms()],
    )? == 1)
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{Project, ProjectKind, Task, TaskPriority, TaskStatus, Version};

    use super::*;
    use crate::{Store, projects, tasks};

    fn id(suffix: u8) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c{suffix:02x}")).unwrap()
    }

    fn at(epoch_ms: i64) -> Instant {
        Instant::from_epoch_ms(epoch_ms).unwrap()
    }

    fn sample(suffix: u8, task: u8) -> Estimate {
        Estimate {
            id: id(suffix),
            task_id: id(task),
            p50_minutes: 180,
            p90_minutes: 300,
            method: EstimateMethod::Template,
            confidence: 0.6,
            is_current: true,
            is_base: true,
            version: Version::INITIAL,
            created_at: at(10),
            updated_at: at(10),
        }
    }

    fn store_with_task() -> Store {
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
                tasks::insert(
                    transaction,
                    &Task {
                        id: id(1),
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
                )
            })
            .unwrap();
        store
    }

    #[test]
    fn the_current_estimate_round_trips_and_is_unique_per_task() {
        let store = store_with_task();
        let estimate = sample(0x20, 1);
        store
            .write(|transaction| insert(transaction, &estimate))
            .unwrap();
        assert_eq!(store.read(|c| current(c, &id(1))).unwrap(), Some(estimate));
        assert_eq!(store.read(|c| current(c, &id(2))).unwrap(), None);
        assert!(
            store
                .write(|transaction| insert(transaction, &sample(0x21, 1)))
                .is_err(),
            "a second current estimate"
        );
        let history = Estimate {
            is_current: false,
            ..sample(0x22, 1)
        };
        store
            .write(|transaction| insert(transaction, &history))
            .unwrap();
    }

    #[test]
    fn the_schema_refuses_impossible_estimates() {
        let store = store_with_task();
        for estimate in [
            Estimate {
                p90_minutes: 100,
                ..sample(0x20, 1)
            },
            Estimate {
                confidence: 1.5,
                ..sample(0x20, 1)
            },
            sample(0x20, 9),
        ] {
            assert!(
                store
                    .write(|transaction| insert(transaction, &estimate))
                    .is_err()
            );
        }
    }

    #[test]
    fn the_earliest_estimate_is_the_first_created_whether_or_not_it_is_current() {
        let store = store_with_task();
        assert_eq!(store.read(|c| earliest(c, &id(1))).unwrap(), None);
        let later = Estimate {
            p50_minutes: 90,
            p90_minutes: 120,
            created_at: at(30),
            updated_at: at(30),
            ..sample(0x20, 1)
        };
        let first = Estimate {
            is_current: false,
            p50_minutes: 45,
            p90_minutes: 60,
            created_at: at(20),
            updated_at: at(20),
            ..sample(0x30, 1)
        };
        let tied = Estimate {
            is_current: false,
            created_at: at(20),
            updated_at: at(20),
            ..sample(0x31, 1)
        };
        for estimate in [&later, &tied, &first] {
            store
                .write(|transaction| insert(transaction, estimate))
                .unwrap();
        }
        // The same time falls back to the id.
        assert_eq!(
            store.read(|c| earliest(c, &id(1))).unwrap(),
            Some(first.clone())
        );
        assert_eq!(store.read(|c| current(c, &id(1))).unwrap(), Some(later));
        // A deleted estimate is not the cold start.
        store
            .write(|transaction| -> Result<(), StoreError> {
                transaction.execute(
                    "UPDATE estimate SET deleted_at = 1 WHERE id = ?1",
                    [first.id.as_str()],
                )?;
                Ok(())
            })
            .unwrap();
        assert_eq!(store.read(|c| earliest(c, &id(1))).unwrap(), Some(tied));
        assert_eq!(store.read(|c| earliest(c, &id(2))).unwrap(), None);
    }

    fn set_task_status(store: &Store, status: &str, deleted: bool) {
        store
            .write(|transaction| -> Result<(), StoreError> {
                transaction.execute(
                    "UPDATE task SET status = ?1, deleted_at = ?2 WHERE id = ?3",
                    params![status, deleted.then_some(9_i64), id(1).as_str()],
                )?;
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn the_base_is_the_latest_base_row_and_learnings_rows_are_not_bases() {
        let store = store_with_task();
        let first = Estimate {
            is_current: false,
            created_at: at(20),
            ..sample(0x20, 1)
        };
        let stated = Estimate {
            is_current: false,
            p50_minutes: 120,
            p90_minutes: 150,
            created_at: at(30),
            ..sample(0x21, 1)
        };
        let learned = Estimate {
            is_base: false,
            p50_minutes: 130,
            p90_minutes: 160,
            created_at: at(40),
            ..sample(0x22, 1)
        };
        for estimate in [&first, &stated, &learned] {
            store
                .write(|transaction| insert(transaction, estimate))
                .unwrap();
        }
        assert_eq!(
            store.read(|c| base(c, &id(1))).unwrap(),
            Some(stated.clone())
        );
        assert_eq!(store.read(|c| earliest(c, &id(1))).unwrap(), Some(first));
        assert_eq!(
            store.read(|c| current(c, &id(1))).unwrap(),
            Some(learned.clone())
        );
        assert_eq!(store.read(|c| base(c, &id(2))).unwrap(), None);
        let open = store.read(open_with_bases).unwrap();
        assert_eq!(open, vec![(learned.clone(), stated.clone())]);

        // Retiring ends the current row at its next version, once.
        assert!(
            store
                .write(|transaction| retire(transaction, &learned.id, at(50)))
                .unwrap()
        );
        assert!(
            !store
                .write(|transaction| retire(transaction, &learned.id, at(60)))
                .unwrap()
        );
        assert_eq!(store.read(|c| current(c, &id(1))).unwrap(), None);
        assert!(store.read(open_with_bases).unwrap().is_empty());
    }

    #[test]
    fn open_tasks_are_live_and_not_done_and_without_a_base_take_the_current_row() {
        let store = store_with_task();
        let only = Estimate {
            is_base: false,
            ..sample(0x20, 1)
        };
        store
            .write(|transaction| insert(transaction, &only))
            .unwrap();
        assert_eq!(
            store.read(open_with_bases).unwrap(),
            vec![(only.clone(), only.clone())]
        );
        set_task_status(&store, "in_progress", false);
        assert_eq!(store.read(open_with_bases).unwrap().len(), 1);
        set_task_status(&store, "done", false);
        assert!(store.read(open_with_bases).unwrap().is_empty());
        set_task_status(&store, "todo", true);
        assert!(store.read(open_with_bases).unwrap().is_empty());
    }
}
