-- 0008_sessions.sql — focus sessions, their completion reviews and the
-- estimation feedback a review leaves (PHASE2-PLAN §3 task A6;
-- SERVER-SPEC §3.10, §6.3).
--
-- Shapes follow oh_my_date's 0009_today_sessions.sql (work_session,
-- task_completion_review, estimation_feedback) as the blueprint maps them
-- (15 §3.3), with the fork's sync fields on every table (DECISIONS D12:
-- UUIDv7 id, version, soft delete, modification time):
--   * No owner_id (one owner per file). The reference's
--     work_session_one_active_per_owner (owner_id WHERE state = 'active')
--     becomes a unique index over state itself, so at most one live row can
--     be active; paused sessions do not count.
--   * reason_chips is a JSON array of chip names instead of text[]. A CHECK
--     cannot look inside it (SQLite allows no subquery there), so the code
--     checks each chip before it writes.
--   * One live review per session, as the reference's
--     (session_id, owner_id) unique constraint.
--   * estimation_feedback keeps the reference's columns; the excluded flag
--     its 0012 adds comes with the estimation learning (phase 3).
--
-- Every table is STRICT; the app supplies every time.

CREATE TABLE work_session (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  task_id TEXT NOT NULL REFERENCES task (id),
  block_id TEXT REFERENCES schedule_block (id),
  state TEXT NOT NULL CHECK (state IN ('active', 'paused', 'completed', 'abandoned')),
  started_at INTEGER NOT NULL CHECK (started_at BETWEEN 0 AND 253402300799999),
  ended_at INTEGER CHECK (ended_at BETWEEN 0 AND 253402300799999),
  focused_sec INTEGER NOT NULL CHECK (focused_sec >= 0),
  paused_sec INTEGER NOT NULL CHECK (paused_sec >= 0),
  client_id TEXT NOT NULL CHECK (length(client_id) BETWEEN 1 AND 200),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999),
  -- A session has ended exactly when it is completed or abandoned.
  CHECK ((state IN ('completed', 'abandoned')) = (ended_at IS NOT NULL)),
  CHECK (ended_at IS NULL OR ended_at >= started_at)
) STRICT;

-- At most one active session (SERVER-SPEC §6.3).
CREATE UNIQUE INDEX work_session_one_active ON work_session (state)
  WHERE state = 'active' AND deleted_at IS NULL;
-- The session list: newest id first, optionally of one state.
CREATE INDEX work_session_state_idx ON work_session (state, id) WHERE deleted_at IS NULL;
CREATE INDEX work_session_task_idx ON work_session (task_id);
CREATE INDEX work_session_block_idx ON work_session (block_id);

CREATE TABLE task_completion_review (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  session_id TEXT NOT NULL REFERENCES work_session (id) ON DELETE CASCADE,
  outcome TEXT NOT NULL CHECK (outcome IN ('done', 'partial', 'blocked')),
  reason_chips TEXT NOT NULL
    CHECK (json_valid(reason_chips) AND json_type(reason_chips) = 'array'),
  -- Personal text: never logged.
  note TEXT CHECK (length(note) <= 2000),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999)
) STRICT;

CREATE UNIQUE INDEX task_completion_review_session_unique ON task_completion_review (session_id)
  WHERE deleted_at IS NULL;
CREATE INDEX task_completion_review_created_idx ON task_completion_review (created_at);

-- One learning sample: the task's cold-start P50 against the focus all its
-- completed sessions recorded.
CREATE TABLE estimation_feedback (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  task_id TEXT NOT NULL REFERENCES task (id),
  estimated_p50 INTEGER NOT NULL CHECK (estimated_p50 >= 0),
  actual_focus_min INTEGER NOT NULL CHECK (actual_focus_min >= 0),
  quality TEXT NOT NULL CHECK (quality IN ('ok', 'outlier', 'excluded')),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999)
) STRICT;

-- Learning reads the samples newest first and per task.
CREATE INDEX estimation_feedback_created_idx ON estimation_feedback (created_at);
CREATE INDEX estimation_feedback_task_idx ON estimation_feedback (task_id);
