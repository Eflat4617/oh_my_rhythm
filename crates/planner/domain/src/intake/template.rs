//! Task templates: the catalog type detection compares an intake with
//! (SERVER-SPEC §3.6, §7.10; the contract's `TaskTemplate`).
//!
//! The reference has no way to create a template (SERVER-SPEC §3.6 663): only
//! test fixtures insert them. The fork saves an approved plan as a template
//! (DECISIONS D30): [`validate_template_name`] checks the name the user
//! gives it, and a manual session that confirmed a template drafts the
//! template's own steps ([`template_draft`]).

use crate::{
    DecompositionDraft, DecompositionStep, DomainError, Id, Instant, Version, ensure_no_nul,
    is_blank_js, trim_js, utf16_len,
};

/// Longest template name (UTF-16 units, as the contract's `maxLength`).
pub const MAX_TEMPLATE_NAME_LENGTH: usize = 200;

/// Longest template search text (`listTaskTemplates` `query`).
pub const MAX_TEMPLATE_QUERY_LENGTH: usize = 200;

/// Where a template came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TemplateSource {
    /// Made from the owner's own work.
    User,
    /// Shipped with the app. Detection trusts it more (`metaMatch` 1, a user
    /// template 0.5).
    System,
}

impl TemplateSource {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            TemplateSource::User => "user",
            TemplateSource::System => "system",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "user" => Some(TemplateSource::User),
            "system" => Some(TemplateSource::System),
            _ => None,
        }
    }
}

/// How a template's estimates fared (`TemplateStats`); every part optional.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TemplateStats {
    pub sample_count: Option<u32>,
    pub mean_ratio: Option<f64>,
    pub p90_ratio: Option<f64>,
    /// Written by estimation learning (stored as `source` =
    /// [`crate::ESTIMATOR_VERSION`]); learning replaces or clears only these,
    /// never seeded or shipped statistics. Not part of the contract's shape.
    pub learned: bool,
}

/// A reusable outline of steps.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskTemplate {
    pub id: Id,
    /// 1 to [`MAX_TEMPLATE_NAME_LENGTH`] characters.
    pub name: String,
    /// Shaped as draft steps.
    pub steps: Vec<DecompositionStep>,
    pub stats: TemplateStats,
    pub source: TemplateSource,
    /// 0 to 1.
    pub confidence: f64,
    pub version: Version,
    pub created_at: Instant,
    pub updated_at: Instant,
}

/// The confidence of a template the user saved from an approved plan: that
/// of the estimates a template draft gives (`template`, 0.6).
pub const SAVED_TEMPLATE_CONFIDENCE: f64 = 0.6;

/// A template name as the user gives it: trimmed, then 1 to
/// [`MAX_TEMPLATE_NAME_LENGTH`] UTF-16 units without NUL. Returns the trimmed
/// name.
///
/// # Errors
///
/// `validation_failed` at `/name` for a blank, NUL-holding or long name.
pub fn validate_template_name(name: &str) -> Result<String, DomainError> {
    if is_blank_js(name) {
        return Err(DomainError::invalid("/name", "name must not be empty"));
    }
    let trimmed = trim_js(name);
    ensure_no_nul("/name", trimmed)?;
    if utf16_len(trimmed) > MAX_TEMPLATE_NAME_LENGTH {
        return Err(DomainError::invalid(
            "/name",
            &format!("name must be at most {MAX_TEMPLATE_NAME_LENGTH} characters"),
        ));
    }
    Ok(trimmed.to_owned())
}

/// The draft of a manual session that confirmed `template` (the fork's,
/// DECISIONS D30; the reference drafts its fixed outline and gives the
/// template only to the AI): the template's steps as they are, with
/// `assumptions` as the draft's assumption lines.
#[must_use]
pub fn template_draft(template: &TaskTemplate, assumptions: Vec<String>) -> DecompositionDraft {
    DecompositionDraft {
        steps: template.steps.clone(),
        assumptions,
        questions_remaining: Vec::new(),
        evidence: None,
    }
}

/// The answer to "is it like this template?" (`IntakeTypeConfirmation`:
/// `{similar: true, templateId}` or `{similar: false}`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeConfirmation {
    /// Plan it like this template.
    Similar { template_id: Id },
    /// Not like the proposed template: plan it as new.
    NotSimilar,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{StepEstimate, StepKind, validate_decomposition};

    #[test]
    fn template_names_are_trimmed_and_bounded() {
        assert_eq!(
            validate_template_name("  기말 보고서\u{3000}").unwrap(),
            "기말 보고서"
        );
        assert_eq!(
            validate_template_name(&"가".repeat(MAX_TEMPLATE_NAME_LENGTH)).unwrap(),
            "가".repeat(MAX_TEMPLATE_NAME_LENGTH)
        );
        // Astral letters count two UTF-16 units each.
        assert_eq!(
            validate_template_name(&"😀".repeat(100)).unwrap(),
            "😀".repeat(100)
        );
        for bad in [
            String::new(),
            " \u{3000}\t".to_owned(),
            "a\0b".to_owned(),
            "가".repeat(MAX_TEMPLATE_NAME_LENGTH + 1),
            "😀".repeat(101),
        ] {
            match validate_template_name(&bad) {
                Err(DomainError::ValidationFailed(issues)) => {
                    assert_eq!(issues.len(), 1, "{bad:?}");
                    assert_eq!(issues[0].path, "/name", "{bad:?}");
                }
                other => panic!("{bad:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn a_template_draft_is_the_templates_steps_with_the_assumptions() {
        let step = |key: &str, kind, depends_on: &[&str]| DecompositionStep {
            key: key.into(),
            title: format!("단계 {key}"),
            deliverable: "결과".into(),
            done_criteria: "끝".into(),
            kind,
            estimate: StepEstimate {
                p50_minutes: 45,
                p90_minutes: 90,
            },
            depends_on: depends_on.iter().map(|&key| key.to_owned()).collect(),
            splittable: key == "s2",
        };
        let at = Instant::from_epoch_ms(0).unwrap();
        let template = TaskTemplate {
            id: Id::parse("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c01").unwrap(),
            name: "보고서".into(),
            steps: vec![
                step("s1", StepKind::Prep, &[]),
                step("s2", StepKind::Work, &["s1"]),
                step("s3", StepKind::Review, &["s2"]),
            ],
            stats: TemplateStats::default(),
            source: TemplateSource::User,
            confidence: SAVED_TEMPLATE_CONFIDENCE,
            version: Version::INITIAL,
            created_at: at,
            updated_at: at,
        };
        let draft = template_draft(&template, vec!["마감: 마감 없음".into()]);
        assert_eq!(draft.steps, template.steps);
        assert_eq!(draft.assumptions, ["마감: 마감 없음"]);
        assert!(draft.questions_remaining.is_empty());
        assert_eq!(draft.evidence, None);
        assert!(validate_decomposition(&draft).valid);
    }

    #[test]
    fn sources_round_trip_and_unknown_ones_are_refused() {
        for source in [TemplateSource::User, TemplateSource::System] {
            assert_eq!(TemplateSource::parse(source.as_str()), Some(source));
        }
        assert_eq!(TemplateSource::parse("System"), None);
        assert_eq!(TemplateSource::parse(""), None);
        assert_eq!(TemplateStats::default().sample_count, None);
    }
}
