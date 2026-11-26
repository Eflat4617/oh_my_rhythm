//! Device sync's state on this device (055; PHASE5-PLAN §2.3, §2.7): the one
//! row of `device_sync_config` and the change triggers that go with it. With
//! sync off the profile has no trigger, so the app writes exactly as it did
//! before phase 5 (I1); in every other state the triggers mark what to push,
//! a paused device included.
use ohmydate_app::Unit;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};

use super::Store;
use crate::device_sync::{records, triggers};

/// Sync's state, as `device_sync_config.state` keeps it. Syncing and
/// offline are moments of a running round, not states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SyncState {
    /// 꺼짐: no trigger, no request, no record.
    Off,
    /// 켜짐: rounds run.
    On,
    /// 일시 중지: no round, changes still marked.
    Paused,
    /// 고르기 필요: after a restore or a server's new epoch, nothing moves
    /// until the person chooses (I12).
    Choose,
    /// 업데이트 필요: the server's sync schema is above this app's (I11).
    Upgrade,
    /// 폐기됨: the server revoked this device's token.
    Revoked,
    /// 멈춤: a round keeps failing; the person may start over from the
    /// server after a local backup.
    Stopped,
}

impl SyncState {
    pub(crate) const ALL: [Self; 7] = [
        Self::Off,
        Self::On,
        Self::Paused,
        Self::Choose,
        Self::Upgrade,
        Self::Revoked,
        Self::Stopped,
    ];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::On => "on",
            Self::Paused => "paused",
            Self::Choose => "choose",
            Self::Upgrade => "upgrade",
            Self::Revoked => "revoked",
            Self::Stopped => "stopped",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.as_str() == text)
    }
}

/// Before a migration: drops the change triggers, so the migration runs as
/// on a device with sync off. A trigger names its table's synced columns,
/// and SQLite refuses to drop a column a trigger names. The store installs
/// them again once the profile is current ([`Store::device_sync_open`]).
/// Writes nothing when there are none, which is every profile that never
/// turned sync on.
pub(super) fn before_migrations(connection: &Connection) -> Result<(), String> {
    if triggers::current(connection)
        .map_err(|e| e.to_string())?
        .is_empty()
    {
        return Ok(());
    }
    let transaction = Transaction::new_unchecked(connection, TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    triggers::remove(&transaction).map_err(|e| e.to_string())?;
    transaction.commit().map_err(|e| e.to_string())
}

/// Makes the triggers follow `state` in the open transaction: none when
/// off, the registry's otherwise. When they had to be made, every record is
/// marked: rows written while no trigger watched them (by a migration, or
/// in a table the registry did not watch before) would otherwise never go up
/// (I4).
fn follow(connection: &Connection, state: SyncState) -> Result<(), String> {
    if state == SyncState::Off {
        triggers::remove(connection).map_err(|e| e.to_string())?;
    } else if triggers::install(connection).map_err(|e| e.to_string())? {
        records::mark_all(connection).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Moves sync's state from `from` to `to` with the triggers following, in
/// the open transaction ([`Store::device_sync_change_state`]); `Err(now)`
/// with the state it found when that was not `from` (nothing written).
/// Turning sync on needs a paired server. 합치기 미리 보기 turns sync on this
/// way in a transaction it rolls back, as 합치기 turns it on.
pub(crate) fn change_state(
    connection: &Connection,
    from: SyncState,
    to: SyncState,
) -> Result<Result<(), SyncState>, String> {
    let now = config(connection)?;
    if now.state != from || (to != SyncState::Off && now.origin.is_none()) {
        return Ok(Err(now.state));
    }
    connection
        .execute(
            "UPDATE device_sync_config SET state=?1,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=1",
            [to.as_str()],
        )
        .map_err(|e| e.to_string())?;
    follow(connection, to)?;
    Ok(Ok(()))
}

/// The config row as the 기기 동기화 commands and the loop read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SyncConfig {
    pub(crate) state: SyncState,
    /// The paired server's origin; none before pairing.
    pub(crate) origin: Option<String>,
    /// The server rev this device has merged up to; 0 after pairing and
    /// after a restore.
    pub(crate) cursor: u64,
    pub(crate) last_success_at: Option<String>,
    pub(crate) last_attempt_at: Option<String>,
    /// How the last failed attempt went, in English (`round.rs` writes it).
    pub(crate) last_error: Option<String>,
}

impl SyncConfig {
    /// In `choose`: whether the server was restored (its new epoch refused
    /// this device's cursor) rather than this device. A device restore
    /// starts over at cursor 0 with no error noted; an epoch change finds
    /// the device past rev 0, its last error the refusal.
    pub(crate) fn server_restored(&self) -> bool {
        self.cursor > 0
            || self
                .last_error
                .as_deref()
                .is_some_and(|error| error.starts_with("Refused(EpochMismatch)"))
    }

    /// In `choose`: whether this device paired again with the server space
    /// it kept a base of, and found the server gone back to a backup since
    /// (DECISIONS D70; [`Store::device_sync_pair`]).
    pub(crate) fn rejoined(&self) -> bool {
        self.last_error
            .as_deref()
            .is_some_and(|error| error.starts_with(REJOINED))
    }
}

/// What `last_error` says of a device that paired again with the server
/// space it kept a base of, under an epoch that is no longer the server's
/// (DECISIONS D70): it waits in `choose`.
pub(crate) const REJOINED: &str = "Rejoined(EpochMismatch)";

fn config(connection: &Connection) -> Result<SyncConfig, String> {
    let (state, origin, cursor, last_success_at, last_attempt_at, last_error): (
        String,
        Option<String>,
        i64,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = connection
        .query_row(
            "SELECT state,origin,cursor,last_success_at,last_attempt_at,last_error FROM device_sync_config WHERE id=1",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .map_err(|e| e.to_string())?;
    Ok(SyncConfig {
        state: SyncState::parse(&state)
            .ok_or_else(|| format!("unknown device sync state {state}"))?,
        origin,
        cursor: u64::try_from(cursor).unwrap_or_default(),
        last_success_at,
        last_attempt_at,
        last_error,
    })
}

/// What a restore keeps of this device's sync (PHASE5-PLAN §2.8; docs/SYNC.md
/// "Restoring a device"): this device's id and name and its pairing, read
/// from the profile the restore replaces. A backup is a copy of some
/// device's database (this one's or another's) at some moment; its sync
/// tables describe that device then, never this one now. The token is in
/// the OS credential store, which a restore does not touch.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct KeptDeviceSync {
    pub(crate) device: Option<KeptDevice>,
    pub(crate) pairing: Option<KeptPairing>,
}

/// `device_sync_device`'s row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct KeptDevice {
    pub(crate) device_id: String,
    pub(crate) name: String,
    pub(crate) created_at: String,
}

/// The paired server, as `device_sync_config` names it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct KeptPairing {
    pub(crate) origin: String,
    pub(crate) space_id: Option<String>,
    pub(crate) epoch: Option<String>,
    pub(crate) server_schema: Option<i64>,
    /// The state before the restore.
    pub(crate) state: String,
}

impl KeptDeviceSync {
    /// The state the restored profile opens in: `choose` for a device that
    /// synced (nothing is pulled or pushed until the person chooses, I12),
    /// `off` for one paired and not merged yet or never paired, and
    /// `revoked` as it was.
    pub(crate) fn state(&self) -> SyncState {
        match self.pairing.as_ref().map(|pairing| pairing.state.as_str()) {
            None | Some("off") => SyncState::Off,
            Some("revoked") => SyncState::Revoked,
            Some(_) => SyncState::Choose,
        }
    }
}

fn has_table(connection: &Connection, table: &str) -> rusqlite::Result<bool> {
    connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
        [table],
        |row| row.get(0),
    )
}

fn has_column(connection: &Connection, table: &str, column: &str) -> rusqlite::Result<bool> {
    connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
        [table, column],
        |row| row.get(0),
    )
}

/// What a restore keeps of the profile in `connection`; `None` for one
/// from before device sync (055), which has nothing to keep.
pub(crate) fn kept(connection: &Connection) -> rusqlite::Result<Option<KeptDeviceSync>> {
    if !has_table(connection, "device_sync_config")? {
        return Ok(None);
    }
    let device = connection
        .query_row(
            "SELECT device_id,name,created_at FROM device_sync_device WHERE id=1",
            [],
            |row| {
                Ok(KeptDevice {
                    device_id: row.get(0)?,
                    name: row.get(1)?,
                    created_at: row.get(2)?,
                })
            },
        )
        .optional()?;
    let pairing = connection
        .query_row(
            "SELECT origin,space_id,epoch,server_schema,state FROM device_sync_config WHERE id=1",
            [],
            |row| {
                let Some(origin) = row.get::<_, Option<String>>(0)? else {
                    return Ok(None);
                };
                Ok(Some(KeptPairing {
                    origin,
                    space_id: row.get(1)?,
                    epoch: row.get(2)?,
                    server_schema: row.get(3)?,
                    state: row.get(4)?,
                }))
            },
        )
        .optional()?
        .flatten();
    Ok(Some(KeptDeviceSync { device, pairing }))
}

/// Makes the restored profile in `connection` this device's again
/// (PHASE5-PLAN §2.8): this device's id, name and pairing replace the
/// backup's; the cursor starts at 0 and the marks, the conflict log and how
/// the backup's rounds went go; the state is [`KeptDeviceSync::state`].
/// What the backup kept of a server (its shadow and parked records, the
/// base its records were synced from) stays only when the profile opens
/// with sync off and the backup's server space is this device's pairing's,
/// or this device has none: its next 합치기 then merges three ways from
/// that base under the backup's epoch (DECISIONS D66), so what the person
/// removes from the restored records before it is removed on the server
/// too. Otherwise the shadow goes and the restored records are this
/// device's own data: a device that synced chooses in `choose` (I12), and
/// one paired with another space merges two ways. In `choose` the records
/// the backup held without their rows (the state of a notice it never
/// fetched, parked or held through its shadow) are restored data too and
/// stay parked, so 복원한 자료를 서버에 올리기 pushes them as the backup held
/// them (I4); off, they go with the base. Planner rows the backup wrote
/// as `desktop` (before any sync) take this device's id, as turning sync
/// on renames them. The change triggers follow the state when the store
/// opens it. `Ok(false)` when the profile has no device sync tables yet
/// (a backup from before 055); it writes nothing then.
pub(crate) fn keep(connection: &Connection, kept: &KeptDeviceSync) -> rusqlite::Result<bool> {
    if !has_table(connection, "device_sync_config")? {
        return Ok(false);
    }
    connection.execute("DELETE FROM device_sync_device", [])?;
    if let Some(device) = &kept.device {
        connection.execute(
            "INSERT INTO device_sync_device(id,device_id,name,created_at) VALUES(1,?1,?2,?3)",
            rusqlite::params![device.device_id, device.name, device.created_at],
        )?;
    }
    connection.execute("INSERT OR IGNORE INTO device_sync_config(id) VALUES(1)", [])?;
    let pairing = kept.pairing.as_ref();
    let base = match (kept.state(), base_of(connection)?) {
        (SyncState::Off, Some((space, epoch)))
            if pairing.is_none_or(|pairing| pairing.space_id.as_deref() == Some(&space)) =>
        {
            Some((space, epoch))
        }
        _ => None,
    };
    let space = match &base {
        Some((space, _)) => Some(space.as_str()),
        None => pairing.and_then(|pairing| pairing.space_id.as_deref()),
    };
    let epoch = match &base {
        Some((_, epoch)) => Some(epoch.as_str()),
        None => pairing.and_then(|pairing| pairing.epoch.as_deref()),
    };
    // Unchanged (a device that never synced restoring a backup that never
    // did), the row stays as it was.
    connection.execute(
        "UPDATE device_sync_config SET state=?1,origin=?2,space_id=?3,epoch=?4,server_schema=?5,cursor=0,
           last_success_at=NULL,last_attempt_at=NULL,last_error=NULL,
           updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
         WHERE id=1 AND (state IS NOT ?1 OR origin IS NOT ?2 OR space_id IS NOT ?3 OR epoch IS NOT ?4
           OR server_schema IS NOT ?5 OR cursor<>0 OR last_success_at IS NOT NULL
           OR last_attempt_at IS NOT NULL OR last_error IS NOT NULL)",
        rusqlite::params![
            kept.state().as_str(),
            pairing.map(|pairing| pairing.origin.as_str()),
            space,
            epoch,
            pairing.and_then(|pairing| pairing.server_schema),
        ],
    )?;
    if let Some(device) = &kept.device {
        for (table, column) in [("work_session", "client_id"), ("agent_run", "device_id")] {
            if has_column(connection, table, column)? {
                connection.execute(
                    &format!("UPDATE \"{table}\" SET \"{column}\"=?1 WHERE \"{column}\"=?2"),
                    rusqlite::params![device.device_id, crate::planner::model::DESKTOP_CLIENT],
                )?;
            }
        }
    }
    // Last: the backup's own triggers may have marked the renames.
    connection.execute_batch(
        "DELETE FROM device_sync_dirty;
         DELETE FROM device_sync_conflicts;",
    )?;
    if base.is_none() {
        if kept.state() == SyncState::Choose {
            crate::device_sync::records::park_waiting(connection)?;
            connection.execute("DELETE FROM device_sync_shadow", [])?;
        } else {
            connection.execute_batch(
                "DELETE FROM device_sync_shadow;
                 DELETE FROM device_sync_parked;",
            )?;
        }
    }
    Ok(true)
}

/// Whether this device keeps a base of a server's records: a shadow or
/// records parked for rows it lacks (docs/SYNC.md "First enable").
pub(crate) fn has_base(connection: &Connection) -> rusqlite::Result<bool> {
    connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM device_sync_shadow) OR EXISTS(SELECT 1 FROM device_sync_parked)",
        [],
        |row| row.get(0),
    )
}

/// The server space and epoch the base this device keeps came from, when it
/// keeps one.
fn base_of(connection: &Connection) -> rusqlite::Result<Option<(String, String)>> {
    let marker: Option<(Option<String>, Option<String>)> = connection
        .query_row(
            "SELECT space_id,epoch FROM device_sync_config WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((Some(space), Some(epoch))) = marker else {
        return Ok(None);
    };
    Ok(has_base(connection)?.then_some((space, epoch)))
}

/// Empties what this device kept of a server: the shadow, the marks, the
/// parked records and the conflict log.
fn forget_server(connection: &Connection) -> Result<(), String> {
    connection
        .execute_batch(
            "DELETE FROM device_sync_shadow;
             DELETE FROM device_sync_dirty;
             DELETE FROM device_sync_parked;
             DELETE FROM device_sync_conflicts;",
        )
        .map_err(|e| e.to_string())
}

fn state(connection: &Connection) -> Result<SyncState, String> {
    let text: String = connection
        .query_row(
            "SELECT state FROM device_sync_config WHERE id=1",
            [],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    SyncState::parse(&text).ok_or_else(|| format!("unknown device sync state {text}"))
}

impl Store {
    /// At open, once the profile is current: the change triggers follow the
    /// state. With them in place already this writes nothing.
    pub(super) fn device_sync_open(&self) -> Result<(), String> {
        let transaction =
            Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;
        follow(&transaction, state(&transaction)?)?;
        transaction.commit().map_err(|e| e.to_string())
    }

    /// Runs a sync round's apply or finish (`device_sync/round.rs`) in one
    /// write transaction with foreign keys deferred to the commit: `Ok`
    /// commits, `Err` rolls every write back (I7). The unit's clock and ids
    /// are the planner's, for its repair after a merge.
    pub(crate) fn device_sync_write<T, E: From<rusqlite::Error>>(
        &self,
        work: impl FnOnce(&Unit<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        let transaction =
            Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)?;
        transaction.execute_batch("PRAGMA defer_foreign_keys=ON")?;
        let value = work(&Unit {
            connection: &transaction,
            clock: self.planner.clock.as_ref(),
            ids: self.planner.ids.as_ref(),
        })?;
        transaction.commit()?;
        Ok(value)
    }

    /// Runs `work` as [`Store::device_sync_write`] runs it, then rolls every
    /// write back, whatever it returned: what a sync step would do, without
    /// doing it. 합치기 미리 보기 counts what 합치기 would log this way, by
    /// running the round's own merge.
    pub(crate) fn device_sync_rehearse<T, E: From<rusqlite::Error>>(
        &self,
        work: impl FnOnce(&Unit<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        let transaction =
            Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)?;
        transaction.execute_batch("PRAGMA defer_foreign_keys=ON")?;
        let value = work(&Unit {
            connection: &transaction,
            clock: self.planner.clock.as_ref(),
            ids: self.planner.ids.as_ref(),
        });
        transaction.rollback()?;
        value
    }

    /// Reads for a sync round in one read transaction, so what it reads is
    /// one committed state.
    pub(crate) fn device_sync_read<T, E: From<rusqlite::Error>>(
        &self,
        work: impl FnOnce(&Connection) -> Result<T, E>,
    ) -> Result<T, E> {
        let transaction =
            Transaction::new_unchecked(&self.connection, TransactionBehavior::Deferred)?;
        let value = work(&transaction)?;
        transaction.commit()?;
        Ok(value)
    }

    /// This device's sync id (PHASE5-PLAN §2.5): made once, when sync is
    /// first turned on, with `name`, the name it pairs under. In the same
    /// transaction the planner rows this device wrote as `desktop` (its
    /// focus sessions' `client_id`, its AI runs' `device_id`) take the id,
    /// so they stay this device's once other devices' rows arrive. Calling it
    /// again keeps the id and the name and renames nothing new.
    pub(crate) fn device_sync_make_device(&self, name: &str) -> Result<String, String> {
        let transaction =
            Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;
        let id = match crate::device_sync::device_id(&transaction).map_err(|e| e.to_string())? {
            Some(id) => id,
            None => {
                let id = self.planner.ids.next_id().to_string();
                transaction
                    .execute(
                        "INSERT INTO device_sync_device(id,device_id,name) VALUES(1,?1,?2)",
                        rusqlite::params![id, name.chars().take(100).collect::<String>()],
                    )
                    .map_err(|e| e.to_string())?;
                id
            }
        };
        for sql in [
            "UPDATE work_session SET client_id=?1 WHERE client_id=?2",
            "UPDATE agent_run SET device_id=?1 WHERE device_id=?2",
        ] {
            transaction
                .execute(
                    sql,
                    rusqlite::params![id, crate::planner::model::DESKTOP_CLIENT],
                )
                .map_err(|e| e.to_string())?;
        }
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(id)
    }

    /// The config row.
    pub(crate) fn device_sync_config(&self) -> Result<SyncConfig, String> {
        config(&self.connection)
    }

    /// Records a pairing (설정 › 기기 동기화's 짝짓기): the server's origin,
    /// space and epoch and the cursor at 0. The base this device kept of
    /// that server space at that epoch (since 이 기기 연결 끊기, or from a
    /// restored backup) stays for the first merge to start from (DECISIONS
    /// D66); a base of another space goes, and so do the marks and the
    /// conflict log. Sync stays off until the person merges
    /// (`device_sync_change_state` to `on`), so the profile still has no
    /// trigger (I1). A base of this space under an epoch the server left (it
    /// went back to a backup meanwhile) cannot be merged from, and dropping
    /// it would bring back what this device removed since (I5): the device
    /// waits in `choose` with its base and that epoch, as a syncing device
    /// that met the server's new epoch does, and its triggers follow
    /// (DECISIONS D70; [`REJOINED`]). This device's id is made first if it
    /// has none ([`Store::device_sync_make_device`]) and the device takes the
    /// name it paired under. Refused unless sync is off and unpaired:
    /// `Ok(false)` writes nothing.
    pub(crate) fn device_sync_pair(
        &self,
        origin: &str,
        space: &str,
        epoch: &str,
        name: &str,
    ) -> Result<bool, String> {
        self.device_sync_make_device(name)?;
        let transaction =
            Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;
        let now = config(&transaction)?;
        if now.state != SyncState::Off || now.origin.is_some() {
            return Ok(false);
        }
        let base = base_of(&transaction)
            .map_err(|e| e.to_string())?
            .filter(|(kept, _)| kept == space);
        // D70: a base of this space whose epoch the server left.
        let left = base
            .as_ref()
            .filter(|(_, kept)| kept != epoch)
            .map(|(_, kept)| kept.clone());
        if base.is_some() {
            transaction
                .execute_batch(
                    "DELETE FROM device_sync_dirty;
                     DELETE FROM device_sync_conflicts;",
                )
                .map_err(|e| e.to_string())?;
        } else {
            forget_server(&transaction)?;
        }
        let state = if left.is_some() {
            SyncState::Choose
        } else {
            SyncState::Off
        };
        transaction
            .execute(
                "UPDATE device_sync_config SET state=?4,origin=?1,space_id=?2,epoch=?3,server_schema=NULL,cursor=0,
                   last_success_at=NULL,last_attempt_at=NULL,last_error=?5,
                   updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=1",
                rusqlite::params![
                    origin,
                    space,
                    left.as_deref().unwrap_or(epoch),
                    state.as_str(),
                    left.is_some().then_some(REJOINED),
                ],
            )
            .map_err(|e| e.to_string())?;
        if state == SyncState::Choose {
            follow(&transaction, state)?;
        }
        transaction
            .execute(
                "UPDATE device_sync_device SET name=?1 WHERE id=1",
                [name.chars().take(100).collect::<String>()],
            )
            .map_err(|e| e.to_string())?;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(true)
    }

    /// Moves sync's state from `from` to `to` with the triggers following,
    /// in one transaction; `Err(now)` with the state it found when that was
    /// not `from` (nothing written). Turning sync on needs a paired server.
    pub(crate) fn device_sync_change_state(
        &self,
        from: SyncState,
        to: SyncState,
    ) -> Result<Result<(), SyncState>, String> {
        let transaction =
            Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;
        let changed = change_state(&transaction, from, to)?;
        if changed.is_ok() {
            transaction.commit().map_err(|e| e.to_string())?;
        }
        Ok(changed)
    }

    /// 이 기기 연결 끊기, on this device: sync off and its triggers gone, and
    /// the server forgotten but for the base of a later 합치기 (DECISIONS
    /// D66): the origin, the cursor, the marks, the conflict log and how the
    /// last rounds went go; the shadow and the parked records (the server's
    /// records as this device last merged them) stay with the server space
    /// and epoch they came from, so pairing again with that space at that
    /// epoch merges three ways and keeps what this device removed meanwhile
    /// removed. All in one transaction, which sends nothing and leaves no
    /// trigger (I1). This device's id stays, and so does every record: the
    /// data is the device's own and the server's own as it was.
    pub(crate) fn device_sync_disconnect(&self) -> Result<(), String> {
        let transaction =
            Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;
        transaction
            .execute_batch(
                "DELETE FROM device_sync_dirty;
                 DELETE FROM device_sync_conflicts;",
            )
            .map_err(|e| e.to_string())?;
        let keep = base_of(&transaction).map_err(|e| e.to_string())?.is_some();
        if !keep {
            forget_server(&transaction)?;
        }
        transaction
            .execute(
                "UPDATE device_sync_config SET state='off',origin=NULL,server_schema=NULL,
                   space_id=CASE WHEN ?1 THEN space_id END,epoch=CASE WHEN ?1 THEN epoch END,
                   cursor=0,last_success_at=NULL,last_attempt_at=NULL,last_error=NULL,
                   updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=1",
                [keep],
            )
            .map_err(|e| e.to_string())?;
        follow(&transaction, SyncState::Off)?;
        transaction.commit().map_err(|e| e.to_string())
    }

    /// After a restore of a backup from before device sync (055), whose
    /// file had no sync tables to keep this device's in: [`keep`] once the
    /// store has made them, with the triggers following the state, in one
    /// transaction (docs/SYNC.md "Restoring a device").
    pub(crate) fn device_sync_restored(&self, kept: &KeptDeviceSync) -> Result<(), String> {
        let transaction =
            Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;
        keep(&transaction, kept).map_err(|e| e.to_string())?;
        follow(&transaction, kept.state())?;
        transaction.commit().map_err(|e| e.to_string())
    }

    /// The sync server's clock minus this device's in milliseconds, as the
    /// runner last measured it (0 before it has): what the repair after a
    /// merge adds to this device's clock to decide which blocks have started
    /// (DECISIONS D72). Nothing else reads it.
    pub(crate) fn device_sync_server_offset(&self) -> i64 {
        self.device_sync_server_offset_ms
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Notes what [`Store::device_sync_server_offset`] reads.
    pub(crate) fn device_sync_set_server_offset(&self, offset_ms: i64) {
        self.device_sync_server_offset_ms
            .store(offset_ms, std::sync::atomic::Ordering::Relaxed);
    }

    /// Sync's state on this device.
    #[cfg_attr(not(test), expect(dead_code, reason = "tests read it"))]
    pub(crate) fn device_sync_state(&self) -> Result<SyncState, String> {
        state(&self.connection)
    }

    /// Sets sync's state, with the change triggers following it in the same
    /// transaction: turning sync off drops them, any other state makes them.
    #[cfg_attr(not(test), expect(dead_code, reason = "tests set the state directly"))]
    pub(crate) fn device_sync_set_state(&self, state: SyncState) -> Result<(), String> {
        let transaction =
            Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)
                .map_err(|e| e.to_string())?;
        transaction
            .execute(
                "UPDATE device_sync_config SET state=?1,updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=1",
                [state.as_str()],
            )
            .map_err(|e| e.to_string())?;
        follow(&transaction, state)?;
        transaction.commit().map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests;
