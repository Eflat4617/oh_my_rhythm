-- 학기 (DECISIONS D38, PHASE4-PLAN §2.1–2.2): the `semester` extension and its
-- settings. Terms, classes and exams are the planner core's (its 0015,
-- `term` and the appointment's kind, term, course key and place), brought up
-- to date with the other planner tables before Rhythm's migrations run.
--
--   * The `semester` extension starts off on every profile. It shows the
--     term screens and lets them write; turning it off hides them while the
--     classes keep blocking their time in every plan (the data layer is not
--     the extension, as for `planner`, D17).
--   * semester_settings: the one row of the extension's switches, an app
--     setting (U4): "캘린더에 학기 보기" (on), "시험 준비" (on) and "과부하 주
--     알림" (off; what it turns on is a later migration's, with its latch).
INSERT INTO extension_preferences(extension_id,enabled) VALUES('semester',0)
ON CONFLICT(extension_id) DO NOTHING;
CREATE TABLE semester_settings(
  id INTEGER PRIMARY KEY CHECK(id=1),
  calendar_view INTEGER NOT NULL DEFAULT 1 CHECK(calendar_view IN (0,1)),
  exam_prep INTEGER NOT NULL DEFAULT 1 CHECK(exam_prep IN (0,1)),
  overload_alerts INTEGER NOT NULL DEFAULT 0 CHECK(overload_alerts IN (0,1)),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
INSERT INTO semester_settings(id) VALUES(1);
PRAGMA user_version=49;
