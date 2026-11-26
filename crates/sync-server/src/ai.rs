//! The operator's AI (PHASE8-PLAN §2.5, DECISIONS U43; task B36): one
//! OpenCode Go key for every account, in a file the operator gives `serve
//! --ai-key`. The supervisor reads it at start and hands it, with the
//! address, model, reasoning effort and prices, to each account's core over
//! its link ([`AiSettings`]); the core runs the account's AI jobs with it and
//! keeps it in memory only. Devices learn the host and model from `GET
//! /v1/status` ([`ServerAi`]), never the key.
//!
//! The key file is a secret: outside the data directory (so backups never
//! carry it), readable by its owner only (0600 or 0400), never logged or
//! repeated in an error. systemd's `LoadCredential` does not fit: it hands a
//! service that is not root a root-owned 0440 file with an ACL, which this
//! check refuses (`docs/SYNC.md`, "Running a server with accounts").

use std::fmt;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use rhythm_device_sync::wire::ServerAi;
use rhythm_device_sync::wire::core_link::{AiKey, AiSettings};
use zeroize::Zeroizing;

use crate::files;

/// OpenCode Go's OpenAI-compatible address (DECISIONS U29).
pub const DEFAULT_ADDRESS: &str = "https://opencode.ai/inference/go/openai/v1";
/// The model U29 named: DeepSeek V4.1 Flash.
pub const DEFAULT_MODEL: &str = "deepseek-v4.1-flash";
/// The reasoning effort U29 named.
pub const DEFAULT_EFFORT: &str = "medium";
/// The spend ledger's default prices (input, output, cached input),
/// micro-dollars per million tokens: OpenCode Zen's list prices for DeepSeek
/// V4.1 Flash before its discount, as the live check of 2026-11-25 used
/// (`docs/agents/ai.md`). `--ai-prices` sets others for
/// another model. No limit is set on them (U43): they only make `llm_spend`
/// a record.
pub const PRICES: [i64; 3] = [300_000, 1_200_000, 6_000];
/// The highest price, micro-dollars per million tokens: the app's own limit
/// for the prices a person enters (1,000 dollars).
pub const MAX_PRICE_MICRO_USD_PER_M: i64 = 1_000_000_000;
/// The largest key file read.
pub const MAX_KEY_FILE_BYTES: u64 = 4096;
/// The longest key: the app's own limit for a key a person enters.
const MAX_KEY_BYTES: usize = 512;
const MAX_ADDRESS_BYTES: usize = 512;
const MAX_MODEL_CHARS: usize = 200;

/// Why the AI key file or settings cannot be used. No variant carries the
/// key.
#[derive(Debug)]
pub enum AiError {
    Missing(PathBuf),
    /// Others than its owner may read the file (Unix mode bits).
    Permissions(u32),
    /// The file is inside the data directory, where backups would carry it.
    InsideDataDir,
    TooLarge(u64),
    /// The file holds no key, or more than one line of visible ASCII.
    Malformed,
    /// The address is not `https://host[/path]`.
    Address,
    /// The model name is empty, too long or holds control characters.
    Model,
    /// The reasoning effort is not `none`, `low`, `medium` or `high`.
    Effort,
    /// The prices are not three amounts of dollars per million tokens.
    Prices,
    Io(std::io::ErrorKind),
}

impl fmt::Display for AiError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(path) => write!(formatter, "no AI key file at {}", path.display()),
            Self::Permissions(mode) => write!(
                formatter,
                "the AI key file's mode is {mode:04o}: others than its owner may read it; \
                 make it 0600 or 0400"
            ),
            Self::InsideDataDir => formatter.write_str(
                "the AI key file must be outside the data directory, so backups never carry it",
            ),
            Self::TooLarge(size) => write!(
                formatter,
                "the AI key file holds {size} bytes, more than a key's"
            ),
            Self::Malformed => {
                formatter.write_str("the AI key file must hold one key of visible ASCII characters")
            }
            Self::Address => formatter.write_str(
                "the AI address must be https://host[/path], without user, query or fragment",
            ),
            Self::Model => formatter.write_str("the AI model must be 1 to 200 visible characters"),
            Self::Effort => {
                formatter.write_str("the AI reasoning effort must be none, low, medium or high")
            }
            Self::Prices => formatter.write_str(
                "the AI prices must be three amounts of dollars per million input, output and \
                 cached input tokens, such as 0.30,1.20,0.006 (0 to 1000, six decimals at most)",
            ),
            Self::Io(kind) => write!(formatter, "AI key file error: {kind}"),
        }
    }
}

impl std::error::Error for AiError {}

impl AiError {
    /// A name for logs, free of paths.
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::Missing(_) => "missing",
            Self::Permissions(_) => "permissions",
            Self::InsideDataDir => "inside the data directory",
            Self::TooLarge(_) => "size",
            Self::Malformed => "malformed",
            Self::Address => "address",
            Self::Model => "model",
            Self::Effort => "effort",
            Self::Prices => "prices",
            Self::Io(_) => "file",
        }
    }
}

/// Reads the key file at `path`, which must be outside `data_dir` and, on
/// Unix, readable by its owner only. Surrounding white space goes; what is
/// left must be one key of visible ASCII.
///
/// # Errors
///
/// [`AiError`]; none repeats the file.
pub fn read_key(path: &Path, data_dir: &Path) -> Result<AiKey, AiError> {
    let io = |error: std::io::Error| AiError::Io(error.kind());
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(AiError::Missing(path.to_owned()));
        }
        Err(error) => return Err(io(error)),
    };
    if files::is_inside(path, data_dir).map_err(io)? {
        return Err(AiError::InsideDataDir);
    }
    if let Some(mode) = files::readable_by_others(&metadata) {
        return Err(AiError::Permissions(mode));
    }
    if metadata.len() > MAX_KEY_FILE_BYTES {
        return Err(AiError::TooLarge(metadata.len()));
    }
    let mut bytes = Zeroizing::new(Vec::new());
    std::fs::File::open(path)
        .map_err(io)?
        .take(MAX_KEY_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| AiError::Malformed)?;
    let key = text.trim();
    if key.is_empty()
        || key.len() > MAX_KEY_BYTES
        || !key.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(AiError::Malformed);
    }
    Ok(AiKey::new(key.to_owned()))
}

/// The host of an address [`settings`] accepted, lower case, without port.
fn host_of(address: &str) -> Option<String> {
    let rest = address
        .strip_prefix("https://")
        .or_else(|| loopback(address))?;
    let authority = rest.split('/').next()?;
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        // An IPv6 literal: only the loopback one a debug build allows.
        format!("[{}]", bracketed.split(']').next()?)
    } else {
        authority.split(':').next()?.to_owned()
    };
    let host = host.to_ascii_lowercase();
    let valid = !host.is_empty()
        && host.len() <= 64
        && (host == "[::1]"
            || host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-'));
    valid.then_some(host)
}

/// A debug build also takes plain `http://` to a loopback address, for the
/// tests' fake provider; a release build never does.
fn loopback(address: &str) -> Option<&str> {
    if !cfg!(debug_assertions) {
        return None;
    }
    let rest = address.strip_prefix("http://")?;
    (rest.starts_with("127.0.0.1:") || rest.starts_with("[::1]:")).then_some(rest)
}

/// `--ai-prices`: `INPUT,OUTPUT,CACHED`, dollars per million input, output
/// and cached input tokens, as micro-dollars. Each is a plain decimal (no
/// sign or exponent) of at most six decimals, from 0 to 1,000 dollars.
///
/// # Errors
///
/// [`AiError::Prices`].
pub fn prices(text: &str) -> Result<[i64; 3], AiError> {
    let mut prices = [0; 3];
    let mut parts = text.split(',');
    for price in &mut prices {
        *price = micro_usd(parts.next().ok_or(AiError::Prices)?.trim()).ok_or(AiError::Prices)?;
    }
    if parts.next().is_some() {
        return Err(AiError::Prices);
    }
    Ok(prices)
}

/// `1.2` dollars as `1_200_000` micro-dollars, exactly; none for anything
/// but digits with at most one point and six decimals, or above the limit.
fn micro_usd(text: &str) -> Option<i64> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty())
        || !digits(whole)
        || !digits(fraction)
        || fraction.len() > 6
        || whole.len() > 4
    {
        return None;
    }
    let whole: i64 = if whole.is_empty() {
        0
    } else {
        whole.parse().ok()?
    };
    let fraction: i64 = if fraction.is_empty() {
        0
    } else {
        format!("{fraction:0<6}").parse().ok()?
    };
    let micros = whole * 1_000_000 + fraction;
    (micros <= MAX_PRICE_MICRO_USD_PER_M).then_some(micros)
}

/// The settings a core runs AI jobs with: `address` and `model` (the
/// defaults when none), the `effort` (`none` sends none), the `prices`
/// (`--ai-prices`, [`PRICES`] when none) and `key`.
///
/// # Errors
///
/// [`AiError::Address`], [`AiError::Model`], [`AiError::Effort`] or
/// [`AiError::Prices`].
pub fn settings(
    key: AiKey,
    address: Option<&str>,
    model: Option<&str>,
    effort: Option<&str>,
    prices: Option<&str>,
) -> Result<AiSettings, AiError> {
    let address = address
        .unwrap_or(DEFAULT_ADDRESS)
        .trim()
        .trim_end_matches('/');
    if address.len() > MAX_ADDRESS_BYTES
        || !address.bytes().all(|byte| byte.is_ascii_graphic())
        || address.contains(['@', '?', '#'])
        || host_of(address).is_none()
    {
        return Err(AiError::Address);
    }
    let model = model.unwrap_or(DEFAULT_MODEL).trim();
    if model.is_empty()
        || model.chars().count() > MAX_MODEL_CHARS
        || model.chars().any(char::is_control)
    {
        return Err(AiError::Model);
    }
    let reasoning_effort = match effort.unwrap_or(DEFAULT_EFFORT) {
        "none" => None,
        effort @ ("low" | "medium" | "high") => Some(effort.to_owned()),
        _ => return Err(AiError::Effort),
    };
    let [input, output, cached] = match prices {
        Some(text) => self::prices(text)?,
        None => PRICES,
    };
    Ok(AiSettings {
        address: address.to_owned(),
        model: model.to_owned(),
        reasoning_effort,
        input_micro_usd_per_m: input,
        output_micro_usd_per_m: output,
        cached_input_micro_usd_per_m: cached,
        key,
    })
}

/// What `GET /v1/status` tells an account's devices of `settings`.
#[must_use]
pub fn advertised(settings: &AiSettings) -> ServerAi {
    ServerAi {
        host: host_of(&settings.address).unwrap_or_default(),
        model: settings.model.clone(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn key() -> AiKey {
        AiKey::new("sk-test-0123".into())
    }

    #[test]
    fn the_defaults_are_opencode_go_and_deepseek() {
        let settings = settings(key(), None, None, None, None).unwrap();
        assert_eq!(
            [
                settings.input_micro_usd_per_m,
                settings.output_micro_usd_per_m,
                settings.cached_input_micro_usd_per_m
            ],
            PRICES
        );
        assert_eq!(settings.address, DEFAULT_ADDRESS);
        assert_eq!(settings.model, DEFAULT_MODEL);
        assert_eq!(settings.reasoning_effort.as_deref(), Some("medium"));
        assert_eq!(
            advertised(&settings),
            ServerAi {
                host: "opencode.ai".into(),
                model: DEFAULT_MODEL.into()
            }
        );
        assert!(!format!("{settings:?}").contains("sk-test"));
    }

    #[test]
    fn addresses_models_and_efforts_are_checked() {
        let given = settings(
            key(),
            Some("https://API.Example.com:8443/v1/"),
            Some("m"),
            Some("none"),
            None,
        )
        .unwrap();
        assert_eq!(given.address, "https://API.Example.com:8443/v1");
        assert_eq!(advertised(&given).host, "api.example.com");
        assert_eq!(given.reasoning_effort, None);
        for address in [
            "http://api.example.com",
            "https://user@api.example.com",
            "https://api.example.com/v1?x=1",
            "https://api.example.com/#x",
            "https:///v1",
            "ftp://api.example.com",
            "https://exa mple.com",
        ] {
            assert!(matches!(
                settings(key(), Some(address), None, None, None),
                Err(AiError::Address)
            ));
        }
        assert!(matches!(
            settings(key(), None, Some(""), None, None),
            Err(AiError::Model)
        ));
        assert!(matches!(
            settings(key(), None, None, Some("max"), None),
            Err(AiError::Effort)
        ));
        // The tests' fake provider, in a debug build only.
        let local = settings(key(), Some("http://127.0.0.1:4100"), None, None, None);
        assert_eq!(local.is_ok(), cfg!(debug_assertions));
    }

    /// `--ai-prices` (B36 left the ledger's prices fixed): a model's own
    /// prices, exact to the micro-dollar, or the reason they are refused.
    #[test]
    fn prices_are_dollars_per_million_tokens_to_the_micro_dollar() {
        let given = settings(key(), None, Some("other"), None, Some(" 0.27 , 1.1,0.07 ")).unwrap();
        assert_eq!(
            [
                given.input_micro_usd_per_m,
                given.output_micro_usd_per_m,
                given.cached_input_micro_usd_per_m
            ],
            [270_000, 1_100_000, 70_000]
        );
        assert_eq!(
            prices("0,.5,1000").unwrap(),
            [0, 500_000, MAX_PRICE_MICRO_USD_PER_M]
        );
        assert_eq!(
            prices("0.000001,2.,12.345678").unwrap(),
            [1, 2_000_000, 12_345_678]
        );
        // The default is what U29's model costs.
        assert_eq!(prices("0.30,1.20,0.006").unwrap(), PRICES);
        for text in [
            "",
            "0.3,1.2",
            "0.3,1.2,0.006,1",
            "0.3,,0.006",
            "-0.3,1.2,0.006",
            "+0.3,1.2,0.006",
            "3e-1,1.2,0.006",
            "0.3,1.2,0.0000001",
            "0.3,1000.000001,0",
            "10000,0,0",
            "0.3,1,2,",
            ".,1,2",
            "0,3;1,2",
            "NaN,1,2",
        ] {
            assert!(matches!(prices(text), Err(AiError::Prices)), "{text:?}");
            assert!(matches!(
                settings(key(), None, None, None, Some(text)),
                Err(AiError::Prices)
            ));
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_key_file_is_read_only_when_kept_apart_and_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = std::env::temp_dir().join(format!("rhythm-sync-ai-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let path = root.join("ai-key");
        std::fs::write(&path, "  sk-shared-0123456789\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let refused = read_key(&path, &data).unwrap_err();
        assert!(matches!(refused, AiError::Permissions(0o644)));
        assert!(!refused.to_string().contains("sk-shared"));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
        assert_eq!(
            read_key(&path, &data).unwrap().expose(),
            "sk-shared-0123456789"
        );
        let inside = data.join("ai-key");
        std::fs::write(&inside, "sk-shared").unwrap();
        std::fs::set_permissions(&inside, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(matches!(
            read_key(&inside, &data),
            Err(AiError::InsideDataDir)
        ));
        assert!(matches!(
            read_key(&root.join("none"), &data),
            Err(AiError::Missing(_))
        ));
        for text in ["", "two words", "sk-\u{1f511}"] {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            std::fs::write(&path, text).unwrap();
            let refused = read_key(&path, &data).unwrap_err();
            assert!(matches!(refused, AiError::Malformed), "{text:?}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}
