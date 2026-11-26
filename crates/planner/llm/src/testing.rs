//! Test support, behind the `testing` feature (always on in this crate's own
//! tests): a virtual clock that runs a future to completion without waiting
//! ([`VirtualTimer::run`]), joins, and the [`SpendLedger`] contract
//! ([`check_spend_ledger`]) that any ledger implementation must pass.
//!
//! Enable it in a dev-dependency only:
//! `ohmydate-llm = { workspace = true, features = ["testing"] }`.

use std::fmt;
use std::future::{Future, poll_fn};
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Wake, Waker};

use crate::error::{BudgetBlockReason, BudgetLimitKind};
use crate::spend::{
    BudgetRefusal, LedgerError, ReserveInput, SettleInput, SettleReason, SpendLedger, SpendTotals,
    SpendWindow,
};
use crate::timer::{Sleep, Timer};

/// A clock that moves only when [`VirtualTimer::run`] has nothing else to do
/// (or by [`VirtualTimer::advance`]). Clones share the clock.
#[derive(Debug, Clone, Default)]
pub struct VirtualTimer {
    clock: Arc<Mutex<Clock>>,
}

#[derive(Debug, Default)]
struct Clock {
    now_ms: u64,
    issued: u64,
    sleepers: Vec<Sleeper>,
}

#[derive(Debug)]
struct Sleeper {
    id: u64,
    deadline_ms: u64,
    waker: Option<Waker>,
}

/// [`VirtualTimer::run`] found the future waiting with nothing to wake it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stalled;

impl fmt::Display for Stalled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the future waits for something no timer will wake")
    }
}

impl std::error::Error for Stalled {}

struct Flag(AtomicBool);

impl Wake for Flag {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn lock(clock: &Mutex<Clock>) -> MutexGuard<'_, Clock> {
    clock.lock().unwrap_or_else(PoisonError::into_inner)
}

impl VirtualTimer {
    /// A clock at 0.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A clock at `now_ms`.
    #[must_use]
    pub fn starting_at(now_ms: u64) -> Self {
        let timer = Self::default();
        lock(&timer.clock).now_ms = now_ms;
        timer
    }

    /// The virtual time.
    #[must_use]
    pub fn now(&self) -> u64 {
        lock(&self.clock).now_ms
    }

    /// Moves the clock forward and wakes the sleeps that are due.
    pub fn advance(&self, ms: u64) {
        let target = self.now().saturating_add(ms);
        self.advance_to(target);
    }

    fn advance_to(&self, target_ms: u64) {
        let wakers: Vec<Waker> = {
            let mut clock = lock(&self.clock);
            clock.now_ms = clock.now_ms.max(target_ms);
            let now = clock.now_ms;
            clock
                .sleepers
                .iter_mut()
                .filter(|sleeper| sleeper.deadline_ms <= now)
                .filter_map(|sleeper| sleeper.waker.take())
                .collect()
        };
        for waker in wakers {
            waker.wake();
        }
    }

    fn next_deadline(&self) -> Option<u64> {
        let clock = lock(&self.clock);
        clock
            .sleepers
            .iter()
            .map(|sleeper| sleeper.deadline_ms)
            .filter(|deadline| *deadline > clock.now_ms)
            .min()
    }

    /// Runs `future` on this thread to completion. Whenever it waits and
    /// nothing woke it, the clock jumps to the next sleep's deadline, so
    /// timeouts and backoff take no real time.
    ///
    /// # Errors
    ///
    /// [`Stalled`] when the future waits and no sleep is pending.
    pub fn run<F: Future>(&self, future: F) -> Result<F::Output, Stalled> {
        let flag = Arc::new(Flag(AtomicBool::new(false)));
        let waker = Waker::from(Arc::clone(&flag));
        let mut cx = Context::from_waker(&waker);
        let mut future = pin!(future);
        loop {
            flag.0.store(false, Ordering::SeqCst);
            if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
                return Ok(output);
            }
            if flag.0.load(Ordering::SeqCst) {
                continue;
            }
            let deadline = self.next_deadline().ok_or(Stalled)?;
            self.advance_to(deadline);
        }
    }
}

impl Timer for VirtualTimer {
    fn now_ms(&self) -> u64 {
        self.now()
    }

    fn sleep(&self, ms: u64) -> Sleep<'_> {
        let id = {
            let mut clock = lock(&self.clock);
            clock.issued += 1;
            let id = clock.issued;
            let deadline_ms = clock.now_ms.saturating_add(ms);
            clock.sleepers.push(Sleeper {
                id,
                deadline_ms,
                waker: None,
            });
            id
        };
        Box::pin(VirtualSleep {
            clock: Arc::clone(&self.clock),
            id,
        })
    }
}

struct VirtualSleep {
    clock: Arc<Mutex<Clock>>,
    id: u64,
}

impl Future for VirtualSleep {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let mut clock = lock(&self.clock);
        let now = clock.now_ms;
        let Some(index) = clock
            .sleepers
            .iter()
            .position(|sleeper| sleeper.id == self.id)
        else {
            return Poll::Ready(());
        };
        if clock.sleepers[index].deadline_ms <= now {
            clock.sleepers.remove(index);
            return Poll::Ready(());
        }
        clock.sleepers[index].waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

impl Drop for VirtualSleep {
    fn drop(&mut self) {
        lock(&self.clock)
            .sleepers
            .retain(|sleeper| sleeper.id != self.id);
    }
}

/// Polls every future until all are done; the outputs keep the input order.
pub async fn join_all<F: Future>(futures: Vec<F>) -> Vec<F::Output> {
    let mut pending: Vec<Pin<Box<F>>> = futures.into_iter().map(Box::pin).collect();
    let mut outputs: Vec<Option<F::Output>> = pending.iter().map(|_| None).collect();
    poll_fn(move |cx| {
        let mut done = true;
        for (future, output) in pending.iter_mut().zip(outputs.iter_mut()) {
            if output.is_none() {
                match future.as_mut().poll(cx) {
                    Poll::Ready(value) => *output = Some(value),
                    Poll::Pending => done = false,
                }
            }
        }
        if done {
            Poll::Ready(outputs.drain(..).flatten().collect())
        } else {
            Poll::Pending
        }
    })
    .await
}

/// Polls two futures until both are done.
pub async fn join2<A: Future, B: Future>(first: A, second: B) -> (A::Output, B::Output) {
    let mut first = Box::pin(first);
    let mut second = Box::pin(second);
    let mut first_out = None;
    let mut second_out = None;
    poll_fn(move |cx| {
        if first_out.is_none()
            && let Poll::Ready(value) = first.as_mut().poll(cx)
        {
            first_out = Some(value);
        }
        if second_out.is_none()
            && let Poll::Ready(value) = second.as_mut().poll(cx)
        {
            second_out = Some(value);
        }
        if first_out.is_some() && second_out.is_some() {
            match (first_out.take(), second_out.take()) {
                (Some(a), Some(b)) => Poll::Ready((a, b)),
                _ => Poll::Pending,
            }
        } else {
            Poll::Pending
        }
    })
    .await
}

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
const MONTH_START: i64 = 1_000 * DAY;
const DAY_START: i64 = MONTH_START + 10 * DAY;
const NOW: i64 = DAY_START + 12 * HOUR;

const fn window(now_ms: i64, day_start_ms: i64, month_start_ms: i64) -> SpendWindow {
    SpendWindow {
        now_ms,
        day_start_ms,
        month_start_ms,
    }
}

const TODAY: SpendWindow = window(NOW, DAY_START, MONTH_START);

struct Contract<'l, L: SpendLedger> {
    ledger: &'l L,
}

#[allow(clippy::too_many_arguments)]
impl<L: SpendLedger> Contract<'_, L> {
    fn reserve(
        &self,
        owner_id: &str,
        estimate: i64,
        daily: i64,
        monthly: i64,
        window: SpendWindow,
        stale_after_ms: u64,
    ) -> Result<String, LedgerError> {
        self.ledger.reserve(&ReserveInput {
            owner_id,
            purpose: "task_parse@v1",
            agent_run_id: None,
            estimate_micro_usd: estimate,
            daily_limit_micro_usd: daily,
            monthly_limit_micro_usd: monthly,
            window,
            stale_after_ms,
        })
    }

    fn ok(
        &self,
        step: &str,
        owner_id: &str,
        estimate: i64,
        daily: i64,
        monthly: i64,
        window: SpendWindow,
        stale: u64,
    ) -> Result<String, String> {
        self.reserve(owner_id, estimate, daily, monthly, window, stale)
            .map_err(|error| format!("{step}: reserve refused: {error:?}"))
    }

    fn settle(
        &self,
        step: &str,
        id: &str,
        actual: i64,
        reason: SettleReason,
        window: SpendWindow,
    ) -> Result<SpendTotals, String> {
        self.ledger
            .settle(&SettleInput {
                id,
                actual_micro_usd: actual,
                input_tokens: 7,
                output_tokens: 3,
                cached_tokens: 1,
                reason,
                window,
            })
            .map_err(|error| format!("{step}: settle failed: {error:?}"))
    }
}

fn expect<T: PartialEq + fmt::Debug>(step: &str, actual: T, expected: T) -> Result<(), String> {
    if actual == expected {
        Ok(())
    } else {
        Err(format!("{step}: got {actual:?}, expected {expected:?}"))
    }
}

const fn totals(day: i64, month: i64) -> SpendTotals {
    SpendTotals {
        day_micro_usd: day,
        month_micro_usd: month,
    }
}

const fn refused(kind: BudgetLimitKind, limit: i64, spent: i64) -> LedgerError {
    LedgerError::Refused(BudgetRefusal {
        kind,
        limit_micro_usd: limit,
        spent_micro_usd: spent,
        reason: BudgetBlockReason::ProjectedLimit,
    })
}

/// Runs the [`SpendLedger`] contract against fresh ledgers from `make`
/// (each made empty, with no rows). Amounts are micro-dollars; the windows are
/// fixed instants.
///
/// # Errors
///
/// The first step the ledger got wrong, with what it returned.
pub fn check_spend_ledger<L: SpendLedger>(make: impl Fn() -> L) -> Result<(), String> {
    const STALE: u64 = HOUR as u64;
    let (daily, monthly) = (1_000, 5_000);

    // Reserve, settle at the actual amount, count open rows at their
    // reservation, allow exactly reaching the limit.
    let ledger = make();
    let c = Contract { ledger: &ledger };
    let first = c.ok("reserve", "o1", 100, daily, monthly, TODAY, STALE)?;
    expect(
        "settle at the actual amount",
        c.settle("settle", &first, 40, SettleReason::Actual, TODAY)?,
        totals(40, 40),
    )?;
    let second = c.ok("open row", "o1", 300, daily, monthly, TODAY, STALE)?;
    expect(
        "an open row counts at its reservation",
        c.reserve("o1", 700, daily, monthly, TODAY, STALE),
        Err(refused(BudgetLimitKind::Daily, daily, 340)),
    )?;
    let third = c.ok(
        "reaching the limit exactly",
        "o1",
        660,
        daily,
        monthly,
        TODAY,
        STALE,
    )?;
    if first == second || second == third || first == third {
        return Err(format!("ids must differ: {first}, {second}, {third}"));
    }
    expect(
        "a settled row never changes",
        c.settle("settle again", &first, 10, SettleReason::Actual, TODAY)?,
        totals(1_000, 1_000),
    )?;
    expect(
        "a negative actual keeps the reservation",
        c.settle(
            "fallback",
            &second,
            -1,
            SettleReason::ReservedFallback,
            TODAY,
        )?,
        totals(1_000, 1_000),
    )?;
    expect(
        "a zero actual frees the reservation",
        c.settle("zero", &third, 0, SettleReason::Actual, TODAY)?,
        totals(340, 340),
    )?;
    let other = c.ok(
        "owners are separate",
        "o2",
        900,
        daily,
        monthly,
        TODAY,
        STALE,
    )?;
    expect(
        "owners are separate",
        c.settle("other owner", &other, 900, SettleReason::Actual, TODAY)?,
        totals(900, 900),
    )?;

    // Days and months.
    let ledger = make();
    let c = Contract { ledger: &ledger };
    let yesterday = window(DAY_START - HOUR, DAY_START - DAY, MONTH_START);
    let last_month = window(
        MONTH_START - HOUR,
        MONTH_START - DAY,
        MONTH_START - 30 * DAY,
    );
    c.ok("last month", "o1", 900, daily, monthly, last_month, STALE)?;
    c.ok("yesterday", "o1", 900, daily, monthly, yesterday, STALE)?;
    c.ok(
        "a new day starts empty",
        "o1",
        900,
        daily,
        monthly,
        TODAY,
        STALE,
    )?;
    expect(
        "the month counts yesterday",
        c.reserve("o1", 300, 5_000, 2_000, TODAY, STALE),
        Err(refused(BudgetLimitKind::Monthly, 2_000, 1_800)),
    )?;
    let fits = c.ok(
        "last month does not count",
        "o1",
        100,
        5_000,
        1_900,
        TODAY,
        STALE,
    )?;
    expect(
        "the totals are the window's",
        c.settle("window totals", &fits, 100, SettleReason::Actual, TODAY)?,
        totals(1_000, 1_900),
    )?;

    // Recovery of abandoned reservations.
    let ledger = make();
    let c = Contract { ledger: &ledger };
    let abandoned = c.ok("abandoned", "o1", 100, daily, monthly, TODAY, 1_000)?;
    let later = window(NOW + 2_000, DAY_START, MONTH_START);
    c.ok(
        "recovering reservation",
        "o1",
        50,
        daily,
        monthly,
        later,
        1_000,
    )?;
    expect(
        "a recovered row keeps its reservation",
        c.settle("late settle", &abandoned, 10, SettleReason::Actual, TODAY)?,
        totals(150, 150),
    )?;
    let ledger = make();
    let c = Contract { ledger: &ledger };
    let young = c.ok("young", "o1", 100, daily, monthly, TODAY, 1_000)?;
    let soon = window(NOW + 500, DAY_START, MONTH_START);
    c.ok("young stays open", "o1", 50, daily, monthly, soon, 1_000)?;
    expect(
        "a young row is not recovered",
        c.settle("settle young", &young, 10, SettleReason::Actual, TODAY)?,
        totals(60, 60),
    )?;
    let ledger = make();
    let c = Contract { ledger: &ledger };
    let abandoned = c.ok(
        "abandoned before a refusal",
        "o1",
        100,
        daily,
        monthly,
        TODAY,
        1_000,
    )?;
    expect(
        "the refused reservation",
        c.reserve("o1", 2_000, daily, monthly, later, 1_000),
        Err(refused(BudgetLimitKind::Daily, daily, 100)),
    )?;
    expect(
        "recovery survives a refusal",
        c.settle("after refusal", &abandoned, 10, SettleReason::Actual, TODAY)?,
        totals(100, 100),
    )?;

    // Invalid limits and estimates.
    let ledger = make();
    let c = Contract { ledger: &ledger };
    for (estimate, day, month) in [
        (1, 0, 5_000),
        (1, 1_000, 0),
        (1, -1, 5_000),
        (-1, 1_000, 5_000),
    ] {
        let reason = match c.reserve("o1", estimate, day, month, TODAY, STALE) {
            Err(LedgerError::Refused(refusal)) => Some(refusal.reason),
            _ => None,
        };
        expect(
            &format!("estimate {estimate}, limits {day}/{month}"),
            reason,
            Some(BudgetBlockReason::InvalidLimit),
        )?;
    }
    Ok(())
}
