//! The local backup a device sync choice makes first (PHASE5-PLAN §2.7,
//! §2.8; invariant I4): before 합치기, 서버 자료로 시작 and 이 기기를 서버에
//! 맞추기, the whole profile is saved as an ordinary `.rhythm-backup` (the
//! database and the downloaded files, as 설정 › 백업 makes it) in
//! `<data folder>/device-sync-backups/`, so 설정 › 복원 brings back what the
//! choice replaced. The newest [`KEPT`] stay; making one removes the older
//! ones of that folder, and nothing else.
//!
//! The snapshot and the digest of this device's records are read under one
//! hold of the store, so the digest names exactly what the backup holds: a
//! choice that replaces records refuses to when they no longer have it
//! (`round::Failure::Changed`).
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use rhythm_device_sync::Digest;
use serde::Serialize;

use super::records::local_digest;
use crate::storage::Store;

/// The folder of the local backups, in the data folder.
pub(crate) const FOLDER: &str = "device-sync-backups";
/// Local backups kept.
pub(crate) const KEPT: usize = 3;
const PREFIX: &str = "rhythm-";
const EXTENSION: &str = ".rhythm-backup";

/// Why a local backup is made; the last part of its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    /// 합치기.
    Merge,
    /// 이 기기를 서버에 맞추기.
    MatchServer,
    /// 서버 자료로 시작.
    StartFromServer,
}

impl Reason {
    fn tag(self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::MatchServer => "match-server",
            Self::StartFromServer => "start-from-server",
        }
    }
}

/// A local backup, as 설정 › 기기 동기화 shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct DeviceSyncBackup {
    /// Where it is, to restore it from 설정 › 백업.
    pub(crate) path: String,
    pub(crate) name: String,
    /// When it was made (UTC).
    pub(crate) created_at: String,
}

/// A backup just made, and the digest of the records it holds.
pub(crate) struct Made {
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the simulation restores from it; the status reads the newest backup's folder"
        )
    )]
    pub(crate) backup: DeviceSyncBackup,
    pub(crate) digest: Digest,
}

/// Removes the snapshot when the backup is done, made or not.
struct Snapshot(PathBuf);

impl Drop for Snapshot {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Makes a local backup of the profile in `data_root`. Blocking: the
/// commands run it on a blocking thread. Errors are Korean.
pub(crate) fn make(store: &Mutex<Store>, data_root: &Path, reason: Reason) -> Result<Made, String> {
    static SEQUENCE: AtomicU64 = AtomicU64::new(1);
    let folder = data_root.join(FOLDER);
    fs::create_dir_all(&folder).map_err(|_| "로컬 백업 폴더를 만들지 못했습니다.".to_owned())?;
    // Named as the app's own snapshots, so a crash leaves nothing the next
    // start does not remove (`backup::remove_stale_backup_snapshots`).
    let snapshot = Snapshot(data_root.join(format!(
        ".rhythm-backup-{}-sync{}.sqlite3",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    )));
    let (schema, documents, digest) = {
        let store = store
            .lock()
            .map_err(|_| "로컬 저장소에 접근할 수 없습니다.".to_owned())?;
        let (schema, documents) = store.backup_summary()?;
        store.backup_to(&snapshot.0)?;
        let (digest, _) = store
            .device_sync_read(local_digest)
            .map_err(|_| "로컬 백업의 기록을 확인하지 못했습니다.".to_owned())?;
        (schema, documents, digest)
    };
    let now = chrono::Utc::now();
    let stamp = now.format("%Y%m%dT%H%M%S%3fZ");
    let name = (1..=100)
        .map(|number| {
            if number == 1 {
                format!("{PREFIX}{stamp}-{}{EXTENSION}", reason.tag())
            } else {
                format!("{PREFIX}{stamp}-{}-{number}{EXTENSION}", reason.tag())
            }
        })
        .find(|name| !folder.join(name).exists())
        .ok_or_else(|| "로컬 백업 파일 이름을 정하지 못했습니다.".to_owned())?;
    let destination = folder.join(&name);
    crate::backup::create(
        &destination,
        &snapshot.0,
        &data_root.join("resources"),
        now.timestamp().to_string(),
        schema,
        documents,
    )?;
    drop(snapshot);
    prune(&folder, &name);
    Ok(Made {
        backup: DeviceSyncBackup {
            path: destination.to_string_lossy().into_owned(),
            name,
            created_at: now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        },
        digest,
    })
}

/// The local backups in `folder`, oldest first: their names carry the time.
fn list(folder: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut found: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            (name.starts_with(PREFIX) && name.ends_with(EXTENSION)).then(|| (name, entry.path()))
        })
        .collect();
    found.sort();
    found
}

/// Removes the oldest local backups past [`KEPT`], never `made`. A file
/// that cannot be removed stays; it is only disk space.
fn prune(folder: &Path, made: &str) {
    let found = list(folder);
    let excess = found.len().saturating_sub(KEPT);
    for (name, path) in found.into_iter().take(excess) {
        if name != made {
            let _ = fs::remove_file(path);
        }
    }
}

/// The newest local backup in `data_root`, if any.
pub(crate) fn newest(data_root: &Path) -> Option<DeviceSyncBackup> {
    let (name, path) = list(&data_root.join(FOLDER)).pop()?;
    let created_at = fs::metadata(&path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .map(|time| {
            chrono::DateTime::<chrono::Utc>::from(time)
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
        })
        .unwrap_or_default();
    Some(DeviceSyncBackup {
        path: path.to_string_lossy().into_owned(),
        name,
        created_at,
    })
}
