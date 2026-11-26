-- 열람실 × 집중 (DECISIONS D41, PHASE4-PLAN §2.3): the 열람실 setting
-- "집중과 함께 쓰기", off until the user turns it on. While it, the planner
-- and the studium extension are on, a block reminder carries the display
-- room's fresh seat observation (one the user's own check already made) and
-- the mini window shows the focus session. It is a preference only: no seat
-- observation, source time or request schedule is stored, and nothing here
-- makes Rhythm ask the school server for seats.
ALTER TABLE studium_preferences ADD COLUMN focus INTEGER NOT NULL DEFAULT 0
  CHECK(focus IN (0,1));
PRAGMA user_version=48;
