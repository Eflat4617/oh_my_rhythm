//! The accounts file, `accounts.sqlite3` (PHASE8-PLAN §2.3): accounts, the
//! keyed MAC of each password's `auth`, the wrapped account keys and their
//! commitments, invitations, login locks, the index from device tokens to
//! accounts, and the secrets devices sealed with their account key.
//!
//! An account's records are in its own space file
//! (`accounts/<id>/space/sync.sqlite3`), which [`crate::Store`] keeps as it
//! keeps a one-space server's: a device of the account is a device of that
//! space, and protocol v1 reaches no other space with its token.
//!
//! Server push's registrations and outbox are in this file too
//! (`push/db.rs`).
//!
//! Never stored: a password, `auth`, `unlock`, an account key, an
//! invitation code or a device token. Every keyed MAC is made with the
//! pepper (`pepper.rs`), which is not in this file or its backups.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use rhythm_device_sync::PairingCode;
use rhythm_device_sync::account::{
    self, AuthKey, Ciphertext, Kdf, KeyCommit, SALT_BYTES, Salt, WrappedKey,
};
use rhythm_device_sync::wire::{ErrorCode, LoginParams, PasswordChange, SecretInfo};
use rusqlite::{Connection, OptionalExtension as _, Transaction, TransactionBehavior, params};

use super::pepper::Pepper;
use crate::error::ApiError;
use crate::files;
use crate::store::{self, Store, StoreError};
use crate::system::{self, Random};

/// The accounts file in the data directory.
pub const ACCOUNTS_FILE: &str = "accounts.sqlite3";
/// The folder of the accounts' spaces in the data directory.
pub const ACCOUNTS_DIR: &str = "accounts";
/// An account's space directory inside its folder.
pub const SPACE_DIR: &str = "space";
/// An account's core profile inside its folder.
pub const CORE_DIR: &str = "core";
/// The platform the index gives an account's core device (PHASE8-PLAN
/// §2.1): no login may claim it, and its token works only over the core's
/// link, never over HTTP.
pub const CORE_PLATFORM: &str = "core";

/// The accounts file's schema version (`PRAGMA user_version`).
pub const SCHEMA_VERSION: i64 = 1;

/// How long an invitation works.
pub const INVITE_TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;
/// The window wrong invitation codes are counted in.
pub const INVITE_FAILURE_WINDOW_MS: i64 = 10 * 60 * 1000;
/// Wrong codes within the window that lock every redemption until the
/// operator makes a new invitation.
pub const INVITE_MAX_FAILURES: i64 = 10;
/// The window failed logins of one name are counted in.
pub const LOGIN_FAILURE_WINDOW_MS: i64 = 15 * 60 * 1000;
/// Failed logins of one name within the window that lock it.
pub const LOGIN_MAX_FAILURES: i64 = 5;
/// The first lock of a name; each lock within a day of the last doubles it.
pub const LOGIN_LOCK_MS: i64 = 15 * 60 * 1000;
/// The longest lock.
pub const LOGIN_LOCK_MAX_MS: i64 = 24 * 60 * 60 * 1000;
/// Secrets one account may keep.
pub const MAX_SECRETS: i64 = 32;

const NAME_LABEL: &str = "rhythm-sync-server account name v1";
const AUTH_LABEL: &str = "rhythm-sync-server login auth v1";
const SALT_LABEL: &str = "rhythm-sync-server stand-in salt v1";
const INVITE_LABEL: &str = "rhythm-sync-server invitation code v1";

const SCHEMA: &str = "
CREATE TABLE server (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    created_at_ms INTEGER NOT NULL,
    -- Set after too many wrong invitation codes; a new invitation clears it.
    invites_locked_at_ms INTEGER
) STRICT;

CREATE TABLE account (
    id TEXT PRIMARY KEY,
    -- The login name (아이디), canonical: [a-z0-9._-]{3,32}.
    name TEXT NOT NULL UNIQUE,
    created_at_ms INTEGER NOT NULL,
    disabled_at_ms INTEGER,
    -- NULL until the first invitation is redeemed.
    salt BLOB CHECK (salt IS NULL OR length(salt) = 16),
    kdf TEXT,
    -- HMAC-SHA256 under the pepper of the password's auth.
    auth_mac BLOB CHECK (auth_mac IS NULL OR length(auth_mac) = 32),
    -- The account key sealed by a device with unlock; never opened here.
    wrapped_key BLOB,
    key_commit BLOB CHECK (key_commit IS NULL OR length(key_commit) = 32),
    -- The account key's generation: 0 before the first, then 1, 2, …
    key_version INTEGER NOT NULL CHECK (key_version >= 0),
    CHECK ((salt IS NULL) = (kdf IS NULL)
       AND (salt IS NULL) = (auth_mac IS NULL)
       AND (salt IS NULL) = (wrapped_key IS NULL)
       AND (salt IS NULL) = (key_commit IS NULL))
) STRICT;

-- At most one unused invitation per account: a new one replaces it.
CREATE TABLE invite (
    -- HMAC-SHA256 under the pepper of the code.
    code_mac BLOB PRIMARY KEY CHECK (length(code_mac) = 32),
    account_id TEXT NOT NULL REFERENCES account(id),
    reset INTEGER NOT NULL CHECK (reset IN (0, 1)),
    created_at_ms INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL,
    used_at_ms INTEGER
) STRICT;

CREATE TABLE invite_failure (
    id INTEGER PRIMARY KEY,
    at_ms INTEGER NOT NULL
) STRICT;

-- Failed logins by a keyed MAC of the name tried, an account's or not, so
-- that a name no account has locks as an account's does.
CREATE TABLE login_failure (
    id INTEGER PRIMARY KEY,
    name_mac BLOB NOT NULL CHECK (length(name_mac) = 32),
    at_ms INTEGER NOT NULL
) STRICT;

CREATE INDEX login_failure_by_name ON login_failure (name_mac, at_ms);

CREATE TABLE login_lock (
    name_mac BLOB PRIMARY KEY CHECK (length(name_mac) = 32),
    -- 0 for the first lock; the lock lasts 15 minutes doubled this often.
    level INTEGER NOT NULL CHECK (level >= 0),
    until_ms INTEGER NOT NULL
) STRICT;

-- Every device a login or an invitation made, by its token's hash: the
-- token finds the account, and the account's space the device.
CREATE TABLE account_device (
    token_hash BLOB PRIMARY KEY CHECK (length(token_hash) = 32),
    account_id TEXT NOT NULL REFERENCES account(id),
    device_id TEXT NOT NULL UNIQUE,
    platform TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    -- Set when the account's devices were dropped together (an invitation
    -- redeemed with a new key); the space revokes its own row too.
    revoked_at_ms INTEGER
) STRICT;

CREATE INDEX account_device_by_account ON account_device (account_id);

-- A device's secrets, sealed with the account key; only the account's core
-- opens them.
CREATE TABLE account_secret (
    account_id TEXT NOT NULL REFERENCES account(id),
    name TEXT NOT NULL,
    ciphertext BLOB NOT NULL,
    -- The account key's generation it was sealed under.
    key_version INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (account_id, name)
) STRICT;
";

/// The accounts whose devices asked the server to forget the key: no device
/// supplies it again until one sends it with `resume` (열쇠 보내기). Added by
/// `Accounts::open` to a file made before it; the file's `user_version`
/// stays 1, and a server without it reads the file as before.
const KEY_REFUSAL_SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS account_key_refusal (
    account_id TEXT PRIMARY KEY REFERENCES account(id),
    since_ms INTEGER NOT NULL
) STRICT;
";

/// Where an account stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountState {
    /// Made, no invitation redeemed yet.
    Invited,
    Active,
    /// Turned off by the operator: no login, no request.
    Disabled,
}

/// An account's password and key, set when an invitation is redeemed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credentials {
    pub salt: Salt,
    pub kdf: Kdf,
    pub wrapped_key: WrappedKey,
    pub key_commit: KeyCommit,
    pub key_version: u32,
}

/// An account row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub created_at_ms: i64,
    pub disabled_at_ms: Option<i64>,
    pub credentials: Option<Credentials>,
}

impl Account {
    #[must_use]
    pub fn state(&self) -> AccountState {
        if self.disabled_at_ms.is_some() {
            AccountState::Disabled
        } else if self.credentials.is_some() {
            AccountState::Active
        } else {
            AccountState::Invited
        }
    }
}

/// An invitation the operator hands to the account's owner.
#[derive(Clone, PartialEq, Eq)]
pub struct Invitation {
    pub code: PairingCode,
    pub expires_at_ms: i64,
    /// A reset: the password is set again (`account invite --reset`).
    pub reset: bool,
}

impl std::fmt::Debug for Invitation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Invitation")
            .field("expires_at_ms", &self.expires_at_ms)
            .field("reset", &self.reset)
            .finish_non_exhaustive()
    }
}

/// What a device sends to redeem an invitation, as read and checked.
#[derive(Debug)]
pub struct Redemption<'a> {
    pub name: &'a str,
    pub code: &'a PairingCode,
    pub salt: Salt,
    pub kdf: Kdf,
    pub auth: &'a AuthKey,
    pub wrapped_key: &'a WrappedKey,
    pub key_commit: KeyCommit,
}

/// What redeeming an invitation did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Redeemed {
    /// The account as it is now.
    pub account: Account,
    /// The account had a key and got another: its secrets are gone, and
    /// these devices were dropped (their space rows are still to revoke).
    pub key_changed: bool,
    pub dropped_devices: Vec<String>,
}

/// What a redemption's transaction did: the account's id, whether the key
/// changed and the devices it dropped.
type RedeemedRow = (String, bool, Vec<String>);

/// A device a login or an invitation made, as the index holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexedDevice {
    pub account: String,
    pub device: String,
    pub platform: String,
    pub created_at_ms: i64,
    pub revoked_at_ms: Option<i64>,
}

/// The accounts file. Every method blocks; the HTTP layer calls them from
/// blocking threads.
#[derive(Debug)]
pub struct Accounts {
    directory: PathBuf,
    pepper: Pepper,
    writer: Mutex<Connection>,
}

/// The profile directory of `account`'s core in the data directory
/// `directory`: a Rhythm profile the core process opens, never backed up
/// (the space holds what it syncs).
#[must_use]
pub fn core_dir(directory: &Path, account: &str) -> PathBuf {
    directory.join(ACCOUNTS_DIR).join(account).join(CORE_DIR)
}

/// The space directory of `account` in the data directory `directory`.
#[must_use]
pub fn space_dir(directory: &Path, account: &str) -> PathBuf {
    directory.join(ACCOUNTS_DIR).join(account).join(SPACE_DIR)
}

fn login_failed() -> ApiError {
    ApiError::new(ErrorCode::LoginFailed, "the login failed")
}

fn login_locked(ms: i64) -> ApiError {
    ApiError::new(
        ErrorCode::LoginLocked,
        "too many failed logins for this name; try again later",
    )
    .retry_after(ms)
}

fn invite_failed() -> ApiError {
    ApiError::new(
        ErrorCode::InviteFailed,
        "the invitation code is wrong, expired, used or not this account's",
    )
}

fn invite_locked() -> ApiError {
    ApiError::new(
        ErrorCode::InviteLocked,
        "too many wrong invitation codes; ask for a new invitation",
    )
}

fn no_such_account() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "no account has that name")
}

fn sqlite(error: &rusqlite::Error) -> ApiError {
    ApiError::sqlite(error)
}

fn random_failed() -> ApiError {
    tracing::error!(target: "rhythm_sync::accounts", "the random source failed");
    ApiError::internal()
}

const ACCOUNT_COLUMNS: &str = "id, name, created_at_ms, disabled_at_ms, salt, kdf, wrapped_key, key_commit, key_version, auth_mac";

/// An account row and its `auth` MAC.
fn read_account(row: &rusqlite::Row<'_>) -> rusqlite::Result<(Account, Option<[u8; 32]>)> {
    let salt: Option<Vec<u8>> = row.get(4)?;
    let kdf: Option<String> = row.get(5)?;
    let wrapped: Option<Vec<u8>> = row.get(6)?;
    let commit: Option<Vec<u8>> = row.get(7)?;
    let key_version: i64 = row.get(8)?;
    let mac: Option<Vec<u8>> = row.get(9)?;
    let broken = |column: usize| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Blob,
            "an account's credentials do not read back".into(),
        )
    };
    let credentials = match (salt, kdf, wrapped, commit) {
        (Some(salt), Some(kdf), Some(wrapped), Some(commit)) => Some(Credentials {
            salt: Salt::from_bytes(salt.try_into().map_err(|_| broken(4))?),
            kdf: serde_json::from_str(&kdf).map_err(|_| broken(5))?,
            wrapped_key: WrappedKey::new(wrapped).map_err(|_| broken(6))?,
            key_commit: KeyCommit::from_bytes(commit.try_into().map_err(|_| broken(7))?),
            key_version: u32::try_from(key_version).unwrap_or(u32::MAX),
        }),
        _ => None,
    };
    let mac = mac.map(|mac| mac.try_into().unwrap_or([0; 32]));
    Ok((
        Account {
            id: row.get(0)?,
            name: row.get(1)?,
            created_at_ms: row.get(2)?,
            disabled_at_ms: row.get(3)?,
            credentials,
        },
        mac,
    ))
}

fn account_where(
    connection: &Connection,
    condition: &str,
    value: &str,
) -> rusqlite::Result<Option<(Account, Option<[u8; 32]>)>> {
    connection
        .query_row(
            &format!("SELECT {ACCOUNT_COLUMNS} FROM account WHERE {condition}"),
            params![value],
            read_account,
        )
        .optional()
}

/// The lock on `name_mac` now, as the refusal to answer.
fn locked(
    connection: &Connection,
    name_mac: &[u8; 32],
    now_ms: i64,
) -> rusqlite::Result<Option<ApiError>> {
    let until: Option<i64> = connection
        .query_row(
            "SELECT until_ms FROM login_lock WHERE name_mac = ?1",
            params![name_mac.as_slice()],
            |row| row.get(0),
        )
        .optional()?;
    Ok(until
        .filter(|until| *until > now_ms)
        .map(|until| login_locked(until - now_ms)))
}

/// Counts a failed login of `name_mac` and locks it at the fifth within
/// the window: the refusal to answer.
fn fail_login(
    transaction: &Transaction<'_>,
    name_mac: &[u8; 32],
    now_ms: i64,
) -> rusqlite::Result<ApiError> {
    transaction.execute(
        "INSERT INTO login_failure (name_mac, at_ms) VALUES (?1, ?2)",
        params![name_mac.as_slice(), now_ms],
    )?;
    transaction.execute(
        "DELETE FROM login_failure WHERE at_ms <= ?1",
        params![now_ms - LOGIN_FAILURE_WINDOW_MS],
    )?;
    // A lock a day past its end no longer raises the next one.
    transaction.execute(
        "DELETE FROM login_lock WHERE until_ms <= ?1",
        params![now_ms - LOGIN_LOCK_MAX_MS],
    )?;
    let failures: i64 = transaction.query_row(
        "SELECT count(*) FROM login_failure WHERE name_mac = ?1",
        params![name_mac.as_slice()],
        |row| row.get(0),
    )?;
    if failures < LOGIN_MAX_FAILURES {
        return Ok(login_failed());
    }
    let previous: Option<i64> = transaction
        .query_row(
            "SELECT level FROM login_lock WHERE name_mac = ?1",
            params![name_mac.as_slice()],
            |row| row.get(0),
        )
        .optional()?;
    let level = previous.map_or(0, |level| level.saturating_add(1)).min(16);
    let duration = LOGIN_LOCK_MS
        .saturating_mul(1_i64 << level)
        .min(LOGIN_LOCK_MAX_MS);
    transaction.execute(
        "INSERT INTO login_lock (name_mac, level, until_ms) VALUES (?1, ?2, ?3)
         ON CONFLICT (name_mac) DO UPDATE SET level = excluded.level, until_ms = excluded.until_ms",
        params![name_mac.as_slice(), level, now_ms.saturating_add(duration)],
    )?;
    transaction.execute(
        "DELETE FROM login_failure WHERE name_mac = ?1",
        params![name_mac.as_slice()],
    )?;
    Ok(login_locked(duration))
}

/// A login that succeeded clears the name's failures and lock.
fn clear_login(transaction: &Transaction<'_>, name_mac: &[u8; 32]) -> rusqlite::Result<()> {
    transaction.execute(
        "DELETE FROM login_failure WHERE name_mac = ?1",
        params![name_mac.as_slice()],
    )?;
    transaction.execute(
        "DELETE FROM login_lock WHERE name_mac = ?1",
        params![name_mac.as_slice()],
    )?;
    Ok(())
}

/// Counts a wrong invitation code and locks redemptions at the tenth within
/// the window: the refusal to answer.
fn fail_invite(transaction: &Transaction<'_>, now_ms: i64) -> rusqlite::Result<ApiError> {
    transaction.execute(
        "INSERT INTO invite_failure (at_ms) VALUES (?1)",
        params![now_ms],
    )?;
    transaction.execute(
        "DELETE FROM invite_failure WHERE at_ms <= ?1",
        params![now_ms - INVITE_FAILURE_WINDOW_MS],
    )?;
    let failures: i64 =
        transaction.query_row("SELECT count(*) FROM invite_failure", [], |row| row.get(0))?;
    if failures >= INVITE_MAX_FAILURES {
        transaction.execute(
            "UPDATE server SET invites_locked_at_ms = ?1",
            params![now_ms],
        )?;
        return Ok(invite_locked());
    }
    Ok(invite_failed())
}

fn kdf_text(kdf: &Kdf) -> String {
    serde_json::to_string(kdf).unwrap_or_default()
}

impl Accounts {
    /// Creates the accounts file in `directory` (made if missing,
    /// owner-only where the platform has modes) and the folder of spaces.
    ///
    /// # Errors
    ///
    /// [`StoreError::Exists`] when the file is there already; file and
    /// database failures. A file this call made is removed again when it
    /// fails.
    pub fn create(directory: &Path, now_ms: i64) -> Result<(), StoreError> {
        files::create_private_dir(directory)?;
        let path = directory.join(ACCOUNTS_FILE);
        match files::owner_only(std::fs::OpenOptions::new().write(true).create_new(true))
            .open(&path)
        {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(StoreError::Exists(path));
            }
            Err(error) => return Err(error.into()),
        }
        let made = (|| -> Result<(), StoreError> {
            files::create_private_dir(&directory.join(ACCOUNTS_DIR))?;
            let mut connection = store::connect(&path)?;
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            transaction.execute_batch(SCHEMA)?;
            transaction.execute(
                "INSERT INTO server (singleton, created_at_ms) VALUES (1, ?1)",
                params![now_ms],
            )?;
            transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            transaction.commit()?;
            Ok(())
        })();
        if made.is_err() {
            for suffix in ["", "-wal", "-shm", "-journal"] {
                let mut name = path.clone().into_os_string();
                name.push(suffix);
                let _ = std::fs::remove_file(PathBuf::from(name));
            }
        }
        made
    }

    /// Opens the accounts file in `directory` with the server's pepper.
    ///
    /// # Errors
    ///
    /// [`StoreError::Missing`] without a file, [`StoreError::NewerSchema`]
    /// for a newer server's, [`StoreError::NotASpace`] for another file.
    pub fn open(directory: &Path, pepper: Pepper) -> Result<Self, StoreError> {
        let path = directory.join(ACCOUNTS_FILE);
        if !path.is_file() {
            return Err(StoreError::Missing(path));
        }
        let connection = store::connect(&path)?;
        let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(StoreError::NewerSchema(version));
        }
        if version < 1 {
            return Err(StoreError::NotASpace);
        }
        // Server push's tables (`push/db.rs`), in a file made before them too.
        crate::push::db::ensure_schema(&connection)?;
        // The accounts that take no key (서버에서 열쇠 지우기), likewise.
        connection.execute_batch(KEY_REFUSAL_SCHEMA)?;
        Ok(Self {
            directory: directory.to_owned(),
            pepper,
            writer: Mutex::new(connection),
        })
    }

    /// The data directory.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The file's one connection; push's tables (`push/db.rs`) go through it
    /// too.
    pub(crate) fn writer(&self) -> MutexGuard<'_, Connection> {
        self.writer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn name_mac(&self, name: &str) -> [u8; 32] {
        self.pepper.mac(NAME_LABEL, name.as_bytes())
    }

    fn auth_mac(&self, auth: &AuthKey) -> [u8; 32] {
        self.pepper.mac(AUTH_LABEL, auth.bytes())
    }

    fn code_mac(&self, code: &PairingCode) -> [u8; 32] {
        self.pepper.mac(INVITE_LABEL, code.as_str().as_bytes())
    }

    /// Makes an account and its first invitation: an empty space of its own
    /// (`accounts/<id>/space`), no password, no key, no device.
    ///
    /// # Errors
    ///
    /// 400 for a name that is not an account name or is taken; `internal`
    /// on a file, database or random failure (nothing is left behind).
    pub fn add(
        &self,
        name: &str,
        now_ms: i64,
        random: &dyn Random,
    ) -> Result<(Account, Invitation), ApiError> {
        let name =
            account::account_name(name).map_err(|error| ApiError::invalid(error.to_string()))?;
        if self.find(&name)?.is_some() {
            return Err(ApiError::invalid("an account of that name exists"));
        }
        let id = system::uuid_v7(now_ms, random).map_err(|_| random_failed())?;
        let code = new_code(random)?;
        let space = space_dir(&self.directory, &id);
        Store::create(&space, now_ms, random).map_err(|error| {
            tracing::error!(target: "rhythm_sync::accounts", reason = %error, "cannot make an account's space");
            ApiError::internal()
        })?;
        let mut connection = self.writer();
        let added = (|| -> rusqlite::Result<()> {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            transaction.execute(
                "INSERT INTO account (id, name, created_at_ms, key_version) VALUES (?1, ?2, ?3, 0)",
                params![id, name, now_ms],
            )?;
            self.write_invite(&transaction, &id, &code, false, now_ms)?;
            transaction.commit()
        })();
        drop(connection);
        if let Err(error) = added {
            let _ = std::fs::remove_dir_all(self.directory.join(ACCOUNTS_DIR).join(&id));
            return Err(
                if matches!(
                    error.sqlite_error_code(),
                    Some(rusqlite::ErrorCode::ConstraintViolation)
                ) {
                    ApiError::invalid("an account of that name exists")
                } else {
                    sqlite(&error)
                },
            );
        }
        let account = self.account(&id)?;
        Ok((
            account,
            Invitation {
                code,
                expires_at_ms: now_ms.saturating_add(INVITE_TTL_MS),
                reset: false,
            },
        ))
    }

    /// Replaces the account's unused invitation, clears wrong codes and
    /// lifts a lock on redemptions (as a new pairing code does).
    fn write_invite(
        &self,
        transaction: &Transaction<'_>,
        account: &str,
        code: &PairingCode,
        reset: bool,
        now_ms: i64,
    ) -> rusqlite::Result<()> {
        transaction.execute(
            "DELETE FROM invite WHERE account_id = ?1 AND used_at_ms IS NULL",
            params![account],
        )?;
        transaction.execute(
            "DELETE FROM invite WHERE expires_at_ms <= ?1",
            params![now_ms - INVITE_TTL_MS],
        )?;
        transaction.execute(
            "INSERT INTO invite (code_mac, account_id, reset, created_at_ms, expires_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                self.code_mac(code).as_slice(),
                account,
                i64::from(reset),
                now_ms,
                now_ms.saturating_add(INVITE_TTL_MS)
            ],
        )?;
        transaction.execute("DELETE FROM invite_failure", [])?;
        transaction.execute("UPDATE server SET invites_locked_at_ms = NULL", [])?;
        Ok(())
    }

    /// A new invitation for the account `name`. One that has a password
    /// needs `reset`: its owner then sets a new password (keeping the key
    /// from a logged-in device, or with a new key, which drops the secrets
    /// and the other devices).
    ///
    /// # Errors
    ///
    /// 404 for no such account; 400 for an account turned off, or one with a
    /// password without `reset`.
    pub fn invite(
        &self,
        name: &str,
        reset: bool,
        now_ms: i64,
        random: &dyn Random,
    ) -> Result<Invitation, ApiError> {
        let account = self.find(name)?.ok_or_else(no_such_account)?;
        match account.state() {
            AccountState::Disabled => {
                return Err(ApiError::invalid(
                    "the account is turned off; enable it first",
                ));
            }
            AccountState::Active if !reset => {
                return Err(ApiError::invalid(
                    "the account has a password; a new invitation for it is a reset (--reset)",
                ));
            }
            _ => {}
        }
        let code = new_code(random)?;
        let mut connection = self.writer();
        (|| -> rusqlite::Result<()> {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            self.write_invite(&transaction, &account.id, &code, reset, now_ms)?;
            transaction.commit()
        })()
        .map_err(|error| sqlite(&error))?;
        Ok(Invitation {
            code,
            expires_at_ms: now_ms.saturating_add(INVITE_TTL_MS),
            reset,
        })
    }

    /// Turns the account `name` off (no login, no request; the server drops
    /// its key) or on again.
    ///
    /// # Errors
    ///
    /// 404 for no such account.
    pub fn set_disabled(
        &self,
        name: &str,
        disabled: bool,
        now_ms: i64,
    ) -> Result<Account, ApiError> {
        let account = self.find(name)?.ok_or_else(no_such_account)?;
        let connection = self.writer();
        connection
            .execute(
                "UPDATE account SET disabled_at_ms = CASE WHEN ?2 THEN coalesce(disabled_at_ms, ?3) END WHERE id = ?1",
                params![account.id, disabled, now_ms],
            )
            .map_err(|error| sqlite(&error))?;
        drop(connection);
        self.account(&account.id)
    }

    /// Every account, by name.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn list(&self) -> Result<Vec<Account>, ApiError> {
        let connection = self.writer();
        (|| -> rusqlite::Result<Vec<Account>> {
            let mut statement = connection.prepare(&format!(
                "SELECT {ACCOUNT_COLUMNS} FROM account ORDER BY name"
            ))?;
            statement
                .query_map([], |row| read_account(row).map(|(account, _)| account))?
                .collect()
        })()
        .map_err(|error| sqlite(&error))
    }

    /// The account named `name` (read as an account name), if any.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure; `None` for a name that is not an
    /// account name.
    pub fn find(&self, name: &str) -> Result<Option<Account>, ApiError> {
        let Ok(name) = account::account_name(name) else {
            return Ok(None);
        };
        let connection = self.writer();
        account_where(&connection, "name = ?1", &name)
            .map(|found| found.map(|(account, _)| account))
            .map_err(|error| sqlite(&error))
    }

    /// The account with id `id`.
    ///
    /// # Errors
    ///
    /// 404 for no such account.
    pub fn account(&self, id: &str) -> Result<Account, ApiError> {
        let connection = self.writer();
        account_where(&connection, "id = ?1", id)
            .map_err(|error| sqlite(&error))?
            .map(|(account, _)| account)
            .ok_or_else(|| ApiError::new(ErrorCode::NotFound, "no such account"))
    }

    /// The salt and parameters to log in to `name` with. A name no account
    /// has, or one whose invitation is not redeemed yet, gets a stand-in
    /// salt made from the name under the pepper: the same every time, and
    /// the same shape as a real one.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn params(&self, name: &str) -> Result<LoginParams, ApiError> {
        let stand_in = self.pepper.mac(SALT_LABEL, name.as_bytes());
        let mut salt = [0_u8; SALT_BYTES];
        salt.copy_from_slice(&stand_in[..SALT_BYTES]);
        let found = {
            let connection = self.writer();
            account_where(&connection, "name = ?1", name).map_err(|error| sqlite(&error))?
        };
        Ok(match found.and_then(|(account, _)| account.credentials) {
            Some(credentials) => LoginParams {
                salt: credentials.salt,
                kdf: credentials.kdf,
            },
            None => LoginParams {
                salt: Salt::from_bytes(salt),
                kdf: Kdf::CURRENT,
            },
        })
    }

    /// Checks a login: the account `name` exists, is on, and `auth` is its
    /// password's. Every refusal is the same 401 `login_failed`, made with
    /// the same work, and counts against the name, whether or not an
    /// account has it; the fifth within 15 minutes locks the name (429
    /// `login_locked`, 15 minutes, doubled for each lock within a day of
    /// the last, at most a day). A success clears the name's count.
    ///
    /// # Errors
    ///
    /// 401 `login_failed`, 429 `login_locked`, `internal`.
    pub fn login(&self, name: &str, auth: &AuthKey, now_ms: i64) -> Result<Account, ApiError> {
        let name_mac = self.name_mac(name);
        let presented = self.auth_mac(auth);
        let mut connection = self.writer();
        (|| -> rusqlite::Result<Result<Account, ApiError>> {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if let Some(refused) = locked(&transaction, &name_mac, now_ms)? {
                return Ok(Err(refused));
            }
            let found = account_where(&transaction, "name = ?1", name)?;
            // Compared whatever was found, so a name no account has costs
            // the same.
            let stored = found.as_ref().and_then(|(_, mac)| *mac).unwrap_or([0; 32]);
            let same = system::same_hash(&presented, &stored);
            match found {
                Some((account, Some(_))) if same && account.disabled_at_ms.is_none() => {
                    clear_login(&transaction, &name_mac)?;
                    transaction.commit()?;
                    Ok(Ok(account))
                }
                _ => {
                    let refused = fail_login(&transaction, &name_mac, now_ms)?;
                    transaction.commit()?;
                    Ok(Err(refused))
                }
            }
        })()
        .map_err(|error| sqlite(&error))?
    }

    /// Redeems an invitation (`POST /v1/invites/redeem`): sets the
    /// account's password and key. With a key other than the account's
    /// (a reset from a device without the key), the account's secrets go,
    /// its devices are dropped and the key's generation goes up. Clears the
    /// name's failed logins.
    ///
    /// # Errors
    ///
    /// 401 `invite_failed` for a code that is wrong, expired, used, for
    /// another account or one turned off; 429 `invite_locked` while
    /// redemptions are locked or when this wrong code locks them.
    pub fn redeem(&self, redemption: &Redemption<'_>, now_ms: i64) -> Result<Redeemed, ApiError> {
        let code_mac = self.code_mac(redemption.code);
        let auth_mac = self.auth_mac(redemption.auth);
        let name_mac = self.name_mac(redemption.name);
        let mut connection = self.writer();
        let redeemed = (|| -> rusqlite::Result<Result<RedeemedRow, ApiError>> {
            let transaction =
                connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let locked: Option<i64> =
                transaction.query_row("SELECT invites_locked_at_ms FROM server", [], |row| {
                    row.get(0)
                })?;
            if locked.is_some() {
                return Ok(Err(invite_locked()));
            }
            let invite: Option<String> = transaction
                .query_row(
                    "SELECT account_id FROM invite
                     WHERE code_mac = ?1 AND used_at_ms IS NULL AND expires_at_ms > ?2",
                    params![code_mac.as_slice(), now_ms],
                    |row| row.get(0),
                )
                .optional()?;
            let account = match &invite {
                Some(id) => account_where(&transaction, "id = ?1", id)?.map(|(account, _)| account),
                None => None,
            };
            let Some(account) = account.filter(|account| {
                account.name == redemption.name && account.disabled_at_ms.is_none()
            }) else {
                let refused = fail_invite(&transaction, now_ms)?;
                transaction.commit()?;
                return Ok(Err(refused));
            };
            transaction.execute(
                "UPDATE invite SET used_at_ms = ?2 WHERE code_mac = ?1",
                params![code_mac.as_slice(), now_ms],
            )?;
            let (key_changed, key_version) = match &account.credentials {
                None => (false, 1),
                Some(old) if old.key_commit == redemption.key_commit => (false, old.key_version),
                Some(old) => (true, old.key_version.saturating_add(1)),
            };
            transaction.execute(
                "UPDATE account SET salt = ?2, kdf = ?3, auth_mac = ?4, wrapped_key = ?5,
                     key_commit = ?6, key_version = ?7
                 WHERE id = ?1",
                params![
                    account.id,
                    redemption.salt.bytes().as_slice(),
                    kdf_text(&redemption.kdf),
                    auth_mac.as_slice(),
                    redemption.wrapped_key.bytes(),
                    redemption.key_commit.bytes().as_slice(),
                    key_version
                ],
            )?;
            let mut dropped = Vec::new();
            if key_changed {
                transaction.execute(
                    "DELETE FROM account_secret WHERE account_id = ?1",
                    params![account.id],
                )?;
                // A new key starts anew: the device that made it supplies it.
                transaction.execute(
                    "DELETE FROM account_key_refusal WHERE account_id = ?1",
                    params![account.id],
                )?;
                // The account's core is the server's own device, not one of
                // the person's: it stays, and forgets the old key.
                let mut statement = transaction.prepare(
                    "SELECT device_id FROM account_device
                     WHERE account_id = ?1 AND revoked_at_ms IS NULL AND platform != ?2",
                )?;
                dropped = statement
                    .query_map(params![account.id, CORE_PLATFORM], |row| row.get(0))?
                    .collect::<rusqlite::Result<Vec<String>>>()?;
                drop(statement);
                transaction.execute(
                    "UPDATE account_device SET revoked_at_ms = ?2
                     WHERE account_id = ?1 AND revoked_at_ms IS NULL AND platform != ?3",
                    params![account.id, now_ms, CORE_PLATFORM],
                )?;
            }
            clear_login(&transaction, &name_mac)?;
            transaction.commit()?;
            Ok(Ok((account.id, key_changed, dropped)))
        })()
        .map_err(|error| sqlite(&error))??;
        drop(connection);
        let (id, key_changed, dropped_devices) = redeemed;
        Ok(Redeemed {
            account: self.account(&id)?,
            key_changed,
            dropped_devices,
        })
    }

    /// Changes the password of `account` from a logged-in device: the
    /// change's `auth` must be the password's now (a wrong one counts as a failed
    /// login of the account's name, and a lock refuses as a login's does).
    /// The key stays.
    ///
    /// # Errors
    ///
    /// 401 `login_failed`, 429 `login_locked`, 404 for no such account.
    pub fn change_password(
        &self,
        account: &str,
        change: &PasswordChange,
        now_ms: i64,
    ) -> Result<(), ApiError> {
        let presented = self.auth_mac(&change.auth);
        let new_mac = self.auth_mac(&change.new_auth);
        let mut connection = self.writer();
        (|| -> rusqlite::Result<Result<(), ApiError>> {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let Some((found, stored)) = account_where(&transaction, "id = ?1", account)? else {
                return Ok(Err(ApiError::new(ErrorCode::NotFound, "no such account")));
            };
            let name_mac = self.name_mac(&found.name);
            if let Some(refused) = locked(&transaction, &name_mac, now_ms)? {
                return Ok(Err(refused));
            }
            if !stored.is_some_and(|stored| system::same_hash(&presented, &stored)) {
                let refused = fail_login(&transaction, &name_mac, now_ms)?;
                transaction.commit()?;
                return Ok(Err(refused));
            }
            transaction.execute(
                "UPDATE account SET salt = ?2, kdf = ?3, auth_mac = ?4, wrapped_key = ?5 WHERE id = ?1",
                params![
                    account,
                    change.salt.bytes().as_slice(),
                    kdf_text(&change.kdf),
                    new_mac.as_slice(),
                    change.wrapped_key.bytes()
                ],
            )?;
            clear_login(&transaction, &name_mac)?;
            transaction.commit()?;
            Ok(Ok(()))
        })()
        .map_err(|error| sqlite(&error))?
    }

    /// Notes a device a login or an invitation made for `account`, by its
    /// token's hash.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn index_device(
        &self,
        account: &str,
        device: &str,
        token: &str,
        platform: &str,
        now_ms: i64,
    ) -> Result<(), ApiError> {
        let connection = self.writer();
        connection
            .execute(
                "INSERT INTO account_device (token_hash, account_id, device_id, platform, created_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![store::token_hash(token).as_slice(), account, device, platform, now_ms],
            )
            .map_err(|error| sqlite(&error))?;
        Ok(())
    }

    /// Drops one device from the index (it is then refused as revoked).
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn drop_device(&self, device: &str, now_ms: i64) -> Result<(), ApiError> {
        let connection = self.writer();
        connection
            .execute(
                "UPDATE account_device SET revoked_at_ms = coalesce(revoked_at_ms, ?2) WHERE device_id = ?1",
                params![device, now_ms],
            )
            .map_err(|error| sqlite(&error))?;
        Ok(())
    }

    /// The account and device a token belongs to, as the index has them.
    /// The account may be turned off: the caller refuses it then.
    ///
    /// # Errors
    ///
    /// 401 `unauthorized` for a token the index lacks, 401 `revoked` for a
    /// device dropped there.
    pub fn device_of(&self, token: &str) -> Result<(Account, String), ApiError> {
        let unauthorized = || ApiError::new(ErrorCode::Unauthorized, "unknown device token");
        if !system::is_token(token) {
            return Err(unauthorized());
        }
        let hash = store::token_hash(token);
        let connection = self.writer();
        let found: Option<(String, String, Option<i64>)> = connection
            .query_row(
                "SELECT account_id, device_id, revoked_at_ms FROM account_device
                 WHERE token_hash = ?1 AND platform != ?2",
                params![hash.as_slice(), CORE_PLATFORM],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(|error| sqlite(&error))?;
        // A core's token is for its link only: over HTTP it is unknown.
        let (account, device, revoked) = found.ok_or_else(unauthorized)?;
        if revoked.is_some() {
            return Err(ApiError::new(ErrorCode::Revoked, "this device was revoked"));
        }
        let (account, _) = account_where(&connection, "id = ?1", &account)
            .map_err(|error| sqlite(&error))?
            .ok_or_else(unauthorized)?;
        Ok((account, device))
    }

    /// The devices the index holds for `account`, oldest first.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn devices_of(&self, account: &str) -> Result<Vec<IndexedDevice>, ApiError> {
        let connection = self.writer();
        (|| -> rusqlite::Result<Vec<IndexedDevice>> {
            let mut statement = connection.prepare(
                "SELECT account_id, device_id, platform, created_at_ms, revoked_at_ms
                 FROM account_device WHERE account_id = ?1 ORDER BY created_at_ms, device_id",
            )?;
            statement
                .query_map(params![account], |row| {
                    Ok(IndexedDevice {
                        account: row.get(0)?,
                        device: row.get(1)?,
                        platform: row.get(2)?,
                        created_at_ms: row.get(3)?,
                        revoked_at_ms: row.get(4)?,
                    })
                })?
                .collect()
        })()
        .map_err(|error| sqlite(&error))
    }

    /// The device id of `account`'s core, the newest the index holds that
    /// was not revoked.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn core_device(&self, account: &str) -> Result<Option<String>, ApiError> {
        self.writer()
            .query_row(
                "SELECT device_id FROM account_device
                 WHERE account_id = ?1 AND platform = ?2 AND revoked_at_ms IS NULL
                 ORDER BY created_at_ms DESC, device_id DESC LIMIT 1",
                params![account, CORE_PLATFORM],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| sqlite(&error))
    }

    /// Points the index at a device's new token (`Store::renew_token`).
    ///
    /// # Errors
    ///
    /// `internal` on a database failure or for a device the index lacks.
    pub fn retoken_device(&self, device: &str, token: &str) -> Result<(), ApiError> {
        let changed = self
            .writer()
            .execute(
                "UPDATE account_device SET token_hash = ?2 WHERE device_id = ?1",
                params![device, store::token_hash(token).as_slice()],
            )
            .map_err(|error| sqlite(&error))?;
        if changed == 0 {
            return Err(ApiError::internal());
        }
        Ok(())
    }

    /// Keeps a sealed secret for `account` under `name`, replacing one of
    /// that name, with the account key's generation now.
    ///
    /// # Errors
    ///
    /// 400 past [`MAX_SECRETS`] secrets; `internal`.
    pub fn put_secret(
        &self,
        account: &str,
        name: &str,
        ciphertext: &Ciphertext,
        now_ms: i64,
    ) -> Result<SecretInfo, ApiError> {
        let mut connection = self.writer();
        (|| -> rusqlite::Result<Result<SecretInfo, ApiError>> {
            let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let others: i64 = transaction.query_row(
                "SELECT count(*) FROM account_secret WHERE account_id = ?1 AND name != ?2",
                params![account, name],
                |row| row.get(0),
            )?;
            if others >= MAX_SECRETS {
                return Ok(Err(ApiError::invalid(format!(
                    "an account keeps at most {MAX_SECRETS} secrets"
                ))));
            }
            transaction.execute(
                "INSERT INTO account_secret (account_id, name, ciphertext, key_version, updated_at_ms)
                 SELECT id, ?2, ?3, key_version, ?4 FROM account WHERE id = ?1
                 ON CONFLICT (account_id, name) DO UPDATE SET
                     ciphertext = excluded.ciphertext,
                     key_version = excluded.key_version,
                     updated_at_ms = excluded.updated_at_ms",
                params![account, name, ciphertext.bytes(), now_ms],
            )?;
            transaction.commit()?;
            Ok(Ok(SecretInfo {
                name: name.to_owned(),
                updated_at_ms: now_ms,
            }))
        })()
        .map_err(|error| sqlite(&error))?
    }

    /// The secrets `account` keeps, by name, without their ciphertexts.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn secrets(&self, account: &str) -> Result<Vec<SecretInfo>, ApiError> {
        let connection = self.writer();
        (|| -> rusqlite::Result<Vec<SecretInfo>> {
            let mut statement = connection.prepare(
                "SELECT name, updated_at_ms FROM account_secret WHERE account_id = ?1 ORDER BY name",
            )?;
            statement
                .query_map(params![account], |row| {
                    Ok(SecretInfo {
                        name: row.get(0)?,
                        updated_at_ms: row.get(1)?,
                    })
                })?
                .collect()
        })()
        .map_err(|error| sqlite(&error))
    }

    /// A secret's ciphertext and the key generation it was sealed under,
    /// for the account's core (K3); devices never read it back.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn secret(&self, account: &str, name: &str) -> Result<Option<(Ciphertext, u32)>, ApiError> {
        let connection = self.writer();
        let found: Option<(Vec<u8>, i64)> = connection
            .query_row(
                "SELECT ciphertext, key_version FROM account_secret WHERE account_id = ?1 AND name = ?2",
                params![account, name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|error| sqlite(&error))?;
        found
            .map(|(bytes, version)| {
                Ciphertext::new(bytes)
                    .map(|ciphertext| (ciphertext, u32::try_from(version).unwrap_or(u32::MAX)))
                    .map_err(|_| ApiError::internal())
            })
            .transpose()
    }

    /// Every secret `account` keeps with its ciphertext and key generation,
    /// by name: what its core is sent when it starts.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn sealed_secrets(
        &self,
        account: &str,
    ) -> Result<Vec<(String, Ciphertext, u32)>, ApiError> {
        let names: Vec<String> = self
            .secrets(account)?
            .into_iter()
            .map(|info| info.name)
            .collect();
        let mut sealed = Vec::with_capacity(names.len());
        for name in names {
            if let Some((ciphertext, version)) = self.secret(account, &name)? {
                sealed.push((name, ciphertext, version));
            }
        }
        Ok(sealed)
    }

    /// Remembers that `account`'s devices asked the server to forget its
    /// key: supplies without `resume` are refused until [`Accounts::allow_key`].
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn refuse_key(&self, account: &str, now_ms: i64) -> Result<(), ApiError> {
        self.writer()
            .execute(
                "INSERT INTO account_key_refusal (account_id, since_ms) VALUES (?1, ?2)
                 ON CONFLICT (account_id) DO NOTHING",
                params![account, now_ms],
            )
            .map(|_| ())
            .map_err(|error| sqlite(&error))
    }

    /// Whether `account` takes no key now ([`Accounts::refuse_key`]).
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn key_refused(&self, account: &str) -> Result<bool, ApiError> {
        self.writer()
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM account_key_refusal WHERE account_id = ?1)",
                params![account],
                |row| row.get(0),
            )
            .map_err(|error| sqlite(&error))
    }

    /// `account` takes keys again: a device sent it with `resume`.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn allow_key(&self, account: &str) -> Result<(), ApiError> {
        self.writer()
            .execute(
                "DELETE FROM account_key_refusal WHERE account_id = ?1",
                params![account],
            )
            .map(|_| ())
            .map_err(|error| sqlite(&error))
    }

    /// Removes the secret `name` of `account`; whether there was one.
    ///
    /// # Errors
    ///
    /// `internal` on a database failure.
    pub fn delete_secret(&self, account: &str, name: &str) -> Result<bool, ApiError> {
        let connection = self.writer();
        connection
            .execute(
                "DELETE FROM account_secret WHERE account_id = ?1 AND name = ?2",
                params![account, name],
            )
            .map(|deleted| deleted > 0)
            .map_err(|error| sqlite(&error))
    }
}

/// A new invitation code: 50 random bits, as a pairing code's.
fn new_code(random: &dyn Random) -> Result<PairingCode, ApiError> {
    let mut bits = [0_u8; 8];
    random.fill(&mut bits).map_err(|_| random_failed())?;
    Ok(PairingCode::from_bits(u64::from_be_bytes(bits)))
}
