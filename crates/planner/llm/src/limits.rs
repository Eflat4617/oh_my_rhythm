//! Per-prompt call limits (SERVER-SPEC §7.4; `prompt-limits.ts`): the output
//! token bound and the per-attempt timeout of each prompt id. The structured
//! call forwards them to the port, the budget policy reserves with the same
//! bound and the adapter sends it as `max_tokens`.

use std::fmt;

/// The decomposition answer is long and slow (reasoning counts against
/// `max_tokens`).
pub const DEFAULT_DECOMPOSITION_MAX_OUTPUT_TOKENS: u32 = 8_000;
/// The decomposition attempt timeout.
pub const DEFAULT_DECOMPOSITION_TIMEOUT_MS: u64 = 120_000;
/// The structured call's attempt timer for a prompt without an override.
pub const DEFAULT_STRUCTURED_TIMEOUT_MS: u64 = 30_000;
/// The ceiling of any per-call output bound, so a bad value cannot reserve
/// unbounded spend.
pub const MAX_OUTPUT_TOKENS_CEILING: u32 = 32_768;
/// `commitment_parse` answers are short: at most ten small items and a
/// 500-character leftover.
pub const DEFAULT_COMMITMENT_PARSE_MAX_OUTPUT_TOKENS: u32 = 2_000;
/// `commitment_parse`: one attempt, one repair and slack make 50 s.
pub const DEFAULT_COMMITMENT_PARSE_TIMEOUT_MS: u64 = 20_000;
/// `task_parse` shares the `commitment_parse` bounds.
pub const DEFAULT_TASK_PARSE_MAX_OUTPUT_TOKENS: u32 = DEFAULT_COMMITMENT_PARSE_MAX_OUTPUT_TOKENS;
/// `task_parse` shares the `commitment_parse` bounds.
pub const DEFAULT_TASK_PARSE_TIMEOUT_MS: u64 = DEFAULT_COMMITMENT_PARSE_TIMEOUT_MS;
/// `notice_requirements` (the fork's, PHASE4-PLAN §2.6): a 300-character
/// summary and at most 17 short lines, with room for Korean text's tokens.
pub const DEFAULT_NOTICE_REQUIREMENTS_MAX_OUTPUT_TOKENS: u32 = 4_000;
/// `notice_requirements` reads up to 16 KiB of notice body: one attempt,
/// one repair and slack make 100 s.
pub const DEFAULT_NOTICE_REQUIREMENTS_TIMEOUT_MS: u64 = 45_000;

/// Limits that break the rules (the reference's `RangeError`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitError {
    /// The output bound is not in 1..=[`MAX_OUTPUT_TOKENS_CEILING`].
    MaxOutputTokens,
    /// The timeout is zero.
    TimeoutMs,
}

impl fmt::Display for LimitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MaxOutputTokens => write!(
                f,
                "maxOutputTokens must be an integer in 1..{MAX_OUTPUT_TOKENS_CEILING}"
            ),
            Self::TimeoutMs => f.write_str("timeoutMs must be a positive integer"),
        }
    }
}

impl std::error::Error for LimitError {}

/// The limits of one prompt id (all its versions share them).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PromptLimits {
    max_output_tokens: u32,
    timeout_ms: u64,
}

impl PromptLimits {
    /// Checked limits.
    ///
    /// # Errors
    ///
    /// [`LimitError`] when the bound is outside 1..=32,768 or the timeout is 0.
    pub const fn new(max_output_tokens: u32, timeout_ms: u64) -> Result<Self, LimitError> {
        if max_output_tokens == 0 || max_output_tokens > MAX_OUTPUT_TOKENS_CEILING {
            return Err(LimitError::MaxOutputTokens);
        }
        if timeout_ms == 0 {
            return Err(LimitError::TimeoutMs);
        }
        Ok(Self {
            max_output_tokens,
            timeout_ms,
        })
    }

    /// The output token bound.
    #[must_use]
    pub const fn max_output_tokens(self) -> u32 {
        self.max_output_tokens
    }

    /// The per-attempt timeout.
    #[must_use]
    pub const fn timeout_ms(self) -> u64 {
        self.timeout_ms
    }
}

/// Limits by prompt id. A set given to the structured call replaces the
/// defaults as a whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptLimitOverrides {
    entries: Vec<(String, PromptLimits)>,
}

impl Default for PromptLimitOverrides {
    /// `decomposition` 8,000 tokens / 120 s, `commitment_parse` and
    /// `task_parse` 2,000 tokens / 20 s, `notice_requirements` 4,000 tokens /
    /// 45 s.
    fn default() -> Self {
        Self::empty()
            .with(
                "decomposition",
                PromptLimits {
                    max_output_tokens: DEFAULT_DECOMPOSITION_MAX_OUTPUT_TOKENS,
                    timeout_ms: DEFAULT_DECOMPOSITION_TIMEOUT_MS,
                },
            )
            .with(
                "commitment_parse",
                PromptLimits {
                    max_output_tokens: DEFAULT_COMMITMENT_PARSE_MAX_OUTPUT_TOKENS,
                    timeout_ms: DEFAULT_COMMITMENT_PARSE_TIMEOUT_MS,
                },
            )
            .with(
                "task_parse",
                PromptLimits {
                    max_output_tokens: DEFAULT_TASK_PARSE_MAX_OUTPUT_TOKENS,
                    timeout_ms: DEFAULT_TASK_PARSE_TIMEOUT_MS,
                },
            )
            .with(
                "notice_requirements",
                PromptLimits {
                    max_output_tokens: DEFAULT_NOTICE_REQUIREMENTS_MAX_OUTPUT_TOKENS,
                    timeout_ms: DEFAULT_NOTICE_REQUIREMENTS_TIMEOUT_MS,
                },
            )
    }
}

impl PromptLimitOverrides {
    /// No overrides.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// The same set with `prompt_id`'s limits set (replaced if present).
    #[must_use]
    pub fn with(mut self, prompt_id: &str, limits: PromptLimits) -> Self {
        match self.entries.iter_mut().find(|(id, _)| id == prompt_id) {
            Some(entry) => entry.1 = limits,
            None => self.entries.push((prompt_id.to_owned(), limits)),
        }
        self
    }

    /// The limits of `prompt_id`, if it has an override.
    #[must_use]
    pub fn get(&self, prompt_id: &str) -> Option<PromptLimits> {
        self.entries
            .iter()
            .find(|(id, _)| id == prompt_id)
            .map(|(_, limits)| *limits)
    }

    /// The longest timeout of the set, at least `floor_ms` (for stale
    /// reservation recovery).
    #[must_use]
    pub fn max_timeout_ms(&self, floor_ms: u64) -> u64 {
        self.entries
            .iter()
            .map(|(_, limits)| limits.timeout_ms)
            .fold(floor_ms, u64::max)
    }
}

/// The default limits of `prompt_id`, if it has an override.
#[must_use]
pub fn prompt_limits_for(prompt_id: &str) -> Option<PromptLimits> {
    PromptLimitOverrides::default().get(prompt_id)
}

/// The longest default timeout, at least [`DEFAULT_STRUCTURED_TIMEOUT_MS`].
#[must_use]
pub fn max_prompt_timeout_ms() -> u64 {
    PromptLimitOverrides::default().max_timeout_ms(DEFAULT_STRUCTURED_TIMEOUT_MS)
}

/// The output bound one call uses: the request's own when it is in
/// 1..=32,768, otherwise `fallback`. The policy and the adapter call this
/// with the same values, so the reservation covers the request.
#[must_use]
pub const fn effective_max_output_tokens(requested: Option<u32>, fallback: u32) -> u32 {
    match requested {
        Some(requested) if requested > 0 && requested <= MAX_OUTPUT_TOKENS_CEILING => requested,
        _ => fallback,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_cover_the_product_prompts() {
        assert_eq!(
            prompt_limits_for("decomposition"),
            Some(PromptLimits::new(8_000, 120_000).unwrap())
        );
        let parse = PromptLimits::new(2_000, 20_000).unwrap();
        assert_eq!(prompt_limits_for("commitment_parse"), Some(parse));
        assert_eq!(prompt_limits_for("task_parse"), Some(parse));
        assert_eq!(
            prompt_limits_for("notice_requirements"),
            Some(PromptLimits::new(4_000, 45_000).unwrap())
        );
        assert_eq!(prompt_limits_for("type_detection"), None);
        assert_eq!(max_prompt_timeout_ms(), 120_000);
        let limits = prompt_limits_for("decomposition").unwrap();
        assert_eq!(
            (limits.max_output_tokens(), limits.timeout_ms()),
            (8_000, 120_000)
        );
    }

    #[test]
    fn invalid_limits_are_refused() {
        assert_eq!(PromptLimits::new(0, 1), Err(LimitError::MaxOutputTokens));
        assert_eq!(
            PromptLimits::new(40_000, 1),
            Err(LimitError::MaxOutputTokens)
        );
        assert_eq!(PromptLimits::new(1, 0), Err(LimitError::TimeoutMs));
        assert!(PromptLimits::new(MAX_OUTPUT_TOKENS_CEILING, 1).is_ok());
        assert_eq!(
            LimitError::MaxOutputTokens.to_string(),
            "maxOutputTokens must be an integer in 1..32768"
        );
        assert_eq!(
            LimitError::TimeoutMs.to_string(),
            "timeoutMs must be a positive integer"
        );
    }

    #[test]
    fn a_configured_set_replaces_the_defaults() {
        let configured = PromptLimitOverrides::empty()
            .with("decomposition", PromptLimits::new(6_000, 90_000).unwrap());
        assert_eq!(
            configured
                .get("decomposition")
                .map(PromptLimits::timeout_ms),
            Some(90_000)
        );
        assert_eq!(configured.get("task_parse"), None);
        assert_eq!(
            configured.max_timeout_ms(DEFAULT_STRUCTURED_TIMEOUT_MS),
            90_000
        );
        assert_eq!(PromptLimitOverrides::empty().max_timeout_ms(30_000), 30_000);
        let replaced = configured.with("decomposition", PromptLimits::new(1, 1).unwrap());
        assert_eq!(
            replaced.get("decomposition"),
            Some(PromptLimits::new(1, 1).unwrap())
        );
    }

    #[test]
    fn effective_bound_accepts_only_a_valid_per_call_value() {
        assert_eq!(effective_max_output_tokens(Some(8_000), 2_000), 8_000);
        assert_eq!(effective_max_output_tokens(None, 2_000), 2_000);
        for bad in [0, 32_769, 1_000_000] {
            assert_eq!(
                effective_max_output_tokens(Some(bad), 2_000),
                2_000,
                "{bad}"
            );
        }
        assert_eq!(effective_max_output_tokens(Some(32_768), 2_000), 32_768);
    }
}
