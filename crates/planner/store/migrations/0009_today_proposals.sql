-- 0009_today_proposals.sql — shrink and reschedule proposals made on the
-- Today view, kept until they are approved (PHASE2-PLAN §3 task A7;
-- SERVER-SPEC §6.2).
--
-- The shape follows oh_my_date's 0010_daily_storage.sql (today_proposal) as
-- the blueprint maps it (15 §3.3), with the fork's sync fields (DECISIONS
-- D12: UUIDv7 id, version, soft delete, modification time):
--   * No owner_id (one owner per file).
--   * The reference's payload object becomes columns: plan_id, kind, date,
--     time_zone, base_plan_version, and the two block lists as JSON arrays in
--     the contract's camelCase shapes (blocks: [{blockId, taskId, startAt,
--     endAt}], candidate_blocks: [{taskId, startAt, endAt}]).
--   * base_plan_version_id names a version of the proposal's own plan.
--   * approved_version_id (not in the reference) names the version the
--     approval made, so an approval sent again with its key finds it; it is
--     set exactly when the state is approved.
--   * availability_version is the availability version when the proposal was
--     made (the reference records the plan's, SERVER-SPEC §9.6).
--   * The reference's (owner_id, created_at) and (owner_id, expires_at)
--     indexes serve no query here; the indexes below serve the foreign keys.
--
-- STRICT; the app supplies every time.

CREATE TABLE today_proposal (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  plan_id TEXT NOT NULL REFERENCES plan (id) ON DELETE CASCADE,
  kind TEXT NOT NULL CHECK (kind IN ('shrink', 'reschedule')),
  date TEXT NOT NULL CHECK (date GLOB '[0-9][0-9][0-9][0-9]-[01][0-9]-[0-3][0-9]'),
  time_zone TEXT NOT NULL CHECK (length(time_zone) > 0),
  blocks TEXT NOT NULL CHECK (json_valid(blocks) AND json_type(blocks) = 'array'),
  candidate_blocks TEXT NOT NULL
    CHECK (json_valid(candidate_blocks) AND json_type(candidate_blocks) = 'array'),
  base_plan_version_id TEXT NOT NULL,
  base_plan_version INTEGER NOT NULL CHECK (base_plan_version > 0),
  availability_version INTEGER NOT NULL CHECK (availability_version > 0),
  state TEXT NOT NULL CHECK (state IN ('pending', 'approved', 'expired')),
  approved_version_id TEXT,
  expires_at INTEGER NOT NULL CHECK (expires_at BETWEEN 0 AND 253402300799999),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999),
  CHECK ((state = 'approved') = (approved_version_id IS NOT NULL)),
  FOREIGN KEY (base_plan_version_id, plan_id) REFERENCES plan_version (id, plan_id)
    ON DELETE CASCADE,
  FOREIGN KEY (approved_version_id, plan_id) REFERENCES plan_version (id, plan_id)
    ON DELETE CASCADE
) STRICT;

CREATE INDEX today_proposal_plan_idx ON today_proposal (plan_id);
CREATE INDEX today_proposal_base_version_idx ON today_proposal (base_plan_version_id);
CREATE INDEX today_proposal_approved_version_idx ON today_proposal (approved_version_id);
