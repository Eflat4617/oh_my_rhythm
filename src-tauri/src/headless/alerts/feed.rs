//! New notices of the server's shared feed (PHASE8-PLAN E1; docs/SYNC.md
//! "The shared feed"). The server keeps the signed public feed once, for
//! every account (`headless/feed.rs`); at each pass the account's core reads
//! what came into it above its cursor (`storage/server_feed.rs`) and asks
//! for the digests a device's own mirror would show the account: the same
//! candidates, the account's subscriptions, 휴지통 and permanent deletions,
//! the same personalization score and sensitivity words, and a device's
//! words (`digest_text`), one digest of category `notice` per sensitivity
//! that admits any, which each phone takes for its own (`admits`). The cursor
//! moves once the supervisor answered, so a digest the link lost is asked
//! for again and the dedupe key keeps a phone from getting it twice. The
//! first look, and a mirror made anew, start at its newest revision: what
//! is there is no news. While the account's alerts are off the cursor
//! follows the mirror, so turning them on announces nothing old.
use std::path::Path;

use rhythm_device_sync::wire::{PushNotice, MAX_BODY_CHARS, MAX_TITLE_CHARS};

use super::{clip, notice_target, short_hash, SENSITIVITIES};
use crate::device_sync::push::vocabulary as words;
use crate::proactive::words::{digest_text, eligible, DeliveryItem, CANDIDATE_LIMIT};
use crate::storage::proactive::NotificationSensitivity;
use crate::storage::server_feed::{candidates, newest_revision, FeedCandidate, Mirror};
use crate::storage::Store;

/// What one look at the shared feed found: the digests to ask for, and the
/// revision the cursor moves to once the supervisor answered them.
#[derive(Debug, Default)]
pub(super) struct Look {
    pub digests: Vec<PushNotice>,
    pub upto: i64,
}

/// Looks at the shared feed at `path`; `None` while it is not there yet.
/// Moves the cursor itself only on a first look or a mirror made anew.
pub(super) fn look(store: &Store, path: &Path) -> Result<Option<Look>, String> {
    let Some(mirror) = Mirror::open(path)? else {
        return Ok(None);
    };
    mirror
        .read(|connection| {
            let newest = newest_revision(connection)?;
            let Some(cursor) = store
                .server_feed_cursor()?
                .filter(|cursor| *cursor <= newest)
            else {
                // A first look, or a mirror made anew below the cursor.
                store.server_feed_advance(newest)?;
                return Ok(Look {
                    digests: Vec::new(),
                    upto: newest,
                });
            };
            if cursor == newest {
                // Nothing came since the last look: most passes.
                return Ok(Look {
                    digests: Vec::new(),
                    upto: newest,
                });
            }
            let found = candidates(connection, cursor, CANDIDATE_LIMIT)?;
            // A full batch leaves the rest for the next pass.
            let upto = match found.last() {
                Some(last) if found.len() >= CANDIDATE_LIMIT => last.candidate.revision_id,
                _ => newest,
            };
            Ok(Look {
                digests: digests(store, connection, &found)?,
                upto,
            })
        })
        .map(Some)
}

/// Follows the shared feed without announcing it: the account's alerts are
/// off.
pub(super) fn follow(store: &Store, path: &Path) -> Result<(), String> {
    let Some(mirror) = Mirror::open(path)? else {
        return Ok(());
    };
    let newest = mirror.read(newest_revision)?;
    if store.server_feed_cursor()? != Some(newest) {
        store.server_feed_advance(newest)?;
    }
    Ok(())
}

/// The digests of `found` the account hears of, one per sensitivity that
/// admits any.
fn digests(
    store: &Store,
    mirror: &rusqlite::Connection,
    found: &[FeedCandidate],
) -> Result<Vec<PushNotice>, String> {
    if found.is_empty() {
        return Ok(Vec::new());
    }
    let boards = store.server_feed_boards()?;
    let keys: Vec<(String, String)> = found
        .iter()
        .map(|found| (found.candidate.source_id.clone(), found.external_id.clone()))
        .collect();
    let deleted = store.server_feed_deleted(&keys)?;
    let waiting = store.server_feed_waiting()?;
    // As a device passes an inactive source's candidates: an unsubscribed
    // board, the 공지 extension off, a notice in 휴지통 or deleted for good.
    let active: Vec<(&FeedCandidate, &(String, String))> = found
        .iter()
        .zip(&keys)
        .filter(|(found, key)| {
            boards.contains(&found.candidate.source_id)
                && !deleted.contains(*key)
                && waiting
                    .get(*key)
                    .is_none_or(|state| state.trashed_at.is_none())
        })
        .collect();
    if active.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<i64> = active
        .iter()
        .map(|(found, _)| found.candidate.document_id)
        .collect();
    let scores: std::collections::HashMap<i64, _> = store
        .personalization_feed_scores(mirror, &ids, &waiting)?
        .into_iter()
        .map(|score| (score.document_id, score))
        .collect();
    // Sensitivity → items, in the candidates' order.
    let mut groups: Vec<(NotificationSensitivity, Vec<(DeliveryItem, String)>)> = Vec::new();
    for (found, (source, external)) in active {
        let Some(score) = scores.get(&found.candidate.document_id) else {
            continue;
        };
        let candidate = &found.candidate;
        let item = DeliveryItem {
            event_id: 0,
            document_id: candidate.document_id,
            revision_id: candidate.revision_id,
            source_id: candidate.source_id.clone(),
            source_name: candidate.source_name.clone(),
            kind: candidate.event_type,
            title: candidate.title.clone(),
            attempt_count: 0,
        };
        let identity = format!(
            "{source}:{external}:{}:{}",
            found.revision_hash,
            candidate.event_type.as_str()
        );
        for sensitivity in SENSITIVITIES {
            if !eligible(sensitivity, score) {
                continue;
            }
            let entry = (item.clone(), identity.clone());
            match groups.iter_mut().find(|(key, _)| *key == sensitivity) {
                Some((_, items)) => items.push(entry),
                None => groups.push((sensitivity, vec![entry])),
            }
        }
    }
    let mut digests = Vec::with_capacity(groups.len());
    for (sensitivity, entries) in groups {
        let items: Vec<DeliveryItem> = entries.iter().map(|(item, _)| item.clone()).collect();
        let Some((title, body)) = digest_text(&items) else {
            continue;
        };
        let first = &found
            .iter()
            .find(|found| found.candidate.revision_id == items[0].revision_id)
            .map(|found| notice_target(&found.candidate.source_id, &found.external_id));
        let identity: Vec<&str> = entries.iter().map(|(_, id)| id.as_str()).collect();
        let word = words::sensitivity(sensitivity);
        digests.push(PushNotice {
            category: words::NOTICE.to_owned(),
            title: clip(&title, MAX_TITLE_CHARS),
            body: clip(&body, MAX_BODY_CHARS),
            target: first.clone(),
            dedupe: Some(format!("feed:{word}:{}", short_hash(&identity.join(";")))),
            admits: Some(vec![word.to_owned()]),
            expires_at_ms: None,
        });
    }
    Ok(digests)
}

#[cfg(test)]
mod tests;
