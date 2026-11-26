//! Server push's commands against the account server in the same process
//! (`testing.rs`'s [`AccountServer`], with a provider that keeps what it would send) and a
//! phone that draws its keys as the Kotlin half does: a logged-in phone registers its token,
//! key, categories, sensitivity and quiet hours; a push the account's core asks for opens with
//! that key for that device; off unregisters and deletes the token; refusals are Korean and
//! leave nothing registered; a refresh registers again only when the registration is stale; no
//! answer carries the token or the key.
use std::sync::{Arc, Mutex};

use rhythm_device_sync::push::{open, PushKey};
use rhythm_device_sync::wire::PushNotice;
use rhythm_sync_server::push::provider::Sending;
use rhythm_sync_server::push::{Delivery, Outgoing, Provider};

use super::*;
use crate::device_sync::commands::account::redeem;
use crate::device_sync::commands::pair;
use crate::device_sync::push::{self, DevicePushStatus, Enabled, Phone};
use crate::device_sync::testing::{AccountServer, Device, LocalServer, ORIGIN};
use crate::storage::proactive::{NotificationSensitivity, QuietHours};

const PASSWORD: &str = "봄날의 산책 2026";

/// A message the provider was handed: the token and the sealed bytes.
type Sent = (String, Vec<u8>);

/// The provider: keeps each message it is handed and takes it.
#[derive(Debug, Default, Clone)]
struct Kept(Arc<Mutex<Vec<Sent>>>);

impl Provider for Kept {
    fn name(&self) -> &'static str {
        "fcm"
    }

    fn send<'a>(&'a self, message: Outgoing<'a>) -> Sending<'a> {
        self.0
            .lock()
            .unwrap()
            .push((message.token.to_owned(), message.sealed.to_vec()));
        Box::pin(async { Delivery::Sent })
    }
}

/// The phone's Kotlin half: a new token and key for every registration, kept for the device
/// it was drawn for.
struct FakePhone {
    state: Mutex<Option<Phone>>,
    drawn: Mutex<Vec<(String, String, String)>>,
    refuse: Mutex<Option<String>>,
    disabled: Mutex<u32>,
}

impl FakePhone {
    fn ready() -> Self {
        Self::with(Some(Phone {
            configured: true,
            play_services: true,
            time_zone: "Asia/Seoul".into(),
            ..Phone::default()
        }))
    }

    fn with(state: Option<Phone>) -> Self {
        Self {
            state: Mutex::new(state),
            drawn: Mutex::default(),
            refuse: Mutex::default(),
            disabled: Mutex::default(),
        }
    }

    fn state(&self) -> Phone {
        self.state.lock().unwrap().clone().unwrap()
    }

    fn change(&self, change: impl FnOnce(&mut Phone)) {
        change(self.state.lock().unwrap().as_mut().unwrap());
    }

    /// The last registration's (device, token, key).
    fn last(&self) -> (String, String, String) {
        self.drawn.lock().unwrap().last().cloned().unwrap()
    }
}

impl PhonePush for FakePhone {
    async fn phone(&self) -> Option<Phone> {
        self.state.lock().unwrap().clone()
    }

    async fn enable(&self, device: &str) -> Result<Enabled, String> {
        if let Some(message) = self.refuse.lock().unwrap().take() {
            return Err(message);
        }
        let mut drawn = self.drawn.lock().unwrap();
        let n = drawn.len() + 1;
        let token = format!("cZ1x:synthetic-token-{n}");
        let key = format!("{:02x}", 0x40 + n).repeat(32);
        drawn.push((device.to_owned(), token.clone(), key.clone()));
        self.change(|phone| {
            phone.enabled = true;
            phone.keys = true;
            phone.token_changed = false;
        });
        Ok(Enabled {
            token,
            key,
            time_zone: "Asia/Seoul".into(),
        })
    }

    async fn disable(&self) -> Result<bool, String> {
        self.change(|phone| {
            phone.enabled = false;
            phone.keys = false;
        });
        *self.disabled.lock().unwrap() += 1;
        Ok(true)
    }
}

/// A phone logged in to a new account `name` of `server`; the account's id.
async fn logged_in(server: &AccountServer, name: &str) -> (Device, String) {
    let code = server.add(name);
    let device = Device::for_accounts(server);
    redeem(&device.sync, ORIGIN, name, &code, PASSWORD.into(), "휴대폰")
        .await
        .unwrap();
    (device, server.id(name))
}

/// The app's quiet hours (`None`: off) and the 관심 sensitivity.
fn quiet_hours(device: &Device, window: Option<(&str, &str)>) {
    device.with(|store| {
        // A phone's notifications are on: they decide the categories it registers.
        store
            .set_enabled(crate::extensions::PROACTIVE, true)
            .unwrap();
        let mut settings = store.proactive_settings().unwrap();
        settings.notifications_enabled = true;
        settings.replan_alerts = true;
        settings.notification_sensitivity = NotificationSensitivity::Interested;
        settings.quiet_hours = match window {
            Some((start, end)) => QuietHours {
                enabled: true,
                start: start.into(),
                end: end.into(),
            },
            None => QuietHours::default(),
        };
        store.proactive_save_settings(&settings).unwrap();
    });
}

fn hangul(text: &str) -> bool {
    text.chars().any(|c| ('가'..='힣').contains(&c))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_logged_in_phone_registers_and_a_push_opens_with_its_key_for_its_device() {
    let kept = Kept::default();
    let server = AccountServer::with_push(Arc::new(kept.clone()));
    let (device, account) = logged_in(&server, "minji").await;
    quiet_hours(&device, Some(("23:00", "07:00")));
    let phone = FakePhone::ready();
    assert!(!device.with(|store| store.server_settings().unwrap().server_alerts));

    let status = set(&device.sync, &phone, true).await.unwrap();
    // The account's server now computes and sends the alerts (B38).
    assert!(device.with(|store| store.server_settings().unwrap().server_alerts));
    assert_eq!(
        status,
        DevicePushStatus {
            available: true,
            reason: None,
            enabled: true,
            registered: Some(true),
        }
    );
    // The phone drew its key for this device's id on the server, the one pushes are sealed for.
    let (id, token, key) = phone.last();
    let devices = server.accounts().devices_of(&account).unwrap();
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].device, id);
    let registration = server
        .supervisor
        .push_state(&id)
        .unwrap()
        .registration
        .unwrap();
    assert_eq!(registration.provider, "fcm");
    assert_eq!(
        registration.categories,
        ["cybercampus", "notice", "replan", "overload"]
    );
    assert_eq!(registration.sensitivity, "interested");
    let quiet = registration.quiet.unwrap();
    assert_eq!(
        (
            quiet.start_minute,
            quiet.end_minute,
            quiet.time_zone.as_str()
        ),
        (1380, 420, "Asia/Seoul")
    );

    // The account's core asks for a notification; the provider is handed it sealed.
    let outcome = server
        .supervisor
        .push_notify(
            &account,
            &PushNotice {
                category: "cybercampus".into(),
                title: "새 과제: 자료구조 3".into(),
                body: "마감 12월 1일 23:59".into(),
                target: Some("assignment/42".into()),
                dedupe: None,
                admits: None,
                expires_at_ms: None,
            },
        )
        .unwrap();
    assert_eq!(outcome.queued, 1);
    // Quiet hours would hold it on the server's clock; without them it goes at once. The new
    // registration's key drops what waited under the old one.
    quiet_hours(&device, None);
    let status = set(&device.sync, &phone, true).await.unwrap();
    assert!(status.enabled);
    let (id, token_now, key_now) = phone.last();
    assert_ne!(token_now, token);
    assert_ne!(key_now, key);
    server
        .supervisor
        .push_notify(
            &account,
            &PushNotice {
                category: "cybercampus".into(),
                title: "새 과제: 운영체제 2".into(),
                body: String::new(),
                target: Some("assignment/43".into()),
                dedupe: None,
                admits: None,
                expires_at_ms: None,
            },
        )
        .unwrap();
    server.supervisor.deliver_pushes().await;
    let sent = kept.0.lock().unwrap().clone();
    let (to, sealed) = sent.last().expect("the provider was handed the push");
    assert_eq!(to, &token_now);
    let payload = open(&PushKey::parse(&key_now).unwrap(), &id, sealed).unwrap();
    assert_eq!(payload.title.as_deref(), Some("새 과제: 운영체제 2"));
    assert_eq!(payload.target.as_deref(), Some("assignment/43"));
    // Not with the key before the new registration, nor for another device.
    assert!(open(&PushKey::parse(&key).unwrap(), &id, sealed).is_err());
    assert!(open(
        &PushKey::parse(&key_now).unwrap(),
        "0190d5c7-3333-7444-8555-666677778888",
        sealed
    )
    .is_err());
    // What waited under the old key went with it: only the new push was sent.
    assert!(sent.iter().all(|(to, _)| to == &token_now));
}

#[tokio::test(flavor = "multi_thread")]
async fn turning_push_off_unregisters_and_deletes_the_token_and_keys() {
    let server = AccountServer::with_push(Arc::new(Kept::default()));
    let (device, _) = logged_in(&server, "minji").await;
    let phone = FakePhone::ready();
    set(&device.sync, &phone, true).await.unwrap();
    let (id, _, _) = phone.last();
    let status = set(&device.sync, &phone, false).await.unwrap();
    assert_eq!(
        (status.available, status.enabled, status.registered),
        (true, false, None)
    );
    assert!(server
        .supervisor
        .push_state(&id)
        .unwrap()
        .registration
        .is_none());
    assert_eq!(*phone.disabled.lock().unwrap(), 1);
    assert!(!phone.state().keys);
    // Off while the server cannot be reached still turns the phone off.
    set(&device.sync, &phone, true).await.unwrap();
    device.link.set_offline(true);
    set(&device.sync, &phone, false).await.unwrap();
    assert_eq!(*phone.disabled.lock().unwrap(), 2);
    assert!(!phone.state().enabled);
}

#[tokio::test(flavor = "multi_thread")]
async fn push_needs_a_phone_that_can_receive_it_an_account_and_a_server_that_sends_it() {
    // A build without push, a build without the Firebase app, a phone without Google Play services.
    let server = AccountServer::with_push(Arc::new(Kept::default()));
    let (device, _) = logged_in(&server, "minji").await;
    for (phone, reason) in [
        (FakePhone::with(None), push::NOT_IN_BUILD),
        (
            FakePhone::with(Some(Phone {
                play_services: true,
                ..Phone::default()
            })),
            push::NOT_CONFIGURED,
        ),
        (
            FakePhone::with(Some(Phone {
                configured: true,
                ..Phone::default()
            })),
            push::NO_PLAY_SERVICES,
        ),
    ] {
        let error = set(&device.sync, &phone, true).await.unwrap_err();
        assert_eq!(
            (error.code, error.message.as_str()),
            ("push_unavailable", reason)
        );
        let status = super::status(&device.sync, &phone).await.unwrap();
        assert_eq!((status.available, status.reason), (false, Some(reason)));
        assert!(phone.drawn.lock().unwrap().is_empty());
    }

    // A device paired with a code, not logged in to a Rhythm 계정.
    let space = LocalServer::new();
    let paired = Device::new(&space);
    pair(&paired.sync, ORIGIN, &space.code(), "휴대폰")
        .await
        .unwrap();
    let phone = FakePhone::ready();
    let error = set(&paired.sync, &phone, true).await.unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        ("push_unavailable", push::NOT_LOGGED_IN)
    );
    assert_eq!(
        super::status(&paired.sync, &phone).await.unwrap().reason,
        Some(push::NOT_LOGGED_IN)
    );
    // Nor a device with no server at all.
    let alone = Device::new(&space);
    assert_eq!(
        super::status(&alone.sync, &phone).await.unwrap().reason,
        Some(push::NOT_LOGGED_IN)
    );
    assert!(
        alone.link.requests().is_empty(),
        "a device without an account asks nothing"
    );

    // An account server whose operator gave no provider.
    let bare = AccountServer::new();
    let (device, _) = logged_in(&bare, "minji").await;
    let error = set(&device.sync, &phone, true).await.unwrap_err();
    assert_eq!(
        (error.code, error.message.as_str()),
        ("push_unavailable", push::NOT_SERVED)
    );
    assert_eq!(
        super::status(&device.sync, &phone).await.unwrap().reason,
        Some(push::NOT_SERVED)
    );
    assert!(
        phone.drawn.lock().unwrap().is_empty(),
        "no token was asked for"
    );
    for message in [
        push::NOT_IN_BUILD,
        push::NOT_CONFIGURED,
        push::NO_PLAY_SERVICES,
        push::NOT_LOGGED_IN,
        push::NOT_SERVED,
        push::PHONE_ONLY,
    ] {
        assert!(hangul(message), "{message}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_registration_the_phone_or_the_server_refuses_leaves_nothing() {
    let server = AccountServer::with_push(Arc::new(Kept::default()));
    let (device, _) = logged_in(&server, "minji").await;
    let phone = FakePhone::ready();
    *phone.refuse.lock().unwrap() =
        Some("Firebase에서 이 휴대폰의 알림 토큰을 받지 못했습니다.".into());
    let error = set(&device.sync, &phone, true).await.unwrap_err();
    assert_eq!(error.code, "push_failed");
    assert!(hangul(&error.message));
    assert!(!phone.state().enabled);

    // A zone the server does not know: the server refuses, and the phone's token and key go.
    struct Elsewhere(FakePhone);
    impl PhonePush for Elsewhere {
        async fn phone(&self) -> Option<Phone> {
            self.0.phone().await
        }
        async fn enable(&self, device: &str) -> Result<Enabled, String> {
            let mut enabled = self.0.enable(device).await?;
            enabled.time_zone = "Mars/Olympus_Mons".into();
            Ok(enabled)
        }
        async fn disable(&self) -> Result<bool, String> {
            self.0.disable().await
        }
    }
    quiet_hours(&device, Some(("23:00", "07:00")));
    let elsewhere = Elsewhere(FakePhone::ready());
    let error = set(&device.sync, &elsewhere, true).await.unwrap_err();
    assert!(hangul(&error.message), "{error:?}");
    let (id, _, _) = elsewhere.0.last();
    assert!(server
        .supervisor
        .push_state(&id)
        .unwrap()
        .registration
        .is_none());
    assert_eq!(*elsewhere.0.disabled.lock().unwrap(), 1);
    assert!(!elsewhere.0.state().enabled);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refresh_registers_again_only_when_the_registration_is_stale() {
    let server = AccountServer::with_push(Arc::new(Kept::default()));
    let (device, _) = logged_in(&server, "minji").await;
    let phone = FakePhone::ready();
    // Off: nothing is asked.
    device.link.forget_requests();
    assert!(!refresh(&device.sync, &phone).await.unwrap());
    assert!(device.link.requests().is_empty());

    set(&device.sync, &phone, true).await.unwrap();
    assert!(!refresh(&device.sync, &phone).await.unwrap(), "current");
    assert_eq!(phone.drawn.lock().unwrap().len(), 1);

    // New quiet hours: registered again with them.
    quiet_hours(&device, Some(("22:30", "06:00")));
    assert!(refresh(&device.sync, &phone).await.unwrap());
    let (id, _, _) = phone.last();
    let quiet = server
        .supervisor
        .push_state(&id)
        .unwrap()
        .registration
        .unwrap()
        .quiet
        .unwrap();
    assert_eq!((quiet.start_minute, quiet.end_minute), (1350, 360));
    assert!(!refresh(&device.sync, &phone).await.unwrap());

    // A new token from Firebase, or keys the phone lost.
    phone.change(|state| state.token_changed = true);
    assert!(refresh(&device.sync, &phone).await.unwrap());
    phone.change(|state| state.keys = false);
    assert!(refresh(&device.sync, &phone).await.unwrap());
    assert_eq!(phone.drawn.lock().unwrap().len(), 4);
    // Unreachable: an error, nothing changed on the phone.
    phone.change(|state| state.token_changed = true);
    device.link.set_offline(true);
    assert_eq!(
        refresh(&device.sync, &phone).await.unwrap_err().code,
        "offline"
    );
    assert!(phone.state().enabled);
}

#[tokio::test(flavor = "multi_thread")]
async fn no_answer_carries_the_token_or_the_key() {
    let server = AccountServer::with_push(Arc::new(Kept::default()));
    let (device, _) = logged_in(&server, "minji").await;
    let phone = FakePhone::ready();
    let on = set(&device.sync, &phone, true).await.unwrap();
    let (_, token, key) = phone.last();
    let shown = super::status(&device.sync, &phone).await.unwrap();
    for text in [
        format!("{on:?}"),
        serde_json::to_string(&on).unwrap(),
        format!("{shown:?}"),
        serde_json::to_string(&shown).unwrap(),
    ] {
        assert!(!text.contains(&token) && !text.contains(&key), "{text}");
    }
    // Nor the profile: the choice is the phone's, the registration the server's.
    crate::device_sync::testing::assert_not_in_files(device.directory.path(), &token);
    crate::device_sync::testing::assert_not_in_files(device.directory.path(), &key);
}
