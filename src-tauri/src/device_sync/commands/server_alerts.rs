//! The account's server checks and alerts (PHASE8-PLAN §2.1, §2.2 `server_settings`, §2.6; B38):
//! for a device logged in to a Rhythm 계정, its server's core runs 다시 맞추기 detection and the
//! 과부하 주 check, and pushes the computed alerts (new 사이버캠퍼스 notices and 과제·마감,
//! detected 다시 맞추기 proposals, the overloaded week) to the account's phones. The switches are
//! the account's, in the synced `server_settings` row that reaches the core with the next round;
//! this device then shows 서버가 확인합니다 instead of running them (C36's screen). A phone's own
//! 서버에서 휴대폰 알림 받기 is `push.rs`, and turning it on turns the account's alerts on.
//!
//! Nothing here sends a request: the switches travel as any synced row does.
#[cfg(feature = "app")]
use super::DeviceSyncError;
use crate::storage::server_settings::ServerSettings;
#[cfg(feature = "app")]
use crate::AppState;
use serde::{Deserialize, Serialize};

/// Where this device's computed checks run, and the account's switches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ServerChecks {
    /// This device is logged in to a Rhythm 계정: its server runs detection and the 과부하 주
    /// check (서버가 확인합니다), and the switches below are the account's. False for a device
    /// not logged in, whose own settings decide as before.
    pub on_server: bool,
    /// The server detects 다시 맞추기 proposals every five minutes (D27).
    pub replan_detection: bool,
    /// The server checks the overloaded week each day from 09:00.
    pub overload_check: bool,
    /// The server pushes its computed alerts to the account's phones.
    pub server_alerts: bool,
    /// The server also pushes the shared feed's new notices (`serve --feed`, E1), as its status
    /// said at this device's last round: a phone that takes the server's pushes then announces
    /// none of the feed's itself. False before this device heard, and for a device without an
    /// account.
    pub feed_alerts: bool,
}

/// The account's switches as the screen sends them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServerChecksInput {
    pub replan_detection: bool,
    pub overload_check: bool,
    pub server_alerts: bool,
}

/// The switches as stored with `input` in place, the 사이버캠퍼스 interval kept.
pub(crate) fn applied(stored: ServerSettings, input: ServerChecksInput) -> ServerSettings {
    ServerSettings {
        replan_detection: input.replan_detection,
        overload_check: input.overload_check,
        server_alerts: input.server_alerts,
        ..stored
    }
}

mod device {
    use super::{applied, ServerChecks, ServerChecksInput};
    use crate::device_sync::commands::account::not_logged_in;
    use crate::device_sync::commands::{admitted, DeviceSyncError};
    use crate::device_sync::runner::{Connect, DeviceSync};
    use crate::storage::Store;

    /// Where the checks run and the account's switches.
    pub(crate) fn status<C: Connect>(
        sync: &DeviceSync<C>,
    ) -> Result<ServerChecks, DeviceSyncError> {
        let settings = sync
            .with_store(Store::server_settings)
            .map_err(DeviceSyncError::storage)?;
        Ok(ServerChecks {
            on_server: sync.on_account(),
            replan_detection: settings.replan_detection,
            overload_check: settings.overload_check,
            server_alerts: settings.server_alerts,
            feed_alerts: sync.on_account() && sync.feed_on_server() == Some(true),
        })
    }

    /// Saves the account's switches, after the person changed one. Only a Rhythm 계정's device
    /// does: a device not logged in has no server that runs them. The row leaves with the
    /// next round, which this wakes.
    pub(crate) async fn set<C: Connect>(
        sync: &DeviceSync<C>,
        input: ServerChecksInput,
    ) -> Result<ServerChecks, DeviceSyncError> {
        let _lease = admitted(sync).await?;
        if !sync.on_account() {
            return Err(not_logged_in());
        }
        sync.with_store(|store| {
            store.server_save_settings(&applied(store.server_settings()?, input))
        })
        .map_err(DeviceSyncError::storage)?;
        sync.wake();
        status(sync)
    }

    /// A phone turned 서버에서 휴대폰 알림 받기 on: the account's server sends its alerts.
    #[cfg(any(target_os = "android", test))]
    pub(crate) fn alerts_on<C: Connect>(sync: &DeviceSync<C>) -> Result<(), DeviceSyncError> {
        sync.with_store(|store| {
            let stored = store.server_settings()?;
            if stored.server_alerts {
                return Ok(());
            }
            store.server_save_settings(&crate::storage::server_settings::ServerSettings {
                server_alerts: true,
                ..stored
            })
        })
        .map_err(DeviceSyncError::storage)?;
        sync.wake();
        Ok(())
    }
}
pub(crate) use device::*;

/// 서버가 확인합니다's status and the account's switches (C36).
#[cfg(feature = "app")]
#[tauri::command]
pub fn device_sync_server_checks(
    state: tauri::State<'_, AppState>,
) -> Result<ServerChecks, DeviceSyncError> {
    status(&state.device_sync)
}

/// Saves the account's switches (C36).
#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_server_checks_set(
    state: tauri::State<'_, AppState>,
    input: ServerChecksInput,
) -> Result<ServerChecks, DeviceSyncError> {
    set(&state.device_sync, input).await
}

#[cfg(test)]
mod tests;
