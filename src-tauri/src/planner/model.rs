//! Payloads of the `planner_*` commands (PHASE2-PLAN §2.3), mirrored by
//! `src/lib/types.ts`. The core's domain crate has no serde, so the wire
//! shapes live here: snake_case fields, instants in RFC 3339 UTC
//! (`Instant::to_rfc3339`), local dates `YYYY-MM-DD`, wall-clock times
//! `HH:MM`, versions as integers. Inputs are checked here for what the HTTP
//! contract's schema checks in the server (ids, enum names, time zone names);
//! the core checks the rest.
use ohmydate_app::local::OwnerZone;
use ohmydate_app::tasks::TaskFilter;
use ohmydate_app::{AppError, Page, PageQuery, Unit};
use ohmydate_domain::{
    Availability, AvailabilityException, AvailabilityKind, AvailabilityPrefs, AvailabilityPut,
    AvailabilityRule, CalendarDate, DomainError, ExceptionKind, Id, LocalTime, RiskLevel,
    SessionWindow, Task, TaskCreate, TaskOrigin, TaskOriginKind, TaskPatch, TaskPriority,
    TaskStatus, ValidationIssue, Version,
};
use ohmydate_store::system::is_iana_time_zone;
use serde::{Deserialize, Deserializer, Serialize};

mod capture;
mod commitment;
mod estimation;
mod exam;
mod focus;
mod intake;
mod note;
mod notice;
mod overview;
mod plan;
mod project;
mod proposal;
mod replan;
mod semester;
mod template;
pub use capture::*;
pub use commitment::*;
pub use estimation::*;
pub use exam::*;
pub use focus::*;
pub use intake::*;
pub use note::*;
pub use notice::*;
pub use overview::*;
pub use plan::*;
pub use project::*;
pub use proposal::*;
pub use replan::*;
pub use semester::*;
pub use template::*;

/// Issues found while reading an input; the core's own rules run only on an
/// input without any.
#[derive(Default)]
struct Issues(Vec<ValidationIssue>);

impl Issues {
    fn push(&mut self, path: impl Into<String>, message: &str) {
        self.0.push(ValidationIssue::new(path, message));
    }

    fn id(&mut self, path: &str, text: &str) -> Option<Id> {
        let id = Id::parse(text);
        if id.is_none() {
            self.push(path, "expected a UUIDv7 id");
        }
        id
    }

    fn status(&mut self, text: &str) -> Option<TaskStatus> {
        let status = TaskStatus::parse(text);
        if status.is_none() {
            self.push("status", "status must be todo, in_progress or done");
        }
        status
    }

    fn priority(&mut self, value: i64) -> Option<TaskPriority> {
        let priority = TaskPriority::new(value);
        if priority.is_none() {
            self.push("priority", "priority must be between 1 and 4");
        }
        priority
    }

    fn origin(&mut self, origin: &PlannerTaskOrigin) -> Option<TaskOrigin> {
        let Some(kind) = TaskOriginKind::parse(&origin.kind) else {
            self.push("origin.kind", "origin.kind must be notice or cybercampus");
            return None;
        };
        Some(TaskOrigin {
            kind,
            reference: origin.reference.clone(),
        })
    }

    fn time(&mut self, path: String, text: &str) -> Option<LocalTime> {
        let time = LocalTime::parse(text);
        if time.is_none() {
            self.push(path, "expected HH:MM");
        }
        time
    }

    fn finish<T>(self, value: T) -> Result<T, DomainError> {
        if self.0.is_empty() {
            Ok(value)
        } else {
            Err(DomainError::ValidationFailed(self.0))
        }
    }
}

/// The version an `If-Match` would carry, given as a command argument.
pub fn expected_version(value: u32) -> Result<Version, DomainError> {
    Version::new(value)
        .ok_or_else(|| DomainError::invalid("expected_version", "versions start at 1"))
}

/// A local day given as a command argument (`YYYY-MM-DD`).
pub fn local_date(path: &str, text: &str) -> Result<CalendarDate, DomainError> {
    CalendarDate::parse(text).ok_or_else(|| DomainError::invalid(path, "expected a calendar date"))
}

/// A task id given as a command argument.
pub fn task_id(text: &str) -> Result<Id, DomainError> {
    Id::parse(text).ok_or_else(|| DomainError::invalid("id", "expected a UUIDv7 id"))
}

/// An intake session id given as a command argument.
pub fn session_id(text: &str) -> Result<Id, DomainError> {
    Id::parse(text).ok_or_else(|| DomainError::invalid("id", "expected a UUIDv7 id"))
}

/// Accepts a field that may be absent, `null` or a value: `None` when
/// absent, `Some(None)` for `null` (with `#[serde(default)]`).
fn present<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerTaskOrigin {
    /// `notice` (`[source_id, external_id]`) or `cybercampus`
    /// (`[course_key, category, item_id]`).
    pub kind: String,
    pub reference: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerSession {
    pub min_minutes: u16,
    pub max_minutes: u16,
}

impl From<PlannerSession> for SessionWindow {
    fn from(session: PlannerSession) -> Self {
        SessionWindow {
            min_minutes: session.min_minutes,
            max_minutes: session.max_minutes,
        }
    }
}

/// A task as the planner keeps it. `due_at` is the stored instant of any due;
/// for an all-day due (`due_all_day`) it is the start of the next day in the
/// owner's zone and `due_date` is the day itself. `document_id` is the
/// notice a notice origin names, while that notice is outside 휴지통.
/// `estimate` is its current estimate with its base, `None` without one.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerTask {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub description: Option<String>,
    pub status: &'static str,
    pub due_at: Option<String>,
    pub due_all_day: bool,
    pub due_date: Option<String>,
    pub reminder_minutes: Option<u16>,
    pub origin: Option<PlannerTaskOrigin>,
    pub document_id: Option<i64>,
    pub splittable: bool,
    pub session: Option<PlannerSession>,
    pub priority: u8,
    pub depends_on: Vec<String>,
    pub estimate: Option<PlannerTaskEstimate>,
    pub version: u32,
    pub created_at: String,
    pub updated_at: String,
}

impl PlannerTask {
    /// The task as the commands return it, its notice resolved on `unit`'s
    /// connection the way the calendar's todos are and its estimate read
    /// there.
    pub fn read(unit: &Unit<'_>, task: &Task, zone: &OwnerZone) -> Result<Self, AppError> {
        let document_id =
            crate::storage::calendar::linked_document(unit.connection, task.origin.as_ref())?;
        let estimate = PlannerTaskEstimate::read(unit, &task.id)?;
        Ok(Self::new(task, zone, document_id, estimate))
    }

    fn new(
        task: &Task,
        zone: &OwnerZone,
        document_id: Option<i64>,
        estimate: Option<PlannerTaskEstimate>,
    ) -> Self {
        Self {
            id: task.id.to_string(),
            project_id: task.project_id.to_string(),
            title: task.title.clone(),
            description: task.description.clone(),
            status: task.status.as_str(),
            due_at: task.due_at.map(|at| at.to_rfc3339()),
            due_all_day: task.due_all_day,
            due_date: task
                .due_all_day
                .then(|| zone.due_date(task))
                .flatten()
                .map(|date| date.to_string()),
            reminder_minutes: task.reminder_minutes.map(|minutes| minutes.get()),
            origin: task.origin.as_ref().map(|origin| PlannerTaskOrigin {
                kind: origin.kind.as_str().into(),
                reference: origin.reference.clone(),
            }),
            document_id,
            splittable: task.splittable,
            session: task.session.map(|session| PlannerSession {
                min_minutes: session.min_minutes,
                max_minutes: session.max_minutes,
            }),
            priority: task.priority.get(),
            depends_on: task.depends_on.iter().map(Id::to_string).collect(),
            estimate,
            version: task.version.get(),
            created_at: task.created_at.to_rfc3339(),
            updated_at: task.updated_at.to_rfc3339(),
        }
    }
}

/// One page of `planner_list_tasks`; `next_cursor` is null on the last.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PlannerTaskPage {
    pub items: Vec<PlannerTask>,
    pub next_cursor: Option<String>,
}

impl PlannerTaskPage {
    pub fn read(unit: &Unit<'_>, page: &Page<Task>, zone: &OwnerZone) -> Result<Self, AppError> {
        Ok(Self {
            items: page
                .items
                .iter()
                .map(|task| PlannerTask::read(unit, task, zone))
                .collect::<Result<_, _>>()?,
            next_cursor: page.next_cursor.clone(),
        })
    }
}

/// `listTasks`: live tasks oldest first, optionally of one project or status.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerTaskQuery {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

impl PlannerTaskQuery {
    pub fn to_domain(&self) -> Result<(TaskFilter, PageQuery), DomainError> {
        let mut issues = Issues::default();
        let filter = TaskFilter {
            project_id: self
                .project_id
                .as_deref()
                .and_then(|text| issues.id("project_id", text)),
            status: self.status.as_deref().and_then(|text| issues.status(text)),
        };
        issues.finish((
            filter,
            PageQuery {
                cursor: self.cursor.clone(),
                limit: self.limit,
            },
        ))
    }
}

/// `createTask`. Without `project_id` the task goes to the Inbox. A due is
/// `due_at` (a moment) or `due_date` (a whole local day), not both.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerTaskCreate {
    #[serde(default)]
    pub project_id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub due_at: Option<String>,
    #[serde(default)]
    pub due_date: Option<String>,
    #[serde(default)]
    pub reminder_minutes: Option<i64>,
    #[serde(default)]
    pub origin: Option<PlannerTaskOrigin>,
    #[serde(default)]
    pub splittable: Option<bool>,
    #[serde(default)]
    pub session: Option<PlannerSession>,
    #[serde(default)]
    pub priority: Option<i64>,
    #[serde(default)]
    pub depends_on: Option<Vec<String>>,
}

impl PlannerTaskCreate {
    pub fn to_domain(&self) -> Result<TaskCreate, DomainError> {
        let mut issues = Issues::default();
        let create = TaskCreate {
            project_id: self
                .project_id
                .as_deref()
                .and_then(|text| issues.id("project_id", text)),
            title: self.title.clone(),
            description: self.description.clone(),
            status: self.status.as_deref().and_then(|text| issues.status(text)),
            due_at: self.due_at.clone(),
            due_date: self.due_date.clone(),
            reminder_minutes: self.reminder_minutes,
            origin: self
                .origin
                .as_ref()
                .and_then(|origin| issues.origin(origin)),
            splittable: self.splittable,
            session: self.session.map(SessionWindow::from),
            priority: self.priority.and_then(|value| issues.priority(value)),
            depends_on: self.depends_on.as_ref().map(|ids| {
                ids.iter()
                    .filter_map(|text| issues.id("depends_on", text))
                    .collect()
            }),
        };
        issues.finish(create)
    }
}

/// `updateTask`: only the fields present change. For nullable fields `null`
/// clears; `null` in `due_at` or `due_date` clears the due, whichever kind
/// it is (and with it the reminder).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerTaskPatch {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default, deserialize_with = "present")]
    pub description: Option<Option<String>>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default, deserialize_with = "present")]
    pub due_at: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    pub due_date: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    pub reminder_minutes: Option<Option<i64>>,
    #[serde(default, deserialize_with = "present")]
    pub origin: Option<Option<PlannerTaskOrigin>>,
    #[serde(default)]
    pub splittable: Option<bool>,
    #[serde(default, deserialize_with = "present")]
    pub session: Option<Option<PlannerSession>>,
    #[serde(default)]
    pub priority: Option<i64>,
    #[serde(default)]
    pub depends_on: Option<Vec<String>>,
}

impl PlannerTaskPatch {
    pub fn to_domain(&self) -> Result<TaskPatch, DomainError> {
        let mut issues = Issues::default();
        let patch = TaskPatch {
            project_id: self
                .project_id
                .as_deref()
                .and_then(|text| issues.id("project_id", text)),
            title: self.title.clone(),
            description: self.description.clone(),
            status: self.status.as_deref().and_then(|text| issues.status(text)),
            due_at: self.due_at.clone(),
            due_date: self.due_date.clone(),
            reminder_minutes: self.reminder_minutes,
            origin: self
                .origin
                .as_ref()
                .map(|origin| origin.as_ref().and_then(|origin| issues.origin(origin))),
            splittable: self.splittable,
            session: self.session.map(|session| session.map(SessionWindow::from)),
            priority: self.priority.and_then(|value| issues.priority(value)),
            depends_on: self.depends_on.as_ref().map(|ids| {
                ids.iter()
                    .filter_map(|text| issues.id("depends_on", text))
                    .collect()
            }),
        };
        issues.finish(patch)
    }
}

/// A weekly window: ISO weekday (1 Monday … 7 Sunday), `HH:MM` bounds
/// (`end_local` may be `24:00`), kind `work` or `focus`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerAvailabilityRule {
    pub weekday: u8,
    pub start_local: String,
    pub end_local: String,
    pub kind: String,
}

/// One day that differs from its weekday: `off` (all day without times) or
/// `extra` (with both times).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerAvailabilityException {
    pub date: String,
    pub kind: String,
    #[serde(default)]
    pub start_local: Option<String>,
    #[serde(default)]
    pub end_local: Option<String>,
}

/// Limits of a working day; `risk_level` `p50` or `p90`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerAvailabilityPrefs {
    pub max_daily_focus_min: u32,
    pub break_after_min: u32,
    pub break_min: u32,
    pub day_start_local: String,
    pub day_end_local: String,
    pub risk_level: String,
}

/// The owner's available hours. `version` is the availability version, which
/// changing the hours or an appointment moves; `planner_put_availability`
/// and a plan approval name it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlannerAvailability {
    pub version: u32,
    pub time_zone: String,
    pub rules: Vec<PlannerAvailabilityRule>,
    pub exceptions: Vec<PlannerAvailabilityException>,
    pub prefs: PlannerAvailabilityPrefs,
}

impl From<&Availability> for PlannerAvailability {
    fn from(hours: &Availability) -> Self {
        Self {
            version: hours.version.get(),
            time_zone: hours.time_zone.clone(),
            rules: hours
                .rules
                .iter()
                .map(|rule| PlannerAvailabilityRule {
                    weekday: rule.weekday,
                    start_local: rule.start.to_string(),
                    end_local: rule.end.to_string(),
                    kind: rule.kind.as_str().into(),
                })
                .collect(),
            exceptions: hours
                .exceptions
                .iter()
                .map(|exception| PlannerAvailabilityException {
                    date: exception.date.to_string(),
                    kind: exception.kind.as_str().into(),
                    start_local: exception.start.map(|time| time.to_string()),
                    end_local: exception.end.map(|time| time.to_string()),
                })
                .collect(),
            prefs: PlannerAvailabilityPrefs {
                max_daily_focus_min: hours.prefs.max_daily_focus_min,
                break_after_min: hours.prefs.break_after_min,
                break_min: hours.prefs.break_min,
                day_start_local: hours.prefs.day_start.to_string(),
                day_end_local: hours.prefs.day_end.to_string(),
                risk_level: hours.prefs.risk_level.as_str().into(),
            },
        }
    }
}

/// `putAvailability`: replaces everything but the version.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerAvailabilityPut {
    pub time_zone: String,
    pub rules: Vec<PlannerAvailabilityRule>,
    pub exceptions: Vec<PlannerAvailabilityException>,
    pub prefs: PlannerAvailabilityPrefs,
}

impl PlannerAvailabilityPut {
    pub fn to_domain(&self) -> Result<AvailabilityPut, DomainError> {
        let mut issues = Issues::default();
        if !is_iana_time_zone(&self.time_zone) {
            issues.push("/time_zone", "timeZone must name a time zone");
        }
        let mut rules = Vec::with_capacity(self.rules.len());
        for (index, rule) in self.rules.iter().enumerate() {
            let kind = AvailabilityKind::parse(&rule.kind);
            if kind.is_none() {
                issues.push(format!("/rules/{index}/kind"), "kind must be work or focus");
            }
            let start = issues.time(format!("/rules/{index}/start_local"), &rule.start_local);
            let end = issues.time(format!("/rules/{index}/end_local"), &rule.end_local);
            if let (Some(kind), Some(start), Some(end)) = (kind, start, end) {
                rules.push(AvailabilityRule {
                    weekday: rule.weekday,
                    start,
                    end,
                    kind,
                });
            }
        }
        let mut exceptions = Vec::with_capacity(self.exceptions.len());
        for (index, exception) in self.exceptions.iter().enumerate() {
            let date = CalendarDate::parse(&exception.date);
            if date.is_none() {
                issues.push(
                    format!("/exceptions/{index}/date"),
                    "date must be a calendar date",
                );
            }
            let kind = ExceptionKind::parse(&exception.kind);
            if kind.is_none() {
                issues.push(
                    format!("/exceptions/{index}/kind"),
                    "kind must be off or extra",
                );
            }
            let mut optional = |name: &str, text: &Option<String>| match text {
                None => Some(None),
                Some(text) => issues
                    .time(format!("/exceptions/{index}/{name}"), text)
                    .map(Some),
            };
            let start = optional("start_local", &exception.start_local);
            let end = optional("end_local", &exception.end_local);
            if let (Some(date), Some(kind), Some(start), Some(end)) = (date, kind, start, end) {
                exceptions.push(AvailabilityException {
                    date,
                    kind,
                    start,
                    end,
                });
            }
        }
        let prefs = &self.prefs;
        let day_start = issues.time("/prefs/day_start_local".into(), &prefs.day_start_local);
        let day_end = issues.time("/prefs/day_end_local".into(), &prefs.day_end_local);
        let risk_level = RiskLevel::parse(&prefs.risk_level);
        if risk_level.is_none() {
            issues.push("/prefs/risk_level", "riskLevel must be p50 or p90");
        }
        let prefs = match (day_start, day_end, risk_level) {
            (Some(day_start), Some(day_end), Some(risk_level)) => AvailabilityPrefs {
                max_daily_focus_min: prefs.max_daily_focus_min,
                break_after_min: prefs.break_after_min,
                break_min: prefs.break_min,
                day_start,
                day_end,
                risk_level,
            },
            _ => AvailabilityPrefs::default(),
        };
        issues.finish(AvailabilityPut {
            time_zone: self.time_zone.clone(),
            rules,
            exceptions,
            prefs,
        })
    }
}
