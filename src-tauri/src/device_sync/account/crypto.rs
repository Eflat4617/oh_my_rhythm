//! How a device locks the account key it hands the server (PHASE8-PLAN
//! §2.3, DECISIONS D85), and the cipher secrets share (`secret.rs`). The
//! server keeps the wrapped key without opening it; only devices that know
//! the password open it.
//!
//! AES-256-GCM with a random 96-bit nonce, written as
//! `nonce ‖ ciphertext ‖ tag`. **The wrapped key**: the key is `unlock` (32
//! bytes from the password, `rhythm_device_sync::account::derive`), the
//! plaintext the account key, the associated data
//! `rhythm/wrapped-key/v1\0<account name>`; 60 bytes. `tests` pins the form
//! with a fixed nonce.
use rhythm_device_sync::account::{AccountKey, Salt, UnlockKey, WrappedKey, KEY_BYTES, SALT_BYTES};
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use zeroize::Zeroizing;

const WRAP_DOMAIN: &str = "rhythm/wrapped-key/v1";
/// The bytes of a GCM tag.
pub(super) const TAG_BYTES: usize = 16;

/// Why locking or opening failed: no random bits, a ciphertext that does not
/// open (another key, account, name or version, or damaged), or a secret
/// over `secret::MAX_SECRET_BYTES`. It says nothing more, so it can be
/// logged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CryptoError;

pub(super) fn random<const N: usize>() -> Result<[u8; N], CryptoError> {
    let mut bytes = [0_u8; N];
    getrandom::fill(&mut bytes).map_err(|_| CryptoError)?;
    Ok(bytes)
}

/// A new password's salt.
pub(crate) fn new_salt() -> Result<Salt, CryptoError> {
    random::<SALT_BYTES>().map(Salt::from_bytes)
}

/// A new account key: the account's first device draws it, and a device
/// that redeems an invitation without the key draws another.
pub(crate) fn new_key() -> Result<AccountKey, CryptoError> {
    let mut bytes = Zeroizing::new(random::<KEY_BYTES>()?);
    let key = AccountKey::from_bytes(*bytes);
    zeroize::Zeroize::zeroize(&mut *bytes);
    Ok(key)
}

fn cipher(key: &[u8; KEY_BYTES]) -> Result<LessSafeKey, CryptoError> {
    UnboundKey::new(&AES_256_GCM, key)
        .map(LessSafeKey::new)
        .map_err(|_| CryptoError)
}

/// `nonce ‖ AES-256-GCM(key, plaintext, aad) ‖ tag`.
pub(super) fn seal_with(
    key: &[u8; KEY_BYTES],
    nonce: [u8; NONCE_LEN],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let mut sealed = Vec::with_capacity(NONCE_LEN + plaintext.len() + TAG_BYTES);
    sealed.extend_from_slice(&nonce);
    let mut body = Zeroizing::new(plaintext.to_vec());
    let tag = cipher(key)?
        .seal_in_place_separate_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(aad),
            &mut body,
        )
        .map_err(|_| CryptoError)?;
    sealed.extend_from_slice(&body);
    sealed.extend_from_slice(tag.as_ref());
    Ok(sealed)
}

/// Opens what [`seal_with`] made.
pub(super) fn open_with(
    key: &[u8; KEY_BYTES],
    aad: &[u8],
    sealed: &[u8],
) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
    if sealed.len() < NONCE_LEN + TAG_BYTES {
        return Err(CryptoError);
    }
    let (nonce, body) = sealed.split_at(NONCE_LEN);
    let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| CryptoError)?;
    let mut body = Zeroizing::new(body.to_vec());
    let length = cipher(key)?
        .open_in_place(nonce, Aad::from(aad), &mut body)
        .map_err(|_| CryptoError)?
        .len();
    body.truncate(length);
    Ok(body)
}

fn wrap_aad(name: &str) -> Vec<u8> {
    format!("{WRAP_DOMAIN}\0{name}").into_bytes()
}

fn wrap_with(
    unlock: &UnlockKey,
    name: &str,
    key: &AccountKey,
    nonce: [u8; NONCE_LEN],
) -> Result<WrappedKey, CryptoError> {
    let sealed = seal_with(unlock.bytes(), nonce, &wrap_aad(name), key.bytes())?;
    WrappedKey::new(sealed).map_err(|_| CryptoError)
}

/// The account key wrapped under `unlock` for the account `name`
/// (canonical), as the server keeps it.
pub(crate) fn wrap(
    unlock: &UnlockKey,
    name: &str,
    key: &AccountKey,
) -> Result<WrappedKey, CryptoError> {
    wrap_with(unlock, name, key, random()?)
}

/// Opens the wrapped key the server gave with a login.
pub(crate) fn unwrap(
    unlock: &UnlockKey,
    name: &str,
    wrapped: &WrappedKey,
) -> Result<AccountKey, CryptoError> {
    let opened = open_with(unlock.bytes(), &wrap_aad(name), wrapped.bytes())?;
    let bytes: [u8; KEY_BYTES] = opened.as_slice().try_into().map_err(|_| CryptoError)?;
    let key = AccountKey::from_bytes(bytes);
    let mut bytes = bytes;
    zeroize::Zeroize::zeroize(&mut bytes);
    Ok(key)
}

#[cfg(test)]
mod tests {
    use rhythm_device_sync::account::Derived;

    use super::*;

    fn unlock(seed: u8) -> UnlockKey {
        Derived::from_master(&[seed; 32]).unwrap().unlock
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn the_wrapped_key_opens_only_with_its_unlock_and_name() {
        let key = new_key().unwrap();
        let wrapped = wrap(&unlock(1), "minji", &key).unwrap();
        assert_eq!(wrapped.bytes().len(), 60);
        assert!(!hex(wrapped.bytes()).contains(&hex(key.bytes())));
        assert_eq!(unwrap(&unlock(1), "minji", &wrapped).unwrap(), key);
        assert_eq!(unwrap(&unlock(2), "minji", &wrapped), Err(CryptoError));
        assert_eq!(unwrap(&unlock(1), "minjun", &wrapped), Err(CryptoError));
        let mut damaged = wrapped.bytes().to_vec();
        damaged[20] ^= 1;
        let damaged = WrappedKey::new(damaged).unwrap();
        assert_eq!(unwrap(&unlock(1), "minji", &damaged), Err(CryptoError));
        // Two wraps of one key differ (a fresh nonce each time).
        assert_ne!(wrap(&unlock(1), "minji", &key).unwrap(), wrapped);
    }

    #[test]
    fn the_form_is_pinned() {
        // Computed apart with Python's `cryptography` (AESGCM, HKDF) from
        // the same inputs; a change here changes what other devices open.
        let wrapped = wrap_with(
            &unlock(1),
            "minji",
            &AccountKey::from_bytes([0x5a; 32]),
            [0x0b; NONCE_LEN],
        )
        .unwrap();
        assert_eq!(hex(wrapped.bytes()), WRAPPED_GOLDEN);
    }

    const WRAPPED_GOLDEN: &str = "0b0b0b0b0b0b0b0b0b0b0b0b1e96429e47951a47f3157e248f8f9e9c36097e402e52cddd6765e282268939b63b21ab6c81ff19c43be0ac7df80a57bd";
}
