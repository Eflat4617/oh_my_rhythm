//! What a server's core reads to announce new 사이버캠퍼스 items to the
//! account's phones (PHASE8-PLAN §2.1, §2.6; `headless/alerts.rs`): the
//! natural keys of its notices, which a phone's copy shares, and its
//! 과제·마감 before and after a fetch.
use std::collections::{HashMap, HashSet};

use rusqlite::params_from_iter;

use super::Store;

/// One 과제·마감 item's key: course, eClass category and item id.
pub(crate) type TaskKey = (String, String, String);

/// A 과제·마감 item with its course's name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CourseTask {
    pub key: TaskKey,
    /// The site's own word for it: `과제`, `퀴즈` …
    pub label: String,
    pub title: String,
    pub course: String,
}

impl Store {
    /// The keys of every 과제·마감 item now.
    pub(crate) fn server_task_keys(&self) -> Result<HashSet<TaskKey>, String> {
        let mut statement = self
            .connection
            .prepare("SELECT course_key,category,item_id FROM cybercampus_tasks")
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .map_err(|e| e.to_string())?;
        rows.collect::<rusqlite::Result<HashSet<_>>>()
            .map_err(|e| e.to_string())
    }

    /// The 과제·마감 items not in `before`, in the order eClass listed them
    /// (course, then category and item).
    pub(crate) fn server_tasks_since(
        &self,
        before: &HashSet<TaskKey>,
    ) -> Result<Vec<CourseTask>, String> {
        let mut statement = self
            .connection
            .prepare(
                "SELECT t.course_key,t.category,t.item_id,t.label,t.title,c.name
                 FROM cybercampus_tasks t
                 JOIN cybercampus_courses c ON c.course_key=t.course_key
                 ORDER BY c.name,t.course_key,t.category,t.item_id",
            )
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok(CourseTask {
                    key: (row.get(0)?, row.get(1)?, row.get(2)?),
                    label: row.get(3)?,
                    title: row.get(4)?,
                    course: row.get(5)?,
                })
            })
            .map_err(|e| e.to_string())?;
        let mut tasks = Vec::new();
        for task in rows {
            let task = task.map_err(|e| e.to_string())?;
            if !before.contains(&task.key) {
                tasks.push(task);
            }
        }
        Ok(tasks)
    }

    /// Each document's source and external id: the key a device's copy of
    /// the notice shares (`course_notice`).
    pub(crate) fn server_document_keys(
        &self,
        ids: &[i64],
    ) -> Result<HashMap<i64, (String, String)>, String> {
        let mut keys = HashMap::new();
        for chunk in ids.chunks(500) {
            let marks = vec!["?"; chunk.len()].join(",");
            let mut statement = self
                .connection
                .prepare(&format!(
                    "SELECT id,source_id,external_id FROM documents WHERE id IN ({marks})"
                ))
                .map_err(|e| e.to_string())?;
            let rows = statement
                .query_map(params_from_iter(chunk), |row| {
                    Ok((row.get::<_, i64>(0)?, (row.get(1)?, row.get(2)?)))
                })
                .map_err(|e| e.to_string())?;
            for row in rows {
                let (id, key) = row.map_err(|e| e.to_string())?;
                keys.insert(id, key);
            }
        }
        Ok(keys)
    }
}
