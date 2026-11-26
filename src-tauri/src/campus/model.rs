//! The `campus_*` payloads (snake_case, mirrored in `src/lib/types.ts`).
use serde::Serialize;

pub(crate) use crate::storage::campus::{
    CafeteriaAttempt, CafeteriaWeek, CafeteriaWeekSummary, CampusCalendarAttempt,
    CampusCalendarYear, CampusEvent, CampusSettings,
};

/// What 설정 › 생활 정보 shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct CampusStatus {
    /// The `campus` extension.
    pub enabled: bool,
    /// The `sogang_notices` extension, whose feed brings the dormitory's
    /// menu posts; while it is off no new post arrives.
    pub notices_enabled: bool,
    pub settings: CampusSettings,
    pub calendar: CampusCalendarStatus,
    pub cafeteria: CampusCafeteriaStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct CampusCafeteriaStatus {
    /// A 식단 받기 runs, the person's or the automatic one.
    pub fetching: bool,
    /// The latest weeks read, newest first.
    pub weeks: Vec<CafeteriaWeekSummary>,
    /// How the last 식단 받기 ended.
    pub last: Option<CafeteriaAttempt>,
}

/// `campus_cafeteria`: the 학생식당's menu over a range of local days.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct CampusCafeteria {
    /// 생활 정보 and 학생식당 식단 are on; off, the lists are empty.
    pub on: bool,
    /// The weeks read that touch the range, by Monday. A day of one of them
    /// missing from `days` had no menu; a day of none was not read.
    pub weeks: Vec<CafeteriaWeek>,
    /// The range's days with dishes, by day.
    pub days: Vec<CampusCafeteriaDay>,
    /// How the last 식단 받기 ended.
    pub last: Option<CafeteriaAttempt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct CampusCafeteriaDay {
    pub day: String,
    /// Each corner's dishes in the school's order.
    pub items: Vec<CampusCafeteriaItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct CampusCafeteriaItem {
    /// The school's corner name; may be empty.
    pub corner: String,
    /// Plain text, one dish line per line.
    pub menu: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct CampusCalendarStatus {
    /// A 받기 is running.
    pub fetching: bool,
    /// The academic years read, newest first.
    pub years: Vec<CampusCalendarYear>,
    /// The academic years the page offered when it was last read, newest
    /// first; empty before the first 받기.
    pub offered_years: Vec<i32>,
    /// How the last 받기 ended.
    pub last: Option<CampusCalendarAttempt>,
}

/// A dormitory menu post whose title names a week overlapping the range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct CampusDormMenu {
    /// The notice to open (`archive_document`).
    pub document_id: i64,
    pub title: String,
    pub start_day: String,
    pub end_day: String,
    pub published_at: String,
}
