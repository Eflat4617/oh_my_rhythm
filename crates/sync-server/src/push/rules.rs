//! The provider-independent rules of server push (PHASE8-PLAN §2.6), as the
//! app's notifications keep them (docs/agents/proactive.md): quiet hours in
//! the phone's own zone hold a notification back until they end, at most
//! three visible notifications reach one phone in ten minutes (more wait),
//! a dedupe key is sent once, and a provider that is busy or failing is left
//! alone for a while that doubles. Pure functions over times passed in.

use rhythm_device_sync::push::{self, PushPayload};
use rhythm_device_sync::wire::{PushKind, QuietHours};
use sha2::{Digest as _, Sha256};

use super::provider::Priority;

const MINUTE_MS: i64 = 60 * 1000;
const DAY_MS: i64 = 24 * 60 * MINUTE_MS;

/// Visible pushes (`notify`, `key`) one phone gets in [`RATE_WINDOW_MS`].
pub const RATE_LIMIT: usize = 3;
pub const RATE_WINDOW_MS: i64 = 10 * MINUTE_MS;
/// How long a dedupe key is remembered for a phone.
pub const DEDUPE_WINDOW_MS: i64 = 7 * DAY_MS;
/// How long a sent or dropped push is kept (for dedupe and the rate).
pub const DONE_KEPT_MS: i64 = 7 * DAY_MS;
/// How long a notice waits to be sent when its asker named no end.
pub const DEFAULT_NOTICE_LIFETIME_MS: i64 = DAY_MS;
/// The longest a notice may wait.
pub const MAX_NOTICE_LIFETIME_MS: i64 = 7 * DAY_MS;
/// How long a `sync` or `key` push may wait (quiet hours hold a `key` push).
pub const SIGNAL_LIFETIME_MS: i64 = DAY_MS;
/// Pushes one phone may have waiting.
pub const MAX_QUEUED_PER_DEVICE: i64 = 50;
/// How long the provider keeps a push for a phone it cannot reach (the
/// plan's "TTL 1 hour").
pub const TTL_SECONDS: u32 = 60 * 60;
/// How long an account's key may be missing before its phones get a `key`
/// push (PHASE8-PLAN §2.3 "서버 재시작").
pub const KEY_WAIT_MS: i64 = 5 * MINUTE_MS;
/// The first wait after a provider asked for one, and the longest.
pub const FIRST_BACKOFF_MS: i64 = 10 * 1000;
pub const MAX_BACKOFF_MS: i64 = 10 * MINUTE_MS;

/// `notify` and `key` wake the phone and show something; `sync` does not.
#[must_use]
pub fn priority(kind: PushKind) -> Priority {
    match kind {
        PushKind::Notify | PushKind::Key => Priority::High,
        PushKind::Sync => Priority::Normal,
    }
}

/// Whether the push shows a notification, so quiet hours and the rate
/// limit hold it.
#[must_use]
pub fn is_visible(kind: PushKind) -> bool {
    matches!(kind, PushKind::Notify | PushKind::Key)
}

/// Whether `name` is a time zone this server knows.
#[must_use]
pub fn known_zone(name: &str) -> bool {
    jiff::tz::TimeZone::get(name).is_ok()
}

/// How long until the quiet hours around `now_ms` end, when they hold it
/// (minutes counted on the local wall clock, as the app counts them).
#[must_use]
pub fn quiet_wait_ms(quiet: &QuietHours, now_ms: i64) -> Option<i64> {
    let zone = jiff::tz::TimeZone::get(&quiet.time_zone).ok()?;
    let local = jiff::Timestamp::from_millisecond(now_ms)
        .ok()?
        .to_zoned(zone);
    let minute = u16::try_from(i32::from(local.hour()) * 60 + i32::from(local.minute())).ok()?;
    if !quiet.contains(minute) {
        return None;
    }
    let minutes = (quiet.end_minute + 24 * 60 - minute) % (24 * 60);
    let into_minute = i64::from(local.second()) * 1000 + i64::from(local.millisecond());
    Some((i64::from(minutes) * MINUTE_MS - into_minute).max(1))
}

/// How long until one more visible push may go, given the times (any order)
/// the phone's visible pushes were sent within the window before `now_ms`
/// (or after it: a delivery reads its `now` once and sends for a while).
#[must_use]
pub fn rate_wait_ms(sent_ms: &[i64], now_ms: i64) -> Option<i64> {
    let mut recent: Vec<i64> = sent_ms
        .iter()
        .copied()
        .filter(|at| *at > now_ms - RATE_WINDOW_MS)
        .collect();
    if recent.len() < RATE_LIMIT {
        return None;
    }
    recent.sort_unstable();
    // The oldest that must leave the window for one more to fit.
    let leaving = recent[recent.len() - RATE_LIMIT];
    Some((leaving + RATE_WINDOW_MS - now_ms).max(1))
}

/// The wait after the `attempts`-th try failed: 10 seconds doubled for each
/// earlier failure, up to 10 minutes, and never less than the provider asked.
#[must_use]
pub fn backoff_ms(attempts: u32, asked_ms: Option<i64>) -> i64 {
    let doubled = FIRST_BACKOFF_MS
        .saturating_mul(1_i64 << attempts.saturating_sub(1).min(16))
        .min(MAX_BACKOFF_MS);
    doubled.max(asked_ms.unwrap_or(0).min(DAY_MS))
}

/// The key a dedupe key is kept under: a hash, so the accounts file holds no
/// words of a notice.
#[must_use]
pub fn dedupe_hash(key: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"rhythm-sync-server push dedupe v1");
    hasher.update([0]);
    hasher.update(key.as_bytes());
    hasher.finalize().into()
}

/// Shortens one text by about an eighth, ending it with `…`; false when
/// nothing is left to cut.
fn shorten(text: &mut Option<String>) -> bool {
    let Some(value) = text.as_mut() else {
        return false;
    };
    let kept: Vec<char> = value.trim_end_matches('…').chars().collect();
    if kept.is_empty() {
        return false;
    }
    let cut = (kept.len() / 8).max(1);
    let mut shorter: String = kept[..kept.len() - cut].iter().collect();
    shorter.push('…');
    *value = shorter;
    true
}

/// The payload, its body then its title shortened until its JSON fits the
/// sealed payload's limit (`push::MAX_PAYLOAD_BYTES`); the target goes only
/// when nothing else is left.
#[must_use]
pub fn fit(mut payload: PushPayload) -> PushPayload {
    while push::payload_bytes(&payload).is_err() {
        if shorten(&mut payload.body) || shorten(&mut payload.title) {
            continue;
        }
        if payload.target.take().is_none() {
            break;
        }
    }
    payload
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2025-11-24T15:00:00Z is 2025-11-25 00:00 in Seoul (UTC+9).
    const SEOUL_MIDNIGHT_MS: i64 = 1_763_996_400_000;

    fn night() -> QuietHours {
        QuietHours {
            start_minute: 23 * 60,
            end_minute: 7 * 60,
            time_zone: "Asia/Seoul".into(),
        }
    }

    #[test]
    fn quiet_hours_hold_until_their_local_end() {
        assert_eq!(
            jiff::Timestamp::from_millisecond(SEOUL_MIDNIGHT_MS)
                .unwrap()
                .to_zoned(jiff::tz::TimeZone::get("Asia/Seoul").unwrap())
                .hour(),
            0
        );
        assert_eq!(
            quiet_wait_ms(&night(), SEOUL_MIDNIGHT_MS),
            Some(7 * 60 * MINUTE_MS)
        );
        // 06:59:30 waits thirty seconds; 07:00 and noon do not wait.
        let almost = SEOUL_MIDNIGHT_MS + 7 * 60 * MINUTE_MS - 30_000;
        assert_eq!(quiet_wait_ms(&night(), almost), Some(30_000));
        assert_eq!(
            quiet_wait_ms(&night(), SEOUL_MIDNIGHT_MS + 7 * 60 * MINUTE_MS),
            None
        );
        assert_eq!(
            quiet_wait_ms(&night(), SEOUL_MIDNIGHT_MS + 12 * 60 * MINUTE_MS),
            None
        );
        // 23:00 the day before waits eight hours.
        assert_eq!(
            quiet_wait_ms(&night(), SEOUL_MIDNIGHT_MS - 60 * MINUTE_MS),
            Some(8 * 60 * MINUTE_MS)
        );
        // The same instant is noon in another zone's day.
        let elsewhere = QuietHours {
            time_zone: "Europe/Berlin".into(),
            ..night()
        };
        assert_eq!(quiet_wait_ms(&elsewhere, SEOUL_MIDNIGHT_MS), None);
        let unknown = QuietHours {
            time_zone: "Mars/Olympus".into(),
            ..night()
        };
        assert!(!known_zone("Mars/Olympus") && known_zone("Asia/Seoul"));
        assert_eq!(quiet_wait_ms(&unknown, SEOUL_MIDNIGHT_MS), None);
    }

    #[test]
    fn three_visible_pushes_in_ten_minutes() {
        let now = 1_000_000_000;
        assert_eq!(rate_wait_ms(&[], now), None);
        assert_eq!(rate_wait_ms(&[now - 1000, now - 2000], now), None);
        let three = [now - 9 * MINUTE_MS, now - 60_000, now - 1000];
        assert_eq!(rate_wait_ms(&three, now), Some(MINUTE_MS));
        // One that left the window does not count.
        let old = [now - RATE_WINDOW_MS, now - 60_000, now - 1000];
        assert_eq!(rate_wait_ms(&old, now), None);
        let four = [
            now - 1000,
            now - 5 * MINUTE_MS,
            now - 2 * MINUTE_MS,
            now - 9 * MINUTE_MS,
        ];
        assert_eq!(rate_wait_ms(&four, now), Some(5 * MINUTE_MS));
        // Sent after the delivery read its time: still counted.
        let later = [now - 1000, now + 50, now + 90];
        assert_eq!(rate_wait_ms(&later, now), Some(RATE_WINDOW_MS - 1000));
    }

    #[test]
    fn backoff_doubles_and_heeds_the_provider() {
        assert_eq!(backoff_ms(1, None), 10_000);
        assert_eq!(backoff_ms(2, None), 20_000);
        assert_eq!(backoff_ms(3, None), 40_000);
        assert_eq!(backoff_ms(40, None), MAX_BACKOFF_MS);
        assert_eq!(backoff_ms(1, Some(120_000)), 120_000);
        assert_eq!(backoff_ms(3, Some(1000)), 40_000);
        assert_eq!(backoff_ms(1, Some(i64::MAX)), DAY_MS);
    }

    #[test]
    fn a_payload_is_shortened_to_fit() {
        let payload = PushPayload {
            v: 1,
            id: "0190d5c9-0000-7000-8000-000000000001".into(),
            kind: PushKind::Notify,
            at_ms: 1,
            category: Some("cybercampus".into()),
            title: Some("제".repeat(200)),
            body: Some("본".repeat(2000)),
            target: Some("t".repeat(512)),
        };
        let fitted = fit(payload.clone());
        let bytes = push::payload_bytes(&fitted).unwrap();
        assert!(bytes.len() <= push::MAX_PAYLOAD_BYTES);
        assert_eq!(fitted.title, payload.title);
        assert_eq!(fitted.target, payload.target);
        let body = fitted.body.unwrap();
        assert!(body.ends_with('…') && body.starts_with("본본"), "{body}");
        // Escaped characters take six bytes each.
        let escaped = PushPayload {
            title: Some("\u{1}".repeat(200)),
            body: Some("\u{2}".repeat(2000)),
            ..payload.clone()
        };
        assert!(push::payload_bytes(&fit(escaped)).is_ok());
        let small = PushPayload {
            body: Some("짧은 글".into()),
            ..payload
        };
        assert_eq!(fit(small.clone()), small);
        assert_ne!(dedupe_hash("a"), dedupe_hash("b"));
        assert_eq!(dedupe_hash("a"), dedupe_hash("a"));
    }
}
