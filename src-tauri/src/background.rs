//! 백그라운드 계속 실행 on the phone (PHASE6-PLAN §2.4, B33): the switch that keeps the app's
//! process, and the scheduler loop in it (the feed, new-notice alerts, 다시 맞추기 detection, seat
//! checks, device sync), running while the person is in another app or the screen is off. Its
//! Android half is a foreground service of type `dataSync` with an ongoing notification in its own
//! channel, which the bridge's Kotlin side owns (`BackgroundService.kt`, driven by
//! `background_android.rs`). The choice stays on this device, in Android's preferences of the app:
//! never in SQLite, a backup or device sync, so a restored or synced desktop setting cannot start a
//! service on a phone. It is off until the person turns it on.
//!
//! What Android allows, which the settings say: Android 15 and later stop a `dataSync` service
//! after six hours in the background in a day and reset that when the app comes to the front (the
//! app then starts it again); swiping the app away in recents ends its process and the service with
//! it; with the screen off the phone wakes every quarter of an hour for a turn of the loop (Doze lets
//! an app such an alarm at most once in nine minutes, and its standby bucket can space them further).
//!
//! The desktop keeps running through its tray instead (`lifecycle_set_close_to_background`), and
//! these commands refuse there.
use serde::Serialize;

/// What the commands answer on the desktop.
#[cfg(not(target_os = "android"))]
const PHONE_ONLY: &str =
    "휴대폰 앱에서만 쓰는 기능입니다. 데스크톱 앱은 설정의 ‘창을 닫아도 계속 실행’을 씁니다.";
#[cfg(not(target_os = "android"))]
const SETTINGS_PHONE_ONLY: &str =
    "휴대폰 앱에서만 쓰는 기능입니다. 데스크톱 앱은 운영체제의 설정에서 바꿉니다.";
const UNKNOWN_PAGE: &str = "열 수 없는 Android 설정입니다.";

/// The channel and the ongoing notification, in the words the Kotlin side shows.
#[cfg(any(target_os = "android", test))]
pub(crate) const CHANNEL_NAME: &str = "백그라운드 실행";
#[cfg(any(target_os = "android", test))]
pub(crate) const CHANNEL_DESCRIPTION: &str =
    "‘백그라운드에서 계속 실행’이 켜져 있는 동안 떠 있는 알림";
#[cfg(any(target_os = "android", test))]
pub(crate) const NOTIFICATION_TITLE: &str = "백그라운드에서 실행 중";
#[cfg(any(target_os = "android", test))]
pub(crate) const NOTIFICATION_TEXT: &str = "앱을 나가도 공지 피드와 자동 확인, 새 공지·열람실 좌석·다시 맞추기 알림을 계속합니다. 누르면 앱이 열립니다.";

/// Minutes between the wakes with the screen off (`BackgroundService.WAKE_MINUTES`).
#[cfg(any(target_os = "android", test))]
const WAKE_MINUTES: u8 = 15;
/// Android 15 (API 35) and later let a `dataSync` foreground service run this many hours in the
/// background in 24, and reset the count when the app comes to the front.
#[cfg(any(target_os = "android", test))]
const DAILY_LIMIT_HOURS: u8 = 6;
#[cfg(any(target_os = "android", test))]
const DAILY_LIMIT_SDK: i64 = 35;

/// 백그라운드 계속 실행 as the settings show it.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct BackgroundStatus {
    /// False on the desktop, which has its tray.
    pub supported: bool,
    /// The person's choice on this device.
    pub enabled: bool,
    /// Whether the foreground service runs now.
    pub running: bool,
    /// Why Android stopped it while it is on and not running: `timeout` (the six hours of
    /// Android 15+) or `refused` (Android did not let it start).
    pub stopped: Option<&'static str>,
    pub stopped_at: Option<String>,
    /// The hours a day Android lets it run in the background; `None` without such a limit.
    pub daily_limit_hours: Option<u8>,
    /// Minutes between the wakes with the screen off.
    pub wake_minutes: u8,
    /// Wakes since it last started, and the last one (for the measurement of
    /// `docs/ANDROID.md`'s `--scenario background-measure`).
    pub wakes: u64,
    pub last_wake_at: Option<String>,
}

impl BackgroundStatus {
    #[cfg(not(target_os = "android"))]
    fn desktop() -> Self {
        Self {
            supported: false,
            enabled: false,
            running: false,
            stopped: None,
            stopped_at: None,
            daily_limit_hours: None,
            wake_minutes: 0,
            wakes: 0,
            last_wake_at: None,
        }
    }
}

/// What the Kotlin side answers (`BackgroundService.state`).
#[cfg(any(target_os = "android", test))]
#[derive(serde::Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Service {
    pub(crate) enabled: bool,
    pub(crate) running: bool,
    #[serde(default)]
    pub(crate) stopped: String,
    #[serde(default)]
    pub(crate) stopped_at: i64,
    #[serde(default)]
    pub(crate) wakes: i64,
    #[serde(default)]
    pub(crate) last_wake_at: i64,
    #[serde(default)]
    pub(crate) sdk: i64,
}

#[cfg(any(target_os = "android", test))]
fn moment(millis: i64) -> Option<String> {
    (millis > 0)
        .then(|| chrono::DateTime::from_timestamp_millis(millis))
        .flatten()
        .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

/// The status of what the Kotlin side answered. A stop is told only while the switch is on and
/// the service is not running: a running service, or one turned off, has nothing to explain.
#[cfg(any(target_os = "android", test))]
pub(crate) fn status_of(service: &Service) -> BackgroundStatus {
    let stopped = match service.stopped.as_str() {
        "timeout" => Some("timeout"),
        "refused" => Some("refused"),
        _ => None,
    }
    .filter(|_| service.enabled && !service.running);
    BackgroundStatus {
        supported: true,
        enabled: service.enabled,
        running: service.running,
        stopped,
        stopped_at: stopped.and_then(|_| moment(service.stopped_at)),
        daily_limit_hours: (service.sdk >= DAILY_LIMIT_SDK).then_some(DAILY_LIMIT_HOURS),
        wake_minutes: WAKE_MINUTES,
        wakes: u64::try_from(service.wakes).unwrap_or(0),
        last_wake_at: moment(service.last_wake_at),
    }
}

/// The pages of Android's settings the app opens: its notifications (a refused permission) and
/// where Android lets it set exact alarms (`exact: false` of `notification_schedule_status`).
pub(crate) fn settings_page(target: &str) -> Result<&'static str, String> {
    match target {
        "notifications" => Ok("notifications"),
        "exact_alarms" => Ok("exact_alarms"),
        _ => Err(UNKNOWN_PAGE.into()),
    }
}

#[cfg_attr(feature = "app", tauri::command)]
pub async fn background_status() -> Result<BackgroundStatus, String> {
    #[cfg(target_os = "android")]
    return crate::background_android::status().await;
    #[cfg(not(target_os = "android"))]
    Ok(BackgroundStatus::desktop())
}

/// Turns 백그라운드 계속 실행 on or off; the person pressed the switch, so the app is in front.
#[cfg_attr(feature = "app", tauri::command)]
pub async fn background_set(enabled: bool) -> Result<BackgroundStatus, String> {
    #[cfg(target_os = "android")]
    return crate::background_android::set(enabled).await;
    #[cfg(not(target_os = "android"))]
    {
        let _ = enabled;
        Err(PHONE_ONLY.into())
    }
}

/// Opens one of the app's pages of Android's settings ([`settings_page`]).
#[cfg_attr(feature = "app", tauri::command)]
pub async fn android_open_settings(target: String) -> Result<(), String> {
    let page = settings_page(&target)?;
    #[cfg(target_os = "android")]
    return crate::background_android::open_settings(page).await;
    #[cfg(not(target_os = "android"))]
    {
        let _ = page;
        Err(SETTINGS_PHONE_ONLY.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KOTLIN: &str = include_str!(
        "../gen/android/app/src/main/java/io/github/eflat4617/ohmyrhythm/BackgroundService.kt"
    );

    fn service(enabled: bool, running: bool, stopped: &str, sdk: i64) -> Service {
        Service {
            enabled,
            running,
            stopped: stopped.into(),
            stopped_at: 1_795_600_000_000,
            wakes: 3,
            last_wake_at: 1_795_600_900_000,
            sdk,
        }
    }

    #[test]
    fn the_desktop_has_no_background_service_and_refuses_it() {
        assert_eq!(
            BackgroundStatus::desktop(),
            BackgroundStatus {
                supported: false,
                enabled: false,
                running: false,
                stopped: None,
                stopped_at: None,
                daily_limit_hours: None,
                wake_minutes: 0,
                wakes: 0,
                last_wake_at: None,
            }
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        assert_eq!(
            runtime.block_on(background_status()),
            Ok(BackgroundStatus::desktop())
        );
        assert_eq!(
            runtime.block_on(background_set(true)),
            Err(PHONE_ONLY.into())
        );
        assert_eq!(
            runtime.block_on(android_open_settings("notifications".into())),
            Err(SETTINGS_PHONE_ONLY.into())
        );
        // An unknown page is refused before anything else.
        assert_eq!(
            runtime.block_on(android_open_settings("display".into())),
            Err(UNKNOWN_PAGE.into())
        );
    }

    #[test]
    fn android_15_and_later_have_the_six_hours_a_day() {
        let running = status_of(&service(true, true, "", 37));
        assert_eq!(
            running,
            BackgroundStatus {
                supported: true,
                enabled: true,
                running: true,
                stopped: None,
                stopped_at: None,
                daily_limit_hours: Some(6),
                wake_minutes: 15,
                wakes: 3,
                last_wake_at: Some("2026-11-25T10:01:40Z".into()),
            }
        );
        assert_eq!(
            status_of(&service(true, true, "", 35)).daily_limit_hours,
            Some(6)
        );
        assert_eq!(
            status_of(&service(true, true, "", 34)).daily_limit_hours,
            None
        );
        assert_eq!(
            status_of(&service(false, false, "", 26)).daily_limit_hours,
            None
        );
    }

    #[test]
    fn a_stop_is_told_only_while_the_switch_is_on_and_nothing_runs() {
        let timed_out = status_of(&service(true, false, "timeout", 36));
        assert_eq!(timed_out.stopped, Some("timeout"));
        assert_eq!(
            timed_out.stopped_at.as_deref(),
            Some("2026-11-25T09:46:40Z")
        );
        assert_eq!(
            status_of(&service(true, false, "refused", 36)).stopped,
            Some("refused")
        );
        // Running again (the app came to the front), turned off, or a reason this build does
        // not know: nothing to explain.
        for (enabled, running, stopped) in [
            (true, true, "timeout"),
            (false, false, "timeout"),
            (true, false, "something-else"),
            (true, false, ""),
        ] {
            let status = status_of(&service(enabled, running, stopped, 36));
            assert_eq!(status.stopped, None, "{enabled} {running} {stopped}");
            assert_eq!(status.stopped_at, None);
        }
        // No moment, no wakes yet.
        let fresh = status_of(&Service {
            enabled: true,
            running: true,
            sdk: 36,
            wakes: -1,
            ..Service::default()
        });
        assert_eq!((fresh.wakes, fresh.last_wake_at), (0, None));
    }

    #[test]
    fn the_kotlin_side_reads_as_the_status_expects() {
        let parsed: Service = serde_json::from_str(
            r#"{"enabled":true,"running":false,"stopped":"timeout","stoppedAt":1795600000000,"startedAt":1,"wakes":2,"lastWakeAt":0,"sdk":37}"#,
        )
        .unwrap();
        assert!(parsed.enabled && !parsed.running);
        assert_eq!(status_of(&parsed).stopped, Some("timeout"));
        assert_eq!(status_of(&parsed).wakes, 2);
        // The constants the Kotlin side keeps for itself agree with these.
        for line in [
            "const val CHANNEL = \"background\"",
            &format!("const val WAKE_MINUTES = {WAKE_MINUTES}"),
            "const val STOPPED_TIMEOUT = \"timeout\"",
            "const val STOPPED_REFUSED = \"refused\"",
        ] {
            assert!(
                KOTLIN.contains(line),
                "BackgroundService.kt no longer has {line}"
            );
        }
    }

    #[test]
    fn only_the_two_settings_pages_open() {
        assert_eq!(settings_page("notifications"), Ok("notifications"));
        assert_eq!(settings_page("exact_alarms"), Ok("exact_alarms"));
        for other in [
            "",
            "app",
            "Notifications",
            "exact_alarms ",
            "../notifications",
        ] {
            assert_eq!(settings_page(other), Err(UNKNOWN_PAGE.into()), "{other:?}");
        }
    }

    #[test]
    fn the_notification_speaks_korean_and_says_what_a_tap_does() {
        for text in [
            CHANNEL_NAME,
            CHANNEL_DESCRIPTION,
            NOTIFICATION_TITLE,
            NOTIFICATION_TEXT,
        ] {
            assert!(text.chars().any(|c| ('가'..='힣').contains(&c)), "{text}");
        }
        assert!(NOTIFICATION_TEXT.ends_with("누르면 앱이 열립니다."));
        assert_eq!(CHANNEL_NAME, "백그라운드 실행");
    }
}
