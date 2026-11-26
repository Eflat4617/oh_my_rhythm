//! The ID token's check (developers.openai.com/siwc, "Validate the ID token
//! and ChatGPT plan permission"; the website guide's "Verify the ID token"):
//! an RS256 JWT whose signature verifies with a key of OpenAI's published
//! JWKS (`kid`), whose `iss` is the issuer exactly, whose `aud` names the
//! issued client id, which has not expired (five seconds of clock skew),
//! which carries `iat`, the nonce this attempt made and a subject. Any
//! other algorithm, `none` included, is refused. Nothing here is logged.
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ring::signature::{RsaPublicKeyComponents, RSA_PKCS1_2048_8192_SHA256};
use serde_json::Value;

/// The clock skew allowed on `exp`, in seconds.
const SKEW_S: i64 = 5;
/// The largest token read.
const MAX_TOKEN_BYTES: usize = 16 * 1024;

/// Why an ID token was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    /// Not a JWT, or not one this check reads.
    Malformed,
    /// Not RS256.
    Algorithm,
    /// No key of the JWKS has its `kid`.
    UnknownKey,
    Signature,
    Issuer,
    Audience,
    Expired,
    Nonce,
    Subject,
}

/// What the check must find.
pub(crate) struct Expect<'a> {
    pub(crate) issuer: &'a str,
    pub(crate) client_id: &'a str,
    pub(crate) nonce: &'a str,
    pub(crate) now_s: i64,
}

/// The validated identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Identity {
    pub(crate) subject: String,
    pub(crate) email: Option<String>,
}

/// One RSA key of a JWKS.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Key {
    kid: String,
    n: Vec<u8>,
    e: Vec<u8>,
}

/// The RSA signing keys of a JWKS document; other keys are left out.
pub(crate) fn keys(document: &[u8]) -> Vec<Key> {
    let Ok(parsed) = serde_json::from_slice::<Value>(document) else {
        return Vec::new();
    };
    let Some(keys) = parsed.get("keys").and_then(Value::as_array) else {
        return Vec::new();
    };
    keys.iter()
        .filter_map(|key| {
            let text = |name: &str| key.get(name).and_then(Value::as_str);
            if text("kty") != Some("RSA")
                || text("use").is_some_and(|usage| usage != "sig")
                || text("alg").is_some_and(|alg| alg != "RS256")
            {
                return None;
            }
            Some(Key {
                kid: text("kid")?.to_owned(),
                n: URL_SAFE_NO_PAD.decode(text("n")?).ok()?,
                e: URL_SAFE_NO_PAD.decode(text("e")?).ok()?,
            })
        })
        .collect()
}

/// Whether `keys` hold the key `kid`.
pub(crate) fn has_kid(keys: &[Key], kid: &str) -> bool {
    keys.iter().any(|key| key.kid == kid)
}

/// The `kid` a token's header names, to know whether the JWKS must be
/// fetched again.
pub(crate) fn kid(token: &str) -> Option<String> {
    let header = token.split('.').next()?;
    let header: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(header).ok()?).ok()?;
    header.get("kid")?.as_str().map(str::to_owned)
}

/// Checks `token` against `keys` and `expect`.
pub(crate) fn verify(token: &str, keys: &[Key], expect: &Expect<'_>) -> Result<Identity, Refused> {
    if token.len() > MAX_TOKEN_BYTES {
        return Err(Refused::Malformed);
    }
    let mut parts = token.split('.');
    let (Some(header), Some(payload), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(Refused::Malformed);
    };
    let decode = |part: &str| URL_SAFE_NO_PAD.decode(part).map_err(|_| Refused::Malformed);
    let header: Value = serde_json::from_slice(&decode(header)?).map_err(|_| Refused::Malformed)?;
    if header.get("alg").and_then(Value::as_str) != Some("RS256") {
        return Err(Refused::Algorithm);
    }
    let kid = header
        .get("kid")
        .and_then(Value::as_str)
        .ok_or(Refused::UnknownKey)?;
    let key = keys
        .iter()
        .find(|key| key.kid == kid)
        .ok_or(Refused::UnknownKey)?;
    let signed = &token[..header_len(token)];
    RsaPublicKeyComponents {
        n: &key.n,
        e: &key.e,
    }
    .verify(
        &RSA_PKCS1_2048_8192_SHA256,
        signed.as_bytes(),
        &decode(signature)?,
    )
    .map_err(|_| Refused::Signature)?;
    let claims: Value =
        serde_json::from_slice(&decode(payload)?).map_err(|_| Refused::Malformed)?;
    if claims.get("iss").and_then(Value::as_str) != Some(expect.issuer) {
        return Err(Refused::Issuer);
    }
    let audience = match claims.get("aud") {
        Some(Value::String(one)) => one == expect.client_id,
        Some(Value::Array(many)) => many
            .iter()
            .any(|one| one.as_str() == Some(expect.client_id)),
        _ => false,
    };
    if !audience {
        return Err(Refused::Audience);
    }
    let expires = claims.get("exp").and_then(Value::as_i64);
    if claims.get("iat").and_then(Value::as_i64).is_none()
        || expires.is_none_or(|exp| expect.now_s > exp.saturating_add(SKEW_S))
    {
        return Err(Refused::Expired);
    }
    if claims.get("nonce").and_then(Value::as_str) != Some(expect.nonce) {
        return Err(Refused::Nonce);
    }
    let subject = claims
        .get("sub")
        .and_then(Value::as_str)
        .filter(|subject| !subject.trim().is_empty() && subject.len() <= 512)
        .ok_or(Refused::Subject)?;
    if claims
        .get("sid")
        .is_some_and(|sid| sid.as_str().is_none_or(|sid| sid.trim().is_empty()))
    {
        return Err(Refused::Malformed);
    }
    let email = claims
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|email| {
            !email.is_empty() && email.len() <= 320 && !email.contains(char::is_control)
        })
        .map(str::to_owned);
    Ok(Identity {
        subject: subject.to_owned(),
        email,
    })
}

/// The length of `header.payload`, the signed input.
fn header_len(token: &str) -> usize {
    token.rfind('.').unwrap_or(0)
}
