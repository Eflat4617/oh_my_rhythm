//! Decomposition drafts: the steps an intake breaks the work into.
//!
//! [`validate_decomposition`] is a port of
//! `packages/domain/src/intake/decomposition.ts` (SERVER-SPEC §7.9): the
//! deterministic rules that decide whether a draft can be approved.
//! [`check_draft_shape`] holds what the contract's `DecompositionStep` schema
//! checks at the HTTP boundary in the reference.

use crate::{DomainError, Id, Instant, ValidationIssue, find_cycle, is_blank_js, utf16_len};

pub const MIN_DECOMPOSITION_STEPS: usize = 3;
pub const MAX_DECOMPOSITION_STEPS: usize = 12;
/// A step estimated above this P50 must be split.
pub const MAX_STEP_P50_MINUTES: u32 = 240;
pub const MAX_STEP_TITLE_LENGTH: usize = 120;
pub const MAX_STEP_TEXT_LENGTH: usize = 300;
pub const MIN_STEP_MINUTES: u32 = 5;
pub const MAX_STEP_P50_SCHEMA_MINUTES: u32 = 2_400;
pub const MAX_STEP_P90_SCHEMA_MINUTES: u32 = 4_800;
pub const MAX_ASSUMPTION_LENGTH: usize = 200;
pub const MAX_QUESTIONS_REMAINING: usize = 5;
pub const MAX_QUESTION_REMAINING_LENGTH: usize = 300;

/// What a step is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StepKind {
    Prep,
    Work,
    Review,
    Buffer,
}

impl StepKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            StepKind::Prep => "prep",
            StepKind::Work => "work",
            StepKind::Review => "review",
            StepKind::Buffer => "buffer",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "prep" => Some(StepKind::Prep),
            "work" => Some(StepKind::Work),
            "review" => Some(StepKind::Review),
            "buffer" => Some(StepKind::Buffer),
            _ => None,
        }
    }
}

/// A step's estimate in minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StepEstimate {
    pub p50_minutes: u32,
    pub p90_minutes: u32,
}

/// One step of a draft. Approval turns it into a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecompositionStep {
    /// `s` and one or two digits, unique in the draft.
    pub key: String,
    pub title: String,
    pub deliverable: String,
    pub done_criteria: String,
    pub kind: StepKind,
    pub estimate: StepEstimate,
    /// Keys of the steps that must finish first.
    pub depends_on: Vec<String>,
    pub splittable: bool,
}

/// Whether a piece of evidence states what a note says or what was
/// inferred from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EvidenceKind {
    Fact,
    Inference,
}

impl EvidenceKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            EvidenceKind::Fact => "fact",
            EvidenceKind::Inference => "inference",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "fact" => Some(EvidenceKind::Fact),
            "inference" => Some(EvidenceKind::Inference),
            _ => None,
        }
    }
}

/// One planning decision a note supports (the contract's
/// `DecompositionEvidence`, whose `source` is always a note). Only an AI
/// draft grounded on the goal's notes has evidence; the model cited a section
/// that was sent, and the steps of the draft it supports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecompositionEvidence {
    pub kind: EvidenceKind,
    /// At most 200 UTF-16 units, links replaced.
    pub statement: String,
    /// The note cited.
    pub document_id: Id,
    /// The cited section's hash: 16 lower-case hex digits.
    pub section_hash: String,
    /// Where that section sits in its note as it was sent; `None` for
    /// evidence written before the fork recorded it (the reference keeps
    /// only the hash, which a reader cannot trace back to the note's text).
    pub section: Option<EvidenceSection>,
    /// The keys of the draft's steps it supports (possibly none).
    pub step_keys: Vec<String>,
    /// When the cited note last changed before it was sent.
    pub updated_at: Instant,
}

/// The place of a cited section in its note (the fork's), so that a screen
/// can say which part of which note the evidence comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvidenceSection {
    /// The section's number in the note, from 0: Markdown paragraphs and
    /// headings without one, in order.
    pub index: u32,
    /// The nearest heading above it as it was sent (redacted, at most 100
    /// UTF-16 units); `None` under no heading.
    pub heading: Option<String>,
}

/// A decomposition draft (the contract's `DecompositionDraft`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DecompositionDraft {
    pub steps: Vec<DecompositionStep>,
    pub assumptions: Vec<String>,
    pub questions_remaining: Vec<String>,
    /// `None` unless the draft is an AI draft grounded on notes
    /// (`decomposition@v4`); then the evidence the model gave, possibly none.
    pub evidence: Option<Vec<DecompositionEvidence>>,
}

/// An edit of a draft: each field that is `Some` replaces the draft's.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DraftPatch {
    pub steps: Option<Vec<DecompositionStep>>,
    pub assumptions: Option<Vec<String>>,
    pub questions_remaining: Option<Vec<String>>,
}

/// Why a draft is not ready.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DecompositionIssueCode {
    StepCountOutOfRange,
    DuplicateKey,
    StepTooLarge,
    P90LessThanP50,
    MissingReviewOrBuffer,
    Cycle,
    /// A dependency named a key the draft does not have; it was removed.
    HallucinatedRef,
}

impl DecompositionIssueCode {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            DecompositionIssueCode::StepCountOutOfRange => "step_count_out_of_range",
            DecompositionIssueCode::DuplicateKey => "duplicate_key",
            DecompositionIssueCode::StepTooLarge => "step_too_large",
            DecompositionIssueCode::P90LessThanP50 => "p90_less_than_p50",
            DecompositionIssueCode::MissingReviewOrBuffer => "missing_review_or_buffer",
            DecompositionIssueCode::Cycle => "cycle",
            DecompositionIssueCode::HallucinatedRef => "hallucinated_ref",
        }
    }

    /// Every issue blocks approval except a removed reference.
    #[must_use]
    pub fn blocks_approval(self) -> bool {
        self != DecompositionIssueCode::HallucinatedRef
    }
}

/// One finding. Messages name step keys and numbers only, never step text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecompositionIssue {
    pub code: DecompositionIssueCode,
    pub message: String,
    pub step_key: Option<String>,
    pub reference: Option<String>,
    /// The step must be split (`step_too_large`).
    pub split_requested: bool,
}

impl DecompositionIssue {
    fn new(code: DecompositionIssueCode, message: String) -> Self {
        Self {
            code,
            message,
            step_key: None,
            reference: None,
            split_requested: false,
        }
    }

    fn at(mut self, step_key: &str) -> Self {
        self.step_key = Some(step_key.to_owned());
        self
    }
}

/// The verdict on a draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecompositionValidation {
    pub valid: bool,
    /// The draft with unknown dependencies removed.
    pub draft: DecompositionDraft,
    pub issues: Vec<DecompositionIssue>,
    pub hallucinated_refs: Vec<String>,
    pub split_requested: bool,
}

impl DecompositionValidation {
    /// The issues that block approval, as `validation_failed` issues: the
    /// step key as the path, or `/steps` for the draft as a whole.
    #[must_use]
    pub fn blocking_issues(&self) -> Vec<ValidationIssue> {
        self.issues
            .iter()
            .filter(|issue| issue.code.blocks_approval())
            .map(|issue| {
                ValidationIssue::new(
                    issue.step_key.as_deref().unwrap_or("/steps"),
                    issue.message.clone(),
                )
            })
            .collect()
    }
}

/// Applies the domain rules: 3–12 steps, unique keys, a P50 of at most
/// [`MAX_STEP_P50_MINUTES`] (else a split is requested), P90 not below P50,
/// at least one `review` or `buffer` step and acyclic dependencies. Unknown
/// dependency keys are removed and reported as `hallucinated_ref`. Evidence
/// keeps only the step keys the draft has ([`evidence_for_steps`]).
#[must_use]
pub fn validate_decomposition(draft: &DecompositionDraft) -> DecompositionValidation {
    use DecompositionIssueCode as Code;
    let mut issues = Vec::new();
    let mut hallucinated_refs = Vec::new();
    let mut split_requested = false;

    let count = draft.steps.len();
    if !(MIN_DECOMPOSITION_STEPS..=MAX_DECOMPOSITION_STEPS).contains(&count) {
        issues.push(DecompositionIssue::new(
            Code::StepCountOutOfRange,
            format!(
                "expected {MIN_DECOMPOSITION_STEPS}-{MAX_DECOMPOSITION_STEPS} steps, got {count}"
            ),
        ));
    }

    let mut keys: Vec<&str> = Vec::new();
    let mut duplicates: Vec<&str> = Vec::new();
    for step in &draft.steps {
        if keys.contains(&step.key.as_str()) {
            if !duplicates.contains(&step.key.as_str()) {
                duplicates.push(&step.key);
            }
        } else {
            keys.push(&step.key);
        }
    }
    for key in duplicates {
        issues.push(
            DecompositionIssue::new(Code::DuplicateKey, format!("duplicate step key: {key}"))
                .at(key),
        );
    }

    let mut edges: Vec<(&str, &str)> = Vec::new();
    let mut steps = Vec::with_capacity(count);
    for step in &draft.steps {
        let StepEstimate {
            p50_minutes: p50,
            p90_minutes: p90,
        } = step.estimate;
        if p50 > MAX_STEP_P50_MINUTES {
            split_requested = true;
            let mut issue = DecompositionIssue::new(
                Code::StepTooLarge,
                format!(
                    "step {} P50 {p50}m exceeds {MAX_STEP_P50_MINUTES}m; split it",
                    step.key
                ),
            )
            .at(&step.key);
            issue.split_requested = true;
            issues.push(issue);
        }
        if p90 < p50 {
            issues.push(
                DecompositionIssue::new(
                    Code::P90LessThanP50,
                    format!("step {} has P90 {p90}m below P50 {p50}m", step.key),
                )
                .at(&step.key),
            );
        }
        let mut depends_on = Vec::with_capacity(step.depends_on.len());
        for reference in &step.depends_on {
            if keys.contains(&reference.as_str()) {
                depends_on.push(reference.clone());
                edges.push((step.key.as_str(), reference.as_str()));
            } else {
                hallucinated_refs.push(reference.clone());
                let mut issue = DecompositionIssue::new(
                    Code::HallucinatedRef,
                    format!(
                        "step {} depends on unknown key {reference}; reference removed",
                        step.key
                    ),
                )
                .at(&step.key);
                issue.reference = Some(reference.clone());
                issues.push(issue);
            }
        }
        steps.push(DecompositionStep {
            depends_on,
            ..step.clone()
        });
    }

    if !steps
        .iter()
        .any(|step| matches!(step.kind, StepKind::Review | StepKind::Buffer))
    {
        issues.push(DecompositionIssue::new(
            Code::MissingReviewOrBuffer,
            "at least one review or buffer step is required before the deadline".to_owned(),
        ));
    }

    if let Some(cycle) = find_cycle(&edges) {
        issues.push(DecompositionIssue::new(
            Code::Cycle,
            format!("dependency cycle: {}", cycle.join(" -> ")),
        ));
    }

    let evidence = evidence_for_steps(draft.evidence.as_deref(), &steps);
    DecompositionValidation {
        valid: issues.is_empty(),
        draft: DecompositionDraft {
            steps,
            assumptions: draft.assumptions.clone(),
            questions_remaining: draft.questions_remaining.clone(),
            evidence,
        },
        issues,
        hallucinated_refs,
        split_requested,
    }
}

/// Evidence after the steps changed (the reference's `evidenceForSteps`):
/// each item keeps only the step keys `steps` has, once each; an item whose
/// steps were all removed stays, with no keys, as context.
#[must_use]
pub fn evidence_for_steps(
    evidence: Option<&[DecompositionEvidence]>,
    steps: &[DecompositionStep],
) -> Option<Vec<DecompositionEvidence>> {
    evidence.map(|items| {
        items
            .iter()
            .map(|item| {
                let mut step_keys: Vec<String> = Vec::with_capacity(item.step_keys.len());
                for key in &item.step_keys {
                    if steps.iter().any(|step| step.key == *key) && !step_keys.contains(key) {
                        step_keys.push(key.clone());
                    }
                }
                DecompositionEvidence {
                    step_keys,
                    ..item.clone()
                }
            })
            .collect()
    })
}

fn is_step_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    (2..=3).contains(&bytes.len()) && bytes[0] == b's' && bytes[1..].iter().all(u8::is_ascii_digit)
}

fn check_text(issues: &mut Vec<ValidationIssue>, path: String, text: &str, max: usize) {
    if text.contains('\0') {
        issues.push(ValidationIssue::new(
            path,
            "text must not contain the NUL character",
        ));
    } else if utf16_len(text) > max {
        issues.push(ValidationIssue::new(
            path,
            format!("text must be at most {max} characters"),
        ));
    }
}

/// Checks a draft (or the parts a patch replaces) against the contract's
/// draft schema: 1–12 steps, step keys `s` and one or two digits, text
/// lengths, estimates of 5–2,400 (P50) and 5–4,800 (P90) minutes, at most
/// five remaining questions. Text must be free of NUL, and a step title must
/// not be blank because it becomes a task title. Paths are JSON pointers.
///
/// # Errors
///
/// `validation_failed` with one issue per broken rule.
pub fn check_draft_shape(patch: &DraftPatch) -> Result<(), DomainError> {
    let mut issues = Vec::new();
    if let Some(steps) = &patch.steps {
        if steps.is_empty() || steps.len() > MAX_DECOMPOSITION_STEPS {
            issues.push(ValidationIssue::new(
                "/steps",
                format!("steps must have 1 to {MAX_DECOMPOSITION_STEPS} items"),
            ));
        }
        for (index, step) in steps.iter().enumerate() {
            let at = |field: &str| format!("/steps/{index}/{field}");
            if !is_step_key(&step.key) {
                issues.push(ValidationIssue::new(
                    at("key"),
                    "key must be s and one or two digits",
                ));
            }
            if is_blank_js(&step.title) {
                issues.push(ValidationIssue::new(at("title"), "title must not be empty"));
            } else {
                check_text(&mut issues, at("title"), &step.title, MAX_STEP_TITLE_LENGTH);
            }
            check_text(
                &mut issues,
                at("deliverable"),
                &step.deliverable,
                MAX_STEP_TEXT_LENGTH,
            );
            check_text(
                &mut issues,
                at("doneCriteria"),
                &step.done_criteria,
                MAX_STEP_TEXT_LENGTH,
            );
            let StepEstimate {
                p50_minutes,
                p90_minutes,
            } = step.estimate;
            if !(MIN_STEP_MINUTES..=MAX_STEP_P50_SCHEMA_MINUTES).contains(&p50_minutes) {
                issues.push(ValidationIssue::new(
                    at("estimate/p50Minutes"),
                    format!("p50Minutes must be between {MIN_STEP_MINUTES} and {MAX_STEP_P50_SCHEMA_MINUTES}"),
                ));
            }
            if !(MIN_STEP_MINUTES..=MAX_STEP_P90_SCHEMA_MINUTES).contains(&p90_minutes) {
                issues.push(ValidationIssue::new(
                    at("estimate/p90Minutes"),
                    format!("p90Minutes must be between {MIN_STEP_MINUTES} and {MAX_STEP_P90_SCHEMA_MINUTES}"),
                ));
            }
            for (position, reference) in step.depends_on.iter().enumerate() {
                if !is_step_key(reference) {
                    issues.push(ValidationIssue::new(
                        format!("/steps/{index}/dependsOn/{position}"),
                        "dependsOn must name step keys",
                    ));
                }
            }
        }
    }
    if let Some(assumptions) = &patch.assumptions {
        for (index, assumption) in assumptions.iter().enumerate() {
            check_text(
                &mut issues,
                format!("/assumptions/{index}"),
                assumption,
                MAX_ASSUMPTION_LENGTH,
            );
        }
    }
    if let Some(questions) = &patch.questions_remaining {
        if questions.len() > MAX_QUESTIONS_REMAINING {
            issues.push(ValidationIssue::new(
                "/questionsRemaining",
                format!("questionsRemaining must have at most {MAX_QUESTIONS_REMAINING} items"),
            ));
        }
        for (index, question) in questions.iter().enumerate() {
            check_text(
                &mut issues,
                format!("/questionsRemaining/{index}"),
                question,
                MAX_QUESTION_REMAINING_LENGTH,
            );
        }
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(DomainError::ValidationFailed(issues))
    }
}

/// Keys of the steps whose estimate a user edit changed (FU-48): steps whose
/// estimate differs from the previous draft or that are new, together with
/// keys edited before. Keys no longer in the draft are dropped. Sorted.
#[must_use]
pub fn edited_estimate_keys(
    previous: &[DecompositionStep],
    next: &[DecompositionStep],
    already_edited: &[String],
) -> Vec<String> {
    let mut edited: Vec<String> = next
        .iter()
        .filter(|step| {
            already_edited.contains(&step.key)
                || !previous
                    .iter()
                    .any(|old| old.key == step.key && old.estimate == step.estimate)
        })
        .map(|step| step.key.clone())
        .collect();
    edited.sort();
    edited.dedup();
    edited
}

/// The steps in the order approval creates their tasks: each time the first
/// step whose dependencies are all placed, so the order is stable.
///
/// # Errors
///
/// `validation_failed` (`/steps`) when the dependencies never resolve (a
/// cycle or a reference to no step); a validated draft has neither.
pub fn approval_order(steps: &[DecompositionStep]) -> Result<Vec<&DecompositionStep>, DomainError> {
    let mut remaining: Vec<&DecompositionStep> = steps.iter().collect();
    let mut placed: Vec<&str> = Vec::with_capacity(steps.len());
    let mut ordered = Vec::with_capacity(steps.len());
    while !remaining.is_empty() {
        let Some(index) = remaining.iter().position(|step| {
            step.depends_on
                .iter()
                .all(|reference| placed.contains(&reference.as_str()))
        }) else {
            return Err(DomainError::invalid("/steps", "dependency cycle"));
        };
        let step = remaining.remove(index);
        placed.push(&step.key);
        ordered.push(step);
    }
    Ok(ordered)
}

/// The number of a step key (`s10` → 10). Goals list their tasks by it.
#[must_use]
pub fn step_number(key: &str) -> u32 {
    key.strip_prefix('s')
        .and_then(|digits| digits.parse().ok())
        .unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(key: &str) -> DecompositionStep {
        DecompositionStep {
            key: key.to_owned(),
            title: format!("Step {key}"),
            deliverable: "Something concrete".into(),
            done_criteria: "It is done".into(),
            kind: StepKind::Work,
            estimate: StepEstimate {
                p50_minutes: 60,
                p90_minutes: 90,
            },
            depends_on: Vec::new(),
            splittable: true,
        }
    }

    fn with(mut step: DecompositionStep, kind: StepKind, depends_on: &[&str]) -> DecompositionStep {
        step.kind = kind;
        step.depends_on = depends_on.iter().map(|&key| key.to_owned()).collect();
        step
    }

    fn draft(steps: Vec<DecompositionStep>) -> DecompositionDraft {
        DecompositionDraft {
            steps,
            ..DecompositionDraft::default()
        }
    }

    fn valid_draft() -> DecompositionDraft {
        draft(vec![
            with(step("s1"), StepKind::Prep, &[]),
            with(step("s2"), StepKind::Work, &["s1"]),
            with(step("s3"), StepKind::Review, &["s2"]),
        ])
    }

    fn codes(result: &DecompositionValidation) -> Vec<DecompositionIssueCode> {
        result.issues.iter().map(|issue| issue.code).collect()
    }

    #[test]
    fn a_well_formed_draft_passes() {
        let result = validate_decomposition(&valid_draft());
        assert!(result.valid);
        assert!(result.issues.is_empty());
        assert!(!result.split_requested);
        assert_eq!(result.draft, valid_draft());
        assert_eq!(
            check_draft_shape(&DraftPatch {
                steps: Some(valid_draft().steps),
                ..DraftPatch::default()
            }),
            Ok(())
        );
    }

    #[test]
    fn fewer_than_three_steps_is_rejected() {
        let result = validate_decomposition(&draft(vec![
            step("s1"),
            with(step("s2"), StepKind::Review, &[]),
        ]));
        assert!(!result.valid);
        assert!(codes(&result).contains(&DecompositionIssueCode::StepCountOutOfRange));
        assert_eq!(result.issues[0].message, "expected 3-12 steps, got 2");
    }

    #[test]
    fn more_than_twelve_steps_is_rejected() {
        let steps = (1..=13)
            .map(|index| {
                let kind = if index == 1 {
                    StepKind::Review
                } else {
                    StepKind::Work
                };
                with(step(&format!("s{index}")), kind, &[])
            })
            .collect();
        let result = validate_decomposition(&draft(steps));
        assert!(codes(&result).contains(&DecompositionIssueCode::StepCountOutOfRange));
    }

    #[test]
    fn a_step_above_the_p50_ceiling_requests_a_split() {
        let mut oversized = valid_draft();
        oversized.steps[1].estimate = StepEstimate {
            p50_minutes: MAX_STEP_P50_MINUTES + 1,
            p90_minutes: 400,
        };
        let result = validate_decomposition(&oversized);
        assert!(!result.valid);
        assert!(result.split_requested);
        let issue = &result.issues[0];
        assert_eq!(issue.code, DecompositionIssueCode::StepTooLarge);
        assert_eq!(issue.step_key.as_deref(), Some("s2"));
        assert!(issue.split_requested);
        assert_eq!(issue.message, "step s2 P50 241m exceeds 240m; split it");
    }

    #[test]
    fn p90_below_p50_is_rejected() {
        let mut base = valid_draft();
        base.steps[0].estimate = StepEstimate {
            p50_minutes: 60,
            p90_minutes: 30,
        };
        let result = validate_decomposition(&base);
        assert_eq!(codes(&result), [DecompositionIssueCode::P90LessThanP50]);
        assert_eq!(
            result.issues[0].message,
            "step s1 has P90 30m below P50 60m"
        );
    }

    #[test]
    fn a_review_or_buffer_step_is_required_and_a_buffer_is_enough() {
        let missing = validate_decomposition(&draft(vec![
            step("s1"),
            with(step("s2"), StepKind::Work, &["s1"]),
            with(step("s3"), StepKind::Prep, &["s2"]),
        ]));
        assert_eq!(
            codes(&missing),
            [DecompositionIssueCode::MissingReviewOrBuffer]
        );
        let buffered = validate_decomposition(&draft(vec![
            step("s1"),
            with(step("s2"), StepKind::Work, &["s1"]),
            with(step("s3"), StepKind::Buffer, &["s2"]),
        ]));
        assert!(buffered.valid);
    }

    #[test]
    fn unknown_dependency_keys_are_removed_and_reported_without_blocking() {
        let result = validate_decomposition(&draft(vec![
            step("s1"),
            with(step("s2"), StepKind::Work, &["s1", "s99"]),
            with(step("s3"), StepKind::Review, &["s2"]),
        ]));
        assert!(!result.valid);
        assert_eq!(result.hallucinated_refs, ["s99"]);
        let issue = &result.issues[0];
        assert_eq!(issue.code, DecompositionIssueCode::HallucinatedRef);
        assert_eq!(issue.step_key.as_deref(), Some("s2"));
        assert_eq!(issue.reference.as_deref(), Some("s99"));
        assert_eq!(result.draft.steps[1].depends_on, ["s1"]);
        assert!(result.blocking_issues().is_empty());
    }

    #[test]
    fn a_dependency_cycle_and_a_self_dependency_are_rejected() {
        let cycle = validate_decomposition(&draft(vec![
            with(step("s1"), StepKind::Work, &["s3"]),
            with(step("s2"), StepKind::Work, &["s1"]),
            with(step("s3"), StepKind::Review, &["s2"]),
        ]));
        assert!(!cycle.valid);
        assert_eq!(codes(&cycle), [DecompositionIssueCode::Cycle]);
        assert_eq!(
            cycle.issues[0].message,
            "dependency cycle: s1 -> s3 -> s2 -> s1"
        );
        let blocking = cycle.blocking_issues();
        assert_eq!(blocking[0].path, "/steps");

        let itself = validate_decomposition(&draft(vec![
            with(step("s1"), StepKind::Work, &["s1"]),
            with(step("s2"), StepKind::Work, &["s1"]),
            with(step("s3"), StepKind::Review, &["s2"]),
        ]));
        assert!(codes(&itself).contains(&DecompositionIssueCode::Cycle));
    }

    #[test]
    fn duplicate_keys_are_rejected_once_per_key() {
        let result = validate_decomposition(&draft(vec![
            step("s1"),
            with(step("s1"), StepKind::Work, &["s1"]),
            with(step("s1"), StepKind::Work, &[]),
            with(step("s2"), StepKind::Review, &[]),
        ]));
        let duplicates: Vec<&DecompositionIssue> = result
            .issues
            .iter()
            .filter(|issue| issue.code == DecompositionIssueCode::DuplicateKey)
            .collect();
        assert_eq!(duplicates.len(), 1);
        assert_eq!(duplicates[0].message, "duplicate step key: s1");
        assert_eq!(result.blocking_issues()[0].path, "s1");
    }

    #[test]
    fn validation_is_deterministic_and_leaves_the_input_alone() {
        let input = valid_draft();
        let snapshot = input.clone();
        assert_eq!(
            validate_decomposition(&input),
            validate_decomposition(&input)
        );
        assert_eq!(input, snapshot);
    }

    #[test]
    fn the_contract_shape_is_checked_with_json_pointer_paths() {
        let mut bad = with(step("x1"), StepKind::Work, &["s1", "first"]);
        bad.title = " ".into();
        bad.deliverable = "d".repeat(301);
        bad.done_criteria = "a\0b".into();
        bad.estimate = StepEstimate {
            p50_minutes: 4,
            p90_minutes: 4_801,
        };
        let long_title = DecompositionStep {
            title: "t".repeat(121),
            ..step("s2")
        };
        let error = check_draft_shape(&DraftPatch {
            steps: Some(vec![bad, long_title]),
            assumptions: Some(vec!["a".repeat(201)]),
            questions_remaining: Some(vec!["q".into(); 6]),
        })
        .unwrap_err();
        let DomainError::ValidationFailed(issues) = error else {
            panic!("expected validation_failed");
        };
        let paths: Vec<&str> = issues.iter().map(|issue| issue.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/steps/0/key",
                "/steps/0/title",
                "/steps/0/deliverable",
                "/steps/0/doneCriteria",
                "/steps/0/estimate/p50Minutes",
                "/steps/0/estimate/p90Minutes",
                "/steps/0/dependsOn/1",
                "/steps/1/title",
                "/assumptions/0",
                "/questionsRemaining"
            ]
        );
        assert!(
            check_draft_shape(&DraftPatch {
                steps: Some(Vec::new()),
                ..DraftPatch::default()
            })
            .is_err()
        );
        assert_eq!(check_draft_shape(&DraftPatch::default()), Ok(()));
        assert!(
            is_step_key("s1") && is_step_key("s12") && !is_step_key("s123") && !is_step_key("s")
        );
    }

    #[test]
    fn edited_estimates_are_tracked_across_edits() {
        let before = valid_draft().steps;
        let mut after = before.clone();
        after[1].estimate.p50_minutes = 90;
        after.push(with(step("s4"), StepKind::Buffer, &[]));
        assert_eq!(edited_estimate_keys(&before, &after, &[]), ["s2", "s4"]);
        // Earlier edits stay; keys of removed steps are dropped.
        let kept = edited_estimate_keys(&after, &before, &["s2".into(), "s4".into()]);
        assert_eq!(kept, ["s2"]);
        assert!(edited_estimate_keys(&before, &before, &[]).is_empty());
    }

    #[test]
    fn approval_order_places_each_step_after_its_dependencies() {
        let steps = vec![
            with(step("s3"), StepKind::Review, &["s2"]),
            with(step("s1"), StepKind::Prep, &[]),
            with(step("s2"), StepKind::Work, &["s1"]),
            with(step("s4"), StepKind::Buffer, &[]),
        ];
        let order: Vec<&str> = approval_order(&steps)
            .unwrap()
            .iter()
            .map(|step| step.key.as_str())
            .collect();
        assert_eq!(order, ["s1", "s2", "s3", "s4"]);
        let cyclic = vec![
            with(step("s1"), StepKind::Work, &["s2"]),
            with(step("s2"), StepKind::Review, &["s1"]),
        ];
        assert!(approval_order(&cyclic).is_err());
        assert_eq!((step_number("s10"), step_number("s2")), (10, 2));
        assert_eq!(StepKind::parse("buffer"), Some(StepKind::Buffer));
        assert_eq!(StepKind::parse("rest"), None);
    }

    #[test]
    fn evidence_keeps_only_the_steps_the_draft_still_has() {
        let note = Id::parse("0193a8f2-6c1e-7b41-9a2e-0000000000a1").unwrap();
        let item = |keys: &[&str]| DecompositionEvidence {
            kind: EvidenceKind::Fact,
            statement: "the note says so".into(),
            document_id: note.clone(),
            section_hash: "0123456789abcdef".into(),
            section: Some(EvidenceSection {
                index: 2,
                heading: Some("자료".into()),
            }),
            step_keys: keys.iter().map(|&key| key.to_owned()).collect(),
            updated_at: Instant::from_epoch_ms(1_700_000_000_000).unwrap(),
        };
        // No evidence stays no evidence: a manual or ungrounded draft.
        let ungrounded = validate_decomposition(&valid_draft());
        assert_eq!(ungrounded.draft.evidence, None);

        let grounded = DecompositionDraft {
            evidence: Some(vec![item(&["s1", "s9", "s1", "s3"]), item(&["s7"])]),
            ..valid_draft()
        };
        let validated = validate_decomposition(&grounded);
        assert!(validated.valid);
        assert_eq!(
            validated.draft.evidence,
            Some(vec![item(&["s1", "s3"]), item(&[])])
        );
        // An edit that drops s1 drops it from the evidence too.
        let steps = &grounded.steps[1..];
        assert_eq!(
            evidence_for_steps(grounded.evidence.as_deref(), steps),
            Some(vec![item(&["s3"]), item(&[])])
        );
        assert_eq!(evidence_for_steps(Some(&[]), steps), Some(vec![]));
        assert_eq!(evidence_for_steps(None, steps), None);
        for kind in [EvidenceKind::Fact, EvidenceKind::Inference] {
            assert_eq!(EvidenceKind::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(EvidenceKind::parse("guess"), None);
    }
}
