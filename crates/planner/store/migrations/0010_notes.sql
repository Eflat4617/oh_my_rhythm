-- 0010_notes.sql — notes (context documents), what they are linked to, and
-- the record of which notes an AI call received (PHASE3-PLAN §2.8, task A8;
-- SERVER-SPEC §4.15, §8.1–8.3).
--
-- Shapes follow oh_my_date's 0013_context_documents.sql as the blueprint maps
-- them (15 §3.3), with the fork's sync fields on every table (DECISIONS D12:
-- UUIDv7 id, version, soft delete, modification time):
--   * No owner_id (one owner per file); the (id, owner_id) foreign keys are
--     plain ones.
--   * body_tsv (a generated tsvector with a GIN index) becomes the
--     external-content FTS5 table context_document_fts over (title, body_md)
--     with the trigram tokenizer, kept in step by triggers (DECISIONS D26:
--     Rhythm's notice search, documents_fts in Rhythm's 002). It indexes
--     every row, deleted ones too, so FTS5's integrity check holds; queries
--     filter deleted_at. Its rowid is the implicit rowid of context_document,
--     which the bundled SQLite's VACUUM and VACUUM INTO keep for this table
--     (store test). Should they ever not, the FTS5 'rebuild' command
--     rebuilds the index from the table.
--   * source_task_id references task: tasks are local here, not a provider's.
--   * A removed link is soft-deleted (D12) instead of deleted, so its unique
--     constraint covers live links only and the same target can be linked
--     again.
--   * section_hashes is a JSON array instead of text[]. A CHECK cannot look
--     inside it (SQLite allows no subquery there), so the code checks each
--     hash before it writes.
--   * note_ai_usage.agent_run_id references agent_run (0006).
--
-- Every table is STRICT; the app supplies every time.

CREATE TABLE context_document (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  -- Personal text: never logged. Lengths are in characters (code points);
  -- the code also refuses a title of JavaScript whitespace only.
  title TEXT NOT NULL CHECK (length(title) BETWEEN 1 AND 200 AND trim(title) <> ''),
  body_md TEXT NOT NULL CHECK (length(CAST(body_md AS BLOB)) <= 262144),
  sensitivity TEXT NOT NULL CHECK (sensitivity IN ('P1', 'P2')),
  llm_allowed INTEGER NOT NULL CHECK (llm_allowed IN (0, 1)),
  source TEXT NOT NULL CHECK (source IN ('manual', 'task_description')),
  source_task_id TEXT REFERENCES task (id),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999),
  CHECK ((source = 'task_description') = (source_task_id IS NOT NULL)),
  CHECK (deleted_at IS NULL OR deleted_at >= created_at)
) STRICT;

-- The default listing: live notes, newest change first.
CREATE INDEX context_document_updated_idx ON context_document (updated_at, id)
  WHERE deleted_at IS NULL;

-- A task description is promoted at most once while the copy is live
-- (SERVER-SPEC §8.2).
CREATE UNIQUE INDEX context_document_promoted_task_unique ON context_document (source_task_id)
  WHERE source = 'task_description' AND deleted_at IS NULL;

CREATE VIRTUAL TABLE context_document_fts USING fts5(
  title,
  body_md,
  content = 'context_document',
  tokenize = 'trigram'
);

CREATE TRIGGER context_document_fts_insert AFTER INSERT ON context_document BEGIN
  INSERT INTO context_document_fts (rowid, title, body_md)
  VALUES (new.rowid, new.title, new.body_md);
END;

CREATE TRIGGER context_document_fts_delete AFTER DELETE ON context_document BEGIN
  INSERT INTO context_document_fts (context_document_fts, rowid, title, body_md)
  VALUES ('delete', old.rowid, old.title, old.body_md);
END;

CREATE TRIGGER context_document_fts_update AFTER UPDATE OF title, body_md ON context_document BEGIN
  INSERT INTO context_document_fts (context_document_fts, rowid, title, body_md)
  VALUES ('delete', old.rowid, old.title, old.body_md);
  INSERT INTO context_document_fts (rowid, title, body_md)
  VALUES (new.rowid, new.title, new.body_md);
END;

-- A note's link to a goal, a project or a task. The target is polymorphic,
-- so it has no foreign key; the app checks it exists when it links.
CREATE TABLE document_link (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  document_id TEXT NOT NULL REFERENCES context_document (id) ON DELETE CASCADE,
  target_kind TEXT NOT NULL CHECK (target_kind IN ('goal', 'project', 'task')),
  target_id TEXT NOT NULL CHECK (length(target_id) = 36),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999)
) STRICT;

CREATE UNIQUE INDEX document_link_unique ON document_link (document_id, target_kind, target_id)
  WHERE deleted_at IS NULL;
-- "Notes linked to this goal, project or task" (listing and AI context).
CREATE INDEX document_link_target_idx ON document_link (target_kind, target_id)
  WHERE deleted_at IS NULL;

-- Which note an AI run received: ids, hashes and byte counts only, never
-- note text (SERVER-SPEC §8.3).
CREATE TABLE note_ai_usage (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  document_id TEXT NOT NULL REFERENCES context_document (id) ON DELETE CASCADE,
  agent_run_id TEXT NOT NULL REFERENCES agent_run (id) ON DELETE CASCADE,
  purpose TEXT NOT NULL CHECK (length(purpose) BETWEEN 1 AND 64 AND purpose NOT GLOB '*[^a-z_]*'),
  document_version INTEGER NOT NULL CHECK (document_version > 0),
  body_hash TEXT NOT NULL CHECK (length(body_hash) = 64 AND body_hash NOT GLOB '*[^0-9a-f]*'),
  section_hashes TEXT NOT NULL CHECK (
    json_valid(section_hashes)
    AND json_type(section_hashes) = 'array'
    AND json_array_length(section_hashes) BETWEEN 1 AND 64
  ),
  sent_bytes INTEGER NOT NULL CHECK (sent_bytes >= 0),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999)
) STRICT;

CREATE UNIQUE INDEX note_ai_usage_run_document_unique ON note_ai_usage (agent_run_id, document_id)
  WHERE deleted_at IS NULL;
-- A note's usage list: newest first.
CREATE INDEX note_ai_usage_document_idx ON note_ai_usage (document_id, created_at, id)
  WHERE deleted_at IS NULL;
CREATE INDEX note_ai_usage_run_idx ON note_ai_usage (agent_run_id);
