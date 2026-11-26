//! The `assistant_*` command payloads (snake_case, mirrored in
//! `src/lib/types.ts`). Amounts are dollars as numbers; the store keeps
//! whole micro-dollars. No payload ever carries the API key back.
use ohmydate_llm::ReasoningEffort;
use serde::{Deserialize, Serialize};

use super::endpoint::Endpoint;
use super::error::{AssistantError, AssistantIssue};
use crate::storage::assistant::{AssistantSettings, MAX_MODEL_CHARS, MAX_PRICE_MICRO_USD_PER_M};

const MODEL_TOO_LONG: &str = "모델 이름은 200자 이내로 적어 주세요.";
const MODEL_MALFORMED: &str = "모델 이름에 쓸 수 없는 글자가 있습니다.";
const PRICE: &str = "단가는 100만 토큰당 0달러에서 1,000달러 사이로 적어 주세요.";
const BUDGET: &str = "예산은 0달러에서 1,000달러 사이로 적어 주세요. 0이면 AI를 쓰지 않습니다.";
const REASONING_EFFORT: &str = "추론 강도는 목록에 있는 값으로 골라 주세요.";
/// The largest budget the screen may set, per day or per month.
const MAX_BUDGET_USD: f64 = 1_000.0;

/// What 설정 › AI 도우미 saves. An empty `base_url` clears the address.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AssistantSettingsInput {
    pub base_url: String,
    pub model: String,
    pub input_usd_per_m: f64,
    pub output_usd_per_m: f64,
    pub cached_input_usd_per_m: f64,
    /// `low`, `medium` or `high`; `null` (or left out) sends none.
    #[serde(default)]
    pub reasoning_effort: Option<String>,
}

fn price(path: &'static str, usd: f64, issues: &mut Vec<AssistantIssue>) -> i64 {
    let micros = (usd * 1_000_000.0).round();
    if !usd.is_finite() || usd < 0.0 || micros > MAX_PRICE_MICRO_USD_PER_M as f64 {
        issues.push(AssistantIssue {
            path,
            message: PRICE,
        });
        return 0;
    }
    // Exact: a whole number checked against the limit.
    micros as i64
}

impl AssistantSettingsInput {
    /// The settings to store and the checked address (`None` when cleared).
    pub(crate) fn to_settings(
        &self,
    ) -> Result<(AssistantSettings, Option<Endpoint>), AssistantError> {
        let mut issues = Vec::new();
        let endpoint = if self.base_url.trim().is_empty() {
            None
        } else {
            match Endpoint::parse(&self.base_url) {
                Ok(endpoint) => Some(endpoint),
                Err(message) => {
                    issues.push(AssistantIssue {
                        path: "base_url",
                        message,
                    });
                    None
                }
            }
        };
        let model = self.model.trim();
        if model.chars().count() > MAX_MODEL_CHARS {
            issues.push(AssistantIssue {
                path: "model",
                message: MODEL_TOO_LONG,
            });
        } else if model.chars().any(char::is_control) {
            issues.push(AssistantIssue {
                path: "model",
                message: MODEL_MALFORMED,
            });
        }
        let input = price("input_usd_per_m", self.input_usd_per_m, &mut issues);
        let output = price("output_usd_per_m", self.output_usd_per_m, &mut issues);
        let cached = price(
            "cached_input_usd_per_m",
            self.cached_input_usd_per_m,
            &mut issues,
        );
        let reasoning_effort = match self.reasoning_effort.as_deref() {
            None => None,
            Some(text) => {
                let effort = ReasoningEffort::parse(text);
                if effort.is_none() {
                    issues.push(AssistantIssue {
                        path: "reasoning_effort",
                        message: REASONING_EFFORT,
                    });
                }
                effort
            }
        };
        if !issues.is_empty() {
            return Err(AssistantError::invalid(issues));
        }
        Ok((
            AssistantSettings {
                base_url: endpoint
                    .as_ref()
                    .map(|endpoint| endpoint.base_url().to_owned()),
                model: model.to_owned(),
                input_micro_usd_per_m: input,
                output_micro_usd_per_m: output,
                cached_input_micro_usd_per_m: cached,
                reasoning_effort,
            },
            endpoint,
        ))
    }
}

/// The owner's daily and monthly limits; 0 turns AI off.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AssistantBudgetInput {
    pub daily_usd: f64,
    pub monthly_usd: f64,
}

impl AssistantBudgetInput {
    pub(crate) fn check(&self) -> Result<(), AssistantError> {
        let valid = |usd: f64| usd.is_finite() && (0.0..=MAX_BUDGET_USD).contains(&usd);
        let issues: Vec<_> = [
            ("daily_usd", self.daily_usd),
            ("monthly_usd", self.monthly_usd),
        ]
        .into_iter()
        .filter(|(_, usd)| !valid(*usd))
        .map(|(path, _)| AssistantIssue {
            path,
            message: BUDGET,
        })
        .collect();
        if issues.is_empty() {
            Ok(())
        } else {
            Err(AssistantError::invalid(issues))
        }
    }
}

/// Prices in dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub(crate) struct AssistantPrices {
    pub input_usd_per_m: f64,
    pub output_usd_per_m: f64,
    pub cached_input_usd_per_m: f64,
}

/// The owner's answer to the consent dialog and the host it was given for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct AssistantConsent {
    pub granted: bool,
    pub host: String,
    /// RFC 3339, UTC.
    pub at: String,
}

/// The limits that apply: saved ones, or the defaults ($0.20 a day, $5.00 a
/// month) while none is saved.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub(crate) struct AssistantBudget {
    pub daily_usd: f64,
    pub monthly_usd: f64,
    pub saved: bool,
}

/// The estimated spend in the owner's day and month (open reservations at
/// their reserved amount), with the limits that apply.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub(crate) struct AssistantSpend {
    pub day_usd: f64,
    pub month_usd: f64,
    pub daily_limit_usd: f64,
    pub monthly_limit_usd: f64,
    /// The tokens (input and output) of the day's and the month's ChatGPT
    /// calls, which cost nothing here: the ChatGPT plan counts them.
    pub chatgpt_day_tokens: i64,
    pub chatgpt_month_tokens: i64,
}

/// Everything 설정 › AI 도우미 shows. `blocked` names the first thing that
/// keeps AI manual (`null` when AI is used): `extension_off`,
/// `planner_off`, `no_address`, `no_model`, `no_key_store`, `no_key`,
/// `no_consent` (none, refused, or given for another host), `budget_off`,
/// `unavailable` (the store or the credential store could not be read), and
/// in a Rhythm 계정 `sync_off`, `server_no_ai` or `server_offline` (B36).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct AssistantStatus {
    pub base_url: Option<String>,
    /// The host that receives requests and that consent names.
    pub host: Option<String>,
    pub model: String,
    /// The `reasoning_effort` the requests carry (`low`, `medium` or
    /// `high`), or `null` when they carry none.
    pub reasoning_effort: Option<&'static str>,
    pub prices: AssistantPrices,
    /// Whether this device keeps a key for the address's origin.
    pub key_saved: bool,
    /// Whether this device can keep a key at all.
    pub key_storage: bool,
    pub consent: Option<AssistantConsent>,
    pub budget: AssistantBudget,
    pub spend: AssistantSpend,
    pub ready: bool,
    pub blocked: Option<&'static str>,
    /// "공지에서 요건 읽기" (on by default): 계획 세우기 on a public notice
    /// reads it with the AI 도우미 while `ready`.
    pub notice_requirements: bool,
    /// Who runs a pressed task: `device` (this device: its own address and
    /// key, or its ChatGPT), `server` (a Rhythm 계정's server, with the
    /// operator's key and no budget limit, PHASE8-PLAN §2.5) or `chatgpt`
    /// (another device of the Rhythm 계정 with ChatGPT connected, when it is
    /// open: this one has no ChatGPT, B37). In `server`, `host` is the
    /// server AI's, the host consent names; with the provider `chatgpt` it
    /// is `chatgpt`.
    pub executor: &'static str,
    /// The AI it uses: `api_key` (the address and key; in a Rhythm 계정 the
    /// server's AI) or `chatgpt`. The account's in a Rhythm 계정 (all its
    /// devices follow), this device's outside one.
    pub provider: &'static str,
    /// ChatGPT 연결 on this device (B37). Never a token.
    pub chatgpt: super::chatgpt::ChatgptState,
    /// The account server's AI, once a round heard of it; `null` outside a
    /// Rhythm 계정, before the first round, or when the server holds no AI
    /// key (`blocked` is `server_no_ai` then).
    pub server: Option<AssistantServer>,
    /// This device is logged in to a Rhythm 계정: the provider is the
    /// account's, and with `api_key` the server's AI runs the tasks.
    pub account: bool,
}

/// The AI a Rhythm 계정's server runs tasks with (B36). Never the key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct AssistantServer {
    pub host: String,
    pub model: String,
}

pub(crate) fn usd(micros: i64) -> f64 {
    micros as f64 / 1_000_000.0
}
