//! Publishing a finished backup on Android (PHASE6-PLAN §2.6), behind
//! `restore.rs`'s `publish_without_replace`.
//!
//! The desktop publishes the archive's temporary file (written and synced in
//! the destination's folder) with a hard link to the destination. That keeps
//! two promises: a file already under the destination's name is never
//! replaced (the link fails with `EEXIST`, also when another process made
//! the name a moment before), and the name only ever shows a complete
//! archive. Android's SELinux policy refuses `link` on app files to apps
//! (`avc: denied { link }`, `EACCES`), so a refused link takes another way
//! that keeps both: `renameat2` with `RENAME_NOREPLACE`, one atomic rename
//! in the folder that fails with `EEXIST` instead of replacing. Bionic added
//! `renameat2` in Android 11 (API 30), and an older release's app seccomp
//! filter may kill the process that calls it, so before that release the
//! name is reserved with a new empty file (`create_new`, which fails when
//! the name exists) and the archive renamed over the reservation. That still
//! never replaces another file, but the name shows the empty reservation
//! until the rename, and a crash in between leaves it there (inspection
//! refuses it as a damaged archive).
//!
//! Any other link error stays the error it was. The ways are tested on the
//! Linux host, whose file systems implement `RENAME_NOREPLACE` too.
use std::{fs, io, path::Path};

const EXISTS: &str = "같은 이름의 파일이 이미 있습니다. 다른 저장 위치를 선택해 주세요.";
const FAILED: &str = "백업 파일을 안전하게 저장 위치로 옮기지 못했습니다. 저장 위치와 파일 시스템 권한을 확인해 주세요.";

/// The first Android release whose app seccomp filter allows `renameat2`.
const RENAMEAT2_API: u32 = 30;

/// How a backup reached its destination, for tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Link,
    Rename,
    Reserve,
}

#[cfg(target_os = "android")]
pub(super) fn publish_without_replace(temporary: &Path, destination: &Path) -> Result<(), String> {
    publish(temporary, destination, api_level(), |from, to| {
        fs::hard_link(from, to)
    })
    .map(|_| ())
}

fn publish(
    temporary: &Path,
    destination: &Path,
    api_level: Option<u32>,
    link: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> Result<Way, String> {
    match link(temporary, destination) {
        Ok(()) => Ok(Way::Link),
        Err(error) if error.kind() != io::ErrorKind::PermissionDenied => Err(message(&error)),
        Err(_) if renames_without_replacing(api_level) => {
            rename_without_replacing(temporary, destination)
                .map(|()| Way::Rename)
                .map_err(|error| message(&error))
        }
        Err(_) => reserve_then_rename(temporary, destination).map(|()| Way::Reserve),
    }
}

fn message(error: &io::Error) -> String {
    if error.kind() == io::ErrorKind::AlreadyExists {
        EXISTS.into()
    } else {
        FAILED.into()
    }
}

/// Whether `renameat2` is safe to call; an unknown release is treated as old.
fn renames_without_replacing(api_level: Option<u32>) -> bool {
    api_level.is_some_and(|level| level >= RENAMEAT2_API)
}

/// The release this app runs on (`ro.build.version.sdk`).
#[cfg(target_os = "android")]
fn api_level() -> Option<u32> {
    let name = c"ro.build.version.sdk";
    let mut value = [0 as libc::c_char; libc::PROP_VALUE_MAX as usize];
    // SAFETY: the name is NUL-terminated and the buffer holds PROP_VALUE_MAX
    // bytes, the most the call writes.
    if unsafe { libc::__system_property_get(name.as_ptr(), value.as_mut_ptr()) } <= 0 {
        return None;
    }
    // SAFETY: the call wrote a NUL-terminated value into the buffer.
    let value = unsafe { std::ffi::CStr::from_ptr(value.as_ptr()) };
    value.to_str().ok()?.trim().parse().ok()
}

/// One atomic rename that fails with `EEXIST` rather than replace.
fn rename_without_replacing(from: &Path, to: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    const RENAME_NOREPLACE: libc::c_uint = 1;
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: both paths are NUL-terminated and outlive the call.
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Before Android 11: reserve the name, then rename the archive over the
/// reservation. A failed rename takes the reservation back while it is still
/// the empty file this made.
fn reserve_then_rename(temporary: &Path, destination: &Path) -> Result<(), String> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)
        .map_err(|error| message(&error))?;
    fs::rename(temporary, destination).map_err(|error| {
        if fs::symlink_metadata(destination)
            .is_ok_and(|metadata| metadata.is_file() && metadata.len() == 0)
        {
            let _ = fs::remove_file(destination);
        }
        message(&error)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        path::PathBuf,
        sync::{
            atomic::{AtomicBool, Ordering},
            Arc, Barrier,
        },
        thread,
    };

    /// What SELinux answers an app's `link`.
    fn refused(_: &Path, _: &Path) -> io::Result<()> {
        Err(io::Error::from_raw_os_error(libc::EACCES))
    }

    const NEW: Option<u32> = Some(36);
    const OLD: Option<u32> = Some(29);

    fn archive(directory: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = directory.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn renameat2_waits_for_android_11() {
        assert!(!renames_without_replacing(None));
        assert!(!renames_without_replacing(Some(26)));
        assert!(!renames_without_replacing(Some(29)));
        assert!(renames_without_replacing(Some(30)));
        assert!(renames_without_replacing(Some(37)));
    }

    #[test]
    fn a_link_that_works_is_used_as_on_the_desktop() {
        let directory = tempfile::tempdir().unwrap();
        let temporary = archive(directory.path(), "complete.tmp", b"completed backup");
        let destination = directory.path().join("new.rhythm-backup");
        let way = publish(&temporary, &destination, NEW, |from, to| {
            fs::hard_link(from, to)
        });
        assert_eq!(way, Ok(Way::Link));
        assert_eq!(fs::read(&destination).unwrap(), b"completed backup");
    }

    #[test]
    fn a_refused_link_publishes_the_whole_archive_and_frees_the_temporary_name() {
        for (level, expected) in [
            (NEW, Way::Rename),
            (OLD, Way::Reserve),
            (None, Way::Reserve),
        ] {
            let directory = tempfile::tempdir().unwrap();
            let temporary = archive(directory.path(), "complete.tmp", b"completed backup");
            let destination = directory.path().join("new.rhythm-backup");
            assert_eq!(
                publish(&temporary, &destination, level, refused),
                Ok(expected)
            );
            assert_eq!(fs::read(&destination).unwrap(), b"completed backup");
            assert!(!temporary.exists());
        }
    }

    #[test]
    fn a_refused_link_never_replaces_an_existing_destination() {
        for level in [NEW, OLD] {
            let directory = tempfile::tempdir().unwrap();
            let temporary = archive(directory.path(), "complete.tmp", b"completed backup");
            let destination = archive(
                directory.path(),
                "user-file.rhythm-backup",
                b"preexisting user data",
            );
            assert_eq!(
                publish(&temporary, &destination, level, refused),
                Err(EXISTS.into())
            );
            assert_eq!(fs::read(&destination).unwrap(), b"preexisting user data");
            assert_eq!(fs::read(&temporary).unwrap(), b"completed backup");
        }
    }

    #[test]
    fn other_link_errors_keep_their_meaning() {
        let directory = tempfile::tempdir().unwrap();
        let temporary = archive(directory.path(), "complete.tmp", b"completed backup");
        let destination = directory.path().join("new.rhythm-backup");
        let exists = |_: &Path, _: &Path| Err(io::Error::from_raw_os_error(libc::EEXIST));
        assert_eq!(
            publish(&temporary, &destination, NEW, exists),
            Err(EXISTS.into())
        );
        let full = |_: &Path, _: &Path| Err(io::Error::from_raw_os_error(libc::ENOSPC));
        assert_eq!(
            publish(&temporary, &destination, NEW, full),
            Err(FAILED.into())
        );
        // Neither fell back to a rename.
        assert!(!destination.exists());
        assert!(temporary.exists());
    }

    #[test]
    fn a_failed_rename_takes_its_reservation_back() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("missing.tmp");
        let destination = directory.path().join("new.rhythm-backup");
        assert_eq!(
            publish(&missing, &destination, OLD, refused),
            Err(FAILED.into())
        );
        assert!(!destination.exists());
        assert_eq!(
            publish(&missing, &destination, NEW, refused),
            Err(FAILED.into())
        );
        assert!(!destination.exists());
    }

    /// Many backups race for one name: exactly one is published, it is whole,
    /// and every other keeps its temporary file. A reader that watches the name
    /// meanwhile sees nothing or one whole archive (the rename), or the empty
    /// reservation (before Android 11), never part of one.
    fn race(level: Option<u32>, empty_allowed: bool) {
        const RACERS: usize = 8;
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("same.rhythm-backup");
        let payloads: Vec<Vec<u8>> = (0..RACERS)
            .map(|racer| format!("archive {racer} ").repeat(4096).into_bytes())
            .collect();
        let temporaries: Vec<PathBuf> = (0..RACERS)
            .map(|racer| archive(directory.path(), &format!("{racer}.tmp"), &payloads[racer]))
            .collect();
        let start = Arc::new(Barrier::new(RACERS + 1));
        let done = Arc::new(AtomicBool::new(false));
        let watcher = {
            let destination = destination.clone();
            let payloads = payloads.clone();
            let done = done.clone();
            thread::spawn(move || {
                let mut seen = 0;
                while !done.load(Ordering::Acquire) {
                    if let Ok(bytes) = fs::read(&destination) {
                        assert!(
                            payloads.contains(&bytes) || (empty_allowed && bytes.is_empty()),
                            "the name showed {} bytes of no whole archive",
                            bytes.len()
                        );
                        seen += 1;
                    }
                }
                seen
            })
        };
        let racers: Vec<_> = temporaries
            .iter()
            .map(|temporary| {
                let (temporary, destination, start) =
                    (temporary.clone(), destination.clone(), start.clone());
                thread::spawn(move || {
                    start.wait();
                    publish(&temporary, &destination, level, refused)
                })
            })
            .collect();
        start.wait();
        let results: Vec<_> = racers
            .into_iter()
            .map(|racer| racer.join().unwrap())
            .collect();
        done.store(true, Ordering::Release);
        watcher.join().unwrap();
        let winners: Vec<usize> = (0..RACERS)
            .filter(|racer| results[*racer].is_ok())
            .collect();
        assert_eq!(winners.len(), 1, "{results:?}");
        let winner = winners[0];
        assert_eq!(fs::read(&destination).unwrap(), payloads[winner]);
        for racer in (0..RACERS).filter(|racer| *racer != winner) {
            assert_eq!(results[racer], Err(EXISTS.into()));
            assert_eq!(fs::read(&temporaries[racer]).unwrap(), payloads[racer]);
        }
        assert!(!temporaries[winner].exists());
    }

    #[test]
    fn racing_renames_publish_one_whole_archive_and_replace_nothing() {
        for _ in 0..20 {
            race(NEW, false);
        }
    }

    #[test]
    fn racing_reservations_publish_one_whole_archive_and_replace_nothing() {
        for _ in 0..20 {
            race(OLD, true);
        }
    }
}
