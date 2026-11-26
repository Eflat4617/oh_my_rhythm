//! Server push's payload and its sealing (PHASE8-PLAN §2.6, DECISIONS
//! D88; docs/SYNC.md "Push").
//!
//! A phone that registers for pushes draws a 32-byte push key and gives it
//! to the server with its provider token (`wire::PushRegister`). Every
//! payload the server sends it is the JSON of a [`PushPayload`] sealed with
//! AES-256-GCM under that key: a 12-byte random nonce, then the ciphertext
//! with its 16-byte tag. The associated data is `"rhythm/push/v1"`, a zero
//! byte and the device's id, so a payload opens only on the device it was
//! sealed for. The provider (Google for FCM) sees the sealed bytes' size and
//! when they were sent, never a word of the notification.
//!
//! The phone opens the payload in Kotlin; [`open`] is the reference it
//! follows, and the golden text `push-sealed.json` (from an independent
//! implementation) fixes the bytes. Callers pass the nonce in: this crate
//! draws no random bits.

use std::fmt;

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use zeroize::{Zeroize as _, Zeroizing};

use crate::Error;
use crate::account::{fixed, hex_value, same_bytes, secret_value, to_hex};
use crate::wire::PushKind;

/// Bytes of a push key.
pub const PUSH_KEY_BYTES: usize = 32;
/// Bytes of a sealed payload's nonce, at its start.
pub const NONCE_BYTES: usize = 12;
/// Bytes of a sealed payload's tag, at its end.
pub const TAG_BYTES: usize = 16;
/// The longest payload JSON, in bytes: sealed and in base64 it stays under
/// the 4 KB a provider's data message carries.
pub const MAX_PAYLOAD_BYTES: usize = 2800;
/// The payload format's version, [`PushPayload::v`].
pub const PAYLOAD_VERSION: u32 = 1;

const AAD_DOMAIN: &[u8] = b"rhythm/push/v1";

/// The key a phone drew for its registration. The server keeps it to seal
/// payloads; it is never logged or shown.
#[derive(Clone)]
pub struct PushKey([u8; PUSH_KEY_BYTES]);
hex_value!(PushKey, 32, "the push key");
secret_value!(PushKey);

/// What a push says, before sealing. A `sync` or `key` push carries only
/// its kind; a `notify` push the notification.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushPayload {
    /// [`PAYLOAD_VERSION`].
    pub v: u32,
    /// The push's id (unique per server): a provider may deliver a message
    /// twice, and the phone shows it once.
    pub id: String,
    pub kind: PushKind,
    /// When the server was asked for it, Unix ms.
    pub at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

impl fmt::Debug for PushPayload {
    /// The words stay out of debug output.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PushPayload")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("at_ms", &self.at_ms)
            .field("category", &self.category)
            .finish_non_exhaustive()
    }
}

/// The associated data of a payload sealed for `device`.
fn associated(device: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(AAD_DOMAIN.len() + 1 + device.len());
    aad.extend_from_slice(AAD_DOMAIN);
    aad.push(0);
    aad.extend_from_slice(device.as_bytes());
    aad
}

fn cipher(key: &PushKey) -> Result<LessSafeKey, Error> {
    UnboundKey::new(&AES_256_GCM, &key.0)
        .map(LessSafeKey::new)
        .map_err(|_| Error::InvalidMessage("the push key does not make a cipher".into()))
}

/// The payload's JSON, as it is sealed.
///
/// # Errors
///
/// [`Error::InvalidMessage`] past [`MAX_PAYLOAD_BYTES`].
pub fn payload_bytes(payload: &PushPayload) -> Result<Vec<u8>, Error> {
    let bytes = serde_json::to_vec(payload)
        .map_err(|_| Error::InvalidMessage("the payload does not serialize".into()))?;
    if bytes.len() > MAX_PAYLOAD_BYTES {
        return Err(Error::InvalidMessage(format!(
            "a push payload of {} bytes is over {MAX_PAYLOAD_BYTES}",
            bytes.len()
        )));
    }
    Ok(bytes)
}

/// Seals `payload` for `device` with its push key: nonce, ciphertext and
/// tag. `nonce` must never repeat under one key (the server draws it at
/// random).
///
/// # Errors
///
/// [`Error::InvalidMessage`] for a payload over [`MAX_PAYLOAD_BYTES`].
pub fn seal(
    key: &PushKey,
    device: &str,
    nonce: [u8; NONCE_BYTES],
    payload: &PushPayload,
) -> Result<Vec<u8>, Error> {
    let mut text = Zeroizing::new(payload_bytes(payload)?);
    let mut sealed = Vec::with_capacity(NONCE_BYTES + text.len() + TAG_BYTES);
    sealed.extend_from_slice(&nonce);
    sealed.extend_from_slice(&text);
    text.zeroize();
    let (_, body) = sealed.split_at_mut(NONCE_BYTES);
    let tag = cipher(key)?
        .seal_in_place_separate_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(associated(device)),
            body,
        )
        .map_err(|_| Error::InvalidMessage("sealing the payload failed".into()))?;
    sealed.extend_from_slice(tag.as_ref());
    Ok(sealed)
}

/// Opens a payload sealed for `device` (what the phone does).
///
/// # Errors
///
/// [`Error::InvalidMessage`] when it is too short, was not sealed with this
/// key for this device, or does not read as a payload.
pub fn open(key: &PushKey, device: &str, sealed: &[u8]) -> Result<PushPayload, Error> {
    let refused = || Error::InvalidMessage("the payload does not open".into());
    if sealed.len() < NONCE_BYTES + TAG_BYTES {
        return Err(refused());
    }
    let (nonce, rest) = sealed.split_at(NONCE_BYTES);
    let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| refused())?;
    let mut buffer = Zeroizing::new(rest.to_vec());
    let text = cipher(key)?
        .open_in_place(nonce, Aad::from(associated(device)), &mut buffer)
        .map_err(|_| refused())?;
    serde_json::from_slice(text).map_err(|_| refused())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE: &str = "0190d5c6-2222-7333-8444-555566667777";

    fn payload() -> PushPayload {
        PushPayload {
            v: PAYLOAD_VERSION,
            id: "0190d5c9-0000-7000-8000-000000000001".into(),
            kind: PushKind::Notify,
            at_ms: 1_764_000_000_000,
            category: Some("cybercampus".into()),
            title: Some("새 과제".into()),
            body: Some("자료구조 3".into()),
            target: Some("assignment/42".into()),
        }
    }

    #[test]
    fn a_sealed_payload_opens_for_its_device_and_key_only() {
        let key = PushKey::from_bytes([3; 32]);
        let sealed = seal(&key, DEVICE, [9; 12], &payload()).unwrap();
        assert_eq!(&sealed[..NONCE_BYTES], &[9; 12]);
        assert_eq!(open(&key, DEVICE, &sealed).unwrap(), payload());
        assert!(!sealed.windows(3).any(|window| window == "새".as_bytes()));
        let other_key = PushKey::from_bytes([4; 32]);
        assert!(open(&other_key, DEVICE, &sealed).is_err());
        assert!(open(&key, "0190d5c7-3333-7444-8555-666677778888", &sealed).is_err());
        let mut flipped = sealed.clone();
        flipped[20] ^= 1;
        assert!(open(&key, DEVICE, &flipped).is_err());
        assert!(open(&key, DEVICE, &sealed[..27]).is_err());
        // Another nonce, other bytes.
        assert_ne!(seal(&key, DEVICE, [8; 12], &payload()).unwrap(), sealed);
    }

    #[test]
    fn a_payload_over_the_limit_is_refused() {
        let key = PushKey::from_bytes([3; 32]);
        let mut long = payload();
        long.body = Some("가".repeat(1000));
        assert!(seal(&key, DEVICE, [0; 12], &long).is_err());
        long.body = Some("가".repeat(800));
        assert!(seal(&key, DEVICE, [0; 12], &long).is_ok());
    }

    #[test]
    fn the_key_stays_out_of_debug_output() {
        let key = PushKey::parse(&"5e".repeat(32)).unwrap();
        assert_eq!(format!("{key:?}"), "PushKey(…)");
        assert_eq!(key.to_hex(), "5e".repeat(32));
        assert!(!format!("{:?}", payload()).contains("과제"));
    }
}
