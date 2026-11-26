//! The SQL of device sync's repair (PHASE5-PLAN §2.5, task A23).
//!
//! A sync round writes the rows it pulled from the server over this
//! device's own. Every row then holds a state some device had, but the file
//! as a whole can break a rule that spans rows: two rows in one unique
//! place, two blocks in force sharing time, a dependency cycle. Which row
//! gives way is the app's rule (`ohmydate_app::sync_repair`); this module
//! reads the rows the rule looks at and writes what it decides.
//!
//! A partial unique index cannot be deferred, and a round cannot write its
//! rows in an order that keeps one: the server may have swapped two rows'
//! places, and a merged row can take its place from either side. So the
//! round suspends the indexes of [`PLACES`] while it writes ([`suspend`]),
//! the app settles every contested place, and [`restore`] builds the
//! indexes again from their own SQL, which fails if a place is still
//! contested. Table-level `UNIQUE` constraints cannot be dropped: the rows
//! that could break one are set aside first ([`set_aside_versions`],
//! [`take_suppressions`]).

use ohmydate_domain::{BlockStatus, Id, Instant};
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, params};

use crate::{StoreError, row};

/// A unique place only some rows claim, kept by a partial unique index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    /// The index that keeps the place.
    pub index: &'static str,
    pub table: &'static str,
    /// The columns whose values name one place.
    pub key: &'static [&'static str],
    /// The index's condition: which rows claim a place.
    pub claimed_by: &'static str,
    /// Every column a claim depends on, the key's first.
    pub columns: &'static [&'static str],
}

/// The partial unique indexes a round suspends, in the order the repair
/// settles them (the Inbox first: settling it moves tasks).
///
/// Left out: `commitment_event_google_ref_unique` and
/// `calendar_day_event_external_ref_unique`, whose external references only
/// a Google import writes, and that import is not part of the fork (U19).
pub const PLACES: &[Place] = &[
    Place {
        index: "project_inbox_unique",
        table: "project",
        key: &["kind"],
        claimed_by: "kind = 'inbox' AND deleted_at IS NULL",
        columns: &["kind", "deleted_at"],
    },
    Place {
        index: "task_goal_position_unique",
        table: "task",
        key: &["goal_id", "goal_position"],
        claimed_by: "goal_id IS NOT NULL",
        columns: &["goal_id", "goal_position"],
    },
    Place {
        index: "estimate_current_unique",
        table: "estimate",
        key: &["task_id"],
        claimed_by: "is_current = 1 AND deleted_at IS NULL",
        columns: &["task_id", "is_current", "deleted_at"],
    },
    Place {
        index: "plan_candidate_position_unique",
        table: "plan_candidate",
        key: &["plan_id", "position"],
        claimed_by: "deleted_at IS NULL",
        columns: &["plan_id", "position", "deleted_at"],
    },
    Place {
        index: "work_session_one_active",
        table: "work_session",
        key: &["state"],
        claimed_by: "state = 'active' AND deleted_at IS NULL",
        columns: &["state", "deleted_at"],
    },
    Place {
        index: "task_completion_review_session_unique",
        table: "task_completion_review",
        key: &["session_id"],
        claimed_by: "deleted_at IS NULL",
        columns: &["session_id", "deleted_at"],
    },
    Place {
        index: "replan_proposal_pending_reason_unique",
        table: "replan_proposal",
        key: &["plan_id", "reason_code"],
        claimed_by: "state = 'pending' AND deleted_at IS NULL",
        columns: &["plan_id", "reason_code", "state", "deleted_at"],
    },
    Place {
        index: "context_document_promoted_task_unique",
        table: "context_document",
        key: &["source_task_id"],
        claimed_by: "source = 'task_description' AND deleted_at IS NULL",
        columns: &["source_task_id", "source", "deleted_at"],
    },
    Place {
        index: "document_link_unique",
        table: "document_link",
        key: &["document_id", "target_kind", "target_id"],
        claimed_by: "deleted_at IS NULL",
        columns: &["document_id", "target_kind", "target_id", "deleted_at"],
    },
    Place {
        index: "note_ai_usage_run_document_unique",
        table: "note_ai_usage",
        key: &["agent_run_id", "document_id"],
        claimed_by: "deleted_at IS NULL",
        columns: &["agent_run_id", "document_id", "deleted_at"],
    },
];

/// The values of a row's claim columns ([`Place::columns`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Claim(Vec<Value>);

/// A row that claims a place another row claims too.
#[derive(Debug, Clone, PartialEq)]
pub struct Contender {
    pub id: Id,
    pub claim: Claim,
}

/// A suspended index and the SQL that builds it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suspended {
    name: String,
    sql: String,
}

fn corrupt(table: &'static str, column: &'static str) -> StoreError {
    StoreError::Corrupt { table, column }
}

/// Drops the indexes of `places` for the rest of the transaction and
/// returns what [`restore`] needs to build them again.
pub fn suspend(connection: &Connection, places: &[Place]) -> Result<Vec<Suspended>, StoreError> {
    let mut suspended = Vec::with_capacity(places.len());
    for place in places {
        let sql: Option<String> = connection
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE type = 'index' AND name = ?1",
                [place.index],
                |row| row.get(0),
            )
            .optional()?;
        let sql = sql.ok_or_else(|| corrupt("sqlite_schema", "sql"))?;
        connection.execute_batch(&format!("DROP INDEX {}", place.index))?;
        suspended.push(Suspended {
            name: place.index.to_owned(),
            sql,
        });
    }
    Ok(suspended)
}

/// Builds the suspended indexes again from their own SQL. Fails, with
/// SQLite's constraint error, while two rows still claim one place.
pub fn restore(connection: &Connection, suspended: &[Suspended]) -> Result<(), StoreError> {
    for index in suspended {
        connection.execute_batch(&index.sql)?;
    }
    Ok(())
}

/// The names of the suspended indexes, in suspension order.
#[must_use]
pub fn suspended_names(suspended: &[Suspended]) -> Vec<&str> {
    suspended.iter().map(|index| index.name.as_str()).collect()
}

/// The claim columns of row `id`; `None` when the table has no such row.
pub fn claim(connection: &Connection, place: &Place, id: &Id) -> Result<Option<Claim>, StoreError> {
    let columns = place.columns.join(", ");
    let width = place.columns.len();
    connection
        .query_row(
            &format!("SELECT {columns} FROM {} WHERE id = ?1", place.table),
            [id.as_str()],
            |row| (0..width).map(|index| row.get::<_, Value>(index)).collect(),
        )
        .optional()
        .map(|found| found.map(Claim))
        .map_err(StoreError::from)
}

/// Every place of `place` that two or more rows claim, each with its
/// claimants by id; places in key order.
pub fn contested(
    connection: &Connection,
    place: &Place,
) -> Result<Vec<Vec<Contender>>, StoreError> {
    let columns = place.columns.join(", ");
    let key = place.key.join(", ");
    let width = place.columns.len();
    let mut statement = connection.prepare(&format!(
        "SELECT * FROM (
           SELECT id, {columns}, count(*) OVER (PARTITION BY {key}) AS claimants
             FROM {} WHERE {}
         ) WHERE claimants > 1
         ORDER BY {key}, id",
        place.table, place.claimed_by
    ))?;
    let rows = statement.query_map([], |row| {
        let id: String = row.get(0)?;
        let claim: Vec<Value> = (1..=width)
            .map(|index| row.get::<_, Value>(index))
            .collect::<Result<_, _>>()?;
        Ok((id, claim))
    })?;
    let mut places: Vec<Vec<Contender>> = Vec::new();
    for found in rows {
        let (id, claim) = found?;
        let contender = Contender {
            id: row::id(place.table, "id", &id)?,
            claim: Claim(claim),
        };
        let same_place = places
            .last()
            .and_then(|group| group.first())
            .is_some_and(|first| {
                first.claim.0[..place.key.len()] == contender.claim.0[..place.key.len()]
            });
        match places.last_mut() {
            Some(group) if same_place => group.push(contender),
            _ => places.push(vec![contender]),
        }
    }
    Ok(places)
}

/// Soft-deletes a live row of `table` at its next version; returns whether
/// it changed. A row is never deleted before it was created.
pub fn soft_delete(
    connection: &Connection,
    table: &'static str,
    id: &Id,
    now: Instant,
) -> Result<bool, StoreError> {
    Ok(connection.execute(
        &format!(
            "UPDATE {table}
                SET deleted_at = max(?2, created_at), version = version + 1, updated_at = ?2
              WHERE id = ?1 AND deleted_at IS NULL"
        ),
        params![id.as_str(), now.epoch_ms()],
    )? == 1)
}

/// Moves a task to the end of its goal, at its next version.
pub fn move_to_goal_end(
    connection: &Connection,
    task_id: &Id,
    now: Instant,
) -> Result<bool, StoreError> {
    Ok(connection.execute(
        "UPDATE task
            SET goal_position = (SELECT max(other.goal_position) + 1 FROM task AS other
                                  WHERE other.goal_id = task.goal_id),
                version = version + 1, updated_at = ?2
          WHERE id = ?1 AND goal_id IS NOT NULL",
        params![task_id.as_str(), now.epoch_ms()],
    )? == 1)
}

/// Marks a pending replan proposal `expired` at its next version.
pub fn expire_proposal(connection: &Connection, id: &Id, now: Instant) -> Result<bool, StoreError> {
    Ok(connection.execute(
        "UPDATE replan_proposal
            SET state = 'expired', version = version + 1, updated_at = ?2
          WHERE id = ?1 AND state = 'pending' AND deleted_at IS NULL",
        params![id.as_str(), now.epoch_ms()],
    )? == 1)
}

/// Moves the live tasks of project `from` to project `to`, each at its
/// next version; returns their ids in id order.
pub fn move_tasks(
    connection: &Connection,
    from: &Id,
    to: &Id,
    now: Instant,
) -> Result<Vec<Id>, StoreError> {
    let moved = {
        let mut statement = connection.prepare_cached(
            "SELECT id FROM task WHERE project_id = ?1 AND deleted_at IS NULL ORDER BY id",
        )?;
        let rows = statement.query_map([from.as_str()], |row| row.get::<_, String>(0))?;
        rows.map(|found| row::id("task", "id", &found?))
            .collect::<Result<Vec<Id>, StoreError>>()?
    };
    connection.execute(
        "UPDATE task SET project_id = ?2, version = version + 1, updated_at = ?3
          WHERE project_id = ?1 AND deleted_at IS NULL",
        params![from.as_str(), to.as_str(), now.epoch_ms()],
    )?;
    Ok(moved)
}

/// What a set-aside plan version's sequence number was.
pub const SET_ASIDE_SEQ: i64 = 1_000_000_000;

/// A plan version moved out of the way of the versions a round writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetAside {
    pub id: Id,
    pub plan_id: Id,
    pub seq: u32,
}

/// Moves the `ids` plan versions (those that exist) to sequence numbers
/// no written version can have, so `UNIQUE (plan_id, seq)` cannot refuse
/// a version the round writes; [`place_version`] gives each its place
/// after. Returns them by plan, then sequence number.
pub fn set_aside_versions(
    connection: &Connection,
    ids: &[Id],
) -> Result<Vec<SetAside>, StoreError> {
    let mut aside = Vec::new();
    for id in ids {
        let found: Option<(String, i64)> = connection
            .query_row(
                "SELECT plan_id, seq FROM plan_version WHERE id = ?1 AND seq < ?2",
                params![id.as_str(), SET_ASIDE_SEQ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((plan_id, seq)) = found else {
            continue;
        };
        connection.execute(
            "UPDATE plan_version SET seq = seq + ?2 WHERE id = ?1",
            params![id.as_str(), SET_ASIDE_SEQ],
        )?;
        aside.push(SetAside {
            id: id.clone(),
            plan_id: row::id("plan_version", "plan_id", &plan_id)?,
            seq: u32::try_from(seq).map_err(|_| corrupt("plan_version", "seq"))?,
        });
    }
    aside.sort_by(|left, right| {
        (&left.plan_id, left.seq, &left.id).cmp(&(&right.plan_id, right.seq, &right.id))
    });
    Ok(aside)
}

/// Gives each of the `aside` versions that is still set aside its own
/// sequence number back, unchanged: the round wrote the others.
pub fn put_back_versions(connection: &Connection, aside: &[SetAside]) -> Result<(), StoreError> {
    for version in aside {
        connection.execute(
            "UPDATE plan_version SET seq = ?2 WHERE id = ?1 AND seq >= ?3",
            params![version.id.as_str(), version.seq, SET_ASIDE_SEQ],
        )?;
    }
    Ok(())
}

/// The highest sequence number of the plan's versions that are not set
/// aside; 0 when there is none.
pub fn max_seq(connection: &Connection, plan_id: &Id) -> Result<u32, StoreError> {
    let max: i64 = connection.query_row(
        "SELECT coalesce(max(seq), 0) FROM plan_version WHERE plan_id = ?1 AND seq < ?2",
        params![plan_id.as_str(), SET_ASIDE_SEQ],
        |row| row.get(0),
    )?;
    u32::try_from(max).map_err(|_| corrupt("plan_version", "seq"))
}

/// Whether a version of the plan holds sequence number `seq`.
pub fn seq_taken(connection: &Connection, plan_id: &Id, seq: u32) -> Result<bool, StoreError> {
    Ok(connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM plan_version WHERE plan_id = ?1 AND seq = ?2)",
        params![plan_id.as_str(), seq],
        |row| row.get(0),
    )?)
}

/// Gives a set-aside version sequence number `seq`: its own again
/// (`changed_at` `None`, the row as it was), or a new one at its next
/// version.
pub fn place_version(
    connection: &Connection,
    id: &Id,
    seq: u32,
    changed_at: Option<Instant>,
) -> Result<(), StoreError> {
    let changed = match changed_at {
        None => connection.execute(
            "UPDATE plan_version SET seq = ?2 WHERE id = ?1",
            params![id.as_str(), seq],
        )?,
        Some(now) => connection.execute(
            "UPDATE plan_version SET seq = ?2, version = version + 1, updated_at = ?3
              WHERE id = ?1",
            params![id.as_str(), seq, now.epoch_ms()],
        )?,
    };
    if changed != 1 {
        return Err(corrupt("plan_version", "id"));
    }
    Ok(())
}

/// The plan a version belongs to names it as current.
pub fn current_version(connection: &Connection, plan_id: &Id) -> Result<Option<Id>, StoreError> {
    let current: Option<Option<String>> = connection
        .query_row(
            "SELECT current_version_id FROM plan WHERE id = ?1",
            [plan_id.as_str()],
            |row| row.get(0),
        )
        .optional()?;
    current
        .flatten()
        .map(|id| row::id("plan", "current_version_id", &id))
        .transpose()
}

/// A replan suppression taken out of the file while a round writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakenSuppression {
    pub id: Id,
    plan_id: String,
    reason_code: String,
    until: i64,
    created_at: i64,
    updated_at: i64,
    version: i64,
    deleted_at: Option<i64>,
}

/// Takes the `ids` suppressions (those that exist) out of the file, so
/// `UNIQUE (plan_id, reason_code)` cannot refuse one the round writes;
/// [`put_back_suppression`] writes each back unless the place is taken.
pub fn take_suppressions(
    connection: &Connection,
    ids: &[Id],
) -> Result<Vec<TakenSuppression>, StoreError> {
    let mut taken = Vec::new();
    for id in ids {
        let found = connection
            .query_row(
                "SELECT plan_id, reason_code, until, created_at, updated_at, version, deleted_at
                   FROM replan_suppression WHERE id = ?1",
                [id.as_str()],
                |row| {
                    Ok(TakenSuppression {
                        id: id.clone(),
                        plan_id: row.get(0)?,
                        reason_code: row.get(1)?,
                        until: row.get(2)?,
                        created_at: row.get(3)?,
                        updated_at: row.get(4)?,
                        version: row.get(5)?,
                        deleted_at: row.get(6)?,
                    })
                },
            )
            .optional()?;
        if let Some(found) = found {
            connection.execute(
                "DELETE FROM replan_suppression WHERE id = ?1",
                [id.as_str()],
            )?;
            taken.push(found);
        }
    }
    Ok(taken)
}

/// Writes a taken suppression back as it was; `false`, writing nothing,
/// when another row holds its plan and reason now.
pub fn put_back_suppression(
    connection: &Connection,
    taken: &TakenSuppression,
) -> Result<bool, StoreError> {
    let held: bool = connection.query_row(
        "SELECT EXISTS (SELECT 1 FROM replan_suppression WHERE plan_id = ?1 AND reason_code = ?2)",
        params![taken.plan_id, taken.reason_code],
        |row| row.get(0),
    )?;
    if held {
        return Ok(false);
    }
    connection.execute(
        "INSERT INTO replan_suppression
                (id, plan_id, reason_code, until, created_at, updated_at, version, deleted_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            taken.id.as_str(),
            taken.plan_id,
            taken.reason_code,
            taken.until,
            taken.created_at,
            taken.updated_at,
            taken.version,
            taken.deleted_at,
        ],
    )?;
    Ok(true)
}

/// A block's time and whether it is in force (not superseded, not
/// deleted), as a round's repair compares them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockState {
    pub start_at: i64,
    pub end_at: i64,
    pub status: BlockStatus,
    pub in_force: bool,
}

/// The state of block `id`, deleted or not; `None` without such a row.
pub fn block_state(connection: &Connection, id: &Id) -> Result<Option<BlockState>, StoreError> {
    connection
        .query_row(
            "SELECT start_at, end_at, status, deleted_at IS NULL FROM schedule_block WHERE id = ?1",
            [id.as_str()],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, bool>(3)?,
                ))
            },
        )
        .optional()?
        .map(|(start_at, end_at, status, live)| {
            let status =
                BlockStatus::parse(&status).ok_or_else(|| corrupt("schedule_block", "status"))?;
            Ok(BlockState {
                start_at,
                end_at,
                status,
                in_force: live && status != BlockStatus::Superseded,
            })
        })
        .transpose()
}

/// A block in force (not superseded, not deleted, whatever its plan), with
/// the plan of its version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockInForce {
    pub id: Id,
    pub plan_id: Id,
    pub start_at: Instant,
    pub end_at: Instant,
    pub status: BlockStatus,
}

fn block_in_force(found: (String, String, i64, i64, String)) -> Result<BlockInForce, StoreError> {
    let (id, plan_id, start_at, end_at, status) = found;
    Ok(BlockInForce {
        id: row::id("schedule_block", "id", &id)?,
        plan_id: row::id("plan_version", "plan_id", &plan_id)?,
        start_at: row::instant("schedule_block", "start_at", start_at)?,
        end_at: row::instant("schedule_block", "end_at", end_at)?,
        status: BlockStatus::parse(&status).ok_or_else(|| corrupt("schedule_block", "status"))?,
    })
}

fn blocks_in_force(
    connection: &Connection,
    condition: &str,
    parameters: impl rusqlite::Params,
) -> Result<Vec<BlockInForce>, StoreError> {
    let mut statement = connection.prepare(&format!(
        "SELECT b.id, v.plan_id, b.start_at, b.end_at, b.status
           FROM schedule_block b
           JOIN plan_version v ON v.id = b.plan_version_id
          WHERE b.status <> 'superseded' AND b.deleted_at IS NULL AND ({condition})
          ORDER BY b.start_at, b.id"
    ))?;
    let rows = statement.query_map(parameters, |row| {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
        ))
    })?;
    rows.map(|found| block_in_force(found?)).collect()
}

/// Every block in force, as [`crate::invariants::check`] counts them, in
/// `(start_at, id)` order.
pub fn in_force(connection: &Connection) -> Result<Vec<BlockInForce>, StoreError> {
    blocks_in_force(connection, "1", [])
}

/// The blocks in force of the `versions` that are not `done`.
pub fn unfinished_of_versions(
    connection: &Connection,
    versions: &[Id],
) -> Result<Vec<BlockInForce>, StoreError> {
    let ids: Vec<String> = versions.iter().map(|id| format!("\"{id}\"")).collect();
    blocks_in_force(
        connection,
        "b.status <> 'done' AND b.plan_version_id IN (SELECT value FROM json_each(?1))",
        [format!("[{}]", ids.join(","))],
    )
}

/// The blocks in force that are not `done` and start at or after `now`,
/// of tasks that are done or deleted (DECISIONS D29).
pub fn future_of_finished_tasks(
    connection: &Connection,
    now: Instant,
) -> Result<Vec<BlockInForce>, StoreError> {
    blocks_in_force(
        connection,
        "b.status <> 'done' AND b.start_at >= ?1
         AND b.task_id IN (SELECT id FROM task WHERE status = 'done' OR deleted_at IS NOT NULL)",
        [now.epoch_ms()],
    )
}

/// Supersedes a block in force at its next version; returns whether it
/// changed.
pub fn supersede_block(connection: &Connection, id: &Id, now: Instant) -> Result<bool, StoreError> {
    Ok(connection.execute(
        "UPDATE schedule_block SET status = 'superseded', version = version + 1, updated_at = ?2
          WHERE id = ?1 AND status <> 'superseded' AND deleted_at IS NULL",
        params![id.as_str(), now.epoch_ms()],
    )? == 1)
}

/// Makes a superseded live block `done` again at its next version; returns
/// whether it changed.
pub fn finish_block_again(
    connection: &Connection,
    id: &Id,
    now: Instant,
) -> Result<bool, StoreError> {
    Ok(connection.execute(
        "UPDATE schedule_block SET status = 'done', version = version + 1, updated_at = ?2
          WHERE id = ?1 AND status = 'superseded' AND deleted_at IS NULL",
        params![id.as_str(), now.epoch_ms()],
    )? == 1)
}

/// A dependency edge and whether its two tasks are live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edge {
    pub task_id: Id,
    pub depends_on_task_id: Id,
    pub task_live: bool,
    pub depends_on_live: bool,
}

/// Every dependency edge, by task then dependency.
pub fn edges(connection: &Connection) -> Result<Vec<Edge>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT d.task_id, d.depends_on_task_id, t.deleted_at IS NULL, u.deleted_at IS NULL
           FROM task_dependency d
           JOIN task t ON t.id = d.task_id
           JOIN task u ON u.id = d.depends_on_task_id
          ORDER BY d.task_id, d.depends_on_task_id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, bool>(2)?,
            row.get::<_, bool>(3)?,
        ))
    })?;
    rows.map(|found| {
        let (task_id, depends_on_task_id, task_live, depends_on_live) = found?;
        Ok(Edge {
            task_id: row::id("task_dependency", "task_id", &task_id)?,
            depends_on_task_id: row::id(
                "task_dependency",
                "depends_on_task_id",
                &depends_on_task_id,
            )?,
            task_live,
            depends_on_live,
        })
    })
    .collect()
}

/// The pairs of live terms that share a day, each pair once, the smaller id
/// first, in id order.
pub fn overlapping_terms(connection: &Connection) -> Result<Vec<(Id, Id)>, StoreError> {
    let mut statement = connection.prepare(
        "SELECT a.id, b.id FROM term a JOIN term b ON a.id < b.id
          WHERE a.deleted_at IS NULL AND b.deleted_at IS NULL
            AND a.start_date <= b.end_date AND b.start_date <= a.end_date
          ORDER BY a.id, b.id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    rows.map(|found| {
        let (first, second) = found?;
        Ok((
            row::id("term", "id", &first)?,
            row::id("term", "id", &second)?,
        ))
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    /// Partial unique indexes a round does not suspend: only the Google
    /// import, which the fork does not have (U19), writes their columns, so
    /// a merge cannot make two rows claim one; if one ever did, the round's
    /// write would fail and roll back whole (I7).
    const LEFT_OUT: &[&str] = &[
        "calendar_day_event_external_ref_unique",
        "commitment_event_google_ref_unique",
    ];

    fn unique_indexes(store: &Store) -> Vec<(String, String)> {
        store
            .read(|connection| {
                let mut statement = connection.prepare(
                    "SELECT name, sql FROM sqlite_schema
                      WHERE type = 'index' AND sql LIKE 'CREATE UNIQUE INDEX%'
                      ORDER BY name",
                )?;
                let found = statement
                    .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<Result<Vec<(String, String)>, _>>()?;
                Ok::<_, StoreError>(found)
            })
            .unwrap()
    }

    // A new unique index with a condition is a place a merge can contest:
    // the repair settles it, or it is left out with its reason.
    #[test]
    fn every_unique_index_is_a_place_or_left_out_on_purpose() {
        let store = Store::open_in_memory().unwrap();
        let names: Vec<String> = unique_indexes(&store)
            .into_iter()
            .map(|(name, _)| name)
            .collect();
        let mut expected: Vec<&str> = PLACES
            .iter()
            .map(|place| place.index)
            .chain(LEFT_OUT.iter().copied())
            .collect();
        expected.sort();
        assert_eq!(names, expected);
    }

    #[test]
    fn each_place_states_its_index_table_key_and_condition() {
        let store = Store::open_in_memory().unwrap();
        let indexes = unique_indexes(&store);
        for place in PLACES {
            let sql = &indexes
                .iter()
                .find(|(name, _)| name == place.index)
                .unwrap()
                .1;
            let sql = sql.split_whitespace().collect::<Vec<_>>().join(" ");
            let on = format!(
                "ON {} ({}) WHERE {}",
                place.table,
                place.key.join(", "),
                place.claimed_by
            );
            assert!(sql.ends_with(&on), "{sql} / {on}");
            assert_eq!(
                &place.columns[..place.key.len()],
                place.key,
                "{}",
                place.index
            );
            for column in place.columns {
                assert!(
                    place.key.contains(column) || place.claimed_by.contains(column),
                    "{}: {column}",
                    place.index
                );
            }
        }
    }

    #[test]
    fn suspended_indexes_come_back_with_their_own_sql_and_refuse_a_contested_place() {
        let store = Store::open_in_memory().unwrap();
        let before = unique_indexes(&store);
        let inbox = "INSERT INTO project (id, title, kind, created_at, updated_at) \
                     VALUES (?1, 'Inbox', 'inbox', 1, 1)";
        let result: Result<(), StoreError> = store.write(|transaction| {
            let suspended = suspend(transaction, PLACES)?;
            assert_eq!(suspended_names(&suspended).len(), PLACES.len());
            transaction.execute(inbox, ["0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c01"])?;
            transaction.execute(inbox, ["0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c02"])?;
            let contested = contested(transaction, &PLACES[0])?;
            assert_eq!(contested.len(), 1);
            assert_eq!(contested[0].len(), 2);
            restore(transaction, &suspended)
        });
        assert!(matches!(result, Err(StoreError::Sqlite(_))), "{result:?}");
        // The failed transaction rolled back the drop too.
        assert_eq!(unique_indexes(&store), before);
        store
            .write(|transaction| -> Result<(), StoreError> {
                let suspended = suspend(transaction, PLACES)?;
                restore(transaction, &suspended)
            })
            .unwrap();
        assert_eq!(unique_indexes(&store), before);
    }
}
