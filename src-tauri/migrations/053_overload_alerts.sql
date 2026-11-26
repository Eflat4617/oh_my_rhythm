-- 과부하 주 알림 (PHASE4-PLAN §2.4 and B21, DECISIONS D5, D42, D46): once a
-- day, at the first scheduler wake from 09:00 in the planner owner's zone, the
-- loop reads the load of this week and the three after it and announces the
-- earliest overloaded week not announced yet through Rhythm's own
-- notification path, under the same quiet hours and three-per-ten-minutes
-- limit as notices, seat alerts, todo, block and 다시 맞추기 reminders. The
-- choice itself is 049's `semester_settings.overload_alerts` (off).
--
--   * planner_overload_alerts: this device's latch (D46: not synced), one row
--     per week (its Monday in the owner's zone) and level it announced, so a
--     week is announced once at a level.
--   * planner_overload_alert_tokens: hashed, expiring, one-use click
--     capabilities that open the week in the term view. They never outlive a
--     launch.
--   * planner_overload_check: the one row of the owner's day whose check is
--     done (its alert sent, or nothing to announce), so a day is checked
--     once, across launches too.
--
-- Weeks are read from the planner's tables at each check; nothing here
-- refers to them.
CREATE TABLE planner_overload_alerts(
  week_start TEXT NOT NULL
    CHECK(week_start GLOB '[0-9][0-9][0-9][0-9]-[0-1][0-9]-[0-3][0-9]'),
  level TEXT NOT NULL CHECK(level IN ('tight','overloaded')),
  sent_at TEXT NOT NULL,
  PRIMARY KEY(week_start, level)
);
CREATE TABLE planner_overload_alert_tokens(
  token_hash TEXT PRIMARY KEY CHECK(length(token_hash)=64),
  week_start TEXT NOT NULL
    CHECK(week_start GLOB '[0-9][0-9][0-9][0-9]-[0-1][0-9]-[0-3][0-9]'),
  expires_at TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX planner_overload_alert_tokens_expiry ON planner_overload_alert_tokens(expires_at);
CREATE TABLE planner_overload_check(
  id INTEGER PRIMARY KEY CHECK(id=1),
  checked_on TEXT
    CHECK(checked_on IS NULL OR checked_on GLOB '[0-9][0-9][0-9][0-9]-[0-1][0-9]-[0-3][0-9]')
);
INSERT INTO planner_overload_check(id) VALUES(1);
PRAGMA user_version=53;
