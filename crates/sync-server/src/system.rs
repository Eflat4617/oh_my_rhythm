//! What the server takes from the machine: the clock, random bits, and the
//! ids and secrets made from them. Tests pass their own clock.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest as _, Sha256};

/// Unix milliseconds. Times on the server are records of when something
/// happened (a pairing code's expiry, a device's last request); they never
/// order records or decide a conflict (I8).
pub trait Clock: Send + Sync + fmt::Debug {
    fn now_ms(&self) -> i64;
}

/// The system clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| {
                i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
            })
    }
}

/// Random bits for ids, tokens and pairing codes.
pub trait Random: Send + Sync + fmt::Debug {
    /// Fills `buffer`.
    ///
    /// # Errors
    ///
    /// When the source has no bits to give.
    fn fill(&self, buffer: &mut [u8]) -> Result<(), RandomError>;
}

/// The operating system's random source.
#[derive(Clone, Copy, Debug, Default)]
pub struct OsRandom;

impl Random for OsRandom {
    fn fill(&self, buffer: &mut [u8]) -> Result<(), RandomError> {
        getrandom::fill(buffer).map_err(|_| RandomError)
    }
}

/// The random source failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RandomError;

impl fmt::Display for RandomError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("the random source failed")
    }
}

impl std::error::Error for RandomError {}

/// A UUIDv7 (RFC 9562) in canonical lowercase form: the time `now_ms` and
/// 74 random bits.
///
/// # Errors
///
/// When `random` fails.
pub fn uuid_v7(now_ms: i64, random: &dyn Random) -> Result<String, RandomError> {
    let mut bytes = [0_u8; 16];
    random.fill(&mut bytes[6..])?;
    let millis = u64::try_from(now_ms).unwrap_or(0).to_be_bytes();
    bytes[..6].copy_from_slice(&millis[2..]);
    bytes[6] = 0x70 | (bytes[6] & 0x0f);
    bytes[8] = 0x80 | (bytes[8] & 0x3f);
    let hex = to_hex(&bytes);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

/// Bytes of a device token.
pub const TOKEN_BYTES: usize = 32;

/// A new device token: 32 random bytes as 64 lowercase hex digits. The
/// server keeps only its [`token_hash`].
///
/// # Errors
///
/// When `random` fails.
pub fn new_token(random: &dyn Random) -> Result<String, RandomError> {
    let mut bytes = [0_u8; TOKEN_BYTES];
    random.fill(&mut bytes)?;
    Ok(to_hex(&bytes))
}

/// Whether `text` has a token's shape. Anything else is refused before it
/// is hashed.
#[must_use]
pub fn is_token(text: &str) -> bool {
    text.len() == TOKEN_BYTES * 2
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// SHA-256 of a token or a pairing code, under a domain tag of its own.
#[must_use]
pub fn secret_hash(domain: &str, secret: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(domain.as_bytes());
    hasher.update([0]);
    hasher.update(secret.as_bytes());
    hasher.finalize().into()
}

/// Compares two hashes in time that does not depend on where they differ.
#[must_use]
pub fn same_hash(left: &[u8; 32], right: &[u8; 32]) -> bool {
    let difference = left
        .iter()
        .zip(right)
        .fold(0_u8, |difference, (left, right)| {
            difference | (left ^ right)
        });
    // black_box keeps the fold from being cut short.
    std::hint::black_box(difference) == 0
}

/// Lowercase hex.
#[must_use]
pub fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(char::from(HEX[usize::from(byte >> 4)]));
        text.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    text
}

#[cfg(test)]
mod tests {
    use rhythm_device_sync::wire::is_uuid;

    use super::*;

    #[derive(Debug)]
    struct Fixed(u8);

    impl Random for Fixed {
        fn fill(&self, buffer: &mut [u8]) -> Result<(), RandomError> {
            buffer.fill(self.0);
            Ok(())
        }
    }

    #[test]
    fn ids_are_version_7_uuids_in_canonical_form() {
        let id = uuid_v7(0x0190_d5c3_7a3b, &Fixed(0xff)).unwrap();
        assert_eq!(id, "0190d5c3-7a3b-7fff-bfff-ffffffffffff");
        assert!(is_uuid(&id));
        let id = uuid_v7(1_764_000_000_000, &Fixed(0)).unwrap();
        assert!(is_uuid(&id));
        assert_eq!(&id[14..15], "7");
        assert_eq!(&id[19..20], "8");
        assert!(is_uuid(&uuid_v7(-5, &OsRandom).unwrap()));
        assert_ne!(
            uuid_v7(1, &OsRandom).unwrap(),
            uuid_v7(1, &OsRandom).unwrap()
        );
    }

    #[test]
    fn tokens_are_64_hex_digits_and_compared_by_hash() {
        let token = new_token(&OsRandom).unwrap();
        assert!(is_token(&token));
        assert_ne!(token, new_token(&OsRandom).unwrap());
        for text in ["", "abc", &"A".repeat(64), &"0".repeat(63), &"g".repeat(64)] {
            assert!(!is_token(text), "{text}");
        }
        let hash = secret_hash("token", &token);
        assert!(same_hash(&hash, &secret_hash("token", &token)));
        assert!(!same_hash(&hash, &secret_hash("code", &token)));
        let mut other = hash;
        other[31] ^= 1;
        assert!(!same_hash(&hash, &other));
    }
}
