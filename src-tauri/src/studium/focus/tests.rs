//! The block reminder's seat line: what counts as fresh, what a count-only or
//! failed result says, the preferred numbers, the clock format and what has to
//! be on. Synthetic observations only; nothing here reaches a transport.
use super::*;
use crate::extensions::{PLANNER, STUDIUM};
use crate::studium::model::SeatData;

/// 2026-11-16 14:02:00 in Korea, as a page would print it.
const SOURCE: &str = "2026-11-16T05:02:00Z";
const CHECKED: &str = "2026-11-16T05:02:03Z";

fn seconds(text: &str) -> i64 {
    parser::timestamp_seconds(text).unwrap()
}
fn state(status: &str, open: Option<&[u32]>, remaining: u32) -> RoomState {
    let room = rooms::get("5").unwrap();
    RoomState {
        room_id: "5".into(),
        status: status.into(),
        result: Some(SeatData {
            total: room.capacity,
            used: room.capacity - remaining,
            remaining,
            source_time: SOURCE.into(),
            seat_numbers: open.map(<[u32]>::to_vec),
            source_url: room.url(),
            layout: None,
            layout_error: None,
        }),
        error: None,
        checked_at: Some(CHECKED.into()),
    }
}
fn ready(open: &[u32]) -> RoomState {
    state("ready", Some(open), open.len() as u32)
}
fn line_at(state: &RoomState, favorites: &[u32], after_check: i64, clock: &str) -> Option<String> {
    line(
        rooms::get("5").unwrap(),
        state,
        favorites,
        seconds(CHECKED) + after_check,
        clock,
    )
}

#[test]
fn a_fresh_detail_names_the_preferred_seats_and_its_source_time() {
    let open = ready(&[3, 14, 40]);
    assert_eq!(
        line_at(&open, &[12, 14], 9 * 60, "24h").as_deref(),
        Some("로욜라 인벤툼 II · 선호 좌석 12·14번 중 1석 빔 · 14:02 기준")
    );
    assert_eq!(
        line_at(&open, &[12, 14], 0, "12h").as_deref(),
        Some("로욜라 인벤툼 II · 선호 좌석 12·14번 중 1석 빔 · 오후 2:02 기준")
    );
    assert_eq!(
        line_at(&ready(&[3]), &[12, 14], 60, "24h").as_deref(),
        Some("로욜라 인벤툼 II · 선호 좌석 12·14번 모두 사용 중 · 빈 1석 · 14:02 기준"),
        "none of them free: how many others are"
    );
    assert_eq!(
        line_at(&ready(&[1, 3, 9]), &[1, 2, 3, 4], 60, "24h").as_deref(),
        Some("로욜라 인벤툼 II · 선호 좌석 4곳 중 2석 빔 · 14:02 기준"),
        "more than three are counted, not named"
    );
    assert_eq!(
        line_at(&open, &[], 60, "24h").as_deref(),
        Some("로욜라 인벤툼 II · 빈 3석 · 14:02 기준"),
        "no preferred seats: the room's count"
    );
    assert_eq!(
        line_at(&ready(&[]), &[], 60, "24h").as_deref(),
        Some("로욜라 인벤툼 II · 빈 0석 · 14:02 기준"),
        "a verified full room is zero, not unknown"
    );
}

#[test]
fn a_count_only_result_gives_the_count_and_never_the_preferred_seats() {
    let count = state("count_only", None, 23);
    for favorites in [&[][..], &[12, 14]] {
        assert_eq!(
            line_at(&count, favorites, 60, "24h").as_deref(),
            Some("로욜라 인벤툼 II · 빈 23석 · 14:02 기준")
        );
    }
}

#[test]
fn only_an_observation_checked_in_the_last_ten_minutes_counts() {
    let open = ready(&[14]);
    assert!(line_at(&open, &[14], FRESH_SECONDS, "24h").is_some());
    assert_eq!(
        line_at(&open, &[14], FRESH_SECONDS + 1, "24h"),
        None,
        "stale"
    );
    assert_eq!(
        line_at(&open, &[14], -1, "24h"),
        None,
        "checked after now: the clock moved back"
    );
}

#[test]
fn the_source_time_must_pass_the_parsers_age_policy_against_the_check() {
    let at = |source: i64| {
        let mut value = ready(&[14]);
        let time = chrono::DateTime::from_timestamp(source, 0).unwrap();
        value.result.as_mut().unwrap().source_time =
            time.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        line_at(&value, &[14], 60, "24h")
    };
    let checked = seconds(CHECKED);
    assert!(at(checked - 300).is_some());
    assert!(at(checked + 60).is_some());
    assert_eq!(at(checked - 301), None, "an old page");
    assert_eq!(at(checked + 61), None, "a page ahead of the check");
    let mut unreadable = ready(&[14]);
    unreadable.result.as_mut().unwrap().source_time = "어제".into();
    assert_eq!(line_at(&unreadable, &[14], 60, "24h"), None);
}

#[test]
fn a_failed_running_cancelled_or_unchecked_room_has_no_line() {
    for status in ["failed", "loading", "cancelled", "not_checked"] {
        let mut value = ready(&[14]);
        value.status = status.into();
        assert_eq!(line_at(&value, &[14], 60, "24h"), None, "{status}");
    }
    let mut empty = ready(&[14]);
    empty.result = None;
    assert_eq!(line_at(&empty, &[14], 60, "24h"), None);
    let mut unchecked = ready(&[14]);
    unchecked.checked_at = None;
    assert_eq!(line_at(&unchecked, &[14], 60, "24h"), None);
}

#[test]
fn the_source_time_is_korean_in_either_clock_format() {
    for (utc, twelve, twenty_four) in [
        ("2026-11-16T00:05:00Z", "오전 9:05", "09:05"),
        ("2026-11-15T15:30:00Z", "오전 12:30", "00:30"),
        ("2026-11-16T03:00:00Z", "오후 12:00", "12:00"),
    ] {
        assert_eq!(korea_time(seconds(utc), "12h").as_deref(), Some(twelve));
        assert_eq!(
            korea_time(seconds(utc), "24h").as_deref(),
            Some(twenty_four)
        );
    }
}

#[test]
fn the_line_needs_the_choice_the_planner_and_studium_and_reads_the_display_room() {
    let (_directory, store) = crate::storage::temp_store();
    store.set_enabled(STUDIUM, true).unwrap();
    store.set_enabled(PLANNER, true).unwrap();
    store
        .studium_save_preferences(&["5".to_owned(), "6".to_owned()], "5")
        .unwrap();
    store.studium_save_favorites("5", &[14, 12]).unwrap();
    let controller = Controller::new();
    controller.set_observation(ready(&[3, 14, 40]));
    let now = seconds(CHECKED) + 60;
    let read = |store: &Store| reminder_line(store, &controller, now, "24h").unwrap();
    assert_eq!(read(&store), None, "off until the user turns it on");
    store.studium_save_focus(true).unwrap();
    assert_eq!(
        read(&store).as_deref(),
        Some("로욜라 인벤툼 II · 선호 좌석 12·14번 중 1석 빔 · 14:02 기준")
    );
    for extension in [PLANNER, STUDIUM] {
        store.set_enabled(extension, false).unwrap();
        assert_eq!(read(&store), None, "{extension} off");
        store.set_enabled(extension, true).unwrap();
    }
    // Another display room has no observation of its own.
    store.studium_set_view_room("6").unwrap();
    assert_eq!(read(&store), None);
    store.studium_set_view_room("5").unwrap();
    assert!(read(&store).is_some());
    assert_eq!(controller.started(), 0, "no seat check was started");
}
