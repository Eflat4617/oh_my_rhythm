//! Rules of the stored data that the schema does not state (blueprint 15
//! §3.2). The writes that could break one check it in their own transaction;
//! [`check`] goes over a whole file, for tests and for verifying a backup.
//!
//! **Blocks in force do not overlap.** oh_my_date kept this with an
//! exclusion constraint (`schedule_block_no_overlap`: blocks of one owner
//! that are not superseded share no time). SQLite has none, so an approval
//! calls [`overlap_among`] on the blocks it wrote before it commits. Here
//! "in force" means not superseded and not deleted, whatever the plan: the
//! constraint had no condition on the plan either.
//!
//! **Dependencies have no cycle.** The writes that add an edge check the
//! live tasks' edges with `domain::assert_acyclic`; [`check`] looks for a
//! cycle among the same edges ([`crate::tasks::live_edges`]).
//!
//! A device-sync round runs [`check`] after its repair, so every state the
//! server keeps passed it (PHASE5-PLAN §2.10, I3). Rules that depend on the
//! time are not here: a file passes or fails the same at any time.

use ohmydate_domain::{Id, find_cycle};
use rusqlite::{Connection, OptionalExtension};

use crate::{StoreError, row, tasks};

const TABLE: &str = "schedule_block";

/// Two blocks in force that share time; `first` starts no later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockOverlap {
    pub first: Id,
    pub second: Id,
}

/// A rule the stored data breaks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Broken {
    BlockOverlap(BlockOverlap),
    /// Live tasks whose dependencies go round: the cycle as
    /// `domain::assert_acyclic` reports it, starting and ending with the
    /// same task.
    DependencyCycle(Vec<Id>),
}

/// Every rule over the whole file; empty when the data keeps them all.
pub fn check(connection: &Connection) -> Result<Vec<Broken>, StoreError> {
    let mut broken: Vec<Broken> = block_overlaps(connection)?
        .into_iter()
        .map(Broken::BlockOverlap)
        .collect();
    if let Some(cycle) = dependency_cycle(connection)? {
        broken.push(Broken::DependencyCycle(cycle));
    }
    Ok(broken)
}

/// A cycle among the live tasks' dependency edges, or `None`.
pub fn dependency_cycle(connection: &Connection) -> Result<Option<Vec<Id>>, StoreError> {
    let edges: Vec<(Id, Id)> = tasks::live_edges(connection)?
        .into_iter()
        .map(|edge| (edge.task_id, edge.depends_on_task_id))
        .collect();
    Ok(find_cycle(&edges))
}

/// Each block in force that starts before an earlier one (in `(start_at,
/// id)` order) has ended, paired with the earlier block that ends last.
/// Empty when no two blocks in force overlap.
pub fn block_overlaps(connection: &Connection) -> Result<Vec<BlockOverlap>, StoreError> {
    let mut statement = connection.prepare_cached(
        "SELECT id, start_at, end_at FROM schedule_block
          WHERE status <> 'superseded' AND deleted_at IS NULL
          ORDER BY start_at, id",
    )?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    let mut overlaps = Vec::new();
    // The block seen so far that ends last.
    let mut latest: Option<(Id, i64)> = None;
    for found in rows {
        let (id, start_at, end_at) = found?;
        let id = row::id(TABLE, "id", &id)?;
        if let Some((latest_id, latest_end)) = &latest
            && start_at < *latest_end
        {
            overlaps.push(BlockOverlap {
                first: latest_id.clone(),
                second: id.clone(),
            });
        }
        if latest.as_ref().is_none_or(|(_, end)| end_at > *end) {
            latest = Some((id, end_at));
        }
    }
    Ok(overlaps)
}

fn neighbour(
    connection: &Connection,
    sql: &str,
    start_at: i64,
    id: &Id,
) -> Result<Option<(Id, i64, i64)>, StoreError> {
    connection
        .query_row(sql, rusqlite::params![start_at, id.as_str()], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .optional()?
        .map(|(other, start_at, end_at)| Ok((row::id(TABLE, "id", &other)?, start_at, end_at)))
        .transpose()
}

/// An overlap between one of `ids` (blocks just written) and another block
/// in force, or `None`.
///
/// Exact when the blocks in force other than `ids` do not overlap each
/// other, as they do not when every write checks this. Then any overlap
/// shows between neighbours in `(start_at, id)` order (if a block overlaps a
/// later one, it overlaps the block right after it), and such a pair holds
/// one of `ids`; so each of `ids` is checked against the block in force just
/// before and just after it. An id that is not in force is skipped.
pub fn overlap_among(
    connection: &Connection,
    ids: &[Id],
) -> Result<Option<BlockOverlap>, StoreError> {
    const IN_FORCE: &str = "status <> 'superseded' AND deleted_at IS NULL";
    let before = format!(
        "SELECT id, start_at, end_at FROM schedule_block
          WHERE {IN_FORCE} AND (start_at, id) < (?1, ?2)
          ORDER BY start_at DESC, id DESC LIMIT 1"
    );
    let after = format!(
        "SELECT id, start_at, end_at FROM schedule_block
          WHERE {IN_FORCE} AND (start_at, id) > (?1, ?2)
          ORDER BY start_at, id LIMIT 1"
    );
    for id in ids {
        let Some((start_at, end_at)) = connection
            .query_row(
                &format!(
                    "SELECT start_at, end_at FROM schedule_block WHERE id = ?1 AND {IN_FORCE}"
                ),
                [id.as_str()],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?
        else {
            continue;
        };
        if let Some((other, _, other_end)) = neighbour(connection, &before, start_at, id)?
            && other_end > start_at
        {
            return Ok(Some(BlockOverlap {
                first: other,
                second: id.clone(),
            }));
        }
        if let Some((other, other_start, _)) = neighbour(connection, &after, start_at, id)?
            && other_start < end_at
        {
            return Ok(Some(BlockOverlap {
                first: id.clone(),
                second: other,
            }));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{BlockStatus, Instant, ScheduleBlock, Version};

    use super::*;
    use crate::blocks::tests::{sample_plan, sample_version, store_with_task};
    use crate::blocks::{self, tests::id as fixed_id};
    use crate::{Store, plans};

    const SLOT_MS: i64 = 5 * 60_000;

    /// A small deterministic generator (SplitMix64).
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }

        /// A number in `0..bound`.
        fn below(&mut self, bound: u64) -> i64 {
            i64::try_from(self.next() % bound).unwrap()
        }
    }

    fn block_id(serial: u64) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-5{serial:011x}")).unwrap()
    }

    /// A store with a task, a plan and version `fixed_id(0x20)`.
    fn store() -> Store {
        let store = store_with_task();
        store
            .write(|transaction| -> Result<(), StoreError> {
                plans::insert(transaction, &sample_plan(0x10))?;
                plans::insert_version(transaction, &sample_version(0x20, 0x10, 1))
            })
            .unwrap();
        store
    }

    fn block(id: Id, start_slot: i64, slots: i64, status: BlockStatus) -> ScheduleBlock {
        let at = |slot: i64| Instant::from_epoch_ms(slot * SLOT_MS).unwrap();
        ScheduleBlock {
            id,
            plan_version_id: fixed_id(0x20),
            task_id: fixed_id(1),
            start_at: at(start_slot),
            end_at: at(start_slot + slots),
            locked: false,
            status,
            version: Version::INITIAL,
            created_at: at(0),
            updated_at: at(0),
        }
    }

    fn overlap(a: &ScheduleBlock, b: &ScheduleBlock) -> bool {
        a.start_at < b.end_at && b.start_at < a.end_at
    }

    fn in_force(status: BlockStatus) -> bool {
        status != BlockStatus::Superseded
    }

    /// Ids of the blocks in force, by id.
    fn stored_in_force(store: &Store) -> Vec<Id> {
        let mut ids: Vec<Id> = store
            .read(|connection| -> Result<Vec<Id>, StoreError> {
                let mut statement = connection.prepare(
                    "SELECT id FROM schedule_block
                      WHERE status <> 'superseded' AND deleted_at IS NULL",
                )?;
                let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
                rows.map(|found| Ok(Id::parse(&found?).unwrap())).collect()
            })
            .unwrap();
        ids.sort();
        ids
    }

    /// Why a checked write did not commit.
    #[derive(Debug)]
    enum Refused {
        Store(StoreError),
        Overlap(BlockOverlap),
    }

    impl From<StoreError> for Refused {
        fn from(error: StoreError) -> Self {
            Refused::Store(error)
        }
    }

    fn random_block(random: &mut Random, serial: &mut u64) -> ScheduleBlock {
        *serial += 1;
        let status = match random.below(10) {
            0 => BlockStatus::Superseded,
            1 => BlockStatus::Done,
            2 => BlockStatus::Skipped,
            _ => BlockStatus::Planned,
        };
        block(
            block_id(*serial),
            random.below(48),
            1 + random.below(6),
            status,
        )
    }

    #[test]
    fn checked_random_writes_never_leave_two_blocks_in_force_overlapping() {
        for run in 0..150_u64 {
            let store = store();
            let mut random = Random(run);
            let mut model: Vec<ScheduleBlock> = Vec::new();
            let mut serial = 0_u64;
            for step in 0..30 {
                match random.below(10) {
                    // Supersede or delete a block in force.
                    0..=2 if !model.is_empty() => {
                        let index = usize::try_from(random.below(model.len() as u64)).unwrap();
                        let gone = model.remove(index);
                        let sql = if random.below(2) == 0 {
                            "UPDATE schedule_block SET status = 'superseded' WHERE id = ?1"
                        } else {
                            "UPDATE schedule_block SET deleted_at = 1 WHERE id = ?1"
                        };
                        store
                            .write(|t| t.execute(sql, [gone.id.as_str()]).map_err(StoreError::from))
                            .unwrap();
                    }
                    // Write one to three blocks as an approval does: insert,
                    // check, roll back on an overlap.
                    _ => {
                        let batch: Vec<ScheduleBlock> = (0..=random.below(3))
                            .map(|_| random_block(&mut random, &mut serial))
                            .collect();
                        let live: Vec<&ScheduleBlock> =
                            batch.iter().filter(|b| in_force(b.status)).collect();
                        let expected = live.iter().enumerate().any(|(index, b)| {
                            model.iter().any(|kept| overlap(b, kept))
                                || live[..index].iter().any(|earlier| overlap(b, earlier))
                        });
                        let ids: Vec<Id> = batch.iter().map(|b| b.id.clone()).collect();
                        let result = store.write(|t| -> Result<(), Refused> {
                            for b in &batch {
                                blocks::insert(t, b)?;
                            }
                            match overlap_among(t, &ids)? {
                                Some(found) => Err(Refused::Overlap(found)),
                                None => Ok(()),
                            }
                        });
                        match result {
                            Ok(()) => {
                                assert!(!expected, "run {run} step {step}: missed an overlap");
                                model.extend(live.into_iter().cloned());
                            }
                            Err(Refused::Overlap(found)) => {
                                assert!(expected, "run {run} step {step}: no overlap there");
                                assert!(
                                    ids.contains(&found.first) || ids.contains(&found.second),
                                    "run {run} step {step}: {found:?}"
                                );
                            }
                            Err(Refused::Store(error)) => panic!("run {run} step {step}: {error}"),
                        }
                    }
                }
                assert_eq!(
                    store.read(block_overlaps).unwrap(),
                    Vec::new(),
                    "run {run} step {step}"
                );
                let mut ids: Vec<Id> = model.iter().map(|b| b.id.clone()).collect();
                ids.sort();
                assert_eq!(stored_in_force(&store), ids, "run {run} step {step}");
            }
        }
    }

    #[test]
    fn the_whole_file_check_finds_an_overlap_exactly_when_there_is_one() {
        for run in 0..300_u64 {
            let store = store();
            let mut random = Random(1_000 + run);
            let mut serial = 0_u64;
            let written: Vec<ScheduleBlock> = (0..random.below(8))
                .map(|_| random_block(&mut random, &mut serial))
                .collect();
            store
                .write(|t| -> Result<(), StoreError> {
                    for b in &written {
                        blocks::insert(t, b)?;
                    }
                    Ok(())
                })
                .unwrap();
            let live: Vec<&ScheduleBlock> = written.iter().filter(|b| in_force(b.status)).collect();
            let any = live
                .iter()
                .enumerate()
                .any(|(index, b)| live[..index].iter().any(|earlier| overlap(b, earlier)));
            let found = store.read(block_overlaps).unwrap();
            assert_eq!(!found.is_empty(), any, "run {run}: {written:?}");
            let by_id = |id: &Id| *live.iter().find(|b| &b.id == id).unwrap();
            for pair in &found {
                let (first, second) = (by_id(&pair.first), by_id(&pair.second));
                assert!(overlap(first, second), "run {run}: {pair:?}");
                assert!(first.start_at <= second.start_at, "run {run}: {pair:?}");
            }
            assert_eq!(
                store.read(check).unwrap(),
                found
                    .into_iter()
                    .map(Broken::BlockOverlap)
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn touching_blocks_and_history_do_not_overlap_but_a_shared_minute_does() {
        let store = store();
        let first = block(block_id(1), 10, 2, BlockStatus::Planned);
        let touching = block(block_id(2), 12, 2, BlockStatus::Done);
        let replaced = block(block_id(3), 10, 4, BlockStatus::Superseded);
        store
            .write(|t| -> Result<(), StoreError> {
                for b in [&first, &touching, &replaced] {
                    blocks::insert(t, b)?;
                }
                Ok(())
            })
            .unwrap();
        let all = [block_id(1), block_id(2), block_id(3)];
        assert_eq!(store.read(|c| overlap_among(c, &all)).unwrap(), None);
        assert_eq!(store.read(check).unwrap(), Vec::new());

        // Same start, the other id first: still found from either side.
        let same_start = block(block_id(0), 10, 1, BlockStatus::Planned);
        store.write(|t| blocks::insert(t, &same_start)).unwrap();
        let expected = BlockOverlap {
            first: block_id(0),
            second: block_id(1),
        };
        assert_eq!(
            store.read(|c| overlap_among(c, &[block_id(0)])).unwrap(),
            Some(expected.clone())
        );
        assert_eq!(
            store.read(|c| overlap_among(c, &[block_id(1)])).unwrap(),
            Some(expected.clone())
        );
        assert_eq!(
            store.read(check).unwrap(),
            vec![Broken::BlockOverlap(expected)]
        );
        // A block that is not in force is not checked.
        assert_eq!(
            store
                .read(|c| overlap_among(c, &[block_id(3), block_id(9)]))
                .unwrap(),
            None
        );
    }

    #[test]
    fn the_whole_file_check_finds_a_dependency_cycle_among_live_tasks_only() {
        use ohmydate_domain::Task;

        use crate::tasks;

        let store = store_with_task();
        let with_deps = |task: &Task, suffix: u8, depends_on: Vec<Id>| Task {
            id: fixed_id(suffix),
            depends_on,
            ..task.clone()
        };
        store
            .write(|t| -> Result<(), StoreError> {
                let first = tasks::get(t, &fixed_id(1))?.unwrap();
                tasks::insert(t, &with_deps(&first, 2, vec![fixed_id(1)]))?;
                tasks::insert(t, &with_deps(&first, 3, vec![fixed_id(2)]))
            })
            .unwrap();
        assert_eq!(store.read(check).unwrap(), Vec::new());
        // Written straight into the file, as a merge could leave it: 1 waits
        // for 3, which waits for 2, which waits for 1.
        let close = "INSERT INTO task_dependency (task_id, depends_on_task_id, position) \
                     VALUES (?1, ?2, 0)";
        store
            .write(|t| {
                t.execute(close, [fixed_id(1).as_str(), fixed_id(3).as_str()])
                    .map_err(StoreError::from)
            })
            .unwrap();
        assert_eq!(
            store.read(check).unwrap(),
            vec![Broken::DependencyCycle(vec![
                fixed_id(1),
                fixed_id(3),
                fixed_id(2),
                fixed_id(1)
            ])]
        );
        // A deleted task's own edges are not live.
        store
            .write(|t| {
                t.execute(
                    "UPDATE task SET deleted_at = 9 WHERE id = ?1",
                    [fixed_id(1).as_str()],
                )
                .map_err(StoreError::from)
            })
            .unwrap();
        assert_eq!(store.read(dependency_cycle).unwrap(), None);
        assert_eq!(store.read(check).unwrap(), Vec::new());
    }
}
