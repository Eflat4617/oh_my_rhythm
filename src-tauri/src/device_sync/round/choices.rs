//! The person's choices about this device's records and the server's
//! (PHASE5-PLAN §2.7, §2.8; docs/SYNC.md "First enable", "Matching a device
//! to the server", "Restoring a device"). Each runs only when the person
//! presses its button (I1, I12) and holds the store only in its
//! transactions, never across a request (I13).
//!
//! * [`preview`] (합치기 미리 보기): before sync is on, what a first merge
//!   would do: records on the server only, on this device only, under one
//!   key with different values, and this device's records the server
//!   deleted; from a base this device kept of the server (DECISIONS D66),
//!   also what it changed and removed since; and what the merge would write
//!   to the conflict log, from the round's own merge run in a transaction
//!   rolled back. Nothing is written.
//! * [`adopt`] (이 기기를 서버에 맞추기; from `off`, 서버 자료로 시작): this
//!   device's synced records become the server's. The commands make a local
//!   backup first and pass its digest: a change made after the backup
//!   refuses the adoption, so every value it replaces is in that backup
//!   (I4's exception).
//! * [`upload`] (복원한 자료를 서버에 올리기): after a restore here or there,
//!   this device's records are pushed over the server's, the restored side
//!   winning (`merge_restored`, the one intended resurrection, I5). The
//!   server backs itself up first (`POST /v1/backups`) and the push goes on
//!   only from the head that backup holds (I4).
//! * [`compare`] (요약값 확인): this device's digest against the server's.

use rhythm_device_sync::wire::ServerBackup;
use rhythm_device_sync::{merge_restored, Digest};
use serde::Serialize;
use serde_json::Map;

use super::*;
use crate::device_sync::conflicts::label;
use crate::device_sync::records::local_digest;
use crate::device_sync::triggers;

/// One record type's part of a [`DeviceSyncPreview`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct DeviceSyncPreviewKind {
    /// The record type, as the wire names it.
    pub(crate) kind: String,
    /// What it is, in Korean.
    pub(crate) label: &'static str,
    pub(crate) server_only: u64,
    pub(crate) local_only: u64,
    pub(crate) differing: u64,
    pub(crate) deleted_here: u64,
    pub(crate) changed_here: u64,
    pub(crate) removed_here: u64,
    /// Entries the merge would write to the conflict log for records of
    /// this type.
    pub(crate) conflicts: u64,
}

/// What 합치기 would do (PHASE5-PLAN §2.7): this device's records against
/// the server's, before sync is on. A record on one side only stays; under
/// one key with different values, the server's values stay and this
/// device's go to its conflict log; one the server deleted goes here too
/// (a deletion stands, I5). A device that keeps a base of the server's
/// records at the server's epoch now (since 이 기기 연결 끊기, or from a
/// restored backup; DECISIONS D66) merges three ways from it: a record only
/// the server changed since takes the server's values and is not counted,
/// one only this device changed goes up (`changed_here`), one both changed
/// apart is `differing`, and one this device removed is removed on the
/// server too (`removed_here`).
///
/// What goes to the conflict log (`conflicts`) is not read off these
/// counts: a record under one key with different values may lose nothing
/// (only a value the merge takes the later of differs, or a counter), and
/// the planner's repair after the merge may log a value of a record that
/// differed in nothing (a task moved from this device's Inbox to the
/// server's). The preview runs the merge of 합치기's first round itself on
/// this device's records, in a transaction it rolls back ([`rehearse`]),
/// and counts what it logged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct DeviceSyncPreview {
    /// The server holds no record yet: 합치기 pushes all of this device's.
    pub(crate) server_empty: bool,
    /// Records the server holds, tombstones not counted.
    pub(crate) server_records: u64,
    pub(crate) local_records: u64,
    pub(crate) server_only: u64,
    pub(crate) local_only: u64,
    /// Records under one key with different values on the two sides.
    pub(crate) differing: u64,
    /// This device's records the server holds as deleted.
    pub(crate) deleted_here: u64,
    /// From a kept base: records this device changed since and the server
    /// did not, whose values go up.
    pub(crate) changed_here: u64,
    /// From a kept base: records this device removed since, which the
    /// merge removes on the server too.
    pub(crate) removed_here: u64,
    /// Entries the merge would write to this device's conflict log: each
    /// value of this device the server's value kept (by the merge, or by
    /// the planner's repair after it) and each record of this device a
    /// deletion took. 0 when the merge would not merge (`waits_for_choice`)
    /// or could not apply the server's records (it stops, logging nothing).
    pub(crate) conflicts: u64,
    /// Of `conflicts`, the records a deletion took: their entries keep this
    /// device's body, but a deleted record is not brought back (I5).
    pub(crate) deleted_conflicts: u64,
    /// This device keeps a base of a server epoch the server has left (it
    /// went back to a backup since): 합치기 would not merge but wait in
    /// `choose` (DECISIONS D70), and the counts are of a two-way merge that
    /// will not happen.
    pub(crate) waits_for_choice: bool,
    /// The same, by record type, for the types with anything to say.
    pub(crate) kinds: Vec<DeviceSyncPreviewKind>,
}

/// 합치기 미리 보기: reads the server's records (`GET /v1/status` for its
/// epoch, then every record from rev 0) and compares them with this
/// device's, from the base it kept when that is of the server's epoch now.
/// A base of another epoch is no base of this merge: with none the merge goes
/// two ways under the epoch now (DECISIONS D68), and with one it waits in
/// `choose` instead (D70), which `waits_for_choice` says before the person
/// presses on. What the merge would log it counts by running the merge
/// ([`rehearse`]). Only for a paired device with sync off; whatever it
/// runs is rolled back, so it writes nothing.
///
/// The counts are of the server's records now. Another device that pushes
/// before 합치기 pulls, or the clock passing a block's start before then
/// (the repair's "already started"), can make the merge log otherwise; 합치기
/// does not read the preview again.
pub(crate) async fn preview<T: Transport>(
    store: &Mutex<Store>,
    remote: &Remote<'_, T>,
) -> Result<DeviceSyncPreview, RoundError> {
    let now = with(store, |store| store.device_sync_read(config))?.map_err(failed)?;
    if now.state != SyncState::Off {
        return Err(RoundError::NotOn(now.state));
    }
    let status = remote.status().await.map_err(plain)?;
    let based = now.epoch.as_deref() == Some(status.epoch.as_str());
    let pulled = remote
        .changes(&ChangesQuery {
            after: 0,
            epoch: status.epoch.clone(),
            schema: SYNC_SCHEMA,
        })
        .await
        .map_err(plain)?;
    with(store, |store| {
        let offset = store.device_sync_server_offset();
        store.device_sync_rehearse(|unit| {
            let mut preview = compare_first(unit.connection, &pulled, based)?;
            if !preview.waits_for_choice {
                match rehearse(unit, &status.epoch, &pulled, offset) {
                    Ok(logged) => preview.count_conflicts(logged),
                    // The merge would stop (I7: its round rolls back whole)
                    // and log nothing.
                    Err(Failure::Refused(_)) => {}
                    Err(failure) => return Err(failure),
                }
            }
            Ok(preview)
        })
    })?
    .map_err(failed)
}

/// What [`rehearse`] found in the conflict log: per record type, its
/// entries and, of them, the records a deletion took.
type Logged = BTreeMap<String, (u64, u64)>;

impl DeviceSyncPreview {
    /// Adds what the merge would log, in total and by record type.
    fn count_conflicts(&mut self, logged: Logged) {
        let mut kinds: BTreeMap<(usize, String), DeviceSyncPreviewKind> =
            std::mem::take(&mut self.kinds)
                .into_iter()
                .map(|counts| ((position(&counts.kind), counts.kind.clone()), counts))
                .collect();
        for (name, (entries, deleted)) in logged {
            self.conflicts += entries;
            self.deleted_conflicts += deleted;
            kinds
                .entry((position(&name), name.clone()))
                .or_insert_with(|| DeviceSyncPreviewKind {
                    label: label(&name),
                    kind: name,
                    ..DeviceSyncPreviewKind::default()
                })
                .conflicts += entries;
        }
        self.kinds = kinds.into_values().collect();
    }
}

/// 합치기's first round up to what it logs, in the caller's transaction,
/// which the caller rolls back: sync turns on as 합치기 turns it on (the
/// triggers come and mark every record), the device follows the server's
/// epoch now as the round's rebase does when it keeps no base of another
/// (DECISIONS D68), and the round's own merge ([`merge_pulled`]) applies
/// what the preview pulled. Then it reads the conflict log's new entries.
/// `Failure::Refused` when the merge cannot apply the server's records:
/// the round would stop instead.
fn rehearse(
    unit: &Unit<'_>,
    epoch: &str,
    pulled: &Pulled,
    server_offset_ms: i64,
) -> Result<Logged, Failure> {
    let connection = unit.connection;
    crate::storage::device_sync::change_state(connection, SyncState::Off, SyncState::On)
        .map_err(Failure::Store)?
        .map_err(Failure::Moved)?;
    let now = config(connection)?;
    if now.epoch.as_deref() != Some(epoch) && !follow_epoch(connection, &now, epoch)? {
        // A base of an epoch the server left: the round waits in `choose`
        // (D70), merging nothing.
        return Ok(Logged::new());
    }
    let last: i64 = connection.query_row(
        "SELECT coalesce(max(id),0) FROM device_sync_conflicts",
        [],
        |row| row.get(0),
    )?;
    merge_pulled(unit, pulled, server_offset_ms)?;
    let mut statement = connection.prepare(
        "SELECT type,count(*),sum(field IS NULL) FROM device_sync_conflicts WHERE id>?1 GROUP BY type",
    )?;
    let logged = statement
        .query_map([last], |row| {
            let (name, entries, deleted): (String, i64, i64) =
                (row.get(0)?, row.get(1)?, row.get(2)?);
            Ok((
                name,
                (
                    u64::try_from(entries).unwrap_or_default(),
                    u64::try_from(deleted).unwrap_or_default(),
                ),
            ))
        })?
        .collect::<Result<Logged, _>>()?;
    Ok(logged)
}

/// The base a first merge starts from for a record: the shadow this device
/// kept, when it is of the server's epoch (`based`).
fn base(
    connection: &Connection,
    based: bool,
    name: &str,
    key: &RecordKey,
) -> Result<Option<State>, Failure> {
    if based {
        shadow(connection, name, key)
    } else {
        Ok(None)
    }
}

fn compare_first(
    connection: &Connection,
    pulled: &Pulled,
    based: bool,
) -> Result<DeviceSyncPreview, Failure> {
    let mut server: BTreeMap<(String, String), &State> = pulled
        .changes
        .iter()
        .map(|change| {
            (
                (
                    change.record.kind.as_str().to_owned(),
                    change.record.key.as_str().to_owned(),
                ),
                &change.record.state,
            )
        })
        .collect();
    let mut preview = DeviceSyncPreview {
        server_records: u64::try_from(server.values().filter(|state| !state.is_deleted()).count())
            .unwrap_or(u64::MAX),
        ..DeviceSyncPreview::default()
    };
    preview.server_empty = preview.server_records == 0;
    preview.waits_for_choice = !based && crate::storage::device_sync::has_base(connection)?;
    let mut kinds = BTreeMap::new();
    for kind in registry() {
        let name = kind.name();
        for (key, body) in kind.read_all(connection)? {
            preview.local_records += 1;
            match server.remove(&(name.to_owned(), key.as_str().to_owned())) {
                None => {
                    preview.local_only += 1;
                    add(&mut kinds, name, |counts| counts.local_only += 1);
                }
                Some(State::Deleted) => {
                    preview.deleted_here += 1;
                    add(&mut kinds, name, |counts| counts.deleted_here += 1);
                }
                Some(theirs @ State::Live(body_there)) if *body_there != body => {
                    let mine = State::Live(body);
                    match base(connection, based, name, &key)? {
                        // Two ways: the server's values stay, this device's
                        // are logged.
                        None => {
                            preview.differing += 1;
                            add(&mut kinds, name, |counts| counts.differing += 1);
                        }
                        Some(base) => {
                            let merged =
                                merge(&kind.policies(), Some(&base), Some(&mine), Some(theirs))?;
                            if !merged.conflicts.is_empty() {
                                preview.differing += 1;
                                add(&mut kinds, name, |counts| counts.differing += 1);
                            } else if merged.state.as_ref() != Some(theirs) {
                                preview.changed_here += 1;
                                add(&mut kinds, name, |counts| counts.changed_here += 1);
                            }
                        }
                    }
                }
                Some(State::Live(_)) => {}
            }
        }
    }
    for ((name, text), state) in server {
        if state.is_deleted() {
            continue;
        }
        let removed = match (kind(&name), based) {
            (Some(kind), true) => {
                let key = RecordKey::parse(&text)?;
                match shadow(connection, &name, &key)? {
                    // Removed here since the base: the merge reads the
                    // missing row as this device's deletion.
                    Some(base @ State::Live(_)) => {
                        merge(&kind.policies(), Some(&base), None, Some(state))?
                            .state
                            .is_none_or(|merged| merged.is_deleted())
                    }
                    _ => false,
                }
            }
            _ => false,
        };
        if removed {
            preview.removed_here += 1;
            add(&mut kinds, &name, |counts| counts.removed_here += 1);
        } else {
            preview.server_only += 1;
            add(&mut kinds, &name, |counts| counts.server_only += 1);
        }
    }
    preview.kinds = kinds.into_values().collect();
    Ok(preview)
}

/// Counts one record of type `name` in its type's part of a preview.
fn add(
    kinds: &mut BTreeMap<(usize, String), DeviceSyncPreviewKind>,
    name: &str,
    bump: fn(&mut DeviceSyncPreviewKind),
) {
    let counts = kinds
        .entry((position(name), name.to_owned()))
        .or_insert_with(|| DeviceSyncPreviewKind {
            kind: name.to_owned(),
            label: label(name),
            ..DeviceSyncPreviewKind::default()
        });
    bump(counts);
}

/// Where [`adopt`] may start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Start {
    /// 이 기기를 서버에 맞추기: any state but `off` and `revoked`; the way out
    /// of `stopped` and the first choice of `choose`.
    Paired,
    /// 서버 자료로 시작: a paired device with sync off, instead of 합치기.
    /// The change triggers come with the adoption.
    Off,
}

/// "이 기기를 서버에 맞추기" (PHASE5-PLAN §2.8) and "서버 자료로 시작" (§2.7):
/// every synced record of this device becomes the server's, under the
/// server's epoch now; records the server lacks or deleted go. Marks and the
/// shadow start over and the state is `on`.
///
/// Counters stay monotonic here (docs/SYNC.md "Counters"): where this
/// device holds a record's counter at or above the server's with other
/// content, the server's content is written with this device's counter
/// plus one, and the record goes up with the next push (the planner's
/// availability refuses a lower version outright). Nothing is logged: the
/// person chose the server's (I4's exception), after the local backup whose
/// digest `guard` is; a device whose records no longer have that digest is
/// left as it was ([`RoundError::Changed`]).
pub(crate) async fn adopt<T: Transport>(
    store: &Mutex<Store>,
    remote: &Remote<'_, T>,
    start: Start,
    guard: Option<Digest>,
) -> Result<Outcome, RoundError> {
    let state = with(store, |store| store.device_sync_read(config))?
        .map_err(failed)?
        .state;
    let allowed = match start {
        Start::Paired => !matches!(state, SyncState::Off | SyncState::Revoked),
        Start::Off => state == SyncState::Off,
    };
    if !allowed {
        return Err(RoundError::NotOn(state));
    }
    let fail = |error: RemoteError| match start {
        Start::Paired => refused(store, error),
        Start::Off => plain(error),
    };
    let status = remote.status().await.map_err(fail)?;
    let query = ChangesQuery {
        after: 0,
        epoch: status.epoch.clone(),
        schema: SYNC_SCHEMA,
    };
    let pulled = remote.changes(&query).await.map_err(fail)?;
    let adopted = with(store, |store| {
        let offset = store.device_sync_server_offset();
        store.device_sync_write(|unit| {
            adopt_apply(unit, state, &status.epoch, &pulled, guard, offset)
        })
    })?
    .map_err(|failure| match failure {
        Failure::Refused(reason) => RoundError::Stopped(reason),
        other => failed(other),
    })?;
    Ok(Outcome {
        pulled: pulled.changes.len(),
        written: adopted.written,
        replan: adopted.replan,
        overlapping_terms: adopted.overlapping_terms,
        cursor: pulled.head,
        ..Outcome::default()
    })
}

/// What an adoption or an upload wrote.
struct Wrote {
    written: usize,
    replan: Vec<String>,
    overlapping_terms: Vec<(String, String)>,
}

impl Wrote {
    fn of(written: usize, repairs: &Repairs) -> Self {
        Self {
            written,
            replan: repairs.replan.iter().map(ToString::to_string).collect(),
            overlapping_terms: repairs
                .overlapping_terms
                .iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
        }
    }
}

/// This device's digest is still the one its local backup holds.
fn unchanged_since(connection: &Connection, guard: Option<Digest>) -> Result<(), Failure> {
    match guard {
        Some(guard) if local_digest(connection)?.0 != guard => Err(Failure::Changed),
        _ => Ok(()),
    }
}

/// The server's state of a record as an adoption writes it here: with every
/// counter (`Policy::Version`) kept at or above this device's. A counter
/// value never names two contents on one device (docs/SYNC.md "Counters"),
/// so where this device's counter is at or above the server's and the
/// content differs, the server's content takes this device's counter plus
/// one; with the same content, this device's counter. The record then
/// differs from the server's and goes up with the next push.
fn ahead(kind: &dyn Kind, local: Option<&State>, server: &State) -> Result<State, Failure> {
    let (Some(State::Live(mine)), State::Live(theirs)) = (local, server) else {
        return Ok(server.clone());
    };
    let policies = kind.policies();
    let mine = mine.fields();
    let mut fields = theirs.fields();
    let counters: BTreeSet<String> = mine
        .keys()
        .chain(fields.keys())
        .filter(|name| policies.of(name) == Policy::Version)
        .cloned()
        .collect();
    let content = |body: &Map<String, Value>| -> Vec<(String, Value)> {
        body.iter()
            .filter(|(name, _)| !counters.contains(*name))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect()
    };
    let same = content(&mine) == content(&fields);
    let mut raised = false;
    for name in &counters {
        let here = mine.get(name).and_then(Value::as_i64);
        let there = fields.get(name).and_then(Value::as_i64);
        let (Some(here), Some(there)) = (here, there) else {
            continue;
        };
        let keep = if same { here } else { here.saturating_add(1) };
        if keep > there {
            fields.insert(name.clone(), Value::from(keep));
            raised = true;
        }
    }
    if raised {
        Ok(State::Live(Body::new(&fields)?))
    } else {
        Ok(server.clone())
    }
}

/// The server's records by apply order and key, with their types.
type ServerRecords<'p> = BTreeMap<(usize, RecordKey), (&'static dyn Kind, &'p State)>;

fn server_records(pulled: &Pulled) -> Result<ServerRecords<'_>, Failure> {
    let mut server = BTreeMap::new();
    for change in &pulled.changes {
        let name = change.record.kind.as_str();
        let kind = kind(name)
            .ok_or_else(|| Failure::Refused(format!("a record of the unknown type {name}")))?;
        server.insert(
            (position(name), change.record.key.clone()),
            (kind, &change.record.state),
        );
    }
    Ok(server)
}

/// The shadow becomes the server's records at `pulled`.
fn replace_shadow(connection: &Connection, pulled: &Pulled) -> Result<(), Failure> {
    connection.execute("DELETE FROM device_sync_shadow", [])?;
    for change in &pulled.changes {
        set_shadow(
            connection,
            change.record.kind.as_str(),
            &change.record.key,
            &change.record.state,
            change.rev,
        )?;
    }
    Ok(())
}

fn adopt_apply(
    unit: &Unit<'_>,
    expected: SyncState,
    epoch: &str,
    pulled: &Pulled,
    guard: Option<Digest>,
    server_offset_ms: i64,
) -> Result<Wrote, Failure> {
    let connection = unit.connection;
    let now = config(connection)?.state;
    if now != expected {
        return Err(Failure::Moved(now));
    }
    unchanged_since(connection, guard)?;
    let server = server_records(pulled)?;
    // What goes: this device's records the server lacks or deleted,
    // children first.
    let mut removals = Vec::new();
    for (index, kind) in registry().iter().enumerate().rev() {
        if !kind.deletable() {
            continue;
        }
        for (key, _) in kind.read_all(connection)? {
            match server.get(&(index, key.clone())) {
                Some((_, State::Live(_))) => {}
                _ => removals.push((kind.as_ref(), key)),
            }
        }
    }
    let mut writes = Vec::new();
    let mut raised = Vec::new();
    for ((_, key), (kind, state)) in &server {
        if let State::Live(_) = state {
            let here = local(connection, *kind, key)?;
            let target = ahead(*kind, here.as_ref(), state)?;
            if target != **state {
                raised.push((*kind, key));
            }
            if !holds(here.as_ref(), &target) {
                writes.push((*kind, key, target));
            }
        }
    }
    let rows: BTreeSet<RowKey> = server
        .iter()
        .map(|((_, key), (kind, _))| row_key(kind.name(), key))
        .chain(removals.iter().map(|(kind, key)| row_key(kind.name(), key)))
        .collect();
    let nothing = BTreeSet::new();
    let prepared = sync_repair::prepare(
        unit,
        Round {
            pulled: &rows,
            pending: &nothing,
            server_offset_ms,
        },
    )?;
    for (kind, key) in &removals {
        kind.write(connection, key, &State::Deleted)?;
    }
    for (kind, key, state) in &writes {
        kind.write(connection, key, state)?;
    }
    let deleted = State::Deleted;
    write_again(
        connection,
        removals
            .iter()
            .map(|(kind, key)| (*kind, key, &deleted))
            .chain(writes.iter().map(|(kind, key, state)| (*kind, *key, state))),
    )?;
    let repairs = prepared.finish(unit)?;
    planner_rules(connection)?;
    if expected == SyncState::Off {
        // 서버 자료로 시작 turns sync on: from here the triggers mark changes.
        triggers::install(connection)?;
    }
    replace_shadow(connection, pulled)?;
    connection.execute("DELETE FROM device_sync_dirty", [])?;
    for (kind, key) in &raised {
        mark(connection, kind.name(), key, true)?;
    }
    for repaired in &repairs.changed {
        let key = RecordKey::new(repaired.row.key.clone())?;
        mark(connection, repaired.row.table.as_str(), &key, true)?;
    }
    connection.execute(
        "UPDATE device_sync_config SET state='on',epoch=?1,cursor=?2,last_attempt_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
           updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=1",
        params![epoch, i64::try_from(pulled.head).unwrap_or(i64::MAX)],
    )?;
    succeeded(connection)?;
    Ok(Wrote::of(removals.len() + writes.len(), &repairs))
}

/// "복원한 자료를 서버에 올리기" (PHASE5-PLAN §2.8): from `choose`, after this
/// device or the server was restored. The server first backs up its records
/// (`POST /v1/backups`); this device pulls them all and goes on only from
/// the head that backup holds, so every value the push replaces is in it
/// (I4). Each record is merged two ways with the restored side winning
/// (`merge_restored`): this device's values stay, a record it holds beats
/// the server's tombstone (the one intended resurrection, I5), and a record
/// only the server has comes here. A plan version both hold keeps the
/// server's number (`with_server_numbers`). The planner's rules across rows are
/// repaired keeping the server's side, as in a round. In one transaction the
/// merged records are written, the shadow becomes the server's records, the
/// records that differ from them are marked, and sync is `on` at the
/// server's head and epoch. The next round (the command runs one at once)
/// pushes them as this device's changes, merging whatever another device
/// pushed meanwhile as any round does.
pub(crate) async fn upload<T: Transport>(
    store: &Mutex<Store>,
    remote: &Remote<'_, T>,
) -> Result<Outcome, RoundError> {
    let state = with(store, |store| store.device_sync_read(config))?
        .map_err(failed)?
        .state;
    if state != SyncState::Choose {
        return Err(RoundError::NotOn(state));
    }
    for _ in 0..ATTEMPTS {
        let made = remote.backup().await.map_err(plain)?;
        let pulled = remote
            .changes(&ChangesQuery {
                after: 0,
                epoch: made.epoch.clone(),
                schema: SYNC_SCHEMA,
            })
            .await
            .map_err(plain)?;
        if pulled.head != made.head {
            // Another device pushed after the backup: back up again.
            continue;
        }
        let wrote = with(store, |store| {
            let offset = store.device_sync_server_offset();
            store.device_sync_write(|unit| upload_apply(unit, &made, &pulled, offset))
        })?
        .map_err(|failure| match failure {
            Failure::Refused(reason) => RoundError::Stopped(reason),
            other => failed(other),
        })?;
        return Ok(Outcome {
            pulled: pulled.changes.len(),
            written: wrote.written,
            replan: wrote.replan,
            overlapping_terms: wrote.overlapping_terms,
            cursor: pulled.head,
            ..Outcome::default()
        });
    }
    Err(RoundError::Busy)
}

fn upload_apply(
    unit: &Unit<'_>,
    made: &ServerBackup,
    pulled: &Pulled,
    server_offset_ms: i64,
) -> Result<Wrote, Failure> {
    let connection = unit.connection;
    let now = config(connection)?.state;
    if now != SyncState::Choose {
        return Err(Failure::Moved(now));
    }
    let server = server_records(pulled)?;
    let mut mine: BTreeMap<(usize, RecordKey), (&'static dyn Kind, State)> = BTreeMap::new();
    for (index, kind) in registry().iter().enumerate() {
        for (key, body) in kind.read_all(connection)? {
            mine.insert((index, key), (kind.as_ref(), State::Live(body)));
        }
    }
    let keys: BTreeSet<&(usize, RecordKey)> = server.keys().chain(mine.keys()).collect();
    let mut targets = Vec::new();
    let mut written_rows = BTreeSet::new();
    let mut restored_rows = BTreeSet::new();
    // The restored records as the merge leaves them: what the repair then
    // changes of them is this device's loss, logged as a round logs it.
    let mut restored = BTreeMap::new();
    for position_key in keys {
        let (kind, here) = match (mine.get(position_key), server.get(position_key)) {
            (Some((kind, state)), _) => (*kind, Some(state)),
            (None, Some((kind, _))) => (*kind, None),
            (None, None) => continue,
        };
        let theirs = server.get(position_key).map(|(_, state)| *state);
        // The restored side wins every value but a number across rows: a
        // version both sides hold keeps the server's number (the repair
        // numbers the restored versions the server does not hold).
        let restored_here = match theirs {
            Some(theirs) => with_server_numbers(kind.name(), here, theirs)?,
            None => here.cloned(),
        };
        let Some(merged) = merge_restored(&kind.policies(), restored_here.as_ref(), theirs)?.state
        else {
            continue;
        };
        let key = &position_key.1;
        if !holds(here, &merged) {
            written_rows.insert(row_key(kind.name(), key));
            targets.push((kind, key.clone(), merged.clone()));
        }
        if theirs != Some(&merged) {
            restored_rows.insert(row_key(kind.name(), key));
            restored.insert(
                (kind.name().to_owned(), key.as_str().to_owned()),
                merged.body().cloned(),
            );
        }
    }
    let prepared = sync_repair::prepare(
        unit,
        Round {
            pulled: &written_rows,
            pending: &restored_rows,
            server_offset_ms,
        },
    )?;
    for (kind, key, state) in &targets {
        kind.write(connection, key, state)?;
    }
    let repairs = prepared.finish(unit)?;
    planner_rules(connection)?;
    for repaired in &repairs.changed {
        let name = repaired.row.table.as_str();
        let Some(repaired_kind) = kind(name) else {
            continue;
        };
        let key = RecordKey::new(repaired.row.key.clone())?;
        let Some(was) = restored.get(&(name.to_owned(), key.as_str().to_owned())) else {
            continue;
        };
        let now = repaired_kind.read(connection, &key)?;
        for conflict in repair_conflicts(repaired_kind, was.as_ref(), now.as_ref()) {
            log_conflict(connection, name, &key, &conflict, made.head.max(1))?;
        }
    }
    replace_shadow(connection, pulled)?;
    connection.execute("DELETE FROM device_sync_dirty", [])?;
    mark_differing(connection)?;
    connection.execute(
        "UPDATE device_sync_config SET state='on',epoch=?1,cursor=?2,last_error=NULL,
           last_attempt_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
           updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=1",
        params![made.epoch, i64::try_from(made.head).unwrap_or(i64::MAX)],
    )?;
    Ok(Wrote::of(targets.len(), &repairs))
}

/// Marks every record whose state here differs from the shadow's: what the
/// next push carries.
fn mark_differing(connection: &Connection) -> Result<(), Failure> {
    let mut held = BTreeSet::new();
    for kind in registry() {
        for (key, body) in kind.read_all(connection)? {
            let state = State::Live(body);
            if shadow(connection, kind.name(), &key)?.as_ref() != Some(&state) {
                mark(connection, kind.name(), &key, true)?;
            }
            held.insert((kind.name().to_owned(), key.as_str().to_owned()));
        }
    }
    let mut statement =
        connection.prepare("SELECT type,key FROM device_sync_shadow WHERE deleted=0")?;
    let live: Vec<(String, String)> = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (name, text) in live {
        if !held.contains(&(name.clone(), text.clone())) {
            mark(connection, &name, &RecordKey::parse(&text)?, true)?;
        }
    }
    Ok(())
}

/// How this device's records compare with the server's (요약값 확인).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct DeviceSyncCheck {
    /// `same`: the two digests are equal; `different`: this device has
    /// merged up to the server's head and pushed everything, and still holds
    /// other records (`이 기기를 서버에 맞추기` brings them back in line);
    /// `unsettled`: this device is behind the server's head or has changes
    /// to push, so the digests cannot be compared yet.
    pub(crate) result: &'static str,
    pub(crate) local_records: u64,
    pub(crate) server_records: u64,
    pub(crate) cursor: u64,
    pub(crate) head: u64,
    pub(crate) pending: u64,
}

/// Compares this device's digest with the server's (`GET /v1/status`).
pub(crate) async fn compare<T: Transport>(
    store: &Mutex<Store>,
    remote: &Remote<'_, T>,
) -> Result<DeviceSyncCheck, RoundError> {
    let status = remote.status().await.map_err(plain)?;
    let (digest, records, cursor, pending) = with(store, |store| {
        store.device_sync_read(|connection| -> Result<_, Failure> {
            let (digest, records) = local_digest(connection)?;
            let cursor = config(connection)?.cursor;
            let pending: i64 =
                connection.query_row("SELECT count(*) FROM device_sync_dirty", [], |row| {
                    row.get(0)
                })?;
            Ok((
                digest,
                records,
                cursor,
                u64::try_from(pending).unwrap_or_default(),
            ))
        })
    })?
    .map_err(failed)?;
    let result = if cursor != status.head || pending > 0 {
        "unsettled"
    } else if digest == status.digest {
        "same"
    } else {
        "different"
    };
    Ok(DeviceSyncCheck {
        result,
        local_records: records,
        server_records: status.records,
        cursor,
        head: status.head,
        pending,
    })
}
