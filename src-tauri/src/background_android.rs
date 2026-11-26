//! The Android half of `background.rs` (PHASE6-PLAN §2.4, B33): the bridge's Kotlin side
//! (`BridgePlugin.kt`'s `background`, `setBackground` and `openSettings`), which starts and stops
//! `BackgroundService.kt` and keeps the choice in Android's preferences of the app. Like the rest of
//! the bridge it is driven from Rust only; no capability grants its JavaScript API.
use crate::background::{
    status_of, BackgroundStatus, Service, CHANNEL_DESCRIPTION, CHANNEL_NAME, NOTIFICATION_TEXT,
    NOTIFICATION_TITLE,
};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::time::Duration;

const UNAVAILABLE: &str =
    "휴대폰 앱이 Android의 백그라운드 실행을 준비하지 못했습니다. 앱을 다시 열어 주세요.";
const START_REFUSED: &str =
    "Android가 백그라운드 실행을 시작하지 못하게 했습니다. 앱을 연 채로 다시 켜 주세요.";
const SETTINGS_FAILED: &str =
    "Android 설정을 열지 못했습니다. Android 설정 › 앱 › Rhythm에서 바꿔 주세요.";

/// The Kotlin side's answer, or its refusal's code (`"start"`, …); `None` without the bridge.
async fn call<T: DeserializeOwned>(command: &str, payload: Value) -> Result<T, Option<String>> {
    let bridge = crate::files_android::bridge().ok_or(None)?;
    bridge
        .run_mobile_plugin_async::<T>(command, payload)
        .await
        .map_err(|error| {
            eprintln!("Android 백그라운드 실행({command}): {error}");
            match error {
                tauri::plugin::mobile::PluginInvokeError::InvokeRejected(response) => response.code,
                _ => None,
            }
        })
}

async fn service() -> Result<Service, String> {
    call("background", Value::Null)
        .await
        .map_err(|_| UNAVAILABLE.to_owned())
}

pub(crate) async fn status() -> Result<BackgroundStatus, String> {
    Ok(status_of(&service().await?))
}

pub(crate) async fn set(enabled: bool) -> Result<BackgroundStatus, String> {
    let mut service: Service = call(
        "setBackground",
        json!({
            "enabled": enabled,
            "title": NOTIFICATION_TITLE,
            "text": NOTIFICATION_TEXT,
            "channelName": CHANNEL_NAME,
            "channelDescription": CHANNEL_DESCRIPTION,
        }),
    )
    .await
    .map_err(|code| match code.as_deref() {
        Some("start") => START_REFUSED.to_owned(),
        _ => UNAVAILABLE.to_owned(),
    })?;
    // The service starts (or stops) on the main thread after the command answered: the answer
    // waits for it, at most two seconds, or for Android's refusal.
    for _ in 0..20 {
        if service.running == enabled || (enabled && !service.stopped.is_empty()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        service = self::service().await?;
    }
    Ok(status_of(&service))
}

pub(crate) async fn open_settings(page: &str) -> Result<(), String> {
    call::<Value>("openSettings", json!({ "target": page }))
        .await
        .map_err(|_| SETTINGS_FAILED.to_owned())?;
    Ok(())
}
