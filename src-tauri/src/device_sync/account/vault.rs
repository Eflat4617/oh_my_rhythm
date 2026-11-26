//! The login this device keeps for an account server (PHASE8-PLAN §2.3):
//! only in the OS credential store, under the service
//! `<identifier>.account-key` with the server's origin as the account, one
//! item holding the account key and the account it opens. Never in SQLite, a
//! backup, a file, a log, an error or a command's answer (I10); 이 기기 연결
//! 끊기 (로그아웃) deletes it with the token. A restore leaves the credential
//! store alone, so a restored profile keeps its pairing and its login.
//!
//! The stores are the token's (`token.rs`): macOS and Windows through
//! `keyring`, Linux's Secret Service (DECISIONS D78; no earlier build kept a
//! login, so nothing moves from keyutils), Android's Keystore-protected
//! store. Tests keep it in memory ([`AccountVault::memory`]); a server's
//! core has none ([`AccountVault::none`]): it never logs in, and gets the key
//! from its supervisor.
#[cfg(test)]
use std::collections::BTreeMap;
#[cfg(test)]
use std::sync::Mutex;

use rhythm_device_sync::account::AccountKey;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// The credential-store service of the login: this build's identifier plus
/// `.account-key`.
pub(crate) const ACCOUNT_SERVICE: &str = "io.github.eflat4617.ohmyrhythm.account-key";

/// The item's form; a later form gets another number.
const FORM: u32 = 1;

/// The login of one server origin. `Debug` never shows the key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Login {
    /// The account key (AK): the same on every device of the account.
    pub(crate) key: AccountKey,
    /// The account's id (a UUID), which secrets are sealed for.
    pub(crate) account: String,
    /// The account's name (아이디) in its canonical form.
    pub(crate) name: String,
    /// The key's generation, which secrets are sealed under.
    pub(crate) key_version: u32,
    /// This device sends the key when the server's core needs it; off after
    /// 서버에서 열쇠 지우기 until 열쇠 보내기.
    pub(crate) supply: bool,
}

/// The item as the store keeps it: JSON, the key as lowercase hex.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    form: u32,
    account: String,
    name: String,
    key_version: u32,
    supply: bool,
    key: AccountKey,
}

impl Login {
    /// The item's text. It holds the key: the caller drops it cleared.
    fn to_text(&self) -> Result<Zeroizing<String>, LoginError> {
        serde_json::to_string(&Stored {
            form: FORM,
            account: self.account.clone(),
            name: self.name.clone(),
            key_version: self.key_version,
            supply: self.supply,
            key: self.key.clone(),
        })
        .map(Zeroizing::new)
        .map_err(|_| LoginError::Failed)
    }

    /// An item's text; none when it is not this form (written by a later
    /// build, or damaged): the device then logs in again.
    fn parse(text: &str) -> Option<Self> {
        let stored: Stored = serde_json::from_str(text).ok()?;
        (stored.form == FORM).then_some(Self {
            key: stored.key,
            account: stored.account,
            name: stored.name,
            key_version: stored.key_version,
            supply: stored.supply,
        })
    }
}

/// Why the credential store failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoginError {
    /// This device has no credential store the app can use.
    Unavailable,
    /// The store refused to read, write or delete the item.
    Failed,
}

enum Backend {
    Native,
    #[cfg(test)]
    Memory(Mutex<BTreeMap<String, String>>),
    /// A server's core: no login is kept here.
    #[cfg(any(test, feature = "headless"))]
    None,
}

/// The logins of this device, one per server origin.
pub(crate) struct AccountVault {
    backend: Backend,
}

impl AccountVault {
    pub(crate) fn native() -> Self {
        Self {
            backend: Backend::Native,
        }
    }

    /// A vault in memory: tests never touch the real credential store.
    #[cfg(test)]
    pub(crate) fn memory() -> Self {
        Self {
            backend: Backend::Memory(Mutex::new(BTreeMap::new())),
        }
    }

    /// No vault: a server's core, which never logs in.
    #[cfg(any(test, feature = "headless"))]
    pub(crate) fn none() -> Self {
        Self {
            backend: Backend::None,
        }
    }

    /// Whether a login can be kept on this device at all.
    pub(crate) fn available(&self) -> bool {
        match &self.backend {
            Backend::Native => native::available(),
            #[cfg(test)]
            Backend::Memory(_) => true,
            #[cfg(any(test, feature = "headless"))]
            Backend::None => false,
        }
    }

    /// The login for `origin`, if one is kept.
    pub(crate) fn load(&self, origin: &str) -> Result<Option<Login>, LoginError> {
        let stored: Option<Zeroizing<String>> = match &self.backend {
            Backend::Native => native::get(origin)?.map(Zeroizing::new),
            #[cfg(test)]
            Backend::Memory(logins) => logins
                .lock()
                .map_err(|_| LoginError::Failed)?
                .get(origin)
                .cloned()
                .map(Zeroizing::new),
            #[cfg(any(test, feature = "headless"))]
            Backend::None => None,
        };
        Ok(stored.and_then(|text| Login::parse(&text)))
    }

    pub(crate) fn save(&self, origin: &str, login: &Login) -> Result<(), LoginError> {
        let text = login.to_text()?;
        match &self.backend {
            Backend::Native => native::set(origin, &text),
            #[cfg(test)]
            Backend::Memory(logins) => {
                logins
                    .lock()
                    .map_err(|_| LoginError::Failed)?
                    .insert(origin.to_owned(), text.to_string());
                Ok(())
            }
            #[cfg(any(test, feature = "headless"))]
            Backend::None => Err(LoginError::Unavailable),
        }
    }

    /// Deletes the login of `origin`; nothing kept is not an error.
    pub(crate) fn delete(&self, origin: &str) -> Result<(), LoginError> {
        match &self.backend {
            Backend::Native => native::delete(origin),
            #[cfg(test)]
            Backend::Memory(logins) => {
                logins
                    .lock()
                    .map_err(|_| LoginError::Failed)?
                    .remove(origin);
                Ok(())
            }
            #[cfg(any(test, feature = "headless"))]
            Backend::None => Ok(()),
        }
    }

    /// The origins that have a login and the items' texts, for tests.
    #[cfg(test)]
    pub(crate) fn stored(&self) -> Vec<(String, String)> {
        match &self.backend {
            Backend::Native | Backend::None => Vec::new(),
            Backend::Memory(logins) => logins
                .lock()
                .unwrap()
                .iter()
                .map(|(origin, text)| (origin.clone(), text.clone()))
                .collect(),
        }
    }
}

#[cfg(any(target_os = "macos", windows))]
mod native {
    use super::{LoginError, ACCOUNT_SERVICE};

    pub(super) fn available() -> bool {
        true
    }

    fn entry(origin: &str) -> Result<keyring::Entry, LoginError> {
        keyring::Entry::new(ACCOUNT_SERVICE, origin).map_err(|_| LoginError::Unavailable)
    }

    pub(super) fn get(origin: &str) -> Result<Option<String>, LoginError> {
        match entry(origin)?.get_password() {
            Ok(value) if !value.is_empty() => Ok(Some(value)),
            Ok(_) | Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(LoginError::Failed),
        }
    }

    pub(super) fn set(origin: &str, text: &str) -> Result<(), LoginError> {
        entry(origin)?
            .set_password(text)
            .map_err(|_| LoginError::Failed)
    }

    pub(super) fn delete(origin: &str) -> Result<(), LoginError> {
        match entry(origin)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(LoginError::Failed),
        }
    }
}

/// Linux: Secret Service (`credential_store_linux.rs`, DECISIONS D78). No
/// earlier build kept a login, so nothing moves from keyutils.
#[cfg(target_os = "linux")]
mod native {
    use crate::credential_store_linux::{self as store, Earlier, Failure};

    use super::{LoginError, ACCOUNT_SERVICE};

    fn error(failure: Failure) -> LoginError {
        match failure {
            Failure::Closed(_) => LoginError::Unavailable,
            Failure::Failed => LoginError::Failed,
        }
    }

    pub(super) fn available() -> bool {
        store::availability().is_ok()
    }

    pub(super) fn get(origin: &str) -> Result<Option<String>, LoginError> {
        store::get(ACCOUNT_SERVICE, origin, Earlier::Nowhere).map_err(error)
    }

    pub(super) fn set(origin: &str, text: &str) -> Result<(), LoginError> {
        store::set(ACCOUNT_SERVICE, origin, text, Earlier::Nowhere).map_err(error)
    }

    pub(super) fn delete(origin: &str) -> Result<(), LoginError> {
        store::delete(ACCOUNT_SERVICE, origin, Earlier::Nowhere).map_err(error)
    }
}

/// Android: the app's Keystore-protected store, shared with the token, the
/// AI 도우미's keys and the eClass login.
#[cfg(target_os = "android")]
mod native {
    use crate::credential_store_android::{self as store, Failure};

    use super::{LoginError, ACCOUNT_SERVICE};

    fn error(failure: Failure) -> LoginError {
        match failure {
            Failure::Unavailable => LoginError::Unavailable,
            Failure::Failed => LoginError::Failed,
        }
    }

    pub(super) fn available() -> bool {
        store::available()
    }

    pub(super) fn get(origin: &str) -> Result<Option<String>, LoginError> {
        store::get(ACCOUNT_SERVICE, origin).map_err(error)
    }

    pub(super) fn set(origin: &str, text: &str) -> Result<(), LoginError> {
        store::set(ACCOUNT_SERVICE, origin, text).map_err(error)
    }

    pub(super) fn delete(origin: &str) -> Result<(), LoginError> {
        store::delete(ACCOUNT_SERVICE, origin).map_err(error)
    }
}

#[cfg(not(any(
    target_os = "macos",
    windows,
    target_os = "linux",
    target_os = "android"
)))]
mod native {
    use super::{LoginError, ACCOUNT_SERVICE};

    pub(super) fn available() -> bool {
        let _ = ACCOUNT_SERVICE;
        false
    }

    pub(super) fn get(_origin: &str) -> Result<Option<String>, LoginError> {
        Ok(None)
    }

    pub(super) fn set(_origin: &str, _text: &str) -> Result<(), LoginError> {
        Err(LoginError::Unavailable)
    }

    pub(super) fn delete(_origin: &str) -> Result<(), LoginError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn login() -> Login {
        Login {
            key: AccountKey::from_bytes([0xc3; 32]),
            account: "0190b2a4-0000-7000-8000-000000000001".into(),
            name: "minji".into(),
            key_version: 2,
            supply: true,
        }
    }

    #[test]
    fn the_service_is_this_builds_own() {
        let identifier =
            serde_json::from_str::<serde_json::Value>(include_str!("../../../tauri.conf.json"))
                .unwrap()["identifier"]
                .as_str()
                .unwrap()
                .to_owned();
        assert_eq!(ACCOUNT_SERVICE, format!("{identifier}.account-key"));
        assert_ne!(ACCOUNT_SERVICE, crate::device_sync::token::TOKEN_SERVICE);
        assert_ne!(ACCOUNT_SERVICE, crate::assistant::keys::KEY_SERVICE);
    }

    #[test]
    fn logins_are_kept_per_origin_and_read_back_whole() {
        let vault = AccountVault::memory();
        assert_eq!(vault.load("https://a.example").unwrap(), None);
        vault.save("https://a.example", &login()).unwrap();
        assert_eq!(vault.load("https://a.example").unwrap(), Some(login()));
        assert_eq!(vault.load("https://b.example").unwrap(), None);
        let text = &vault.stored()[0].1;
        assert!(text.contains(&"c3".repeat(32)), "the key is in the item");
        vault.delete("https://a.example").unwrap();
        vault.delete("https://a.example").unwrap();
        assert!(vault.stored().is_empty());
    }

    #[test]
    fn the_key_stays_out_of_debug_output_and_another_form_reads_as_none() {
        let shown = format!("{:?}", login());
        assert!(!shown.contains("c3c3"), "{shown}");
        let text = login().to_text().unwrap();
        assert!(Login::parse(&text).is_some());
        assert!(Login::parse(&text.replace("\"form\":1", "\"form\":2")).is_none());
        assert!(Login::parse("{}").is_none());
        assert!(Login::parse("not json").is_none());
    }

    #[test]
    fn a_servers_core_keeps_no_login() {
        let vault = AccountVault::none();
        assert!(!vault.available());
        assert_eq!(
            vault.save("https://a.example", &login()),
            Err(LoginError::Unavailable)
        );
        assert_eq!(vault.load("https://a.example").unwrap(), None);
        vault.delete("https://a.example").unwrap();
    }
}
