use super::*;

pub(super) fn database(path: &Path, document_count: u64, resource: Option<(&str, &[u8])>) {
    let connection = rusqlite::Connection::open(path).unwrap();
    connection.execute_batch("CREATE TABLE documents(id INTEGER PRIMARY KEY); CREATE TABLE resources(local_path TEXT,bytes INTEGER,sha256 TEXT,status TEXT); PRAGMA user_version=6;").unwrap();
    for id in 1..=document_count {
        connection
            .execute("INSERT INTO documents(id) VALUES(?1)", [id as i64])
            .unwrap();
    }
    if let Some((name, bytes)) = resource {
        connection
            .execute(
                "INSERT INTO resources VALUES(?1,?2,?3,'downloaded')",
                rusqlite::params![
                    name,
                    bytes.len() as i64,
                    format!("{:x}", Sha256::digest(bytes))
                ],
            )
            .unwrap();
    }
}
pub(super) fn journal_preview(resources: u64) -> BackupPreview {
    BackupPreview {
        format_version: 1,
        created_at: "test".into(),
        database_schema: 6,
        documents: 0,
        resources,
        resource_bytes: 0,
        includes_model_weights: false,
    }
}
#[test]
fn cancellation_and_restore_commit_are_mutually_exclusive() {
    let cancelled = BackupCancellation(AtomicU8::new(CANCELLABLE));
    assert!(cancelled.request());
    assert!(cancelled.check().is_err());
    assert!(cancelled.begin_commit().is_err());
    let committing = BackupCancellation(AtomicU8::new(CANCELLABLE));
    committing.begin_commit().unwrap();
    assert!(!committing.request());
    assert!(committing.check().is_ok());
}
#[test]
fn backup_publish_never_replaces_a_concurrently_created_destination() {
    let directory = tempfile::tempdir().unwrap();
    let temporary = directory.path().join("complete.tmp");
    let destination = directory.path().join("user-file.rhythm-backup");
    fs::write(&temporary, b"completed backup").unwrap();
    fs::write(&destination, b"preexisting user data").unwrap();
    assert!(publish_without_replace(&temporary, &destination).is_err());
    assert_eq!(fs::read(&destination).unwrap(), b"preexisting user data");
    assert_eq!(fs::read(&temporary).unwrap(), b"completed backup");
}
#[test]
fn journal_directory_sync_failure_keeps_recovery_journal_and_stage() {
    let root = tempfile::tempdir().unwrap();
    let stage = root.path().join(STAGING);
    fs::create_dir(&stage).unwrap();
    fs::write(stage.join("marker"), b"verified staging").unwrap();
    let result = write_journal_with_sync(
        root.path(),
        &format!("{PREVIOUS_PREFIX}test"),
        false,
        &journal_preview(0),
        |_| Err("simulated directory sync failure".into()),
    );
    assert!(result.is_err());
    assert!(root.path().join(JOURNAL).is_file());
    assert_eq!(fs::read(stage.join("marker")).unwrap(), b"verified staging");
    assert!(!root.path().join(".rhythm-restore-journal.tmp").exists());
}

#[test]
fn cancellation_before_create_or_restore_commit_leaves_no_published_files() {
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("snapshot.db");
    let resources = directory.path().join("resources");
    fs::create_dir(&resources).unwrap();
    database(&db, 0, None);
    let archive = directory.path().join("cancelled.rhythm-backup");
    let cancelled = BackupCancellation(AtomicU8::new(CANCEL_REQUESTED));
    assert!(
        create_cancellable(&archive, &db, &resources, "test".into(), 6, 0, &cancelled).is_err()
    );
    assert!(!archive.exists());

    let valid_archive = directory.path().join("valid.rhythm-backup");
    create(&valid_archive, &db, &resources, "test".into(), 6, 0).unwrap();
    let staging = directory.path().join("cancelled-stage");
    assert!(extract_verified_cancellable(&valid_archive, &staging, &cancelled).is_err());
    assert!(!staging.exists());
    assert!(!directory.path().join(JOURNAL).exists());
}
#[test]
fn archive_round_trip_verifies_manifest_and_hashes() {
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("snapshot.db");
    let resources = directory.path().join("resources");
    fs::create_dir(&resources).unwrap();
    database(&db, 1, Some(("resources/image.png", b"resource bytes")));
    fs::write(resources.join("image.png"), b"resource bytes").unwrap();
    let archive = directory.path().join("one.rhythm-backup");
    create(
        &archive,
        &db,
        &resources,
        "2026-10-31T00:00:00Z".into(),
        6,
        1,
    )
    .unwrap();
    let preview = inspect(&archive).unwrap();
    assert_eq!(preview.format_version, FORMAT_VERSION);
    assert_eq!(preview.database_schema, 6);
    assert_eq!(preview.documents, 1);
    assert_eq!(preview.resources, 1);
    assert_eq!(preview.resource_bytes, b"resource bytes".len() as u64);
    assert!(!preview.includes_model_weights);
    let output = directory.path().join("restored");
    extract_verified(&archive, &output).unwrap();
    validate_staged_database(&output, 6, 1, 1).unwrap();
    assert_eq!(
        fs::read(output.join("resources/image.png")).unwrap(),
        b"resource bytes"
    );
}

#[test]
fn rejects_corrupt_or_incomplete_archive_and_unsafe_manifest_paths() {
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("snapshot.db");
    let resources = directory.path().join("resources");
    fs::create_dir(&resources).unwrap();
    database(&db, 0, None);
    let archive = directory.path().join("backup.zip");
    create(&archive, &db, &resources, "now".into(), 6, 0).unwrap();
    let mut bytes = fs::read(&archive).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    fs::write(&archive, bytes).unwrap();
    assert!(inspect(&archive).is_err());
    assert!(!valid_path("../models/weight.gguf"));
    assert!(!valid_path("resources/../../outside"));
    assert!(valid_path("resources/a/b.png"));
}
#[test]
fn portable_path_check_rejects_windows_aliases_and_reserved_names() {
    for name in [
        "resources/../outside",
        "resources/.. /outside",
        "resources/item./x",
        "resources/item /x",
        "resources/CON",
        "resources/nul.txt",
        "resources/COM1.bin",
        "resources/LPT9",
        "resources/CON .txt",
        "resources/COM¹",
        "resources/COM².txt",
        "resources/COM³.bin",
        "resources/LPT¹",
        "resources/LPT².txt",
        "resources/com¹.log",
        "resources/LPT³.bin",
    ] {
        assert!(!valid_path(name), "accepted unsafe archive name: {name}");
    }
}
#[test]
fn restore_space_check_rejects_insufficient_or_overflowing_capacity() {
    const RESERVE: u64 = 1024 * 1024 * 1024;
    assert!(require_restore_space(RESERVE + 10, 10).is_ok());
    assert!(require_restore_space(RESERVE + 9, 10).is_err());
    assert!(require_restore_space(u64::MAX, u64::MAX).is_err());
}
#[test]
#[cfg(any(unix, windows))]
fn empty_profile_archive_previews_and_restores_without_resource_directory() {
    let workspace = tempfile::tempdir().unwrap();
    let data = workspace.path().join("source");
    fs::create_dir(&data).unwrap();
    fs::create_dir(data.join("resources")).unwrap();
    let database_path = data.join("rhythm.sqlite3");
    database(&database_path, 0, None);
    let archive = workspace.path().join("empty.rhythm-backup");
    create(
        &archive,
        &database_path,
        &data.join("resources"),
        "test".into(),
        6,
        0,
    )
    .unwrap();
    let archive_file = File::open(&archive).unwrap();
    assert_eq!(ZipArchive::new(archive_file).unwrap().len(), 2);
    let preview = inspect(&archive).unwrap();
    assert_eq!(preview.resources, 0);
    assert_eq!(preview.resource_bytes, 0);

    let target = tempfile::tempdir().unwrap();
    database(&target.path().join("rhythm.sqlite3"), 0, None);
    let stage = target.path().join(STAGING);
    let extracted = extract_verified(&archive, &stage).unwrap();
    assert_eq!(extracted.resources, 0);
    fs::create_dir(stage.join("resources")).unwrap();
    validate_staged_database(&stage, 6, 0, 0).unwrap();
    let previous = format!("{PREVIOUS_PREFIX}fresh");
    write_journal(target.path(), &previous, false, &preview).unwrap();
    recover_pending_restore(target.path()).unwrap();
    validate_staged_database(target.path(), 6, 0, 0).unwrap();
    assert!(target.path().join("resources").is_dir());
    assert_eq!(
        fs::read_dir(target.path().join("resources"))
            .unwrap()
            .count(),
        0
    );
    assert!(target
        .path()
        .join(format!("{previous}/rhythm.sqlite3"))
        .is_file());
}

#[cfg(any(unix, windows))]
#[test]
fn complete_restore_preserves_previous_data_models_and_reconciles_missing_weights() {
    let workspace = tempfile::tempdir().unwrap();
    let source_db = workspace.path().join("snapshot.db");
    let source_resources = workspace.path().join("resources");
    fs::create_dir(&source_resources).unwrap();
    database(&source_db, 1, Some(("resources/new.bin", b"new resource")));
    let source_connection = rusqlite::Connection::open(&source_db).unwrap();
    source_connection.execute_batch("CREATE TABLE ai_models(id TEXT,path TEXT,ownership TEXT,status TEXT,error TEXT,sha256 TEXT,bytes INTEGER); CREATE TABLE ai_preferences(active_model_id TEXT);").unwrap();
    let present_bytes = b"leave existing weights untouched";
    let absent_bytes = b"missing managed weights";
    source_connection.execute("INSERT INTO ai_models VALUES('managed','models/managed.gguf','managed','installed',NULL,?1,?2)", rusqlite::params![format!("{:x}", Sha256::digest(present_bytes)), present_bytes.len() as i64]).unwrap();
    source_connection.execute("INSERT INTO ai_models VALUES('missing','models/missing.gguf','managed','installed',NULL,?1,?2)", rusqlite::params![format!("{:x}", Sha256::digest(absent_bytes)), absent_bytes.len() as i64]).unwrap();
    source_connection.execute("INSERT INTO ai_models VALUES('external','/outside/model.gguf','external','installed',NULL,?1,?2)", rusqlite::params![format!("{:x}", Sha256::digest(absent_bytes)), absent_bytes.len() as i64]).unwrap();
    source_connection.execute_batch("CREATE TABLE ai_projectors(model_id TEXT PRIMARY KEY,path TEXT,sha256 TEXT,expected_sha256 TEXT,expected_bytes INTEGER,bytes INTEGER,status TEXT,downloaded_bytes INTEGER,resume_etag TEXT,error TEXT);").unwrap();
    let present_projector = b"leave existing projector untouched";
    source_connection.execute("INSERT INTO ai_projectors VALUES('managed','models/present-projector.gguf',?1,?1,?2,?2,'installed',?2,NULL,NULL)", rusqlite::params![format!("{:x}", Sha256::digest(present_projector)), present_projector.len() as i64]).unwrap();
    source_connection.execute("INSERT INTO ai_projectors VALUES('missing','models/missing-projector.gguf',?1,?1,?2,?2,'installed',?2,NULL,NULL)", rusqlite::params![format!("{:x}", Sha256::digest(absent_bytes)), absent_bytes.len() as i64]).unwrap();
    source_connection.execute("INSERT INTO ai_projectors VALUES('external','models/external-projector.gguf',?1,?1,?2,?2,'installed',?2,NULL,NULL)", rusqlite::params![format!("{:x}", Sha256::digest(absent_bytes)), absent_bytes.len() as i64]).unwrap();
    source_connection
        .execute("INSERT INTO ai_preferences VALUES('managed')", [])
        .unwrap();
    drop(source_connection);
    fs::write(source_resources.join("new.bin"), b"new resource").unwrap();
    let archive = workspace.path().join("backup.rhythm-backup");
    create(&archive, &source_db, &source_resources, "test".into(), 6, 1).unwrap();

    let root = tempfile::tempdir().unwrap();
    let prior_db = root.path().join("rhythm.sqlite3");
    database(&prior_db, 0, None);
    fs::create_dir(root.path().join("resources")).unwrap();
    fs::write(root.path().join("resources/old.bin"), b"old resource").unwrap();
    fs::create_dir(root.path().join("models")).unwrap();
    fs::write(
        root.path().join("models/managed.gguf"),
        b"leave existing weights untouched",
    )
    .unwrap();
    fs::write(
        root.path().join("models/unlisted.gguf"),
        b"preserve orphaned weights",
    )
    .unwrap();
    fs::write(
        root.path().join("models/present-projector.gguf"),
        b"leave existing projector untouched",
    )
    .unwrap();
    let previous_name = format!("{PREVIOUS_PREFIX}complete");
    let stage = root.path().join(STAGING);
    let preview = extract_verified(&archive, &stage).unwrap();
    let cancellation = BackupCancellation(AtomicU8::new(CANCELLABLE));
    reconcile_model_inventory(&stage, &root.path().join("models"), &cancellation).unwrap();
    validate_staged_database(
        &stage,
        preview.database_schema,
        preview.documents,
        preview.resources,
    )
    .unwrap();
    write_journal(root.path(), &previous_name, true, &preview).unwrap();

    recover_pending_restore(root.path()).unwrap();
    validate_staged_database(root.path(), 6, 1, 1).unwrap();
    let restored = rusqlite::Connection::open(root.path().join("rhythm.sqlite3")).unwrap();
    assert_eq!(
        restored
            .query_row(
                "SELECT status FROM ai_models WHERE id='managed'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "installed"
    );
    assert_eq!(
        restored
            .query_row(
                "SELECT status FROM ai_models WHERE id='missing'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "missing"
    );
    assert_eq!(
        restored
            .query_row("SELECT active_model_id FROM ai_preferences", [], |row| {
                row.get::<_, Option<String>>(0)
            })
            .unwrap(),
        Some("managed".into())
    );
    for (model, expected) in [
        ("managed", "installed"),
        ("missing", "missing"),
        ("external", "missing"),
    ] {
        assert_eq!(
            restored
                .query_row(
                    "SELECT status FROM ai_projectors WHERE model_id=?1",
                    [model],
                    |row| row.get::<_, String>(0)
                )
                .unwrap(),
            expected,
            "projector state for {model}"
        );
    }
    assert_eq!(
        restored
            .query_row(
                "SELECT status FROM ai_models WHERE id='external'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "installed"
    );
    assert_eq!(
        fs::read(root.path().join("resources/new.bin")).unwrap(),
        b"new resource"
    );
    assert_eq!(
        fs::read(
            root.path()
                .join(format!("{previous_name}/resources/old.bin"))
        )
        .unwrap(),
        b"old resource"
    );
    let previous_db =
        rusqlite::Connection::open(root.path().join(format!("{previous_name}/rhythm.sqlite3")))
            .unwrap();
    assert_eq!(
        previous_db
            .query_row("SELECT COUNT(*) FROM documents", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        fs::read(root.path().join("models/managed.gguf")).unwrap(),
        b"leave existing weights untouched"
    );
    assert_eq!(
        fs::read(root.path().join("models/unlisted.gguf")).unwrap(),
        b"preserve orphaned weights"
    );
}

#[cfg(unix)]
#[test]
fn backup_refuses_resource_symlinks() {
    use std::os::unix::fs::symlink;
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("snapshot.db");
    let resources = directory.path().join("resources");
    fs::create_dir(&resources).unwrap();
    fs::write(&db, b"db").unwrap();
    symlink(&db, resources.join("linked")).unwrap();
    assert!(create(
        &directory.path().join("backup.zip"),
        &db,
        &resources,
        "now".into(),
        6,
        0
    )
    .is_err());
}

#[cfg(any(unix, windows))]
#[test]
fn restore_recovery_finishes_after_each_old_data_rename() {
    let root = tempfile::tempdir().unwrap();
    let stage = root.path().join(STAGING);
    let previous_name = format!("{PREVIOUS_PREFIX}test");
    let previous = root.path().join(&previous_name);
    fs::create_dir_all(&previous).unwrap();
    fs::create_dir(&stage).unwrap();
    fs::create_dir(root.path().join("resources")).unwrap();
    fs::write(previous.join("rhythm.sqlite3"), b"previous db").unwrap();
    fs::write(root.path().join("resources/old.bin"), b"previous resource").unwrap();
    fs::create_dir(stage.join("resources")).unwrap();
    database(
        &stage.join("rhythm.sqlite3"),
        0,
        Some(("resources/new.bin", b"restored resource")),
    );
    fs::write(stage.join("resources/new.bin"), b"restored resource").unwrap();
    write_journal(root.path(), &previous_name, true, &journal_preview(1)).unwrap();

    recover_pending_restore(root.path()).unwrap();
    let restored = rusqlite::Connection::open(root.path().join("rhythm.sqlite3")).unwrap();
    assert_eq!(
        restored
            .query_row("SELECT COUNT(*) FROM documents", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        fs::read(root.path().join("resources/new.bin")).unwrap(),
        b"restored resource"
    );
    assert_eq!(
        fs::read(previous.join("rhythm.sqlite3")).unwrap(),
        b"previous db"
    );
    assert_eq!(
        fs::read(previous.join("resources/old.bin")).unwrap(),
        b"previous resource"
    );
    assert!(!root.path().join(JOURNAL).exists());
}

#[cfg(unix)]
#[test]
fn restore_recovery_is_idempotent_after_install_before_journal_cleanup() {
    let root = tempfile::tempdir().unwrap();
    let stage = root.path().join(STAGING);
    let previous_name = format!("{PREVIOUS_PREFIX}test");
    let previous = root.path().join(&previous_name);
    fs::create_dir_all(previous.join("resources")).unwrap();
    fs::create_dir(&stage).unwrap();
    fs::write(previous.join("rhythm.sqlite3"), b"old").unwrap();
    fs::create_dir(root.path().join("resources")).unwrap();
    database(
        &root.path().join("rhythm.sqlite3"),
        0,
        Some(("resources/new.bin", b"new")),
    );
    fs::write(root.path().join("resources/new.bin"), b"new").unwrap();
    write_journal(root.path(), &previous_name, true, &journal_preview(1)).unwrap();

    recover_pending_restore(root.path()).unwrap();
    recover_pending_restore(root.path()).unwrap();
    let restored = rusqlite::Connection::open(root.path().join("rhythm.sqlite3")).unwrap();
    assert_eq!(
        restored
            .query_row("SELECT COUNT(*) FROM resources", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(fs::read(previous.join("rhythm.sqlite3")).unwrap(), b"old");
}
#[cfg(windows)]
#[test]
fn windows_restore_with_missing_prepared_database_is_refused_without_changing_live_data() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("rhythm.sqlite3"), b"existing database").unwrap();
    fs::create_dir(root.path().join(STAGING)).unwrap();
    write_journal(
        root.path(),
        &format!("{PREVIOUS_PREFIX}windows-test"),
        false,
        &journal_preview(0),
    )
    .unwrap();

    assert!(recover_pending_restore(root.path()).is_err());
    assert_eq!(
        fs::read(root.path().join("rhythm.sqlite3")).unwrap(),
        b"existing database"
    );
    assert!(root.path().join(JOURNAL).exists());
    assert!(root.path().join(STAGING).is_dir());
}

#[cfg(windows)]
#[test]
fn windows_unjournaled_restore_artifacts_are_preserved() {
    let root = tempfile::tempdir().unwrap();
    fs::write(root.path().join("rhythm.sqlite3"), b"original").unwrap();
    fs::create_dir(root.path().join(STAGING)).unwrap();
    fs::write(root.path().join(STAGING).join("unverified"), b"keep").unwrap();
    assert!(recover_pending_restore(root.path()).is_err());
    assert_eq!(
        fs::read(root.path().join("rhythm.sqlite3")).unwrap(),
        b"original"
    );
    assert_eq!(
        fs::read(root.path().join(STAGING).join("unverified")).unwrap(),
        b"keep"
    );
}

#[test]
fn restored_activation_tokens_are_cleared_in_staging_only() {
    let root = tempfile::tempdir().unwrap();
    let stage = root.path().join("stage");
    fs::create_dir(&stage).unwrap();
    let db = stage.join("rhythm.sqlite3");
    database(&db, 0, None);
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection.execute_batch("CREATE TABLE notification_activation_tokens(token TEXT); INSERT INTO notification_activation_tokens VALUES('old');").unwrap();
    drop(connection);
    clear_restored_activation_tokens(&stage).unwrap();
    let connection = rusqlite::Connection::open(&db).unwrap();
    let count: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM notification_activation_tokens",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 0);
}

#[test]
fn restored_seat_tokens_are_cleared_without_resetting_latches_or_rate_accounting() {
    let root = tempfile::tempdir().unwrap();
    let stage = root.path().join("stage");
    fs::create_dir(&stage).unwrap();
    let live = root.path().join("rhythm.sqlite3");
    let store = crate::storage::Store::open(&live).unwrap();
    let connection = rusqlite::Connection::open(&live).unwrap();
    connection.execute_batch(
        "UPDATE studium_alert_rules SET armed=0 WHERE room_id='5';
         INSERT INTO studium_alert_attempts(attempted_at) VALUES(strftime('%Y-%m-%dT%H:%M:%fZ','now'));
         INSERT INTO studium_alert_tokens(token_hash,room_id,rule_version,expires_at,created_at)
         VALUES(printf('%064d',1),'5',1,strftime('%Y-%m-%dT%H:%M:%fZ','now','+30 minutes'),strftime('%Y-%m-%dT%H:%M:%fZ','now'));",
    ).unwrap();
    drop(connection);
    store.backup_to(&stage.join("rhythm.sqlite3")).unwrap();
    drop(store);
    clear_restored_activation_tokens(&stage).unwrap();
    for (path, expected_tokens) in [(live, 1), (stage.join("rhythm.sqlite3"), 0)] {
        let connection = rusqlite::Connection::open(path).unwrap();
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM studium_alert_tokens", [], |row| row
                    .get::<_, i64>(
                    0
                ))
                .unwrap(),
            expected_tokens
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT armed FROM studium_alert_rules WHERE room_id='5'",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap(),
            0
        );
        assert_eq!(
            connection
                .query_row("SELECT COUNT(*) FROM studium_alert_attempts", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            1
        );
    }
}

#[test]
fn restored_block_reminder_tokens_are_cleared_without_resetting_latches() {
    let root = tempfile::tempdir().unwrap();
    let stage = root.path().join("stage");
    fs::create_dir(&stage).unwrap();
    let live = root.path().join("rhythm.sqlite3");
    let store = crate::storage::Store::open(&live).unwrap();
    let connection = rusqlite::Connection::open(&live).unwrap();
    connection.execute_batch(
        "INSERT INTO planner_block_reminders(block_id,start_at,sent_at)
         VALUES('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55',1794787200000,strftime('%Y-%m-%dT%H:%M:%fZ','now'));
         INSERT INTO planner_block_reminder_tokens(token_hash,block_id,expires_at,created_at)
         VALUES(printf('%064d',1),'0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55',
                strftime('%Y-%m-%dT%H:%M:%fZ','now','+30 minutes'),strftime('%Y-%m-%dT%H:%M:%fZ','now'));",
    ).unwrap();
    drop(connection);
    store.backup_to(&stage.join("rhythm.sqlite3")).unwrap();
    drop(store);
    clear_restored_activation_tokens(&stage).unwrap();
    for (path, expected_tokens) in [(live, 1), (stage.join("rhythm.sqlite3"), 0)] {
        let connection = rusqlite::Connection::open(path).unwrap();
        let count = |table: &str| {
            connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get::<_, i64>(0)
                })
                .unwrap()
        };
        assert_eq!(count("planner_block_reminder_tokens"), expected_tokens);
        assert_eq!(count("planner_block_reminders"), 1);
    }
}

#[test]
fn restored_replan_alert_tokens_are_cleared_without_resetting_latches() {
    let root = tempfile::tempdir().unwrap();
    let stage = root.path().join("stage");
    fs::create_dir(&stage).unwrap();
    let live = root.path().join("rhythm.sqlite3");
    let store = crate::storage::Store::open(&live).unwrap();
    let connection = rusqlite::Connection::open(&live).unwrap();
    connection.execute_batch(
        "INSERT INTO planner_replan_alerts(proposal_id,expires_at,sent_at)
         VALUES('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55',1794787200000,strftime('%Y-%m-%dT%H:%M:%fZ','now'));
         INSERT INTO planner_replan_alert_tokens(token_hash,proposal_id,expires_at,created_at)
         VALUES(printf('%064d',1),'0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55',
                strftime('%Y-%m-%dT%H:%M:%fZ','now','+30 minutes'),strftime('%Y-%m-%dT%H:%M:%fZ','now'));",
    ).unwrap();
    drop(connection);
    store.backup_to(&stage.join("rhythm.sqlite3")).unwrap();
    drop(store);
    clear_restored_activation_tokens(&stage).unwrap();
    for (path, expected_tokens) in [(live, 1), (stage.join("rhythm.sqlite3"), 0)] {
        let connection = rusqlite::Connection::open(path).unwrap();
        let count = |table: &str| {
            connection
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                    row.get::<_, i64>(0)
                })
                .unwrap()
        };
        assert_eq!(count("planner_replan_alert_tokens"), expected_tokens);
        assert_eq!(count("planner_replan_alerts"), 1);
    }
}

#[test]
fn restored_overload_alert_tokens_are_cleared_without_resetting_latches_or_the_day() {
    let root = tempfile::tempdir().unwrap();
    let stage = root.path().join("stage");
    fs::create_dir(&stage).unwrap();
    let live = root.path().join("rhythm.sqlite3");
    let store = crate::storage::Store::open(&live).unwrap();
    let connection = rusqlite::Connection::open(&live).unwrap();
    connection.execute_batch(
        "INSERT INTO planner_overload_alerts(week_start,level,sent_at)
         VALUES('2026-11-16','overloaded',strftime('%Y-%m-%dT%H:%M:%fZ','now'));
         UPDATE planner_overload_check SET checked_on='2026-11-13';
         INSERT INTO planner_overload_alert_tokens(token_hash,week_start,expires_at,created_at)
         VALUES(printf('%064d',1),'2026-11-16',
                strftime('%Y-%m-%dT%H:%M:%fZ','now','+30 minutes'),strftime('%Y-%m-%dT%H:%M:%fZ','now'));",
    ).unwrap();
    drop(connection);
    store.backup_to(&stage.join("rhythm.sqlite3")).unwrap();
    drop(store);
    clear_restored_activation_tokens(&stage).unwrap();
    for (path, expected_tokens) in [(live, 1), (stage.join("rhythm.sqlite3"), 0)] {
        let connection = rusqlite::Connection::open(path).unwrap();
        let count = |sql: &str| {
            connection
                .query_row(sql, [], |row| row.get::<_, i64>(0))
                .unwrap()
        };
        assert_eq!(
            count("SELECT COUNT(*) FROM planner_overload_alert_tokens"),
            expected_tokens
        );
        assert_eq!(count("SELECT COUNT(*) FROM planner_overload_alerts"), 1);
        assert_eq!(
            count("SELECT COUNT(*) FROM planner_overload_check WHERE checked_on='2026-11-13'"),
            1
        );
    }
}

#[cfg(windows)]
#[test]
fn windows_restore_refuses_prepared_database_tampering() {
    let root = tempfile::tempdir().unwrap();
    database(&root.path().join("rhythm.sqlite3"), 0, None);
    let before = fs::read(root.path().join("rhythm.sqlite3")).unwrap();
    let stage = root.path().join(STAGING);
    fs::create_dir(&stage).unwrap();
    database(&stage.join("rhythm.sqlite3"), 1, None);
    let mut preview = journal_preview(0);
    preview.documents = 1;
    write_journal(
        root.path(),
        &format!("{PREVIOUS_PREFIX}tamper"),
        false,
        &preview,
    )
    .unwrap();
    fs::write(stage.join("rhythm.sqlite3"), b"tampered").unwrap();
    assert!(recover_pending_restore(root.path()).is_err());
    assert_eq!(
        fs::read(root.path().join("rhythm.sqlite3")).unwrap(),
        before
    );
    assert!(root.path().join(JOURNAL).exists());
    assert!(stage.join("rhythm.sqlite3").exists());
}

#[cfg(windows)]
#[test]
fn windows_restore_fault_child() {
    let Some(root) = std::env::var_os("RHYTHM_RESTORE_TEST_ROOT") else {
        return;
    };
    recover_pending_restore(Path::new(&root)).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_restore_recovers_after_process_abort_at_each_transition() {
    for point in [
        "old-db",
        "new-db",
        "old-resources",
        "new-resources",
        "verified",
        "marked",
        "stage-removed",
    ] {
        let root = tempfile::tempdir().unwrap();
        database(&root.path().join("rhythm.sqlite3"), 0, None);
        fs::create_dir(root.path().join("resources")).unwrap();
        fs::write(root.path().join("resources/old.bin"), b"previous").unwrap();
        let stage = root.path().join(STAGING);
        fs::create_dir(&stage).unwrap();
        fs::create_dir(stage.join("resources")).unwrap();
        database(
            &stage.join("rhythm.sqlite3"),
            1,
            Some(("resources/new.bin", b"restored")),
        );
        fs::write(stage.join("resources/new.bin"), b"restored").unwrap();
        let mut preview = journal_preview(1);
        preview.documents = 1;
        let previous = format!("{PREVIOUS_PREFIX}fault-{point}");
        write_journal(root.path(), &previous, true, &preview).unwrap();
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--exact")
            .arg("backup::tests::windows_restore_fault_child")
            .env("RHYTHM_RESTORE_TEST_ROOT", root.path())
            .env("RHYTHM_RESTORE_TEST_FAULT", point)
            .status()
            .unwrap();
        assert!(
            !status.success(),
            "fault point {point} did not abort the subprocess"
        );
        let outcome = recover_pending_restore(root.path()).unwrap().unwrap();
        assert_eq!((outcome.documents, outcome.resources), (1, 1), "{point}");
        assert_eq!(
            fs::read(root.path().join("resources/new.bin")).unwrap(),
            b"restored"
        );
        assert_eq!(
            fs::read(root.path().join(&previous).join("resources/old.bin")).unwrap(),
            b"previous"
        );
        validate_staged_database(root.path(), 6, 1, 1).unwrap();
        assert_eq!(recover_pending_restore(root.path()).unwrap(), None);
    }
}

/// Archives `database` alone, as a build without this one's snapshot check
/// would have written it (`create` refuses what these tests feed it).
fn unchecked_archive(path: &Path, database: &Path, schema: i64) {
    let bytes = fs::read(database).unwrap();
    let manifest = Manifest {
        format_version: FORMAT_VERSION,
        created_at: "test".into(),
        database_schema: schema,
        documents: 0,
        resources: 0,
        resource_bytes: 0,
        entries: vec![Entry {
            path: "rhythm.sqlite3".into(),
            bytes: bytes.len() as u64,
            sha256: format!("{:x}", Sha256::digest(&bytes)),
        }],
    };
    let mut zip = ZipWriter::new(File::create(path).unwrap());
    zip.start_file("rhythm.sqlite3", SimpleFileOptions::default())
        .unwrap();
    zip.write_all(&bytes).unwrap();
    zip.start_file(MANIFEST, SimpleFileOptions::default())
        .unwrap();
    serde_json::to_writer(&mut zip, &manifest).unwrap();
    zip.finish().unwrap();
}

/// A snapshot of a new current profile (no notices), then changed by `sql`
/// as another build would have left its planner tables.
fn current_snapshot(directory: &Path, sql: &str) -> PathBuf {
    let store = crate::storage::Store::open(&directory.join("live.sqlite3")).unwrap();
    let snapshot = directory.join("snapshot.sqlite3");
    store.backup_to(&snapshot).unwrap();
    drop(store);
    rusqlite::Connection::open(&snapshot)
        .unwrap()
        .execute_batch(sql)
        .unwrap();
    snapshot
}

fn planner_schema(path: &Path) -> i64 {
    ohmydate_store::verify_schema(&rusqlite::Connection::open(path).unwrap()).unwrap()
}

#[cfg(any(unix, windows))]
#[test]
fn a_backup_from_before_the_planner_restores_and_its_todos_become_tasks_on_open() {
    use crate::storage::{planner::PlannerPorts, Store, MIGRATIONS, SCHEMA_VERSION};
    use ohmydate_app::tasks;
    let open = |path: &Path| Store::open_with_ports(path, PlannerPorts::pinned("Asia/Seoul").0);
    let workspace = tempfile::tempdir().unwrap();
    // What Rhythm 2.x backs up: schema 42, none of the planner's tables, a
    // notice and two calendar todos, one linked to it.
    let snapshot = workspace.path().join("rhythm-2.sqlite3");
    let connection = rusqlite::Connection::open(&snapshot).unwrap();
    for migration in &MIGRATIONS[..42] {
        connection.execute_batch(migration).unwrap();
    }
    connection
        .execute_batch(
            "INSERT OR IGNORE INTO sources(id,name,organization,description,url,family,supported,subscribed)
               VALUES('sogang-academic','학사','서강대학교','','https://www.sogang.ac.kr/','sogang',1,1);
             INSERT INTO documents(id,source_id,external_id,canonical_url,title,published_at,body_html,body_text,content_hash,historical)
               VALUES(1,'sogang-academic','100','https://www.sogang.ac.kr/100','장학 공지','2026-11-01','','','h1',0);
             INSERT INTO calendar_todos(title,day,time,memo,created_at,document_id,reminder_minutes,reminder_sent) VALUES
               ('보고서 제출','2026-11-20','09:30','3층 사무실','2026-11-01T00:00:00.000Z',NULL,30,1),
               ('장학금 서류','2026-11-21',NULL,'','2026-11-01T00:00:01.000Z',1,1440,0);",
        )
        .unwrap();
    drop(connection);
    assert_eq!(planner_schema(&snapshot), 0);
    let resources = workspace.path().join("resources");
    fs::create_dir(&resources).unwrap();
    let archive = workspace.path().join("rhythm-2.rhythm-backup");
    create(&archive, &snapshot, &resources, "test".into(), 42, 1).unwrap();
    let preview = inspect(&archive).unwrap();
    assert_eq!((preview.database_schema, preview.documents), (42, 1));

    // Restore over a current profile whose planner holds a task of its own.
    let target = workspace.path().join("target");
    let live = open(&target.join("rhythm.sqlite3")).unwrap();
    live.planner_write(|unit| {
        tasks::create(
            unit,
            &ohmydate_domain::TaskCreate {
                title: "복원 전 할 일".into(),
                ..ohmydate_domain::TaskCreate::default()
            },
        )
    })
    .unwrap();
    drop(live);
    let cancellation = BackupCancellation(AtomicU8::new(CANCELLABLE));
    stage_restore(&target, &archive, &cancellation).unwrap();
    let outcome = recover_pending_restore(&target).unwrap().unwrap();
    assert_eq!((outcome.documents, outcome.resources), (1, 0));
    // Installed as backed up; the planner's tables come with the next open.
    let restored = target.join("rhythm.sqlite3");
    assert_eq!(planner_schema(&restored), 0);

    let store = open(&restored).unwrap();
    assert_eq!(store.backup_summary().unwrap(), (SCHEMA_VERSION, 1));
    assert_eq!(
        store
            .calendar_todos("2026-11-19", "2026-11-23")
            .unwrap()
            .iter()
            .map(|todo| (
                todo.title.as_str(),
                todo.day.as_str(),
                todo.time.as_deref(),
                todo.memo.as_str(),
                todo.document_id,
                todo.reminder_minutes
            ))
            .collect::<Vec<_>>(),
        [
            (
                "보고서 제출",
                "2026-11-20",
                Some("09:30"),
                "3층 사무실",
                None,
                Some(30)
            ),
            ("장학금 서류", "2026-11-21", None, "", Some(1), Some(1440)),
        ]
    );
    // The replaced profile's planner data went with it.
    assert_eq!(
        store
            .planner_read(|unit| tasks::list_open(unit, None))
            .unwrap()
            .len(),
        2
    );
    drop(store);
    assert_eq!(
        planner_schema(&restored),
        ohmydate_store::MIGRATIONS.last().unwrap().version
    );
}

#[cfg(any(unix, windows))]
#[test]
fn a_backup_with_a_newer_planner_schema_is_refused_before_anything_is_replaced() {
    let workspace = tempfile::tempdir().unwrap();
    let newer = ohmydate_store::MIGRATIONS.last().unwrap().version + 1;
    let snapshot = current_snapshot(
        workspace.path(),
        &format!(
            "INSERT INTO schema_migration(version,name,checksum,applied_at_ms) VALUES({newer},'future','{}',0)",
            "0".repeat(64)
        ),
    );
    let schema = crate::storage::SCHEMA_VERSION;
    let resources = workspace.path().join("resources");
    fs::create_dir(&resources).unwrap();
    // Backup never writes an archive this build could not restore.
    let refused = workspace.path().join("refused.rhythm-backup");
    assert_eq!(
        create(&refused, &snapshot, &resources, "test".into(), schema, 0).unwrap_err(),
        PLANNER_NEWER
    );
    assert!(!refused.exists());

    // An archive a newer build wrote is refused by preview and by restore,
    // which leaves the live profile and no recovery files behind.
    let archive = workspace.path().join("newer.rhythm-backup");
    unchecked_archive(&archive, &snapshot, schema);
    assert_eq!(inspect(&archive).unwrap_err(), PLANNER_NEWER);
    let target = workspace.path().join("target");
    drop(crate::storage::Store::open(&target.join("rhythm.sqlite3")).unwrap());
    let before = fs::read(target.join("rhythm.sqlite3")).unwrap();
    let cancellation = BackupCancellation(AtomicU8::new(CANCELLABLE));
    assert_eq!(
        stage_restore(&target, &archive, &cancellation).unwrap_err(),
        PLANNER_NEWER
    );
    assert_eq!(fs::read(target.join("rhythm.sqlite3")).unwrap(), before);
    assert!(!target.join(STAGING).exists());
    assert!(!target.join(JOURNAL).exists());
    assert_eq!(recover_pending_restore(&target).unwrap(), None);
    assert_eq!(fs::read(target.join("rhythm.sqlite3")).unwrap(), before);
}

#[test]
fn a_snapshot_whose_planner_history_differs_from_this_build_is_refused() {
    let zeros = "0".repeat(64);
    for (change, expected) in [
        // An applied migration edited after the fact.
        (
            format!("UPDATE schema_migration SET checksum='{zeros}' WHERE version=1"),
            PLANNER_CHANGED,
        ),
        // A gap in the applied history.
        (
            "DELETE FROM schema_migration WHERE version=2".to_owned(),
            PLANNER_CHANGED,
        ),
        // Schema 43 and later always carry the planner's tables.
        ("DROP TABLE schema_migration".to_owned(), PLANNER_MISSING),
    ] {
        let workspace = tempfile::tempdir().unwrap();
        let snapshot = current_snapshot(workspace.path(), &change);
        let schema = crate::storage::SCHEMA_VERSION;
        let resources = workspace.path().join("resources");
        fs::create_dir(&resources).unwrap();
        let refused = workspace.path().join("refused.rhythm-backup");
        assert_eq!(
            create(&refused, &snapshot, &resources, "test".into(), schema, 0).unwrap_err(),
            expected,
            "{change}"
        );
        assert!(!refused.exists());
        let archive = workspace.path().join("unchecked.rhythm-backup");
        unchecked_archive(&archive, &snapshot, schema);
        assert_eq!(inspect(&archive).unwrap_err(), expected, "{change}");
    }
}

/// A profile at `path` that syncs as device `name` under `epoch`, with a
/// history of a server: a cursor, a shadow, a conflict.
fn syncing_profile(path: &Path, name: &str, epoch: &str) -> (crate::storage::Store, String) {
    use crate::storage::device_sync::SyncState;
    let store = crate::storage::Store::open(path).unwrap();
    assert!(store
        .device_sync_pair("https://sync.test", "space", epoch, name)
        .unwrap());
    store
        .device_sync_change_state(SyncState::Off, SyncState::On)
        .unwrap()
        .unwrap();
    let connection = rusqlite::Connection::open(path).unwrap();
    connection
        .execute_batch(
            "UPDATE device_sync_config SET cursor=5,last_error='Offline';
             INSERT INTO device_sync_shadow(type,key,deleted,body,rev) VALUES('task','[\"x\"]',1,NULL,3);
             INSERT INTO device_sync_conflicts(type,key,field,mine,kept,rev)
               VALUES('task','[\"x\"]','title','\"a\"','\"b\"',3);",
        )
        .unwrap();
    let id = connection
        .query_row("SELECT device_id FROM device_sync_device", [], |row| {
            row.get(0)
        })
        .unwrap();
    (store, id)
}

/// `(state, origin, epoch, cursor, last_error, device id, name)` of a file.
type Sync = (
    String,
    Option<String>,
    Option<String>,
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn device_sync_of(path: &Path) -> Sync {
    let connection = rusqlite::Connection::open(path).unwrap();
    connection
        .query_row(
            "SELECT c.state,c.origin,c.epoch,c.cursor,c.last_error,d.device_id,d.name
               FROM device_sync_config c LEFT JOIN device_sync_device d ON d.id=1",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            },
        )
        .unwrap()
}

fn server_history(path: &Path) -> i64 {
    let connection = rusqlite::Connection::open(path).unwrap();
    connection
        .query_row(
            "SELECT (SELECT count(*) FROM device_sync_shadow)+(SELECT count(*) FROM device_sync_dirty)
                   +(SELECT count(*) FROM device_sync_parked)+(SELECT count(*) FROM device_sync_conflicts)",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

/// PHASE5-PLAN §2.8, I12: a backup of another device restores as this
/// device: this device's id, name and pairing, the cursor at 0, nothing of
/// the backup's server history, and `choose` already in the installed file,
/// before any store opens it, so a crash before the next open still sends
/// nothing until the person chooses.
#[cfg(any(unix, windows))]
#[test]
fn a_restored_backup_of_another_device_opens_as_this_device_waiting_for_a_choice() {
    use crate::storage::device_sync::SyncState;
    let workspace = tempfile::tempdir().unwrap();
    let other_root = workspace.path().join("other");
    fs::create_dir(&other_root).unwrap();
    let (other, other_id) =
        syncing_profile(&other_root.join("rhythm.sqlite3"), "다른 기기", "epoch-old");
    let snapshot = workspace.path().join("other.sqlite3");
    other.backup_to(&snapshot).unwrap();
    let (schema, documents) = other.backup_summary().unwrap();
    drop(other);
    let resources = workspace.path().join("resources");
    fs::create_dir(&resources).unwrap();
    let archive = workspace.path().join("other.rhythm-backup");
    create(
        &archive,
        &snapshot,
        &resources,
        "test".into(),
        schema,
        documents,
    )
    .unwrap();

    // This device syncs too, and its store is open while the restore is
    // staged, as in the app.
    let target = workspace.path().join("target");
    fs::create_dir(&target).unwrap();
    let (live, this_id) = syncing_profile(&target.join("rhythm.sqlite3"), "이 기기", "epoch-now");
    assert_ne!(this_id, other_id);
    let cancellation = BackupCancellation(AtomicU8::new(CANCELLABLE));
    stage_restore(&target, &archive, &cancellation).unwrap();
    drop(live);
    let journal: RestoreJournal =
        serde_json::from_slice(&fs::read(target.join(JOURNAL)).unwrap()).unwrap();
    assert!(journal.device_sync.is_none(), "the staged file holds it");
    let outcome = recover_pending_restore(&target).unwrap().unwrap();
    assert_eq!(outcome.device_sync, None);

    let restored = target.join("rhythm.sqlite3");
    assert_eq!(
        device_sync_of(&restored),
        (
            "choose".into(),
            Some("https://sync.test".into()),
            Some("epoch-now".into()),
            0,
            None,
            Some(this_id.clone()),
            Some("이 기기".into()),
        )
    );
    assert_eq!(server_history(&restored), 0);
    let store = crate::storage::Store::open(&restored).unwrap();
    assert_eq!(store.device_sync_state().unwrap(), SyncState::Choose);
    assert!(!store.device_sync_config().unwrap().server_restored());
}

/// A backup from before device sync (055, here Rhythm 2.x at 42) has no
/// table to keep this device's sync in: the journal carries it, the file
/// opens with sync off, and the store takes it once the tables are made.
#[cfg(any(unix, windows))]
#[test]
fn a_backup_from_before_device_sync_keeps_this_devices_pairing_through_the_journal() {
    use crate::storage::device_sync::SyncState;
    use crate::storage::{Store, MIGRATIONS};
    let workspace = tempfile::tempdir().unwrap();
    let snapshot = workspace.path().join("rhythm-2.sqlite3");
    let connection = rusqlite::Connection::open(&snapshot).unwrap();
    for migration in &MIGRATIONS[..42] {
        connection.execute_batch(migration).unwrap();
    }
    drop(connection);
    let resources = workspace.path().join("resources");
    fs::create_dir(&resources).unwrap();
    let archive = workspace.path().join("rhythm-2.rhythm-backup");
    create(&archive, &snapshot, &resources, "test".into(), 42, 0).unwrap();

    let target = workspace.path().join("target");
    fs::create_dir(&target).unwrap();
    let (live, this_id) = syncing_profile(&target.join("rhythm.sqlite3"), "이 기기", "epoch-now");
    let cancellation = BackupCancellation(AtomicU8::new(CANCELLABLE));
    stage_restore(&target, &archive, &cancellation).unwrap();
    drop(live);
    let journal: RestoreJournal =
        serde_json::from_slice(&fs::read(target.join(JOURNAL)).unwrap()).unwrap();
    let carried = journal.device_sync.unwrap();
    assert_eq!(
        carried
            .device
            .as_ref()
            .map(|device| device.device_id.as_str()),
        Some(this_id.as_str())
    );
    assert_eq!(carried.state(), SyncState::Choose);
    let outcome = recover_pending_restore(&target).unwrap().unwrap();
    assert_eq!(outcome.device_sync.as_ref(), Some(&carried));

    let restored = target.join("rhythm.sqlite3");
    let store = Store::open(&restored).unwrap();
    // Opened alone (a crash before the store took it), sync is off: nothing
    // is sent either.
    assert_eq!(store.device_sync_state().unwrap(), SyncState::Off);
    store.device_sync_restored(&carried).unwrap();
    assert_eq!(store.device_sync_state().unwrap(), SyncState::Choose);
    drop(store);
    assert_eq!(
        device_sync_of(&restored),
        (
            "choose".into(),
            Some("https://sync.test".into()),
            Some("epoch-now".into()),
            0,
            None,
            Some(this_id),
            Some("이 기기".into()),
        )
    );
    let triggers: i64 = rusqlite::Connection::open(&restored)
        .unwrap()
        .query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='trigger' AND name LIKE 'device_sync_mark_%'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!(triggers > 0, "a device waiting to choose marks its changes");
}
