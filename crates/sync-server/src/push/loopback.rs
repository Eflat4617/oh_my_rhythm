//! The end-to-end test's push provider (feature `test-push`, never in a
//! release build): in place of FCM it hands each sealed message to a plain
//! HTTP endpoint on loopback, named by `RHYTHM_SYNC_TEST_PUSH`, as
//! `{"token", "sealed" (base64url, no padding), "priority", "ttl_seconds"}`,
//! so a real supervisor and core can be watched sending a phone its
//! notifications without Google. It takes the name `fcm`, which phones
//! register with. Everything above it (registrations, sealing, quiet hours,
//! the rate limit, dedupe) is the supervisor's own.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use super::provider::{Delivery, Outgoing, Priority, Provider, Sending};

/// Sends to a test's endpoint on loopback.
#[derive(Debug)]
pub struct Loopback {
    client: reqwest::Client,
    url: String,
}

impl Loopback {
    /// The provider for `url`, which must be plain HTTP to a loopback
    /// address.
    ///
    /// # Errors
    ///
    /// For any other address, or a client that cannot be made.
    pub fn new(url: &str) -> Result<Self, &'static str> {
        if !super::fcm::loopback_http(url) {
            return Err("a test's push endpoint is plain HTTP on loopback only");
        }
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|_| "the test's push client")?;
        Ok(Self {
            client,
            url: url.to_owned(),
        })
    }
}

impl Provider for Loopback {
    fn name(&self) -> &'static str {
        "fcm"
    }

    fn send<'a>(&'a self, message: Outgoing<'a>) -> Sending<'a> {
        let body = serde_json::json!({
            "token": message.token,
            "sealed": URL_SAFE_NO_PAD.encode(message.sealed),
            "priority": match message.priority {
                Priority::High => "high",
                Priority::Normal => "normal",
            },
            "ttl_seconds": message.ttl_seconds,
        });
        let body = serde_json::to_vec(&body).unwrap_or_default();
        Box::pin(async move {
            let sent = self
                .client
                .post(&self.url)
                .header("content-type", "application/json")
                .body(body)
                .send()
                .await;
            match sent {
                Ok(response) if response.status().is_success() => Delivery::Sent,
                Ok(response) if response.status().as_u16() == 404 => Delivery::Gone,
                _ => Delivery::Retry { after_ms: None },
            }
        })
    }
}
