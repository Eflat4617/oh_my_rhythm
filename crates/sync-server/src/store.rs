//! The server's data: one SQLite file holding one person's sync space
//! (PHASE5-PLAN §2.6; docs/SYNC.md "Running the server").
//!
//! The server never reads a record's body: it keeps each record's last
//! state, the rev of the batch that wrote it and its hash, and the digest of
//! all of them. A batch is written whole in one transaction or not at all.
//! One writer connection serves requests; every change pull reads from a
//! connection of its own inside one read transaction, so it sees one
//! snapshot while batches go on being written (WAL).

use std::fs::{self, OpenOptions};
use std::io;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use rhythm_device_sync::wire::{
    BatchCommit, BatchPart, BatchRequest, DeviceInfo, ErrorCode, Status,
};
use rhythm_device_sync::{Digest, PairingCode};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension as _, Transaction, TransactionBehavior, params,
};
use sha2::{Digest as _, Sha256};

use crate::error::ApiError;
use crate::files;
use crate::system::{self, Random, RandomError};

/// The data file in the data directory.
pub const DATABASE_FILE: &str = "sync.sqlite3";

/// The file's schema version (`PRAGMA user_version`).
pub const SCHEMA_VERSION: i64 = 1;

/// How long a pairing code works.
pub const PAIRING_CODE_TTL_MS: i64 = 10 * 60 * 1000;
/// The window wrong pairing codes are counted in.
pub const PAIRING_FAILURE_WINDOW_MS: i64 = 10 * 60 * 1000;
/// Wrong codes within the window that lock pairing until a new code.
pub const PAIRING_MAX_FAILURES: i64 = 10;
/// A device's last request is recorded to this resolution.
pub const LAST_SEEN_RESOLUTION_MS: i64 = 60 * 1000;
/// A batch in parts that no part has reached for this long is dropped.
pub const UPLOAD_TTL_MS: i64 = 24 * 60 * 60 * 1000;
/// The unfinished uploads of the whole space may take this many times what
/// the parts of one batch may: room for two devices' largest uploads at
/// once, whatever the number of devices.
pub const SPACE_UPLOAD_BATCHES: u64 = 2;

const TOKEN_DOMAIN: &str = "rhythm-sync-server device token v1";
const CODE_DOMAIN: &str = "rhythm-sync-server pairing code v1";
const BATCH_DOMAIN: &[u8] = b"rhythm-sync-server batch v1\0";
const PART_DOMAIN: &[u8] = b"rhythm-sync-server batch part v1\0";
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

const SCHEMA: &str = "
CREATE TABLE space (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    id TEXT NOT NULL,
    epoch TEXT NOT NULL,
    -- The highest sync schema any device has pushed (0 before the first).
    sync_schema INTEGER NOT NULL CHECK (sync_schema >= 0),
    -- The last rev written (0 for an empty space).
    head INTEGER NOT NULL CHECK (head >= 0),
    -- Records held, tombstones included, and the XOR of their hashes.
    records INTEGER NOT NULL CHECK (records >= 0),
    digest BLOB NOT NULL CHECK (length(digest) = 32),
    created_at_ms INTEGER NOT NULL,
    -- Set after too many wrong pairing codes; a new code clears it.
    pairing_locked_at_ms INTEGER
) STRICT;

CREATE TABLE device (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    -- SHA-256 of the token; the token itself is never stored.
    token_hash BLOB NOT NULL UNIQUE CHECK (length(token_hash) = 32),
    created_at_ms INTEGER NOT NULL,
    last_seen_at_ms INTEGER NOT NULL,
    revoked_at_ms INTEGER
) STRICT;

-- At most one code at a time: a new code replaces the old ones.
CREATE TABLE pairing_code (
    code_hash BLOB PRIMARY KEY CHECK (length(code_hash) = 32),
    -- NULL when made with the CLI.
    created_by TEXT REFERENCES device(id),
    created_at_ms INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL,
    used_at_ms INTEGER,
    used_by TEXT REFERENCES device(id)
) STRICT;

CREATE TABLE pairing_failure (
    id INTEGER PRIMARY KEY,
    at_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE batch (
    rev INTEGER PRIMARY KEY CHECK (rev > 0),
    batch_id TEXT NOT NULL UNIQUE,
    device_id TEXT NOT NULL REFERENCES device(id),
    base INTEGER NOT NULL,
    schema INTEGER NOT NULL,
    records INTEGER NOT NULL,
    -- Tells a retry of this batch from another batch reusing its id.
    content_hash BLOB NOT NULL CHECK (length(content_hash) = 32),
    created_at_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE record (
    id INTEGER PRIMARY KEY,
    type TEXT NOT NULL,
    key TEXT NOT NULL,
    rev INTEGER NOT NULL REFERENCES batch(rev),
    -- The canonical body text; NULL for a tombstone.
    body TEXT,
    hash BLOB NOT NULL CHECK (length(hash) = 32),
    UNIQUE (type, key)
) STRICT;

CREATE INDEX record_by_rev ON record (rev, type, key);
";

/// The parts of batches too large for one request, kept aside until their
/// commit writes them (`POST /v1/batches/parts`, `POST /v1/batches/commit`).
/// No pull reads them. A file made before them gets them when a server
/// opens it; a server without them reads the file as before, so the
/// schema version stays 1.
const UPLOAD_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS upload (
    batch_id TEXT PRIMARY KEY,
    device_id TEXT NOT NULL REFERENCES device(id),
    base INTEGER NOT NULL,
    epoch TEXT NOT NULL,
    schema INTEGER NOT NULL,
    parts INTEGER NOT NULL CHECK (parts > 0),
    -- The request bytes of the parts received.
    bytes INTEGER NOT NULL CHECK (bytes >= 0),
    started_at_ms INTEGER NOT NULL,
    touched_at_ms INTEGER NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS upload_part (
    batch_id TEXT NOT NULL REFERENCES upload(batch_id) ON DELETE CASCADE,
    part INTEGER NOT NULL CHECK (part >= 0),
    records INTEGER NOT NULL,
    bytes INTEGER NOT NULL,
    -- Tells a part sent again from another part of the same place.
    content_hash BLOB NOT NULL CHECK (length(content_hash) = 32),
    PRIMARY KEY (batch_id, part)
) STRICT;

-- A record appears once in a batch, whichever part brings it.
CREATE TABLE IF NOT EXISTS upload_record (
    batch_id TEXT NOT NULL,
    part INTEGER NOT NULL,
    type TEXT NOT NULL,
    key TEXT NOT NULL,
    -- The canonical body text; NULL for a tombstone.
    body TEXT,
    hash BLOB NOT NULL CHECK (length(hash) = 32),
    PRIMARY KEY (batch_id, type, key),
    FOREIGN KEY (batch_id, part) REFERENCES upload_part (batch_id, part) ON DELETE CASCADE
) STRICT;

CREATE INDEX IF NOT EXISTS upload_record_by_part ON upload_record (batch_id, part);
";

/// Why the data file could not be created or opened.
#[derive(Debug)]
pub enum StoreError {
    /// `init` found a data file already.
    Exists(PathBuf),
    /// No data file: run `init` first.
    Missing(PathBuf),
    /// The file was made by a newer server.
    NewerSchema(i64),
    /// The file is not a sync space (no schema, or no space row).
    NotASpace,
    Io(io::Error),
    Sqlite(rusqlite::Error),
    Random(RandomError),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Exists(path) => write!(formatter, "{} already exists", path.display()),
            Self::Missing(path) => write!(
                formatter,
                "{} does not exist; run `rhythm-sync-server init` first",
                path.display()
            ),
            Self::NewerSchema(version) => write!(
                formatter,
                "the data file has schema {version}, newer than this server's {SCHEMA_VERSION}"
            ),
            Self::NotASpace => formatter.write_str("the data file is not a sync space"),
            Self::Io(error) => write!(formatter, "file error: {}", error.kind()),
            Self::Sqlite(error) => write!(formatter, "database error: {}", sqlite_code(error)),
            Self::Random(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<io::Error> for StoreError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<RandomError> for StoreError {
    fn from(error: RandomError) -> Self {
        Self::Random(error)
    }
}

pub(crate) fn sqlite_code(error: &rusqlite::Error) -> String {
    match error {
        rusqlite::Error::SqliteFailure(failure, _) => format!("{:?}", failure.code),
        _ => "unexpected result".to_owned(),
    }
}

/// The space row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Space {
    pub id: String,
    pub epoch: String,
    pub sync_schema: u32,
    pub head: u64,
    pub records: u64,
    pub digest: Digest,
    pub pairing_locked: bool,
}

impl Space {
    /// The answer to `GET /v1/status`.
    #[must_use]
    pub fn status(&self, server_time_ms: i64) -> Status {
        Status {
            head: self.head,
            epoch: self.epoch.clone(),
            sync_schema: self.sync_schema,
            server_time_ms,
            records: self.records,
            digest: self.digest,
        }
    }

    /// Refuses a device whose sync schema is below the space's (I11) or
    /// whose cursor belongs to another epoch (I12).
    fn admit(&self, schema: u32, epoch: &str) -> Result<(), ApiError> {
        if schema < self.sync_schema {
            return Err(ApiError::new(
                ErrorCode::UpgradeRequired,
                format!(
                    "sync schema {schema} is below the server's {}",
                    self.sync_schema
                ),
            ));
        }
        if epoch != self.epoch {
            return Err(epoch_mismatch());
        }
        Ok(())
    }
}

fn epoch_mismatch() -> ApiError {
    ApiError::new(
        ErrorCode::EpochMismatch,
        "the server was restored; this device's cursor belongs to another epoch",
    )
}

/// A cursor or base above the head: the server's file was replaced by an
/// older copy without `restore`. The device stops as for a new epoch.
fn past_the_head(name: &str, value: u64, head: u64) -> ApiError {
    ApiError::new(
        ErrorCode::EpochMismatch,
        format!("{name} {value} is past the head {head}"),
    )
}

/// A record as the server holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredRecord {
    pub rev: u64,
    pub kind: String,
    pub key: String,
    /// The canonical body text; `None` for a tombstone.
    pub body: Option<String>,
}

impl StoredRecord {
    /// Its line in a `GET /v1/changes` stream, with the newline. Written
    /// directly so the stored body text goes out as it is; the fields and
    /// their order are `ChangeLine`'s (crates/device-sync golden texts).
    #[must_use]
    pub fn change_line(&self) -> String {
        let quote = |text: &str| serde_json::Value::String(text.to_owned()).to_string();
        match &self.body {
            Some(body) => format!(
                "{{\"rev\":{},\"type\":{},\"key\":{},\"deleted\":false,\"body\":{body}}}\n",
                self.rev,
                quote(&self.kind),
                quote(&self.key)
            ),
            None => format!(
                "{{\"rev\":{},\"type\":{},\"key\":{},\"deleted\":true}}\n",
                self.rev,
                quote(&self.kind),
                quote(&self.key)
            ),
        }
    }
}

/// The hash a device's token is kept and found by.
#[must_use]
pub(crate) fn token_hash(token: &str) -> [u8; 32] {
    system::secret_hash(TOKEN_DOMAIN, token)
}

/// The end line of a `GET /v1/changes` stream.
#[must_use]
pub fn end_line(head: u64) -> String {
    format!("{{\"head\":{head}}}\n")
}

/// A new device's credentials.
#[derive(Clone, PartialEq, Eq)]
pub struct NewDevice {
    pub id: String,
    pub token: String,
    pub space: String,
    pub epoch: String,
}

impl std::fmt::Debug for NewDevice {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NewDevice")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// What [`Store::write_batch`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatchWritten {
    /// The rev the batch was written as.
    pub rev: u64,
    /// The batch had been written before; nothing was written now (I9).
    pub replayed: bool,
}

/// The data file. Every method blocks; the HTTP layer calls them from
/// blocking threads.
#[derive(Debug)]
pub struct Store {
    path: PathBuf,
    writer: Mutex<Connection>,
}

impl Store {
    /// Creates the data file in `directory` (made if missing, owner-only
    /// where the platform has modes) with a new space: a new space id and
    /// epoch, nothing paired, nothing written.
    ///
    /// # Errors
    ///
    /// [`StoreError::Exists`] when the file is there already; file,
    /// database and random failures. A file this call made is removed
    /// again when it fails.
    pub fn create(directory: &Path, now_ms: i64, random: &dyn Random) -> Result<Space, StoreError> {
        files::create_private_dir(directory)?;
        let path = directory.join(DATABASE_FILE);
        match files::owner_only(OpenOptions::new().write(true).create_new(true)).open(&path) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(StoreError::Exists(path));
            }
            Err(error) => return Err(error.into()),
        }
        let created = Self::initialize(&path, now_ms, random);
        if created.is_err() {
            for suffix in ["", "-wal", "-shm", "-journal"] {
                let mut name = path.clone().into_os_string();
                name.push(suffix);
                let _ = fs::remove_file(PathBuf::from(name));
            }
        }
        created
    }

    fn initialize(path: &Path, now_ms: i64, random: &dyn Random) -> Result<Space, StoreError> {
        let mut connection = connect(path)?;
        let space_id = system::uuid_v7(now_ms, random)?;
        let epoch = system::uuid_v7(now_ms, random)?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        transaction.execute_batch(SCHEMA)?;
        transaction.execute_batch(UPLOAD_SCHEMA)?;
        transaction.execute(
            "INSERT INTO space (singleton, id, epoch, sync_schema, head, records, digest, created_at_ms)
             VALUES (1, ?1, ?2, 0, 0, 0, ?3, ?4)",
            params![space_id, epoch, Digest::EMPTY.bytes().as_slice(), now_ms],
        )?;
        transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        transaction.commit()?;
        read_space(&connection).map_err(StoreError::from)
    }

    /// Opens the data file in `directory`.
    ///
    /// # Errors
    ///
    /// [`StoreError::Missing`] without a file, [`StoreError::NewerSchema`]
    /// for a newer server's file, [`StoreError::NotASpace`] for a file
    /// `init` did not make.
    pub fn open(directory: &Path) -> Result<Self, StoreError> {
        let path = directory.join(DATABASE_FILE);
        let (connection, _) = open_space(&path)?;
        connection.execute_batch(UPLOAD_SCHEMA)?;
        Ok(Self {
            path,
            writer: Mutex::new(connection),
        })
    }

    /// The data file's path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn writer(&self) -> MutexGuard<'_, Connection> {
        // A panic while holding the lock leaves no transaction open: the
        // transaction rolls back as it is dropped.
        self.writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The space row as the writer sees it now.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn space(&self) -> Result<Space, ApiError> {
        read_space(&self.writer()).map_err(|error| ApiError::sqlite(&error))
    }

    /// A read snapshot for one change pull.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn snapshot(&self) -> Result<Snapshot, ApiError> {
        let open = || -> rusqlite::Result<Snapshot> {
            let connection = Connection::open_with_flags(
                &self.path,
                OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            connection.busy_timeout(BUSY_TIMEOUT)?;
            connection.pragma_update(None, "query_only", true)?;
            // The first read after BEGIN fixes the snapshot every later read
            // in the transaction sees.
            connection.execute_batch("BEGIN DEFERRED")?;
            let space = read_space(&connection)?;
            Ok(Snapshot { connection, space })
        };
        open().map_err(|error| ApiError::sqlite(&error))
    }

    /// Finds the device a bearer token belongs to and notes the request.
    ///
    /// # Errors
    ///
    /// 401 `unauthorized` for a token no device has, 401 `revoked` for a
    /// revoked device's.
    pub fn authenticate(&self, token: &str, now_ms: i64) -> Result<String, ApiError> {
        let unauthorized = || ApiError::new(ErrorCode::Unauthorized, "unknown device token");
        if !system::is_token(token) {
            return Err(unauthorized());
        }
        let presented = system::secret_hash(TOKEN_DOMAIN, token);
        let connection = self.writer();
        let found = (|| -> rusqlite::Result<Option<(String, bool, i64)>> {
            let mut statement = connection.prepare_cached(
                "SELECT id, token_hash, revoked_at_ms IS NOT NULL, last_seen_at_ms FROM device",
            )?;
            let mut rows = statement.query([])?;
            let mut found = None;
            // Every hash is compared, in constant time, whichever matches.
            while let Some(row) = rows.next()? {
                let hash: Vec<u8> = row.get(1)?;
                let hash: [u8; 32] = hash.try_into().unwrap_or([0; 32]);
                if system::same_hash(&presented, &hash) {
                    found = Some((row.get(0)?, row.get(2)?, row.get(3)?));
                }
            }
            Ok(found)
        })()
        .map_err(|error| ApiError::sqlite(&error))?;
        let Some((id, revoked, last_seen_at_ms)) = found else {
            return Err(unauthorized());
        };
        if revoked {
            return Err(revoked_device());
        }
        if now_ms - last_seen_at_ms >= LAST_SEEN_RESOLUTION_MS {
            connection
                .execute(
                    "UPDATE device SET last_seen_at_ms = ?2 WHERE id = ?1",
                    params![id, now_ms],
                )
                .map_err(|error| ApiError::sqlite(&error))?;
        }
        Ok(id)
    }

    /// Makes a pairing code for the next device. It replaces any unused
    /// code and lifts a pairing lock.
    ///
    /// # Errors
    ///
    /// `internal` on a database or random failure; 401 `revoked` when
    /// `created_by` was revoked since its token was checked.
    pub fn new_pairing_code(
        &self,
        created_by: Option<&str>,
        now_ms: i64,
        random: &dyn Random,
    ) -> Result<(PairingCode, i64), ApiError> {
        let mut bits = [0_u8; 8];
        random.fill(&mut bits).map_err(|_| {
            tracing::error!(target: "rhythm_sync::store", "the random source failed");
            ApiError::internal()
        })?;
        let code = PairingCode::from_bits(u64::from_be_bytes(bits));
        let expires_at_ms = now_ms.saturating_add(PAIRING_CODE_TTL_MS);
        let mut connection = self.writer();
        let mut write = || -> rusqlite::Result<Result<(), ApiError>> {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if let Some(device) = created_by
                && let Err(refused) = device_admitted(&transaction, device)?
            {
                return Ok(Err(refused));
            }
            transaction.execute("DELETE FROM pairing_code", [])?;
            transaction.execute("DELETE FROM pairing_failure", [])?;
            transaction.execute("UPDATE space SET pairing_locked_at_ms = NULL", [])?;
            transaction.execute(
                "INSERT INTO pairing_code (code_hash, created_by, created_at_ms, expires_at_ms)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    system::secret_hash(CODE_DOMAIN, code.as_str()).as_slice(),
                    created_by,
                    now_ms,
                    expires_at_ms
                ],
            )?;
            transaction.commit()?;
            Ok(Ok(()))
        };
        write().map_err(|error| ApiError::sqlite(&error))??;
        Ok((code, expires_at_ms))
    }

    /// Pairs a new device with a pairing code.
    ///
    /// # Errors
    ///
    /// 429 `pairing_locked` while pairing is locked or when this wrong code
    /// locks it; 401 `pairing_failed` for a wrong, expired or used code;
    /// 400 `invalid_request` for a bad name (the code is not spent).
    pub fn pair(
        &self,
        code: &PairingCode,
        name: &str,
        now_ms: i64,
        random: &dyn Random,
    ) -> Result<NewDevice, ApiError> {
        let name = rhythm_device_sync::wire::device_name(name)
            .map_err(|error| ApiError::invalid(error.to_string()))?;
        let random_failed = |_| {
            tracing::error!(target: "rhythm_sync::store", "the random source failed");
            ApiError::internal()
        };
        let device_id = system::uuid_v7(now_ms, random).map_err(random_failed)?;
        let token = system::new_token(random).map_err(random_failed)?;
        let mut connection = self.writer();
        (|| -> rusqlite::Result<Result<NewDevice, ApiError>> {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let space = read_space(&transaction)?;
            if space.pairing_locked {
                return Ok(Err(pairing_locked()));
            }
            let code_hash = system::secret_hash(CODE_DOMAIN, code.as_str());
            let live: Option<Vec<u8>> = transaction
                .query_row(
                    "SELECT code_hash FROM pairing_code
                     WHERE code_hash = ?1 AND used_at_ms IS NULL AND expires_at_ms > ?2",
                    params![code_hash.as_slice(), now_ms],
                    |row| row.get(0),
                )
                .optional()?;
            if live.is_none() {
                transaction.execute(
                    "INSERT INTO pairing_failure (at_ms) VALUES (?1)",
                    params![now_ms],
                )?;
                transaction.execute(
                    "DELETE FROM pairing_failure WHERE at_ms <= ?1",
                    params![now_ms - PAIRING_FAILURE_WINDOW_MS],
                )?;
                let failures: i64 =
                    transaction
                        .query_row("SELECT count(*) FROM pairing_failure", [], |row| row.get(0))?;
                let locked = failures >= PAIRING_MAX_FAILURES;
                if locked {
                    transaction.execute(
                        "UPDATE space SET pairing_locked_at_ms = ?1",
                        params![now_ms],
                    )?;
                }
                transaction.commit()?;
                return Ok(Err(if locked {
                    pairing_locked()
                } else {
                    ApiError::new(
                        ErrorCode::PairingFailed,
                        "the pairing code is wrong, expired or used",
                    )
                }));
            }
            transaction.execute(
                "INSERT INTO device (id, name, token_hash, created_at_ms, last_seen_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?4)",
                params![
                    device_id,
                    name,
                    system::secret_hash(TOKEN_DOMAIN, &token).as_slice(),
                    now_ms
                ],
            )?;
            transaction.execute(
                "UPDATE pairing_code SET used_at_ms = ?2, used_by = ?3 WHERE code_hash = ?1",
                params![code_hash.as_slice(), now_ms, device_id],
            )?;
            transaction.commit()?;
            Ok(Ok(NewDevice {
                id: device_id.clone(),
                token: token.clone(),
                space: space.id,
                epoch: space.epoch,
            }))
        })()
        .map_err(|error| ApiError::sqlite(&error))?
    }

    /// Adds a device to the space without a pairing code: account mode's
    /// login or invitation, once the account server has checked the
    /// password (PHASE8-PLAN §2.3). The device gets an id and a token as a
    /// paired one does.
    ///
    /// # Errors
    ///
    /// 400 `invalid_request` for a bad name; `internal` on a database or
    /// random failure.
    pub fn add_device(
        &self,
        name: &str,
        now_ms: i64,
        random: &dyn Random,
    ) -> Result<NewDevice, ApiError> {
        let name = rhythm_device_sync::wire::device_name(name)
            .map_err(|error| ApiError::invalid(error.to_string()))?;
        let random_failed = |_| {
            tracing::error!(target: "rhythm_sync::store", "the random source failed");
            ApiError::internal()
        };
        let device_id = system::uuid_v7(now_ms, random).map_err(random_failed)?;
        let token = system::new_token(random).map_err(random_failed)?;
        let mut connection = self.writer();
        (|| -> rusqlite::Result<NewDevice> {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let space = read_space(&transaction)?;
            transaction.execute(
                "INSERT INTO device (id, name, token_hash, created_at_ms, last_seen_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?4)",
                params![device_id, name, token_hash(&token).as_slice(), now_ms],
            )?;
            transaction.commit()?;
            Ok(NewDevice {
                id: device_id.clone(),
                token: token.clone(),
                space: space.id,
                epoch: space.epoch,
            })
        })()
        .map_err(|error| ApiError::sqlite(&error))
    }

    /// Gives a device a new token, which replaces its old one at once: an
    /// account's core gets a new one each time it starts (`accounts::cores`),
    /// so its token is never kept anywhere but in that process.
    ///
    /// # Errors
    ///
    /// 401 `revoked` for a revoked device, 401 `unauthorized` for an id no
    /// device has, `internal` on a database or random failure.
    pub fn renew_token(&self, device_id: &str, random: &dyn Random) -> Result<String, ApiError> {
        let token = system::new_token(random).map_err(|_| {
            tracing::error!(target: "rhythm_sync::store", "the random source failed");
            ApiError::internal()
        })?;
        let connection = self.writer();
        let changed = connection
            .execute(
                "UPDATE device SET token_hash = ?2 WHERE id = ?1 AND revoked_at_ms IS NULL",
                params![device_id, token_hash(&token).as_slice()],
            )
            .map_err(|error| ApiError::sqlite(&error))?;
        if changed == 0 {
            device_admitted(&connection, device_id).map_err(|error| ApiError::sqlite(&error))??;
            return Err(ApiError::internal());
        }
        Ok(token)
    }

    /// Every device ever paired, oldest first; `current` marks `caller`.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn devices(&self, caller: Option<&str>) -> Result<Vec<DeviceInfo>, ApiError> {
        let connection = self.writer();
        read_devices(&connection, caller, None).map_err(|error| ApiError::sqlite(&error))
    }

    /// Revokes a device: its token stops working at once, and pairing codes
    /// it made and its unfinished uploads are dropped. Revoking a revoked
    /// device changes nothing.
    ///
    /// # Errors
    ///
    /// 404 `not_found` for an id no device has; 401 `revoked` when the
    /// `caller` was revoked since its token was checked.
    pub fn revoke(
        &self,
        id: &str,
        caller: Option<&str>,
        now_ms: i64,
    ) -> Result<DeviceInfo, ApiError> {
        let mut connection = self.writer();
        let revoked = (|| -> rusqlite::Result<Result<Option<DeviceInfo>, ApiError>> {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if let Some(caller) = caller
                && let Err(refused) = device_admitted(&transaction, caller)?
            {
                return Ok(Err(refused));
            }
            let changed = transaction.execute(
                "UPDATE device SET revoked_at_ms = ?2 WHERE id = ?1 AND revoked_at_ms IS NULL",
                params![id, now_ms],
            )?;
            if changed > 0 {
                transaction.execute(
                    "DELETE FROM pairing_code WHERE created_by = ?1 AND used_at_ms IS NULL",
                    params![id],
                )?;
                // They can never be committed now.
                transaction.execute("DELETE FROM upload WHERE device_id = ?1", params![id])?;
            }
            let device = read_devices(&transaction, caller, Some(id))?.pop();
            transaction.commit()?;
            Ok(Ok(device))
        })()
        .map_err(|error| ApiError::sqlite(&error))??;
        revoked.ok_or_else(|| ApiError::new(ErrorCode::NotFound, "no such device"))
    }

    /// Refuses a device revoked since its token was checked: what a
    /// request does for a device outside the store's transactions (the
    /// pre-upload backup) checks it again here first.
    ///
    /// # Errors
    ///
    /// 401 `revoked`, or `unauthorized` for an id no device has.
    pub fn admit_device(&self, device_id: &str) -> Result<(), ApiError> {
        device_admitted(&self.writer(), device_id).map_err(|error| ApiError::sqlite(&error))?
    }

    /// Writes a batch as rev `head + 1` (PHASE5-PLAN §2.3 step 3), whole or
    /// not at all (I2, I3), or answers a retry of a batch already written
    /// with its rev (I9).
    ///
    /// # Errors
    ///
    /// 401 `revoked` for a device revoked since its token was checked
    /// (every write checks again in its transaction, so a revocation stops
    /// an upload in flight), 426 `upgrade_required` for a schema below the
    /// space's, 409 `epoch_mismatch` for another epoch or a base past the
    /// head, 409
    /// `stale_base` when the head moved past the base, 400
    /// `invalid_request` for a batch id reused for other records,
    /// `internal` on a database failure (nothing is written).
    pub fn write_batch(
        &self,
        device_id: &str,
        batch: &BatchRequest,
        now_ms: i64,
    ) -> Result<BatchWritten, ApiError> {
        let content_hash =
            batch_content_hash(batch.base, batch.schema, &Digest::of(&batch.records));
        let mut connection = self.writer();
        (|| -> rusqlite::Result<Result<BatchWritten, ApiError>> {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if let Err(refused) = device_admitted(&transaction, device_id)? {
                return Ok(Err(refused));
            }
            let space = read_space(&transaction)?;
            if let Err(refused) = space.admit(batch.schema, &batch.epoch) {
                return Ok(Err(refused));
            }
            if let Some(written) = written_before(&transaction, &batch.batch_id, &content_hash)? {
                return Ok(written);
            }
            if let Err(refused) = on_the_head(&space, batch.base) {
                return Ok(Err(refused));
            }
            let header = RevHeader {
                batch_id: &batch.batch_id,
                device_id,
                base: batch.base,
                schema: batch.schema,
                records: u64::try_from(batch.records.len()).unwrap_or(u64::MAX),
                content_hash: &content_hash,
            };
            let rev = write_rev(&transaction, &space, &header, now_ms, |write| {
                for record in &batch.records {
                    write(
                        record.kind.as_str(),
                        record.key.as_str(),
                        record.state.body().map(rhythm_device_sync::Body::as_str),
                        &record.hash(),
                    )?;
                }
                Ok(())
            })?;
            prune_uploads(&transaction, now_ms, None)?;
            transaction.commit()?;
            Ok(Ok(BatchWritten {
                rev,
                replayed: false,
            }))
        })()
        .map_err(|error| ApiError::sqlite(&error))?
    }

    /// Keeps one part of a batch too large for one request aside until its
    /// commit (`POST /v1/batches/parts`; docs/SYNC.md "Protocol v1"). Nothing
    /// a pull reads changes (I2, I3). `bytes` is the part's request size;
    /// the parts of one batch may take `max_bytes` together.
    ///
    /// Each part also drops the uploads that can never be committed: of
    /// another epoch, on a base the head has passed, untouched for
    /// [`UPLOAD_TTL_MS`], and this device's other uploads (it runs one round
    /// at a time, so an upload it left is abandoned).
    ///
    /// # Errors
    ///
    /// As [`Store::write_batch`] for the device, the schema, the epoch and
    /// the base (a part on a stale base drops its upload); 400
    /// `invalid_request` for a
    /// header that differs from the upload's earlier parts, a part sent again
    /// with other records, or a record another part holds; 413 `too_large`
    /// when the parts would take more than `max_bytes` (the upload is
    /// dropped); 503 `unavailable` when the unfinished uploads of the whole
    /// space would take more than [`SPACE_UPLOAD_BATCHES`] times
    /// `max_bytes` (the upload is dropped, so the others can finish).
    pub fn write_part(
        &self,
        device_id: &str,
        part: &BatchPart,
        bytes: u64,
        max_bytes: u64,
        now_ms: i64,
    ) -> Result<PartWritten, ApiError> {
        let content_hash = part_content_hash(part);
        let mut connection = self.writer();
        (|| -> rusqlite::Result<Result<PartWritten, ApiError>> {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if let Err(refused) = device_admitted(&transaction, device_id)? {
                return Ok(Err(refused));
            }
            let space = read_space(&transaction)?;
            if let Err(refused) = space.admit(part.schema, &part.epoch) {
                return Ok(Err(refused));
            }
            let written: Option<i64> = transaction
                .query_row(
                    "SELECT rev FROM batch WHERE batch_id = ?1",
                    params![part.batch_id],
                    |row| row.get(0),
                )
                .optional()?;
            if written.is_some() {
                // The batch is written: its parts are needed no more.
                return Ok(Ok(PartWritten {
                    received: part.parts,
                    replayed: true,
                }));
            }
            if let Err(refused) = on_the_head(&space, part.base) {
                drop_upload(&transaction, &part.batch_id)?;
                transaction.commit()?;
                return Ok(Err(refused));
            }
            prune_uploads(&transaction, now_ms, Some((device_id, &part.batch_id)))?;
            let header = UploadHeader {
                device_id: device_id.to_owned(),
                base: part.base,
                epoch: part.epoch.clone(),
                schema: part.schema,
                parts: part.parts,
            };
            let staged = match read_upload(&transaction, &part.batch_id)? {
                Some((held, _)) if held != header => {
                    return Ok(Err(ApiError::invalid(
                        "this batch_id was already used for another batch",
                    )));
                }
                Some((_, staged)) => staged,
                None => {
                    transaction.execute(
                        "INSERT INTO upload (batch_id, device_id, base, epoch, schema, parts, bytes, started_at_ms, touched_at_ms)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?7)",
                        params![
                            part.batch_id,
                            device_id,
                            to_sql(part.base),
                            part.epoch,
                            part.schema,
                            part.parts,
                            now_ms
                        ],
                    )?;
                    0
                }
            };
            let held: Option<Vec<u8>> = transaction
                .query_row(
                    "SELECT content_hash FROM upload_part WHERE batch_id = ?1 AND part = ?2",
                    params![part.batch_id, part.part],
                    |row| row.get(0),
                )
                .optional()?;
            let replayed = match held {
                Some(held) if held == content_hash => true,
                Some(_) => {
                    return Ok(Err(ApiError::invalid(format!(
                        "part {} of this batch was sent with other records",
                        part.part
                    ))));
                }
                None => {
                    if staged.saturating_add(bytes) > max_bytes {
                        drop_upload(&transaction, &part.batch_id)?;
                        transaction.commit()?;
                        return Ok(Err(ApiError::new(
                            ErrorCode::TooLarge,
                            format!("the batch's parts are over {max_bytes} bytes"),
                        )));
                    }
                    let in_space: i64 = transaction.query_row(
                        "SELECT coalesce(sum(bytes), 0) FROM upload",
                        [],
                        |row| row.get(0),
                    )?;
                    if from_sql(in_space).saturating_add(bytes)
                        > max_bytes.saturating_mul(SPACE_UPLOAD_BATCHES)
                    {
                        // Dropped, so that two devices short of room never
                        // wait on each other until the uploads expire.
                        drop_upload(&transaction, &part.batch_id)?;
                        transaction.commit()?;
                        return Ok(Err(ApiError::new(
                            ErrorCode::Unavailable,
                            "the space's unfinished uploads take all the room they have; try again later",
                        )));
                    }
                    transaction.execute(
                        "INSERT INTO upload_part (batch_id, part, records, bytes, content_hash) VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![
                            part.batch_id,
                            part.part,
                            to_sql(u64::try_from(part.records.len()).unwrap_or(u64::MAX)),
                            to_sql(bytes),
                            content_hash.as_slice()
                        ],
                    )?;
                    let mut insert = transaction.prepare_cached(
                        "INSERT INTO upload_record (batch_id, part, type, key, body, hash) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                         ON CONFLICT (batch_id, type, key) DO NOTHING",
                    )?;
                    for record in &part.records {
                        let added = insert.execute(params![
                            part.batch_id,
                            part.part,
                            record.kind.as_str(),
                            record.key.as_str(),
                            record.state.body().map(rhythm_device_sync::Body::as_str),
                            record.hash().as_slice()
                        ])?;
                        if added == 0 {
                            return Ok(Err(ApiError::invalid(
                                "a record of this part is in another part of the batch",
                            )));
                        }
                    }
                    drop(insert);
                    transaction.execute(
                        "UPDATE upload SET bytes = bytes + ?2, touched_at_ms = ?3 WHERE batch_id = ?1",
                        params![part.batch_id, to_sql(bytes), now_ms],
                    )?;
                    false
                }
            };
            let received: u32 = transaction.query_row(
                "SELECT count(*) FROM upload_part WHERE batch_id = ?1",
                params![part.batch_id],
                |row| row.get(0),
            )?;
            transaction.commit()?;
            Ok(Ok(PartWritten { received, replayed }))
        })()
        .map_err(|error| ApiError::sqlite(&error))?
    }

    /// Writes a batch whose parts are kept aside as rev `head + 1`, whole
    /// or not at all (I2, I3), under the rules of [`Store::write_batch`]: a
    /// batch already written answers its rev again (I9).
    ///
    /// # Errors
    ///
    /// As [`Store::write_batch`] (a stale base drops the upload, and a
    /// device revoked since its token was checked is 401 `revoked`); 409
    /// `upload_incomplete` while a part is missing (the upload was dropped,
    /// or a part never came); 400 `invalid_request` for a header that
    /// differs from the parts' or parts that do not hold the records the
    /// commit names.
    pub fn commit_batch(
        &self,
        device_id: &str,
        commit: &BatchCommit,
        now_ms: i64,
    ) -> Result<BatchWritten, ApiError> {
        let content_hash = batch_content_hash(commit.base, commit.schema, &commit.digest);
        let mut connection = self.writer();
        (|| -> rusqlite::Result<Result<BatchWritten, ApiError>> {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if let Err(refused) = device_admitted(&transaction, device_id)? {
                return Ok(Err(refused));
            }
            let space = read_space(&transaction)?;
            if let Err(refused) = space.admit(commit.schema, &commit.epoch) {
                return Ok(Err(refused));
            }
            if let Some(written) = written_before(&transaction, &commit.batch_id, &content_hash)? {
                return Ok(written);
            }
            if let Err(refused) = on_the_head(&space, commit.base) {
                drop_upload(&transaction, &commit.batch_id)?;
                transaction.commit()?;
                return Ok(Err(refused));
            }
            let header = UploadHeader {
                device_id: device_id.to_owned(),
                base: commit.base,
                epoch: commit.epoch.clone(),
                schema: commit.schema,
                parts: commit.parts,
            };
            let incomplete = || {
                ApiError::new(
                    ErrorCode::UploadIncomplete,
                    "the server does not hold every part of this batch",
                )
            };
            match read_upload(&transaction, &commit.batch_id)? {
                None => return Ok(Err(incomplete())),
                Some((held, _)) if held != header => {
                    return Ok(Err(ApiError::invalid(
                        "this batch_id was already used for another batch",
                    )));
                }
                Some(_) => {}
            }
            let received: u32 = transaction.query_row(
                "SELECT count(*) FROM upload_part WHERE batch_id = ?1",
                params![commit.batch_id],
                |row| row.get(0),
            )?;
            if received != commit.parts {
                return Ok(Err(incomplete()));
            }
            let (records, digest) = {
                let mut statement =
                    transaction.prepare("SELECT hash FROM upload_record WHERE batch_id = ?1")?;
                let mut rows = statement.query(params![commit.batch_id])?;
                let (mut records, mut digest) = (0_u64, Digest::EMPTY);
                while let Some(row) = rows.next()? {
                    let hash: Vec<u8> = row.get(0)?;
                    digest.toggle(&hash.try_into().unwrap_or([0; 32]));
                    records += 1;
                }
                (records, digest)
            };
            if records != commit.records || digest != commit.digest {
                return Ok(Err(ApiError::invalid(
                    "the parts do not hold the records this commit names",
                )));
            }
            let header = RevHeader {
                batch_id: &commit.batch_id,
                device_id,
                base: commit.base,
                schema: commit.schema,
                records,
                content_hash: &content_hash,
            };
            let rev = write_rev(&transaction, &space, &header, now_ms, |write| {
                let mut statement = transaction.prepare(
                    "SELECT type, key, body, hash FROM upload_record WHERE batch_id = ?1",
                )?;
                let mut rows = statement.query(params![commit.batch_id])?;
                while let Some(row) = rows.next()? {
                    let kind: String = row.get(0)?;
                    let key: String = row.get(1)?;
                    let body: Option<String> = row.get(2)?;
                    let hash: Vec<u8> = row.get(3)?;
                    write(
                        &kind,
                        &key,
                        body.as_deref(),
                        &hash.try_into().unwrap_or([0; 32]),
                    )?;
                }
                Ok(())
            })?;
            drop_upload(&transaction, &commit.batch_id)?;
            prune_uploads(&transaction, now_ms, None)?;
            transaction.commit()?;
            Ok(Ok(BatchWritten {
                rev,
                replayed: false,
            }))
        })()
        .map_err(|error| ApiError::sqlite(&error))?
    }

    /// Drops the uploads that can never be committed: of another epoch, on
    /// a base the head has passed, or untouched for [`UPLOAD_TTL_MS`].
    /// Returns how many. `serve` runs it every hour.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn prune_uploads(&self, now_ms: i64) -> Result<usize, ApiError> {
        let mut connection = self.writer();
        (|| -> rusqlite::Result<usize> {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let pruned = prune_uploads(&transaction, now_ms, None)?;
            transaction.commit()?;
            Ok(pruned)
        })()
        .map_err(|error| ApiError::sqlite(&error))
    }

    /// The uploads kept aside now: their batch ids and how many parts each
    /// holds, by batch id.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn uploads(&self) -> Result<Vec<(String, u32)>, ApiError> {
        let connection = self.writer();
        (|| -> rusqlite::Result<Vec<(String, u32)>> {
            let mut statement = connection.prepare(
                "SELECT upload.batch_id, count(upload_part.part) FROM upload
                 LEFT JOIN upload_part USING (batch_id)
                 GROUP BY upload.batch_id ORDER BY upload.batch_id",
            )?;
            statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect()
        })()
        .map_err(|error| ApiError::sqlite(&error))
    }
}

/// What [`Store::write_part`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartWritten {
    /// How many of the batch's parts the server holds now (all of them once
    /// the batch is written).
    pub received: u32,
    /// The part was held already, or its batch written: nothing changed.
    pub replayed: bool,
}

/// What every part of one batch shares, as an upload keeps it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct UploadHeader {
    device_id: String,
    base: u64,
    epoch: String,
    schema: u32,
    parts: u32,
}

/// An upload's header and the request bytes of its parts so far.
fn read_upload(
    transaction: &Transaction<'_>,
    batch_id: &str,
) -> rusqlite::Result<Option<(UploadHeader, u64)>> {
    transaction
        .query_row(
            "SELECT device_id, base, epoch, schema, parts, bytes FROM upload WHERE batch_id = ?1",
            params![batch_id],
            |row| {
                Ok((
                    UploadHeader {
                        device_id: row.get(0)?,
                        base: from_sql(row.get(1)?),
                        epoch: row.get(2)?,
                        schema: row.get(3)?,
                        parts: row.get(4)?,
                    },
                    from_sql(row.get(5)?),
                ))
            },
        )
        .optional()
}

fn drop_upload(transaction: &Transaction<'_>, batch_id: &str) -> rusqlite::Result<()> {
    transaction.execute("DELETE FROM upload WHERE batch_id = ?1", params![batch_id])?;
    Ok(())
}

/// Drops the uploads that can never be committed (another epoch, a base the
/// head has passed, untouched for [`UPLOAD_TTL_MS`]) and, for `starting`'s
/// device, every upload but `starting`'s batch.
fn prune_uploads(
    transaction: &Transaction<'_>,
    now_ms: i64,
    starting: Option<(&str, &str)>,
) -> rusqlite::Result<usize> {
    let (device, batch_id) = starting.unzip();
    transaction.execute(
        "DELETE FROM upload
         WHERE epoch != (SELECT epoch FROM space)
            OR base < (SELECT head FROM space)
            OR touched_at_ms <= ?1
            OR (device_id = ?2 AND batch_id != ?3)",
        params![now_ms.saturating_sub(UPLOAD_TTL_MS), device, batch_id],
    )
}

/// A batch already written under `batch_id`: its rev again when `content_hash`
/// is its content (I9), else a refusal; `None` when no batch has the id.
fn written_before(
    transaction: &Transaction<'_>,
    batch_id: &str,
    content_hash: &[u8],
) -> rusqlite::Result<Option<Result<BatchWritten, ApiError>>> {
    let written: Option<(i64, Vec<u8>)> = transaction
        .query_row(
            "SELECT rev, content_hash FROM batch WHERE batch_id = ?1",
            params![batch_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    Ok(written.map(|(rev, hash)| {
        if hash == content_hash {
            Ok(BatchWritten {
                rev: from_sql(rev),
                replayed: true,
            })
        } else {
            Err(ApiError::invalid(
                "this batch_id was already used for other records",
            ))
        }
    }))
}

/// A batch's base must be the head: past it, the file was replaced by an
/// older copy; behind it, the device has to pull again.
fn on_the_head(space: &Space, base: u64) -> Result<(), ApiError> {
    if base > space.head {
        return Err(past_the_head("base", base, space.head));
    }
    if base < space.head {
        return Err(ApiError::new(
            ErrorCode::StaleBase,
            format!("head is {}, not {}", space.head, base),
        ));
    }
    Ok(())
}

/// The batch a rev records.
struct RevHeader<'a> {
    batch_id: &'a str,
    device_id: &'a str,
    base: u64,
    schema: u32,
    records: u64,
    content_hash: &'a [u8],
}

/// Writes rev `head + 1`: its batch row, every record `each` passes to its
/// writer (type, key, body text or none, hash), and the space's head,
/// record count, digest and sync schema. Returns the rev.
fn write_rev(
    transaction: &Transaction<'_>,
    space: &Space,
    header: &RevHeader<'_>,
    now_ms: i64,
    each: impl FnOnce(
        &mut dyn FnMut(&str, &str, Option<&str>, &[u8; 32]) -> rusqlite::Result<()>,
    ) -> rusqlite::Result<()>,
) -> rusqlite::Result<u64> {
    let rev = space.head + 1;
    transaction.execute(
        "INSERT INTO batch (rev, batch_id, device_id, base, schema, records, content_hash, created_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            to_sql(rev),
            header.batch_id,
            header.device_id,
            to_sql(header.base),
            header.schema,
            to_sql(header.records),
            header.content_hash,
            now_ms
        ],
    )?;
    let mut digest = space.digest;
    let mut records = space.records;
    {
        let mut previous =
            transaction.prepare_cached("SELECT hash FROM record WHERE type = ?1 AND key = ?2")?;
        let mut upsert = transaction.prepare_cached(
            "INSERT INTO record (type, key, rev, body, hash) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (type, key) DO UPDATE
             SET rev = excluded.rev, body = excluded.body, hash = excluded.hash",
        )?;
        let mut write =
            |kind: &str, key: &str, body: Option<&str>, hash: &[u8; 32]| -> rusqlite::Result<()> {
                let old: Option<Vec<u8>> = previous
                    .query_row(params![kind, key], |row| row.get(0))
                    .optional()?;
                match old {
                    Some(old) => digest.toggle(&old.try_into().unwrap_or([0; 32])),
                    None => records += 1,
                }
                digest.toggle(hash);
                upsert.execute(params![kind, key, to_sql(rev), body, hash.as_slice()])?;
                Ok(())
            };
        each(&mut write)?;
    }
    transaction.execute(
        "UPDATE space SET head = ?1, records = ?2, digest = ?3, sync_schema = max(sync_schema, ?4)",
        params![
            to_sql(rev),
            to_sql(records),
            digest.bytes().as_slice(),
            header.schema
        ],
    )?;
    Ok(rev)
}

fn revoked_device() -> ApiError {
    ApiError::new(ErrorCode::Revoked, "this device was revoked")
}

/// Refuses a device revoked since its token was checked, or an id no device
/// has. A request's token is checked before its body is read, and a
/// revocation may commit meanwhile: every transaction that writes for a
/// device runs this first, so a revoked device writes nothing from then on.
fn device_admitted(
    connection: &Connection,
    device_id: &str,
) -> rusqlite::Result<Result<(), ApiError>> {
    let revoked: Option<bool> = connection
        .query_row(
            "SELECT revoked_at_ms IS NOT NULL FROM device WHERE id = ?1",
            params![device_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(match revoked {
        Some(false) => Ok(()),
        Some(true) => Err(revoked_device()),
        None => Err(ApiError::new(ErrorCode::Unauthorized, "unknown device")),
    })
}

fn pairing_locked() -> ApiError {
    ApiError::new(
        ErrorCode::PairingLocked,
        "too many wrong pairing codes; make a new code",
    )
}

/// What identifies a batch's content for the retry check of
/// [`Store::write_batch`] and [`Store::commit_batch`]: its base, its schema
/// and the digest of its records, however they were sent.
fn batch_content_hash(base: u64, schema: u32, digest: &Digest) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(BATCH_DOMAIN);
    hasher.update(base.to_be_bytes());
    hasher.update(schema.to_be_bytes());
    hasher.update(digest.bytes());
    hasher.finalize().to_vec()
}

/// What identifies one part's content when it is sent again: the batch's
/// header, its place and the digest of its records.
fn part_content_hash(part: &BatchPart) -> Vec<u8> {
    let mut hasher = Sha256::new();
    hasher.update(PART_DOMAIN);
    hasher.update(part.base.to_be_bytes());
    hasher.update(part.schema.to_be_bytes());
    hasher.update(part.part.to_be_bytes());
    hasher.update(part.parts.to_be_bytes());
    hasher.update(Digest::of(&part.records).bytes());
    hasher.finalize().to_vec()
}

/// SQLite integers are signed; revs and counts stay far below `i64::MAX`.
fn to_sql(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn from_sql(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

/// Opens the data file at `path` with the server's settings and reads its
/// space row.
///
/// # Errors
///
/// As [`Store::open`].
pub(crate) fn open_space(path: &Path) -> Result<(Connection, Space), StoreError> {
    if !path.is_file() {
        return Err(StoreError::Missing(path.to_owned()));
    }
    let connection = connect(path)?;
    check_version(&connection)?;
    let space = read_space(&connection).map_err(|_| StoreError::NotASpace)?;
    Ok((connection, space))
}

/// Refuses a file a newer server made, or one `init` did not make.
pub(crate) fn check_version(connection: &Connection) -> Result<(), StoreError> {
    let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(StoreError::NewerSchema(version));
    }
    if version < 1 {
        return Err(StoreError::NotASpace);
    }
    Ok(())
}

/// Opens a read-write connection to an existing file with the server's
/// settings.
pub(crate) fn connect(path: &Path) -> rusqlite::Result<Connection> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    connection.busy_timeout(BUSY_TIMEOUT)?;
    // WAL: a change pull reads one snapshot while batches are written. The
    // WAL and shared-memory files take the data file's mode. FULL: a batch
    // the server answered 200 survives a power cut.
    let _: String =
        connection.pragma_update_and_check(None, "journal_mode", "wal", |row| row.get(0))?;
    connection.pragma_update(None, "synchronous", "full")?;
    connection.pragma_update(None, "foreign_keys", true)?;
    Ok(connection)
}

pub(crate) fn read_space(connection: &Connection) -> rusqlite::Result<Space> {
    connection.query_row(
        "SELECT id, epoch, sync_schema, head, records, digest, pairing_locked_at_ms IS NOT NULL
         FROM space WHERE singleton = 1",
        [],
        |row| {
            let digest: Vec<u8> = row.get(5)?;
            let sync_schema: i64 = row.get(2)?;
            Ok(Space {
                id: row.get(0)?,
                epoch: row.get(1)?,
                sync_schema: u32::try_from(sync_schema).unwrap_or(u32::MAX),
                head: from_sql(row.get(3)?),
                records: from_sql(row.get(4)?),
                digest: Digest::from(<[u8; 32]>::try_from(digest).unwrap_or([0; 32])),
                pairing_locked: row.get(6)?,
            })
        },
    )
}

fn read_devices(
    connection: &Connection,
    caller: Option<&str>,
    only: Option<&str>,
) -> rusqlite::Result<Vec<DeviceInfo>> {
    let mut statement = connection.prepare_cached(
        "SELECT id, name, created_at_ms, last_seen_at_ms, revoked_at_ms FROM device
         WHERE ?1 IS NULL OR id = ?1
         ORDER BY created_at_ms, id",
    )?;
    statement
        .query_map(params![only], |row| {
            let id: String = row.get(0)?;
            Ok(DeviceInfo {
                current: caller == Some(id.as_str()),
                id,
                name: row.get(1)?,
                created_at_ms: row.get(2)?,
                last_seen_at_ms: row.get(3)?,
                revoked_at_ms: row.get(4)?,
            })
        })?
        .collect()
}

/// One read transaction over the data file: the space and the records as
/// they were when it began, whatever is written meanwhile.
#[derive(Debug)]
pub struct Snapshot {
    connection: Connection,
    space: Space,
}

impl Snapshot {
    #[must_use]
    pub fn space(&self) -> &Space {
        &self.space
    }

    /// Checks a change pull against the snapshot: the device's schema and
    /// epoch, and a cursor no later than the head.
    ///
    /// # Errors
    ///
    /// 426 `upgrade_required`, 409 `epoch_mismatch`.
    pub fn admit(&self, schema: u32, epoch: &str, after: u64) -> Result<(), ApiError> {
        self.space.admit(schema, epoch)?;
        if after > self.space.head {
            return Err(past_the_head("after", after, self.space.head));
        }
        Ok(())
    }

    /// Calls `each` with every record whose rev is above `after`, in rev
    /// order (then type and key), until it breaks. Returns how many it saw.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn for_each_after(
        &self,
        after: u64,
        mut each: impl FnMut(StoredRecord) -> ControlFlow<()>,
    ) -> Result<u64, ApiError> {
        let mut read = || -> rusqlite::Result<u64> {
            let mut statement = self.connection.prepare(
                "SELECT rev, type, key, body FROM record WHERE rev > ?1 AND rev <= ?2
                 ORDER BY rev, type, key",
            )?;
            let mut rows = statement.query(params![to_sql(after), to_sql(self.space.head)])?;
            let mut seen = 0;
            while let Some(row) = rows.next()? {
                seen += 1;
                let record = StoredRecord {
                    rev: from_sql(row.get(0)?),
                    kind: row.get(1)?,
                    key: row.get(2)?,
                    body: row.get(3)?,
                };
                if each(record).is_break() {
                    break;
                }
            }
            Ok(seen)
        };
        read().map_err(|error| ApiError::sqlite(&error))
    }
}
