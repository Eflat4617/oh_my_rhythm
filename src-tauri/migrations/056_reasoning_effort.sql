-- 추론 강도 (DECISIONS U29, D8): the AI 도우미's optional reasoning effort,
-- sent as the request's top-level `reasoning_effort` the way oh_my_date's
-- adapter sends `LLM_REASONING_EFFORT` (`openai-compatible-llm.ts`).
--
--   * reasoning_effort: NULL (보내지 않음) on every profile, so every request
--     stays as it was byte for byte until the person picks low, medium or
--     high in 설정 › AI 도우미 › 연결. An app setting beside the model (U4).
ALTER TABLE assistant_settings ADD COLUMN reasoning_effort TEXT CHECK(reasoning_effort IS NULL OR reasoning_effort IN ('low','medium','high'));
PRAGMA user_version=56;
