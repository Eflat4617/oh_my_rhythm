//! The planner's tables in `rhythm.sqlite3` (DECISIONS D15, PHASE2-PLAN
//! §2.1–2.2). Rhythm's `Store` is their only owner: it runs the planner core's
//! migrations and owner setup on its own connection, between Rhythm schemas 42
//! and 43, and lends that connection to planner use-cases as a core `Unit`.
//! The desktop app never builds the core's `App` or `Store`.
use std::sync::Arc;

use ohmydate_app::{AppError, OwnerDefaults, Unit};
use ohmydate_domain::{Clock, IdGenerator, UuidV7Generator};
use ohmydate_store::system::{system_time_zone, OsRandom, SystemClock};
use ohmydate_store::StoreError;
use rusqlite::{Connection, Transaction, TransactionBehavior};

use super::Store;

/// The last Rhythm schema the planner's tables do not follow. Rhythm
/// migrations from 043 on may reference them, so they are brought up to date
/// before 043 runs; planner migrations never reference Rhythm tables.
pub(super) const PLANNER_AFTER: usize = 42;
/// The owner's zone when the system has none the planner accepts.
pub(crate) const FALLBACK_TIME_ZONE: &str = "Asia/Seoul";
/// The contract requires an owner address; nothing shows or uses it.
const OWNER_EMAIL: &str = "owner@rhythm.local";
const OWNER_LOCALE: &str = "ko-KR";

/// What planner use-cases take the time and new ids from, and the zone a new
/// owner row gets. Production uses [`PlannerPorts::system`]; tests pin them.
#[derive(Clone)]
pub struct PlannerPorts {
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdGenerator>,
    /// IANA name; ignored once the owner row exists.
    pub time_zone: String,
}

impl PlannerPorts {
    /// The wall clock, UUIDv7 ids from the OS random source and the system
    /// time zone (`Asia/Seoul` when there is none).
    pub fn system() -> Self {
        let clock = Arc::new(SystemClock);
        Self {
            ids: Arc::new(UuidV7Generator::new(clock.clone(), OsRandom)),
            clock,
            time_zone: system_time_zone().unwrap_or_else(|| FALLBACK_TIME_ZONE.into()),
        }
    }
}

fn open_error(error: StoreError) -> String {
    match error {
        StoreError::NewerSchema { .. } => super::NEWER_SCHEMA.into(),
        StoreError::MigrationChanged { .. } => {
            "계획 데이터의 형식이 이 버전의 Rhythm과 맞지 않습니다.".into()
        }
        other => other.to_string(),
    }
}

/// Refuses a file whose planner tables a newer build migrated, or whose
/// applied planner history differs from this build's, without writing to it.
/// True when the planner has migrations to apply.
pub(super) fn check_schema(connection: &Connection) -> Result<bool, String> {
    let applied = ohmydate_store::verify_schema(connection).map_err(open_error)?;
    Ok(ohmydate_store::MIGRATIONS
        .last()
        .is_some_and(|last| applied < last.version))
}

/// Brings the planner's tables up to this build and makes sure the owner row
/// and the Inbox exist. No transaction may be open: each planner migration
/// commits on its own (in its `schema_migration` table, apart from
/// `user_version`), and the owner in one `BEGIN IMMEDIATE` transaction. The
/// connection must enforce foreign keys.
pub(super) fn prepare(connection: &mut Connection, ports: &PlannerPorts) -> Result<(), String> {
    ohmydate_store::apply_migrations(connection).map_err(open_error)?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    ohmydate_app::ensure_owner(
        &Unit {
            connection: &transaction,
            clock: ports.clock.as_ref(),
            ids: ports.ids.as_ref(),
        },
        &OwnerDefaults {
            email: OWNER_EMAIL.into(),
            time_zone: ports.time_zone.clone(),
            locale: OWNER_LOCALE.into(),
        },
    )
    .map_err(|e| e.to_string())?;
    transaction.commit().map_err(|e| e.to_string())
}

impl Store {
    /// Clears what a previous process left of its AI calls (PHASE3-PLAN
    /// §2.2): one process of this device makes its calls, so at open this
    /// device's pending runs are cancelled, their open spend reservations
    /// recovered at their reserved amount and the sessions waiting for one of
    /// its AI results marked `ai_interrupted`, without the reference's 270 s
    /// wait. Another device's runs, which device sync brings, are left alone
    /// (PHASE5-PLAN §2.5); this device is the one
    /// `device_sync::device_name` names. Only counts are logged; a failure is logged
    /// and leaves them for the gate's recovery.
    pub(super) fn sweep_ai_runs(&self) {
        match self.planner_write(|unit| {
            let device =
                crate::device_sync::device_name(unit.connection).map_err(StoreError::from)?;
            ohmydate_app::ai_runs::sweep(unit, &device)
        }) {
            Ok(report) if report == ohmydate_app::ai_runs::SweepReport::default() => {}
            Ok(report) => eprintln!(
                "Planner: 중단된 AI 실행 {}건, 예약 {}건, 계획 세우기 {}건을 정리했습니다.",
                report.runs, report.spends, report.sessions
            ),
            Err(error) => eprintln!("Planner: 중단된 AI 실행을 정리하지 못했습니다: {error}"),
        }
    }

    /// The planner's clock: what todo reminders compare against.
    pub(crate) fn planner_now(&self) -> ohmydate_domain::Instant {
        self.planner.clock.now()
    }

    /// Runs read-only planner use-cases on the store's connection.
    pub(crate) fn planner_read<T>(
        &self,
        work: impl FnOnce(&Unit<'_>) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        work(&Unit {
            connection: &self.connection,
            clock: self.planner.clock.as_ref(),
            ids: self.planner.ids.as_ref(),
        })
    }

    /// Runs read-only planner use-cases, and Rhythm's own reads made on this
    /// store meanwhile, in one deferred read transaction: every read sees the
    /// same committed state (the term overview counts Rhythm's rows into the
    /// core's weeks, task B17). The transaction is rolled back: nothing in
    /// `work` may write.
    pub(crate) fn planner_snapshot<T, E: From<AppError>>(
        &self,
        work: impl FnOnce(&Unit<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        let transaction =
            Transaction::new_unchecked(&self.connection, TransactionBehavior::Deferred)
                .map_err(|error| E::from(AppError::from(StoreError::from(error))))?;
        work(&Unit {
            connection: &transaction,
            clock: self.planner.clock.as_ref(),
            ids: self.planner.ids.as_ref(),
        })
    }

    /// Runs planner use-cases in one `BEGIN IMMEDIATE` transaction: `Ok`
    /// commits, `Err` rolls every write back. Rule checks and the writes they
    /// guard therefore share a transaction, as in the core's `App`.
    pub(crate) fn planner_write<T>(
        &self,
        work: impl FnOnce(&Unit<'_>) -> Result<T, AppError>,
    ) -> Result<T, AppError> {
        let transaction =
            Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)
                .map_err(StoreError::from)?;
        let value = work(&Unit {
            connection: &transaction,
            clock: self.planner.clock.as_ref(),
            ids: self.planner.ids.as_ref(),
        })?;
        transaction.commit().map_err(StoreError::from)?;
        Ok(value)
    }
}

/// A clock tests move by hand.
#[cfg(test)]
#[derive(Debug)]
pub(crate) struct TestClock(std::sync::atomic::AtomicI64);

#[cfg(test)]
impl TestClock {
    /// 2026-11-13T12:00:00Z (21:00 in Seoul), as the core's own tests start.
    pub(crate) const START_MS: i64 = 1_794_571_200_000;

    pub(crate) fn at(epoch_ms: i64) -> Arc<Self> {
        Arc::new(Self(std::sync::atomic::AtomicI64::new(epoch_ms)))
    }

    pub(crate) fn advance_ms(&self, delta: i64) {
        self.0.fetch_add(delta, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(test)]
impl Clock for TestClock {
    fn now(&self) -> ohmydate_domain::Instant {
        ohmydate_domain::Instant::from_epoch_ms(self.0.load(std::sync::atomic::Ordering::SeqCst))
            .unwrap()
    }
}

#[cfg(test)]
impl PlannerPorts {
    /// A clock at [`TestClock::START_MS`] and an owner in `time_zone`.
    pub(crate) fn pinned(time_zone: &str) -> (Self, Arc<TestClock>) {
        let clock = TestClock::at(TestClock::START_MS);
        (
            Self {
                ids: Arc::new(UuidV7Generator::new(clock.clone(), OsRandom)),
                clock: clock.clone(),
                time_zone: time_zone.into(),
            },
            clock,
        )
    }
}

/// A fresh store whose planner owner lives in Seoul and whose clock tests
/// control, in a temporary directory that lives as long as the guard.
#[cfg(test)]
pub(crate) fn temp_planner_store() -> (tempfile::TempDir, Store, Arc<TestClock>) {
    let directory = tempfile::tempdir().unwrap();
    let (ports, clock) = PlannerPorts::pinned(FALLBACK_TIME_ZONE);
    let store = Store::open_with_ports(&directory.path().join("rhythm.sqlite3"), ports).unwrap();
    (directory, store, clock)
}
