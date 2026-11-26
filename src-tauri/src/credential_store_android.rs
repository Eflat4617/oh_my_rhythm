//! The Android credential store (PHASE6-PLAN §2.5, DECISIONS D60): where the
//! phone keeps the device sync token (`device_sync/token.rs`), the AI 도우미's
//! keys (`assistant/keys.rs`) and the eClass login
//! (`archive/cybercampus/credentials.rs`), each under the service and account
//! it has on the desktop.
//!
//! `android-native-keyring-store` keeps every value in the app's private
//! SharedPreferences file `keyring-default`, encrypted with AES-GCM under a
//! key that AndroidKeyStore generates for the app and never exports. Android
//! backup and device transfer leave the app's files out
//! (`res/xml/data_extraction_rules.xml`), and uninstalling the app deletes the
//! key, so the secrets go with it: the device pairs and logs in again (U4).
//! As on the desktop, a value is never in SQLite, a backup, a log, an error or
//! a command's answer.
//!
//! The store needs the application context, which Tauri's activity registers
//! with `ndk-context` before the app starts. It is opened once, on first use;
//! when it cannot be opened, this device has no credential store.
//!
//! The reading of the store's answers is shared by every caller and tested on
//! the host against `keyring-core`'s mock store.
#[cfg(target_os = "android")]
use std::sync::{Arc, OnceLock};

use keyring_core::{api::CredentialStoreApi, Entry, Error};

/// Why the store failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failure {
    /// The store could not be opened, or refused the service or account.
    Unavailable,
    /// The store refused to read, write or delete the item.
    Failed,
}

#[cfg(target_os = "android")]
fn store() -> Option<&'static Arc<android_native_keyring_store::Store>> {
    static STORE: OnceLock<Option<Arc<android_native_keyring_store::Store>>> = OnceLock::new();
    STORE
        .get_or_init(|| android_native_keyring_store::Store::new().ok())
        .as_ref()
}

#[cfg(target_os = "android")]
fn opened() -> Result<&'static android_native_keyring_store::Store, Failure> {
    store()
        .map(|store| store.as_ref())
        .ok_or(Failure::Unavailable)
}

/// Whether the store opens on this device.
#[cfg(target_os = "android")]
pub(crate) fn available() -> bool {
    store().is_some()
}

/// The value kept for `service` and `account`, if any.
#[cfg(target_os = "android")]
pub(crate) fn get(service: &str, account: &str) -> Result<Option<String>, Failure> {
    read(opened()?, service, account)
}

#[cfg(target_os = "android")]
pub(crate) fn set(service: &str, account: &str, value: &str) -> Result<(), Failure> {
    write(opened()?, service, account, value)
}

/// Deletes the value of `service` and `account`; nothing kept is not an error.
#[cfg(target_os = "android")]
pub(crate) fn delete(service: &str, account: &str) -> Result<(), Failure> {
    remove(opened()?, service, account)
}

fn entry(store: &dyn CredentialStoreApi, service: &str, account: &str) -> Result<Entry, Failure> {
    store
        .build(service, account, None)
        .map_err(|_| Failure::Unavailable)
}

/// An empty value reads as none, as on the desktop.
fn read(
    store: &dyn CredentialStoreApi,
    service: &str,
    account: &str,
) -> Result<Option<String>, Failure> {
    match entry(store, service, account)?.get_password() {
        Ok(value) if !value.is_empty() => Ok(Some(value)),
        Ok(_) | Err(Error::NoEntry) => Ok(None),
        Err(_) => Err(Failure::Failed),
    }
}

fn write(
    store: &dyn CredentialStoreApi,
    service: &str,
    account: &str,
    value: &str,
) -> Result<(), Failure> {
    entry(store, service, account)?
        .set_password(value)
        .map_err(|_| Failure::Failed)
}

fn remove(store: &dyn CredentialStoreApi, service: &str, account: &str) -> Result<(), Failure> {
    match entry(store, service, account)?.delete_credential() {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(_) => Err(Failure::Failed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keyring_core::mock;

    const TOKEN: &str = crate::device_sync::token::TOKEN_SERVICE;
    const KEY: &str = crate::assistant::keys::KEY_SERVICE;
    const ORIGIN: &str = "https://sync.example";

    fn fail_next(store: &mock::Store, service: &str, account: &str, error: Error) {
        let entry = entry(store, service, account).unwrap();
        let cred: &mock::Cred = entry.as_any().downcast_ref().unwrap();
        cred.set_error(error);
    }

    #[test]
    fn a_value_is_kept_per_service_and_account_until_deleted() {
        let store = mock::Store::new().unwrap();
        assert_eq!(read(&*store, TOKEN, ORIGIN), Ok(None));
        write(&*store, TOKEN, ORIGIN, "synthetic-token").unwrap();
        assert_eq!(
            read(&*store, TOKEN, ORIGIN),
            Ok(Some("synthetic-token".into()))
        );
        // The token and an AI key of one origin are different items.
        assert_eq!(read(&*store, KEY, ORIGIN), Ok(None));
        assert_eq!(read(&*store, TOKEN, "https://other.example"), Ok(None));
        write(&*store, TOKEN, ORIGIN, "replaced").unwrap();
        assert_eq!(read(&*store, TOKEN, ORIGIN), Ok(Some("replaced".into())));
        remove(&*store, TOKEN, ORIGIN).unwrap();
        assert_eq!(read(&*store, TOKEN, ORIGIN), Ok(None));
        // Deleting what is not kept is not an error.
        remove(&*store, TOKEN, ORIGIN).unwrap();
        remove(&*store, KEY, ORIGIN).unwrap();
    }

    #[test]
    fn an_empty_value_reads_as_none() {
        let store = mock::Store::new().unwrap();
        write(&*store, KEY, ORIGIN, "").unwrap();
        assert_eq!(read(&*store, KEY, ORIGIN), Ok(None));
    }

    #[test]
    fn a_refusal_of_the_store_is_a_failure_and_keeps_the_value() {
        let store = mock::Store::new().unwrap();
        write(&*store, TOKEN, ORIGIN, "kept").unwrap();
        for error in [
            Error::PlatformFailure("refused".into()),
            Error::BadDataFormat(vec![0], "undecryptable".into()),
            Error::BadEncoding(vec![0xff]),
        ] {
            fail_next(&store, TOKEN, ORIGIN, error);
            assert_eq!(read(&*store, TOKEN, ORIGIN), Err(Failure::Failed));
        }
        fail_next(
            &store,
            TOKEN,
            ORIGIN,
            Error::NoStorageAccess("locked".into()),
        );
        assert_eq!(write(&*store, TOKEN, ORIGIN, "new"), Err(Failure::Failed));
        fail_next(
            &store,
            TOKEN,
            ORIGIN,
            Error::PlatformFailure("refused".into()),
        );
        assert_eq!(remove(&*store, TOKEN, ORIGIN), Err(Failure::Failed));
        assert_eq!(read(&*store, TOKEN, ORIGIN), Ok(Some("kept".into())));
    }

    /// A store that refuses every entry, as the Android store refuses a
    /// service or account holding its divider.
    struct Refusing;

    impl CredentialStoreApi for Refusing {
        fn vendor(&self) -> String {
            "refusing".into()
        }

        fn id(&self) -> String {
            "refusing".into()
        }

        fn build(
            &self,
            _service: &str,
            _account: &str,
            _modifiers: Option<&std::collections::HashMap<&str, &str>>,
        ) -> keyring_core::Result<Entry> {
            Err(Error::Invalid(
                "service".into(),
                "cannot contain the divider".into(),
            ))
        }

        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    #[test]
    fn an_entry_the_store_cannot_build_is_unavailable() {
        assert_eq!(read(&Refusing, TOKEN, ORIGIN), Err(Failure::Unavailable));
        assert_eq!(
            write(&Refusing, TOKEN, ORIGIN, "value"),
            Err(Failure::Unavailable)
        );
        assert_eq!(remove(&Refusing, TOKEN, ORIGIN), Err(Failure::Unavailable));
    }
}
