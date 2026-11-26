//! Where a vault keeps its secrets when this device's OS credential store is
//! not the place (PHASE8-PLAN §2.1, §2.3). A server's core (K2) keeps the
//! account's secrets in memory, unlocked by the account key the account's
//! devices supply, and builds its vaults with `held`. The app never does:
//! its vaults stay `native()` and this exists only in the headless build
//! and tests.
use std::sync::Arc;

/// What a secret is, for the store that holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum SecretKind {
    /// The eClass login (one per profile).
    CybercampusLogin,
    /// The AI 도우미's key for an origin.
    ApiKey,
    /// Device sync's token for a server origin.
    SyncToken,
}

/// A store of secrets by kind and name. Errors are for the log; the vaults
/// answer with their own sentences.
pub(crate) trait SecretStore: Send + Sync + 'static {
    /// Whether secrets can be read and kept now, or why not (the account key
    /// has not been supplied yet, say).
    fn availability(&self) -> Result<(), &'static str>;
    fn get(&self, kind: SecretKind, name: &str) -> Result<Option<String>, String>;
    fn set(&self, kind: SecretKind, name: &str, value: &str) -> Result<(), String>;
    /// Nothing kept under the name is not an error.
    fn delete(&self, kind: SecretKind, name: &str) -> Result<(), String>;
}

/// The store the vaults of one core share.
pub(crate) type SharedSecrets = Arc<dyn SecretStore>;

#[cfg(test)]
mod tests {
    use super::{testing::Memory, SecretKind, SharedSecrets};
    use crate::{
        archive::cybercampus::credentials::{Credentials, Vault},
        assistant::keys::{ApiKey, KeyError, KeyVault},
        device_sync::token::{Token, TokenError, TokenVault},
    };
    use std::sync::Arc;

    const CLOSED: &str = "열쇠를 기다리는 중";

    #[test]
    fn held_vaults_keep_each_secret_in_the_store_and_say_why_when_it_is_closed() {
        let memory = Arc::new(Memory::default());
        *memory.closed.lock().unwrap() = Some(CLOSED);
        let secrets: SharedSecrets = memory.clone();
        let login = Vault::held(secrets.clone());
        let keys = KeyVault::held(secrets.clone());
        let tokens = TokenVault::held(secrets);
        let origin = "https://opencode.ai";
        let server = "https://sync.example";

        // Closed: nothing is read or kept, and the reason is the store's.
        assert_eq!(login.availability(), Err(CLOSED));
        assert!(login.load().is_err());
        assert!(!keys.available());
        assert_eq!(keys.closed_reason(), Some(CLOSED));
        assert!(matches!(keys.load(origin), Err(KeyError::Unavailable)));
        assert!(!tokens.available());
        assert_eq!(tokens.closed_reason(), Some(CLOSED));
        assert!(matches!(tokens.load(server), Err(TokenError::Unavailable)));

        *memory.closed.lock().unwrap() = None;
        let credentials = Credentials::new("20261234", "fake-password").unwrap();
        login.save(&credentials).unwrap();
        keys.save(origin, &ApiKey::parse("sk-fake-key-0123456789").unwrap())
            .unwrap();
        let token = Token::parse(&"a".repeat(64)).unwrap();
        tokens.save(server, &token).unwrap();
        assert_eq!(
            login
                .load()
                .unwrap()
                .map(|credentials| credentials.id.clone()),
            Some("20261234".to_string())
        );
        assert_eq!(
            keys.load(origin)
                .unwrap()
                .map(|key| key.expose().to_owned()),
            Some("sk-fake-key-0123456789".to_string())
        );
        assert_eq!(
            tokens
                .load(server)
                .unwrap()
                .map(|token| token.expose().to_owned()),
            Some("a".repeat(64))
        );
        // Each kind has its own names in the store.
        let kinds = memory
            .secrets
            .lock()
            .unwrap()
            .keys()
            .map(|(kind, _)| *kind)
            .collect::<Vec<_>>();
        assert_eq!(
            kinds,
            [
                SecretKind::CybercampusLogin,
                SecretKind::ApiKey,
                SecretKind::SyncToken
            ]
        );

        login.clear().unwrap();
        keys.delete(origin).unwrap();
        tokens.delete(server).unwrap();
        assert!(memory.secrets.lock().unwrap().is_empty());
        assert_eq!(login.load().unwrap().map(|c| c.id.clone()), None);
        assert!(keys.load(origin).unwrap().is_none());
        assert!(tokens.load(server).unwrap().is_none());
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::{SecretKind, SecretStore};
    use std::{collections::BTreeMap, sync::Mutex};

    /// Secrets in memory, closed with a reason until opened.
    #[derive(Default)]
    pub(crate) struct Memory {
        pub(crate) closed: Mutex<Option<&'static str>>,
        pub(crate) secrets: Mutex<BTreeMap<(SecretKind, String), String>>,
    }

    impl SecretStore for Memory {
        fn availability(&self) -> Result<(), &'static str> {
            match *self.closed.lock().unwrap() {
                Some(reason) => Err(reason),
                None => Ok(()),
            }
        }
        fn get(&self, kind: SecretKind, name: &str) -> Result<Option<String>, String> {
            self.availability()?;
            Ok(self
                .secrets
                .lock()
                .unwrap()
                .get(&(kind, name.to_owned()))
                .cloned())
        }
        fn set(&self, kind: SecretKind, name: &str, value: &str) -> Result<(), String> {
            self.availability()?;
            self.secrets
                .lock()
                .unwrap()
                .insert((kind, name.to_owned()), value.to_owned());
            Ok(())
        }
        fn delete(&self, kind: SecretKind, name: &str) -> Result<(), String> {
            self.availability()?;
            self.secrets
                .lock()
                .unwrap()
                .remove(&(kind, name.to_owned()));
            Ok(())
        }
    }
}
