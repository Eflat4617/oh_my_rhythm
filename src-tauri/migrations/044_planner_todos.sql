-- Rhythm's calendar todos become planner tasks (DECISIONS D4, PHASE2-PLAN
-- §2.7): one todo model for the calendar, the week pane, reminders, the
-- `.ics` export and the planner. Just before this script, in the same
-- transaction, `storage::calendar::move_todos_to_tasks` copied every
-- `calendar_todos` row into the Inbox as a `task` (new UUIDv7 ids in
-- creation order, local day and time turned into the owner's instants, the
-- notice link kept by its natural key) and listed which task each todo became
-- in `temp.calendar_todo_tasks`.
--
--   * task_reminder_state: this device's reminder latch (DECISIONS D19: not
--     synced). A row says the reminder for this due and reminder choice was
--     handed to the OS; changing either through any command rearms it, as
--     editing the day, time or reminder did. A todo's `reminder_sent` becomes
--     a row for the task it became.
--   * calendar_reminder_tokens: click tokens now name the task. They never
--     outlive a launch, so none are carried over.
--
-- The planner owns the `task` table and its life cycle, so neither table
-- holds a foreign key to it: a row whose task is gone is never due.
CREATE TABLE task_reminder_state(
  task_id TEXT PRIMARY KEY CHECK(length(task_id)=36),
  due_at INTEGER NOT NULL,
  due_all_day INTEGER NOT NULL CHECK(due_all_day IN (0,1)),
  reminder_minutes INTEGER NOT NULL
);
INSERT INTO task_reminder_state(task_id,due_at,due_all_day,reminder_minutes)
  SELECT t.id,t.due_at,t.due_all_day,t.reminder_minutes
  FROM temp.calendar_todo_tasks m
  JOIN calendar_todos c ON c.id=m.todo_id
  JOIN task t ON t.id=m.task_id
  WHERE c.reminder_sent=1 AND t.due_at IS NOT NULL AND t.reminder_minutes IS NOT NULL;
DROP TABLE temp.calendar_todo_tasks;
DROP TABLE calendar_reminder_tokens;
-- A permanent delete of a notice clears the tasks' origin in code now
-- (`Store::purge_trashed`), so the version and update time move (D12).
DROP TRIGGER calendar_todos_document_deleted;
DROP TABLE calendar_todos;
CREATE TABLE calendar_reminder_tokens(
  token_hash TEXT PRIMARY KEY CHECK(length(token_hash)=64),
  task_id TEXT NOT NULL CHECK(length(task_id)=36),
  expires_at TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX calendar_reminder_tokens_expiry ON calendar_reminder_tokens(expires_at);
PRAGMA user_version=44;
