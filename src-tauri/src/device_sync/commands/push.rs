//! Server push's commands on a phone (PHASE8-PLAN §2.6, §2.8; DECISIONS D88; docs/SYNC.md
//! "Push"): the status and the switch of 서버에서 휴대폰 알림 받기 (C36's screen), and keeping
//! the registration current. Push sits on a Rhythm 계정 (B34): only a logged-in phone registers,
//! with the token Firebase gave it, a push key it drew, its notification categories, its notice
//! sensitivity and its quiet hours in its time zone. The phone's Kotlin half keeps the key and
//! opens what comes (`push_android.rs`, `src-tauri/gen/android/push`); the choice lives in the
//! phone's own preferences, never in SQLite, a backup or device sync.
//!
//! Requests go only to the paired account server, with the store unlocked (I13), and only from
//! these commands and the refresh that follows a start, a new token or a save of the notification
//! settings while push is on (I1).
#[cfg(feature = "app")]
use super::DeviceSyncError;
#[cfg(all(feature = "app", not(target_os = "android")))]
use crate::device_sync::push;
#[cfg(feature = "app")]
use crate::device_sync::push::DevicePushStatus;
#[cfg(feature = "app")]
use crate::AppState;

/// What only a phone does: registering, unregistering and keeping the registration current.
#[cfg(any(target_os = "android", test))]
mod phone {
    use super::super::{admitted, paired, remote_error, DeviceSyncError};
    use crate::device_sync::origin::Origin;
    use crate::device_sync::push::{self, DevicePushStatus, Enabled, Phone};
    use crate::device_sync::runner::{Connect, DeviceSync};
    use crate::device_sync::token::Token;
    use crate::device_sync::transport::{Remote, RemoteError, Transport};
    use crate::storage::Store;

    /// The phone's half of push as the commands use it: the Kotlin plugin on Android
    /// (`push_android.rs`), a fake in tests.
    pub(crate) trait PhonePush {
        /// What the build and the phone allow and what it keeps; `None` in a build without push.
        async fn phone(&self) -> Option<Phone>;
        /// Firebase's token and a new push key for this device's server-side id.
        async fn enable(&self, device: &str) -> Result<Enabled, String>;
        /// Deletes the keys and the token; `true` when Firebase deleted the token.
        async fn disable(&self) -> Result<bool, String>;
    }

    fn unavailable(reason: &'static str) -> DeviceSyncError {
        DeviceSyncError::new("push_unavailable", reason)
    }

    fn failed(message: String) -> DeviceSyncError {
        DeviceSyncError::new("push_failed", message)
    }

    /// The paired account server and this device's token; `None` unless logged in to a Rhythm 계정.
    fn account<C: Connect>(sync: &DeviceSync<C>) -> Option<(Origin, Token)> {
        let (origin, token) = paired(sync).ok()?;
        matches!(sync.login(&origin), Ok(Some(_))).then_some((origin, token))
    }

    /// This device's id on the server: what the server seals its pushes for.
    async fn device_id<T: Transport>(remote: &Remote<'_, T>) -> Result<String, DeviceSyncError> {
        remote
            .devices()
            .await
            .map_err(remote_error)?
            .into_iter()
            .find(|device| device.current && device.revoked_at_ms.is_none())
            .map(|device| device.id)
            .ok_or_else(|| {
                DeviceSyncError::problem(crate::device_sync::runner::Problem::Unauthorized)
            })
    }

    /// A new token and key from the phone, registered with the server. A registration the server
    /// refuses takes the token and the key back off the phone.
    async fn register<C: Connect, P: PhonePush>(
        sync: &DeviceSync<C>,
        phone: &P,
        remote: &Remote<'_, C::Transport>,
    ) -> Result<(), DeviceSyncError> {
        let device = device_id(remote).await?;
        let enabled = phone.enable(&device).await.map_err(failed)?;
        let registered = match sync.with_store(Store::proactive_effective_settings) {
            Ok(settings) => match push::register_body(&enabled, &settings) {
                Ok(body) => remote.push_register(&body).await.map_err(remote_error),
                Err(_) => Err(failed(
                    "휴대폰 알림 등록을 만들지 못했습니다. 다시 시도해 주세요.".to_owned(),
                )),
            },
            Err(error) => Err(DeviceSyncError::storage(error)),
        };
        if registered.is_err() {
            let _ = phone.disable().await;
        }
        registered.map(|_| ())
    }

    /// The status with what the account's server says, when it can be asked.
    async fn status_with<C: Connect, P: PhonePush>(
        sync: &DeviceSync<C>,
        phone: &P,
    ) -> DevicePushStatus {
        let state = phone.phone().await;
        let mut status = DevicePushStatus::of(state.as_ref());
        if !status.available {
            return status;
        }
        let Some((origin, token)) = account(sync) else {
            return DevicePushStatus::refused(push::NOT_LOGGED_IN);
        };
        let transport = sync.connect(&origin);
        let remote = Remote {
            transport: &transport,
            token: token.expose(),
        };
        match remote.push_state().await {
            Ok(served) if !served.providers.iter().any(|name| name == push::PROVIDER) => {
                DevicePushStatus::refused(push::NOT_SERVED)
            }
            Ok(served) => {
                if status.enabled {
                    status.registered = Some(served.registration.is_some());
                }
                status
            }
            // Unreachable: what the phone keeps, the server's word unknown.
            Err(_) => status,
        }
    }

    /// 서버에서 휴대폰 알림 받기's status (C36).
    pub(crate) async fn status<C: Connect, P: PhonePush>(
        sync: &DeviceSync<C>,
        phone: &P,
    ) -> Result<DevicePushStatus, DeviceSyncError> {
        let _lease = admitted(sync).await?;
        Ok(status_with(sync, phone).await)
    }

    /// 서버에서 휴대폰 알림 받기 on or off, after the person pressed the switch. On needs a phone that
    /// can receive push, a Rhythm 계정 and a server that sends it; off unregisters when the server can
    /// be reached and deletes the phone's token and keys either way (a token Firebase deleted makes
    /// the server drop the registration at its next push).
    pub(crate) async fn set<C: Connect, P: PhonePush>(
        sync: &DeviceSync<C>,
        phone: &P,
        enabled: bool,
    ) -> Result<DevicePushStatus, DeviceSyncError> {
        let _lease = admitted(sync).await?;
        if enabled {
            let state = phone.phone().await;
            if let Some(reason) = push::unavailable(state.as_ref()) {
                return Err(unavailable(reason));
            }
            let (origin, token) = account(sync).ok_or_else(|| unavailable(push::NOT_LOGGED_IN))?;
            let transport = sync.connect(&origin);
            let remote = Remote {
                transport: &transport,
                token: token.expose(),
            };
            let served = remote.push_state().await.map_err(remote_error)?;
            if !served.providers.iter().any(|name| name == push::PROVIDER) {
                return Err(unavailable(push::NOT_SERVED));
            }
            register(sync, phone, &remote).await?;
            // The account's server computes and sends the alerts this phone now takes (B38).
            super::super::server_alerts::alerts_on(sync)?;
        } else {
            if let Some((origin, token)) = account(sync) {
                let transport = sync.connect(&origin);
                let remote = Remote {
                    transport: &transport,
                    token: token.expose(),
                };
                match remote.push_unregister().await {
                    Ok(_) | Err(RemoteError::Transport(_)) => {}
                    Err(error) => return Err(remote_error(error)),
                }
            }
            phone.disable().await.map_err(failed)?;
        }
        Ok(status_with(sync, phone).await)
    }

    /// Keeps a phone's registration saying what it should, after a start, a new token or a change of
    /// its quiet hours or sensitivity: registers again when the server lacks it or holds other words,
    /// when Firebase gave a new token, or when the keys are gone. Nothing happens while push is off,
    /// unavailable or logged out; `true` when it registered again.
    pub(crate) async fn refresh<C: Connect, P: PhonePush>(
        sync: &DeviceSync<C>,
        phone: &P,
    ) -> Result<bool, DeviceSyncError> {
        let Some(state) = phone.phone().await else {
            return Ok(false);
        };
        if !state.enabled || push::unavailable(Some(&state)).is_some() {
            return Ok(false);
        }
        let _lease = admitted(sync).await?;
        let Some((origin, token)) = account(sync) else {
            return Ok(false);
        };
        let transport = sync.connect(&origin);
        let remote = Remote {
            transport: &transport,
            token: token.expose(),
        };
        let served = remote.push_state().await.map_err(remote_error)?;
        // A server that stopped sending push keeps the person's choice for when it sends again.
        if !served.providers.iter().any(|name| name == push::PROVIDER) {
            return Ok(false);
        }
        let settings = sync
            .with_store(Store::proactive_effective_settings)
            .map_err(DeviceSyncError::storage)?;
        let current = !state.token_changed
            && state.keys
            && served.registration.as_ref().is_some_and(|registration| {
                push::current(registration, &settings, &state.time_zone)
            });
        if current {
            return Ok(false);
        }
        register(sync, phone, &remote).await?;
        Ok(true)
    }
}
#[cfg(any(target_os = "android", test))]
pub(crate) use phone::*;

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_push_status(
    state: tauri::State<'_, AppState>,
) -> Result<DevicePushStatus, DeviceSyncError> {
    #[cfg(target_os = "android")]
    return status(
        &state.device_sync,
        &crate::device_sync::push_android::AndroidPhone,
    )
    .await;
    #[cfg(not(target_os = "android"))]
    {
        let _ = state;
        Ok(DevicePushStatus::desktop())
    }
}

#[cfg(feature = "app")]
#[tauri::command]
pub async fn device_sync_push_set(
    state: tauri::State<'_, AppState>,
    enabled: bool,
) -> Result<DevicePushStatus, DeviceSyncError> {
    #[cfg(target_os = "android")]
    return set(
        &state.device_sync,
        &crate::device_sync::push_android::AndroidPhone,
        enabled,
    )
    .await;
    #[cfg(not(target_os = "android"))]
    {
        let _ = (state, enabled);
        Err(DeviceSyncError::new("phone_only", push::PHONE_ONLY))
    }
}

#[cfg(test)]
mod tests;
