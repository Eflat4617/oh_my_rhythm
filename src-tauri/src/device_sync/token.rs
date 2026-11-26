//! This device's sync token (PHASE5-PLAN §2.6, R8): what the server gave
//! it when it paired, sent as `Authorization: Bearer` with every request.
//! It lives only in the OS credential store, under the service
//! `<identifier>.device-sync` with the server's origin as the account, and
//! never in SQLite, a backup, a file, a log, an error or a command's answer
//! (I10). Disconnecting deletes it.
//!
//! macOS and Windows use their native stores through `keyring`; Linux uses
//! Secret Service (GNOME Keyring, KWallet; `credential_store_linux.rs`,
//! DECISIONS D78), as the AI 도우미's keys do (`assistant/keys.rs`), so the
//! token outlives a reboot; a token earlier builds kept in the kernel's
//! keyutils store (until reboot, PHASE5-PLAN R8) moves there. Android keeps it
//! in the app's Keystore-protected store (`credential_store_android.rs`),
//! which uninstalling the app removes.
#[cfg(test)]
use std::collections::BTreeMap;
use std::fmt;
#[cfg(test)]
use std::sync::Mutex;

/// The credential-store service of the token: this build's identifier plus
/// `.device-sync`.
pub(crate) const TOKEN_SERVICE: &str = "io.github.eflat4617.ohmyrhythm.device-sync";

/// A device token: 64 lowercase hex digits. `Debug` never shows it.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Token(String);

impl Token {
    /// A token as the server issues it, or none.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        (text.len() == 64
            && text
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)))
        .then(|| Self(text.to_owned()))
    }

    /// The token itself, for the `authorization` header only.
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Token(<redacted>)")
    }
}

/// Why the credential store failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenError {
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
) -> Result<T, TokenError> {
    result.map_err(|_| {
        if secrets.availability().is_err() {
            TokenError::Unavailable
        } else {
            TokenError::Failed
        }
    })
}

/// The tokens of this device, one per server origin.
pub(crate) struct TokenVault {
    backend: Backend,
}

impl TokenVault {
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

    /// A vault over a server core's secrets ([`crate::secrets`]).
    #[cfg(any(test, feature = "headless"))]
    pub(crate) fn held(secrets: crate::secrets::SharedSecrets) -> Self {
        Self {
            backend: Backend::Held(secrets),
        }
    }

    /// The vault of account logins beside this one: the same store, in
    /// memory in tests, none on a server's core (which never logs in).
    pub(crate) fn account_vault(&self) -> super::account::AccountVault {
        match &self.backend {
            Backend::Native => super::account::AccountVault::native(),
            #[cfg(test)]
            Backend::Memory(_) => super::account::AccountVault::memory(),
            #[cfg(any(test, feature = "headless"))]
            Backend::Held(_) => super::account::AccountVault::none(),
        }
    }

    /// Whether a token can be kept on this device at all.
    pub(crate) fn available(&self) -> bool {
        match &self.backend {
            Backend::Native => native::available(),
            #[cfg(test)]
            Backend::Memory(_) => true,
            #[cfg(any(test, feature = "headless"))]
            Backend::Held(secrets) => secrets.availability().is_ok(),
        }
    }

    /// Why no token can be kept now, when the store says why: Linux's Secret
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

    /// The token for `origin`, if one is kept.
    pub(crate) fn load(&self, origin: &str) -> Result<Option<Token>, TokenError> {
        let stored = match &self.backend {
            Backend::Native => native::get(origin)?,
            #[cfg(test)]
            Backend::Memory(tokens) => tokens
                .lock()
                .map_err(|_| TokenError::Failed)?
                .get(origin)
                .cloned(),
            #[cfg(any(test, feature = "headless"))]
            Backend::Held(secrets) => held(
                secrets,
                secrets.get(crate::secrets::SecretKind::SyncToken, origin),
            )?,
        };
        Ok(stored.and_then(|text| Token::parse(&text)))
    }

    pub(crate) fn save(&self, origin: &str, token: &Token) -> Result<(), TokenError> {
        match &self.backend {
            Backend::Native => native::set(origin, token.expose()),
            #[cfg(test)]
            Backend::Memory(tokens) => {
                tokens
                    .lock()
                    .map_err(|_| TokenError::Failed)?
                    .insert(origin.to_owned(), token.expose().to_owned());
                Ok(())
            }
            #[cfg(any(test, feature = "headless"))]
            Backend::Held(secrets) => held(
                secrets,
                secrets.set(
                    crate::secrets::SecretKind::SyncToken,
                    origin,
                    token.expose(),
                ),
            ),
        }
    }

    /// Deletes the token of `origin`; nothing kept is not an error.
    pub(crate) fn delete(&self, origin: &str) -> Result<(), TokenError> {
        match &self.backend {
            Backend::Native => native::delete(origin),
            #[cfg(test)]
            Backend::Memory(tokens) => {
                tokens
                    .lock()
                    .map_err(|_| TokenError::Failed)?
                    .remove(origin);
                Ok(())
            }
            #[cfg(any(test, feature = "headless"))]
            Backend::Held(secrets) => held(
                secrets,
                secrets.delete(crate::secrets::SecretKind::SyncToken, origin),
            ),
        }
    }

    /// The origins that have a token and the tokens, for tests.
    #[cfg(test)]
    pub(crate) fn stored(&self) -> Vec<(String, String)> {
        match &self.backend {
            Backend::Native | Backend::Held(_) => Vec::new(),
            Backend::Memory(tokens) => tokens
                .lock()
                .unwrap()
                .iter()
                .map(|(origin, token)| (origin.clone(), token.clone()))
                .collect(),
        }
    }
}

#[cfg(any(target_os = "macos", windows))]
mod native {
    use super::{TokenError, TOKEN_SERVICE};

    pub(super) fn available() -> bool {
        true
    }

    fn entry(origin: &str) -> Result<keyring::Entry, TokenError> {
        keyring::Entry::new(TOKEN_SERVICE, origin).map_err(|_| TokenError::Unavailable)
    }

    pub(super) fn get(origin: &str) -> Result<Option<String>, TokenError> {
        match entry(origin)?.get_password() {
            Ok(value) if !value.is_empty() => Ok(Some(value)),
            Ok(_) | Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(TokenError::Failed),
        }
    }

    pub(super) fn set(origin: &str, token: &str) -> Result<(), TokenError> {
        entry(origin)?
            .set_password(token)
            .map_err(|_| TokenError::Failed)
    }

    pub(super) fn delete(origin: &str) -> Result<(), TokenError> {
        match entry(origin)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(TokenError::Failed),
        }
    }
}

/// Linux: Secret Service (`credential_store_linux.rs`, DECISIONS D78), as
/// `assistant/keys.rs` uses it. A token an earlier build kept in the kernel's
/// keyutils store moves there the first time it is read.
#[cfg(target_os = "linux")]
mod native {
    use crate::credential_store_linux::{self as store, Earlier, Failure};

    use super::{TokenError, TOKEN_SERVICE};

    fn error(failure: Failure) -> TokenError {
        match failure {
            Failure::Closed(_) => TokenError::Unavailable,
            Failure::Failed => TokenError::Failed,
        }
    }

    pub(super) fn available() -> bool {
        store::availability().is_ok()
    }

    pub(super) fn get(origin: &str) -> Result<Option<String>, TokenError> {
        store::get(TOKEN_SERVICE, origin, Earlier::Keyutils).map_err(error)
    }

    pub(super) fn set(origin: &str, token: &str) -> Result<(), TokenError> {
        store::set(TOKEN_SERVICE, origin, token, Earlier::Keyutils).map_err(error)
    }

    pub(super) fn delete(origin: &str) -> Result<(), TokenError> {
        store::delete(TOKEN_SERVICE, origin, Earlier::Keyutils).map_err(error)
    }
}

/// Android: the app's Keystore-protected store, shared with the AI 도우미's
/// keys and the eClass login.
#[cfg(target_os = "android")]
mod native {
    use crate::credential_store_android::{self as store, Failure};

    use super::{TokenError, TOKEN_SERVICE};

    fn error(failure: Failure) -> TokenError {
        match failure {
            Failure::Unavailable => TokenError::Unavailable,
            Failure::Failed => TokenError::Failed,
        }
    }

    pub(super) fn available() -> bool {
        store::available()
    }

    pub(super) fn get(origin: &str) -> Result<Option<String>, TokenError> {
        store::get(TOKEN_SERVICE, origin).map_err(error)
    }

    pub(super) fn set(origin: &str, token: &str) -> Result<(), TokenError> {
        store::set(TOKEN_SERVICE, origin, token).map_err(error)
    }

    pub(super) fn delete(origin: &str) -> Result<(), TokenError> {
        store::delete(TOKEN_SERVICE, origin).map_err(error)
    }
}

#[cfg(not(any(
    target_os = "macos",
    windows,
    target_os = "linux",
    target_os = "android"
)))]
mod native {
    use super::{TokenError, TOKEN_SERVICE};

    pub(super) fn available() -> bool {
        let _ = TOKEN_SERVICE;
        false
    }

    pub(super) fn get(_origin: &str) -> Result<Option<String>, TokenError> {
        Ok(None)
    }

    pub(super) fn set(_origin: &str, _token: &str) -> Result<(), TokenError> {
        Err(TokenError::Unavailable)
    }

    pub(super) fn delete(_origin: &str) -> Result<(), TokenError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn a_token_is_64_hex_digits_and_never_printed() {
        let token = Token::parse(TOKEN).unwrap();
        assert_eq!(token.expose(), TOKEN);
        assert_eq!(format!("{token:?}"), "Token(<redacted>)");
        for bad in [
            "",
            &TOKEN[1..],
            &format!("{TOKEN}0"),
            &TOKEN.to_uppercase(),
            &TOKEN.replace('a', "g"),
        ] {
            assert!(Token::parse(bad).is_none(), "{}", bad.len());
        }
    }

    #[test]
    fn the_service_is_this_builds_own() {
        let identifier =
            serde_json::from_str::<serde_json::Value>(include_str!("../../tauri.conf.json"))
                .unwrap()["identifier"]
                .as_str()
                .unwrap()
                .to_owned();
        assert_eq!(TOKEN_SERVICE, format!("{identifier}.device-sync"));
        assert_ne!(TOKEN_SERVICE, crate::assistant::keys::KEY_SERVICE);
    }

    #[test]
    fn tokens_are_kept_per_origin() {
        let vault = TokenVault::memory();
        let token = Token::parse(TOKEN).unwrap();
        assert_eq!(vault.load("https://a.example").unwrap(), None);
        vault.save("https://a.example", &token).unwrap();
        assert_eq!(vault.load("https://a.example").unwrap(), Some(token));
        assert_eq!(vault.load("https://b.example").unwrap(), None);
        vault.delete("https://a.example").unwrap();
        vault.delete("https://a.example").unwrap();
        assert!(vault.stored().is_empty());
    }
}
