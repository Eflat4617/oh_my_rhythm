//! LLM errors (SERVER-SPEC §7.2; `packages/llm/src/errors.ts`).
//!
//! The reference's error classes become one [`LlmError`]: a [`LlmErrorKind`]
//! plus the usage billed so far. Messages are written by code and never hold
//! user text, provider bodies or headers.

use std::fmt;

use crate::port::LlmUsage;

/// The machine code of an [`LlmError`] (the reference's `LlmErrorCode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LlmErrorCode {
    /// `llm_unavailable`: no answer from the provider; callers fall back to manual mode.
    LlmUnavailable,
    /// `budget_exceeded`: the budget gate refused the call (fail-closed).
    BudgetExceeded,
    /// `schema_violation`: the output still broke its schema after the one repair.
    SchemaViolation,
    /// `prompt_not_found`: no prompt registered under the key.
    PromptNotFound,
    /// `unknown_schema`: no schema registered under the id.
    UnknownSchema,
}

impl LlmErrorCode {
    /// The code as the contract writes it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LlmUnavailable => "llm_unavailable",
            Self::BudgetExceeded => "budget_exceeded",
            Self::SchemaViolation => "schema_violation",
            Self::PromptNotFound => "prompt_not_found",
            Self::UnknownSchema => "unknown_schema",
        }
    }
}

/// Why the provider is unavailable (the reference's `LlmUnavailable.reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnavailableReason {
    /// An outage, a refusal or a gateway answer.
    Provider,
    /// A timer ran out.
    Timeout,
    /// The caller aborted the call.
    Aborted,
}

impl UnavailableReason {
    /// The reason as the reference writes it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Timeout => "timeout",
            Self::Aborted => "aborted",
        }
    }
}

/// The internal class of a gateway rejection. Provider strings never leave
/// the adapter; only this value does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GatewayClassification {
    /// The gateway wanted a session header (OpenCode Go).
    MissingSession,
    /// The key was refused (401/403).
    Auth,
    /// Too many requests (429).
    RateLimited,
    /// Another 4xx.
    InvalidRequest,
    /// A 5xx.
    Server,
    /// Anything else.
    Unknown,
}

impl GatewayClassification {
    /// The classification as the reference writes it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MissingSession => "missing_session",
            Self::Auth => "auth",
            Self::RateLimited => "rate_limited",
            Self::InvalidRequest => "invalid_request",
            Self::Server => "server",
            Self::Unknown => "unknown",
        }
    }
}

/// Which budget window refused a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BudgetLimitKind {
    /// The owner's day.
    Daily,
    /// The owner's month.
    Monthly,
}

impl BudgetLimitKind {
    /// The kind as the reference writes it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Monthly => "monthly",
        }
    }
}

/// Why the budget gate refused a call. The gate is fail-closed: a missing,
/// non-finite or non-positive limit blocks calls rather than allowing them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BudgetBlockReason {
    /// No budget gate was configured.
    NotConfigured,
    /// A limit is missing, non-finite or not positive.
    InvalidLimit,
    /// A cost estimate is non-finite or negative.
    InvalidEstimate,
    /// An attempt reported no finite cost.
    UnpricedUsage,
    /// The limit is already reached.
    LimitReached,
    /// The call would pass the limit.
    ProjectedLimit,
}

impl BudgetBlockReason {
    /// The reason as the reference writes it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotConfigured => "not_configured",
            Self::InvalidLimit => "invalid_limit",
            Self::InvalidEstimate => "invalid_estimate",
            Self::UnpricedUsage => "unpriced_usage",
            Self::LimitReached => "limit_reached",
            Self::ProjectedLimit => "projected_limit",
        }
    }
}

/// The ways the provider can be unavailable: the reference's `LlmUnavailable`
/// and its subclasses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unavailable {
    /// `LlmUnavailable` itself: an outage, a refused consent, a missing fake
    /// fixture. `message` is written by code (ids and codes only).
    Provider {
        /// What happened, for logs.
        message: String,
        /// False once an adapter exhausted its own retries or hit a 4xx that
        /// is never retried, so the structured call does not retry again.
        retryable: bool,
    },
    /// The caller aborted the call. Never retried.
    Aborted,
    /// `LlmTimeoutError`: a timer of this many milliseconds ran out. Never
    /// retried.
    Timeout {
        /// The timer that ran out.
        timeout_ms: u64,
    },
    /// `GatewayError`: a classified HTTP rejection. Only the status and the
    /// class are kept, never the provider's body or headers.
    Gateway {
        /// The HTTP status.
        status: u16,
        /// The class of the rejection.
        classification: GatewayClassification,
        /// Whether a retry may help.
        retryable: bool,
    },
    /// `ResponseFormatUnsupportedError`: the provider refused
    /// `response_format: json_object`. The adapter turns it into exactly one
    /// strict-instruction retry; it is never retried as an outage.
    ResponseFormatUnsupported,
}

impl Unavailable {
    /// The reference's `reason`.
    #[must_use]
    pub const fn reason(&self) -> UnavailableReason {
        match self {
            Self::Aborted => UnavailableReason::Aborted,
            Self::Timeout { .. } => UnavailableReason::Timeout,
            Self::Provider { .. } | Self::Gateway { .. } | Self::ResponseFormatUnsupported => {
                UnavailableReason::Provider
            }
        }
    }

    /// Whether a retry may help. Aborts and timeouts are never retried (the
    /// reference leaves its flag `true` on them but never reads it there).
    #[must_use]
    pub const fn retryable(&self) -> bool {
        match self {
            Self::Provider { retryable, .. } | Self::Gateway { retryable, .. } => *retryable,
            Self::Aborted | Self::Timeout { .. } | Self::ResponseFormatUnsupported => false,
        }
    }
}

/// What went wrong in an LLM call.
#[derive(Debug, Clone, PartialEq)]
pub enum LlmErrorKind {
    /// `llm_unavailable`.
    Unavailable(Unavailable),
    /// `budget_exceeded`.
    BudgetExceeded {
        /// The window that refused the call.
        kind: BudgetLimitKind,
        /// Its limit in USD.
        limit_usd: f64,
        /// What was spent (or reserved) in it in USD.
        spent_usd: f64,
        /// Why the gate refused.
        reason: BudgetBlockReason,
    },
    /// `schema_violation`: the output broke the schema after the one repair.
    SchemaViolation {
        /// The schema the output broke.
        schema_id: String,
        /// The validation errors, "path message [keyword]", without values.
        errors: Vec<String>,
    },
    /// `prompt_not_found`.
    PromptNotFound {
        /// The prompt id.
        prompt_id: String,
        /// The prompt version.
        version: String,
    },
    /// `unknown_schema`.
    UnknownSchema {
        /// The schema id.
        schema_id: String,
    },
}

/// An LLM failure with the usage billed before it (the reference's
/// `LlmError.usage`): a failed attempt can still cost money, and the final
/// error of a structured call carries the total of all its attempts.
#[derive(Debug, Clone, PartialEq)]
pub struct LlmError {
    /// What went wrong.
    pub kind: LlmErrorKind,
    /// The billable usage so far, when an attempt was charged.
    pub usage: Option<LlmUsage>,
}

impl LlmError {
    /// An error without usage.
    #[must_use]
    pub const fn new(kind: LlmErrorKind) -> Self {
        Self { kind, usage: None }
    }

    /// `new LlmUnavailable(message)` (retryable) or, with `retryable` false,
    /// one the structured call must not retry. `message` must not hold user
    /// text.
    #[must_use]
    pub fn unavailable(message: impl Into<String>, retryable: bool) -> Self {
        Self::new(LlmErrorKind::Unavailable(Unavailable::Provider {
            message: message.into(),
            retryable,
        }))
    }

    /// The caller aborted the call.
    #[must_use]
    pub const fn aborted() -> Self {
        Self::new(LlmErrorKind::Unavailable(Unavailable::Aborted))
    }

    /// A timer of `timeout_ms` ran out (`LlmTimeoutError`).
    #[must_use]
    pub const fn timeout(timeout_ms: u64) -> Self {
        Self::new(LlmErrorKind::Unavailable(Unavailable::Timeout {
            timeout_ms,
        }))
    }

    /// A classified gateway rejection (`GatewayError`).
    #[must_use]
    pub const fn gateway(
        status: u16,
        classification: GatewayClassification,
        retryable: bool,
    ) -> Self {
        Self::new(LlmErrorKind::Unavailable(Unavailable::Gateway {
            status,
            classification,
            retryable,
        }))
    }

    /// The provider refused `response_format: json_object`.
    #[must_use]
    pub const fn response_format_unsupported() -> Self {
        Self::new(LlmErrorKind::Unavailable(
            Unavailable::ResponseFormatUnsupported,
        ))
    }

    /// The budget gate refused the call.
    #[must_use]
    pub const fn budget_exceeded(
        kind: BudgetLimitKind,
        limit_usd: f64,
        spent_usd: f64,
        reason: BudgetBlockReason,
    ) -> Self {
        Self::new(LlmErrorKind::BudgetExceeded {
            kind,
            limit_usd,
            spent_usd,
            reason,
        })
    }

    /// The output broke `schema_id` after the one repair.
    #[must_use]
    pub fn schema_violation(schema_id: impl Into<String>, errors: Vec<String>) -> Self {
        Self::new(LlmErrorKind::SchemaViolation {
            schema_id: schema_id.into(),
            errors,
        })
    }

    /// No prompt `<prompt_id>@<version>`.
    #[must_use]
    pub fn prompt_not_found(prompt_id: impl Into<String>, version: impl Into<String>) -> Self {
        Self::new(LlmErrorKind::PromptNotFound {
            prompt_id: prompt_id.into(),
            version: version.into(),
        })
    }

    /// No schema `schema_id`.
    #[must_use]
    pub fn unknown_schema(schema_id: impl Into<String>) -> Self {
        Self::new(LlmErrorKind::UnknownSchema {
            schema_id: schema_id.into(),
        })
    }

    /// The same error carrying `usage`.
    #[must_use]
    pub const fn with_usage(mut self, usage: LlmUsage) -> Self {
        self.usage = Some(usage);
        self
    }

    /// The machine code.
    #[must_use]
    pub const fn code(&self) -> LlmErrorCode {
        match self.kind {
            LlmErrorKind::Unavailable(_) => LlmErrorCode::LlmUnavailable,
            LlmErrorKind::BudgetExceeded { .. } => LlmErrorCode::BudgetExceeded,
            LlmErrorKind::SchemaViolation { .. } => LlmErrorCode::SchemaViolation,
            LlmErrorKind::PromptNotFound { .. } => LlmErrorCode::PromptNotFound,
            LlmErrorKind::UnknownSchema { .. } => LlmErrorCode::UnknownSchema,
        }
    }

    /// The unavailability, when this is `llm_unavailable`.
    #[must_use]
    pub const fn unavailable_kind(&self) -> Option<&Unavailable> {
        match &self.kind {
            LlmErrorKind::Unavailable(unavailable) => Some(unavailable),
            _ => None,
        }
    }
}

/// JavaScript's `Number.prototype.toFixed(4)`, as the reference's budget
/// messages use it.
fn usd(value: f64) -> String {
    ryu_js::Buffer::new().format_to_fixed(value, 4).to_owned()
}

impl fmt::Display for LlmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.kind {
            LlmErrorKind::Unavailable(Unavailable::Provider { message, .. }) => {
                f.write_str(message)
            }
            LlmErrorKind::Unavailable(Unavailable::Aborted) => {
                f.write_str("llm call aborted by caller")
            }
            LlmErrorKind::Unavailable(Unavailable::Timeout { timeout_ms }) => {
                write!(f, "llm request timed out after {timeout_ms}ms")
            }
            LlmErrorKind::Unavailable(Unavailable::Gateway {
                status,
                classification,
                ..
            }) => write!(
                f,
                "llm gateway error (HTTP {status}, {})",
                classification.as_str()
            ),
            LlmErrorKind::Unavailable(Unavailable::ResponseFormatUnsupported) => {
                f.write_str("provider rejected response_format json_object")
            }
            LlmErrorKind::BudgetExceeded {
                kind,
                limit_usd,
                spent_usd,
                reason,
            } => {
                let kind = kind.as_str();
                match reason {
                    BudgetBlockReason::NotConfigured => {
                        f.write_str("LLM budget is not configured; provider calls are disabled")
                    }
                    BudgetBlockReason::InvalidLimit => write!(
                        f,
                        "{kind} LLM budget limit is missing, non-finite or non-positive"
                    ),
                    BudgetBlockReason::InvalidEstimate => {
                        write!(f, "{kind} LLM budget estimate is non-finite or negative")
                    }
                    BudgetBlockReason::UnpricedUsage => f.write_str(
                        "LLM usage had no finite cost; treating the budget as exhausted",
                    ),
                    BudgetBlockReason::LimitReached => write!(
                        f,
                        "{kind} LLM budget reached: spent \x24{} of \x24{}",
                        usd(*spent_usd),
                        usd(*limit_usd)
                    ),
                    BudgetBlockReason::ProjectedLimit => write!(
                        f,
                        "{kind} LLM budget would be exceeded: spent \x24{} of \x24{}",
                        usd(*spent_usd),
                        usd(*limit_usd)
                    ),
                }
            }
            LlmErrorKind::SchemaViolation { schema_id, errors } => write!(
                f,
                "llm output does not match {schema_id}: {}",
                errors.join("; ")
            ),
            LlmErrorKind::PromptNotFound { prompt_id, version } => {
                write!(f, "prompt not found: {prompt_id}@{version}")
            }
            LlmErrorKind::UnknownSchema { schema_id } => {
                write!(f, "unknown llm schema: {schema_id}")
            }
        }
    }
}

impl std::error::Error for LlmError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_are_the_references() {
        let cases = [
            (
                LlmError::unavailable("fixture outage", true),
                "fixture outage",
            ),
            (LlmError::aborted(), "llm call aborted by caller"),
            (
                LlmError::timeout(120_000),
                "llm request timed out after 120000ms",
            ),
            (
                LlmError::gateway(429, GatewayClassification::RateLimited, false),
                "llm gateway error (HTTP 429, rate_limited)",
            ),
            (
                LlmError::response_format_unsupported(),
                "provider rejected response_format json_object",
            ),
            (
                LlmError::budget_exceeded(
                    BudgetLimitKind::Daily,
                    0.2,
                    0.123_456,
                    BudgetBlockReason::LimitReached,
                ),
                "daily LLM budget reached: spent \x240.1235 of \x240.2000",
            ),
            (
                LlmError::budget_exceeded(
                    BudgetLimitKind::Monthly,
                    5.0,
                    4.999_95,
                    BudgetBlockReason::ProjectedLimit,
                ),
                "monthly LLM budget would be exceeded: spent \x245.0000 of \x245.0000",
            ),
            (
                LlmError::budget_exceeded(
                    BudgetLimitKind::Daily,
                    0.0,
                    0.0,
                    BudgetBlockReason::NotConfigured,
                ),
                "LLM budget is not configured; provider calls are disabled",
            ),
            (
                LlmError::budget_exceeded(
                    BudgetLimitKind::Monthly,
                    0.0,
                    0.0,
                    BudgetBlockReason::InvalidLimit,
                ),
                "monthly LLM budget limit is missing, non-finite or non-positive",
            ),
            (
                LlmError::budget_exceeded(
                    BudgetLimitKind::Daily,
                    1.0,
                    0.0,
                    BudgetBlockReason::InvalidEstimate,
                ),
                "daily LLM budget estimate is non-finite or negative",
            ),
            (
                LlmError::budget_exceeded(
                    BudgetLimitKind::Daily,
                    1.0,
                    0.0,
                    BudgetBlockReason::UnpricedUsage,
                ),
                "LLM usage had no finite cost; treating the budget as exhausted",
            ),
            (
                LlmError::schema_violation(
                    "llm.decomposition.v1",
                    vec![
                        "/steps must be array [type]".into(),
                        "/ x [required]".into(),
                    ],
                ),
                "llm output does not match llm.decomposition.v1: /steps must be array [type]; / x [required]",
            ),
            (
                LlmError::prompt_not_found("missing", "v1"),
                "prompt not found: missing@v1",
            ),
            (
                LlmError::unknown_schema("llm.missing.v1"),
                "unknown llm schema: llm.missing.v1",
            ),
        ];
        for (error, message) in cases {
            assert_eq!(error.to_string(), message);
        }
    }

    #[test]
    fn codes_and_reasons() {
        assert_eq!(LlmError::aborted().code().as_str(), "llm_unavailable");
        assert_eq!(
            LlmError::budget_exceeded(
                BudgetLimitKind::Daily,
                1.0,
                1.0,
                BudgetBlockReason::LimitReached
            )
            .code()
            .as_str(),
            "budget_exceeded"
        );
        assert_eq!(
            LlmError::schema_violation("s", vec![]).code(),
            LlmErrorCode::SchemaViolation
        );
        assert_eq!(
            LlmError::prompt_not_found("p", "v1").code().as_str(),
            "prompt_not_found"
        );
        assert_eq!(
            LlmError::unknown_schema("s").code().as_str(),
            "unknown_schema"
        );

        let reasons = [
            (
                LlmError::unavailable("x", true),
                UnavailableReason::Provider,
                true,
            ),
            (
                LlmError::unavailable("x", false),
                UnavailableReason::Provider,
                false,
            ),
            (LlmError::aborted(), UnavailableReason::Aborted, false),
            (LlmError::timeout(1), UnavailableReason::Timeout, false),
            (
                LlmError::gateway(503, GatewayClassification::Server, true),
                UnavailableReason::Provider,
                true,
            ),
            (
                LlmError::gateway(400, GatewayClassification::MissingSession, false),
                UnavailableReason::Provider,
                false,
            ),
            (
                LlmError::response_format_unsupported(),
                UnavailableReason::Provider,
                false,
            ),
        ];
        for (error, reason, retryable) in reasons {
            let unavailable = error.unavailable_kind().unwrap();
            assert_eq!(unavailable.reason(), reason, "{error}");
            assert_eq!(unavailable.retryable(), retryable, "{error}");
        }
        assert!(LlmError::unknown_schema("s").unavailable_kind().is_none());
    }

    #[test]
    fn usage_rides_along() {
        let usage = LlmUsage {
            input_tokens: 3,
            output_tokens: 4,
            cached_input_tokens: None,
            cost_usd: Some(0.5),
        };
        let error = LlmError::timeout(5).with_usage(usage);
        assert_eq!(error.usage, Some(usage));
        assert_eq!(LlmError::timeout(5).usage, None);
    }

    #[test]
    fn as_str_values() {
        assert_eq!(UnavailableReason::Aborted.as_str(), "aborted");
        assert_eq!(
            GatewayClassification::MissingSession.as_str(),
            "missing_session"
        );
        assert_eq!(
            GatewayClassification::InvalidRequest.as_str(),
            "invalid_request"
        );
        assert_eq!(BudgetLimitKind::Monthly.as_str(), "monthly");
        assert_eq!(
            BudgetBlockReason::ProjectedLimit.as_str(),
            "projected_limit"
        );
    }
}
