//! The `campus_*` commands. Only `campus_fetch_calendar` and
//! `campus_fetch_cafeteria` reach the network, for what the person asked
//! for, and the scheduler's `daily_cafeteria` once a day while the person
//! turned it on; every other command reads or writes this device's rows.
use super::{cafeteria, menu, model::*, network, Fetcher, Running, CANCELLED};
#[cfg(feature = "app")]
use crate::AppState;
use crate::{
    archive::sync::{SharedStore, Transport},
    extensions::{CAMPUS, NOTICES},
    operation_gate::AdmissionGate,
    storage::{
        campus::{NewCafeteriaItem, NewCafeteriaWeek, NewEvent},
        Store,
    },
};
use chrono::{Days, NaiveDate};
use std::sync::{Arc, MutexGuard};

pub(crate) const OFF: &str = "생활 정보 확장 기능이 꺼져 있습니다.";
pub(crate) const CALENDAR_OFF: &str = "학사 일정이 꺼져 있습니다. 설정 › 생활 정보에서 켜 주세요.";
pub(crate) const CAFETERIA_OFF: &str =
    "학생식당 식단이 꺼져 있습니다. 설정 › 생활 정보에서 켜 주세요.";
const RANGE: &str = "달력 범위를 확인해 주세요.";
/// Longest range a dormitory menu read covers, in days (the calendar's).
const MAX_MENU_RANGE_DAYS: i64 = 62;

fn lock(store: &SharedStore) -> Result<MutexGuard<'_, Store>, String> {
    store.lock().map_err(|_| "설정 잠금 오류".into())
}

pub(crate) fn status(store: &Store, fetcher: &Fetcher) -> Result<CampusStatus, String> {
    let (offered_years, last) = store.campus_calendar_state()?;
    Ok(CampusStatus {
        enabled: store.enabled(CAMPUS)?,
        notices_enabled: store.enabled(NOTICES)?,
        settings: store.campus_settings()?,
        calendar: CampusCalendarStatus {
            fetching: fetcher.running(),
            years: store.campus_calendar_years()?,
            offered_years,
            last,
        },
        cafeteria: CampusCafeteriaStatus {
            fetching: fetcher.cafeteria_running(),
            weeks: store.campus_cafeteria_weeks()?,
            last: store.campus_cafeteria_state()?.0,
        },
    })
}

fn ensure_cafeteria(store: &Store) -> Result<(), String> {
    if !store.enabled(CAMPUS)? {
        return Err(OFF.into());
    }
    if !store.campus_settings()?.cafeteria_menu {
        return Err(CAFETERIA_OFF.into());
    }
    Ok(())
}

fn ensure_calendar(store: &Store) -> Result<(), String> {
    if !store.enabled(CAMPUS)? {
        return Err(OFF.into());
    }
    if !store.campus_settings()?.academic_calendar {
        return Err(CALENDAR_OFF.into());
    }
    Ok(())
}

#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn campus_status(
    state: tauri::State<'_, AppState>,
) -> Result<CampusStatus, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = lock(&state.store)?;
    status(&store, state.registry.campus())
}

/// Saves the switches of 설정 › 생활 정보. Turning 학사 일정 or 학생식당 식단
/// off cancels its 받기 in flight; the rows read so far stay.
#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn campus_save_settings(
    state: tauri::State<'_, AppState>,
    settings: CampusSettings,
) -> Result<CampusStatus, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = lock(&state.store)?;
    save_settings(&store, state.registry.campus(), &settings)
}

pub(crate) fn save_settings(
    store: &Store,
    fetcher: &Fetcher,
    settings: &CampusSettings,
) -> Result<CampusStatus, String> {
    if !store.enabled(CAMPUS)? {
        return Err(OFF.into());
    }
    store.campus_save_settings(settings)?;
    if !settings.academic_calendar {
        fetcher.cancel_calendar();
    }
    if !settings.cafeteria_menu {
        fetcher.cancel_cafeteria();
    }
    status(store, fetcher)
}

/// The academic calendar's rows over an inclusive local-day range (at most
/// 400 days); none while 생활 정보 or 학사 일정 is off.
#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn campus_events(
    state: tauri::State<'_, AppState>,
    from: String,
    to: String,
) -> Result<Vec<CampusEvent>, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = lock(&state.store)?;
    events(&store, &from, &to)
}

pub(crate) fn events(store: &Store, from: &str, to: &str) -> Result<Vec<CampusEvent>, String> {
    let events = store.campus_events(from, to)?;
    Ok(if ensure_calendar(store).is_ok() {
        events
    } else {
        Vec::new()
    })
}

/// The dormitory's menu posts whose weeks overlap an inclusive local-day
/// range (at most 62 days), first week first; none while 생활 정보 or 기숙사
/// 식단 is off. They come from the notice feed's mirror whether or not the
/// board is subscribed; `CampusStatus::notices_enabled` says whether new ones
/// still arrive.
#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn campus_dorm_menu(
    state: tauri::State<'_, AppState>,
    from: String,
    to: String,
) -> Result<Vec<CampusDormMenu>, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = lock(&state.store)?;
    dorm_menu(&store, &from, &to)
}

pub(crate) fn dorm_menu(
    store: &Store,
    from: &str,
    to: &str,
) -> Result<Vec<CampusDormMenu>, String> {
    let day = |value: &str| {
        NaiveDate::parse_from_str(value, "%Y-%m-%d")
            .ok()
            .filter(|date| date.to_string() == value)
    };
    let (Some(first), Some(last)) = (day(from), day(to)) else {
        return Err(RANGE.into());
    };
    if !(0..=MAX_MENU_RANGE_DAYS).contains(&(last - first).num_days()) {
        return Err(RANGE.into());
    }
    if !store.enabled(CAMPUS)? || !store.campus_settings()?.dorm_menu {
        return Ok(Vec::new());
    }
    // A week overlapping the range starts at most a span before it and was
    // posted at most the publication gap from its start.
    let posted_from = first
        .checked_sub_days(Days::new(
            (menu::MAX_SPAN_DAYS + menu::MAX_PUBLICATION_GAP_DAYS) as u64,
        ))
        .ok_or(RANGE)?;
    let posted_to = last
        .checked_add_days(Days::new(menu::MAX_PUBLICATION_GAP_DAYS as u64))
        .ok_or(RANGE)?;
    let mut menus: Vec<_> = store
        .campus_dorm_menu_posts(&posted_from.to_string(), &posted_to.to_string())?
        .into_iter()
        .filter_map(|(document_id, title, published_at)| {
            let (start, end) = menu::period(&title, &published_at)?;
            (start <= last && end >= first).then(|| CampusDormMenu {
                document_id,
                title,
                start_day: start.to_string(),
                end_day: end.to_string(),
                published_at,
            })
        })
        .collect();
    menus.sort_by(|a, b| {
        a.start_day
            .cmp(&b.start_day)
            .then_with(|| b.published_at.cmp(&a.published_at))
            .then_with(|| b.document_id.cmp(&a.document_id))
    });
    Ok(menus)
}

/// 학사 일정 받기: reads one academic year (2000–2100) from the school
/// homepage now and replaces that year's rows. The only request this
/// extension makes, and only from this command (DECISIONS D45).
#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn campus_fetch_calendar(
    state: tauri::State<'_, AppState>,
    year: i32,
) -> Result<CampusStatus, String> {
    let _lease = state.operation_gate.shared().await?;
    fetch_calendar(
        &state.store,
        &state.operation_gate,
        state.registry.campus(),
        &state.network,
        year,
    )
    .await
}

/// Stops the 받기 in flight, if any; its `campus_fetch_calendar` then
/// answers with the cancellation and nothing is stored.
#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn campus_cancel_fetch(
    state: tauri::State<'_, AppState>,
) -> Result<CampusStatus, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = lock(&state.store)?;
    state.registry.campus().cancel_calendar();
    status(&store, state.registry.campus())
}

pub(crate) async fn fetch_calendar<T: Transport>(
    shared: &SharedStore,
    gate: &AdmissionGate,
    fetcher: &Arc<Fetcher>,
    transport: &T,
    year: i32,
) -> Result<CampusStatus, String> {
    if !(2000..=2100).contains(&year) {
        return Err("학년도를 확인해 주세요.".into());
    }
    let (running, tab) = {
        let store = lock(shared)?;
        // Registration and every cancellation (switches, maintenance, exit)
        // take the store lock, so a 받기 admitted just before maintenance
        // closed the gate cannot start after its cancel pass.
        gate.ensure_open()?;
        ensure_calendar(&store)?;
        let running = fetcher.begin()?;
        (running, store.campus_calendar_tab(year)?)
    };
    // Never under the store lock.
    let outcome = network::read_year(transport, year, tab, running.flag()).await;
    let store = lock(shared)?;
    // The commit boundary: off or cancelled meanwhile, the answer is dropped
    // and the stored rows and state stay as they were.
    ensure_calendar(&store)?;
    if running.cancelled() {
        return Err(CANCELLED.into());
    }
    let result = match outcome {
        Ok(page) => {
            let events: Vec<_> = page
                .events
                .iter()
                .map(|event| NewEvent {
                    start_day: event.start.to_string(),
                    end_day: event.end.to_string(),
                    title: &event.title,
                })
                .collect();
            store.campus_save_calendar(year, &events, page.skipped, &page.offered)
        }
        Err(failure) => {
            store.campus_calendar_failed(year, &failure.message, failure.offered.as_deref())?;
            Err(failure.message)
        }
    };
    drop(running);
    result.and_then(|()| status(&store, fetcher))
}

/// The 학생식당's menu over an inclusive local-day range (at most 62 days):
/// the weeks read that touch it and its days with dishes. Off (생활 정보 or
/// 학생식당 식단), it is empty and says so.
#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn campus_cafeteria(
    state: tauri::State<'_, AppState>,
    from: String,
    to: String,
) -> Result<CampusCafeteria, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = lock(&state.store)?;
    cafeteria_menu(&store, &from, &to)
}

pub(crate) fn cafeteria_menu(
    store: &Store,
    from: &str,
    to: &str,
) -> Result<CampusCafeteria, String> {
    let (weeks, items) = store.campus_cafeteria(from, to)?;
    if ensure_cafeteria(store).is_err() {
        return Ok(CampusCafeteria {
            on: false,
            weeks: Vec::new(),
            days: Vec::new(),
            last: None,
        });
    }
    let mut days: Vec<CampusCafeteriaDay> = Vec::new();
    for item in items {
        let entry = CampusCafeteriaItem {
            corner: item.corner,
            menu: item.menu,
        };
        match days.last_mut() {
            Some(last) if last.day == item.day => last.items.push(entry),
            _ => days.push(CampusCafeteriaDay {
                day: item.day,
                items: vec![entry],
            }),
        }
    }
    Ok(CampusCafeteria {
        on: true,
        weeks,
        days,
        last: store.campus_cafeteria_state()?.0,
    })
}

/// 식단 받기: reads this week's and next week's menu from the school homepage
/// now and replaces those weeks. Refused before any request while 생활 정보 or
/// 학생식당 식단 is off, another 식단 받기 runs, or backup or restore does.
#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn campus_fetch_cafeteria(
    state: tauri::State<'_, AppState>,
) -> Result<CampusStatus, String> {
    let _lease = state.operation_gate.shared().await?;
    fetch_cafeteria(
        &state.store,
        &state.operation_gate,
        state.registry.campus(),
        &state.network,
        chrono::Local::now().date_naive(),
    )
    .await
}

/// Stops the 식단 받기 in flight, if any; the person's `campus_fetch_cafeteria`
/// then answers with the cancellation and nothing is stored.
#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn campus_cancel_cafeteria(
    state: tauri::State<'_, AppState>,
) -> Result<CampusStatus, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = lock(&state.store)?;
    state.registry.campus().cancel_cafeteria();
    status(&store, state.registry.campus())
}

pub(crate) async fn fetch_cafeteria<T: Transport>(
    shared: &SharedStore,
    gate: &AdmissionGate,
    fetcher: &Arc<Fetcher>,
    transport: &T,
    today: NaiveDate,
) -> Result<CampusStatus, String> {
    let running = {
        let store = lock(shared)?;
        // As `fetch_calendar`: registered under the store lock, after the gate.
        gate.ensure_open()?;
        ensure_cafeteria(&store)?;
        fetcher.begin_cafeteria()?
    };
    read_cafeteria(shared, fetcher, running, transport, today, false).await
}

/// 하루 한 번 자동으로 받기, at a scheduler wake while the app is open: the
/// same 식단 받기 when 생활 정보, 학생식당 식단 and the switch are on, no 식단
/// 받기 runs, and the menu was neither received nor automatically tried on
/// `today`. An automatic failure counts as the day's try. `Ok(false)`: not
/// due, nothing requested.
pub(crate) async fn daily_cafeteria<T: Transport>(
    shared: &SharedStore,
    gate: &AdmissionGate,
    fetcher: &Arc<Fetcher>,
    transport: &T,
    today: NaiveDate,
) -> Result<bool, String> {
    let running = {
        let store = lock(shared)?;
        if gate.ensure_open().is_err()
            || ensure_cafeteria(&store).is_err()
            || !store.campus_settings()?.cafeteria_daily
            || store.campus_cafeteria_state()?.1 == Some(today.to_string())
            || fetcher.cafeteria_running()
        {
            return Ok(false);
        }
        fetcher.begin_cafeteria()?
    };
    read_cafeteria(shared, fetcher, running, transport, today, true)
        .await
        .map(|_| true)
}

async fn read_cafeteria<T: Transport>(
    shared: &SharedStore,
    fetcher: &Arc<Fetcher>,
    running: Running,
    transport: &T,
    today: NaiveDate,
    automatic: bool,
) -> Result<CampusStatus, String> {
    // Never under the store lock.
    let outcome = network::read_menu(transport, &cafeteria::weeks(today), running.flag()).await;
    let store = lock(shared)?;
    // The commit boundary: off or cancelled meanwhile (the automatic one also
    // by its switch), the answer is dropped and the stored weeks stay.
    ensure_cafeteria(&store)?;
    if running.cancelled() || (automatic && !store.campus_settings()?.cafeteria_daily) {
        return Err(cafeteria::CANCELLED.into());
    }
    let day = today.to_string();
    let result = match outcome {
        Ok(weeks) => {
            let weeks: Vec<_> = weeks
                .iter()
                .map(|week| NewCafeteriaWeek {
                    monday: week.monday.to_string(),
                    origin: &week.origin,
                    skipped: week.skipped,
                    items: week
                        .items
                        .iter()
                        .map(|item| NewCafeteriaItem {
                            day: item.day.to_string(),
                            corner: &item.corner,
                            menu: &item.menu,
                        })
                        .collect(),
                })
                .collect();
            store.campus_cafeteria_save(&weeks, automatic, &day)
        }
        Err(message) => {
            store.campus_cafeteria_failed(&message, automatic, &day)?;
            Err(message)
        }
    };
    drop(running);
    result.and_then(|()| status(&store, fetcher))
}
