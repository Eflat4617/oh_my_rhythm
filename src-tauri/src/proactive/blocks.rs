//! Block reminders (PHASE2-PLAN §2.9, DECISIONS D5, D20), sent from the
//! scheduler loop while Rhythm is open. Store picks the planner blocks that
//! start within ten minutes and reserves each handoff, so a reminder held back
//! by quiet hours, the shared rate limit or a full response queue is tried
//! again on a later pass until its block starts, never after (SERVER-SPEC
//! §6.5). A reserved reminder whose handoff fails is never sent again. A click
//! opens 오늘 through a one-use token; on Windows the toast carries the todo
//! reminders' link (`rhythm-win://reminder/`), whose handler tries both.
//! With the 열람실 choice "집중과 함께 쓰기" on, the reminder also carries the
//! display room's fresh seat observation (DECISIONS D41): one the user's own
//! check left in memory, never a new request (`studium::focus`).
use super::scheduler::{lock_store, notification_authorization_permits, NotificationState};
use crate::host::SharedHost;
use crate::{
    archive::sync::SharedStore, storage::proactive::DueBlockReminder,
    studium::controller::Controller as Studium,
};
use ohmydate_domain::Instant;
use std::sync::Mutex;
use tokio::sync::watch;

/// What a clicked block reminder raises in the window, with the block's id.
pub(crate) const CLICKED: &str = "planner://block-reminder-clicked";
#[cfg(any(
    windows,
    target_os = "macos",
    target_os = "android",
    all(target_os = "linux", feature = "app")
))]
const UNCERTAIN: &str = "블록 알림 전달 결과를 확인하지 못했습니다. 자동 재전송하지 않습니다.";

/// Where a pass hands its reminders.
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
    async fn authorization(&self) -> String {
        match self {
            Self::Os { .. } => {
                crate::notification_permission::notification_authorization_status().await
            }
            #[cfg(test)]
            Self::Fake(fake) => fake.authorization.into(),
        }
    }
    /// Whether no further reminder can be followed now.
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
    let studium = notifications.studium.clone();
    pass(store, &studium, Sender::Os { app, notifications }, stop).await
}

/// One pass over the blocks about to start.
async fn pass(
    store: &SharedStore,
    studium: &Studium,
    mut sender: Sender<'_>,
    stop: &watch::Receiver<bool>,
) -> Result<(), String> {
    let (now, due, clock, seats) = {
        let store = lock_store(store)?;
        let now = store.planner_now();
        let due = store.planner_due_block_reminders(now)?;
        let clock = store.settings()?.clock_format;
        // Seat observations carry the real clock's times, not the planner's.
        // A line that cannot be read leaves the reminder without one.
        let seats = if due.is_empty() {
            None
        } else {
            crate::studium::focus::reminder_line(
                &store,
                studium,
                chrono::Utc::now().timestamp(),
                &clock,
            )
            .unwrap_or_else(|error| {
                eprintln!("Block reminder seats: {error}");
                None
            })
        };
        (now, due, clock, seats)
    };
    if due.is_empty() {
        return Ok(());
    }
    if !notification_authorization_permits(&sender.authorization().await, false) {
        return Ok(());
    }
    for reminder in due {
        if *stop.borrow() || sender.full() {
            break;
        }
        let token = token()?;
        let (title, body) = text(&reminder, &clock, seats.as_deref());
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
                        .planner_block_reminder_reserve(&reminder.block_id, &token, now)?
                        .is_none()
                    {
                        continue;
                    }
                    // The synchronous handoff shares Store with settings and disable.
                    super::windows_notification::show(prepared)
                        .map_err(|_| UNCERTAIN.to_string())?;
                }
                #[cfg(target_os = "macos")]
                {
                    if lock_store(store)?
                        .planner_block_reminder_reserve(&reminder.block_id, &token, now)?
                        .is_none()
                    {
                        continue;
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
                    let pending = notifications.pending_block.clone();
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
                            eprintln!("Block reminder activation: {error}");
                        }
                    });
                }
                // A block the OS did not hold (it became due before it could
                // be scheduled, `proactive::android`): sent now, with a
                // one-use token.
                #[cfg(target_os = "android")]
                {
                    let _ = (app, notifications);
                    if lock_store(store)?
                        .planner_block_reminder_reserve(&reminder.block_id, &token, now)?
                        .is_none()
                    {
                        continue;
                    }
                    super::notifier_android::show(
                        super::notifier_android::Channel::Planner,
                        &title,
                        &body,
                        "block-token",
                        &token,
                    )
                    .await
                    .map_err(|_| UNCERTAIN.to_string())?;
                }
                // While the app runs (DECISIONS D79); a click brings the
                // token back (`Scheduler::handle_linux_click`).
                #[cfg(all(target_os = "linux", feature = "app"))]
                {
                    let _ = (app, notifications);
                    if lock_store(store)?
                        .planner_block_reminder_reserve(&reminder.block_id, &token, now)?
                        .is_none()
                    {
                        continue;
                    }
                    super::notifier_linux::show(super::notifier_linux::Message::block(
                        &reminder.block_id,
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
                    return Ok(());
                }
            }
            #[cfg(test)]
            Sender::Fake(fake) => {
                if lock_store(store)?
                    .planner_block_reminder_reserve(&reminder.block_id, &token, now)?
                    .is_some()
                {
                    fake.shown.push(tests::Shown {
                        block_id: reminder.block_id,
                        title,
                        body,
                        token,
                    });
                }
            }
        }
    }
    Ok(())
}

/// Consumes a clicked block reminder's token, then shows the window and asks
/// it to open 오늘. The block's id also waits in `pending` for a window that
/// subscribes later.
pub(super) fn activate(
    store: &SharedStore,
    app: &SharedHost,
    pending: &Mutex<Option<String>>,
    token: &str,
) -> Result<bool, String> {
    let Some(block) = lock_store(store)?.planner_block_reminder_consume(token)? else {
        return Ok(false);
    };
    *pending
        .lock()
        .map_err(|_| "블록 알림 이동 정보를 저장할 수 없습니다.")? = Some(block.clone());
    let handle = app.clone();
    app.run_on_main_thread(move || {
        if let Err(error) = handle.show_main_window() {
            eprintln!("Lifecycle: 알림 창 복원 실패: {error}");
        }
    })
    .map_err(|e| e.to_string())?;
    let _ = app.emit(CLICKED, block);
    Ok(true)
}

fn token() -> Result<String, String> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "블록 알림 보안 토큰을 만들지 못했습니다.")?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Title and body, with the block's times in this device's zone and the
/// user's 12/24-hour format, as 오늘 shows them, and the seat line, if any,
/// last.
pub(super) fn text(
    reminder: &DueBlockReminder,
    clock: &str,
    seats: Option<&str>,
) -> (String, String) {
    text_in(reminder, clock, seats, &chrono::Local)
}
fn text_in<Z: chrono::TimeZone>(
    reminder: &DueBlockReminder,
    clock: &str,
    seats: Option<&str>,
    zone: &Z,
) -> (String, String)
where
    Z::Offset: std::fmt::Display,
{
    let time = |at: Instant| {
        let wall = chrono::DateTime::from_timestamp_millis(at.epoch_ms())
            .map(|at| at.with_timezone(zone).format("%H:%M").to_string())
            .unwrap_or_default();
        super::reminders::wall_time(&wall, clock)
    };
    let mut body = format!(
        "{}\n{}–{}",
        reminder.title,
        time(reminder.start_at),
        time(reminder.end_at)
    );
    if let Some(seats) = seats {
        body.push('\n');
        body.push_str(seats);
    }
    ("곧 시작하는 블록".into(), body)
}

#[cfg(test)]
mod tests;
