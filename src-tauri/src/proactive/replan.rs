//! 다시 맞추기 detection and alerts (DECISIONS D5, D27; PHASE3-PLAN §2.7),
//! run from the scheduler loop while Rhythm is open. Detection is off until
//! the user turns it on; then the first wake after that runs a pass and every
//! five minutes another (SERVER-SPEC §6.7.5), each in one write transaction.
//! The proposals it made are announced like block reminders: Store reserves
//! each handoff, a proposal held back by quiet hours, the shared rate limit
//! or a full response queue is tried again on a later pass until it expires,
//! and a reserved one is never sent again. A click opens the proposal on 오늘
//! through a one-use token; on Windows the toast carries the todo reminders'
//! link (`rhythm-win://reminder/`), whose handler tries every kind.
use super::scheduler::{lock_store, notification_authorization_permits, NotificationState};
use crate::host::SharedHost;
use crate::{archive::sync::SharedStore, storage::proactive::DueReplanAlert};
use ohmydate_domain::ReplanTriggerKind;
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::watch;

/// What a clicked 다시 맞추기 alert raises in the window, with the proposal's id.
pub(crate) const CLICKED: &str = "planner://replan-alert-clicked";
/// How often detection runs while it is on (DECISIONS D27).
pub(crate) const DETECTION_INTERVAL: Duration = Duration::from_secs(5 * 60);
#[cfg(any(
    windows,
    target_os = "macos",
    target_os = "android",
    all(target_os = "linux", feature = "app")
))]
const UNCERTAIN: &str =
    "다시 맞추기 알림 전달 결과를 확인하지 못했습니다. 자동 재전송하지 않습니다.";

/// When detection next runs. It lives with the scheduler loop, so a launch
/// runs a pass at its first wake once detection is on.
#[derive(Debug, Default)]
pub(super) struct Detection {
    next: Option<std::time::Instant>,
}

impl Detection {
    /// One scheduler wake at `now` (monotonic): a detection pass when
    /// detection is on and due. Turning it off forgets the schedule, so
    /// turning it on again runs a pass at the next wake. Returns whether a
    /// pass ran.
    pub(super) fn wake(
        &mut self,
        store: &SharedStore,
        now: std::time::Instant,
    ) -> Result<bool, String> {
        let store = lock_store(store)?;
        if !store.planner_replan_detection_allowed()? {
            self.next = None;
            return Ok(false);
        }
        if self.next.is_some_and(|next| now < next) {
            return Ok(false);
        }
        // A failed pass waits for the next interval too.
        self.next = now.checked_add(DETECTION_INTERVAL);
        let Some(run) = store.planner_detect_replans()? else {
            return Ok(false);
        };
        for (plan, code) in &run.failed {
            eprintln!(
                "Planner: 다시 맞추기 감지를 건너뛴 계획 {plan}: {}",
                code.as_str()
            );
        }
        Ok(true)
    }
}

/// Runs detection when due; a failure is logged and does not stop the wake.
pub(super) fn detect(store: &SharedStore, detection: &mut Detection) {
    if let Err(error) = detection.wake(store, std::time::Instant::now()) {
        eprintln!("Planner: 다시 맞추기 감지 실패: {error}");
    }
}

/// Where a pass hands its alerts.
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
    pass(store, Sender::Os { app, notifications }, stop).await
}

/// One pass over the detected proposals not yet announced.
async fn pass(
    store: &SharedStore,
    mut sender: Sender<'_>,
    stop: &watch::Receiver<bool>,
) -> Result<(), String> {
    let (now, due) = {
        let store = lock_store(store)?;
        let now = store.planner_now();
        (now, store.planner_due_replan_alerts(now)?)
    };
    if due.is_empty() {
        return Ok(());
    }
    if !notification_authorization_permits(&sender.authorization().await, false) {
        return Ok(());
    }
    for alert in due {
        if *stop.borrow() || sender.full() {
            break;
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
                        .planner_replan_alert_reserve(&alert.proposal_id, &token, now)?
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
                        .planner_replan_alert_reserve(&alert.proposal_id, &token, now)?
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
                    let pending = notifications.pending_replan.clone();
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
                            eprintln!("Replan alert activation: {error}");
                        }
                    });
                }
                // While the app lives (DECISIONS D59), with a one-use token.
                #[cfg(target_os = "android")]
                {
                    let _ = (app, notifications);
                    if lock_store(store)?
                        .planner_replan_alert_reserve(&alert.proposal_id, &token, now)?
                        .is_none()
                    {
                        continue;
                    }
                    super::notifier_android::show(
                        super::notifier_android::Channel::Proposals,
                        &title,
                        &body,
                        "replan",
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
                        .planner_replan_alert_reserve(&alert.proposal_id, &token, now)?
                        .is_none()
                    {
                        continue;
                    }
                    super::notifier_linux::show(super::notifier_linux::Message::replan(
                        &alert.proposal_id,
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
                    .planner_replan_alert_reserve(&alert.proposal_id, &token, now)?
                    .is_some()
                {
                    fake.shown.push(tests::Shown {
                        proposal_id: alert.proposal_id,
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

/// Consumes a clicked 다시 맞추기 alert's token, then shows the window and
/// asks it to open the proposal on 오늘. The proposal's id also waits in
/// `pending` for a window that subscribes later.
pub(super) fn activate(
    store: &SharedStore,
    app: &SharedHost,
    pending: &Mutex<Option<String>>,
    token: &str,
) -> Result<bool, String> {
    let Some(proposal) = lock_store(store)?.planner_replan_alert_consume(token)? else {
        return Ok(false);
    };
    *pending
        .lock()
        .map_err(|_| "다시 맞추기 알림 이동 정보를 저장할 수 없습니다.")? = Some(proposal.clone());
    let handle = app.clone();
    app.run_on_main_thread(move || {
        if let Err(error) = handle.show_main_window() {
            eprintln!("Lifecycle: 알림 창 복원 실패: {error}");
        }
    })
    .map_err(|e| e.to_string())?;
    let _ = app.emit(CLICKED, proposal);
    Ok(true)
}

fn token() -> Result<String, String> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| "다시 맞추기 알림 보안 토큰을 만들지 못했습니다.")?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Title and body: why detection proposed a new schedule, then the tasks it
/// affects (the first one's title and how many more).
pub(crate) fn text(alert: &DueReplanAlert) -> (String, String) {
    let why = match alert.kind {
        ReplanTriggerKind::DeadlineRisk => "마감까지 시간이 빠듯한 할 일이 있습니다.",
        ReplanTriggerKind::CommitmentConflict => "약속과 겹치는 블록이 있습니다.",
        ReplanTriggerKind::EarlyCompletion => "예상보다 빨리 끝나 가는 할 일이 있습니다.",
        ReplanTriggerKind::UserRequest => "새 일정을 제안했습니다.",
    };
    let body = match alert.titles.as_slice() {
        [] => why.to_owned(),
        [only] => format!("{why}\n{only}"),
        [first, rest @ ..] => format!("{why}\n{first} 외 {}개", rest.len()),
    };
    ("다시 맞추기 제안".into(), body)
}

#[cfg(test)]
mod tests;
