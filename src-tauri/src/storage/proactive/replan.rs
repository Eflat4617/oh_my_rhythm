//! 다시 맞추기 detection and alerts (DECISIONS D5, D27, D34; PHASE3-PLAN
//! §2.7; SERVER-SPEC §6.5, §6.7.5). While the user's "다시 맞추기 제안
//! 자동으로 찾기" choice and the 계획 extension are on, a detection pass runs
//! the core's `detect_once` in one write transaction. A proposal it made is
//! announced once on this device while the 계획 and 알림·백그라운드
//! extensions, notifications and the "다시 맞추기 제안 알림" choice are on
//! (`planner_replan_alerts`, D19). A proposal held back by quiet hours or the
//! shared rate limit stays due until it expires or its plan moves on, and is
//! then dropped. A user's own request is never announced: the user is
//! looking at it.
use super::{advance_delivery_clock, delivery_attempt_count, MAX_DELIVERY_ATTEMPTS};
use crate::storage::Store;
use ohmydate_app::replan::{self, DetectionRun};
use ohmydate_app::{tasks, AppError, Unit};
use ohmydate_domain::{Id, Instant, ReplanProposal, ReplanProposalState, ReplanTriggerKind};
use ohmydate_store::{plans, replan as proposals, StoreError};
use rusqlite::{params, Connection, OptionalExtension};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

/// How many pending proposals a pass reads. Detection makes at most two a
/// day and each lives a day, so only a few are ever pending.
const MAX_PENDING: u32 = 100;
const MAX_TOKENS: i64 = 64;
/// How long a latch outlives its proposal's expiry, so a clock set back a
/// little does not announce the proposal again.
const LATCH_KEEP_MS: i64 = 24 * 60 * 60_000;

/// A detected proposal waiting to be announced, with the titles of the tasks
/// it affects that still exist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DueReplanAlert {
    pub proposal_id: String,
    pub kind: ReplanTriggerKind,
    pub titles: Vec<String>,
    pub expires_at: Instant,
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

/// Whether this device already announced the proposal.
fn latched(connection: &Connection, proposal: &Id) -> Result<bool, AppError> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM planner_replan_alerts WHERE proposal_id=?1)",
            [proposal.as_str()],
            |row| row.get(0),
        )
        .map_err(sql)
}
/// The proposal's alert, when it may go out at `now`: detection made it, it
/// is still pending and unexpired, and its plan is in force at the version it
/// was computed from (what `expire_stale` keeps pending; read here without
/// writing, so a pass every few seconds does not touch the planner's rows).
fn due_alert(
    unit: &Unit<'_>,
    in_force: &HashMap<Id, Id>,
    proposal: ReplanProposal,
    now: Instant,
) -> Result<Option<DueReplanAlert>, AppError> {
    if proposal.trigger.kind == ReplanTriggerKind::UserRequest
        || proposal.state != ReplanProposalState::Pending
        || proposal.expires_at <= now
        || in_force.get(&proposal.plan_id) != Some(&proposal.base_plan_version_id)
        || latched(unit.connection, &proposal.id)?
    {
        return Ok(None);
    }
    let mut titles = Vec::new();
    for task in &proposal.trigger.affected_task_ids {
        if let Some(task) = tasks::get(unit, task)? {
            titles.push(task.title);
        }
    }
    Ok(Some(DueReplanAlert {
        proposal_id: proposal.id.to_string(),
        kind: proposal.trigger.kind,
        titles,
        expires_at: proposal.expires_at,
    }))
}
/// The alerts due at `now`, oldest proposal first.
fn due_alerts(unit: &Unit<'_>, now: Instant) -> Result<Vec<DueReplanAlert>, AppError> {
    let in_force: HashMap<Id, Id> = plans::in_force(unit.connection)?
        .into_iter()
        .filter_map(|plan| plan.current_version_id.map(|version| (plan.id, version)))
        .collect();
    let mut due = Vec::new();
    for proposal in proposals::list(
        unit.connection,
        Some(ReplanProposalState::Pending),
        None,
        MAX_PENDING,
    )? {
        if let Some(alert) = due_alert(unit, &in_force, proposal, now)? {
            due.push(alert);
        }
    }
    // The list is newest first (UUIDv7 ids).
    due.reverse();
    Ok(due)
}

impl Store {
    /// The 계획 extension and the "다시 맞추기 제안 자동으로 찾기" choice are
    /// on. Detection writes proposals and sends nothing, so the 알림·백그라운드
    /// extension does not matter.
    pub(crate) fn planner_replan_detection_allowed(&self) -> Result<bool, String> {
        Ok(self.proactive_settings()?.replan_detection
            && self.enabled(crate::extensions::PLANNER)?)
    }
    /// One detection pass (SERVER-SPEC §6.7.5) in one write transaction at the
    /// planner clock's now, or `None` while detection is off. A failure of the
    /// data file rolls the whole pass back, expiry included.
    pub(crate) fn planner_detect_replans(&self) -> Result<Option<DetectionRun>, String> {
        if !self.planner_replan_detection_allowed()? {
            return Ok(None);
        }
        self.planner_write(replan::detect_once)
            .map(Some)
            .map_err(message)
    }
    /// The 계획 and 알림·백그라운드 extensions, notifications and the
    /// "다시 맞추기 제안 알림" choice are all on.
    fn replan_alerts_allowed(&self) -> Result<bool, String> {
        let settings = self.proactive_effective_settings()?;
        Ok(settings.notifications_enabled
            && settings.replan_alerts
            && self.enabled(crate::extensions::PLANNER)?)
    }
    /// The 다시 맞추기 alerts due at `now` (the planner clock), oldest first.
    pub(crate) fn planner_due_replan_alerts(
        &self,
        now: Instant,
    ) -> Result<Vec<DueReplanAlert>, String> {
        if !self.replan_alerts_allowed()? {
            return Ok(Vec::new());
        }
        self.planner_read(|unit| due_alerts(unit, now))
            .map_err(message)
    }
    /// The final check before the OS handoff, under the same Store boundary:
    /// rechecks the proposal, quiet hours and the shared rate limit, then
    /// records the attempt, the click token and the latch together. A
    /// proposal held back here stays due until it expires.
    pub(crate) fn planner_replan_alert_reserve(
        &self,
        proposal_id: &str,
        token: &str,
        now: Instant,
    ) -> Result<Option<DueReplanAlert>, String> {
        if !valid_token(token) {
            return Err("알림 활성화 정보가 올바르지 않습니다.".into());
        }
        if !self.replan_alerts_allowed()?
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
        let Some(alert) = due_alerts(&unit, now)
            .map_err(message)?
            .into_iter()
            .find(|alert| alert.proposal_id == proposal_id)
        else {
            return Ok(None);
        };
        let watermark = advance_delivery_clock(&transaction)?;
        transaction
            .execute(
                "DELETE FROM planner_replan_alert_tokens WHERE expires_at<=?1",
                [&watermark],
            )
            .map_err(|e| e.to_string())?;
        let tokens: i64 = transaction
            .query_row(
                "SELECT COUNT(*) FROM planner_replan_alert_tokens",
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
                "INSERT INTO planner_replan_alert_tokens(token_hash,proposal_id,expires_at,created_at)
                 VALUES(?1,?2,strftime('%Y-%m-%dT%H:%M:%fZ',?3,'+1800 seconds'),?3)",
                params![digest(token), alert.proposal_id, watermark],
            )
            .map_err(|e| e.to_string())?;
        // 다시 맞추기 alerts count toward the same window as todo and block
        // reminders.
        transaction
            .execute(
                "INSERT INTO calendar_reminder_attempts(attempted_at) VALUES(?1)",
                [&watermark],
            )
            .map_err(|e| e.to_string())?;
        transaction
            .execute(
                "DELETE FROM planner_replan_alerts WHERE expires_at<?1",
                [now.epoch_ms() - LATCH_KEEP_MS],
            )
            .map_err(|e| e.to_string())?;
        transaction
            .execute(
                "INSERT INTO planner_replan_alerts(proposal_id,expires_at,sent_at) VALUES(?1,?2,?3)",
                params![alert.proposal_id, alert.expires_at.epoch_ms(), watermark],
            )
            .map_err(|e| e.to_string())?;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(Some(alert))
    }
    /// A clicked 다시 맞추기 alert's one-use token: the proposal's id, for 오늘
    /// to open, or `None` when the token is unknown, expired or used, or the
    /// planner or notifications were turned off since. The proposal itself
    /// may have expired since; opening it says so.
    pub(crate) fn planner_replan_alert_consume(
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
                "DELETE FROM planner_replan_alert_tokens WHERE expires_at<=?1",
                [&watermark],
            )
            .map_err(|e| e.to_string())?;
        let proposal: Option<String> = transaction
            .query_row(
                "SELECT proposal_id FROM planner_replan_alert_tokens WHERE token_hash=?1",
                [digest(token)],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        transaction
            .execute(
                "DELETE FROM planner_replan_alert_tokens WHERE token_hash=?1",
                [digest(token)],
            )
            .map_err(|e| e.to_string())?;
        let allowed = self.enabled(crate::extensions::PLANNER)?
            && self.proactive_effective_settings()?.notifications_enabled;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(proposal.filter(|_| allowed))
    }
    /// Forgets every 다시 맞추기 alert click token. Startup, restore and
    /// turning off the planner or proactive extension clear them.
    pub(crate) fn planner_replan_alert_invalidate_tokens(&self) -> Result<(), String> {
        self.connection
            .execute("DELETE FROM planner_replan_alert_tokens", [])
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

/// A server's core (PHASE8-PLAN §2.1, §2.6): for an account with a server,
/// detection runs on its core only, and its alerts go to the account's
/// registered phones as push (`headless/alerts.rs`). The core is a device:
/// its latch is its own `planner_replan_alerts`. Quiet hours and the rate
/// limit are each phone's, kept by the supervisor, so nothing here reads
/// them.
#[cfg(feature = "headless")]
impl Store {
    /// The account's "다시 맞추기 제안 자동으로 찾기" (`server_settings`) and
    /// the 계획 extension are on.
    pub(crate) fn server_replan_detection_allowed(&self) -> Result<bool, String> {
        Ok(self.server_settings()?.replan_detection && self.enabled(crate::extensions::PLANNER)?)
    }
    /// One detection pass, as [`Store::planner_detect_replans`], under the
    /// account's switch; `None` while it is off.
    pub(crate) fn server_detect_replans(&self) -> Result<Option<DetectionRun>, String> {
        if !self.server_replan_detection_allowed()? {
            return Ok(None);
        }
        self.planner_write(replan::detect_once)
            .map(Some)
            .map_err(message)
    }
    /// The 다시 맞추기 alerts for the account's phones at `now`, oldest
    /// first: a device's ([`Store::planner_due_replan_alerts`]) while the
    /// account's server alerts and the 계획 extension are on.
    pub(crate) fn server_due_replan_alerts(
        &self,
        now: Instant,
    ) -> Result<Vec<DueReplanAlert>, String> {
        if !self.server_settings()?.server_alerts || !self.enabled(crate::extensions::PLANNER)? {
            return Ok(Vec::new());
        }
        self.planner_read(|unit| due_alerts(unit, now))
            .map_err(message)
    }
    /// Latches the proposal's alert once the supervisor took it, so the core
    /// never asks for it again.
    pub(crate) fn server_replan_alert_latch(
        &self,
        alert: &DueReplanAlert,
        now: Instant,
    ) -> Result<(), String> {
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        transaction
            .execute(
                "DELETE FROM planner_replan_alerts WHERE expires_at<?1",
                [now.epoch_ms() - LATCH_KEEP_MS],
            )
            .map_err(|e| e.to_string())?;
        transaction
            .execute(
                "INSERT OR IGNORE INTO planner_replan_alerts(proposal_id,expires_at,sent_at)
                 VALUES(?1,?2,strftime('%Y-%m-%dT%H:%M:%fZ','now'))",
                params![alert.proposal_id, alert.expires_at.epoch_ms()],
            )
            .map_err(|e| e.to_string())?;
        transaction.commit().map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests;
