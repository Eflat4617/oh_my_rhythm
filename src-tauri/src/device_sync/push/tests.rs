use rhythm_device_sync::wire::PushRegistration;
use serde_json::json;

use super::*;
use crate::storage::proactive::{NotificationSensitivity, ProactiveSettings, QuietHours};

const KEY: &str = "3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c";

fn enabled() -> Enabled {
    Enabled {
        token: "cZ1x:APA91bF-synthetic_token".into(),
        key: KEY.into(),
        time_zone: "Asia/Seoul".into(),
    }
}

fn settings(quiet: bool) -> ProactiveSettings {
    ProactiveSettings {
        notifications_enabled: true,
        replan_alerts: true,
        notification_sensitivity: NotificationSensitivity::Interested,
        quiet_hours: QuietHours {
            enabled: quiet,
            start: "23:00".into(),
            end: "07:00".into(),
        },
        ..ProactiveSettings::default()
    }
}

const CHANNELS: [ChannelWords; 2] = [
    ChannelWords {
        id: "notices",
        name: "공지",
        description: "새 공지 알림",
        importance: 3,
    },
    ChannelWords {
        id: "proposals",
        name: "계획 제안",
        description: "다시 맞추기 제안과 과부하 주 알림",
        importance: 3,
    },
];

#[test]
fn the_registration_carries_the_key_the_categories_the_sensitivity_and_the_quiet_hours() {
    let body = register_body(&enabled(), &settings(true)).unwrap();
    let json = serde_json::to_value(&body).unwrap();
    assert_eq!(
        json,
        json!({
            "provider": "fcm",
            "token": "cZ1x:APA91bF-synthetic_token",
            "key": KEY,
            "categories": ["cybercampus", "notice", "replan", "overload"],
            "sensitivity": "interested",
            "quiet": { "start_minute": 1380, "end_minute": 420, "time_zone": "Asia/Seoul" },
        })
    );
    // Quiet hours that are off are none, not an empty window.
    let body = register_body(&enabled(), &settings(false)).unwrap();
    assert_eq!(body.quiet, None);
    assert!(!format!("{body:?}").contains("synthetic_token"));
}

#[test]
fn a_registration_the_server_would_refuse_is_not_made() {
    let mut bad = enabled();
    bad.key = "3c".repeat(31);
    assert_eq!(register_body(&bad, &settings(true)), Err("push key"));
    let mut bad = enabled();
    bad.token = "with space".into();
    assert_eq!(register_body(&bad, &settings(true)), Err("registration"));
    let mut bad = enabled();
    bad.token = String::new();
    assert_eq!(register_body(&bad, &settings(true)), Err("registration"));
}

#[test]
fn a_registration_is_current_while_it_says_what_the_phone_wants() {
    let wanted = settings(true);
    let body = register_body(&enabled(), &wanted).unwrap();
    let registration = PushRegistration {
        provider: body.provider.clone(),
        categories: body.categories.clone(),
        sensitivity: body.sensitivity.clone(),
        quiet: body.quiet.clone(),
        registered_at_ms: 1_764_000_000_000,
    };
    assert!(current(&registration, &wanted, "Asia/Seoul"));
    // Another zone, quiet hours turned off, another sensitivity, other categories.
    assert!(!current(&registration, &wanted, "Europe/Berlin"));
    assert!(!current(&registration, &settings(false), "Asia/Seoul"));
    let mut all = wanted.clone();
    all.notification_sensitivity = NotificationSensitivity::All;
    assert!(!current(&registration, &all, "Asia/Seoul"));
    let mut fewer = registration.clone();
    fewer.categories.pop();
    assert!(!current(&fewer, &wanted, "Asia/Seoul"));
    let mut other = registration;
    other.provider = "unifiedpush".into();
    assert!(!current(&other, &wanted, "Asia/Seoul"));
}

/// A phone registers what its own switches let through (B38): nothing while its notifications
/// are off, and 다시 맞추기 only while "다시 맞추기 제안 알림" is on; a registration that no longer
/// says so is not current.
#[test]
fn the_categories_follow_the_phones_own_switches() {
    let wanted = settings(false);
    assert_eq!(
        categories(&wanted),
        ["cybercampus", "notice", "replan", "overload"]
    );
    let mut no_replan = wanted.clone();
    no_replan.replan_alerts = false;
    assert_eq!(
        categories(&no_replan),
        ["cybercampus", "notice", "overload"]
    );
    let mut off = wanted.clone();
    off.notifications_enabled = false;
    assert!(categories(&off).is_empty());
    let body = register_body(&enabled(), &off).unwrap();
    assert!(body.categories.is_empty());
    let body = register_body(&enabled(), &wanted).unwrap();
    let registration = PushRegistration {
        provider: body.provider.clone(),
        categories: body.categories.clone(),
        sensitivity: body.sensitivity.clone(),
        quiet: body.quiet.clone(),
        registered_at_ms: 1_764_000_000_000,
    };
    assert!(current(&registration, &wanted, "Asia/Seoul"));
    assert!(!current(&registration, &no_replan, "Asia/Seoul"));
    assert!(!current(&registration, &off, "Asia/Seoul"));
    // The core names its notices with the phone's words.
    assert_eq!(
        [
            vocabulary::CYBERCAMPUS,
            vocabulary::NOTICE,
            vocabulary::REPLAN,
            vocabulary::OVERLOAD
        ],
        CATEGORIES.map(|(category, _)| category)
    );
}

#[test]
fn every_sensitivity_has_the_word_the_server_filters_by() {
    assert_eq!(sensitivity(NotificationSensitivity::Important), "important");
    assert_eq!(
        sensitivity(NotificationSensitivity::Interested),
        "interested"
    );
    assert_eq!(sensitivity(NotificationSensitivity::All), "all");
}

#[test]
fn the_words_route_every_category_to_a_channel_the_kotlin_half_can_make() {
    let words = words(&CHANNELS);
    let channels: Vec<&str> = words["channels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|channel| channel["id"].as_str().unwrap())
        .collect();
    assert_eq!(channels, ["notices", "proposals", "server"]);
    for (category, channel) in CATEGORIES {
        assert_eq!(words["routes"][category], channel);
        assert!(channels.contains(&channel), "{category} goes to {channel}");
    }
    assert!(channels.contains(&words["fallback"].as_str().unwrap()));
    assert_eq!(words["key"]["channel"], "server");
    assert_eq!(words["key"]["body"], KEY_BODY);
    // Every word PushWords reads (PushNotifier.kt).
    let server = &words["channels"][2];
    assert_eq!(server["name"], "서버 작업");
    assert_eq!(server["importance"], 2);
    assert!(server["description"].is_string());
}

#[test]
fn the_kotlin_half_answers_in_its_own_names() {
    let phone: Phone = serde_json::from_value(json!({
        "configured": true, "playServices": true, "enabled": true, "tokenChanged": false, "keys": true,
    }))
    .unwrap();
    assert!(phone.play_services && phone.enabled && phone.keys && !phone.token_changed);
    let enabled: Enabled = serde_json::from_value(json!({
        "token": "t", "key": KEY, "timeZone": "Asia/Seoul",
    }))
    .unwrap();
    assert_eq!(enabled.time_zone, "Asia/Seoul");
    let shown = format!("{enabled:?}");
    assert!(!shown.contains(KEY) && !shown.contains("\"t\""));
}

#[test]
fn push_is_available_only_on_a_phone_that_can_receive_it() {
    let ready = Phone {
        configured: true,
        play_services: true,
        ..Phone::default()
    };
    assert_eq!(unavailable(None), Some(NOT_IN_BUILD));
    assert_eq!(
        unavailable(Some(&Phone {
            configured: false,
            ..ready.clone()
        })),
        Some(NOT_CONFIGURED)
    );
    assert_eq!(
        unavailable(Some(&Phone {
            play_services: false,
            ..ready.clone()
        })),
        Some(NO_PLAY_SERVICES)
    );
    assert_eq!(unavailable(Some(&ready)), None);
    // A choice the phone kept is not shown on where push cannot work.
    let kept = Phone {
        enabled: true,
        play_services: false,
        ..ready.clone()
    };
    assert_eq!(
        DevicePushStatus::of(Some(&kept)),
        DevicePushStatus {
            available: false,
            reason: Some(NO_PLAY_SERVICES),
            enabled: false,
            registered: None,
        }
    );
    let on = Phone {
        enabled: true,
        ..ready.clone()
    };
    assert!(DevicePushStatus::of(Some(&on)).enabled);
    assert_eq!(DevicePushStatus::desktop().reason, Some(PHONE_ONLY));
}

#[test]
fn a_running_app_acts_on_sync_key_and_token_only() {
    assert_eq!(Wake::of("sync"), Some(Wake::Sync));
    assert_eq!(Wake::of("key"), Some(Wake::Key));
    assert_eq!(Wake::of("token"), Some(Wake::Token));
    assert_eq!(Wake::of("notify"), None);
    assert_eq!(Wake::of(""), None);
}
