//! The reading of Secret Service's and keyutils' answers and the move between
//! them, against keyring-core's mock store (one for each).
use std::sync::Arc;

use keyring_core::{mock, Error};

use super::*;

const KEY: &str = crate::assistant::keys::KEY_SERVICE;
const TOKEN: &str = crate::device_sync::token::TOKEN_SERVICE;
const ORIGIN: &str = "https://sync.example";

fn stores() -> (Arc<mock::Store>, Arc<mock::Store>) {
    (mock::Store::new().unwrap(), mock::Store::new().unwrap())
}

fn fail_next(store: &mock::Store, service: &str, account: &str, error: Error) {
    let entry = entry(store, service, account).unwrap();
    let cred: &mock::Cred = entry.as_any().downcast_ref().unwrap();
    cred.set_error(error);
}

fn kept(store: &mock::Store, service: &str, account: &str) -> Option<String> {
    value(store, service, account).unwrap()
}

#[test]
fn a_value_is_kept_per_service_and_account_until_deleted() {
    let (store, _) = stores();
    assert_eq!(read(&*store, None, TOKEN, ORIGIN), Ok(None));
    write(&*store, None, TOKEN, ORIGIN, "synthetic-token").unwrap();
    assert_eq!(
        read(&*store, None, TOKEN, ORIGIN),
        Ok(Some("synthetic-token".into()))
    );
    // The token and an AI key of one origin are different items.
    assert_eq!(read(&*store, None, KEY, ORIGIN), Ok(None));
    assert_eq!(
        read(&*store, None, TOKEN, "https://other.example"),
        Ok(None)
    );
    write(&*store, None, TOKEN, ORIGIN, "replaced").unwrap();
    assert_eq!(kept(&store, TOKEN, ORIGIN), Some("replaced".into()));
    remove(&*store, None, TOKEN, ORIGIN).unwrap();
    assert_eq!(read(&*store, None, TOKEN, ORIGIN), Ok(None));
    // Deleting what is not kept is not an error.
    remove(&*store, None, TOKEN, ORIGIN).unwrap();
    // An empty value reads as none.
    write(&*store, None, KEY, ORIGIN, "").unwrap();
    assert_eq!(read(&*store, None, KEY, ORIGIN), Ok(None));
}

#[test]
fn a_keyutils_item_moves_on_its_first_read_and_leaves_keyutils() {
    let (store, keyutils) = stores();
    write(&*keyutils, None, KEY, ORIGIN, "sk-synthetic-earlier").unwrap();
    write(&*keyutils, None, TOKEN, ORIGIN, "synthetic-token").unwrap();
    assert_eq!(
        read(&*store, Some(&*keyutils), KEY, ORIGIN),
        Ok(Some("sk-synthetic-earlier".into()))
    );
    assert_eq!(
        kept(&store, KEY, ORIGIN),
        Some("sk-synthetic-earlier".into())
    );
    assert_eq!(kept(&keyutils, KEY, ORIGIN), None);
    // Only the item read moved; the next read comes from Secret Service.
    assert_eq!(
        kept(&keyutils, TOKEN, ORIGIN),
        Some("synthetic-token".into())
    );
    assert_eq!(
        read(&*store, Some(&*keyutils), KEY, ORIGIN),
        Ok(Some("sk-synthetic-earlier".into()))
    );
    // Without `Earlier::Keyutils` (the eClass login) keyutils is not read.
    assert_eq!(read(&*store, None, TOKEN, ORIGIN), Ok(None));
    assert_eq!(
        kept(&keyutils, TOKEN, ORIGIN),
        Some("synthetic-token".into())
    );
}

#[test]
fn a_failed_move_keeps_the_keyutils_item_for_the_next_read() {
    let (store, keyutils) = stores();
    write(&*keyutils, None, TOKEN, ORIGIN, "synthetic-token").unwrap();
    // Secret Service reads as empty and refuses the write.
    let refusing = RefusingWrites(Arc::clone(&store));
    assert_eq!(
        read(&refusing, Some(&*keyutils), TOKEN, ORIGIN),
        Err(Failure::Failed)
    );
    assert_eq!(
        kept(&keyutils, TOKEN, ORIGIN),
        Some("synthetic-token".into())
    );
    assert_eq!(kept(&store, TOKEN, ORIGIN), None);
    // The next read with a store that writes moves it.
    assert_eq!(
        read(&*store, Some(&*keyutils), TOKEN, ORIGIN),
        Ok(Some("synthetic-token".into()))
    );
    assert_eq!(kept(&store, TOKEN, ORIGIN), Some("synthetic-token".into()));
    assert_eq!(kept(&keyutils, TOKEN, ORIGIN), None);
}

#[test]
fn an_unreadable_keyutils_has_nothing_to_move() {
    let (store, keyutils) = stores();
    write(&*keyutils, None, KEY, ORIGIN, "sk-synthetic-earlier").unwrap();
    fail_next(
        &keyutils,
        KEY,
        ORIGIN,
        Error::PlatformFailure("refused".into()),
    );
    assert_eq!(read(&*store, Some(&*keyutils), KEY, ORIGIN), Ok(None));
    assert_eq!(
        kept(&keyutils, KEY, ORIGIN),
        Some("sk-synthetic-earlier".into())
    );
    // No session keyring at all: nothing either.
    assert_eq!(read(&*store, Some(&Refusing), KEY, ORIGIN), Ok(None));
    assert_eq!(kept(&store, KEY, ORIGIN), None);
}

#[test]
fn a_value_in_secret_service_wins_and_saving_deletes_the_keyutils_copy() {
    let (store, keyutils) = stores();
    write(&*store, None, KEY, ORIGIN, "sk-synthetic-now").unwrap();
    write(&*keyutils, None, KEY, ORIGIN, "sk-synthetic-earlier").unwrap();
    assert_eq!(
        read(&*store, Some(&*keyutils), KEY, ORIGIN),
        Ok(Some("sk-synthetic-now".into()))
    );
    write(&*store, Some(&*keyutils), KEY, ORIGIN, "sk-synthetic-new").unwrap();
    assert_eq!(kept(&keyutils, KEY, ORIGIN), None);
    // So deleting the saved key leaves nothing to come back.
    remove(&*store, Some(&*keyutils), KEY, ORIGIN).unwrap();
    assert_eq!(read(&*store, Some(&*keyutils), KEY, ORIGIN), Ok(None));
}

#[test]
fn deleting_deletes_the_keyutils_copy_too() {
    let (store, keyutils) = stores();
    write(&*keyutils, None, TOKEN, ORIGIN, "synthetic-token").unwrap();
    // Never read, so never moved: disconnecting still removes it.
    remove(&*store, Some(&*keyutils), TOKEN, ORIGIN).unwrap();
    assert_eq!(kept(&keyutils, TOKEN, ORIGIN), None);
    assert_eq!(read(&*store, Some(&*keyutils), TOKEN, ORIGIN), Ok(None));
    // A keyutils that refuses the delete fails it; one without a session
    // keyring holds nothing to delete.
    write(&*keyutils, None, TOKEN, ORIGIN, "synthetic-token").unwrap();
    fail_next(
        &keyutils,
        TOKEN,
        ORIGIN,
        Error::PlatformFailure("refused".into()),
    );
    assert_eq!(
        remove(&*store, Some(&*keyutils), TOKEN, ORIGIN),
        Err(Failure::Failed)
    );
    assert_eq!(remove(&*store, Some(&Refusing), TOKEN, ORIGIN), Ok(()));
}

#[test]
fn a_refusal_of_secret_service_is_a_failure_and_keeps_the_value() {
    let (store, keyutils) = stores();
    write(&*store, None, TOKEN, ORIGIN, "kept").unwrap();
    for error in [
        Error::PlatformFailure("refused".into()),
        Error::NoStorageAccess("locked".into()),
        Error::BadEncoding(vec![0xff]),
    ] {
        fail_next(&store, TOKEN, ORIGIN, error);
        assert_eq!(
            read(&*store, Some(&*keyutils), TOKEN, ORIGIN),
            Err(Failure::Failed)
        );
    }
    fail_next(
        &store,
        TOKEN,
        ORIGIN,
        Error::NoStorageAccess("locked".into()),
    );
    assert_eq!(
        write(&*store, None, TOKEN, ORIGIN, "new"),
        Err(Failure::Failed)
    );
    fail_next(
        &store,
        TOKEN,
        ORIGIN,
        Error::PlatformFailure("refused".into()),
    );
    assert_eq!(remove(&*store, None, TOKEN, ORIGIN), Err(Failure::Failed));
    assert_eq!(kept(&store, TOKEN, ORIGIN), Some("kept".into()));
    // An entry the store cannot build is a failure too.
    assert_eq!(read(&Refusing, None, TOKEN, ORIGIN), Err(Failure::Failed));
    assert_eq!(
        write(&Refusing, None, TOKEN, ORIGIN, "v"),
        Err(Failure::Failed)
    );
}

#[test]
fn ordinary_tests_never_open_the_real_stores() {
    assert!(std::env::var_os(ISOLATED_CHECK).is_none());
    assert_eq!(availability(), Err(Closed::Missing));
    assert!(earlier_store(Earlier::Keyutils).is_none());
    assert_eq!(
        get(KEY, ORIGIN, Earlier::Keyutils),
        Err(Failure::Closed(Closed::Missing))
    );
    assert_eq!(
        set(KEY, ORIGIN, "sk-synthetic", Earlier::Keyutils),
        Err(Failure::Closed(Closed::Missing))
    );
    assert_eq!(
        delete(KEY, ORIGIN, Earlier::Keyutils),
        Err(Failure::Closed(Closed::Missing))
    );
}

#[test]
fn each_closed_store_says_why_with_the_settings_sentence() {
    assert_eq!(
        Closed::Missing.reason(),
        crate::platform_support::SECRET_SERVICE_MISSING
    );
    assert_eq!(
        Closed::Locked.reason(),
        crate::platform_support::SECRET_SERVICE_LOCKED
    );
    assert_ne!(Closed::Missing.reason(), Closed::Locked.reason());
}

/// A store that refuses every entry, as keyutils does without a session keyring.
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
        Err(Error::NoStorageAccess("no session keyring".into()))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// Secret Service that reads as the mock store does and refuses every write.
struct RefusingWrites(Arc<mock::Store>);

impl CredentialStoreApi for RefusingWrites {
    fn vendor(&self) -> String {
        "refusing writes".into()
    }

    fn id(&self) -> String {
        "refusing writes".into()
    }

    fn build(
        &self,
        service: &str,
        account: &str,
        modifiers: Option<&std::collections::HashMap<&str, &str>>,
    ) -> keyring_core::Result<Entry> {
        let entry = self.0.build(service, account, modifiers)?;
        Ok(Entry::new_with_credential(Arc::new(WriteRefused(entry))))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

struct WriteRefused(Entry);

impl keyring_core::api::CredentialApi for WriteRefused {
    fn set_secret(&self, _secret: &[u8]) -> keyring_core::Result<()> {
        Err(Error::NoStorageAccess("locked".into()))
    }

    fn get_secret(&self) -> keyring_core::Result<Vec<u8>> {
        self.0.get_secret()
    }

    fn delete_credential(&self) -> keyring_core::Result<()> {
        self.0.delete_credential()
    }

    fn get_credential(&self) -> keyring_core::Result<Option<Arc<keyring_core::Credential>>> {
        Ok(None)
    }

    fn get_specifiers(&self) -> Option<(String, String)> {
        None
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
