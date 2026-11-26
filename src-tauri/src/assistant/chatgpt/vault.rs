//! What this device keeps for ChatGPT (PHASE8-PLAN §2.5, DECISIONS D87):
//! only in the OS credential store, under the service
//! `<identifier>.chatgpt`. Never in SQLite, a backup, a file, a log, an
//! error, a command's answer or a sync record (I10).
//!
//! - `host`: this device's `ext_agent_host_id` (`urn:uuid:` and a v4 UUID),
//!   made once before the first sign-in and kept across sign-outs and
//!   restores: it names this installation, so it stays with the device's
//!   credential store rather than in the profile, which a backup carries
//!   to another device.
//! - `account`: the registration (issuer, subject, the issued client id,
//!   the email the ID token named) and, while signed in, its tokens and
//!   granted scopes, as one JSON record. Signing out drops the tokens and
//!   keeps the registration, so the next sign-in reuses its client id.
//!
//! Windows keeps at most 2,560 bytes (UTF-16) per item and three JWTs are
//! longer, so the record is written in parts of 1,000 characters: the first
//! item names a generation and the count, the others are
//! `account.<generation>.<n>`; a new record is written beside the old one
//! and the old parts go only after the first item names the new ones.
//!
//! The stores are the API keys' (`assistant/keys.rs`): macOS and Windows
//! through `keyring`, Linux's Secret Service (DECISIONS D78; no earlier
//! build kept anything here, so nothing moves from keyutils), Android's
//! Keystore-protected store. Tests keep it in memory; a server's core has
//! none (ChatGPT runs on devices, U42).
#[cfg(test)]
use std::collections::BTreeMap;
use std::fmt;
#[cfg(test)]
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// The credential-store service: this build's identifier plus `.chatgpt`.
pub(crate) const CHATGPT_SERVICE: &str = "io.github.eflat4617.ohmyrhythm.chatgpt";

const HOST_ITEM: &str = "host";
const RECORD_ITEM: &str = "account";
/// Characters per item: 2,000 bytes of UTF-16, under Windows' 2,560.
const PART_CHARS: usize = 1_000;
/// The most parts a record may take (24,000 characters).
const MAX_PARTS: usize = 24;
/// The record's form; a later form gets another number.
const FORM: u32 = 1;

/// Why the credential store failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VaultError {
    /// This device has no credential store the app can use.
    Unavailable,
    /// The store refused to read, write or delete, or what it holds is
    /// not a record of this form.
    Failed,
}

/// The tokens of a signed-in registration. `Debug` never shows them.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Tokens {
    pub(crate) id_token: String,
    pub(crate) access_token: String,
    pub(crate) refresh_token: String,
    pub(crate) token_type: String,
    /// When the access token expires, Unix milliseconds.
    pub(crate) expires_at_ms: i64,
    /// The token response's `earliest_refresh_at`, Unix milliseconds.
    pub(crate) earliest_refresh_at_ms: Option<i64>,
    /// The granted scopes, from the token response's `scope`.
    pub(crate) scopes: Vec<String>,
    /// When this device received them, Unix milliseconds.
    pub(crate) saved_at_ms: i64,
}

impl fmt::Debug for Tokens {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Tokens")
            .field("expires_at_ms", &self.expires_at_ms)
            .field("scopes", &self.scopes)
            .finish_non_exhaustive()
    }
}

impl Tokens {
    /// Whether ChatGPT plan usage was granted (`chatgpt.tokens.use.direct`).
    pub(crate) fn plan_usage(&self) -> bool {
        self.scopes.iter().any(|scope| scope == super::PLAN_SCOPE)
    }
}

/// One ChatGPT registration of this device. `Debug` never shows a token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    pub(crate) form: u32,
    pub(crate) issuer: String,
    /// The validated ID token's `sub`: the account's identity.
    pub(crate) subject: String,
    /// The client id the registration was issued (`oaiapp_…`).
    pub(crate) client_id: String,
    /// The ID token's email, if it named one: shown in 설정 and sent as
    /// `login_hint` on a later sign-in.
    pub(crate) email: Option<String>,
    /// The `ext_agent_host_id` it was registered under.
    pub(crate) host_id: String,
    /// The model this device's requests name (a slug of `/v1/models`).
    pub(crate) model: Option<String>,
    /// While signed in.
    pub(crate) tokens: Option<Tokens>,
}

impl fmt::Debug for Record {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Record")
            .field("client_id", &self.client_id)
            .field("model", &self.model)
            .field("tokens", &self.tokens)
            .finish_non_exhaustive()
    }
}

impl Record {
    pub(crate) fn new(
        issuer: &str,
        subject: &str,
        client_id: &str,
        email: Option<String>,
        host_id: &str,
    ) -> Self {
        Self {
            form: FORM,
            issuer: issuer.to_owned(),
            subject: subject.to_owned(),
            client_id: client_id.to_owned(),
            email,
            host_id: host_id.to_owned(),
            model: None,
            tokens: None,
        }
    }
}

enum Backend {
    Native,
    #[cfg(test)]
    Memory(Mutex<BTreeMap<String, String>>),
    /// A server's core: nothing is kept (U42).
    #[cfg(any(test, feature = "headless"))]
    None,
}

/// This device's ChatGPT items.
pub(crate) struct Vault {
    backend: Backend,
}

impl Vault {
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

    /// A server's core: ChatGPT stays on the devices.
    #[cfg(any(test, feature = "headless"))]
    pub(crate) fn none() -> Self {
        Self {
            backend: Backend::None,
        }
    }

    /// Whether ChatGPT can be kept on this device at all.
    pub(crate) fn available(&self) -> bool {
        match &self.backend {
            Backend::Native => native::available(),
            #[cfg(test)]
            Backend::Memory(_) => true,
            #[cfg(any(test, feature = "headless"))]
            Backend::None => false,
        }
    }

    /// Why nothing can be kept now, when the store says why (Linux's
    /// Secret Service missing or locked, DECISIONS D78).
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
            Backend::None => None,
        }
    }

    fn get(&self, item: &str) -> Result<Option<Zeroizing<String>>, VaultError> {
        let value = match &self.backend {
            Backend::Native => native::get(item)?,
            #[cfg(test)]
            Backend::Memory(items) => items
                .lock()
                .map_err(|_| VaultError::Failed)?
                .get(item)
                .cloned(),
            #[cfg(any(test, feature = "headless"))]
            Backend::None => return Err(VaultError::Unavailable),
        };
        Ok(value.map(Zeroizing::new))
    }

    fn set(&self, item: &str, value: &str) -> Result<(), VaultError> {
        match &self.backend {
            Backend::Native => native::set(item, value),
            #[cfg(test)]
            Backend::Memory(items) => {
                items
                    .lock()
                    .map_err(|_| VaultError::Failed)?
                    .insert(item.to_owned(), value.to_owned());
                Ok(())
            }
            #[cfg(any(test, feature = "headless"))]
            Backend::None => Err(VaultError::Unavailable),
        }
    }

    fn delete(&self, item: &str) -> Result<(), VaultError> {
        match &self.backend {
            Backend::Native => native::delete(item),
            #[cfg(test)]
            Backend::Memory(items) => {
                items.lock().map_err(|_| VaultError::Failed)?.remove(item);
                Ok(())
            }
            #[cfg(any(test, feature = "headless"))]
            Backend::None => Err(VaultError::Unavailable),
        }
    }

    /// This device's host id, made and kept the first time it is asked.
    pub(crate) fn host_id(&self) -> Result<String, VaultError> {
        if let Some(saved) = self.get(HOST_ITEM)? {
            if is_host_id(&saved) {
                return Ok(saved.to_string());
            }
        }
        let made = new_host_id()?;
        self.set(HOST_ITEM, &made)?;
        Ok(made)
    }

    /// The registration, if one is kept.
    pub(crate) fn load(&self) -> Result<Option<Record>, VaultError> {
        let Some(first) = self.get(RECORD_ITEM)? else {
            return Ok(None);
        };
        let (generation, count, head) = split_first(&first).ok_or(VaultError::Failed)?;
        let mut text = Zeroizing::new(String::from(head));
        for index in 1..count {
            let part = self
                .get(&part_item(generation, index))?
                .ok_or(VaultError::Failed)?;
            text.push_str(&part);
        }
        let record: Record = serde_json::from_str(&text).map_err(|_| VaultError::Failed)?;
        if record.form != FORM {
            return Err(VaultError::Failed);
        }
        Ok(Some(record))
    }

    /// Keeps `record` in place of the one kept.
    pub(crate) fn save(&self, record: &Record) -> Result<(), VaultError> {
        let text = Zeroizing::new(serde_json::to_string(record).map_err(|_| VaultError::Failed)?);
        let parts = parts_of(&text);
        if parts.len() > MAX_PARTS {
            return Err(VaultError::Failed);
        }
        let previous = self.get(RECORD_ITEM)?.and_then(|first| {
            split_first(&first).map(|(generation, count, _)| (generation.to_owned(), count))
        });
        let generation = loop {
            let made = generation()?;
            if previous.as_ref().is_none_or(|(old, _)| *old != made) {
                break made;
            }
        };
        for (index, part) in parts.iter().enumerate().skip(1) {
            self.set(&part_item(&generation, index), part)?;
        }
        let first = Zeroizing::new(format!(
            "{generation}:{}:{}",
            parts.len(),
            parts.first().copied().unwrap_or("")
        ));
        self.set(RECORD_ITEM, &first)?;
        if let Some((old, count)) = previous {
            for index in 1..count {
                // Best effort: an old part left behind is never read again.
                let _ = self.delete(&part_item(&old, index));
            }
        }
        Ok(())
    }

    /// The items kept, for tests that scan for tokens.
    #[cfg(test)]
    pub(crate) fn items(&self) -> Vec<(String, String)> {
        match &self.backend {
            Backend::Memory(items) => items
                .lock()
                .unwrap()
                .iter()
                .map(|(item, value)| (item.clone(), value.clone()))
                .collect(),
            Backend::Native | Backend::None => Vec::new(),
        }
    }
}

fn part_item(generation: &str, index: usize) -> String {
    format!("{RECORD_ITEM}.{generation}.{index}")
}

/// The first item's generation, part count and first part.
fn split_first(first: &str) -> Option<(&str, usize, &str)> {
    let (generation, rest) = first.split_once(':')?;
    let (count, head) = rest.split_once(':')?;
    let count: usize = count.parse().ok()?;
    let valid = generation.len() == 16 && generation.bytes().all(|byte| byte.is_ascii_hexdigit());
    (valid && (1..=MAX_PARTS).contains(&count)).then_some((generation, count, head))
}

/// The record's text in parts of at most [`PART_CHARS`] characters (it is
/// JSON of ASCII tokens, but an email may hold other letters).
fn parts_of(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut count = 0;
    for (index, _) in text.char_indices() {
        if count == PART_CHARS {
            parts.push(&text[start..index]);
            start = index;
            count = 0;
        }
        count += 1;
    }
    parts.push(&text[start..]);
    parts
}

fn random<const N: usize>() -> Result<[u8; N], VaultError> {
    let mut bytes = [0_u8; N];
    getrandom::fill(&mut bytes).map_err(|_| VaultError::Failed)?;
    Ok(bytes)
}

fn generation() -> Result<String, VaultError> {
    Ok(random::<8>()?
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// `urn:uuid:` and a version 4 UUID from the OS's random source.
fn new_host_id() -> Result<String, VaultError> {
    let mut bytes = random::<16>()?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "urn:uuid:{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

fn is_host_id(text: &str) -> bool {
    let Some(uuid) = text.strip_prefix("urn:uuid:") else {
        return false;
    };
    uuid.len() == 36
        && uuid.char_indices().all(|(index, ch)| match index {
            8 | 13 | 18 | 23 => ch == '-',
            _ => ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase(),
        })
}

#[cfg(any(target_os = "macos", windows))]
mod native {
    use super::{VaultError, CHATGPT_SERVICE};

    pub(super) fn available() -> bool {
        true
    }

    fn entry(item: &str) -> Result<keyring::Entry, VaultError> {
        keyring::Entry::new(CHATGPT_SERVICE, item).map_err(|_| VaultError::Unavailable)
    }

    pub(super) fn get(item: &str) -> Result<Option<String>, VaultError> {
        match entry(item)?.get_password() {
            Ok(value) if !value.is_empty() => Ok(Some(value)),
            Ok(_) | Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(VaultError::Failed),
        }
    }

    pub(super) fn set(item: &str, value: &str) -> Result<(), VaultError> {
        entry(item)?
            .set_password(value)
            .map_err(|_| VaultError::Failed)
    }

    pub(super) fn delete(item: &str) -> Result<(), VaultError> {
        match entry(item)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(VaultError::Failed),
        }
    }
}

/// Linux: Secret Service (`credential_store_linux.rs`, DECISIONS D78).
#[cfg(target_os = "linux")]
mod native {
    use crate::credential_store_linux::{self as store, Earlier, Failure};

    use super::{VaultError, CHATGPT_SERVICE};

    fn error(failure: Failure) -> VaultError {
        match failure {
            Failure::Closed(_) => VaultError::Unavailable,
            Failure::Failed => VaultError::Failed,
        }
    }

    pub(super) fn available() -> bool {
        store::availability().is_ok()
    }

    pub(super) fn get(item: &str) -> Result<Option<String>, VaultError> {
        store::get(CHATGPT_SERVICE, item, Earlier::Nowhere).map_err(error)
    }

    pub(super) fn set(item: &str, value: &str) -> Result<(), VaultError> {
        store::set(CHATGPT_SERVICE, item, value, Earlier::Nowhere).map_err(error)
    }

    pub(super) fn delete(item: &str) -> Result<(), VaultError> {
        store::delete(CHATGPT_SERVICE, item, Earlier::Nowhere).map_err(error)
    }
}

/// Android: the app's Keystore-protected store.
#[cfg(target_os = "android")]
mod native {
    use crate::credential_store_android::{self as store, Failure};

    use super::{VaultError, CHATGPT_SERVICE};

    fn error(failure: Failure) -> VaultError {
        match failure {
            Failure::Unavailable => VaultError::Unavailable,
            Failure::Failed => VaultError::Failed,
        }
    }

    pub(super) fn available() -> bool {
        store::available()
    }

    pub(super) fn get(item: &str) -> Result<Option<String>, VaultError> {
        store::get(CHATGPT_SERVICE, item).map_err(error)
    }

    pub(super) fn set(item: &str, value: &str) -> Result<(), VaultError> {
        store::set(CHATGPT_SERVICE, item, value).map_err(error)
    }

    pub(super) fn delete(item: &str) -> Result<(), VaultError> {
        store::delete(CHATGPT_SERVICE, item).map_err(error)
    }
}

#[cfg(not(any(
    target_os = "macos",
    windows,
    target_os = "linux",
    target_os = "android"
)))]
mod native {
    use super::{VaultError, CHATGPT_SERVICE};

    pub(super) fn available() -> bool {
        let _ = CHATGPT_SERVICE;
        false
    }

    pub(super) fn get(_item: &str) -> Result<Option<String>, VaultError> {
        Ok(None)
    }

    pub(super) fn set(_item: &str, _value: &str) -> Result<(), VaultError> {
        Err(VaultError::Unavailable)
    }

    pub(super) fn delete(_item: &str) -> Result<(), VaultError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(length: usize) -> Tokens {
        Tokens {
            id_token: "i".repeat(length),
            access_token: "a".repeat(length),
            refresh_token: "r".repeat(40),
            token_type: "Bearer".into(),
            expires_at_ms: 1_000,
            earliest_refresh_at_ms: None,
            scopes: vec![super::super::PLAN_SCOPE.into(), "openid".into()],
            saved_at_ms: 0,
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
        assert_eq!(CHATGPT_SERVICE, format!("{identifier}.chatgpt"));
    }

    #[test]
    fn the_host_id_is_made_once_as_a_v4_uuid_urn() {
        let vault = Vault::memory();
        let first = vault.host_id().unwrap();
        assert!(is_host_id(&first), "{first}");
        assert_eq!(&first[23..24], "4");
        assert!(matches!(&first[28..29], "8" | "9" | "a" | "b"));
        assert_eq!(vault.host_id().unwrap(), first);
        assert_ne!(Vault::memory().host_id().unwrap(), first);
    }

    #[test]
    fn a_long_record_goes_in_parts_windows_can_keep_and_reads_back_whole() {
        let vault = Vault::memory();
        assert_eq!(vault.load().unwrap(), None);
        let mut record = Record::new(
            "https://auth.openai.com",
            "sub",
            "oaiapp_x",
            Some("김@example.com".into()),
            "urn:uuid:00000000-0000-4000-8000-000000000000",
        );
        record.tokens = Some(tokens(2_600));
        vault.save(&record).unwrap();
        assert_eq!(vault.load().unwrap(), Some(record.clone()));
        let items = vault.items();
        assert!(items.len() >= 6, "{}", items.len());
        for (_, value) in &items {
            assert!(value.encode_utf16().count() * 2 <= 2_560);
        }
        // A shorter record replaces it and leaves no old part behind.
        record.tokens = Some(tokens(10));
        vault.save(&record).unwrap();
        assert_eq!(vault.load().unwrap(), Some(record));
        assert_eq!(vault.items().len(), 1);
    }

    #[test]
    fn a_missing_part_or_another_form_is_a_failure_not_a_record() {
        let vault = Vault::memory();
        let mut record = Record::new("i", "s", "c", None, "h");
        record.tokens = Some(tokens(1_500));
        vault.save(&record).unwrap();
        let part = vault
            .items()
            .into_iter()
            .find(|(item, _)| item != RECORD_ITEM)
            .unwrap()
            .0;
        vault.delete(&part).unwrap();
        assert_eq!(vault.load(), Err(VaultError::Failed));
        vault
            .set(RECORD_ITEM, "0123456789abcdef:1:{\"form\":2}")
            .unwrap();
        assert_eq!(vault.load(), Err(VaultError::Failed));
    }

    #[test]
    fn tokens_stay_out_of_debug_output() {
        let mut record = Record::new("i", "s", "c", None, "h");
        record.tokens = Some(tokens(20));
        let shown = format!("{record:?}");
        assert!(!shown.contains("aaaa") && !shown.contains("rrrr") && !shown.contains("iiii"));
    }

    #[test]
    fn a_servers_core_keeps_nothing() {
        let vault = Vault::none();
        assert!(!vault.available());
        assert_eq!(vault.host_id(), Err(VaultError::Unavailable));
        assert_eq!(vault.load(), Err(VaultError::Unavailable));
    }
}
