//! Backups, daily backups and their retention, the consistency check and
//! restore (PHASE5-PLAN §2.6 "운영", §2.8; invariants I4 and I12), in one
//! process on temporary directories. Requests go through `handle` as in
//! `tests/api.rs`; the binary is in `tests/cli.rs`.

// Test code: a failed unwrap is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU32, Ordering};

use axum::body::Body as HttpBody;
use axum::http::Request;
use rhythm_device_sync::wire::{
    BatchAccepted, BatchRequest, ChangeLine, Paired, ServerBackup, Status,
};
use rhythm_device_sync::{Body, Record, RecordKey, RecordType, State};
use rhythm_sync_server::maintenance::{
    self, BackupKind, DAILY_BACKUP_INTERVAL_MS, DAILY_BACKUPS_KEPT, MaintenanceError,
    PRE_UPLOAD_BACKUPS_KEPT,
};
use rhythm_sync_server::system::{Clock, OsRandom, uuid_v7};
use rhythm_sync_server::{Server, Store, handle};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};

const START_MS: i64 = 1_764_000_000_000;
const SECOND_MS: i64 = 1000;
const HOUR_MS: i64 = 60 * 60 * SECOND_MS;

struct Directory(PathBuf);

impl Directory {
    fn new(name: &str) -> Self {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let path = std::env::temp_dir().join(format!(
            "rhythm-sync-maintenance-{name}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&path);
        Self(path)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug)]
struct ManualClock(AtomicI64);

impl Clock for ManualClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// A server on a data directory, as `serve` runs it.
struct Running {
    server: Arc<Server>,
    clock: Arc<ManualClock>,
}

impl Running {
    fn open(data: &Path, now_ms: i64) -> Self {
        let clock = Arc::new(ManualClock(AtomicI64::new(now_ms)));
        let server = Arc::new(Server::new(
            Store::open(data).unwrap(),
            clock.clone(),
            Arc::new(OsRandom),
        ));
        Self { server, clock }
    }

    fn now(&self) -> i64 {
        self.clock.now_ms()
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        body: Option<Vec<u8>>,
    ) -> (u16, String) {
        let mut request = Request::builder().method(method).uri(path);
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let request = request
            .body(body.map_or_else(HttpBody::empty, HttpBody::from))
            .unwrap();
        let response = handle(&self.server, request).await;
        let status = response.status().as_u16();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    fn code(&self) -> String {
        let (code, _) = self
            .server
            .store()
            .new_pairing_code(None, self.now(), &OsRandom)
            .unwrap();
        code.grouped()
    }

    async fn pair_with(&self, code: &str, name: &str) -> (u16, String) {
        let body = json!({"code": code, "name": name}).to_string().into_bytes();
        self.call("POST", "/v1/pair", None, Some(body)).await
    }

    async fn pair(&self, name: &str) -> Paired {
        let code = self.code();
        let (status, body) = self.pair_with(&code, name).await;
        assert_eq!(status, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    }

    async fn push(&self, token: &str, batch: &BatchRequest) -> (u16, String) {
        let body = serde_json::to_vec(batch).unwrap();
        self.call("POST", "/v1/batches", Some(token), Some(body))
            .await
    }

    async fn pushed(&self, token: &str, batch: &BatchRequest) -> u64 {
        let (status, body) = self.push(token, batch).await;
        assert_eq!(status, 200, "{body}");
        serde_json::from_str::<BatchAccepted>(&body).unwrap().rev
    }

    async fn pull(&self, token: &str, after: u64, epoch: &str) -> (u16, String) {
        let path = format!("/v1/changes?after={after}&epoch={epoch}&schema=1");
        self.call("GET", &path, Some(token), None).await
    }

    async fn status(&self, token: &str) -> Status {
        let (status, body) = self.call("GET", "/v1/status", Some(token), None).await;
        assert_eq!(status, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    }
}

#[track_caller]
fn refused(answer: &(u16, String), status: u16, code: &str) {
    let body: Value = serde_json::from_str(&answer.1).unwrap_or(Value::Null);
    assert_eq!(
        (answer.0, body["code"].as_str().unwrap_or("")),
        (status, code),
        "{}",
        answer.1
    );
}

fn live(kind: &str, key: &str, body: &Value) -> Record {
    Record::new(
        RecordType::new(kind).unwrap(),
        RecordKey::new([key]).unwrap(),
        State::Live(Body::from_value(body).unwrap()),
    )
}

fn gone(kind: &str, key: &str) -> Record {
    Record::new(
        RecordType::new(kind).unwrap(),
        RecordKey::new([key]).unwrap(),
        State::Deleted,
    )
}

fn batch(epoch: &str, base: u64, records: Vec<Record>) -> BatchRequest {
    BatchRequest {
        batch_id: uuid_v7(START_MS, &OsRandom).unwrap(),
        base,
        epoch: epoch.to_owned(),
        schema: 1,
        records,
    }
}

/// A data directory with one device and `batches` batches written through
/// the store: one live record each, the last also deleting the first.
/// Returns the space's epoch.
fn seed(data: &Path, batches: u64) -> String {
    let space = Store::create(data, START_MS, &OsRandom).unwrap();
    let store = Store::open(data).unwrap();
    let (code, _) = store.new_pairing_code(None, START_MS, &OsRandom).unwrap();
    let device = store.pair(&code, "laptop", START_MS, &OsRandom).unwrap();
    for rev in 1..=batches {
        let mut records = vec![live("task", &format!("t{rev}"), &json!({"title": rev}))];
        if rev == batches && rev > 1 {
            records.push(gone("task", "t1"));
        }
        let written = store
            .write_batch(&device.id, &batch(&space.epoch, rev - 1, records), START_MS)
            .unwrap();
        assert_eq!(written.rev, rev);
    }
    space.epoch
}

/// The space row of a file, read without changing it.
fn space_row(file: &Path) -> (u64, String, Vec<u8>) {
    let connection = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    connection
        .query_row("SELECT head, epoch, digest FROM space", [], |row| {
            Ok((
                row.get::<_, i64>(0)?.try_into().unwrap(),
                row.get(1)?,
                row.get(2)?,
            ))
        })
        .unwrap()
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .map(|entries| {
            entries
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restore_gives_a_new_epoch_that_stops_every_device_until_it_chooses() {
    let directory = Directory::new("restore");
    let data = directory.join("data");
    Store::create(&data, START_MS, &OsRandom).unwrap();
    let running = Running::open(&data, START_MS);
    let laptop = running.pair("laptop").await;
    let phone = running.pair("phone").await;
    let epoch = laptop.epoch.clone();
    let first = batch(
        &epoch,
        0,
        vec![
            live("task", "a", &json!({"title": "one"})),
            live("task", "b", &json!({"title": "two"})),
        ],
    );
    assert_eq!(running.pushed(&laptop.token, &first).await, 1);
    // A code nobody used before the backup was made.
    let early_code = running.code();
    let (backup, backed_up) =
        maintenance::backup_into_dir(&data, BackupKind::Manual, running.now()).unwrap();
    assert_eq!(
        (backed_up.head, backed_up.records, backed_up.epoch.as_str()),
        (1, 2, epoch.as_str())
    );
    assert!(
        backup
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("manual-")
    );

    // After the backup: more data, a device paired and one revoked.
    let second = batch(
        &epoch,
        1,
        vec![
            live("task", "a", &json!({"title": "one, edited"})),
            gone("task", "b"),
            live("note", "c", &json!({"text": "three"})),
        ],
    );
    assert_eq!(running.pushed(&laptop.token, &second).await, 2);
    let tablet = running.pair("tablet").await;
    // A newer app raised the space's sync schema after the backup.
    let mut newer = batch(&epoch, 2, vec![live("note", "d", &json!({"text": "four"}))]);
    newer.schema = 2;
    assert_eq!(running.pushed(&tablet.token, &newer).await, 3);
    running
        .server
        .store()
        .revoke(&phone.device_id, None, running.now())
        .unwrap();
    let before = running.status(&laptop.token).await;
    assert_eq!((before.head, before.sync_schema), (3, 2));

    // A restore needs the server stopped.
    let lock = maintenance::lock(&data).unwrap();
    assert!(matches!(
        maintenance::restore(&data, &backup, running.now(), &OsRandom),
        Err(MaintenanceError::ServerRunning)
    ));
    drop(lock);
    let now = running.now();
    drop(running);
    let restored = maintenance::restore(&data, &backup, now, &OsRandom).unwrap();
    let new_epoch = restored.summary.epoch.clone();
    assert_eq!(restored.previous_epoch.as_deref(), Some(epoch.as_str()));
    assert_ne!(new_epoch, epoch);
    assert_eq!(
        (
            restored.summary.space.as_str(),
            restored.summary.head,
            restored.summary.records,
            restored.summary.digest
        ),
        (backed_up.space.as_str(), 1, 2, backed_up.digest)
    );
    // The data the restore replaced is kept, whole (I4).
    let saved = restored.saved.clone().unwrap();
    assert!(
        saved
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("pre-restore-")
    );
    assert_eq!(
        space_row(&saved),
        (3, epoch.clone(), before.digest.bytes().to_vec())
    );
    // The sync schema never goes down: an older app stays refused (I11).
    assert_eq!(restored.summary.sync_schema, 2);
    let report = maintenance::check(&data).unwrap();
    assert!(report.is_consistent(), "{:?}", report.problems);
    assert_eq!(report.summary.unwrap(), restored.summary);
    assert!(!data.join("sync.sqlite3.restoring").exists());

    let running = Running::open(&data, now);
    // Every device's cursor and base belong to the old epoch: the server
    // refuses its pulls and pushes until its user chooses (I12, D53).
    for after in [0, 1, 3] {
        let path = format!("/v1/changes?after={after}&epoch={epoch}&schema=2");
        refused(
            &running.call("GET", &path, Some(&laptop.token), None).await,
            409,
            "epoch_mismatch",
        );
    }
    for base in [1, 3] {
        let mut edit = batch(
            &epoch,
            base,
            vec![live("task", "a", &json!({"title": "late"}))],
        );
        edit.schema = 2;
        refused(
            &running.push(&laptop.token, &edit).await,
            409,
            "epoch_mismatch",
        );
    }
    // The retry of a batch written after the backup is refused too: the
    // restored data never had it.
    refused(
        &running.push(&tablet.token, &newer).await,
        409,
        "epoch_mismatch",
    );
    // The status tells a device the new epoch and the restored state.
    let status = running.status(&laptop.token).await;
    assert_eq!(
        (
            status.epoch.as_str(),
            status.head,
            status.records,
            status.digest
        ),
        (new_epoch.as_str(), 1, 2, backed_up.digest)
    );
    // Devices are as they were just before the restore: one paired since the
    // backup keeps working, one revoked since stays revoked.
    assert_eq!(running.status(&tablet.token).await.epoch, new_epoch);
    refused(
        &running
            .call("GET", "/v1/status", Some(&phone.token), None)
            .await,
        401,
        "revoked",
    );
    // A pairing code left unused in the backup does not come back.
    refused(
        &running.pair_with(&early_code, "stranger").await,
        401,
        "pairing_failed",
    );
    // A device that chose syncs again under the new epoch, from the
    // restored records, once its app is new enough.
    refused(
        &running.pull(&laptop.token, 0, &new_epoch).await,
        426,
        "upgrade_required",
    );
    let path = format!("/v1/changes?after=0&epoch={new_epoch}&schema=2");
    let (status, body) = running.call("GET", &path, Some(&laptop.token), None).await;
    assert_eq!(status, 200, "{body}");
    let lines: Vec<ChangeLine> = body
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let mut restored_records = Vec::new();
    for line in &lines[..lines.len() - 1] {
        let ChangeLine::Change(change) = line else {
            panic!("{line:?}");
        };
        restored_records.push(change.record.clone());
    }
    assert_eq!(restored_records, first.records);
    assert_eq!(lines.last(), Some(&ChangeLine::End { head: 1 }));
    let mut again = batch(
        &new_epoch,
        1,
        vec![live("task", "a", &json!({"title": "mine"}))],
    );
    again.schema = 2;
    assert_eq!(running.pushed(&laptop.token, &again).await, 2);
}

#[test]
fn a_restore_into_an_empty_directory_brings_the_space_to_a_new_machine() {
    let directory = Directory::new("move");
    let old = directory.join("old");
    let epoch = seed(&old, 2);
    let backup = directory.join("sync-backup.sqlite3");
    let backed_up = maintenance::backup(&old, &backup).unwrap();
    let new = directory.join("new");
    let restored = maintenance::restore(&new, &backup, START_MS + HOUR_MS, &OsRandom).unwrap();
    assert_eq!(restored.previous_epoch, None);
    assert_eq!(restored.saved, None);
    assert_ne!(restored.summary.epoch, epoch);
    assert_eq!(
        (
            restored.summary.space.as_str(),
            restored.summary.head,
            restored.summary.digest,
            restored.summary.devices
        ),
        (backed_up.space.as_str(), 2, backed_up.digest, 1)
    );
    assert!(maintenance::check(&new).unwrap().is_consistent());
    assert_eq!(
        Store::open(&new).unwrap().space().unwrap().epoch,
        restored.summary.epoch
    );
    #[cfg(unix)]
    {
        assert_eq!(mode(&new), 0o700);
        assert_eq!(mode(&new.join("sync.sqlite3")), 0o600);
    }
}

#[test]
fn a_restore_refuses_what_is_not_this_spaces_good_backup_and_changes_nothing() {
    let directory = Directory::new("refuse");
    let data = directory.join("data");
    let epoch = seed(&data, 2);
    let good = directory.join("good.sqlite3");
    maintenance::backup(&data, &good).unwrap();
    // The lock file is the one `serve` makes too.
    drop(maintenance::lock(&data).unwrap());
    let state = || {
        let report = maintenance::check(&data).unwrap();
        assert!(report.is_consistent(), "{:?}", report.problems);
        (
            report.summary.unwrap(),
            names(&data),
            names(&data.join("backups")),
        )
    };
    let unchanged = state();
    assert_eq!(unchanged.0.epoch, epoch);

    let copy = |name: &str| {
        let path = directory.join(name);
        std::fs::copy(&good, &path).unwrap();
        path
    };
    let missing = directory.join("missing.sqlite3");
    let with_wal = copy("with-wal.sqlite3");
    std::fs::write(directory.join("with-wal.sqlite3-wal"), b"frames").unwrap();
    let text = directory.join("notes.txt");
    std::fs::write(&text, "not a database").unwrap();
    let empty = directory.join("empty.sqlite3");
    std::fs::write(&empty, b"").unwrap();
    let damaged = copy("damaged.sqlite3");
    Connection::open(&damaged)
        .unwrap()
        .execute_batch(r#"UPDATE record SET body = '{"title":"forged"}' WHERE body IS NOT NULL"#)
        .unwrap();
    let elsewhere = directory.join("elsewhere");
    seed(&elsewhere, 1);
    let foreign = directory.join("foreign.sqlite3");
    maintenance::backup(&elsewhere, &foreign).unwrap();

    let restore = |source: &Path| maintenance::restore(&data, source, START_MS, &OsRandom);
    assert!(matches!(
        restore(&missing),
        Err(MaintenanceError::NoSuchFile(_))
    ));
    assert!(matches!(
        restore(&with_wal),
        Err(MaintenanceError::JournalBeside(_))
    ));
    assert!(matches!(
        restore(&text),
        Err(MaintenanceError::NotABackup(_))
    ));
    assert!(matches!(
        restore(&empty),
        Err(MaintenanceError::NotABackup(_))
    ));
    match restore(&damaged) {
        Err(MaintenanceError::Inconsistent(problems)) => assert!(
            problems
                .iter()
                .any(|problem| problem.contains("stored hash does not match")),
            "{problems:?}"
        ),
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        restore(&foreign),
        Err(MaintenanceError::OtherSpace { .. })
    ));
    // Nothing changed: the same data and epoch, no file left behind, no
    // pre-restore backup.
    assert_eq!(state(), unchanged);
    // The good backup still restores.
    assert!(restore(&good).is_ok());
}

/// `POST /v1/backups` (PHASE5-PLAN §2.8, I4): before a device pushes a
/// restored backup over the server's records, the server saves them as
/// they are. Asking again while nothing was written answers the same backup
/// and writes none; the newest ten are kept and no other backup is touched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_backup_before_an_upload_holds_what_the_upload_replaces() {
    let directory = Directory::new("pre-upload");
    let data = directory.join("data");
    let folder = data.join(maintenance::BACKUP_DIR);
    Store::create(&data, START_MS, &OsRandom).unwrap();
    let running = Running::open(&data, START_MS);
    let laptop = running.pair("laptop").await;
    let epoch = laptop.epoch.clone();
    let first = batch(&epoch, 0, vec![live("task", "a", &json!({"title": "one"}))]);
    assert_eq!(running.pushed(&laptop.token, &first).await, 1);
    let (manual, _) = maintenance::backup_into_dir(&data, BackupKind::Manual, START_MS).unwrap();

    refused(
        &running.call("POST", "/v1/backups", None, None).await,
        401,
        "unauthorized",
    );
    refused(
        &running
            .call("GET", "/v1/backups", Some(&laptop.token), None)
            .await,
        404,
        "not_found",
    );
    let backup = async || {
        let (status, body) = running
            .call("POST", "/v1/backups", Some(&laptop.token), None)
            .await;
        assert_eq!(status, 200, "{body}");
        serde_json::from_str::<ServerBackup>(&body).unwrap()
    };
    let pre_upload = || -> Vec<String> {
        names(&folder)
            .into_iter()
            .filter(|name| name.starts_with("pre-upload-"))
            .collect()
    };
    let made = backup().await;
    assert_eq!(
        made,
        ServerBackup {
            epoch: epoch.clone(),
            head: 1
        }
    );
    let files = pre_upload();
    assert_eq!(files.len(), 1, "{files:?}");
    let file = folder.join(&files[0]);
    assert_eq!(space_row(&file).0, 1);
    let title: String = Connection::open_with_flags(&file, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap()
        .query_row("SELECT body FROM record WHERE type='task'", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(title, r#"{"title":"one"}"#);
    #[cfg(unix)]
    assert_eq!(mode(&file), 0o600);

    // Nothing written since: the same backup, no new file.
    running.clock.0.fetch_add(SECOND_MS, Ordering::SeqCst);
    assert_eq!(backup().await, made);
    assert_eq!(pre_upload(), files);

    // Each new head makes one; the newest ten stay.
    for rev in 2..=12_u64 {
        let next = batch(
            &epoch,
            rev - 1,
            vec![live("task", "a", &json!({ "title": rev }))],
        );
        assert_eq!(running.pushed(&laptop.token, &next).await, rev);
        running.clock.0.fetch_add(SECOND_MS, Ordering::SeqCst);
        assert_eq!(backup().await.head, rev);
    }
    let kept = pre_upload();
    assert_eq!(kept.len(), PRE_UPLOAD_BACKUPS_KEPT, "{kept:?}");
    let heads: Vec<u64> = kept
        .iter()
        .map(|name| space_row(&folder.join(name)).0)
        .collect();
    assert_eq!(heads, (3..=12).collect::<Vec<u64>>());
    assert!(manual.is_file(), "a manual backup is never removed");
}

#[test]
fn daily_backups_come_once_a_day_and_the_newest_fourteen_are_kept() {
    let directory = Directory::new("daily");
    let data = directory.join("data");
    let epoch = seed(&data, 1);
    let backups = data.join("backups");
    // Files that are not daily backups are never removed; a partial daily
    // backup a stopped server left is.
    let (manual, _) = maintenance::backup_into_dir(&data, BackupKind::Manual, START_MS).unwrap();
    std::fs::write(backups.join("notes.txt"), "keep").unwrap();
    std::fs::write(backups.join("daily-latest.sqlite3"), "keep").unwrap();
    std::fs::write(
        backups.join("daily-20200101T000000Z.sqlite3.partial"),
        "stale",
    )
    .unwrap();

    // The server keeps writing while backups are made.
    let store = Store::open(&data).unwrap();
    let (code, _) = store.new_pairing_code(None, START_MS, &OsRandom).unwrap();
    let device = store.pair(&code, "phone", START_MS, &OsRandom).unwrap();

    let first = maintenance::daily_backup(&data, START_MS).unwrap();
    assert!(first.removed.is_empty());
    let (first_path, first_summary) = first.made.unwrap();
    assert_eq!(first_summary.head, 1);
    assert!(
        !backups
            .join("daily-20200101T000000Z.sqlite3.partial")
            .exists()
    );
    // Not again within a day.
    for later in [HOUR_MS, 23 * HOUR_MS, DAILY_BACKUP_INTERVAL_MS - SECOND_MS] {
        let again = maintenance::daily_backup(&data, START_MS + later).unwrap();
        assert_eq!(again.made, None, "{later}");
    }

    let mut made = vec![first_path];
    for day in 1..20_u64 {
        let now = START_MS + i64::try_from(day).unwrap() * DAILY_BACKUP_INTERVAL_MS;
        let edit = batch(
            &epoch,
            day,
            vec![live("task", &format!("d{day}"), &json!({"day": day}))],
        );
        assert_eq!(
            store.write_batch(&device.id, &edit, now).unwrap().rev,
            day + 1
        );
        let daily = maintenance::daily_backup(&data, now).unwrap();
        let (path, summary) = daily.made.unwrap();
        // Each backup holds the data of its day.
        assert_eq!(summary.head, day + 1);
        assert_eq!(space_row(&path).0, day + 1);
        let expected_removed = usize::from(made.len() + 1 > DAILY_BACKUPS_KEPT);
        assert_eq!(daily.removed.len(), expected_removed, "day {day}");
        if let Some(removed) = daily.removed.first() {
            assert_eq!(*removed, made[made.len() + 1 - DAILY_BACKUPS_KEPT - 1]);
        }
        made.push(path);
    }
    let kept: Vec<String> = made[made.len() - DAILY_BACKUPS_KEPT..]
        .iter()
        .map(|path| path.file_name().unwrap().to_str().unwrap().to_owned())
        .collect();
    let mut expected = kept.clone();
    expected.extend(
        [
            "daily-latest.sqlite3",
            manual.file_name().unwrap().to_str().unwrap(),
            "notes.txt",
        ]
        .map(str::to_owned),
    );
    expected.sort();
    assert_eq!(names(&backups), expected);

    // Every backup is one owner-only file in rollback-journal mode, and
    // restores.
    for name in &kept {
        let path = backups.join(name);
        let connection =
            Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let journal: String = connection
            .pragma_query_value(None, "journal_mode", |row| row.get(0))
            .unwrap();
        assert_eq!(journal, "delete", "{name}");
        assert!(!backups.join(format!("{name}-wal")).exists());
        #[cfg(unix)]
        assert_eq!(mode(&path), 0o600, "{name}");
    }
    #[cfg(unix)]
    assert_eq!(mode(&backups), 0o700);
    let oldest = backups.join(&kept[0]);
    let moved = directory.join("moved");
    let restored = maintenance::restore(&moved, &oldest, START_MS, &OsRandom).unwrap();
    assert_eq!(restored.summary.head, 7);
}

#[test]
fn backups_and_restores_hold_no_unfinished_uploads() {
    let directory = Directory::new("uploads");
    let data = directory.join("data");
    let epoch = seed(&data, 1);
    let secret = "STAGED-SECRET-41d7";
    let store = Store::open(&data).unwrap();
    let device = store.devices(None).unwrap().remove(0).id;
    let staged = batch(
        &epoch,
        1,
        vec![
            live("task", secret, &json!({"title": secret})),
            gone("task", "t0"),
        ],
    );
    store
        .write_part(&device, &staged.part(0, 2, 0..1), 1000, u64::MAX, START_MS)
        .unwrap();
    assert_eq!(store.uploads().unwrap().len(), 1);
    // A copy of the data file with the part, as backups were made before
    // they left the parts out: one file, in rollback-journal mode.
    let old = directory.join("old-backup.sqlite3");
    Connection::open(data.join("sync.sqlite3"))
        .unwrap()
        .execute("VACUUM INTO ?1", [old.to_str().unwrap()])
        .unwrap();
    let _: String = Connection::open(&old)
        .unwrap()
        .query_row("PRAGMA journal_mode = delete", [], |row| row.get(0))
        .unwrap();

    // Every backup the server makes leaves the parts out, free pages too;
    // the data file keeps them.
    let manual = directory.join("manual.sqlite3");
    maintenance::backup(&data, &manual).unwrap();
    let made = [
        manual,
        maintenance::backup_into_dir(&data, BackupKind::PreUpload, START_MS)
            .unwrap()
            .0,
        maintenance::daily_backup(&data, START_MS)
            .unwrap()
            .made
            .unwrap()
            .0,
    ];
    for path in &made {
        let connection =
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let held: i64 = connection
            .query_row(
                "SELECT (SELECT count(*) FROM upload) + (SELECT count(*) FROM upload_part)
                      + (SELECT count(*) FROM upload_record)",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(held, 0, "{}", path.display());
        let bytes = std::fs::read(path).unwrap();
        assert!(
            !bytes
                .windows(secret.len())
                .any(|window| window == secret.as_bytes()),
            "{}",
            path.display()
        );
    }
    assert_eq!(store.uploads().unwrap().len(), 1);

    // Restoring the older backup brings no part back.
    drop(store);
    maintenance::restore(&data, &old, START_MS + HOUR_MS, &OsRandom).unwrap();
    assert!(Store::open(&data).unwrap().uploads().unwrap().is_empty());
    assert!(maintenance::check(&data).unwrap().is_consistent());
}

#[test]
fn backups_go_only_where_nothing_is() {
    let directory = Directory::new("exists");
    let data = directory.join("data");
    seed(&data, 1);
    let taken = directory.join("taken.sqlite3");
    std::fs::write(&taken, "mine").unwrap();
    assert!(matches!(
        maintenance::backup(&data, &taken),
        Err(MaintenanceError::Exists(_))
    ));
    assert_eq!(std::fs::read_to_string(&taken).unwrap(), "mine");
    assert!(!directory.join("taken.sqlite3.partial").exists());
    // Two backups in one second get two names.
    let (one, _) = maintenance::backup_into_dir(&data, BackupKind::Manual, START_MS).unwrap();
    let (two, _) = maintenance::backup_into_dir(&data, BackupKind::Manual, START_MS).unwrap();
    assert_ne!(one, two);
    assert!(
        two.to_str().unwrap().ends_with("-2.sqlite3"),
        "{}",
        two.display()
    );
    // No data file, no backup.
    assert!(matches!(
        maintenance::backup(&directory.join("none"), &directory.join("x.sqlite3")),
        Err(MaintenanceError::Store(_))
    ));
}

#[test]
fn the_check_finds_what_changed_behind_the_servers_back() {
    let directory = Directory::new("check");
    let data = directory.join("data");
    seed(&data, 3);
    let report = maintenance::check(&data).unwrap();
    assert!(report.is_consistent(), "{:?}", report.problems);
    let summary = report.summary.unwrap();
    assert_eq!(
        (
            summary.head,
            summary.records,
            summary.tombstones,
            summary.devices,
            summary.revoked
        ),
        (3, 3, 1, 1, 0)
    );

    let first_live = "(SELECT min(id) FROM record WHERE body IS NOT NULL)";
    for (case, sql, expected) in [
        (
            "body",
            format!(r#"UPDATE record SET body = '{{"title":"forged"}}' WHERE id = {first_live}"#),
            "stored hash does not match its content",
        ),
        (
            "canonical",
            format!(r#"UPDATE record SET body = '{{ "title": 2 }}' WHERE id = {first_live}"#),
            "not canonical",
        ),
        (
            "key",
            format!(r#"UPDATE record SET key = '[ "t2" ]' WHERE id = {first_live}"#),
            "key is not a canonical record key",
        ),
        (
            "digest",
            "UPDATE space SET digest = zeroblob(32)".to_owned(),
            "is not the digest of its records",
        ),
        (
            "count",
            "UPDATE space SET records = records + 1".to_owned(),
            "the space counts 4 records, but the file holds 3",
        ),
        (
            "head",
            "UPDATE space SET head = head + 1".to_owned(),
            "the head is 4, but the last batch is rev 3",
        ),
        (
            "rev",
            "PRAGMA foreign_keys = OFF; UPDATE record SET rev = 3 WHERE rev = 1; \
             UPDATE space SET head = 2; DELETE FROM batch WHERE rev = 3"
                .to_owned(),
            "is not between 1 and the head 2",
        ),
        (
            "batches",
            "PRAGMA foreign_keys = OFF; DELETE FROM batch WHERE rev = 2".to_owned(),
            "refer to rows that do not exist",
        ),
        (
            // Batch 3 overwrote the only record batch 1 wrote, so no record
            // refers to batch 1.
            "gap",
            "DELETE FROM batch WHERE rev = 1".to_owned(),
            "2 batch(es) for revs 1 to 3: some are missing",
        ),
        (
            "schema",
            "UPDATE space SET sync_schema = 0".to_owned(),
            "a batch has sync schema 1, above the space's 0",
        ),
        (
            "epoch",
            "UPDATE space SET epoch = 'yesterday'".to_owned(),
            "the epoch is not a UUID",
        ),
    ] {
        // Each case on its own copy, made as a backup and used as a data
        // directory.
        let copy = directory.join(case);
        std::fs::create_dir_all(&copy).unwrap();
        maintenance::backup(&data, &copy.join("sync.sqlite3")).unwrap();
        Connection::open(copy.join("sync.sqlite3"))
            .unwrap()
            .execute_batch(&sql)
            .unwrap();
        let report = maintenance::check(&copy).unwrap();
        assert!(!report.is_consistent(), "{case}");
        assert!(
            report
                .problems
                .iter()
                .any(|problem| problem.contains(expected)),
            "{case}: {:?}",
            report.problems
        );
        // A damaged file is not backed up: the copy would pass for a good one.
        let refused = copy.join("again.sqlite3");
        assert!(
            matches!(
                maintenance::backup(&copy, &refused),
                Err(MaintenanceError::Inconsistent(_))
            ),
            "{case}"
        );
        assert!(!refused.exists() && !copy.join("again.sqlite3.partial").exists());
    }
}
