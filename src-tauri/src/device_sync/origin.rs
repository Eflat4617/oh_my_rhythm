//! The paired server's address (PHASE5-PLAN §2.6, §2.9): one origin,
//! `https://host[:port]`, under which every request goes to `/v1/*`. A
//! login goes to the Rhythm 계정 server written here, [`ACCOUNT_SERVER`]
//! (DECISIONS U48); a development build may name another
//! ([`ACCOUNT_SERVER_OVERRIDE`]), checked and normalized here as every
//! origin is. A development build also takes plain `http://` to a loopback
//! IP address (a server on this machine, `http://127.0.0.1:7820`); a release
//! build takes HTTPS only, and only the one address.
use std::fmt;
use std::path::Path;

const MAX_ORIGIN_BYTES: usize = 512;

pub(crate) const EMPTY: &str = "서버 주소를 입력해 주세요.";
const MALFORMED: &str = "서버 주소 형식을 확인해 주세요. 예: https://rhythm.example.ts.net";
const NOT_HTTPS: &str = "서버 주소는 https://로 시작해야 합니다.";
const USER_INFO: &str = "서버 주소에 사용자 이름이나 비밀번호를 넣을 수 없습니다.";
const QUERY: &str = "서버 주소에 ?나 # 뒤의 부분을 넣을 수 없습니다.";
const PATH: &str = "서버 주소에는 경로를 넣을 수 없습니다. https://와 호스트 이름만 입력해 주세요.";
const TOO_LONG: &str = "서버 주소가 너무 깁니다.";
const BAD_OVERRIDE: &str = "개발용 계정 서버 주소(RHYTHM_ACCOUNT_SERVER)의 형식을 확인해 주세요.";

/// The Rhythm 계정 server every device logs in to (DECISIONS U48): where a
/// login and an invitation go. A profile logged in already keeps the origin
/// it saved then.
pub(crate) const ACCOUNT_SERVER: &str = "https://rhythm.type-allegro.dev";

/// A development build's stand-in for [`ACCOUNT_SERVER`], from the
/// environment: the tests' and the real-window checks' local server
/// (`http://127.0.0.1:<port>`). A release build never reads it.
pub(crate) const ACCOUNT_SERVER_OVERRIDE: &str = "RHYTHM_ACCOUNT_SERVER";

/// The same stand-in on Android, whose app has no environment a check can
/// set: a development build reads it from this file in the app's data
/// folder, which `scripts/android-app-check.mjs` writes with `run-as` and
/// removes (as the development feed's `check-feed.json`).
#[cfg(target_os = "android")]
pub(crate) const ACCOUNT_SERVER_FILE: &str = "check-account-server.txt";

/// Where a login or an invitation goes: [`ACCOUNT_SERVER`], or in a
/// development build the origin [`ACCOUNT_SERVER_OVERRIDE`] names. An
/// override that is not an origin is refused rather than passed over, so a
/// check never reaches the real server by mistake.
pub(crate) fn account_server(data_root: &Path) -> Result<Origin, &'static str> {
    chosen(cfg!(debug_assertions), || development_override(data_root))
}

/// The account server for a build: `read` runs only in a development one.
fn chosen(
    development: bool,
    read: impl FnOnce() -> Option<String>,
) -> Result<Origin, &'static str> {
    match development.then(read).flatten() {
        Some(text) => Origin::parse(&text).map_err(|_| BAD_OVERRIDE),
        None => Ok(Origin(ACCOUNT_SERVER.to_owned())),
    }
}

#[cfg(not(target_os = "android"))]
fn development_override(_data_root: &Path) -> Option<String> {
    std::env::var(ACCOUNT_SERVER_OVERRIDE)
        .ok()
        .filter(|text| !text.trim().is_empty())
}

#[cfg(target_os = "android")]
fn development_override(data_root: &Path) -> Option<String> {
    let path = data_root.join(ACCOUNT_SERVER_FILE);
    if std::fs::metadata(&path).ok()?.len() > MAX_ORIGIN_BYTES as u64 {
        return Some(String::new());
    }
    std::fs::read_to_string(path)
        .ok()
        .filter(|text| !text.trim().is_empty())
}

/// A checked server origin: the scheme and host in lower case, a default
/// port dropped, no path.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Origin(String);

impl Origin {
    /// Checks and normalizes an address as typed. The error is the Korean
    /// message for the field; it never repeats the address.
    pub(crate) fn parse(text: &str) -> Result<Self, &'static str> {
        let text = text.trim();
        if text.is_empty() {
            return Err(EMPTY);
        }
        if text.len() > MAX_ORIGIN_BYTES {
            return Err(TOO_LONG);
        }
        // A host typed in another script would be sent as punycode the
        // person never saw.
        if !text.is_ascii()
            || text
                .bytes()
                .any(|byte| byte.is_ascii_control() || byte == b' ')
        {
            return Err(MALFORMED);
        }
        let url = url::Url::parse(text).map_err(|_| MALFORMED)?;
        match url.scheme() {
            "https" => {}
            "http" if loopback_http_allowed() && is_loopback(&url) => {}
            _ => return Err(NOT_HTTPS),
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(USER_INFO);
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err(QUERY);
        }
        if !matches!(url.path(), "" | "/") {
            return Err(PATH);
        }
        if url.host_str().is_none_or(str::is_empty) {
            return Err(MALFORMED);
        }
        let origin = url.origin().ascii_serialization();
        if origin.len() > MAX_ORIGIN_BYTES || origin.len() < 8 {
            return Err(TOO_LONG);
        }
        Ok(Self(origin))
    }

    /// An origin the config row keeps: checked again, so a row a newer or
    /// a damaged build wrote never sends anywhere else.
    pub(crate) fn stored(text: &str) -> Option<Self> {
        Self::parse(text).ok().filter(|origin| origin.0 == text)
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether this is the development form: plain HTTP to this machine.
    pub(crate) fn is_plain_http(&self) -> bool {
        self.0.starts_with("http://")
    }

    /// A plain-HTTP origin of a test server on this machine, whatever the
    /// build. Production origins come only from [`Origin::parse`].
    #[cfg(test)]
    pub(crate) fn local(address: std::net::SocketAddr) -> Self {
        Self(format!("http://{address}"))
    }
}

impl fmt::Debug for Origin {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_tuple("Origin").field(&self.0).finish()
    }
}

/// Plain HTTP is for development: a debug build (and its tests) takes it
/// to a loopback address, a release build never.
fn loopback_http_allowed() -> bool {
    cfg!(debug_assertions)
}

fn is_loopback(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_becomes_its_origin() {
        for (typed, origin) in [
            (
                "https://Rhythm.Example.ts.net",
                "https://rhythm.example.ts.net",
            ),
            (
                "  https://rhythm.example.ts.net/  ",
                "https://rhythm.example.ts.net",
            ),
            (
                "https://rhythm.example.ts.net:443",
                "https://rhythm.example.ts.net",
            ),
            ("https://sync.example:8443/", "https://sync.example:8443"),
            ("https://[::1]:9443", "https://[::1]:9443"),
            ("http://127.0.0.1:7820", "http://127.0.0.1:7820"),
            ("http://[::1]:7820/", "http://[::1]:7820"),
        ] {
            let parsed = Origin::parse(typed).unwrap();
            assert_eq!(parsed.as_str(), origin, "{typed}");
            assert_eq!(Origin::stored(origin), Some(parsed));
        }
        assert!(Origin::parse("http://127.0.0.1:7820")
            .unwrap()
            .is_plain_http());
        assert!(!Origin::parse("https://a.example").unwrap().is_plain_http());
        assert_eq!(Origin::stored("https://A.example"), None);
        assert_eq!(Origin::stored("https://a.example/v1"), None);
    }

    #[test]
    fn a_login_goes_to_the_account_server_written_here() {
        let origin = chosen(false, || None).unwrap();
        assert_eq!(origin.as_str(), ACCOUNT_SERVER);
        // The constant is an origin as a profile keeps one.
        assert_eq!(Origin::stored(ACCOUNT_SERVER), Some(origin));
        assert!(!Origin::stored(ACCOUNT_SERVER).unwrap().is_plain_http());
    }

    #[test]
    fn a_release_build_never_reads_the_override() {
        let origin = chosen(false, || panic!("a release build read the override")).unwrap();
        assert_eq!(origin.as_str(), ACCOUNT_SERVER);
    }

    #[test]
    fn a_development_build_takes_the_override_as_an_origin() {
        let origin = chosen(true, || Some(" http://127.0.0.1:7820/ ".to_owned())).unwrap();
        assert_eq!(origin.as_str(), "http://127.0.0.1:7820");
        assert_eq!(chosen(true, || None).unwrap().as_str(), ACCOUNT_SERVER);
        // A wrong one is refused, never passed over to the real server.
        for wrong in [
            "127.0.0.1:7820",
            "http://10.0.0.2:7820",
            "https://a.example/v1",
            "",
        ] {
            assert_eq!(
                chosen(true, || Some(wrong.to_owned())),
                Err(BAD_OVERRIDE),
                "{wrong:?}"
            );
        }
        assert!(BAD_OVERRIDE.chars().any(|c| ('가'..='힣').contains(&c)));
    }

    #[test]
    fn only_an_https_origin_or_loopback_http_is_taken() {
        for (typed, message) in [
            ("", EMPTY),
            ("  ", EMPTY),
            ("http://rhythm.example.ts.net", NOT_HTTPS),
            ("http://localhost:7820", NOT_HTTPS),
            ("http://10.0.0.2:7820", NOT_HTTPS),
            ("http://100.64.0.1", NOT_HTTPS),
            ("ftp://rhythm.example", NOT_HTTPS),
            ("ws://127.0.0.1:7820", NOT_HTTPS),
            ("rhythm.example.ts.net", MALFORMED),
            ("https://", MALFORMED),
            ("https://user@rhythm.example", USER_INFO),
            ("https://user:secret@rhythm.example", USER_INFO),
            ("https://rhythm.example/?a=1", QUERY),
            ("https://rhythm.example/#top", QUERY),
            ("https://rhythm.example/sync", PATH),
            ("https://rhythm.example/v1/", PATH),
            ("https://rhythm example", MALFORMED),
            ("https://예시.한국", MALFORMED),
        ] {
            assert_eq!(Origin::parse(typed), Err(message), "{typed:?}");
        }
        let long = format!("https://{}.example", "a".repeat(600));
        assert_eq!(Origin::parse(&long), Err(TOO_LONG));
        for message in [
            EMPTY, MALFORMED, NOT_HTTPS, USER_INFO, QUERY, PATH, TOO_LONG,
        ] {
            assert!(
                message.chars().any(|c| ('가'..='힣').contains(&c)),
                "{message}"
            );
        }
    }
}
