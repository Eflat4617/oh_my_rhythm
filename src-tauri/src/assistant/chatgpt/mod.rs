//! ChatGPT 연결 (PHASE8-PLAN §2.5, DECISIONS D87, U41, U42; task B37):
//! "Sign in with ChatGPT" for open-source and locally hosted apps
//! (developers.openai.com/siwc/token-sharing-open-source), on this device.
//!
//! **ChatGPT로 계속하기** ([`Chatgpt::sign_in`]) keeps this device's host id
//! (`vault`), listens on `127.0.0.1` at an available port, opens the
//! system browser at the authorization address (dynamic registration the
//! first time, the issued client id after), checks the callback's `state`,
//! exchanges the code with the PKCE verifier, checks the ID token against
//! OpenAI's JWKS (`jwt`) and the granted scopes, keeps the credentials in
//! the OS credential store only and picks a model from `/v1/models`.
//! Requests then go to `/v1/responses` (`responses`) with the access token,
//! refreshed one at a time ([`Chatgpt::access`]); 끊기 revokes the refresh
//! token ([`Chatgpt::sign_out`]). Hosts: `auth.openai.com` (authorize in
//! the browser; token, revocation and JWKS here) and `api.openai.com`
//! (`/v1/models`, `/v1/responses`). Nothing here is sent without the
//! person's action; no token is ever logged, returned or written to SQLite.
pub(crate) mod commands;
pub(crate) mod jwt;
pub(crate) mod oauth;
pub(crate) mod responses;
pub(crate) mod vault;

#[cfg(test)]
mod job_tests;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ohmydate_llm::AbortSignal;
use serde::Serialize;
use serde_json::Value;
use zeroize::Zeroizing;

use oauth::{Attempt, Callback, Client, Listener, Waiting};
use vault::{Record, Tokens, Vault, VaultError};

/// The provider name consent, runs and the spend ledger use for ChatGPT.
pub(crate) const PROVIDER: &str = "chatgpt";
/// The scope that grants ChatGPT plan usage.
pub(crate) const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
/// The identity and ChatGPT plan usage scopes.
pub(crate) const SCOPE: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
/// The resource every authorization, exchange and refresh names.
pub(crate) const RESOURCE: &str = "https://api.openai.com/v1";
/// The first-time registration entry point: never saved, never exchanged.
pub(crate) const DYNAMIC_CLIENT: &str = "dynamic_agent_client";
/// The app's actual name, the same on every installation.
pub(crate) const AGENT_NAME: &str = "Rhythm";
/// How long a sign-in waits for the browser.
pub(crate) const SIGN_IN_LIMIT: Duration = Duration::from_secs(5 * 60);
/// An access token this close to its expiry is refreshed first.
const REFRESH_MARGIN_MS: i64 = 5 * 60 * 1000;
/// The largest answer read from the token, JWKS or models endpoint.
const MAX_ANSWER_BYTES: usize = 1 << 20;
/// Waits between the revocation's tries after a network failure or a 5xx.
const REVOKE_WAITS_MS: [u64; 2] = [500, 2_000];

/// Where the requests go: OpenAI's addresses in the app (the discovery
/// document `https://auth.openai.com/.well-known/openid-configuration`
/// names the authorization, token, revocation and JWKS ones), a server on
/// 127.0.0.1 in tests.
#[derive(Clone, Debug)]
pub(crate) struct Endpoints {
    pub(crate) issuer: String,
    pub(crate) authorize: String,
    pub(crate) token: String,
    pub(crate) revoke: String,
    pub(crate) jwks: String,
    /// The API base: `<api>/models`, `<api>/responses`.
    pub(crate) api: String,
}

impl Endpoints {
    pub(crate) fn openai() -> Self {
        Self {
            issuer: "https://auth.openai.com".into(),
            authorize: "https://auth.openai.com/api/accounts/authorize".into(),
            token: "https://auth.openai.com/api/accounts/oauth/token".into(),
            revoke: "https://auth.openai.com/api/accounts/oauth/revoke".into(),
            jwks: "https://auth.openai.com/.well-known/jwks.json".into(),
            api: "https://api.openai.com/v1".into(),
        }
    }

    /// A fake OpenAI at `base` (`http://127.0.0.1:<port>`).
    #[cfg(test)]
    pub(crate) fn local(base: &str) -> Self {
        Self {
            issuer: base.to_owned(),
            authorize: format!("{base}/api/accounts/authorize"),
            token: format!("{base}/api/accounts/oauth/token"),
            revoke: format!("{base}/api/accounts/oauth/revoke"),
            jwks: format!("{base}/.well-known/jwks.json"),
            api: format!("{base}/v1"),
        }
    }
}

/// A model of `/v1/models` meant for display.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ChatgptModel {
    pub slug: String,
    pub display_name: String,
}

/// What 설정 › AI 도우미 shows of ChatGPT on this device. Never a token.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct ChatgptState {
    /// This device can keep ChatGPT credentials (an OS credential store).
    pub available: bool,
    /// Signed in here: tokens are kept on this device.
    pub connected: bool,
    /// The email the ID token named, while a registration is kept.
    pub email: Option<String>,
    /// ChatGPT plan usage was granted (`chatgpt.tokens.use.direct`).
    pub plan_usage: bool,
    /// The model this device's requests name.
    pub model: Option<String>,
    /// A sign-in waits for the browser.
    pub signing_in: bool,
}

/// Why a sign-in ended without credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SignInError {
    /// No credential store on this device (or it is locked).
    NoStore(Option<&'static str>),
    /// The credential store refused.
    Store,
    /// The browser did not open.
    Browser,
    /// 취소, 끊기 or another sign-in.
    Cancelled,
    TimedOut,
    /// The person declined in the browser.
    Denied,
    /// The callback or an answer did not check out (an error, no issued
    /// client id, another client id, an ID token refused).
    Refused,
    /// The code was refused (`invalid_grant`): start again.
    Again,
    /// The sign-in validated another ChatGPT account than this device's.
    OtherAccount,
    /// OpenAI could not be reached, or answered with a failure.
    Unreachable,
    /// The extension went off meanwhile, or the store failed.
    Internal,
}

/// Why no access token can be had now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AccessError {
    /// Not signed in here (or the refresh token is no longer usable: the
    /// tokens were dropped, and the person signs in again).
    NotConnected,
    /// The refresh failed for now (network, a 5xx); the tokens stay.
    Unreachable,
    /// The credential store failed, or the client was refused.
    Failed,
}

/// The ChatGPT side of the AI 도우미, one per process.
pub(crate) struct Chatgpt {
    vault: Vault,
    endpoints: Endpoints,
    client: reqwest::Client,
    /// The record as last read or written: the credential store is read
    /// once, then kept in step.
    record: Mutex<Option<Option<Record>>>,
    /// One refresh, sign-in or sign-out at a time: a refresh token is
    /// replaced at every refresh, so two must never race.
    writes: tokio::sync::Mutex<()>,
    jwks: Mutex<Vec<jwt::Key>>,
    /// The sign-in waiting for the browser, by its number.
    pending: Mutex<Option<(u64, AbortSignal)>>,
    attempts: std::sync::atomic::AtomicU64,
    /// How long a sign-in waits for the browser ([`SIGN_IN_LIMIT`]).
    sign_in_limit: Duration,
}

impl std::fmt::Debug for Chatgpt {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Chatgpt").finish_non_exhaustive()
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
        })
}

/// A token-endpoint answer's credentials, before they are checked.
struct Granted {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    token_type: String,
    expires_in_s: i64,
    scope: Option<String>,
    earliest_refresh_at: Option<i64>,
}

impl Drop for Granted {
    fn drop(&mut self) {
        use zeroize::Zeroize as _;
        self.access_token.zeroize();
        if let Some(token) = self.refresh_token.as_mut() {
            token.zeroize();
        }
        if let Some(token) = self.id_token.as_mut() {
            token.zeroize();
        }
    }
}

/// How the token endpoint answered.
enum Answer {
    Granted(Granted),
    /// An OAuth error with its machine-readable code.
    Error(String),
    /// A network failure, a 5xx or a body that is not a token response.
    Unreachable,
}

fn parse_granted(body: &[u8]) -> Option<Granted> {
    let parsed: Value = serde_json::from_slice(body).ok()?;
    let text = |name: &str| {
        parsed
            .get(name)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let access_token = text("access_token")?;
    if !access_token.bytes().all(|byte| byte.is_ascii_graphic()) {
        return None;
    }
    // Absolute Unix seconds; a relative or odd value is left out.
    let earliest_refresh_at = parsed
        .get("earliest_refresh_at")
        .and_then(Value::as_i64)
        .filter(|seconds| *seconds > 1_000_000_000);
    Some(Granted {
        access_token,
        refresh_token: text("refresh_token"),
        id_token: text("id_token"),
        token_type: text("token_type").unwrap_or_else(|| "Bearer".into()),
        expires_in_s: parsed
            .get("expires_in")
            .and_then(Value::as_i64)
            .filter(|seconds| *seconds > 0)
            .unwrap_or(3_600),
        scope: text("scope"),
        earliest_refresh_at,
    })
}

fn scopes(scope: &str) -> Vec<String> {
    let mut scopes: Vec<String> = scope.split_whitespace().map(str::to_owned).collect();
    scopes.sort();
    scopes.dedup();
    scopes
}

/// The access token is good for now (or may not be refreshed yet).
fn fresh(tokens: &Tokens, now: i64) -> bool {
    if now >= tokens.expires_at_ms {
        return false;
    }
    tokens.expires_at_ms - now > REFRESH_MARGIN_MS
        || tokens
            .earliest_refresh_at_ms
            .is_some_and(|earliest| now < earliest)
}

impl Chatgpt {
    pub(crate) fn new(vault: Vault, endpoints: Endpoints, client: reqwest::Client) -> Self {
        Self {
            vault,
            endpoints,
            client,
            record: Mutex::new(None),
            writes: tokio::sync::Mutex::new(()),
            jwks: Mutex::new(Vec::new()),
            pending: Mutex::new(None),
            attempts: std::sync::atomic::AtomicU64::new(0),
            sign_in_limit: SIGN_IN_LIMIT,
        }
    }

    /// A sign-in that waits `limit` for the browser.
    #[cfg(test)]
    pub(crate) fn with_sign_in_limit(mut self, limit: Duration) -> Self {
        self.sign_in_limit = limit;
        self
    }

    pub(crate) fn endpoints(&self) -> &Endpoints {
        &self.endpoints
    }

    pub(crate) fn client(&self) -> &reqwest::Client {
        &self.client
    }

    pub(crate) fn available(&self) -> bool {
        self.vault.available()
    }

    /// The record, read from the credential store the first time.
    fn record(&self) -> Result<Option<Record>, VaultError> {
        if let Some(known) = self.record.lock().ok().and_then(|known| known.clone()) {
            return Ok(known);
        }
        self.reload()
    }

    /// The record as the credential store holds it now.
    fn reload(&self) -> Result<Option<Record>, VaultError> {
        if !self.vault.available() {
            return Err(VaultError::Unavailable);
        }
        let loaded = self.vault.load()?;
        if let Ok(mut known) = self.record.lock() {
            *known = Some(loaded.clone());
        }
        Ok(loaded)
    }

    fn keep(&self, record: &Record) -> Result<(), VaultError> {
        self.vault.save(record)?;
        if let Ok(mut known) = self.record.lock() {
            *known = Some(Some(record.clone()));
        }
        Ok(())
    }

    /// What 설정 shows. Reads the credential store once per process.
    pub(crate) fn state(&self) -> ChatgptState {
        let signing_in = self
            .pending
            .lock()
            .ok()
            .is_some_and(|pending| pending.is_some());
        let available = self.vault.available();
        let record = if available {
            self.record().ok().flatten()
        } else {
            None
        };
        let tokens = record.as_ref().and_then(|record| record.tokens.as_ref());
        ChatgptState {
            available,
            connected: tokens.is_some(),
            email: record.as_ref().and_then(|record| record.email.clone()),
            plan_usage: tokens.is_some_and(Tokens::plan_usage),
            model: record.as_ref().and_then(|record| record.model.clone()),
            signing_in,
        }
    }

    /// The model requests name, while this device can make them: signed in
    /// with plan usage and a model picked.
    pub(crate) fn ready_model(&self) -> Option<String> {
        let state = self.state();
        (state.connected && state.plan_usage)
            .then_some(state.model)
            .flatten()
    }

    /// Stops the sign-in waiting for the browser, if any.
    pub(crate) fn cancel_sign_in(&self) {
        if let Some((_, signal)) = self
            .pending
            .lock()
            .ok()
            .and_then(|mut pending| pending.take())
        {
            signal.abort();
        }
    }

    /// A GET or form POST and its whole answer (at most 1 MiB), or none on
    /// a network failure.
    async fn exchange(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Option<(u16, Zeroizing<Vec<u8>>)> {
        let mut response = request.send().await.ok()?;
        let status = response.status().as_u16();
        if response
            .content_length()
            .is_some_and(|length| length > MAX_ANSWER_BYTES as u64)
        {
            return None;
        }
        let mut body = Zeroizing::new(Vec::new());
        while let Some(chunk) = response.chunk().await.ok()? {
            if body.len() + chunk.len() > MAX_ANSWER_BYTES {
                return None;
            }
            body.extend_from_slice(&chunk);
        }
        Some((status, body))
    }

    async fn post_form(
        &self,
        url: &str,
        pairs: &[(&str, &str)],
    ) -> Option<(u16, Zeroizing<Vec<u8>>)> {
        let body = oauth::form(pairs);
        self.exchange(
            self.client
                .post(url)
                .header("content-type", "application/x-www-form-urlencoded")
                .header("accept", "application/json")
                .body(body.as_str().to_owned()),
        )
        .await
    }

    /// A token-endpoint grant.
    async fn token(&self, pairs: &[(&str, &str)]) -> Answer {
        let Some((status, body)) = self.post_form(&self.endpoints.token, pairs).await else {
            return Answer::Unreachable;
        };
        if (200..300).contains(&status) {
            return parse_granted(&body).map_or(Answer::Unreachable, Answer::Granted);
        }
        if status >= 500 {
            return Answer::Unreachable;
        }
        let code = serde_json::from_slice::<Value>(&body)
            .ok()
            .and_then(|parsed| {
                parsed
                    .get("error")
                    .and_then(|error| error.as_str().or_else(|| error.get("code")?.as_str()))
                    .map(|code| code.chars().take(64).collect::<String>())
            })
            .unwrap_or_else(|| "invalid_request".into());
        Answer::Error(code)
    }

    /// The JWKS keys, fetched again when `kid` is not among them.
    async fn keys_for(&self, kid: Option<&str>) -> Vec<jwt::Key> {
        let known = self
            .jwks
            .lock()
            .map(|keys| keys.clone())
            .unwrap_or_default();
        if kid.is_some_and(|kid| jwt::has_kid(&known, kid)) {
            return known;
        }
        let Some((200, body)) = self
            .exchange(
                self.client
                    .get(&self.endpoints.jwks)
                    .header("accept", "application/json"),
            )
            .await
        else {
            return known;
        };
        let fetched = jwt::keys(&body);
        if let Ok(mut keys) = self.jwks.lock() {
            keys.clone_from(&fetched);
        }
        fetched
    }

    /// **ChatGPT로 계속하기**: the whole sign-in, `open` opening the
    /// authorization address in the system browser. `another` registers
    /// anew (another ChatGPT account) instead of reusing this device's
    /// registration; it is refused while signed in. Returns whether plan
    /// usage was granted.
    pub(crate) async fn sign_in<F, Fut>(
        self: &Arc<Self>,
        another: bool,
        open: F,
    ) -> Result<bool, SignInError>
    where
        F: FnOnce(String) -> Fut,
        Fut: Future<Output = Result<(), String>>,
    {
        if !self.vault.available() {
            return Err(SignInError::NoStore(self.vault.closed_reason()));
        }
        let signal = AbortSignal::new();
        let number = self
            .attempts
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Ok(mut pending) = self.pending.lock() {
            if let Some((_, previous)) = pending.replace((number, signal.clone())) {
                previous.abort();
            }
        }
        let result = self.sign_in_with(another, open, &signal).await;
        if let Ok(mut pending) = self.pending.lock() {
            if pending.as_ref().is_some_and(|(held, _)| *held == number) {
                *pending = None;
            }
        }
        result
    }

    async fn sign_in_with<F, Fut>(
        self: &Arc<Self>,
        another: bool,
        open: F,
        signal: &AbortSignal,
    ) -> Result<bool, SignInError>
    where
        F: FnOnce(String) -> Fut,
        Fut: Future<Output = Result<(), String>>,
    {
        let host_id = self.vault.host_id().map_err(|_| SignInError::Store)?;
        let previous = self.reload().map_err(|_| SignInError::Store)?;
        let previous = match previous {
            // 끊기 first: two registrations' tokens are never mixed.
            Some(record) if another && record.tokens.is_some() => return Err(SignInError::Refused),
            Some(_) if another => None,
            other => other,
        };
        let listener = Listener::bind().await.map_err(|_| SignInError::Internal)?;
        let attempt = Attempt::new().map_err(|_| SignInError::Internal)?;
        let client = match &previous {
            None => Client::Register,
            Some(record) => Client::Issued {
                client_id: &record.client_id,
                id_token_hint: record
                    .tokens
                    .as_ref()
                    .map(|tokens| tokens.id_token.as_str()),
                login_hint: record.email.as_deref(),
                consent: record
                    .tokens
                    .as_ref()
                    .is_some_and(|tokens| !tokens.plan_usage()),
            },
        };
        let url = oauth::authorize_url(
            &self.endpoints,
            &client,
            &host_id,
            listener.redirect_uri(),
            &attempt,
        )
        .map_err(|_| SignInError::Internal)?;
        let url = Zeroizing::new(url);
        open(url.to_string())
            .await
            .map_err(|_| SignInError::Browser)?;
        let callback = listener
            .wait(&attempt.state, signal, self.sign_in_limit)
            .await
            .map_err(|waiting| match waiting {
                Waiting::Cancelled => SignInError::Cancelled,
                Waiting::TimedOut => SignInError::TimedOut,
                Waiting::Failed => SignInError::Internal,
            })?;
        let (code, returned) = match callback {
            Callback::Error(error) if error == "access_denied" => return Err(SignInError::Denied),
            Callback::Error(_) => return Err(SignInError::Refused),
            Callback::Code { code, client_id } => (code, client_id),
        };
        let client_id = match (&previous, returned) {
            // A new registration names its issued client id; without one
            // (or with the entry point's name) it is incomplete.
            (None, Some(issued)) if issued != DYNAMIC_CLIENT && issued.len() <= 256 => issued,
            (None, _) => return Err(SignInError::Refused),
            (Some(record), Some(given)) if given != record.client_id => {
                return Err(SignInError::Refused)
            }
            (Some(record), _) => record.client_id.clone(),
        };
        if signal.is_aborted() {
            return Err(SignInError::Cancelled);
        }
        let granted = match self
            .token(&[
                ("grant_type", "authorization_code"),
                ("client_id", &client_id),
                ("code", &code),
                ("code_verifier", &attempt.verifier),
                ("redirect_uri", listener.redirect_uri()),
                ("resource", RESOURCE),
            ])
            .await
        {
            Answer::Granted(granted) => granted,
            Answer::Error(code) if code == "invalid_grant" => return Err(SignInError::Again),
            Answer::Error(_) => return Err(SignInError::Refused),
            Answer::Unreachable => return Err(SignInError::Unreachable),
        };
        let (Some(id_token), Some(refresh_token)) =
            (granted.id_token.clone(), granted.refresh_token.clone())
        else {
            return Err(SignInError::Refused);
        };
        let id_token = Zeroizing::new(id_token);
        let refresh_token = Zeroizing::new(refresh_token);
        let keys = self.keys_for(jwt::kid(&id_token).as_deref()).await;
        let now = now_ms();
        let identity = jwt::verify(
            &id_token,
            &keys,
            &jwt::Expect {
                issuer: &self.endpoints.issuer,
                client_id: &client_id,
                nonce: &attempt.nonce,
                now_s: now / 1000,
            },
        )
        .map_err(|_| SignInError::Refused)?;
        if previous
            .as_ref()
            .is_some_and(|record| record.subject != identity.subject)
        {
            return Err(SignInError::OtherAccount);
        }
        let tokens = Tokens {
            id_token: id_token.to_string(),
            access_token: granted.access_token.clone(),
            refresh_token: refresh_token.to_string(),
            token_type: granted.token_type.clone(),
            expires_at_ms: now.saturating_add(granted.expires_in_s.saturating_mul(1000)),
            earliest_refresh_at_ms: granted
                .earliest_refresh_at
                .map(|seconds| seconds.saturating_mul(1000)),
            scopes: scopes(granted.scope.as_deref().unwrap_or("")),
            saved_at_ms: now,
        };
        let plan_usage = tokens.plan_usage();
        let mut record = match previous {
            Some(record) => Record {
                email: identity.email.or(record.email),
                ..record
            },
            None => Record::new(
                &self.endpoints.issuer,
                &identity.subject,
                &client_id,
                identity.email,
                &host_id,
            ),
        };
        record.tokens = Some(tokens);
        {
            let _writes = self.writes.lock().await;
            if signal.is_aborted() {
                return Err(SignInError::Cancelled);
            }
            self.keep(&record).map_err(|_| SignInError::Store)?;
        }
        if plan_usage {
            // The model picker's first choice: the one kept, if still
            // listed, else the first the server lists. Without the list
            // the person picks later.
            if let Ok(models) = self.models().await {
                let kept = record.model.as_deref();
                let pick = models
                    .iter()
                    .find(|model| Some(model.slug.as_str()) == kept)
                    .or_else(|| models.first())
                    .map(|model| model.slug.clone());
                if pick != record.model {
                    let _ = self.select_model_unchecked(pick).await;
                }
            }
        }
        Ok(plan_usage)
    }

    /// **끊기**: stops requests, revokes the refresh token (retried after a
    /// network failure or a 5xx) and clears the tokens here; the
    /// registration and the host id stay for a later sign-in. Returns
    /// whether OpenAI confirmed the revocation.
    pub(crate) async fn sign_out(&self) -> Result<bool, VaultError> {
        self.cancel_sign_in();
        let _writes = self.writes.lock().await;
        let Some(mut record) = self.reload()? else {
            return Ok(true);
        };
        let Some(tokens) = record.tokens.take() else {
            return Ok(true);
        };
        let mut revoked = false;
        for attempt in 0..=REVOKE_WAITS_MS.len() {
            match self
                .post_form(
                    &self.endpoints.revoke,
                    &[
                        ("token", &tokens.refresh_token),
                        ("token_type_hint", "refresh_token"),
                        ("client_id", &record.client_id),
                    ],
                )
                .await
            {
                Some((200, _)) => {
                    revoked = true;
                    break;
                }
                Some((status, _)) if status < 500 => break,
                _ => {}
            }
            if let Some(wait) = REVOKE_WAITS_MS.get(attempt) {
                tokio::time::sleep(Duration::from_millis(*wait)).await;
            }
        }
        drop(tokens);
        self.keep(&record)?;
        Ok(revoked)
    }

    /// A bearer access token for a request now, refreshed first when it is
    /// about to expire. Refreshes run one at a time and the record is read
    /// again under the lock, so a refresh token is used once.
    ///
    /// The refresh runs as its own task: a caller that stops waiting (a
    /// timer, 취소) never cuts it between the answer and the write, which
    /// would lose the replacement refresh token.
    pub(crate) async fn access(self: &Arc<Self>) -> Result<Zeroizing<String>, AccessError> {
        let now = now_ms();
        if let Ok(Some(record)) = self.record() {
            if let Some(tokens) = record.tokens.as_ref().filter(|tokens| fresh(tokens, now)) {
                return Ok(Zeroizing::new(tokens.access_token.clone()));
            }
        }
        let this = Arc::clone(self);
        tokio::spawn(async move { this.refresh().await })
            .await
            .unwrap_or(Err(AccessError::Failed))
    }

    async fn refresh(&self) -> Result<Zeroizing<String>, AccessError> {
        let _writes = self.writes.lock().await;
        let mut record = self
            .reload()
            .map_err(|_| AccessError::Failed)?
            .ok_or(AccessError::NotConnected)?;
        let tokens = record.tokens.clone().ok_or(AccessError::NotConnected)?;
        let now = now_ms();
        if fresh(&tokens, now) {
            return Ok(Zeroizing::new(tokens.access_token.clone()));
        }
        let granted = match self
            .token(&[
                ("grant_type", "refresh_token"),
                ("client_id", &record.client_id),
                ("refresh_token", &tokens.refresh_token),
                ("resource", RESOURCE),
            ])
            .await
        {
            Answer::Granted(granted) => granted,
            Answer::Error(code) if code == "invalid_client" => return Err(AccessError::Failed),
            Answer::Error(_) => {
                // An unusable refresh token (invalid_grant, …_expired,
                // …_reused, …): dropped; the person signs in again.
                record.tokens = None;
                self.keep(&record).map_err(|_| AccessError::Failed)?;
                return Err(AccessError::NotConnected);
            }
            Answer::Unreachable => return Err(AccessError::Unreachable),
        };
        let renewed = Tokens {
            access_token: granted.access_token.clone(),
            refresh_token: granted
                .refresh_token
                .clone()
                .unwrap_or_else(|| tokens.refresh_token.clone()),
            id_token: granted
                .id_token
                .clone()
                .unwrap_or_else(|| tokens.id_token.clone()),
            token_type: granted.token_type.clone(),
            expires_at_ms: now.saturating_add(granted.expires_in_s.saturating_mul(1000)),
            earliest_refresh_at_ms: granted
                .earliest_refresh_at
                .map(|seconds| seconds.saturating_mul(1000)),
            scopes: granted
                .scope
                .as_deref()
                .map_or_else(|| tokens.scopes.clone(), scopes),
            saved_at_ms: now,
        };
        let access = Zeroizing::new(renewed.access_token.clone());
        record.tokens = Some(renewed);
        self.keep(&record).map_err(|_| AccessError::Failed)?;
        Ok(access)
    }

    /// `/v1/models`: the models meant for display (`visibility: "list"`),
    /// in the server's order.
    pub(crate) async fn models(self: &Arc<Self>) -> Result<Vec<ChatgptModel>, AccessError> {
        let access = self.access().await?;
        let Some((status, body)) = self
            .exchange(
                self.client
                    .get(format!("{}/models", self.endpoints.api))
                    .bearer_auth(access.as_str())
                    .header("accept", "application/json"),
            )
            .await
        else {
            return Err(AccessError::Unreachable);
        };
        if status == 401 {
            return Err(AccessError::NotConnected);
        }
        if !(200..300).contains(&status) {
            return Err(AccessError::Unreachable);
        }
        let parsed: Value = serde_json::from_slice(&body).map_err(|_| AccessError::Unreachable)?;
        let models = parsed
            .get("models")
            .and_then(Value::as_array)
            .map(|models| {
                models
                    .iter()
                    .filter(|model| model.get("visibility").and_then(Value::as_str) == Some("list"))
                    .filter_map(|model| {
                        let slug = model.get("slug")?.as_str()?;
                        let display = model
                            .get("display_name")
                            .and_then(Value::as_str)
                            .unwrap_or(slug);
                        valid_slug(slug).then(|| ChatgptModel {
                            slug: slug.to_owned(),
                            display_name: display.chars().take(200).collect(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(models)
    }

    /// Picks the model requests name (a slug the person chose from
    /// `/v1/models`).
    pub(crate) async fn select_model(&self, slug: &str) -> Result<(), VaultError> {
        if !valid_slug(slug) {
            return Err(VaultError::Failed);
        }
        self.select_model_unchecked(Some(slug.to_owned())).await
    }

    async fn select_model_unchecked(&self, slug: Option<String>) -> Result<(), VaultError> {
        let _writes = self.writes.lock().await;
        let mut record = self.reload()?.ok_or(VaultError::Failed)?;
        record.model = slug;
        self.keep(&record)
    }

    /// The tokens and items kept, for the tests that scan for them.
    #[cfg(test)]
    pub(crate) fn vault(&self) -> &Vault {
        &self.vault
    }
}

/// A model slug as it may go in a request: visible ASCII, 1–200 bytes.
pub(crate) fn valid_slug(slug: &str) -> bool {
    (1..=200).contains(&slug.len()) && slug.bytes().all(|byte| byte.is_ascii_graphic())
}
