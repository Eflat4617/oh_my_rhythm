//! The sign-in's pieces (developers.openai.com/siwc/token-sharing-open-source,
//! "Sign in"): the fresh `state`, `nonce` and PKCE (S256) of each attempt,
//! the authorization address, the loopback callback on `127.0.0.1` (never
//! `localhost`) at an available port and `/auth/callback`, and the form
//! posts to the token and revocation endpoints. No client secret: a
//! public client.
use std::collections::HashMap;
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use zeroize::Zeroizing;

use ohmydate_llm::AbortSignal;

use super::{Endpoints, AGENT_NAME, DYNAMIC_CLIENT, RESOURCE, SCOPE};

/// The callback's path; only the port may vary.
pub(crate) const CALLBACK_PATH: &str = "/auth/callback";
/// The longest request head the callback reads.
const MAX_HEAD_BYTES: usize = 16 * 1024;
/// How long one connection to the callback may take to send its head.
const HEAD_LIMIT: Duration = Duration::from_secs(5);

/// A fresh random value: 32 bytes of the OS's random source, base64url.
pub(crate) fn random_value() -> Result<Zeroizing<String>, String> {
    let mut bytes = Zeroizing::new([0_u8; 32]);
    getrandom::fill(bytes.as_mut()).map_err(|error| error.to_string())?;
    Ok(Zeroizing::new(URL_SAFE_NO_PAD.encode(bytes.as_ref())))
}

/// The PKCE challenge of `verifier`: base64url SHA-256, no padding.
pub(crate) fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// One attempt's secrets, kept until its callback is handled.
pub(crate) struct Attempt {
    pub(crate) state: Zeroizing<String>,
    pub(crate) nonce: Zeroizing<String>,
    pub(crate) verifier: Zeroizing<String>,
}

impl Attempt {
    pub(crate) fn new() -> Result<Self, String> {
        Ok(Self {
            state: random_value()?,
            nonce: random_value()?,
            verifier: random_value()?,
        })
    }
}

/// Which client the authorization asks for.
pub(crate) enum Client<'a> {
    /// The first sign-in on this device: dynamic registration.
    Register,
    /// A registration this device keeps, by its issued client id.
    Issued {
        client_id: &'a str,
        /// The retained ID token, while this device still holds one.
        id_token_hint: Option<&'a str>,
        login_hint: Option<&'a str>,
        /// Ask for consent again: the plan permission was not granted.
        consent: bool,
    },
}

/// The authorization address (each value URL-encoded).
pub(crate) fn authorize_url(
    endpoints: &Endpoints,
    client: &Client<'_>,
    host_id: &str,
    redirect_uri: &str,
    attempt: &Attempt,
) -> Result<String, String> {
    let mut url = url::Url::parse(&endpoints.authorize).map_err(|error| error.to_string())?;
    {
        let mut query = url.query_pairs_mut();
        match client {
            Client::Register => {
                query.append_pair("client_id", DYNAMIC_CLIENT);
                query.append_pair("agent_name_hint", AGENT_NAME);
            }
            Client::Issued { client_id, .. } => {
                query.append_pair("client_id", client_id);
            }
        }
        query.append_pair("ext_agent_host_id", host_id);
        if let Client::Issued {
            id_token_hint,
            login_hint,
            consent,
            ..
        } = client
        {
            if let Some(hint) = id_token_hint {
                query.append_pair("id_token_hint", hint);
            }
            if let Some(hint) = login_hint {
                query.append_pair("login_hint", hint);
            }
            if *consent {
                query.append_pair("prompt", "consent");
            }
        }
        query
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("scope", SCOPE)
            .append_pair("resource", RESOURCE)
            .append_pair("state", &attempt.state)
            .append_pair("nonce", &attempt.nonce)
            .append_pair("code_challenge_method", "S256")
            .append_pair("code_challenge", &challenge(&attempt.verifier));
    }
    Ok(url.into())
}

/// What the browser brought back to the callback with the right `state`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Callback {
    Code {
        code: Zeroizing<String>,
        client_id: Option<String>,
    },
    /// An OAuth `error` (`access_denied` when the person declined).
    Error(String),
}

/// Why waiting for the callback ended without one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Waiting {
    /// The attempt was cancelled (another sign-in, 끊기, 취소).
    Cancelled,
    /// Nothing came in time.
    TimedOut,
    /// The listener failed.
    Failed,
}

/// The loopback listener of one attempt.
pub(crate) struct Listener {
    listener: TcpListener,
    redirect_uri: String,
}

impl Listener {
    /// Listens on `127.0.0.1` at a port the OS picks.
    pub(crate) async fn bind() -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        Ok(Self {
            listener,
            redirect_uri: format!("http://127.0.0.1:{port}{CALLBACK_PATH}"),
        })
    }

    /// The exact callback address of this attempt.
    pub(crate) fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// Waits for the callback that carries `state`: other paths get a 404,
    /// a request with another or no `state` a 400 page (and the wait goes
    /// on: a page cannot end the attempt), the right one the closing page.
    pub(crate) async fn wait(
        &self,
        state: &str,
        signal: &AbortSignal,
        limit: Duration,
    ) -> Result<Callback, Waiting> {
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let accepted = tokio::select! {
                biased;
                () = signal.aborted() => return Err(Waiting::Cancelled),
                () = tokio::time::sleep_until(deadline) => return Err(Waiting::TimedOut),
                accepted = self.listener.accept() => accepted,
            };
            let Ok((mut socket, peer)) = accepted else {
                return Err(Waiting::Failed);
            };
            if !peer.ip().is_loopback() {
                continue;
            }
            let head = tokio::time::timeout(HEAD_LIMIT, read_head(&mut socket)).await;
            let Ok(Some(head)) = head else {
                continue;
            };
            match answer(&head, state) {
                Handled::NotHere => respond(&mut socket, 404, NOT_HERE).await,
                Handled::WrongState => respond(&mut socket, 400, FAILED_PAGE).await,
                Handled::Done(callback) => {
                    let page = match &callback {
                        Callback::Code { .. } => DONE_PAGE,
                        Callback::Error(_) => FAILED_PAGE,
                    };
                    respond(&mut socket, 200, page).await;
                    return Ok(callback);
                }
            }
        }
    }
}

const DONE_PAGE: &str = "ChatGPT 연결을 마쳤습니다. 이 창을 닫고 Rhythm으로 돌아가세요.";
const FAILED_PAGE: &str =
    "ChatGPT 연결을 마치지 못했습니다. 이 창을 닫고 Rhythm에서 다시 시도해 주세요.";
const NOT_HERE: &str = "찾는 페이지가 없습니다.";

enum Handled {
    NotHere,
    WrongState,
    Done(Callback),
}

/// Reads a request head (up to the blank line), or none.
async fn read_head(socket: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut buffer = [0_u8; 2048];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = socket.read(&mut buffer).await.ok()?;
        if read == 0 || head.len() + read > MAX_HEAD_BYTES {
            return None;
        }
        head.extend_from_slice(&buffer[..read]);
    }
    String::from_utf8(head).ok()
}

fn answer(head: &str, state: &str) -> Handled {
    let mut line = head.lines().next().unwrap_or("").split(' ');
    let (Some("GET"), Some(target)) = (line.next(), line.next()) else {
        return Handled::NotHere;
    };
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path != CALLBACK_PATH {
        return Handled::NotHere;
    }
    let params: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
        .into_owned()
        .collect();
    let same_state = params.get("state").is_some_and(|given| {
        // Compared in full whatever the first difference.
        given.len() == state.len()
            && given
                .bytes()
                .zip(state.bytes())
                .fold(0_u8, |acc, (a, b)| acc | (a ^ b))
                == 0
    });
    if !same_state {
        return Handled::WrongState;
    }
    if let Some(error) = params.get("error") {
        return Handled::Done(Callback::Error(error.chars().take(64).collect()));
    }
    match params.get("code") {
        Some(code) if !code.is_empty() => Handled::Done(Callback::Code {
            code: Zeroizing::new(code.clone()),
            client_id: params.get("client_id").cloned().filter(|id| !id.is_empty()),
        }),
        _ => Handled::Done(Callback::Error("invalid_request".into())),
    }
}

async fn respond(socket: &mut TcpStream, status: u16, text: &str) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        _ => "Not Found",
    };
    let body = format!(
        "<!doctype html><html lang=\"ko\"><meta charset=\"utf-8\"><title>Rhythm</title><p>{text}</p></html>"
    );
    let reply = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = socket.write_all(reply.as_bytes()).await;
    let _ = socket.shutdown().await;
}

/// A form body (`application/x-www-form-urlencoded`). It may hold a code,
/// a verifier or a refresh token: the caller drops it cleared.
pub(crate) fn form(pairs: &[(&str, &str)]) -> Zeroizing<String> {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (name, value) in pairs {
        serializer.append_pair(name, value);
    }
    Zeroizing::new(serializer.finish())
}
