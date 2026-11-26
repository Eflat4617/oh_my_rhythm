-- 생활 정보 (DECISIONS D45, D46; PHASE4-PLAN §2.1 and §2.7): the `campus`
-- extension, its switches, and the academic calendar read from the school
-- homepage when the person presses 받기.
--
--   * The `campus` extension starts off on every profile.
--   * campus_settings: the one row of its switches, an app setting (U4):
--     "학사 일정" (on) and "기숙사 식단" (off: it suits only dormitory
--     residents). The dormitory's weekly menu posts are the feed mirror's
--     `dorm-menu` notices; nothing about them is stored here.
--   * campus_calendar_years, campus_events: the academic years read so far and
--     their events, the page's rows in page order. A re-read replaces a year's
--     rows. A cache of public data the app can read again: never synced
--     (D46), and it holds no user data.
--   * campus_calendar_state: the one row of how the last 받기 ended and the
--     academic years the page offered then (a JSON array, newest first, as its
--     tabs are), which name the tab of a year.
INSERT INTO extension_preferences(extension_id,enabled) VALUES('campus',0)
ON CONFLICT(extension_id) DO NOTHING;
CREATE TABLE campus_settings(
  id INTEGER PRIMARY KEY CHECK(id=1),
  academic_calendar INTEGER NOT NULL DEFAULT 1 CHECK(academic_calendar IN (0,1)),
  dorm_menu INTEGER NOT NULL DEFAULT 0 CHECK(dorm_menu IN (0,1)),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
INSERT INTO campus_settings(id) VALUES(1);
CREATE TABLE campus_calendar_years(
  year INTEGER PRIMARY KEY CHECK(year BETWEEN 2000 AND 2100),
  fetched_at TEXT NOT NULL,
  skipped INTEGER NOT NULL CHECK(skipped>=0)
);
CREATE TABLE campus_events(
  id INTEGER PRIMARY KEY,
  year INTEGER NOT NULL REFERENCES campus_calendar_years(year) ON DELETE CASCADE,
  position INTEGER NOT NULL CHECK(position>=0),
  start_day TEXT NOT NULL CHECK(start_day GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
  end_day TEXT NOT NULL CHECK(end_day GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]' AND end_day>=start_day),
  title TEXT NOT NULL CHECK(length(title) BETWEEN 1 AND 200),
  UNIQUE(year,position)
);
CREATE INDEX campus_events_days ON campus_events(start_day,end_day);
CREATE TABLE campus_calendar_state(
  id INTEGER PRIMARY KEY CHECK(id=1),
  offered_years TEXT NOT NULL DEFAULT '[]',
  attempted_year INTEGER,
  attempted_at TEXT,
  result TEXT CHECK(result IS NULL OR result IN ('ok','failed')),
  error TEXT
);
INSERT INTO campus_calendar_state(id) VALUES(1);
PRAGMA user_version=51;
