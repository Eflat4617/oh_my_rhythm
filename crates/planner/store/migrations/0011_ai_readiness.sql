-- 0011_ai_readiness.sql — what the AI path stands on before it calls anything
-- (PHASE3-PLAN §2.2, task A9): the owner's spend ledger and the template
-- catalog that type detection compares an intake with.
--
-- Shapes follow oh_my_date's 0011_llm_spend.sql (SERVER-SPEC §7.7) and the
-- template tables of its 0005 as the blueprint maps them (15 §3.3), with the
-- fork's sync fields on every table (DECISIONS D12: UUIDv7 id, version, soft
-- delete, modification time):
--   * No owner_id (one owner per file).
--   * Money is INTEGER micro-dollars (reserved_micro_usd, actual_micro_usd),
--     as agent_run.cost_micro_usd. created_at is the reservation's instant and
--     settled_at the settlement's (the reservation's, as the reference writes
--     it); updated_at is when the row last changed.
--   * llm_spend.agent_run_id references agent_run (the reference has no key).
--   * task_type_fingerprint keeps tags and keywords as JSON arrays of tokens
--     (blueprint 15 §3.3, for tsvector) and has a deleted_at.
--   * intake_session.template_id: the template the user confirmed as similar.
--
-- A reservation is never released: 'released' is allowed, as in the
-- reference, but nothing writes it. Every table is STRICT; the app supplies
-- every time.

CREATE TABLE llm_spend (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  agent_run_id TEXT REFERENCES agent_run (id),
  purpose TEXT NOT NULL CHECK (length(purpose) BETWEEN 1 AND 200),
  state TEXT NOT NULL CHECK (state IN ('reserved', 'settled', 'released')),
  reserved_micro_usd INTEGER NOT NULL
    CHECK (reserved_micro_usd BETWEEN 0 AND 1000000000000000),
  actual_micro_usd INTEGER CHECK (actual_micro_usd BETWEEN 0 AND 1000000000000000),
  input_tokens INTEGER NOT NULL CHECK (input_tokens >= 0),
  output_tokens INTEGER NOT NULL CHECK (output_tokens >= 0),
  cached_tokens INTEGER NOT NULL CHECK (cached_tokens >= 0),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  settled_at INTEGER CHECK (settled_at BETWEEN 0 AND 253402300799999),
  settle_reason TEXT CHECK (settle_reason IN ('actual', 'reserved_fallback', 'recovered')),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999),
  CHECK (cached_tokens <= input_tokens),
  -- A settled row has its time, its reason and its amount; an open one none.
  CHECK ((state = 'settled') = (settled_at IS NOT NULL)),
  CHECK ((state = 'settled') = (settle_reason IS NOT NULL)),
  CHECK ((state = 'settled') = (actual_micro_usd IS NOT NULL))
) STRICT;

-- The owner's day and month totals: rows from a window's start.
CREATE INDEX llm_spend_created_idx ON llm_spend (created_at) WHERE deleted_at IS NULL;
-- Recovery of abandoned reservations.
CREATE INDEX llm_spend_reserved_idx ON llm_spend (created_at)
  WHERE state = 'reserved' AND deleted_at IS NULL;
-- A run's cost is the sum of its rows.
CREATE INDEX llm_spend_run_idx ON llm_spend (agent_run_id) WHERE agent_run_id IS NOT NULL;

-- A reusable outline of steps. steps holds draft steps (the contract's
-- DecompositionStep), stats {sampleCount?, meanRatio?, p90Ratio?}.
CREATE TABLE task_template (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 200),
  steps TEXT NOT NULL CHECK (json_valid(steps) AND json_type(steps) = 'array'),
  stats TEXT NOT NULL CHECK (json_valid(stats) AND json_type(stats) = 'object'),
  source TEXT NOT NULL CHECK (source IN ('user', 'system')),
  confidence REAL NOT NULL CHECK (confidence BETWEEN 0 AND 1),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999)
) STRICT;

-- listTaskTemplates and detection read live templates by name, then id.
CREATE INDEX task_template_name_idx ON task_template (name, id) WHERE deleted_at IS NULL;

-- What detection learned about a template: how often the user turned it down.
CREATE TABLE task_type_fingerprint (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  template_id TEXT NOT NULL REFERENCES task_template (id) ON DELETE CASCADE,
  tags TEXT NOT NULL CHECK (json_valid(tags) AND json_type(tags) = 'array'),
  keywords TEXT NOT NULL CHECK (json_valid(keywords) AND json_type(keywords) = 'array'),
  meta TEXT NOT NULL CHECK (json_valid(meta) AND json_type(meta) = 'object'),
  false_positive_count INTEGER NOT NULL CHECK (false_positive_count >= 0),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999)
) STRICT;

CREATE INDEX task_type_fingerprint_template_idx ON task_type_fingerprint (template_id);

ALTER TABLE intake_session ADD COLUMN template_id TEXT REFERENCES task_template (id);
