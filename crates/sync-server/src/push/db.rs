//! Server push's tables in the accounts file (`accounts.sqlite3`): each
//! phone's registration and the pushes waiting or done. `Accounts::open`
//! adds them to a file made before them (the file's `user_version` stays 1:
//! a server without push reads the file as before and ignores them).
//!
//! A registration holds the provider's token and the phone's push key, which
//! seal its payloads; a push holds its payload only sealed, and only until it
//! is sent or dropped. A dedupe key is kept as a hash. No table holds a
//! notification's words.

use std::fmt;

use rhythm_device_sync::push::PushKey;
use rhythm_device_sync::wire::{PushKind, PushRegistration, QuietHours};
use rusqlite::{Connection, OptionalExtension as _, Transaction, params};

use super::rules::DONE_KEPT_MS;

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS push_registration (
    -- The device of the account's space that registered (one each).
    device_id TEXT PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES account(id),
    provider TEXT NOT NULL,
    -- The provider's token for the phone; one registration holds a token.
    token TEXT NOT NULL,
    -- The phone's push key: every payload to it is sealed with it.
    push_key BLOB NOT NULL CHECK (length(push_key) = 32),
    -- A JSON array of the categories the phone wants.
    categories TEXT NOT NULL,
    sensitivity TEXT NOT NULL,
    quiet_start_minute INTEGER CHECK (quiet_start_minute BETWEEN 0 AND 1439),
    quiet_end_minute INTEGER CHECK (quiet_end_minute BETWEEN 0 AND 1439),
    time_zone TEXT,
    registered_at_ms INTEGER NOT NULL,
    CHECK ((quiet_start_minute IS NULL) = (quiet_end_minute IS NULL)
       AND (quiet_start_minute IS NULL) = (time_zone IS NULL)),
    UNIQUE (provider, token)
) STRICT;

CREATE INDEX IF NOT EXISTS push_registration_by_account ON push_registration (account_id);

CREATE TABLE IF NOT EXISTS push_message (
    id INTEGER PRIMARY KEY,
    device_id TEXT NOT NULL,
    account_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('notify', 'sync', 'key')),
    -- A hash of the asker's dedupe key.
    dedupe BLOB CHECK (dedupe IS NULL OR length(dedupe) = 32),
    -- The sealed payload while it waits; gone once sent or dropped.
    sealed BLOB,
    state TEXT NOT NULL CHECK (state IN ('queued', 'sent', 'dropped')),
    created_at_ms INTEGER NOT NULL,
    -- When it may be tried next: now, after quiet hours, the rate limit or
    -- the provider's backoff.
    due_at_ms INTEGER NOT NULL,
    expires_at_ms INTEGER NOT NULL,
    attempts INTEGER NOT NULL CHECK (attempts >= 0),
    done_at_ms INTEGER,
    CHECK ((state = 'queued') = (sealed IS NOT NULL)),
    CHECK ((state = 'queued') = (done_at_ms IS NULL))
) STRICT;

CREATE INDEX IF NOT EXISTS push_message_due ON push_message (state, due_at_ms);
CREATE INDEX IF NOT EXISTS push_message_by_device ON push_message (device_id, state);
";

/// Adds push's tables to the accounts file when it lacks them.
///
/// # Errors
///
/// A database failure.
pub(crate) fn ensure_schema(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(SCHEMA)
}

/// A phone's registration, as kept.
#[derive(Clone, PartialEq, Eq)]
pub struct Registration {
    pub device: String,
    pub account: String,
    pub provider: String,
    pub token: String,
    pub key: PushKey,
    pub categories: Vec<String>,
    pub sensitivity: String,
    pub quiet: Option<QuietHours>,
    pub registered_at_ms: i64,
}

impl fmt::Debug for Registration {
    /// The token and the key stay out of debug output.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Registration")
            .field("device", &self.device)
            .field("account", &self.account)
            .field("provider", &self.provider)
            .field("categories", &self.categories)
            .field("sensitivity", &self.sensitivity)
            .field("quiet", &self.quiet)
            .finish_non_exhaustive()
    }
}

impl Registration {
    /// What the phone is told back.
    #[must_use]
    pub fn shown(&self) -> PushRegistration {
        PushRegistration {
            provider: self.provider.clone(),
            categories: self.categories.clone(),
            sensitivity: self.sensitivity.clone(),
            quiet: self.quiet.clone(),
            registered_at_ms: self.registered_at_ms,
        }
    }
}

/// A push waiting to be sent.
#[derive(Clone, PartialEq, Eq)]
pub struct Queued {
    pub id: i64,
    pub device: String,
    pub account: String,
    pub kind: PushKind,
    pub sealed: Vec<u8>,
    pub expires_at_ms: i64,
    pub attempts: u32,
}

impl fmt::Debug for Queued {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Queued")
            .field("id", &self.id)
            .field("device", &self.device)
            .field("kind", &self.kind)
            .field("attempts", &self.attempts)
            .finish_non_exhaustive()
    }
}

const REGISTRATION_COLUMNS: &str = "device_id, account_id, provider, token, push_key, categories, sensitivity, quiet_start_minute, quiet_end_minute, time_zone, registered_at_ms";

fn read_registration(row: &rusqlite::Row<'_>) -> rusqlite::Result<Registration> {
    let broken = |column: usize| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Text,
            "a push registration does not read back".into(),
        )
    };
    let key: Vec<u8> = row.get(4)?;
    let key: [u8; 32] = key.try_into().map_err(|_| broken(4))?;
    let categories: String = row.get(5)?;
    let start: Option<u16> = row.get(7)?;
    let end: Option<u16> = row.get(8)?;
    let zone: Option<String> = row.get(9)?;
    Ok(Registration {
        device: row.get(0)?,
        account: row.get(1)?,
        provider: row.get(2)?,
        token: row.get(3)?,
        key: PushKey::from_bytes(key),
        categories: serde_json::from_str(&categories).map_err(|_| broken(5))?,
        sensitivity: row.get(6)?,
        quiet: match (start, end, zone) {
            (Some(start_minute), Some(end_minute), Some(time_zone)) => Some(QuietHours {
                start_minute,
                end_minute,
                time_zone,
            }),
            _ => None,
        },
        registered_at_ms: row.get(10)?,
    })
}

/// The registration of `device`.
pub(crate) fn registration(
    connection: &Connection,
    device: &str,
) -> rusqlite::Result<Option<Registration>> {
    connection
        .query_row(
            &format!("SELECT {REGISTRATION_COLUMNS} FROM push_registration WHERE device_id = ?1"),
            params![device],
            read_registration,
        )
        .optional()
}

/// Every registration of `account`, oldest first.
pub(crate) fn registrations_of(
    connection: &Connection,
    account: &str,
) -> rusqlite::Result<Vec<Registration>> {
    let mut statement = connection.prepare(&format!(
        "SELECT {REGISTRATION_COLUMNS} FROM push_registration WHERE account_id = ?1
         ORDER BY registered_at_ms, device_id"
    ))?;
    statement
        .query_map(params![account], read_registration)?
        .collect()
}

/// Drops the pushes waiting for `device` (its key changed or it is gone).
fn drop_queued(
    transaction: &Transaction<'_>,
    device: &str,
    now_ms: i64,
) -> rusqlite::Result<usize> {
    transaction.execute(
        "UPDATE push_message SET state = 'dropped', sealed = NULL, done_at_ms = ?2
         WHERE device_id = ?1 AND state = 'queued'",
        params![device, now_ms],
    )
}

/// What registering did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Registered {
    /// Other devices whose registration held the same token (the phone now
    /// registers as this device): theirs were deleted.
    pub moved_from: Vec<String>,
    /// Pushes waiting for this device under its former key, dropped.
    pub dropped: usize,
}

/// Writes `registration` as its device's, replacing one it had and taking
/// its token from any other.
pub(crate) fn register(
    connection: &mut Connection,
    registration: &Registration,
    now_ms: i64,
) -> rusqlite::Result<Registered> {
    let transaction =
        connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut registered = Registered::default();
    {
        let mut statement = transaction.prepare(
            "SELECT device_id FROM push_registration
             WHERE provider = ?1 AND token = ?2 AND device_id != ?3",
        )?;
        registered.moved_from = statement
            .query_map(
                params![
                    registration.provider,
                    registration.token,
                    registration.device
                ],
                |row| row.get(0),
            )?
            .collect::<rusqlite::Result<Vec<String>>>()?;
    }
    for device in &registered.moved_from {
        transaction.execute(
            "DELETE FROM push_registration WHERE device_id = ?1",
            params![device],
        )?;
        drop_queued(&transaction, device, now_ms)?;
    }
    let old_key: Option<Vec<u8>> = transaction
        .query_row(
            "SELECT push_key FROM push_registration WHERE device_id = ?1",
            params![registration.device],
            |row| row.get(0),
        )
        .optional()?;
    if old_key.is_some_and(|old| old.as_slice() != registration.key.bytes().as_slice()) {
        registered.dropped = drop_queued(&transaction, &registration.device, now_ms)?;
    }
    let categories = serde_json::to_string(&registration.categories)
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
    let quiet = registration.quiet.as_ref();
    transaction.execute(
        "INSERT INTO push_registration (device_id, account_id, provider, token, push_key, categories,
             sensitivity, quiet_start_minute, quiet_end_minute, time_zone, registered_at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT (device_id) DO UPDATE SET
             account_id = excluded.account_id, provider = excluded.provider, token = excluded.token,
             push_key = excluded.push_key, categories = excluded.categories,
             sensitivity = excluded.sensitivity, quiet_start_minute = excluded.quiet_start_minute,
             quiet_end_minute = excluded.quiet_end_minute, time_zone = excluded.time_zone,
             registered_at_ms = excluded.registered_at_ms",
        params![
            registration.device,
            registration.account,
            registration.provider,
            registration.token,
            registration.key.bytes().as_slice(),
            categories,
            registration.sensitivity,
            quiet.map(|quiet| quiet.start_minute),
            quiet.map(|quiet| quiet.end_minute),
            quiet.map(|quiet| quiet.time_zone.as_str()),
            now_ms
        ],
    )?;
    transaction.commit()?;
    Ok(registered)
}

/// Deletes the registration of `device` and drops what waits for it; whether
/// there was one.
pub(crate) fn unregister(
    connection: &mut Connection,
    device: &str,
    now_ms: i64,
) -> rusqlite::Result<bool> {
    let transaction =
        connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let removed = transaction.execute(
        "DELETE FROM push_registration WHERE device_id = ?1",
        params![device],
    )? > 0;
    drop_queued(&transaction, device, now_ms)?;
    transaction.commit()?;
    Ok(removed)
}

/// Whether `device` was asked for a push under `dedupe` since `since_ms`.
pub(crate) fn seen(
    connection: &Connection,
    device: &str,
    dedupe: &[u8; 32],
    since_ms: i64,
) -> rusqlite::Result<bool> {
    connection
        .query_row(
            "SELECT 1 FROM push_message WHERE device_id = ?1 AND dedupe = ?2 AND created_at_ms > ?3
             LIMIT 1",
            params![device, dedupe.as_slice(), since_ms],
            |_| Ok(()),
        )
        .optional()
        .map(|found| found.is_some())
}

/// How many pushes wait for `device`, and how many of them are `kind`.
pub(crate) fn waiting(
    connection: &Connection,
    device: &str,
    kind: PushKind,
) -> rusqlite::Result<(i64, i64)> {
    connection.query_row(
        "SELECT count(*), count(*) FILTER (WHERE kind = ?2) FROM push_message
         WHERE device_id = ?1 AND state = 'queued'",
        params![device, kind.as_str()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
}

/// A push to queue.
pub(crate) struct NewPush<'a> {
    pub device: &'a str,
    pub account: &'a str,
    pub kind: PushKind,
    pub dedupe: Option<[u8; 32]>,
    pub sealed: &'a [u8],
    pub expires_at_ms: i64,
}

/// Queues a push, due now.
pub(crate) fn enqueue(
    connection: &Connection,
    push: &NewPush<'_>,
    now_ms: i64,
) -> rusqlite::Result<i64> {
    connection.execute(
        "INSERT INTO push_message (device_id, account_id, kind, dedupe, sealed, state,
             created_at_ms, due_at_ms, expires_at_ms, attempts)
         VALUES (?1, ?2, ?3, ?4, ?5, 'queued', ?6, ?6, ?7, 0)",
        params![
            push.device,
            push.account,
            push.kind.as_str(),
            push.dedupe.as_ref().map(<[u8; 32]>::as_slice),
            push.sealed,
            now_ms,
            push.expires_at_ms
        ],
    )?;
    Ok(connection.last_insert_rowid())
}

/// Drops what waits past its end; how many.
pub(crate) fn expire(connection: &Connection, now_ms: i64) -> rusqlite::Result<usize> {
    connection.execute(
        "UPDATE push_message SET state = 'dropped', sealed = NULL, done_at_ms = ?1
         WHERE state = 'queued' AND expires_at_ms <= ?1",
        params![now_ms],
    )
}

/// Forgets pushes done a week ago.
pub(crate) fn prune(connection: &Connection, now_ms: i64) -> rusqlite::Result<usize> {
    connection.execute(
        "DELETE FROM push_message WHERE state != 'queued' AND done_at_ms <= ?1",
        params![now_ms - DONE_KEPT_MS],
    )
}

/// Up to `limit` pushes due at `now_ms`, earliest first.
pub(crate) fn due(
    connection: &Connection,
    now_ms: i64,
    limit: usize,
) -> rusqlite::Result<Vec<Queued>> {
    let mut statement = connection.prepare(
        "SELECT id, device_id, account_id, kind, sealed, expires_at_ms, attempts FROM push_message
         WHERE state = 'queued' AND due_at_ms <= ?1 ORDER BY due_at_ms, id LIMIT ?2",
    )?;
    statement
        .query_map(
            params![now_ms, i64::try_from(limit).unwrap_or(i64::MAX)],
            |row| {
                let kind: String = row.get(3)?;
                Ok(Queued {
                    id: row.get(0)?,
                    device: row.get(1)?,
                    account: row.get(2)?,
                    kind: PushKind::from_name(&kind).ok_or_else(|| {
                        rusqlite::Error::FromSqlConversionFailure(
                            3,
                            rusqlite::types::Type::Text,
                            "a push's kind does not read back".into(),
                        )
                    })?,
                    sealed: row.get(4)?,
                    expires_at_ms: row.get(5)?,
                    attempts: row.get(6)?,
                })
            },
        )?
        .collect()
}

/// When the next waiting push is due.
pub(crate) fn next_due(connection: &Connection) -> rusqlite::Result<Option<i64>> {
    connection.query_row(
        "SELECT min(due_at_ms) FROM push_message WHERE state = 'queued'",
        [],
        |row| row.get(0),
    )
}

/// When `device`'s visible pushes were sent since `since_ms`.
pub(crate) fn visible_sent(
    connection: &Connection,
    device: &str,
    since_ms: i64,
) -> rusqlite::Result<Vec<i64>> {
    let mut statement = connection.prepare(
        "SELECT done_at_ms FROM push_message
         WHERE device_id = ?1 AND state = 'sent' AND kind IN ('notify', 'key') AND done_at_ms > ?2",
    )?;
    statement
        .query_map(params![device, since_ms], |row| row.get(0))?
        .collect()
}

/// Holds a push until `due_at_ms`, after `attempts` tries.
pub(crate) fn hold(
    connection: &Connection,
    id: i64,
    due_at_ms: i64,
    attempts: u32,
) -> rusqlite::Result<()> {
    connection.execute(
        "UPDATE push_message SET due_at_ms = ?2, attempts = ?3 WHERE id = ?1 AND state = 'queued'",
        params![id, due_at_ms, attempts],
    )?;
    Ok(())
}

/// Marks a push sent (`true`) or dropped, and lets its payload go.
pub(crate) fn finish(
    connection: &Connection,
    id: i64,
    sent: bool,
    now_ms: i64,
) -> rusqlite::Result<()> {
    connection.execute(
        "UPDATE push_message SET state = ?2, sealed = NULL, done_at_ms = ?3
         WHERE id = ?1 AND state = 'queued'",
        params![id, if sent { "sent" } else { "dropped" }, now_ms],
    )?;
    Ok(())
}
