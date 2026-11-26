//! The model the shared embedding runs: the app's pinned catalog entry
//! (`src-tauri/src/intelligence/catalog.json`, the only embedding model it
//! offers), which the operator installs once with
//! `rhythm-sync-server model install`.
//!
//! The file is `<data>/embedding/models/<sha256>.gguf`, owner-only. The
//! install downloads the pinned revision from Hugging Face over HTTPS with
//! the app's model transport rules (`src-tauri/src/intelligence/models`):
//! exact host and path, the reviewed CDN redirects only, public addresses
//! only, no proxy, no compression, the pinned size, and the file renamed
//! into place only after its SHA-256 matched. Before the engine first
//! loads a file, the whole file is hashed again ([`check`]).

use std::fs::OpenOptions;
use std::future::Future;
use std::io::{self, Read as _, Write as _};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use reqwest::{Url, header};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};

use crate::files;

/// The app's model catalog: one source for the pin.
const CATALOG: &str = include_str!("../../../../src-tauri/src/intelligence/catalog.json");
/// The CDN hosts Hugging Face redirects a download to, as the app allows
/// them (`src-tauri/src/intelligence/models/transport.rs`).
const CDN_HOSTS: [&str; 5] = [
    "cdn-lfs.huggingface.co",
    "cdn-lfs-us-1.huggingface.co",
    "cdn-lfs-eu-1.huggingface.co",
    "cas-bridge.xethub.hf.co",
    "us.aws.cdn.hf.co",
];
const MAX_REDIRECTS: usize = 5;
const MAX_MODEL_BYTES: u64 = 12 << 30;

/// The pinned embedding model.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ModelPin {
    pub id: String,
    pub name: String,
    pub repository: String,
    pub revision: String,
    pub filename: String,
    pub sha256: String,
    pub bytes: u64,
    /// `llama-server --pooling`.
    pub pooling: String,
    pub embedding_dim: u32,
}

#[derive(Deserialize)]
struct CatalogEntry {
    kind: String,
    #[serde(flatten)]
    pin: CatalogPin,
}

#[derive(Deserialize)]
struct CatalogPin {
    id: String,
    name: String,
    repository: String,
    revision: String,
    filename: String,
    sha256: String,
    bytes: u64,
    pooling: Option<String>,
    embedding_dim: Option<u32>,
}

impl ModelPin {
    /// The catalog's embedding entry.
    ///
    /// # Errors
    ///
    /// When the catalog has none, or its pin is not exact (hex digests, a
    /// file name without a path, a known pooling mode).
    pub fn catalog() -> Result<Self, String> {
        let entries: Vec<CatalogEntry> =
            serde_json::from_str(CATALOG).map_err(|error| error.to_string())?;
        let pin = entries
            .into_iter()
            .find(|entry| entry.kind == "embedding")
            .ok_or("the catalog has no embedding model")?
            .pin;
        let pin = Self {
            id: pin.id,
            name: pin.name,
            repository: pin.repository,
            revision: pin.revision,
            filename: pin.filename,
            sha256: pin.sha256,
            bytes: pin.bytes,
            pooling: pin.pooling.ok_or("the embedding model names no pooling")?,
            embedding_dim: pin
                .embedding_dim
                .ok_or("the embedding model names no size")?,
        };
        pin.validate()?;
        Ok(pin)
    }

    fn validate(&self) -> Result<(), String> {
        let hex = |text: &str, length| {
            text.len() == length
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        };
        let name = |text: &str| {
            !text.is_empty()
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
        };
        let repository = self
            .repository
            .split_once('/')
            .is_some_and(|(owner, name_part)| name(owner) && name(name_part));
        if !hex(&self.sha256, 64)
            || !hex(&self.revision, 40)
            || !repository
            || !name(&self.filename)
            || !self.filename.ends_with(".gguf")
            || self.bytes == 0
            || self.bytes > MAX_MODEL_BYTES
            || !["none", "mean", "cls", "last", "rank"].contains(&self.pooling.as_str())
            || self.embedding_dim == 0
            || self.embedding_dim > 8192
        {
            return Err("the embedding model's pin is not exact".into());
        }
        Ok(())
    }

    /// Where the model is installed under the embedding directory.
    #[must_use]
    pub fn path(&self, embedding: &Path) -> PathBuf {
        embedding
            .join("models")
            .join(format!("{}.gguf", self.sha256))
    }

    /// The pinned revision's download address.
    #[must_use]
    pub fn url(&self) -> String {
        format!(
            "https://huggingface.co/{}/resolve/{}/{}",
            self.repository, self.revision, self.filename
        )
    }
}

/// What the model file is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModelState {
    /// No file: notices are not classified.
    Missing,
    /// A file whose size or SHA-256 is not the pin's.
    Mismatch,
    /// The pinned file, checked in full.
    Ready,
}

impl ModelState {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Mismatch => "mismatch",
            Self::Ready => "ready",
        }
    }
}

/// Checks the model file in full: its size, then the SHA-256 of every
/// byte. Blocks (seconds for the pinned model).
///
/// # Errors
///
/// When the file exists but cannot be read.
pub fn check(path: &Path, pin: &ModelPin) -> io::Result<ModelState> {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(ModelState::Missing),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() || metadata.len() != pin.bytes {
        return Ok(ModelState::Mismatch);
    }
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0_u8; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(if hex(&hasher.finalize()) == pin.sha256 {
        ModelState::Ready
    } else {
        ModelState::Mismatch
    })
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}

/// A download's response: its declared length and its body.
pub struct Download {
    pub length: Option<u64>,
    body: Body,
}

impl std::fmt::Debug for Download {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Download")
            .field("length", &self.length)
            .finish_non_exhaustive()
    }
}

enum Body {
    Https(reqwest::Response),
    #[cfg(test)]
    Chunks(std::collections::VecDeque<Result<Vec<u8>, String>>),
}

impl Download {
    async fn chunk(&mut self) -> Result<Option<Vec<u8>>, String> {
        match &mut self.body {
            Body::Https(response) => response
                .chunk()
                .await
                .map(|chunk| chunk.map(|bytes| bytes.to_vec()))
                .map_err(|_| "the download broke off".to_owned()),
            #[cfg(test)]
            Body::Chunks(chunks) => chunks.pop_front().transpose(),
        }
    }
}

/// Where a model download comes from: HTTPS ([`Https`]), or a test's bytes.
pub trait Source {
    /// The response to a GET of `url`, after the redirects the transport
    /// allows.
    fn open(&self, url: &str) -> impl Future<Output = Result<Download, String>> + Send;
}

/// The model transport: HTTPS to Hugging Face and its CDN only.
#[derive(Clone, Copy, Debug, Default)]
pub struct Https;

impl Source for Https {
    async fn open(&self, url: &str) -> Result<Download, String> {
        let origin = Url::parse(url).map_err(|_| "not an address".to_owned())?;
        let mut url = origin.clone();
        for _ in 0..=MAX_REDIRECTS {
            check_destination(&url, &origin)?;
            let host = url.host_str().ok_or("no host")?.to_owned();
            let addresses: Vec<SocketAddr> = tokio::time::timeout(
                Duration::from_secs(15),
                tokio::net::lookup_host((host.as_str(), 443)),
            )
            .await
            .map_err(|_| format!("looking up {host} timed out"))?
            .map_err(|_| format!("cannot look up {host}"))?
            .collect();
            if addresses.is_empty() || addresses.iter().any(|address| !public_ip(address.ip())) {
                return Err(format!("{host} does not resolve to public addresses only"));
            }
            let client = reqwest::Client::builder()
                .use_rustls_tls()
                .https_only(true)
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .resolve_to_addrs(&host, &addresses)
                .connect_timeout(Duration::from_secs(15))
                .read_timeout(Duration::from_secs(60))
                .pool_max_idle_per_host(0)
                .user_agent(concat!("rhythm-sync-server/", env!("CARGO_PKG_VERSION")))
                .build()
                .map_err(|_| "cannot make the HTTPS client".to_owned())?;
            let response = client
                .get(url.clone())
                .header(header::ACCEPT_ENCODING, "identity")
                .send()
                .await
                .map_err(|_| format!("cannot reach {host} securely"))?;
            if response.status().is_redirection() {
                let location = response
                    .headers()
                    .get(header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .ok_or("a redirect without a location")?;
                url = url
                    .join(location)
                    .map_err(|_| "a redirect to a bad address".to_owned())?;
                continue;
            }
            if response
                .headers()
                .get(header::CONTENT_ENCODING)
                .is_some_and(|value| value != "identity")
            {
                return Err("a compressed response".into());
            }
            if response.status() != reqwest::StatusCode::OK {
                return Err(format!(
                    "the download failed (HTTP {})",
                    response.status().as_u16()
                ));
            }
            return Ok(Download {
                length: response.content_length(),
                body: Body::Https(response),
            });
        }
        Err("too many redirects".into())
    }
}

/// The app's destination rule: the pinned address itself on
/// `huggingface.co`, or one of the reviewed CDN hosts, over HTTPS on 443.
///
/// # Errors
///
/// For any other address.
pub fn check_destination(url: &Url, origin: &Url) -> Result<(), String> {
    let approved = match url.host_str() {
        Some("huggingface.co") => {
            url.path() == origin.path() && url.query().is_none_or(|query| query == "download=true")
        }
        Some(host) => CDN_HOSTS.contains(&host),
        None => false,
    };
    if !approved
        || url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.as_str().len() > 16384
    {
        return Err("a redirect to an address the model transport does not allow".into());
    }
    Ok(())
}

/// Whether an address is ordinary public unicast: the rule of every
/// outbound route of the app (`crates/sources` `policy::public_ip`).
#[must_use]
pub fn public_ip(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(a == 0
                || a == 10
                || a == 127
                || a >= 224
                || (a == 100 && (64..=127).contains(&b))
                || (a == 169 && b == 254)
                || (a == 172 && (16..=31).contains(&b))
                || (a == 192 && b == 168)
                || (a == 192 && b == 0 && c == 0)
                || (a == 192 && b == 0 && c == 2)
                || (a == 198 && (b == 18 || b == 19))
                || (a == 198 && b == 51 && c == 100)
                || (a == 203 && b == 0 && c == 113))
        }
        IpAddr::V6(ip) => {
            if let Some(ipv4) = ip.to_ipv4_mapped() {
                return public_ip(IpAddr::V4(ipv4));
            }
            let segments = ip.segments();
            if segments[..6] == [0x0064, 0xff9b, 0, 0, 0, 0] {
                let [a, b] = segments[6].to_be_bytes();
                let [c, d] = segments[7].to_be_bytes();
                return public_ip(IpAddr::V4(std::net::Ipv4Addr::new(a, b, c, d)));
            }
            (segments[0] & 0xe000) == 0x2000
                && segments[0] != 0x2002
                && !(segments[0] == 0x2001 && (segments[1] < 0x0200 || segments[1] == 0x0db8))
        }
    }
}

/// What an install did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Installed {
    /// The pinned file was there already.
    Already,
    /// It was downloaded and checked.
    Downloaded,
}

/// Installs the pinned model under `embedding` from `source`: nothing when
/// the checked file is there; otherwise the download goes to a `.part`
/// file and is renamed into place only when its size and SHA-256 are the
/// pin's. A file of another size or digest in its place is replaced.
/// `progress` hears the bytes received so far and the pinned total.
///
/// # Errors
///
/// The reason, with nothing left in the model's place.
pub async fn install(
    embedding: &Path,
    pin: &ModelPin,
    source: &impl Source,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<Installed, String> {
    let path = pin.path(embedding);
    let models = path.parent().ok_or("no models directory")?.to_owned();
    files::create_private_dir(&models)
        .map_err(|error| format!("cannot make {}: {}", models.display(), error.kind()))?;
    let checking = path.clone();
    let found = check_blocking(checking, pin.clone()).await?;
    match found {
        ModelState::Ready => return Ok(Installed::Already),
        ModelState::Mismatch => {
            std::fs::remove_file(&path).map_err(|_| format!("cannot replace {}", path.display()))?
        }
        ModelState::Missing => {}
    }
    let partial = path.with_extension("gguf.part");
    let written = download(&partial, pin, source, progress).await;
    if let Err(error) = written {
        let _ = std::fs::remove_file(&partial);
        return Err(error);
    }
    std::fs::rename(&partial, &path).map_err(|_| format!("cannot move {}", partial.display()))?;
    files::sync_dir(&models).map_err(|_| format!("cannot sync {}", models.display()))?;
    Ok(Installed::Downloaded)
}

async fn check_blocking(path: PathBuf, pin: ModelPin) -> Result<ModelState, String> {
    tokio::task::spawn_blocking(move || check(&path, &pin))
        .await
        .map_err(|_| "the check failed".to_owned())?
        .map_err(|error| format!("cannot read the model file: {}", error.kind()))
}

async fn download(
    partial: &Path,
    pin: &ModelPin,
    source: &impl Source,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), String> {
    let mut response = source.open(&pin.url()).await?;
    if response.length.is_some_and(|length| length != pin.bytes) {
        return Err("the download's size is not the pinned size".into());
    }
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    let mut file = files::owner_only(&mut options)
        .open(partial)
        .map_err(|_| format!("cannot write {}", partial.display()))?;
    let mut hasher = Sha256::new();
    let mut received = 0_u64;
    while let Some(chunk) = response.chunk().await? {
        received = received.saturating_add(chunk.len() as u64);
        if received > pin.bytes {
            return Err("the download is larger than the pinned size".into());
        }
        hasher.update(&chunk);
        file.write_all(&chunk)
            .map_err(|_| format!("cannot write {}", partial.display()))?;
        progress(received, pin.bytes);
    }
    if received != pin.bytes || hex(&hasher.finalize()) != pin.sha256 {
        return Err("the download does not match its pinned size and SHA-256".into());
    }
    file.sync_all()
        .map_err(|_| format!("cannot write {}", partial.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use super::*;

    #[test]
    fn the_pin_is_the_catalogs_embedding_model() {
        let pin = ModelPin::catalog().unwrap();
        assert_eq!(pin.id, "qwen3-embedding-0-6b");
        assert_eq!(pin.pooling, "last");
        assert_eq!(pin.embedding_dim, 1024);
        assert_eq!(
            pin.url(),
            format!(
                "https://huggingface.co/Qwen/Qwen3-Embedding-0.6B-GGUF/resolve/{}/Qwen3-Embedding-0.6B-Q8_0.gguf",
                pin.revision
            )
        );
        assert_eq!(
            pin.path(Path::new("/var/lib/rhythm/embedding")),
            PathBuf::from(format!(
                "/var/lib/rhythm/embedding/models/{}.gguf",
                pin.sha256
            ))
        );
        for broken in [
            ModelPin {
                sha256: "A".repeat(64),
                ..pin.clone()
            },
            ModelPin {
                revision: "main".into(),
                ..pin.clone()
            },
            ModelPin {
                filename: "../x.gguf".into(),
                ..pin.clone()
            },
            ModelPin {
                repository: "Qwen".into(),
                ..pin.clone()
            },
            ModelPin {
                pooling: "max".into(),
                ..pin.clone()
            },
        ] {
            assert!(broken.validate().is_err(), "{broken:?}");
        }
    }

    #[test]
    fn redirects_go_to_the_pinned_path_or_the_reviewed_cdns_only() {
        let origin = Url::parse("https://huggingface.co/Q/M/resolve/abc/m.gguf").unwrap();
        for allowed in [
            "https://huggingface.co/Q/M/resolve/abc/m.gguf",
            "https://huggingface.co/Q/M/resolve/abc/m.gguf?download=true",
            "https://cas-bridge.xethub.hf.co/xet/abc?sig=1",
            "https://cdn-lfs.huggingface.co/repos/x",
        ] {
            assert!(
                check_destination(&Url::parse(allowed).unwrap(), &origin).is_ok(),
                "{allowed}"
            );
        }
        for refused in [
            "http://huggingface.co/Q/M/resolve/abc/m.gguf",
            "https://huggingface.co/Q/M/resolve/main/m.gguf",
            "https://huggingface.co:8443/Q/M/resolve/abc/m.gguf",
            "https://user@cdn-lfs.huggingface.co/x",
            "https://cdn-lfs.huggingface.co/x#f",
            "https://example.com/m.gguf",
        ] {
            assert!(
                check_destination(&Url::parse(refused).unwrap(), &origin).is_err(),
                "{refused}"
            );
        }
    }

    #[test]
    fn only_public_addresses_are_reached() {
        for public in ["18.244.28.1", "2600:9000:2000::1", "64:ff9b::808:808"] {
            assert!(public_ip(public.parse().unwrap()), "{public}");
        }
        for private in [
            "10.0.0.1",
            "127.0.0.1",
            "100.100.1.1",
            "169.254.169.254",
            "192.168.1.1",
            "::1",
            "fd00::1",
            "::ffff:10.0.0.1",
            "64:ff9b::a00:1",
            "2001:db8::1",
        ] {
            assert!(!public_ip(private.parse().unwrap()), "{private}");
        }
    }

    /// The test's source: the bytes it was given, in chunks, once per open.
    struct Bytes {
        length: Option<u64>,
        chunks: Mutex<Vec<Vec<u8>>>,
        opened: Mutex<Vec<String>>,
    }

    impl Bytes {
        fn new(bytes: &[u8]) -> Self {
            Self {
                length: Some(bytes.len() as u64),
                chunks: Mutex::new(bytes.chunks(3).map(<[u8]>::to_vec).collect()),
                opened: Mutex::new(Vec::new()),
            }
        }
    }

    impl Source for Bytes {
        async fn open(&self, url: &str) -> Result<Download, String> {
            self.opened.lock().unwrap().push(url.to_owned());
            let chunks: VecDeque<_> = std::mem::take(&mut *self.chunks.lock().unwrap())
                .into_iter()
                .map(Ok)
                .collect();
            Ok(Download {
                length: self.length,
                body: Body::Chunks(chunks),
            })
        }
    }

    fn pin_for(bytes: &[u8]) -> ModelPin {
        ModelPin {
            sha256: hex(&Sha256::digest(bytes)),
            bytes: bytes.len() as u64,
            ..ModelPin::catalog().unwrap()
        }
    }

    #[tokio::test]
    async fn an_install_keeps_only_the_pinned_bytes() {
        let directory = tempfile_dir("install");
        let model = b"GGUF a pinned test model".as_slice();
        let pin = pin_for(model);
        let mut seen = Vec::new();
        let source = Bytes::new(model);
        let installed = install(&directory, &pin, &source, &mut |done, total| {
            seen.push((done, total));
        })
        .await
        .unwrap();
        assert_eq!(installed, Installed::Downloaded);
        assert_eq!(source.opened.lock().unwrap().as_slice(), [pin.url()]);
        assert_eq!(std::fs::read(pin.path(&directory)).unwrap(), model);
        assert_eq!(seen.last(), Some(&(pin.bytes, pin.bytes)));
        assert_eq!(
            check(&pin.path(&directory), &pin).unwrap(),
            ModelState::Ready
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&pin.path(&directory)), 0o600);
            assert_eq!(mode(&directory.join("models")), 0o700);
        }
        // Installed already: nothing is downloaded.
        let again = Bytes::new(model);
        assert_eq!(
            install(&directory, &pin, &again, &mut |_, _| {})
                .await
                .unwrap(),
            Installed::Already
        );
        assert!(again.opened.lock().unwrap().is_empty());
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[tokio::test]
    async fn bytes_that_are_not_the_pins_leave_nothing() {
        let directory = tempfile_dir("refused");
        let model = b"GGUF a pinned test model".as_slice();
        let pin = pin_for(model);
        for (bytes, length) in [
            (b"GGUF a tampered test model".as_slice(), None),
            (b"GGUF a pinned test model!".as_slice(), None),
            (b"GGUF a pinned test mode".as_slice(), None),
            (model, Some(pin.bytes + 1)),
        ] {
            let mut source = Bytes::new(bytes);
            if length.is_some() {
                source.length = length;
            }
            assert!(
                install(&directory, &pin, &source, &mut |_, _| {})
                    .await
                    .is_err()
            );
            assert_eq!(
                std::fs::read_dir(directory.join("models")).unwrap().count(),
                0
            );
        }
        // A wrong file in the model's place is replaced by the pinned one.
        std::fs::write(pin.path(&directory), b"GGUF a pinned test modeL").unwrap();
        assert_eq!(
            check(&pin.path(&directory), &pin).unwrap(),
            ModelState::Mismatch
        );
        assert_eq!(
            install(&directory, &pin, &Bytes::new(model), &mut |_, _| {})
                .await
                .unwrap(),
            Installed::Downloaded
        );
        assert_eq!(
            check(&pin.path(&directory), &pin).unwrap(),
            ModelState::Ready
        );
        std::fs::remove_file(pin.path(&directory)).unwrap();
        assert_eq!(
            check(&pin.path(&directory), &pin).unwrap(),
            ModelState::Missing
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    fn tempfile_dir(name: &str) -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "rhythm-sync-model-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        path
    }
}
