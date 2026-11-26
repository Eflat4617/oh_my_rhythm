-- 0006_intake.sql — manual planning intake (PHASE2-PLAN §2.8, task A2): goals,
-- the intake interview and its answers, the decomposition draft (an agent
-- proposal of a recorded run), and the estimates an approval writes.
--
-- Shapes follow oh_my_date's 0005_intake_estimation_agent.sql and 0014 as the
-- blueprint maps them (15 §3.3), with the fork's sync fields on every table
-- (DECISIONS D12: UUIDv7 id, version, soft delete, modification time):
--   * No owner_id (one owner per file).
--   * task_template, task_type_fingerprint and intake_session.template_id are
--     left for the AI slice (phase 3): without templates detection is always
--     "new". ADD COLUMN can add the reference later (its default is NULL).
--   * intake_approval and intake_approval_step are not created: approval is
--     one transaction here. A task names its goal itself (goal_id,
--     goal_position), which replaces the ledger the reference reads goals from.
--   * agent_run.cost_usd becomes integer micro-dollars (cost_micro_usd).
--   * estimate_evidence is not created (nothing reads it).
--   * intake_session.origin_kind / origin_ref: the fork's link to what the
--     work came from (a notice or a Cybercampus task, as on task in 0005).
--     Approval copies it onto the tasks it makes.
--
-- JSON columns hold the contract's camelCase shapes. Every table is STRICT;
-- the app supplies every time.

CREATE TABLE goal (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  title TEXT NOT NULL CHECK (length(title) BETWEEN 1 AND 200),
  target_date TEXT CHECK (target_date GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
  status TEXT NOT NULL CHECK (status IN ('active', 'completed', 'archived')),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999)
) STRICT;

-- listGoals: newest first, (created_at, id) keyset.
CREATE INDEX goal_created_idx ON goal (created_at, id) WHERE deleted_at IS NULL;

-- The goal whose approval made the task and the task's place in that goal's
-- list (step order, after the goal's earlier tasks). Both or neither.
ALTER TABLE task ADD COLUMN goal_id TEXT REFERENCES goal (id);

ALTER TABLE task ADD COLUMN goal_position INTEGER
  CHECK (goal_position >= 0 AND (goal_id IS NULL) = (goal_position IS NULL));

CREATE UNIQUE INDEX task_goal_position_unique ON task (goal_id, goal_position)
  WHERE goal_id IS NOT NULL;

CREATE TABLE intake_session (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  goal_id TEXT NOT NULL REFERENCES goal (id),
  state TEXT NOT NULL CHECK (state IN (
    'created',
    'type_detection',
    'clarification',
    'needs_input',
    'decomposition',
    'feasibility_check',
    'plan_proposals',
    'awaiting_approval',
    'scheduled',
    'cancelled',
    'failed'
  )),
  input TEXT NOT NULL CHECK (json_valid(input) AND json_type(input) = 'object'),
  origin_kind TEXT CHECK (origin_kind IN ('notice', 'cybercampus')),
  origin_ref TEXT,
  detected_type TEXT
    CHECK (detected_type IS NULL OR (json_valid(detected_type) AND json_type(detected_type) = 'object')),
  round INTEGER NOT NULL CHECK (round > 0),
  manual INTEGER NOT NULL CHECK (manual IN (0, 1)),
  error TEXT CHECK (error IS NULL OR (json_valid(error) AND json_type(error) = 'object')),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999),
  CHECK (
    (origin_kind IS NULL) = (origin_ref IS NULL)
    AND (origin_ref IS NULL OR (json_valid(origin_ref) AND json_type(origin_ref) = 'array'))
  )
) STRICT;

CREATE INDEX intake_session_goal_idx ON intake_session (goal_id);

-- One row per answered, skipped or "I don't know" question. answer is
-- {"action": …, "value"?: …}; question_text is the prompt as it was shown.
CREATE TABLE intake_answer (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  session_id TEXT NOT NULL REFERENCES intake_session (id) ON DELETE CASCADE,
  question_key TEXT NOT NULL CHECK (question_key IN (
    'deliverable',
    'dueAt',
    'estimatedScope',
    'currentProgress',
    'availabilityConfirmed',
    'prerequisites',
    'priority',
    'maxFocusMinutes',
    'reviewNeeded'
  )),
  question_text TEXT NOT NULL CHECK (length(question_text) <= 300),
  answer TEXT NOT NULL CHECK (json_valid(answer) AND json_type(answer) = 'object'),
  skipped INTEGER NOT NULL CHECK (skipped IN (0, 1)),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999)
) STRICT;

CREATE INDEX intake_answer_session_idx ON intake_answer (session_id, created_at, id);

-- Metadata of an AI (or deterministic) run. Never prompt or response text.
CREATE TABLE agent_run (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  purpose TEXT NOT NULL CHECK (length(purpose) BETWEEN 1 AND 100),
  prompt_id_version TEXT NOT NULL CHECK (length(prompt_id_version) BETWEEN 1 AND 100),
  model TEXT NOT NULL CHECK (length(model) BETWEEN 1 AND 200),
  provider TEXT NOT NULL CHECK (length(provider) BETWEEN 1 AND 200),
  tokens_in INTEGER NOT NULL CHECK (tokens_in >= 0),
  tokens_out INTEGER NOT NULL CHECK (tokens_out >= 0),
  cost_micro_usd INTEGER NOT NULL CHECK (cost_micro_usd BETWEEN 0 AND 1000000000000000),
  latency_ms INTEGER NOT NULL CHECK (latency_ms >= 0),
  status TEXT NOT NULL
    CHECK (status IN ('pending', 'succeeded', 'failed', 'budget_exceeded', 'cancelled')),
  redaction_report TEXT NOT NULL
    CHECK (json_valid(redaction_report) AND json_type(redaction_report) = 'object'),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999)
) STRICT;

CREATE INDEX agent_run_created_idx ON agent_run (created_at, id);

-- What a run proposed. A session's draft is the newest proposal of kind
-- 'intake.decomposition:<session id>'.
CREATE TABLE agent_proposal (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  run_id TEXT NOT NULL REFERENCES agent_run (id) ON DELETE CASCADE,
  kind TEXT NOT NULL CHECK (length(kind) BETWEEN 1 AND 200),
  payload TEXT NOT NULL CHECK (json_valid(payload) AND json_type(payload) = 'object'),
  schema_ok INTEGER NOT NULL CHECK (schema_ok IN (0, 1)),
  policy_ok INTEGER NOT NULL CHECK (policy_ok IN (0, 1)),
  constraint_ok INTEGER NOT NULL CHECK (constraint_ok IN (0, 1)),
  decision TEXT NOT NULL CHECK (decision IN ('pending', 'approved', 'rejected', 'expired')),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999)
) STRICT;

CREATE INDEX agent_proposal_kind_idx ON agent_proposal (kind, created_at, id);
CREATE INDEX agent_proposal_run_idx ON agent_proposal (run_id);

-- A task's duration estimate in minutes; at most one current per task.
CREATE TABLE estimate (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  task_id TEXT NOT NULL REFERENCES task (id) ON DELETE CASCADE,
  p50_min INTEGER NOT NULL CHECK (p50_min >= 0),
  p90_min INTEGER NOT NULL CHECK (p90_min >= p50_min),
  method TEXT NOT NULL CHECK (method IN ('prior', 'template', 'personal', 'llm')),
  confidence REAL NOT NULL CHECK (confidence >= 0 AND confidence <= 1),
  is_current INTEGER NOT NULL CHECK (is_current IN (0, 1)),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999)
) STRICT;

CREATE UNIQUE INDEX estimate_current_unique ON estimate (task_id)
  WHERE is_current = 1 AND deleted_at IS NULL;
