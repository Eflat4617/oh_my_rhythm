//! Intake sessions and their answers.
//!
//! JSON columns keep the contract's camelCase shapes (`IntakeInput`,
//! `IntakeDetectedType`, `IntakeError`, `{action, value}`), so the HTTP
//! layer of the sync server can serve them as stored.

use ohmydate_domain::{
    AnswerAction, CalendarDate, Classification, CurrentProgress, DetectedType, EstimatedScope, Id,
    Instant, IntakeAnswer, IntakeAnswerRecord, IntakeErrorInfo, IntakeField, IntakeInput,
    IntakeSession, IntakeState, IntakeValue, TaskOrigin, TaskOriginKind, TaskPriority,
};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde_json::{Map, Value, json};

use crate::json::{self, Document, Fields};
use crate::{StoreError, row};

const SESSION_COLUMNS: &str = "id, goal_id, state, input, origin_kind, origin_ref, detected_type, \
                               round, manual, error, version, created_at, updated_at, template_id";

fn corrupt(table: &'static str, column: &'static str) -> StoreError {
    StoreError::Corrupt { table, column }
}

// ---- JSON shapes -----------------------------------------------------------

pub(crate) fn value_to_json(value: &IntakeValue) -> Value {
    match value {
        IntakeValue::Text(text) => Value::String(text.clone()),
        IntakeValue::Number(number) => json::number(*number),
        IntakeValue::Bool(flag) => Value::Bool(*flag),
        IntakeValue::List(items) => json::strings(items),
        IntakeValue::Null => Value::Null,
    }
}

fn value_from_json(document: &Document, value: &Value) -> Result<IntakeValue, StoreError> {
    Ok(match value {
        Value::String(text) => IntakeValue::Text(text.clone()),
        Value::Number(number) => {
            IntakeValue::Number(number.as_f64().ok_or_else(|| document.corrupt())?)
        }
        Value::Bool(flag) => IntakeValue::Bool(*flag),
        Value::Array(_) => IntakeValue::List(document.strings_of(value)?),
        Value::Null => IntakeValue::Null,
        Value::Object(_) => return Err(document.corrupt()),
    })
}

const INPUT_KEYS: [&str; 12] = [
    "title",
    "description",
    "deliverable",
    "dueAt",
    "dueDate",
    "estimatedScope",
    "currentProgress",
    "availabilityConfirmed",
    "prerequisites",
    "priority",
    "maxFocusMinutes",
    "reviewNeeded",
];

/// The contract's `IntakeInput` object (plus the fork's `dueDate`).
pub fn input_to_json(input: &IntakeInput) -> Value {
    let mut map = Map::new();
    map.insert("title".into(), json!(input.title));
    if let Some(description) = &input.description {
        map.insert("description".into(), json!(description));
    }
    if let Some(deliverable) = &input.deliverable {
        map.insert("deliverable".into(), json!(deliverable));
    }
    if let Some(due_at) = input.due_at {
        map.insert("dueAt".into(), json!(due_at.to_rfc3339()));
    }
    if let Some(due_date) = input.due_date {
        map.insert("dueDate".into(), json!(due_date.to_string()));
    }
    if let Some(scope) = input.estimated_scope {
        map.insert("estimatedScope".into(), json!(scope.as_str()));
    }
    match &input.current_progress {
        Some(CurrentProgress::Fraction(fraction)) => {
            map.insert("currentProgress".into(), json::number(*fraction));
        }
        Some(CurrentProgress::Text(text)) => {
            map.insert("currentProgress".into(), json!(text));
        }
        None => {}
    }
    if let Some(flag) = input.availability_confirmed {
        map.insert("availabilityConfirmed".into(), json!(flag));
    }
    if let Some(prerequisites) = &input.prerequisites {
        map.insert("prerequisites".into(), value_to_json(prerequisites));
    }
    if let Some(priority) = input.priority {
        map.insert("priority".into(), json!(priority.get()));
    }
    if let Some(minutes) = input.max_focus_minutes {
        map.insert("maxFocusMinutes".into(), json!(minutes));
    }
    if let Some(flag) = input.review_needed {
        map.insert("reviewNeeded".into(), json!(flag));
    }
    Value::Object(map)
}

fn input_from_json(text: &str) -> Result<IntakeInput, StoreError> {
    let document = Document::parse(text, "intake_session", "input")?;
    let fields = document.object()?;
    fields.only(&INPUT_KEYS)?;
    let bad = || fields.corrupt();
    Ok(IntakeInput {
        title: fields.text("title")?,
        description: fields.optional_text("description")?,
        deliverable: fields.optional_text("deliverable")?,
        due_at: fields
            .optional_text("dueAt")?
            .map(|text| Instant::parse_rfc3339(&text).map_err(|_| bad()))
            .transpose()?,
        due_date: fields
            .optional_text("dueDate")?
            .map(|text| CalendarDate::parse(&text).ok_or_else(bad))
            .transpose()?,
        estimated_scope: fields
            .optional_text("estimatedScope")?
            .map(|text| EstimatedScope::parse(&text).ok_or_else(bad))
            .transpose()?,
        current_progress: match fields.get("currentProgress") {
            None => None,
            Some(Value::String(text)) => Some(CurrentProgress::Text(text.clone())),
            Some(Value::Number(number)) => {
                Some(CurrentProgress::Fraction(number.as_f64().ok_or_else(bad)?))
            }
            Some(_) => return Err(bad()),
        },
        availability_confirmed: fields.optional_bool("availabilityConfirmed")?,
        prerequisites: fields
            .get("prerequisites")
            .map(|value| value_from_json(&document, value))
            .transpose()?,
        priority: fields
            .optional_integer("priority")?
            .map(|value| TaskPriority::new(value).ok_or_else(bad))
            .transpose()?,
        max_focus_minutes: fields
            .optional_integer("maxFocusMinutes")?
            .map(|value| u16::try_from(value).map_err(|_| bad()))
            .transpose()?,
        review_needed: fields.optional_bool("reviewNeeded")?,
    })
}

fn fields_to_json(fields: &[IntakeField]) -> Value {
    Value::Array(fields.iter().map(|field| json!(field.as_str())).collect())
}

fn detected_to_json(detected: &DetectedType) -> Value {
    let mut map = Map::new();
    map.insert(
        "classification".into(),
        json!(detected.classification.as_str()),
    );
    if let Some(template_id) = &detected.template_id {
        map.insert("templateId".into(), json!(template_id.as_str()));
    }
    map.insert("confidence".into(), json::number(detected.confidence));
    map.insert("reasons".into(), json::strings(&detected.reasons));
    map.insert(
        "missingRequired".into(),
        fields_to_json(&detected.missing_required),
    );
    Value::Object(map)
}

fn detected_from_json(text: &str) -> Result<DetectedType, StoreError> {
    let document = Document::parse(text, "intake_session", "detected_type")?;
    let fields = document.object()?;
    fields.only(&[
        "classification",
        "templateId",
        "confidence",
        "reasons",
        "missingRequired",
    ])?;
    Ok(DetectedType {
        classification: Classification::parse(&fields.text("classification")?)
            .ok_or_else(|| fields.corrupt())?,
        template_id: fields
            .optional_text("templateId")?
            .map(|id| Id::parse(&id).ok_or_else(|| fields.corrupt()))
            .transpose()?,
        confidence: fields.float("confidence")?,
        reasons: fields.strings("reasons")?,
        missing_required: fields
            .strings("missingRequired")?
            .iter()
            .map(|name| IntakeField::parse(name).ok_or_else(|| fields.corrupt()))
            .collect::<Result<_, _>>()?,
    })
}

fn error_from_json(text: &str) -> Result<IntakeErrorInfo, StoreError> {
    let document = Document::parse(text, "intake_session", "error")?;
    let fields = document.object()?;
    fields.only(&["code", "message"])?;
    Ok(IntakeErrorInfo {
        code: fields.text("code")?,
        message: fields.text("message")?,
    })
}

fn origin_ref(origin: &TaskOrigin) -> Result<String, StoreError> {
    serde_json::to_string(&origin.reference).map_err(|_| corrupt("intake_session", "origin_ref"))
}

fn origin(
    kind: Option<String>,
    reference: Option<String>,
) -> Result<Option<TaskOrigin>, StoreError> {
    let bad = || corrupt("intake_session", "origin_ref");
    match (kind, reference) {
        (None, None) => Ok(None),
        (Some(kind), Some(reference)) => Ok(Some(TaskOrigin {
            kind: TaskOriginKind::parse(&kind).ok_or_else(bad)?,
            reference: serde_json::from_str(&reference).map_err(|_| bad())?,
        })),
        _ => Err(bad()),
    }
}

// ---- sessions --------------------------------------------------------------

struct RawSession {
    id: String,
    goal_id: String,
    state: String,
    input: String,
    origin_kind: Option<String>,
    origin_ref: Option<String>,
    detected_type: Option<String>,
    round: i64,
    manual: bool,
    error: Option<String>,
    version: i64,
    created_at: i64,
    updated_at: i64,
    template_id: Option<String>,
}

fn raw_session(row: &Row<'_>) -> rusqlite::Result<RawSession> {
    Ok(RawSession {
        id: row.get(0)?,
        goal_id: row.get(1)?,
        state: row.get(2)?,
        input: row.get(3)?,
        origin_kind: row.get(4)?,
        origin_ref: row.get(5)?,
        detected_type: row.get(6)?,
        round: row.get(7)?,
        manual: row.get(8)?,
        error: row.get(9)?,
        version: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
        template_id: row.get(13)?,
    })
}

fn session(raw: RawSession) -> Result<IntakeSession, StoreError> {
    const TABLE: &str = "intake_session";
    Ok(IntakeSession {
        id: row::id(TABLE, "id", &raw.id)?,
        goal_id: row::id(TABLE, "goal_id", &raw.goal_id)?,
        state: IntakeState::parse(&raw.state).ok_or_else(|| corrupt(TABLE, "state"))?,
        input: input_from_json(&raw.input)?,
        origin: origin(raw.origin_kind, raw.origin_ref)?,
        detected_type: raw
            .detected_type
            .as_deref()
            .map(detected_from_json)
            .transpose()?,
        template_id: raw
            .template_id
            .map(|id| row::id(TABLE, "template_id", &id))
            .transpose()?,
        round: u32::try_from(raw.round)
            .ok()
            .filter(|round| *round >= 1)
            .ok_or_else(|| corrupt(TABLE, "round"))?,
        manual: raw.manual,
        error: raw.error.as_deref().map(error_from_json).transpose()?,
        version: row::version(TABLE, raw.version)?,
        created_at: row::instant(TABLE, "created_at", raw.created_at)?,
        updated_at: row::instant(TABLE, "updated_at", raw.updated_at)?,
    })
}

struct SessionText {
    input: String,
    origin_ref: Option<String>,
    detected_type: Option<String>,
    error: Option<String>,
}

fn session_text(session: &IntakeSession) -> Result<SessionText, StoreError> {
    const TABLE: &str = "intake_session";
    Ok(SessionText {
        input: json::to_text(&input_to_json(&session.input), TABLE, "input")?,
        origin_ref: session.origin.as_ref().map(origin_ref).transpose()?,
        detected_type: session
            .detected_type
            .as_ref()
            .map(|detected| json::to_text(&detected_to_json(detected), TABLE, "detected_type"))
            .transpose()?,
        error: session
            .error
            .as_ref()
            .map(|error| {
                json::to_text(
                    &json!({"code": error.code, "message": error.message}),
                    TABLE,
                    "error",
                )
            })
            .transpose()?,
    })
}

pub fn insert_session(connection: &Connection, session: &IntakeSession) -> Result<(), StoreError> {
    let text = session_text(session)?;
    connection.execute(
        &format!(
            "INSERT INTO intake_session ({SESSION_COLUMNS}) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)"
        ),
        params![
            session.id.as_str(),
            session.goal_id.as_str(),
            session.state.as_str(),
            text.input,
            session.origin.as_ref().map(|origin| origin.kind.as_str()),
            text.origin_ref,
            text.detected_type,
            session.round,
            session.manual,
            text.error,
            session.version.get(),
            session.created_at.epoch_ms(),
            session.updated_at.epoch_ms(),
            session.template_id.as_ref().map(Id::as_str),
        ],
    )?;
    Ok(())
}

/// Rewrites every mutable column. The caller has checked the version inside
/// the same transaction.
pub fn update_session(connection: &Connection, session: &IntakeSession) -> Result<(), StoreError> {
    let text = session_text(session)?;
    let changed = connection.execute(
        "UPDATE intake_session
            SET state = ?2, input = ?3, origin_kind = ?4, origin_ref = ?5, detected_type = ?6,
                round = ?7, manual = ?8, error = ?9, version = ?10, updated_at = ?11,
                template_id = ?12
          WHERE id = ?1 AND deleted_at IS NULL",
        params![
            session.id.as_str(),
            session.state.as_str(),
            text.input,
            session.origin.as_ref().map(|origin| origin.kind.as_str()),
            text.origin_ref,
            text.detected_type,
            session.round,
            session.manual,
            text.error,
            session.version.get(),
            session.updated_at.epoch_ms(),
            session.template_id.as_ref().map(Id::as_str),
        ],
    )?;
    if changed == 1 {
        Ok(())
    } else {
        Err(corrupt("intake_session", "id"))
    }
}

/// A live session by id.
pub fn get_session(connection: &Connection, id: &Id) -> Result<Option<IntakeSession>, StoreError> {
    connection
        .query_row(
            &format!(
                "SELECT {SESSION_COLUMNS} FROM intake_session WHERE id = ?1 AND deleted_at IS NULL"
            ),
            [id.as_str()],
            raw_session,
        )
        .optional()?
        .map(session)
        .transpose()
}

/// Live sessions that may wait for an AI result: no error, in type detection
/// or decomposition, oldest first. The caller decides with
/// `IntakeSession::looks_in_flight` (which also needs the draft).
pub fn waiting_for_ai(connection: &Connection) -> Result<Vec<IntakeSession>, StoreError> {
    let mut statement = connection.prepare_cached(&format!(
        "SELECT {SESSION_COLUMNS} FROM intake_session
          WHERE deleted_at IS NULL AND error IS NULL
            AND state IN ('type_detection', 'decomposition')
          ORDER BY created_at, id"
    ))?;
    let rows = statement.query_map([], raw_session)?;
    rows.map(|result| session(result?)).collect()
}

// ---- answers ---------------------------------------------------------------

fn answer_to_json(answer: &IntakeAnswer) -> Value {
    let mut map = Map::new();
    map.insert("action".into(), json!(answer.action.as_str()));
    if let Some(value) = &answer.value {
        map.insert("value".into(), value_to_json(value));
    }
    Value::Object(map)
}

fn answer_from_json(field: IntakeField, text: &str) -> Result<IntakeAnswer, StoreError> {
    let document = Document::parse(text, "intake_answer", "answer")?;
    let fields: Fields<'_> = document.object()?;
    fields.only(&["action", "value"])?;
    Ok(IntakeAnswer {
        field,
        action: AnswerAction::parse(&fields.text("action")?).ok_or_else(|| fields.corrupt())?,
        value: fields
            .get("value")
            .map(|value| value_from_json(&document, value))
            .transpose()?,
    })
}

/// Appends answers to their sessions.
pub fn insert_answers(
    connection: &Connection,
    answers: &[IntakeAnswerRecord],
) -> Result<(), StoreError> {
    let mut statement = connection.prepare_cached(
        "INSERT INTO intake_answer \
           (id, session_id, question_key, question_text, answer, skipped, version, created_at, \
            updated_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
    )?;
    for record in answers {
        statement.execute(params![
            record.id.as_str(),
            record.session_id.as_str(),
            record.answer.field.as_str(),
            &record.question_text,
            json::to_text(&answer_to_json(&record.answer), "intake_answer", "answer")?,
            record.skipped,
            record.version.get(),
            record.created_at.epoch_ms(),
            record.updated_at.epoch_ms(),
        ])?;
    }
    Ok(())
}

/// A session's live answers, oldest first.
pub fn list_answers(
    connection: &Connection,
    session_id: &Id,
) -> Result<Vec<IntakeAnswerRecord>, StoreError> {
    const TABLE: &str = "intake_answer";
    let mut statement = connection.prepare_cached(
        "SELECT id, session_id, question_key, question_text, answer, skipped, version, created_at,
                updated_at
           FROM intake_answer
          WHERE session_id = ?1 AND deleted_at IS NULL
          ORDER BY created_at, id",
    )?;
    let rows = statement.query_map([session_id.as_str()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, bool>(5)?,
            row.get::<_, i64>(6)?,
            row.get::<_, i64>(7)?,
            row.get::<_, i64>(8)?,
        ))
    })?;
    rows.map(|result| {
        let (id, session_id, key, question_text, answer, skipped, version, created_at, updated_at) =
            result?;
        let field = IntakeField::parse(&key).ok_or_else(|| corrupt(TABLE, "question_key"))?;
        Ok(IntakeAnswerRecord {
            id: row::id(TABLE, "id", &id)?,
            session_id: row::id(TABLE, "session_id", &session_id)?,
            answer: answer_from_json(field, &answer)?,
            question_text,
            skipped,
            version: row::version(TABLE, version)?,
            created_at: row::instant(TABLE, "created_at", created_at)?,
            updated_at: row::instant(TABLE, "updated_at", updated_at)?,
        })
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use ohmydate_domain::{Goal, GoalStatus, Version};

    use super::*;
    use crate::{Store, goals};

    fn id(suffix: u8) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c{suffix:02x}")).unwrap()
    }

    fn at(epoch_ms: i64) -> Instant {
        Instant::from_epoch_ms(epoch_ms).unwrap()
    }

    fn store_with_goal() -> Store {
        let store = Store::open_in_memory().unwrap();
        store
            .write(|transaction| {
                goals::insert(
                    transaction,
                    &Goal {
                        id: id(0xa0),
                        title: "목표".into(),
                        target_date: None,
                        status: GoalStatus::Active,
                        exam_commitment_id: None,
                        version: Version::INITIAL,
                        created_at: at(1),
                        updated_at: at(1),
                        deleted_at: None,
                    },
                )
            })
            .unwrap();
        store
    }

    fn full_input() -> IntakeInput {
        IntakeInput {
            title: "논문 초안".into(),
            description: Some("설명".into()),
            deliverable: Some("초안 PDF".into()),
            due_at: Instant::parse_rfc3339("2026-12-01T09:00:00Z").ok(),
            due_date: None,
            estimated_scope: Some(EstimatedScope::Large),
            current_progress: Some(CurrentProgress::Fraction(0.25)),
            availability_confirmed: Some(false),
            prerequisites: Some(IntakeValue::List(vec!["자료".into(), "도서관".into()])),
            priority: TaskPriority::new(1),
            max_focus_minutes: Some(50),
            review_needed: Some(true),
        }
    }

    fn sample(suffix: u8) -> IntakeSession {
        IntakeSession {
            id: id(suffix),
            goal_id: id(0xa0),
            state: IntakeState::Clarification,
            input: IntakeInput::titled("과제"),
            origin: None,
            detected_type: None,
            template_id: None,
            round: 1,
            manual: false,
            error: None,
            version: Version::INITIAL,
            created_at: at(10),
            updated_at: at(10),
        }
    }

    fn insert_template(store: &Store, suffix: u8) {
        store
            .write(|transaction| {
                crate::templates::insert(
                    transaction,
                    &ohmydate_domain::TaskTemplate {
                        id: id(suffix),
                        name: "보고서".into(),
                        steps: Vec::new(),
                        stats: ohmydate_domain::TemplateStats::default(),
                        source: ohmydate_domain::TemplateSource::User,
                        confidence: 0.5,
                        version: Version::INITIAL,
                        created_at: at(1),
                        updated_at: at(1),
                    },
                )
            })
            .unwrap();
    }

    #[test]
    fn a_similar_detection_and_a_confirmed_template_round_trip() {
        let store = store_with_goal();
        insert_template(&store, 0xb0);
        let similar = IntakeSession {
            state: IntakeState::TypeDetection,
            detected_type: Some(DetectedType {
                classification: Classification::Similar,
                template_id: Some(id(0xb0)),
                confidence: 0.6125,
                reasons: vec![
                    "config:intake-agent-config@1".into(),
                    "weak_similarity".into(),
                ],
                missing_required: Vec::new(),
            }),
            ..sample(1)
        };
        store
            .write(|transaction| insert_session(transaction, &similar))
            .unwrap();
        assert_eq!(
            store.read(|c| get_session(c, &similar.id)).unwrap(),
            Some(similar.clone())
        );
        let stored: String = store
            .read(|c| {
                c.query_row(
                    "SELECT detected_type FROM intake_session WHERE id = ?1",
                    [similar.id.as_str()],
                    |row| row.get(0),
                )
            })
            .unwrap();
        let parsed: Value = serde_json::from_str(&stored).unwrap();
        assert_eq!(parsed["templateId"], json!(id(0xb0).as_str()));

        let confirmed = IntakeSession {
            state: IntakeState::Clarification,
            template_id: Some(id(0xb0)),
            version: Version::INITIAL.next(),
            ..similar.clone()
        };
        store
            .write(|transaction| update_session(transaction, &confirmed))
            .unwrap();
        assert_eq!(
            store.read(|c| get_session(c, &similar.id)).unwrap(),
            Some(confirmed)
        );

        // A template that does not exist is refused by its key.
        let dangling = IntakeSession {
            template_id: Some(id(0xb1)),
            ..sample(2)
        };
        assert!(
            store
                .write(|transaction| insert_session(transaction, &dangling))
                .is_err()
        );
        // A stored detection with a malformed template id is corrupt.
        let edited: Result<usize, StoreError> = store.write(|transaction| {
            Ok(transaction.execute(
                "UPDATE intake_session SET detected_type = \
                 '{\"classification\":\"similar\",\"templateId\":\"x\",\"confidence\":1,\
                   \"reasons\":[],\"missingRequired\":[]}'",
                [],
            )?)
        });
        assert_eq!(edited.unwrap(), 1);
        assert!(matches!(
            store.read(|c| get_session(c, &similar.id)),
            Err(StoreError::Corrupt {
                table: "intake_session",
                column: "detected_type"
            })
        ));
    }

    #[test]
    fn sessions_that_may_wait_for_ai_are_listed_oldest_first() {
        let store = store_with_goal();
        let sessions = [
            IntakeSession {
                state: IntakeState::Decomposition,
                created_at: at(30),
                ..sample(1)
            },
            IntakeSession {
                state: IntakeState::TypeDetection,
                created_at: at(20),
                ..sample(2)
            },
            IntakeSession {
                state: IntakeState::Decomposition,
                error: Some(IntakeErrorInfo::llm_unavailable()),
                ..sample(3)
            },
            IntakeSession {
                state: IntakeState::Clarification,
                ..sample(4)
            },
        ];
        store
            .write(|transaction| {
                sessions
                    .iter()
                    .try_for_each(|session| insert_session(transaction, session))
            })
            .unwrap();
        let waiting: Vec<Id> = store
            .read(waiting_for_ai)
            .unwrap()
            .into_iter()
            .map(|session| session.id)
            .collect();
        assert_eq!(waiting, [id(2), id(1)]);
    }

    #[test]
    fn a_session_with_every_field_round_trips_and_updates() {
        let store = store_with_goal();
        let full = IntakeSession {
            input: full_input(),
            origin: Some(TaskOrigin {
                kind: TaskOriginKind::Cybercampus,
                reference: vec!["c1".into(), "assignment".into(), "9".into()],
            }),
            detected_type: Some(DetectedType::new_type(vec![IntakeField::DueAt])),
            manual: true,
            error: Some(IntakeErrorInfo::llm_unavailable()),
            ..sample(1)
        };
        store
            .write(|transaction| insert_session(transaction, &full))
            .unwrap();
        assert_eq!(
            store.read(|c| get_session(c, &full.id)).unwrap(),
            Some(full.clone())
        );

        let changed = IntakeSession {
            state: IntakeState::Decomposition,
            input: IntakeInput {
                due_at: None,
                due_date: CalendarDate::parse("2026-12-02"),
                current_progress: Some(CurrentProgress::Text("절반".into())),
                prerequisites: Some(IntakeValue::Null),
                ..full_input()
            },
            origin: None,
            detected_type: None,
            round: 2,
            error: None,
            version: Version::INITIAL.next(),
            updated_at: at(20),
            ..full.clone()
        };
        store
            .write(|transaction| update_session(transaction, &changed))
            .unwrap();
        assert_eq!(
            store.read(|c| get_session(c, &full.id)).unwrap(),
            Some(changed)
        );
        assert_eq!(store.read(|c| get_session(c, &id(9))).unwrap(), None);
        let missing = store.write(|transaction| update_session(transaction, &sample(9)));
        assert!(matches!(missing, Err(StoreError::Corrupt { .. })));
    }

    #[test]
    fn the_stored_input_is_the_contract_shape() {
        let text = json::to_text(&input_to_json(&full_input()), "t", "c").unwrap();
        let parsed: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            parsed,
            json!({
                "title": "논문 초안",
                "description": "설명",
                "deliverable": "초안 PDF",
                "dueAt": "2026-12-01T09:00:00.000Z",
                "estimatedScope": "large",
                "currentProgress": 0.25,
                "availabilityConfirmed": false,
                "prerequisites": ["자료", "도서관"],
                "priority": 1,
                "maxFocusMinutes": 50,
                "reviewNeeded": true,
            })
        );
        assert!(
            text.contains(r#""priority":1"#),
            "whole numbers are stored as integers"
        );
        assert_eq!(input_from_json(&text).unwrap(), full_input());
    }

    #[test]
    fn malformed_json_columns_are_reported_as_corrupt() {
        for text in [
            r#"{"description":"no title"}"#,
            r#"{"title":"t","priority":9}"#,
            r#"{"title":"t","dueAt":"tomorrow"}"#,
            r#"{"title":"t","unknown":1}"#,
            r#"{"title":"t","prerequisites":{"a":1}}"#,
            r#"[]"#,
        ] {
            assert!(
                matches!(
                    input_from_json(text),
                    Err(StoreError::Corrupt {
                        table: "intake_session",
                        column: "input"
                    })
                ),
                "{text}"
            );
        }
        assert!(
            detected_from_json(
                r#"{"classification":"old","confidence":1,"reasons":[],"missingRequired":[]}"#
            )
            .is_err()
        );
        assert!(detected_from_json(r#"{"classification":"new","confidence":1,"reasons":[],"missingRequired":["title"]}"#).is_err());
        assert!(error_from_json(r#"{"code":1,"message":""}"#).is_err());
        assert!(answer_from_json(IntakeField::DueAt, r#"{"action":"maybe"}"#).is_err());
    }

    #[test]
    fn answers_are_listed_oldest_first_with_their_values() {
        let store = store_with_goal();
        let record = |suffix: u8, created_ms: i64, answer: IntakeAnswer| IntakeAnswerRecord {
            id: id(suffix),
            session_id: id(1),
            skipped: answer.action != AnswerAction::Answer,
            answer,
            question_text: "마감은 언제인가요?".into(),
            version: Version::INITIAL,
            created_at: at(created_ms),
            updated_at: at(created_ms),
        };
        let first = record(
            0x12,
            30,
            IntakeAnswer {
                field: IntakeField::Priority,
                action: AnswerAction::Answer,
                value: Some(IntakeValue::Number(2.0)),
            },
        );
        let second = record(
            0x11,
            40,
            IntakeAnswer {
                field: IntakeField::DueAt,
                action: AnswerAction::Idk,
                value: None,
            },
        );
        let same_instant = record(
            0x13,
            40,
            IntakeAnswer {
                field: IntakeField::Prerequisites,
                action: AnswerAction::Answer,
                value: Some(IntakeValue::Null),
            },
        );
        store
            .write(|transaction| {
                insert_session(transaction, &sample(1))?;
                insert_answers(
                    transaction,
                    &[second.clone(), first.clone(), same_instant.clone()],
                )
            })
            .unwrap();
        let listed = store.read(|c| list_answers(c, &id(1))).unwrap();
        assert_eq!(listed, [first, second, same_instant]);
        assert!(store.read(|c| list_answers(c, &id(2))).unwrap().is_empty());
        let stored: String = store
            .read(|c| {
                c.query_row(
                    "SELECT answer FROM intake_answer WHERE id = ?1",
                    [id(0x12).as_str()],
                    |row| row.get(0),
                )
            })
            .unwrap();
        assert_eq!(stored, r#"{"action":"answer","value":2}"#);
    }

    #[test]
    fn the_schema_refuses_sessions_without_a_goal_or_with_half_an_origin() {
        let store = store_with_goal();
        let orphan = IntakeSession {
            goal_id: id(0xa9),
            ..sample(1)
        };
        assert!(
            store
                .write(|transaction| insert_session(transaction, &orphan))
                .is_err()
        );
        let half: Result<usize, StoreError> = store.write(|transaction| {
            Ok(transaction.execute(
                "INSERT INTO intake_session (id, goal_id, state, input, origin_kind, round, manual, \
                                             created_at, updated_at) \
                 VALUES ('0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c01', '0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3ca0', \
                         'clarification', '{\"title\":\"t\"}', 'notice', 1, 0, 1, 1)",
                [],
            )?)
        });
        assert!(half.is_err());
    }
}
