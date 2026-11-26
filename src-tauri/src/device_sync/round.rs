//! A sync round on this device (PHASE5-PLAN §2.3, §2.5; docs/SYNC.md "A
//! round on a device"):
//!
//! 1. **Pull**, outside the store lock: every record above the cursor.
//! 2. **Apply**, in one write transaction: each pulled record this device
//!    has no unpushed change of is written as the server holds it; one it
//!    has is merged field by field with it (DECISIONS D50, D56). The
//!    planner's rules across rows are repaired around the writes
//!    (`ohmydate_app::sync_repair`), then foreign keys and the planner's
//!    invariants are checked. The shadow, the conflict log, the marks and
//!    the cursor move in the same transaction, and the batch to push is
//!    read from it. Any failure rolls all of it back (I7).
//! 3. **Push**, outside the lock: one batch of every record that differs
//!    from the shadow, built on the head just applied. The server takes it
//!    only while its head is still that one; otherwise the round pulls
//!    again (at most [`ATTEMPTS`] times). A batch too large for one request
//!    goes in parts and a commit, which the server writes as one batch
//!    (DECISIONS D67). A request whose answer was lost goes again with the
//!    same content, which the server writes once (I9).
//! 4. **Finish**, in a write transaction: the pushed records become the
//!    shadow at the new rev and lose their marks unless changed meanwhile.
//!    A round that dies before it is finished pulls its own batch next time
//!    and comes to the same state.
//!
//! The store's lock is held only by the two transactions, never across a
//! request (I13). A round runs only in the state `on` (I1, I12); refusals
//! that need the person move the state (`choose`, `upgrade`, `revoked`),
//! and an apply that cannot succeed stops the device (`stopped`) until the
//! person matches it to the server ([`adopt`]). The person's choices
//! (합치기 미리 보기, 서버에 맞추기, 서버 자료로 시작, 복원한 자료를 올리기, the
//! digest check) are in `round/choices.rs`.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Mutex;

use ohmydate_app::sync_repair::{self, Repairs, Round, RowKey};
use ohmydate_app::{AppError, Unit};
use ohmydate_store::invariants;
use rhythm_device_sync::wire::{BatchRequest, ChangesQuery, ErrorCode};
use rhythm_device_sync::{
    canonical, merge, Body, Conflict, Policy, Record, RecordKey, RecordType, State,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::Value;

use super::records::{kind, registry, Kind, RecordError};
use super::transport::{encode, Pulled, Remote, RemoteError, Transport, TransportError};
use super::SYNC_SCHEMA;
use crate::storage::device_sync::SyncState;
use crate::storage::Store;

/// Pull, merge and push against a head that keeps moving at most this many
/// times in one round; then the round gives way to the next.
pub(crate) const ATTEMPTS: usize = 5;
/// A push request (a batch, a part, a commit) whose answer was lost is
/// sent again, the same, up to this many times in all.
const SENDS: usize = 3;
/// The conflict log keeps 30 days, and past 200 entries only those not
/// reverted yet.
const CONFLICT_DAYS: u32 = 30;
const CONFLICTS_KEPT: u32 = 200;
/// The longest `last_error` the config row takes.
const ERROR_CHARS: usize = 500;

/// What a round did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Outcome {
    /// Records pulled, over every attempt.
    pub(crate) pulled: usize,
    /// Rows the applies wrote.
    pub(crate) written: usize,
    /// Records the round pushed.
    pub(crate) pushed: usize,
    /// Values this device lost to the server's, in its conflict log now.
    pub(crate) conflicts: usize,
    /// Plans whose blocks ahead gave way to another plan's: 다시 맞추기 필요.
    pub(crate) replan: Vec<String>,
    /// Terms whose dates overlap, for the 학기 settings' warning.
    pub(crate) overlapping_terms: Vec<(String, String)>,
    /// The server rev this device holds now.
    pub(crate) cursor: u64,
}

/// Why a round ended without reaching the server's head.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RoundError {
    /// Sync is not `on` here: the round made no request (I1, I12).
    NotOn(SyncState),
    /// The server could not be reached (오프라인); nothing changed here.
    Offline,
    /// The server refused. `epoch_mismatch`, `upgrade_required` and
    /// `revoked` moved the state to `choose`, `upgrade` and `revoked`;
    /// `too_large` and `invalid_request`, which the same records would meet
    /// at every try, to `stopped` (DECISIONS D67).
    Refused(ErrorCode),
    /// The server's answer is not protocol v1.
    Malformed(String),
    /// The server's head moved [`ATTEMPTS`] times while this device merged.
    Busy,
    /// The server's records cannot be applied here: the round rolled back
    /// whole (I7) and the device stopped (`stopped`) until the person
    /// matches it to the server.
    Stopped(String),
    /// The store failed; the round rolled back.
    Store(String),
    /// This device's records changed after the local backup a choice made
    /// first; nothing was replaced (I4).
    Changed,
}

/// What a round reads of the config row and expects unchanged when it
/// writes.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Config {
    state: SyncState,
    epoch: Option<String>,
    cursor: u64,
}

fn config(connection: &Connection) -> Result<Config, Failure> {
    let (state, epoch, cursor): (String, Option<String>, i64) = connection.query_row(
        "SELECT state,epoch,cursor FROM device_sync_config WHERE id=1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    Ok(Config {
        state: SyncState::parse(&state)
            .ok_or_else(|| Failure::Store(format!("unknown device sync state {state}")))?,
        epoch,
        cursor: u64::try_from(cursor).unwrap_or_default(),
    })
}

/// Why an apply or a finish did not commit.
#[derive(Debug)]
enum Failure {
    /// The state, epoch or cursor moved while the request was out.
    Moved(SyncState),
    /// The records cannot be applied here (a constraint, a foreign key, a
    /// planner invariant, a record this registry cannot hold): the same
    /// records would fail the same way at every try.
    Refused(String),
    /// SQLite failed for reasons of its own (the disk, I/O).
    Store(String),
    /// This device's records are not the ones its local backup holds: a
    /// change came between the backup and a choice that replaces them.
    Changed,
}

impl From<rusqlite::Error> for Failure {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::ConstraintViolation) => Self::Refused(error.to_string()),
            _ => Self::Store(error.to_string()),
        }
    }
}

impl From<RecordError> for Failure {
    fn from(error: RecordError) -> Self {
        match error {
            RecordError::Sqlite(error) => error.into(),
            // Rhythm's own effects of a write (learned interests, a board's
            // subscription) failing: the store's, not the records'.
            RecordError::Storage(error) => Self::Store(error),
            RecordError::Record(error) => error.into(),
            other => Self::Refused(other.to_string()),
        }
    }
}

/// How a stop for a record over the body limit begins its reason, so the
/// status can say why it stopped (`runner::Problem::of_stop`).
pub(crate) const TOO_LARGE: &str = "TooLarge";

impl From<rhythm_device_sync::Error> for Failure {
    fn from(error: rhythm_device_sync::Error) -> Self {
        match error {
            rhythm_device_sync::Error::BodyTooLarge { .. } => {
                Self::Refused(format!("{TOO_LARGE}({error})"))
            }
            other => Self::Refused(other.to_string()),
        }
    }
}

impl From<AppError> for Failure {
    fn from(error: AppError) -> Self {
        Self::Refused(error.to_string())
    }
}

impl From<ohmydate_store::StoreError> for Failure {
    fn from(error: ohmydate_store::StoreError) -> Self {
        Self::Refused(error.to_string())
    }
}

/// Runs `work` on the locked store. The guard is gone when it returns, so
/// no caller can hold it across a request (I13).
fn with<T>(store: &Mutex<Store>, work: impl FnOnce(&Store) -> T) -> Result<T, RoundError> {
    let guard = store
        .lock()
        .map_err(|_| RoundError::Store("the store lock is poisoned".into()))?;
    Ok(work(&guard))
}

/// One round: pull, apply, push and finish, again while the server's head
/// moves under it.
pub(crate) async fn round<T: Transport>(
    store: &Mutex<Store>,
    remote: &Remote<'_, T>,
) -> Result<Outcome, RoundError> {
    let mut outcome = Outcome::default();
    for _ in 0..ATTEMPTS {
        let config = with(store, |store| store.device_sync_read(config))?.map_err(failed)?;
        if config.state != SyncState::On {
            return Err(RoundError::NotOn(config.state));
        }
        let Some(epoch) = config.epoch.clone() else {
            return Err(RoundError::Store(
                "sync is on without a server epoch".into(),
            ));
        };
        let query = ChangesQuery {
            after: config.cursor,
            epoch,
            schema: SYNC_SCHEMA,
        };
        let pulled = match remote.changes(&query).await {
            Ok(pulled) => pulled,
            Err(RemoteError::Refused(ErrorCode::EpochMismatch)) if config.cursor == 0 => {
                rebase(store, remote, &config).await?;
                continue;
            }
            Err(error) => return Err(refused(store, error)),
        };
        let applied = with(store, |store| {
            let offset = store.device_sync_server_offset();
            store.device_sync_write(|unit| apply(unit, &config, &pulled, offset))
        })?;
        let applied = match applied {
            Ok(applied) => applied,
            Err(Failure::Refused(reason)) => return Err(stop(store, reason)),
            Err(failure) => return Err(failed(failure)),
        };
        outcome.pulled += pulled.changes.len();
        outcome.written += applied.written;
        outcome.conflicts += applied.conflicts;
        outcome.replan.extend(applied.replan);
        outcome.overlapping_terms.extend(applied.overlapping_terms);
        outcome.cursor = pulled.head;
        let Some(batch) = applied.batch else {
            return Ok(outcome);
        };
        let rev = match push(remote, &batch).await {
            Ok(rev) => rev,
            // The head moved, or the server dropped the parts of this
            // batch: pull, merge and push again.
            Err(RemoteError::Refused(ErrorCode::StaleBase | ErrorCode::UploadIncomplete)) => {
                continue;
            }
            Err(RemoteError::Refused(ErrorCode::EpochMismatch)) if pulled.head == 0 => {
                // The apply merged nothing of the server's: still cursor 0.
                rebase(store, remote, &config).await?;
                continue;
            }
            Err(error) => return Err(refused(store, error)),
        };
        let finished = with(store, |store| {
            store.device_sync_write(|unit| finish(unit.connection, &batch, rev))
        })?
        .map_err(failed)?;
        if finished {
            outcome.pushed += batch.records.len();
            outcome.cursor = rev;
        }
        return Ok(outcome);
    }
    Err(RoundError::Busy)
}

/// A device at cursor 0 holds nothing it merged from the server (DECISIONS
/// D68): it has paired, or restored a backup, and its first merge has not
/// applied yet. When the server meanwhile went back to a backup (a new
/// epoch), there is nothing of the old epoch here for the person to choose
/// about: the merge goes on under the server's epoch now, two ways. Every
/// record is still marked from when sync was turned on. A device that kept
/// a base of the old epoch (D66: disconnected, or restored a syncing
/// device's backup) is another matter: two ways, what it removed since that
/// base would come back from the server (I5), so it waits in `choose` as a
/// syncing device that met the new epoch does (D70). Anything else moved
/// meanwhile, and the round gives way as an apply would.
async fn rebase<T: Transport>(
    store: &Mutex<Store>,
    remote: &Remote<'_, T>,
    expected: &Config,
) -> Result<(), RoundError> {
    let status = match remote.status().await {
        Ok(status) => status,
        Err(error) => return Err(refused(store, error)),
    };
    if expected.epoch.as_deref() == Some(status.epoch.as_str()) {
        // Refused under the epoch the server holds: nothing to follow.
        return Err(refused(
            store,
            RemoteError::Refused(ErrorCode::EpochMismatch),
        ));
    }
    let followed = with(store, |store| {
        store.device_sync_write(|unit| follow_epoch(unit.connection, expected, &status.epoch))
    })?
    .map_err(failed)?;
    if followed {
        Ok(())
    } else {
        Err(refused(
            store,
            RemoteError::Refused(ErrorCode::EpochMismatch),
        ))
    }
}

/// Moves a device at cursor 0 to the server's epoch now; false, writing
/// nothing, when it keeps a base of the old one (DECISIONS D70).
fn follow_epoch(connection: &Connection, expected: &Config, epoch: &str) -> Result<bool, Failure> {
    let now = config(connection)?;
    if now != *expected {
        return Err(Failure::Moved(now.state));
    }
    if crate::storage::device_sync::has_base(connection)? {
        return Ok(false);
    }
    connection.execute(
        "UPDATE device_sync_config SET epoch=?1,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=1",
        [epoch],
    )?;
    Ok(true)
}

/// Sends a batch: whole when its request is within the transport's
/// limit, else in parts and a commit (DECISIONS D67). A batch over what
/// the server takes in all is refused here as the server would refuse it.
async fn push<T: Transport>(
    remote: &Remote<'_, T>,
    batch: &BatchRequest,
) -> Result<u64, RemoteError> {
    let limits = remote.transport.batch_limits();
    let whole = encode(batch)?;
    if whole.len() <= limits.whole {
        return again(|| remote.push_encoded(whole.clone())).await;
    }
    if whole.len() > limits.total {
        return Err(RemoteError::Refused(ErrorCode::TooLarge));
    }
    drop(whole);
    let ranges = batch.part_ranges(limits.part);
    let parts =
        u32::try_from(ranges.len()).map_err(|_| RemoteError::Refused(ErrorCode::TooLarge))?;
    for (index, range) in (0..parts).zip(ranges) {
        let part = batch.part(index, parts, range);
        again(|| remote.push_part(&part)).await?;
    }
    let commit = batch.commit(parts);
    again(|| remote.commit(&commit)).await
}

/// Sends a push request again, the same, while its answer is lost (I9).
async fn again<R, F: Future<Output = Result<R, RemoteError>>>(
    mut send: impl FnMut() -> F,
) -> Result<R, RemoteError> {
    let mut sends = 0;
    loop {
        sends += 1;
        match send().await {
            Err(RemoteError::Transport(TransportError::Interrupted)) if sends < SENDS => {}
            result => return result,
        }
    }
}

fn failed(failure: Failure) -> RoundError {
    match failure {
        // Another round moved the cursor meanwhile.
        Failure::Moved(SyncState::On) => RoundError::Busy,
        Failure::Moved(state) => RoundError::NotOn(state),
        Failure::Refused(reason) | Failure::Store(reason) => RoundError::Store(reason),
        Failure::Changed => RoundError::Changed,
    }
}

/// A failed request of a choice the person made, unnoted: the state stays
/// as it is (`off` before a first merge, `choose` until a choice succeeds).
fn plain(error: RemoteError) -> RoundError {
    match error {
        RemoteError::Transport(_) => RoundError::Offline,
        RemoteError::Refused(code) => RoundError::Refused(code),
        RemoteError::Malformed(reason) => RoundError::Malformed(reason),
    }
}

/// Notes a failed request; refusals that need the person move the state.
fn refused(store: &Mutex<Store>, error: RemoteError) -> RoundError {
    let (next, error) = match error {
        RemoteError::Transport(_) => (None, RoundError::Offline),
        RemoteError::Refused(code) => (
            match code {
                ErrorCode::EpochMismatch => Some(SyncState::Choose),
                ErrorCode::UpgradeRequired => Some(SyncState::Upgrade),
                ErrorCode::Revoked => Some(SyncState::Revoked),
                // The same records would be refused at every try: stop
                // and say why, instead of sending them again and again.
                ErrorCode::TooLarge | ErrorCode::InvalidRequest => Some(SyncState::Stopped),
                _ => None,
            },
            RoundError::Refused(code),
        ),
        RemoteError::Malformed(reason) => (None, RoundError::Malformed(reason)),
    };
    let reason = format!("{error:?}");
    // A failure to note it leaves the state as it was; the error stands.
    let _ = with(store, |store| {
        store.device_sync_write(|unit| note(unit.connection, next, &reason))
    });
    error
}

/// An apply that cannot succeed: the device stops (I7 kept its data and
/// cursor as they were).
fn stop(store: &Mutex<Store>, reason: String) -> RoundError {
    let _ = with(store, |store| {
        store.device_sync_write(|unit| note(unit.connection, Some(SyncState::Stopped), &reason))
    });
    RoundError::Stopped(reason)
}

/// Records a failed attempt and, while sync is still on, the state it
/// leads to. Paused or turned off meanwhile, the person's choice stands.
fn note(connection: &Connection, next: Option<SyncState>, reason: &str) -> Result<(), Failure> {
    let reason: String = reason.chars().take(ERROR_CHARS).collect();
    connection.execute(
        "UPDATE device_sync_config SET last_attempt_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),last_error=?1,
           state=CASE WHEN state='on' AND ?2 IS NOT NULL THEN ?2 ELSE state END,
           updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=1",
        params![reason, next.map(SyncState::as_str)],
    )?;
    Ok(())
}

/// What an apply did, and the batch it leaves to push.
struct Applied {
    written: usize,
    conflicts: usize,
    replan: Vec<String>,
    overlapping_terms: Vec<(String, String)>,
    batch: Option<BatchRequest>,
}

/// The order a round writes record types in: parents first.
fn position(name: &str) -> usize {
    registry()
        .iter()
        .position(|kind| kind.name() == name)
        .unwrap_or(usize::MAX)
}

fn row_key(name: &str, key: &RecordKey) -> RowKey {
    RowKey::new(name, key.parts())
}

/// The shadow's state of a record: the server's when this device last
/// synced it.
fn shadow(connection: &Connection, name: &str, key: &RecordKey) -> Result<Option<State>, Failure> {
    let row: Option<(bool, Option<String>)> = connection
        .query_row(
            "SELECT deleted,body FROM device_sync_shadow WHERE type=?1 AND key=?2",
            params![name, key.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(match row {
        None => None,
        Some((true, _)) => Some(State::Deleted),
        Some((false, body)) => Some(State::Live(Body::parse(&body.unwrap_or_default())?)),
    })
}

fn set_shadow(
    connection: &Connection,
    name: &str,
    key: &RecordKey,
    state: &State,
    rev: u64,
) -> Result<(), Failure> {
    connection.execute(
        "INSERT INTO device_sync_shadow(type,key,deleted,body,rev) VALUES(?1,?2,?3,?4,?5)
         ON CONFLICT(type,key) DO UPDATE SET deleted=excluded.deleted,body=excluded.body,rev=excluded.rev",
        params![
            name,
            key.as_str(),
            state.is_deleted(),
            state.body().map(Body::as_str),
            i64::try_from(rev).unwrap_or(i64::MAX)
        ],
    )?;
    Ok(())
}

/// The records the triggers marked: this device's changes not pushed yet.
fn marks(connection: &Connection) -> Result<BTreeSet<(String, String)>, Failure> {
    let mut statement = connection.prepare("SELECT type,key FROM device_sync_dirty")?;
    let marks = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    Ok(marks)
}

fn mark(connection: &Connection, name: &str, key: &RecordKey, marked: bool) -> Result<(), Failure> {
    let sql = if marked {
        "INSERT OR IGNORE INTO device_sync_dirty(type,key) VALUES(?1,?2)"
    } else {
        "DELETE FROM device_sync_dirty WHERE type=?1 AND key=?2"
    };
    connection.execute(sql, params![name, key.as_str()])?;
    Ok(())
}

/// This device's state of a record: its body, or none.
fn local(
    connection: &Connection,
    kind: &dyn Kind,
    key: &RecordKey,
) -> Result<Option<State>, Failure> {
    Ok(kind.read(connection, key)?.map(State::Live))
}

/// This device's state of a record that the server holds live too, with the
/// server's value of the fields the planner's repair numbers across rows
/// (`sync_repair::NUMBERED`, a plan version's `seq`), so a merge keeps the
/// server's numbers: they hold among themselves, and the repair numbers
/// the versions the server does not hold. A number of this device's (a
/// restored one, or one a repair here gave before the server renumbered the
/// version) would otherwise meet another version's the moment the round
/// writes it, and the round would fail at every try.
fn with_server_numbers(
    name: &str,
    mine: Option<&State>,
    theirs: &State,
) -> Result<Option<State>, Failure> {
    let (Some(State::Live(body)), State::Live(server)) = (mine, theirs) else {
        return Ok(mine.cloned());
    };
    let server = server.fields();
    let mut fields = body.fields();
    let mut changed = false;
    for (_, field) in sync_repair::NUMBERED
        .iter()
        .filter(|(table, _)| *table == name)
    {
        if let Some(value) = server.get(*field) {
            if fields.get(*field) != Some(value) {
                fields.insert((*field).to_owned(), value.clone());
                changed = true;
            }
        }
    }
    if changed {
        Ok(Some(State::Live(Body::new(&fields)?)))
    } else {
        Ok(mine.cloned())
    }
}

/// Whether this device holds `state`: the body, or no row for a tombstone.
fn holds(local: Option<&State>, state: &State) -> bool {
    match state {
        State::Deleted => local.is_none(),
        State::Live(_) => local == Some(state),
    }
}

fn json(value: Option<&Value>) -> Option<String> {
    value.map(canonical::to_string)
}

/// Writes a value this device lost to its conflict log.
fn log_conflict(
    connection: &Connection,
    name: &str,
    key: &RecordKey,
    conflict: &Conflict,
    rev: u64,
) -> Result<(), Failure> {
    let (field, mine, kept) = match conflict {
        Conflict::Field { field, mine, kept } => (
            Some(field.as_str()),
            json(mine.as_ref()),
            json(kept.as_ref()),
        ),
        Conflict::Deleted { mine } => (None, Some(mine.as_str().to_owned()), None),
    };
    connection.execute(
        "INSERT INTO device_sync_conflicts(type,key,field,mine,kept,rev) VALUES(?1,?2,?3,?4,?5,?6)",
        params![
            name,
            key.as_str(),
            field,
            mine,
            kept,
            i64::try_from(rev).unwrap_or(i64::MAX)
        ],
    )?;
    Ok(())
}

/// What a repair changed of a row this device had changed: its values
/// before the repair against after, as conflicts (only values, as a merge
/// logs them).
fn repair_conflicts(kind: &dyn Kind, before: Option<&Body>, after: Option<&Body>) -> Vec<Conflict> {
    match (before, after) {
        (Some(before), None) => vec![Conflict::Deleted {
            mine: before.clone(),
        }],
        (Some(before), Some(after)) => {
            let (before, after) = (before.fields(), after.fields());
            let policies = kind.policies();
            let names: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
            names
                .into_iter()
                .filter(|name| {
                    policies.of(name) == Policy::Value && before.get(*name) != after.get(*name)
                })
                .map(|name| Conflict::Field {
                    field: name.clone(),
                    mine: before.get(name).cloned(),
                    kept: after.get(name).cloned(),
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

/// Checks the foreign keys of every synced table.
fn foreign_keys(connection: &Connection) -> Result<(), Failure> {
    for kind in registry() {
        for watch in kind.watches() {
            let mut statement =
                connection.prepare(&format!("PRAGMA foreign_key_check(\"{}\")", watch.table))?;
            if statement.query([])?.next()?.is_some() {
                return Err(Failure::Refused(format!(
                    "a row of {} references a missing row",
                    watch.table
                )));
            }
        }
    }
    Ok(())
}

fn planner_rules(connection: &Connection) -> Result<(), Failure> {
    foreign_keys(connection)?;
    let broken = invariants::check(connection)?;
    if broken.is_empty() {
        Ok(())
    } else {
        Err(Failure::Refused(format!(
            "{} planner rules broken after the merge",
            broken.len()
        )))
    }
}

/// The foreign keys of every synced table and the planner's invariants,
/// for a change made outside a round (내 값으로 되돌리기): `Err` says what
/// broke, in English.
pub(crate) fn check_rules(connection: &Connection) -> Result<(), String> {
    planner_rules(connection).map_err(|failure| match failure {
        Failure::Moved(state) => format!("sync moved to {}", state.as_str()),
        Failure::Refused(reason) | Failure::Store(reason) => reason,
        Failure::Changed => "the records changed".to_owned(),
    })
}

/// Step 2: applies what was pulled and reads what to push.
/// `server_offset_ms`: the server's clock minus this device's, for the
/// repair (DECISIONS D72).
fn apply(
    unit: &Unit<'_>,
    expected: &Config,
    pulled: &Pulled,
    server_offset_ms: i64,
) -> Result<Applied, Failure> {
    let connection = unit.connection;
    let now = config(connection)?;
    if now != *expected {
        return Err(Failure::Moved(now.state));
    }
    let merged = merge_pulled(unit, pulled, server_offset_ms)?;
    connection.execute(
        "UPDATE device_sync_config SET cursor=?1,last_attempt_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=1",
        params![i64::try_from(pulled.head).unwrap_or(i64::MAX)],
    )?;
    let records = outgoing(connection)?;
    let batch = if records.is_empty() {
        succeeded(connection)?;
        None
    } else {
        Some(BatchRequest {
            batch_id: unit.ids.next_id().to_string(),
            base: pulled.head,
            epoch: expected.epoch.clone().unwrap_or_default(),
            schema: SYNC_SCHEMA,
            records,
        })
    };
    let repairs = merged.repairs;
    Ok(Applied {
        written: merged.written,
        conflicts: merged.conflicts,
        replan: repairs.replan.iter().map(ToString::to_string).collect(),
        overlapping_terms: repairs
            .overlapping_terms
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect(),
        batch,
    })
}

/// What [`merge_pulled`] did.
struct MergedPulled {
    /// Rows written.
    written: usize,
    /// Entries written to the conflict log.
    conflicts: usize,
    repairs: Repairs,
}

/// The merge of an apply, all that it writes but the cursor: each pulled
/// record is written as the server holds it or, where this device has a
/// change of it (its mark), merged with it; the planner's rules are
/// repaired around the writes and checked; the shadow takes the pulled
/// records, the conflict log what this device lost (to a merge or to a
/// repair of a row it had changed), and the marks follow. 합치기 미리 보기
/// runs it as 합치기's first round would, in a transaction it rolls back
/// (`choices::rehearse`), so the conflicts it announces are the ones a
/// merge logs.
fn merge_pulled(
    unit: &Unit<'_>,
    pulled: &Pulled,
    server_offset_ms: i64,
) -> Result<MergedPulled, Failure> {
    let connection = unit.connection;
    let pending = marks(connection)?;
    let mut changes = Vec::with_capacity(pulled.changes.len());
    for change in &pulled.changes {
        let name = change.record.kind.as_str();
        let kind = kind(name)
            .ok_or_else(|| Failure::Refused(format!("a record of the unknown type {name}")))?;
        changes.push((position(name), kind, change));
    }
    changes.sort_by(|a, b| (a.0, &a.2.record.key).cmp(&(b.0, &b.2.record.key)));

    // Each record's new state, read before anything is written: the
    // server's, merged with this device's change where it has one.
    let mut targets = Vec::with_capacity(changes.len());
    let mut lost = Vec::new();
    for (_, kind, change) in &changes {
        let (name, key) = (kind.name(), &change.record.key);
        let theirs = &change.record.state;
        let mine = local(connection, *kind, key)?;
        let state = if pending.contains(&(name.to_owned(), key.as_str().to_owned())) {
            let base = shadow(connection, name, key)?;
            let numbered = with_server_numbers(name, mine.as_ref(), theirs)?;
            let merged = merge(
                &kind.policies(),
                base.as_ref(),
                numbered.as_ref(),
                Some(theirs),
            )?;
            lost.extend(
                merged
                    .conflicts
                    .into_iter()
                    .map(|conflict| (*kind, key, conflict, change.rev)),
            );
            merged.state.unwrap_or_else(|| theirs.clone())
        } else {
            theirs.clone()
        };
        let write = !holds(mine.as_ref(), &state);
        targets.push((*kind, key, state, write));
    }
    // A pending record's values before the repair: merged if pulled, else
    // this device's.
    let mut before = BTreeMap::new();
    for (name, text) in &pending {
        let Some(kind) = kind(name) else { continue };
        let key = RecordKey::parse(text)?;
        let state = match targets
            .iter()
            .find(|(k, target, ..)| k.name() == name && **target == key)
        {
            Some((_, _, state, _)) => state.body().cloned(),
            None => kind.read(connection, &key)?,
        };
        before.insert((name.clone(), text.clone()), state);
    }

    let pulled_rows: BTreeSet<RowKey> = changes
        .iter()
        .map(|(_, kind, change)| row_key(kind.name(), &change.record.key))
        .collect();
    let pending_rows: BTreeSet<RowKey> = pending
        .iter()
        .filter_map(|(name, text)| RecordKey::parse(text).ok().map(|key| row_key(name, &key)))
        .collect();
    let prepared = sync_repair::prepare(
        unit,
        Round {
            pulled: &pulled_rows,
            pending: &pending_rows,
            server_offset_ms,
        },
    )?;
    let mut written = 0;
    for (kind, key, state, write) in &targets {
        if *write {
            kind.write(connection, key, state)?;
            written += 1;
        }
    }
    write_again(
        connection,
        targets
            .iter()
            .filter(|(.., write)| *write)
            .map(|(kind, key, state, _)| (*kind, *key, state)),
    )?;
    let repairs: Repairs = prepared.finish(unit)?;
    planner_rules(connection)?;

    // The shadow, the conflict log and the marks. The log is pruned before
    // this round's entries go in, so none of them goes with it (I4).
    prune(connection)?;
    for (_, kind, change) in &changes {
        set_shadow(
            connection,
            kind.name(),
            &change.record.key,
            &change.record.state,
            change.rev,
        )?;
    }
    for (kind, key, conflict, rev) in &lost {
        log_conflict(connection, kind.name(), key, conflict, *rev)?;
    }
    let mut conflicts = lost.len();
    for repaired in &repairs.changed {
        let name = repaired.row.table.as_str();
        let Some(kind) = kind(name) else { continue };
        let key = RecordKey::new(repaired.row.key.clone())?;
        let Some(was) = before.get(&(name.to_owned(), key.as_str().to_owned())) else {
            continue;
        };
        let now = kind.read(connection, &key)?;
        for conflict in repair_conflicts(kind, was.as_ref(), now.as_ref()) {
            log_conflict(connection, name, &key, &conflict, pulled.head.max(1))?;
            conflicts += 1;
        }
    }
    for (_, kind, change) in &changes {
        let key = &change.record.key;
        let now = local(connection, *kind, key)?;
        mark(
            connection,
            kind.name(),
            key,
            !holds(now.as_ref(), &change.record.state),
        )?;
    }
    Ok(MergedPulled {
        written,
        conflicts,
        repairs,
    })
}

/// Every marked record whose state differs from the shadow, in apply
/// order; marks with nothing to push go.
fn outgoing(connection: &Connection) -> Result<Vec<Record>, Failure> {
    let mut records = Vec::new();
    for (name, text) in marks(connection)? {
        // A mark no registered type reads (a newer build's) waits.
        let Some(kind) = kind(&name) else { continue };
        let key = RecordKey::parse(&text)?;
        let shadow = shadow(connection, &name, &key)?;
        let state = match (local(connection, kind, &key)?, &shadow) {
            (Some(state), _) => state,
            (None, Some(State::Live(_))) => State::Deleted,
            // Never on the server, or deleted there too.
            (None, _) => {
                mark(connection, &name, &key, false)?;
                continue;
            }
        };
        if shadow.as_ref() == Some(&state) {
            mark(connection, &name, &key, false)?;
            continue;
        }
        records.push(Record::new(RecordType::new(name)?, key, state));
    }
    records.sort_by(|a, b| {
        (position(a.kind.as_str()), &a.key).cmp(&(position(b.kind.as_str()), &b.key))
    });
    Ok(records)
}

fn succeeded(connection: &Connection) -> Result<(), Failure> {
    connection.execute(
        "UPDATE device_sync_config SET last_success_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),last_error=NULL WHERE id=1",
        [],
    )?;
    Ok(())
}

/// The conflict log keeps 30 days. Past its newest 200 entries it drops
/// only the ones already reverted: a value the person has not taken back
/// stays listed for its 30 days however many a round logs (I4).
fn prune(connection: &Connection) -> Result<(), Failure> {
    connection.execute(
        &format!(
            "DELETE FROM device_sync_conflicts WHERE created_at<strftime('%Y-%m-%dT%H:%M:%fZ','now','-{CONFLICT_DAYS} days')
               OR (reverted_at IS NOT NULL
                   AND id NOT IN (SELECT id FROM device_sync_conflicts ORDER BY id DESC LIMIT {CONFLICTS_KEPT}))"
        ),
        [],
    )?;
    Ok(())
}

/// Writes again each record whose write did not hold its state, once every
/// record of the apply is written: a type's write may keep a rule that
/// looks at other records, which an earlier write could not see yet (the
/// last selected 열람실 stays until another is selected; review 4). A
/// write that still cannot hold its state leaves the record as its type
/// does (marked, so the next push says what this device holds).
fn write_again<'a>(
    connection: &Connection,
    writes: impl IntoIterator<Item = (&'a dyn Kind, &'a RecordKey, &'a State)>,
) -> Result<(), Failure> {
    for (kind, key, state) in writes {
        if !holds(local(connection, kind, key)?.as_ref(), state) {
            kind.write(connection, key, state)?;
        }
    }
    Ok(())
}

/// Step 4: the pushed records are the shadow at `rev`. False when the
/// device moved on meanwhile (turned off, or another cursor): the next pull
/// brings the batch back and comes to the same state.
fn finish(connection: &Connection, batch: &BatchRequest, rev: u64) -> Result<bool, Failure> {
    let now = config(connection)?;
    if now.state == SyncState::Off
        || now.cursor != batch.base
        || now.epoch.as_deref() != Some(&batch.epoch)
    {
        return Ok(false);
    }
    for record in &batch.records {
        let name = record.kind.as_str();
        set_shadow(connection, name, &record.key, &record.state, rev)?;
        if let Some(kind) = kind(name) {
            let local = local(connection, kind, &record.key)?;
            if holds(local.as_ref(), &record.state) {
                mark(connection, name, &record.key, false)?;
            }
        }
    }
    connection.execute(
        "UPDATE device_sync_config SET cursor=?1 WHERE id=1",
        params![i64::try_from(rev).unwrap_or(i64::MAX)],
    )?;
    succeeded(connection)?;
    Ok(true)
}

pub(crate) mod choices;
pub(crate) use choices::{adopt, compare, preview, upload, Start};
