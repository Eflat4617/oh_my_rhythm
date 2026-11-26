//! The shared embedding's messages (PHASE8-PLAN §2.7, DECISIONS D89).
//!
//! A server runs one embedding model for every account: the supervisor
//! keeps one `llama-server` and the accounts' cores send it batches of
//! notices over their links. The core sends [`super::FromCore::Embed`] with
//! an [`EmbedRequest`] as the frame's body; the supervisor answers with
//! [`super::ToCore::Answer`] (status 200) and an [`EmbedAnswer`] as the body.
//!
//! The supervisor builds the classifier's input from each notice
//! (`rhythm_embed::input`: the instruction, the title and the first 1,000
//! characters of the body), embeds it, and scores it against the category
//! prototypes of the contract the request names: a core of another contract
//! is refused rather than given classes it would read differently.

use serde::{Deserialize, Serialize};

use crate::Error;

/// The most notices one request carries.
pub const MAX_EMBED_NOTICES: usize = 4;
/// The largest request body, in bytes. The classifier reads a notice's
/// title and its first 1,000 characters, so a core sends no more.
pub const MAX_EMBED_REQUEST_BYTES: usize = 64 * 1024;

/// One notice to embed: its title and (the start of) its body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbedNotice {
    pub title: String,
    pub body: String,
}

/// A batch of notices for the shared embedding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbedRequest {
    /// The classification contract the core stores classes under
    /// (`rhythm_embed::config_hash`).
    pub config_hash: String,
    pub notices: Vec<EmbedNotice>,
}

impl EmbedRequest {
    /// Reads a request's body: at most [`MAX_EMBED_REQUEST_BYTES`], one to
    /// [`MAX_EMBED_NOTICES`] notices, each with a title or a body, and a
    /// config hash of 64 lowercase hex digits.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidMessage`] for anything else.
    pub fn parse(body: &[u8]) -> Result<Self, Error> {
        if body.len() > MAX_EMBED_REQUEST_BYTES {
            return Err(Error::InvalidMessage(
                "an embedding request over its limit".into(),
            ));
        }
        let request: Self = serde_json::from_slice(body)
            .map_err(|error| Error::InvalidMessage(error.to_string()))?;
        let hex = request.config_hash.len() == 64
            && request
                .config_hash
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
        if !hex {
            return Err(Error::InvalidMessage(
                "an embedding request's config hash is not 64 hex digits".into(),
            ));
        }
        if request.notices.is_empty() || request.notices.len() > MAX_EMBED_NOTICES {
            return Err(Error::InvalidMessage(format!(
                "an embedding request carries 1 to {MAX_EMBED_NOTICES} notices"
            )));
        }
        if request
            .notices
            .iter()
            .any(|notice| notice.title.trim().is_empty() && notice.body.trim().is_empty())
        {
            return Err(Error::InvalidMessage(
                "an embedding request carries an empty notice".into(),
            ));
        }
        Ok(request)
    }

    /// The request as a frame's body.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidMessage`] when it does not serialize.
    pub fn to_body(&self) -> Result<Vec<u8>, Error> {
        serde_json::to_vec(self).map_err(|error| Error::InvalidMessage(error.to_string()))
    }
}

/// One notice's vector and class, as the app's local classifier stores
/// them (`notice_classifications`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EmbeddedNotice {
    /// Unit length.
    pub vector: Vec<f32>,
    /// One of `rhythm_embed::CATEGORIES`; `기타` when `low_confidence`.
    pub category: String,
    pub score: f32,
    pub margin: f32,
    pub low_confidence: bool,
}

/// Why the shared embedding did not embed a batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmbedUnavailable {
    /// The server runs no embedding (`serve` without `--llama`).
    NoEngine,
    /// The model file is not installed, or does not match its pin: notices
    /// are not classified until the operator installs it.
    NoModel,
    /// The account already has the most batches waiting: ask again once
    /// one is answered.
    Busy,
    /// The engine failed (it is stopped and started afresh); ask again
    /// after `retry_after_ms`.
    Failed,
    /// The request names another classification contract.
    ConfigMismatch,
    /// The request does not read.
    Invalid,
    /// The server is stopping.
    Stopping,
}

impl EmbedUnavailable {
    /// The reason's name in the wire and the logs.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoEngine => "no_engine",
            Self::NoModel => "no_model",
            Self::Busy => "busy",
            Self::Failed => "failed",
            Self::ConfigMismatch => "config_mismatch",
            Self::Invalid => "invalid",
            Self::Stopping => "stopping",
        }
    }
}

/// The supervisor's answer to an [`EmbedRequest`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum EmbedAnswer {
    /// Every notice, in the request's order.
    Embedded {
        /// The model file's SHA-256: the classes' model identity.
        model: String,
        config_hash: String,
        notices: Vec<EmbeddedNotice>,
    },
    /// Nothing was embedded.
    Unavailable {
        reason: EmbedUnavailable,
        /// When to ask again, for [`EmbedUnavailable::Failed`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_after_ms: Option<u64>,
    },
}

impl EmbedAnswer {
    #[must_use]
    pub fn unavailable(reason: EmbedUnavailable) -> Self {
        Self::Unavailable {
            reason,
            retry_after_ms: None,
        }
    }

    /// Reads an answer's body.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidMessage`] for one that does not read.
    pub fn parse(body: &[u8]) -> Result<Self, Error> {
        serde_json::from_slice(body).map_err(|error| Error::InvalidMessage(error.to_string()))
    }

    /// The answer as a frame's body.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidMessage`] when it does not serialize.
    pub fn to_body(&self) -> Result<Vec<u8>, Error> {
        serde_json::to_vec(self).map_err(|error| Error::InvalidMessage(error.to_string()))
    }

    /// The outcome's name for the logs: `embedded` or the reason.
    #[must_use]
    pub fn outcome(&self) -> &'static str {
        match self {
            Self::Embedded { .. } => "embedded",
            Self::Unavailable { reason, .. } => reason.as_str(),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn request(notices: usize) -> serde_json::Value {
        serde_json::json!({
            "config_hash": "ab".repeat(32),
            "notices": vec![serde_json::json!({"title": "장학금 안내", "body": "본문"}); notices],
        })
    }

    #[test]
    fn requests_are_bounded() {
        let read = |value: &serde_json::Value| EmbedRequest::parse(value.to_string().as_bytes());
        let parsed = read(&request(4)).unwrap();
        assert_eq!(parsed.notices.len(), 4);
        assert_eq!(
            EmbedRequest::parse(&parsed.to_body().unwrap()).unwrap(),
            parsed
        );
        assert_eq!(parsed.notices[0].title, "장학금 안내");
        for invalid in [
            request(0),
            request(MAX_EMBED_NOTICES + 1),
            serde_json::json!({"config_hash": "AB".repeat(32), "notices": [{"title": "a", "body": ""}]}),
            serde_json::json!({"config_hash": "ab", "notices": [{"title": "a", "body": ""}]}),
            serde_json::json!({"config_hash": "ab".repeat(32), "notices": [{"title": " ", "body": "\n"}]}),
            serde_json::json!({"config_hash": "ab".repeat(32)}),
        ] {
            assert!(read(&invalid).is_err(), "{invalid}");
        }
        let long = serde_json::json!({
            "config_hash": "ab".repeat(32),
            "notices": [{"title": "a", "body": "가".repeat(MAX_EMBED_REQUEST_BYTES / 3)}],
        });
        assert!(read(&long).is_err());
        // A title alone or a body alone is a notice.
        let one = serde_json::json!({"config_hash": "ab".repeat(32), "notices": [{"title": "", "body": "본문"}]});
        assert!(read(&one).is_ok());
    }

    #[test]
    fn answers_have_fixed_forms() {
        let embedded = EmbedAnswer::Embedded {
            model: "06".repeat(32),
            config_hash: "ab".repeat(32),
            notices: vec![EmbeddedNotice {
                vector: vec![0.6, 0.8],
                category: "장학".into(),
                score: 0.75,
                margin: 0.125,
                low_confidence: false,
            }],
        };
        let text = serde_json::to_string(&embedded).unwrap();
        assert_eq!(
            text,
            format!(
                "{{\"outcome\":\"embedded\",\"model\":\"{}\",\"config_hash\":\"{}\",\"notices\":[{{\"vector\":[0.6,0.8],\"category\":\"장학\",\"score\":0.75,\"margin\":0.125,\"low_confidence\":false}}]}}",
                "06".repeat(32),
                "ab".repeat(32)
            )
        );
        assert_eq!(
            serde_json::from_str::<EmbedAnswer>(&text).unwrap(),
            embedded
        );
        assert_eq!(embedded.outcome(), "embedded");
        let busy = EmbedAnswer::unavailable(EmbedUnavailable::Busy);
        assert_eq!(
            serde_json::to_string(&busy).unwrap(),
            "{\"outcome\":\"unavailable\",\"reason\":\"busy\"}"
        );
        let failed = EmbedAnswer::Unavailable {
            reason: EmbedUnavailable::Failed,
            retry_after_ms: Some(30_000),
        };
        let text = serde_json::to_string(&failed).unwrap();
        assert_eq!(
            text,
            "{\"outcome\":\"unavailable\",\"reason\":\"failed\",\"retry_after_ms\":30000}"
        );
        assert_eq!(serde_json::from_str::<EmbedAnswer>(&text).unwrap(), failed);
        for reason in [
            EmbedUnavailable::NoEngine,
            EmbedUnavailable::NoModel,
            EmbedUnavailable::Busy,
            EmbedUnavailable::Failed,
            EmbedUnavailable::ConfigMismatch,
            EmbedUnavailable::Invalid,
            EmbedUnavailable::Stopping,
        ] {
            assert_eq!(
                serde_json::to_value(reason).unwrap(),
                serde_json::Value::from(reason.as_str())
            );
            assert_eq!(EmbedAnswer::unavailable(reason).outcome(), reason.as_str());
        }
    }
}
