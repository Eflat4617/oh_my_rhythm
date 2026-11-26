use super::Store;
use rusqlite::{
    params,
    types::{FromSql, FromSqlError, FromSqlResult, ToSqlOutput, ValueRef},
    Connection, OptionalExtension, Row, ToSql,
};
use serde::{Deserialize, Serialize};

mod blocks;
mod model;
mod overload;
mod replan;
mod tasks;
pub(crate) use blocks::DueBlockReminder;
#[cfg(any(target_os = "android", test))]
pub(crate) use blocks::BLOCK_REMINDER_LEAD_MS;
pub use model::*;
#[cfg(test)]
pub(crate) use overload::OVERLOAD_WEEKS;
pub(crate) use overload::{DueOverloadAlert, OverloadChoice};
pub(crate) use replan::DueReplanAlert;

// Proactive state is deliberately opt-in. Every default here keeps Rhythm in
// the foreground: no autostart, no hidden window, no background collection and
// no notifications. Notice content is never copied; events reference
// documents/document_revisions and every method releases its transaction
// before returning.
const NOW: &str = "strftime('%Y-%m-%dT%H:%M:%fZ','now')";
const MIN_SCHEDULER_INTERVAL: u32 = 15;
const MAX_SCHEDULER_INTERVAL: u32 = 720;
const MIN_SCHEDULER_RETRY: u32 = 5;
const MAX_SCHEDULER_RETRY: u32 = 120;
const MIN_TASK_INTERVAL: u32 = 5;
const MAX_TASK_INTERVAL: u32 = 1440;
const DEFAULT_QUIET_START: u32 = 22 * 60;
const DEFAULT_QUIET_END: u32 = 7 * 60;
pub(crate) const MAX_DELIVERY_ATTEMPTS: u32 = 3;
const DELIVERY_CLAIM_LEASE_MINUTES: u32 = 5;
const MAX_FAILURE_DELAY_MINUTES: i64 = 240;
const HISTORY_LIMIT: i64 = 200;
const MAX_HISTORY_QUERY: usize = 200;
const MAX_DUE_EVENTS: usize = 100;
const MAX_CANDIDATES: usize = 200;
const MAX_RATE_WINDOW_SECONDS: u64 = 7 * 24 * 60 * 60;
const MAX_DUE_TASKS: i64 = 50;
const MAX_TASKS_QUERY: i64 = 500;
const MAX_REASON_CHARS: usize = 200;
const MAX_ERROR_CHARS: usize = 500;
const MAX_TASK_ID_CHARS: usize = 128;

/// Advance the persisted rate-window clock monotonically, then discard rows
/// older than every supported query window. A wall-clock rollback therefore
/// pauses aging instead of resurrecting deleted attempts.
pub(crate) fn advance_delivery_clock(connection: &Connection) -> Result<String, String> {
    connection
        .execute(
            &format!(
                "INSERT INTO proactive_delivery_clock(id,max_observed_at) VALUES(1,{NOW})
                 ON CONFLICT(id) DO UPDATE SET
                   max_observed_at=MAX(proactive_delivery_clock.max_observed_at,
                                       excluded.max_observed_at)"
            ),
            [],
        )
        .map_err(|e| e.to_string())?;
    let watermark: String = connection
        .query_row(
            "SELECT max_observed_at FROM proactive_delivery_clock WHERE id=1",
            [],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    connection
        .execute(
            "DELETE FROM proactive_delivery_attempts
             WHERE attempted_at<strftime('%Y-%m-%dT%H:%M:%fZ',?1,'-604800 seconds')",
            [&watermark],
        )
        .map_err(|e| e.to_string())?;
    for table in ["studium_alert_attempts", "calendar_reminder_attempts"] {
        connection
            .execute(
                &format!("DELETE FROM {table} WHERE attempted_at<strftime('%Y-%m-%dT%H:%M:%fZ',?1,'-604800 seconds')"),
                [&watermark],
            )
            .map_err(|e| e.to_string())?;
    }
    Ok(watermark)
}

pub(crate) fn delivery_attempt_count(
    connection: &Connection,
    watermark: &str,
    seconds: u64,
) -> Result<i64, String> {
    connection
        .query_row(
            "SELECT COUNT(*) FROM (
           SELECT attempted_at FROM proactive_delivery_attempts
           UNION ALL SELECT attempted_at FROM studium_alert_attempts
           UNION ALL SELECT attempted_at FROM calendar_reminder_attempts
         ) WHERE attempted_at>=strftime('%Y-%m-%dT%H:%M:%fZ',?1,'-'||?2||' seconds')",
            params![watermark, seconds as i64],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())
}

const SETTINGS_COLUMNS: &str = "close_to_background,launch_at_login,start_hidden,\
scheduler_enabled,scheduler_paused,scheduler_interval_minutes,scheduler_retry_minutes,\
notifications_enabled,notification_sensitivity,quiet_hours_enabled,\
quiet_hours_start_minutes,quiet_hours_end_minutes,updated_at,block_reminders,\
replan_detection,replan_alerts";
const TASK_COLUMNS: &str = "task_id,interval_minutes,enabled,next_run_at,last_run_at,\
last_outcome,consecutive_failures,last_error,created_at,updated_at";
const EVENT_COLUMNS: &str = "id,document_id,revision_id,event_type,state,attempt_count,\
claimed_at,last_attempt_at,deferred_until,delivered_at,error,reason,created_at,updated_at";
const HISTORY_COLUMNS: &str = "e.id,e.document_id,e.revision_id,e.event_type,e.state,\
e.attempt_count,e.claimed_at,e.last_attempt_at,e.deferred_until,e.delivered_at,e.error,\
e.reason,e.created_at,e.updated_at,r.title,d.category,d.source_id";
const TERMINAL_STATES_SQL: &str = "'attempted','delivered','suppressed','failed'";

fn parse_clock(value: &str) -> Option<u16> {
    let (hour, minute) = value.trim().split_once(':')?;
    if hour.is_empty()
        || hour.len() > 2
        || minute.len() != 2
        || !hour.chars().all(|c| c.is_ascii_digit())
        || !minute.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let hour: u16 = hour.parse().ok()?;
    let minute: u16 = minute.parse().ok()?;
    (hour < 24 && minute < 60).then_some(hour * 60 + minute)
}

fn format_clock(minutes: u16) -> String {
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

fn settings_row(row: &Row<'_>) -> rusqlite::Result<ProactiveSettings> {
    Ok(ProactiveSettings {
        close_to_background: row.get(0)?,
        launch_at_login: row.get(1)?,
        start_hidden: row.get(2)?,
        scheduler_enabled: row.get(3)?,
        scheduler_paused: row.get(4)?,
        scheduler_interval_minutes: row.get::<_, i64>(5)? as u32,
        scheduler_retry_minutes: row.get::<_, i64>(6)? as u32,
        notifications_enabled: row.get(7)?,
        notification_sensitivity: row.get(8)?,
        quiet_hours: QuietHours {
            enabled: row.get(9)?,
            start: format_clock(row.get::<_, i64>(10)? as u16),
            end: format_clock(row.get::<_, i64>(11)? as u16),
        },
        block_reminders: row.get(13)?,
        replan_detection: row.get(14)?,
        replan_alerts: row.get(15)?,
        updated_at: row.get(12)?,
    })
}

fn read_settings(connection: &Connection) -> Result<ProactiveSettings, String> {
    connection
        .query_row(
            &format!("SELECT {SETTINGS_COLUMNS} FROM proactive_settings WHERE id=1"),
            [],
            settings_row,
        )
        .map_err(|e| e.to_string())
}

fn event_row_at(row: &Row<'_>, base: usize) -> rusqlite::Result<ProactiveEvent> {
    Ok(ProactiveEvent {
        id: row.get(base)?,
        document_id: row.get(base + 1)?,
        revision_id: row.get(base + 2)?,
        event_type: row.get(base + 3)?,
        state: row.get(base + 4)?,
        attempt_count: row.get::<_, i64>(base + 5)? as u32,
        claimed_at: row.get(base + 6)?,
        last_attempt_at: row.get(base + 7)?,
        deferred_until: row.get(base + 8)?,
        delivered_at: row.get(base + 9)?,
        error: row.get(base + 10)?,
        reason: row.get(base + 11)?,
        created_at: row.get(base + 12)?,
        updated_at: row.get(base + 13)?,
    })
}

fn event_row(row: &Row<'_>) -> rusqlite::Result<ProactiveEvent> {
    event_row_at(row, 0)
}

fn candidate_row(row: &Row<'_>) -> rusqlite::Result<ProactiveCandidate> {
    Ok(ProactiveCandidate {
        document_id: row.get(0)?,
        revision_id: row.get(1)?,
        event_type: row.get(2)?,
        title: row.get(3)?,
        source_id: row.get(4)?,
        source_name: row.get(5)?,
        category: row.get(6)?,
        published_at: row.get(7)?,
        collected_at: row.get(8)?,
        historical: row.get(9)?,
        source_active: row.get(10)?,
    })
}

fn event_by_id(connection: &Connection, id: i64) -> Result<ProactiveEvent, String> {
    match connection
        .query_row(
            &format!("SELECT {EVENT_COLUMNS} FROM proactive_events WHERE id=?1"),
            [id],
            event_row,
        )
        .optional()
        .map_err(|e| e.to_string())?
    {
        Some(event) => Ok(event),
        None => Err("알림 기록을 찾을 수 없습니다.".into()),
    }
}

/// Keeps terminal history bounded. Dedupe lives in proactive_dedupe, so this
/// never makes an already-notified revision eligible again.
fn prune_history(connection: &Connection) -> Result<(), String> {
    connection
        .execute(
            &format!(
                "DELETE FROM proactive_events
                 WHERE state IN ({TERMINAL_STATES_SQL})
                   AND id NOT IN (
                     SELECT id FROM proactive_events
                     WHERE state IN ({TERMINAL_STATES_SQL})
                     ORDER BY updated_at DESC,id DESC LIMIT ?1
                   )"
            ),
            [HISTORY_LIMIT],
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub(super) fn advance_baseline(connection: &Connection) -> Result<(), String> {
    connection
        .execute(
            "UPDATE proactive_baseline
             SET baseline_revision_id=MAX(
                 baseline_revision_id,
                 COALESCE((SELECT MAX(id) FROM document_revisions),0)
             )
             WHERE id=1",
            [],
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}

impl Store {
    pub fn proactive_settings(&self) -> Result<ProactiveSettings, String> {
        read_settings(&self.connection)
    }

    /// The settings background work obeys. With the 알림·백그라운드 extension
    /// off the stored choices are kept, but nothing runs on its own and closing
    /// the window quits.
    pub fn proactive_effective_settings(&self) -> Result<ProactiveSettings, String> {
        let mut settings = read_settings(&self.connection)?;
        if !self.enabled(crate::extensions::PROACTIVE)? {
            settings.scheduler_enabled = false;
            settings.notifications_enabled = false;
            settings.close_to_background = false;
            settings.start_hidden = false;
        }
        Ok(settings)
    }

    /// Full validated replacement. The first enable of either the scheduler or
    /// notifications also advances the notification baseline in the same
    /// transaction, so notices archived before opt-in are never replayed.
    pub fn proactive_save_settings(
        &self,
        settings: &ProactiveSettings,
    ) -> Result<ProactiveSettings, String> {
        if (settings.scheduler_interval_minutes != 0
            && !(MIN_SCHEDULER_INTERVAL..=MAX_SCHEDULER_INTERVAL)
                .contains(&settings.scheduler_interval_minutes))
            || !(MIN_SCHEDULER_RETRY..=MAX_SCHEDULER_RETRY)
                .contains(&settings.scheduler_retry_minutes)
        {
            return Err("스케줄 간격을 확인해 주세요.".into());
        }
        let start = parse_clock(&settings.quiet_hours.start)
            .ok_or_else(|| "조용한 시간 시작을 확인해 주세요.".to_string())?;
        let end = parse_clock(&settings.quiet_hours.end)
            .ok_or_else(|| "조용한 시간 종료를 확인해 주세요.".to_string())?;
        if settings.quiet_hours.enabled && start == end {
            return Err("조용한 시간의 시작과 종료가 같을 수 없습니다.".into());
        }
        let start = settings.quiet_hours.start.trim();
        let end = settings.quiet_hours.end.trim();
        let start = parse_clock(start).unwrap_or(DEFAULT_QUIET_START as u16);
        let end = parse_clock(end).unwrap_or(DEFAULT_QUIET_END as u16);
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let (
            was_scheduler_enabled,
            was_notifications_enabled,
            old_quiet_enabled,
            old_quiet_start,
            old_quiet_end,
        ): (bool, bool, bool, i64, i64) = transaction
            .query_row(
                "SELECT scheduler_enabled,notifications_enabled,quiet_hours_enabled,
                        quiet_hours_start_minutes,quiet_hours_end_minutes
                 FROM proactive_settings WHERE id=1",
                [],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .map_err(|e| e.to_string())?;
        let quiet_hours_changed = (old_quiet_enabled, old_quiet_start, old_quiet_end)
            != (
                settings.quiet_hours.enabled,
                i64::from(start),
                i64::from(end),
            );
        transaction
            .execute(
                &format!(
                    "UPDATE proactive_settings SET
                     close_to_background=?1,launch_at_login=?2,start_hidden=?3,
                     scheduler_enabled=?4,scheduler_paused=?5,
                     scheduler_interval_minutes=?6,scheduler_retry_minutes=?7,
                     notifications_enabled=?8,notification_sensitivity=?9,
                     quiet_hours_enabled=?10,quiet_hours_start_minutes=?11,
                     quiet_hours_end_minutes=?12,block_reminders=?13,replan_detection=?14,
                     replan_alerts=?15,updated_at={NOW}
                     WHERE id=1"
                ),
                params![
                    settings.close_to_background,
                    settings.launch_at_login,
                    settings.start_hidden,
                    settings.scheduler_enabled,
                    settings.scheduler_paused,
                    settings.scheduler_interval_minutes as i64,
                    settings.scheduler_retry_minutes as i64,
                    settings.notifications_enabled,
                    settings.notification_sensitivity,
                    settings.quiet_hours.enabled,
                    start as i64,
                    end as i64,
                    settings.block_reminders,
                    settings.replan_detection,
                    settings.replan_alerts,
                ],
            )
            .map_err(|e| e.to_string())?;
        if quiet_hours_changed {
            transaction
                .execute(
                    "UPDATE proactive_events SET deferred_until=NULL,updated_at=strftime(
                         '%Y-%m-%dT%H:%M:%fZ','now'
                     )
                     WHERE state='deferred'
                       AND reason='조용한 시간에는 알림을 보내지 않습니다.'",
                    [],
                )
                .map_err(|e| e.to_string())?;
        }
        if was_notifications_enabled && !settings.notifications_enabled {
            transaction
                .execute("DELETE FROM studium_alert_tokens", [])
                .map_err(|e| e.to_string())?;
        }
        if (!was_scheduler_enabled && settings.scheduler_enabled)
            || (!was_notifications_enabled && settings.notifications_enabled)
        {
            advance_baseline(&transaction)?;
        }
        transaction.commit().map_err(|e| e.to_string())?;
        read_settings(&self.connection)
    }

    #[cfg(test)]
    pub fn proactive_baseline(&self) -> Result<i64, String> {
        self.connection
            .query_row(
                "SELECT baseline_revision_id FROM proactive_baseline WHERE id=1",
                [],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())
    }

    /// Current local wall-clock minute since midnight, evaluated by SQLite so
    /// quiet-hours checks use the machine's local timezone. Pair with
    /// `QuietHours::contains`.
    pub fn proactive_local_minutes(&self) -> Result<u16, String> {
        let minutes: i64 = self
            .connection
            .query_row(
                "SELECT CAST(strftime('%H','now','localtime') AS INTEGER)*60
                      + CAST(strftime('%M','now','localtime') AS INTEGER)",
                [],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        u16::try_from(minutes).map_err(|_| "현재 시각을 확인할 수 없습니다.".into())
    }

    /// Test helper for advancing the baseline outside the settings opt-in path.
    #[cfg(test)]
    pub fn proactive_establish_baseline(&self) -> Result<i64, String> {
        advance_baseline(&self.connection)?;
        self.proactive_baseline()
    }

    /// Atomically records an eligible identity as pending. Delivery attempts
    /// begin only when `proactive_claim_due_event` hands it to the caller.
    pub fn proactive_claim_event(&self, key: &ProactiveEventKey) -> Result<ProactiveClaim, String> {
        if key.document_id <= 0 || key.revision_id <= 0 {
            return Err("알림 대상을 확인해 주세요.".into());
        }
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let historical: Option<bool> = transaction
            .query_row(
                "SELECT historical FROM documents WHERE id=?1",
                [key.document_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some(historical) = historical else {
            return Err("공지를 찾을 수 없습니다.".into());
        };
        let revision: Option<i64> = transaction
            .query_row(
                "SELECT id FROM document_revisions WHERE id=?1 AND document_id=?2",
                params![key.revision_id, key.document_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if revision.is_none() {
            return Err("공지 수정본을 찾을 수 없습니다.".into());
        }
        let baseline: i64 = transaction
            .query_row(
                "SELECT baseline_revision_id FROM proactive_baseline WHERE id=1",
                [],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        if key.revision_id <= baseline {
            return Ok(ProactiveClaim::Baseline {
                revision_id: key.revision_id,
                baseline_revision_id: baseline,
            });
        }
        if historical && key.event_type == ProactiveEventKind::New {
            return Ok(ProactiveClaim::Historical {
                document_id: key.document_id,
            });
        }
        let inserted = transaction
            .execute(
                "INSERT OR IGNORE INTO proactive_dedupe(document_id,revision_id,event_type)
                 VALUES(?1,?2,?3)",
                params![key.document_id, key.revision_id, key.event_type],
            )
            .map_err(|e| e.to_string())?;
        if inserted == 0 {
            let previous_event_id: Option<i64> = transaction
                .query_row(
                    "SELECT id FROM proactive_events
                     WHERE document_id=?1 AND revision_id=?2 AND event_type=?3",
                    params![key.document_id, key.revision_id, key.event_type],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            return Ok(ProactiveClaim::Duplicate { previous_event_id });
        }
        transaction
            .execute(
                "INSERT INTO proactive_events(
                     document_id,revision_id,event_type,state,attempt_count
                 ) VALUES(?1,?2,?3,'pending',0)",
                params![key.document_id, key.revision_id, key.event_type],
            )
            .map_err(|e| e.to_string())?;
        let event_id = transaction.last_insert_rowid();
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(ProactiveClaim::Claimed {
            event_id,
            attempt_count: 0,
        })
    }

    /// Settles a candidate of an inactive source (an unsubscribed board, an
    /// extension that is off, a notice in 휴지통) with a dedupe row only. The
    /// feed mirrors every board, so a suppressed event for each would crowd
    /// real decisions out of the bounded history; the dedupe row still keeps
    /// the revision from replaying once the source is active again.
    pub fn proactive_pass_inactive(&self, key: &ProactiveEventKey) -> Result<(), String> {
        self.connection
            .execute(
                "INSERT OR IGNORE INTO proactive_dedupe(document_id,revision_id,event_type)
                 VALUES(?1,?2,?3)",
                params![key.document_id, key.revision_id, key.event_type],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    #[cfg(test)]
    pub fn proactive_event(&self, id: i64) -> Result<ProactiveEvent, String> {
        event_by_id(&self.connection, id)
    }

    /// Bounded discovery of notification-worthy revisions, oldest first.
    /// Excludes revisions at/below the baseline, historical document creation
    /// (New), unsubscribed or extension-disabled sources and identities already
    /// in the dedupe ledger; revisions whose title and body match the immediate
    /// predecessor are meta-only and skipped. Historical post-baseline revisions
    /// are eligible. A feed revision not yet opened (no original) holds only
    /// the 320-character excerpt (`rhythm_feed::EXCERPT_CHARS`), so beside one
    /// the bodies compare by `body_hash`, or by excerpt when a revision
    /// predates it.
    pub fn proactive_candidates(&self, limit: usize) -> Result<Vec<ProactiveCandidate>, String> {
        candidates_after(&self.connection, limit, 0)
    }

    /// Title/source metadata for one recorded event, so a restart can render
    /// the notification without re-querying the archive itself.
    pub fn proactive_event_candidate(&self, id: i64) -> Result<ProactiveCandidate, String> {
        match self
            .connection
            .query_row(
                concat!("SELECT e.document_id,e.revision_id,e.event_type,r.title,d.source_id,
                        ", source_label!(), ",d.category,d.published_at,r.collected_at,d.historical,
                        CASE WHEN s.supported=1 AND s.subscribed=1 AND NOT EXISTS(SELECT 1 FROM trashed_documents trash WHERE trash.document_id=d.id) AND (
                          NOT EXISTS(SELECT 1 FROM source_extensions se WHERE se.source_id=s.id)
                          OR EXISTS(
                            SELECT 1 FROM source_extensions se
                            JOIN extension_preferences ep ON ep.extension_id=se.extension_id
                            WHERE se.source_id=s.id AND ep.enabled=1
                          )
                        ) THEN 1 ELSE 0 END
                 FROM proactive_events e
                 JOIN documents d ON d.id=e.document_id
                 JOIN sources s ON s.id=d.source_id
                 JOIN document_revisions r
                   ON r.id=e.revision_id AND r.document_id=e.document_id
                 WHERE e.id=?1"),
                [id],
                candidate_row,
            )
            .optional()
            .map_err(|e| e.to_string())?
        {
            Some(candidate) => Ok(candidate),
            None => Err("알림 기록을 찾을 수 없습니다.".into()),
        }
    }

    /// Recovery for crashes after the final allowed attempt: stale claimed rows
    /// at the attempt limit can no longer be retried, so they become terminal
    /// `failed` records with an unknown-outcome error. Idempotent; call before
    /// due-event sweeps and at startup. Stale claims below the limit remain
    /// retryable through `proactive_due_events`.
    pub fn proactive_finalize_expired_claims(&self) -> Result<u32, String> {
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let changed = transaction
            .execute(
                &format!(
                    "UPDATE proactive_events SET
                     state='failed',
                     error='알림 전달 결과를 확인하지 못했습니다.',
                     deferred_until=NULL,updated_at={NOW}
                     WHERE state='claimed'
                       AND attempt_count>=?1
                       AND claimed_at IS NOT NULL
                       AND claimed_at<=strftime(
                         '%Y-%m-%dT%H:%M:%fZ','now','-'||?2||' minutes'
                       )"
                ),
                params![
                    MAX_DELIVERY_ATTEMPTS as i64,
                    DELIVERY_CLAIM_LEASE_MINUTES as i64
                ],
            )
            .map_err(|e| e.to_string())?;
        if changed > 0 {
            prune_history(&transaction)?;
        }
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(changed as u32)
    }

    /// Counts durable per-handoff records in the requested rolling window.
    pub fn proactive_recent_delivery_attempts(&self, window_seconds: u64) -> Result<u32, String> {
        if window_seconds == 0 || window_seconds > MAX_RATE_WINDOW_SECONDS {
            return Err("알림 속도 제한 기간을 확인해 주세요.".into());
        }
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let watermark = advance_delivery_clock(&transaction)?;
        let count = delivery_attempt_count(&transaction, &watermark, window_seconds)?;
        transaction.commit().map_err(|e| e.to_string())?;
        u32::try_from(count).map_err(|_| "알림 시도를 확인할 수 없습니다.".into())
    }

    /// Atomically reserves the actual handoff boundary for a claimed batch.
    /// A successful reservation is durable before calling the OS sender; after
    /// a crash, a reserved-but-unsent notice is conservatively counted.
    pub fn proactive_reserve_delivery_attempts(
        &self,
        events: &[(i64, u32)],
    ) -> Result<bool, String> {
        if events.is_empty() {
            return Ok(true);
        }
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let mut identities = std::collections::HashSet::with_capacity(events.len());
        let mut additions = 0_i64;
        for (id, attempt) in events {
            if !identities.insert((*id, *attempt)) || !(1..=MAX_DELIVERY_ATTEMPTS).contains(attempt)
            {
                return Err("알림 전달 시도 상태가 올바르지 않습니다.".into());
            }
            let event = event_by_id(&transaction, *id)?;
            if event.state != ProactiveEventState::Claimed || event.attempt_count != *attempt {
                return Err("알림 전달 상태가 이미 변경되었습니다.".into());
            }
            let exists: bool = transaction
                .query_row(
                    "SELECT EXISTS(
                       SELECT 1 FROM proactive_delivery_attempts
                       WHERE document_id=?1 AND revision_id=?2 AND event_type=?3
                         AND attempt_number=?4
                     )",
                    params![
                        event.document_id,
                        event.revision_id,
                        event.event_type,
                        *attempt
                    ],
                    |row| row.get(0),
                )
                .map_err(|e| e.to_string())?;
            if !exists {
                additions += 1;
            }
        }
        let watermark = advance_delivery_clock(&transaction)?;
        let current = delivery_attempt_count(&transaction, &watermark, 600)?;
        if current + additions > MAX_DELIVERY_ATTEMPTS as i64 {
            transaction.commit().map_err(|e| e.to_string())?;
            return Ok(false);
        }
        for (id, attempt) in events {
            let event = event_by_id(&transaction, *id)?;
            transaction
                .execute(
                    "INSERT OR IGNORE INTO proactive_delivery_attempts(
                       document_id,revision_id,event_type,attempt_number,attempted_at
                     ) VALUES(?1,?2,?3,?4,?5)",
                    params![
                        event.document_id,
                        event.revision_id,
                        event.event_type,
                        *attempt,
                        watermark
                    ],
                )
                .map_err(|e| e.to_string())?;
            transaction
                .execute(
                    "UPDATE proactive_events SET
                       last_attempt_at=(
                         SELECT attempted_at FROM proactive_delivery_attempts
                         WHERE document_id=?2 AND revision_id=?3 AND event_type=?4
                           AND attempt_number=?5
                       ),updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
                     WHERE id=?1",
                    params![
                        id,
                        event.document_id,
                        event.revision_id,
                        event.event_type,
                        *attempt
                    ],
                )
                .map_err(|e| e.to_string())?;
        }
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(true)
    }

    /// Pending/deferred events whose deferral elapsed, plus claimed attempts
    /// whose lease expired (crash recovery). Ordered by due time, then id.
    pub fn proactive_due_events(&self, limit: usize) -> Result<Vec<ProactiveEvent>, String> {
        let limit = limit.clamp(1, MAX_DUE_EVENTS) as i64;
        let mut statement = self
            .connection
            .prepare(&format!(
                "SELECT {EVENT_COLUMNS} FROM proactive_events
                 WHERE attempt_count<?3
                   AND (
                     (state IN ('pending','deferred')
                       AND (deferred_until IS NULL OR deferred_until<={NOW}))
                     OR (state='claimed' AND claimed_at IS NOT NULL
                       AND claimed_at<=strftime('%Y-%m-%dT%H:%M:%fZ','now','-'||?1||' minutes'))
                   )
                 ORDER BY COALESCE(deferred_until,claimed_at,created_at),id
                 LIMIT ?2"
            ))
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map(
                params![
                    DELIVERY_CLAIM_LEASE_MINUTES as i64,
                    limit,
                    MAX_DELIVERY_ATTEMPTS as i64
                ],
                event_row,
            )
            .map_err(|e| e.to_string())?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| e.to_string())
    }

    /// Claims a due event and increments its retry fence. This is not yet a
    /// rate-limited delivery attempt; that is durably reserved immediately
    /// before the OS handoff.
    pub fn proactive_claim_due_event(&self, id: i64) -> Result<ProactiveEvent, String> {
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let event = event_by_id(&transaction, id)?;
        if event.attempt_count >= MAX_DELIVERY_ATTEMPTS {
            return Err("알림 전달 시도 횟수를 초과했습니다.".into());
        }
        let now: String = transaction
            .query_row(&format!("SELECT {NOW}"), [], |row| row.get(0))
            .map_err(|e| e.to_string())?;
        let lease_cutoff: String = transaction
            .query_row(
                "SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now','-'||?1||' minutes')",
                [DELIVERY_CLAIM_LEASE_MINUTES as i64],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        let available = match event.state {
            ProactiveEventState::Pending | ProactiveEventState::Deferred => event
                .deferred_until
                .as_deref()
                .is_none_or(|until| until <= now.as_str()),
            ProactiveEventState::Claimed => event
                .claimed_at
                .as_deref()
                .is_some_and(|claimed| claimed <= lease_cutoff.as_str()),
            ProactiveEventState::Attempted
            | ProactiveEventState::Delivered
            | ProactiveEventState::Suppressed
            | ProactiveEventState::Failed => false,
        };
        if !available {
            return Err("아직 전달할 알림이 아닙니다.".into());
        }
        let changed = transaction
            .execute(
                &format!(
                    "UPDATE proactive_events SET
                     state='claimed',attempt_count=attempt_count+1,
                     claimed_at={NOW},
                     deferred_until=NULL,error=NULL,updated_at={NOW}
                     WHERE id=?1 AND attempt_count=?2 AND state=?3"
                ),
                params![id, event.attempt_count as i64, event.state],
            )
            .map_err(|e| e.to_string())?;
        if changed == 0 {
            return Err("알림 상태가 이미 변경되었습니다.".into());
        }
        let event = event_by_id(&transaction, id)?;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(event)
    }

    /// Records that a notification was handed to the OS but no receipt was
    /// observed. Terminal and honest: use this instead of `mark_delivered`
    /// when the platform cannot confirm display.
    pub fn proactive_mark_attempted_batch(
        &self,
        events: &[(i64, u32)],
    ) -> Result<Vec<ProactiveEvent>, String> {
        if events.is_empty() {
            return Ok(Vec::new());
        }
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        for (id, attempt) in events {
            let changed = transaction
                .execute(
                    &format!(
                        "UPDATE proactive_events SET
                         state='attempted',delivered_at=NULL,deferred_until=NULL,
                         error=NULL,updated_at={NOW}
                         WHERE id=?1 AND attempt_count=?2 AND state='claimed'"
                    ),
                    params![id, *attempt as i64],
                )
                .map_err(|e| e.to_string())?;
            if changed == 0 {
                return Err("알림 전달 상태가 이미 변경되었습니다.".into());
            }
        }
        prune_history(&transaction)?;
        let attempted = events
            .iter()
            .map(|(id, _)| event_by_id(&transaction, *id))
            .collect::<Result<Vec<_>, _>>()?;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(attempted)
    }

    /// Records that a notification was handed to the OS but no receipt was
    /// observed. Terminal and honest: use this instead of `mark_delivered`
    /// when the platform cannot confirm display.
    #[cfg(test)]
    pub fn proactive_mark_attempted(
        &self,
        id: i64,
        attempt: u32,
    ) -> Result<ProactiveEvent, String> {
        self.proactive_mark_attempted_batch(&[(id, attempt)])?
            .into_iter()
            .next()
            .ok_or_else(|| "알림 전달 상태가 이미 변경되었습니다.".into())
    }

    /// Records confirmed display for a batch atomically. Every event must still
    /// be claimed/attempted at the matching attempt; one stale item rolls back
    /// the whole batch so history cannot describe a partially activated digest.
    #[cfg(any(target_os = "macos", target_os = "android", target_os = "linux", test))]
    pub fn proactive_mark_delivered_batch(
        &self,
        events: &[(i64, u32)],
    ) -> Result<Vec<ProactiveEvent>, String> {
        if events.is_empty() {
            return Ok(Vec::new());
        }
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        for (id, attempt) in events {
            let changed = transaction
                .execute(
                    &format!(
                        "UPDATE proactive_events SET
                         state='delivered',delivered_at={NOW},deferred_until=NULL,
                         error=NULL,updated_at={NOW}
                         WHERE id=?1 AND attempt_count=?2 AND state IN ('claimed','attempted')"
                    ),
                    params![id, *attempt as i64],
                )
                .map_err(|e| e.to_string())?;
            if changed == 0 {
                return Err("알림 전달 상태가 이미 변경되었습니다.".into());
            }
        }
        prune_history(&transaction)?;
        let delivered = events
            .iter()
            .map(|(id, _)| event_by_id(&transaction, *id))
            .collect::<Result<Vec<_>, _>>()?;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(delivered)
    }

    /// Records a confirmed display. Also promotes an `attempted` event when
    /// the platform confirms the receipt later.
    #[cfg(test)]
    pub fn proactive_mark_delivered(
        &self,
        id: i64,
        attempt: u32,
    ) -> Result<ProactiveEvent, String> {
        self.proactive_mark_delivered_batch(&[(id, attempt)])?
            .into_iter()
            .next()
            .ok_or_else(|| "알림 전달 상태가 이미 변경되었습니다.".into())
    }

    /// Marks an event as suppressed. A claimed event requires its fencing
    /// attempt; pending/deferred events may omit it.
    pub fn proactive_suppress_event(
        &self,
        id: i64,
        attempt: Option<u32>,
        reason: Option<&str>,
    ) -> Result<ProactiveEvent, String> {
        let reason = reason.map(str::trim).filter(|value| !value.is_empty());
        if reason.is_some_and(|value| value.chars().count() > MAX_REASON_CHARS) {
            return Err("알림 억제 사유가 너무 깁니다.".into());
        }
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let event = event_by_id(&transaction, id)?;
        if event.state.is_terminal() {
            return Err("이미 종료된 알림입니다.".into());
        }
        if event.state == ProactiveEventState::Claimed {
            if attempt != Some(event.attempt_count) {
                return Err("알림 상태가 이미 변경되었습니다.".into());
            }
        } else if attempt.is_some_and(|attempt| attempt != event.attempt_count) {
            return Err("알림 상태가 이미 변경되었습니다.".into());
        }
        let changed = transaction
            .execute(
                &format!(
                    "UPDATE proactive_events SET
                     state='suppressed',reason=?3,error=NULL,deferred_until=NULL,
                     updated_at={NOW}
                     WHERE id=?1 AND attempt_count=?2 AND state=?4"
                ),
                params![id, event.attempt_count as i64, reason, event.state],
            )
            .map_err(|e| e.to_string())?;
        if changed == 0 {
            return Err("알림 상태가 이미 변경되었습니다.".into());
        }
        prune_history(&transaction)?;
        let event = event_by_id(&transaction, id)?;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(event)
    }

    /// Postpones a claimed delivery without consuming a failure attempt.
    pub fn proactive_defer_event(
        &self,
        id: i64,
        attempt: u32,
        minutes: u32,
        reason: Option<&str>,
    ) -> Result<ProactiveEvent, String> {
        let reason = reason.map(str::trim).filter(|value| !value.is_empty());
        if reason.is_some_and(|value| value.chars().count() > MAX_REASON_CHARS) {
            return Err("알림 연기 사유가 너무 깁니다.".into());
        }
        if !(1..=1440).contains(&minutes) {
            return Err("연기 시간을 확인해 주세요.".into());
        }
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let changed = transaction
            .execute(
                &format!(
                    "UPDATE proactive_events SET
                     state='deferred',
                     attempt_count=CASE WHEN EXISTS(
                       SELECT 1 FROM proactive_delivery_attempts a
                       WHERE a.document_id=proactive_events.document_id
                         AND a.revision_id=proactive_events.revision_id
                         AND a.event_type=proactive_events.event_type
                         AND a.attempt_number=proactive_events.attempt_count
                     ) THEN attempt_count ELSE attempt_count-1 END,
                     claimed_at=NULL,
                     deferred_until=strftime('%Y-%m-%dT%H:%M:%fZ','now','+'||?3||' minutes'),
                     reason=?4,error=NULL,updated_at={NOW}
                     WHERE id=?1 AND attempt_count=?2 AND state='claimed'
                       AND attempt_count>0"
                ),
                params![id, attempt as i64, minutes as i64, reason],
            )
            .map_err(|e| e.to_string())?;
        if changed == 0 {
            return Err("알림 상태가 이미 변경되었습니다.".into());
        }
        let event = event_by_id(&transaction, id)?;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(event)
    }
    /// Defers an event that is not currently claimed without creating an
    /// attempt. The attempt value fences retries after prior real attempts.
    pub fn proactive_defer_pending_event(
        &self,
        id: i64,
        attempt: u32,
        minutes: u32,
        reason: Option<&str>,
    ) -> Result<ProactiveEvent, String> {
        let reason = reason.map(str::trim).filter(|value| !value.is_empty());
        if reason.is_some_and(|value| value.chars().count() > MAX_REASON_CHARS) {
            return Err("알림 연기 사유가 너무 깁니다.".into());
        }
        if !(1..=1440).contains(&minutes) {
            return Err("연기 시간을 확인해 주세요.".into());
        }
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let changed = transaction
            .execute(
                &format!(
                    "UPDATE proactive_events SET
                     state='deferred',
                     deferred_until=strftime('%Y-%m-%dT%H:%M:%fZ','now','+'||?3||' minutes'),
                     reason=?4,error=NULL,updated_at={NOW}
                     WHERE id=?1 AND attempt_count=?2 AND state IN ('pending','deferred')"
                ),
                params![id, attempt as i64, minutes as i64, reason],
            )
            .map_err(|e| e.to_string())?;
        if changed == 0 {
            return Err("알림 상태가 이미 변경되었습니다.".into());
        }
        let event = event_by_id(&transaction, id)?;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(event)
    }

    /// Records a failed delivery attempt. The third failure is terminal;
    /// earlier failures retry with capped exponential backoff from
    /// `scheduler_retry_minutes`.
    pub fn proactive_fail_delivery(
        &self,
        id: i64,
        attempt: u32,
        error: &str,
    ) -> Result<ProactiveEvent, String> {
        let error = error.trim();
        if error.chars().count() > MAX_ERROR_CHARS {
            return Err("알림 오류 내용이 너무 깁니다.".into());
        }
        let error = if error.is_empty() {
            "알림을 전달하지 못했습니다."
        } else {
            error
        };
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let event = event_by_id(&transaction, id)?;
        if event.state != ProactiveEventState::Claimed || event.attempt_count != attempt {
            return Err("알림 상태가 이미 변경되었습니다.".into());
        }
        let retry_minutes: i64 = transaction
            .query_row(
                "SELECT scheduler_retry_minutes FROM proactive_settings WHERE id=1",
                [],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        if event.attempt_count >= MAX_DELIVERY_ATTEMPTS {
            let changed = transaction
                .execute(
                    &format!(
                        "UPDATE proactive_events SET
                         state='failed',error=?2,deferred_until=NULL,updated_at={NOW}
                         WHERE id=?1 AND attempt_count=?3 AND state='claimed'"
                    ),
                    params![id, error, attempt as i64],
                )
                .map_err(|e| e.to_string())?;
            if changed == 0 {
                return Err("알림 상태가 이미 변경되었습니다.".into());
            }
        } else {
            let exponent = i64::from(event.attempt_count.saturating_sub(1).min(4));
            let delay = (retry_minutes * (1_i64 << exponent)).clamp(1, MAX_FAILURE_DELAY_MINUTES);
            let changed = transaction
                .execute(
                    &format!(
                        "UPDATE proactive_events SET
                         state='pending',error=?2,
                         deferred_until=strftime('%Y-%m-%dT%H:%M:%fZ','now','+'||?4||' minutes'),
                         updated_at={NOW}
                         WHERE id=?1 AND attempt_count=?3 AND state='claimed'"
                    ),
                    params![id, error, attempt as i64, delay],
                )
                .map_err(|e| e.to_string())?;
            if changed == 0 {
                return Err("알림 상태가 이미 변경되었습니다.".into());
            }
        }
        prune_history(&transaction)?;
        let event = event_by_id(&transaction, id)?;
        transaction.commit().map_err(|e| e.to_string())?;
        Ok(event)
    }

    /// Newest terminal events (attempted/delivered/suppressed/failed) with the
    /// notice title joined from the archive instead of duplicated here.
    pub fn proactive_history(&self, limit: usize) -> Result<Vec<ProactiveHistoryItem>, String> {
        let limit = limit.clamp(1, MAX_HISTORY_QUERY) as i64;
        let mut statement = self
            .connection
            .prepare(&format!(
                "SELECT {HISTORY_COLUMNS}
                 FROM proactive_events e
                 JOIN documents d ON d.id=e.document_id
                 JOIN document_revisions r
                   ON r.id=e.revision_id AND r.document_id=e.document_id
                 WHERE e.state IN ({TERMINAL_STATES_SQL})
                 ORDER BY e.updated_at DESC,e.id DESC LIMIT ?1"
            ))
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([limit], |row| {
                Ok(ProactiveHistoryItem {
                    event: event_row(row)?,
                    title: row.get(14)?,
                    category: row.get(15)?,
                    source_id: row.get(16)?,
                })
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| e.to_string())
    }

    /// Clears terminal history only. Pending work, dedupe, baseline and
    /// archive rows are untouched, so nothing is replayed.
    pub fn proactive_clear_history(&self) -> Result<u64, String> {
        self.connection
            .execute(
                &format!(
                    "DELETE FROM proactive_events
                     WHERE state IN ({TERMINAL_STATES_SQL})"
                ),
                [],
            )
            .map(|changed| changed as u64)
            .map_err(|e| e.to_string())
    }

    // Seed bootstrap state lives with schema 5 but is consumed by archive
    // sync. True means the initial bounded seed (or a completed historical
    // import) already established the frontier; it is not history_complete.
    pub(crate) fn seed_complete(&self, id: &str) -> Result<bool, String> {
        self.connection
            .query_row(
                "SELECT seed_complete FROM sources WHERE id=?1",
                [id],
                |row| row.get(0),
            )
            .map_err(|_| "등록된 정보원을 찾을 수 없습니다.".into())
    }

    pub(crate) fn mark_seed_complete(&self, id: &str) -> Result<(), String> {
        let changed = self
            .connection
            .execute("UPDATE sources SET seed_complete=1 WHERE id=?1", [id])
            .map_err(|e| e.to_string())?;
        if changed == 0 {
            return Err("등록된 정보원을 찾을 수 없습니다.".into());
        }
        Ok(())
    }
}

/// [`Store::proactive_candidates`] on `connection`, above `floor` as well as
/// the baseline: a server's core reads the server's shared feed this way
/// (`storage/server_feed.rs`, PHASE8-PLAN E1), above how far it has looked.
pub(crate) fn candidates_after(
    connection: &Connection,
    limit: usize,
    floor: i64,
) -> Result<Vec<ProactiveCandidate>, String> {
    let limit = limit.clamp(1, MAX_CANDIDATES) as i64;
    let mut statement = connection
        .prepare(concat!(
            "WITH baseline(value) AS (
               SELECT baseline_revision_id FROM proactive_baseline WHERE id=1
             ),
             first_revision(document_id,revision_id) AS (
               SELECT document_id,MIN(id) FROM document_revisions GROUP BY document_id
             ),
             revision_previous(document_id,revision_id,changed) AS (
               SELECT r.document_id,r.id,COALESCE(r.title<>p.title OR CASE
                 WHEN NOT (r.original='' AND r.revision_hash IS NOT NULL)
                   AND NOT (p.original='' AND p.revision_hash IS NOT NULL)
                   THEN r.body_html<>p.body_html OR r.body_text<>p.body_text
                 WHEN r.body_hash IS NOT NULL AND p.body_hash IS NOT NULL
                   THEN r.body_hash<>p.body_hash
                 ELSE substr(r.body_text,1,320)<>substr(p.body_text,1,320)
               END,1)
               FROM document_revisions r
               LEFT JOIN document_revisions p ON p.id=(
                 SELECT MAX(prev.id) FROM document_revisions prev
                 WHERE prev.document_id=r.document_id AND prev.id<r.id
               )
             ),
             candidates(
               document_id,revision_id,event_type,title,source_id,source_name,
               category,published_at,collected_at,historical,source_active
             ) AS (
               SELECT r.document_id,r.id,
                 CASE WHEN f.revision_id=r.id THEN 'new' ELSE 'revision' END,
                r.title,d.source_id,", source_label!(), ",d.category,d.published_at,
                r.collected_at,d.historical,
                CASE WHEN s.supported=1 AND s.subscribed=1 AND NOT EXISTS(SELECT 1 FROM trashed_documents trash WHERE trash.document_id=d.id) AND (
                  NOT EXISTS(SELECT 1 FROM source_extensions se WHERE se.source_id=s.id)
                  OR EXISTS(
                    SELECT 1 FROM source_extensions se
                    JOIN extension_preferences ep ON ep.extension_id=se.extension_id
                    WHERE se.source_id=s.id AND ep.enabled=1
                  )
                ) THEN 1 ELSE 0 END
               FROM document_revisions r
               JOIN documents d ON d.id=r.document_id
               JOIN sources s ON s.id=d.source_id
               JOIN baseline b ON r.id>MAX(b.value,?2)
               JOIN first_revision f ON f.document_id=r.document_id
               JOIN revision_previous rp
                 ON rp.document_id=r.document_id AND rp.revision_id=r.id
               WHERE NOT (d.historical=1 AND f.revision_id=r.id) AND rp.changed
             )
             SELECT c.document_id,c.revision_id,c.event_type,c.title,c.source_id,
                    c.source_name,c.category,c.published_at,c.collected_at,c.historical,
                    c.source_active
             FROM candidates c
             WHERE NOT EXISTS(
               SELECT 1 FROM proactive_dedupe dd
               WHERE dd.document_id=c.document_id AND dd.revision_id=c.revision_id
                 AND dd.event_type=c.event_type
             )
             ORDER BY c.revision_id LIMIT ?1"
        ))
        .map_err(|e| e.to_string())?;
    let rows = statement
        .query_map(params![limit, floor], candidate_row)
        .map_err(|e| e.to_string())?;
    rows.collect::<rusqlite::Result<Vec<_>>>()
        .map_err(|e| e.to_string())
}
