//! The AI 도우미's address (PHASE3-PLAN §2.2, DECISIONS D24): the one
//! OpenAI-compatible base URL the user entered. Only an HTTPS URL without user
//! information, query or fragment, whose host is ASCII and at most 64
//! characters long, is accepted. Its origin names the API key's item in the
//! OS credential store, and its host is the provider id a consent records,
//! so another host needs another consent and never receives this one's key.

const MAX_URL_BYTES: usize = 512;
const MAX_HOST_CHARS: usize = 64;

pub(crate) const EMPTY: &str = "주소를 입력해 주세요.";
const MALFORMED: &str = "주소 형식을 확인해 주세요. 예: https://api.deepseek.com";
const NOT_HTTPS: &str = "주소는 https://로 시작해야 합니다.";
const USER_INFO: &str = "주소에 사용자 이름이나 비밀번호를 넣을 수 없습니다.";
const QUERY: &str = "주소에 ?나 # 뒤의 부분을 넣을 수 없습니다.";
const HOST: &str = "주소의 호스트는 영문, 숫자와 기호 64자 이내여야 합니다.";
const TOO_LONG: &str = "주소가 너무 깁니다.";

/// A checked address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Endpoint {
    base_url: String,
    origin: String,
    host: String,
}

impl Endpoint {
    /// Checks and normalizes an address: the scheme and host in lower case,
    /// a default port dropped, trailing slashes removed. The error is the
    /// Korean message for the field.
    pub(crate) fn parse(text: &str) -> Result<Self, &'static str> {
        let text = text.trim();
        if text.is_empty() {
            return Err(EMPTY);
        }
        if text.len() > MAX_URL_BYTES {
            return Err(TOO_LONG);
        }
        // An address the user typed in another script would reach a punycode
        // host that the consent dialog could not show as typed.
        if !text.is_ascii() {
            return Err(HOST);
        }
        if text
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b' ')
        {
            return Err(MALFORMED);
        }
        let url = url::Url::parse(text).map_err(|_| MALFORMED)?;
        if url.scheme() != "https" {
            return Err(NOT_HTTPS);
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(USER_INFO);
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err(QUERY);
        }
        let host = url
            .host_str()
            .filter(|host| !host.is_empty())
            .ok_or(MALFORMED)?;
        if host.chars().count() > MAX_HOST_CHARS {
            return Err(HOST);
        }
        Ok(Self {
            origin: url.origin().ascii_serialization(),
            host: host.to_owned(),
            base_url: url.as_str().trim_end_matches('/').to_owned(),
        })
    }

    /// The normalized address the settings keep.
    /// An address of the operator's AI on a server (B36): as [`Endpoint::parse`],
    /// and in a debug build also plain `http://` to a loopback IP address,
    /// where the tests' fake provider listens; a release build never.
    #[cfg(feature = "headless")]
    pub(crate) fn parse_server(text: &str) -> Result<Self, &'static str> {
        if cfg!(debug_assertions) {
            let text = text.trim();
            if let Some(rest) = text.strip_prefix("http://") {
                let url = url::Url::parse(text).map_err(|_| MALFORMED)?;
                let loopback = matches!(
                    url.host(),
                    Some(url::Host::Ipv4(ip)) if ip.is_loopback()
                ) || matches!(url.host(), Some(url::Host::Ipv6(ip)) if ip.is_loopback());
                if !loopback || rest.contains(['@', '?', '#']) {
                    return Err(NOT_HTTPS);
                }
                let host = url.host_str().ok_or(MALFORMED)?.to_owned();
                return Ok(Self {
                    origin: url.origin().ascii_serialization(),
                    host,
                    base_url: url.as_str().trim_end_matches('/').to_owned(),
                });
            }
        }
        Self::parse(text)
    }

    /// Plain HTTP to a loopback address (a debug build's test provider).
    #[cfg(feature = "headless")]
    pub(crate) fn is_plain_loopback(&self) -> bool {
        self.base_url.starts_with("http://")
    }

    pub(crate) fn base_url(&self) -> &str {
        &self.base_url
    }

    /// `https://host[:port]`: the account of the key's credential item.
    pub(crate) fn origin(&self) -> &str {
        &self.origin
    }

    /// The provider id consent records and every run names.
    pub(crate) fn host(&self) -> &str {
        &self.host
    }

    /// Where every request goes: `<base>/chat/completions`.
    pub(crate) fn completions_url(&self) -> String {
        ohmydate_llm::completions_url(&self.base_url)
    }

    /// A plain-HTTP address of a test server on this machine. Production
    /// addresses come only from [`Endpoint::parse`].
    #[cfg(test)]
    pub(crate) fn local(address: std::net::SocketAddr) -> Self {
        let origin = format!("http://{address}");
        Self {
            base_url: origin.clone(),
            host: address.ip().to_string(),
            origin,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_normalized() {
        let parsed = Endpoint::parse("  HTTPS://API.DeepSeek.com/  ").unwrap();
        assert_eq!(parsed.base_url(), "https://api.deepseek.com");
        assert_eq!(parsed.origin(), "https://api.deepseek.com");
        assert_eq!(parsed.host(), "api.deepseek.com");
        assert_eq!(
            parsed.completions_url(),
            "https://api.deepseek.com/chat/completions"
        );
        let with_path = Endpoint::parse("https://gateway.example:8443/inference/v1//").unwrap();
        assert_eq!(
            with_path.base_url(),
            "https://gateway.example:8443/inference/v1"
        );
        assert_eq!(with_path.origin(), "https://gateway.example:8443");
        assert_eq!(with_path.host(), "gateway.example");
        assert_eq!(
            Endpoint::parse("https://api.deepseek.com:443").unwrap(),
            Endpoint::parse("https://api.deepseek.com").unwrap(),
            "the default port is dropped"
        );
        assert_eq!(
            Endpoint::parse("https://[::1]:9443/v1").unwrap().origin(),
            "https://[::1]:9443"
        );
    }

    #[test]
    fn only_a_plain_https_address_is_accepted() {
        for (text, message) in [
            ("", EMPTY),
            ("   ", EMPTY),
            ("http://api.deepseek.com", NOT_HTTPS),
            ("ftp://api.deepseek.com", NOT_HTTPS),
            ("api.deepseek.com", MALFORMED),
            ("https://", MALFORMED),
            ("https://user@api.deepseek.com", USER_INFO),
            ("https://user:secret@api.deepseek.com", USER_INFO),
            ("https://api.deepseek.com/v1?key=1", QUERY),
            ("https://api.deepseek.com/v1?", QUERY),
            ("https://api.deepseek.com/#top", QUERY),
            ("https://api.deepseek.com/ v1", MALFORMED),
            ("https://api.deep\tseek.com", MALFORMED),
            ("https://예시.한국/v1", HOST),
        ] {
            assert_eq!(Endpoint::parse(text), Err(message), "{text:?}");
        }
        // A punycode host typed as ASCII is shown and kept as typed.
        assert_eq!(
            Endpoint::parse("https://xn--9n2bp8q.xn--3e0b707e/v1")
                .unwrap()
                .host(),
            "xn--9n2bp8q.xn--3e0b707e"
        );
        let long_host = format!("https://{}.com", "a".repeat(61));
        assert_eq!(Endpoint::parse(&long_host), Err(HOST));
        let host_64 = format!("https://{}.com", "a".repeat(60));
        assert!(Endpoint::parse(&host_64).is_ok());
        let long_path = format!("https://api.deepseek.com/{}", "p".repeat(600));
        assert_eq!(Endpoint::parse(&long_path), Err(TOO_LONG));
    }
}
