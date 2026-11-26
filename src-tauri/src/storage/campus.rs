//! 생활 정보 (migrations 051 and 054, PHASE4-PLAN §2.7): the extension's
//! switches, the academic calendar read from the school homepage (a cache of
//! public data, never synced, DECISIONS D46), the feed mirror's dormitory
//! menu posts and, in `cafeteria.rs`, the 학생식당's weekly menu (a cache
//! too). Reading the page, the menu and the posts' titles is `campus/`'s;
//! these files only store and select.
use rusqlite::params;
use serde::{Deserialize, Serialize};

use super::trash::NOT_TRASHED;
use super::Store;

mod cafeteria;
#[allow(unused_imports)]
pub(crate) use cafeteria::{
    CafeteriaAttempt, CafeteriaItem, CafeteriaWeek, CafeteriaWeekSummary, NewCafeteriaItem,
    NewCafeteriaWeek, MAX_CAFETERIA_RANGE_DAYS,
};

/// The feed board of the dormitory's weekly menu posts.
pub(crate) const DORM_MENU_SOURCE: &str = "dorm-menu";
/// Longest range a calendar read covers, in days: an academic year and a
/// little, so a term-date suggestion reads one year at once.
pub(crate) const MAX_EVENT_RANGE_DAYS: i64 = 400;
const MAX_EVENTS: i64 = 2000;
/// Posts a dormitory menu read considers. A board posts one a week.
const MAX_MENU_POSTS: i64 = 200;

/// The switches of 설정 › 생활 정보.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CampusSettings {
    /// "학사 일정": the academic calendar is shown and can be read (on).
    pub academic_calendar: bool,
    /// "기숙사 식단": the dormitory's weekly menu posts are shown (off).
    pub dorm_menu: bool,
    /// "학생식당 식단": the 학생식당's menu is shown and can be read (off).
    pub cafeteria_menu: bool,
    /// "하루 한 번 자동으로 받기": while the app is open, the menu is read once
    /// a day on its own (off; it needs `cafeteria_menu` too).
    pub cafeteria_daily: bool,
}

/// An academic year read from the page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct CampusCalendarYear {
    pub year: i32,
    /// When it was read (UTC, RFC 3339).
    pub fetched_at: String,
    /// Rows kept.
    pub events: u32,
    /// Rows left out because their date was not in the page's regular form
    /// or did not match its weekday, or their name was empty or too long.
    pub skipped: u32,
}

/// How the last 받기 ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct CampusCalendarAttempt {
    pub year: i32,
    /// When it ended (UTC, RFC 3339).
    pub at: String,
    /// `ok` or `failed`.
    pub result: String,
    /// The Korean message of a failure.
    pub error: Option<String>,
}

/// One row of the academic calendar: an all-day event over local days.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct CampusEvent {
    pub id: i64,
    /// The academic year whose page listed it.
    pub year: i32,
    pub start_day: String,
    /// The same as `start_day` for a one-day event.
    pub end_day: String,
    pub title: String,
}

/// A row to store: local days `YYYY-MM-DD` and the event's name.
pub(crate) struct NewEvent<'a> {
    pub start_day: String,
    pub end_day: String,
    pub title: &'a str,
}

/// A dormitory menu post of the feed mirror: `(document id, title, published_at)`.
pub(crate) type MenuPost = (i64, String, String);

impl Store {
    pub(crate) fn campus_settings(&self) -> Result<CampusSettings, String> {
        self.connection
            .query_row(
                "SELECT academic_calendar,dorm_menu,cafeteria_menu,cafeteria_daily
                 FROM campus_settings WHERE id=1",
                [],
                |row| {
                    Ok(CampusSettings {
                        academic_calendar: row.get(0)?,
                        dorm_menu: row.get(1)?,
                        cafeteria_menu: row.get(2)?,
                        cafeteria_daily: row.get(3)?,
                    })
                },
            )
            .map_err(|e| e.to_string())
    }

    /// Saves every switch at once; the caller checks the extension.
    /// `updated_at` moves only when a switch that travels with device sync
    /// changed (`cafeteria_daily` stays on this device), so saving what is
    /// there already gives device sync nothing to send (DECISIONS D69).
    pub(crate) fn campus_save_settings(&self, settings: &CampusSettings) -> Result<(), String> {
        self.connection
            .execute(
                "UPDATE campus_settings SET academic_calendar=?1,dorm_menu=?2,
                   cafeteria_menu=?3,cafeteria_daily=?4,
                   updated_at=CASE WHEN academic_calendar IS NOT ?1 OR dorm_menu IS NOT ?2
                     OR cafeteria_menu IS NOT ?3
                     THEN strftime('%Y-%m-%dT%H:%M:%fZ','now') ELSE updated_at END
                 WHERE id=1",
                params![
                    settings.academic_calendar,
                    settings.dorm_menu,
                    settings.cafeteria_menu,
                    settings.cafeteria_daily
                ],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// The academic years read so far, newest first.
    pub(crate) fn campus_calendar_years(&self) -> Result<Vec<CampusCalendarYear>, String> {
        self.connection
            .prepare(
                "SELECT y.year,y.fetched_at,
                   (SELECT COUNT(*) FROM campus_events e WHERE e.year=y.year),y.skipped
                 FROM campus_calendar_years y ORDER BY y.year DESC",
            )
            .and_then(|mut statement| {
                statement
                    .query_map([], |row| {
                        Ok(CampusCalendarYear {
                            year: row.get(0)?,
                            fetched_at: row.get(1)?,
                            events: row.get(2)?,
                            skipped: row.get(3)?,
                        })
                    })?
                    .collect()
            })
            .map_err(|e| e.to_string())
    }

    /// The years the page offered at its last read (newest first) and how the
    /// last 받기 ended.
    pub(crate) fn campus_calendar_state(
        &self,
    ) -> Result<(Vec<i32>, Option<CampusCalendarAttempt>), String> {
        let (offered, year, at, result, error) = self
            .connection
            .query_row(
                "SELECT offered_years,attempted_year,attempted_at,result,error
                 FROM campus_calendar_state WHERE id=1",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<i32>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .map_err(|e| e.to_string())?;
        // Written only by this file; an unreadable value names no tab.
        let offered = serde_json::from_str(&offered).unwrap_or_default();
        let last = match (year, at, result) {
            (Some(year), Some(at), Some(result)) => Some(CampusCalendarAttempt {
                year,
                at,
                result,
                error,
            }),
            _ => None,
        };
        Ok((offered, last))
    }

    /// The tab of `year` on the page as last read, if it offered the year.
    pub(crate) fn campus_calendar_tab(&self, year: i32) -> Result<Option<u8>, String> {
        let (offered, _) = self.campus_calendar_state()?;
        Ok(offered
            .iter()
            .position(|offered| *offered == year)
            .and_then(|tab| u8::try_from(tab).ok()))
    }

    /// Replaces `year`'s rows with a page's and records the read, in one
    /// transaction.
    pub(crate) fn campus_save_calendar(
        &self,
        year: i32,
        events: &[NewEvent<'_>],
        skipped: u32,
        offered: &[i32],
    ) -> Result<(), String> {
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        transaction
            .execute(
                "INSERT INTO campus_calendar_years(year,fetched_at,skipped)
                 VALUES(?1,strftime('%Y-%m-%dT%H:%M:%fZ','now'),?2)
                 ON CONFLICT(year) DO UPDATE SET fetched_at=excluded.fetched_at,skipped=excluded.skipped",
                params![year, skipped],
            )
            .map_err(|e| e.to_string())?;
        transaction
            .execute("DELETE FROM campus_events WHERE year=?1", [year])
            .map_err(|e| e.to_string())?;
        {
            let mut insert = transaction
                .prepare(
                    "INSERT INTO campus_events(year,position,start_day,end_day,title)
                     VALUES(?1,?2,?3,?4,?5)",
                )
                .map_err(|e| e.to_string())?;
            for (position, event) in events.iter().enumerate() {
                insert
                    .execute(params![
                        year,
                        position as i64,
                        event.start_day,
                        event.end_day,
                        event.title
                    ])
                    .map_err(|e| e.to_string())?;
            }
        }
        record_attempt(&transaction, year, None, Some(offered))?;
        transaction.commit().map_err(|e| e.to_string())
    }

    /// Records a failed 받기, keeping every year's rows. `offered` replaces the
    /// remembered years when the failed read still learned them.
    pub(crate) fn campus_calendar_failed(
        &self,
        year: i32,
        error: &str,
        offered: Option<&[i32]>,
    ) -> Result<(), String> {
        record_attempt(&self.connection, year, Some(error), offered)
    }

    /// Rows of the academic calendar that overlap an inclusive local-day
    /// range of at most `MAX_EVENT_RANGE_DAYS`, by first day and page order.
    pub(crate) fn campus_events(&self, from: &str, to: &str) -> Result<Vec<CampusEvent>, String> {
        let span = day_number(from)
            .zip(day_number(to))
            .map(|(from, to)| to - from)
            .filter(|span| (0..=MAX_EVENT_RANGE_DAYS).contains(span));
        if span.is_none() {
            return Err("달력 범위를 확인해 주세요.".into());
        }
        self.connection
            .prepare(
                "SELECT id,year,start_day,end_day,title FROM campus_events
                 WHERE start_day<=?2 AND end_day>=?1
                 ORDER BY start_day,year,position LIMIT ?3",
            )
            .and_then(|mut statement| {
                statement
                    .query_map(params![from, to, MAX_EVENTS], |row| {
                        Ok(CampusEvent {
                            id: row.get(0)?,
                            year: row.get(1)?,
                            start_day: row.get(2)?,
                            end_day: row.get(3)?,
                            title: row.get(4)?,
                        })
                    })?
                    .collect()
            })
            .map_err(|e| e.to_string())
    }

    /// The feed mirror's dormitory menu posts published between two local
    /// days, outside 휴지통 and still in the feed, newest first. Whether the
    /// board is subscribed does not matter: the 기숙사 식단 switch picks it.
    pub(crate) fn campus_dorm_menu_posts(
        &self,
        published_from: &str,
        published_to: &str,
    ) -> Result<Vec<MenuPost>, String> {
        self.connection
            .prepare(&format!(
                "SELECT d.id,d.title,d.published_at FROM documents d
                 WHERE d.source_id=?1 AND substr(d.published_at,1,10) BETWEEN ?2 AND ?3
                   AND d.removed_at IS NULL AND {NOT_TRASHED}
                 ORDER BY d.published_at DESC,d.id DESC LIMIT ?4"
            ))
            .and_then(|mut statement| {
                statement
                    .query_map(
                        params![
                            DORM_MENU_SOURCE,
                            published_from,
                            published_to,
                            MAX_MENU_POSTS
                        ],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )?
                    .collect()
            })
            .map_err(|e| e.to_string())
    }
}

fn record_attempt(
    connection: &rusqlite::Connection,
    year: i32,
    error: Option<&str>,
    offered: Option<&[i32]>,
) -> Result<(), String> {
    let offered = offered
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| e.to_string())?;
    connection
        .execute(
            "UPDATE campus_calendar_state SET attempted_year=?1,
               attempted_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
               result=CASE WHEN ?2 IS NULL THEN 'ok' ELSE 'failed' END,error=?2,
               offered_years=COALESCE(?3,offered_years)
             WHERE id=1",
            params![year, error, offered],
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Days since the Unix epoch of a valid `YYYY-MM-DD`.
pub(crate) fn day_number(day: &str) -> Option<i64> {
    let date = chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").ok()?;
    // Only the canonical form, so string comparisons in SQL agree.
    (date.format("%Y-%m-%d").to_string() == day)
        .then(|| (date - chrono::NaiveDate::default()).num_days())
}

#[cfg(test)]
mod tests;
