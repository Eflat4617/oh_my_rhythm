#[cfg(any(target_os = "android", test))]
mod android;
mod blocks;
mod notification;
#[cfg(target_os = "android")]
mod notifier_android;
#[cfg(all(target_os = "linux", feature = "app"))]
mod notifier_linux;
mod overload;
mod reminders;
mod replan;
pub mod scheduler;
#[cfg(windows)]
pub(crate) mod windows_notification;

use crate::storage::{
    proactive::{ProactiveHistoryItem, ProactiveSchedulerStatus, ProactiveSettings},
    Store,
};
#[cfg(feature = "app")]
use crate::AppState;
use serde::Serialize;
#[cfg(feature = "app")]
use tauri::State;

#[cfg(target_os = "android")]
pub(crate) use android::authorization as android_authorization;
pub use notification::NotificationActivation;
#[cfg(target_os = "android")]
pub(crate) use notifier_android::{
    channel_words as android_channel_words, exact_alarms as android_exact_alarms,
    permission_state as android_permission_state, plugin as android_plugin, ready as android_ready,
    request_permission as android_request_permission, resumed as android_resumed,
    scheduled as android_scheduled, show as android_show, Channel as AndroidChannel,
};
#[cfg(all(target_os = "linux", feature = "app"))]
pub(crate) use notifier_linux::{
    authorization as linux_authorization, init as linux_init, show as linux_show,
    state as linux_state, Message as LinuxMessage,
};
#[cfg(windows)]
pub(crate) use reminders::{
    token_from_uri as reminder_token_from_uri, token_prefix as reminder_prefix,
};
pub use scheduler::Scheduler;

/// A device's words for its computed alerts, which a server's core sends the
/// account's phones as push (PHASE8-PLAN §2.6, `headless/alerts.rs`): the
/// same titles and bodies the device shows.
#[cfg(feature = "headless")]
pub(crate) mod words {
    pub(crate) use super::notification::{digest_text, eligible, DeliveryItem, CANDIDATE_LIMIT};
    pub(crate) use super::overload::text as overload_text;
    pub(crate) use super::replan::{text as replan_text, DETECTION_INTERVAL};
}

#[derive(Clone, Debug, Serialize)]
pub struct ProactiveSnapshot {
    pub settings: ProactiveSettings,
    pub scheduler: ProactiveSchedulerStatus,
    pub history: Vec<ProactiveHistoryItem>,
    /// One-shot fallback for a notification click received before the UI subscribed.
    pub pending_activation: Option<NotificationActivation>,
    /// Tauri's desktop permission API reports a default rather than authorization.
    pub notification_permission: &'static str,
}

fn snapshot(
    store: &Store,
    pending_activation: Option<NotificationActivation>,
) -> Result<ProactiveSnapshot, String> {
    Ok(ProactiveSnapshot {
        settings: store.proactive_settings()?,
        scheduler: store.proactive_scheduler_status()?,
        history: store.proactive_history(50)?,
        pending_activation,
        notification_permission: "unknown",
    })
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn proactive_snapshot(state: State<'_, AppState>) -> Result<ProactiveSnapshot, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = scheduler::lock_store(&state.store)?;
    snapshot(&store, state.proactive.take_activation()?)
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn proactive_save(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    settings: ProactiveSettings,
) -> Result<ProactiveSnapshot, String> {
    let _lease = state.operation_gate.shared().await?;
    let saved = {
        let store = scheduler::lock_store(&state.store)?;
        let persisted_settings = store.proactive_settings()?;
        let settings = preserve_lifecycle_settings(settings, &persisted_settings);
        store.proactive_save_settings(&settings)?;
        snapshot(&store, state.proactive.take_activation()?)?
    };
    // A phone with server push registers its categories, sensitivity and quiet hours again.
    #[cfg(target_os = "android")]
    crate::device_sync::push_android::settings_changed(&app);
    #[cfg(not(target_os = "android"))]
    let _ = app;
    Ok(saved)
}

fn preserve_lifecycle_settings(
    mut settings: ProactiveSettings,
    persisted: &ProactiveSettings,
) -> ProactiveSettings {
    settings.close_to_background = persisted.close_to_background;
    settings.launch_at_login = persisted.launch_at_login;
    settings.start_hidden = persisted.start_hidden;
    settings
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn proactive_history(
    state: State<'_, AppState>,
    limit: Option<usize>,
) -> Result<Vec<ProactiveHistoryItem>, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = scheduler::lock_store(&state.store)?;
    store.proactive_history(limit.unwrap_or(50))
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn proactive_clear_history(
    state: State<'_, AppState>,
) -> Result<ProactiveSnapshot, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = scheduler::lock_store(&state.store)?;
    store.proactive_clear_history()?;
    snapshot(&store, state.proactive.take_activation()?)
}

/// One-shot fallback for a reminder click received before the UI subscribed to
/// `calendar://reminder-clicked`: the todo's day while the calendar is still on.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn calendar_reminder_activation(
    state: State<'_, AppState>,
) -> Result<Option<String>, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = scheduler::lock_store(&state.store)?;
    let day = state.proactive.take_reminder_activation()?;
    Ok(day.filter(|_| store.enabled(crate::extensions::CALENDAR).unwrap_or(false)))
}

/// One-shot fallback for a block reminder click received before the UI
/// subscribed to `planner://block-reminder-clicked`: the block's id, for 오늘,
/// while the planner is still on.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_block_reminder_activation(
    state: State<'_, AppState>,
) -> Result<Option<String>, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = scheduler::lock_store(&state.store)?;
    let block = state.proactive.take_block_activation()?;
    Ok(block.filter(|_| store.enabled(crate::extensions::PLANNER).unwrap_or(false)))
}

/// One-shot fallback for a 다시 맞추기 alert click received before the UI
/// subscribed to `planner://replan-alert-clicked`: the proposal's id, for
/// 오늘, while the planner is still on.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_replan_alert_activation(
    state: State<'_, AppState>,
) -> Result<Option<String>, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = scheduler::lock_store(&state.store)?;
    let proposal = state.proactive.take_replan_activation()?;
    Ok(proposal.filter(|_| store.enabled(crate::extensions::PLANNER).unwrap_or(false)))
}

/// One-shot fallback for a 과부하 주 alert click received before the UI
/// subscribed to `planner://overload-alert-clicked`: the week's Monday, for
/// the term view, while the planner and 학기 are still on.
#[cfg(feature = "app")]
#[tauri::command]
pub async fn planner_overload_alert_activation(
    state: State<'_, AppState>,
) -> Result<Option<String>, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = scheduler::lock_store(&state.store)?;
    let week = state.proactive.take_overload_activation()?;
    Ok(week.filter(|_| {
        store.enabled(crate::extensions::PLANNER).unwrap_or(false)
            && store.enabled(crate::extensions::SEMESTER).unwrap_or(false)
    }))
}

#[cfg(all(test, windows))]
mod native_validation;
#[cfg(test)]
mod tests;
