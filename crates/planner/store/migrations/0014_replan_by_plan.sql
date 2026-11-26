-- 0014_replan_by_plan.sql — replan proposals and the suppression a rejection
-- leaves, keyed by plan and reason (DECISIONS D34, task A12; SERVER-SPEC
-- §6.7.2).
--
-- 0013 kept the spec's owner-wide keys: one pending proposal per reason and
-- one suppression per reason. With several plans in force (D33) a proposal
-- of one plan would then supersede, hide or hold back another plan's
-- proposal with the same reason. The fork keys both by (plan, reason); the
-- daily caps stay owner-wide (they count rows, no key is needed).
--
--   * The partial unique index of pending proposals moves to
--     (plan_id, reason_code). Every file satisfies it already: 0013 allowed
--     at most one pending proposal per reason.
--   * replan_suppression is rebuilt with plan_id (cascading with its plan,
--     like replan_proposal) and UNIQUE (plan_id, reason_code), which also
--     serves the foreign key. A suppression of 0013 held its reason back for
--     every plan; here it holds back, until the same instant, each plan that
--     has a rejected proposal with the reason (the plans a rejection held
--     back under D34), and no other. The plan of the reason's latest
--     rejection keeps the row's id; another plan's row takes the id of that
--     plan's latest rejected proposal with the reason (a UUIDv7 no other
--     suppression has). A suppression whose reason has no live rejected
--     proposal held nothing back under D34 and is dropped.
--
-- Every table is STRICT; the app supplies every time.

DROP INDEX replan_proposal_pending_reason_unique;
-- At most one pending proposal per plan and reason.
CREATE UNIQUE INDEX replan_proposal_pending_reason_unique
  ON replan_proposal (plan_id, reason_code)
  WHERE state = 'pending' AND deleted_at IS NULL;

CREATE TABLE replan_suppression_by_plan (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  plan_id TEXT NOT NULL REFERENCES plan (id) ON DELETE CASCADE,
  reason_code TEXT NOT NULL CHECK (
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
  UNIQUE (plan_id, reason_code),
  CHECK (until > created_at)
) STRICT;

WITH rejected AS (
  SELECT id, plan_id, reason_code,
         row_number() OVER (PARTITION BY plan_id, reason_code
                            ORDER BY rejected_at DESC, id DESC) AS of_plan,
         row_number() OVER (PARTITION BY reason_code
                            ORDER BY rejected_at DESC, id DESC) AS of_reason
    FROM replan_proposal
   WHERE state = 'rejected' AND deleted_at IS NULL
)
INSERT INTO replan_suppression_by_plan
  (id, plan_id, reason_code, until, created_at, updated_at, version, deleted_at)
SELECT CASE WHEN rejected.of_reason = 1 THEN held.id ELSE rejected.id END,
       rejected.plan_id, held.reason_code, held.until, held.created_at, held.updated_at,
       held.version, held.deleted_at
  FROM rejected
  JOIN replan_suppression AS held ON held.reason_code = rejected.reason_code
 WHERE rejected.of_plan = 1;

DROP TABLE replan_suppression;
ALTER TABLE replan_suppression_by_plan RENAME TO replan_suppression;
