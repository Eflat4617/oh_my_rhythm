//! The Linux credential store (DECISIONS D78): Secret Service, the D-Bus
//! service `org.freedesktop.secrets` that GNOME Keyring and KWallet provide.
//! It keeps the eClass login (`archive/cybercampus/credentials.rs`), the AI
//! 도우미's keys (`assistant/keys.rs`) and the device sync token
//! (`device_sync/token.rs`), each under the service and account it has on
//! the other platforms, in the default collection (the login keyring), so
//! they outlive a restart and a reboot. As everywhere, a value is never in
//! SQLite, a backup, a log, an error or a command's answer.
//!
//! The app never asks the desktop to unlock a keyring: it reads and writes
//! only while the default collection is open, so no password prompt comes
//! from a background read. When no Secret Service answers on the session
//! bus, or its default collection is locked or missing, the store is closed
//! and says which ([`Closed::reason`]); nothing falls back to keyutils or a
//! file.
//!
//! Earlier Linux builds kept the AI 도우미's keys and the token in the
//! kernel's keyutils store, which forgets them at reboot. Such an item moves
//! into Secret Service the first time it is read ([`Earlier::Keyutils`]),
//! and is deleted from keyutils only once Secret Service holds it. Saving or
//! deleting the item deletes a keyutils copy too, so an old value never comes
//! back.
//!
//! The reading of both stores' answers and the move are tested against
//! keyring-core's mock store. In test builds the real stores open only inside
//! the isolated check (`credential_store_linux/secret_service_tests.rs`),
//! which runs on a private session bus with a throwaway keyring: no ordinary
//! test reaches the user's keyring or kernel keyrings.
use std::sync::{Arc, Mutex};

use keyring_core::{api::CredentialStoreApi, Entry, Error};

/// Why the store cannot be used now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Closed {
    /// No Secret Service answers on the session bus.
    Missing,
    /// The default collection is locked, or there is none.
    Locked,
}

impl Closed {
    /// What the settings show and the save commands refuse with.
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::Missing => crate::platform_support::SECRET_SERVICE_MISSING,
            Self::Locked => crate::platform_support::SECRET_SERVICE_LOCKED,
        }
    }
}

/// Why an item could not be read, written or deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failure {
    /// The store is closed.
    Closed(Closed),
    /// The store refused to read, write or delete the item.
    Failed,
}

/// Where an earlier build may have kept the item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Earlier {
    /// Nowhere: no Linux build could save the eClass login.
    Nowhere,
    /// The kernel's keyutils store: the AI 도우미's keys and the sync token.
    Keyutils,
}

/// Whether the store can be used now. It never prompts.
pub(crate) fn availability() -> Result<(), Closed> {
    let (connection, fresh) = connect()?;
    let state = open_state(&connection);
    if state != Err(Closed::Missing) {
        return state;
    }
    disconnect();
    if fresh {
        return state;
    }
    // A provider that restarted since the last call: one fresh connection.
    let (connection, _) = connect()?;
    let state = open_state(&connection);
    if state == Err(Closed::Missing) {
        disconnect();
    }
    state
}

/// The value kept for `service` and `account`, moved from keyutils first
/// when `earlier` says it may be there.
pub(crate) fn get(
    service: &str,
    account: &str,
    earlier: Earlier,
) -> Result<Option<String>, Failure> {
    let connection = opened()?;
    let keyutils = earlier_store(earlier);
    settled(read(
        connection.items.as_ref(),
        keyutils.as_deref().map(as_api),
        service,
        account,
    ))
}

pub(crate) fn set(
    service: &str,
    account: &str,
    value: &str,
    earlier: Earlier,
) -> Result<(), Failure> {
    let connection = opened()?;
    let keyutils = earlier_store(earlier);
    settled(write(
        connection.items.as_ref(),
        keyutils.as_deref().map(as_api),
        service,
        account,
        value,
    ))
}

/// Deletes the value of `service` and `account`; nothing kept is not an error.
pub(crate) fn delete(service: &str, account: &str, earlier: Earlier) -> Result<(), Failure> {
    let connection = opened()?;
    let keyutils = earlier_store(earlier);
    settled(remove(
        connection.items.as_ref(),
        keyutils.as_deref().map(as_api),
        service,
        account,
    ))
}

/// One connection to Secret Service: keyring-core's store for the items and
/// a plain session that reads whether the default collection is open.
struct Connection {
    items: Arc<zbus_secret_service_keyring_store::Store>,
    service: Mutex<secret_service::blocking::SecretService<'static>>,
}

static CONNECTION: Mutex<Option<Arc<Connection>>> = Mutex::new(None);

/// The connection, made when there is none (`true` then).
fn connect() -> Result<(Arc<Connection>, bool), Closed> {
    if !permitted() {
        return Err(Closed::Missing);
    }
    let mut cached = CONNECTION.lock().map_err(|_| Closed::Missing)?;
    if let Some(connection) = cached.as_ref() {
        return Ok((Arc::clone(connection), false));
    }
    let service =
        secret_service::blocking::SecretService::connect(secret_service::EncryptionType::Plain)
            .map_err(|_| Closed::Missing)?;
    let items = zbus_secret_service_keyring_store::Store::new().map_err(|_| Closed::Missing)?;
    let connection = Arc::new(Connection {
        items,
        service: Mutex::new(service),
    });
    *cached = Some(Arc::clone(&connection));
    Ok((connection, true))
}

/// Forgets the connection, so the next call makes a new one.
fn disconnect() {
    if let Ok(mut cached) = CONNECTION.lock() {
        *cached = None;
    }
}

/// Whether the default collection exists and is unlocked, read without
/// unlocking anything.
fn open_state(connection: &Connection) -> Result<(), Closed> {
    let service = connection.service.lock().map_err(|_| Closed::Missing)?;
    let state = match service.get_default_collection() {
        Ok(collection) => match collection.is_locked() {
            Ok(false) => Ok(()),
            Ok(true) => Err(Closed::Locked),
            Err(_) => Err(Closed::Missing),
        },
        Err(secret_service::Error::NoResult) => Err(Closed::Locked),
        Err(_) => Err(Closed::Missing),
    };
    state
}

/// The connection, once the default collection is open: the store's own
/// search and create unlock what is locked, which would prompt.
fn opened() -> Result<Arc<Connection>, Failure> {
    availability().map_err(Failure::Closed)?;
    connect()
        .map(|(connection, _)| connection)
        .map_err(Failure::Closed)
}

/// A failed call may be a connection the provider dropped: the next call
/// connects again.
fn settled<T>(result: Result<T, Failure>) -> Result<T, Failure> {
    if result.is_err() {
        disconnect();
    }
    result
}

fn earlier_store(earlier: Earlier) -> Option<Arc<linux_keyutils_keyring_store::Store>> {
    match earlier {
        Earlier::Keyutils if permitted() => linux_keyutils_keyring_store::Store::new().ok(),
        _ => None,
    }
}

fn as_api(store: &linux_keyutils_keyring_store::Store) -> &dyn CredentialStoreApi {
    store
}

/// Test builds reach the real stores only inside the isolated check, which
/// sets this variable on its private session bus.
#[cfg(test)]
pub(crate) const ISOLATED_CHECK: &str = "RHYTHM_SECRET_SERVICE_CHECK";

#[cfg(test)]
fn permitted() -> bool {
    std::env::var_os(ISOLATED_CHECK).is_some()
}

#[cfg(not(test))]
fn permitted() -> bool {
    true
}

fn entry(store: &dyn CredentialStoreApi, service: &str, account: &str) -> Result<Entry, Failure> {
    store
        .build(service, account, None)
        .map_err(|_| Failure::Failed)
}

/// The value one store keeps; an empty value reads as none, as elsewhere.
fn value(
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

fn read(
    store: &dyn CredentialStoreApi,
    earlier: Option<&dyn CredentialStoreApi>,
    service: &str,
    account: &str,
) -> Result<Option<String>, Failure> {
    if let Some(value) = value(store, service, account)? {
        return Ok(Some(value));
    }
    // Nothing to move when keyutils has nothing or cannot be read.
    let Some(earlier) = earlier else {
        return Ok(None);
    };
    let Ok(Some(moving)) = value(earlier, service, account) else {
        return Ok(None);
    };
    // Kept here first: when that fails the keyutils item stays for the next read.
    entry(store, service, account)?
        .set_password(&moving)
        .map_err(|_| Failure::Failed)?;
    let _ = remove_earlier(earlier, service, account);
    Ok(Some(moving))
}

fn write(
    store: &dyn CredentialStoreApi,
    earlier: Option<&dyn CredentialStoreApi>,
    service: &str,
    account: &str,
    value: &str,
) -> Result<(), Failure> {
    entry(store, service, account)?
        .set_password(value)
        .map_err(|_| Failure::Failed)?;
    // A keyutils copy would come back once this value is deleted.
    if let Some(earlier) = earlier {
        let _ = remove_earlier(earlier, service, account);
    }
    Ok(())
}

fn remove(
    store: &dyn CredentialStoreApi,
    earlier: Option<&dyn CredentialStoreApi>,
    service: &str,
    account: &str,
) -> Result<(), Failure> {
    remove_one(store, service, account)?;
    match earlier {
        Some(earlier) => remove_earlier(earlier, service, account),
        None => Ok(()),
    }
}

fn remove_one(store: &dyn CredentialStoreApi, service: &str, account: &str) -> Result<(), Failure> {
    match entry(store, service, account)?.delete_credential() {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(_) => Err(Failure::Failed),
    }
}

/// Keyutils without a session keyring holds nothing to delete.
fn remove_earlier(
    earlier: &dyn CredentialStoreApi,
    service: &str,
    account: &str,
) -> Result<(), Failure> {
    let Ok(entry) = earlier.build(service, account, None) else {
        return Ok(());
    };
    match entry.delete_credential() {
        Ok(()) | Err(Error::NoEntry) => Ok(()),
        Err(_) => Err(Failure::Failed),
    }
}

#[cfg(test)]
mod secret_service_tests;
#[cfg(test)]
mod tests;
