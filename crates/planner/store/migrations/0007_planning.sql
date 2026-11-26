-- 0007_planning.sql — plans and their candidates, approved plan versions with
-- their schedule blocks, approvals and the audit log (PHASE2-PLAN §3 task A3;
-- SERVER-SPEC §3.7, §5.13–5.14).
--
-- Shapes follow oh_my_date's 0007_planning_core.sql (plan, plan_candidate,
-- plan_version, schedule_block, schedule_approval) and 0001_init.sql
-- (audit_event) as the blueprint maps them (15 §3.3), with the fork's sync
-- fields on every table (DECISIONS D12: UUIDv7 id, version, soft delete,
-- modification time):
--   * No owner_id (one owner per file).
--   * The exclusion constraint that keeps active blocks from overlapping
--     (EXCLUDE USING gist) is checked by the approving code inside its write
--     transaction (15 §3.2); schedule_block_active_start_idx serves that query.
--   * plan.current_version_id names a version of the same plan: a deferred
--     reference to plan_version (id, plan_id), so an approval may write the
--     version and the plan in either order.
--   * plan_candidate: position keeps the order the policies were asked for
--     (the reference relied on (created_at, id)); explanation_items and
--     diversity_note_items are columns instead of the reference's trailing
--     envelope object inside explanation; regenerating soft-deletes the
--     candidates it replaces instead of deleting them.
--   * plan_version.candidate_id has no reference, as in the reference: a
--     replaced candidate must not take approved history with it.
--   * audit_event.diff_summary holds ids and states only, never user text.
--
-- JSON columns hold the contract's camelCase shapes. Every table is STRICT;
-- the app supplies every time.

CREATE TABLE plan (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  scope TEXT NOT NULL CHECK (json_valid(scope) AND json_type(scope) = 'object'),
  status TEXT NOT NULL CHECK (status IN ('draft', 'active', 'superseded')),
  current_version_id TEXT,
  availability_version INTEGER NOT NULL CHECK (availability_version > 0),
  horizon_start INTEGER NOT NULL CHECK (horizon_start BETWEEN 0 AND 253402300799999),
  horizon_end INTEGER NOT NULL CHECK (horizon_end BETWEEN 0 AND 253402300799999),
  time_zone TEXT NOT NULL CHECK (length(time_zone) > 0),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999),
  CHECK (horizon_end > horizon_start),
  FOREIGN KEY (current_version_id, id) REFERENCES plan_version (id, plan_id)
    DEFERRABLE INITIALLY DEFERRED
) STRICT;

CREATE INDEX plan_status_idx ON plan (status) WHERE deleted_at IS NULL;

CREATE TABLE plan_candidate (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  plan_id TEXT NOT NULL REFERENCES plan (id) ON DELETE CASCADE,
  position INTEGER NOT NULL CHECK (position BETWEEN 0 AND 2),
  policy TEXT NOT NULL CHECK (policy IN ('front_loaded', 'balanced', 'focus_blocked')),
  blocks TEXT NOT NULL CHECK (json_valid(blocks) AND json_type(blocks) = 'array'),
  metrics TEXT NOT NULL CHECK (json_valid(metrics) AND json_type(metrics) = 'object'),
  explanation TEXT NOT NULL CHECK (json_valid(explanation) AND json_type(explanation) = 'array'),
  explanation_items TEXT NOT NULL
    CHECK (json_valid(explanation_items) AND json_type(explanation_items) = 'array'),
  diversity_note TEXT CHECK (length(diversity_note) <= 500),
  diversity_note_items TEXT NOT NULL
    CHECK (json_valid(diversity_note_items) AND json_type(diversity_note_items) = 'array'),
  feasible INTEGER NOT NULL CHECK (feasible IN (0, 1)),
  deficit_min INTEGER NOT NULL CHECK (deficit_min >= 0),
  input_hash TEXT NOT NULL CHECK (length(input_hash) BETWEEN 1 AND 200),
  generator_version TEXT NOT NULL CHECK (length(generator_version) BETWEEN 1 AND 100),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999)
) STRICT;

-- A plan's live candidates, in order.
CREATE UNIQUE INDEX plan_candidate_position_unique ON plan_candidate (plan_id, position)
  WHERE deleted_at IS NULL;

CREATE TABLE plan_version (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  plan_id TEXT NOT NULL REFERENCES plan (id) ON DELETE CASCADE,
  seq INTEGER NOT NULL CHECK (seq > 0),
  candidate_id TEXT CHECK (length(candidate_id) = 36),
  reason TEXT CHECK (length(reason) BETWEEN 1 AND 200),
  created_by TEXT NOT NULL CHECK (created_by IN ('user', 'replan')),
  availability_version INTEGER NOT NULL CHECK (availability_version > 0),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999),
  UNIQUE (plan_id, seq),
  UNIQUE (id, plan_id)
) STRICT;

CREATE INDEX plan_version_candidate_idx ON plan_version (candidate_id);

CREATE TABLE schedule_block (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  plan_version_id TEXT NOT NULL REFERENCES plan_version (id) ON DELETE CASCADE,
  task_id TEXT NOT NULL REFERENCES task (id),
  start_at INTEGER NOT NULL CHECK (start_at BETWEEN 0 AND 253402300799999),
  end_at INTEGER NOT NULL CHECK (end_at BETWEEN 0 AND 253402300799999),
  locked INTEGER NOT NULL CHECK (locked IN (0, 1)),
  status TEXT NOT NULL
    CHECK (status IN ('planned', 'done', 'skipped', 'moved', 'superseded')),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999),
  CHECK (end_at > start_at)
) STRICT;

-- Blocks in force by start: the overlap check, the block list and the
-- assembly of a plan's input. Superseded blocks are history.
CREATE INDEX schedule_block_active_start_idx ON schedule_block (start_at, id)
  WHERE status <> 'superseded' AND deleted_at IS NULL;
CREATE INDEX schedule_block_plan_version_idx ON schedule_block (plan_version_id);
CREATE INDEX schedule_block_task_idx ON schedule_block (task_id);

CREATE TABLE schedule_approval (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  plan_version_id TEXT NOT NULL REFERENCES plan_version (id) ON DELETE CASCADE,
  approved_at INTEGER NOT NULL CHECK (approved_at BETWEEN 0 AND 253402300799999),
  idempotency_key TEXT NOT NULL UNIQUE CHECK (length(idempotency_key) BETWEEN 1 AND 200),
  availability_version INTEGER NOT NULL CHECK (availability_version > 0),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999)
) STRICT;

CREATE INDEX schedule_approval_plan_version_idx ON schedule_approval (plan_version_id);

-- Who changed what (a block's lock, for one). Ids, codes and states only.
CREATE TABLE audit_event (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  actor TEXT NOT NULL CHECK (actor IN ('user', 'system', 'agent')),
  action TEXT NOT NULL CHECK (length(action) BETWEEN 1 AND 100),
  entity TEXT NOT NULL CHECK (length(entity) BETWEEN 1 AND 100),
  entity_id TEXT CHECK (length(entity_id) = 36),
  diff_summary TEXT
    CHECK (diff_summary IS NULL OR (json_valid(diff_summary) AND json_type(diff_summary) = 'object')),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999)
) STRICT;

CREATE INDEX audit_event_entity_idx ON audit_event (entity, entity_id);
-- The one-year retention sweep.
CREATE INDEX audit_event_created_idx ON audit_event (created_at);
