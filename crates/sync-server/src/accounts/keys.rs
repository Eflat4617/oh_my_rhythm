//! Where an account key goes once a device supplies it (PHASE8-PLAN §2.3
//! "열쇠 공급"). The supervisor checks the key against the account's key
//! commitment and hands it over without writing it anywhere; the account's
//! core process holds it in memory (`super::cores`, when `serve` is given
//! the core host). Without one, [`MemoryKeys`] holds it in this process's
//! memory. Either is what the status's `key: held|needed` reads.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;

use rhythm_device_sync::account::{AccountKey, KeyCommit};
use rhythm_device_sync::wire::core_link::Method;

/// The holder could not take the key now (the account's core is not
/// running): the device tries again later.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyUnavailable;

/// A server job for an account's core (`/v1/core/*`, `/v1/files/*`): what
/// the supervisor carries to it without reading it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoreJob {
    pub method: Method,
    /// The path with its query.
    pub path: String,
    /// The device that asked.
    pub device: String,
    pub body: Vec<u8>,
}

/// A core's answer to a [`CoreJob`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoreAnswer {
    pub status: u16,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
}

/// The account has no core to run the job now (none runs here, it is
/// starting, or it stopped before it answered).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JobUnavailable;

/// The answer to a job, once the core gives it.
pub type JobFuture = Pin<Box<dyn Future<Output = Result<CoreAnswer, JobUnavailable>> + Send>>;

/// Takes and drops account keys for the accounts' cores, and carries what
/// else of an account goes to its core: its sealed secrets and its server
/// jobs.
pub trait KeyHolder: Send + Sync + fmt::Debug {
    /// Takes the account's key, which matched `commit`, the account's key
    /// commitment. A key held for the account before is replaced.
    ///
    /// # Errors
    ///
    /// [`KeyUnavailable`] when the key cannot be held now.
    fn hand_over(
        &self,
        account: &str,
        commit: &KeyCommit,
        key: AccountKey,
    ) -> Result<(), KeyUnavailable>;

    /// Whether the account's key that `commit` names is held.
    fn holds(&self, account: &str, commit: &KeyCommit) -> bool;

    /// Drops the account's key: 서버에서 열쇠 지우기, an account turned off,
    /// an invitation redeemed with a new key.
    fn forget(&self, account: &str);

    /// An account may have changed: a device logged in or redeemed an
    /// invitation. The accounts' cores (`super::cores`) start one for an
    /// account that has none yet; memory keys need nothing.
    fn account_changed(&self, _account: &str) {}

    /// A device put or deleted the account's secret `name`: its core gets
    /// the secret as it is kept now. Memory keys need nothing.
    fn secret_changed(&self, _account: &str, _name: &str) {}

    /// Runs `job` on the account's core. Without cores, or while the
    /// account's core does not run, there is none to run it.
    fn job(&self, _account: &str, _job: CoreJob) -> JobFuture {
        Box::pin(async { Err(JobUnavailable) })
    }
}

/// Keys in this process's memory, cleared when dropped or forgotten.
#[derive(Default)]
pub struct MemoryKeys {
    keys: Mutex<HashMap<String, (KeyCommit, AccountKey)>>,
}

impl fmt::Debug for MemoryKeys {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("MemoryKeys(…)")
    }
}

impl MemoryKeys {
    fn keys(&self) -> std::sync::MutexGuard<'_, HashMap<String, (KeyCommit, AccountKey)>> {
        self.keys
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// How many accounts' keys are held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.keys().len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.keys().is_empty()
    }
}

impl KeyHolder for MemoryKeys {
    fn hand_over(
        &self,
        account: &str,
        commit: &KeyCommit,
        key: AccountKey,
    ) -> Result<(), KeyUnavailable> {
        self.keys().insert(account.to_owned(), (*commit, key));
        Ok(())
    }

    fn holds(&self, account: &str, commit: &KeyCommit) -> bool {
        self.keys()
            .get(account)
            .is_some_and(|(held, _)| held == commit)
    }

    fn forget(&self, account: &str) {
        self.keys().remove(account);
    }
}
