use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How a notice names its board everywhere it is shown, notifications
/// included: `<unit> · <board>`, the unit being the organization after
/// `서강대학교 · ` (#80 step 3; many boards are just 공지사항). Main-site boards
/// read `서강대학교 · <board>`. Expects the sources table aliased `s`.
macro_rules! source_label {
    () => {
        "(CASE WHEN instr(s.organization,' · ')>0 THEN substr(s.organization,instr(s.organization,' · ')+3) ELSE s.organization END||' · '||s.name)"
    };
}

pub(crate) mod ai_jobs;
mod archive;
pub(crate) mod assistant;
pub mod calendar;
pub(crate) mod campus;
pub mod cybercampus;
pub(crate) mod device_sync;
pub(crate) mod feed;
#[cfg(test)]
mod feed_tests;
#[cfg(feature = "app")]
pub(crate) use archive::search_terms;
pub(crate) use archive::{check_article, enable_board_group, select_board, store_article};
#[cfg(test)]
mod archive_tests;
pub mod intelligence;
#[cfg(test)]
mod intelligence_tests;
pub mod notice_dates;
pub(crate) mod notice_reading;
#[cfg(any(windows, test))]
pub(crate) mod notification_activation;
pub mod personalization;
#[cfg(test)]
mod personalization_tests;
pub(crate) mod planner;
#[cfg(test)]
mod planner_tests;
pub mod proactive;
#[cfg(test)]
mod proactive_tests;
pub(crate) mod semester;
#[cfg(feature = "headless")]
pub(crate) mod server_alerts;
#[cfg(any(feature = "headless", test))]
pub(crate) mod server_feed;
pub(crate) mod server_settings;
pub mod studium;
pub(crate) mod studium_alerts;
pub(crate) mod trash;
#[cfg(test)]
mod wal_tests;
/// What a command or loop says when the store failed: the reason goes to the
/// log, the sentence to the person.
pub(crate) fn storage_error(error: String) -> String {
    eprintln!("Storage: {error}");
    "로컬 데이터를 읽거나 저장하지 못했습니다. 저장 공간과 파일 권한을 확인해 주세요.".into()
}

/// A fresh store in a temporary directory that lives as long as the guard.
#[cfg(test)]
pub(crate) fn temp_store() -> (tempfile::TempDir, Store) {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open(&directory.path().join("rhythm.sqlite3")).unwrap();
    (directory, store)
}

pub(crate) const SCHEMA_VERSION: i64 = 60;
/// The most bytes `rhythm.sqlite3-wal` keeps once SQLite has checkpointed
/// it (`PRAGMA journal_size_limit`): 1000 pages, what SQLite's automatic
/// checkpoint waits for, fit in it.
pub(crate) const WAL_SIZE_LIMIT: i64 = 4 << 20;
/// Why a file a newer build wrote is refused, for Rhythm's schema and the
/// planner's alike.
pub(crate) const NEWER_SCHEMA: &str =
    "더 새로운 Rhythm에서 만든 데이터베이스입니다. 앱을 업데이트해 주세요.";

// Statements that roll a test profile back below the migration that added each
// object, newest first; a rollback test joins the ones that migration needs
// and keeps its own `PRAGMA user_version`. 036 needs none: it rebuilds
// `notice_classifications` and can run again; nor does 040, which only clears
// data. 037 and later add their fragment here. The planner's own tables are
// versioned by its `schema_migration` table, not `user_version`, and stay
// through a rollback (reopening finds them current); a test that needs a
// profile without them builds it from `MIGRATIONS[..42]` (`planner_tests`).
// 045 (block reminders) leaves planner data alone; every rollback below it
// starts with its fragment. 046 (AI 도우미) comes before it in every chain,
// and 047 (다시 맞추기 detection and alerts) before that, and 048 (열람실 ×
// 집중) before that, and 049 (학기) before that, and 050 (공지에서 요건
// 읽기) before that, and 051 (생활 정보) before that, and 052 (강좌 시간)
// before that, except where the script drops `cybercampus_courses` itself,
// and 053 (과부하 주 알림) before that, and 054 (학생식당 식단) before that,
// and 055 (기기 동기화) before that, and 056 (추론 강도) before that, and
// 057 (서버 작업 설정) before that, and 058 (AI 작업) before that, and 059
// (공급자 종류) before that, and 060 (공용 피드의 새 공지) before that, in
// every chain.
// 049 leaves the planner's terms and the appointments' kinds to the core's
// 0015, which stays. 052's columns go last first: `end_local`'s CHECK names
// the other two.
// 055's change triggers exist only while sync is on; a profile rolled back
// with them in place drops them at its next open, before migrating.
#[cfg(test)]
pub(crate) const UNDO_SERVER_FEED: &str = "DROP TABLE server_feed_cursor; ";
#[cfg(test)]
pub(crate) const UNDO_PROVIDER: &str = "ALTER TABLE assistant_settings DROP COLUMN provider; \
    ALTER TABLE server_settings DROP COLUMN ai_provider; ";
#[cfg(test)]
pub(crate) const UNDO_AI_JOBS: &str = "DROP TABLE ai_job; ";
#[cfg(test)]
pub(crate) const UNDO_SERVER_SETTINGS: &str = "DROP TABLE server_settings; ";
#[cfg(test)]
pub(crate) const UNDO_REASONING_EFFORT: &str =
    "ALTER TABLE assistant_settings DROP COLUMN reasoning_effort; ";
#[cfg(test)]
pub(crate) const UNDO_DEVICE_SYNC: &str =
    "DROP TABLE device_sync_conflicts; DROP TABLE device_sync_parked; \
    DROP TABLE device_sync_dirty; DROP TABLE device_sync_shadow; DROP TABLE device_sync_config; \
    DROP TABLE device_sync_device; ";
#[cfg(test)]
pub(crate) const UNDO_CAFETERIA: &str =
    "DROP TABLE campus_cafeteria_state; DROP TABLE campus_cafeteria_items; \
    DROP TABLE campus_cafeteria_weeks; ALTER TABLE campus_settings DROP COLUMN cafeteria_daily; \
    ALTER TABLE campus_settings DROP COLUMN cafeteria_menu; ";
#[cfg(test)]
pub(crate) const UNDO_OVERLOAD_ALERTS: &str = "DROP TABLE planner_overload_check; \
    DROP TABLE planner_overload_alert_tokens; DROP TABLE planner_overload_alerts; ";
#[cfg(test)]
pub(crate) const UNDO_COURSE_TIMES: &str = "ALTER TABLE cybercampus_courses DROP COLUMN end_local; \
    ALTER TABLE cybercampus_courses DROP COLUMN start_local; ALTER TABLE cybercampus_courses DROP COLUMN weekdays; ";
#[cfg(test)]
pub(crate) const UNDO_CAMPUS: &str = "DROP TABLE campus_calendar_state; DROP TABLE campus_events; DROP TABLE campus_calendar_years; \
    DROP TABLE campus_settings; DELETE FROM extension_preferences WHERE extension_id='campus'; ";
#[cfg(test)]
pub(crate) const UNDO_NOTICE_REQUIREMENTS: &str =
    "ALTER TABLE assistant_settings DROP COLUMN notice_requirements; ";
#[cfg(test)]
pub(crate) const UNDO_SEMESTER: &str =
    "DROP TABLE semester_settings; DELETE FROM extension_preferences WHERE extension_id='semester'; ";
#[cfg(test)]
pub(crate) const UNDO_STUDIUM_FOCUS: &str = "ALTER TABLE studium_preferences DROP COLUMN focus; ";
#[cfg(test)]
pub(crate) const UNDO_REPLAN_ALERTS: &str = "DROP TABLE planner_replan_alert_tokens; DROP TABLE planner_replan_alerts; ALTER TABLE proactive_settings DROP COLUMN replan_alerts; ALTER TABLE proactive_settings DROP COLUMN replan_detection; ";
#[cfg(test)]
pub(crate) const UNDO_ASSISTANT: &str =
    "DROP TABLE assistant_settings; DELETE FROM extension_preferences WHERE extension_id='assistant'; ";
#[cfg(test)]
pub(crate) const UNDO_BLOCK_REMINDERS: &str = "DROP TABLE planner_block_reminder_tokens; DROP TABLE planner_block_reminders; ALTER TABLE proactive_settings DROP COLUMN block_reminders; ";
// 044 moved the calendar todos into `task`: its fragment rebuilds the empty
// tables as 043 left them, and the tasks stay, so a reopened profile shows
// them once.
#[cfg(test)]
pub(crate) const UNDO_TODO_TASKS: &str = "DROP TABLE task_reminder_state; DROP TABLE calendar_reminder_tokens; \
    CREATE TABLE calendar_todos(id INTEGER PRIMARY KEY,title TEXT NOT NULL,day TEXT NOT NULL,time TEXT,memo TEXT NOT NULL DEFAULT '',\
    done INTEGER NOT NULL DEFAULT 0 CHECK(done IN (0,1)),created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),\
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),document_id INTEGER,\
    reminder_minutes INTEGER CHECK(reminder_minutes IS NULL OR reminder_minutes IN (0,10,30,60,1440)),\
    reminder_sent INTEGER NOT NULL DEFAULT 0 CHECK(reminder_sent IN (0,1))); \
    CREATE INDEX calendar_todos_day ON calendar_todos(day, time); \
    CREATE INDEX calendar_todos_document ON calendar_todos(document_id) WHERE document_id IS NOT NULL; \
    CREATE TRIGGER calendar_todos_document_deleted AFTER DELETE ON documents BEGIN \
    UPDATE calendar_todos SET document_id=NULL WHERE document_id=OLD.id; END; \
    CREATE TABLE calendar_reminder_tokens(token_hash TEXT PRIMARY KEY CHECK(length(token_hash)=64),\
    todo_id INTEGER NOT NULL REFERENCES calendar_todos(id) ON DELETE CASCADE,expires_at TEXT NOT NULL,created_at TEXT NOT NULL); \
    CREATE INDEX calendar_reminder_tokens_expiry ON calendar_reminder_tokens(expires_at); ";
#[cfg(test)]
pub(crate) const UNDO_PLANNER_EXTENSION: &str =
    "DELETE FROM extension_preferences WHERE extension_id='planner'; ";
#[cfg(test)]
pub(crate) const UNDO_KNOWN_BOARDS: &str = "DROP TABLE feed_known_boards; ";
#[cfg(test)]
pub(crate) const UNDO_PREVIOUS_MANIFEST: &str =
    "ALTER TABLE feed_state DROP COLUMN previous_generated_at; ";
#[cfg(test)]
pub(crate) const UNDO_BODY_HASH: &str = "ALTER TABLE document_revisions DROP COLUMN body_hash; ";
#[cfg(test)]
pub(crate) const UNDO_FEED_SYNC: &str = "DROP TABLE feed_boards; ALTER TABLE feed_state DROP COLUMN error; ALTER TABLE feed_state DROP COLUMN result; ALTER TABLE feed_state DROP COLUMN checked_at; ALTER TABLE feed_state DROP COLUMN base; ";
#[cfg(test)]
pub(crate) const UNDO_FEED: &str = "DROP TABLE feed_classifications; DROP TABLE feed_embeddings; DROP TABLE feed_state; ALTER TABLE document_revisions DROP COLUMN revision_hash; ALTER TABLE documents DROP COLUMN removed_at; ALTER TABLE documents DROP COLUMN from_feed; ALTER TABLE documents DROP COLUMN body_pending; ALTER TABLE documents DROP COLUMN body_state; ALTER TABLE documents DROP COLUMN revision_hash; ";
#[cfg(test)]
pub(crate) const UNDO_REMINDERS: &str = "DROP TABLE calendar_reminder_tokens; DROP TABLE calendar_reminder_attempts; ALTER TABLE calendar_todos DROP COLUMN reminder_sent; ALTER TABLE calendar_todos DROP COLUMN reminder_minutes; ";
#[cfg(test)]
pub(crate) const UNDO_DATES: &str = "DROP TABLE notice_dates; DROP TABLE notice_date_extractions; ALTER TABLE settings DROP COLUMN calendar_all_deadlines; ";
#[cfg(test)]
pub(crate) const UNDO_TODO_DOCUMENT: &str = "DROP TRIGGER calendar_todos_document_deleted; DROP INDEX calendar_todos_document; ALTER TABLE calendar_todos DROP COLUMN document_id; ";
#[cfg(test)]
pub(crate) const UNDO_TODOS: &str =
    "DROP TRIGGER calendar_todos_document_deleted; DROP TABLE calendar_todos; ";
#[cfg(test)]
pub(crate) const UNDO_MINI_GEOMETRY: &str = "DROP TABLE studium_mini_geometry; ";
#[cfg(test)]
pub(crate) const UNDO_ALERTS: &str = "DROP TABLE studium_alert_tokens; DROP TABLE studium_alert_attempts; DROP TABLE studium_alert_rules; ";
#[cfg(test)]
pub(crate) const UNDO_FAVORITES: &str = "DROP TABLE studium_favorite_seats; ";
#[cfg(test)]
pub(crate) const UNDO_INTERVAL: &str =
    "ALTER TABLE studium_preferences DROP COLUMN interval_minutes; ";
#[cfg(test)]
pub(crate) const UNDO_AUTO_TRASH: &str = "ALTER TABLE settings DROP COLUMN auto_trash_months; ";
#[cfg(test)]
pub(crate) const UNDO_TRASH: &str = "DROP TABLE trashed_documents; DROP TABLE deleted_notices; ";
#[cfg(test)]
pub(crate) const UNDO_CLOCK: &str = "ALTER TABLE settings DROP COLUMN clock_format; ";
#[cfg(test)]
pub(crate) const UNDO_STUDIUM: &str =
    "DROP TABLE studium_preferences; DROP TABLE studium_selected_rooms; ";
#[cfg(test)]
pub(crate) const UNDO_GROUPS: &str = "ALTER TABLE sources DROP COLUMN group_id; ALTER TABLE sources DROP COLUMN selected; DROP TABLE source_groups; ";

/// Ordered schema migrations; index `n` upgrades `user_version` n to n+1.
pub(super) const MIGRATIONS: [&str; 60] = [
    include_str!("../../migrations/001_foundation.sql"),
    include_str!("../../migrations/002_archive.sql"),
    include_str!("../../migrations/003_intelligence.sql"),
    include_str!("../../migrations/004_personalization.sql"),
    include_str!("../../migrations/005_proactive.sql"),
    include_str!("../../migrations/006_notification_attempts.sql"),
    include_str!("../../migrations/007_notification_activation.sql"),
    include_str!("../../migrations/008_ai_execution_mode.sql"),
    include_str!("../../migrations/009_ai_model_directory.sql"),
    include_str!("../../migrations/010_update_check.sql"),
    include_str!("../../migrations/011_skipped_articles.sql"),
    include_str!("../../migrations/012_resource_retry.sql"),
    include_str!("../../migrations/013_ai_projector.sql"),
    include_str!("../../migrations/014_ai_backlog_mode.sql"),
    include_str!("../../migrations/015_ai_embedding.sql"),
    include_str!("../../migrations/016_remote_engine.sql"),
    include_str!("../../migrations/017_retire_eng_newsletter.sql"),
    include_str!("../../migrations/018_cybercampus.sql"),
    include_str!("../../migrations/019_onboarding.sql"),
    include_str!("../../migrations/020_extensions.sql"),
    include_str!("../../migrations/021_source_groups.sql"),
    include_str!("../../migrations/022_calendar.sql"),
    include_str!("../../migrations/023_studium.sql"),
    include_str!("../../migrations/024_clock_format.sql"),
    include_str!("../../migrations/025_trash.sql"),
    include_str!("../../migrations/026_auto_trash.sql"),
    include_str!("../../migrations/027_studium_interval.sql"),
    include_str!("../../migrations/028_studium_favorites.sql"),
    include_str!("../../migrations/029_studium_alerts.sql"),
    include_str!("../../migrations/030_studium_mini.sql"),
    include_str!("../../migrations/031_calendar_todo_notice.sql"),
    include_str!("../../migrations/032_notice_dates.sql"),
    include_str!("../../migrations/033_retire_generation.sql"),
    include_str!("../../migrations/034_notice_date_spans.sql"),
    include_str!("../../migrations/035_calendar_reminders.sql"),
    include_str!("../../migrations/036_classification_categories.sql"),
    include_str!("../../migrations/037_feed_mirror.sql"),
    include_str!("../../migrations/038_feed_sync.sql"),
    include_str!("../../migrations/039_revision_body_hash.sql"),
    include_str!("../../migrations/040_board_crawl_state.sql"),
    include_str!("../../migrations/041_feed_previous_manifest.sql"),
    include_str!("../../migrations/042_feed_known_boards.sql"),
    include_str!("../../migrations/043_planner_extension.sql"),
    include_str!("../../migrations/044_planner_todos.sql"),
    include_str!("../../migrations/045_block_reminders.sql"),
    include_str!("../../migrations/046_assistant.sql"),
    include_str!("../../migrations/047_replan_alerts.sql"),
    include_str!("../../migrations/048_studium_focus.sql"),
    include_str!("../../migrations/049_semester.sql"),
    include_str!("../../migrations/050_notice_requirements.sql"),
    include_str!("../../migrations/051_campus.sql"),
    include_str!("../../migrations/052_course_times.sql"),
    include_str!("../../migrations/053_overload_alerts.sql"),
    include_str!("../../migrations/054_cafeteria_menu.sql"),
    include_str!("../../migrations/055_device_sync.sql"),
    include_str!("../../migrations/056_reasoning_effort.sql"),
    include_str!("../../migrations/057_server_settings.sql"),
    include_str!("../../migrations/058_ai_jobs.sql"),
    include_str!("../../migrations/059_assistant_provider.sql"),
    include_str!("../../migrations/060_server_feed.sql"),
];

/// Applies Rhythm's pending migrations and, at schema 42, the planner's
/// (`planner::prepare`): its migrations and owner row are brought up to date
/// before 043 runs, or after Rhythm's own when the profile is already past 42.
fn migrate(
    connection: &mut Connection,
    version: i64,
    planner: &planner::PlannerPorts,
) -> Result<(), String> {
    let mut planner_ready = false;
    for (index, migration) in MIGRATIONS.iter().enumerate().skip(version as usize) {
        if index >= planner::PLANNER_AFTER && !planner_ready {
            planner::prepare(connection, planner)?;
            planner_ready = true;
        }
        let transaction = connection.transaction().map_err(|e| e.to_string())?;
        // 033 drops the remote engine's origin, the only pointer to its API key.
        if index == 32 {
            intelligence::clear_retired_remote_key(&transaction);
        }
        // 044 needs new ids and the owner's zone, which SQL has neither of.
        if index == 43 {
            calendar::move_todos_to_tasks(&transaction, planner)?;
        }
        transaction
            .execute_batch(migration)
            .map_err(|e| e.to_string())?;
        // Only a profile created by this open has never seen the setup flow.
        if version == 0 && index == 18 {
            transaction
                .execute("UPDATE settings SET onboarding_completed=0 WHERE id=1", [])
                .map_err(|e| e.to_string())?;
        }
        // A new profile starts blank: the user turns on each feature.
        if version == 0 && index == 19 {
            transaction
                .execute("UPDATE extension_preferences SET enabled=0", [])
                .map_err(|e| e.to_string())?;
        }
        transaction.commit().map_err(|e| e.to_string())?;
    }
    if !planner_ready {
        planner::prepare(connection, planner)?;
    }
    Ok(())
}

/// Whether the extension `id` is on; an extension never switched is off.
pub(crate) fn extension_enabled(connection: &Connection, id: &str) -> Result<bool, String> {
    connection
        .query_row(
            "SELECT enabled FROM extension_preferences WHERE extension_id=?1",
            [id],
            |r| r.get(0),
        )
        .or_else(|e| {
            if matches!(e, rusqlite::Error::QueryReturnedNoRows) {
                Ok(false)
            } else {
                Err(e)
            }
        })
        .map_err(|e| e.to_string())
}

/// The notification tokens an extension turned off no longer honors: a
/// notification it sent earlier must not navigate. The 알림·백그라운드
/// extension owns them all. Run in the transaction that turned it off, here
/// (`Store::set_enabled`) or by another device's choice (device sync).
pub(crate) fn clear_extension_tokens(connection: &Connection, id: &str) -> rusqlite::Result<()> {
    use crate::extensions::{CALENDAR, PLANNER, PROACTIVE, SEMESTER, STUDIUM};
    if matches!(id, STUDIUM | PROACTIVE) {
        connection.execute("DELETE FROM studium_alert_tokens", [])?;
    }
    if matches!(id, CALENDAR | PROACTIVE) {
        connection.execute("DELETE FROM calendar_reminder_tokens", [])?;
    }
    if matches!(id, PLANNER | PROACTIVE) {
        connection.execute("DELETE FROM planner_block_reminder_tokens", [])?;
        connection.execute("DELETE FROM planner_replan_alert_tokens", [])?;
    }
    if matches!(id, PLANNER | SEMESTER | PROACTIVE) {
        connection.execute("DELETE FROM planner_overload_alert_tokens", [])?;
    }
    Ok(())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    pub theme: String,
    pub energy_profile: String,
    pub interests: String,
    /// `12h` or `24h`; only changes how the UI shows times.
    pub clock_format: String,
    /// Months after publication when a notice moves to 휴지통; 0 never.
    pub auto_trash_months: u32,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            energy_profile: "balanced".into(),
            interests: String::new(),
            clock_format: "12h".into(),
            auto_trash_months: 0,
        }
    }
}
#[derive(Serialize)]
pub struct StorageInfo {
    pub path: String,
    pub bytes: u64,
    pub schema_version: i64,
}
pub struct Store {
    connection: Connection,
    path: PathBuf,
    /// Clock, ids and owner zone of the planner use-cases (`planner_read`/`planner_write`).
    planner: planner::PlannerPorts,
    /// The sync server's clock minus this device's, as the runner last
    /// measured it (0 before it has): the repair after a merge decides which
    /// blocks have started by the server's time (DECISIONS D72). In memory.
    device_sync_server_offset_ms: std::sync::atomic::AtomicI64,
}
impl Store {
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::open_with_ports(path, planner::PlannerPorts::system())
    }
    /// Opens the store with the planner's clock, ids and owner zone given.
    /// Order (PHASE2-PLAN §2.1): Rhythm 1–42, the planner's migrations, its
    /// owner and Inbox, Rhythm 43 and later. A newer Rhythm or planner schema
    /// is refused before anything is written. Device sync's change triggers
    /// are dropped before any migration and follow sync's state once the
    /// profile is current (`device_sync.rs`).
    pub(crate) fn open_with_ports(
        path: &Path,
        planner: planner::PlannerPorts,
    ) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut connection = Connection::open(path).map_err(|e| e.to_string())?;
        connection
            .busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|e| e.to_string())?;
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        if version > SCHEMA_VERSION {
            return Err(NEWER_SCHEMA.into());
        }
        let planner_pending = planner::check_schema(&connection)?;
        connection
            .execute_batch(&format!(
                "PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; \
                 PRAGMA journal_size_limit={WAL_SIZE_LIMIT};"
            ))
            .map_err(|e| e.to_string())?;
        // Migrations run as on a device with sync off; its triggers come
        // back once the profile is current.
        if version < SCHEMA_VERSION || planner_pending {
            device_sync::before_migrations(&connection)?;
        }
        migrate(&mut connection, version, &planner)?;
        let store = Self {
            connection,
            path: path.into(),
            planner,
            device_sync_server_offset_ms: std::sync::atomic::AtomicI64::new(0),
        };
        store.device_sync_open()?;
        store.reset_interrupted()?;
        store.reset_ai_interrupted()?;
        store.sweep_ai_runs();
        // A seat toast from an earlier process, including one that exited
        // without its shutdown cleanup, must not navigate this session.
        store.studium_alert_invalidate_tokens()?;
        store.calendar_reminder_invalidate_tokens()?;
        store.planner_block_reminder_invalidate_tokens()?;
        store.planner_replan_alert_invalidate_tokens()?;
        store.planner_overload_alert_invalidate_tokens()?;
        // The last process never closed its connection: what its log still
        // holds, and what the migrations wrote, goes into the database once.
        store.trim_wal();
        Ok(store)
    }
    /// Copies the write-ahead log into the database and cuts the file to
    /// zero bytes (`wal_checkpoint(TRUNCATE)`). The app never closes its
    /// connection (Tauri ends the process with `exit`, Android with
    /// `_exit`), so SQLite never removes the log itself: opening the store
    /// trims what the last process left, a feed file (a first sync writes the
    /// whole mirror in one transaction) trims what it wrote, and
    /// [`WAL_SIZE_LIMIT`] cuts the log back at the write after any other
    /// large one. This connection is the database's only one, so no reader
    /// holds the checkpoint back. Best effort: an untrimmed log stays valid,
    /// and the next open tries again.
    pub(crate) fn trim_wal(&self) {
        // The first column is 1 when another connection kept the checkpoint
        // from finishing within the busy timeout.
        match self
            .connection
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                r.get::<_, i64>(0)
            }) {
            Ok(0) => {}
            Ok(_) => eprintln!(
                "Storage: the write-ahead log was not trimmed: another connection holds it"
            ),
            Err(error) => eprintln!("Storage: the write-ahead log was not trimmed: {error}"),
        }
    }
    pub fn settings(&self) -> Result<Settings, String> {
        self.connection
            .query_row(
                "SELECT theme,energy_profile,interests,clock_format,auto_trash_months FROM settings WHERE id=1",
                [],
                |r| {
                    Ok(Settings {
                        theme: r.get(0)?,
                        energy_profile: r.get(1)?,
                        interests: r.get(2)?,
                        clock_format: r.get(3)?,
                        auto_trash_months: r.get(4)?,
                    })
                },
            )
            .map_err(|e| e.to_string())
    }
    pub fn save(&self, s: &Settings) -> Result<(), String> {
        if !["system", "light", "dark"].contains(&s.theme.as_str())
            || !["eco", "balanced", "performance"].contains(&s.energy_profile.as_str())
            || s.interests.chars().count() > 4000
            || !["12h", "24h"].contains(&s.clock_format.as_str())
            || !trash::AUTO_TRASH_MONTHS.contains(&s.auto_trash_months)
        {
            return Err("설정값을 확인해 주세요.".into());
        }
        self.connection
            .execute(
                "UPDATE settings SET theme=?1,energy_profile=?2,interests=?3,clock_format=?4,auto_trash_months=?5 WHERE id=1",
                params![
                    s.theme,
                    s.energy_profile,
                    s.interests,
                    s.clock_format,
                    s.auto_trash_months
                ],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    pub fn update_check_enabled(&self) -> Result<bool, String> {
        self.connection
            .query_row("SELECT update_check FROM settings WHERE id=1", [], |r| {
                r.get(0)
            })
            .map_err(|e| e.to_string())
    }
    pub fn set_update_check(&self, enabled: bool) -> Result<(), String> {
        self.connection
            .execute("UPDATE settings SET update_check=?1 WHERE id=1", [enabled])
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    pub fn onboarding_completed(&self) -> Result<bool, String> {
        self.connection
            .query_row(
                "SELECT onboarding_completed FROM settings WHERE id=1",
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())
    }
    pub fn complete_onboarding(&self) -> Result<(), String> {
        self.connection
            .execute("UPDATE settings SET onboarding_completed=1 WHERE id=1", [])
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    /// Whether automatic checks are on and the last successful one is at least
    /// a day old. A timestamp in the future (the clock moved back) is also due,
    /// so a clock change cannot postpone checks indefinitely.
    pub fn update_check_due(&self) -> Result<bool, String> {
        self.connection
            .query_row(
                "SELECT update_check=1 AND (update_checked_at IS NULL
                   OR update_checked_at<=strftime('%Y-%m-%dT%H:%M:%fZ','now','-1 day')
                   OR update_checked_at>strftime('%Y-%m-%dT%H:%M:%fZ','now'))
                 FROM settings WHERE id=1",
                [],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())
    }
    pub fn record_update_check(&self) -> Result<(), String> {
        self.connection
            .execute(
                "UPDATE settings SET update_checked_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=1",
                [],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    pub fn enabled(&self, id: &str) -> Result<bool, String> {
        extension_enabled(&self.connection, id)
    }
    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), String> {
        let transaction = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        transaction.execute("INSERT INTO extension_preferences(extension_id,enabled) VALUES(?1,?2) ON CONFLICT(extension_id) DO UPDATE SET enabled=excluded.enabled",params![id,enabled]).map_err(|e|e.to_string())?;
        if !enabled {
            clear_extension_tokens(&transaction, id).map_err(|e| e.to_string())?;
        }
        transaction.commit().map_err(|e| e.to_string())
    }
    pub fn info(&self) -> Result<StorageInfo, String> {
        let bytes = std::fs::metadata(&self.path)
            .map_err(|e| e.to_string())?
            .len()
            + std::fs::metadata(format!("{}-wal", self.path.display()))
                .map(|m| m.len())
                .unwrap_or(0);
        Ok(StorageInfo {
            path: self.path.display().to_string(),
            bytes,
            schema_version: self
                .connection
                .query_row("PRAGMA user_version", [], |row| row.get(0))
                .map_err(|e| e.to_string())?,
        })
    }
    pub(crate) fn backup_to(&self, destination: &Path) -> Result<(), String> {
        let mut target = Connection::open(destination).map_err(|e| e.to_string())?;
        let backup = rusqlite::backup::Backup::new(&self.connection, &mut target)
            .map_err(|e| e.to_string())?;
        // The caller holds the only connection's mutex, so no writer can run
        // between steps; pausing would only extend the time the store is locked.
        backup
            .run_to_completion(i32::MAX, std::time::Duration::ZERO, None)
            .map_err(|e| e.to_string())?;
        drop(backup);
        target
            .execute_batch("PRAGMA journal_mode=DELETE;")
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    pub(crate) fn backup_summary(&self) -> Result<(i64, u64), String> {
        let schema = self
            .connection
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        let documents = self
            .connection
            .query_row("SELECT COUNT(*) FROM documents", [], |r| r.get::<_, i64>(0))
            .map_err(|e| e.to_string())? as u64;
        Ok((schema, documents))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migration_and_restart_preserve_preferences() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rhythm.db");
        {
            let db = Store::open(&path).unwrap();
            db.save(&Settings {
                theme: "dark".into(),
                energy_profile: "eco".into(),
                interests: "보안, 장학금".into(),
                clock_format: "24h".into(),
                auto_trash_months: 6,
            })
            .unwrap();
            db.set_enabled("sogang_notices", true).unwrap();
            db.set_enabled("sogang_notices", false).unwrap();
        }
        let db = Store::open(&path).unwrap();
        assert_eq!(db.settings().unwrap().theme, "dark");
        assert_eq!(db.settings().unwrap().energy_profile, "eco");
        assert_eq!(db.settings().unwrap().interests, "보안, 장학금");
        assert_eq!(db.settings().unwrap().clock_format, "24h");
        assert_eq!(db.settings().unwrap().auto_trash_months, 6);
        assert!(!db.enabled("sogang_notices").unwrap());
        assert!(db
            .connection
            .query_row("SELECT sqlite_compileoption_used('ENABLE_FTS5')", [], |r| r
                .get::<_, bool>(0))
            .unwrap());
    }
    #[test]
    fn online_backup_contains_committed_wal_state() {
        let directory = tempfile::tempdir().unwrap();
        let live = directory.path().join("live.db");
        let snapshot = directory.path().join("snapshot.db");
        let store = Store::open(&live).unwrap();
        store
            .save(&Settings {
                theme: "dark".into(),
                energy_profile: "eco".into(),
                interests: "보안".into(),
                ..Settings::default()
            })
            .unwrap();
        store.backup_to(&snapshot).unwrap();
        let copy = Connection::open(&snapshot).unwrap();
        let settings = copy
            .query_row(
                "SELECT theme,energy_profile,interests FROM settings WHERE id=1",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(settings, ("dark".into(), "eco".into(), "보안".into()));
    }
    #[test]
    fn invalid_settings_do_not_change_storage() {
        let dir = tempfile::tempdir().unwrap();
        let db = Store::open(&dir.path().join("db")).unwrap();
        let mut s = db.settings().unwrap();
        s.theme = "invalid".into();
        assert!(db.save(&s).is_err());
        assert_eq!(db.settings().unwrap().theme, "system");
        let mut s = db.settings().unwrap();
        s.clock_format = "12".into();
        assert!(db.save(&s).is_err());
        assert_eq!(db.settings().unwrap().clock_format, "12h");
        for months in [2, 36] {
            let mut s = db.settings().unwrap();
            s.auto_trash_months = months;
            assert!(db.save(&s).is_err());
        }
        assert_eq!(db.settings().unwrap().auto_trash_months, 0);
    }
    #[test]
    fn schema_twenty_five_upgrade_keeps_settings_and_never_trashes_by_itself() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        Store::open(&path)
            .unwrap()
            .connection
            .execute_batch(
                &format!("{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_DEVICE_SYNC}{UNDO_CAFETERIA}{UNDO_OVERLOAD_ALERTS}{UNDO_COURSE_TIMES}{UNDO_CAMPUS}{UNDO_NOTICE_REQUIREMENTS}{UNDO_SEMESTER}{UNDO_STUDIUM_FOCUS}{UNDO_REPLAN_ALERTS}{UNDO_ASSISTANT}{UNDO_BLOCK_REMINDERS}{UNDO_TODO_TASKS}{UNDO_KNOWN_BOARDS}{UNDO_PREVIOUS_MANIFEST}{UNDO_BODY_HASH}{UNDO_FEED_SYNC}{UNDO_FEED}{UNDO_REMINDERS}{UNDO_DATES}{UNDO_TODO_DOCUMENT}{UNDO_MINI_GEOMETRY}{UNDO_ALERTS}{UNDO_FAVORITES}{UNDO_INTERVAL}{UNDO_AUTO_TRASH}
                 UPDATE settings SET theme='dark',clock_format='24h';
                 PRAGMA user_version=25;"),
            )
            .unwrap();
        let db = Store::open(&path).unwrap();
        assert_eq!(db.info().unwrap().schema_version, SCHEMA_VERSION);
        let settings = db.settings().unwrap();
        assert_eq!(
            (
                settings.theme.as_str(),
                settings.clock_format.as_str(),
                settings.auto_trash_months
            ),
            ("dark", "24h", 0)
        );
    }
    #[test]
    fn failed_auto_trash_migration_keeps_schema_twenty_five() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        // The column survives the downgrade, so the 026 ALTER fails mid-open.
        Store::open(&path)
            .unwrap()
            .connection
            .execute_batch("UPDATE settings SET auto_trash_months=3; PRAGMA user_version=25;")
            .unwrap();
        assert!(Store::open(&path).is_err());
        let connection = Connection::open(&path).unwrap();
        let (version, months): (i64, u32) = connection
            .query_row(
                "SELECT (SELECT user_version FROM pragma_user_version),auto_trash_months FROM settings",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!((version, months), (25, 3));
    }
    #[test]
    fn a_new_profile_shows_twelve_hour_times() {
        let dir = tempfile::tempdir().unwrap();
        let db = Store::open(&dir.path().join("db")).unwrap();
        assert_eq!(db.settings().unwrap().clock_format, "12h");
    }
    #[test]
    fn update_checks_default_on_and_persist_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        {
            let db = Store::open(&path).unwrap();
            assert!(db.update_check_enabled().unwrap());
            assert!(db.update_check_due().unwrap());
            db.set_update_check(false).unwrap();
            assert!(!db.update_check_due().unwrap());
        }
        let db = Store::open(&path).unwrap();
        assert!(!db.update_check_enabled().unwrap());
        db.set_update_check(true).unwrap();
        assert!(Store::open(&path).unwrap().update_check_enabled().unwrap());
    }
    #[test]
    fn a_new_profile_needs_setup_once_and_keeps_completion_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        {
            let db = Store::open(&path).unwrap();
            assert!(!db.onboarding_completed().unwrap());
        }
        let db = Store::open(&path).unwrap();
        assert!(!db.onboarding_completed().unwrap());
        db.complete_onboarding().unwrap();
        db.complete_onboarding().unwrap();
        assert!(Store::open(&path).unwrap().onboarding_completed().unwrap());
    }
    #[test]
    fn schema_eighteen_upgrade_marks_setup_completed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        {
            let connection = Connection::open(&path).unwrap();
            for migration in &MIGRATIONS[..18] {
                connection.execute_batch(migration).unwrap();
            }
            connection
                .execute_batch("UPDATE settings SET theme='dark',update_check=0")
                .unwrap();
        }
        let db = Store::open(&path).unwrap();
        assert_eq!(db.info().unwrap().schema_version, SCHEMA_VERSION);
        assert!(db.onboarding_completed().unwrap());
        assert_eq!(db.settings().unwrap().theme, "dark");
        assert!(!db.update_check_enabled().unwrap());
    }
    #[test]
    fn schema_nineteen_upgrade_keeps_the_features_a_profile_had() {
        // (notices enabled, cybercampus subscribed) -> cybercampus extension
        for (notices, subscribed, cybercampus) in [
            (true, true, true),
            (true, false, false),
            (false, true, false),
            (false, false, false),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("db");
            {
                let mut connection = Connection::open(&path).unwrap();
                migrate(&mut connection, 0, &planner::PlannerPorts::system()).unwrap();
                // Rebuild a schema-19 profile: drop what 020 added.
                connection
                    .execute_batch(&format!(
                        "DELETE FROM extension_preferences;
                         INSERT INTO extension_preferences VALUES('sogang_notices',{notices});
                         INSERT INTO sources(id,name,organization,description,url,family,supported,subscribed)
                           VALUES('cybercampus','사이버캠퍼스','서강대학교','','https://eclass.sogang.ac.kr/','cybercampus',1,{subscribed}),
                                 ('sogang-academic','학사','서강대학교','','https://www.sogang.ac.kr/','sogang',1,1);
                         INSERT INTO source_extensions VALUES('cybercampus','sogang_notices'),('sogang-academic','sogang_notices');
                         {UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_GROUPS}{UNDO_DEVICE_SYNC}{UNDO_CAFETERIA}{UNDO_OVERLOAD_ALERTS}{UNDO_COURSE_TIMES}{UNDO_CAMPUS}{UNDO_NOTICE_REQUIREMENTS}{UNDO_SEMESTER}{UNDO_STUDIUM_FOCUS}{UNDO_REPLAN_ALERTS}{UNDO_ASSISTANT}{UNDO_BLOCK_REMINDERS}{UNDO_TODO_TASKS}{UNDO_KNOWN_BOARDS}{UNDO_PREVIOUS_MANIFEST}{UNDO_BODY_HASH}{UNDO_FEED_SYNC}{UNDO_FEED}{UNDO_REMINDERS}{UNDO_DATES}{UNDO_TODOS}{UNDO_MINI_GEOMETRY}{UNDO_ALERTS}{UNDO_FAVORITES}{UNDO_STUDIUM}{UNDO_CLOCK}{UNDO_TRASH}{UNDO_AUTO_TRASH}
                         PRAGMA user_version=19;",
                        notices = notices as i32,
                        subscribed = subscribed as i32,
                    ))
                    .unwrap();
            }
            let db = Store::open(&path).unwrap();
            assert_eq!(db.info().unwrap().schema_version, SCHEMA_VERSION);
            assert_eq!(db.enabled("sogang_notices").unwrap(), notices);
            assert_eq!(db.enabled("cybercampus").unwrap(), cybercampus);
            for id in [
                "search",
                "saved",
                "recommendations",
                "week",
                "ai",
                "proactive",
            ] {
                assert!(db.enabled(id).unwrap(), "{id}");
            }
            let owner: String = db
                .connection
                .query_row(
                    "SELECT extension_id FROM source_extensions WHERE source_id='cybercampus'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(owner, "cybercampus");
        }
    }
    #[test]
    fn schema_twenty_three_upgrade_keeps_settings_and_shows_twelve_hour_times() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        Store::open(&path)
            .unwrap()
            .connection
            .execute_batch(
                &format!("{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_DEVICE_SYNC}{UNDO_CAFETERIA}{UNDO_OVERLOAD_ALERTS}{UNDO_COURSE_TIMES}{UNDO_CAMPUS}{UNDO_NOTICE_REQUIREMENTS}{UNDO_SEMESTER}{UNDO_STUDIUM_FOCUS}{UNDO_REPLAN_ALERTS}{UNDO_ASSISTANT}{UNDO_BLOCK_REMINDERS}{UNDO_TODO_TASKS}{UNDO_KNOWN_BOARDS}{UNDO_PREVIOUS_MANIFEST}{UNDO_BODY_HASH}{UNDO_FEED_SYNC}{UNDO_FEED}{UNDO_REMINDERS}{UNDO_DATES}{UNDO_TODO_DOCUMENT}{UNDO_MINI_GEOMETRY}{UNDO_ALERTS}{UNDO_FAVORITES}{UNDO_INTERVAL}{UNDO_CLOCK}{UNDO_TRASH}{UNDO_AUTO_TRASH}
                 UPDATE settings SET theme='dark',energy_profile='eco',interests='장학금';
                 PRAGMA user_version=23;"),
            )
            .unwrap();
        let db = Store::open(&path).unwrap();
        assert_eq!(db.info().unwrap().schema_version, SCHEMA_VERSION);
        let settings = db.settings().unwrap();
        assert_eq!(
            (
                settings.theme.as_str(),
                settings.energy_profile.as_str(),
                settings.interests.as_str(),
                settings.clock_format.as_str()
            ),
            ("dark", "eco", "장학금", "12h")
        );
    }
    #[test]
    fn failed_clock_format_migration_keeps_schema_twenty_three() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        // The column survives the downgrade, so the 024 ALTER fails mid-open.
        Store::open(&path)
            .unwrap()
            .connection
            .execute_batch(
                "UPDATE settings SET theme='dark',clock_format='24h'; PRAGMA user_version=23;",
            )
            .unwrap();
        assert!(Store::open(&path).is_err());
        let connection = Connection::open(&path).unwrap();
        let (version, theme, clock): (i64, String, String) = connection
            .query_row(
                "SELECT (SELECT user_version FROM pragma_user_version),theme,clock_format FROM settings",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            (version, theme.as_str(), clock.as_str()),
            (23, "dark", "24h")
        );
    }
    #[test]
    fn schema_twenty_one_upgrade_adds_calendar_off_and_keeps_extensions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        {
            let db = Store::open(&path).unwrap();
            db.set_enabled("week", true).unwrap();
            db.set_enabled("search", true).unwrap();
            db.connection
                .execute_batch(
                    &format!("{UNDO_SERVER_FEED}{UNDO_PROVIDER}{UNDO_AI_JOBS}{UNDO_SERVER_SETTINGS}{UNDO_DEVICE_SYNC}{UNDO_CAFETERIA}{UNDO_OVERLOAD_ALERTS}{UNDO_COURSE_TIMES}{UNDO_CAMPUS}{UNDO_NOTICE_REQUIREMENTS}{UNDO_SEMESTER}{UNDO_STUDIUM_FOCUS}{UNDO_REPLAN_ALERTS}{UNDO_ASSISTANT}{UNDO_BLOCK_REMINDERS}{UNDO_TODO_TASKS}{UNDO_KNOWN_BOARDS}{UNDO_PREVIOUS_MANIFEST}{UNDO_BODY_HASH}{UNDO_FEED_SYNC}{UNDO_FEED}{UNDO_REMINDERS}{UNDO_DATES}{UNDO_TODOS}{UNDO_MINI_GEOMETRY}{UNDO_ALERTS}{UNDO_FAVORITES}{UNDO_STUDIUM}{UNDO_CLOCK}{UNDO_TRASH}{UNDO_AUTO_TRASH}
                     DELETE FROM extension_preferences WHERE extension_id='calendar';
                     PRAGMA user_version=21;"),
                )
                .unwrap();
        }
        let db = Store::open(&path).unwrap();
        assert_eq!(db.info().unwrap().schema_version, SCHEMA_VERSION);
        assert!(db.enabled("week").unwrap() && db.enabled("search").unwrap());
        assert!(!db.enabled("ai").unwrap());
        assert!(!db.enabled("calendar").unwrap());
        assert!(db
            .calendar_todos("2026-11-01", "2026-11-30")
            .unwrap()
            .is_empty());
    }
    #[test]
    fn new_profile_starts_with_every_extension_off() {
        let dir = tempfile::tempdir().unwrap();
        let db = Store::open(&dir.path().join("db")).unwrap();
        let enabled: i64 = db
            .connection
            .query_row(
                "SELECT COUNT(*) FROM extension_preferences WHERE enabled=1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(enabled, 0);
        assert!(!db.enabled("search").unwrap());
    }
    #[test]
    fn schema_nine_upgrade_keeps_settings_and_enables_update_checks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        {
            let connection = Connection::open(&path).unwrap();
            for migration in &MIGRATIONS[..9] {
                connection.execute_batch(migration).unwrap();
            }
            connection
                .execute_batch(
                    "UPDATE settings SET theme='dark',energy_profile='eco',interests='장학금'",
                )
                .unwrap();
        }
        let db = Store::open(&path).unwrap();
        assert_eq!(db.info().unwrap().schema_version, SCHEMA_VERSION);
        let settings = db.settings().unwrap();
        assert_eq!(
            (
                settings.theme.as_str(),
                settings.energy_profile.as_str(),
                settings.interests.as_str()
            ),
            ("dark", "eco", "장학금")
        );
        assert!(db.update_check_enabled().unwrap());
        assert!(db.update_check_due().unwrap());
    }
    #[test]
    fn update_check_is_due_daily_and_after_a_clock_change() {
        let dir = tempfile::tempdir().unwrap();
        let db = Store::open(&dir.path().join("db")).unwrap();
        db.record_update_check().unwrap();
        assert!(!db.update_check_due().unwrap());
        let set = |at: &str| {
            db.connection
                .execute(
                    &format!("UPDATE settings SET update_checked_at=strftime('%Y-%m-%dT%H:%M:%fZ','now','{at}')"),
                    [],
                )
                .unwrap();
        };
        set("-23 hours");
        assert!(!db.update_check_due().unwrap());
        set("-25 hours");
        assert!(db.update_check_due().unwrap());
        set("+2 hours");
        assert!(db.update_check_due().unwrap());
    }
    #[test]
    fn future_schema_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db");
        Connection::open(&path)
            .unwrap()
            .execute_batch("PRAGMA user_version=99")
            .unwrap();
        assert!(Store::open(&path).is_err());
    }
}
