//! Keeping a server's data safe (PHASE5-PLAN §2.6 "운영"; docs/SYNC.md
//! "Backups, check and restore"): backups, the daily backups `serve` makes
//! and their retention, the consistency check, and restoring a backup under
//! a new epoch so that every device stops until its user chooses (I12, D53).
//!
//! A backup is one self-contained SQLite file (rollback journal, no
//! write-ahead log beside it), owner-only. `VACUUM INTO` writes it under a
//! temporary name from one read snapshot while `serve` goes on writing; it is
//! checked and synced and only then renamed, so a file with a backup's name
//! is always complete and consistent. A backup holds what devices can pull,
//! not the parts of batches not committed yet.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rhythm_device_sync::wire::is_uuid;
use rhythm_device_sync::{Body, Digest, RecordKey, RecordType, State, record_hash};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};

use crate::files;
use crate::store::{self, DATABASE_FILE, SCHEMA_VERSION, Space, StoreError};
use crate::system::{self, Random, RandomError};

/// The lock file of the data directory. `serve` and `restore` hold it, so one
/// process at a time serves or replaces the data file.
pub const LOCK_FILE: &str = "server.lock";
/// The folder of backups in the data directory.
pub const BACKUP_DIR: &str = "backups";
/// Daily backups kept; older ones are removed once a new one is made.
pub const DAILY_BACKUPS_KEPT: usize = 14;
/// How old the newest daily backup is when `serve` makes the next one.
pub const DAILY_BACKUP_INTERVAL_MS: i64 = 24 * 60 * 60 * 1000;
/// Backups made before a device pushes a restored backup
/// (`POST /v1/backups`) kept; older ones are removed once a new one is made.
pub const PRE_UPLOAD_BACKUPS_KEPT: usize = 10;

/// A backup being written carries this suffix until it is complete.
pub(crate) const PARTIAL_SUFFIX: &str = ".partial";
/// A restore prepares the new data file under this name.
pub(crate) const RESTORING_FILE: &str = "sync.sqlite3.restoring";
const BACKUP_EXTENSION: &str = ".sqlite3";
/// Problems the check lists before it only counts the rest.
const PROBLEMS_LISTED: usize = 50;
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Why the lock of the data directory was not taken.
#[derive(Debug)]
pub enum LockError {
    /// Another process holds it: a running `serve`, or a `restore`.
    Held,
    Io(io::Error),
}

/// Takes the exclusive lock of the data directory. The operating system
/// releases it when the file is dropped or the process ends.
///
/// # Errors
///
/// [`LockError::Held`] while another process holds it.
pub fn lock(directory: &Path) -> Result<File, LockError> {
    let lock = files::owner_only(OpenOptions::new().create(true).truncate(false).write(true))
        .open(directory.join(LOCK_FILE))
        .map_err(LockError::Io)?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(fs::TryLockError::WouldBlock) => Err(LockError::Held),
        Err(fs::TryLockError::Error(error)) => Err(LockError::Io(error)),
    }
}

/// Who made a backup in the backups folder; the first part of its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackupKind {
    /// `serve`, once a day; the newest [`DAILY_BACKUPS_KEPT`] are kept.
    Daily,
    /// The `backup` command; kept until the operator removes it.
    Manual,
    /// `restore`: the data it replaced; kept until the operator removes it.
    PreRestore,
    /// `POST /v1/backups`: the data as it was before a device pushed a
    /// restored backup over it (PHASE5-PLAN §2.8); the newest
    /// [`PRE_UPLOAD_BACKUPS_KEPT`] are kept.
    PreUpload,
}

impl BackupKind {
    #[must_use]
    pub fn prefix(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Manual => "manual",
            Self::PreRestore => "pre-restore",
            Self::PreUpload => "pre-upload",
        }
    }
}

/// What a data file or a backup holds, as the check read it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub space: String,
    pub epoch: String,
    pub sync_schema: u32,
    pub head: u64,
    /// Records, tombstones included.
    pub records: u64,
    pub tombstones: u64,
    pub devices: u64,
    pub revoked: u64,
    pub digest: Digest,
}

/// What the consistency check found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    /// The file's content; `None` when it has no readable space.
    pub summary: Option<Summary>,
    /// Every inconsistency, worded for the operator. A problem names tables,
    /// row ids, record types and revs, never a key, a body or a name.
    pub problems: Vec<String>,
}

impl Report {
    #[must_use]
    pub fn is_consistent(&self) -> bool {
        self.summary.is_some() && self.problems.is_empty()
    }
}

/// Why a backup, a check or a restore failed.
#[derive(Debug)]
pub enum MaintenanceError {
    /// A running `serve` (or another `restore`) holds the data directory.
    ServerRunning,
    /// The data file could not be opened.
    Store(StoreError),
    /// The destination exists already.
    Exists(PathBuf),
    /// The file to restore does not exist.
    NoSuchFile(PathBuf),
    /// A write-ahead log or rollback journal lies beside the file to restore,
    /// so the file alone is not a complete copy.
    JournalBeside(PathBuf),
    /// The file to restore is not a sync server's data, or a newer server's.
    NotABackup(String),
    /// The check found the file inconsistent.
    Inconsistent(Vec<String>),
    /// The backup belongs to another sync space than the data directory's.
    OtherSpace {
        backup: String,
        current: String,
    },
    /// The data file's write-ahead log is still there: another process has
    /// the file open.
    InUse,
    /// `adopt`: the account's space holds records or devices already.
    NotEmpty,
    /// A path SQLite cannot take: it is not UTF-8.
    Path(PathBuf),
    Io(io::Error),
    Sqlite(rusqlite::Error),
    Random(RandomError),
}

impl MaintenanceError {
    /// A name for logs, free of paths and values.
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::ServerRunning => "server running",
            Self::Store(_) => "data file",
            Self::Exists(_) => "exists",
            Self::NoSuchFile(_) => "no such file",
            Self::JournalBeside(_) => "journal beside",
            Self::NotABackup(_) => "not a backup",
            Self::Inconsistent(_) => "inconsistent",
            Self::OtherSpace { .. } => "other space",
            Self::InUse => "in use",
            Self::NotEmpty => "not empty",
            Self::Path(_) => "path",
            Self::Io(_) => "file",
            Self::Sqlite(_) => "database",
            Self::Random(_) => "random",
        }
    }
}

impl std::fmt::Display for MaintenanceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ServerRunning => formatter.write_str(
                "a server is using this data directory; stop it first (systemctl stop rhythm-sync-server)",
            ),
            Self::Store(error) => write!(formatter, "{error}"),
            Self::Exists(path) => write!(formatter, "{} already exists", path.display()),
            Self::NoSuchFile(path) => write!(formatter, "{} does not exist", path.display()),
            Self::JournalBeside(path) => write!(
                formatter,
                "{} lies beside the file: it is a copy of a live data file, not a backup; use a \
                 file made by `rhythm-sync-server backup` or a daily backup",
                path.display()
            ),
            Self::NotABackup(reason) => {
                write!(formatter, "the file is not a sync server backup: {reason}")
            }
            Self::Inconsistent(problems) => write!(
                formatter,
                "the check found {} problem(s){}",
                problems.len(),
                problems
                    .first()
                    .map_or_else(String::new, |first| format!(", first: {first}"))
            ),
            Self::OtherSpace { backup, current } => write!(
                formatter,
                "the backup belongs to sync space {backup}, not to this directory's {current}; \
                 restore it into an empty directory instead"
            ),
            Self::InUse => formatter.write_str(
                "the data file's write-ahead log is still there: another process has it open; \
                 stop it and try again",
            ),
            Self::NotEmpty => formatter.write_str(
                "the account's space holds records or devices already: adopt a file before any                  device logs in to the account",
            ),
            Self::Path(path) => write!(formatter, "{} is not a UTF-8 path", path.display()),
            Self::Io(error) => write!(formatter, "file error: {error}"),
            Self::Sqlite(error) => write!(formatter, "database error: {}", store::sqlite_code(error)),
            Self::Random(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for MaintenanceError {}

impl From<io::Error> for MaintenanceError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<rusqlite::Error> for MaintenanceError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<RandomError> for MaintenanceError {
    fn from(error: RandomError) -> Self {
        Self::Random(error)
    }
}

impl From<StoreError> for MaintenanceError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

/// Checks the data file in `directory` from one read snapshot: SQLite's
/// integrity and foreign keys, every record's hash against its content, the
/// space's record count and digest against the records, and the head
/// against the batches. `serve` may go on running.
///
/// # Errors
///
/// When the data file cannot be opened or read.
pub fn check(directory: &Path) -> Result<Report, MaintenanceError> {
    let (connection, _) = store::open_space(&directory.join(DATABASE_FILE))?;
    connection.pragma_update(None, "query_only", true)?;
    connection.execute_batch("BEGIN DEFERRED")?;
    let report = inspect(&connection);
    let _ = connection.execute_batch("ROLLBACK");
    report.map_err(MaintenanceError::from)
}

/// Writes a backup of the data file in `directory` to `destination`, which
/// must not exist. `serve` may go on running.
///
/// # Errors
///
/// [`MaintenanceError::Exists`] for an existing destination; when the data
/// file cannot be read, the copy fails its check or a file cannot be
/// written. Nothing is left at the destination then.
pub fn backup(directory: &Path, destination: &Path) -> Result<Summary, MaintenanceError> {
    let (connection, _) = store::open_space(&directory.join(DATABASE_FILE))?;
    write_copy(&connection, destination)
}

/// Writes a backup into the backups folder of `directory` as
/// `<kind>-<UTC time>.sqlite3`; returns its path.
///
/// # Errors
///
/// As [`backup`].
pub fn backup_into_dir(
    directory: &Path,
    kind: BackupKind,
    now_ms: i64,
) -> Result<(PathBuf, Summary), MaintenanceError> {
    let (connection, _) = store::open_space(&directory.join(DATABASE_FILE))?;
    let folder = directory.join(BACKUP_DIR);
    files::create_private_dir(&folder)?;
    let path = free_name(&folder, kind, now_ms)?;
    let summary = write_copy(&connection, &path)?;
    Ok((path, summary))
}

/// What [`daily_backup`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DailyBackup {
    /// The new backup, when one was due.
    pub made: Option<(PathBuf, Summary)>,
    /// Daily backups removed past the newest [`DAILY_BACKUPS_KEPT`].
    pub removed: Vec<PathBuf>,
}

/// Makes a daily backup unless one was made in the last
/// [`DAILY_BACKUP_INTERVAL_MS`], then removes the oldest daily backups past
/// [`DAILY_BACKUPS_KEPT`]. Manual and pre-restore backups, and any file
/// not named as a daily backup, are never removed.
///
/// # Errors
///
/// As [`backup`], or when a folder cannot be read or an old backup removed.
pub fn daily_backup(directory: &Path, now_ms: i64) -> Result<DailyBackup, MaintenanceError> {
    let folder = directory.join(BACKUP_DIR);
    let since = stamp(now_ms.saturating_sub(DAILY_BACKUP_INTERVAL_MS));
    let until = stamp(now_ms);
    if backups_of(&folder, BackupKind::Daily)?
        .iter()
        .any(|(made, _)| *made > since && *made <= until)
    {
        return Ok(DailyBackup {
            made: None,
            removed: Vec::new(),
        });
    }
    remove_partials(&folder, BackupKind::Daily)?;
    let made = backup_into_dir(directory, BackupKind::Daily, now_ms)?;
    let removed = keep_newest(&folder, BackupKind::Daily, &made.0, DAILY_BACKUPS_KEPT)?;
    Ok(DailyBackup {
        made: Some(made),
        removed,
    })
}

/// The backup `POST /v1/backups` makes before a device pushes a restored
/// backup over the server's records (PHASE5-PLAN §2.8, I4): written as
/// [`backup_into_dir`] writes one, then the oldest pre-upload backups past
/// [`PRE_UPLOAD_BACKUPS_KEPT`] are removed. Returns the new backup and what
/// it holds; the device compares its head and epoch with what it pulls.
///
/// # Errors
///
/// As [`daily_backup`].
pub fn pre_upload_backup(
    directory: &Path,
    now_ms: i64,
) -> Result<(PathBuf, Summary), MaintenanceError> {
    let folder = directory.join(BACKUP_DIR);
    remove_partials(&folder, BackupKind::PreUpload)?;
    let made = backup_into_dir(directory, BackupKind::PreUpload, now_ms)?;
    keep_newest(
        &folder,
        BackupKind::PreUpload,
        &made.0,
        PRE_UPLOAD_BACKUPS_KEPT,
    )?;
    Ok(made)
}

/// Removes the oldest backups of `kind` in `folder` so that `kept` remain,
/// `made` (the newest) among them; returns what it removed.
pub(crate) fn keep_newest(
    folder: &Path,
    kind: BackupKind,
    made: &Path,
    kept: usize,
) -> Result<Vec<PathBuf>, MaintenanceError> {
    let mut older = backups_of(folder, kind)?;
    older.retain(|(_, path)| path != made);
    older.sort();
    let excess = (older.len() + 1).saturating_sub(kept);
    let mut removed = Vec::new();
    for (_, path) in older.into_iter().take(excess) {
        fs::remove_file(&path)?;
        removed.push(path);
    }
    Ok(removed)
}

/// What [`restore`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Restored {
    /// The data now in the directory, with its new epoch.
    pub summary: Summary,
    /// The epoch of the data the restore replaced; `None` when the directory
    /// held none.
    pub previous_epoch: Option<String>,
    /// The backup of the data the restore replaced.
    pub saved: Option<PathBuf>,
}

/// Replaces the data in `directory` with the backup `source` (PHASE5-PLAN
/// §2.8). The server must be stopped: the restore holds the directory's lock.
///
/// * The backup is copied, checked, and must belong to the directory's sync
///   space (any space when the directory holds none, as on a new machine).
/// * The restored space gets a new epoch, so every device's cursor belongs
///   to the old one: its pulls and pushes are refused with
///   `epoch_mismatch` until its user chooses (I12, D53).
/// * Devices stay as they are now: a device paired since the backup keeps
///   its token and one revoked since stays revoked. Unused pairing codes, a
///   pairing lock and parts of batches not committed yet (which a backup
///   made before backups left them out may hold) are dropped. The sync
///   schema never goes down.
/// * The data it replaces is first saved as a pre-restore backup (I4).
///
/// The data file is replaced by one rename. On any error the directory's
/// data is as it was (a pre-restore backup may have been written).
///
/// # Errors
///
/// [`MaintenanceError::ServerRunning`] while `serve` runs; a missing,
/// incomplete, damaged or foreign backup; a data file that cannot be read
/// (move it aside to restore into the directory) or is still in use.
pub fn restore(
    directory: &Path,
    source: &Path,
    now_ms: i64,
    random: &dyn Random,
) -> Result<Restored, MaintenanceError> {
    if !source.is_file() {
        return Err(MaintenanceError::NoSuchFile(source.to_owned()));
    }
    for suffix in ["-wal", "-journal"] {
        let beside = with_suffix(source, suffix);
        if fs::metadata(&beside).is_ok_and(|metadata| metadata.len() > 0) {
            return Err(MaintenanceError::JournalBeside(beside));
        }
    }
    files::create_private_dir(directory)?;
    let _lock = lock(directory).map_err(|error| match error {
        LockError::Held => MaintenanceError::ServerRunning,
        LockError::Io(error) => MaintenanceError::Io(error),
    })?;
    let data = directory.join(DATABASE_FILE);
    let current = if data.exists() {
        let (connection, space) = store::open_space(&data)?;
        let devices = read_devices(&connection)?;
        Some((space, devices))
    } else {
        None
    };
    let restoring = directory.join(RESTORING_FILE);
    remove_database_files(&restoring)?;
    let replaced =
        prepare(&restoring, source, current.as_ref(), now_ms, random).and_then(|summary| {
            let saved = if current.is_some() {
                Some(backup_into_dir(directory, BackupKind::PreRestore, now_ms)?.0)
            } else {
                None
            };
            // The last connection to the data file checkpointed its
            // write-ahead log and removed it; a log still there belongs to
            // another process, and must not be applied to the restored file.
            let wal = with_suffix(&data, "-wal");
            if fs::metadata(&wal).is_ok_and(|metadata| metadata.len() > 0) {
                return Err(MaintenanceError::InUse);
            }
            remove_if_exists(&wal)?;
            remove_if_exists(&with_suffix(&data, "-shm"))?;
            fs::rename(&restoring, &data)?;
            // The rename has happened: a failure to sync the directory does
            // not undo it, so it is not reported as a failed restore.
            let _ = files::sync_dir(directory);
            Ok((summary, saved))
        });
    match replaced {
        Ok((summary, saved)) => Ok(Restored {
            summary,
            previous_epoch: current.map(|(space, _)| space.epoch),
            saved,
        }),
        Err(error) => {
            let _ = remove_database_files(&restoring);
            Err(error)
        }
    }
}

/// Copies the backup to `restoring`, checks it and gives it a new epoch and
/// the current devices; returns what it holds then.
fn prepare(
    restoring: &Path,
    source: &Path,
    current: Option<&(Space, Vec<DeviceRow>)>,
    now_ms: i64,
    random: &dyn Random,
) -> Result<Summary, MaintenanceError> {
    {
        let mut input = File::open(source)?;
        let mut output =
            files::owner_only(OpenOptions::new().write(true).create_new(true)).open(restoring)?;
        io::copy(&mut input, &mut output)?;
        output.sync_all()?;
    }
    let mut connection = open_single_file(restoring).map_err(|error| {
        MaintenanceError::NotABackup(format!(
            "SQLite cannot read it ({})",
            store::sqlite_code(&error)
        ))
    })?;
    store::check_version(&connection).map_err(|error| match error {
        StoreError::NewerSchema(version) => MaintenanceError::NotABackup(format!(
            "a newer server made it (schema {version}, this server's is {SCHEMA_VERSION})"
        )),
        StoreError::Sqlite(error) => MaintenanceError::Sqlite(error),
        _ => MaintenanceError::NotABackup("it holds no sync space".to_owned()),
    })?;
    let summary = consistent(&connection)?;
    if let Some((space, _)) = current
        && space.id != summary.space
    {
        return Err(MaintenanceError::OtherSpace {
            backup: summary.space,
            current: space.id.clone(),
        });
    }
    // A backup made before backups left them out may hold some.
    drop_uploads(&connection)?;
    let epoch = system::uuid_v7(now_ms, random)?;
    connection.pragma_update(None, "foreign_keys", true)?;
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    transaction.execute("DELETE FROM pairing_code", [])?;
    transaction.execute("DELETE FROM pairing_failure", [])?;
    transaction.execute(
        "UPDATE space SET epoch = ?1, sync_schema = max(sync_schema, ?2), pairing_locked_at_ms = NULL",
        params![epoch, current.map_or(0, |(space, _)| space.sync_schema)],
    )?;
    if let Some((_, devices)) = current {
        let mut upsert = transaction.prepare(
            "INSERT INTO device (id, name, token_hash, created_at_ms, last_seen_at_ms, revoked_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (id) DO UPDATE SET
                 name = excluded.name,
                 token_hash = excluded.token_hash,
                 last_seen_at_ms = max(device.last_seen_at_ms, excluded.last_seen_at_ms),
                 revoked_at_ms = coalesce(device.revoked_at_ms, excluded.revoked_at_ms)",
        )?;
        for device in devices {
            upsert.execute(params![
                device.id,
                device.name,
                device.token_hash,
                device.created_at_ms,
                device.last_seen_at_ms,
                device.revoked_at_ms
            ])?;
        }
    }
    transaction.commit()?;
    let summary = consistent(&connection)?;
    drop(connection);
    files::sync_file(restoring)?;
    Ok(summary)
}

/// Makes the one-space data file `source` (a backup, or a stopped
/// server's `sync.sqlite3`) the space in `directory`, an account's space
/// that holds nothing yet (PHASE8-PLAN §2.9 "옮기기", `account adopt`). The
/// space id and the epoch stay the source's, so the devices that synced
/// with it keep their base and merge three ways once they log in to the
/// account (DECISIONS D66, D70). Its devices are revoked (the batches name
/// them, so the rows stay), and pairing codes, a pairing lock and parts of
/// batches not committed are dropped.
///
/// # Errors
///
/// [`MaintenanceError::NotEmpty`] when the space has records or devices;
/// as [`restore`] for the source and a server holding the directory.
pub fn adopt(directory: &Path, source: &Path, now_ms: i64) -> Result<Summary, MaintenanceError> {
    if !source.is_file() {
        return Err(MaintenanceError::NoSuchFile(source.to_owned()));
    }
    for suffix in ["-wal", "-journal"] {
        let beside = with_suffix(source, suffix);
        if fs::metadata(&beside).is_ok_and(|metadata| metadata.len() > 0) {
            return Err(MaintenanceError::JournalBeside(beside));
        }
    }
    let _lock = lock(directory).map_err(|error| match error {
        LockError::Held => MaintenanceError::ServerRunning,
        LockError::Io(error) => MaintenanceError::Io(error),
    })?;
    let data = directory.join(DATABASE_FILE);
    {
        let (connection, space) = store::open_space(&data)?;
        let devices: i64 =
            connection.query_row("SELECT count(*) FROM device", [], |row| row.get(0))?;
        if space.head > 0 || space.records > 0 || devices > 0 {
            return Err(MaintenanceError::NotEmpty);
        }
    }
    let adopting = directory.join(RESTORING_FILE);
    remove_database_files(&adopting)?;
    let adopted = (|| -> Result<Summary, MaintenanceError> {
        {
            let mut input = File::open(source)?;
            let mut output = files::owner_only(OpenOptions::new().write(true).create_new(true))
                .open(&adopting)?;
            io::copy(&mut input, &mut output)?;
            output.sync_all()?;
        }
        let mut connection = open_single_file(&adopting).map_err(|error| {
            MaintenanceError::NotABackup(format!(
                "SQLite cannot read it ({})",
                store::sqlite_code(&error)
            ))
        })?;
        store::check_version(&connection).map_err(|error| match error {
            StoreError::NewerSchema(version) => MaintenanceError::NotABackup(format!(
                "a newer server made it (schema {version}, this server's is {SCHEMA_VERSION})"
            )),
            StoreError::Sqlite(error) => MaintenanceError::Sqlite(error),
            _ => MaintenanceError::NotABackup("it holds no sync space".to_owned()),
        })?;
        consistent(&connection)?;
        drop_uploads(&connection)?;
        connection.pragma_update(None, "foreign_keys", true)?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute("DELETE FROM pairing_code", [])?;
        transaction.execute("DELETE FROM pairing_failure", [])?;
        transaction.execute("UPDATE space SET pairing_locked_at_ms = NULL", [])?;
        transaction.execute(
            "UPDATE device SET revoked_at_ms = coalesce(revoked_at_ms, ?1)",
            params![now_ms],
        )?;
        transaction.commit()?;
        let summary = consistent(&connection)?;
        drop(connection);
        files::sync_file(&adopting)?;
        let wal = with_suffix(&data, "-wal");
        if fs::metadata(&wal).is_ok_and(|metadata| metadata.len() > 0) {
            return Err(MaintenanceError::InUse);
        }
        remove_if_exists(&wal)?;
        remove_if_exists(&with_suffix(&data, "-shm"))?;
        fs::rename(&adopting, &data)?;
        let _ = files::sync_dir(directory);
        Ok(summary)
    })();
    if adopted.is_err() {
        let _ = remove_database_files(&adopting);
    }
    adopted
}

/// A device row as the data file holds it, token hash included.
#[derive(Debug)]
struct DeviceRow {
    id: String,
    name: String,
    token_hash: Vec<u8>,
    created_at_ms: i64,
    last_seen_at_ms: i64,
    revoked_at_ms: Option<i64>,
}

fn read_devices(connection: &Connection) -> rusqlite::Result<Vec<DeviceRow>> {
    let mut statement = connection.prepare(
        "SELECT id, name, token_hash, created_at_ms, last_seen_at_ms, revoked_at_ms FROM device",
    )?;
    statement
        .query_map([], |row| {
            Ok(DeviceRow {
                id: row.get(0)?,
                name: row.get(1)?,
                token_hash: row.get(2)?,
                created_at_ms: row.get(3)?,
                last_seen_at_ms: row.get(4)?,
                revoked_at_ms: row.get(5)?,
            })
        })?
        .collect()
}

/// Opens a file that is not the live data file (a backup being written or
/// restored) and makes it one self-contained file: rollback journal mode.
pub(crate) fn open_single_file(path: &Path) -> rusqlite::Result<Connection> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    connection.busy_timeout(BUSY_TIMEOUT)?;
    let _: String =
        connection.pragma_update_and_check(None, "journal_mode", "delete", |row| row.get(0))?;
    Ok(connection)
}

/// Drops the parts of batches not committed yet from a copy of the data (a
/// backup being written, a backup being restored), outside a transaction.
/// They are one upload in flight, no device can pull them, and a restored
/// file's new epoch could never commit them; they may be a device's whole
/// private batch. When there were any, the copy is vacuumed, so their text
/// does not stay in free pages either.
pub(crate) fn drop_uploads(connection: &Connection) -> rusqlite::Result<()> {
    let tables: i64 = connection.query_row(
        "SELECT count(*) FROM sqlite_master
         WHERE type = 'table' AND name IN ('upload', 'upload_part', 'upload_record')",
        [],
        |row| row.get(0),
    )?;
    if tables < 3 {
        // A file made before the upload tables.
        return Ok(());
    }
    let mut dropped = 0;
    for table in ["upload_record", "upload_part", "upload"] {
        dropped += connection.execute(&format!("DELETE FROM {table}"), [])?;
    }
    if dropped > 0 {
        connection.execute_batch("VACUUM")?;
    }
    Ok(())
}

/// The summary of a file the check finds consistent.
pub(crate) fn consistent(connection: &Connection) -> Result<Summary, MaintenanceError> {
    let report = inspect(connection)?;
    match report.summary {
        Some(summary) if report.problems.is_empty() => Ok(summary),
        _ => Err(MaintenanceError::Inconsistent(report.problems)),
    }
}

/// Writes `connection`'s database to `destination` through a partial file.
fn write_copy(connection: &Connection, destination: &Path) -> Result<Summary, MaintenanceError> {
    if destination.exists() {
        return Err(MaintenanceError::Exists(destination.to_owned()));
    }
    let partial = with_suffix(destination, PARTIAL_SUFFIX);
    let target = partial
        .to_str()
        .ok_or_else(|| MaintenanceError::Path(partial.clone()))?
        .to_owned();
    // VACUUM INTO writes into an empty file, which keeps the mode it was
    // made with.
    files::owner_only(OpenOptions::new().write(true).create_new(true))
        .open(&partial)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                MaintenanceError::Exists(partial.clone())
            } else {
                MaintenanceError::Io(error)
            }
        })?;
    let written = (|| -> Result<Summary, MaintenanceError> {
        connection.execute("VACUUM INTO ?1", params![target])?;
        let copy = open_single_file(&partial)?;
        drop_uploads(&copy)?;
        let summary = consistent(&copy)?;
        drop(copy);
        files::sync_file(&partial)?;
        if destination.exists() {
            return Err(MaintenanceError::Exists(destination.to_owned()));
        }
        fs::rename(&partial, destination)?;
        let folder = destination
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        files::sync_dir(folder)?;
        Ok(summary)
    })();
    if written.is_err() {
        let _ = remove_database_files(&partial);
    }
    written
}

/// The UTC time of a backup's name, to the second: `20261124T094100Z`. Names
/// of one kind sort by time.
pub(crate) fn stamp(ms: i64) -> String {
    jiff::Timestamp::from_second(ms.div_euclid(1000)).map_or_else(
        |_| "19700101T000000Z".to_owned(),
        |time| time.to_string().replace(['-', ':'], ""),
    )
}

fn is_stamp(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 16
        && bytes.iter().enumerate().all(|(index, &byte)| match index {
            8 => byte == b'T',
            15 => byte == b'Z',
            _ => byte.is_ascii_digit(),
        })
}

/// A name for a new backup of `kind` in `folder`: its time, and a number after
/// it when a backup of that second exists.
pub(crate) fn free_name(
    folder: &Path,
    kind: BackupKind,
    now_ms: i64,
) -> Result<PathBuf, MaintenanceError> {
    let stamp = stamp(now_ms);
    let prefix = kind.prefix();
    for number in 1..=100_u32 {
        let name = if number == 1 {
            format!("{prefix}-{stamp}{BACKUP_EXTENSION}")
        } else {
            format!("{prefix}-{stamp}-{number}{BACKUP_EXTENSION}")
        };
        let path = folder.join(name);
        if !path.exists() && !with_suffix(&path, PARTIAL_SUFFIX).exists() {
            return Ok(path);
        }
    }
    Err(MaintenanceError::Exists(
        folder.join(format!("{prefix}-{stamp}{BACKUP_EXTENSION}")),
    ))
}

/// The backups of `kind` in `folder` with their times: files named
/// `<kind>-<stamp>.sqlite3` or `<kind>-<stamp>-<n>.sqlite3`.
pub(crate) fn backups_of(
    folder: &Path,
    kind: BackupKind,
) -> Result<Vec<(String, PathBuf)>, MaintenanceError> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let prefix = format!("{}-", kind.prefix());
    let mut found = Vec::new();
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(rest) = name
            .to_str()
            .and_then(|name| name.strip_prefix(&prefix))
            .and_then(|rest| rest.strip_suffix(BACKUP_EXTENSION))
        else {
            continue;
        };
        let (made, number) = rest.split_at_checked(16).unwrap_or((rest, ""));
        let numbered = number.is_empty()
            || number.strip_prefix('-').is_some_and(|digits| {
                !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
            });
        if is_stamp(made) && numbered {
            found.push((made.to_owned(), entry.path()));
        }
    }
    Ok(found)
}

/// Removes partial backups of `kind` a stopped process left behind.
pub(crate) fn remove_partials(folder: &Path, kind: BackupKind) -> Result<(), MaintenanceError> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let prefix = format!("{}-", kind.prefix());
    let partial = format!("{BACKUP_EXTENSION}{PARTIAL_SUFFIX}");
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if name
            .to_str()
            .is_some_and(|name| name.starts_with(&prefix) && name.contains(&partial))
            && entry.file_type()?.is_file()
        {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(suffix);
    PathBuf::from(name)
}

pub(crate) fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Removes a database file and the journal files SQLite may have left
/// beside it.
pub(crate) fn remove_database_files(path: &Path) -> io::Result<()> {
    remove_if_exists(path)?;
    for suffix in ["-journal", "-wal", "-shm"] {
        remove_if_exists(&with_suffix(path, suffix))?;
    }
    Ok(())
}

/// The problems of one check, the first [`PROBLEMS_LISTED`] in words.
#[derive(Default)]
struct Problems {
    listed: Vec<String>,
    more: usize,
}

impl Problems {
    fn push(&mut self, problem: impl Into<String>) {
        if self.listed.len() < PROBLEMS_LISTED {
            self.listed.push(problem.into());
        } else {
            self.more += 1;
        }
    }

    fn report(mut self, summary: Option<Summary>) -> Report {
        if self.more > 0 {
            self.listed
                .push(format!("… and {} more problem(s)", self.more));
        }
        Report {
            summary,
            problems: self.listed,
        }
    }
}

/// The check of [`check`], on an open connection.
fn inspect(connection: &Connection) -> rusqlite::Result<Report> {
    let mut problems = Problems::default();
    let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version != SCHEMA_VERSION {
        problems.push(format!(
            "the file's schema version is {version}, not {SCHEMA_VERSION}"
        ));
        return Ok(problems.report(None));
    }
    {
        let mut statement = connection.prepare("PRAGMA integrity_check")?;
        let lines = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if lines.len() != 1 || lines[0] != "ok" {
            for line in lines {
                problems.push(format!("SQLite integrity check: {line}"));
            }
        }
    }
    {
        let mut statement = connection.prepare("PRAGMA foreign_key_check")?;
        let mut rows = statement.query([])?;
        let mut broken = BTreeMap::<String, u64>::new();
        while let Some(row) = rows.next()? {
            *broken.entry(row.get(0)?).or_default() += 1;
        }
        for (table, count) in broken {
            problems.push(format!(
                "{count} row(s) of {table} refer to rows that do not exist"
            ));
        }
    }
    let Ok(space) = store::read_space(connection) else {
        problems.push("the space row is missing or unreadable");
        return Ok(problems.report(None));
    };
    if !is_uuid(&space.id) {
        problems.push("the space id is not a UUID");
    }
    if !is_uuid(&space.epoch) {
        problems.push("the epoch is not a UUID");
    }
    let mut digest = Digest::EMPTY;
    let mut records = 0_u64;
    let mut tombstones = 0_u64;
    {
        let mut statement =
            connection.prepare("SELECT id, type, key, rev, body, hash FROM record ORDER BY id")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let kind: String = row.get(1)?;
            let key: String = row.get(2)?;
            let rev: i64 = row.get(3)?;
            let body: Option<String> = row.get(4)?;
            let stored: Vec<u8> = row.get(5)?;
            let stored = <[u8; 32]>::try_from(stored).unwrap_or([0; 32]);
            records += 1;
            if body.is_none() {
                tombstones += 1;
            }
            if !u64::try_from(rev).is_ok_and(|rev| (1..=space.head).contains(&rev)) {
                problems.push(format!(
                    "record {id}: its rev {rev} is not between 1 and the head {}",
                    space.head
                ));
            }
            match content_hash(&kind, &key, body.as_deref()) {
                Ok(hash) => {
                    if hash != stored {
                        problems.push(format!(
                            "record {id} ({kind}, rev {rev}): its stored hash does not match its content"
                        ));
                    }
                    digest.toggle(&hash);
                }
                Err(reason) => {
                    problems.push(format!("record {id} (rev {rev}): {reason}"));
                    digest.toggle(&stored);
                }
            }
        }
    }
    if records != space.records {
        problems.push(format!(
            "the space counts {} records, but the file holds {records}",
            space.records
        ));
    }
    if digest != space.digest {
        problems.push(format!(
            "the space's digest {} is not the digest of its records, {digest}",
            space.digest
        ));
    }
    let (batches, last, top_schema): (i64, Option<i64>, Option<i64>) = connection.query_row(
        "SELECT count(*), max(rev), max(schema) FROM batch",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let last = last.unwrap_or(0);
    if u64::try_from(last).ok() != Some(space.head) {
        problems.push(format!(
            "the head is {}, but the last batch is rev {last}",
            space.head
        ));
    }
    if batches != last {
        problems.push(format!(
            "{batches} batch(es) for revs 1 to {last}: some are missing"
        ));
    }
    if let Some(top) = top_schema.filter(|&top| top > i64::from(space.sync_schema)) {
        problems.push(format!(
            "a batch has sync schema {top}, above the space's {}",
            space.sync_schema
        ));
    }
    let (devices, revoked): (i64, i64) = connection.query_row(
        "SELECT count(*), count(revoked_at_ms) FROM device",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let summary = Summary {
        space: space.id,
        epoch: space.epoch,
        sync_schema: space.sync_schema,
        head: space.head,
        records,
        tombstones,
        devices: u64::try_from(devices).unwrap_or(0),
        revoked: u64::try_from(revoked).unwrap_or(0),
        digest,
    };
    Ok(problems.report(Some(summary)))
}

/// A stored record's hash computed from its content, or why its content is
/// not a record's.
fn content_hash(kind: &str, key: &str, body: Option<&str>) -> Result<[u8; 32], &'static str> {
    let kind = RecordType::new(kind).map_err(|_| "its type is not a record type")?;
    let key = RecordKey::parse(key).map_err(|_| "its key is not a canonical record key")?;
    let state = match body {
        None => State::Deleted,
        Some(text) => {
            let body = Body::parse(text)
                .map_err(|_| "its body is not a JSON object within the size limit")?;
            if body.as_str() != text {
                return Err("its body is not canonical JSON");
            }
            State::Live(body)
        }
    };
    Ok(record_hash(&kind, &key, &state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_names_carry_their_utc_second_and_sort_by_it() {
        assert_eq!(stamp(1_763_973_900_123), "20251124T084500Z");
        assert_eq!(stamp(0), "19700101T000000Z");
        assert!(is_stamp(&stamp(1_763_973_900_123)));
        assert!(stamp(1_763_973_900_000) < stamp(1_763_973_901_000));
        assert!(stamp(1_763_973_900_000) < stamp(1_863_973_900_000));
        for text in [
            "",
            "20251124T084500",
            "20251124 084500Z",
            "2025112aT084500Z",
            "20251124T0845000Z",
        ] {
            assert!(!is_stamp(text), "{text}");
        }
    }

    #[test]
    fn content_hashes_refuse_what_no_device_could_have_sent() {
        let hash = content_hash("task", r#"["a"]"#, Some(r#"{"title":"x"}"#)).unwrap();
        assert_eq!(
            content_hash("task", r#"["a"]"#, Some(r#"{"title":"x"}"#)),
            Ok(hash)
        );
        assert_ne!(content_hash("task", r#"["a"]"#, None), Ok(hash));
        assert!(content_hash("Task", r#"["a"]"#, None).is_err());
        assert!(content_hash("task", r#"[ "a" ]"#, None).is_err());
        assert!(content_hash("task", r#"["a"]"#, Some(r#"{ "title": "x" }"#)).is_err());
        assert!(content_hash("task", r#"["a"]"#, Some("[1]")).is_err());
    }
}
