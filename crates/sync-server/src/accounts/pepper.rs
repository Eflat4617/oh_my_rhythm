//! The pepper: 32 random bytes in a file outside the data directory and its
//! backups (PHASE8-PLAN §2.3). Every keyed MAC the account server keeps or
//! compares is made with it: of a login's `auth`, of an invitation code, of
//! an account name for its login lock, and the stand-in salt of a name no
//! account has. Without the pepper a copy of the data directory cannot be
//! used to test a password or an invitation code; losing it breaks every
//! login (each account then needs `account invite --reset`).

use std::fmt;
use std::fs::OpenOptions;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

use crate::files;
use crate::system::Random;

/// Bytes of the pepper.
pub const PEPPER_BYTES: usize = 32;

/// Why the pepper could not be made or read.
#[derive(Debug)]
pub enum PepperError {
    /// No file at the path.
    Missing(PathBuf),
    /// `init` found a file of another size there, or one is there already.
    Exists(PathBuf),
    /// The file does not hold exactly 32 bytes.
    Size(u64),
    /// Others than its owner may read the file (Unix mode bits).
    Permissions(u32),
    /// The file is inside the data directory, so backups and copies of the
    /// data would carry it.
    InsideDataDir,
    /// The random source failed.
    Random,
    Io(io::Error),
}

impl fmt::Display for PepperError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(path) => write!(formatter, "no pepper file at {}", path.display()),
            Self::Exists(path) => write!(formatter, "{} exists already", path.display()),
            Self::Size(size) => write!(
                formatter,
                "the pepper file holds {size} bytes, not {PEPPER_BYTES}"
            ),
            Self::Permissions(mode) => write!(
                formatter,
                "the pepper file's mode is {mode:04o}: others than its owner may read it; \
                 make it 0600 or 0400"
            ),
            Self::InsideDataDir => formatter.write_str(
                "the pepper file must be outside the data directory, so backups never carry it",
            ),
            Self::Random => formatter.write_str("the random source failed"),
            Self::Io(error) => write!(formatter, "pepper file error: {}", error.kind()),
        }
    }
}

impl std::error::Error for PepperError {}

impl PepperError {
    /// A name for logs, free of paths.
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::Missing(_) => "missing",
            Self::Exists(_) => "exists",
            Self::Size(_) => "size",
            Self::Permissions(_) => "permissions",
            Self::InsideDataDir => "inside the data directory",
            Self::Random => "random",
            Self::Io(_) => "file",
        }
    }
}

impl From<io::Error> for PepperError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// The pepper in memory: hidden from debug output, cleared when dropped.
#[derive(Clone)]
pub struct Pepper(Zeroizing<[u8; PEPPER_BYTES]>);

impl fmt::Debug for Pepper {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Pepper(…)")
    }
}

impl Pepper {
    /// A pepper of these bytes, for tests.
    #[must_use]
    pub fn from_bytes(bytes: [u8; PEPPER_BYTES]) -> Self {
        Self(Zeroizing::new(bytes))
    }

    /// Writes a new pepper to `path` (mode 0600 on Unix); the file must not
    /// exist and must be outside `data_dir`.
    ///
    /// # Errors
    ///
    /// [`PepperError::Exists`], [`PepperError::InsideDataDir`], file and
    /// random failures. A file this call made is removed again on failure.
    pub fn create(path: &Path, data_dir: &Path, random: &dyn Random) -> Result<(), PepperError> {
        if files::is_inside(path, data_dir)? {
            return Err(PepperError::InsideDataDir);
        }
        let mut bytes = Zeroizing::new([0_u8; PEPPER_BYTES]);
        random
            .fill(bytes.as_mut())
            .map_err(|_| PepperError::Random)?;
        let mut file =
            match files::owner_only(OpenOptions::new().write(true).create_new(true)).open(path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(PepperError::Exists(path.to_owned()));
                }
                Err(error) => return Err(error.into()),
            };
        let written = file
            .write_all(bytes.as_ref())
            .and_then(|()| file.sync_all());
        if let Err(error) = written {
            drop(file);
            let _ = std::fs::remove_file(path);
            return Err(error.into());
        }
        Ok(())
    }

    /// Reads the pepper at `path`, which must be outside `data_dir` and,
    /// on Unix, readable by its owner only.
    ///
    /// # Errors
    ///
    /// [`PepperError::Missing`], [`PepperError::Permissions`],
    /// [`PepperError::Size`], [`PepperError::InsideDataDir`].
    pub fn open(path: &Path, data_dir: &Path) -> Result<Self, PepperError> {
        let metadata = match std::fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(PepperError::Missing(path.to_owned()));
            }
            Err(error) => return Err(error.into()),
        };
        if files::is_inside(path, data_dir)? {
            return Err(PepperError::InsideDataDir);
        }
        if let Some(mode) = files::readable_by_others(&metadata) {
            return Err(PepperError::Permissions(mode));
        }
        if metadata.len() != PEPPER_BYTES as u64 {
            return Err(PepperError::Size(metadata.len()));
        }
        let mut bytes = Zeroizing::new([0_u8; PEPPER_BYTES]);
        std::fs::File::open(path)?.read_exact(bytes.as_mut())?;
        Ok(Self(bytes))
    }

    /// HMAC-SHA256 under the pepper of `label`, a zero byte and `data`:
    /// one key, a label for each use.
    #[must_use]
    pub fn mac(&self, label: &str, data: &[u8]) -> [u8; 32] {
        let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, self.0.as_ref());
        let mut context = ring::hmac::Context::with_key(&key);
        context.update(label.as_bytes());
        context.update(&[0]);
        context.update(data);
        let tag = context.sign();
        let mut out = [0_u8; 32];
        out.copy_from_slice(tag.as_ref());
        out
    }
}
