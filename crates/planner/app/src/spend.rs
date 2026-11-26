//! The owner's LLM spend ledger (SERVER-SPEC §7.7; the reference's
//! `pg-spend-ledger.ts` and `InMemorySpendLedger`) over the planner's
//! `llm_spend` table.
//!
//! The consent and budget gate (`ohmydate_llm::PolicyLlm`) reserves an upper
//! bound of every attempt's cost before anything leaves the process and
//! settles it afterwards. [`reserve`] and [`settle`] are those two
//! operations, each meant for its own short write transaction (never one
//! held across the network); they keep the contract of
//! `ohmydate_llm::SpendLedger` (`testing::check_spend_ledger` runs against
//! them in this crate's tests). A refused reservation is a result, not an
//! error, so the caller commits the recovery it did (FU-54).
//!
//! The day and the month are the owner's, in the owner's time zone
//! ([`window`], PHASE3-PLAN §2.2; the reference counts UTC days). A run's
//! cost and tokens are the sum of its rows, rewritten whenever one of them
//! changes (FU-76R-1 H1).

use ohmydate_domain::{
    CalendarDate, DomainError, Id, Instant, MicroUsd, Version, code_point_len, ensure_no_nul,
};
use ohmydate_store::spend::{self, SpendRow, SpendState};
use ohmydate_store::{StoreError, agents};

pub use ohmydate_store::spend::SettleReason;

use crate::local::OwnerZone;
use crate::{AppError, Unit};

/// Longest purpose a reservation names (`<prompt>@<version>`).
pub const MAX_SPEND_PURPOSE_LENGTH: usize = 200;

/// An instant and the starts of the owner's day and month that contain it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetWindow {
    /// The reservation's instant: rows are created (and settled) at it.
    pub now: Instant,
    /// The first instant of the owner's day.
    pub day_start: Instant,
    /// The first instant of the owner's month.
    pub month_start: Instant,
}

/// The owner's day and month around `now` in `zone`: each starts at its
/// first instant (local midnight, or the end of a clock change that skips
/// midnight). A start before 1970 is the epoch, before any stored row.
/// `None` only for an instant whose local day the calendar cannot hold.
#[must_use]
pub fn window_at(zone: &OwnerZone, now: Instant) -> Option<BudgetWindow> {
    let epoch = Instant::from_epoch_ms(0)?;
    let today = zone.date_of(now)?;
    let first = CalendarDate::new(today.year(), today.month(), 1)?;
    Some(BudgetWindow {
        now,
        day_start: zone.start_of(today).unwrap_or(epoch),
        month_start: zone.start_of(first).unwrap_or(epoch),
    })
}

/// The owner's day and month now, in the owner's time zone.
///
/// # Errors
///
/// A store failure or a stored zone the database lacks (corrupt
/// `owner.time_zone`).
pub fn window(unit: &Unit<'_>) -> Result<BudgetWindow, AppError> {
    let zone = OwnerZone::of_owner(unit)?;
    window_at(&zone, unit.clock.now()).ok_or_else(|| {
        StoreError::Corrupt {
            table: "owner",
            column: "time_zone",
        }
        .into()
    })
}

/// The window a limit belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LimitWindow {
    Daily,
    Monthly,
}

/// Why a reservation was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RefusalReason {
    /// A limit that is not positive, or an estimate that is negative or more
    /// than the ledger can hold.
    InvalidLimit,
    /// What the window holds plus the estimate passes its limit.
    ProjectedLimit,
}

/// A refused reservation (the reference's `BudgetExceeded`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpendRefusal {
    pub window: LimitWindow,
    pub limit_micro_usd: i64,
    /// What the window already holds.
    pub spent_micro_usd: i64,
    pub reason: RefusalReason,
}

/// A reservation to make.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReserveRequest<'a> {
    /// `<prompt>@<version>`: 1 to 200 characters, no NUL.
    pub purpose: &'a str,
    /// The run the attempt belongs to (it must exist).
    pub agent_run_id: Option<&'a Id>,
    /// The upper bound of the attempt's cost.
    pub estimate_micro_usd: i64,
    pub daily_limit_micro_usd: i64,
    pub monthly_limit_micro_usd: i64,
    /// The reservation's instant and the owner's day and month ([`window`]).
    pub window: BudgetWindow,
    /// Open rows created more than this long before `window.now` are
    /// recovered first (those this run's device may clean up, [`reserve`]).
    pub stale_after_ms: u64,
}

/// What a reservation came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reservation {
    /// Held: settle this row.
    Reserved(Id),
    /// Not held; recovery still happened and must be committed.
    Refused(SpendRefusal),
}

/// The owner's spend in a window: settled rows at their amount, open rows at
/// their reservation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SpendTotals {
    pub day_micro_usd: i64,
    pub month_micro_usd: i64,
}

/// The owner's spend in `window`'s day and month.
///
/// # Errors
///
/// Storage failures.
pub fn totals(unit: &Unit<'_>, window: &BudgetWindow) -> Result<SpendTotals, AppError> {
    let (day, month) = spend::totals(unit.connection, window.day_start, window.month_start)?;
    Ok(SpendTotals {
        day_micro_usd: day,
        month_micro_usd: month,
    })
}

/// The tokens (input and output) of `provider`'s calls in `window`'s day and
/// month: `(day, month)`.
///
/// # Errors
///
/// Storage failures.
pub fn provider_tokens(
    unit: &Unit<'_>,
    window: &BudgetWindow,
    provider: &str,
) -> Result<(i64, i64), AppError> {
    Ok(spend::provider_tokens(
        unit.connection,
        provider,
        window.day_start,
        window.month_start,
    )?)
}

/// Rewrites a run's cost and tokens from its rows; a run no row names keeps
/// what it has (FU-76R-1 H1).
pub(crate) fn sync_run(unit: &Unit<'_>, run_id: &Id) -> Result<(), AppError> {
    if let Some((cost, tokens_in, tokens_out)) = spend::run_usage(unit.connection, run_id)? {
        let cost =
            MicroUsd::from_micros(cost.clamp(0, MicroUsd::MAX.micros())).unwrap_or(MicroUsd::MAX);
        agents::set_run_usage(
            unit.connection,
            run_id,
            cost,
            u32::try_from(tokens_in).unwrap_or(u32::MAX),
            u32::try_from(tokens_out).unwrap_or(u32::MAX),
            unit.clock.now(),
        )?;
    }
    Ok(())
}

/// Settles open rows created before `cutoff` (every open row when it is
/// `None`) that `device` may clean up at their reservation and rewrites
/// their runs' cost: `device`'s own rows and those no device claims, never
/// another device's ([`spend::recover`]). Returns how many rows changed.
pub(crate) fn recover(
    unit: &Unit<'_>,
    cutoff: Option<Instant>,
    device: Option<&str>,
    settled_at: Instant,
) -> Result<usize, AppError> {
    let (recovered, runs) = spend::recover(
        unit.connection,
        cutoff,
        device,
        settled_at,
        unit.clock.now(),
    )?;
    for run in &runs {
        sync_run(unit, run)?;
    }
    Ok(recovered)
}

const fn refusal(
    window: LimitWindow,
    limit_micro_usd: i64,
    spent_micro_usd: i64,
    reason: RefusalReason,
) -> Reservation {
    Reservation::Refused(SpendRefusal {
        window,
        limit_micro_usd,
        spent_micro_usd,
        reason,
    })
}

/// Reserves an attempt's upper bound against the owner's day and month.
///
/// In order: a limit that is not positive, or an estimate that is negative
/// or above what the ledger holds, is refused (`invalid_limit`, daily).
/// Then open rows older than `stale_after_ms` are recovered at their
/// reservation: the reserving run's device's own rows and those no device
/// claims (none of another device's, which that device recovers); then the
/// day, then the month refuses when what it holds plus
/// the estimate passes its limit (`projected_limit`). Reaching a limit
/// exactly is allowed. Otherwise an open row created at `window.now` is
/// written and its id returned.
///
/// # Errors
///
/// 422 `/purpose` for an empty, too long or NUL-holding purpose; storage
/// failures (an unknown run breaks its key). A refusal is not an error.
pub fn reserve(unit: &Unit<'_>, request: &ReserveRequest<'_>) -> Result<Reservation, AppError> {
    let ReserveRequest {
        purpose,
        estimate_micro_usd: estimate,
        daily_limit_micro_usd: daily,
        monthly_limit_micro_usd: monthly,
        window,
        ..
    } = *request;
    let length = code_point_len(purpose);
    if length == 0 || length > MAX_SPEND_PURPOSE_LENGTH {
        return Err(DomainError::invalid(
            "/purpose",
            &format!("purpose must be 1 to {MAX_SPEND_PURPOSE_LENGTH} characters"),
        )
        .into());
    }
    ensure_no_nul("/purpose", purpose)?;
    let reserved = MicroUsd::from_micros(estimate);
    let Some(reserved) = reserved.filter(|_| daily > 0 && monthly > 0) else {
        return Ok(refusal(
            LimitWindow::Daily,
            daily,
            0,
            RefusalReason::InvalidLimit,
        ));
    };

    let stale_after = i64::try_from(request.stale_after_ms).unwrap_or(i64::MAX);
    if let Some(cutoff) = Instant::from_epoch_ms(window.now.epoch_ms().saturating_sub(stale_after))
    {
        // The reserving run's device recovers its own stale rows; another
        // device's open row waits for that device (its clock is not ours,
        // and an open row already counts at its reservation).
        let device = match request.agent_run_id {
            Some(run) => agents::get_run(unit.connection, run)?.and_then(|run| run.device_id),
            None => None,
        };
        recover(unit, Some(cutoff), device.as_deref(), window.now)?;
    }
    let spent = totals(unit, &window)?;
    if spent.day_micro_usd.saturating_add(estimate) > daily {
        return Ok(refusal(
            LimitWindow::Daily,
            daily,
            spent.day_micro_usd,
            RefusalReason::ProjectedLimit,
        ));
    }
    if spent.month_micro_usd.saturating_add(estimate) > monthly {
        return Ok(refusal(
            LimitWindow::Monthly,
            monthly,
            spent.month_micro_usd,
            RefusalReason::ProjectedLimit,
        ));
    }
    let row = SpendRow {
        id: unit.ids.next_id(),
        agent_run_id: request.agent_run_id.cloned(),
        purpose: purpose.to_owned(),
        state: SpendState::Reserved,
        reserved,
        actual: None,
        input_tokens: 0,
        output_tokens: 0,
        cached_tokens: 0,
        created_at: window.now,
        settled_at: None,
        settle_reason: None,
        version: Version::INITIAL,
        updated_at: unit.clock.now(),
    };
    spend::insert(unit.connection, &row)?;
    Ok(Reservation::Reserved(row.id))
}

/// A settlement to write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settlement<'a> {
    /// The reservation's row.
    pub id: &'a Id,
    /// The amount to keep; a negative one keeps the reservation.
    pub actual_micro_usd: i64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// At most `input_tokens`.
    pub cached_tokens: u64,
    pub reason: SettleReason,
    /// The reservation's window: `now` is the settlement time the row
    /// records (the reservation's, as the reference does) and the totals are
    /// counted in its day and month.
    pub window: BudgetWindow,
}

/// Settles an open row and returns the owner's totals in the settlement's
/// window. A settled row never changes again; an unknown row gives zero
/// totals (as the reference). The row's run gets its cost from the ledger.
///
/// # Errors
///
/// 422 `/actualMicroUsd` for an amount above what the ledger holds; storage
/// failures (more cached tokens than input tokens breaks the schema). The
/// row then stays open until it is recovered.
pub fn settle(unit: &Unit<'_>, settlement: &Settlement<'_>) -> Result<SpendTotals, AppError> {
    let Some(row) = spend::get(unit.connection, settlement.id)? else {
        return Ok(SpendTotals::default());
    };
    if row.state == SpendState::Reserved {
        let actual = if settlement.actual_micro_usd < 0 {
            row.reserved
        } else {
            MicroUsd::from_micros(settlement.actual_micro_usd).ok_or_else(|| {
                DomainError::invalid(
                    "/actualMicroUsd",
                    "the amount is more than the ledger holds",
                )
            })?
        };
        spend::settle(
            unit.connection,
            &row.id,
            &spend::Settlement {
                actual,
                input_tokens: settlement.input_tokens,
                output_tokens: settlement.output_tokens,
                cached_tokens: settlement.cached_tokens,
                reason: settlement.reason,
                settled_at: settlement.window.now,
                now: unit.clock.now(),
            },
        )?;
    }
    if let Some(run) = &row.agent_run_id {
        sync_run(unit, run)?;
    }
    totals(unit, &settlement.window)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use ohmydate_llm::testing::check_spend_ledger;
    use ohmydate_llm::{
        BudgetBlockReason, BudgetLimitKind, BudgetRefusal, LedgerError, ReserveInput, SettleInput,
        SpendLedger, SpendWindow,
    };
    use ohmydate_store::agents::{AgentRunStatus, RunCompletion};

    use super::*;
    use crate::ai_runs::{self, RunStart};
    use crate::testing::TestApp;

    fn run<T>(
        test: &TestApp,
        work: impl FnOnce(&Unit<'_>) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        test.app.store().write(|transaction| {
            work(&Unit {
                connection: transaction,
                clock: test.clock.as_ref(),
                ids: test.ids(),
            })
        })
    }

    fn at(text: &str) -> Instant {
        Instant::parse_rfc3339(text).unwrap()
    }

    fn ms(epoch_ms: i64) -> Instant {
        Instant::from_epoch_ms(epoch_ms).unwrap()
    }

    fn zone(name: &str) -> OwnerZone {
        OwnerZone::named(name).unwrap()
    }

    fn rows(test: &TestApp) -> Vec<SpendRow> {
        test.app.store().read(spend::list).unwrap()
    }

    fn request(
        estimate: i64,
        daily: i64,
        monthly: i64,
        window: BudgetWindow,
    ) -> ReserveRequest<'static> {
        ReserveRequest {
            purpose: "decomposition@v3",
            agent_run_id: None,
            estimate_micro_usd: estimate,
            daily_limit_micro_usd: daily,
            monthly_limit_micro_usd: monthly,
            window,
            stale_after_ms: 780_000,
        }
    }

    fn reserved(test: &TestApp, request: &ReserveRequest<'_>) -> Id {
        match run(test, |unit| reserve(unit, request)).unwrap() {
            Reservation::Reserved(id) => id,
            Reservation::Refused(refusal) => panic!("refused: {refusal:?}"),
        }
    }

    fn settled(test: &TestApp, id: &Id, actual: i64, window: BudgetWindow) -> SpendTotals {
        run(test, |unit| {
            settle(
                unit,
                &Settlement {
                    id,
                    actual_micro_usd: actual,
                    input_tokens: 1_000,
                    output_tokens: 200,
                    cached_tokens: 100,
                    reason: SettleReason::Actual,
                    window,
                },
            )
        })
        .unwrap()
    }

    fn start_run(test: &TestApp) -> Id {
        start_run_on(test, crate::App::DEVICE)
    }

    /// A pending run of `device`.
    fn start_run_on(test: &TestApp, device: &str) -> Id {
        run(test, |unit| {
            ai_runs::start(
                unit,
                &RunStart {
                    purpose: "decomposition".into(),
                    prompt_id_version: "decomposition@v3".into(),
                    provider: "api.deepseek.com".into(),
                    redaction_report: std::collections::BTreeMap::new(),
                    device: device.into(),
                    intake_session_id: None,
                },
            )
        })
        .unwrap()
        .id
    }

    fn run_cost(test: &TestApp, id: &Id) -> (i64, u32, u32, AgentRunStatus) {
        let run = test
            .app
            .store()
            .read(|c| agents::get_run(c, id))
            .unwrap()
            .unwrap();
        (run.cost.micros(), run.tokens_in, run.tokens_out, run.status)
    }

    // ---- the contract of ohmydate_llm::SpendLedger --------------------------

    /// The ledger behind `SpendLedger`, one data file per owner (a file
    /// has one owner). Ids carry their owner's index so a settlement finds
    /// its file. Each call is its own write transaction, as the app's adapter
    /// runs them.
    #[derive(Default)]
    struct FileLedger {
        owners: Mutex<Vec<(String, TestApp)>>,
    }

    fn budget_window(window: SpendWindow) -> BudgetWindow {
        BudgetWindow {
            now: ms(window.now_ms),
            day_start: ms(window.day_start_ms),
            month_start: ms(window.month_start_ms),
        }
    }

    impl SpendLedger for FileLedger {
        fn reserve(&self, input: &ReserveInput<'_>) -> Result<String, LedgerError> {
            let mut owners = self.owners.lock().unwrap();
            let index = match owners.iter().position(|(owner, _)| owner == input.owner_id) {
                Some(index) => index,
                None => {
                    owners.push((input.owner_id.to_owned(), TestApp::new()));
                    owners.len() - 1
                }
            };
            let outcome = run(&owners[index].1, |unit| {
                reserve(
                    unit,
                    &ReserveRequest {
                        purpose: input.purpose,
                        agent_run_id: None,
                        estimate_micro_usd: input.estimate_micro_usd,
                        daily_limit_micro_usd: input.daily_limit_micro_usd,
                        monthly_limit_micro_usd: input.monthly_limit_micro_usd,
                        window: budget_window(input.window),
                        stale_after_ms: input.stale_after_ms,
                    },
                )
            });
            match outcome {
                Ok(Reservation::Reserved(id)) => Ok(format!("{index}:{id}")),
                Ok(Reservation::Refused(refusal)) => Err(LedgerError::Refused(BudgetRefusal {
                    kind: match refusal.window {
                        LimitWindow::Daily => BudgetLimitKind::Daily,
                        LimitWindow::Monthly => BudgetLimitKind::Monthly,
                    },
                    limit_micro_usd: refusal.limit_micro_usd,
                    spent_micro_usd: refusal.spent_micro_usd,
                    reason: match refusal.reason {
                        RefusalReason::InvalidLimit => BudgetBlockReason::InvalidLimit,
                        RefusalReason::ProjectedLimit => BudgetBlockReason::ProjectedLimit,
                    },
                })),
                Err(_) => Err(LedgerError::Unavailable),
            }
        }

        fn settle(
            &self,
            input: &SettleInput<'_>,
        ) -> Result<ohmydate_llm::SpendTotals, LedgerError> {
            let owners = self.owners.lock().unwrap();
            let found = input.id.split_once(':').and_then(|(index, id)| {
                Some((owners.get(index.parse::<usize>().ok()?)?, Id::parse(id)?))
            });
            let Some(((_, test), id)) = found else {
                return Ok(ohmydate_llm::SpendTotals::default());
            };
            let totals = run(test, |unit| {
                settle(
                    unit,
                    &Settlement {
                        id: &id,
                        actual_micro_usd: input.actual_micro_usd,
                        input_tokens: input.input_tokens,
                        output_tokens: input.output_tokens,
                        cached_tokens: input.cached_tokens,
                        reason: match input.reason {
                            ohmydate_llm::SettleReason::Actual => SettleReason::Actual,
                            ohmydate_llm::SettleReason::ReservedFallback => {
                                SettleReason::ReservedFallback
                            }
                            ohmydate_llm::SettleReason::Recovered => SettleReason::Recovered,
                        },
                        window: budget_window(input.window),
                    },
                )
            })
            .map_err(|_| LedgerError::Unavailable)?;
            Ok(ohmydate_llm::SpendTotals {
                day_micro_usd: totals.day_micro_usd,
                month_micro_usd: totals.month_micro_usd,
            })
        }
    }

    #[test]
    fn the_ledger_keeps_the_spend_ledger_contract() {
        check_spend_ledger(FileLedger::default).unwrap();
    }

    // ---- windows ---------------------------------------------------------------

    #[test]
    fn the_day_and_the_month_are_the_owners() {
        // Seoul: December starts at 2026-11-30T15:00Z; a millisecond before is
        // still the last day of November.
        let seoul = zone("Asia/Seoul");
        assert_eq!(
            window_at(&seoul, at("2026-11-30T15:00:00Z")),
            Some(BudgetWindow {
                now: at("2026-11-30T15:00:00Z"),
                day_start: at("2026-11-30T15:00:00Z"),
                month_start: at("2026-11-30T15:00:00Z"),
            })
        );
        assert_eq!(
            window_at(&seoul, at("2026-11-30T14:59:59.999Z")),
            Some(BudgetWindow {
                now: at("2026-11-30T14:59:59.999Z"),
                day_start: at("2026-11-29T15:00:00Z"),
                month_start: at("2026-10-31T15:00:00Z"),
            })
        );
        // UTC is the reference's window; the owner's differs on the same instant.
        assert_eq!(
            window_at(&zone("UTC"), at("2026-11-30T15:00:00Z"))
                .map(|w| (w.day_start, w.month_start)),
            Some((at("2026-11-30T00:00:00Z"), at("2026-11-01T00:00:00Z")))
        );
        // New York, 2026-03-08 has 23 hours: the day starts in EST, the next
        // one in EDT; March starts in EST.
        let new_york = zone("America/New_York");
        let late = window_at(&new_york, at("2026-03-09T03:59:59.999Z")).unwrap();
        assert_eq!(
            (late.day_start, late.month_start),
            (at("2026-03-08T05:00:00Z"), at("2026-03-01T05:00:00Z"))
        );
        let next = window_at(&new_york, at("2026-03-09T04:00:00Z")).unwrap();
        assert_eq!(next.day_start, at("2026-03-09T04:00:00Z"));
        // November 1 is 25 hours long; the month starts at its first instant.
        let fall = window_at(&new_york, at("2026-11-02T04:59:59.999Z")).unwrap();
        assert_eq!(
            (fall.day_start, fall.month_start),
            (at("2026-11-01T04:00:00Z"), at("2026-11-01T04:00:00Z"))
        );
        // Santiago skips midnight on 2026-09-06: that day starts at 01:00.
        let santiago = zone("America/Santiago");
        let skipped = window_at(&santiago, at("2026-09-06T12:00:00Z")).unwrap();
        assert_eq!(
            (skipped.day_start, skipped.month_start),
            (at("2026-09-06T04:00:00Z"), at("2026-09-01T04:00:00Z"))
        );
        // A day that starts before 1970 starts at the epoch.
        let early = window_at(&new_york, ms(3_600_000)).unwrap();
        assert_eq!((early.day_start, early.month_start), (ms(0), ms(0)));
    }

    #[test]
    fn the_window_now_is_the_owners_and_follows_a_new_time_zone() {
        let test = TestApp::new();
        // 2026-11-13T12:00Z is 21:00 in Seoul.
        let seoul = test.app.read(window).unwrap();
        assert_eq!(
            (seoul.now, seoul.day_start, seoul.month_start),
            (
                at("2026-11-13T12:00:00Z"),
                at("2026-11-12T15:00:00Z"),
                at("2026-10-31T15:00:00Z")
            )
        );
        run(&test, |unit| {
            let owner = crate::settings::owner(unit)?;
            crate::settings::update(
                unit,
                &crate::settings::SettingsPatch {
                    time_zone: Some("America/Los_Angeles".into()),
                    ..crate::settings::SettingsPatch::default()
                },
                owner.version,
            )
        })
        .unwrap();
        let pacific = test.app.read(window).unwrap();
        assert_eq!(
            (pacific.day_start, pacific.month_start),
            (at("2026-11-13T08:00:00Z"), at("2026-11-01T07:00:00Z"))
        );
    }

    #[test]
    fn totals_count_the_owners_day_and_month_not_the_utc_ones() {
        let test = TestApp::new();
        let seoul = zone("Asia/Seoul");
        let window_of = |text: &str| window_at(&seoul, at(text)).unwrap();
        // 23:30 on November 30 in Seoul, and 00:30 on December 1.
        let late = window_of("2026-11-30T14:30:00Z");
        let early = window_of("2026-11-30T15:30:00Z");
        reserved(&test, &request(100, 1_000, 5_000, late));
        assert_eq!(
            test.app.read(|unit| totals(unit, &late)).unwrap(),
            SpendTotals {
                day_micro_usd: 100,
                month_micro_usd: 100
            }
        );
        reserved(&test, &request(300, 1_000, 5_000, early));
        // A new day and a new month in Seoul, while it is still November 30 in
        // UTC.
        assert_eq!(
            test.app.read(|unit| totals(unit, &early)).unwrap(),
            SpendTotals {
                day_micro_usd: 300,
                month_micro_usd: 300
            }
        );
        let utc = window_at(&zone("UTC"), at("2026-11-30T15:30:00Z")).unwrap();
        assert_eq!(
            test.app.read(|unit| totals(unit, &utc)).unwrap(),
            SpendTotals {
                day_micro_usd: 400,
                month_micro_usd: 400
            }
        );
        // The day's limit counts the owner's day: 300 + 700 fits Seoul's
        // December 1, where UTC's November 30 would hold 400.
        assert!(matches!(
            run(&test, |unit| reserve(
                unit,
                &request(700, 1_000, 5_000, early)
            ))
            .unwrap(),
            Reservation::Reserved(_)
        ));
        assert_eq!(
            run(&test, |unit| reserve(unit, &request(1, 1_000, 5_000, utc))).unwrap(),
            Reservation::Refused(SpendRefusal {
                window: LimitWindow::Daily,
                limit_micro_usd: 1_000,
                spent_micro_usd: 1_100,
                reason: RefusalReason::ProjectedLimit,
            })
        );
    }

    // ---- limits, recovery and the run's cost -----------------------------------

    #[test]
    fn a_limit_that_is_not_positive_is_refused_before_anything_changes() {
        let test = TestApp::new();
        let seoul = zone("Asia/Seoul");
        let then = window_at(&seoul, at("2026-11-13T10:00:00Z")).unwrap();
        let stale = reserved(&test, &request(500, 1_000, 5_000, then));
        let now = window_at(&seoul, at("2026-11-13T11:00:00Z")).unwrap();
        for (estimate, daily, monthly) in [
            (1, 0, 5_000),
            (1, 1_000, 0),
            (1, -1, 5_000),
            (-1, 1_000, 5_000),
        ] {
            let refused = run(&test, |unit| {
                reserve(unit, &request(estimate, daily, monthly, now))
            })
            .unwrap();
            assert_eq!(
                refused,
                Reservation::Refused(SpendRefusal {
                    window: LimitWindow::Daily,
                    limit_micro_usd: daily,
                    spent_micro_usd: 0,
                    reason: RefusalReason::InvalidLimit,
                }),
                "{estimate} {daily} {monthly}"
            );
        }
        // An estimate the ledger cannot hold is refused the same way.
        let huge = run(&test, |unit| {
            reserve(
                unit,
                &request(MicroUsd::MAX.micros() + 1, i64::MAX, i64::MAX, now),
            )
        })
        .unwrap();
        assert!(matches!(
            huge,
            Reservation::Refused(SpendRefusal {
                reason: RefusalReason::InvalidLimit,
                ..
            })
        ));
        // Nothing was written or recovered.
        let [only] = <[_; 1]>::try_from(rows(&test)).unwrap();
        assert_eq!((only.id, only.state), (stale, SpendState::Reserved));
    }

    #[test]
    fn reaching_a_limit_exactly_is_allowed_and_one_more_is_refused() {
        let test = TestApp::new();
        let now = window_at(&zone("Asia/Seoul"), at("2026-11-13T11:00:00Z")).unwrap();
        reserved(&test, &request(600, 1_000, 5_000, now));
        reserved(&test, &request(400, 1_000, 5_000, now));
        assert_eq!(
            run(&test, |unit| reserve(unit, &request(1, 1_000, 5_000, now))).unwrap(),
            Reservation::Refused(SpendRefusal {
                window: LimitWindow::Daily,
                limit_micro_usd: 1_000,
                spent_micro_usd: 1_000,
                reason: RefusalReason::ProjectedLimit,
            })
        );
        assert_eq!(
            run(&test, |unit| reserve(unit, &request(1, 5_000, 1_000, now))).unwrap(),
            Reservation::Refused(SpendRefusal {
                window: LimitWindow::Monthly,
                limit_micro_usd: 1_000,
                spent_micro_usd: 1_000,
                reason: RefusalReason::ProjectedLimit,
            })
        );
        assert_eq!(rows(&test).len(), 2);
    }

    #[test]
    fn recovery_is_kept_when_the_new_reservation_is_refused() {
        // FU-54 (`intake-long-ai-calls.test.ts`): a stale reservation of
        // $0.9999 is recovered by a reservation the $1 limit refuses.
        let test = TestApp::new();
        let seoul = zone("Asia/Seoul");
        let created = window_at(&seoul, at("2026-11-12T09:56:40Z")).unwrap();
        let stale = reserved(&test, &request(999_900, 1_000_000, 1_000_000, created));
        let now = window_at(&seoul, at("2026-11-12T10:00:00Z")).unwrap();
        let refused = run(&test, |unit| {
            reserve(
                unit,
                &ReserveRequest {
                    stale_after_ms: 150_000,
                    ..request(10_000, 1_000_000, 1_000_000, now)
                },
            )
        })
        .unwrap();
        assert_eq!(
            refused,
            Reservation::Refused(SpendRefusal {
                window: LimitWindow::Daily,
                limit_micro_usd: 1_000_000,
                spent_micro_usd: 999_900,
                reason: RefusalReason::ProjectedLimit,
            })
        );
        let [row] = <[_; 1]>::try_from(rows(&test)).unwrap();
        assert_eq!(row.id, stale);
        assert_eq!(row.state, SpendState::Settled);
        assert_eq!(row.settle_reason, Some(SettleReason::Recovered));
        assert_eq!(row.actual.map(MicroUsd::micros), Some(999_900));
        assert_eq!(row.settled_at, Some(now.now));
        // A young open row is not recovered.
        let young = reserved(&test, &request(5, 2_000_000, 2_000_000, now));
        reserved(&test, &request(5, 2_000_000, 2_000_000, now));
        let row = test
            .app
            .store()
            .read(|c| spend::get(c, &young))
            .unwrap()
            .unwrap();
        assert_eq!(row.state, SpendState::Reserved);
    }

    #[test]
    fn a_reservation_recovers_only_its_own_devices_stale_rows() {
        // Another device's open row waits for that device: its clock is not
        // this one's, and open, it already counts at its reservation.
        let test = TestApp::new();
        let seoul = zone("Asia/Seoul");
        let created = window_at(&seoul, at("2026-11-12T09:00:00Z")).unwrap();
        let mine = start_run(&test);
        let theirs = start_run_on(&test, "0193a8f2-6c1e-7b41-9a2e-0000000000ff");
        let my_row = reserved(
            &test,
            &ReserveRequest {
                agent_run_id: Some(&mine),
                ..request(100, 1_000_000, 1_000_000, created)
            },
        );
        let their_row = reserved(
            &test,
            &ReserveRequest {
                agent_run_id: Some(&theirs),
                ..request(200, 1_000_000, 1_000_000, created)
            },
        );
        let runless = reserved(&test, &request(400, 1_000_000, 1_000_000, created));
        let state = |id: &Id| {
            test.app
                .store()
                .read(|c| spend::get(c, id))
                .unwrap()
                .unwrap()
                .state
        };
        let now = window_at(&seoul, at("2026-11-12T10:00:00Z")).unwrap();

        // A reservation of no run is no device's: only the rows no device
        // claims are its to recover.
        reserved(&test, &request(1, 1_000_000, 1_000_000, now));
        assert_eq!(
            [state(&my_row), state(&their_row), state(&runless)],
            [
                SpendState::Reserved,
                SpendState::Reserved,
                SpendState::Settled
            ]
        );
        // This device's next attempt recovers its own stale row.
        let next = start_run(&test);
        reserved(
            &test,
            &ReserveRequest {
                agent_run_id: Some(&next),
                ..request(1, 1_000_000, 1_000_000, now)
            },
        );
        assert_eq!(
            [state(&my_row), state(&their_row)],
            [SpendState::Settled, SpendState::Reserved]
        );
        assert_eq!(run_cost(&test, &mine).0, 100);
        // Open, the other device's row still counts.
        let spent = run(&test, |unit| totals(unit, &now)).unwrap();
        assert_eq!(spent.day_micro_usd, 100 + 200 + 400 + 1 + 1);
        // That device's own attempt recovers it.
        let later = start_run_on(&test, "0193a8f2-6c1e-7b41-9a2e-0000000000ff");
        reserved(
            &test,
            &ReserveRequest {
                agent_run_id: Some(&later),
                ..request(1, 1_000_000, 1_000_000, now)
            },
        );
        assert_eq!(state(&their_row), SpendState::Settled);
    }

    #[test]
    fn recovery_rewrites_the_run_cost_from_the_ledger() {
        // FU-76R-1 H1: a crash left the run cancelled at cost 0 and its
        // reservation open; recovery makes the run cost the reservation.
        let test = TestApp::new();
        let run_id = start_run(&test);
        run(&test, |unit| {
            ai_runs::complete(
                unit,
                &run_id,
                &RunCompletion {
                    model: "unknown".into(),
                    provider: "api.deepseek.com".into(),
                    tokens_in: 0,
                    tokens_out: 0,
                    cost: MicroUsd::from_micros(0).unwrap(),
                    latency_ms: 0,
                    status: AgentRunStatus::Cancelled,
                },
            )
        })
        .unwrap();
        let seoul = zone("Asia/Seoul");
        let created = window_at(&seoul, at("2026-11-12T09:45:00Z")).unwrap();
        reserved(
            &test,
            &ReserveRequest {
                agent_run_id: Some(&run_id),
                ..request(4_321, 5_000_000, 50_000_000, created)
            },
        );
        assert_eq!(
            run_cost(&test, &run_id).0,
            0,
            "an open reservation is not synced yet"
        );
        // The device's next attempt recovers it (a reservation names its
        // run, and a run its device).
        let now = window_at(&seoul, at("2026-11-12T10:00:00Z")).unwrap();
        let next = start_run(&test);
        reserved(
            &test,
            &ReserveRequest {
                agent_run_id: Some(&next),
                ..request(1_000, 5_000_000, 50_000_000, now)
            },
        );
        assert_eq!(
            run_cost(&test, &run_id),
            (4_321, 0, 0, AgentRunStatus::Cancelled)
        );
    }

    #[test]
    fn settling_keeps_the_amount_once_and_the_run_costs_its_rows() {
        let test = TestApp::new();
        let run_id = start_run(&test);
        let now = window_at(&zone("Asia/Seoul"), at("2026-11-13T11:00:00Z")).unwrap();
        let linked = |estimate| ReserveRequest {
            agent_run_id: Some(&run_id),
            ..request(estimate, 1_000_000, 5_000_000, now)
        };
        let first = reserved(&test, &linked(900));
        let second = reserved(&test, &linked(700));
        assert_eq!(
            settled(&test, &first, 250, now),
            SpendTotals {
                day_micro_usd: 950,
                month_micro_usd: 950
            }
        );
        // The run costs its rows: the settled one at its amount, the open one
        // at its reservation.
        assert_eq!(
            run_cost(&test, &run_id),
            (950, 1_000, 200, AgentRunStatus::Pending)
        );
        // A negative amount keeps the reservation; a settled row never changes.
        assert_eq!(settled(&test, &second, -1, now).day_micro_usd, 950);
        assert_eq!(settled(&test, &first, 5, now).day_micro_usd, 950);
        let row = test
            .app
            .store()
            .read(|c| spend::get(c, &first))
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                row.actual.map(MicroUsd::micros),
                row.input_tokens,
                row.cached_tokens
            ),
            (Some(250), 1_000, 100)
        );
        assert_eq!(row.settled_at, Some(now.now));
        assert_eq!(
            run_cost(&test, &run_id),
            (950, 2_000, 400, AgentRunStatus::Pending)
        );
        // An unknown row settles nothing and counts nothing.
        let unknown = test.ids().next_id();
        assert_eq!(settled(&test, &unknown, 1, now), SpendTotals::default());
        // An amount the ledger cannot hold is refused; the row stays open.
        let third = reserved(&test, &linked(10));
        let error = run(&test, |unit| {
            settle(
                unit,
                &Settlement {
                    id: &third,
                    actual_micro_usd: MicroUsd::MAX.micros() + 1,
                    input_tokens: 0,
                    output_tokens: 0,
                    cached_tokens: 0,
                    reason: SettleReason::Actual,
                    window: now,
                },
            )
        })
        .unwrap_err();
        assert!(matches!(
            error,
            AppError::Domain(DomainError::ValidationFailed(_))
        ));
        let row = test
            .app
            .store()
            .read(|c| spend::get(c, &third))
            .unwrap()
            .unwrap();
        assert_eq!(row.state, SpendState::Reserved);
    }

    #[test]
    fn a_purpose_is_short_text_and_a_run_must_exist() {
        let test = TestApp::new();
        let now = test.app.read(window).unwrap();
        for purpose in ["", "a\0b", &"x".repeat(201)] {
            let error = run(&test, |unit| {
                reserve(
                    unit,
                    &ReserveRequest {
                        purpose,
                        ..request(1, 10, 10, now)
                    },
                )
            })
            .unwrap_err();
            assert!(
                matches!(&error, AppError::Domain(DomainError::ValidationFailed(issues)) if issues[0].path == "/purpose"),
                "{error:?}"
            );
        }
        let ghost = test.ids().next_id();
        let error = run(&test, |unit| {
            reserve(
                unit,
                &ReserveRequest {
                    agent_run_id: Some(&ghost),
                    ..request(1, 10, 10, now)
                },
            )
        })
        .unwrap_err();
        assert!(matches!(error, AppError::Store(_)), "{error:?}");
        assert!(rows(&test).is_empty());
    }
}
