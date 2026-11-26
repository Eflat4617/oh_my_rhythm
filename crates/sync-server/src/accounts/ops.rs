//! The operator's side of account mode (PHASE8-PLAN §2.4 "백업", §2.9):
//! backups of the accounts file and of every account's space, the check of
//! both, and the accounts' space directories.
//!
//! The accounts file's backup is one self-contained SQLite file, made as a
//! space's is (`maintenance.rs`): `VACUUM INTO` a partial file, SQLite's
//! own checks, a sync, then the name. It holds names, keyed MACs, wrapped
//! keys and sealed secrets, never the pepper: keep the pepper apart.

use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use rhythm_device_sync::wire::is_uuid;
use rusqlite::params;

use super::db::{ACCOUNTS_DIR, ACCOUNTS_FILE, SCHEMA_VERSION, space_dir};
use crate::files;
use crate::maintenance::{
    self, BACKUP_DIR, BackupKind, DAILY_BACKUP_INTERVAL_MS, DAILY_BACKUPS_KEPT, MaintenanceError,
    Report, Summary,
};
use crate::store;

/// The ids of the accounts that have a space directory, sorted. Read from
/// the folder, so it needs neither the pepper nor the accounts file.
///
/// # Errors
///
/// When the folder cannot be read.
pub fn account_dirs(directory: &Path) -> io::Result<Vec<String>> {
    let mut found = Vec::new();
    let entries = match fs::read_dir(directory.join(ACCOUNTS_DIR)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(found),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        if let Some(name) = entry.file_name().to_str()
            && is_uuid(name)
            && entry.file_type()?.is_dir()
        {
            found.push(name.to_owned());
        }
    }
    found.sort();
    Ok(found)
}

/// Writes a backup of the accounts file in `directory` into its backups
/// folder as `<kind>-<UTC time>.sqlite3`; returns its path.
///
/// # Errors
///
/// File and database failures, or the copy failing SQLite's checks.
pub fn backup_accounts_file(
    directory: &Path,
    kind: BackupKind,
    now_ms: i64,
) -> Result<PathBuf, MaintenanceError> {
    let source = directory.join(ACCOUNTS_FILE);
    if !source.is_file() {
        return Err(MaintenanceError::NoSuchFile(source));
    }
    let connection = store::connect(&source)?;
    let folder = directory.join(BACKUP_DIR);
    files::create_private_dir(&folder)?;
    let destination = maintenance::free_name(&folder, kind, now_ms)?;
    let partial = maintenance::with_suffix(&destination, maintenance::PARTIAL_SUFFIX);
    let target = partial
        .to_str()
        .ok_or_else(|| MaintenanceError::Path(partial.clone()))?
        .to_owned();
    files::owner_only(OpenOptions::new().write(true).create_new(true))
        .open(&partial)
        .map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists {
                MaintenanceError::Exists(partial.clone())
            } else {
                MaintenanceError::Io(error)
            }
        })?;
    let written = (|| -> Result<(), MaintenanceError> {
        connection.execute("VACUUM INTO ?1", params![target])?;
        let copy = maintenance::open_single_file(&partial)?;
        let problems = sqlite_problems(&copy)?;
        if !problems.is_empty() {
            return Err(MaintenanceError::Inconsistent(problems));
        }
        drop(copy);
        files::sync_file(&partial)?;
        if destination.exists() {
            return Err(MaintenanceError::Exists(destination.clone()));
        }
        fs::rename(&partial, &destination)?;
        files::sync_dir(&folder)?;
        Ok(())
    })();
    if written.is_err() {
        let _ = maintenance::remove_database_files(&partial);
    }
    written.map(|()| destination)
}

/// SQLite's own checks of an accounts file and its schema version.
fn sqlite_problems(connection: &rusqlite::Connection) -> Result<Vec<String>, MaintenanceError> {
    let mut problems = Vec::new();
    let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version != SCHEMA_VERSION {
        problems.push(format!(
            "the accounts file's schema version is {version}, not {SCHEMA_VERSION}"
        ));
        return Ok(problems);
    }
    let mut statement = connection.prepare("PRAGMA integrity_check")?;
    let lines = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if lines.len() != 1 || lines[0] != "ok" {
        problems.extend(
            lines
                .into_iter()
                .map(|line| format!("SQLite integrity check: {line}")),
        );
    }
    drop(statement);
    let mut statement = connection.prepare("PRAGMA foreign_key_check")?;
    let broken = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for table in broken {
        problems.push(format!("a row of {table} refers to a missing row"));
    }
    Ok(problems)
}

/// What a daily run made for account mode.
#[derive(Debug, Default)]
pub struct DailyBackups {
    /// The accounts file's new backup, when one was due.
    pub accounts_file: Option<PathBuf>,
    /// Each space's: account id and what was made.
    pub spaces: Vec<(String, Option<(PathBuf, Summary)>)>,
    /// Daily backups removed past the newest 14, of every kind.
    pub removed: usize,
    /// Accounts whose space could not be backed up, with the reason's label.
    pub failed: Vec<(String, &'static str)>,
}

/// The daily backups of account mode: the accounts file's (in the data
/// directory's backups folder) and each account's space's (in the space's
/// own), each when its newest daily backup is a day old, keeping the
/// newest [`DAILY_BACKUPS_KEPT`] of each.
///
/// # Errors
///
/// When the accounts file's backup fails; a space's failure is listed in
/// `failed` and the others go on.
pub fn daily_backups(directory: &Path, now_ms: i64) -> Result<DailyBackups, MaintenanceError> {
    let mut made = DailyBackups::default();
    let folder = directory.join(BACKUP_DIR);
    let since = maintenance::stamp(now_ms.saturating_sub(DAILY_BACKUP_INTERVAL_MS));
    let until = maintenance::stamp(now_ms);
    let due = !maintenance::backups_of(&folder, BackupKind::Daily)?
        .iter()
        .any(|(at, _)| *at > since && *at <= until);
    if due {
        maintenance::remove_partials(&folder, BackupKind::Daily)?;
        let path = backup_accounts_file(directory, BackupKind::Daily, now_ms)?;
        made.removed +=
            maintenance::keep_newest(&folder, BackupKind::Daily, &path, DAILY_BACKUPS_KEPT)?.len();
        made.accounts_file = Some(path);
    }
    for account in account_dirs(directory)? {
        match maintenance::daily_backup(&space_dir(directory, &account), now_ms) {
            Ok(daily) => {
                made.removed += daily.removed.len();
                made.spaces.push((account, daily.made));
            }
            Err(error) => made.failed.push((account, error.label())),
        }
    }
    Ok(made)
}

/// What a manual backup of account mode wrote.
#[derive(Debug)]
pub struct Backups {
    pub accounts_file: PathBuf,
    /// Each space's backup: account id, path and what it holds.
    pub spaces: Vec<(String, PathBuf, Summary)>,
}

/// A manual backup of the accounts file and of every space, each into its
/// own backups folder.
///
/// # Errors
///
/// The first failure; what was written before it stays.
pub fn backup_all(directory: &Path, now_ms: i64) -> Result<Backups, MaintenanceError> {
    let accounts_file = backup_accounts_file(directory, BackupKind::Manual, now_ms)?;
    let mut spaces = Vec::new();
    for account in account_dirs(directory)? {
        let (path, summary) = maintenance::backup_into_dir(
            &space_dir(directory, &account),
            BackupKind::Manual,
            now_ms,
        )?;
        spaces.push((account, path, summary));
    }
    Ok(Backups {
        accounts_file,
        spaces,
    })
}

/// What the check of account mode found.
#[derive(Debug)]
pub struct AccountsReport {
    /// The accounts file's problems.
    pub accounts_file: Vec<String>,
    /// Each space's report, by account id.
    pub spaces: Vec<(String, Report)>,
}

impl AccountsReport {
    #[must_use]
    pub fn is_consistent(&self) -> bool {
        self.accounts_file.is_empty()
            && self.spaces.iter().all(|(_, report)| report.is_consistent())
    }
}

/// Checks the accounts file (SQLite's checks, the schema version) and every
/// account's space (as `check` checks a one-space data file).
///
/// # Errors
///
/// When the accounts file cannot be opened or the folder read.
pub fn check(directory: &Path) -> Result<AccountsReport, MaintenanceError> {
    let source = directory.join(ACCOUNTS_FILE);
    if !source.is_file() {
        return Err(MaintenanceError::NoSuchFile(source));
    }
    let connection = store::connect(&source)?;
    let accounts_file = sqlite_problems(&connection)?;
    drop(connection);
    let mut spaces = Vec::new();
    for account in account_dirs(directory)? {
        let report = maintenance::check(&space_dir(directory, &account))?;
        spaces.push((account, report));
    }
    Ok(AccountsReport {
        accounts_file,
        spaces,
    })
}
