//! Approved schedule blocks.
//!
//! Blocks that are not superseded are in force and never overlap; the
//! approving code checks that inside its write transaction (blueprint 15
//! §3.2) with [`crate::invariants`], not the schema.

use ohmydate_domain::{BlockStatus, Id, Instant, ScheduleBlock};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{StoreError, row};

const TABLE: &str = "schedule_block";

const COLUMNS: &str = "b.id, b.plan_version_id, b.task_id, b.start_at, b.end_at, b.locked, \
                       b.status, b.version, b.created_at, b.updated_at";

/// A block in force, with the plan it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveBlock {
    pub block: ScheduleBlock,
    pub plan_id: Id,
}

type RawBlock = (
    String,
    String,
    String,
    i64,
    i64,
    bool,
    String,
    i64,
    i64,
    i64,
);

fn raw(row: &Row<'_>) -> rusqlite::Result<RawBlock> {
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
    ))
}

fn block(raw: RawBlock) -> Result<ScheduleBlock, StoreError> {
    let (
        id,
        plan_version_id,
        task_id,
        start_at,
        end_at,
        locked,
        status,
        version,
        created_at,
        updated_at,
    ) = raw;
    Ok(ScheduleBlock {
        id: row::id(TABLE, "id", &id)?,
        plan_version_id: row::id(TABLE, "plan_version_id", &plan_version_id)?,
        task_id: row::id(TABLE, "task_id", &task_id)?,
        start_at: row::instant(TABLE, "start_at", start_at)?,
        end_at: row::instant(TABLE, "end_at", end_at)?,
        locked,
        status: BlockStatus::parse(&status).ok_or(StoreError::Corrupt {
            table: TABLE,
            column: "status",
        })?,
        version: row::version(TABLE, version)?,
        created_at: row::instant(TABLE, "created_at", created_at)?,
        updated_at: row::instant(TABLE, "updated_at", updated_at)?,
    })
}

pub fn insert(connection: &Connection, block: &ScheduleBlock) -> Result<(), StoreError> {
    connection.execute(
        "INSERT INTO schedule_block (id, plan_version_id, task_id, start_at, end_at, locked, \
                                     status, version, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            block.id.as_str(),
            block.plan_version_id.as_str(),
            block.task_id.as_str(),
            block.start_at.epoch_ms(),
            block.end_at.epoch_ms(),
            block.locked,
            block.status.as_str(),
            block.version.get(),
            block.created_at.epoch_ms(),
            block.updated_at.epoch_ms(),
        ],
    )?;
    Ok(())
}

/// A live block by id, whatever its status.
pub fn get(connection: &Connection, id: &Id) -> Result<Option<ScheduleBlock>, StoreError> {
    connection
        .query_row(
            &format!(
                "SELECT {COLUMNS} FROM schedule_block b WHERE b.id = ?1 AND b.deleted_at IS NULL"
            ),
            [id.as_str()],
            raw,
        )
        .optional()?
        .map(block)
        .transpose()
}

/// Every block in force (`listActiveBlocks`): not superseded, of a live
/// version of a live plan, in `(start_at, id)` order. The reference reads
/// them in no particular order; a fixed one keeps a plan's input, and so the
/// plan, the same for the same data.
pub fn list_active(connection: &Connection) -> Result<Vec<ActiveBlock>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {COLUMNS}, v.plan_id
           FROM schedule_block b
           JOIN plan_version v ON v.id = b.plan_version_id
           JOIN plan p ON p.id = v.plan_id
          WHERE b.status <> 'superseded' AND b.deleted_at IS NULL
            AND v.deleted_at IS NULL AND p.deleted_at IS NULL
          ORDER BY b.start_at, b.id"
    ))?;
    let rows = statement.query_map([], |row| Ok((raw(row)?, row.get::<_, String>(10)?)))?;
    rows.map(|result| {
        let (raw, plan_id) = result?;
        Ok(ActiveBlock {
            block: block(raw)?,
            plan_id: row::id(TABLE, "plan_id", &plan_id)?,
        })
    })
    .collect()
}

/// The blocks in force of one plan, from any of its live versions (as
/// [`list_active`] chooses them), in `(start_at, id)` order.
pub fn in_force_of_plan(
    connection: &Connection,
    plan_id: &Id,
) -> Result<Vec<ScheduleBlock>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {COLUMNS}
           FROM schedule_block b
           JOIN plan_version v ON v.id = b.plan_version_id
          WHERE v.plan_id = ?1
            AND b.status <> 'superseded' AND b.deleted_at IS NULL
            AND v.deleted_at IS NULL
          ORDER BY b.start_at, b.id"
    ))?;
    let rows = statement.query_map([plan_id.as_str()], raw)?;
    rows.map(|result| block(result?)).collect()
}

/// Blocks in force that overlap `[from, to)` (`listScheduleBlocks`), as
/// [`list_active`] chooses them, in `(start_at, id)` order: at most `limit`,
/// strictly after `after` when given.
pub fn list_window(
    connection: &Connection,
    from: Instant,
    to: Instant,
    after: Option<(Instant, &Id)>,
    limit: u32,
) -> Result<Vec<ScheduleBlock>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {COLUMNS}
           FROM schedule_block b
           JOIN plan_version v ON v.id = b.plan_version_id
           JOIN plan p ON p.id = v.plan_id
          WHERE b.status <> 'superseded' AND b.deleted_at IS NULL
            AND v.deleted_at IS NULL AND p.deleted_at IS NULL
            AND b.start_at < ?2 AND b.end_at > ?1
            AND (?3 IS NULL OR b.start_at > ?3 OR (b.start_at = ?3 AND b.id > ?4))
          ORDER BY b.start_at, b.id
          LIMIT ?5"
    ))?;
    let rows = statement.query_map(
        params![
            from.epoch_ms(),
            to.epoch_ms(),
            after.map(|(start_at, _)| start_at.epoch_ms()),
            after.map(|(_, id)| id.as_str()),
            limit,
        ],
        raw,
    )?;
    rows.map(|result| block(result?)).collect()
}

/// The blocks a version made, whatever became of them, in `(start_at, id)`
/// order.
pub fn of_version(
    connection: &Connection,
    plan_version_id: &Id,
) -> Result<Vec<ScheduleBlock>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM schedule_block b
          WHERE b.plan_version_id = ?1 AND b.deleted_at IS NULL
          ORDER BY b.start_at, b.id"
    ))?;
    let rows = statement.query_map([plan_version_id.as_str()], raw)?;
    rows.map(|result| block(result?)).collect()
}

/// The plan a live block belongs to, through a live version; `None` for an
/// unknown or deleted block or version. The plan itself may be deleted.
pub fn plan_of(connection: &Connection, id: &Id) -> Result<Option<Id>, StoreError> {
    connection
        .query_row(
            "SELECT v.plan_id
               FROM schedule_block b
               JOIN plan_version v ON v.id = b.plan_version_id
              WHERE b.id = ?1 AND b.deleted_at IS NULL AND v.deleted_at IS NULL",
            [id.as_str()],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .map(|plan_id| row::id(TABLE, "plan_id", &plan_id))
        .transpose()
}

/// Rewrites what can change of a block: `locked`, `status`, `version` and
/// `updated_at`. Its task and times never change. The caller has checked the
/// version inside the same transaction.
pub fn update(connection: &Connection, block: &ScheduleBlock) -> Result<(), StoreError> {
    let changed = connection.execute(
        "UPDATE schedule_block
            SET locked = ?2, status = ?3, version = ?4, updated_at = ?5
          WHERE id = ?1 AND deleted_at IS NULL",
        params![
            block.id.as_str(),
            block.locked,
            block.status.as_str(),
            block.version.get(),
            block.updated_at.epoch_ms(),
        ],
    )?;
    if changed != 1 {
        return Err(StoreError::Corrupt {
            table: TABLE,
            column: "id",
        });
    }
    Ok(())
}

/// The ids as one JSON array, for `json_each`.
fn id_list(ids: &[Id]) -> String {
    let quoted: Vec<String> = ids.iter().map(|id| format!("\"{id}\"")).collect();
    format!("[{}]", quoted.join(","))
}

/// Supersedes the plan's blocks in force that start at or after `now`, in
/// every version of the plan, each as its next version; returns how many.
/// Locked blocks of the `keep_locked` tasks stay as they are, the same rows:
/// a locked block of a task the plan still has is never moved. A `done`
/// block stays whatever its start: it is history (DECISIONS D35), and an
/// approval that superseded it would write its time again as planned work.
pub fn supersede_future_of_plan(
    connection: &Connection,
    plan_id: &Id,
    now: Instant,
    keep_locked: &[Id],
) -> Result<usize, StoreError> {
    Ok(connection.execute(
        "UPDATE schedule_block
            SET status = 'superseded', version = version + 1, updated_at = ?2
          WHERE plan_version_id IN (SELECT id FROM plan_version WHERE plan_id = ?1)
            AND status NOT IN ('superseded', 'done') AND deleted_at IS NULL AND start_at >= ?2
            AND (locked = 0 OR task_id NOT IN (SELECT value FROM json_each(?3)))",
        params![plan_id.as_str(), now.epoch_ms(), id_list(keep_locked)],
    )?)
}

/// The live plans that have a block in force of one of the `tasks` starting
/// at or after `now` that is not `done`, by id: the plans
/// [`supersede_future_of_tasks`] would change.
pub fn plans_with_future_of_tasks(
    connection: &Connection,
    task_ids: &[Id],
    now: Instant,
) -> Result<Vec<Id>, StoreError> {
    if task_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut statement = connection.prepare_cached(
        "SELECT DISTINCT p.id
           FROM schedule_block b
           JOIN plan_version v ON v.id = b.plan_version_id
           JOIN plan p ON p.id = v.plan_id
          WHERE b.task_id IN (SELECT value FROM json_each(?1))
            AND b.status NOT IN ('superseded', 'done') AND b.deleted_at IS NULL
            AND b.start_at >= ?2
            AND p.deleted_at IS NULL
          ORDER BY p.id",
    )?;
    let rows = statement.query_map(params![id_list(task_ids), now.epoch_ms()], |row| {
        row.get::<_, String>(0)
    })?;
    rows.map(|result| row::id(TABLE, "plan_id", &result?))
        .collect()
}

/// Supersedes the blocks in force of the `tasks` that start at or after
/// `now`, in any plan and locked or not, each as its next version; returns
/// how many. An approval releases the future of deleted tasks this way. A
/// `done` block stays whatever its start (DECISIONS D35).
pub fn supersede_future_of_tasks(
    connection: &Connection,
    task_ids: &[Id],
    now: Instant,
) -> Result<usize, StoreError> {
    if task_ids.is_empty() {
        return Ok(0);
    }
    Ok(connection.execute(
        "UPDATE schedule_block
            SET status = 'superseded', version = version + 1, updated_at = ?2
          WHERE task_id IN (SELECT value FROM json_each(?1))
            AND status NOT IN ('superseded', 'done') AND deleted_at IS NULL
            AND start_at >= ?2",
        params![id_list(task_ids), now.epoch_ms()],
    )?)
}

#[cfg(test)]
pub(crate) mod tests {
    use ohmydate_domain::{
        Instant, Plan, PlanHorizon, PlanScope, PlanStatus, PlanVersion, PlanVersionAuthor, Project,
        ProjectKind, Task, TaskPriority, TaskStatus, Version,
    };

    use super::*;
    use crate::{Store, plans, projects, tasks};

    pub(crate) fn id(suffix: u8) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-2f1d6a0b3c{suffix:02x}")).unwrap()
    }

    pub(crate) fn at(epoch_ms: i64) -> Instant {
        Instant::from_epoch_ms(epoch_ms).unwrap()
    }

    pub(crate) fn sample_plan(suffix: u8) -> Plan {
        Plan {
            id: id(suffix),
            scope: PlanScope::Tasks(vec![id(1)]),
            status: PlanStatus::Draft,
            current_version_id: None,
            availability_version: Version::INITIAL,
            horizon: PlanHorizon {
                start: at(0),
                end: at(86_400_000),
            },
            time_zone: "Asia/Seoul".into(),
            version: Version::INITIAL,
            created_at: at(5),
            updated_at: at(5),
            deleted_at: None,
        }
    }

    pub(crate) fn sample_version(suffix: u8, plan: u8, seq: u32) -> PlanVersion {
        PlanVersion {
            id: id(suffix),
            plan_id: id(plan),
            seq,
            candidate_id: None,
            reason: None,
            created_by: PlanVersionAuthor::User,
            availability_version: Version::INITIAL,
            version: Version::INITIAL,
            created_at: at(6),
            updated_at: at(6),
        }
    }

    fn sample_block(suffix: u8, version: u8, start_min: i64) -> ScheduleBlock {
        ScheduleBlock {
            id: id(suffix),
            plan_version_id: id(version),
            task_id: id(1),
            start_at: at(start_min * 60_000),
            end_at: at((start_min + 30) * 60_000),
            locked: false,
            status: BlockStatus::Planned,
            version: Version::INITIAL,
            created_at: at(7),
            updated_at: at(7),
        }
    }

    /// A store with an Inbox and task `id(1)`.
    pub(crate) fn store_with_task() -> Store {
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
                        splittable: true,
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
    fn active_blocks_leave_out_superseded_deleted_and_deleted_plans_and_come_in_start_order() {
        let store = store_with_task();
        store
            .write(|transaction| -> Result<(), StoreError> {
                plans::insert(transaction, &sample_plan(0x10))?;
                plans::insert(transaction, &sample_plan(0x11))?;
                plans::insert_version(transaction, &sample_version(0x20, 0x10, 1))?;
                plans::insert_version(transaction, &sample_version(0x21, 0x11, 1))?;
                insert(transaction, &sample_block(0x33, 0x20, 120))?;
                insert(transaction, &sample_block(0x31, 0x20, 60))?;
                insert(transaction, &sample_block(0x32, 0x20, 60))?;
                insert(
                    transaction,
                    &ScheduleBlock {
                        status: BlockStatus::Superseded,
                        ..sample_block(0x34, 0x20, 90)
                    },
                )?;
                insert(transaction, &sample_block(0x35, 0x21, 200))?;
                insert(transaction, &sample_block(0x36, 0x20, 300))?;
                transaction.execute(
                    "UPDATE schedule_block SET deleted_at = 9 WHERE id = ?1",
                    [id(0x36).as_str()],
                )?;
                let mut deleted = sample_plan(0x11);
                deleted.deleted_at = Some(at(9));
                plans::update(transaction, &deleted)?;
                Ok(())
            })
            .unwrap();
        let active = store.read(list_active).unwrap();
        let ids: Vec<Id> = active.iter().map(|found| found.block.id.clone()).collect();
        assert_eq!(ids, vec![id(0x31), id(0x32), id(0x33)]);
        assert!(active.iter().all(|found| found.plan_id == id(0x10)));
        assert_eq!(active[0].block, sample_block(0x31, 0x20, 60));
        // A superseded block is still a block, just not in force.
        assert_eq!(
            store.read(|c| get(c, &id(0x34))).unwrap().map(|b| b.status),
            Some(BlockStatus::Superseded)
        );
        assert_eq!(store.read(|c| get(c, &id(0x36))).unwrap(), None);
    }

    fn add_task(store: &Store, suffix: u8) {
        store
            .write(|transaction| {
                let mut task = tasks::get(transaction, &id(1))?.unwrap();
                task.id = id(suffix);
                tasks::insert(transaction, &task)
            })
            .unwrap();
    }

    fn status_of(store: &Store, suffix: u8) -> (BlockStatus, u32, i64) {
        let found = store.read(|c| get(c, &id(suffix))).unwrap().unwrap();
        (
            found.status,
            found.version.get(),
            found.updated_at.epoch_ms(),
        )
    }

    /// Two plans with a version each (`0x20` of plan `0x10`, `0x21` of
    /// `0x11`) and a second version `0x22` of plan `0x10`; tasks 1 and 2.
    fn two_plans() -> Store {
        let store = store_with_task();
        add_task(&store, 2);
        store
            .write(|transaction| -> Result<(), StoreError> {
                plans::insert(transaction, &sample_plan(0x10))?;
                plans::insert(transaction, &sample_plan(0x11))?;
                plans::insert_version(transaction, &sample_version(0x20, 0x10, 1))?;
                plans::insert_version(transaction, &sample_version(0x21, 0x11, 1))?;
                plans::insert_version(transaction, &sample_version(0x22, 0x10, 2))
            })
            .unwrap();
        store
    }

    #[test]
    fn superseding_a_plans_future_keeps_its_past_and_the_locked_blocks_of_kept_tasks() {
        let store = two_plans();
        let locked = |block: ScheduleBlock| ScheduleBlock {
            locked: true,
            ..block
        };
        let of_task = |block: ScheduleBlock, task: u8| ScheduleBlock {
            task_id: id(task),
            ..block
        };
        store
            .write(|transaction| -> Result<(), StoreError> {
                insert(transaction, &sample_block(0x30, 0x20, 0))?; // past
                insert(transaction, &sample_block(0x31, 0x20, 60))?; // future
                insert(transaction, &locked(sample_block(0x32, 0x22, 120)))?; // kept
                insert(
                    transaction,
                    &of_task(locked(sample_block(0x33, 0x22, 180)), 2),
                )?;
                insert(
                    transaction,
                    &ScheduleBlock {
                        status: BlockStatus::Superseded,
                        ..sample_block(0x34, 0x20, 240)
                    },
                )?;
                insert(transaction, &sample_block(0x35, 0x21, 300))?; // other plan
                Ok(())
            })
            .unwrap();
        let now = at(60 * 60_000);
        let changed = store
            .write(|t| supersede_future_of_plan(t, &id(0x10), now, &[id(1)]))
            .unwrap();
        assert_eq!(changed, 2);
        assert_eq!(status_of(&store, 0x30), (BlockStatus::Planned, 1, 7));
        // Starting exactly now is the future.
        assert_eq!(
            status_of(&store, 0x31),
            (BlockStatus::Superseded, 2, now.epoch_ms())
        );
        assert_eq!(status_of(&store, 0x32), (BlockStatus::Planned, 1, 7));
        // Locked, but its task is not one the plan keeps.
        assert_eq!(
            status_of(&store, 0x33),
            (BlockStatus::Superseded, 2, now.epoch_ms())
        );
        // Already superseded blocks and other plans' blocks are left alone.
        assert_eq!(status_of(&store, 0x34), (BlockStatus::Superseded, 1, 7));
        assert_eq!(status_of(&store, 0x35), (BlockStatus::Planned, 1, 7));
        // With no task to keep, locked blocks go too.
        assert_eq!(
            store
                .write(|t| supersede_future_of_plan(t, &id(0x10), at(0), &[]))
                .unwrap(),
            2
        );
        assert_eq!(status_of(&store, 0x32).0, BlockStatus::Superseded);
    }

    // DECISIONS D35: a block a focus finished ahead of its start is history.
    // Neither an approval of its plan nor the release of its task's future
    // touches it, locked or not.
    #[test]
    fn a_done_block_ahead_is_never_superseded() {
        let store = two_plans();
        let done = |block: ScheduleBlock| ScheduleBlock {
            status: BlockStatus::Done,
            version: Version::new(2).unwrap(),
            ..block
        };
        store
            .write(|transaction| -> Result<(), StoreError> {
                insert(transaction, &sample_block(0x30, 0x20, 60))?; // planned
                insert(transaction, &done(sample_block(0x31, 0x20, 120)))?;
                insert(
                    transaction,
                    &ScheduleBlock {
                        locked: true,
                        ..done(sample_block(0x32, 0x22, 180))
                    },
                )?;
                insert(transaction, &done(sample_block(0x33, 0x21, 240)))?; // other plan
                Ok(())
            })
            .unwrap();
        let now = at(30 * 60_000);
        assert_eq!(
            store
                .write(|t| supersede_future_of_plan(t, &id(0x10), now, &[]))
                .unwrap(),
            1
        );
        assert_eq!(status_of(&store, 0x30).0, BlockStatus::Superseded);
        assert_eq!(status_of(&store, 0x31), (BlockStatus::Done, 2, 7));
        assert_eq!(status_of(&store, 0x32), (BlockStatus::Done, 2, 7));
        // Only done blocks of the task are left ahead: nothing to release, and
        // no plan has a version to move.
        assert!(
            store
                .read(|c| plans_with_future_of_tasks(c, &[id(1)], now))
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store
                .write(|t| supersede_future_of_tasks(t, &[id(1)], now))
                .unwrap(),
            0
        );
        for block in [0x31, 0x32, 0x33] {
            assert_eq!(
                status_of(&store, block),
                (BlockStatus::Done, 2, 7),
                "{block}"
            );
        }
    }

    #[test]
    fn superseding_tasks_reaches_their_future_blocks_in_every_plan() {
        let store = two_plans();
        store
            .write(|transaction| -> Result<(), StoreError> {
                insert(transaction, &sample_block(0x30, 0x20, 0))?;
                insert(
                    transaction,
                    &ScheduleBlock {
                        locked: true,
                        ..sample_block(0x31, 0x20, 60)
                    },
                )?;
                insert(transaction, &sample_block(0x32, 0x21, 120))?;
                insert(
                    transaction,
                    &ScheduleBlock {
                        task_id: id(2),
                        ..sample_block(0x33, 0x21, 180)
                    },
                )
            })
            .unwrap();
        let now = at(30 * 60_000);
        let plan_of_block = |block: u8| store.read(|c| plan_of(c, &id(block))).unwrap().unwrap();
        let mut both = vec![plan_of_block(0x31), plan_of_block(0x32)];
        both.sort();
        assert_ne!(both[0], both[1]);
        assert_eq!(
            store
                .read(|c| plans_with_future_of_tasks(c, &[id(1)], now))
                .unwrap(),
            both
        );
        assert_eq!(
            store
                .read(|c| plans_with_future_of_tasks(c, &[id(2)], now))
                .unwrap(),
            [plan_of_block(0x33)]
        );
        assert!(
            store
                .read(|c| plans_with_future_of_tasks(c, &[], now))
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store
                .write(|t| supersede_future_of_tasks(t, &[], now))
                .unwrap(),
            0
        );
        assert_eq!(
            store
                .write(|t| supersede_future_of_tasks(t, &[id(1)], now))
                .unwrap(),
            2
        );
        assert!(
            store
                .read(|c| plans_with_future_of_tasks(c, &[id(1)], now))
                .unwrap()
                .is_empty(),
            "nothing left to release"
        );
        assert_eq!(status_of(&store, 0x30).0, BlockStatus::Planned);
        assert_eq!(status_of(&store, 0x31).0, BlockStatus::Superseded);
        assert_eq!(status_of(&store, 0x32).0, BlockStatus::Superseded);
        assert_eq!(status_of(&store, 0x33).0, BlockStatus::Planned);
    }

    #[test]
    fn a_plans_blocks_in_force_come_from_every_live_version_of_it_in_start_order() {
        let store = two_plans();
        store
            .write(|transaction| -> Result<(), StoreError> {
                insert(transaction, &sample_block(0x30, 0x22, 120))?;
                insert(transaction, &sample_block(0x31, 0x20, 60))?;
                insert(transaction, &sample_block(0x32, 0x20, 0))?;
                insert(
                    transaction,
                    &ScheduleBlock {
                        status: BlockStatus::Superseded,
                        ..sample_block(0x33, 0x22, 30)
                    },
                )?;
                insert(
                    transaction,
                    &ScheduleBlock {
                        status: BlockStatus::Done,
                        ..sample_block(0x34, 0x20, 200)
                    },
                )?;
                insert(transaction, &sample_block(0x35, 0x21, 90))?; // other plan
                insert(transaction, &sample_block(0x36, 0x20, 300))?;
                transaction.execute(
                    "UPDATE schedule_block SET deleted_at = 9 WHERE id = ?1",
                    [id(0x36).as_str()],
                )?;
                Ok(())
            })
            .unwrap();
        let ids = |plan: u8| -> Vec<Id> {
            store
                .read(|c| in_force_of_plan(c, &id(plan)))
                .unwrap()
                .into_iter()
                .map(|block| block.id)
                .collect()
        };
        assert_eq!(ids(0x10), vec![id(0x32), id(0x31), id(0x30), id(0x34)]);
        assert_eq!(ids(0x11), vec![id(0x35)]);
        assert_eq!(ids(0x12), Vec::<Id>::new());
        assert_eq!(
            store.read(|c| in_force_of_plan(c, &id(0x10))).unwrap()[0],
            sample_block(0x32, 0x20, 0)
        );
        // The blocks of a deleted version are not in force.
        store
            .write(|transaction| -> Result<usize, StoreError> {
                Ok(transaction.execute(
                    "UPDATE plan_version SET deleted_at = 9 WHERE id = ?1",
                    [id(0x22).as_str()],
                )?)
            })
            .unwrap();
        assert_eq!(ids(0x10), vec![id(0x32), id(0x31), id(0x34)]);
    }

    #[test]
    fn a_window_lists_the_blocks_in_force_that_meet_it_after_a_position() {
        let store = two_plans();
        store
            .write(|transaction| -> Result<(), StoreError> {
                insert(transaction, &sample_block(0x30, 0x20, 0))?; // [0, 30)
                insert(transaction, &sample_block(0x31, 0x20, 60))?; // [60, 90)
                insert(transaction, &sample_block(0x32, 0x21, 60))?; // same start
                insert(transaction, &sample_block(0x33, 0x22, 120))?; // [120, 150)
                insert(
                    transaction,
                    &ScheduleBlock {
                        status: BlockStatus::Superseded,
                        ..sample_block(0x34, 0x20, 70)
                    },
                )?;
                insert(transaction, &sample_block(0x35, 0x20, 80))?;
                transaction.execute(
                    "UPDATE schedule_block SET deleted_at = 9 WHERE id = ?1",
                    [id(0x35).as_str()],
                )?;
                Ok(())
            })
            .unwrap();
        let minute = |m: i64| at(m * 60_000);
        let ids = |from: i64, to: i64, after: Option<(i64, u8)>, limit: u32| -> Vec<Id> {
            let after = after.map(|(start, suffix)| (minute(start), id(suffix)));
            store
                .read(|c| {
                    list_window(
                        c,
                        minute(from),
                        minute(to),
                        after.as_ref().map(|(start, id)| (*start, id)),
                        limit,
                    )
                })
                .unwrap()
                .into_iter()
                .map(|block| block.id)
                .collect()
        };
        assert_eq!(
            ids(0, 200, None, 10),
            [id(0x30), id(0x31), id(0x32), id(0x33)]
        );
        // Touching an end is not meeting; crossing a start is.
        assert_eq!(ids(30, 60, None, 10), Vec::<Id>::new());
        assert_eq!(ids(29, 61, None, 10), [id(0x30), id(0x31), id(0x32)]);
        assert_eq!(ids(0, 200, None, 2), [id(0x30), id(0x31)]);
        assert_eq!(ids(0, 200, Some((60, 0x31)), 10), [id(0x32), id(0x33)]);
        assert_eq!(ids(0, 200, Some((60, 0x32)), 10), [id(0x33)]);
        // A deleted plan's blocks are not listed.
        store
            .write(|t| {
                let mut plan = plans::get(t, &id(0x11))?.unwrap();
                plan.deleted_at = Some(at(9));
                plans::update(t, &plan)
            })
            .unwrap();
        assert_eq!(ids(0, 200, None, 10), [id(0x30), id(0x31), id(0x33)]);
    }

    #[test]
    fn a_block_changes_its_state_never_its_times_and_knows_its_plan() {
        let store = two_plans();
        store
            .write(|transaction| -> Result<(), StoreError> {
                insert(transaction, &sample_block(0x31, 0x22, 60))?;
                insert(transaction, &sample_block(0x30, 0x22, 0))?;
                insert(transaction, &sample_block(0x32, 0x21, 120))
            })
            .unwrap();
        let changed = ScheduleBlock {
            locked: true,
            status: BlockStatus::Done,
            version: Version::INITIAL.next(),
            updated_at: at(99),
            // Times are not rewritten.
            start_at: at(1),
            ..sample_block(0x30, 0x22, 0)
        };
        store.write(|t| update(t, &changed)).unwrap();
        assert_eq!(
            store.read(|c| get(c, &id(0x30))).unwrap(),
            Some(ScheduleBlock {
                start_at: at(0),
                ..changed
            })
        );
        assert!(matches!(
            store.write(|t| update(t, &sample_block(0x39, 0x22, 0))),
            Err(StoreError::Corrupt { .. })
        ));

        let in_order: Vec<Id> = store
            .read(|c| of_version(c, &id(0x22)))
            .unwrap()
            .into_iter()
            .map(|block| block.id)
            .collect();
        assert_eq!(in_order, [id(0x30), id(0x31)]);
        assert_eq!(
            store.read(|c| plan_of(c, &id(0x30))).unwrap(),
            Some(id(0x10))
        );
        assert_eq!(
            store.read(|c| plan_of(c, &id(0x32))).unwrap(),
            Some(id(0x11))
        );
        assert_eq!(store.read(|c| plan_of(c, &id(0x39))).unwrap(), None);
        store
            .write(|t| {
                t.execute(
                    "UPDATE plan_version SET deleted_at = 9 WHERE id = ?1",
                    [id(0x21).as_str()],
                )
                .map_err(StoreError::from)
            })
            .unwrap();
        assert_eq!(store.read(|c| plan_of(c, &id(0x32))).unwrap(), None);
        // Every version counts toward the next seq, deleted ones too.
        assert_eq!(store.read(|c| plans::next_seq(c, &id(0x10))).unwrap(), 3);
        assert_eq!(store.read(|c| plans::next_seq(c, &id(0x11))).unwrap(), 2);
        assert_eq!(store.read(|c| plans::next_seq(c, &id(0x12))).unwrap(), 1);
    }

    #[test]
    fn the_schema_refuses_impossible_blocks() {
        let store = store_with_task();
        store
            .write(|transaction| -> Result<(), StoreError> {
                plans::insert(transaction, &sample_plan(0x10))?;
                plans::insert_version(transaction, &sample_version(0x20, 0x10, 1))
            })
            .unwrap();
        for bad in [
            ScheduleBlock {
                end_at: at(60 * 60_000),
                ..sample_block(0x30, 0x20, 60)
            },
            ScheduleBlock {
                task_id: id(9),
                ..sample_block(0x30, 0x20, 60)
            },
            sample_block(0x30, 0x29, 60),
        ] {
            assert!(
                store
                    .write(|transaction| insert(transaction, &bad))
                    .is_err(),
                "{bad:?}"
            );
        }
    }
}
