-- 0005_task_calendar.sql — what a task needs to replace Rhythm's calendar todos
-- (DECISIONS D4, PHASE2-PLAN §2.7). These are user data and sync with the
-- task; per-device bookkeeping (a reminder's sent latch, click tokens) stays
-- in the embedding app's own tables.
--
--   * due_all_day: 1 when the due is a whole day. due_at is then the start
--     of the next day in the owner's time zone, so the due still sorts and
--     compares as an instant; the day is the local date just before it.
--   * reminder_minutes: how long before the due to remind (Rhythm's values).
--     A reminder needs a due; an all-day due allows 0 and 1440 only.
--   * origin_kind / origin_ref: what the task was made from, by natural key so
--     the link survives a restore and a sync: a notice ["<source_id>",
--     "<external_id>"] or a Cybercampus task ["<course_key>", "<category>",
--     "<item_id>"], as a JSON array of strings. Both or neither.
--
-- Column constraints may name the other columns of the row, so the rules
-- between the new columns and due_at are CHECKs here; ADD COLUMN tests them
-- against the rows that exist (all of which pass: the new columns are 0 or
-- NULL).

ALTER TABLE task ADD COLUMN due_all_day INTEGER NOT NULL DEFAULT 0
  CHECK (due_all_day IN (0, 1) AND (due_all_day = 0 OR due_at IS NOT NULL));

ALTER TABLE task ADD COLUMN reminder_minutes INTEGER
  CHECK (
    reminder_minutes IS NULL
    OR (
      reminder_minutes IN (0, 10, 30, 60, 1440)
      AND due_at IS NOT NULL
      AND (due_all_day = 0 OR reminder_minutes IN (0, 1440))
    )
  );

ALTER TABLE task ADD COLUMN origin_kind TEXT
  CHECK (origin_kind IN ('notice', 'cybercampus'));

ALTER TABLE task ADD COLUMN origin_ref TEXT
  CHECK (
    (origin_kind IS NULL) = (origin_ref IS NULL)
    AND (origin_ref IS NULL OR (json_valid(origin_ref) AND json_type(origin_ref) = 'array'))
  );

-- Finds the tasks made from one notice or Cybercampus task (a permanent
-- delete of the notice clears their link).
CREATE INDEX task_origin_idx ON task (origin_kind, origin_ref)
  WHERE origin_kind IS NOT NULL AND deleted_at IS NULL;
