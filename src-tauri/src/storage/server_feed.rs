//! The server's shared notice feed as an account's core reads it
//! (PHASE8-PLAN E1; docs/SYNC.md "The shared feed"). The server keeps the
//! signed public feed once, in a profile of its own that only its feed host
//! writes (`headless/feed.rs`): every account's core opens that database
//! read-only ([`Mirror`]) and finds there what a device's own mirror makes a
//! notification candidate, by the same discovery
//! (`proactive::candidates_after`, above the mirror's baseline, so its first
//! sync and backfills are no news), above how far it has looked itself
//! ([`Store::server_feed_cursor`], migration 060). Whether a notice is the
//! account's to hear of (its subscriptions, the 공지 extension, 휴지통, a
//! permanent deletion) and how it scores are this profile's, with the
//! account's state of the feed's notices as device sync left it waiting
//! (`device_sync::records::waiting_notices`). Nothing here writes the mirror.
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use rusqlite::{params, params_from_iter, Connection, OpenFlags, OptionalExtension};

use super::proactive::{candidates_after, ProactiveCandidate};
use super::{Store, SCHEMA_VERSION};

/// The shared feed's database, open read-only.
pub(crate) struct Mirror(Connection);

/// A revision of the mirror that a device's mirror would announce, with its
/// notice's natural key and the feed's hash of the revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FeedCandidate {
    pub candidate: ProactiveCandidate,
    pub external_id: String,
    pub revision_hash: String,
}

impl Mirror {
    /// Opens the shared feed's database at `path` without writing to it;
    /// `None` until the feed host made it. A mirror of another schema (a
    /// server between two versions) is refused until both are the same.
    pub(crate) fn open(path: &Path) -> Result<Option<Self>, String> {
        if !path.is_file() {
            return Ok(None);
        }
        let connection = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|e| format!("the shared feed did not open: {e}"))?;
        connection
            .busy_timeout(Duration::from_secs(5))
            .map_err(|e| e.to_string())?;
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|e| format!("the shared feed did not open: {e}"))?;
        if version != SCHEMA_VERSION {
            return Err(format!(
                "the shared feed is at schema {version}, this core at {SCHEMA_VERSION}"
            ));
        }
        Ok(Some(Self(connection)))
    }

    /// Runs `work` in one read transaction, so all it reads is the mirror
    /// at one moment, whatever the feed host applies meanwhile.
    pub(crate) fn read<T>(
        &self,
        work: impl FnOnce(&Connection) -> Result<T, String>,
    ) -> Result<T, String> {
        let transaction = self.0.unchecked_transaction().map_err(|e| e.to_string())?;
        let result = work(&transaction);
        // A read-only transaction has nothing to keep.
        drop(transaction);
        result
    }
}

/// The mirror's newest revision, 0 before its first sync.
pub(crate) fn newest_revision(mirror: &Connection) -> Result<i64, String> {
    mirror
        .query_row(
            "SELECT COALESCE(MAX(id),0) FROM document_revisions",
            [],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())
}

/// The mirror's candidates above `floor`, oldest first, at most `limit`.
/// Their `source_active` is the mirror's, which is no one's: the caller
/// decides with the account's.
pub(crate) fn candidates(
    mirror: &Connection,
    floor: i64,
    limit: usize,
) -> Result<Vec<FeedCandidate>, String> {
    let candidates = candidates_after(mirror, limit, floor)?;
    let mut keys: HashMap<i64, (String, String)> = HashMap::with_capacity(candidates.len());
    for chunk in candidates.chunks(500) {
        let marks = vec!["?"; chunk.len()].join(",");
        let mut statement = mirror
            .prepare(&format!(
                "SELECT r.id,d.external_id,COALESCE(r.revision_hash,'')
                 FROM document_revisions r JOIN documents d ON d.id=r.document_id
                 WHERE r.id IN ({marks})"
            ))
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map(
                params_from_iter(chunk.iter().map(|c| c.revision_id)),
                |row| Ok((row.get::<_, i64>(0)?, (row.get(1)?, row.get(2)?))),
            )
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (id, key) = row.map_err(|e| e.to_string())?;
            keys.insert(id, key);
        }
    }
    Ok(candidates
        .into_iter()
        .filter_map(|candidate| {
            let (external_id, revision_hash) = keys.remove(&candidate.revision_id)?;
            Some(FeedCandidate {
                candidate,
                external_id,
                revision_hash,
            })
        })
        .collect())
}

impl Store {
    /// The feed's notices this profile holds and its newest revision: what
    /// the shared feed's host logs after a sync.
    #[cfg(feature = "headless")]
    pub(crate) fn server_feed_counts(&self) -> Result<(i64, i64), String> {
        self.connection
            .query_row(
                "SELECT (SELECT count(*) FROM documents WHERE from_feed=1),
                        (SELECT COALESCE(MAX(id),0) FROM document_revisions)",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|e| e.to_string())
    }

    /// How far this core has looked at the shared feed: the mirror's newest
    /// revision it decided on; `None` before its first look.
    pub(crate) fn server_feed_cursor(&self) -> Result<Option<i64>, String> {
        self.connection
            .query_row(
                "SELECT revision_id FROM server_feed_cursor WHERE id=1",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())
    }

    /// Moves the cursor to `revision_id` (down too: a mirror made anew).
    pub(crate) fn server_feed_advance(&self, revision_id: i64) -> Result<(), String> {
        self.connection
            .execute(
                "INSERT INTO server_feed_cursor(id,revision_id,updated_at)
                 VALUES(1,?1,strftime('%Y-%m-%dT%H:%M:%fZ','now'))
                 ON CONFLICT(id) DO UPDATE SET revision_id=excluded.revision_id,
                   updated_at=excluded.updated_at",
                params![revision_id.max(0)],
            )
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// The boards whose new notices the account hears of: supported,
    /// subscribed and with their extension on, as a device's candidates
    /// count a source active.
    pub(crate) fn server_feed_boards(&self) -> Result<HashSet<String>, String> {
        self.connection
            .prepare(
                "SELECT s.id FROM sources s WHERE s.supported=1 AND s.subscribed=1 AND (
                   NOT EXISTS(SELECT 1 FROM source_extensions se WHERE se.source_id=s.id)
                   OR EXISTS(
                     SELECT 1 FROM source_extensions se
                     JOIN extension_preferences ep ON ep.extension_id=se.extension_id
                     WHERE se.source_id=s.id AND ep.enabled=1
                   ))",
            )
            .and_then(|mut statement| statement.query_map([], |row| row.get(0))?.collect())
            .map_err(|e| e.to_string())
    }

    /// What the account did with the notices this profile does not hold, the
    /// shared feed's among them, by natural key.
    pub(crate) fn server_feed_waiting(
        &self,
    ) -> Result<HashMap<(String, String), crate::device_sync::records::WaitingNotice>, String> {
        crate::device_sync::records::waiting_notices(&self.connection).map_err(|e| e.to_string())
    }

    /// Which of `keys` the account deleted for good: a device never stores
    /// such a notice again, so none is news.
    pub(crate) fn server_feed_deleted(
        &self,
        keys: &[(String, String)],
    ) -> Result<HashSet<(String, String)>, String> {
        let mut deleted = HashSet::new();
        let mut statement = self
            .connection
            .prepare_cached(
                "SELECT EXISTS(SELECT 1 FROM deleted_notices WHERE source_id=?1 AND external_id=?2)",
            )
            .map_err(|e| e.to_string())?;
        for (source, external) in keys {
            let gone: bool = statement
                .query_row(params![source, external], |row| row.get(0))
                .map_err(|e| e.to_string())?;
            if gone {
                deleted.insert((source.clone(), external.clone()));
            }
        }
        Ok(deleted)
    }
}

#[cfg(test)]
pub(crate) mod tests;
