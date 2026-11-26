-- 학생식당 식단 (B23; PHASE4-PLAN §2.7, DECISIONS D45, D46, U26): the
-- 학생식당's weekly menu, read from the school homepage's data request when
-- the person presses 식단 받기, or once a day while they turned the automatic
-- 받기 on (the request is in `docs/merge/notes/campus-sources.md`).
--
--   * campus_settings gains "학생식당 식단" and "하루 한 번 자동으로 받기",
--     both off on every profile; they are app settings like the other two.
--   * campus_cafeteria_weeks: the weeks read (each week's Monday, a local
--     day), when, the week's origin note as plain text lines, and the corners
--     left out (a name or dishes too long to be the school's).
--     campus_cafeteria_items: their dishes by day, one row per corner in the
--     school's order. A week read with no dish on a day has no row for that
--     day: the day had no menu. A re-read replaces a week's rows. A cache of
--     public data the app can read again: never synced (D46), and it holds no
--     user data.
--   * campus_cafeteria_state: the one row of how the last 받기 ended, whether
--     the automatic 받기 started it, and the local day the menu was last
--     received or automatically tried, which holds the automatic 받기 to once
--     a day.
ALTER TABLE campus_settings ADD COLUMN cafeteria_menu INTEGER NOT NULL DEFAULT 0 CHECK(cafeteria_menu IN (0,1));
ALTER TABLE campus_settings ADD COLUMN cafeteria_daily INTEGER NOT NULL DEFAULT 0 CHECK(cafeteria_daily IN (0,1));
CREATE TABLE campus_cafeteria_weeks(
  monday TEXT PRIMARY KEY CHECK(monday GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
  fetched_at TEXT NOT NULL,
  origin TEXT NOT NULL DEFAULT '' CHECK(length(origin)<=4000),
  skipped INTEGER NOT NULL DEFAULT 0 CHECK(skipped>=0)
);
CREATE TABLE campus_cafeteria_items(
  monday TEXT NOT NULL REFERENCES campus_cafeteria_weeks(monday) ON DELETE CASCADE,
  day TEXT NOT NULL CHECK(day GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]' AND day>=monday),
  position INTEGER NOT NULL CHECK(position>=0),
  corner TEXT NOT NULL CHECK(length(corner)<=40),
  menu TEXT NOT NULL CHECK(length(menu) BETWEEN 1 AND 1000),
  PRIMARY KEY(day,position)
);
CREATE INDEX campus_cafeteria_items_week ON campus_cafeteria_items(monday);
CREATE TABLE campus_cafeteria_state(
  id INTEGER PRIMARY KEY CHECK(id=1),
  attempted_at TEXT,
  automatic INTEGER CHECK(automatic IS NULL OR automatic IN (0,1)),
  result TEXT CHECK(result IS NULL OR result IN ('ok','failed')),
  error TEXT,
  daily_on TEXT CHECK(daily_on IS NULL OR daily_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]')
);
INSERT INTO campus_cafeteria_state(id) VALUES(1);
PRAGMA user_version=54;
