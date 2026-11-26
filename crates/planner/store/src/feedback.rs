//! Estimation learning samples (`estimation_feedback`): what a session
//! review leaves, and the owner's exclusions of them (SERVER-SPEC §6.6).

use ohmydate_domain::{EstimationFeedback, FeedbackQuality, Id, Instant, Version};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{StoreError, row};

const TABLE: &str = "estimation_feedback";
const COLUMNS: &str = "id, task_id, estimated_p50, actual_focus_min, quality, excluded, version, \
                       created_at, updated_at";

pub fn insert(connection: &Connection, feedback: &EstimationFeedback) -> Result<(), StoreError> {
    connection.execute(
        &format!(
            "INSERT INTO estimation_feedback ({COLUMNS}) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"
        ),
        params![
            feedback.id.as_str(),
            feedback.task_id.as_str(),
            feedback.estimated_p50,
            feedback.actual_focus_min,
            feedback.quality.as_str(),
            feedback.excluded,
            feedback.version.get(),
            feedback.created_at.epoch_ms(),
            feedback.updated_at.epoch_ms(),
        ],
    )?;
    Ok(())
}

struct Raw {
    id: String,
    task_id: String,
    estimated_p50: i64,
    actual_focus_min: i64,
    quality: String,
    excluded: bool,
    version: i64,
    created_at: i64,
    updated_at: i64,
}

fn raw(row: &Row<'_>) -> rusqlite::Result<Raw> {
    Ok(Raw {
        id: row.get(0)?,
        task_id: row.get(1)?,
        estimated_p50: row.get(2)?,
        actual_focus_min: row.get(3)?,
        quality: row.get(4)?,
        excluded: row.get(5)?,
        version: row.get(6)?,
        created_at: row.get(7)?,
        updated_at: row.get(8)?,
    })
}

fn feedback(raw: Raw) -> Result<EstimationFeedback, StoreError> {
    Ok(EstimationFeedback {
        id: row::id(TABLE, "id", &raw.id)?,
        task_id: row::id(TABLE, "task_id", &raw.task_id)?,
        estimated_p50: raw.estimated_p50,
        actual_focus_min: raw.actual_focus_min,
        quality: FeedbackQuality::parse(&raw.quality).ok_or(StoreError::Corrupt {
            table: TABLE,
            column: "quality",
        })?,
        excluded: raw.excluded,
        version: row::version(TABLE, raw.version)?,
        created_at: row::instant(TABLE, "created_at", raw.created_at)?,
        updated_at: row::instant(TABLE, "updated_at", raw.updated_at)?,
    })
}

/// A live sample by id.
pub fn get(connection: &Connection, id: &Id) -> Result<Option<EstimationFeedback>, StoreError> {
    connection
        .query_row(
            &format!(
                "SELECT {COLUMNS} FROM estimation_feedback WHERE id = ?1 AND deleted_at IS NULL"
            ),
            [id.as_str()],
            raw,
        )
        .optional()?
        .map(feedback)
        .transpose()
}

/// The newest `limit` live samples, oldest first (`(created_at, id)`
/// order): learning's window (the reference's FU-64 bound).
pub fn window(connection: &Connection, limit: u32) -> Result<Vec<EstimationFeedback>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM (
           SELECT {COLUMNS} FROM estimation_feedback
            WHERE deleted_at IS NULL
            ORDER BY created_at DESC, id DESC
            LIMIT ?1)
          ORDER BY created_at, id"
    ))?;
    let rows = statement.query_map([limit], raw)?;
    rows.map(|result| feedback(result?)).collect()
}

/// Writes the owner's exclusion and the sample's next version. The caller
/// has checked the version inside the same transaction.
pub fn set_excluded(
    connection: &Connection,
    id: &Id,
    excluded: bool,
    version: Version,
    now: Instant,
) -> Result<(), StoreError> {
    let changed = connection.execute(
        "UPDATE estimation_feedback SET excluded = ?2, version = ?3, updated_at = ?4
          WHERE id = ?1 AND deleted_at IS NULL",
        params![id.as_str(), excluded, version.get(), now.epoch_ms()],
    )?;
    if changed != 1 {
        return Err(StoreError::Corrupt {
            table: TABLE,
            column: "id",
        });
    }
    Ok(())
}

/// Rewrites a sample's quality. A reclassification is not the owner's
/// edit, so the version (the exclusion's If-Match) stays.
pub fn set_quality(
    connection: &Connection,
    id: &Id,
    quality: FeedbackQuality,
    now: Instant,
) -> Result<(), StoreError> {
    connection.execute(
        "UPDATE estimation_feedback SET quality = ?2, updated_at = ?3
          WHERE id = ?1 AND deleted_at IS NULL",
        params![id.as_str(), quality.as_str(), now.epoch_ms()],
    )?;
    Ok(())
}

/// Forgets every live sample (soft delete, each at its next version);
/// returns how many.
pub fn forget_all(connection: &Connection, now: Instant) -> Result<usize, StoreError> {
    Ok(connection.execute(
        "UPDATE estimation_feedback SET deleted_at = ?1, version = version + 1, updated_at = ?1
          WHERE deleted_at IS NULL",
        [now.epoch_ms()],
    )?)
}

/// Forgets the live samples of the tasks whose context is the template,
/// whatever their age; returns how many.
pub fn forget_of_template(
    connection: &Connection,
    template_id: &Id,
    now: Instant,
) -> Result<usize, StoreError> {
    Ok(connection.execute(
        "UPDATE estimation_feedback SET deleted_at = ?2, version = version + 1, updated_at = ?2
          WHERE deleted_at IS NULL
            AND task_id IN (SELECT task_id FROM task_step
                             WHERE template_id = ?1 AND deleted_at IS NULL)",
        params![template_id.as_str(), now.epoch_ms()],
    )?)
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{Project, ProjectKind, Task, TaskPriority, TaskStatus};

    use super::*;
    use crate::{Store, projects, tasks};

    fn id(suffix: u8) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c{suffix:02x}")).unwrap()
    }

    fn at(epoch_ms: i64) -> Instant {
        Instant::from_epoch_ms(epoch_ms).unwrap()
    }

    fn store_with_tasks() -> Store {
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
                for task in [1, 2] {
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
                Ok(())
            })
            .unwrap();
        store
    }

    fn sample(suffix: u8, task: u8, created_at: i64) -> EstimationFeedback {
        EstimationFeedback {
            id: id(suffix),
            task_id: id(task),
            estimated_p50: 60,
            actual_focus_min: 75,
            quality: FeedbackQuality::Ok,
            excluded: false,
            version: Version::INITIAL,
            created_at: at(created_at),
            updated_at: at(created_at),
        }
    }

    fn put(store: &Store, samples: &[EstimationFeedback]) {
        store
            .write(|transaction| -> Result<(), StoreError> {
                for sample in samples {
                    insert(transaction, sample)?;
                }
                Ok(())
            })
            .unwrap();
    }

    fn ids(samples: &[EstimationFeedback]) -> Vec<Id> {
        samples.iter().map(|sample| sample.id.clone()).collect()
    }

    #[test]
    fn the_window_is_the_newest_samples_oldest_first() {
        let store = store_with_tasks();
        // Two at the same time order by id.
        put(
            &store,
            &[
                sample(0x23, 1, 30),
                sample(0x21, 1, 10),
                sample(0x25, 2, 20),
                sample(0x24, 2, 20),
            ],
        );
        assert_eq!(
            ids(&store.read(|c| window(c, 10)).unwrap()),
            [id(0x21), id(0x24), id(0x25), id(0x23)]
        );
        assert_eq!(
            ids(&store.read(|c| window(c, 2)).unwrap()),
            [id(0x25), id(0x23)]
        );
        assert!(store.read(|c| window(c, 0)).unwrap().is_empty());
    }

    #[test]
    fn an_exclusion_bumps_the_version_and_a_quality_change_does_not() {
        let store = store_with_tasks();
        put(&store, &[sample(0x21, 1, 10)]);
        store
            .write(|t| set_excluded(t, &id(0x21), true, Version::INITIAL.next(), at(20)))
            .unwrap();
        store
            .write(|t| set_quality(t, &id(0x21), FeedbackQuality::Outlier, at(30)))
            .unwrap();
        let stored = store.read(|c| get(c, &id(0x21))).unwrap().unwrap();
        assert_eq!(
            (
                stored.excluded,
                stored.quality,
                stored.version.get(),
                stored.updated_at
            ),
            (true, FeedbackQuality::Outlier, 2, at(30))
        );
        assert!(
            store
                .write(|t| set_excluded(t, &id(0x29), true, Version::INITIAL, at(20)))
                .is_err(),
            "an unknown sample"
        );
    }

    #[test]
    fn forgetting_soft_deletes_all_samples_or_those_of_a_templates_tasks() {
        let store = store_with_tasks();
        put(
            &store,
            &[
                sample(0x21, 1, 10),
                sample(0x22, 2, 20),
                sample(0x23, 1, 30),
            ],
        );
        store
            .write(|t| -> Result<(), StoreError> {
                t.execute_batch(
                    "INSERT INTO goal (id, title, status, created_at, updated_at) \
                     VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c40', 'g', 'active', 1, 1); \
                     INSERT INTO intake_session (id, goal_id, state, input, round, manual, \
                                                 created_at, updated_at) \
                     VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c41', \
                             '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c40', 'scheduled', '{}', 1, 1, 1, 1); \
                     INSERT INTO task_template (id, name, steps, stats, source, confidence, \
                                                created_at, updated_at) \
                     VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c42', 'r', '[]', '{}', 'user', 0.5, 1, 1); \
                     INSERT INTO task_step (task_id, session_id, step_key, kind, template_id, \
                                            created_at, updated_at) \
                     VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c01', \
                             '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c41', 's1', 'work', \
                             '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c42', 1, 1);",
                )?;
                Ok(())
            })
            .unwrap();
        assert_eq!(
            store
                .write(|t| forget_of_template(t, &id(0x43), at(40)))
                .unwrap(),
            0,
            "another template"
        );
        assert_eq!(
            store
                .write(|t| forget_of_template(t, &id(0x42), at(40)))
                .unwrap(),
            2
        );
        assert_eq!(ids(&store.read(|c| window(c, 10)).unwrap()), [id(0x22)]);
        assert_eq!(store.read(|c| get(c, &id(0x21))).unwrap(), None);
        assert_eq!(store.write(|t| forget_all(t, at(50))).unwrap(), 1);
        assert!(store.read(|c| window(c, 10)).unwrap().is_empty());
        let versions: i64 = store
            .read(|c| -> Result<i64, StoreError> {
                Ok(c.query_row(
                    "SELECT sum(version) FROM estimation_feedback WHERE deleted_at IS NOT NULL",
                    [],
                    |row| row.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(versions, 6, "each forgotten sample at its next version");
    }
}
