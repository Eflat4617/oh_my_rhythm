//! The eClass login lives only in the OS credential store (user decision, #86):
//! never in SQLite, backups, diagnostics or logs. Android keeps it in the app's
//! Keystore-protected store (`credential_store_android.rs`), Linux in Secret
//! Service (`credential_store_linux.rs`, DECISIONS D78). A server's core
//! (`headless.rs`, PHASE8-PLAN §2.3) reads it from the account's secret a
//! device sealed with the account key, opened in memory for each use and
//! never cached; the password is cleared from memory when a login is dropped.
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use zeroize::{Zeroize, Zeroizing};

const SERVICE: &str = "io.github.eflat4617.ohmyrhythm.cybercampus";
const ACCOUNT: &str = "eclass";

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Credentials {
    pub id: String,
    pub password: String,
}
impl Drop for Credentials {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}
impl std::fmt::Debug for Credentials {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Credentials")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}
impl Credentials {
    pub fn new(id: &str, password: &str) -> Result<Self, String> {
        let id = id.trim();
        if id.is_empty()
            || id.len() > 64
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err("사이버캠퍼스 아이디(학번)를 확인해 주세요.".into());
        }
        if password.is_empty() || password.len() > 256 || password.chars().any(char::is_control) {
            return Err("비밀번호를 확인해 주세요.".into());
        }
        Ok(Self {
            id: id.into(),
            password: password.into(),
        })
    }
}

enum Backend {
    Native,
    #[cfg(test)]
    Memory(Mutex<Option<String>>),
    /// A store that cannot be used now, for this reason.
    #[cfg(test)]
    Closed(&'static str),
    /// A server core's secrets ([`crate::secrets`]).
    #[cfg(any(test, feature = "headless"))]
    Held(crate::secrets::SharedSecrets),
}
pub struct Vault {
    backend: Backend,
    /// Read once per process so a sync does not query the store for every request.
    cached: Mutex<Option<Option<Credentials>>>,
}
impl Vault {
    pub fn native() -> Self {
        Self {
            backend: Backend::Native,
            cached: Mutex::new(None),
        }
    }
    #[cfg(test)]
    pub fn memory() -> Self {
        Self {
            backend: Backend::Memory(Mutex::new(None)),
            cached: Mutex::new(None),
        }
    }
    /// A vault whose store is closed, as Linux's Secret Service is when it is
    /// missing or locked.
    #[cfg(test)]
    pub fn closed(reason: &'static str) -> Self {
        Self {
            backend: Backend::Closed(reason),
            cached: Mutex::new(None),
        }
    }
    /// A vault over a server core's secrets ([`crate::secrets`]).
    #[cfg(any(test, feature = "headless"))]
    pub fn held(secrets: crate::secrets::SharedSecrets) -> Self {
        Self {
            backend: Backend::Held(secrets),
            cached: Mutex::new(None),
        }
    }
    /// Whether a login can be saved now, or why not: saving is refused with
    /// this sentence before the login is sent to eClass. Android has a store
    /// when its store opens; Linux when Secret Service answers and its
    /// default keyring is open.
    pub fn availability(&self) -> Result<(), &'static str> {
        match &self.backend {
            Backend::Native => native_availability(),
            #[cfg(test)]
            Backend::Memory(_) => Ok(()),
            #[cfg(test)]
            Backend::Closed(reason) => Err(reason),
            #[cfg(any(test, feature = "headless"))]
            Backend::Held(secrets) => secrets.availability(),
        }
    }
    pub fn load(&self) -> Result<Option<Credentials>, String> {
        // A server core's login is the account's sealed secret, which a
        // device may put again or the key's loss close at any time: it is
        // opened for each use, never cached.
        #[cfg(any(test, feature = "headless"))]
        if let Backend::Held(secrets) = &self.backend {
            let value = secrets
                .get(crate::secrets::SecretKind::CybercampusLogin, HELD_NAME)
                .map_err(|_| LOCKED)?
                .map(Zeroizing::new);
            return Ok(value.and_then(|value| serde_json::from_str(value.as_str()).ok()));
        }
        if let Some(cached) = self.cached.lock().ok().and_then(|value| value.clone()) {
            return Ok(cached);
        }
        let stored = match &self.backend {
            Backend::Native => native_get()?,
            #[cfg(test)]
            Backend::Memory(value) => value.lock().map_err(|_| LOCKED)?.clone(),
            #[cfg(test)]
            Backend::Closed(reason) => return Err((*reason).into()),
            #[cfg(any(test, feature = "headless"))]
            Backend::Held(secrets) => secrets
                .get(crate::secrets::SecretKind::CybercampusLogin, HELD_NAME)
                .map_err(|_| LOCKED)?,
        };
        let credentials = stored.and_then(|value| serde_json::from_str(&value).ok());
        if let Ok(mut cached) = self.cached.lock() {
            *cached = Some(credentials.clone());
        }
        Ok(credentials)
    }
    pub fn save(&self, credentials: &Credentials) -> Result<(), String> {
        let encoded = Zeroizing::new(serde_json::to_string(credentials).map_err(|_| LOCKED)?);
        match &self.backend {
            Backend::Native => native_set(&encoded)?,
            #[cfg(test)]
            Backend::Memory(value) => {
                *value.lock().map_err(|_| LOCKED)? = Some(encoded.to_string())
            }
            #[cfg(test)]
            Backend::Closed(reason) => return Err((*reason).into()),
            #[cfg(any(test, feature = "headless"))]
            Backend::Held(secrets) => secrets
                .set(
                    crate::secrets::SecretKind::CybercampusLogin,
                    HELD_NAME,
                    &encoded,
                )
                .map_err(|_| LOCKED)?,
        }
        if let Ok(mut cached) = self.cached.lock() {
            *cached = Some(Some(credentials.clone()));
        }
        Ok(())
    }
    pub fn clear(&self) -> Result<(), String> {
        match &self.backend {
            Backend::Native => native_clear()?,
            #[cfg(test)]
            Backend::Memory(value) => *value.lock().map_err(|_| LOCKED)? = None,
            #[cfg(test)]
            Backend::Closed(reason) => return Err((*reason).into()),
            #[cfg(any(test, feature = "headless"))]
            Backend::Held(secrets) => secrets
                .delete(crate::secrets::SecretKind::CybercampusLogin, HELD_NAME)
                .map_err(|_| LOCKED)?,
        }
        if let Ok(mut cached) = self.cached.lock() {
            *cached = Some(None);
        }
        Ok(())
    }
}
const LOCKED: &str = "사이버캠퍼스 로그인 정보에 접근하지 못했습니다.";
/// The one login's name in a server core's secrets.
#[cfg(any(test, feature = "headless"))]
const HELD_NAME: &str = "login";

#[cfg(not(target_os = "linux"))]
fn native_availability() -> Result<(), &'static str> {
    if native_available() {
        Ok(())
    } else {
        Err(crate::platform_support::CREDENTIALS_UNSUPPORTED)
    }
}
#[cfg(not(any(target_os = "android", target_os = "linux")))]
fn native_available() -> bool {
    crate::platform_support::NATIVE_FEATURES
}
#[cfg(any(target_os = "macos", windows))]
fn entry() -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, ACCOUNT)
        .map_err(|_| "운영체제 보안 저장소에 접근하지 못했습니다.".to_owned())
}
#[cfg(any(target_os = "macos", windows))]
fn native_get() -> Result<Option<String>, String> {
    match entry()?.get_password() {
        Ok(value) if !value.is_empty() => Ok(Some(value)),
        Ok(_) | Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => {
            Err("운영체제 보안 저장소에서 사이버캠퍼스 로그인 정보를 읽지 못했습니다.".into())
        }
    }
}
#[cfg(any(target_os = "macos", windows))]
fn native_set(value: &str) -> Result<(), String> {
    entry()?
        .set_password(value)
        .map_err(|_| "로그인 정보를 운영체제 보안 저장소에 저장하지 못했습니다.".to_owned())
}
#[cfg(any(target_os = "macos", windows))]
fn native_clear() -> Result<(), String> {
    match entry()?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err("로그인 정보를 운영체제 보안 저장소에서 삭제하지 못했습니다.".into()),
    }
}
/// Android: the app's Keystore-protected store, shared with the sync token and
/// the AI 도우미's keys.
#[cfg(target_os = "android")]
mod android {
    use crate::credential_store_android::{self as store, Failure};

    use super::{ACCOUNT, SERVICE};

    fn error(failure: Failure, failed: &str) -> String {
        match failure {
            Failure::Unavailable => "운영체제 보안 저장소에 접근하지 못했습니다.".into(),
            Failure::Failed => failed.into(),
        }
    }

    pub(super) fn available() -> bool {
        store::available()
    }

    pub(super) fn get() -> Result<Option<String>, String> {
        store::get(SERVICE, ACCOUNT).map_err(|failure| {
            error(
                failure,
                "운영체제 보안 저장소에서 사이버캠퍼스 로그인 정보를 읽지 못했습니다.",
            )
        })
    }

    pub(super) fn set(value: &str) -> Result<(), String> {
        store::set(SERVICE, ACCOUNT, value).map_err(|failure| {
            error(
                failure,
                "로그인 정보를 운영체제 보안 저장소에 저장하지 못했습니다.",
            )
        })
    }

    pub(super) fn clear() -> Result<(), String> {
        store::delete(SERVICE, ACCOUNT).map_err(|failure| {
            error(
                failure,
                "로그인 정보를 운영체제 보안 저장소에서 삭제하지 못했습니다.",
            )
        })
    }
}
#[cfg(target_os = "android")]
use android::{
    available as native_available, clear as native_clear, get as native_get, set as native_set,
};
/// Linux: Secret Service (DECISIONS D78), shared with the sync token and the
/// AI 도우미's keys. No earlier Linux build saved the login, so nothing moves.
#[cfg(target_os = "linux")]
mod linux {
    use crate::credential_store_linux::{self as store, Closed, Earlier, Failure};

    use super::{ACCOUNT, SERVICE};

    fn error(failure: Failure, failed: &str) -> String {
        match failure {
            Failure::Closed(closed) => closed.reason().into(),
            Failure::Failed => failed.into(),
        }
    }

    pub(super) fn availability() -> Result<(), &'static str> {
        store::availability().map_err(Closed::reason)
    }

    pub(super) fn get() -> Result<Option<String>, String> {
        store::get(SERVICE, ACCOUNT, Earlier::Nowhere).map_err(|failure| {
            error(
                failure,
                "운영체제 보안 저장소에서 사이버캠퍼스 로그인 정보를 읽지 못했습니다.",
            )
        })
    }

    pub(super) fn set(value: &str) -> Result<(), String> {
        store::set(SERVICE, ACCOUNT, value, Earlier::Nowhere).map_err(|failure| {
            error(
                failure,
                "로그인 정보를 운영체제 보안 저장소에 저장하지 못했습니다.",
            )
        })
    }

    pub(super) fn clear() -> Result<(), String> {
        store::delete(SERVICE, ACCOUNT, Earlier::Nowhere).map_err(|failure| {
            error(
                failure,
                "로그인 정보를 운영체제 보안 저장소에서 삭제하지 못했습니다.",
            )
        })
    }
}
#[cfg(target_os = "linux")]
use linux::{
    availability as native_availability, clear as native_clear, get as native_get,
    set as native_set,
};
#[cfg(not(any(
    target_os = "macos",
    windows,
    target_os = "android",
    target_os = "linux"
)))]
fn native_get() -> Result<Option<String>, String> {
    let _ = (SERVICE, ACCOUNT);
    Ok(None)
}
#[cfg(not(any(
    target_os = "macos",
    windows,
    target_os = "android",
    target_os = "linux"
)))]
fn native_set(_value: &str) -> Result<(), String> {
    Err("이 운영체제에서는 사이버캠퍼스 로그인 정보를 저장할 수 없습니다.".into())
}
#[cfg(not(any(
    target_os = "macos",
    windows,
    target_os = "android",
    target_os = "linux"
)))]
fn native_clear() -> Result<(), String> {
    Ok(())
}
