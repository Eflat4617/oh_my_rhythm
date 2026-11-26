-- 공급자 종류 (PHASE8-PLAN §2.5, DECISIONS D87, U42, U43; task B37): which AI
-- the AI 도우미 uses, the address and key (`api_key`, in a Rhythm 계정 the
-- server's shared key) or ChatGPT (`chatgpt`).
--
--   * assistant_settings.provider: this device's choice outside a Rhythm
--     계정 (no server, or paired with a code): a device column, never in a
--     record, so a profile without an account sends nothing new.
--   * server_settings.ai_provider: the account's choice, which all its
--     devices follow: with `chatgpt` a device with ChatGPT connected runs a
--     pressed task itself and a device without it hands the task to one
--     that has it (an `ai_job` with the executor `chatgpt`). Synced with the
--     account's row, which only a device of an account writes.
--
-- Both start as `api_key`, so nothing changes until the person picks
-- ChatGPT. The ChatGPT credentials, the host id and the model are never
-- here: they stay in this device's OS credential store.
ALTER TABLE assistant_settings ADD COLUMN provider TEXT NOT NULL DEFAULT 'api_key' CHECK(provider IN ('api_key','chatgpt'));
ALTER TABLE server_settings ADD COLUMN ai_provider TEXT NOT NULL DEFAULT 'api_key' CHECK(ai_provider IN ('api_key','chatgpt'));
PRAGMA user_version=59;
