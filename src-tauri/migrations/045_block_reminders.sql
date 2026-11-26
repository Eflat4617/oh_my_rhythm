-- Block reminders (DECISIONS D5, D20; PHASE2-PLAN §2.9): shortly before a
-- planner block starts, Rhythm's own notification path announces it while the
-- app is open, under the same quiet hours and three-per-ten-minutes limit as
-- notices, seat alerts and todo reminders. The planner core's `notification`
-- table is not used; this device keeps its own ledger.
--
--   * proactive_settings.block_reminders: the "블록 시작 전 알림" choice, off
--     until the user turns it on.
--   * planner_block_reminders: this device's latch (DECISIONS D19: not synced),
--     one row per block and start it was announced for, so a block whose start
--     moves is announced again (SERVER-SPEC §6.5's dedupe key
--     `session_reminder:<blockId>:<startAt>`). Attempts go to
--     `calendar_reminder_attempts`, which the rate limit already counts.
--   * planner_block_reminder_tokens: hashed, expiring, one-use click
--     capabilities that open 오늘. They never outlive a launch.
--
-- The planner owns `schedule_block` and its life cycle, so neither table holds
-- a foreign key to it: a row whose block is gone is never due.
ALTER TABLE proactive_settings ADD COLUMN block_reminders INTEGER NOT NULL DEFAULT 0
  CHECK(block_reminders IN (0,1));
CREATE TABLE planner_block_reminders(
  block_id TEXT NOT NULL CHECK(length(block_id)=36),
  start_at INTEGER NOT NULL,
  sent_at TEXT NOT NULL,
  PRIMARY KEY(block_id,start_at)
);
CREATE INDEX planner_block_reminders_start ON planner_block_reminders(start_at);
CREATE TABLE planner_block_reminder_tokens(
  token_hash TEXT PRIMARY KEY CHECK(length(token_hash)=64),
  block_id TEXT NOT NULL CHECK(length(block_id)=36),
  expires_at TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX planner_block_reminder_tokens_expiry ON planner_block_reminder_tokens(expires_at);
PRAGMA user_version=45;
