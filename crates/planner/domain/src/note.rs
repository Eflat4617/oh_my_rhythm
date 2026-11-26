//! Notes (context documents): planner-owned Markdown the user writes and
//! links to goals, folders and tasks (SERVER-SPEC §8.1; port of
//! `packages/domain/src/notes/document.ts`).
//!
//! Lengths here are Unicode code points, as in the reference (not UTF-16
//! units like task titles). The reference's `taskDescriptionToMarkdown` is not
//! ported: a task description here is the user's plain text, which promotion
//! copies as it is (blueprint 15 §6.7).

use crate::{DomainError, Id, Instant, ValidationIssue, Version, is_blank_js, trim_js};

/// Title limit in code points.
pub const MAX_NOTE_TITLE_LENGTH: usize = 200;
/// Body limit in code points. At most four UTF-8 bytes each, so a body within
/// it never passes [`MAX_NOTE_BODY_BYTES`], the schema's limit.
pub const MAX_NOTE_BODY_LENGTH: usize = 65_536;
/// Body limit in UTF-8 bytes (the schema's CHECK).
pub const MAX_NOTE_BODY_BYTES: usize = 262_144;
/// Live links one note can have.
pub const MAX_LINKS_PER_NOTE: usize = 50;
/// Section hashes one AI usage record can carry.
pub const MAX_SECTION_HASHES: usize = 64;
/// The title a promoted note gets when the task's title is blank. A task
/// title is never blank here, so this is the reference's value, kept.
pub const PROMOTED_NOTE_FALLBACK_TITLE: &str = "Task description";

/// What a note can be linked to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum LinkTargetKind {
    Goal,
    Project,
    Task,
}

impl LinkTargetKind {
    pub const ALL: [LinkTargetKind; 3] = [
        LinkTargetKind::Goal,
        LinkTargetKind::Project,
        LinkTargetKind::Task,
    ];

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            LinkTargetKind::Goal => "goal",
            LinkTargetKind::Project => "project",
            LinkTargetKind::Task => "task",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }
}

/// A goal, a project (folder) or a task, by id.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LinkTarget {
    pub kind: LinkTargetKind,
    pub id: Id,
}

/// A label the note carries and returns. Nothing behaves differently by it:
/// whether a note may go to an AI call is `llm_allowed` alone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum NoteSensitivity {
    /// Personal schedule data.
    P1,
    /// Note bodies (the default).
    #[default]
    P2,
}

impl NoteSensitivity {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            NoteSensitivity::P1 => "P1",
            NoteSensitivity::P2 => "P2",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "P1" => Some(NoteSensitivity::P1),
            "P2" => Some(NoteSensitivity::P2),
            _ => None,
        }
    }
}

/// Where a note came from. Read-only for clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NoteSource {
    Manual,
    /// The one-time copy of a task's description.
    TaskDescription,
}

impl NoteSource {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            NoteSource::Manual => "manual",
            NoteSource::TaskDescription => "task_description",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "manual" => Some(NoteSource::Manual),
            "task_description" => Some(NoteSource::TaskDescription),
            _ => None,
        }
    }
}

/// One live link of a note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentLink {
    pub id: Id,
    pub document_id: Id,
    pub target: LinkTarget,
    pub created_at: Instant,
}

/// A note with its live links (oldest link first).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextDocument {
    pub id: Id,
    /// Stored as given: the rules look at the trimmed title, but leading and
    /// trailing spaces are kept, as in the reference.
    pub title: String,
    /// Raw Markdown, never rendered to HTML by the core.
    pub body_md: String,
    pub sensitivity: NoteSensitivity,
    /// The note's own consent to be sent to an AI call (default false).
    pub llm_allowed: bool,
    pub source: NoteSource,
    /// The task a promoted note copied; set exactly when `source` is
    /// [`NoteSource::TaskDescription`].
    pub source_task_id: Option<Id>,
    pub links: Vec<DocumentLink>,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
    pub deleted_at: Option<Instant>,
}

/// Number of Unicode code points in `text` (PostgreSQL's `char_length`,
/// SQLite's `length`; not JavaScript's `length`).
#[must_use]
pub fn code_point_len(text: &str) -> usize {
    text.chars().count()
}

/// The first `max` code points of `text` (all of it when shorter).
#[must_use]
pub fn truncate_code_points(text: &str, max: usize) -> &str {
    match text.char_indices().nth(max) {
        Some((end, _)) => &text[..end],
        None => text,
    }
}

/// The rules of the fields a user edits (`validateNoteContent`). An absent
/// field is not checked (a patch names only what changes). Every finding is
/// reported, in the reference's order and with its messages.
#[must_use]
pub fn validate_note_content(title: Option<&str>, body_md: Option<&str>) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();
    if let Some(title) = title {
        if is_blank_js(title) {
            issues.push(ValidationIssue::new("/title", "title must not be blank"));
        } else if code_point_len(title) > MAX_NOTE_TITLE_LENGTH {
            issues.push(ValidationIssue::new(
                "/title",
                format!("title must be at most {MAX_NOTE_TITLE_LENGTH} characters"),
            ));
        }
        if title.contains('\0') {
            issues.push(ValidationIssue::new(
                "/title",
                "title must not contain NUL characters",
            ));
        }
    }
    if let Some(body) = body_md {
        if code_point_len(body) > MAX_NOTE_BODY_LENGTH {
            issues.push(ValidationIssue::new(
                "/bodyMd",
                format!("bodyMd must be at most {MAX_NOTE_BODY_LENGTH} characters"),
            ));
        } else if body.len() > MAX_NOTE_BODY_BYTES {
            issues.push(ValidationIssue::new(
                "/bodyMd",
                format!("bodyMd must be at most {MAX_NOTE_BODY_BYTES} UTF-8 bytes"),
            ));
        }
        if body.contains('\0') {
            issues.push(ValidationIssue::new(
                "/bodyMd",
                "bodyMd must not contain NUL characters",
            ));
        }
    }
    issues
}

/// [`validate_note_content`] as a result: 422 with every finding.
///
/// # Errors
///
/// [`DomainError::ValidationFailed`] when a rule fails.
pub fn ensure_note_content(title: Option<&str>, body_md: Option<&str>) -> Result<(), DomainError> {
    let issues = validate_note_content(title, body_md);
    if issues.is_empty() {
        Ok(())
    } else {
        Err(DomainError::ValidationFailed(issues))
    }
}

/// The title of the note a task's description is promoted to: the task's
/// title without surrounding whitespace, at most 200 code points.
#[must_use]
pub fn promoted_note_title(task_title: &str) -> String {
    let title = truncate_code_points(trim_js(task_title), MAX_NOTE_TITLE_LENGTH);
    if title.is_empty() {
        PROMOTED_NOTE_FALLBACK_TITLE.to_owned()
    } else {
        title.to_owned()
    }
}

/// True for a usage record's body hash: 64 lower-case hex digits (SHA-256).
#[must_use]
pub fn is_body_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(is_lower_hex)
}

/// True for a usage record's section hashes: 1 to 64 entries of exactly 16
/// lower-case hex digits.
#[must_use]
pub fn are_section_hashes(hashes: &[String]) -> bool {
    (1..=MAX_SECTION_HASHES).contains(&hashes.len())
        && hashes
            .iter()
            .all(|hash| hash.len() == 16 && hash.bytes().all(is_lower_hex))
}

/// True for a usage record's purpose: 1 to 64 of `a`–`z` and `_`.
#[must_use]
pub fn is_usage_purpose(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
}

fn is_lower_hex(byte: u8) -> bool {
    byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(issues: &[ValidationIssue]) -> Vec<&str> {
        issues.iter().map(|issue| issue.path.as_str()).collect()
    }

    // Ported from packages/domain/test/notes.test.ts.

    #[test]
    fn a_normal_korean_and_english_note_is_accepted() {
        assert_eq!(
            validate_note_content(Some("논문 메모"), Some("# Heading\n\n본문 text")),
            Vec::<ValidationIssue>::new()
        );
    }

    #[test]
    fn absent_fields_are_not_checked() {
        assert!(validate_note_content(None, None).is_empty());
        assert_eq!(ensure_note_content(None, None), Ok(()));
    }

    #[test]
    fn a_blank_title_is_refused() {
        for blank in ["   ", "", "\u{3000}\u{FEFF}"] {
            assert_eq!(
                validate_note_content(Some(blank), None),
                vec![ValidationIssue::new("/title", "title must not be blank")],
                "{blank:?}"
            );
        }
        // U+0085 is whitespace for Rust's trim, not for JavaScript's.
        assert!(validate_note_content(Some("\u{0085}"), None).is_empty());
    }

    #[test]
    fn an_over_long_title_is_measured_in_code_points() {
        let emoji = "😀".repeat(MAX_NOTE_TITLE_LENGTH + 1);
        assert_eq!(
            paths(&validate_note_content(Some(&emoji), None)),
            ["/title"]
        );
        // Exactly the limit (each emoji is two UTF-16 units) is accepted.
        let limit = "😀".repeat(MAX_NOTE_TITLE_LENGTH);
        assert!(validate_note_content(Some(&limit), None).is_empty());
        assert_eq!(
            validate_note_content(Some(&"x".repeat(201)), None),
            vec![ValidationIssue::new(
                "/title",
                "title must be at most 200 characters"
            )]
        );
    }

    #[test]
    fn an_over_long_body_and_nul_characters_are_refused() {
        let long = "a".repeat(MAX_NOTE_BODY_LENGTH + 1);
        assert_eq!(
            paths(&validate_note_content(None, Some(&long))),
            ["/bodyMd"]
        );
        assert_eq!(
            validate_note_content(None, Some("a\u{0}b")),
            vec![ValidationIssue::new(
                "/bodyMd",
                "bodyMd must not contain NUL characters"
            )]
        );
        assert_eq!(
            validate_note_content(Some("a\u{0}"), None),
            vec![ValidationIssue::new(
                "/title",
                "title must not contain NUL characters"
            )]
        );
        // Both fields at once report both, title first.
        assert_eq!(
            paths(&validate_note_content(Some(" "), Some(&long))),
            ["/title", "/bodyMd"]
        );
        assert!(matches!(
            ensure_note_content(Some(" "), None),
            Err(DomainError::ValidationFailed(issues)) if issues.len() == 1
        ));
    }

    #[test]
    fn the_code_point_limit_never_passes_the_byte_limit() {
        assert_eq!(MAX_NOTE_BODY_LENGTH * 4, MAX_NOTE_BODY_BYTES);
        let widest = "😀".repeat(MAX_NOTE_BODY_LENGTH);
        assert_eq!(widest.len(), MAX_NOTE_BODY_BYTES);
        assert!(validate_note_content(None, Some(&widest)).is_empty());
        // Korean syllables are three bytes: the limit is the count.
        assert!(validate_note_content(None, Some(&"가".repeat(MAX_NOTE_BODY_LENGTH))).is_empty());
    }

    #[test]
    fn link_targets_are_the_three_planner_kinds_only() {
        for kind in LinkTargetKind::ALL {
            assert_eq!(LinkTargetKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(
            LinkTargetKind::ALL.map(LinkTargetKind::as_str),
            ["goal", "project", "task"]
        );
        assert_eq!(LinkTargetKind::parse("document"), None);
        assert_eq!(LinkTargetKind::parse("Goal"), None);
        assert_eq!(LinkTargetKind::parse(""), None);
    }

    #[test]
    fn labels_round_trip_and_unknown_ones_are_refused() {
        for sensitivity in [NoteSensitivity::P1, NoteSensitivity::P2] {
            assert_eq!(
                NoteSensitivity::parse(sensitivity.as_str()),
                Some(sensitivity)
            );
        }
        assert_eq!(NoteSensitivity::default(), NoteSensitivity::P2);
        assert_eq!(NoteSensitivity::parse("p2"), None);
        for source in [NoteSource::Manual, NoteSource::TaskDescription] {
            assert_eq!(NoteSource::parse(source.as_str()), Some(source));
        }
        assert_eq!(NoteSource::parse("google"), None);
    }

    #[test]
    fn truncation_never_splits_a_character() {
        assert_eq!(truncate_code_points("ab😀cd", 3), "ab😀");
        assert_eq!(truncate_code_points("abc", 10), "abc");
        assert_eq!(truncate_code_points("abc", 0), "");
        assert_eq!(truncate_code_points("논문 요약", 2), "논문");
        assert_eq!(code_point_len("a😀가"), 3);
    }

    #[test]
    fn a_promoted_note_takes_the_trimmed_task_title() {
        assert_eq!(
            promoted_note_title("  Literature review \n"),
            "Literature review"
        );
        assert_eq!(promoted_note_title(&"가".repeat(250)), "가".repeat(200));
        assert_eq!(
            promoted_note_title("\u{3000}"),
            PROMOTED_NOTE_FALLBACK_TITLE
        );
    }

    #[test]
    fn usage_hashes_and_purposes_have_their_formats() {
        assert!(is_body_hash(&"0123456789abcdef".repeat(4)));
        assert!(!is_body_hash(&"0123456789ABCDEF".repeat(4)));
        assert!(!is_body_hash(&"0".repeat(63)));
        assert!(!is_body_hash(&"g".repeat(64)));

        let hash = "0123456789abcdef".to_owned();
        assert!(are_section_hashes(std::slice::from_ref(&hash)));
        assert!(are_section_hashes(&vec![hash.clone(); 64]));
        assert!(!are_section_hashes(&[]));
        assert!(!are_section_hashes(&vec![hash.clone(); 65]));
        assert!(!are_section_hashes(&[
            hash.clone(),
            "0123456789abcde".into()
        ]));
        assert!(!are_section_hashes(&["0123456789abcdeF".into()]));
        assert!(!are_section_hashes(&["0123456789abcde,".into()]));

        assert!(is_usage_purpose("decomposition"));
        assert!(is_usage_purpose("notice_requirements"));
        assert!(!is_usage_purpose(""));
        assert!(!is_usage_purpose("Decomposition"));
        assert!(!is_usage_purpose("a-b"));
        assert!(!is_usage_purpose(&"a".repeat(65)));
    }
}
