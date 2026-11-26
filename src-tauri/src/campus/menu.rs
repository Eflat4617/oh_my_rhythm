//! The dormitory's weekly menu posts (the feed board `dorm-menu`,
//! PHASE4-PLAN §2.7). A post is one image; only its title names the week, as
//! `M월 D일~M월 D일 식단` (`11월 9일~11월 15일 식단`, `10월 12일 ~ 10월 18일
//! 식단`, `3월 12일~18일 식단`, `3월1일~4일 식단`). The title gives no year:
//! the week is the one nearest the post's publication day (posts went up from
//! a week before to days after their week). Any other title is not a menu
//! week and is left out; the menu itself is never read (no OCR).
use chrono::{Datelike, NaiveDate};

/// Furthest a week may start from its post's publication day.
pub(crate) const MAX_PUBLICATION_GAP_DAYS: i64 = 60;
/// Longest period one post may cover, in days after its first (a vacation
/// menu may cover two weeks or more).
pub(crate) const MAX_SPAN_DAYS: i64 = 31;

/// The first and last day of the week a post's title names.
pub(crate) fn period(title: &str, published_at: &str) -> Option<(NaiveDate, NaiveDate)> {
    let published = NaiveDate::parse_from_str(published_at.get(..10)?, "%Y-%m-%d").ok()?;
    let mut rest = title.trim();
    let (month, day) = month_day(&mut rest)?;
    rest = rest.trim_start();
    rest = rest
        .strip_prefix('~')
        .or_else(|| rest.strip_prefix('～'))
        .or_else(|| rest.strip_prefix('∼'))?
        .trim_start();
    let first = number(&mut rest)?;
    rest = rest.trim_start();
    let named = match rest.strip_prefix('월') {
        Some(after) => {
            rest = after.trim_start();
            let end_day = number(&mut rest)?;
            rest = rest.trim_start();
            Some((first, end_day))
        }
        None => None,
    };
    rest = rest.strip_prefix('일')?.trim_start();
    if rest.strip_prefix("식단")?.trim().is_empty() {
        // The year whose date lies nearest the publication day.
        let start = (published.year() - 1..=published.year() + 1)
            .filter_map(|year| NaiveDate::from_ymd_opt(year, month, day))
            .min_by_key(|start| (*start - published).num_days().abs())
            .filter(|start| (*start - published).num_days().abs() <= MAX_PUBLICATION_GAP_DAYS)?;
        let end = match named {
            Some((end_month, end_day)) => {
                let year = if (end_month, end_day) >= (month, day) {
                    start.year()
                } else {
                    start.year() + 1
                };
                NaiveDate::from_ymd_opt(year, end_month, end_day)?
            }
            None if first >= day => NaiveDate::from_ymd_opt(start.year(), month, first)?,
            None if month == 12 => NaiveDate::from_ymd_opt(start.year() + 1, 1, first)?,
            None => NaiveDate::from_ymd_opt(start.year(), month + 1, first)?,
        };
        let span = (end - start).num_days();
        (0..=MAX_SPAN_DAYS).contains(&span).then_some((start, end))
    } else {
        None
    }
}

/// `M월 D일`, spaces optional.
fn month_day(rest: &mut &str) -> Option<(u32, u32)> {
    let month = number(rest)?;
    *rest = rest.trim_start().strip_prefix('월')?.trim_start();
    let day = number(rest)?;
    *rest = rest.trim_start().strip_prefix('일')?;
    ((1..=12).contains(&month) && (1..=31).contains(&day)).then_some((month, day))
}

/// One or two ASCII digits.
fn number(rest: &mut &str) -> Option<u32> {
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if !(1..=2).contains(&digits) {
        return None;
    }
    let value = rest[..digits].parse().ok()?;
    *rest = &rest[digits..];
    Some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(title: &str, published_at: &str) -> Option<(String, String)> {
        period(title, published_at).map(|(start, end)| (start.to_string(), end.to_string()))
    }
    fn both(start: &str, end: &str) -> Option<(String, String)> {
        Some((start.into(), end.into()))
    }

    #[test]
    fn the_board_titles_name_their_weeks() {
        // Titles and publication days of `dormitory-menu-list.html` and
        // `dormitory-menu-last.html` (crates/sources fixtures).
        assert_eq!(
            read("11월 9일~11월 15일 식단", "2026-11-02"),
            both("2026-11-09", "2026-11-15")
        );
        assert_eq!(
            read("10월 26일 ~ 11월 1일 식단", "2026-10-27"),
            both("2026-10-26", "2026-11-01")
        );
        // Posted after its week ended.
        assert_eq!(
            read("10월 5일 ~ 10월 11일 식단", "2026-10-15"),
            both("2026-10-05", "2026-10-11")
        );
        assert_eq!(
            read("3월 12일~18일 식단", "2018-03-09"),
            both("2018-03-12", "2018-03-18")
        );
        assert_eq!(
            read("3월1일~4일 식단", "2018-02-27"),
            both("2018-03-01", "2018-03-04")
        );
        // A feed time after the day is ignored.
        assert_eq!(
            read(" 11월 9일~11월 15일 식단 ", "2026-11-02T09:00:00+09:00"),
            both("2026-11-09", "2026-11-15")
        );
    }

    #[test]
    fn weeks_across_the_new_year_take_the_years_nearest_the_post() {
        for published in ["2026-12-24", "2027-01-02"] {
            assert_eq!(
                read("12월 28일~1월 3일 식단", published),
                both("2026-12-28", "2027-01-03"),
                "{published}"
            );
            assert_eq!(
                read("12월 28일~3일 식단", published),
                both("2026-12-28", "2027-01-03"),
                "{published}"
            );
        }
        assert_eq!(
            read("1월 4일~1월 10일 식단", "2026-12-30"),
            both("2027-01-04", "2027-01-10")
        );
        assert_eq!(
            read("2월 26일~3월 4일 식단", "2028-02-20"),
            both("2028-02-26", "2028-03-04")
        );
        assert_eq!(
            read("2월 29일~3월 6일 식단", "2028-02-25"),
            both("2028-02-29", "2028-03-06")
        );
        // A vacation menu over two weeks and a bit.
        assert_eq!(
            read("12월 22일~1월 4일 식단", "2026-12-18"),
            both("2026-12-22", "2027-01-04")
        );
    }

    #[test]
    fn other_titles_and_unplaceable_weeks_are_left_out() {
        for (title, published) in [
            ("식당 이용 시간 안내", "2026-07-10"),
            ("11월 9일 식단", "2026-11-02"),
            ("11월 9일~11월 15일", "2026-11-02"),
            ("11월 9일~11월 15일 식단표", "2026-11-02"),
            ("11월 9일~11월 15일 식단 (수정)", "2026-11-02"),
            ("[공지] 11월 9일~11월 15일 식단", "2026-11-02"),
            ("11월 9일-11월 15일 식단", "2026-11-02"),
            ("11/9~11/15 식단", "2026-11-02"),
            ("2026년 11월 9일~11월 15일 식단", "2026-11-02"),
            // Ends before it starts (or a year later).
            ("11월 15일~11월 9일 식단", "2026-11-02"),
            // Longer than a month.
            ("11월 1일~12월 15일 식단", "2026-10-28"),
            ("2월 30일~3월 5일 식단", "2027-02-25"),
            ("2월 29일~3월 6일 식단", "2027-02-25"),
            ("13월 1일~13월 7일 식단", "2026-11-02"),
            ("11월 32일~11월 38일 식단", "2026-11-02"),
            ("011월 9일~11월 15일 식단", "2026-11-02"),
            // Too far from its post to place.
            ("11월 9일~11월 15일 식단", "2026-06-01"),
            ("11월 9일~11월 15일 식단", ""),
            ("11월 9일~11월 15일 식단", "11/02/2026"),
        ] {
            assert_eq!(read(title, published), None, "{title} {published}");
        }
    }
}
