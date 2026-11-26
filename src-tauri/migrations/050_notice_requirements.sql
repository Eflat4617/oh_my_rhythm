-- 공지에서 요건 읽기 (DECISIONS D9, D44; PHASE4-PLAN §2.1 and §2.6): the AI
-- 도우미's switch for reading a public notice's requirements, deliverables and
-- deadline into 계획 세우기 when the person presses it on the notice.
--
--   * notice_requirements: on, an app setting (U4). It reads only while the
--     `assistant` and `planner` extensions are on and the AI 도우미 is set up
--     (both extensions start off); off, 계획 세우기 on a notice keeps Rhythm's
--     deterministic prefill and nothing is sent. Cybercampus course notices
--     are never read, whatever it says.
ALTER TABLE assistant_settings ADD COLUMN notice_requirements INTEGER NOT NULL DEFAULT 1 CHECK(notice_requirements IN (0,1));
PRAGMA user_version=50;
