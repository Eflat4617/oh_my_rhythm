-- 0012_estimation.sql — estimation learning (PHASE3-PLAN §2.6, task A10;
-- SERVER-SPEC §3.14, §4.6, §6.6): the owner's exclusion of a sample, which
-- estimates learning starts from, and each approved task's context.
--
-- Shapes follow oh_my_date's 0012_estimation_feedback_excluded.sql and the
-- blueprint (15 §3.3), with the fork's changes:
--   * estimation_feedback.excluded: the owner left the sample out ("내 패턴").
--     The 'excluded' quality stays allowed, as in the reference, but nothing
--     writes it.
--   * estimate.is_base: an estimate an approval or the user made. Learning
--     writes rows that are not bases and always starts again from the task's
--     latest base (the reference starts from the earliest row, its only
--     base). Existing rows are bases.
--   * task_step replaces the reference's approval ledger
--     (intake_approval_step, intake_session.template_id, the decomposition
--     draft's step kinds) as learning's context: the session, step, step kind
--     and confirmed template of a task an approval made. Tasks approved before
--     this migration have no context and learn only in the owner-wide group
--     (not backfilled: PHASE3-PLAN §2.6). task_id is the row's id (D12).
--   * estimate_evidence is still not created (0006): nothing reads it.
--
-- Every table is STRICT; the app supplies every time.

ALTER TABLE estimation_feedback ADD COLUMN excluded INTEGER NOT NULL DEFAULT 0
  CHECK (excluded IN (0, 1));

ALTER TABLE estimate ADD COLUMN is_base INTEGER NOT NULL DEFAULT 1
  CHECK (is_base IN (0, 1));

-- Learning reads a task's latest base and the profile its newest samples.
CREATE INDEX estimate_task_idx ON estimate (task_id, is_base, created_at, id)
  WHERE deleted_at IS NULL;
CREATE INDEX estimation_feedback_window_idx ON estimation_feedback (created_at, id)
  WHERE deleted_at IS NULL;

CREATE TABLE task_step (
  task_id TEXT PRIMARY KEY CHECK (length(task_id) = 36) REFERENCES task (id),
  session_id TEXT NOT NULL REFERENCES intake_session (id),
  step_key TEXT NOT NULL CHECK (length(step_key) BETWEEN 2 AND 3),
  kind TEXT NOT NULL CHECK (kind IN ('prep', 'work', 'review', 'buffer')),
  template_id TEXT REFERENCES task_template (id),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999)
) STRICT;

-- A template reset forgets the samples of the template's tasks.
CREATE INDEX task_step_template_idx ON task_step (template_id) WHERE template_id IS NOT NULL;
CREATE INDEX task_step_session_idx ON task_step (session_id);
