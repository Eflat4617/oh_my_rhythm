//! 과부하 주 알림 (PHASE4-PLAN §2.4 and B21, DECISIONS D5, D42), sent from
//! the scheduler loop while Rhythm is open. Off until the user turns on
//! "과부하 주 알림" in 설정 › 학기; then the first wake from 09:00 in the
//! planner owner's zone checks the day: the load of this week and the three
//! after it, and the earliest overloaded week not announced yet goes out
//! like a block reminder. Store reserves the handoff; an alert held back by
//! quiet hours, the shared rate limit or a full response queue is looked for
//! again at a later wake that day, and a reserved one is never sent again.
//! A click opens the week in the term view through a one-use token; on
//! Windows the toast carries the todo reminders' link
//! (`rhythm-win://reminder/`), whose handler tries every kind.
use super::scheduler::{lock_store, notification_authorization_permits, NotificationState};
use crate::archive::sync::SharedStore;
use crate::host::SharedHost;
use crate::storage::proactive::{DueOverloadAlert, OverloadChoice};
use std::sync::Mutex;
use tokio::sync::watch;

/// What a clicked 과부하 주 alert raises in the window, with the week's
/// Monday (`YYYY-MM-DD`).
pub(crate) const CLICKED: &str = "planner://overload-alert-clicked";
#[cfg(any(
    windows,
    target_os = "macos",
    target_os = "android",
    all(target_os = "linux", feature = "app")
))]
const UNCERTAIN: &str = "과부하 주 알림 전달 결과를 확인하지 못했습니다. 자동 재전송하지 않습니다.";

/// Where a pass hands its alert.
enum Sender<'a> {
    /// This platform's notifications.
    Os {
        app: &'a SharedHost,
        notifications: &'a mut NotificationState,
    },
    /// Records what would be shown, for tests.
    #[cfg(test)]
    Fake(&'a mut tests::Fake),
}

impl Sender<'_> {
    /// Whether this sender can show anything: a check made for no sender
    /// would only read the planner every wake.
    fn shows(&self) -> bool {
        match self {
            Self::Os { .. } => cfg!(any(
                windows,
                target_os = "macos",
                target_os = "android",
                all(target_os = "linux", feature = "app")
            )),
            #[cfg(test)]
            Self::Fake(_) => true,
        }
    }
    async fn authorization(&self) -> String {
        match self {
            Self::Os { .. } => {
                crate::notification_permission::notification_authorization_status().await
            }
            #[cfg(test)]
            Self::Fake(fake) => fake.authorization.into(),
        }
    }
    /// Whether no further alert can be followed now.
    fn full(&self) -> bool {
        match self {
            Self::Os { notifications, .. } => notifications.response_tasks.is_full(),
            #[cfg(test)]
            Self::Fake(fake) => fake.full,
        }
    }
}

pub(super) async fn deliver(
    store: &SharedStore,
    app: &SharedHost,
    notifications: &mut NotificationState,
    stop: &watch::Receiver<bool>,
) -> Result<(), String> {
    let choice = notifications.placement.overload_choice();
    pass(store, Sender::Os { app, notifications }, stop, choice).await
}

/// One pass: the day's check when it is due, and its alert.
async fn pass(
    store: &SharedStore,
    mut sender: Sender<'_>,
    stop: &watch::Receiver<bool>,
    choice: OverloadChoice,
) -> Result<(), String> {
    if !sender.shows() {
        return Ok(());
    }
    let (now, alert) = {
        let store = lock_store(store)?;
        let now = store.planner_now();
        (now, store.planner_overload_check_under(now, choice)?)
    };
    let Some(alert) = alert else {
        return Ok(());
    };
    if !notification_authorization_permits(&sender.authorization().await, false)
        || *stop.borrow()
        || sender.full()
    {
        return Ok(());
    }
    let token = token()?;
    let (title, body) = text(&alert);
    match &mut sender {
        Sender::Os { app, notifications } => {
            #[cfg(windows)]
            {
                let _ = (app, notifications);
                // Preparing the toast can fail without consuming the latch or a rate slot.
                let store = lock_store(store)?;
                let prepared =
                    super::windows_notification::prepare_reminder(&title, &body, &token)?;
                if store
                    .planner_overload_alert_reserve_under(alert.week_start, &token, now, choice)?
                    .is_none()
                {
                    return Ok(());
                }
                // The synchronous handoff shares Store with settings and disable.
                super::windows_notification::show(prepared).map_err(|_| UNCERTAIN.to_string())?;
            }
            #[cfg(target_os = "macos")]
            {
                if lock_store(store)?
                    .planner_overload_alert_reserve_under(alert.week_start, &token, now, choice)?
                    .is_none()
                {
                    return Ok(());
                }
                let handle = mac_usernotifications::Notification::new()
                    .title(title)
                    .message(body)
                    .timeout(std::time::Duration::from_secs(1_800))
                    .send()
                    .await
                    .map_err(|_| UNCERTAIN.to_string())?;
                let store = store.clone();
                let app = (*app).clone();
                let pending = notifications.pending_overload.clone();
                let accepting = notifications.accepting_callbacks.clone();
                let callback_gate = notifications.callback_gate.clone();
                let operation_gate = notifications.operation_gate.clone();
                let mut stop = stop.clone();
                notifications.response_tasks.spawn(async move {
                    use mac_usernotifications::response::CloseReason;
                    let response = tokio::select! {
                        _ = stop.changed() => return,
                        response = handle.response() => response,
                    };
                    let Ok(response) = response else { return };
                    if !response.is_default_action()
                        || matches!(
                            response.close_reason,
                            Some(CloseReason::Dismissed | CloseReason::Expired)
                        )
                    {
                        return;
                    }
                    let Ok(_lease) = operation_gate.shared().await else {
                        return;
                    };
                    let Ok(_callback) = callback_gate.lock() else {
                        return;
                    };
                    if !accepting.load(std::sync::atomic::Ordering::Acquire) {
                        return;
                    }
                    if let Err(error) = activate(&store, &app, &pending, &token) {
                        eprintln!("Overload alert activation: {error}");
                    }
                });
            }
            // While the app lives (DECISIONS D59), with a one-use token.
            #[cfg(target_os = "android")]
            {
                let _ = (app, notifications);
                if lock_store(store)?
                    .planner_overload_alert_reserve_under(alert.week_start, &token, now, choice)?
                    .is_none()
                {
                    return Ok(());
                }
                super::notifier_android::show(
                    super::notifier_android::Channel::Proposals,
                    &title,
                    &body,
                    "overload",
                    &token,
                )
                .await
                .map_err(|_| UNCERTAIN.to_string())?;
            }
            // While the app runs (DECISIONS D79), with a one-use token.
            #[cfg(all(target_os = "linux", feature = "app"))]
            {
                let _ = (app, notifications);
                if lock_store(store)?
                    .planner_overload_alert_reserve_under(alert.week_start, &token, now, choice)?
                    .is_none()
                {
                    return Ok(());
                }
                super::notifier_linux::show(super::notifier_linux::Message::overload(
                    &alert.week_start.to_string(),
                    title,
                    body,
                    token,
                ))
                .await
                .map_err(|_| UNCERTAIN.to_string())?;
            }
            #[cfg(not(any(
                windows,
                target_os = "macos",
                target_os = "android",
                all(target_os = "linux", feature = "app")
            )))]
            {
                let _ = (app, notifications, title, body, token, now);
            }
        }
        #[cfg(test)]
        Sender::Fake(fake) => {
            if lock_store(store)?
                .planner_overload_alert_reserve_under(alert.week_start, &token, now, choice)?
                .is_some()
            {
                fake.shown.push(tests::Shown {
                    week_start: alert.week_start.to_string(),
                    title,
                    body,
                    token,
                });
            }
        }
    }
    Ok(())
}

/// Consumes a clicked 과부하 주 alert's token, then shows the window and asks
/// it to open the week in the term view. The week also waits in `pending`
/// for a window that subscribes later.
pub(super) fn activate(
    store: &SharedStore,
    app: &SharedHost,
    pending: &Mutex<Option<String>>,
    token: &str,
) -> Result<bool, String> {
    let Some(week) = lock_store(store)?.planner_overload_alert_consume(token)? else {
        return Ok(false);
    };
    *pending
        .lock()
        .map_err(|_| "과부하 주 알림 이동 정보를 저장할 수 없습니다.")? = Some(week.clone());
    let handle = app.clone();
    app.run_on_main_thread(move || {
        if let Err(error) = handle.show_main_window() {
            eprintln!("Lifecycle: 알림 창 복원 실패: {error}");
        }
    })
    .map_err(|e| e.to_string())?;
    let _ = app.emit(CLICKED, week);
    Ok(true)
}

fn token() -> Result<String, String> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "과부하 주 알림 보안 토큰을 만들지 못했습니다.")?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// "4시간", "1시간 30분" or "45분", as the screens' `durationLabel`.
fn duration(minutes: i64) -> String {
    let (hours, rest) = (minutes / 60, minutes % 60);
    match (hours, rest) {
        (0, _) => format!("{rest}분"),
        (_, 0) => format!("{hours}시간"),
        _ => format!("{hours}시간 {rest}분"),
    }
}

/// Title and body: which week (this one, the next or how many weeks on,
/// with its Monday and Sunday), then what it owes against the time it has.
pub(crate) fn text(alert: &DueOverloadAlert) -> (String, String) {
    let when = match alert.weeks_ahead {
        0 => "이번 주".to_owned(),
        1 => "다음 주".to_owned(),
        weeks => format!("{weeks}주 뒤"),
    };
    let (start, end) = (alert.week_start, alert.week_end);
    let room = if alert.available_min > 0 {
        format!("쓸 수 있는 시간 {}", duration(alert.available_min))
    } else {
        "쓸 수 있는 시간 없음".to_owned()
    };
    (
        "과부하 예상 주".into(),
        format!(
            "{when}({}월 {}일–{}월 {}일)는 할 일이 쓸 수 있는 시간을 넘습니다.\n할 일 {} · {room}",
            start.month(),
            start.day(),
            end.month(),
            end.day(),
            duration(alert.owed_min),
        ),
    )
}

#[cfg(test)]
mod tests;
