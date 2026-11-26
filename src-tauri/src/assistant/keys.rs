//! The AI 도우미's API keys (DECISIONS D8, D24): only in the OS credential
//! store, under the service `<identifier>.assistant`, one item per address
//! origin (its account). A key is never in SQLite, a backup, a file, a log,
//! an error or a command's answer, and only the transport's
//! `authorization` header carries it. Migration 033 and every restore delete
//! only the retired `.remote-ai` items, so these survive both: a key belongs
//! to the device, like the eClass login.
//!
//! macOS and Windows use their native stores through `keyring`; Linux uses
//! Secret Service (GNOME Keyring, KWallet; `credential_store_linux.rs`,
//! DECISIONS D78), which keeps a key across reboots, and moves a key earlier
//! builds kept in the kernel's keyutils store. Android keeps it in the app's
//! Keystore-protected store (`credential_store_android.rs`), which
//! uninstalling the app removes.
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Mutex;

/// The credential-store service of every key: this build's identifier plus
/// `.assistant`, never the `.remote-ai` service migration 033 empties.
pub(crate) const KEY_SERVICE: &str = "io.github.eflat4617.ohmyrhythm.assistant";
const MAX_KEY_BYTES: usize = 512;

pub(crate) const EMPTY_KEY: &str = "API 키를 입력해 주세요.";
const MALFORMED_KEY: &str = "API 키는 공백 없이 영문, 숫자와 기호로 512자 이내여야 합니다.";

/// An API key. `Debug` never shows it.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct ApiKey(String);

impl ApiKey {
    /// A key as typed, surrounding white space removed: visible ASCII only,
    /// so it is a valid header value as it is.
    pub(crate) fn parse(text: &str) -> Result<Self, &'static str> {
        let text = text.trim();
        if text.is_empty() {
            return Err(EMPTY_KEY);
        }
        if text.len() > MAX_KEY_BYTES || !text.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(MALFORMED_KEY);
        }
        Ok(Self(text.to_owned()))
    }

    /// The key itself, for the `authorization` header only.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ApiKey(<redacted>)")
    }
}

/// Why the credential store failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyError {
    /// This device has no credential store the app can use.
    Unavailable,
    /// The store refused to read, write or delete the item.
    Failed,
}

enum Backend {
    Native,
    #[cfg(test)]
    Memory(Mutex<BTreeMap<String, String>>),
    /// A server core's secrets ([`crate::secrets`]).
    #[cfg(any(test, feature = "headless"))]
    Held(crate::secrets::SharedSecrets),
}

/// What a server core's secrets answered, as the vault says it.
#[cfg(any(test, feature = "headless"))]
fn held<T>(
    secrets: &crate::secrets::SharedSecrets,
    result: Result<T, String>,
) -> Result<T, KeyError> {
    result.map_err(|_| {
        if secrets.availability().is_err() {
            KeyError::Unavailable
        } else {
            KeyError::Failed
        }
    })
}

/// The keys of this device, with what is known about which origins have one
/// (so the settings screen does not query the store on every read).
pub(crate) struct KeyVault {
    backend: Backend,
    saved: Mutex<BTreeMap<String, bool>>,
}

impl KeyVault {
    pub(crate) fn native() -> Self {
        Self {
            backend: Backend::Native,
            saved: Mutex::new(BTreeMap::new()),
        }
    }

    /// A vault in memory: tests never touch the real credential store.
    #[cfg(test)]
    pub(crate) fn memory() -> Self {
        Self {
            backend: Backend::Memory(Mutex::new(BTreeMap::new())),
            saved: Mutex::new(BTreeMap::new()),
        }
    }

    /// A vault over a server core's secrets ([`crate::secrets`]).
    #[cfg(any(test, feature = "headless"))]
    pub(crate) fn held(secrets: crate::secrets::SharedSecrets) -> Self {
        Self {
            backend: Backend::Held(secrets),
            saved: Mutex::new(BTreeMap::new()),
        }
    }

    /// Whether a key can be saved on this device at all.
    pub(crate) fn available(&self) -> bool {
        match &self.backend {
            Backend::Native => native::available(),
            #[cfg(test)]
            Backend::Memory(_) => true,
            #[cfg(any(test, feature = "headless"))]
            Backend::Held(secrets) => secrets.availability().is_ok(),
        }
    }

    /// Why no key can be saved now, when the store says why: Linux's Secret
    /// Service is missing or locked (DECISIONS D78). None elsewhere, where
    /// the caller's own sentence stands.
    pub(crate) fn closed_reason(&self) -> Option<&'static str> {
        match &self.backend {
            #[cfg(target_os = "linux")]
            Backend::Native => crate::credential_store_linux::availability()
                .err()
                .map(crate::credential_store_linux::Closed::reason),
            #[cfg(not(target_os = "linux"))]
            Backend::Native => None,
            #[cfg(test)]
            Backend::Memory(_) => None,
            #[cfg(any(test, feature = "headless"))]
            Backend::Held(secrets) => secrets.availability().err(),
        }
    }

    fn remember(&self, origin: &str, saved: bool) {
        if let Ok(mut known) = self.saved.lock() {
            known.insert(origin.to_owned(), saved);
        }
    }

    /// The key of `origin`, if one is saved.
    pub(crate) fn load(&self, origin: &str) -> Result<Option<ApiKey>, KeyError> {
        let stored = match &self.backend {
            Backend::Native => native::get(origin)?,
            #[cfg(test)]
            Backend::Memory(keys) => keys
                .lock()
                .map_err(|_| KeyError::Failed)?
                .get(origin)
                .cloned(),
            #[cfg(any(test, feature = "headless"))]
            Backend::Held(secrets) => held(
                secrets,
                secrets.get(crate::secrets::SecretKind::ApiKey, origin),
            )?,
        };
        let key = stored.and_then(|text| ApiKey::parse(&text).ok());
        self.remember(origin, key.is_some());
        Ok(key)
    }

    /// Whether `origin` has a key, without reading it again once known.
    pub(crate) fn saved(&self, origin: &str) -> Result<bool, KeyError> {
        if let Some(known) = self
            .saved
            .lock()
            .ok()
            .and_then(|known| known.get(origin).copied())
        {
            return Ok(known);
        }
        Ok(self.load(origin)?.is_some())
    }

    pub(crate) fn save(&self, origin: &str, key: &ApiKey) -> Result<(), KeyError> {
        match &self.backend {
            Backend::Native => native::set(origin, key.expose())?,
            #[cfg(test)]
            Backend::Memory(keys) => {
                keys.lock()
                    .map_err(|_| KeyError::Failed)?
                    .insert(origin.to_owned(), key.expose().to_owned());
            }
            #[cfg(any(test, feature = "headless"))]
            Backend::Held(secrets) => held(
                secrets,
                secrets.set(crate::secrets::SecretKind::ApiKey, origin, key.expose()),
            )?,
        }
        self.remember(origin, true);
        Ok(())
    }

    /// Deletes the key of `origin`; nothing saved is not an error.
    pub(crate) fn delete(&self, origin: &str) -> Result<(), KeyError> {
        match &self.backend {
            Backend::Native => native::delete(origin)?,
            #[cfg(test)]
            Backend::Memory(keys) => {
                keys.lock().map_err(|_| KeyError::Failed)?.remove(origin);
            }
            #[cfg(any(test, feature = "headless"))]
            Backend::Held(secrets) => held(
                secrets,
                secrets.delete(crate::secrets::SecretKind::ApiKey, origin),
            )?,
        }
        self.remember(origin, false);
        Ok(())
    }

    /// The origins that have a key, for tests (never the keys).
    #[cfg(test)]
    pub(crate) fn origins(&self) -> Vec<String> {
        match &self.backend {
            Backend::Native | Backend::Held(_) => Vec::new(),
            Backend::Memory(keys) => keys.lock().unwrap().keys().cloned().collect(),
        }
    }
}

#[cfg(any(target_os = "macos", windows))]
mod native {
    use super::{KeyError, KEY_SERVICE};

    pub(super) fn available() -> bool {
        true
    }

    fn entry(origin: &str) -> Result<keyring::Entry, KeyError> {
        keyring::Entry::new(KEY_SERVICE, origin).map_err(|_| KeyError::Unavailable)
    }

    pub(super) fn get(origin: &str) -> Result<Option<String>, KeyError> {
        match entry(origin)?.get_password() {
            Ok(value) if !value.is_empty() => Ok(Some(value)),
            Ok(_) | Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(KeyError::Failed),
        }
    }

    pub(super) fn set(origin: &str, key: &str) -> Result<(), KeyError> {
        entry(origin)?
            .set_password(key)
            .map_err(|_| KeyError::Failed)
    }

    pub(super) fn delete(origin: &str) -> Result<(), KeyError> {
        match entry(origin)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(KeyError::Failed),
        }
    }
}

/// Linux: Secret Service (`credential_store_linux.rs`, DECISIONS D78),
/// shared with the sync token and the eClass login. A key an earlier build
/// kept in the kernel's keyutils store moves there the first time it is read.
#[cfg(target_os = "linux")]
mod native {
    use crate::credential_store_linux::{self as store, Earlier, Failure};

    use super::{KeyError, KEY_SERVICE};

    fn error(failure: Failure) -> KeyError {
        match failure {
            Failure::Closed(_) => KeyError::Unavailable,
            Failure::Failed => KeyError::Failed,
        }
    }

    pub(super) fn available() -> bool {
        store::availability().is_ok()
    }

    pub(super) fn get(origin: &str) -> Result<Option<String>, KeyError> {
        store::get(KEY_SERVICE, origin, Earlier::Keyutils).map_err(error)
    }

    pub(super) fn set(origin: &str, key: &str) -> Result<(), KeyError> {
        store::set(KEY_SERVICE, origin, key, Earlier::Keyutils).map_err(error)
    }

    pub(super) fn delete(origin: &str) -> Result<(), KeyError> {
        store::delete(KEY_SERVICE, origin, Earlier::Keyutils).map_err(error)
    }
}

/// Android: the app's Keystore-protected store, shared with the sync token
/// and the eClass login.
#[cfg(target_os = "android")]
mod native {
    use crate::credential_store_android::{self as store, Failure};

    use super::{KeyError, KEY_SERVICE};

    fn error(failure: Failure) -> KeyError {
        match failure {
            Failure::Unavailable => KeyError::Unavailable,
            Failure::Failed => KeyError::Failed,
        }
    }

    pub(super) fn available() -> bool {
        store::available()
    }

    pub(super) fn get(origin: &str) -> Result<Option<String>, KeyError> {
        store::get(KEY_SERVICE, origin).map_err(error)
    }

    pub(super) fn set(origin: &str, key: &str) -> Result<(), KeyError> {
        store::set(KEY_SERVICE, origin, key).map_err(error)
    }

    pub(super) fn delete(origin: &str) -> Result<(), KeyError> {
        store::delete(KEY_SERVICE, origin).map_err(error)
    }
}

#[cfg(not(any(
    target_os = "macos",
    windows,
    target_os = "linux",
    target_os = "android"
)))]
mod native {
    use super::{KeyError, KEY_SERVICE};

    pub(super) fn available() -> bool {
        let _ = KEY_SERVICE;
        false
    }

    pub(super) fn get(_origin: &str) -> Result<Option<String>, KeyError> {
        Ok(None)
    }

    pub(super) fn set(_origin: &str, _key: &str) -> Result<(), KeyError> {
        Err(KeyError::Unavailable)
    }

    pub(super) fn delete(_origin: &str) -> Result<(), KeyError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_is_visible_ascii_and_never_printed() {
        let key = ApiKey::parse("  sk-test-synthetic-0123456789  ").unwrap();
        assert_eq!(key.expose(), "sk-test-synthetic-0123456789");
        assert_eq!(format!("{key:?}"), "ApiKey(<redacted>)");
        assert_eq!(ApiKey::parse(""), Err(EMPTY_KEY));
        assert_eq!(ApiKey::parse(" \t"), Err(EMPTY_KEY));
        for bad in ["sk test", "sk-\u{d55c}", "sk-\n1", &"k".repeat(513)] {
            assert_eq!(ApiKey::parse(bad), Err(MALFORMED_KEY), "{bad:?}");
        }
        assert!(ApiKey::parse(&"k".repeat(512)).is_ok());
    }

    #[test]
    fn the_service_is_this_builds_own_and_not_the_retired_one() {
        let identifier =
            serde_json::from_str::<serde_json::Value>(include_str!("../../tauri.conf.json"))
                .unwrap()["identifier"]
                .as_str()
                .unwrap()
                .to_owned();
        assert_eq!(KEY_SERVICE, format!("{identifier}.assistant"));
        assert!(!KEY_SERVICE.ends_with(".remote-ai"));
    }

    #[test]
    fn keys_are_kept_per_origin() {
        let vault = KeyVault::memory();
        let key = ApiKey::parse("sk-test-a").unwrap();
        assert!(!vault.saved("https://a.example").unwrap());
        vault.save("https://a.example", &key).unwrap();
        assert!(vault.saved("https://a.example").unwrap());
        assert!(!vault.saved("https://b.example").unwrap());
        assert_eq!(vault.load("https://a.example").unwrap(), Some(key));
        assert_eq!(vault.load("https://b.example").unwrap(), None);
        vault.delete("https://a.example").unwrap();
        vault.delete("https://a.example").unwrap();
        assert!(!vault.saved("https://a.example").unwrap());
        assert!(vault.origins().is_empty());
    }
}
