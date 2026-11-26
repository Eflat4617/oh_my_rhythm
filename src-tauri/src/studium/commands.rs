use super::{controller::CompletionHandle, model::Snapshot};
#[cfg(feature = "app")]
use crate::AppState;
use crate::{
    archive::sync::{SharedStore, Transport},
    operation_gate::{AdmissionGate, AdmissionLease, MaintenanceReservation},
    storage::Store,
    Core,
};
use std::sync::{atomic::AtomicBool, Arc};

fn snapshot(state: &Core, store: &Store) -> Result<Snapshot, String> {
    snapshot_with_store(&state.studium, store)
}

fn snapshot_with_store(
    controller: &super::controller::Controller,
    store: &Store,
) -> Result<Snapshot, String> {
    let mut value = controller.snapshot(store.studium_preferences()?)?;
    value.automatic.interval_minutes = store.studium_auto_interval()?;
    value.favorites = store.studium_favorites()?;
    value.alert_rules = store.studium_alert_rules()?;
    value.focus = store.studium_focus()?;
    Ok(value)
}

#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn studium_save_alert(
    state: tauri::State<'_, AppState>,
    room_id: String,
    enabled: bool,
    kind: String,
    minimum: u32,
) -> Result<Snapshot, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = state.store.lock().map_err(|_| "설정 잠금 오류")?;
    store.studium_save_alert_rule(
        &room_id,
        &super::model::AlertRuleInput {
            enabled,
            kind,
            minimum,
        },
    )?;
    // Rule editing invalidates old candidates but never observes old results.
    state.studium_views.refresh();
    snapshot(&state, &store)
}

#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn studium_notification_activation(
    state: tauri::State<'_, AppState>,
) -> Result<Option<String>, String> {
    let _lease = state.operation_gate.shared().await?;
    state.studium_notifications.take_activation()
}

#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn studium_save_favorites(
    state: tauri::State<'_, AppState>,
    room_id: String,
    seat_numbers: Vec<u32>,
) -> Result<Snapshot, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = state.store.lock().map_err(|_| "설정 잠금 오류")?;
    let value = save_favorites_with_store(&state.studium, &store, &room_id, &seat_numbers)?;
    state.studium_views.refresh();
    Ok(value)
}

fn save_favorites_with_store(
    controller: &super::controller::Controller,
    store: &Store,
    room_id: &str,
    seat_numbers: &[u32],
) -> Result<Snapshot, String> {
    store.studium_save_favorites(room_id, seat_numbers)?;
    snapshot_with_store(controller, store)
}

#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn studium_save_interval(
    state: tauri::State<'_, AppState>,
    interval_minutes: u32,
) -> Result<Snapshot, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = state.store.lock().map_err(|_| "설정 잠금 오류")?;
    store.studium_save_auto_interval(interval_minutes)?;
    // Saving changes the next cycle's interval, never wakes the current timer.
    state.studium_views.refresh();
    snapshot(&state, &store)
}

/// "집중과 함께 쓰기" (DECISIONS D41): saves the choice only. No seat check
/// starts, and nothing it turns on ever asks the school server.
#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn studium_save_focus(
    state: tauri::State<'_, AppState>,
    enabled: bool,
) -> Result<Snapshot, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = state.store.lock().map_err(|_| "설정 잠금 오류")?;
    let value = save_focus_with_store(&state.studium, &store, enabled)?;
    // The mini window reads the choice from the snapshot it is sent.
    state.studium_views.refresh();
    Ok(value)
}

fn save_focus_with_store(
    controller: &super::controller::Controller,
    store: &Store,
    enabled: bool,
) -> Result<Snapshot, String> {
    store.studium_save_focus(enabled)?;
    snapshot_with_store(controller, store)
}

#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn studium_automatic_start(
    state: tauri::State<'_, AppState>,
) -> Result<Snapshot, String> {
    let value = automatic_start_with_transport(
        &state.studium,
        &state.operation_gate,
        &state.maintenance_shutdown,
        &state.store,
        state.network.clone(),
    )
    .await?;
    state.studium_views.refresh();
    Ok(value)
}

pub(crate) async fn automatic_start_with_transport<T: Transport + Clone + 'static>(
    controller: &Arc<super::controller::Controller>,
    gate: &Arc<AdmissionGate>,
    shutdown: &Arc<AtomicBool>,
    shared_store: &SharedStore,
    transport: T,
) -> Result<Snapshot, String> {
    let _lease = gate.shared().await?;
    let store = shared_store.lock().map_err(|_| "설정 잠금 오류")?;
    gate.ensure_open()?;
    if shutdown.load(std::sync::atomic::Ordering::Acquire) {
        return Err("Rhythm을 종료하고 있습니다.".into());
    }
    if !store.enabled(crate::extensions::STUDIUM)? {
        return Err("Studium 확장 기능이 꺼져 있습니다.".into());
    }
    store.studium_auto_interval()?;
    controller.start_automatic(
        shared_store.clone(),
        gate.clone(),
        shutdown.clone(),
        transport,
    )?;
    snapshot_with_store(controller, &store)
}

#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn studium_automatic_pause(
    state: tauri::State<'_, AppState>,
) -> Result<Snapshot, String> {
    let _lease = state.operation_gate.shared().await?;
    let completion = {
        let _store = state.store.lock().map_err(|_| "설정 잠금 오류")?;
        state.studium.pause_automatic()
    };
    if let Some(completion) = completion {
        completion.wait().await;
    }
    state.studium_views.refresh();
    let store = state.store.lock().map_err(|_| "설정 잠금 오류")?;
    snapshot(&state, &store)
}

#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn studium_snapshot(
    state: tauri::State<'_, AppState>,
) -> Result<Snapshot, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = state.store.lock().map_err(|_| "설정 잠금 오류")?;
    snapshot(&state, &store)
}

#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn studium_status(state: tauri::State<'_, AppState>) -> Result<Snapshot, String> {
    studium_snapshot(state).await
}

#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn studium_save_preferences(
    state: tauri::State<'_, AppState>,
    room_ids: Vec<String>,
    view_room: String,
) -> Result<Snapshot, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = state.store.lock().map_err(|_| "설정 잠금 오류")?;
    state.studium.ensure_idle()?;
    store.studium_save_preferences(&room_ids, &view_room)?;
    state.studium_views.refresh();
    snapshot(&state, &store)
}

#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn studium_set_view_room(
    state: tauri::State<'_, AppState>,
    room_id: String,
) -> Result<Snapshot, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = state.store.lock().map_err(|_| "설정 잠금 오류")?;
    store.studium_set_view_room(&room_id)?;
    state.studium_views.refresh();
    snapshot(&state, &store)
}

#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn studium_start(state: tauri::State<'_, AppState>) -> Result<Snapshot, String> {
    start_with_transport(
        &state.studium,
        &state.operation_gate,
        &state.maintenance_shutdown,
        &state.store,
        state.network.clone(),
    )
    .await
}

/// The IPC command and in-process callers use the same admission boundary.
/// Transport injection lets command tests observe requests without a live server.
pub(crate) async fn start_with_transport<T: Transport + 'static>(
    controller: &Arc<super::controller::Controller>,
    gate: &Arc<AdmissionGate>,
    shutdown: &AtomicBool,
    shared_store: &SharedStore,
    transport: T,
) -> Result<Snapshot, String> {
    let lease = gate.shared().await?;
    register(controller, gate, shutdown, shared_store, transport, lease)
}

fn register<T: Transport + 'static>(
    controller: &Arc<super::controller::Controller>,
    gate: &AdmissionGate,
    shutdown: &AtomicBool,
    shared_store: &SharedStore,
    transport: T,
    lease: AdmissionLease,
) -> Result<Snapshot, String> {
    let store = shared_store.lock().map_err(|_| "설정 잠금 오류")?;
    // Registration and cancellation share Store's boundary. A lease admitted
    // just before maintenance/exit must not register after their cancel pass.
    gate.ensure_open()?;
    if shutdown.load(std::sync::atomic::Ordering::Acquire) {
        return Err("Rhythm을 종료하고 있습니다.".into());
    }
    if !store.enabled(crate::extensions::STUDIUM)? {
        return Err("열람실 확장 기능이 꺼져 있습니다.".into());
    }
    controller.start(
        store.studium_preferences()?,
        transport,
        shared_store.clone(),
        lease,
    )?;
    snapshot_with_store(controller, &store)
}

/// Cancellation and admission serialize on Store. The returned handle belongs
/// to the cancelled generation even if a later enable starts another job.
pub(crate) fn cancel_at_boundary(
    store: &SharedStore,
    controller: &super::controller::Controller,
) -> Result<Option<CompletionHandle>, String> {
    let _store = store.lock().map_err(|_| "설정 잠금 오류")?;
    controller.cancel();
    Ok(controller.completion())
}

/// Failure before maintenance preparation returns drops the reservation and
/// reopens admission; no scheduler or AI work has been stopped at this point.
pub(crate) fn reserve_maintenance(
    gate: &Arc<AdmissionGate>,
    store: &SharedStore,
    controller: &super::controller::Controller,
) -> Result<(MaintenanceReservation, Option<CompletionHandle>), String> {
    let reservation = gate.close()?;
    let _store = store.lock().map_err(|_| "설정 잠금 오류")?;
    controller.cancel_for_maintenance();
    Ok((reservation, controller.completion()))
}

#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn studium_cancel(
    state: tauri::State<'_, AppState>,
    job_id: u64,
) -> Result<Snapshot, String> {
    let _lease = state.operation_gate.shared().await?;
    let store = state.store.lock().map_err(|_| "설정 잠금 오류")?;
    state.studium.cancel_job(job_id)?;
    state.studium_views.refresh();
    snapshot(&state, &store)
}

// Turning 열람실 off goes through the app's extension switch (`commands.rs`).
#[cfg(all(test, feature = "app"))]
mod tests;
