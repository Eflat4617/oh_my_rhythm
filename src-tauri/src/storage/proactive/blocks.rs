//! Block reminders (DECISIONS D5, D20; PHASE2-PLAN §2.9; SERVER-SPEC §6.5).
//! A block of an approved plan is due from ten minutes before its start until
//! it starts, while the 계획 and 알림·백그라운드 extensions, notifications and
//! the user's "블록 시작 전 알림" choice are on. Only a block still `planned`,
//! of a task not done and with no focus session on it, is announced: a block
//! finished early or already being worked on needs no reminder. This device
//! announces each block and start once (`planner_block_reminders`, D19); a
//! block held back by quiet hours or the shared rate limit stays due until it
//! starts and is then dropped, never sent late.
use super::{advance_delivery_clock, delivery_attempt_count, MAX_DELIVERY_ATTEMPTS};
use crate::storage::Store;
use ohmydate_app::{tasks, AppError, Unit};
use ohmydate_domain::{BlockStatus, Id, Instant, ScheduleBlock, TaskStatus};
use ohmydate_store::{blocks, StoreError};
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};

/// How long before its start a block is announced.
pub(crate) const BLOCK_REMINDER_LEAD_MS: i64 = 10 * 60_000;
/// Blocks in force never overlap, so ten minutes hold only a few.
const MAX_DUE: u32 = 20;
const MAX_TOKENS: i64 = 64;
/// How long a latch outlives its block's start, so a clock set back a little
/// does not announce the block again.
const LATCH_KEEP_MS: i64 = 24 * 60 * 60_000;

/// A block about to start, with its task's title.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DueBlockReminder {
    pub block_id: String,
    pub title: String,
    pub start_at: Instant,
    pub end_at: Instant,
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

/// Whether this device already announced the block for this start.
fn latched(connection: &Connection, block: &ScheduleBlock) -> Result<bool, AppError> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM planner_block_reminders WHERE block_id=?1 AND start_at=?2)",
            params![block.id.as_str(), block.start_at.epoch_ms()],
            |row| row.get(0),
        )
        .map_err(sql)
}
/// Whether a focus session runs or waits paused on the block.
fn in_focus(connection: &Connection, block: &Id) -> Result<bool, AppError> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM work_session WHERE block_id=?1
               AND state IN ('active','paused') AND deleted_at IS NULL)",
            [block.as_str()],
            |row| row.get(0),
        )
        .map_err(sql)
}
/// The block's reminder, when it may go out at `now`: the block starts after
/// `now` and at most ten minutes later.
fn due_reminder(
    unit: &Unit<'_>,
    block: &ScheduleBlock,
    now: Instant,
) -> Result<Option<DueBlockReminder>, AppError> {
    let ahead = block.start_at.epoch_ms() - now.epoch_ms();
    if block.status != BlockStatus::Planned || !(1..=BLOCK_REMINDER_LEAD_MS).contains(&ahead) {
        return Ok(None);
    }
    let Some(task) =
        tasks::get(unit, &block.task_id)?.filter(|task| task.status != TaskStatus::Done)
    else {
        return Ok(None);
    };
    if latched(unit.connection, block)? || in_focus(unit.connection, &block.id)? {
        return Ok(None);
    }
    Ok(Some(DueBlockReminder {
        block_id: block.id.to_string(),
        title: task.title,
        start_at: block.start_at,
        end_at: block.end_at,
    }))
}
/// A block whose reminder Android hands to the OS ahead of time
/// (`proactive::android`): the conditions of `due_reminder` without its
/// ten-minute window and this device's latch.
#[cfg(any(target_os = "android", test))]
fn upcoming_reminder(
    unit: &Unit<'_>,
    block: &ScheduleBlock,
) -> Result<Option<DueBlockReminder>, AppError> {
    if block.status != BlockStatus::Planned {
        return Ok(None);
    }
    let Some(task) =
        tasks::get(unit, &block.task_id)?.filter(|task| task.status != TaskStatus::Done)
    else {
        return Ok(None);
    };
    if in_focus(unit.connection, &block.id)? {
        return Ok(None);
    }
    Ok(Some(DueBlockReminder {
        block_id: block.id.to_string(),
        title: task.title,
        start_at: block.start_at,
        end_at: block.end_at,
    }))
}
/// The reminders due at `now`, soonest block first. Blocks in force are those
/// not superseded, of a live version of a live plan (`blocks::list_window`).
fn due_reminders(unit: &Unit<'_>, now: Instant) -> Result<Vec<DueBlockReminder>, AppError> {
    let Some(until) = now.checked_add_ms(BLOCK_REMINDER_LEAD_MS + 1) else {
        return Ok(Vec::new());
    };
    let mut due = Vec::new();
    for block in blocks::list_window(unit.connection, now, until, None, MAX_DUE)? {
        if let Some(reminder) = due_reminder(unit, &block, now)? {
            due.push(reminder);
        }
    }
    Ok(due)
}

impl Store {
    /// The planner and 알림·백그라운드 extensions, notifications and the
    /// "블록 시작 전 알림" choice are all on.
    fn block_reminders_allowed(&self) -> Result<bool, String> {
        let settings = self.proactive_effective_settings()?;
        Ok(settings.notifications_enabled
            && settings.block_reminders
            && self.enabled(crate::extensions::PLANNER)?)
    }
    /// Block reminders due at `now` (the planner clock), soonest first.
    pub(crate) fn planner_due_block_reminders(
        &self,
        now: Instant,
    ) -> Result<Vec<DueBlockReminder>, String> {
        if !self.block_reminders_allowed()? {
            return Ok(Vec::new());
        }
        self.planner_read(|unit| due_reminders(unit, now))
            .map_err(message)
    }
    /// The final check before the OS handoff, under the same Store boundary:
    /// rechecks the block, quiet hours and the shared rate limit, then records
    /// the attempt, the click token and the latch together. A block held back
    /// here stays due until it starts.
    pub(crate) fn planner_block_reminder_reserve(
        &self,
        block_id: &str,
        token: &str,
        now: Instant,
    ) -> Result<Option<DueBlockReminder>, String> {
        if !valid_token(token) {
            return Err("알림 활성화 정보가 올바르지 않습니다.".into());
        }
        if !self.block_reminders_allowed()?
            || self
                .proactive_effective_settings()?
                .quiet_hours
                .contains(self.proactive_local_minutes()?)
        {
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
        let Some(reminder) = due_reminders(&unit, now)
            .map_err(message)?
            .into_iter()
            .find(|reminder| reminder.block_id == block_id)
        else {
            return Ok(None);
        };
        let watermark = advance_delivery_clock(&transaction)?;
        transaction
            .execute(
                "DELETE FROM planner_block_reminder_tokens WHERE expires_at<=?1",
                [&watermark],
            )
            .map_err(|e| e.to_string())?;
        let tokens: i64 = transaction
            .query_row(
                "SELECT COUNT(*) FROM planner_block_reminder_tokens",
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
        transaction
            .execute(
                "INSERT INTO planner_block_reminder_tokens(token_hash,block_id,expires_at,created_at)
                 VALUES(?1,?2,strftime('%Y-%m-%dT%H:%M:%fZ',?3,'+1800 seconds'),?3)",
                params![digest(token), reminder.block_id, watermark],
            )
            .map_err(|e| e.to_string())?;
        // Block reminders count toward the same window as todo reminders.
        transaction
            .execute(
                "INSERT INTO calendar_reminder_attempts(attempted_at) VALUES(?1)",
                [&watermark],
            )
            .map_err(|e| e.to_string())?;
        transaction
            .execute(
                "DELETE FROM planner_block_reminders WHERE start_at<?1",
                [now.epoch_ms() - LATCH_KEEP_MS],
            )
            .map_err(|e| e.to_string())?;
        transaction
            .execute(
                "INSERT INTO planner_block_reminders(block_id,start_at,sent_at) VALUES(?1,?2,?3)",
                params![reminder.block_id, reminder.start_at.epoch_ms(), watermark],
            )
            .map_err(|e| e.to_string())?;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(Some(reminder))
    }
    /// A clicked block reminder's one-use token: the block's id, for 오늘 to
    /// open, or `None` when the token is unknown, expired or used, or the
    /// planner or notifications were turned off since. The block itself may
    /// have moved since; 오늘 shows where it is now.
    pub(crate) fn planner_block_reminder_consume(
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
                "DELETE FROM planner_block_reminder_tokens WHERE expires_at<=?1",
                [&watermark],
            )
            .map_err(|e| e.to_string())?;
        let block: Option<String> = transaction
            .query_row(
                "SELECT block_id FROM planner_block_reminder_tokens WHERE token_hash=?1",
                [digest(token)],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        transaction
            .execute(
                "DELETE FROM planner_block_reminder_tokens WHERE token_hash=?1",
                [digest(token)],
            )
            .map_err(|e| e.to_string())?;
        let allowed = self.enabled(crate::extensions::PLANNER)?
            && self.proactive_effective_settings()?.notifications_enabled;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(block.filter(|_| allowed))
    }
    /// Forgets every block reminder click token. Startup, restore and turning
    /// off the planner or proactive extension clear them.
    pub(crate) fn planner_block_reminder_invalidate_tokens(&self) -> Result<(), String> {
        self.connection
            .execute("DELETE FROM planner_block_reminder_tokens", [])
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

/// Android hands block reminders to the OS ahead of time (PHASE6-PLAN §2.4,
/// `proactive::android`).
#[cfg(any(target_os = "android", test))]
impl Store {
    /// Blocks in force that start after `from` and at most at `until` and
    /// still need a reminder, soonest first, whether or not this device
    /// latched them: the OS keeps what it was given, so the plan is the same
    /// on every pass. Empty while block reminders are off.
    pub(crate) fn planner_upcoming_block_reminders(
        &self,
        from: Instant,
        until: Instant,
    ) -> Result<Vec<DueBlockReminder>, String> {
        if !self.block_reminders_allowed()? {
            return Ok(Vec::new());
        }
        self.planner_read(|unit| {
            let mut upcoming = Vec::new();
            for block in blocks::list_window(unit.connection, from, until, None, MAX_UPCOMING)? {
                let start = block.start_at.epoch_ms();
                if start <= from.epoch_ms() || start > until.epoch_ms() {
                    continue;
                }
                if let Some(reminder) = upcoming_reminder(unit, &block)? {
                    upcoming.push(reminder);
                }
            }
            Ok(upcoming)
        })
        .map_err(message)
    }
    /// Records that this device handed the block's reminder for this start to
    /// the OS, as a send does: the pass that sends due reminders
    /// (`planner_due_block_reminders`) then leaves it to the OS, so it never
    /// comes twice. No attempt or token: the OS shows it later.
    pub(crate) fn planner_block_reminder_latch(
        &self,
        block_id: &str,
        start_at: Instant,
        now: Instant,
    ) -> Result<(), String> {
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let watermark = advance_delivery_clock(&transaction)?;
        transaction
            .execute(
                "DELETE FROM planner_block_reminders WHERE start_at<?1",
                [now.epoch_ms() - LATCH_KEEP_MS],
            )
            .map_err(|e| e.to_string())?;
        transaction
            .execute(
                "INSERT OR IGNORE INTO planner_block_reminders(block_id,start_at,sent_at)
                 VALUES(?1,?2,?3)",
                params![block_id, start_at.epoch_ms(), watermark],
            )
            .map_err(|e| e.to_string())?;
        transaction.commit().map_err(|e| e.to_string())
    }
    /// The block a tapped Android reminder names, for 오늘, while the planner
    /// and notifications are still on (the scheduled reminder carries no
    /// one-use token: it outlives the process, whose start clears tokens).
    pub(crate) fn planner_block_reminder_target(
        &self,
        block_id: &str,
    ) -> Result<Option<String>, String> {
        let Some(id) = Id::parse(block_id) else {
            return Ok(None);
        };
        let allowed = self.enabled(crate::extensions::PLANNER)?
            && self.proactive_effective_settings()?.notifications_enabled;
        Ok(allowed.then(|| id.to_string()))
    }
}

/// Blocks a week ahead fit in this many rows.
#[cfg(any(target_os = "android", test))]
const MAX_UPCOMING: u32 = 512;

#[cfg(test)]
mod tests;
