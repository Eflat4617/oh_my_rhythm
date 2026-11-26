//! Server push on the phone (PHASE8-PLAN §2.6, DECISIONS D88; docs/SYNC.md "Push",
//! docs/ANDROID.md "Server push"): what a logged-in phone registers with its account's server,
//! and the words of the notifications its Kotlin half shows by itself
//! (`src-tauri/gen/android/push`), with neither Rust nor the network, from a push sealed for
//! this device. The Kotlin half is driven from `push_android.rs`; this file is the part every
//! platform compiles and the host tests.
//!
//! The person turns push on per phone (C36's switch, 서버에서 휴대폰 알림 받기, off by default).
//! The choice lives in the phone's own preferences, never in SQLite, a backup or device sync;
//! the server keeps the registration. A desktop has no push: it wakes through `/v1/events`.
use serde::Serialize;

pub(crate) const PHONE_ONLY: &str = "서버 알림은 휴대폰 앱에서만 받을 수 있습니다. 데스크톱 앱은 열려 있는 동안 서버의 소식을 바로 받습니다.";

/// The words both ends of server push share (B38): the categories the account's core names its
/// computed notifications with and a phone registers for, and the sensitivities that admit a
/// notice (`PushNotice::admits`, a phone's registered `sensitivity`).
#[cfg(any(target_os = "android", test, feature = "headless"))]
pub(crate) mod vocabulary {
    use crate::storage::proactive::NotificationSensitivity;

    /// New 사이버캠퍼스 course notices and 과제·마감 items the server's core fetched.
    pub(crate) const CYBERCAMPUS: &str = "cybercampus";
    /// New notices of the public feed (PHASE8-PLAN E1; the server sends none yet).
    pub(crate) const NOTICE: &str = "notice";
    /// 다시 맞추기 proposals the server's detection made.
    pub(crate) const REPLAN: &str = "replan";
    /// An overloaded week the server's 과부하 주 check found.
    pub(crate) const OVERLOAD: &str = "overload";

    /// The sensitivity word of the app's notice sensitivity.
    pub(crate) fn sensitivity(value: NotificationSensitivity) -> &'static str {
        match value {
            NotificationSensitivity::Important => "important",
            NotificationSensitivity::Interested => "interested",
            NotificationSensitivity::All => "all",
        }
    }
}

/// What only a phone uses: its registration, its words and what its Kotlin half answers.
#[cfg(any(target_os = "android", test))]
mod phone {
    use super::vocabulary as words;
    pub(crate) use super::vocabulary::sensitivity;
    use crate::storage::proactive::ProactiveSettings;
    use rhythm_device_sync::push::PushKey;
    use rhythm_device_sync::wire::{PushRegister, PushRegistration, QuietHours as PushQuiet};
    use serde::Deserialize;
    use serde_json::{json, Value};

    /// The provider a phone registers with (`GET /v1/push` lists a server's).
    pub(crate) const PROVIDER: &str = "fcm";

    /// The notification categories a phone registers for, each with the Android channel its
    /// notifications take (`proactive/notifier_android.rs`'s ids): 새 과제·강의 공지, new notices
    /// (PHASE8-PLAN E1), 다시 맞추기 found by detection and an overloaded week. The account's core
    /// names its notifications with these words (B38).
    pub(crate) const CATEGORIES: [(&str, &str); 4] = [
        (words::CYBERCAMPUS, "notices"),
        (words::NOTICE, "notices"),
        (words::REPLAN, "proposals"),
        (words::OVERLOAD, "proposals"),
    ];
    /// The channel of a category this build does not know.
    pub(crate) const FALLBACK_CHANNEL: &str = "notices";

    /// A notification channel as the Kotlin half creates it when a push comes before Rust did.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct ChannelWords {
        pub(crate) id: &'static str,
        pub(crate) name: &'static str,
        pub(crate) description: &'static str,
        /// Android's importance: 2 low, 3 default, 4 high.
        pub(crate) importance: u8,
    }

    /// Push's own channel, for the quiet notification of a `key` push that comes with no app
    /// running.
    pub(crate) const SERVER_CHANNEL: ChannelWords = ChannelWords {
        id: "server",
        name: "서버 작업",
        description: "서버가 계정 열쇠를 기다릴 때 알림",
        importance: 2,
    };
    pub(crate) const KEY_TITLE: &str = "서버 작업이 멈춰 있습니다";
    pub(crate) const KEY_BODY: &str = "Rhythm을 열면 멈춘 서버 작업이 이어집니다.";

    pub(crate) const NOT_IN_BUILD: &str =
        "이 휴대폰 앱에는 서버 알림이 들어 있지 않습니다. 서버 알림이 들어 있는 APK를 설치해 주세요.";
    pub(crate) const NOT_CONFIGURED: &str = "이 휴대폰 앱은 서버 알림에 쓸 Firebase 앱 없이 만들어졌습니다. 서버 알림이 들어 있는 APK를 설치해 주세요.";
    pub(crate) const NO_PLAY_SERVICES: &str =
        "이 휴대폰에는 Google Play 서비스가 없어 서버 알림을 받을 수 없습니다.";
    pub(crate) const NOT_LOGGED_IN: &str =
        "Rhythm 계정으로 로그인한 휴대폰에서만 서버 알림을 받을 수 있습니다.";
    pub(crate) const NOT_SERVED: &str =
        "이 서버는 휴대폰 알림을 보내지 않습니다. 서버 운영자에게 알려 주세요.";

    /// What the phone's Kotlin half (`PushPlugin.state`) says: what the build and the phone allow,
    /// and what this device keeps. Never the token or a key.
    #[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub(crate) struct Phone {
        /// The build carries the Firebase app's values.
        pub(crate) configured: bool,
        /// Google Play services, which delivers FCM, is on the phone.
        pub(crate) play_services: bool,
        /// The person turned push on here.
        pub(crate) enabled: bool,
        /// Firebase gave a new token since the last registration.
        pub(crate) token_changed: bool,
        /// The push keys are kept and readable.
        pub(crate) keys: bool,
        /// The phone's IANA time zone, which its quiet hours are in.
        #[serde(default)]
        pub(crate) time_zone: String,
    }

    /// What `PushPlugin.enable` gives: Firebase's token, a new push key (hex) and the phone's time
    /// zone. `Debug` never shows the token or the key.
    #[derive(Clone, PartialEq, Eq, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub(crate) struct Enabled {
        pub(crate) token: String,
        pub(crate) key: String,
        pub(crate) time_zone: String,
    }

    impl std::fmt::Debug for Enabled {
        fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter
                .debug_struct("Enabled")
                .field("time_zone", &self.time_zone)
                .finish_non_exhaustive()
        }
    }

    /// Why this phone cannot receive server push; `None` when it can. `phone` is `None` where
    /// the Kotlin half did not load: a build without the push module.
    pub(crate) fn unavailable(phone: Option<&Phone>) -> Option<&'static str> {
        match phone {
            None => Some(NOT_IN_BUILD),
            Some(phone) if !phone.configured => Some(NOT_CONFIGURED),
            Some(phone) if !phone.play_services => Some(NO_PLAY_SERVICES),
            Some(_) => None,
        }
    }

    /// The words of push's notifications for the Kotlin half (`PushPlugin.configure`, at every
    /// start): each category's channel, the channels (Rust's, which the notification plugin
    /// creates, and push's own) and what a `key` push shows with no app running.
    pub(crate) fn words(channels: &[ChannelWords]) -> Value {
        let routes: serde_json::Map<String, Value> = CATEGORIES
            .iter()
            .map(|(category, channel)| ((*category).to_owned(), Value::from(*channel)))
            .collect();
        let channels: Vec<Value> = channels
            .iter()
            .chain(std::iter::once(&SERVER_CHANNEL))
            .map(|channel| {
                json!({
                    "id": channel.id,
                    "name": channel.name,
                    "description": channel.description,
                    "importance": channel.importance,
                })
            })
            .collect();
        json!({
            "routes": routes,
            "fallback": FALLBACK_CHANNEL,
            "channels": channels,
            "key": { "channel": SERVER_CHANNEL.id, "title": KEY_TITLE, "body": KEY_BODY },
        })
    }

    /// The phone's quiet hours as the server holds them back: the app's quiet hours in the phone's
    /// time zone, none while they are off.
    pub(crate) fn quiet(settings: &ProactiveSettings, time_zone: &str) -> Option<PushQuiet> {
        settings
            .quiet_hours
            .window()
            .map(|(start_minute, end_minute)| PushQuiet {
                start_minute,
                end_minute,
                time_zone: time_zone.to_owned(),
            })
    }

    /// The categories a phone registers, by its own switches (`settings` as they take effect):
    /// none while its notifications are off, 다시 맞추기 only while "다시 맞추기 제안 알림" is on.
    /// An overloaded week is the account's choice (`server_settings.overload_check`): a phone
    /// whose notifications are on takes it.
    pub(crate) fn categories(settings: &ProactiveSettings) -> Vec<String> {
        if !settings.notifications_enabled {
            return Vec::new();
        }
        CATEGORIES
            .iter()
            .map(|(category, _)| *category)
            .filter(|category| *category != words::REPLAN || settings.replan_alerts)
            .map(str::to_owned)
            .collect()
    }

    /// The body of `POST /v1/push/register` for what `PushPlugin.enable` gave.
    pub(crate) fn register_body(
        enabled: &Enabled,
        settings: &ProactiveSettings,
    ) -> Result<PushRegister, &'static str> {
        let body = PushRegister {
            provider: PROVIDER.to_owned(),
            token: enabled.token.clone(),
            key: PushKey::parse(&enabled.key).map_err(|_| "push key")?,
            categories: categories(settings),
            sensitivity: sensitivity(settings.notification_sensitivity).to_owned(),
            quiet: quiet(settings, &enabled.time_zone),
        };
        body.validate().map_err(|_| "registration")?;
        Ok(body)
    }

    /// Whether the server's registration still says what this phone wants: its categories, its
    /// sensitivity and its quiet hours (in `time_zone`). A phone whose registration says otherwise
    /// registers again.
    pub(crate) fn current(
        registration: &PushRegistration,
        settings: &ProactiveSettings,
        time_zone: &str,
    ) -> bool {
        registration.provider == PROVIDER
            && registration.categories == categories(settings)
            && registration.sensitivity == sensitivity(settings.notification_sensitivity)
            && registration.quiet == quiet(settings, time_zone)
    }

    /// What a running app does with a push the Kotlin half hands it (the event `push`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Wake {
        /// `sync`, or pushes FCM dropped: a sync round now.
        Sync,
        /// `key`: the server's core waits for the account key; the runner's next round sends it.
        Key,
        /// Firebase gave a new token: register again.
        Token,
    }

    impl Wake {
        pub(crate) fn of(kind: &str) -> Option<Self> {
            match kind {
                "sync" => Some(Self::Sync),
                "key" => Some(Self::Key),
                "token" => Some(Self::Token),
                _ => None,
            }
        }
    }
}
#[cfg(any(target_os = "android", test))]
pub(crate) use phone::*;

/// The status of server push on this device, for 설정's 알림 (C36).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DevicePushStatus {
    /// This phone can receive server push: false on the desktop, in a build without push or
    /// without the Firebase app, and on a phone without Google Play services.
    pub available: bool,
    /// Why not, when it cannot.
    pub reason: Option<&'static str>,
    /// The person turned it on here.
    pub enabled: bool,
    /// The account's server holds this phone's registration; `None` when it was not asked
    /// (push off or unavailable) or could not be reached.
    pub registered: Option<bool>,
}

impl DevicePushStatus {
    /// What the phone alone says: the build, Google Play services, the choice.
    #[cfg(any(target_os = "android", test))]
    pub(crate) fn of(phone: Option<&Phone>) -> Self {
        let reason = unavailable(phone);
        Self {
            available: reason.is_none(),
            reason,
            enabled: reason.is_none() && phone.is_some_and(|phone| phone.enabled),
            registered: None,
        }
    }

    /// Unavailable for `reason`, whatever the phone keeps.
    #[cfg(any(target_os = "android", test))]
    pub(crate) fn refused(reason: &'static str) -> Self {
        Self {
            available: false,
            reason: Some(reason),
            enabled: false,
            registered: None,
        }
    }

    pub(crate) fn desktop() -> Self {
        Self {
            available: false,
            reason: Some(PHONE_ONLY),
            enabled: false,
            registered: None,
        }
    }
}

#[cfg(test)]
mod tests;
