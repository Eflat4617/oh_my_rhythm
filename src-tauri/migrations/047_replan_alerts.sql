-- 다시 맞추기 detection and alerts (DECISIONS D5, D27, D34; PHASE3-PLAN §2.7):
-- while Rhythm is open, the scheduler loop looks for proposals every five
-- minutes and announces the ones it found through Rhythm's own notification
-- path, under the same quiet hours and three-per-ten-minutes limit as
-- notices, seat alerts, todo and block reminders. Both are off until the user
-- turns them on. The planner core's `notification` table is not used.
--
--   * proactive_settings.replan_detection: "다시 맞추기 제안 자동으로 찾기"
--     (설정 › 계획). Needs only the planner extension: it writes proposals,
--     it does not notify.
--   * proactive_settings.replan_alerts: "다시 맞추기 제안 알림" (설정 › 알림).
--   * planner_replan_alerts: this device's latch (DECISIONS D19: not synced),
--     one row per detected proposal it announced (SERVER-SPEC §6.5's dedupe
--     key `replan_proposal:<proposalId>`), with the proposal's expiry so old
--     rows can go. Attempts go to `calendar_reminder_attempts`, which the
--     rate limit already counts.
--   * planner_replan_alert_tokens: hashed, expiring, one-use click
--     capabilities that open the proposal on 오늘. They never outlive a
--     launch.
--
-- The planner owns `replan_proposal` and its life cycle, so neither table
-- holds a foreign key to it: a row whose proposal is gone is never due.
ALTER TABLE proactive_settings ADD COLUMN replan_detection INTEGER NOT NULL DEFAULT 0
  CHECK(replan_detection IN (0,1));
ALTER TABLE proactive_settings ADD COLUMN replan_alerts INTEGER NOT NULL DEFAULT 0
  CHECK(replan_alerts IN (0,1));
CREATE TABLE planner_replan_alerts(
  proposal_id TEXT PRIMARY KEY CHECK(length(proposal_id)=36),
  expires_at INTEGER NOT NULL,
  sent_at TEXT NOT NULL
);
CREATE INDEX planner_replan_alerts_expiry ON planner_replan_alerts(expires_at);
CREATE TABLE planner_replan_alert_tokens(
  token_hash TEXT PRIMARY KEY CHECK(length(token_hash)=64),
  proposal_id TEXT NOT NULL CHECK(length(proposal_id)=36),
  expires_at TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX planner_replan_alert_tokens_expiry ON planner_replan_alert_tokens(expires_at);
PRAGMA user_version=47;
