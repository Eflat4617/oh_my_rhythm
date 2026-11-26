//! The 학기 extension's settings (migration 049, PHASE4-PLAN §2.1): one row
//! of switches, kept as app settings (U4). Terms, classes and exams are the
//! planner core's tables (`term`, `commitment_event`), reached through
//! `Store::planner_read`/`planner_write`, not here.
use rusqlite::params;

use super::Store;

/// The switches of 설정 › 학기.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SemesterSettings {
    /// "캘린더에 학기 보기": the calendar offers the term view (on).
    pub calendar_view: bool,
    /// "시험 준비": exams offer the review preparation (on).
    pub exam_prep: bool,
    /// "과부하 주 알림": a notification for the first overloaded week ahead
    /// (off until the user turns it on).
    pub overload_alerts: bool,
}

impl Store {
    pub(crate) fn semester_settings(&self) -> Result<SemesterSettings, String> {
        self.connection
            .query_row(
                "SELECT calendar_view,exam_prep,overload_alerts FROM semester_settings WHERE id=1",
                [],
                |row| {
                    Ok(SemesterSettings {
                        calendar_view: row.get(0)?,
                        exam_prep: row.get(1)?,
                        overload_alerts: row.get(2)?,
                    })
                },
            )
            .map_err(|e| e.to_string())
    }

    /// Saves every switch at once; the caller checks the extensions.
    /// `updated_at` moves only when a switch that travels with device sync
    /// changed (`overload_alerts` stays on this device), so saving what is
    /// there already gives device sync nothing to send (DECISIONS D69).
    pub(crate) fn semester_save_settings(&self, settings: &SemesterSettings) -> Result<(), String> {
        self.connection
            .execute(
                "UPDATE semester_settings SET calendar_view=?1,exam_prep=?2,overload_alerts=?3,
                   updated_at=CASE WHEN calendar_view IS NOT ?1 OR exam_prep IS NOT ?2
                     THEN strftime('%Y-%m-%dT%H:%M:%fZ','now') ELSE updated_at END
                 WHERE id=1",
                params![
                    settings.calendar_view,
                    settings.exam_prep,
                    settings.overload_alerts
                ],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
