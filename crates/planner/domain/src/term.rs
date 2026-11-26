//! Terms (학기): the days a semester runs, which its timetable's classes
//! repeat within (DECISIONS D38, PHASE4-PLAN §2.2). A fork addition: the
//! contract and the reference have no terms.

use crate::{CalendarDate, DomainError, Id, Instant, Version, trim_js};

/// Longest title of a term, in characters.
pub const MAX_TERM_TITLE_LENGTH: usize = 40;

/// Fewest days a term lasts, both ends included: every weekday falls inside
/// it, so each class of its timetable has a first day.
pub const MIN_TERM_DAYS: i64 = 7;

/// Most days a term lasts, both ends included.
pub const MAX_TERM_DAYS: i64 = 200;

/// A term: `start_date` to `end_date`, both included. Live terms do not
/// overlap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Term {
    pub id: Id,
    pub title: String,
    pub start_date: CalendarDate,
    pub end_date: CalendarDate,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

impl Term {
    /// Days the term lasts, both ends included.
    #[must_use]
    pub fn days(&self) -> i64 {
        self.end_date.days_since_epoch() - self.start_date.days_since_epoch() + 1
    }

    /// True when the term shares a day with `start`..=`end`.
    #[must_use]
    pub fn overlaps(&self, start: CalendarDate, end: CalendarDate) -> bool {
        self.start_date <= end && start <= self.end_date
    }
}

/// The title a term keeps: trimmed (JavaScript's `trim`, as a task title),
/// then 1 to 40 characters without NUL.
pub fn normalize_term_title(title: &str) -> Result<String, DomainError> {
    let trimmed = trim_js(title);
    let length = trimmed.chars().count();
    if length == 0 || length > MAX_TERM_TITLE_LENGTH {
        return Err(DomainError::invalid(
            "/title",
            "title must have between 1 and 40 characters",
        ));
    }
    if trimmed.contains('\0') {
        return Err(DomainError::invalid(
            "/title",
            "title must not contain the NUL character",
        ));
    }
    Ok(trimmed.to_owned())
}

/// Checks a term's days: it ends on or after its start and lasts 7 to 200
/// days, both ends included. Refusals are under `/endDate`.
pub fn validate_term_dates(start: CalendarDate, end: CalendarDate) -> Result<(), DomainError> {
    let days = end.days_since_epoch() - start.days_since_epoch() + 1;
    if days < 1 {
        return Err(DomainError::invalid(
            "/endDate",
            "term must end on or after its start",
        ));
    }
    if !(MIN_TERM_DAYS..=MAX_TERM_DAYS).contains(&days) {
        return Err(DomainError::invalid(
            "/endDate",
            "term must last between 7 and 200 days",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> CalendarDate {
        CalendarDate::parse(text).unwrap()
    }

    fn path(result: Result<impl std::fmt::Debug, DomainError>) -> String {
        match result {
            Err(DomainError::ValidationFailed(issues)) => {
                assert_eq!(issues.len(), 1);
                issues[0].path.clone()
            }
            other => panic!("expected a 422, got {other:?}"),
        }
    }

    #[test]
    fn a_title_is_trimmed_to_one_to_forty_characters() {
        assert_eq!(
            normalize_term_title("  2026년 2학기 ").unwrap(),
            "2026년 2학기"
        );
        assert_eq!(
            normalize_term_title(&"가".repeat(40)).unwrap(),
            "가".repeat(40)
        );
        for title in [
            String::new(),
            " \u{3000} ".to_owned(),
            "가".repeat(41),
            "a\0b".to_owned(),
        ] {
            assert_eq!(path(normalize_term_title(&title)), "/title", "{title:?}");
        }
    }

    #[test]
    fn a_term_lasts_seven_to_two_hundred_days() {
        assert_eq!(
            validate_term_dates(date("2026-03-02"), date("2026-06-19")),
            Ok(())
        );
        // Both ends included: a week, and 200 days.
        assert_eq!(
            validate_term_dates(date("2026-03-02"), date("2026-03-08")),
            Ok(())
        );
        assert_eq!(
            validate_term_dates(date("2026-03-02"), date("2026-09-17")),
            Ok(())
        );
        for (start, end) in [
            ("2026-03-02", "2026-03-07"),
            ("2026-03-02", "2026-03-02"),
            ("2026-03-02", "2026-03-01"),
            ("2026-03-02", "2026-09-18"),
        ] {
            assert_eq!(
                path(validate_term_dates(date(start), date(end))),
                "/endDate",
                "{start}..{end}"
            );
        }
    }

    #[test]
    fn terms_overlap_when_they_share_a_day() {
        let term = Term {
            id: Id::parse("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55").unwrap(),
            title: "봄".into(),
            start_date: date("2026-03-02"),
            end_date: date("2026-06-19"),
            version: Version::INITIAL,
            created_at: Instant::from_epoch_ms(0).unwrap(),
            updated_at: Instant::from_epoch_ms(0).unwrap(),
        };
        assert_eq!(term.days(), 110);
        assert!(term.overlaps(date("2026-06-19"), date("2026-08-31")));
        assert!(term.overlaps(date("2026-01-01"), date("2026-03-02")));
        assert!(term.overlaps(date("2026-04-01"), date("2026-04-08")));
        assert!(term.overlaps(date("2026-01-01"), date("2026-12-31")));
        assert!(!term.overlaps(date("2026-06-20"), date("2026-08-31")));
        assert!(!term.overlaps(date("2026-01-01"), date("2026-03-01")));
    }

    #[test]
    fn a_date_knows_its_weekday() {
        assert_eq!(date("1970-01-01").weekday(), 4);
        assert_eq!(date("2026-03-02").weekday(), 1);
        assert_eq!(date("2026-11-22").weekday(), 7);
        assert_eq!(date("1969-12-29").weekday(), 1);
        assert_eq!(date("0000-01-01").weekday(), 6);
        assert_eq!(date("9999-12-31").weekday(), 5);
    }
}
