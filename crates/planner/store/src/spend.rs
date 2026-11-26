//! The owner's LLM spend ledger (`llm_spend`, SERVER-SPEC §7.7; the
//! reference's `pg-spend-ledger.ts`).
//!
//! Every provider attempt reserves an upper bound of its cost before anything
//! leaves the process and settles afterwards; a reservation is never
//! released. These are the ledger's rows and queries. The rules (limits,
//! windows, recovery, the run's cost) are `ohmydate_app::spend`'s, which runs
//! them in one write transaction: the file has one owner and one process, so
//! the transaction is the reference's per-owner advisory lock.

use ohmydate_domain::{Id, Instant, MicroUsd, Version};
use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::{StoreError, row};

const TABLE: &str = "llm_spend";

const COLUMNS: &str = "id, agent_run_id, purpose, state, reserved_micro_usd, actual_micro_usd, \
                       input_tokens, output_tokens, cached_tokens, created_at, settled_at, \
                       settle_reason, updated_at, version";

/// Where a row is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpendState {
    /// Held, not settled yet: it counts at its reservation.
    Reserved,
    /// Settled: it counts at its actual amount.
    Settled,
    /// Allowed by the schema, as in the reference, but never written.
    Released,
}

impl SpendState {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            SpendState::Reserved => "reserved",
            SpendState::Settled => "settled",
            SpendState::Released => "released",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "reserved" => Some(SpendState::Reserved),
            "settled" => Some(SpendState::Settled),
            "released" => Some(SpendState::Released),
            _ => None,
        }
    }
}

/// Why a row was settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettleReason {
    /// The attempt's actual cost.
    Actual,
    /// The attempt failed, timed out, was aborted or reported no usable cost:
    /// the reservation stands.
    ReservedFallback,
    /// An abandoned reservation, settled at its reserved amount.
    Recovered,
}

impl SettleReason {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            SettleReason::Actual => "actual",
            SettleReason::ReservedFallback => "reserved_fallback",
            SettleReason::Recovered => "recovered",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "actual" => Some(SettleReason::Actual),
            "reserved_fallback" => Some(SettleReason::ReservedFallback),
            "recovered" => Some(SettleReason::Recovered),
            _ => None,
        }
    }
}

/// One reservation and its settlement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpendRow {
    pub id: Id,
    /// The run the attempt belongs to; the run's cost is its rows' sum.
    pub agent_run_id: Option<Id>,
    /// `<prompt>@<version>`.
    pub purpose: String,
    pub state: SpendState,
    pub reserved: MicroUsd,
    /// Set once settled.
    pub actual: Option<MicroUsd>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// At most `input_tokens`.
    pub cached_tokens: u64,
    /// The reservation's instant: the windows count rows by it.
    pub created_at: Instant,
    pub settled_at: Option<Instant>,
    pub settle_reason: Option<SettleReason>,
    pub version: Version,
    pub updated_at: Instant,
}

impl SpendRow {
    /// What the row counts for now: a settled row its actual amount, an open
    /// one its reservation, a released one nothing.
    #[must_use]
    pub fn spend(&self) -> i64 {
        match self.state {
            SpendState::Settled => self.actual.unwrap_or(self.reserved).micros(),
            SpendState::Reserved => self.reserved.micros(),
            SpendState::Released => 0,
        }
    }
}

/// The amount a row counts for, in SQL (see [`SpendRow::spend`]; released
/// rows are filtered out by the queries).
const ROW_SPEND: &str = "CASE WHEN state = 'settled' THEN coalesce(actual_micro_usd, reserved_micro_usd) \
     ELSE reserved_micro_usd END";

fn tokens(column: &'static str, count: u64) -> Result<i64, StoreError> {
    i64::try_from(count).map_err(|_| StoreError::Corrupt {
        table: TABLE,
        column,
    })
}

fn count(column: &'static str, value: i64) -> Result<u64, StoreError> {
    u64::try_from(value).map_err(|_| StoreError::Corrupt {
        table: TABLE,
        column,
    })
}

fn amount(column: &'static str, micros: i64) -> Result<MicroUsd, StoreError> {
    MicroUsd::from_micros(micros).ok_or(StoreError::Corrupt {
        table: TABLE,
        column,
    })
}

pub fn insert(connection: &Connection, spend: &SpendRow) -> Result<(), StoreError> {
    connection.execute(
        &format!(
            "INSERT INTO llm_spend ({COLUMNS}) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)"
        ),
        params![
            spend.id.as_str(),
            spend.agent_run_id.as_ref().map(Id::as_str),
            &spend.purpose,
            spend.state.as_str(),
            spend.reserved.micros(),
            spend.actual.map(MicroUsd::micros),
            tokens("input_tokens", spend.input_tokens)?,
            tokens("output_tokens", spend.output_tokens)?,
            tokens("cached_tokens", spend.cached_tokens)?,
            spend.created_at.epoch_ms(),
            spend.settled_at.map(Instant::epoch_ms),
            spend.settle_reason.map(SettleReason::as_str),
            spend.updated_at.epoch_ms(),
            spend.version.get(),
        ],
    )?;
    Ok(())
}

struct Raw {
    id: String,
    agent_run_id: Option<String>,
    purpose: String,
    state: String,
    reserved: i64,
    actual: Option<i64>,
    tokens: (i64, i64, i64),
    created_at: i64,
    settled_at: Option<i64>,
    settle_reason: Option<String>,
    updated_at: i64,
    version: i64,
}

fn raw(row: &Row<'_>) -> rusqlite::Result<Raw> {
    Ok(Raw {
        id: row.get(0)?,
        agent_run_id: row.get(1)?,
        purpose: row.get(2)?,
        state: row.get(3)?,
        reserved: row.get(4)?,
        actual: row.get(5)?,
        tokens: (row.get(6)?, row.get(7)?, row.get(8)?),
        created_at: row.get(9)?,
        settled_at: row.get(10)?,
        settle_reason: row.get(11)?,
        updated_at: row.get(12)?,
        version: row.get(13)?,
    })
}

fn spend(raw: Raw) -> Result<SpendRow, StoreError> {
    let corrupt = |column| StoreError::Corrupt {
        table: TABLE,
        column,
    };
    Ok(SpendRow {
        id: row::id(TABLE, "id", &raw.id)?,
        agent_run_id: raw
            .agent_run_id
            .map(|id| row::id(TABLE, "agent_run_id", &id))
            .transpose()?,
        purpose: raw.purpose,
        state: SpendState::parse(&raw.state).ok_or_else(|| corrupt("state"))?,
        reserved: amount("reserved_micro_usd", raw.reserved)?,
        actual: raw
            .actual
            .map(|micros| amount("actual_micro_usd", micros))
            .transpose()?,
        input_tokens: count("input_tokens", raw.tokens.0)?,
        output_tokens: count("output_tokens", raw.tokens.1)?,
        cached_tokens: count("cached_tokens", raw.tokens.2)?,
        created_at: row::instant(TABLE, "created_at", raw.created_at)?,
        settled_at: row::optional_instant(TABLE, "settled_at", raw.settled_at)?,
        settle_reason: raw
            .settle_reason
            .map(|reason| SettleReason::parse(&reason).ok_or_else(|| corrupt("settle_reason")))
            .transpose()?,
        version: row::version(TABLE, raw.version)?,
        updated_at: row::instant(TABLE, "updated_at", raw.updated_at)?,
    })
}

/// A live row by id.
pub fn get(connection: &Connection, id: &Id) -> Result<Option<SpendRow>, StoreError> {
    connection
        .query_row(
            &format!("SELECT {COLUMNS} FROM llm_spend WHERE id = ?1 AND deleted_at IS NULL"),
            [id.as_str()],
            raw,
        )
        .optional()?
        .map(spend)
        .transpose()
}

/// Every live row, oldest first (for tests and diagnostics).
pub fn list(connection: &Connection) -> Result<Vec<SpendRow>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM llm_spend WHERE deleted_at IS NULL ORDER BY created_at, id"
    ))?;
    let rows = statement.query_map([], raw)?;
    rows.map(|result| spend(result?)).collect()
}

/// A settlement to write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settlement {
    pub actual: MicroUsd,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_tokens: u64,
    pub reason: SettleReason,
    /// The settlement's instant as the row records it.
    pub settled_at: Instant,
    /// When the row changes (`updated_at`).
    pub now: Instant,
}

/// Settles an open row. A settled row never changes again: `false` then,
/// and for an unknown row.
pub fn settle(
    connection: &Connection,
    id: &Id,
    settlement: &Settlement,
) -> Result<bool, StoreError> {
    let changed = connection.execute(
        "UPDATE llm_spend
            SET state = 'settled', actual_micro_usd = ?2, input_tokens = ?3, output_tokens = ?4,
                cached_tokens = ?5, settle_reason = ?6, settled_at = ?7, updated_at = ?8,
                version = version + 1
          WHERE id = ?1 AND state = 'reserved' AND deleted_at IS NULL",
        params![
            id.as_str(),
            settlement.actual.micros(),
            tokens("input_tokens", settlement.input_tokens)?,
            tokens("output_tokens", settlement.output_tokens)?,
            tokens("cached_tokens", settlement.cached_tokens)?,
            settlement.reason.as_str(),
            settlement.settled_at.epoch_ms(),
            settlement.now.epoch_ms(),
        ],
    )?;
    Ok(changed == 1)
}

/// Settles open rows at their reserved amount, with no tokens
/// ([`SettleReason::Recovered`]): those created before `created_before`,
/// or all of them when it is `None` (the startup sweep), that `device` may
/// clean up. A row belongs to the device of its run; a row of no run, or of
/// a run that names no device, is no device's and any device may recover
/// it. With `device` absent only rows no device claims are recovered.
/// Another device's open rows are left to that device. Returns how many
/// rows changed and the runs they belong to (each once, in id order).
pub fn recover(
    connection: &Connection,
    created_before: Option<Instant>,
    device: Option<&str>,
    settled_at: Instant,
    now: Instant,
) -> Result<(usize, Vec<Id>), StoreError> {
    let mut statement = connection.prepare_cached(
        "UPDATE llm_spend
            SET state = 'settled', actual_micro_usd = reserved_micro_usd, input_tokens = 0,
                output_tokens = 0, cached_tokens = 0, settle_reason = 'recovered',
                settled_at = ?2, updated_at = ?3, version = version + 1
          WHERE state = 'reserved' AND deleted_at IS NULL AND (?1 IS NULL OR created_at < ?1)
            AND NOT EXISTS (
              SELECT 1 FROM agent_run AS run
               WHERE run.id = llm_spend.agent_run_id
                 AND run.device_id IS NOT NULL AND run.device_id IS NOT ?4)
         RETURNING agent_run_id",
    )?;
    let runs = statement
        .query_map(
            params![
                created_before.map(Instant::epoch_ms),
                settled_at.epoch_ms(),
                now.epoch_ms(),
                device
            ],
            |row| row.get::<_, Option<String>>(0),
        )?
        .collect::<Result<Vec<_>, _>>()?;
    let recovered = runs.len();
    let mut ids: Vec<String> = runs.into_iter().flatten().collect();
    ids.sort();
    ids.dedup();
    let ids = ids
        .iter()
        .map(|id| row::id(TABLE, "agent_run_id", id))
        .collect::<Result<_, _>>()?;
    Ok((recovered, ids))
}

/// The spend of the live rows created from `month_start` on (released rows
/// count nothing), and of those among them created from `day_start` on:
/// `(day, month)` in micro-dollars.
pub fn totals(
    connection: &Connection,
    day_start: Instant,
    month_start: Instant,
) -> Result<(i64, i64), StoreError> {
    Ok(connection.query_row(
        &format!(
            "SELECT coalesce(sum(CASE WHEN created_at >= ?1 THEN {ROW_SPEND} ELSE 0 END), 0),
                    coalesce(sum({ROW_SPEND}), 0)
               FROM llm_spend
              WHERE state <> 'released' AND deleted_at IS NULL AND created_at >= ?2"
        ),
        params![day_start.epoch_ms(), month_start.epoch_ms()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

/// The tokens (input and output) of the live rows created from
/// `month_start` on whose run names `provider` (released rows and rows
/// without a run count nothing), and of those among them created from
/// `day_start` on: `(day, month)`. 설정 › AI 도우미 shows ChatGPT's, whose
/// calls cost nothing here (its plan counts them).
pub fn provider_tokens(
    connection: &Connection,
    provider: &str,
    day_start: Instant,
    month_start: Instant,
) -> Result<(i64, i64), StoreError> {
    Ok(connection.query_row(
        "SELECT coalesce(sum(CASE WHEN s.created_at >= ?1
                               THEN s.input_tokens + s.output_tokens ELSE 0 END), 0),
                coalesce(sum(s.input_tokens + s.output_tokens), 0)
           FROM llm_spend s JOIN agent_run r ON r.id = s.agent_run_id
          WHERE r.provider = ?3 AND s.state <> 'released' AND s.deleted_at IS NULL
            AND s.created_at >= ?2",
        params![day_start.epoch_ms(), month_start.epoch_ms(), provider],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?)
}

/// A run's usage as its live rows add up (released rows count nothing):
/// cost, input tokens and output tokens. `None` when no row names the run.
pub fn run_usage(
    connection: &Connection,
    run_id: &Id,
) -> Result<Option<(i64, i64, i64)>, StoreError> {
    let (rows, cost, input, output): (i64, i64, i64, i64) = connection.query_row(
        &format!(
            "SELECT count(*), coalesce(sum({ROW_SPEND}), 0), coalesce(sum(input_tokens), 0),
                    coalesce(sum(output_tokens), 0)
               FROM llm_spend
              WHERE agent_run_id = ?1 AND state <> 'released' AND deleted_at IS NULL"
        ),
        [run_id.as_str()],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    Ok((rows > 0).then_some((cost, input, output)))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::Store;
    use crate::agents::{self, AgentRun, AgentRunStatus};

    fn id(suffix: u8) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c{suffix:02x}")).unwrap()
    }

    fn at(epoch_ms: i64) -> Instant {
        Instant::from_epoch_ms(epoch_ms).unwrap()
    }

    fn usd(micros: i64) -> MicroUsd {
        MicroUsd::from_micros(micros).unwrap()
    }

    fn open(suffix: u8, reserved: i64, created_ms: i64, run: Option<Id>) -> SpendRow {
        SpendRow {
            id: id(suffix),
            agent_run_id: run,
            purpose: "decomposition@v3".into(),
            state: SpendState::Reserved,
            reserved: usd(reserved),
            actual: None,
            input_tokens: 0,
            output_tokens: 0,
            cached_tokens: 0,
            created_at: at(created_ms),
            settled_at: None,
            settle_reason: None,
            version: Version::INITIAL,
            updated_at: at(created_ms),
        }
    }

    fn pending_run(store: &Store, suffix: u8) -> Id {
        pending_run_on(store, suffix, None)
    }

    /// A pending run of `device` (none: from before devices were told apart).
    fn pending_run_on(store: &Store, suffix: u8, device: Option<&str>) -> Id {
        let run = AgentRun {
            purpose: "decomposition".into(),
            prompt_id_version: "decomposition@v3".into(),
            model: "unknown".into(),
            provider: "api.deepseek.com".into(),
            status: AgentRunStatus::Pending,
            redaction_report: BTreeMap::new(),
            device_id: device.map(str::to_owned),
            ..AgentRun::manual_decomposition(id(suffix), at(1))
        };
        store
            .write(|transaction| agents::insert_run(transaction, &run))
            .unwrap();
        run.id
    }

    fn settlement(actual: i64, reason: SettleReason, settled_ms: i64) -> Settlement {
        Settlement {
            actual: usd(actual),
            input_tokens: 120,
            output_tokens: 40,
            cached_tokens: 20,
            reason,
            settled_at: at(settled_ms),
            now: at(settled_ms + 5),
        }
    }

    #[test]
    fn a_row_settles_once_and_counts_at_its_amount() {
        let store = Store::open_in_memory().unwrap();
        let row = open(1, 900, 1_000, None);
        store
            .write(|transaction| insert(transaction, &row))
            .unwrap();
        assert_eq!(store.read(|c| get(c, &row.id)).unwrap(), Some(row.clone()));
        assert_eq!(row.spend(), 900);
        assert_eq!(store.read(|c| totals(c, at(0), at(0))).unwrap(), (900, 900));

        let settled = store
            .write(|transaction| {
                settle(
                    transaction,
                    &row.id,
                    &settlement(300, SettleReason::Actual, 2_000),
                )
            })
            .unwrap();
        assert!(settled);
        let stored = store.read(|c| get(c, &row.id)).unwrap().unwrap();
        assert_eq!(
            stored,
            SpendRow {
                state: SpendState::Settled,
                actual: Some(usd(300)),
                input_tokens: 120,
                output_tokens: 40,
                cached_tokens: 20,
                settled_at: Some(at(2_000)),
                settle_reason: Some(SettleReason::Actual),
                version: Version::INITIAL.next(),
                updated_at: at(2_005),
                ..row.clone()
            }
        );
        assert_eq!(stored.spend(), 300);
        // Settled once: a second settlement changes nothing.
        let again = store
            .write(|transaction| {
                settle(
                    transaction,
                    &row.id,
                    &settlement(1, SettleReason::Actual, 3_000),
                )
            })
            .unwrap();
        assert!(!again);
        assert_eq!(store.read(|c| get(c, &row.id)).unwrap(), Some(stored));
        assert!(
            !store
                .write(|transaction| {
                    settle(
                        transaction,
                        &id(9),
                        &settlement(1, SettleReason::Actual, 3_000),
                    )
                })
                .unwrap()
        );
        assert_eq!(store.read(|c| get(c, &id(9))).unwrap(), None);
    }

    #[test]
    fn totals_count_the_window_from_its_start_and_skip_released_rows() {
        let store = Store::open_in_memory().unwrap();
        let rows = [
            open(1, 100, 999, None),   // before the month
            open(2, 200, 1_000, None), // the month's first instant
            open(3, 400, 4_999, None), // the month, not the day
            open(4, 800, 5_000, None), // the day's first instant
            SpendRow {
                state: SpendState::Released,
                ..open(5, 1_600, 6_000, None)
            },
        ];
        store
            .write(|transaction| rows.iter().try_for_each(|row| insert(transaction, row)))
            .unwrap();
        assert_eq!(
            store.read(|c| totals(c, at(5_000), at(1_000))).unwrap(),
            (800, 1_400)
        );
        assert_eq!(
            store.read(|c| totals(c, at(9_000), at(9_000))).unwrap(),
            (0, 0)
        );
        assert_eq!(store.read(list).unwrap().len(), 5);
    }

    #[test]
    fn provider_tokens_count_the_rows_of_that_providers_runs_only() {
        let store = Store::open_in_memory().unwrap();
        let chatgpt = |suffix: u8| {
            let run = AgentRun {
                provider: "chatgpt".into(),
                status: AgentRunStatus::Pending,
                ..AgentRun::manual_decomposition(id(suffix), at(1))
            };
            store
                .write(|transaction| agents::insert_run(transaction, &run))
                .unwrap();
            run.id
        };
        let (first, second) = (chatgpt(0x10), chatgpt(0x11));
        let keyed = pending_run(&store, 0x12);
        let tokens = |row: SpendRow, input: u64, output: u64| SpendRow {
            input_tokens: input,
            output_tokens: output,
            cached_tokens: input / 2,
            ..row
        };
        let rows = [
            tokens(open(1, 0, 999, Some(first.clone())), 1, 1), // before the month
            tokens(open(2, 0, 1_000, Some(first.clone())), 100, 20), // the month
            tokens(open(3, 0, 5_000, Some(second.clone())), 300, 40), // the day
            tokens(open(4, 900, 5_000, Some(keyed)), 7_000, 700), // another provider
            tokens(open(5, 0, 5_000, None), 9_000, 900),        // no run
            SpendRow {
                state: SpendState::Released,
                ..tokens(open(6, 0, 6_000, Some(second)), 50_000, 5)
            },
        ];
        store
            .write(|transaction| rows.iter().try_for_each(|row| insert(transaction, row)))
            .unwrap();
        let read = |provider: &str, day: i64, month: i64| {
            store
                .read(|c| provider_tokens(c, provider, at(day), at(month)))
                .unwrap()
        };
        assert_eq!(read("chatgpt", 5_000, 1_000), (340, 460));
        assert_eq!(read("chatgpt", 9_000, 9_000), (0, 0));
        assert_eq!(read("api.deepseek.com", 5_000, 1_000), (7_700, 7_700));
        assert_eq!(read("elsewhere", 5_000, 1_000), (0, 0));
    }

    #[test]
    fn recovery_settles_old_open_rows_at_their_reservation() {
        let store = Store::open_in_memory().unwrap();
        let run = pending_run(&store, 0x50);
        let rows = [
            open(1, 100, 1_000, Some(run.clone())),
            open(2, 200, 1_000, Some(run.clone())),
            open(3, 400, 2_000, None),
            SpendRow {
                state: SpendState::Settled,
                actual: Some(usd(7)),
                settled_at: Some(at(1_500)),
                settle_reason: Some(SettleReason::Actual),
                ..open(4, 800, 500, None)
            },
        ];
        store
            .write(|transaction| rows.iter().try_for_each(|row| insert(transaction, row)))
            .unwrap();
        // Only rows created before the cutoff, and only open ones.
        let (recovered, runs) = store
            .write(|transaction| {
                recover(
                    transaction,
                    Some(at(2_000)),
                    Some("this-device"),
                    at(9_000),
                    at(9_001),
                )
            })
            .unwrap();
        assert_eq!((recovered, runs), (2, vec![run.clone()]));
        let first = store.read(|c| get(c, &id(1))).unwrap().unwrap();
        assert_eq!(first.state, SpendState::Settled);
        assert_eq!(first.actual, Some(usd(100)));
        assert_eq!(first.settle_reason, Some(SettleReason::Recovered));
        assert_eq!(first.settled_at, Some(at(9_000)));
        assert_eq!(
            store.read(|c| get(c, &id(3))).unwrap().unwrap().state,
            SpendState::Reserved
        );
        assert_eq!(
            store.read(|c| get(c, &id(4))).unwrap().unwrap().actual,
            Some(usd(7))
        );
        assert_eq!(
            store.read(|c| run_usage(c, &run)).unwrap(),
            Some((300, 0, 0))
        );
        // Without a cutoff every open row is recovered (the startup sweep).
        let (recovered, runs) = store
            .write(|transaction| {
                recover(transaction, None, Some("this-device"), at(9_500), at(9_500))
            })
            .unwrap();
        assert_eq!((recovered, runs), (1, Vec::new()));
        assert_eq!(store.read(|c| totals(c, at(0), at(0))).unwrap(), (707, 707));
        assert_eq!(store.read(|c| run_usage(c, &id(0x51))).unwrap(), None);
    }

    #[test]
    fn recovery_leaves_another_devices_open_rows_to_that_device() {
        let store = Store::open_in_memory().unwrap();
        let mine = pending_run_on(&store, 0x50, Some("this-device"));
        let theirs = pending_run_on(&store, 0x51, Some("other-device"));
        let old = pending_run_on(&store, 0x52, None);
        store
            .write(|transaction| {
                insert(transaction, &open(1, 100, 1_000, Some(mine.clone())))?;
                insert(transaction, &open(2, 200, 1_000, Some(theirs.clone())))?;
                insert(transaction, &open(3, 400, 1_000, Some(old.clone())))?;
                insert(transaction, &open(4, 800, 1_000, None))
            })
            .unwrap();
        let state = |suffix: u8| store.read(|c| get(c, &id(suffix))).unwrap().unwrap().state;

        // No device: only the rows no device claims.
        let (recovered, runs) = store
            .write(|transaction| recover(transaction, None, None, at(9_000), at(9_000)))
            .unwrap();
        assert_eq!((recovered, runs), (2, vec![old.clone()]));
        assert_eq!(
            [state(1), state(2), state(3), state(4)],
            [
                SpendState::Reserved,
                SpendState::Reserved,
                SpendState::Settled,
                SpendState::Settled
            ]
        );

        // A device: its own rows; another device's stay open, however old.
        let (recovered, runs) = store
            .write(|transaction| {
                recover(
                    transaction,
                    Some(at(9_000)),
                    Some("this-device"),
                    at(9_100),
                    at(9_100),
                )
            })
            .unwrap();
        assert_eq!((recovered, runs), (1, vec![mine.clone()]));
        assert_eq!(state(1), SpendState::Settled);
        let open_row = store.read(|c| get(c, &id(2))).unwrap().unwrap();
        assert_eq!(open_row, open(2, 200, 1_000, Some(theirs.clone())));
        // Open or recovered, a row counts at its reservation.
        assert_eq!(
            store.read(|c| totals(c, at(0), at(0))).unwrap(),
            (1_500, 1_500)
        );

        let (recovered, runs) = store
            .write(|transaction| {
                recover(
                    transaction,
                    None,
                    Some("other-device"),
                    at(9_200),
                    at(9_200),
                )
            })
            .unwrap();
        assert_eq!((recovered, runs), (1, vec![theirs]));
        assert_eq!(state(2), SpendState::Settled);
    }

    #[test]
    fn a_run_adds_up_its_rows_tokens() {
        let store = Store::open_in_memory().unwrap();
        let run = pending_run(&store, 0x50);
        store
            .write(|transaction| {
                insert(transaction, &open(1, 100, 1_000, Some(run.clone())))?;
                insert(transaction, &open(2, 50, 1_000, Some(run.clone())))?;
                settle(
                    transaction,
                    &id(1),
                    &settlement(30, SettleReason::Actual, 2_000),
                )
            })
            .unwrap();
        assert_eq!(
            store.read(|c| run_usage(c, &run)).unwrap(),
            Some((80, 120, 40))
        );
    }

    #[test]
    fn the_schema_refuses_rows_that_break_the_ledger_rules() {
        let store = Store::open_in_memory().unwrap();
        let bad = [
            // An unknown run.
            open(1, 1, 1, Some(id(0x77))),
            // Settled without its amount, time and reason.
            SpendRow {
                state: SpendState::Settled,
                ..open(2, 1, 1, None)
            },
            // Open with an amount.
            SpendRow {
                actual: Some(usd(1)),
                ..open(3, 1, 1, None)
            },
            // More cached tokens than input tokens.
            SpendRow {
                input_tokens: 1,
                cached_tokens: 2,
                ..open(4, 1, 1, None)
            },
            SpendRow {
                purpose: String::new(),
                ..open(5, 1, 1, None)
            },
        ];
        for row in bad {
            let result = store.write(|transaction| insert(transaction, &row));
            assert!(
                matches!(result, Err(StoreError::Sqlite(_))),
                "{row:?}: {result:?}"
            );
        }
        for state in [
            SpendState::Reserved,
            SpendState::Settled,
            SpendState::Released,
        ] {
            assert_eq!(SpendState::parse(state.as_str()), Some(state));
        }
        for reason in [
            SettleReason::Actual,
            SettleReason::ReservedFallback,
            SettleReason::Recovered,
        ] {
            assert_eq!(SettleReason::parse(reason.as_str()), Some(reason));
        }
        assert_eq!(SettleReason::parse("released"), None);
        let tokens_over = store.write(|transaction| {
            insert(transaction, &open(6, 1, 1, None))?;
            settle(
                transaction,
                &id(6),
                &Settlement {
                    cached_tokens: 500,
                    ..settlement(1, SettleReason::Actual, 2)
                },
            )
        });
        assert!(matches!(tokens_over, Err(StoreError::Sqlite(_))));
    }
}
