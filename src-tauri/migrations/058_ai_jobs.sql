-- AI 작업의 자리 (PHASE8-PLAN §2.5, DECISIONS D87, U42, U43; task B36): an
-- AI task a person pressed on one device and another place runs. On a
-- device logged in to a Rhythm 계정 whose server holds the operator's shared
-- key, 단계 나누기, 말로 적기 (할 일·약속) and 공지 요건 읽기 become one row
-- here; device sync carries it to the account's server core, which claims
-- it, runs the use-case on its own store and writes how it ended. The
-- result comes back as ordinary rows (the interview's draft, the run, the
-- spend) and, for the reads whose drafts are not stored, in `result`.
--
--   * kind: decomposition, task_parse, commitment_parse or notice_read.
--   * executor: who runs it; `server` (the account's core with the shared
--     key) or `chatgpt` (a device with ChatGPT connected, B37).
--   * request: what the executor needs, as a JSON object: the interview's
--     id and the run a decomposition was prepared under, the note and time
--     zone of a 말로 적기, a notice's title, text (16 KiB) and dates (the
--     server keeps no feed).
--   * requested_by: the device sync id of the device whose person pressed it.
--   * state: queued, running (claimed_by and claimed_until, five minutes),
--     done (result for a read), failed (error), expired (no one took it in
--     ten minutes, or the claim lapsed too late), cancelled (the person
--     stopped it, or the interview moved on). A CHECK ties the state to the
--     fields it needs, so they merge as one (DECISIONS D56).
--   * result, error: JSON objects; an error is a code and its Korean
--     sentence. run_id: the agent_run the executor made.
--   * stop: the device that asked stopped it (취소, 직접 쓰기). Only that
--     device writes it and only the executor reads it, outside the state's
--     fields: a 취소 that crosses an executor's claim still reaches the
--     executor (a merge keeps both), which then ends the job cancelled.
--   * Times are UTC milliseconds, as the planner's. A finished row is
--     deleted (a tombstone): the requesting device deletes a read it
--     consumed, the server core sweeps the rest after an hour.
--
-- Every column is synced (record `ai_job`, keyed by id). Never a key: the
-- shared key stays in the server's memory (U43).
CREATE TABLE ai_job(
  id TEXT PRIMARY KEY CHECK(length(id)=36),
  kind TEXT NOT NULL CHECK(kind IN ('decomposition','task_parse','commitment_parse','notice_read')),
  executor TEXT NOT NULL CHECK(executor IN ('server','chatgpt')),
  request TEXT NOT NULL CHECK(json_valid(request) AND json_type(request)='object' AND length(request)<=65536),
  requested_by TEXT NOT NULL CHECK(length(requested_by) BETWEEN 1 AND 200),
  state TEXT NOT NULL CHECK(state IN ('queued','running','done','failed','expired','cancelled')),
  claimed_by TEXT CHECK(claimed_by IS NULL OR length(claimed_by) BETWEEN 1 AND 200),
  claimed_until INTEGER CHECK(claimed_until IS NULL OR claimed_until BETWEEN 0 AND 253402300799999),
  result TEXT CHECK(result IS NULL OR (json_valid(result) AND json_type(result)='object' AND length(result)<=262144)),
  error TEXT CHECK(error IS NULL OR (json_valid(error) AND json_type(error)='object' AND length(error)<=4096)),
  run_id TEXT CHECK(run_id IS NULL OR length(run_id)=36),
  stop INTEGER NOT NULL DEFAULT 0 CHECK(stop IN (0,1)),
  created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 253402300799999),
  updated_at INTEGER NOT NULL CHECK(updated_at BETWEEN 0 AND 253402300799999),
  version INTEGER NOT NULL DEFAULT 1 CHECK(version>0),
  CHECK(state<>'queued' OR (claimed_by IS NULL AND claimed_until IS NULL AND result IS NULL AND error IS NULL)),
  CHECK(state<>'running' OR (claimed_by IS NOT NULL AND claimed_until IS NOT NULL AND result IS NULL AND error IS NULL)),
  CHECK(state<>'failed' OR error IS NOT NULL),
  CHECK(state<>'done' OR error IS NULL)
);
-- What an executor looks for, and what a device waits on.
CREATE INDEX ai_job_open ON ai_job(executor,state) WHERE state IN ('queued','running');
CREATE INDEX ai_job_requested ON ai_job(requested_by) WHERE state IN ('queued','running');
PRAGMA user_version=58;
