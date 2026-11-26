//! The bodies of server push (PHASE8-PLAN §2.6, DECISIONS D88; docs/SYNC.md
//! "Push"): a phone registers with the account server for notifications
//! the server sends through a push provider, and the account's core asks the
//! server to send one. The provider (FCM now) carries only a payload sealed
//! with the key the phone registered (`crate::push`); none of these bodies
//! names a provider's own format.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::Error;
use crate::push::PushKey;

/// The longest provider token (an FCM registration token), in bytes.
pub const MAX_PUSH_TOKEN_BYTES: usize = 4096;
/// The most categories a registration takes.
pub const MAX_CATEGORIES: usize = 16;
/// The longest notification title, in characters.
pub const MAX_TITLE_CHARS: usize = 200;
/// The longest notification body, in characters.
pub const MAX_BODY_CHARS: usize = 2000;
/// The longest target (where a tap goes), in bytes.
pub const MAX_TARGET_BYTES: usize = 512;
/// The longest dedupe key, in bytes.
pub const MAX_DEDUPE_BYTES: usize = 128;
/// Minutes in a day: quiet hours are minutes since local midnight below it.
pub const MINUTES_PER_DAY: u16 = 24 * 60;
/// The longest IANA time zone name.
pub const MAX_TIME_ZONE_CHARS: usize = 64;

/// What a push asks of the phone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushKind {
    /// Show a notification (high priority: the app always shows one, so the
    /// provider does not lower it).
    Notify,
    /// Run a sync round if the app is alive (normal priority, no
    /// notification).
    Sync,
    /// The server waits for the account key: supply it, or show a quiet
    /// notification that opening Rhythm resumes the server's work (high).
    Key,
}

impl PushKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Notify => "notify",
            Self::Sync => "sync",
            Self::Key => "key",
        }
    }

    /// Reads [`Self::as_str`]'s text.
    #[must_use]
    pub fn from_name(text: &str) -> Option<Self> {
        match text {
            "notify" => Some(Self::Notify),
            "sync" => Some(Self::Sync),
            "key" => Some(Self::Key),
            _ => None,
        }
    }
}

/// A word naming a category or a sensitivity: 1 to 32 of `a-z 0-9 _`,
/// starting with a letter. The server matches them and never reads them.
///
/// # Errors
///
/// [`Error::InvalidMessage`] otherwise; the message names `what` only.
pub fn push_word(text: &str, what: &str) -> Result<String, Error> {
    let bytes = text.as_bytes();
    if (1..=32).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_')
    {
        Ok(text.to_owned())
    } else {
        Err(Error::InvalidMessage(format!(
            "{what} is not 1 to 32 of a-z, 0-9 and '_' from a letter"
        )))
    }
}

/// The phone's quiet hours: from `start_minute` up to (not including)
/// `end_minute`, minutes since midnight in `time_zone` (IANA), across
/// midnight when the start is later. A notification due inside them waits
/// for their end; nothing is dropped for them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuietHours {
    pub start_minute: u16,
    pub end_minute: u16,
    pub time_zone: String,
}

impl QuietHours {
    /// The minutes are below a day and differ, and the zone has an IANA
    /// name's shape (whether the zone exists is the server's to check).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidMessage`] otherwise.
    pub fn validate(&self) -> Result<(), Error> {
        if self.start_minute >= MINUTES_PER_DAY || self.end_minute >= MINUTES_PER_DAY {
            return Err(Error::InvalidMessage(
                "quiet hours are minutes below 1440".into(),
            ));
        }
        if self.start_minute == self.end_minute {
            return Err(Error::InvalidMessage(
                "quiet hours start and end at different minutes".into(),
            ));
        }
        let zone = self.time_zone.as_bytes();
        if !(1..=MAX_TIME_ZONE_CHARS).contains(&zone.len())
            || !zone.iter().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'_' | b'-' | b'+')
            })
        {
            return Err(Error::InvalidMessage(
                "the time zone is not an IANA name".into(),
            ));
        }
        Ok(())
    }

    /// Whether `minute` (since local midnight) is inside.
    #[must_use]
    pub fn contains(&self, minute: u16) -> bool {
        if self.start_minute < self.end_minute {
            (self.start_minute..self.end_minute).contains(&minute)
        } else {
            minute >= self.start_minute || minute < self.end_minute
        }
    }
}

/// The body of `POST /v1/push/register`, from a logged-in phone. It
/// replaces the device's registration; a token another device registered
/// moves to this one.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushRegister {
    /// The provider: `fcm`. `GET /v1/push` lists the server's.
    pub provider: String,
    /// The provider's token for this app on this phone (FCM's registration
    /// token): printable ASCII without spaces.
    pub token: String,
    /// 32 random bytes the phone drew for this registration: every payload
    /// to it is sealed with them (`crate::push`).
    pub key: PushKey,
    /// The notification categories the phone wants ([`push_word`]s, at
    /// most 16; the account's core names them).
    pub categories: Vec<String>,
    /// The phone's notification sensitivity, a [`push_word`]: a
    /// notification that names the sensitivities admitting it reaches this
    /// phone only when this one is among them.
    pub sensitivity: String,
    #[serde(default)]
    pub quiet: Option<QuietHours>,
}

impl fmt::Debug for PushRegister {
    /// The token and the key stay out of debug output.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PushRegister")
            .field("provider", &self.provider)
            .field("token", &"…")
            .field("key", &self.key)
            .field("categories", &self.categories)
            .field("sensitivity", &self.sensitivity)
            .field("quiet", &self.quiet)
            .finish()
    }
}

impl PushRegister {
    /// Checks every field's shape; the categories come back without
    /// repeats, in the order given.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidMessage`], naming the field but never its value.
    pub fn validate(&self) -> Result<Vec<String>, Error> {
        push_word(&self.provider, "the provider")?;
        let token = self.token.as_bytes();
        if !(1..=MAX_PUSH_TOKEN_BYTES).contains(&token.len())
            || !token.iter().all(u8::is_ascii_graphic)
        {
            return Err(Error::InvalidMessage(
                "the push token is not 1 to 4096 printable ASCII characters".into(),
            ));
        }
        push_word(&self.sensitivity, "the sensitivity")?;
        if self.categories.len() > MAX_CATEGORIES {
            return Err(Error::InvalidMessage(format!(
                "a registration takes at most {MAX_CATEGORIES} categories"
            )));
        }
        let mut categories: Vec<String> = Vec::with_capacity(self.categories.len());
        for category in &self.categories {
            let category = push_word(category, "a category")?;
            if !categories.contains(&category) {
                categories.push(category);
            }
        }
        if let Some(quiet) = &self.quiet {
            quiet.validate()?;
        }
        Ok(categories)
    }
}

/// A device's registration as the server tells it back: never its token or
/// key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushRegistration {
    pub provider: String,
    pub categories: Vec<String>,
    pub sensitivity: String,
    pub quiet: Option<QuietHours>,
    pub registered_at_ms: i64,
}

/// The answer to `GET /v1/push` and `POST /v1/push/register`: the providers
/// this server sends through (none when its operator set none up) and this
/// device's registration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushState {
    pub providers: Vec<String>,
    pub registration: Option<PushRegistration>,
}

/// The answer to `POST /v1/push/unregister`: whether there was one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushUnregistered {
    pub removed: bool,
}

/// A notification the account's core asks the server to send to the
/// account's registered phones (the supervisor's `push_notify`; not an
/// HTTP route).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushNotice {
    /// A [`push_word`]: only phones that registered it get the notice.
    pub category: String,
    /// 1 to 200 characters.
    pub title: String,
    /// At most 2000 characters; the server shortens title and body so the
    /// sealed payload fits the provider's 4 KB.
    pub body: String,
    /// Where a tap goes, for the app to read (at most 512 bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// The same key twice for one phone within a week is sent once
    /// (at most 128 bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dedupe: Option<String>,
    /// The sensitivities that admit this notice ([`push_word`]s); none:
    /// every phone that registered the category.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admits: Option<Vec<String>>,
    /// Unix ms after which the notice is no longer worth sending (quiet
    /// hours and the rate limit hold notices back until then); none: a day
    /// after it is asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<i64>,
}

impl fmt::Debug for PushNotice {
    /// A notice's words are the person's: debug output shows their sizes.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PushNotice")
            .field("category", &self.category)
            .field("title_chars", &self.title.chars().count())
            .field("body_chars", &self.body.chars().count())
            .field("target", &self.target.as_ref().map(|_| "…"))
            .field("dedupe", &self.dedupe.as_ref().map(|_| "…"))
            .field("admits", &self.admits)
            .field("expires_at_ms", &self.expires_at_ms)
            .finish()
    }
}

impl PushNotice {
    /// Checks every field's shape.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidMessage`], naming the field but never its value.
    pub fn validate(&self) -> Result<(), Error> {
        push_word(&self.category, "the category")?;
        let title = self.title.chars().count();
        if title == 0 || title > MAX_TITLE_CHARS || self.title.trim().is_empty() {
            return Err(Error::InvalidMessage(
                "a notice's title has 1 to 200 characters".into(),
            ));
        }
        if self.body.chars().count() > MAX_BODY_CHARS {
            return Err(Error::InvalidMessage(
                "a notice's body has at most 2000 characters".into(),
            ));
        }
        if self
            .target
            .as_ref()
            .is_some_and(|target| target.len() > MAX_TARGET_BYTES)
        {
            return Err(Error::InvalidMessage(
                "a notice's target has at most 512 bytes".into(),
            ));
        }
        if self
            .dedupe
            .as_ref()
            .is_some_and(|dedupe| dedupe.is_empty() || dedupe.len() > MAX_DEDUPE_BYTES)
        {
            return Err(Error::InvalidMessage(
                "a notice's dedupe key has 1 to 128 bytes".into(),
            ));
        }
        if let Some(admits) = &self.admits {
            if admits.len() > MAX_CATEGORIES {
                return Err(Error::InvalidMessage(
                    "a notice names at most 16 sensitivities".into(),
                ));
            }
            for sensitivity in admits {
                push_word(sensitivity, "a sensitivity")?;
            }
        }
        Ok(())
    }
}

impl PushNotice {
    /// The notice as a link frame's body (`core_link::FromCore::Notify`).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidMessage`] when it does not serialize.
    pub fn to_body(&self) -> Result<Vec<u8>, Error> {
        serde_json::to_vec(self).map_err(|error| Error::InvalidMessage(error.to_string()))
    }

    /// Reads a link frame's body; [`PushNotice::validate`] checks its fields.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidMessage`] for a body that does not read.
    pub fn parse(body: &[u8]) -> Result<Self, Error> {
        serde_json::from_slice(body)
            .map_err(|_| Error::InvalidMessage("a notice does not read".into()))
    }
}

/// What asking for a push did, per registered phone of the account.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushOutcome {
    /// The account's registered phones (revoked devices not counted).
    pub devices: u32,
    /// Queued to send: now, or after quiet hours or the rate limit.
    pub queued: u32,
    /// Sent or queued before under the same dedupe key.
    pub duplicates: u32,
    /// Not their category or sensitivity.
    pub filtered: u32,
    /// Not sent: the server has no such provider now, or the phone's queue
    /// is full.
    pub skipped: u32,
}

impl PushOutcome {
    /// The outcome as a link frame's body (`core_link::ToCore::Answer`).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidMessage`] when it does not serialize.
    pub fn to_body(&self) -> Result<Vec<u8>, Error> {
        serde_json::to_vec(self).map_err(|error| Error::InvalidMessage(error.to_string()))
    }

    /// Reads a link frame's body.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidMessage`] for a body that does not read.
    pub fn parse(body: &[u8]) -> Result<Self, Error> {
        serde_json::from_slice(body).map_err(|error| Error::InvalidMessage(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn register() -> PushRegister {
        PushRegister {
            provider: "fcm".into(),
            token: "cZ1:APA91b-token_x".into(),
            key: PushKey::from_bytes([7; 32]),
            categories: vec!["cybercampus".into(), "replan".into(), "cybercampus".into()],
            sensitivity: "important".into(),
            quiet: Some(QuietHours {
                start_minute: 23 * 60,
                end_minute: 7 * 60,
                time_zone: "Asia/Seoul".into(),
            }),
        }
    }

    #[test]
    fn a_registration_is_checked_field_by_field() {
        assert_eq!(
            register().validate().unwrap(),
            ["cybercampus".to_owned(), "replan".to_owned()]
        );
        let mut bad = vec![
            PushRegister {
                provider: "FCM".into(),
                ..register()
            },
            PushRegister {
                token: String::new(),
                ..register()
            },
            PushRegister {
                token: "has space".into(),
                ..register()
            },
            PushRegister {
                token: "x".repeat(MAX_PUSH_TOKEN_BYTES + 1),
                ..register()
            },
            PushRegister {
                sensitivity: "1st".into(),
                ..register()
            },
            PushRegister {
                categories: vec!["a-b".into()],
                ..register()
            },
            PushRegister {
                categories: (0..17).map(|n| format!("c{n}")).collect(),
                ..register()
            },
        ];
        for quiet in [
            QuietHours {
                start_minute: 1440,
                end_minute: 0,
                time_zone: "UTC".into(),
            },
            QuietHours {
                start_minute: 60,
                end_minute: 60,
                time_zone: "UTC".into(),
            },
            QuietHours {
                start_minute: 60,
                end_minute: 61,
                time_zone: String::new(),
            },
            QuietHours {
                start_minute: 60,
                end_minute: 61,
                time_zone: "Asia/Seoul;".into(),
            },
        ] {
            bad.push(PushRegister {
                quiet: Some(quiet),
                ..register()
            });
        }
        for body in bad {
            let refused = body.validate().unwrap_err().to_string();
            assert!(!refused.contains("APA91b"), "{refused}");
        }
        assert!(!format!("{:?}", register()).contains("APA91b"));
        assert!(!format!("{:?}", register()).contains("0707"));
    }

    #[test]
    fn quiet_hours_run_across_midnight() {
        let night = register().quiet.unwrap();
        for (minute, inside) in [
            (22 * 60 + 59, false),
            (23 * 60, true),
            (0, true),
            (7 * 60 - 1, true),
            (7 * 60, false),
            (12 * 60, false),
        ] {
            assert_eq!(night.contains(minute), inside, "{minute}");
        }
        let day = QuietHours {
            start_minute: 9 * 60,
            end_minute: 18 * 60,
            time_zone: "UTC".into(),
        };
        assert!(day.contains(9 * 60) && day.contains(18 * 60 - 1));
        assert!(!day.contains(18 * 60) && !day.contains(8 * 60 + 59));
    }

    #[test]
    fn a_notice_is_checked_without_repeating_its_words() {
        let notice = PushNotice {
            category: "cybercampus".into(),
            title: "새 과제: 자료구조 3".into(),
            body: "마감 12월 1일".into(),
            target: Some("assignment/42".into()),
            dedupe: Some("assignment:42".into()),
            admits: None,
            expires_at_ms: None,
        };
        assert_eq!(notice.validate(), Ok(()));
        let shown = format!("{notice:?}");
        assert!(
            !shown.contains("자료구조") && !shown.contains("assignment"),
            "{shown}"
        );
        for bad in [
            PushNotice {
                title: String::new(),
                ..notice.clone()
            },
            PushNotice {
                title: "   ".into(),
                ..notice.clone()
            },
            PushNotice {
                title: "가".repeat(MAX_TITLE_CHARS + 1),
                ..notice.clone()
            },
            PushNotice {
                body: "가".repeat(MAX_BODY_CHARS + 1),
                ..notice.clone()
            },
            PushNotice {
                target: Some("t".repeat(MAX_TARGET_BYTES + 1)),
                ..notice.clone()
            },
            PushNotice {
                dedupe: Some(String::new()),
                ..notice.clone()
            },
            PushNotice {
                admits: Some(vec!["All".into()]),
                ..notice.clone()
            },
            PushNotice {
                category: String::new(),
                ..notice.clone()
            },
        ] {
            let refused = bad.validate().unwrap_err().to_string();
            assert!(!refused.contains("자료구조"), "{refused}");
        }
        assert_eq!(
            PushNotice {
                title: "가".repeat(MAX_TITLE_CHARS),
                body: "나".repeat(MAX_BODY_CHARS),
                ..notice
            }
            .validate(),
            Ok(())
        );
    }

    #[test]
    fn kinds_have_one_name() {
        for kind in [PushKind::Notify, PushKind::Sync, PushKind::Key] {
            assert_eq!(PushKind::from_name(kind.as_str()), Some(kind));
            assert_eq!(
                serde_json::to_string(&kind).unwrap(),
                format!("\"{}\"", kind.as_str())
            );
        }
        assert_eq!(PushKind::from_name("Notify"), None);
    }
}
