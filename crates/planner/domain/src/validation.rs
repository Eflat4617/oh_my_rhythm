//! Task and project input rules that a JSON schema cannot express.
//!
//! A port of `packages/provider-native/src/in-memory/validation.ts`, the
//! reference behaviour of the native task repository. Shape checks (types,
//! integer ranges, id syntax) are done against the contract schema before a
//! request reaches these functions.

use crate::{
    CalendarDate, DomainError, Id, Instant, ReminderMinutes, SessionWindow, TaskCreate, TaskOrigin,
    TaskPatch, TaskPriority, TaskStatus, is_blank_js, utf16_len,
};

pub const MAX_TITLE_LENGTH: usize = 200;
pub const MAX_DESCRIPTION_LENGTH: usize = 20_000;
/// Longest part of an origin reference, in UTF-16 code units. Far above the
/// natural keys it holds (board ids, notice ids, course keys).
pub const MAX_ORIGIN_PART_LENGTH: usize = 1_000;

/// A validated due: a moment, or a whole day that the app places in the
/// owner's time zone (the domain has no time zones).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskDue {
    At(Instant),
    Day(CalendarDate),
}

impl TaskDue {
    #[must_use]
    pub fn is_all_day(self) -> bool {
        matches!(self, TaskDue::Day(_))
    }
}

/// A validated task creation with defaults applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedTaskCreate {
    pub project_id: Option<Id>,
    pub title: String,
    pub description: Option<String>,
    pub status: TaskStatus,
    pub due: Option<TaskDue>,
    pub reminder_minutes: Option<ReminderMinutes>,
    pub origin: Option<TaskOrigin>,
    pub splittable: bool,
    pub session: Option<SessionWindow>,
    pub priority: TaskPriority,
    pub depends_on: Vec<Id>,
}

/// A validated partial update; see [`TaskPatch`] for the nested options.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NormalizedTaskPatch {
    pub project_id: Option<Id>,
    pub title: Option<String>,
    pub description: Option<Option<String>>,
    pub status: Option<TaskStatus>,
    /// `Some(None)` clears the due, whichever kind it is.
    pub due: Option<Option<TaskDue>>,
    pub reminder_minutes: Option<Option<ReminderMinutes>>,
    pub origin: Option<Option<TaskOrigin>>,
    pub splittable: Option<bool>,
    pub session: Option<Option<SessionWindow>>,
    pub priority: Option<TaskPriority>,
    pub depends_on: Option<Vec<Id>>,
}

/// Refuses text that holds U+0000.
///
/// The contract's schemas let the character through (it is a character, and
/// not a blank one), but it is not text a data file keeps faithfully:
/// SQLite's text functions stop at it, so a title of one NUL has length 0
/// to the schema's own checks. Without this rule such a request ended as a
/// storage error (500). `path` names the field in the answer.
pub fn ensure_no_nul(path: &str, text: &str) -> Result<(), DomainError> {
    if text.contains('\0') {
        return Err(DomainError::invalid(
            path,
            &format!("{path} must not contain the NUL character"),
        ));
    }
    Ok(())
}

fn validate_title(title: &str) -> Result<(), DomainError> {
    if is_blank_js(title) {
        return Err(DomainError::invalid("title", "title must not be empty"));
    }
    ensure_no_nul("title", title)?;
    if utf16_len(title) > MAX_TITLE_LENGTH {
        return Err(DomainError::invalid(
            "title",
            &format!("title must be at most {MAX_TITLE_LENGTH} characters"),
        ));
    }
    Ok(())
}

/// Project titles follow the task title rule.
pub fn validate_project_title(title: &str) -> Result<(), DomainError> {
    validate_title(title)
}

fn validate_description(description: &str) -> Result<(), DomainError> {
    ensure_no_nul("description", description)?;
    if utf16_len(description) > MAX_DESCRIPTION_LENGTH {
        return Err(DomainError::invalid(
            "description",
            &format!("description must be at most {MAX_DESCRIPTION_LENGTH} characters"),
        ));
    }
    Ok(())
}

fn validate_due_at(text: &str) -> Result<Instant, DomainError> {
    Instant::parse_rfc3339(text).map_err(|error| DomainError::invalid("dueAt", error.message()))
}

fn validate_due_date(text: &str) -> Result<CalendarDate, DomainError> {
    CalendarDate::parse(text).ok_or_else(|| {
        DomainError::invalid("dueDate", "dueDate must be a calendar date (YYYY-MM-DD)")
    })
}

fn both_dues() -> DomainError {
    DomainError::invalid("dueDate", "dueAt and dueDate cannot both be set")
}

fn validate_reminder(value: i64) -> Result<ReminderMinutes, DomainError> {
    ReminderMinutes::new(value).ok_or_else(|| {
        DomainError::invalid(
            "reminderMinutes",
            "reminderMinutes must be one of 0, 10, 30, 60 and 1440",
        )
    })
}

/// The rule between a due and its reminder: a reminder needs a due, and an
/// all-day due allows only [`ReminderMinutes::ALL_DAY`]. `due_all_day` is
/// `None` when the task has no due after the change, else whether that due
/// is a whole day; a patch is checked against the stored task this way.
pub fn check_reminder(
    due_all_day: Option<bool>,
    reminder: Option<ReminderMinutes>,
) -> Result<(), DomainError> {
    match (due_all_day, reminder) {
        (None, Some(_)) => Err(DomainError::invalid(
            "reminderMinutes",
            "reminderMinutes needs a due",
        )),
        (Some(true), Some(reminder)) if !reminder.fits_all_day() => Err(DomainError::invalid(
            "reminderMinutes",
            "reminderMinutes must be 0 or 1440 for an all-day due",
        )),
        _ => Ok(()),
    }
}

/// A reference has the parts its kind names, each of them text a key can be.
/// Paths are `origin.ref`.
///
/// # Errors
///
/// `validation_failed` when a part is missing, blank, holds NUL or is too long.
pub fn validate_task_origin(origin: &TaskOrigin) -> Result<(), DomainError> {
    let expected = origin.kind.reference_parts();
    if origin.reference.len() != expected {
        return Err(DomainError::invalid(
            "origin.ref",
            &format!(
                "origin.ref must have {expected} parts for a {} origin",
                origin.kind.as_str()
            ),
        ));
    }
    for part in &origin.reference {
        if is_blank_js(part) {
            return Err(DomainError::invalid(
                "origin.ref",
                "origin.ref parts must not be empty",
            ));
        }
        ensure_no_nul("origin.ref", part)?;
        if utf16_len(part) > MAX_ORIGIN_PART_LENGTH {
            return Err(DomainError::invalid(
                "origin.ref",
                &format!("origin.ref parts must be at most {MAX_ORIGIN_PART_LENGTH} characters"),
            ));
        }
    }
    Ok(())
}

fn validate_session(session: SessionWindow) -> Result<SessionWindow, DomainError> {
    for (path, minutes) in [
        ("session.minMinutes", session.min_minutes),
        ("session.maxMinutes", session.max_minutes),
    ] {
        if !(1..=1440).contains(&minutes) {
            return Err(DomainError::invalid(
                path,
                "expected an integer between 1 and 1440",
            ));
        }
    }
    if session.min_minutes > session.max_minutes {
        return Err(DomainError::invalid(
            "session",
            "minMinutes must not exceed maxMinutes",
        ));
    }
    Ok(session)
}

/// Removes repeated ids, keeping the first occurrence of each.
fn dedupe(ids: &[Id]) -> Vec<Id> {
    let mut unique: Vec<Id> = Vec::with_capacity(ids.len());
    for id in ids {
        if !unique.contains(id) {
            unique.push(id.clone());
        }
    }
    unique
}

/// Validates a creation request and fills the defaults: status `todo`,
/// not splittable, priority 2, no dependencies.
///
/// The checks of the reference's fields come first and in its order; the
/// fork's fields (all-day due, reminder, origin) are checked after them.
pub fn validate_task_create(input: &TaskCreate) -> Result<NormalizedTaskCreate, DomainError> {
    if let Some(description) = &input.description {
        validate_description(description)?;
    }
    let due_at = input.due_at.as_deref().map(validate_due_at).transpose()?;
    let session = input.session.map(validate_session).transpose()?;
    validate_title(&input.title)?;
    let due = match (due_at, input.due_date.as_deref()) {
        (Some(_), Some(_)) => return Err(both_dues()),
        (Some(at), None) => Some(TaskDue::At(at)),
        (None, Some(text)) => Some(TaskDue::Day(validate_due_date(text)?)),
        (None, None) => None,
    };
    let reminder_minutes = input.reminder_minutes.map(validate_reminder).transpose()?;
    check_reminder(due.map(TaskDue::is_all_day), reminder_minutes)?;
    if let Some(origin) = &input.origin {
        validate_task_origin(origin)?;
    }
    Ok(NormalizedTaskCreate {
        project_id: input.project_id.clone(),
        title: input.title.clone(),
        description: input.description.clone(),
        status: input.status.unwrap_or(TaskStatus::Todo),
        due,
        reminder_minutes,
        origin: input.origin.clone(),
        splittable: input.splittable.unwrap_or(false),
        session,
        priority: input.priority.unwrap_or(TaskPriority::DEFAULT),
        depends_on: input.depends_on.as_deref().map(dedupe).unwrap_or_default(),
    })
}

/// Validates the fields a patch carries; absent fields stay absent.
///
/// A due given as `dueAt` or `dueDate` replaces the stored one whatever its
/// kind; `null` in either clears it. Whether a reminder fits the due is a
/// rule over the stored task too, so the use-case checks it
/// ([`check_reminder`]).
pub fn validate_task_patch(patch: &TaskPatch) -> Result<NormalizedTaskPatch, DomainError> {
    if let Some(title) = &patch.title {
        validate_title(title)?;
    }
    if let Some(Some(description)) = &patch.description {
        validate_description(description)?;
    }
    let due_at = match &patch.due_at {
        None => None,
        Some(None) => Some(None),
        Some(Some(text)) => Some(Some(validate_due_at(text)?)),
    };
    let session = match patch.session {
        None => None,
        Some(None) => Some(None),
        Some(Some(session)) => Some(Some(validate_session(session)?)),
    };
    let due_date = match &patch.due_date {
        None => None,
        Some(None) => Some(None),
        Some(Some(text)) => Some(Some(validate_due_date(text)?)),
    };
    let due = match (due_at, due_date) {
        (Some(Some(_)), Some(Some(_))) => return Err(both_dues()),
        (Some(Some(at)), _) => Some(Some(TaskDue::At(at))),
        (_, Some(Some(day))) => Some(Some(TaskDue::Day(day))),
        (Some(None), _) | (_, Some(None)) => Some(None),
        (None, None) => None,
    };
    let reminder_minutes = match patch.reminder_minutes {
        None => None,
        Some(None) => Some(None),
        Some(Some(value)) => Some(Some(validate_reminder(value)?)),
    };
    if let Some(Some(origin)) = &patch.origin {
        validate_task_origin(origin)?;
    }
    Ok(NormalizedTaskPatch {
        project_id: patch.project_id.clone(),
        title: patch.title.clone(),
        description: patch.description.clone(),
        status: patch.status,
        due,
        reminder_minutes,
        origin: patch.origin.clone(),
        splittable: patch.splittable,
        session,
        priority: patch.priority,
        depends_on: patch.depends_on.as_deref().map(dedupe),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ValidationIssue;

    fn id(last: char) -> Id {
        Id::parse(&format!("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c5{last}")).unwrap()
    }

    /// A timed due as RFC 3339 text.
    fn due_text(due: Option<TaskDue>) -> String {
        match due {
            Some(TaskDue::At(at)) => at.to_rfc3339(),
            other => panic!("expected a timed due, got {other:?}"),
        }
    }

    fn issue(error: DomainError) -> ValidationIssue {
        match error {
            DomainError::ValidationFailed(mut issues) => issues.remove(0),
            other => panic!("expected a validation error, got {other:?}"),
        }
    }

    #[test]
    fn create_applies_the_defaults() {
        let normalized = validate_task_create(&TaskCreate {
            title: "Read papers".into(),
            ..TaskCreate::default()
        })
        .unwrap();
        assert_eq!(normalized.status, TaskStatus::Todo);
        assert!(!normalized.splittable);
        assert_eq!(normalized.priority, TaskPriority::DEFAULT);
        assert!(normalized.depends_on.is_empty());
        assert_eq!(normalized.due, None);
        assert_eq!(normalized.reminder_minutes, None);
        assert_eq!(normalized.origin, None);
    }

    #[test]
    fn create_normalises_the_due_time_and_dedupes_dependencies() {
        let normalized = validate_task_create(&TaskCreate {
            title: "Read papers".into(),
            due_at: Some("2026-11-20T23:59:00+09:00".into()),
            depends_on: Some(vec![id('5'), id('6'), id('5')]),
            ..TaskCreate::default()
        })
        .unwrap();
        assert_eq!(due_text(normalized.due), "2026-11-20T14:59:00.000Z");
        assert_eq!(normalized.depends_on, vec![id('5'), id('6')]);
    }

    #[test]
    fn blank_and_overlong_titles_are_rejected() {
        let blank = validate_task_create(&TaskCreate {
            title: " \u{3000}\t".into(),
            ..TaskCreate::default()
        });
        assert_eq!(
            issue(blank.unwrap_err()),
            ValidationIssue::new("title", "title must not be empty")
        );

        let long = validate_task_create(&TaskCreate {
            title: "가".repeat(201),
            ..TaskCreate::default()
        });
        assert_eq!(
            issue(long.unwrap_err()),
            ValidationIssue::new("title", "title must be at most 200 characters")
        );

        // 101 emoji are 101 characters for a JSON schema but 202 UTF-16 units.
        let emoji = validate_project_title(&"😀".repeat(101));
        assert_eq!(issue(emoji.unwrap_err()).path, "title");
        assert!(validate_project_title(&"가".repeat(200)).is_ok());
    }

    #[test]
    fn text_with_a_nul_character_is_rejected_wherever_it_is() {
        for title in ["\0", "a\0b", "\0title", "title\0"] {
            let create = TaskCreate {
                title: title.into(),
                ..TaskCreate::default()
            };
            assert_eq!(
                issue(validate_task_create(&create).unwrap_err()),
                ValidationIssue::new("title", "title must not contain the NUL character"),
                "{title:?}"
            );
            assert!(validate_project_title(title).is_err(), "{title:?}");
            let patch = TaskPatch {
                title: Some(title.into()),
                ..TaskPatch::default()
            };
            assert!(validate_task_patch(&patch).is_err(), "{title:?}");
        }
        let described = TaskCreate {
            title: "x".into(),
            description: Some("first line\0second".into()),
            ..TaskCreate::default()
        };
        assert_eq!(
            issue(validate_task_create(&described).unwrap_err()),
            ValidationIssue::new(
                "description",
                "description must not contain the NUL character"
            )
        );
        let patch = TaskPatch {
            description: Some(Some("\0".into())),
            ..TaskPatch::default()
        };
        assert!(validate_task_patch(&patch).is_err());

        // Other control characters and every other character are text.
        for title in ["a\tb", "a\u{1}b", "a\u{7f}b", "\u{feff}x", "논문 🙂"] {
            assert!(validate_project_title(title).is_ok(), "{title:?}");
        }
        assert!(ensure_no_nul("locale", "ko-KR").is_ok());
    }

    #[test]
    fn impossible_due_times_and_inverted_sessions_are_rejected() {
        let due = validate_task_create(&TaskCreate {
            title: "x".into(),
            due_at: Some("2026-02-30T00:00:00Z".into()),
            ..TaskCreate::default()
        });
        assert_eq!(
            issue(due.unwrap_err()),
            ValidationIssue::new("dueAt", "invalid calendar date-time")
        );

        let session = validate_task_create(&TaskCreate {
            title: "x".into(),
            session: Some(SessionWindow {
                min_minutes: 90,
                max_minutes: 30,
            }),
            ..TaskCreate::default()
        });
        assert_eq!(
            issue(session.unwrap_err()),
            ValidationIssue::new("session", "minMinutes must not exceed maxMinutes")
        );

        let zero = validate_task_create(&TaskCreate {
            title: "x".into(),
            session: Some(SessionWindow {
                min_minutes: 0,
                max_minutes: 30,
            }),
            ..TaskCreate::default()
        });
        assert_eq!(issue(zero.unwrap_err()).path, "session.minMinutes");
    }

    #[test]
    fn patch_keeps_absent_fields_absent_and_distinguishes_clear_from_set() {
        let normalized = validate_task_patch(&TaskPatch {
            description: Some(None),
            due_at: Some(Some("2026-11-20T14:59:00Z".into())),
            ..TaskPatch::default()
        })
        .unwrap();
        assert_eq!(normalized.title, None);
        assert_eq!(normalized.description, Some(None));
        assert_eq!(
            due_text(normalized.due.unwrap()),
            "2026-11-20T14:59:00.000Z"
        );
        assert_eq!(normalized.session, None);
    }

    fn day(text: &str) -> CalendarDate {
        CalendarDate::parse(text).unwrap()
    }

    fn origin(kind: crate::TaskOriginKind, parts: &[&str]) -> TaskOrigin {
        TaskOrigin {
            kind,
            reference: parts.iter().map(|&part| part.to_owned()).collect(),
        }
    }

    #[test]
    fn an_all_day_due_is_a_calendar_date_and_excludes_a_timed_one() {
        let all_day = validate_task_create(&TaskCreate {
            title: "x".into(),
            due_date: Some("2026-11-20".into()),
            reminder_minutes: Some(1440),
            ..TaskCreate::default()
        })
        .unwrap();
        assert_eq!(all_day.due, Some(TaskDue::Day(day("2026-11-20"))));
        assert!(all_day.due.unwrap().is_all_day());
        assert_eq!(
            all_day.reminder_minutes.map(ReminderMinutes::get),
            Some(1440)
        );

        for text in [
            "2026-02-30",
            "2026-11-20T00:00:00Z",
            "20261120",
            "",
            " 2026-11-20",
        ] {
            let refused = validate_task_create(&TaskCreate {
                title: "x".into(),
                due_date: Some(text.into()),
                ..TaskCreate::default()
            });
            assert_eq!(
                issue(refused.unwrap_err()),
                ValidationIssue::new("dueDate", "dueDate must be a calendar date (YYYY-MM-DD)"),
                "{text:?}"
            );
        }
        let both = validate_task_create(&TaskCreate {
            title: "x".into(),
            due_at: Some("2026-11-20T09:00:00Z".into()),
            due_date: Some("2026-11-20".into()),
            ..TaskCreate::default()
        });
        assert_eq!(
            issue(both.unwrap_err()),
            ValidationIssue::new("dueDate", "dueAt and dueDate cannot both be set")
        );
    }

    #[test]
    fn reminders_take_listed_values_need_a_due_and_fit_an_all_day_one() {
        let create = |due_at: Option<&str>, due_date: Option<&str>, minutes: i64| {
            validate_task_create(&TaskCreate {
                title: "x".into(),
                due_at: due_at.map(str::to_owned),
                due_date: due_date.map(str::to_owned),
                reminder_minutes: Some(minutes),
                ..TaskCreate::default()
            })
        };
        let timed = Some("2026-11-20T09:00:00+09:00");
        for minutes in [0, 10, 30, 60, 1440] {
            let normalized = create(timed, None, minutes).unwrap();
            assert_eq!(
                normalized.reminder_minutes.map(|r| i64::from(r.get())),
                Some(minutes)
            );
        }
        for minutes in [0, 1440] {
            assert!(
                create(None, Some("2026-11-20"), minutes).is_ok(),
                "{minutes}"
            );
        }
        for minutes in [10, 30, 60] {
            assert_eq!(
                issue(create(None, Some("2026-11-20"), minutes).unwrap_err()),
                ValidationIssue::new(
                    "reminderMinutes",
                    "reminderMinutes must be 0 or 1440 for an all-day due"
                ),
                "{minutes}"
            );
        }
        for minutes in [-10, 1, 15, 120, 1439, 2880] {
            assert_eq!(
                issue(create(timed, None, minutes).unwrap_err()),
                ValidationIssue::new(
                    "reminderMinutes",
                    "reminderMinutes must be one of 0, 10, 30, 60 and 1440"
                ),
                "{minutes}"
            );
        }
        assert_eq!(
            issue(create(None, None, 10).unwrap_err()),
            ValidationIssue::new("reminderMinutes", "reminderMinutes needs a due")
        );

        // The rule on its own, as a patch use-case applies it to a stored task.
        let ten = ReminderMinutes::new(10);
        assert!(check_reminder(Some(false), ten).is_ok());
        assert!(check_reminder(None, None).is_ok());
        assert!(check_reminder(Some(true), None).is_ok());
        assert!(check_reminder(Some(true), ReminderMinutes::new(0)).is_ok());
        assert!(check_reminder(Some(true), ten).is_err());
        assert!(check_reminder(None, ten).is_err());
    }

    #[test]
    fn an_origin_has_the_parts_of_its_kind_and_each_is_a_key() {
        use crate::TaskOriginKind::{Cybercampus, Notice};
        let create = |origin: TaskOrigin| {
            validate_task_create(&TaskCreate {
                title: "x".into(),
                origin: Some(origin),
                ..TaskCreate::default()
            })
        };
        let notice = origin(Notice, &["sogang-notice", "12345"]);
        assert_eq!(create(notice.clone()).unwrap().origin, Some(notice));
        let task = origin(Cybercampus, &["2026-2-CSE1001-01", "assignment", "77"]);
        assert_eq!(create(task.clone()).unwrap().origin, Some(task));

        for (kind, parts, message) in [
            (
                Notice,
                vec!["only-one"],
                "origin.ref must have 2 parts for a notice origin",
            ),
            (
                Notice,
                vec!["a", "b", "c"],
                "origin.ref must have 2 parts for a notice origin",
            ),
            (
                Cybercampus,
                vec!["course", "assignment"],
                "origin.ref must have 3 parts for a cybercampus origin",
            ),
            (
                Cybercampus,
                vec![],
                "origin.ref must have 3 parts for a cybercampus origin",
            ),
            (
                Notice,
                vec!["board", ""],
                "origin.ref parts must not be empty",
            ),
            (
                Notice,
                vec![" \u{3000}", "1"],
                "origin.ref parts must not be empty",
            ),
            (
                Notice,
                vec!["board", "1\u{0}2"],
                "origin.ref must not contain the NUL character",
            ),
        ] {
            let refused = create(origin(kind, &parts));
            assert_eq!(
                issue(refused.unwrap_err()),
                ValidationIssue::new("origin.ref", message),
                "{parts:?}"
            );
        }
        let long = "가".repeat(MAX_ORIGIN_PART_LENGTH + 1);
        assert_eq!(
            issue(create(origin(Notice, &["board", &long])).unwrap_err()),
            ValidationIssue::new(
                "origin.ref",
                "origin.ref parts must be at most 1000 characters"
            )
        );
        let longest = "가".repeat(MAX_ORIGIN_PART_LENGTH);
        assert!(create(origin(Notice, &["board", &longest])).is_ok());
    }

    #[test]
    fn a_patch_sets_either_kind_of_due_and_null_in_either_clears_it() {
        let patch = |due_at: Option<Option<&str>>, due_date: Option<Option<&str>>| {
            validate_task_patch(&TaskPatch {
                due_at: due_at.map(|value| value.map(str::to_owned)),
                due_date: due_date.map(|value| value.map(str::to_owned)),
                ..TaskPatch::default()
            })
        };
        let at = "2026-11-20T09:00:00Z";
        let all_day = Some(Some(TaskDue::Day(day("2026-11-20"))));
        assert_eq!(patch(None, None).unwrap().due, None);
        assert_eq!(patch(None, Some(Some("2026-11-20"))).unwrap().due, all_day);
        assert_eq!(
            patch(Some(None), Some(Some("2026-11-20"))).unwrap().due,
            all_day
        );
        assert_eq!(
            due_text(patch(Some(Some(at)), Some(None)).unwrap().due.unwrap()),
            "2026-11-20T09:00:00.000Z"
        );
        for (due_at, due_date) in [
            (Some(None), None),
            (None, Some(None)),
            (Some(None), Some(None)),
        ] {
            assert_eq!(patch(due_at, due_date).unwrap().due, Some(None));
        }
        assert_eq!(
            issue(patch(Some(Some(at)), Some(Some("2026-11-20"))).unwrap_err()),
            ValidationIssue::new("dueDate", "dueAt and dueDate cannot both be set")
        );
        assert_eq!(
            issue(patch(None, Some(Some("2026-13-01"))).unwrap_err()).path,
            "dueDate"
        );
    }

    #[test]
    fn a_patch_validates_reminder_values_and_origins_it_carries() {
        let cleared = validate_task_patch(&TaskPatch {
            reminder_minutes: Some(None),
            origin: Some(None),
            ..TaskPatch::default()
        })
        .unwrap();
        assert_eq!(
            (cleared.reminder_minutes, cleared.origin),
            (Some(None), Some(None))
        );
        let set = validate_task_patch(&TaskPatch {
            reminder_minutes: Some(Some(30)),
            ..TaskPatch::default()
        })
        .unwrap();
        assert_eq!(set.reminder_minutes, Some(ReminderMinutes::new(30)));
        let refused = validate_task_patch(&TaskPatch {
            reminder_minutes: Some(Some(5)),
            ..TaskPatch::default()
        });
        assert_eq!(issue(refused.unwrap_err()).path, "reminderMinutes");
        let short = validate_task_patch(&TaskPatch {
            origin: Some(Some(origin(crate::TaskOriginKind::Notice, &["board"]))),
            ..TaskPatch::default()
        });
        assert_eq!(issue(short.unwrap_err()).path, "origin.ref");
    }

    #[test]
    fn patch_rejects_a_blank_title_and_an_overlong_description() {
        let title = validate_task_patch(&TaskPatch {
            title: Some("\n".into()),
            ..TaskPatch::default()
        });
        assert_eq!(issue(title.unwrap_err()).path, "title");

        let description = validate_task_patch(&TaskPatch {
            description: Some(Some("a".repeat(MAX_DESCRIPTION_LENGTH + 1))),
            ..TaskPatch::default()
        });
        assert_eq!(issue(description.unwrap_err()).path, "description");
    }
}
