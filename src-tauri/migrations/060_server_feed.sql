-- 공용 피드의 새 공지 (PHASE8-PLAN E1): how far a server's core has looked
-- at its server's shared notice feed, the one signed feed mirror every
-- account's core reads without a copy of its own (`headless/feed.rs`,
-- `storage/server_feed.rs`). Only a server's core writes the row; a
-- device's profile never has one. A ledger of this profile, never synced.
--
--   * revision_id: the shared mirror's newest `document_revisions.id` the
--     core has decided on (announced, passed, or found while its alerts were
--     off); the next look starts above it.
--   * updated_at: when it last moved.
CREATE TABLE server_feed_cursor(
  id INTEGER PRIMARY KEY CHECK(id=1),
  revision_id INTEGER NOT NULL CHECK(revision_id >= 0),
  updated_at TEXT NOT NULL
);
PRAGMA user_version=60;
