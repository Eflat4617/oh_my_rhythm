-- AI 도우미 (DECISIONS U5, D8, D24, D25; PHASE3-PLAN §2.2): an opt-in remote
-- LLM for the planner, over an OpenAI-compatible address the user enters.
--
--   * The `assistant` extension starts off on every profile. While it (or
--     `planner`) is off, every AI path stays manual and sends nothing.
--   * assistant_settings: the one address, model and prices (whole
--     micro-dollars per million tokens: input, output and cached input) the
--     budget gate reserves and costs with. The address is prefilled with
--     DeepSeek's and the model left empty for the user to enter (D25). Only
--     HTTPS addresses are kept; the app checks the rest (no user info, query
--     or fragment; an ASCII host of at most 64 characters).
--
-- The API key is never in this file: it lives in the OS credential store under
-- the service `<identifier>.assistant`, one item per address origin. Consent
-- and the budget are the planner owner's (`owner.llm_*`), the spend ledger is
-- the planner's `llm_spend`. Migration 033 and every restore delete only the
-- retired `.remote-ai` items, never these. None of the tables 033 dropped is
-- reused.
INSERT INTO extension_preferences(extension_id,enabled) VALUES('assistant',0)
ON CONFLICT(extension_id) DO NOTHING;
CREATE TABLE assistant_settings(
  id INTEGER PRIMARY KEY CHECK(id=1),
  base_url TEXT CHECK(base_url IS NULL OR (length(base_url) BETWEEN 9 AND 512 AND substr(base_url,1,8)='https://')),
  model TEXT NOT NULL DEFAULT '' CHECK(length(model)<=200),
  input_micro_usd_per_m INTEGER NOT NULL DEFAULT 150000 CHECK(input_micro_usd_per_m BETWEEN 0 AND 1000000000),
  output_micro_usd_per_m INTEGER NOT NULL DEFAULT 600000 CHECK(output_micro_usd_per_m BETWEEN 0 AND 1000000000),
  cached_input_micro_usd_per_m INTEGER NOT NULL DEFAULT 3000 CHECK(cached_input_micro_usd_per_m BETWEEN 0 AND 1000000000),
  updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
);
INSERT INTO assistant_settings(id,base_url) VALUES(1,'https://api.deepseek.com');
PRAGMA user_version=46;
