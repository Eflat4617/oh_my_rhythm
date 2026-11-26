//! The write-ahead log stays small. SQLite keeps `rhythm.sqlite3-wal` at the
//! largest size it ever reached unless a limit is set, and the app never
//! closes its connection (Tauri ends the process with `exit`, Android with
//! `_exit`), so SQLite never removes the file either: after a first feed sync
//! the log was as large as the database, and 로컬 데이터 counted both.
use super::*;

fn wal(directory: &Path) -> u64 {
    std::fs::metadata(directory.join("rhythm.sqlite3-wal"))
        .map(|m| m.len())
        .unwrap_or(0)
}

/// One transaction of about 16 MiB: the log holds every page it writes.
fn large_write(store: &Store) {
    store
        .connection
        .execute_batch(
            "BEGIN;
             CREATE TABLE IF NOT EXISTS wal_test(id INTEGER PRIMARY KEY, data BLOB NOT NULL);
             WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<4096)
             INSERT INTO wal_test(data) SELECT randomblob(4000) FROM n;
             COMMIT;",
        )
        .unwrap();
}

#[test]
fn the_next_write_after_a_large_one_cuts_the_wal_to_the_limit() {
    let (directory, store) = temp_store();
    large_write(&store);
    // SQLite's automatic checkpoint copied it into the database at commit;
    // the file keeps its size until a later write starts it over.
    assert!(wal(directory.path()) > 2 * WAL_SIZE_LIMIT as u64);
    store
        .save(&Settings {
            interests: "다음 쓰기".into(),
            ..Settings::default()
        })
        .unwrap();
    assert!(
        wal(directory.path()) <= WAL_SIZE_LIMIT as u64,
        "the WAL kept {} bytes",
        wal(directory.path())
    );
}

#[test]
fn opening_the_store_trims_the_wal_a_process_left_behind() {
    let (directory, store) = temp_store();
    large_write(&store);
    // A process that ends without closing its connection leaves the files as
    // they are now: the database and the whole log, with no shared memory.
    let copy = tempfile::tempdir().unwrap();
    for name in ["rhythm.sqlite3", "rhythm.sqlite3-wal"] {
        std::fs::copy(directory.path().join(name), copy.path().join(name)).unwrap();
    }
    drop(store);
    assert!(wal(copy.path()) > 2 * WAL_SIZE_LIMIT as u64);

    let reopened = Store::open(&copy.path().join("rhythm.sqlite3")).unwrap();
    assert_eq!(wal(copy.path()), 0);
    let rows: i64 = reopened
        .connection
        .query_row("SELECT COUNT(*) FROM wal_test", [], |r| r.get(0))
        .unwrap();
    assert_eq!(rows, 4096);
    // 로컬 데이터 is the database again, not the database and a stale copy.
    let database = std::fs::metadata(copy.path().join("rhythm.sqlite3"))
        .unwrap()
        .len();
    assert_eq!(reopened.info().unwrap().bytes, database);
}
