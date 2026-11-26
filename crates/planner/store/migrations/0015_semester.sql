-- 0015_semester.sql — terms, and the fork's fields of an appointment that
-- make it a class or an exam (DECISIONS D38, PHASE4-PLAN §2.2, task A17).
--
-- Fork-only schema: the contract has no terms and no kinds of appointment.
-- A class or an exam is an appointment (commitment_event) of its kind, so
-- availability, planning, Today, the .ics export and replan detection read
-- it as they read any appointment. Conventions as in 0001: STRICT tables,
-- dates as YYYY-MM-DD text, instants as INTEGER milliseconds, no SQL
-- defaults for time; new tables carry the sync fields of D12 (UUIDv7 id,
-- version, soft delete, update time).

-- One term (학기): the days start_date to end_date, both included. Live
-- terms do not overlap and last 7 to 200 days; the app checks both (the
-- overlap needs the other rows), the length is checked here too.
CREATE TABLE term (
  id TEXT PRIMARY KEY CHECK (length(id) = 36),
  title TEXT NOT NULL CHECK (length(title) BETWEEN 1 AND 40),
  start_date TEXT NOT NULL
    CHECK (start_date GLOB '[0-9][0-9][0-9][0-9]-[01][0-9]-[0-3][0-9]'),
  end_date TEXT NOT NULL
    CHECK (end_date GLOB '[0-9][0-9][0-9][0-9]-[01][0-9]-[0-3][0-9]'),
  created_at INTEGER NOT NULL CHECK (created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK (updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL CHECK (version > 0),
  deleted_at INTEGER CHECK (deleted_at BETWEEN 0 AND 253402300799999),
  CHECK (julianday(end_date) - julianday(start_date) BETWEEN 6 AND 199)
) STRICT;

CREATE INDEX term_start_idx ON term (start_date, id) WHERE deleted_at IS NULL;

-- What an appointment is: an appointment of any kind (the default, and the
-- only kind an imported one has), a class of a term, or an exam.
ALTER TABLE commitment_event ADD COLUMN kind TEXT NOT NULL DEFAULT 'appointment'
  CHECK (kind IN ('appointment', 'class', 'exam') AND (kind = 'appointment' OR source <> 'google'));

-- The term of a class (required) or of an exam (optional). A plain
-- appointment belongs to no term.
ALTER TABLE commitment_event ADD COLUMN term_id TEXT REFERENCES term (id)
  CHECK (
    (kind = 'appointment' AND term_id IS NULL)
    OR (kind = 'class' AND term_id IS NOT NULL)
    OR kind = 'exam'
  );

-- The Cybercampus course key of a class or an exam (eClass's own key, a
-- natural key with no foreign key: the course list is Rhythm's table).
ALTER TABLE commitment_event ADD COLUMN course_key TEXT
  CHECK (course_key IS NULL OR (length(course_key) BETWEEN 1 AND 64 AND kind <> 'appointment'));

-- Where it happens, as the owner wrote it.
ALTER TABLE commitment_event ADD COLUMN location TEXT
  CHECK (location IS NULL OR length(location) BETWEEN 1 AND 60);

-- The classes and exams of a term (a timetable read, a term's date change).
CREATE INDEX commitment_event_term_idx ON commitment_event (term_id, id)
  WHERE deleted_at IS NULL AND term_id IS NOT NULL;

-- The exam a goal prepares for (PHASE4-PLAN §2.5; written by the exam
-- preparation of task A18, which also keeps one live goal per exam).
ALTER TABLE goal ADD COLUMN exam_commitment_id TEXT REFERENCES commitment_event (id);

CREATE INDEX goal_exam_idx ON goal (exam_commitment_id)
  WHERE exam_commitment_id IS NOT NULL;
