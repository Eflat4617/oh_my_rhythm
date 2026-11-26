//! What a push provider does for the provider-independent layer
//! (`push/mod.rs`): send one sealed payload to one phone's token, with a
//! priority and a time to live, and say how it went. FCM v1 is the one
//! provider now (`fcm.rs`); another (UnifiedPush) is another
//! implementation of [`Provider`], with no change above it.

use std::fmt;
use std::future::Future;
use std::pin::Pin;

/// How urgently the provider should deliver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    /// Wakes a sleeping phone (FCM `HIGH`).
    High,
    /// Waits for the phone's next wake (FCM `NORMAL`).
    Normal,
}

/// One message for one phone.
#[derive(Clone, Copy)]
pub struct Outgoing<'a> {
    /// The provider's token for the phone (FCM's registration token).
    pub token: &'a str,
    /// The payload sealed with the phone's push key
    /// (`rhythm_device_sync::push::seal`): nonce, ciphertext, tag.
    pub sealed: &'a [u8],
    pub priority: Priority,
    /// How long the provider keeps the message for a phone it cannot reach.
    pub ttl_seconds: u32,
}

impl fmt::Debug for Outgoing<'_> {
    /// The token stays out of debug output.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Outgoing")
            .field("sealed_bytes", &self.sealed.len())
            .field("priority", &self.priority)
            .field("ttl_seconds", &self.ttl_seconds)
            .finish_non_exhaustive()
    }
}

/// How a send went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// The provider took the message.
    Sent,
    /// The token no longer reaches an app (FCM `UNREGISTERED`, or a token of
    /// another sender): the registration is deleted.
    Gone,
    /// Try again later: the provider is busy or failing (429, 5xx, no
    /// connection). `after_ms` is the provider's own wait (`Retry-After`),
    /// if it gave one. Every message to the provider waits.
    Retry { after_ms: Option<i64> },
    /// The provider refused this message for good; the registration stays.
    Failed,
}

/// The future a send returns.
pub type Sending<'a> = Pin<Box<dyn Future<Output = Delivery> + Send + 'a>>;

/// A push provider.
pub trait Provider: Send + Sync + fmt::Debug {
    /// The name registrations give (`fcm`): a `push_word`.
    fn name(&self) -> &'static str;

    /// Sends one message. Never logs the token, the payload or a credential.
    fn send<'a>(&'a self, message: Outgoing<'a>) -> Sending<'a>;
}
