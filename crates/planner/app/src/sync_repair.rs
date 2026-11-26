//! Setting the planner's rules across rows right after a device-sync merge
//! (PHASE5-PLAN §2.5, DECISIONS D51, task A23).
//!
//! A sync round (src-tauri `device_sync`) pulls the server's records,
//! merges each with this device's row field by field and writes the result
//! in one transaction. Every row then holds a state some device had, but the
//! file as a whole can break a rule that spans rows: two approvals of one
//! plan, two active focus sessions, two blocks in force sharing time, a
//! dependency cycle. The round calls [`prepare`] before it writes what it
//! pulled and [`Prepared::finish`] after, in the same transaction, then
//! checks foreign keys and `store::invariants::check`; a failure anywhere
//! rolls the whole round back (I7).
//!
//! **Who gives way.** The server's state passed these rules on the device
//! that pushed it (I3), and this device's state passed them here, so a
//! broken rule always sets a row the server holds against a change of this
//! device that the server has not taken yet: that change gives way, as a
//! field the server changed first wins (D50). A row's side comes from the
//! [`Round`]: a row that is not pending here holds the server's state; a
//! pending row that the round also pulled holds a merge, and its claim is
//! the server's when it differs from what this device had before the round
//! (read by [`prepare`]); any other pending row is this device's own. Ties
//! go to the smaller id. The same file and the same round always give the
//! same repair, with no clock but the one time `now` and no new rows.
//!
//! **What changes** (each changed row is reported with its [`Rule`]):
//!
//! | Broken | Repair |
//! |---|---|
//! | Two versions of one plan (both devices approved it) | The plan row's merge keeps the server's `current_version_id`. This device's versions of the plan take the next sequence numbers and their blocks that are not done are superseded |
//! | A replan suppression of the same plan and reason | This device's is removed; the server's holds |
//! | Two live Inboxes (a first merge) | This device's live tasks move to the server's Inbox, and this device's Inbox is deleted |
//! | Two tasks at one goal position | This device's moves to the goal's end |
//! | Two current estimates of a task | This device's is no longer current |
//! | Two candidates at one position of a plan | This device's is deleted (positions are 0–2) |
//! | Two active focus sessions | This device's is paused now |
//! | Two pending replan proposals of a plan and reason | This device's expires |
//! | Two live reviews of a session, promotions of one task, links of a note to one target, records of one note sent to one AI run | This device's is deleted |
//! | A live task depending on a deleted task | The dependency is removed, as deleting the task removes it |
//! | A dependency cycle | Edges are added back the server's first; one that would close a cycle is removed |
//! | A block this device finished that the merge superseded | Done again: a finished block is history (D35) |
//! | A block not done, starting at or after now, of a done or deleted task | Superseded (D29) |
//! | Blocks in force sharing time | The stronger stays: a done block, then one started before now or under a focus session, then one ahead; then the server's side; then the smaller id. The others are superseded |
//! | Overlapping terms | Left; reported for the term settings' warning |
//!
//! "Now" in "started" and "after now" is the server's time: this device's
//! clock plus the offset the round measured ([`Round::server_offset_ms`],
//! DECISIONS D72), so devices whose clocks differ repair alike.
//!
//! A plan whose blocks the D29 or overlap repair superseded takes its next
//! version, as when a task is finished (so stale Today proposals are
//! refused). A live plan whose blocks still ahead gave way to another's is
//! reported for a replan ("다시 맞추기 필요"); this device's lost approval
//! is reported through its version's row.
//!
//! **Unique places.** A partial unique index cannot be deferred and a round
//! cannot write its rows in an order that always keeps one (the server may
//! have swapped two tasks' places in a goal). [`prepare`] suspends the
//! indexes of the tables the round touches and [`Prepared::finish`] builds
//! them again after settling every place, which fails while a place is still
//! contested. Table-level `UNIQUE` constraints cannot be dropped:
//! [`prepare`] moves this device's plan versions (`UNIQUE (plan_id, seq)`)
//! out of the way, those the round writes too (the server may have
//! renumbered one this device holds, and the round writes in key order),
//! and takes its replan suppressions (`UNIQUE (plan_id, reason_code)`) out
//! until `finish` puts them back. So a round must call `finish` before it
//! commits.
//!
//! **Numbers.** A plan version's `seq` is a number across rows, not a value
//! a person sets: the approvals and this repair give it ([`NUMBERED`]). The
//! server's numbers hold among themselves (I3), so a merge keeps the
//! server's number of a version both sides hold, and the repair numbers
//! only the versions the server does not hold yet. A restored or stale
//! number of this device's would otherwise meet another version at the same
//! number the moment the round writes it.

use std::collections::{BTreeMap, BTreeSet};

use ohmydate_domain::{BlockStatus, Id, Instant, Plan, SessionAction};
use ohmydate_store::repair::{
    self, BlockInForce, BlockState, Claim, Place, SetAside, Suspended, TakenSuppression,
};
use ohmydate_store::{estimates, plans as plan_rows, sessions, tasks};

use crate::{AppError, Unit};

const BLOCK: &str = "schedule_block";
const VERSION: &str = "plan_version";
const SUPPRESSION: &str = "replan_suppression";
const DEPENDENCY: &str = "task_dependency";

/// The fields this repair numbers across rows, by table: a merge keeps the
/// server's value of them for a row both sides hold (see "Numbers" above).
pub const NUMBERED: &[(&str, &str)] = &[(VERSION, "seq")];

/// A planner row as device sync names it: its table and key, the record's
/// type and key (PHASE5-PLAN §2.2): `[id]`, or `[task_id,
/// depends_on_task_id]` for a dependency.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RowKey {
    pub table: String,
    pub key: Vec<String>,
}

impl RowKey {
    #[must_use]
    pub fn new(table: impl Into<String>, key: Vec<String>) -> Self {
        Self {
            table: table.into(),
            key,
        }
    }

    /// The row `id` of a table keyed by id.
    #[must_use]
    pub fn of(table: &str, id: &Id) -> Self {
        Self::new(table, vec![id.to_string()])
    }

    /// A dependency edge: `task_id` waits for `depends_on_task_id`.
    #[must_use]
    pub fn dependency(task_id: &Id, depends_on_task_id: &Id) -> Self {
        Self::new(
            DEPENDENCY,
            vec![task_id.to_string(), depends_on_task_id.to_string()],
        )
    }
}

/// What a sync round tells the repair before it writes what it pulled.
#[derive(Debug, Clone, Copy)]
pub struct Round<'a> {
    /// The rows the round pulled. Between [`prepare`] and
    /// [`Prepared::finish`] it writes each one's merged state, every column,
    /// or deletes the row. A merged row keeps the server's value of the
    /// fields in [`NUMBERED`].
    pub pulled: &'a BTreeSet<RowKey>,
    /// The rows this device changed since its last round that the server has
    /// not taken yet (its sync marks as the round began): the side that gives
    /// way.
    pub pending: &'a BTreeSet<RowKey>,
    /// The server's clock minus this device's, in milliseconds, as the app
    /// last measured it (0 before it has): which blocks have started is
    /// decided by the server's time now, so two devices whose clocks differ
    /// keep the same blocks (DECISIONS D72). The times the repair writes
    /// stay this device's.
    pub server_offset_ms: i64,
}

impl Round<'_> {
    fn touches(&self, table: &str) -> bool {
        self.pulled
            .iter()
            .chain(self.pending)
            .any(|row| row.table == table)
    }

    /// The ids of the pending rows of a table keyed by id. A key of another
    /// shape names no row of the table and is skipped.
    fn pending_ids(&self, table: &str) -> Vec<Id> {
        self.pending
            .iter()
            .filter(|row| row.table == table)
            .filter_map(|row| match row.key.as_slice() {
                [id] => Id::parse(id),
                _ => None,
            })
            .collect()
    }

    /// The ids of the pulled rows of a table keyed by id.
    fn pulled_ids(&self, table: &str) -> Vec<Id> {
        self.pulled
            .iter()
            .filter(|row| row.table == table)
            .filter_map(|row| match row.key.as_slice() {
                [id] => Id::parse(id),
                _ => None,
            })
            .collect()
    }

    fn is_pending(&self, row: &RowKey) -> bool {
        self.pending.contains(row)
    }

    fn is_pulled(&self, row: &RowKey) -> bool {
        self.pulled.contains(row)
    }
}

/// Why the repair changed a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rule {
    /// This device approved a plan the server's state approved too: this
    /// device's version takes the next sequence number, and its blocks that
    /// are not done are superseded.
    LostApproval,
    /// A version this device keeps as its plan's current one, renumbered
    /// because a version the round wrote holds its number (approvals number
    /// versions, so this does not happen while the plan is current here).
    VersionNumber,
    /// The server holds a suppression of the same plan and reason; this
    /// device's is removed.
    Suppression,
    /// Two live Inboxes: this device's tasks moved to the server's Inbox,
    /// and this device's Inbox is deleted.
    Inbox,
    /// A task at a goal position another task holds, moved to the goal's
    /// end.
    GoalPosition,
    /// A second current estimate of a task, no longer current.
    CurrentEstimate,
    /// A candidate at a position another candidate of its plan holds,
    /// deleted.
    CandidatePosition,
    /// A second active focus session, paused.
    ActiveSession,
    /// A second pending replan proposal of one plan and reason, expired.
    PendingProposal,
    /// A second live review of a session, promotion of one task's
    /// description, link of a note to one target, or record of one note
    /// sent to one AI run, deleted.
    Duplicate,
    /// A live task's dependency on a deleted task, removed.
    DeletedDependency,
    /// A dependency that closed a cycle, removed.
    DependencyCycle,
    /// A block this device finished that the merge superseded, done again
    /// (DECISIONS D35).
    FinishedBlock,
    /// A block not done, starting at or after now, of a done or deleted
    /// task, superseded (DECISIONS D29).
    FinishedTask,
    /// A block in force that shared time with a stronger one, superseded.
    BlockOverlap,
    /// A plan whose blocks the repair superseded, at its next version.
    PlanBlocks,
}

/// A row the repair changed, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Repaired {
    pub row: RowKey,
    pub rule: Rule,
}

/// What a repair did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Repairs {
    /// Every row changed, in the order of the changes. A row changed by two
    /// rules is there twice. The round's change marks see the same rows.
    pub changed: Vec<Repaired>,
    /// The live plans whose blocks still ahead gave way to another plan's or
    /// to history, by id: they need a replan ("다시 맞추기 필요").
    pub replan: Vec<Id>,
    /// The pairs of live terms that share a day, the smaller id first. A
    /// merge can make them; the repair leaves them for the term settings'
    /// warning.
    pub overlapping_terms: Vec<(Id, Id)>,
}

impl Repairs {
    /// The changed rows of one rule, in order.
    #[must_use]
    pub fn of(&self, rule: Rule) -> Vec<&RowKey> {
        self.changed
            .iter()
            .filter(|repaired| repaired.rule == rule)
            .map(|repaired| &repaired.row)
            .collect()
    }
}

/// A round between [`prepare`] and [`Prepared::finish`]: what this
/// device's rows were, the indexes suspended and the rows set aside.
#[derive(Debug)]
#[must_use = "a prepared round leaves unique indexes suspended until it is finished"]
pub struct Prepared<'a> {
    round: Round<'a>,
    places: Vec<Place>,
    /// The claims of this device's pending rows before the round wrote.
    claims: BTreeMap<RowKey, Claim>,
    /// This device's pending blocks before the round wrote, by id.
    blocks: BTreeMap<Id, BlockState>,
    versions: Vec<SetAside>,
    /// This device's rows of the versions the round writes, set aside while
    /// it writes them.
    written: Vec<SetAside>,
    suppressions: Vec<TakenSuppression>,
    suspended: Vec<Suspended>,
}

/// Readies the file for the rows a round pulled; call it in the round's
/// write transaction before writing them. It reads what this device's
/// pending rows claim, sets aside its plan versions and replan suppressions
/// that the server does not hold and its rows of the versions the round
/// writes, and suspends the unique indexes of the tables the round touches.
///
/// # Errors
///
/// The data file failed; the caller rolls the round back.
pub fn prepare<'a>(unit: &Unit<'_>, round: Round<'a>) -> Result<Prepared<'a>, AppError> {
    let connection = unit.connection;
    let places: Vec<Place> = repair::PLACES
        .iter()
        .copied()
        .filter(|place| round.touches(place.table))
        .collect();
    let mut claims = BTreeMap::new();
    for place in &places {
        for id in round.pending_ids(place.table) {
            if let Some(claim) = repair::claim(connection, place, &id)? {
                claims.insert(RowKey::of(place.table, &id), claim);
            }
        }
    }
    let mut blocks = BTreeMap::new();
    for id in round.pending_ids(BLOCK) {
        if let Some(state) = repair::block_state(connection, &id)? {
            blocks.insert(id, state);
        }
    }
    let not_pulled = |table: &str| -> Vec<Id> {
        round
            .pending_ids(table)
            .into_iter()
            .filter(|id| !round.is_pulled(&RowKey::of(table, id)))
            .collect()
    };
    let versions = repair::set_aside_versions(connection, &not_pulled(VERSION))?;
    let written = repair::set_aside_versions(connection, &round.pulled_ids(VERSION))?;
    let suppressions = repair::take_suppressions(connection, &not_pulled(SUPPRESSION))?;
    let suspended = repair::suspend(connection, &places)?;
    Ok(Prepared {
        round,
        places,
        claims,
        blocks,
        versions,
        written,
        suppressions,
        suspended,
    })
}

/// Which side a claim comes from, strongest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Side {
    /// Not pending here: the server holds what the row claims.
    Server,
    /// Pending here and pulled, claiming what this device did not: the merge
    /// took the claim from the server.
    Merged,
    /// Pending here, claiming what this device did.
    Device,
}

/// How a block in force stands when blocks share time, strongest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Standing {
    /// Done: finished work (D35).
    Done,
    /// Started before now, or under a focus session.
    Started,
    /// Ahead.
    Ahead,
}

struct Work<'u> {
    unit: &'u Unit<'u>,
    now: Instant,
    /// The server's time now: what has started by it (DECISIONS D72).
    started_by: Instant,
    repairs: Repairs,
    /// The plans whose blocks the repair superseded.
    plans: BTreeSet<Id>,
    replan: BTreeSet<Id>,
}

impl Work<'_> {
    fn record(&mut self, row: RowKey, rule: Rule) {
        self.repairs.changed.push(Repaired { row, rule });
    }
}

impl Prepared<'_> {
    /// Repairs the file after the round wrote what it pulled, in the same
    /// transaction, builds the suspended indexes again and returns what it
    /// changed. The caller then checks foreign keys and
    /// `store::invariants::check`.
    ///
    /// # Errors
    ///
    /// The data file failed, or a unique place is still contested when its
    /// index is built again; the caller rolls the round back (I7).
    pub fn finish(self, unit: &Unit<'_>) -> Result<Repairs, AppError> {
        let now = unit.clock.now();
        let started_by =
            Instant::from_epoch_ms(now.epoch_ms().saturating_add(self.round.server_offset_ms))
                .unwrap_or(now);
        let mut work = Work {
            unit,
            now,
            started_by,
            repairs: Repairs::default(),
            plans: BTreeSet::new(),
            replan: BTreeSet::new(),
        };
        // A pulled version the round left as it was holds the server's
        // number already (it holds the server's state, or a merge that kept
        // the server's number, see NUMBERED).
        repair::put_back_versions(unit.connection, &self.written)?;
        let lost = self.place_versions(&mut work)?;
        self.put_back_suppressions(&mut work)?;
        for place in &self.places {
            self.settle(place, &mut work)?;
        }
        self.settle_dependencies(&mut work)?;
        self.settle_blocks(&lost, &mut work)?;
        bump_plans(&mut work)?;
        repair::restore(unit.connection, &self.suspended)?;
        work.repairs.overlapping_terms = repair::overlapping_terms(unit.connection)?;
        Ok(work.repairs)
    }

    fn side(&self, table: &str, id: &Id, claim: &Claim) -> Side {
        let row = RowKey::of(table, id);
        if !self.round.is_pending(&row) {
            Side::Server
        } else if self.round.is_pulled(&row) && self.claims.get(&row) != Some(claim) {
            Side::Merged
        } else {
            Side::Device
        }
    }

    /// Gives each set-aside version its sequence number back, or the next
    /// ones after the plan's versions when the plan's current version is
    /// another device's: returns those lost versions.
    fn place_versions(&self, work: &mut Work<'_>) -> Result<Vec<Id>, AppError> {
        let connection = work.unit.connection;
        let mut lost = Vec::new();
        for versions in self
            .versions
            .chunk_by(|left, right| left.plan_id == right.plan_id)
        {
            let plan_id = &versions[0].plan_id;
            let current = repair::current_version(connection, plan_id)?;
            let kept = current
                .as_ref()
                .is_some_and(|current| versions.iter().any(|version| &version.id == current));
            let mut renumber = Vec::new();
            for version in versions {
                if kept && !repair::seq_taken(connection, plan_id, version.seq)? {
                    repair::place_version(connection, &version.id, version.seq, None)?;
                } else {
                    renumber.push(version);
                }
            }
            let mut seq = repair::max_seq(connection, plan_id)?;
            for version in renumber {
                seq = seq
                    .checked_add(1)
                    .ok_or(ohmydate_store::StoreError::Corrupt {
                        table: VERSION,
                        column: "seq",
                    })?;
                if !kept && seq == version.seq {
                    // Lost already, and numbered after the plan's other
                    // versions: a round before this one renumbered it, and it
                    // waits to go up. Renumbering it again would change it at
                    // every round until then, one that pulled nothing too.
                    repair::place_version(connection, &version.id, seq, None)?;
                } else {
                    repair::place_version(connection, &version.id, seq, Some(work.now))?;
                    let rule = if kept {
                        Rule::VersionNumber
                    } else {
                        Rule::LostApproval
                    };
                    work.record(RowKey::of(VERSION, &version.id), rule);
                }
                if !kept {
                    lost.push(version.id.clone());
                }
            }
        }
        Ok(lost)
    }

    fn put_back_suppressions(&self, work: &mut Work<'_>) -> Result<(), AppError> {
        for taken in &self.suppressions {
            if !repair::put_back_suppression(work.unit.connection, taken)? {
                work.record(RowKey::of(SUPPRESSION, &taken.id), Rule::Suppression);
            }
        }
        Ok(())
    }

    /// Leaves each contested place of `place` to its strongest claimant.
    fn settle(&self, place: &Place, work: &mut Work<'_>) -> Result<(), AppError> {
        for contenders in repair::contested(work.unit.connection, place)? {
            let mut ranked: Vec<(Side, &Id)> = contenders
                .iter()
                .map(|contender| {
                    (
                        self.side(place.table, &contender.id, &contender.claim),
                        &contender.id,
                    )
                })
                .collect();
            ranked.sort();
            let winner = ranked[0].1;
            for (_, loser) in &ranked[1..] {
                give_way(place, winner, loser, work)?;
            }
        }
        Ok(())
    }

    /// Removes a live task's dependencies on deleted tasks, then adds the
    /// live tasks' edges back, the server's first, removing each edge that
    /// would close a cycle.
    fn settle_dependencies(&self, work: &mut Work<'_>) -> Result<(), AppError> {
        let edges = repair::edges(work.unit.connection)?;
        // Each task's removed dependencies, and the first rule that removed
        // one (the rule its own row is reported under).
        let mut removed: BTreeMap<Id, (BTreeSet<Id>, Rule)> = BTreeMap::new();
        let mut remove = |edge: &repair::Edge, rule: Rule, work: &mut Work<'_>| {
            removed
                .entry(edge.task_id.clone())
                .or_insert_with(|| (BTreeSet::new(), rule))
                .0
                .insert(edge.depends_on_task_id.clone());
            work.record(
                RowKey::dependency(&edge.task_id, &edge.depends_on_task_id),
                rule,
            );
        };
        for edge in edges
            .iter()
            .filter(|edge| edge.task_live && !edge.depends_on_live)
        {
            remove(edge, Rule::DeletedDependency, work);
        }
        let mut live: Vec<(bool, &repair::Edge)> = edges
            .iter()
            .filter(|edge| edge.task_live && edge.depends_on_live)
            .map(|edge| {
                let row = RowKey::dependency(&edge.task_id, &edge.depends_on_task_id);
                (self.round.is_pending(&row), edge)
            })
            .collect();
        // The server's edges first (`false` sorts first), each side by task
        // and dependency as `edges` reads them (a stable sort).
        live.sort_by_key(|(pending, _)| *pending);
        let mut waits_for: BTreeMap<&Id, Vec<&Id>> = BTreeMap::new();
        for (_, edge) in live {
            if reaches(&waits_for, &edge.depends_on_task_id, &edge.task_id) {
                remove(edge, Rule::DependencyCycle, work);
            } else {
                waits_for
                    .entry(&edge.task_id)
                    .or_default()
                    .push(&edge.depends_on_task_id);
            }
        }
        for (task_id, (gone, rule)) in removed {
            let Some(task) = tasks::get(work.unit.connection, &task_id)? else {
                continue;
            };
            let depends_on = task
                .depends_on
                .iter()
                .filter(|dependency| !gone.contains(*dependency))
                .cloned()
                .collect();
            tasks::update(
                work.unit.connection,
                &ohmydate_domain::Task {
                    depends_on,
                    version: task.version.next(),
                    updated_at: work.now,
                    ..task
                },
            )?;
            work.record(RowKey::of("task", &task_id), rule);
        }
        Ok(())
    }

    fn block_side(&self, block: &BlockInForce) -> Side {
        let row = RowKey::of(BLOCK, &block.id);
        if !self.round.is_pending(&row) {
            return Side::Server;
        }
        let now = (block.start_at.epoch_ms(), block.end_at.epoch_ms(), true);
        let before = self
            .blocks
            .get(&block.id)
            .map(|state| (state.start_at, state.end_at, state.in_force));
        if self.round.is_pulled(&row) && before != Some(now) {
            Side::Merged
        } else {
            Side::Device
        }
    }

    fn settle_blocks(&self, lost: &[Id], work: &mut Work<'_>) -> Result<(), AppError> {
        let connection = work.unit.connection;
        let now = work.now;
        // Whether a block has started is the server's time's (D72); what
        // the repair writes is stamped with this device's.
        let started_by = work.started_by;
        // D35: a block this device finished stays finished.
        for (id, before) in &self.blocks {
            if before.status == BlockStatus::Done
                && repair::finish_block_again(connection, id, now)?
            {
                work.record(RowKey::of(BLOCK, id), Rule::FinishedBlock);
            }
        }
        for block in repair::unfinished_of_versions(connection, lost)? {
            repair::supersede_block(connection, &block.id, now)?;
            work.record(RowKey::of(BLOCK, &block.id), Rule::LostApproval);
        }
        // D29: a finished or deleted task keeps no block that has not started.
        for block in repair::future_of_finished_tasks(connection, started_by)? {
            repair::supersede_block(connection, &block.id, now)?;
            work.plans.insert(block.plan_id.clone());
            work.record(RowKey::of(BLOCK, &block.id), Rule::FinishedTask);
        }
        let open: BTreeSet<Id> = sessions::open_block_ids(connection)?.into_iter().collect();
        let mut ranked: Vec<((Standing, Side, Id), BlockInForce)> = repair::in_force(connection)?
            .into_iter()
            .map(|block| {
                let standing = if block.status == BlockStatus::Done {
                    Standing::Done
                } else if block.start_at < started_by || open.contains(&block.id) {
                    Standing::Started
                } else {
                    Standing::Ahead
                };
                ((standing, self.block_side(&block), block.id.clone()), block)
            })
            .collect();
        ranked.sort_by(|left, right| left.0.cmp(&right.0));
        // The blocks that stay, start to end; they never overlap, so the one
        // starting last before a block's end is the only one to look at.
        let mut kept: BTreeMap<i64, i64> = BTreeMap::new();
        for ((standing, _, _), block) in ranked {
            let (start, end) = (block.start_at.epoch_ms(), block.end_at.epoch_ms());
            let clash = kept
                .range(..end)
                .next_back()
                .is_some_and(|(_, kept_end)| *kept_end > start);
            if clash {
                repair::supersede_block(connection, &block.id, now)?;
                work.plans.insert(block.plan_id.clone());
                if standing == Standing::Ahead {
                    work.replan.insert(block.plan_id.clone());
                }
                work.record(RowKey::of(BLOCK, &block.id), Rule::BlockOverlap);
            } else {
                kept.insert(start, end);
            }
        }
        Ok(())
    }
}

/// Whether `to` is reachable from `from` along the edges so far.
fn reaches(waits_for: &BTreeMap<&Id, Vec<&Id>>, from: &Id, to: &Id) -> bool {
    let mut seen: BTreeSet<&Id> = BTreeSet::new();
    let mut stack = vec![from];
    while let Some(task) = stack.pop() {
        if task == to {
            return true;
        }
        if seen.insert(task)
            && let Some(next) = waits_for.get(task)
        {
            stack.extend(next.iter().copied());
        }
    }
    false
}

/// The losing row of a contested place gives it up.
fn give_way(place: &Place, winner: &Id, loser: &Id, work: &mut Work<'_>) -> Result<(), AppError> {
    let connection = work.unit.connection;
    let now = work.now;
    let row = RowKey::of(place.table, loser);
    match place.table {
        "project" => {
            for task in repair::move_tasks(connection, loser, winner, now)? {
                work.record(RowKey::of("task", &task), Rule::Inbox);
            }
            repair::soft_delete(connection, place.table, loser, now)?;
            work.record(row, Rule::Inbox);
        }
        "task" => {
            repair::move_to_goal_end(connection, loser, now)?;
            work.record(row, Rule::GoalPosition);
        }
        "estimate" => {
            estimates::retire(connection, loser, now)?;
            work.record(row, Rule::CurrentEstimate);
        }
        "plan_candidate" => {
            repair::soft_delete(connection, place.table, loser, now)?;
            work.record(row, Rule::CandidatePosition);
        }
        "work_session" => {
            if let Some(session) = sessions::get(connection, loser)? {
                sessions::update(connection, &session.apply(SessionAction::Pause, now, now)?)?;
                work.record(row, Rule::ActiveSession);
            }
        }
        "replan_proposal" => {
            repair::expire_proposal(connection, loser, now)?;
            work.record(row, Rule::PendingProposal);
        }
        _ => {
            repair::soft_delete(connection, place.table, loser, now)?;
            work.record(row, Rule::Duplicate);
        }
    }
    Ok(())
}

/// Moves each live plan whose blocks the repair superseded to its next
/// version, as finishing a task does (`blocks::release_unstarted`), and
/// keeps the live plans among those to replan.
fn bump_plans(work: &mut Work<'_>) -> Result<(), AppError> {
    let connection = work.unit.connection;
    for plan_id in std::mem::take(&mut work.plans) {
        let Some(plan) =
            plan_rows::get(connection, &plan_id)?.filter(|plan| plan.deleted_at.is_none())
        else {
            work.replan.remove(&plan_id);
            continue;
        };
        plan_rows::update(
            connection,
            &Plan {
                version: plan.version.next(),
                ..plan
            },
        )?;
        work.record(RowKey::of("plan", &plan_id), Rule::PlanBlocks);
    }
    work.repairs.replan = std::mem::take(&mut work.replan).into_iter().collect();
    Ok(())
}

#[cfg(test)]
mod harness;
#[cfg(test)]
mod tests;
