//! The spend ledger contract and the reservation bound (SERVER-SPEC §7.7;
//! `spend-ledger.ts`).
//!
//! Every provider attempt reserves an upper bound of what it can cost before
//! anything leaves the process, then settles: at the actual cost, or at the
//! reservation when the attempt failed, timed out, was aborted or reported no
//! usable cost (the provider may have billed it). A reservation is never
//! released; one left open by a crash is recovered at its reserved amount.
//!
//! Money is whole micro-dollars (`i64`), as the store keeps it (blueprint 15
//! §3.2): reservations and actual costs are rounded up to the next
//! micro-dollar. The owner's day and month are the caller's
//! ([`SpendWindow`]): the fork counts them in the owner's time zone
//! (PHASE3-PLAN §2.2), where the reference counts UTC days.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::chat::Pricing;
use crate::error::{BudgetBlockReason, BudgetLimitKind, LlmError};
use crate::messages::STRICT_JSON_INSTRUCTION;

/// The adapter's default attempt timeout (05 §8).
pub const DEFAULT_LLM_REQUEST_TIMEOUT_MS: u64 = 30_000;
/// The adapter's retries after the first attempt for 429 and 5xx (05 §8).
pub const DEFAULT_LLM_MAX_RETRIES: u32 = 2;
/// Grace after the slowest possible attempt chain before recovery.
pub const DEFAULT_STALE_RESERVATION_MARGIN_MS: u64 = 60_000;
/// Attempt chains one adapter call may run: the JSON-mode request and the
/// single strict-instruction fallback, each with its own 429/5xx retries.
pub const LLM_ATTEMPT_CHAINS_WITH_FALLBACK: u64 = 2;
/// The largest amount the ledger keeps: one billion dollars (the store's
/// `MicroUsd::MAX`).
pub const MAX_MICRO_USD: i64 = 1_000_000_000_000_000;

const MESSAGE_OVERHEAD_TOKENS: u64 = 16;
const REQUEST_OVERHEAD_TOKENS: u64 = 64;
const MESSAGES_PER_REQUEST: u64 = 2;

/// One attempt chain: `timeout × (retries + 1) + margin`. It does not cover
/// the JSON-mode fallback; recovery uses
/// [`stale_reservation_threshold_with_fallback_ms`].
#[must_use]
pub const fn stale_reservation_threshold_ms(
    request_timeout_ms: u64,
    retries: u32,
    margin_ms: u64,
) -> u64 {
    request_timeout_ms
        .saturating_mul(retries as u64 + 1)
        .saturating_add(margin_ms)
}

/// FU-54: the age after which an open reservation is certainly abandoned. One
/// adapter call may run the JSON-mode chain and then the fallback chain, so
/// `timeout × (retries + 1) × 2 + margin`.
#[must_use]
pub const fn stale_reservation_threshold_with_fallback_ms(
    request_timeout_ms: u64,
    retries: u32,
    margin_ms: u64,
) -> u64 {
    stale_reservation_threshold_ms(request_timeout_ms, retries, 0)
        .saturating_mul(LLM_ATTEMPT_CHAINS_WITH_FALLBACK)
        .saturating_add(margin_ms)
}

/// An upper bound of the prompt tokens of the messages the adapter sends: the
/// UTF-8 bytes of the system and user messages and of the fallback
/// instruction, plus a fixed overhead per message and request. A token always
/// covers at least one byte, so bytes bound tokens; never lower this to an
/// average.
#[must_use]
pub const fn input_tokens_upper_bound(system: &str, user: &str) -> u64 {
    let bytes = system.len() as u64 + user.len() as u64 + STRICT_JSON_INSTRUCTION.len() as u64;
    let bound = bytes + MESSAGE_OVERHEAD_TOKENS * MESSAGES_PER_REQUEST + REQUEST_OVERHEAD_TOKENS;
    if bound == 0 { 1 } else { bound }
}

/// Dollars rounded up to the next micro-dollar (the reference's
/// `roundUpToMicroUsd` in whole micro-dollars). `None` for a non-finite or
/// negative amount and for one above [`MAX_MICRO_USD`], where the reference
/// returns 0: an amount the ledger cannot hold blocks the call instead.
#[must_use]
pub fn micro_usd_ceil(usd: f64) -> Option<i64> {
    if !usd.is_finite() || usd < 0.0 {
        return None;
    }
    let micros = (usd * 1_000_000.0 - 1e-9).ceil().max(0.0);
    // Compared as a float first, so the conversion cannot overflow; every
    // whole number up to the limit is an exact `f64`.
    (micros <= MAX_MICRO_USD as f64).then_some(micros as i64)
}

/// The amount in dollars (exact for every amount up to [`MAX_MICRO_USD`]).
#[must_use]
pub fn usd(micros: i64) -> f64 {
    micros as f64 / 1_000_000.0
}

/// The reservation of one attempt: the input bound at the input price plus the
/// output bound at the output price, rounded up (no cache discount). `None`
/// when the amount is not one the ledger can hold.
#[must_use]
pub fn reservation_micro_usd(
    input_tokens: u64,
    max_output_tokens: u32,
    pricing: &Pricing,
) -> Option<i64> {
    let usd = (input_tokens as f64 * pricing.input_usd()
        + f64::from(max_output_tokens) * pricing.output_usd())
        / 1_000_000.0;
    micro_usd_ceil(usd)
}

/// The owner's budget windows at one instant: the start (inclusive) of the
/// owner's day and month that contain `now_ms`. All UTC milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpendWindow {
    /// The instant of the reservation; rows are created (and settled) at it.
    pub now_ms: i64,
    /// The start of the owner's day.
    pub day_start_ms: i64,
    /// The start of the owner's month.
    pub month_start_ms: i64,
}

/// Why a reservation was settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettleReason {
    /// The attempt's actual cost.
    Actual,
    /// The attempt failed, timed out, was aborted or reported no usable cost:
    /// the reservation stands.
    ReservedFallback,
    /// An abandoned reservation, recovered at its reserved amount.
    Recovered,
}

impl SettleReason {
    /// The reason as the ledger stores it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Actual => "actual",
            Self::ReservedFallback => "reserved_fallback",
            Self::Recovered => "recovered",
        }
    }
}

/// A reservation to make.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReserveInput<'a> {
    /// The owner whose day and month it counts against.
    pub owner_id: &'a str,
    /// `<prompt>@<version>`.
    pub purpose: &'a str,
    /// The agent run the attempt belongs to; the run's cost follows its rows.
    pub agent_run_id: Option<&'a str>,
    /// The amount to hold (not negative).
    pub estimate_micro_usd: i64,
    /// The owner's daily limit (positive).
    pub daily_limit_micro_usd: i64,
    /// The owner's monthly limit (positive).
    pub monthly_limit_micro_usd: i64,
    /// When, and the windows it counts in.
    pub window: SpendWindow,
    /// Open rows of the owner older than this are recovered first.
    pub stale_after_ms: u64,
}

/// A settlement to write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SettleInput<'a> {
    /// The reservation's id.
    pub id: &'a str,
    /// The amount to keep (not negative).
    pub actual_micro_usd: i64,
    /// Prompt tokens.
    pub input_tokens: u64,
    /// Completion tokens.
    pub output_tokens: u64,
    /// Prompt tokens served from the cache.
    pub cached_tokens: u64,
    /// Why.
    pub reason: SettleReason,
    /// The reservation's window: `now_ms` is the settlement time the row
    /// records (the reservation's, as the reference does), and the totals are
    /// counted in its day and month.
    pub window: SpendWindow,
}

/// The owner's spend in a window after a settlement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SpendTotals {
    /// Spent (settled rows at their amount, open rows at their reservation)
    /// in the owner's day.
    pub day_micro_usd: i64,
    /// The same in the owner's month.
    pub month_micro_usd: i64,
}

/// A refused reservation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetRefusal {
    /// The window that refused.
    pub kind: BudgetLimitKind,
    /// Its limit.
    pub limit_micro_usd: i64,
    /// What it already holds.
    pub spent_micro_usd: i64,
    /// Why.
    pub reason: BudgetBlockReason,
}

impl BudgetRefusal {
    /// The `budget_exceeded` error it becomes.
    #[must_use]
    pub fn into_error(self) -> LlmError {
        LlmError::budget_exceeded(
            self.kind,
            usd(self.limit_micro_usd),
            usd(self.spent_micro_usd),
            self.reason,
        )
    }
}

/// A ledger failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LedgerError {
    /// The reservation would pass a limit, or a limit or the estimate is
    /// invalid.
    Refused(BudgetRefusal),
    /// The ledger could not be read or written.
    Unavailable,
}

impl fmt::Display for LedgerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(refusal) => write!(f, "{}", refusal.into_error()),
            Self::Unavailable => f.write_str("llm spend ledger unavailable"),
        }
    }
}

impl std::error::Error for LedgerError {}

/// The owner's spend ledger (the reference's `LlmSpendLedger`; in the app the
/// `llm_spend` table). Methods are short synchronous transactions; the gate
/// never holds one across the network.
///
/// The contract (`testing::check_spend_ledger` runs it against any
/// implementation):
///
/// * [`SpendLedger::reserve`] is atomic. It first recovers the owner's
///   abandoned reservations: an open row created before
///   `window.now_ms − stale_after_ms` is settled at its reservation
///   ([`SettleReason::Recovered`], no tokens, settled at `window.now_ms`),
///   and stays recovered even when the new reservation is refused. It then
///   sums the owner's rows (settled ones at their amount, open ones at their
///   reservation, released ones not at all) created from the month's start,
///   and those from the day's start, and refuses with `projected_limit` when
///   either sum plus the estimate passes its limit (the day is checked
///   first). Otherwise it inserts an open row created at `window.now_ms` and
///   returns its new id. A limit that is not positive or a negative estimate
///   is refused with `invalid_limit`.
/// * [`SpendLedger::settle`] changes only an open row: it becomes settled at
///   the given amount (a negative amount keeps the reservation), with the
///   tokens, the reason and `window.now_ms` as its time. A settled row is
///   never changed again. It returns the owner's totals in the window.
pub trait SpendLedger: Send + Sync {
    /// Reserves against the owner's day and month.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Refused`] when a limit would be passed;
    /// [`LedgerError::Unavailable`] when the ledger cannot be written.
    fn reserve(&self, input: &ReserveInput<'_>) -> Result<String, LedgerError>;

    /// Settles a reservation and returns the owner's totals.
    ///
    /// # Errors
    ///
    /// [`LedgerError::Unavailable`] when the ledger cannot be written; the
    /// row then stays open until it is recovered.
    fn settle(&self, input: &SettleInput<'_>) -> Result<SpendTotals, LedgerError>;
}

impl<L: SpendLedger + ?Sized> SpendLedger for &L {
    fn reserve(&self, input: &ReserveInput<'_>) -> Result<String, LedgerError> {
        (**self).reserve(input)
    }

    fn settle(&self, input: &SettleInput<'_>) -> Result<SpendTotals, LedgerError> {
        (**self).settle(input)
    }
}

impl<L: SpendLedger + ?Sized> SpendLedger for Box<L> {
    fn reserve(&self, input: &ReserveInput<'_>) -> Result<String, LedgerError> {
        (**self).reserve(input)
    }

    fn settle(&self, input: &SettleInput<'_>) -> Result<SpendTotals, LedgerError> {
        (**self).settle(input)
    }
}

impl<L: SpendLedger + ?Sized> SpendLedger for Arc<L> {
    fn reserve(&self, input: &ReserveInput<'_>) -> Result<String, LedgerError> {
        (**self).reserve(input)
    }

    fn settle(&self, input: &SettleInput<'_>) -> Result<SpendTotals, LedgerError> {
        (**self).settle(input)
    }
}

/// The state of a ledger row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpendState {
    /// Held, not settled yet.
    Reserved,
    /// Settled.
    Settled,
    /// Defined by the schema but never written: reservations are not released.
    Released,
}

/// One row of [`InMemorySpendLedger`] (the `llm_spend` columns).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpendRow {
    /// Its id.
    pub id: String,
    /// The owner.
    pub owner_id: String,
    /// `<prompt>@<version>`.
    pub purpose: String,
    /// Its state.
    pub state: SpendState,
    /// The amount held.
    pub reserved_micro_usd: i64,
    /// The amount settled.
    pub actual_micro_usd: Option<i64>,
    /// Prompt tokens.
    pub input_tokens: u64,
    /// Completion tokens.
    pub output_tokens: u64,
    /// Cached prompt tokens.
    pub cached_tokens: u64,
    /// When it was reserved.
    pub created_at_ms: i64,
    /// When it was settled.
    pub settled_at_ms: Option<i64>,
    /// Why it was settled.
    pub settle_reason: Option<SettleReason>,
    /// The linked agent run.
    pub agent_run_id: Option<String>,
}

impl SpendRow {
    /// What the row counts for: a settled row its amount, any other its
    /// reservation.
    #[must_use]
    pub fn spend_micro_usd(&self) -> i64 {
        match self.state {
            SpendState::Settled => self.actual_micro_usd.unwrap_or(self.reserved_micro_usd),
            SpendState::Reserved | SpendState::Released => self.reserved_micro_usd,
        }
    }
}

/// The deterministic in-memory ledger of tests and fakes (the reference's
/// `InMemorySpendLedger`). Ids are `spend-1`, `spend-2`, ….
#[derive(Debug, Default)]
pub struct InMemorySpendLedger {
    state: Mutex<MemoryState>,
}

#[derive(Debug, Default)]
struct MemoryState {
    rows: Vec<SpendRow>,
    issued: u64,
}

impl InMemorySpendLedger {
    /// An empty ledger.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> MutexGuard<'_, MemoryState> {
        // Every change is one assignment, so a poisoned lock holds whole rows.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Every row, in insertion order.
    #[must_use]
    pub fn rows(&self) -> Vec<SpendRow> {
        self.state().rows.clone()
    }

    /// Adds a row as it is (to set up a state, such as an old reservation).
    pub fn push_row(&self, row: SpendRow) {
        self.state().rows.push(row);
    }

    /// The run's cost as the ledger sees it (open rows at their reservation),
    /// or `None` when no row links to it.
    #[must_use]
    pub fn run_cost_micro_usd(&self, agent_run_id: &str) -> Option<i64> {
        let state = self.state();
        let mut rows = state
            .rows
            .iter()
            .filter(|row| {
                row.agent_run_id.as_deref() == Some(agent_run_id)
                    && row.state != SpendState::Released
            })
            .peekable();
        rows.peek()?;
        Some(rows.fold(0, |sum, row| sum.saturating_add(row.spend_micro_usd())))
    }

    /// What every row counts for, summed.
    #[must_use]
    pub fn total_micro_usd(&self) -> i64 {
        self.state()
            .rows
            .iter()
            .filter(|row| row.state != SpendState::Released)
            .fold(0, |sum, row| sum.saturating_add(row.spend_micro_usd()))
    }
}

fn totals_of(rows: &[SpendRow], owner_id: &str, window: SpendWindow) -> SpendTotals {
    let mut totals = SpendTotals::default();
    for row in rows {
        if row.owner_id != owner_id
            || row.state == SpendState::Released
            || row.created_at_ms < window.month_start_ms
        {
            continue;
        }
        let spend = row.spend_micro_usd();
        totals.month_micro_usd = totals.month_micro_usd.saturating_add(spend);
        if row.created_at_ms >= window.day_start_ms {
            totals.day_micro_usd = totals.day_micro_usd.saturating_add(spend);
        }
    }
    totals
}

impl SpendLedger for InMemorySpendLedger {
    fn reserve(&self, input: &ReserveInput<'_>) -> Result<String, LedgerError> {
        if input.estimate_micro_usd < 0
            || input.daily_limit_micro_usd <= 0
            || input.monthly_limit_micro_usd <= 0
        {
            return Err(LedgerError::Refused(BudgetRefusal {
                kind: BudgetLimitKind::Daily,
                limit_micro_usd: input.daily_limit_micro_usd,
                spent_micro_usd: 0,
                reason: BudgetBlockReason::InvalidLimit,
            }));
        }
        let now = input.window.now_ms;
        let mut state = self.state();
        let cutoff = now.saturating_sub(i64::try_from(input.stale_after_ms).unwrap_or(i64::MAX));
        for row in &mut state.rows {
            if row.owner_id == input.owner_id
                && row.state == SpendState::Reserved
                && row.created_at_ms < cutoff
            {
                row.state = SpendState::Settled;
                row.actual_micro_usd = Some(row.reserved_micro_usd);
                row.input_tokens = 0;
                row.output_tokens = 0;
                row.cached_tokens = 0;
                row.settled_at_ms = Some(now);
                row.settle_reason = Some(SettleReason::Recovered);
            }
        }
        let totals = totals_of(&state.rows, input.owner_id, input.window);
        let refuse = |kind, limit_micro_usd, spent_micro_usd| {
            Err(LedgerError::Refused(BudgetRefusal {
                kind,
                limit_micro_usd,
                spent_micro_usd,
                reason: BudgetBlockReason::ProjectedLimit,
            }))
        };
        if totals
            .day_micro_usd
            .saturating_add(input.estimate_micro_usd)
            > input.daily_limit_micro_usd
        {
            return refuse(
                BudgetLimitKind::Daily,
                input.daily_limit_micro_usd,
                totals.day_micro_usd,
            );
        }
        if totals
            .month_micro_usd
            .saturating_add(input.estimate_micro_usd)
            > input.monthly_limit_micro_usd
        {
            return refuse(
                BudgetLimitKind::Monthly,
                input.monthly_limit_micro_usd,
                totals.month_micro_usd,
            );
        }
        state.issued += 1;
        let id = format!("spend-{}", state.issued);
        state.rows.push(SpendRow {
            id: id.clone(),
            owner_id: input.owner_id.to_owned(),
            purpose: input.purpose.to_owned(),
            state: SpendState::Reserved,
            reserved_micro_usd: input.estimate_micro_usd,
            actual_micro_usd: None,
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            created_at_ms: now,
            settled_at_ms: None,
            settle_reason: None,
            agent_run_id: input.agent_run_id.map(str::to_owned),
        });
        Ok(id)
    }

    fn settle(&self, input: &SettleInput<'_>) -> Result<SpendTotals, LedgerError> {
        let mut state = self.state();
        let Some(row) = state.rows.iter_mut().find(|row| row.id == input.id) else {
            return Ok(SpendTotals::default());
        };
        if row.state == SpendState::Reserved {
            row.state = SpendState::Settled;
            row.actual_micro_usd = Some(if input.actual_micro_usd >= 0 {
                input.actual_micro_usd
            } else {
                row.reserved_micro_usd
            });
            row.input_tokens = input.input_tokens;
            row.output_tokens = input.output_tokens;
            row.cached_tokens = input.cached_tokens;
            row.settled_at_ms = Some(input.window.now_ms);
            row.settle_reason = Some(input.reason);
        }
        let owner_id = row.owner_id.clone();
        Ok(totals_of(&state.rows, &owner_id, input.window))
    }
}
