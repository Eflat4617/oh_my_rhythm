-- 서버 작업 설정 (K3; PHASE8-PLAN §2.2, DECISIONS D84): the account's
-- switches for the work its server's core does, apart from this device's
-- own ledger (proactive_settings, D19). A synced record of its own
-- (server_settings). No row until a device of an account with a server
-- writes one: a profile without an account holds nothing new and sends
-- nothing new.
--
--   * cybercampus_interval_minutes: how often the server's core fetches
--     사이버캠퍼스 by itself, 30 to 1440 minutes; NULL (no row, too) when
--     only a device's 새로고침 starts it.
--   * replan_detection, overload_check, server_alerts: the server's 다시
--     맞추기 detection, 과부하 check and phone alerts, for later tasks; off.
--   * updated_at: when a device last changed the row.
CREATE TABLE server_settings(
  id INTEGER PRIMARY KEY CHECK(id=1),
  cybercampus_interval_minutes INTEGER CHECK(cybercampus_interval_minutes IS NULL OR cybercampus_interval_minutes BETWEEN 30 AND 1440),
  replan_detection INTEGER NOT NULL DEFAULT 0 CHECK(replan_detection IN (0,1)),
  overload_check INTEGER NOT NULL DEFAULT 0 CHECK(overload_check IN (0,1)),
  server_alerts INTEGER NOT NULL DEFAULT 0 CHECK(server_alerts IN (0,1)),
  updated_at TEXT
);
PRAGMA user_version=57;
