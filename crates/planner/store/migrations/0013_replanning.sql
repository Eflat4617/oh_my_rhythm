-- 0013_replanning.sql — replan proposals ("다시 맞추기") and the suppression a
-- rejection leaves (PHASE3-PLAN §2.7, task A11; SERVER-SPEC §3.13, §6.7).
--
-- Shapes follow oh_my_date's 0012_replanning.sql (replan_proposal,
-- replan_suppression) as the blueprint maps it (15 §3.3), with the fork's
-- sync fields (DECISIONS D12: UUIDv7 id, version, soft delete, modification
-- time):
--   * No owner_id (one owner per file); the reference's per-owner advisory
--     lock is the file's single writer.
--   * The reference's payload object becomes columns: affected_task_ids,
--     candidate and before_snapshot as JSON in the contract's camelCase
--     shapes (affected_task_ids: [id], candidate: {blocks, metrics,
--     changedBlocks, bound, flags, explanation, explanationItems},
--     before_snapshot: {capturedAt, blocks, metrics}), base_plan_version (the
--     plan's revision, the reference's basePlanRevision) and policy.
--     before_snapshot is NULL only for a row without a snapshot; a snapshot
--     that does not hold together is read as absent (FU-72).
--   * reject_reason (the user's own text, at most 500 UTF-16 units) and
--     rejected_at are columns the use cases write and never read back.
--   * base_plan_version_id and result_plan_version_id name versions of the
--     proposal's own plan.
--   * replan_suppression keeps one row per reason (unique), with its own id
--     for sync; a rejection moves its until forward.
--   * The reference's daily-cap and listing indexes are kept without the
--     owner; the indexes below also serve the foreign keys.
--
-- Every table is STRICT; the app supplies every time.

CREATE TABLE replan_proposal (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  plan_id TEXT NOT NULL REFERENCES plan (id) ON DELETE CASCADE,
  trigger_kind TEXT NOT NULL CHECK (
    trigger_kind IN ('deadline_risk', 'commitment_conflict', 'early_completion', 'user_request')
  ),
  reason_code TEXT NOT NULL CHECK (
    reason_code IN (
      'deadline_slack_negative',
      'commitment_overlap',
      'early_completion_capacity',
      'dependency_change',
      'user_request'
    )
  ),
  detected_at INTEGER NOT NULL CHECK (detected_at BETWEEN 0 AND 253402300799999),
  affected_task_ids TEXT NOT NULL
    CHECK (json_valid(affected_task_ids) AND json_type(affected_task_ids) = 'array'),
  candidate TEXT NOT NULL CHECK (json_valid(candidate) AND json_type(candidate) = 'object'),
  before_snapshot TEXT CHECK (
    before_snapshot IS NULL OR (json_valid(before_snapshot) AND json_type(before_snapshot) = 'object')
  ),
  policy TEXT NOT NULL CHECK (policy IN ('front_loaded', 'balanced', 'focus_blocked')),
  base_plan_version_id TEXT NOT NULL,
  base_plan_version INTEGER NOT NULL CHECK (base_plan_version > 0),
  availability_version INTEGER NOT NULL CHECK (availability_version > 0),
  state TEXT NOT NULL
    CHECK (state IN ('pending', 'approved', 'rejected', 'expired', 'superseded')),
  result_plan_version_id TEXT,
  reject_reason TEXT CHECK (length(reject_reason) <= 500),
  rejected_at INTEGER CHECK (rejected_at BETWEEN 0 AND 253402300799999),
  expires_at INTEGER NOT NULL CHECK (expires_at BETWEEN 0 AND 253402300799999),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999),
  CHECK (expires_at > created_at),
  CHECK ((state = 'approved') = (result_plan_version_id IS NOT NULL)),
  CHECK (state = 'rejected' OR (reject_reason IS NULL AND rejected_at IS NULL)),
  FOREIGN KEY (base_plan_version_id, plan_id) REFERENCES plan_version (id, plan_id)
    ON DELETE CASCADE,
  FOREIGN KEY (result_plan_version_id, plan_id) REFERENCES plan_version (id, plan_id)
    ON DELETE CASCADE
) STRICT;

-- At most one pending proposal per reason; the rest is history and repeats.
CREATE UNIQUE INDEX replan_proposal_pending_reason_unique ON replan_proposal (reason_code)
  WHERE state = 'pending' AND deleted_at IS NULL;
-- The daily caps count the proposals made on a local day.
CREATE INDEX replan_proposal_created_idx ON replan_proposal (created_at)
  WHERE deleted_at IS NULL;
-- The list by state, newest first, and the expiry sweep of pending ones.
CREATE INDEX replan_proposal_state_idx ON replan_proposal (state, id)
  WHERE deleted_at IS NULL;
CREATE INDEX replan_proposal_plan_idx ON replan_proposal (plan_id);
CREATE INDEX replan_proposal_base_version_idx ON replan_proposal (base_plan_version_id);
CREATE INDEX replan_proposal_result_version_idx ON replan_proposal (result_plan_version_id);

CREATE TABLE replan_suppression (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  reason_code TEXT NOT NULL UNIQUE CHECK (
    reason_code IN (
      'deadline_slack_negative',
      'commitment_overlap',
      'early_completion_capacity',
      'dependency_change',
      'user_request'
    )
  ),
  until INTEGER NOT NULL CHECK (until BETWEEN 0 AND 253402300799999),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999),
  CHECK (until > created_at)
) STRICT;
