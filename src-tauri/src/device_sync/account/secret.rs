//! A secret sealed under the account key (PHASE8-PLAN §2.3, DECISIONS D85):
//! what a device hands the server for the account's core (the school login;
//! the AI 도우미's key there is the operator's shared one, U43), which alone
//! opens it with the key a device supplied. The server
//! keeps the ciphertext without opening it.
//!
//! The cipher is the wrapped key's (`crypto.rs`, AES-256-GCM, `nonce ‖
//! ciphertext ‖ tag`). The key is HKDF-SHA256 (no salt, the account key as
//! the input key, `rhythm/secret/v1\0<secret name>` as info); the
//! associated data is
//! `rhythm/secret/v1\0<account id>\0<secret name>\0<key version>` (the
//! version in decimal), so a ciphertext opens only as the secret, of the
//! account and the key generation, it was sealed as. At most
//! [`MAX_SECRET_BYTES`] of plaintext fit the server's limit. `tests` pins
//! the form with a fixed nonce.
#![cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "a device seals the school login (B35), the account's core opens it (K3): a build without one of them has the other unused"
    )
)]

use rhythm_device_sync::account::{AccountKey, Ciphertext, KEY_BYTES, MAX_CIPHERTEXT_BYTES};
use ring::aead::NONCE_LEN;
use zeroize::Zeroizing;

use super::crypto::{open_with, random, seal_with, CryptoError, TAG_BYTES};

const SECRET_DOMAIN: &str = "rhythm/secret/v1";

/// The longest secret a device can seal: what fits the server's
/// ciphertext limit with the nonce and the tag.
pub(crate) const MAX_SECRET_BYTES: usize = MAX_CIPHERTEXT_BYTES - NONCE_LEN - TAG_BYTES;

/// The key a secret named `name` is sealed under.
fn secret_key(key: &AccountKey, name: &str) -> Result<Zeroizing<[u8; KEY_BYTES]>, CryptoError> {
    let info = format!("{SECRET_DOMAIN}\0{name}");
    let info = [info.as_bytes()];
    let prk = ring::hkdf::Salt::new(ring::hkdf::HKDF_SHA256, &[]).extract(key.bytes());
    let okm = prk
        .expand(&info, ring::hkdf::HKDF_SHA256)
        .map_err(|_| CryptoError)?;
    let mut out = Zeroizing::new([0_u8; KEY_BYTES]);
    okm.fill(out.as_mut()).map_err(|_| CryptoError)?;
    Ok(out)
}

fn secret_aad(account: &str, key_version: u32, name: &str) -> Vec<u8> {
    format!("{SECRET_DOMAIN}\0{account}\0{name}\0{key_version}").into_bytes()
}

fn seal_with_nonce(
    key: &AccountKey,
    account: &str,
    key_version: u32,
    name: &str,
    plaintext: &[u8],
    nonce: [u8; NONCE_LEN],
) -> Result<Ciphertext, CryptoError> {
    if plaintext.len() > MAX_SECRET_BYTES {
        return Err(CryptoError);
    }
    let secret = secret_key(key, name)?;
    let sealed = seal_with(
        &secret,
        nonce,
        &secret_aad(account, key_version, name),
        plaintext,
    )?;
    Ciphertext::new(sealed).map_err(|_| CryptoError)
}

/// The secret `name` (`cybercampus`, `assistant:<origin>`) sealed under the
/// account key for the account `account` (its id) at `key_version`.
pub(crate) fn seal(
    key: &AccountKey,
    account: &str,
    key_version: u32,
    name: &str,
    plaintext: &[u8],
) -> Result<Ciphertext, CryptoError> {
    seal_with_nonce(key, account, key_version, name, plaintext, random()?)
}

/// Opens a secret [`seal`] made: the account's core on the server, with the
/// key a device supplied and the version the server kept with it.
pub(crate) fn open(
    key: &AccountKey,
    account: &str,
    key_version: u32,
    name: &str,
    ciphertext: &Ciphertext,
) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
    let secret = secret_key(key, name)?;
    open_with(
        &secret,
        &secret_aad(account, key_version, name),
        ciphertext.bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCOUNT: &str = "0190b2a4-0000-7000-8000-000000000001";

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn a_secret_opens_only_as_what_it_was_sealed_as() {
        let key = AccountKey::from_bytes([7; 32]);
        let sealed = seal(&key, ACCOUNT, 1, "cybercampus", "학번:비밀".as_bytes()).unwrap();
        assert_eq!(
            open(&key, ACCOUNT, 1, "cybercampus", &sealed)
                .unwrap()
                .as_slice(),
            "학번:비밀".as_bytes()
        );
        for (key, account, version, name) in [
            (AccountKey::from_bytes([8; 32]), ACCOUNT, 1, "cybercampus"),
            (
                key.clone(),
                "0190b2a4-0000-7000-8000-000000000002",
                1,
                "cybercampus",
            ),
            (key.clone(), ACCOUNT, 2, "cybercampus"),
            (key.clone(), ACCOUNT, 1, "assistant:https://opencode.ai"),
        ] {
            assert_eq!(
                open(&key, account, version, name, &sealed),
                Err(CryptoError),
                "{account} {version} {name}"
            );
        }
        assert!(seal(&key, ACCOUNT, 1, "x", &vec![0; MAX_SECRET_BYTES]).is_ok());
        assert_eq!(
            seal(&key, ACCOUNT, 1, "x", &vec![0; MAX_SECRET_BYTES + 1]),
            Err(CryptoError)
        );
    }

    #[test]
    fn the_form_is_pinned() {
        // Computed apart with Python's `cryptography` (AESGCM, HKDF) from
        // the same inputs; a change here changes what the account's core
        // opens.
        let sealed = seal_with_nonce(
            &AccountKey::from_bytes([0x5a; 32]),
            ACCOUNT,
            3,
            "cybercampus",
            b"20231234\nsecret",
            [0x0c; NONCE_LEN],
        )
        .unwrap();
        assert_eq!(hex(sealed.bytes()), SECRET_GOLDEN);
    }

    const SECRET_GOLDEN: &str =
        "0c0c0c0c0c0c0c0c0c0c0c0c16eedb9885bb6d9b0da3eee15e3d31060363903072b1194e7b1c6a74ba8848";
}
