//! The consent and budget gate (SERVER-SPEC §7.7; `policy-llm.ts`): the only
//! way to a provider that spends money. It wraps the provider port and, for
//! every attempt, checks the owner's consent for this provider, resolves the
//! budget (fail-closed), reserves an upper bound of the attempt's cost in the
//! owner's ledger before anything leaves the process, and settles afterwards.
//!
//! Order: owner → consent → already aborted → limits → message size and
//! reservation → `on_charge(reservation)` → aborted while reserving (settle
//! at 0) → the provider → settle (actual, or the reservation when the call
//! failed or reported no usable cost) → `on_charge(settled)` → over the limit
//! after settling (the answer is dropped, the cost stays).

use std::fmt;
use std::sync::Arc;

use crate::chat::{DEFAULT_MAX_OUTPUT_TOKENS, Pricing};
use crate::error::{BudgetBlockReason, BudgetLimitKind, LlmError};
use crate::limits::{effective_max_output_tokens, max_prompt_timeout_ms};
use crate::messages::{check_message_sizes, structured_messages};
use crate::port::{LlmFuture, LlmPort, LlmRequest, LlmResponse, LlmUsage};
use crate::spend::{
    DEFAULT_LLM_MAX_RETRIES, DEFAULT_STALE_RESERVATION_MARGIN_MS, LedgerError, ReserveInput,
    SettleInput, SettleReason, SpendLedger, SpendTotals, SpendWindow, input_tokens_upper_bound,
    micro_usd_ceil, reservation_micro_usd, stale_reservation_threshold_with_fallback_ms, usd,
};
use crate::structured::GatedPort;
use crate::timer::Timer;

/// Daily and monthly limits in micro-dollars.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetLimits {
    /// The owner's day.
    pub daily_micro_usd: i64,
    /// The owner's month.
    pub monthly_micro_usd: i64,
}

/// The limits of an owner who never saved a budget: $0.20 a day, $5.00 a
/// month (PHASE3-PLAN §2.2).
pub const DEFAULT_BUDGET: BudgetLimits = BudgetLimits {
    daily_micro_usd: 200_000,
    monthly_micro_usd: 5_000_000,
};

/// What the owner saved as a budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavedBudget {
    /// Nothing: the gate's default limits apply.
    NotSaved,
    /// Saved limits. A zero limit turns AI off; it is never replaced by a
    /// default.
    Saved(BudgetLimits),
    /// A stored budget that cannot be read: the gate fails closed.
    Invalid,
}

/// The owner's consent record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentRecord {
    /// The owner's answer.
    pub granted: bool,
    /// The provider it was given for.
    pub provider: String,
}

/// What the gate needs to know about an owner at the moment of a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerAccess {
    /// The consent record, if the owner answered.
    pub consent: Option<ConsentRecord>,
    /// The saved budget.
    pub budget: SavedBudget,
    /// Now, and the owner's day and month (in the owner's time zone).
    pub window: SpendWindow,
}

/// Where the gate reads an owner's consent, budget and budget windows (in the
/// app: the planner's `owner` row and the clock). A short synchronous read.
pub trait AccessSource: Send + Sync {
    /// The owner's access, or `None` for an unknown owner.
    fn access(&self, owner_id: &str) -> Option<OwnerAccess>;
}

impl<A: AccessSource + ?Sized> AccessSource for &A {
    fn access(&self, owner_id: &str) -> Option<OwnerAccess> {
        (**self).access(owner_id)
    }
}

impl<A: AccessSource + ?Sized> AccessSource for Arc<A> {
    fn access(&self, owner_id: &str) -> Option<OwnerAccess> {
        (**self).access(owner_id)
    }
}

impl<A: AccessSource + ?Sized> AccessSource for Box<A> {
    fn access(&self, owner_id: &str) -> Option<OwnerAccess> {
        (**self).access(owner_id)
    }
}

/// How the gate is configured.
#[derive(Debug, Clone, PartialEq)]
pub struct PolicyOptions {
    /// The provider id consent records must name (in the fork: the host of
    /// the base URL, so a new host needs a new consent).
    pub provider_id: String,
    /// Prices for the reservation (the adapter must cost with the same ones).
    pub pricing: Pricing,
    /// Limits for an owner who saved none; they must be positive.
    pub default_budget: BudgetLimits,
    /// The adapter's output bound for a request that names none.
    pub max_output_tokens: u32,
    /// Open reservations older than this are recovered at the next
    /// reservation.
    pub stale_after_ms: u64,
    /// Retries of a settlement write that failed.
    pub settlement_retries: u32,
    /// The first settlement retry waits this long, each further one twice as
    /// long.
    pub settlement_backoff_ms: u64,
}

impl PolicyOptions {
    /// The defaults: [`DEFAULT_BUDGET`], 2,000 output tokens, recovery after
    /// the slowest attempt chain of the longest default prompt timeout with
    /// the JSON-mode fallback (120 s × 3 × 2 + 60 s = 780 s), two settlement
    /// retries from 50 ms.
    #[must_use]
    pub fn new(provider_id: impl Into<String>, pricing: Pricing) -> Self {
        Self {
            provider_id: provider_id.into(),
            pricing,
            default_budget: DEFAULT_BUDGET,
            max_output_tokens: DEFAULT_MAX_OUTPUT_TOKENS,
            stale_after_ms: stale_reservation_threshold_with_fallback_ms(
                max_prompt_timeout_ms(),
                DEFAULT_LLM_MAX_RETRIES,
                DEFAULT_STALE_RESERVATION_MARGIN_MS,
            ),
            settlement_retries: 2,
            settlement_backoff_ms: 50,
        }
    }
}

/// The gate around the provider port `P` (the reference's `PolicyLlm`).
pub struct PolicyLlm<P> {
    inner: P,
    options: PolicyOptions,
    access: Arc<dyn AccessSource>,
    ledger: Arc<dyn SpendLedger>,
    timer: Arc<dyn Timer>,
}

impl<P> PolicyLlm<P> {
    /// The gate around `inner`.
    pub fn new(
        inner: P,
        options: PolicyOptions,
        access: Arc<dyn AccessSource>,
        ledger: Arc<dyn SpendLedger>,
        timer: Arc<dyn Timer>,
    ) -> Self {
        Self {
            inner,
            options,
            access,
            ledger,
            timer,
        }
    }

    /// The configuration.
    pub const fn options(&self) -> &PolicyOptions {
        &self.options
    }

    /// The port behind the gate.
    pub const fn inner(&self) -> &P {
        &self.inner
    }
}

impl<P: fmt::Debug> fmt::Debug for PolicyLlm<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PolicyLlm")
            .field("inner", &self.inner)
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

fn budget_error(
    kind: BudgetLimitKind,
    limit_micro_usd: i64,
    spent_micro_usd: i64,
    reason: BudgetBlockReason,
) -> LlmError {
    LlmError::budget_exceeded(kind, usd(limit_micro_usd), usd(spent_micro_usd), reason)
}

fn limits_for(budget: SavedBudget, default: BudgetLimits) -> Result<BudgetLimits, LlmError> {
    match budget {
        SavedBudget::NotSaved => {
            if default.daily_micro_usd <= 0 || default.monthly_micro_usd <= 0 {
                return Err(budget_error(
                    BudgetLimitKind::Daily,
                    default.daily_micro_usd,
                    0,
                    BudgetBlockReason::InvalidLimit,
                ));
            }
            Ok(default)
        }
        SavedBudget::Invalid => Err(budget_error(
            BudgetLimitKind::Daily,
            0,
            0,
            BudgetBlockReason::InvalidLimit,
        )),
        SavedBudget::Saved(limits) => {
            if limits.daily_micro_usd < 0 || limits.monthly_micro_usd < 0 {
                return Err(budget_error(
                    BudgetLimitKind::Daily,
                    limits.daily_micro_usd,
                    0,
                    BudgetBlockReason::InvalidLimit,
                ));
            }
            // A saved zero is AI turned off, not a missing budget.
            if limits.daily_micro_usd == 0 {
                return Err(budget_error(
                    BudgetLimitKind::Daily,
                    0,
                    0,
                    BudgetBlockReason::LimitReached,
                ));
            }
            if limits.monthly_micro_usd == 0 {
                return Err(budget_error(
                    BudgetLimitKind::Monthly,
                    0,
                    0,
                    BudgetBlockReason::LimitReached,
                ));
            }
            Ok(limits)
        }
    }
}

const fn charge(
    input_tokens: u64,
    output_tokens: u64,
    cached: Option<u64>,
    micros: i64,
) -> LlmUsage {
    LlmUsage {
        input_tokens,
        output_tokens,
        cached_input_tokens: cached,
        cost_usd: Some(micros as f64 / 1_000_000.0),
    }
}

impl<P: LlmPort> PolicyLlm<P> {
    async fn gate(&self, request: LlmRequest<'_>) -> Result<LlmResponse, LlmError> {
        let Some(owner_id) = request.owner_id.filter(|id| !id.is_empty()) else {
            return Err(LlmError::unavailable(
                "llm owner is required for consent and budget",
                false,
            ));
        };
        let access = self.access.access(owner_id);
        let consented = access
            .as_ref()
            .and_then(|access| access.consent.as_ref())
            .is_some_and(|consent| consent.granted && consent.provider == self.options.provider_id);
        let Some(access) = access.filter(|_| consented) else {
            return Err(LlmError::unavailable(
                "LLM consent is missing or revoked; using manual mode",
                false,
            ));
        };
        // FU-76: a caller that already gave up never reserves.
        if request.signal.is_some_and(|signal| signal.is_aborted()) {
            return Err(LlmError::aborted());
        }
        let limits = limits_for(access.budget, self.options.default_budget)?;

        // FU-54: the adapter sends exactly these messages (the same builder,
        // plus the fallback instruction the bound already counts) with the
        // same output bound, so the reservation covers what is sent. A
        // message over the cap is refused here, before anything is reserved.
        let messages = structured_messages(
            request.prompt_id,
            request.version,
            request.schema_id,
            request.input,
        )?;
        check_message_sizes(&messages)?;
        let [system, user] = &messages;
        let max_output_tokens =
            effective_max_output_tokens(request.max_output_tokens, self.options.max_output_tokens);
        let Some(estimate) = reservation_micro_usd(
            input_tokens_upper_bound(&system.content, &user.content),
            max_output_tokens,
            &self.options.pricing,
        ) else {
            return Err(budget_error(
                BudgetLimitKind::Daily,
                limits.daily_micro_usd,
                0,
                BudgetBlockReason::InvalidEstimate,
            ));
        };

        let window = access.window;
        let purpose = format!("{}@{}", request.prompt_id, request.version);
        let reservation = self
            .ledger
            .reserve(&ReserveInput {
                owner_id,
                purpose: &purpose,
                agent_run_id: request.agent_run_id,
                estimate_micro_usd: estimate,
                daily_limit_micro_usd: limits.daily_micro_usd,
                monthly_limit_micro_usd: limits.monthly_micro_usd,
                window,
                stale_after_ms: self.options.stale_after_ms,
            })
            .map_err(|error| match error {
                LedgerError::Refused(refusal) => refusal.into_error(),
                LedgerError::Unavailable => {
                    LlmError::unavailable("llm spend ledger unavailable", false)
                }
            })?;
        // FU-54: from here the attempt may be billed; until it settles the
        // reservation is the charge.
        let reserved = charge(0, 0, None, estimate);
        request.charged(&reserved);
        let settle = |actual_micro_usd: i64, usage: &LlmUsage, reason: SettleReason| {
            let input = SettleInput {
                id: &reservation,
                actual_micro_usd,
                input_tokens: usage.input_tokens,
                output_tokens: usage.output_tokens,
                cached_tokens: usage.cached_input_tokens.unwrap_or(0),
                reason,
                window,
            };
            async move { self.settle_with_retry(&input).await }
        };

        // Aborted while the reservation was written: the prompt never left,
        // so the row settles at its true cost, zero, and that is the charge.
        if request.signal.is_some_and(|signal| signal.is_aborted()) {
            let unsent = charge(0, 0, None, 0);
            settle(0, &unsent, SettleReason::Actual).await;
            request.charged(&unsent);
            return Err(LlmError::aborted().with_usage(unsent));
        }

        let response = match self.inner.complete(request).await {
            Ok(response) => response,
            Err(error) => {
                // A timeout, an abort or a transport failure may still have
                // been billed: settle at the reservation. If the write keeps
                // failing the row stays open for recovery.
                settle(estimate, &reserved, SettleReason::ReservedFallback).await;
                request.charged(&reserved);
                return Err(error.with_usage(reserved));
            }
        };

        let usage = response.usage;
        let Some(actual) = usage.cost_usd.and_then(micro_usd_ceil) else {
            let fallback = charge(
                usage.input_tokens,
                usage.output_tokens,
                usage.cached_input_tokens,
                estimate,
            );
            settle(estimate, &fallback, SettleReason::ReservedFallback).await;
            request.charged(&fallback);
            return Err(budget_error(
                BudgetLimitKind::Daily,
                limits.daily_micro_usd,
                0,
                BudgetBlockReason::UnpricedUsage,
            )
            .with_usage(fallback));
        };
        // The cost as the ledger keeps it (whole micro-dollars, rounded up),
        // so the run's recorded cost equals its ledger rows.
        let billed = charge(
            usage.input_tokens,
            usage.output_tokens,
            usage.cached_input_tokens,
            actual,
        );
        let answer = LlmResponse {
            usage: billed,
            provider: Some(self.options.provider_id.clone()),
            ..response
        };
        // A failed settlement leaves the row open (recovered later at the
        // reservation), so only a written actual replaces the charge.
        let Some(totals) = settle(actual, &billed, SettleReason::Actual).await else {
            return Ok(answer);
        };
        request.charged(&billed);
        if totals.day_micro_usd > limits.daily_micro_usd {
            return Err(budget_error(
                BudgetLimitKind::Daily,
                limits.daily_micro_usd,
                totals.day_micro_usd,
                BudgetBlockReason::LimitReached,
            )
            .with_usage(billed));
        }
        if totals.month_micro_usd > limits.monthly_micro_usd {
            return Err(budget_error(
                BudgetLimitKind::Monthly,
                limits.monthly_micro_usd,
                totals.month_micro_usd,
                BudgetBlockReason::LimitReached,
            )
            .with_usage(billed));
        }
        Ok(answer)
    }

    async fn settle_with_retry(&self, input: &SettleInput<'_>) -> Option<SpendTotals> {
        let mut attempt = 0_u32;
        loop {
            match self.ledger.settle(input) {
                Ok(totals) => return Some(totals),
                Err(_) if attempt >= self.options.settlement_retries => return None,
                Err(_) => {
                    let wait = self
                        .options
                        .settlement_backoff_ms
                        .saturating_mul(2_u64.saturating_pow(attempt));
                    self.timer.sleep(wait).await;
                    attempt += 1;
                }
            }
        }
    }
}

impl<P: LlmPort> LlmPort for PolicyLlm<P> {
    fn complete<'a>(&'a self, request: LlmRequest<'a>) -> LlmFuture<'a> {
        Box::pin(self.gate(request))
    }
}

impl<P: LlmPort> GatedPort for PolicyLlm<P> {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_limits_resolve_fail_closed() {
        let saved = |daily, monthly| {
            SavedBudget::Saved(BudgetLimits {
                daily_micro_usd: daily,
                monthly_micro_usd: monthly,
            })
        };
        assert_eq!(
            limits_for(SavedBudget::NotSaved, DEFAULT_BUDGET),
            Ok(DEFAULT_BUDGET)
        );
        assert_eq!(
            limits_for(saved(1, 2), DEFAULT_BUDGET),
            Ok(BudgetLimits {
                daily_micro_usd: 1,
                monthly_micro_usd: 2
            })
        );
        let reason = |result: Result<BudgetLimits, LlmError>| match result.unwrap_err().kind {
            crate::error::LlmErrorKind::BudgetExceeded { kind, reason, .. } => (kind, reason),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            reason(limits_for(saved(0, 5), DEFAULT_BUDGET)),
            (BudgetLimitKind::Daily, BudgetBlockReason::LimitReached)
        );
        assert_eq!(
            reason(limits_for(saved(1, 0), DEFAULT_BUDGET)),
            (BudgetLimitKind::Monthly, BudgetBlockReason::LimitReached)
        );
        assert_eq!(
            reason(limits_for(saved(-1, 5), DEFAULT_BUDGET)),
            (BudgetLimitKind::Daily, BudgetBlockReason::InvalidLimit)
        );
        assert_eq!(
            reason(limits_for(SavedBudget::Invalid, DEFAULT_BUDGET)),
            (BudgetLimitKind::Daily, BudgetBlockReason::InvalidLimit)
        );
        // Defaults that are not positive fail closed too.
        let broken = BudgetLimits {
            daily_micro_usd: 0,
            monthly_micro_usd: 5,
        };
        assert_eq!(
            reason(limits_for(SavedBudget::NotSaved, broken)),
            (BudgetLimitKind::Daily, BudgetBlockReason::InvalidLimit)
        );
    }

    #[test]
    fn the_default_options_recover_after_the_slowest_chain() {
        let options =
            PolicyOptions::new("api.deepseek.com", crate::chat::REFERENCE_DEEPSEEK_PRICING);
        assert_eq!(options.stale_after_ms, 780_000);
        assert_eq!(options.default_budget, DEFAULT_BUDGET);
        assert_eq!(options.max_output_tokens, 2_000);
        assert_eq!(
            (options.settlement_retries, options.settlement_backoff_ms),
            (2, 50)
        );
    }
}
