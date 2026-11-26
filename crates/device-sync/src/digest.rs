//! Record hashes and the digest of a set of records (PHASE5-PLAN §2.6).
//!
//! The digest is the XOR of every record's hash, tombstones included, so it
//! does not depend on order and the server updates it per record in a
//! batch: XOR out the old hash, XOR in the new one. Two replicas with the
//! same digest hold the same records (I6). It is a checksum between honest
//! parties, not a commitment: XOR sets are easy to collide on purpose.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest as _, Sha256};

use crate::{Error, Record, RecordKey, RecordType, State};

/// Separates record hashes from any other SHA-256 use.
const DOMAIN: &[u8] = b"rhythm-device-sync record v1\0";

/// SHA-256 of a record: the domain tag, then the type, the key, a deleted
/// byte (0 or 1) and the body's canonical text (empty for a tombstone),
/// each text preceded by its UTF-8 length as 8 big-endian bytes.
#[must_use]
pub fn record_hash(kind: &RecordType, key: &RecordKey, state: &State) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(DOMAIN);
    update_text(&mut hasher, kind.as_str());
    update_text(&mut hasher, key.as_str());
    hasher.update([u8::from(state.is_deleted())]);
    update_text(&mut hasher, state.body().map_or("", |body| body.as_str()));
    hasher.finalize().into()
}

fn update_text(hasher: &mut Sha256, text: &str) {
    let length = u64::try_from(text.len()).unwrap_or(u64::MAX);
    hasher.update(length.to_be_bytes());
    hasher.update(text.as_bytes());
}

/// The XOR of a set of record hashes. Written as 64 lowercase hex digits.
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Digest([u8; 32]);

impl Digest {
    /// The digest of no records.
    pub const EMPTY: Self = Self([0; 32]);

    /// The digest of `records`.
    #[must_use]
    pub fn of<'a>(records: impl IntoIterator<Item = &'a Record>) -> Self {
        let mut digest = Self::EMPTY;
        for record in records {
            digest.toggle(&record.hash());
        }
        digest
    }

    /// Adds a hash that is not in the set, or removes one that is.
    pub fn toggle(&mut self, hash: &[u8; 32]) {
        for (byte, other) in self.0.iter_mut().zip(hash) {
            *byte ^= other;
        }
    }

    #[must_use]
    pub fn bytes(&self) -> [u8; 32] {
        self.0
    }

    #[must_use]
    pub fn to_hex(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut text = String::with_capacity(64);
        for byte in self.0 {
            text.push(char::from(HEX[usize::from(byte >> 4)]));
            text.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
        text
    }
}

impl From<[u8; 32]> for Digest {
    fn from(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
}

impl FromStr for Digest {
    type Err = Error;

    /// Reads 64 lowercase hex digits.
    fn from_str(text: &str) -> Result<Self, Error> {
        let invalid = || Error::InvalidMessage(format!("{text:?} is not a digest"));
        let bytes = text.as_bytes();
        if bytes.len() != 64 {
            return Err(invalid());
        }
        let mut digest = [0_u8; 32];
        let (pairs, _) = bytes.as_chunks::<2>();
        for (slot, [high, low]) in digest.iter_mut().zip(pairs) {
            let high = hex_value(*high).ok_or_else(invalid)?;
            let low = hex_value(*low).ok_or_else(invalid)?;
            *slot = high << 4 | low;
        }
        Ok(Self(digest))
    }
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.to_hex())
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Digest({})", self.to_hex())
    }
}

impl Serialize for Digest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Digest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Body;

    fn record(key: &str, state: State) -> Record {
        Record::new(
            RecordType::new("task").unwrap(),
            RecordKey::new([key]).unwrap(),
            state,
        )
    }

    fn live(key: &str, body: &str) -> Record {
        record(key, State::Live(Body::parse(body).unwrap()))
    }

    #[test]
    fn every_part_of_a_record_changes_its_hash() {
        let base = live("a", r#"{"x":1}"#);
        let others = [
            live("b", r#"{"x":1}"#),
            live("a", r#"{"x":2}"#),
            record("a", State::Deleted),
            Record::new(
                RecordType::new("note").unwrap(),
                base.key.clone(),
                base.state.clone(),
            ),
        ];
        for other in &others {
            assert_ne!(base.hash(), other.hash(), "{other:?}");
        }
        // Length prefixes keep the type and key apart: "ab" + "c" is not "a" + "bc".
        let a = record_hash(
            &RecordType::new("ab").unwrap(),
            &RecordKey::new(["c"]).unwrap(),
            &State::Deleted,
        );
        let b = record_hash(
            &RecordType::new("a").unwrap(),
            &RecordKey::new(["bc"]).unwrap(),
            &State::Deleted,
        );
        assert_ne!(a, b);
    }

    #[test]
    fn the_digest_ignores_order_and_toggles() {
        let records = [
            live("a", r#"{"x":1}"#),
            live("b", "{}"),
            record("c", State::Deleted),
        ];
        let forward = Digest::of(&records);
        let backward = Digest::of(records.iter().rev());
        assert_eq!(forward, backward);
        assert_ne!(forward, Digest::EMPTY);
        let mut digest = forward;
        for record in &records {
            digest.toggle(&record.hash());
        }
        assert_eq!(digest, Digest::EMPTY);
        assert_eq!(Digest::of(&[]), Digest::EMPTY);
    }

    #[test]
    fn digests_read_back_from_hex() {
        let digest = Digest::of(&[live("a", "{}")]);
        assert_eq!(digest.to_hex().parse::<Digest>().unwrap(), digest);
        assert_eq!(
            serde_json::to_string(&digest).unwrap(),
            format!("\"{digest}\"")
        );
        assert_eq!(
            serde_json::from_str::<Digest>(&format!("\"{digest}\"")).unwrap(),
            digest
        );
        assert_eq!(Digest::EMPTY.to_hex(), "0".repeat(64));
        for text in ["", "0", &"g".repeat(64), &"A".repeat(64), &"0".repeat(65)] {
            assert!(text.parse::<Digest>().is_err(), "{text}");
        }
    }
}
