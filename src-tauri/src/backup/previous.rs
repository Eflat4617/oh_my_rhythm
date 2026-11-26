//! What a finished restore leaves: the data it replaced, in
//! `.rhythm-restore-previous-<seconds>-<pid>` beside the live data
//! (`restore.rs`). The desktop keeps it for the person to remove from the
//! data folder. A phone shows no app folder, so the Android app removes it
//! by itself: at a start whose store opened, every such folder made
//! [`KEEP_SECONDS`] or more before is removed, and the data settings can show
//! its size and remove it sooner. The phone has no way back to that data
//! (undoing a restore is a backup made before it, or device sync); the week
//! leaves it for a fixed build or a development build to recover. Nothing
//! is removed while a restore is waiting for the next start.
use serde::Serialize;
#[cfg(any(target_os = "android", test))]
use std::{
    fs,
    path::{Path, PathBuf},
};

#[cfg(any(target_os = "android", test))]
use super::restore::{JOURNAL, PREVIOUS_PREFIX, STAGING};

/// How long a phone keeps what a restore replaced.
#[cfg(any(target_os = "android", test))]
pub(crate) const KEEP_SECONDS: u64 = 7 * 24 * 60 * 60;

#[cfg(not(target_os = "android"))]
const DESKTOP: &str =
    "데스크톱 앱은 복원 전 자료를 데이터 폴더에 남겨 둡니다. 필요 없으면 그 폴더를 직접 지워 주세요.";

/// The data finished restores left on this device.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct RestorePrevious {
    /// How many restores left data.
    pub folders: u32,
    /// Its size in bytes.
    pub bytes: u64,
    /// When the newest of them was made, in seconds since the epoch (as a
    /// backup's `created_at`); `None` when there is none.
    pub restored_at: Option<String>,
    /// From when the app removes all of it at a start: [`KEEP_SECONDS`] after
    /// the newest.
    pub removed_after: Option<String>,
}

/// The data finished restores left (Android).
#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn backup_previous_data(
    state: tauri::State<'_, crate::AppState>,
) -> Result<RestorePrevious, String> {
    #[cfg(target_os = "android")]
    {
        let root = state.data_root.clone();
        tokio::task::spawn_blocking(move || summary(&root))
            .await
            .map_err(|_| "복원 전 자료를 확인하지 못했습니다.".to_owned())
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = state;
        Err(DESKTOP.into())
    }
}

/// Removes the data finished restores left now (Android), and answers what is
/// left (nothing, unless a folder could not be removed).
#[cfg(feature = "app")]
#[tauri::command]
pub(crate) async fn backup_remove_previous_data(
    state: tauri::State<'_, crate::AppState>,
) -> Result<RestorePrevious, String> {
    #[cfg(target_os = "android")]
    {
        // Backup and restore hold maintenance too; a restore staged meanwhile
        // waits for the next start, and its data is never touched.
        let maintenance = state.exclusive_maintenance().await?;
        let root = state.data_root.clone();
        tokio::task::spawn_blocking(move || {
            let _maintenance = maintenance;
            remove_all(&root)?;
            Ok(summary(&root))
        })
        .await
        .map_err(|_| "복원 전 자료를 지우지 못했습니다.".to_owned())?
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = state;
        Err(DESKTOP.into())
    }
}

/// At a start whose store opened, removes in the background what restores
/// left [`KEEP_SECONDS`] or more ago (Android).
#[cfg(target_os = "android")]
pub(crate) fn remove_expired_previous_data(root: PathBuf) {
    std::thread::spawn(move || {
        let removed = remove_expired(&root, now());
        if removed > 0 {
            eprintln!("Backup: 일주일이 지난 복원 전 자료 {removed}개를 지웠습니다.");
        }
    });
}

#[cfg(target_os = "android")]
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// A restore is staged and waits for the next start, which moves the live
/// data into a new previous folder.
#[cfg(any(target_os = "android", test))]
fn restore_pending(root: &Path) -> bool {
    root.join(JOURNAL).exists() || root.join(STAGING).exists()
}

#[cfg(any(target_os = "android", test))]
struct Previous {
    path: PathBuf,
    /// The seconds in its name; `None` (treated as old) if they do not read.
    made_at: Option<u64>,
}

/// The folders of finished restores: real folders (never links) named with
/// the prefix. None while a restore is pending.
#[cfg(any(target_os = "android", test))]
fn previous_folders(root: &Path) -> Vec<Previous> {
    if restore_pending(root) {
        return Vec::new();
    }
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let rest = name.strip_prefix(PREVIOUS_PREFIX)?;
            let metadata = fs::symlink_metadata(entry.path()).ok()?;
            if !metadata.is_dir() {
                return None;
            }
            Some(Previous {
                path: entry.path(),
                made_at: rest
                    .split('-')
                    .next()
                    .and_then(|seconds| seconds.parse().ok()),
            })
        })
        .collect()
}

/// Bytes under `path`, following no link.
#[cfg(any(target_os = "android", test))]
fn size(path: &Path) -> u64 {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return 0;
    };
    if metadata.is_dir() {
        fs::read_dir(path).map_or(0, |entries| {
            entries.flatten().map(|entry| size(&entry.path())).sum()
        })
    } else if metadata.is_file() {
        metadata.len()
    } else {
        0
    }
}

#[cfg(any(target_os = "android", test))]
fn summary(root: &Path) -> RestorePrevious {
    let folders = previous_folders(root);
    let newest = folders
        .iter()
        .map(|folder| folder.made_at.unwrap_or(0))
        .max();
    RestorePrevious {
        folders: u32::try_from(folders.len()).unwrap_or(u32::MAX),
        bytes: folders.iter().map(|folder| size(&folder.path)).sum(),
        restored_at: newest.map(|seconds| seconds.to_string()),
        removed_after: newest.map(|seconds| seconds.saturating_add(KEEP_SECONDS).to_string()),
    }
}

/// Removes the folders made [`KEEP_SECONDS`] or more before `now`; how many.
#[cfg(any(target_os = "android", test))]
fn remove_expired(root: &Path, now: u64) -> usize {
    previous_folders(root)
        .into_iter()
        .filter(|folder| folder.made_at.unwrap_or(0).saturating_add(KEEP_SECONDS) <= now)
        .filter(|folder| remove(&folder.path).is_ok())
        .count()
}

#[cfg(any(target_os = "android", test))]
fn remove_all(root: &Path) -> Result<(), String> {
    if restore_pending(root) {
        return Err(
            "복원을 마무리하기 전이라 지울 수 없습니다. 앱을 다시 연 뒤 지워 주세요.".into(),
        );
    }
    for folder in previous_folders(root) {
        remove(&folder.path).map_err(|_| "복원 전 자료를 모두 지우지 못했습니다.")?;
    }
    Ok(())
}

#[cfg(any(target_os = "android", test))]
fn remove(path: &Path) -> std::io::Result<()> {
    match fs::remove_dir_all(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::database;
    use super::super::{create, extract_verified, inspect, recover_pending_restore, write_journal};
    use super::*;

    const MADE_AT: u64 = 1_790_000_000;

    /// A data folder after a real restore whose previous folder is named
    /// with `MADE_AT`: the old database and a 10-byte attachment.
    fn restored() -> (tempfile::TempDir, String) {
        let workspace = tempfile::tempdir().unwrap();
        let source = workspace.path().join("source.sqlite3");
        database(&source, 0, None);
        fs::create_dir(workspace.path().join("resources")).unwrap();
        let archive = workspace.path().join("backup.rhythm-backup");
        create(
            &archive,
            &source,
            &workspace.path().join("resources"),
            "test".into(),
            6,
            0,
        )
        .unwrap();
        let preview = inspect(&archive).unwrap();

        let target = tempfile::tempdir().unwrap();
        let root = target.path();
        database(&root.join("rhythm.sqlite3"), 2, None);
        fs::create_dir(root.join("resources")).unwrap();
        fs::write(root.join("resources").join("a.bin"), [7u8; 10]).unwrap();
        let stage = root.join(STAGING);
        extract_verified(&archive, &stage).unwrap();
        fs::create_dir_all(stage.join("resources")).unwrap();
        let name = format!("{PREVIOUS_PREFIX}{MADE_AT}-4242");
        write_journal(root, &name, true, &preview).unwrap();
        recover_pending_restore(root).unwrap().unwrap();
        assert!(root.join(&name).join("resources").join("a.bin").is_file());
        (target, name)
    }

    #[test]
    fn a_finished_restore_shows_its_size_and_when_it_goes() {
        let (target, name) = restored();
        let root = target.path();
        let old_database = fs::metadata(root.join(&name).join("rhythm.sqlite3"))
            .unwrap()
            .len();
        assert_eq!(
            summary(root),
            RestorePrevious {
                folders: 1,
                bytes: old_database + 10,
                restored_at: Some(MADE_AT.to_string()),
                removed_after: Some((MADE_AT + KEEP_SECONDS).to_string()),
            }
        );
        let nothing = tempfile::tempdir().unwrap();
        assert_eq!(
            summary(nothing.path()),
            RestorePrevious {
                folders: 0,
                bytes: 0,
                restored_at: None,
                removed_after: None
            }
        );
    }

    #[test]
    fn a_start_removes_it_only_after_a_week_and_keeps_the_live_data() {
        let (target, name) = restored();
        let root = target.path();
        assert_eq!(remove_expired(root, MADE_AT + KEEP_SECONDS - 1), 0);
        assert!(root.join(&name).is_dir());
        assert_eq!(remove_expired(root, MADE_AT + KEEP_SECONDS), 1);
        assert!(!root.join(&name).exists());
        assert!(root.join("rhythm.sqlite3").is_file());
        assert!(root.join("resources").is_dir());
        assert_eq!(summary(root).folders, 0);
    }

    #[test]
    fn nothing_goes_while_a_restore_waits_for_the_next_start() {
        for pending in [JOURNAL, STAGING] {
            let (target, name) = restored();
            let root = target.path();
            if pending == STAGING {
                fs::create_dir(root.join(STAGING)).unwrap();
            } else {
                fs::write(root.join(JOURNAL), b"{}").unwrap();
            }
            assert_eq!(remove_expired(root, u64::MAX), 0, "{pending}");
            assert!(remove_all(root).is_err(), "{pending}");
            assert!(root.join(&name).is_dir(), "{pending}");
            assert_eq!(summary(root).folders, 0, "{pending}");
        }
    }

    #[test]
    fn removing_now_takes_every_finished_restore_and_nothing_else() {
        let (target, name) = restored();
        let root = target.path();
        // A second restore's folder with an unreadable time, a file and a
        // link with the prefix, and an unrelated folder.
        let odd = root.join(format!("{PREVIOUS_PREFIX}later"));
        fs::create_dir(&odd).unwrap();
        fs::write(odd.join("x"), b"12345").unwrap();
        fs::write(root.join(format!("{PREVIOUS_PREFIX}1-1")), b"file").unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("keep"), b"keep").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), root.join(format!("{PREVIOUS_PREFIX}2-2")))
            .unwrap();
        fs::create_dir(root.join("models")).unwrap();
        let listed = summary(root);
        assert_eq!(listed.folders, 2);
        // The unreadable time reads as old, so it never holds back the newest.
        assert_eq!(listed.restored_at, Some(MADE_AT.to_string()));
        // An unreadable time is old enough for a start, the dated one is not.
        assert_eq!(remove_expired(root, MADE_AT), 1);
        assert!(!odd.exists() && root.join(&name).is_dir());
        remove_all(root).unwrap();
        assert!(!root.join(&name).exists());
        assert_eq!(summary(root).folders, 0);
        assert!(root.join(format!("{PREVIOUS_PREFIX}1-1")).is_file());
        assert!(root.join("models").is_dir() && root.join("rhythm.sqlite3").is_file());
        assert!(outside.path().join("keep").is_file());
    }
}
