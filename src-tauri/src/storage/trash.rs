//! 휴지통. A trashed notice keeps all its content, state and AI results until
//! the user deletes it permanently; only then is the document removed and its
//! `(source_id, external_id)` recorded so no sync archives it again.
use super::Store;
use ohmydate_app::{tasks, Unit};
use ohmydate_domain::{TaskOrigin, TaskOriginKind, TaskPatch};
use rusqlite::params_from_iter;

/// SQL condition, for a query whose documents are aliased `d`, that keeps only
/// notices outside 휴지통.
pub(crate) const NOT_TRASHED: &str =
    "NOT EXISTS(SELECT 1 FROM trashed_documents trash WHERE trash.document_id=d.id)";
/// Choices for moving old notices to 휴지통 automatically, in months; 0 never.
pub(crate) const AUTO_TRASH_MONTHS: [u32; 6] = [0, 1, 3, 6, 12, 24];
/// One list selection; a page holds at most 100 notices.
const MAX_SELECTION: usize = 200;

fn planner_message(error: ohmydate_app::AppError) -> String {
    crate::planner::error::PlannerError::from(error).message
}
fn placeholders(count: usize) -> String {
    vec!["?"; count].join(",")
}
fn selection(ids: &[i64]) -> Result<(), String> {
    if ids.is_empty() || ids.len() > MAX_SELECTION || ids.iter().any(|id| *id <= 0) {
        return Err("선택한 공지를 확인해 주세요.".into());
    }
    Ok(())
}

impl Store {
    /// Moves notices to 휴지통. Already trashed notices keep their original time.
    pub(crate) fn trash_documents(&self, ids: &[i64]) -> Result<(), String> {
        selection(ids)?;
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let found: i64 = tx
            .query_row(
                &format!(
                    "SELECT COUNT(*) FROM documents WHERE id IN ({})",
                    placeholders(ids.len())
                ),
                params_from_iter(ids),
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())?;
        let mut unique = ids.to_vec();
        unique.sort_unstable();
        unique.dedup();
        if found != unique.len() as i64 {
            return Err("보관된 공지를 찾을 수 없습니다.".into());
        }
        tx.execute(
            &format!(
                "INSERT OR IGNORE INTO trashed_documents(document_id) SELECT id FROM documents WHERE id IN ({})",
                placeholders(ids.len())
            ),
            params_from_iter(ids),
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        // Saved or interested notices in 휴지통 no longer teach topics.
        self.recompute_learned()
    }
    pub(crate) fn restore_documents(&self, ids: &[i64]) -> Result<(), String> {
        selection(ids)?;
        self.connection
            .execute(
                &format!(
                    "DELETE FROM trashed_documents WHERE document_id IN ({})",
                    placeholders(ids.len())
                ),
                params_from_iter(ids),
            )
            .map_err(|e| e.to_string())?;
        self.recompute_learned()
    }
    /// Permanently deletes the given trashed notices, or all of 휴지통 when
    /// `ids` is `None`, and in the same transaction clears the origin of
    /// every task made from them (through the planner, so their version and
    /// update time move). Returns the downloaded files no remaining resource
    /// uses; the caller removes them after the store lock is released.
    pub(crate) fn purge_trashed(&self, ids: Option<&[i64]>) -> Result<Vec<String>, String> {
        if let Some(ids) = ids {
            selection(ids)?;
        }
        let tx = self
            .connection
            .unchecked_transaction()
            .map_err(|e| e.to_string())?;
        let targets: Vec<i64> = match ids {
            Some(ids) => {
                let mut statement = tx
                    .prepare(&format!(
                        "SELECT document_id FROM trashed_documents WHERE document_id IN ({})",
                        placeholders(ids.len())
                    ))
                    .map_err(|e| e.to_string())?;
                let rows = statement
                    .query_map(params_from_iter(ids), |row| row.get(0))
                    .map_err(|e| e.to_string())?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| e.to_string())?;
                let mut unique = ids.to_vec();
                unique.sort_unstable();
                unique.dedup();
                if rows.len() != unique.len() {
                    return Err("휴지통에 있는 공지만 영구 삭제할 수 있습니다.".into());
                }
                rows
            }
            None => {
                let mut statement = tx
                    .prepare("SELECT document_id FROM trashed_documents")
                    .map_err(|e| e.to_string())?;
                let rows = statement
                    .query_map([], |row| row.get(0))
                    .map_err(|e| e.to_string())?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| e.to_string())?;
                rows
            }
        };
        if targets.is_empty() {
            return Ok(Vec::new());
        }
        let list = placeholders(targets.len());
        let paths: Vec<String> = {
            let mut statement = tx
                .prepare(&format!(
                    "SELECT DISTINCT local_path FROM resources WHERE document_id IN ({list}) AND local_path IS NOT NULL"
                ))
                .map_err(|e| e.to_string())?;
            let rows = statement
                .query_map(params_from_iter(&targets), |row| row.get(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            rows
        };
        tx.execute(
            &format!(
                "INSERT OR IGNORE INTO deleted_notices(source_id,external_id)
                 SELECT source_id,external_id FROM documents WHERE id IN ({list})"
            ),
            params_from_iter(&targets),
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            &format!(
                "DELETE FROM skipped_articles WHERE EXISTS(
                   SELECT 1 FROM documents d WHERE d.id IN ({list})
                     AND d.source_id=skipped_articles.source_id AND d.external_id=skipped_articles.external_id)"
            ),
            params_from_iter(&targets),
        )
        .map_err(|e| e.to_string())?;
        let keys: Vec<(String, String)> = {
            let mut statement = tx
                .prepare(&format!(
                    "SELECT source_id,external_id FROM documents WHERE id IN ({list})"
                ))
                .map_err(|e| e.to_string())?;
            let rows = statement
                .query_map(params_from_iter(&targets), |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .map_err(|e| e.to_string())?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?;
            rows
        };
        let unit = Unit {
            connection: &tx,
            clock: self.planner.clock.as_ref(),
            ids: self.planner.ids.as_ref(),
        };
        for (source, external) in keys {
            let origin = TaskOrigin {
                kind: TaskOriginKind::Notice,
                reference: vec![source, external],
            };
            let unlink = TaskPatch {
                origin: Some(None),
                ..TaskPatch::default()
            };
            for task in tasks::list_by_origin(&unit, &origin).map_err(planner_message)? {
                tasks::update(&unit, &task.id, &unlink, task.version).map_err(planner_message)?;
            }
        }
        tx.execute(
            &format!("DELETE FROM documents WHERE id IN ({list})"),
            params_from_iter(&targets),
        )
        .map_err(|e| e.to_string())?;
        // Files are content-addressed, so another notice may share one.
        let mut orphaned = Vec::new();
        for path in paths {
            let used: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM resources WHERE local_path=?1)",
                    [&path],
                    |row| row.get(0),
                )
                .map_err(|e| e.to_string())?;
            if !used {
                orphaned.push(path);
            }
        }
        tx.commit().map_err(|e| e.to_string())?;
        self.recompute_learned()?;
        Ok(orphaned)
    }
    /// Moves notices published more than the chosen number of months ago to
    /// 휴지통. `published_at` is a Korean calendar date, so the cutoff is too.
    /// Saved notices stay, and a notice without a date is never treated as old.
    /// Returns how many notices moved.
    pub(crate) fn auto_trash_old(&self) -> Result<usize, String> {
        let moved = self
            .connection
            .execute(
                &format!(
                    "INSERT INTO trashed_documents(document_id)
                     SELECT d.id FROM documents d, settings s
                     WHERE s.id=1 AND s.auto_trash_months>0
                       AND d.published_at GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]*'
                       AND d.published_at<date('now','+9 hours','-'||s.auto_trash_months||' months')
                       AND NOT EXISTS(SELECT 1 FROM document_state st WHERE st.document_id=d.id AND st.saved=1)
                       AND {NOT_TRASHED}"
                ),
                [],
            )
            .map_err(|e| e.to_string())?;
        if moved > 0 {
            self.recompute_learned()?;
        }
        Ok(moved)
    }
    /// Whether the user permanently deleted this notice.
    pub(crate) fn notice_deleted(&self, source: &str, external: &str) -> Result<bool, String> {
        self.connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM deleted_notices WHERE source_id=?1 AND external_id=?2)",
                [source, external],
                |row| row.get(0),
            )
            .map_err(|e| e.to_string())
    }
}
