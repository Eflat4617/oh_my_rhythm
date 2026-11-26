//! A fake OpenAI on 127.0.0.1 for ChatGPT 연결's tests: the authorization
//! endpoint (standing for the browser's sign-in: it redirects to the
//! loopback callback), the token endpoint (codes with PKCE, rotating refresh
//! tokens), revocation, a JWKS with an RSA key made in the test (never a
//! real key, never written anywhere), `/v1/models` and `/v1/responses`
//! (server-sent events). It checks what the guide asks of a request and
//! records every request, and every token it issued so tests can scan for
//! them. Never a real account, never the network.
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use num_bigint::BigUint;
use ring::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::oauth::challenge;
use super::vault::Vault;
use super::{Chatgpt, Endpoints, AGENT_NAME, DYNAMIC_CLIENT, RESOURCE, SCOPE};

/// The fake's model slugs, in its order; a third is hidden.
pub(crate) const MODELS: [&str; 2] = ["gpt-test-large", "gpt-test-small"];
pub(crate) const SUBJECT: &str = "user-test-subject";
pub(crate) const EMAIL: &str = "tester@example.com";
const KID: &str = "test-key-1";

/// An RSA key made in the test (2048 bits, e = 65537).
struct TestKey {
    pair: RsaKeyPair,
    n: Vec<u8>,
    e: Vec<u8>,
}

fn small_primes() -> Vec<u32> {
    let limit = 2000_usize;
    let mut composite = vec![false; limit];
    let mut primes = Vec::new();
    for n in 2..limit {
        if !composite[n] {
            primes.push(u32::try_from(n).unwrap());
            let mut multiple = n * n;
            while multiple < limit {
                composite[multiple] = true;
                multiple += n;
            }
        }
    }
    primes
}

fn probably_prime(n: &BigUint) -> bool {
    let one = BigUint::from(1_u32);
    let n_minus_one = n - &one;
    let shift = n_minus_one.trailing_zeros().unwrap();
    let odd = &n_minus_one >> shift;
    'bases: for base in [2_u32, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37] {
        let mut x = BigUint::from(base).modpow(&odd, n);
        if x == one || x == n_minus_one {
            continue;
        }
        for _ in 1..shift {
            x = (&x * &x) % n;
            if x == n_minus_one {
                continue 'bases;
            }
        }
        return false;
    }
    true
}

fn random_prime(bits: usize, primes: &[u32]) -> BigUint {
    loop {
        let mut bytes = vec![0_u8; bits / 8];
        getrandom::fill(&mut bytes).unwrap();
        bytes[0] |= 0xc0;
        *bytes.last_mut().unwrap() |= 1;
        let start = BigUint::from_bytes_be(&bytes);
        let residues: Vec<u32> = primes
            .iter()
            .map(|prime| {
                (&start % BigUint::from(*prime))
                    .to_u32_digits()
                    .first()
                    .copied()
                    .unwrap_or(0)
            })
            .collect();
        for step in (0..4096_u32).step_by(2) {
            if primes
                .iter()
                .zip(&residues)
                .any(|(prime, rest)| (rest + step % prime) % prime == 0)
            {
                continue;
            }
            let candidate = &start + BigUint::from(step);
            if candidate.bits() != bits as u64 {
                break;
            }
            if probably_prime(&candidate) {
                return candidate;
            }
        }
    }
}

fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let len = content.len();
    if len < 0x80 {
        out.push(u8::try_from(len).unwrap());
    } else {
        let bytes: Vec<u8> = len
            .to_be_bytes()
            .into_iter()
            .skip_while(|byte| *byte == 0)
            .collect();
        out.push(0x80 | u8::try_from(bytes.len()).unwrap());
        out.extend(bytes);
    }
    out.extend_from_slice(content);
    out
}

fn integer(value: &BigUint) -> Vec<u8> {
    let mut bytes = value.to_bytes_be();
    if bytes[0] & 0x80 != 0 {
        bytes.insert(0, 0);
    }
    tlv(0x02, &bytes)
}

fn make_key() -> TestKey {
    let primes = small_primes();
    let e = BigUint::from(65_537_u32);
    let one = BigUint::from(1_u32);
    loop {
        let first = random_prime(1024, &primes);
        let second = random_prime(1024, &primes);
        if first == second {
            continue;
        }
        let (p, q) = if first > second {
            (first, second)
        } else {
            (second, first)
        };
        let p1 = &p - &one;
        let q1 = &q - &one;
        let Some(d) = e.modinv(&(&p1 * &q1)) else {
            continue;
        };
        let Some(q_inverse) = q.modinv(&p) else {
            continue;
        };
        let n = &p * &q;
        if n.bits() != 2048 {
            continue;
        }
        let rsa = tlv(
            0x30,
            &[
                integer(&BigUint::from(0_u32)),
                integer(&n),
                integer(&e),
                integer(&d),
                integer(&p),
                integer(&q),
                integer(&(&d % &p1)),
                integer(&(&d % &q1)),
                integer(&q_inverse),
            ]
            .concat(),
        );
        let algorithm = tlv(
            0x30,
            &[
                tlv(
                    0x06,
                    &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01],
                ),
                vec![0x05, 0x00],
            ]
            .concat(),
        );
        let pkcs8 = tlv(
            0x30,
            &[integer(&BigUint::from(0_u32)), algorithm, tlv(0x04, &rsa)].concat(),
        );
        let pair = RsaKeyPair::from_pkcs8(&pkcs8).expect("ring takes the test key");
        return TestKey {
            pair,
            n: n.to_bytes_be(),
            e: e.to_bytes_be(),
        };
    }
}

fn key() -> &'static TestKey {
    static KEY: OnceLock<TestKey> = OnceLock::new();
    KEY.get_or_init(make_key)
}

/// An RS256 JWT of `claims` under the test key (`kid`), its signature
/// spoiled when `corrupt`.
pub(crate) fn sign(claims: &Value, kid: &str, corrupt: bool) -> String {
    let header =
        URL_SAFE_NO_PAD.encode(json!({ "alg": "RS256", "typ": "JWT", "kid": kid }).to_string());
    let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
    let signed = format!("{header}.{payload}");
    let key = key();
    let mut signature = vec![0_u8; key.pair.public().modulus_len()];
    key.pair
        .sign(
            &RSA_PKCS1_SHA256,
            &ring::rand::SystemRandom::new(),
            signed.as_bytes(),
            &mut signature,
        )
        .unwrap();
    if corrupt {
        signature[10] ^= 0x01;
    }
    format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature))
}

/// The test key's JWKS document.
pub(crate) fn jwks() -> Value {
    let key = key();
    json!({ "keys": [{
        "kty": "RSA", "use": "sig", "alg": "RS256", "kid": KID,
        "n": URL_SAFE_NO_PAD.encode(&key.n), "e": URL_SAFE_NO_PAD.encode(&key.e),
    }] })
}

/// What the fake does differently in a test.
#[derive(Clone, Debug)]
pub(crate) struct Behavior {
    /// The person declines in the browser.
    pub(crate) deny: bool,
    /// A new registration's callback leaves out the issued client id.
    pub(crate) omit_client_id: bool,
    /// The callback carries another `state`.
    pub(crate) wrong_state: bool,
    pub(crate) nonce: Option<String>,
    pub(crate) corrupt_signature: bool,
    pub(crate) audience: Option<String>,
    pub(crate) issuer: Option<String>,
    /// Seconds the ID token lives (negative: already expired).
    pub(crate) id_lifetime_s: i64,
    pub(crate) subject: String,
    /// The plan permission is granted.
    pub(crate) plan_usage: bool,
    pub(crate) expires_in: i64,
    /// The code exchange answers `invalid_grant`.
    pub(crate) invalid_grant: bool,
    /// A refresh answers this error code.
    pub(crate) refresh_error: Option<String>,
    pub(crate) refresh_delay: Duration,
    pub(crate) revoke_status: u16,
}

impl Default for Behavior {
    fn default() -> Self {
        Self {
            deny: false,
            omit_client_id: false,
            wrong_state: false,
            nonce: None,
            corrupt_signature: false,
            audience: None,
            issuer: None,
            id_lifetime_s: 3_600,
            subject: SUBJECT.into(),
            plan_usage: true,
            expires_in: 3_600,
            invalid_grant: false,
            refresh_error: None,
            refresh_delay: Duration::ZERO,
            revoke_status: 200,
        }
    }
}

/// A scripted answer of `/v1/responses`.
#[derive(Clone, Debug)]
pub(crate) enum Reply {
    /// Server-sent events, each a JSON event.
    Stream(Vec<Value>),
    /// A status and a JSON body, before any stream.
    Refused(u16, Value),
}

/// The events of a response whose output is `output` (as JSON text, in
/// two deltas), with its usage.
pub(crate) fn stream(output: &Value) -> Reply {
    let text = output.to_string();
    let middle = text
        .char_indices()
        .nth(text.chars().count() / 2)
        .map_or(0, |(at, _)| at);
    Reply::Stream(vec![
        json!({ "type": "response.created", "response": { "status": "in_progress" } }),
        json!({ "type": "response.output_text.delta", "delta": &text[..middle] }),
        json!({ "type": "response.output_text.delta", "delta": &text[middle..] }),
        json!({ "type": "response.completed", "response": {
            "model": MODELS[0],
            "status": "completed",
            "usage": { "input_tokens": 120, "input_tokens_details": { "cached_tokens": 20 },
                       "output_tokens": 30, "total_tokens": 150 },
        } }),
    ])
}

/// One request the fake saw.
#[derive(Clone, Debug)]
pub(crate) struct Seen {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) query: BTreeMap<String, String>,
    pub(crate) form: BTreeMap<String, String>,
    pub(crate) body: String,
    pub(crate) authorization: Option<String>,
}

struct Pending {
    client_id: String,
    challenge: String,
    redirect_uri: String,
    nonce: String,
}

#[derive(Default)]
struct State {
    behavior: Behavior,
    seen: Vec<Seen>,
    pending: HashMap<String, Pending>,
    clients: Vec<String>,
    /// Refresh token → (client, used).
    refresh: HashMap<String, (String, bool)>,
    access: Vec<String>,
    issued: Vec<String>,
    refreshes: u32,
    reused: u32,
    revoked: Vec<String>,
    replies: VecDeque<Reply>,
    output: Option<Value>,
    callbacks: Vec<u16>,
    counter: u32,
}

/// The fake, serving until the test ends.
#[derive(Clone)]
pub(crate) struct FakeOpenai {
    base: String,
    state: Arc<Mutex<State>>,
}

fn now_s() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        .try_into()
        .unwrap()
}

fn distinct(prefix: &str, counter: u32) -> String {
    let mut bytes = [0_u8; 12];
    getrandom::fill(&mut bytes).unwrap();
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("{prefix}-{counter}-{hex}")
}

impl FakeOpenai {
    pub(crate) async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let fake = Self {
            base,
            state: Arc::new(Mutex::new(State::default())),
        };
        let serving = fake.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let fake = serving.clone();
                tokio::spawn(async move { fake.serve(socket).await });
            }
        });
        // Made once per process, before any timer runs.
        let _ = key();
        fake
    }

    /// ChatGPT with a credential store in memory, pointed at this fake.
    pub(crate) fn chatgpt(&self) -> Chatgpt {
        Chatgpt::new(
            Vault::memory(),
            Endpoints::local(&self.base),
            crate::assistant::transport::local_client(),
        )
        .with_sign_in_limit(Duration::from_secs(20))
    }

    pub(crate) fn behave(&self, change: impl FnOnce(&mut Behavior)) {
        change(&mut self.state.lock().unwrap().behavior);
    }

    /// The next `/v1/responses` answers `reply`.
    pub(crate) fn reply(&self, reply: Reply) {
        self.state.lock().unwrap().replies.push_back(reply);
    }

    /// What `/v1/responses` answers once the script is used up.
    pub(crate) fn answer_with(&self, output: Value) {
        self.state.lock().unwrap().output = Some(output);
    }

    pub(crate) fn seen(&self, path: &str) -> Vec<Seen> {
        self.state
            .lock()
            .unwrap()
            .seen
            .iter()
            .filter(|seen| seen.path == path)
            .cloned()
            .collect()
    }

    /// Every token it issued: access, refresh and ID tokens.
    pub(crate) fn tokens(&self) -> Vec<String> {
        self.state.lock().unwrap().issued.clone()
    }

    pub(crate) fn refreshes(&self) -> (u32, u32) {
        let state = self.state.lock().unwrap();
        (state.refreshes, state.reused)
    }

    pub(crate) fn revoked(&self) -> Vec<String> {
        self.state.lock().unwrap().revoked.clone()
    }

    /// The statuses the callback answered the browser.
    pub(crate) fn callbacks(&self) -> Vec<u16> {
        self.state.lock().unwrap().callbacks.clone()
    }

    /// The refresh token the fake would take now.
    pub(crate) fn current_refresh(&self) -> Option<String> {
        self.state
            .lock()
            .unwrap()
            .refresh
            .iter()
            .find(|(_, (_, used))| !used)
            .map(|(token, _)| token.clone())
    }

    /// Opens `url` as the system browser would: the sign-in at the fake
    /// redirects to the callback, which the browser then loads. Returns at
    /// once, as the opener does.
    pub(crate) fn browser(&self) -> impl FnOnce(String) -> std::future::Ready<Result<(), String>> {
        let fake = self.clone();
        move |url: String| {
            tokio::spawn(async move {
                let client = crate::assistant::transport::local_client();
                let Ok(answer) = client.get(&url).send().await else {
                    return;
                };
                let Some(location) = answer
                    .headers()
                    .get("location")
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned)
                else {
                    return;
                };
                if let Ok(callback) = client.get(&location).send().await {
                    fake.state
                        .lock()
                        .unwrap()
                        .callbacks
                        .push(callback.status().as_u16());
                }
            });
            std::future::ready(Ok(()))
        }
    }

    async fn serve(&self, mut socket: TcpStream) {
        let Some((method, target, headers, body)) = read_request(&mut socket).await else {
            return;
        };
        let (path, query) = target.split_once('?').unwrap_or((&target, ""));
        let pairs = |text: &str| -> BTreeMap<String, String> {
            url::form_urlencoded::parse(text.as_bytes())
                .into_owned()
                .collect()
        };
        let seen = Seen {
            method: method.clone(),
            path: path.to_owned(),
            query: pairs(query),
            form: pairs(&body),
            body: body.clone(),
            authorization: headers.get("authorization").cloned(),
        };
        self.state.lock().unwrap().seen.push(seen.clone());
        let (status, content_type, extra, answer) = match (method.as_str(), path) {
            ("GET", "/api/accounts/authorize") => self.authorize(&seen),
            ("POST", "/api/accounts/oauth/token") => self.token(&seen).await,
            ("POST", "/api/accounts/oauth/revoke") => {
                let status = self.state.lock().unwrap().behavior.revoke_status;
                if status == 200 {
                    if let Some(token) = seen.form.get("token") {
                        self.state.lock().unwrap().revoked.push(token.clone());
                    }
                }
                (status, "application/json", String::new(), String::new())
            }
            ("GET", "/.well-known/jwks.json") => {
                (200, "application/json", String::new(), jwks().to_string())
            }
            ("GET", "/v1/models") => self.models(&seen),
            ("POST", "/v1/responses") => self.responses(&seen),
            _ => (404, "text/plain", String::new(), String::new()),
        };
        let reply = format!(
            "HTTP/1.1 {status} X\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n{answer}",
            answer.len()
        );
        let _ = socket.write_all(reply.as_bytes()).await;
        let _ = socket.shutdown().await;
    }

    fn authorize(&self, seen: &Seen) -> (u16, &'static str, String, String) {
        let mut state = self.state.lock().unwrap();
        let query = &seen.query;
        let get = |name: &str| query.get(name).cloned().unwrap_or_default();
        let redirect = get("redirect_uri");
        let valid = get("response_type") == "code"
            && get("code_challenge_method") == "S256"
            && get("scope") == SCOPE
            && get("resource") == RESOURCE
            && redirect.starts_with("http://127.0.0.1:")
            && redirect.ends_with("/auth/callback")
            && get("ext_agent_host_id").starts_with("urn:uuid:")
            && !get("state").is_empty()
            && !get("nonce").is_empty();
        let client = get("client_id");
        let new = client == DYNAMIC_CLIENT;
        let known = state.clients.contains(&client);
        let hint_ok = if new {
            get("agent_name_hint") == AGENT_NAME
        } else {
            known && !query.contains_key("agent_name_hint")
        };
        if !valid || !hint_ok {
            return (400, "text/plain", String::new(), "bad request".into());
        }
        let behavior = state.behavior.clone();
        let given_state = if behavior.wrong_state {
            "not-the-state".to_owned()
        } else {
            get("state")
        };
        let mut location = url::Url::parse(&redirect).unwrap();
        if behavior.deny {
            location
                .query_pairs_mut()
                .append_pair("error", "access_denied")
                .append_pair("state", &given_state);
        } else {
            state.counter += 1;
            let client_id = if new {
                let issued = format!("oaiapp_test_{}", state.counter);
                state.clients.push(issued.clone());
                issued
            } else {
                client
            };
            let code = distinct("code", state.counter);
            state.pending.insert(
                code.clone(),
                Pending {
                    client_id: client_id.clone(),
                    challenge: get("code_challenge"),
                    redirect_uri: redirect.clone(),
                    nonce: get("nonce"),
                },
            );
            let mut pairs = location.query_pairs_mut();
            pairs
                .append_pair("code", &code)
                .append_pair("scope", SCOPE)
                .append_pair("state", &given_state);
            if new && !behavior.omit_client_id {
                pairs.append_pair("client_id", &client_id);
            }
        }
        (
            302,
            "text/plain",
            format!("Location: {location}\r\n"),
            String::new(),
        )
    }

    fn grant(&self, state: &mut State, client_id: &str, nonce: Option<&str>) -> Value {
        state.counter += 1;
        let behavior = state.behavior.clone();
        let access = distinct("at", state.counter);
        let refresh = distinct("rt", state.counter);
        state.access.push(access.clone());
        state
            .refresh
            .insert(refresh.clone(), (client_id.to_owned(), false));
        state.issued.push(access.clone());
        state.issued.push(refresh.clone());
        let scope = if behavior.plan_usage {
            SCOPE.to_owned()
        } else {
            "openid profile email offline_access".to_owned()
        };
        let mut answer = json!({
            "access_token": access,
            "refresh_token": refresh,
            "token_type": "Bearer",
            "expires_in": behavior.expires_in,
            "scope": scope,
        });
        if let Some(nonce) = nonce {
            let now = now_s();
            let claims = json!({
                "iss": behavior.issuer.clone().unwrap_or_else(|| self.base.clone()),
                "sub": behavior.subject,
                "aud": [behavior.audience.clone().unwrap_or_else(|| client_id.to_owned())],
                "nonce": behavior.nonce.clone().unwrap_or_else(|| nonce.to_owned()),
                "email": EMAIL,
                "email_verified": true,
                "sid": "sid_test",
                "iat": now,
                "exp": now + behavior.id_lifetime_s,
            });
            let id_token = sign(&claims, KID, behavior.corrupt_signature);
            state.issued.push(id_token.clone());
            answer["id_token"] = Value::String(id_token);
        }
        answer
    }

    async fn token(&self, seen: &Seen) -> (u16, &'static str, String, String) {
        let form = &seen.form;
        let get = |name: &str| form.get(name).cloned().unwrap_or_default();
        let error = |code: &str| {
            (
                400,
                "application/json",
                String::new(),
                json!({ "error": code }).to_string(),
            )
        };
        if get("resource") != RESOURCE || form.contains_key("client_secret") {
            return error("invalid_request");
        }
        match get("grant_type").as_str() {
            "authorization_code" => {
                let mut state = self.state.lock().unwrap();
                if state.behavior.invalid_grant {
                    return error("invalid_grant");
                }
                let Some(pending) = state.pending.remove(&get("code")) else {
                    return error("invalid_grant");
                };
                if pending.client_id != get("client_id")
                    || pending.redirect_uri != get("redirect_uri")
                    || challenge(&get("code_verifier")) != pending.challenge
                {
                    return error("invalid_grant");
                }
                let answer = self.grant(&mut state, &pending.client_id, Some(&pending.nonce));
                (200, "application/json", String::new(), answer.to_string())
            }
            "refresh_token" => {
                let delay = {
                    let mut state = self.state.lock().unwrap();
                    if form.contains_key("scope") {
                        return error("invalid_request");
                    }
                    if let Some(code) = state.behavior.refresh_error.clone() {
                        return error(&code);
                    }
                    let token = get("refresh_token");
                    match state.refresh.get_mut(&token) {
                        Some((client, used)) if *client == get("client_id") => {
                            if *used {
                                state.reused += 1;
                                return error("refresh_token_reused");
                            }
                            *used = true;
                        }
                        _ => return error("invalid_grant"),
                    }
                    state.refreshes += 1;
                    state.behavior.refresh_delay
                };
                tokio::time::sleep(delay).await;
                let mut state = self.state.lock().unwrap();
                let answer = self.grant(&mut state, &get("client_id"), None);
                (200, "application/json", String::new(), answer.to_string())
            }
            _ => error("unsupported_grant_type"),
        }
    }

    fn bearer_ok(&self, seen: &Seen) -> bool {
        let state = self.state.lock().unwrap();
        seen.authorization
            .as_deref()
            .and_then(|value| value.strip_prefix("Bearer "))
            .is_some_and(|token| state.access.iter().any(|known| known == token))
    }

    fn models(&self, seen: &Seen) -> (u16, &'static str, String, String) {
        if !self.bearer_ok(seen) {
            return (401, "application/json", String::new(), "{}".into());
        }
        let models = json!({ "models": [
            { "slug": MODELS[0], "display_name": "GPT Test Large", "visibility": "list" },
            { "slug": "gpt-test-hidden", "display_name": "Hidden", "visibility": "hide" },
            { "slug": MODELS[1], "display_name": "GPT Test Small", "visibility": "list" },
        ] });
        (200, "application/json", String::new(), models.to_string())
    }

    fn responses(&self, seen: &Seen) -> (u16, &'static str, String, String) {
        if !self.bearer_ok(seen) {
            return (
                401,
                "application/json",
                String::new(),
                json!({ "detail": "not accepted" }).to_string(),
            );
        }
        let reply = {
            let mut state = self.state.lock().unwrap();
            state.replies.pop_front().unwrap_or_else(|| {
                stream(
                    &state
                        .output
                        .clone()
                        .unwrap_or_else(|| json!({ "ok": true })),
                )
            })
        };
        match reply {
            Reply::Refused(status, body) => {
                (status, "application/json", String::new(), body.to_string())
            }
            Reply::Stream(events) => {
                let mut text = String::new();
                for event in events {
                    let kind = event["type"].as_str().unwrap_or("message").to_owned();
                    text.push_str(&format!("event: {kind}\ndata: {event}\n\n"));
                }
                (200, "text/event-stream", String::new(), text)
            }
        }
    }
}

async fn read_request(
    socket: &mut TcpStream,
) -> Option<(String, String, HashMap<String, String>, String)> {
    let mut data = Vec::new();
    let mut buffer = [0_u8; 4096];
    let head_end = loop {
        if let Some(at) = data.windows(4).position(|window| window == b"\r\n\r\n") {
            break at;
        }
        let read = socket.read(&mut buffer).await.ok()?;
        if read == 0 {
            return None;
        }
        data.extend_from_slice(&buffer[..read]);
    };
    let head = String::from_utf8(data[..head_end].to_vec()).ok()?;
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_owned();
    let target = first.next()?.to_owned();
    let headers: HashMap<String, String> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    let length: usize = headers
        .get("content-length")
        .and_then(|length| length.parse().ok())
        .unwrap_or(0);
    let mut body = data[head_end + 4..].to_vec();
    while body.len() < length {
        let read = socket.read(&mut buffer).await.ok()?;
        if read == 0 {
            return None;
        }
        body.extend_from_slice(&buffer[..read]);
    }
    Some((method, target, headers, String::from_utf8(body).ok()?))
}
