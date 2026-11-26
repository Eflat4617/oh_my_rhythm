-- 0016_run_device.sql — which device makes an AI call (PHASE5-PLAN §2.5,
-- task A22). With opt-in sync (DECISIONS D49–D55) one data file holds the
-- runs of every paired device, so "a run still pending at start belongs to a
-- process that ended" holds only for this device's runs: the startup sweep
-- and the orphan check clean up this device's runs, their reservations and
-- the interviews waiting on them, and leave another device's alone.
--
--   * agent_run.device_id: the name the app gave its device when it wrote
--     the pending run (the same name a focus session keeps in client_id).
--     NULL on a deterministic run and on every run from before this schema,
--     when a file had one device: such a run is no device's in particular
--     and any device may clean it up.
--   * agent_run.intake_session_id: the interview a decomposition run drafts
--     for, so an interview waiting for an AI result on another device can be
--     told from one whose call is lost. NULL on other runs and on old ones.
--
-- Both are written with the run and never change. Every time is the app's.

ALTER TABLE agent_run ADD COLUMN device_id TEXT
  CHECK (device_id IS NULL OR length(device_id) BETWEEN 1 AND 200);
ALTER TABLE agent_run ADD COLUMN intake_session_id TEXT REFERENCES intake_session (id);

-- The sweep: a device's pending runs.
CREATE INDEX agent_run_pending_device_idx ON agent_run (device_id)
  WHERE status = 'pending' AND deleted_at IS NULL;
-- The orphan check: the runs drafting an interview.
CREATE INDEX agent_run_intake_session_idx ON agent_run (intake_session_id)
  WHERE intake_session_id IS NOT NULL;
