-- 강좌 시간 (PHASE4-PLAN §2.2 and B22; the live check V1 in
-- docs/merge/notes/campus-sources.md): the weekly meeting a Cybercampus course
-- card states (`월,수 10:30~11:45`), read with the course list and replaced
-- with the rest of the row by every sync. The 학기 timetable starts a row from
-- it; nothing else reads it.
--
--   * weekdays: ISO weekdays (1 Monday … 7 Sunday) as ascending distinct
--     digits, '13' for 월,수.
--   * start_local, end_local: `HH:MM` in Korean wall-clock time, the start
--     before the end.
--
-- All three are NULL for a course whose card shows no time or one in another
-- form (an online course, class periods, several meetings): nothing is
-- guessed. Courses stored before this schema have none until the next sync.
-- The room is not on the card, so there is no column for it.
ALTER TABLE cybercampus_courses ADD COLUMN weekdays TEXT
  CHECK(weekdays IS NULL OR (length(weekdays) BETWEEN 1 AND 7 AND weekdays NOT GLOB '*[^1-7]*'));
ALTER TABLE cybercampus_courses ADD COLUMN start_local TEXT
  CHECK(start_local IS NULL OR (start_local GLOB '[0-2][0-9]:[0-5][0-9]' AND start_local<'24:00'));
ALTER TABLE cybercampus_courses ADD COLUMN end_local TEXT
  CHECK((weekdays IS NULL AND start_local IS NULL AND end_local IS NULL)
    OR (weekdays IS NOT NULL AND start_local IS NOT NULL AND end_local IS NOT NULL
      AND end_local GLOB '[0-2][0-9]:[0-5][0-9]' AND end_local<'24:00' AND start_local<end_local));
PRAGMA user_version=52;
