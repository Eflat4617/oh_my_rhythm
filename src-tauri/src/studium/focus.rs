//! 열람실 × 집중 (DECISIONS D41, PHASE4-PLAN §2.3). A block never checks
//! seats by itself: school requests stay with `studium_start` and the
//! automatic checks the user started (`docs/agents/studium.md`). The 열람실
//! choice "집중과 함께 쓰기" only lets a block reminder carry what the user's
//! own checks already left in memory, the display room's latest observation
//! while it is fresh, and nothing otherwise.
use super::{
    controller::Controller,
    model::{Room, RoomState},
    parser, rooms,
};
use crate::storage::Store;
use chrono::Timelike;

/// How long after its check an observation still rides on a block reminder.
pub(crate) const FRESH_SECONDS: i64 = 10 * 60;
/// Up to this many preferred numbers are named; more are counted.
const NAMED_FAVORITES: usize = 3;

/// The choice is on, and so are the planner and studium extensions.
pub(crate) fn enabled(store: &Store) -> Result<bool, String> {
    Ok(store.studium_focus()?
        && store.enabled(crate::extensions::PLANNER)?
        && store.enabled(crate::extensions::STUDIUM)?)
}

/// The seat line a block reminder carries at `now` (Unix seconds on the real
/// clock, which also stamps seat observations), or `None`. It reads Store and
/// the controller's memory only and never starts a check. The caller holds
/// Store; the controller's lock is taken after it, as a check's publish does.
pub(crate) fn reminder_line(
    store: &Store,
    controller: &Controller,
    now: i64,
    clock: &str,
) -> Result<Option<String>, String> {
    if !enabled(store)? {
        return Ok(None);
    }
    let room = store.studium_preferences()?.view_room;
    let Some(state) = controller.observation(&room) else {
        return Ok(None);
    };
    let favorites = store.studium_favorites()?.remove(&room).unwrap_or_default();
    Ok(line(rooms::get(&room)?, &state, &favorites, now, clock))
}

/// One room's line. Only a successful result counts (a detail with its seat
/// numbers, or the common page's count when the detail failed), checked at
/// most ten minutes before `now` and with a source time the parser's
/// bounded-age policy accepts against that check. A count-only result never
/// speaks of preferred numbers. The source time, in Korea, always closes the
/// line, so the reader sees how old it is.
fn line(
    room: &Room,
    state: &RoomState,
    favorites: &[u32],
    now: i64,
    clock: &str,
) -> Option<String> {
    let data = state.result.as_ref()?;
    let numbers = match state.status.as_str() {
        "ready" => data.seat_numbers.as_deref(),
        "count_only" => None,
        _ => return None,
    };
    let checked = parser::timestamp_seconds(state.checked_at.as_deref()?).ok()?;
    let source = parser::timestamp_seconds(&data.source_time).ok()?;
    if !(0..=FRESH_SECONDS).contains(&now.saturating_sub(checked))
        || !parser::source_age_ok(checked, source)
    {
        return None;
    }
    let seats = match numbers {
        Some(open) if !favorites.is_empty() => {
            let free = favorites
                .iter()
                .filter(|number| open.contains(number))
                .count();
            let named = if favorites.len() <= NAMED_FAVORITES {
                let numbers: Vec<String> = favorites.iter().map(u32::to_string).collect();
                format!("선호 좌석 {}번", numbers.join("·"))
            } else {
                format!("선호 좌석 {}곳", favorites.len())
            };
            if free > 0 {
                format!("{named} 중 {free}석 빔")
            } else {
                format!("{named} 모두 사용 중 · 빈 {}석", data.remaining)
            }
        }
        _ => format!("빈 {}석", data.remaining),
    };
    Some(format!(
        "{} · {seats} · {} 기준",
        room.label,
        korea_time(source, clock)?
    ))
}

/// A source time in Korea, as the page printed it, in the 12/24-hour setting
/// (`wallTime` in `src/lib/archive-format.ts`).
fn korea_time(at: i64, clock: &str) -> Option<String> {
    let korea = chrono::FixedOffset::east_opt(9 * 3600)?;
    let time = chrono::DateTime::from_timestamp(at, 0)?.with_timezone(&korea);
    Some(if clock == "24h" {
        time.format("%H:%M").to_string()
    } else {
        format!(
            "{} {}:{:02}",
            if time.hour() < 12 { "오전" } else { "오후" },
            (time.hour() + 11) % 12 + 1,
            time.minute()
        )
    })
}

#[cfg(test)]
mod tests;
