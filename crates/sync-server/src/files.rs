//! Files only their owner may read: the data file, its WAL, the lock file,
//! backups.
//!
//! Unix sets the mode; Windows has no mode bits, and a new file takes the
//! access rules of its directory (a directory under the user's profile is
//! closed to other users already). Setting rules of our own would need the
//! Win32 security API, which this crate cannot call without `unsafe`. The
//! function pairs keep each platform's code apart.

use std::fs::OpenOptions;
use std::io;
use std::path::{Path, PathBuf};

/// Makes a file created through `options` readable by its owner only:
/// mode 0600.
#[cfg(unix)]
pub fn owner_only(options: &mut OpenOptions) -> &mut OpenOptions {
    use std::os::unix::fs::OpenOptionsExt as _;
    options.mode(0o600)
}

/// See the module: Windows keeps the directory's rules.
#[cfg(windows)]
pub fn owner_only(options: &mut OpenOptions) -> &mut OpenOptions {
    options
}

/// Creates `directory` and its missing parents, owner-only (mode 0700).
/// An existing directory keeps its mode.
#[cfg(unix)]
pub fn create_private_dir(directory: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)
}

/// See the module: Windows keeps the parent's rules.
#[cfg(windows)]
pub fn create_private_dir(directory: &Path) -> io::Result<()> {
    std::fs::create_dir_all(directory)
}

/// Makes a rename or a new file in `directory` durable: syncs the
/// directory's entries.
#[cfg(unix)]
pub fn sync_dir(directory: &Path) -> io::Result<()> {
    std::fs::File::open(directory)?.sync_all()
}

/// Windows makes a rename durable without syncing the directory (and cannot
/// open a directory as a file).
#[cfg(windows)]
pub fn sync_dir(_directory: &Path) -> io::Result<()> {
    Ok(())
}

/// Whether `path` lies inside `directory` (both as they resolve now; a
/// directory or file not made yet resolves through its parent): a file the
/// server keeps apart from its data (the pepper, the push service account)
/// must not be where backups and copies of the data would carry it.
///
/// # Errors
///
/// When a path cannot be resolved.
pub fn is_inside(path: &Path, directory: &Path) -> io::Result<bool> {
    let resolve = |path: &Path| -> io::Result<PathBuf> {
        match std::fs::canonicalize(path) {
            Ok(resolved) => Ok(resolved),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let parent = path
                    .parent()
                    .filter(|parent| !parent.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                let name = path.file_name().unwrap_or_default();
                Ok(std::fs::canonicalize(parent)?.join(name))
            }
            Err(error) => Err(error),
        }
    };
    let directory = match resolve(directory) {
        Ok(directory) => directory,
        // A data directory whose parent is missing holds nothing yet.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    Ok(resolve(path)?.starts_with(directory))
}

/// The file's mode when group or others may read or write it.
#[cfg(unix)]
#[must_use]
pub fn readable_by_others(metadata: &std::fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = metadata.permissions().mode() & 0o7777;
    (mode & 0o077 != 0).then_some(mode)
}

/// Windows has no mode bits: a file takes its directory's access rules
/// (the module's note).
#[cfg(windows)]
#[must_use]
pub fn readable_by_others(_metadata: &std::fs::Metadata) -> Option<u32> {
    None
}

/// Writes a file's data and metadata to disk. Opened for writing: Windows
/// flushes only handles that may write.
pub fn sync_file(path: &Path) -> io::Result<()> {
    OpenOptions::new().write(true).open(path)?.sync_all()
}
