//! The link between account mode's supervisor and an account's core
//! process (PHASE8-PLAN §2.1 "감독자와 코어 사이", DECISIONS D83).
//!
//! The supervisor starts one `rhythm-core-host` per account and hands it one
//! end of a socket pair as its standard input; nothing else reaches that
//! socket, so the link has no authentication of its own. Over it go frames:
//! a 4-byte big-endian length, that many bytes of a JSON header, another
//! 4-byte length and that many bytes of body. The header is [`ToCore`] or
//! [`FromCore`]; the body is the protocol v1 body a request or an answer
//! carries, and empty otherwise.
//!
//! The core is a device of its account's space (kind `core`): it sends
//! protocol v1's requests with its device token, and the supervisor answers
//! them on that space as it answers a device's HTTPS request. The account
//! key reaches the core only here, after the supervisor checked it against
//! the account's key commitment; the core holds it in memory. So do the
//! account's secrets, sealed by a device with that key: the supervisor sends
//! each to the core as it keeps it, and only the core opens them.
//!
//! The core's server jobs (PHASE8-PLAN §2.2 "서버 작업 요청") come over the
//! link too: a device's `/v1/core/*` or `/v1/files/*` request is a
//! [`ToCore::Job`] and its answer a [`FromCore::Done`] (the bodies are in
//! [`super::core_jobs`]). Every request a core sends to the school waits for
//! a turn the supervisor grants ([`FromCore::Turn`]): one server's cores
//! together keep the school's pace, [`SCHOOL_GAP`] between two requests, as
//! one device does.
//!
//! The core also asks the supervisor's shared embedding to embed and
//! classify notices ([`FromCore::Embed`], [`EmbedRequest`]), and asks it to
//! send the account's registered phones a notification it computed
//! ([`FromCore::Notify`], a [`super::PushNotice`]; PHASE8-PLAN §2.6).

use std::fmt;
// A length of time only: the crate reads no clock (`tests/purity.rs`).
use core::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::Error;
use crate::account::{AccountKey, Ciphertext, KeyCommit};

mod embed;

pub use embed::{
    EmbedAnswer, EmbedNotice, EmbedRequest, EmbedUnavailable, EmbeddedNotice, MAX_EMBED_NOTICES,
    MAX_EMBED_REQUEST_BYTES,
};

/// The bytes of each length in a frame.
pub const LENGTH_BYTES: usize = 4;
/// The largest header.
pub const MAX_HEADER_BYTES: usize = 64 * 1024;
/// The largest body of a request the core sends: protocol v1's largest
/// request ([`super::MAX_REQUEST_BYTES`]).
pub const MAX_REQUEST_BODY_BYTES: usize = super::MAX_REQUEST_BYTES;
/// The largest body of an answer the supervisor sends: the most a device
/// reads of an answer (a first pull of a whole space).
pub const MAX_ANSWER_BODY_BYTES: usize = 256 << 20;
/// The least time between two requests to the school from all of one
/// server's cores: the gap one device keeps between its own (the app's eClass
/// session, `archive/cybercampus/client.rs`).
pub const SCHOOL_GAP: Duration = Duration::from_millis(700);

/// The core's device token: a secret, hidden from debug output.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LinkToken(String);

impl LinkToken {
    #[must_use]
    pub fn new(token: String) -> Self {
        Self(token)
    }

    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for LinkToken {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("LinkToken(…)")
    }
}

/// Who the core is in its account's space: the first frame the supervisor
/// sends. The token is new each time the core starts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Join {
    pub account: String,
    pub device_id: String,
    pub token: LinkToken,
    pub space: String,
    pub epoch: String,
    /// The account key's commitment, when a device has set the key: the
    /// core checks a key it is handed against it.
    pub key_commit: Option<KeyCommit>,
}

/// What the supervisor sends the core.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToCore {
    /// The first frame.
    Join(Join),
    /// The account key a device supplied, which matched the account's key
    /// commitment. The core holds it in memory only.
    Key { key: AccountKey },
    /// Drop the account key (서버에서 열쇠 지우기, an account turned off).
    Forget,
    /// The account's space or key moved (another device's batch, say): a
    /// round now may find something, as `GET /v1/events` tells a device.
    Moved,
    /// The answer to the core's request `id`; the body is the answer's
    /// (an [`EmbedAnswer`] for an [`FromCore::Embed`], a
    /// [`super::PushOutcome`] or an error body for a [`FromCore::Notify`]).
    Answer { id: u64, status: u16 },
    /// A secret of the account as the supervisor keeps it, sealed with the
    /// account key by a device (`cybercampus`, the eClass login): sent after
    /// the join for each secret and again whenever a device puts it. The
    /// core opens it only while it holds the key, and only in memory.
    Secret {
        name: String,
        ciphertext: Ciphertext,
        key_version: u32,
    },
    /// The secret `name` is gone: a device deleted it.
    SecretGone { name: String },
    /// The core's school request `id` may go now ([`FromCore::Turn`]).
    Turn { id: u64 },
    /// A server job a device of the account asked for: `/v1/core/*` or
    /// `/v1/files/*` with its query, and the device's id; the body is the
    /// request's. The core answers [`FromCore::Done`].
    Job {
        id: u64,
        method: Method,
        path: String,
        device: String,
    },
    /// The operator's AI (`serve --ai-key`, DECISIONS U43): the core runs
    /// the account's AI jobs with it (PHASE8-PLAN §2.5, B36). Sent after
    /// the join when the server holds a key; the core keeps it in memory
    /// only.
    Ai(AiSettings),
}

/// What the account's core runs AI jobs with: the operator's address,
/// model, reasoning effort and prices, and the shared key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AiSettings {
    /// The OpenAI-compatible base URL (`https://…`, its path ending before
    /// `/chat/completions`).
    pub address: String,
    pub model: String,
    /// `low`, `medium` or `high`, or none to send none.
    pub reasoning_effort: Option<String>,
    /// Micro-dollars per million tokens: the spend ledger's prices.
    pub input_micro_usd_per_m: i64,
    pub output_micro_usd_per_m: i64,
    pub cached_input_micro_usd_per_m: i64,
    pub key: AiKey,
}

/// The operator's shared API key: a secret, hidden from debug output and
/// cleared from memory when dropped.
#[derive(Clone, PartialEq, Eq)]
pub struct AiKey(Zeroizing<String>);

impl AiKey {
    #[must_use]
    pub fn new(key: String) -> Self {
        Self(Zeroizing::new(key))
    }

    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for AiKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("AiKey(…)")
    }
}

impl Serialize for AiKey {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for AiKey {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::new)
    }
}

/// A method of protocol v1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Method {
    Get,
    Post,
}

/// What the core sends the supervisor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FromCore {
    /// The core opened its profile and joined the space: requests follow.
    Ready,
    /// A request of protocol v1 as the core's device: the path and query
    /// under `/v1`, the token, and the body in the frame's body.
    Request {
        id: u64,
        method: Method,
        path: String,
        token: LinkToken,
    },
    /// The core holds the account key `commit` names.
    KeyHeld { commit: KeyCommit },
    /// The core refused a key that does not match its join's commitment.
    KeyRefused,
    /// May the core's school request `id` go? The supervisor answers
    /// [`ToCore::Turn`] when it is that request's turn among all its cores'.
    Turn { id: u64 },
    /// The answer to the job `id`: its status and, for a file, its type;
    /// the body is the answer's.
    Done {
        id: u64,
        status: u16,
        content_type: Option<String>,
    },
    /// A batch for the shared embedding: an [`EmbedRequest`] in the frame's
    /// body. Answered by [`ToCore::Answer`] with the same `id`.
    Embed { id: u64 },
    /// A notification for the account's registered phones: a
    /// [`super::PushNotice`] in the frame's body, which the supervisor
    /// queues as it does every push (quiet hours, the rate limit, dedupe).
    /// Answered by [`ToCore::Answer`] with the same `id`: 200 and a
    /// [`super::PushOutcome`], or an error status and body.
    Notify { id: u64 },
}

/// One frame's bytes: the header as JSON, then `body`.
///
/// # Errors
///
/// [`Error::InvalidMessage`] for a header or body over its limit.
pub fn encode<T: Serialize>(header: &T, body: &[u8]) -> Result<Vec<u8>, Error> {
    // A key's frame holds the key: the header's own buffer is cleared too.
    let header = Zeroizing::new(
        serde_json::to_vec(header).map_err(|error| Error::InvalidMessage(error.to_string()))?,
    );
    if header.len() > MAX_HEADER_BYTES {
        return Err(Error::InvalidMessage("a link header over its limit".into()));
    }
    if body.len() > MAX_ANSWER_BODY_BYTES {
        return Err(Error::InvalidMessage("a link body over its limit".into()));
    }
    let mut frame = Vec::with_capacity(2 * LENGTH_BYTES + header.len() + body.len());
    frame.extend_from_slice(&length_bytes(header.len()));
    frame.extend_from_slice(&header);
    frame.extend_from_slice(&length_bytes(body.len()));
    frame.extend_from_slice(body);
    Ok(frame)
}

fn length_bytes(length: usize) -> [u8; LENGTH_BYTES] {
    // Both limits are far below u32::MAX.
    u32::try_from(length).unwrap_or(u32::MAX).to_be_bytes()
}

/// A length read from a frame, at most `limit`.
///
/// # Errors
///
/// [`Error::InvalidMessage`] past the limit: the reader drops the link.
pub fn length(bytes: [u8; LENGTH_BYTES], limit: usize) -> Result<usize, Error> {
    let length = usize::try_from(u32::from_be_bytes(bytes)).unwrap_or(usize::MAX);
    if length > limit {
        return Err(Error::InvalidMessage(format!(
            "a link frame part of {length} bytes is over {limit}"
        )));
    }
    Ok(length)
}

/// Reads a frame's header.
///
/// # Errors
///
/// [`Error::InvalidMessage`] for a header that does not read.
pub fn header<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Error> {
    serde_json::from_slice(bytes).map_err(|error| Error::InvalidMessage(error.to_string()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn read<T: DeserializeOwned>(frame: &[u8]) -> (T, Vec<u8>) {
        let header_length = length(frame[..4].try_into().unwrap(), MAX_HEADER_BYTES).unwrap();
        let header_end = 4 + header_length;
        let body_length = length(
            frame[header_end..header_end + 4].try_into().unwrap(),
            MAX_ANSWER_BODY_BYTES,
        )
        .unwrap();
        let body = frame[header_end + 4..].to_vec();
        assert_eq!(body.len(), body_length);
        (header(&frame[4..header_end]).unwrap(), body)
    }

    #[test]
    fn frames_carry_a_header_and_a_body() {
        let join = ToCore::Join(Join {
            account: "0190d5c8-4444-7555-8666-777788889999".into(),
            device_id: "0190d5c6-2222-7333-8444-555566667777".into(),
            token: LinkToken::new("0f".repeat(32)),
            space: "0190d5c2-0000-7000-8000-0000000005ac".into(),
            epoch: "0190d5c4-0000-7000-8000-00000000e70c".into(),
            key_commit: Some(KeyCommit::from_bytes([0xc0; 32])),
        });
        let frame = encode(&join, b"").unwrap();
        let header_length =
            usize::try_from(u32::from_be_bytes(frame[..4].try_into().unwrap())).unwrap();
        assert_eq!(frame.len(), 4 + header_length + 4);
        assert_eq!(&frame[4 + header_length..], &[0, 0, 0, 0]);
        let text = std::str::from_utf8(&frame[4..4 + header_length]).unwrap();
        assert_eq!(
            text,
            format!(
                "{{\"type\":\"join\",\"account\":\"0190d5c8-4444-7555-8666-777788889999\",\
                 \"device_id\":\"0190d5c6-2222-7333-8444-555566667777\",\"token\":\"{}\",\
                 \"space\":\"0190d5c2-0000-7000-8000-0000000005ac\",\
                 \"epoch\":\"0190d5c4-0000-7000-8000-00000000e70c\",\"key_commit\":\"{}\"}}",
                "0f".repeat(32),
                "c0".repeat(32)
            )
        );
        assert_eq!(read::<ToCore>(&frame), (join, Vec::new()));

        let request = FromCore::Request {
            id: 7,
            method: Method::Post,
            path: "/v1/batches".into(),
            token: LinkToken::new("0f".repeat(32)),
        };
        let frame = encode(&request, b"{\"records\":[]}").unwrap();
        assert_eq!(
            read::<FromCore>(&frame),
            (request, b"{\"records\":[]}".to_vec())
        );
        let answer = ToCore::Answer { id: 7, status: 200 };
        assert_eq!(
            read::<ToCore>(&encode(&answer, b"{}").unwrap()),
            (answer, b"{}".to_vec())
        );
        for message in [
            FromCore::Ready,
            FromCore::KeyRefused,
            FromCore::Turn { id: 4 },
            FromCore::Done {
                id: 5,
                status: 200,
                content_type: Some("application/pdf".into()),
            },
        ] {
            assert_eq!(read::<FromCore>(&encode(&message, b"").unwrap()).0, message);
        }
        let embed = FromCore::Embed { id: 8 };
        let frame = encode(&embed, b"{\"notices\":[]}").unwrap();
        assert_eq!(&frame[4..4 + 23], b"{\"type\":\"embed\",\"id\":8}");
        assert_eq!(
            read::<FromCore>(&frame),
            (embed, b"{\"notices\":[]}".to_vec())
        );
        let notify = FromCore::Notify { id: 9 };
        let frame = encode(&notify, b"{\"category\":\"replan\"}").unwrap();
        assert_eq!(&frame[4..4 + 24], b"{\"type\":\"notify\",\"id\":9}");
        assert_eq!(
            read::<FromCore>(&frame),
            (notify, b"{\"category\":\"replan\"}".to_vec())
        );
        for message in [
            ToCore::Forget,
            ToCore::Moved,
            ToCore::Turn { id: 4 },
            ToCore::SecretGone {
                name: "cybercampus".into(),
            },
            ToCore::Job {
                id: 6,
                method: Method::Get,
                path: "/v1/files/".to_owned() + &"ab".repeat(32),
                device: "0190d5c6-2222-7333-8444-555566667777".into(),
            },
        ] {
            assert_eq!(read::<ToCore>(&encode(&message, b"").unwrap()).0, message);
        }
        let secret = ToCore::Secret {
            name: "cybercampus".into(),
            ciphertext: Ciphertext::new(vec![0xee; 40]).unwrap(),
            key_version: 1,
        };
        let frame = encode(&secret, b"").unwrap();
        let header_length =
            usize::try_from(u32::from_be_bytes(frame[..4].try_into().unwrap())).unwrap();
        assert_eq!(
            std::str::from_utf8(&frame[4..4 + header_length]).unwrap(),
            format!(
                "{{\"type\":\"secret\",\"name\":\"cybercampus\",\"ciphertext\":\"{}\",\"key_version\":1}}",
                "ee".repeat(40)
            )
        );
        assert_eq!(read::<ToCore>(&frame).0, secret);
        let key = ToCore::Key {
            key: AccountKey::from_bytes([9; 32]),
        };
        assert_eq!(read::<ToCore>(&encode(&key, b"").unwrap()).0, key);
        assert_eq!(
            read::<FromCore>(
                &encode(
                    &FromCore::KeyHeld {
                        commit: AccountKey::from_bytes([9; 32]).commit()
                    },
                    b""
                )
                .unwrap()
            )
            .0,
            FromCore::KeyHeld {
                commit: AccountKey::from_bytes([9; 32]).commit()
            }
        );
    }

    #[test]
    fn secrets_stay_out_of_debug_output_and_lengths_are_bounded() {
        let token = "ab".repeat(32);
        let key = AccountKey::from_bytes([0x5e; 32]);
        let shown = format!(
            "{:?} {:?} {:?}",
            ToCore::Key { key: key.clone() },
            FromCore::Request {
                id: 1,
                method: Method::Get,
                path: "/v1/status".into(),
                token: LinkToken::new(token.clone()),
            },
            Join {
                account: String::new(),
                device_id: String::new(),
                token: LinkToken::new(token.clone()),
                space: String::new(),
                epoch: String::new(),
                key_commit: None,
            }
        );
        assert!(!shown.contains(&token), "{shown}");
        assert!(!shown.contains(&key.to_hex()), "{shown}");
        let ai = ToCore::Ai(AiSettings {
            address: "https://opencode.ai/inference/go/openai/v1".into(),
            model: "deepseek-v4.1-flash".into(),
            reasoning_effort: Some("medium".into()),
            input_micro_usd_per_m: 300_000,
            output_micro_usd_per_m: 1_200_000,
            cached_input_micro_usd_per_m: 6_000,
            key: AiKey::new("sk-shared-0123456789".into()),
        });
        let shown = format!("{ai:?}");
        assert!(!shown.contains("sk-shared"), "{shown}");
        let frame = encode(&ai, b"").unwrap();
        assert_eq!(read::<ToCore>(&frame).0, ai);
        assert_eq!(length([0, 0, 0, 5], 5).unwrap(), 5);
        assert!(length([0, 0, 0, 6], 5).is_err());
        assert!(length([0xff; 4], MAX_ANSWER_BODY_BYTES).is_err());
        assert!(header::<ToCore>(b"{\"type\":\"later\"}").is_err());
        assert!(encode(&FromCore::Ready, &vec![0; MAX_ANSWER_BODY_BYTES + 1]).is_err());
    }
}
