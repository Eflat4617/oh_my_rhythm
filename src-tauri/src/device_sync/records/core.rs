//! The planner's record types (PHASE5-PLAN §2.4): one record per row of each
//! table, keyed by its UUID `id` (`task_dependency` by its two tasks,
//! `task_step` by its task), and two of another shape. The owner is one
//! record keyed by its `singleton` column: each device keeps its own row's
//! `id`, which nothing references. The availability's three tables are one
//! record: its settings row with its weekly rules and its exceptions as two
//! lists, rewritten whole as the planner writes them.

use rhythm_device_sync::{Body, Policies, RecordKey, State};
use rusqlite::{params_from_iter, Connection, Row};
use serde_json::{Map, Value};

use super::{
    column_list, condition, json_of, key_part, key_part_of, shape, sql_of, synced_columns, KeyOf,
    Kind, RecordError, Watch,
};

const ID: &[&str] = &["id"];

/// The planner's fields that a CHECK of their row ties together, by record
/// type: each group merges as one value (DECISIONS D56), so a round never
/// writes a row its own CHECK refuses. `checks.rs` reads every CHECK of the
/// live schema and fails on two synced columns of one that no group holds.
/// Key columns are left out: both sides of a record share them; so is an
/// immutable field (`created_at`) of a record keyed by its `id`, which is in
/// no group: a group of it with a set-once `deleted_at` made a first merge
/// (no shadow) take the server's live note over this device's deletion.
const GROUPS: &[(&str, &[&[&str]])] = &[
    (
        "owner",
        &[
            &[
                "llm_consent_granted",
                "llm_consent_provider",
                "llm_consent_at",
            ],
            &["llm_budget_daily_micro_usd", "llm_budget_monthly_micro_usd"],
        ],
    ),
    ("term", &[&["start_date", "end_date"]]),
    (
        "commitment_event",
        &[
            &[
                "kind",
                "source",
                "term_id",
                "course_key",
                "rrule",
                "external_calendar_id",
                "external_event_id",
                "external_etag",
            ],
            &["start_at", "end_at"],
        ],
    ),
    ("calendar_day_event", &[&["start_date", "end_date"]]),
    (
        "task",
        &[
            &["due_at", "due_all_day", "reminder_minutes"],
            &["origin_kind", "origin_ref"],
            &["goal_id", "goal_position"],
            &["min_session_min", "max_session_min"],
        ],
    ),
    ("intake_session", &[&["origin_kind", "origin_ref"]]),
    ("estimate", &[&["p50_min", "p90_min"]]),
    ("plan", &[&["horizon_start", "horizon_end"]]),
    ("schedule_block", &[&["start_at", "end_at"]]),
    ("work_session", &[&["state", "started_at", "ended_at"]]),
    ("today_proposal", &[&["state", "approved_version_id"]]),
    (
        "replan_proposal",
        &[&[
            "state",
            "result_plan_version_id",
            "reject_reason",
            "rejected_at",
        ]],
    ),
    ("context_document", &[&["source", "source_task_id"]]),
    (
        "llm_spend",
        &[
            &["input_tokens", "cached_tokens"],
            &["state", "settled_at", "settle_reason", "actual_micro_usd"],
        ],
    ),
];

/// The groups of a planner record type.
fn groups(name: &str) -> &'static [&'static [&'static str]] {
    GROUPS
        .iter()
        .find(|(record, _)| *record == name)
        .map_or(&[], |(_, groups)| groups)
}
/// The key of a record held by one row or one settings row.
const ONE: &str = r#"["1"]"#;

/// The planner's record types, parents first.
pub(super) fn kinds() -> Vec<Box<dyn Kind>> {
    let row = |table| Box::new(Rows::new(table, table, ID).grouped(groups(table))) as Box<dyn Kind>;
    vec![
        Box::new(
            Rows::new("owner", "owner", &["singleton"])
                .undeletable()
                .grouped(groups("owner")),
        ),
        Box::new(Availability),
        row("project"),
        row("term"),
        row("commitment_event"),
        row("calendar_day_event"),
        row("goal"),
        row("task"),
        Box::new(Rows::new(
            "task_dependency",
            "task_dependency",
            &["task_id", "depends_on_task_id"],
        )),
        row("task_template"),
        row("task_type_fingerprint"),
        row("intake_session"),
        row("intake_answer"),
        Box::new(Rows::new("task_step", "task_step", &["task_id"])),
        row("agent_run"),
        row("agent_proposal"),
        row("estimate"),
        row("estimation_feedback"),
        row("plan"),
        row("plan_candidate"),
        row("plan_version"),
        row("schedule_block"),
        row("schedule_approval"),
        row("work_session"),
        row("task_completion_review"),
        row("today_proposal"),
        row("replan_proposal"),
        row("replan_suppression"),
        row("context_document"),
        row("document_link"),
        row("note_ai_usage"),
        row("llm_spend"),
        row("audit_event"),
    ]
}

/// One record per row of one table, keyed by columns of the row (its
/// primary key or another unique key). The body is the table's synced
/// columns.
pub(super) struct Rows {
    name: &'static str,
    table: &'static str,
    key: &'static [&'static str],
    /// Whether a tombstone may remove a row; the owner's cannot go.
    deletable: bool,
    /// Which rows are records (`ROW."column"` names a column, as in
    /// [`Watch::filter`]); `None` for every row.
    filter: Option<&'static str>,
    /// Fields a CHECK of the row ties together, each merged as one value.
    groups: &'static [&'static [&'static str]],
}

impl Rows {
    pub(super) const fn new(
        name: &'static str,
        table: &'static str,
        key: &'static [&'static str],
    ) -> Self {
        Self {
            name,
            table,
            key,
            deletable: true,
            filter: None,
            groups: &[],
        }
    }

    /// The same, refusing tombstones: a row that is never deleted (the
    /// owner, a settings row).
    pub(super) const fn undeletable(self) -> Self {
        Self {
            deletable: false,
            ..self
        }
    }

    /// The same, for the rows that meet `filter` only: the others are no
    /// records, and their writes mark nothing.
    pub(super) const fn filtered(self, filter: &'static str) -> Self {
        Self {
            filter: Some(filter),
            ..self
        }
    }

    /// The same, with `groups` of fields that merge as one value.
    pub(super) const fn grouped(self, groups: &'static [&'static [&'static str]]) -> Self {
        Self { groups, ..self }
    }

    /// ` AND <filter>` for a query over the table, or nothing.
    fn and_filter(&self) -> String {
        self.filter
            .map(|filter| {
                format!(
                    " AND ({})",
                    condition(filter, &format!("\"{}\"", self.table))
                )
            })
            .unwrap_or_default()
    }

    fn columns(&self) -> &'static [&'static str] {
        synced_columns(self.table)
    }

    /// The key's parts, one per key column.
    fn parts(&self, key: &RecordKey) -> Result<Vec<String>, RecordError> {
        let parts = key.parts();
        if parts.len() == self.key.len() {
            Ok(parts)
        } else {
            Err(shape(self.name, format!("key {key} has the wrong parts")))
        }
    }

    /// `"a"=?1 AND "b"=?2` over the key columns.
    fn matching(&self) -> String {
        self.key
            .iter()
            .enumerate()
            .map(|(index, column)| format!("\"{column}\"=?{}", index + 1))
            .collect::<Vec<_>>()
            .join(" AND ")
    }

    fn record(&self, row: &Row<'_>) -> Result<(RecordKey, Body), RecordError> {
        let columns = self.columns();
        let mut fields = Map::new();
        for (index, column) in columns.iter().enumerate() {
            fields.insert(
                (*column).to_owned(),
                json_of(self.name, column, row.get_ref(index)?)?,
            );
        }
        let mut parts = Vec::with_capacity(self.key.len());
        for column in self.key {
            let index = columns
                .iter()
                .position(|synced| synced == column)
                .ok_or_else(|| shape(self.name, format!("key column {column} is not synced")))?;
            parts.push(key_part(self.name, column, row.get_ref(index)?)?);
        }
        Ok((RecordKey::new(parts)?, Body::new(&fields)?))
    }
}

impl Kind for Rows {
    fn name(&self) -> &'static str {
        self.name
    }

    fn policies(&self) -> Policies<'static> {
        Policies::CONVENTIONAL.with_groups(self.groups)
    }

    fn deletable(&self) -> bool {
        self.deletable
    }

    fn watches(&self) -> Vec<Watch> {
        vec![Watch {
            filter: self.filter,
            ..Watch::of(self.table, self.columns(), KeyOf::Columns(self.key))
        }]
    }

    fn read_all(&self, connection: &Connection) -> Result<Vec<(RecordKey, Body)>, RecordError> {
        let sql = format!(
            "SELECT {} FROM \"{}\" WHERE 1{} ORDER BY {}",
            column_list(self.columns()),
            self.table,
            self.and_filter(),
            column_list(self.key)
        );
        let mut statement = connection.prepare(&sql)?;
        let mut rows = statement.query([])?;
        let mut records = Vec::new();
        while let Some(row) = rows.next()? {
            records.push(self.record(row)?);
        }
        Ok(records)
    }

    fn read(&self, connection: &Connection, key: &RecordKey) -> Result<Option<Body>, RecordError> {
        let parts = self.parts(key)?;
        let sql = format!(
            "SELECT {} FROM \"{}\" WHERE {}{}",
            column_list(self.columns()),
            self.table,
            self.matching(),
            self.and_filter()
        );
        let mut statement = connection.prepare(&sql)?;
        let mut rows = statement.query(params_from_iter(parts.iter()))?;
        match rows.next()? {
            Some(row) => Ok(Some(self.record(row)?.1)),
            None => Ok(None),
        }
    }

    fn write(
        &self,
        connection: &Connection,
        key: &RecordKey,
        state: &State,
    ) -> Result<(), RecordError> {
        let parts = self.parts(key)?;
        let body = match state {
            State::Deleted if self.deletable => {
                let sql = format!(
                    "DELETE FROM \"{}\" WHERE {}{}",
                    self.table,
                    self.matching(),
                    self.and_filter()
                );
                connection.execute(&sql, params_from_iter(parts.iter()))?;
                return Ok(());
            }
            State::Deleted => return Err(shape(self.name, "its row is never deleted")),
            State::Live(body) => body,
        };
        let fields = body.fields();
        let columns = self.columns();
        if let Some(unknown) = fields
            .keys()
            .find(|field| !columns.contains(&field.as_str()))
        {
            return Err(shape(self.name, format!("unknown field {unknown}")));
        }
        for (column, part) in self.key.iter().zip(&parts) {
            if fields.get(*column).and_then(key_part_of).as_ref() != Some(part) {
                return Err(shape(
                    self.name,
                    format!("{column} does not match key {key}"),
                ));
            }
        }
        let present: Vec<&str> = columns
            .iter()
            .copied()
            .filter(|column| fields.contains_key(*column))
            .collect();
        let value = |column: &&str| sql_of(self.name, column, &fields[*column]);
        // An update first: SQLite checks NOT NULL before a conflict, so an
        // upsert would refuse a body that leaves out a required column the
        // row already has (the owner's device-only `id`).
        let updates: Vec<&str> = present
            .iter()
            .copied()
            .filter(|column| !self.key.contains(column))
            .collect();
        let found = if updates.is_empty() {
            self.read(connection, key)?.is_some()
        } else {
            let sql = format!(
                "UPDATE \"{}\" SET {} WHERE {}",
                self.table,
                updates
                    .iter()
                    .enumerate()
                    .map(|(index, column)| format!("\"{column}\"=?{}", index + self.key.len() + 1))
                    .collect::<Vec<_>>()
                    .join(","),
                self.matching()
            );
            let values = parts
                .iter()
                .map(|part| Ok(rusqlite::types::Value::Text(part.clone())))
                .chain(updates.iter().map(value))
                .collect::<Result<Vec<_>, RecordError>>()?;
            connection.execute(&sql, params_from_iter(values))? > 0
        };
        if !found {
            let sql = format!(
                "INSERT INTO \"{}\"({}) VALUES({})",
                self.table,
                column_list(&present),
                (1..=present.len())
                    .map(|index| format!("?{index}"))
                    .collect::<Vec<_>>()
                    .join(",")
            );
            let values = present.iter().map(value).collect::<Result<Vec<_>, _>>()?;
            connection.execute(&sql, params_from_iter(values))?;
        }
        if self.filter.is_some() && self.read(connection, key)?.is_none() {
            return Err(shape(
                self.name,
                format!("{key} is not a record of this type"),
            ));
        }
        Ok(())
    }
}

const STATE: &str = "availability_state";
const RULES: (&str, &str) = ("rules", "availability_rule");
const EXCEPTIONS: (&str, &str) = ("exceptions", "availability_exception");

/// The availability: `availability_state`'s columns, and `rules` and
/// `exceptions`, the rows of the other two tables as lists of objects by
/// `position`. One key, `["1"]`. Never deleted.
pub(super) struct Availability;

impl Availability {
    /// The rows of a list table as JSON objects, by position.
    fn list(connection: &Connection, table: &str) -> Result<Value, RecordError> {
        let columns = synced_columns(table);
        let sql = format!(
            "SELECT {} FROM \"{table}\" ORDER BY \"position\"",
            column_list(columns)
        );
        let mut statement = connection.prepare(&sql)?;
        let mut rows = statement.query([])?;
        let mut items = Vec::new();
        while let Some(row) = rows.next()? {
            let mut item = Map::new();
            for (index, column) in columns.iter().enumerate() {
                item.insert(
                    (*column).to_owned(),
                    json_of("availability", column, row.get_ref(index)?)?,
                );
            }
            items.push(Value::Object(item));
        }
        Ok(Value::Array(items))
    }

    fn body(connection: &Connection) -> Result<Option<Map<String, Value>>, RecordError> {
        let columns = synced_columns(STATE);
        let sql = format!("SELECT {} FROM \"{STATE}\"", column_list(columns));
        let mut statement = connection.prepare(&sql)?;
        let mut rows = statement.query([])?;
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let mut fields = Map::new();
        for (index, column) in columns.iter().enumerate() {
            fields.insert(
                (*column).to_owned(),
                json_of("availability", column, row.get_ref(index)?)?,
            );
        }
        fields.insert(RULES.0.to_owned(), Self::list(connection, RULES.1)?);
        fields.insert(
            EXCEPTIONS.0.to_owned(),
            Self::list(connection, EXCEPTIONS.1)?,
        );
        Ok(Some(fields))
    }

    /// Replaces a list table's rows with `items`.
    fn replace(connection: &Connection, table: &str, items: &Value) -> Result<(), RecordError> {
        let items = items
            .as_array()
            .ok_or_else(|| shape("availability", format!("{table} is not a list")))?;
        connection.execute(&format!("DELETE FROM \"{table}\""), [])?;
        let columns = synced_columns(table);
        for item in items {
            let item = item.as_object().ok_or_else(|| {
                shape(
                    "availability",
                    format!("an item of {table} is not an object"),
                )
            })?;
            if let Some(unknown) = item.keys().find(|field| !columns.contains(&field.as_str())) {
                return Err(shape(
                    "availability",
                    format!("unknown field {unknown} in {table}"),
                ));
            }
            let present: Vec<&str> = columns
                .iter()
                .copied()
                .filter(|column| item.contains_key(*column))
                .collect();
            let values = present
                .iter()
                .map(|column| sql_of("availability", column, &item[*column]))
                .collect::<Result<Vec<_>, _>>()?;
            connection.execute(
                &format!(
                    "INSERT INTO \"{table}\"({}) VALUES({})",
                    column_list(&present),
                    (1..=present.len())
                        .map(|index| format!("?{index}"))
                        .collect::<Vec<_>>()
                        .join(",")
                ),
                params_from_iter(values),
            )?;
        }
        Ok(())
    }
}

impl Kind for Availability {
    fn name(&self) -> &'static str {
        "availability"
    }

    fn deletable(&self) -> bool {
        false
    }

    #[cfg(test)]
    fn field(&self, table: &str, column: &'static str) -> &'static str {
        match table {
            table if table == RULES.1 => RULES.0,
            table if table == EXCEPTIONS.1 => EXCEPTIONS.0,
            _ => column,
        }
    }

    fn watches(&self) -> Vec<Watch> {
        [STATE, RULES.1, EXCEPTIONS.1]
            .into_iter()
            .map(|table| Watch::of(table, synced_columns(table), KeyOf::Fixed(ONE)))
            .collect()
    }

    fn read_all(&self, connection: &Connection) -> Result<Vec<(RecordKey, Body)>, RecordError> {
        Ok(match Self::body(connection)? {
            Some(fields) => vec![(RecordKey::parse(ONE)?, Body::new(&fields)?)],
            None => Vec::new(),
        })
    }

    fn read(&self, connection: &Connection, key: &RecordKey) -> Result<Option<Body>, RecordError> {
        if key.as_str() != ONE {
            return Ok(None);
        }
        Self::body(connection)?
            .map(|fields| Body::new(&fields).map_err(RecordError::from))
            .transpose()
    }

    fn write(
        &self,
        connection: &Connection,
        key: &RecordKey,
        state: &State,
    ) -> Result<(), RecordError> {
        if key.as_str() != ONE {
            return Err(shape("availability", format!("key {key} is not {ONE}")));
        }
        let State::Live(body) = state else {
            return Err(shape("availability", "it is never deleted"));
        };
        let fields = body.fields();
        let columns = synced_columns(STATE);
        let lists = [RULES.0, EXCEPTIONS.0];
        if let Some(unknown) = fields
            .keys()
            .find(|field| !columns.contains(&field.as_str()) && !lists.contains(&field.as_str()))
        {
            return Err(shape("availability", format!("unknown field {unknown}")));
        }
        let current = Self::body(connection)?.unwrap_or_default();
        let state_changed = columns.iter().any(|column| {
            fields
                .get(*column)
                .is_some_and(|value| current.get(*column) != Some(value))
        });
        if state_changed {
            // The planner's trigger refuses an update that does not raise
            // the version; a merge raises it whenever the content changed.
            Rows::new("availability", STATE, &["singleton"]).write(
                connection,
                &RecordKey::parse(ONE)?,
                &State::Live(Body::new(
                    &fields
                        .iter()
                        .filter(|(field, _)| columns.contains(&field.as_str()))
                        .map(|(field, value)| (field.clone(), value.clone()))
                        .collect(),
                )?),
            )?;
        }
        for (field, table) in [RULES, EXCEPTIONS] {
            if let Some(items) = fields.get(field) {
                if current.get(field) != Some(items) {
                    Self::replace(connection, table, items)?;
                }
            }
        }
        Ok(())
    }
}
