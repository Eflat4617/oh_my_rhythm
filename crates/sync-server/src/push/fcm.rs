//! FCM v1, the push provider (PHASE8-PLAN §2.6, DECISIONS D88): the
//! operator's service account signs an RS256 JWT, Google's OAuth token
//! endpoint trades it for an access token of the `firebase.messaging`
//! scope (reused for 55 minutes, refreshed sooner when FCM says it no longer
//! works), and `messages:send` carries a data message whose only content is
//! the sealed payload. The two hosts are the only ones it reaches
//! (`oauth2.googleapis.com`, `fcm.googleapis.com`), over HTTPS with Rustls
//! and the WebPKI roots, following no redirect and no proxy.
//!
//! The service account file is a secret: outside the data directory (so
//! backups never carry it), readable by its owner only (0600 or 0400), never
//! logged or repeated in an error; systemd's `LoadCredential` does not fit
//! (`crate::ai`). A test points the provider at a loopback server instead
//! ([`Fcm::with_endpoints`]).

use std::fmt;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use serde::Deserialize;
use zeroize::{Zeroize as _, Zeroizing};

use super::provider::{Delivery, Outgoing, Priority, Provider, Sending};
use crate::files;
use crate::system::Clock;

/// Google's OAuth token endpoint, the JWT's audience.
pub const TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
/// FCM's origin.
pub const SEND_ORIGIN: &str = "https://fcm.googleapis.com";
/// The scope the access token is asked for.
pub const SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";
/// How long an access token is used (Google gives an hour).
pub const TOKEN_REUSE_MS: i64 = 55 * 60 * 1000;
/// The largest service account file read.
pub const MAX_SERVICE_ACCOUNT_BYTES: u64 = 64 * 1024;
/// The largest answer read from Google.
const MAX_ANSWER_BYTES: usize = 64 * 1024;
const JWT_LIFETIME_S: i64 = 60 * 60;

/// Why the service account file cannot be used. No variant carries the
/// file's contents.
#[derive(Debug)]
pub enum ServiceAccountError {
    Missing(PathBuf),
    /// Others than its owner may read the file (Unix mode bits).
    Permissions(u32),
    /// The file is inside the data directory, where backups would carry it.
    InsideDataDir,
    TooLarge(u64),
    /// Not a service account's JSON, or this field is missing or malformed.
    Malformed(&'static str),
    /// The private key is not a PKCS#8 RSA key of 2048 bits or more.
    Key,
    Io(std::io::ErrorKind),
}

impl fmt::Display for ServiceAccountError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(path) => write!(formatter, "no service account file at {}", path.display()),
            Self::Permissions(mode) => write!(
                formatter,
                "the service account file's mode is {mode:04o}: others than its owner may read it; \
                 make it 0600 or 0400"
            ),
            Self::InsideDataDir => formatter.write_str(
                "the service account file must be outside the data directory, so backups never carry it",
            ),
            Self::TooLarge(size) => write!(
                formatter,
                "the service account file holds {size} bytes, more than a service account's"
            ),
            Self::Malformed(field) => write!(
                formatter,
                "the file is not a Firebase service account's JSON key ({field})"
            ),
            Self::Key => formatter.write_str(
                "the service account's private key is not an RSA key in PKCS#8 PEM of 2048 bits or more",
            ),
            Self::Io(kind) => write!(formatter, "service account file error: {kind}"),
        }
    }
}

impl std::error::Error for ServiceAccountError {}

impl ServiceAccountError {
    /// A name for logs, free of paths.
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::Missing(_) => "missing",
            Self::Permissions(_) => "permissions",
            Self::InsideDataDir => "inside the data directory",
            Self::TooLarge(_) => "size",
            Self::Malformed(_) => "malformed",
            Self::Key => "key",
            Self::Io(_) => "file",
        }
    }
}

/// The fields of a service account's JSON key that are used.
#[derive(Deserialize)]
struct KeyFile {
    #[serde(rename = "type")]
    kind: String,
    project_id: String,
    #[serde(default)]
    private_key_id: Option<String>,
    private_key: String,
    client_email: String,
    #[serde(default)]
    token_uri: Option<String>,
}

/// The operator's Firebase service account: the project, the account's
/// address and its RSA key, held in memory only.
pub struct ServiceAccount {
    project_id: String,
    client_email: String,
    key_id: Option<String>,
    key: RsaKeyPair,
}

impl fmt::Debug for ServiceAccount {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ServiceAccount(…)")
    }
}

/// A Firebase project id: 6 to 30 of `a-z 0-9 -`, from a letter, not ending
/// in `-`. It goes into FCM's path.
fn project_id(text: &str) -> bool {
    let bytes = text.as_bytes();
    (6..=30).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes[bytes.len() - 1] != b'-'
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

impl ServiceAccount {
    /// Reads the service account file at `path`, which must be outside
    /// `data_dir` and, on Unix, readable by its owner only.
    ///
    /// # Errors
    ///
    /// [`ServiceAccountError`]; none repeats the file.
    pub fn open(path: &Path, data_dir: &Path) -> Result<Self, ServiceAccountError> {
        let io = |error: std::io::Error| ServiceAccountError::Io(error.kind());
        let metadata = match std::fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(ServiceAccountError::Missing(path.to_owned()));
            }
            Err(error) => return Err(io(error)),
        };
        if files::is_inside(path, data_dir).map_err(io)? {
            return Err(ServiceAccountError::InsideDataDir);
        }
        if let Some(mode) = files::readable_by_others(&metadata) {
            return Err(ServiceAccountError::Permissions(mode));
        }
        if metadata.len() > MAX_SERVICE_ACCOUNT_BYTES {
            return Err(ServiceAccountError::TooLarge(metadata.len()));
        }
        let mut bytes = Zeroizing::new(Vec::new());
        std::fs::File::open(path)
            .map_err(io)?
            .take(MAX_SERVICE_ACCOUNT_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(io)?;
        Self::parse(&bytes)
    }

    /// Reads a service account's JSON key.
    ///
    /// # Errors
    ///
    /// [`ServiceAccountError::Malformed`] naming the field, or
    /// [`ServiceAccountError::Key`]; none repeats the text.
    pub fn parse(bytes: &[u8]) -> Result<Self, ServiceAccountError> {
        if bytes.len() as u64 > MAX_SERVICE_ACCOUNT_BYTES {
            return Err(ServiceAccountError::TooLarge(bytes.len() as u64));
        }
        // serde's own message could quote the file: only "JSON" is said.
        let mut file: KeyFile =
            serde_json::from_slice(bytes).map_err(|_| ServiceAccountError::Malformed("JSON"))?;
        let mut pem = Zeroizing::new(std::mem::take(&mut file.private_key));
        if file.kind != "service_account" {
            return Err(ServiceAccountError::Malformed("type"));
        }
        if !project_id(&file.project_id) {
            return Err(ServiceAccountError::Malformed("project_id"));
        }
        let email = file.client_email.as_bytes();
        if !(3..=320).contains(&email.len())
            || !email.contains(&b'@')
            || !email.iter().all(u8::is_ascii_graphic)
        {
            return Err(ServiceAccountError::Malformed("client_email"));
        }
        if file.private_key_id.as_ref().is_some_and(|id| {
            !(1..=128).contains(&id.len()) || !id.bytes().all(|byte| byte.is_ascii_alphanumeric())
        }) {
            return Err(ServiceAccountError::Malformed("private_key_id"));
        }
        // The JWT goes to Google's token endpoint and nowhere else.
        if file
            .token_uri
            .as_deref()
            .is_some_and(|uri| uri != TOKEN_URI)
        {
            return Err(ServiceAccountError::Malformed("token_uri"));
        }
        let der = pkcs8_der(&pem).ok_or(ServiceAccountError::Key)?;
        pem.zeroize();
        let key = RsaKeyPair::from_pkcs8(&der).map_err(|_| ServiceAccountError::Key)?;
        if key.public().modulus_len() < 256 {
            return Err(ServiceAccountError::Key);
        }
        Ok(Self {
            project_id: file.project_id,
            client_email: file.client_email,
            key_id: file.private_key_id,
            key,
        })
    }

    #[must_use]
    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    /// The signed JWT that asks `audience` for an access token, issued at
    /// `now_s` for an hour.
    fn assertion(&self, audience: &str, now_s: i64) -> Option<Zeroizing<String>> {
        let mut header = serde_json::json!({"alg": "RS256", "typ": "JWT"});
        if let Some(id) = &self.key_id {
            header["kid"] = serde_json::Value::String(id.clone());
        }
        let claims = serde_json::json!({
            "iss": self.client_email,
            "scope": SCOPE,
            "aud": audience,
            "iat": now_s,
            "exp": now_s + JWT_LIFETIME_S,
        });
        let mut signed = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header.to_string()),
            URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        let mut signature = vec![0_u8; self.key.public().modulus_len()];
        self.key
            .sign(
                &RSA_PKCS1_SHA256,
                &ring::rand::SystemRandom::new(),
                signed.as_bytes(),
                &mut signature,
            )
            .ok()?;
        signed.push('.');
        signed.push_str(&URL_SAFE_NO_PAD.encode(&signature));
        Some(Zeroizing::new(signed))
    }
}

/// The DER inside a PKCS#8 PEM (`-----BEGIN PRIVATE KEY-----`).
fn pkcs8_der(pem: &str) -> Option<Zeroizing<Vec<u8>>> {
    const BEGIN: &str = "-----BEGIN PRIVATE KEY-----";
    const END: &str = "-----END PRIVATE KEY-----";
    let start = pem.find(BEGIN)? + BEGIN.len();
    let end = start + pem[start..].find(END)?;
    let text: Zeroizing<String> = Zeroizing::new(
        pem[start..end]
            .chars()
            .filter(|character| !character.is_ascii_whitespace())
            .collect(),
    );
    STANDARD.decode(text.as_bytes()).ok().map(Zeroizing::new)
}

/// An access token and until when it is used.
struct Cached {
    token: Zeroizing<String>,
    until_ms: i64,
}

/// The FCM v1 provider.
pub struct Fcm {
    account: ServiceAccount,
    token_uri: String,
    send_url: String,
    client: reqwest::Client,
    clock: Arc<dyn Clock>,
    cached: tokio::sync::Mutex<Option<Cached>>,
}

impl fmt::Debug for Fcm {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Fcm(…)")
    }
}

/// The provider could not be made: the HTTP client did not build, or a
/// test's endpoint is not on loopback.
#[derive(Debug)]
pub struct FcmError(&'static str);

impl fmt::Display for FcmError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.0)
    }
}

impl std::error::Error for FcmError {}

/// Whether `url` is plain HTTP to a loopback address (a test's server).
pub(super) fn loopback_http(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or_default();
    authority
        .parse::<std::net::SocketAddr>()
        .is_ok_and(|address| address.ip().is_loopback())
}

/// What an error answer of Google's says, as fixed labels.
#[derive(Default)]
struct Refusal {
    /// FCM's `errorCode` (`UNREGISTERED`, …) when it is a plain label.
    code: Option<String>,
}

fn refusal(bytes: &[u8]) -> Refusal {
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
        return Refusal::default();
    };
    let label = |text: &str| {
        (1..=40).contains(&text.len())
            && text
                .bytes()
                .all(|byte| byte.is_ascii_uppercase() || byte == b'_')
    };
    let code = value["error"]["details"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|detail| detail["errorCode"].as_str())
        .filter(|code| label(code))
        .map(str::to_owned);
    Refusal { code }
}

/// Reads at most [`MAX_ANSWER_BYTES`] of an answer.
async fn answer(mut response: reqwest::Response) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        if bytes.len() + chunk.len() > MAX_ANSWER_BYTES {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    Some(bytes)
}

/// `Retry-After` in seconds, as milliseconds.
fn retry_after(response: &reqwest::Response) -> Option<i64> {
    response
        .headers()
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<i64>()
        .ok()
        .map(|seconds| seconds.saturating_mul(1000))
}

/// Why no access token came.
enum TokenError {
    /// Google could not be reached or failed: later.
    Later(Option<i64>),
    /// Google refused the service account: every send fails until the
    /// operator fixes it.
    Refused,
}

impl Fcm {
    /// The provider for Google's own hosts.
    ///
    /// # Errors
    ///
    /// When the HTTP client cannot be built.
    pub fn new(account: ServiceAccount, clock: Arc<dyn Clock>) -> Result<Self, FcmError> {
        Self::build(account, clock, TOKEN_URI.to_owned(), SEND_ORIGIN, true)
    }

    /// The provider against a test's servers: both must be plain HTTP to a
    /// loopback address.
    ///
    /// # Errors
    ///
    /// For any other address.
    pub fn with_endpoints(
        account: ServiceAccount,
        clock: Arc<dyn Clock>,
        token_uri: &str,
        send_origin: &str,
    ) -> Result<Self, FcmError> {
        if !loopback_http(token_uri) || !loopback_http(send_origin) {
            return Err(FcmError(
                "a test's endpoints are plain HTTP on loopback only",
            ));
        }
        Self::build(account, clock, token_uri.to_owned(), send_origin, false)
    }

    fn build(
        account: ServiceAccount,
        clock: Arc<dyn Clock>,
        token_uri: String,
        send_origin: &str,
        https_only: bool,
    ) -> Result<Self, FcmError> {
        let client = reqwest::Client::builder()
            .https_only(https_only)
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .user_agent("rhythm-sync-server")
            .build()
            .map_err(|_| FcmError("the HTTP client did not build"))?;
        let send_url = format!(
            "{}/v1/projects/{}/messages:send",
            send_origin.trim_end_matches('/'),
            account.project_id
        );
        Ok(Self {
            account,
            token_uri,
            send_url,
            client,
            clock,
            cached: tokio::sync::Mutex::new(None),
        })
    }

    /// An access token: the one held while it is fresh, else a new one.
    async fn access_token(&self, renew: bool) -> Result<Zeroizing<String>, TokenError> {
        let mut cached = self.cached.lock().await;
        let now_ms = self.clock.now_ms();
        if !renew
            && let Some(held) = cached.as_ref()
            && held.until_ms > now_ms
        {
            return Ok(held.token.clone());
        }
        *cached = None;
        let assertion = self
            .account
            .assertion(&self.token_uri, now_ms.div_euclid(1000))
            .ok_or(TokenError::Refused)?;
        let body = Zeroizing::new(format!(
            "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion={}",
            assertion.as_str()
        ));
        let response = self
            .client
            .post(&self.token_uri)
            .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(body.as_bytes().to_vec())
            .send()
            .await
            .map_err(|_| {
                tracing::warn!(target: "rhythm_sync::push", provider = "fcm", "the OAuth server cannot be reached");
                TokenError::Later(None)
            })?;
        let status = response.status().as_u16();
        let wait = retry_after(&response);
        let bytes = Zeroizing::new(answer(response).await.unwrap_or_default());
        if status == 429 || status >= 500 {
            tracing::warn!(target: "rhythm_sync::push", provider = "fcm", status, "the OAuth server failed");
            return Err(TokenError::Later(wait));
        }
        if status != 200 {
            tracing::error!(target: "rhythm_sync::push", provider = "fcm", status, "the OAuth server refused the service account");
            return Err(TokenError::Refused);
        }
        #[derive(Deserialize)]
        struct Granted {
            access_token: String,
            #[serde(default)]
            expires_in: Option<i64>,
        }
        let Ok(granted) = serde_json::from_slice::<Granted>(&bytes) else {
            tracing::error!(target: "rhythm_sync::push", provider = "fcm", "the OAuth answer does not read");
            return Err(TokenError::Later(None));
        };
        let token = Zeroizing::new(granted.access_token);
        if !(1..=4096).contains(&token.len()) || !token.bytes().all(|byte| byte.is_ascii_graphic())
        {
            tracing::error!(target: "rhythm_sync::push", provider = "fcm", "the OAuth answer holds no usable token");
            return Err(TokenError::Later(None));
        }
        let lifetime = granted
            .expires_in
            .map_or(TOKEN_REUSE_MS, |seconds| {
                seconds.saturating_mul(1000) - 60_000
            })
            .clamp(0, TOKEN_REUSE_MS);
        *cached = Some(Cached {
            token: token.clone(),
            until_ms: now_ms + lifetime,
        });
        tracing::info!(target: "rhythm_sync::push", provider = "fcm", "access token fetched");
        Ok(token)
    }

    /// FCM's request body: a data message with the sealed payload only.
    fn message(message: &Outgoing<'_>) -> Zeroizing<String> {
        let priority = match message.priority {
            Priority::High => "HIGH",
            Priority::Normal => "NORMAL",
        };
        Zeroizing::new(
            serde_json::json!({
                "message": {
                    "token": message.token,
                    "data": {"v": "1", "c": URL_SAFE_NO_PAD.encode(message.sealed)},
                    "android": {
                        "priority": priority,
                        "ttl": format!("{}s", message.ttl_seconds),
                    },
                }
            })
            .to_string(),
        )
    }

    async fn deliver(&self, message: Outgoing<'_>) -> Delivery {
        let body = Self::message(&message);
        for attempt in 0..2 {
            let token = match self.access_token(attempt > 0).await {
                Ok(token) => token,
                Err(TokenError::Later(wait)) => return Delivery::Retry { after_ms: wait },
                Err(TokenError::Refused) => return Delivery::Failed,
            };
            let authorization = Zeroizing::new(format!("Bearer {}", token.as_str()));
            let Ok(response) = self
                .client
                .post(&self.send_url)
                .header(reqwest::header::AUTHORIZATION, authorization.as_str())
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(body.as_bytes().to_vec())
                .send()
                .await
            else {
                tracing::warn!(target: "rhythm_sync::push", provider = "fcm", "FCM cannot be reached");
                return Delivery::Retry { after_ms: None };
            };
            let status = response.status().as_u16();
            let wait = retry_after(&response);
            let bytes = answer(response).await.unwrap_or_default();
            if status == 200 {
                return Delivery::Sent;
            }
            let refusal = refusal(&bytes);
            let code = refusal.code.as_deref().unwrap_or("-");
            match status {
                // The access token stopped working: a new one, once.
                401 if attempt == 0 => {
                    tracing::info!(target: "rhythm_sync::push", provider = "fcm", "access token refused; fetching another");
                }
                // Only FCM's own word deletes a registration: a 404 without
                // it (a wrong project) must not drop every phone's.
                404 if code == "UNREGISTERED" => return Delivery::Gone,
                403 if code == "SENDER_ID_MISMATCH" => return Delivery::Gone,
                401 | 429 | 500..=599 => {
                    tracing::warn!(target: "rhythm_sync::push", provider = "fcm", status, code, "FCM asks to wait");
                    return Delivery::Retry { after_ms: wait };
                }
                _ => {
                    tracing::error!(target: "rhythm_sync::push", provider = "fcm", status, code, "FCM refused a message");
                    return Delivery::Failed;
                }
            }
        }
        Delivery::Retry { after_ms: None }
    }
}

impl Provider for Fcm {
    fn name(&self) -> &'static str {
        "fcm"
    }

    fn send<'a>(&'a self, message: Outgoing<'a>) -> Sending<'a> {
        Box::pin(self.deliver(message))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_malformed_file_is_refused_without_its_words() {
        for (text, field) in [
            ("not json at all SECRETWORD", "JSON"),
            (
                r#"{"type":"user","project_id":"rhythm-test","private_key":"SECRETWORD","client_email":"a@b"}"#,
                "type",
            ),
            (
                r#"{"type":"service_account","project_id":"Rhythm_Test","private_key":"SECRETWORD","client_email":"a@b"}"#,
                "project_id",
            ),
            (
                r#"{"type":"service_account","project_id":"rhythm-test","private_key":"SECRETWORD","client_email":"nobody"}"#,
                "client_email",
            ),
            (
                r#"{"type":"service_account","project_id":"rhythm-test","private_key":"SECRETWORD","client_email":"a@b","token_uri":"https://evil.example/token"}"#,
                "token_uri",
            ),
            (
                r#"{"type":"service_account","project_id":"rhythm-test","private_key":"SECRETWORD","client_email":"a@b","private_key_id":"a b"}"#,
                "private_key_id",
            ),
        ] {
            let refused = ServiceAccount::parse(text.as_bytes()).unwrap_err();
            assert!(
                matches!(refused, ServiceAccountError::Malformed(named) if named == field),
                "{refused:?}"
            );
            assert!(!refused.to_string().contains("SECRETWORD"));
        }
        let no_key = r#"{"type":"service_account","project_id":"rhythm-test","private_key":"-----BEGIN PRIVATE KEY-----\nU0VDUkVUV09SRA==\n-----END PRIVATE KEY-----\n","client_email":"a@b"}"#;
        let refused = ServiceAccount::parse(no_key.as_bytes()).unwrap_err();
        assert!(matches!(refused, ServiceAccountError::Key));
        assert!(!refused.to_string().contains("U0VDUkVU"));
    }

    #[test]
    fn project_ids_are_strict() {
        for good in ["rhythm-test", "abcdef", "a12345-x9"] {
            assert!(project_id(good), "{good}");
        }
        for bad in [
            "abc",
            "Rhythm-test",
            "rhythm-",
            "9rhythm",
            "rhythm/../x",
            &"a".repeat(31),
        ] {
            assert!(!project_id(bad), "{bad}");
        }
    }

    #[test]
    fn test_endpoints_are_loopback_only() {
        assert!(loopback_http("http://127.0.0.1:4000/token"));
        assert!(loopback_http("http://[::1]:4000"));
        for bad in [
            "https://127.0.0.1:4000",
            "http://192.0.2.1:80/token",
            "http://localhost:80",
            "http://127.0.0.1",
        ] {
            assert!(!loopback_http(bad), "{bad}");
        }
    }

    #[test]
    fn fcm_errors_read_as_labels() {
        let unregistered = br#"{"error":{"code":404,"status":"NOT_FOUND","details":[{"@type":"type.googleapis.com/google.firebase.fcm.v1.FcmError","errorCode":"UNREGISTERED"}]}}"#;
        assert_eq!(refusal(unregistered).code.as_deref(), Some("UNREGISTERED"));
        let odd = br#"{"error":{"details":[{"errorCode":"not a label <script>"}]}}"#;
        assert_eq!(refusal(odd).code, None);
        assert_eq!(refusal(b"<html>").code, None);
    }

    /// The data message the golden payloads make: FCM's `data` map is the
    /// format version and the sealed bytes in unpadded base64url, as
    /// `push-sealed.ndjson` (from an independent implementation) has them.
    #[test]
    fn the_data_message_carries_the_sealed_bytes_as_recorded() {
        let vectors = include_str!("../../../device-sync/tests/golden/push-sealed.ndjson");
        for text in vectors.lines() {
            let vector: serde_json::Value = serde_json::from_str(text).unwrap();
            let hex = vector["sealed"].as_str().unwrap();
            let sealed: Vec<u8> = (0..hex.len() / 2)
                .map(|index| u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).unwrap())
                .collect();
            let body = Fcm::message(&Outgoing {
                token: "token",
                sealed: &sealed,
                priority: Priority::High,
                ttl_seconds: 3600,
            });
            let sent: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(sent["message"]["data"], vector["data"]);
            assert_eq!(
                sent["message"]["android"],
                serde_json::json!({"priority": "HIGH", "ttl": "3600s"})
            );
            assert_eq!(sent["message"]["token"], "token");
            assert_eq!(sent["message"].as_object().unwrap().len(), 3);
        }
    }
}
