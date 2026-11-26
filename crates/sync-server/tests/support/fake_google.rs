//! Fake OAuth and FCM servers on 127.0.0.1 for the push tests: the token
//! endpoint checks the service account's JWT (RS256 under the test key, the
//! issuer, scope, audience and an hour's lifetime) and issues numbered access
//! tokens; the send endpoint checks the token and records each request
//! whole. Either answers what a test scripted, else success.

use std::collections::{HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, Response};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};

/// An answer a test scripted.
#[derive(Clone, Debug)]
pub struct Scripted {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: String,
}

impl Scripted {
    pub fn new(status: u16, body: Value) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: body.to_string(),
        }
    }

    pub fn retry_after(mut self, seconds: u32) -> Self {
        self.headers.push(("retry-after", seconds.to_string()));
        self
    }

    /// An FCM error with its `errorCode`.
    pub fn fcm_error(status: u16, code: &str) -> Self {
        Self::new(
            status,
            json!({"error": {"code": status, "message": "scripted", "status": "SCRIPTED", "details": [
                {"@type": "type.googleapis.com/google.firebase.fcm.v1.FcmError", "errorCode": code}
            ]}}),
        )
    }
}

/// A token request as received and checked.
#[derive(Clone, Debug)]
pub struct TokenRequest {
    /// The whole body as sent.
    pub raw: String,
    /// The JWT's claims, when its signature held.
    pub claims: Option<Value>,
    pub header: Option<Value>,
}

/// A send request as received.
#[derive(Clone, Debug)]
pub struct Sent {
    pub path: String,
    pub authorization: String,
    /// Every header's name and value.
    pub headers: Vec<(String, String)>,
    pub raw: String,
    pub json: Value,
    pub status: u16,
}

#[derive(Default)]
struct Inner {
    public_key: Vec<u8>,
    email: String,
    project: String,
    audience: String,
    issued: Vec<String>,
    valid: HashSet<String>,
    tokens: Vec<TokenRequest>,
    sends: Vec<Sent>,
    token_answers: VecDeque<Scripted>,
    send_answers: VecDeque<Scripted>,
}

pub struct FakeGoogle {
    pub origin: String,
    inner: Arc<Mutex<Inner>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeGoogle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn respond(answer: &Scripted) -> Response<Body> {
    let mut response = Response::builder()
        .status(answer.status)
        .header("content-type", "application/json");
    for (name, value) in &answer.headers {
        response = response.header(*name, value);
    }
    response.body(Body::from(answer.body.clone())).unwrap()
}

/// The claims of `jwt` when it is three parts signed RS256 by `public_key`.
fn verify(jwt: &str, public_key: &[u8]) -> Option<(Value, Value)> {
    let mut parts = jwt.split('.');
    let (header, claims, signature) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let signature = URL_SAFE_NO_PAD.decode(signature).ok()?;
    ring::signature::UnparsedPublicKey::new(
        &ring::signature::RSA_PKCS1_2048_8192_SHA256,
        public_key,
    )
    .verify(format!("{header}.{claims}").as_bytes(), &signature)
    .ok()?;
    let header: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(header).ok()?).ok()?;
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(claims).ok()?).ok()?;
    Some((header, claims))
}

async fn handle(State(inner): State<Arc<Mutex<Inner>>>, request: Request<Body>) -> Response<Body> {
    let path = request.uri().path().to_owned();
    let headers: Vec<(String, String)> = request
        .headers()
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_str().unwrap_or("").to_owned()))
        .collect();
    let authorization = request
        .headers()
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let bytes = axum::body::to_bytes(request.into_body(), usize::MAX)
        .await
        .unwrap();
    let raw = String::from_utf8_lossy(&bytes).into_owned();
    let mut inner = inner.lock().unwrap();
    if path == "/token" {
        let assertion = raw
            .strip_prefix(
                "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer&assertion=",
            )
            .unwrap_or("");
        let checked = verify(assertion, &inner.public_key).filter(|(header, claims)| {
            header["alg"] == "RS256"
                && header["kid"] == "0123456789abcdef0123456789abcdef01234567"
                && claims["iss"] == inner.email.as_str()
                && claims["scope"] == "https://www.googleapis.com/auth/firebase.messaging"
                && claims["aud"] == inner.audience.as_str()
                && claims["exp"]
                    .as_i64()
                    .zip(claims["iat"].as_i64())
                    .is_some_and(|(exp, iat)| exp - iat == 3600)
        });
        inner.tokens.push(TokenRequest {
            raw: raw.clone(),
            header: checked.as_ref().map(|(header, _)| header.clone()),
            claims: checked.as_ref().map(|(_, claims)| claims.clone()),
        });
        if let Some(answer) = inner.token_answers.pop_front() {
            return respond(&answer);
        }
        if checked.is_none() {
            return respond(&Scripted::new(400, json!({"error": "invalid_grant"})));
        }
        let token = format!("ya29.fake-access-{}", inner.issued.len() + 1);
        inner.issued.push(token.clone());
        inner.valid.insert(token.clone());
        return respond(&Scripted::new(
            200,
            json!({"access_token": token, "expires_in": 3599, "token_type": "Bearer"}),
        ));
    }
    let expected = format!("/v1/projects/{}/messages:send", inner.project);
    let token = authorization
        .strip_prefix("Bearer ")
        .unwrap_or("")
        .to_owned();
    let answer = if path != expected {
        Scripted::new(404, json!({"error": {"code": 404, "status": "NOT_FOUND"}}))
    } else if !inner.valid.contains(&token) {
        Scripted::new(
            401,
            json!({"error": {"code": 401, "status": "UNAUTHENTICATED"}}),
        )
    } else if let Some(answer) = inner.send_answers.pop_front() {
        answer
    } else {
        Scripted::new(
            200,
            json!({"name": format!("projects/{}/messages/{}", inner.project, inner.sends.len() + 1)}),
        )
    };
    inner.sends.push(Sent {
        path,
        authorization,
        headers,
        json: serde_json::from_str(&raw).unwrap_or(Value::Null),
        raw,
        status: answer.status,
    });
    respond(&answer)
}

impl FakeGoogle {
    pub async fn start(project: &str, email: &str, public_key: &[u8]) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address: SocketAddr = listener.local_addr().unwrap();
        let origin = format!("http://{address}");
        let inner = Arc::new(Mutex::new(Inner {
            public_key: public_key.to_vec(),
            email: email.to_owned(),
            project: project.to_owned(),
            audience: format!("{origin}/token"),
            ..Inner::default()
        }));
        let router = axum::Router::new()
            .fallback(handle)
            .with_state(Arc::clone(&inner));
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Self {
            origin,
            inner,
            task,
        }
    }

    pub fn token_uri(&self) -> String {
        format!("{}/token", self.origin)
    }

    pub fn tokens(&self) -> Vec<TokenRequest> {
        self.inner.lock().unwrap().tokens.clone()
    }

    pub fn sends(&self) -> Vec<Sent> {
        self.inner.lock().unwrap().sends.clone()
    }

    /// The access tokens issued so far.
    pub fn issued(&self) -> Vec<String> {
        self.inner.lock().unwrap().issued.clone()
    }

    /// Makes every token issued so far stop working (as one that expired).
    pub fn expire_tokens(&self) {
        self.inner.lock().unwrap().valid.clear();
    }

    pub fn script_send(&self, answer: Scripted) {
        self.inner.lock().unwrap().send_answers.push_back(answer);
    }

    pub fn script_token(&self, answer: Scripted) {
        self.inner.lock().unwrap().token_answers.push_back(answer);
    }
}
