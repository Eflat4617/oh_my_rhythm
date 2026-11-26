//! The conflict log on this device (PHASE5-PLAN §2.2, §2.7; docs/SYNC.md
//! "Conflicts"): the values this device lost when it merged with the server,
//! and 내 값으로 되돌리기, which makes a lost value this device's again as a
//! new local change that the next round pushes.
//!
//! A value that lost to the server's is put back field by field, through the
//! record type's own write (with Rhythm's effects), with its counter raised
//! as any edit raises it, so an approval prepared against the merged record
//! is refused. Fields one CHECK ties together (DECISIONS D56) go back
//! together. A whole record a deletion beat is never brought back: deletions
//! are final (D51, I5). The change is checked like a round's apply (foreign
//! keys, the planner's invariants) and refused whole when it would break
//! them, or when the planner's repair would take it back at the next round
//! (a value a repair gave, such as a block of a finished task superseded,
//! DECISIONS D29).
use std::collections::BTreeSet;

use ohmydate_app::sync_repair::{self, Round, RowKey};
use ohmydate_app::Unit;
use rhythm_device_sync::{Body, Policy, RecordKey, State};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::Value;

use super::records::{kind, Kind, RecordError};
use super::round::check_rules;

/// The entries the list reads at first, newest first; the person asks for
/// more 200 at a time (the log keeps every entry not reverted for 30 days,
/// however many one round logs).
pub(crate) const LISTED: u32 = 200;
/// The most entries one read lists.
const LISTED_AT_MOST: u32 = 20_000;
const TITLE_CHARS: usize = 80;

/// One value this device lost.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct DeviceSyncConflict {
    pub(crate) id: i64,
    /// The record type, as the wire names it (`task`, `notice_state`, …).
    pub(crate) kind: String,
    /// What the record is, in Korean.
    pub(crate) label: &'static str,
    /// The record's title or name as this device holds it now, if it has
    /// one.
    pub(crate) title: Option<String>,
    pub(crate) key: Vec<String>,
    /// The field; null when another device's deletion won over this
    /// device's whole record.
    pub(crate) field: Option<String>,
    /// This device's value (or body) that lost; null when it had none.
    pub(crate) mine: Option<Value>,
    /// The value kept; null when the record was deleted or had none.
    pub(crate) kept: Option<Value>,
    /// When the round logged it (UTC).
    pub(crate) at: String,
    pub(crate) reverted_at: Option<String>,
    /// 내 값으로 되돌리기 applies: a field's value, not reverted yet, of a
    /// record still on this device.
    pub(crate) revertible: bool,
}

/// What a record type is, for the person.
pub(crate) fn label(kind: &str) -> &'static str {
    match kind {
        "project" => "폴더",
        "task" => "할 일",
        "task_step" => "할 일 단계",
        "task_dependency" => "할 일 순서",
        "goal" => "목표",
        "term" => "학기",
        "commitment_event" => "약속",
        "calendar_day_event" => "종일 일정",
        "intake_session" | "intake_answer" => "계획 세우기",
        "estimate" | "estimation_feedback" => "예상 시간",
        "plan" | "plan_version" => "계획",
        "plan_candidate" => "일정안",
        "schedule_block" | "schedule_approval" => "블록",
        "today_proposal" => "오늘 제안",
        "replan_proposal" | "replan_suppression" => "다시 맞추기",
        "work_session" => "집중",
        "task_completion_review" => "집중 회고",
        "context_document" => "노트",
        "document_link" => "노트 연결",
        "note_ai_usage" | "agent_run" | "agent_proposal" | "llm_spend" => "AI 기록",
        "task_template" | "task_type_fingerprint" => "틀",
        "audit_event" => "변경 기록",
        "owner" => "계획 설정",
        "availability" => "가용 시간",
        "notice_state" => "공지 상태",
        "deleted_notice" => "지운 공지",
        "settings" => "앱 설정",
        "extension" => "확장 기능",
        "board" | "board_group" => "게시판",
        "profile" => "프로필",
        "interest" => "관심사",
        "hidden_topic" => "숨긴 주제",
        "course" => "강좌",
        "course_task" => "과제",
        "studium" | "studium_room" | "studium_seat" | "studium_alert" => "열람실 설정",
        "assistant_settings" => "AI 도우미 설정",
        "semester_settings" => "학기 설정",
        "campus_settings" => "생활 정보 설정",
        _ => "자료",
    }
}

fn title(body: &Body) -> Option<String> {
    let fields = body.fields();
    ["title", "name", "normalized"].iter().find_map(|field| {
        fields
            .get(*field)
            .and_then(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .map(|text| text.chars().take(TITLE_CHARS).collect())
    })
}

fn json(text: Option<String>) -> Option<Value> {
    text.and_then(|text| serde_json::from_str(&text).ok())
}

/// The newest `limit` entries of the log (at least one, at most
/// 20 000), newest first.
pub(crate) fn list(
    connection: &Connection,
    limit: u32,
) -> Result<Vec<DeviceSyncConflict>, RecordError> {
    let mut statement = connection.prepare(
        "SELECT id,type,key,field,mine,kept,created_at,reverted_at FROM device_sync_conflicts
         ORDER BY id DESC LIMIT ?1",
    )?;
    type Row = (
        i64,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        String,
        Option<String>,
    );
    let rows: Vec<Row> = statement
        .query_map([limit.clamp(1, LISTED_AT_MOST)], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    let mut entries = Vec::with_capacity(rows.len());
    for (id, name, key, field, mine, kept, at, reverted_at) in rows {
        let key = RecordKey::parse(&key)?;
        let here = match kind(&name) {
            Some(kind) => kind.read(connection, &key)?,
            None => None,
        };
        let mine = json(mine);
        entries.push(DeviceSyncConflict {
            id,
            label: label(&name),
            title: here.as_ref().and_then(title),
            key: key.parts(),
            revertible: field.is_some()
                && reverted_at.is_none()
                && mine.is_some()
                && here.is_some(),
            kind: name,
            field,
            mine,
            kept: json(kept),
            at,
            reverted_at,
        });
    }
    Ok(entries)
}

/// Why a conflict was not reverted.
#[derive(Debug)]
pub(crate) enum RevertError {
    /// No such entry (the log dropped it, or it never was).
    NotFound,
    /// Reverted already.
    Reverted,
    /// A deletion won over the whole record: it stays deleted.
    Deleted,
    /// The record is not on this device any more, or the value lost was
    /// no value.
    Gone,
    /// Putting it back would break a rule across rows or a foreign key.
    Refused(String),
    Store(String),
}

impl From<rusqlite::Error> for RevertError {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::ConstraintViolation) => Self::Refused(error.to_string()),
            _ => Self::Store(error.to_string()),
        }
    }
}

impl From<RecordError> for RevertError {
    fn from(error: RecordError) -> Self {
        match error {
            RecordError::Sqlite(error) => error.into(),
            RecordError::Storage(error) => Self::Store(error),
            other => Self::Refused(other.to_string()),
        }
    }
}

impl From<rhythm_device_sync::Error> for RevertError {
    fn from(error: rhythm_device_sync::Error) -> Self {
        Self::Refused(error.to_string())
    }
}

/// The fields to put back with entry `id`: its own, or every unreverted
/// entry of its group logged by the same round.
fn targets(
    connection: &Connection,
    kind: &dyn Kind,
    key: &str,
    rev: i64,
    id: i64,
    field: &str,
) -> Result<Vec<(i64, String, Option<String>)>, RevertError> {
    let policies = kind.policies();
    let group = policies
        .groups()
        .iter()
        .find(|group| group.contains(&field));
    let Some(group) = group else {
        let mine: Option<String> = connection.query_row(
            "SELECT mine FROM device_sync_conflicts WHERE id=?1",
            [id],
            |row| row.get(0),
        )?;
        return Ok(vec![(id, field.to_owned(), mine)]);
    };
    let mut statement = connection.prepare(
        "SELECT id,field,mine FROM device_sync_conflicts
         WHERE type=?1 AND key=?2 AND rev=?3 AND reverted_at IS NULL AND field IS NOT NULL ORDER BY id",
    )?;
    let rows: Vec<(i64, String, Option<String>)> = statement
        .query_map(params![kind.name(), key, rev], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?
        .collect::<Result<_, _>>()?;
    Ok(rows
        .into_iter()
        .filter(|(_, field, _)| group.contains(&field.as_str()))
        .collect())
}

/// Refuses a value the planner's repair would take back: run as the next
/// round runs it when the server has nothing new (every marked record this
/// device's, nothing pulled), the repair must leave every row as it is.
/// `check_rules` holds the rules the planner keeps at every write; the
/// repair also keeps rules that depend on the time (a block of a done or
/// deleted task that has not started is superseded, DECISIONS D29) and a lost
/// approval's blocks. A value it would take back would come back to the
/// conflict log at every round, and a round that pulled nothing would change
/// this device's records (I7).
fn kept_by_repair(
    unit: &Unit<'_>,
    name: &str,
    key: &RecordKey,
    server_offset_ms: i64,
) -> Result<(), RevertError> {
    let mut pending = BTreeSet::new();
    {
        let mut statement = unit
            .connection
            .prepare("SELECT type,key FROM device_sync_dirty")?;
        let marks = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for mark in marks {
            let (kind, text) = mark?;
            if let Ok(key) = RecordKey::parse(&text) {
                pending.insert(RowKey::new(kind, key.parts()));
            }
        }
    }
    pending.insert(RowKey::new(name, key.parts()));
    let pulled = BTreeSet::new();
    let refused = |error: ohmydate_app::AppError| RevertError::Refused(error.to_string());
    let prepared = sync_repair::prepare(
        unit,
        Round {
            pulled: &pulled,
            pending: &pending,
            server_offset_ms,
        },
    )
    .map_err(refused)?;
    let repairs = prepared.finish(unit).map_err(refused)?;
    match repairs.changed.first() {
        None => Ok(()),
        Some(repaired) => Err(RevertError::Refused(format!(
            "the planner's repair would change {} ({:?})",
            repaired.row.table, repaired.rule
        ))),
    }
}

/// An entry's type, key, field, rev and when it was reverted.
type Entry = (String, String, Option<String>, i64, Option<String>);

/// 내 값으로 되돌리기 of entry `id`, in the caller's write transaction.
/// `server_offset_ms`: the server's clock minus this device's, which the
/// repair's check runs by as the next round would (DECISIONS D72).
pub(crate) fn revert(unit: &Unit<'_>, id: i64, server_offset_ms: i64) -> Result<(), RevertError> {
    let connection = unit.connection;
    let entry: Option<Entry> = connection
        .query_row(
            "SELECT type,key,field,rev,reverted_at FROM device_sync_conflicts WHERE id=?1",
            [id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            },
        )
        .optional()?;
    let Some((name, key_text, field, rev, reverted_at)) = entry else {
        return Err(RevertError::NotFound);
    };
    if reverted_at.is_some() {
        return Err(RevertError::Reverted);
    }
    let Some(field) = field else {
        return Err(RevertError::Deleted);
    };
    let kind = kind(&name).ok_or(RevertError::Gone)?;
    let key = RecordKey::parse(&key_text)?;
    let body = kind.read(connection, &key)?.ok_or(RevertError::Gone)?;
    let mut fields = body.fields();
    let targets = targets(connection, kind, &key_text, rev, id, &field)?;
    let mut changed = false;
    for (_, field, mine) in &targets {
        let mine: Value = json(mine.clone()).ok_or(RevertError::Gone)?;
        if fields.get(field) != Some(&mine) {
            fields.insert(field.clone(), mine);
            changed = true;
        }
    }
    if changed {
        let policies = kind.policies();
        for (name, value) in &mut fields {
            if policies.of(name) == Policy::Version {
                if let Some(version) = value.as_i64() {
                    *value = Value::from(version.saturating_add(1));
                }
            }
        }
        let body = Body::new(&fields)?;
        kind.write(connection, &key, &State::Live(body))?;
        check_rules(connection).map_err(RevertError::Refused)?;
        kept_by_repair(unit, kind.name(), &key, server_offset_ms)?;
    }
    let mut mark = connection.prepare(
        "UPDATE device_sync_conflicts SET reverted_at=strftime('%Y-%m-%dT%H:%M:%fZ','now') WHERE id=?1",
    )?;
    for (entry, ..) in &targets {
        mark.execute([entry])?;
    }
    Ok(())
}
