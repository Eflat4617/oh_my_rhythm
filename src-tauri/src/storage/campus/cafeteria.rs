//! 학생식당 식단 (migration 054, B23): the weeks read from the school
//! homepage's menu request with their dishes, and how the last 받기 ended.
//! A cache of public data, never synced (DECISIONS D46). Reading the request
//! is `campus/cafeteria.rs`'s; this file only stores and selects.
use rusqlite::params;
use serde::Serialize;

use super::day_number;
use crate::storage::Store;

/// Longest range a menu read covers, in days (the calendar's).
pub(crate) const MAX_CAFETERIA_RANGE_DAYS: i64 = 62;
/// Weeks kept before the first week of a read; older ones are dropped.
const KEPT_DAYS_BEFORE: i64 = 56;
/// Weeks the status lists, newest first.
const LISTED_WEEKS: i64 = 12;

/// A week read, by its Monday (a local day).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct CafeteriaWeek {
    pub monday: String,
    /// When it was read (UTC, RFC 3339).
    pub fetched_at: String,
    /// The week's origin note as plain text lines; empty when none came.
    pub origin: String,
}

/// A week in 설정 › 생활 정보: when it was read and what it holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct CafeteriaWeekSummary {
    pub monday: String,
    pub fetched_at: String,
    /// Days with at least one dish.
    pub days: u32,
    /// Corners with dishes over the week.
    pub items: u32,
    /// Corners left out: a name or dishes too long to be the school's.
    pub skipped: u32,
}

/// One corner's dishes on a day, plain text lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct CafeteriaItem {
    pub day: String,
    /// The school's corner name (`우정한식`); may be empty.
    pub corner: String,
    pub menu: String,
}

/// How the last 받기 ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct CafeteriaAttempt {
    /// When it ended (UTC, RFC 3339).
    pub at: String,
    /// The automatic 받기 started it.
    pub automatic: bool,
    /// `ok` or `failed`.
    pub result: String,
    /// The Korean message of a failure.
    pub error: Option<String>,
}

/// A week to store: its Monday, origin note, dishes in the school's order
/// and the corners left out.
pub(crate) struct NewCafeteriaWeek<'a> {
    pub monday: String,
    pub origin: &'a str,
    pub items: Vec<NewCafeteriaItem<'a>>,
    pub skipped: u32,
}

pub(crate) struct NewCafeteriaItem<'a> {
    pub day: String,
    pub corner: &'a str,
    pub menu: &'a str,
}

impl Store {
    /// Replaces the weeks read with their dishes, drops weeks more than eight
    /// weeks before the first one and records the 받기 with `today` (a local
    /// day) as the day the menu was received, in one transaction.
    pub(crate) fn campus_cafeteria_save(
        &self,
        weeks: &[NewCafeteriaWeek<'_>],
        automatic: bool,
        today: &str,
    ) -> Result<(), String> {
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        for week in weeks {
            transaction
                .execute(
                    "INSERT INTO campus_cafeteria_weeks(monday,fetched_at,origin,skipped)
                     VALUES(?1,strftime('%Y-%m-%dT%H:%M:%fZ','now'),?2,?3)
                     ON CONFLICT(monday) DO UPDATE SET fetched_at=excluded.fetched_at,
                       origin=excluded.origin,skipped=excluded.skipped",
                    params![week.monday, week.origin, week.skipped],
                )
                .map_err(|e| e.to_string())?;
            transaction
                .execute(
                    "DELETE FROM campus_cafeteria_items WHERE monday=?1",
                    [&week.monday],
                )
                .map_err(|e| e.to_string())?;
            let mut insert = transaction
                .prepare(
                    "INSERT INTO campus_cafeteria_items(monday,day,position,corner,menu)
                     VALUES(?1,?2,?3,?4,?5)",
                )
                .map_err(|e| e.to_string())?;
            let mut position = 0i64;
            let mut previous: Option<&str> = None;
            for item in &week.items {
                if previous != Some(item.day.as_str()) {
                    position = 0;
                    previous = Some(item.day.as_str());
                }
                insert
                    .execute(params![
                        week.monday,
                        item.day,
                        position,
                        item.corner,
                        item.menu
                    ])
                    .map_err(|e| e.to_string())?;
                position += 1;
            }
        }
        if let Some(first) = weeks.iter().map(|week| week.monday.as_str()).min() {
            for table in ["campus_cafeteria_items", "campus_cafeteria_weeks"] {
                transaction
                    .execute(
                        &format!(
                            "DELETE FROM {table} WHERE monday<date(?1,'-{KEPT_DAYS_BEFORE} days')"
                        ),
                        [first],
                    )
                    .map_err(|e| e.to_string())?;
            }
        }
        record_attempt(&transaction, automatic, None, Some(today))?;
        transaction.commit().map_err(|e| e.to_string())
    }

    /// Records a failed 받기, keeping every week. An automatic one also marks
    /// `today` as tried, so the automatic 받기 waits for the next day; one the
    /// person started leaves the day to the automatic 받기.
    pub(crate) fn campus_cafeteria_failed(
        &self,
        error: &str,
        automatic: bool,
        today: &str,
    ) -> Result<(), String> {
        record_attempt(
            &self.connection,
            automatic,
            Some(error),
            automatic.then_some(today),
        )
    }

    /// How the last 받기 ended, and the local day the menu was last received or
    /// automatically tried.
    pub(crate) fn campus_cafeteria_state(
        &self,
    ) -> Result<(Option<CafeteriaAttempt>, Option<String>), String> {
        let (at, automatic, result, error, daily_on) = self
            .connection
            .query_row(
                "SELECT attempted_at,automatic,result,error,daily_on
                 FROM campus_cafeteria_state WHERE id=1",
                [],
                |row| {
                    Ok((
                        row.get::<_, Option<String>>(0)?,
                        row.get::<_, Option<bool>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                    ))
                },
            )
            .map_err(|e| e.to_string())?;
        let last = match (at, automatic, result) {
            (Some(at), Some(automatic), Some(result)) => Some(CafeteriaAttempt {
                at,
                automatic,
                result,
                error,
            }),
            _ => None,
        };
        Ok((last, daily_on))
    }

    /// The latest weeks read, newest first.
    pub(crate) fn campus_cafeteria_weeks(&self) -> Result<Vec<CafeteriaWeekSummary>, String> {
        self.connection
            .prepare(
                "SELECT w.monday,w.fetched_at,
                   (SELECT COUNT(DISTINCT i.day) FROM campus_cafeteria_items i WHERE i.monday=w.monday),
                   (SELECT COUNT(*) FROM campus_cafeteria_items i WHERE i.monday=w.monday),w.skipped
                 FROM campus_cafeteria_weeks w ORDER BY w.monday DESC LIMIT ?1",
            )
            .and_then(|mut statement| {
                statement
                    .query_map([LISTED_WEEKS], |row| {
                        Ok(CafeteriaWeekSummary {
                            monday: row.get(0)?,
                            fetched_at: row.get(1)?,
                            days: row.get(2)?,
                            items: row.get(3)?,
                            skipped: row.get(4)?,
                        })
                    })?
                    .collect()
            })
            .map_err(|e| e.to_string())
    }

    /// The weeks read that touch an inclusive local-day range of at most
    /// `MAX_CAFETERIA_RANGE_DAYS` (by Monday) and the dishes on its days (by
    /// day and the school's order). A day of a week read without dishes had
    /// no menu; a day of no week read was not read.
    pub(crate) fn campus_cafeteria(
        &self,
        from: &str,
        to: &str,
    ) -> Result<(Vec<CafeteriaWeek>, Vec<CafeteriaItem>), String> {
        let span = day_number(from)
            .zip(day_number(to))
            .map(|(from, to)| to - from)
            .filter(|span| (0..=MAX_CAFETERIA_RANGE_DAYS).contains(span));
        if span.is_none() {
            return Err("달력 범위를 확인해 주세요.".into());
        }
        let weeks = self
            .connection
            .prepare(
                "SELECT monday,fetched_at,origin FROM campus_cafeteria_weeks
                 WHERE monday BETWEEN date(?1,'-6 days') AND ?2 ORDER BY monday",
            )
            .and_then(|mut statement| {
                statement
                    .query_map(params![from, to], |row| {
                        Ok(CafeteriaWeek {
                            monday: row.get(0)?,
                            fetched_at: row.get(1)?,
                            origin: row.get(2)?,
                        })
                    })?
                    .collect::<Result<Vec<_>, _>>()
            })
            .map_err(|e| e.to_string())?;
        let items = self
            .connection
            .prepare(
                "SELECT day,corner,menu FROM campus_cafeteria_items
                 WHERE day BETWEEN ?1 AND ?2 ORDER BY day,position",
            )
            .and_then(|mut statement| {
                statement
                    .query_map(params![from, to], |row| {
                        Ok(CafeteriaItem {
                            day: row.get(0)?,
                            corner: row.get(1)?,
                            menu: row.get(2)?,
                        })
                    })?
                    .collect::<Result<Vec<_>, _>>()
            })
            .map_err(|e| e.to_string())?;
        Ok((weeks, items))
    }
}

fn record_attempt(
    connection: &rusqlite::Connection,
    automatic: bool,
    error: Option<&str>,
    day: Option<&str>,
) -> Result<(), String> {
    connection
        .execute(
            "UPDATE campus_cafeteria_state SET attempted_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
               automatic=?1,result=CASE WHEN ?2 IS NULL THEN 'ok' ELSE 'failed' END,error=?2,
               daily_on=COALESCE(?3,daily_on)
             WHERE id=1",
            params![automatic, error, day],
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
#[path = "cafeteria_tests.rs"]
mod tests;
