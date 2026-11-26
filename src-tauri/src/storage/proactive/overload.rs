//! 과부하 주 알림 (PHASE4-PLAN §2.4 and B21, DECISIONS D5, D42, D46). While
//! the 계획, 학기 and 알림·백그라운드 extensions, notifications and the
//! "과부하 주 알림" choice of 설정 › 학기 are on, the planner owner's day is
//! checked once, from 09:00 in the owner's zone: the core's week loads
//! (`overview::weeks`) of this week and the three after it, of which the
//! earliest overloaded week this device has not announced at that level
//! (`planner_overload_alerts`) is announced. A check that finds nothing to
//! announce is the day's; an alert held back by quiet hours, the shared rate
//! limit or the sender is looked for again at a later wake that day, and
//! the day is done once it is reserved. The latch, the day and the click
//! tokens are this device's (D46: not synced).
use super::{advance_delivery_clock, delivery_attempt_count, MAX_DELIVERY_ATTEMPTS};
use crate::storage::Store;
use ohmydate_app::local::OwnerZone;
use ohmydate_app::overview::{self, LoadLevel};
use ohmydate_app::{AppError, Unit};
use ohmydate_domain::{CalendarDate, Instant};
use ohmydate_store::StoreError;
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

/// The weeks a check reads: this one and the three after it.
pub(crate) const OVERLOAD_WEEKS: u32 = 4;
/// The owner's wall-clock minute from which a day is checked (09:00).
const CHECK_FROM_MINUTE: u16 = 9 * 60;
const MAX_TOKENS: i64 = 64;
/// How long a latch outlives its week's Monday. A check reads from this
/// week on, so an older latch matters only to a clock set back.
const LATCH_KEEP_DAYS: i64 = 35;

/// An overloaded week to announce.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DueOverloadAlert {
    /// The owner's day whose check found it.
    pub day: CalendarDate,
    /// The week's Monday and Sunday in the owner's zone.
    pub week_start: CalendarDate,
    pub week_end: CalendarDate,
    /// 0 for this week, 1 for the next.
    pub weeks_ahead: u32,
    pub level: LoadLevel,
    /// The week's planned and remaining minutes together.
    pub owed_min: i64,
    /// The minutes the load divides by.
    pub available_min: i64,
}

fn valid_token(token: &str) -> bool {
    token.len() == 64
        && token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}
fn digest(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}
fn sql(error: rusqlite::Error) -> AppError {
    StoreError::from(error).into()
}
/// The Korean message of a planner failure.
fn message(error: AppError) -> String {
    crate::planner::error::PlannerError::from(error).message
}
fn corrupt_owner_zone() -> AppError {
    StoreError::Corrupt {
        table: "owner",
        column: "time_zone",
    }
    .into()
}

/// The last owner's day whose check is done.
fn checked_on(connection: &Connection) -> Result<Option<CalendarDate>, AppError> {
    let day: Option<String> = connection
        .query_row(
            "SELECT checked_on FROM planner_overload_check WHERE id=1",
            [],
            |row| row.get(0),
        )
        .map_err(sql)?;
    Ok(day.as_deref().and_then(CalendarDate::parse))
}
fn mark_checked(connection: &Connection, day: CalendarDate) -> Result<(), String> {
    connection
        .execute(
            "UPDATE planner_overload_check SET checked_on=?1 WHERE id=1",
            [day.to_string()],
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}
/// The owner's day at `now` while its check may run: from 09:00 there and
/// not done yet (nor a later day, should the clock go back).
fn day_due(unit: &Unit<'_>, now: Instant) -> Result<Option<CalendarDate>, AppError> {
    let zone = OwnerZone::of_owner(unit)?;
    let (day, time) = zone.wall_clock_of(now).ok_or_else(corrupt_owner_zone)?;
    if time.minutes() < CHECK_FROM_MINUTE
        || checked_on(unit.connection)?.is_some_and(|done| done >= day)
    {
        return Ok(None);
    }
    Ok(Some(day))
}
/// Whether this device already announced the week at the level.
fn latched(
    connection: &Connection,
    week: CalendarDate,
    level: LoadLevel,
) -> Result<bool, AppError> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM planner_overload_alerts WHERE week_start=?1 AND level=?2)",
            params![week.to_string(), level.as_str()],
            |row| row.get(0),
        )
        .map_err(sql)
}
/// The earliest overloaded week of the four from `day`'s that this device
/// has not announced.
fn due_alert(unit: &Unit<'_>, day: CalendarDate) -> Result<Option<DueOverloadAlert>, AppError> {
    let read = overview::weeks(unit, &day.to_string(), OVERLOAD_WEEKS)?;
    for (weeks_ahead, week) in (0..).zip(&read.weeks) {
        if week.level != LoadLevel::Overloaded || latched(unit.connection, week.start, week.level)?
        {
            continue;
        }
        return Ok(Some(DueOverloadAlert {
            day,
            week_start: week.start,
            week_end: week.end,
            weeks_ahead,
            level: week.level,
            owed_min: week.planned_min + week.remaining_min,
            available_min: week.available_min,
        }));
    }
    Ok(None)
}

/// Whose "과부하 주 알림" choice a device's check follows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OverloadChoice {
    /// This device's (설정 › 학기): without a Rhythm 계정.
    Device,
    /// The Rhythm 계정's (`server_settings.overload_check`, 서버가 확인합니다):
    /// a device of an account that takes no server push (a desktop, a phone
    /// with 서버에서 휴대폰 알림 받기 off) announces under it the week the
    /// account's server pushes to phones, from the plans that sync (F2a).
    Account,
}

impl Store {
    /// The 계획, 학기 and 알림·백그라운드 extensions, notifications and the
    /// "과부하 주 알림" choice (`choice`'s) are all on.
    fn overload_alerts_allowed(&self, choice: OverloadChoice) -> Result<bool, String> {
        let chosen = match choice {
            OverloadChoice::Device => self.semester_settings()?.overload_alerts,
            OverloadChoice::Account => self.server_settings()?.overload_check,
        };
        Ok(self.proactive_effective_settings()?.notifications_enabled
            && chosen
            && self.enabled(crate::extensions::PLANNER)?
            && self.enabled(crate::extensions::SEMESTER)?)
    }
    fn overload_quiet_now(&self) -> Result<bool, String> {
        Ok(self
            .proactive_effective_settings()?
            .quiet_hours
            .contains(self.proactive_local_minutes()?))
    }
    /// The day's 과부하 주 check at `now` (the planner clock): the week to
    /// announce, or `None`. Nothing is read while the alerts are off, during
    /// quiet hours, before 09:00 in the owner's zone or once the day is done.
    /// A check that finds nothing to announce makes the day done; so does one
    /// whose weeks cannot be read (an appointment rule that does not expand),
    /// whose failure is returned once rather than at every wake.
    #[cfg(test)]
    pub(crate) fn planner_overload_check(
        &self,
        now: Instant,
    ) -> Result<Option<DueOverloadAlert>, String> {
        self.planner_overload_check_under(now, OverloadChoice::Device)
    }
    /// [`Store::planner_overload_check`] under `choice`'s switch.
    pub(crate) fn planner_overload_check_under(
        &self,
        now: Instant,
        choice: OverloadChoice,
    ) -> Result<Option<DueOverloadAlert>, String> {
        if !self.overload_alerts_allowed(choice)? || self.overload_quiet_now()? {
            return Ok(None);
        }
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let unit = Unit {
            connection: &transaction,
            clock: self.planner.clock.as_ref(),
            ids: self.planner.ids.as_ref(),
        };
        let Some(day) = day_due(&unit, now).map_err(message)? else {
            return Ok(None);
        };
        let (alert, failure) = match due_alert(&unit, day) {
            Ok(alert) => (alert, None),
            // A stored rule that does not expand stays until the user edits
            // it: the day is done rather than failing at every wake.
            Err(error @ AppError::Domain(_)) => (None, Some(message(error))),
            Err(error) => return Err(message(error)),
        };
        if alert.is_none() {
            mark_checked(&transaction, day)?;
        }
        transaction.commit().map_err(|e| e.to_string())?;
        match failure {
            Some(failure) => Err(failure),
            None => Ok(alert),
        }
    }
    /// The final check before the OS handoff, under the same Store boundary:
    /// rechecks the choice, quiet hours, the day and the week, and the shared
    /// rate limit, then records the attempt, the click token, the latch and
    /// the day together. An alert held back here is looked for again at a
    /// later wake that day.
    #[cfg(test)]
    pub(crate) fn planner_overload_alert_reserve(
        &self,
        week_start: CalendarDate,
        token: &str,
        now: Instant,
    ) -> Result<Option<DueOverloadAlert>, String> {
        self.planner_overload_alert_reserve_under(week_start, token, now, OverloadChoice::Device)
    }
    /// [`Store::planner_overload_alert_reserve`] under `choice`'s switch.
    pub(crate) fn planner_overload_alert_reserve_under(
        &self,
        week_start: CalendarDate,
        token: &str,
        now: Instant,
        choice: OverloadChoice,
    ) -> Result<Option<DueOverloadAlert>, String> {
        if !valid_token(token) {
            return Err("알림 활성화 정보가 올바르지 않습니다.".into());
        }
        if !self.overload_alerts_allowed(choice)? || self.overload_quiet_now()? {
            return Ok(None);
        }
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let unit = Unit {
            connection: &transaction,
            clock: self.planner.clock.as_ref(),
            ids: self.planner.ids.as_ref(),
        };
        let Some(day) = day_due(&unit, now).map_err(message)? else {
            return Ok(None);
        };
        let Some(alert) = due_alert(&unit, day)
            .map_err(message)?
            .filter(|alert| alert.week_start == week_start)
        else {
            return Ok(None);
        };
        let watermark = advance_delivery_clock(&transaction)?;
        transaction
            .execute(
                "DELETE FROM planner_overload_alert_tokens WHERE expires_at<=?1",
                [&watermark],
            )
            .map_err(|e| e.to_string())?;
        let tokens: i64 = transaction
            .query_row(
                "SELECT COUNT(*) FROM planner_overload_alert_tokens",
                [],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        if tokens >= MAX_TOKENS
            || delivery_attempt_count(&transaction, &watermark, 600)?
                >= i64::from(MAX_DELIVERY_ATTEMPTS)
        {
            transaction.commit().map_err(|e| e.to_string())?;
            return Ok(None);
        }
        let week = alert.week_start.to_string();
        transaction
            .execute(
                "INSERT INTO planner_overload_alert_tokens(token_hash,week_start,expires_at,created_at)
                 VALUES(?1,?2,strftime('%Y-%m-%dT%H:%M:%fZ',?3,'+1800 seconds'),?3)",
                params![digest(token), week, watermark],
            )
            .map_err(|e| e.to_string())?;
        // 과부하 주 alerts count toward the same window as todo, block and
        // 다시 맞추기 reminders.
        transaction
            .execute(
                "INSERT INTO calendar_reminder_attempts(attempted_at) VALUES(?1)",
                [&watermark],
            )
            .map_err(|e| e.to_string())?;
        if let Some(oldest) = day.checked_add_days(-LATCH_KEEP_DAYS) {
            transaction
                .execute(
                    "DELETE FROM planner_overload_alerts WHERE week_start<?1",
                    [oldest.to_string()],
                )
                .map_err(|e| e.to_string())?;
        }
        transaction
            .execute(
                "INSERT INTO planner_overload_alerts(week_start,level,sent_at) VALUES(?1,?2,?3)",
                params![week, alert.level.as_str(), watermark],
            )
            .map_err(|e| e.to_string())?;
        mark_checked(&transaction, day)?;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(Some(alert))
    }
    /// A clicked 과부하 주 alert's one-use token: the week's Monday
    /// (`YYYY-MM-DD`), for the term view to open, or `None` when the token
    /// is unknown, expired or used, or the planner, 학기 or notifications
    /// were turned off since. The week may no longer be overloaded; the view
    /// shows it as it is.
    pub(crate) fn planner_overload_alert_consume(
        &self,
        token: &str,
    ) -> Result<Option<String>, String> {
        if !valid_token(token) {
            return Ok(None);
        }
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let watermark = advance_delivery_clock(&transaction)?;
        transaction
            .execute(
                "DELETE FROM planner_overload_alert_tokens WHERE expires_at<=?1",
                [&watermark],
            )
            .map_err(|e| e.to_string())?;
        let week: Option<String> = transaction
            .query_row(
                "SELECT week_start FROM planner_overload_alert_tokens WHERE token_hash=?1",
                [digest(token)],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        transaction
            .execute(
                "DELETE FROM planner_overload_alert_tokens WHERE token_hash=?1",
                [digest(token)],
            )
            .map_err(|e| e.to_string())?;
        let allowed = self.enabled(crate::extensions::PLANNER)?
            && self.enabled(crate::extensions::SEMESTER)?
            && self.proactive_effective_settings()?.notifications_enabled;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(week.filter(|_| allowed))
    }
    /// Forgets every 과부하 주 alert click token. Startup, restore and
    /// turning off the planner, 학기 or proactive extension clear them.
    pub(crate) fn planner_overload_alert_invalidate_tokens(&self) -> Result<(), String> {
        self.connection
            .execute("DELETE FROM planner_overload_alert_tokens", [])
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

/// A server's core (PHASE8-PLAN §2.1, §2.6): for an account with a server,
/// the 과부하 주 check runs on its core only, and its alert goes to the
/// account's registered phones as push (`headless/alerts.rs`). The latch and
/// the day are the core's own; quiet hours and the rate limit are each
/// phone's, kept by the supervisor.
#[cfg(feature = "headless")]
impl Store {
    /// The account's server alerts and 과부하 주 check (`server_settings`) and
    /// the 계획 and 학기 extensions are on.
    fn server_overload_allowed(&self) -> Result<bool, String> {
        let settings = self.server_settings()?;
        Ok(settings.server_alerts
            && settings.overload_check
            && self.enabled(crate::extensions::PLANNER)?
            && self.enabled(crate::extensions::SEMESTER)?)
    }
    /// The day's check at `now`, as [`Store::planner_overload_check`] reads
    /// it, under the account's switches: the week to announce, or `None`.
    pub(crate) fn server_overload_check(
        &self,
        now: Instant,
    ) -> Result<Option<DueOverloadAlert>, String> {
        if !self.server_overload_allowed()? {
            return Ok(None);
        }
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let unit = Unit {
            connection: &transaction,
            clock: self.planner.clock.as_ref(),
            ids: self.planner.ids.as_ref(),
        };
        let Some(day) = day_due(&unit, now).map_err(message)? else {
            return Ok(None);
        };
        let (alert, failure) = match due_alert(&unit, day) {
            Ok(alert) => (alert, None),
            Err(error @ AppError::Domain(_)) => (None, Some(message(error))),
            Err(error) => return Err(message(error)),
        };
        if alert.is_none() {
            mark_checked(&transaction, day)?;
        }
        transaction.commit().map_err(|e| e.to_string())?;
        match failure {
            Some(failure) => Err(failure),
            None => Ok(alert),
        }
    }
    /// Latches the week and finishes the day once the supervisor took the
    /// alert, so the core never asks for it again.
    pub(crate) fn server_overload_alert_latch(
        &self,
        alert: &DueOverloadAlert,
    ) -> Result<(), String> {
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        if let Some(oldest) = alert.day.checked_add_days(-LATCH_KEEP_DAYS) {
            transaction
                .execute(
                    "DELETE FROM planner_overload_alerts WHERE week_start<?1",
                    [oldest.to_string()],
                )
                .map_err(|e| e.to_string())?;
        }
        transaction
            .execute(
                "INSERT OR IGNORE INTO planner_overload_alerts(week_start,level,sent_at)
                 VALUES(?1,?2,strftime('%Y-%m-%dT%H:%M:%fZ','now'))",
                params![alert.week_start.to_string(), alert.level.as_str()],
            )
            .map_err(|e| e.to_string())?;
        mark_checked(&transaction, alert.day)?;
        transaction.commit().map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests;
