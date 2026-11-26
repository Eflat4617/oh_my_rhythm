//! What the planner's consent and budget gate (`ohmydate_llm::PolicyLlm`)
//! reads and writes, over Rhythm's store (PHASE3-PLAN §2.2): the owner's
//! consent, budget and budget windows (`StoreAccess`), the `llm_spend`
//! ledger (`StoreLedger`) and a monotonic timer on the async runtime. Each
//! call takes the store lock for one short transaction and lets it go, so
//! nothing holds it across the network.
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ohmydate_app::spend::{
    self, BudgetWindow, LimitWindow, RefusalReason, Reservation, ReserveRequest, Settlement,
};
use ohmydate_app::{settings, AppError};
use ohmydate_domain::{Id, Instant};
use ohmydate_llm::{
    AccessSource, BudgetBlockReason, BudgetLimitKind, BudgetLimits, BudgetRefusal, ConsentRecord,
    LedgerError, OwnerAccess, ReserveInput, SavedBudget, SettleInput, SettleReason, Sleep,
    SpendLedger, SpendTotals, SpendWindow, Timer,
};

use crate::extensions;
use crate::storage::Store;

/// The async runtime's clock: `now_ms` counts from when it was made.
#[derive(Debug)]
pub(crate) struct TokioTimer {
    origin: std::time::Instant,
}

impl TokioTimer {
    pub(crate) fn new() -> Self {
        Self {
            origin: std::time::Instant::now(),
        }
    }
}

impl Timer for TokioTimer {
    fn now_ms(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn sleep(&self, ms: u64) -> Sleep<'_> {
        Box::pin(tokio::time::sleep(Duration::from_millis(ms)))
    }
}

/// Whether AI may be used now: both the `assistant` and the `planner`
/// extension are on. Read under the caller's store lock.
pub(crate) fn extensions_on(store: &Store) -> Result<bool, String> {
    Ok(store.enabled(extensions::ASSISTANT)? && store.enabled(extensions::PLANNER)?)
}

fn spend_window(window: BudgetWindow) -> SpendWindow {
    SpendWindow {
        now_ms: window.now.epoch_ms(),
        day_start_ms: window.day_start.epoch_ms(),
        month_start_ms: window.month_start.epoch_ms(),
    }
}

fn budget_window(window: SpendWindow) -> Option<BudgetWindow> {
    Some(BudgetWindow {
        now: Instant::from_epoch_ms(window.now_ms)?,
        day_start: Instant::from_epoch_ms(window.day_start_ms)?,
        month_start: Instant::from_epoch_ms(window.month_start_ms)?,
    })
}

/// The owner's consent, saved budget and day and month, read at every
/// attempt. An attempt finds nobody (and so no consent: `llm_unavailable`,
/// nothing sent) once either extension is off, so turning one off stops AI
/// at the next attempt even before the run sees its abort.
pub(crate) struct StoreAccess {
    store: Arc<Mutex<Store>>,
}

impl StoreAccess {
    pub(crate) fn new(store: Arc<Mutex<Store>>) -> Self {
        Self { store }
    }
}

impl AccessSource for StoreAccess {
    fn access(&self, owner_id: &str) -> Option<OwnerAccess> {
        let store = self.store.lock().ok()?;
        if !extensions_on(&store).ok()? {
            return None;
        }
        let (owner, window) = store
            .planner_read(|unit| Ok((settings::owner(unit)?, spend::window(unit)?)))
            .ok()?;
        drop(store);
        if owner.id.to_string() != owner_id {
            return None;
        }
        Some(OwnerAccess {
            consent: owner.llm.consent.map(|consent| ConsentRecord {
                granted: consent.granted,
                provider: consent.provider,
            }),
            budget: match owner.llm.budget {
                None => SavedBudget::NotSaved,
                Some(budget) => SavedBudget::Saved(BudgetLimits {
                    daily_micro_usd: budget.daily.micros(),
                    monthly_micro_usd: budget.monthly.micros(),
                }),
            },
            window: spend_window(window),
        })
    }
}

/// The planner's `llm_spend` table as the gate's ledger: one short write
/// transaction per call (A9's `spend::reserve` and `spend::settle`).
pub(crate) struct StoreLedger {
    store: Arc<Mutex<Store>>,
}

impl StoreLedger {
    pub(crate) fn new(store: Arc<Mutex<Store>>) -> Self {
        Self { store }
    }

    fn write<T>(
        &self,
        work: impl FnOnce(&ohmydate_app::Unit<'_>) -> Result<T, AppError>,
    ) -> Result<T, LedgerError> {
        let store = self.store.lock().map_err(|_| LedgerError::Unavailable)?;
        store.planner_write(work).map_err(|error| {
            if let AppError::Store(error) = &error {
                eprintln!("Assistant: 지출 기록 오류 {}", error.kind());
            }
            LedgerError::Unavailable
        })
    }
}

const fn refusal(refused: spend::SpendRefusal) -> BudgetRefusal {
    BudgetRefusal {
        kind: match refused.window {
            LimitWindow::Daily => BudgetLimitKind::Daily,
            LimitWindow::Monthly => BudgetLimitKind::Monthly,
        },
        limit_micro_usd: refused.limit_micro_usd,
        spent_micro_usd: refused.spent_micro_usd,
        reason: match refused.reason {
            RefusalReason::InvalidLimit => BudgetBlockReason::InvalidLimit,
            RefusalReason::ProjectedLimit => BudgetBlockReason::ProjectedLimit,
        },
    }
}

impl SpendLedger for StoreLedger {
    fn reserve(&self, input: &ReserveInput<'_>) -> Result<String, LedgerError> {
        let window = budget_window(input.window).ok_or(LedgerError::Unavailable)?;
        let run = match input.agent_run_id {
            Some(text) => Some(Id::parse(text).ok_or(LedgerError::Unavailable)?),
            None => None,
        };
        // A refusal is a result: the transaction commits the recovery it did
        // before the refusal is returned (FU-54).
        let reserved = self.write(|unit| {
            spend::reserve(
                unit,
                &ReserveRequest {
                    purpose: input.purpose,
                    agent_run_id: run.as_ref(),
                    estimate_micro_usd: input.estimate_micro_usd,
                    daily_limit_micro_usd: input.daily_limit_micro_usd,
                    monthly_limit_micro_usd: input.monthly_limit_micro_usd,
                    window,
                    stale_after_ms: input.stale_after_ms,
                },
            )
        })?;
        match reserved {
            Reservation::Reserved(id) => Ok(id.to_string()),
            Reservation::Refused(refused) => Err(LedgerError::Refused(refusal(refused))),
        }
    }

    fn settle(&self, input: &SettleInput<'_>) -> Result<SpendTotals, LedgerError> {
        let window = budget_window(input.window).ok_or(LedgerError::Unavailable)?;
        // An id this ledger never issued names no row: zero totals, as the
        // contract has it.
        let Some(id) = Id::parse(input.id) else {
            return Ok(SpendTotals::default());
        };
        let totals = self.write(|unit| {
            spend::settle(
                unit,
                &Settlement {
                    id: &id,
                    actual_micro_usd: input.actual_micro_usd,
                    input_tokens: input.input_tokens,
                    output_tokens: input.output_tokens,
                    cached_tokens: input.cached_tokens,
                    reason: match input.reason {
                        SettleReason::Actual => spend::SettleReason::Actual,
                        SettleReason::ReservedFallback => spend::SettleReason::ReservedFallback,
                        SettleReason::Recovered => spend::SettleReason::Recovered,
                    },
                    window,
                },
            )
        })?;
        Ok(SpendTotals {
            day_micro_usd: totals.day_micro_usd,
            month_micro_usd: totals.month_micro_usd,
        })
    }
}
