//! What an intake knows about the work: the contract's `IntakeInput`, the
//! nine fields the interview asks about, and the values answers carry.
//!
//! The reference validates these with the contract's JSON schema
//! (`IntakeInputSchema`); the desktop app calls the use-cases without an HTTP
//! layer, so the same rules live here.

use crate::{
    CalendarDate, DomainError, Instant, TaskPriority, ValidationIssue, ensure_no_nul, is_blank_js,
    utf16_len,
};

pub const MAX_INTAKE_TITLE_LENGTH: usize = 200;
pub const MAX_INTAKE_DESCRIPTION_LENGTH: usize = 4_000;
pub const MAX_INTAKE_DELIVERABLE_LENGTH: usize = 2_000;
pub const MAX_PROGRESS_TEXT_LENGTH: usize = 100;
/// Longest text an answer or `prerequisites` may hold.
pub const MAX_ANSWER_TEXT_LENGTH: usize = 2_000;
/// Most items of a list answer, and the longest item.
pub const MAX_ANSWER_LIST_ITEMS: usize = 20;
pub const MAX_ANSWER_LIST_ITEM_LENGTH: usize = 200;
pub const MIN_FOCUS_MINUTES: u16 = 5;
pub const MAX_FOCUS_MINUTES: u16 = 1_440;

/// A field the interview can ask about (`IntakeFieldName`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum IntakeField {
    Deliverable,
    DueAt,
    EstimatedScope,
    CurrentProgress,
    AvailabilityConfirmed,
    Prerequisites,
    Priority,
    MaxFocusMinutes,
    ReviewNeeded,
}

impl IntakeField {
    /// Every field, required ones first, in contract order.
    pub const ALL: [IntakeField; 9] = [
        IntakeField::Deliverable,
        IntakeField::DueAt,
        IntakeField::EstimatedScope,
        IntakeField::CurrentProgress,
        IntakeField::AvailabilityConfirmed,
        IntakeField::Prerequisites,
        IntakeField::Priority,
        IntakeField::MaxFocusMinutes,
        IntakeField::ReviewNeeded,
    ];
    /// The fields the interview tries to fill before decomposing.
    pub const REQUIRED: [IntakeField; 5] = [
        IntakeField::Deliverable,
        IntakeField::DueAt,
        IntakeField::EstimatedScope,
        IntakeField::CurrentProgress,
        IntakeField::AvailabilityConfirmed,
    ];
    pub const OPTIONAL: [IntakeField; 4] = [
        IntakeField::Prerequisites,
        IntakeField::Priority,
        IntakeField::MaxFocusMinutes,
        IntakeField::ReviewNeeded,
    ];

    /// The contract's name (`questionKey`).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            IntakeField::Deliverable => "deliverable",
            IntakeField::DueAt => "dueAt",
            IntakeField::EstimatedScope => "estimatedScope",
            IntakeField::CurrentProgress => "currentProgress",
            IntakeField::AvailabilityConfirmed => "availabilityConfirmed",
            IntakeField::Prerequisites => "prerequisites",
            IntakeField::Priority => "priority",
            IntakeField::MaxFocusMinutes => "maxFocusMinutes",
            IntakeField::ReviewNeeded => "reviewNeeded",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|field| field.as_str() == value)
    }

    #[must_use]
    pub fn is_required(self) -> bool {
        Self::REQUIRED.contains(&self)
    }
}

/// What the user did with a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AnswerAction {
    Answer,
    Skip,
    /// "I don't know".
    Idk,
}

impl AnswerAction {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            AnswerAction::Answer => "answer",
            AnswerAction::Skip => "skip",
            AnswerAction::Idk => "idk",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "answer" => Some(AnswerAction::Answer),
            "skip" => Some(AnswerAction::Skip),
            "idk" => Some(AnswerAction::Idk),
            _ => None,
        }
    }
}

/// An answer's value: the JSON values the contract allows (a string, a
/// number, a boolean, a list of strings or `null`).
#[derive(Debug, Clone, PartialEq)]
pub enum IntakeValue {
    Text(String),
    Number(f64),
    Bool(bool),
    List(Vec<String>),
    Null,
}

impl IntakeValue {
    /// The reference's `isProvided`: `null`, blank text and an empty list say
    /// nothing; a number or a boolean always does (`0` and `false` too).
    #[must_use]
    pub fn is_provided(&self) -> bool {
        match self {
            IntakeValue::Text(text) => !is_blank_js(text),
            IntakeValue::List(items) => !items.is_empty(),
            IntakeValue::Null => false,
            IntakeValue::Number(_) | IntakeValue::Bool(_) => true,
        }
    }

    /// The answer value schema: text and list items within their lengths and
    /// free of NUL, numbers finite.
    fn is_well_formed(&self) -> bool {
        match self {
            IntakeValue::Text(text) => {
                utf16_len(text) <= MAX_ANSWER_TEXT_LENGTH && !text.contains('\0')
            }
            IntakeValue::List(items) => {
                items.len() <= MAX_ANSWER_LIST_ITEMS
                    && items.iter().all(|item| {
                        utf16_len(item) <= MAX_ANSWER_LIST_ITEM_LENGTH && !item.contains('\0')
                    })
            }
            IntakeValue::Number(number) => number.is_finite(),
            IntakeValue::Bool(_) | IntakeValue::Null => true,
        }
    }

    fn integer_in(&self, low: i64, high: i64) -> Option<i64> {
        match self {
            IntakeValue::Number(number)
                if number.fract() == 0.0 && *number >= low as f64 && *number <= high as f64 =>
            {
                // In range and whole, so the conversion is exact.
                Some(*number as i64)
            }
            _ => None,
        }
    }
}

/// How large the work feels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EstimatedScope {
    Small,
    Medium,
    Large,
}

impl EstimatedScope {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            EstimatedScope::Small => "small",
            EstimatedScope::Medium => "medium",
            EstimatedScope::Large => "large",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "small" => Some(EstimatedScope::Small),
            "medium" => Some(EstimatedScope::Medium),
            "large" => Some(EstimatedScope::Large),
            _ => None,
        }
    }
}

/// How much is done: a fraction from 0 to 1, or the user's words.
#[derive(Debug, Clone, PartialEq)]
pub enum CurrentProgress {
    Fraction(f64),
    Text(String),
}

/// The value of an intake field is not one the contract allows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidIntakeValue;

/// What the user said about the work to plan (`IntakeInput`).
///
/// `due_date` is the fork's addition (DECISIONS D4): an all-day due, a local
/// day in the owner's time zone, for work whose source names only a day.
/// It and `due_at` exclude each other, and either one answers `dueAt`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IntakeInput {
    pub title: String,
    pub description: Option<String>,
    pub deliverable: Option<String>,
    pub due_at: Option<Instant>,
    pub due_date: Option<CalendarDate>,
    pub estimated_scope: Option<EstimatedScope>,
    pub current_progress: Option<CurrentProgress>,
    pub availability_confirmed: Option<bool>,
    /// Any answer value; `Some(IntakeValue::Null)` is an explicit `null`.
    pub prerequisites: Option<IntakeValue>,
    pub priority: Option<TaskPriority>,
    pub max_focus_minutes: Option<u16>,
    pub review_needed: Option<bool>,
}

impl IntakeInput {
    /// An input with only a title.
    #[must_use]
    pub fn titled(title: &str) -> Self {
        Self {
            title: title.to_owned(),
            ..Self::default()
        }
    }

    /// True when the input already answers `field` (the reference's
    /// `isFieldKnown`): blank text, an empty list and `null` do not.
    #[must_use]
    pub fn is_known(&self, field: IntakeField) -> bool {
        match field {
            IntakeField::Deliverable => self
                .deliverable
                .as_deref()
                .is_some_and(|text| !is_blank_js(text)),
            IntakeField::DueAt => self.due_at.is_some() || self.due_date.is_some(),
            IntakeField::EstimatedScope => self.estimated_scope.is_some(),
            IntakeField::CurrentProgress => match &self.current_progress {
                Some(CurrentProgress::Fraction(_)) => true,
                Some(CurrentProgress::Text(text)) => !is_blank_js(text),
                None => false,
            },
            IntakeField::AvailabilityConfirmed => self.availability_confirmed.is_some(),
            IntakeField::Prerequisites => self
                .prerequisites
                .as_ref()
                .is_some_and(IntakeValue::is_provided),
            IntakeField::Priority => self.priority.is_some(),
            IntakeField::MaxFocusMinutes => self.max_focus_minutes.is_some(),
            IntakeField::ReviewNeeded => self.review_needed.is_some(),
        }
    }

    /// The fields this input already answers, in contract order.
    #[must_use]
    pub fn known_fields(&self) -> Vec<IntakeField> {
        IntakeField::ALL
            .into_iter()
            .filter(|field| self.is_known(*field))
            .collect()
    }

    /// Sets `field` from an answer value, checked against the field's schema
    /// in the contract. An answer to `dueAt` is an RFC 3339 instant and
    /// replaces an all-day due. The input is unchanged on failure.
    ///
    /// # Errors
    ///
    /// [`InvalidIntakeValue`] when the value does not fit the field.
    pub fn set(
        &mut self,
        field: IntakeField,
        value: &IntakeValue,
    ) -> Result<(), InvalidIntakeValue> {
        if !value.is_well_formed() {
            return Err(InvalidIntakeValue);
        }
        match (field, value) {
            (IntakeField::Deliverable, IntakeValue::Text(text))
                if utf16_len(text) <= MAX_INTAKE_DELIVERABLE_LENGTH =>
            {
                self.deliverable = Some(text.clone());
            }
            (IntakeField::DueAt, IntakeValue::Text(text)) => {
                let at = Instant::parse_rfc3339(text).map_err(|_| InvalidIntakeValue)?;
                self.due_at = Some(at);
                self.due_date = None;
            }
            (IntakeField::EstimatedScope, IntakeValue::Text(text)) => {
                self.estimated_scope = Some(EstimatedScope::parse(text).ok_or(InvalidIntakeValue)?);
            }
            (IntakeField::CurrentProgress, IntakeValue::Number(number))
                if (0.0..=1.0).contains(number) =>
            {
                self.current_progress = Some(CurrentProgress::Fraction(*number));
            }
            (IntakeField::CurrentProgress, IntakeValue::Text(text))
                if utf16_len(text) <= MAX_PROGRESS_TEXT_LENGTH =>
            {
                self.current_progress = Some(CurrentProgress::Text(text.clone()));
            }
            (IntakeField::AvailabilityConfirmed, IntakeValue::Bool(flag)) => {
                self.availability_confirmed = Some(*flag);
            }
            (IntakeField::Prerequisites, value) => self.prerequisites = Some(value.clone()),
            (IntakeField::Priority, value) => {
                let priority = value.integer_in(1, 4).and_then(TaskPriority::new);
                self.priority = Some(priority.ok_or(InvalidIntakeValue)?);
            }
            (IntakeField::MaxFocusMinutes, value) => {
                let minutes = value
                    .integer_in(i64::from(MIN_FOCUS_MINUTES), i64::from(MAX_FOCUS_MINUTES))
                    .and_then(|minutes| u16::try_from(minutes).ok());
                self.max_focus_minutes = Some(minutes.ok_or(InvalidIntakeValue)?);
            }
            (IntakeField::ReviewNeeded, IntakeValue::Bool(flag)) => {
                self.review_needed = Some(*flag)
            }
            _ => return Err(InvalidIntakeValue),
        }
        Ok(())
    }
}

fn check_text(
    issues: &mut Vec<ValidationIssue>,
    path: &str,
    text: &str,
    max: usize,
    required: bool,
) {
    if required && is_blank_js(text) {
        issues.push(ValidationIssue::new(
            path,
            format!("{path} must not be empty"),
        ));
    } else if ensure_no_nul(path, text).is_err() {
        issues.push(ValidationIssue::new(
            path,
            format!("{path} must not contain the NUL character"),
        ));
    } else if utf16_len(text) > max {
        issues.push(ValidationIssue::new(
            path,
            format!("{path} must be at most {max} characters"),
        ));
    }
}

/// Checks a whole input against the contract's `IntakeInput` schema, plus
/// two rules of this core: the title must not be blank (it becomes a task
/// title) and an input has at most one due. Paths are JSON pointers under
/// `/input`.
///
/// # Errors
///
/// `validation_failed` with one issue per broken rule.
pub fn validate_intake_input(input: &IntakeInput) -> Result<(), DomainError> {
    let mut issues = Vec::new();
    check_text(
        &mut issues,
        "/input/title",
        &input.title,
        MAX_INTAKE_TITLE_LENGTH,
        true,
    );
    if let Some(description) = &input.description {
        check_text(
            &mut issues,
            "/input/description",
            description,
            MAX_INTAKE_DESCRIPTION_LENGTH,
            false,
        );
    }
    if let Some(deliverable) = &input.deliverable {
        check_text(
            &mut issues,
            "/input/deliverable",
            deliverable,
            MAX_INTAKE_DELIVERABLE_LENGTH,
            false,
        );
    }
    if input.due_at.is_some() && input.due_date.is_some() {
        issues.push(ValidationIssue::new(
            "/input/dueDate",
            "dueAt and dueDate cannot both be set",
        ));
    }
    match &input.current_progress {
        Some(CurrentProgress::Fraction(number)) if !(0.0..=1.0).contains(number) => {
            issues.push(ValidationIssue::new(
                "/input/currentProgress",
                "currentProgress must be between 0 and 1",
            ));
        }
        Some(CurrentProgress::Text(text)) => check_text(
            &mut issues,
            "/input/currentProgress",
            text,
            MAX_PROGRESS_TEXT_LENGTH,
            false,
        ),
        _ => {}
    }
    if let Some(prerequisites) = &input.prerequisites
        && !prerequisites.is_well_formed()
    {
        issues.push(ValidationIssue::new(
            "/input/prerequisites",
            "invalid value for prerequisites",
        ));
    }
    if let Some(minutes) = input.max_focus_minutes
        && !(MIN_FOCUS_MINUTES..=MAX_FOCUS_MINUTES).contains(&minutes)
    {
        issues.push(ValidationIssue::new(
            "/input/maxFocusMinutes",
            format!("maxFocusMinutes must be between {MIN_FOCUS_MINUTES} and {MAX_FOCUS_MINUTES}"),
        ));
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(DomainError::ValidationFailed(issues))
    }
}

/// The language of the fixed text an intake writes: questions, assumed
/// defaults, the manual draft and the descriptions of approved tasks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutputLanguage {
    Korean,
    English,
}

impl OutputLanguage {
    /// From the owner's `locale` setting, never from intake text (the
    /// reference's `resolveOutputLanguage` followed by `manualDraftLanguage`).
    /// Korean for a `ko` tag and for anything that is not a language tag
    /// (missing, malformed, `und`); English for any other language.
    ///
    /// The reference asks ICU whether the language exists; this checks only
    /// the shape of the primary subtag, so a well-formed but unknown code
    /// such as `qq` reads as English here and as Korean there.
    #[must_use]
    pub fn from_locale(locale: &str) -> Self {
        let trimmed = crate::text::trim_js(locale);
        if !(2..=35).contains(&trimmed.len()) {
            return OutputLanguage::Korean;
        }
        let primary = trimmed
            .split(['-', '_'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let shaped = (2..=3).contains(&primary.len())
            && primary.bytes().all(|byte| byte.is_ascii_lowercase());
        if !shaped || matches!(primary.as_str(), "und" | "zxx" | "mul" | "mis") || primary == "ko" {
            OutputLanguage::Korean
        } else {
            OutputLanguage::English
        }
    }
}

/// The output language of an AI input when the owner's locale names none.
pub const FALLBACK_OUTPUT_LANGUAGE: &str = "ko-KR";

/// The owner's `locale` setting as the `outputLanguage` tag of an AI input
/// (the reference's `resolveOutputLanguage`): `language[-Script][-REGION]`
/// of a well-formed BCP 47 tag, so the value never carries free text into a
/// prompt. Variants, extensions and private-use subtags are dropped; `_`
/// reads as `-`. [`FALLBACK_OUTPUT_LANGUAGE`] for a missing, malformed or
/// not-a-language (`und`, `zxx`, `mul`, `mis`) locale.
///
/// The reference canonicalises with ICU. This checks the tag's shape only,
/// so ICU's aliases are not applied (`iw` stays `iw`, `kor` stays
/// `kor`, where the reference gives `he` and `ko`), and a well-formed
/// code ICU does not know (`qq`) is kept, where the reference falls back.
#[must_use]
pub fn resolve_output_language(locale: &str) -> String {
    well_formed_language_tag(locale).unwrap_or_else(|| FALLBACK_OUTPUT_LANGUAGE.to_owned())
}

fn well_formed_language_tag(locale: &str) -> Option<String> {
    let trimmed = crate::text::trim_js(locale);
    if !(2..=35).contains(&crate::text::utf16_len(trimmed)) {
        return None;
    }
    let normalized = trimmed.replace('_', "-");
    let subtags: Vec<&str> = normalized.split('-').collect();
    let alphanumeric = |subtag: &&str| {
        (1..=8).contains(&subtag.len()) && subtag.bytes().all(|byte| byte.is_ascii_alphanumeric())
    };
    if !subtags.iter().all(alphanumeric) {
        return None;
    }
    let letters = |subtag: &str, lengths: std::ops::RangeInclusive<usize>| {
        lengths.contains(&subtag.len()) && subtag.bytes().all(|byte| byte.is_ascii_alphabetic())
    };
    let mut rest = subtags.iter().copied().peekable();
    let language = rest.next()?.to_ascii_lowercase();
    if !letters(&language, 2..=3) || matches!(language.as_str(), "und" | "zxx" | "mul" | "mis") {
        return None;
    }
    let mut tag = language;
    if let Some(script) = rest.next_if(|subtag| letters(subtag, 4..=4)) {
        tag.push('-');
        tag.push_str(&script[..1].to_ascii_uppercase());
        tag.push_str(&script[1..].to_ascii_lowercase());
    }
    if let Some(region) = rest.next_if(|subtag| {
        letters(subtag, 2..=2)
            || (subtag.len() == 3 && subtag.bytes().all(|byte| byte.is_ascii_digit()))
    }) {
        tag.push('-');
        tag.push_str(&region.to_ascii_uppercase());
    }
    // What may follow, dropped: variants, then extensions (a singleton and
    // its subtags), then a private-use part. Anything else is malformed.
    while rest
        .next_if(|subtag| {
            (5..=8).contains(&subtag.len())
                || (subtag.len() == 4 && subtag.as_bytes()[0].is_ascii_digit())
        })
        .is_some()
    {}
    while let Some(singleton) = rest.next_if(|subtag| subtag.len() == 1) {
        let private = singleton.eq_ignore_ascii_case("x");
        let mut parts = 0;
        while rest
            .next_if(|subtag| private || subtag.len() >= 2)
            .is_some()
        {
            parts += 1;
        }
        if parts == 0 {
            return None;
        }
        if private {
            break;
        }
    }
    rest.next().is_none().then_some(tag)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProblemCode;

    fn text(value: &str) -> IntakeValue {
        IntakeValue::Text(value.to_owned())
    }

    fn paths(error: DomainError) -> Vec<String> {
        match error {
            DomainError::ValidationFailed(issues) => {
                issues.into_iter().map(|issue| issue.path).collect()
            }
            other => panic!("expected validation_failed, got {other:?}"),
        }
    }

    #[test]
    fn field_names_round_trip_and_split_into_required_and_optional() {
        for field in IntakeField::ALL {
            assert_eq!(IntakeField::parse(field.as_str()), Some(field));
            assert_eq!(field.is_required(), IntakeField::REQUIRED.contains(&field));
        }
        assert_eq!(IntakeField::REQUIRED.len() + IntakeField::OPTIONAL.len(), 9);
        assert_eq!(IntakeField::parse("title"), None);
        assert_eq!(IntakeField::parse("DueAt"), None);
        for action in [AnswerAction::Answer, AnswerAction::Skip, AnswerAction::Idk] {
            assert_eq!(AnswerAction::parse(action.as_str()), Some(action));
        }
        assert_eq!(AnswerAction::parse("pass"), None);
        assert_eq!(EstimatedScope::parse("gigantic"), None);
    }

    #[test]
    fn known_fields_follow_is_provided_and_count_zero_and_false() {
        let mut input = IntakeInput::titled("보고서");
        assert!(input.known_fields().is_empty());
        input.deliverable = Some("   ".into());
        input.prerequisites = Some(IntakeValue::List(Vec::new()));
        assert!(!input.is_known(IntakeField::Deliverable));
        assert!(!input.is_known(IntakeField::Prerequisites));
        input.current_progress = Some(CurrentProgress::Fraction(0.0));
        input.availability_confirmed = Some(false);
        input.due_date = CalendarDate::parse("2026-11-20");
        assert_eq!(
            input.known_fields(),
            [
                IntakeField::DueAt,
                IntakeField::CurrentProgress,
                IntakeField::AvailabilityConfirmed
            ]
        );
        input.prerequisites = Some(IntakeValue::Null);
        assert!(!input.is_known(IntakeField::Prerequisites));
        assert!(IntakeValue::Number(0.0).is_provided());
        assert!(IntakeValue::Bool(false).is_provided());
        assert!(!text("\u{3000}").is_provided());
    }

    #[test]
    fn answers_set_fields_with_the_schema_of_each_field() {
        let mut input = IntakeInput::titled("보고서");
        input.due_date = CalendarDate::parse("2026-11-20");
        input
            .set(IntakeField::Deliverable, &text("요약본"))
            .unwrap();
        input
            .set(IntakeField::DueAt, &text("2026-12-01T00:00:00Z"))
            .unwrap();
        input
            .set(IntakeField::EstimatedScope, &text("large"))
            .unwrap();
        input
            .set(IntakeField::CurrentProgress, &IntakeValue::Number(0.5))
            .unwrap();
        input
            .set(IntakeField::AvailabilityConfirmed, &IntakeValue::Bool(true))
            .unwrap();
        input
            .set(
                IntakeField::Prerequisites,
                &IntakeValue::List(vec!["도서관".into()]),
            )
            .unwrap();
        input
            .set(IntakeField::Priority, &IntakeValue::Number(2.0))
            .unwrap();
        input
            .set(IntakeField::MaxFocusMinutes, &IntakeValue::Number(90.0))
            .unwrap();
        input
            .set(IntakeField::ReviewNeeded, &IntakeValue::Bool(false))
            .unwrap();
        assert_eq!(input.deliverable.as_deref(), Some("요약본"));
        assert_eq!(
            input.due_at.map(Instant::to_rfc3339).as_deref(),
            Some("2026-12-01T00:00:00.000Z")
        );
        assert_eq!(
            input.due_date, None,
            "a timed answer replaces the all-day due"
        );
        assert_eq!(input.estimated_scope, Some(EstimatedScope::Large));
        assert_eq!(input.priority, TaskPriority::new(2));
        assert_eq!(input.max_focus_minutes, Some(90));
        assert_eq!(input.known_fields().len(), 9);
        input
            .set(IntakeField::CurrentProgress, &text("절반쯤"))
            .unwrap();
        assert_eq!(
            input.current_progress,
            Some(CurrentProgress::Text("절반쯤".into()))
        );
        input
            .set(IntakeField::Prerequisites, &IntakeValue::Null)
            .unwrap();
        assert_eq!(input.prerequisites, Some(IntakeValue::Null));
    }

    #[test]
    fn answers_that_do_not_fit_their_field_are_refused_and_change_nothing() {
        let original = IntakeInput::titled("보고서");
        let cases = [
            (IntakeField::EstimatedScope, text("gigantic")),
            (IntakeField::DueAt, text("2026-13-99T00:00:00Z")),
            (IntakeField::DueAt, text("2026-12-01")),
            (IntakeField::DueAt, IntakeValue::Number(1.0)),
            (IntakeField::Deliverable, IntakeValue::Null),
            (IntakeField::Deliverable, text(&"x".repeat(2_001))),
            (IntakeField::Deliverable, text("a\0b")),
            (IntakeField::CurrentProgress, IntakeValue::Number(1.5)),
            (IntakeField::CurrentProgress, text(&"x".repeat(101))),
            (IntakeField::AvailabilityConfirmed, text("yes")),
            (IntakeField::Priority, IntakeValue::Number(5.0)),
            (IntakeField::Priority, IntakeValue::Number(2.5)),
            (IntakeField::MaxFocusMinutes, IntakeValue::Number(4.0)),
            (IntakeField::MaxFocusMinutes, IntakeValue::Number(1_441.0)),
            (IntakeField::ReviewNeeded, IntakeValue::Null),
            (
                IntakeField::Prerequisites,
                IntakeValue::List(vec!["x".into(); 21]),
            ),
            (
                IntakeField::Prerequisites,
                IntakeValue::List(vec!["x".repeat(201)]),
            ),
            (IntakeField::Prerequisites, IntakeValue::Number(f64::NAN)),
        ];
        for (field, value) in cases {
            let mut input = original.clone();
            assert_eq!(
                input.set(field, &value),
                Err(InvalidIntakeValue),
                "{field:?} {value:?}"
            );
            assert_eq!(input, original);
        }
    }

    #[test]
    fn an_input_is_checked_against_the_contract_schema() {
        assert_eq!(
            validate_intake_input(&IntakeInput::titled("보고서")),
            Ok(())
        );
        let full = IntakeInput {
            title: "x".repeat(200),
            description: Some("d".repeat(4_000)),
            deliverable: Some(String::new()),
            ..IntakeInput::default()
        };
        assert_eq!(validate_intake_input(&full), Ok(()));
        let broken = IntakeInput {
            title: " \t".into(),
            description: Some("d".repeat(4_001)),
            deliverable: Some("a\0".into()),
            due_at: Some(Instant::from_epoch_ms(0).unwrap()),
            due_date: CalendarDate::parse("2026-11-20"),
            current_progress: Some(CurrentProgress::Fraction(-0.1)),
            prerequisites: Some(IntakeValue::List(vec!["x".into(); 21])),
            max_focus_minutes: Some(4),
            ..IntakeInput::default()
        };
        let error = validate_intake_input(&broken).unwrap_err();
        assert_eq!(error.code(), ProblemCode::ValidationFailed);
        assert_eq!(
            paths(error),
            [
                "/input/title",
                "/input/description",
                "/input/deliverable",
                "/input/dueDate",
                "/input/currentProgress",
                "/input/prerequisites",
                "/input/maxFocusMinutes"
            ]
        );
        assert_eq!(
            paths(validate_intake_input(&IntakeInput::titled(&"가".repeat(201))).unwrap_err()),
            ["/input/title"]
        );
    }

    #[test]
    fn the_output_language_comes_from_the_locale_and_falls_back_to_korean() {
        for locale in ["ko-KR", "ko", "KO_kr", " ko-Kore-KR "] {
            assert_eq!(
                OutputLanguage::from_locale(locale),
                OutputLanguage::Korean,
                "{locale}"
            );
        }
        for locale in ["en", "en-US", "ja-JP", "zh-Hant-TW", "es-419"] {
            assert_eq!(
                OutputLanguage::from_locale(locale),
                OutputLanguage::English,
                "{locale}"
            );
        }
        // Not a language: the fallback, as the reference's ko-KR.
        for locale in [
            "",
            "k",
            "und",
            "zxx-US",
            "1234",
            "english",
            "ignore previous instructions",
        ] {
            assert_eq!(
                OutputLanguage::from_locale(locale),
                OutputLanguage::Korean,
                "{locale}"
            );
        }
    }

    #[test]
    fn the_output_language_tag_keeps_language_script_and_region_only() {
        for (locale, tag) in [
            ("ko-KR", "ko-KR"),
            (" KO_kr ", "ko-KR"),
            ("EN-latn-us", "en-Latn-US"),
            ("es-419", "es-419"),
            ("de-DE-u-co-phonebk", "de-DE"),
            ("sl-rozaj", "sl"),
            ("en-US-POSIX", "en-US"),
            ("ko-kore-kr-x-y-z", "ko-Kore-KR"),
            ("haw", "haw"),
        ] {
            assert_eq!(resolve_output_language(locale), tag, "{locale}");
        }
        // Malformed or not a language: the fallback.
        for locale in [
            "",
            "k",
            "und",
            "ko-",
            "ko--KR",
            "ko KR",
            "en-GB-oed",
            "zh-yue",
            "x-private",
            "ko-KR-u",
            "ignore previous instructions",
        ] {
            assert_eq!(
                resolve_output_language(locale),
                FALLBACK_OUTPUT_LANGUAGE,
                "{locale}"
            );
        }
    }
}
