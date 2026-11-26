//! The AI 도우미's settings (migration 046, PHASE3-PLAN §2.2): the one
//! OpenAI-compatible address, the model, and the prices the budget gate
//! reserves and costs with; and the 공지에서 요건 읽기 switch (migration 050,
//! PHASE4-PLAN §2.6), the optional reasoning effort (migration 056) and
//! which AI this device uses outside a Rhythm 계정 (migration 059: the
//! address and key, or ChatGPT; an account's is `server_settings`). The
//! API key and the ChatGPT credentials are not here (`assistant::keys`, the
//! OS credential store); consent, the budget and the spend ledger are the
//! planner owner's (`owner.llm_*`, `llm_spend`).
use ohmydate_llm::ReasoningEffort;
use rusqlite::params;

use super::Store;

/// Prices are whole micro-dollars per million tokens, at most $1,000.
pub(crate) const MAX_PRICE_MICRO_USD_PER_M: i64 = 1_000_000_000;
/// The longest model name, in characters.
pub(crate) const MAX_MODEL_CHARS: usize = 200;
const MAX_BASE_URL_BYTES: usize = 512;

/// One row: what the AI 도우미 sends to and how it prices a reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AssistantSettings {
    /// The normalized address (`assistant::Endpoint`), `None` once cleared.
    pub base_url: Option<String>,
    /// The model the request names; empty until the user enters one (D25).
    pub model: String,
    pub input_micro_usd_per_m: i64,
    pub output_micro_usd_per_m: i64,
    pub cached_input_micro_usd_per_m: i64,
    /// The `reasoning_effort` every request carries; `None` sends none.
    pub reasoning_effort: Option<ReasoningEffort>,
}

const INVALID: &str = "AI 도우미 설정값을 확인해 주세요.";

impl Store {
    pub(crate) fn assistant_settings(&self) -> Result<AssistantSettings, String> {
        self.connection
            .query_row(
                "SELECT base_url,model,input_micro_usd_per_m,output_micro_usd_per_m,cached_input_micro_usd_per_m,
                   reasoning_effort
                 FROM assistant_settings WHERE id=1",
                [],
                |row| {
                    Ok((
                        AssistantSettings {
                            base_url: row.get(0)?,
                            model: row.get(1)?,
                            input_micro_usd_per_m: row.get(2)?,
                            output_micro_usd_per_m: row.get(3)?,
                            cached_input_micro_usd_per_m: row.get(4)?,
                            reasoning_effort: None,
                        },
                        row.get::<_, Option<String>>(5)?,
                    ))
                },
            )
            .map_err(|e| e.to_string())
            .and_then(|(settings, effort)| match effort.as_deref() {
                None => Ok(settings),
                // The schema's CHECK admits only the names `parse` reads.
                Some(text) => ReasoningEffort::parse(text)
                    .map(|effort| AssistantSettings {
                        reasoning_effort: Some(effort),
                        ..settings
                    })
                    .ok_or_else(|| INVALID.to_owned()),
            })
    }

    /// Saves settings the command already checked (`assistant::Endpoint`
    /// normalizes the address); bounds are checked again here. `updated_at`
    /// moves only when a setting changed, so saving what is there already
    /// gives device sync nothing to send (DECISIONS D69).
    pub(crate) fn assistant_save_settings(
        &self,
        settings: &AssistantSettings,
    ) -> Result<(), String> {
        let price = |micros: i64| (0..=MAX_PRICE_MICRO_USD_PER_M).contains(&micros);
        if settings.base_url.as_deref().is_some_and(|url| {
            !url.starts_with("https://") || url.len() > MAX_BASE_URL_BYTES || url.contains('\0')
        }) || settings.model.chars().count() > MAX_MODEL_CHARS
            || settings.model.contains('\0')
            || !price(settings.input_micro_usd_per_m)
            || !price(settings.output_micro_usd_per_m)
            || !price(settings.cached_input_micro_usd_per_m)
        {
            return Err(INVALID.into());
        }
        self.connection
            .execute(
                "UPDATE assistant_settings SET base_url=?1,model=?2,input_micro_usd_per_m=?3,
                   output_micro_usd_per_m=?4,cached_input_micro_usd_per_m=?5,reasoning_effort=?6,
                   updated_at=CASE WHEN base_url IS NOT ?1 OR model IS NOT ?2
                     OR input_micro_usd_per_m IS NOT ?3 OR output_micro_usd_per_m IS NOT ?4
                     OR cached_input_micro_usd_per_m IS NOT ?5 OR reasoning_effort IS NOT ?6
                     THEN strftime('%Y-%m-%dT%H:%M:%fZ','now') ELSE updated_at END
                 WHERE id=1",
                params![
                    settings.base_url,
                    settings.model,
                    settings.input_micro_usd_per_m,
                    settings.output_micro_usd_per_m,
                    settings.cached_input_micro_usd_per_m,
                    settings.reasoning_effort.map(ReasoningEffort::as_str)
                ],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

/// Which AI the AI 도우미 uses (migration 059, PHASE8-PLAN §2.5): this
/// device's choice outside a Rhythm 계정 (`assistant_settings.provider`, a
/// device column), the account's inside one (`server_settings.ai_provider`,
/// synced).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Provider {
    /// The address and its key (in a Rhythm 계정, the server's AI).
    ApiKey,
    /// ChatGPT, on a device where it is connected (B37).
    Chatgpt,
}

impl Provider {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::ApiKey => "api_key",
            Self::Chatgpt => "chatgpt",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Self> {
        [Self::ApiKey, Self::Chatgpt]
            .into_iter()
            .find(|provider| provider.as_str() == text)
    }
}

impl Store {
    pub(crate) fn assistant_provider(&self) -> Result<Provider, String> {
        let text: String = self
            .connection
            .query_row(
                "SELECT provider FROM assistant_settings WHERE id=1",
                [],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        // The schema's CHECK admits only the names `parse` reads.
        Provider::parse(&text).ok_or_else(|| INVALID.to_owned())
    }

    /// Saves this device's provider. A device column: `updated_at` stays,
    /// so the row's record does not change. The caller checks the
    /// extension.
    pub(crate) fn assistant_save_provider(&self, provider: Provider) -> Result<(), String> {
        self.connection
            .execute(
                "UPDATE assistant_settings SET provider=?1 WHERE id=1",
                [provider.as_str()],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

impl Store {
    /// "공지에서 요건 읽기": whether 계획 세우기 on a public notice may send
    /// it to the AI 도우미 (on until the user turns it off).
    pub(crate) fn assistant_notice_requirements(&self) -> Result<bool, String> {
        self.connection
            .query_row(
                "SELECT notice_requirements FROM assistant_settings WHERE id=1",
                [],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())
    }

    /// Saves the switch; the caller checks the extension.
    pub(crate) fn assistant_save_notice_requirements(&self, enabled: bool) -> Result<(), String> {
        self.connection
            .execute(
                "UPDATE assistant_settings SET notice_requirements=?1,
                   updated_at=CASE WHEN notice_requirements IS NOT ?1
                     THEN strftime('%Y-%m-%dT%H:%M:%fZ','now') ELSE updated_at END
                 WHERE id=1",
                [enabled],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

/// A schema-32 profile (before migration 033) whose retired remote engine
/// used `base_url`, as an older backup restores it.
#[cfg(test)]
pub(crate) fn schema_thirty_two_with_remote_origin(path: &std::path::Path, base_url: &str) {
    let mut connection = rusqlite::Connection::open(path).unwrap();
    connection.execute_batch("PRAGMA foreign_keys=ON;").unwrap();
    for migration in &super::MIGRATIONS[..32] {
        let transaction = connection.transaction().unwrap();
        transaction.execute_batch(migration).unwrap();
        transaction.commit().unwrap();
    }
    connection
        .execute(
            "UPDATE ai_preferences SET engine='openai-compatible',remote_base_url=?1,remote_consent=1",
            [base_url],
        )
        .unwrap();
    super::intelligence::DELETED_REMOTE_KEYS.with(|keys| keys.borrow_mut().clear());
}

/// The origins whose retired remote key a migration on this thread deleted.
#[cfg(test)]
pub(crate) fn deleted_remote_keys() -> Vec<String> {
    super::intelligence::DELETED_REMOTE_KEYS.with(|keys| keys.borrow().clone())
}

#[cfg(test)]
mod tests;
