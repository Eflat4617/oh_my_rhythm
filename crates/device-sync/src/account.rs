//! Rhythm accounts (PHASE8-PLAN §2.3, DECISIONS D85): what a device derives
//! from the password, and the values the account server keeps and checks.
//! The app and the server's tests share these so they compute alike.
//!
//! The password never leaves the device. The device derives
//! `M = Argon2id(password, salt, m = 64 MiB, t = 3, p = 1)` and from it two
//! values with HKDF-SHA256 (no salt, `M` as the input key, the label as
//! info): `auth` (label `rhythm/auth/v1`), the only one it sends, to log
//! in, and `unlock` (label `rhythm/unlock/v1`), which never leaves it and
//! opens the account key the server keeps wrapped. The server never runs
//! Argon2: it keeps a keyed MAC of `auth` and compares (PHASE8-PLAN §2.4).
//!
//! The account key (AK) is 32 random bytes the account's first device draws;
//! every device of the account holds the same one. The server knows it by its
//! commitment `SHA-256("rhythm/key-commit/v1" ‖ AK)`, which lets it check a
//! key a device supplies without keeping the key on disk.
//!
//! Binary values travel as lowercase hex. The types of secret values hide
//! them from debug output and clear them from memory when dropped.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest as _, Sha256};
use zeroize::{Zeroize, Zeroizing};

use crate::Error;

/// Bytes of a salt.
pub const SALT_BYTES: usize = 16;
/// Bytes of `auth`, `unlock`, the account key and its commitment.
pub const KEY_BYTES: usize = 32;
/// The shortest and longest wrapped account key, in bytes: an AEAD of the
/// 32-byte key with its nonce and tag fits, whatever the device's cipher.
pub const WRAPPED_KEY_BYTES: std::ops::RangeInclusive<usize> = 32..=256;
/// The longest secret ciphertext the server keeps, in bytes (a school login
/// or an API key, sealed with the account key).
pub const MAX_CIPHERTEXT_BYTES: usize = 2048;

const AUTH_INFO: &[u8] = b"rhythm/auth/v1";
const UNLOCK_INFO: &[u8] = b"rhythm/unlock/v1";
const KEY_COMMIT_DOMAIN: &[u8] = b"rhythm/key-commit/v1";

/// The key derivation's algorithm; Argon2id is the only one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KdfAlgorithm {
    Argon2id,
}

/// The parameters a password is derived with, as the wire carries them:
/// `{"alg":"argon2id","m":65536,"t":3,"p":1}` (memory in KiB, passes,
/// lanes). The server takes only [`Kdf::CURRENT`] when a password is set;
/// the field is there so a later version can raise the cost.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Kdf {
    pub alg: KdfAlgorithm,
    /// Memory, KiB.
    #[serde(rename = "m")]
    pub memory_kib: u32,
    /// Passes.
    #[serde(rename = "t")]
    pub iterations: u32,
    /// Lanes.
    #[serde(rename = "p")]
    pub parallelism: u32,
}

impl Kdf {
    /// Argon2id with 64 MiB, three passes and one lane.
    pub const CURRENT: Self = Self {
        alg: KdfAlgorithm::Argon2id,
        memory_kib: 64 * 1024,
        iterations: 3,
        parallelism: 1,
    };

    #[must_use]
    pub fn is_current(&self) -> bool {
        *self == Self::CURRENT
    }
}

/// Lowercase hex.
pub(crate) fn to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(char::from(HEX[usize::from(byte >> 4)]));
        text.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    text
}

/// Reads lowercase hex; anything else (uppercase, odd length) is refused,
/// so every value has one text.
fn from_hex(text: &str) -> Option<Vec<u8>> {
    let digit = |byte: u8| match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    };
    let bytes = text.as_bytes();
    let (pairs, rest) = bytes.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    pairs
        .iter()
        .map(|[high, low]| Some(digit(*high)? << 4 | digit(*low)?))
        .collect()
}

pub(crate) fn fixed<const N: usize>(text: &str) -> Option<[u8; N]> {
    let mut bytes = Zeroizing::new(from_hex(text)?);
    let array: [u8; N] = bytes.as_slice().try_into().ok()?;
    bytes.zeroize();
    Some(array)
}

/// A value of `N` bytes on the wire: hex, read strictly.
macro_rules! hex_value {
    ($name:ident, $bytes:expr, $what:literal) => {
        impl $name {
            #[must_use]
            pub fn from_bytes(bytes: [u8; $bytes]) -> Self {
                Self(bytes)
            }

            #[must_use]
            pub fn bytes(&self) -> &[u8; $bytes] {
                &self.0
            }

            /// Reads the wire's lowercase hex.
            ///
            /// # Errors
            ///
            /// [`Error::InvalidMessage`] for anything else.
            pub fn parse(text: &str) -> Result<Self, Error> {
                fixed::<$bytes>(text).map(Self).ok_or_else(|| {
                    Error::InvalidMessage(
                        concat!(
                            $what,
                            " is not ",
                            stringify!($bytes),
                            " bytes of lowercase hex"
                        )
                        .into(),
                    )
                })
            }

            #[must_use]
            pub fn to_hex(&self) -> String {
                to_hex(&self.0)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                // The hex of a key is the key: cleared once written.
                serializer.serialize_str(&Zeroizing::new(to_hex(&self.0)))
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = Zeroizing::new(String::deserialize(deserializer)?);
                Self::parse(&text).map_err(serde::de::Error::custom)
            }
        }
    };
}

/// A secret value: hidden from debug output, cleared when dropped,
/// compared in constant time.
macro_rules! secret_value {
    ($name:ident) => {
        impl fmt::Debug for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(concat!(stringify!($name), "(…)"))
            }
        }

        impl Drop for $name {
            fn drop(&mut self) {
                self.0.zeroize();
            }
        }

        impl PartialEq for $name {
            fn eq(&self, other: &Self) -> bool {
                same_bytes(&self.0, &other.0)
            }
        }

        impl Eq for $name {}
    };
}

// The push key (`push.rs`) is a value of the same kinds.
pub(crate) use {hex_value, secret_value};

/// Compares two values in time that does not depend on where they differ.
#[must_use]
pub fn same_bytes(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let difference = left
        .iter()
        .zip(right)
        .fold(0_u8, |difference, (left, right)| {
            difference | (left ^ right)
        });
    // black_box keeps the fold from being cut short.
    std::hint::black_box(difference) == 0
}

/// The salt of an account's password: 16 bytes the device draws when it
/// sets a password. Not a secret.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Salt([u8; SALT_BYTES]);
hex_value!(Salt, 16, "the salt");

impl fmt::Debug for Salt {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "Salt({})", to_hex(&self.0))
    }
}

/// `auth`: what a device sends to log in. The server keeps only a keyed MAC
/// of it; it is never written or logged.
#[derive(Clone)]
pub struct AuthKey([u8; KEY_BYTES]);
hex_value!(AuthKey, 32, "auth");
secret_value!(AuthKey);

/// `unlock`: opens the wrapped account key on the device. It never leaves
/// the device, so it has no wire form.
#[derive(Clone)]
pub struct UnlockKey([u8; KEY_BYTES]);
secret_value!(UnlockKey);

impl UnlockKey {
    #[must_use]
    pub fn bytes(&self) -> &[u8; KEY_BYTES] {
        &self.0
    }
}

/// The account key (AK). A device sends it only to `POST /v1/key`, over
/// HTTPS, for the account's core to hold in memory; the server checks it
/// against [`KeyCommit`] and never writes it.
#[derive(Clone)]
pub struct AccountKey([u8; KEY_BYTES]);
hex_value!(AccountKey, 32, "the account key");
secret_value!(AccountKey);

impl AccountKey {
    /// The key's commitment, which the server keeps.
    #[must_use]
    pub fn commit(&self) -> KeyCommit {
        let mut hasher = Sha256::new();
        hasher.update(KEY_COMMIT_DOMAIN);
        hasher.update(self.0);
        KeyCommit(hasher.finalize().into())
    }
}

/// `SHA-256("rhythm/key-commit/v1" ‖ AK)`: names the account key without
/// revealing it.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyCommit([u8; KEY_BYTES]);
hex_value!(KeyCommit, 32, "the key commitment");

impl fmt::Debug for KeyCommit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "KeyCommit({})", to_hex(&self.0))
    }
}

/// Bytes the server keeps without reading them, as lowercase hex: the
/// wrapped account key, a sealed secret.
macro_rules! opaque_value {
    ($name:ident, $range:expr, $what:literal) => {
        impl $name {
            /// # Errors
            ///
            /// [`Error::InvalidMessage`] for a length out of range.
            pub fn new(bytes: Vec<u8>) -> Result<Self, Error> {
                if ($range).contains(&bytes.len()) {
                    Ok(Self(bytes))
                } else {
                    Err(Error::InvalidMessage(format!(
                        concat!($what, " of {} bytes is out of range"),
                        bytes.len()
                    )))
                }
            }

            #[must_use]
            pub fn bytes(&self) -> &[u8] {
                &self.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(
                    formatter,
                    concat!(stringify!($name), "({} bytes)"),
                    self.0.len()
                )
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&to_hex(&self.0))
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = String::deserialize(deserializer)?;
                let bytes = from_hex(&text).ok_or_else(|| {
                    serde::de::Error::custom(concat!($what, " is not lowercase hex"))
                })?;
                Self::new(bytes).map_err(serde::de::Error::custom)
            }
        }
    };
}

/// The account key as the server keeps it: sealed by the device with
/// `unlock` (the device picks the cipher; the server never opens it).
#[derive(Clone, PartialEq, Eq)]
pub struct WrappedKey(Vec<u8>);
opaque_value!(WrappedKey, WRAPPED_KEY_BYTES, "a wrapped key");

/// A secret sealed by the device with the account key (a school login, an
/// API key). The server keeps it and only the account's core opens it.
#[derive(Clone, PartialEq, Eq)]
pub struct Ciphertext(Vec<u8>);
opaque_value!(Ciphertext, 1..=MAX_CIPHERTEXT_BYTES, "a ciphertext");

/// What a device derives from the password.
#[derive(Clone, Debug)]
pub struct Derived {
    pub auth: AuthKey,
    pub unlock: UnlockKey,
}

impl Derived {
    /// Splits `M` (the password's Argon2id output) into `auth` and
    /// `unlock`.
    ///
    /// # Errors
    ///
    /// Never in practice: HKDF-SHA256 always gives 32 bytes.
    pub fn from_master(master: &[u8; KEY_BYTES]) -> Result<Self, Error> {
        Ok(Self {
            auth: AuthKey(expand(master, AUTH_INFO)?),
            unlock: UnlockKey(expand(master, UNLOCK_INFO)?),
        })
    }
}

/// HKDF-SHA256 with no salt, `master` as the input key and `info`, 32 bytes.
fn expand(master: &[u8; KEY_BYTES], info: &[u8]) -> Result<[u8; KEY_BYTES], Error> {
    let failed = |_| Error::InvalidMessage("the key derivation failed".into());
    let key = ring::hkdf::Salt::new(ring::hkdf::HKDF_SHA256, &[]).extract(master);
    let info = [info];
    let okm = key.expand(&info, ring::hkdf::HKDF_SHA256).map_err(failed)?;
    let mut out = [0_u8; KEY_BYTES];
    okm.fill(&mut out).map_err(failed)?;
    Ok(out)
}

/// Derives `auth` and `unlock` from a password (its UTF-8 bytes as given:
/// the app normalizes what the person typed the same way every time).
/// Argon2id needs `kdf.memory_kib` of memory and takes about a second at
/// [`Kdf::CURRENT`] in an optimized build; the app runs it off the UI.
///
/// # Errors
///
/// [`Error::InvalidMessage`] for parameters Argon2 refuses.
pub fn derive(password: &[u8], salt: &Salt, kdf: &Kdf) -> Result<Derived, Error> {
    let refused = |_| Error::InvalidMessage("Argon2 refused the parameters".into());
    let params = argon2::Params::new(
        kdf.memory_kib,
        kdf.iterations,
        kdf.parallelism,
        Some(KEY_BYTES),
    )
    .map_err(refused)?;
    let argon2 = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut master = Zeroizing::new([0_u8; KEY_BYTES]);
    argon2
        .hash_password_into(password, &salt.0, master.as_mut())
        .map_err(refused)?;
    Derived::from_master(&master)
}

/// The shortest and longest account name.
pub const ACCOUNT_NAME_CHARS: std::ops::RangeInclusive<usize> = 3..=32;

/// An account name (아이디) as the server keeps it: `text` trimmed and in
/// ASCII lowercase, 3 to 32 of `a-z 0-9 . _ -`.
///
/// # Errors
///
/// [`Error::InvalidMessage`] otherwise. The message does not repeat the
/// name: errors reach logs.
pub fn account_name(text: &str) -> Result<String, Error> {
    let name = text.trim().to_ascii_lowercase();
    if !ACCOUNT_NAME_CHARS.contains(&name.len()) {
        return Err(Error::InvalidMessage(
            "an account name has 3 to 32 characters".into(),
        ));
    }
    if !name
        .bytes()
        .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-'))
    {
        return Err(Error::InvalidMessage(
            "an account name has only a-z, 0-9, '.', '_' and '-'".into(),
        ));
    }
    Ok(name)
}

/// The longest platform name.
pub const MAX_PLATFORM_CHARS: usize = 16;

/// A device's platform as a login names it (`linux`, `macos`, `windows`,
/// `android`): 1 to 16 of `a-z 0-9 _ -`.
///
/// # Errors
///
/// [`Error::InvalidMessage`] otherwise.
pub fn platform(text: &str) -> Result<String, Error> {
    if (1..=MAX_PLATFORM_CHARS).contains(&text.len())
        && text
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
    {
        Ok(text.to_owned())
    } else {
        Err(Error::InvalidMessage(
            "a platform is 1 to 16 of a-z, 0-9, '_' and '-'".into(),
        ))
    }
}

/// The longest secret name.
pub const MAX_SECRET_NAME_CHARS: usize = 128;

/// The name of a secret the server keeps for an account: `cybercampus`, or
/// `assistant:<origin>` for an API key. 1 to 128 printable ASCII
/// characters without spaces, starting with a lowercase letter.
///
/// # Errors
///
/// [`Error::InvalidMessage`] otherwise.
pub fn secret_name(text: &str) -> Result<String, Error> {
    let bytes = text.as_bytes();
    if (1..=MAX_SECRET_NAME_CHARS).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes.iter().all(|byte| byte.is_ascii_graphic())
    {
        Ok(text.to_owned())
    } else {
        Err(Error::InvalidMessage(
            "a secret name is 1 to 128 printable ASCII characters starting with a-z".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_read_only_their_one_hex_text() {
        let text = "000102030405060708090a0b0c0d0e0f";
        let salt = Salt::parse(text).unwrap();
        assert_eq!(salt.to_hex(), text);
        assert_eq!(serde_json::to_string(&salt).unwrap(), format!("\"{text}\""));
        assert_eq!(
            serde_json::from_str::<Salt>(&format!("\"{text}\"")).unwrap(),
            salt
        );
        for bad in [
            "",
            "00",
            &text[1..],
            &text.to_uppercase(),
            &format!("{text}00"),
            "000102030405060708090a0b0c0d0e0g",
            " 00102030405060708090a0b0c0d0e0f",
        ] {
            assert!(Salt::parse(bad).is_err(), "{bad}");
            assert!(serde_json::from_str::<Salt>(&format!("\"{bad}\"")).is_err());
        }
        assert!(AuthKey::parse(&"ab".repeat(32)).is_ok());
        assert!(AuthKey::parse(&"ab".repeat(31)).is_err());
        assert!(KeyCommit::parse(&"AB".repeat(32)).is_err());
    }

    #[test]
    fn secrets_stay_out_of_debug_output_and_errors() {
        let hex = "c3".repeat(32);
        let auth = AuthKey::parse(&hex).unwrap();
        let key = AccountKey::parse(&hex).unwrap();
        let derived = Derived::from_master(&[7; 32]).unwrap();
        for shown in [
            format!("{auth:?}"),
            format!("{key:?}"),
            format!("{derived:?}"),
            format!("{:?}", derived.unlock),
        ] {
            assert!(!shown.contains("c3c3"), "{shown}");
            assert!(shown.contains('…'), "{shown}");
        }
        assert!(!format!("{derived:?}").contains(&derived.auth.to_hex()));
        // A malformed key is refused without being repeated.
        let refused = serde_json::from_str::<AccountKey>("\"c3c3c3zz\"").unwrap_err();
        assert!(!refused.to_string().contains("c3c3"), "{refused}");
        let wrapped = WrappedKey::new(vec![9; 60]).unwrap();
        assert_eq!(format!("{wrapped:?}"), "WrappedKey(60 bytes)");
    }

    #[test]
    fn auth_and_unlock_are_apart_and_the_commitment_names_the_key() {
        let derived = Derived::from_master(&[1; 32]).unwrap();
        assert_ne!(derived.auth.bytes(), derived.unlock.bytes());
        assert_ne!(Derived::from_master(&[2; 32]).unwrap().auth, derived.auth);
        assert_eq!(Derived::from_master(&[1; 32]).unwrap().auth, derived.auth);
        let key = AccountKey::from_bytes([5; 32]);
        assert_eq!(key.commit(), AccountKey::from_bytes([5; 32]).commit());
        assert_ne!(key.commit(), AccountKey::from_bytes([6; 32]).commit());
        assert_ne!(key.commit().bytes(), key.bytes());
    }

    #[test]
    fn the_current_kdf_has_one_wire_form() {
        let text = r#"{"alg":"argon2id","m":65536,"t":3,"p":1}"#;
        assert_eq!(serde_json::to_string(&Kdf::CURRENT).unwrap(), text);
        assert!(serde_json::from_str::<Kdf>(text).unwrap().is_current());
        let weaker: Kdf =
            serde_json::from_str(r#"{"alg":"argon2id","m":1024,"t":1,"p":1}"#).unwrap();
        assert!(!weaker.is_current());
        for bad in [
            r#"{"alg":"argon2i","m":65536,"t":3,"p":1}"#,
            r#"{"alg":"argon2id","m":65536,"t":3}"#,
            r#"{"alg":"argon2id","m":65536,"t":3,"p":1,"x":0}"#,
        ] {
            assert!(serde_json::from_str::<Kdf>(bad).is_err(), "{bad}");
        }
        assert!(
            derive(
                b"x",
                &Salt::from_bytes([0; 16]),
                &Kdf {
                    memory_kib: 1,
                    ..Kdf::CURRENT
                }
            )
            .is_err()
        );
    }

    #[test]
    fn opaque_values_have_bounded_lengths() {
        assert!(WrappedKey::new(vec![0; 31]).is_err());
        assert!(WrappedKey::new(vec![0; 32]).is_ok());
        assert!(WrappedKey::new(vec![0; 257]).is_err());
        assert!(Ciphertext::new(Vec::new()).is_err());
        assert!(Ciphertext::new(vec![0; MAX_CIPHERTEXT_BYTES]).is_ok());
        assert!(Ciphertext::new(vec![0; MAX_CIPHERTEXT_BYTES + 1]).is_err());
        assert!(serde_json::from_str::<Ciphertext>("\"0\"").is_err());
        assert_eq!(
            serde_json::from_str::<Ciphertext>("\"00ff\"")
                .unwrap()
                .bytes(),
            [0, 255]
        );
    }

    #[test]
    fn names_platforms_and_secret_names_are_plain() {
        assert_eq!(account_name("  Minji.Kim_2 ").unwrap(), "minji.kim_2");
        assert_eq!(account_name("abc").unwrap(), "abc");
        assert_eq!(account_name(&"a".repeat(32)).unwrap(), "a".repeat(32));
        for bad in [
            "ab",
            &"a".repeat(33),
            "min ji",
            "민지김",
            "a/b",
            "a@b.c",
            "",
        ] {
            let error = account_name(bad).unwrap_err();
            if bad.len() > 2 {
                assert!(!error.to_string().contains(bad), "{error}");
            }
        }
        assert_eq!(platform("android").unwrap(), "android");
        for bad in ["", "Linux", "a b", &"a".repeat(17)] {
            assert!(platform(bad).is_err(), "{bad}");
        }
        assert!(secret_name("cybercampus").is_ok());
        assert!(secret_name("assistant:https://opencode.ai").is_ok());
        for bad in ["", "Cyber", "a b", "1abc", &"a".repeat(129), "a\u{e9}"] {
            assert!(secret_name(bad).is_err(), "{bad}");
        }
    }
}
